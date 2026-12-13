// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::arch::global_asm;
use core::hint::spin_loop;
use core::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, Ordering};

use super::{apic, gdt, idt, percpu, MAX_SUPPORTED_CPUS};
use crate::memory::stack::{self, GuardedStack};
use crate::sync::{InterruptSpinLock, HEAP_LOCK_RANK};

const AP_STACKS_PER_CPU: usize = 6;
const AP_STACK_SLOT_BASE: usize = 7;
const AP_STACK_PAGE_COUNT: usize = crate::memory::stack::TSS_STACK_PAGE_COUNT;
const PAGE_SIZE: u64 = 4096;
const SIPI_LIMIT: u64 = 1 << 20;
const ROOT_LIMIT: u64 = 1 << 32;
const PIT_CHANNEL_2_COMMAND: u16 = 0x43;
const PIT_CHANNEL_2_DATA: u16 = 0x42;
const PIT_SPEAKER_PORT: u16 = 0x61;
const PIT_INPUT_HZ: u64 = 1_193_182;
const PIT_DELAY_POLL_LIMIT: usize = 100_000_000;
const AP_STATE_OFFLINE: u32 = 0;
const AP_STATE_STARTING: u32 = 1;
const AP_STATE_ONLINE: u32 = 2;
const AP_STATE_FAILED: u32 = 3;
const SMP_UNINITIALIZED: u32 = 0;
const SMP_NO_APS: u32 = 1;
const SMP_STACKS_READY: u32 = 2;
const SMP_TRAMPOLINE_READY: u32 = 3;
const SMP_STARTING: u32 = 4;
const SMP_COMPLETE: u32 = 5;
const SMP_INCOMPLETE: u32 = 6;
const AP_STARTUP_TIMEOUT_TICKS: u64 = 100;
const MEMORY_STRESS_ITERATIONS: u32 = 32;
const LOCK_CONTENTION_SPIN_LIMIT: usize = 10_000_000;

static SMP_STATE: AtomicU32 = AtomicU32::new(SMP_UNINITIALIZED);
static AP_COUNT: AtomicU32 = AtomicU32::new(0);
static TRAMPOLINE_PHYSICAL: AtomicU64 = AtomicU64::new(0);
static AP_ROOT_PHYSICAL: AtomicU64 = AtomicU64::new(0);
static AP_STATES: [AtomicU32; MAX_SUPPORTED_CPUS] =
    [const { AtomicU32::new(AP_STATE_OFFLINE) }; MAX_SUPPORTED_CPUS];
static AP_STACK_TOPS: [AtomicU64; MAX_SUPPORTED_CPUS * AP_STACKS_PER_CPU] =
    [const { AtomicU64::new(0) }; MAX_SUPPORTED_CPUS * AP_STACKS_PER_CPU];
static AP_ACTUAL_APIC_IDS: [AtomicU32; MAX_SUPPORTED_CPUS] =
    [const { AtomicU32::new(u32::MAX) }; MAX_SUPPORTED_CPUS];
static IPI_COUNTS: [AtomicU32; MAX_SUPPORTED_CPUS] =
    [const { AtomicU32::new(0) }; MAX_SUPPORTED_CPUS];
static MEMORY_STRESS_START: AtomicBool = AtomicBool::new(false);
static MEMORY_STRESS_DONE: [AtomicU32; MAX_SUPPORTED_CPUS] =
    [const { AtomicU32::new(0) }; MAX_SUPPORTED_CPUS];
static MEMORY_STRESS_FAILED: [AtomicBool; MAX_SUPPORTED_CPUS] =
    [const { AtomicBool::new(false) }; MAX_SUPPORTED_CPUS];
static LOCK_CONTENTION_LOCK: InterruptSpinLock<u64> =
    InterruptSpinLock::new_ranked(0, HEAP_LOCK_RANK);
static LOCK_CONTENTION_OBSERVED: [AtomicBool; MAX_SUPPORTED_CPUS] =
    [const { AtomicBool::new(false) }; MAX_SUPPORTED_CPUS];
static LOCK_CONTENTION_DONE: [AtomicBool; MAX_SUPPORTED_CPUS] =
    [const { AtomicBool::new(false) }; MAX_SUPPORTED_CPUS];
static LOCK_CONTENTION_ABORT: AtomicBool = AtomicBool::new(false);
static NX_ENABLED: AtomicU32 = AtomicU32::new(0);
static mut AP_GUARDED_STACKS: [[Option<GuardedStack>; AP_STACKS_PER_CPU]; MAX_SUPPORTED_CPUS] =
    [const { [None; AP_STACKS_PER_CPU] }; MAX_SUPPORTED_CPUS];

#[repr(C)]
struct ApStartupParameters {
    cr3: u32,
    cr4: u32,
    stack_top: u64,
    logical_id: u32,
    apic_id: u32,
    entry: u64,
    nx_enabled: u32,
    reserved: u32,
}

const _: () = assert!(core::mem::size_of::<ApStartupParameters>() == 40);

