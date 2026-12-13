// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

const PIT_INPUT_FREQUENCY_HZ: u64 = 1_193_182;
pub(crate) const PIT_TICK_DIVISOR: u32 = 1_193_182 / 100;
const NANOS_PER_SECOND: u128 = 1_000_000_000;
const NANOS_PER_MILLISECOND: u128 = 1_000_000;

static PIT_TICKS: AtomicU64 = AtomicU64::new(0);
static REALTIME_OFFSET_NANOS: AtomicI64 = AtomicI64::new(0);
static REALTIME_INITIALIZED: AtomicBool = AtomicBool::new(false);

pub(crate) struct MonotonicSnapshot {
    pub(crate) pit_ticks: u64,
    pub(crate) milliseconds: u64,
}

pub(crate) fn on_pit_tick() -> u64 {
    let previous = PIT_TICKS
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |ticks| {
            Some(ticks.saturating_add(1))
        })
        .unwrap_or(u64::MAX);
    previous.saturating_add(1)
}

pub(crate) fn monotonic_snapshot() -> MonotonicSnapshot {
    let pit_ticks = PIT_TICKS.load(Ordering::Relaxed);
    MonotonicSnapshot {
        pit_ticks,
        milliseconds: milliseconds_from_pit_ticks(pit_ticks),
    }
}

pub(crate) fn monotonic_timespec() -> Option<(i64, i64)> {
    let nanoseconds = monotonic_nanoseconds();
    let seconds = i64::try_from(nanoseconds / NANOS_PER_SECOND).ok()?;
    let subsecond = (nanoseconds % NANOS_PER_SECOND) as i64;
    Some((seconds, subsecond))
}

pub(crate) fn realtime_timespec() -> Option<(i64, i64)> {
    if !REALTIME_INITIALIZED.load(Ordering::Acquire) {
        return None;
    }
    let realtime_nanoseconds =
        monotonic_nanoseconds() as i128 + i128::from(REALTIME_OFFSET_NANOS.load(Ordering::Relaxed));
    if realtime_nanoseconds < 0 {
        return None;
    }
    let nanoseconds_per_second = NANOS_PER_SECOND as i128;
    Some((
        i64::try_from(realtime_nanoseconds / nanoseconds_per_second).ok()?,
        (realtime_nanoseconds % nanoseconds_per_second) as i64,
    ))
}

pub(crate) fn set_realtime(seconds: i64, nanoseconds: i64) -> bool {
    if seconds < 0 || !(0..1_000_000_000).contains(&nanoseconds) {
        return false;
    }
    let wall_nanoseconds = i128::from(seconds) * NANOS_PER_SECOND as i128 + i128::from(nanoseconds);
    let offset = wall_nanoseconds - monotonic_nanoseconds() as i128;
    let Ok(offset) = i64::try_from(offset) else {
        return false;
    };
    REALTIME_OFFSET_NANOS.store(offset, Ordering::Relaxed);
    REALTIME_INITIALIZED.store(true, Ordering::Release);
    true
}

fn monotonic_nanoseconds() -> u128 {
    let ticks = u128::from(PIT_TICKS.load(Ordering::Relaxed));
    ticks * u128::from(PIT_TICK_DIVISOR) * NANOS_PER_SECOND / u128::from(PIT_INPUT_FREQUENCY_HZ)
}

fn milliseconds_from_pit_ticks(pit_ticks: u64) -> u64 {
    let elapsed_nanoseconds =
        u128::from(pit_ticks) * u128::from(PIT_TICK_DIVISOR) * NANOS_PER_SECOND
            / u128::from(PIT_INPUT_FREQUENCY_HZ);
    (elapsed_nanoseconds / NANOS_PER_MILLISECOND).min(u128::from(u64::MAX)) as u64
}
