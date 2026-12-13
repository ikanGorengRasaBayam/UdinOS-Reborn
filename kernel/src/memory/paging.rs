// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use crate::sync::{InterruptSpinLock, VMM_LOCK_RANK};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use udin_memory::{GuardPageError, GuardPageRegistry};

pub(super) const PAGE_SIZE: u64 = 4096;
const ENTRY_COUNT: usize = 512;
const GIGA_PAGE_SIZE: u64 = 1 << 30;
const HHDM_BASE: u64 = 0xffff_8000_0000_0000;
const HHDM_SIZE: u64 = 1 << 39;
const ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;
const LARGE_1G_ADDRESS_MASK: u64 = ADDRESS_MASK & !((1 << 30) - 1);
const LARGE_2M_ADDRESS_MASK: u64 = ADDRESS_MASK & !((1 << 21) - 1);
const PTE_PRESENT: u64 = 1 << 0;
const PTE_WRITABLE: u64 = 1 << 1;
const PTE_USER: u64 = 1 << 2;
const PTE_WRITE_THROUGH: u64 = 1 << 3;
const PTE_CACHE_DISABLE: u64 = 1 << 4;
const PTE_LARGE: u64 = 1 << 7;
const PTE_PAT_4K: u64 = 1 << 7;
const PTE_OWNED_TABLE: u64 = 1 << 9;
const PTE_PAT_LARGE: u64 = 1 << 12;
const PTE_NO_EXECUTE: u64 = 1 << 63;
const EFER_MSR: u32 = 0xc000_0080;
const EFER_NXE: u64 = 1 << 11;
const IA32_PAT_MSR: u32 = 0x277;
const CR0_WRITE_PROTECT: u64 = 1 << 16;
const CR4_PAGE_GLOBAL: u64 = 1 << 7;
const CR4_PCIDE: u64 = 1 << 17;
const VMM_TEST_ADDRESS: u64 = 0xffff_9000_0040_1000;
const KERNEL_STACK_ARENA_BASE: u64 = 0xffff_a000_0000_0000;
const KERNEL_STACK_ARENA_SIZE: u64 = 64 * 128 * 1024;
const MMIO_ARENA_BASE: u64 = 0xffff_b000_0000_0000;
const MMIO_ARENA_SIZE: u64 = 1 << 36;
const IDENTITY_MAP_PROBE_VALUE: u64 = 0x4944_454e_5449_5459;
const POST_TRANSITION_VMM_PROBE_VALUE: u64 = 0x564d_4d5f_4848_444d;

static NX_ENABLED: AtomicBool = AtomicBool::new(false);
static PAT_ENABLED: AtomicBool = AtomicBool::new(false);
static HHDM_ACTIVE: AtomicBool = AtomicBool::new(false);
static IDENTITY_MAP_ACTIVE: AtomicBool = AtomicBool::new(true);
static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);
static MMIO_ARENA_NEXT: AtomicU64 = AtomicU64::new(0);
static mut GUARD_PAGES: GuardPageRegistry = GuardPageRegistry::empty();
static VMM_LOCK: InterruptSpinLock<()> = InterruptSpinLock::new_ranked((), VMM_LOCK_RANK);

pub(crate) fn nx_enabled() -> bool {
    NX_ENABLED.load(Ordering::Acquire)
}

pub(crate) fn verify_smp_mutation_gate() -> bool {
    crate::arch::multiprocessor_online()
        && ensure_runtime_mapping_supported(KERNEL_STACK_ARENA_BASE)
            == Err(PagingError::SmpMutationUnsupported)
        && ensure_runtime_mapping_supported(VMM_TEST_ADDRESS)
            == Err(PagingError::SmpMutationUnsupported)
        // SAFETY: Each operation must fail at the runtime policy gate before
        // validating or mutating the supplied address/frame.
        && unsafe {
            map_page(KERNEL_STACK_ARENA_BASE, 0, PageFlags::READ_ONLY)
                == Err(PagingError::SmpMutationUnsupported)
                && reserve_guard_page(KERNEL_STACK_ARENA_BASE)
                    == Err(PagingError::SmpMutationUnsupported)
                && unmap_page(KERNEL_STACK_ARENA_BASE)
                    == Err(PagingError::SmpMutationUnsupported)
        }
}

#[used]
static RODATA_PERMISSION_PROBE: u64 = 0x524f_4441_5441_5445;

#[used]
static mut DATA_PERMISSION_PROBE: u64 = 0x4441_5441_5f52_5758;

