// SPDX-License-Identifier: GPL-3.0-only
//! Dreamroot (program `date`), the calendar: Maya-first. Month, week and day views
//! wear each day's Dreamspell kin (tone and day sign, a ribbon per 13-day wave spell,
//! gates and portals; Y turns that layer off), beside first-class Maya views: the wave
//! spell (V), the 260 kin of the Tzolk'in as the Harmonic Module (K) and the Long Count
//! (O) with its winal of 20 days; the side panel shows the chosen day's kin, Long Count,
//! oracle cross and wave spell. Also: several calendars with their own
//! colours (each can be hidden), repeating events (RRULE with BYDAY, BYMONTHDAY,
//! EXDATE...), reminders, alarms and timers that ring through Bell, a world clock,
//! invitations to accept or decline, and two-way CalDAV sync. Events live in the
//! program's own folder (`events.txt`, see sex_calendar::Calendar), the clock in
//! `clock.txt`, the CalDAV account in `dav.txt`. `run date @file.ics` imports a file;
//! `run +net date @account.dav` takes a CalDAV account and syncs.
//!
//! Keys, anywhere: `m` month, `w` week, `d` day, `c` clock, `l` calendars, `s` sync,
//! `e` export every shown event to `date-export.ics`.
//! Month: arrows move a day or a week, PageUp and PageDown a month, Home (or `t`)
//! today, Enter opens the chosen day and Esc goes back, `n` adds an event (start it
//! with `HH:MM` to give it a time). An open day: Up/Down pick, Delete removes, `a`
//! accepts an invitation, `x` declines it. Week and day: Left/Right a day, Up/Down
//! scroll the hours, PageUp/PageDown a week. Clock: `n` new alarm (`07:30 Wake up`),
//! `r` new timer (`5m Tea`), `z` add a zone, `h` set the local zone, Space switches an
//! alarm on or off, Delete removes. Calendars: Up/Down pick, Space shows or hides,
//! `n` adds a local calendar; new events go to the picked one. The mouse picks days,
//! hours, tabs, calendars.
//!
//! The menu bar (F10) and toolbar hold every command; new and edited events, copying or
//! moving one to another day, alarms, timers, zones and calendars are filled in on a
//! dialog. Ctrl+Z / Ctrl+Y undo and redo event and clock edits until the next sync.
//! Saves are staged: the new file is written and synced beside the old, then renamed
//! over it, so a power cut leaves one whole copy.
#![no_std]
#![no_main]

extern crate alloc;

pub mod caldav_sync;
mod chrome;
mod dav;
mod dialogs;
mod draw;
mod maya;
pub mod rrule;
pub mod smart_schedule;
mod views;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use draw::Face;
use sex_app::{files, Event, Nav, Window};
use sex_calendar::clock::{self, Alarm, Clock, Timer};
use sex_calendar::history::{ClockEditKind, ClockHistory, ClockState, EventEdit, EventHistory};
use sex_calendar::storage::{finish_replace, ReplaceFailure};
use sex_calendar::{ics, tz, Calendar, Date, Event as Entry, MonthGrid, PartStat, SyncState};
use chrome::{Act, Chrome, Hit};
use dialogs::Dialog;
use sex_office::form::{Done, Form};
use sex_dav::FileAccount;
use sex_pdx::app_pointer::Kind;

const FILE: &[u8] = b"events.txt";
const CLOCK: &[u8] = b"clock.txt";
const ACCOUNT: &[u8] = b"dav.txt";
/// The event file as read, and an imported `.ics` file.
static mut STORE: [u8; 1 << 20] = [0; 1 << 20];
static mut IMPORT: [u8; 1 << 20] = [0; 1 << 20];

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    sex_pdx::serial_record!("[calendar.fatal] {}", info);
    sex_pdx::task_finish(1);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View { Month, Week, Day, Wave, Round, Count, Clock, Calendars }


pub struct App {
    pub cal: Calendar,
    pub clock: Clock,
    pub today: Date,
    pub selected: Date,
    pub view: View,
    /// The Maya count drawn on the month and week days (Y turns it off).
    pub maya: bool,
    /// The chosen day's events listed with details (Enter in the month).
    pub agenda: bool,
    /// The menu bar and toolbar.
    pub chrome: Chrome,
    /// A command a menu or button chose, run after the event that chose it.
    injected: Option<Act>,
    /// The open dialog and what it is for.
    pub form: Option<(Form, Dialog)>,
    /// The shortcuts card (F1) is showing.
    pub help: bool,
    /// What rang last, for Snooze.
    rung: Option<String>,
    history: EventHistory,
    clock_history: ClockHistory,
    /// Which history each undo (and redo) step is in: true events, false clock.
    undo_order: Vec<bool>,
    redo_order: Vec<bool>,
    /// One line at the bottom: what just happened.
    pub status: String,
    /// Something that rang, shown at the top until a key or click.
    pub banner: Option<String>,
    /// The event picked in an open day, the row picked in the clock or calendars view.
    pub picked: usize,
    /// The first hour shown in the week and day views.
    pub first_hour: u16,
    /// The calendar new events go to.
    pub target: u16,
    /// The civil clock now (Unix ms; 0 when the machine has none).
    pub now_ms: u64,
    /// Reminders and alarms are looked for after this minute (since 1970 UTC).
    last_minute: i64,
    uid_counter: u32,
}

pub fn when(e: &Entry) -> String {
    match e.time {
        None => String::from("all day"),
        Some((a, b)) if a == b => format!("{:02}:{:02}{}", a / 60, a % 60, if e.utc { " UTC" } else { "" }),
        Some((a, b)) => format!("{:02}:{:02}-{:02}:{:02}{}", a / 60, a % 60, b / 60, b % 60, if e.utc { " UTC" } else { "" }),
    }
}

/// `09:30 Dentist` is an event at half past nine; anything else is all day.
fn quick_event(day: Date, typed: &str) -> Entry {
    let mut e = Entry::all_day(day, typed.trim());
    let b = typed.as_bytes();
    if b.len() > 6 && b[2] == b':' && b[5] == b' ' {
        if let (Ok(h), Ok(m)) = (typed[..2].parse::<u16>(), typed[3..5].parse::<u16>()) {
            if h < 24 && m < 60 { e.time = Some((h * 60 + m, (h * 60 + m + 60).min(24 * 60 - 1))); e.title = String::from(typed[6..].trim()); }
        }
    }
    e
}

