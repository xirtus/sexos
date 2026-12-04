// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Realtek RT721 SDCA codec: the speakers, the headset jack and the built-in
//! microphones of SoundWire laptops such as the ASUS TUF A14 (2026).
//!
//! No public datasheet exists. Every register value, sequence, delay and
//! decision here is a fact about the chip learned from Linux's driver
//! (`sound/soc/codecs/rt721-sdca*.{c,h}` and `rt-sdw-common.c`), its register-map tables, the
//! SoundWire bus core and regmap-sdw-mbq it runs on, the generic SoundWire machine
//! code (`sound/soc/sdw_utils/`) and the ALSA UCM profile (`ucm2/codecs/rt721/init.conf`)
//! that sets the mixer on Linux. No Linux code is copied; the code is our own: SexOS has no ALSA, DAPM or
//! regmap, so their effects are spelled out step by step. Where Linux's behaviour
//! depends on its register cache, [`Cache`] reproduces that cache so the codec
//! receives the same values.
//!
//! The crate does not know the bus. The caller gives a [`Bus`] that reads and
//! writes one byte of this device (SoundWire paging is the bus's job) and can wait.
#![no_std]

pub mod regs;

use regs::*;

/// One SoundWire peripheral's registers, as the bus sees them.
pub trait Bus {
    fn read(&mut self, addr: u32) -> Result<u8, Error>;
    fn write(&mut self, addr: u32, value: u8) -> Result<(), Error>;
    fn delay_us(&mut self, us: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The bus command failed (NAK or no answer).
    Bus,
    /// A read of a register the codec cannot read and Linux has no cached value for.
    Unreadable(u32),
    /// A rate, path or channel count the codec's DAIs do not offer.
    Unsupported,
}

/// JD_PRODUCT_NUM bits 7:4 (Linux `wf_id`): 0 is the RT721-S, 1 the RT721-U.
/// Linux tests for S in most places and for U in one (the amp's 0x2f54), so an
/// unknown value takes the U branches except there; we keep the raw value to do
/// the same.
pub const WF_S: u8 = 0;
pub const WF_U: u8 = 1;

/// RT721-U hardware versions that change a setting (`enum rt721u_hw_ver`).
pub const U_VB: u8 = 1;
pub const U_VD: u8 = 3;

// Jack report bits (our own encoding of what Linux reports through ALSA jacks).
pub const JACK_HEADPHONE: u32 = 1 << 0;
pub const JACK_MICROPHONE: u32 = 1 << 1;
pub const JACK_HEADSET: u32 = JACK_HEADPHONE | JACK_MICROPHONE;
pub const JACK_BTN_0: u32 = 1 << 4;
pub const JACK_BTN_1: u32 = 1 << 5;
pub const JACK_BTN_2: u32 = 1 << 6;
pub const JACK_BTN_3: u32 = 1 << 7;

/// The codec's audio paths and the SoundWire data port each uses
/// (`rt721_sdca_pcm_hw_params`, `rt721_sdca_read_prop`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Path { Headphones, Speakers, HeadsetMic, Mics }

impl Path {
    pub const fn port(self) -> u8 {
        match self { Path::Headphones => 1, Path::HeadsetMic => 2, Path::Speakers => 3, Path::Mics => 6 }
    }
    /// Most channels the path's DAI takes (aif1/aif2: 2, aif3: 4).
    pub const fn max_channels(self) -> u32 { if matches!(self, Path::Mics) { 4 } else { 2 } }
    pub const fn playback(self) -> bool { matches!(self, Path::Headphones | Path::Speakers) }
}

/// Every RT721 data port uses the simplified channel-prepare state machine with
/// a 10 ms timeout (`rt721_sdca_read_prop`).
pub const PORT_SIMPLE_PREPARE: bool = true;
pub const PORT_PREPARE_TIMEOUT_MS: u32 = 10;
/// What the bus core must set up once the RT721 is numbered (`rt721_sdca_read_prop`):
/// SCP_INTMASK1 = bus clash | parity, and the parity flag is not valid at start.
pub const SCP_INT1_MASK: u8 = 1 << 1 | 1 << 0;
pub const INVALID_INITIAL_PARITY: bool = true;
/// Clock-stop timeout in ms (`prop->clk_stop_timeout`).
pub const CLOCK_STOP_TIMEOUT_MS: u32 = 1380;
/// Rates the DAIs offer (`RT721_STEREO_RATES`).
pub const DAI_RATES: [u32; 4] = [44_100, 48_000, 96_000, 192_000];

// SCP registers the driver touches directly (sdw_registers.h).
const SCP_SDCA_INT1: u32 = 0x58;
const SCP_SDCA_INT2: u32 = 0x59;
const SCP_SDCA_INTMASK1: u32 = 0x5c;
const SCP_SDCA_INTMASK2: u32 = 0x5d;
const DP0_INT: u32 = 0x02;
const SDCA_0: u8 = 1 << 0;
const SDCA_8: u8 = 1 << 0;
const DP0_SDCA_CASCADE: u8 = 1 << 3;

// ── Linux's register cache ─────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum Map { Byte, Mbq }

const CACHE_SLOTS: usize = 384;

/// Linux keeps one maple-tree cache per register map: defaults first, then every
/// value written or read from a non-volatile register.
pub struct Cache { slots: [(u32, u16, u8); CACHE_SLOTS], used: usize }

impl Cache {
    pub fn new() -> Cache {
        let mut c = Cache { slots: [(0, 0, 0); CACHE_SLOTS], used: 0 };
        for &(a, v) in BYTE_DEFAULTS { c.put(Map::Byte, a, v); }
        for &(a, v) in MBQ_DEFAULTS { c.put(Map::Mbq, a, v); }
        c
    }
    fn tag(m: Map) -> u8 { if m == Map::Byte { 1 } else { 2 } }
    fn get(&self, m: Map, a: u32) -> Option<u16> {
        self.slots[..self.used].iter().find(|s| s.2 == Self::tag(m) && s.0 == a).map(|s| s.1)
    }
    fn put(&mut self, m: Map, a: u32, v: u16) {
        let t = Self::tag(m);
        if let Some(s) = self.slots[..self.used].iter_mut().find(|s| s.2 == t && s.0 == a) { s.1 = v; return; }
        // The setup sequences touch far fewer registers than there are slots; if
        // one ever runs out, the oldest non-default entry gives way.
        if self.used == CACHE_SLOTS { self.slots.copy_within(BYTE_DEFAULTS.len() + MBQ_DEFAULTS.len() + 1.., BYTE_DEFAULTS.len() + MBQ_DEFAULTS.len()); self.used -= 1; }
        self.slots[self.used] = (a, v, t);
        self.used += 1;
    }
    fn default_of(m: Map, a: u32) -> Option<u16> {
        let table = if m == Map::Byte { BYTE_DEFAULTS } else { MBQ_DEFAULTS };
        table.iter().find(|d| d.0 == a).map(|d| d.1)
    }
    /// The cached registers `regcache_sync` would write back, in address order
    /// after `after`: those whose value differs from the default.
    fn next_dirty(&self, m: Map, after: Option<u32>) -> Option<(u32, u16)> {
        self.slots[..self.used].iter()
            .filter(|s| s.2 == Self::tag(m) && after.is_none_or(|a| s.0 > a) && Self::default_of(m, s.0) != Some(s.1))
            .min_by_key(|s| s.0)
            .map(|s| (s.0, s.1))
    }
}

impl Default for Cache { fn default() -> Self { Self::new() } }

// ── The driver ─────────────────────────────────────────────────────────

/// What the caller should do after an interrupt or a jack check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JackReport {
    /// The jack state to publish (JACK_* bits).
    pub state: u32,
    /// A button press was in `state`: publish `state` without buttons right after.
    pub release: bool,
    /// Call [`Rt721::button_check`] after this many ms.
    pub button_check_ms: Option<u32>,
}

