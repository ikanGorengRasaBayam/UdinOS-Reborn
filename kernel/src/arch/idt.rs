// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![allow(dead_code)]
#![allow(function_casts_as_integer)]

use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const PAGE_FAULT_VECTOR: u64 = 14;
const PAGE_FAULT_ERROR_MASK: u64 = 0x1f;
const WRITE_PROTECTION_ERROR: u64 = 0x3;
const NOT_PRESENT_WRITE_ERROR: u64 = 0x2;
const NX_ERROR: u64 = 0x11;

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    flags: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

impl IdtEntry {
    const fn absent() -> Self {
        Self {
            offset_low: 0,
            selector: 0,
            ist: 0,
            flags: 0,
            offset_mid: 0,
            offset_high: 0,
            reserved: 0,
        }
    }

    fn interrupt(handler: u64, ist: u8) -> Self {
        Self {
            offset_low: handler as u16,
            selector: 0x08,
            ist,
            flags: 0x8e,
            offset_mid: (handler >> 16) as u16,
            offset_high: (handler >> 32) as u32,
            reserved: 0,
        }
    }
}

#[repr(C, packed)]
struct IdtPointer {
    limit: u16,
    base: u64,
}

const _: () = assert!(core::mem::size_of::<IdtEntry>() == 16);
const _: () = assert!(core::mem::size_of::<IdtPointer>() == 10);

static mut IDT: [IdtEntry; 256] = [const { IdtEntry::absent() }; 256];
static EXPECTED_PAGE_FAULT_ACTIVE: AtomicBool = AtomicBool::new(false);
static EXPECTED_PAGE_FAULT_ADDRESS: AtomicU64 = AtomicU64::new(0);
static EXPECTED_PAGE_FAULT_RIP: AtomicU64 = AtomicU64::new(0);
static EXPECTED_PAGE_FAULT_RESUME: AtomicU64 = AtomicU64::new(0);
static EXPECTED_PAGE_FAULT_ERROR: AtomicU64 = AtomicU64::new(0);
static OBSERVED_PAGE_FAULT_COUNT: AtomicU64 = AtomicU64::new(0);
static OBSERVED_PAGE_FAULT_ADDRESS: AtomicU64 = AtomicU64::new(0);
static OBSERVED_PAGE_FAULT_ERROR: AtomicU64 = AtomicU64::new(0);

#[repr(C)]
struct ExceptionFrame {
    gpr: [u64; 15],
    vector: u64,
    error_code: u64,
    rip: u64,
    cs: u64,
}

const _: () = assert!(core::mem::offset_of!(ExceptionFrame, vector) == 120);
const _: () = assert!(core::mem::offset_of!(ExceptionFrame, error_code) == 128);
const _: () = assert!(core::mem::offset_of!(ExceptionFrame, rip) == 136);
const _: () = assert!(core::mem::offset_of!(ExceptionFrame, cs) == 144);

