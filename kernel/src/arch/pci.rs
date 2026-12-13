// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use crate::sync::InterruptSpinLock;
use udin_pci::{decode_memory_bar, MemoryBar};

const CONFIG_ADDRESS: u16 = 0x0cf8;
const CONFIG_DATA: u16 = 0x0cfc;
const MAX_BUSES: usize = 256;
const MAX_BARS: usize = 6;
const PAGE_SIZE: u64 = 4096;
const PCI_VENDOR_VIRTIO: u16 = 0x1af4;
const PCI_DEVICE_VIRTIO_NET_TRANSITIONAL: u16 = 0x1000;
const PCI_DEVICE_VIRTIO_BLK_TRANSITIONAL: u16 = 0x1001;
const PCI_DEVICE_VIRTIO_NET_MODERN: u16 = 0x1041;
const PCI_DEVICE_VIRTIO_BLK_MODERN: u16 = 0x1042;
const PCI_CAPABILITY_VENDOR_SPECIFIC: u8 = 0x09;
const VIRTIO_PCI_CAP_COMMON_CFG: u8 = 1;
const VIRTIO_PCI_CAP_NOTIFY_CFG: u8 = 2;
const VIRTIO_PCI_CAP_DEVICE_CFG: u8 = 4;

#[derive(Clone, Copy)]
pub(crate) struct PciBdf {
    pub(crate) bus: u8,
    pub(crate) device: u8,
    pub(crate) function: u8,
}

#[derive(Clone, Copy)]
pub(crate) struct VirtioPciRegion {
    pub(crate) virtual_address: u64,
    pub(crate) length: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct VirtioBlkPciInfo {
    pub(crate) bdf: PciBdf,
    pub(crate) device_id: u16,
    pub(crate) common: VirtioPciRegion,
    pub(crate) notify: VirtioPciRegion,
    pub(crate) device_config: VirtioPciRegion,
    pub(crate) notify_multiplier: u32,
}

pub(crate) type VirtioNetPciInfo = VirtioBlkPciInfo;

static VIRTIO_BLK_INFO: InterruptSpinLock<Option<VirtioBlkPciInfo>> = InterruptSpinLock::new(None);
static VIRTIO_NET_INFO: InterruptSpinLock<Option<VirtioNetPciInfo>> = InterruptSpinLock::new(None);

pub(crate) fn virtio_blk_info() -> Option<VirtioBlkPciInfo> {
    *VIRTIO_BLK_INFO.lock()
}

pub(crate) fn virtio_net_info() -> Option<VirtioNetPciInfo> {
    *VIRTIO_NET_INFO.lock()
}

pub(crate) fn enable_memory_and_bus_master(bdf: PciBdf) {
    let command = read_config_word(bdf.bus, bdf.device, bdf.function, 0x04);
    write_config_word(bdf.bus, bdf.device, bdf.function, 0x04, command | 0x0006);
}

struct ScanSummary {
    functions: u32,
    capability_lists: u32,
    standard_capabilities: u32,
    msi_capable_functions: u32,
    msix_capable_functions: u32,
    malformed_capability_metadata: u32,
    mcfg_allocations: u32,
    ecam_config_pages: u32,
    pcie_functions: u32,
    extended_capabilities: u32,
    malformed_extended_capability_lists: u32,
    ecam_unavailable_functions: u32,
    uncached_bars: u32,
    write_combining_bars: u32,
    skipped_bars: u32,
    framebuffer_wc_blocked: bool,
}

#[derive(Clone, Copy)]
struct MappedBar {
    physical: MemoryBar,
    virtual_base: u64,
}

/// # Safety
/// The caller must keep interrupts disabled and serialize PCI and page-table access.
pub(super) unsafe fn initialize(
    rsdp_address: u64,
    memory_map: &[udin_ubp::MemoryMapEntry],
    framebuffer: udin_ubp::FramebufferInfo,
) -> Result<bool, &'static str> {
    let mut summary = ScanSummary {
        functions: 0,
        capability_lists: 0,
        standard_capabilities: 0,
        msi_capable_functions: 0,
        msix_capable_functions: 0,
        malformed_capability_metadata: 0,
        mcfg_allocations: 0,
        ecam_config_pages: 0,
        pcie_functions: 0,
        extended_capabilities: 0,
        malformed_extended_capability_lists: 0,
        ecam_unavailable_functions: 0,
        uncached_bars: 0,
        write_combining_bars: 0,
        skipped_bars: 0,
        framebuffer_wc_blocked: false,
    };
    let framebuffer_range = if framebuffer.is_valid() && framebuffer.is_present() {
        page_aligned_range(framebuffer.base, framebuffer.size)
    } else {
        None
    };
    let mut buses = [0u8; MAX_BUSES];
    let mut queued = [false; MAX_BUSES];
    let mut queue_head = 0;
    let mut queue_tail = 1;
    buses[0] = 0;
    queued[0] = true;
    let mcfg = load_mcfg_table(rsdp_address);
    if let Some(mcfg) = mcfg {
        summary.mcfg_allocations = mcfg.allocation_count() as u32;
    }

    while queue_head < queue_tail {
        let bus = buses[queue_head];
        queue_head += 1;
        scan_bus(
            bus,
            &mut buses,
            &mut queue_tail,
            &mut queued,
            &mut summary,
            mcfg.as_ref(),
            memory_map,
            framebuffer_range,
        )?;
    }

