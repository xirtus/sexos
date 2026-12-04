// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Headers of AMD GPU firmware files (the `amdgpu/*.bin` files in
//! linux-firmware), as laid out in AMD's MIT-licensed `amdgpu_ucode.h`.
//!
//! Every file starts with the same 32-byte common header; a header-version
//! specific part follows. All fields are little-endian. Parsing never trusts a
//! size: every slice handed back has been checked against the file length.

use crate::Error;

fn u16_at(b: &[u8], off: usize) -> Result<u16, Error> {
    let s = b.get(off..off + 2).ok_or(Error::BadFirmware)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

pub(crate) fn u32_at(b: &[u8], off: usize) -> Result<u32, Error> {
    let s = b.get(off..off + 4).ok_or(Error::BadFirmware)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn slice(b: &[u8], off: u32, len: u32) -> Result<&[u8], Error> {
    let start = off as usize;
    let end = start.checked_add(len as usize).ok_or(Error::BadFirmware)?;
    b.get(start..end).ok_or(Error::BadFirmware)
}

/// `common_firmware_header` (32 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Common {
    pub size_bytes: u32,
    pub header_size_bytes: u32,
    pub header_major: u16,
    pub header_minor: u16,
    pub ip_major: u16,
    pub ip_minor: u16,
    pub ucode_version: u32,
    pub ucode_size_bytes: u32,
    pub ucode_array_offset_bytes: u32,
    pub crc32: u32,
}

pub const COMMON_LEN: usize = 32;

impl Common {
    pub fn parse(b: &[u8]) -> Result<Common, Error> {
        let h = Common {
            size_bytes: u32_at(b, 0)?,
            header_size_bytes: u32_at(b, 4)?,
            header_major: u16_at(b, 8)?,
            header_minor: u16_at(b, 10)?,
            ip_major: u16_at(b, 12)?,
            ip_minor: u16_at(b, 14)?,
            ucode_version: u32_at(b, 16)?,
            ucode_size_bytes: u32_at(b, 20)?,
            ucode_array_offset_bytes: u32_at(b, 24)?,
            crc32: u32_at(b, 28)?,
        };
        if (h.size_bytes as usize) > b.len() || (h.header_size_bytes as usize) < COMMON_LEN {
            return Err(Error::BadFirmware);
        }
        Ok(h)
    }

    /// The main payload (`ucode_array_offset_bytes`, `ucode_size_bytes`).
    pub fn payload<'a>(&self, file: &'a [u8]) -> Result<&'a [u8], Error> {
        slice(file, self.ucode_array_offset_bytes, self.ucode_size_bytes)
    }
}

/// A PSP-side firmware image inside a PSP file (TOC, sOS, TA, ...).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Image<'a> {
    pub fw_version: u32,
    pub feature_version: u32,
    pub bytes: &'a [u8],
}

/// The TOC file (`psp_<mp0>_toc.bin`): a `psp_firmware_header_v1_0` whose
/// payload is the table of contents PSP parses to size the TMR (trusted memory
/// region) for every firmware it will hold.
pub fn toc(file: &[u8]) -> Result<Image<'_>, Error> {
    let h = Common::parse(file)?;
    if h.header_major != 1 {
        return Err(Error::BadFirmware);
    }
    Ok(Image {
        fw_version: h.ucode_version,
        // psp_fw_legacy_bin_desc.fw_version right after the common header
        feature_version: u32_at(file, COMMON_LEN)?,
        bytes: h.payload(file)?,
    })
}

/// Kinds of image in a v2 PSP file's descriptor list (`enum psp_fw_type`).
pub mod psp_bin {
    pub const SOS: u32 = 1;
    pub const SYS_DRV: u32 = 2;
    pub const KDB: u32 = 3;
    pub const TOC: u32 = 4;
    pub const SPL: u32 = 5;
    pub const RL: u32 = 6;
    pub const SOC_DRV: u32 = 7;
    pub const INTF_DRV: u32 = 8;
    pub const DBG_DRV: u32 = 9;
    pub const RAS_DRV: u32 = 10;
    pub const IPKEYMGR_DRV: u32 = 11;
    pub const SPDM_DRV: u32 = 12;
}

/// Kinds of trusted application in a v2 TA file (`enum ta_fw_type`).
pub mod ta_bin {
    pub const ASD: u32 = 1;
    pub const TA_XGMI: u32 = 2;
    pub const TA_RAS: u32 = 3;
    pub const TA_HDCP: u32 = 4;
    pub const TA_DTM: u32 = 5;
    pub const TA_RAP: u32 = 6;
    pub const TA_SECUREDISPLAY: u32 = 7;
}

/// The descriptors of a v2 PSP or TA file (`psp_firmware_header_v2_x`,
/// `ta_firmware_header_v2_0`): a count, then `{type, version, offset, size}`
/// records whose offsets count from the start of the payload.
pub struct BinList<'a> {
    file: &'a [u8],
    payload_off: u32,
    count: u32,
    first: usize,
}

impl<'a> BinList<'a> {
    /// `psp_firmware_header_v2_0` (minor 0) or `_v2_1` (minor 1, one extra
    /// index word before the list), and `ta_firmware_header_v2_0`.
    pub fn parse(file: &'a [u8]) -> Result<BinList<'a>, Error> {
        let h = Common::parse(file)?;
        if h.header_major != 2 {
            return Err(Error::BadFirmware);
        }
        let count = u32_at(file, COMMON_LEN)?;
        let first = COMMON_LEN + 4 + if h.header_minor >= 1 { 4 } else { 0 };
        if count > 64 || first + count as usize * 16 > h.header_size_bytes.max(file.len() as u32) as usize {
            return Err(Error::BadFirmware);
        }
        Ok(BinList { file, payload_off: h.ucode_array_offset_bytes, count, first })
    }

    pub fn len(&self) -> u32 { self.count }
    pub fn is_empty(&self) -> bool { self.count == 0 }

    /// The `i`th record: (type, image).
    pub fn get(&self, i: u32) -> Result<(u32, Image<'a>), Error> {
        if i >= self.count {
            return Err(Error::BadArgument);
        }
        let d = self.first + i as usize * 16;
        let kind = u32_at(self.file, d)?;
        let version = u32_at(self.file, d + 4)?;
        let off = self.payload_off.checked_add(u32_at(self.file, d + 8)?).ok_or(Error::BadFirmware)?;
        let len = u32_at(self.file, d + 12)?;
        Ok((kind, Image { fw_version: version, feature_version: version, bytes: slice(self.file, off, len)? }))
    }

    /// The first record of `kind`.
    pub fn find(&self, kind: u32) -> Option<Image<'a>> {
        (0..self.count).filter_map(|i| self.get(i).ok()).find(|(k, _)| *k == kind).map(|(_, img)| img)
    }
}
