// SPDX-License-Identifier: GPL-3.0-only
//! `SexDrive` NVMe Block-Driver Zero-Drop Live Hotswap State Capsule.
//!
//! Pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, pure-integer
//! (`+soft-float` safe), zero-dependency state preservation and deterministic
//! binary codec for live `sexdrive` `hotswap` upgrades.
//!
//! ## Safety & Integrity Guarantees
//! 1. **In-Flight DMA Barrier Drain**: [`export_drive_state`] and
//!    [`hydrate_drive_state`] strictly require `in_flight_io_count == 0`.
//!    Export is refused with [`DriveHotswapError::InFlightDmaActive`] while any
//!    NVMe DMA command remains in flight so hardware DMA can never write into
//!    reclaimed or swapped driver memory.
//! 2. **Strict NVMe Queue-Index Bounds**: Every preserved queue pair enforces
//!    `1 <= queue_depth <= MAX_QUEUE_DEPTH`, `sq_tail < queue_depth`,
//!    `sq_head < queue_depth`, `cq_head < queue_depth`, valid `phase_bit`, and
//!    unique `qid`s.
//! 3. **Pending TRIM & SMART Preservation**: Pending NVMe Dataset Management
//!    (TRIM/deallocate) LBA ranges are bounds-checked against namespace
//!    geometry (`start_lba + block_count <= total_lbas`), and SMART wear,
//!    temperature, and error counters are preserved verbatim.
//! 4. **FIPS 180-4 SHA-256 Integrity**: Every encoded capsule is framed with a
//!    versioned header and sealed with a trailing 32-byte SHA-256 digest
//!    verified in constant time before any fields are hydrated.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeSet;
use alloc::vec::Vec;

/// Capsule magic bytes (`SXDH` = SexDrive Hotswap).
pub const CAPSULE_MAGIC: [u8; 4] = *b"SXDH";
/// Binary capsule wire format version.
pub const CAPSULE_VERSION: u16 = 1;
/// FIPS 180-4 SHA-256 digest length in bytes.
pub const SHA256_LEN: usize = 32;
/// Fixed header length: `magic (4) + version (2) + reserved (2) + payload_len (4)`.
pub const HEADER_LEN: usize = 12;
/// Maximum number of NVMe queue pairs accepted in a capsule.
pub const MAX_QUEUE_PAIRS: usize = 256;
/// Maximum number of pending TRIM/discard ranges accepted in a capsule.
pub const MAX_TRIM_RANGES: usize = 4096;
/// Maximum NVMe queue depth (NVMe spec maximum is 65,536 entries).
pub const MAX_QUEUE_DEPTH: u32 = 65_536;
/// Maximum allowed LBA size in bytes (64 KiB).
pub const MAX_LBA_SIZE_BYTES: u32 = 65_536;
/// Minimum allowed LBA size in bytes (512 B).
pub const MIN_LBA_SIZE_BYTES: u32 = 512;
/// Maximum serialized capsule size (2 MiB) to prevent allocation abuse.
pub const MAX_CAPSULE_BYTES: usize = 2 * 1024 * 1024;

/// Errors returned during `sexdrive` hotswap capsule validation, export, or hydration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DriveHotswapError {
    /// Refused export/hydration because hardware NVMe DMA commands are still in flight.
    InFlightDmaActive { in_flight_io_count: u32 },
    /// Queue depth is zero or exceeds [`MAX_QUEUE_DEPTH`].
    InvalidQueueDepth { qid: u16, queue_depth: u32 },
    /// Submission queue tail index is `>= queue_depth`.
    SqTailOutOfBounds {
        qid: u16,
        sq_tail: u32,
        queue_depth: u32,
    },
    /// Submission queue head index is `>= queue_depth`.
    SqHeadOutOfBounds {
        qid: u16,
        sq_head: u32,
        queue_depth: u32,
    },
    /// Completion queue head index is `>= queue_depth`.
    CqHeadOutOfBounds {
        qid: u16,
        cq_head: u32,
        queue_depth: u32,
    },
    /// Duplicate NVMe queue pair ID encountered.
    DuplicateQueueId { qid: u16 },
    /// Raw phase bit byte in serialized stream was neither `0` nor `1`.
    InvalidPhaseBit { qid: u16, raw: u8 },
    /// Raw boolean byte in serialized stream was neither `0` nor `1`.
    InvalidBoolByte { raw: u8 },
    /// Namespace geometry is invalid (zero NSID, non-power-of-two LBA size, zero LBAs, or zero MDTS).
    InvalidNamespaceGeometry,
    /// Pending TRIM range has zero blocks or extends past `namespace.total_lbas`.
    InvalidTrimRange { start_lba: u64, block_count: u32 },
    /// SMART percentage field out of valid `0..=100` range.
    InvalidSmartCounter,
    /// Capsule exceeds [`MAX_QUEUE_PAIRS`].
    TooManyQueuePairs { count: usize, max: usize },
    /// Capsule exceeds [`MAX_TRIM_RANGES`].
    TooManyTrimRanges { count: usize, max: usize },
    /// Capsule magic bytes did not match [`CAPSULE_MAGIC`].
    InvalidMagic,
    /// Capsule wire format version is unsupported.
    UnsupportedVersion { found: u16, expected: u16 },
    /// Reserved header field was non-zero.
    NonZeroReservedHeader,
    /// Serialized capsule is shorter than required.
    TruncatedPayload,
    /// Serialized capsule contains unexpected trailing bytes.
    TrailingBytes { extra: usize },
    /// Serialized capsule exceeds [`MAX_CAPSULE_BYTES`].
    CapsuleTooLarge { size: usize, max: usize },
    /// FIPS 180-4 SHA-256 integrity verification failed (tampered or corrupted capsule).
    IntegrityCheckFailed,
}

