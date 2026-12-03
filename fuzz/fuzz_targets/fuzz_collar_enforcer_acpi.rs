// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../servers/collar/src/app_profiles.rs"]
mod app_profiles;

#[allow(dead_code)]
#[path = "../../servers/collar/src/audit_ring.rs"]
mod audit_ring;

#[allow(dead_code)]
#[path = "../../servers/collar/src/live_enforcer.rs"]
mod live_enforcer;

#[allow(dead_code)]
#[path = "../../servers/sexacpi/src/fan_curve.rs"]
mod fan_curve;

#[allow(dead_code)]
#[path = "../../servers/sexacpi/src/power_profile.rs"]
mod power_profile;

#[allow(dead_code)]
#[path = "../../servers/sexacpi/src/sleep_state.rs"]
mod sleep_state;

#[allow(dead_code)]
#[path = "../../servers/sexacpi/src/power_governor.rs"]
mod power_governor;

use app_profiles::{
    normalize_domain, normalize_path, AppProfile, DeviceKind, DomainPattern, FsAccess, FsOp,
    NetRule,
};
use audit_ring::{sha256, AuditAction, AuditDecision, AuditRing, Sha256};
use fan_curve::{ControlPoint, FanController, FanControllerConfig, FanCurve, FanPreset};
use live_enforcer::CollarEnforcer;
use power_governor::{AcpiPowerGovernor, GovernorConfig, GovernorInput, PowerProfile};
use sleep_state::{DeviceClass, PowerStateMachine, SleepDevice, SleepTarget, WakeSource, WakeSourceMask};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_u64(&mut self) -> u64 {
        let lo = self.next_u32() as u64;
        let hi = self.next_u32() as u64;
        lo | (hi << 32)
    }

    fn next_ascii(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len.max(1) + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            s.push((b'a' + (b % 26)) as char);
        }
        s
    }

    fn next_path(&mut self) -> String {
        let segments = (self.next_u8() as usize) % 6;
        let mut s = String::new();
        if self.next_bool() {
            s.push('/');
        }
        for i in 0..segments {
            if i > 0 {
                s.push('/');
            }
            match self.next_u8() % 8 {
                0 => s.push_str("home"),
                1 => s.push_str("user"),
                2 => s.push_str("data"),
                3 => s.push_str("private"),
                4 => s.push_str(".."),
                5 => s.push('.'),
                6 => s.push_str(&self.next_ascii(8)),
                _ => {}
            }
        }
        s
    }

    fn next_domain(&mut self) -> String {
        match self.next_u8() % 6 {
            0 => "api.sexos.org".to_string(),
            1 => "*.sexos.org".to_string(),
            2 => "sub.api.sexos.org".to_string(),
            3 => "sexos.org".to_string(),
            4 => format!("{}.{}.org", self.next_ascii(6), self.next_ascii(6)),
            _ => format!("*.{}.org", self.next_ascii(6)),
        }
    }
}

fn pick_fs_access(b: u8) -> FsAccess {
    match b % 3 {
        0 => FsAccess::Deny,
        1 => FsAccess::ReadOnly,
        _ => FsAccess::ReadWrite,
    }
}

fn pick_fs_op(b: u8) -> FsOp {
    if (b & 1) == 0 {
        FsOp::Read
    } else {
        FsOp::Write
    }
}

fn pick_device_kind(b: u8) -> DeviceKind {
    match b % 5 {
        0 => DeviceKind::Camera,
        1 => DeviceKind::Microphone,
        2 => DeviceKind::Clipboard,
        3 => DeviceKind::ScreenCapture,
        _ => DeviceKind::UsbRaw,
    }
}

fn pick_audit_action(b: u8) -> AuditAction {
    match b % 9 {
        0 => AuditAction::FsAccess,
        1 => AuditAction::NetConnect,
        2 => AuditAction::LeaseGrant,
        3 => AuditAction::LeaseUse,
        4 => AuditAction::LeaseRevoke,
        5 => AuditAction::LeaseExpire,
        6 => AuditAction::ProfileRegister,
        7 => AuditAction::ProfilePrune,
        _ => AuditAction::PolicyViolation,
    }
}

