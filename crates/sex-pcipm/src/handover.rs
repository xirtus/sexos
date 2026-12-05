// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Handing one leased PCI function from owner to owner without a reboot: the rules, free
//! of hardware access.
//!
//! A lease that can be handed over is always in one of two states. `Parked`: nobody drives
//! the function; its interrupts are masked, bus mastering is off, its IOMMU requester is
//! detached and no register view is mapped. `Held`: one owner drives it. Every hand-over
//! goes through `Parked`, and the kernel reaches `Parked` the same way whether the holder
//! released the lease or died.
//!
//! The lease carries a reset generation, bumped whenever the function loses power or is
//! reset. A claim names the generation the claimer saw; a stale one is refused, so an owner
//! can never drive a function with state (loaded firmware, programmed registers) that a
//! power cut wiped behind its back. Power may be cut only while the lease is parked.
//!
//! Users: a laptop's discrete GPU switched on and off live (the power broker in `sexacpi`
//! cuts and restores power, the GPU service claims and releases), and later a hot-plugged
//! function arriving into a slot BOOT prepared.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State { Parked, Held }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The function has no power: restore it first.
    Unpowered,
    /// The claimer's generation is older than the function's: read it again.
    Stale { current: u32 },
    /// Somebody holds the lease.
    Held,
    /// Nobody holds the lease, so there is nothing to release.
    NotHeld,
    /// The last holder died without releasing: the function was not reset since, and the
    /// claimer did not say it resets the function itself.
    Dirty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lease { state: State, generation: u32, powered: bool, dirty: bool }

impl Lease {
    /// As BOOT prepares it: parked, at generation 1 (0 never names a real generation).
    pub const fn prepared(powered: bool) -> Lease { Lease { state: State::Parked, generation: 1, powered, dirty: false } }
    /// A lease BOOT hands straight to its driver, as every lease was before hand-over existed.
    pub const fn held_from_boot() -> Lease { Lease { state: State::Held, generation: 1, powered: true, dirty: false } }

    pub const fn state(&self) -> State { self.state }
    pub const fn generation(&self) -> u32 { self.generation }
    pub const fn powered(&self) -> bool { self.powered }
    /// The last holder died and the function has not lost power or been reset since.
    pub const fn dirty(&self) -> bool { self.dirty }
    /// Power may be cut only while nobody drives the function.
    pub const fn may_cut_power(&self) -> bool { matches!(self.state, State::Parked) }

    fn bump(&mut self) { self.generation = match self.generation.wrapping_add(1) { 0 => 1, g => g }; }

    /// The claimer takes the lease. `seen` is the generation it read before deciding how to
    /// bring the function up. On success the caller maps the view and enables the lease.
    /// `resets_it`: the claimer brings the function up from any state (it resets the
    /// controller itself), so it may take a lease a dead holder left dirty. A function
    /// that runs firmware of its own (a GPU) must not: only a power cut cleans it.
    pub fn claim(&mut self, seen: u32, resets_it: bool) -> Result<u32, Refused> {
        if self.state == State::Held { return Err(Refused::Held); }
        if !self.powered { return Err(Refused::Unpowered); }
        if seen != self.generation { return Err(Refused::Stale { current: self.generation }); }
        if self.dirty && !resets_it { return Err(Refused::Dirty); }
        (self.state, self.dirty) = (State::Held, false);
        Ok(self.generation)
    }

    /// The holder gives the lease back. On success the caller runs the park steps.
    pub fn release(&mut self) -> Result<(), Refused> {
        if self.state != State::Held { return Err(Refused::NotHeld); }
        self.state = State::Parked;
        Ok(())
    }

    /// The holder's task ended. True when the caller must run the park steps (the same ones
    /// a release runs). The function is left in whatever state the dead holder programmed
    /// (its firmware may still run): the lease is dirty until a power cut, and the generation
    /// stays, because nothing was reset.
    pub fn holder_died(&mut self) -> bool {
        if self.state != State::Held { return false; }
        (self.state, self.dirty) = (State::Parked, true);
        true
    }

