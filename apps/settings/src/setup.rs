// SPDX-License-Identifier: GPL-3.0-only
//! The setup assistant (B8): Tatami's first window while `setup.done` is off,
//! a step-by-step GUI like a new Mac's. Nothing is chosen for the person: each
//! step shows what still needs an answer, and Continue saves only what they
//! picked. Steps: welcome and keyboard, time zone, account (a local password, and
//! the place where Leeloo Multipass phone sign-in plugs in), idle behaviour.
//! "Set Up Later" turns `setup.done` and `setup.later` on; Tatami then shows a
//! "Finish setting up" banner that reopens the assistant.
//! Host-tested with the model (`scripts/settings_host_gate.sh`).
use sex_config::{id, LAYOUTS, ZONES};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step { Layout, Zone, Account, Idle, Done }

/// The steps in order, with the names the assistant's side rail shows.
pub const STEPS: [(Step, &str); 4] = [
    (Step::Layout, "Welcome"),
    (Step::Zone, "Time Zone"),
    (Step::Account, "Account"),
    (Step::Idle, "Screen & Lock"),
];

/// Idle choices: (label, dim, lock, off) in minutes.
pub const IDLE: [(&str, i32, i32, i32); 3] = [
    ("Dim after 5 minutes, lock after 10, screen off after 15", 5, 10, 15),
    ("Dim after 10 minutes, lock after 15, screen off after 30", 10, 15, 30),
    ("Never dim, lock or turn off the screen", 0, 0, 0),
];

/// The zone the list starts on, marked "Suggested" (it is not saved unless the
/// person continues with it).
pub const SUGGESTED_ZONE: &str = "America/Chicago";
pub fn suggested_zone() -> usize { ZONES.iter().position(|z| *z == SUGGESTED_ZONE).unwrap_or(0) }

/// Which password box the keys go to on the Account step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field { Password, Confirm }

/// How an account step is signed in. `Multipass` is the hook for Leeloo
/// Multipass (scan a QR code with the phone); until its sign-in service exists
/// `multipass_ready()` is false and the assistant shows it as coming.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignIn { Local, Multipass }
pub fn multipass_ready() -> bool { false }

/// What on the current step still needs the person (drawn highlighted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs { Nothing, Zone, Confirm, Mismatch }

pub struct Setup {
    pub step: Step,
    pub layout: usize,
    pub zone: usize,
    /// The person clicked or typed on the zone list (else the suggestion stands).
    pub zone_touched: bool,
    pub idle: usize,
    pub filter: [u8; 24],
    pub filter_len: usize,
    pub field: Field,
    pub password: [u8; 64],
    pub password_len: usize,
    pub confirm: [u8; 64],
    pub confirm_len: usize,
    pub sign_in: SignIn,
    /// Set when Continue was refused, so the missing part glows.
    pub problem: Needs,
    /// Steps already answered (rail check marks), by `STEPS` index.
    pub done: [bool; 4],
    /// A password was set during this setup.
    pub has_password: bool,
}

/// What finishing a step asks Settings to do.
pub enum Out {
    /// The step did not move (something still needs input, or focus moved).
    Stay,
    Nothing,
    Values([(u16, i32); 4]),
    Password([u8; 64], usize),
}

fn zone_matches(zone: &str, filter: &[u8]) -> bool {
    filter.is_empty() || zone.as_bytes().windows(filter.len()).any(|w| w.eq_ignore_ascii_case(filter))
}

fn wipe(b: &mut [u8; 64], n: &mut usize) {
    for x in b.iter_mut() { unsafe { core::ptr::write_volatile(x, 0) }; }
    *n = 0;
}

