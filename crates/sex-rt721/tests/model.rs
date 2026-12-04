// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The RT721 driver against a modelled codec: byte registers, MBQ pairs, the
//! status and calibration registers Linux's sequences poll, and a write log.
use std::collections::HashMap;

use sex_rt721::regs::*;
use sex_rt721::*;

#[derive(Default)]
struct Codec {
    regs: HashMap<u32, u8>,
    log: Vec<(u32, u8)>,
    slept_us: u64,
    /// FUNCTION_STATUS of functions 1, 2, 4 as the part reports it.
    status: u8,
}

impl Codec {
    fn new(product: u16) -> Codec {
        let mut c = Codec { status: FUNCTION_NEEDS_INITIALIZATION, ..Default::default() };
        c.set16(index(VENDOR_REG, JD_PRODUCT_NUM), product);
        // Calibration results settle at once; the -U calibration is never busy.
        c.set16(0x0581003a, 0x0011);
        c.set16(0x0581003b, 0x1234);
        c
    }
    fn set16(&mut self, a: u32, v: u16) { self.regs.insert(a, v as u8); self.regs.insert(mbq(a), (v >> 8) as u8); }
    fn get16(&self, a: u32) -> Option<u16> {
        Some(*self.regs.get(&a)? as u16 | (*self.regs.get(&mbq(a)).unwrap_or(&0) as u16) << 8)
    }
    fn wrote(&self, a: u32) -> bool { self.log.iter().any(|w| w.0 == a) }
    fn writes_to(&self, a: u32) -> Vec<u8> { self.log.iter().filter(|w| w.0 == a).map(|w| w.1).collect() }
}

impl Bus for Codec {
    fn read(&mut self, addr: u32) -> Result<u8, Error> {
        for f in [FUNC_JACK, FUNC_MIC_ARRAY, FUNC_AMP] {
            if addr == ctl(f, ENT0, CTL_FUNC_STATUS, 0) { return Ok(self.status); }
        }
        Ok(*self.regs.get(&addr).unwrap_or(&0))
    }
    fn write(&mut self, addr: u32, value: u8) -> Result<(), Error> {
        self.log.push((addr, value));
        self.regs.insert(addr, value);
        Ok(())
    }
    fn delay_us(&mut self, us: u32) { self.slept_us += us as u64; }
}

fn attached(product: u16, jack: bool) -> Rt721<Codec> {
    let mut rt = Rt721::new(Codec::new(product), jack);
    rt.attach().unwrap();
    rt
}

#[test]
fn addresses_follow_the_sdca_layout() {
    assert_eq!(ctl(1, 0x05, 1, 1), 0x4040_0289);
    // Entity bit 6 and control bits 5:4 move to bits 21 and 20:19.
    assert_eq!(ctl(4, 0x42, 0x30, 0), 1 << 30 | 4 << 22 | 1 << 21 | 0x02 << 7 | 3 << 19);
    assert_eq!(index(HDA_SDCA_FLOAT, ENT_FLOAT_CTL9), 0x0610_005a);
    assert_eq!(mbq(0x0610_005a), 0x0610_205a);
}

#[test]
fn a_16_bit_value_sends_its_high_byte_first() {
    let rt = attached(0x00, false);
    let log = &rt.bus.log;
    let a = index(RC_CALIB_CTRL, RC_CALIB_CTRL0);
    let i = log.iter().position(|w| *w == (mbq(a), 0x0b)).unwrap();
    assert_eq!(log[i + 1], (a, 0x00));
}