/// Preserved NVMe namespace geometry required to resume LBA addressing safely.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamespaceGeometry {
    /// NVMe Namespace Identifier (NSID, must be `>= 1`).
    pub nsid: u32,
    /// Logical block size in bytes (power of two, `512..=65536`).
    pub lba_size_bytes: u32,
    /// Total logical block count (`>= 1`).
    pub total_lbas: u64,
    /// Maximum data transfer size in logical blocks (`>= 1`).
    pub max_transfer_blocks: u32,
    /// Whether volatile write cache was enabled prior to hotswap.
    pub write_cache_enabled: bool,
}

/// Preserved NVMe Submission/Completion Queue pair state across a live `hotswap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedNvmeQueuePair {
    /// Queue identifier (`0` = Admin Queue, `1..=N` = I/O Queue Pair).
    pub qid: u16,
    /// Number of entries in both SQ and CQ (`1..=MAX_QUEUE_DEPTH`).
    pub queue_depth: u32,
    /// Submission Queue tail doorbell index (`< queue_depth`).
    pub sq_tail: u32,
    /// Submission Queue last observed head index (`< queue_depth`).
    pub sq_head: u32,
    /// Completion Queue head doorbell index (`< queue_depth`).
    pub cq_head: u32,
    /// Expected NVMe Completion Queue phase tag bit (`false` = 0, `true` = 1).
    pub phase_bit: bool,
    /// Physical DMA base address of the Submission Queue ring.
    pub sq_base_phys: u64,
    /// Physical DMA base address of the Completion Queue ring.
    pub cq_base_phys: u64,
    /// MSI-X interrupt vector assigned to this queue pair.
    pub irq_vector: u16,
}

/// Preserved pending NVMe Dataset Management (TRIM/discard) LBA range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedTrimRange {
    /// Starting Logical Block Address.
    pub start_lba: u64,
    /// Number of logical blocks to deallocate (`>= 1`).
    pub block_count: u32,
    /// NVMe Dataset Management context attributes word.
    pub dataset_attributes: u32,
}

/// Preserved NVMe SMART / Health Information counters (pure integer representation).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreservedSmartCounters {
    /// Composite controller temperature in Kelvin (e.g., `310` K = 37 C).
    pub temperature_kelvin: u16,
    /// Normalized remaining spare capacity percentage (`0..=100`).
    pub available_spare_pct: u8,
    /// Normalized spare capacity warning threshold (`0..=100`).
    pub available_spare_threshold_pct: u8,
    /// Vendor-estimated NVM subsystem wear percentage used (`0..=255` per NVMe spec).
    pub percentage_used: u8,
    /// NVMe SMART critical warning bitmask.
    pub critical_warning_flags: u8,
    /// Count of 512,000-byte data units read.
    pub data_units_read: u64,
    /// Count of 512,000-byte data units written.
    pub data_units_written: u64,
    /// Total host read commands completed.
    pub host_read_commands: u64,
    /// Total host write commands completed.
    pub host_write_commands: u64,
    /// Media and data integrity error counter.
    pub media_errors: u64,
    /// Number of SMART error information log entries.
    pub error_log_entries: u64,
    /// Total controller power cycles.
    pub power_cycles: u64,
    /// Total controller power-on hours.
    pub power_on_hours: u64,
    /// Total unsafe shutdown events.
    pub unsafe_shutdowns: u64,
}

