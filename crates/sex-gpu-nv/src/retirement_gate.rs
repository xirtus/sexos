// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Host-only model of the cooperative retirement and A -> B -> A replacement
//! admission gate.
//!
//! Models the exact sequence and quarantine invariants in
//! `docs/handoff/X17_GA104_RETIREMENT_2026_12_01.md` plus source-backed checks
//! from NVIDIA OpenRM 535.113.01 (`kernel_gsp.c:2547-2622`,
//! `kernel_gsp_tu102.c:929-964`, `kernel_gsp_booter_tu102.c:129-185`) and Linux
//! v6.13 Nouveau (`nvkm/subdev/gsp/r535.c:1885-1924,2334-2389`,
//! `nvkm/subdev/gsp/fwsec.c:315-334`).
//!
//! **Host-only boundary:** This module does not touch hardware, capture
//! evidence, or authorize any live kernel swap on its own. Every expected
//! handle, per-batch `(copy_fence, terminal_fence)` pair, channel table, and
//! flush-page word is bound up front in [`GenerationBaseline`], and
//! [`ReplacementAdmission`] is opaque and consumable at most once.

use crate::flush_page;
use crate::rm::FreeReply;

/// PCI command Bus Master bit (PCIe Base Spec, Command Register bit 2).
pub const PCI_COMMAND_BUS_MASTER: u16 = 0x0004;

/// Exact GSP suspension mailbox word checked by OpenRM 535.113.01
/// `_kgspIsProcessorSuspended` (`kernel_gsp_tu102.c:941`).
pub const GSP_MAILBOX0_SUSPENDED: u32 = 0x8000_0000;

/// Maximum copy channels tracked per epoch in the fixed `#![no_std]` table.
pub const MAX_CHANNELS: usize = 8;

/// Maximum submitted batches tracked per epoch in the fixed `#![no_std]` table.
pub const MAX_BATCHES: usize = 16;

/// Monotonic stages of a single cooperative GPU driver retirement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Live,
    AdmissionSealed,
    BatchesDrained,
    ChannelsRetired,
    VasRetired,
    MemListRetired,
    GspUnloaded,
    PciQuiesced,
    ResetQualified,
    Admitted,
}

/// Sticky quarantine reason. Once quarantined, a generation never admits a
/// replacement and keeps its DMA pool, handles, and VRAM reservations pinned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuarantineReason {
    InvalidBaseline(&'static str),
    OutOfOrder { expected: Stage, got: Stage },
    EpochMismatch { expected: u64, got: u64 },
    UnexpectedGspEvent(u32),
    VtdFaultDelta { faults_delta: u64, overflows_delta: u64 },
    InvalidBatchId { batch_id: usize, expected_batches: usize },
    DuplicateBatchId(usize),
    IncompleteBatchSet { drained: usize, expected: usize },
    FenceMismatch {
        batch_id: usize,
        expected_copy: u64,
        expected_terminal: u64,
        got_copy: u64,
        got_terminal: u64,
    },
    BatchIncomplete { gp_get: u32, gp_put: u32, guards_ok: bool },
    UnknownChannelId(u32),
    DuplicateChannelRetirement(u32),
    IncompleteChannelSet { retired: usize, expected: usize },
    ChannelStopFailed,
    ChannelNotIdle,
    UncertainFree(&'static str),
    WrongFreeHandle {
        what: &'static str,
        expected_client: u32,
        expected_object: u32,
        got_client: u32,
        got_object: u32,
    },
    VasUnsetFailed,
    HeadlessDisplayActive,
    GspExitAckFailed(u32),
    GspSuspendMailboxMismatch(u32),
    PendingGspMessages,
    FwsecSbFailed(u32),
    Wpr2NotCleared(u32),
    DeviceLostDuringUnload { expected_boot0: u32, observed_boot0: u32 },
    GspRiscvStillActive,
    BusMasterStillEnabled(u16),
    TransactionsStillPending,
    UncertainIotlbInvalidation(u64),
    ResetTimeout,
    ResetPostflightIdentityMismatch,
    FlushPageMismatchBeforeReset { expected: u32, observed: flush_page::Registers },
    FlushPageStillPointsToOldEpoch(u32),
    FlushPageNotReset(flush_page::Registers),
}

/// Kernel-owned RM handle bindings for a single copy channel in an epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelBinding {
    pub channel_id: u32,
    pub copy_object_handle: u32,
    pub channel_handle: u32,
}