#[test]
fn the_s_part_gets_linux_setup_on_first_attach() {
    let rt = attached(0x00, true);
    assert_eq!(rt.wf_id, Some(WF_S));
    let c = &rt.bus;
    // The jack interrupts are armed on attach, then the software reset comes
    // first (VD_HIDDEN_CTRL bit 14, HDA legacy reset bit 0).
    assert_eq!(&c.log[..2], &[(0x5c, 1), (0x5d, 1)]);
    assert_eq!(c.log[2], (mbq(index(VENDOR_REG, VD_HIDDEN_CTRL)), 0x40));
    assert_eq!(c.get16(index(HDA_SDCA_FLOAT, HDA_LEGACY_RESET_CTL)), Some(0x0001));
    // Mic, amp and jack functions set up and their NEEDS_INIT flags cleared.
    for f in [FUNC_MIC_ARRAY, FUNC_AMP, FUNC_JACK] {
        assert_eq!(c.writes_to(ctl(f, ENT0, CTL_FUNC_STATUS, 0)), vec![FUNCTION_NEEDS_INITIALIZATION]);
    }
    assert_eq!(c.regs[&0x2f5c], 0x25);
    assert_eq!(c.get16(index(HDA_SDCA_FLOAT, CH_FLOAT_CTL3)), Some(0x0304));
    assert_eq!(c.regs[&ctl(FUNC_AMP, ENT_OT23, CTL_VENDOR_DEF, 0)], 0x04);
    assert!(!c.wrote(0x2f54));
    // Read-modify-writes come from Linux's cache: CBJ_A0_GAT_CTRL1 cannot be read,
    // so its last write (0x2e05) is the base: 0x2e05 & !0xf | 3.
    assert_eq!(c.get16(index(CBJ_CTRL, CBJ_A0_GAT_CTRL1)), Some(0x2e03));
    // IMP_SEN_CTRL11 is cached too: 0x180f & !0x1c | 0x4.
    assert_eq!(c.get16(IMP_SEN_CTRL11), Some(0x1807));
    // MISC_CTL from its default 0x0007: bit 1 then bit 0 cleared.
    let misc = index(HDA_SDCA_FLOAT, MISC_CTL);
    assert_eq!(c.writes_to(misc), vec![0x05, 0x04]);
    // ADC_BIAS_CTRL3 bit 2 set by update; JD_1PIN_GAT_CTRL1 from default 0xe000.
    assert_eq!(c.get16(ADC_BIAS_CTRL3), Some(0x0004));
    assert_eq!(c.get16(index(JD_CTRL, JD_1PIN_GAT_CTRL1)), Some(0xe000));
    // The jack's interrupts and mode setup.
    assert_eq!(c.regs[&0x5c], 1);
    assert_eq!(c.regs[&0x5d], 1);
    assert_eq!(c.get16(index(HDA_SDCA_FLOAT, HDA_LEGACY_UAJ_CTL)), Some(0x036e));
    assert_eq!(c.get16(index(HDA_SDCA_FLOAT, GE_REL_CTRL1)) .unwrap() & 0x4000, 0x4000);
    // The jack preset ends with Linux's 500 ms settle.
    assert!(c.slept_us >= 500_000);
}

#[test]
fn ucm_boot_values_reach_the_mixer() {
    let rt = attached(0x00, true);
    let c = &rt.bus;
    // Mic routing: ADC 07 = DMIC1 (L rising, R falling edge), ADC 10 = DMIC2, ADC 09 = MIC2.
    assert_eq!(c.get16(index(HDA_SDCA_FLOAT, HDA_LEGACY_MUX_CTL0)), Some(0x00e4));
    // Full capture gain (+30 dB) on all four mic channels and the headset mic.
    for ch in 1..=4 { assert_eq!(c.get16(ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_VOLUME, ch)), Some(0x1e00)); }
    assert_eq!(c.get16(ctl(FUNC_JACK, ENT_USER_FU0F, CTL_FU_VOLUME, CH_L)), Some(0x1e00));
    // Playback step 87 of 87 is 0 dB, already the default: not written.
    assert!(!c.wrote(ctl(FUNC_AMP, ENT_USER_FU06, CTL_FU_VOLUME, CH_L)));
    // Headset boost step 1 = 0 dB, from the default 0xfe00.
    assert_eq!(c.get16(ctl(FUNC_JACK, ENT_PLATFORM_FU44, CTL_FU_CH_GAIN, CH_R)), Some(0x0000));
    // Mic switches on, but the mics stay muted until their stream powers up.
    for ch in 1..=4 { assert_eq!(c.regs[&ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_MUTE, ch)], 1); }
}