fn pick_audit_decision(b: u8) -> AuditDecision {
    match b % 3 {
        0 => AuditDecision::Allow,
        1 => AuditDecision::Deny,
        _ => AuditDecision::Revoke,
    }
}

fn pick_fan_preset(b: u8) -> FanPreset {
    match b % 3 {
        0 => FanPreset::Silent,
        1 => FanPreset::Balanced,
        _ => FanPreset::Performance,
    }
}

fn pick_power_profile(b: u8) -> PowerProfile {
    match b % 3 {
        0 => PowerProfile::BatterySaver,
        1 => PowerProfile::Balanced,
        _ => PowerProfile::Performance,
    }
}

fn pick_sleep_target(b: u8) -> SleepTarget {
    match b % 3 {
        0 => SleepTarget::S0ix,
        1 => SleepTarget::S3,
        _ => SleepTarget::S4,
    }
}

fn pick_device_class(b: u8) -> DeviceClass {
    match b % 5 {
        0 => DeviceClass::Apps,
        1 => DeviceClass::NetUsb,
        2 => DeviceClass::Storage,
        3 => DeviceClass::Display,
        _ => DeviceClass::Platform,
    }
}

fn pick_wake_source(b: u8) -> WakeSource {
    match b % 5 {
        0 => WakeSource::LidOpen,
        1 => WakeSource::PowerButton,
        2 => WakeSource::UsbHid,
        3 => WakeSource::RtcAlarm,
        _ => WakeSource::WakeOnLan,
    }
}

fn fuzz_collar_enforcer(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw arbitrary string normalization (must never panic).
    let raw_str = String::from_utf8_lossy(&raw[..raw.len().min(512)]);
    let _ = normalize_path(&raw_str);
    let _ = normalize_domain(&raw_str);
    let _ = DomainPattern::parse(&raw_str);

    // 2. Build 1..=3 profiles and exercise CollarEnforcer end-to-end.
    let mut enforcer = CollarEnforcer::new();
    let mut now_secs: u64 = 1_000 + (cur.next_u16() as u64);
    let profile_count = 1 + ((cur.next_u8() as u32) % 3);

    for app_id in 1..=profile_count {
        let name = cur.next_ascii(12);
        let mut profile = AppProfile::new(app_id, &name);

        let fs_rules = 1 + ((cur.next_u8() as usize) % 5);
        for _ in 0..fs_rules {
            let p = cur.next_path();
            let _ = profile.add_fs_rule(&p, pick_fs_access(cur.next_u8()));
        }
        let _ = profile.add_fs_rule(&raw_str, pick_fs_access(cur.next_u8()));

        let net_rules = 1 + ((cur.next_u8() as usize) % 4);
        for _ in 0..net_rules {
            let dom = cur.next_domain();
            if cur.next_bool() {
                if let Some(rule) = NetRule::exact_port(&dom, cur.next_u16()) {
                    profile.add_net_rule(rule);
                }
            } else {
                let p0 = cur.next_u16();
                let p1 = cur.next_u16();
                if let Some(rule) = NetRule::port_range(&dom, p0, p1) {
                    profile.add_net_rule(rule);
                }
            }
        }

        let dev_rules = 1 + ((cur.next_u8() as usize) % 5);
        for _ in 0..dev_rules {
            let dev = pick_device_kind(cur.next_u8());
            let max_ttl = (cur.next_u16() as u64) % 600;
            profile.allow_device(dev, max_ttl, cur.next_bool());
        }

        let _ = enforcer.register_profile(profile, now_secs);
        now_secs = now_secs.saturating_add(1);
    }

    let mut issued_leases: Vec<(u32, u64, DeviceKind)> = Vec::new();
    let ops = 1 + ((cur.next_u8() as usize) % 32);
    for _ in 0..ops {
        now_secs = now_secs.saturating_add((cur.next_u8() as u64) % 30);
        let app_id = 1 + ((cur.next_u8() as u32) % (profile_count + 1));
        match cur.next_u8() % 9 {
            0 => {
                let path = if cur.next_bool() {
                    cur.next_path()
                } else {
                    raw_str.to_string()
                };
                let _ = enforcer.check_path(app_id, &path, pick_fs_op(cur.next_u8()), now_secs);
            }
            1 => {
                let dom = if cur.next_bool() {
                    cur.next_domain()
                } else {
                    raw_str.to_string()
                };
                let _ = enforcer.check_network(app_id, &dom, cur.next_u16(), now_secs);
            }
            2 => {
                let dev = pick_device_kind(cur.next_u8());
                let one_shot = cur.next_bool();
                let ttl = (cur.next_u16() as u64) % 120;
                if let Ok(lease) =
                    enforcer.acquire_device_lease(app_id, dev, one_shot, ttl, now_secs)
                {
                    if issued_leases.len() < 16 {
                        issued_leases.push((lease.app_id, lease.lease_id, lease.device));
                    }
                }
            }
            3 => {
                if !issued_leases.is_empty() {
                    let idx = (cur.next_u8() as usize) % issued_leases.len();
                    let (l_app, lid, l_dev) = issued_leases[idx];
                    let use_app = if cur.next_bool() { l_app } else { app_id };
                    let use_dev = if cur.next_bool() {
                        l_dev
                    } else {
                        pick_device_kind(cur.next_u8())
                    };
                    let _ = enforcer.use_device_lease(use_app, lid, use_dev, now_secs);
                } else {
                    let _ = enforcer.use_device_lease(
                        app_id,
                        cur.next_u64(),
                        pick_device_kind(cur.next_u8()),
                        now_secs,
                    );
                }
            }
            4 => {
                let lid = if !issued_leases.is_empty() && cur.next_bool() {
                    issued_leases[(cur.next_u8() as usize) % issued_leases.len()].1
                } else {
                    cur.next_u64()
                };
                let _ = enforcer.revoke_lease(app_id, lid, now_secs);
            }
            5 => {
                let _ = enforcer.revoke_on_lock(now_secs);
            }
            6 => {
                enforcer.on_unlock();
            }
            7 => {
                let _ = enforcer.prune_inactive_leases(now_secs);
            }
            _ => {
                let summary = enforcer.posture_summary(now_secs);
                assert!(summary.audit_chain_intact);
            }
        }
    }

    assert_eq!(enforcer.verify_audit_chain(), Ok(()));
    let _ = enforcer.prune_profile(1, now_secs.saturating_add(1));
    assert_eq!(enforcer.verify_audit_chain(), Ok(()));
}

