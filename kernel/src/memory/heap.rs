// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, Ordering};
use udin_memory::heap::{HeapAllocator, HeapFreeError, HEAP_PAGE_COUNT, HEAP_PAGE_SIZE, HEAP_SIZE};

use crate::sync::{InterruptSpinLock, HEAP_LOCK_RANK};

const HEAP_BASE: u64 = 0xffff_9000_0000_0000;
const HEAP_GUARD: u64 = HEAP_BASE + HEAP_SIZE as u64;
const PAGE_SIZE: u64 = HEAP_PAGE_SIZE as u64;

static READY: AtomicBool = AtomicBool::new(false);
static ALLOCATOR: InterruptSpinLock<HeapAllocator> =
    InterruptSpinLock::new_ranked(HeapAllocator::new(), HEAP_LOCK_RANK);

pub(crate) struct KernelGlobalAllocator;

#[global_allocator]
static GLOBAL_ALLOCATOR: KernelGlobalAllocator = KernelGlobalAllocator;

unsafe impl GlobalAlloc for KernelGlobalAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() == 0 {
            return layout.align() as *mut u8;
        }
        if !READY.load(Ordering::Acquire) {
            return null_mut();
        }
        let Some(offset) = ALLOCATOR.lock().allocate(layout) else {
            return null_mut();
        };
        (HEAP_BASE as usize + offset) as *mut u8
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        if layout.size() == 0 {
            return;
        }
        let address = pointer as usize;
        let Some(offset) = address.checked_sub(HEAP_BASE as usize) else {
            heap_corruption(HeapFreeError::NotAllocated);
        };
        if offset >= HEAP_SIZE {
            heap_corruption(HeapFreeError::NotAllocated);
        }
        if let Err(error) = ALLOCATOR.lock().deallocate(offset, layout) {
            heap_corruption(error);
        }
    }
}

pub(crate) unsafe fn initialize(nx_enabled: bool) -> Result<(), &'static str> {
    if READY.load(Ordering::Acquire) {
        return Err("heap initialized more than once");
    }
    // SAFETY: Boot is single-core with interrupts disabled and the guard address
    // is in the dedicated, currently unmapped heap range.
    unsafe { super::paging::reserve_guard_page(HEAP_GUARD) }
        .map_err(|_| "heap guard-page reservation failed")?;

    let flags = if nx_enabled {
        super::paging::PageFlags::WRITABLE.union(super::paging::PageFlags::NO_EXECUTE)
    } else {
        super::paging::PageFlags::WRITABLE
    };
    let mut mapped_pages = 0usize;
    while mapped_pages < HEAP_PAGE_COUNT {
        // SAFETY: Initialization holds exclusive PMM/VMM access on the BSP.
        let Some(frame) = (unsafe { super::allocate_frame() }) else {
            rollback_mapping(mapped_pages)?;
            release_guard()?;
            return Err("heap backing exhausted physical memory");
        };
        let virtual_address = HEAP_BASE + mapped_pages as u64 * PAGE_SIZE;
        // SAFETY: The frame is PMM-owned and the heap range is reserved for this
        // allocator; all boot-time page-table operations are serialized.
        if unsafe { super::paging::map_page(virtual_address, frame, flags) }.is_err() {
            // SAFETY: Mapping failed, so this frame is not reachable through the heap.
            unsafe { super::free_frame(frame) }.map_err(|_| "heap frame rollback failed")?;
            rollback_mapping(mapped_pages)?;
            release_guard()?;
            return Err("heap virtual mapping failed");
        }
        mapped_pages += 1;
    }

    READY.store(true, Ordering::Release);
    crate::serial::write_raw("Kernel heap: 4 MiB slab/page allocator, guard page installed\n");
    if !crate::arch::verify_not_present_write_fault(HEAP_GUARD) {
        return Err("heap guard-page fault probe failed");
    }
    if !verify_allocator() {
        return Err("heap allocator self-test failed");
    }
    if !verify_alloc_crate() {
        return Err("alloc crate collection self-test failed");
    }
    crate::serial::write_raw(
        "Kernel heap self-test: slab, alignment, guard page, fragmentation, OOM, double-free, alloc collections verified\n",
    );
    Ok(())
}

pub(crate) fn active_allocations() -> usize {
    ALLOCATOR.lock().active_allocations()
}

fn verify_alloc_crate() -> bool {
    let boxed = Box::new(0x5544_494e_4f53u64);
    let mut values = Vec::with_capacity(4);
    values.extend_from_slice(&[3u64, 5, 8, 13]);
    let shared = Arc::new(values);
    let mut index = BTreeMap::new();
    index.insert(7u64, Arc::clone(&shared));
    *boxed == 0x5544_494e_4f53
        && shared[2] == 8
        && index
            .get(&7)
            .is_some_and(|stored| Arc::ptr_eq(stored, &shared))
}

