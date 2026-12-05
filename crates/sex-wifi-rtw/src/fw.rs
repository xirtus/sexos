// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The rtw89 firmware file: an optional multi-firmware container that holds one
//! image per chip cut and purpose, and the image itself (a header, up to ten
//! sections, each downloaded to its own address in the chip, some followed by
//! signatures for secure-boot parts). Parsing only reads; nothing is copied.

pub const MFW_SIG: u8 = 0xff;
/// Most sections in one image.
pub const SECTION_MAX: usize = 10;
/// A section with the checksum flag carries this many more bytes.
pub const SECTION_CHECKSUM_LEN: u32 = 8;
/// Sections of this type carry signatures for secure-boot parts.
pub const SECURITY_SECTION: u8 = 9;
/// One plain signature per MSS slot.
pub const SECURITY_SIGLEN: u32 = 512;
/// A security section whose MSSC field is this uses a signed key pool.
pub const FORMATTED_MSSC: u32 = 0xff;
const MSS_SIGNATURE: [u8; 8] = *b"MSSKPOOL";
const MSS_POOL_HDR: usize = 32;
const MSS_DEFKEYSETS_SIZE: u32 = 8;

const MFW_HDR: usize = 16;
const MFW_ENTRY: usize = 16;
const HDR_V0: usize = 32;
const SECTION_HDR: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FwType {
    Normal = 1,
    Wowlan = 3,
    NormalCe = 5,
    NormalB = 14,
    WowlanB = 15,
    BbMcu0 = 64,
    BbMcu1 = 65,
    LogFormat = 255,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The file or a structure in it ends early.
    Truncated,
    /// A multi-firmware file listing no images.
    Empty,
    /// No image of the type for this chip cut (or older).
    NoImage,
    /// An image entry points outside the file.
    OutOfFile,
    /// A header version this driver does not parse (1 is for 802.11be chips).
    HeaderVersion(u8),
    /// Zero sections, or more than ten.
    SectionCount(u8),
    /// The dynamic header length does not match the header.
    DynamicHeader,
    /// A signed key pool with a bad signature or layout.
    KeyPool,
    /// Secure boot asked for MSS slot `.0` but the section has only `.1`.
    MssSlot(u32, u32),
    /// The sections do not end where the file does.
    Size,
}

fn le32(b: &[u8], at: usize) -> Result<u32, Error> {
    b.get(at..at + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or(Error::Truncated)
}
fn le16(b: &[u8], at: usize) -> Result<u16, Error> {
    b.get(at..at + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or(Error::Truncated)
}
fn bits(v: u32, hi: u32, lo: u32) -> u32 { (v >> lo) & (u32::MAX >> (31 - (hi - lo))) }

/// One image listed in a multi-firmware file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub cut: u8,
    pub kind: u8,
    /// Mass-production test firmware; never picked for normal use.
    pub mp: bool,
    pub offset: u32,
    pub size: u32,
}

/// A firmware file: either one bare image ("legacy") or a container of images.
#[derive(Clone, Copy, Debug)]
pub struct Container<'a> {
    data: &'a [u8],
    count: u8,
    /// Container version (major, minor, sub, index); zero for a legacy file.
    pub version: [u8; 4],
}

impl<'a> Container<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        if data.len() < MFW_HDR || data[0] != MFW_SIG {
            if data.is_empty() { return Err(Error::Truncated); }
            return Ok(Self { data, count: 0, version: [0; 4] });
        }
        let count = data[1];
        if count == 0 { return Err(Error::Empty); }
        if MFW_HDR + count as usize * MFW_ENTRY > data.len() { return Err(Error::OutOfFile); }
        Ok(Self { data, count, version: [data[4], data[5], data[6], data[7]] })
    }

    pub fn is_legacy(&self) -> bool { self.count == 0 }

    pub fn entries(&self) -> impl Iterator<Item = Entry> + 'a {
        let data = self.data;
        (0..self.count as usize).map(move |i| {
            let e = &data[MFW_HDR + i * MFW_ENTRY..][..MFW_ENTRY];
            Entry {
                cut: e[0], kind: e[1], mp: e[2] != 0,
                offset: u32::from_le_bytes([e[4], e[5], e[6], e[7]]),
                size: u32::from_le_bytes([e[8], e[9], e[10], e[11]]),
            }
        })
    }

    /// The image of `kind` for a chip of cut `cut`: the newest cut not above the
    /// chip's, skipping test (MP) firmware. Log-format tables match on type alone.
    /// A legacy file holds only the normal image.
    pub fn select(&self, kind: FwType, cut: u8) -> Result<&'a [u8], Error> {
        if self.is_legacy() {
            return if kind == FwType::Normal { Ok(self.data) } else { Err(Error::NoImage) };
        }
        let mut best: Option<Entry> = None;
        for e in self.entries().filter(|e| e.kind == kind as u8) {
            if kind == FwType::LogFormat { best = Some(e); break; }
            if e.cut <= cut && !e.mp && best.map_or(true, |b| b.cut < e.cut) { best = Some(e); }
        }
        let e = best.ok_or(Error::NoImage)?;
        let end = (e.offset as usize).checked_add(e.size as usize).ok_or(Error::OutOfFile)?;
        self.data.get(e.offset as usize..end).ok_or(Error::OutOfFile)
    }
}

