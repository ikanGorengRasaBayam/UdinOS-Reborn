// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![no_std]

pub const UBP_VERSION: u32 = 1;
pub const UBP_MAGIC: u64 = 0x5544_494E_424F_4F54;
pub const PAGE_SIZE: u64 = 4096;
pub const HHDM_BASE: u64 = 0xffff_8000_0000_0000;
pub const KERNEL_BASE: u64 = 0xffff_ffff_8000_0000;
pub const EFI_MEMORY_TYPE_LOADER_CODE: u32 = 1;
pub const EFI_MEMORY_TYPE_LOADER_DATA: u32 = 2;
pub const EFI_MEMORY_TYPE_RESERVED: u32 = 0;
pub const EFI_MEMORY_TYPE_BOOT_SERVICES_CODE: u32 = 3;
pub const EFI_MEMORY_TYPE_BOOT_SERVICES_DATA: u32 = 4;
pub const EFI_MEMORY_TYPE_RUNTIME_SERVICES_CODE: u32 = 5;
pub const EFI_MEMORY_TYPE_RUNTIME_SERVICES_DATA: u32 = 6;
pub const EFI_MEMORY_TYPE_CONVENTIONAL: u32 = 7;
pub const EFI_MEMORY_TYPE_UNUSABLE: u32 = 8;
pub const EFI_MEMORY_TYPE_ACPI_RECLAIM: u32 = 9;
pub const EFI_MEMORY_TYPE_ACPI_NVS: u32 = 10;
pub const EFI_MEMORY_TYPE_MMIO: u32 = 11;
pub const EFI_MEMORY_TYPE_MMIO_PORT_SPACE: u32 = 12;
pub const EFI_MEMORY_TYPE_PAL_CODE: u32 = 13;
pub const EFI_MEMORY_TYPE_PERSISTENT: u32 = 14;
pub const EFI_MEMORY_TYPE_UNACCEPTED: u32 = 15;
// These descriptor bits advertise cacheability capabilities, not the active
// cache type currently used by the kernel's page tables.
pub const EFI_MEMORY_ATTRIBUTE_UC: u64 = 1 << 0;
pub const EFI_MEMORY_ATTRIBUTE_WC: u64 = 1 << 1;
pub const EFI_MEMORY_ATTRIBUTE_WT: u64 = 1 << 2;
pub const EFI_MEMORY_ATTRIBUTE_WB: u64 = 1 << 3;
pub const EFI_MEMORY_ATTRIBUTE_UCE: u64 = 1 << 4;
pub const EFI_MEMORY_ATTRIBUTE_CACHEABILITY_MASK: u64 = EFI_MEMORY_ATTRIBUTE_UC
    | EFI_MEMORY_ATTRIBUTE_WC
    | EFI_MEMORY_ATTRIBUTE_WT
    | EFI_MEMORY_ATTRIBUTE_WB
    | EFI_MEMORY_ATTRIBUTE_UCE;
pub const EFI_MEMORY_ATTRIBUTE_RUNTIME: u64 = 1 << 63;
pub const UBP_MEMORY_MAP_CAPACITY: u64 = 64 * 1024;
pub const UBP_FLAG_FRAMEBUFFER_PRESENT: u64 = 1 << 0;
pub const UBP_FLAG_FRAMEBUFFER_UNSUPPORTED: u64 = 1 << 1;
pub const FRAMEBUFFER_PIXEL_FORMAT_RGB_RESERVED_8BIT: u32 = 0;
pub const FRAMEBUFFER_PIXEL_FORMAT_BGR_RESERVED_8BIT: u32 = 1;
pub const FRAMEBUFFER_PIXEL_FORMAT_BIT_MASK: u32 = 2;

pub fn is_runtime_memory_descriptor(entry: &MemoryMapEntry) -> bool {
    entry.attributes & EFI_MEMORY_ATTRIBUTE_RUNTIME != 0
        || matches!(
            entry.typ,
            EFI_MEMORY_TYPE_RUNTIME_SERVICES_CODE | EFI_MEMORY_TYPE_RUNTIME_SERVICES_DATA
        )
}

