// SPDX-License-Identifier: GPL-3.0-only
//! X9 (`SXP9` / `SXUI`) Remote Display Protocol for Tether and SexOS.
//!
//! `#![no_std]` + `alloc` zero-panic remote display transport providing:
//! - Tile-based damage-rect detection (`16x16` or `32x32` dirty tiles)
//! - RLE + delta-XOR RGBA8888 tile codec (`encode_damage_frame` / `decode_damage_frame`)
//! - `SXP9` frame wrapping and `SXUI` presentation-only overlay compatibility
//! - Adaptive quality/bandwidth governor (`BandwidthGovernor`)
//! - Pointer and keyboard input event wire framing (`RemoteInputEvent`)

extern crate alloc;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[cfg(not(test))]
use crate::x9_proto::{
    decode_frame as sxp_decode_frame, encode_frame as sxp_encode_frame, fnv1a64, FrameFlags,
    FrameHeader, X9Error, FRAME_HEADER_LEN,
};

#[cfg(test)]
#[allow(dead_code)]
#[path = "x9_proto.rs"]
mod x9_proto;

#[cfg(test)]
use x9_proto::{
    decode_frame as sxp_decode_frame, encode_frame as sxp_encode_frame, fnv1a64, FrameFlags,
    FrameHeader, X9Error, FRAME_HEADER_LEN,
};

/// Wire magic for remote display damage frames (`"SXRD"`).
pub const DISPLAY_MAGIC: [u8; 4] = *b"SXRD";
/// Wire version for remote display damage frames.
pub const DISPLAY_VERSION: u16 = 1;
/// Exact byte length of [`DamageFrameHeader`].
pub const DAMAGE_HEADER_LEN: usize = 20;
/// Exact byte length of each tile record header (`tx: u16, ty: u16, payload_len: u32`).
pub const TILE_RECORD_HEADER_LEN: usize = 8;

/// Frame flag: keyframe (pixels decoded directly rather than XOR-applied to prior frame).
pub const DISPLAY_FLAG_KEYFRAME: u8 = 1 << 0;
/// Frame flag: payload tiles are delta-XORed against previous frame.
pub const DISPLAY_FLAG_DELTA_XOR: u8 = 1 << 1;
/// Frame flag: frame accompanies an `SXUI` presentation overlay.
pub const DISPLAY_FLAG_SXUI_OVERLAY: u8 = 1 << 2;
/// Allowed mask for display frame flags.
pub const DISPLAY_ALLOWED_FLAGS: u8 =
    DISPLAY_FLAG_KEYFRAME | DISPLAY_FLAG_DELTA_XOR | DISPLAY_FLAG_SXUI_OVERLAY;

/// Wire magic for remote pointer/keyboard input events (`"SXIN"`).
pub const INPUT_MAGIC: [u8; 4] = *b"SXIN";
/// Wire version for remote input events.
pub const INPUT_VERSION: u8 = 1;
/// Exact fixed header length of an encoded [`RemoteInputEvent`].
pub const INPUT_EVENT_HEADER_LEN: usize = 24;
/// Maximum UTF-8 bytes carried in a single `TextUtf8` input event.
pub const MAX_INPUT_TEXT_BYTES: usize = 256;

/// Maximum permitted framebuffer dimension (width or height).
pub const MAX_DISPLAY_DIM: u16 = 8192;

/// Errors returned by the zero-panic remote display codec and input framer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayError {
    Truncated,
    BufferTooSmall,
    InvalidMagic,
    UnsupportedVersion(u16),
    InvalidFlags(u8),
    InvalidTileSize(u8),
    InvalidDimensions,
    BufferLengthMismatch,
    TileOutOfBounds,
    CorruptRleStream,
    InvalidInputKind(u8),
    InvalidUtf8,
    ChecksumMismatch,
    LengthOverflow,
    X9(X9Error),
}

impl From<X9Error> for DisplayError {
    fn from(e: X9Error) -> Self {
        Self::X9(e)
    }
}

/// Supported dirty-tile grid dimensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TileSize {
    Tile16 = 16,
    Tile32 = 32,
}

impl TileSize {
    #[inline]
    pub const fn pixels(self) -> usize {
        self as usize
    }

    #[inline]
    pub const fn from_u8(raw: u8) -> Result<Self, DisplayError> {
        match raw {
            16 => Ok(Self::Tile16),
            32 => Ok(Self::Tile32),
            other => Err(DisplayError::InvalidTileSize(other)),
        }
    }
}

/// Axis-aligned damage rectangle in framebuffer pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageRect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

/// Coordinates and pixel bounds of one dirty tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyTile {
    pub tx: u16,
    pub ty: u16,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

/// Tile-based damage-rect detector tracking a reference RGBA8888 framebuffer.
#[derive(Clone, Debug)]
pub struct TileDamageDetector {
    width: u16,
    height: u16,
    tile_size: TileSize,
    prev_rgba: Option<Vec<u8>>,
}

impl TileDamageDetector {
    pub fn new(width: u16, height: u16, tile_size: TileSize) -> Result<Self, DisplayError> {
        validate_dimensions(width, height)?;
        Ok(Self {
            width,
            height,
            tile_size,
            prev_rgba: None,
        })
    }

    #[inline]
    pub const fn width(&self) -> u16 {
        self.width
    }

    #[inline]
    pub const fn height(&self) -> u16 {
        self.height
    }

    #[inline]
    pub const fn tile_size(&self) -> TileSize {
        self.tile_size
    }

    pub fn set_tile_size(&mut self, tile_size: TileSize) {
        self.tile_size = tile_size;
    }