    /// Power was cut (D3cold) or the function was reset. Refused while held: the caller
    /// must not cut power under a driver. A reset the holder itself asked for goes through
    /// [`Lease::holder_reset`].
    pub fn power_cut(&mut self) -> Result<u32, Refused> {
        if self.state == State::Held { return Err(Refused::Held); }
        (self.powered, self.dirty) = (false, false);
        self.bump();
        Ok(self.generation)
    }

    /// Power is back and the function answers again.
    pub fn power_restored(&mut self) { self.powered = true; }

    /// The holder reset its own function (FLR, secondary bus reset): it keeps the lease and
    /// learns the new generation.
    pub fn holder_reset(&mut self) -> Result<u32, Refused> {
        if self.state != State::Held { return Err(Refused::NotHeld); }
        self.bump();
        Ok(self.generation)
    }

    /// Power was lost outside our control (surprise removal, a firmware power cut). True
    /// when a holder lost its function and the caller must run the park steps.
    pub fn power_lost(&mut self) -> bool {
        let held = self.state == State::Held;
        (self.state, self.powered, self.dirty) = (State::Parked, false, false);
        self.bump();
        held
    }
}

impl Refused {
    /// The status a refused claim or release answers (`sex_pdx::pci_command::LEASE_*`).
    pub const fn code(self) -> u64 {
        match self { Refused::Held => 1, Refused::Unpowered => 2, Refused::Stale { .. } => 3, Refused::NotHeld => 4, Refused::Dirty => 5 }
    }
}

/// One enrolled lease: its owner's domain and slot, the power group it sits in, and
/// whether the power broker was refused because of its holder (who should release soon).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row { pub owner: u32, pub slot: u32, pub group: u8, pub lease: Lease, pub wanted: bool }

/// Every lease that changes hands, for the kernel: a fixed table BOOT fills. A lease not
/// in it is an ordinary one, held from BOOT for good. Methods that return an index name the
/// row whose hardware the caller must now park (or arm, after a claim).
pub struct Table<const N: usize> { rows: [Option<Row>; N] }

impl<const N: usize> Table<N> {
    pub const fn new() -> Self { Table { rows: [None; N] } }

    /// BOOT: held when the driver boots the function, parked (`powered` or not) otherwise.
    pub fn enroll(&mut self, owner: u32, slot: u32, group: u8, held: bool, powered: bool) -> Option<usize> {
        let at = self.rows.iter().position(|r| r.is_none())?;
        let lease = if held { Lease::held_from_boot() } else { Lease::prepared(powered) };
        self.rows[at] = Some(Row { owner, slot, group, lease, wanted: false });
        Some(at)
    }
    pub fn find(&self, owner: u32, slot: u32) -> Option<(usize, Row)> {
        self.rows.iter().enumerate().find_map(|(i, r)| r.filter(|r| r.owner == owner && r.slot == slot).map(|r| (i, r)))
    }
    /// May `owner` drive `slot` now? True for a lease that is not enrolled.
    pub fn held(&self, owner: u32, slot: u32) -> bool { self.find(owner, slot).map_or(true, |(_, r)| r.lease.state() == State::Held) }

    fn change(&mut self, owner: u32, slot: u32, f: impl FnOnce(&mut Lease) -> Result<(), Refused>) -> Result<(usize, u32), (u64, u32)> {
        let Some((i, _)) = self.find(owner, slot) else { return Err((u64::MAX, 0)) };
        let row = self.rows[i].as_mut().unwrap();
        match f(&mut row.lease) {
            Ok(()) => { row.wanted = false; Ok((i, row.lease.generation())) }
            Err(r) => Err((r.code(), row.lease.generation())),
        }
    }
    /// Ok((row to arm, generation)), or Err((status, current generation)).
    pub fn claim(&mut self, owner: u32, slot: u32, seen: u32, resets_it: bool) -> Result<(usize, u32), (u64, u32)> {
        self.change(owner, slot, |l| l.claim(seen, resets_it).map(|_| ()))
    }
    /// Ok((row to park, generation)), or Err((status, current generation)).
    pub fn release(&mut self, owner: u32, slot: u32) -> Result<(usize, u32), (u64, u32)> { self.change(owner, slot, |l| l.release()) }

