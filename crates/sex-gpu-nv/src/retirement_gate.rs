// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Host-testable cooperative retirement and A -> B -> A replacement admission gate.
//!
//! Models the exact sequence and quarantine invariants in
//! `docs/handoff/X17_GA104_RETIREMENT_2026_12_01.md` plus source-backed checks
//! from NVIDIA OpenRM 535.113.01 (`kernel_gsp.c:2547-2622`,
//! `kernel_gsp_tu102.c:929-964`, `kernel_gsp_booter_tu102.c:129-185`) and Linux
//! v6.13 Nouveau (`nvkm/subdev/gsp/r535.c:1885-1924,2334-2389`,
//! `nvkm/subdev/gsp/fwsec.c:315-334`).
//!
//! This module does not touch hardware or admit any live kernel swap on its own;
//! it enforces monotonic stage ordering and sticky quarantine on any ambiguous,
//! timed-out, or faulted transition.

use crate::flush_page;
use crate::rm::FreeReply;

/// PCI command Bus Master bit (PCIe Base Spec, Command Register bit 2).
pub const PCI_COMMAND_BUS_MASTER: u16 = 0x0004;

/// Exact GSP suspension mailbox word checked by OpenRM 535.113.01
/// `_kgspIsProcessorSuspended` (`kernel_gsp_tu102.c:941`).
pub const GSP_MAILBOX0_SUSPENDED: u32 = 0x8000_0000;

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
    OutOfOrder { expected: Stage, got: Stage },
    EpochMismatch { expected: u64, got: u64 },
    UnexpectedGspEvent(u32),
    VtdFaultDelta { faults_delta: u64, overflows_delta: u64 },
    MissingFence { expected_gen: u64, copy_fence: u64, terminal_fence: u64 },
    BatchIncomplete { gp_get: u32, gp_put: u32, guards_ok: bool },
    ChannelStopFailed,
    ChannelNotIdle,
    UncertainFree(&'static str),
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
    FlushPageNotReset(flush_page::Registers),
}

/// Immutable identity and baseline for the retiring driver epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GenerationBaseline {
    pub epoch: u64,
    pub image_hash: [u8; 32],
    pub expected_boot0: u32,
    pub expected_bars: [u64; 3],
    pub vtd_faults: u64,
    pub vtd_overflows: u64,
    pub flush_word: u32,
}

/// Evidence that every submitted batch in the retiring epoch drained cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchDrainReceipt {
    pub generation_nonce: u64,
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
    pub handle: u32,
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

/// One-shot kernel admission token produced only when every stage succeeded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplacementAdmission {
    pub old_epoch: u64,
    pub new_epoch: u64,
    pub old_image_hash: [u8; 32],
    pub new_image_hash: [u8; 32],
    pub backing_quarantined: bool,
}

/// Monotonic cooperative retirement and replacement admission state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplacementGate {
    baseline: GenerationBaseline,
    stage: Stage,
    quarantine: Option<QuarantineReason>,
    last_completed: Stage,
}

impl ReplacementGate {
    pub fn new(baseline: GenerationBaseline) -> Self {
        Self {
            baseline,
            stage: Stage::Live,
            quarantine: None,
            last_completed: Stage::Live,
        }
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

    fn check_identified_free(&mut self, what: &'static str, reply: FreeReply) -> Result<(), QuarantineReason> {
        match reply {
            FreeReply::Object { .. } => Ok(()),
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

    /// Stage 2: verify every submitted batch completed with this epoch's nonce.
    pub fn record_batch_drain(&mut self, r: BatchDrainReceipt) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::AdmissionSealed)?;
        self.check_event(r.unexpected_event)?;
        if r.gp_get != r.gp_put || !r.guards_ok || !r.irq_masked_and_synced {
            return self.fail(QuarantineReason::BatchIncomplete {
                gp_get: r.gp_get,
                gp_put: r.gp_put,
                guards_ok: r.guards_ok,
            });
        }
        if r.copy_fence != r.generation_nonce || r.terminal_fence != r.generation_nonce || r.generation_nonce == 0 {
            return self.fail(QuarantineReason::MissingFence {
                expected_gen: r.generation_nonce,
                copy_fence: r.copy_fence,
                terminal_fence: r.terminal_fence,
            });
        }
        self.advance(Stage::BatchesDrained);
        Ok(())
    }

    /// Stage 3: verify channel STOP, CHRAM idle, and identified object FREEs.
    pub fn record_channel_retirement(&mut self, r: ChannelRetirementReceipt) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::BatchesDrained)?;
        self.check_event(r.unexpected_event)?;
        if !r.stop_ok {
            return self.fail(QuarantineReason::ChannelStopFailed);
        }
        if !r.chram_idle {
            return self.fail(QuarantineReason::ChannelNotIdle);
        }
        self.check_identified_free("copy_object", r.copy_object_free)?;
        self.check_identified_free("channel", r.channel_free)?;
        self.advance(Stage::ChannelsRetired);
        Ok(())
    }

    /// Stage 4: verify external VAS UNSET, identified FREE, and clean VT-d.
    pub fn record_vas_teardown(&mut self, r: VasTeardownReceipt) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::ChannelsRetired)?;
        self.check_event(r.unexpected_event)?;
        if !r.unset_ok {
            return self.fail(QuarantineReason::VasUnsetFailed);
        }
        self.check_identified_free("vas", r.vas_free)?;
        self.check_vtd(r.vtd_faults, r.vtd_overflows)?;
        self.advance(Stage::VasRetired);
        Ok(())
    }

    /// Stage 5: verify class `0x82` memory-list FREE while retaining host VRAM extent.
    pub fn record_memlist_retirement(&mut self, r: MemListRetirementReceipt) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::VasRetired)?;
        self.check_event(r.unexpected_event)?;
        if r.handle == 0 || !r.host_extent_retained {
            return self.fail(QuarantineReason::UncertainFree("memlist_0x82"));
        }
        self.check_identified_free("memlist_0x82", r.free_reply)?;
        self.advance(Stage::MemListRetired);
        Ok(())
    }

    /// Stage 6: verify headless qualification, client/device/subdevice FREEs,
    /// `UNLOADING_GUEST_DRIVER`, `MAILBOX0 == 0x8000_0000`, `FWSEC-SB`,
    /// `WPR2_ADDR_HI == 0`, live `PMC_BOOT_0`, and `!gsp_riscv_active`.
    pub fn record_gsp_unload(&mut self, r: GspUnloadReceipt) -> Result<(), QuarantineReason> {
        self.require_stage(Stage::MemListRetired)?;
        self.check_event(r.unexpected_event)?;
        if !r.headless_qualified {
            return self.fail(QuarantineReason::HeadlessDisplayActive);
        }
        self.check_identified_free("subdevice", r.subdevice_free)?;
        self.check_identified_free("device", r.device_free)?;
        self.check_identified_free("client", r.client_free)?;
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
    /// Bus Master off, flush-page registers reset to 0).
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
        if r.flush_regs.low != 0 || r.flush_regs.high != 0 {
            return self.fail(QuarantineReason::FlushPageNotReset(r.flush_regs));
        }
        self.check_vtd(r.vtd_faults, r.vtd_overflows)?;
        self.advance(Stage::ResetQualified);
        Ok(())
    }

    /// Final stage: mint a one-shot replacement admission for `new_epoch == old_epoch + 1`.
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
            backing_quarantined: false,
        })
    }
}
