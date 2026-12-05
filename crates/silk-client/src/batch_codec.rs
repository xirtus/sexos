// SPDX-License-Identifier: GPL-3.0-only
//! Pure `no_std` zero-allocation wire-frame IPC batch codec.
//!
//! Packs up to [`MAX_BATCH_FRAMES`] (16) heterogeneous IPC frames into a single
//! contiguous shared-memory page (typically 4096 bytes) with an IEEE CRC32
//! whole-batch integrity checksum and per-frame CRC32 validation.
//!
//! Decoding performs strict bounds checking and zero-copy slice iteration with
//! zero heap allocations and zero panics on truncated or corrupted inputs.

/// Batch wire-format magic (`"SLKB"` = Silk Batch).
pub const BATCH_MAGIC: u32 = 0x534C_4B42;

/// Current batch wire-format version.
pub const BATCH_VERSION: u16 = 1;

/// Maximum number of heterogeneous IPC frames packed into a single batch page.
pub const MAX_BATCH_FRAMES: usize = 16;

/// Standard shared-memory page size (4 KiB).
pub const SHM_PAGE_SIZE: usize = 4096;

/// Encoded batch header size in bytes.
pub const BATCH_HEADER_SIZE: usize = 24;

/// Encoded per-frame [`IpcMsgHeader`] size in bytes.
pub const MSG_HEADER_SIZE: usize = 24;

/// Batch codec error codes (no allocation, no panics).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecError {
    /// Destination buffer is too small for the batch header or next frame.
    BufferTooSmall,
    /// Batch already contains [`MAX_BATCH_FRAMES`] (16) frames.
    BatchFull,
    /// Input buffer is shorter than [`BATCH_HEADER_SIZE`].
    TruncatedHeader,
    /// Input buffer magic does not match [`BATCH_MAGIC`].
    InvalidMagic,
    /// Input buffer version does not match [`BATCH_VERSION`].
    UnsupportedVersion,
    /// Encoded frame count exceeds [`MAX_BATCH_FRAMES`].
    TooManyFrames,
    /// Encoded `total_bytes` or a frame header/payload extends past buffer bounds.
    TruncatedPayload,
    /// Whole-batch or per-frame CRC32 integrity check failed.
    ChecksumMismatch,
    /// Frame stream length does not match `total_bytes` in the batch header.
    TrailingBytes,
}

/// 24-byte `#[repr(C)]` IPC message frame header.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IpcMsgHeader {
    pub msg_id: u64,
    pub opcode: u16,
    pub flags: u16,
    pub cap_slot: u16,
    pub _reserved: u16,
    pub payload_len: u32,
    pub payload_crc32: u32,
}

impl IpcMsgHeader {
    pub const fn new(
        msg_id: u64,
        opcode: u16,
        flags: u16,
        cap_slot: u16,
        payload_len: u32,
        payload_crc32: u32,
    ) -> Self {
        Self {
            msg_id,
            opcode,
            flags,
            cap_slot,
            _reserved: 0,
            payload_len,
            payload_crc32,
        }
    }

    fn write_le(&self, dst: &mut [u8]) -> Result<(), CodecError> {
        if dst.len() < MSG_HEADER_SIZE {
            return Err(CodecError::BufferTooSmall);
        }
        dst[0..8].copy_from_slice(&self.msg_id.to_le_bytes());
        dst[8..10].copy_from_slice(&self.opcode.to_le_bytes());
        dst[10..12].copy_from_slice(&self.flags.to_le_bytes());
        dst[12..14].copy_from_slice(&self.cap_slot.to_le_bytes());
        dst[14..16].copy_from_slice(&self._reserved.to_le_bytes());
        dst[16..20].copy_from_slice(&self.payload_len.to_le_bytes());
        dst[20..24].copy_from_slice(&self.payload_crc32.to_le_bytes());
        Ok(())
    }

    fn read_le(src: &[u8]) -> Result<Self, CodecError> {
        if src.len() < MSG_HEADER_SIZE {
            return Err(CodecError::TruncatedPayload);
        }
        Ok(Self {
            msg_id: read_u64_le(src, 0)?,
            opcode: read_u16_le(src, 8)?,
            flags: read_u16_le(src, 10)?,
            cap_slot: read_u16_le(src, 12)?,
            _reserved: read_u16_le(src, 14)?,
            payload_len: read_u32_le(src, 16)?,
            payload_crc32: read_u32_le(src, 20)?,
        })
    }
}

/// Zero-copy decoded frame view borrowing directly from the shared-memory batch buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodedFrame<'a> {
    pub header: IpcMsgHeader,
    pub payload: &'a [u8],
}

