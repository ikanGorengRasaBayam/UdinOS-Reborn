// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use core::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};

const DATA_PORT: u16 = 0x60;
const STATUS_COMMAND_PORT: u16 = 0x64;
const POLL_LIMIT: usize = 100_000;
const OUTPUT_FULL: u8 = 1;
const AUXILIARY_DATA: u8 = 1 << 5;
const AUXILIARY_IRQ_ENABLE: u8 = 1 << 1;
const AUXILIARY_CLOCK_DISABLED: u8 = 1 << 5;
const ACKNOWLEDGE: u8 = 0xfa;
const RX_BUFFER_SIZE: usize = 128;
const RX_BUFFER_MASK: usize = RX_BUFFER_SIZE - 1;

static RX_BUFFER: [AtomicU8; RX_BUFFER_SIZE] = [const { AtomicU8::new(0) }; RX_BUFFER_SIZE];
static RX_HEAD: AtomicUsize = AtomicUsize::new(0);
static RX_TAIL: AtomicUsize = AtomicUsize::new(0);
static RX_DROPPED: AtomicU64 = AtomicU64::new(0);
static PACKET: [AtomicU8; 3] = [const { AtomicU8::new(0) }; 3];
static PACKET_INDEX: AtomicU8 = AtomicU8::new(0);

pub(super) fn initialize() -> Result<(), &'static str> {
    if let Err(reason) = initialize_inner() {
        if disable_auxiliary().is_err() {
            return Err("mouse initialization failed and the auxiliary port could not be disabled");
        }
        return Err(reason);
    }
    Ok(())
}

pub(super) fn enable_irq() -> Result<(), &'static str> {
    let config = read_config()?;
    let enabled_config = (config | AUXILIARY_IRQ_ENABLE) & !AUXILIARY_CLOCK_DISABLED;
    write_config(enabled_config)?;
    if read_config()? & AUXILIARY_IRQ_ENABLE == 0 {
        return Err("8042 did not enable auxiliary IRQ12");
    }
    Ok(())
}

pub(super) fn disable_irq() -> Result<(), &'static str> {
    let config = read_config()? & !AUXILIARY_IRQ_ENABLE;
    write_config(config)?;
    if read_config()? & AUXILIARY_IRQ_ENABLE != 0 {
        return Err("8042 did not disable auxiliary IRQ12");
    }
    Ok(())
}

pub(super) fn handle_irq() {
    let status = inb(STATUS_COMMAND_PORT);
    if status & OUTPUT_FULL == 0 {
        return;
    }
    let byte = inb(DATA_PORT);
    if status & AUXILIARY_DATA != 0 {
        push_byte(byte);
    } else {
        super::keyboard::report_unexpected_byte(byte);
    }
}

pub(super) fn push_byte(byte: u8) {
    let head = RX_HEAD.load(Ordering::Relaxed);
    let next = head.wrapping_add(1) & RX_BUFFER_MASK;
    if next == RX_TAIL.load(Ordering::Acquire) {
        RX_DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    RX_BUFFER[head].store(byte, Ordering::Relaxed);
    RX_HEAD.store(next, Ordering::Release);
}

pub(super) fn drain() {
    let dropped = RX_DROPPED.swap(0, Ordering::Relaxed);
    if dropped != 0 {
        PACKET_INDEX.store(0, Ordering::Relaxed);
        crate::serial::write_raw("PS/2 mouse RX dropped bytes: ");
        crate::write_decimal(dropped);
        crate::serial::write_raw("\n");
    }

    while let Some(byte) = pop_byte() {
        let index = PACKET_INDEX.load(Ordering::Relaxed) as usize;
        if index == 0 {
            if byte & 0x08 == 0 {
                continue;
            }
            PACKET[0].store(byte, Ordering::Relaxed);
            PACKET_INDEX.store(1, Ordering::Relaxed);
            continue;
        }

        PACKET[index].store(byte, Ordering::Relaxed);
        if index == 2 {
            crate::serial::write_raw("PS/2 mouse packet: ");
            for packet_byte in &PACKET {
                crate::write_hex(u64::from(packet_byte.load(Ordering::Relaxed)));
                crate::serial::write_raw(" ");
            }
            crate::serial::write_raw("\n");
            PACKET_INDEX.store(0, Ordering::Relaxed);
        } else {
            PACKET_INDEX.store((index + 1) as u8, Ordering::Relaxed);
        }
    }
}

fn initialize_inner() -> Result<(), &'static str> {
    wait_input_clear()?;
    outb(STATUS_COMMAND_PORT, 0xa7);

    let config = read_config()?;
    let disabled_config = (config & !AUXILIARY_IRQ_ENABLE) | AUXILIARY_CLOCK_DISABLED;
    write_config(disabled_config)?;

    wait_input_clear()?;
    outb(STATUS_COMMAND_PORT, 0xa8);
    let config = read_config()? & !AUXILIARY_IRQ_ENABLE & !AUXILIARY_CLOCK_DISABLED;
    write_config(config)?;

    send_command(0xff)?;
    expect_response(ACKNOWLEDGE, "mouse did not acknowledge reset")?;
    expect_response(0xaa, "mouse self-test failed")?;
    expect_response(0x00, "unsupported PS/2 mouse device ID")?;

    send_command(0xf4)?;
    expect_response(ACKNOWLEDGE, "mouse did not acknowledge data reporting")?;
    Ok(())
}