/// Expected distinct `(copy_fence, terminal_fence)` pair for one submitted batch.
/// Matches the verified v122 hardware shape (e.g. `(1, 2)` then `(3, 4)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchExpectation {
    pub copy_fence: u64,
    pub terminal_fence: u64,
}

/// Kernel-owned RM handle bindings for the retiring driver epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EpochHandles {
    pub client: u32,
    pub device: u32,
    pub subdevice: u32,
    pub vas: u32,
    pub memlist: u32,
    pub channel_count: usize,
    pub channels: [ChannelBinding; MAX_CHANNELS],
}

/// Immutable identity, RM handles, per-batch fence expectations, and baseline
/// for the retiring epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GenerationBaseline {
    pub epoch: u64,
    pub image_hash: [u8; 32],
    pub expected_boot0: u32,
    pub expected_bars: [u64; 3],
    pub vtd_faults: u64,
    pub vtd_overflows: u64,
    /// Non-zero encoded flush-page low register word published by this epoch (`0x100c10`).
    pub flush_word: u32,
    /// Exact number of submitted batches (`1..=MAX_BATCHES`) that must drain.
    pub expected_batches: usize,
    /// Per-batch expected `(copy_fence, terminal_fence)` pairs (`0..expected_batches`).
    /// All fence words within an epoch must be non-zero and pairwise distinct.
    pub batches: [BatchExpectation; MAX_BATCHES],
    pub handles: EpochHandles,
}

/// Evidence that one submitted batch (`batch_id` in `0..expected_batches`) drained cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchDrainReceipt {
    pub batch_id: usize,
    pub gp_get: u32,
    pub gp_put: u32,
    pub copy_fence: u64,
    pub terminal_fence: u64,
    pub guards_ok: bool,
    pub irq_masked_and_synced: bool,
    pub unexpected_event: Option<u32>,
}

/// Evidence for retiring one copy channel (`STOP` -> idle -> `FREE` copy -> `FREE` channel).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelRetirementReceipt {
    pub channel_id: u32,
    pub stop_ok: bool,
    pub chram_idle: bool,
    pub copy_object_free: FreeReply,
    pub channel_free: FreeReply,
    pub unexpected_event: Option<u32>,
}

/// Evidence for tearing down the external VAS (`UNSET` -> `FREE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VasTeardownReceipt {
    pub unset_ok: bool,
    pub vas_free: FreeReply,
    pub vtd_faults: u64,
    pub vtd_overflows: u64,
    pub unexpected_event: Option<u32>,
}

/// Evidence for retiring the class `0x82` (`NV01_MEMORY_LIST_FBMEM`) registration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemListRetirementReceipt {
    pub free_reply: FreeReply,
    pub host_extent_retained: bool,
    pub unexpected_event: Option<u32>,
}

/// Evidence for headless qualification + `close_device_and_unload` postflight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspUnloadReceipt {
    pub headless_qualified: bool,
    pub subdevice_free: FreeReply,
    pub device_free: FreeReply,
    pub client_free: FreeReply,
    pub exit_rpc_status: u32,
    pub mailbox0_after_exit: u32,
    pub pending_messages_after_exit: bool,
    pub fwsec_sb_err: u32,
    pub wpr2_hi_after_unload: u32,
    /// Must equal `baseline.expected_boot0` so a silent-zero PCIe link drop
    /// cannot masquerade as `PFB_WPR2_ADDR_HI == 0`.
    pub boot0_after_unload: u32,
    /// `NV_PRISCV_RISCV_CPUCTL_ACTIVE` must be false after FWSEC-SB / unload.
    pub gsp_riscv_active: bool,
    /// Pre-reset flush-page readback (`0x100c10`/`0x100c40`); must still match
    /// `baseline.flush_word` before reset so the subsequent reset-to-zero is observed.
    pub flush_regs_before_reset: flush_page::Registers,
    pub vtd_faults: u64,
    pub vtd_overflows: u64,
    pub unexpected_event: Option<u32>,
}