/// Elements start on this boundary after the last image.
pub const ELEMENT_ALIGN: usize = 16;
/// An element's fixed header (id, size, version, aid, reserved) plus the
/// 8-byte prefix every element body starts with; `size` counts what follows.
const ELEMENT_HDR: usize = 32;
/// Where the element-specific part (the union) starts in an element.
const ELEMENT_UNION: usize = 24;

/// Element ids (Linux `enum rtw89_fw_element_id`) this driver reads.
pub mod element {
    pub const BB_REG: u32 = 2;
    pub const BB_GAIN: u32 = 3;
    pub const RADIO_A: u32 = 4;
    pub const RADIO_B: u32 = 5;
    pub const RF_NCTL: u32 = 8;
}

/// A data element appended to a container after its images (parameter
/// tables, power limits, ...).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Element<'a> {
    pub id: u32,
    pub version: [u8; 4],
    /// Chip variant this element is for; 0 means any.
    pub aid: u16,
    /// From the element's union on: an 8-byte prefix, then `size` bytes.
    pub body: &'a [u8],
}

/// Walks the elements the way rtw89 does: from the end of the last image
/// (aligned to 16) while a whole header still fits, stopping at an element
/// whose size runs to or past the end of the file.
#[derive(Clone, Debug)]
pub struct Elements<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Iterator for Elements<'a> {
    type Item = Element<'a>;
    fn next(&mut self) -> Option<Element<'a>> {
        let d = self.data;
        if self.at == 0 || self.at.checked_add(ELEMENT_HDR)? >= d.len() { return None; }
        let id = le32(d, self.at).ok()?;
        let size = le32(d, self.at + 4).ok()? as usize;
        if self.at.checked_add(size)? >= d.len() { self.at = 0; return None; }
        // Linux would read on past the file here; we stop instead.
        let Some(body) = d.get(self.at + ELEMENT_UNION..self.at + ELEMENT_HDR + size) else { self.at = 0; return None };
        let e = Element {
            id,
            version: [d[self.at + 8], d[self.at + 9], d[self.at + 10], d[self.at + 11]],
            aid: le16(d, self.at + 12).ok()?,
            body,
        };
        self.at = (self.at + ELEMENT_HDR + size).next_multiple_of(ELEMENT_ALIGN);
        Some(e)
    }
}

impl<'a> Container<'a> {
    /// The elements after the images. A legacy file has none.
    pub fn elements(&self) -> Elements<'a> {
        if self.is_legacy() { return Elements { data: self.data, at: 0 }; }
        let last = self.entries().last();
        let at = last.map_or(0, |e| (e.offset as usize + e.size as usize).next_multiple_of(ELEMENT_ALIGN));
        Elements { data: self.data, at }
    }
}

/// What the efuse says about secure boot. `None` (blank efuse) on most retail
/// parts; the service fills this from the efuse map once that reader exists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SecureBoot {
    /// Plain-signature slot.
    pub mss_idx: u32,
    /// Key-pool selection.
    pub dev_type: u32,
    pub cust_idx: u32,
    pub key_num: u32,
    /// Firmware "default" device type (key pool chosen from the default sets).
    pub dev_type_is_default: bool,
    pub sb_sel_mgn: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Section<'a> {
    pub kind: u8,
    /// Chip address the section is downloaded to.
    pub dl_addr: u32,
    /// Download again after a firmware restart.
    pub redownload: bool,
    pub checksum: bool,
    /// The bytes to send (with the 8 checksum bytes when `checksum`).
    pub body: &'a [u8],
    /// Signature slots after the body (security sections only).
    pub mssc: u32,
    /// The signature that replaces the end of the last packet, on secure parts.
    pub key: Option<&'a [u8]>,
    /// Not sent: a second security section, or one this part has no key for.
    pub ignore: bool,
}

