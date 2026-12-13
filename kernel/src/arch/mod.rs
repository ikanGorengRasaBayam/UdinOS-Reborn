// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

mod apic;
pub(crate) mod context_switch;
mod gdt;
mod idt;
mod keyboard;
mod mouse;
pub(crate) mod pci;
pub(crate) mod percpu;
mod pic;
mod rtc;
mod smp;
mod stack_switch;

pub(crate) const MAX_SUPPORTED_CPUS: usize = 8;
const TSS_STACK_SLOTS: [usize; 6] = [1, 2, 3, 4, 5, 6];

pub fn init_cpu() {
    gdt::init();
    idt::init();
}

pub(crate) fn logical_cpu_id() -> Option<u32> {
    percpu::current().map(|cpu| cpu.logical_id)
}

pub(crate) fn set_current_rsp0(stack_top: u64) -> bool {
    let Some(logical_id) = logical_cpu_id().and_then(|id| usize::try_from(id).ok()) else {
        return false;
    };
    // SAFETY: Scheduler callers have interrupts disabled and select the current
    // CPU's active stack, which remains mapped for the task's lifetime.
    (unsafe { gdt::set_current_rsp0(logical_id, stack_top) })
        && percpu::set_syscall_kernel_stack_top(stack_top)
}

pub(crate) fn multiprocessor_online() -> bool {
    smp::multiprocessor_online()
}

/// Installs guarded PMM-backed stacks for RSP0 and IST1 through IST5.
///
/// # Safety
/// The caller must initialize the PMM, VMM, GDT, and IDT, keep interrupts
/// disabled, and ensure the bootstrap CPU is the only active processor.
pub(crate) unsafe fn initialize_guarded_exception_stacks(
    nx_enabled: bool,
) -> Result<(), &'static str> {
    let mut stacks: [Option<crate::memory::stack::GuardedStack>; 6] = [None; 6];
    for (index, slot) in TSS_STACK_SLOTS.into_iter().enumerate() {
        // SAFETY: The caller guarantees initialized, serialized PMM/VMM access.
        match unsafe {
            crate::memory::stack::allocate(
                slot,
                crate::memory::stack::TSS_STACK_PAGE_COUNT,
                nx_enabled,
            )
        } {
            Ok(stack) => stacks[index] = Some(stack),
            Err(reason) => {
                if !release_guarded_stacks(&stacks) {
                    return Err("TSS guarded-stack allocation rollback failed");
                }
                return Err(reason);
            }
        }
    }

    let mut stack_tops = [0; 6];
    for (index, stack) in stacks.iter().enumerate() {
        let Some(stack) = stack else {
            if !release_guarded_stacks(&stacks) {
                return Err("TSS guarded-stack setup rollback failed");
            }
            return Err("TSS guarded-stack setup was incomplete");
        };
        stack_tops[index] = stack.top;
    }

    // SAFETY: Every TSS target is a mapped guarded stack and interrupts remain off.
    if !unsafe { gdt::set_stack_tops(stack_tops) } {
        if !release_guarded_stacks(&stacks) {
            return Err("TSS stack-pointer rollback failed");
        }
        return Err("TSS stack-pointer verification failed");
    }

    let Some(page_fault_stack) = stacks[5] else {
        // SAFETY: The static bootstrap stacks remain mapped and are safe fallbacks.
        unsafe { gdt::restore_boot_stack_tops() };
        if !release_guarded_stacks(&stacks) {
            return Err("page-fault stack setup rollback failed");
        }
        return Err("page-fault stack was not allocated");
    };
    let page_fault_guard = page_fault_stack.guard_address;
    if !verify_not_present_write_fault(page_fault_guard) {
        // SAFETY: The static bootstrap stacks remain mapped and are safe fallbacks.
        unsafe { gdt::restore_boot_stack_tops() };
        if !release_guarded_stacks(&stacks) {
            return Err("page-fault IST rollback failed");
        }
        return Err("guarded page-fault IST did not handle its guard fault");
    }

    Ok(())
}