/// Evidence for kernel PCI quiesce and VT-d invalidation before reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciQuiesceReceipt {
    pub config_command: u16,
    pub transactions_pending: bool,
    pub iotlb_invalidated: bool,
    pub uncertain_iotlb_invalidations: u64,
    pub vtd_faults: u64,
    pub vtd_overflows: u64,
}

/// Evidence for qualified device reset postflight (with decode on, Bus Master off).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResetPostflightReceipt {
    pub timed_out: bool,
    pub config_command: u16,
    pub transactions_pending: bool,
    pub boot0: u32,
    pub bars: [u64; 3],
    pub wpr2_hi: u32,
    pub gsp_riscv_active: bool,
    /// `NV_PFB_FBHUB_PCIE_FLUSH_SYSMEM_ADDR_{LO,HI}` (`0x100c10`/`0x100c40`).
    /// Must be `(0, 0)` after reset so the old epoch's DMA flush page is no
    /// longer referenced by FBHUB.
    pub flush_regs: flush_page::Registers,
    pub vtd_faults: u64,
    pub vtd_overflows: u64,
}

/// Opaque, non-`Copy` admission token minted at most once by [`ReplacementGate::admit_replacement`].
///
/// Consumed by value via [`Self::consume`] so a single retirement cannot mint
/// or activate multiple replacements. Host-only model until the kernel owns
/// evidence capture and admission.
#[derive(Debug, PartialEq, Eq)]
pub struct ReplacementAdmission {
    old_epoch: u64,
    new_epoch: u64,
    old_image_hash: [u8; 32],
    new_image_hash: [u8; 32],
    _private: (),
}

/// Consumed admission payload returned once by [`ReplacementAdmission::consume`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsumedAdmission {
    pub old_epoch: u64,
    pub new_epoch: u64,
    pub old_image_hash: [u8; 32],
    pub new_image_hash: [u8; 32],
}

impl ReplacementAdmission {
    pub fn old_epoch(&self) -> u64 { self.old_epoch }
    pub fn new_epoch(&self) -> u64 { self.new_epoch }
    pub fn old_image_hash(&self) -> [u8; 32] { self.old_image_hash }
    pub fn new_image_hash(&self) -> [u8; 32] { self.new_image_hash }

    /// Consume this one-shot admission token by value.
    pub fn consume(self) -> ConsumedAdmission {
        ConsumedAdmission {
            old_epoch: self.old_epoch,
            new_epoch: self.new_epoch,
            old_image_hash: self.old_image_hash,
            new_image_hash: self.new_image_hash,
        }
    }
}

/// Monotonic cooperative retirement and replacement admission state machine.
#[derive(Debug, PartialEq, Eq)]
pub struct ReplacementGate {
    baseline: GenerationBaseline,
    stage: Stage,
    quarantine: Option<QuarantineReason>,
    last_completed: Stage,
    drained_batches_mask: u16,
    drained_batches_count: usize,
    retired_channels_mask: u8,
    retired_channels_count: usize,
}

impl ReplacementGate {
    pub fn new(baseline: GenerationBaseline) -> Self {
        let mut gate = Self {
            baseline,
            stage: Stage::Live,
            quarantine: None,
            last_completed: Stage::Live,
            drained_batches_mask: 0,
            drained_batches_count: 0,
            retired_channels_mask: 0,
            retired_channels_count: 0,
        };
        if let Err(reason) = Self::validate_baseline(&baseline) {
            gate.quarantine = Some(reason);
        }
        gate
    }