global_asm!(
    r#"
.section .text
.balign 16
.global ap_trampoline_start
ap_trampoline_start:
.code16
    cli
    cld
    mov ax, cs
    mov ds, ax
    movzx esi, ax
    shl esi, 4
    mov ebx, esi
    xor ax, ax
    mov es, ax
    mov ss, ax
    mov si, offset AP_TRAMPOLINE_GDTR_OFFSET
    .byte 0x66
    lgdt [si]
    mov eax, cr0
    or eax, 1
    mov cr0, eax
    .byte 0xea
    .word ap_trampoline_protected - ap_trampoline_start
    .word 0x08

.code32
ap_trampoline_protected:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ss, ax
    mov esi, ebx
    mov eax, dword ptr [esi + AP_STARTUP_CR4_OFFSET]
    or eax, 0xa0
    mov cr4, eax
    mov eax, dword ptr [esi + AP_STARTUP_CR3_OFFSET]
    mov cr3, eax
    mov ecx, 0xc0000080
    rdmsr
    or eax, 0x100
    cmp dword ptr [esi + AP_STARTUP_NX_OFFSET], 0
    je 1f
    or eax, 0x800
1:
    wrmsr
    mov eax, cr0
    or eax, 0x80010001
    mov cr0, eax
    .byte 0xea
.global ap_trampoline_long_mode_jump_offset
ap_trampoline_long_mode_jump_offset:
    .long 0
    .word 0x18

.code64
    .global ap_trampoline_long_mode
ap_trampoline_long_mode:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ss, ax
    mov rsp, qword ptr [rip + ap_startup_stack_top]
    and rsp, -16
    sub rsp, 8
    mov qword ptr [rsp], 0
    mov edi, dword ptr [rip + ap_startup_logical_id]
    mov esi, dword ptr [rip + ap_startup_apic_id]
    mov rax, qword ptr [rip + ap_startup_entry]
    jmp rax

.balign 8
.global ap_startup_parameters
ap_startup_parameters:
ap_startup_cr3:
    .long 0
ap_startup_cr4:
    .long 0
ap_startup_stack_top:
    .quad 0
ap_startup_logical_id:
    .long 0
ap_startup_apic_id:
    .long 0
ap_startup_entry:
    .quad 0
ap_startup_nx_enabled:
    .long 0
    .long 0

.balign 8
    .global ap_trampoline_gdt
ap_trampoline_gdt:
    .quad 0
.global ap_trampoline_code32_descriptor
ap_trampoline_code32_descriptor:
    .quad 0x00cf9a000000ffff
    .quad 0x00cf92000000ffff
    # Pre-set Accessed: the trampoline is read-only once CR0.WP is enabled.
    .quad 0x00af9b000000ffff
ap_trampoline_gdt_end:
ap_trampoline_gdtr:
    .word ap_trampoline_gdt_end - ap_trampoline_gdt - 1
.global ap_trampoline_gdtr_base
ap_trampoline_gdtr_base:
    .long 0

.set AP_TRAMPOLINE_GDTR_OFFSET, ap_trampoline_gdtr - ap_trampoline_start
.set AP_STARTUP_CR3_OFFSET, ap_startup_cr3 - ap_trampoline_start
.set AP_STARTUP_CR4_OFFSET, ap_startup_cr4 - ap_trampoline_start
.set AP_STARTUP_NX_OFFSET, ap_startup_nx_enabled - ap_trampoline_start

.global ap_trampoline_end
ap_trampoline_end:
"#
);

unsafe extern "C" {
    static ap_trampoline_start: u8;
    static ap_trampoline_end: u8;
    static ap_trampoline_long_mode: u8;
    static ap_startup_parameters: ApStartupParameters;
    static ap_trampoline_gdt: u8;
    static ap_trampoline_code32_descriptor: u8;
    static ap_trampoline_gdtr_base: u8;
    static ap_trampoline_long_mode_jump_offset: u8;
}

