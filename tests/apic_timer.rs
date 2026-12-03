// SPDX-License-Identifier: GPL-3.0-only
//! Host unit tests for x2APIC encoding, TSC-deadline mode selection, and tickless idle math.

#[path = "../kernel/src/apic_timer.rs"]
mod apic_timer;
use apic_timer::*;

#[test]
fn x2apic_detection_and_icr_encoding() {
    assert!(!x2apic_supported(0));
    assert!(!x2apic_supported(CPUID1_ECX_TSC_DEADLINE));
    assert!(x2apic_supported(CPUID1_ECX_X2APIC));
    assert!(x2apic_supported(CPUID1_ECX_X2APIC | CPUID1_ECX_TSC_DEADLINE));

    let base = 0xFEE0_0900u64;
    let enabled = enable_x2apic_base(base);
    assert_eq!(enabled & APIC_BASE_ENABLE, APIC_BASE_ENABLE);
    assert_eq!(enabled & APIC_BASE_EXTD, APIC_BASE_EXTD);
    assert_eq!(enabled & !0xFFF, 0xFEE0_0000);

    // x2APIC ICR puts full 32-bit destination APIC ID in bits 63:32 (not << 24).
    let icr = x2apic_icr(0x0000_0105, (1 << 14) | 0xF1);
    assert_eq!(icr >> 32, 0x105);
    assert_eq!(icr as u32, (1 << 14) | 0xF1);
}

#[test]
fn select_mode_prefers_tsc_deadline_and_falls_back_safely() {
    // TSC-deadline supported + 2.5 GHz TSC -> TscDeadline mode.
    assert_eq!(
        select_mode(CPUID1_ECX_TSC_DEADLINE, Some(2_500_000_000), 24_000),
        TimerMode::TscDeadline { tsc_per_ms: 2_500_000, tsc_per_us: 2_500 }
    );
    // CPUID bit absent -> Periodic mode with calibrated count.
    assert_eq!(
        select_mode(0, Some(2_500_000_000), 24_000),
        TimerMode::Periodic { per_ms: 24_000 }
    );
    // CPUID bit present, but TSC rate unknown -> Periodic fallback.
    assert_eq!(
        select_mode(CPUID1_ECX_TSC_DEADLINE, None, 24_000),
        TimerMode::Periodic { per_ms: 24_000 }
    );
    // Degenerate TSC rate (< 1 MHz) -> Periodic fallback.
    assert_eq!(
        select_mode(CPUID1_ECX_TSC_DEADLINE, Some(500_000), 24_000),
        TimerMode::Periodic { per_ms: 24_000 }
    );
    // Bad LAPIC calibration (0 or > MAX) -> FALLBACK_LAPIC_PER_MS.
    assert_eq!(
        select_mode(0, None, 0),
        TimerMode::Periodic { per_ms: FALLBACK_LAPIC_PER_MS }
    );
    assert_eq!(
        select_mode(0, None, MAX_LAPIC_PER_MS + 1),
        TimerMode::Periodic { per_ms: FALLBACK_LAPIC_PER_MS }
    );
}

#[test]
fn deadline_and_remaining_handle_wraparound_and_expiry() {
    let tsc_per_us = 3_000u64; // 3.0 GHz
    let now = 1_000_000u64;
    let dl = next_deadline(now, TICK_US, tsc_per_us);
    assert_eq!(dl, now + 3_000_000);
    assert_eq!(remaining_us(now, dl, tsc_per_us), 1_000);
    assert_eq!(remaining_us(now + 1_500_000, dl, tsc_per_us), 500);
    // Already expired returns 0.
    assert_eq!(remaining_us(dl, dl, tsc_per_us), 0);
    assert_eq!(remaining_us(dl + 9_000, dl, tsc_per_us), 0);
    // Disarmed (0) returns TICKLESS_IDLE_US.
    assert_eq!(remaining_us(now, 0, tsc_per_us), TICKLESS_IDLE_US);

    // 64-bit wraparound near u64::MAX.
    let near_max = u64::MAX - 1_000_000;
    let wrapped_dl = next_deadline(near_max, 1_000, tsc_per_us);
    assert_eq!(remaining_us(near_max, wrapped_dl, tsc_per_us), 1_000);
    assert_eq!(remaining_us(wrapped_dl.wrapping_add(1), wrapped_dl, tsc_per_us), 0);

    // Elapsed time across wraparound.
    assert_eq!(elapsed_us(near_max, wrapped_dl, tsc_per_us), 1_000);
    assert_eq!(elapsed_us(100, 100, tsc_per_us), 0);
}

#[test]
fn idle_horizon_keeps_timekeeper_and_guest_core_periodic_and_aps_tickless() {
    // Core 0 (timekeeper) always keeps 1 ms tick.
    assert_eq!(idle_horizon_us(0, 1, true), TICK_US);
    assert_eq!(idle_horizon_us(0, 0, true), TICK_US);
    // Guest core (core 1 on SMP) keeps 1 ms tick for program_records::poll.
    assert_eq!(idle_horizon_us(1, 1, true), TICK_US);
    // Idle APs (cores 2+) stretch to TICKLESS_IDLE_US in TSC-deadline mode.
    assert_eq!(idle_horizon_us(2, 1, true), TICKLESS_IDLE_US);
    assert_eq!(idle_horizon_us(7, 1, true), TICKLESS_IDLE_US);
    // Legacy periodic mode always stays at TICK_US.
    assert_eq!(idle_horizon_us(2, 1, false), TICK_US);
}
