// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The two firmware files of an MT7921/MT7925 (linux-firmware `mediatek/`):
//!
//! - the ROM patch (`*_patch_mcu_*_hdr.bin`): a big-endian 96-byte header,
//!   then one 64-byte descriptor per section (type, file offset, size, load
//!   address, length, encryption info), then the section bytes;
//! - the RAM code (`WIFI_RAM_CODE_*.bin`): region bytes from the start of the
//!   file, then one 40-byte little-endian descriptor per region, then a
//!   36-byte trailer (chip, eco, region count, version, build date) that ends
//!   the file.
//!
//! Layouts and flag bits are Linux mt76's (`struct mt76_connac2_patch_hdr`,
//! `_patch_sec`, `_fw_trailer`, `_fw_region` in mt76_connac_mcu.h); parsing
//! only reads, nothing is copied.

pub const PATCH_HDR_BYTES: usize = 96;
pub const PATCH_SEC_BYTES: usize = 64;
pub const TRAILER_BYTES: usize = 36;
pub const REGION_BYTES: usize = 40;

pub const PATCH_SEC_TYPE_MASK: u32 = 0xffff; // linux: PATCH_SEC_TYPE_MASK mt76_connac_mcu.h
pub const PATCH_SEC_TYPE_INFO: u32 = 0x2; // linux: PATCH_SEC_TYPE_INFO mt76_connac_mcu.h
pub const PATCH_SEC_NOT_SUPPORT: u32 = 0xffff_ffff; // linux: PATCH_SEC_NOT_SUPPORT mt76_connac_mcu.h
pub const PATCH_SEC_ENC_TYPE_PLAIN: u32 = 0x00; // linux: PATCH_SEC_ENC_TYPE_PLAIN mt76_connac_mcu.h
pub const PATCH_SEC_ENC_TYPE_AES: u32 = 0x01; // linux: PATCH_SEC_ENC_TYPE_AES mt76_connac_mcu.h
pub const PATCH_SEC_ENC_TYPE_SCRAMBLE: u32 = 0x02; // linux: PATCH_SEC_ENC_TYPE_SCRAMBLE mt76_connac_mcu.h
pub const PATCH_SEC_ENC_AES_KEY_MASK: u32 = 0xff; // linux: PATCH_SEC_ENC_AES_KEY_MASK mt76_connac_mcu.h

pub const FW_FEATURE_SET_ENCRYPT: u8 = 1 << 0; // linux: FW_FEATURE_SET_ENCRYPT mt76_connac_mcu.h
pub const FW_FEATURE_SET_KEY_IDX: u8 = 0x6; // linux: FW_FEATURE_SET_KEY_IDX mt76_connac_mcu.h
pub const FW_FEATURE_ENCRY_MODE: u8 = 1 << 4; // linux: FW_FEATURE_ENCRY_MODE mt76_connac_mcu.h
pub const FW_FEATURE_OVERRIDE_ADDR: u8 = 1 << 5; // linux: FW_FEATURE_OVERRIDE_ADDR mt76_connac_mcu.h
pub const FW_FEATURE_NON_DL: u8 = 1 << 6; // linux: FW_FEATURE_NON_DL mt76_connac_mcu.h

pub const DL_MODE_ENCRYPT: u32 = 1 << 0; // linux: DL_MODE_ENCRYPT mt76_connac_mcu.h
pub const DL_MODE_KEY_IDX: u32 = 0x6; // linux: DL_MODE_KEY_IDX mt76_connac_mcu.h
pub const DL_MODE_RESET_SEC_IV: u32 = 1 << 3; // linux: DL_MODE_RESET_SEC_IV mt76_connac_mcu.h
pub const DL_MODE_WORKING_PDA_CR4: u32 = 1 << 4; // linux: DL_MODE_WORKING_PDA_CR4 mt76_connac_mcu.h
pub const DL_CONFIG_ENCRY_MODE_SEL: u32 = 1 << 6; // linux: DL_CONFIG_ENCRY_MODE_SEL mt76_connac_mcu.h
pub const DL_MODE_NEED_RSP: u32 = 1 << 31; // linux: DL_MODE_NEED_RSP mt76_connac_mcu.h