pub(super) fn prepare(nx_enabled: bool) -> Result<(), &'static str> {
    if SMP_STATE.load(Ordering::Acquire) != SMP_UNINITIALIZED {
        return Err("application processors were already prepared");
    }

    let enabled_processors = apic::processor_count();
    if enabled_processors <= 1 {
        SMP_STATE.store(SMP_NO_APS, Ordering::Release);
        return Ok(());
    }

    let supported_processors = enabled_processors.min(MAX_SUPPORTED_CPUS);
    if enabled_processors > MAX_SUPPORTED_CPUS {
        crate::serial::write_raw("SMP CPU inventory exceeds the fixed 8-CPU startup limit\n");
    }
    NX_ENABLED.store(u32::from(nx_enabled), Ordering::Relaxed);

    for logical_id in 1..supported_processors {
        let Some((_, apic_id)) = apic::processor_identity(logical_id) else {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("MADT processor identity disappeared during AP preparation");
        };
        if apic_id == u8::MAX {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("xAPIC broadcast ID cannot be individually started");
        }
    }

    // Reserve scarce low memory before AP stacks can consume frames below 1 MiB.
    // SAFETY: BSP is the only active processor and owns this frame until startup.
    let Some(trampoline_physical) = (unsafe { crate::memory::allocate_frame_below(SIPI_LIMIT) })
    else {
        SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
        return Err("no conventional low-memory frame is available for SIPI");
    };
    TRAMPOLINE_PHYSICAL.store(trampoline_physical, Ordering::Relaxed);

    for logical_id in 1..supported_processors {
        for stack_index in 0..AP_STACKS_PER_CPU {
            let slot = AP_STACK_SLOT_BASE + (logical_id - 1) * AP_STACKS_PER_CPU + stack_index;
            // SAFETY: BSP is the only active processor and owns this unique
            // guarded-stack slot until all AP resources have been prepared.
            let stack = match unsafe { stack::allocate(slot, AP_STACK_PAGE_COUNT, nx_enabled) } {
                Ok(stack) => stack,
                Err(reason) => {
                    let stacks_released = release_prepared_stacks();
                    let trampoline_released = release_reserved_trampoline();
                    SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
                    if !stacks_released || !trampoline_released {
                        return Err("AP guarded-stack rollback failed");
                    }
                    return Err(reason);
                }
            };
            let stack_index_flat = logical_id * AP_STACKS_PER_CPU + stack_index;
            AP_STACK_TOPS[stack_index_flat].store(stack.top, Ordering::Relaxed);
            // SAFETY: No AP is running and this slot is written exactly once.
            unsafe {
                let stacks =
                    core::ptr::addr_of_mut!(AP_GUARDED_STACKS).cast::<Option<GuardedStack>>();
                stacks.add(stack_index_flat).write(Some(stack));
            }
        }
    }

    AP_COUNT.store((supported_processors - 1) as u32, Ordering::Relaxed);
    SMP_STATE.store(SMP_STACKS_READY, Ordering::Release);
    Ok(())
}

pub(super) fn prepare_trampoline() -> Result<(), &'static str> {
    match SMP_STATE.load(Ordering::Acquire) {
        SMP_NO_APS => return Ok(()),
        SMP_STACKS_READY => {}
        _ => return Err("AP stacks are not ready for SIPI trampoline setup"),
    }

    let source_start = core::ptr::addr_of!(ap_trampoline_start) as u64;
    let source_end = core::ptr::addr_of!(ap_trampoline_end) as u64;
    let Some(source_length) = source_end.checked_sub(source_start) else {
        if !release_unmapped_resources() {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("AP stack rollback failed after invalid trampoline range");
        }
        SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
        return Err("SIPI trampoline symbol range is invalid");
    };
    if source_length == 0 || source_length > PAGE_SIZE {
        if !release_unmapped_resources() {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("AP stack rollback failed after oversized trampoline");
        }
        SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
        return Err("SIPI trampoline does not fit in one page");
    }

    let trampoline_physical = TRAMPOLINE_PHYSICAL.load(Ordering::Acquire);
    if trampoline_physical == 0 {
        SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
        return Err("SIPI trampoline frame was not reserved during AP preparation");
    }
    if let Err(_) = unsafe { crate::memory::paging::map_ap_trampoline(trampoline_physical) } {
        if !release_unmapped_resources() {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("SIPI trampoline allocation rollback failed");
        }
        SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
        return Err("SIPI trampoline identity mapping failed");
    }

    let Some(trampoline_virtual) = crate::memory::paging::physical_to_virtual(trampoline_physical)
    else {
        if !rollback_mapped_trampoline(trampoline_physical) {
            return Err("SIPI trampoline rollback failed");
        }
        return Err("SIPI trampoline is outside the HHDM");
    };
    // SAFETY: Source is the linked trampoline and destination is its exclusive
    // PMM-owned HHDM alias. The identity alias is read-only and executable.
    unsafe {
        core::ptr::write_bytes(trampoline_virtual as *mut u8, 0, PAGE_SIZE as usize);
        core::ptr::copy_nonoverlapping(
            source_start as *const u8,
            trampoline_virtual as *mut u8,
            source_length as usize,
        );
    }

    if let Err(reason) = patch_trampoline(trampoline_physical, trampoline_virtual) {
        if !rollback_mapped_trampoline(trampoline_physical) {
            return Err("SIPI trampoline patch rollback failed");
        }
        return Err(reason);
    }

    // SAFETY: The copied root is retained and no AP can access page tables yet.
    let root = match unsafe { crate::memory::paging::active_root_below_4g() } {
        Ok(root) => root,
        Err(_) => {
            if !rollback_mapped_trampoline(trampoline_physical) {
                return Err("SIPI trampoline rollback failed after root-clone failure");
            }
            return Err("AP page-table root could not be cloned below 4 GiB");
        }
    };

    TRAMPOLINE_PHYSICAL.store(trampoline_physical, Ordering::Relaxed);
    AP_ROOT_PHYSICAL.store(root, Ordering::Relaxed);
    SMP_STATE.store(SMP_TRAMPOLINE_READY, Ordering::Release);
    crate::serial::write_raw("AP SIPI trampoline: low executable page and AP root ready\n");
    Ok(())
}

