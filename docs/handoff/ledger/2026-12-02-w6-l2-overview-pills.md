# Wave 6, Lane 2 — Mission Control Overview & SilkBar Status Pills

- **Date:** 2026-12-02
- **Branch:** `next-wave/w6-l2-overview-pills` (branched from `f2fd36084`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Scope:** `servers/silk-shell/`, `servers/silkbar/`, `docs/handoff/ledger/2026-12-02-w6-l2-overview-pills.md`

## Delivered

### 1. Mission Control / Exposé Overview Engine (`servers/silk-shell/src/overview.rs`)
- Pure `#![no_std]` + `alloc` `OverviewLayout` engine for Atlas Mission Control:
  - **Non-overlapping, aspect-ratio-preserving thumbnail slots (`1..=32` windows):** `choose_grid_dimensions` selects balanced `(cols, rows)` maximizing thumbnail area, horizontally centers the final partial row, and `fit_aspect_ratio` fits each window strictly within its grid cell above the caption label.
  - **Active Space filtering & capacity cap:** Filters windows to `active_space` and caps rendered overview thumbnails at `MAX_OVERVIEW_WINDOWS = 32`.
  - **Live search-to-filter (`filter_query`):** Case-insensitive ASCII substring matching (`contains_ascii_ignore_case`) against window title or application name (`Spindle`, `Quil`, `Kaleidoscope`, `Jot`, `Qupid`, etc.), dynamically recomputing slots and preserving valid selection.
  - **Keyboard navigation (`OverviewKey` -> `OverviewAction`):** Full `Left` / `Right` / `Up` / `Down` (row-aware nearest horizontal center for vertical movement across centered rows), `Enter` (`ActivateWindow`), `Esc` (`Dismiss`), `Char` / `Backspace` live filtering.
  - **Drag-to-Space drop target detection:** Computes non-overlapping `SpaceDropTarget` rects across the top Space strip (`1..=16` Spaces); `begin_drag` / `update_drag` / `end_drag` tracks hovered Space highlights and emits `OverviewAction::MoveWindowToSpace { window_id, target_space }` on cross-Space drop.
- Mounted `mod overview;` in `servers/silk-shell/src/main.rs` with zero change to `wait_fingerprint('servers/silk-shell/src/main.rs')`.

### 2. SilkBar Live Telemetry Status Pills (`servers/silkbar/src/status_pills.rs`)
- Pure `#![no_std]`, zero-heap `StatusPillBar` (`const fn new()`, fixed-capacity `FixedText<N>` buffers):
  - **Battery % + EWMA ETA + Power Profile badge (`P` / `B` / `Q`):** Pure integer EWMA smoother (`BatteryEwma`, `alpha = 1/4`) that resets on charge-state transitions (`Discharging` / `Charging` / `Full` / `AcOnly`), formats compact `XhYYm` / `Ym` ETAs, and sets `Normal` / `Accent` / `Warning` / `Critical` tones.
  - **Audio Route (`BT` / `USB` / `HP` / `HDMI` / `SPK`) + mute / peak bar:** Renders mute state (`<ROUTE> MUTE`) or volume % + 4-segment peak meter (`[....]` .. `[||||]`) with clipping warning tone at `>= 95`.
  - **Network / Captive Portal state:** Formats `NET OFF`, `ETH 1G` / `ETH <N>M`, `WIFI <N>%`, `VPN`, and overrides with `<LINK> PORTAL!` warning tone when a captive portal is detected.
  - **Do-Not-Disturb indicator:** Hidden when inactive; renders `DND`, `DND (N)`, or `DND (99+)` when enabled.
  - **Active Space pill strip:** Fixed-capacity `MAX_SPACES = 16` Space entries rendered as compact bracketed active + `!` urgent strip (`[1:Main] 2:Code 3:Web! 4:Media`), plus combined single-line `format_summary()`.
- Mounted `mod status_pills;` in `servers/silkbar/src/main.rs`.

## Verification

| Check | Command | Result |
|---|---|---|
| Cross target check | `cargo check -p silk-shell -p silkbar --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem` | PASS (0 errors, 0 warnings in new modules) |
| Mission Control overview host tests | `rustc --edition 2021 --test servers/silk-shell/src/overview.rs` | PASS (5/5) |
| SilkBar status pills host tests | `rustc --edition 2021 --test servers/silkbar/src/status_pills.rs` | PASS (4/4) |
| Self-wait source contract | `python3 -m unittest scripts/tests/test_self_wait_source.py` | PASS (16/16) |
| Design guardrails | Zero forbidden privilege terms; canon terminology (`Spindle`, `Quil`, `Jot`, `Qupid`, `Kaleidoscope`, `Atlas`) | PASS |
