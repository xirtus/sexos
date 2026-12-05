// SPDX-License-Identifier: GPL-3.0-only
//! Dreamroot's menu bar (File, Edit, View, Event, Clock, Help) and toolbar, drawn by the
//! office apps' shared chrome (`sex_office::chrome`). Commands with a key name it, so
//! the menu and the key run the same code; the rest are Dreamroot's own numbers.
pub use sex_office::chrome::*;

pub const NEW_EVENT: u8 = 1;
pub const NEW_CALENDAR: u8 = 2;
pub const EXPORT: u8 = 3;
pub const SYNC: u8 = 4;
pub const SAVE: u8 = 5;
pub const UNDO: u8 = 6;
pub const REDO: u8 = 7;
pub const EDIT_EVENT: u8 = 8;
pub const COPY_TO: u8 = 9;
pub const MOVE_TO: u8 = 10;
pub const COPY_TOMORROW: u8 = 11;
pub const DELETE: u8 = 12;
pub const GO_TO: u8 = 13;
pub const TODAY: u8 = 14;
pub const PREVIOUS: u8 = 15;
pub const NEXT: u8 = 16;
pub const MONTH: u8 = 17;
pub const WEEK: u8 = 18;
pub const DAY: u8 = 19;
pub const CLOCK: u8 = 20;
pub const CALENDARS: u8 = 21;
pub const ACCEPT: u8 = 22;
pub const DECLINE: u8 = 23;
pub const NEW_ALARM: u8 = 24;
pub const NEW_TIMER: u8 = 25;
pub const ADD_ZONE: u8 = 26;
pub const HOME_ZONE: u8 = 27;
pub const SNOOZE: u8 = 28;
pub const SHORTCUTS: u8 = 29;
pub const OPEN_DAY: u8 = 30;
pub const WAVE: u8 = 31;
pub const ROUND: u8 = 32;
pub const COUNT: u8 = 33;
pub const MAYA_LAYER: u8 = 34;

const FILE: &[Item] = &[
    Some(("New Event…", "Ctrl+N", Act::App(NEW_EVENT))),
    Some(("New Calendar…", "", Act::App(NEW_CALENDAR))),
    None,
    Some(("Save", "Ctrl+S", Act::App(SAVE))),
    Some(("Export All to .ics", "Ctrl+E", Act::App(EXPORT))),
    None,
    Some(("Sync with Server", "S", Act::App(SYNC))),
];
const EDIT: &[Item] = &[
    Some(("Undo", "Ctrl+Z", Act::App(UNDO))),
    Some(("Redo", "Ctrl+Y", Act::App(REDO))),
    None,
    Some(("Edit Event…", "F2", Act::App(EDIT_EVENT))),
    Some(("Copy to Date…", "Ctrl+Shift+C", Act::App(COPY_TO))),
    Some(("Move to Date…", "Ctrl+Shift+M", Act::App(MOVE_TO))),
    Some(("Duplicate to Tomorrow", "Ctrl+D", Act::App(COPY_TOMORROW))),
    None,
    Some(("Delete Event", "Del", Act::App(DELETE))),
];
const VIEW: &[Item] = &[
    Some(("Month", "M", Act::App(MONTH))),
    Some(("Week", "W", Act::App(WEEK))),
    Some(("Day", "D", Act::App(DAY))),
    Some(("Wave Spell", "V", Act::App(WAVE))),
    Some(("260 Kin", "K", Act::App(ROUND))),
    Some(("Long Count", "O", Act::App(COUNT))),
    Some(("Clock", "C", Act::App(CLOCK))),
    Some(("Calendars", "L", Act::App(CALENDARS))),
    None,
    Some(("Maya Count on Every Day", "Y", Act::App(MAYA_LAYER))),
    None,
    Some(("Today", "T", Act::App(TODAY))),
    Some(("Previous", "Page Up", Act::App(PREVIOUS))),
    Some(("Next", "Page Down", Act::App(NEXT))),
    Some(("Go to Date…", "Ctrl+G", Act::App(GO_TO))),
    None,
    Some(("Show the Day's Events", "Enter", Act::App(OPEN_DAY))),
];
const EVENT: &[Item] = &[
    Some(("Accept Invitation", "A", Act::App(ACCEPT))),
    Some(("Decline Invitation", "X", Act::App(DECLINE))),
];
const CLOCK_MENU: &[Item] = &[
    Some(("New Alarm…", "", Act::App(NEW_ALARM))),
    Some(("New Timer…", "", Act::App(NEW_TIMER))),
    None,
    Some(("Add Time Zone…", "", Act::App(ADD_ZONE))),
    Some(("Set Home Time Zone…", "", Act::App(HOME_ZONE))),
    None,
    Some(("Snooze 5 Minutes", "Shift+S", Act::App(SNOOZE))),
];
const HELP: &[Item] = &[
    Some(("Keyboard Shortcuts", "F1", Act::App(SHORTCUTS))),
];

pub const MENUS: &[Menu] = &[("File", FILE), ("Edit", EDIT), ("View", VIEW), ("Event", EVENT), ("Clock", CLOCK_MENU), ("Help", HELP)];

pub const BUTTONS: &[Button] = &[
    Some((Face::Icon("plus"), "New Event", Act::App(NEW_EVENT))),
    Some((Face::Icon("edit"), "Edit Event", Act::App(EDIT_EVENT))),
    Some((Face::Icon("trash"), "Delete Event", Act::App(DELETE))),
    None,
    Some((Face::Icon("undo"), "Undo", Act::App(UNDO))),
    Some((Face::Icon("redo"), "Redo", Act::App(REDO))),
    None,
    Some((Face::Icon("chevron-left"), "Previous", Act::App(PREVIOUS))),
    Some((Face::Icon("home"), "Today", Act::App(TODAY))),
    Some((Face::Icon("chevron-right"), "Next", Act::App(NEXT))),
    None,
    Some((Face::Icon("refresh"), "Sync", Act::App(SYNC))),
    Some((Face::Icon("bell"), "New Alarm", Act::App(NEW_ALARM))),
];

/// The shortcuts card (F1).
pub const SHORTCUT_TEXT: &str = "Views: M month, W week, D day, V wave spell, K the 260 kin, O Long Count, C clock, L calendars (or 1 to 8). Y shows or hides the Maya count on the month and week days. T or Home today, Page Up/Down previous and next, Ctrl+G go to a date, Enter shows the day's events. \
Events: Ctrl+N new, F2 edit, Del delete, Ctrl+Shift+C copy to a date, Ctrl+Shift+M move to a date, Ctrl+D duplicate to tomorrow, A accept and X decline an invitation. \
Ctrl+Z undo, Ctrl+Y redo. Ctrl+S save, Ctrl+E export .ics, S sync. Clock: Shift+S snoozes what rang for 5 minutes. F10 opens the menus.";