impl Setup {
    pub fn new() -> Self {
        Setup {
            step: Step::Layout, layout: 0, zone: suggested_zone(), zone_touched: false, idle: 0,
            filter: [0; 24], filter_len: 0, field: Field::Password,
            password: [0; 64], password_len: 0, confirm: [0; 64], confirm_len: 0,
            sign_in: SignIn::Local, problem: Needs::Nothing, done: [false; 4], has_password: false,
        }
    }
    pub fn index(&self) -> usize { STEPS.iter().position(|(s, _)| *s == self.step).unwrap_or(STEPS.len()) }
    /// Zone indexes the filter lets through.
    pub fn zones(&self) -> impl Iterator<Item = usize> + '_ {
        (0..ZONES.len()).filter(move |i| zone_matches(ZONES[*i], &self.filter[..self.filter_len]))
    }
    fn fix_zone(&mut self) {
        let first = self.zones().next();
        if !self.zones().any(|z| z == self.zone) { if let Some(z) = first { self.zone = z; } }
    }
    /// What the current step still needs before Continue (the highlighted part).
    pub fn needs(&self) -> Needs {
        match self.step {
            Step::Zone if self.zones().next().is_none() => Needs::Zone,
            Step::Account if self.password_len > 0 && self.confirm_len == 0 => Needs::Confirm,
            Step::Account if self.password_len > 0 && self.password[..self.password_len] != self.confirm[..self.confirm_len] => Needs::Mismatch,
            _ => Needs::Nothing,
        }
    }
    pub fn up_down(&mut self, down: bool) {
        let step = |v: usize, n: usize| if down { (v + 1).min(n.saturating_sub(1)) } else { v.saturating_sub(1) };
        match self.step {
            Step::Layout => self.layout = step(self.layout, LAYOUTS.len()),
            Step::Idle => self.idle = step(self.idle, IDLE.len()),
            Step::Account => self.field = if down { Field::Confirm } else { Field::Password },
            Step::Zone => {
                let list: [usize; 64] = { let mut a = [0; 64]; for (k, z) in self.zones().take(64).enumerate() { a[k] = z; } a };
                let n = self.zones().count().min(64);
                if n == 0 { return; }
                let at = list[..n].iter().position(|z| *z == self.zone).unwrap_or(0);
                self.zone = list[step(at, n)];
                self.zone_touched = true;
            }
            _ => {}
        }
    }
    /// A typed character: narrows the zone list, or adds to a password box.
    pub fn typed(&mut self, c: u8) {
        self.problem = Needs::Nothing;
        match self.step {
            Step::Zone if self.filter_len < self.filter.len() && (c.is_ascii_graphic() || c == b' ') => {
                self.filter[self.filter_len] = if c == b' ' { b'_' } else { c };
                self.filter_len += 1;
                self.zone_touched = true;
                self.fix_zone();
            }
            Step::Account if (0x20..0x7F).contains(&c) => {
                let (b, n) = match self.field { Field::Password => (&mut self.password, &mut self.password_len), Field::Confirm => (&mut self.confirm, &mut self.confirm_len) };
                if *n < 64 { b[*n] = c; *n += 1; }
            }
            _ => {}
        }
    }
    /// A click on a row: layout, zone or idle choice by its index.
    pub fn pick(&mut self, index: usize) {
        self.problem = Needs::Nothing;
        match self.step {
            Step::Layout if index < LAYOUTS.len() => self.layout = index,
            Step::Zone if index < ZONES.len() => { self.zone = index; self.zone_touched = true; }
            Step::Idle if index < IDLE.len() => self.idle = index,
            _ => {}
        }
    }
    /// A click on a password box.
    pub fn focus(&mut self, f: Field) { if self.step == Step::Account { self.field = f; } }
    /// The rail: jump back to a step already answered.
    pub fn goto(&mut self, index: usize) {
        if index < STEPS.len() && (index < self.index() || self.done[index]) { self.step = STEPS[index].0; self.problem = Needs::Nothing; }
    }
    /// Set Up Later: leave every other setting as it is and finish, remembering
    /// that setup still has steps left.
    pub fn later(&mut self) -> Out {
        self.step = Step::Done;
        wipe(&mut self.password, &mut self.password_len);
        wipe(&mut self.confirm, &mut self.confirm_len);
        Out::Values([(id::SETUP_DONE, 1), (id::SETUP_LATER, 1), (0, 0), (0, 0)])
    }
    pub fn backspace(&mut self) {
        self.problem = Needs::Nothing;
        match self.step {
            Step::Zone => { self.filter_len = self.filter_len.saturating_sub(1); self.fix_zone(); }
            Step::Account => match self.field {
                Field::Password => self.password_len = self.password_len.saturating_sub(1),
                Field::Confirm => self.confirm_len = self.confirm_len.saturating_sub(1),
            },
            _ => {}
        }
    }
    pub fn back(&mut self) {
        self.problem = Needs::Nothing;
        self.step = match self.step { Step::Zone => Step::Layout, Step::Account => Step::Zone, Step::Idle => Step::Account, s => s };
    }
    /// Continue (Enter): the step's answer, and on to the next. Refuses (`Stay`)
    /// while something is missing, marking it in `problem`.
    pub fn next(&mut self) -> Out {
        if self.step == Step::Account && self.field == Field::Password && self.password_len > 0 && self.confirm_len == 0 {
            self.field = Field::Confirm;
            return Out::Stay;
        }
        let needs = self.needs();
        if needs != Needs::Nothing {
            self.problem = needs;
            if needs == Needs::Mismatch { wipe(&mut self.confirm, &mut self.confirm_len); self.field = Field::Confirm; }
            return Out::Stay;
        }
        self.problem = Needs::Nothing;
        let i = self.index();
        if i < self.done.len() { self.done[i] = true; }
        match self.step {
            Step::Layout => { self.step = Step::Zone; Out::Values([(id::LAYOUT, self.layout as i32), (0, 0), (0, 0), (0, 0)]) }
            Step::Zone => { self.step = Step::Account; Out::Values([(id::ZONE, self.zone as i32), (0, 0), (0, 0), (0, 0)]) }
            Step::Account => {
                self.step = Step::Idle;
                let out = (self.password, self.password_len);
                wipe(&mut self.password, &mut self.password_len);
                wipe(&mut self.confirm, &mut self.confirm_len);
                self.field = Field::Password;
                if out.1 == 0 { Out::Nothing } else { self.has_password = true; Out::Password(out.0, out.1) }
            }
            Step::Idle => {
                self.step = Step::Done;
                let (_, dim, lock, off) = IDLE[self.idle];
                Out::Values([(id::DIM_AFTER, dim), (id::LOCK_AFTER, lock), (id::BLANK_AFTER, off), (id::SETUP_DONE, 1)])
            }
            Step::Done => Out::Nothing,
        }
    }
}