/// Complete `SexDrive` NVMe block-driver zero-drop live hotswap state capsule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriveHotswapCapsule {
    /// Monotonic hotswap generation counter.
    pub generation: u64,
    /// Monotonic kernel timestamp (nanoseconds) when DMA drain completed.
    pub timestamp_ns: u64,
    /// NVMe controller identifier.
    pub controller_id: u16,
    /// Number of in-flight NVMe DMA commands; MUST be `0` for export or hydration.
    pub in_flight_io_count: u32,
    /// Active NVMe namespace geometry.
    pub namespace: NamespaceGeometry,
    /// Preserved NVMe Admin + I/O queue pairs.
    pub queue_pairs: Vec<PreservedNvmeQueuePair>,
    /// Preserved pending TRIM/discard LBA ranges deferred across the swap.
    pub pending_trims: Vec<PreservedTrimRange>,
    /// Preserved SMART wear, temperature, and error counters.
    pub smart: PreservedSmartCounters,
}

impl DriveHotswapCapsule {
    /// Validates all safety invariants on this capsule without serializing.
    pub fn validate(&self) -> Result<(), DriveHotswapError> {
        validate_capsule(self)
    }

    /// Exports this capsule into a SHA-256-sealed deterministic binary buffer.
    pub fn export(&self) -> Result<Vec<u8>, DriveHotswapError> {
        export_drive_state(self)
    }

    /// Hydrates and verifies a capsule from a SHA-256-sealed binary buffer.
    pub fn hydrate(bytes: &[u8]) -> Result<Self, DriveHotswapError> {
        hydrate_drive_state(bytes)
    }
}

/// Validates all DMA-drain, queue-index, namespace, TRIM, and SMART invariants.
pub fn validate_capsule(capsule: &DriveHotswapCapsule) -> Result<(), DriveHotswapError> {
    // 1. In-Flight DMA Barrier Drain enforcement.
    if capsule.in_flight_io_count != 0 {
        return Err(DriveHotswapError::InFlightDmaActive {
            in_flight_io_count: capsule.in_flight_io_count,
        });
    }

    // 2. Namespace geometry validation.
    let ns = &capsule.namespace;
    if ns.nsid == 0
        || ns.total_lbas == 0
        || ns.max_transfer_blocks == 0
        || ns.lba_size_bytes < MIN_LBA_SIZE_BYTES
        || ns.lba_size_bytes > MAX_LBA_SIZE_BYTES
        || !ns.lba_size_bytes.is_power_of_two()
    {
        return Err(DriveHotswapError::InvalidNamespaceGeometry);
    }

    // 3. Queue pair cardinality, uniqueness, depth, and strict index bounds.
    if capsule.queue_pairs.len() > MAX_QUEUE_PAIRS {
        return Err(DriveHotswapError::TooManyQueuePairs {
            count: capsule.queue_pairs.len(),
            max: MAX_QUEUE_PAIRS,
        });
    }
    let mut seen_qids = BTreeSet::new();
    for qp in &capsule.queue_pairs {
        if !seen_qids.insert(qp.qid) {
            return Err(DriveHotswapError::DuplicateQueueId { qid: qp.qid });
        }
        if qp.queue_depth == 0 || qp.queue_depth > MAX_QUEUE_DEPTH {
            return Err(DriveHotswapError::InvalidQueueDepth {
                qid: qp.qid,
                queue_depth: qp.queue_depth,
            });
        }
        if qp.sq_tail >= qp.queue_depth {
            return Err(DriveHotswapError::SqTailOutOfBounds {
                qid: qp.qid,
                sq_tail: qp.sq_tail,
                queue_depth: qp.queue_depth,
            });
        }
        if qp.sq_head >= qp.queue_depth {
            return Err(DriveHotswapError::SqHeadOutOfBounds {
                qid: qp.qid,
                sq_head: qp.sq_head,
                queue_depth: qp.queue_depth,
            });
        }
        if qp.cq_head >= qp.queue_depth {
            return Err(DriveHotswapError::CqHeadOutOfBounds {
                qid: qp.qid,
                cq_head: qp.cq_head,
                queue_depth: qp.queue_depth,
            });
        }
    }

    // 4. Pending TRIM/discard range bounds checks against namespace total_lbas.
    if capsule.pending_trims.len() > MAX_TRIM_RANGES {
        return Err(DriveHotswapError::TooManyTrimRanges {
            count: capsule.pending_trims.len(),
            max: MAX_TRIM_RANGES,
        });
    }
    for trim in &capsule.pending_trims {
        if trim.block_count == 0 {
            return Err(DriveHotswapError::InvalidTrimRange {
                start_lba: trim.start_lba,
                block_count: trim.block_count,
            });
        }
        let end_lba = trim
            .start_lba
            .checked_add(u64::from(trim.block_count))
            .ok_or(DriveHotswapError::InvalidTrimRange {
                start_lba: trim.start_lba,
                block_count: trim.block_count,
            })?;
        if end_lba > ns.total_lbas {
            return Err(DriveHotswapError::InvalidTrimRange {
                start_lba: trim.start_lba,
                block_count: trim.block_count,
            });
        }
    }

    // 5. SMART percentage sanity checks.
    if capsule.smart.available_spare_pct > 100 || capsule.smart.available_spare_threshold_pct > 100
    {
        return Err(DriveHotswapError::InvalidSmartCounter);
    }

    Ok(())
}

