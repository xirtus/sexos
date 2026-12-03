// SPDX-License-Identifier: GPL-3.0-only
//! Background block checksum scrubber for `sexfiles` (ZFS/APFS-style silent
//! NVMe bit-rot detection and repair tracking).
//!
//! Zero-heap, `#![no_std]`, static-BSS-safe:
//! - Computes paired 64-bit FNV-1a and Castagnoli CRC32C block digests (96-bit
//!   combined integrity) without floating-point or dynamic allocation.
//! - Maintains a bounded manifest of up to [`MAX_TRACKED_BLOCKS`] (1024) block
//!   digests (`const fn new()`).
//! - Runs incremental scrub passes in caller-bounded slices (`max_blocks` and
//!   `max_us` wall-clock budget) so background scrubbing never starves foreground
//!   filesystem I/O.
//! - Tracks per-pass and lifetime [`ScrubReport`] counters
//!   (`{ scanned, healthy, corrupt, repaired }`).

/// Filesystem block size (4 KiB, matching `sexfs::BLOCK`).
pub const BLOCK_SIZE: usize = 4096;
/// Maximum number of blocks tracked in the in-memory scrub manifest.
pub const MAX_TRACKED_BLOCKS: usize = 1024;
/// Default maximum blocks inspected per background scrub time slice.
pub const DEFAULT_SLICE_BLOCKS: usize = 8;
/// Default maximum wall-clock duration (µs) per scrub time slice (2 ms).
pub const DEFAULT_SLICE_BUDGET_US: u64 = 2_000;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
/// Reflected Castagnoli CRC32C polynomial (`0x1EDC6F41` bit-reversed).
const CRC32C_POLY: u32 = 0x82f6_3b78;

const fn build_crc32c_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ CRC32C_POLY;
            } else {
                crc >>= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

static CRC32C_TABLE: [u32; 256] = build_crc32c_table();

/// Computes a 64-bit FNV-1a digest over `data`.
#[inline]
pub fn fnv1a_64(data: &[u8]) -> u64 {
    let mut h = FNV_OFFSET_BASIS;
    let mut i = 0;
    while i < data.len() {
        h ^= data[i] as u64;
        h = h.wrapping_mul(FNV_PRIME);
        i += 1;
    }
    h
}

/// Computes a Castagnoli CRC32C digest over `data`.
#[inline]
pub fn crc32c(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    let mut i = 0;
    while i < data.len() {
        let idx = ((crc ^ (data[i] as u32)) & 0xff) as usize;
        crc = (crc >> 8) ^ CRC32C_TABLE[idx];
        i += 1;
    }
    !crc
}

/// Paired 64-bit FNV-1a + 32-bit CRC32C digest for a single storage block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockDigest {
    pub fnv1a: u64,
    pub crc32c: u32,
}

impl BlockDigest {
    /// Computes both digests over `data`.
    #[inline]
    pub fn compute(data: &[u8]) -> Self {
        Self {
            fnv1a: fnv1a_64(data),
            crc32c: crc32c(data),
        }
    }

    /// Returns `true` iff both 64-bit FNV-1a and CRC32C digests match.
    #[inline]
    pub const fn matches(self, other: Self) -> bool {
        self.fnv1a == other.fnv1a && self.crc32c == other.crc32c
    }
}

/// Summary counters for a scrub pass or lifetime scrubber history.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScrubReport {
    pub scanned: u64,
    pub healthy: u64,
    pub corrupt: u64,
    pub repaired: u64,
}

/// Lifecycle state of [`BlockScrubber`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ScrubState {
    Idle = 0,
    Running = 1,
    Complete = 2,
}

/// Last observed integrity outcome for a tracked block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum BlockHealth {
    Unknown = 0,
    Healthy = 1,
    Corrupt = 2,
    Repaired = 3,
    Unreadable = 4,
}

/// Bounded execution budget for a single [`BlockScrubber::scrub_slice`] call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrubSliceBudget {
    pub max_blocks: usize,
    pub max_us: u64,
}

impl Default for ScrubSliceBudget {
    fn default() -> Self {
        Self {
            max_blocks: DEFAULT_SLICE_BLOCKS,
            max_us: DEFAULT_SLICE_BUDGET_US,
        }
    }
}

/// Per-slice outcome returned by [`BlockScrubber::scrub_slice`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScrubSliceResult {
    pub blocks_checked: usize,
    pub corrupt_found: usize,
    pub repaired_count: usize,
    pub elapsed_us: u64,
    pub pass_completed: bool,
}

#[derive(Clone, Copy)]
struct BlockRecord {
    valid: bool,
    block_id: u64,
    digest: BlockDigest,
    generation: u64,
    last_scrub_us: u64,
    health: BlockHealth,
}

