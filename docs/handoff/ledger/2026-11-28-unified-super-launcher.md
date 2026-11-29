# 2026-11-28 One launcher on Super

- x17 report (version 21): tapping Super opened the old text "APPS / ACTIONS" palette and the
  Control Hub docked beside it, so it looked like two launchers at once.
- Super alone and Super+D (`WmAction::Launcher`, also hot corners and the Settings launcher
  shortcut) now open Spotlight with the Control Hub docked: one launcher with search, app grid,
  calculator, typed quick controls (`wifi off`, `vol 50`, `dark`, `lock`...) and the hub.
- The palette's commands are Spotlight tiles in the System category (`LaunchTarget::Command`,
  by palette name): Shut Down, Restart, Sleep, Restore/Minimize/Zoom Window, Desktop Overview,
  Notifications, Privacy, brightness, power profiles, battery charge modes. They sit after every
  app in `CATALOG`, so the default grid stays apps; type to find them. The Shell runs them through
  the palette's own executor (`launcher_command` -> `palette_execute_from_key`).
- The classic text palette (Voyeur file results, window rows) moved to Super+Shift+D
  (`WmAction::CommandPalette`) and no longer gets the hub docked beside it.
- Any other Super chord closes Spotlight first, as it already did for the palette.
- Gates: launcher_search, notifications and voyeur QEMU gates open the palette with
  Super+Shift+D; window_manager_gate expects `[shell.spotlight] open=1` on a Super tap.

## Round 2: the old launcher folded into Spotlight (same PR)
- Andreas (x17 test 41 photo): nothing that looks like the old text UI should remain (Spindle aside).
- Voyeur (files via Loom, browser history, open windows, settings pages, clipboard, emoji, answers,
  quick controls) now lists under Spotlight's tiles while typing: one row of best app tiles, up to
  `RESULT_ROWS` = 5 result rows (badge, title, subtitle). `OP_SPOTLIGHT_ROW` 0x303 carries row text
  (`row_part`/`decode_row_part`); `OP_SPOTLIGHT` w0 bits 40-47 = result count, 48-55 = selected row.
  Down enters the rows, Up returns to the tiles, Enter/click runs the row through `voyeur::enter`,
  Tab picks its next action. With no tile matching, the first row is selected at once.
- Super+Shift+D opens the same launcher; the text palette is no longer shown to people (proofs
  still drive it directly).
- Tiles avoid old text views: Mesh starts the Mesh program first; Desktop Overview opens the live
  window grid (Super+W); Privacy/Workspaces/Storage settings rows open Tatami.
- Still old-style, next: Bell (notifications/sound window), Shell Mesh/Collar fallbacks, Linen
  fallback, Atlas stub (F10).
- Gates: launcher_search_gate and voyeur_gate drive Spotlight (`[shell.spotlight.search]` log);
  notifications_gate opens Spindle with Super+Enter.

## Round 3: Notification Center replaces the Bell window (same PR)
- Super+N, the SilkBar bell chip and the Notifications tile open a frosted Notification Center
  panel (top right, under the SilkBar) drawn by sexdisplay, not the old Bell text window.
- Wire (nested in `sex_pdx::spotlight::notify_center`, no ABI hash change): `OP_NOTIFY_CENTER`
  0x304 (arg0 = open | count<<8 | selected<<16 | total<<24), `OP_NOTIFY_CENTER_ROW` 0x305 (same
  row packing as Spotlight rows; fields summary, "App  -  body", 2-letter badge). Newest 5 cards.
- Keys: Up/Down select, Delete/Backspace clears all (`notify_clear_history`), Enter/Esc close.
  A click outside closes it. Opening it closes Spotlight and the reverse.
- Logs `[shell.notify_center] open=1` and keeps `[shell.notify.history] count=N bytes=0 view=center`.
- Still old-style, next: Bell sound panel (PageDown, bg_apps quick action), Mesh/Collar/Linen
  fallbacks, Atlas stub (F10), bare F12/Insert/PageDown keys.
