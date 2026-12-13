// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![no_std]

use udin_ubp::{
    MemoryMapEntry, EFI_MEMORY_ATTRIBUTE_RUNTIME, EFI_MEMORY_ATTRIBUTE_WB,
    EFI_MEMORY_TYPE_ACPI_NVS, EFI_MEMORY_TYPE_ACPI_RECLAIM, EFI_MEMORY_TYPE_BOOT_SERVICES_CODE,
    EFI_MEMORY_TYPE_BOOT_SERVICES_DATA, EFI_MEMORY_TYPE_CONVENTIONAL, EFI_MEMORY_TYPE_LOADER_CODE,
    EFI_MEMORY_TYPE_LOADER_DATA, EFI_MEMORY_TYPE_RUNTIME_SERVICES_CODE,
    EFI_MEMORY_TYPE_RUNTIME_SERVICES_DATA, PAGE_SIZE,
};

pub mod heap;
pub mod stack;

pub const MAX_MEMORY_REGIONS: usize = 256;
pub const MAX_FREE_RANGES: usize = 1024;
pub const MAX_GUARD_PAGES: usize = 128;
pub const MAX_MAPPED_PHYSICAL_ADDRESS: u64 = 512 * 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitError {
    EmptyMap,
    NoUsableMemory,
    InvalidEntry,
    TooManyRegions,
    OverlappingRegions,
    CapacityOverflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReclaimableRamCachePolicy {
    WriteBack,
    Uncached,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryAccounting {
    pub total_pages: u64,
    pub conventional_pages: u64,
    pub boot_services_pages: u64,
    pub reclaimed_boot_services_pages: u64,
    pub loader_pages: u64,
    pub acpi_reclaim_pages: u64,
    pub acpi_nvs_pages: u64,
    pub runtime_pages: u64,
    pub mmio_pages: u64,
    pub other_reserved_pages: u64,
    pub pmm_candidate_pages_without_wb: u64,
    pub managed_pages: u64,
    pub excluded_above_limit_pages: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreeError {
    UnalignedAddress,
    FrameNotAllocated,
    AlreadyFree,
    FreeRangeCapacity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardPageError {
    InvalidAddress,
    AlreadyReserved,
    NotReserved,
    CapacityExceeded,
}

pub struct GuardPageRegistry {
    pages: [Option<u64>; MAX_GUARD_PAGES],
}

impl GuardPageRegistry {
    pub const fn empty() -> Self {
        Self {
            pages: [None; MAX_GUARD_PAGES],
        }
    }

    pub fn reserve(&mut self, virtual_address: u64) -> Result<(), GuardPageError> {
        if !is_canonical_page(virtual_address) {
            return Err(GuardPageError::InvalidAddress);
        }
        if self.contains(virtual_address) {
            return Err(GuardPageError::AlreadyReserved);
        }
        let Some(slot) = self.pages.iter_mut().find(|page| page.is_none()) else {
            return Err(GuardPageError::CapacityExceeded);
        };
        *slot = Some(virtual_address);
        Ok(())
    }

    pub fn release(&mut self, virtual_address: u64) -> Result<(), GuardPageError> {
        if !is_canonical_page(virtual_address) {
            return Err(GuardPageError::InvalidAddress);
        }
        let Some(slot) = self
            .pages
            .iter_mut()
            .find(|page| **page == Some(virtual_address))
        else {
            return Err(GuardPageError::NotReserved);
        };
        *slot = None;
        Ok(())
    }

    pub fn contains(&self, virtual_address: u64) -> bool {
        self.pages.contains(&Some(virtual_address))
    }
}

fn is_canonical_page(address: u64) -> bool {
    if address % PAGE_SIZE != 0 {
        return false;
    }
    let upper = address >> 48;
    if address & (1 << 47) == 0 {
        upper == 0
    } else {
        upper == 0xffff
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Region {
    start: u64,
    end: u64,
    next: u64,
}

impl Region {
    const EMPTY: Self = Self {
        start: 0,
        end: 0,
        next: 0,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FreeRange {
    start: u64,
    end: u64,
}

impl FreeRange {
    const EMPTY: Self = Self { start: 0, end: 0 };
}

pub struct FrameAllocator {
    regions: [Region; MAX_MEMORY_REGIONS],
    region_count: usize,
    free_ranges: [FreeRange; MAX_FREE_RANGES],
    free_range_count: usize,
    available_pages: u64,
    accounting: MemoryAccounting,
}

impl FrameAllocator {
    pub const fn empty() -> Self {
        Self {
            regions: [Region::EMPTY; MAX_MEMORY_REGIONS],
            region_count: 0,
            free_ranges: [FreeRange::EMPTY; MAX_FREE_RANGES],
            free_range_count: 0,
            available_pages: 0,
            accounting: MemoryAccounting {
                total_pages: 0,
                conventional_pages: 0,
                boot_services_pages: 0,
                reclaimed_boot_services_pages: 0,
                loader_pages: 0,
                acpi_reclaim_pages: 0,
                acpi_nvs_pages: 0,
                runtime_pages: 0,
                mmio_pages: 0,
                other_reserved_pages: 0,
                pmm_candidate_pages_without_wb: 0,
                managed_pages: 0,
                excluded_above_limit_pages: 0,
            },
        }
    }

    pub fn initialize(&mut self, entries: &[MemoryMapEntry]) -> Result<(), InitError> {
        self.initialize_with_policy(entries, false)
    }

    /// Initializes from the final UEFI memory map after ExitBootServices.
    ///
    /// Boot-services memory is reclaimed only when it does not carry the UEFI
    /// runtime attribute. Loader, ACPI, MMIO, and all other reserved memory
    /// remain unavailable to the allocator.
    pub fn initialize_after_exit_boot_services(
        &mut self,
        entries: &[MemoryMapEntry],
    ) -> Result<(), InitError> {
        self.initialize_with_policy(entries, true)
    }

    pub fn initialize_with_policy(
        &mut self,
        entries: &[MemoryMapEntry],
        reclaim_boot_services: bool,
    ) -> Result<(), InitError> {
        self.clear();
        if let Err(error) = self.populate(entries, reclaim_boot_services) {
            self.clear();
            return Err(error);
        }
        Ok(())
    }

    fn populate(
        &mut self,
        entries: &[MemoryMapEntry],
        reclaim_boot_services: bool,
    ) -> Result<(), InitError> {
        if entries.is_empty() {
            return Err(InitError::EmptyMap);
        }

        for (index, entry) in entries.iter().enumerate() {
            if !entry.is_valid() {
                return Err(InitError::InvalidEntry);
            }
            let entry_end = entry
                .physical_start
                .checked_add(
                    entry
                        .page_count
                        .checked_mul(PAGE_SIZE)
                        .ok_or(InitError::InvalidEntry)?,
                )
                .ok_or(InitError::InvalidEntry)?;
            self.accounting.total_pages = self
                .accounting
                .total_pages
                .checked_add(entry.page_count)
                .ok_or(InitError::CapacityOverflow)?;

            if udin_ubp::is_runtime_memory_descriptor(entry) {
                self.accounting.runtime_pages = self
                    .accounting
                    .runtime_pages
                    .checked_add(entry.page_count)
                    .ok_or(InitError::CapacityOverflow)?;
            }

            match entry.typ {
                EFI_MEMORY_TYPE_CONVENTIONAL => {
                    self.accounting.conventional_pages = self
                        .accounting
                        .conventional_pages
                        .checked_add(entry.page_count)
                        .ok_or(InitError::CapacityOverflow)?;
                }
                EFI_MEMORY_TYPE_BOOT_SERVICES_CODE | EFI_MEMORY_TYPE_BOOT_SERVICES_DATA => {
                    self.accounting.boot_services_pages = self
                        .accounting
                        .boot_services_pages
                        .checked_add(entry.page_count)
                        .ok_or(InitError::CapacityOverflow)?;
                }
                EFI_MEMORY_TYPE_LOADER_CODE | EFI_MEMORY_TYPE_LOADER_DATA => {
                    self.accounting.loader_pages = self
                        .accounting
                        .loader_pages
                        .checked_add(entry.page_count)
                        .ok_or(InitError::CapacityOverflow)?;
                }
                EFI_MEMORY_TYPE_ACPI_RECLAIM => {
                    self.accounting.acpi_reclaim_pages = self
                        .accounting
                        .acpi_reclaim_pages
                        .checked_add(entry.page_count)
                        .ok_or(InitError::CapacityOverflow)?;
                }
                EFI_MEMORY_TYPE_ACPI_NVS => {
                    self.accounting.acpi_nvs_pages = self
                        .accounting
                        .acpi_nvs_pages
                        .checked_add(entry.page_count)
                        .ok_or(InitError::CapacityOverflow)?;
                }
                EFI_MEMORY_TYPE_RUNTIME_SERVICES_CODE | EFI_MEMORY_TYPE_RUNTIME_SERVICES_DATA => {}
                memory_type if udin_ubp::is_mmio_memory_type(memory_type) => {
                    self.accounting.mmio_pages = self
                        .accounting
                        .mmio_pages
                        .checked_add(entry.page_count)
                        .ok_or(InitError::CapacityOverflow)?;
                }
                _ => {
                    self.accounting.other_reserved_pages = self
                        .accounting
                        .other_reserved_pages
                        .checked_add(entry.page_count)
                        .ok_or(InitError::CapacityOverflow)?;
                }
            }

            if is_pmm_candidate(entry, reclaim_boot_services)
                && entry.attributes & EFI_MEMORY_ATTRIBUTE_WB == 0
            {
                self.accounting.pmm_candidate_pages_without_wb = self
                    .accounting
                    .pmm_candidate_pages_without_wb
                    .checked_add(entry.page_count)
                    .ok_or(InitError::CapacityOverflow)?;
            }

            for other in entries.iter().skip(index + 1) {
                let other_end = other
                    .physical_start
                    .checked_add(
                        other
                            .page_count
                            .checked_mul(PAGE_SIZE)
                            .ok_or(InitError::InvalidEntry)?,
                    )
                    .ok_or(InitError::InvalidEntry)?;
                if entry.physical_start < other_end && other.physical_start < entry_end {
                    return Err(InitError::OverlappingRegions);
                }
            }

            if is_allocatable(entry, reclaim_boot_services)
                && entry_end > MAX_MAPPED_PHYSICAL_ADDRESS
            {
                let high_start = entry.physical_start.max(MAX_MAPPED_PHYSICAL_ADDRESS);
                self.accounting.excluded_above_limit_pages = self
                    .accounting
                    .excluded_above_limit_pages
                    .checked_add((entry_end - high_start) / PAGE_SIZE)
                    .ok_or(InitError::CapacityOverflow)?;
            }
        }

        for entry in entries {
            if !is_allocatable(entry, reclaim_boot_services) {
                continue;
            }

            let start = entry.physical_start.max(PAGE_SIZE);
            let end = entry
                .physical_start
                .checked_add(
                    entry
                        .page_count
                        .checked_mul(PAGE_SIZE)
                        .ok_or(InitError::InvalidEntry)?,
                )
                .ok_or(InitError::InvalidEntry)?
                .min(MAX_MAPPED_PHYSICAL_ADDRESS);
            if start >= end {
                continue;
            }

            self.insert_region(start, end)?;
            if matches!(
                entry.typ,
                EFI_MEMORY_TYPE_BOOT_SERVICES_CODE | EFI_MEMORY_TYPE_BOOT_SERVICES_DATA
            ) {
                self.accounting.reclaimed_boot_services_pages = self
                    .accounting
                    .reclaimed_boot_services_pages
                    .checked_add((end - start) / PAGE_SIZE)
                    .ok_or(InitError::CapacityOverflow)?;
            }
        }

        if self.region_count == 0 {
            return Err(InitError::NoUsableMemory);
        }
        self.accounting.managed_pages = self.available_pages;
        Ok(())
    }

    fn clear(&mut self) {
        self.regions.fill(Region::EMPTY);
        self.region_count = 0;
        self.free_ranges.fill(FreeRange::EMPTY);
        self.free_range_count = 0;
        self.available_pages = 0;
        self.accounting = MemoryAccounting::default();
    }

    pub fn available_pages(&self) -> u64 {
        self.available_pages
    }

    pub fn accounting(&self) -> MemoryAccounting {
        self.accounting
    }

    pub fn overlaps_managed_range(&self, start: u64, end: u64) -> bool {
        start < end
            && self.regions[..self.region_count]
                .iter()
                .any(|region| start < region.end && region.start < end)
    }

    pub fn allocate_frame(&mut self) -> Option<u64> {
        if self.available_pages == 0 {
            return None;
        }

        if self.free_range_count != 0 {
            let range = &mut self.free_ranges[0];
            let frame = range.start;
            range.start += PAGE_SIZE;
            if range.start == range.end {
                self.remove_free_range(0);
            }
            self.available_pages -= 1;
            return Some(frame);
        }

        for index in 0..self.region_count {
            let region = &mut self.regions[index];
            if region.next < region.end {
                let frame = region.next;
                region.next += PAGE_SIZE;
                self.available_pages -= 1;
                return Some(frame);
            }
        }

        None
    }

    pub fn allocate_frame_below(&mut self, exclusive_limit: u64) -> Option<u64> {
        if self.available_pages == 0 || exclusive_limit < PAGE_SIZE {
            return None;
        }

        for index in 0..self.free_range_count {
            let range = &mut self.free_ranges[index];
            if range.start >= exclusive_limit {
                break;
            }
            let frame = range.start;
            range.start += PAGE_SIZE;
            if range.start == range.end {
                self.remove_free_range(index);
            }
            self.available_pages -= 1;
            return Some(frame);
        }

        for region in &mut self.regions[..self.region_count] {
            if region.next >= exclusive_limit {
                break;
            }
            if region.next < region.end {
                let frame = region.next;
                region.next += PAGE_SIZE;
                self.available_pages -= 1;
                return Some(frame);
            }
        }

        None
    }

    pub fn free_frame(&mut self, frame: u64) -> Result<(), FreeError> {
        if frame % PAGE_SIZE != 0 {
            return Err(FreeError::UnalignedAddress);
        }

        let is_allocated = self.regions[..self.region_count]
            .iter()
            .any(|region| frame >= region.start && frame < region.next);
        if !is_allocated {
            return Err(FreeError::FrameNotAllocated);
        }

        let end = frame + PAGE_SIZE;
        let mut insert_at = 0;
        while insert_at < self.free_range_count && self.free_ranges[insert_at].start < frame {
            insert_at += 1;
        }

        let previous = insert_at.checked_sub(1);
        let joins_previous = previous
            .map(|index| self.free_ranges[index].end == frame)
            .unwrap_or(false);
        let joins_next =
            insert_at < self.free_range_count && self.free_ranges[insert_at].start == end;
        let overlaps_previous = previous
            .map(|index| self.free_ranges[index].end > frame)
            .unwrap_or(false);
        let overlaps_next =
            insert_at < self.free_range_count && self.free_ranges[insert_at].start < end;

        if overlaps_previous || overlaps_next {
            return Err(FreeError::AlreadyFree);
        }

        match (joins_previous, joins_next) {
            (true, true) => {
                let previous_index = previous.unwrap_or(0);
                self.free_ranges[previous_index].end = self.free_ranges[insert_at].end;
                self.remove_free_range(insert_at);
            }
            (true, false) => {
                let previous_index = previous.unwrap_or(0);
                self.free_ranges[previous_index].end = end;
            }
            (false, true) => self.free_ranges[insert_at].start = frame,
            (false, false) => {
                if self.free_range_count == MAX_FREE_RANGES {
                    return Err(FreeError::FreeRangeCapacity);
                }
                for index in (insert_at..self.free_range_count).rev() {
                    self.free_ranges[index + 1] = self.free_ranges[index];
                }
                self.free_ranges[insert_at] = FreeRange { start: frame, end };
                self.free_range_count += 1;
            }
        }

        self.available_pages = self
            .available_pages
            .checked_add(1)
            .ok_or(FreeError::FreeRangeCapacity)?;
        Ok(())
    }

    /// Reports whether a page-aligned frame is currently owned by the allocator.
    pub fn is_frame_allocated(&self, frame: u64) -> bool {
        if frame % PAGE_SIZE != 0 {
            return false;
        }

        self.regions[..self.region_count]
            .iter()
            .any(|region| frame >= region.start && frame < region.next)
            && !self.free_ranges[..self.free_range_count]
                .iter()
                .any(|range| frame >= range.start && frame < range.end)
    }

    fn insert_region(&mut self, start: u64, end: u64) -> Result<(), InitError> {
        let mut index = 0;
        while index < self.region_count && self.regions[index].start < start {
            index += 1;
        }

        if index > 0 && self.regions[index - 1].end > start {
            return Err(InitError::OverlappingRegions);
        }
        if index < self.region_count && end > self.regions[index].start {
            return Err(InitError::OverlappingRegions);
        }
        if self.region_count == MAX_MEMORY_REGIONS {
            return Err(InitError::TooManyRegions);
        }

        for shift in (index..self.region_count).rev() {
            self.regions[shift + 1] = self.regions[shift];
        }
        self.regions[index] = Region {
            start,
            end,
            next: start,
        };
        self.region_count += 1;

        if index > 0 && self.regions[index - 1].end == self.regions[index].start {
            self.regions[index - 1].end = self.regions[index].end;
            self.remove_region(index);
            index -= 1;
        }
        if index + 1 < self.region_count && self.regions[index].end == self.regions[index + 1].start
        {
            self.regions[index].end = self.regions[index + 1].end;
            self.remove_region(index + 1);
        }

        let pages = (end - start) / PAGE_SIZE;
        self.available_pages = self
            .available_pages
            .checked_add(pages)
            .ok_or(InitError::CapacityOverflow)?;
        Ok(())
    }

    fn remove_region(&mut self, index: usize) {
        for shift in index..self.region_count - 1 {
            self.regions[shift] = self.regions[shift + 1];
        }
        self.region_count -= 1;
        self.regions[self.region_count] = Region::EMPTY;
    }

    fn remove_free_range(&mut self, index: usize) {
        for shift in index..self.free_range_count - 1 {
            self.free_ranges[shift] = self.free_ranges[shift + 1];
        }
        self.free_range_count -= 1;
        self.free_ranges[self.free_range_count] = FreeRange::EMPTY;
    }
}

pub fn is_pmm_candidate(entry: &MemoryMapEntry, reclaim_boot_services: bool) -> bool {
    if entry.attributes & EFI_MEMORY_ATTRIBUTE_RUNTIME != 0 {
        return false;
    }

    entry.typ == EFI_MEMORY_TYPE_CONVENTIONAL
        || (reclaim_boot_services
            && matches!(
                entry.typ,
                EFI_MEMORY_TYPE_BOOT_SERVICES_CODE | EFI_MEMORY_TYPE_BOOT_SERVICES_DATA
            ))
}

/// Selects the cache policy for a conventional or reclaimable Boot Services
/// descriptor after ExitBootServices.
///
/// `entries` must be a validated, non-overlapping UEFI memory map.
pub fn reclaimable_ram_cache_policy(
    entries: &[MemoryMapEntry],
    entry: &MemoryMapEntry,
) -> Result<Option<ReclaimableRamCachePolicy>, InitError> {
    if !entry.is_valid() {
        return Err(InitError::InvalidEntry);
    }
    if !is_pmm_candidate(entry, true) {
        return Ok(None);
    }

    let length = entry
        .page_count
        .checked_mul(PAGE_SIZE)
        .ok_or(InitError::InvalidEntry)?;
    let write_back_supported = udin_ubp::memory_range_has_cache_capability(
        entries,
        entry.typ,
        entry.physical_start,
        length,
        EFI_MEMORY_ATTRIBUTE_WB,
    );
    Ok(Some(if write_back_supported {
        ReclaimableRamCachePolicy::WriteBack
    } else {
        ReclaimableRamCachePolicy::Uncached
    }))
}

fn is_allocatable(entry: &MemoryMapEntry, reclaim_boot_services: bool) -> bool {
    is_pmm_candidate(entry, reclaim_boot_services)
        && entry.attributes & EFI_MEMORY_ATTRIBUTE_WB != 0
}

impl Default for FrameAllocator {
    fn default() -> Self {
        Self::empty()
    }
}

impl Default for GuardPageRegistry {
    fn default() -> Self {
        Self::empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(typ: u32, start: u64, pages: u64) -> MemoryMapEntry {
        MemoryMapEntry {
            typ,
            reserved: 0,
            physical_start: start,
            virtual_start: 0,
            page_count: pages,
            attributes: EFI_MEMORY_ATTRIBUTE_WB,
        }
    }

    fn entry_with_attributes(typ: u32, start: u64, pages: u64, attributes: u64) -> MemoryMapEntry {
        MemoryMapEntry {
            attributes,
            ..entry(typ, start, pages)
        }
    }

    #[test]
    fn allocates_conventional_pages_and_reuses_freed_frames() {
        let entries = [entry(7, 0x20_0000, 3), entry(2, 0x30_0000, 16)];
        let mut allocator = FrameAllocator::empty();
        allocator.initialize(&entries).unwrap();

        let first = allocator.allocate_frame().unwrap();
        let second = allocator.allocate_frame().unwrap();
        assert_eq!(first, 0x20_0000);
        assert_eq!(second, 0x20_1000);
        assert_eq!(allocator.available_pages(), 1);

        allocator.free_frame(first).unwrap();
        assert_eq!(allocator.available_pages(), 2);
        assert_eq!(allocator.allocate_frame(), Some(first));
        assert_eq!(allocator.available_pages(), 1);
    }

    #[test]
    fn allocates_frames_below_an_exclusive_physical_limit() {
        let entries = [entry(7, 0x1000, 4), entry(7, 0x20_0000, 2)];
        let mut allocator = FrameAllocator::empty();
        allocator.initialize(&entries).unwrap();

        assert_eq!(allocator.allocate_frame_below(0x4000), Some(0x1000));
        assert_eq!(allocator.allocate_frame_below(0x4000), Some(0x2000));
        assert_eq!(allocator.allocate_frame_below(0x4000), Some(0x3000));
        assert_eq!(allocator.allocate_frame_below(0x4000), None);
        assert_eq!(allocator.allocate_frame(), Some(0x4000));

        allocator.free_frame(0x2000).unwrap();
        assert_eq!(allocator.allocate_frame_below(0x4000), Some(0x2000));
        assert_eq!(allocator.allocate_frame_below(PAGE_SIZE), None);
    }

    #[test]
    fn ignores_non_conventional_regions_and_reserves_physical_page_zero() {
        let entries = [entry(7, 0, 4), entry(2, 0x10_0000, 8)];
        let mut allocator = FrameAllocator::empty();
        allocator.initialize(&entries).unwrap();

        assert_eq!(allocator.available_pages(), 3);
        assert_eq!(allocator.allocate_frame(), Some(PAGE_SIZE));
    }

    #[test]
    fn does_not_allocate_beyond_the_hhdm_limit() {
        let entries = [
            entry(7, 0x20_0000, 1),
            entry(7, MAX_MAPPED_PHYSICAL_ADDRESS, 2),
        ];
        let mut allocator = FrameAllocator::empty();
        allocator.initialize(&entries).unwrap();

        assert_eq!(allocator.available_pages(), 1);
        assert_eq!(allocator.allocate_frame(), Some(0x20_0000));
        assert_eq!(allocator.allocate_frame(), None);
    }

    #[test]
    fn rejects_double_free_and_unallocated_frames() {
        let entries = [entry(7, 0x40_0000, 2)];
        let mut allocator = FrameAllocator::empty();
        allocator.initialize(&entries).unwrap();
        let frame = allocator.allocate_frame().unwrap();

        allocator.free_frame(frame).unwrap();
        assert_eq!(allocator.free_frame(frame), Err(FreeError::AlreadyFree));
        assert_eq!(
            allocator.free_frame(0x80_0000),
            Err(FreeError::FrameNotAllocated)
        );
        assert_eq!(
            allocator.free_frame(frame + 1),
            Err(FreeError::UnalignedAddress)
        );
    }

    #[test]
    fn reports_allocated_frames_but_not_free_or_unmanaged_frames() {
        let entries = [entry(7, 0x40_0000, 3)];
        let mut allocator = FrameAllocator::empty();
        allocator.initialize(&entries).unwrap();

        assert!(!allocator.is_frame_allocated(0x40_0000));
        let frame = allocator.allocate_frame().unwrap();
        assert!(allocator.is_frame_allocated(frame));
        assert!(!allocator.is_frame_allocated(frame + 1));
        assert!(!allocator.is_frame_allocated(0x80_0000));

        allocator.free_frame(frame).unwrap();
        assert!(!allocator.is_frame_allocated(frame));
        assert_eq!(allocator.allocate_frame(), Some(frame));
        assert!(allocator.is_frame_allocated(frame));
    }

    #[test]
    fn rejects_overlapping_conventional_regions() {
        let entries = [entry(7, 0x20_0000, 3), entry(7, 0x20_2000, 3)];
        let mut allocator = FrameAllocator::empty();

        assert_eq!(
            allocator.initialize(&entries),
            Err(InitError::OverlappingRegions)
        );
    }

    #[test]
    fn coalesces_adjacent_frees() {
        let entries = [entry(7, 0x60_0000, 4)];
        let mut allocator = FrameAllocator::empty();
        allocator.initialize(&entries).unwrap();
        let frames = [
            allocator.allocate_frame().unwrap(),
            allocator.allocate_frame().unwrap(),
            allocator.allocate_frame().unwrap(),
        ];

        allocator.free_frame(frames[0]).unwrap();
        allocator.free_frame(frames[2]).unwrap();
        allocator.free_frame(frames[1]).unwrap();

        assert_eq!(allocator.free_range_count, 1);
        assert_eq!(allocator.available_pages(), 4);
    }

    #[test]
    fn sorts_and_merges_adjacent_regions() {
        let entries = [entry(7, 0x70_2000, 2), entry(7, 0x70_0000, 2)];
        let mut allocator = FrameAllocator::empty();
        allocator.initialize(&entries).unwrap();

        assert_eq!(allocator.available_pages(), 4);
        assert_eq!(allocator.allocate_frame(), Some(0x70_0000));
        assert_eq!(allocator.allocate_frame(), Some(0x70_1000));
        assert_eq!(allocator.allocate_frame(), Some(0x70_2000));
        assert_eq!(allocator.allocate_frame(), Some(0x70_3000));
        assert_eq!(allocator.allocate_frame(), None);
    }

    #[test]
    fn failed_reinitialization_leaves_allocator_empty() {
        let mut allocator = FrameAllocator::empty();
        allocator.initialize(&[entry(7, 0x80_0000, 4)]).unwrap();

        assert_eq!(
            allocator.initialize(&[entry(7, 0x90_0000, 2), entry(7, 0x90_1000, 2),]),
            Err(InitError::OverlappingRegions)
        );
        assert_eq!(allocator.available_pages(), 0);
        assert_eq!(allocator.allocate_frame(), None);
    }

    #[test]
    fn reclaims_only_boot_services_memory_after_exit_boot_services() {
        let entries = [
            entry(7, 0x1000, 2),
            entry(3, 0x3000, 2),
            entry(2, 0x5000, 2),
            entry(9, 0x7000, 1),
        ];
        let mut allocator = FrameAllocator::empty();

        allocator
            .initialize_after_exit_boot_services(&entries)
            .unwrap();

        assert_eq!(allocator.available_pages(), 4);
        assert_eq!(allocator.allocate_frame(), Some(0x1000));
        assert_eq!(allocator.allocate_frame(), Some(0x2000));
        assert_eq!(allocator.allocate_frame(), Some(0x3000));
        assert_eq!(allocator.allocate_frame(), Some(0x4000));
        assert_eq!(allocator.allocate_frame(), None);
        let accounting = allocator.accounting();
        assert_eq!(accounting.conventional_pages, 2);
        assert_eq!(accounting.boot_services_pages, 2);
        assert_eq!(accounting.reclaimed_boot_services_pages, 2);
        assert_eq!(accounting.loader_pages, 2);
        assert_eq!(accounting.acpi_reclaim_pages, 1);
        assert_eq!(accounting.managed_pages, 4);
    }

    #[test]
    fn does_not_reclaim_runtime_attributed_boot_services_memory() {
        let entries = [
            entry(7, 0x20_0000, 1),
            entry_with_attributes(4, 0x30_0000, 2, EFI_MEMORY_ATTRIBUTE_RUNTIME),
        ];
        let mut allocator = FrameAllocator::empty();
        allocator
            .initialize_after_exit_boot_services(&entries)
            .unwrap();

        assert_eq!(allocator.available_pages(), 1);
        assert_eq!(allocator.allocate_frame(), Some(0x20_0000));
        assert_eq!(allocator.allocate_frame(), None);
        assert_eq!(allocator.accounting().reclaimed_boot_services_pages, 0);
        assert_eq!(allocator.accounting().runtime_pages, 2);
    }

    #[test]
    fn does_not_allocate_runtime_attributed_conventional_memory() {
        let entries = [
            entry(7, 0x20_0000, 1),
            entry_with_attributes(7, 0x30_0000, 2, EFI_MEMORY_ATTRIBUTE_RUNTIME),
        ];
        let mut allocator = FrameAllocator::empty();
        allocator
            .initialize_after_exit_boot_services(&entries)
            .unwrap();

        assert_eq!(allocator.available_pages(), 1);
        assert_eq!(allocator.allocate_frame(), Some(0x20_0000));
        assert_eq!(allocator.allocate_frame(), None);
        assert_eq!(allocator.accounting().runtime_pages, 2);
    }

    #[test]
    fn does_not_allocate_reclaimable_ram_without_write_back_capability() {
        let entries = [
            entry(7, 0x20_0000, 1),
            entry_with_attributes(7, 0x30_0000, 2, 0),
            entry_with_attributes(4, 0x40_0000, 3, 0),
        ];
        let mut allocator = FrameAllocator::empty();
        allocator
            .initialize_after_exit_boot_services(&entries)
            .unwrap();

        assert_eq!(allocator.available_pages(), 1);
        assert_eq!(allocator.allocate_frame(), Some(0x20_0000));
        assert_eq!(allocator.allocate_frame(), None);
        assert_eq!(allocator.accounting().pmm_candidate_pages_without_wb, 5);
        assert_eq!(allocator.accounting().reclaimed_boot_services_pages, 0);
    }

    #[test]
    fn selects_uc_for_wb_incapable_ram_and_keeps_it_out_of_the_pmm() {
        let entries = [
            entry(EFI_MEMORY_TYPE_CONVENTIONAL, 0x20_0000, 1),
            entry_with_attributes(EFI_MEMORY_TYPE_CONVENTIONAL, 0x30_0000, 2, 0),
            entry_with_attributes(EFI_MEMORY_TYPE_BOOT_SERVICES_DATA, 0x40_0000, 3, 0),
            entry_with_attributes(
                EFI_MEMORY_TYPE_CONVENTIONAL,
                0x50_0000,
                4,
                EFI_MEMORY_ATTRIBUTE_RUNTIME,
            ),
            entry(EFI_MEMORY_TYPE_ACPI_RECLAIM, 0x60_0000, 5),
        ];

        assert_eq!(
            reclaimable_ram_cache_policy(&entries, &entries[0]),
            Ok(Some(ReclaimableRamCachePolicy::WriteBack))
        );
        assert_eq!(
            reclaimable_ram_cache_policy(&entries, &entries[1]),
            Ok(Some(ReclaimableRamCachePolicy::Uncached))
        );
        assert_eq!(
            reclaimable_ram_cache_policy(&entries, &entries[2]),
            Ok(Some(ReclaimableRamCachePolicy::Uncached))
        );
        assert_eq!(
            reclaimable_ram_cache_policy(&entries, &entries[3]),
            Ok(None)
        );
        assert_eq!(
            reclaimable_ram_cache_policy(&entries, &entries[4]),
            Ok(None)
        );

        let mut allocator = FrameAllocator::empty();
        allocator
            .initialize_after_exit_boot_services(&entries)
            .unwrap();
        assert_eq!(allocator.available_pages(), 1);
        assert_eq!(allocator.allocate_frame(), Some(0x20_0000));
        assert_eq!(allocator.allocate_frame(), None);
        assert_eq!(allocator.accounting().pmm_candidate_pages_without_wb, 5);
    }

    #[test]
    fn rejects_invalid_ram_cache_policy_descriptor() {
        let entries = [entry(EFI_MEMORY_TYPE_CONVENTIONAL, 0x20_0000, 1)];
        let invalid = entry(EFI_MEMORY_TYPE_CONVENTIONAL, 0x30_0000, 0);

        assert_eq!(
            reclaimable_ram_cache_policy(&entries, &invalid),
            Err(InitError::InvalidEntry)
        );
    }

    #[test]
    fn refuses_initialization_without_write_back_capable_ram() {
        let entries = [entry_with_attributes(7, 0x20_0000, 2, 0)];
        let mut allocator = FrameAllocator::empty();

        assert_eq!(
            allocator.initialize_after_exit_boot_services(&entries),
            Err(InitError::NoUsableMemory)
        );
        assert_eq!(allocator.available_pages(), 0);
    }

    #[test]
    fn never_allocates_uefi_unusable_memory() {
        let entries = [
            entry(EFI_MEMORY_TYPE_CONVENTIONAL, 0x20_0000, 2),
            entry(udin_ubp::EFI_MEMORY_TYPE_UNUSABLE, 0x30_0000, 3),
        ];
        let mut allocator = FrameAllocator::empty();

        allocator
            .initialize_after_exit_boot_services(&entries)
            .unwrap();

        assert_eq!(allocator.available_pages(), 2);
        assert_eq!(allocator.allocate_frame(), Some(0x20_0000));
        assert_eq!(allocator.allocate_frame(), Some(0x20_1000));
        assert_eq!(allocator.allocate_frame(), None);
        assert_eq!(allocator.accounting().other_reserved_pages, 3);
    }

    #[test]
    fn never_allocates_firmware_pal_code() {
        let entries = [
            entry(EFI_MEMORY_TYPE_CONVENTIONAL, 0x20_0000, 1),
            entry(udin_ubp::EFI_MEMORY_TYPE_PAL_CODE, 0x30_0000, 2),
        ];
        let mut allocator = FrameAllocator::empty();
        allocator
            .initialize_after_exit_boot_services(&entries)
            .unwrap();

        assert_eq!(allocator.available_pages(), 1);
        assert_eq!(allocator.allocate_frame(), Some(0x20_0000));
        assert_eq!(allocator.allocate_frame(), None);
        assert_eq!(allocator.accounting().other_reserved_pages, 2);
    }

    #[test]
    fn never_allocates_or_misclassifies_mmio_port_space() {
        let entries = [
            entry(EFI_MEMORY_TYPE_CONVENTIONAL, 0x20_0000, 1),
            entry(udin_ubp::EFI_MEMORY_TYPE_MMIO, 0x30_0000, 2),
            entry(udin_ubp::EFI_MEMORY_TYPE_MMIO_PORT_SPACE, 0x40_0000, 3),
        ];
        let mut allocator = FrameAllocator::empty();
        allocator
            .initialize_after_exit_boot_services(&entries)
            .unwrap();

        assert_eq!(allocator.available_pages(), 1);
        assert_eq!(allocator.allocate_frame(), Some(0x20_0000));
        assert_eq!(allocator.allocate_frame(), None);
        assert_eq!(allocator.accounting().mmio_pages, 5);
        assert_eq!(allocator.accounting().other_reserved_pages, 0);
    }

    #[test]
    fn never_allocates_persistent_or_unaccepted_memory() {
        let entries = [
            entry(EFI_MEMORY_TYPE_CONVENTIONAL, 0x20_0000, 1),
            entry(udin_ubp::EFI_MEMORY_TYPE_PERSISTENT, 0x30_0000, 2),
            entry(udin_ubp::EFI_MEMORY_TYPE_UNACCEPTED, 0x40_0000, 3),
        ];
        let mut allocator = FrameAllocator::empty();

        allocator
            .initialize_after_exit_boot_services(&entries)
            .unwrap();

        assert_eq!(allocator.available_pages(), 1);
        assert_eq!(allocator.allocate_frame(), Some(0x20_0000));
        assert_eq!(allocator.allocate_frame(), None);
        assert_eq!(allocator.accounting().other_reserved_pages, 5);
    }

    #[test]
    fn accounts_runtime_service_memory_types_even_without_runtime_attribute() {
        let entries = [
            entry(7, 0x20_0000, 1),
            entry(5, 0x30_0000, 1),
            entry(6, 0x40_0000, 2),
        ];
        let mut allocator = FrameAllocator::empty();
        allocator.initialize(&entries).unwrap();

        assert_eq!(allocator.available_pages(), 1);
        assert_eq!(allocator.accounting().runtime_pages, 3);
    }

    #[test]
    fn rejects_overlapping_memory_map_entries_regardless_of_type() {
        let entries = [entry(7, 0x40_0000, 4), entry(2, 0x40_2000, 2)];
        let mut allocator = FrameAllocator::empty();

        assert_eq!(
            allocator.initialize_after_exit_boot_services(&entries),
            Err(InitError::OverlappingRegions)
        );
        assert_eq!(allocator.available_pages(), 0);
    }

    #[test]
    fn accounts_for_allocatable_pages_outside_the_direct_map() {
        let entries = [entry(7, MAX_MAPPED_PHYSICAL_ADDRESS - PAGE_SIZE, 2)];
        let mut allocator = FrameAllocator::empty();
        allocator
            .initialize_after_exit_boot_services(&entries)
            .unwrap();

        assert_eq!(allocator.available_pages(), 1);
        assert_eq!(allocator.accounting().excluded_above_limit_pages, 1);
        assert_eq!(allocator.accounting().managed_pages, 1);
    }

    #[test]
    fn guard_pages_reject_invalid_addresses_and_duplicate_reservations() {
        let mut guards = GuardPageRegistry::empty();

        assert_eq!(
            guards.reserve(0xffff_9000_0000_0001),
            Err(GuardPageError::InvalidAddress)
        );
        assert_eq!(
            guards.reserve(0x0000_8000_0000_0000),
            Err(GuardPageError::InvalidAddress)
        );
        guards.reserve(0xffff_9000_0000_0000).unwrap();
        assert!(guards.contains(0xffff_9000_0000_0000));
        assert_eq!(
            guards.reserve(0xffff_9000_0000_0000),
            Err(GuardPageError::AlreadyReserved)
        );
    }

    #[test]
    fn releasing_guard_pages_makes_the_slot_available_again() {
        let mut guards = GuardPageRegistry::empty();
        guards.reserve(0xffff_9000_0000_0000).unwrap();

        guards.release(0xffff_9000_0000_0000).unwrap();
        assert!(!guards.contains(0xffff_9000_0000_0000));
        assert_eq!(
            guards.release(0xffff_9000_0000_0000),
            Err(GuardPageError::NotReserved)
        );
        guards.reserve(0xffff_9000_0000_0000).unwrap();
    }

    #[test]
    fn guard_page_registry_enforces_its_fixed_capacity() {
        let mut guards = GuardPageRegistry::empty();
        for index in 0..MAX_GUARD_PAGES {
            guards
                .reserve(0xffff_9000_0000_0000 + index as u64 * PAGE_SIZE)
                .unwrap();
        }

        let next_address = 0xffff_9000_0000_0000 + MAX_GUARD_PAGES as u64 * PAGE_SIZE;
        assert_eq!(
            guards.reserve(next_address),
            Err(GuardPageError::CapacityExceeded)
        );
        assert!(!guards.contains(next_address));
        guards.release(0xffff_9000_0000_0000).unwrap();
        guards.reserve(next_address).unwrap();
    }

    #[test]
    fn detects_mmio_ranges_that_overlap_managed_ram() {
        let entries = [entry(7, 0x20_0000, 4), entry(2, 0x30_0000, 4)];
        let mut allocator = FrameAllocator::empty();
        allocator
            .initialize_after_exit_boot_services(&entries)
            .unwrap();

        assert!(allocator.overlaps_managed_range(0x20_1000, 0x20_2000));
        assert!(allocator.overlaps_managed_range(0x1ff000, 0x201000));
        assert!(!allocator.overlaps_managed_range(0x30_0000, 0x30_1000));
        assert!(!allocator.overlaps_managed_range(0x20_4000, 0x20_5000));
        assert!(!allocator.overlaps_managed_range(0x20_2000, 0x20_2000));
    }
}