#[used]
#[link_section = ".data"]
static mut NX_PERMISSION_PROBE: [u8; 1] = [0xc3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageFlags(u64);

impl PageFlags {
    pub const READ_ONLY: Self = Self(0);
    pub const WRITABLE: Self = Self(PTE_WRITABLE);
    pub const USER: Self = Self(PTE_USER);
    pub const NO_EXECUTE: Self = Self(PTE_NO_EXECUTE);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    fn bits(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageMapping {
    pub physical_address: u64,
    pub flags: PageFlags,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CachePolicy {
    Uncached,
    WriteBack,
    WriteCombining,
}

#[derive(Clone, Copy)]
enum CacheRangeAccess {
    Reserved,
    OwnedProbeFrame,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PagingError {
    NonCanonicalAddress,
    UnalignedAddress,
    PhysicalAddressOutOfRange,
    NoNxSupport,
    AlreadyMapped,
    HhdmConflict,
    NotMapped,
    HugePageConflict,
    OutOfMemory,
    AllocatorFailure,
    RollbackFailed,
    UnsupportedPcide,
    UnsupportedPatLayout,
    UnsupportedCachePolicy,
    InvalidMmioRange,
    InvalidRamDescriptor,
    MmioOverlapsManagedMemory,
    UnusableMemoryOverlapsManagedMemory,
    MmioNotMapped,
    GuardPageReserved,
    GuardPageMapped,
    GuardPageRegistry(GuardPageError),
    SmpMutationUnsupported,
    KernelRootUnavailable,
    UserFlagRequired,
    InvalidUserMapping,
    AddressSpaceActive,
    UserMappingsRemain,
    VerificationFailed,
}

pub fn initialize(entries: &[udin_ubp::MemoryMapEntry]) -> Result<bool, PagingError> {
    enable_write_protect();
    configure_pat()?;
    let nx_enabled = enable_nx();
    verify_kernel_permissions(nx_enabled)?;
    verify_table_allocation_rollback()?;
    initialize_hhdm(nx_enabled)?;
    apply_uefi_mmio_policy(entries)?;
    apply_uefi_ram_cache_policy(entries)?;
    verify_ram_cache_policy_transition()?;
    apply_uefi_reserved_memory_cache_policy(entries)?;
    apply_uefi_unusable_memory_policy(entries)?;
    verify_hhdm()?;
    verify_unusable_memory_unmap()?;
    verify_map_unmap(nx_enabled)?;
    verify_mapping_collision(nx_enabled)?;
    verify_guard_page()?;
    KERNEL_ROOT.store(read_cr3() & ADDRESS_MASK, Ordering::Release);
    Ok(nx_enabled)
}

fn configure_pat() -> Result<(), PagingError> {
    if core::arch::x86_64::__cpuid(1).edx & (1 << 16) == 0 {
        return Ok(());
    }
    let cr4 = read_cr4();
    if cr4 & CR4_PCIDE != 0 {
        return Err(PagingError::UnsupportedPcide);
    }

    let low: u32;
    let high: u32;
    // SAFETY: CPUID reports architectural PAT MSR support.
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") IA32_PAT_MSR,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags),
        );
    }
    let current = (u64::from(high) << 32) | u64::from(low);
    let entry_zero = current & 0xff;
    let entry_three = (current >> 24) & 0xff;
    let entry_four = (current >> 32) & 0xff;
    if entry_zero != 0x06 {
        return Err(PagingError::UnsupportedPatLayout);
    }
    if entry_three != 0 || entry_four != 0x01 {
        // Keep firmware PAT entries except index 3 (UC) and index 4 (WC);
        // index 0 remains write-back for inherited mappings.
        let configured = (current & !(0xff << 24) & !(0xff << 32)) | (0x01 << 32);
        // SAFETY: PAT support was verified, WB remains PAT index 0, and the
        // cache/TLB are flushed around the PAT update.
        unsafe {
            core::arch::asm!("wbinvd", options(nostack, preserves_flags));
            core::arch::asm!(
                "wrmsr",
                in("ecx") IA32_PAT_MSR,
                in("eax") configured as u32,
                in("edx") (configured >> 32) as u32,
                options(nomem, nostack, preserves_flags),
            );
            core::arch::asm!("wbinvd", options(nostack, preserves_flags));
        }
        let root = read_cr3() & ADDRESS_MASK;
        flush_all_translations(root, cr4);
    }
    PAT_ENABLED.store(true, Ordering::Relaxed);
    Ok(())
}

fn apply_uefi_mmio_policy(entries: &[udin_ubp::MemoryMapEntry]) -> Result<(), PagingError> {
    for entry in entries {
        if !udin_ubp::is_mmio_memory_type(entry.typ) {
            continue;
        }
        let length = entry
            .page_count
            .checked_mul(PAGE_SIZE)
            .ok_or(PagingError::InvalidMmioRange)?;
        let start = entry.physical_start.min(HHDM_SIZE);
        let end = entry
            .physical_start
            .checked_add(length)
            .ok_or(PagingError::InvalidMmioRange)?
            .min(HHDM_SIZE);
        if start < end {
            // SAFETY: Boot is single-core with interrupts disabled. MMIO and
            // port-space pages are UEFI-reserved and remain mapped in both aliases.
            unsafe { set_mmio_range(start, end - start) }?;
        }
    }
    Ok(())
}

fn apply_uefi_ram_cache_policy(entries: &[udin_ubp::MemoryMapEntry]) -> Result<(), PagingError> {
    let (mut write_back_ranges, mut uncached_ranges) = (0u64, 0u64);
    for entry in entries {
        let cache_policy = udin_memory::reclaimable_ram_cache_policy(entries, entry)
            .map_err(|_| PagingError::InvalidRamDescriptor)?;
        let Some(cache_policy) = cache_policy else {
            continue;
        };
        let length = entry
            .page_count
            .checked_mul(PAGE_SIZE)
            .ok_or(PagingError::InvalidMmioRange)?;
        let start = entry.physical_start.min(HHDM_SIZE);
        let end = entry
            .physical_start
            .checked_add(length)
            .ok_or(PagingError::InvalidMmioRange)?
            .min(HHDM_SIZE);
        if start >= end {
            continue;
        }

        match cache_policy {
            udin_memory::ReclaimableRamCachePolicy::WriteBack => {
                verify_write_back_ram_aliases(start, end)?;
                write_back_ranges += 1;
            }
            udin_memory::ReclaimableRamCachePolicy::Uncached => {
                // SAFETY: PMM excludes reclaimable RAM without WB capability,
                // so this reserved in-HHDM range cannot contain an allocated frame.
                unsafe { set_cache_policy_range(start, end - start, CachePolicy::Uncached) }?;
                uncached_ranges += 1;
            }
        }
    }

    crate::serial::write_raw("UEFI reclaimable RAM cache selectors: ");
    crate::write_decimal(write_back_ranges);
    crate::serial::write_raw(" WB verified, ");
    crate::write_decimal(uncached_ranges);
    crate::serial::write_raw(" UC configured\n");
    Ok(())
}

fn verify_ram_cache_policy_transition() -> Result<(), PagingError> {
    if !HHDM_ACTIVE.load(Ordering::Acquire) || !IDENTITY_MAP_ACTIVE.load(Ordering::Acquire) {
        return Err(PagingError::VerificationFailed);
    }

    // SAFETY: Boot is single-core with interrupts disabled; this frame is
    // retained exclusively until its cache policy has been restored to WB.
    let frame = unsafe { super::allocate_frame() }.ok_or(PagingError::OutOfMemory)?;
    let Some(hhdm_address) = physical_to_virtual(frame) else {
        // SAFETY: The allocated frame has not been exposed.
        unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;
        return Err(PagingError::PhysicalAddressOutOfRange);
    };
    let test_value = 0x4341_4348_4550_5242u64;
    // SAFETY: Both aliases map this newly allocated WB-capable PMM frame.
    unsafe { core::ptr::write_volatile(frame as *mut u64, test_value) };

    let root = read_cr3() & ADDRESS_MASK;
    // Test cache selectors independently from existing alias execute permissions.
    let check_nx = false;
    let aliases_are_wb =
        cache_alias_has_policy(root, frame, frame, check_nx, CachePolicy::WriteBack)
            && cache_alias_has_policy(root, hhdm_address, frame, check_nx, CachePolicy::WriteBack);
    if !aliases_are_wb {
        crate::serial::write_raw("Synthetic cache policy transition failed: initial WB aliases\n");
        return Err(PagingError::VerificationFailed);
    }

    let uncached_result =
        match unsafe { set_cache_policy_probe_frame(frame, CachePolicy::Uncached) } {
            Ok(()) => {
                let aliases_are_uc =
                    cache_alias_has_policy(root, frame, frame, check_nx, CachePolicy::Uncached)
                        && cache_alias_has_policy(
                            root,
                            hhdm_address,
                            frame,
                            check_nx,
                            CachePolicy::Uncached,
                        );
                // SAFETY: Cache policy was transitioned and both aliases remain mapped.
                let identity_value = unsafe { core::ptr::read_volatile(frame as *const u64) };
                // SAFETY: The HHDM alias remains mapped to this exclusively owned frame.
                let hhdm_value = unsafe { core::ptr::read_volatile(hhdm_address as *const u64) };
                if aliases_are_uc && identity_value == test_value && hhdm_value == test_value {
                    Ok(())
                } else {
                    crate::serial::write_raw(
                        "Synthetic cache policy transition failed: UC alias/content verification\n",
                    );
                    Err(PagingError::VerificationFailed)
                }
            }
            Err(error) => {
                crate::serial::write_raw(
                    "Synthetic cache policy transition failed: UC mapping operation\n",
                );
                Err(error)
            }
        };

    // Restore WB even when the UC transition or its verification failed.
    // SAFETY: This probe still owns the allocated frame exclusively.
    if let Err(error) = unsafe { set_cache_policy_probe_frame(frame, CachePolicy::WriteBack) } {
        crate::serial::write_raw("Synthetic cache policy transition failed: WB restoration\n");
        return Err(error);
    }
    let aliases_are_wb =
        cache_alias_has_policy(root, frame, frame, check_nx, CachePolicy::WriteBack)
            && cache_alias_has_policy(root, hhdm_address, frame, check_nx, CachePolicy::WriteBack);
    // SAFETY: Both aliases remain mapped after the WB restoration.
    let identity_value = unsafe { core::ptr::read_volatile(frame as *const u64) };
    // SAFETY: The HHDM alias remains mapped to this exclusively owned frame.
    let hhdm_value = unsafe { core::ptr::read_volatile(hhdm_address as *const u64) };
    if !aliases_are_wb || identity_value != test_value || hhdm_value != test_value {
        crate::serial::write_raw(
            "Synthetic cache policy transition failed: restored WB verification\n",
        );
        return Err(PagingError::VerificationFailed);
    }

    // SAFETY: WB is restored and the frame is no longer accessed by this probe.
    unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;
    uncached_result?;
    crate::serial::write_raw(
        "Synthetic cache policy transition: PMM frame WB->UC->WB verified on both aliases\n",
    );
    Ok(())
}

fn verify_write_back_ram_aliases(
    physical_start: u64,
    physical_end: u64,
) -> Result<(), PagingError> {
    let root = read_cr3() & ADDRESS_MASK;
    let last_physical = physical_end
        .checked_sub(PAGE_SIZE)
        .ok_or(PagingError::InvalidMmioRange)?;
    let identity_active = IDENTITY_MAP_ACTIVE.load(Ordering::Acquire);
    if (identity_active
        && (!cache_alias_has_policy(
            root,
            physical_start,
            physical_start,
            false,
            CachePolicy::WriteBack,
        ) || !cache_alias_has_policy(
            root,
            last_physical,
            last_physical,
            false,
            CachePolicy::WriteBack,
        )))
        || !cache_alias_has_policy(
            root,
            HHDM_BASE + physical_start,
            physical_start,
            false,
            CachePolicy::WriteBack,
        )
        || !cache_alias_has_policy(
            root,
            HHDM_BASE + last_physical,
            last_physical,
            false,
            CachePolicy::WriteBack,
        )
    {
        return Err(PagingError::VerificationFailed);
    }
    Ok(())
}

fn apply_uefi_reserved_memory_cache_policy(
    entries: &[udin_ubp::MemoryMapEntry],
) -> Result<(), PagingError> {
    let (mut reserved_wb, mut reserved_uc) = (0u64, 0u64);
    let (mut pal_code_wb, mut pal_code_uc) = (0u64, 0u64);
    let (mut persistent_wb, mut persistent_uc) = (0u64, 0u64);
    let (mut acpi_wb, mut acpi_uc, mut runtime_wb, mut runtime_uc) = (0u64, 0u64, 0u64, 0u64);
    for entry in entries {
        let is_runtime_memory = udin_ubp::is_runtime_memory_descriptor(entry);
        let is_uefi_reserved = entry.typ == udin_ubp::EFI_MEMORY_TYPE_RESERVED;
        let is_pal_code = entry.typ == udin_ubp::EFI_MEMORY_TYPE_PAL_CODE;
        let is_acpi = matches!(
            entry.typ,
            udin_ubp::EFI_MEMORY_TYPE_ACPI_RECLAIM | udin_ubp::EFI_MEMORY_TYPE_ACPI_NVS
        );
        let is_persistent = entry.typ == udin_ubp::EFI_MEMORY_TYPE_PERSISTENT;
        if !is_uefi_reserved && !is_pal_code && !is_acpi && !is_runtime_memory && !is_persistent {
            continue;
        }
        let length = entry
            .page_count
            .checked_mul(PAGE_SIZE)
            .ok_or(PagingError::InvalidMmioRange)?;
        let start = entry.physical_start.min(HHDM_SIZE);
        let end = entry
            .physical_start
            .checked_add(length)
            .ok_or(PagingError::InvalidMmioRange)?
            .min(HHDM_SIZE);
        if start >= end {
            continue;
        }

        let write_back_supported = udin_ubp::memory_range_has_cache_capability(
            entries,
            entry.typ,
            entry.physical_start,
            length,
            udin_ubp::EFI_MEMORY_ATTRIBUTE_WB,
        );
        let policy = if write_back_supported {
            CachePolicy::WriteBack
        } else {
            CachePolicy::Uncached
        };
        // SAFETY: These firmware ranges are reserved by the validated UEFI
        // map; the helper updates and verifies each active alias.
        unsafe { set_cache_policy_range(start, end - start, policy) }?;
        if is_runtime_memory {
            match write_back_supported {
                true => runtime_wb += 1,
                false => runtime_uc += 1,
            }
        } else if is_uefi_reserved {
            match write_back_supported {
                true => reserved_wb += 1,
                false => reserved_uc += 1,
            }
        } else if is_pal_code {
            match write_back_supported {
                true => pal_code_wb += 1,
                false => pal_code_uc += 1,
            }
        } else if is_persistent {
            match write_back_supported {
                true => persistent_wb += 1,
                false => persistent_uc += 1,
            }
        } else if is_acpi {
            match write_back_supported {
                true => acpi_wb += 1,
                false => acpi_uc += 1,
            }
        }
    }

    crate::serial::write_raw("UEFI reserved-memory cache policy: ");
    crate::write_decimal(reserved_wb);
    crate::serial::write_raw(" WB, ");
    crate::write_decimal(reserved_uc);
    crate::serial::write_raw(" UC aliases verified\n");
    crate::serial::write_raw("UEFI PAL-code cache policy: ");
    crate::write_decimal(pal_code_wb);
    crate::serial::write_raw(" WB, ");
    crate::write_decimal(pal_code_uc);
    crate::serial::write_raw(" UC aliases verified; PMM excluded\n");
    crate::serial::write_raw("UEFI persistent-memory cache policy: ");
    crate::write_decimal(persistent_wb);
    crate::serial::write_raw(" WB, ");
    crate::write_decimal(persistent_uc);
    crate::serial::write_raw(" UC aliases verified; PMM excluded\n");
    crate::serial::write_raw("UEFI ACPI cache policy: ");
    crate::write_decimal(acpi_wb);
    crate::serial::write_raw(" WB, ");
    crate::write_decimal(acpi_uc);
    crate::serial::write_raw(" UC aliases verified\n");
    crate::serial::write_raw("UEFI runtime-memory cache policy: ");
    crate::write_decimal(runtime_wb);
    crate::serial::write_raw(" WB, ");
    crate::write_decimal(runtime_uc);
    crate::serial::write_raw(" UC aliases verified\n");
    Ok(())
}

fn apply_uefi_unusable_memory_policy(
    entries: &[udin_ubp::MemoryMapEntry],
) -> Result<(), PagingError> {
    let (mut unusable_pages, mut unaccepted_pages) = (0u64, 0u64);
    for entry in entries {
        let is_unusable = entry.typ == udin_ubp::EFI_MEMORY_TYPE_UNUSABLE;
        let is_unaccepted = entry.typ == udin_ubp::EFI_MEMORY_TYPE_UNACCEPTED;
        if !is_unusable && !is_unaccepted {
            continue;
        }
        let length = entry
            .page_count
            .checked_mul(PAGE_SIZE)
            .ok_or(PagingError::InvalidMmioRange)?;
        let start = entry.physical_start.min(HHDM_SIZE);
        let end = entry
            .physical_start
            .checked_add(length)
            .ok_or(PagingError::InvalidMmioRange)?
            .min(HHDM_SIZE);
        if start >= end {
            continue;
        }
        // SAFETY: EFI UnusableMemory descriptors are reserved and never PMM
        // candidates. Boot is single-core with interrupts disabled.
        if unsafe { super::overlaps_managed_range(start, end) } {
            return Err(PagingError::UnusableMemoryOverlapsManagedMemory);
        }
        // SAFETY: The validated descriptor is reserved by UEFI. Remove both
        // aliases so no kernel path can accidentally access unusable frames.
        if let Err(error) = unsafe { unmap_physical_range(start, end - start) } {
            crate::serial::write_raw("UEFI unusable-memory alias removal failed\n");
            return Err(error);
        }
        let pages = (end - start) / PAGE_SIZE;
        if is_unusable {
            unusable_pages += pages;
        } else {
            unaccepted_pages += pages;
        }
    }

    crate::serial::write_raw("UEFI unusable memory excluded from aliases: ");
    crate::write_decimal(unusable_pages);
    crate::serial::write_raw(" pages; unaccepted memory excluded: ");
    crate::write_decimal(unaccepted_pages);
    crate::serial::write_raw(" pages\n");
    Ok(())
}

fn verify_kernel_permissions(nx_enabled: bool) -> Result<(), PagingError> {
    let text_address = crate::_start as *const () as u64;
    let rodata_address = core::ptr::addr_of!(RODATA_PERMISSION_PROBE) as u64;
    let data_address = core::ptr::addr_of_mut!(DATA_PERMISSION_PROBE);
    let nx_address = core::ptr::addr_of_mut!(NX_PERMISSION_PROBE).cast::<u8>();

    let text_write_fault = crate::arch::verify_write_protection_fault(text_address);
    let rodata_write_fault = crate::arch::verify_write_protection_fault(rodata_address);
    // SAFETY: The linker places this static in the writable higher-half .data segment.
    let original_data = unsafe { core::ptr::read_volatile(data_address) };
    // SAFETY: The .data mapping is writable; restore its original contents after the probe.
    unsafe { core::ptr::write_volatile(data_address, original_data ^ 0xffff_ffff_ffff_ffff) };
    // SAFETY: The .data mapping remains writable and is restored below.
    let updated_data = unsafe { core::ptr::read_volatile(data_address) };
    // SAFETY: Restore the static before continuing boot.
    unsafe { core::ptr::write_volatile(data_address, original_data) };
    let nx_fault = if nx_enabled {
        crate::arch::verify_nx_fault(nx_address as u64)
    } else {
        true
    };

    if !text_write_fault
        || !rodata_write_fault
        || updated_data != original_data ^ 0xffff_ffff_ffff_ffff
        || !nx_fault
    {
        return Err(PagingError::VerificationFailed);
    }
    Ok(())
}

/// Returns the HHDM alias for a physical address after paging initialization.
pub fn physical_to_virtual(physical_address: u64) -> Option<u64> {
    if physical_address < HHDM_SIZE {
        Some(HHDM_BASE + physical_address)
    } else {
        None
    }
}

/// Maps one executable identity page for an AP SIPI trampoline.
///
/// # Safety
/// The caller must pass an allocated page below 1 MiB, keep interrupts
/// disabled, and ensure no application processor is running.
pub(crate) unsafe fn map_ap_trampoline(physical_address: u64) -> Result<(), PagingError> {
    if physical_address >= 0x10_0000 {
        return Err(PagingError::PhysicalAddressOutOfRange);
    }
    // SAFETY: The caller owns the low-memory page and boot is still serialized.
    unsafe { map_page(physical_address, physical_address, PageFlags::READ_ONLY) }
}

/// Returns the active PML4 frame addressable by the 32-bit SIPI path.
///
/// # Safety
/// The caller must keep interrupts disabled, ensure no other CPU can modify
/// page tables, and retain the returned frame for the lifetime of APs.
pub(crate) unsafe fn active_root_below_4g() -> Result<u64, PagingError> {
    let active_root = read_cr3() & ADDRESS_MASK;
    if active_root >= 1u64 << 32 {
        return Err(PagingError::PhysicalAddressOutOfRange);
    }
    Ok(active_root)
}

pub(crate) fn active_root() -> u64 {
    read_cr3() & ADDRESS_MASK
}

/// Removes the first 512 GiB identity mapping after the kernel has moved to
/// higher-half code and stack and all physical access uses the HHDM.
///
/// # Safety
/// The caller must keep interrupts disabled, run on a higher-half stack, and
/// ensure the single active CPU has no outstanding identity-map references.
pub(crate) unsafe fn remove_identity_map() -> Result<(), &'static str> {
    if !HHDM_ACTIVE.load(Ordering::Acquire) {
        return Err("HHDM is not active");
    }

    let cr4 = read_cr4();
    if cr4 & CR4_PCIDE != 0 {
        return Err("PCID is enabled; identity-map TLB invalidation is unsupported");
    }

    let root = read_cr3() & ADDRESS_MASK;
    if read_entry(root, 0) & PTE_PRESENT == 0 {
        return Err("identity-map PML4 entry is already absent");
    }

    // SAFETY: Boot is single-core with interrupts disabled and the PMM is
    // initialized; this frame is reserved exclusively for the transition probe.
    let frame = unsafe { super::allocate_frame() }.ok_or("no frame for identity-map probe")?;
    let Some(hhdm_address) = physical_to_virtual(frame) else {
        // SAFETY: The allocated frame has not been exposed.
        unsafe { super::free_frame(frame) }
            .map_err(|_| "could not free identity-map probe frame")?;
        return Err("identity-map probe frame is outside the HHDM");
    };

    // SAFETY: This PMM frame is exclusively owned and mapped writable in the HHDM.
    unsafe {
        core::ptr::write_volatile(hhdm_address as *mut u64, IDENTITY_MAP_PROBE_VALUE);
    }
    write_entry(root, 0, 0);
    flush_all_translations(root, cr4);

    let identity_entry_removed = read_entry(root, 0) == 0;
    let identity_fault_verified = crate::arch::verify_not_present_write_fault(frame);
    // SAFETY: The HHDM alias remains mapped to the exclusively-owned probe frame.
    let hhdm_value = unsafe { core::ptr::read_volatile(hhdm_address as *const u64) };
    if !identity_entry_removed || !identity_fault_verified || hhdm_value != IDENTITY_MAP_PROBE_VALUE
    {
        // SAFETY: No additional mapping was installed for the probe frame.
        unsafe { super::free_frame(frame) }
            .map_err(|_| "could not free identity-map probe frame")?;
        return Err("identity-map removal or HHDM preservation probe failed");
    }

    let mut flags = PageFlags::WRITABLE;
    if NX_ENABLED.load(Ordering::Relaxed) {
        flags = flags.union(PageFlags::NO_EXECUTE);
    }
    // SAFETY: The frame is exclusively owned, interrupts are disabled, and the
    // test virtual address was cleared by the earlier VMM boot probes.
    if unsafe { map_page(VMM_TEST_ADDRESS, frame, flags) }.is_err() {
        // SAFETY: Mapping failed before the frame was reachable at the test VA.
        unsafe { super::free_frame(frame) }
            .map_err(|_| "could not free identity-map probe frame")?;
        return Err("post-transition VMM mapping failed");
    }
    // SAFETY: The post-transition VMM mapping is writable and maps this frame.
    unsafe {
        core::ptr::write_volatile(
            VMM_TEST_ADDRESS as *mut u64,
            POST_TRANSITION_VMM_PROBE_VALUE,
        );
    }
    // SAFETY: The mapping remains present and readable.
    let vmm_value = unsafe { core::ptr::read_volatile(VMM_TEST_ADDRESS as *const u64) };
    // SAFETY: The test mapping is serialized and is detached before releasing its frame.
    let mapping =
        unsafe { unmap_page(VMM_TEST_ADDRESS) }.map_err(|_| "post-transition VMM unmap failed")?;
    // SAFETY: The HHDM alias remains mapped to the exclusively-owned probe frame.
    let hhdm_value = unsafe { core::ptr::read_volatile(hhdm_address as *const u64) };
    let mapping_verified = mapping.physical_address == frame
        && mapping.flags == flags
        && vmm_value == POST_TRANSITION_VMM_PROBE_VALUE
        && hhdm_value == POST_TRANSITION_VMM_PROBE_VALUE;
    // SAFETY: The probe is complete and no mapping references this PMM frame.
    unsafe { super::free_frame(frame) }.map_err(|_| "could not free identity-map probe frame")?;

    if !mapping_verified {
        return Err("post-transition VMM access or cleanup verification failed");
    }

    IDENTITY_MAP_ACTIVE.store(false, Ordering::Release);
    Ok(())
}

pub(crate) fn initialize_framebuffer(
    framebuffer: udin_ubp::FramebufferInfo,
) -> Result<bool, PagingError> {
    if !framebuffer.is_valid() {
        return Err(PagingError::InvalidMmioRange);
    }
    if !framebuffer.is_present() {
        return Ok(false);
    }
    let framebuffer_end = framebuffer
        .base
        .checked_add(framebuffer.size)
        .ok_or(PagingError::InvalidMmioRange)?;
    let physical_start = framebuffer.base & !(PAGE_SIZE - 1);
    let physical_end = framebuffer_end
        .checked_add(PAGE_SIZE - 1)
        .ok_or(PagingError::InvalidMmioRange)?
        & !(PAGE_SIZE - 1);
    // SAFETY: GOP metadata is validated by UBP, PMM overlap is rejected by
    // set_mmio_range, and initialization remains serialized with interrupts off.
    unsafe { set_mmio_range(physical_start, physical_end - physical_start) }?;
    Ok(true)
}

/// Enables write-combining only when UEFI advertises it for the complete
/// framebuffer range and the configured PAT provides a WC entry.
///
/// # Safety
/// The caller must ensure no other CPU accesses the framebuffer while its
/// cache policy is changed. The VMM lock serializes page-table metadata.
pub(crate) unsafe fn try_enable_framebuffer_write_combining(
    framebuffer: udin_ubp::FramebufferInfo,
    entries: &[udin_ubp::MemoryMapEntry],
) -> Result<bool, PagingError> {
    if !framebuffer.is_valid() {
        return Err(PagingError::InvalidMmioRange);
    }
    if !framebuffer.is_present() || !PAT_ENABLED.load(Ordering::Acquire) {
        return Ok(false);
    }
    let framebuffer_end = framebuffer
        .base
        .checked_add(framebuffer.size)
        .ok_or(PagingError::InvalidMmioRange)?;
    let physical_start = framebuffer.base & !(PAGE_SIZE - 1);
    let physical_end = framebuffer_end
        .checked_add(PAGE_SIZE - 1)
        .ok_or(PagingError::InvalidMmioRange)?
        & !(PAGE_SIZE - 1);
    let length = physical_end
        .checked_sub(physical_start)
        .ok_or(PagingError::InvalidMmioRange)?;
    // SAFETY: GOP validation established the device range; the generic helper
    // checks alignment, HHDM bounds, descriptor coverage, and PAT support.
    unsafe { try_enable_write_combining_range(physical_start, length, entries) }
}

/// Upgrades a page-aligned MMIO range to WC only when every covering UEFI
/// descriptor advertises that capability and PAT is configured.
///
/// # Safety
/// The caller must own or otherwise be authorized to change the device range
/// and ensure no other CPU accesses it while its cache policy is changed. The
/// VMM lock serializes page-table metadata.
pub(crate) unsafe fn try_enable_write_combining_range(
    physical_start: u64,
    length: u64,
    entries: &[udin_ubp::MemoryMapEntry],
) -> Result<bool, PagingError> {
    if crate::arch::multiprocessor_online() {
        return Err(PagingError::SmpMutationUnsupported);
    }
    let physical_end = physical_start
        .checked_add(length)
        .ok_or(PagingError::InvalidMmioRange)?;
    if length == 0
        || physical_start % PAGE_SIZE != 0
        || length % PAGE_SIZE != 0
        || physical_end > HHDM_SIZE
    {
        return Err(PagingError::InvalidMmioRange);
    }
    if !PAT_ENABLED.load(Ordering::Acquire) {
        return Ok(false);
    }
    if !udin_ubp::memory_range_has_cache_capability(
        entries,
        udin_ubp::EFI_MEMORY_TYPE_MMIO,
        physical_start,
        length,
        udin_ubp::EFI_MEMORY_ATTRIBUTE_WC,
    ) {
        return Ok(false);
    }
    // SAFETY: The caller guarantees ownership of the device range, UEFI
    // advertises WC for every page, and the update is serialized during boot.
    unsafe { set_cache_policy_range(physical_start, length, CachePolicy::WriteCombining) }?;
    Ok(true)
}

/// Marks a reserved physical range and its active aliases as uncached.
///
/// # Safety
/// The caller must pass an authorized reserved MMIO or MMIO port-space range
/// below `HHDM_SIZE` and ensure no other CPU accesses it during the update. The
/// VMM lock serializes page-table metadata.
pub(crate) unsafe fn set_mmio_range(physical_start: u64, length: u64) -> Result<(), PagingError> {
    // SAFETY: The caller guarantees the range is reserved and unused by other
    // CPUs during this cache-policy update.
    unsafe { set_cache_policy_range(physical_start, length, CachePolicy::Uncached) }
}

unsafe fn set_cache_policy_range(
    physical_start: u64,
    length: u64,
    policy: CachePolicy,
) -> Result<(), PagingError> {
    if crate::arch::multiprocessor_online() {
        return Err(PagingError::SmpMutationUnsupported);
    }
    let _vmm = VMM_LOCK.lock();
    unsafe {
        set_cache_policy_range_inner(physical_start, length, policy, CacheRangeAccess::Reserved)
    }
}

unsafe fn set_cache_policy_probe_frame(frame: u64, policy: CachePolicy) -> Result<(), PagingError> {
    let _vmm = VMM_LOCK.lock();
    unsafe {
        set_cache_policy_range_inner(frame, PAGE_SIZE, policy, CacheRangeAccess::OwnedProbeFrame)
    }
}

unsafe fn set_cache_policy_range_inner(
    physical_start: u64,
    length: u64,
    policy: CachePolicy,
    access: CacheRangeAccess,
) -> Result<(), PagingError> {
    if policy == CachePolicy::WriteCombining && !PAT_ENABLED.load(Ordering::Acquire) {
        return Err(PagingError::UnsupportedCachePolicy);
    }
    let cr4 = read_cr4();
    if cr4 & CR4_PCIDE != 0 {
        return Err(PagingError::UnsupportedPcide);
    }
    let physical_end = physical_start
        .checked_add(length)
        .ok_or(PagingError::InvalidMmioRange)?;
    if length == 0
        || physical_start % PAGE_SIZE != 0
        || length % PAGE_SIZE != 0
        || physical_end > HHDM_SIZE
    {
        return Err(PagingError::InvalidMmioRange);
    }
    // SAFETY: The VMM lock is held and the PMM API serializes allocator access.
    let overlaps_managed = unsafe { super::overlaps_managed_range(physical_start, physical_end) };
    match access {
        CacheRangeAccess::Reserved if overlaps_managed => {
            return Err(PagingError::MmioOverlapsManagedMemory);
        }
        CacheRangeAccess::OwnedProbeFrame
            if length != PAGE_SIZE
                || !overlaps_managed
                || !unsafe { super::is_frame_allocated(physical_start) } =>
        {
            return Err(PagingError::VerificationFailed);
        }
        _ => {}
    }

    let root = read_cr3() & ADDRESS_MASK;
    let nx_enabled = NX_ENABLED.load(Ordering::Relaxed);
    let identity_active = IDENTITY_MAP_ACTIVE.load(Ordering::Acquire);
    // Split all active aliases before changing cache attributes. On allocation
    // failure, the translations remain equivalent and cache policy unchanged.
    if identity_active {
        prepare_cache_alias(root, physical_start, physical_start, length)?;
    }
    prepare_cache_alias(root, HHDM_BASE + physical_start, physical_start, length)?;
    // Flush cached lines before and after changing this physical range's type.
    // SAFETY: WBINVD is available in long mode and interrupts remain disabled.
    unsafe { core::arch::asm!("wbinvd", options(nostack, preserves_flags)) };
    if identity_active {
        set_alias_cache_policy(
            root,
            physical_start,
            physical_start,
            length,
            nx_enabled,
            policy,
        )?;
    }
    set_alias_cache_policy(
        root,
        HHDM_BASE + physical_start,
        physical_start,
        length,
        nx_enabled,
        policy,
    )?;
    flush_all_translations(root, cr4);
    // SAFETY: Complete the cache-type transition after invalidating translations.
    unsafe { core::arch::asm!("wbinvd", options(nostack, preserves_flags)) };

    let last_physical = physical_end - PAGE_SIZE;
    if (identity_active
        && (!cache_alias_has_policy(root, physical_start, physical_start, nx_enabled, policy)
            || !cache_alias_has_policy(root, last_physical, last_physical, nx_enabled, policy)))
        || !cache_alias_has_policy(
            root,
            HHDM_BASE + physical_start,
            physical_start,
            nx_enabled,
            policy,
        )
        || !cache_alias_has_policy(
            root,
            HHDM_BASE + last_physical,
            last_physical,
            nx_enabled,
            policy,
        )
    {
        return Err(PagingError::VerificationFailed);
    }
    Ok(())
}

unsafe fn unmap_physical_range(physical_start: u64, length: u64) -> Result<(), PagingError> {
    let physical_end = physical_start
        .checked_add(length)
        .ok_or(PagingError::InvalidMmioRange)?;
    if length == 0
        || physical_start % PAGE_SIZE != 0
        || length % PAGE_SIZE != 0
        || physical_end > HHDM_SIZE
    {
        return Err(PagingError::InvalidMmioRange);
    }
    if !HHDM_ACTIVE.load(Ordering::Acquire) {
        return Err(PagingError::MmioNotMapped);
    }
    let cr4 = read_cr4();
    if cr4 & CR4_PCIDE != 0 {
        return Err(PagingError::UnsupportedPcide);
    }

    let root = read_cr3() & ADDRESS_MASK;
    let identity_active = IDENTITY_MAP_ACTIVE.load(Ordering::Acquire);
    if identity_active {
        prepare_cache_alias(root, physical_start, physical_start, length)?;
    }
    prepare_cache_alias(root, HHDM_BASE + physical_start, physical_start, length)?;
    if identity_active {
        unmap_alias_range(root, physical_start, physical_start, length)?;
    }
    unmap_alias_range(root, HHDM_BASE + physical_start, physical_start, length)?;
    flush_all_translations(root, cr4);

    let last_physical = physical_end - PAGE_SIZE;
    if (identity_active
        && (!alias_is_unmapped(root, physical_start) || !alias_is_unmapped(root, last_physical)))
        || !alias_is_unmapped(root, HHDM_BASE + physical_start)
        || !alias_is_unmapped(root, HHDM_BASE + last_physical)
    {
        return Err(PagingError::VerificationFailed);
    }
    Ok(())
}

fn prepare_cache_alias(
    root: u64,
    mut virtual_address: u64,
    mut physical_address: u64,
    length: u64,
) -> Result<(), PagingError> {
    let mut remaining = length;
    while remaining != 0 {
        let indices = page_table_indices(virtual_address);
        let pml4e = read_entry(root, indices[0]);
        if pml4e & PTE_PRESENT == 0 || pml4e & PTE_LARGE != 0 {
            return Err(PagingError::MmioNotMapped);
        }
        let pdpt = pml4e & ADDRESS_MASK;
        let pdpte = read_entry(pdpt, indices[1]);
        if pdpte & PTE_PRESENT == 0 {
            return Err(PagingError::MmioNotMapped);
        }
        if pdpte & PTE_LARGE != 0 {
            if pdpte & LARGE_1G_ADDRESS_MASK != physical_address & LARGE_1G_ADDRESS_MASK {
                return Err(PagingError::MmioNotMapped);
            }
            if virtual_address % GIGA_PAGE_SIZE == 0
                && physical_address % GIGA_PAGE_SIZE == 0
                && remaining >= GIGA_PAGE_SIZE
            {
                virtual_address += GIGA_PAGE_SIZE;
                physical_address += GIGA_PAGE_SIZE;
                remaining -= GIGA_PAGE_SIZE;
                continue;
            }
            split_large_page(pdpt, indices[1], pdpte, 1, root, virtual_address)?;
            continue;
        }

        let pd = pdpte & ADDRESS_MASK;
        let pde = read_entry(pd, indices[2]);
        if pde & PTE_PRESENT == 0 {
            return Err(PagingError::MmioNotMapped);
        }
        if pde & PTE_LARGE != 0 {
            if pde & LARGE_2M_ADDRESS_MASK != physical_address & LARGE_2M_ADDRESS_MASK {
                return Err(PagingError::MmioNotMapped);
            }
            if virtual_address % (1 << 21) == 0
                && physical_address % (1 << 21) == 0
                && remaining >= 1 << 21
            {
                virtual_address += 1 << 21;
                physical_address += 1 << 21;
                remaining -= 1 << 21;
                continue;
            }
            split_large_page(pd, indices[2], pde, 2, root, virtual_address)?;
            continue;
        }

        let pt = pde & ADDRESS_MASK;
        let pte = read_entry(pt, indices[3]);
        if pte & PTE_PRESENT == 0 || pte & ADDRESS_MASK != physical_address {
            return Err(PagingError::MmioNotMapped);
        }
        virtual_address += PAGE_SIZE;
        physical_address += PAGE_SIZE;
        remaining -= PAGE_SIZE;
    }
    Ok(())
}

fn unmap_alias_range(
    root: u64,
    mut virtual_address: u64,
    mut physical_address: u64,
    length: u64,
) -> Result<(), PagingError> {
    let mut remaining = length;
    while remaining != 0 {
        let indices = page_table_indices(virtual_address);
        let pml4e = read_entry(root, indices[0]);
        if pml4e & PTE_PRESENT == 0 || pml4e & PTE_LARGE != 0 {
            return Err(PagingError::MmioNotMapped);
        }
        let pdpt = pml4e & ADDRESS_MASK;
        let pdpte = read_entry(pdpt, indices[1]);
        if pdpte & PTE_PRESENT == 0 {
            return Err(PagingError::MmioNotMapped);
        }
        if pdpte & PTE_LARGE != 0 {
            if pdpte & LARGE_1G_ADDRESS_MASK != physical_address & LARGE_1G_ADDRESS_MASK {
                return Err(PagingError::MmioNotMapped);
            }
            if virtual_address % GIGA_PAGE_SIZE == 0
                && physical_address % GIGA_PAGE_SIZE == 0
                && remaining >= GIGA_PAGE_SIZE
            {
                write_entry(pdpt, indices[1], 0);
                virtual_address += GIGA_PAGE_SIZE;
                physical_address += GIGA_PAGE_SIZE;
                remaining -= GIGA_PAGE_SIZE;
                continue;
            }
            split_large_page(pdpt, indices[1], pdpte, 1, root, virtual_address)?;
            continue;
        }

        let pd = pdpte & ADDRESS_MASK;
        let pde = read_entry(pd, indices[2]);
        if pde & PTE_PRESENT == 0 {
            return Err(PagingError::MmioNotMapped);
        }
        if pde & PTE_LARGE != 0 {
            if pde & LARGE_2M_ADDRESS_MASK != physical_address & LARGE_2M_ADDRESS_MASK {
                return Err(PagingError::MmioNotMapped);
            }
            if virtual_address % (1 << 21) == 0
                && physical_address % (1 << 21) == 0
                && remaining >= 1 << 21
            {
                write_entry(pd, indices[2], 0);
                virtual_address += 1 << 21;
                physical_address += 1 << 21;
                remaining -= 1 << 21;
                continue;
            }
            split_large_page(pd, indices[2], pde, 2, root, virtual_address)?;
            continue;
        }

        let pt = pde & ADDRESS_MASK;
        let pte = read_entry(pt, indices[3]);
        if pte & PTE_PRESENT == 0 || pte & ADDRESS_MASK != physical_address {
            return Err(PagingError::MmioNotMapped);
        }
        write_entry(pt, indices[3], 0);
        virtual_address += PAGE_SIZE;
        physical_address += PAGE_SIZE;
        remaining -= PAGE_SIZE;
    }
    Ok(())
}

fn set_alias_cache_policy(
    root: u64,
    mut virtual_address: u64,
    mut physical_address: u64,
    length: u64,
    nx_enabled: bool,
    policy: CachePolicy,
) -> Result<(), PagingError> {
    let mut remaining = length;
    while remaining != 0 {
        let indices = page_table_indices(virtual_address);
        let pml4e = read_entry(root, indices[0]);
        if pml4e & PTE_PRESENT == 0 || pml4e & PTE_LARGE != 0 {
            return Err(PagingError::MmioNotMapped);
        }
        let pdpt = pml4e & ADDRESS_MASK;
        let pdpte = read_entry(pdpt, indices[1]);
        if pdpte & PTE_PRESENT == 0 {
            return Err(PagingError::MmioNotMapped);
        }
        if pdpte & PTE_LARGE != 0 {
            if pdpte & LARGE_1G_ADDRESS_MASK != physical_address & LARGE_1G_ADDRESS_MASK {
                return Err(PagingError::MmioNotMapped);
            }
            if virtual_address % GIGA_PAGE_SIZE == 0
                && physical_address % GIGA_PAGE_SIZE == 0
                && remaining >= GIGA_PAGE_SIZE
            {
                write_entry(
                    pdpt,
                    indices[1],
                    cache_policy_leaf(pdpte, nx_enabled, policy, true),
                );
                virtual_address += GIGA_PAGE_SIZE;
                physical_address += GIGA_PAGE_SIZE;
                remaining -= GIGA_PAGE_SIZE;
                continue;
            }
            return Err(PagingError::MmioNotMapped);
        }

        let pd = pdpte & ADDRESS_MASK;
        let pde = read_entry(pd, indices[2]);
        if pde & PTE_PRESENT == 0 {
            return Err(PagingError::MmioNotMapped);
        }
        if pde & PTE_LARGE != 0 {
            if pde & LARGE_2M_ADDRESS_MASK != physical_address & LARGE_2M_ADDRESS_MASK {
                return Err(PagingError::MmioNotMapped);
            }
            if virtual_address % (1 << 21) == 0
                && physical_address % (1 << 21) == 0
                && remaining >= 1 << 21
            {
                write_entry(
                    pd,
                    indices[2],
                    cache_policy_leaf(pde, nx_enabled, policy, true),
                );
                virtual_address += 1 << 21;
                physical_address += 1 << 21;
                remaining -= 1 << 21;
                continue;
            }
            return Err(PagingError::MmioNotMapped);
        }

        let pt = pde & ADDRESS_MASK;
        let pte = read_entry(pt, indices[3]);
        if pte & PTE_PRESENT == 0 || pte & ADDRESS_MASK != physical_address {
            return Err(PagingError::MmioNotMapped);
        }
        write_entry(
            pt,
            indices[3],
            cache_policy_leaf(pte, nx_enabled, policy, false),
        );
        virtual_address += PAGE_SIZE;
        physical_address += PAGE_SIZE;
        remaining -= PAGE_SIZE;
    }
    Ok(())
}

fn cache_policy_leaf(entry: u64, nx_enabled: bool, policy: CachePolicy, large_page: bool) -> u64 {
    let pat_bit = if large_page {
        PTE_PAT_LARGE
    } else {
        PTE_PAT_4K
    };
    let cache_mask = PTE_WRITE_THROUGH | PTE_CACHE_DISABLE | pat_bit;
    let cache_bits = match policy {
        CachePolicy::Uncached => PTE_WRITE_THROUGH | PTE_CACHE_DISABLE,
        CachePolicy::WriteBack => 0,
        CachePolicy::WriteCombining => pat_bit,
    };
    let mut updated = (entry & !cache_mask) | cache_bits | PTE_WRITABLE;
    if nx_enabled {
        updated |= PTE_NO_EXECUTE;
    }
    updated
}

fn cache_alias_has_policy(
    root: u64,
    virtual_address: u64,
    physical_address: u64,
    nx_enabled: bool,
    policy: CachePolicy,
) -> bool {
    let indices = page_table_indices(virtual_address);
    let pml4e = read_entry(root, indices[0]);
    if pml4e & PTE_PRESENT == 0 {
        return false;
    }
    let pdpte = read_entry(pml4e & ADDRESS_MASK, indices[1]);
    if pdpte & PTE_PRESENT == 0 {
        return false;
    }
    let (entry, physical_base, page_size) = if pdpte & PTE_LARGE != 0 {
        (pdpte, pdpte & LARGE_1G_ADDRESS_MASK, GIGA_PAGE_SIZE)
    } else {
        let pde = read_entry(pdpte & ADDRESS_MASK, indices[2]);
        if pde & PTE_PRESENT == 0 {
            return false;
        }
        if pde & PTE_LARGE != 0 {
            (pde, pde & LARGE_2M_ADDRESS_MASK, 1 << 21)
        } else {
            let pte = read_entry(pde & ADDRESS_MASK, indices[3]);
            (pte, pte & ADDRESS_MASK, PAGE_SIZE)
        }
    };
    let large_page = page_size != PAGE_SIZE;
    let cache_mask = PTE_WRITE_THROUGH
        | PTE_CACHE_DISABLE
        | if large_page {
            PTE_PAT_LARGE
        } else {
            PTE_PAT_4K
        };
    let expected_cache_bits = match policy {
        CachePolicy::Uncached => PTE_WRITE_THROUGH | PTE_CACHE_DISABLE,
        CachePolicy::WriteBack => 0,
        CachePolicy::WriteCombining => {
            if large_page {
                PTE_PAT_LARGE
            } else {
                PTE_PAT_4K
            }
        }
    };
    let cache_matches = if policy == CachePolicy::Uncached && !PAT_ENABLED.load(Ordering::Relaxed) {
        entry & PTE_CACHE_DISABLE != 0
    } else {
        entry & cache_mask == expected_cache_bits
    };
    entry & PTE_PRESENT != 0
        && cache_matches
        && (!nx_enabled || entry & PTE_NO_EXECUTE != 0)
        && physical_base == physical_address & !(page_size - 1)
}

fn alias_is_unmapped(root: u64, virtual_address: u64) -> bool {
    let indices = page_table_indices(virtual_address);
    let pml4e = read_entry(root, indices[0]);
    if pml4e & PTE_PRESENT == 0 {
        return true;
    }
    let pdpte = read_entry(pml4e & ADDRESS_MASK, indices[1]);
    if pdpte & PTE_PRESENT == 0 {
        return true;
    }
    if pdpte & PTE_LARGE != 0 {
        return false;
    }
    let pde = read_entry(pdpte & ADDRESS_MASK, indices[2]);
    if pde & PTE_PRESENT == 0 {
        return true;
    }
    if pde & PTE_LARGE != 0 {
        return false;
    }
    read_entry(pde & ADDRESS_MASK, indices[3]) & PTE_PRESENT == 0
}

/// Adds a 4 KiB mapping to the active address space.
///
/// # Safety
/// The caller must own or reserve the physical frame and ensure no other CPU
/// relies on a stale translation for this virtual address. The VMM lock
/// serializes page-table/PMM metadata and masks local maskable interrupts;
/// `invlpg` invalidation is local to the calling CPU.
pub(crate) unsafe fn map_page(
    virtual_address: u64,
    physical_address: u64,
    flags: PageFlags,
) -> Result<(), PagingError> {
    ensure_runtime_mapping_supported(virtual_address)?;
    let _vmm = VMM_LOCK.lock();
    // SAFETY: The lock serializes all page-table and PMM operations in this VMM path.
    unsafe {
        map_page_locked(
            read_cr3() & ADDRESS_MASK,
            virtual_address,
            physical_address,
            flags,
        )
    }
}

unsafe fn map_page_locked(
    root: u64,
    virtual_address: u64,
    physical_address: u64,
    flags: PageFlags,
) -> Result<(), PagingError> {
    validate_addresses(virtual_address, physical_address)?;
    if guard_page_is_reserved(virtual_address) {
        return Err(PagingError::GuardPageReserved);
    }
    if flags.bits() & PTE_NO_EXECUTE != 0 && !NX_ENABLED.load(Ordering::Relaxed) {
        return Err(PagingError::NoNxSupport);
    }

    let indices = page_table_indices(virtual_address);
    let missing_tables = count_missing_tables(root, indices)?;
    let mut allocated = [0u64; 3];
    allocate_table_frames(
        missing_tables,
        &mut allocated,
        || {
            // SAFETY: The VMM lock serializes this nested PMM frame allocation.
            unsafe { super::allocate_frame() }
        },
        |frame| {
            // SAFETY: Failed allocation leaves these page-table frames unlinked.
            unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)
        },
    )?;
    for frame in &allocated[..missing_tables] {
        zero_frame(*frame);
    }

    let mut current_table = root;
    let mut next_allocated = 0usize;
    for level in 0..3 {
        let entry = read_entry(current_table, indices[level]);
        let child_table = if entry & PTE_PRESENT == 0 {
            let frame = allocated[next_allocated];
            next_allocated += 1;
            let parent_flags =
                PTE_PRESENT | PTE_WRITABLE | PTE_OWNED_TABLE | (flags.bits() & PTE_USER);
            write_entry(current_table, indices[level], frame | parent_flags);
            frame
        } else {
            let mut updated_entry = entry;
            if flags.bits() & PTE_WRITABLE != 0 {
                updated_entry |= PTE_WRITABLE;
            }
            if flags.bits() & PTE_USER != 0 {
                updated_entry |= PTE_USER;
            }
            if updated_entry != entry {
                write_entry(current_table, indices[level], updated_entry);
            }
            entry & ADDRESS_MASK
        };
        current_table = child_table;
    }

    if read_entry(current_table, indices[3]) & PTE_PRESENT != 0 {
        return Err(PagingError::AlreadyMapped);
    }
    write_entry(
        current_table,
        indices[3],
        (physical_address & ADDRESS_MASK) | PTE_PRESENT | flags.bits(),
    );
    invalidate_page(virtual_address);
    Ok(())
}

/// Creates a private PML4 with the supervisor-only higher-half mappings shared.
///
/// # Safety
/// PMM/VMM must be initialized. The returned root is exclusively owned by the
/// caller and must be released with `destroy_user_root` after it is inactive.
pub(crate) unsafe fn create_user_root() -> Result<u64, PagingError> {
    if crate::arch::logical_cpu_id() != Some(0) {
        return Err(PagingError::SmpMutationUnsupported);
    }
    let kernel_root = KERNEL_ROOT.load(Ordering::Acquire);
    if kernel_root == 0 {
        return Err(PagingError::KernelRootUnavailable);
    }

    let _vmm = VMM_LOCK.lock();
    // SAFETY: VMM -> PMM follows the global lock rank order.
    let root = unsafe { super::allocate_frame() }.ok_or(PagingError::OutOfMemory)?;
    zero_frame(root);
    for index in 256..ENTRY_COUNT {
        let entry = read_entry(kernel_root, index) & !PTE_USER;
        write_entry(root, index, entry);
    }
    Ok(root)
}

/// Adds a user page to a private, inactive-or-BSP-owned address space.
///
/// # Safety
/// `root` must be a live root returned by `create_user_root`; the caller owns
/// `physical_address` until this operation succeeds.
pub(crate) unsafe fn map_user_page(
    root: u64,
    virtual_address: u64,
    physical_address: u64,
    flags: PageFlags,
) -> Result<(), PagingError> {
    if !udin_udinsys::is_user_canonical(virtual_address) {
        return Err(PagingError::NonCanonicalAddress);
    }
    if flags.bits() & PTE_USER == 0 {
        return Err(PagingError::UserFlagRequired);
    }
    ensure_user_root_mutation_supported(root)?;
    let _vmm = VMM_LOCK.lock();
    // SAFETY: Caller owns the private user root and the VMM lock serializes its
    // page-table and nested PMM operations.
    unsafe { map_page_locked(root, virtual_address, physical_address, flags) }
}

/// Reserves an unmapped virtual page so future mappings cannot consume it.
///
/// # Safety
/// The caller must ensure the address is reserved for an unmapped guard and
/// not being concurrently used. The VMM lock serializes page-table and
/// registry metadata and masks local maskable interrupts.
pub(crate) unsafe fn reserve_guard_page(virtual_address: u64) -> Result<(), PagingError> {
    ensure_runtime_mapping_supported(virtual_address)?;
    let _vmm = VMM_LOCK.lock();
    // SAFETY: The lock serializes the page table and guard registry.
    unsafe { reserve_guard_page_locked(virtual_address) }
}

unsafe fn reserve_guard_page_locked(virtual_address: u64) -> Result<(), PagingError> {
    if !is_canonical(virtual_address) {
        return Err(PagingError::NonCanonicalAddress);
    }
    if virtual_address % PAGE_SIZE != 0 {
        return Err(PagingError::UnalignedAddress);
    }

    let root = read_cr3() & ADDRESS_MASK;
    match count_missing_tables(root, page_table_indices(virtual_address)) {
        Ok(_) => {}
        Err(PagingError::AlreadyMapped) => return Err(PagingError::GuardPageMapped),
        Err(error) => return Err(error),
    }

    // SAFETY: The VMM lock guarantees exclusive registry access, and the
    // page-table check above proved the address is unmapped.
    unsafe { &mut *core::ptr::addr_of_mut!(GUARD_PAGES) }
        .reserve(virtual_address)
        .map_err(PagingError::GuardPageRegistry)
}

/// Releases a guard-page reservation without mapping the page.
///
/// # Safety
/// The caller must own the guard reservation and ensure no user relies on it
/// concurrently. The VMM lock serializes registry metadata.
pub(crate) unsafe fn release_guard_page(virtual_address: u64) -> Result<(), PagingError> {
    ensure_runtime_mapping_supported(virtual_address)?;
    let _vmm = VMM_LOCK.lock();
    // SAFETY: The lock serializes the guard registry.
    unsafe { release_guard_page_locked(virtual_address) }
}

unsafe fn release_guard_page_locked(virtual_address: u64) -> Result<(), PagingError> {
    // SAFETY: The VMM lock guarantees exclusive access to the registry.
    unsafe { &mut *core::ptr::addr_of_mut!(GUARD_PAGES) }
        .release(virtual_address)
        .map_err(PagingError::GuardPageRegistry)
}

fn guard_page_is_reserved(virtual_address: u64) -> bool {
    // SAFETY: All accesses to this registry occur during VMM-locked operations.
    unsafe { &*core::ptr::addr_of!(GUARD_PAGES) }.contains(virtual_address)
}

/// Removes a 4 KiB mapping from the active address space.
///
/// # Safety
/// The caller must ensure no other CPU can access or retain a translation for
/// this address, and must keep the returned frame alive until all users are
/// done. The VMM lock serializes page-table/PMM metadata and masks local
/// maskable interrupts; TLB invalidation is local to the calling CPU.
pub(crate) unsafe fn unmap_page(virtual_address: u64) -> Result<PageMapping, PagingError> {
    ensure_runtime_mapping_supported(virtual_address)?;
    let _vmm = VMM_LOCK.lock();
    // SAFETY: The lock serializes all page-table and PMM operations in this VMM path.
    unsafe { unmap_page_locked(read_cr3() & ADDRESS_MASK, virtual_address) }
}

/// Removes a user mapping from a private address space.
///
/// # Safety
/// The caller must own `root` and ensure it is not active on another CPU.
pub(crate) unsafe fn unmap_user_page(
    root: u64,
    virtual_address: u64,
) -> Result<PageMapping, PagingError> {
    if !udin_udinsys::is_user_canonical(virtual_address) {
        return Err(PagingError::NonCanonicalAddress);
    }
    ensure_user_root_mutation_supported(root)?;
    let _vmm = VMM_LOCK.lock();
    // SAFETY: The caller owns the root and the VMM lock serializes its tables.
    unsafe { unmap_page_locked(root, virtual_address) }
}

unsafe fn unmap_page_locked(root: u64, virtual_address: u64) -> Result<PageMapping, PagingError> {
    if !is_canonical(virtual_address) {
        return Err(PagingError::NonCanonicalAddress);
    }
    if virtual_address % PAGE_SIZE != 0 {
        return Err(PagingError::UnalignedAddress);
    }

    let indices = page_table_indices(virtual_address);
    split_huge_pages(root, virtual_address, indices)?;
    let mut tables = [0u64; 4];
    tables[0] = root;

    for level in 0..3 {
        let entry = read_entry(tables[level], indices[level]);
        if entry & PTE_PRESENT == 0 {
            return Err(PagingError::NotMapped);
        }
        if level != 0 && entry & PTE_LARGE != 0 {
            return Err(PagingError::HugePageConflict);
        }
        tables[level + 1] = entry & ADDRESS_MASK;
    }

    let leaf = read_entry(tables[3], indices[3]);
    if leaf & PTE_PRESENT == 0 {
        return Err(PagingError::NotMapped);
    }
    write_entry(tables[3], indices[3], 0);
    invalidate_page(virtual_address);

    for level in (1..=3).rev() {
        if !table_is_empty(tables[level]) {
            break;
        }
        let parent_entry = read_entry(tables[level - 1], indices[level - 1]);
        if parent_entry & PTE_OWNED_TABLE == 0 {
            break;
        }
        write_entry(tables[level - 1], indices[level - 1], 0);
        // SAFETY: Empty child tables were allocated by this VMM from the PMM;
        // they have been detached from the active page-table tree.
        unsafe { super::free_frame(tables[level]) }.map_err(|_| PagingError::AllocatorFailure)?;
    }

    let flag_mask = PTE_WRITABLE | PTE_USER | PTE_NO_EXECUTE;
    Ok(PageMapping {
        physical_address: leaf & ADDRESS_MASK,
        flags: PageFlags(leaf & flag_mask),
    })
}

/// Releases an inactive user root after all user pages have been unmapped.
///
/// # Safety
/// `root` must be exclusively owned, inactive on every CPU, and have no
/// remaining lower-half mappings.
pub(crate) unsafe fn destroy_user_root(root: u64) -> Result<(), PagingError> {
    if root == 0 || root & (PAGE_SIZE - 1) != 0 {
        return Err(PagingError::UnalignedAddress);
    }
    if root == KERNEL_ROOT.load(Ordering::Acquire) || root == read_cr3() & ADDRESS_MASK {
        return Err(PagingError::AddressSpaceActive);
    }
    ensure_user_root_mutation_supported(root)?;
    let _vmm = VMM_LOCK.lock();
    if (0..256).any(|index| read_entry(root, index) & PTE_PRESENT != 0) {
        return Err(PagingError::UserMappingsRemain);
    }
    // SAFETY: The caller owns this inactive PML4 and all user mappings have
    // already been detached; VMM -> PMM follows the lock rank order.
    unsafe { super::free_frame(root) }.map_err(|_| PagingError::AllocatorFailure)
}

/// Loads a validated address-space root on the current CPU.
///
/// # Safety
/// `root` must be a live, page-aligned PML4 with a valid higher-half kernel map.
pub(crate) unsafe fn activate_root(root: u64) -> Result<(), PagingError> {
    if root == 0 || root & (PAGE_SIZE - 1) != 0 || root & !ADDRESS_MASK != 0 {
        return Err(PagingError::UnalignedAddress);
    }
    // SAFETY: The caller retains the root for every thread running in it.
    reload_cr3(root);
    Ok(())
}

/// Copies a bounded user range from mapped pages into kernel RAM.
///
/// # Safety
/// `destination` must be valid for `length` writable bytes.
pub(crate) unsafe fn copy_from_user(
    root: u64,
    source: u64,
    destination: *mut u8,
    length: usize,
) -> Result<(), PagingError> {
    udin_udinsys::validate_user_range(source, length as u64)
        .map_err(|_| PagingError::NonCanonicalAddress)?;
    let _vmm = VMM_LOCK.lock();
    let mut copied = 0usize;
    while copied < length {
        let address = source + copied as u64;
        let indices = page_table_indices(address);
        let mut table = root;
        for index in &indices[..3] {
            let entry = read_entry(table, *index);
            if !udin_udinsys::user_page_flags_allow(entry, false) {
                return Err(PagingError::NotMapped);
            }
            table = entry & ADDRESS_MASK;
        }
        let leaf = read_entry(table, indices[3]);
        if !udin_udinsys::user_page_flags_allow(leaf, false) {
            return Err(PagingError::NotMapped);
        }
        let page_offset = (address & (PAGE_SIZE - 1)) as usize;
        let chunk = (PAGE_SIZE as usize - page_offset).min(length - copied);
        let source_pointer =
            (physical_access_address(leaf & ADDRESS_MASK) + page_offset as u64) as *const u8;
        // SAFETY: The user PTE resolves to a present PMM frame and both ranges
        // are bounded by the current page and destination length.
        unsafe {
            core::ptr::copy_nonoverlapping(source_pointer, destination.add(copied), chunk);
        }
        copied += chunk;
    }
    Ok(())
}

/// Copies bounded kernel bytes into a mapped writable user range.
///
/// # Safety
/// `source` must be valid for `length` readable bytes.
#[allow(dead_code)]
pub(crate) unsafe fn copy_to_user(
    root: u64,
    source: *const u8,
    destination: u64,
    length: usize,
) -> Result<(), PagingError> {
    validate_user_write(root, destination, length as u64)?;
    let _vmm = VMM_LOCK.lock();
    let mut copied = 0usize;
    while copied < length {
        let address = destination + copied as u64;
        let indices = page_table_indices(address);
        let mut table = root;
        for index in &indices[..3] {
            let entry = read_entry(table, *index);
            if !udin_udinsys::user_page_flags_allow(entry, true) {
                return Err(PagingError::NotMapped);
            }
            table = entry & ADDRESS_MASK;
        }
        let leaf = read_entry(table, indices[3]);
        if !udin_udinsys::user_page_flags_allow(leaf, true) {
            return Err(PagingError::NotMapped);
        }
        let page_offset = (address & (PAGE_SIZE - 1)) as usize;
        let chunk = (PAGE_SIZE as usize - page_offset).min(length - copied);
        let destination_pointer =
            (physical_access_address(leaf & ADDRESS_MASK) + page_offset as u64) as *mut u8;
        // SAFETY: The user PTE resolves to a writable PMM frame and both ranges
        // are bounded by the current page and source length.
        unsafe {
            core::ptr::copy_nonoverlapping(source.add(copied), destination_pointer, chunk);
        }
        copied += chunk;
    }
    Ok(())
}

pub(crate) fn validate_user_read(root: u64, source: u64, length: u64) -> Result<(), PagingError> {
    validate_user_range(root, source, length, false)
}

pub(crate) fn validate_user_write(
    root: u64,
    destination: u64,
    length: u64,
) -> Result<(), PagingError> {
    validate_user_range(root, destination, length, true)
}

fn validate_user_range(
    root: u64,
    address: u64,
    length: u64,
    writable: bool,
) -> Result<(), PagingError> {
    udin_udinsys::validate_user_range(address, length)
        .map_err(|_| PagingError::NonCanonicalAddress)?;
    let _vmm = VMM_LOCK.lock();
    let mut checked = 0u64;
    while checked < length {
        let page_address = address + checked;
        let indices = page_table_indices(page_address);
        let mut table = root;
        for index in &indices[..3] {
            let entry = read_entry(table, *index);
            if !udin_udinsys::user_page_flags_allow(entry, writable) {
                return Err(PagingError::NotMapped);
            }
            table = entry & ADDRESS_MASK;
        }
        let leaf = read_entry(table, indices[3]);
        if !udin_udinsys::user_page_flags_allow(leaf, writable) {
            return Err(PagingError::NotMapped);
        }
        checked += (PAGE_SIZE - (page_address & (PAGE_SIZE - 1))).min(length - checked);
    }
    Ok(())
}

fn ensure_user_root_mutation_supported(root: u64) -> Result<(), PagingError> {
    if root == 0
        || root == KERNEL_ROOT.load(Ordering::Acquire)
        || crate::arch::logical_cpu_id() != Some(0)
    {
        return Err(PagingError::SmpMutationUnsupported);
    }
    Ok(())
}

/// Changes permissions on one 4 KiB mapping, splitting a huge mapping if needed.
///
/// # Safety
/// The VMM lock serializes page-table metadata and masks local maskable
/// interrupts. The caller must ensure other CPUs do not depend on stale
/// permissions because TLB invalidation is local.
unsafe fn protect_page(virtual_address: u64, flags: PageFlags) -> Result<PageMapping, PagingError> {
    if crate::arch::multiprocessor_online() {
        return Err(PagingError::SmpMutationUnsupported);
    }
    let _vmm = VMM_LOCK.lock();
    // SAFETY: The lock serializes page-table and PMM operations in this VMM path.
    unsafe { protect_page_locked(virtual_address, flags) }
}

fn ensure_runtime_mapping_supported(virtual_address: u64) -> Result<(), PagingError> {
    let stack_arena_end = KERNEL_STACK_ARENA_BASE + KERNEL_STACK_ARENA_SIZE;
    if crate::arch::multiprocessor_online() {
        if !(KERNEL_STACK_ARENA_BASE..stack_arena_end).contains(&virtual_address)
            || !crate::sync::kernel_stack_lock_held()
        {
            return Err(PagingError::SmpMutationUnsupported);
        }
    }
    Ok(())
}

unsafe fn protect_page_locked(
    virtual_address: u64,
    flags: PageFlags,
) -> Result<PageMapping, PagingError> {
    if !is_canonical(virtual_address) {
        return Err(PagingError::NonCanonicalAddress);
    }
    if virtual_address % PAGE_SIZE != 0 {
        return Err(PagingError::UnalignedAddress);
    }
    if flags.bits() & PTE_NO_EXECUTE != 0 && !NX_ENABLED.load(Ordering::Relaxed) {
        return Err(PagingError::NoNxSupport);
    }

    let root = read_cr3() & ADDRESS_MASK;
    let indices = page_table_indices(virtual_address);
    split_huge_pages(root, virtual_address, indices)?;

    let mut table = root;
    for level in 0..3 {
        let entry = read_entry(table, indices[level]);
        if entry & PTE_PRESENT == 0 {
            return Err(PagingError::NotMapped);
        }
        if level != 0 && entry & PTE_LARGE != 0 {
            return Err(PagingError::HugePageConflict);
        }
        if flags.bits() & PTE_WRITABLE != 0 && entry & PTE_WRITABLE == 0 {
            write_entry(table, indices[level], entry | PTE_WRITABLE);
        }
        table = entry & ADDRESS_MASK;
    }

    let entry = read_entry(table, indices[3]);
    if entry & PTE_PRESENT == 0 {
        return Err(PagingError::NotMapped);
    }
    let flags_mask = PTE_WRITABLE | PTE_NO_EXECUTE;
    write_entry(table, indices[3], (entry & !flags_mask) | flags.bits());
    invalidate_page(virtual_address);
    Ok(PageMapping {
        physical_address: entry & ADDRESS_MASK,
        flags: PageFlags(entry & flags_mask),
    })
}

fn verify_map_unmap(nx_enabled: bool) -> Result<(), PagingError> {
    // SAFETY: Initialization runs single-core with interrupts disabled, and the
    // returned frame remains reserved until after its test mapping is removed.
    let frame = unsafe { super::allocate_frame() }.ok_or(PagingError::OutOfMemory)?;
    let mut flags = PageFlags::WRITABLE;
    if nx_enabled {
        flags = flags.union(PageFlags::NO_EXECUTE);
    }

    // SAFETY: The frame is PMM-allocated, VMM access is serialized, and the test
    // address is a canonical, currently-unmapped page.
    if let Err(error) = unsafe { map_page(VMM_TEST_ADDRESS, frame, flags) } {
        // SAFETY: Mapping failed before the frame was made reachable by the test VA.
        unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;
        return Err(error);
    }

    let test_value = 0x5544_494e_4d45_4d31u64;
    // SAFETY: map_page installed a writable mapping for this allocated frame.
    unsafe {
        core::ptr::write_volatile(VMM_TEST_ADDRESS as *mut u64, test_value);
    }
    // SAFETY: The mapping remains present and readable.
    let read_back = unsafe { core::ptr::read_volatile(VMM_TEST_ADDRESS as *const u64) };

    let read_only_address = VMM_TEST_ADDRESS + PAGE_SIZE;
    let read_only_flags = if nx_enabled {
        PageFlags::READ_ONLY.union(PageFlags::NO_EXECUTE)
    } else {
        PageFlags::READ_ONLY
    };
    // SAFETY: The same allocated frame may be read through a second,
    // supervisor-only virtual address with write permission removed.
    if let Err(error) = unsafe { map_page(read_only_address, frame, read_only_flags) } {
        // SAFETY: The first mapping is still present and this call is serialized.
        unsafe { unmap_page(VMM_TEST_ADDRESS) }?;
        // SAFETY: The frame is no longer mapped if the cleanup succeeded.
        unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;
        return Err(error);
    }

    // SAFETY: The second mapping is present and readable.
    let read_only_value = unsafe { core::ptr::read_volatile(read_only_address as *const u64) };
    // SAFETY: Both unmaps run serialized, and the frame is released only after
    // its mappings have been removed.
    let read_only_mapping = unsafe { unmap_page(read_only_address) }?;
    // SAFETY: The writable test mapping is still present and access is serialized.
    let mapping = unsafe { unmap_page(VMM_TEST_ADDRESS) }?;
    // SAFETY: The mapping has been detached, and its physical frame is no longer
    // reachable through the test virtual address.
    unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;

    if read_back != test_value
        || read_only_value != test_value
        || mapping.physical_address != frame
        || mapping.flags != flags
        || read_only_mapping.physical_address != frame
        || read_only_mapping.flags != read_only_flags
    {
        return Err(PagingError::VerificationFailed);
    }
    Ok(())
}

fn verify_mapping_collision(nx_enabled: bool) -> Result<(), PagingError> {
    let before = unsafe { super::available_pages() };
    // SAFETY: Initialization is single-core and interrupts remain disabled.
    let frame = unsafe { super::allocate_frame() }.ok_or(PagingError::OutOfMemory)?;
    // SAFETY: Initialization is single-core and interrupts remain disabled.
    let collision_frame = match unsafe { super::allocate_frame() } {
        Some(frame) => frame,
        None => {
            // SAFETY: The first frame has not been mapped.
            unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;
            return Err(PagingError::OutOfMemory);
        }
    };

    let mut flags = PageFlags::WRITABLE;
    if nx_enabled {
        flags = flags.union(PageFlags::NO_EXECUTE);
    }
    let address = VMM_TEST_ADDRESS + 2 * PAGE_SIZE;
    if let Err(error) = unsafe { map_page(address, frame, flags) } {
        // SAFETY: No mapping was installed on the error path.
        unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;
        // SAFETY: No mapping was installed on the error path.
        unsafe { super::free_frame(collision_frame) }.map_err(|_| PagingError::AllocatorFailure)?;
        return Err(error);
    }

    let value = 0x434f_4c4c_4953_494f;
    // SAFETY: The newly installed mapping points to an exclusively-owned frame.
    unsafe { core::ptr::write_volatile(address as *mut u64, value) };
    let collision = unsafe { map_page(address, collision_frame, PageFlags::READ_ONLY) };
    // SAFETY: The original mapping remains present after the rejected collision.
    let observed = unsafe { core::ptr::read_volatile(address as *const u64) };
    // SAFETY: The temporary mapping is removed before either frame is released.
    let mapping = match unsafe { unmap_page(address) } {
        Ok(mapping) => mapping,
        Err(error) => {
            // SAFETY: The second frame was never installed if the expected
            // collision was rejected.
            unsafe { super::free_frame(collision_frame) }
                .map_err(|_| PagingError::AllocatorFailure)?;
            return Err(error);
        }
    };
    if mapping.physical_address != frame && mapping.physical_address != collision_frame {
        return Err(PagingError::VerificationFailed);
    }
    // SAFETY: The first frame is no longer reachable through the test address.
    unsafe { super::free_frame(mapping.physical_address) }
        .map_err(|_| PagingError::AllocatorFailure)?;
    if mapping.physical_address != collision_frame {
        // SAFETY: The second frame was never mapped.
        unsafe { super::free_frame(collision_frame) }.map_err(|_| PagingError::AllocatorFailure)?;
    }

    let after = unsafe { super::available_pages() };
    if collision != Err(PagingError::AlreadyMapped)
        || observed != value
        || mapping.physical_address != frame
        || mapping.flags != flags
        || before != after
    {
        return Err(PagingError::VerificationFailed);
    }
    Ok(())
}

fn verify_guard_page() -> Result<(), PagingError> {
    let address = VMM_TEST_ADDRESS + 3 * PAGE_SIZE;
    let before = unsafe { super::available_pages() };
    // SAFETY: Initialization is single-core and interrupts remain disabled.
    let mapped_frame = unsafe { super::allocate_frame() }.ok_or(PagingError::OutOfMemory)?;
    let mut flags = PageFlags::WRITABLE;
    if NX_ENABLED.load(Ordering::Relaxed) {
        flags = flags.union(PageFlags::NO_EXECUTE);
    }
    if let Err(error) = unsafe { map_page(address, mapped_frame, flags) } {
        // SAFETY: A failed mapping leaves the test frame unreachable.
        unsafe { super::free_frame(mapped_frame) }.map_err(|_| PagingError::AllocatorFailure)?;
        return Err(error);
    }
    // SAFETY: The test address is mapped and VMM access is serialized.
    let mapped_reservation = unsafe { reserve_guard_page(address) };
    // SAFETY: The test mapping is detached before releasing its frame.
    let mapping = unsafe { unmap_page(address) }?;
    if mapped_reservation.is_ok() {
        // SAFETY: Clean up an unexpectedly accepted reservation before returning.
        unsafe { release_guard_page(address) }?;
    }
    // SAFETY: The temporary test mapping has been detached.
    unsafe { super::free_frame(mapping.physical_address) }
        .map_err(|_| PagingError::AllocatorFailure)?;
    let after_mapped_probe = unsafe { super::available_pages() };
    if mapped_reservation != Err(PagingError::GuardPageMapped)
        || mapping.physical_address != mapped_frame
        || before != after_mapped_probe
    {
        return Err(PagingError::VerificationFailed);
    }

    // SAFETY: Initialization is single-core with interrupts disabled.
    unsafe { reserve_guard_page(address) }?;

    let before = unsafe { super::available_pages() };
    // SAFETY: Initialization is single-core and interrupts remain disabled.
    let frame = match unsafe { super::allocate_frame() } {
        Some(frame) => frame,
        None => {
            // SAFETY: Initialization retains exclusive access to the registry.
            unsafe { release_guard_page(address) }?;
            return Err(PagingError::OutOfMemory);
        }
    };
    let after_allocate = unsafe { super::available_pages() };

    let map_result = unsafe { map_page(address, frame, flags) };
    let after_map = unsafe { super::available_pages() };
    let fault_verified = crate::arch::verify_not_present_write_fault(address);

    let mapping = if map_result.is_ok() {
        // SAFETY: The guard test owns this temporary mapping and serializes VMM access.
        Some(unsafe { unmap_page(address) }?)
    } else {
        None
    };
    if let Some(mapping) = mapping {
        // SAFETY: The temporary mapping has been detached before releasing its frame.
        unsafe { super::free_frame(mapping.physical_address) }
            .map_err(|_| PagingError::AllocatorFailure)?;
        if mapping.physical_address != frame {
            // SAFETY: The supplied frame was not used by the unexpected mapping.
            unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;
        }
    } else {
        // SAFETY: A rejected map leaves the allocated test frame unreachable.
        unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;
    }
    // SAFETY: The temporary mapping, if any, has been removed.
    unsafe { release_guard_page(address) }?;
    let after_cleanup = unsafe { super::available_pages() };

    if map_result != Err(PagingError::GuardPageReserved)
        || after_map != after_allocate
        || after_cleanup != before
        || !fault_verified
    {
        return Err(PagingError::VerificationFailed);
    }
    Ok(())
}

fn initialize_hhdm(nx_enabled: bool) -> Result<(), PagingError> {
    let root = read_cr3() & ADDRESS_MASK;
    let indices = page_table_indices(HHDM_BASE);
    if read_entry(root, indices[0]) & PTE_PRESENT != 0 {
        return Err(PagingError::HhdmConflict);
    }
    // SAFETY: Initialization runs single-core with interrupts disabled.
    let pdpt_frame = unsafe { super::allocate_frame() }.ok_or(PagingError::OutOfMemory)?;
    zero_frame(pdpt_frame);

    let mut entry_flags = PTE_PRESENT | PTE_WRITABLE | PTE_LARGE;
    if nx_enabled {
        entry_flags |= PTE_NO_EXECUTE;
    }
    for index in 0..ENTRY_COUNT {
        let physical_base = index as u64 * GIGA_PAGE_SIZE;
        write_entry(pdpt_frame, index, physical_base | entry_flags);
    }

    write_entry(
        root,
        indices[0],
        pdpt_frame | PTE_PRESENT | PTE_WRITABLE | PTE_OWNED_TABLE,
    );
    reload_cr3(root);
    HHDM_ACTIVE.store(true, Ordering::Release);
    Ok(())
}

/// Maps a reserved device BAR above the direct-map physical limit into a
/// dedicated kernel MMIO arena.
///
/// # Safety
/// The caller must own the reserved range and invoke this before APs start,
/// with interrupts disabled and no competing page-table mutation.
pub(crate) unsafe fn map_mmio_alias(physical_start: u64, length: u64) -> Result<u64, PagingError> {
    if crate::arch::multiprocessor_online()
        || length == 0
        || physical_start % PAGE_SIZE != 0
        || length % PAGE_SIZE != 0
    {
        return Err(PagingError::InvalidMmioRange);
    }
    let physical_end = physical_start
        .checked_add(length)
        .ok_or(PagingError::InvalidMmioRange)?;
    if physical_end > (1 << 52) {
        return Err(PagingError::InvalidMmioRange);
    }
    let offset = MMIO_ARENA_NEXT
        .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
            current
                .checked_add(length)
                .filter(|end| *end <= MMIO_ARENA_SIZE)
        })
        .map_err(|_| PagingError::OutOfMemory)?;
    let virtual_start = MMIO_ARENA_BASE
        .checked_add(offset)
        .ok_or(PagingError::InvalidMmioRange)?;
    let mut mapped_pages = 0;
    let flags = PageFlags::WRITABLE
        .union(PageFlags(PTE_WRITE_THROUGH | PTE_CACHE_DISABLE))
        .union(if NX_ENABLED.load(Ordering::Acquire) {
            PageFlags::NO_EXECUTE
        } else {
            PageFlags::READ_ONLY
        });
    while mapped_pages < length {
        let virtual_address = virtual_start
            .checked_add(mapped_pages)
            .ok_or(PagingError::InvalidMmioRange)?;
        let physical_address = physical_start
            .checked_add(mapped_pages)
            .ok_or(PagingError::InvalidMmioRange)?;
        // SAFETY: This pre-AP mapping uses an exclusive arena slot for a
        // firmware-assigned PCI MMIO range.
        if let Err(error) = unsafe { map_page(virtual_address, physical_address, flags) } {
            let mut rollback = 0;
            let mut rollback_failed = false;
            while rollback < mapped_pages {
                // SAFETY: These mappings were created above and no device has
                // received the virtual address yet.
                if unsafe { unmap_page(virtual_start + rollback) }.is_err() {
                    rollback_failed = true;
                }
                rollback += PAGE_SIZE;
            }
            if rollback_failed {
                return Err(PagingError::RollbackFailed);
            }
            if MMIO_ARENA_NEXT
                .compare_exchange(offset + length, offset, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return Err(PagingError::RollbackFailed);
            }
            return Err(error);
        }
        mapped_pages += PAGE_SIZE;
    }
    Ok(virtual_start)
}