fn fuzz_collar_audit_ring(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Streaming SHA-256 vs one-shot SHA-256 consistency.
    let oneshot = sha256(raw);
    let mut streaming = Sha256::new();
    let split = (cur.next_u16() as usize) % (raw.len().max(1));
    streaming.update(&raw[..split.min(raw.len())]);
    streaming.update(&raw[split.min(raw.len())..]);
    assert_eq!(streaming.finalize(), oneshot);

    // 2. AuditRing wraparound, eviction anchor, and tamper detection.
    let mut ring = AuditRing::<8>::new();
    let count = 1 + ((cur.next_u8() as usize) % 24);
    for i in 0..count {
        let ts = cur.next_u64();
        let app_id = cur.next_u32();
        let action = pick_audit_action(cur.next_u8());
        let decision = pick_audit_decision(cur.next_u8());
        let start = i % raw.len();
        let end = (start + 16).min(raw.len());
        let _ = ring.record(ts, app_id, action, decision, &raw[start..end]);
    }
    assert_eq!(ring.verify_chain(), Ok(()));
    let _ = ring.iter().count();
    let _ = ring.latest();

    // Exercise tamper-detection paths on clones (must never panic).
    if ring.len() >= 2 {
        let mut tampered = ring.clone();
        if let Some(e) = tampered.entry_mut_unchecked((cur.next_u8() as usize) % ring.len()) {
            e.timestamp ^= 1;
        }
        assert!(tampered.verify_chain().is_err());

        let mut swapped = ring.clone();
        swapped.swap_entries_unchecked(0, ring.len() - 1);
        assert!(swapped.verify_chain().is_err());

        let mut dropped = ring.clone();
        dropped.drop_latest_unchecked();
        assert!(dropped.verify_chain().is_err());
    }
}

