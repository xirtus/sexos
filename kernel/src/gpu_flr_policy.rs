// SPDX-License-Identifier: GPL-3.0-only
//! Pure fail-closed x17 GA104 function-group (`01:00.0` + `01:00.1`) FLR policy
//! and pre/post-reset state validator.
//!
//! **Source & evidence grounding:**
//! - `docs/handoff/data/x17_v107_copy/nvidia.txt`: `01:00.0` (`10de:24dd`,
//!   class `030000`) is leased exclusively to `sexgpu-nv` (`PD 53`, `did=7`,
//!   `pcie_cap=0x78`, `devcap=0x112c8de1` -> `flr=1`, `transaction_pending=0`).
//! - `kernel/src/device_lease.rs:124-131` (`display_audio`) + `kernel/src/devmgr.rs:80-83`:
//!   `01:00.1` (`10de:228b`, class `040300`, GA104 HD Audio) is skipped during
//!   ordinary HDA leasing (`reason=display_audio`) and is therefore **unleased**
//!   and absent from `iommu::State.devices` for `GPU_PD` today on x17.
//! - PCIe Base Spec §6.6.2 defines FLR as function-local, but NVIDIA GA104
//!   graphics (`01:00.0`) and HDMI/DP HDA (`01:00.1`) share display/audio rails
//!   and clocks; this fail-closed policy treats `01:00.1` as affected until
//!   hardware testing proves otherwise.
//! - Neither NVIDIA OpenRM `535.113.01` (`kgspUnloadRm_IMPL`) nor Linux
//!   `v6.13` Nouveau (`r535_gsp_fini`) triggers PCIe FLR during normal unload;
//!   FLR is strictly a post-unload hardware reset layer.
//!
//! **Caller-supplied facts boundary:** `gsp_unloaded`, `sibling.owner`, and
//! `pmcsr: Option<u16>` are caller-supplied facts in this pure model. Any live
//! adapter must derive them from kernel-owned receipts and pass `pmcsr = None`
//! when the PCI PM capability is missing or unreadable (never encoding an
//! unreadable PMCSR as `0` / D0).
//!
//! **Scope boundary:** Pure plan/validator only. Never writes PCI config space,
//! never triggers FLR, never maps BAR0 (`boot_memory::kernel_mmio()` is
//! BOOT-only via `require_boot()`), and never clears `GPU_QUARANTINED`.

pub(crate) const GPU_PD: u32 = 53;
pub(crate) const X17_GPU_BDF: u16 = 0x0100; // 01:00.0
pub(crate) const X17_HDA_BDF: u16 = 0x0101; // 01:00.1
pub(crate) const X17_GPU_PCI_ID: u32 = 0x24dd_10de;
pub(crate) const X17_HDA_PCI_ID: u32 = 0x228b_10de;

pub(crate) const PCI_COMMAND_MEM_SPACE: u16 = 0x0002;
pub(crate) const PCI_COMMAND_BUS_MASTER: u16 = 0x0004;
pub(crate) const PCIE_DEVCAP_FLR: u32 = 1 << 28;
pub(crate) const PCI_PMCSR_STATE_MASK: u16 = 0x0003; // 0 = D0

/// Linux v6.13 `pcie_flr` waits 100 ms after the reset write before
/// accessing the function. The first tick after the sample can arrive
/// immediately, so only the intervals between subsequent ticks count.
pub(crate) fn flr_settled(elapsed_ticks: u64, tick_us: u32) -> bool {
    tick_us != 0 && elapsed_ticks.saturating_sub(1) >= 100_000_u64.div_ceil(u64::from(tick_us))
}

