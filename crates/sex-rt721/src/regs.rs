// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! RT721 register addresses and the defaults Linux's driver caches.
//!
//! The values are facts about the chip, learned from Linux `sound/soc/codecs/rt721-sdca.h`,
//! `rt721-sdca-sdw.h` and `rt721-sdca-sdw.c`; the
//! SDCA address layout is `SDW_SDCA_CTL` from `include/linux/soundwire/sdw_registers.h`.

/// The bus address of SDCA control `ctl`, channel `ch`, of entity `ent` in function `fun`.
pub const fn ctl(fun: u32, ent: u32, ctl: u32, ch: u32) -> u32 {
    1 << 30 | (fun & 7) << 22 | (ent & 0x40) << 15 | (ent & 0x3f) << 7 | (ctl & 0x30) << 15 | (ctl & 0xf) << 3 | (ch & 0x38) << 12 | (ch & 7)
}
/// The address that carries the high byte of a 16-bit (MBQ) value.
pub const fn mbq(addr: u32) -> u32 { addr | 1 << 13 }
/// A Realtek index register: node `nid`, register `reg` (Linux `rt_sdca_index_write`).
pub const fn index(nid: u32, reg: u32) -> u32 { nid << 20 | reg }

// Functions.
pub const FUNC_JACK: u32 = 0x01;
pub const FUNC_MIC_ARRAY: u32 = 0x02;
pub const FUNC_HID: u32 = 0x03;
pub const FUNC_AMP: u32 = 0x04;

// Entities.
pub const ENT0: u32 = 0x00;
pub const ENT_HID01: u32 = 0x01;
pub const ENT_XUV: u32 = 0x03;
pub const ENT_XU03: u32 = 0x03;
pub const ENT_USER_FU05: u32 = 0x05;
pub const ENT_USER_FU06: u32 = 0x06;
pub const ENT_XU0D: u32 = 0x0d;
pub const ENT_USER_FU0F: u32 = 0x0f;
pub const ENT_PDE11: u32 = 0x11;
pub const ENT_PDE12: u32 = 0x12;
pub const ENT_FU15: u32 = 0x15;
pub const ENT_USER_FU1E: u32 = 0x1e;
pub const ENT_PDE23: u32 = 0x23;
pub const ENT_IT26: u32 = 0x26;
pub const ENT_PDE2A: u32 = 0x2a;
pub const ENT_PDE40: u32 = 0x40;
pub const ENT_PDE41: u32 = 0x41;
pub const ENT_OT23: u32 = 0x42;
pub const ENT_PLATFORM_FU44: u32 = 0x44;
pub const ENT_GE49: u32 = 0x49;
pub const ENT_FU55: u32 = 0x55;
pub const ENT_CS01: u32 = 0x01;
pub const ENT_CS11: u32 = 0x11;
pub const ENT_CS1F: u32 = 0x1f;
pub const ENT_CS31: u32 = 0x31;

// Controls.
pub const CTL_FU_MUTE: u32 = 0x01;
pub const CTL_FU_VOLUME: u32 = 0x02;
pub const CTL_SELECTED_MODE: u32 = 0x01;
pub const CTL_DETECTED_MODE: u32 = 0x02;
pub const CTL_REQ_POWER_STATE: u32 = 0x01;
pub const CTL_FU_CH_GAIN: u32 = 0x0b;
pub const CTL_SAMPLE_FREQ_INDEX: u32 = 0x10;
pub const CTL_FUNC_STATUS: u32 = 0x10;
pub const CTL_HIDTX_CURRENT_OWNER: u32 = 0x10;
pub const CTL_HIDTX_MESSAGE_OFFSET: u32 = 0x12;
pub const CTL_HIDTX_MESSAGE_LENGTH: u32 = 0x13;
pub const CTL_VENDOR_DEF: u32 = 0x30;
pub const CTL_XUV: u32 = 0x34;

pub const CH_L: u32 = 1;
pub const CH_R: u32 = 2;

/// FUNCTION_STATUS bit: the function lost its setup (write 1 to clear).
pub const FUNCTION_NEEDS_INITIALIZATION: u8 = 1 << 5;

// Realtek nodes (NID).
pub const ANA_POW_PART: u32 = 0x01;
pub const DAC_CTRL: u32 = 0x04;
pub const MIC_BIAS_CTRL: u32 = 0x08;
pub const JD_CTRL: u32 = 0x09;
pub const CBJ_CTRL: u32 = 0x0a;
pub const CHARGE_PUMP_CTRL: u32 = 0x0b;
pub const CAP_PORT_CTRL: u32 = 0x0c;
pub const BOOST_CTRL: u32 = 0x0f;
pub const VENDOR_REG: u32 = 0x20;
pub const RC_CALIB_CTRL: u32 = 0x40;
pub const VENDOR_ANA_CTL: u32 = 0x5f;
pub const HDA_SDCA_FLOAT: u32 = 0x61;

