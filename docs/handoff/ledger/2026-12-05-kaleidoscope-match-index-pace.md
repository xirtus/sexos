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
