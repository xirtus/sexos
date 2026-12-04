// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Which firmware images PSP must load for the GFX 11 graphics block and the
//! SDMA 6 copy engines, cut out of the `amdgpu/*.bin` files, in the order PSP
//! takes them.
//!
//! Layouts come from AMD's MIT-licensed `amdgpu_ucode.h`. Strix Halo
//! (GC 11.5.1) ships F32 command processors (v1 headers: one image plus a jump
//! table), not the RS64 cores of the GC 11.0 dGPUs, so its list is: SDMA
//! context and control threads, PFP, ME, MEC (+ its jump table), the two MES
//! pipes (scheduler and KIQ, code + data each), IMU (instruction + data), the
//! RLC save/restore lists, RLC IRAM/DRAM, RLC_P and finally RLC_G, which
//! starts the graphics block.
//!
//! No allocation: a [`LoadList`] is a fixed array of slices into the files.

use crate::psp::fw;
use crate::ucode::{u32_at, Common, COMMON_LEN};
use crate::Error;

/// One image PSP loads: its `GFX_FW_TYPE_*` and its bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part<'a> {
    pub id: Ucode,
    pub fw_type: u32,
    /// The bytes to send; `None` asks PSP to use the copy in the platform
    /// firmware image (IFWI), with `ifwi_size` bytes reserved.
    pub bytes: Option<&'a [u8]>,
    pub ifwi_size: u32,
}

impl Part<'_> {
    pub fn size(&self) -> u32 {
        self.bytes.map_or(self.ifwi_size, |b| b.len() as u32)
    }
}

/// Firmware images in the order PSP gets them (the order of AMD's
/// `AMDGPU_UCODE_ID` list, which the hardware sequencing depends on: RLC_G
/// last, because loading it starts the graphics block).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ucode {
    SdmaTh0,
    SdmaTh1,
    CpPfp,
    CpMe,
    CpMec1,
    CpMec1Jt,
    CpMes,
    CpMesData,
    CpMes1,
    CpMes1Data,
    ImuI,
    ImuD,
    RlcRestoreListCntl,
    RlcRestoreListGpm,
    RlcRestoreListSrm,
    RlcIram,
    RlcDram,
    RlcP,
    RlcV,
    RlcG,
}

impl Ucode {
    pub const fn fw_type(self) -> u32 {
        match self {
            Ucode::SdmaTh0 => fw::SDMA_UCODE_TH0,
            Ucode::SdmaTh1 => fw::SDMA_UCODE_TH1,
            Ucode::CpPfp => fw::CP_PFP,
            Ucode::CpMe => fw::CP_ME,
            Ucode::CpMec1 => fw::CP_MEC,
            Ucode::CpMec1Jt => fw::CP_MEC_ME1,
            Ucode::CpMes => fw::CP_MES,
            Ucode::CpMesData => fw::MES_STACK,
            Ucode::CpMes1 => fw::CP_MES_KIQ,
            Ucode::CpMes1Data => fw::MES_KIQ_STACK,
            Ucode::ImuI => fw::IMU_I,
            Ucode::ImuD => fw::IMU_D,
            Ucode::RlcRestoreListCntl => fw::RLC_RESTORE_LIST_SRM_CNTL,
            Ucode::RlcRestoreListGpm => fw::RLC_RESTORE_LIST_GPM_MEM,
            Ucode::RlcRestoreListSrm => fw::RLC_RESTORE_LIST_SRM_MEM,
            Ucode::RlcIram => fw::RLC_IRAM,
            Ucode::RlcDram => fw::RLC_DRAM_BOOT,
            Ucode::RlcP => fw::RLC_P,
            Ucode::RlcV => fw::RLC_V,
            Ucode::RlcG => fw::RLC_G,
        }
    }
}

/// When the IMU file is missing on an APU, PSP is told to use the IMU image
/// in the platform firmware, with this much room per half.
pub const IMU_IFWI_SIZE: u32 = 66304;

/// The files for one GFX 11 APU, as read from `amdgpu/` (Strix Halo:
/// `gc_11_5_1_{pfp,me,mec,rlc,mes_2,mes1,imu}.bin`, `sdma_6_1_1.bin`).
#[derive(Clone, Copy, Default)]
pub struct Files<'a> {
    pub pfp: &'a [u8],
    pub me: &'a [u8],
    pub mec: &'a [u8],
    pub rlc: &'a [u8],
    /// MES scheduler pipe (`*_mes_2.bin`).
    pub mes: &'a [u8],
    /// MES KIQ pipe (`*_mes1.bin`).
    pub mes1: &'a [u8],
    /// Optional on APUs: PSP falls back to the platform firmware's copy.
    pub imu: Option<&'a [u8]>,
    pub sdma: &'a [u8],
}

pub const MAX_PARTS: usize = 20;

/// The images to load, in order.
pub struct LoadList<'a> {
    parts: [Option<Part<'a>>; MAX_PARTS],
    len: usize,
}

impl<'a> LoadList<'a> {
    fn new() -> LoadList<'a> { LoadList { parts: [None; MAX_PARTS], len: 0 } }

