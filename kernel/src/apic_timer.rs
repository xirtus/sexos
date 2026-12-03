// SPDX-License-Identifier: GPL-3.0-only
//! Pure x2APIC, TSC-deadline timer mode selection, and tickless idle horizon logic.
//! Host-tested in `tests/apic_timer.rs`; hardware MSR/MMIO lives in `kernel/src/apic.rs`.

pub const CPUID1_ECX_X2APIC: u32 = 1 << 21;
pub const CPUID1_ECX_TSC_DEADLINE: u32 = 1 << 24;

pub const IA32_APIC_BASE_MSR: u32 = 0x1B;
pub const APIC_BASE_EXTD: u64 = 1 << 10;
pub const APIC_BASE_ENABLE: u64 = 1 << 11;
pub const IA32_TSC_DEADLINE_MSR: u32 = 0x6E0;

pub const X2APIC_ID: u32 = 0x802;
pub const X2APIC_TPR: u32 = 0x808;
pub const X2APIC_EOI: u32 = 0x80B;
pub const X2APIC_SVR: u32 = 0x80F;
pub const X2APIC_ICR: u32 = 0x830;
pub const X2APIC_LVT_TIMER: u32 = 0x832;
pub const X2APIC_INIT_COUNT: u32 = 0x838;
pub const X2APIC_CUR_COUNT: u32 = 0x839;
pub const X2APIC_DIV_CFG: u32 = 0x83E;

pub const LVT_TIMER_PERIODIC: u32 = 0x20000;
pub const LVT_TIMER_TSC_DEADLINE: u32 = 0x40000;
pub const TIMER_VECTOR: u8 = 0x20;
pub const TICK_US: u32 = 1_000;
/// Coarse tickless idle horizon (100 ms) for idle APs: 100x fewer wakeups than 1 kHz.
pub const TICKLESS_IDLE_US: u32 = 100_000;
pub const FALLBACK_LAPIC_PER_MS: u32 = 1_000_000;
pub const MAX_LAPIC_PER_MS: u32 = 10_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerMode {
    Periodic { per_ms: u32 },
    TscDeadline { tsc_per_ms: u64, tsc_per_us: u64 },
}

pub const fn x2apic_supported(cpuid1_ecx: u32) -> bool {
    cpuid1_ecx & CPUID1_ECX_X2APIC != 0
}

pub const fn enable_x2apic_base(apic_base: u64) -> u64 {
    apic_base | APIC_BASE_ENABLE | APIC_BASE_EXTD
}

pub const fn x2apic_icr(dest_apic_id: u32, cmd: u32) -> u64 {
    ((dest_apic_id as u64) << 32) | (cmd as u64)
}

/// Selects TSC-deadline one-shot mode when CPUID advertises it and a valid TSC rate
/// (>= 1 MHz) is known; otherwise falls back safely to legacy periodic LAPIC timer.
pub const fn select_mode(cpuid1_ecx: u32, tsc_hz: Option<u64>, lapic_per_ms: u32) -> TimerMode {
    if cpuid1_ecx & CPUID1_ECX_TSC_DEADLINE != 0 {
        if let Some(hz) = tsc_hz {
            let tsc_per_us = hz / 1_000_000;
            let tsc_per_ms = hz / 1_000;
            if tsc_per_us > 0 && tsc_per_ms > 0 {
                return TimerMode::TscDeadline { tsc_per_ms, tsc_per_us };
            }
        }
    }
    let per_ms = if lapic_per_ms == 0 || lapic_per_ms > MAX_LAPIC_PER_MS {
        FALLBACK_LAPIC_PER_MS
    } else {
        lapic_per_ms
    };
    TimerMode::Periodic { per_ms }
}

/// Computes the absolute TSC value for a one-shot deadline `delta_us` in the future.
pub const fn next_deadline(now_tsc: u64, delta_us: u32, tsc_per_us: u64) -> u64 {
    let ticks = (delta_us as u64).saturating_mul(tsc_per_us);
    now_tsc.wrapping_add(if ticks == 0 { 1 } else { ticks })
}

/// Microseconds remaining until `deadline_tsc` (0 if already due, `TICKLESS_IDLE_US` if disarmed).
pub const fn remaining_us(now_tsc: u64, deadline_tsc: u64, tsc_per_us: u64) -> u32 {
    if deadline_tsc == 0 || tsc_per_us == 0 {
        return TICKLESS_IDLE_US;
    }
    let diff = deadline_tsc.wrapping_sub(now_tsc) as i64;
    if diff <= 0 {
        0
    } else {
        let us = (diff as u64) / tsc_per_us;
        if us > u32::MAX as u64 { u32::MAX } else { us as u32 }
    }
}

/// Elapsed microseconds between two TSC readings.
pub const fn elapsed_us(before_tsc: u64, after_tsc: u64, tsc_per_us: u64) -> u32 {
    if tsc_per_us == 0 { return 0; }
    let us = after_tsc.wrapping_sub(before_tsc) / tsc_per_us;
    if us > u32::MAX as u64 { u32::MAX } else { us as u32 }
}

/// Idle timer horizon for a core entering halt/MWAIT.
/// Core 0 (global timekeeper) and `guest_core` (record poller) keep the 1 ms tick;
/// other APs in TSC-deadline mode stretch to `TICKLESS_IDLE_US` so they are not woken at 1 kHz.
pub const fn idle_horizon_us(core_id: u32, guest_core: u32, tsc_deadline: bool) -> u32 {
    if tsc_deadline && core_id != 0 && core_id != guest_core {
        TICKLESS_IDLE_US
    } else {
        TICK_US
    }
}
