// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Retained R535 VAS allocation and reserved-PDE handoff for a fresh RM tree.
//!
//! This follows Nouveau v6.13 `r535_mmu_promote_vmm` only through its VAS
//! control receipt. It does not attach a golden channel or authorize GPFIFO.
//! The caller supplies already reserved, initialized local-VRAM directory
//! pages; no allocator, PRAMIN write or page-table walk is hidden here.

use core::ops::Range;
use crate::{display_vram::GrVramReservation, gr_vm::R535LocalImage, reserved_pdes::{self, Level},
    rm::{self, Session}, rm_tree::RmTree, Clock, Error, Mmio};

/// Nouveau's per-VMM VAS object handle, scoped below the fresh client.
pub const VAS_HANDLE: u32 = 0x90f1_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase { New, AllocationAttempted, Allocated, ControlAttempted, Ready }

/// Bounded raw control exchange for an offline R535 byte comparison. The
/// request survives a timeout; a malformed/oversized reply is reported with
/// its original length and is never presented as a complete capture.
pub struct ControlTrace {
    request: [u8; reserved_pdes::FRAME_BYTES],
    reply: [u8; reserved_pdes::FRAME_BYTES],
    attempted: bool,
    reply_len: Option<usize>,
}

impl ControlTrace {
    pub const fn new() -> Self {
        Self { request: [0; reserved_pdes::FRAME_BYTES],
            reply: [0; reserved_pdes::FRAME_BYTES], attempted: false, reply_len: None }
    }

    pub fn request(&self) -> Option<&[u8; reserved_pdes::FRAME_BYTES]> {
        self.attempted.then_some(&self.request)
    }

    pub fn reply(&self) -> Option<&[u8]> {
        self.reply_len.filter(|len| *len <= self.reply.len())
            .map(|len| &self.reply[..len])
    }

    pub fn reply_len(&self) -> Option<usize> { self.reply_len }
}

/// A level descriptor tied to an actual retained host VRAM reservation.
/// The reservation's `DisplayVram` owner must also remain alive in this epoch.
#[derive(Clone, Copy)]
pub struct Directory<'a> {
    level: Level,
    reservation: &'a GrVramReservation,
}

impl<'a> Directory<'a> {
    /// Validate that the copied bytes lie inside this exact reservation.
    /// This does not prove that the page contents were initialized/read back.
    pub fn new(reservation: &'a GrVramReservation, level: Level) -> Result<Self, Error> {
        let extent = reservation.extent();
        if !within_reservation(extent.addr..extent.end(), level) {
            return Err(Error::Gsp("reserved PDE level outside owned VRAM"));
        }
        Ok(Self { level, reservation })
    }

    pub fn level(&self) -> Level { self.level }
    pub fn reservation_slot(&self) -> usize { self.reservation.slot() }
}

fn within_reservation(extent: Range<u64>, level: Level) -> bool {
    level.physical >= extent.start && level.physical.checked_add(level.bytes)
        .is_some_and(|end| end <= extent.end)
}

fn disjoint(levels: &[Level]) -> bool {
    levels.iter().enumerate().all(|(index, current)| {
        !levels[..index].iter().any(|prior| {
            current.physical < prior.physical + prior.bytes
                && prior.physical < current.physical + current.bytes
        })
    })
}

/// The owner borrows the fresh RM tree and every directory reservation across
/// both RPCs, including a timeout or malformed reply. Drop never sends FREE.
pub struct R535Vas<'a> {
    tree: &'a RmTree,
    reserved: Range<u64>,
    directories: [Option<Directory<'a>>; 3],
    count: usize,
    phase: Phase,
}

impl<'a> R535Vas<'a> {
    /// Bind the three generated descriptors to the reservation covering
    /// the entire hierarchy, including the lower directories and tables.
    /// The caller still verifies VRAM readback before attempting `stage`.
    pub fn from_local_image(
        tree: &'a RmTree,
        reservation: &'a GrVramReservation,
        image: &R535LocalImage<'_>,
    ) -> Result<Self, Error> {
        let extent = reservation.extent();
        if image.local_extent() != (extent.addr..extent.end()) {
            return Err(Error::Gsp("R535 local GR image outside its reservation"));
        }
        let [root, pd2, pd1] = image.levels().map(|level| Directory::new(reservation, level));
        Self::new(tree, image.reserved_interval(), root?, pd2?, Some(pd1?))
    }