/// The first qualified reset creates firmware epoch 2. A subsequent reset may
/// start only after the preceding epoch was admitted; an incomplete attempt
/// remains quarantined. Never wrap an epoch counter into an older receipt.
pub(crate) fn next_firmware_epoch(previous: Option<(u64, bool)>) -> Option<u64> {
    match previous {
        None => Some(2),
        Some((epoch, true)) => epoch.checked_add(1),
        Some((_, false)) => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SiblingOwner {
    /// Unleased (current x17 state: skipped by `devmgr.rs:80-83` `display_audio`).
    Unleased,
    /// Explicitly quiesced and owned by `GPU_PD`.
    QuiescedGpuPd,
    /// Actively leased by another protection domain (e.g. `BELL_PD = 10`).
    ForeignPd(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GpuFunctionState {
    pub(crate) bdf: u16,
    pub(crate) pci_id: u32,
    pub(crate) owner_pd: u32,
    pub(crate) config_command: u16,
    pub(crate) devcap: u32,
    pub(crate) transactions_pending: bool,
    /// `None` if PCI PM capability is missing or unreadable (never defaulted to D0).
    pub(crate) pmcsr: Option<u16>,
    pub(crate) bars: [u64; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SiblingAudioState {
    pub(crate) bdf: u16,
    pub(crate) pci_id: u32,
    pub(crate) owner: SiblingOwner,
    pub(crate) config_command: u16,
    pub(crate) transactions_pending: bool,
    /// `None` if PCI PM capability is missing or unreadable (never defaulted to D0).
    pub(crate) pmcsr: Option<u16>,
    pub(crate) bar0: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PreFlrSnapshot {
    pub(crate) gsp_unloaded: bool,
    pub(crate) gpu: GpuFunctionState,
    pub(crate) sibling: SiblingAudioState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PostFlrSnapshot {
    pub(crate) timed_out: bool,
    pub(crate) gpu: GpuFunctionState,
    pub(crate) sibling: SiblingAudioState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BarRestoreStatus {
    /// Post-FLR BARs already match pre-FLR values and Memory decode is ON.
    ReadyForBar0Postflight,
    /// FLR cleared BARs or Memory decode; kernel must restore BARs & decode
    /// (keeping Bus Master OFF) before invoking `gpu_bar0_postflight`.
    NeedsBarAndDecodeRestore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QualifiedFlrPlan {
    pub(crate) gpu_bdf: u16,
    pub(crate) sibling_bdf: u16,
    pub(crate) pre_gpu_bars: [u64; 3],
    pub(crate) pre_sibling_bar0: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PostFlrReceipt {
    pub(crate) gpu_bdf: u16,
    pub(crate) sibling_bdf: u16,
    pub(crate) bar_status: BarRestoreStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlrPolicyError {
    GspNotUnloadedBeforeFlr,
    WrongGpuIdentity { bdf: u16, pci_id: u32, owner_pd: u32 },
    WrongSiblingIdentity { bdf: u16, pci_id: u32 },
    SiblingForeignOwnerActive(u32),
    FlrNotSupported(u32),
    PmCapabilityUnavailable { bdf: u16 },
    NotInD0 { bdf: u16, pm_state: u16 },
    BusMasterEnabled { bdf: u16, command: u16 },
    TransactionsPending { bdf: u16 },
    InvalidBars { bdf: u16 },
    FlrTimeout,
    PostFlrIdentityMismatch { bdf: u16, expected: u32, observed: u32 },
    PostFlrOwnershipChanged { expected: u32, observed: u32 },
    PostFlrSiblingBarsCorrupted { expected: u64, observed: u64 },
}

impl FlrPolicyError {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::GspNotUnloadedBeforeFlr => "gsp_not_unloaded_before_flr",
            Self::WrongGpuIdentity { .. } => "wrong_gpu_identity",
            Self::WrongSiblingIdentity { .. } => "wrong_sibling_identity",
            Self::SiblingForeignOwnerActive(_) => "sibling_foreign_owner_active",
            Self::FlrNotSupported(_) => "flr_not_supported",
            Self::PmCapabilityUnavailable { .. } => "pm_capability_unavailable",
            Self::NotInD0 { .. } => "function_not_in_d0",
            Self::BusMasterEnabled { .. } => "bus_master_enabled",
            Self::TransactionsPending { .. } => "transactions_pending",
            Self::InvalidBars { .. } => "invalid_bars",
            Self::FlrTimeout => "flr_timeout",
            Self::PostFlrIdentityMismatch { .. } => "post_flr_identity_mismatch",
            Self::PostFlrOwnershipChanged { .. } => "post_flr_ownership_changed",
            Self::PostFlrSiblingBarsCorrupted { .. } => "post_flr_sibling_bars_corrupted",
        }
    }
}

fn check_d0(bdf: u16, pmcsr: Option<u16>) -> Result<(), FlrPolicyError> {
    let Some(word) = pmcsr else {
        return Err(FlrPolicyError::PmCapabilityUnavailable { bdf });
    };
    if word == u16::MAX {
        return Err(FlrPolicyError::PmCapabilityUnavailable { bdf });
    }
    let state = word & PCI_PMCSR_STATE_MASK;
    if state != 0 {
        return Err(FlrPolicyError::NotInD0 { bdf, pm_state: state });
    }
    Ok(())
}

fn valid_gpu_bars(bars: [u64; 3]) -> bool {
    bars[0] != 0
        && bars[0] <= u64::from(u32::MAX)
        && bars[0] & 0xfff == 0
        && bars[1] != 0
        && bars[1] != u64::MAX
        && bars[1] & 0xfff == 0
        && bars[2] != 0
        && bars[2] != u64::MAX
        && bars[2] & 0xfff == 0
}

fn valid_hda_bar(bar0: u64) -> bool {
    bar0 != 0 && bar0 <= u64::from(u32::MAX) && bar0 & 0xfff == 0
}

/// Qualify pre-FLR preconditions across `01:00.0` (GPU) and `01:00.1` (sibling HDA).
/// Produces a pure plan only; never triggers hardware FLR.
pub(crate) fn qualify_pre_flr(pre: PreFlrSnapshot) -> Result<QualifiedFlrPlan, FlrPolicyError> {
    if !pre.gsp_unloaded {
        return Err(FlrPolicyError::GspNotUnloadedBeforeFlr);
    }
    let g = pre.gpu;
    if g.bdf != X17_GPU_BDF || g.pci_id != X17_GPU_PCI_ID || g.owner_pd != GPU_PD {
        return Err(FlrPolicyError::WrongGpuIdentity { bdf: g.bdf, pci_id: g.pci_id, owner_pd: g.owner_pd });
    }
    if g.devcap & PCIE_DEVCAP_FLR == 0 {
        return Err(FlrPolicyError::FlrNotSupported(g.devcap));
    }
    check_d0(g.bdf, g.pmcsr)?;
    if g.config_command & PCI_COMMAND_BUS_MASTER != 0 {
        return Err(FlrPolicyError::BusMasterEnabled { bdf: g.bdf, command: g.config_command });
    }
    if g.transactions_pending {
        return Err(FlrPolicyError::TransactionsPending { bdf: g.bdf });
    }
    if !valid_gpu_bars(g.bars) {
        return Err(FlrPolicyError::InvalidBars { bdf: g.bdf });
    }

    let s = pre.sibling;
    if s.bdf != X17_HDA_BDF || s.pci_id != X17_HDA_PCI_ID {
        return Err(FlrPolicyError::WrongSiblingIdentity { bdf: s.bdf, pci_id: s.pci_id });
    }
    if let SiblingOwner::ForeignPd(pd) = s.owner {
        return Err(FlrPolicyError::SiblingForeignOwnerActive(pd));
    }
    check_d0(s.bdf, s.pmcsr)?;
    if s.config_command & PCI_COMMAND_BUS_MASTER != 0 {
        return Err(FlrPolicyError::BusMasterEnabled { bdf: s.bdf, command: s.config_command });
    }
    if s.transactions_pending {
        return Err(FlrPolicyError::TransactionsPending { bdf: s.bdf });
    }
    if !valid_hda_bar(s.bar0) {
        return Err(FlrPolicyError::InvalidBars { bdf: s.bdf });
    }

    Ok(QualifiedFlrPlan {
        gpu_bdf: g.bdf,
        sibling_bdf: s.bdf,
        pre_gpu_bars: g.bars,
        pre_sibling_bar0: s.bar0,
    })
}

/// Validate post-FLR config state across both `01:00.0` and `01:00.1`.
pub(crate) fn validate_post_flr(
    plan: QualifiedFlrPlan,
    post: PostFlrSnapshot,
) -> Result<PostFlrReceipt, FlrPolicyError> {
    if post.timed_out {
        return Err(FlrPolicyError::FlrTimeout);
    }
    let g = post.gpu;
    if g.bdf != plan.gpu_bdf || g.pci_id != X17_GPU_PCI_ID {
        return Err(FlrPolicyError::PostFlrIdentityMismatch {
            bdf: g.bdf,
            expected: X17_GPU_PCI_ID,
            observed: g.pci_id,
        });
    }
    if g.owner_pd != GPU_PD {
        return Err(FlrPolicyError::PostFlrOwnershipChanged {
            expected: GPU_PD,
            observed: g.owner_pd,
        });
    }
    check_d0(g.bdf, g.pmcsr)?;
    if g.config_command & PCI_COMMAND_BUS_MASTER != 0 {
        return Err(FlrPolicyError::BusMasterEnabled { bdf: g.bdf, command: g.config_command });
    }
    if g.transactions_pending {
        return Err(FlrPolicyError::TransactionsPending { bdf: g.bdf });
    }

    let s = post.sibling;
    if s.bdf != plan.sibling_bdf || s.pci_id != X17_HDA_PCI_ID {
        return Err(FlrPolicyError::PostFlrIdentityMismatch {
            bdf: s.bdf,
            expected: X17_HDA_PCI_ID,
            observed: s.pci_id,
        });
    }
    if let SiblingOwner::ForeignPd(pd) = s.owner {
        return Err(FlrPolicyError::SiblingForeignOwnerActive(pd));
    }
    check_d0(s.bdf, s.pmcsr)?;
    if s.config_command & PCI_COMMAND_BUS_MASTER != 0 {
        return Err(FlrPolicyError::BusMasterEnabled { bdf: s.bdf, command: s.config_command });
    }
    if s.transactions_pending {
        return Err(FlrPolicyError::TransactionsPending { bdf: s.bdf });
    }
    if s.bar0 != plan.pre_sibling_bar0 {
        return Err(FlrPolicyError::PostFlrSiblingBarsCorrupted {
            expected: plan.pre_sibling_bar0,
            observed: s.bar0,
        });
    }

    let bar_status = if g.bars == plan.pre_gpu_bars && g.config_command & PCI_COMMAND_MEM_SPACE != 0 {
        BarRestoreStatus::ReadyForBar0Postflight
    } else if g.bars == [0, 0, 0] || g.config_command & PCI_COMMAND_MEM_SPACE == 0 {
        BarRestoreStatus::NeedsBarAndDecodeRestore
    } else {
        return Err(FlrPolicyError::InvalidBars { bdf: g.bdf });
    };

    Ok(PostFlrReceipt {
        gpu_bdf: g.bdf,
        sibling_bdf: s.bdf,
        bar_status,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flr_settle_requires_full_ticks_after_the_write() {
        assert!(!flr_settled(0, 1000));
        assert!(!flr_settled(100, 1000));
        assert!(flr_settled(101, 1000));
        assert!(!flr_settled(34, 3000));
        assert!(flr_settled(35, 3000));
        assert!(!flr_settled(u64::MAX, 0));
    }

    const X17_GPU_BARS: [u64; 3] = [0x8300_0000, 0x60_0000_0000, 0x62_0000_0000];
    const X17_HDA_BAR0: u64 = 0x8400_0000;

    fn ok_gpu() -> GpuFunctionState {
        GpuFunctionState {
            bdf: X17_GPU_BDF,
            pci_id: X17_GPU_PCI_ID,
            owner_pd: GPU_PD,
            config_command: PCI_COMMAND_MEM_SPACE,
            devcap: 0x112c_8de1,
            transactions_pending: false,
            pmcsr: Some(0),
            bars: X17_GPU_BARS,
        }
    }

    fn ok_sibling() -> SiblingAudioState {
        SiblingAudioState {
            bdf: X17_HDA_BDF,
            pci_id: X17_HDA_PCI_ID,
            owner: SiblingOwner::Unleased,
            config_command: 0,
            transactions_pending: false,
            pmcsr: Some(0),
            bar0: X17_HDA_BAR0,
        }
    }

    #[test]
    fn qualifies_x17_function_group_and_detects_post_flr_bar_restore_need() {
        let pre = PreFlrSnapshot { gsp_unloaded: true, gpu: ok_gpu(), sibling: ok_sibling() };
        let plan = qualify_pre_flr(pre).unwrap();
        assert_eq!((plan.gpu_bdf, plan.sibling_bdf), (X17_GPU_BDF, X17_HDA_BDF));

        let post_ready = PostFlrSnapshot { timed_out: false, gpu: ok_gpu(), sibling: ok_sibling() };
        assert_eq!(
            validate_post_flr(plan, post_ready).unwrap().bar_status,
            BarRestoreStatus::ReadyForBar0Postflight
        );

        let mut cleared_gpu = ok_gpu();
        cleared_gpu.bars = [0, 0, 0];
        cleared_gpu.config_command = 0;
        let mut quiesced_sib = ok_sibling();
        quiesced_sib.owner = SiblingOwner::QuiescedGpuPd;
        let post_cleared = PostFlrSnapshot { timed_out: false, gpu: cleared_gpu, sibling: quiesced_sib };
        assert_eq!(
            validate_post_flr(plan, post_cleared).unwrap().bar_status,
            BarRestoreStatus::NeedsBarAndDecodeRestore
        );
    }

    #[test]
    fn rejects_unloaded_gsp_foreign_sibling_missing_pm_d3_bus_master_and_pending_tx() {
        let mut pre = PreFlrSnapshot { gsp_unloaded: false, gpu: ok_gpu(), sibling: ok_sibling() };
        assert_eq!(qualify_pre_flr(pre).unwrap_err().reason(), "gsp_not_unloaded_before_flr");

        pre.gsp_unloaded = true;
        pre.sibling.owner = SiblingOwner::ForeignPd(10);
        assert_eq!(qualify_pre_flr(pre), Err(FlrPolicyError::SiblingForeignOwnerActive(10)));

        // Unreadable/missing PM capability must not be encoded as D0
        pre.sibling = ok_sibling();
        pre.sibling.pmcsr = None;
        assert_eq!(qualify_pre_flr(pre), Err(FlrPolicyError::PmCapabilityUnavailable { bdf: X17_HDA_BDF }));

        pre.sibling = ok_sibling();
        pre.sibling.pmcsr = Some(3);
        assert_eq!(qualify_pre_flr(pre), Err(FlrPolicyError::NotInD0 { bdf: X17_HDA_BDF, pm_state: 3 }));

        pre.sibling = ok_sibling();
        pre.sibling.config_command = PCI_COMMAND_BUS_MASTER;
        assert_eq!(
            qualify_pre_flr(pre),
            Err(FlrPolicyError::BusMasterEnabled { bdf: X17_HDA_BDF, command: PCI_COMMAND_BUS_MASTER })
        );

        pre.sibling = ok_sibling();
        pre.gpu.transactions_pending = true;
        assert_eq!(qualify_pre_flr(pre), Err(FlrPolicyError::TransactionsPending { bdf: X17_GPU_BDF }));
    }

    #[test]
    fn rejects_post_flr_ownership_change_timeout_identity_loss_and_corrupted_sibling_bar() {
        let plan = qualify_pre_flr(PreFlrSnapshot { gsp_unloaded: true, gpu: ok_gpu(), sibling: ok_sibling() }).unwrap();

        // Changed/foreign GPU owner_pd after FLR is rejected
        let mut stolen_gpu = ok_gpu();
        stolen_gpu.owner_pd = 1;
        assert_eq!(
            validate_post_flr(plan, PostFlrSnapshot { timed_out: false, gpu: stolen_gpu, sibling: ok_sibling() }),
            Err(FlrPolicyError::PostFlrOwnershipChanged { expected: GPU_PD, observed: 1 })
        );

        let post_to = PostFlrSnapshot { timed_out: true, gpu: ok_gpu(), sibling: ok_sibling() };
        assert_eq!(validate_post_flr(plan, post_to), Err(FlrPolicyError::FlrTimeout));

        let mut lost_gpu = ok_gpu();
        lost_gpu.pci_id = u32::MAX;
        assert_eq!(
            validate_post_flr(plan, PostFlrSnapshot { timed_out: false, gpu: lost_gpu, sibling: ok_sibling() }),
            Err(FlrPolicyError::PostFlrIdentityMismatch {
                bdf: X17_GPU_BDF,
                expected: X17_GPU_PCI_ID,
                observed: u32::MAX,
            })
        );

        let mut bad_sib = ok_sibling();
        bad_sib.bar0 = 0x8500_0000;
        assert_eq!(
            validate_post_flr(plan, PostFlrSnapshot { timed_out: false, gpu: ok_gpu(), sibling: bad_sib }),
            Err(FlrPolicyError::PostFlrSiblingBarsCorrupted {
                expected: X17_HDA_BAR0,
                observed: 0x8500_0000,
            })
        );
    }

    #[test]
    fn failed_reset_cannot_open_a_new_firmware_generation() {
        assert_eq!(next_firmware_epoch(None), Some(2));
        assert_eq!(next_firmware_epoch(Some((2, false))), None);
        assert_eq!(next_firmware_epoch(Some((2, true))), Some(3));
        assert_eq!(next_firmware_epoch(Some((u64::MAX, true))), None);
    }
}
