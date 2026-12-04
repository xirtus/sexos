// SPDX-License-Identifier: GPL-3.0-only
//! Unified `#![no_std]` NVMe block-driver pipeline for `sexdrive`.
//!
//! Tracks active NVMe Submission/Completion Queue pairs, in-flight DMA command
//! counts, pending TRIM/discard LBA ranges, SMART counters, and namespace
//! geometry, and integrates [`hotswap_state`] for zero-drop live `hotswap`
//! upgrades gated by an In-Flight DMA Barrier Drain (`in_flight_io_count == 0`).

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

#[path = "hotswap_state.rs"]
pub mod hotswap_state;

use hotswap_state::{
    export_drive_state, hydrate_drive_state, DriveHotswapCapsule, DriveHotswapError,
    NamespaceGeometry, PreservedNvmeQueuePair, PreservedSmartCounters, PreservedTrimRange,
};

/// Errors returned by live [`NvmeDrivePipeline`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NvmePipelineError {
    /// Target queue pair ID was not found in the active controller table.
    UnknownQueueId { qid: u16 },
    /// Attempted to complete an I/O when no DMA commands were in flight.
    NoInFlightIo,
    /// Pending TRIM range failed namespace bounds validation.
    InvalidTrimRange { start_lba: u64, block_count: u32 },
    /// Hotswap state capsule export or hydration failed.
    Hotswap(DriveHotswapError),
}

impl From<DriveHotswapError> for NvmePipelineError {
    fn from(err: DriveHotswapError) -> Self {
        Self::Hotswap(err)
    }
}

/// Live `sexdrive` NVMe controller pipeline state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NvmeDrivePipeline {
    /// Monotonic hotswap generation counter.
    pub generation: u64,
    /// NVMe controller identifier.
    pub controller_id: u16,
    /// Number of hardware NVMe DMA commands currently in flight.
    pub in_flight_io_count: u32,
    /// Active namespace geometry.
    pub namespace: NamespaceGeometry,
    /// Active Admin + I/O queue pairs.
    pub queue_pairs: Vec<PreservedNvmeQueuePair>,
    /// Deferred TRIM/discard ranges awaiting NVMe Dataset Management dispatch.
    pub pending_trims: Vec<PreservedTrimRange>,
    /// Live SMART wear, temperature, and error counters.
    pub smart: PreservedSmartCounters,
}

impl NvmeDrivePipeline {
    /// Creates a new `NvmeDrivePipeline` with zero in-flight DMA commands.
    pub fn new(
        controller_id: u16,
        namespace: NamespaceGeometry,
        queue_pairs: Vec<PreservedNvmeQueuePair>,
        smart: PreservedSmartCounters,
    ) -> Self {
        Self {
            generation: 0,
            controller_id,
            in_flight_io_count: 0,
            namespace,
            queue_pairs,
            pending_trims: Vec::new(),
            smart,
        }
    }

    /// Submits one NVMe command on queue pair `qid`, advancing `sq_tail` modulo
    /// `queue_depth` and incrementing `in_flight_io_count`.
    pub fn submit_io(&mut self, qid: u16, is_write: bool) -> Result<u32, NvmePipelineError> {
        let qp = self
            .queue_pairs
            .iter_mut()
            .find(|q| q.qid == qid)
            .ok_or(NvmePipelineError::UnknownQueueId { qid })?;

        let slot = qp.sq_tail;
        qp.sq_tail = (qp.sq_tail + 1) % qp.queue_depth;
        self.in_flight_io_count = self.in_flight_io_count.saturating_add(1);
        if is_write {
            self.smart.host_write_commands = self.smart.host_write_commands.saturating_add(1);
        } else {
            self.smart.host_read_commands = self.smart.host_read_commands.saturating_add(1);
        }
        Ok(slot)
    }

    /// Completes one NVMe command on queue pair `qid`, advancing `sq_head` and
    /// `cq_head` modulo `queue_depth`, toggling `phase_bit` on CQ wrap-around,
    /// and decrementing `in_flight_io_count`.
    pub fn complete_io(&mut self, qid: u16) -> Result<bool, NvmePipelineError> {
        if self.in_flight_io_count == 0 {
            return Err(NvmePipelineError::NoInFlightIo);
        }
        let qp = self
            .queue_pairs
            .iter_mut()
            .find(|q| q.qid == qid)
            .ok_or(NvmePipelineError::UnknownQueueId { qid })?;

        qp.sq_head = (qp.sq_head + 1) % qp.queue_depth;
        let next_cq = qp.cq_head + 1;
        if next_cq >= qp.queue_depth {
            qp.cq_head = 0;
            qp.phase_bit = !qp.phase_bit;
        } else {
            qp.cq_head = next_cq;
        }
        self.in_flight_io_count -= 1;
        Ok(qp.phase_bit)
    }

