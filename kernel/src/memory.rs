// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use crate::sync::{InterruptSpinLock, PMM_LOCK_RANK};
use udin_memory::{FrameAllocator, InitError};
use udin_ubp::MemoryMapEntry;

pub(crate) mod address_space;
pub(crate) mod heap;
pub(crate) mod paging;
pub(crate) mod stack;

static FRAME_ALLOCATOR: InterruptSpinLock<FrameAllocator> =
    InterruptSpinLock::new_ranked(FrameAllocator::empty(), PMM_LOCK_RANK);

#[derive(Clone, Copy)]
pub struct MemoryStatus {
    pub available_pages: u64,
    pub reclaimed_boot_services_pages: u64,
    pub pmm_candidate_pages_without_wb: u64,
    pub nx_enabled: bool,
    pub framebuffer_mapped: bool,
}

#[derive(Clone, Copy)]
pub enum MemoryInitError {
    Physical,
    NoUsableMemory,
    Paging,
    Framebuffer,
}

pub fn initialize(
    entries: &[MemoryMapEntry],
    framebuffer: udin_ubp::FramebufferInfo,
) -> Result<MemoryStatus, MemoryInitError> {
    {
        FRAME_ALLOCATOR
            .lock()
            .initialize_after_exit_boot_services(entries)
            .map_err(|error| match error {
                InitError::NoUsableMemory => MemoryInitError::NoUsableMemory,
                _ => MemoryInitError::Physical,
            })?;
    }

    // SAFETY: Initialization is still single-core and interrupts remain disabled.
    let frame = unsafe { allocate_frame() }.ok_or(MemoryInitError::Physical)?;
    // SAFETY: `frame` was just allocated and has no users.
    unsafe { free_frame(frame) }.map_err(|_| MemoryInitError::Physical)?;

    let nx_enabled = paging::initialize(entries).map_err(|_| MemoryInitError::Paging)?;
    let framebuffer_mapped =
        paging::initialize_framebuffer(framebuffer).map_err(|_| MemoryInitError::Framebuffer)?;
    let (available_pages, reclaimed_boot_services_pages, pmm_candidate_pages_without_wb) = {
        let allocator = FRAME_ALLOCATOR.lock();
        (
            allocator.available_pages(),
            allocator.accounting().reclaimed_boot_services_pages,
            allocator.accounting().pmm_candidate_pages_without_wb,
        )
    };
    Ok(MemoryStatus {
        available_pages,
        reclaimed_boot_services_pages,
        pmm_candidate_pages_without_wb,
        nx_enabled,
        framebuffer_mapped,
    })
}

/// Allocates one physical frame from the boot-initialized allocator.
///
/// # Safety
/// The caller must use only after PMM initialization and keep the returned
/// frame alive until it has been fully initialized and mapped.
pub unsafe fn allocate_frame() -> Option<u64> {
    FRAME_ALLOCATOR.lock().allocate_frame()
}

/// Allocates one physical frame below an exclusive address limit.
///
/// # Safety
/// The caller must use only after PMM initialization and keep the returned
/// frame alive until it has been fully initialized and mapped.
pub unsafe fn allocate_frame_below(exclusive_limit: u64) -> Option<u64> {
    FRAME_ALLOCATOR.lock().allocate_frame_below(exclusive_limit)
}

/// Returns an allocated physical frame to the allocator.
///
/// # Safety
/// The caller must pass a frame allocated from this allocator that is no
/// longer in use. The PMM lock serializes allocator metadata access.
pub unsafe fn free_frame(frame: u64) -> Result<(), udin_memory::FreeError> {
    FRAME_ALLOCATOR.lock().free_frame(frame)
}

/// Checks whether a frame is currently allocated from the PMM.
///
/// # Safety
/// The PMM lock serializes allocator metadata access.
pub(crate) unsafe fn is_frame_allocated(frame: u64) -> bool {
    FRAME_ALLOCATOR.lock().is_frame_allocated(frame)
}

/// Returns the number of frames currently available to the PMM.
///
/// # Safety
/// PMM metadata access is serialized by the allocator's lock.
pub unsafe fn available_pages() -> u64 {
    FRAME_ALLOCATOR.lock().available_pages()
}

/// Checks whether a physical range contains frames managed by the PMM.
///
/// # Safety
/// PMM metadata access is serialized by the allocator's lock.
pub(crate) unsafe fn overlaps_managed_range(start: u64, end: u64) -> bool {
    FRAME_ALLOCATOR.lock().overlaps_managed_range(start, end)
}