const NO_SECTION: Section<'static> = Section {
    kind: 0, dl_addr: 0, redownload: false, checksum: false, body: &[], mssc: 0, key: None, ignore: false,
};

/// A parsed firmware image (header version 0, the 802.11ax layout).
#[derive(Clone, Copy, Debug)]
pub struct Image<'a> {
    pub data: &'a [u8],
    /// (major, minor, sub, index), e.g. 0.27.56.14.
    pub version: [u8; 4],
    pub commit: u32,
    pub header_version: u8,
    /// Header bytes sent with the header-download command (dynamic part excluded).
    pub header_len: u32,
    pub dynamic_header_len: u32,
    /// Host-to-chip command set version the firmware speaks.
    pub cmd_version: u8,
    /// (year, month, day, hour, minute)
    pub built: (u32, u8, u8, u8, u8),
    pub sections: [Section<'a>; SECTION_MAX],
    pub section_count: u8,
}

impl<'a> Image<'a> {
    pub fn parse(fw: &'a [u8], secure: Option<SecureBoot>) -> Result<Self, Error> {
        if fw.len() < HDR_V0 { return Err(Error::Truncated); }
        let w = |i: usize| le32(fw, i * 4);
        let (w1, w3, w4, w6, w7) = (w(1)?, w(3)?, w(4)?, w(6)?, w(7)?);
        let header_version = bits(w3, 31, 24) as u8;
        if header_version != 0 { return Err(Error::HeaderVersion(header_version)); }
        let count = bits(w6, 15, 8) as u8;
        if count == 0 || count as usize > SECTION_MAX { return Err(Error::SectionCount(count)); }
        let base = (HDR_V0 + count as usize * SECTION_HDR) as u32;
        if base as usize > fw.len() { return Err(Error::Truncated); }
        let (header_len, dynamic_header_len) = if w7 & (1 << 16) != 0 {
            let total = bits(w3, 23, 16);
            let dynamic = total.checked_sub(base).ok_or(Error::DynamicHeader)?;
            if le32(fw, base as usize)? != dynamic { return Err(Error::DynamicHeader); }
            (total, dynamic)
        } else {
            (base, 0)
        };
        let mut img = Image {
            data: fw,
            version: [bits(w1, 7, 0) as u8, bits(w1, 15, 8) as u8, bits(w1, 23, 16) as u8, bits(w1, 31, 24) as u8],
            commit: w(2)?,
            header_version,
            header_len: header_len - dynamic_header_len,
            dynamic_header_len,
            cmd_version: bits(w7, 31, 24) as u8,
            built: (w(5)?, bits(w4, 7, 0) as u8, bits(w4, 15, 8) as u8, bits(w4, 23, 16) as u8, bits(w4, 31, 24) as u8),
            sections: [NO_SECTION; SECTION_MAX],
            section_count: count,
        };
        let mut at = header_len as usize;
        let mut have_security = false;
        for i in 0..count as usize {
            let h = HDR_V0 + i * SECTION_HDR;
            let (s0, s1, s2) = (le32(fw, h)?, le32(fw, h + 4)?, le32(fw, h + 8)?);
            let checksum = s1 & (1 << 28) != 0;
            let len = bits(s1, 23, 0) + if checksum { SECTION_CHECKSUM_LEN } else { 0 };
            let body = fw.get(at..at.checked_add(len as usize).ok_or(Error::Size)?).ok_or(Error::Size)?;
            let kind = bits(s1, 27, 24) as u8;
            let mut sec = Section { kind, dl_addr: s0 & 0x1fff_ffff, redownload: s1 & (1 << 29) != 0,
                checksum, body, mssc: 0, key: None, ignore: false };
            let mut trailer = 0u32;
            if kind == SECURITY_SECTION {
                sec.mssc = s2;
                trailer = security(fw, at, len, &mut sec, secure, &mut have_security)?;
            }
            img.sections[i] = sec;
            at = len.checked_add(trailer).and_then(|n| at.checked_add(n as usize)).ok_or(Error::Truncated)?;
        }
        if at != fw.len() { return Err(Error::Size); }
        Ok(img)
    }