impl BlockRecord {
    const EMPTY: Self = Self {
        valid: false,
        block_id: 0,
        digest: BlockDigest {
            fnv1a: 0,
            crc32c: 0,
        },
        generation: 0,
        last_scrub_us: 0,
        health: BlockHealth::Unknown,
    };
}

/// I/O and clock interface supplied by callers of [`BlockScrubber::scrub_slice`].
pub trait ScrubIo {
    /// Reads `block_id` into `buf`, returning the byte count read or `None` on I/O error.
    fn read_block(&mut self, block_id: u64, buf: &mut [u8]) -> Option<usize>;
    /// Attempts to repair a corrupt or unreadable block (e.g. from mirror/journal).
    /// Returns `true` if a repair was written so the scrubber should re-read and verify.
    fn repair_block(&mut self, block_id: u64, expected: BlockDigest) -> bool;
    /// Returns monotonic time in microseconds for slice budget enforcement.
    fn now_us(&mut self) -> u64;
}

/// Zero-heap, bounded background block checksum scrubber.
pub struct BlockScrubber {
    records: [BlockRecord; MAX_TRACKED_BLOCKS],
    tracked: usize,
    cursor: usize,
    passes_completed: u64,
    state: ScrubState,
    report: ScrubReport,
    lifetime: ScrubReport,
}

impl Default for BlockScrubber {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockScrubber {
    /// Creates an empty scrubber suitable for static BSS placement.
    pub const fn new() -> Self {
        Self {
            records: [BlockRecord::EMPTY; MAX_TRACKED_BLOCKS],
            tracked: 0,
            cursor: 0,
            passes_completed: 0,
            state: ScrubState::Idle,
            report: ScrubReport {
                scanned: 0,
                healthy: 0,
                corrupt: 0,
                repaired: 0,
            },
            lifetime: ScrubReport {
                scanned: 0,
                healthy: 0,
                corrupt: 0,
                repaired: 0,
            },
        }
    }

