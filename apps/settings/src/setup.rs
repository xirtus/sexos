// SPDX-License-Identifier: GPL-3.0-only
//! The setup assistant (B8): Tatami's first window while `setup.done` is off,
//! a step-by-step GUI like a new Mac's. Nothing is chosen for the person: each
//! step shows what still needs an answer, and Continue saves only what they
//! picked. Steps: language (the assistant speaks it as soon as it is picked),
//! welcome and keyboard, time zone, account (your name for the lock
//! screen, a local password, and
//! the place where Leeloo Multipass phone sign-in plugs in), how windows are
//! arranged (tiled automatically, or placed freely), idle behaviour.
//! "Set Up Later" turns `setup.done` and `setup.later` on; Tatami then shows a
//! "Finish setting up" banner that reopens the assistant.
//! Host-tested with the model (`scripts/settings_host_gate.sh`).
use sex_config::{id, LAYOUTS, ZONES};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step { Language, Layout, Zone, Account, Windows, Idle, Done }

/// The steps in order, with the names the assistant's side rail shows.
/// The second is the catalogue message id of the name (`sex_l10n`).
pub const STEPS: [(Step, &str); 6] = [
    (Step::Language, "setup-step-language"),
    (Step::Layout, "setup-step-keyboard"),
    (Step::Zone, "setup-step-zone"),
    (Step::Account, "setup-step-account"),
    (Step::Windows, "setup-step-windows"),
    (Step::Idle, "setup-step-idle"),
];

/// Idle choices: (catalogue id of the label, dim, lock, off) in minutes.
pub const IDLE: [(&str, i32, i32, i32); 3] = [
    ("setup-idle-short", 5, 10, 15),
    ("setup-idle-long", 10, 15, 30),
    ("setup-idle-never", 0, 0, 0),
];

/// The language marked "Suggested" before one is picked (nothing is picked for the
/// person): English, the language every translation falls back to.
pub const SUGGESTED_LANGUAGE: usize = 0;

/// How windows are arranged (`desktop.arrange`, same order): catalogue ids of
/// (title, what it means).
pub const ARRANGE: [(&str, &str); 2] = [
    ("setup-windows-tiling", "setup-windows-tiling-about"),
    ("setup-windows-freely", "setup-windows-freely-about"),
];

/// The zone the list starts on, marked "Suggested" (it is not saved unless the
/// person continues with it).
pub const SUGGESTED_ZONE: &str = "America/Chicago";
pub fn suggested_zone() -> usize { zone_index(SUGGESTED_ZONE).unwrap_or(0) }
fn zone_index(zone: &str) -> Option<usize> { ZONES.iter().position(|z| *z == zone) }

/// Which box the keys go to on the Account step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field { Name, Password, Confirm }

/// The longest account name (`sex_config::account::NAME_MAX`).
pub const NAME_MAX: usize = sex_config::account::NAME_MAX;

/// How an account step is signed in: a password here, or (also) the phone's passkey
/// through Leeloo Multipass's Wink, added with "Add Phone..." on the account step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignIn { Local, Multipass }

/// What on the current step still needs the person (drawn highlighted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs { Nothing, Language, Zone, Confirm, Mismatch }


pub struct Setup {
    pub step: Step,
    /// The language picked (index into `sex_config::LANGUAGES`), `None` until the
    /// person picks one.
    pub language: Option<usize>,
    /// The language marked "Suggested" and spoken until one is picked: the one in
    /// effect (English on a new system, the carried one on a grafted system).
    pub suggested: usize,
    pub layout: usize,
    pub zone: usize,
    /// The person clicked or typed on the zone list (else the suggestion stands).
    pub zone_touched: bool,
    pub idle: usize,
    /// `desktop.arrange` choice, by `ARRANGE` index.
    pub arrange: usize,
    pub filter: [u8; 24],
    pub filter_len: usize,
    pub field: Field,
    /// The account's name (`sex_config::account`), shown on the lock screen.
    pub name: [u8; NAME_MAX],
    pub name_len: usize,
    pub password: [u8; 64],
    pub password_len: usize,
    pub confirm: [u8; 64],
    pub confirm_len: usize,
    pub sign_in: SignIn,
    /// Set when Continue was refused, so the missing part glows.
    pub problem: Needs,
    /// Steps already answered (rail check marks), by `STEPS` index.
    pub done: [bool; 6],
    /// A password was set during this setup.
    pub has_password: bool,
}

