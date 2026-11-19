// SPDX-License-Identifier: GPL-3.0-only
//! HEVC / H.265 NAL unit and SPS/PPS parsing for HEIC images.

extern crate alloc;

use alloc::vec::Vec;
use crate::Error;

/// Unescapes emulation prevention bytes (`0x00 0x00 0x03` -> `0x00 0x00`).
pub fn unescape_rbsp(nal_data: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
    out.try_reserve_exact(nal_data.len()).map_err(|_| Error::OutOfMemory)?;
    let mut i = 0;
    while i < nal_data.len() {
        if i + 2 < nal_data.len() && nal_data[i] == 0 && nal_data[i + 1] == 0 && nal_data[i + 2] == 3 {
            out.push(0);
            out.push(0);
            i += 3; // Skip emulation prevention 0x03
        } else {
            out.push(nal_data[i]);
            i += 1;
        }
    }
    Ok(())
}

/// Bit reader for Exponential-Golomb codes and SPS/PPS fields.
pub struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    #[inline]
    pub fn read_bit(&mut self) -> Result<u8, Error> {
        let byte_idx = self.bit_pos >> 3;
        let bit_idx = 7 - (self.bit_pos & 7);
        if byte_idx >= self.data.len() {
            return Err(Error::CorruptData);
        }
        self.bit_pos += 1;
        Ok((self.data[byte_idx] >> bit_idx) & 1)
    }

    #[inline]
    pub fn read_bits(&mut self, n: usize) -> Result<u32, Error> {
        let mut val = 0u32;
        for _ in 0..n {
            val = (val << 1) | (self.read_bit()? as u32);
        }
        Ok(val)
    }

    /// Reads an unsigned Exponential-Golomb coded integer (ue(v)).
    pub fn read_ue(&mut self) -> Result<u32, Error> {
        let mut leading_zeros = 0;
        while self.read_bit()? == 0 {
            leading_zeros += 1;
            if leading_zeros > 31 {
                return Err(Error::CorruptData);
            }
        }
        if leading_zeros == 0 {
            return Ok(0);
        }
        let suffix = self.read_bits(leading_zeros)?;
        Ok((1 << leading_zeros) - 1 + suffix)
    }

    /// Reads a signed Exponential-Golomb coded integer (se(v)).
    pub fn read_se(&mut self) -> Result<i32, Error> {
        let code = self.read_ue()?;
        // `code` can be u32::MAX-ish, so halve it in u64 before narrowing.
        let val = (((code as u64) + 1) >> 1) as u32 as i32;
        if (code & 1) == 0 {
            Ok(-val)
        } else {
            Ok(val)
        }
    }
}

/// Sequence Parameter Set (SPS) parameters.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpsInfo {
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    pub chroma_format_idc: u8,
}

