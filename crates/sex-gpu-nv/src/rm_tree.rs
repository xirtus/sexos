// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Retained R535 ROOT/DEVICE/SUBDEVICE trees for golden and ordinary GR VMMs.
//!
//! This deliberately stops before VAS, C56F and promotion. Nouveau v6.13
//! `r535_mmu_promote_vmm` gives each VMM its own client/device tree. Allocation
//! uncertainty consumes this one-shot owner; dropping it performs no RM FREE.

use core::sync::atomic::{AtomicBool, Ordering};
use crate::{rd32, rm::{self, Session}, wr32, Clock, Error, Mmio};

/// The boot tree uses `0xc1d00001`. RM scopes the device/subdevice handles
/// below each client, as in Nouveau's `r535_gsp_client_device_ctor`.
pub const FRESH_CLIENT: u32 = 0xc1d0_0002;
pub const CHILD_CLIENT: u32 = 0xc1d0_0003;
pub const FRESH_DEVICE: u32 = rm::DEVICE;
pub const FRESH_SUBDEVICE: u32 = rm::SUBDEVICE;

static CLAIMED: AtomicBool = AtomicBool::new(false);
static CHILD_CLAIMED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    New,
    RootAttempted,
    RootAllocated,
    DeviceAttempted,
    DeviceAllocated,
    SubdeviceAttempted,
    Ready,
}

/// Retain this owner and its RM session through any ambiguous result. There is
/// no retry, drop-time FREE or public teardown until quiescence is proved.
pub struct RmTree { client: u32, phase: Phase }

impl RmTree {
    /// Claims the golden VMM client ID for this service lifetime. The claim
    /// is intentionally never released, even on allocation failure or drop.
    pub fn claim() -> Result<Self, Error> {
        Self::claim_client(FRESH_CLIENT, &CLAIMED)
    }

    /// Claims the separate ordinary VMM client for this service lifetime.
    pub fn claim_child() -> Result<Self, Error> {
        Self::claim_client(CHILD_CLIENT, &CHILD_CLAIMED)
    }