pub fn init_interrupts(rsdp_address: u64, nx_enabled: bool) {
    pic::mask_all();
    let keyboard_ready = match keyboard::initialize() {
        Ok(()) => true,
        Err(reason) => {
            crate::serial::write_raw("PS/2 keyboard unavailable; IRQ1 remains masked: ");
            crate::serial::write_raw(reason);
            crate::serial::write_raw("\n");
            false
        }
    };

    let rtc_ready = match rtc::prepare() {
        Ok(()) => true,
        Err(reason) => {
            crate::serial::write_raw("RTC unavailable; IRQ8 remains masked: ");
            crate::serial::write_raw(reason);
            crate::serial::write_raw("\n");
            false
        }
    };
    if rtc_ready && !rtc::initialize_wall_clock() {
        crate::serial::write_raw("RTC wall clock unavailable or invalid; realtime clock unset\n");
    }

    let mouse_ready = match mouse::initialize() {
        Ok(()) => true,
        Err(reason) => {
            crate::serial::write_raw("PS/2 mouse unavailable; IRQ12 remains masked: ");
            crate::serial::write_raw(reason);
            crate::serial::write_raw("\n");
            false
        }
    };

    let use_pic = match apic::initialize(rsdp_address, keyboard_ready, true, rtc_ready, mouse_ready)
    {
        Ok(()) => false,
        Err(reason) => {
            crate::serial::write_raw("APIC unavailable; using legacy PIC: ");
            crate::serial::write_raw(reason);
            crate::serial::write_raw("\n");
            apic::route_legacy_interrupts_to_pic();
            pic::initialize();
            if keyboard_ready {
                pic::unmask(1);
            }
            pic::unmask(4);
            true
        }
    };

    if rtc_ready {
        if use_pic {
            pic::unmask(8);
        }
        if !rtc::enable() {
            crate::serial::write_raw("RTC periodic IRQ8 could not be enabled\n");
            if use_pic {
                pic::mask(8);
            }
        }
    }
    if mouse_ready {
        if use_pic {
            pic::unmask(12);
        }
        if let Err(reason) = mouse::enable_irq() {
            crate::serial::write_raw("PS/2 mouse IRQ12 could not be enabled: ");
            crate::serial::write_raw(reason);
            crate::serial::write_raw("\n");
            if use_pic {
                pic::mask(12);
            }
            if let Err(cleanup_reason) = mouse::disable_irq() {
                crate::serial::write_raw("PS/2 mouse IRQ12 cleanup failed: ");
                crate::serial::write_raw(cleanup_reason);
                crate::serial::write_raw("\n");
            }
        } else {
            crate::serial::write_raw("PS/2 mouse IRQ12 enabled\n");
        }
    }
    if let Err(reason) = percpu::initialize_bootstrap(apic::current_apic_id()) {
        crate::serial::write_raw("Udin OS (Rust): bootstrap CPU-local initialization failed: ");
        crate::serial::write_raw(reason);
        crate::serial::write_raw("\n");
        crate::halt();
    }
    crate::serial::write_raw("Bootstrap CPU-local GS base/range checks: verified\n");
    if let Err(reason) = smp::prepare(nx_enabled) {
        crate::serial::write_raw("SMP AP stack preparation failed; AP startup disabled: ");
        crate::serial::write_raw(reason);
        crate::serial::write_raw("\n");
    }
    crate::serial::enable_rx_interrupt();
}

pub(crate) fn prepare_ap_trampoline() {
    if let Err(reason) = smp::prepare_trampoline() {
        crate::serial::write_raw("SMP AP trampoline preparation failed; AP startup disabled: ");
        crate::serial::write_raw(reason);
        crate::serial::write_raw("\n");
    }
}

pub(crate) fn start_application_processors() -> Result<usize, &'static str> {
    smp::start_and_verify()
}

/// # Safety
/// The caller must keep interrupts disabled and ensure no other CPU can access
/// PCI configuration or the active page tables concurrently.
pub(crate) unsafe fn initialize_pci(
    rsdp_address: u64,
    memory_map: &[udin_ubp::MemoryMapEntry],
    framebuffer: udin_ubp::FramebufferInfo,
) -> Result<bool, &'static str> {
    // SAFETY: The caller guarantees serialized boot-time access.
    unsafe { pci::initialize(rsdp_address, memory_map, framebuffer) }
}

pub(crate) unsafe fn call_on_stack(
    stack_top: u64,
    argument: u64,
    callback: extern "C" fn(u64) -> !,
) -> ! {
    // SAFETY: The caller guarantees the stack mapping and serialized boot state.
    unsafe { stack_switch::call_on_stack(stack_top, argument, callback) }
}

fn release_guarded_stacks(stacks: &[Option<crate::memory::stack::GuardedStack>; 6]) -> bool {
    let mut released = true;
    for stack in stacks.iter().rev().flatten() {
        // SAFETY: These stacks have not been installed in the TSS or activated.
        if unsafe { crate::memory::stack::release(*stack) }.is_err() {
            released = false;
        }
    }
    released
}

pub fn drain_mouse() {
    mouse::drain();
}

pub fn drain_keyboard(consume_event: impl FnMut(udin_input::KeyEvent)) {
    keyboard::drain(consume_event);
}

pub(crate) fn queue_self_ipi_probe() -> Result<bool, &'static str> {
    apic::queue_self_ipi_probe()
}

pub(crate) fn self_ipi_probe_count() -> u64 {
    apic::self_ipi_count()
}

pub(crate) fn verify_write_protection_fault(address: u64) -> bool {
    idt::verify_write_protection_fault(address)
}

pub(crate) fn verify_not_present_write_fault(address: u64) -> bool {
    idt::verify_not_present_write_fault(address)
}

pub(crate) fn verify_nx_fault(address: u64) -> bool {
    idt::verify_nx_fault(address)
}
