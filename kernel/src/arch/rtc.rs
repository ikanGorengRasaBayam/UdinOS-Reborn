// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use core::sync::atomic::{AtomicU64, Ordering};

const CMOS_INDEX_PORT: u16 = 0x70;
const CMOS_DATA_PORT: u16 = 0x71;
const RTC_REGISTER_A: u8 = 0x0a;
const RTC_REGISTER_B: u8 = 0x0b;
const RTC_REGISTER_C: u8 = 0x0c;
const RTC_SECONDS: u8 = 0x00;
const RTC_MINUTES: u8 = 0x02;
const RTC_HOURS: u8 = 0x04;
const RTC_DAY: u8 = 0x07;
const RTC_MONTH: u8 = 0x08;
const RTC_YEAR: u8 = 0x09;
const RTC_CENTURY: u8 = 0x32;
const RTC_RATE_2_HZ: u8 = 0x0f;
const UPDATE_IN_PROGRESS: u8 = 1 << 7;
const BINARY_MODE: u8 = 1 << 2;
const TWENTY_FOUR_HOUR_MODE: u8 = 1 << 1;
const PM_FLAG: u8 = 1 << 7;
const PERIODIC_INTERRUPT: u8 = 1 << 6;
const ALARM_INTERRUPT: u8 = 1 << 5;
const UPDATE_INTERRUPT: u8 = 1 << 4;
const INTERRUPT_ENABLES: u8 = PERIODIC_INTERRUPT | ALARM_INTERRUPT | UPDATE_INTERRUPT;
const PERIODIC_FLAG: u8 = 1 << 6;

static IRQ_TICKS: AtomicU64 = AtomicU64::new(0);

pub(super) fn initialize_wall_clock() -> bool {
    let Some(unix_seconds) = read_unix_timestamp() else {
        return false;
    };
    if !crate::time::set_realtime(unix_seconds, 0) {
        return false;
    }
    crate::serial::write_raw("RTC wall clock initialized from stable CMOS snapshot\n");
    true
}

pub(super) fn prepare() -> Result<(), &'static str> {
    let original_a = read_register(RTC_REGISTER_A);
    let original_b = read_register(RTC_REGISTER_B);

    write_register(RTC_REGISTER_B, original_b & !INTERRUPT_ENABLES);
    let register_a = (original_a & 0xf0) | RTC_RATE_2_HZ;
    write_register(RTC_REGISTER_A, register_a);
    let _ = read_register(RTC_REGISTER_C);

    if read_register(RTC_REGISTER_A) & 0x0f != RTC_RATE_2_HZ
        || read_register(RTC_REGISTER_B) & INTERRUPT_ENABLES != 0
    {
        write_register(RTC_REGISTER_A, original_a);
        write_register(RTC_REGISTER_B, original_b);
        let _ = read_register(RTC_REGISTER_C);
        return Err("RTC periodic mode could not be configured");
    }

    IRQ_TICKS.store(0, Ordering::Relaxed);
    Ok(())
}

fn read_unix_timestamp() -> Option<i64> {
    for _ in 0..8 {
        let first = read_calendar_snapshot()?;
        let second = read_calendar_snapshot()?;
        if first == second {
            let register_b = read_register(RTC_REGISTER_B);
            return calendar_to_unix_seconds(first, register_b);
        }
    }
    None
}

fn read_calendar_snapshot() -> Option<[u8; 7]> {
    let mut update_finished = false;
    for _ in 0..100_000 {
        if read_register(RTC_REGISTER_A) & UPDATE_IN_PROGRESS == 0 {
            update_finished = true;
            break;
        }
        // SAFETY: PAUSE only yields the current execution pipeline.
        unsafe { core::arch::asm!("pause", options(nomem, nostack, preserves_flags)) };
    }
    if !update_finished {
        return None;
    }

    let snapshot = [
        read_register(RTC_SECONDS),
        read_register(RTC_MINUTES),
        read_register(RTC_HOURS),
        read_register(RTC_DAY),
        read_register(RTC_MONTH),
        read_register(RTC_YEAR),
        read_register(RTC_CENTURY),
    ];
    (read_register(RTC_REGISTER_A) & UPDATE_IN_PROGRESS == 0).then_some(snapshot)
}