global_asm!(
    r#"
.macro exception_stub vector error_code
.global exception_\vector
exception_\vector:
.if \error_code == 0
    push 0
.endif
    push \vector
    jmp exception_common
.endm

.text
.align 16
exception_common:
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    test byte ptr [rsp + 144], 3
    jz 1f
    swapgs
1:
    cld
    mov rdi, [rsp + 120]
    mov rsi, [rsp + 128]
    mov rdx, cr2
    mov rcx, rsp
    mov rbx, rsp
    and rsp, -16
    call exception_dispatch
    mov rsp, rbx
    test byte ptr [rsp + 144], 3
    jz 2f
    swapgs
2:
    test rax, rax
    jz exception_unhandled
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    add rsp, 16
    iretq
exception_unhandled:
    ud2

exception_stub 0 0
exception_stub 1 0
exception_stub 2 0
exception_stub 3 0
exception_stub 4 0
exception_stub 5 0
exception_stub 6 0
exception_stub 7 0
exception_stub 8 1
exception_stub 9 0
exception_stub 10 1
exception_stub 11 1
exception_stub 12 1
exception_stub 13 1
exception_stub 14 1
exception_stub 15 0
exception_stub 16 0
exception_stub 17 1
exception_stub 18 0
exception_stub 19 0
exception_stub 20 1
exception_stub 21 1
exception_stub 22 0
exception_stub 23 0
exception_stub 24 0
exception_stub 25 0
exception_stub 26 0
exception_stub 27 0
exception_stub 28 0
exception_stub 29 1
exception_stub 30 1
exception_stub 31 0

.global page_fault_write_probe
page_fault_write_probe:
.global page_fault_write_fault_site
page_fault_write_fault_site:
    mov qword ptr [rdi], rsi
.global page_fault_write_resume
page_fault_write_resume:
    ret

.global page_fault_execute_probe
page_fault_execute_probe:
    jmp rdi
.global page_fault_execute_resume
page_fault_execute_resume:
    ret

.macro irq_stub vector
.global irq_\vector
irq_\vector:
    push 0
    push \vector
    jmp irq_common
.endm

.align 16
irq_common:
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    test byte ptr [rsp + 144], 3
    jz 1f
    swapgs
1:
    cld
    mov rdi, [rsp + 120]
    mov rbx, rsp
    and rsp, -16
    call irq_dispatch
    mov rsp, rbx
    test byte ptr [rsp + 144], 3
    jz 2f
    swapgs
2:
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    add rsp, 16
    iretq

irq_stub 32
irq_stub 33
irq_stub 34
irq_stub 35
irq_stub 36
irq_stub 37
irq_stub 38
irq_stub 39
irq_stub 40
irq_stub 41
irq_stub 42
irq_stub 43
irq_stub 44
irq_stub 45
irq_stub 46
irq_stub 47
irq_stub 64
irq_stub 65
irq_stub 66
irq_stub 67
irq_stub 68
irq_stub 69
irq_stub 70
irq_stub 71
irq_stub 255

"#
);

macro_rules! declare_exception {
    ($name:ident) => {
        unsafe extern "C" {
            #[link_name = stringify!($name)]
            fn $name();
        }
    };
}

declare_exception!(exception_0);
declare_exception!(exception_1);
declare_exception!(exception_2);
declare_exception!(exception_3);
declare_exception!(exception_4);
declare_exception!(exception_5);
declare_exception!(exception_6);
declare_exception!(exception_7);
declare_exception!(exception_8);
declare_exception!(exception_9);
declare_exception!(exception_10);
declare_exception!(exception_11);
declare_exception!(exception_12);
declare_exception!(exception_13);
declare_exception!(exception_14);
declare_exception!(exception_15);
declare_exception!(exception_16);
declare_exception!(exception_17);
declare_exception!(exception_18);
declare_exception!(exception_19);
declare_exception!(exception_20);
declare_exception!(exception_21);
declare_exception!(exception_22);
declare_exception!(exception_23);
declare_exception!(exception_24);
declare_exception!(exception_25);
declare_exception!(exception_26);
declare_exception!(exception_27);
declare_exception!(exception_28);
declare_exception!(exception_29);
declare_exception!(exception_30);
declare_exception!(exception_31);
declare_exception!(irq_32);
declare_exception!(irq_33);
declare_exception!(irq_34);
declare_exception!(irq_35);
declare_exception!(irq_36);
declare_exception!(irq_37);
declare_exception!(irq_38);
declare_exception!(irq_39);
declare_exception!(irq_40);
declare_exception!(irq_41);
declare_exception!(irq_42);
declare_exception!(irq_43);
declare_exception!(irq_44);
declare_exception!(irq_45);
declare_exception!(irq_46);
declare_exception!(irq_47);
declare_exception!(irq_64);
declare_exception!(irq_65);
declare_exception!(irq_66);
declare_exception!(irq_67);
declare_exception!(irq_68);
declare_exception!(irq_69);
declare_exception!(irq_70);
declare_exception!(irq_71);
declare_exception!(irq_255);

unsafe extern "C" {
    fn page_fault_write_probe(address: u64, value: u64);
    fn page_fault_write_fault_site();
    fn page_fault_write_resume();
    fn page_fault_execute_probe(address: u64);
    fn page_fault_execute_resume();
}

