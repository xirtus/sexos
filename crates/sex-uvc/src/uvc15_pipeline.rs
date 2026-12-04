// SPDX-License-Identifier: GPL-3.0-only
//! USB Video Class (UVC 1.5) Payload Pipeline & Integer RGBA8 Converters.
//!
//! Pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`.
//!
//! Provides:
//! - Strict UVC 1.5 payload header parsing (`FID`, `EOF`, `PTS`, `SCR`, `STI`, `ERR`, `EOH`).
//! - Bounded frame reassembly (`UvcFrameAssembler`) with `ERR`-bit drop recovery and
//!   per-frame size quota enforcement.
//! - Fast integer BT.601 and BT.709 `yuy2_to_rgba8` and `nv12_to_rgba8` converters.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// UVC 1.5 `bmHeaderInfo` bit flags (USB Video Class 1.5 Specification, Table 2-5).
pub const BFH_FID: u8 = 0x01; // Frame ID toggle
pub const BFH_EOF: u8 = 0x02; // End of Frame
pub const BFH_PTS: u8 = 0x04; // Presentation Time Stamp present (4 bytes)
pub const BFH_SCR: u8 = 0x08; // Source Clock Reference present (6 bytes)
pub const BFH_RES: u8 = 0x10; // Reserved (payload-specific in UVC 1.5)
pub const BFH_STI: u8 = 0x20; // Still Image frame
pub const BFH_ERR: u8 = 0x40; // Error in transmission
pub const BFH_EOH: u8 = 0x80; // End of Header

/// Pixel formats supported by the UVC 1.5 streaming pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UvcPixelFormat {
    Mjpeg,
    Yuy2,
    Nv12,
    H264,
}

/// Color conversion matrix for YUV-to-RGBA8 decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorMatrix {
    /// ITU-R BT.601 studio-swing (standard definition / legacy UVC webcams).
    Bt601,
    /// ITU-R BT.709 studio-swing (HD / 1080p UVC 1.5 webcams).
    Bt709,
}

/// Errors returned by UVC 1.5 packet parsing, frame reassembly, and pixel conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UvcPipelineError {
    PacketTooShort,
    HeaderLengthInvalid,
    CorruptPacketErrorBit,
    FrameTooLarge,
    OutOfMemory,
    InvalidDimensions,
    InputBufferTooShort,
    OutputBufferTooSmall,
}

/// UVC 1.5 Source Clock Reference (SCR) 6-byte field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UvcScr {
    /// 32-bit device Source Time Clock (STC) sample.
    pub stc: u32,
    /// 11-bit USB Start-of-Frame (SOF) token counter (bits 0..=10 of bytes 4..=5).
    pub sof_token: u16,
    /// Raw 16-bit SOF + reserved field from bytes 4..=5.
    pub raw_sof_field: u16,
}

/// Parsed UVC 1.5 payload header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UvcPacketHeader {
    pub header_len: u8,
    pub info_bits: u8,
    pub fid: bool,
    pub eof: bool,
    pub pts: Option<u32>,
    pub scr: Option<UvcScr>,
    pub still_image: bool,
    pub error: bool,
    pub end_of_header: bool,
}

