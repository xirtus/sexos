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
