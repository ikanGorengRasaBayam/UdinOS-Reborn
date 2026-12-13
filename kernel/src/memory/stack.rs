// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use super::paging::{self, PageFlags};
use crate::sync::{InterruptSpinLock, KSTACK_LOCK_RANK};
use udin_memory::stack::{
    StackBacking, StackSlotAllocator, StackSlotError, MAX_GUARDED_STACK_PAGES,
};

const PAGE_SIZE: u64 = 4096;
const STACK_ARENA_BASE: u64 = 0xffff_a000_0000_0000;
const STACK_SLOT_SIZE: u64 = 128 * 1024;
const STACK_PROBE_VALUE: u64 = 0x5544_494e_5354_414b;

pub(crate) const BOOTSTRAP_STACK_SLOT: usize = 0;
pub(crate) const BOOTSTRAP_STACK_PAGE_COUNT: usize = 16;
pub(crate) const TSS_STACK_PAGE_COUNT: usize = 4;

static STACK_SLOTS: InterruptSpinLock<StackSlotAllocator> =
    InterruptSpinLock::new_ranked(StackSlotAllocator::new(), KSTACK_LOCK_RANK);

#[derive(Clone, Copy)]
pub(crate) struct GuardedStack {
    pub(crate) top: u64,
    pub(crate) guard_address: u64,
    owner_cpu: Option<u32>,
    backing: StackBacking,
}

/// Allocates a stack in a specified arena slot for boot-time stacks.
///
/// # Safety
/// The caller must initialize exception handlers before the guard-fault probe
/// and keep the returned stack inactive until installed.
pub(crate) unsafe fn allocate(
    slot: usize,
    page_count: usize,
    nx_enabled: bool,
) -> Result<GuardedStack, &'static str> {
    // SAFETY: The caller of this unsafe API upholds the stack ownership and
    // exception-handler requirements documented above.
    unsafe { allocate_in_slot(slot, page_count, nx_enabled, true) }
}

/// Allocates a stack from a free arena slot without probing a shared #PF state.
///
/// # Safety
/// The caller must not execute on the returned stack until initialization is
/// complete, and must keep it exclusive to its allocating CPU.
pub(crate) unsafe fn allocate_dynamic(
    page_count: usize,
    nx_enabled: bool,
) -> Result<GuardedStack, &'static str> {
    // SAFETY: The caller of this unsafe API upholds its exclusive-stack
    // ownership requirements documented above.
    unsafe { allocate_from_arena(None, page_count, nx_enabled, false) }
}

unsafe fn allocate_in_slot(
    slot: usize,
    page_count: usize,
    nx_enabled: bool,
    probe_guard: bool,
) -> Result<GuardedStack, &'static str> {
    // SAFETY: The caller guarantees the slot/probe requirements of this
    // allocator path.
    unsafe { allocate_from_arena(Some(slot), page_count, nx_enabled, probe_guard) }
}