impl UvcPacketHeader {
    /// Parses a UVC 1.5 payload header from the front of a raw USB packet.
    pub fn parse(packet: &[u8]) -> Result<Self, UvcPipelineError> {
        if packet.len() < 2 {
            return Err(UvcPipelineError::PacketTooShort);
        }
        let header_len = packet[0];
        let hlen = header_len as usize;
        if hlen < 2 || hlen > packet.len() {
            return Err(UvcPipelineError::HeaderLengthInvalid);
        }

        let info_bits = packet[1];
        let fid = (info_bits & BFH_FID) != 0;
        let eof = (info_bits & BFH_EOF) != 0;
        let has_pts = (info_bits & BFH_PTS) != 0;
        let has_scr = (info_bits & BFH_SCR) != 0;
        let still_image = (info_bits & BFH_STI) != 0;
        let error = (info_bits & BFH_ERR) != 0;
        let end_of_header = (info_bits & BFH_EOH) != 0;

        let mut offset = 2usize;

        let pts = if has_pts {
            if offset + 4 > hlen {
                return Err(UvcPipelineError::HeaderLengthInvalid);
            }
            let val = u32::from_le_bytes([
                packet[offset],
                packet[offset + 1],
                packet[offset + 2],
                packet[offset + 3],
            ]);
            offset += 4;
            Some(val)
        } else {
            None
        };

        let scr = if has_scr {
            if offset + 6 > hlen {
                return Err(UvcPipelineError::HeaderLengthInvalid);
            }
            let stc = u32::from_le_bytes([
                packet[offset],
                packet[offset + 1],
                packet[offset + 2],
                packet[offset + 3],
            ]);
            let raw_sof_field = u16::from_le_bytes([packet[offset + 4], packet[offset + 5]]);
            Some(UvcScr {
                stc,
                sof_token: raw_sof_field & 0x07FF,
                raw_sof_field,
            })
        } else {
            None
        };

        Ok(Self {
            header_len,
            info_bits,
            fid,
            eof,
            pts,
            scr,
            still_image,
            error,
            end_of_header,
        })
    }

    /// Serializes this UVC 1.5 header into a byte vector (useful for fixtures and tests).
    pub fn encode(&self) -> Vec<u8> {
        let mut info = 0u8;
        if self.fid {
            info |= BFH_FID;
        }
        if self.eof {
            info |= BFH_EOF;
        }
        if self.pts.is_some() {
            info |= BFH_PTS;
        }
        if self.scr.is_some() {
            info |= BFH_SCR;
        }
        if self.still_image {
            info |= BFH_STI;
        }
        if self.error {
            info |= BFH_ERR;
        }
        if self.end_of_header {
            info |= BFH_EOH;
        }

        let len = 2u8
            + if self.pts.is_some() { 4 } else { 0 }
            + if self.scr.is_some() { 6 } else { 0 };
        let mut out = Vec::with_capacity(len as usize);
        out.push(len);
        out.push(info);
        if let Some(pts) = self.pts {
            out.extend_from_slice(&pts.to_le_bytes());
        }
        if let Some(scr) = self.scr {
            out.extend_from_slice(&scr.stc.to_le_bytes());
            out.extend_from_slice(&scr.raw_sof_field.to_le_bytes());
        }
        out
    }
}

/// Completed video frame emitted by [`UvcFrameAssembler`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssembledFrame {
    pub format: UvcPixelFormat,
    pub data: Vec<u8>,
    pub pts: Option<u32>,
    pub scr: Option<UvcScr>,
    pub fid: bool,
    pub still_image: bool,
    pub sequence: u64,
}

/// Diagnostic counters tracked by [`UvcFrameAssembler`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AssemblerStats {
    pub packets_received: u64,
    pub bytes_received: u64,
    pub frames_completed: u64,
    pub frames_dropped_err: u64,
    pub frames_dropped_oversize: u64,
    pub packets_dropped_corrupt: u64,
}

/// Bounded UVC 1.5 multi-packet frame reassembler.
///
/// Tracks `FID` transitions, `EOF` markers, `PTS`/`SCR` timestamps, enforces a
/// hard maximum frame size, and recovers cleanly from `ERR`-flagged packets by
/// discarding the entire tainted frame until the next `FID` toggle or `EOF`.
pub struct UvcFrameAssembler {
    format: UvcPixelFormat,
    max_frame_size: usize,
    buffer: Vec<u8>,
    current_fid: Option<bool>,
    current_pts: Option<u32>,
    current_scr: Option<UvcScr>,
    current_still: bool,
    current_corrupted: bool,
    next_sequence: u64,
    stats: AssemblerStats,
    /// Completed frames not yet handed out. One packet can complete two frames
    /// (an FID toggle ends the previous frame and its EOF ends the new one).
    ready: VecDeque<AssembledFrame>,
}

