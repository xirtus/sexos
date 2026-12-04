// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R535 INTERNAL_INTR_GET_KERNEL_TABLE, ctrl2080internal.h and engine_idx.h.
//! The firmware's GPU interrupt vector numbers are distinct from host IRQs.
use crate::{rd16, rd32, regs, rm, Clock, Error, Mmio};

mod pf;
pub use pf::{Ga104PfArmGate, Ga104PfDispatcher, Ga104PfIrqService, Ga104PfOwnershipReceipt};

const CMD: u32 = 0x20800a5c;
const ROWS: usize = 128;
const ROW_BYTES: usize = 16;
const SUBTREES: usize = 4 + ROWS * ROW_BYTES;
const PARAM_BYTES: usize = SUBTREES + 14 + 2; // seven NvU8 pairs and C tail padding

#[derive(Debug, PartialEq, Eq)]
pub enum Engine {
    Display,
    Copy(u16),
    Encode(u16),
    Gsp,
    Jpeg(u16),
    Decode(u16),
    Ofa,
    Graphics,
    Other(u16),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub engine_idx: u16,
    pub engine: Engine,
    pub pmc_intr_mask: u32,
    pub stall: u32,
    pub nonstall: u32,
}

pub struct Ga104GspRoute {
    stall: u32,
    pub nonstall: u32,
    pub pmc_intr_mask: u32,
}

const VFN: u32 = 0x00b8_0000;
const STATUS_TOP: u32 = VFN + 0x1600;
const STATUS_LEAVES: u32 = VFN + 0x1000;
const ALLOW_LEAVES: u32 = VFN + 0x1200;
const BLOCK_LEAVES: u32 = VFN + 0x1400;
const REARM_TOP: u32 = VFN + 0x1608;
const UNARM_TOP: u32 = VFN + 0x1610;
const TOP_GROUPS: u32 = 0xf;
const CE2_TOP_GROUP: u32 = 1;
const MSI_REARM: u32 = 0x0008_8704;
const IRQ_MESSAGE: u32 = 0x40;
const FALCON_RETRIGGER: u32 = regs::GSP_BASE + 0x3e8;
const FALCON_STATUS: u32 = regs::GSP_BASE + regs::falcon::IRQSTAT;
const RISCV_MASK: u32 = regs::GSP_BASE + regs::falcon::ADDR2 + regs::falcon::RISCV_IRQMASK;

pub struct Ga104Ce2Nonstall {
    vector: u8,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Ga104Ce2IrqSnapshot {
    pub vfn_top: u32,
    pub vfn_leaf: Option<u32>,
    pub routed_pending: bool,
}

/// Read-only masked-arm preflight. Raw leaf bits are visible even when the
/// VFN top is not routed; they are not evidence of PCI delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ga104Ce2MaskBaseline {
    pub top: u32,
    pub leaves: [u32; 8],
    pub falcon_status: u32,
    pub riscv_mask: u32,
}

impl Ga104Ce2MaskBaseline {
    /// A raw source behind a closed top gate is still a veto to rearming.
    pub fn clean_for_arm(&self) -> bool {
        self.top == 0 && self.leaves.iter().all(|&leaf| leaf == 0)
            && self.falcon_status & self.riscv_mask == 0
    }
}

impl Ga104Ce2Nonstall {
    pub fn vector(&self) -> u8 { self.vector }

    /// Sample every raw leaf before the allow gate. Never acknowledges, masks,
    /// or rearms a VFN bit. A failed MMIO read is not a clean baseline.
    pub fn read_masked_baseline(&self, m: &mut impl Mmio) -> Result<Ga104Ce2MaskBaseline, Error> {
        let top = m.read(STATUS_TOP);
        let mut leaves = [0; 8];
        for (i, leaf) in leaves.iter_mut().enumerate() {
            *leaf = m.read(STATUS_LEAVES + i as u32 * 4);
        }
        let falcon_status = m.read(FALCON_STATUS);
        let riscv_mask = m.read(RISCV_MASK);
        if top == u32::MAX || leaves.contains(&u32::MAX)
            || falcon_status == u32::MAX || riscv_mask == u32::MAX
        {
            return Err(Error::Gsp("unreadable masked CE2 baseline registers"));
        }
        Ok(Ga104Ce2MaskBaseline { top, leaves, falcon_status, riscv_mask })
    }

    /// One-shot, PCI-masked source experiment. The caller owns the sole PF
    /// diagnostic epoch and has masked its one plain MSI vector. All eight
    /// leaves and the Falcon enabled causes must be clear before any write.
    /// No leaf is acknowledged here. Nouveau v6.13 tu102_vfn.c supplies the
    /// allow/block and top rearm/unarm offsets; core/intr.c supplies ordering.
    pub fn validate_masked_baseline(&self, m: &mut impl Mmio) -> Result<(), Error> {
        if self.vector != 7 {
            return Err(Error::Gsp("masked CE2 arm requires verified vector 7"));
        }
        let boot = m.read(regs::PMC_BOOT_0);
        if boot == u32::MAX {
            return Err(Error::Gsp("masked CE2 arm requires clean VFN top and device"));
        }
        let sample = self.read_masked_baseline(m)?;
        if sample.top != 0 {
            return Err(Error::Gsp("masked CE2 arm requires clean VFN top and device"));
        }
        if sample.leaves.iter().any(|&leaf| leaf != 0) {
            return Err(Error::Gsp("masked CE2 arm requires all raw VFN leaves clear"));
        }
        if sample.falcon_status & sample.riscv_mask != 0 {
            return Err(Error::Gsp("masked CE2 arm requires clean GSP Falcon cause"));
        }
        Ok(())
    }