/// Validates and exports a `DriveHotswapCapsule` into a deterministic binary blob
/// sealed with a trailing FIPS 180-4 SHA-256 digest.
///
/// Refuses export with [`DriveHotswapError::InFlightDmaActive`] if
/// `capsule.in_flight_io_count != 0`.
pub fn export_drive_state(capsule: &DriveHotswapCapsule) -> Result<Vec<u8>, DriveHotswapError> {
    validate_capsule(capsule)?;

    let mut body = Vec::new();
    // Core metadata
    push_u64(&mut body, capsule.generation);
    push_u64(&mut body, capsule.timestamp_ns);
    push_u16(&mut body, capsule.controller_id);
    push_u32(&mut body, capsule.in_flight_io_count);

    // Namespace geometry
    push_u32(&mut body, capsule.namespace.nsid);
    push_u32(&mut body, capsule.namespace.lba_size_bytes);
    push_u64(&mut body, capsule.namespace.total_lbas);
    push_u32(&mut body, capsule.namespace.max_transfer_blocks);
    push_u8(&mut body, u8::from(capsule.namespace.write_cache_enabled));

    // SMART counters
    let s = &capsule.smart;
    push_u16(&mut body, s.temperature_kelvin);
    push_u8(&mut body, s.available_spare_pct);
    push_u8(&mut body, s.available_spare_threshold_pct);
    push_u8(&mut body, s.percentage_used);
    push_u8(&mut body, s.critical_warning_flags);
    push_u64(&mut body, s.data_units_read);
    push_u64(&mut body, s.data_units_written);
    push_u64(&mut body, s.host_read_commands);
    push_u64(&mut body, s.host_write_commands);
    push_u64(&mut body, s.media_errors);
    push_u64(&mut body, s.error_log_entries);
    push_u64(&mut body, s.power_cycles);
    push_u64(&mut body, s.power_on_hours);
    push_u64(&mut body, s.unsafe_shutdowns);

    // Queue pairs
    let qp_count = u32::try_from(capsule.queue_pairs.len()).map_err(|_| {
        DriveHotswapError::TooManyQueuePairs {
            count: capsule.queue_pairs.len(),
            max: MAX_QUEUE_PAIRS,
        }
    })?;
    push_u32(&mut body, qp_count);
    for qp in &capsule.queue_pairs {
        push_u16(&mut body, qp.qid);
        push_u32(&mut body, qp.queue_depth);
        push_u32(&mut body, qp.sq_tail);
        push_u32(&mut body, qp.sq_head);
        push_u32(&mut body, qp.cq_head);
        push_u8(&mut body, u8::from(qp.phase_bit));
        push_u64(&mut body, qp.sq_base_phys);
        push_u64(&mut body, qp.cq_base_phys);
        push_u16(&mut body, qp.irq_vector);
    }

    // Pending TRIM ranges
    let trim_count = u32::try_from(capsule.pending_trims.len()).map_err(|_| {
        DriveHotswapError::TooManyTrimRanges {
            count: capsule.pending_trims.len(),
            max: MAX_TRIM_RANGES,
        }
    })?;
    push_u32(&mut body, trim_count);
    for trim in &capsule.pending_trims {
        push_u64(&mut body, trim.start_lba);
        push_u32(&mut body, trim.block_count);
        push_u32(&mut body, trim.dataset_attributes);
    }

    let total_size = HEADER_LEN
        .checked_add(body.len())
        .and_then(|n| n.checked_add(SHA256_LEN))
        .ok_or(DriveHotswapError::CapsuleTooLarge {
            size: usize::MAX,
            max: MAX_CAPSULE_BYTES,
        })?;
    if total_size > MAX_CAPSULE_BYTES {
        return Err(DriveHotswapError::CapsuleTooLarge {
            size: total_size,
            max: MAX_CAPSULE_BYTES,
        });
    }

    let payload_len = u32::try_from(body.len()).map_err(|_| DriveHotswapError::CapsuleTooLarge {
        size: total_size,
        max: MAX_CAPSULE_BYTES,
    })?;

    let mut out = Vec::with_capacity(total_size);
    out.extend_from_slice(&CAPSULE_MAGIC);
    push_u16(&mut out, CAPSULE_VERSION);
    push_u16(&mut out, 0u16); // reserved
    push_u32(&mut out, payload_len);
    out.extend_from_slice(&body);

    let digest = sha256(&out);
    out.extend_from_slice(&digest);
    Ok(out)
}