#[test]
fn the_u_part_takes_its_own_branches() {
    // wf_id 1, hardware version 3 (VD).
    let rt = attached(0x13, false);
    assert_eq!((rt.wf_id, rt.hw_vid), (Some(WF_U), 3));
    let c = &rt.bus;
    assert_eq!(c.regs[&0x2f5c], 0x01);
    assert_eq!(c.regs[&0x2f52], 0x00);
    assert_eq!(c.regs[&0x2f54], 0x00);
    assert_eq!(c.get16(index(HDA_SDCA_FLOAT, CH_FLOAT_CTL5)), Some(0x0304));
    assert_eq!(c.get16(index(VENDOR_ANA_CTL, 0x20)), Some(0xffb7));
    assert_eq!(c.get16(index(CBJ_CTRL, CBJ_A0_GAT_CTRL1)), Some(0x2e05));
    assert_eq!(c.get16(0x5810100), Some(0x8006));
    // The U part's playback range is 0x7b steps; UCM's step 87 is -27 dB there.
    assert_eq!(rt.playback_max(), 0x7b);
    assert_eq!(c.get16(ctl(FUNC_AMP, ENT_USER_FU06, CTL_FU_VOLUME, CH_L)), Some(0xe500));
    // Version VB uses another CBJ value.
    let rt = attached(0x11, false);
    assert_eq!(rt.bus.get16(index(CBJ_CTRL, CBJ_A0_GAT_CTRL1)), Some(0x2205));
}

#[test]
fn presets_rerun_only_when_the_part_asks() {
    let mut rt = attached(0x00, false);
    rt.detach();
    rt.bus.status = 0;
    rt.bus.log.clear();
    rt.attach().unwrap();
    assert!(!rt.bus.wrote(ctl(FUNC_AMP, ENT0, CTL_FUNC_STATUS, 0)));
    assert!(!rt.bus.wrote(mbq(index(VENDOR_REG, VD_HIDDEN_CTRL))), "no second reset");
    rt.detach();
    rt.bus.status = FUNCTION_NEEDS_INITIALIZATION;
    rt.attach().unwrap();
    assert_eq!(rt.bus.writes_to(ctl(FUNC_AMP, ENT0, CTL_FUNC_STATUS, 0)), vec![FUNCTION_NEEDS_INITIALIZATION]);
}

#[test]
fn paths_power_up_like_dapm() {
    let mut rt = attached(0x00, false);
    rt.set_rate(Path::Speakers, 48_000, 2).unwrap();
    rt.bus.log.clear();
    rt.power_up(Path::Speakers).unwrap();
    let pde = ctl(FUNC_AMP, ENT_PDE41, CTL_REQ_POWER_STATE, 0);
    assert_eq!(rt.bus.log[0], (pde, 0));
    assert_eq!(&rt.bus.log[1..], &[
        (ctl(FUNC_AMP, ENT_USER_FU06, CTL_FU_MUTE, 1), 0), (ctl(FUNC_AMP, ENT_USER_FU06, CTL_FU_MUTE, 2), 0),
        (ctl(FUNC_AMP, ENT_PDE23, CTL_FU_MUTE, 1), 0), (ctl(FUNC_AMP, ENT_PDE23, CTL_FU_MUTE, 2), 0),
    ]);
    rt.power_down(Path::Speakers).unwrap();
    assert_eq!(*rt.bus.log.last().unwrap(), (pde, 3));
    // Mics: PDE 2A on, then the four channels unmuted (switches on from UCM).
    rt.bus.log.clear();
    rt.power_up(Path::Mics).unwrap();
    assert_eq!(rt.bus.log[0], (ctl(FUNC_MIC_ARRAY, ENT_PDE2A, CTL_REQ_POWER_STATE, 0), 0));
    for ch in 1..=4 { assert_eq!(rt.bus.regs[&ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_MUTE, ch)], 0); }
    // Headphones wait 100 ms between power and unmute.
    let before = rt.bus.slept_us;
    rt.power_up(Path::Headphones).unwrap();
    assert_eq!(rt.bus.slept_us - before, 100_000);
    // Rates the DAIs do not list, and too many channels, are refused.
    assert_eq!(rt.bus.regs[&ctl(FUNC_AMP, ENT_CS31, CTL_SAMPLE_FREQ_INDEX, 0)], 0x09);
    assert_eq!(rt.set_rate(Path::Speakers, 32_000, 2), Err(Error::Unsupported));
    assert_eq!(rt.set_rate(Path::Speakers, 48_000, 4), Err(Error::Unsupported));
    assert!(rt.set_rate(Path::Mics, 48_000, 4).is_ok());
}

