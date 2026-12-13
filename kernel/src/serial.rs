// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};

const COM1: u16 = 0x3f8;
const RX_BUFFER_SIZE: usize = 128;
const RX_BUFFER_MASK: usize = RX_BUFFER_SIZE - 1;

static RX_BUFFER: [AtomicU8; RX_BUFFER_SIZE] = [const { AtomicU8::new(0) }; RX_BUFFER_SIZE];
static RX_HEAD: AtomicUsize = AtomicUsize::new(0);
static RX_TAIL: AtomicUsize = AtomicUsize::new(0);
static RX_DROPPED: AtomicU64 = AtomicU64::new(0);
static RX_LINE_ERRORS: AtomicU64 = AtomicU64::new(0);
static RX_UNEXPECTED_IRQS: AtomicU64 = AtomicU64::new(0);
static UART_READY: AtomicBool = AtomicBool::new(false);

pub struct SerialPort {
    port: u16,
}

impl SerialPort {
    pub const fn new(port: u16) -> Self {
        Self { port }
    }

    pub fn init(&self) -> Result<(), &'static str> {
        outb(self.port + 1, 0x00);
        outb(self.port + 3, 0x80);
        outb(self.port, 0x03);
        outb(self.port + 1, 0x00);
        outb(self.port + 3, 0x03);
        outb(self.port + 2, 0xc7);
        outb(self.port + 4, 0x0b);
        outb(self.port + 4, 0x1e);
        outb(self.port, 0xae);
        let loopback = inb(self.port);
        outb(self.port + 4, 0x0b);
        if loopback != 0xae {
            return Err("COM1 loopback test failed");
        }
        Ok(())
    }
}

impl Write for SerialPort {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if byte == b'\n' {
                write_byte(self.port, b'\r');
            }
            write_byte(self.port, byte);
        }
        Ok(())
    }
}

pub fn write_raw(s: &str) {
    let wait_for_transmitter = UART_READY.load(Ordering::Acquire);
    for byte in s.bytes() {
        if byte == b'\n' {
            transmit_raw_byte(b'\r', wait_for_transmitter);
        }
        transmit_raw_byte(byte, wait_for_transmitter);
    }
}

pub fn write_bytes(bytes: &[u8]) {
    let wait_for_transmitter = UART_READY.load(Ordering::Acquire);
    for byte in bytes.iter().copied() {
        if byte == b'\n' {
            transmit_raw_byte(b'\r', wait_for_transmitter);
        }
        transmit_raw_byte(byte, wait_for_transmitter);
    }
}

fn transmit_raw_byte(value: u8, wait_for_transmitter: bool) {
    if wait_for_transmitter {
        write_byte(COM1, value);
    } else {
        outb(COM1, value);
    }
}

pub fn enable_rx_interrupt() {
    for _ in 0..256 {
        if inb(COM1 + 5) & 1 == 0 {
            break;
        }
        let _ = inb(COM1);
    }
    outb(COM1 + 1, 0x01);
}

pub fn handle_rx_interrupt() {
    for _ in 0..32 {
        let interrupt_id = inb(COM1 + 2);
        if interrupt_id & 1 != 0 {
            return;
        }
        match interrupt_id & 0x0e {
            0x04 | 0x0c => {
                for _ in 0..256 {
                    let line_status = inb(COM1 + 5);
                    if line_status & 0x1e != 0 {
                        RX_LINE_ERRORS.fetch_add(1, Ordering::Relaxed);
                    }
                    if line_status & 1 == 0 {
                        break;
                    }
                    push_rx(inb(COM1));
                }
            }
            0x06 => {
                if inb(COM1 + 5) & 1 != 0 {
                    push_rx(inb(COM1));
                }
                RX_LINE_ERRORS.fetch_add(1, Ordering::Relaxed);
            }
            0x00 => {
                let _ = inb(COM1 + 6);
            }
            _ => {
                RX_UNEXPECTED_IRQS.fetch_add(1, Ordering::Relaxed);
                outb(COM1 + 1, 0);
                return;
            }
        }
    }
}

pub fn drain_rx() {
    let dropped = RX_DROPPED.swap(0, Ordering::Relaxed);
    if dropped != 0 {
        write_raw("COM1 RX dropped bytes: ");
        crate::write_decimal(dropped);
        write_raw("\n");
    }
    let line_errors = RX_LINE_ERRORS.swap(0, Ordering::Relaxed);
    if line_errors != 0 {
        write_raw("COM1 RX line errors: ");
        crate::write_decimal(line_errors);
        write_raw("\n");
    }
    let unexpected = RX_UNEXPECTED_IRQS.swap(0, Ordering::Relaxed);
    if unexpected != 0 {
        write_raw("COM1 unexpected UART interrupts; RX IRQ disabled: ");
        crate::write_decimal(unexpected);
        write_raw("\n");
    }

    while let Some(byte) = pop_rx() {
        write_raw("COM1 RX: ");
        crate::write_hex(u64::from(byte));
        write_raw("\n");
    }
}

fn push_rx(byte: u8) {
    let head = RX_HEAD.load(Ordering::Relaxed);
    let next = head.wrapping_add(1) & RX_BUFFER_MASK;
    if next == RX_TAIL.load(Ordering::Acquire) {
        RX_DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    RX_BUFFER[head].store(byte, Ordering::Relaxed);
    RX_HEAD.store(next, Ordering::Release);
}

fn pop_rx() -> Option<u8> {
    let tail = RX_TAIL.load(Ordering::Relaxed);
    if tail == RX_HEAD.load(Ordering::Acquire) {
        return None;
    }
    let byte = RX_BUFFER[tail].load(Ordering::Relaxed);
    RX_TAIL.store(tail.wrapping_add(1) & RX_BUFFER_MASK, Ordering::Release);
    Some(byte)
}

fn outb(port: u16, value: u8) {
    // SAFETY: The port is a valid 16550 UART register selected at a fixed COM1 address.
    unsafe {
        core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: The port is a valid 16550 UART register selected at a fixed COM1 address.
    unsafe {
        core::arch::asm!("in al, dx", out("al") value, in("dx") port, options(nomem, nostack, preserves_flags));
    }
    value
}

fn write_byte(port: u16, value: u8) {
    while inb(port + 5) & 0x20 == 0 {
        core::hint::spin_loop();
    }
    outb(port, value);
}

static mut WRITER: core::mem::MaybeUninit<SerialPort> = core::mem::MaybeUninit::uninit();

pub fn set_writer(writer: SerialPort) {
    // SAFETY: This runs once before any concurrent writer can exist.
    unsafe {
        core::ptr::addr_of_mut!(WRITER)
            .cast::<SerialPort>()
            .write(writer)
    };
    UART_READY.store(true, Ordering::Release);
}

pub fn writer() -> &'static mut SerialPort {
    // SAFETY: set_writer initializes WRITER exactly once during boot.
    unsafe {
        let slot = core::ptr::addr_of_mut!(WRITER).cast::<SerialPort>();
        &mut *slot
    }
}
