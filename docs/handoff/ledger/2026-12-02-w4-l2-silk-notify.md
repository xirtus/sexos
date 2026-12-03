# Wave 4, Lane 2 — Silk Shell Notification Center, MRU Switcher & Spaces Manager

- **Date:** 2026-12-02
- **Branch:** `next-wave/w4-l2-silk-notify` (branched from `c8885106e`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Scope:** `servers/silk-shell/`, `servers/silkbar/` (checked), `docs/handoff/ledger/2026-12-02-w4-l2-silk-notify.md`

## Delivered

### 1. Notification Center & Do-Not-Disturb (`servers/silk-shell/src/notifications.rs`)
- Pure `#![no_std]` + `alloc` `NotificationCenter` (`const fn new()`, default capacity 64, preferring eviction of oldest non-Critical entries when full).
- **Urgency tiers:** `Urgency::Low` (4 s default toast TTL), `Urgency::Normal` (6 s default toast TTL), and `Urgency::Critical` (sticky by default unless given an explicit TTL).
- **Per-app grouping & collapse counts:** `grouped_by_app()` groups notifications (ASCII case-insensitive) newest-first with `total_count`, `unread_count`, `collapsed_count`, `highest_urgency`, `latest_id`, and `latest_created_at_ms`.
- **Do-Not-Disturb / Focus Mode:** `DndMode::Off`, `DndMode::Manual`, and `DndMode::Scheduled { start_min, end_min }` (supporting both same-day and overnight wrap-around windows); `Critical` alerts always punch through DND.
- **Auto-dismiss timers & management:** `tick(now_ms)`, `active_toasts(now_ms)`, `dismiss_toast(id)`, `clear_app(app)`, `clear_all()`, `unread_count()`, `unread_count_for_app(app)`, `mark_read(id)`, `mark_app_read(app)`, and `mark_all_read()`.

### 2. MRU `Alt+Tab` Window Switcher (`servers/silk-shell/src/switcher.rs`)
- Pure `#![no_std]`, zero-allocation `WindowSwitcher` (`const fn new()`, up to 64 windows) maintaining MRU focus order (`register_window`, `remove_window`, `on_focus`, `move_window_to_space`, `mru_ids`).
- **Cycling modes:** `Alt+Tab` forward (`step_forward`), `Alt+Shift+Tab` backward (`step_backward`), and `Alt+Grave` / `Alt+Shift+Grave` same-app cycling (`step_same_app`).
- **Space filtering:** Optional `current_space_only` filter restricting candidates to the active Space.
- **Cancel-restore & commit:** `Esc` (`cancel()`) restores the pre-switcher focused window without altering MRU order; `Alt` release (`commit()`) commits the selected window and promotes it to MRU head. Includes `handle_key(...)` dispatcher.

### 3. Space Rename, Reorder & Dynamic Creation (`servers/silk-shell/src/spaces_mgr.rs`)
- Pure `#![no_std]`, zero-allocation `SpacesManager` (`const fn new()`, up to `MAX_SPACES = 16`).
- **Custom names:** Defaults to `"Main"`, `"Code"`, `"Web"`, `"Media"` with UTF-8 boundary-safe `rename(index, name)`.
- **Dynamic lifecycle:** `create(Option<&str>)` up to 16 Spaces and `close_empty(index)` refusing non-empty Spaces or the last remaining Space while preserving active Space identity.
- **Reordering:** `swap(a, b)` and `move_space(from, to)` keeping the active Space tracked across moves.
- **SilkBar pill strip export:** Per-Space active window counts (`set_window_count`, `inc_window_count`, `dec_window_count`, `total_windows`) and urgency flags exported via `pill_strip(&mut [SpacePill])`.
- Mounted `notifications`, `switcher`, and `spaces_mgr` cleanly in `servers/silk-shell/src/main.rs` with zero change to `wait_fingerprint('servers/silk-shell/src/main.rs')`.

## Verification

| Check | Command | Result |
|---|---|---|
| Cross target check | `cargo check -p silk-shell -p silkbar --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem` | PASS (0 errors, 0 warnings in new modules) |
| Notification Center host tests | `rustc --edition 2021 --test servers/silk-shell/src/notifications.rs` | PASS (5/5) |
| MRU Window Switcher host tests | `rustc --edition 2021 --test servers/silk-shell/src/switcher.rs` | PASS (5/5) |
| Spaces Manager host tests | `rustc --edition 2021 --test servers/silk-shell/src/spaces_mgr.rs` | PASS (4/4) |
| Self-wait source contract | `python3 -m unittest scripts/tests/test_self_wait_source.py` | PASS (16/16) |
| Design guardrails | Zero `sudo` occurrences; canon names used (`Bell`, `Collar`, `Spindle`, `Quil`, `Jot`, `Qupid`, `Kaleidoscope`) | PASS |