fn verify_hhdm() -> Result<(), PagingError> {
    // SAFETY: Initialization runs single-core with interrupts disabled, and the
    // test retains exclusive ownership of this allocated frame.
    let frame = unsafe { super::allocate_frame() }.ok_or(PagingError::OutOfMemory)?;
    let Some(address) = physical_to_virtual(frame) else {
        // SAFETY: The frame is still allocated and was never exposed.
        unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;
        return Err(PagingError::PhysicalAddressOutOfRange);
    };

    let test_value = 0x4848_444d_5445_5354u64;
    let original_flags = if NX_ENABLED.load(Ordering::Relaxed) {
        PageFlags::WRITABLE.union(PageFlags::NO_EXECUTE)
    } else {
        PageFlags::WRITABLE
    };
    // SAFETY: The HHDM maps this PMM frame writable.
    unsafe { core::ptr::write_volatile(address as *mut u64, test_value) };
    // SAFETY: The same HHDM mapping remains present and readable.
    let read_back = unsafe { core::ptr::read_volatile(address as *const u64) };

    let read_only_flags = if NX_ENABLED.load(Ordering::Relaxed) {
        PageFlags::READ_ONLY.union(PageFlags::NO_EXECUTE)
    } else {
        PageFlags::READ_ONLY
    };
    let write_probe_address = address + 8;
    let execute_probe_address = address + 16;
    // SAFETY: The HHDM test frame is writable and exclusively owned here.
    unsafe {
        core::ptr::write_volatile(execute_probe_address as *mut u8, 0xc3);
    }
    // SAFETY: The HHDM address is mapped, and initialization is single-core.
    let original_mapping = match unsafe { protect_page(address, read_only_flags) } {
        Ok(mapping) => mapping,
        Err(error) => {
            // SAFETY: A failed permission change preserves the original mapping.
            unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;
            return Err(error);
        }
    };
    // SAFETY: The HHDM mapping remains present and readable.
    let protected_read = unsafe { core::ptr::read_volatile(address as *const u64) };
    let write_fault_verified = crate::arch::verify_write_protection_fault(write_probe_address);
    let nx_fault_verified = if NX_ENABLED.load(Ordering::Relaxed) {
        crate::arch::verify_nx_fault(execute_probe_address)
    } else {
        true
    };
    // SAFETY: Restore the original permissions before returning the frame.
    let protected_mapping = unsafe { protect_page(address, original_mapping.flags) }?;
    // SAFETY: The mapping has been restored to writable before the final test write.
    unsafe { core::ptr::write_volatile(address as *mut u64, test_value) };
    // SAFETY: The restored HHDM mapping remains readable.
    let restored_read = unsafe { core::ptr::read_volatile(address as *const u64) };
    // SAFETY: The frame is no longer used by the smoke test.
    unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;

    if read_back != test_value
        || protected_read != test_value
        || restored_read != test_value
        || original_mapping.physical_address != frame
        || original_mapping.flags != original_flags
        || protected_mapping.physical_address != frame
        || protected_mapping.flags != read_only_flags
        || !write_fault_verified
        || !nx_fault_verified
    {
        return Err(PagingError::VerificationFailed);
    }
    Ok(())
}

