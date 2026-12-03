// SPDX-License-Identifier: GPL-3.0-only
//! SexNet X9 (`SXP9`) Multiplexed Stream Router.
//!
//! `#![no_std]` + `alloc` multiplexer managing up to [`MAX_X9_STREAMS`] (32)
//! concurrent X9 streams over a single Tether/TCP connection:
//! - **Credit-based flow control** per stream (`send_credits` / `recv_credits`)
//!   with round-robin fair scheduling to prevent head-of-line starvation.
//! - **Content-addressed `HashFetch` 32-entry LRU cache deduplication**:
//!   `HashChunk` payloads populate the 32-entry cache and subsequent `HashFetch`
//!   requests on any stream are answered locally without an upstream RTT.
//! - **Compound-frame demuxing**: validates canonical 32-byte `SXP9` headers
//!   (FNV-1a checksum + bounds) and demuxes `FLAG_COMPOUND` batches of 16-byte
//!   `OpHeader` records into per-stream operations.

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Maximum concurrent X9 streams multiplexed over one Tether/TCP connection.
pub const MAX_X9_STREAMS: usize = 32;
/// Number of content-addressed entries in the `HashFetch` deduplication cache.
pub const HASH_CACHE_CAPACITY: usize = 32;
/// Default initial credit window per stream (64 KiB).
pub const DEFAULT_STREAM_CREDITS: u32 = 64 * 1024;
/// Maximum credit window per stream (256 KiB).
pub const MAX_STREAM_CREDITS: u32 = 256 * 1024;
/// Maximum queued outbound bytes per stream before applying backpressure.
pub const MAX_STREAM_TX_QUEUE_BYTES: usize = 128 * 1024;
/// Maximum byte size of a single cached `HashChunk` entry (64 KiB).
pub const MAX_HASH_ENTRY_BYTES: usize = 64 * 1024;
/// Maximum operations allowed in one compound `SXP9` frame.
pub const MAX_COMPOUND_OPS: usize = 32;
/// Maximum `SXP9` frame payload accepted by the multiplexer (1 MiB).
pub const MAX_FRAME_PAYLOAD: usize = 1024 * 1024;

/// Canonical `SXP9` wire constants (bit-exact with `apps/tether/src/x9_proto.rs`).
pub const SXP_MAGIC: [u8; 4] = *b"SXP9";
pub const SXP_VERSION: u16 = 1;
pub const FRAME_HEADER_LEN: usize = 32;
pub const OP_HEADER_LEN: usize = 16;

pub const FLAG_COMPOUND: u16 = 1 << 0;
pub const FLAG_RESPONSE: u16 = 1 << 1;
pub const FLAG_PKU_HANDOFF: u16 = 1 << 2;
pub const FLAG_STREAM_PUSH: u16 = 1 << 3;
pub const FLAG_ENCRYPTED: u16 = 1 << 4;
pub const FLAG_COMPRESSED: u16 = 1 << 5;
pub const FLAGS_KNOWN_MASK: u16 = FLAG_COMPOUND
    | FLAG_RESPONSE
    | FLAG_PKU_HANDOFF
    | FLAG_STREAM_PUSH
    | FLAG_ENCRYPTED
    | FLAG_COMPRESSED;

pub const OP_ATTACH: u16 = 1;
pub const OP_WALK: u16 = 2;
pub const OP_MOUNT: u16 = 3;
pub const OP_READ: u16 = 4;
pub const OP_WRITE: u16 = 5;
pub const OP_STREAM_SUB: u16 = 6;
pub const OP_STREAM_DATA: u16 = 7;
pub const OP_CAP_GRANT: u16 = 8;
pub const OP_HASH_FETCH: u16 = 9;
pub const OP_HASH_CHUNK: u16 = 10;
pub const OP_CLUNK: u16 = 11;
pub const OP_STAT: u16 = 12;

const FNV1A64_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A64_PRIME: u64 = 0x0000_0100_0000_01b3;

/// 256-bit content-addressed digest for `HashFetch` / `HashChunk`.
pub type ContentHash = [u8; 32];

#[inline]
const fn fnv1a64_update(mut state: u64, bytes: &[u8]) -> u64 {
    let mut i = 0;
    while i < bytes.len() {
        state ^= bytes[i] as u64;
        state = state.wrapping_mul(FNV1A64_PRIME);
        i += 1;
    }
    state
}