/// Compile-time IEEE 802.3 CRC32 lookup table (polynomial `0xEDB88320`).
const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if (c & 1) != 0 {
                c = 0xEDB8_8320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
            bit += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// Compute IEEE 802.3 CRC32 over `data` (zero allocation, `no_std`).
#[inline]
pub fn crc32(data: &[u8]) -> u32 {
    crc32_update(0xFFFF_FFFF, data) ^ 0xFFFF_FFFF
}

/// Incremental IEEE 802.3 CRC32 update (pass `0xFFFF_FFFF` initially, XOR with `0xFFFF_FFFF` at end).
#[inline]
pub fn crc32_update(mut state: u32, data: &[u8]) -> u32 {
    for &b in data {
        let idx = ((state ^ (b as u32)) & 0xFF) as usize;
        state = (state >> 8) ^ CRC32_TABLE[idx];
    }
    state
}

/// Compute 32-bit FNV-1a hash (fast auxiliary integrity/tag hash, zero allocation).
#[inline]
pub fn fnv1a_32(data: &[u8]) -> u32 {
    let mut hash: u32 = 0x811C_9DC5;
    for &b in data {
        hash ^= b as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// Compute whole-batch CRC32 over header prefix `[0..12]` and body `[16..total_bytes]`.
fn batch_crc32(buf: &[u8], total_bytes: usize) -> Result<u32, CodecError> {
    let prefix = buf.get(0..12).ok_or(CodecError::TruncatedHeader)?;
    let body = buf
        .get(16..total_bytes)
        .ok_or(CodecError::TruncatedPayload)?;
    let state = crc32_update(0xFFFF_FFFF, prefix);
    let state = crc32_update(state, body);
    Ok(state ^ 0xFFFF_FFFF)
}

/// Zero-allocation encoder that packs up to 16 heterogeneous IPC frames into a single page.
pub struct BatchEncoder<'a> {
    buf: &'a mut [u8],
    batch_seq: u64,
    frame_count: usize,
    cursor: usize,
}

impl<'a> BatchEncoder<'a> {
    /// Initialize a new batch encoder writing into `buf` (must be at least [`BATCH_HEADER_SIZE`] bytes).
    pub fn new(buf: &'a mut [u8], batch_seq: u64) -> Result<Self, CodecError> {
        if buf.len() < BATCH_HEADER_SIZE {
            return Err(CodecError::BufferTooSmall);
        }
        Ok(Self {
            buf,
            batch_seq,
            frame_count: 0,
            cursor: BATCH_HEADER_SIZE,
        })
    }

    /// Number of frames currently encoded in this batch.
    #[inline]
    pub fn frame_count(&self) -> usize {
        self.frame_count
    }

    /// Current total encoded byte length (including the 24-byte batch header).
    #[inline]
    pub fn encoded_len(&self) -> usize {
        self.cursor
    }

    /// Remaining writable bytes in the backing buffer.
    #[inline]
    pub fn remaining_bytes(&self) -> usize {
        self.buf.len().saturating_sub(self.cursor)
    }

    /// Append a heterogeneous IPC frame to the batch.
    pub fn push_frame(
        &mut self,
        msg_id: u64,
        opcode: u16,
        flags: u16,
        cap_slot: u16,
        payload: &[u8],
    ) -> Result<(), CodecError> {
        if self.frame_count >= MAX_BATCH_FRAMES {
            return Err(CodecError::BatchFull);
        }
        let payload_len = u32::try_from(payload.len()).map_err(|_| CodecError::BufferTooSmall)?;
        let header_end = self
            .cursor
            .checked_add(MSG_HEADER_SIZE)
            .ok_or(CodecError::BufferTooSmall)?;
        let frame_end = header_end
            .checked_add(payload.len())
            .ok_or(CodecError::BufferTooSmall)?;
        if frame_end > self.buf.len() {
            return Err(CodecError::BufferTooSmall);
        }

        let header = IpcMsgHeader::new(
            msg_id,
            opcode,
            flags,
            cap_slot,
            payload_len,
            crc32(payload),
        );
        header.write_le(&mut self.buf[self.cursor..header_end])?;
        self.buf[header_end..frame_end].copy_from_slice(payload);

        self.cursor = frame_end;
        self.frame_count += 1;
        Ok(())
    }

    /// Finalize the batch header and write the whole-batch CRC32 checksum.
    /// Returns the total encoded byte length (`>= BATCH_HEADER_SIZE`).
    pub fn finish(self) -> usize {
        let total_bytes = self.cursor;
        self.buf[0..4].copy_from_slice(&BATCH_MAGIC.to_le_bytes());
        self.buf[4..6].copy_from_slice(&BATCH_VERSION.to_le_bytes());
        self.buf[6..8].copy_from_slice(&(self.frame_count as u16).to_le_bytes());
        self.buf[8..12].copy_from_slice(&(total_bytes as u32).to_le_bytes());
        self.buf[12..16].copy_from_slice(&0u32.to_le_bytes());
        self.buf[16..24].copy_from_slice(&self.batch_seq.to_le_bytes());

        let checksum = batch_crc32(self.buf, total_bytes).unwrap_or(0);
        self.buf[12..16].copy_from_slice(&checksum.to_le_bytes());
        total_bytes
    }
}

/// Zero-allocation, bounds-checked wire-frame batch decoder.
#[derive(Clone, Copy, Debug)]
pub struct BatchDecoder<'a> {
    buf: &'a [u8],
    batch_seq: u64,
    frame_count: usize,
    total_bytes: usize,
    checksum: u32,
}

impl<'a> BatchDecoder<'a> {
    /// Validate header, whole-batch CRC32, and all frame bounds/CRCs with zero allocations and zero panics.
    pub fn decode(buf: &'a [u8]) -> Result<Self, CodecError> {
        if buf.len() < BATCH_HEADER_SIZE {
            return Err(CodecError::TruncatedHeader);
        }

        let magic = read_u32_le(buf, 0)?;
        if magic != BATCH_MAGIC {
            return Err(CodecError::InvalidMagic);
        }
        let version = read_u16_le(buf, 4)?;
        if version != BATCH_VERSION {
            return Err(CodecError::UnsupportedVersion);
        }
        let frame_count = read_u16_le(buf, 6)? as usize;
        if frame_count > MAX_BATCH_FRAMES {
            return Err(CodecError::TooManyFrames);
        }
        let total_bytes = read_u32_le(buf, 8)? as usize;
        if total_bytes < BATCH_HEADER_SIZE || total_bytes > buf.len() {
            return Err(CodecError::TruncatedPayload);
        }
        let checksum = read_u32_le(buf, 12)?;
        let batch_seq = read_u64_le(buf, 16)?;

        let computed = batch_crc32(buf, total_bytes)?;
        if computed != checksum {
            return Err(CodecError::ChecksumMismatch);
        }

        // Pre-validate every frame's bounds and per-frame payload CRC32.
        let mut cursor = BATCH_HEADER_SIZE;
        for _ in 0..frame_count {
            let header_end = cursor
                .checked_add(MSG_HEADER_SIZE)
                .ok_or(CodecError::TruncatedPayload)?;
            if header_end > total_bytes {
                return Err(CodecError::TruncatedPayload);
            }
            let header = IpcMsgHeader::read_le(&buf[cursor..header_end])?;
            let payload_end = header_end
                .checked_add(header.payload_len as usize)
                .ok_or(CodecError::TruncatedPayload)?;
            if payload_end > total_bytes {
                return Err(CodecError::TruncatedPayload);
            }
            let payload = &buf[header_end..payload_end];
            if crc32(payload) != header.payload_crc32 {
                return Err(CodecError::ChecksumMismatch);
            }
            cursor = payload_end;
        }
        if cursor != total_bytes {
            return Err(CodecError::TrailingBytes);
        }

        Ok(Self {
            buf: &buf[..total_bytes],
            batch_seq,
            frame_count,
            total_bytes,
            checksum,
        })
    }

    #[inline]
    pub fn batch_seq(&self) -> u64 {
        self.batch_seq
    }

    #[inline]
    pub fn frame_count(&self) -> usize {
        self.frame_count
    }

    #[inline]
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[inline]
    pub fn checksum(&self) -> u32 {
        self.checksum
    }

    /// Return a zero-copy iterator over all validated [`DecodedFrame`] entries.
    #[inline]
    pub fn iter(&self) -> BatchFrameIter<'a> {
        BatchFrameIter {
            buf: self.buf,
            cursor: BATCH_HEADER_SIZE,
            remaining: self.frame_count,
        }
    }
}

