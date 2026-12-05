# 2026-11-30: Whorl's tether heals itself; Whorl's window says "Whorl"

Seen on the x17 in test 59:
1. Whorl's window was titled "Spindle".
2. A tether stuck in "retrying" after boot never recovered.
3. `tether off` said "closing… closed", yet `tether 192.168.1.177` then answered
   "already running (tether off first)".

## apps/spindle/src/tether_command.rs
- **Retries never run out.** An outbound tether makes 8 quick attempts, then keeps
  trying every 30 s (`LONG_RETRY_MS`) until `tether off`. It says so once. The tether is
  how test images arrive, so it never gives up on its own.
- **A dropped link reconnects.** When a live outbound link drops (the peer closed, or a
  network error), the tether closes the flow and connects again. Before, it ended.
- **Closing always finishes.** A close the network never answers is taken as done after
  4 s (`CLOSE_GIVE_UP_MS`), so `tether off` always reaches "closed". A retry's close
  that is never answered moves on to the next attempt.
- **`tether off` cancels the boot reconnect.** It stops a saved tether that the boot
  reconnect is still waiting to start (`AUTOCONF.cancel_saved_tether`, flag
  `no_tether`).
- **`tether HOST` while connecting or retrying starts over** toward HOST. While the old
  attempt is still closing, the new one starts once the close completes. Bare `tether`
  says "already up to H:P" for a live link to the same place, and "tether off first to
  change it" for a live link elsewhere.
- **New serial records** for diagnosis: `[spindle.tether.off]`, `[spindle.tether.restart]`,
  `[spindle.tether.reconnect]`, `[spindle.tether.closed] ... forced=1` and
  `[spindle.tether.retryclose.timeout]`.

Open question: point 3 may also come from two Whorl instances. After the window closed,
Super+Enter routes to a successor incarnation, which has its own tether. The test 59
logs (`[spindle.incarnation.start]`, `[whorl.desk.run]`) will tell.

## Title
The window label for App::Spindle (the Whorl recovery console) is now "Whorl". It
changed in `desktop_style::native_label`, reader_glue, voyeur, Shell's window label and
the notification sender. The tests and the screen-reader and notification gates are
updated to match.

No ABI or kernel change.