unsafe fn allocate_from_arena(
    requested_slot: Option<usize>,
    page_count: usize,
    nx_enabled: bool,
    probe_guard: bool,
) -> Result<GuardedStack, &'static str> {
    if page_count == 0 || page_count > MAX_GUARDED_STACK_PAGES {
        return Err("invalid guarded stack size");
    }

    let mut slots = STACK_SLOTS.lock();
    let (token, owner_cpu) = match requested_slot {
        Some(slot) => (slots.reserve(Some(slot)), None),
        None => {
            let cpu = crate::arch::logical_cpu_id()
                .ok_or("dynamic kernel-stack allocation requires an online CPU")?;
            (slots.reserve_for_cpu(cpu), Some(cpu))
        }
    };
    let token = token.map_err(stack_slot_error)?;
    let Some(slot_offset) = (token.slot() as u64).checked_mul(STACK_SLOT_SIZE) else {
        slots.cancel(token).map_err(stack_slot_error)?;
        return Err("guarded stack slot address overflow");
    };
    let Some(guard_address) = STACK_ARENA_BASE.checked_add(slot_offset) else {
        slots.cancel(token).map_err(stack_slot_error)?;
        return Err("guarded stack address overflow");
    };
    let Some(base) = guard_address.checked_add(PAGE_SIZE) else {
        slots.cancel(token).map_err(stack_slot_error)?;
        return Err("guarded stack base overflow");
    };
    let Some(stack_bytes) = (page_count as u64).checked_mul(PAGE_SIZE) else {
        slots.cancel(token).map_err(stack_slot_error)?;
        return Err("guarded stack size overflow");
    };
    let Some(top) = base.checked_add(stack_bytes) else {
        slots.cancel(token).map_err(stack_slot_error)?;
        return Err("guarded stack top overflow");
    };

    // SAFETY: KStack rank is held before entering the VMM lock; the slot is
    // exclusively reserved and the guard address has never been mapped.
    if unsafe { paging::reserve_guard_page(guard_address) }.is_err() {
        slots.cancel(token).map_err(stack_slot_error)?;
        return Err("guard page could not be reserved");
    }

    let flags = if nx_enabled {
        PageFlags::WRITABLE.union(PageFlags::NO_EXECUTE)
    } else {
        PageFlags::WRITABLE
    };
    let backing = slots.allocate_pages(
        token,
        page_count,
        || {
            // SAFETY: KStack rank is held; PMM provides the next lower-ranked
            // critical section and returns before VMM mapping begins.
            unsafe { super::allocate_frame() }
        },
        |index, frame| {
            let virtual_address = base + index as u64 * PAGE_SIZE;
            // SAFETY: The slot is reserved and this frame is exclusively owned.
            unsafe { paging::map_page(virtual_address, frame, flags) }.map_err(|_| ())
        },
        |index, frame| {
            let virtual_address = base + index as u64 * PAGE_SIZE;
            // SAFETY: This exact mapping was installed by the current
            // transaction and the slot remains exclusively reserved.
            let mapping = unsafe { paging::unmap_page(virtual_address) }.map_err(|_| ())?;
            if mapping.physical_address != frame {
                return Err(());
            }
            // SAFETY: The virtual mapping has been detached before PMM release.
            unsafe { super::free_frame(mapping.physical_address) }.map_err(|_| ())
        },
        |frame| {
            // SAFETY: A failed map did not expose this newly allocated frame.
            unsafe { super::free_frame(frame) }.map_err(|_| ())
        },
    );
    let backing = match backing {
        Ok(backing) => backing,
        Err(StackSlotError::RollbackFailed) => {
            return Err("guarded stack allocation rollback failed");
        }
        Err(error) => {
            // SAFETY: Allocation rollback detached all mapped frames; the
            // guard remains reserved until this cleanup.
            unsafe { paging::release_guard_page(guard_address) }
                .map_err(|_| "guarded stack guard rollback failed")?;
            return Err(match error {
                StackSlotError::FrameOutOfMemory => "guarded stack physical memory is exhausted",
                StackSlotError::MappingFailed => "guarded stack page mapping failed",
                _ => stack_slot_error(error),
            });
        }
    };

    if probe_guard && !crate::arch::verify_not_present_write_fault(guard_address) {
        // SAFETY: The stack has not escaped this allocator and is not active.
        slots
            .release(
                backing,
                |index, frame| {
                    let virtual_address = base + index as u64 * PAGE_SIZE;
                    // SAFETY: The mapping belongs to this stack and remains
                    // protected by the stack allocator lock.
                    let mapping = unsafe { paging::unmap_page(virtual_address) }.map_err(|_| ())?;
                    if mapping.physical_address != frame {
                        return Err(());
                    }
                    // SAFETY: The mapping is detached before releasing its frame.
                    unsafe { super::free_frame(frame) }.map_err(|_| ())
                },
                || {
                    // SAFETY: Every stack page has been detached.
                    unsafe { paging::release_guard_page(guard_address) }.map_err(|_| ())
                },
            )
            .map_err(|_| "guarded stack probe rollback failed")?;
        return Err("guard page did not fault as expected");
    }

    let bottom_probe = base;
    let top_probe = top - core::mem::size_of::<u64>() as u64;
    // SAFETY: Both probes address mapped stack pages; the top is aligned below
    // the 16-byte-aligned stack pointer and the bottom begins the first page.
    unsafe {
        core::ptr::write_volatile(bottom_probe as *mut u64, STACK_PROBE_VALUE);
        core::ptr::write_volatile(top_probe as *mut u64, !STACK_PROBE_VALUE);
    }
    // SAFETY: Both stack pages remain mapped and writable.
    let boundaries_valid = unsafe {
        core::ptr::read_volatile(bottom_probe as *const u64) == STACK_PROBE_VALUE
            && core::ptr::read_volatile(top_probe as *const u64) == !STACK_PROBE_VALUE
    };
    if !boundaries_valid || top & 0xf != 0 {
        // SAFETY: The stack has not escaped this allocator and is not active.
        slots
            .release(
                backing,
                |index, frame| {
                    let virtual_address = base + index as u64 * PAGE_SIZE;
                    // SAFETY: This is the mapping installed for this stack.
                    let mapping = unsafe { paging::unmap_page(virtual_address) }.map_err(|_| ())?;
                    if mapping.physical_address != frame {
                        return Err(());
                    }
                    // SAFETY: The mapping is detached before releasing its frame.
                    unsafe { super::free_frame(frame) }.map_err(|_| ())
                },
                || {
                    // SAFETY: Every stack page has been detached.
                    unsafe { paging::release_guard_page(guard_address) }.map_err(|_| ())
                },
            )
            .map_err(|_| "guarded stack access rollback failed")?;
        return Err("guarded stack mapping failed its boundary test");
    }

    Ok(GuardedStack {
        top,
        guard_address,
        owner_cpu,
        backing,
    })
}