fn verify_unusable_memory_unmap() -> Result<(), PagingError> {
    // SAFETY: Initialization runs single-core with interrupts disabled.
    let frame = unsafe { super::allocate_frame() }.ok_or(PagingError::OutOfMemory)?;
    let Some(hhdm_address) = physical_to_virtual(frame) else {
        // SAFETY: The allocated frame has not been exposed.
        unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;
        return Err(PagingError::PhysicalAddressOutOfRange);
    };
    let test_value = 0x554e_5553_4142_4c45u64;
    // SAFETY: The HHDM alias is writable and the frame is exclusively owned.
    unsafe { core::ptr::write_volatile(hhdm_address as *mut u64, test_value) };
    // SAFETY: The physical frame is exclusively owned by this probe.
    unsafe { unmap_physical_range(frame, PAGE_SIZE) }?;

    let root = read_cr3() & ADDRESS_MASK;
    let identity_fault = crate::arch::verify_not_present_write_fault(frame);
    let hhdm_fault = crate::arch::verify_not_present_write_fault(hhdm_address);
    if !alias_is_unmapped(root, frame)
        || !alias_is_unmapped(root, hhdm_address)
        || !identity_fault
        || !hhdm_fault
    {
        return Err(PagingError::VerificationFailed);
    }

    let mut flags = PageFlags::WRITABLE;
    if NX_ENABLED.load(Ordering::Relaxed) {
        flags = flags.union(PageFlags::NO_EXECUTE);
    }
    // SAFETY: The frame remains exclusively owned, and both aliases were
    // verified absent immediately before restoring their writable mappings.
    unsafe { map_page(frame, frame, flags) }?;
    // SAFETY: Restore the HHDM alias to the same exclusively-owned frame.
    unsafe { map_page(hhdm_address, frame, flags) }?;
    // SAFETY: The restored HHDM alias is writable and still points at the frame.
    let read_back = unsafe { core::ptr::read_volatile(hhdm_address as *const u64) };
    // SAFETY: The frame is no longer used by the alias-removal probe.
    unsafe { super::free_frame(frame) }.map_err(|_| PagingError::AllocatorFailure)?;
    if read_back != test_value {
        return Err(PagingError::VerificationFailed);
    }

    crate::serial::write_raw("VMM unusable-range alias removal/restoration: verified\n");
    Ok(())
}