impl UvcFrameAssembler {
    /// Creates a new assembler for `format` with a strict upper bound of `max_frame_size` bytes.
    pub fn new(format: UvcPixelFormat, max_frame_size: usize) -> Self {
        Self {
            format,
            max_frame_size,
            buffer: Vec::new(),
            current_fid: None,
            current_pts: None,
            current_scr: None,
            current_still: false,
            current_corrupted: false,
            next_sequence: 0,
            stats: AssemblerStats::default(),
            ready: VecDeque::new(),
        }
    }

    pub fn format(&self) -> UvcPixelFormat {
        self.format
    }

    pub fn max_frame_size(&self) -> usize {
        self.max_frame_size
    }

    pub fn stats(&self) -> AssemblerStats {
        self.stats
    }

    /// Resets in-progress frame state while preserving cumulative statistics.
    pub fn reset_frame(&mut self) {
        self.buffer.clear();
        self.current_fid = None;
        self.current_pts = None;
        self.current_scr = None;
        self.current_still = false;
        self.current_corrupted = false;
    }

    /// Feeds one raw UVC 1.5 USB payload packet into the reassembler.
    ///
    /// Returns:
    /// - `Ok(Some(frame))` when a frame completes (either via `EOF` on this packet or
    ///   via an implicit `FID` toggle starting the next frame).
    /// - `Ok(None)` when the packet was buffered (or ignored as part of a dropped frame).
    /// - `Err(err)` when the packet header is malformed, has `ERR` set, or exceeds
    ///   `max_frame_size`.
    ///
    /// A packet can complete two frames (an `FID` toggle plus `EOF`), and a frame
    /// ended by an `FID` toggle survives an `ERR` or oversize error on the same
    /// packet. Such extra frames wait in a queue: call [`Self::pop_frame`] until it
    /// returns `None` after each packet.
    pub fn push_packet(&mut self, packet: &[u8]) -> Result<Option<AssembledFrame>, UvcPipelineError> {
        self.stats.packets_received = self.stats.packets_received.wrapping_add(1);
        self.stats.bytes_received = self.stats.bytes_received.wrapping_add(packet.len() as u64);

        let header = UvcPacketHeader::parse(packet)?;
        let payload = &packet[header.header_len as usize..];


        // Detect FID transition: finishes previous frame (if clean & non-empty) and resets state.
        let fid_toggled = match self.current_fid {
            Some(prev_fid) => prev_fid != header.fid,
            None => false,
        };

        if fid_toggled {
            if !self.current_corrupted && !self.buffer.is_empty() {
                let frame = self.finalize_current_frame(self.current_fid.unwrap_or(!header.fid));
                self.ready.push_back(frame);
            } else {
                self.buffer.clear();
            }
            self.current_corrupted = false;
            self.current_pts = None;
            self.current_scr = None;
            self.current_still = false;
            self.current_fid = Some(header.fid);
        } else if self.current_fid.is_none() {
            self.current_fid = Some(header.fid);
        }

        // Handle hardware ERR bit: taint and drop the current frame.
        if header.error {
            if !self.current_corrupted {
                self.stats.frames_dropped_err = self.stats.frames_dropped_err.wrapping_add(1);
            }
            self.stats.packets_dropped_corrupt =
                self.stats.packets_dropped_corrupt.wrapping_add(1);
            self.buffer.clear();
            if header.eof {
                // This ERR packet also ends the broken frame; next packet starts fresh.
                self.reset_frame();
            } else {
                // Keep current_fid + current_corrupted so trailing packets of the same FID
                // are discarded cleanly until FID toggles or EOF arrives.
                self.current_corrupted = true;
            }
            return Err(UvcPipelineError::CorruptPacketErrorBit);
        }

        // If this frame was already tainted by an earlier ERR or oversize violation, drop packet.
        if self.current_corrupted {
            self.stats.packets_dropped_corrupt =
                self.stats.packets_dropped_corrupt.wrapping_add(1);
            if header.eof {
                self.reset_frame();
            }
            return Ok(self.ready.pop_front());
        }

        // Latch frame timestamps and flags.
        if header.pts.is_some() {
            self.current_pts = header.pts;
        }
        if header.scr.is_some() {
            self.current_scr = header.scr;
        }
        if header.still_image {
            self.current_still = true;
        }

        // Append payload with bounded max_frame_size guard.
        if !payload.is_empty() {
            let new_len = self
                .buffer
                .len()
                .checked_add(payload.len())
                .ok_or(UvcPipelineError::FrameTooLarge)?;
            if new_len > self.max_frame_size {
                self.stats.frames_dropped_oversize =
                    self.stats.frames_dropped_oversize.wrapping_add(1);
                self.stats.packets_dropped_corrupt =
                    self.stats.packets_dropped_corrupt.wrapping_add(1);
                self.buffer.clear();
                if header.eof {
                    self.reset_frame();
                } else {
                    self.current_corrupted = true;
                }
                return Err(UvcPipelineError::FrameTooLarge);
            }
            if self.buffer.try_reserve(payload.len()).is_err() {
                self.buffer.clear();
                self.current_corrupted = true;
                return Err(UvcPipelineError::OutOfMemory);
            }
            self.buffer.extend_from_slice(payload);
        }

        // Handle explicit EOF marker.
        if header.eof {
            if !self.buffer.is_empty() {
                let frame = self.finalize_current_frame(header.fid);
                self.ready.push_back(frame);
            }
            self.reset_frame();
        }

        Ok(self.ready.pop_front())
    }

