// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Shared GA104 PF VFN service envelope. Host tested; no production caller.
use super::*;

/// One owner of the plain MSI intake and all VFN top gates must serialize this
/// dispatcher. Its construction requires the GSP and CE2 routes from one R535
/// table. It does not allow a leaf, rearm at boot, or unmask PCI delivery.
pub struct Ga104PfDispatcher {
    gsp: u8,
    ce2: u8,
}

/// Classification of raw VFN state, independent of top routing or PCI MSI.
/// A named vector is not yet an acknowledgment grant: GSP also needs its
/// Falcon cause and CE2 needs a completed fence plus shared-PF ownership.
#[derive(Debug, PartialEq, Eq)]
pub struct Ga104PfOwnershipReceipt {
    pub top: u32,
    pub gsp_raw: bool,
    pub ce2_raw: bool,
    pub unknown_raw: [u32; 8],
    pub falcon_enabled: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Ga104PfArmGate {
    Clean,
    UnknownRaw,
    GspRaw,
    Ce2Raw,
    FalconCause,
    TopPending,
}

impl Ga104PfOwnershipReceipt {
    /// This gate is deliberately stricter than a delivered-IRQ dispatcher:
    /// even a known but unacknowledged raw source vetoes initial top rearm.
    pub fn arm_gate(&self) -> Ga104PfArmGate {
        if self.unknown_raw.iter().any(|&bits| bits != 0) { return Ga104PfArmGate::UnknownRaw; }
        if self.gsp_raw { return Ga104PfArmGate::GspRaw; }
        if self.ce2_raw { return Ga104PfArmGate::Ce2Raw; }
        if self.falcon_enabled != 0 { return Ga104PfArmGate::FalconCause; }
        if self.top != 0 { return Ga104PfArmGate::TopPending; }
        Ga104PfArmGate::Clean
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Ga104PfIrqService {
    NoPending,
    Handled { gsp: bool, ce2: bool },
    /// VFN remains unarmed. No leaf or Falcon source has been acknowledged.
    UnexpectedVfn { top: u32, leaves: [u32; 8] },
    /// VFN remains unarmed. No source has been acknowledged.
    NoGspMessage,
    /// VFN remains unarmed. No source has been acknowledged.
    UnexpectedFalcon { enabled: u32 },
    /// VFN remains unarmed. Caller must verify the in-flight fence first.
    Ce2FencePending,
}

impl Table<'_> {
    pub fn ga104_pf_dispatcher(&self) -> Result<Ga104PfDispatcher, Error> {
        let gsp = self.ga104_gsp_route()?.stall;
        let ce2 = self.ga104_ce2_nonstall()?.vector;
        if gsp == u32::from(ce2) {
            return Err(Error::Gsp("GSP and CE2 share a VFN vector"));
        }
        Ok(Ga104PfDispatcher { gsp: gsp as u8, ce2 })
    }
}

impl Ga104PfDispatcher {
    pub fn gsp_vector(&self) -> u8 { self.gsp }
    pub fn ce2_vector(&self) -> u8 { self.ce2 }

    /// Classify a read-only all-leaf sample from the same GPU epoch as the
    /// R535 table that created this dispatcher. No MMIO operation occurs.
    pub fn classify_raw(&self, sample: &Ga104Ce2MaskBaseline) -> Ga104PfOwnershipReceipt {
        let mut unknown_raw = sample.leaves;
        let gsp_leaf = usize::from(self.gsp / 32);
        let gsp_bit = 1u32 << (self.gsp % 32);
        let ce2_leaf = usize::from(self.ce2 / 32);
        let ce2_bit = 1u32 << (self.ce2 % 32);
        let gsp_raw = unknown_raw[gsp_leaf] & gsp_bit != 0;
        let ce2_raw = unknown_raw[ce2_leaf] & ce2_bit != 0;
        unknown_raw[gsp_leaf] &= !gsp_bit;
        unknown_raw[ce2_leaf] &= !ce2_bit;
        Ga104PfOwnershipReceipt {
            top: sample.top, gsp_raw, ce2_raw, unknown_raw,
            falcon_enabled: sample.falcon_status & sample.riscv_mask,
        }
    }