    /// Resets the reference frame so the next frame is treated as a full keyframe.
    pub fn reset(&mut self) {
        self.prev_rgba = None;
    }

    /// Detects all dirty tiles between `self.prev_rgba` and `curr_rgba`.
    /// When no reference frame exists yet, all tiles are marked dirty.
    pub fn detect_dirty_tiles(&self, curr_rgba: &[u8]) -> Result<Vec<DirtyTile>, DisplayError> {
        detect_dirty_tiles(
            self.prev_rgba.as_deref(),
            curr_rgba,
            self.width,
            self.height,
            self.tile_size,
        )
    }

    /// Encodes `curr_rgba` against the stored reference frame and updates the
    /// reference frame to match the encoded pixels.
    pub fn encode_next_frame(
        &mut self,
        curr_rgba: &[u8],
        frame_seq: u32,
        quality_level: u8,
    ) -> Result<Vec<u8>, DisplayError> {
        let encoded = encode_damage_frame(
            self.prev_rgba.as_deref(),
            curr_rgba,
            self.width,
            self.height,
            self.tile_size,
            frame_seq,
            quality_level,
        )?;
        let expected_len = framebuffer_byte_len(self.width, self.height)?;
        if self.prev_rgba.is_none() {
            self.prev_rgba = Some(vec![0u8; expected_len]);
        }
        if let Some(ref mut prev) = self.prev_rgba {
            // Keep reference in sync with exact decoded pixels (important when lossy).
            let _ = decode_damage_frame(&encoded, prev, self.width, self.height)?;
        }
        Ok(encoded)
    }
}

/// Validates framebuffer dimensions and returns the RGBA8888 byte length.
#[inline]
pub fn framebuffer_byte_len(width: u16, height: u16) -> Result<usize, DisplayError> {
    validate_dimensions(width, height)?;
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or(DisplayError::LengthOverflow)
}

#[inline]
fn validate_dimensions(width: u16, height: u16) -> Result<(), DisplayError> {
    if width == 0 || height == 0 || width > MAX_DISPLAY_DIM || height > MAX_DISPLAY_DIM {
        return Err(DisplayError::InvalidDimensions);
    }
    Ok(())
}

/// Detects dirty tiles of size `tile_size` between `prev_rgba` (optional) and `curr_rgba`.
pub fn detect_dirty_tiles(
    prev_rgba: Option<&[u8]>,
    curr_rgba: &[u8],
    width: u16,
    height: u16,
    tile_size: TileSize,
) -> Result<Vec<DirtyTile>, DisplayError> {
    let expected = framebuffer_byte_len(width, height)?;
    if curr_rgba.len() != expected {
        return Err(DisplayError::BufferLengthMismatch);
    }
    if let Some(prev) = prev_rgba {
        if prev.len() != expected {
            return Err(DisplayError::BufferLengthMismatch);
        }
    }

    let ts = tile_size.pixels();
    let w = width as usize;
    let h = height as usize;
    let tiles_x = (w + ts - 1) / ts;
    let tiles_y = (h + ts - 1) / ts;
    let mut dirty = Vec::new();

    for ty in 0..tiles_y {
        let y0 = ty * ts;
        let th = (h - y0).min(ts);
        for tx in 0..tiles_x {
            let x0 = tx * ts;
            let tw = (w - x0).min(ts);
            let is_dirty = match prev_rgba {
                None => true,
                Some(prev) => tile_differs(prev, curr_rgba, w, x0, y0, tw, th),
            };
            if is_dirty {
                dirty.push(DirtyTile {
                    tx: tx as u16,
                    ty: ty as u16,
                    x: x0 as u16,
                    y: y0 as u16,
                    width: tw as u16,
                    height: th as u16,
                });
            }
        }
    }
    Ok(dirty)
}

fn tile_differs(
    prev: &[u8],
    curr: &[u8],
    stride_px: usize,
    x0: usize,
    y0: usize,
    tw: usize,
    th: usize,
) -> bool {
    let row_bytes = tw * 4;
    for row in 0..th {
        let off = ((y0 + row) * stride_px + x0) * 4;
        if prev[off..off + row_bytes] != curr[off..off + row_bytes] {
            return true;
        }
    }
    false
}

/// Computes the bounding [`DamageRect`] enclosing all `tiles`, if non-empty.
pub fn bounding_damage_rect(tiles: &[DirtyTile]) -> Option<DamageRect> {
    let first = tiles.first()?;
    let mut min_x = first.x;
    let mut min_y = first.y;
    let mut max_x = first.x.saturating_add(first.width);
    let mut max_y = first.y.saturating_add(first.height);

    for t in &tiles[1..] {
        if t.x < min_x {
            min_x = t.x;
        }
        if t.y < min_y {
            min_y = t.y;
        }
        let rx = t.x.saturating_add(t.width);
        let ry = t.y.saturating_add(t.height);
        if rx > max_x {
            max_x = rx;
        }
        if ry > max_y {
            max_y = ry;
        }
    }

    Some(DamageRect {
        x: min_x,
        y: min_y,
        width: max_x.saturating_sub(min_x),
        height: max_y.saturating_sub(min_y),
    })
}

/// Quantization bitmask applied to RGB channels when `quality_level < 100`.
/// At `quality_level >= 90` encoding is strictly lossless (`0xFF`).
#[inline]
fn quality_channel_mask(quality_level: u8) -> u8 {
    match quality_level {
        90..=100 => 0xFF,
        70..=89 => 0xFE,
        45..=69 => 0xFC,
        20..=44 => 0xF8,
        _ => 0xF0,
    }
}

