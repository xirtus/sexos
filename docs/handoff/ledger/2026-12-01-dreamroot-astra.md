# 2026-12-01 — Dreamroot iCalendar files through Loom

Dreamroot uses a green accent and launches with `run date`. The sidebar
buttons and KDE shortcuts open Loom for iCalendar import (Ctrl+O) and pick a
snapshot destination (Ctrl+Shift+S). Ctrl+S saves to the last successfully
written destination in the current run, asking for one on first use. Open
merges into the selected calendar. Snapshots include visible events, and
the app keeps its private agenda and clock files. The existing `e` export
still writes `date-export.ics`. Ctrl+N opens the current view’s add prompt,
and Ctrl+Q quits.

Local checks passed with `cargo test --locked -p calendar --no-default-features`,
`cargo test --locked -p sex-calendar` and the locked release calendar cargo
check for `x86_64-sex-std.json` with `-Z build-std=std,panic_abort`.

x17 OTA checklist after green CI:

- Launch `date` and check the Dreamroot title, green accent and sidebar buttons.
- Choose an iCalendar file through Ctrl+O. Verify the imported event appears
  on the correct day. Cancel the next Open and verify the event remains.
- Save through Loom, add an event with Ctrl+N, and press Ctrl+S. Verify the
  same snapshot contains both events. Use Save As for a second destination,
  then cancel another Save As and verify Ctrl+S still uses the second file.
- Quit with Ctrl+Q and relaunch `date` to verify the private agenda persisted.