/// Parses SPS NAL unit payload.
pub fn parse_sps(rbsp: &[u8]) -> Result<SpsInfo, Error> {
    if rbsp.len() < 16 {
        return Err(Error::CorruptData);
    }
    let mut r = BitReader::new(rbsp);
    // Skip NAL unit header (2 bytes)
    r.read_bits(16)?;

    let _vps_id = r.read_bits(4)?;
    let max_sub_layers_minus1 = r.read_bits(3)? as usize;
    let _temporal_id_nesting_flag = r.read_bit()?;

    // profile_tier_level
    r.read_bits(2)?; // general_profile_space
    r.read_bits(1)?; // general_tier_flag
    r.read_bits(5)?; // general_profile_idc
    r.read_bits(32)?; // general_profile_compatibility_flags
    r.read_bits(48)?; // constraint flags
    r.read_bits(8)?; // general_level_idc

    let mut sub_layer_profile_present_flag = [false; 8];
    let mut sub_layer_level_present_flag = [false; 8];
    for i in 0..max_sub_layers_minus1 {
        sub_layer_profile_present_flag[i] = r.read_bit()? != 0;
        sub_layer_level_present_flag[i] = r.read_bit()? != 0;
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            r.read_bits(2)?;
        }
    }
    for i in 0..max_sub_layers_minus1 {
        if sub_layer_profile_present_flag[i] {
            r.read_bits(88)?;
        }
        if sub_layer_level_present_flag[i] {
            r.read_bits(8)?;
        }
    }

    let _sps_seq_parameter_set_id = r.read_ue()?;
    let chroma_format_idc = r.read_ue()? as u8;
    if chroma_format_idc == 3 {
        r.read_bit()?; // separate_colour_plane_flag
    }

    let pic_width = r.read_ue()?;
    let pic_height = r.read_ue()?;

    let conformance_window = r.read_bit()? != 0;
    let (crop_left, crop_right, crop_top, crop_bottom) = if conformance_window {
        let cl = r.read_ue()?;
        let cr = r.read_ue()?;
        let ct = r.read_ue()?;
        let cb = r.read_ue()?;
        (cl, cr, ct, cb)
    } else {
        (0, 0, 0, 0)
    };

    let bit_depth_luma_minus8 = r.read_ue()?;
    let _bit_depth_chroma_minus8 = r.read_ue()?;
    // HEVC bit depths run 8..=16, so bit_depth_minus8 is at most 8. Anything
    // beyond that is a hostile or broken stream, not a picture.
    if bit_depth_luma_minus8 > 8 {
        return Err(Error::CorruptData);
    }

    let (sub_width_c, sub_height_c) = match chroma_format_idc {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };

    // Conformance-window crops in u64: the ue(v) codes can be large enough to
    // overflow u32 when added and multiplied.
    let crop_unit_x = sub_width_c as u64;
    let crop_unit_y = sub_height_c as u64;
    let crop_w = (crop_left as u64 + crop_right as u64).saturating_mul(crop_unit_x);
    let crop_h = (crop_top as u64 + crop_bottom as u64).saturating_mul(crop_unit_y);
    if crop_w > pic_width as u64 || crop_h > pic_height as u64 {
        return Err(Error::CorruptData);
    }

    let width = pic_width - crop_w as u32;
    let height = pic_height - crop_h as u32;

    Ok(SpsInfo {
        width,
        height,
        bit_depth: (bit_depth_luma_minus8 + 8) as u8,
        chroma_format_idc,
    })
}

