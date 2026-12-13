// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use crate::uefi::{BootServices, MemoryType};

const PAGE_SIZE: u64 = 4096;
const PTE_PRESENT: u64 = 1 << 0;
const PTE_WRITABLE: u64 = 1 << 1;
const PTE_LARGE: u64 = 1 << 7;
const PTE_NO_EXECUTE: u64 = 1 << 63;
const PTE_PAT_4K: u64 = 1 << 7;
const PTE_PAT_LARGE: u64 = 1 << 12;
const ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;
const LARGE_1G_ADDRESS_MASK: u64 = ADDRESS_MASK & !((1 << 30) - 1);
const LARGE_2M_ADDRESS_MASK: u64 = ADDRESS_MASK & !((1 << 21) - 1);
const GIGA_PAGE_SIZE: u64 = 1 << 30;
const TWO_MIB_PAGE_SIZE: u64 = 1 << 21;
const IDENTITY_MAP_LIMIT: u64 = 1 << 39;
const EFER_MSR: u32 = 0xc000_0080;
const EFER_NXE: u64 = 1 << 11;
const PF_W: u32 = 2;
const PF_X: u32 = 1;
const EFI_ALLOCATE_MAX_ADDRESS: u32 = 1;

#[derive(Clone, Copy)]
pub struct KernelSegment {
    pub virtual_start: u64,
    pub physical_start: u64,
    pub memory_size: u64,
    pub flags: u32,
}

impl KernelSegment {
    pub const EMPTY: Self = Self {
        virtual_start: 0,
        physical_start: 0,
        memory_size: 0,
        flags: 0,
    };
}

pub fn build_identity_cr3(bs: &BootServices, segments: &[KernelSegment]) -> Option<u64> {
    let nx_enabled = nx_supported();
    let pml4_address = allocate_table(bs)?;
    let pdpt_address = allocate_table(bs)?;
    write_entry(pml4_address, 0, pdpt_address | PTE_PRESENT | PTE_WRITABLE);

    for index in 0..512usize {
        let address = index as u64 * GIGA_PAGE_SIZE;
        write_entry(
            pdpt_address,
            index,
            address | PTE_PRESENT | PTE_WRITABLE | PTE_LARGE,
        );
    }

    for segment in segments {
        map_kernel_segment(bs, pml4_address, *segment, nx_enabled)?;
        protect_identity_alias(bs, pml4_address, *segment, nx_enabled)?;
    }

    Some(pml4_address)
}

fn map_kernel_segment(
    bs: &BootServices,
    root: u64,
    segment: KernelSegment,
    nx_enabled: bool,
) -> Option<()> {
    let first_page = segment.virtual_start & !(PAGE_SIZE - 1);
    let page_count = segment.memory_size.checked_add(PAGE_SIZE - 1)? / PAGE_SIZE;
    for page in 0..page_count {
        let page_offset = page.checked_mul(PAGE_SIZE)?;
        let virtual_address = first_page.checked_add(page_offset)?;
        let physical_address = segment.physical_start.checked_add(page_offset)?;
        let indices = page_table_indices(virtual_address);
        let l3 = get_or_create_table(bs, root, indices[0])?;
        let l2 = get_or_create_table(bs, l3, indices[1])?;
        let l1 = get_or_create_table(bs, l2, indices[2])?;
        let mut flags = PTE_PRESENT;
        if segment.flags & PF_W != 0 {
            flags |= PTE_WRITABLE;
        }
        if nx_enabled && segment.flags & PF_X == 0 {
            flags |= PTE_NO_EXECUTE;
        }
        if read_entry(l1, indices[3]) & PTE_PRESENT != 0 {
            return None;
        }
        write_entry(l1, indices[3], physical_address | flags);
    }
    Some(())
}