    pub fn sections(&self) -> &[Section<'a>] { &self.sections[..self.section_count as usize] }

    /// The header as the header-download command sends it: the static part, with
    /// the download packet size written into word 7.
    pub fn download_header(&self, part_size: u32, out: &mut [u8]) -> Result<usize, Error> {
        let n = self.header_len as usize;
        let dst = out.get_mut(..n).ok_or(Error::Truncated)?;
        dst.copy_from_slice(&self.data[..n]);
        let w7 = (le32(dst, 28)? & !0xffff) | (part_size & 0xffff);
        dst[28..32].copy_from_slice(&w7.to_le_bytes());
        Ok(n)
    }
}

/// Handles a security section: returns how many signature bytes follow its body
/// and sets `key`/`ignore` the way the chip's boot ROM expects.
fn security<'a>(fw: &'a [u8], at: usize, len: u32, sec: &mut Section<'a>, secure: Option<SecureBoot>, have: &mut bool) -> Result<u32, Error> {
    if sec.mssc & 0xff == FORMATTED_MSSC {
        let pool = at.checked_add(len as usize).ok_or(Error::Truncated)?;
        let hdr = fw.get(pool..pool.checked_add(MSS_POOL_HDR).ok_or(Error::Truncated)?).ok_or(Error::Truncated)?;
        if hdr[..8] != MSS_SIGNATURE || hdr[20] != 0 { return Err(Error::KeyPool); }
        let key_raw_offset = le32(hdr, 12)?;
        let defen = hdr[16] != 0;
        let dev_max = hdr[21] as u32;
        let keypairs = le16(hdr, 22)? as u32;
        let cust_max = le16(hdr, 24)? as u32;
        let key_max = le16(hdr, 26)? as u32;
        // Linux computes these in u32 and lets a hostile file wrap them; refuse instead.
        let mut table = key_max.checked_mul(cust_max).and_then(|n| n.checked_mul(dev_max)).ok_or(Error::Truncated)? >> 3;
        if defen { table = table.checked_add(MSS_DEFKEYSETS_SIZE).ok_or(Error::Truncated)?; }
        if table.checked_add(MSS_POOL_HDR as u32) != Some(key_raw_offset) { return Err(Error::KeyPool); }
        // Signature length (bytes/4) sits at offset 60 of the section body.
        let sig = (le16(fw, at + 60)? as u32) >> 2;
        let sig = if sig == 0 { 512 } else { sig };
        let trailer = keypairs.checked_mul(sig).and_then(|n| n.checked_add(table)).and_then(|n| n.checked_add(MSS_POOL_HDR as u32))
            .ok_or(Error::Truncated)?;
        if let Some(s) = secure {
            let want = le32(fw, at + 58)?; // sb_sel_ver, at body offset 58
            if want != 0 && want != s.sb_sel_mgn {
                sec.ignore = true;
                return Ok(trailer);
            }
            let rmp = fw.get(pool + MSS_POOL_HDR..pool + MSS_POOL_HDR + table as usize).ok_or(Error::Truncated)?;
            let sel = if s.dev_type_is_default {
                if !defen { sec.ignore = true; return Ok(trailer); }
                s.cust_idx * key_max + s.key_num
            } else {
                (if defen { MSS_DEFKEYSETS_SIZE << 3 } else { 0 })
                    + s.dev_type * key_max * cust_max + s.cust_idx * key_max + s.key_num
            };
            let (byte, bit) = ((sel >> 3) as usize, sel & 7);
            if byte >= rmp.len() || rmp[byte] & (1 << bit) == 0 { sec.ignore = true; return Ok(trailer); }
            let idx = rmp[..byte].iter().map(|b| b.count_ones()).sum::<u32>() + (rmp[byte] & ((1u8 << bit) - 1)).count_ones();
            let k = sig.checked_mul(idx).and_then(|n| pool.checked_add(key_raw_offset as usize)?.checked_add(n as usize)).ok_or(Error::Truncated)?;
            sec.key = Some(fw.get(k..k.checked_add(sig as usize).ok_or(Error::Truncated)?).ok_or(Error::Truncated)?);
        }
        if *have { sec.ignore = true; } else { *have = true; }
        Ok(trailer)
    } else {
        // FWSECTION_HDR_W2_MSSC is the whole word 2 in Linux too (GENMASK(31, 0)); a
        // hostile count must not wrap the trailer length.
        let trailer = sec.mssc.checked_mul(SECURITY_SIGLEN).ok_or(Error::Truncated)?;
        if let Some(s) = secure {
            if s.mss_idx >= sec.mssc { return Err(Error::MssSlot(s.mss_idx, sec.mssc)); }
            let k = at + len as usize + (s.mss_idx * SECURITY_SIGLEN) as usize; // mss_idx < mssc, so no wrap
            sec.key = Some(fw.get(k..k + SECURITY_SIGLEN as usize).ok_or(Error::Truncated)?);
        }
        *have = true;
        Ok(trailer)
    }
}
