# Lane 2 Ledger — Silk Shell Split & IPC v2 Event Loop Audit

- **Date**: 2026-12-02
- **Branch**: `next-wave/l2-silk-shell-split` (from `origin/master` @ `236e25a3a`)
- **Write scope**: `servers/silk-shell/`, `docs/handoff/ledger/2026-12-02-l2-silk-shell-split.md` (`servers/silkbar/` audited read-only; zero edits to `kernel/src/` or `apps/`).

---

## 1. `servers/silk-shell/src/main.rs` Monolith Split (Zero Behavior Change)

`servers/silk-shell/src/main.rs` was reduced from **29,658 lines** to **7,383 lines** (**-22,275 lines / -75.1%**) by extracting **16 cohesive, self-contained modules** with zero behavior change.

| File | Lines | Responsibility |
| --- | ---: | --- |
| `servers/silk-shell/src/main.rs` | 7,383 | Crate root, core state/constants, boot `_start` + main event loop, wait-bearing proofs (preserves `wait-v1` fingerprint) |
| `servers/silk-shell/src/window_ops.rs` | 3,010 | Lifecycle helpers, selected window options, frame zoom/maximize, tab strip, focus, OS panels, SilkBar click, scene layout snapshots |
| `servers/silk-shell/src/input_routing.rs` | 2,420 | Pointer state (`apply_rel_pointer`, `process_abs_tablet`), `handle_hid_event`, hit testing, `click_hit_test_and_focus`, snapshot/dead-surface guards |
| `servers/silk-shell/src/proofs_desktop.rs` | 1,967 | Desktop, browser, SilkBar, Bell, and frame proof harnesses (non-wait) |
| `servers/silk-shell/src/ipc_dispatch.rs` | 1,859 | Main PDX opcode `match msg.type_id` dispatcher (`dispatch_pdx_message` + `DispatchOutcome`), keeping `OP_WINDOW_OPEN_COMBINED` fastpath in `main.rs` |
| `servers/silk-shell/src/proofs_interactive.rs` | 1,790 | Command palette, launcher, and keyboard interaction proof harnesses (non-wait) |
| `servers/silk-shell/src/linen_quil_model.rs` | 1,566 | J1 Linen object table, J3 Quil buffer table/UI, J4 Linen-to-Quil link model, `LauncherFocus` |
| `servers/silk-shell/src/command_palette.rs` | 1,448 | K11 command palette rendering, filtering, action execution, `LaunchRun` |
| `servers/silk-shell/src/app_surfaces.rs` | 1,375 | Linen, Quil, Mesh, Collar, and Bell surface control helpers |
| `servers/silk-shell/src/atlas_mode.rs` | 1,329 | Scene/workspace helpers, Atlas capture, scene settings helpers, Atlas render stub, `handle_atlas_keyboard` |
| `servers/silk-shell/src/spindle_terminal.rs` | 1,286 | Spindle terminal state, vi-mode, Spiderweb fuzzy finder, scrollback ring, structured result model |
| `servers/silk-shell/src/collar_policy.rs` | 1,110 | C2 Collar-gated operation policy, grant table + audit ring, V3 manifest review, J7 Bell link events |
| `servers/silk-shell/src/desktop_overlays.rs` | 1,048 | Super chords / WM shortcuts, window overview, screen sharing, screenshot UI, clipboard history, panel tray |
| `servers/silk-shell/src/accessibility_chrome.rs` | 869 | Chrome template model, D2 accessibility node model (`access_handle_keyboard_action`), C3 Atlas visual tokens |
| `servers/silk-shell/src/scene_settings.rs` | 659 | A3 lifecycle state model, scene render token presets, E* storage reply constants, scene settings handler |
| `servers/silk-shell/src/app_lifecycle.rs` | 403 | App custody, clipboard intake/polling, app input polling, lifecycle close/retirement |
| `servers/silk-shell/src/text_sink.rs` | 302 | Focused text sink and keyboard text delivery helpers |

Also removed a redundant duplicate poll invocation line in `_start` (`workspace_refresh_poll(); ... notification_poll();` was called twice consecutively, with the second line being a strict superset adding `autofill_routes::poll();`, `tray_tick();`, and `laptop_poll();`).

---