    /// Service one delivered plain MSI. The caller must hold exclusive PF
    /// interrupt ownership, preserve DMA buffers until `ce2_fence_complete`
    /// confirms the batch, and quiesce/recover the route on a fail-closed
    /// result. The callback must enqueue GSP work without draining it here.
    ///
    /// Order follows Nouveau core/intr.c: unarm VFN, rearm PCI MSI hardware,
    /// snapshot active leaves, acknowledge only owned validated bits, then
    /// rearm VFN. Unknown status never receives a leaf reset or VFN rearm.
    pub fn service_plain_msi(
        &self,
        m: &mut impl ExclusiveGa104PlainMsi,
        ce2_fence_complete: impl FnOnce() -> bool,
        schedule_gsp: impl FnOnce(),
    ) -> Result<Ga104PfIrqService, Error> {
        use Ga104PfIrqService::*;
        m.write(UNARM_TOP, TOP_GROUPS);
        m.write(MSI_REARM, 0);
        let top = m.read(STATUS_TOP);
        if top == u32::MAX {
            return Err(Error::Gsp("unreadable GA104 VFN pending state"));
        }
        let mut leaves = [0u32; 8];
        for group in 0..4 {
            if top & (1 << group) == 0 { continue; }
            for leaf in [group * 2, group * 2 + 1] {
                let raw = m.read(STATUS_LEAVES + leaf * 4);
                if raw == u32::MAX {
                    return Err(Error::Gsp("unreadable GA104 VFN interrupt leaf"));
                }
                leaves[leaf as usize] = raw;
            }
        }

        let gsp_leaf = usize::from(self.gsp / 32);
        let gsp_bit = 1u32 << (self.gsp % 32);
        let ce2_leaf = usize::from(self.ce2 / 32);
        let ce2_bit = 1u32 << (self.ce2 % 32);
        let mut owned = [0u32; 8];
        owned[gsp_leaf] |= gsp_bit;
        owned[ce2_leaf] |= ce2_bit;
        if top & !TOP_GROUPS != 0 || leaves.iter().zip(owned).any(|(pending, mask)| pending & !mask != 0) {
            return Ok(UnexpectedVfn { top, leaves });
        }
        let gsp = leaves[gsp_leaf] & gsp_bit != 0;
        let ce2 = leaves[ce2_leaf] & ce2_bit != 0;
        if !gsp && !ce2 {
            m.write(REARM_TOP, TOP_GROUPS);
            return Ok(NoPending);
        }
        if m.read(regs::PMC_BOOT_0) == u32::MAX {
            return Err(Error::Gsp("unreadable GA104 device during interrupt"));
        }
        if gsp {
            let raw = m.read(FALCON_STATUS);
            let mask = m.read(RISCV_MASK);
            if [raw, mask].contains(&u32::MAX) {
                return Err(Error::Gsp("unreadable GA104 Falcon interrupt state"));
            }
            let enabled = raw & mask;
            if enabled & !IRQ_MESSAGE != 0 {
                return Ok(UnexpectedFalcon { enabled });
            }
            if enabled & IRQ_MESSAGE == 0 {
                return Ok(NoGspMessage);
            }
        }
        if ce2 && !ce2_fence_complete() {
            return Ok(Ce2FencePending);
        }

        if gsp {
            m.write(STATUS_LEAVES + gsp_leaf as u32 * 4, gsp_bit);
            m.write(regs::GSP_BASE + regs::falcon::IRQSCLR, IRQ_MESSAGE);
            schedule_gsp();
            m.write(FALCON_RETRIGGER, 1);
        }
        if ce2 {
            m.write(STATUS_LEAVES + ce2_leaf as u32 * 4, ce2_bit);
        }
        m.write(REARM_TOP, TOP_GROUPS);
        Ok(Handled { gsp, ce2 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Registers { top: u32, leaves: [u32; 8], falcon: u32, mask: u32, writes: [(u32, u32); 8], len: usize }
    impl Mmio for Registers {
        fn read(&mut self, reg: u32) -> u32 {
            match reg {
                STATUS_TOP => self.top,
                STATUS_LEAVES..=0xb8101c => self.leaves[((reg - STATUS_LEAVES) / 4) as usize],
                regs::PMC_BOOT_0 => 0x1720_0000,
                FALCON_STATUS => self.falcon,
                RISCV_MASK => self.mask,
                _ => panic!("unexpected read {reg:#x}"),
            }
        }
        fn write(&mut self, reg: u32, value: u32) {
            self.writes[self.len] = (reg, value);
            self.len += 1;
        }
    }
    impl ExclusiveGa104PlainMsi for Registers {}
    fn registers(top: u32, ce2: u32, gsp: u32) -> Registers {
        let mut leaves = [0; 8];
        leaves[0] = ce2;
        leaves[4] = gsp;
        Registers { top, leaves, falcon: IRQ_MESSAGE, mask: IRQ_MESSAGE, writes: [(0, 0); 8], len: 0 }
    }
    fn dispatcher() -> Ga104PfDispatcher { Ga104PfDispatcher { gsp: 155, ce2: 7 } }

    fn raw_sample() -> Ga104Ce2MaskBaseline {
        Ga104Ce2MaskBaseline { top: 0, leaves: [0; 8], falcon_status: 0, riscv_mask: IRQ_MESSAGE }
    }

    #[test]
    fn v119_raw_sources_veto_initial_arm_without_confusing_known_gsp_with_unknowns() {
        let mut sample = raw_sample();
        sample.leaves[4] = 0x0800_0000; // GSP stall vector 155.
        sample.leaves[5] = 0x1ee;       // Unowned vectors 161–168.
        sample.leaves[6] = 0x4;         // Unowned vector 194.
        sample.falcon_status = IRQ_MESSAGE;
        let receipt = dispatcher().classify_raw(&sample);
        assert!(receipt.gsp_raw);
        assert!(!receipt.ce2_raw);
        assert_eq!(receipt.unknown_raw[4], 0);
        assert_eq!(receipt.unknown_raw[5], 0x1ee);
        assert_eq!(receipt.unknown_raw[6], 0x4);
        assert_eq!(receipt.falcon_enabled, IRQ_MESSAGE);
        assert_eq!(receipt.arm_gate(), Ga104PfArmGate::UnknownRaw);
    }

    #[test]
    fn raw_ownership_gate_requires_clean_top_falcon_and_both_owned_vectors() {
        let clean = raw_sample();
        assert_eq!(dispatcher().classify_raw(&clean).arm_gate(), Ga104PfArmGate::Clean);
        let mut sample = clean;
        sample.leaves[4] = 0x0800_0000;
        assert_eq!(dispatcher().classify_raw(&sample).arm_gate(), Ga104PfArmGate::GspRaw);
        sample.leaves[4] = 0;
        sample.leaves[0] = 1 << 7;
        assert_eq!(dispatcher().classify_raw(&sample).arm_gate(), Ga104PfArmGate::Ce2Raw);
        sample.leaves[0] = 0;
        sample.falcon_status = IRQ_MESSAGE;
        assert_eq!(dispatcher().classify_raw(&sample).arm_gate(), Ga104PfArmGate::FalconCause);
        sample.falcon_status = 0;
        sample.top = 1;
        assert_eq!(dispatcher().classify_raw(&sample).arm_gate(), Ga104PfArmGate::TopPending);
    }

    #[test]
    fn ce2_ack_occurs_only_after_fence_and_before_rearm() {
        let mut m = registers(1, 1 << 7, 0);
        assert_eq!(dispatcher().service_plain_msi(&mut m, || true, || {}).unwrap(),
            Ga104PfIrqService::Handled { gsp: false, ce2: true });
        assert_eq!(&m.writes[..m.len], &[(UNARM_TOP, TOP_GROUPS), (MSI_REARM, 0),
            (STATUS_LEAVES, 1 << 7), (REARM_TOP, TOP_GROUPS)]);
        let mut m = registers(1, 1 << 7, 0);
        assert_eq!(dispatcher().service_plain_msi(&mut m, || false, || {}).unwrap(),
            Ga104PfIrqService::Ce2FencePending);
        assert_eq!(&m.writes[..m.len], &[(UNARM_TOP, TOP_GROUPS), (MSI_REARM, 0)]);
    }

    #[test]
    fn unexpected_leaf_fails_closed_without_ack_or_rearm() {
        let mut m = registers(1, 1 << 7 | 1 << 8, 0);
        assert!(matches!(dispatcher().service_plain_msi(&mut m, || true, || {}).unwrap(),
            Ga104PfIrqService::UnexpectedVfn { .. }));
        assert_eq!(&m.writes[..m.len], &[(UNARM_TOP, TOP_GROUPS), (MSI_REARM, 0)]);
    }

    #[test]
    fn unexpected_falcon_cause_fails_closed_before_either_owned_ack() {
        let mut m = registers(1 | 1 << 2, 1 << 7, 1 << (155 - 128));
        m.falcon = IRQ_MESSAGE | 0x80;
        m.mask = IRQ_MESSAGE | 0x80;
        // Both bits are enabled, so neither owner may consume the other's
        // source while Falcon state is not fully understood.
        assert_eq!(dispatcher().service_plain_msi(&mut m, || true, || {}).unwrap(),
            Ga104PfIrqService::UnexpectedFalcon { enabled: IRQ_MESSAGE | 0x80 });
        assert_eq!(&m.writes[..m.len], &[(UNARM_TOP, TOP_GROUPS), (MSI_REARM, 0)]);
        let mut m = registers(1 | 1 << 2, 1 << 7, 1 << (155 - 128));
        m.falcon = 0;
        assert_eq!(dispatcher().service_plain_msi(&mut m, || true, || {}).unwrap(),
            Ga104PfIrqService::NoGspMessage);
        assert_eq!(&m.writes[..m.len], &[(UNARM_TOP, TOP_GROUPS), (MSI_REARM, 0)]);
    }

    #[test]
    fn simultaneous_gsp_and_ce2_are_both_classified_before_ack() {
        let mut m = registers(1 | 1 << 2, 1 << 7, 1 << (155 - 128));
        let mut scheduled = false;
        assert_eq!(dispatcher().service_plain_msi(&mut m, || true, || scheduled = true).unwrap(),
            Ga104PfIrqService::Handled { gsp: true, ce2: true });
        assert!(scheduled);
        assert_eq!(&m.writes[..m.len], &[(UNARM_TOP, TOP_GROUPS), (MSI_REARM, 0),
            (STATUS_LEAVES + 16, 1 << (155 - 128)),
            (regs::GSP_BASE + regs::falcon::IRQSCLR, IRQ_MESSAGE),
            (FALCON_RETRIGGER, 1), (STATUS_LEAVES, 1 << 7),
            (REARM_TOP, TOP_GROUPS)]);
    }
}