#[inline]
fn quantize_rgba(px: [u8; 4], mask: u8) -> [u8; 4] {
    if mask == 0xFF {
        px
    } else {
        [px[0] & mask, px[1] & mask, px[2] & mask, px[3]]
    }
}

/// RLE-encodes a slice of RGBA pixels (`pixels.len()` must be a multiple of 4).
///
/// Packet format:
/// - `ctrl >= 0x80`: repeat run of `(ctrl & 0x7F) + 1` (1..=128) identical 4-byte pixels
/// - `ctrl <  0x80`: literal run of `(ctrl & 0x7F) + 1` (1..=128) distinct 4-byte pixels
pub fn rle_encode_rgba(pixels: &[u8], out: &mut Vec<u8>) -> Result<(), DisplayError> {
    if pixels.len() % 4 != 0 {
        return Err(DisplayError::BufferLengthMismatch);
    }
    let count = pixels.len() / 4;
    let mut i = 0usize;
    while i < count {
        let cur = &pixels[i * 4..(i + 1) * 4];
        let mut run = 1usize;
        while i + run < count && run < 128 && &pixels[(i + run) * 4..(i + run + 1) * 4] == cur {
            run += 1;
        }
        if run >= 2 {
            out.push(0x80 | ((run - 1) as u8));
            out.extend_from_slice(cur);
            i += run;
        } else {
            let start = i;
            i += 1;
            while i < count && (i - start) < 128 {
                if i + 1 < count
                    && pixels[i * 4..(i + 1) * 4] == pixels[(i + 1) * 4..(i + 2) * 4]
                {
                    break;
                }
                i += 1;
            }
            let lit_len = i - start;
            out.push((lit_len - 1) as u8);
            out.extend_from_slice(&pixels[start * 4..i * 4]);
        }
    }
    Ok(())
}

/// RLE-decodes exactly `expected_pixels` RGBA pixels into `out` (`expected_pixels * 4` bytes).
pub fn rle_decode_rgba(
    encoded: &[u8],
    expected_pixels: usize,
    out: &mut Vec<u8>,
) -> Result<(), DisplayError> {
    out.clear();
    let expected_bytes = expected_pixels
        .checked_mul(4)
        .ok_or(DisplayError::LengthOverflow)?;
    out.reserve(expected_bytes);

    let mut cursor = 0usize;
    let mut produced = 0usize;
    while cursor < encoded.len() {
        let ctrl = encoded[cursor];
        cursor += 1;
        let run = ((ctrl & 0x7F) as usize) + 1;
        if produced
            .checked_add(run)
            .is_none_or(|n| n > expected_pixels)
        {
            return Err(DisplayError::CorruptRleStream);
        }
        if (ctrl & 0x80) != 0 {
            if encoded.len().saturating_sub(cursor) < 4 {
                return Err(DisplayError::Truncated);
            }
            let px = &encoded[cursor..cursor + 4];
            cursor += 4;
            for _ in 0..run {
                out.extend_from_slice(px);
            }
        } else {
            let bytes = run * 4;
            if encoded.len().saturating_sub(cursor) < bytes {
                return Err(DisplayError::Truncated);
            }
            out.extend_from_slice(&encoded[cursor..cursor + bytes]);
            cursor += bytes;
        }
        produced += run;
    }

    if produced != expected_pixels {
        return Err(DisplayError::CorruptRleStream);
    }
    Ok(())
}

/// 20-byte header for an encoded remote display damage frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageFrameHeader {
    pub magic: [u8; 4],
    pub version: u16,
    pub flags: u8,
    pub tile_size: TileSize,
    pub frame_width: u16,
    pub frame_height: u16,
    pub frame_seq: u32,
    pub tile_count: u16,
    pub quality_level: u8,
    pub reserved: u8,
}

impl DamageFrameHeader {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, DisplayError> {
        if out.len() < DAMAGE_HEADER_LEN {
            return Err(DisplayError::BufferTooSmall);
        }
        if self.magic != DISPLAY_MAGIC {
            return Err(DisplayError::InvalidMagic);
        }
        if self.version != DISPLAY_VERSION {
            return Err(DisplayError::UnsupportedVersion(self.version));
        }
        if (self.flags & !DISPLAY_ALLOWED_FLAGS) != 0 {
            return Err(DisplayError::InvalidFlags(self.flags));
        }
        validate_dimensions(self.frame_width, self.frame_height)?;