/// Strict bounds-checked zero-copy iterator over decoded frames in a batch.
#[derive(Clone, Debug)]
pub struct BatchFrameIter<'a> {
    buf: &'a [u8],
    cursor: usize,
    remaining: usize,
}

impl<'a> Iterator for BatchFrameIter<'a> {
    type Item = DecodedFrame<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        let header_end = self.cursor.checked_add(MSG_HEADER_SIZE)?;
        let header_slice = self.buf.get(self.cursor..header_end)?;
        let header = IpcMsgHeader::read_le(header_slice).ok()?;
        let payload_end = header_end.checked_add(header.payload_len as usize)?;
        let payload = self.buf.get(header_end..payload_end)?;
        self.cursor = payload_end;
        self.remaining -= 1;
        Some(DecodedFrame { header, payload })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl<'a> ExactSizeIterator for BatchFrameIter<'a> {}

#[inline]
fn read_u16_le(buf: &[u8], off: usize) -> Result<u16, CodecError> {
    let slice = buf
        .get(off..off + 2)
        .ok_or(CodecError::TruncatedPayload)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> Result<u32, CodecError> {
    let slice = buf
        .get(off..off + 4)
        .ok_or(CodecError::TruncatedPayload)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_u64_le(buf: &[u8], off: usize) -> Result<u64, CodecError> {
    let slice = buf
        .get(off..off + 8)
        .ok_or(CodecError::TruncatedPayload)?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;

    #[test]
    fn header_layout_and_crc32_known_vector() {
        assert_eq!(size_of::<IpcMsgHeader>(), MSG_HEADER_SIZE);
        // Standard IEEE CRC32 test vector for "123456789" is 0xCBF43926.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        // Standard 32-bit FNV-1a vector for "" is 0x811c9dc5 and "a" is 0xe40c292c.
        assert_eq!(fnv1a_32(b""), 0x811C_9DC5);
        assert_eq!(fnv1a_32(b"a"), 0xE40C_292C);
    }

    #[test]
    fn round_trip_16_heterogeneous_frames_in_single_page() {
        let mut page = [0u8; SHM_PAGE_SIZE];
        let mut enc = BatchEncoder::new(&mut page, 42).unwrap();

        let payloads: [&[u8]; 16] = [
            b"",
            b"a",
            b"window.commit",
            &[0xDE, 0xAD, 0xBE, 0xEF],
            b"pointer.move:128,256",
            b"key.down:Enter",
            b"audio.submit",
            b"gpu.fence.signal",
            b"net.rx.packet",
            b"fs.read.complete",
            b"clipboard.paste",
            b"ime.preedit",
            b"drag.drop.offer",
            b"xdg.configure",
            b"vsync.tick",
            b"frame.done.16",
        ];

        for (i, p) in payloads.iter().enumerate() {
            enc.push_frame(1000 + i as u64, (i as u16) + 1, (i as u16) & 3, i as u16, p)
                .unwrap();
        }
        assert_eq!(enc.frame_count(), MAX_BATCH_FRAMES);

        // 17th frame must fail with BatchFull.
        assert_eq!(
            enc.push_frame(9999, 1, 0, 0, b"overflow"),
            Err(CodecError::BatchFull)
        );

        let total_len = enc.finish();
        assert!(total_len <= SHM_PAGE_SIZE);

        let dec = BatchDecoder::decode(&page[..total_len]).unwrap();
        assert_eq!(dec.batch_seq(), 42);
        assert_eq!(dec.frame_count(), 16);
        assert_eq!(dec.total_bytes(), total_len);

        let mut count = 0usize;
        for (i, frame) in dec.iter().enumerate() {
            assert_eq!(frame.header.msg_id, 1000 + i as u64);
            assert_eq!(frame.header.opcode, (i as u16) + 1);
            assert_eq!(frame.header.flags, (i as u16) & 3);
            assert_eq!(frame.header.cap_slot, i as u16);
            assert_eq!(frame.payload, payloads[i]);
            count += 1;
        }
        assert_eq!(count, 16);
    }

    #[test]
    fn empty_batch_round_trip() {
        let mut page = [0u8; 64];
        let enc = BatchEncoder::new(&mut page, 7).unwrap();
        let len = enc.finish();
        assert_eq!(len, BATCH_HEADER_SIZE);

        let dec = BatchDecoder::decode(&page[..len]).unwrap();
        assert_eq!(dec.batch_seq(), 7);
        assert_eq!(dec.frame_count(), 0);
        assert_eq!(dec.iter().count(), 0);
    }

    #[test]
    fn rejects_corrupted_and_truncated_buffers_without_panicking() {
        let mut page = [0u8; 512];
        let mut enc = BatchEncoder::new(&mut page, 99).unwrap();
        enc.push_frame(1, 0x10, 0, 1, b"first-frame").unwrap();
        enc.push_frame(2, 0x20, 1, 2, b"second-frame-payload").unwrap();
        let total = enc.finish();

        // Every possible truncation length 0..total must return an Err, never panic.
        for trunc in 0..total {
            let res = BatchDecoder::decode(&page[..trunc]);
            assert!(res.is_err(), "truncation at {trunc} should fail");
            if trunc < BATCH_HEADER_SIZE {
                assert_eq!(res.unwrap_err(), CodecError::TruncatedHeader);
            } else {
                assert_eq!(res.unwrap_err(), CodecError::TruncatedPayload);
            }
        }

        // Flip every single byte in the encoded batch and verify rejection.
        for idx in 0..total {
            let mut corrupted = [0u8; 512];
            corrupted[..total].copy_from_slice(&page[..total]);
            corrupted[idx] ^= 0x01;
            let res = BatchDecoder::decode(&corrupted[..total]);
            assert!(res.is_err(), "bit flip at byte {idx} must be rejected");
        }

        // Recompute batch CRC after tampering with frame_count > 16 -> TooManyFrames.
        let mut bad_count = [0u8; 512];
        bad_count[..total].copy_from_slice(&page[..total]);
        bad_count[6..8].copy_from_slice(&(17u16).to_le_bytes());
        let crc = batch_crc32(&bad_count, total).unwrap();
        bad_count[12..16].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            BatchDecoder::decode(&bad_count[..total]).unwrap_err(),
            CodecError::TooManyFrames
        );

        // Recompute batch CRC after tampering with payload byte (but not frame CRC) -> ChecksumMismatch.
        let mut bad_frame_crc = [0u8; 512];
        bad_frame_crc[..total].copy_from_slice(&page[..total]);
        bad_frame_crc[BATCH_HEADER_SIZE + MSG_HEADER_SIZE] ^= 0xFF;
        let crc = batch_crc32(&bad_frame_crc, total).unwrap();
        bad_frame_crc[12..16].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            BatchDecoder::decode(&bad_frame_crc[..total]).unwrap_err(),
            CodecError::ChecksumMismatch
        );

        // Buffer too small on encoder.
        let mut tiny = [0u8; 16];
        assert!(BatchEncoder::new(&mut tiny, 0).is_err());
        let mut small = [0u8; 40];
        let mut enc_small = BatchEncoder::new(&mut small, 0).unwrap();
        assert_eq!(
            enc_small.push_frame(1, 1, 0, 0, &[0u8; 32]),
            Err(CodecError::BufferTooSmall)
        );
    }

    #[test]
    fn rejects_invalid_magic_version_and_trailing_bytes() {
        let mut page = [0u8; 256];
        let mut enc = BatchEncoder::new(&mut page, 1).unwrap();
        enc.push_frame(10, 1, 0, 0, b"ok").unwrap();
        let total = enc.finish();

        // Bad magic
        let mut bad_magic = page;
        bad_magic[0] ^= 0xFF;
        assert_eq!(
            BatchDecoder::decode(&bad_magic[..total]).unwrap_err(),
            CodecError::InvalidMagic
        );

        // Bad version
        let mut bad_ver = page;
        bad_ver[4..6].copy_from_slice(&99u16.to_le_bytes());
        assert_eq!(
            BatchDecoder::decode(&bad_ver[..total]).unwrap_err(),
            CodecError::UnsupportedVersion
        );

        // Trailing bytes inside total_bytes with recomputed valid batch CRC -> TrailingBytes
        let mut trailing = page;
        let inflated = total + 4;
        trailing[8..12].copy_from_slice(&(inflated as u32).to_le_bytes());
        let crc = batch_crc32(&trailing, inflated).unwrap();
        trailing[12..16].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            BatchDecoder::decode(&trailing[..inflated]).unwrap_err(),
            CodecError::TrailingBytes
        );
    }

    #[test]
    fn zero_copy_decoded_slices_point_into_backing_page() {
        let mut page = [0u8; SHM_PAGE_SIZE];
        let mut enc = BatchEncoder::new(&mut page, 5).unwrap();
        enc.push_frame(1, 7, 0, 2, b"zero-copy-slice").unwrap();
        let total = enc.finish();

        let base = page.as_ptr() as usize;
        let end = base + total;
        let dec = BatchDecoder::decode(&page[..total]).unwrap();
        let frame = dec.iter().next().unwrap();
        let ptr = frame.payload.as_ptr() as usize;
        assert!(ptr >= base + BATCH_HEADER_SIZE + MSG_HEADER_SIZE);
        assert!(ptr + frame.payload.len() <= end);
        assert_eq!(frame.payload, b"zero-copy-slice");
    }
}