pub const FW_START_OVERRIDE: u32 = 1 << 0; // linux: FW_START_OVERRIDE mt76_connac_mcu.h
pub const FW_START_WORKING_PDA_CR4: u32 = 1 << 2; // linux: FW_START_WORKING_PDA_CR4 mt76_connac_mcu.h

/// Load addresses the boot ROM treats as patch areas: a download there opens
/// with PATCH_START_REQ instead of TARGET_ADDRESS_LEN_REQ.
pub const MCU_PATCH_ADDRESS: u32 = 0x20_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The file or a structure in it ends early.
    Truncated,
    /// A patch section that is not a plain "info" section.
    SectionType(u32),
    /// A section or region points outside the file.
    OutOfFile,
    /// No regions / no sections.
    Empty,
    /// An encryption type the ROM cannot take.
    Encryption(u32),
}

fn be32(b: &[u8], at: usize) -> Result<u32, Error> {
    b.get(at..at + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]])).ok_or(Error::Truncated)
}
fn le32(b: &[u8], at: usize) -> Result<u32, Error> {
    b.get(at..at + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or(Error::Truncated)
}

/// One downloadable piece: load address, bytes, and the download mode word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece<'a> {
    pub addr: u32,
    pub data: &'a [u8],
    pub mode: u32,
}

/// The ROM patch file.
#[derive(Clone, Copy, Debug)]
pub struct Patch<'a> {
    pub bytes: &'a [u8],
    pub build_date: &'a [u8],
    pub platform: &'a [u8],
    pub hw_sw_ver: u32,
    pub patch_ver: u32,
    pub sections: u32,
}

impl<'a> Patch<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        if bytes.len() < PATCH_HDR_BYTES { return Err(Error::Truncated); }
        let sections = be32(bytes, 32 + 12)?;
        if sections == 0 { return Err(Error::Empty); }
        let p = Self { bytes, build_date: &bytes[0..16], platform: &bytes[16..20], hw_sw_ver: be32(bytes, 20)?, patch_ver: be32(bytes, 24)?, sections };
        for i in 0..sections as usize { p.section(i)?; }
        Ok(p)
    }

    /// Section `i` with its download mode (mt76_connac2_get_data_mode for
    /// connac2/connac3 chips).
    pub fn section(&self, i: usize) -> Result<Piece<'a>, Error> {
        let at = PATCH_HDR_BYTES + i * PATCH_SEC_BYTES;
        if at + PATCH_SEC_BYTES > self.bytes.len() { return Err(Error::Truncated); }
        let ty = be32(self.bytes, at)?;
        if ty & PATCH_SEC_TYPE_MASK != PATCH_SEC_TYPE_INFO { return Err(Error::SectionType(ty)); }
        let offs = be32(self.bytes, at + 4)? as usize;
        let addr = be32(self.bytes, at + 12)?;
        let len = be32(self.bytes, at + 16)? as usize;
        let info = be32(self.bytes, at + 20)?;
        let data = self.bytes.get(offs..offs.checked_add(len).ok_or(Error::OutOfFile)?).ok_or(Error::OutOfFile)?;
        Ok(Piece { addr, data, mode: patch_mode(info)? })
    }
}

/// Download mode for a patch section's security info word.
pub fn patch_mode(info: u32) -> Result<u32, Error> {
    let mut mode = DL_MODE_NEED_RSP;
    if info == PATCH_SEC_NOT_SUPPORT { return Ok(mode); }
    match info >> 24 {
        PATCH_SEC_ENC_TYPE_PLAIN => {}
        PATCH_SEC_ENC_TYPE_AES => {
            mode |= DL_MODE_ENCRYPT | DL_MODE_RESET_SEC_IV;
            mode |= ((info & PATCH_SEC_ENC_AES_KEY_MASK) << 1) & DL_MODE_KEY_IDX;
        }
        PATCH_SEC_ENC_TYPE_SCRAMBLE => mode |= DL_MODE_ENCRYPT | DL_CONFIG_ENCRY_MODE_SEL | DL_MODE_RESET_SEC_IV,
        t => return Err(Error::Encryption(t)),
    }
    Ok(mode)
}