    fn claim_client(client: u32, claim: &AtomicBool) -> Result<Self, Error> {
        claim.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::Gsp("fresh GR RM client already claimed"))?;
        Ok(Self { client, phase: Phase::New })
    }

    pub fn phase(&self) -> Phase { self.phase }

    /// This read-only identity is available only after all three correlated
    /// ALLOC replies. It does not authorize VAS/channel allocation.
    pub fn identity(&self) -> Option<(u32, u32, u32)> {
        (self.phase == Phase::Ready).then_some((self.client, FRESH_DEVICE, FRESH_SUBDEVICE))
    }

    /// Allocate ROOT -> DEVICE -> SUBDEVICE. Mark each step attempted before
    /// sending it, so a timeout or malformed reply cannot be retried with the
    /// same handles. The caller must retain this owner and session afterward.
    pub fn open(&mut self, session: &mut Session<'_, '_>, mmio: &mut impl Mmio,
        clock: &mut impl Clock) -> Result<(), Error> {
        if self.phase != Phase::New || session.first_fault().is_some() {
            return Err(Error::Gsp("fresh GR RM tree not in a clean initial state"));
        }
        let client = self.client;
        self.open_with(|step| {
            alloc_step(session, mmio, clock, client, step)?;
            if session.first_fault().is_some() {
                return Err(Error::Gsp("GSP fault during fresh GR RM tree allocation"));
            }
            Ok(())
        })
    }

    fn open_with(&mut self, mut allocate: impl FnMut(Step) -> Result<(), Error>) -> Result<(), Error> {
        if self.phase != Phase::New {
            return Err(Error::Gsp("fresh GR RM tree already attempted"));
        }
        self.phase = Phase::RootAttempted;
        allocate(Step::Root)?;
        self.phase = Phase::RootAllocated;
        self.phase = Phase::DeviceAttempted;
        allocate(Step::Device)?;
        self.phase = Phase::DeviceAllocated;
        self.phase = Phase::SubdeviceAttempted;
        allocate(Step::Subdevice)?;
        self.phase = Phase::Ready;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Step { Root, Device, Subdevice }

impl Step {
    fn identity(self, client: u32) -> (u32, u32, u32, u32) {
        match self {
            Self::Root => (client, client, client, rm::NV01_ROOT),
            Self::Device => (client, client, FRESH_DEVICE, rm::NV01_DEVICE_0),
            Self::Subdevice => (client, FRESH_DEVICE, FRESH_SUBDEVICE, rm::NV20_SUBDEVICE_0),
        }
    }

    fn params(self, client: u32) -> ([u8; 108], usize) {
        let mut bytes = [0; 108];
        let len = match self {
            Self::Root => {
                wr32(&mut bytes, 0, client);
                wr32(&mut bytes, 4, u32::MAX);
                108
            }
            Self::Device => {
                wr32(&mut bytes, 4, client);
                56
            }
            Self::Subdevice => 4,
        };
        (bytes, len)
    }
}

fn request(client: u32, step: Step) -> ([u8; rm::ALLOC_HDR + 108], usize) {
    let (client, parent, object, class) = step.identity(client);
    let (params, len) = step.params(client);
    let mut frame = [0; rm::ALLOC_HDR + 108];
    rm::alloc_request(&mut frame[..rm::ALLOC_HDR + len], client, parent,
        object, class, &params[..len]);
    (frame, rm::ALLOC_HDR + len)
}

fn acknowledge(sent: &[u8], reply: &[u8]) -> Result<(), Error> {
    let class = rd32(sent, 12).ok_or(Error::Gsp("missing fresh GR RM class"))?;
    if reply.len() < rm::ALLOC_HDR || reply[..16] != sent[..16] {
        return Err(Error::Gsp("uncorrelated fresh GR RM allocation reply"));
    }
    match rd32(reply, 16) {
        Some(0) => {},
        Some(status) => return Err(Error::Rm { what: class, status }),
        None => return Err(Error::Gsp("missing fresh GR RM status")),
    }
    let params = (sent.len() - rm::ALLOC_HDR) as u32;
    let returned = rd32(reply, 20).ok_or(Error::Gsp("missing fresh GR RM parameter size"))?;
    if !(reply.len() == rm::ALLOC_HDR && (returned == 0 || returned == params)
        || reply.len() == sent.len() && returned == params) {
        return Err(Error::Gsp("invalid fresh GR RM allocation reply length"));
    }
    Ok(())
}

fn alloc_step(session: &mut Session<'_, '_>, mmio: &mut impl Mmio,
    clock: &mut impl Clock, client: u32, step: Step) -> Result<(), Error> {
    let (frame, len) = request(client, step);
    let reply = session.call(mmio, clock, rm::FN_GSP_RM_ALLOC, &frame[..len])?;
    acknowledge(&frame[..len], reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_tree_uses_distinct_client_and_scoped_parent_chain() {
        assert_ne!(FRESH_CLIENT, rm::CLIENT);
        for (step, parent, object, class, len) in [
            (Step::Root, FRESH_CLIENT, FRESH_CLIENT, rm::NV01_ROOT, 108),
            (Step::Device, FRESH_CLIENT, FRESH_DEVICE, rm::NV01_DEVICE_0, 56),
            (Step::Subdevice, FRESH_DEVICE, FRESH_SUBDEVICE, rm::NV20_SUBDEVICE_0, 4),
        ] {
            let (frame, used) = request(FRESH_CLIENT, step);
            assert_eq!(used, rm::ALLOC_HDR + len);
            assert_eq!(rd32(&frame, 0), Some(FRESH_CLIENT));
            assert_eq!(rd32(&frame, 4), Some(parent));
            assert_eq!(rd32(&frame, 8), Some(object));
            assert_eq!(rd32(&frame, 12), Some(class));
            assert_eq!(rd32(&frame, 20), Some(len as u32));
        }
        let (root, _) = request(FRESH_CLIENT, Step::Root);
        let (device, _) = request(FRESH_CLIENT, Step::Device);
        assert_eq!(rd32(&root, rm::ALLOC_HDR), Some(FRESH_CLIENT));
        assert_eq!(rd32(&root, rm::ALLOC_HDR + 4), Some(u32::MAX));
        assert_eq!(rd32(&device, rm::ALLOC_HDR + 4), Some(FRESH_CLIENT));
    }

    #[test]
    fn replies_must_match_object_and_status_before_admission() {
        let (frame, len) = request(FRESH_CLIENT, Step::Device);
        let mut full = frame;
        assert!(acknowledge(&frame[..len], &full[..len]).is_ok());
        full[8] ^= 1;
        assert!(acknowledge(&frame[..len], &full[..len]).is_err());
        full[8] ^= 1;
        wr32(&mut full, 16, 31);
        assert!(matches!(acknowledge(&frame[..len], &full[..len]),
            Err(Error::Rm { status: 31, .. })));
        let header = &frame[..rm::ALLOC_HDR];
        assert!(acknowledge(&frame[..len], header).is_ok());
        assert!(acknowledge(&frame[..len], &header[..31]).is_err());
    }

    #[test]
    fn only_fully_allocated_tree_exposes_identity() {
        let mut tree = RmTree { client: FRESH_CLIENT, phase: Phase::New };
        for phase in [Phase::New, Phase::RootAttempted, Phase::RootAllocated,
            Phase::DeviceAttempted, Phase::DeviceAllocated, Phase::SubdeviceAttempted] {
            tree.phase = phase;
            assert_eq!(tree.identity(), None);
        }
        tree.phase = Phase::Ready;
        assert_eq!(tree.identity(), Some((FRESH_CLIENT, FRESH_DEVICE, FRESH_SUBDEVICE)));
    }

    #[test]
    fn ordinary_vmm_has_an_independent_one_shot_client() {
        let tree = RmTree::claim_child().unwrap();
        assert_eq!(tree.client, CHILD_CLIENT);
        let (child, used) = request(tree.client, Step::Device);
        let (golden, _) = request(FRESH_CLIENT, Step::Device);
        assert_eq!(rd32(&child, 0), Some(CHILD_CLIENT));
        assert_eq!(rd32(&child, 4), Some(CHILD_CLIENT));
        assert_eq!(rd32(&child, 8), rd32(&golden, 8));
        assert_eq!(rd32(&child, rm::ALLOC_HDR + 4), Some(CHILD_CLIENT));
        assert!(acknowledge(&child[..used], &golden[..used]).is_err());
        drop(tree);
        assert!(RmTree::claim_child().is_err());
    }

    #[test]
    fn dropped_claim_cannot_reuse_fresh_client_in_same_process() {
        let tree = RmTree::claim().unwrap();
        assert_eq!(tree.phase(), Phase::New);
        drop(tree);
        assert!(RmTree::claim().is_err());
    }

    #[test]
    fn uncertain_device_reply_blocks_reuse_and_identity() {
        let mut tree = RmTree { client: FRESH_CLIENT, phase: Phase::New };
        let mut calls = 0;
        assert!(tree.open_with(|_| {
            calls += 1;
            if calls == 2 { Err(Error::Gsp("simulated uncertain reply")) } else { Ok(()) }
        }).is_err());
        assert_eq!(calls, 2);
        assert_eq!(tree.phase(), Phase::DeviceAttempted);
        assert_eq!(tree.identity(), None);
        assert!(tree.open_with(|_| panic!("must not retry")).is_err());
    }
}