// Index registers, by node.
pub const MBIAS_LV_CTRL2: u32 = 0x07; // 01h
pub const VREF1_HV_CTRL1: u32 = 0x0a;
pub const VREF2_LV_CTRL1: u32 = 0x0b;
pub const DAC_2CH_CTRL3: u32 = 0x02; // 04h
pub const DAC_2CH_CTRL4: u32 = 0x03;
pub const MIC_BIAS_TOP_CTRL2: u32 = 0x02; // 08h
pub const JD_1PIN_TOP_CTRL3: u32 = 0x04; // 09h
pub const JD_1PIN_GAT_CTRL1: u32 = 0x06;
pub const JD_1PIN_GAT_CTRL2: u32 = 0x07;
pub const JD_1PIN_GAT_STA1: u32 = 0x09;
pub const CBJ_A0_GAT_CTRL1: u32 = 0x04; // 0ah
pub const CHGPMP_GAT_CTRL1: u32 = 0x01; // 0bh
pub const HP_AMP_2CH_CAL1: u32 = 0x05; // 0ch
pub const HP_AMP_2CH_CAL2: u32 = 0x06;
pub const HP_AMP_2CH_CAL4: u32 = 0x08;
pub const HP_AMP_2CH_CAL18: u32 = 0x1b;
pub const HP_AMP_2CH_CAL27: u32 = 0x24;
pub const BST_4CH_TOP_GATING_CTRL1: u32 = 0x05; // 0fh
pub const JD_PRODUCT_NUM: u32 = 0x00; // 20h
pub const GPIO_PAD_CTRL5: u32 = 0x13;
pub const VD_HIDDEN_CTRL: u32 = 0x26;
pub const RC_CALIB_CTRL0: u32 = 0x00; // 40h
pub const MISC_POWER_CTL10: u32 = 0x10; // 5fh
pub const MISC_POWER_CTL31: u32 = 0x31;
pub const UAJ_TOP_TCON12: u32 = 0x43;
pub const UAJ_TOP_TCON13: u32 = 0x44;
pub const UAJ_TOP_TCON14: u32 = 0x45;
pub const UAJ_TOP_TCON17: u32 = 0x48;
pub const UAJ_TOP_TCON_ANY: u32 = 0x70;
pub const HDA_LEGACY_MUX_CTL0: u32 = 0x00; // 61h
pub const HDA_LEGACY_UAJ_CTL: u32 = 0x02;
pub const HDA_LEGACY_CTL1: u32 = 0x05;
pub const HDA_LEGACY_RESET_CTL: u32 = 0x06;
pub const MISC_CTL: u32 = 0x07;
pub const XU_REL_CTRL: u32 = 0x0c;
pub const GE_REL_CTRL1: u32 = 0x0d;
pub const UMP_HID_CTRL1: u32 = 0x18;
pub const UMP_HID_CTRL3: u32 = 0x1a;
pub const UMP_HID_CTRL4: u32 = 0x1b;
pub const UMP_HID_CTRL5: u32 = 0x1c;
pub const ENT_FLOAT_CTL1: u32 = 0x2c;
pub const ENT_FLOAT_CTL2: u32 = 0x2d;
pub const ENT_FLOAT_CTL3: u32 = 0x2e;
pub const ENT_FLOAT_CTL4: u32 = 0x2f;
pub const ENT_FLOAT_CTL5: u32 = 0x53;
pub const ENT_FLOAT_CTL6: u32 = 0x54;
pub const ENT_FLOAT_CTL7: u32 = 0x55;
pub const ENT_FLOAT_CTL8: u32 = 0x57;
pub const ENT_FLOAT_CTL9: u32 = 0x5a;
pub const ENT_FLOAT_CTL10: u32 = 0x5b;
pub const CH_FLOAT_CTL3: u32 = 0x6a;
pub const CH_FLOAT_CTL4: u32 = 0x6d;
pub const CH_FLOAT_CTL5: u32 = 0x70;
pub const CH_FLOAT_CTL6: u32 = 0x92;

/// VD_HIDDEN_CTRL bit 14: software reset.
pub const HIDDEN_REG_SW_RESET: u16 = 1 << 14;