fn split_huge_pages(
    root: u64,
    virtual_address: u64,
    indices: [usize; 4],
) -> Result<(), PagingError> {
    let mut table = root;
    for level in 0..3 {
        let entry = read_entry(table, indices[level]);
        if entry & PTE_PRESENT == 0 {
            return Ok(());
        }
        if entry & PTE_LARGE != 0 {
            if level == 0 {
                return Err(PagingError::HugePageConflict);
            }
            split_large_page(table, indices[level], entry, level, root, virtual_address)?;
        }
        table = read_entry(table, indices[level]) & ADDRESS_MASK;
    }
    Ok(())
}

fn split_large_page(
    parent_table: u64,
    index: usize,
    entry: u64,
    level: usize,
    root: u64,
    virtual_address: u64,
) -> Result<(), PagingError> {
    if level != 1 && level != 2 {
        return Err(PagingError::HugePageConflict);
    }

    // SAFETY: Page-table operations are serialized during boot.
    let child_frame = unsafe { super::allocate_frame() }.ok_or(PagingError::OutOfMemory)?;
    zero_frame(child_frame);

    match level {
        1 => {
            let physical_base = entry & LARGE_1G_ADDRESS_MASK;
            let child_flags = entry & !LARGE_1G_ADDRESS_MASK;
            let two_megabytes = 1 << 21;
            for child_index in 0..ENTRY_COUNT {
                write_entry(
                    child_frame,
                    child_index,
                    physical_base + child_index as u64 * two_megabytes | child_flags,
                );
            }
        }
        2 => {
            let physical_base = entry & LARGE_2M_ADDRESS_MASK;
            let mut child_flags = entry & !ADDRESS_MASK & !PTE_LARGE;
            if entry & PTE_PAT_LARGE != 0 {
                child_flags |= PTE_PAT_4K;
            }
            for child_index in 0..ENTRY_COUNT {
                write_entry(
                    child_frame,
                    child_index,
                    physical_base + child_index as u64 * PAGE_SIZE | child_flags,
                );
            }
        }
        _ => unreachable!(),
    }

    let parent_flags = PTE_PRESENT | PTE_WRITABLE | PTE_OWNED_TABLE | (entry & PTE_USER);
    write_entry(parent_table, index, child_frame | parent_flags);
    invalidate_page(virtual_address);
    reload_cr3(root);
    Ok(())
}