        out[0..4].copy_from_slice(&self.magic);
        out[4..6].copy_from_slice(&self.version.to_le_bytes());
        out[6] = self.flags;
        out[7] = self.tile_size as u8;
        out[8..10].copy_from_slice(&self.frame_width.to_le_bytes());
        out[10..12].copy_from_slice(&self.frame_height.to_le_bytes());
        out[12..16].copy_from_slice(&self.frame_seq.to_le_bytes());
        out[16..18].copy_from_slice(&self.tile_count.to_le_bytes());
        out[18] = self.quality_level;
        out[19] = self.reserved;
        Ok(DAMAGE_HEADER_LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, DisplayError> {
        if buf.len() < DAMAGE_HEADER_LEN {
            return Err(DisplayError::Truncated);
        }
        let magic = [buf[0], buf[1], buf[2], buf[3]];
        if magic != DISPLAY_MAGIC {
            return Err(DisplayError::InvalidMagic);
        }
        let version = u16::from_le_bytes([buf[4], buf[5]]);
        if version != DISPLAY_VERSION {
            return Err(DisplayError::UnsupportedVersion(version));
        }
        let flags = buf[6];
        if (flags & !DISPLAY_ALLOWED_FLAGS) != 0 {
            return Err(DisplayError::InvalidFlags(flags));
        }
        let tile_size = TileSize::from_u8(buf[7])?;
        let frame_width = u16::from_le_bytes([buf[8], buf[9]]);
        let frame_height = u16::from_le_bytes([buf[10], buf[11]]);
        validate_dimensions(frame_width, frame_height)?;
        let frame_seq = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
        let tile_count = u16::from_le_bytes([buf[16], buf[17]]);
        let quality_level = buf[18];
        let reserved = buf[19];
        if reserved != 0 {
            return Err(DisplayError::InvalidFlags(reserved));
        }
        Ok(Self {
            magic,
            version,
            flags,
            tile_size,
            frame_width,
            frame_height,
            frame_seq,
            tile_count,
            quality_level,
            reserved,
        })
    }
}

/// Summary returned after decoding a remote display damage frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedDamageFrame {
    pub frame_seq: u32,
    pub keyframe: bool,
    pub tile_size: TileSize,
    pub quality_level: u8,
    pub dirty_tiles: Vec<DirtyTile>,
    pub bounding_rect: Option<DamageRect>,
}

/// Encodes dirty tiles between `prev_rgba` (or keyframe if `None`) and `curr_rgba`
/// using delta-XOR + RGBA RLE compression.
pub fn encode_damage_frame(
    prev_rgba: Option<&[u8]>,
    curr_rgba: &[u8],
    width: u16,
    height: u16,
    tile_size: TileSize,
    frame_seq: u32,
    quality_level: u8,
) -> Result<Vec<u8>, DisplayError> {
    let dirty = detect_dirty_tiles(prev_rgba, curr_rgba, width, height, tile_size)?;
    if dirty.len() > u16::MAX as usize {
        return Err(DisplayError::LengthOverflow);
    }

    let keyframe = prev_rgba.is_none();
    let flags = if keyframe {
        DISPLAY_FLAG_KEYFRAME
    } else {
        DISPLAY_FLAG_DELTA_XOR
    };
    let clamped_q = quality_level.min(100);
    let mask = quality_channel_mask(clamped_q);

    let header = DamageFrameHeader {
        magic: DISPLAY_MAGIC,
        version: DISPLAY_VERSION,
        flags,
        tile_size,
        frame_width: width,
        frame_height: height,
        frame_seq,
        tile_count: dirty.len() as u16,
        quality_level: clamped_q,
        reserved: 0,
    };

    let mut out = vec![0u8; DAMAGE_HEADER_LEN];
    header.encode(&mut out[..DAMAGE_HEADER_LEN])?;

    let w = width as usize;
    let mut tile_buf = Vec::new();
    let mut rle_buf = Vec::new();

    for tile in &dirty {
        let tw = tile.width as usize;
        let th = tile.height as usize;
        let x0 = tile.x as usize;
        let y0 = tile.y as usize;
        tile_buf.clear();
        tile_buf.reserve(tw * th * 4);

        for row in 0..th {
            let row_off = ((y0 + row) * w + x0) * 4;
            for col in 0..tw {
                let off = row_off + col * 4;
                let c = quantize_rgba(
                    [
                        curr_rgba[off],
                        curr_rgba[off + 1],
                        curr_rgba[off + 2],
                        curr_rgba[off + 3],
                    ],
                    mask,
                );
                if let Some(prev) = prev_rgba {
                    tile_buf.push(c[0] ^ prev[off]);
                    tile_buf.push(c[1] ^ prev[off + 1]);
                    tile_buf.push(c[2] ^ prev[off + 2]);
                    tile_buf.push(c[3] ^ prev[off + 3]);
                } else {
                    tile_buf.extend_from_slice(&c);
                }
            }
        }

        rle_buf.clear();
        rle_encode_rgba(&tile_buf, &mut rle_buf)?;
        let payload_len = u32::try_from(rle_buf.len()).map_err(|_| DisplayError::LengthOverflow)?;

        out.extend_from_slice(&tile.tx.to_le_bytes());
        out.extend_from_slice(&tile.ty.to_le_bytes());
        out.extend_from_slice(&payload_len.to_le_bytes());
        out.extend_from_slice(&rle_buf);
    }

    Ok(out)
}

/// Decodes a remote display damage frame and applies it in-place to `target_rgba`.
pub fn decode_damage_frame(
    wire: &[u8],
    target_rgba: &mut [u8],
    width: u16,
    height: u16,
) -> Result<DecodedDamageFrame, DisplayError> {
    let header = DamageFrameHeader::decode(wire)?;
    if header.frame_width != width || header.frame_height != height {
        return Err(DisplayError::InvalidDimensions);
    }
    let expected_len = framebuffer_byte_len(width, height)?;
    if target_rgba.len() != expected_len {
        return Err(DisplayError::BufferLengthMismatch);
    }

    let ts = header.tile_size.pixels();
    let w = width as usize;
    let h = height as usize;
    let tiles_x = (w + ts - 1) / ts;
    let tiles_y = (h + ts - 1) / ts;
    let keyframe = (header.flags & DISPLAY_FLAG_KEYFRAME) != 0;

    let mut cursor = DAMAGE_HEADER_LEN;
    let mut dirty_tiles = Vec::with_capacity(header.tile_count as usize);
    let mut decoded_tile = Vec::new();

    for _ in 0..header.tile_count {
        if wire.len().saturating_sub(cursor) < TILE_RECORD_HEADER_LEN {
            return Err(DisplayError::Truncated);
        }
        let tx = u16::from_le_bytes([wire[cursor], wire[cursor + 1]]);
        let ty = u16::from_le_bytes([wire[cursor + 2], wire[cursor + 3]]);
        let payload_len = u32::from_le_bytes([
            wire[cursor + 4],
            wire[cursor + 5],
            wire[cursor + 6],
            wire[cursor + 7],
        ]) as usize;
        cursor += TILE_RECORD_HEADER_LEN;

        if (tx as usize) >= tiles_x || (ty as usize) >= tiles_y {
            return Err(DisplayError::TileOutOfBounds);
        }
        let end = cursor
            .checked_add(payload_len)
            .ok_or(DisplayError::LengthOverflow)?;
        if end > wire.len() {
            return Err(DisplayError::Truncated);
        }

        let x0 = (tx as usize) * ts;
        let y0 = (ty as usize) * ts;
        let tw = (w - x0).min(ts);
        let th = (h - y0).min(ts);
        let tile_pixels = tw * th;

        rle_decode_rgba(&wire[cursor..end], tile_pixels, &mut decoded_tile)?;
        cursor = end;

        let mut src_off = 0usize;
        for row in 0..th {
            let dst_row = ((y0 + row) * w + x0) * 4;
            let row_bytes = tw * 4;
            if keyframe {
                target_rgba[dst_row..dst_row + row_bytes]
                    .copy_from_slice(&decoded_tile[src_off..src_off + row_bytes]);
            } else {
                for b in 0..row_bytes {
                    target_rgba[dst_row + b] ^= decoded_tile[src_off + b];
                }
            }
            src_off += row_bytes;
        }

        dirty_tiles.push(DirtyTile {
            tx,
            ty,
            x: x0 as u16,
            y: y0 as u16,
            width: tw as u16,
            height: th as u16,
        });
    }

    if cursor != wire.len() {
        return Err(DisplayError::CorruptRleStream);
    }

    let bounding_rect = bounding_damage_rect(&dirty_tiles);
    Ok(DecodedDamageFrame {
        frame_seq: header.frame_seq,
        keyframe,
        tile_size: header.tile_size,
        quality_level: header.quality_level,
        dirty_tiles,
        bounding_rect,
    })
}

/// Wraps an encoded damage frame inside a canonical `SXP9` frame (`STREAM_PUSH | COMPRESSED`).
pub fn encode_sxp_damage_frame(
    seq: u32,
    stream_id: u32,
    damage_payload: &[u8],
) -> Result<Vec<u8>, DisplayError> {
    let total = FRAME_HEADER_LEN
        .checked_add(damage_payload.len())
        .ok_or(DisplayError::LengthOverflow)?;
    let mut out = vec![0u8; total];
    let flags = FrameFlags::STREAM_PUSH.union(FrameFlags::COMPRESSED);
    let n = sxp_encode_frame(flags, seq, stream_id, damage_payload, &mut out)?;
    out.truncate(n);
    Ok(out)
}

/// Decodes an `SXP9`-wrapped damage frame and applies it to `target_rgba`.
pub fn decode_sxp_damage_frame(
    wire: &[u8],
    target_rgba: &mut [u8],
    width: u16,
    height: u16,
) -> Result<(FrameHeader, DecodedDamageFrame, usize), DisplayError> {
    let (hdr, payload, consumed) = sxp_decode_frame(wire)?;
    let frame = decode_damage_frame(payload, target_rgba, width, height)?;
    Ok((hdr, frame, consumed))
}

// ============================================================================
// Adaptive Quality / Bandwidth Governor
// ============================================================================

/// Control recommendation produced by [`BandwidthGovernor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GovernorDecision {
    pub quality: u8,
    pub target_fps: u8,
    pub tile_size: TileSize,
    pub request_keyframe: bool,
}