fn rollback_mapped_trampoline(trampoline_physical: u64) -> bool {
    // SAFETY: No AP was started; this function removes the identity alias
    // before returning the low trampoline frame to the allocator.
    let Ok(mapping) = (unsafe { crate::memory::paging::unmap_page(trampoline_physical) }) else {
        SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
        return false;
    };
    if mapping.physical_address != trampoline_physical {
        let _ = release_prepared_stacks();
        let _ = release_reserved_trampoline();
        SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
        return false;
    }
    // SAFETY: The page is no longer mapped and no AP has been started.
    if unsafe { crate::memory::free_frame(trampoline_physical) }.is_err() {
        SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
        return false;
    }
    TRAMPOLINE_PHYSICAL.store(0, Ordering::Release);
    let stacks_released = release_prepared_stacks();
    SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
    stacks_released
}

fn release_reserved_trampoline() -> bool {
    let trampoline_physical = TRAMPOLINE_PHYSICAL.load(Ordering::Acquire);
    if trampoline_physical == 0 {
        return true;
    }
    // SAFETY: The frame is reserved but has not been identity-mapped or used by an AP.
    if unsafe { crate::memory::free_frame(trampoline_physical) }.is_err() {
        return false;
    }
    TRAMPOLINE_PHYSICAL.store(0, Ordering::Release);
    true
}

fn release_unmapped_resources() -> bool {
    let stacks_released = release_prepared_stacks();
    let trampoline_released = release_reserved_trampoline();
    stacks_released && trampoline_released
}

fn patch_trampoline(trampoline_physical: u64, trampoline_virtual: u64) -> Result<(), &'static str> {
    let source_start = core::ptr::addr_of!(ap_trampoline_start) as u64;
    let offset = |symbol: *const u8| -> Option<usize> {
        (symbol as u64)
            .checked_sub(source_start)
            .map(|value| value as usize)
    };
    let gdtr_base_offset = offset(core::ptr::addr_of!(ap_trampoline_gdtr_base))
        .ok_or("SIPI GDTR base symbol is invalid")?;
    let code32_offset = offset(core::ptr::addr_of!(ap_trampoline_code32_descriptor))
        .ok_or("SIPI protected-mode GDT symbol is invalid")?;
    let gdt_offset =
        offset(core::ptr::addr_of!(ap_trampoline_gdt)).ok_or("SIPI GDT symbol is invalid")?;
    let long_jump_offset = offset(core::ptr::addr_of!(ap_trampoline_long_mode_jump_offset))
        .ok_or("SIPI long-mode jump symbol is invalid")?;

    let gdtr_base = trampoline_physical
        .checked_add(gdt_offset as u64)
        .ok_or("SIPI GDT address overflow")?;
    if gdtr_base >= SIPI_LIMIT {
        return Err("SIPI GDT is outside the first MiB");
    }
    let long_mode_target = trampoline_physical
        .checked_add(
            offset(core::ptr::addr_of!(ap_trampoline_long_mode))
                .ok_or("SIPI long-mode entry symbol is invalid")? as u64,
        )
        .ok_or("SIPI long-mode target overflow")?;
    if long_mode_target >= SIPI_LIMIT {
        return Err("SIPI long-mode entry is outside the first MiB");
    }

    // SAFETY: The copied trampoline is writable through its HHDM alias.
    unsafe {
        core::ptr::write_unaligned(
            (trampoline_virtual as *mut u8)
                .add(gdtr_base_offset)
                .cast::<u32>(),
            gdtr_base as u32,
        );

        let descriptor_pointer = (trampoline_virtual as *mut u8)
            .add(code32_offset)
            .cast::<u64>();
        let descriptor = core::ptr::read_unaligned(descriptor_pointer);
        let base_mask = (0xffu64 << 56) | (0x00ff_ffffu64 << 16);
        let encoded_base = ((trampoline_physical & 0xffff) << 16)
            | (((trampoline_physical >> 16) & 0xff) << 32)
            | (((trampoline_physical >> 24) & 0xff) << 56);
        core::ptr::write_unaligned(descriptor_pointer, (descriptor & !base_mask) | encoded_base);
        core::ptr::write_unaligned(
            (trampoline_virtual as *mut u8)
                .add(long_jump_offset)
                .cast::<u32>(),
            long_mode_target as u32,
        );
    }
    Ok(())
}