fn count_missing_tables(root: u64, indices: [usize; 4]) -> Result<usize, PagingError> {
    let mut current_table = root;
    for level in 0..3 {
        let entry = read_entry(current_table, indices[level]);
        if entry & PTE_PRESENT == 0 {
            return Ok(3 - level);
        }
        if level != 0 && entry & PTE_LARGE != 0 {
            return Err(PagingError::AlreadyMapped);
        }
        current_table = entry & ADDRESS_MASK;
    }
    if read_entry(current_table, indices[3]) & PTE_PRESENT != 0 {
        return Err(PagingError::AlreadyMapped);
    }
    Ok(0)
}

fn allocate_table_frames(
    count: usize,
    allocated: &mut [u64; 3],
    mut allocate: impl FnMut() -> Option<u64>,
    mut free: impl FnMut(u64) -> Result<(), PagingError>,
) -> Result<(), PagingError> {
    for index in 0..count {
        let Some(frame) = allocate() else {
            for frame in allocated[..index].iter().copied() {
                free(frame)?;
            }
            allocated[..index].fill(0);
            return Err(PagingError::OutOfMemory);
        };
        allocated[index] = frame;
    }
    Ok(())
}

fn verify_table_allocation_rollback() -> Result<(), PagingError> {
    let results = [Some(0x1000), Some(0x2000), None];
    let mut result_index = 0usize;
    let mut freed = [0u64; 3];
    let mut freed_count = 0usize;
    let mut allocated = [0u64; 3];
    let result = allocate_table_frames(
        3,
        &mut allocated,
        || {
            let result = results[result_index];
            result_index += 1;
            result
        },
        |frame| {
            freed[freed_count] = frame;
            freed_count += 1;
            Ok(())
        },
    );

    if result != Err(PagingError::OutOfMemory)
        || freed_count != 2
        || freed[..freed_count] != [0x1000, 0x2000]
        || allocated != [0; 3]
    {
        return Err(PagingError::VerificationFailed);
    }
    Ok(())
}