    fn find_slot(&self, block_id: u64) -> Option<usize> {
        let mut i = 0;
        while i < MAX_TRACKED_BLOCKS {
            if self.records[i].valid && self.records[i].block_id == block_id {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    fn find_free_slot(&self) -> Option<usize> {
        let mut i = 0;
        while i < MAX_TRACKED_BLOCKS {
            if !self.records[i].valid {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// Computes and records the expected digest for `block_id` on write.
    /// Updates an existing slot in place or allocates a free slot.
    pub fn record_write(
        &mut self,
        block_id: u64,
        data: &[u8],
        generation: u64,
    ) -> Result<BlockDigest, ()> {
        let digest = BlockDigest::compute(data);
        if let Some(idx) = self.find_slot(block_id) {
            self.records[idx].digest = digest;
            self.records[idx].generation = generation;
            self.records[idx].health = BlockHealth::Healthy;
            return Ok(digest);
        }
        let idx = self.find_free_slot().ok_or(())?;
        self.records[idx] = BlockRecord {
            valid: true,
            block_id,
            digest,
            generation,
            last_scrub_us: 0,
            health: BlockHealth::Healthy,
        };
        self.tracked += 1;
        Ok(digest)
    }

    /// Removes `block_id` from the scrub manifest (e.g. after block reclamation).
    pub fn remove_block(&mut self, block_id: u64) -> bool {
        if let Some(idx) = self.find_slot(block_id) {
            self.records[idx] = BlockRecord::EMPTY;
            self.tracked = self.tracked.saturating_sub(1);
            true
        } else {
            false
        }
    }

    /// Returns the expected digest for a tracked block.
    pub fn expected_digest(&self, block_id: u64) -> Option<BlockDigest> {
        let idx = self.find_slot(block_id)?;
        Some(self.records[idx].digest)
    }

    /// Returns the last recorded health state of `block_id`.
    pub fn block_health(&self, block_id: u64) -> Option<BlockHealth> {
        let idx = self.find_slot(block_id)?;
        Some(self.records[idx].health)
    }

    /// Starts a fresh full-volume scrub pass from slot 0.
    pub fn begin_pass(&mut self) {
        self.cursor = 0;
        self.report = ScrubReport::default();
        self.state = ScrubState::Running;
    }

    /// Executes one bounded scrub time slice using `io` and a caller-supplied
    /// `scratch` buffer (typically 4096 bytes) so zero heap allocation occurs.
    pub fn scrub_slice<I: ScrubIo>(
        &mut self,
        budget: ScrubSliceBudget,
        scratch: &mut [u8],
        io: &mut I,
    ) -> ScrubSliceResult {
        if self.state != ScrubState::Running {
            self.begin_pass();
        }

        let start_us = io.now_us();
        let mut result = ScrubSliceResult::default();
        let max_blocks = budget.max_blocks.max(1);

        while self.cursor < MAX_TRACKED_BLOCKS {
            let idx = self.cursor;
            if !self.records[idx].valid {
                self.cursor += 1;
                continue;
            }

            // Enforce block count and microsecond slice budgets (always check at
            // least one block so forward progress is guaranteed).
            if result.blocks_checked >= max_blocks {
                break;
            }
            if result.blocks_checked > 0 {
                let elapsed = io.now_us().saturating_sub(start_us);
                if elapsed >= budget.max_us {
                    break;
                }
            }

            let block_id = self.records[idx].block_id;
            let expected = self.records[idx].digest;
            let ts = io.now_us();

            self.report.scanned = self.report.scanned.saturating_add(1);
            self.lifetime.scanned = self.lifetime.scanned.saturating_add(1);
            result.blocks_checked += 1;
            self.records[idx].last_scrub_us = ts;

            let verified = match io.read_block(block_id, scratch) {
                Some(n) if n <= scratch.len() => {
                    let actual = BlockDigest::compute(&scratch[..n]);
                    actual.matches(expected)
                }
                _ => {
                    self.records[idx].health = BlockHealth::Unreadable;
                    false
                }
            };

            if verified {
                self.records[idx].health = BlockHealth::Healthy;
                self.report.healthy = self.report.healthy.saturating_add(1);
                self.lifetime.healthy = self.lifetime.healthy.saturating_add(1);
            } else {
                self.report.corrupt = self.report.corrupt.saturating_add(1);
                self.lifetime.corrupt = self.lifetime.corrupt.saturating_add(1);
                result.corrupt_found += 1;
                if self.records[idx].health != BlockHealth::Unreadable {
                    self.records[idx].health = BlockHealth::Corrupt;
                }

                if io.repair_block(block_id, expected) {
                    // Re-read and re-verify after repair to confirm integrity.
                    let re_ok = match io.read_block(block_id, scratch) {
                        Some(n) if n <= scratch.len() => {
                            BlockDigest::compute(&scratch[..n]).matches(expected)
                        }
                        _ => false,
                    };
                    if re_ok {
                        self.records[idx].health = BlockHealth::Repaired;
                        self.report.repaired = self.report.repaired.saturating_add(1);
                        self.lifetime.repaired = self.lifetime.repaired.saturating_add(1);
                        result.repaired_count += 1;
                    }
                }
            }

            self.cursor += 1;
        }

        // Advance past any trailing empty slots so pass completion is detected
        // immediately on the slice that scanned the last valid block.
        while self.cursor < MAX_TRACKED_BLOCKS && !self.records[self.cursor].valid {
            self.cursor += 1;
        }

        if self.cursor >= MAX_TRACKED_BLOCKS {
            self.state = ScrubState::Complete;
            self.passes_completed = self.passes_completed.saturating_add(1);
            result.pass_completed = true;
        }

        result.elapsed_us = io.now_us().saturating_sub(start_us);
        result
    }

    /// Returns the report for the current or most recently completed pass.
    #[inline]
    pub const fn report(&self) -> ScrubReport {
        self.report
    }

    /// Returns the cumulative lifetime scrub report across all passes.
    #[inline]
    pub const fn lifetime_report(&self) -> ScrubReport {
        self.lifetime
    }

    /// Returns the current scrubber lifecycle state.
    #[inline]
    pub const fn state(&self) -> ScrubState {
        self.state
    }

    /// Returns the number of full scrub passes completed.
    #[inline]
    pub const fn passes_completed(&self) -> u64 {
        self.passes_completed
    }

    /// Returns the number of currently tracked blocks.
    #[inline]
    pub const fn tracked_blocks(&self) -> usize {
        self.tracked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32c_and_fnv1a_known_vectors() {
        // Standard RFC 3720 / Castagnoli CRC32C check value for ASCII "123456789".
        assert_eq!(crc32c(b"123456789"), 0xe306_9283);
        // Standard 64-bit FNV-1a vector for empty slice and "foobar".
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
    }

    struct MockDisk<const N: usize, const B: usize> {
        base_id: u64,
        disk: [[u8; B]; N],
        mirror: [[u8; B]; N],
        allow_repair: bool,
        clock: u64,
        step_us: u64,
    }

    impl<const N: usize, const B: usize> ScrubIo for MockDisk<N, B> {
        fn read_block(&mut self, block_id: u64, buf: &mut [u8]) -> Option<usize> {
            let idx = (block_id - self.base_id) as usize;
            let src = &self.disk[idx];
            buf[..src.len()].copy_from_slice(src);
            Some(src.len())
        }

        fn repair_block(&mut self, block_id: u64, _expected: BlockDigest) -> bool {
            if !self.allow_repair {
                return false;
            }
            let idx = (block_id - self.base_id) as usize;
            self.disk[idx] = self.mirror[idx];
            true
        }

        fn now_us(&mut self) -> u64 {
            self.clock += self.step_us;
            self.clock
        }
    }

    #[test]
    fn detects_silent_bitrot_and_tracks_repair() {
        let mut scrubber = BlockScrubber::new();
        let mut io = MockDisk {
            base_id: 0,
            disk: [[0u8; 64]; 4],
            mirror: [[0u8; 64]; 4],
            allow_repair: true,
            clock: 1_000,
            step_us: 100,
        };

        for i in 0..4usize {
            for b in 0..64 {
                io.disk[i][b] = ((i * 31 + b) & 0xff) as u8;
            }
            io.mirror[i] = io.disk[i];
            scrubber.record_write(i as u64, &io.disk[i], 1).unwrap();
        }

        // Inject silent single-bit flip in block 1 (repairable from mirror)
        // and block 2 (mirror also corrupted -> unrepairable).
        io.disk[1][17] ^= 0x04;
        io.disk[2][42] ^= 0x80;
        io.mirror[2][42] ^= 0x80;

        let mut scratch = [0u8; 64];
        let res = scrubber.scrub_slice(
            ScrubSliceBudget {
                max_blocks: 8,
                max_us: 10_000,
            },
            &mut scratch,
            &mut io,
        );

        assert!(res.pass_completed);
        assert_eq!(res.blocks_checked, 4);
        assert_eq!(res.corrupt_found, 2);
        assert_eq!(res.repaired_count, 1);
        assert_eq!(
            scrubber.report(),
            ScrubReport {
                scanned: 4,
                healthy: 2,
                corrupt: 2,
                repaired: 1,
            }
        );
        assert_eq!(scrubber.block_health(0), Some(BlockHealth::Healthy));
        assert_eq!(scrubber.block_health(1), Some(BlockHealth::Repaired));
        assert_eq!(scrubber.block_health(2), Some(BlockHealth::Corrupt));
        assert_eq!(scrubber.block_health(3), Some(BlockHealth::Healthy));
        assert_eq!(scrubber.passes_completed(), 1);
        assert_eq!(scrubber.state(), ScrubState::Complete);
    }

    #[test]
    fn bounded_time_and_block_slices_complete_incrementally() {
        let mut scrubber = BlockScrubber::new();
        let mut io = MockDisk {
            base_id: 100,
            disk: [[0u8; 32]; 6],
            mirror: [[0u8; 32]; 6],
            allow_repair: false,
            clock: 0,
            step_us: 50,
        };
        for i in 0..6usize {
            io.disk[i].fill(i as u8 + 1);
            scrubber.record_write(100 + i as u64, &io.disk[i], 1).unwrap();
        }

        let mut scratch = [0u8; 32];

        // Slice 1: capped at max_blocks = 2.
        let r1 = scrubber.scrub_slice(
            ScrubSliceBudget {
                max_blocks: 2,
                max_us: 100_000,
            },
            &mut scratch,
            &mut io,
        );
        assert_eq!(r1.blocks_checked, 2);
        assert!(!r1.pass_completed);
        assert_eq!(scrubber.state(), ScrubState::Running);

        // Slice 2: capped by time budget (max_us = 200, each clock tick +150 us).
        io.step_us = 150;
        let r2 = scrubber.scrub_slice(
            ScrubSliceBudget {
                max_blocks: 16,
                max_us: 200,
            },
            &mut scratch,
            &mut io,
        );
        assert_eq!(r2.blocks_checked, 1);
        assert!(!r2.pass_completed);

        // Slice 3: finish remaining 3 blocks.
        io.step_us = 10;
        let r3 = scrubber.scrub_slice(
            ScrubSliceBudget {
                max_blocks: 16,
                max_us: 100_000,
            },
            &mut scratch,
            &mut io,
        );
        assert_eq!(r3.blocks_checked, 3);
        assert!(r3.pass_completed);
        assert_eq!(scrubber.report().scanned, 6);
        assert_eq!(scrubber.report().healthy, 6);
        assert_eq!(scrubber.passes_completed(), 1);
    }

    #[test]
    fn remove_block_clears_manifest_entry() {
        let mut scrubber = BlockScrubber::new();
        scrubber.record_write(7, b"hello", 1).unwrap();
        assert_eq!(scrubber.tracked_blocks(), 1);
        assert!(scrubber.expected_digest(7).is_some());
        assert!(scrubber.remove_block(7));
        assert_eq!(scrubber.tracked_blocks(), 0);
        assert!(scrubber.expected_digest(7).is_none());
        assert!(!scrubber.remove_block(7));
    }
}
