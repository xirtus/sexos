// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Slice A5a: the A14's 2560x1600 panel lit at 165 Hz by GOP; the pixel clock
//! read from the DP DTO (times the ODM segments), and refresh lowered through the
//! OTG's variable-refresh limits as amdgpu's DRR programs them.
use std::collections::HashMap;
use sex_gpu_amd::refresh::{self, Refusal};
use sex_gpu_amd::regs::*;
use sex_gpu_amd::{identify, Mmio};

#[derive(Default)]
struct Regs { r: HashMap<u32, u32>, stuck: bool, log: Vec<(u32, u32)> }
impl Mmio for Regs {
    fn read(&mut self, o: u32) -> u32 {
        let v = *self.r.get(&o).unwrap_or(&0);
        // A DRR update stays pending only on a wedged OTG.
        if (0..4).any(|i| o == otg(i, 0x1B5C)) && self.stuck { return v | refresh::DRR_DBUF_UPDATE_PENDING; }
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
    // regOTG0_OTG_V_TOTAL_MIN 0x1b30, _CONTROL 0x1b33, _DOUBLE_BUFFER_CONTROL 0x1b5c (3.1.4 and 2.1: 0x1b5b).
    assert_eq!((refresh::OTG_V_TOTAL_MIN, refresh::OTG_V_TOTAL_CONTROL), (0x1B30, 0x1B33));
    let halo = identify(0x1002, 0x1586).unwrap();
    assert_eq!(refresh::otg_double_buffer_control(halo.layout), 0x1B5C);
    let ph = identify(0x1002, 0x15BF).unwrap();
    assert_eq!(refresh::otg_double_buffer_control(ph.layout), 0x1B5B);
    let rn = identify(0x1002, 0x1636).unwrap();
    assert_eq!(refresh::otg_double_buffer_control(rn.layout), 0x1B5B);
}

#[test]
fn pixel_clock_from_the_dp_dto() {
    let mut r = Regs::default();
    // DCN 3.5's DPREFCLK comes from the SMU, nominally 600 MHz (amdgpu dcn35_clk_mgr); the
    // DTO cannot run faster than it, so a 733.788 MHz stream needs ODM 2:1 at boot.
    r.write(refresh::dccg(0, refresh::OTG_PIXEL_RATE_CNTL), refresh::DP_DTO_ENABLE);
    r.write(refresh::dccg(0, refresh::DP_DTO_PHASE), PIX_KHZ * 1000);
    r.write(refresh::dccg(0, refresh::DP_DTO_MODULO), 600_000_000);
    // A DTO above its modulo (or off) is not a clock SexOS trusts.
    assert_eq!(refresh::read_dto(&mut r, 0).pixel_khz(), None);
    r.write(refresh::dccg(0, refresh::DP_DTO_PHASE), PIX_KHZ / 2 * 1000);
    assert_eq!(refresh::read_dto(&mut r, 0).pixel_khz(), Some(PIX_KHZ / 2));
    // One segment (SEG1 unused = 0xF): the DTO is the stream clock.
    let sel = at(refresh::OPTC_DATA_SOURCE_SELECT);
    r.write(sel, 0xF << 20);
    assert_eq!(refresh::odm_segments(&mut r, 0), 1);
    // ODM 2:1 (field 1, SEG1 = OPP 1): twice the DTO.
    r.write(sel, 1 | 1 << 20 | 0 << 16);
    assert_eq!(refresh::odm_segments(&mut r, 0), 2);
    assert_eq!(refresh::stream_pixel_khz(&mut r, 0), Some(PIX_KHZ));
    assert_eq!(refresh::refresh_mhz(PIX_KHZ, HT, VT), 165_000);
    // Field says two but SEG1 is 0xF: amdgpu's VBIOS workaround reads one.
    r.write(sel, 1 | 0xF << 20);
    assert_eq!(refresh::odm_segments(&mut r, 0), 1);
    // ODM1's register is 0x10 dwords on (dcn_3_5_1_offset.h regODM1_OPTC_DATA_SOURCE_SELECT 0x1adb).
    assert_eq!(at(refresh::OPTC_DATA_SOURCE_SELECT + refresh::ODM_STRIDE), (SEG2 + 0x1ADB) * 4);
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
fn apply_programs_drr_like_amdgpu_and_restores() {
    let asic = identify(0x1002, 0x1586).unwrap();
    let (ctl, dbuf) = (otg(1, refresh::OTG_V_TOTAL_CONTROL), otg(1, 0x1B5C));
    let mut r = Regs::default();
    // Firmware: fixed timing (no DRR), DBUF mode 0, some unrelated control bits set.
    r.write(otg(1, OTG_V_TOTAL), VT - 1);
    r.write(ctl, 0x0002_0000 | refresh::FORCE_LOCK_ON_EVENT | 0x0000_0300);
    r.write(dbuf, 0x0000_0100);
    let saved = refresh::save(&mut r, &asic, 1);
    refresh::apply(&mut r, &asic, 1, 4496, 10).unwrap();
    assert_eq!((r.r[&otg(1, refresh::OTG_V_TOTAL_MIN)], r.r[&otg(1, refresh::OTG_V_TOTAL_MAX)]), (4495, 4495));
    // MIN_SEL and MAX_SEL on, lock-on-event and the min mask off, the rest kept; V_TOTAL untouched.
    assert_eq!(r.r[&ctl], 0x0000_0300 | refresh::V_TOTAL_MIN_SEL | refresh::V_TOTAL_MAX_SEL);
    assert_eq!(r.r[&otg(1, OTG_V_TOTAL)], VT - 1);
    assert_eq!(r.r[&dbuf], 0x0200_0100, "latched at start of frame");
    assert_eq!((r.r[&otg(1, 0x1B34)], r.r[&otg(1, 0x1B35)]), (0x7FFF, 0));
    // Release gives back exactly what firmware had.
    refresh::restore(&mut r, &asic, 1, &saved, 10).unwrap();
    assert_eq!(r.r[&ctl], 0x0002_0000 | refresh::FORCE_LOCK_ON_EVENT | 0x0000_0300);
    assert_eq!((r.r[&otg(1, refresh::OTG_V_TOTAL_MIN)], r.r[&otg(1, refresh::OTG_V_TOTAL_MAX)], r.r[&dbuf]), (0, 0, 0x0000_0100));
    // A wedged OTG never latches: reported, not hung.
    let mut r = Regs { stuck: true, ..Default::default() };
    assert!(matches!(refresh::apply(&mut r, &asic, 1, 4496, 10), Err(Refusal::Device(_))));
    // DCN 3.1 and 2.1 keep the double-buffer control at 0x1B5B and have no V_COUNT_STOP;
    // 2.x also clears MIN_MASK_EN.
    for dev in [0x15BF, 0x1636] {
        let a = identify(0x1002, dev).unwrap();
        let mut r = Regs::default();
        r.write(otg(0, refresh::OTG_V_TOTAL_CONTROL), refresh::SET_V_TOTAL_MIN_MASK_EN);
        refresh::apply(&mut r, &a, 0, 2000, 10).unwrap();
        assert_eq!(r.r[&otg(0, 0x1B5B)], refresh::DRR_DBUF_MODE_FRAME);
        assert!(!r.r.contains_key(&otg(0, 0x1B34)));
        let en = if dev == 0x1636 { 0 } else { refresh::SET_V_TOTAL_MIN_MASK_EN };
        assert_eq!(r.r[&otg(0, refresh::OTG_V_TOTAL_CONTROL)], en | 3);
    }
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