/// Parses the `hvcC` box payload to extract VPS, SPS, and PPS NALUs.
pub fn parse_hvcc(hvcc_payload: &[u8]) -> Result<Option<SpsInfo>, Error> {
    if hvcc_payload.len() < 23 {
        return Err(Error::CorruptData);
    }
    let num_of_arrays = hvcc_payload[22] as usize;
    let mut offset = 23;
    let mut sps_info = None;

    for _ in 0..num_of_arrays {
        if offset + 3 > hvcc_payload.len() {
            break;
        }
        let nal_type = hvcc_payload[offset] & 0x3f;
        let num_nalus = u16::from_be_bytes([hvcc_payload[offset + 1], hvcc_payload[offset + 2]]) as usize;
        offset += 3;

        for _ in 0..num_nalus {
            if offset + 2 > hvcc_payload.len() {
                break;
            }
            let nal_len = u16::from_be_bytes([hvcc_payload[offset], hvcc_payload[offset + 1]]) as usize;
            offset += 2;
            if offset + nal_len > hvcc_payload.len() {
                break;
            }
            let nal_bytes = &hvcc_payload[offset..offset + nal_len];
            offset += nal_len;

            if nal_type == 33 {
                // SPS NALU
                let mut unescaped = Vec::new();
                if unescape_rbsp(nal_bytes, &mut unescaped).is_ok() {
                    if let Ok(info) = parse_sps(&unescaped) {
                        sps_info = Some(info);
                    }
                }
            }
        }
    }

    Ok(sps_info)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate alloc;
    use alloc::vec::Vec;

    /// Packs MSB-first bits into bytes, for building SPS test streams.
    struct Bits {
        bytes: Vec<u8>,
        nbits: usize,
    }

    impl Bits {
        fn new() -> Self {
            Bits { bytes: Vec::new(), nbits: 0 }
        }
        fn bit(&mut self, b: u8) {
            let byte = self.nbits / 8;
            if byte == self.bytes.len() {
                self.bytes.push(0);
            }
            self.bytes[byte] = (self.bytes[byte] << 1) | (b & 1);
            self.nbits += 1;
        }
        fn bits(&mut self, v: u32, n: usize) {
            let mut i = n;
            while i > 0 {
                i -= 1;
                let b = if i < 32 { (v >> i) & 1 } else { 0 };
                self.bit(b as u8);
            }
        }
        /// ue(v): k leading zeros, a one, then k bits of (v + 1) - 2^k.
        fn ue(&mut self, v: u32) {
            let mut k = 0u32;
            while (1u64 << (k + 1)) <= v as u64 + 1 {
                k += 1;
            }
            for _ in 0..k {
                self.bit(0);
            }
            self.bit(1);
            let rest = v as u64 + 1 - (1u64 << k);
            let mut i = k;
            while i > 0 {
                i -= 1;
                self.bit(((rest >> i) & 1) as u8);
            }
        }
        fn into_bytes(mut self) -> Vec<u8> {
            // The reader takes bits MSB-first within every byte; left-align
            // the final partial byte to match.
            let rem = self.nbits % 8;
            if rem != 0 {
                let last = self.bytes.len() - 1;
                self.bytes[last] <<= 8 - rem;
            }
            self.bytes
        }
    }

    /// Builds a minimal SPS with the given bit-depth-minus-8 and crops.
    fn sps(bit_depth_minus8: u32, crop: Option<(u32, u32, u32, u32)>) -> Vec<u8> {
        let mut s = Bits::new();
        s.bits(0, 16); // NAL unit header (2 bytes)
        s.bits(0, 4); // vps_id
        s.bits(0, 3); // max_sub_layers_minus1 = 0
        s.bit(0); // temporal_id_nesting_flag
        s.bits(0, 2 + 1 + 5); // profile_space, tier, profile_idc
        s.bits(0, 32); // profile compatibility flags
        s.bits(0, 48); // constraint flags
        s.bits(0, 8); // level_idc
        s.ue(0); // sps_seq_parameter_set_id
        s.ue(1); // chroma_format_idc = 1 (4:2:0)
        s.ue(31); // pic_width = 32
        s.ue(23); // pic_height = 24
        if let Some((l, r, t, b)) = crop {
            s.bit(1); // conformance_window_flag
            s.ue(l);
            s.ue(r);
            s.ue(t);
            s.ue(b);
        } else {
            s.bit(0);
        }
        s.ue(bit_depth_minus8);
        s.ue(0); // bit_depth_chroma_minus8
        s.into_bytes()
    }

    #[test]
    fn parse_sps_reads_a_valid_stream() {
        let rbsp = sps(0, None);
        // Walk the stream by hand to prove the builder and the reader agree.
        let mut r = BitReader::new(&rbsp);
        assert_eq!(r.read_bits(16).unwrap(), 0x0000);
        assert_eq!(r.read_bits(4).unwrap(), 0);
        assert_eq!(r.read_bits(3).unwrap(), 0);
        assert_eq!(r.read_bit().unwrap(), 0);
        assert_eq!(r.read_bits(96).unwrap(), 0);
        assert_eq!(r.read_ue().unwrap(), 0);
        assert_eq!(r.read_ue().unwrap(), 1);
        assert_eq!(r.read_ue().unwrap(), 31);
        assert_eq!(r.read_ue().unwrap(), 23);
        assert_eq!(r.read_bit().unwrap(), 0);
        assert_eq!(r.read_ue().unwrap(), 0);
        assert_eq!(r.read_ue().unwrap(), 0);
        let info = parse_sps(&rbsp).unwrap();
        assert_eq!(info.width, 31);
        assert_eq!(info.height, 23);
        assert_eq!(info.bit_depth, 8);
        assert_eq!(info.chroma_format_idc, 1);
    }

    #[test]
    fn parse_sps_refuses_bit_depth_beyond_16() {
        // 248 + 8 used to overflow u8 and panic in debug builds.
        let rbsp = sps(248, None);
        assert_eq!(parse_sps(&rbsp), Err(Error::CorruptData));
    }

    #[test]
    fn parse_sps_refuses_oversized_conformance_crop() {
        // crop_left + crop_right multiplied past u32 in the old code.
        let rbsp = sps(0, Some((0xFFFF_FFFE, 0, 0, 0)));
        assert_eq!(parse_sps(&rbsp), Err(Error::CorruptData));
    }

    #[test]
    fn parse_sps_never_panics_on_garbage() {
        let mut prng = 0x1234_5678_u64;
        for len in 0..64usize {
            for _ in 0..16 {
                let bytes: Vec<u8> = (0..len).map(|_| {
                    prng ^= prng << 13;
                    prng ^= prng >> 7;
                    prng ^= prng << 17;
                    prng as u8
                }).collect();
                let _ = parse_sps(&bytes);
            }
        }
    }
}