fn now_ms() -> u64 { sex_pdx::civil_time_ms().unwrap_or(0) }

/// `20261114T101500Z` for DTSTAMP.
fn stamp(ms: u64) -> String {
    let m = (ms / 60_000) as i64;
    let d = Date::from_days(m.div_euclid(1440));
    format!("{:04}{:02}{:02}T{:02}{:02}{:02}Z", d.year, d.month, d.day, m.rem_euclid(1440) / 60, m.rem_euclid(60), ms / 1000 % 60)
}

/// Writes `data` as `live` in the program's folder: staged beside it, synced, renamed
/// over it, synced again. The old copy stays whole if anything before the rename fails.
fn save_file(window: &mut Window, live: &[u8], data: &[u8]) -> Result<(), files::Error> {
    let name = core::str::from_utf8(live).unwrap_or("date");
    let stage = format!("{name}.stage-{}", window.task);
    let _ = files::remove(window, stage.as_bytes());
    let staged = files::write(window, stage.as_bytes(), data).and_then(|_| files::sync(window));
    if let Err(e) = staged { let _ = files::remove(window, stage.as_bytes()); return Err(e); }
    match finish_replace(window, |w| files::rename(w, stage.as_bytes(), live), files::sync) {
        Ok(()) => { sex_pdx::serial_record!("[date.save.committed] file={} bytes={}", name, data.len()); Ok(()) }
        Err(ReplaceFailure::BeforeRename(e)) => { let _ = files::remove(window, stage.as_bytes()); Err(e) }
        Err(ReplaceFailure::AfterRename(e)) => Err(e),
    }
}

/// `09:30-10:15`, `09:30` or empty (all day) as minutes.
fn time_range(start: &str, end: &str) -> Result<(u16, u16), &'static str> {
    let a = clock::parse_time(start).ok_or("Start is a time, as 09:30.")?;
    let b = if end.is_empty() { (a + 60).min(24 * 60 - 1) } else { clock::parse_time(end).ok_or("End is a time, as 10:30.")? };
    if b <= a { return Err("The event must end after it starts, on the same day."); }
    Ok((a, b))
}

