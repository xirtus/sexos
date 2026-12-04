// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Identity colour tables for the C67E window ILUT and the C67D head OLUT.
//!
//! The R535 display packets replayed from the Linux capture carry
//! `SET_ILUT_CONTROL/SET_CONTEXT_DMA_ILUT/SET_OFFSET_ILUT` (C67E `0x440..`)
//! and `HEAD_SET_OLUT_CONTROL/…/HEAD_SET_OFFSET_OLUT` (C67D `0x2280..`).
//! Both point through the whole-FB context at a table **in VRAM**. Nouveau
//! writes those tables through a CPU mapping (`nv50_lut_load`), so they never
//! appear in a push-buffer or RPC capture. Replaying the methods without the
//! tables makes the display look every pixel up in whatever bytes are at the
//! captured addresses: a constant table gives one solid colour and a CRC that
//! does not change with the image.
//!
//! Layout (Nouveau v6.13 `wndwc57e_ilut_load`, `headc57d_olut_load`,
//! `nv50_lut_load` with no user LUT): a 32-byte zero header, 1024 entries of
//! eight bytes (`u16` red, green, blue, then two untouched bytes), then one
//! copy of the last entry. That is the `SIZE = 4 + 1024 + 1 = 1029` in the
//! captured control words `0x0004_0508` (ILUT) and `0x0004_0509` (OLUT).
//! Identity input `i` is `i << 6`. The OLUT stores it as U0.16; the ILUT
//! stores it as an FP16 float (`fixedU0_16_FP16`).
//!
//! This module only produces bytes. The owner must reserve two extents in
//! host-owned VRAM, write and read back every page, and only then publish
//! packets whose `SET_OFFSET_*` words are `offset_word(extent.addr)`.
use crate::Error;

pub const HEADER_BYTES: usize = 0x20;
pub const ENTRY_BYTES: usize = 8;
pub const ENTRIES: usize = 1024;
/// Header, 1024 entries and the replicated last entry.
pub const TABLE_BYTES: usize = HEADER_BYTES + (ENTRIES + 1) * ENTRY_BYTES;
pub const PAGE_BYTES: usize = 4096;
/// VRAM to reserve for one table, page aligned.
pub const RESERVE_BYTES: usize = 3 * PAGE_BYTES;
/// `SET_ILUT_CONTROL`: SIZE 1029, MODE DIRECT10, INTERPOLATE disabled.
pub const ILUT_CONTROL: u32 = 0x0004_0508;
/// `HEAD_SET_OLUT_CONTROL`: SIZE 1029, MODE DIRECT10, INTERPOLATE enabled.
pub const OLUT_CONTROL: u32 = 0x0004_0509;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// C67E window input table: FP16 entries.
    WindowInput,
    /// C67D head output table: U0.16 entries.
    HeadOutput,
}

/// Nouveau `fixedU0_16_FP16`: U0.16 fixed point to an IEEE half float.
pub const fn fixed_u0_16_to_fp16(mut fixed: u16) -> u16 {
    if fixed == 0 { return 0; }
    let mut exp: i32 = -1;
    while exp != 0 && fixed & 0x8000 == 0 {
        fixed <<= 1;
        exp -= 1;
    }
    let man = (((fixed as u32) << 1) & 0xffc0) >> 6;
    (((exp + 15) as u32) << 10 | man) as u16
}

/// One colour component of identity entry `index` (`0..=1024`).
pub const fn identity_component(kind: Kind, index: usize) -> u16 {
    let i = if index >= ENTRIES { ENTRIES - 1 } else { index };
    let fixed = (i << 6) as u16;
    match kind {
        Kind::WindowInput => fixed_u0_16_to_fp16(fixed),
        Kind::HeadOutput => fixed,
    }
}

/// Fill one 4 KiB page of the reserved extent. `page` is `0..3`; bytes past
/// `TABLE_BYTES` are zero so the whole reservation has known contents.
pub fn fill_page(kind: Kind, page: usize, out: &mut [u8; PAGE_BYTES]) -> Result<(), Error> {
    if page * PAGE_BYTES >= RESERVE_BYTES {
        return Err(Error::Gsp("display LUT page outside its reservation"));
    }
    out.fill(0);
    let start = page * PAGE_BYTES;
    for (at, byte) in out.iter_mut().enumerate() {
        let offset = start + at;
        if offset < HEADER_BYTES || offset >= TABLE_BYTES { continue; }
        let within = (offset - HEADER_BYTES) % ENTRY_BYTES;
        if within >= 6 { continue; }
        let value = identity_component(kind, (offset - HEADER_BYTES) / ENTRY_BYTES);
        *byte = value.to_le_bytes()[within & 1];
    }
    Ok(())
}