    /// Hands out the next completed frame still queued after [`Self::push_packet`].
    pub fn pop_frame(&mut self) -> Option<AssembledFrame> {
        self.ready.pop_front()
    }

    fn finalize_current_frame(&mut self, fid: bool) -> AssembledFrame {
        let seq = self.next_sequence;
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.stats.frames_completed = self.stats.frames_completed.wrapping_add(1);
        AssembledFrame {
            format: self.format,
            data: core::mem::take(&mut self.buffer),
            pts: self.current_pts,
            scr: self.current_scr,
            fid,
            still_image: self.current_still,
            sequence: seq,
        }
    }
}

/// Converts a single YUV pixel to `[R, G, B, 255]` using pure integer BT.601 or BT.709 math.
#[inline(always)]
pub fn yuv_to_rgba8(y: u8, u: u8, v: u8, matrix: ColorMatrix) -> [u8; 4] {
    let c = (y as i32 - 16).max(0);
    let d = u as i32 - 128;
    let e = v as i32 - 128;

    let (r, g, b) = match matrix {
        ColorMatrix::Bt601 => {
            let r = (298 * c + 409 * e + 128) >> 8;
            let g = (298 * c - 100 * d - 208 * e + 128) >> 8;
            let b = (298 * c + 516 * d + 128) >> 8;
            (r, g, b)
        }
        ColorMatrix::Bt709 => {
            let r = (298 * c + 459 * e + 128) >> 8;
            let g = (298 * c - 55 * d - 136 * e + 128) >> 8;
            let b = (298 * c + 541 * d + 128) >> 8;
            (r, g, b)
        }
    };

    [
        r.clamp(0, 255) as u8,
        g.clamp(0, 255) as u8,
        b.clamp(0, 255) as u8,
        255,
    ]
}

