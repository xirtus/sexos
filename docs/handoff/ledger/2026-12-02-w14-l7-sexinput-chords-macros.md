# W14-L7 Handoff Ledger: SexInput Chord/Tap-Dance Engine & Adaptive Pointer Accel

- **Date:** 2026-12-02
- **Branch:** `next-wave/w14-l7-sexinput-chords-macros`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Guardrail:** `servers/sexinput/src/main.rs` left 100% untouched (SHA-256 pin preserved).

## Summary of Changes

1. **`servers/sexinput/src/chord_engine.rs`** (`no_std`, zero-heap, fixed-capacity tables):
   - **`TapHoldState` & `TapHoldConfig`**: Home-row mods / dual-role tap-hold state machine with configurable `tapping_term_ms`, permissive-hold nested tap promotion, rolling-typing accidental-mod rejection (interleaved overlap resolves to tap + next key), optional `prior_idle_ms` typing-streak bypass, and stuck-free `release_all()`.
   - **`ChordDetector` & `ChordAction`**: Simultaneous multi-key chord/combo detector (2–4 keys, order-independent) within configurable `window_ms`, supporting `VirtualKey`, `ModKey`, and fixed-length `Macro` actions, plus subset/superset disambiguation and raw key flush on window expiry.
   - **`TapDanceEngine` & `TapDanceBinding`**: Single/double/triple tap multi-tap counter with zero-delay commit when max configured taps are reached and immediate flush on interrupting keys.

2. **`servers/sexinput/src/pointer_accel.rs`** (`no_std`, zero-heap, pure integer Q16.16 fixed-point for `+soft-float` safety):
   - **`PointerAccel` & `AccelProfile`**: `Flat`, `AdaptiveMouse` (libinput-style piecewise speed curve), and `TrackpadMac` (macOS-style precision-damped S-curve with flick boost) over normalized velocity (`px/ms` in Q16.16) using pure integer `isqrt_u64` and `eval_piecewise_q16`.
   - **DPI normalization & sub-pixel remainders**: Normalizes sensor counts against `REFERENCE_DPI = 1000` and preserves symmetric Q16.16 `rem_x_q16` / `rem_y_q16` remainders across calls for zero rounding drift on slow micro-movements.
   - **Scroll momentum scaling (`ScrollMode::Natural` / `ScrollMode::Classic`)**: Direction sign handling, rapid-tick momentum ramp-up with direction-reversal and idle-gap reset, and Q16.16 sub-step remainder accumulation.

3. **`servers/sexinput/src/keymap_layers.rs`**:
   - Mounted both modules via `#[path = "chord_engine.rs"] pub mod chord_engine;` and `#[path = "pointer_accel.rs"] pub mod pointer_accel;` without touching `main.rs`.

## Verification

- `rustc --edition=2021 --test servers/sexinput/src/chord_engine.rs`: **8/8 PASS**
- `rustc --edition=2021 --test servers/sexinput/src/pointer_accel.rs`: **6/6 PASS**
- `rustc --edition=2021 --test servers/sexinput/src/keymap_layers.rs`: **24/24 PASS** (10 existing + 14 new)
- `cargo check -p sexinput --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 warnings in new modules)
- `python3 scripts/tests/test_self_wait_source.py`: **16/16 PASS**