pub const BUF_ADDR_HID1: u32 = 0x4403_0000;
pub const BUF_ADDR_HID2: u32 = 0x4403_0020;
pub const IMP_SEN_CTRL11: u32 = 0x05b1_0017;
pub const IMP_SEN_CTRL13: u32 = 0x05b1_001b;
pub const ADC_BIAS_CTRL3: u32 = 0x0091_0202;
/// Report id of the jack's button messages (Linux `RT721_SDCA_HID_ID`).
pub const HID_ID: u8 = 0x11;

/// Sample-rate index values for CTL_SAMPLE_FREQ_INDEX (rate in Hz, index).
pub const RATES: [(u32, u8); 10] = [
    (8_000, 0x01), (16_000, 0x04), (24_000, 0x06), (32_000, 0x07), (44_100, 0x08),
    (48_000, 0x09), (96_000, 0x0b), (192_000, 0x0d), (384_000, 0x0e), (768_000, 0x0f),
];

// ── Linux's two register maps, mirrored ────────────────────────────────
//
// Linux reads non-volatile registers back from its cache (seeded with these
// defaults, then every write), and does read-modify-write against that cache.
// Some read-modify-writes in the setup sequences hit registers the codec does
// not let anyone read (CBJ_A0_GAT_CTRL1, HP_AMP_2CH_CAL4) or that Linux keeps
// out of its volatile list on purpose (IMP_SEN_CTRL11), so the result depends
// on the cache. We keep the same cache so the codec gets the same values.

/// 8-bit map defaults (`rt721_sdca_reg_defaults`).
pub const BYTE_DEFAULTS: &[(u32, u16)] = &[
    (0x202d, 0x00), (0x2f01, 0x00), (0x2f02, 0x09), (0x2f03, 0x08), (0x2f04, 0x00), (0x2f05, 0x0e),
    (0x2f06, 0x01), (0x2f09, 0x00), (0x2f0a, 0x00), (0x2f35, 0x00), (0x2f50, 0xf0), (0x2f58, 0x07),
    (0x2f59, 0x07), (0x2f5a, 0x00), (0x2f5b, 0x07), (0x2f5c, 0x27), (0x2f5d, 0x07),
    (ctl(FUNC_JACK, ENT_USER_FU05, CTL_FU_MUTE, CH_L), 0x01),
    (ctl(FUNC_JACK, ENT_USER_FU05, CTL_FU_MUTE, CH_R), 0x01),
    (ctl(FUNC_JACK, ENT_USER_FU0F, CTL_FU_MUTE, CH_L), 0x01),
    (ctl(FUNC_JACK, ENT_USER_FU0F, CTL_FU_MUTE, CH_R), 0x01),
    (ctl(FUNC_JACK, ENT_PDE12, CTL_REQ_POWER_STATE, 0), 0x03),
    (ctl(FUNC_JACK, ENT_CS01, CTL_SAMPLE_FREQ_INDEX, 0), 0x09),
    (ctl(FUNC_JACK, ENT_CS11, CTL_SAMPLE_FREQ_INDEX, 0), 0x09),
    (ctl(FUNC_JACK, ENT_PDE40, CTL_REQ_POWER_STATE, 0), 0x03),
    (ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_MUTE, 1), 0x01),
    (ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_MUTE, 2), 0x01),
    (ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_MUTE, 3), 0x01),
    (ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_MUTE, 4), 0x01),
    (ctl(FUNC_MIC_ARRAY, ENT_PDE2A, CTL_REQ_POWER_STATE, 0), 0x03),
    (ctl(FUNC_MIC_ARRAY, ENT_CS1F, CTL_SAMPLE_FREQ_INDEX, 0), 0x09),
    (ctl(FUNC_MIC_ARRAY, ENT_IT26, CTL_VENDOR_DEF, 0), 0x00),
    (ctl(FUNC_AMP, ENT_USER_FU06, CTL_FU_MUTE, CH_L), 0x01),
    (ctl(FUNC_AMP, ENT_USER_FU06, CTL_FU_MUTE, CH_R), 0x01),
    (ctl(FUNC_AMP, ENT_PDE23, CTL_FU_MUTE, 1), 0x01),
    (ctl(FUNC_AMP, ENT_PDE23, CTL_FU_MUTE, 2), 0x01),
    (ctl(FUNC_AMP, ENT_CS31, CTL_SAMPLE_FREQ_INDEX, 0), 0x09),
    (ctl(FUNC_AMP, ENT_FU55, CTL_FU_MUTE, 1), 0x01),
    (ctl(FUNC_AMP, ENT_FU55, CTL_FU_MUTE, 2), 0x01),
    (ctl(FUNC_AMP, ENT_OT23, CTL_VENDOR_DEF, 0), 0x00),
];

