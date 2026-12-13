// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![no_std]

#[cfg(test)]
extern crate std;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryBar {
    pub base: u64,
    pub size: u64,
    pub prefetchable: bool,
}

pub const PCI_CAPABILITY_MSI: u8 = 0x05;
pub const PCI_CAPABILITY_PCIE: u8 = 0x10;
pub const PCI_CAPABILITY_MSIX: u8 = 0x11;
const CAPABILITY_LIST_START: u8 = 0x40;
const CAPABILITY_LIST_END: u8 = 0xfc;
const CONFIG_SPACE_SIZE: u16 = 0x100;
const CAPABILITY_SLOT_COUNT: usize =
    ((CAPABILITY_LIST_END - CAPABILITY_LIST_START) / 4 + 1) as usize;
const MAX_MCFG_ALLOCATIONS: usize = 32;
const ECAM_CONFIGURATION_SIZE: u16 = 4096;
const EXTENDED_CAPABILITY_START: u16 = 0x100;
const EXTENDED_CAPABILITY_END: u16 = 0x0ffc;
const EXTENDED_CAPABILITY_SLOT_COUNT: usize =
    ((EXTENDED_CAPABILITY_END - EXTENDED_CAPABILITY_START) / 4 + 1) as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MsiCapabilityInfo {
    pub offset: u8,
    pub enabled: bool,
    pub max_messages: u8,
    pub enabled_messages: u8,
    pub address_64bit: bool,
    pub per_vector_masking: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MsixRegion {
    pub bar_index: u8,
    pub offset: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MsixCapabilityInfo {
    pub offset: u8,
    pub table_size: u16,
    pub enabled: bool,
    pub function_masked: bool,
    pub table: MsixRegion,
    pub pending_bit_array: MsixRegion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapabilityListSummary {
    pub capability_count: u8,
    pub pcie: bool,
    pub msi: Option<MsiCapabilityInfo>,
    pub msix: Option<MsixCapabilityInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct McfgAllocation {
    pub base: u64,
    pub segment: u16,
    pub start_bus: u8,
    pub end_bus: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct McfgTable {
    allocations: [Option<McfgAllocation>; MAX_MCFG_ALLOCATIONS],
    allocation_count: usize,
}

impl McfgTable {
    pub fn allocation_count(&self) -> usize {
        self.allocation_count
    }

    pub fn allocation(&self, index: usize) -> Option<McfgAllocation> {
        self.allocations.get(index).copied().flatten()
    }

    pub fn allocation_for(&self, segment: u16, bus: u8) -> Option<McfgAllocation> {
        self.allocations[..self.allocation_count]
            .iter()
            .flatten()
            .copied()
            .find(|allocation| {
                allocation.segment == segment
                    && (allocation.start_bus..=allocation.end_bus).contains(&bus)
            })
    }

    pub fn config_address(
        &self,
        segment: u16,
        bus: u8,
        device: u8,
        function: u8,
        register_offset: u16,
    ) -> Option<u64> {
        if device >= 32 || function >= 8 || register_offset >= ECAM_CONFIGURATION_SIZE {
            return None;
        }
        let allocation = self.allocation_for(segment, bus)?;
        let bus_offset = u64::from(bus - allocation.start_bus) << 20;
        let device_offset = u64::from(device) << 15;
        let function_offset = u64::from(function) << 12;
        allocation
            .base
            .checked_add(bus_offset)?
            .checked_add(device_offset)?
            .checked_add(function_offset)?
            .checked_add(u64::from(register_offset))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtendedCapabilitySummary {
    pub capability_count: u16,
    pub first_capability_id: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilityListError {
    PointerOutOfRange,
    MisalignedPointer,
    CycleDetected,
    DuplicateMsiCapability,
    DuplicateMsixCapability,
    MsiCapabilityOutOfBounds,
    InvalidMsiMessageCount,
    InvalidMsiReservedBits,
    MsixCapabilityOutOfBounds,
    InvalidMsixReservedBits,
    InvalidMsixBarIndex,
    McfgTooShort,
    McfgSignatureMismatch,
    McfgLengthMismatch,
    McfgChecksumMismatch,
    McfgReservedFieldNonzero,
    McfgInvalidEntryArray,
    McfgTooManyAllocations,
    McfgInvalidBase,
    McfgInvalidBaseAlignment,
    McfgInvalidBusRange,
    McfgAddressOverflow,
    McfgOverlappingBusRanges,
    McfgOverlappingAddressRanges,
    ExtendedCapabilityPointerOutOfRange,
    ExtendedCapabilityMisalignedPointer,
    ExtendedCapabilityCycleDetected,
    ExtendedCapabilityInvalidHeader,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MsixLayoutError {
    InvalidTableSize,
    BarIndexOutOfRange,
    MissingTableBar,
    MissingPendingBitArrayBar,
    TableOutsideBar,
    PendingBitArrayOutsideBar,
    TableAndPendingBitArrayOverlap,
}

/// Parses the conventional PCI capability list using aligned configuration
/// dword reads. The caller must first check the status capability-list bit and
/// obtain the correct pointer register for the header type. This does not
/// parse PCIe extended capabilities or enable any device feature.
pub fn parse_capability_list(
    mut pointer: u8,
    mut read_config_dword: impl FnMut(u8) -> u32,
) -> Result<CapabilityListSummary, CapabilityListError> {
    let mut visited = [false; CAPABILITY_SLOT_COUNT];
    let mut summary = CapabilityListSummary {
        capability_count: 0,
        pcie: false,
        msi: None,
        msix: None,
    };

    while pointer != 0 {
        if !(CAPABILITY_LIST_START..=CAPABILITY_LIST_END).contains(&pointer) {
            return Err(CapabilityListError::PointerOutOfRange);
        }
        if pointer & 0x3 != 0 {
            return Err(CapabilityListError::MisalignedPointer);
        }

        let slot = usize::from((pointer - CAPABILITY_LIST_START) / 4);
        if visited[slot] {
            return Err(CapabilityListError::CycleDetected);
        }
        visited[slot] = true;

        let offset = pointer;
        let header = read_config_dword(offset);
        let capability_id = header as u8;
        pointer = (header >> 8) as u8;
        summary.capability_count += 1;
        match capability_id {
            PCI_CAPABILITY_MSI => {
                if summary.msi.is_some() {
                    return Err(CapabilityListError::DuplicateMsiCapability);
                }
                summary.msi = Some(parse_msi_capability(offset, (header >> 16) as u16)?);
            }
            PCI_CAPABILITY_PCIE => summary.pcie = true,
            PCI_CAPABILITY_MSIX => {
                if summary.msix.is_some() {
                    return Err(CapabilityListError::DuplicateMsixCapability);
                }
                summary.msix = Some(parse_msix_capability(
                    offset,
                    (header >> 16) as u16,
                    &mut read_config_dword,
                )?);
            }
            _ => {}
        }
    }

    Ok(summary)
}

fn parse_msi_capability(
    offset: u8,
    control: u16,
) -> Result<MsiCapabilityInfo, CapabilityListError> {
    let max_message_code = ((control >> 1) & 0x7) as u8;
    let enabled_message_code = ((control >> 4) & 0x7) as u8;
    if max_message_code > 5 || enabled_message_code > 5 || enabled_message_code > max_message_code {
        return Err(CapabilityListError::InvalidMsiMessageCount);
    }
    if control & 0xfe00 != 0 {
        return Err(CapabilityListError::InvalidMsiReservedBits);
    }

    let address_64bit = control & (1 << 7) != 0;
    let per_vector_masking = control & (1 << 8) != 0;
    let capability_length = match (address_64bit, per_vector_masking) {
        (false, false) => 10,
        (true, false) => 14,
        (false, true) => 20,
        (true, true) => 24,
    };
    if u16::from(offset) + capability_length > CONFIG_SPACE_SIZE {
        return Err(CapabilityListError::MsiCapabilityOutOfBounds);
    }

    Ok(MsiCapabilityInfo {
        offset,
        enabled: control & 1 != 0,
        max_messages: 1 << max_message_code,
        enabled_messages: 1 << enabled_message_code,
        address_64bit,
        per_vector_masking,
    })
}

fn parse_msix_capability(
    offset: u8,
    control: u16,
    read_config_dword: &mut impl FnMut(u8) -> u32,
) -> Result<MsixCapabilityInfo, CapabilityListError> {
    if u16::from(offset) + 12 > CONFIG_SPACE_SIZE {
        return Err(CapabilityListError::MsixCapabilityOutOfBounds);
    }
    if control & 0x3800 != 0 {
        return Err(CapabilityListError::InvalidMsixReservedBits);
    }

    let table = read_config_dword(offset + 4);
    let pending_bit_array = read_config_dword(offset + 8);
    let table_bar_index = (table & 0x7) as u8;
    let pending_bar_index = (pending_bit_array & 0x7) as u8;
    if table_bar_index >= MAX_BARS as u8 || pending_bar_index >= MAX_BARS as u8 {
        return Err(CapabilityListError::InvalidMsixBarIndex);
    }

    Ok(MsixCapabilityInfo {
        offset,
        table_size: (control & 0x07ff) + 1,
        enabled: control & (1 << 15) != 0,
        function_masked: control & (1 << 14) != 0,
        table: MsixRegion {
            bar_index: table_bar_index,
            offset: table & !0x7,
        },
        pending_bit_array: MsixRegion {
            bar_index: pending_bar_index,
            offset: pending_bit_array & !0x7,
        },
    })
}

/// Checks that MSI-X table and pending-bit array regions fit their memory BARs.
/// This only validates metadata; it does not access either device region.
pub fn validate_msix_layout(
    capability: MsixCapabilityInfo,
    bar_count: usize,
    table_bar: Option<MemoryBar>,
    pending_bit_array_bar: Option<MemoryBar>,
) -> Result<(), MsixLayoutError> {
    if capability.table_size == 0 {
        return Err(MsixLayoutError::InvalidTableSize);
    }
    if usize::from(capability.table.bar_index) >= bar_count
        || usize::from(capability.pending_bit_array.bar_index) >= bar_count
    {
        return Err(MsixLayoutError::BarIndexOutOfRange);
    }

    let table_bar = table_bar.ok_or(MsixLayoutError::MissingTableBar)?;
    let pending_bit_array_bar =
        pending_bit_array_bar.ok_or(MsixLayoutError::MissingPendingBitArrayBar)?;
    let table_length = u64::from(capability.table_size) * 16;
    let pending_bit_array_length = u64::from(capability.table_size).div_ceil(64) * 8;
    let table_end = u64::from(capability.table.offset)
        .checked_add(table_length)
        .ok_or(MsixLayoutError::TableOutsideBar)?;
    let pending_bit_array_end = u64::from(capability.pending_bit_array.offset)
        .checked_add(pending_bit_array_length)
        .ok_or(MsixLayoutError::PendingBitArrayOutsideBar)?;
    if table_end > table_bar.size {
        return Err(MsixLayoutError::TableOutsideBar);
    }
    if pending_bit_array_end > pending_bit_array_bar.size {
        return Err(MsixLayoutError::PendingBitArrayOutsideBar);
    }
    if capability.table.bar_index == capability.pending_bit_array.bar_index
        && u64::from(capability.table.offset) < pending_bit_array_end
        && u64::from(capability.pending_bit_array.offset) < table_end
    {
        return Err(MsixLayoutError::TableAndPendingBitArrayOverlap);
    }

    Ok(())
}

/// Parses and validates an ACPI MCFG table, including its SDT header/checksum.
pub fn parse_mcfg_table(table: &[u8]) -> Result<McfgTable, CapabilityListError> {
    if table.len() < 44 {
        return Err(CapabilityListError::McfgTooShort);
    }
    if &table[..4] != b"MCFG" {
        return Err(CapabilityListError::McfgSignatureMismatch);
    }
    if usize::try_from(read_u32_le(table, 4)?).ok() != Some(table.len()) {
        return Err(CapabilityListError::McfgLengthMismatch);
    }
    if table.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)) != 0 {
        return Err(CapabilityListError::McfgChecksumMismatch);
    }
    if table[36..44].iter().any(|byte| *byte != 0) {
        return Err(CapabilityListError::McfgReservedFieldNonzero);
    }
    let entries_length = table.len() - 44;
    if entries_length % 16 != 0 {
        return Err(CapabilityListError::McfgInvalidEntryArray);
    }
    let allocation_count = entries_length / 16;
    if allocation_count > MAX_MCFG_ALLOCATIONS {
        return Err(CapabilityListError::McfgTooManyAllocations);
    }

    let mut allocations: [Option<McfgAllocation>; MAX_MCFG_ALLOCATIONS] =
        [None; MAX_MCFG_ALLOCATIONS];
    for (index, entry) in table[44..].chunks_exact(16).enumerate() {
        let base = read_u64_le(entry, 0)?;
        let segment = read_u16_le(entry, 8)?;
        let start_bus = entry[10];
        let end_bus = entry[11];
        if entry[12..16].iter().any(|byte| *byte != 0) {
            return Err(CapabilityListError::McfgReservedFieldNonzero);
        }
        if base & 0x000f_ffff != 0 {
            return Err(CapabilityListError::McfgInvalidBaseAlignment);
        }
        if base == 0 {
            return Err(CapabilityListError::McfgInvalidBase);
        }
        if start_bus > end_bus {
            return Err(CapabilityListError::McfgInvalidBusRange);
        }
        let bus_count = u64::from(end_bus - start_bus) + 1;
        let range_length = bus_count << 20;
        let end = base
            .checked_add(range_length)
            .ok_or(CapabilityListError::McfgAddressOverflow)?;
        let allocation = McfgAllocation {
            base,
            segment,
            start_bus,
            end_bus,
        };
        for previous in allocations[..index].iter().flatten() {
            if previous.segment == segment
                && previous.start_bus <= end_bus
                && start_bus <= previous.end_bus
            {
                return Err(CapabilityListError::McfgOverlappingBusRanges);
            }
            let previous_end = mcfg_allocation_end(*previous)?;
            if base < previous_end && previous.base < end {
                return Err(CapabilityListError::McfgOverlappingAddressRanges);
            }
        }
        allocations[index] = Some(allocation);
    }
    Ok(McfgTable {
        allocations,
        allocation_count,
    })
}

/// Parses PCIe extended capabilities through the complete 4 KiB ECAM function
/// configuration space. An all-zero first header means no extended list.
pub fn parse_extended_capabilities(
    pointer: u16,
    read_config_dword: impl FnMut(u16) -> u32,
) -> Result<ExtendedCapabilitySummary, CapabilityListError> {
    parse_extended_capabilities_with_observer(pointer, read_config_dword, |_, _| {})
}

/// Parses the extended-capability chain and reports each validated header.
pub fn parse_extended_capabilities_with_observer(
    mut pointer: u16,
    mut read_config_dword: impl FnMut(u16) -> u32,
    mut observe: impl FnMut(u16, u32),
) -> Result<ExtendedCapabilitySummary, CapabilityListError> {
    let mut visited = [false; EXTENDED_CAPABILITY_SLOT_COUNT];
    let mut summary = ExtendedCapabilitySummary {
        capability_count: 0,
        first_capability_id: None,
    };

    while pointer != 0 {
        if !(EXTENDED_CAPABILITY_START..=EXTENDED_CAPABILITY_END).contains(&pointer) {
            return Err(CapabilityListError::ExtendedCapabilityPointerOutOfRange);
        }
        if pointer & 0x3 != 0 {
            return Err(CapabilityListError::ExtendedCapabilityMisalignedPointer);
        }
        let slot = usize::from((pointer - EXTENDED_CAPABILITY_START) / 4);
        if visited[slot] {
            return Err(CapabilityListError::ExtendedCapabilityCycleDetected);
        }
        visited[slot] = true;

        let header = read_config_dword(pointer);
        if header == 0 && summary.capability_count == 0 {
            return Ok(summary);
        }
        let capability_id = header as u16;
        let version = ((header >> 16) & 0xf) as u8;
        let next = ((header >> 20) & 0xfff) as u16;
        if capability_id == 0 || capability_id == u16::MAX || version == 0 {
            return Err(CapabilityListError::ExtendedCapabilityInvalidHeader);
        }
        observe(pointer, header);
        summary.first_capability_id.get_or_insert(capability_id);
        summary.capability_count = summary.capability_count.saturating_add(1);
        pointer = next;
    }
    Ok(summary)
}

fn mcfg_allocation_end(allocation: McfgAllocation) -> Result<u64, CapabilityListError> {
    let bus_count = u64::from(allocation.end_bus - allocation.start_bus) + 1;
    allocation
        .base
        .checked_add(bus_count << 20)
        .ok_or(CapabilityListError::McfgAddressOverflow)
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16, CapabilityListError> {
    let value = bytes
        .get(offset..offset + 2)
        .ok_or(CapabilityListError::McfgTooShort)?;
    Ok(u16::from_le_bytes([value[0], value[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, CapabilityListError> {
    let value = bytes
        .get(offset..offset + 4)
        .ok_or(CapabilityListError::McfgTooShort)?;
    Ok(u32::from_le_bytes([value[0], value[1], value[2], value[3]]))
}

fn read_u64_le(bytes: &[u8], offset: usize) -> Result<u64, CapabilityListError> {
    let value = bytes
        .get(offset..offset + 8)
        .ok_or(CapabilityListError::McfgTooShort)?;
    Ok(u64::from_le_bytes([
        value[0], value[1], value[2], value[3], value[4], value[5], value[6], value[7],
    ]))
}

const MAX_BARS: usize = 6;

/// Checks a prefetchable BAR against UEFI WC capabilities.
///
/// The caller must separately ensure PAT support before changing mappings.
pub fn uefi_advertises_write_combining(
    bar: MemoryBar,
    memory_map: &[udin_ubp::MemoryMapEntry],
) -> bool {
    if !bar.prefetchable {
        return false;
    }
    let Some((start, rounded_end)) = page_aligned_extent(bar.base, bar.size) else {
        return false;
    };
    udin_ubp::memory_range_has_cache_capability(
        memory_map,
        udin_ubp::EFI_MEMORY_TYPE_MMIO,
        start,
        rounded_end - start,
        udin_ubp::EFI_MEMORY_ATTRIBUTE_WC,
    )
}

/// Blocks WC for a range when a non-prefetchable BAR shares any covered page.
/// Invalid range arithmetic blocks conservatively.
pub fn blocks_write_combining_for_range(
    bar: MemoryBar,
    range_start: u64,
    range_length: u64,
) -> bool {
    if bar.prefetchable {
        return false;
    }
    if range_length == 0
        || range_start % udin_ubp::PAGE_SIZE != 0
        || range_length % udin_ubp::PAGE_SIZE != 0
    {
        return true;
    }
    let Some((bar_start, bar_end)) = page_aligned_extent(bar.base, bar.size) else {
        return true;
    };
    let Some(range_end) = range_start.checked_add(range_length) else {
        return true;
    };
    bar_start < range_end && range_start < bar_end
}

fn page_aligned_extent(base: u64, size: u64) -> Option<(u64, u64)> {
    if size == 0 {
        return None;
    }
    let end = base.checked_add(size)?;
    let start = base & !(udin_ubp::PAGE_SIZE - 1);
    let rounded_end = end.checked_add(udin_ubp::PAGE_SIZE - 1)? & !(udin_ubp::PAGE_SIZE - 1);
    (rounded_end > start).then_some((start, rounded_end))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarDecodeError {
    UnexpectedUpperHalf,
    MissingUpperHalf,
    ReservedMemoryType,
    InvalidSize,
    MisalignedBase,
    AddressOverflow,
}

pub fn decode_memory_bar(
    base_low: u32,
    mask_low: u32,
    base_high: Option<u32>,
    mask_high: Option<u32>,
) -> Result<Option<MemoryBar>, BarDecodeError> {
    let memory_type = (base_low >> 1) & 0x3;
    let (base, mask, address_mask, width_mask) = match memory_type {
        0 => {
            if base_high.is_some() || mask_high.is_some() {
                return Err(BarDecodeError::UnexpectedUpperHalf);
            }
            (
                u64::from(base_low & 0xffff_fff0),
                u64::from(mask_low & 0xffff_fff0),
                0xffff_fff0,
                0xffff_ffff,
            )
        }
        1 => {
            if base_high.is_some() || mask_high.is_some() {
                return Err(BarDecodeError::UnexpectedUpperHalf);
            }
            (
                u64::from(base_low & 0x000f_fff0),
                u64::from(mask_low & 0x000f_fff0),
                0x000f_fff0,
                0x000f_ffff,
            )
        }
        2 => {
            let (Some(base_high), Some(mask_high)) = (base_high, mask_high) else {
                return Err(BarDecodeError::MissingUpperHalf);
            };
            (
                (u64::from(base_high) << 32) | u64::from(base_low & 0xffff_fff0),
                (u64::from(mask_high) << 32) | u64::from(mask_low & 0xffff_fff0),
                u64::MAX & !0xf,
                u64::MAX,
            )
        }
        _ => return Err(BarDecodeError::ReservedMemoryType),
    };

    if mask == 0 {
        return Ok(None);
    }

    let size = (!mask & width_mask).wrapping_add(1);
    if size == 0 || !size.is_power_of_two() {
        return Err(BarDecodeError::InvalidSize);
    }
    if base & !address_mask != 0 || base % size != 0 {
        return Err(BarDecodeError::MisalignedBase);
    }
    base.checked_add(size)
        .ok_or(BarDecodeError::AddressOverflow)?;

    Ok(Some(MemoryBar {
        base,
        size,
        prefetchable: base_low & 0x8 != 0,
    }))
}

#[cfg(test)]
mod tests {
    use super::{
        blocks_write_combining_for_range, decode_memory_bar, parse_capability_list,
        parse_extended_capabilities, parse_extended_capabilities_with_observer, parse_mcfg_table,
        uefi_advertises_write_combining, validate_msix_layout, BarDecodeError, CapabilityListError,
        McfgAllocation, MemoryBar, MsiCapabilityInfo, MsixCapabilityInfo, MsixLayoutError,
        MsixRegion, PCI_CAPABILITY_MSI, PCI_CAPABILITY_MSIX, PCI_CAPABILITY_PCIE,
    };
    use std::vec;
    use std::vec::Vec;

    fn mmio_entry(
        physical_start: u64,
        page_count: u64,
        attributes: u64,
    ) -> udin_ubp::MemoryMapEntry {
        udin_ubp::MemoryMapEntry {
            typ: udin_ubp::EFI_MEMORY_TYPE_MMIO,
            reserved: 0,
            physical_start,
            virtual_start: 0,
            page_count,
            attributes,
        }
    }

    fn mcfg_table(allocations: &[(u64, u16, u8, u8)]) -> Vec<u8> {
        let mut table = vec![0u8; 44 + allocations.len() * 16];
        table[..4].copy_from_slice(b"MCFG");
        let length = table.len() as u32;
        table[4..8].copy_from_slice(&length.to_le_bytes());
        for (index, (base, segment, start_bus, end_bus)) in allocations.iter().enumerate() {
            let start = 44 + index * 16;
            table[start..start + 8].copy_from_slice(&base.to_le_bytes());
            table[start + 8..start + 10].copy_from_slice(&segment.to_le_bytes());
            table[start + 10] = *start_bus;
            table[start + 11] = *end_bus;
        }
        let checksum =
            0u8.wrapping_sub(table.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
        table[9] = checksum;
        table
    }

    #[test]
    fn parses_bounded_capability_chain_and_finds_msi_and_msix() {
        let mut config = [0u32; 64];
        config[0x40 / 4] = (0x48 << 8) | u32::from(PCI_CAPABILITY_PCIE);
        config[0x48 / 4] = (0x50 << 8) | u32::from(PCI_CAPABILITY_MSI);
        config[0x50 / 4] = u32::from(PCI_CAPABILITY_MSIX);

        let summary =
            parse_capability_list(0x40, |offset| config[usize::from(offset) / 4]).unwrap();
        assert_eq!(summary.capability_count, 3);
        assert!(summary.pcie);
        assert_eq!(summary.msi.unwrap().offset, 0x48);
        assert_eq!(summary.msix.unwrap().offset, 0x50);
    }

    #[test]
    fn accepts_an_empty_list_and_the_full_valid_pointer_range() {
        let empty = parse_capability_list(0, |_| unreachable!()).unwrap();
        assert_eq!(empty.capability_count, 0);
        assert_eq!(empty.msi, None);
        assert_eq!(empty.msix, None);

        let mut config = [0u32; 64];
        for slot in 0..48usize {
            let offset = 0x40 + (slot as u8) * 4;
            let next = if slot == 47 { 0 } else { offset + 4 };
            config[usize::from(offset) / 4] = 0x80 | (u32::from(next) << 8);
        }
        let summary =
            parse_capability_list(0x40, |offset| config[usize::from(offset) / 4]).unwrap();
        assert_eq!(summary.capability_count, 48);
    }

    #[test]
    fn rejects_invalid_capability_pointers_and_cycles() {
        assert_eq!(
            parse_capability_list(0x3c, |_| unreachable!()),
            Err(CapabilityListError::PointerOutOfRange)
        );
        assert_eq!(
            parse_capability_list(0x41, |_| unreachable!()),
            Err(CapabilityListError::MisalignedPointer)
        );
        assert_eq!(
            parse_capability_list(0xfd, |_| unreachable!()),
            Err(CapabilityListError::PointerOutOfRange)
        );

        let mut config = [0u32; 64];
        config[0x40 / 4] = 0x0000_4401;
        config[0x44 / 4] = 0x0000_4002;
        assert_eq!(
            parse_capability_list(0x40, |offset| config[usize::from(offset) / 4]),
            Err(CapabilityListError::CycleDetected)
        );
    }

    #[test]
    fn rejects_invalid_pointer_in_the_middle_of_a_capability_chain() {
        let mut config = [0u32; 64];
        config[0x40 / 4] = 0x0000_3c01;
        assert_eq!(
            parse_capability_list(0x40, |offset| config[usize::from(offset) / 4]),
            Err(CapabilityListError::PointerOutOfRange)
        );
    }

    #[test]
    fn decodes_msi_controls_without_changing_device_state() {
        let mut config = [0u32; 64];
        let control = 1 | (2 << 1) | (1 << 4) | (1 << 7) | (1 << 8);
        config[0x40 / 4] = (control << 16) | u32::from(PCI_CAPABILITY_MSI);
        let summary =
            parse_capability_list(0x40, |offset| config[usize::from(offset) / 4]).unwrap();

        assert_eq!(
            summary.msi,
            Some(MsiCapabilityInfo {
                offset: 0x40,
                enabled: true,
                max_messages: 4,
                enabled_messages: 2,
                address_64bit: true,
                per_vector_masking: true,
            })
        );
        assert_eq!(config[0x40 / 4] >> 16, control);
    }

    #[test]
    fn rejects_msi_capability_with_invalid_counts_or_truncated_layout() {
        let mut config = [0u32; 64];
        config[0x40 / 4] = (7 << 17) | u32::from(PCI_CAPABILITY_MSI);
        assert_eq!(
            parse_capability_list(0x40, |offset| config[usize::from(offset) / 4]),
            Err(CapabilityListError::InvalidMsiMessageCount)
        );

        config[0x40 / 4] = (1 << 25) | u32::from(PCI_CAPABILITY_MSI);
        assert_eq!(
            parse_capability_list(0x40, |offset| config[usize::from(offset) / 4]),
            Err(CapabilityListError::InvalidMsiReservedBits)
        );

        config[0xfc / 4] = u32::from(PCI_CAPABILITY_MSI);
        assert_eq!(
            parse_capability_list(0xfc, |offset| config[usize::from(offset) / 4]),
            Err(CapabilityListError::MsiCapabilityOutOfBounds)
        );
    }

    #[test]
    fn decodes_msix_table_and_pending_bit_array_metadata() {
        let mut config = [0u32; 64];
        let control = 7 | (1 << 14) | (1 << 15);
        config[0x40 / 4] = (control << 16) | u32::from(PCI_CAPABILITY_MSIX);
        config[0x44 / 4] = 0x1000 | 2;
        config[0x48 / 4] = 0x2000 | 3;
        let summary =
            parse_capability_list(0x40, |offset| config[usize::from(offset) / 4]).unwrap();

        assert_eq!(
            summary.msix,
            Some(MsixCapabilityInfo {
                offset: 0x40,
                table_size: 8,
                enabled: true,
                function_masked: true,
                table: MsixRegion {
                    bar_index: 2,
                    offset: 0x1000,
                },
                pending_bit_array: MsixRegion {
                    bar_index: 3,
                    offset: 0x2000,
                },
            })
        );
        assert_eq!(config[0x40 / 4] >> 16, control);
    }

    #[test]
    fn rejects_msix_capability_out_of_bounds_reserved_bits_and_invalid_bars() {
        let mut config = [0u32; 64];
        config[0x40 / 4] = (0x0800 << 16) | u32::from(PCI_CAPABILITY_MSIX);
        assert_eq!(
            parse_capability_list(0x40, |offset| config[usize::from(offset) / 4]),
            Err(CapabilityListError::InvalidMsixReservedBits)
        );

        config[0x40 / 4] = u32::from(PCI_CAPABILITY_MSIX);
        config[0x44 / 4] = 6;
        assert_eq!(
            parse_capability_list(0x40, |offset| config[usize::from(offset) / 4]),
            Err(CapabilityListError::InvalidMsixBarIndex)
        );

        config[0xf8 / 4] = u32::from(PCI_CAPABILITY_MSIX);
        assert_eq!(
            parse_capability_list(0xf8, |offset| config[usize::from(offset) / 4]),
            Err(CapabilityListError::MsixCapabilityOutOfBounds)
        );
    }

    #[test]
    fn validates_msix_regions_against_bar_sizes_and_nonoverlap() {
        let capability = MsixCapabilityInfo {
            offset: 0x40,
            table_size: 8,
            enabled: false,
            function_masked: false,
            table: MsixRegion {
                bar_index: 0,
                offset: 0x100,
            },
            pending_bit_array: MsixRegion {
                bar_index: 0,
                offset: 0x180,
            },
        };
        let bar = MemoryBar {
            base: 0,
            size: 0x1000,
            prefetchable: false,
        };
        assert_eq!(
            validate_msix_layout(capability, 6, Some(bar), Some(bar)),
            Ok(())
        );

        assert_eq!(
            validate_msix_layout(
                MsixCapabilityInfo {
                    pending_bit_array: MsixRegion {
                        offset: 0x17c,
                        ..capability.pending_bit_array
                    },
                    ..capability
                },
                6,
                Some(bar),
                Some(bar),
            ),
            Err(MsixLayoutError::TableAndPendingBitArrayOverlap)
        );
        assert_eq!(
            validate_msix_layout(
                MsixCapabilityInfo {
                    table: MsixRegion {
                        offset: 0xff0,
                        ..capability.table
                    },
                    ..capability
                },
                6,
                Some(bar),
                Some(bar),
            ),
            Err(MsixLayoutError::TableOutsideBar)
        );
        assert_eq!(
            validate_msix_layout(
                MsixCapabilityInfo {
                    table: MsixRegion {
                        bar_index: 6,
                        ..capability.table
                    },
                    ..capability
                },
                6,
                Some(bar),
                Some(bar),
            ),
            Err(MsixLayoutError::BarIndexOutOfRange)
        );
    }

    #[test]
    fn requires_prefetchable_bar_and_full_wc_mmio_coverage() {
        let bar = MemoryBar {
            base: 0x8000_0000,
            size: 2 * udin_ubp::PAGE_SIZE,
            prefetchable: true,
        };
        let entries = [
            mmio_entry(0x8000_0000, 1, udin_ubp::EFI_MEMORY_ATTRIBUTE_WC),
            mmio_entry(0x8000_1000, 1, udin_ubp::EFI_MEMORY_ATTRIBUTE_WC),
        ];
        assert!(uefi_advertises_write_combining(bar, &entries));
        assert!(uefi_advertises_write_combining(
            MemoryBar {
                base: 0x8000_0010,
                size: 0x10,
                prefetchable: true,
            },
            &[mmio_entry(
                0x8000_0000,
                1,
                udin_ubp::EFI_MEMORY_ATTRIBUTE_WC,
            )],
        ));

        assert!(!uefi_advertises_write_combining(
            MemoryBar {
                prefetchable: false,
                ..bar
            },
            &entries,
        ));
        assert!(!uefi_advertises_write_combining(
            bar,
            &[mmio_entry(
                0x8000_0000,
                2,
                udin_ubp::EFI_MEMORY_ATTRIBUTE_UC,
            )],
        ));
        assert!(!uefi_advertises_write_combining(
            bar,
            &[
                mmio_entry(0x8000_0000, 1, udin_ubp::EFI_MEMORY_ATTRIBUTE_WC),
                mmio_entry(0x8000_2000, 1, udin_ubp::EFI_MEMORY_ATTRIBUTE_WC),
            ],
        ));
    }

    #[test]
    fn blocks_framebuffer_wc_for_overlapping_non_prefetchable_bars() {
        let framebuffer_start = 0x8000_0000;
        let framebuffer_length = udin_ubp::PAGE_SIZE;
        assert!(blocks_write_combining_for_range(
            MemoryBar {
                base: framebuffer_start + 0x10,
                size: 0x10,
                prefetchable: false,
            },
            framebuffer_start,
            framebuffer_length,
        ));
        assert!(!blocks_write_combining_for_range(
            MemoryBar {
                base: framebuffer_start + 0x10,
                size: 0x10,
                prefetchable: true,
            },
            framebuffer_start,
            framebuffer_length,
        ));
        assert!(!blocks_write_combining_for_range(
            MemoryBar {
                base: framebuffer_start + framebuffer_length,
                size: 0x10,
                prefetchable: false,
            },
            framebuffer_start,
            framebuffer_length,
        ));
    }

    #[test]
    fn decodes_a_32_bit_prefetchable_bar() {
        assert_eq!(
            decode_memory_bar(0xf000_0008, 0xff00_0008, None, None),
            Ok(Some(MemoryBar {
                base: 0xf000_0000,
                size: 0x0100_0000,
                prefetchable: true,
            }))
        );
    }

    #[test]
    fn decodes_a_64_bit_bar_above_four_gib() {
        assert_eq!(
            decode_memory_bar(0x0000_0004, 0xffff_e004, Some(1), Some(u32::MAX)),
            Ok(Some(MemoryBar {
                base: 0x1_0000_0000,
                size: 0x2000,
                prefetchable: false,
            }))
        );
    }

    #[test]
    fn decodes_a_below_one_megabyte_bar() {
        assert_eq!(
            decode_memory_bar(0x0008_0002, 0x000f_0002, None, None),
            Ok(Some(MemoryBar {
                base: 0x80000,
                size: 0x10000,
                prefetchable: false,
            }))
        );
    }

    #[test]
    fn reports_unimplemented_bar_without_creating_a_range() {
        assert_eq!(decode_memory_bar(0, 0, None, None), Ok(None));
    }

    #[test]
    fn rejects_incomplete_and_reserved_bar_encodings() {
        assert_eq!(
            decode_memory_bar(0x4, 0xffff_f004, None, None),
            Err(BarDecodeError::MissingUpperHalf)
        );
        assert_eq!(
            decode_memory_bar(0x6, 0xffff_f006, None, None),
            Err(BarDecodeError::ReservedMemoryType)
        );
        assert_eq!(
            decode_memory_bar(0x1000_0000, 0xffff_f000, Some(0), Some(0)),
            Err(BarDecodeError::UnexpectedUpperHalf)
        );
    }

    #[test]
    fn rejects_invalid_masks_bases_and_address_overflow() {
        assert_eq!(
            decode_memory_bar(0x1000_0000, 0xfffe_f000, None, None),
            Err(BarDecodeError::InvalidSize)
        );
        assert_eq!(
            decode_memory_bar(0x1000_1000, 0xffff_e000, None, None),
            Err(BarDecodeError::MisalignedBase)
        );
        assert_eq!(
            decode_memory_bar(0xffff_fff4, 0xffff_fff4, Some(u32::MAX), Some(u32::MAX),),
            Err(BarDecodeError::AddressOverflow)
        );
    }

    #[test]
    fn parses_mcfg_allocations_and_calculates_ecam_addresses() {
        let bytes = mcfg_table(&[(0xe000_0000, 0, 0, 63), (0xe400_0000, 2, 32, 63)]);
        let table = parse_mcfg_table(&bytes).unwrap();
        assert_eq!(table.allocation_count(), 2);
        assert_eq!(
            table.allocation(0),
            Some(McfgAllocation {
                base: 0xe000_0000,
                segment: 0,
                start_bus: 0,
                end_bus: 63,
            })
        );
        assert_eq!(
            table.config_address(0, 2, 3, 4, 0xabc),
            Some(0xe020_0000 + (3 << 15) + (4 << 12) + 0xabc)
        );
        assert_eq!(table.config_address(2, 33, 0, 0, 0), Some(0xe410_0000));
        assert_eq!(table.config_address(0, 64, 0, 0, 0), None);
        assert_eq!(table.config_address(0, 0, 32, 0, 0), None);
        assert_eq!(table.config_address(0, 0, 0, 8, 0), None);
        assert_eq!(table.config_address(0, 0, 0, 0, 0x1000), None);
    }

    #[test]
    fn rejects_mcfg_bad_header_entries_and_overlaps() {
        assert_eq!(
            parse_mcfg_table(&[0; 43]),
            Err(CapabilityListError::McfgTooShort)
        );

        let mut bytes = mcfg_table(&[(0xe000_0000, 0, 0, 63)]);
        bytes[..4].copy_from_slice(b"NOPE");
        assert_eq!(
            parse_mcfg_table(&bytes),
            Err(CapabilityListError::McfgSignatureMismatch)
        );

        let mut bytes = mcfg_table(&[(0xe000_0000, 0, 0, 63)]);
        let length = (bytes.len() - 1) as u32;
        bytes[4..8].copy_from_slice(&length.to_le_bytes());
        assert_eq!(
            parse_mcfg_table(&bytes),
            Err(CapabilityListError::McfgLengthMismatch)
        );

        let mut bytes = mcfg_table(&[(0xe000_0000, 0, 0, 63)]);
        bytes[44 + 12] = 1;
        bytes[9] = 0;
        bytes[9] = 0u8.wrapping_sub(bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
        assert_eq!(
            parse_mcfg_table(&bytes),
            Err(CapabilityListError::McfgReservedFieldNonzero)
        );
        let mut bytes = mcfg_table(&[(0xe000_0000, 0, 0, 63)]);
        bytes[10] ^= 1;
        assert_eq!(
            parse_mcfg_table(&bytes),
            Err(CapabilityListError::McfgChecksumMismatch)
        );

        assert_eq!(
            parse_mcfg_table(&mcfg_table(&[(0xe000_0001, 0, 0, 0)])),
            Err(CapabilityListError::McfgInvalidBaseAlignment)
        );
        assert_eq!(
            parse_mcfg_table(&mcfg_table(&[(0, 0, 0, 0)])),
            Err(CapabilityListError::McfgInvalidBase)
        );
        assert_eq!(
            parse_mcfg_table(&mcfg_table(&[(0xe000_0000, 0, 2, 1)])),
            Err(CapabilityListError::McfgInvalidBusRange)
        );
        assert_eq!(
            parse_mcfg_table(&mcfg_table(&[
                (0xe000_0000, 0, 0, 63),
                (0xe400_0000, 0, 32, 80),
            ])),
            Err(CapabilityListError::McfgOverlappingBusRanges)
        );
        assert_eq!(
            parse_mcfg_table(&mcfg_table(&[
                (0xe000_0000, 0, 0, 63),
                (0xe000_0000, 1, 0, 63),
            ])),
            Err(CapabilityListError::McfgOverlappingAddressRanges)
        );
        assert_eq!(
            parse_mcfg_table(&mcfg_table(&[(u64::MAX & !0xfffff, 0, 0, 0)])),
            Err(CapabilityListError::McfgAddressOverflow)
        );
    }

    #[test]
    fn rejects_mcfg_partial_entries_and_allocation_capacity_overflow() {
        let mut bytes = mcfg_table(&[]);
        bytes.push(0);
        let length = bytes.len() as u32;
        bytes[4..8].copy_from_slice(&length.to_le_bytes());
        bytes[9] = 0;
        bytes[9] = 0u8.wrapping_sub(bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
        assert_eq!(
            parse_mcfg_table(&bytes),
            Err(CapabilityListError::McfgInvalidEntryArray)
        );

        let allocations = (0..33)
            .map(|index| (0x1000_0000 + (index << 26), index as u16, 0, 0))
            .collect::<Vec<_>>();
        assert_eq!(
            parse_mcfg_table(&mcfg_table(&allocations)),
            Err(CapabilityListError::McfgTooManyAllocations)
        );
    }

    #[test]
    fn parses_bounded_extended_capability_chains() {
        let mut config = [0u32; 1024];
        config[0x100 / 4] = 0x0001_0001 | (0x120 << 20);
        config[0x120 / 4] = 0x0001_000e | (0x200 << 20);
        config[0x200 / 4] = 0x0001_0003;
        let summary =
            parse_extended_capabilities(0x100, |offset| config[usize::from(offset) / 4]).unwrap();
        assert_eq!(summary.capability_count, 3);
        assert_eq!(summary.first_capability_id, Some(1));
        let mut observed = Vec::new();
        let observed_summary = parse_extended_capabilities_with_observer(
            0x100,
            |offset| config[usize::from(offset) / 4],
            |offset, header| observed.push((offset, header as u16)),
        )
        .unwrap();
        assert_eq!(observed_summary, summary);
        assert_eq!(observed, [(0x100, 1), (0x120, 0x000e), (0x200, 3)]);

        let empty = parse_extended_capabilities(0x100, |_| 0).unwrap();
        assert_eq!(empty.capability_count, 0);
        assert_eq!(empty.first_capability_id, None);

        let mut full_config = [0u32; 1024];
        for slot in 0..960usize {
            let offset = 0x100 + (slot as u16) * 4;
            let next = if slot == 959 { 0 } else { offset + 4 };
            full_config[usize::from(offset) / 4] = 1 | (1 << 16) | (u32::from(next) << 20);
        }
        let full =
            parse_extended_capabilities(0x100, |offset| full_config[usize::from(offset) / 4])
                .unwrap();
        assert_eq!(full.capability_count, 960);
    }

    #[test]
    fn rejects_extended_capability_bad_pointers_headers_and_cycles() {
        assert_eq!(
            parse_extended_capabilities(0xfc, |_| unreachable!()),
            Err(CapabilityListError::ExtendedCapabilityPointerOutOfRange)
        );
        assert_eq!(
            parse_extended_capabilities(0x101, |_| unreachable!()),
            Err(CapabilityListError::ExtendedCapabilityMisalignedPointer)
        );

        let mut config = [0u32; 1024];
        config[0x100 / 4] = 0x0001_0001 | (0x100 << 20);
        assert_eq!(
            parse_extended_capabilities(0x100, |offset| config[usize::from(offset) / 4]),
            Err(CapabilityListError::ExtendedCapabilityCycleDetected)
        );

        config[0x100 / 4] = 0x0001_0000;
        assert_eq!(
            parse_extended_capabilities(0x100, |offset| config[usize::from(offset) / 4]),
            Err(CapabilityListError::ExtendedCapabilityInvalidHeader)
        );
        config[0x100 / 4] = 0x0000_0001;
        assert_eq!(
            parse_extended_capabilities(0x100, |offset| config[usize::from(offset) / 4]),
            Err(CapabilityListError::ExtendedCapabilityInvalidHeader)
        );
        config[0x100 / 4] = 0x0001_0001 | (0x101 << 20);
        assert_eq!(
            parse_extended_capabilities(0x100, |offset| config[usize::from(offset) / 4]),
            Err(CapabilityListError::ExtendedCapabilityMisalignedPointer)
        );
        config[0x100 / 4] = 0x0001_0001 | (0x0fc << 20);
        assert_eq!(
            parse_extended_capabilities(0x100, |offset| config[usize::from(offset) / 4]),
            Err(CapabilityListError::ExtendedCapabilityPointerOutOfRange)
        );
    }
}