## 2. Hash Pins & Source-Text Gate Inventory (For Integration)

- **`scripts/check_self_wait.py` (`PASSIVE_OBSERVER_SOURCES`)**: **PRESERVED UNCHANGED**.
  - Verified `wait_fingerprint('servers/silk-shell/src/main.rs') == 'wait-v1:be9e938c6bbdc5e952457d2f9f366404b6d1a3bb14d3990b036606bee9a83069'`.
  - No update needed in `scripts/check_self_wait.py` or `scripts/self_wait_pins.py` (which does not pin `silk-shell/src/main.rs`).
- **`scripts/ipc_fastpath_ci_gate.sh`**: Kept `OP_WINDOW_OPEN_COMBINED` dispatch directly in `main.rs` so line 37 continues to pass.
- **`scripts/service_custody_host_gate.sh`**: Kept the `unsafe { workspace_refresh_poll(); shell_lifecycle_poll(); ... }` poll line in `main.rs`.
- **Scripts/specs that read `servers/silk-shell/src/main.rs` text or compute runtime SHA-256 receipts (outside Lane 2 write scope; note for final integration)**:
  - Substring/source-wiring gates that may look for moved functions in `main.rs` (should scan `servers/silk-shell/src/*.rs` if run after integration):
    - `scripts/display_clock_host_gate.sh`
    - `scripts/shell_app_cleanup_host_gate.sh`
    - `scripts/check_shell_input_custody.py`
    - `scripts/check_incarnation_policy.py`
    - `scripts/launcher_host_gate.sh`
    - `scripts/quil_workflow_gate.py`
    - `scripts/linen_snapshot_host_gate.sh`
    - `scripts/check_shell_spindle_status.py`
    - `scripts/clipboard_host_gate.sh`
    - `scripts/clipboard_workflow_gate.py`
    - `scripts/voyeur_host_gate.sh`
    - `scripts/quil_readability_gate.py`
    - `scripts/app_activation_host_gate.sh`
    - `scripts/linen_text_delivery_gate.sh`
    - `scripts/display_ready_protocol_gate.sh`
    - `scripts/desktop_content_host_gate.sh`
    - `scripts/check_shell_lifecycle_capacity.py`
    - `scripts/check_browser_launch.py`
    - `scripts/tests/test_prepared_ticket_owner.py`, `test_https_asset_gate.py`, `test_palette_commands.py`, `test_browser_reserve_gate.py`, `test_host_source_wiring.py`, `test_recording_stop_routing.py`, `test_launch_exit_identity.py`, `test_browser_wheel_gate.py`, `test_restricted_helper_shell_routes.py`, `test_document_viewport_origin.py`, `test_program_term_native_denial.py`
  - Runtime SHA-256 receipt scripts (compute current file hash dynamically, no hardcoded pin): `scripts/https_document_gate.py`, `scripts/https_import_gate.py`, `scripts/https_asset_gate.py`, `scripts/tls_responsiveness_gate.py`, `scripts/launcher_workflow_gate.py`, `scripts/browser_reserve_gate.py`, `scripts/program_term_native_gate.py`, `scripts/http_content_gate.py`.
  - Spec references: `spec/pdx.sexspec` (L99), `spec/uiir.sexspec` (L135, L161).

---

## 3. IPC v2 (R1) Event Loop Audit (`silk-shell` & `silkbar`)

### Current State (`servers/silk-shell/src/main.rs`)
1. **Busy-spin `sys_yield()` when any of ~30 async/retry flags are set**:
   - On an empty `pdx_try_listen_raw(0)` drain, `main.rs` checks ~30 pending/busy flags (`shell_ready_publisher.is_pending()`, `DESKTOP_RECORDING.pending()`, `CURSOR_SEND_PENDING`, `APP_INPUT.pending()`, `KEY_REPEAT.pending()`, `APP_CUSTODY` pending/close/registration, etc.) and executes `sys_yield(); continue;` — burning CPU quanta (~1 ms ticks) while waiting for backpressure or timers.
   - `KEY_REPEAT.pending()` in particular busy-yields instead of sleeping until its next key-repeat deadline.
2. **Unconditional trailing `sys_yield()`**:
   - The end of `_start`'s loop always executes `sys_yield()` after every dispatched message, even when the PDX inbox still has queued messages ready to drain.