fn disable_auxiliary() -> Result<(), &'static str> {
    let config = read_config()?;
    write_config((config & !AUXILIARY_IRQ_ENABLE) | AUXILIARY_CLOCK_DISABLED)?;
    wait_input_clear()?;
    outb(STATUS_COMMAND_PORT, 0xa7);
    for _ in 0..POLL_LIMIT {
        if inb(STATUS_COMMAND_PORT) & OUTPUT_FULL == 0 {
            break;
        }
        let _ = inb(DATA_PORT);
    }
    if inb(STATUS_COMMAND_PORT) & OUTPUT_FULL != 0 {
        return Err("8042 output buffer did not drain during mouse cleanup");
    }
    Ok(())
}

fn send_command(command: u8) -> Result<(), &'static str> {
    wait_input_clear()?;
    outb(STATUS_COMMAND_PORT, 0xd4);
    wait_input_clear()?;
    outb(DATA_PORT, command);
    Ok(())
}

fn expect_response(expected: u8, reason: &'static str) -> Result<(), &'static str> {
    if wait_auxiliary_output()? == expected {
        Ok(())
    } else {
        Err(reason)
    }
}

fn wait_auxiliary_output() -> Result<u8, &'static str> {
    for _ in 0..POLL_LIMIT {
        let status = inb(STATUS_COMMAND_PORT);
        if status & OUTPUT_FULL != 0 {
            let byte = inb(DATA_PORT);
            if status & AUXILIARY_DATA != 0 {
                return Ok(byte);
            }
            super::keyboard::report_unexpected_byte(byte);
        }
    }
    Err("8042 auxiliary response timeout")
}

fn read_config() -> Result<u8, &'static str> {
    wait_input_clear()?;
    outb(STATUS_COMMAND_PORT, 0x20);
    for _ in 0..POLL_LIMIT {
        let status = inb(STATUS_COMMAND_PORT);
        if status & OUTPUT_FULL != 0 {
            if status & AUXILIARY_DATA != 0 {
                push_byte(inb(DATA_PORT));
                continue;
            }
            return Ok(inb(DATA_PORT));
        }
    }
    Err("8042 configuration response timeout")
}

fn write_config(config: u8) -> Result<(), &'static str> {
    wait_input_clear()?;
    outb(STATUS_COMMAND_PORT, 0x60);
    wait_input_clear()?;
    outb(DATA_PORT, config);
    Ok(())
}

fn wait_input_clear() -> Result<(), &'static str> {
    for _ in 0..POLL_LIMIT {
        if inb(STATUS_COMMAND_PORT) & 2 == 0 {
            return Ok(());
        }
    }
    Err("8042 input buffer timeout")
}

fn pop_byte() -> Option<u8> {
    let tail = RX_TAIL.load(Ordering::Relaxed);
    if tail == RX_HEAD.load(Ordering::Acquire) {
        return None;
    }
    let byte = RX_BUFFER[tail].load(Ordering::Relaxed);
    RX_TAIL.store(tail.wrapping_add(1) & RX_BUFFER_MASK, Ordering::Release);
    Some(byte)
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