/// Download mode for a RAM region's feature byte (mt76_connac_mcu_gen_dl_mode, WM firmware).
pub fn region_mode(feature_set: u8) -> u32 {
    let mut mode = 0;
    if feature_set & FW_FEATURE_SET_ENCRYPT != 0 { mode |= DL_MODE_ENCRYPT | DL_MODE_RESET_SEC_IV; }
    if feature_set & FW_FEATURE_ENCRY_MODE != 0 { mode |= DL_CONFIG_ENCRY_MODE_SEL; }
    mode |= (((feature_set & FW_FEATURE_SET_KEY_IDX) >> 1) as u32) << 1;
    mode | DL_MODE_NEED_RSP
}

/// One RAM-code region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region<'a> {
    pub addr: u32,
    pub feature_set: u8,
    pub kind: u8,
    /// None for a region the host does not download (FW_FEATURE_NON_DL).
    pub piece: Option<Piece<'a>>,
}

/// The RAM code file.
#[derive(Clone, Copy, Debug)]
pub struct Ram<'a> {
    pub bytes: &'a [u8],
    pub chip_id: u8,
    pub eco: u8,
    pub regions: u8,
    pub version: &'a [u8],
    pub build_date: &'a [u8],
}

impl<'a> Ram<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        if bytes.len() < TRAILER_BYTES { return Err(Error::Truncated); }
        let t = &bytes[bytes.len() - TRAILER_BYTES..];
        let regions = t[2];
        if regions == 0 { return Err(Error::Empty); }
        if bytes.len() < TRAILER_BYTES + regions as usize * REGION_BYTES { return Err(Error::Truncated); }
        let ram = Self { bytes, chip_id: t[0], eco: t[1], regions, version: &t[7..17], build_date: &t[17..32] };
        for i in 0..regions as usize { ram.region(i)?; }
        Ok(ram)
    }

    fn desc_at(&self, i: usize) -> usize {
        self.bytes.len() - TRAILER_BYTES - (self.regions as usize - i) * REGION_BYTES
    }

    /// Region `i`; data offsets add up region lengths from the start of the file.
    pub fn region(&self, i: usize) -> Result<Region<'a>, Error> {
        let mut offset = 0usize;
        for j in 0..i { offset += le32(self.bytes, self.desc_at(j) + 20)? as usize; }
        let d = self.desc_at(i);
        let addr = le32(self.bytes, d + 16)?;
        let len = le32(self.bytes, d + 20)? as usize;
        let feature_set = self.bytes[d + 24];
        let kind = self.bytes[d + 25];
        let piece = if feature_set & FW_FEATURE_NON_DL != 0 {
            None
        } else {
            let end = offset.checked_add(len).ok_or(Error::OutOfFile)?;
            if end > self.desc_at(0) { return Err(Error::OutOfFile); }
            Some(Piece { addr, data: &self.bytes[offset..end], mode: region_mode(feature_set) })
        };
        Ok(Region { addr, feature_set, kind, piece })
    }

    /// The FW_START_REQ (address, option) pair after all regions are down:
    /// the last region marked override-address names the entry point.
    pub fn start(&self) -> (u32, u32) {
        let mut over = 0;
        for i in 0..self.regions as usize {
            if let Ok(r) = self.region(i) {
                if r.feature_set & FW_FEATURE_NON_DL == 0 && r.feature_set & FW_FEATURE_OVERRIDE_ADDR != 0 { over = r.addr; }
            }
        }
        (over, if over != 0 { FW_START_OVERRIDE } else { 0 })
    }
}