/// Verifies the FIPS 180-4 SHA-256 digest and hydrates a `DriveHotswapCapsule`
/// from a serialized binary blob, enforcing all DMA drain and queue bounds checks.
pub fn hydrate_drive_state(bytes: &[u8]) -> Result<DriveHotswapCapsule, DriveHotswapError> {
    if bytes.len() > MAX_CAPSULE_BYTES {
        return Err(DriveHotswapError::CapsuleTooLarge {
            size: bytes.len(),
            max: MAX_CAPSULE_BYTES,
        });
    }
    if bytes.len() < HEADER_LEN + SHA256_LEN {
        return Err(DriveHotswapError::TruncatedPayload);
    }

    let signed_len = bytes.len() - SHA256_LEN;
    let signed_slice = &bytes[..signed_len];
    let stored_digest = &bytes[signed_len..];

    // Check magic and version first, then verify SHA-256 before trusting payload.
    if signed_slice[0..4] != CAPSULE_MAGIC {
        return Err(DriveHotswapError::InvalidMagic);
    }
    let version = u16::from_le_bytes([signed_slice[4], signed_slice[5]]);
    if version != CAPSULE_VERSION {
        return Err(DriveHotswapError::UnsupportedVersion {
            found: version,
            expected: CAPSULE_VERSION,
        });
    }
    let reserved = u16::from_le_bytes([signed_slice[6], signed_slice[7]]);
    if reserved != 0 {
        return Err(DriveHotswapError::NonZeroReservedHeader);
    }

    let computed_digest = sha256(signed_slice);
    if !ct_eq_32(&computed_digest, stored_digest) {
        return Err(DriveHotswapError::IntegrityCheckFailed);
    }

    let declared_payload_len = u32::from_le_bytes([
        signed_slice[8],
        signed_slice[9],
        signed_slice[10],
        signed_slice[11],
    ]) as usize;
    let actual_payload_len = signed_len - HEADER_LEN;
    if actual_payload_len < declared_payload_len {
        return Err(DriveHotswapError::TruncatedPayload);
    }
    if actual_payload_len > declared_payload_len {
        return Err(DriveHotswapError::TrailingBytes {
            extra: actual_payload_len - declared_payload_len,
        });
    }

    let mut cur = Reader::new(&signed_slice[HEADER_LEN..]);

    let generation = cur.read_u64()?;
    let timestamp_ns = cur.read_u64()?;
    let controller_id = cur.read_u16()?;
    let in_flight_io_count = cur.read_u32()?;

    let nsid = cur.read_u32()?;
    let lba_size_bytes = cur.read_u32()?;
    let total_lbas = cur.read_u64()?;
    let max_transfer_blocks = cur.read_u32()?;
    let write_cache_enabled = cur.read_bool()?;
    let namespace = NamespaceGeometry {
        nsid,
        lba_size_bytes,
        total_lbas,
        max_transfer_blocks,
        write_cache_enabled,
    };

    let smart = PreservedSmartCounters {
        temperature_kelvin: cur.read_u16()?,
        available_spare_pct: cur.read_u8()?,
        available_spare_threshold_pct: cur.read_u8()?,
        percentage_used: cur.read_u8()?,
        critical_warning_flags: cur.read_u8()?,
        data_units_read: cur.read_u64()?,
        data_units_written: cur.read_u64()?,
        host_read_commands: cur.read_u64()?,
        host_write_commands: cur.read_u64()?,
        media_errors: cur.read_u64()?,
        error_log_entries: cur.read_u64()?,
        power_cycles: cur.read_u64()?,
        power_on_hours: cur.read_u64()?,
        unsafe_shutdowns: cur.read_u64()?,
    };

    let qp_count = cur.read_u32()? as usize;
    if qp_count > MAX_QUEUE_PAIRS {
        return Err(DriveHotswapError::TooManyQueuePairs {
            count: qp_count,
            max: MAX_QUEUE_PAIRS,
        });
    }
    let mut queue_pairs = Vec::with_capacity(qp_count);
    for _ in 0..qp_count {
        let qid = cur.read_u16()?;
        let queue_depth = cur.read_u32()?;
        let sq_tail = cur.read_u32()?;
        let sq_head = cur.read_u32()?;
        let cq_head = cur.read_u32()?;
        let raw_phase = cur.read_u8()?;
        let phase_bit = match raw_phase {
            0 => false,
            1 => true,
            raw => return Err(DriveHotswapError::InvalidPhaseBit { qid, raw }),
        };
        let sq_base_phys = cur.read_u64()?;
        let cq_base_phys = cur.read_u64()?;
        let irq_vector = cur.read_u16()?;
        queue_pairs.push(PreservedNvmeQueuePair {
            qid,
            queue_depth,
            sq_tail,
            sq_head,
            cq_head,
            phase_bit,
            sq_base_phys,
            cq_base_phys,
            irq_vector,
        });
    }

    let trim_count = cur.read_u32()? as usize;
    if trim_count > MAX_TRIM_RANGES {
        return Err(DriveHotswapError::TooManyTrimRanges {
            count: trim_count,
            max: MAX_TRIM_RANGES,
        });
    }
    let mut pending_trims = Vec::with_capacity(trim_count);
    for _ in 0..trim_count {
        let start_lba = cur.read_u64()?;
        let block_count = cur.read_u32()?;
        let dataset_attributes = cur.read_u32()?;
        pending_trims.push(PreservedTrimRange {
            start_lba,
            block_count,
            dataset_attributes,
        });
    }

    if cur.remaining() != 0 {
        return Err(DriveHotswapError::TrailingBytes {
            extra: cur.remaining(),
        });
    }

    let capsule = DriveHotswapCapsule {
        generation,
        timestamp_ns,
        controller_id,
        in_flight_io_count,
        namespace,
        queue_pairs,
        pending_trims,
        smart,
    };
    validate_capsule(&capsule)?;
    Ok(capsule)
}