    /// Call only immediately after a successful baseline validation, while
    /// the same caller holds the exclusive PF diagnostic epoch.
    pub fn arm_masked_once(&self, m: &mut impl Mmio) {
        m.write(ALLOW_LEAVES, 1 << 7);
        m.write(REARM_TOP, TOP_GROUPS);
    }

    /// The R535 dev_vm.h EN_SET/EN_CLEAR SUBTREE(i) fields are bit-indexed.
    /// GA100's Nouveau VFN uses these TU102 register operations. This x17-only
    /// gate permits the exact stable v119 off-group state but never changes it.
    pub fn validate_group0_baseline(
        &self, first: &Ga104Ce2MaskBaseline, later: &Ga104Ce2MaskBaseline,
    ) -> Result<(), Error> {
        const EXPECTED: [u32; 8] = [0, 0, 0, 0, 0x0800_0000, 0x1ee, 0x4, 0];
        if self.vector != 7 || first != later || first.top != 0
            || first.leaves != EXPECTED || first.falcon_status != IRQ_MESSAGE
            || first.riscv_mask != 0x0104_9042
        {
            return Err(Error::Gsp("group0 CE2 arm requires exact stable x17 R535 off-group state"));
        }
        Ok(())
    }

    /// Enable only subtree 0. Caller must keep PCI MSI masked and hold the
    /// exclusive one-shot diagnostic epoch through `quiesce_group0_once`.
    pub fn arm_group0_once(&self, m: &mut impl Mmio) {
        m.write(ALLOW_LEAVES, 1 << 7);
        m.write(REARM_TOP, CE2_TOP_GROUP);
    }

    /// Read-only result gate after the verified CE2 fence. Off-group bits and
    /// Falcon state must remain exactly as at preflight; no source is acked.
    pub fn validate_group0_result(
        &self, m: &mut impl Mmio, baseline: &Ga104Ce2MaskBaseline,
    ) -> Result<(), Error> {
        let sample = self.read_masked_baseline(m)?;
        if sample.top != CE2_TOP_GROUP || sample.leaves[0] != 1 << 7
            || sample.leaves[1..] != baseline.leaves[1..]
            || sample.falcon_status != baseline.falcon_status
            || sample.riscv_mask != baseline.riscv_mask
        {
            return Err(Error::Gsp("group0 CE2 result changed off-group state or missed route"));
        }
        Ok(())
    }

    /// Acknowledge only the owned CE2 leaf after a delivered PCI notification
    /// and verified DMA fence. Recheck the complete VFN/Falcon state first;
    /// never reset GSP or an unknown off-group bit. No top rearm occurs.
    pub fn ack_group0_completed(
        &self, m: &mut impl Mmio, baseline: &Ga104Ce2MaskBaseline,
        pci_delivered: bool, fence_verified: bool,
    ) -> Result<(), Error> {
        if !pci_delivered || !fence_verified {
            return Err(Error::Gsp("CE2 leaf ack requires PCI delivery and verified fence"));
        }
        self.validate_group0_result(m, baseline)?;
        m.write(STATUS_LEAVES, 1 << 7);
        if self.observe_raw_leaf(m)? & (1 << 7) != 0 {
            return Err(Error::Gsp("CE2 leaf ack did not clear raw source"));
        }
        Ok(())
    }

    /// Undo only the group-0 top enable and CE2 leaf allow written by this
    /// probe. No other group's state or raw/GSP cause is changed.
    pub fn quiesce_group0_once(&self, m: &mut impl Mmio) {
        m.write(UNARM_TOP, CE2_TOP_GROUP);
        m.write(BLOCK_LEAVES, 1 << 7);
    }

    /// Verify the one allowed source reached the VFN top after the copy
    /// fence. This is read-only and does not consume the pending bit.
    pub fn validate_masked_result(&self, m: &mut impl Mmio) -> Result<(), Error> {
        if m.read(STATUS_TOP) != 1 {
            return Err(Error::Gsp("masked CE2 VFN top did not route only group zero"));
        }
        for leaf in 0..8 {
            let raw = m.read(STATUS_LEAVES + leaf * 4);
            if raw != if leaf == 0 { 1 << 7 } else { 0 } {
                return Err(Error::Gsp("masked CE2 result has missing or unrelated raw VFN source"));
            }
        }
        let falcon = m.read(FALCON_STATUS);
        let mask = m.read(RISCV_MASK);
        if falcon == u32::MAX || mask == u32::MAX || falcon & mask != 0 {
            return Err(Error::Gsp("masked CE2 result has unexpected GSP Falcon cause"));
        }
        Ok(())
    }

    /// Close the experiment without resetting any leaf bit, including GSP's.
    /// Invoke on both success and failure after an arm attempt. A remaining
    /// raw CE2 bit requires a new GPU epoch before another arming experiment.
    pub fn quiesce_masked_once(&self, m: &mut impl Mmio) {
        m.write(UNARM_TOP, TOP_GROUPS);
        m.write(BLOCK_LEAVES + u32::from(self.vector / 32) * 4,
            1 << (self.vector % 32));
    }