    crate::serial::write_raw("PCI scan: ");
    crate::write_decimal(u64::from(summary.functions));
    crate::serial::write_raw(" functions, ");
    crate::write_decimal(u64::from(summary.uncached_bars));
    crate::serial::write_raw(" memory BARs UC, ");
    crate::write_decimal(u64::from(summary.write_combining_bars));
    crate::serial::write_raw(" memory BARs WC, ");
    crate::write_decimal(u64::from(summary.skipped_bars));
    crate::serial::write_raw(" memory BARs skipped\n");
    crate::serial::write_raw("PCI capabilities: ");
    crate::write_decimal(u64::from(summary.capability_lists));
    crate::serial::write_raw(" lists, ");
    crate::write_decimal(u64::from(summary.msi_capable_functions));
    crate::serial::write_raw(" MSI-capable functions, ");
    crate::write_decimal(u64::from(summary.msix_capable_functions));
    crate::serial::write_raw(" MSI-X-capable functions, ");
    crate::write_decimal(u64::from(summary.standard_capabilities));
    crate::serial::write_raw(" entries, ");
    crate::write_decimal(u64::from(summary.malformed_capability_metadata));
    crate::serial::write_raw(
        " malformed capability metadata; read-only, kernel does not enable interrupts\n",
    );
    crate::serial::write_raw("PCIe extended capabilities: ");
    crate::write_decimal(u64::from(summary.mcfg_allocations));
    crate::serial::write_raw(" MCFG allocations, ");
    crate::write_decimal(u64::from(summary.ecam_config_pages));
    crate::serial::write_raw(" ECAM pages, ");
    crate::write_decimal(u64::from(summary.pcie_functions));
    crate::serial::write_raw(" PCIe functions, ");
    crate::write_decimal(u64::from(summary.extended_capabilities));
    crate::serial::write_raw(" entries, ");
    crate::write_decimal(u64::from(summary.malformed_extended_capability_lists));
    crate::serial::write_raw(" malformed lists, ");
    crate::write_decimal(u64::from(summary.ecam_unavailable_functions));
    crate::serial::write_raw(" unavailable functions; read-only\n");
    Ok(!summary.framebuffer_wc_blocked)
}