/// Converts packed YUY2 (4:2:2, `[Y0, U, Y1, V]`) to packed RGBA8 (`[R, G, B, A]`).
///
/// Requires `width > 0`, `height > 0`, and `width % 2 == 0`.
pub fn yuy2_to_rgba8(
    yuy2: &[u8],
    width: usize,
    height: usize,
    matrix: ColorMatrix,
    out: &mut [u8],
) -> Result<(), UvcPipelineError> {
    if width == 0 || height == 0 || (width & 1) != 0 {
        return Err(UvcPipelineError::InvalidDimensions);
    }
    let total_pixels = width
        .checked_mul(height)
        .ok_or(UvcPipelineError::InvalidDimensions)?;
    let needed_in = total_pixels
        .checked_mul(2)
        .ok_or(UvcPipelineError::InvalidDimensions)?;
    let needed_out = total_pixels
        .checked_mul(4)
        .ok_or(UvcPipelineError::InvalidDimensions)?;

    if yuy2.len() < needed_in {
        return Err(UvcPipelineError::InputBufferTooShort);
    }
    if out.len() < needed_out {
        return Err(UvcPipelineError::OutputBufferTooSmall);
    }

    let in_slice = &yuy2[..needed_in];
    let out_slice = &mut out[..needed_out];

    for (src_chunk, dst_chunk) in in_slice.chunks_exact(4).zip(out_slice.chunks_exact_mut(8)) {
        let y0 = src_chunk[0];
        let u = src_chunk[1];
        let y1 = src_chunk[2];
        let v = src_chunk[3];

        let p0 = yuv_to_rgba8(y0, u, v, matrix);
        let p1 = yuv_to_rgba8(y1, u, v, matrix);

        dst_chunk[0..4].copy_from_slice(&p0);
        dst_chunk[4..8].copy_from_slice(&p1);
    }

    Ok(())
}