pub(super) fn start_and_verify() -> Result<usize, &'static str> {
    let processor_count = apic::processor_count();
    if processor_count == 0 {
        crate::serial::write_raw("SMP startup: skipped (APIC unavailable)\n");
        return Ok(0);
    }
    if processor_count == 1 {
        crate::serial::write_raw("SMP startup: skipped (no enabled APs)\n");
        return Ok(1);
    }
    if SMP_STATE.load(Ordering::Acquire) != SMP_TRAMPOLINE_READY {
        return Err("AP startup resources are not ready");
    }
    if SMP_STATE
        .compare_exchange(
            SMP_TRAMPOLINE_READY,
            SMP_STARTING,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return Err("AP startup has already been attempted");
    }

    let ap_count = AP_COUNT.load(Ordering::Acquire) as usize;
    let trampoline = TRAMPOLINE_PHYSICAL.load(Ordering::Acquire);
    let root = AP_ROOT_PHYSICAL.load(Ordering::Acquire);
    let vector = match u8::try_from(trampoline >> 12) {
        Ok(vector) => vector,
        Err(_) => {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("SIPI vector exceeds xAPIC range");
        }
    };
    crate::serial::write_raw("SMP AP startup: begin\n");

    for logical_id in 1..=ap_count {
        let Some((_, apic_id)) = apic::processor_identity(logical_id) else {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("MADT AP identity disappeared during startup");
        };
        let Some(stack_top) = ap_stack_top(logical_id) else {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("AP guarded execution stack is unavailable");
        };
        if let Err(reason) = update_startup_parameters(root, logical_id, apic_id, stack_top) {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err(reason);
        }
        AP_STATES[logical_id].store(AP_STATE_STARTING, Ordering::Release);

        fence(Ordering::SeqCst);
        crate::serial::write_raw("SMP AP startup: INIT APIC ID ");
        crate::write_decimal(u64::from(apic_id));
        crate::serial::write_raw("\n");
        if apic::send_init_assert(apic_id).is_err() {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("AP INIT assertion failed");
        }
        crate::serial::write_raw("SMP AP startup: INIT asserted\n");
        if !pit_channel_2_delay_us(10_000) {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("PIT channel 2 timed out during INIT assertion delay");
        }
        crate::serial::write_raw("SMP AP startup: INIT delay complete\n");
        if apic::send_init_deassert(apic_id).is_err() {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("AP INIT deassertion failed");
        }
        crate::serial::write_raw("SMP AP startup: INIT deasserted\n");
        if !pit_channel_2_delay_us(200) {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("PIT channel 2 timed out during post-INIT delay");
        }
        crate::serial::write_raw("SMP AP startup: post-INIT delay complete\n");
        if apic::send_startup(apic_id, vector).is_err() {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("first AP SIPI failed");
        }
        crate::serial::write_raw("SMP AP startup: SIPI sent\n");
        if !pit_channel_2_delay_us(200) {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("PIT channel 2 timed out between SIPIs");
        }
        if apic::send_startup(apic_id, vector).is_err() {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("second AP SIPI failed");
        }

        if !wait_for_ap_state(logical_id, 2) {
            if AP_STATES[logical_id].load(Ordering::Acquire) == AP_STATE_FAILED {
                SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
                return Err("AP reported an initialization failure");
            }
            if !wait_for_ap_state(logical_id, AP_STARTUP_TIMEOUT_TICKS) {
                SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
                return Err("AP did not reach online state before timeout");
            }
        }

        if AP_STATES[logical_id].load(Ordering::Acquire) != AP_STATE_ONLINE
            || AP_ACTUAL_APIC_IDS[logical_id].load(Ordering::Acquire) != u32::from(apic_id)
        {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("AP online state or APIC identity verification failed");
        }
        crate::serial::write_raw("SMP AP startup: AP online\n");
        if !wait_for_ipi_count(0, logical_id as u32, AP_STARTUP_TIMEOUT_TICKS) {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("AP-to-BSP IPI acknowledgement timed out");
        }
        crate::serial::write_raw("SMP AP startup: AP-to-BSP IPI acknowledged\n");
    }

    if !wait_for_ipi_count(0, ap_count as u32, AP_STARTUP_TIMEOUT_TICKS) {
        SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
        return Err("AP-to-BSP IPI acknowledgements did not match the AP count");
    }

    for logical_id in 1..=ap_count {
        let Some((_, apic_id)) = apic::processor_identity(logical_id) else {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("MADT AP identity disappeared during IPI verification");
        };
        IPI_COUNTS[logical_id].store(0, Ordering::Relaxed);
        if let Err(reason) = apic::send_fixed_ipi(apic_id, apic::CROSS_CPU_IPI_VECTOR) {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err(reason);
        }
        if !wait_for_ipi_count(logical_id, 1, AP_STARTUP_TIMEOUT_TICKS) {
            SMP_STATE.store(SMP_INCOMPLETE, Ordering::Release);
            return Err("targeted BSP-to-AP IPI delivery failed");
        }
    }

    SMP_STATE.store(SMP_COMPLETE, Ordering::Release);
    crate::serial::write_raw("SMP: ");
    crate::write_decimal((ap_count + 1) as u64);
    crate::serial::write_raw(" CPUs online; cross-CPU IPI verified\n");
    if ap_count != 0 {
        run_memory_allocator_stress(ap_count)?;
    }
    Ok(ap_count + 1)
}

pub(super) fn multiprocessor_online() -> bool {
    SMP_STATE.load(Ordering::Acquire) == SMP_COMPLETE && AP_COUNT.load(Ordering::Acquire) != 0
}