    pub fn new(tree: &'a RmTree, reserved: Range<u64>,
        first: Directory<'a>, second: Directory<'a>, third: Option<Directory<'a>>,
    ) -> Result<Self, Error> {
        let (client, _, _) = tree.identity()
            .ok_or(Error::Gsp("fresh RM tree not ready for VAS"))?;
        let directories = [Some(first), Some(second), third];
        let count = if third.is_some() { 3 } else { 2 };
        let levels = [first.level, second.level,
            third.map(|directory| directory.level).unwrap_or(first.level)];
        // Check ABI shape and overlap before any RM object is allocated.
        reserved_pdes::encode(reserved_pdes::Plan {
            client, vas: VAS_HANDLE, reserved: reserved.clone(), levels: &levels[..count],
        })?;
        if !disjoint(&levels[..count]) {
            return Err(Error::Gsp("overlapping reserved PDE level extents"));
        }
        Ok(Self { tree, reserved, directories, count, phase: Phase::New })
    }

    pub fn phase(&self) -> Phase { self.phase }
    /// GPU VA interval reserved by R535 for the server PDE copy. Other
    /// mappings in this VAS must be placed outside it.
    pub fn reserved_interval(&self) -> Range<u64> { self.reserved.clone() }
    pub fn directory_slots(&self) -> [Option<usize>; 3] {
        self.directories.map(|entry| entry.map(|directory| directory.reservation_slot()))
    }

    /// Expose the VAS only after a correlated `COPY_SERVER_RESERVED_PDES`
    /// response. It is still not a proof of physical PTE contents or a license
    /// to publish a C56F channel.
    pub fn attached_identity(&self) -> Option<(u32, u32)> {
        (self.phase == Phase::Ready).then(|| {
            let (client, _, _) = self.tree.identity().unwrap();
            (client, VAS_HANDLE)
        })
    }

    /// Physical root descriptor from the retained, acknowledged handoff.
    /// The descriptor alone does not attest the installed channel PDB.
    pub(crate) fn attached_root(&self) -> Option<u64> {
        self.attached_identity()?;
        self.directories[0].map(|directory| directory.level.physical)
    }

    fn frame(&self) -> Result<reserved_pdes::Frame, Error> {
        let (client, _, _) = self.tree.identity()
            .ok_or(Error::Gsp("fresh RM tree lost VAS parent"))?;
        let levels = [self.directories[0].unwrap().level,
            self.directories[1].unwrap().level,
            self.directories[2].map(|directory| directory.level)
                .unwrap_or(self.directories[0].unwrap().level)];
        reserved_pdes::encode(reserved_pdes::Plan {
            client, vas: VAS_HANDLE, reserved: self.reserved.clone(),
            levels: &levels[..self.count],
        })
    }

    /// Issue GPU_NEW VAS allocation then the reserved-PDE control exactly
    /// once. Attempted states remain terminal after any error. The caller must
    /// retain `self`, the fresh RM tree, `Session`, `DisplayVram`, and physical
    /// table pages until independently verified teardown or GPU reset.
    ///
    /// # Safety
    /// All directory pages have been initialized and read-back verified in
    /// local VRAM, and each page remains exclusively owned in this GPU epoch.
    /// The supplied reserved VA interval is free in this VAS. No caller can
    /// mutate the tables while GSP may copy them.
    pub unsafe fn stage(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock) -> Result<(), Error> {
        unsafe { self.stage_with_pre_control(session, mmio, clock, |_| Ok(())) }
    }

    /// Run a bounded host verification after the correlated VAS allocation
    /// and before the reserved-PDE control. Verification failure consumes
    /// the VAS owner without sending the control.
    ///
    /// # Safety
    /// The same requirements as [Self::stage] apply. The callback may read
    /// its pinned pages but must leave them stable for the GSP handoff.
    pub unsafe fn stage_with_pre_control<M: Mmio>(
        &mut self, session: &mut Session<'_, '_>, mmio: &mut M,
        clock: &mut impl Clock, verify: impl FnOnce(&mut M) -> Result<(), Error>,
    ) -> Result<(), Error> {
        unsafe { self.stage_with_pre_control_trace(session, mmio, clock, verify, None) }
    }