/// Closed-loop adaptive quality, FPS, and tile-size governor for remote display.
#[derive(Clone, Debug)]
pub struct BandwidthGovernor {
    target_bps: u32,
    min_quality: u8,
    max_quality: u8,
    current_quality: u8,
    min_fps: u8,
    max_fps: u8,
    current_fps: u8,
    high_rtt_us: u32,
    ewma_rtt_us: u32,
    ewma_frame_bytes: u32,
    congested_streak: u8,
    clean_streak: u8,
}

impl BandwidthGovernor {
    pub const fn new(target_bps: u32, max_fps: u8) -> Self {
        let clamped_fps = if max_fps == 0 { 30 } else { max_fps };
        Self {
            target_bps,
            min_quality: 25,
            max_quality: 100,
            current_quality: 95,
            min_fps: 15,
            max_fps: clamped_fps,
            current_fps: clamped_fps,
            high_rtt_us: 45_000,
            ewma_rtt_us: 10_000,
            ewma_frame_bytes: 0,
            congested_streak: 0,
            clean_streak: 0,
        }
    }

    #[inline]
    pub const fn current_quality(&self) -> u8 {
        self.current_quality
    }

    #[inline]
    pub const fn current_fps(&self) -> u8 {
        self.current_fps
    }

    #[inline]
    pub const fn ewma_rtt_us(&self) -> u32 {
        self.ewma_rtt_us
    }

