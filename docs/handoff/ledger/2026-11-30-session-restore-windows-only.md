# 2026-11-30: Session restore brings back windows, not console commands

At boot on the x17, session restore started `/bin/zebra` twice with its old arguments:
a one-shot `zebra pull` and `zebra serve`. Both started before Wi-Fi was up, so the
pull failed with "Network is unreachable".

## Changes
- **Only runs with a window come back** (`sex_pdx::session_restore`). A new kind,
  `SHOWN` (4), is sent by Shell when a program row's window is committed for the first
  time (`shell_registration_reply_poll`). Whorl marks that run as shown and saves only
  shown runs to `/.session`. A console command (`zebra pull`, a benchmark, a server
  without a window) belongs to the terminal that ran it, so it is never run again at
  boot.
- **Session messages go to the boot console.** `session_tell` now sends to
  `boot_incarnation(App::Spindle).route_slot`, where the session lives. Before, it sent
  to whichever Whorl window was in front, so a successor window could swallow `ENDED`.
  That left finished runs in `/.session`.
- **A restored run that needs `+net` waits for the network.** It waits for Wi-Fi to
  join, or until nothing is joining, for up to `NETWORK_WAIT_TICKS` (150 s), then
  starts anyway. The serial record is `[spindle.session.restore.wait]`.

Spindle terminal windows are windows, so they still come back. Restoring a terminal's
scrollback is left to the terminal itself and is a later stage of the Spindle work.

ABI: a new `session_restore::SHOWN` = 4, which older consoles ignore. Hashes are re-pinned.