impl App {
    pub fn local_offset(&self) -> i32 { self.clock.home_zone().offset((self.now_ms / 60_000) as i64) }
    fn save(&mut self, window: &mut Window) {
        let text = self.cal.serialize();
        match save_file(window, FILE, text.as_bytes()) {
            Ok(()) => sex_pdx::serial_record!("[calendar.saved] events={} bytes={}", self.cal.events.len(), text.len()),
            Err(e) => {
                sex_pdx::serial_record!("[calendar.save.failed] status={}", e);
                self.status = String::from(core::str::from_utf8(files::message(e)).unwrap_or("Not saved."));
            }
        }
    }
    fn save_clock(&mut self, window: &mut Window) {
        if let Err(e) = save_file(window, CLOCK, self.clock.serialize().as_bytes()) {
            self.status = String::from(core::str::from_utf8(files::message(e)).unwrap_or("Not saved."));
        }
    }
    fn new_uid(&mut self) -> String {
        self.uid_counter += 1;
        format!("{}-{}-{}@date.sexos", stamp(self.now_ms), self.uid_counter, sex_pdx::get_ticks() % 100_000)
    }
    fn select(&mut self, day: Date) {
        let month_changed = (day.year, day.month) != (self.selected.year, self.selected.month);
        self.selected = day;
        self.picked = 0;
        if month_changed { sex_pdx::serial_record!("[calendar.month] month={:04}-{:02}", day.year, day.month); }
    }
    fn set_view(&mut self, view: View) {
        self.view = view;
        self.agenda = false;
        self.picked = 0;
        sex_pdx::serial_record!("[date.view] view={:?} date={}", view, self.selected);
    }
    fn open_day(&mut self) {
        self.agenda = true;
        self.picked = 0;
        let events = self.cal.on_day(self.selected);
        sex_pdx::serial_record!("[calendar.day] date={} events={}", self.selected, events.len());
        for e in &events {
            sex_pdx::serial_record!("[calendar.event] date={} when={} title={}", self.selected, when(e), e.title);
        }
    }
    fn read_file(&mut self, window: &mut Window, path: &[u8]) -> Option<String> {
        let input = unsafe { &mut *core::ptr::addr_of_mut!(IMPORT) };
        let name = core::str::from_utf8(path).unwrap_or("?");
        match files::read(window, path, input) {
            Ok(n) if n == input.len() => { self.status = String::from("That file is larger than 1 MiB."); None }
            Ok(n) => Some(String::from_utf8_lossy(&input[..n]).into_owned()),
            Err(e) => {
                sex_pdx::serial_record!("[calendar.import.failed] path={} status={}", name, e);
                self.status = format!("Could not read {name}: {}", core::str::from_utf8(files::message(e)).unwrap_or("?"));
                None
            }
        }
    }
    fn import(&mut self, window: &mut Window, path: &[u8]) {
        let name = String::from(core::str::from_utf8(path).unwrap_or("?"));
        let Some(text) = self.read_file(window, path) else { return };
        // An account file: kept in the program's folder, then used to sync.
        if name.ends_with(".dav") {
            match FileAccount::parse(&text) {
                Some(a) => {
                    let _ = files::write(window, ACCOUNT, text.as_bytes());
                    sex_pdx::serial_record!("[date.account] url={} user={}", a.url, a.user);
                    self.status = format!("CalDAV account {} kept; s syncs.", a.url);
                }
                None => self.status = format!("{name} is not an account (url=, user=, password=)."),
            }
            return;
        }
        match ics::import(&text) {
            Ok(mut events) => {
                let found = events.len();
                let invitations = events.iter().filter(|e| e.invitation).count();
                for e in &mut events { e.calendar = self.target; if e.uid.is_empty() { e.uid = self.new_uid(); } }
                let added = self.cal.merge(events);
                sex_pdx::serial_record!("[calendar.imported] events={} added={}", found, added);
                if invitations > 0 { sex_pdx::serial_record!("[date.invitations] count={}", invitations); }
                self.status = if invitations > 0 { format!("{invitations} invitation(s) from {name}: open the day, a accepts, x declines.") }
                    else { format!("Imported {found} events from {name} ({added} new).") };
                if added > 0 { self.save(window); }
            }
            Err(_) => {
                sex_pdx::serial_record!("[calendar.import.failed] path={} status=not-calendar", name);
                self.status = format!("{name} is not an iCalendar file.");
            }
        }
    }
    fn account(&mut self, window: &mut Window) -> Option<FileAccount> {
        let store = unsafe { &mut *core::ptr::addr_of_mut!(IMPORT) };
        let n = files::read(window, ACCOUNT, store).ok()?;
        FileAccount::parse(&String::from_utf8_lossy(&store[..n]))
    }
    fn me(&mut self, window: &mut Window) -> Vec<String> {
        self.account(window).map(|a| a.email).filter(|e| !e.is_empty()).into_iter().collect()
    }
    fn sync(&mut self, window: &mut Window) {
        let Some(account) = self.account(window) else {
            self.status = String::from("No CalDAV account: run +net date @account.dav (url=, user=, password=).");
            sex_pdx::serial_record!("[date.sync.failed] reason=no-account");
            return;
        };
        let stamp = stamp(self.now_ms);
        let mut cal = core::mem::take(&mut self.cal);
        let result = (|| -> Result<(usize, usize, usize), sex_dav::Error> {
            let (mut t, base) = dav::transport(window, &account).ok_or(sex_dav::Error::Address)?;
            if !cal.calendars.iter().any(|c| !c.url.is_empty()) {
                let found = sex_dav::sync::discover(&mut t, &base, sex_dav::dav::Kind::Calendar)?;
                if found.is_empty() { cal.add_calendar("Server", &base); }
                for f in found {
                    let id = cal.add_calendar(&f.name, &f.path);
                    if let Some(c) = f.color { cal.info_mut(id).color = c; }
                    sex_pdx::serial_record!("[date.sync.found] id={} name={} path={}", id, f.name, f.path);
                }
            }
            let ids: Vec<u16> = cal.calendars.iter().filter(|c| !c.url.is_empty()).map(|c| c.id).collect();
            let (mut pulled, mut pushed, mut conflicts) = (0, 0, 0);
            for id in ids {
                let out = dav::sync_calendar(&mut t, &mut cal, id, &stamp)?;
                let r = &out.report;
                // The server won; our copies are kept in a local calendar of notes.
                if !r.conflicts.is_empty() {
                    let notes = cal.calendars.iter().find(|c| c.name == "Conflicts" && c.url.is_empty()).map(|c| c.id);
                    let notes = notes.unwrap_or_else(|| cal.add_calendar("Conflicts", ""));
                    for note in &r.conflicts {
                        for mut e in ics::import(note).unwrap_or_default() {
                            e.calendar = notes;
                            e.title = format!("Conflict: {}", e.title);
                            e.uid = format!("{}-conflict", e.uid);
                            cal.events.push(e);
                        }
                    }
                }
                sex_pdx::serial_record!("[date.sync] calendar={} unchanged={} incremental={} pulled={} removed={} pushed={} deleted={} conflicts={} failed={}",
                    cal.info(id).name, r.unchanged as u8, r.incremental as u8, r.pulled, r.removed, r.pushed, r.deleted, r.conflicts.len(), r.failed);
                pulled += r.pulled + r.removed;
                pushed += r.pushed + r.deleted;
                conflicts += r.conflicts.len();
            }
            Ok((pulled, pushed, conflicts))
        })();
        self.cal = cal;
        // The server changed the list outside the history: undo can't take that back.
        self.history.clear();
        self.undo_order.retain(|e| !*e);
        self.redo_order.retain(|e| !*e);
        match result {
            Ok((pulled, pushed, conflicts)) => {
                sex_pdx::serial_record!("[date.sync.done] events={} pulled={} pushed={} conflicts={}", self.cal.events.len(), pulled, pushed, conflicts);
                self.status = format!("Synced: {pulled} from the server, {pushed} to it{}.", if conflicts > 0 { format!(", {conflicts} conflict(s) kept as notes") } else { String::new() });
            }
            Err(e) => {
                sex_pdx::serial_record!("[date.sync.failed] error={:?}", e);
                self.status = format!("Sync failed: {e:?}");
            }
        }
        self.save(window);
    }
    fn export(&mut self, window: &mut Window) {
        let shown: Vec<&Entry> = self.cal.events.iter().filter(|e| self.cal.shown(e)).collect();
        let text = ics::export(shown.iter().copied(), None, &stamp(self.now_ms));
        let n = shown.len();
        match files::write(window, b"date-export.ics", text.as_bytes()) {
            Ok(()) => { sex_pdx::serial_record!("[date.exported] events={} bytes={}", n, text.len()); self.status = format!("Wrote {n} events to date-export.ics."); }
            Err(e) => self.status = format!("Not written: {}", core::str::from_utf8(files::message(e)).unwrap_or("?")),
        }
    }
    fn answer(&mut self, window: &mut Window, answer: PartStat) {
        let Some(target) = self.cal.on_day(self.selected).get(self.picked).map(|e| (*e).clone()) else { return };
        let me = self.me(window);
        let me: Vec<&str> = me.iter().map(String::as_str).collect();
        let Some(e) = self.cal.events.iter_mut().find(|e| **e == target) else { return };
        if !e.respond(&me, answer) { self.status = String::from("No attendee to answer for."); return; }
        let reply = ics::reply(e, &me, &stamp(self.now_ms)).unwrap_or_default();
        let uid = e.uid.clone();
        // Valentine sends replies; until then the reply waits in this folder.
        let name = format!("reply-{}", sex_dav::resource_name(&uid, ".ics"));
        let _ = files::write(window, name.as_bytes(), reply.as_bytes());
        sex_pdx::serial_record!("[date.invite.answered] uid={} partstat={} reply={} bytes={}", uid, answer.as_str(), name, reply.len());
        self.status = format!("{} \"{}\"; the reply is in {name}.", if answer == PartStat::Accepted { "Accepted" } else { "Declined" }, target.title);
        self.save(window);
    }
    fn ring(&mut self, kind: &str, title: &str, body: &str) {
        let posted = sex_pdx::notify::post(title.as_bytes(), body.as_bytes(), sex_pdx::notify::URGENCY_CRITICAL);
        sex_pdx::serial_record!("[date.alarm.fired] kind={} title={} notified={}", kind, title, posted as u8);
        self.banner = Some(if body.is_empty() { String::from(title) } else { format!("{title}: {body}") });
        self.rung = self.banner.clone();
    }
    /// Looks at the clock: reminders, alarms and timers due since last time. Returns
    /// whether anything rang.
    fn tick(&mut self, window: &mut Window) -> bool {
        self.now_ms = now_ms();
        if self.now_ms == 0 { return false; }
        let mut rang = false;
        for t in self.clock.timers_done(self.now_ms) {
            self.ring("timer", if t.label.is_empty() { "Timer" } else { &t.label }, &format!("{} timer done", clock::format_duration(t.seconds as u64)));
            rang = true;
        }
        let minute = (self.now_ms / 60_000) as i64;
        if minute > self.last_minute {
            let offset = self.local_offset();
            for (i, day, at) in self.cal.reminders_due(self.last_minute, minute, offset) {
                let e = &self.cal.events[i];
                let (title, start) = (e.title.clone(), e.start_minute_utc(day, offset));
                let lead = (start - at).max(0);
                let body = if lead == 0 { format!("now, {}", when(e)) } else { format!("in {} min, {} {}", lead, day, when(e)) };
                self.ring("reminder", &title, &body);
                rang = true;
            }
            for a in self.clock.alarms_due(self.last_minute, minute) {
                self.ring("alarm", if a.label.is_empty() { "Alarm" } else { &a.label }, &format!("{:02}:{:02}", a.minute / 60, a.minute % 60));
                rang = true;
            }
            self.last_minute = minute;
            let today = self.clock.home_zone().local(minute).0;
            if today != self.today { self.today = today; rang = true; }
        }
        if rang { self.save_clock(window); }
        rang
    }
    /// The picked event of the chosen day, as its index in `cal.events`.
    fn picked_index(&self) -> Option<usize> {
        let target = self.cal.on_day(self.selected).get(self.picked).map(|e| (*e).clone())?;
        self.cal.events.iter().position(|e| *e == target)
    }
    fn picked_or_say(&mut self) -> Option<usize> {
        let i = self.picked_index();
        if i.is_none() { self.status = format!("No event on {} to work on: pick one in the day's list (Enter).", self.selected); }
        i
    }
    /// One event change that Ctrl+Z can take back: added (no `before`), removed (no
    /// `after`) or replaced at `index`.
    fn event_edit(&mut self, window: &mut Window, index: usize, before: Option<Entry>, after: Option<Entry>) {
        if before == after { return; }
        match (&before, &after) {
            (None, Some(a)) => self.cal.events.insert(index.min(self.cal.events.len()), a.clone()),
            (Some(_), None) => { self.cal.events.remove(index); }
            (Some(_), Some(a)) => self.cal.events[index] = a.clone(),
            (None, None) => return,
        }
        self.history.push(EventEdit { index, before, after });
        self.undo_order.push(true);
        self.redo_order.clear();
        self.save(window);
    }
    /// One clock change Ctrl+Z can take back.
    fn clock_edit(&mut self, window: &mut Window, kind: ClockEditKind, f: impl FnOnce(&mut Clock) -> bool) -> bool {
        let before = ClockState::from_clock(&self.clock);
        if !f(&mut self.clock) { return false; }
        let after = ClockState::from_clock(&self.clock);
        if before == after { return false; }
        self.clock_history.push(before, after, kind);
        self.undo_order.push(false);
        self.redo_order.clear();
        self.save_clock(window);
        true
    }
    /// Ctrl+Z (`back`) or Ctrl+Y.
    fn undo(&mut self, window: &mut Window, back: bool) {
        let order = if back { &mut self.undo_order } else { &mut self.redo_order };
        let Some(events) = order.pop() else { self.status = String::from(if back { "Nothing to undo." } else { "Nothing to redo." }); return };
        let done = if events {
            if back { self.history.undo(&mut self.cal.events) } else { self.history.redo(&mut self.cal.events) }
        } else {
            let now = self.now_ms;
            if back { self.clock_history.undo_at(&mut self.clock, now).is_some() } else { self.clock_history.redo_at(&mut self.clock, now).is_some() }
        };
        if !done {
            // Something else changed it since (a sync, a timer that rang): that history is gone.
            self.undo_order.retain(|e| *e != events);
            self.redo_order.retain(|e| *e != events);
            self.status = String::from("That changed since, so it can't be undone.");
            return;
        }
        if back { self.redo_order.push(events); } else { self.undo_order.push(events); }
        if events { self.save(window); } else { self.save_clock(window); }
        self.picked = self.picked.min(self.cal.on_day(self.selected).len().saturating_sub(1));
        sex_pdx::serial_record!("[date.history] {} events={}", if back { "undo" } else { "redo" }, events as u8);
        self.status = String::from(if back { "Undone." } else { "Redone." });
    }
    fn delete_picked(&mut self, window: &mut Window) {
        let Some(i) = self.picked_or_say() else { return };
        let gone = self.cal.events[i].clone();
        // One on a server waits to be deleted there at the next sync.
        let after = (!gone.href.is_empty()).then(|| Entry { state: SyncState::Deleted, ..gone.clone() });
        sex_pdx::serial_record!("[calendar.removed] date={} title={}", self.selected, gone.title);
        self.status = format!("Removed \"{}\". Ctrl+Z brings it back.", gone.title);
        self.event_edit(window, i, Some(gone), after);
        self.picked = self.picked.saturating_sub(1);
    }
    fn linked(&self, calendar: u16) -> bool { !self.cal.info(calendar).url.is_empty() }
    fn copy_event(&mut self, window: &mut Window, i: usize, day: Date) {
        let uid = self.new_uid();
        let src = self.cal.events[i].clone();
        let copy = src.copy_occurrence_to(day, uid, self.linked(src.calendar));
        sex_pdx::serial_record!("[date.event.copied] from={} to={} title={}", self.selected, day, copy.title);
        self.status = format!("Copied \"{}\" to {day}.", copy.title);
        let n = self.cal.events.len();
        self.event_edit(window, n, None, Some(copy));
    }
    /// A menu command, by its number in `chrome`.
    fn run(&mut self, window: &mut Window, n: u8) {
        use chrome::*;
        let step = |app: &App, forward: bool| match app.view {
            View::Month => app.selected.add_months(if forward { 1 } else { -1 }),
            View::Week => app.selected.add_days(if forward { 7 } else { -7 }),
            View::Wave => app.selected.add_days(if forward { 13 } else { -13 }),
            View::Round => app.selected.add_days(if forward { 260 } else { -260 }),
            View::Count => app.selected.add_days(if forward { 20 } else { -20 }),
            _ => app.selected.add_days(if forward { 1 } else { -1 }),
        };
        match n {
            NEW_EVENT => self.form = Some((dialogs::event(self.selected, None), Dialog::Event(None))),
            NEW_CALENDAR => self.form = Some((dialogs::calendar(), Dialog::Calendar)),
            SAVE => { self.save(window); self.save_clock(window); self.status = String::from("Saved."); }
            EXPORT => self.export(window),
            SYNC => self.sync(window),
            UNDO => self.undo(window, true),
            REDO => self.undo(window, false),
            EDIT_EVENT => if let Some(i) = self.picked_or_say() {
                let f = dialogs::event(self.selected, Some(&self.cal.events[i]));
                self.form = Some((f, Dialog::Event(Some(i))));
            },
            COPY_TO | MOVE_TO => if let Some(i) = self.picked_or_say() {
                self.form = Some((dialogs::place(self.selected.add_days(1), n == COPY_TO), Dialog::Place(i)));
            },
            COPY_TOMORROW => if let Some(i) = self.picked_or_say() { let d = self.selected.add_days(1); self.copy_event(window, i, d); },
            DELETE => self.delete_picked(window),
            GO_TO => self.form = Some((dialogs::go_to(self.selected), Dialog::GoTo)),
            TODAY => self.select(self.today),
            PREVIOUS => { let d = step(self, false); self.select(d); }
            NEXT => { let d = step(self, true); self.select(d); }
            MONTH => self.set_view(View::Month),
            WEEK => self.set_view(View::Week),
            DAY => self.set_view(View::Day),
            CLOCK => self.set_view(View::Clock),
            CALENDARS => self.set_view(View::Calendars),
            WAVE => self.set_view(View::Wave),
            ROUND => self.set_view(View::Round),
            COUNT => self.set_view(View::Count),
            MAYA_LAYER => {
                self.maya = !self.maya;
                sex_pdx::serial_record!("[date.maya.layer] on={}", self.maya as u8);
                self.status = String::from(if self.maya { "The Maya count shows on every day." } else { "Gregorian days only; Y brings the Maya count back." });
            }
            OPEN_DAY => self.open_day(),
            ACCEPT => self.answer(window, PartStat::Accepted),
            DECLINE => self.answer(window, PartStat::Declined),
            NEW_ALARM => self.form = Some((dialogs::alarm(), Dialog::Alarm)),
            NEW_TIMER => self.form = Some((dialogs::timer(), Dialog::Timer)),
            ADD_ZONE | HOME_ZONE => self.form = Some((dialogs::zone(n == HOME_ZONE), Dialog::Zone)),
            SNOOZE => match self.rung.clone() {
                Some(what) => {
                    let now = self.now_ms;
                    if self.clock_edit(window, ClockEditKind::Timer, |c| c.snooze_notice(now, &what)) {
                        sex_pdx::serial_record!("[date.snoozed] minutes=5");
                        self.status = format!("Snoozed \"{what}\" for 5 minutes.");
                    } else { self.status = String::from("This machine has no clock to snooze with."); }
                }
                None => self.status = String::from("Nothing rang to snooze."),
            },
            SHORTCUTS => self.help = true,
            _ => {}
        }
        if let Some((f, _)) = &self.form { sex_pdx::serial_record!("[date.dialog] {}", f.title); }
    }
    /// A dialog's OK: done, or the reason it can't be (the dialog stays open with it).
    fn submit_form(&mut self, window: &mut Window, words: String) {
        let Some((mut form, dialog)) = self.form.take() else { return };
        sex_pdx::serial_record!("[date.dialog.ok] {}", form.title);
        if let Err(why) = self.answer_form(window, dialog, &words) { form.error = String::from(why); self.form = Some((form, dialog)); }
    }
    fn answer_form(&mut self, window: &mut Window, dialog: Dialog, words: &str) -> Result<(), &'static str> {
        let f = dialogs::fields(words);
        let field = |i: usize| f.get(i).copied().unwrap_or("");
        let day = |text: &str| Date::parse(text).ok_or("The date is year-month-day, as 2026-03-16.");
        match dialog {
            Dialog::Event(which) => {
                let (mut title, date) = (String::from(field(0)), day(field(1))?);
                let mut time = if field(2) == "timed" { Some(time_range(field(3), field(4))?) } else { None };
                // `09:30 Dentist` in the title is a time too, as the quick entry always was.
                if which.is_none() {
                    let quick = quick_event(date, &title);
                    if quick.time.is_some() { time = quick.time; title = quick.title; }
                }
                if title.is_empty() || title.chars().count() > 120 { return Err("Give the event a title (up to 120 characters)."); }
                match which {
                    None => {
                        let mut e = Entry::all_day(date, &title);
                        e.time = time;
                        e.location = String::from(field(5));
                        e.uid = self.new_uid();
                        e.calendar = self.target;
                        if self.linked(self.target) { e.state = SyncState::New; }
                        sex_pdx::serial_record!("[calendar.added] date={} when={} title={}", e.start, when(&e), e.title);
                        self.status = format!("Added \"{}\" on {}.", e.title, e.start);
                        let n = self.cal.events.len();
                        self.event_edit(window, n, None, Some(e));
                        self.select(date);
                    }
                    Some(i) => {
                        let before = self.cal.events.get(i).cloned().ok_or("That event is gone.")?;
                        let linked = self.linked(before.calendar);
                        let mut e = before.retitled_personal(&title, linked)?;
                        e = e.located_personal(field(5), linked)?;
                        if e.time != time { e = e.timed_personal(time, linked)?; }
                        if e.start != date { e = e.moved_personal_to(date, linked)?; }
                        sex_pdx::serial_record!("[date.event.edited] date={} when={} title={}", e.start, when(&e), e.title);
                        self.status = format!("Saved \"{}\". Ctrl+Z takes it back.", e.title);
                        self.event_edit(window, i, Some(before), Some(e));
                        self.select(date);
                    }
                }
            }
            Dialog::Place(i) => {
                let date = day(field(0))?;
                if i >= self.cal.events.len() { return Err("That event is gone."); }
                if field(1) == "copy" { self.copy_event(window, i, date); } else {
                    let before = self.cal.events[i].clone();
                    let moved = before.moved_personal_to(date, self.linked(before.calendar))?;
                    sex_pdx::serial_record!("[date.event.moved] from={} to={} title={}", before.start, date, moved.title);
                    self.status = format!("Moved \"{}\" to {date}.", moved.title);
                    self.event_edit(window, i, Some(before), Some(moved));
                }
                self.select(date);
            }
            Dialog::GoTo => { let d = day(field(0))?; self.select(d); }
            Dialog::Alarm => {
                let minute = clock::parse_time(field(0)).ok_or("The time is hours and minutes, as 07:30.")?;
                let label = String::from(field(1));
                self.clock_edit(window, ClockEditKind::Alarm, |c| { c.alarms.push(Alarm { minute, days: 0, enabled: true, label: label.clone() }); true });
                sex_pdx::serial_record!("[date.alarm.added] time={:02}:{:02} label={}", minute / 60, minute % 60, label);
                self.status = format!("Alarm at {:02}:{:02}.", minute / 60, minute % 60);
            }
            Dialog::Timer => {
                let seconds = clock::parse_duration(field(0)).ok_or("The length is like 5m, 90s or 1h30m.")?;
                if self.now_ms == 0 { return Err("This machine has no clock for a timer."); }
                let (ends_ms, label) = (self.now_ms + seconds as u64 * 1000, String::from(field(1)));
                self.clock_edit(window, ClockEditKind::Timer, |c| { c.timers.push(Timer { ends_ms, seconds, label: label.clone() }); true });
                sex_pdx::serial_record!("[date.timer.started] seconds={} label={}", seconds, label);
                self.status = format!("Timer: {}.", clock::format_duration(seconds as u64));
            }
            Dialog::Zone => {
                let z = tz::find(field(0)).ok_or("No zone by that name: try a city, or Area/City.")?;
                let home = field(1) == "home";
                self.clock_edit(window, ClockEditKind::Zone, |c| {
                    if home { c.home = z.name.into(); } else if !c.zones.iter().any(|n| n == z.name) {
                        if c.zones.is_empty() { c.zones = c.world().iter().map(|z| String::from(z.name)).collect(); }
                        c.zones.push(z.name.into());
                    }
                    true
                });
                sex_pdx::serial_record!("[date.zone] zone={} home={}", z.name, home as u8);
                self.status = format!("{} ({})", z.city, z.name);
            }
            Dialog::Calendar => {
                let name = field(0);
                if name.is_empty() { return Err("Give the calendar a name."); }
                let id = self.cal.add_calendar(name, "");
                self.target = id;
                sex_pdx::serial_record!("[date.calendar.added] id={} name={}", id, name);
                self.save(window);
            }
        }
        Ok(())
    }
    fn clock_rows(&self) -> usize { self.clock.alarms.len() + self.clock.timers.len() + self.clock.world().len() }
    fn key(&mut self, window: &mut Window, key: sex_pdx::app_key::Key) {
        // An open dialog takes every key: Enter is OK, Esc Cancel.
        if let Some((form, _)) = self.form.as_mut() {
            match form.key(key) {
                Done::Open => {}
                Done::Cancel => self.form = None,
                Done::Ok(words) => self.submit_form(window, words),
            }
            return;
        }
        if self.help { self.help = false; return; }
        match self.chrome.key(key) {
            Hit::Run(act) => { self.injected = Some(act); return; }
            Hit::Took(_) => return,
            _ => {}
        }
        let typed = sex_app::typed(key);
        // Keys that are menu commands.
        let k = chrome::k::Z;
        let command = match (key.code, key.control, key.shift, typed) {
            (0x3B, false, _, _) => Some(chrome::SHORTCUTS),
            (0x3C, false, _, _) => Some(chrome::EDIT_EVENT),
            (c, true, false, _) if c == k => Some(chrome::UNDO),
            (c, true, true, _) if c == k => Some(chrome::REDO),
            (chrome::k::Y, true, _, _) => Some(chrome::REDO),
            (chrome::k::G, true, false, _) => Some(chrome::GO_TO),
            (chrome::k::D, true, false, _) => Some(chrome::COPY_TOMORROW),
            (chrome::k::C, true, true, _) => Some(chrome::COPY_TO),
            (chrome::k::M, true, true, _) => Some(chrome::MOVE_TO),
            (_, false, _, Some(b'S')) => Some(chrome::SNOOZE),
            _ => None,
        };
        if let Some(n) = command { return self.run(window, n); }
        if self.agenda {
            match (key.code, sex_app::nav(key), typed) {
                (0x01 | 0x1C, _, _) => self.agenda = false,
                (_, Some(Nav::Up), _) => self.picked = self.picked.saturating_sub(1),
                (_, Some(Nav::Down), _) => self.picked = (self.picked + 1).min(self.cal.on_day(self.selected).len().saturating_sub(1)),
                (_, Some(Nav::Delete), _) | (0x6F, _, _) => self.delete_picked(window),
                (_, _, Some(b'a')) => self.answer(window, PartStat::Accepted),
                (_, _, Some(b'x')) => self.answer(window, PartStat::Declined),
                _ => {}
            }
            return;
        }
        // Standard Ctrl shortcuts: Ctrl+S save, Ctrl+E export ICS, Ctrl+N new item.
        if key.control {
            match key.code {
                0x1F => return self.run(window, chrome::SAVE),
                0x12 => return self.run(window, chrome::EXPORT),
                0x31 => return self.run(window, match self.view {
                    View::Clock => chrome::NEW_ALARM,
                    View::Calendars => chrome::NEW_CALENDAR,
                    _ => chrome::NEW_EVENT,
                }),
                _ => {}
            }
        }
        // Keys every view shares.
        match typed {
            Some(b'm') => return self.set_view(View::Month),
            Some(b'w') => return self.set_view(View::Week),
            Some(b'd') => return self.set_view(View::Day),
            Some(b'c') => return self.set_view(View::Clock),
            Some(b'l') => return self.set_view(View::Calendars),
            Some(b'v') => return self.set_view(View::Wave),
            Some(b'k') => return self.set_view(View::Round),
            Some(b'o') => return self.set_view(View::Count),
            Some(b'y') => return self.run(window, chrome::MAYA_LAYER),
            Some(d @ b'1'..=b'8') => return self.set_view(views::TAB_VIEWS[(d - b'1') as usize]),
            Some(b's') => return self.sync(window),
            Some(b'e') => return self.export(window),
            _ => {}
        }
        match self.view {
            View::Month => match (key.code, sex_app::nav(key), typed) {
                (0x1C, _, _) => self.open_day(),
                (0x49 | 0x68, _, _) => self.select(self.selected.add_months(-1)),
                (0x51 | 0x6D, _, _) => self.select(self.selected.add_months(1)),
                (_, Some(Nav::Left), _) => self.select(self.selected.add_days(-1)),
                (_, Some(Nav::Right), _) => self.select(self.selected.add_days(1)),
                (_, Some(Nav::Up), _) => self.select(self.selected.add_days(-7)),
                (_, Some(Nav::Down), _) => self.select(self.selected.add_days(7)),
                (_, Some(Nav::Home), _) | (_, _, Some(b't')) => self.select(self.today),
                (_, _, Some(b'n')) => self.run(window, chrome::NEW_EVENT),
                _ => {}
            },
            View::Week | View::Day => match (key.code, sex_app::nav(key), typed) {
                (0x1C, _, _) => self.open_day(),
                (0x49 | 0x68, _, _) => self.select(self.selected.add_days(-7)),
                (0x51 | 0x6D, _, _) => self.select(self.selected.add_days(7)),
                (_, Some(Nav::Left), _) => self.select(self.selected.add_days(-1)),
                (_, Some(Nav::Right), _) => self.select(self.selected.add_days(1)),
                (_, Some(Nav::Up), _) => self.first_hour = self.first_hour.saturating_sub(1),
                (_, Some(Nav::Down), _) => self.first_hour = (self.first_hour + 1).min(23),
                (_, Some(Nav::Home), _) | (_, _, Some(b't')) => self.select(self.today),
                (_, _, Some(b'n')) => self.run(window, chrome::NEW_EVENT),
                _ => {}
            },
            // The Maya views: Left/Right a day (a column of 20 in the 260), Up/Down a day
            // (a row of ten in the winal), Page Up/Down a wave, a round or a winal.
            View::Wave | View::Round | View::Count => {
                let (across, down, page) = match self.view { View::Wave => (1, 1, 13), View::Round => (20, 1, 260), _ => (1, 10, 20) };
                match (key.code, sex_app::nav(key), typed) {
                    (0x1C, _, _) => self.open_day(),
                    (0x49 | 0x68, _, _) => self.select(self.selected.add_days(-page)),
                    (0x51 | 0x6D, _, _) => self.select(self.selected.add_days(page)),
                    (_, Some(Nav::Left), _) => self.select(self.selected.add_days(-across)),
                    (_, Some(Nav::Right), _) => self.select(self.selected.add_days(across)),
                    (_, Some(Nav::Up), _) => self.select(self.selected.add_days(-down)),
                    (_, Some(Nav::Down), _) => self.select(self.selected.add_days(down)),
                    (_, Some(Nav::Home), _) | (_, _, Some(b't')) => self.select(self.today),
                    (_, _, Some(b'n')) => self.run(window, chrome::NEW_EVENT),
                    _ => {}
                }
            }
            View::Clock => {
                let (na, nt) = (self.clock.alarms.len(), self.clock.timers.len());
                match (sex_app::nav(key), typed) {
                    (Some(Nav::Up), _) => self.picked = self.picked.saturating_sub(1),
                    (Some(Nav::Down), _) => self.picked = (self.picked + 1).min(self.clock_rows().saturating_sub(1)),
                    (_, Some(b'n')) => self.run(window, chrome::NEW_ALARM),
                    (_, Some(b'r')) => self.run(window, chrome::NEW_TIMER),
                    (_, Some(b'z')) => self.run(window, chrome::ADD_ZONE),
                    (_, Some(b'h')) => self.run(window, chrome::HOME_ZONE),
                    (_, Some(b' ')) if self.picked < na => {
                        let p = self.picked;
                        self.clock_edit(window, ClockEditKind::Alarm, |c| { c.alarms[p].enabled = !c.alarms[p].enabled; true });
                    }
                    (Some(Nav::Delete), _) => {
                        let p = self.picked;
                        let kind = if p < na { ClockEditKind::Alarm } else if p < na + nt { ClockEditKind::Timer } else { ClockEditKind::Zone };
                        self.clock_edit(window, kind, |c| {
                            if p < na { c.alarms.remove(p); }
                            else if p < na + nt { c.timers.remove(p - na); }
                            else {
                                if c.zones.is_empty() { c.zones = c.world().iter().map(|z| String::from(z.name)).collect(); }
                                if p - na - nt < c.zones.len() { c.zones.remove(p - na - nt); }
                            }
                            true
                        });
                        self.picked = self.picked.min(self.clock_rows().saturating_sub(1));
                    }
                    _ => {}
                }
            }
            View::Calendars => {
                let all = self.cal.all_calendars();
                match (key.code, sex_app::nav(key), typed) {
                    (_, Some(Nav::Up), _) => self.picked = self.picked.saturating_sub(1),
                    (_, Some(Nav::Down), _) => self.picked = (self.picked + 1).min(all.len().saturating_sub(1)),
                    (0x1C, _, _) | (_, _, Some(b' ')) => if let Some(c) = all.get(self.picked) { self.toggle_calendar(window, c.id) },
                    (_, _, Some(b'n')) => self.run(window, chrome::NEW_CALENDAR),
                    _ => {}
                }
                if let Some(c) = self.cal.all_calendars().get(self.picked) {
                    if self.target != c.id { sex_pdx::serial_record!("[date.calendar.target] id={} name={}", c.id, c.name); }
                    self.target = c.id;
                }
            }
        }
    }
    fn toggle_calendar(&mut self, window: &mut Window, id: u16) {
        let shown = self.cal.toggle(id);
        sex_pdx::serial_record!("[date.calendar.toggled] id={} visible={}", id, shown as u8);
        self.save(window);
    }
    fn click(&mut self, window: &mut Window, x: i32, y: i32) {
        let l = views::Layout::new(views::body_size(window.size()));
        if let Some(tab) = l.tab_at(x, y) {
            self.set_view(views::TAB_VIEWS[tab]);
            return;
        }
        match self.view {
            View::Month => {
                let Some(i) = l.cell_at(x, y) else { return };
                let day = MonthGrid::of(self.selected).cell(i);
                if day == self.selected { self.open_day(); } else { self.agenda = false; self.select(day); }
            }
            View::Week | View::Day => {
                let Some((col, hour)) = l.hour_at(x, y, if self.view == View::Week { 7 } else { 1 }, self.first_hour) else { return };
                let day = if self.view == View::Week { views::week_start(self.selected).add_days(col as i64) } else { self.selected };
                if day == self.selected && hour.is_none() { self.open_day(); } else { self.agenda = false; self.select(day); }
            }
            View::Wave => {
                let Some(t) = l.wave_at(x, y) else { return };
                let k = maya::kin(self.selected);
                let Some(kin) = maya::Kin::new(k.wave_spell().number() + t as u16 - 1) else { return };
                let day = maya::date_of(kin, maya::date_of(k.wave_spell(), self.selected));
                if day == self.selected { self.open_day(); } else { self.agenda = false; self.select(day); }
            }
            View::Round => {
                let Some(n) = l.module_at(x, y) else { return };
                let day = maya::round(self.selected)[n as usize - 1];
                if day == self.selected { self.open_day(); } else { self.agenda = false; self.select(day); }
            }
            View::Count => {
                let Some(i) = l.winal_at(x, y) else { return };
                let Some(m) = maya::maya(self.selected) else { return };
                let day = self.selected.add_days(i - m.long_count.kin as i64);
                if day == self.selected { self.open_day(); } else { self.agenda = false; self.select(day); }
            }
            View::Calendars => {
                let Some(row) = l.row_at(y) else { return };
                if let Some(c) = self.cal.all_calendars().get(row) {
                    self.picked = row;
                    self.target = c.id;
                    if x < l.grid_x + 40 { let id = c.id; self.toggle_calendar(window, id); }
                }
            }
            View::Clock => if let Some(row) = l.row_at(y) { self.picked = row.min(self.clock_rows().saturating_sub(1)) },
        }
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let mut window = Window::open();
    window.title(b"Dreamroot");
    // F1, F2 and F10 (the menus) come here rather than to the desktop.
    let _ = window.want_keys(sex_pdx::app_key::DESKTOP_KEYS);
    let mut faces = views::Faces { small: Face::new(10, 20), tiny: Face::new(8, 16), big: Face::new(16, 30), pen: sex_office::Pen::sans(13), bold: sex_office::Pen::new(sex_font::GEIST_SANS_SEMIBOLD, 15), glyphs: maya::Glyphs::new() };
    let now = now_ms();
    let store = unsafe { &mut *core::ptr::addr_of_mut!(STORE) };
    let cal = match files::read(&mut window, FILE, store) {
        Ok(n) => Calendar::parse(&String::from_utf8_lossy(&store[..n])),
        Err(_) => Calendar::default(),
    };
    let clock = match files::read(&mut window, CLOCK, store) {
        Ok(n) => Clock::parse(&String::from_utf8_lossy(&store[..n])),
        Err(_) => Clock::default(),
    };
    sex_pdx::serial_record!("[calendar.loaded] events={}", cal.events.len());
    // Today as the kernel's civil clock has it, in the local zone; a machine without
    // one starts where the program was written.
    let minute = (now / 60_000) as i64;
    let today = if now == 0 { Date { year: 2026, month: 1, day: 1 } } else { clock.home_zone().local(minute).0 };
    let mut app = App { cal, clock, today, selected: today, view: View::Month, maya: true, agenda: false, chrome: Chrome::new(chrome::MENUS, chrome::BUTTONS, None), injected: None, form: None, help: false, rung: None,
        history: EventHistory::default(), clock_history: ClockHistory::default(), undo_order: Vec::new(), redo_order: Vec::new(), status: String::new(), banner: None,
        picked: 0, first_hour: 7, target: 0, now_ms: now, last_minute: minute, uid_counter: 0 };
    let mut args = [0u8; sex_pdx::fs::ARGS_MAX];
    let given = files::args(&mut window, &mut args);
    let mut path_copy = [0u8; sex_pdx::fs::ARGS_MAX];
    let mut paths: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    for word in given.split(|b| *b == b' ') {
        if word.first() == Some(&b'@') { path_copy[at..at + word.len()].copy_from_slice(word); paths.push((at, word.len())); at += word.len(); }
    }
    for (start, len) in paths { app.import(&mut window, &path_copy[start..start + len]); }
    views::render(&mut window, &mut app, &mut faces);
    sex_pdx::serial_record!("[calendar.ready] target={} task={} today={} month={:04}-{:02}", window.target, window.task, today, today.year, today.month);
    let mut shown_second = now / 1000;
    loop {
        let Some(event) = window.next_within(500) else {
            let rang = app.tick(&mut window);
            let second = app.now_ms / 1000;
            if rang || (app.view == View::Clock && second != shown_second) {
                shown_second = second;
                views::render(&mut window, &mut app, &mut faces);
            }
            continue;
        };
        match event {
            Event::Close => { sex_pdx::serial_record!("[calendar.closed] target={} task={}", window.target, window.task); window.close() }
            Event::Key(key) => { app.status.clear(); app.banner = None; app.key(&mut window, key); }
            Event::Pointer(p) => {
                // The dialog, then the shortcuts card, then the menus and toolbar, then the views.
                if let Some((form, _)) = app.form.as_mut() {
                    match form.pointer(p) {
                        Some(Done::Ok(words)) => app.submit_form(&mut window, words),
                        Some(Done::Cancel) => app.form = None,
                        _ => if !matches!(p.kind, Kind::Down { .. }) { continue },
                    }
                } else if app.help {
                    if !matches!(p.kind, Kind::Down { .. }) { continue }
                    app.help = false;
                } else {
                    match app.chrome.pointer(p) {
                        Hit::Run(act) => app.injected = Some(act),
                        Hit::Took(redraw) => if !redraw { continue },
                        _ => {
                            let y = p.y as i32 - chrome::TOP;
                            match p.kind {
                                Kind::Down { button: 0 } if y >= 0 => { app.banner = None; app.click(&mut window, p.x as i32, y); }
                                Kind::Wheel { steps } if matches!(app.view, View::Week | View::Day) => app.first_hour = (app.first_hour as i32 - steps as i32).clamp(0, 23) as u16,
                                Kind::Wheel { steps } if app.view == View::Month => app.select(app.selected.add_days(if steps > 0 { -7 } else { 7 })),
                                _ => continue,
                            }
                        }
                    }
                }
            }
            Event::Drop { .. } | Event::DragEnded { .. } | Event::KeyUp(_) => continue,
            Event::Resize { .. } => {}
        }
        // A menu item or toolbar button chosen above.
        if let Some(act) = app.injected.take() {
            match act {
                Act::App(n) => app.run(&mut window, n),
                Act::Key(..) => if let Some(key) = chrome::key_for(act) { app.key(&mut window, key) },
                _ => {}
            }
        }
        app.tick(&mut window);
        views::render(&mut window, &mut app, &mut faces);
    }
}
