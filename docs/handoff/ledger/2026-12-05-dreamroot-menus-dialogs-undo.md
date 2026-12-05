# Dreamroot: menu bar, dialogs, event editing, undo (Codex #820 Date features, re-done)

- Menu bar + toolbar (apps/calendar/src/chrome.rs, sex_office::chrome): File, Edit, View,
  Event, Clock, Help. F10 opens the menus (want_keys DESKTOP_KEYS). The views draw below
  chrome::TOP; clicks are shifted.
- The bottom-line prompts are gone: New Event / Edit Event (title, date, all day or a
  time, start, end, location), Copy or Move to Date, Go to Date, New Alarm, New Timer,
  Time Zone (world clock or home), New Calendar are sex_office::form dialogs
  (dialogs.rs). A refused answer keeps the dialog open with the reason. `09:30 Dentist`
  typed as a title still sets the time (program_calendar_gate types that).
- From Codex's sex-calendar (whole crate taken: master had not changed it since):
  personal-event edits that keep identity (retitled/located/timed/moved_personal,
  copy_occurrence_to; recurring events and invitations are refused with a reason),
  EventHistory + ClockHistory (Ctrl+Z / Ctrl+Y across both, cleared by a sync),
  Clock::snooze_notice (Shift+S, 5 minutes, survives a restart as a timer),
  storage::finish_replace for staged saves (events.txt and clock.txt are written beside,
  synced, renamed over, synced), conflicts.rs and notice_cursor.rs (not wired yet).
- New keys: F1 shortcuts card, F2 edit, Ctrl+G go to date, Ctrl+D duplicate to tomorrow,
  Ctrl+Shift+C / Ctrl+Shift+M copy / move to a date, Ctrl+Y redo.

Left out of #820's Date: the Bell receipt protocol and hidden notice worker (needs Shell
and Bell changes and its own x17 proof), the conflict review screen (master's sync does not
record conflict source identities yet), the account secret move to Multipass.