#[test]
fn gains_match_linux_formulas() {
    assert_eq!(dac_gain(0x57, 0x57), 0);
    assert_eq!(dac_gain(0, 0x57), 0xbec0); // -65.25 dB
    assert_eq!(adc_gain(0x3f, 0x3f), 0x1e00); // +30 dB
    assert_eq!(adc_gain(0, 0x3f), 0xeec0); // -17.25 dB
    assert_eq!((headset_boost(0), headset_boost(1), headset_boost(0x15)), (0x8000, 0, 0x2800));
    assert_eq!(Path::Mics.port(), 6);
    assert_eq!(button_bits(&[0x04, 0x00]), JACK_BTN_0);
    assert_eq!(button_bits(&[0x10, 0x80]), JACK_BTN_2 | JACK_BTN_1);
}

#[test]
fn a_u_part_reports_a_headset_and_a_button() {
    let mut rt = attached(0x10, true);
    rt.bus.regs.insert(0x58, 1); // SDCA_0: jack
    assert_eq!(rt.interrupt(true).unwrap(), Some(280));
    // Cleared by writing the flag back.
    assert!(rt.bus.writes_to(0x58).contains(&1));
    rt.bus.regs.insert(ctl(FUNC_JACK, ENT_GE49, CTL_DETECTED_MODE, 0), 0x05);
    let r = rt.jack_detect().unwrap().unwrap();
    assert_eq!(r, JackReport { state: JACK_HEADSET, release: false, button_check_ms: None });
    assert_eq!(rt.bus.regs[&ctl(FUNC_JACK, ENT_GE49, CTL_SELECTED_MODE, 0)], 0x05);
    // A button: SDCA_8, host owns the message, report id 0x11, button nibble 4.
    rt.bus.regs.insert(0x58, 0);
    rt.bus.regs.insert(0x59, 1);
    rt.bus.regs.insert(ctl(FUNC_HID, ENT_HID01, CTL_HIDTX_CURRENT_OWNER, 0), 0);
    rt.bus.regs.insert(ctl(FUNC_HID, ENT_HID01, CTL_HIDTX_MESSAGE_OFFSET, 0), 0);
    for (i, b) in [0x11u8, 0x04, 0x00].iter().enumerate() { rt.bus.regs.insert(BUF_ADDR_HID1 + i as u32, *b); }
    rt.interrupt(true).unwrap();
    let r = rt.jack_detect().unwrap().unwrap();
    assert_eq!(r, JackReport { state: JACK_HEADSET | JACK_BTN_0, release: true, button_check_ms: Some(200) });
    // The message buffer went back to the part.
    assert_eq!(rt.bus.regs[&ctl(FUNC_HID, ENT_HID01, CTL_HIDTX_CURRENT_OWNER, 0)], 1);
    // Unplugged: the button check clears the jack.
    rt.bus.regs.insert(ctl(FUNC_JACK, ENT_GE49, CTL_DETECTED_MODE, 0), 0);
    assert_eq!(rt.button_check().unwrap().state, 0);
}