    fn push(&mut self, id: Ucode, bytes: &'a [u8]) -> Result<(), Error> {
        self.put(Part { id, fw_type: id.fw_type(), bytes: Some(bytes), ifwi_size: 0 })
    }

    fn put(&mut self, p: Part<'a>) -> Result<(), Error> {
        if self.len == MAX_PARTS { return Err(Error::BadFirmware); }
        self.parts[self.len] = Some(p);
        self.len += 1;
        Ok(())
    }

    pub fn len(&self) -> usize { self.len }
    pub fn is_empty(&self) -> bool { self.len == 0 }
    pub fn iter(&self) -> impl Iterator<Item = &Part<'a>> { self.parts[..self.len].iter().flatten() }
    pub fn get(&self, id: Ucode) -> Option<&Part<'a>> { self.iter().find(|p| p.id == id) }
    /// Biggest single image: the staging buffer must hold this much.
    pub fn largest(&self) -> u32 { self.iter().map(Part::size).max().unwrap_or(0) }

    fn sort(&mut self) {
        // Insertion sort; at most 20 entries.
        for i in 1..self.len {
            let mut j = i;
            while j > 0 && self.parts[j - 1].unwrap().id > self.parts[j].unwrap().id {
                self.parts.swap(j - 1, j);
                j -= 1;
            }
        }
    }
}

fn bytes(file: &[u8], off: u32, len: u32) -> Result<&[u8], Error> {
    let s = off as usize;
    let e = s.checked_add(len as usize).ok_or(Error::BadFirmware)?;
    file.get(s..e).ok_or(Error::BadFirmware)
}

fn header(file: &[u8], major: u16, min_len: usize) -> Result<Common, Error> {
    let h = Common::parse(file)?;
    if h.header_major != major || (h.header_size_bytes as usize) < min_len {
        return Err(Error::BadFirmware);
    }
    Ok(h)
}

/// An F32 command-processor file (`gfx_firmware_header_v1_0`): the image and
/// (for MEC) its jump table, `jt_offset`/`jt_size` counted in dwords.
pub struct Cp<'a> {
    pub version: u32,
    pub feature: u32,
    pub image: &'a [u8],
    pub jt: &'a [u8],
}

pub fn cp(file: &[u8]) -> Result<Cp<'_>, Error> {
    let h = header(file, 1, COMMON_LEN + 12)?;
    let all = h.payload(file)?;
    let jt_off = u32_at(file, COMMON_LEN + 4)?.checked_mul(4).ok_or(Error::BadFirmware)?;
    let jt_len = u32_at(file, COMMON_LEN + 8)?.checked_mul(4).ok_or(Error::BadFirmware)?;
    let jt = bytes(all, jt_off, jt_len)?;
    // The image proper is everything but the jump table at its end.
    let image = all.get(..all.len() - jt_len as usize).ok_or(Error::BadFirmware)?;
    Ok(Cp { version: h.ucode_version, feature: u32_at(file, COMMON_LEN)?, image, jt })
}

/// The RLC file (`rlc_firmware_header_v2_x`): RLC_G plus, by minor version,
/// save/restore lists (2.1), IRAM/DRAM (2.2) and RLC_P/RLC_V (2.3). Offsets of
/// the extra images count from the start of the file.
pub struct Rlc<'a> {
    pub version: u32,
    pub minor: u16,
    pub g: &'a [u8],
    pub restore_cntl: &'a [u8],
    pub restore_gpm: &'a [u8],
    pub restore_srm: &'a [u8],
    pub iram: &'a [u8],
    pub dram: &'a [u8],
    pub p: &'a [u8],
    pub v: &'a [u8],
}

const RLC_V2_0_LEN: usize = COMMON_LEN + 18 * 4;

pub fn rlc(file: &[u8]) -> Result<Rlc<'_>, Error> {
    let h = header(file, 2, RLC_V2_0_LEN)?;
    let w = |i: usize| u32_at(file, RLC_V2_0_LEN + i * 4);
    let need = |words: usize| if h.header_size_bytes as usize >= RLC_V2_0_LEN + words * 4 { Ok(()) } else { Err(Error::BadFirmware) };
    let part = |size: u32, off: u32| if size == 0 { Ok(&file[..0]) } else { bytes(file, off, size) };
    let mut r = Rlc {
        version: h.ucode_version, minor: h.header_minor, g: h.payload(file)?,
        restore_cntl: &[], restore_gpm: &[], restore_srm: &[], iram: &[], dram: &[], p: &[], v: &[],
    };
    if h.header_minor >= 1 {
        need(13)?;
        r.restore_cntl = part(w(3)?, w(4)?)?;
        r.restore_gpm = part(w(7)?, w(8)?)?;
        r.restore_srm = part(w(11)?, w(12)?)?;
    }
    if h.header_minor >= 2 {
        need(17)?;
        r.iram = part(w(13)?, w(14)?)?;
        r.dram = part(w(15)?, w(16)?)?;
    }
    if h.header_minor >= 3 {
        need(25)?;
        r.p = part(w(19)?, w(20)?)?;
        r.v = part(w(23)?, w(24)?)?;
    }
    Ok(r)
}