    /// Read the CE2 leaf even when the top-level group is clear. This is a
    /// diagnostic only: the raw bit is not proof of routed or PCI-delivered
    /// pending state. It never changes VFN allow, arm, or acknowledge state.
    pub fn observe_raw_leaf(&self, m: &mut impl Mmio) -> Result<u32, Error> {
        let leaf = u32::from(self.vector / 32);
        let raw = m.read(STATUS_LEAVES + leaf * 4);
        if raw == u32::MAX {
            return Err(Error::Gsp("unreadable GA104 CE2 raw interrupt leaf"));
        }
        Ok(raw)
    }

    /// Observe the PF VFN route without clearing pending state or arming it.
    /// A set bit records pending state for a route, independent of PCI delivery
    /// and the channel's DMA fence. Layout follows Nouveau v6.13 tu102_vfn.
    pub fn observe(&self, m: &mut impl Mmio) -> Result<Ga104Ce2IrqSnapshot, Error> {
        let leaf = u32::from(self.vector / 32);
        let bit = 1 << (self.vector % 32);
        let vfn_top = m.read(STATUS_TOP);
        if vfn_top == u32::MAX {
            return Err(Error::Gsp("unreadable GA104 VFN pending state"));
        }
        let vfn_leaf = if vfn_top & (1 << (leaf / 2)) != 0 {
            let pending = m.read(STATUS_LEAVES + leaf * 4);
            if pending == u32::MAX {
                return Err(Error::Gsp("unreadable GA104 CE2 interrupt leaf"));
            }
            Some(pending)
        } else {
            None
        };
        Ok(Ga104Ce2IrqSnapshot {
            vfn_top,
            vfn_leaf,
            routed_pending: vfn_leaf.is_some_and(|pending| pending & bit != 0),
        })
    }
}

/// A live GA104 PF BAR0 with exclusive ownership of all VFN top-level gates and
/// the device's plain MSI intake. Implementations must serialize the entire
/// service and own shutdown/recovery when it leaves the gates unarmed. A
/// firmware routing-table row or a masked PCI notification is insufficient.
pub trait ExclusiveGa104PlainMsi: Mmio {}

#[derive(Debug, PartialEq, Eq)]
pub enum Ga104GspIrqService {
    NoPending,
    /// The owned VFN leaf fired without an enabled Falcon cause. VFN is unarmed.
    NoFalconCause,
    Message,
    /// Unexpected enabled Falcon bits were left uncleared for owner recovery.
    UnexpectedFalcon { causes: u32, message_scheduled: bool },
    /// Another VFN source is pending. The primitive has left its bits alone.
    UnexpectedVfn { top: u32, leaf: Option<u32>, paired_leaf: Option<u32> },
}

#[derive(Debug, PartialEq, Eq)]
pub struct Ga104GspIrqSnapshot {
    pub falcon_status: u32,
    pub riscv_mask: u32,
    pub vfn_top: u32,
    pub vfn_leaf: Option<u32>,
    pub message_irq: bool,
    pub routed_pending: bool,
}

impl Ga104GspRoute {
    pub fn stall(&self) -> u32 { self.stall }

    /// Observe both sides of the route without clearing pending state or
    /// enabling delivery. Register layout follows Nouveau v6.13's
    /// ga100_vfn, tu102_vfn_intr_pending, and ga102_gsp_flcn.
    pub fn observe(&self, m: &mut impl Mmio) -> Result<Ga104GspIrqSnapshot, Error> {
        let stall_leaf = self.stall / 32;
        let stall_bit = 1 << (self.stall % 32);
        let vfn_top = m.read(STATUS_TOP);
        let falcon_status = m.read(FALCON_STATUS);
        let riscv_mask = m.read(RISCV_MASK);
        if [vfn_top, falcon_status, riscv_mask].contains(&u32::MAX) {
            return Err(Error::Gsp("unreadable GA104 GSP interrupt registers"));
        }

        let vfn_leaf = if vfn_top & (1 << (stall_leaf / 2)) != 0 {
            let leaf = m.read(STATUS_LEAVES + stall_leaf * 4);
            if leaf == u32::MAX {
                return Err(Error::Gsp("unreadable GA104 GSP interrupt leaf"));
            }
            Some(leaf)
        } else {
            None
        };
        Ok(Ga104GspIrqSnapshot {
            falcon_status,
            riscv_mask,
            vfn_top,
            vfn_leaf,
            message_irq: falcon_status & riscv_mask & IRQ_MESSAGE != 0,
            routed_pending: vfn_leaf.is_some_and(|leaf| leaf & stall_bit != 0),
        })
    }

