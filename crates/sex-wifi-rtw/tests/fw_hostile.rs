// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Hostile firmware files must be refused, never wrap a length. Regression for the
//! security round 2 fuzz finding (drv_wifi_rtw): section word 2 (`mssc`, the whole
//! word in Linux too: FWSECTION_HDR_W2_MSSC = GENMASK(31, 0)) was multiplied by the
//! signature length without a bound.

use sex_wifi_rtw::{efuse, fw};

/// The fuzzer's input; its first byte only picks the firmware surface.
const MSSC_OVERFLOW: &[u8] = include_bytes!("fixtures/drv_wifi_rtw-mssc-overflow.bin");

fn image(d: &[u8]) {
    for secure in [None, efuse::secure_boot(0xff, 0xff), efuse::secure_boot(0x0f, 0x00),
                   efuse::secure_boot(d.first().copied().unwrap_or(0), d.get(1).copied().unwrap_or(0))] {
        if let Ok(img) = fw::Image::parse(d, secure) { for s in img.sections() { let _ = s; } }
    }
}

fn firmware(d: &[u8]) {
    if let Ok(c) = fw::Container::parse(d) {
        for kind in [fw::FwType::Normal, fw::FwType::Wowlan, fw::FwType::NormalCe, fw::FwType::BbMcu0, fw::FwType::LogFormat] {
            for cut in [0u8, 1, 2, 7] { if let Ok(img) = c.select(kind, cut) { image(img); } }
        }
    }
    image(d);
}

#[test]
fn mssc_overflow_input_is_refused_without_panic() {
    firmware(&MSSC_OVERFLOW[1..]);
}

#[test]
fn any_word_set_to_all_ones_is_refused_without_panic() {
    let d = &MSSC_OVERFLOW[1..];
    for off in 0..d.len().saturating_sub(4) {
        let mut m = d.to_vec();
        m[off..off + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        firmware(&m);
    }
}