pub struct Rt721<B: Bus> {
    pub bus: B,
    cache: Cache,
    /// JD_PRODUCT_NUM bits 7:4, read on the first attach.
    pub wf_id: Option<u8>,
    pub hw_vid: u8,
    /// A jack is wired to the codec (Linux: the machine driver set `hs_jack`).
    pub jack: bool,
    first_hw_init: bool,
    hw_init: bool,
    disable_irq: bool,
    // Jack state (`struct rt721_sdca_priv`).
    jack_type: u32,
    imp_sensing_done: bool,
    imp_sensing_ongoing: bool,
    last_real_jd: i32,
    int_cnt: u32,
    scp_sdca_stat1: u8,
    scp_sdca_stat2: u8,
    jack_work_pending: bool,
    // Mixer switches (ALSA controls) and the DAPM half of the capture mutes.
    fu1e_dapm_mute: bool,
    fu1e_mixer_mute: [bool; 4],
    fu0f_dapm_mute: bool,
    fu0f_mixer_mute: [bool; 2],
    elapsed_ms: u32,
}

impl<B: Bus> Rt721<B> {
    /// `rt721_sdca_init`: nothing reaches the part until it attaches.
    pub fn new(bus: B, jack: bool) -> Rt721<B> {
        Rt721 {
            bus, cache: Cache::new(), wf_id: None, hw_vid: 0, jack, first_hw_init: false, hw_init: false,
            disable_irq: false, jack_type: 0, imp_sensing_done: false, imp_sensing_ongoing: false, last_real_jd: 0,
            int_cnt: 0, scp_sdca_stat1: 0, scp_sdca_stat2: 0, jack_work_pending: false, fu1e_dapm_mute: true,
            fu1e_mixer_mute: [true; 4], fu0f_dapm_mute: true, fu0f_mixer_mute: [true; 2], elapsed_ms: 0,
        }
    }

    /// The RT721-S branches of Linux's driver.
    pub fn is_s(&self) -> bool { self.wf_id == Some(WF_S) }

    // ── regmap, as Linux uses it ──

    fn delay_us(&mut self, us: u32) { self.elapsed_ms += us / 1000; self.bus.delay_us(us); }
    fn delay_ms(&mut self, ms: u32) { self.delay_us(ms * 1000); }

    fn volatile(m: Map, a: u32) -> bool { if m == Map::Byte { byte_volatile(a) } else { mbq_volatile(a) } }
    fn readable(m: Map, a: u32) -> bool { if m == Map::Byte { byte_readable(a) } else { mbq_readable(a) } }

    fn hw_read(&mut self, m: Map, a: u32) -> Result<u16, Error> {
        let lo = self.bus.read(a)? as u16;
        if m == Map::Byte { return Ok(lo); }
        // regmap-sdw-mbq: low byte at the address, then the high byte at its MBQ alias.
        Ok(lo | (self.bus.read(mbq(a))? as u16) << 8)
    }
    fn hw_write(&mut self, m: Map, a: u32, v: u16) -> Result<(), Error> {
        if m == Map::Mbq { self.bus.write(mbq(a), (v >> 8) as u8)?; }
        self.bus.write(a, v as u8)
    }
    fn read(&mut self, m: Map, a: u32) -> Result<u16, Error> {
        if !Self::volatile(m, a) { if let Some(v) = self.cache.get(m, a) { return Ok(v); } }
        if !Self::readable(m, a) { return Err(Error::Unreadable(a)); }
        let v = self.hw_read(m, a)?;
        if !Self::volatile(m, a) { self.cache.put(m, a, v); }
        Ok(v)
    }
    fn write(&mut self, m: Map, a: u32, v: u16) -> Result<(), Error> {
        if !Self::volatile(m, a) { self.cache.put(m, a, v); }
        self.hw_write(m, a, v)
    }
    /// `regmap_update_bits`: written only when the value changes.
    fn update(&mut self, m: Map, a: u32, mask: u16, v: u16) -> Result<(), Error> {
        let old = self.read(m, a)?;
        let new = old & !mask | v & mask;
        if new != old { self.write(m, a, new)?; }
        Ok(())
    }