fn scan_bus(
    bus: u8,
    buses: &mut [u8; MAX_BUSES],
    queue_tail: &mut usize,
    queued: &mut [bool; MAX_BUSES],
    summary: &mut ScanSummary,
    mcfg: Option<&udin_pci::McfgTable>,
    memory_map: &[udin_ubp::MemoryMapEntry],
    framebuffer_range: Option<(u64, u64)>,
) -> Result<(), &'static str> {
    for device in 0..32u8 {
        let id = read_config(bus, device, 0, 0);
        if id as u16 == u16::MAX {
            continue;
        }

        let header = (read_config(bus, device, 0, 0x0c) >> 16) as u8;
        scan_function(
            bus,
            device,
            0,
            header,
            buses,
            queue_tail,
            queued,
            summary,
            mcfg,
            memory_map,
            framebuffer_range,
        )?;
        if header & 0x80 != 0 {
            for function in 1..8u8 {
                if read_config(bus, device, function, 0) as u16 != u16::MAX {
                    let header = (read_config(bus, device, function, 0x0c) >> 16) as u8;
                    scan_function(
                        bus,
                        device,
                        function,
                        header,
                        buses,
                        queue_tail,
                        queued,
                        summary,
                        mcfg,
                        memory_map,
                        framebuffer_range,
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn scan_function(
    bus: u8,
    device: u8,
    function: u8,
    header: u8,
    buses: &mut [u8; MAX_BUSES],
    queue_tail: &mut usize,
    queued: &mut [bool; MAX_BUSES],
    summary: &mut ScanSummary,
    mcfg: Option<&udin_pci::McfgTable>,
    memory_map: &[udin_ubp::MemoryMapEntry],
    framebuffer_range: Option<(u64, u64)>,
) -> Result<(), &'static str> {
    summary.functions = summary.functions.saturating_add(1);
    let header_type = header & 0x7f;
    let capabilities = match read_capability_list(bus, device, function, header_type) {
        Ok(Some(capabilities)) => {
            summary.capability_lists = summary.capability_lists.saturating_add(1);
            summary.standard_capabilities = summary
                .standard_capabilities
                .saturating_add(u32::from(capabilities.capability_count));
            if let Some(msi) = capabilities.msi {
                summary.msi_capable_functions = summary.msi_capable_functions.saturating_add(1);
                report_msi_capability(bus, device, function, msi);
            }
            if let Some(msix) = capabilities.msix {
                summary.msix_capable_functions = summary.msix_capable_functions.saturating_add(1);
                report_msix_capability(bus, device, function, msix);
            }
            Some(capabilities)
        }
        Ok(None) => None,
        Err(error) => {
            summary.malformed_capability_metadata =
                summary.malformed_capability_metadata.saturating_add(1);
            report_malformed_capability(bus, device, function, capability_error_message(error));
            None
        }
    };

    if capabilities.is_some_and(|capabilities| capabilities.pcie) {
        scan_extended_capabilities(bus, device, function, mcfg, memory_map, summary)?;
    }

    if header_type == 1 && (read_config(bus, device, function, 0x08) >> 16) as u16 == 0x0604 {
        let numbers = read_config(bus, device, function, 0x18);
        let secondary = (numbers >> 8) as u8;
        if secondary != 0 && !queued[usize::from(secondary)] && *queue_tail < MAX_BUSES {
            buses[*queue_tail] = secondary;
            *queue_tail += 1;
            queued[usize::from(secondary)] = true;
        }
    }

    let bar_count = match header_type {
        0 => 6,
        1 => 2,
        2 => 1,
        _ => 0,
    };
    let bars = probe_and_map_bars(
        bus,
        device,
        function,
        bar_count,
        capabilities.and_then(|capabilities| capabilities.msix),
        summary,
        memory_map,
        framebuffer_range,
    )?;
    let identity = read_config(bus, device, function, 0);
    let vendor_id = identity as u16;
    let device_id = (identity >> 16) as u16;
    if vendor_id == PCI_VENDOR_VIRTIO
        && matches!(
            device_id,
            PCI_DEVICE_VIRTIO_BLK_TRANSITIONAL | PCI_DEVICE_VIRTIO_BLK_MODERN
        )
    {
        let bdf = PciBdf {
            bus,
            device,
            function,
        };
        match virtio_capabilities(bdf, device_id, &bars) {
            Ok(Some(info)) => {
                let mut slot = VIRTIO_BLK_INFO.lock();
                if slot.is_none() {
                    *slot = Some(info);
                }
            }
            Ok(None) => {
                crate::serial::write_raw("Virtio block device has no modern PCI capabilities\n");
            }
            Err(_) if device_id == PCI_DEVICE_VIRTIO_BLK_TRANSITIONAL => {
                crate::serial::write_raw(
                    "Virtio transitional block device lacks modern transport capabilities\n",
                );
            }
            Err(error) => return Err(error),
        }
    } else if vendor_id == PCI_VENDOR_VIRTIO
        && matches!(
            device_id,
            PCI_DEVICE_VIRTIO_NET_TRANSITIONAL | PCI_DEVICE_VIRTIO_NET_MODERN
        )
    {
        let bdf = PciBdf {
            bus,
            device,
            function,
        };
        match virtio_capabilities(bdf, device_id, &bars) {
            Ok(Some(info)) => {
                let mut slot = VIRTIO_NET_INFO.lock();
                if slot.is_none() {
                    *slot = Some(info);
                }
            }
            Ok(None) => {
                crate::serial::write_raw("Virtio network device has no modern PCI capabilities\n")
            }
            Err(_) if device_id == PCI_DEVICE_VIRTIO_NET_TRANSITIONAL => {
                crate::serial::write_raw(
                    "Virtio transitional network device lacks modern transport capabilities\n",
                );
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn load_mcfg_table(rsdp_address: u64) -> Option<udin_pci::McfgTable> {
    let address = match super::apic::find_acpi_table(rsdp_address, *b"MCFG") {
        Ok(Some(address)) => address,
        Ok(None) => {
            crate::serial::write_raw(
                "PCIe extended capability scan unavailable: ACPI MCFG absent\n",
            );
            return None;
        }
        Err(_) => {
            crate::serial::write_raw(
                "PCIe extended capability scan unavailable: ACPI root invalid\n",
            );
            return None;
        }
    };
    let table = match super::apic::validated_sdt_bytes(address, *b"MCFG") {
        Ok(table) => table,
        Err(_) => {
            crate::serial::write_raw("PCIe extended capability scan unavailable: MCFG invalid\n");
            return None;
        }
    };
    match udin_pci::parse_mcfg_table(table) {
        Ok(table) => Some(table),
        Err(_) => {
            crate::serial::write_raw("PCIe extended capability scan unavailable: MCFG malformed\n");
            None
        }
    }
}

fn scan_extended_capabilities(
    bus: u8,
    device: u8,
    function: u8,
    mcfg: Option<&udin_pci::McfgTable>,
    memory_map: &[udin_ubp::MemoryMapEntry],
    summary: &mut ScanSummary,
) -> Result<(), &'static str> {
    let Some(mcfg) = mcfg else {
        summary.ecam_unavailable_functions = summary.ecam_unavailable_functions.saturating_add(1);
        report_ecam_unavailable(bus, device, function, "valid MCFG is unavailable", None);
        return Ok(());
    };
    let Some(config_page) = mcfg.config_address(0, bus, device, function, 0) else {
        summary.ecam_unavailable_functions = summary.ecam_unavailable_functions.saturating_add(1);
        report_ecam_unavailable(bus, device, function, "BDF is outside segment-0 MCFG", None);
        return Ok(());
    };
    let Some(config_end) = config_page.checked_add(PAGE_SIZE) else {
        return Err("PCIe ECAM configuration-page address overflow");
    };
    if config_end > 1 << 39 {
        summary.ecam_unavailable_functions = summary.ecam_unavailable_functions.saturating_add(1);
        report_ecam_unavailable(
            bus,
            device,
            function,
            "ECAM page is outside the HHDM",
            Some(config_page),
        );
        return Ok(());
    }
    if !memory_map_covers_ecam_range(memory_map, config_page, PAGE_SIZE) {
        summary.ecam_unavailable_functions = summary.ecam_unavailable_functions.saturating_add(1);
        report_ecam_unavailable(
            bus,
            device,
            function,
            "ECAM page is not covered by UEFI reserved/MMIO descriptors",
            Some(config_page),
        );
        report_ecam_descriptors(memory_map, config_page, PAGE_SIZE);
        return Ok(());
    }
    // SAFETY: MCFG identifies this ECAM page, its complete range is reserved
    // by UEFI, it lies inside the HHDM, and access is serialized before APs.
    unsafe {
        crate::memory::paging::set_mmio_range(config_page, PAGE_SIZE)
            .map_err(|_| "could not establish UC mapping for PCIe ECAM page")?;
    }
    summary.ecam_config_pages = summary.ecam_config_pages.saturating_add(1);
    summary.pcie_functions = summary.pcie_functions.saturating_add(1);
    match udin_pci::parse_extended_capabilities_with_observer(
        0x100,
        |offset| read_ecam_config_dword(config_page, offset),
        |offset, header| report_extended_capability(bus, device, function, offset, header),
    ) {
        Ok(capabilities) => {
            summary.extended_capabilities = summary
                .extended_capabilities
                .saturating_add(u32::from(capabilities.capability_count));
        }
        Err(_) => {
            summary.malformed_extended_capability_lists = summary
                .malformed_extended_capability_lists
                .saturating_add(1);
            report_malformed_capability(
                bus,
                device,
                function,
                "PCIe extended capability chain is invalid",
            );
        }
    }
    Ok(())
}

fn report_ecam_unavailable(
    bus: u8,
    device: u8,
    function: u8,
    reason: &str,
    physical_address: Option<u64>,
) {
    crate::serial::write_raw("PCIe ECAM unavailable ");
    write_bdf(bus, device, function);
    crate::serial::write_raw(": ");
    crate::serial::write_raw(reason);
    if let Some(physical_address) = physical_address {
        crate::serial::write_raw(" at ");
        crate::write_hex(physical_address);
    }
    crate::serial::write_raw("\n");
}

fn report_ecam_descriptors(
    memory_map: &[udin_ubp::MemoryMapEntry],
    physical_start: u64,
    length: u64,
) {
    let Some(physical_end) = physical_start.checked_add(length) else {
        return;
    };
    for entry in memory_map {
        let Some(entry_length) = entry.page_count.checked_mul(PAGE_SIZE) else {
            continue;
        };
        let Some(entry_end) = entry.physical_start.checked_add(entry_length) else {
            continue;
        };
        if entry.physical_start < physical_end && physical_start < entry_end {
            crate::serial::write_raw("PCIe ECAM UEFI descriptor: type=");
            crate::write_decimal(u64::from(entry.typ));
            crate::serial::write_raw(" base=");
            crate::write_hex(entry.physical_start);
            crate::serial::write_raw(" pages=");
            crate::write_decimal(entry.page_count);
            crate::serial::write_raw("\n");
        }
    }
}

fn memory_map_covers_ecam_range(
    memory_map: &[udin_ubp::MemoryMapEntry],
    physical_start: u64,
    length: u64,
) -> bool {
    let Some(physical_end) = physical_start.checked_add(length) else {
        return false;
    };
    if length == 0 {
        return false;
    }
    let mut cursor = physical_start;
    while cursor < physical_end {
        let next = memory_map
            .iter()
            .filter(|entry| {
                matches!(
                    entry.typ,
                    udin_ubp::EFI_MEMORY_TYPE_RESERVED | udin_ubp::EFI_MEMORY_TYPE_MMIO
                )
            })
            .filter_map(|entry| {
                let entry_length = entry.page_count.checked_mul(PAGE_SIZE)?;
                let entry_end = entry.physical_start.checked_add(entry_length)?;
                (entry.physical_start <= cursor && cursor < entry_end).then_some(entry_end)
            })
            .max();
        let Some(next) = next else {
            return false;
        };
        cursor = next.min(physical_end);
    }
    true
}

fn read_ecam_config_dword(config_page: u64, offset: u16) -> u32 {
    let address = crate::memory::paging::physical_to_virtual(config_page)
        .expect("validated ECAM config page is inside the HHDM")
        + u64::from(offset);
    // SAFETY: The MCFG page was verified as UEFI reserved/MMIO and mapped UC before
    // any volatile ECAM access. The parser supplies aligned in-range offsets.
    unsafe { core::ptr::read_volatile(address as *const u32) }
}

fn report_extended_capability(bus: u8, device: u8, function: u8, offset: u16, header: u32) {
    crate::serial::write_raw("PCIe extended capability ");
    write_bdf(bus, device, function);
    crate::serial::write_raw(": id=");
    crate::write_hex(u64::from(header as u16));
    crate::serial::write_raw(", version=");
    crate::write_decimal(u64::from((header >> 16) & 0xf));
    crate::serial::write_raw(", offset=");
    crate::write_hex(u64::from(offset));
    crate::serial::write_raw("\n");
}

fn read_capability_list(
    bus: u8,
    device: u8,
    function: u8,
    header_type: u8,
) -> Result<Option<udin_pci::CapabilityListSummary>, udin_pci::CapabilityListError> {
    if read_config_word(bus, device, function, 0x06) & (1 << 4) == 0 {
        return Ok(None);
    }
    let pointer_register = match header_type {
        0 | 1 => 0x34,
        2 => 0x14,
        _ => return Ok(None),
    };
    let pointer = read_config(bus, device, function, pointer_register) as u8;
    udin_pci::parse_capability_list(pointer, |offset| read_config(bus, device, function, offset))
        .map(Some)
}

fn report_msi_capability(
    bus: u8,
    device: u8,
    function: u8,
    capability: udin_pci::MsiCapabilityInfo,
) {
    crate::serial::write_raw("PCI MSI ");
    write_bdf(bus, device, function);
    crate::serial::write_raw(": enabled=");
    crate::serial::write_raw(if capability.enabled { "yes" } else { "no" });
    crate::serial::write_raw(", max-messages=");
    crate::write_decimal(u64::from(capability.max_messages));
    crate::serial::write_raw(", enabled-messages=");
    crate::write_decimal(u64::from(capability.enabled_messages));
    crate::serial::write_raw(", address-bits=");
    crate::write_decimal(if capability.address_64bit { 64 } else { 32 });
    crate::serial::write_raw(", per-vector-masking=");
    crate::serial::write_raw(if capability.per_vector_masking {
        "yes\n"
    } else {
        "no\n"
    });
}

fn report_msix_capability(
    bus: u8,
    device: u8,
    function: u8,
    capability: udin_pci::MsixCapabilityInfo,
) {
    crate::serial::write_raw("PCI MSI-X ");
    write_bdf(bus, device, function);
    crate::serial::write_raw(": enabled=");
    crate::serial::write_raw(if capability.enabled { "yes" } else { "no" });
    crate::serial::write_raw(", function-masked=");
    crate::serial::write_raw(if capability.function_masked {
        "yes"
    } else {
        "no"
    });
    crate::serial::write_raw(", table-entries=");
    crate::write_decimal(u64::from(capability.table_size));
    crate::serial::write_raw(", table-bar=");
    crate::write_decimal(u64::from(capability.table.bar_index));
    crate::serial::write_raw(", table-offset=");
    crate::write_hex(u64::from(capability.table.offset));
    crate::serial::write_raw(", pba-bar=");
    crate::write_decimal(u64::from(capability.pending_bit_array.bar_index));
    crate::serial::write_raw(", pba-offset=");
    crate::write_hex(u64::from(capability.pending_bit_array.offset));
    crate::serial::write_raw("\n");
}

fn report_malformed_capability(bus: u8, device: u8, function: u8, reason: &str) {
    crate::serial::write_raw("PCI malformed capability metadata: ");
    write_bdf(bus, device, function);
    crate::serial::write_raw(": ");
    crate::serial::write_raw(reason);
    crate::serial::write_raw("\n");
}

fn capability_error_message(error: udin_pci::CapabilityListError) -> &'static str {
    match error {
        udin_pci::CapabilityListError::PointerOutOfRange => {
            "conventional capability pointer is out of range"
        }
        udin_pci::CapabilityListError::MisalignedPointer => {
            "conventional capability pointer is misaligned"
        }
        udin_pci::CapabilityListError::CycleDetected => "conventional capability list has a cycle",
        udin_pci::CapabilityListError::DuplicateMsiCapability => "duplicate MSI capability",
        udin_pci::CapabilityListError::DuplicateMsixCapability => "duplicate MSI-X capability",
        udin_pci::CapabilityListError::MsiCapabilityOutOfBounds => {
            "MSI capability exceeds conventional configuration space"
        }
        udin_pci::CapabilityListError::InvalidMsiMessageCount => {
            "MSI message-count fields are invalid"
        }
        udin_pci::CapabilityListError::InvalidMsiReservedBits => {
            "MSI reserved control bits are set"
        }
        udin_pci::CapabilityListError::MsixCapabilityOutOfBounds => {
            "MSI-X capability exceeds conventional configuration space"
        }
        udin_pci::CapabilityListError::InvalidMsixReservedBits => {
            "MSI-X reserved control bits are set"
        }
        udin_pci::CapabilityListError::InvalidMsixBarIndex => "MSI-X BAR index is invalid",
        udin_pci::CapabilityListError::McfgTooShort => "ACPI MCFG table is truncated",
        udin_pci::CapabilityListError::McfgSignatureMismatch => "ACPI MCFG signature is invalid",
        udin_pci::CapabilityListError::McfgLengthMismatch => {
            "ACPI MCFG length does not match its buffer"
        }
        udin_pci::CapabilityListError::McfgChecksumMismatch => "ACPI MCFG checksum is invalid",
        udin_pci::CapabilityListError::McfgReservedFieldNonzero => {
            "ACPI MCFG reserved field is nonzero"
        }
        udin_pci::CapabilityListError::McfgInvalidEntryArray => {
            "ACPI MCFG allocation array is malformed"
        }
        udin_pci::CapabilityListError::McfgTooManyAllocations => {
            "ACPI MCFG allocation count exceeds limit"
        }
        udin_pci::CapabilityListError::McfgInvalidBase => "ACPI MCFG base is zero",
        udin_pci::CapabilityListError::McfgInvalidBaseAlignment => {
            "ACPI MCFG base is not 1 MiB aligned"
        }
        udin_pci::CapabilityListError::McfgInvalidBusRange => "ACPI MCFG bus range is invalid",
        udin_pci::CapabilityListError::McfgAddressOverflow => "ACPI MCFG address range overflows",
        udin_pci::CapabilityListError::McfgOverlappingBusRanges => "ACPI MCFG bus ranges overlap",
        udin_pci::CapabilityListError::McfgOverlappingAddressRanges => {
            "ACPI MCFG address ranges overlap"
        }
        udin_pci::CapabilityListError::ExtendedCapabilityPointerOutOfRange => {
            "PCIe extended capability pointer is out of range"
        }
        udin_pci::CapabilityListError::ExtendedCapabilityMisalignedPointer => {
            "PCIe extended capability pointer is misaligned"
        }
        udin_pci::CapabilityListError::ExtendedCapabilityCycleDetected => {
            "PCIe extended capability list has a cycle"
        }
        udin_pci::CapabilityListError::ExtendedCapabilityInvalidHeader => {
            "PCIe extended capability header is invalid"
        }
    }
}

fn msix_layout_error_message(error: udin_pci::MsixLayoutError) -> &'static str {
    match error {
        udin_pci::MsixLayoutError::InvalidTableSize => "MSI-X table size is zero",
        udin_pci::MsixLayoutError::BarIndexOutOfRange => "MSI-X BAR index exceeds header BARs",
        udin_pci::MsixLayoutError::MissingTableBar => "MSI-X table BAR is not a memory BAR",
        udin_pci::MsixLayoutError::MissingPendingBitArrayBar => "MSI-X PBA BAR is not a memory BAR",
        udin_pci::MsixLayoutError::TableOutsideBar => "MSI-X table exceeds its BAR",
        udin_pci::MsixLayoutError::PendingBitArrayOutsideBar => "MSI-X PBA exceeds its BAR",
        udin_pci::MsixLayoutError::TableAndPendingBitArrayOverlap => "MSI-X table overlaps its PBA",
    }
}

fn find_bar(ranges: &[Option<(u8, MemoryBar)>], bar_index: u8) -> Option<MemoryBar> {
    ranges
        .iter()
        .flatten()
        .find(|(index, _)| *index == bar_index)
        .map(|(_, bar)| *bar)
}

fn probe_and_map_bars(
    bus: u8,
    device: u8,
    function: u8,
    bar_count: usize,
    msix: Option<udin_pci::MsixCapabilityInfo>,
    summary: &mut ScanSummary,
    memory_map: &[udin_ubp::MemoryMapEntry],
    framebuffer_range: Option<(u64, u64)>,
) -> Result<[Option<MappedBar>; MAX_BARS], &'static str> {
    let command = read_config_word(bus, device, function, 0x04);
    write_config_word(bus, device, function, 0x04, command & !0x3);

    let mut ranges: [Option<(u8, MemoryBar)>; MAX_BARS] = [None; MAX_BARS];
    let mut bars = [None; MAX_BARS];
    let mut range_count = 0;
    let mut restore_failed = false;
    let mut index = 0;
    while index < bar_count {
        let offset = 0x10 + (index as u8) * 4;
        let base_low = read_config(bus, device, function, offset);
        if base_low & 1 != 0 {
            index += 1;
            continue;
        }

        let memory_type = (base_low >> 1) & 0x3;
        if memory_type == 3 {
            summary.skipped_bars = summary.skipped_bars.saturating_add(1);
            index += 1;
            continue;
        }
        if memory_type == 2 && index + 1 >= bar_count {
            summary.skipped_bars = summary.skipped_bars.saturating_add(1);
            index += 1;
            continue;
        }

        let base_high = if memory_type == 2 {
            Some(read_config(bus, device, function, offset + 4))
        } else {
            None
        };
        write_config(bus, device, function, offset, u32::MAX);
        if memory_type == 2 {
            write_config(bus, device, function, offset + 4, u32::MAX);
        }
        let mask_low = read_config(bus, device, function, offset);
        let mask_high = if memory_type == 2 {
            Some(read_config(bus, device, function, offset + 4))
        } else {
            None
        };
        if let Some(base_high) = base_high {
            write_config(bus, device, function, offset + 4, base_high);
            restore_failed |= read_config(bus, device, function, offset + 4) != base_high;
        }
        write_config(bus, device, function, offset, base_low);
        restore_failed |= read_config(bus, device, function, offset) != base_low;

        match decode_memory_bar(base_low, mask_low, base_high, mask_high) {
            Ok(Some(bar)) => {
                ranges[range_count] = Some((index as u8, bar));
                range_count += 1;
                if bar.base == 0 {
                    summary.skipped_bars = summary.skipped_bars.saturating_add(1);
                }
            }
            Ok(None) if base_low == 0 => {}
            Ok(_) => summary.skipped_bars = summary.skipped_bars.saturating_add(1),
            Err(_) => summary.skipped_bars = summary.skipped_bars.saturating_add(1),
        }
        index += if memory_type == 2 { 2 } else { 1 };
    }

    write_config_word(bus, device, function, 0x04, command);
    restore_failed |= read_config_word(bus, device, function, 0x04) != command;
    if restore_failed {
        return Err("could not restore PCI configuration state after BAR sizing");
    }

    if let Some(msix) = msix {
        let table_bar = find_bar(&ranges[..range_count], msix.table.bar_index);
        let pending_bit_array_bar =
            find_bar(&ranges[..range_count], msix.pending_bit_array.bar_index);
        if let Err(error) =
            udin_pci::validate_msix_layout(msix, bar_count, table_bar, pending_bit_array_bar)
        {
            summary.malformed_capability_metadata =
                summary.malformed_capability_metadata.saturating_add(1);
            report_malformed_capability(bus, device, function, msix_layout_error_message(error));
        }
    }

    for (bar_index, bar) in ranges[..range_count].iter().flatten() {
        if bar.base == 0 {
            continue;
        }
        if framebuffer_range.is_some_and(|(start, length)| {
            udin_pci::blocks_write_combining_for_range(*bar, start, length)
        }) {
            summary.framebuffer_wc_blocked = true;
        }
        match page_range(*bar) {
            Some((start, length)) => {
                let direct_map = crate::memory::paging::physical_to_virtual(start).is_some()
                    && crate::memory::paging::physical_to_virtual(start + length - 1).is_some();
                let virtual_base = if direct_map {
                    // SAFETY: PCI configuration identifies the assigned BAR and
                    // setup is single-core with interrupts disabled.
                    unsafe { crate::memory::paging::set_mmio_range(start, length) }
                        .map_err(|_| "could not establish uncached PCI BAR mapping")?;
                    crate::memory::paging::physical_to_virtual(start)
                        .ok_or("PCI BAR direct-map alias is unavailable")?
                } else {
                    // SAFETY: PCI configuration identifies an assigned reserved
                    // BAR above the direct-map limit; APs have not started.
                    unsafe { crate::memory::paging::map_mmio_alias(start, length) }
                        .map_err(|_| "could not establish a high PCI BAR alias")?
                };
                bars[usize::from(*bar_index)] = Some(MappedBar {
                    physical: *bar,
                    virtual_base,
                });
                let write_combining =
                    if direct_map && udin_pci::uefi_advertises_write_combining(*bar, memory_map) {
                        // SAFETY: The assigned prefetchable BAR owns this range;
                        // the UEFI map and PAT gate the WC transition.
                        match unsafe {
                            crate::memory::paging::try_enable_write_combining_range(
                                start, length, memory_map,
                            )
                        } {
                            Ok(enabled) => enabled,
                            Err(_) => {
                                crate::serial::write_raw("PCI BAR WC mapping failed at ");
                                write_bdf(bus, device, function);
                                crate::serial::write_raw(" BAR");
                                crate::write_decimal(u64::from(*bar_index));
                                crate::serial::write_raw(" base ");
                                crate::write_hex(bar.base);
                                crate::serial::write_raw("\n");
                                return Err("could not establish write-combining PCI BAR mapping");
                            }
                        }
                    } else {
                        false
                    };
                if write_combining {
                    summary.write_combining_bars = summary.write_combining_bars.saturating_add(1);
                } else {
                    summary.uncached_bars = summary.uncached_bars.saturating_add(1);
                }
                crate::serial::write_raw("PCI memory BAR ");
                write_bdf(bus, device, function);
                crate::serial::write_raw(" BAR");
                crate::write_decimal(u64::from(*bar_index));
                crate::serial::write_raw(" base ");
                crate::write_hex(bar.base);
                crate::serial::write_raw(" size ");
                crate::write_decimal(bar.size);
                crate::serial::write_raw(" bytes ");
                crate::serial::write_raw(if write_combining { "WC\n" } else { "UC\n" });
            }
            None => summary.skipped_bars = summary.skipped_bars.saturating_add(1),
        }
    }
    Ok(bars)
}

fn virtio_capabilities(
    bdf: PciBdf,
    device_id: u16,
    bars: &[Option<MappedBar>; MAX_BARS],
) -> Result<Option<VirtioBlkPciInfo>, &'static str> {
    let header_type = (read_config(bdf.bus, bdf.device, bdf.function, 0x0c) >> 16) as u8 & 0x7f;
    let pointer_register = match header_type {
        0 | 1 => 0x34,
        2 => 0x14,
        _ => return Ok(None),
    };
    let status = read_config_word(bdf.bus, bdf.device, bdf.function, 0x06);
    if status & (1 << 4) == 0 {
        return Ok(None);
    }
    let mut pointer = read_config(bdf.bus, bdf.device, bdf.function, pointer_register) as u8;
    let mut visited = [false; 48];
    let mut common = None;
    let mut notify = None;
    let mut device_config = None;
    let mut notify_multiplier = None;
    while pointer != 0 {
        if !(0x40..=0xfc).contains(&pointer) || pointer & 3 != 0 {
            return Err("Virtio PCI capability pointer is invalid");
        }
        let slot = usize::from((pointer - 0x40) / 4);
        if visited[slot] {
            return Err("Virtio PCI capability chain contains a cycle");
        }
        visited[slot] = true;
        let capability = read_config(bdf.bus, bdf.device, bdf.function, pointer);
        let capability_id = capability as u8;
        let next = (capability >> 8) as u8;
        let capability_len = ((capability >> 16) & 0xff) as u8;
        let capability_type = (capability >> 24) as u8;
        if capability_id == PCI_CAPABILITY_VENDOR_SPECIFIC {
            if !matches!(
                capability_type,
                VIRTIO_PCI_CAP_COMMON_CFG | VIRTIO_PCI_CAP_NOTIFY_CFG | VIRTIO_PCI_CAP_DEVICE_CFG
            ) {
                pointer = next;
                continue;
            }
            if capability_len < 16 || u16::from(pointer) + u16::from(capability_len) > 0x100 {
                return Err("Virtio PCI vendor capability is too short");
            }
            let region_info = read_config(bdf.bus, bdf.device, bdf.function, pointer + 4);
            let bar_index = region_info as u8 as usize;
            let region_offset =
                u64::from(read_config(bdf.bus, bdf.device, bdf.function, pointer + 8));
            let region_length = read_config(bdf.bus, bdf.device, bdf.function, pointer + 12);
            let mapped_bar = bars
                .get(bar_index)
                .copied()
                .flatten()
                .ok_or("Virtio PCI capability refers to an unmapped BAR")?;
            let bar = mapped_bar.physical;
            let region_end = region_offset
                .checked_add(u64::from(region_length))
                .ok_or("Virtio PCI capability range overflows")?;
            if region_length == 0 || region_end > bar.size {
                return Err("Virtio PCI capability exceeds its BAR");
            }
            let virtual_address = mapped_bar
                .virtual_base
                .checked_add(region_offset)
                .ok_or("Virtio PCI capability virtual address overflows")?;
            let region = VirtioPciRegion {
                virtual_address,
                length: region_length,
            };
            match capability_type {
                VIRTIO_PCI_CAP_COMMON_CFG => {
                    if common.replace(region).is_some() {
                        return Err("Virtio PCI common configuration is duplicated");
                    }
                }
                VIRTIO_PCI_CAP_NOTIFY_CFG => {
                    if capability_len < 20 || notify.replace(region).is_some() {
                        return Err("Virtio PCI notify configuration is malformed");
                    }
                    notify_multiplier =
                        Some(read_config(bdf.bus, bdf.device, bdf.function, pointer + 16));
                }
                VIRTIO_PCI_CAP_DEVICE_CFG => {
                    if device_config.replace(region).is_some() {
                        return Err("Virtio PCI device configuration is duplicated");
                    }
                }
                _ => {}
            }
        }
        pointer = next;
    }
    Ok(Some(VirtioBlkPciInfo {
        bdf,
        device_id,
        common: common.ok_or("Virtio PCI common configuration is missing")?,
        notify: notify.ok_or("Virtio PCI notify configuration is missing")?,
        device_config: device_config.ok_or("Virtio PCI device configuration is missing")?,
        notify_multiplier: notify_multiplier.ok_or("Virtio PCI notify multiplier is missing")?,
    }))
}

fn page_range(bar: MemoryBar) -> Option<(u64, u64)> {
    let (start, length) = page_aligned_range(bar.base, bar.size)?;
    let rounded_end = start.checked_add(length)?;
    if rounded_end <= start || rounded_end > (1 << 52) {
        return None;
    }
    Some((start, length))
}

fn page_aligned_range(base: u64, size: u64) -> Option<(u64, u64)> {
    let end = base.checked_add(size)?;
    let start = base & !(PAGE_SIZE - 1);
    let rounded_end = end.checked_add(PAGE_SIZE - 1)? & !(PAGE_SIZE - 1);
    (rounded_end > start).then_some((start, rounded_end - start))
}

fn write_bdf(bus: u8, device: u8, function: u8) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bdf = [
        HEX[usize::from(bus >> 4)],
        HEX[usize::from(bus & 0xf)],
        b':',
        HEX[usize::from(device >> 4)],
        HEX[usize::from(device & 0xf)],
        b'.',
        HEX[usize::from(function)],
    ];
    // SAFETY: BDF contains only initialized ASCII hexadecimal characters and punctuation.
    let text = unsafe { core::str::from_utf8_unchecked(&bdf) };
    crate::serial::write_raw(text);
}

fn config_address(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    0x8000_0000
        | (u32::from(bus) << 16)
        | (u32::from(device) << 11)
        | (u32::from(function) << 8)
        | u32::from(offset & 0xfc)
}

fn read_config(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    write_config_address(config_address(bus, device, function, offset));
    let value: u32;
    // SAFETY: PCI configuration mechanism 1 uses the fixed CF8/CFC I/O ports.
    unsafe {
        core::arch::asm!(
            "in eax, dx",
            in("dx") CONFIG_DATA,
            out("eax") value,
            options(nomem, nostack, preserves_flags),
        );
    }
    value
}

fn write_config(bus: u8, device: u8, function: u8, offset: u8, value: u32) {
    write_config_address(config_address(bus, device, function, offset));
    // SAFETY: PCI configuration mechanism 1 uses the fixed CF8/CFC I/O ports.
    unsafe {
        core::arch::asm!(
            "out dx, eax",
            in("dx") CONFIG_DATA,
            in("eax") value,
            options(nomem, nostack, preserves_flags),
        );
    }
}

fn read_config_word(bus: u8, device: u8, function: u8, offset: u8) -> u16 {
    write_config_address(config_address(bus, device, function, offset));
    let value: u16;
    // SAFETY: PCI configuration mechanism 1 supports word accesses via CFC+offset.
    unsafe {
        core::arch::asm!(
            "in ax, dx",
            in("dx") (CONFIG_DATA + u16::from(offset & 2)),
            out("ax") value,
            options(nomem, nostack, preserves_flags),
        );
    }
    value
}

fn write_config_word(bus: u8, device: u8, function: u8, offset: u8, value: u16) {
    write_config_address(config_address(bus, device, function, offset));
    // SAFETY: PCI command is updated with a word write to avoid touching W1C status bits.
    unsafe {
        core::arch::asm!(
            "out dx, ax",
            in("dx") (CONFIG_DATA + u16::from(offset & 2)),
            in("ax") value,
            options(nomem, nostack, preserves_flags),
        );
    }
}

fn write_config_address(address: u32) {
    // SAFETY: PCI configuration mechanism 1 uses the fixed CF8 address port.
    unsafe {
        core::arch::asm!(
            "out dx, eax",
            in("dx") CONFIG_ADDRESS,
            in("eax") address,
            options(nomem, nostack, preserves_flags),
        );
    }
}