/// What finishing a step asks Settings to do.
pub enum Out {
    /// The step did not move (something still needs input, or focus moved).
    Stay,
    Nothing,
    Values([(u16, i32); 4]),
    /// The Account step: the name (saved to the account when not empty) and the
    /// password (set when not empty).
    Account { name: [u8; NAME_MAX], name_len: usize, password: [u8; 64], password_len: usize },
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
            step: Step::Language, language: None, suggested: SUGGESTED_LANGUAGE, layout: 0, zone: suggested_zone(), zone_touched: false, idle: 0, arrange: 0,
            filter: [0; 24], filter_len: 0, field: Field::Name, name: [0; NAME_MAX], name_len: 0,
            password: [0; 64], password_len: 0, confirm: [0; 64], confirm_len: 0,
            sign_in: SignIn::Local, problem: Needs::Nothing, done: [false; 6], has_password: false,
        }
    }
    /// The language the assistant speaks: the one picked, else the suggestion.
    pub fn speaks(&self) -> usize { self.language.unwrap_or(self.suggested) }
    /// A setup that suggests the language now in effect (`locale.language`).
    pub fn suggesting(language: i32) -> Self {
        let mut s = Self::new();
        if (language as usize) < sex_config::LANGUAGES.len() && language >= 0 { s.suggested = language as usize; }
        s
    }
    /// The time zone marked "Suggested": the picked language's usual one.
    pub fn suggested_zone(&self) -> usize {
        self.language.and_then(|i| sex_l10n::LANGUAGES.get(i)).and_then(|l| zone_index(l.zone)).unwrap_or_else(suggested_zone)
    }
    /// The keyboard layouts marked "Suggested" (in `LAYOUTS`): the picked language's.
    pub fn suggests_layout(&self, layout: usize) -> bool {
        let Some(l) = self.language.and_then(|i| sex_l10n::LANGUAGES.get(i)) else { return false };
        LAYOUTS.get(layout).is_some_and(|name| l.keyboards.contains(name))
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
            Step::Language if self.language.is_none() => Needs::Language,
            Step::Zone if self.zones().next().is_none() => Needs::Zone,
            Step::Account if self.password_len > 0 && self.confirm_len == 0 => Needs::Confirm,
            Step::Account if self.password_len > 0 && self.password[..self.password_len] != self.confirm[..self.confirm_len] => Needs::Mismatch,
            _ => Needs::Nothing,
        }
    }
    pub fn up_down(&mut self, down: bool) {
        let step = |v: usize, n: usize| if down { (v + 1).min(n.saturating_sub(1)) } else { v.saturating_sub(1) };
        match self.step {
            Step::Language => {
                let n = sex_config::LANGUAGES.len();
                self.choose_language(match self.language { None => self.suggested, Some(v) => step(v, n) });
            }
            Step::Layout => self.layout = step(self.layout, LAYOUTS.len()),
            Step::Idle => self.idle = step(self.idle, IDLE.len()),
            Step::Windows => self.arrange = step(self.arrange, ARRANGE.len()),
            Step::Account => self.field = match (self.field, down) {
                (Field::Name, true) | (Field::Confirm, false) => Field::Password,
                (Field::Password, true) | (Field::Confirm, true) => Field::Confirm,
                (Field::Password, false) | (Field::Name, false) => Field::Name,
            },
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
                match self.field {
                    Field::Name => if self.name_len < NAME_MAX && (c != b' ' || self.name_len > 0) { self.name[self.name_len] = c; self.name_len += 1; },
                    Field::Password => if self.password_len < 64 { self.password[self.password_len] = c; self.password_len += 1; },
                    Field::Confirm => if self.confirm_len < 64 { self.confirm[self.confirm_len] = c; self.confirm_len += 1; },
                }
            }
            _ => {}
        }
    }
    /// A click on a row: layout, zone or idle choice by its index.
    pub fn pick(&mut self, index: usize) {
        self.problem = Needs::Nothing;
        match self.step {
            Step::Language if index < sex_config::LANGUAGES.len() => self.choose_language(index),
            Step::Layout if index < LAYOUTS.len() => self.layout = index,
            Step::Zone if index < ZONES.len() => { self.zone = index; self.zone_touched = true; }
            Step::Idle if index < IDLE.len() => self.idle = index,
            Step::Windows if index < ARRANGE.len() => self.arrange = index,
            _ => {}
        }
    }
    /// A click on a box of the Account step.
    /// Picks a language: the assistant speaks it from the next frame, and, while the
    /// person has not touched the zone list, the zone list starts on its usual zone.
    fn choose_language(&mut self, index: usize) {
        self.language = Some(index);
        self.problem = Needs::Nothing;
        if !self.zone_touched { self.zone = self.suggested_zone(); }
    }
    pub fn focus(&mut self, f: Field) { if self.step == Step::Account { self.field = f; } }
    /// Tab: the next box of the Account step (name, password, confirm, and round).
    pub fn tab(&mut self) {
        if self.step == Step::Account {
            self.field = match self.field { Field::Name => Field::Password, Field::Password => Field::Confirm, Field::Confirm => Field::Name };
        }
    }
    /// Starts the Account step on the name the account already has.
    pub fn set_name(&mut self, name: &[u8]) {
        let n = name.len().min(NAME_MAX);
        self.name[..n].copy_from_slice(&name[..n]);
        self.name_len = n;
    }
    pub fn name(&self) -> &[u8] { &self.name[..self.name_len] }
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
                Field::Name => {
                    while self.name_len > 0 {
                        self.name_len -= 1;
                        if self.name[self.name_len] & 0xC0 != 0x80 { break; }
                    }
                }
                Field::Password => self.password_len = self.password_len.saturating_sub(1),
                Field::Confirm => self.confirm_len = self.confirm_len.saturating_sub(1),
            },
            _ => {}
        }
    }
    pub fn back(&mut self) {
        self.problem = Needs::Nothing;
        self.step = match self.step { Step::Layout => Step::Language, Step::Zone => Step::Layout, Step::Account => Step::Zone, Step::Windows => Step::Account, Step::Idle => Step::Windows, s => s };
    }
    /// Continue (Enter): the step's answer, and on to the next. Refuses (`Stay`)
    /// while something is missing, marking it in `problem`.
    /// Enter: in a name box with a name typed it moves on to the password, like Tab;
    /// otherwise it is Continue. The name is optional (highlighted while empty), so
    /// Enter on an empty Account step still continues without a name or password.
    pub fn enter(&mut self) -> Out {
        if self.step == Step::Account && self.field == Field::Name && self.name_len > 0 {
            self.field = Field::Password;
            return Out::Stay;
        }
        self.next()
    }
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
            Step::Language => {
                self.step = Step::Layout;
                let i = self.language.unwrap_or(self.suggested) as i32;
                // Formats follow the language until the person picks others in Tatami.
                Out::Values([(id::LANGUAGE, i), (id::FORMATS, 0), (0, 0), (0, 0)])
            }
            Step::Layout => { self.step = Step::Zone; Out::Values([(id::LAYOUT, self.layout as i32), (0, 0), (0, 0), (0, 0)]) }
            Step::Zone => { self.step = Step::Account; Out::Values([(id::ZONE, self.zone as i32), (0, 0), (0, 0), (0, 0)]) }
            Step::Account => {
                self.step = Step::Windows;
                let (password, password_len) = (self.password, self.password_len);
                wipe(&mut self.password, &mut self.password_len);
                wipe(&mut self.confirm, &mut self.confirm_len);
                self.field = Field::Name;
                let mut name_len = self.name_len;
                while name_len > 0 && self.name[name_len - 1] == b' ' { name_len -= 1; }
                if password_len > 0 { self.has_password = true; }
                if name_len == 0 && password_len == 0 { Out::Nothing } else { Out::Account { name: self.name, name_len, password, password_len } }
            }
            Step::Windows => { self.step = Step::Idle; Out::Values([(id::ARRANGE, self.arrange as i32), (0, 0), (0, 0), (0, 0)]) }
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
        assert_eq!((s.step, s.language), (Step::Language, None), "setup starts on Language with nothing picked");
        assert!(matches!(s.next(), Out::Stay));
        assert_eq!(s.problem, Needs::Language);
        let de = sex_config::LANGUAGES.iter().position(|t| *t == "de").unwrap();
        s.pick(de);
        assert_eq!((s.speaks(), s.problem), (de, Needs::Nothing));
        assert_eq!(ZONES[s.zone], "Europe/Berlin", "the zone list starts on the language's usual zone");
        assert!(s.suggests_layout(LAYOUTS.iter().position(|l| *l == "de").unwrap()));
        match s.next() { Out::Values(v) => assert_eq!(&v[..2], &[(id::LANGUAGE, de as i32), (id::FORMATS, 0)]), _ => panic!() }
        assert!(matches!(s.next(), Out::Values([(id::LAYOUT, 0), ..])));
        for c in b"berl" { s.typed(*c); }
        assert_eq!(ZONES[s.zone], "Europe/Berlin");
        s.backspace();
        for c in b"lin" { s.typed(*c); }
        match s.next() { Out::Values([(k, v), ..]) => assert_eq!((k, ZONES[v as usize]), (id::ZONE, "Europe/Berlin")), _ => panic!() }
        assert_eq!(s.field, Field::Name, "the Account step starts on the name");
        for c in b" Ann " { s.typed(*c); }
        assert!(matches!(s.enter(), Out::Stay), "Enter in the name moves to the password");
        assert_eq!(s.field, Field::Password);
        for c in b"pw" { s.typed(*c); }
        assert!(matches!(s.next(), Out::Stay), "Enter in the first box moves to Confirm");
        assert_eq!(s.field, Field::Confirm);
        for c in b"pw" { s.typed(*c); }
        match s.next() {
            Out::Account { name, name_len, password, password_len } => {
                assert_eq!((&name[..name_len], &password[..password_len]), (&b"Ann"[..], &b"pw"[..]), "leading and trailing spaces are not kept");
            }
            _ => panic!(),
        }
        assert_eq!((s.password_len, s.confirm_len), (0, 0));
        assert_eq!(s.step, Step::Windows);
        assert_eq!(s.arrange, 0, "Tiling is the first choice shown");
        s.up_down(true);
        assert!(matches!(s.next(), Out::Values([(id::ARRANGE, 1), ..])), "Freely saves desktop.arrange = free");
        s.back();
        assert_eq!(s.step, Step::Windows);
        s.pick(0);
        assert!(matches!(s.next(), Out::Values([(id::ARRANGE, 0), ..])));
        s.up_down(true);
        match s.next() { Out::Values(v) => assert_eq!(v, [(id::DIM_AFTER, 10), (id::LOCK_AFTER, 15), (id::BLANK_AFTER, 30), (id::SETUP_DONE, 1)]), _ => panic!() }
        assert_eq!(s.step, Step::Done);
        assert_eq!(s.done, [true; 6]);
    }

    #[test]
    fn mismatched_passwords_stay_and_highlight_confirm() {
        let mut s = Setup::new();
        s.step = Step::Account;
        s.focus(Field::Password);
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
        assert!(matches!(s.enter(), Out::Nothing), "Enter with every box empty continues");
        assert!(!s.has_password);
        let mut s = Setup::new();
        assert!(matches!(s.later(), Out::Values([(id::SETUP_DONE, 1), (id::SETUP_LATER, 1), ..])));
        assert_eq!(s.step, Step::Done);
    }

    #[test]
    fn rail_jumps_only_to_answered_steps() {
        let mut s = Setup::new();
        s.goto(4);
        assert_eq!(s.step, Step::Language);
        s.up_down(true);
        assert_eq!(s.language, Some(SUGGESTED_LANGUAGE), "arrow keys start on the suggestion");
        let _ = s.next();
        let _ = s.next();
        let _ = s.next();
        s.goto(1);
        assert_eq!(s.step, Step::Layout);
        s.goto(3);
        assert_eq!(s.step, Step::Layout, "Account was never reached");
        s.goto(2);
        assert_eq!(s.step, Step::Zone);
        s.goto(0);
        assert_eq!(s.step, Step::Language);
    }

    #[test]
    fn a_name_alone_names_the_account_and_tab_goes_round() {
        let mut s = Setup::new();
        s.step = Step::Account;
        s.set_name(b"Andreas");
        assert_eq!(s.name(), b"Andreas", "an account's name is shown, not chosen for the person");
        s.backspace();
        assert_eq!(s.name(), b"Andrea");
        s.tab();
        assert_eq!(s.field, Field::Password);
        s.tab();
        s.tab();
        assert_eq!(s.field, Field::Name);
        s.focus(Field::Password);
        match s.next() {
            Out::Account { name, name_len, password_len, .. } => assert_eq!((&name[..name_len], password_len), (&b"Andrea"[..], 0)),
            _ => panic!(),
        }
        assert!(!s.has_password);
        assert_eq!(s.step, Step::Windows);
    }
}