    /// Variant that retains the raw request and reply for a bounded serial
    /// dump after the call. The trace must stay with the VAS owner until the
    /// caller has recorded it; it is never a completion or retirement proof.
    ///
    /// # Safety
    /// The same requirements as [Self::stage] apply.
    pub unsafe fn stage_with_pre_control_trace<M: Mmio>(
        &mut self, session: &mut Session<'_, '_>, mmio: &mut M,
        clock: &mut impl Clock, verify: impl FnOnce(&mut M) -> Result<(), Error>,
        mut trace: Option<&mut ControlTrace>,
    ) -> Result<(), Error> {
        if session.first_fault().is_some() {
            return Err(Error::Gsp("GSP fault before reserved PDE VAS stage"));
        }
        let frame = self.frame()?;
        let (client, device, _) = self.tree.identity().unwrap();
        let mut verify = Some(verify);
        run_steps(&mut self.phase, |step| match step {
            Step::Allocate => {
                session.alloc_va_space(mmio, clock, client, device, VAS_HANDLE)?;
                if session.poll_events(mmio, clock, 16)? == 16
                    || session.first_fault().is_some() {
                    return Err(Error::Gsp("GSP fault or saturated events after VAS allocation"));
                }
                Ok(())
            }
            Step::Verify => verify.take().unwrap()(mmio),
            Step::Control => {
                if let Some(trace) = trace.as_deref_mut() {
                    trace.request.copy_from_slice(frame.bytes());
                    trace.attempted = true;
                }
                let reply = session.call(mmio, clock, rm::FN_GSP_RM_CONTROL, frame.bytes())?;
                if let Some(trace) = trace.as_deref_mut() {
                    trace.reply_len = Some(reply.len());
                    if reply.len() <= trace.reply.len() {
                        trace.reply[..reply.len()].copy_from_slice(reply);
                    }
                }
                frame.parse_reply(reply)?;
                if session.poll_events(mmio, clock, 16)? == 16
                    || session.first_fault().is_some() {
                    return Err(Error::Gsp("GSP fault or saturated events after reserved PDE control"));
                }
                Ok(())
            }
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Step { Allocate, Verify, Control }

fn run_steps(phase: &mut Phase, mut call: impl FnMut(Step) -> Result<(), Error>) -> Result<(), Error> {
    if *phase != Phase::New {
        return Err(Error::Gsp("reserved PDE VAS stage already attempted"));
    }
    *phase = Phase::AllocationAttempted;
    call(Step::Allocate)?;
    *phase = Phase::Allocated;
    call(Step::Verify)?;
    *phase = Phase::ControlAttempted;
    call(Step::Control)?;
    *phase = Phase::Ready;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_control_trace_never_exposes_incomplete_reply() {
        let mut trace = ControlTrace::new();
        assert!(trace.request().is_none());
        assert!(trace.reply().is_none());
        trace.attempted = true;
        trace.request[0] = 0xa5;
        assert_eq!(trace.request().unwrap()[0], 0xa5);
        trace.reply_len = Some(reserved_pdes::FRAME_BYTES + 1);
        assert!(trace.reply().is_none());
        assert_eq!(trace.reply_len(), Some(reserved_pdes::FRAME_BYTES + 1));
        trace.reply_len = Some(reserved_pdes::FRAME_BYTES);
        trace.reply[0] = 0x5a;
        assert_eq!(trace.reply().unwrap()[0], 0x5a);
    }

    #[test]
    fn allocation_uncertainty_blocks_control_and_retry() {
        let mut phase = Phase::New;
        let mut calls = 0;
        assert!(run_steps(&mut phase, |_| { calls += 1;
            Err(Error::Gsp("ambiguous RM reply")) }).is_err());
        assert_eq!(calls, 1);
        assert_eq!(phase, Phase::AllocationAttempted);
        assert!(run_steps(&mut phase, |_| panic!("must not retry")).is_err());
    }

    #[test]
    fn pre_control_verification_failure_consumes_allocated_vas() {
        let mut phase = Phase::New;
        assert!(run_steps(&mut phase, |step| match step {
            Step::Allocate => Ok(()),
            Step::Verify => Err(Error::Gsp("table readback mismatch")),
            Step::Control => panic!("must not submit control"),
        }).is_err());
        assert_eq!(phase, Phase::Allocated);
        assert!(run_steps(&mut phase, |_| panic!("must not retry")).is_err());
    }

    #[test]
    fn control_uncertainty_keeps_allocation_unpublished() {
        let mut phase = Phase::New;
        let mut calls = 0;
        assert!(run_steps(&mut phase, |step| { calls += 1;
            if matches!(step, Step::Control) { Err(Error::Gsp("ambiguous control reply")) } else { Ok(()) }
        }).is_err());
        assert_eq!(calls, 3);
        assert_eq!(phase, Phase::ControlAttempted);
        assert!(run_steps(&mut phase, |_| panic!("must not retry")).is_err());
    }

    #[test]
    fn directory_extents_must_be_owned_and_disjoint() {
        let root = Level { physical: 0x2000_0000, bytes: 0x20,
            aperture: 1, page_shift: 47 };
        let child = Level { physical: 0x2000_1000, bytes: 0x1000,
            aperture: 1, page_shift: 38 };
        assert!(within_reservation(0x2000_0000..0x2000_2000, root));
        assert!(!within_reservation(0x2000_1000..0x2000_2000, root));
        assert!(disjoint(&[root, child]));
        assert!(!disjoint(&[root, Level { physical: root.physical, ..child }]));
    }
}