/// `SET_OFFSET_ILUT` / `HEAD_SET_OFFSET_OLUT` data word for a table at an
/// absolute VRAM address inside the zero-based whole-FB context.
pub fn offset_word(addr: u64) -> Result<u32, Error> {
    if addr % PAGE_BYTES as u64 != 0 || addr >> 8 > u64::from(u32::MAX) {
        return Err(Error::Gsp("display LUT address not page aligned or too high"));
    }
    Ok((addr >> 8) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Literal transcription of Nouveau v6.13 `fixedU0_16_FP16`.
    fn nouveau_fp16(mut fixed: u16) -> u16 {
        let (mut exp, mut man) = (0i32, 0i32);
        if fixed != 0 {
            loop {
                exp -= 1;
                if !(exp != 0 && fixed & 0x8000 == 0) { break; }
                fixed <<= 1;
            }
            man = (((fixed as i32) << 1) & 0xffc0) >> 6;
            exp += 15;
        }
        ((exp << 10) | man) as u16
    }

    fn table(kind: Kind) -> [u8; RESERVE_BYTES] {
        let mut all = [0u8; RESERVE_BYTES];
        for page in 0..3 {
            let mut one = [0u8; PAGE_BYTES];
            fill_page(kind, page, &mut one).unwrap();
            all[page * PAGE_BYTES..][..PAGE_BYTES].copy_from_slice(&one);
        }
        all
    }

    fn component(t: &[u8], entry: usize, c: usize) -> u16 {
        let at = HEADER_BYTES + entry * ENTRY_BYTES + c * 2;
        u16::from_le_bytes([t[at], t[at + 1]])
    }

    #[test]
    fn fp16_matches_nouveau_for_every_identity_input() {
        for i in 0..ENTRIES {
            let fixed = (i << 6) as u16;
            assert_eq!(fixed_u0_16_to_fp16(fixed), nouveau_fp16(fixed), "input {i}");
        }
        assert_eq!(fixed_u0_16_to_fp16(0x8000), 0x3800); // 0.5
        assert_eq!(fixed_u0_16_to_fp16(0x4000), 0x3400); // 0.25
        assert_eq!(fixed_u0_16_to_fp16(0xffc0), 0x3bfe); // just under 1.0
    }

    #[test]
    fn size_matches_the_captured_control_words() {
        assert_eq!(TABLE_BYTES, 1029 * 8);
        assert_eq!((ILUT_CONTROL >> 8) & 0x7ff, 1029);
        assert_eq!((OLUT_CONTROL >> 8) & 0x7ff, 1029);
        assert!(fill_page(Kind::HeadOutput, 3, &mut [0; PAGE_BYTES]).is_err());
    }

    #[test]
    fn output_table_is_a_u0_16_ramp_with_replicated_last_entry() {
        let t = table(Kind::HeadOutput);
        assert!(t[..HEADER_BYTES].iter().all(|b| *b == 0));
        for i in 0..ENTRIES {
            for c in 0..3 { assert_eq!(component(&t, i, c), (i << 6) as u16); }
            assert_eq!(component(&t, i, 3), 0);
        }
        for c in 0..3 { assert_eq!(component(&t, ENTRIES, c), 0xffc0); }
        assert!(t[TABLE_BYTES..].iter().all(|b| *b == 0));
    }

    #[test]
    fn input_table_is_an_fp16_ramp_with_replicated_last_entry() {
        let t = table(Kind::WindowInput);
        assert!(t[..HEADER_BYTES].iter().all(|b| *b == 0));
        assert_eq!(component(&t, 0, 0), 0);
        assert_eq!(component(&t, 512, 1), 0x3800);
        for i in 0..ENTRIES {
            for c in 0..3 { assert_eq!(component(&t, i, c), nouveau_fp16((i << 6) as u16)); }
        }
        for c in 0..3 { assert_eq!(component(&t, ENTRIES, c), 0x3bfe); }
        assert!(t[TABLE_BYTES..].iter().all(|b| *b == 0));
    }

    #[test]
    fn offset_word_is_the_address_in_256_byte_units() {
        assert_eq!(offset_word(0x208_e000).unwrap(), 0x0002_08e0);
        assert_eq!(offset_word(0x209_a000).unwrap(), 0x0002_09a0);
        assert!(offset_word(0x209_a100).is_err());
    }
}