fn calendar_to_unix_seconds(snapshot: [u8; 7], register_b: u8) -> Option<i64> {
    let binary = register_b & BINARY_MODE != 0;
    let hour_pm = snapshot[2] & PM_FLAG != 0;
    let raw_hour = if register_b & TWENTY_FOUR_HOUR_MODE != 0 {
        snapshot[2]
    } else {
        snapshot[2] & !PM_FLAG
    };
    let second = decode_number(snapshot[0], binary)?;
    let minute = decode_number(snapshot[1], binary)?;
    let mut hour = decode_number(raw_hour, binary)?;
    let day = decode_number(snapshot[3], binary)?;
    let month = decode_number(snapshot[4], binary)?;
    let short_year = decode_number(snapshot[5], binary)?;
    let century = decode_number(snapshot[6], binary).filter(|value| (19..=99).contains(value));
    let year = if let Some(century) = century {
        century * 100 + short_year
    } else if short_year >= 70 {
        1900 + short_year
    } else {
        2000 + short_year
    };

    if second > 59 || minute > 59 || month == 0 || month > 12 || day == 0 {
        return None;
    }
    if register_b & TWENTY_FOUR_HOUR_MODE == 0 {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour %= 12;
        if hour_pm {
            hour += 12;
        }
    } else if hour > 23 {
        return None;
    }
    if day > days_in_month(year, month) {
        return None;
    }

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second))
}

fn decode_number(value: u8, binary: bool) -> Option<i64> {
    if binary {
        return Some(i64::from(value));
    }
    let high = value >> 4;
    let low = value & 0x0f;
    if high > 9 || low > 9 {
        return None;
    }
    Some(i64::from(high * 10 + low))
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let adjusted_year = year - if month <= 2 { 1 } else { 0 };
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

pub(super) fn enable() -> bool {
    let _ = read_register(RTC_REGISTER_C);
    let register_b = read_register(RTC_REGISTER_B) & !INTERRUPT_ENABLES;
    write_register(RTC_REGISTER_B, register_b | PERIODIC_INTERRUPT);
    let enabled = read_register(RTC_REGISTER_B) & PERIODIC_INTERRUPT != 0;
    if !enabled {
        write_register(RTC_REGISTER_B, register_b);
    }
    enabled
}

pub(super) fn handle_irq() {
    if read_register(RTC_REGISTER_C) & PERIODIC_FLAG != 0 {
        let previous_ticks = IRQ_TICKS.fetch_add(1, Ordering::Relaxed);
        if previous_ticks == 3 {
            crate::serial::write_raw("RTC periodic IRQ8 delivered 4 ticks\n");
        }
    }
}

fn read_register(register: u8) -> u8 {
    let previous_index = select_register(register);
    let value = inb(CMOS_DATA_PORT);
    restore_index(previous_index);
    value
}

fn write_register(register: u8, value: u8) {
    let previous_index = select_register(register);
    outb(CMOS_DATA_PORT, value);
    io_wait();
    restore_index(previous_index);
}

fn select_register(register: u8) -> u8 {
    let previous_index = inb(CMOS_INDEX_PORT);
    outb(CMOS_INDEX_PORT, (previous_index & 0x80) | (register & 0x7f));
    io_wait();
    previous_index
}

fn restore_index(previous_index: u8) {
    outb(CMOS_INDEX_PORT, previous_index);
    io_wait();
}

fn io_wait() {
    outb(0x80, 0);
}

fn outb(port: u16, value: u8) {
    // SAFETY: The CMOS index/data and POST ports are fixed legacy x86 I/O ports.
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
    // SAFETY: CMOS index/data ports are fixed legacy x86 I/O ports.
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