fn run_memory_allocator_stress(ap_count: usize) -> Result<(), &'static str> {
    if !crate::memory::paging::verify_smp_mutation_gate() {
        return Err("runtime VMM mutation policy verification failed");
    }
    crate::serial::write_raw(
        "SMP VMM mutation gate: stack changes require KStack lock; unguarded changes rejected\n",
    );
    for logical_id in 0..=ap_count {
        LOCK_CONTENTION_OBSERVED[logical_id].store(false, Ordering::Relaxed);
        LOCK_CONTENTION_DONE[logical_id].store(false, Ordering::Relaxed);
    }
    LOCK_CONTENTION_ABORT.store(false, Ordering::Release);
    let mut contention_guard = LOCK_CONTENTION_LOCK.lock();
    *contention_guard = 0;
    MEMORY_STRESS_START.store(true, Ordering::Release);
    for logical_id in 1..=ap_count {
        let Some((_, apic_id)) = apic::processor_identity(logical_id) else {
            LOCK_CONTENTION_ABORT.store(true, Ordering::Release);
            drop(contention_guard);
            return Err("AP identity disappeared before allocator stress");
        };
        if let Err(error) = apic::send_fixed_ipi(apic_id, apic::CROSS_CPU_IPI_VECTOR) {
            LOCK_CONTENTION_ABORT.store(true, Ordering::Release);
            drop(contention_guard);
            return Err(error);
        }
    }

    let mut spin_count = 0usize;
    while !(1..=ap_count)
        .all(|logical_id| LOCK_CONTENTION_OBSERVED[logical_id].load(Ordering::Acquire))
    {
        if spin_count == LOCK_CONTENTION_SPIN_LIMIT {
            LOCK_CONTENTION_ABORT.store(true, Ordering::Release);
            drop(contention_guard);
            return Err("APs did not contend on the shared interrupt spin lock");
        }
        spin_count += 1;
        spin_loop();
    }
    drop(contention_guard);

    {
        let mut guard = LOCK_CONTENTION_LOCK.lock();
        *guard = guard.wrapping_add(1);
    }
    LOCK_CONTENTION_DONE[0].store(true, Ordering::Release);

    let deadline = crate::time::monotonic_snapshot()
        .pit_ticks
        .saturating_add(AP_STARTUP_TIMEOUT_TICKS * 10);
    loop {
        let mut complete = true;
        for logical_id in 1..=ap_count {
            if MEMORY_STRESS_FAILED[logical_id].load(Ordering::Acquire) {
                return Err("an AP failed the shared interrupt spin lock test");
            }
            complete &= LOCK_CONTENTION_DONE[logical_id].load(Ordering::Acquire);
        }
        if complete {
            break;
        }
        if crate::time::monotonic_snapshot().pit_ticks >= deadline {
            return Err("AP shared interrupt spin lock test timed out");
        }
        enable_interrupts_and_halt();
    }

    let expected_lock_updates = (ap_count + 1) as u64;
    let observed_lock_updates = *LOCK_CONTENTION_LOCK.lock();
    if observed_lock_updates != expected_lock_updates {
        return Err("shared interrupt spin lock counter was corrupted");
    }
    crate::serial::write_raw("SMP lock contention: ");
    crate::write_decimal((ap_count + 1) as u64);
    crate::serial::write_raw(" CPUs passed blocked lock acquisition; counter ");
    crate::write_decimal(observed_lock_updates);
    crate::serial::write_raw(": PASS\n");

    loop {
        let mut complete = true;
        for logical_id in 1..=ap_count {
            if MEMORY_STRESS_FAILED[logical_id].load(Ordering::Acquire) {
                return Err("an AP reported a kernel-memory stress failure");
            }
            complete &=
                MEMORY_STRESS_DONE[logical_id].load(Ordering::Acquire) == MEMORY_STRESS_ITERATIONS;
        }
        if complete {
            break;
        }
        if crate::time::monotonic_snapshot().pit_ticks >= deadline {
            return Err("AP kernel-memory stress timed out");
        }
        enable_interrupts_and_halt();
    }

    crate::serial::write_raw("SMP memory allocator stress: ");
    crate::write_decimal(ap_count as u64);
    crate::serial::write_raw(" APs passed ");
    crate::write_decimal(u64::from(MEMORY_STRESS_ITERATIONS));
    crate::serial::write_raw(" concurrent Box/Vec/KernelStack cycles\n");
    Ok(())
}

fn update_startup_parameters(
    root: u64,
    logical_id: usize,
    apic_id: u8,
    stack_top: u64,
) -> Result<(), &'static str> {
    if root >= ROOT_LIMIT {
        return Err("AP page-table root is outside 32-bit SIPI reach");
    }
    let trampoline = TRAMPOLINE_PHYSICAL.load(Ordering::Acquire);
    let Some(destination) = crate::memory::paging::physical_to_virtual(trampoline) else {
        return Err("SIPI trampoline is outside the HHDM");
    };
    let source_start = core::ptr::addr_of!(ap_trampoline_start) as u64;
    let parameters_symbol = core::ptr::addr_of!(ap_startup_parameters) as u64;
    let Some(parameters_offset) = parameters_symbol.checked_sub(source_start) else {
        return Err("SIPI startup parameter symbol is invalid");
    };
    let parameters = ApStartupParameters {
        cr3: root as u32,
        cr4: read_cr4() as u32,
        stack_top,
        logical_id: logical_id as u32,
        apic_id: u32::from(apic_id),
        entry: ap_entry as *const () as u64,
        nx_enabled: NX_ENABLED.load(Ordering::Relaxed),
        reserved: 0,
    };
    // SAFETY: The BSP owns this parameter block until the target AP publishes
    // its online state after leaving the copied trampoline.
    unsafe {
        core::ptr::write(
            (destination + parameters_offset) as *mut ApStartupParameters,
            parameters,
        );
    }
    Ok(())
}