    /// Feeds back telemetry from an acknowledged display frame and returns the
    /// next encoding parameters.
    pub fn on_frame_ack(
        &mut self,
        encoded_bytes: usize,
        rtt_us: u32,
        loss_permille: u16,
    ) -> GovernorDecision {
        let bytes_u32 = encoded_bytes.min(u32::MAX as usize) as u32;
        if self.ewma_frame_bytes == 0 {
            self.ewma_frame_bytes = bytes_u32;
            self.ewma_rtt_us = rtt_us;
        } else {
            // 3/4 old + 1/4 new EWMA (integer-only for #![no_std]).
            self.ewma_frame_bytes = (self.ewma_frame_bytes * 3 + bytes_u32) / 4;
            self.ewma_rtt_us = (self.ewma_rtt_us * 3 + rtt_us) / 4;
        }

        let est_bps = (self.ewma_frame_bytes as u64)
            .saturating_mul(8)
            .saturating_mul(self.current_fps as u64);
        let over_budget = est_bps > self.target_bps as u64;
        let high_rtt = self.ewma_rtt_us > self.high_rtt_us;
        let heavy_loss = loss_permille >= 50;
        let mild_loss = loss_permille >= 15;

        if over_budget || high_rtt || mild_loss {
            self.congested_streak = self.congested_streak.saturating_add(1);
            self.clean_streak = 0;
            let drop_step = if heavy_loss || self.congested_streak >= 3 {
                15
            } else {
                8
            };
            self.current_quality = self
                .current_quality
                .saturating_sub(drop_step)
                .max(self.min_quality);
            if self.congested_streak >= 3 && self.current_fps > self.min_fps {
                self.current_fps = self.current_fps.saturating_sub(5).max(self.min_fps);
            }
        } else {
            self.congested_streak = 0;
            self.clean_streak = self.clean_streak.saturating_add(1);
            if self.clean_streak >= 3 {
                self.current_quality = (self.current_quality.saturating_add(5)).min(self.max_quality);
                if self.current_fps < self.max_fps {
                    self.current_fps = (self.current_fps.saturating_add(5)).min(self.max_fps);
                }
            }
        }

        let tile_size = if self.current_quality < 60 {
            TileSize::Tile32
        } else {
            TileSize::Tile16
        };

        GovernorDecision {
            quality: self.current_quality,
            target_fps: self.current_fps,
            tile_size,
            request_keyframe: heavy_loss,
        }
    }
}

// ============================================================================
// Pointer / Keyboard Input Event Wire Framing
// ============================================================================

/// Input event discriminants on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum InputEventKind {
    PointerMove = 1,
    PointerButton = 2,
    PointerScroll = 3,
    KeyDown = 4,
    KeyUp = 5,
    TextUtf8 = 6,
}

impl InputEventKind {
    pub const fn from_u8(raw: u8) -> Result<Self, DisplayError> {
        match raw {
            1 => Ok(Self::PointerMove),
            2 => Ok(Self::PointerButton),
            3 => Ok(Self::PointerScroll),
            4 => Ok(Self::KeyDown),
            5 => Ok(Self::KeyUp),
            6 => Ok(Self::TextUtf8),
            other => Err(DisplayError::InvalidInputKind(other)),
        }
    }
}

/// Remote pointer/keyboard input event transmitted from viewer to host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteInputEvent {
    PointerMove {
        timestamp_us: u64,
        x: i32,
        y: i32,
        buttons_mask: u8,
    },
    PointerButton {
        timestamp_us: u64,
        x: i32,
        y: i32,
        button: u8,
        pressed: bool,
    },
    PointerScroll {
        timestamp_us: u64,
        dx: i16,
        dy: i16,
    },
    KeyDown {
        timestamp_us: u64,
        keycode: u32,
        modifiers: u16,
        repeat: bool,
    },
    KeyUp {
        timestamp_us: u64,
        keycode: u32,
        modifiers: u16,
    },
    TextUtf8 {
        timestamp_us: u64,
        text: String,
    },
}

/// Encodes a [`RemoteInputEvent`] into `out`.
///
/// Layout (24-byte header + optional UTF-8 payload):
/// - `[0..4]`:   `INPUT_MAGIC` (`"SXIN"`)
/// - `[4]`:      `INPUT_VERSION` (`1`)
/// - `[5]`:      `kind` ([`InputEventKind`])
/// - `[6..8]`:   `payload_len: u16` (non-zero only for `TextUtf8`)
/// - `[8..16]`:  `timestamp_us: u64`
/// - `[16..20]`: `arg0: u32`
/// - `[20..22]`: `arg1: u16`
/// - `[22]`:     `arg2: u8`
/// - `[23]`:     `checksum8: u8` (low 8 bits of FNV-1a over `[0..23] || payload`)
pub fn encode_input_event(event: &RemoteInputEvent, out: &mut [u8]) -> Result<usize, DisplayError> {
    let (kind, ts, arg0, arg1, arg2, extra): (InputEventKind, u64, u32, u16, u8, &[u8]) =
        match event {
            RemoteInputEvent::PointerMove {
                timestamp_us,
                x,
                y,
                buttons_mask,
            } => (
                InputEventKind::PointerMove,
                *timestamp_us,
                ((*x as i16 as u16) as u32) | (((*y as i16 as u16) as u32) << 16),
                0,
                *buttons_mask,
                &[],
            ),
            RemoteInputEvent::PointerButton {
                timestamp_us,
                x,
                y,
                button,
                pressed,
            } => (
                InputEventKind::PointerButton,
                *timestamp_us,
                ((*x as i16 as u16) as u32) | (((*y as i16 as u16) as u32) << 16),
                if *pressed { 1 } else { 0 },
                *button,
                &[],
            ),
            RemoteInputEvent::PointerScroll {
                timestamp_us,
                dx,
                dy,
            } => (
                InputEventKind::PointerScroll,
                *timestamp_us,
                ((*dx as u16) as u32) | (((*dy as u16) as u32) << 16),
                0,
                0,
                &[],
            ),
            RemoteInputEvent::KeyDown {
                timestamp_us,
                keycode,
                modifiers,
                repeat,
            } => (
                InputEventKind::KeyDown,
                *timestamp_us,
                *keycode,
                *modifiers,
                if *repeat { 1 } else { 0 },
                &[],
            ),
            RemoteInputEvent::KeyUp {
                timestamp_us,
                keycode,
                modifiers,
            } => (
                InputEventKind::KeyUp,
                *timestamp_us,
                *keycode,
                *modifiers,
                0,
                &[],
            ),
            RemoteInputEvent::TextUtf8 { timestamp_us, text } => {
                let bytes = text.as_bytes();
                if bytes.len() > MAX_INPUT_TEXT_BYTES {
                    return Err(DisplayError::BufferTooSmall);
                }
                (InputEventKind::TextUtf8, *timestamp_us, 0, 0, 0, bytes)
            }
        };

    let total = INPUT_EVENT_HEADER_LEN + extra.len();
    if out.len() < total {
        return Err(DisplayError::BufferTooSmall);
    }

    out[0..4].copy_from_slice(&INPUT_MAGIC);
    out[4] = INPUT_VERSION;
    out[5] = kind as u8;
    out[6..8].copy_from_slice(&(extra.len() as u16).to_le_bytes());
    out[8..16].copy_from_slice(&ts.to_le_bytes());
    out[16..20].copy_from_slice(&arg0.to_le_bytes());
    out[20..22].copy_from_slice(&arg1.to_le_bytes());
    out[22] = arg2;
    if !extra.is_empty() {
        out[INPUT_EVENT_HEADER_LEN..total].copy_from_slice(extra);
    }
    let cksum = input_checksum8(&out[..23], extra);
    out[23] = cksum;
    Ok(total)
}