fn fuzz_sexacpi_fan_curve(cur: &mut ByteCursor<'_>) {
    // 1. Arbitrary point validation (may succeed or return CurveError).
    let n = (cur.next_u8() as usize) % 20;
    let mut pairs = Vec::with_capacity(n);
    let mut pts = Vec::with_capacity(n);
    for _ in 0..n {
        let t = cur.next_u32() as i32;
        let d = cur.next_u8();
        pairs.push((t, d));
        pts.push(ControlPoint::new(t, d));
    }
    let curve_a = FanCurve::from_pairs(&pairs);
    let curve_b = FanCurve::from_points(&pts);
    assert_eq!(curve_a, curve_b);

    let active_curve = match curve_a {
        Ok(c) => {
            let _ = c.eval(i32::MIN);
            let _ = c.eval(i32::MAX);
            let _ = c.eval_mpct(cur.next_u32() as i32);
            c
        }
        Err(_) => pick_fan_preset(cur.next_u8()).curve(),
    };

    // 2. Stateful FanController hysteresis, slew limiting, and critical override.
    let cfg = FanControllerConfig {
        hysteresis_mc: (cur.next_u16() as i16 as i32).saturating_mul(100),
        max_ramp_up_pct_per_sec: cur.next_u8() % 101,
        max_ramp_down_pct_per_sec: cur.next_u8() % 101,
        critical_temp_mc: 70_000 + ((cur.next_u16() as i32) % 40_000),
    };
    let mut ctrl = FanController::new(active_curve, cfg);
    let steps = 1 + ((cur.next_u8() as usize) % 24);
    for _ in 0..steps {
        let temp_mc = (cur.next_u32() as i32).clamp(-40_000, 150_000);
        let dt_ms = cur.next_u16() as u32;
        let upd = ctrl.update(temp_mc, dt_ms);
        assert!(upd.duty_pct <= 100);
        assert!(upd.target_duty_pct <= 100);
        if cur.next_u8() % 11 == 0 {
            ctrl.set_preset(pick_fan_preset(cur.next_u8()));
        } else if cur.next_u8() % 13 == 0 {
            ctrl.reset();
        }
    }
}

fn fuzz_sexacpi_sleep_state(cur: &mut ByteCursor<'_>) {
    let mut sm = PowerStateMachine::new();
    let dev_count = (cur.next_u8() as usize) % 16;
    for _ in 0..dev_count {
        let id = cur.next_u8() as u16;
        let class = pick_device_class(cur.next_u8());
        let _ = sm.register_device(SleepDevice::new(id, "dev", class));
    }

    sm.set_resume_watchdog_timeout_ms((cur.next_u16() as u64) % 5_000);
    for target in [SleepTarget::S0ix, SleepTarget::S3, SleepTarget::S4] {
        sm.set_wake_mask(target, WakeSourceMask::from_bits_truncate(cur.next_u8()));
    }

    let mut now_ms: u64 = 1_000;
    let ops = 1 + ((cur.next_u8() as usize) % 24);
    for _ in 0..ops {
        now_ms = now_ms.saturating_add((cur.next_u16() as u64) % 4_000);
        match cur.next_u8() % 6 {
            0 => {
                let target = pick_sleep_target(cur.next_u8());
                let fail_mask = cur.next_u8();
                let _ = sm.enter_sleep(
                    target,
                    now_ms,
                    |dev, _| {
                        if (fail_mask & 0x07) == 0 && (dev.id as u8) == (fail_mask >> 3) {
                            Err(())
                        } else {
                            Ok(())
                        }
                    },
                    |_, _| Ok(()),
                );
            }
            1 => {
                let _ = sm.trigger_wake(pick_wake_source(cur.next_u8()), now_ms);
            }
            2 => {
                let fail = cur.next_bool();
                let _ = sm.step_resume(now_ms, |_, _| if fail { Err(()) } else { Ok(()) });
            }
            3 => {
                let fail = cur.next_bool();
                let _ = sm.complete_resume(now_ms, |_, _| if fail { Err(()) } else { Ok(()) });
            }
            4 => {
                let _ = sm.check_resume_watchdog(now_ms, |_, _| {});
            }
            _ => {
                let _ = (sm.state(), sm.telemetry(), sm.device_count());
            }
        }
    }
}

