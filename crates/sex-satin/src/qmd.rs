// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The Queue Meta Data (QMD) v03_00 that launches one compute grid on GA10x
//! (`AMPERE_COMPUTE_B`, class 0xC7C0). 256 bytes the GPU reads from memory when
//! `SEND_PCAS_A` names it.
//!
//! Field positions are NVIDIA's `clc7c0qmd.h` (open-gpu-doc, MIT), committed in
//! `nvidia-classes/`; `tests/classes.rs` checks every entry of [`FIELDS`] against it.

pub const QMD_BYTES: usize = 256;
pub const QMD_WORDS: usize = QMD_BYTES / 4;

/// A field as `(name, high bit, low bit)` in the 2048-bit QMD.
pub type Field = (&'static str, u32, u32);

macro_rules! fields {
    ($($id:ident = $hi:literal : $lo:literal;)*) => {
        $(pub const $id: Field = (stringify!($id), $hi, $lo);)*
        /// Every named field, for the header check.
        pub const FIELDS: &[Field] = &[$($id),*];
    };
}

fields! {
    QMD_GROUP_ID = 133:128;
    SM_GLOBAL_CACHING_ENABLE = 134:134;
    INVALIDATE_TEXTURE_HEADER_CACHE = 186:186;
    INVALIDATE_TEXTURE_SAMPLER_CACHE = 187:187;
    INVALIDATE_TEXTURE_DATA_CACHE = 188:188;
    INVALIDATE_SHADER_DATA_CACHE = 189:189;
    INVALIDATE_INSTRUCTION_CACHE = 190:190;
    INVALIDATE_SHADER_CONSTANT_CACHE = 191:191;
    API_VISIBLE_CALL_LIMIT = 378:378;
    SAMPLER_INDEX = 382:382;
    CTA_RASTER_WIDTH = 415:384;
    CTA_RASTER_HEIGHT = 431:416;
    CTA_RASTER_DEPTH = 463:448;
    SHARED_MEMORY_SIZE = 561:544;
    MIN_SM_CONFIG_SHARED_MEM_SIZE = 567:562;
    MAX_SM_CONFIG_SHARED_MEM_SIZE = 574:569;
    QMD_VERSION = 579:576;
    QMD_MAJOR_VERSION = 583:580;
    CTA_THREAD_DIMENSION0 = 607:592;
    CTA_THREAD_DIMENSION1 = 623:608;
    CTA_THREAD_DIMENSION2 = 639:624;
    REGISTER_COUNT_V = 656:648;
    TARGET_SM_CONFIG_SHARED_MEM_SIZE = 662:657;
    SHADER_LOCAL_MEMORY_LOW_SIZE = 759:736;
    BARRIER_COUNT = 767:763;
    RELEASE0_ADDRESS_LOWER = 799:768;
    RELEASE0_ADDRESS_UPPER = 807:800;
    RELEASE0_MEMBAR_TYPE = 819:819;
    RELEASE0_ENABLE = 823:823;
    RELEASE0_STRUCTURE_SIZE = 831:830;
    RELEASE0_PAYLOAD_LOWER = 863:832;
    RELEASE0_PAYLOAD_UPPER = 895:864;
    PROGRAM_ADDRESS_LOWER = 1567:1536;
    PROGRAM_ADDRESS_UPPER = 1584:1568;
    SHADER_LOCAL_MEMORY_HIGH_SIZE = 1623:1600;
    SASS_VERSION = 1663:1656;
}

/// `CONSTANT_BUFFER_VALID(i)` and friends: indexed fields.
pub fn cb_valid(i: u32) -> Field {
    ("CONSTANT_BUFFER_VALID", 640 + i, 640 + i)
}
pub fn cb_addr_lower(i: u32) -> Field {
    ("CONSTANT_BUFFER_ADDR_LOWER", 1055 + i * 64, 1024 + i * 64)
}
pub fn cb_addr_upper(i: u32) -> Field {
    ("CONSTANT_BUFFER_ADDR_UPPER", 1072 + i * 64, 1056 + i * 64)
}
pub fn cb_size_shifted4(i: u32) -> Field {
    ("CONSTANT_BUFFER_SIZE_SHIFTED4", 1087 + i * 64, 1075 + i * 64)
}

pub const STRUCTURE_SIZE_ONE_WORD: u32 = 1;
pub const MEMBAR_FE_SYSMEMBAR: u32 = 1;
pub const API_VISIBLE_CALL_LIMIT_NO_CHECK: u32 = 1;
pub const SAMPLER_INDEX_VIA_HEADER_INDEX: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A value does not fit its field.
    Overflow(&'static str),
    Align(&'static str),
}

/// The QMD under construction.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Qmd(pub [u32; QMD_WORDS]);

impl Default for Qmd {
    fn default() -> Self {
        Qmd([0; QMD_WORDS])
    }
}

impl Qmd {
    pub fn set(&mut self, f: Field, v: u64) -> Result<(), Error> {
        let (name, hi, lo) = f;
        let width = hi - lo + 1;
        if width < 64 && v >> width != 0 {
            return Err(Error::Overflow(name));
        }
        for b in 0..width {
            let bit = lo + b;
            let w = &mut self.0[(bit / 32) as usize];
            let m = 1u32 << (bit % 32);
            if (v >> b) & 1 == 1 {
                *w |= m;
            } else {
                *w &= !m;
            }
        }
        Ok(())
    }

    pub fn get(&self, f: Field) -> u64 {
        let (_, hi, lo) = f;
        let mut v = 0u64;
        for b in 0..=(hi - lo) {
            let bit = lo + b;
            if self.0[(bit / 32) as usize] >> (bit % 32) & 1 == 1 {
                v |= 1 << b;
            }
        }
        v
    }

    pub fn bytes(&self) -> [u8; QMD_BYTES] {
        let mut out = [0u8; QMD_BYTES];
        for (i, w) in self.0.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
}

/// What one dispatch needs; GPU virtual addresses throughout.
#[derive(Clone, Copy, Debug)]
pub struct Launch {
    pub program: u64,
    pub regs: u32,
    pub local_size: [u32; 3],
    pub groups: [u32; 3],
    pub shared_bytes: u32,
    pub barriers: u32,
    /// Constant buffer 0: Satin's root table.
    pub root: u64,
    pub root_bytes: u32,
    /// When set: the GPU writes `payload` to `address` once the grid is done.
    pub release: Option<(u64, u32)>,
}

/// `gv100_sm_config_smem_size`: the SM's L1/shared split, in the QMD's encoding.
pub fn sm_config_smem(bytes: u32) -> u32 {
    let kb = if bytes > 64 * 1024 {
        100
    } else if bytes > 32 * 1024 {
        64
    } else if bytes > 16 * 1024 {
        32
    } else if bytes > 8 * 1024 {
        16
    } else {
        8
    };
    kb / 4 + 1
}

/// GA10x has 100 KiB of shared memory per SM, 99 KiB for one block.
pub const MAX_SHARED: u32 = 99 * 1024;

pub fn build(l: &Launch) -> Result<Qmd, Error> {
    if l.program % 256 != 0 {
        return Err(Error::Align("program"));
    }
    if l.root % 256 != 0 {
        return Err(Error::Align("root table"));
    }
    if l.shared_bytes > MAX_SHARED {
        return Err(Error::Overflow("SHARED_MEMORY_SIZE"));
    }
    let threads = l.local_size.iter().try_fold(1u64, |n, &d| n.checked_mul(u64::from(d)));
    if !matches!(threads, Some(1..=1024)) {
        return Err(Error::Overflow("CTA_THREAD_DIMENSION"));
    }
    let mut q = Qmd::default();
    q.set(QMD_GROUP_ID, 0x3f)?;
    q.set(SM_GLOBAL_CACHING_ENABLE, 1)?;
    q.set(INVALIDATE_TEXTURE_HEADER_CACHE, 1)?;
    q.set(INVALIDATE_TEXTURE_SAMPLER_CACHE, 1)?;
    q.set(INVALIDATE_TEXTURE_DATA_CACHE, 1)?;
    q.set(INVALIDATE_SHADER_DATA_CACHE, 1)?;
    q.set(INVALIDATE_INSTRUCTION_CACHE, 1)?;
    q.set(INVALIDATE_SHADER_CONSTANT_CACHE, 1)?;
    q.set(API_VISIBLE_CALL_LIMIT, API_VISIBLE_CALL_LIMIT_NO_CHECK as u64)?;
    q.set(SAMPLER_INDEX, SAMPLER_INDEX_VIA_HEADER_INDEX as u64)?;
    q.set(CTA_RASTER_WIDTH, l.groups[0] as u64)?;
    q.set(CTA_RASTER_HEIGHT, l.groups[1] as u64)?;
    q.set(CTA_RASTER_DEPTH, l.groups[2] as u64)?;
    let smem = (l.shared_bytes + 0xff) & !0xff;
    q.set(SHARED_MEMORY_SIZE, smem as u64)?;
    q.set(MIN_SM_CONFIG_SHARED_MEM_SIZE, sm_config_smem(8 * 1024) as u64)?;
    q.set(MAX_SM_CONFIG_SHARED_MEM_SIZE, sm_config_smem(MAX_SHARED + 1024) as u64)?;
    q.set(TARGET_SM_CONFIG_SHARED_MEM_SIZE, sm_config_smem(smem) as u64)?;
    q.set(QMD_VERSION, 0)?;
    q.set(QMD_MAJOR_VERSION, 3)?;
    q.set(CTA_THREAD_DIMENSION0, l.local_size[0] as u64)?;
    q.set(CTA_THREAD_DIMENSION1, l.local_size[1] as u64)?;
    q.set(CTA_THREAD_DIMENSION2, l.local_size[2] as u64)?;
    q.set(REGISTER_COUNT_V, l.regs as u64)?;
    q.set(BARRIER_COUNT, l.barriers as u64)?;
    q.set(cb_valid(0), 1)?;
    q.set(cb_addr_lower(0), l.root & 0xffff_ffff)?;
    q.set(cb_addr_upper(0), l.root >> 32)?;
    let root_size_shifted4 = u64::from(l.root_bytes.div_ceil(16));
    q.set(cb_size_shifted4(0), root_size_shifted4)?;
    // The CB address is 49 bits. Its fetch must also fit after rounding
    // the requested size to the descriptor's 16-byte granularity.
    if l.root > (1 << 49) - root_size_shifted4 * 16 {
        return Err(Error::Overflow("CONSTANT_BUFFER_RANGE"));
    }
    q.set(PROGRAM_ADDRESS_LOWER, l.program & 0xffff_ffff)?;
    q.set(PROGRAM_ADDRESS_UPPER, l.program >> 32)?;
    q.set(SASS_VERSION, 0x86)?;
    if let Some((addr, payload)) = l.release {
        if addr % 4 != 0 {
            return Err(Error::Align("release"));
        }
        q.set(RELEASE0_ADDRESS_LOWER, addr & 0xffff_ffff)?;
        q.set(RELEASE0_ADDRESS_UPPER, addr >> 32)?;
        q.set(RELEASE0_PAYLOAD_LOWER, payload as u64)?;
        q.set(RELEASE0_STRUCTURE_SIZE, STRUCTURE_SIZE_ONE_WORD as u64)?;
        q.set(RELEASE0_MEMBAR_TYPE, MEMBAR_FE_SYSMEMBAR as u64)?;
        q.set(RELEASE0_ENABLE, 1)?;
    }
    Ok(q)
}
