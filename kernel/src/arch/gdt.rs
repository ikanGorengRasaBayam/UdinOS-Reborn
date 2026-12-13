// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![allow(dead_code)]

use core::arch::global_asm;

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct DescriptorPointer {
    pub limit: u16,
    pub base: u64,
}

const _: () = assert!(core::mem::size_of::<DescriptorPointer>() == 10);

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct Tss {
    pub reserved0: u32,
    pub rsp0: u64,
    pub rsp1: u64,
    pub rsp2: u64,
    pub reserved1: u64,
    pub ist1: u64,
    pub ist2: u64,
    pub ist3: u64,
    pub ist4: u64,
    pub ist5: u64,
    pub ist6: u64,
    pub ist7: u64,
    pub reserved2: u64,
    pub reserved3: u16,
    pub io_map_base: u16,
}

impl Tss {
    const fn empty() -> Self {
        Self {
            reserved0: 0,
            rsp0: 0,
            rsp1: 0,
            rsp2: 0,
            reserved1: 0,
            ist1: 0,
            ist2: 0,
            ist3: 0,
            ist4: 0,
            ist5: 0,
            ist6: 0,
            ist7: 0,
            reserved2: 0,
            reserved3: 0,
            io_map_base: 104,
        }
    }
}

const _: () = assert!(core::mem::size_of::<Tss>() == 104);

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

const _: () = assert!(core::mem::size_of::<GdtEntry>() == 8);

impl GdtEntry {
    const NULL: Self = Self {
        limit_low: 0,
        base_low: 0,
        base_middle: 0,
        access: 0,
        granularity: 0,
        base_high: 0,
    };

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

    const fn data() -> Self {
        Self {
            limit_low: 0xffff,
            base_low: 0,
            base_middle: 0,
            access: 0x92,
            granularity: 0xcf,
            base_high: 0,
        }
    }

    fn tss_low(base: u64) -> Self {
        Self {
            limit_low: 103,
            base_low: base as u16,
            base_middle: (base >> 16) as u8,
            access: 0x89,
            granularity: 0,
            base_high: (base >> 24) as u8,
        }
    }