/// 16-bit (MBQ) map defaults (`rt721_sdca_mbq_defaults`).
pub const MBQ_DEFAULTS: &[(u32, u16)] = &[
    (0x0900006, 0xe000), (0x0900007, 0xc004), (0x0910000, 0x00a1), (0x0910001, 0x1256),
    (0x0910002, 0x0000), (0x0910003, 0x0000), (0x2000001, 0x0000), (0x2000002, 0x0000),
    (0x2000003, 0x0000), (0x2000013, 0x8001), (0x200003c, 0x0000), (0x5b10017, 0x1b07),
    (0x5f00044, 0x6040), (0x5f00045, 0x3333), (0x5f00048, 0x0000), (0x6100005, 0x0005),
    (0x6100007, 0x0007), (0x610000d, 0x0051), (0x6100010, 0x0180), (0x6100011, 0x0000),
    (0x6100013, 0x0000), (0x6100015, 0x0000), (0x6100017, 0x8049), (0x6100025, 0x1000),
    (0x6100029, 0x0809), (0x610002c, 0x2828), (0x610002d, 0x2929), (0x610002e, 0x3529),
    (0x610002f, 0x2901), (0x6100053, 0x2630), (0x6100054, 0x2a2a), (0x6100055, 0x152f),
    (0x6100057, 0x2200), (0x610005a, 0x2a4b), (0x610005b, 0x2a00), (0x610006a, 0x0102),
    (0x610006d, 0x0102), (0x6100092, 0x4f61),
    (ctl(FUNC_JACK, ENT_USER_FU05, CTL_FU_VOLUME, CH_L), 0x0000),
    (ctl(FUNC_JACK, ENT_USER_FU05, CTL_FU_VOLUME, CH_R), 0x0000),
    (ctl(FUNC_JACK, ENT_USER_FU0F, CTL_FU_VOLUME, CH_L), 0x0000),
    (ctl(FUNC_JACK, ENT_USER_FU0F, CTL_FU_VOLUME, CH_R), 0x0000),
    (ctl(FUNC_JACK, ENT_PLATFORM_FU44, CTL_FU_CH_GAIN, CH_L), 0xfe00),
    (ctl(FUNC_JACK, ENT_PLATFORM_FU44, CTL_FU_CH_GAIN, CH_R), 0xfe00),
    (ctl(FUNC_MIC_ARRAY, ENT_FU15, CTL_FU_CH_GAIN, 1), 0x0000),
    (ctl(FUNC_MIC_ARRAY, ENT_FU15, CTL_FU_CH_GAIN, 2), 0x0000),
    (ctl(FUNC_MIC_ARRAY, ENT_FU15, CTL_FU_CH_GAIN, 3), 0x0000),
    (ctl(FUNC_MIC_ARRAY, ENT_FU15, CTL_FU_CH_GAIN, 4), 0x0000),
    (ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_VOLUME, 1), 0x0000),
    (ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_VOLUME, 2), 0x0000),
    (ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_VOLUME, 3), 0x0000),
    (ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_VOLUME, 4), 0x0000),
    (ctl(FUNC_AMP, ENT_USER_FU06, CTL_FU_VOLUME, CH_L), 0x0000),
    (ctl(FUNC_AMP, ENT_USER_FU06, CTL_FU_VOLUME, CH_R), 0x0000),
];

/// Readable 8-bit registers (`rt721_sdca_readable_register`).
pub fn byte_readable(r: u32) -> bool {
    matches!(r, 0x2f01..=0x2f0a | 0x2f35 | 0x2f50 | 0x2f51 | 0x2f58..=0x2f5d)
        || r == ctl(FUNC_JACK, ENT0, CTL_FUNC_STATUS, 0)
        || r == ctl(FUNC_JACK, ENT_XUV, CTL_XUV, 0)
        || r == ctl(FUNC_JACK, ENT_GE49, CTL_SELECTED_MODE, 0)
        || r == ctl(FUNC_JACK, ENT_GE49, CTL_DETECTED_MODE, 0)
        || r == ctl(FUNC_MIC_ARRAY, ENT0, CTL_FUNC_STATUS, 0)
        || (ctl(FUNC_HID, ENT_HID01, CTL_HIDTX_CURRENT_OWNER, 0)..=ctl(FUNC_HID, ENT_HID01, CTL_HIDTX_MESSAGE_LENGTH, 0)).contains(&r)
        || (BUF_ADDR_HID1..=BUF_ADDR_HID2).contains(&r)
        || r == ctl(FUNC_AMP, ENT0, CTL_FUNC_STATUS, 0)
}

