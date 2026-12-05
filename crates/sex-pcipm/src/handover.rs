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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lease { state: State, generation: u32, powered: bool }

impl Lease {
    /// As BOOT prepares it: parked, at generation 1 (0 never names a real generation).
    pub const fn prepared(powered: bool) -> Lease { Lease { state: State::Parked, generation: 1, powered } }
    /// A lease BOOT hands straight to its driver, as every lease was before hand-over existed.
    pub const fn held_from_boot() -> Lease { Lease { state: State::Held, generation: 1, powered: true } }

    pub const fn state(&self) -> State { self.state }
    pub const fn generation(&self) -> u32 { self.generation }
    pub const fn powered(&self) -> bool { self.powered }
    /// Power may be cut only while nobody drives the function.
    pub const fn may_cut_power(&self) -> bool { matches!(self.state, State::Parked) }

    fn bump(&mut self) { self.generation = match self.generation.wrapping_add(1) { 0 => 1, g => g }; }

    /// The claimer takes the lease. `seen` is the generation it read before deciding how to
    /// bring the function up. On success the caller maps the view and enables the lease.
    pub fn claim(&mut self, seen: u32) -> Result<u32, Refused> {
        if self.state == State::Held { return Err(Refused::Held); }
        if !self.powered { return Err(Refused::Unpowered); }
        if seen != self.generation { return Err(Refused::Stale { current: self.generation }); }
        self.state = State::Held;
        Ok(self.generation)
    }

    /// The holder gives the lease back. On success the caller runs the park steps.
    pub fn release(&mut self) -> Result<(), Refused> {
        if self.state != State::Held { return Err(Refused::NotHeld); }
        self.state = State::Parked;
        Ok(())
    }

    /// The holder's task ended. True when the caller must run the park steps (the same ones
    /// a release runs). The function may be left in any state, so it also counts as reset:
    /// the next claimer must not assume what the dead holder programmed.
    pub fn holder_died(&mut self) -> bool {
        if self.state != State::Held { return false; }
        self.state = State::Parked;
        self.bump();
        true
    }

    /// Power was cut (D3cold) or the function was reset. Refused while held: the caller
    /// must not cut power under a driver. A reset the holder itself asked for goes through
    /// [`Lease::holder_reset`].
    pub fn power_cut(&mut self) -> Result<u32, Refused> {
        if self.state == State::Held { return Err(Refused::Held); }
        self.powered = false;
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
        self.state = State::Parked;
        self.powered = false;
        self.bump();
        held
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_parked_powered_lease_is_claimed_with_the_current_generation() {
        let mut l = Lease::prepared(true);
        assert_eq!(l.claim(l.generation()), Ok(1));
        assert_eq!(l.state(), State::Held);
        assert_eq!(l.claim(1), Err(Refused::Held));
    }

    #[test]
    fn every_hand_over_goes_through_parked() {
        let mut l = Lease::held_from_boot();
        assert_eq!(l.claim(1), Err(Refused::Held));
        assert_eq!(l.release(), Ok(()));
        assert_eq!(l.release(), Err(Refused::NotHeld));
        assert_eq!(l.claim(1), Ok(1), "a clean release keeps the generation: nothing was lost");
    }

    #[test]
    fn power_is_cut_only_while_parked_and_makes_old_claims_stale() {
        let mut l = Lease::held_from_boot();
        assert!(!l.may_cut_power());
        assert_eq!(l.power_cut(), Err(Refused::Held));
        l.release().unwrap();
        assert!(l.may_cut_power());
        assert_eq!(l.power_cut(), Ok(2));
        assert_eq!(l.claim(2), Err(Refused::Unpowered));
        l.power_restored();
        assert_eq!(l.claim(1), Err(Refused::Stale { current: 2 }));
        assert_eq!(l.claim(2), Ok(2));
    }

    #[test]
    fn a_dead_holder_parks_the_lease_and_counts_as_a_reset() {
        let mut l = Lease::held_from_boot();
        assert!(l.holder_died());
        assert!(!l.holder_died(), "only once");
        assert_eq!((l.state(), l.generation()), (State::Parked, 2));
        assert_eq!(l.claim(1), Err(Refused::Stale { current: 2 }));
        assert_eq!(l.claim(2), Ok(2));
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
}