    fn tss_high(base: u64) -> Self {
        Self {
            limit_low: (base >> 32) as u16,
            base_low: (base >> 48) as u16,
            base_middle: 0,
            access: 0,
            granularity: 0,
            base_high: 0,
        }
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Gdt {
    entries: [GdtEntry; 7],
}

const fn standard_gdt() -> Gdt {
    Gdt {
        entries: [
            GdtEntry::NULL,
            GdtEntry::code64(),
            GdtEntry::data(),
            GdtEntry {
                limit_low: 0xffff,
                base_low: 0,
                base_middle: 0,
                access: 0xf2,
                granularity: 0xcf,
                base_high: 0,
            },
            GdtEntry {
                limit_low: 0xffff,
                base_low: 0,
                base_middle: 0,
                access: 0xfa,
                granularity: 0x20,
                base_high: 0,
            },
            GdtEntry::NULL,
            GdtEntry::NULL,
        ],
    }
}

#[repr(C, align(16))]
struct ExceptionStack([u8; 16 * 1024]);

static mut RING0_STACK: ExceptionStack = ExceptionStack([0; 16 * 1024]);
static mut DOUBLE_FAULT_STACK: ExceptionStack = ExceptionStack([0; 16 * 1024]);
static mut NMI_STACK: ExceptionStack = ExceptionStack([0; 16 * 1024]);
static mut MACHINE_CHECK_STACK: ExceptionStack = ExceptionStack([0; 16 * 1024]);
static mut GENERAL_PROTECTION_STACK: ExceptionStack = ExceptionStack([0; 16 * 1024]);
static mut PAGE_FAULT_STACK: ExceptionStack = ExceptionStack([0; 16 * 1024]);

static mut TSS: Tss = Tss {
    reserved0: 0,
    rsp0: 0,
    rsp1: 0,
    rsp2: 0,
    reserved1: 0,
    ist1: 0,
    ist2: 0,
    ist3: 0,
    ist4: 0,
    ist5: 0,
    ist6: 0,
    ist7: 0,
    reserved2: 0,
    reserved3: 0,
    io_map_base: 104,
};

static mut GDT: Gdt = standard_gdt();
static mut AP_GDTS: [Gdt; super::MAX_SUPPORTED_CPUS] =
    [const { standard_gdt() }; super::MAX_SUPPORTED_CPUS];
static mut AP_TSS: [Tss; super::MAX_SUPPORTED_CPUS] =
    [const { Tss::empty() }; super::MAX_SUPPORTED_CPUS];

global_asm!(
    r#"
.global gdt_load
.text
.align 16
gdt_load:
    lgdt [rdi]
    push 0x08
    lea rax, [rip + 2f]
    push rax
    retfq
2:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ss, ax
    ret
"#
);

const TSS_SELECTOR: u16 = 0x28;

unsafe extern "C" {
    #[link_name = "gdt_load"]
    fn gdt_load(pointer: *const DescriptorPointer);
}

pub fn init() {
    // SAFETY: These static objects are writable and identity-mapped by UdinBoot.
    unsafe {
        write_stack_tops(boot_stack_tops());

        let gdt = core::ptr::addr_of_mut!(GDT);
        let tss_base = core::ptr::addr_of_mut!(TSS) as u64;
        (*gdt).entries[5] = GdtEntry::tss_low(tss_base);
        (*gdt).entries[6] = GdtEntry::tss_high(tss_base);
        let pointer = DescriptorPointer {
            limit: (core::mem::size_of::<[GdtEntry; 7]>() - 1) as u16,
            base: gdt as u64,
        };
        gdt_load(&pointer);
        core::arch::asm!(
            "ltr ax",
            in("ax") TSS_SELECTOR,
            options(nostack, preserves_flags),
        );
    }
}

pub(super) fn initialize_application_processor(
    logical_id: usize,
    stack_tops: [u64; 6],
) -> Result<(), &'static str> {
    if logical_id == 0 || logical_id >= super::MAX_SUPPORTED_CPUS || stack_tops.contains(&0) {
        return Err("invalid application-processor GDT/TSS configuration");
    }

    // SAFETY: Each application processor owns a distinct preallocated GDT/TSS
    // slot; the BSP publishes its stack tops before sending INIT/SIPI.
    unsafe {
        let gdt = core::ptr::addr_of_mut!(AP_GDTS)
            .cast::<Gdt>()
            .add(logical_id);
        let tss = core::ptr::addr_of_mut!(AP_TSS)
            .cast::<Tss>()
            .add(logical_id);
        write_stack_tops_at(tss, stack_tops);
        let tss_base = tss as u64;
        (*gdt).entries[5] = GdtEntry::tss_low(tss_base);
        (*gdt).entries[6] = GdtEntry::tss_high(tss_base);
        let pointer = DescriptorPointer {
            limit: (core::mem::size_of::<[GdtEntry; 7]>() - 1) as u16,
            base: gdt as u64,
        };
        gdt_load(&pointer);
        core::arch::asm!(
            "ltr ax",
            in("ax") TSS_SELECTOR,
            options(nostack, preserves_flags),
        );
    }
    Ok(())
}

/// Replaces bootstrap TSS stacks after guarded PMM stacks are mapped.
///
/// # Safety
/// The GDT/TSS must be initialized, interrupts must remain disabled, and every
/// supplied stack must remain mapped and writable for as long as the TSS uses it.
pub(super) unsafe fn set_stack_tops(stack_tops: [u64; 6]) -> bool {
    // SAFETY: The caller guarantees initialized TSS and live guarded stacks.
    unsafe { write_stack_tops(stack_tops) };
    // SAFETY: The caller serializes access to the loaded TSS.
    if unsafe { read_stack_tops() } == stack_tops {
        true
    } else {
        // SAFETY: Restore the static stacks, which remain mapped as a fallback.
        unsafe { write_stack_tops(boot_stack_tops()) };
        false
    }
}

/// Restores the static bootstrap stacks before any guarded stack is released.
///
/// # Safety
/// The caller must keep interrupts disabled and serialize access to the TSS.
pub(super) unsafe fn restore_boot_stack_tops() {
    // SAFETY: The static bootstrap stacks remain mapped for the kernel lifetime.
    unsafe { write_stack_tops(boot_stack_tops()) };
}

/// Updates the RSP0 value for the calling CPU's TSS.
///
/// # Safety
/// The caller must run on the identified CPU with interrupts disabled, and the
/// stack top must remain mapped and writable while the TSS references it.
pub(super) unsafe fn set_current_rsp0(logical_id: usize, stack_top: u64) -> bool {
    if stack_top == 0 || stack_top & 0xf != 0 {
        return false;
    }
    let tss = if logical_id == 0 {
        core::ptr::addr_of_mut!(TSS)
    } else if logical_id < super::MAX_SUPPORTED_CPUS {
        // SAFETY: The index is bounded and each AP owns its dedicated TSS slot.
        unsafe {
            core::ptr::addr_of_mut!(AP_TSS)
                .cast::<Tss>()
                .add(logical_id)
        }
    } else {
        return false;
    };

    // SAFETY: The caller guarantees exclusive access to this CPU's active TSS.
    unsafe {
        core::ptr::addr_of_mut!((*tss).rsp0).write_unaligned(stack_top);
        core::ptr::addr_of!((*tss).rsp0).read_unaligned() == stack_top
    }
}

fn boot_stack_tops() -> [u64; 6] {
    [
        core::ptr::addr_of_mut!(RING0_STACK) as u64 + core::mem::size_of::<ExceptionStack>() as u64,
        core::ptr::addr_of_mut!(DOUBLE_FAULT_STACK) as u64
            + core::mem::size_of::<ExceptionStack>() as u64,
        core::ptr::addr_of_mut!(NMI_STACK) as u64 + core::mem::size_of::<ExceptionStack>() as u64,
        core::ptr::addr_of_mut!(MACHINE_CHECK_STACK) as u64
            + core::mem::size_of::<ExceptionStack>() as u64,
        core::ptr::addr_of_mut!(GENERAL_PROTECTION_STACK) as u64
            + core::mem::size_of::<ExceptionStack>() as u64,
        core::ptr::addr_of_mut!(PAGE_FAULT_STACK) as u64
            + core::mem::size_of::<ExceptionStack>() as u64,
    ]
}

unsafe fn write_stack_tops(stack_tops: [u64; 6]) {
    // SAFETY: The caller guarantees initialized TSS and serialized access.
    unsafe { write_stack_tops_at(core::ptr::addr_of_mut!(TSS), stack_tops) };
}

unsafe fn write_stack_tops_at(tss: *mut Tss, stack_tops: [u64; 6]) {
    // SAFETY: The caller serializes access to this packed static TSS.
    unsafe {
        core::ptr::addr_of_mut!((*tss).rsp0).write_unaligned(stack_tops[0]);
        core::ptr::addr_of_mut!((*tss).ist1).write_unaligned(stack_tops[1]);
        core::ptr::addr_of_mut!((*tss).ist2).write_unaligned(stack_tops[2]);
        core::ptr::addr_of_mut!((*tss).ist3).write_unaligned(stack_tops[3]);
        core::ptr::addr_of_mut!((*tss).ist4).write_unaligned(stack_tops[4]);
        core::ptr::addr_of_mut!((*tss).ist5).write_unaligned(stack_tops[5]);
    }
}

unsafe fn read_stack_tops() -> [u64; 6] {
    let tss = core::ptr::addr_of!(TSS);
    // SAFETY: The caller serializes access to this packed static TSS.
    unsafe {
        [
            core::ptr::addr_of!((*tss).rsp0).read_unaligned(),
            core::ptr::addr_of!((*tss).ist1).read_unaligned(),
            core::ptr::addr_of!((*tss).ist2).read_unaligned(),
            core::ptr::addr_of!((*tss).ist3).read_unaligned(),
            core::ptr::addr_of!((*tss).ist4).read_unaligned(),
            core::ptr::addr_of!((*tss).ist5).read_unaligned(),
        ]
    }
}
