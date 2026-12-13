// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

const MASTER_COMMAND: u16 = 0x20;
const MASTER_DATA: u16 = 0x21;
const SLAVE_COMMAND: u16 = 0xa0;
const SLAVE_DATA: u16 = 0xa1;
const PIT_COMMAND: u16 = 0x43;
const PIT_CHANNEL_0: u16 = 0x40;

pub(super) fn initialize() {
    set_masks(0xff, 0xff);

    outb(MASTER_COMMAND, 0x11);
    io_wait();
    outb(SLAVE_COMMAND, 0x11);
    io_wait();
    outb(MASTER_DATA, 0x20);
    io_wait();
    outb(SLAVE_DATA, 0x28);
    io_wait();
    outb(MASTER_DATA, 0x04);
    io_wait();
    outb(SLAVE_DATA, 0x02);
    io_wait();
    outb(MASTER_DATA, 0x01);
    io_wait();
    outb(SLAVE_DATA, 0x01);
    io_wait();

    configure_pit();
    set_masks(0xfe, 0xff);
}

pub(super) fn mask_all() {
    set_masks(0xff, 0xff);
}

pub(super) fn configure_pit() {
    let divisor = crate::time::PIT_TICK_DIVISOR;
    outb(PIT_COMMAND, 0x36);
    outb(PIT_CHANNEL_0, divisor as u8);
    outb(PIT_CHANNEL_0, (divisor >> 8) as u8);
}

pub(super) fn acknowledge(irq: u8) -> bool {
    if irq == 7 {
        outb(MASTER_COMMAND, 0x0b);
        if inb(MASTER_COMMAND) & 0x80 == 0 {
            return false;
        }
    } else if irq == 15 {
        outb(SLAVE_COMMAND, 0x0b);
        if inb(SLAVE_COMMAND) & 0x80 == 0 {
            outb(MASTER_COMMAND, 0x20);
            return false;
        }
    }

    if irq >= 8 {
        outb(SLAVE_COMMAND, 0x20);
    }
    outb(MASTER_COMMAND, 0x20);
    true
}

pub(super) fn mask(irq: u8) {
    if irq < 8 {
        let current = inb(MASTER_DATA);
        outb(MASTER_DATA, current | (1 << irq));
    } else {
        let current = inb(SLAVE_DATA);
        outb(SLAVE_DATA, current | (1 << (irq - 8)));
    }
}

pub(super) fn unmask(irq: u8) {
    if irq < 8 {
        let current = inb(MASTER_DATA);
        outb(MASTER_DATA, current & !(1 << irq));
    } else if irq < 16 {
        let current = inb(SLAVE_DATA);
        outb(SLAVE_DATA, current & !(1 << (irq - 8)));
        let master = inb(MASTER_DATA);
        outb(MASTER_DATA, master & !(1 << 2));
    } else {
        crate::serial::write_raw("Invalid PIC IRQ unmask request\n");
    }
}

fn set_masks(master: u8, slave: u8) {
    outb(MASTER_DATA, master);
    outb(SLAVE_DATA, slave);
}

fn io_wait() {
    outb(0x80, 0);
}

fn outb(port: u16, value: u8) {
    // SAFETY: PIC, PIT, and POST ports are fixed legacy x86 I/O ports.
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
    // SAFETY: PIC command/data ports are fixed legacy x86 I/O ports.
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