fn verify_allocator() -> bool {
    let large_layout = match Layout::from_size_align(HEAP_SIZE / 8, PAGE_SIZE as usize) {
        Ok(layout) => layout,
        Err(_) => return false,
    };
    let fragmented_layout = match Layout::from_size_align(HEAP_SIZE / 4, PAGE_SIZE as usize) {
        Ok(layout) => layout,
        Err(_) => return false,
    };
    let mut allocator = ALLOCATOR.lock();
    let mut blocks = [0usize; 8];
    for offset in &mut blocks {
        let Some(allocation) = allocator.allocate(large_layout) else {
            return false;
        };
        *offset = allocation;
    }
    for offset in blocks.iter().step_by(2) {
        if allocator.deallocate(*offset, large_layout).is_err() {
            return false;
        }
    }
    let fragmented = allocator.allocate(fragmented_layout).is_none();
    for offset in blocks.iter().skip(1).step_by(2) {
        if allocator.deallocate(*offset, large_layout).is_err() {
            return false;
        }
    }
    if !fragmented {
        return false;
    }

    let full_heap_layout = match Layout::from_size_align(HEAP_SIZE, PAGE_SIZE as usize) {
        Ok(layout) => layout,
        Err(_) => return false,
    };
    let page_layout = match Layout::from_size_align(PAGE_SIZE as usize, PAGE_SIZE as usize) {
        Ok(layout) => layout,
        Err(_) => return false,
    };
    let Some(full_heap) = allocator.allocate(full_heap_layout) else {
        return false;
    };
    if allocator.allocate(page_layout).is_some()
        || allocator.deallocate(full_heap, full_heap_layout).is_err()
    {
        return false;
    }

    let slab_layout = match Layout::from_size_align(33, 32) {
        Ok(layout) => layout,
        Err(_) => return false,
    };
    let Some(slab_entry) = allocator.allocate(slab_layout) else {
        return false;
    };
    if slab_entry % 64 != 0 || allocator.deallocate(slab_entry, slab_layout).is_err() {
        return false;
    }
    let double_free_detected =
        allocator.deallocate(slab_entry, slab_layout) == Err(HeapFreeError::AlreadyFree);
    drop(allocator);
    if !double_free_detected {
        return false;
    }

    // SAFETY: The heap is initialized, and this self-test owns both returned
    // allocations until they are released below.
    let full_heap = unsafe { GLOBAL_ALLOCATOR.alloc(full_heap_layout) };
    if full_heap.is_null() {
        return false;
    }
    // SAFETY: A full-heap allocation is live, so this request must fail cleanly.
    let out_of_memory = unsafe { GLOBAL_ALLOCATOR.alloc(page_layout) }.is_null();
    // SAFETY: `full_heap` was returned for this exact layout and remains live.
    unsafe { GLOBAL_ALLOCATOR.dealloc(full_heap, full_heap_layout) };
    out_of_memory
}

fn rollback_mapping(mapped_pages: usize) -> Result<(), &'static str> {
    for page in (0..mapped_pages).rev() {
        let virtual_address = HEAP_BASE + page as u64 * PAGE_SIZE;
        // SAFETY: This address was mapped by this initialization attempt.
        let mapping = unsafe { super::paging::unmap_page(virtual_address) }
            .map_err(|_| "heap mapping rollback failed")?;
        // SAFETY: The heap mapping is removed and this allocator owns its frame.
        unsafe { super::free_frame(mapping.physical_address) }
            .map_err(|_| "heap frame rollback failed")?;
    }
    Ok(())
}

fn release_guard() -> Result<(), &'static str> {
    // SAFETY: The guard was reserved by this initialization attempt and was
    // never mapped.
    unsafe { super::paging::release_guard_page(HEAP_GUARD) }
        .map_err(|_| "heap guard rollback failed")
}

fn heap_corruption(error: HeapFreeError) -> ! {
    crate::serial::write_raw("Udin OS (Rust): kernel heap corruption: ");
    crate::serial::write_raw(match error {
        HeapFreeError::UnalignedAddress => "unaligned free",
        HeapFreeError::NotAllocated => "pointer or allocation layout mismatch",
        HeapFreeError::AlreadyFree => "double free",
        HeapFreeError::LayoutMismatch => "allocation layout mismatch",
    });
    crate::serial::write_raw("\n");
    loop {
        // SAFETY: Corrupt allocator state is fatal; stop all normal execution.
        unsafe { core::arch::asm!("cli", "hlt", options(nomem, nostack)) };
    }
}