/// Converts semi-planar NV12 (4:2:0, Y plane + interleaved UV plane) to packed RGBA8.
///
/// Requires `width > 0`, `height > 0`, `width % 2 == 0`, and `height % 2 == 0`.
pub fn nv12_to_rgba8(
    nv12: &[u8],
    width: usize,
    height: usize,
    matrix: ColorMatrix,
    out: &mut [u8],
) -> Result<(), UvcPipelineError> {
    if width == 0 || height == 0 || (width & 1) != 0 || (height & 1) != 0 {
        return Err(UvcPipelineError::InvalidDimensions);
    }
    let y_size = width
        .checked_mul(height)
        .ok_or(UvcPipelineError::InvalidDimensions)?;
    let uv_size = y_size / 2;
    let needed_in = y_size
        .checked_add(uv_size)
        .ok_or(UvcPipelineError::InvalidDimensions)?;
    let needed_out = y_size
        .checked_mul(4)
        .ok_or(UvcPipelineError::InvalidDimensions)?;

    if nv12.len() < needed_in {
        return Err(UvcPipelineError::InputBufferTooShort);
    }
    if out.len() < needed_out {
        return Err(UvcPipelineError::OutputBufferTooSmall);
    }

    let y_plane = &nv12[..y_size];
    let uv_plane = &nv12[y_size..needed_in];
    let out_slice = &mut out[..needed_out];

    let row_bytes_out = width * 4;
    for row in 0..height {
        let y_row = &y_plane[row * width..(row + 1) * width];
        let uv_row = &uv_plane[(row / 2) * width..(row / 2 + 1) * width];
        let out_row = &mut out_slice[row * row_bytes_out..(row + 1) * row_bytes_out];

        for ((y_pair, uv_pair), dst_pair) in y_row
            .chunks_exact(2)
            .zip(uv_row.chunks_exact(2))
            .zip(out_row.chunks_exact_mut(8))
        {
            let u = uv_pair[0];
            let v = uv_pair[1];
            let p0 = yuv_to_rgba8(y_pair[0], u, v, matrix);
            let p1 = yuv_to_rgba8(y_pair[1], u, v, matrix);
            dst_pair[0..4].copy_from_slice(&p0);
            dst_pair[4..8].copy_from_slice(&p1);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn make_packet(
        fid: bool,
        eof: bool,
        pts: Option<u32>,
        scr: Option<UvcScr>,
        err: bool,
        payload: &[u8],
    ) -> Vec<u8> {
        let hdr = UvcPacketHeader {
            header_len: 0,
            info_bits: 0,
            fid,
            eof,
            pts,
            scr,
            still_image: false,
            error: err,
            end_of_header: true,
        };
        let mut pkt = hdr.encode();
        pkt.extend_from_slice(payload);
        pkt
    }

    #[test]
    fn header_parse_pts_scr_and_flags() {
        let scr = UvcScr {
            stc: 0x1122_3344,
            sof_token: 0x05A5,
            raw_sof_field: 0xA5A5,
        };
        let pkt = make_packet(true, true, Some(0xDEAD_BEEF), Some(scr), false, &[1, 2, 3]);
        let parsed = UvcPacketHeader::parse(&pkt).expect("valid header");
        assert_eq!(parsed.header_len, 12);
        assert!(parsed.fid);
        assert!(parsed.eof);
        assert!(parsed.end_of_header);
        assert!(!parsed.error);
        assert_eq!(parsed.pts, Some(0xDEAD_BEEF));
        assert_eq!(parsed.scr, Some(scr));
        assert_eq!(&pkt[parsed.header_len as usize..], &[1, 2, 3]);
    }

    #[test]
    fn header_rejects_short_or_truncated_fields() {
        assert_eq!(
            UvcPacketHeader::parse(&[2]),
            Err(UvcPipelineError::PacketTooShort)
        );
        // PTS flag set but header length only 4 bytes (needs 6)
        assert_eq!(
            UvcPacketHeader::parse(&[4, BFH_PTS, 0, 0]),
            Err(UvcPipelineError::HeaderLengthInvalid)
        );
        // Header length exceeds packet length
        assert_eq!(
            UvcPacketHeader::parse(&[12, BFH_EOH, 0, 0]),
            Err(UvcPipelineError::HeaderLengthInvalid)
        );
    }

    #[test]
    fn multi_packet_reassembly_eof_and_fid_toggle() {
        let mut asm = UvcFrameAssembler::new(UvcPixelFormat::H264, 4096);

        // Frame 0: 3 packets, terminated by EOF
        let p1 = make_packet(false, false, Some(1000), None, false, &[0x00, 0x00, 0x01]);
        let p2 = make_packet(false, false, None, None, false, &[0x67, 0x42]);
        let p3 = make_packet(false, true, None, None, false, &[0xAA, 0xBB]);

        assert_eq!(asm.push_packet(&p1).unwrap(), None);
        assert_eq!(asm.push_packet(&p2).unwrap(), None);
        let f0 = asm.push_packet(&p3).unwrap().expect("frame 0 on EOF");
        assert_eq!(f0.format, UvcPixelFormat::H264);
        assert_eq!(f0.data, vec![0x00, 0x00, 0x01, 0x67, 0x42, 0xAA, 0xBB]);
        assert_eq!(f0.pts, Some(1000));
        assert!(!f0.fid);
        assert_eq!(f0.sequence, 0);

        // Frame 1: no EOF on last packet, completed implicitly when Frame 2 toggles FID
        let scr1 = UvcScr {
            stc: 500,
            sof_token: 42,
            raw_sof_field: 42,
        };
        let f1_p1 = make_packet(true, false, Some(2000), Some(scr1), false, &[1, 2, 3]);
        let f1_p2 = make_packet(true, false, None, None, false, &[4, 5]);
        assert_eq!(asm.push_packet(&f1_p1).unwrap(), None);
        assert_eq!(asm.push_packet(&f1_p2).unwrap(), None);

        let f2_p1 = make_packet(false, false, Some(3000), None, false, &[9, 9]);
        let f1 = asm
            .push_packet(&f2_p1)
            .unwrap()
            .expect("frame 1 on FID toggle");
        assert_eq!(f1.data, vec![1, 2, 3, 4, 5]);
        assert_eq!(f1.pts, Some(2000));
        assert_eq!(f1.scr, Some(scr1));
        assert!(f1.fid);
        assert_eq!(f1.sequence, 1);

        let f2_p2 = make_packet(false, true, None, None, false, &[8]);
        let f2 = asm.push_packet(&f2_p2).unwrap().expect("frame 2 on EOF");
        assert_eq!(f2.data, vec![9, 9, 8]);
        assert_eq!(f2.pts, Some(3000));
        assert_eq!(f2.sequence, 2);
        assert_eq!(asm.stats().frames_completed, 3);
    }

    #[test]
    fn fid_toggle_and_eof_in_one_packet_yields_both_frames() {
        let mut asm = UvcFrameAssembler::new(UvcPixelFormat::H264, 4096);
        // Frame A (FID 0) has no EOF; one packet with FID 1 + EOF both ends A
        // and is the whole of frame B.
        let a = make_packet(false, false, None, None, false, &[1, 2]);
        let b = make_packet(true, true, None, None, false, &[3]);
        assert_eq!(asm.push_packet(&a).unwrap(), None);
        let first = asm.push_packet(&b).unwrap().expect("frame A");
        assert_eq!(first.data, vec![1, 2]);
        assert!(!first.fid);
        let second = asm.pop_frame().expect("frame B queued");
        assert_eq!(second.data, vec![3]);
        assert!(second.fid);
        assert_eq!(second.sequence, first.sequence + 1);
        assert_eq!(asm.pop_frame(), None);
        assert_eq!(asm.stats().frames_completed, 2);

        // A frame ended by an FID toggle survives an ERR on the toggling packet.
        let c = make_packet(false, false, None, None, false, &[7]);
        let d = make_packet(true, false, None, None, true, &[8]);
        assert_eq!(asm.push_packet(&c).unwrap(), None);
        assert_eq!(asm.push_packet(&d), Err(UvcPipelineError::CorruptPacketErrorBit));
        assert_eq!(asm.pop_frame().expect("frame C kept").data, vec![7]);
    }

    #[test]
    fn err_packet_drops_tainted_frame_and_recovers_on_next_fid() {
        let mut asm = UvcFrameAssembler::new(UvcPixelFormat::Mjpeg, 4096);

        // Start frame with FID=0
        let p1 = make_packet(false, false, Some(100), None, false, &[0xFF, 0xD8, 0x01]);
        assert_eq!(asm.push_packet(&p1).unwrap(), None);

        // Mid-frame ERR packet on FID=0 (without EOF)
        let p2_err = make_packet(false, false, None, None, true, &[0xDE, 0xAD]);
        assert_eq!(
            asm.push_packet(&p2_err),
            Err(UvcPipelineError::CorruptPacketErrorBit)
        );

        // Trailing packet of same FID=0 must be silently discarded (must NOT emit partial frame)
        let p3_tail = make_packet(false, true, None, None, false, &[0xFF, 0xD9]);
        assert_eq!(asm.push_packet(&p3_tail).unwrap(), None);

        // Next clean frame with FID=1 recovers completely
        let p4_clean = make_packet(true, true, Some(200), None, false, &[0xFF, 0xD8, 0xFF, 0xD9]);
        let recovered = asm
            .push_packet(&p4_clean)
            .unwrap()
            .expect("clean frame after recovery");
        assert_eq!(recovered.data, vec![0xFF, 0xD8, 0xFF, 0xD9]);
        assert_eq!(recovered.pts, Some(200));
        assert_eq!(asm.stats().frames_dropped_err, 1);
        assert_eq!(asm.stats().frames_completed, 1);
    }

    #[test]
    fn bounded_max_frame_size_guard_drops_oversize_and_recovers() {
        let mut asm = UvcFrameAssembler::new(UvcPixelFormat::Yuy2, 8);

        let p1 = make_packet(false, false, None, None, false, &[1, 2, 3, 4, 5]);
        assert_eq!(asm.push_packet(&p1).unwrap(), None);

        // 5 + 4 = 9 > max_frame_size(8)
        let p2 = make_packet(false, false, None, None, false, &[6, 7, 8, 9]);
        assert_eq!(asm.push_packet(&p2), Err(UvcPipelineError::FrameTooLarge));

        // Trailing EOF on same FID must not emit corrupted frame
        let p3 = make_packet(false, true, None, None, false, &[10]);
        assert_eq!(asm.push_packet(&p3).unwrap(), None);

        // Next frame within bound succeeds
        let p4 = make_packet(true, true, None, None, false, &[1, 2, 3, 4]);
        let frame = asm.push_packet(&p4).unwrap().expect("bounded frame");
        assert_eq!(frame.data, vec![1, 2, 3, 4]);
        assert_eq!(asm.stats().frames_dropped_oversize, 1);
        assert_eq!(asm.stats().frames_completed, 1);
    }

    #[test]
    fn yuy2_to_rgba8_bt601_and_bt709_accuracy() {
        // 2x1: black (Y=16, U=128, V=128) and white (Y=235, U=128, V=128)
        let yuy2_bw = [16u8, 128, 235, 128];
        let mut out = [0u8; 8];
        yuy2_to_rgba8(&yuy2_bw, 2, 1, ColorMatrix::Bt601, &mut out).unwrap();
        assert_eq!(out, [0, 0, 0, 255, 255, 255, 255, 255]);

        yuy2_to_rgba8(&yuy2_bw, 2, 1, ColorMatrix::Bt709, &mut out).unwrap();
        assert_eq!(out, [0, 0, 0, 255, 255, 255, 255, 255]);

        // BT.601 pure red: Y=81, U=90, V=240
        let yuy2_red_601 = [81u8, 90, 81, 240];
        yuy2_to_rgba8(&yuy2_red_601, 2, 1, ColorMatrix::Bt601, &mut out).unwrap();
        assert!(out[0] >= 253 && out[1] <= 2 && out[2] <= 2 && out[3] == 255);

        // BT.709 pure red: Y=63, U=102, V=240
        let yuy2_red_709 = [63u8, 102, 63, 240];
        yuy2_to_rgba8(&yuy2_red_709, 2, 1, ColorMatrix::Bt709, &mut out).unwrap();
        assert!(out[0] >= 253 && out[1] <= 2 && out[2] <= 2 && out[3] == 255);

        // BT.709 pure green: Y=173, U=42, V=26
        let yuy2_green_709 = [173u8, 42, 173, 26];
        yuy2_to_rgba8(&yuy2_green_709, 2, 1, ColorMatrix::Bt709, &mut out).unwrap();
        assert!(out[0] <= 2 && out[1] >= 253 && out[2] <= 2 && out[3] == 255);
    }

    #[test]
    fn nv12_to_rgba8_bt601_and_bt709_accuracy() {
        // 2x2 NV12: Y plane (4 bytes) + UV plane (2 bytes)
        // BT.601 pure blue: Y=41, U=240, V=110
        let nv12_blue_601 = [41u8, 41, 41, 41, 240, 110];
        let mut out = [0u8; 16];
        nv12_to_rgba8(&nv12_blue_601, 2, 2, ColorMatrix::Bt601, &mut out).unwrap();
        for px in out.chunks_exact(4) {
            assert!(px[0] <= 2 && px[1] <= 2 && px[2] >= 253 && px[3] == 255);
        }

        // BT.709 pure blue: Y=32, U=240, V=118
        let nv12_blue_709 = [32u8, 32, 32, 32, 240, 118];
        nv12_to_rgba8(&nv12_blue_709, 2, 2, ColorMatrix::Bt709, &mut out).unwrap();
        for px in out.chunks_exact(4) {
            assert!(px[0] <= 2 && px[1] <= 2 && px[2] >= 253 && px[3] == 255);
        }

        // Odd height rejected for NV12
        assert_eq!(
            nv12_to_rgba8(&nv12_blue_709, 2, 3, ColorMatrix::Bt709, &mut out),
            Err(UvcPipelineError::InvalidDimensions)
        );
    }
}