/// Releases an inactive stack and its guard reservation.
///
/// # Safety
/// The stack must not be current or referenced by the TSS or another CPU.
/// Dynamically allocated stacks must be released by their owning CPU.
pub(crate) unsafe fn release(stack: GuardedStack) -> Result<(), &'static str> {
    if stack
        .owner_cpu
        .is_some_and(|owner| crate::arch::logical_cpu_id() != Some(owner))
    {
        return Err("dynamic kernel stack release attempted on a non-owner CPU");
    }
    let base = stack
        .guard_address
        .checked_add(PAGE_SIZE)
        .ok_or("guarded stack base overflow during release")?;
    let mut slots = STACK_SLOTS.lock();
    slots
        .release(
            stack.backing,
            |index, frame| {
                let virtual_address = base + index as u64 * PAGE_SIZE;
                // SAFETY: The token is active and the caller guarantees the
                // stack is inactive on every CPU.
                let mapping = unsafe { paging::unmap_page(virtual_address) }.map_err(|_| ())?;
                if mapping.physical_address != frame {
                    return Err(());
                }
                // SAFETY: The mapping is detached before releasing the frame.
                unsafe { super::free_frame(frame) }.map_err(|_| ())
            },
            || {
                // SAFETY: All stack leaves have been removed.
                unsafe { paging::release_guard_page(stack.guard_address) }.map_err(|_| ())
            },
        )
        .map_err(stack_slot_error)
}

fn stack_slot_error(error: StackSlotError) -> &'static str {
    match error {
        StackSlotError::InvalidSlot => "invalid guarded stack slot",
        StackSlotError::CapacityExceeded => "guarded stack arena is full",
        StackSlotError::AlreadyInUse => "guarded stack slot is already allocated",
        StackSlotError::AlreadyAllocated => "guarded stack allocation already started",
        StackSlotError::GenerationExhausted => "guarded stack token generation exhausted",
        StackSlotError::StaleHandle => "guarded stack handle is stale",
        StackSlotError::AlreadyReleased => "guarded stack was already released",
        StackSlotError::InvalidPageCount => "invalid guarded stack page count",
        StackSlotError::FrameOutOfMemory => "guarded stack physical memory is exhausted",
        StackSlotError::MappingFailed => "guarded stack page mapping failed",
        StackSlotError::RollbackFailed => "guarded stack rollback failed",
    }
}

pub(crate) unsafe fn verify_dynamic_allocator(nx_enabled: bool) -> Result<(), &'static str> {
    // SAFETY: This boot-time probe runs on the BSP before AP memory operations
    // and returns the stack before any processor can use its slot.
    let stack = unsafe { allocate_dynamic(TSS_STACK_PAGE_COUNT, nx_enabled) }?;
    let guard_verified = crate::arch::verify_not_present_write_fault(stack.guard_address);
    // SAFETY: The probe stack was never activated and remains BSP-owned.
    unsafe { release(stack) }.map_err(|_| "dynamic stack probe release failed")?;
    if !guard_verified {
        return Err("dynamic kernel-stack guard page did not fault");
    }
    Ok(())
}

pub(crate) fn active_slot_count() -> usize {
    STACK_SLOTS.lock().active_count()
}