fn fuzz_sexacpi_power_governor(cur: &mut ByteCursor<'_>) {
    let cfg = GovernorConfig {
        critical_temp_mc: 75_000 + ((cur.next_u16() as i32) % 35_000),
        critical_hysteresis_mc: if cur.next_bool() {
            Some((cur.next_u8() as i32) * 500)
        } else {
            None
        },
        thermal_throttle_cap_pct: 10 + (cur.next_u8() % 91),
        low_battery_saver_pct: cur.next_u8() % 50,
        critical_battery_hibernate_pct: cur.next_u8() % 15,
        lid_close_target: pick_sleep_target(cur.next_u8()),
        idle_sleep_target: pick_sleep_target(cur.next_u8()),
        auto_idle_sleep: cur.next_bool(),
    };
    let mut gov = AcpiPowerGovernor::with_config(pick_power_profile(cur.next_u8()), cfg);

    let dev_count = (cur.next_u8() as usize) % 10;
    for i in 0..dev_count {
        let _ = gov.register_sleep_device(SleepDevice::new(
            (i as u16) + 1,
            "gov_dev",
            pick_device_class(cur.next_u8()),
        ));
    }

    let mut now_ms: u64 = 1_000;
    let ops = 1 + ((cur.next_u8() as usize) % 24);
    for _ in 0..ops {
        let dt_ms = (cur.next_u16() as u32) % 5_000;
        now_ms = now_ms.saturating_add(dt_ms as u64);
        match cur.next_u8() % 5 {
            0 => {
                gov.set_profile(pick_power_profile(cur.next_u8()));
            }
            1 => {
                let input = GovernorInput {
                    now_ms,
                    dt_ms,
                    temp_mc: ((cur.next_u32() as i32) % 130_000).clamp(-20_000, 130_000),
                    on_ac: match cur.next_u8() % 3 {
                        0 => None,
                        1 => Some(false),
                        _ => Some(true),
                    },
                    lid_open: match cur.next_u8() % 3 {
                        0 => None,
                        1 => Some(false),
                        _ => Some(true),
                    },
                    battery_percent: if cur.next_bool() {
                        Some(cur.next_u8() % 101)
                    } else {
                        None
                    },
                    charging: cur.next_bool(),
                    discharging: cur.next_bool(),
                    rate_mw: cur.next_u32() as u64,
                    remaining_mwh: cur.next_u32() as u64,
                    full_mwh: cur.next_u32() as u64,
                    idle_secs: cur.next_u16(),
                };
                let fail_quiesce = cur.next_u8() % 7 == 0;
                let tick = gov.update(
                    input,
                    |_, _| if fail_quiesce { Err(()) } else { Ok(()) },
                    |_, _| Ok(()),
                );
                assert!(tick.fan_update.duty_pct <= 100);
            }
            2 => {
                let _ = gov.request_sleep(
                    pick_sleep_target(cur.next_u8()),
                    now_ms,
                    |_, _| Ok(()),
                    |_, _| Ok(()),
                );
            }
            3 => {
                let _ = gov.wake_and_resume(pick_wake_source(cur.next_u8()), now_ms, |_, _| Ok(()));
            }
            _ => {
                let _ = gov.check_resume_watchdog(now_ms, |_, _| {});
                let _ = gov.snapshot();
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 6 {
        0 => fuzz_collar_enforcer(data, &mut cur),
        1 => fuzz_collar_audit_ring(data, &mut cur),
        2 => fuzz_sexacpi_fan_curve(&mut cur),
        3 => fuzz_sexacpi_sleep_state(&mut cur),
        4 => fuzz_sexacpi_power_governor(&mut cur),
        _ => {
            fuzz_collar_enforcer(data, &mut cur);
            fuzz_collar_audit_ring(data, &mut cur);
            fuzz_sexacpi_fan_curve(&mut cur);
            fuzz_sexacpi_sleep_state(&mut cur);
            fuzz_sexacpi_power_governor(&mut cur);
        }
    }
});