// ---------------------------------------------------------------------------
// Little-endian binary codec helpers
// ---------------------------------------------------------------------------

#[inline]
fn push_u8(buf: &mut Vec<u8>, v: u8) {
    buf.push(v);
}

#[inline]
fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

#[inline]
fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

#[inline]
fn push_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], DriveHotswapError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(DriveHotswapError::TruncatedPayload)?;
        if end > self.data.len() {
            return Err(DriveHotswapError::TruncatedPayload);
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, DriveHotswapError> {
        Ok(self.take(1)?[0])
    }

    fn read_bool(&mut self) -> Result<bool, DriveHotswapError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            raw => Err(DriveHotswapError::InvalidBoolByte { raw }),
        }
    }

    fn read_u16(&mut self) -> Result<u16, DriveHotswapError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, DriveHotswapError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, DriveHotswapError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
}

// ---------------------------------------------------------------------------
// FIPS 180-4 SHA-256 (pure integer, no_std, zero dependencies)
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const SHA256_H0: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// Computes the FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; SHA256_LEN] {
    let mut state = SHA256_H0;
    let bit_len = (data.len() as u64).wrapping_mul(8);

    let mut chunks = data.chunks_exact(64);
    for chunk in &mut chunks {
        compress_block(&mut state, chunk);
    }

    let rem = chunks.remainder();
    let mut block = [0u8; 64];
    block[..rem.len()].copy_from_slice(rem);
    block[rem.len()] = 0x80;

    if rem.len() >= 56 {
        compress_block(&mut state, &block);
        block = [0u8; 64];
    }
    block[56..64].copy_from_slice(&bit_len.to_be_bytes());
    compress_block(&mut state, &block);

    let mut digest = [0u8; SHA256_LEN];
    for (i, word) in state.iter().enumerate() {
        digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

fn compress_block(state: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for (i, word) in w[..16].iter_mut().enumerate() {
        let base = i * 4;
        *word = u32::from_be_bytes([
            block[base],
            block[base + 1],
            block[base + 2],
            block[base + 3],
        ]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

#[inline]
fn ct_eq_32(a: &[u8; SHA256_LEN], b: &[u8]) -> bool {
    if b.len() != SHA256_LEN {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..SHA256_LEN {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_drained_capsule() -> DriveHotswapCapsule {
        DriveHotswapCapsule {
            generation: 42,
            timestamp_ns: 1_700_000_000_123_456,
            controller_id: 0x0001,
            in_flight_io_count: 0,
            namespace: NamespaceGeometry {
                nsid: 1,
                lba_size_bytes: 4096,
                total_lbas: 16_777_216, // 64 GiB @ 4 KiB
                max_transfer_blocks: 256,
                write_cache_enabled: true,
            },
            queue_pairs: vec![
                PreservedNvmeQueuePair {
                    qid: 0,
                    queue_depth: 64,
                    sq_tail: 17,
                    sq_head: 17,
                    cq_head: 17,
                    phase_bit: true,
                    sq_base_phys: 0x0000_0001_0000_0000,
                    cq_base_phys: 0x0000_0001_0000_4000,
                    irq_vector: 0,
                },
                PreservedNvmeQueuePair {
                    qid: 1,
                    queue_depth: 1024,
                    sq_tail: 511,
                    sq_head: 511,
                    cq_head: 511,
                    phase_bit: false,
                    sq_base_phys: 0x0000_0001_0001_0000,
                    cq_base_phys: 0x0000_0001_0002_0000,
                    irq_vector: 1,
                },
                PreservedNvmeQueuePair {
                    qid: 2,
                    queue_depth: 1024,
                    sq_tail: 1023,
                    sq_head: 1023,
                    cq_head: 0,
                    phase_bit: true,
                    sq_base_phys: 0x0000_0001_0003_0000,
                    cq_base_phys: 0x0000_0001_0004_0000,
                    irq_vector: 2,
                },
            ],
            pending_trims: vec![
                PreservedTrimRange {
                    start_lba: 1024,
                    block_count: 512,
                    dataset_attributes: 0x0000_0004,
                },
                PreservedTrimRange {
                    start_lba: 8_388_608,
                    block_count: 4096,
                    dataset_attributes: 0x0000_0000,
                },
            ],
            smart: PreservedSmartCounters {
                temperature_kelvin: 312, // 39 C
                available_spare_pct: 98,
                available_spare_threshold_pct: 10,
                percentage_used: 3,
                critical_warning_flags: 0,
                data_units_read: 987_654,
                data_units_written: 456_789,
                host_read_commands: 12_345_678,
                host_write_commands: 8_765_432,
                media_errors: 0,
                error_log_entries: 1,
                power_cycles: 27,
                power_on_hours: 1_420,
                unsafe_shutdowns: 2,
            },
        }
    }

    #[test]
    fn refuses_export_while_in_flight_dma_active() {
        let mut cap = sample_drained_capsule();
        cap.in_flight_io_count = 7;
        assert_eq!(
            export_drive_state(&cap),
            Err(DriveHotswapError::InFlightDmaActive {
                in_flight_io_count: 7
            })
        );

        cap.in_flight_io_count = 1;
        assert_eq!(
            cap.export(),
            Err(DriveHotswapError::InFlightDmaActive {
                in_flight_io_count: 1
            })
        );
    }

    #[test]
    fn clean_export_and_hydrate_after_dma_drain() {
        let cap = sample_drained_capsule();
        let bytes = export_drive_state(&cap).expect("drained capsule must export cleanly");
        assert!(bytes.len() > HEADER_LEN + SHA256_LEN);
        assert_eq!(&bytes[..4], &CAPSULE_MAGIC);

        let restored = hydrate_drive_state(&bytes).expect("sealed capsule must hydrate cleanly");
        assert_eq!(restored, cap);
        assert_eq!(restored.in_flight_io_count, 0);
    }

    #[test]
    fn preserves_nvme_sq_cq_indices_and_phase_bits_verbatim() {
        let cap = sample_drained_capsule();
        let bytes = export_drive_state(&cap).expect("export");
        let restored = hydrate_drive_state(&bytes).expect("hydrate");

        assert_eq!(restored.queue_pairs.len(), 3);
        assert_eq!(restored.queue_pairs[0].qid, 0);
        assert_eq!(restored.queue_pairs[0].sq_tail, 17);
        assert_eq!(restored.queue_pairs[0].cq_head, 17);
        assert!(restored.queue_pairs[0].phase_bit);

        assert_eq!(restored.queue_pairs[1].qid, 1);
        assert_eq!(restored.queue_pairs[1].sq_tail, 511);
        assert_eq!(restored.queue_pairs[1].cq_head, 511);
        assert!(!restored.queue_pairs[1].phase_bit);

        assert_eq!(restored.queue_pairs[2].qid, 2);
        assert_eq!(restored.queue_pairs[2].sq_tail, 1023);
        assert_eq!(restored.queue_pairs[2].cq_head, 0);
        assert!(restored.queue_pairs[2].phase_bit);
        assert_eq!(restored.queue_pairs[2].sq_base_phys, 0x0000_0001_0003_0000);
        assert_eq!(restored.queue_pairs[2].cq_base_phys, 0x0000_0001_0004_0000);
    }

    #[test]
    fn rejects_out_of_bounds_sq_tail_and_cq_head_and_invalid_depth() {
        let mut cap = sample_drained_capsule();
        cap.queue_pairs[1].sq_tail = cap.queue_pairs[1].queue_depth; // 1024 == depth -> OOB
        assert_eq!(
            export_drive_state(&cap),
            Err(DriveHotswapError::SqTailOutOfBounds {
                qid: 1,
                sq_tail: 1024,
                queue_depth: 1024,
            })
        );

        let mut cap2 = sample_drained_capsule();
        cap2.queue_pairs[0].cq_head = 64; // == depth 64 -> OOB
        assert_eq!(
            export_drive_state(&cap2),
            Err(DriveHotswapError::CqHeadOutOfBounds {
                qid: 0,
                cq_head: 64,
                queue_depth: 64,
            })
        );

        let mut cap3 = sample_drained_capsule();
        cap3.queue_pairs[0].sq_head = 99;
        assert_eq!(
            export_drive_state(&cap3),
            Err(DriveHotswapError::SqHeadOutOfBounds {
                qid: 0,
                sq_head: 99,
                queue_depth: 64,
            })
        );

        let mut cap4 = sample_drained_capsule();
        cap4.queue_pairs[0].queue_depth = 0;
        assert_eq!(
            export_drive_state(&cap4),
            Err(DriveHotswapError::InvalidQueueDepth {
                qid: 0,
                queue_depth: 0,
            })
        );
    }

    #[test]
    fn rejects_duplicate_queue_ids() {
        let mut cap = sample_drained_capsule();
        cap.queue_pairs[2].qid = cap.queue_pairs[1].qid;
        assert_eq!(
            export_drive_state(&cap),
            Err(DriveHotswapError::DuplicateQueueId { qid: 1 })
        );
    }

    #[test]
    fn preserves_pending_trim_ranges_and_smart_counters_and_rejects_oob_trim() {
        let cap = sample_drained_capsule();
        let bytes = export_drive_state(&cap).expect("export");
        let restored = hydrate_drive_state(&bytes).expect("hydrate");

        assert_eq!(restored.pending_trims, cap.pending_trims);
        assert_eq!(restored.smart, cap.smart);
        assert_eq!(restored.namespace, cap.namespace);

        // TRIM extending past total_lbas must be rejected
        let mut bad_trim = sample_drained_capsule();
        bad_trim.pending_trims.push(PreservedTrimRange {
            start_lba: bad_trim.namespace.total_lbas - 10,
            block_count: 11,
            dataset_attributes: 0,
        });
        assert_eq!(
            export_drive_state(&bad_trim),
            Err(DriveHotswapError::InvalidTrimRange {
                start_lba: bad_trim.namespace.total_lbas - 10,
                block_count: 11,
            })
        );
    }

    #[test]
    fn refuses_sha256_tampered_payload_or_digest() {
        let cap = sample_drained_capsule();
        let bytes = export_drive_state(&cap).expect("export");

        // Flip a bit in the payload
        let mut tampered_body = bytes.clone();
        tampered_body[HEADER_LEN + 8] ^= 0x01;
        assert_eq!(
            hydrate_drive_state(&tampered_body),
            Err(DriveHotswapError::IntegrityCheckFailed)
        );

        // Flip a bit in the trailing SHA-256 digest
        let mut tampered_digest = bytes.clone();
        let last = tampered_digest.len() - 1;
        tampered_digest[last] ^= 0x80;
        assert_eq!(
            hydrate_drive_state(&tampered_digest),
            Err(DriveHotswapError::IntegrityCheckFailed)
        );
    }

    #[test]
    fn refuses_forged_capsule_with_nonzero_in_flight_or_oob_queue_even_with_valid_sha256() {
        let cap = sample_drained_capsule();
        let mut bytes = export_drive_state(&cap).expect("export");

        // Mutate in_flight_io_count in payload (offset HEADER_LEN + 18..22) and re-sign SHA-256.
        let in_flight_off = HEADER_LEN + 8 + 8 + 2;
        bytes[in_flight_off..in_flight_off + 4].copy_from_slice(&3u32.to_le_bytes());
        let signed_len = bytes.len() - SHA256_LEN;
        let forged_digest = sha256(&bytes[..signed_len]);
        bytes[signed_len..].copy_from_slice(&forged_digest);

        assert_eq!(
            hydrate_drive_state(&bytes),
            Err(DriveHotswapError::InFlightDmaActive {
                in_flight_io_count: 3
            })
        );
    }

    #[test]
    fn rejects_invalid_magic_version_and_truncation() {
        let cap = sample_drained_capsule();
        let bytes = export_drive_state(&cap).expect("export");

        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert_eq!(
            hydrate_drive_state(&bad_magic),
            Err(DriveHotswapError::InvalidMagic)
        );

        let mut bad_ver = bytes.clone();
        bad_ver[4..6].copy_from_slice(&99u16.to_le_bytes());
        assert_eq!(
            hydrate_drive_state(&bad_ver),
            Err(DriveHotswapError::UnsupportedVersion {
                found: 99,
                expected: CAPSULE_VERSION,
            })
        );

        assert_eq!(
            hydrate_drive_state(&bytes[..HEADER_LEN + SHA256_LEN - 1]),
            Err(DriveHotswapError::TruncatedPayload)
        );
    }

    #[test]
    fn fips_180_4_sha256_matches_nist_vectors() {
        // SHA-256("") = e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
        assert_eq!(
            sha256(b""),
            [
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
                0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
                0x78, 0x52, 0xb8, 0x55,
            ]
        );

        // SHA-256("abc") = ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
        assert_eq!(
            sha256(b"abc"),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ]
        );
    }
}