/// Decodes a [`RemoteInputEvent`] from `buf`, returning `(event, bytes_consumed)`.
pub fn decode_input_event(buf: &[u8]) -> Result<(RemoteInputEvent, usize), DisplayError> {
    if buf.len() < INPUT_EVENT_HEADER_LEN {
        return Err(DisplayError::Truncated);
    }
    if buf[0..4] != INPUT_MAGIC {
        return Err(DisplayError::InvalidMagic);
    }
    if buf[4] != INPUT_VERSION {
        return Err(DisplayError::UnsupportedVersion(buf[4] as u16));
    }
    let kind = InputEventKind::from_u8(buf[5])?;
    let payload_len = u16::from_le_bytes([buf[6], buf[7]]) as usize;
    if payload_len > MAX_INPUT_TEXT_BYTES {
        return Err(DisplayError::BufferTooSmall);
    }
    let total = INPUT_EVENT_HEADER_LEN + payload_len;
    if buf.len() < total {
        return Err(DisplayError::Truncated);
    }
    let extra = &buf[INPUT_EVENT_HEADER_LEN..total];
    let expected_cksum = input_checksum8(&buf[..23], extra);
    if buf[23] != expected_cksum {
        return Err(DisplayError::ChecksumMismatch);
    }

    let timestamp_us = u64::from_le_bytes([
        buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
    ]);
    let arg0 = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);
    let arg1 = u16::from_le_bytes([buf[20], buf[21]]);
    let arg2 = buf[22];

    let event = match kind {
        InputEventKind::PointerMove => RemoteInputEvent::PointerMove {
            timestamp_us,
            x: (arg0 as u16 as i16) as i32,
            y: ((arg0 >> 16) as u16 as i16) as i32,
            buttons_mask: arg2,
        },
        InputEventKind::PointerButton => RemoteInputEvent::PointerButton {
            timestamp_us,
            x: (arg0 as u16 as i16) as i32,
            y: ((arg0 >> 16) as u16 as i16) as i32,
            button: arg2,
            pressed: arg1 != 0,
        },
        InputEventKind::PointerScroll => RemoteInputEvent::PointerScroll {
            timestamp_us,
            dx: (arg0 as u16) as i16,
            dy: ((arg0 >> 16) as u16) as i16,
        },
        InputEventKind::KeyDown => RemoteInputEvent::KeyDown {
            timestamp_us,
            keycode: arg0,
            modifiers: arg1,
            repeat: arg2 != 0,
        },
        InputEventKind::KeyUp => RemoteInputEvent::KeyUp {
            timestamp_us,
            keycode: arg0,
            modifiers: arg1,
        },
        InputEventKind::TextUtf8 => {
            let s = core::str::from_utf8(extra).map_err(|_| DisplayError::InvalidUtf8)?;
            RemoteInputEvent::TextUtf8 {
                timestamp_us,
                text: String::from(s),
            }
        }
    };

    Ok((event, total))
}

#[inline]
fn input_checksum8(hdr_prefix: &[u8], payload: &[u8]) -> u8 {
    let h1 = fnv1a64(hdr_prefix);
    let h2 = fnv1a64(payload);
    ((h1 ^ h2) & 0xFF) as u8
}

const _: () = assert!(DAMAGE_HEADER_LEN == 20);
const _: () = assert!(INPUT_EVENT_HEADER_LEN == 24);

#[cfg(test)]
mod tests {
    use super::*;

    fn make_solid_frame(w: u16, h: u16, rgba: [u8; 4]) -> Vec<u8> {
        let mut buf = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for _ in 0..(w as usize * h as usize) {
            buf.extend_from_slice(&rgba);
        }
        buf
    }

    fn paint_rect(buf: &mut [u8], w: u16, x: u16, y: u16, rw: u16, rh: u16, rgba: [u8; 4]) {
        for row in y..y + rh {
            for col in x..x + rw {
                let off = ((row as usize) * (w as usize) + (col as usize)) * 4;
                buf[off..off + 4].copy_from_slice(&rgba);
            }
        }
    }

