// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Slice A5a: the A14's 2560x1600 panel lit at 165 Hz by GOP; the pixel clock
//! read from the DP DTO, and refresh lowered by stretching the vertical total.
use std::collections::HashMap;
use sex_gpu_amd::refresh::{self, Refusal};
use sex_gpu_amd::regs::*;
use sex_gpu_amd::{identify, Mmio};

#[derive(Default)]
struct Regs { r: HashMap<u32, u32>, lock_stuck: bool, log: Vec<(u32, u32)> }
impl Mmio for Regs {
    fn read(&mut self, o: u32) -> u32 {
        let v = *self.r.get(&o).unwrap_or(&0);
        // The lock status follows the lock request unless the OTG is wedged.
        if (0..4).any(|i| o == otg(i, 0x1B89)) && !self.lock_stuck {
            return (v & !refresh::UPDATE_LOCK_STATUS) | if v & refresh::MASTER_UPDATE_LOCK != 0 { refresh::UPDATE_LOCK_STATUS } else { 0 };
        }
        v
    }
    fn write(&mut self, o: u32, v: u32) { self.log.push((o, v)); self.r.insert(o, v); }
}

/// 2560x1600: htotal 2720, vtotal 1635, 165 Hz needs 733.788 MHz.
const HT: u32 = 2720;
const VT: u32 = 1635;
const PIX_KHZ: u32 = 733_788;

#[test]
fn dccg_offsets_match_amd_headers() {
    // dcn_3_5_1_offset.h: regDP_DTO1_PHASE 0x0085, regOTG1_PIXEL_RATE_CNTL 0x0084, segment 1 (base 0xC0).
    assert_eq!(refresh::dccg(1, refresh::DP_DTO_PHASE), (0xC0 + 0x85) * 4);
    assert_eq!(refresh::dccg(1, refresh::OTG_PIXEL_RATE_CNTL), (0xC0 + 0x84) * 4);
    // regOTG0_OTG_V_TOTAL_MIN 0x1b30, regOTG0_OTG_MASTER_UPDATE_LOCK 0x1b89 (3.1.4: 0x1b8a, 2.1: 0x1b8b).
    let halo = identify(0x1002, 0x1586).unwrap();
    assert_eq!(refresh::otg_master_update_lock(halo.layout, halo.dcn), 0x1B89);
    let ph = identify(0x1002, 0x15BF).unwrap();
    assert_eq!(refresh::otg_master_update_lock(ph.layout, ph.dcn), 0x1B8A);
    let rn = identify(0x1002, 0x1636).unwrap();
    assert_eq!(refresh::otg_master_update_lock(rn.layout, rn.dcn), 0x1B8B);
}

#[test]
fn pixel_clock_from_the_dp_dto() {
    let mut r = Regs::default();
    r.write(refresh::dccg(0, refresh::OTG_PIXEL_RATE_CNTL), refresh::DP_DTO_ENABLE);
    r.write(refresh::dccg(0, refresh::DP_DTO_PHASE), PIX_KHZ * 1000);
    r.write(refresh::dccg(0, refresh::DP_DTO_MODULO), 600_000_000);
    // A DTO above its modulo (or off) is not a clock SexOS trusts.
    assert_eq!(refresh::read_dto(&mut r, 0).pixel_khz(), None);
    r.write(refresh::dccg(0, refresh::DP_DTO_MODULO), 810_000_000);
    let d = refresh::read_dto(&mut r, 0);
    assert_eq!(d.pixel_khz(), Some(PIX_KHZ));
    assert_eq!(refresh::refresh_mhz(PIX_KHZ, HT, VT), 165_000);
    r.write(refresh::dccg(0, refresh::OTG_PIXEL_RATE_CNTL), 0);
    assert_eq!(refresh::read_dto(&mut r, 0).pixel_khz(), None);
}

#[test]
fn lower_rates_stretch_the_vertical_total() {
    let range = Some((48, 165));
    for (hz, want) in [(165, VT), (144, 1873), (120, 2248), (100, 2698), (60, 4496), (48, 5620)] {
        let vt = refresh::plan(PIX_KHZ, HT, VT, hz * 1000, range).unwrap();
        assert_eq!(vt, want, "{hz} Hz");
        assert!(refresh::refresh_mhz(PIX_KHZ, HT, vt).abs_diff(hz * 1000) < hz * 5, "{hz} Hz within 0.5 %");
    }
    assert_eq!(refresh::plan(PIX_KHZ, HT, VT, 240_000, None), Err(Refusal::AboveBoot));
    assert_eq!(refresh::plan(PIX_KHZ, HT, VT, 40_000, range), Err(Refusal::OutsideRange));
    assert_eq!(refresh::plan(PIX_KHZ, HT, VT, 2_000, None), Err(Refusal::TooLong));
    assert_eq!(refresh::plan(0, HT, VT, 60_000, None), Err(Refusal::NoClock));
}

#[test]
fn apply_is_one_locked_update() {
    let asic = identify(0x1002, 0x1586).unwrap();
    let mut r = Regs::default();
    refresh::apply(&mut r, &asic, 0, 4496, 10).unwrap();
    let lock = otg(0, 0x1B89);
    let writes: Vec<u32> = r.log.iter().map(|(o, _)| *o).collect();
    assert_eq!(writes.first(), Some(&lock));
    assert_eq!(writes.last(), Some(&lock));
    for reg in [OTG_V_TOTAL, refresh::OTG_V_TOTAL_MIN, refresh::OTG_V_TOTAL_MAX] { assert_eq!(r.r[&otg(0, reg)], 4495); }
    assert_eq!(r.r[&lock] & refresh::MASTER_UPDATE_LOCK, 0, "unlocked again");
    // A wedged OTG never confirms the lock: nothing is written, the lock is dropped.
    let mut r = Regs { lock_stuck: true, ..Default::default() };
    assert!(matches!(refresh::apply(&mut r, &asic, 0, 4496, 10), Err(Refusal::Device(_))));
    assert!(!r.r.contains_key(&otg(0, OTG_V_TOTAL)));
    assert_eq!(r.r[&otg(0, 0x1B89)] & refresh::MASTER_UPDATE_LOCK, 0);
}

#[test]
fn edid_range_descriptor() {
    let mut e = vec![0u8; 128];
    e[72..90].copy_from_slice(&[0, 0, 0, 0xFD, 0, 48, 165, 250, 250, 80, 0, 0x0A, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20]);
    assert_eq!(refresh::edid_vertical_range(&e), Some((48, 165)));
    e[76] = 0x2;
    assert_eq!(refresh::edid_vertical_range(&e), Some((48, 255)));
    assert_eq!(refresh::edid_vertical_range(&e[..100]), None);
    assert_eq!(refresh::edid_vertical_range(&[0u8; 128]), None);
}