fn validate_addresses(virtual_address: u64, physical_address: u64) -> Result<(), PagingError> {
    if !is_canonical(virtual_address) {
        return Err(PagingError::NonCanonicalAddress);
    }
    if virtual_address % PAGE_SIZE != 0 || physical_address % PAGE_SIZE != 0 {
        return Err(PagingError::UnalignedAddress);
    }
    if physical_address & !ADDRESS_MASK != 0 {
        return Err(PagingError::PhysicalAddressOutOfRange);
    }
    Ok(())
}

const fn is_canonical(address: u64) -> bool {
    let upper = address >> 48;
    if address & (1 << 47) == 0 {
        upper == 0
    } else {
        upper == 0xffff
    }
}

const fn page_table_indices(address: u64) -> [usize; 4] {
    [
        ((address >> 39) & 0x1ff) as usize,
        ((address >> 30) & 0x1ff) as usize,
        ((address >> 21) & 0x1ff) as usize,
        ((address >> 12) & 0x1ff) as usize,
    ]
}

fn read_cr3() -> u64 {
    let value: u64;
    // SAFETY: Reading CR3 is valid at this kernel privilege level.
    unsafe {
        core::arch::asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

fn reload_cr3(root: u64) {
    // SAFETY: root is the active, page-aligned PML4.
    unsafe {
        core::arch::asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags));
    }
}

