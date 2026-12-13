// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]
#![feature(alloc_error_handler)]

extern crate alloc;

use core::alloc::Layout;
use core::fmt::Write;
use udin_input::KeyCode;
use udin_terminal::{LineDiscipline, LineInputAction, LineQueueError};
use udin_ubp::UdinBootInfo;

const TTY_LINE_BYTES: usize = 128;
const TTY_QUEUE_LINES: usize = 8;

mod arch;
mod elf;
mod framebuffer;
pub(crate) mod memory;
mod net;
mod random;
mod scheduler;
mod serial;
mod shell;
pub(crate) mod storage;
mod sync;
mod syscall;
mod time;
mod vfs;

#[no_mangle]
#[link_section = ".text._start"]
pub extern "C" fn _start(boot_info: *const UdinBootInfo) -> ! {
    kmain(boot_info)
}

fn kmain(boot_info: *const UdinBootInfo) -> ! {
    unsafe {
        core::arch::asm!("cli", options(nomem, nostack));
    }
    let serial = serial::SerialPort::new(0x3f8);
    if let Err(reason) = serial.init() {
        serial::write_raw("COM1 initialization failed: ");
        serial::write_raw(reason);
        serial::write_raw("\n");
        halt();
    }
    serial::set_writer(serial);
    arch::init_cpu();

    if boot_info.is_null() {
        serial::write_raw("Udin OS (Rust): invalid boot information\n");
        halt();
    }

    // SAFETY: UdinBoot identity-maps boot_info and retains its LoaderData allocation.
    let info = unsafe { &*boot_info };
    if !info.validate() {
        serial::write_raw("Udin OS (Rust): UBP validation failed\n");
        halt();
    }
    // SAFETY: UdinBoot stores the complete map in the adjacent LoaderData
    // allocation and identity-maps it for the lifetime of the kernel.
    let memory_map = unsafe { info.memory_map_entries() };
    let Some(memory_map) = memory_map else {
        serial::write_raw("Udin OS (Rust): invalid UBP memory map\n");
        halt();
    };
    let memory_summary = match udin_ubp::summarize_memory_map(memory_map) {
        Ok(summary) => summary,
        Err(_) => {
            serial::write_raw("Udin OS (Rust): malformed UBP memory map\n");
            halt();
        }
    };
    let mut memory_status = match memory::initialize(memory_map, info.framebuffer) {
        Ok(status) => status,
        Err(memory::MemoryInitError::Physical) => {
            serial::write_raw("Udin OS (Rust): physical memory manager initialization failed\n");
            halt();
        }
        Err(memory::MemoryInitError::NoUsableMemory) => {
            serial::write_raw(
                "Udin OS (Rust): no PMM-usable memory below HHDM; WB capability is required\n",
            );
            halt();
        }
        Err(memory::MemoryInitError::Paging) => {
            serial::write_raw("Udin OS (Rust): virtual memory manager initialization failed\n");
            halt();
        }
        Err(memory::MemoryInitError::Framebuffer) => {
            serial::write_raw("Udin OS (Rust): framebuffer mapping failed validation\n");
            halt();
        }
    };
    // SAFETY: PMM/VMM, GDT, and IDT are initialized; boot remains single-core
    // with interrupts disabled while the TSS stacks are replaced.
    if let Err(reason) =
        unsafe { arch::initialize_guarded_exception_stacks(memory_status.nx_enabled) }
    {
        serial::write_raw("Udin OS (Rust): guarded TSS stack initialization failed: ");
        serial::write_raw(reason);
        serial::write_raw("\n");
        halt();
    }
    // SAFETY: Boot is still single-core and interrupts remain disabled.
    let framebuffer_wc_allowed =
        match unsafe { arch::initialize_pci(info.rsdp_address, memory_map, info.framebuffer) } {
            Ok(allowed) => allowed,
            Err(reason) => {
                serial::write_raw("Udin OS (Rust): PCI MMIO initialization failed: ");
                serial::write_raw(reason);
                serial::write_raw("\n");
                halt();
            }
        };
    if let Err(reason) = storage::virtio_blk::initialize() {
        serial::write_raw("Udin OS (Rust): Virtio block initialization failed: ");
        serial::write_raw(reason);
        serial::write_raw("\n");
        halt();
    }
    match net::initialize() {
        Ok(true) => {}
        Ok(false) => {}
        Err(reason) => {
            serial::write_raw("Virtio-Net unavailable; continuing boot: ");
            serial::write_raw(reason);
            serial::write_raw("\n");
        }
    }
    if let Err(reason) = net::socket_pool_self_test() {
        serial::write_raw("Udin OS (Rust): socket pool self-test failed: ");
        serial::write_raw(reason);
        serial::write_raw("\n");
        halt();
    }
    serial::write_raw(
        "Socket pool self-test: 32 UDP/TCP slots, generations, close recovery, PMM baseline verified\n",
    );
    let framebuffer_wc_enabled = if memory_status.framebuffer_mapped && framebuffer_wc_allowed {
        // SAFETY: The framebuffer was mapped UC during memory initialization;
        // PCI setup is complete and boot remains serialized with interrupts off.
        match unsafe {
            memory::paging::try_enable_framebuffer_write_combining(info.framebuffer, memory_map)
        } {
            Ok(enabled) => enabled,
            Err(_) => {
                serial::write_raw("Udin OS (Rust): framebuffer cache policy update failed\n");
                halt();
            }
        }
    } else {
        false
    };
    arch::init_interrupts(info.rsdp_address, memory_status.nx_enabled);
    if let Err(reason) = syscall::initialize() {
        serial::write_raw("Udin OS (Rust): syscall initialization failed: ");
        serial::write_raw(reason);
        serial::write_raw("\n");
        halt();
    }
    serial::write_raw("UdinSys ABI v1: SYSCALL MSRs configured\n");
    // SAFETY: PMM/VMM and interrupt routing are initialized, APs remain parked,
    // and interrupts are still disabled while the heap reserves its backing.
    if unsafe { memory::heap::initialize(memory_status.nx_enabled) }.is_err() {
        serial::write_raw("Udin OS (Rust): guarded kernel heap initialization failed\n");
        halt();
    }
    let framebuffer_shadow_error = if memory_status.framebuffer_mapped {
        // SAFETY: The PMM and bounded heap are initialized, APs remain parked,
        // and the sole renderer has not yet been published.
        unsafe { framebuffer::initialize_shadow(info.framebuffer) }.err()
    } else {
        None
    };
    let framebuffer_render_error = if let Some(reason) = framebuffer_shadow_error {
        Some(reason)
    } else if memory_status.framebuffer_mapped {
        // SAFETY: The framebuffer's existing MMIO cache policy is unchanged;
        // splash rendering targets the WB shadow allocated above.
        match unsafe { framebuffer::render_boot_splash(info.framebuffer) } {
            Ok(()) => None,
            Err(reason) => Some(reason),
        }
    } else {
        None
    };
    // SAFETY: Boot remains single-core with interrupts disabled; the IDT and
    // page-fault recovery path are already initialized.
    let stack = match unsafe {
        memory::stack::allocate(
            memory::stack::BOOTSTRAP_STACK_SLOT,
            memory::stack::BOOTSTRAP_STACK_PAGE_COUNT,
            memory_status.nx_enabled,
        )
    } {
        Ok(stack) => stack,
        Err(reason) => {
            serial::write_raw("Udin OS (Rust): kernel stack initialization failed: ");
            serial::write_raw(reason);
            serial::write_raw("\n");
            halt();
        }
    };
    let stack_top = stack.top;
    if let Err(reason) = scheduler::initialize_idle(stack) {
        serial::write_raw("Udin OS (Rust): scheduler idle-thread setup failed: ");
        serial::write_raw(reason);
        serial::write_raw("\n");
        halt();
    }
    // SAFETY: Interrupts remain disabled and PMM access is still single-core.
    memory_status.available_pages = unsafe { memory::available_pages() };

    serial::write_raw("Udin OS (Rust) booting\n");
    serial::write_raw("UBP v1 validated\n");
    serial::write_raw("Kernel higher-half entry: ");
    write_hex(info.kernel_virtual_entry);
    serial::write_raw("\nKernel physical base: ");
    write_hex(info.kernel_physical_base);
    serial::write_raw("\nMemory map entries: ");
    write_decimal(memory_summary.entry_count);
    serial::write_raw("\nConventional memory regions: ");
    write_decimal(memory_summary.conventional_region_count);
    serial::write_raw("\nConventional memory: ");
    write_decimal(memory_summary.conventional_bytes / (1024 * 1024));
    serial::write_raw(" MiB");
    serial::write_raw("\nPMM available frames: ");
    write_decimal(memory_status.available_pages);
    serial::write_raw("\nReclaimed UEFI boot-services frames: ");
    write_decimal(memory_status.reclaimed_boot_services_pages);
    serial::write_raw("\nPMM candidate pages without WB capability: ");
    write_decimal(memory_status.pmm_candidate_pages_without_wb);
    serial::write_raw(" (excluded)");
    serial::write_raw("\nNXE: ");
    serial::write_raw(if memory_status.nx_enabled {
        "enabled"
    } else {
        "unsupported"
    });
    serial::write_raw("\nCR0.WP: enabled");
    serial::write_raw("\nCR0.WP fault: verified");
    serial::write_raw("\nHigher-half .text/.rodata read-only: verified");
    serial::write_raw("\nHigher-half .data writable: verified");
    serial::write_raw("\nHigher-half .data NX: ");
    serial::write_raw(if memory_status.nx_enabled {
        "verified"
    } else {
        "unsupported"
    });
    serial::write_raw("\nNX instruction fault: ");
    serial::write_raw(if memory_status.nx_enabled {
        "verified"
    } else {
        "unsupported"
    });
    serial::write_raw("\nHHDM 512 GiB direct map: verified");
    serial::write_raw("\nVMM 1 GiB/2 MiB split: verified");
    serial::write_raw("\nVMM 4 KiB mapping: verified");
    serial::write_raw("\nVMM page-table allocation rollback: verified");
    serial::write_raw("\nVMM mapping collision rollback: verified");
    serial::write_raw("\nVMM guard-page reservation/fault: verified");
    serial::write_raw("\nTSS RSP0/IST1-5 guarded stacks: installed; PF IST guard: verified");
    if memory_status.framebuffer_mapped {
        serial::write_raw("\nFramebuffer GOP: ");
        write_decimal(info.framebuffer.width as u64);
        serial::write_raw("x");
        write_decimal(info.framebuffer.height as u64);
        serial::write_raw(", stride ");
        write_decimal(info.framebuffer.pixels_per_scan_line as u64);
        serial::write_raw(", base ");
        write_hex(info.framebuffer.base);
        serial::write_raw(", size ");
        write_decimal(info.framebuffer.size);
        serial::write_raw(" bytes, format ");
        write_decimal(u64::from(info.framebuffer.pixel_format));
        serial::write_raw("\nFramebuffer initial UC aliases: verified");
        serial::write_raw("\nFramebuffer cache policy: ");
        serial::write_raw(if framebuffer_wc_enabled {
            "WC (PAT aliases verified)"
        } else if !framebuffer_wc_allowed {
            "UC (overlaps non-prefetchable PCI BAR)"
        } else {
            "UC (WC not advertised or PAT unavailable)"
        });
        if let Some(reason) = framebuffer_render_error {
            serial::write_raw("\nFramebuffer boot splash failed: ");
            serial::write_raw(reason);
        } else {
            serial::write_raw("\nFramebuffer boot splash: rendered");
            if memory_status.framebuffer_mapped && framebuffer_shadow_error.is_none() {
                serial::write_raw(
                    "\nFramebuffer shadow buffer: WB PMM backing, dirty 64-bit flush verified",
                );
            }
        }
        serial::write_raw("\n");
    } else if info.flags & udin_ubp::UBP_FLAG_FRAMEBUFFER_UNSUPPORTED != 0 {
        serial::write_raw("\nFramebuffer GOP: unavailable or unsupported mode\n");
    } else {
        serial::write_raw("\nFramebuffer GOP: unavailable\n");
    }
    let mut framebuffer_console_ready = false;
    if memory_status.framebuffer_mapped {
        // SAFETY: Memory initialization verified the UC HHDM mapping and interrupts remain disabled.
        match unsafe { framebuffer::initialize_text_console(info.framebuffer) } {
            Ok(()) => {
                framebuffer_console_ready = true;
                serial::write_raw("Framebuffer text console: ready\n");
            }
            Err(reason) => {
                serial::write_raw("Framebuffer text console unavailable: ");
                serial::write_raw(reason);
                serial::write_raw("\n");
            }
        }
    }
    serial::write_raw("Kernel execution stack: 65536 bytes, guard page fault: verified\n");
    // SAFETY: The stack was mapped and probed above; interrupts are disabled,
    // and this callback enters the non-returning idle loop.
    unsafe {
        arch::call_on_stack(
            stack_top,
            u64::from(framebuffer_console_ready as u8),
            idle_on_kernel_stack,
        )
    }
}

