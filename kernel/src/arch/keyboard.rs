// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use core::fmt::Write;
use udin_input::{KeyEvent, KeyboardDecoder, ScancodeQueue};

const DATA_PORT: u16 = 0x60;
const STATUS_COMMAND_PORT: u16 = 0x64;
const POLL_LIMIT: usize = 100_000;

static SCANCODES: ScancodeQueue = ScancodeQueue::new();
static mut DECODER: KeyboardDecoder = KeyboardDecoder::new();

pub(super) fn initialize() -> Result<(), &'static str> {
    wait_input_clear()?;
    outb(STATUS_COMMAND_PORT, 0xa7);
    wait_input_clear()?;
    outb(STATUS_COMMAND_PORT, 0xad);

    for _ in 0..POLL_LIMIT {
        if inb(STATUS_COMMAND_PORT) & 1 == 0 {
            break;
        }
        let _ = inb(DATA_PORT);
    }
    if inb(STATUS_COMMAND_PORT) & 1 != 0 {
        return Err("8042 output buffer did not drain");
    }

    wait_input_clear()?;
    outb(STATUS_COMMAND_PORT, 0x20);
    wait_output_full()?;
    let config = (inb(DATA_PORT) & !0x13) | 0x60;
    write_config(config)?;
    wait_input_clear()?;
    outb(STATUS_COMMAND_PORT, 0x20);
    wait_output_full()?;
    if inb(DATA_PORT) & 0x40 == 0 {
        return Err("8042 scan-code translation could not be enabled");
    }

    wait_input_clear()?;
    outb(STATUS_COMMAND_PORT, 0xae);
    wait_input_clear()?;
    outb(DATA_PORT, 0xf4);
    wait_output_full()?;
    if inb(DATA_PORT) != 0xfa {
        return Err("keyboard did not acknowledge scan enable");
    }
    write_config(config | 1)?;
    // SAFETY: Initialization runs once with interrupts disabled, before IRQ1 is enabled.
    unsafe {
        (*core::ptr::addr_of_mut!(DECODER)).reset();
    }
    Ok(())
}

pub(super) fn handle_irq() {
    let status = inb(STATUS_COMMAND_PORT);
    if status & 1 == 0 {
        return;
    }
    let scancode = inb(DATA_PORT);
    if status & (1 << 5) != 0 {
        super::mouse::push_byte(scancode);
        return;
    }
    let _ = SCANCODES.push(scancode);
}

pub(super) fn report_unexpected_byte(byte: u8) {
    crate::serial::write_raw("PS/2 unexpected keyboard-channel byte: ");
    crate::write_hex(u64::from(byte));
    crate::serial::write_raw("\n");
}

pub(super) fn drain(mut consume_event: impl FnMut(KeyEvent)) {
    let dropped = SCANCODES.take_dropped();
    if dropped != 0 {
        // SAFETY: The consumer runs on the bootstrap CPU with interrupts disabled.
        unsafe {
            (*core::ptr::addr_of_mut!(DECODER)).reset();
        }
        crate::serial::write_raw("PS/2 keyboard scancodes dropped; decoder reset: ");
        crate::write_decimal(dropped);
        crate::serial::write_raw("\n");
    }

    while let Some(scancode) = SCANCODES.pop() {
        // SAFETY: The bootstrap CPU is the sole decoder consumer; IRQ1 only enqueues bytes.
        let event = unsafe { (*core::ptr::addr_of_mut!(DECODER)).feed(scancode) };
        if let Some(event) = event {
            report_event(event);
            consume_event(event);
        }
    }
}

fn report_event(event: KeyEvent) {
    let writer = crate::serial::writer();
    let _ = write!(
        writer,
        "PS/2 key event: {:?} {}",
        event.key,
        if event.pressed { "down" } else { "up" }
    );
    if event.repeat {
        let _ = write!(writer, " repeat");
    }
    let modifiers = event.modifiers;
    let _ = write!(
        writer,
        " [shift={} ctrl={} alt={} caps={} num={}]",
        modifiers.shift, modifiers.control, modifiers.alt, modifiers.caps_lock, modifiers.num_lock
    );
    if let Some(text) = event.text {
        let _ = write!(writer, " text=0x{:02x}", text);
    }
    let _ = writeln!(writer);
}

fn wait_input_clear() -> Result<(), &'static str> {
    for _ in 0..POLL_LIMIT {
        if inb(STATUS_COMMAND_PORT) & 2 == 0 {
            return Ok(());
        }
    }
    Err("8042 input buffer timeout")
}

fn wait_output_full() -> Result<(), &'static str> {
    for _ in 0..POLL_LIMIT {
        if inb(STATUS_COMMAND_PORT) & 1 != 0 {
            return Ok(());
        }
    }
    Err("8042 response timeout")
}

fn write_config(config: u8) -> Result<(), &'static str> {
    wait_input_clear()?;
    outb(STATUS_COMMAND_PORT, 0x60);
    wait_input_clear()?;
    outb(DATA_PORT, config);
    Ok(())
}

fn outb(port: u16, value: u8) {
    // SAFETY: The 8042 controller uses fixed legacy x86 I/O ports.
    unsafe {
        core::arch::asm!(
            "out dx, al",
            in("dx") port,
            in("al") value,
            options(nomem, nostack, preserves_flags),
        );
    }
}

fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: The 8042 controller uses fixed legacy x86 I/O ports.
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