    /// Service a delivered plain MSI under the caller's exclusive ownership.
    ///
    /// Linux v6.13 Nouveau core/intr.c and subdev/vfn/tu102.c define the
    /// top-level envelope and leaf reset. GA104's gp100 PCI rearm is BAR0
    /// 0x88704 (subdev/pci/gp100.c and nv40.c). R535's GSP handler clears the
    /// message bit before scheduling work and retriggers via falcon/ga100.c.
    /// The callback must enqueue work without draining the queue synchronously.
    ///
    /// Unexpected causes and unreadable registers leave VFN unarmed. Unlike
    /// Nouveau's complete dispatcher, this primitive has no policy to mask
    /// unknown Falcon causes or to disable an unrelated VFN leaf.
    pub fn service_plain_msi(
        &self,
        m: &mut impl ExclusiveGa104PlainMsi,
        schedule_message: impl FnOnce(),
    ) -> Result<Ga104GspIrqService, Error> {
        use Ga104GspIrqService::*;
        let leaf = self.stall / 32;
        let bit = 1 << (self.stall % 32);
        let group = 1 << (leaf / 2);
        let leaf_reg = STATUS_LEAVES + leaf * 4;
        let paired_reg = STATUS_LEAVES + (leaf ^ 1) * 4;

        m.write(UNARM_TOP, TOP_GROUPS);
        m.write(MSI_REARM, 0);
        let top = m.read(STATUS_TOP);
        if top == u32::MAX {
            return Err(Error::Gsp("unreadable GA104 VFN pending state"));
        }
        if top & !group != 0 {
            return Ok(UnexpectedVfn { top, leaf: None, paired_leaf: None });
        }
        if top == 0 {
            m.write(REARM_TOP, TOP_GROUPS);
            return Ok(NoPending);
        }

        let pending = m.read(leaf_reg);
        let paired = m.read(paired_reg);
        if [pending, paired, m.read(regs::PMC_BOOT_0)].contains(&u32::MAX) {
            return Err(Error::Gsp("unreadable GA104 VFN leaf or device"));
        }
        if pending & !bit != 0 || paired != 0 {
            return Ok(UnexpectedVfn { top, leaf: Some(pending), paired_leaf: Some(paired) });
        }
        if pending == 0 {
            m.write(REARM_TOP, TOP_GROUPS);
            return Ok(NoPending);
        }

        m.write(leaf_reg, bit);
        let raw = m.read(FALCON_STATUS);
        let mask = m.read(RISCV_MASK);
        if [raw, mask].contains(&u32::MAX) {
            return Err(Error::Gsp("unreadable GA104 Falcon interrupt state"));
        }
        let enabled = raw & mask;
        let unknown = enabled & !IRQ_MESSAGE;
        let message = enabled & IRQ_MESSAGE != 0;
        if message {
            m.write(regs::GSP_BASE + regs::falcon::IRQSCLR, IRQ_MESSAGE);
            schedule_message();
            m.write(FALCON_RETRIGGER, 1);
        }
        if unknown != 0 {
            return Ok(UnexpectedFalcon { causes: unknown, message_scheduled: message });
        }
        if !message {
            return Ok(NoFalconCause);
        }
        m.write(REARM_TOP, TOP_GROUPS);
        Ok(Message)
    }
}

pub struct Table<'a> {
    rows: &'a [u8],
    subtrees: &'a [u8],
}

impl<'a> Table<'a> {
    fn parse(params: &'a [u8]) -> Result<Self, Error> {
        if params.len() != PARAM_BYTES {
            return Err(Error::Gsp("invalid interrupt table length"));
        }
        let count = rd32(params, 0).unwrap() as usize;
        if count > ROWS {
            return Err(Error::Gsp("invalid interrupt table count"));
        }
        Ok(Self {
            rows: &params[4..4 + count * ROW_BYTES],
            subtrees: &params[SUBTREES..SUBTREES + 14],
        })
    }