/// A MES file (`mes_firmware_header_v1_0`): code and data, each with the
/// address the MES core runs it at.
pub struct Mes<'a> {
    pub code: &'a [u8],
    pub data: &'a [u8],
    pub code_start: u64,
    pub data_start: u64,
}

pub fn mes(file: &[u8]) -> Result<Mes<'_>, Error> {
    header(file, 1, COMMON_LEN + 40)?;
    let w = |i: usize| u32_at(file, COMMON_LEN + i * 4);
    Ok(Mes {
        code: bytes(file, w(2)?, w(1)?)?,
        data: bytes(file, w(5)?, w(4)?)?,
        code_start: w(6)? as u64 | (w(7)? as u64) << 32,
        data_start: w(8)? as u64 | (w(9)? as u64) << 32,
    })
}

/// An SDMA 6 file with two threads (`sdma_firmware_header_v2_0`): context
/// thread at the payload, control thread at `ctl_ucode_offset`.
pub struct Sdma<'a> {
    pub version: u32,
    pub ctx: &'a [u8],
    pub ctl: &'a [u8],
}

pub fn sdma(file: &[u8]) -> Result<Sdma<'_>, Error> {
    let h = header(file, 2, COMMON_LEN + 32)?;
    let w = |i: usize| u32_at(file, COMMON_LEN + i * 4);
    Ok(Sdma {
        version: h.ucode_version,
        ctx: bytes(file, h.ucode_array_offset_bytes, w(1)?)?,
        ctl: bytes(file, w(4)?, w(5)?)?,
    })
}

/// The IMU file (`imu_firmware_header_v1_0`): instruction RAM, then data RAM
/// right behind it in the payload.
pub struct Imu<'a> {
    pub iram: &'a [u8],
    pub dram: &'a [u8],
}

pub fn imu(file: &[u8]) -> Result<Imu<'_>, Error> {
    let h = header(file, 1, COMMON_LEN + 16)?;
    let isz = u32_at(file, COMMON_LEN)?;
    let dsz = u32_at(file, COMMON_LEN + 8)?;
    let ioff = h.ucode_array_offset_bytes;
    Ok(Imu { iram: bytes(file, ioff, isz)?, dram: bytes(file, ioff.checked_add(isz).ok_or(Error::BadFirmware)?, dsz)? })
}

/// Everything PSP must load for GFX + SDMA on a GFX 11 F32 APU (Strix Halo),
/// in order. Empty optional images are left out, as PSP has nothing to take.
pub fn gfx11_apu<'a>(f: &Files<'a>) -> Result<LoadList<'a>, Error> {
    let mut l = LoadList::new();
    let s = sdma(f.sdma)?;
    l.push(Ucode::SdmaTh0, s.ctx)?;
    l.push(Ucode::SdmaTh1, s.ctl)?;
    l.push(Ucode::CpPfp, cp(f.pfp)?.image_with_jt(f.pfp)?)?;
    l.push(Ucode::CpMe, cp(f.me)?.image_with_jt(f.me)?)?;
    let mec = cp(f.mec)?;
    l.push(Ucode::CpMec1, mec.image)?;
    l.push(Ucode::CpMec1Jt, mec.jt)?;
    let m = mes(f.mes)?;
    l.push(Ucode::CpMes, m.code)?;
    l.push(Ucode::CpMesData, m.data)?;
    let m1 = mes(f.mes1)?;
    l.push(Ucode::CpMes1, m1.code)?;
    l.push(Ucode::CpMes1Data, m1.data)?;
    match f.imu {
        Some(file) => {
            let i = imu(file)?;
            l.push(Ucode::ImuI, i.iram)?;
            l.push(Ucode::ImuD, i.dram)?;
        }
        None => {
            for id in [Ucode::ImuI, Ucode::ImuD] {
                l.put(Part { id, fw_type: id.fw_type(), bytes: None, ifwi_size: IMU_IFWI_SIZE })?;
            }
        }
    }
    let r = rlc(f.rlc)?;
    for (id, b) in [
        (Ucode::RlcRestoreListCntl, r.restore_cntl),
        (Ucode::RlcRestoreListGpm, r.restore_gpm),
        (Ucode::RlcRestoreListSrm, r.restore_srm),
        (Ucode::RlcIram, r.iram),
        (Ucode::RlcDram, r.dram),
        (Ucode::RlcP, r.p),
        (Ucode::RlcV, r.v),
        (Ucode::RlcG, r.g),
    ] {
        if !b.is_empty() {
            l.push(id, b)?;
        }
    }
    l.sort();
    Ok(l)
}

impl<'a> Cp<'a> {
    /// PFP and ME go to PSP whole, jump table included.
    fn image_with_jt(&self, file: &'a [u8]) -> Result<&'a [u8], Error> {
        Common::parse(file)?.payload(file)
    }
}