fn ap_stack_top(logical_id: usize) -> Option<u64> {
    let top = AP_STACK_TOPS[logical_id * AP_STACKS_PER_CPU].load(Ordering::Acquire);
    (top != 0).then_some(top)
}

fn wait_for_ap_state(logical_id: usize, timeout_ticks: u64) -> bool {
    let deadline = crate::time::monotonic_snapshot()
        .pit_ticks
        .saturating_add(timeout_ticks);
    loop {
        match AP_STATES[logical_id].load(Ordering::Acquire) {
            AP_STATE_ONLINE => return true,
            AP_STATE_FAILED => return false,
            _ => {}
        }
        if crate::time::monotonic_snapshot().pit_ticks >= deadline {
            return false;
        }
        enable_interrupts_and_halt();
    }
}

fn wait_for_ipi_count(logical_id: usize, expected: u32, timeout_ticks: u64) -> bool {
    let deadline = crate::time::monotonic_snapshot()
        .pit_ticks
        .saturating_add(timeout_ticks);
    loop {
        let count = IPI_COUNTS[logical_id].load(Ordering::Acquire);
        if count == expected {
            return true;
        }
        if count > expected || crate::time::monotonic_snapshot().pit_ticks >= deadline {
            return false;
        }
        enable_interrupts_and_halt();
    }
}

fn pit_channel_2_delay_us(microseconds: u64) -> bool {
    let Some(count) = microseconds
        .checked_mul(PIT_INPUT_HZ)
        .and_then(|ticks| ticks.checked_add(999_999))
        .map(|ticks| ticks / 1_000_000)
        .filter(|count| (1..=u64::from(u16::MAX)).contains(count))
    else {
        return false;
    };

    let original_speaker = unsafe { inb(PIT_SPEAKER_PORT) };
    unsafe {
        outb(PIT_SPEAKER_PORT, original_speaker & !1);
        outb(PIT_CHANNEL_2_COMMAND, 0xb0);
        outb(PIT_CHANNEL_2_DATA, count as u8);
        outb(PIT_CHANNEL_2_DATA, (count >> 8) as u8);
        outb(PIT_SPEAKER_PORT, (original_speaker | 1) & !2);
    }

    let mut elapsed = false;
    for _ in 0..PIT_DELAY_POLL_LIMIT {
        if unsafe { inb(PIT_SPEAKER_PORT) } & (1 << 5) != 0 {
            elapsed = true;
            break;
        }
        spin_loop();
    }
    unsafe { outb(PIT_SPEAKER_PORT, original_speaker) };
    elapsed
}

unsafe fn outb(port: u16, value: u8) {
    // SAFETY: The caller uses the fixed legacy PIT and speaker-control ports.
    unsafe {
        core::arch::asm!(
            "out dx, al",
            in("dx") port,
            in("al") value,
            options(nomem, nostack, preserves_flags),
        );
    }
}

unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: The caller reads the fixed PIT speaker-control port.
    unsafe {
        core::arch::asm!(
            "in al, dx",
            in("dx") port,
            out("al") value,
            options(nomem, nostack, preserves_flags),
        );
    }
    value
}

fn enable_interrupts_and_halt() {
    // SAFETY: AP resources are fully prepared; the BSP may service normal
    // interrupts while waiting for the next PIT tick or IPI acknowledgement.
    unsafe { core::arch::asm!("sti", "hlt", "cli", options(nomem, nostack)) };
}

pub(super) fn handle_cross_cpu_ipi() {
    let Some(info) = percpu::current() else {
        return;
    };
    let logical_id = info.logical_id as usize;
    if let Some(count) = IPI_COUNTS.get(logical_id) {
        count.fetch_add(1, Ordering::Release);
    }
}