    pub fn entries(&self) -> impl ExactSizeIterator<Item = Entry> + '_ {
        self.rows.chunks_exact(ROW_BYTES).map(|row| {
            let engine_idx = rd16(row, 0).unwrap();
            let engine = match engine_idx {
                2 => Engine::Display,
                15..=24 => Engine::Copy(engine_idx - 15),
                38..=40 => Engine::Encode(engine_idx - 38),
                49 => Engine::Gsp,
                50..=57 => Engine::Jpeg(engine_idx - 50),
                64..=71 => Engine::Decode(engine_idx - 64),
                80 => Engine::Ofa,
                82 => Engine::Graphics,
                i => Engine::Other(i),
            };
            Entry {
                engine_idx,
                engine,
                pmc_intr_mask: rd32(row, 4).unwrap(),
                stall: rd32(row, 8).unwrap(),
                nonstall: rd32(row, 12).unwrap(),
            }
        })
    }

    /// The GA104 VFN has eight 32-bit leaves. Require one routable GSP stall
    /// vector and keep its firmware index distinct from the PCI MSI slot.
    pub fn ga104_gsp_route(&self) -> Result<Ga104GspRoute, Error> {
        let mut rows = self.entries().filter(|row| row.engine == Engine::Gsp);
        let route = rows.next().ok_or(Error::Gsp("missing GSP interrupt table route"))?;
        if route.stall >= 256 || rows.next().is_some() {
            return Err(Error::Gsp("invalid GA104 GSP stall route"));
        }
        Ok(Ga104GspRoute {
            stall: route.stall,
            nonstall: route.nonstall,
            pmc_intr_mask: route.pmc_intr_mask,
        })
    }

    /// Require a unique CE2 row with a valid nonstall route. The firmware's
    /// vector index is local to VFN and spans eight 32-bit leaves.
    pub fn ga104_ce2_nonstall(&self) -> Result<Ga104Ce2Nonstall, Error> {
        let mut rows = self.entries().filter(|row| row.engine == Engine::Copy(2));
        let route = rows.next().ok_or(Error::Gsp("missing CE2 interrupt table route"))?;
        let vector = u8::try_from(route.nonstall)
            .map_err(|_| Error::Gsp("invalid GA104 CE2 nonstall vector"))?;
        if rows.next().is_some() {
            return Err(Error::Gsp("duplicate CE2 interrupt table route"));
        }
        Ok(Ga104Ce2Nonstall { vector })
    }

    /// Start/end pairs in NV2080_INTR_CATEGORY order. 0xff denotes an invalid subtree.
    pub fn subtree_ranges(&self) -> impl ExactSizeIterator<Item = (u8, u8)> + '_ {
        self.subtrees.chunks_exact(2).map(|s| (s[0], s[1]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wr32;

    extern crate std;
    use core::cell::RefCell;
    use std::vec::Vec;

    #[derive(Debug, PartialEq, Eq)]
    enum Op {
        Read(u32),
        Write(u32, u32),
        Schedule,
    }

    struct IrqMmio<'a> {
        trace: &'a RefCell<Vec<Op>>,
        top: u32,
        leaf: u32,
        paired: u32,
        status: u32,
        mask: u32,
    }

    impl Mmio for IrqMmio<'_> {
        fn read(&mut self, offset: u32) -> u32 {
            self.trace.borrow_mut().push(Op::Read(offset));
            match offset {
                0xb81600 => self.top,
                0xb81014 => self.leaf,
                0xb81010 => self.paired,
                0x000000 => 0x174000a1,
                0x110008 => self.status,
                0x111528 => self.mask,
                _ => panic!("unexpected read at {offset:#x}"),
            }
        }

        fn write(&mut self, offset: u32, value: u32) {
            self.trace.borrow_mut().push(Op::Write(offset, value));
        }
    }

    impl ExclusiveGa104PlainMsi for IrqMmio<'_> {}

    fn run_irq(top: u32, leaf: u32, paired: u32, status: u32, mask: u32)
        -> (Result<Ga104GspIrqService, Error>, Vec<Op>)
    {
        let trace = RefCell::new(Vec::new());
        let route = Ga104GspRoute { stall: 191, nonstall: 0, pmc_intr_mask: 0 };
        let mut regs = IrqMmio { trace: &trace, top, leaf, paired, status, mask };
        let result = route.service_plain_msi(&mut regs, || trace.borrow_mut().push(Op::Schedule));
        (result, trace.into_inner())
    }

    #[test]
    fn ga104_service_follows_nouveau_message_ack_order() {
        use Op::*;
        // The set but masked status bit is never acknowledged.
        let (result, trace) = run_irq(4, 1 << 31, 0, 0x48, 0x40);
        assert_eq!(result.unwrap(), Ga104GspIrqService::Message);
        assert_eq!(trace, [
            Write(0xb81610, 0xf), Write(0x088704, 0), Read(0xb81600),
            Read(0xb81014), Read(0xb81010), Read(0x000000),
            Write(0xb81014, 1 << 31), Read(0x110008), Read(0x111528),
            Write(0x110004, 0x40), Schedule, Write(0x1103e8, 1), Write(0xb81608, 0xf),
        ]);
    }

    #[test]
    fn ga104_service_preserves_unknown_falcon_causes_and_leaves_intake_off() {
        use Op::*;
        for message in [false, true] {
            let enabled = 8 | if message { 0x40 } else { 0 };
            let (result, trace) = run_irq(4, 1 << 31, 0, enabled, enabled);
            assert_eq!(result.unwrap(), Ga104GspIrqService::UnexpectedFalcon {
                causes: 8,
                message_scheduled: message,
            });
            let after_mask = trace.iter().position(|op| *op == Read(0x111528)).unwrap() + 1;
            let expected: &[Op] = if message {
                &[Write(0x110004, 0x40), Schedule, Write(0x1103e8, 1)]
            } else {
                &[]
            };
            assert_eq!(&trace[after_mask..], expected);
        }
    }

    #[test]
    fn ga104_service_does_not_acknowledge_other_vfn_sources() {
        use Op::*;
        for (top, leaf, paired) in [(8, 0, 0), (4, 1 << 31 | 1, 0), (4, 1 << 31, 1)] {
            let (result, trace) = run_irq(top, leaf, paired, 0x40, 0x40);
            assert!(matches!(result.unwrap(), Ga104GspIrqService::UnexpectedVfn { .. }));
            assert_eq!(trace.into_iter().filter(|op| matches!(op, Write(..) | Schedule)).collect::<Vec<_>>(),
                       [Write(0xb81610, 0xf), Write(0x088704, 0)]);
        }
    }

    #[test]
    fn ga104_service_rearms_an_empty_irq_but_not_a_stale_or_unreadable_source() {
        use Op::*;
        let (result, trace) = run_irq(0, 0, 0, 0x40, 0x40);
        assert_eq!(result.unwrap(), Ga104GspIrqService::NoPending);
        assert_eq!(trace, [Write(0xb81610, 0xf), Write(0x088704, 0), Read(0xb81600), Write(0xb81608, 0xf)]);
        let (result, trace) = run_irq(4, 1 << 31, 0, 0x40, 0);
        assert_eq!(result.unwrap(), Ga104GspIrqService::NoFalconCause);
        assert_eq!(trace.last(), Some(&Read(0x111528)));
        let (result, trace) = run_irq(4, u32::MAX, 0, 0x40, 0x40);
        assert!(result.is_err());
        assert!(!trace.contains(&Write(0xb81014, 1 << 31)));
        assert!(!trace.contains(&Write(0xb81608, 0xf)));
    }

    #[test]
    fn ga104_route_requires_one_in_range_gsp_stall_vector() {
        let mut bytes = [0; PARAM_BYTES];
        let route = |bytes: &[u8]| Table::parse(bytes).unwrap().ga104_gsp_route();
        assert!(route(&bytes).is_err());
        wr32(&mut bytes, 0, 1);
        wr32(&mut bytes, 4, 49);
        wr32(&mut bytes, 12, 255);
        assert_eq!(route(&bytes).unwrap().stall, 255);
        wr32(&mut bytes, 12, 256);
        assert!(route(&bytes).is_err());
        wr32(&mut bytes, 12, 255);
        wr32(&mut bytes, 0, 2);
        wr32(&mut bytes, 4 + ROW_BYTES, 49);
        assert!(route(&bytes).is_err());
    }

    #[test]
    fn ga104_ce2_route_uses_the_unique_nonstall_vector() {
        let mut bytes = [0; PARAM_BYTES];
        let route = |bytes: &[u8]| Table::parse(bytes).unwrap().ga104_ce2_nonstall();
        wr32(&mut bytes, 0, 2);
        wr32(&mut bytes, 4, 16);
        wr32(&mut bytes, 16, 6);
        wr32(&mut bytes, 4 + ROW_BYTES, 18);
        wr32(&mut bytes, 16 + ROW_BYTES, 8);
        assert!(route(&bytes).is_err());

        wr32(&mut bytes, 4 + ROW_BYTES, 17);
        wr32(&mut bytes, 12 + ROW_BYTES, u32::MAX);
        for vector in [0, 7, 255] {
            wr32(&mut bytes, 16 + ROW_BYTES, vector);
            assert_eq!(u32::from(route(&bytes).unwrap().vector()), vector);
        }
        for vector in [256, u32::MAX] {
            wr32(&mut bytes, 16 + ROW_BYTES, vector);
            assert!(route(&bytes).is_err());
        }
        wr32(&mut bytes, 16 + ROW_BYTES, 7);
        wr32(&mut bytes, 4, 17);
        assert!(route(&bytes).is_err());
    }

    #[test]
    fn masked_ce2_arm_requires_all_raw_leaves_clean_and_only_touches_owned_allow_bit() {
        struct Registers { top: u32, leaves: [u32; 8], falcon: u32, mask: u32, writes: Vec<(u32, u32)> }
        impl Mmio for Registers {
            fn read(&mut self, reg: u32) -> u32 {
                match reg {
                    STATUS_TOP => self.top,
                    STATUS_LEAVES..=0xb8101c => self.leaves[((reg - STATUS_LEAVES) / 4) as usize],
                    regs::PMC_BOOT_0 => 0x1740_00a1,
                    FALCON_STATUS => self.falcon,
                    RISCV_MASK => self.mask,
                    _ => panic!("unexpected read {reg:#x}"),
                }
            }
            fn write(&mut self, reg: u32, value: u32) { self.writes.push((reg, value)); }
        }
        let clean = || Registers { top: 0, leaves: [0; 8], falcon: 0, mask: IRQ_MESSAGE, writes: Vec::new() };
        let route = Ga104Ce2Nonstall { vector: 7 };
        let mut m = clean();
        route.validate_masked_baseline(&mut m).unwrap();
        route.arm_masked_once(&mut m);
        assert_eq!(m.writes, [(ALLOW_LEAVES, 0x80), (REARM_TOP, TOP_GROUPS)]);
        route.quiesce_masked_once(&mut m);
        assert_eq!(&m.writes[2..], &[(UNARM_TOP, TOP_GROUPS), (BLOCK_LEAVES, 0x80)]);
        assert!(!m.writes.iter().any(|(reg, _)| *reg >= STATUS_LEAVES && *reg < ALLOW_LEAVES));

        let mut m = clean();
        m.leaves[4] = 1 << 27;
        m.falcon = IRQ_MESSAGE;
        let sample = route.read_masked_baseline(&mut m).unwrap();
        assert_eq!(sample.leaves[4], 1 << 27);
        assert_eq!(sample.falcon_status & sample.riscv_mask, IRQ_MESSAGE);
        assert!(!sample.clean_for_arm());
        assert!(m.writes.is_empty());
        m.leaves[7] = u32::MAX;
        assert!(route.read_masked_baseline(&mut m).is_err());
        assert!(m.writes.is_empty());
        let mut m = clean();
        assert!(route.read_masked_baseline(&mut m).unwrap().clean_for_arm());
        m.top = 1;
        assert!(!route.read_masked_baseline(&mut m).unwrap().clean_for_arm());
        assert!(m.writes.is_empty());

        for dirty in 0..10 {
            let mut m = clean();
            if dirty < 8 { m.leaves[dirty] = 1; }
            else if dirty == 8 { m.top = 1; }
            else { m.falcon = IRQ_MESSAGE; }
            assert!(route.validate_masked_baseline(&mut m).is_err());
            assert!(m.writes.is_empty());
        }
        let mut m = clean();
        assert!(Ga104Ce2Nonstall { vector: 8 }.validate_masked_baseline(&mut m).is_err());
        assert!(m.writes.is_empty());

        let mut m = clean();
        m.top = 1;
        m.leaves[0] = 0x80;
        route.validate_masked_result(&mut m).unwrap();
        m.leaves[4] = 1;
        assert!(route.validate_masked_result(&mut m).is_err());
        m.leaves[4] = 0;
        m.top = 0;
        assert!(route.validate_masked_result(&mut m).is_err());
        assert!(m.writes.is_empty());

        // v119's off-group raw state is permitted only for a group0-only
        // experiment and must survive the result unchanged.
        let mut m = clean();
        m.leaves = [0, 0, 0, 0, 0x0800_0000, 0x1ee, 0x4, 0];
        m.falcon = IRQ_MESSAGE;
        m.mask = 0x0104_9042;
        let baseline = route.read_masked_baseline(&mut m).unwrap();
        route.validate_group0_baseline(&baseline, &baseline).unwrap();
        let mut changed = baseline;
        changed.leaves[5] ^= 1;
        assert!(route.validate_group0_baseline(&baseline, &changed).is_err());
        changed = baseline;
        changed.top = 1;
        assert!(route.validate_group0_baseline(&baseline, &changed).is_err());
        assert!(m.writes.is_empty());
        route.arm_group0_once(&mut m);
        assert_eq!(m.writes, [(ALLOW_LEAVES, 0x80), (REARM_TOP, 1)]);
        m.top = 1;
        m.leaves[0] = 0x80;
        route.validate_group0_result(&mut m, &baseline).unwrap();
        m.leaves[6] ^= 1;
        assert!(route.validate_group0_result(&mut m, &baseline).is_err());
        route.quiesce_group0_once(&mut m);
        assert_eq!(&m.writes[2..], &[(UNARM_TOP, CE2_TOP_GROUP), (BLOCK_LEAVES, 0x80)]);
        assert!(!m.writes.iter().any(|(reg, _)| *reg >= STATUS_LEAVES && *reg < ALLOW_LEAVES));
    }

    #[test]
    fn ce2_msi_ack_requires_delivered_notification_and_fence_and_preserves_offgroups() {
        struct Registers { top: u32, leaves: [u32; 8], writes: Vec<(u32, u32)> }
        impl Mmio for Registers {
            fn read(&mut self, reg: u32) -> u32 {
                match reg {
                    STATUS_TOP => self.top,
                    STATUS_LEAVES..=0xb8101c => self.leaves[((reg - STATUS_LEAVES) / 4) as usize],
                    FALCON_STATUS => IRQ_MESSAGE,
                    RISCV_MASK => 0x0104_9042,
                    _ => panic!("unexpected read {reg:#x}"),
                }
            }
            fn write(&mut self, reg: u32, value: u32) {
                self.writes.push((reg, value));
                if reg == STATUS_LEAVES { self.leaves[0] &= !value; }
            }
        }
        let baseline = Ga104Ce2MaskBaseline {
            top: 0, leaves: [0, 0, 0, 0, 0x0800_0000, 0x1ee, 0x4, 0],
            falcon_status: IRQ_MESSAGE, riscv_mask: 0x0104_9042,
        };
        let mut m = Registers { top: 1, leaves: baseline.leaves, writes: Vec::new() };
        m.leaves[0] = 0x80;
        let route = Ga104Ce2Nonstall { vector: 7 };
        assert!(route.ack_group0_completed(&mut m, &baseline, false, true).is_err());
        assert!(route.ack_group0_completed(&mut m, &baseline, true, false).is_err());
        assert!(m.writes.is_empty());
        m.leaves[5] ^= 1;
        assert!(route.ack_group0_completed(&mut m, &baseline, true, true).is_err());
        assert!(m.writes.is_empty());
        m.leaves[5] ^= 1;
        route.ack_group0_completed(&mut m, &baseline, true, true).unwrap();
        assert_eq!(m.writes, [(STATUS_LEAVES, 0x80)]);
        assert_eq!(m.leaves[0], 0);
        assert_eq!(&m.leaves[1..], &baseline.leaves[1..]);
        route.quiesce_group0_once(&mut m);
        m.top = 0; // Model the verified post-cleanup readback, not the write itself.
        let clean = route.read_masked_baseline(&mut m).unwrap();
        route.validate_group0_baseline(&baseline, &clean).unwrap();
        m.leaves[6] ^= 1;
        let changed = route.read_masked_baseline(&mut m).unwrap();
        assert!(route.validate_group0_baseline(&baseline, &changed).is_err());
        m.leaves[6] ^= 1;
        route.arm_group0_once(&mut m);
        m.top = 1;
        m.leaves[0] = 0x80;
        route.ack_group0_completed(&mut m, &baseline, true, true).unwrap();
        route.quiesce_group0_once(&mut m);
        assert_eq!(m.writes, [
            (STATUS_LEAVES, 0x80), (UNARM_TOP, 1), (BLOCK_LEAVES, 0x80),
            (ALLOW_LEAVES, 0x80), (REARM_TOP, 1), (STATUS_LEAVES, 0x80),
            (UNARM_TOP, 1), (BLOCK_LEAVES, 0x80),
        ]);
    }

    #[test]
    fn ga104_ce2_observation_reads_only_the_selected_leaf_when_its_group_is_pending() {
        struct Registers<'a>(&'a [(u32, u32)]);
        impl Mmio for Registers<'_> {
            fn read(&mut self, reg: u32) -> u32 {
                let ((expected_reg, value), rest) = self.0.split_first().expect("unexpected read");
                assert_eq!(reg, *expected_reg);
                self.0 = rest;
                *value
            }
            fn write(&mut self, _: u32, _: u32) {
                panic!("CE2 observation wrote to hardware");
            }
        }

        for (vector, top, leaf_reg) in [(7, 1, 0xb81000), (255, 8, 0xb8101c)] {
            let route = Ga104Ce2Nonstall { vector };
            let mut regs = Registers(&[(0xb81600, top ^ 0b1111)]);
            let snapshot = route.observe(&mut regs).unwrap();
            assert_eq!(snapshot.vfn_leaf, None);
            assert!(!snapshot.routed_pending);
            let bit = 1u32 << (vector % 32);
            for leaf in [1, 1 | bit] {
                let reads = [(0xb81600, top), (leaf_reg, leaf)];
                let mut regs = Registers(&reads);
                let snapshot = route.observe(&mut regs).unwrap();
                assert!(regs.0.is_empty());
                assert_eq!(snapshot.vfn_top, top);
                assert_eq!(snapshot.vfn_leaf, Some(leaf));
                assert_eq!(snapshot.routed_pending, leaf & bit != 0);
            }
            assert!(route.observe(&mut Registers(&[(0xb81600, u32::MAX)])).is_err());
            assert!(route.observe(&mut Registers(&[(0xb81600, top), (leaf_reg, u32::MAX)])).is_err());
        }
    }

    #[test]
    fn ga104_ce2_raw_leaf_observation_is_read_only_and_independent_of_top() {
        struct Registers { reads: usize }
        impl Mmio for Registers {
            fn read(&mut self, reg: u32) -> u32 {
                assert_eq!(reg, 0xb81000);
                self.reads += 1;
                1 << 7
            }
            fn write(&mut self, _: u32, _: u32) {
                panic!("raw CE2 observation wrote to hardware");
            }
        }
        let mut regs = Registers { reads: 0 };
        let route = Ga104Ce2Nonstall { vector: 7 };
        assert_eq!(route.observe_raw_leaf(&mut regs).unwrap(), 1 << 7);
        assert_eq!(regs.reads, 1);
    }

    #[test]
    fn ga104_snapshot_distinguishes_falcon_and_vfn_and_never_writes() {
        struct Registers { top: u32, mask: u32, leaf: Option<u32> }
        impl Mmio for Registers {
            fn read(&mut self, reg: u32) -> u32 {
                match reg {
                    0xb81600 => self.top,
                    0x110008 => 0x40,
                    0x111528 => self.mask,
                    0xb81014 => self.leaf.expect("leaf group was clear"),
                    _ => panic!("unexpected register {reg:#x}"),
                }
            }
            fn write(&mut self, _: u32, _: u32) {
                panic!("snapshot wrote to hardware");
            }
        }
        let route = Ga104GspRoute { stall: 191, nonstall: 0, pmc_intr_mask: 0 };
        let mut regs = Registers { top: 4, mask: 0, leaf: Some(1 << 31) };
        let snapshot = route.observe(&mut regs).unwrap();
        assert!(!snapshot.message_irq && snapshot.routed_pending);
        regs.mask = 0x40;
        regs.top = 8;
        regs.leaf = None;
        let snapshot = route.observe(&mut regs).unwrap();
        assert!(snapshot.message_irq && !snapshot.routed_pending);
        regs.top = 4;
        regs.leaf = Some(u32::MAX);
        assert!(route.observe(&mut regs).is_err());
    }
}

impl rm::Session<'_, '_> {
    /// Query the GSP internal subdevice after static_info. The returned table
    /// borrows the receive buffer until the caller finishes enumerating it.
    pub fn interrupt_table(
        &mut self,
        m: &mut impl Mmio,
        c: &mut impl Clock,
        info: &rm::StaticInfo,
    ) -> Result<Table<'_>, Error> {
        let mut req = [0; rm::CONTROL_HDR + PARAM_BYTES];
        rm::control_header(
            &mut req,
            info.internal_client,
            info.internal_subdevice,
            CMD,
            PARAM_BYTES,
        );
        let r = self.call(m, c, rm::FN_GSP_RM_CONTROL, &req)?;
        if r.len() < rm::CONTROL_HDR || r[..12] != req[..12] {
            return Err(Error::Gsp("unexpected interrupt table reply"));
        }
        let status = rd32(r, 12).unwrap();
        if status != 0 {
            return Err(Error::Rm { what: CMD, status });
        }
        if rd32(r, 16) != Some(PARAM_BYTES as u32) {
            return Err(Error::Gsp("invalid interrupt table parameter size"));
        }
        Table::parse(&r[rm::CONTROL_HDR..])
    }
}