/// Errors returned by [`X9Mux`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuxError {
    /// Stream ID 0 is reserved and cannot be opened as a user stream.
    InvalidStreamId,
    /// A stream with this ID is already open.
    DuplicateStream(u32),
    /// All 32 concurrent stream slots are occupied.
    TooManyStreams,
    /// Target stream ID is not currently open.
    UnknownStream(u32),
    /// Per-stream outbound queue byte limit would be exceeded.
    TxQueueFull,
    /// Inbound frame exceeded the stream's granted `recv_credits`.
    FlowControlViolation { stream_id: u32, needed: u32, available: u32 },
    /// Credit grant delta was zero or invalid.
    InvalidCreditGrant,
    /// Wire frame is truncated, has invalid magic/version/flags, or bad length.
    MalformedFrame,
    /// Wire frame FNV-1a checksum did not match.
    ChecksumMismatch,
    /// Compound frame had invalid op count, unknown opcode, or bad bounds.
    MalformedCompound,
    /// Cached `HashChunk` entry exceeded [`MAX_HASH_ENTRY_BYTES`].
    HashEntryTooLarge,
}

/// Parsed 32-byte `SXP9` frame header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WireFrameHeader {
    pub version: u16,
    pub flags: u16,
    pub seq: u32,
    pub stream_id: u32,
    pub payload_len: u32,
    pub fnv1a_checksum: u64,
}

impl WireFrameHeader {
    pub fn decode_and_verify(raw: &[u8]) -> Result<(Self, &[u8], usize), MuxError> {
        if raw.len() < FRAME_HEADER_LEN {
            return Err(MuxError::MalformedFrame);
        }
        if raw[0..4] != SXP_MAGIC {
            return Err(MuxError::MalformedFrame);
        }
        let version = u16::from_le_bytes([raw[4], raw[5]]);
        if version != SXP_VERSION {
            return Err(MuxError::MalformedFrame);
        }
        let flags = u16::from_le_bytes([raw[6], raw[7]]);
        if (flags & !FLAGS_KNOWN_MASK) != 0 {
            return Err(MuxError::MalformedFrame);
        }
        let seq = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
        let stream_id = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);
        let payload_len = u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]);
        let reserved = u32::from_le_bytes([raw[20], raw[21], raw[22], raw[23]]);
        if reserved != 0 || (payload_len as usize) > MAX_FRAME_PAYLOAD {
            return Err(MuxError::MalformedFrame);
        }
        let fnv1a_checksum = u64::from_le_bytes([
            raw[24], raw[25], raw[26], raw[27], raw[28], raw[29], raw[30], raw[31],
        ]);
        let total = FRAME_HEADER_LEN
            .checked_add(payload_len as usize)
            .ok_or(MuxError::MalformedFrame)?;
        if raw.len() < total {
            return Err(MuxError::MalformedFrame);
        }
        let payload = &raw[FRAME_HEADER_LEN..total];
        let h = fnv1a64_update(FNV1A64_OFFSET, &raw[0..24]);
        let actual = fnv1a64_update(h, payload);
        if actual != fnv1a_checksum {
            return Err(MuxError::ChecksumMismatch);
        }
        Ok((
            Self {
                version,
                flags,
                seq,
                stream_id,
                payload_len,
                fnv1a_checksum,
            },
            payload,
            total,
        ))
    }

    pub fn encode_frame(flags: u16, seq: u32, stream_id: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
        out.extend_from_slice(&SXP_MAGIC);
        out.extend_from_slice(&SXP_VERSION.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&stream_id.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        let h = fnv1a64_update(FNV1A64_OFFSET, &out[0..24]);
        let csum = fnv1a64_update(h, payload);
        out.extend_from_slice(&csum.to_le_bytes());
        out.extend_from_slice(payload);
        out
    }
}

/// One demuxed X9 operation extracted from either a single-op or compound frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DemuxedOp {
    pub stream_id: u32,
    pub seq: u32,
    pub opcode: u16,
    pub op_flags: u16,
    pub fid: u32,
    pub aux: u32,
    pub body: Vec<u8>,
}

/// A ready-to-transmit `SXP9` frame emitted by the fair scheduler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MuxTxFrame {
    pub stream_id: u32,
    pub seq: u32,
    pub flags: u16,
    pub wire_bytes: Vec<u8>,
}

/// Outcome of ingesting one inbound `SXP9` wire frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IngestOutcome {
    /// Operations that must be forwarded to the local service / upstream peer.
    pub forwarded_ops: Vec<DemuxedOp>,
    /// `HashChunk` responses synthesized directly from the 32-entry `HashCache`.
    pub local_responses: Vec<MuxTxFrame>,
    /// Total wire bytes consumed from the input buffer.
    pub bytes_consumed: usize,
}

/// Per-stream diagnostic snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamStats {
    pub stream_id: u32,
    pub send_credits: u32,
    pub recv_credits: u32,
    pub queued_tx_bytes: usize,
    pub tx_frames: u64,
    pub rx_frames: u64,
}

/// Multiplexer-wide telemetry counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MuxStats {
    pub active_streams: usize,
    pub total_rx_frames: u64,
    pub total_tx_frames: u64,
    pub compound_frames_demuxed: u64,
    pub compound_ops_demuxed: u64,
    pub hash_dedup_hits: u64,
    pub hash_dedup_misses: u64,
    pub hash_dedup_bytes_saved: u64,
    pub flow_control_stalls: u64,
}

