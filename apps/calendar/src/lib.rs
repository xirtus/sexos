// SPDX-License-Identifier: GPL-3.0-only
#![no_std]

extern crate alloc;

use alloc::string::String;
use sex_calendar::{ics, Calendar};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Open,
    Save,
    SaveAs,
    New,
    Quit,
}

impl Action {
    /// Recognizes the standard Ctrl shortcuts using Shell's PS/2 key codes.
    pub fn shortcut(code: u8, control: bool, shift: bool, alt: bool) -> Option<Self> {
        if !control || alt {
            return None;
        }
        match (code, shift) {
            (0x18, false) => Some(Self::Open),
            (0x1f, false) => Some(Self::Save),
            (0x1f, true) => Some(Self::SaveAs),
            (0x31, false) => Some(Self::New),
            (0x10, false) => Some(Self::Quit),
            _ => None,
        }
    }
}

/// An iCalendar snapshot of the visible agenda, with local calendar settings omitted.
pub fn snapshot(cal: &Calendar, dtstamp: &str) -> (usize, String) {
    let events = cal.events.iter().filter(|event| cal.shown(event));
    (events.clone().count(), ics::export(events, None, dtstamp))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_round_trips_visible_events() {
        use sex_calendar::{Date, Event, SyncState};

        let mut cal = Calendar::default();
        let day = Date { year: 2026, month: 12, day: 1 };
        let mut shown = Event::all_day(day, "Review, then publish");
        shown.uid = String::from("review@example.test");
        let mut hidden = Event::all_day(day, "Hidden");
        hidden.calendar = 1;
        cal.toggle(hidden.calendar);
        let mut deleted = Event::all_day(day, "Deleted");
        deleted.state = SyncState::Deleted;
        cal.events.extend([shown, hidden, deleted]);

        let (count, text) = snapshot(&cal, "20261201T070000Z");
        let loaded = ics::import(&text).unwrap();
        assert_eq!(count, 1);
        assert_eq!(loaded.len(), count);
        assert_eq!(loaded[0].title, "Review, then publish");
        assert_eq!(loaded[0].uid, "review@example.test");
        assert!(loaded[0].occurs_on(day));
    }

    #[test]
    fn kde_shortcuts_do_not_take_over_single_letter_controls() {
        for (code, action) in [
            (0x18, Action::Open),
            (0x1f, Action::Save),
            (0x31, Action::New),
            (0x10, Action::Quit),
        ] {
            assert_eq!(Action::shortcut(code, true, false, false), Some(action));
            assert_eq!(Action::shortcut(code, false, false, false), None);
            assert_eq!(Action::shortcut(code, true, false, true), None);
        }
        assert_eq!(Action::shortcut(0x1f, true, true, false), Some(Action::SaveAs));
        assert_eq!(Action::shortcut(0x18, true, true, false), None);
    }
}