extern "C" fn ap_entry(logical_id: u64, expected_apic_id: u64) -> ! {
    // SAFETY: The trampoline enters with a private guarded stack and interrupts
    // disabled, before this processor is published online.
    unsafe { core::arch::asm!("cli", options(nomem, nostack)) };
    let logical_id = logical_id as usize;
    if logical_id == 0 || logical_id >= MAX_SUPPORTED_CPUS {
        park_failed_ap(logical_id);
    }
    let expected_apic_id = expected_apic_id as u32;
    let Some((processor_uid, recorded_apic_id)) = apic::processor_identity(logical_id) else {
        park_failed_ap(logical_id);
    };
    if AP_STATES[logical_id].load(Ordering::Acquire) != AP_STATE_STARTING {
        park_failed_ap(logical_id);
    }
    if u32::from(recorded_apic_id) != expected_apic_id {
        park_failed_ap(logical_id);
    }

    let mut stack_tops = [0; AP_STACKS_PER_CPU];
    for (stack_index, stack_top) in stack_tops.iter_mut().enumerate() {
        *stack_top =
            AP_STACK_TOPS[logical_id * AP_STACKS_PER_CPU + stack_index].load(Ordering::Acquire);
    }
    if stack_tops.contains(&0)
        || gdt::initialize_application_processor(logical_id, stack_tops).is_err()
    {
        park_failed_ap(logical_id);
    }
    idt::load();
    if apic::initialize_application_processor(processor_uid, recorded_apic_id).is_err() {
        park_failed_ap(logical_id);
    }
    if percpu::initialize_application_processor(logical_id as u32, u32::from(recorded_apic_id))
        .is_err()
    {
        park_failed_ap(logical_id);
    }

    AP_ACTUAL_APIC_IDS[logical_id].store(u32::from(recorded_apic_id), Ordering::Relaxed);
    AP_STATES[logical_id].store(AP_STATE_ONLINE, Ordering::Release);
    let Some((_, bsp_apic_id)) = apic::processor_identity(0) else {
        park_failed_ap(logical_id);
    };
    if apic::send_fixed_ipi(bsp_apic_id, apic::CROSS_CPU_IPI_VECTOR).is_err() {
        park_failed_ap(logical_id);
    }

    loop {
        // SAFETY: APs stay parked until the BSP releases the post-startup
        // allocator stress barrier.
        unsafe { core::arch::asm!("sti", "hlt", options(nomem, nostack)) };
        if MEMORY_STRESS_START.load(Ordering::Acquire) {
            if run_lock_contention_worker(logical_id) && run_allocator_stress(logical_id) {
                MEMORY_STRESS_DONE[logical_id].store(MEMORY_STRESS_ITERATIONS, Ordering::Release);
            } else {
                MEMORY_STRESS_FAILED[logical_id].store(true, Ordering::Release);
            }
            break;
        }
    }

    loop {
        // SAFETY: The AP completed its bounded test and remains parked.
        unsafe { core::arch::asm!("sti", "hlt", options(nomem, nostack)) };
    }
}

fn run_lock_contention_worker(logical_id: usize) -> bool {
    if LOCK_CONTENTION_ABORT.load(Ordering::Acquire) || LOCK_CONTENTION_LOCK.try_lock().is_some() {
        return false;
    }
    LOCK_CONTENTION_OBSERVED[logical_id].store(true, Ordering::Release);
    if LOCK_CONTENTION_ABORT.load(Ordering::Acquire) {
        return false;
    }

    let mut guard = LOCK_CONTENTION_LOCK.lock();
    *guard = guard.wrapping_add(1);
    drop(guard);
    LOCK_CONTENTION_DONE[logical_id].store(true, Ordering::Release);
    true
}

fn run_allocator_stress(logical_id: usize) -> bool {
    let nx_enabled = NX_ENABLED.load(Ordering::Acquire) != 0;
    for iteration in 0..MEMORY_STRESS_ITERATIONS {
        let expected = ((logical_id as u64) << 32) | u64::from(iteration);
        let boxed = Box::new(expected);
        let mut values = Vec::with_capacity(4);
        values.extend_from_slice(&[expected, expected + 1, expected + 2, expected + 3]);

        // SAFETY: The stack is private to this AP and the allocator serializes
        // slot, VMM, and PMM metadata operations.
        let Ok(stack) = (unsafe { stack::allocate_dynamic(AP_STACK_PAGE_COUNT, nx_enabled) })
        else {
            return false;
        };
        let top_probe = stack.top - core::mem::size_of::<u64>() as u64;
        // SAFETY: The address is within this AP's mapped stack and is not shared.
        unsafe { core::ptr::write_volatile(top_probe as *mut u64, expected ^ u64::MAX) };
        // SAFETY: The same stack page remains mapped until the release below.
        let top_valid =
            unsafe { core::ptr::read_volatile(top_probe as *const u64) } == (expected ^ u64::MAX);
        // SAFETY: The allocation is not the AP's active execution stack.
        let release_valid = unsafe { stack::release(stack) }.is_ok();

        if !top_valid
            || !release_valid
            || *boxed != expected
            || values.as_slice() != [expected, expected + 1, expected + 2, expected + 3]
        {
            return false;
        }
    }
    true
}

fn park_failed_ap(logical_id: usize) -> ! {
    if let Some(state) = AP_STATES.get(logical_id) {
        state.store(AP_STATE_FAILED, Ordering::Release);
    }
    loop {
        // SAFETY: A failed AP must never return into an unknown stack/context.
        unsafe { core::arch::asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

fn release_prepared_stacks() -> bool {
    let mut released = true;
    // SAFETY: This helper is called only before INIT/SIPI, while the BSP is
    // the only active processor and no TSS references these stack slots.
    unsafe {
        let stacks = core::ptr::addr_of_mut!(AP_GUARDED_STACKS).cast::<Option<GuardedStack>>();
        for index in (0..MAX_SUPPORTED_CPUS * AP_STACKS_PER_CPU).rev() {
            let slot = stacks.add(index);
            if let Some(stack) = slot.read() {
                if stack::release(stack).is_err() {
                    released = false;
                    continue;
                }
                slot.write(None);
                AP_STACK_TOPS[index].store(0, Ordering::Relaxed);
            }
        }
    }
    AP_COUNT.store(0, Ordering::Relaxed);
    released
}

fn read_cr4() -> u64 {
    let value: u64;
    // SAFETY: This reads the current processor's CR4 at ring 0.
    unsafe { core::arch::asm!("mov {}, cr4", out(reg) value, options(nomem, nostack)) };
    value
}