#[test]
fn an_s_part_senses_impedance_before_reporting() {
    let mut rt = attached(0x00, true);
    rt.bus.set16(index(JD_CTRL, JD_1PIN_GAT_STA1), 1); // plugged
    rt.bus.set16(IMP_SEN_CTRL13, 0x7000); // a speaker-like load
    rt.bus.regs.insert(0x58, 1);
    assert_eq!(rt.interrupt(true).unwrap(), Some(280));
    rt.bus.log.clear();
    // First pass: impedance sensing only, nothing reported yet.
    assert_eq!(rt.jack_detect().unwrap(), None);
    let cbj = mbq(index(CBJ_CTRL, CBJ_A0_GAT_CTRL1));
    // Speaker load: 0x8c00 set, then bit 15 cleared (from the cached 0x2e03).
    assert_eq!(rt.bus.writes_to(cbj), vec![0xae, 0x2e]);
    // The codec's next interrupt (int_cnt 1) reads the detected mode.
    rt.bus.regs.insert(ctl(FUNC_JACK, ENT_GE49, CTL_DETECTED_MODE, 0), 0x03);
    rt.interrupt(true).unwrap();
    let r = rt.jack_detect().unwrap().unwrap();
    assert_eq!(r.state, JACK_HEADPHONE);
    // Unplugged: state resets and the empty jack is reported.
    rt.bus.set16(index(JD_CTRL, JD_1PIN_GAT_STA1), 0);
    rt.bus.regs.insert(ctl(FUNC_JACK, ENT_GE49, CTL_DETECTED_MODE, 0), 0);
    rt.interrupt(true).unwrap();
    assert_eq!(rt.jack_detect().unwrap().unwrap().state, 0);
}

#[test]
fn suspend_masks_the_jack_and_resume_unmasks_it() {
    let mut rt = attached(0x00, true);
    rt.suspend().unwrap();
    assert_eq!((rt.bus.regs[&0x5c], rt.bus.regs[&0x5d]), (0, 0));
    rt.bus.regs.insert(0x58, 1);
    assert_eq!(rt.interrupt(true).unwrap(), None);
    rt.resume().unwrap();
    assert_eq!((rt.bus.regs[&0x5c], rt.bus.regs[&0x5d]), (1, 1));
}

#[test]
fn a_reset_part_gets_its_mixer_back() {
    let mut rt = attached(0x10, true);
    rt.set_mics_boost([2; 4]).unwrap();
    // The part resets: its registers go back to power-on values.
    rt.detach();
    rt.bus.regs.retain(|a, _| *a == index(VENDOR_REG, JD_PRODUCT_NUM) || *a == mbq(index(VENDOR_REG, JD_PRODUCT_NUM)));
    rt.attach().unwrap();
    let c = &rt.bus;
    // UCM's routing, gains and volume and the later boost are all written back.
    assert_eq!(c.get16(index(HDA_SDCA_FLOAT, HDA_LEGACY_MUX_CTL0)), Some(0x00e4));
    assert_eq!(c.get16(ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_VOLUME, 3)), Some(0x1e00));
    assert_eq!(c.get16(ctl(FUNC_AMP, ENT_USER_FU06, CTL_FU_VOLUME, CH_L)), Some(0xe500));
    assert_eq!(c.get16(ctl(FUNC_MIC_ARRAY, ENT_FU15, CTL_FU_CH_GAIN, 4)), Some(0x1400));
    // A mute still at its default (muted until the stream starts) is the part's
    // power-on value, so like Linux it is not rewritten.
    assert_eq!(c.regs.get(&ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_MUTE, 1)), None);
}