pub(super) fn verify_write_protection_fault(address: u64) -> bool {
    let before = match arm_expected_page_fault(
        address,
        page_fault_write_fault_site as *const () as u64,
        page_fault_write_resume as *const () as u64,
        WRITE_PROTECTION_ERROR,
    ) {
        Some(count) => count,
        None => return false,
    };
    // SAFETY: The assembly probe writes only to the caller-supplied test page.
    unsafe { page_fault_write_probe(address, 0x5752_4954_455f_5445) };
    expected_page_fault_was_observed(before, address, WRITE_PROTECTION_ERROR)
}

pub(super) fn verify_not_present_write_fault(address: u64) -> bool {
    let before = match arm_expected_page_fault(
        address,
        page_fault_write_fault_site as *const () as u64,
        page_fault_write_resume as *const () as u64,
        NOT_PRESENT_WRITE_ERROR,
    ) {
        Some(count) => count,
        None => return false,
    };
    // SAFETY: The assembly probe writes only to the caller-supplied guard page.
    unsafe { page_fault_write_probe(address, 0x4755_4152_445f_5047) };
    expected_page_fault_was_observed(before, address, NOT_PRESENT_WRITE_ERROR)
}

pub(super) fn verify_nx_fault(address: u64) -> bool {
    let before = match arm_expected_page_fault(
        address,
        address,
        page_fault_execute_resume as *const () as u64,
        NX_ERROR,
    ) {
        Some(count) => count,
        None => return false,
    };
    // SAFETY: The test page contains a `ret` instruction so a missing NX fault
    // returns safely instead of executing arbitrary data.
    unsafe { page_fault_execute_probe(address) };
    expected_page_fault_was_observed(before, address, NX_ERROR)
}

fn arm_expected_page_fault(
    address: u64,
    fault_rip: u64,
    resume_rip: u64,
    error_code: u64,
) -> Option<u64> {
    if EXPECTED_PAGE_FAULT_ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    let before = OBSERVED_PAGE_FAULT_COUNT.load(Ordering::Acquire);
    EXPECTED_PAGE_FAULT_ADDRESS.store(address, Ordering::Relaxed);
    EXPECTED_PAGE_FAULT_RIP.store(fault_rip, Ordering::Relaxed);
    EXPECTED_PAGE_FAULT_RESUME.store(resume_rip, Ordering::Relaxed);
    EXPECTED_PAGE_FAULT_ERROR.store(error_code, Ordering::Relaxed);
    EXPECTED_PAGE_FAULT_ACTIVE.store(true, Ordering::Release);
    Some(before)
}

fn expected_page_fault_was_observed(before: u64, address: u64, error_code: u64) -> bool {
    EXPECTED_PAGE_FAULT_ACTIVE.store(false, Ordering::Release);
    OBSERVED_PAGE_FAULT_COUNT.load(Ordering::Acquire) == before + 1
        && OBSERVED_PAGE_FAULT_ADDRESS.load(Ordering::Relaxed) == address
        && OBSERVED_PAGE_FAULT_ERROR.load(Ordering::Relaxed) & PAGE_FAULT_ERROR_MASK == error_code
}

fn recover_expected_page_fault(
    vector: u64,
    error_code: u64,
    cr2: u64,
    frame: &mut ExceptionFrame,
) -> bool {
    if vector != PAGE_FAULT_VECTOR || !EXPECTED_PAGE_FAULT_ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    let expected_error = EXPECTED_PAGE_FAULT_ERROR.load(Ordering::Relaxed);
    if cr2 != EXPECTED_PAGE_FAULT_ADDRESS.load(Ordering::Relaxed)
        || frame.rip != EXPECTED_PAGE_FAULT_RIP.load(Ordering::Relaxed)
        || error_code & PAGE_FAULT_ERROR_MASK != expected_error
    {
        return false;
    }

    frame.rip = EXPECTED_PAGE_FAULT_RESUME.load(Ordering::Relaxed);
    OBSERVED_PAGE_FAULT_ADDRESS.store(cr2, Ordering::Relaxed);
    OBSERVED_PAGE_FAULT_ERROR.store(error_code, Ordering::Relaxed);
    EXPECTED_PAGE_FAULT_ACTIVE.store(false, Ordering::Release);
    OBSERVED_PAGE_FAULT_COUNT.fetch_add(1, Ordering::Release);
    true
}