    #[test]
    fn tile_damage_delta_xor_rle_roundtrip_16_and_32() {
        for tile_size in [TileSize::Tile16, TileSize::Tile32] {
            let (w, h) = (80u16, 48u16); // non-multiple of 32 to test edge tiles
            let frame0 = make_solid_frame(w, h, [0x12, 0x24, 0x36, 0xFF]);
            let mut frame1 = frame0.clone();
            paint_rect(&mut frame1, w, 18, 10, 12, 12, [0xF0, 0x40, 0x20, 0xFF]);

            let mut detector = TileDamageDetector::new(w, h, tile_size).expect("detector");
            let kf_wire = detector.encode_next_frame(&frame0, 1, 100).expect("kf");
            let mut remote_fb = vec![0u8; framebuffer_byte_len(w, h).unwrap()];
            let kf_dec = decode_damage_frame(&kf_wire, &mut remote_fb, w, h).expect("dec kf");
            assert!(kf_dec.keyframe);
            assert_eq!(remote_fb, frame0);
            // Solid frame should compress dramatically with RLE.
            assert!(kf_wire.len() < frame0.len() / 10);

            // Delta frame: only the touched tiles should be encoded.
            let delta_wire = detector.encode_next_frame(&frame1, 2, 100).expect("delta");
            let delta_dec =
                decode_damage_frame(&delta_wire, &mut remote_fb, w, h).expect("dec delta");
            assert!(!delta_dec.keyframe);
            assert_eq!(delta_dec.frame_seq, 2);
            assert!(!delta_dec.dirty_tiles.is_empty());
            assert!(delta_dec.dirty_tiles.len() <= 4);
            assert_eq!(remote_fb, frame1);

            // Identical next frame: zero dirty tiles!
            let idle_wire = detector.encode_next_frame(&frame1, 3, 100).expect("idle");
            let idle_dec = decode_damage_frame(&idle_wire, &mut remote_fb, w, h).expect("dec idle");
            assert!(idle_dec.dirty_tiles.is_empty());
            assert_eq!(idle_dec.bounding_rect, None);
            assert_eq!(idle_wire.len(), DAMAGE_HEADER_LEN);
        }
    }

    #[test]
    fn sxp9_wrapped_damage_frame_roundtrip() {
        let (w, h) = (32u16, 32u16);
        let fb = make_solid_frame(w, h, [0x10, 0x80, 0xC0, 0xFF]);
        let payload = encode_damage_frame(None, &fb, w, h, TileSize::Tile16, 7, 100).unwrap();
        let sxp_wire = encode_sxp_damage_frame(99, 4, &payload).unwrap();

        let mut dst = vec![0u8; framebuffer_byte_len(w, h).unwrap()];
        let (hdr, dec, consumed) = decode_sxp_damage_frame(&sxp_wire, &mut dst, w, h).unwrap();
        assert_eq!(consumed, sxp_wire.len());
        assert_eq!(hdr.seq, 99);
        assert_eq!(hdr.stream_id, 4);
        assert_eq!(dec.frame_seq, 7);
        assert_eq!(dst, fb);
    }

    #[test]
    fn bandwidth_governor_adapts_down_and_recovers() {
        let mut gov = BandwidthGovernor::new(1_000_000, 60); // 1 Mbps target
        let initial_q = gov.current_quality();

        // Simulate heavy congestion: large frames + high RTT + packet loss.
        let mut last = gov.on_frame_ack(25_000, 80_000, 60);
        assert!(last.request_keyframe);
        for _ in 0..5 {
            last = gov.on_frame_ack(25_000, 85_000, 30);
        }
        assert!(last.quality < initial_q);
        assert!(last.target_fps < 60);
        assert_eq!(last.tile_size, TileSize::Tile32);

        // Simulate clean link recovery.
        for _ in 0..24 {
            last = gov.on_frame_ack(1_200, 8_000, 0);
        }
        assert!(last.quality > 60);
        assert_eq!(last.tile_size, TileSize::Tile16);
    }

    #[test]
    fn remote_input_event_framing_roundtrip_and_tamper_detection() {
        let events = [
            RemoteInputEvent::PointerMove {
                timestamp_us: 1000,
                x: 640,
                y: 480,
                buttons_mask: 0x01,
            },
            RemoteInputEvent::PointerButton {
                timestamp_us: 2000,
                x: 640,
                y: 480,
                button: 1,
                pressed: true,
            },
            RemoteInputEvent::PointerScroll {
                timestamp_us: 3000,
                dx: -2,
                dy: 12,
            },
            RemoteInputEvent::KeyDown {
                timestamp_us: 4000,
                keycode: 0x1E,
                modifiers: 0x0003,
                repeat: false,
            },
            RemoteInputEvent::KeyUp {
                timestamp_us: 5000,
                keycode: 0x1E,
                modifiers: 0x0003,
            },
            RemoteInputEvent::TextUtf8 {
                timestamp_us: 6000,
                text: String::from("SexOS X9"),
            },
        ];

        let mut buf = [0u8; 128];
        for ev in &events {
            let n = encode_input_event(ev, &mut buf).expect("encode input");
            let (dec, consumed) = decode_input_event(&buf[..n]).expect("decode input");
            assert_eq!(consumed, n);
            assert_eq!(&dec, ev);

            // Corrupt 1 byte -> checksum mismatch.
            buf[10] ^= 0xFF;
            assert_eq!(decode_input_event(&buf[..n]), Err(DisplayError::ChecksumMismatch));
        }
    }
}