3. **Priority-ordered timer sleeps instead of min-deadline**:
   - `autofill_routes::wake()`, `tray_wake()`, and `lock::next_wake()` are checked sequentially; a longer `autofill_routes::wake()` masks a shorter `tray_wake()` or `lock::next_wake()`.
4. **Redundant double-poll (fixed in this lane)**:
   - Removed the duplicate 18-function poll line in `_start` so each subsystem polls once per iteration.

### Current State (`servers/silkbar/src/main.rs`)
- Line 571: `let _ = sex_pdx::sys_wait_self_ticks(8);` polls `pdx_try_listen_raw(0)` every 8 ticks (~125 wakeups/sec) inside a `cadence_yields < cadence_threshold` loop just to advance a 1 s / 10 s civil clock display (`HH:MM`).

### Target R1 Architecture (Single `ipc_v2` Endpoint + Bound Notification)
- `crates/sex-pdx/src/endpoint.rs` already provides `SYS_ENDPOINT` (105: `OP_CREATE`, `OP_SEND`, `OP_CALL`, `OP_RECV`, `OP_REPLY`, `OP_REPLY_RECV`, `OP_GRANT`, `OP_DERIVE`) and `SYS_NOTIFY` (106: `OP_SIGNAL`, `OP_NOTIFY_WAIT`, `OP_POLL`), and `crates/sex-pdx/src/device.rs` supports binding IRQs to notification bits.
- **Prerequisite (kernel / `sex-pdx` lane)**: Add endpoint-bound notification support (`OP_BIND_NOTIFICATION`) so `OP_RECV` / `OP_REPLY_RECV` wakes atomically on either an incoming IPC v2 message or any set bit in the bound notification word, plus a timer-to-notification binding (or deadline parameter on `OP_RECV`).
- **`silk-shell` migration plan (non-breaking once prerequisite lands)**:
  1. Create one primary `ipc_v2` endpoint + one bound notification (`SHELL_NOTIFY_SLOT`).
  2. Assign dedicated notification bits via `sex_pdx::endpoint::notification_bit`:
     - `bit 0`: unified min-deadline timer wheel (`autofill_routes`, `tray_wake`, `lock::next_wake`, `KEY_REPEAT`, `NOTIFY_NOTICE_UNTIL`, `MEMORY_CRITICAL_SINCE`)
     - `bit 1`: input ring (`sexinput` HID events)
     - `bit 2`: display backpressure / flush ready (`sexdisplay`)
     - `bit 3`: app lifecycle / custody / rebirth / close
     - `bit 4`: clipboard / Linen async / palette / document views
     - `bit 5`: glue panels / popovers / config watch
  3. Replace `pdx_try_listen_raw(0)` + `sys_yield()` + `sys_wait_self_ticks(...)` + `pdx_listen_raw(0)` with a single blocking `endpoint::recv` / `endpoint::reply_recv` loop, dispatching IPC messages via `ipc_dispatch::dispatch_pdx_message` (using `received.badge` for caller authentication) and draining only the subsystems whose notification bits are set.
- **`silkbar` migration plan**:
  - Replace the 8-tick `sys_wait_self_ticks(8)` cadence loop with a single blocking `endpoint::recv` + bound timer notification armed to the next second/minute boundary, eliminating ~125 idle wakeups/sec.

---

## 4. Verification Results

- `cargo check --manifest-path servers/silk-shell/Cargo.toml --target x86_64-sex.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem -Zjson-target-spec` — **PASS** (0 errors).
- `cargo check --manifest-path servers/silkbar/Cargo.toml --target x86_64-sex.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem -Zjson-target-spec` — **PASS** (0 errors).
- `scripts/check_self_wait.py` `wait_fingerprint('servers/silk-shell/src/main.rs')` — **PASS** (`wait-v1:be9e938c6bbdc5e952457d2f9f366404b6d1a3bb14d3990b036606bee9a83069`, exact match).
- Note: Host `cargo test --lib` on macOS aarch64 fails in `crates/sex-pdx` (x86_64 inline `asm!("syscall")`, outside Lane 2 scope); SexOS target `x86_64-sex.json` check is the authoritative build verification for both servers.