fn write_decimal(mut value: u64) {
    let mut digits = [0u8; 20];
    let mut length = 0usize;
    if value == 0 {
        digits[0] = b'0';
        length = 1;
    } else {
        while value != 0 {
            digits[length] = b'0' + (value % 10) as u8;
            value /= 10;
            length += 1;
        }
    }
    let mut reversed = [0u8; 20];
    for index in 0..length {
        reversed[index] = digits[length - index - 1];
    }
    // SAFETY: length digits are initialized and within the 20-byte stack array.
    let text = unsafe { core::str::from_utf8_unchecked(&reversed[..length]) };
    serial::write_raw(text);
}

pub fn write_hex(value: u64) {
    serial::write_raw("0x");
    let mut digits = [0u8; 16];
    for index in 0..16usize {
        let digit = (value >> (60 - index * 4)) & 0xf;
        digits[index] = match digit {
            0..=9 => b'0' + digit as u8,
            _ => b'a' + (digit - 10) as u8,
        };
    }
    // SAFETY: digits contains exactly 16 initialized ASCII nibbles.
    let text = unsafe { core::str::from_utf8_unchecked(&digits) };
    serial::write_raw(text);
}

fn halt() -> ! {
    loop {
        // SAFETY: CLI and HLT place the bootstrap CPU in a deterministic idle state.
        unsafe {
            core::arch::asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}

#[alloc_error_handler]
fn allocation_error(layout: Layout) -> ! {
    serial::write_raw("Udin OS (Rust): allocation failed; requested bytes: ");
    write_decimal(layout.size() as u64);
    serial::write_raw("\n");
    halt()
}

fn echo_console_byte(framebuffer_console_ready: &mut bool, byte: u8) {
    if !*framebuffer_console_ready {
        return;
    }
    // SAFETY: This helper runs on the sole console consumer with interrupts disabled.
    if let Err(reason) = unsafe { framebuffer::write_console_byte(byte) } {
        serial::write_raw("Framebuffer text console stopped: ");
        serial::write_raw(reason);
        serial::write_raw("\n");
        *framebuffer_console_ready = false;
    }
}

fn echo_console_text(framebuffer_console_ready: &mut bool, text: &str) {
    if !*framebuffer_console_ready {
        return;
    }
    // SAFETY: This helper runs on the sole console consumer with interrupts disabled.
    if let Err(reason) = unsafe { framebuffer::write_console_bytes(text.as_bytes()) } {
        serial::write_raw("Framebuffer text console stopped: ");
        serial::write_raw(reason);
        serial::write_raw("\n");
        *framebuffer_console_ready = false;
    }
}

fn flush_framebuffer_console(framebuffer_console_ready: &mut bool) {
    if !*framebuffer_console_ready {
        return;
    }
    // SAFETY: The BSP owns the console state; the flush temporarily enables
    // interrupts while copying MMIO without holding any allocator/console lock.
    if let Err(reason) = unsafe { framebuffer::flush_console() } {
        serial::write_raw("Framebuffer console flush failed: ");
        serial::write_raw(reason);
        serial::write_raw("\n");
        *framebuffer_console_ready = false;
    }
}

fn drain_tty_lines(
    tty: &mut LineDiscipline<TTY_LINE_BYTES, TTY_QUEUE_LINES>,
    output: &mut [u8; TTY_LINE_BYTES],
    framebuffer_console_ready: &mut bool,
) {
    loop {
        match tty.pop_line(output) {
            Ok(Some(length)) => match core::str::from_utf8(&output[..length]) {
                Ok(line) => {
                    if !vfs::push_canonical_line(&output[..length]) {
                        serial::write_raw("TTY canonical input queue full; submitted line unavailable to /dev/tty\n");
                    }
                    if !scheduler::user_shell_active() {
                        shell::execute_line(line, framebuffer_console_ready);
                    }
                }
                Err(_) => serial::write_raw("TTY line submission contains invalid UTF-8\n"),
            },
            Ok(None) => return,
            Err(LineQueueError::OutputTooSmall { required }) => {
                serial::write_raw("TTY output buffer too small; required bytes: ");
                write_decimal(required as u64);
                serial::write_raw("\n");
                return;
            }
        }
    }
}

extern "C" fn idle_on_kernel_stack(framebuffer_console_ready: u64) -> ! {
    // SAFETY: Execution is on the permanent higher-half stack, all boot-info
    // and ACPI accesses are complete, and interrupts remain disabled.
    if let Err(reason) = unsafe { memory::paging::remove_identity_map() } {
        serial::write_raw("Udin OS (Rust): identity-map transition failed: ");
        serial::write_raw(reason);
        serial::write_raw("\n");
        halt();
    }
    serial::write_raw("Identity map removed; HHDM/VMM access and non-present fault verified\n");
    arch::prepare_ap_trampoline();
    // SAFETY: The BSP owns this dynamic stack slot before AP startup, after all
    // fixed AP stack slots have been assigned.
    if let Err(reason) =
        unsafe { memory::stack::verify_dynamic_allocator(memory::paging::nx_enabled()) }
    {
        serial::write_raw("Udin OS (Rust): dynamic kernel-stack probe failed: ");
        serial::write_raw(reason);
        serial::write_raw("\n");
        halt();
    }
    serial::write_raw(
        "Dynamic KernelStack: guard #PF, bottom/top access, and aligned top verified\n",
    );
    serial::write_raw("Kernel idle loop: running on allocated stack\n");
    if sync::verify_interrupt_spin_lock() {
        serial::write_raw("IRQ spinlock IF/RAII probe: verified\n");
    } else {
        serial::write_raw("Udin OS (Rust): IRQ spinlock IF/RAII probe failed\n");
        halt();
    }
    if sync::verify_lock_hierarchy() {
        serial::write_raw(
            "Memory lock hierarchy KStack->VFS->TTY->Net->Heap->VMM->PMM: verified\n",
        );
    } else {
        serial::write_raw("Udin OS (Rust): memory lock hierarchy probe failed\n");
        halt();
    }
    idle(framebuffer_console_ready != 0)
}

fn idle(mut framebuffer_console_ready: bool) -> ! {
    let mut tty = LineDiscipline::<TTY_LINE_BYTES, TTY_QUEUE_LINES>::new();
    let mut submitted_line = [0; TTY_LINE_BYTES];
    let mut monotonic_clock_reported = false;
    let mut self_ipi_probe_queued = false;
    let mut self_ipi_probe_reported = false;
    let mut self_ipi_probe_deadline = 0;
    let mut smp_start_reported = false;
    let mut scheduler_probe_reported = false;
    let mut storage_probe_reported = false;
    loop {
        // SAFETY: CLI prevents interrupt handlers from interleaving serial output.
        unsafe {
            core::arch::asm!("cli", options(nomem, nostack));
        }
        let clock = time::monotonic_snapshot();
        if !smp_start_reported && clock.pit_ticks >= 10 {
            smp_start_reported = true;
            if let Err(reason) = arch::start_application_processors() {
                serial::write_raw("SMP startup incomplete; APs remain parked: ");
                serial::write_raw(reason);
                serial::write_raw("\n");
            }
        }
        if smp_start_reported && !scheduler_probe_reported {
            scheduler_probe_reported = true;
            if let Err(reason) = scheduler::run_boot_probe() {
                serial::write_raw("Udin OS (Rust): cooperative scheduler probe failed: ");
                serial::write_raw(reason);
                serial::write_raw("\n");
                halt();
            }
            serial::write_raw(
                "Cooperative scheduler BSP: 3 kernel threads yielded, exited, and were reaped; registers/stacks/heap verified\n",
            );
            if let Err(reason) = scheduler::run_preemptive_boot_probe() {
                serial::write_raw("Udin OS (Rust): preemptive scheduler probe failed: ");
                serial::write_raw(reason);
                serial::write_raw("\n");
                halt();
            }
            serial::write_raw(
                "Preemptive scheduler BSP: CPU-bound threads shared timer slices; sleep/wait queues passed; resources reaped\n",
            );
            if let Err(reason) = scheduler::run_process_boot_probe() {
                serial::write_raw("Udin OS (Rust): process lifecycle probe failed: ");
                serial::write_raw(reason);
                serial::write_raw("\n");
                halt();
            }
            storage_probe_reported = true;
            if let Err(reason) = storage::virtio_blk::test_probe() {
                serial::write_raw("Udin OS (Rust): Virtio storage probe failed: ");
                serial::write_raw(reason);
                serial::write_raw("\n");
                halt();
            }
            serial::write_raw(
                "Virtio block GPT: UdinFS persistence/remount, consistency, and slice bounds verified\n",
            );
            if let Err(reason) = vfs::initialize() {
                serial::write_raw("Udin OS (Rust): VFS initialization failed: ");
                serial::write_raw(reason);
                serial::write_raw("\n");
                halt();
            }
            serial::write_raw("VFS: UdinFS root and /dev mounts installed\n");
            if let Err(reason) = scheduler::run_user_boot_probe() {
                serial::write_raw("Udin OS (Rust): Ring 3 syscall probe failed: ");
                serial::write_raw(reason);
                serial::write_raw("\n");
                halt();
            }
            serial::write_raw(
                "Ring 3 ELF64 v1: valid load, user write, fault isolation, and teardown verified\n",
            );
            serial::write_raw(
                "Ring 3 mmap/munmap: anonymous RW mapping, post-unmap fault, and teardown verified\n",
            );
            serial::write_raw(
                "Ring 3 pipe/waitpid: cross-process IPC and process synchronization verified\n",
            );
            serial::write_raw(
                "Ring 3 VFS: mkdir/open/write/lseek/read/stat, /dev devices, errno validation, unlink, descriptor cleanup, and consistency verified\n",
            );
            serial::write_raw("User stack NX: ");
            serial::write_raw(if memory::paging::nx_enabled() {
                "enforced"
            } else {
                "unsupported by CPU"
            });
            serial::write_raw("\n");
            serial::write_raw(
                "Process lifecycle BSP: repeated spawn/preempt/sleep/panic-exit/join cycles reaped all resources\n",
            );
            match scheduler::launch_init() {
                Ok(process_id) => {
                    serial::write_raw("UdinOS: launched /sbin/init as PID 1 (");
                    write_decimal(process_id.as_u64());
                    serial::write_raw(")\n");
                }
                Err(reason) => {
                    serial::write_raw("UdinOS: unable to launch /sbin/init: ");
                    serial::write_raw(reason);
                    serial::write_raw("; entering diagnostic fallback\n");
                    if !vfs::queue_console_output(
                        "UdinOS: unable to launch /sbin/init; kernel diagnostic fallback is active\n",
                    ) {
                        serial::write_raw(
                            "UdinOS: framebuffer diagnostic queue full; fallback message is COM1-only\n",
                        );
                    }
                }
            }
        }
        if scheduler_probe_reported
            && !storage_probe_reported
            && storage::virtio_blk::is_initialized()
        {
            storage_probe_reported = true;
            if let Err(reason) = storage::virtio_blk::test_probe() {
                serial::write_raw("Udin OS (Rust): Virtio storage probe failed: ");
                serial::write_raw(reason);
                serial::write_raw("\n");
                halt();
            }
            serial::write_raw(
                "Virtio block GPT: UdinFS persistence/remount, consistency, and slice bounds verified\n",
            );
            if let Err(reason) = vfs::initialize() {
                serial::write_raw("Udin OS (Rust): VFS initialization failed: ");
                serial::write_raw(reason);
                serial::write_raw("\n");
                halt();
            }
            serial::write_raw("VFS: UdinFS root and /dev mounts installed\n");
        }
        if !self_ipi_probe_queued && !self_ipi_probe_reported {
            match arch::queue_self_ipi_probe() {
                Ok(true) => {
                    self_ipi_probe_queued = true;
                    self_ipi_probe_deadline = clock.pit_ticks.saturating_add(100);
                }
                Ok(false) => {
                    self_ipi_probe_reported = true;
                    serial::write_raw("Local APIC self-IPI: skipped (PIC fallback)\n");
                }
                Err(reason) => {
                    self_ipi_probe_reported = true;
                    serial::write_raw("Local APIC self-IPI: failed to queue: ");
                    serial::write_raw(reason);
                    serial::write_raw("\n");
                }
            }
        }
        if self_ipi_probe_queued && !self_ipi_probe_reported {
            let delivered = arch::self_ipi_probe_count();
            if delivered == 1 {
                self_ipi_probe_reported = true;
                serial::write_raw("Local APIC self-IPI: delivered exactly once\n");
            } else if delivered > 1 {
                self_ipi_probe_reported = true;
                serial::write_raw("Local APIC self-IPI: failed (duplicate delivery)\n");
            } else if clock.pit_ticks >= self_ipi_probe_deadline {
                self_ipi_probe_reported = true;
                serial::write_raw("Local APIC self-IPI: failed (delivery timeout)\n");
            }
        }
        if !monotonic_clock_reported && clock.pit_ticks >= 100 {
            serial::write_raw("Monotonic PIT clock: ");
            write_decimal(clock.pit_ticks);
            serial::write_raw(" ticks, uptime ");
            write_decimal(clock.milliseconds);
            serial::write_raw(" ms\n");
            monotonic_clock_reported = true;
        }
        arch::drain_keyboard(|event| {
            if event.pressed && framebuffer_console_ready {
                let scroll_up = match event.key {
                    KeyCode::PageUp => Some(true),
                    KeyCode::PageDown => Some(false),
                    _ => None,
                };
                if let Some(scroll_up) = scroll_up {
                    // SAFETY: This callback runs on the sole console consumer with interrupts disabled.
                    if let Err(reason) = unsafe { framebuffer::scroll_console(scroll_up) } {
                        serial::write_raw("Framebuffer text console stopped: ");
                        serial::write_raw(reason);
                        serial::write_raw("\n");
                        framebuffer_console_ready = false;
                    }
                }
            }
            if let Some(byte) = event.text {
                match tty.feed(byte) {
                    LineInputAction::Ignored => {}
                    LineInputAction::Echo(byte) => {
                        echo_console_byte(&mut framebuffer_console_ready, byte);
                    }
                    LineInputAction::Submitted => {
                        echo_console_byte(&mut framebuffer_console_ready, b'\n');
                        drain_tty_lines(
                            &mut tty,
                            &mut submitted_line,
                            &mut framebuffer_console_ready,
                        );
                        if !scheduler::user_shell_active() {
                            echo_console_text(&mut framebuffer_console_ready, "> ");
                        }
                    }
                    LineInputAction::EndOfFile => {
                        vfs::push_canonical_eof();
                        if scheduler::user_shell_active() {
                            echo_console_text(&mut framebuffer_console_ready, "^D\n");
                        } else {
                            echo_console_text(&mut framebuffer_console_ready, "^D\n> ");
                        }
                    }
                    LineInputAction::LineFull => {
                        serial::write_raw("TTY input line full; maximum bytes: ");
                        write_decimal(TTY_LINE_BYTES as u64);
                        serial::write_raw("\n");
                    }
                    LineInputAction::QueueFull => {
                        serial::write_raw("TTY submission queue full; edit line retained\n");
                    }
                }
            }
        });
        flush_framebuffer_console(&mut framebuffer_console_ready);
        vfs::flush_console_output(framebuffer_console_ready);
        net::poll();
        arch::drain_mouse();
        serial::drain_rx();
        // SAFETY: STI;HLT atomically re-enables interrupts and sleeps until an IRQ.
        unsafe {
            core::arch::asm!("sti", "hlt", options(nomem, nostack));
        }
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let _ = writeln!(serial::writer(), "PANIC: {}", info);
    let _ = writeln!(serial::writer(), "PANIC MESSAGE: {}", info.message());
    if let Err(reason) = scheduler::abort_panicking_thread() {
        serial::write_raw("Udin OS (Rust): panic is not recoverable in this context: ");
        serial::write_raw(reason);
        serial::write_raw("\n");
    }
    halt()
}