fn protect_identity_alias(
    bs: &BootServices,
    root: u64,
    segment: KernelSegment,
    nx_enabled: bool,
) -> Option<()> {
    let first_page = segment.physical_start & !(PAGE_SIZE - 1);
    let page_count = segment.memory_size.checked_add(PAGE_SIZE - 1)? / PAGE_SIZE;
    for page in 0..page_count {
        let physical_address = first_page.checked_add(page.checked_mul(PAGE_SIZE)?)?;
        let indices = page_table_indices(physical_address);
        let pdpt = read_entry(root, indices[0]) & ADDRESS_MASK;
        split_large_page(bs, pdpt, indices[1], 1)?;
        let pd = read_entry(pdpt, indices[1]) & ADDRESS_MASK;
        split_large_page(bs, pd, indices[2], 2)?;
        let pt = read_entry(pd, indices[2]) & ADDRESS_MASK;
        let entry = read_entry(pt, indices[3]);
        let mut flags = entry & !(PTE_WRITABLE | PTE_NO_EXECUTE);
        if segment.flags & PF_W != 0 {
            flags |= PTE_WRITABLE;
        }
        if nx_enabled && segment.flags & PF_X == 0 {
            flags |= PTE_NO_EXECUTE;
        }
        write_entry(pt, indices[3], (entry & ADDRESS_MASK) | flags);
    }
    Some(())
}

fn get_or_create_table(bs: &BootServices, table: u64, index: usize) -> Option<u64> {
    let entry = read_entry(table, index);
    if entry & PTE_PRESENT != 0 {
        if entry & PTE_LARGE != 0 {
            return None;
        }
        return Some(entry & ADDRESS_MASK);
    }
    let child = allocate_table(bs)?;
    write_entry(table, index, child | PTE_PRESENT | PTE_WRITABLE);
    Some(child)
}

fn split_large_page(bs: &BootServices, table: u64, index: usize, level: usize) -> Option<()> {
    let entry = read_entry(table, index);
    if entry & PTE_PRESENT == 0 {
        return None;
    }
    if entry & PTE_LARGE == 0 {
        return Some(());
    }

    let child = allocate_table(bs)?;
    match level {
        1 => {
            let physical_base = entry & LARGE_1G_ADDRESS_MASK;
            let child_flags = entry & !LARGE_1G_ADDRESS_MASK;
            for child_index in 0..512usize {
                write_entry(
                    child,
                    child_index,
                    physical_base + child_index as u64 * TWO_MIB_PAGE_SIZE | child_flags,
                );
            }
        }
        2 => {
            let physical_base = entry & LARGE_2M_ADDRESS_MASK;
            let mut child_flags = entry & !ADDRESS_MASK & !PTE_LARGE;
            if entry & PTE_PAT_LARGE != 0 {
                child_flags |= PTE_PAT_4K;
            }
            for child_index in 0..512usize {
                write_entry(
                    child,
                    child_index,
                    physical_base + child_index as u64 * PAGE_SIZE | child_flags,
                );
            }
        }
        _ => return None,
    }
    write_entry(table, index, child | PTE_PRESENT | PTE_WRITABLE);
    Some(())
}

fn allocate_table(bs: &BootServices) -> Option<u64> {
    let mut address = IDENTITY_MAP_LIMIT - 1;
    bs.allocate_pages(
        EFI_ALLOCATE_MAX_ADDRESS,
        MemoryType::LoaderData,
        1,
        &mut address,
    )
    .ok()?;
    if address >= IDENTITY_MAP_LIMIT || address % PAGE_SIZE != 0 {
        return None;
    }
    // SAFETY: UEFI allocated a writable, page-aligned LoaderData page.
    unsafe { core::ptr::write_bytes(address as *mut u8, 0, PAGE_SIZE as usize) };
    Some(address)
}

fn page_table_indices(address: u64) -> [usize; 4] {
    [
        ((address >> 39) & 0x1ff) as usize,
        ((address >> 30) & 0x1ff) as usize,
        ((address >> 21) & 0x1ff) as usize,
        ((address >> 12) & 0x1ff) as usize,
    ]
}