    fn validate_baseline(b: &GenerationBaseline) -> Result<(), QuarantineReason> {
        let h = &b.handles;
        if b.expected_boot0 == 0 || b.expected_boot0 == u32::MAX {
            return Err(QuarantineReason::InvalidBaseline("boot0"));
        }
        if b.flush_word == 0 || b.flush_word == u32::MAX {
            return Err(QuarantineReason::InvalidBaseline("flush_word"));
        }
        if b.expected_batches == 0 || b.expected_batches > MAX_BATCHES {
            return Err(QuarantineReason::InvalidBaseline("expected_batches"));
        }
        // Validate per-batch fence pairs: every word non-zero and pairwise distinct.
        let mut fence_words = [0u64; MAX_BATCHES * 2];
        let mut fence_len = 0usize;
        for i in 0..b.expected_batches {
            let pair = b.batches[i];
            if pair.copy_fence == 0 || pair.terminal_fence == 0 || pair.copy_fence == pair.terminal_fence {
                return Err(QuarantineReason::InvalidBaseline("batch_fence_pair"));
            }
            for &word in &[pair.copy_fence, pair.terminal_fence] {
                if fence_words[..fence_len].contains(&word) {
                    return Err(QuarantineReason::InvalidBaseline("duplicate_fence_word"));
                }
                fence_words[fence_len] = word;
                fence_len += 1;
            }
        }
        if h.channel_count == 0 || h.channel_count > MAX_CHANNELS {
            return Err(QuarantineReason::InvalidBaseline("channel_count"));
        }
        // Validate all RM object handles are non-zero and pairwise distinct across the epoch.
        let mut all_handles = [0u32; 5 + MAX_CHANNELS * 2];
        let fixed = [h.client, h.device, h.subdevice, h.vas, h.memlist];
        let mut handle_len = 0usize;
        for &id in &fixed {
            if id == 0 {
                return Err(QuarantineReason::InvalidBaseline("rm_handles"));
            }
            if all_handles[..handle_len].contains(&id) {
                return Err(QuarantineReason::InvalidBaseline("duplicate_rm_handle"));
            }
            all_handles[handle_len] = id;
            handle_len += 1;
        }
        for i in 0..h.channel_count {
            let c = h.channels[i];
            if c.copy_object_handle == 0 || c.channel_handle == 0 {
                return Err(QuarantineReason::InvalidBaseline("channel_handles"));
            }
            for &id in &[c.copy_object_handle, c.channel_handle] {
                if all_handles[..handle_len].contains(&id) {
                    return Err(QuarantineReason::InvalidBaseline("duplicate_rm_handle"));
                }
                all_handles[handle_len] = id;
                handle_len += 1;
            }
            for j in (i + 1)..h.channel_count {
                if h.channels[j].channel_id == c.channel_id {
                    return Err(QuarantineReason::InvalidBaseline("duplicate_channel_id"));
                }
            }
        }
        Ok(())
    }

    pub fn stage(&self) -> Stage { self.stage }
    pub fn last_completed(&self) -> Stage { self.last_completed }
    pub fn quarantine_reason(&self) -> Option<QuarantineReason> { self.quarantine }
    pub fn is_quarantined(&self) -> bool { self.quarantine.is_some() }

    /// Backing stays quarantined until `Stage::Admitted` with no quarantine reason.
    pub fn backing_quarantined(&self) -> bool {
        self.quarantine.is_some() || self.stage != Stage::Admitted
    }

    fn fail(&mut self, reason: QuarantineReason) -> Result<(), QuarantineReason> {
        if self.quarantine.is_none() {
            self.quarantine = Some(reason);
        }
        Err(self.quarantine.unwrap())
    }

    fn require_stage(&mut self, expected: Stage) -> Result<(), QuarantineReason> {
        if let Some(reason) = self.quarantine {
            return Err(reason);
        }
        if self.stage != expected {
            return self.fail(QuarantineReason::OutOfOrder { expected, got: self.stage });
        }
        Ok(())
    }

    fn check_vtd(&mut self, faults: u64, overflows: u64) -> Result<(), QuarantineReason> {
        if faults != self.baseline.vtd_faults || overflows != self.baseline.vtd_overflows {
            return self.fail(QuarantineReason::VtdFaultDelta {
                faults_delta: faults.saturating_sub(self.baseline.vtd_faults),
                overflows_delta: overflows.saturating_sub(self.baseline.vtd_overflows),
            });
        }
        Ok(())
    }

