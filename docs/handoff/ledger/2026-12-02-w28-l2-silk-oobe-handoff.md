# W28-L2 Handoff Ledger — Silk Shell First-Boot OOBE, A/B `hotswap` Rollback Menu & X9 Continuity Bridge

- **Date:** 2026-12-02
- **Lane:** W28-L2 (Silk Shell First-Boot OOBE, A/B `hotswap` Boot Menu & X9 Continuity Handoff)
- **Branch:** `next-wave/w28-l2-silk-oobe-handoff`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`

## Summary of Changes

1. **Created `servers/silk-shell/src/oobe_wizard.rs`** (`no_std` + `alloc`, pure integer math, zero warnings under `-D warnings`):
   - **60-Second First-Boot Onboarding Wizard (`OobeWizard`):** ordered state machine (`Welcome` -> `LanguageKeymap` -> `NetworkWifi` -> `DisplayTheme` -> `CollarTrust` -> `TatamiMigration` -> `Ready`) with step validation (`OobeValidationError`), optional step skipping (`NetworkWifi`, `TatamiMigration`), back navigation preserving entered config, integer progress (`progress_permille`), and `estimated_seconds_remaining` countdown (`60 -> 0`).
   - **Collar Trust Profile (`CollarTrustProfile`):** `Strict`, `Balanced`, and `Developer` capability-first defaults gating `graft`, `prune`, `hotswap`, and `Reboot` via Collar.
   - **Graphical A/B `hotswap` Rollback Boot Menu (`HotswapBootMenu`, `BootSlot`):** tracks Slot A and Slot B metadata (`version`, `build_hash`, `SlotHealth`, `boot_attempts`, `is_active`), configurable `auto_fallback_threshold`, `select_rollback`, `record_boot_attempt` with automatic fallback to the healthy alternate slot when threshold is reached, `mark_slot_healthy`, and Collar-gated `confirm_reboot` (`RebootAction::RequiresCollarConfirmation` / `ExecuteReboot`).
   - **Unit tests (5 tests):** full 60-second OOBE flow & validation, optional skip & back navigation, `hotswap` rollback & Collar `Reboot` confirmation, auto-fallback threshold trigger, and canonical UI terminology audit.

2. **Created `servers/silk-shell/src/x9_continuity.rs`** (`no_std` + `alloc`, pure integer math, zero warnings under `-D warnings`):
   - **Universal Drag-and-Drop & X9 Continuity Clipboard Bridge (`X9ContinuityBridge`):** manages paired/trusted X9 peers (`X9Peer`, `X9DeviceClass`, `ScreenEdge`), clipboard offers (`ClipboardOffer`, `OfferStatus`) with MIME validation, size cap, sliding-window rate limit (`ContinuityLimits`), per-offer TTL expiration, and mandatory Collar consent gating (`PendingConsent` -> `Accepted` / `Rejected` / `Expired`).
   - **Cross-Edge Drag Handoff State Machine (`DragHandoffState`):** `Idle` -> `DraggingLocal` -> `CrossingEdge` -> `RemoteHover` -> `Dropped` / `Cancelled`, with Collar edge-handoff confirmation, size/rate enforcement, and immediate cancellation on Collar denial or peer trust revocation.
   - **Unit tests (5 tests):** clipboard trust/size/Collar-consent/TTL enforcement, sliding-window rate limit, full cross-edge drag handoff lifecycle, Collar denial & peer revocation cancellation, and canonical UI terminology audit.

3. **Mounted modules in `servers/silk-shell/src/desktop_hub.rs`** (without touching `servers/silk-shell/src/main.rs`):
   - Mounted `pub mod oobe_wizard;` and `pub mod x9_continuity;` and re-exported public types.
   - Added `oobe: OobeWizard`, `boot_menu: HotswapBootMenu`, and `continuity: X9ContinuityBridge` fields on `DesktopHub`, wired `continuity.expire_offers(now_ms)` into `DesktopHub::tick`, added `oobe_summary()`, `hotswap_boot_summary()`, and `continuity_summary()` accessors, and added integration test `desktop_hub_oobe_hotswap_and_x9_continuity_summaries`.

## Guardrails Checked

- `servers/silk-shell/src/main.rs`: untouched (`wait_fingerprint` pin preserved).
- Pure integer arithmetic only (no `f32`/`f64`, `+soft-float` safe).
- Canonical SexOS UI terminology (`graft`, `prune`, `hotswap`, `Reboot`) verified with zero banned terms.
- Changes isolated strictly to `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`; not pushed to remote.

## Verification

| Check | Result |
|---|---|
| `rustc --edition=2021 --test -D warnings servers/silk-shell/src/desktop_hub.rs` | **88 passed, 0 failed** (11 new tests) |
| `python3 -m unittest scripts/tests/test_self_wait_source.py` | **16/16 OK** |
| `python3 -m unittest scripts/tests/test_ui_naming_guardrails.py` | **6/6 OK** |
| `cargo check -p silk-shell --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec` | **PASS** |
