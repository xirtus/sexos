# Kaleidoscope: selector match index and a pacing line (2026-12-05)

Thread "Port WebKit into Kaleidoscope". Stop-gap speed work on today's engine while
the WebKit port starts.

- `sex-html`: a styling pass builds a per-node class-key table and an ancestor filter
  (`Dom::index_for_matching`, dropped by a guard when the pass ends). `has_class`
  rejects on integer keys, and child/descendant selector steps skip the walk up the
  tree when the filter shows no ancestor can match. Host replay, Wikipedia "Rust"
  article (19,381 nodes): restyle 250-340 ms to about 115 ms; YouTube home 47-57 ms to
  about 42-50 ms. Painted output is byte-identical on both.
- `apps/web`: `[web.pace] ms= frames= busy_ms= events= worst_event_ms= ticks=
  worst_tick_ms=` once a second when the window did any work. Input waits behind
  whatever the single loop is running, so the worst stretch bounds input delay.
- `sex-web` example `site`: `SITE_SCROLL=N` (scroll paint timing) and
  `SITE_RELAYOUT=N` (layout timing).

Measured on the same host against Chromium (same saved pages): Chromium restyles and
lays out a one-node change in 0.2 ms; this engine still redoes the whole page
(about 200 ms on that article after this change). x17 proof owed before merge.

## Stop during a load (same day)

Andreas: opening Kaleidoscope restores the last page (YouTube), the window freezes
while it loads, and neither Stop nor the address bar answer. Cause: page loads wait on
the network inside the single loop and never read window events.

`Browser::stop_asked` now runs inside those waits (`http_pending`, `prefetch`): Escape
or the Stop button ends the load; a click on the tabs or toolbar, a Control/Alt
shortcut or closing the window ends it too and is kept (with everything else read
meanwhile) in `Browser::backlog` for the main loop. Log: `[web.stop] kept=N`. Scripts
that run long are not interruptible yet. x17 proof owed.

## Address bar keys go ahead of page timers (same day)

Andreas: clicking and typing in the address bar is slow. The page's timers, scripts
and layout share the loop with the bar, so each key waited behind page work. While
the bar is being edited, page timers now wait 120 ms after each key (at most one
second in a row), so the next key is handled at once. A click that lands while a
long script or layout is already running still waits for it; `[web.pace]`
`worst_tick_ms` on the x17 will size that.

## Stop during a page's own scripts (same day)

`stop_asked` only covered network waits. A page's loading scripts (YouTube: seconds)
still held the window. Now the script engine's own clock reads (QuickJS's interrupt
check, so also inside one long script) ask `Document::stop`; Kaleidoscope's
`script_stop` looks at arrived input every 16 ms through the new `sex_app::urgent`
(no `Window` needed; every message but plain pointer moves stays queued in the
mailbox, in order). Escape, a Control/Alt shortcut, a click in the bar or tabs, or
closing the window ends the running script as one that ran out of time, skips the
remaining loading scripts and `ready`, and the queued click or key then does its own
work (a click on Stop does not become a Reload). Log: `[web.stop] script=1`.
Test: `stop_hook_ends_a_running_script_and_the_page_lives_on` (sex-js, both tiers).

## Address bar stays alive during a page's scripts (same day)

`run_scripts` lends the browser to `script_stop` for each script evaluation
(`Serving::arm`, a raw pointer that is only used while that frame does not touch the
browser). `Browser::serve_bar` then takes window events every 16 ms in the middle of
the script: a click into the address field starts editing, typed keys edit and are
drawn at once, and the script goes on. Enter, Escape (when not editing), Stop, a
shortcut, a toolbar or tab click, or closing the window end the script; unhandled
events wait in `backlog`. The page's display list is not changed by a running script,
so drawing it meanwhile is safe; the document is not read (only its owner id).

The same service runs during a loaded page's timers (`tick_inner`): script and bar
reach the browser through one raw pointer and touch different parts (`draw` uses the
last seen capture state instead of reading the document while a script has it).
There, Escape and the Reload button keep their usual meaning (`SERVING_LOADED`).