    fn bw(&mut self, a: u32, v: u8) -> Result<(), Error> { self.write(Map::Byte, a, v as u16) }
    fn br(&mut self, a: u32) -> Result<u8, Error> { self.read(Map::Byte, a).map(|v| v as u8) }
    fn mw(&mut self, a: u32, v: u16) -> Result<(), Error> { self.write(Map::Mbq, a, v) }
    fn mr(&mut self, a: u32) -> Result<u16, Error> { self.read(Map::Mbq, a) }
    /// `rt_sdca_index_write`.
    fn iw(&mut self, nid: u32, reg: u32, v: u16) -> Result<(), Error> { self.mw(index(nid, reg), v) }
    /// `rt_sdca_index_update_bits`: always writes back; a read Linux cannot do
    /// (no cached value, register unreadable) makes it give up without writing.
    fn iu(&mut self, nid: u32, reg: u32, mask: u16, v: u16) -> Result<(), Error> {
        let a = index(nid, reg);
        match self.mr(a) {
            Ok(old) => self.mw(a, old & !mask | v & mask),
            Err(Error::Unreadable(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }
    /// Raw SCP access (`sdw_read_no_pm` / `sdw_write_no_pm`), outside the cache.
    fn scp_r(&mut self, a: u32) -> Result<u8, Error> { self.bus.read(a) }
    fn scp_w(&mut self, a: u32, v: u8) -> Result<(), Error> { self.bus.write(a, v) }

    /// The register Linux reads for a status/mode control.
    fn func_status(&mut self, fun: u32) -> Result<u8, Error> { self.br(ctl(fun, ENT0, CTL_FUNC_STATUS, 0)) }
    fn clear_needs_init(&mut self, fun: u32) -> Result<(), Error> {
        self.bw(ctl(fun, ENT0, CTL_FUNC_STATUS, 0), FUNCTION_NEEDS_INITIALIZATION)
    }

    // ── Attach and setup ──

    /// The part reported Attached. Runs what Linux runs from `update_status`:
    /// re-arm the jack interrupts, then `rt721_sdca_io_init` once per attach.
    /// The bus core's own setup (clock scale, SCP interrupt mask) comes first;
    /// see [`SCP_INT1_MASK`]. On the first attach the UCM boot mixer values are
    /// applied too.
    pub fn attach(&mut self) -> Result<(), Error> {
        if self.jack {
            self.scp_w(SCP_SDCA_INTMASK1, SDCA_0)?;
            self.scp_w(SCP_SDCA_INTMASK2, SDCA_8)?;
        }
        if self.hw_init { return Ok(()); }
        let first = !self.first_hw_init;
        self.io_init()?;
        if first { self.ucm_boot() } else { self.sync() }
    }

    /// After the part lost its state (reset, re-attach), writes back every
    /// cached setting that differs from its default, 8-bit map first, then the
    /// 16-bit map (Linux marks both caches dirty in `io_init` and runs
    /// `regcache_sync` on them in `rt721_sdca_dev_resume`). This brings back the
    /// mixer: mic routing, gains, volumes and mutes.
    pub fn sync(&mut self) -> Result<(), Error> {
        for m in [Map::Byte, Map::Mbq] {
            let mut after = None;
            while let Some((a, v)) = self.cache.next_dirty(m, after) {
                self.hw_write(m, a, v)?;
                after = Some(a);
            }
        }
        Ok(())
    }

    /// The part dropped off the bus (`SDW_SLAVE_UNATTACHED`).
    pub fn detach(&mut self) { self.hw_init = false; }

    /// `rt721_sdca_io_init`.
    pub fn io_init(&mut self) -> Result<(), Error> {
        self.disable_irq = false;
        self.imp_sensing_done = false;
        self.last_real_jd = -1;
        if self.hw_init { return Ok(()); }
        if self.wf_id.is_none() {
            let v = self.mr(index(VENDOR_REG, JD_PRODUCT_NUM))?;
            self.wf_id = Some(((v >> 4) & 0xf) as u8);
            self.hw_vid = (v & 0xf) as u8;
        }
        if !self.first_hw_init { self.reset()?; }
        self.dmic_preset()?;
        self.amp_preset()?;
        if self.is_s() { self.jack_preset_s()?; } else { self.jack_preset_u()?; }
        // Linux runs jack init here only on the first init (later attaches keep
        // it through its cache sync); our cache is never bypassed, so redo it
        // whenever the part comes back.
        if self.jack { self.jack_init()?; }
        self.first_hw_init = true;
        self.hw_init = true;
        Ok(())
    }

    /// `rt721_sdca_reset`.
    fn reset(&mut self) -> Result<(), Error> {
        self.iu(VENDOR_REG, VD_HIDDEN_CTRL, HIDDEN_REG_SW_RESET, HIDDEN_REG_SW_RESET)?;
        self.iu(HDA_SDCA_FLOAT, HDA_LEGACY_RESET_CTL, 0x1, 0x1)
    }

    fn needs_init(&mut self, fun: u32) -> Result<bool, Error> {
        Ok(self.func_status(fun)? & FUNCTION_NEEDS_INITIALIZATION != 0 || !self.first_hw_init)
    }

    /// The analog power-up every preset begins with.
    fn power_base(&mut self) -> Result<(), Error> {
        self.iw(VENDOR_ANA_CTL, MISC_POWER_CTL31, 0x8000)?;
        self.iw(ANA_POW_PART, VREF1_HV_CTRL1, 0xe000)?;
        self.iw(VENDOR_ANA_CTL, MISC_POWER_CTL31, 0x8007)
    }

    /// `rt721_sdca_dmic_preset`: the built-in microphones' function.
    fn dmic_preset(&mut self) -> Result<(), Error> {
        if !self.needs_init(FUNC_MIC_ARRAY)? { return Ok(()); }
        self.power_base()?;
        for (reg, v) in [(ENT_FLOAT_CTL9, 0x2a2a), (ENT_FLOAT_CTL10, 0x2a00), (ENT_FLOAT_CTL6, 0x2a2a),
            (ENT_FLOAT_CTL5, 0x2626), (ENT_FLOAT_CTL8, 0x1e00), (ENT_FLOAT_CTL7, 0x1515)] {
            self.iw(HDA_SDCA_FLOAT, reg, v)?;
        }
        let ch = if self.is_s() { CH_FLOAT_CTL3 } else { CH_FLOAT_CTL5 };
        self.iw(HDA_SDCA_FLOAT, ch, 0x0304)?;
        self.iw(HDA_SDCA_FLOAT, CH_FLOAT_CTL4, 0x0304)?;
        self.iw(HDA_SDCA_FLOAT, HDA_LEGACY_CTL1, 0x0000)?;
        self.bw(ctl(FUNC_MIC_ARRAY, ENT_IT26, CTL_VENDOR_DEF, 0), 0x01)?;
        self.mw(0x5910009, 0x2e01)?;
        self.iw(RC_CALIB_CTRL, RC_CALIB_CTRL0, 0x0b00)?;
        self.iw(RC_CALIB_CTRL, RC_CALIB_CTRL0, 0x0b40)?;
        if self.is_s() {
            self.bw(0x2f5c, 0x25)?;
        } else {
            self.bw(0x2f5c, 0x01)?;
            self.bw(0x2f52, 0x00)?;
        }
        self.clear_needs_init(FUNC_MIC_ARRAY)
    }

    /// `rt721_sdca_amp_preset`: the speaker amplifier's function.
    fn amp_preset(&mut self) -> Result<(), Error> {
        if !self.needs_init(FUNC_AMP)? { return Ok(()); }
        self.power_base()?;
        self.iw(HDA_SDCA_FLOAT, CH_FLOAT_CTL6, 0x5561)?;
        self.iw(VENDOR_REG, GPIO_PAD_CTRL5, 0x8003)?;
        self.bw(ctl(FUNC_AMP, ENT_OT23, CTL_VENDOR_DEF, 0), 0x04)?;
        for (ent, ch) in [(ENT_PDE23, 1), (ENT_PDE23, 2), (ENT_FU55, 1), (ENT_FU55, 2)] {
            self.bw(ctl(FUNC_AMP, ent, CTL_FU_MUTE, ch), 0x00)?;
        }
        self.bw(0x2f5d, 0x1)?;
        if self.wf_id == Some(WF_U) { self.bw(0x2f54, 0x00)?; }
        self.clear_needs_init(FUNC_AMP)
    }

    /// Reads the two calibration result registers until they hold the same
    /// nonzero values twice in a row (the loops in `rt721_sdca_jack_preset`).
    fn wait_calibration(&mut self, loops: u32, tmp: &mut (u16, u16)) -> Result<(), Error> {
        for _ in 0..loops {
            let v = self.mr(0x0581003a)? & 0x1f;
            let v2 = self.mr(0x0581003b)?;
            if v == 0 || v2 == 0 || v != tmp.0 || v2 != tmp.1 {
                self.delay_us(10_000);
            } else {
                break;
            }
            *tmp = (v, v2);
        }
        Ok(())
    }

    /// `rt721_sdca_jack_preset` (RT721-S).
    fn jack_preset_s(&mut self) -> Result<(), Error> {
        if !self.needs_init(FUNC_JACK)? { return Ok(()); }
        self.power_base()?;
        self.iw(CBJ_CTRL, CBJ_A0_GAT_CTRL1, 0xae05)?;
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON13, 0x6048)?;
        self.iw(HDA_SDCA_FLOAT, GE_REL_CTRL1, 0x8011)?;
        self.iw(HDA_SDCA_FLOAT, UMP_HID_CTRL3, 0xcf00)?;
        self.iw(HDA_SDCA_FLOAT, UMP_HID_CTRL4, 0x000f)?;
        self.iw(HDA_SDCA_FLOAT, UMP_HID_CTRL1, 0x1100)?;
        self.iw(HDA_SDCA_FLOAT, UMP_HID_CTRL5, 0x0c12)?;
        self.iw(JD_CTRL, JD_1PIN_GAT_CTRL2, 0xc004)?;
        self.iw(RC_CALIB_CTRL, RC_CALIB_CTRL0, 0x0b00)?;
        self.iw(RC_CALIB_CTRL, RC_CALIB_CTRL0, 0x0b40)?;
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON14, 0x333b)?;
        self.iw(CAP_PORT_CTRL, HP_AMP_2CH_CAL18, 0x5522)?;
        self.iw(CAP_PORT_CTRL, HP_AMP_2CH_CAL1, 0x4540)?;
        self.iw(CAP_PORT_CTRL, HP_AMP_2CH_CAL4, 0xa107)?;
        self.mw(0x5B10017, 0x180f)?;
        self.iw(CAP_PORT_CTRL, HP_AMP_2CH_CAL27, 0x4400)?;
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON14, 0x3b3b)?;
        self.mw(0x310400, 0x3043)?;
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON14, 0x3f3b)?;
        self.mw(0x310401, 0x3000)?;
        self.mw(0x310402, 0x1b00)?;
        self.mw(0x310300, 0x000c)?;
        self.mw(0x310301, 0x3000)?;
        self.mw(0x310302, 0x1b00)?;
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON17, 0x0008)?;
        self.iw(DAC_CTRL, DAC_2CH_CTRL3, 0x55ff)?;
        self.iw(DAC_CTRL, DAC_2CH_CTRL4, 0xcc00)?;
        self.iw(ANA_POW_PART, MBIAS_LV_CTRL2, 0x6677)?;
        self.iw(ANA_POW_PART, VREF2_LV_CTRL1, 0x7600)?;
        self.mw(0x0910000, 0x00a1)?;
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON13, 0x6048)?;
        self.iw(BOOST_CTRL, BST_4CH_TOP_GATING_CTRL1, 0x002a)?;
        self.iw(HDA_SDCA_FLOAT, ENT_FLOAT_CTL2, 0x1234)?;
        self.iw(HDA_SDCA_FLOAT, ENT_FLOAT_CTL3, 0x3512)?;
        self.iw(HDA_SDCA_FLOAT, ENT_FLOAT_CTL1, 0x4040)?;
        self.iw(HDA_SDCA_FLOAT, ENT_FLOAT_CTL4, 0x1201)?;
        self.bw(0x2f58, 0x01)?;
        self.bw(0x2f59, 0x01)?;
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON13, 0x6040)?;
        self.mw(0x0910001, 0x1256)?;
        self.mw(0x0910002, 0x0000)?;
        self.mw(0x0910003, 0x0000)?;
        self.iw(JD_CTRL, JD_1PIN_TOP_CTRL3, 0x7788)?;
        self.update(Map::Mbq, ADC_BIAS_CTRL3, 0x0004, 0x0004)?;
        self.iw(MIC_BIAS_CTRL, MIC_BIAS_TOP_CTRL2, 0xcc04)?;
        self.iw(CHARGE_PUMP_CTRL, CHGPMP_GAT_CTRL1, 0x0000)?;
        let mut tmp = (0u16, 0u16);
        self.wait_calibration(10, &mut tmp)?;
        self.iw(CAP_PORT_CTRL, HP_AMP_2CH_CAL2, 0xd000)?;
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON_ANY, 0xc820)?;
        self.iw(CAP_PORT_CTRL, HP_AMP_2CH_CAL1, 0x0540)?;
        self.mw(0x5810030, 0xee00)?;
        self.mw(0x5810033, 0x6000)?;
        self.mw(0x5810035, 0x0036)?;
        self.mw(0x5810000, 0x0020)?;
        self.mw(0x5810000, 0x0021)?;
        self.mw(0x5810000, 0x8021)?;
        self.wait_calibration(10, &mut tmp)?;
        self.iw(CAP_PORT_CTRL, HP_AMP_2CH_CAL1, 0x4540)?;
        self.iw(CBJ_CTRL, CBJ_A0_GAT_CTRL1, 0x2e05)?;
        self.bw(0x40400188, 0x0)?;
        self.bw(0x40400688, 0x0)?;
        self.update(Map::Byte, 0x2f51, 1 << 6, 0)?;
        self.update(Map::Byte, 0x2f51, 1 << 5, 0)?;
        self.iu(HDA_SDCA_FLOAT, MISC_CTL, 1 << 1, 0)?;
        self.iu(HDA_SDCA_FLOAT, MISC_CTL, 1 << 0, 0)?;
        for bit in [4, 3, 2, 1, 0] { self.update(Map::Byte, 0x2f51, 1 << bit, 0)?; }
        self.iu(HDA_SDCA_FLOAT, HDA_LEGACY_UAJ_CTL, 0x1c00, 0x0000)?;
        self.iu(JD_CTRL, JD_1PIN_GAT_CTRL1, 0xc000, 0xc000)?;
        self.update(Map::Mbq, IMP_SEN_CTRL11, 0x001c, 0x0004)?;
        self.iu(JD_CTRL, JD_1PIN_GAT_CTRL2, 0x0007, 0x0004)?;
        self.iu(CBJ_CTRL, CBJ_A0_GAT_CTRL1, 0x000f, 0x0003)?;
        self.clear_needs_init(FUNC_JACK)?;
        self.delay_ms(500);
        Ok(())
    }

    /// `rt721u_sdca_jack_preset` (RT721-U).
    fn jack_preset_u(&mut self) -> Result<(), Error> {
        if !self.needs_init(FUNC_JACK)? { return Ok(()); }
        self.power_base()?;
        for reg in [0x10, 0x20, 0x30] { self.iw(VENDOR_ANA_CTL, reg, 0xffb7)?; }
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON13, 0x6048)?;
        self.iw(HDA_SDCA_FLOAT, GE_REL_CTRL1, 0x8011)?;
        self.iw(HDA_SDCA_FLOAT, UMP_HID_CTRL3, 0xcf00)?;
        self.iw(HDA_SDCA_FLOAT, UMP_HID_CTRL4, 0x000f)?;
        self.iw(HDA_SDCA_FLOAT, UMP_HID_CTRL1, 0x1100)?;
        self.iw(HDA_SDCA_FLOAT, UMP_HID_CTRL5, 0x0c12)?;
        self.iw(JD_CTRL, JD_1PIN_GAT_CTRL2, 0xc004)?;
        self.iw(RC_CALIB_CTRL, RC_CALIB_CTRL0, 0x0b00)?;
        self.iw(RC_CALIB_CTRL, RC_CALIB_CTRL0, 0x0b40)?;
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON14, 0x333b)?;
        self.mw(0x5810135, 0x8036)?;
        self.mw(0x5810130, 0xee03)?;
        self.mw(0x5810133, 0x6000)?;
        self.iw(CAP_PORT_CTRL, HP_AMP_2CH_CAL1, 0x4140)?;
        self.mw(0x5810100, 0x0006)?;
        self.mw(0x5810100, 0x8006)?;
        // Up to five reads, no wait between them, until bit 15 (busy) clears.
        for _ in 0..5 {
            if self.mr(0x5810100)? & 0x8000 == 0 { break; }
        }
        let cbj = if self.hw_vid == U_VB { 0x2205 } else { 0x2e05 };
        self.iw(CBJ_CTRL, CBJ_A0_GAT_CTRL1, cbj)?;
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON14, 0x3b3b)?;
        self.mw(0x310400, 0x3043)?;
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON14, 0x3f33)?;
        self.mw(0x310401, 0x3000)?;
        self.mw(0x310402, 0x1b00)?;
        self.mw(0x310300, 0x000f)?;
        self.mw(0x310301, 0x3000)?;
        self.mw(0x310302, 0x1b00)?;
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON17, 0x0008)?;
        self.iw(HDA_SDCA_FLOAT, ENT_FLOAT_CTL2, 0x1234)?;
        self.iw(HDA_SDCA_FLOAT, ENT_FLOAT_CTL3, 0x3512)?;
        self.iw(HDA_SDCA_FLOAT, ENT_FLOAT_CTL1, 0x4040)?;
        self.iw(HDA_SDCA_FLOAT, ENT_FLOAT_CTL4, 0x1201)?;
        self.bw(0x2f58, 0x01)?;
        self.bw(0x2f59, 0x01)?;
        self.bw(0x2f51, 0x00)?;
        self.iw(VENDOR_ANA_CTL, UAJ_TOP_TCON13, 0x6040)?;
        self.mw(0x910001, 0x3256)?;
        self.mw(0x910002, 0x0000)?;
        self.mw(0x910003, 0x0000)?;
        self.mw(0x900004, 0x7778)?;
        self.mw(0x910202, 0x02e4)?;
        self.mw(0x800002, 0xcc04)?;
        self.iw(CAP_PORT_CTRL, HP_AMP_2CH_CAL4, 0xa105)?;
        self.iw(CHARGE_PUMP_CTRL, CHGPMP_GAT_CTRL1, 0x0000)?;
        self.clear_needs_init(FUNC_JACK)
    }

    /// `rt721_sdca_jack_init`: jack and button interrupts on.
    fn jack_init(&mut self) -> Result<(), Error> {
        self.scp_w(SCP_SDCA_INTMASK1, SDCA_0)?;
        self.scp_w(SCP_SDCA_INTMASK2, SDCA_8)?;
        self.iw(HDA_SDCA_FLOAT, HDA_LEGACY_UAJ_CTL, 0x036e)?;
        self.bw(ctl(FUNC_JACK, ENT_XU03, CTL_SELECTED_MODE, 0), 0)?;
        self.bw(ctl(FUNC_JACK, ENT_XU0D, CTL_SELECTED_MODE, 0), 0)?;
        self.iw(HDA_SDCA_FLOAT, XU_REL_CTRL, 0x0000)?;
        self.iu(HDA_SDCA_FLOAT, GE_REL_CTRL1, 0x4000, 0x4000)
    }

    // ── Mixer (ALSA controls) ──

    /// The UCM boot sequence Linux runs once (`ucm2/codecs/rt721/init.conf`):
    /// mic routing, mic switches and full capture gain, playback at step 87,
    /// headset boost step 1.
    pub fn ucm_boot(&mut self) -> Result<(), Error> {
        self.set_adc_mux(AdcMux::Adc07R, 1)?; // DMIC1 FE
        self.set_adc_mux(AdcMux::Adc07L, 0)?; // DMIC1 RE
        self.set_adc_mux(AdcMux::Adc10R, 3)?; // DMIC2 FE
        self.set_adc_mux(AdcMux::Adc10L, 2)?; // DMIC2 RE
        self.set_adc_mux(AdcMux::Adc09, 0)?; // MIC2
        self.set_headset_mic_switch([true, true])?;
        self.set_headset_mic_volume([63, 63])?;
        self.set_mics_switch([true; 4])?;
        self.set_mics_volume([63; 4])?;
        self.set_playback_volume(Path::Speakers, [87, 87])?;
        self.set_playback_volume(Path::Headphones, [87, 87])?;
        self.set_headset_boost([1, 1]).map(|_| ())
    }

    /// The top step of a playback volume (`FU05`/`FU06 Playback Volume`): 0 dB.
    /// Each step is 0.75 dB; the bottom is -65.25 dB (S) or -92.25 dB (U).
    pub fn playback_max(&self) -> u32 { if self.is_s() { 0x57 } else { 0x7b } }

    /// `rt721_sdca_set_gain_put` for FU05 (headphones) / FU06 (speakers).
    pub fn set_playback_volume(&mut self, path: Path, steps: [u32; 2]) -> Result<bool, Error> {
        let (fun, fu) = match path {
            Path::Headphones => (FUNC_JACK, ENT_USER_FU05),
            Path::Speakers => (FUNC_AMP, ENT_USER_FU06),
            _ => return Err(Error::Unsupported),
        };
        let max = self.playback_max();
        let vals = steps.map(|s| dac_gain(s.min(max), max));
        self.put_pair(ctl(fun, fu, CTL_FU_VOLUME, CH_L), ctl(fun, fu, CTL_FU_VOLUME, CH_R), vals)
    }

    /// `FU0F Capture Volume` (headset mic): 64 steps of 0.75 dB, -17.25..+30 dB.
    pub fn set_headset_mic_volume(&mut self, steps: [u32; 2]) -> Result<bool, Error> {
        let vals = steps.map(|s| adc_gain(s.min(0x3f), 0x3f));
        self.put_pair(ctl(FUNC_JACK, ENT_USER_FU0F, CTL_FU_VOLUME, CH_L), ctl(FUNC_JACK, ENT_USER_FU0F, CTL_FU_VOLUME, CH_R), vals)
    }

    /// `FU33 Boost Volume` (headset mic boost): step 0 = -2 dB (0x8000), then +2 dB steps up to 0x15.
    pub fn set_headset_boost(&mut self, steps: [u32; 2]) -> Result<bool, Error> {
        let vals = steps.map(|s| headset_boost(s.min(0x15)));
        self.put_pair(ctl(FUNC_JACK, ENT_PLATFORM_FU44, CTL_FU_CH_GAIN, CH_L), ctl(FUNC_JACK, ENT_PLATFORM_FU44, CTL_FU_CH_GAIN, CH_R), vals)
    }

    fn put_pair(&mut self, l: u32, r: u32, v: [u16; 2]) -> Result<bool, Error> {
        let (old_l, old_r) = (self.mr(l)?, self.mr(r)?);
        if old_l == v[0] && old_r == v[1] { return Ok(false); }
        self.mw(l, v[0])?;
        self.mw(r, v[1])?;
        Ok(true)
    }

    /// `FU1E Capture Volume` (built-in mics, 4 channels): like FU0F.
    pub fn set_mics_volume(&mut self, steps: [u32; 4]) -> Result<bool, Error> {
        let vals = steps.map(|s| adc_gain(s.min(0x3f), 0x3f));
        self.put_quad(ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_VOLUME, 1), vals)
    }

    /// `FU15 Boost Volume` (built-in mics): 0..3 steps of +10 dB.
    pub fn set_mics_boost(&mut self, steps: [u32; 4]) -> Result<bool, Error> {
        let vals = steps.map(|s| (s.min(3) * 0x0a00) as u16);
        self.put_quad(ctl(FUNC_MIC_ARRAY, ENT_FU15, CTL_FU_CH_GAIN, 1), vals)
    }

    fn put_quad(&mut self, base: u32, v: [u16; 4]) -> Result<bool, Error> {
        let mut changed = false;
        for (i, &x) in v.iter().enumerate() { changed |= self.mr(base + i as u32)? != x; }
        if !changed { return Ok(false); }
        for (i, &x) in v.iter().enumerate() { self.mw(base + i as u32, x)?; }
        Ok(true)
    }

    /// `FU1E Capture Switch` (built-in mics, per channel; true = on).
    pub fn set_mics_switch(&mut self, on: [bool; 4]) -> Result<(), Error> {
        for (m, o) in self.fu1e_mixer_mute.iter_mut().zip(on) { *m = !o; }
        self.apply_fu1e()
    }
    /// `FU0F Capture Switch` (headset mic, left/right; true = on).
    pub fn set_headset_mic_switch(&mut self, on: [bool; 2]) -> Result<(), Error> {
        self.fu0f_mixer_mute = [!on[0], !on[1]];
        self.apply_fu0f()
    }
    /// `rt721_sdca_set_fu1e_capture_ctl`.
    fn apply_fu1e(&mut self) -> Result<(), Error> {
        for i in 0..4 {
            let mute = self.fu1e_dapm_mute || self.fu1e_mixer_mute[i];
            self.bw(ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_MUTE, 1) + i as u32, mute as u8)?;
        }
        Ok(())
    }
    /// `rt721_sdca_set_fu0f_capture_ctl`.
    fn apply_fu0f(&mut self) -> Result<(), Error> {
        for (i, ch) in [CH_L, CH_R].into_iter().enumerate() {
            let mute = self.fu0f_dapm_mute || self.fu0f_mixer_mute[i];
            self.bw(ctl(FUNC_JACK, ENT_USER_FU0F, CTL_FU_MUTE, ch), mute as u8)?;
        }
        Ok(())
    }

    /// `rt721_sdca_adc_mux_put`: picks a capture ADC's source. ADC 09 takes
    /// 0 MIC2, 1 LINE1, 2 LINE2; ADC 07/08/10 take 0 DMIC1 RE, 1 DMIC1 FE,
    /// 2 DMIC2 RE, 3 DMIC2 FE (rising/falling clock edge).
    pub fn set_adc_mux(&mut self, mux: AdcMux, item: u16) -> Result<bool, Error> {
        let (shift, mask) = mux.field();
        let items = if mux == AdcMux::Adc09 { 3 } else { 4 };
        if item >= items { return Err(Error::Unsupported); }
        let cur = (self.mr(index(HDA_SDCA_FLOAT, HDA_LEGACY_MUX_CTL0))? >> shift) & mask;
        if cur == item { return Ok(false); }
        self.iu(HDA_SDCA_FLOAT, HDA_LEGACY_MUX_CTL0, mask << shift, item << shift)?;
        Ok(true)
    }

    // ── Streams (hw_params + DAPM) ──

    /// Sets the path's sample rate (`rt721_sdca_pcm_hw_params`); the SoundWire
    /// port itself is the bus's to program (port [`Path::port`]).
    pub fn set_rate(&mut self, path: Path, rate: u32, channels: u32) -> Result<(), Error> {
        if !DAI_RATES.contains(&rate) || channels == 0 || channels > path.max_channels() { return Err(Error::Unsupported); }
        let idx = RATES.iter().find(|r| r.0 == rate).map(|r| r.1).ok_or(Error::Unsupported)?;
        match path {
            Path::Headphones | Path::HeadsetMic => {
                self.bw(ctl(FUNC_JACK, ENT_CS01, CTL_SAMPLE_FREQ_INDEX, 0), idx)?;
                self.bw(ctl(FUNC_JACK, ENT_CS11, CTL_SAMPLE_FREQ_INDEX, 0), idx)
            }
            Path::Speakers => self.bw(ctl(FUNC_AMP, ENT_CS31, CTL_SAMPLE_FREQ_INDEX, 0), idx),
            Path::Mics => self.bw(ctl(FUNC_MIC_ARRAY, ENT_CS1F, CTL_SAMPLE_FREQ_INDEX, 0), idx),
        }
    }

    /// Powers a path up the way DAPM does when its stream starts: the power
    /// domain (PDE) first, then the feature units' unmute events.
    pub fn power_up(&mut self, path: Path) -> Result<(), Error> {
        match path {
            Path::Speakers => {
                self.bw(ctl(FUNC_AMP, ENT_PDE41, CTL_REQ_POWER_STATE, 0), 0x0)?; // PDE 41
                self.bw(ctl(FUNC_AMP, ENT_USER_FU06, CTL_FU_MUTE, CH_L), 0)?; // FU 21
                self.bw(ctl(FUNC_AMP, ENT_USER_FU06, CTL_FU_MUTE, CH_R), 0)?;
                self.bw(ctl(FUNC_AMP, ENT_PDE23, CTL_FU_MUTE, CH_L), 0)?; // FU 23
                self.bw(ctl(FUNC_AMP, ENT_PDE23, CTL_FU_MUTE, CH_R), 0)
            }
            Path::Headphones => {
                self.bw(ctl(FUNC_JACK, ENT_PDE40, CTL_REQ_POWER_STATE, 0), 0x0)?; // PDE 47
                self.delay_ms(100); // FU 42 waits before unmuting
                self.bw(ctl(FUNC_JACK, ENT_USER_FU05, CTL_FU_MUTE, CH_L), 0)?;
                self.bw(ctl(FUNC_JACK, ENT_USER_FU05, CTL_FU_MUTE, CH_R), 0)
            }
            Path::HeadsetMic => {
                self.bw(ctl(FUNC_JACK, ENT_PDE12, CTL_REQ_POWER_STATE, 0), 0x0)?; // PDE 34
                self.fu0f_dapm_mute = false; // FU 36
                self.apply_fu0f()
            }
            Path::Mics => {
                self.bw(ctl(FUNC_MIC_ARRAY, ENT_PDE2A, CTL_REQ_POWER_STATE, 0), 0x0)?; // PDE 11
                self.fu1e_dapm_mute = false; // FU 113
                self.apply_fu1e()
            }
        }
    }

    /// Powers a path down: feature units mute first, then the power domain goes to PS3.
    pub fn power_down(&mut self, path: Path) -> Result<(), Error> {
        match path {
            Path::Speakers => {
                for (ent, ch) in [(ENT_USER_FU06, CH_L), (ENT_USER_FU06, CH_R), (ENT_PDE23, CH_L), (ENT_PDE23, CH_R)] {
                    self.bw(ctl(FUNC_AMP, ent, CTL_FU_MUTE, ch), 1)?;
                }
                self.bw(ctl(FUNC_AMP, ENT_PDE41, CTL_REQ_POWER_STATE, 0), 0x3)
            }
            Path::Headphones => {
                self.bw(ctl(FUNC_JACK, ENT_USER_FU05, CTL_FU_MUTE, CH_L), 1)?;
                self.bw(ctl(FUNC_JACK, ENT_USER_FU05, CTL_FU_MUTE, CH_R), 1)?;
                self.bw(ctl(FUNC_JACK, ENT_PDE40, CTL_REQ_POWER_STATE, 0), 0x3)
            }
            Path::HeadsetMic => {
                self.fu0f_dapm_mute = true;
                self.apply_fu0f()?;
                self.bw(ctl(FUNC_JACK, ENT_PDE12, CTL_REQ_POWER_STATE, 0), 0x3)
            }
            Path::Mics => {
                self.fu1e_dapm_mute = true;
                self.apply_fu1e()?;
                self.bw(ctl(FUNC_MIC_ARRAY, ENT_PDE2A, CTL_REQ_POWER_STATE, 0), 0x3)
            }
        }
    }

    // ── Jack and buttons ──

    /// `rt721_sdca_interrupt_callback`: the part alerted. Takes and clears its
    /// SDCA interrupt flags. Returns after how many ms to call
    /// [`Rt721::jack_detect`] when the alert was an SDCA cascade.
    pub fn interrupt(&mut self, sdca_cascade: bool) -> Result<Option<u32>, Error> {
        // A jack check still pending is superseded; keep its button flag.
        let carried = if self.jack_work_pending { self.jack_work_pending = false; self.scp_sdca_stat2 } else { 0 };
        self.scp_sdca_stat1 = self.scp_r(SCP_SDCA_INT1)?;
        self.scp_sdca_stat2 = self.scp_r(SCP_SDCA_INT2)? | carried;
        for _ in 0..3 {
            let v = self.scp_r(SCP_SDCA_INT1)?;
            if v & SDCA_0 != 0 { let cur = self.scp_r(SCP_SDCA_INT1)?; self.scp_w(SCP_SDCA_INT1, cur | SDCA_0)?; }
            if self.scp_r(SCP_SDCA_INT2)? & SDCA_8 != 0 { self.scp_w(SCP_SDCA_INT2, SDCA_8)?; }
            let cascade = self.scp_r(DP0_INT)? & DP0_SDCA_CASCADE;
            let s1 = self.scp_r(SCP_SDCA_INT1)? & SDCA_0;
            let s2 = self.scp_r(SCP_SDCA_INT2)? & SDCA_8;
            if s1 == 0 && s2 == 0 && cascade == 0 { break; }
        }
        self.scp_r(SCP_SDCA_INT1)?;
        self.scp_r(SCP_SDCA_INT2)?;
        if sdca_cascade && !self.disable_irq {
            self.jack_work_pending = true;
            let slow = self.imp_sensing_ongoing && self.is_s();
            return Ok(Some(if slow { 800 } else { 280 }));
        }
        Ok(None)
    }

    fn jack_reset_state(&mut self) {
        self.jack_type = 0;
        self.imp_sensing_done = false;
        self.last_real_jd = 0;
        self.int_cnt = 0;
    }

    /// Reads DETECTED_MODE up to 40 times, 20 ms apart, until it is nonzero.
    fn settle_mode(&mut self) -> Result<u8, Error> {
        let mut mode = 0;
        for _ in 0..40 {
            mode = self.br(ctl(FUNC_JACK, ENT_GE49, CTL_DETECTED_MODE, 0))?;
            if mode != 0 { break; }
            self.delay_us(20_000);
        }
        Ok(mode)
    }

    /// `rt_sdca_headset_detect`: what is plugged in, confirmed back to the part.
    fn headset_detect(&mut self) -> Result<u32, Error> {
        let mode = self.br(ctl(FUNC_JACK, ENT_GE49, CTL_DETECTED_MODE, 0))?;
        let kind = mode_kind(mode);
        if mode != 0 { self.bw(ctl(FUNC_JACK, ENT_GE49, CTL_SELECTED_MODE, 0), mode)?; }
        Ok(kind)
    }

    /// `rt_sdca_button_detect`: reads the button message when the host owns it,
    /// then hands the buffer back to the part.
    fn button_detect(&mut self) -> Result<u32, Error> {
        let owner_reg = ctl(FUNC_HID, ENT_HID01, CTL_HIDTX_CURRENT_OWNER, 0);
        let Ok(owner) = self.br(owner_reg) else { return Ok(0) };
        if owner == 1 { return Ok(0); }
        let mut btn = 0;
        if let Ok(off) = self.br(ctl(FUNC_HID, ENT_HID01, CTL_HIDTX_MESSAGE_OFFSET, 0)) {
            let mut buf = [0u8; 3];
            let mut ok = true;
            for (i, b) in buf.iter_mut().enumerate() {
                match self.br(BUF_ADDR_HID1 + off as u32 + i as u32) { Ok(v) => *b = v, Err(_) => { ok = false; break } }
            }
            if ok && buf[0] == HID_ID { btn = button_bits(&buf[1..]); }
        }
        if owner == 0 { self.bw(owner_reg, 0x01)?; }
        Ok(btn)
    }

    fn report(&self, btn: u32) -> JackReport {
        JackReport { state: self.jack_type | btn, release: btn != 0, button_check_ms: if btn != 0 { Some(200) } else { None } }
    }

    /// `rt721_sdca_jack_detect_handler`, run when [`Rt721::interrupt`]'s delay
    /// has passed. `None` means nothing to publish.
    pub fn jack_detect(&mut self) -> Result<Option<JackReport>, Error> {
        self.jack_work_pending = false;
        if !self.jack { return Ok(None); }
        let (s1, s2) = (self.scp_sdca_stat1 & SDCA_0 != 0, self.scp_sdca_stat2 & SDCA_8 != 0);
        if self.is_s() {
            if self.imp_sensing_ongoing { return Ok(None); }
            let real_jd = (self.mr(index(JD_CTRL, JD_1PIN_GAT_STA1))? & 1) as i32;
            if real_jd == 0 { self.jack_reset_state(); }
            if s1 && !s2 && real_jd == 1 && self.int_cnt == 0 && !self.imp_sensing_done && self.jack_type != 0 {
                // Back from a resume: keep the old type if the same thing is still plugged in.
                let mode = self.settle_mode()?;
                if mode != 0 && mode_kind(mode) == self.jack_type && mode_kind(mode) != 0 {
                    self.imp_sensing_done = true;
                    self.last_real_jd = real_jd;
                    return Ok(Some(self.report(0)));
                }
                self.jack_type = 0;
            }
            if s1 && !s2 && real_jd == self.last_real_jd && real_jd == 1 && self.int_cnt == 0
                && self.imp_sensing_done && self.jack_type != 0 {
                self.last_real_jd = real_jd;
                return Ok(None);
            }
            self.last_real_jd = real_jd;
            if s1 && !s2 && self.int_cnt == 0 && real_jd == 1 && !self.imp_sensing_done {
                self.imp_sensing_done = true;
                self.impedance_sensing()?;
                self.imp_sensing_ongoing = false;
                return Ok(None);
            }
            if s1 && (self.int_cnt == 1 || real_jd == 0) {
                if real_jd == 1 { self.settle_mode()?; }
                self.jack_type = self.headset_detect()?;
                self.int_cnt = 0;
            }
        } else if s1 {
            self.jack_type = self.headset_detect()?;
        }
        let mut btn = if s2 { self.button_detect()? } else { 0 };
        if self.jack_type == 0 { btn = 0; }
        Ok(Some(self.report(btn)))
    }

    /// `rt721_sdca_btn_check_handler`: is a button still held?
    pub fn button_check(&mut self) -> Result<JackReport, Error> {
        let mode = self.br(ctl(FUNC_JACK, ENT_GE49, CTL_DETECTED_MODE, 0))?;
        let mut btn = 0;
        if mode != 0 {
            let off = self.br(ctl(FUNC_HID, ENT_HID01, CTL_HIDTX_MESSAGE_OFFSET, 0))?;
            let mut buf = [0u8; 3];
            for (i, b) in buf.iter_mut().enumerate() { *b = self.br(BUF_ADDR_HID1 + off as u32 + i as u32)?; }
            if buf[0] == HID_ID { btn = button_bits(&buf[1..]); }
        } else if self.is_s() {
            self.jack_reset_state();
        } else {
            self.jack_type = 0;
        }
        Ok(self.report(btn))
    }

    /// `rt721_uaj_power_on` + `rt721_impedance_sensing` (RT721-S): tells
    /// headphones from a speaker-like load on a freshly plugged jack.
    fn impedance_sensing(&mut self) -> Result<(), Error> {
        self.imp_sensing_ongoing = true;
        self.iu(VENDOR_ANA_CTL, MISC_POWER_CTL10, 0xfcb5, 0xfcb5)?;
        self.iu(VENDOR_ANA_CTL, UAJ_TOP_TCON12, 0xc000, 0x4000)?;
        self.iu(HDA_SDCA_FLOAT, HDA_LEGACY_UAJ_CTL, 0x0048, 0x0000)?;
        self.iu(CAP_PORT_CTRL, HP_AMP_2CH_CAL4, 0x0003, 0x0003)?;
        let start = self.elapsed_ms;
        let mut spk = false;
        for i in 0..25 {
            let imp = (self.mr(IMP_SEN_CTRL13)? >> 12) & 0xf;
            if (6..=9).contains(&imp) { spk = true; break; }
            if imp != 0 || i == 24 || self.elapsed_ms - start > 200 { break; }
            self.delay_us(20_000);
        }
        let set = if spk { 0x8c00 } else { 0x8000 };
        self.iu(CBJ_CTRL, CBJ_A0_GAT_CTRL1, 0x8c00, set)?;
        self.delay_us(50_000);
        self.iu(CBJ_CTRL, CBJ_A0_GAT_CTRL1, 0x8000, 0x0000)?;
        self.iu(HDA_SDCA_FLOAT, HDA_LEGACY_UAJ_CTL, 0x0048, 0x0048)?;
        self.int_cnt = 1;
        Ok(())
    }

    /// System suspend (`rt721_sdca_dev_system_suspend`): jack interrupts off.
    pub fn suspend(&mut self) -> Result<(), Error> {
        if !self.hw_init { return Ok(()); }
        self.disable_irq = true;
        self.jack_work_pending = false;
        let m1 = self.scp_r(SCP_SDCA_INTMASK1)?;
        self.scp_w(SCP_SDCA_INTMASK1, m1 & !SDCA_0)?;
        let m2 = self.scp_r(SCP_SDCA_INTMASK2)?;
        self.scp_w(SCP_SDCA_INTMASK2, m2 & !SDCA_8)
    }

    /// Resume without the part having been reset: jack interrupts back on.
    pub fn resume(&mut self) -> Result<(), Error> {
        if self.disable_irq {
            self.scp_w(SCP_SDCA_INTMASK1, SDCA_0)?;
            self.scp_w(SCP_SDCA_INTMASK2, SDCA_8)?;
            self.disable_irq = false;
        }
        Ok(())
    }
}