fn read_entry(table: u64, index: usize) -> u64 {
    // SAFETY: Tables are UEFI-allocated, identity-mapped, and index is below 512.
    unsafe { core::ptr::read_volatile((table as *const u64).add(index)) }
}

fn write_entry(table: u64, index: usize, value: u64) {
    // SAFETY: Tables are UEFI-allocated, identity-mapped, and index is below 512.
    unsafe { core::ptr::write_volatile((table as *mut u64).add(index), value) };
}

pub fn enable_nx() -> bool {
    if !nx_supported() {
        return false;
    }

    let low: u32;
    let high: u32;
    // SAFETY: EFER is a valid x86-64 MSR and CPUID reports NX support.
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
    // SAFETY: EFER.NXE is enabled only on a CPU that reports NX support.
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") EFER_MSR,
            in("eax") efer as u32,
            in("edx") (efer >> 32) as u32,
            options(nomem, nostack, preserves_flags),
        );
    }
    true
}

fn nx_supported() -> bool {
    if core::arch::x86_64::__cpuid(0x8000_0000).eax < 0x8000_0001
        || core::arch::x86_64::__cpuid(0x8000_0001).edx & (1 << 20) == 0
    {
        return false;
    }
    true
}

pub fn install_cr3(pml4_address: u64) {
    // SAFETY: pml4_address is a 4 KiB page-aligned PML4 allocated by UEFI.
    unsafe {
        core::arch::asm!(
            "mov cr3, rax",
            in("rax") pml4_address,
            options(nostack, preserves_flags),
        );
    }
}

#[repr(C, packed)]
struct GdtPointer {
    limit: u16,
    base: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GdtEntry {
    limit_low: u16,
    base_low: u16,
    base_middle: u8,
    access: u8,
    granularity: u8,
    base_high: u8,
}

impl GdtEntry {
    const fn null() -> Self {
        Self {
            limit_low: 0,
            base_low: 0,
            base_middle: 0,
            access: 0,
            granularity: 0,
            base_high: 0,
        }
    }

    const fn code64() -> Self {
        Self {
            limit_low: 0xffff,
            base_low: 0,
            base_middle: 0,
            access: 0x9a,
            granularity: 0x20,
            base_high: 0,
        }
    }

    const fn data64() -> Self {
        Self {
            limit_low: 0xffff,
            base_low: 0,
            base_middle: 0,
            access: 0x92,
            granularity: 0xcf,
            base_high: 0,
        }
    }
}

pub fn prepare_boot_gdt(bs: &BootServices) -> Option<u64> {
    let mut gdt_address = 0u64;
    if bs
        .allocate_pages(0, MemoryType::LoaderData, 1, &mut gdt_address)
        .is_err()
    {
        return None;
    }
    // SAFETY: gdt_address is allocated, page-aligned, and writable.
    unsafe {
        core::ptr::write(gdt_address as *mut GdtEntry, GdtEntry::null());
        core::ptr::write((gdt_address as *mut GdtEntry).add(1), GdtEntry::code64());
        core::ptr::write((gdt_address as *mut GdtEntry).add(2), GdtEntry::data64());
    }
    Some(gdt_address)
}

pub fn install_boot_gdt(gdt_address: u64) {
    let pointer = GdtPointer {
        limit: 23,
        base: gdt_address,
    };
    // SAFETY: The GDT is allocated and initialized before ExitBootServices.
    unsafe {
        core::arch::asm!(
            "lgdt [rax]",
            "push 0x08",
            "lea rax, [rip + 2f]",
            "push rax",
            "retfq",
            "2:",
            "mov ax, 0x10",
            "mov ds, ax",
            "mov es, ax",
            "mov fs, ax",
            "mov gs, ax",
            "mov ss, ax",
            in("rax") &pointer,
            options(nostack),
        );
    }
}