#[derive(Clone, Debug)]
struct HashCacheEntry {
    hash: ContentHash,
    data: Vec<u8>,
    last_used: u64,
}

/// Fixed 32-entry LRU content-addressed cache for `HashFetch` deduplication.
#[derive(Clone, Debug)]
pub struct HashCache {
    entries: [Option<HashCacheEntry>; HASH_CACHE_CAPACITY],
    clock: u64,
    pub hits: u64,
    pub misses: u64,
}

impl Default for HashCache {
    fn default() -> Self {
        Self::new()
    }
}

impl HashCache {
    pub const fn new() -> Self {
        const NONE: Option<HashCacheEntry> = None;
        Self {
            entries: [NONE; HASH_CACHE_CAPACITY],
            clock: 0,
            hits: 0,
            misses: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.iter().filter(|e| e.is_some()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Inserts or refreshes a content-addressed chunk, evicting the LRU slot
    /// when all 32 entries are occupied.
    pub fn insert(&mut self, hash: ContentHash, data: &[u8]) -> Result<(), MuxError> {
        if data.len() > MAX_HASH_ENTRY_BYTES {
            return Err(MuxError::HashEntryTooLarge);
        }
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;

        // Update existing entry if present.
        for slot in self.entries.iter_mut() {
            if let Some(entry) = slot {
                if entry.hash == hash {
                    entry.data.clear();
                    entry.data.extend_from_slice(data);
                    entry.last_used = tick;
                    return Ok(());
                }
            }
        }

        // Fill first empty slot if available.
        for slot in self.entries.iter_mut() {
            if slot.is_none() {
                *slot = Some(HashCacheEntry {
                    hash,
                    data: data.to_vec(),
                    last_used: tick,
                });
                return Ok(());
            }
        }

        // Evict least-recently-used slot.
        let mut lru_idx = 0usize;
        let mut lru_tick = u64::MAX;
        for (idx, slot) in self.entries.iter().enumerate() {
            if let Some(entry) = slot {
                if entry.last_used < lru_tick {
                    lru_tick = entry.last_used;
                    lru_idx = idx;
                }
            }
        }
        self.entries[lru_idx] = Some(HashCacheEntry {
            hash,
            data: data.to_vec(),
            last_used: tick,
        });
        Ok(())
    }

    /// Looks up `hash` in the 32-entry cache, updating its LRU timestamp on hit.
    pub fn lookup(&mut self, hash: &ContentHash) -> Option<&[u8]> {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        for slot in self.entries.iter_mut() {
            if let Some(entry) = slot {
                if &entry.hash == hash {
                    entry.last_used = tick;
                    self.hits = self.hits.saturating_add(1);
                    return Some(entry.data.as_slice());
                }
            }
        }
        self.misses = self.misses.saturating_add(1);
        None
    }
}

#[derive(Clone, Debug)]
struct QueuedTx {
    flags: u16,
    payload: Vec<u8>,
    offset: usize,
    splittable: bool,
}

impl QueuedTx {
    fn remaining(&self) -> usize {
        self.payload.len().saturating_sub(self.offset)
    }
}

#[derive(Clone, Debug)]
struct StreamSlot {
    stream_id: u32,
    send_credits: u32,
    recv_credits: u32,
    max_credits: u32,
    tx_queue: VecDeque<QueuedTx>,
    queued_tx_bytes: usize,
    tx_frames: u64,
    rx_frames: u64,
}

impl StreamSlot {
    fn new(stream_id: u32, initial_credits: u32) -> Self {
        let capped = initial_credits.min(MAX_STREAM_CREDITS);
        Self {
            stream_id,
            send_credits: capped,
            recv_credits: capped,
            max_credits: MAX_STREAM_CREDITS,
            tx_queue: VecDeque::new(),
            queued_tx_bytes: 0,
            tx_frames: 0,
            rx_frames: 0,
        }
    }
}

/// Multiplexed X9 stream router supporting 32 concurrent streams, credit-based
/// flow control, 32-entry `HashFetch` cache deduplication, and compound-frame
/// demuxing.
#[derive(Clone, Debug)]
pub struct X9Mux {
    streams: [Option<StreamSlot>; MAX_X9_STREAMS],
    rr_cursor: usize,
    next_seq: u32,
    initial_credits: u32,
    hash_cache: HashCache,
    stats: MuxStats,
}

impl Default for X9Mux {
    fn default() -> Self {
        Self::new()
    }
}

impl X9Mux {
    /// Creates a new multiplexer with default per-stream credit windows.
    pub const fn new() -> Self {
        Self::with_initial_credits(DEFAULT_STREAM_CREDITS)
    }

    /// Creates a new multiplexer with a custom per-stream initial credit window.
    pub const fn with_initial_credits(initial_credits: u32) -> Self {
        const NONE: Option<StreamSlot> = None;
        let capped = if initial_credits > MAX_STREAM_CREDITS {
            MAX_STREAM_CREDITS
        } else {
            initial_credits
        };
        Self {
            streams: [NONE; MAX_X9_STREAMS],
            rr_cursor: 0,
            next_seq: 1,
            initial_credits: capped,
            hash_cache: HashCache::new(),
            stats: MuxStats {
                active_streams: 0,
                total_rx_frames: 0,
                total_tx_frames: 0,
                compound_frames_demuxed: 0,
                compound_ops_demuxed: 0,
                hash_dedup_hits: 0,
                hash_dedup_misses: 0,
                hash_dedup_bytes_saved: 0,
                flow_control_stalls: 0,
            },
        }
    }

    /// Returns a snapshot of multiplexer telemetry counters.
    pub fn stats(&self) -> MuxStats {
        let mut s = self.stats;
        s.active_streams = self.active_stream_count();
        s
    }

    /// Returns the number of currently open streams (0..=32).
    pub fn active_stream_count(&self) -> usize {
        self.streams.iter().filter(|s| s.is_some()).count()
    }

    /// Provides read access to the 32-entry content-addressed `HashCache`.
    pub fn hash_cache(&self) -> &HashCache {
        &self.hash_cache
    }

    /// Provides mutable access to the 32-entry content-addressed `HashCache`.
    pub fn hash_cache_mut(&mut self) -> &mut HashCache {
        &mut self.hash_cache
    }

    /// Opens a new concurrent X9 stream (`stream_id != 0`, up to 32 active).
    pub fn open_stream(&mut self, stream_id: u32) -> Result<(), MuxError> {
        if stream_id == 0 {
            return Err(MuxError::InvalidStreamId);
        }
        if self.find_slot_index(stream_id).is_some() {
            return Err(MuxError::DuplicateStream(stream_id));
        }
        for slot in self.streams.iter_mut() {
            if slot.is_none() {
                *slot = Some(StreamSlot::new(stream_id, self.initial_credits));
                return Ok(());
            }
        }
        Err(MuxError::TooManyStreams)
    }

    /// Closes an active stream and releases its slot and queued TX buffers.
    pub fn close_stream(&mut self, stream_id: u32) -> Result<(), MuxError> {
        let idx = self
            .find_slot_index(stream_id)
            .ok_or(MuxError::UnknownStream(stream_id))?;
        self.streams[idx] = None;
        Ok(())
    }

    /// Returns per-stream flow-control and queue diagnostics.
    pub fn stream_stats(&self, stream_id: u32) -> Option<StreamStats> {
        let idx = self.find_slot_index(stream_id)?;
        let s = self.streams[idx].as_ref()?;
        Some(StreamStats {
            stream_id: s.stream_id,
            send_credits: s.send_credits,
            recv_credits: s.recv_credits,
            queued_tx_bytes: s.queued_tx_bytes,
            tx_frames: s.tx_frames,
            rx_frames: s.rx_frames,
        })
    }

    /// Replenishes `send_credits` for `stream_id` when the peer advertises space.
    pub fn grant_send_credits(&mut self, stream_id: u32, delta: u32) -> Result<u32, MuxError> {
        if delta == 0 {
            return Err(MuxError::InvalidCreditGrant);
        }
        let idx = self
            .find_slot_index(stream_id)
            .ok_or(MuxError::UnknownStream(stream_id))?;
        let slot = self.streams[idx]
            .as_mut()
            .ok_or(MuxError::UnknownStream(stream_id))?;
        slot.send_credits = slot.send_credits.saturating_add(delta).min(slot.max_credits);
        Ok(slot.send_credits)
    }

    /// Marks `bytes` of received payload as consumed by the local application
    /// and replenishes `recv_credits`, returning the credit delta to advertise
    /// back to the peer.
    pub fn ack_recv_consumed(&mut self, stream_id: u32, bytes: u32) -> Result<u32, MuxError> {
        let idx = self
            .find_slot_index(stream_id)
            .ok_or(MuxError::UnknownStream(stream_id))?;
        let slot = self.streams[idx]
            .as_mut()
            .ok_or(MuxError::UnknownStream(stream_id))?;
        let before = slot.recv_credits;
        slot.recv_credits = slot.recv_credits.saturating_add(bytes).min(slot.max_credits);
        Ok(slot.recv_credits.saturating_sub(before))
    }

    /// Enqueues an outbound payload on `stream_id`.
    ///
    /// Set `splittable = true` for streaming data (`FLAG_STREAM_PUSH`) that can
    /// be chunked across available send credits; set `splittable = false` for
    /// atomic RPC / compound frames that must be sent intact once enough
    /// credits are available.
    pub fn enqueue_tx(
        &mut self,
        stream_id: u32,
        flags: u16,
        payload: &[u8],
        splittable: bool,
    ) -> Result<(), MuxError> {
        if (flags & !FLAGS_KNOWN_MASK) != 0 || payload.len() > MAX_FRAME_PAYLOAD {
            return Err(MuxError::MalformedFrame);
        }
        let idx = self
            .find_slot_index(stream_id)
            .ok_or(MuxError::UnknownStream(stream_id))?;
        let slot = self.streams[idx]
            .as_mut()
            .ok_or(MuxError::UnknownStream(stream_id))?;
        let next_queued = slot
            .queued_tx_bytes
            .checked_add(payload.len())
            .ok_or(MuxError::TxQueueFull)?;
        if next_queued > MAX_STREAM_TX_QUEUE_BYTES {
            return Err(MuxError::TxQueueFull);
        }
        slot.tx_queue.push_back(QueuedTx {
            flags,
            payload: payload.to_vec(),
            offset: 0,
            splittable,
        });
        slot.queued_tx_bytes = next_queued;
        Ok(())
    }

    /// Fair round-robin TX scheduler: selects the next eligible stream with
    /// queued data and sufficient `send_credits`, preventing head-of-line
    /// starvation when another stream is credit-exhausted or saturated.
    pub fn poll_next_tx(&mut self, max_payload_bytes: usize) -> Option<MuxTxFrame> {
        if max_payload_bytes == 0 {
            return None;
        }
        let mut saw_credit_stall = false;

        for step in 0..MAX_X9_STREAMS {
            let idx = (self.rr_cursor + step) % MAX_X9_STREAMS;
            let (stream_id, flags, chunk) = {
                let slot = match self.streams[idx].as_mut() {
                    Some(s) if !s.tx_queue.is_empty() => s,
                    _ => continue,
                };
                let front = slot.tx_queue.front()?;
                let rem = front.remaining();
                let avail = slot.send_credits as usize;

                if rem > 0 && avail == 0 {
                    saw_credit_stall = true;
                    continue;
                }
                if !front.splittable && (rem > avail || rem > max_payload_bytes) {
                    if rem > avail {
                        saw_credit_stall = true;
                    }
                    continue;
                }

                let send_len = if rem == 0 {
                    0
                } else if front.splittable {
                    rem.min(avail).min(max_payload_bytes)
                } else {
                    rem
                };

                let front_mut = slot.tx_queue.front_mut()?;
                let flags = front_mut.flags;
                let chunk = front_mut.payload[front_mut.offset..front_mut.offset + send_len].to_vec();
                front_mut.offset += send_len;
                let done = front_mut.remaining() == 0;
                if done {
                    slot.tx_queue.pop_front();
                }

                slot.send_credits = slot.send_credits.saturating_sub(send_len as u32);
                slot.queued_tx_bytes = slot.queued_tx_bytes.saturating_sub(send_len);
                slot.tx_frames = slot.tx_frames.saturating_add(1);
                (slot.stream_id, flags, chunk)
            };

            let seq = self.alloc_seq();
            let wire_bytes = WireFrameHeader::encode_frame(flags, seq, stream_id, &chunk);
            self.rr_cursor = (idx + 1) % MAX_X9_STREAMS;
            self.stats.total_tx_frames = self.stats.total_tx_frames.saturating_add(1);
            return Some(MuxTxFrame {
                stream_id,
                seq,
                flags,
                wire_bytes,
            });
        }

        if saw_credit_stall {
            self.stats.flow_control_stalls = self.stats.flow_control_stalls.saturating_add(1);
        }
        None
    }

    /// Ingests one inbound `SXP9` wire frame:
    /// 1. Validates header, bounds, and 64-bit FNV-1a checksum.
    /// 2. Enforces per-stream `recv_credits` flow control.
    /// 3. Demuxes `FLAG_COMPOUND` batches or single-op payloads.
    /// 4. Deduplicates `HashFetch` against the 32-entry `HashCache` and caches
    ///    inbound `HashChunk` payloads.
    pub fn ingest_raw_frame(&mut self, raw: &[u8]) -> Result<IngestOutcome, MuxError> {
        let (hdr, payload, consumed) = WireFrameHeader::decode_and_verify(raw)?;
        let idx = self
            .find_slot_index(hdr.stream_id)
            .ok_or(MuxError::UnknownStream(hdr.stream_id))?;

        // Enforce credit-based receive flow control before processing.
        {
            let slot = self.streams[idx]
                .as_mut()
                .ok_or(MuxError::UnknownStream(hdr.stream_id))?;
            if hdr.payload_len > slot.recv_credits {
                return Err(MuxError::FlowControlViolation {
                    stream_id: hdr.stream_id,
                    needed: hdr.payload_len,
                    available: slot.recv_credits,
                });
            }
            slot.recv_credits -= hdr.payload_len;
            slot.rx_frames = slot.rx_frames.saturating_add(1);
        }
        self.stats.total_rx_frames = self.stats.total_rx_frames.saturating_add(1);

        let mut outcome = IngestOutcome {
            forwarded_ops: Vec::new(),
            local_responses: Vec::new(),
            bytes_consumed: consumed,
        };

        if (hdr.flags & FLAG_COMPOUND) != 0 {
            let ops = parse_compound_ops(hdr.stream_id, hdr.seq, payload)?;
            self.stats.compound_frames_demuxed =
                self.stats.compound_frames_demuxed.saturating_add(1);
            self.stats.compound_ops_demuxed = self
                .stats
                .compound_ops_demuxed
                .saturating_add(ops.len() as u64);
            for op in ops {
                self.route_op(op, &mut outcome);
            }
        } else {
            let op = parse_single_op(hdr.stream_id, hdr.seq, payload)?;
            self.route_op(op, &mut outcome);
        }

        Ok(outcome)
    }

    fn route_op(&mut self, op: DemuxedOp, outcome: &mut IngestOutcome) {
        match op.opcode {
            OP_HASH_FETCH if op.body.len() == 32 => {
                let mut hash = [0u8; 32];
                hash.copy_from_slice(&op.body);
                if let Some(cached) = self.hash_cache.lookup(&hash) {
                    let cached_len = cached.len();
                    let mut resp_payload = Vec::with_capacity(OP_HEADER_LEN + 32 + cached_len);
                    let resp_body_len = (32 + cached_len) as u32;
                    // Build 16-byte OpHeader for HashChunk response.
                    resp_payload.extend_from_slice(&OP_HASH_CHUNK.to_le_bytes());
                    resp_payload.extend_from_slice(&0u16.to_le_bytes());
                    resp_payload.extend_from_slice(&op.fid.to_le_bytes());
                    resp_payload.extend_from_slice(&resp_body_len.to_le_bytes());
                    resp_payload.extend_from_slice(&op.aux.to_le_bytes());
                    resp_payload.extend_from_slice(&hash);
                    resp_payload.extend_from_slice(cached);

                    let seq = self.alloc_seq();
                    let wire_bytes = WireFrameHeader::encode_frame(
                        FLAG_RESPONSE,
                        seq,
                        op.stream_id,
                        &resp_payload,
                    );
                    self.stats.hash_dedup_hits = self.stats.hash_dedup_hits.saturating_add(1);
                    self.stats.hash_dedup_bytes_saved = self
                        .stats
                        .hash_dedup_bytes_saved
                        .saturating_add(cached_len as u64);
                    outcome.local_responses.push(MuxTxFrame {
                        stream_id: op.stream_id,
                        seq,
                        flags: FLAG_RESPONSE,
                        wire_bytes,
                    });
                } else {
                    self.stats.hash_dedup_misses = self.stats.hash_dedup_misses.saturating_add(1);
                    outcome.forwarded_ops.push(op);
                }
            }
            OP_HASH_CHUNK if op.body.len() >= 32 => {
                let mut hash = [0u8; 32];
                hash.copy_from_slice(&op.body[..32]);
                let _ = self.hash_cache.insert(hash, &op.body[32..]);
                outcome.forwarded_ops.push(op);
            }
            _ => {
                outcome.forwarded_ops.push(op);
            }
        }
    }

    #[inline]
    fn find_slot_index(&self, stream_id: u32) -> Option<usize> {
        self.streams
            .iter()
            .position(|s| matches!(s, Some(slot) if slot.stream_id == stream_id))
    }

    #[inline]
    fn alloc_seq(&mut self) -> u32 {
        let s = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        if self.next_seq == 0 {
            self.next_seq = 1;
        }
        s
    }
}

fn is_valid_opcode(opcode: u16) -> bool {
    (OP_ATTACH..=OP_STAT).contains(&opcode)
}

fn parse_single_op(stream_id: u32, seq: u32, payload: &[u8]) -> Result<DemuxedOp, MuxError> {
    if payload.len() < OP_HEADER_LEN {
        return Err(MuxError::MalformedFrame);
    }
    let opcode = u16::from_le_bytes([payload[0], payload[1]]);
    if !is_valid_opcode(opcode) {
        return Err(MuxError::MalformedFrame);
    }
    let op_flags = u16::from_le_bytes([payload[2], payload[3]]);
    let fid = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let body_len = u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]) as usize;
    let aux = u32::from_le_bytes([payload[12], payload[13], payload[14], payload[15]]);
    let total = OP_HEADER_LEN
        .checked_add(body_len)
        .ok_or(MuxError::MalformedFrame)?;
    if payload.len() != total {
        return Err(MuxError::MalformedFrame);
    }
    Ok(DemuxedOp {
        stream_id,
        seq,
        opcode,
        op_flags,
        fid,
        aux,
        body: payload[OP_HEADER_LEN..total].to_vec(),
    })
}

fn parse_compound_ops(stream_id: u32, seq: u32, payload: &[u8]) -> Result<Vec<DemuxedOp>, MuxError> {
    if payload.len() < 4 {
        return Err(MuxError::MalformedCompound);
    }
    let count = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
    if count == 0 || count > MAX_COMPOUND_OPS {
        return Err(MuxError::MalformedCompound);
    }
    let mut ops = Vec::with_capacity(count);
    let mut cursor = 4usize;
    for _ in 0..count {
        if payload.len().saturating_sub(cursor) < OP_HEADER_LEN {
            return Err(MuxError::MalformedCompound);
        }
        let hdr = &payload[cursor..cursor + OP_HEADER_LEN];
        let opcode = u16::from_le_bytes([hdr[0], hdr[1]]);
        if !is_valid_opcode(opcode) {
            return Err(MuxError::MalformedCompound);
        }
        let op_flags = u16::from_le_bytes([hdr[2], hdr[3]]);
        let fid = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let body_len = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
        let aux = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]);
        cursor = cursor
            .checked_add(OP_HEADER_LEN)
            .ok_or(MuxError::MalformedCompound)?;
        let body_end = cursor
            .checked_add(body_len)
            .ok_or(MuxError::MalformedCompound)?;
        if body_end > payload.len() {
            return Err(MuxError::MalformedCompound);
        }
        ops.push(DemuxedOp {
            stream_id,
            seq,
            opcode,
            op_flags,
            fid,
            aux,
            body: payload[cursor..body_end].to_vec(),
        });
        cursor = body_end;
    }
    if cursor != payload.len() {
        return Err(MuxError::MalformedCompound);
    }
    Ok(ops)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_op(opcode: u16, fid: u32, aux: u32, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(OP_HEADER_LEN + body.len());
        out.extend_from_slice(&opcode.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&fid.to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&aux.to_le_bytes());
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn manages_up_to_32_concurrent_streams() {
        let mut mux = X9Mux::new();
        assert_eq!(mux.open_stream(0), Err(MuxError::InvalidStreamId));

        for id in 1..=(MAX_X9_STREAMS as u32) {
            mux.open_stream(id).expect("open stream");
        }
        assert_eq!(mux.active_stream_count(), MAX_X9_STREAMS);
        assert_eq!(mux.open_stream(1), Err(MuxError::DuplicateStream(1)));
        assert_eq!(mux.open_stream(33), Err(MuxError::TooManyStreams));

        mux.close_stream(16).expect("close stream 16");
        assert_eq!(mux.active_stream_count(), 31);
        mux.open_stream(33).expect("reuse freed slot");
        assert_eq!(mux.active_stream_count(), MAX_X9_STREAMS);
    }

    #[test]
    fn credit_flow_control_prevents_hol_starvation() {
        // Small 16-byte initial credit window per stream.
        let mut mux = X9Mux::with_initial_credits(16);
        mux.open_stream(1).expect("open bulk");
        mux.open_stream(2).expect("open interactive");

        // Stream 1 queues 48 bytes (will exhaust its 16-byte credit after 1 chunk).
        mux.enqueue_tx(1, FLAG_STREAM_PUSH, &[0xAA; 48], true)
            .expect("enqueue bulk");
        // Stream 2 queues 2 small interactive messages.
        mux.enqueue_tx(2, 0, &[0xBB; 8], false).expect("enqueue ui 1");
        mux.enqueue_tx(2, 0, &[0xCC; 8], false).expect("enqueue ui 2");

        // Poll 1: Stream 1 sends 16 bytes (exhausts its credits).
        let f1 = mux.poll_next_tx(32).expect("f1");
        assert_eq!(f1.stream_id, 1);
        assert_eq!(mux.stream_stats(1).unwrap().send_credits, 0);

        // Poll 2 & 3: Stream 1 is credit-stalled, so Stream 2 makes full progress
        // without head-of-line blocking!
        let f2 = mux.poll_next_tx(32).expect("f2");
        assert_eq!(f2.stream_id, 2);
        let f3 = mux.poll_next_tx(32).expect("f3");
        assert_eq!(f3.stream_id, 2);

        // Poll 4: Stream 1 still has 32 bytes queued but 0 credits -> stalls cleanly.
        assert!(mux.poll_next_tx(32).is_none());
        assert!(mux.stats().flow_control_stalls >= 1);

        // Peer grants 32 credits to Stream 1 -> remaining data drains immediately.
        mux.grant_send_credits(1, 32).expect("grant credits");
        let f4 = mux.poll_next_tx(64).expect("f4");
        assert_eq!(f4.stream_id, 1);
        assert_eq!(mux.stream_stats(1).unwrap().queued_tx_bytes, 0);
    }

    #[test]
    fn inbound_recv_credit_violation_is_rejected() {
        let mut mux = X9Mux::with_initial_credits(32);
        mux.open_stream(5).expect("open");

        let big_op = encode_op(OP_WRITE, 1, 0, &[0x55; 40]); // 56 bytes > 32 credits
        let wire = WireFrameHeader::encode_frame(0, 1, 5, &big_op);
        assert_eq!(
            mux.ingest_raw_frame(&wire),
            Err(MuxError::FlowControlViolation {
                stream_id: 5,
                needed: 56,
                available: 32,
            })
        );
    }

    #[test]
    fn compound_frame_demux_and_hash_fetch_32_entry_cache_dedup() {
        let mut mux = X9Mux::new();
        mux.open_stream(1).expect("open stream 1");
        mux.open_stream(2).expect("open stream 2");

        let hash_a = [0x42u8; 32];
        let chunk_data = b"cached-content-addressed-blob-bytes";

        // 1. Stream 1 receives a HashChunk -> populates the 32-entry HashCache.
        let mut chunk_body = Vec::new();
        chunk_body.extend_from_slice(&hash_a);
        chunk_body.extend_from_slice(chunk_data);
        let chunk_op = encode_op(OP_HASH_CHUNK, 10, 0, &chunk_body);
        let chunk_frame = WireFrameHeader::encode_frame(FLAG_RESPONSE, 1, 1, &chunk_op);
        let res1 = mux.ingest_raw_frame(&chunk_frame).expect("ingest chunk");
        assert_eq!(res1.forwarded_ops.len(), 1);
        assert_eq!(mux.hash_cache().len(), 1);

        // 2. Stream 2 sends a compound frame containing:
        //    Walk + HashFetch(hash_a [HIT]) + HashFetch(hash_miss [MISS])
        let hash_miss = [0x99u8; 32];
        let mut compound_payload = Vec::new();
        compound_payload.extend_from_slice(&3u32.to_le_bytes());
        compound_payload.extend_from_slice(&encode_op(OP_WALK, 1, 2, b"/bin/silk"));
        compound_payload.extend_from_slice(&encode_op(OP_HASH_FETCH, 2, 77, &hash_a));
        compound_payload.extend_from_slice(&encode_op(OP_HASH_FETCH, 2, 78, &hash_miss));

        let compound_frame = WireFrameHeader::encode_frame(FLAG_COMPOUND, 2, 2, &compound_payload);
        let res2 = mux.ingest_raw_frame(&compound_frame).expect("demux compound");

        // Walk + missed HashFetch forwarded; cached HashFetch answered locally!
        assert_eq!(res2.forwarded_ops.len(), 2);
        assert_eq!(res2.forwarded_ops[0].opcode, OP_WALK);
        assert_eq!(res2.forwarded_ops[1].opcode, OP_HASH_FETCH);
        assert_eq!(res2.forwarded_ops[1].aux, 78);

        assert_eq!(res2.local_responses.len(), 1);
        let local = &res2.local_responses[0];
        assert_eq!(local.stream_id, 2);
        assert_eq!(local.flags, FLAG_RESPONSE);
        let (rhdr, rpayload, _) =
            WireFrameHeader::decode_and_verify(&local.wire_bytes).expect("valid local resp");
        assert_eq!(rhdr.stream_id, 2);
        let rop = parse_single_op(2, rhdr.seq, rpayload).expect("parse local HashChunk");
        assert_eq!(rop.opcode, OP_HASH_CHUNK);
        assert_eq!(rop.aux, 77);
        assert_eq!(&rop.body[..32], &hash_a);
        assert_eq!(&rop.body[32..], chunk_data);

        let st = mux.stats();
        assert_eq!(st.compound_frames_demuxed, 1);
        assert_eq!(st.compound_ops_demuxed, 3);
        assert_eq!(st.hash_dedup_hits, 1);
        assert_eq!(st.hash_dedup_misses, 1);
        assert_eq!(st.hash_dedup_bytes_saved, chunk_data.len() as u64);
    }

    #[test]
    fn hash_cache_evicts_lru_beyond_32_entries() {
        let mut cache = HashCache::new();
        for i in 0u8..32 {
            let mut h = [0u8; 32];
            h[0] = i;
            cache.insert(h, &[i; 8]).expect("insert");
        }
        assert_eq!(cache.len(), HASH_CACHE_CAPACITY);

        // Touch entry 0 so entry 1 becomes LRU.
        let mut h0 = [0u8; 32];
        h0[0] = 0;
        assert_eq!(cache.lookup(&h0), Some(&[0u8; 8][..]));

        // Insert 33rd entry -> entry 1 must be evicted, entry 0 retained.
        let mut h32 = [0u8; 32];
        h32[0] = 32;
        cache.insert(h32, &[32u8; 8]).expect("insert 33rd");
        assert_eq!(cache.len(), HASH_CACHE_CAPACITY);

        let mut h1 = [0u8; 32];
        h1[0] = 1;
        assert_eq!(cache.lookup(&h1), None);
        assert_eq!(cache.lookup(&h0), Some(&[0u8; 8][..]));
        assert_eq!(cache.lookup(&h32), Some(&[32u8; 8][..]));
    }
}
