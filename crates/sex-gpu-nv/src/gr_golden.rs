// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Owned R535 golden GR context plan. No GPFIFO publication lives here.
//!
//! Nouveau v6.13 `engine/gr/r535.c` reserves nine context buffers, promotes
//! them on a golden C56F channel, then allocates C797 to initialize GR. Its
//! later ordinary channels borrow global physical buffers but map those
//! buffers into each channel's *own* VAS. This owner retains its host VRAM
//! allocator borrow and every reservation through uncertain RPC outcomes.

use crate::{display_vram::{GrVramReservation, HostVramEpoch},
    gr_context::{self, ContextRequirements, PromoteEntry, PromotionKind},
    layout::Range, rm::{self, GrPromotionReceipt, Session}, Clock, Error, Mmio};

const N: usize = gr_context::CONTEXT_COUNT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotPlan {
    pub id: u16,
    pub bytes: u64,
    pub reserve_bytes: u64,
    pub alignment: u64,
    pub global: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GoldenPlan {
    pub requirements: ContextRequirements,
    pub slots: [SlotPlan; N],
    pub total_reserve_bytes: u64,
}

impl GoldenPlan {
    /// Turn KGR's sizes into page-rounded VRAM reservations. The caller still
    /// needs a qualified, exclusive host VRAM epoch and inherited exclusions.
    pub fn from_kgr(requirements: ContextRequirements) -> Result<Self, Error> {
        let mut slots = [SlotPlan { id: 0, bytes: 0, reserve_bytes: 0,
            alignment: 0, global: false }; N];
        let mut total = 0u64;
        for (slot, requirement) in slots.iter_mut().zip(requirements.buffers) {
            let page = 1u64 << requirement.page_shift;
            let alignment = 1u64 << requirement.align_shift;
            let reserve_bytes = requirement.bytes.checked_next_multiple_of(page)
                .ok_or(Error::Gsp("GR context reservation size overflow"))?;
            if reserve_bytes == 0 || reserve_bytes > 1 << 30 || alignment < page
                || alignment > 1 << 30 || requirement.bytes == 0
            {
                return Err(Error::Gsp("invalid R535 golden context size/alignment"));
            }
            total = total.checked_add(reserve_bytes)
                .ok_or(Error::Gsp("GR golden context total overflow"))?;
            *slot = SlotPlan { id: requirement.promote_id, bytes: requirement.bytes,
                reserve_bytes, alignment, global: requirement.global };
        }
        Ok(Self { requirements, slots, total_reserve_bytes: total })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State { Reserved, PromotionUncertain, Promoted, InitUncertain, Ready }

/// All golden GR context VRAM stays reserved in the shared `DisplayVram`
/// allocator even if this value is dropped. Keep the allocator itself alive
/// until an independently verified reset, including on partial construction.
pub struct GoldenContext<'a> {
    epoch: HostVramEpoch<'a>,
    plan: GoldenPlan,
    buffers: [GrVramReservation; N],
    state: State,
    receipt: Option<GrPromotionReceipt>,
}

impl<'a> GoldenContext<'a> {
    pub fn reserve(mut epoch: HostVramEpoch<'a>, plan: GoldenPlan) -> Result<Self, Error> {
        let mut pending: [Option<GrVramReservation>; N] = core::array::from_fn(|_| None);
        for (slot, reservation) in pending.iter_mut().zip(plan.slots) {
            // DisplayVram records every successful slot before this token is
            // returned. An error keeps all earlier extents unavailable.
            *slot = Some(epoch.reserve_gr_context(reservation.reserve_bytes,
                reservation.alignment)?);
        }
        let buffers = pending.map(Option::unwrap);
        Ok(Self { epoch, plan, buffers, state: State::Reserved, receipt: None })
    }

    pub fn plan(&self) -> &GoldenPlan { &self.plan }

    pub fn extent(&self, id: u16) -> Option<Range> {
        self.plan.slots.iter().position(|slot| slot.id == id)
            .map(|index| self.buffers[index].extent())
    }

    /// Child channels reserve their private MAIN/PATCH buffers in the same
    /// allocator. A golden lease is borrowed only after those allocations.
    pub fn reserve_child_buffer(&mut self, bytes: u64, alignment: u64)
        -> Result<GrVramReservation, Error>
    {
        if self.state != State::Ready {
            return Err(Error::Gsp("GR golden object initialization incomplete"));
        }
        self.epoch.reserve_gr_context(bytes, alignment)
    }

    /// Submit golden context promotion only after the caller has mapped all
    /// non-private buffers in this golden channel's VAS. `mapped_va[7]` (ID 10)
    /// must be `None`; every other slot has a private GPU VA. This does not
    /// allocate C797 or prove its golden initialization completed.
    ///
    /// # Safety
    /// The caller owns the exact channel, attached VAS, nine physical extents
    /// (zeroed where KGR says initialize), GPU mappings, and a private,
    /// initialized instance/USERD/ring. Retain all
    /// of them through uncertain replies until a verified teardown/reset.
    pub unsafe fn promote(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock, client: u32,
        subdevice: u32, channel: u32, mapped_va: [Option<u64>; N],
    ) -> Result<GrPromotionReceipt, Error> {
        if self.state != State::Reserved || client != rm::CLIENT {
            return Err(Error::Gsp("golden GR promotion already attempted or wrong client"));
        }
        let mut entries = [PromoteEntry { gpu_physical: 0, gpu_virtual: 0,
            bytes: 0, physical_attr: 0, id: 0, initialize: false,
            nonmapped: false }; N];
        for (index, (entry, required)) in entries.iter_mut()
            .zip(self.plan.requirements.buffers).enumerate()
        {
            let nonmapped = required.promote_id == 10;
            let virtual_address = match (nonmapped, mapped_va[index]) {
                (true, None) => 0,
                (false, Some(va)) => va,
                _ => return Err(Error::Gsp("golden GR mapping inventory incomplete")),
            };
            let physical = self.buffers[index].extent().addr;
            *entry = PromoteEntry { gpu_physical: if required.initialize { physical } else { 0 },
                gpu_virtual: virtual_address,
                bytes: if required.initialize { required.bytes } else { 0 },
                physical_attr: if required.initialize { 4 } else { 0 },
                id: required.promote_id, initialize: required.initialize, nonmapped };
        }
        self.plan.requirements.validate_promotion(PromotionKind::Golden, &entries)?;
        let params = gr_context::encode_promotion(client, channel, &entries)?;
        self.state = State::PromotionUncertain;
        let receipt = unsafe { session.promote_gr_context(mmio, clock,
            client, subdevice, &params) }?;
        if receipt.client() != client || receipt.channel() != channel
            || receipt.entries() != N as u32
        {
            return Err(Error::Gsp("uncorrelated golden GR promotion receipt"));
        }
        if session.poll_events(mmio, clock, 16)? == 16 || session.first_fault().is_some() {
            return Err(Error::Gsp("GSP fault or saturated events after golden promotion"));
        }
        self.receipt = Some(receipt);
        self.state = State::Promoted;
        Ok(receipt)
    }

    /// Trigger the golden GR class initialization used by Nouveau, after a
    /// correlated promotion. This must finish before exposing global buffers
    /// to ordinary GR channels. Keep the golden C56F and its VAS pinned until
    /// a verified teardown or reset, including an ambiguous class reply.
    ///
    /// # Safety
    /// The promoted channel is still live in this same RM generation and
    /// owns the context mappings; no engine can race its class allocation.
    pub unsafe fn initialize_object(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock, channel: u32,
        object: u32) -> Result<rm::FreeReply, Error> {
        if self.state != State::Promoted
            || self.receipt.is_none_or(|receipt| receipt.channel() != channel)
        {
            return Err(Error::Gsp("golden GR class before promotion"));
        }
        self.state = State::InitUncertain;
        let free = unsafe { session.initialize_golden_gr_object(mmio, clock, channel, object) }?;
        if session.poll_events(mmio, clock, 16)? == 16 || session.first_fault().is_some() {
            return Err(Error::Gsp("GSP fault or saturated events after golden class init"));
        }
        self.state = State::Ready;
        Ok(free)
    }

    /// A borrowed view of global physical extents after a correlated RM
    /// promotion. Each child VAS must map them separately; golden GPU VAs
    /// cannot be carried across VAS boundaries.
    pub fn lease(&self) -> Option<GoldenLease<'_, 'a>> {
        (self.state == State::Ready).then_some(GoldenLease { owner: self })
    }
}

pub struct GoldenLease<'ctx, 'owner> { owner: &'ctx GoldenContext<'owner> }

impl GoldenLease<'_, '_> {
    pub fn global(&self, id: u16) -> Option<Range> {
        // Nouveau skips UNRESTRICTED_PRIV_ACCESS_MAP when promoting an
        // ordinary channel; it exists only in the golden context set.
        if id == 11 { return None; }
        let index = self.owner.plan.slots.iter().position(|slot| slot.id == id && slot.global)?;
        Some(self.owner.buffers[index].extent())
    }

    pub fn receipt(&self) -> GrPromotionReceipt { self.owner.receipt.unwrap() }

    /// Correlate a promoted ordinary GR channel to this initialized golden
    /// generation. This is a required gate, not a GPFIFO publish capability:
    /// the caller still needs its own mapped push/fence owner, object class,
    /// scheduled channel, fault-free epoch and bounded completion wait.
    pub fn admit_channel(&self, child: GrPromotionReceipt)
        -> Result<PromotedGrChannel, Error>
    {
        let golden = self.receipt();
        if child.client() != golden.client() || child.channel() == golden.channel()
            || child.channel() == 0 || child.entries() != (N - 1) as u32
        {
            return Err(Error::Gsp("GR channel promotion does not match golden generation"));
        }
        Ok(PromotedGrChannel { golden_channel: golden.channel(),
            channel: child.channel() })
    }
}

/// Promotion identities only. The holder cannot publish commands with this
/// token; context mappings, C797 object and channel scheduling remain separate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromotedGrChannel { golden_channel: u32, channel: u32 }

impl PromotedGrChannel {
    pub fn channel(self) -> u32 { self.channel }
    pub fn golden_channel(self) -> u32 { self.golden_channel }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn requirements() -> ContextRequirements {
        let mut raw = [0u8; gr_context::QUERY_BYTES];
        for source in [0x00, 0x10, 0x11, 0x12, 0x13, 0x14, 0x17, 0x18] {
            let at = source * 8;
            raw[at..at + 4].copy_from_slice(&0x1100u32.to_le_bytes());
        }
        gr_context::parse(&raw, 0).unwrap()
    }

    #[test]
    fn golden_plan_rounds_each_buffer_and_preserves_global_split() {
        let plan = GoldenPlan::from_kgr(requirements()).unwrap();
        assert_eq!(plan.slots[0].reserve_bytes, 0x42000);
        assert_eq!(plan.slots[1].reserve_bytes, 0x2000);
        assert_eq!(plan.slots[4].alignment, 0x2000);
        assert!(plan.slots[2].global);
        assert!(!plan.slots[0].global);
        assert_eq!(plan.slots[8].id, 11);
        assert_eq!(plan.total_reserve_bytes,
            plan.slots.iter().map(|slot| slot.reserve_bytes).sum());
    }
}