#[no_mangle]
extern "C" fn exception_dispatch(
    vector: u64,
    error_code: u64,
    cr2: u64,
    frame: *mut ExceptionFrame,
) -> u64 {
    // SAFETY: exception_common passes the mutable saved frame on the active stack.
    let frame = unsafe { &mut *frame };
    if recover_expected_page_fault(vector, error_code, cr2, frame) {
        return 1;
    }
    if frame.cs & 3 == 3 {
        crate::serial::write_raw("User exception: vector=");
        crate::write_decimal(vector);
        crate::serial::write_raw(" error=");
        crate::write_decimal(error_code);
        crate::serial::write_raw(" CR2=");
        crate::write_hex(cr2);
        crate::serial::write_raw(" RIP=");
        crate::write_hex(frame.rip);
        crate::serial::write_raw("; terminating process\n");
        let exit_code = match vector {
            0 => udin_udinsys::USER_DIVIDE_EXIT_CODE,
            6 | 13 => udin_udinsys::USER_ILLEGAL_EXIT_CODE,
            14 => udin_udinsys::USER_PAGE_FAULT_EXIT_CODE,
            _ => udin_udinsys::USER_ILLEGAL_EXIT_CODE,
        };
        crate::scheduler::exit_current_thread_with_code(exit_code);
    }
    crate::serial::write_raw("CPU exception: ");
    crate::write_decimal(vector);
    crate::serial::write_raw(" error=");
    crate::write_decimal(error_code);
    crate::serial::write_raw(" CR2=");
    crate::write_hex(cr2);
    crate::serial::write_raw(" frame_rsp=");
    crate::write_hex(frame as *const ExceptionFrame as u64);
    crate::serial::write_raw("\n");
    crate::serial::write_raw("RIP=");
    crate::write_hex(frame.rip);
    crate::serial::write_raw("\n");
    for (name, index) in [
        ("R15", 0),
        ("R14", 1),
        ("R13", 2),
        ("R12", 3),
        ("R11", 4),
        ("R10", 5),
        ("R9", 6),
        ("R8", 7),
        ("RBP", 8),
        ("RDI", 9),
        ("RSI", 10),
        ("RDX", 11),
        ("RCX", 12),
        ("RBX", 13),
        ("RAX", 14),
    ] {
        crate::serial::write_raw(name);
        crate::serial::write_raw("=");
        crate::write_hex(frame.gpr[index]);
        crate::serial::write_raw("\n");
    }
    crate::halt();
}

pub fn init() {
    let handlers: [unsafe extern "C" fn(); 32] = [
        exception_0,
        exception_1,
        exception_2,
        exception_3,
        exception_4,
        exception_5,
        exception_6,
        exception_7,
        exception_8,
        exception_9,
        exception_10,
        exception_11,
        exception_12,
        exception_13,
        exception_14,
        exception_15,
        exception_16,
        exception_17,
        exception_18,
        exception_19,
        exception_20,
        exception_21,
        exception_22,
        exception_23,
        exception_24,
        exception_25,
        exception_26,
        exception_27,
        exception_28,
        exception_29,
        exception_30,
        exception_31,
    ];
    let irq_handlers: [unsafe extern "C" fn(); 16] = [
        irq_32, irq_33, irq_34, irq_35, irq_36, irq_37, irq_38, irq_39, irq_40, irq_41, irq_42,
        irq_43, irq_44, irq_45, irq_46, irq_47,
    ];
    // SAFETY: IDT entries are initialized before the new IDTR is loaded.
    unsafe {
        let idt = core::ptr::addr_of_mut!(IDT);
        for (vector, handler) in handlers.iter().enumerate() {
            let ist = match vector {
                2 => 2,
                8 => 1,
                13 => 4,
                14 => 5,
                18 => 3,
                _ => 0,
            };
            (*idt)[vector] = IdtEntry::interrupt(*handler as *const () as u64, ist);
        }
        for (irq, handler) in irq_handlers.iter().enumerate() {
            (*idt)[32 + irq] = IdtEntry::interrupt(*handler as *const () as u64, 0);
        }
        (*idt)[64] = IdtEntry::interrupt(irq_64 as *const () as u64, 0);
        (*idt)[65] = IdtEntry::interrupt(irq_65 as *const () as u64, 0);
        (*idt)[66] = IdtEntry::interrupt(irq_66 as *const () as u64, 0);
        (*idt)[67] = IdtEntry::interrupt(irq_67 as *const () as u64, 0);
        (*idt)[68] = IdtEntry::interrupt(irq_68 as *const () as u64, 0);
        (*idt)[69] = IdtEntry::interrupt(irq_69 as *const () as u64, 0);
        (*idt)[usize::from(super::apic::SELF_IPI_VECTOR)] =
            IdtEntry::interrupt(irq_70 as *const () as u64, 0);
        (*idt)[usize::from(super::apic::CROSS_CPU_IPI_VECTOR)] =
            IdtEntry::interrupt(irq_71 as *const () as u64, 0);
        (*idt)[255] = IdtEntry::interrupt(irq_255 as *const () as u64, 0);
    }
    load();
}