/// Which capture ADC source selector (`HDA_LEGACY_MUX_CTL0` fields).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdcMux { Adc09, Adc08R, Adc08L, Adc10R, Adc10L, Adc07R, Adc07L }

impl AdcMux {
    /// (shift, mask) of the field.
    pub const fn field(self) -> (u16, u16) {
        match self {
            AdcMux::Adc09 => (12, 0x7), AdcMux::Adc08R => (10, 0x3), AdcMux::Adc08L => (8, 0x3),
            AdcMux::Adc10R => (6, 0x3), AdcMux::Adc10L => (4, 0x3), AdcMux::Adc07R => (2, 0x3), AdcMux::Adc07L => (0, 0x3),
        }
    }
}

/// DETECTED_MODE to jack type: 3 headphones, 5 headset.
pub const fn mode_kind(mode: u8) -> u32 {
    match mode { 0x03 => JACK_HEADPHONE, 0x05 => JACK_HEADSET, _ => 0 }
}

/// `rt_sdca_btn_type`: the two message bytes' nibbles name the buttons.
pub fn button_bits(b: &[u8]) -> u32 {
    let t = (b[0] & 0xf) | (b[0] >> 4) | (b[1] & 0xf) | (b[1] >> 4);
    let mut out = 0;
    if t & 1 != 0 { out |= JACK_BTN_2; }
    if t & 2 != 0 { out |= JACK_BTN_3; }
    if t & 4 != 0 { out |= JACK_BTN_0; }
    if t & 8 != 0 { out |= JACK_BTN_1; }
    out
}

/// Playback (DAC) gain register for `step` of `max`: 0 dB at the top, 0.75 dB
/// (0xc0 in 1/256 dB) per step below it.
pub const fn dac_gain(step: u32, max: u32) -> u16 { (0u32.wrapping_sub((max - step) * 0xc0) & 0xffff) as u16 }
/// Capture (ADC) gain register: +30 dB (0x1e00) at the top, 0.75 dB per step below.
pub const fn adc_gain(step: u32, max: u32) -> u16 { (0x1e00u32.wrapping_sub((max - step) * 0xc0) & 0xffff) as u16 }
/// Headset mic boost register: step 0 is 0x8000, otherwise (step-1)*2 dB.
pub const fn headset_boost(step: u32) -> u16 { if step == 0 { 0x8000 } else { ((step - 1) * 0x200) as u16 } }
