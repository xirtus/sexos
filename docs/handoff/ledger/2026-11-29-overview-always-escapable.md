# 2026-11-29: the Desktop 1-5 overview strip is always escapable

Andreas, x17 test 42 (third time 2026-11-28): stuck in the white Desktop 1-5 strip; clicks
neither picked a desktop nor closed it, only a reboot helped.

Root cause: the strip is drawn by Display whenever Display last heard `OP_OVERVIEW_SPACES`
active and the switcher is hidden (`noir_spaces::mission_only_open`). Two Shell paths hid the
overview without telling Display:
- `share_finish` (the browser's screen-share picker is the overview): pointer hover during the
  picker publishes the strip, then the pick/cancel hid the switcher but never sent the strip
  EMPTY. Display kept the strip on top while the Shell routed clicks and keys to the desktop.
- `publish_overview_spaces` dropped its pending hide even when Display refused the send.

Fix (silk-shell only, no wire change):
- `share_finish` and every `overview_close` call `space_slide_glue::on_overview_closed()`.
- The hide stays pending until Display accepts it; `space_slide_glue::poll` resends it every
  250 ms (`[shell.overview.hide] status=.. retry=1` when refused).
- The share picker: a click outside a card or the Entire screen button cancels (as Esc does).
- Any Super chord other than Super+W, Super alone included, leaves the overview, picker or strip
  first (`overview_leave`). Esc/Enter and the three-finger swipe down already closed them.

## Round 2 (test 44, 02:08 UTC): stuck again after a top-left click
Photo: the strip is drawn under the SilkBar while Spindle streams `push-file` lines, with no
dimming and no window cards, so Display was drawing a strip the Shell no longer had open (the
Shell's own empty strip dims the desktop; its overview grid draws cards).
- The Shell re-tells Display the strip state every second (`RESYNC_MS`), open or closed, so a
  message lost under load heals within a second. `OVERVIEW_SHOWN` starts true so a restarted
  Shell takes down a strip its previous run left up.
- Display repaints in full on every strip state change (was a surface-area repaint).
- A press while the overview/strip/picker is open drops a leftover pointer state
  (`[shell.overview.unstick] from=..`) instead of the click being swallowed by it.
- Hot corners: the pointer must rest `DWELL_MS` = 300 ms in the corner, and a press there (a
  click on the SilkBar logo) disarms it until the pointer leaves.

## Round 3 (test 45, 03:22 UTC): booted straight into the strip, twice
The photo shows the dimmed empty strip (Shell's MISSION_ONLY mode) with no input after boot;
test 45 was rolled back to 44. Whatever opens it, it can no longer hold the screen:
- Display lease: `noir_spaces` shows the strip only while the Shell's active
  `OP_OVERVIEW_SPACES` arrived within `STRIP_LEASE_MS` = 2.5 s (Shell repeats it every 1 s
  while open); `expire_overview` drops it and repaints (`[display.overview.expired]`).
- Shell idle close: no key, press or desktop hover for `IDLE_CLOSE_MS` = 10 s closes the
  overview/strip (`[shell.overview.idle_close]`).
- Hot corner and three-finger swipe up go through `overview_open_ambient`: nothing opens in
  the first 15 s after the Shell starts (`reason=starting`). A swipe up is deliberate (Andreas:
  Mac-style, up opens, down closes) and opens the empty strip too; the hot corner never opens
  the empty strip and is quiet for `AMBIENT_QUIET_MS` = 5 s after a close
  (`[shell.overview.skip] reason=no_windows|just_closed`). Corner `REARM` 8 -> 32 px.
- The Shell repeats the closed state only for 10 s after a close (steady state stays silent).

## Round 4 (x17 test 47: the strip came up at boot and after a top-left click, gone after ~5 s)

- Why ~5 s, not the 10 s idle close: an idle Shell sleeps until input, so `space_slide_glue::poll`
  never ran its 1 s re-tell and Display's 2.5 s lease dropped the strip while the Shell still held
  it open (and its `overview_key` swallowed keys). `space_slide_glue::wake()` now wakes the Shell
  every 500 ms while the strip or overview is open and every 250 ms while a hide is owed.
- Why it opened: the SilkBar logo sits in the top-left corner, and resting the pointer there to
  click it fires the top-left hot corner after 300 ms. `desktop.corner_top_left` now defaults to
  `none` (Mac-like: no corner does anything); a three-finger swipe up opens the overview. Settings
  still gives any corner an action. `scripts/hot_corner_gate.py` now proves the default does nothing.
- A hot corner set to Overview opens only the window grid, never the empty Desktop strip, even when
  a window is counted that the grid cannot show (`[shell.overview.skip] by=hot_corner reason=no_windows count=N`).
- The key is renamed `desktop.corner_top_left` -> `desktop.corner_logo` (same number 25): Files writes
  every key, so the x17's settings file holds `corner_top_left = "overview"`; under the new name that
  line is skipped as unknown and the new default applies.

## Round 5: the root cause (the hide message showed the strip)

- `OverviewSpacesState::EMPTY.wire()` sets bit 63 (the "state" marker), so `a0 != 0` and Display took
  every hide as "show an empty strip". On master since the strip landed: every close put the strip back
  with nothing to take it down (the 2026-11-28 "stuck white Desktop 1-5 strip"); with round 1's
  `OVERVIEW_SHOWN = true` at start, the Shell's first hide also showed it at boot (test 47), and the
  round-3 lease is what made it vanish after ~5 s. Clicks, Esc and swipes did reach the Shell, which
  closed its (already closed) strip and sent another "hide" that showed it again.
- Fix: `OverviewSpacesState::HIDE_WIRE = [0, 0, 0]` and `wire_shows(a0)`; the Shell hides with
  `HIDE_WIRE`, Display decides with `wire_shows`. Host test `overview_hide_wire_hides` in
  crates/sex-pdx/src/space_slide.rs (run by scripts/service_custody_host_gate.sh).
- QEMU gate scripts/overview_strip_close_gate.py (desktop job): the empty strip closes on Esc, a click
  below it, a desktop tile, Super, and after 10 s idle; after each close the screen matches the desktop
  from before it opened (Display really stopped drawing it), and an untouched strip stays up for 5 s.

## Round 6: a resting pointer gets its corner

- CI (hot_corner_gate on 24a2c89b): the pointer resting in the corner never logged `[shell.hot_corner]`.
  A still pointer sends no input, so the idle Shell never polled again after the 300 ms dwell.
  `Tracker::pending_ms` + `hot_corners_glue::wake()` (in `tray_wake`) wake it when the dwell ends.
  Host test `resting_in_a_corner_asks_for_a_wake`.

## Round 7: the share picker is not idle-closed

CI "Browser gates" (program_web_screenshare_gate) on 754fb1ee: the picker vanished
before the person's click. A program's share request opens the overview grid through
`OVERVIEW.open_grid` directly, which never called `note_activity()`, so the 10 s idle
close saw a stale time and closed it at once (`share_finish(None)`). The share path now
notes activity, and the idle close skips an open share picker (`share_picking()`), since
a program is waiting on the person's choice; Esc or a click elsewhere still says no.

## Round 8: no 1 ms wakes while locked

`hot_corners_glue::poll` returned early while the session was locked, so a dwell started
just before locking (pointer resting in a corner) stayed pending and `wake()` asked for
1 ms forever: a busy Shell under the lock screen. Locked now pauses the tracker
(`Tracker::pause`); test `a_paused_tracker_asks_for_no_wake`.