/// Returns whether a UEFI memory type describes an MMIO resource.
pub const fn is_mmio_memory_type(memory_type: u32) -> bool {
    matches!(
        memory_type,
        EFI_MEMORY_TYPE_MMIO | EFI_MEMORY_TYPE_MMIO_PORT_SPACE
    )
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MemoryMapEntry {
    pub typ: u32,
    pub reserved: u32,
    pub physical_start: u64,
    pub virtual_start: u64,
    pub page_count: u64,
    pub attributes: u64,
}

impl MemoryMapEntry {
    pub const SIZE: usize = 40;

    pub fn is_valid(&self) -> bool {
        self.reserved == 0
            && self.physical_start % PAGE_SIZE == 0
            && self.page_count != 0
            && self
                .page_count
                .checked_mul(PAGE_SIZE)
                .and_then(|length| self.physical_start.checked_add(length))
                .is_some()
    }
}

/// Checks whether a physical range is fully covered by descriptors of one type
/// that advertise a single cacheability capability.
pub fn memory_range_has_cache_capability(
    entries: &[MemoryMapEntry],
    memory_type: u32,
    physical_start: u64,
    length: u64,
    cache_attribute: u64,
) -> bool {
    if length == 0
        || physical_start % PAGE_SIZE != 0
        || length % PAGE_SIZE != 0
        || cache_attribute.count_ones() != 1
        || cache_attribute & EFI_MEMORY_ATTRIBUTE_CACHEABILITY_MASK == 0
    {
        return false;
    }
    let Some(physical_end) = physical_start.checked_add(length) else {
        return false;
    };

    let mut cursor = physical_start;
    while cursor < physical_end {
        let mut covered_until = None;
        for entry in entries {
            if !entry.is_valid() {
                continue;
            }
            let Some(entry_end) = entry
                .page_count
                .checked_mul(PAGE_SIZE)
                .and_then(|size| entry.physical_start.checked_add(size))
            else {
                continue;
            };
            if entry.physical_start <= cursor && cursor < entry_end {
                if covered_until.is_some()
                    || entry.typ != memory_type
                    || entry.attributes & cache_attribute == 0
                {
                    return false;
                }
                covered_until = Some(entry_end);
            }
        }
        let Some(next) = covered_until else {
            return false;
        };
        if next <= cursor {
            return false;
        }
        cursor = next.min(physical_end);
    }
    true
}

const _: () = assert!(core::mem::size_of::<MemoryMapEntry>() == MemoryMapEntry::SIZE);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryMapError {
    Empty,
    InvalidEntry,
    Overflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryMapSummary {
    pub entry_count: u64,
    pub conventional_region_count: u64,
    pub conventional_pages: u64,
    pub conventional_bytes: u64,
}

pub fn summarize_memory_map(
    entries: &[MemoryMapEntry],
) -> Result<MemoryMapSummary, MemoryMapError> {
    if entries.is_empty() {
        return Err(MemoryMapError::Empty);
    }

    let entry_count = u64::try_from(entries.len()).map_err(|_| MemoryMapError::Overflow)?;
    let mut conventional_region_count = 0u64;
    let mut conventional_pages = 0u64;

    for entry in entries {
        if !entry.is_valid() {
            return Err(MemoryMapError::InvalidEntry);
        }
        if entry.typ == EFI_MEMORY_TYPE_CONVENTIONAL {
            conventional_region_count = conventional_region_count
                .checked_add(1)
                .ok_or(MemoryMapError::Overflow)?;
            conventional_pages = conventional_pages
                .checked_add(entry.page_count)
                .ok_or(MemoryMapError::Overflow)?;
        }
    }

    let conventional_bytes = conventional_pages
        .checked_mul(PAGE_SIZE)
        .ok_or(MemoryMapError::Overflow)?;

    Ok(MemoryMapSummary {
        entry_count,
        conventional_region_count,
        conventional_pages,
        conventional_bytes,
    })
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FramebufferInfo {
    pub base: u64,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    pub pixels_per_scan_line: u32,
    pub pixel_format: u32,
    pub red_mask: u32,
    pub green_mask: u32,
    pub blue_mask: u32,
}

impl FramebufferInfo {
    pub const SIZE: usize = 48;
    pub const EMPTY: Self = Self {
        base: 0,
        size: 0,
        width: 0,
        height: 0,
        pixels_per_scan_line: 0,
        pixel_format: 0,
        red_mask: 0,
        green_mask: 0,
        blue_mask: 0,
    };

    pub fn is_present(&self) -> bool {
        self.size != 0
    }

    pub fn is_valid(&self) -> bool {
        if !self.is_present() {
            return *self == Self::EMPTY;
        }
        if self.base == 0
            || self.width == 0
            || self.height == 0
            || self.pixels_per_scan_line < self.width
            || self.base.checked_add(self.size).is_none()
        {
            return false;
        }
        let Some(required_size) = u64::from(self.pixels_per_scan_line)
            .checked_mul(u64::from(self.height))
            .and_then(|pixels| pixels.checked_mul(4))
        else {
            return false;
        };
        if required_size > self.size {
            return false;
        }

        match self.pixel_format {
            FRAMEBUFFER_PIXEL_FORMAT_RGB_RESERVED_8BIT => {
                self.red_mask == 0x0000_00ff
                    && self.green_mask == 0x0000_ff00
                    && self.blue_mask == 0x00ff_0000
            }
            FRAMEBUFFER_PIXEL_FORMAT_BGR_RESERVED_8BIT => {
                self.red_mask == 0x00ff_0000
                    && self.green_mask == 0x0000_ff00
                    && self.blue_mask == 0x0000_00ff
            }
            FRAMEBUFFER_PIXEL_FORMAT_BIT_MASK => {
                valid_channel_mask(self.red_mask)
                    && valid_channel_mask(self.green_mask)
                    && valid_channel_mask(self.blue_mask)
                    && self.red_mask & self.green_mask == 0
                    && self.red_mask & self.blue_mask == 0
                    && self.green_mask & self.blue_mask == 0
            }
            _ => false,
        }
    }

    pub fn pixel_offset(&self, x: u32, y: u32) -> Option<u64> {
        if x >= self.width || y >= self.height || self.pixels_per_scan_line < self.width {
            return None;
        }
        let pixel_index = u64::from(y)
            .checked_mul(u64::from(self.pixels_per_scan_line))?
            .checked_add(u64::from(x))?;
        let offset = pixel_index.checked_mul(4)?;
        (offset.checked_add(4)? <= self.size).then_some(offset)
    }

    pub fn encode_rgb(&self, red: u8, green: u8, blue: u8) -> Option<u32> {
        if !self.is_valid() || !self.is_present() {
            return None;
        }
        Some(
            scale_channel(red, self.red_mask)
                | scale_channel(green, self.green_mask)
                | scale_channel(blue, self.blue_mask),
        )
    }
}

const _: () = assert!(core::mem::size_of::<FramebufferInfo>() == FramebufferInfo::SIZE);

fn valid_channel_mask(mask: u32) -> bool {
    if mask == 0 {
        return false;
    }
    let normalized = mask >> mask.trailing_zeros();
    normalized == u32::MAX || normalized & normalized.wrapping_add(1) == 0
}

fn scale_channel(channel: u8, mask: u32) -> u32 {
    let shift = mask.trailing_zeros();
    let maximum = mask >> shift;
    let scaled = (u64::from(channel) * u64::from(maximum) + 127) / 255;
    (scaled as u32) << shift
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UdinBootInfo {
    pub magic: u64,
    pub version: u32,
    pub header_size: u32,
    pub flags: u64,
    pub checksum: u64,
    pub memory_map: MemoryMapEntry,
    pub memory_map_offset: u64,
    pub memory_map_entry_count: u64,
    pub memory_map_entry_size: u64,
    pub framebuffer: FramebufferInfo,
    pub rsdp_address: u64,
    pub hhdm_base: u64,
    pub kernel_base: u64,
    pub kernel_physical_base: u64,
    pub kernel_virtual_entry: u64,
    pub acpi_revision: u32,
    pub cpu_count_hint: u32,
}

impl UdinBootInfo {
    pub const SIZE: usize = 192;

    pub fn validate(&self) -> bool {
        self.magic == UBP_MAGIC
            && self.version == UBP_VERSION
            && self.header_size as usize == core::mem::size_of::<UdinBootInfo>()
            && self.memory_map_offset >= Self::SIZE as u64
            && self.memory_map_offset % core::mem::align_of::<MemoryMapEntry>() as u64 == 0
            && self.memory_map_entry_count != 0
            && self.memory_map_entry_size == MemoryMapEntry::SIZE as u64
            && self
                .memory_map_entry_count
                .checked_mul(self.memory_map_entry_size)
                .filter(|size| *size <= UBP_MEMORY_MAP_CAPACITY)
                .and_then(|size| self.memory_map_offset.checked_add(size))
                .is_some()
            && self.framebuffer.is_valid()
            && (self.flags & UBP_FLAG_FRAMEBUFFER_PRESENT != 0) == self.framebuffer.is_present()
            && !(self.flags & UBP_FLAG_FRAMEBUFFER_PRESENT != 0
                && self.flags & UBP_FLAG_FRAMEBUFFER_UNSUPPORTED != 0)
            && self.checksum == self.compute_checksum()
    }

    /// Returns the map slice stored at `memory_map_offset` bytes from this structure.
    ///
    /// # Safety
    /// The caller must guarantee that the complete referenced map is readable and
    /// remains valid for the returned slice's lifetime.
    pub unsafe fn memory_map_entries(&self) -> Option<&[MemoryMapEntry]> {
        if self.memory_map_entry_size != MemoryMapEntry::SIZE as u64 {
            return None;
        }
        let offset = usize::try_from(self.memory_map_offset).ok()?;
        let count = usize::try_from(self.memory_map_entry_count).ok()?;
        let byte_len = count.checked_mul(core::mem::size_of::<MemoryMapEntry>())?;
        if offset < Self::SIZE
            || self.memory_map_entry_count == 0
            || byte_len as u64 > UBP_MEMORY_MAP_CAPACITY
            || offset % core::mem::align_of::<MemoryMapEntry>() != 0
        {
            return None;
        }
        // SAFETY: The caller guarantees the referenced allocation is readable.
        let entries = unsafe { (self as *const Self).cast::<u8>().add(offset) };
        if (entries as usize) % core::mem::align_of::<MemoryMapEntry>() != 0 {
            return None;
        }
        // SAFETY: The caller guarantees `byte_len` readable bytes at `entries`.
        let entries = unsafe { core::slice::from_raw_parts(entries.cast(), count) };
        if entries.first().copied()? != self.memory_map {
            return None;
        }
        Some(entries)
    }

    pub fn compute_checksum(&self) -> u64 {
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (self as *const Self).cast::<u8>(),
                core::mem::size_of::<UdinBootInfo>(),
            )
        };
        let mut sum = 0u64;
        for (index, byte) in bytes.iter().enumerate() {
            if index >= 24 && index < 32 {
                continue;
            }
            sum = sum.wrapping_add(u64::from(*byte)).rotate_left(7);
        }
        sum
    }

    pub fn finish_checksum(&mut self) {
        self.checksum = 0;
        self.checksum = self.compute_checksum();
    }
}

const _: () = assert!(core::mem::size_of::<UdinBootInfo>() == UdinBootInfo::SIZE);

#[cfg(test)]
mod tests {
    use super::*;

    fn framebuffer(pixel_format: u32) -> FramebufferInfo {
        let (red_mask, green_mask, blue_mask) = match pixel_format {
            FRAMEBUFFER_PIXEL_FORMAT_RGB_RESERVED_8BIT => (0x0000_00ff, 0x0000_ff00, 0x00ff_0000),
            FRAMEBUFFER_PIXEL_FORMAT_BGR_RESERVED_8BIT => (0x00ff_0000, 0x0000_ff00, 0x0000_00ff),
            _ => (0x00ff_0000, 0x0000_ff00, 0x0000_00ff),
        };
        FramebufferInfo {
            base: 0x8000_0000,
            size: 8 * 4 * 3,
            width: 7,
            height: 3,
            pixels_per_scan_line: 8,
            pixel_format,
            red_mask,
            green_mask,
            blue_mask,
        }
    }

    fn entry(typ: u32, physical_start: u64, page_count: u64) -> MemoryMapEntry {
        MemoryMapEntry {
            typ,
            reserved: 0,
            physical_start,
            virtual_start: 0,
            page_count,
            attributes: 0,
        }
    }

    fn entry_with_attributes(
        typ: u32,
        physical_start: u64,
        page_count: u64,
        attributes: u64,
    ) -> MemoryMapEntry {
        MemoryMapEntry {
            attributes,
            ..entry(typ, physical_start, page_count)
        }
    }

    #[test]
    fn identifies_mmio_and_mmio_port_space_types() {
        assert!(is_mmio_memory_type(EFI_MEMORY_TYPE_MMIO));
        assert!(is_mmio_memory_type(EFI_MEMORY_TYPE_MMIO_PORT_SPACE));
        assert!(!is_mmio_memory_type(EFI_MEMORY_TYPE_CONVENTIONAL));
        assert!(!is_mmio_memory_type(EFI_MEMORY_TYPE_RESERVED));
    }

    fn boot_info(flags: u64, framebuffer: FramebufferInfo) -> UdinBootInfo {
        UdinBootInfo {
            magic: UBP_MAGIC,
            version: UBP_VERSION,
            header_size: UdinBootInfo::SIZE as u32,
            flags,
            checksum: 0,
            memory_map: entry(7, 0x10_0000, 1),
            memory_map_offset: PAGE_SIZE,
            memory_map_entry_count: 1,
            memory_map_entry_size: MemoryMapEntry::SIZE as u64,
            framebuffer,
            rsdp_address: 0,
            hhdm_base: HHDM_BASE,
            kernel_base: KERNEL_BASE,
            kernel_physical_base: 0,
            kernel_virtual_entry: 0,
            acpi_revision: 0,
            cpu_count_hint: 1,
        }
    }

    #[test]
    fn summarizes_only_conventional_memory() {
        let entries = [
            entry(7, 0x10_0000, 256),
            entry(2, 0x20_0000, 32),
            entry(7, 0x30_0000, 128),
        ];

        let summary = summarize_memory_map(&entries).unwrap();

        assert_eq!(summary.entry_count, 3);
        assert_eq!(summary.conventional_region_count, 2);
        assert_eq!(summary.conventional_pages, 384);
        assert_eq!(summary.conventional_bytes, 384 * PAGE_SIZE);
    }

    #[test]
    fn rejects_empty_or_malformed_maps() {
        assert_eq!(summarize_memory_map(&[]), Err(MemoryMapError::Empty));
        assert_eq!(
            summarize_memory_map(&[entry(7, 0x10_0001, 1)]),
            Err(MemoryMapError::InvalidEntry)
        );
        assert_eq!(
            summarize_memory_map(&[entry(7, u64::MAX - PAGE_SIZE + 1, 1)]),
            Err(MemoryMapError::InvalidEntry)
        );
    }

    #[test]
    fn recognizes_cache_capability_across_adjacent_descriptors() {
        let entries = [
            entry_with_attributes(
                EFI_MEMORY_TYPE_MMIO,
                0x8000_0000,
                2,
                EFI_MEMORY_ATTRIBUTE_WC,
            ),
            entry_with_attributes(
                EFI_MEMORY_TYPE_MMIO,
                0x8000_2000,
                3,
                EFI_MEMORY_ATTRIBUTE_WC,
            ),
        ];

        assert!(memory_range_has_cache_capability(
            &entries,
            EFI_MEMORY_TYPE_MMIO,
            0x8000_0000,
            5 * PAGE_SIZE,
            EFI_MEMORY_ATTRIBUTE_WC,
        ));
    }

    #[test]
    fn checks_write_back_capability_for_reserved_and_firmware_descriptors() {
        for memory_type in [
            EFI_MEMORY_TYPE_RESERVED,
            EFI_MEMORY_TYPE_ACPI_RECLAIM,
            EFI_MEMORY_TYPE_ACPI_NVS,
            EFI_MEMORY_TYPE_PAL_CODE,
            EFI_MEMORY_TYPE_RUNTIME_SERVICES_CODE,
            EFI_MEMORY_TYPE_RUNTIME_SERVICES_DATA,
            EFI_MEMORY_TYPE_PERSISTENT,
        ] {
            let entries = [entry_with_attributes(
                memory_type,
                0x4000_0000,
                2,
                EFI_MEMORY_ATTRIBUTE_WB,
            )];

            assert!(memory_range_has_cache_capability(
                &entries,
                memory_type,
                0x4000_0000,
                2 * PAGE_SIZE,
                EFI_MEMORY_ATTRIBUTE_WB,
            ));

            let entries_without_write_back = [entry_with_attributes(
                memory_type,
                0x4000_0000,
                2,
                EFI_MEMORY_ATTRIBUTE_UC,
            )];
            assert!(!memory_range_has_cache_capability(
                &entries_without_write_back,
                memory_type,
                0x4000_0000,
                2 * PAGE_SIZE,
                EFI_MEMORY_ATTRIBUTE_WB,
            ));
        }
    }

    #[test]
    fn identifies_pal_code_memory_type() {
        assert_eq!(EFI_MEMORY_TYPE_PAL_CODE, 13);
        assert!(!is_mmio_memory_type(EFI_MEMORY_TYPE_PAL_CODE));
    }

    #[test]
    fn identifies_runtime_memory_by_type_or_attribute() {
        let runtime_attributed_conventional = entry_with_attributes(
            EFI_MEMORY_TYPE_CONVENTIONAL,
            0x4000_0000,
            2,
            EFI_MEMORY_ATTRIBUTE_RUNTIME | EFI_MEMORY_ATTRIBUTE_WB,
        );
        let runtime_service = entry_with_attributes(
            EFI_MEMORY_TYPE_RUNTIME_SERVICES_DATA,
            0x5000_0000,
            2,
            EFI_MEMORY_ATTRIBUTE_WB,
        );
        let ordinary_conventional = entry_with_attributes(
            EFI_MEMORY_TYPE_CONVENTIONAL,
            0x6000_0000,
            2,
            EFI_MEMORY_ATTRIBUTE_WB,
        );

        assert!(is_runtime_memory_descriptor(
            &runtime_attributed_conventional
        ));
        assert!(is_runtime_memory_descriptor(&runtime_service));
        assert!(!is_runtime_memory_descriptor(&ordinary_conventional));
    }

    #[test]
    fn rejects_cache_capability_for_gaps_wrong_type_or_missing_attribute() {
        let entries = [
            entry_with_attributes(
                EFI_MEMORY_TYPE_MMIO,
                0x8000_0000,
                1,
                EFI_MEMORY_ATTRIBUTE_WC,
            ),
            entry_with_attributes(
                EFI_MEMORY_TYPE_MMIO,
                0x8000_2000,
                1,
                EFI_MEMORY_ATTRIBUTE_WC,
            ),
            entry_with_attributes(
                EFI_MEMORY_TYPE_RESERVED,
                0x8000_3000,
                1,
                EFI_MEMORY_ATTRIBUTE_WC,
            ),
            entry_with_attributes(
                EFI_MEMORY_TYPE_MMIO,
                0x8000_4000,
                1,
                EFI_MEMORY_ATTRIBUTE_UC,
            ),
        ];

        assert!(!memory_range_has_cache_capability(
            &entries,
            EFI_MEMORY_TYPE_MMIO,
            0x8000_0000,
            2 * PAGE_SIZE,
            EFI_MEMORY_ATTRIBUTE_WC,
        ));
        assert!(!memory_range_has_cache_capability(
            &entries,
            EFI_MEMORY_TYPE_MMIO,
            0x8000_3000,
            PAGE_SIZE,
            EFI_MEMORY_ATTRIBUTE_WC,
        ));
        assert!(!memory_range_has_cache_capability(
            &entries,
            EFI_MEMORY_TYPE_MMIO,
            0x8000_4000,
            PAGE_SIZE,
            EFI_MEMORY_ATTRIBUTE_WC,
        ));
    }

    #[test]
    fn rejects_invalid_cache_capability_queries_and_overlapping_descriptors() {
        let overlapping = [
            entry_with_attributes(
                EFI_MEMORY_TYPE_MMIO,
                0x8000_0000,
                2,
                EFI_MEMORY_ATTRIBUTE_WC,
            ),
            entry_with_attributes(
                EFI_MEMORY_TYPE_MMIO,
                0x8000_1000,
                1,
                EFI_MEMORY_ATTRIBUTE_WC,
            ),
        ];
        assert!(!memory_range_has_cache_capability(
            &overlapping,
            EFI_MEMORY_TYPE_MMIO,
            0x8000_1000,
            PAGE_SIZE,
            EFI_MEMORY_ATTRIBUTE_WC,
        ));
        assert!(!memory_range_has_cache_capability(
            &overlapping,
            EFI_MEMORY_TYPE_MMIO,
            0x8000_0001,
            PAGE_SIZE,
            EFI_MEMORY_ATTRIBUTE_WC,
        ));
        assert!(!memory_range_has_cache_capability(
            &overlapping,
            EFI_MEMORY_TYPE_MMIO,
            u64::MAX - PAGE_SIZE + 1,
            PAGE_SIZE,
            EFI_MEMORY_ATTRIBUTE_WC,
        ));
        assert!(!memory_range_has_cache_capability(
            &overlapping,
            EFI_MEMORY_TYPE_MMIO,
            0x8000_0000,
            PAGE_SIZE,
            EFI_MEMORY_ATTRIBUTE_WC | EFI_MEMORY_ATTRIBUTE_UC,
        ));
    }

    #[test]
    fn rejects_conventional_page_count_overflow() {
        let entries = [entry(7, 0, u64::MAX / PAGE_SIZE), entry(7, 0, 1)];

        assert_eq!(
            summarize_memory_map(&entries),
            Err(MemoryMapError::Overflow)
        );
    }

    #[test]
    fn validates_memory_map_capacity_in_boot_info() {
        let mut info = boot_info(
            UBP_FLAG_FRAMEBUFFER_PRESENT,
            framebuffer(FRAMEBUFFER_PIXEL_FORMAT_RGB_RESERVED_8BIT),
        );
        info.finish_checksum();
        assert!(info.validate());

        info.memory_map_entry_count = UBP_MEMORY_MAP_CAPACITY / MemoryMapEntry::SIZE as u64 + 1;
        info.finish_checksum();
        assert!(!info.validate());
    }

    #[test]
    fn requires_embedded_memory_map_entry_to_match_the_array() {
        #[repr(C)]
        struct MapPayload {
            info: UdinBootInfo,
            entries: [MemoryMapEntry; 2],
        }

        let first = entry(EFI_MEMORY_TYPE_CONVENTIONAL, 0x10_0000, 1);
        let second = entry(EFI_MEMORY_TYPE_BOOT_SERVICES_DATA, 0x20_0000, 2);
        let mut payload = MapPayload {
            info: boot_info(0, FramebufferInfo::EMPTY),
            entries: [first, second],
        };
        payload.info.memory_map = first;
        payload.info.memory_map_offset = UdinBootInfo::SIZE as u64;
        payload.info.memory_map_entry_count = payload.entries.len() as u64;

        let map = unsafe { payload.info.memory_map_entries() }.unwrap();
        assert!(map == &payload.entries[..]);

        payload.info.memory_map = second;
        assert!(unsafe { payload.info.memory_map_entries() }.is_none());
    }

    #[test]
    fn validates_framebuffer_flag_consistency() {
        let mut info = boot_info(UBP_FLAG_FRAMEBUFFER_UNSUPPORTED, FramebufferInfo::EMPTY);
        info.finish_checksum();
        assert!(info.validate());

        info.flags = UBP_FLAG_FRAMEBUFFER_PRESENT;
        info.finish_checksum();
        assert!(!info.validate());

        info.flags = UBP_FLAG_FRAMEBUFFER_PRESENT | UBP_FLAG_FRAMEBUFFER_UNSUPPORTED;
        info.finish_checksum();
        assert!(!info.validate());

        info.flags = UBP_FLAG_FRAMEBUFFER_UNSUPPORTED;
        info.framebuffer = framebuffer(FRAMEBUFFER_PIXEL_FORMAT_RGB_RESERVED_8BIT);
        info.finish_checksum();
        assert!(!info.validate());
    }

    #[test]
    fn validates_standard_framebuffer_pixel_formats() {
        assert!(FramebufferInfo::EMPTY.is_valid());
        assert!(framebuffer(FRAMEBUFFER_PIXEL_FORMAT_RGB_RESERVED_8BIT).is_valid());
        assert!(framebuffer(FRAMEBUFFER_PIXEL_FORMAT_BGR_RESERVED_8BIT).is_valid());
        assert!(framebuffer(FRAMEBUFFER_PIXEL_FORMAT_BIT_MASK).is_valid());
    }

    #[test]
    fn encodes_rgb_channels_for_supported_framebuffer_formats() {
        let rgb = framebuffer(FRAMEBUFFER_PIXEL_FORMAT_RGB_RESERVED_8BIT);
        assert_eq!(rgb.encode_rgb(0x12, 0x34, 0x56), Some(0x0056_3412));

        let bgr = framebuffer(FRAMEBUFFER_PIXEL_FORMAT_BGR_RESERVED_8BIT);
        assert_eq!(bgr.encode_rgb(0x12, 0x34, 0x56), Some(0x0012_3456));

        let mut rgb565 = framebuffer(FRAMEBUFFER_PIXEL_FORMAT_BIT_MASK);
        rgb565.red_mask = 0xf800;
        rgb565.green_mask = 0x07e0;
        rgb565.blue_mask = 0x001f;
        assert_eq!(rgb565.encode_rgb(255, 128, 0), Some(0xfc00));
    }

    #[test]
    fn computes_framebuffer_pixel_offsets_with_stride_and_bounds() {
        let info = framebuffer(FRAMEBUFFER_PIXEL_FORMAT_RGB_RESERVED_8BIT);
        assert_eq!(info.pixel_offset(0, 0), Some(0));
        assert_eq!(info.pixel_offset(6, 2), Some(88));
        assert_eq!(info.pixel_offset(7, 2), None);
        assert_eq!(info.pixel_offset(0, 3), None);
    }

    #[test]
    fn rejects_invalid_framebuffer_dimensions_ranges_and_masks() {
        let mut info = framebuffer(FRAMEBUFFER_PIXEL_FORMAT_RGB_RESERVED_8BIT);
        info.pixels_per_scan_line = info.width - 1;
        assert!(!info.is_valid());

        let mut info = framebuffer(FRAMEBUFFER_PIXEL_FORMAT_RGB_RESERVED_8BIT);
        info.size -= 1;
        assert!(!info.is_valid());

        let mut info = framebuffer(FRAMEBUFFER_PIXEL_FORMAT_RGB_RESERVED_8BIT);
        info.base = u64::MAX - info.size + 1;
        assert!(!info.is_valid());

        let mut info = framebuffer(FRAMEBUFFER_PIXEL_FORMAT_BIT_MASK);
        info.green_mask = info.red_mask;
        assert!(!info.is_valid());

        let mut info = framebuffer(FRAMEBUFFER_PIXEL_FORMAT_BIT_MASK);
        info.blue_mask = 0x0000_0055;
        assert!(!info.is_valid());
    }
}