/// Volatile 8-bit registers (`rt721_sdca_volatile_register`): always read from the part.
pub fn byte_volatile(r: u32) -> bool {
    matches!(r, 0x2f01 | 0x2f51)
        || r == ctl(FUNC_JACK, ENT0, CTL_FUNC_STATUS, 0)
        || r == ctl(FUNC_JACK, ENT_GE49, CTL_DETECTED_MODE, 0)
        || r == ctl(FUNC_JACK, ENT_XUV, CTL_XUV, 0)
        || r == ctl(FUNC_MIC_ARRAY, ENT0, CTL_FUNC_STATUS, 0)
        || (ctl(FUNC_HID, ENT_HID01, CTL_HIDTX_CURRENT_OWNER, 0)..=ctl(FUNC_HID, ENT_HID01, CTL_HIDTX_MESSAGE_LENGTH, 0)).contains(&r)
        || (BUF_ADDR_HID1..=BUF_ADDR_HID2).contains(&r)
        || r == ctl(FUNC_AMP, ENT0, CTL_FUNC_STATUS, 0)
}

/// Readable 16-bit registers (`rt721_sdca_mbq_readable_register`).
pub fn mbq_readable(r: u32) -> bool {
    matches!(r,
        0x0900004..=0x0900009 | 0x0910000..=0x0910003 | 0x0910202 | 0x0a00005 | 0x0c00005 | 0x0d00014
        | 0x0f00004 | 0x0f00005 | 0x0310100 | 0x2000000..=0x2000003 | 0x2000013 | 0x2000026 | 0x200002c
        | 0x200003c | 0x5810000 | 0x5810033 | 0x5810036..=0x581003b | 0x5810100 | 0x5b10000..=0x5b10026
        | 0x5b10100..=0x5b10103 | 0x5f00010 | 0x5f00043 | 0x5f00045 | 0x5f00048 | 0x6100000 | 0x6100002
        | 0x6100005..=0x6100007 | 0x610000d | 0x6100010 | 0x6100011 | 0x6100013 | 0x6100015 | 0x6100017
        | 0x6100025 | 0x6100029 | 0x610002c..=0x610002f | 0x6100053..=0x6100055 | 0x6100057 | 0x610005a
        | 0x610005b | 0x610006a | 0x610006d | 0x6100092)
        || [
            ctl(FUNC_JACK, ENT_USER_FU05, CTL_FU_VOLUME, CH_L), ctl(FUNC_JACK, ENT_USER_FU05, CTL_FU_VOLUME, CH_R),
            ctl(FUNC_JACK, ENT_USER_FU0F, CTL_FU_VOLUME, CH_L), ctl(FUNC_JACK, ENT_USER_FU0F, CTL_FU_VOLUME, CH_R),
            ctl(FUNC_JACK, ENT_PLATFORM_FU44, CTL_FU_CH_GAIN, CH_L), ctl(FUNC_JACK, ENT_PLATFORM_FU44, CTL_FU_CH_GAIN, CH_R),
            ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_VOLUME, 1), ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_VOLUME, 2),
            ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_VOLUME, 3), ctl(FUNC_MIC_ARRAY, ENT_USER_FU1E, CTL_FU_VOLUME, 4),
            ctl(FUNC_AMP, ENT_USER_FU06, CTL_FU_VOLUME, CH_L), ctl(FUNC_AMP, ENT_USER_FU06, CTL_FU_VOLUME, CH_R),
        ].contains(&r)
}

/// Volatile 16-bit registers (`rt721_sdca_mbq_volatile_register`). 0x5b10017
/// (IMP_SEN_CTRL11) is left out of Linux's list, so it is cached.
pub fn mbq_volatile(r: u32) -> bool {
    matches!(r,
        0x0310100 | 0x0900005 | 0x0900009 | 0x0a00005 | 0x0c00005 | 0x0d00014 | 0x0f00004 | 0x2000000
        | 0x200000d | 0x2000019 | 0x2000020 | 0x2000026 | 0x200002c | 0x2000030 | 0x2000067 | 0x2000084
        | 0x2000086 | 0x5810000 | 0x5810036..=0x581003b | 0x5810100 | 0x5b10000..=0x5b10016
        | 0x5b10018..=0x5b10026 | 0x6100006)
}