    /// Enqueues a pending TRIM/discard LBA range after bounds validation.
    pub fn enqueue_trim(&mut self, range: PreservedTrimRange) -> Result<(), NvmePipelineError> {
        if range.block_count == 0 {
            return Err(NvmePipelineError::InvalidTrimRange {
                start_lba: range.start_lba,
                block_count: range.block_count,
            });
        }
        let end_lba = range
            .start_lba
            .checked_add(u64::from(range.block_count))
            .ok_or(NvmePipelineError::InvalidTrimRange {
                start_lba: range.start_lba,
                block_count: range.block_count,
            })?;
        if end_lba > self.namespace.total_lbas {
            return Err(NvmePipelineError::InvalidTrimRange {
                start_lba: range.start_lba,
                block_count: range.block_count,
            });
        }
        self.pending_trims.push(range);
        Ok(())
    }

    /// Exports the live driver state into a SHA-256-sealed hotswap capsule.
    ///
    /// Enforces the In-Flight DMA Barrier Drain: refuses export if any DMA
    /// command is still active (`in_flight_io_count != 0`).
    pub fn export_hotswap_capsule(&self, timestamp_ns: u64) -> Result<Vec<u8>, DriveHotswapError> {
        let capsule = DriveHotswapCapsule {
            generation: self.generation,
            timestamp_ns,
            controller_id: self.controller_id,
            in_flight_io_count: self.in_flight_io_count,
            namespace: self.namespace,
            queue_pairs: self.queue_pairs.clone(),
            pending_trims: self.pending_trims.clone(),
            smart: self.smart,
        };
        export_drive_state(&capsule)
    }

    /// Hydrates a replacement `sexdrive` pipeline from a SHA-256-sealed capsule,
    /// incrementing `generation` to record the completed live `hotswap`.
    pub fn hydrate_from_capsule(bytes: &[u8]) -> Result<Self, DriveHotswapError> {
        let capsule = hydrate_drive_state(bytes)?;
        Ok(Self {
            generation: capsule.generation.saturating_add(1),
            controller_id: capsule.controller_id,
            in_flight_io_count: capsule.in_flight_io_count,
            namespace: capsule.namespace,
            queue_pairs: capsule.queue_pairs,
            pending_trims: capsule.pending_trims,
            smart: capsule.smart,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_pipeline() -> NvmeDrivePipeline {
        NvmeDrivePipeline::new(
            1,
            NamespaceGeometry {
                nsid: 1,
                lba_size_bytes: 4096,
                total_lbas: 1_048_576,
                max_transfer_blocks: 128,
                write_cache_enabled: true,
            },
            vec![PreservedNvmeQueuePair {
                qid: 1,
                queue_depth: 4,
                sq_tail: 2,
                sq_head: 2,
                cq_head: 2,
                phase_bit: true,
                sq_base_phys: 0x1000_0000,
                cq_base_phys: 0x1000_4000,
                irq_vector: 1,
            }],
            PreservedSmartCounters {
                temperature_kelvin: 308,
                available_spare_pct: 100,
                available_spare_threshold_pct: 10,
                percentage_used: 1,
                ..PreservedSmartCounters::default()
            },
        )
    }

    #[test]
    fn pipeline_blocks_hotswap_until_dma_drains_and_preserves_phase_wrap() {
        let mut pipe = sample_pipeline();
        pipe.enqueue_trim(PreservedTrimRange {
            start_lba: 512,
            block_count: 64,
            dataset_attributes: 0x04,
        })
        .expect("valid trim");

        // Submit 2 commands -> wraps sq_tail from 2 -> 3 -> 0
        assert_eq!(pipe.submit_io(1, true).unwrap(), 2);
        assert_eq!(pipe.submit_io(1, false).unwrap(), 3);
        assert_eq!(pipe.in_flight_io_count, 2);

        // Must refuse export while DMA is active
        assert_eq!(
            pipe.export_hotswap_capsule(999),
            Err(DriveHotswapError::InFlightDmaActive {
                in_flight_io_count: 2
            })
        );

        // Drain both completions -> cq_head wraps from 2 -> 3 -> 0, flipping phase_bit true -> false
        assert!(pipe.complete_io(1).unwrap());
        assert!(!pipe.complete_io(1).unwrap());
        assert_eq!(pipe.in_flight_io_count, 0);

        let sealed = pipe
            .export_hotswap_capsule(1_000_000)
            .expect("drained pipeline must export");
        let hydrated =
            NvmeDrivePipeline::hydrate_from_capsule(&sealed).expect("hydrate replacement driver");

        assert_eq!(hydrated.generation, 1);
        assert_eq!(hydrated.in_flight_io_count, 0);
        assert_eq!(hydrated.queue_pairs[0].sq_tail, 0);
        assert_eq!(hydrated.queue_pairs[0].cq_head, 0);
        assert!(!hydrated.queue_pairs[0].phase_bit);
        assert_eq!(hydrated.pending_trims.len(), 1);
        assert_eq!(hydrated.smart.host_write_commands, 1);
        assert_eq!(hydrated.smart.host_read_commands, 1);
    }
}