fn flush_all_translations(root: u64, cr4: u64) {
    if cr4 & CR4_PAGE_GLOBAL != 0 {
        write_cr4(cr4 & !CR4_PAGE_GLOBAL);
        reload_cr3(root);
        write_cr4(cr4);
    } else {
        reload_cr3(root);
    }
}

fn read_cr4() -> u64 {
    let value: u64;
    // SAFETY: Reading CR4 is valid at this kernel privilege level.
    unsafe {
        core::arch::asm!("mov {}, cr4", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

fn write_cr4(value: u64) {
    // SAFETY: The value is read from CR4 and only the PGE bit is temporarily changed.
    unsafe {
        core::arch::asm!("mov cr4, {}", in(reg) value, options(nomem, nostack, preserves_flags));
    }
}

fn enable_write_protect() {
    let mut cr0: u64;
    // SAFETY: Reading CR0 is valid at this kernel privilege level.
    unsafe {
        core::arch::asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack, preserves_flags));
    }
    cr0 |= CR0_WRITE_PROTECT;
    // SAFETY: Setting CR0.WP enforces supervisor write permissions on page mappings.
    unsafe {
        core::arch::asm!("mov cr0, {}", in(reg) cr0, options(nomem, nostack, preserves_flags));
    }
}

fn enable_nx() -> bool {
    let max_extended_leaf = core::arch::x86_64::__cpuid(0x8000_0000).eax;
    if max_extended_leaf < 0x8000_0001 {
        return false;
    }
    let features = core::arch::x86_64::__cpuid(0x8000_0001);
    if features.edx & (1 << 20) == 0 {
        return false;
    }

    let mut low: u32;
    let mut high: u32;
    // SAFETY: EFER is a valid MSR on x86-64; NX support was verified via CPUID.
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") EFER_MSR,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags),
        );
    }
    let efer = (u64::from(high) << 32) | u64::from(low) | EFER_NXE;
    low = efer as u32;
    high = (efer >> 32) as u32;
    // SAFETY: EFER.NXE is enabled only on a CPU that reports NX support.
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") EFER_MSR,
            in("eax") low,
            in("edx") high,
            options(nomem, nostack, preserves_flags),
        );
    }
    NX_ENABLED.store(true, Ordering::Relaxed);
    true
}

fn read_entry(table: u64, index: usize) -> u64 {
    debug_assert!(index < ENTRY_COUNT);
    // SAFETY: Table frames are boot-owned or PMM-managed and reachable through
    // the identity map before HHDM setup and through the HHDM afterward.
    unsafe { core::ptr::read_volatile((physical_access_address(table) as *const u64).add(index)) }
}

fn write_entry(table: u64, index: usize, value: u64) {
    debug_assert!(index < ENTRY_COUNT);
    // SAFETY: Table frames are boot-owned or PMM-managed and reachable through
    // the identity map before HHDM setup and through the HHDM afterward.
    unsafe {
        core::ptr::write_volatile(
            (physical_access_address(table) as *mut u64).add(index),
            value,
        )
    };
}

fn zero_frame(frame: u64) {
    // SAFETY: The PMM returned an allocated 4 KiB frame reachable through the
    // identity map before HHDM setup and through the HHDM afterward.
    unsafe {
        core::ptr::write_bytes(
            physical_access_address(frame) as *mut u8,
            0,
            PAGE_SIZE as usize,
        )
    };
}

fn physical_access_address(physical_address: u64) -> u64 {
    if HHDM_ACTIVE.load(Ordering::Acquire) {
        physical_to_virtual(physical_address)
            .unwrap_or_else(|| panic!("physical address is outside the active HHDM"))
    } else {
        physical_address
    }
}

fn table_is_empty(table: u64) -> bool {
    (0..ENTRY_COUNT).all(|index| read_entry(table, index) == 0)
}

fn invalidate_page(address: u64) {
    // SAFETY: The address is canonical and page-aligned; INVLPG invalidates its
    // translation on the current CPU.
    unsafe {
        core::arch::asm!("invlpg [{}]", in(reg) address, options(nostack, preserves_flags));
    }
}
