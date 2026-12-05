// SPDX-License-Identifier: GPL-3.0-only
//! Dreamroot's dialogs: new and edited events, copy or move to a date, go to a date,
//! alarms, timers, time zones and calendars. Each is a `sex_office::form` card; its
//! answer comes back as the fields joined by [`SEP`], and `App::answer` checks it and
//! keeps the card open with the reason when it can't be done.
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use sex_calendar::{Date, Event as Entry};
use sex_office::form::{Field, Form};

/// Between the fields of an answer.
pub const SEP: char = '\u{1f}';

/// What an open dialog is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dialog {
    /// A new event, or the event at this index of `Calendar::events` edited.
    Event(Option<usize>),
    /// Copy or move the event at this index to another day.
    Place(usize),
    GoTo,
    Alarm,
    Timer,
    Zone,
    Calendar,
}

fn join(f: &Form) -> String {
    let mut out = String::new();
    for i in 0..f.fields.len() {
        if i > 0 { out.push(SEP); }
        match &f.fields[i].0 { Field::Text { .. } => out.push_str(f.text(i)), Field::Choice { .. } => out.push_str(f.word(i)) }
    }
    out
}

fn hhmm(m: u16) -> String { format!("{:02}:{:02}", m / 60, m % 60) }

/// New Event, or Edit Event filled in from `e`.
pub fn event(day: Date, e: Option<&Entry>) -> Form {
    let title = e.map_or(String::new(), |e| e.title.clone());
    let place = e.map_or(String::new(), |e| e.location.clone());
    let date = e.map_or(day, |e| e.start);
    let (start, end) = match e.and_then(|e| e.time) { Some((a, b)) => (hhmm(a), hhmm(b)), None => (String::from("09:00"), String::from("10:00")) };
    let mut f = Form::new(if e.is_some() { "Edit Event" } else { "New Event" }, if e.is_some() { "Save" } else { "Add" }, vec![
        (Field::text("Title", title, "Dinner with Sam"), None),
        (Field::text("Date", format!("{date}"), "YYYY-MM-DD"), None),
        (Field::choice("When", &[("All day", "all"), ("At a time", "timed")]), None),
        (Field::text("Starts", start, "09:30"), Some((2, &[1]))),
        (Field::text("Ends", end, "10:30"), Some((2, &[1]))),
        (Field::text("Location", place, "Optional"), None),
    ], join);
    // A new event starts timed, as most are; an edited one as it is.
    if e.map_or(true, |e| e.time.is_some()) { f.set_at(2, 1); }
    f
}

/// Copy to Date (copy) or Move to Date.
pub fn place(day: Date, copy: bool) -> Form {
    let mut f = Form::new(if copy { "Copy Event to Date" } else { "Move Event to Date" }, if copy { "Copy" } else { "Move" }, vec![
        (Field::text("Date", format!("{day}"), "YYYY-MM-DD"), None),
        (Field::choice("Do", &[("Copy", "copy"), ("Move", "move")]), None),
    ], join);
    f.set_at(1, if copy { 0 } else { 1 });
    f
}

pub fn go_to(day: Date) -> Form {
    Form::new("Go to Date", "Go", vec![(Field::text("Date", format!("{day}"), "YYYY-MM-DD"), None)], join)
}

pub fn alarm() -> Form {
    Form::new("New Alarm", "Add", vec![
        (Field::text("Time", "07:30", "HH:MM"), None),
        (Field::text("Label", "", "Wake up"), None),
    ], join)
}

pub fn timer() -> Form {
    Form::new("New Timer", "Start", vec![
        (Field::text("Length", "5m", "5m, 90s, 1h30m"), None),
        (Field::text("Label", "", "Tea"), None),
    ], join)
}

/// Add Time Zone, or Set Home Time Zone (`home`).
pub fn zone(home: bool) -> Form {
    let mut f = Form::new("Time Zone", "OK", vec![
        (Field::text("Zone or city", "", "Europe/Berlin or Tokyo"), None),
        (Field::choice("Use it", &[("In the world clock", "add"), ("As my home zone", "home")]), None),
    ], join);
    f.set_at(1, home as usize);
    f
}

pub fn calendar() -> Form {
    Form::new("New Calendar", "Add", vec![(Field::text("Name", "", "Work"), None)], join)
}

/// The answer's fields, in order.
pub fn fields(words: &str) -> Vec<&str> { words.split(SEP).map(str::trim).collect() }