    /// The owner's run ended: bit i set = row i was held and must be parked.
    pub fn holder_died(&mut self, owner: u32) -> u32 {
        let mut park = 0;
        for (i, r) in self.rows.iter_mut().enumerate() {
            if let Some(r) = r { if r.owner == owner && r.lease.holder_died() { r.wanted = false; park |= 1 << i; } }
        }
        park
    }
    /// The broker asks to cut a group's power. Refused while any lease in it is held (each
    /// such holder is marked wanted); otherwise every lease in it moves to a new generation.
    pub fn power_cut(&mut self, group: u8) -> bool {
        let mut held = false;
        for r in self.rows.iter_mut().flatten().filter(|r| r.group == group && !r.lease.may_cut_power()) { (r.wanted, held) = (true, true); }
        if held { return false; }
        // One new generation for the whole group, past every row's own (a holder's own
        // reset may have moved one row ahead), so the broker can name it in one word.
        let top = self.rows.iter().flatten().filter(|r| r.group == group).map(|r| r.lease.generation()).max().unwrap_or(0);
        for r in self.rows.iter_mut().flatten().filter(|r| r.group == group) {
            let _ = r.lease.power_cut();
            r.lease.generation = match top.wrapping_add(1) { 0 => 1, g => g };
        }
        true
    }
    /// Power is back: the group's generation, which the broker hands to the driver it
    /// wakes (0: nothing enrolled in the group).
    pub fn power_restored(&mut self, group: u8) -> u32 {
        let mut generation = 0;
        for r in self.rows.iter_mut().flatten().filter(|r| r.group == group) { r.lease.power_restored(); generation = r.lease.generation(); }
        generation
    }
    /// (a lease is enrolled in the group, one of them is held).
    pub fn group_state(&self, group: u8) -> (bool, bool) {
        self.rows.iter().flatten().filter(|r| r.group == group).fold((false, false), |s, r| (true, s.1 || r.lease.state() == State::Held))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_parked_powered_lease_is_claimed_with_the_current_generation() {
        let mut l = Lease::prepared(true);
        assert_eq!(l.claim(l.generation(), false), Ok(1));
        assert_eq!(l.state(), State::Held);
        assert_eq!(l.claim(1, false), Err(Refused::Held));
    }

    #[test]
    fn every_hand_over_goes_through_parked() {
        let mut l = Lease::held_from_boot();
        assert_eq!(l.claim(1, false), Err(Refused::Held));
        assert_eq!(l.release(), Ok(()));
        assert_eq!(l.release(), Err(Refused::NotHeld));
        assert_eq!(l.claim(1, false), Ok(1), "a clean release keeps the generation: nothing was lost");
    }

    #[test]
    fn power_is_cut_only_while_parked_and_makes_old_claims_stale() {
        let mut l = Lease::held_from_boot();
        assert!(!l.may_cut_power());
        assert_eq!(l.power_cut(), Err(Refused::Held));
        l.release().unwrap();
        assert!(l.may_cut_power());
        assert_eq!(l.power_cut(), Ok(2));
        assert_eq!(l.claim(2, false), Err(Refused::Unpowered));
        l.power_restored();
        assert_eq!(l.claim(1, false), Err(Refused::Stale { current: 2 }));
        assert_eq!(l.claim(2, false), Ok(2));
    }

    #[test]
    fn a_dead_holder_leaves_the_lease_dirty_until_a_power_cut() {
        let mut l = Lease::held_from_boot();
        assert!(l.holder_died());
        assert!(!l.holder_died(), "only once");
        assert_eq!((l.state(), l.generation(), l.dirty()), (State::Parked, 1, true), "nothing was reset");
        assert_eq!(l.claim(1, false), Err(Refused::Dirty), "its firmware may still run");
        assert_eq!(l.power_cut(), Ok(2));
        l.power_restored();
        assert_eq!(l.claim(2, false), Ok(2));
        // A driver that resets its controller itself may take a dirty lease.
        assert!(l.holder_died());
        assert_eq!(l.claim(2, true), Ok(2));
        assert!(!l.dirty());
    }

    #[test]
    fn a_holder_that_resets_its_function_keeps_the_lease() {
        let mut l = Lease::held_from_boot();
        assert_eq!(l.holder_reset(), Ok(2));
        assert_eq!(l.state(), State::Held);
        l.release().unwrap();
        assert_eq!(l.holder_reset(), Err(Refused::NotHeld));
    }

    #[test]
    fn surprise_power_loss_parks_a_held_lease() {
        let mut l = Lease::held_from_boot();
        assert!(l.power_lost());
        assert_eq!((l.state(), l.powered(), l.generation()), (State::Parked, false, 2));
        assert!(!l.power_lost(), "nobody held it the second time");
        assert_eq!(l.generation(), 3);
    }

    #[test]
    fn the_generation_never_wraps_to_zero() {
        let mut l = Lease::prepared(true);
        for _ in 0..3 { l.power_cut().unwrap(); }
        l.generation = u32::MAX;
        assert_eq!(l.power_cut(), Ok(1));
    }

    #[test]
    fn a_power_cut_waits_for_the_holder_and_tells_it() {
        let mut t: Table<4> = Table::new();
        assert_eq!(t.enroll(54, 28, 0, false, false), Some(0));
        assert!(!t.held(54, 28), "parked from BOOT");
        assert!(t.held(54, 29), "a lease that is not enrolled is always held");
        assert_eq!(t.claim(54, 28, 1, false), Err((Refused::Unpowered.code(), 1)));
        t.power_restored(0);
        assert_eq!(t.claim(54, 28, 1, false), Ok((0, 1)));
        assert_eq!(t.group_state(0), (true, true));
        assert!(!t.power_cut(0), "never under a driver");
        assert!(t.find(54, 28).unwrap().1.wanted);
        assert_eq!(t.release(54, 28), Ok((0, 1)));
        assert!(!t.find(54, 28).unwrap().1.wanted);
        assert!(t.power_cut(0));
        assert_eq!(t.claim(54, 28, 1, false), Err((Refused::Unpowered.code(), 2)));
        assert_eq!(t.power_restored(0), 2, "the broker learns the generation to wake with");
        assert_eq!(t.claim(54, 28, 1, false), Err((Refused::Stale { current: 2 }.code(), 2)));
        assert_eq!(t.claim(54, 28, 2, false), Ok((0, 2)));
    }

    #[test]
    fn a_power_cut_gives_the_whole_group_one_generation() {
        let mut t: Table<4> = Table::new();
        t.enroll(53, 16, 0, true, true);
        t.enroll(10, 160, 0, true, true);
        t.enroll(9, 30, 1, true, true);
        // The GPU's driver reset its own function: its row runs ahead of the HDA's.
        t.rows[0].as_mut().unwrap().lease.holder_reset().unwrap();
        t.release(53, 16).unwrap();
        t.release(10, 160).unwrap();
        assert!(t.power_cut(0));
        assert_eq!(t.power_restored(0), 3);
        assert_eq!(t.claim(53, 16, 3, false), Ok((0, 3)));
        assert_eq!(t.claim(10, 160, 3, false), Ok((1, 3)));
        assert_eq!(t.find(9, 30).unwrap().1.lease.generation(), 1, "another group is untouched");
        assert_eq!(t.power_restored(2), 0, "nothing enrolled");
    }

    #[test]
    fn a_dead_holder_parks_only_its_own_held_leases() {
        let mut t: Table<4> = Table::new();
        t.enroll(53, 20, 0, true, true);
        t.enroll(12, 21, 0, true, true);
        t.enroll(53, 22, 1, false, true);
        assert_eq!(t.holder_died(53), 0b001);
        assert!(!t.held(53, 20) && t.held(12, 21));
        assert!(t.find(53, 20).unwrap().1.lease.dirty(), "what it programmed is not trusted");
        assert_eq!(t.claim(53, 20, 1, false), Err((Refused::Dirty.code(), 1)));
        assert!(!t.power_cut(0), "the other function behind the port is still driven");
        assert_eq!(t.holder_died(12), 0b010);
        assert!(t.power_cut(0));
        assert_eq!(t.group_state(1), (true, false));
        assert_eq!(t.release(53, 22), Err((Refused::NotHeld.code(), 1)));
        assert_eq!(t.claim(9, 9, 1, false), Err((u64::MAX, 0)), "not enrolled");
    }

    #[test]
    fn a_full_table_enrolls_nothing_more() {
        let mut t: Table<1> = Table::new();
        assert_eq!(t.enroll(1, 1, 0, true, true), Some(0));
        assert_eq!(t.enroll(1, 2, 0, true, true), None);
    }
}