/// Continuing from "Set Up Later" turns the banner off once the last step is done.
pub const FINISHED: (u16, i32) = (id::SETUP_LATER, 0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_all_steps() {
        let mut s = Setup::new();
        assert_eq!(ZONES[s.zone], SUGGESTED_ZONE);
        assert!(!s.zone_touched);
        assert!(matches!(s.next(), Out::Values([(id::LAYOUT, 0), ..])));
        for c in b"berl" { s.typed(*c); }
        assert_eq!(ZONES[s.zone], "Europe/Berlin");
        s.backspace();
        for c in b"lin" { s.typed(*c); }
        match s.next() { Out::Values([(k, v), ..]) => assert_eq!((k, ZONES[v as usize]), (id::ZONE, "Europe/Berlin")), _ => panic!() }
        for c in b"pw" { s.typed(*c); }
        assert!(matches!(s.next(), Out::Stay), "Enter in the first box moves to Confirm");
        assert_eq!(s.field, Field::Confirm);
        for c in b"pw" { s.typed(*c); }
        match s.next() { Out::Password(p, n) => assert_eq!(&p[..n], b"pw"), _ => panic!() }
        assert_eq!((s.password_len, s.confirm_len), (0, 0));
        s.up_down(true);
        match s.next() { Out::Values(v) => assert_eq!(v, [(id::DIM_AFTER, 10), (id::LOCK_AFTER, 15), (id::BLANK_AFTER, 30), (id::SETUP_DONE, 1)]), _ => panic!() }
        assert_eq!(s.step, Step::Done);
        assert_eq!(s.done, [true; 4]);
    }

    #[test]
    fn mismatched_passwords_stay_and_highlight_confirm() {
        let mut s = Setup::new();
        s.step = Step::Account;
        for c in b"abc" { s.typed(*c); }
        s.focus(Field::Confirm);
        for c in b"abd" { s.typed(*c); }
        assert!(matches!(s.next(), Out::Stay));
        assert_eq!((s.problem, s.field, s.confirm_len, s.step), (Needs::Mismatch, Field::Confirm, 0, Step::Account));
        assert!(matches!(s.next(), Out::Stay));
        assert_eq!(s.problem, Needs::Confirm);
    }

    #[test]
    fn zone_list_moves_and_filters() {
        let mut s = Setup::new();
        s.step = Step::Zone;
        for c in b"america" { s.typed(*c); }
        assert_eq!(ZONES[s.zone], SUGGESTED_ZONE, "the suggestion survives a filter it matches");
        s.up_down(true);
        assert!(ZONES[s.zone].starts_with("America/") && ZONES[s.zone] != SUGGESTED_ZONE);
        for c in b"zzz" { s.typed(*c); }
        assert_eq!(s.zones().count(), 0);
        assert!(matches!(s.next(), Out::Stay));
        assert_eq!(s.problem, Needs::Zone);
        s.back();
        assert_eq!(s.step, Step::Layout);
    }

    #[test]
    fn empty_password_sets_none_and_later_remembers() {
        let mut s = Setup::new();
        s.step = Step::Account;
        assert!(matches!(s.next(), Out::Nothing));
        assert!(!s.has_password);
        let mut s = Setup::new();
        assert!(matches!(s.later(), Out::Values([(id::SETUP_DONE, 1), (id::SETUP_LATER, 1), ..])));
        assert_eq!(s.step, Step::Done);
    }

    #[test]
    fn rail_jumps_only_to_answered_steps() {
        let mut s = Setup::new();
        s.goto(3);
        assert_eq!(s.step, Step::Layout);
        let _ = s.next();
        let _ = s.next();
        s.goto(0);
        assert_eq!(s.step, Step::Layout);
        s.goto(2);
        assert_eq!(s.step, Step::Layout, "Account was never reached");
        s.goto(1);
        assert_eq!(s.step, Step::Zone);
    }
}