pub(super) fn load() {
    let pointer = IdtPointer {
        limit: (core::mem::size_of::<[IdtEntry; 256]>() - 1) as u16,
        base: core::ptr::addr_of!(IDT) as u64,
    };
    // SAFETY: BSP initialized the shared IDT before any AP is released.
    unsafe { core::arch::asm!("lidt [rax]", in("rax") &pointer, options(nostack)) };
}

#[no_mangle]
extern "C" fn irq_dispatch(vector: u64) {
    match vector {
        32..=47 => {
            let irq = (vector - 32) as u8;
            if irq == 1 {
                super::keyboard::handle_irq();
                if !super::pic::acknowledge(irq) {
                    return;
                }
                return;
            }
            if irq == 4 {
                crate::serial::handle_rx_interrupt();
                if !super::pic::acknowledge(irq) {
                    return;
                }
                return;
            }
            if irq == 8 {
                super::rtc::handle_irq();
                if !super::pic::acknowledge(irq) {
                    return;
                }
                return;
            }
            if irq == 12 {
                super::mouse::handle_irq();
                if !super::pic::acknowledge(irq) {
                    return;
                }
                return;
            }
            if !super::pic::acknowledge(irq) {
                return;
            }
            if irq == 0 {
                if crate::time::on_pit_tick() == 1 {
                    crate::serial::write_raw("PIC timer IRQ0 delivered\n");
                }
                crate::scheduler::on_timer_tick();
                return;
            }

            super::pic::mask(irq);
            crate::serial::write_raw("Unhandled PIC IRQ: ");
            crate::write_decimal(vector);
            crate::serial::write_raw("\n");
            crate::halt();
        }
        64 => {
            if crate::time::on_pit_tick() == 1 {
                crate::serial::write_raw("IOAPIC timer IRQ0 delivered\n");
            }
            super::apic::pit_tick();
            super::apic::eoi();
            crate::scheduler::on_timer_tick();
        }
        65 => {
            super::keyboard::handle_irq();
            super::apic::eoi();
        }
        66 => {
            super::apic::timer_interrupt();
            super::apic::eoi();
        }
        67 => {
            crate::serial::handle_rx_interrupt();
            super::apic::eoi();
        }
        68 => {
            super::rtc::handle_irq();
            super::apic::eoi();
        }
        69 => {
            super::mouse::handle_irq();
            super::apic::eoi();
        }
        70 => {
            super::apic::self_ipi_interrupt();
            super::apic::eoi();
        }
        71 => {
            super::smp::handle_cross_cpu_ipi();
            super::apic::eoi();
        }
        255 => {}
        _ => {
            crate::serial::write_raw("Unhandled interrupt vector: ");
            crate::write_decimal(vector);
            crate::serial::write_raw("\n");
            crate::halt();
        }
    }
}