    fn check_event(&mut self, event: Option<u32>) -> Result<(), QuarantineReason> {
        if let Some(ev) = event {
            return self.fail(QuarantineReason::UnexpectedGspEvent(ev));
        }
        Ok(())
    }

    fn check_identified_free(
        &mut self,
        what: &'static str,
        expected_client: u32,
        expected_object: u32,
        reply: FreeReply,
    ) -> Result<(), QuarantineReason> {
        match reply {
            FreeReply::Object { client, object }
                if client == expected_client && object == expected_object =>
            {
                Ok(())
            }
            FreeReply::Object { client, object } => self.fail(QuarantineReason::WrongFreeHandle {
                what,
                expected_client,
                expected_object,
                got_client: client,
                got_object: object,
            }),
            FreeReply::HeaderOnly => self.fail(QuarantineReason::UncertainFree(what)),
        }
    }

    fn advance(&mut self, next: Stage) {
        self.stage = next;
        self.last_completed = next;
    }

    /// Stage 1: seal admission and submission paths for the retiring epoch.
    pub fn seal_admission(&mut self, unexpected_event: Option<u32>) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::Live)?;
        self.check_event(unexpected_event)?;
        self.advance(Stage::AdmissionSealed);
        Ok(())
    }

    /// Stage 2a: record one drained batch against `baseline.batches[batch_id]`.
    /// Call once per `batch_id` in `0..baseline.expected_batches`, then call
    /// [`Self::finish_batch_drain`].
    pub fn record_batch_drain(&mut self, r: BatchDrainReceipt) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::AdmissionSealed)?;
        self.check_event(r.unexpected_event)?;
        if r.batch_id >= self.baseline.expected_batches {
            return self.fail(QuarantineReason::InvalidBatchId {
                batch_id: r.batch_id,
                expected_batches: self.baseline.expected_batches,
            });
        }
        let bit = 1u16 << r.batch_id;
        if self.drained_batches_mask & bit != 0 {
            return self.fail(QuarantineReason::DuplicateBatchId(r.batch_id));
        }
        if r.gp_get != r.gp_put || !r.guards_ok || !r.irq_masked_and_synced {
            return self.fail(QuarantineReason::BatchIncomplete {
                gp_get: r.gp_get,
                gp_put: r.gp_put,
                guards_ok: r.guards_ok,
            });
        }
        let expected = self.baseline.batches[r.batch_id];
        if r.copy_fence != expected.copy_fence || r.terminal_fence != expected.terminal_fence {
            return self.fail(QuarantineReason::FenceMismatch {
                batch_id: r.batch_id,
                expected_copy: expected.copy_fence,
                expected_terminal: expected.terminal_fence,
                got_copy: r.copy_fence,
                got_terminal: r.terminal_fence,
            });
        }
        self.drained_batches_mask |= bit;
        self.drained_batches_count += 1;
        Ok(())
    }

    /// Stage 2b: advance to `BatchesDrained` only after every expected batch drained.
    pub fn finish_batch_drain(&mut self) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::AdmissionSealed)?;
        if self.drained_batches_count != self.baseline.expected_batches {
            return self.fail(QuarantineReason::IncompleteBatchSet {
                drained: self.drained_batches_count,
                expected: self.baseline.expected_batches,
            });
        }
        self.advance(Stage::BatchesDrained);
        Ok(())
    }

    /// Stage 3a: record retirement of one channel bound in `baseline.handles.channels`.
    /// Rejects unknown or duplicate channel IDs and mismatched RM FREE handles.
    pub fn record_channel_retirement(&mut self, r: ChannelRetirementReceipt) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::BatchesDrained)?;
        self.check_event(r.unexpected_event)?;
        let count = self.baseline.handles.channel_count;
        let Some(idx) = (0..count).find(|&i| self.baseline.handles.channels[i].channel_id == r.channel_id) else {
            return self.fail(QuarantineReason::UnknownChannelId(r.channel_id));
        };
        let bit = 1u8 << idx;
        if self.retired_channels_mask & bit != 0 {
            return self.fail(QuarantineReason::DuplicateChannelRetirement(r.channel_id));
        }
        if !r.stop_ok {
            return self.fail(QuarantineReason::ChannelStopFailed);
        }
        if !r.chram_idle {
            return self.fail(QuarantineReason::ChannelNotIdle);
        }
        let binding = self.baseline.handles.channels[idx];
        let client = self.baseline.handles.client;
        self.check_identified_free("copy_object", client, binding.copy_object_handle, r.copy_object_free)?;
        self.check_identified_free("channel", client, binding.channel_handle, r.channel_free)?;
        self.retired_channels_mask |= bit;
        self.retired_channels_count += 1;
        Ok(())
    }

    /// Stage 3b: advance to `ChannelsRetired` only after every bound channel retired.
    pub fn finish_channel_retirement(&mut self) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::BatchesDrained)?;
        let expected = self.baseline.handles.channel_count;
        if self.retired_channels_count != expected {
            return self.fail(QuarantineReason::IncompleteChannelSet {
                retired: self.retired_channels_count,
                expected,
            });
        }
        self.advance(Stage::ChannelsRetired);
        Ok(())
    }

    /// Stage 4: verify external VAS UNSET, identified FREE of `baseline.handles.vas`, and clean VT-d.
    pub fn record_vas_teardown(&mut self, r: VasTeardownReceipt) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::ChannelsRetired)?;
        self.check_event(r.unexpected_event)?;
        if !r.unset_ok {
            return self.fail(QuarantineReason::VasUnsetFailed);
        }
        self.check_identified_free("vas", self.baseline.handles.client, self.baseline.handles.vas, r.vas_free)?;
        self.check_vtd(r.vtd_faults, r.vtd_overflows)?;
        self.advance(Stage::VasRetired);
        Ok(())
    }

    /// Stage 5: verify class `0x82` memory-list FREE of `baseline.handles.memlist`
    /// while retaining the host VRAM extent through the reset boundary.
    pub fn record_memlist_retirement(&mut self, r: MemListRetirementReceipt) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::VasRetired)?;
        self.check_event(r.unexpected_event)?;
        if !r.host_extent_retained {
            return self.fail(QuarantineReason::UncertainFree("memlist_0x82"));
        }
        self.check_identified_free(
            "memlist_0x82",
            self.baseline.handles.client,
            self.baseline.handles.memlist,
            r.free_reply,
        )?;
        self.advance(Stage::MemListRetired);
        Ok(())
    }

    /// Stage 6: verify headless qualification, exact subdevice/device/client FREEs,
    /// `UNLOADING_GUEST_DRIVER`, `MAILBOX0 == 0x8000_0000`, `FWSEC-SB`,
    /// `WPR2_ADDR_HI == 0`, live `PMC_BOOT_0`, `!gsp_riscv_active`, and pre-reset flush word.
    pub fn record_gsp_unload(&mut self, r: GspUnloadReceipt) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::MemListRetired)?;
        self.check_event(r.unexpected_event)?;
        if !r.headless_qualified {
            return self.fail(QuarantineReason::HeadlessDisplayActive);
        }
        let h = self.baseline.handles;
        self.check_identified_free("subdevice", h.client, h.subdevice, r.subdevice_free)?;
        self.check_identified_free("device", h.client, h.device, r.device_free)?;
        self.check_identified_free("client", h.client, h.client, r.client_free)?;
        if r.exit_rpc_status != 0 {
            return self.fail(QuarantineReason::GspExitAckFailed(r.exit_rpc_status));
        }
        if r.mailbox0_after_exit != GSP_MAILBOX0_SUSPENDED {
            return self.fail(QuarantineReason::GspSuspendMailboxMismatch(r.mailbox0_after_exit));
        }
        if r.pending_messages_after_exit {
            return self.fail(QuarantineReason::PendingGspMessages);
        }
        if r.fwsec_sb_err != 0 {
            return self.fail(QuarantineReason::FwsecSbFailed(r.fwsec_sb_err));
        }
        if r.boot0_after_unload != self.baseline.expected_boot0 {
            return self.fail(QuarantineReason::DeviceLostDuringUnload {
                expected_boot0: self.baseline.expected_boot0,
                observed_boot0: r.boot0_after_unload,
            });
        }
        if r.wpr2_hi_after_unload != 0 {
            return self.fail(QuarantineReason::Wpr2NotCleared(r.wpr2_hi_after_unload));
        }
        if r.gsp_riscv_active {
            return self.fail(QuarantineReason::GspRiscvStillActive);
        }
        if !r.flush_regs_before_reset.matches(self.baseline.flush_word) {
            return self.fail(QuarantineReason::FlushPageMismatchBeforeReset {
                expected: self.baseline.flush_word,
                observed: r.flush_regs_before_reset,
            });
        }
        self.check_vtd(r.vtd_faults, r.vtd_overflows)?;
        self.advance(Stage::GspUnloaded);
        Ok(())
    }

    /// Stage 7: verify Bus Master clear, Transactions Pending clear, and certain IOTLB invalidation.
    pub fn record_pci_quiesce(&mut self, r: PciQuiesceReceipt) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::GspUnloaded)?;
        if r.config_command & PCI_COMMAND_BUS_MASTER != 0 {
            return self.fail(QuarantineReason::BusMasterStillEnabled(r.config_command));
        }
        if r.transactions_pending {
            return self.fail(QuarantineReason::TransactionsStillPending);
        }
        if !r.iotlb_invalidated || r.uncertain_iotlb_invalidations != 0 {
            return self.fail(QuarantineReason::UncertainIotlbInvalidation(
                r.uncertain_iotlb_invalidations.max(1),
            ));
        }
        self.check_vtd(r.vtd_faults, r.vtd_overflows)?;
        self.advance(Stage::PciQuiesced);
        Ok(())
    }

    /// Stage 8: qualify reset postflight (identity, BARs, WPR2==0, RISC-V inactive,
    /// Bus Master off, flush-page registers reset from `baseline.flush_word` to `(0, 0)`).
    pub fn record_reset_postflight(&mut self, r: ResetPostflightReceipt) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::PciQuiesced)?;
        if r.timed_out {
            return self.fail(QuarantineReason::ResetTimeout);
        }
        if r.config_command & PCI_COMMAND_BUS_MASTER != 0 {
            return self.fail(QuarantineReason::BusMasterStillEnabled(r.config_command));
        }
        if r.transactions_pending {
            return self.fail(QuarantineReason::TransactionsStillPending);
        }
        if r.boot0 != self.baseline.expected_boot0 || r.bars != self.baseline.expected_bars {
            return self.fail(QuarantineReason::ResetPostflightIdentityMismatch);
        }
        if r.wpr2_hi != 0 {
            return self.fail(QuarantineReason::Wpr2NotCleared(r.wpr2_hi));
        }
        if r.gsp_riscv_active {
            return self.fail(QuarantineReason::GspRiscvStillActive);
        }
        if r.flush_regs.matches(self.baseline.flush_word) {
            return self.fail(QuarantineReason::FlushPageStillPointsToOldEpoch(self.baseline.flush_word));
        }
        if r.flush_regs.low != 0 || r.flush_regs.high != 0 {
            return self.fail(QuarantineReason::FlushPageNotReset(r.flush_regs));
        }
        self.check_vtd(r.vtd_faults, r.vtd_overflows)?;
        self.advance(Stage::ResetQualified);
        Ok(())
    }

    /// Final stage: mint a one-shot, non-`Copy` admission token for `new_epoch == old_epoch + 1`.
    pub fn admit_replacement(
        &mut self,
        new_epoch: u64,
        new_image_hash: [u8; 32],
    ) -> Result<ReplacementAdmission, QuarantineReason> {
        self.require_stage(Stage::ResetQualified)?;
        let expected_epoch = self.baseline.epoch.saturating_add(1);
        if new_epoch != expected_epoch {
            self.fail(QuarantineReason::EpochMismatch { expected: expected_epoch, got: new_epoch })?;
        }
        self.advance(Stage::Admitted);
        Ok(ReplacementAdmission {
            old_epoch: self.baseline.epoch,
            new_epoch,
            old_image_hash: self.baseline.image_hash,
            new_image_hash,
            _private: (),
        })
    }
}
