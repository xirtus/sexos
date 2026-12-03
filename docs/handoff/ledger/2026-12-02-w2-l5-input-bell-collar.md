# Wave 2, Lane 5 — macOS Trackpad Feel, Per-App Audio Telemetry & Collar Persistence

- **Date:** 2026-12-02
- **Branch:** `next-wave/w2-l5-input-bell-collar` (base `777a42af3`)
- **Scope:** `servers/sexinput/`, `servers/sexbell/`, `servers/collar/`

## Summary of Changes

### 1. macOS-Caliber Trackpad Gestures & Inertial Scroll (`servers/sexinput/`)
- Added `#![no_std]`, zero-heap `servers/sexinput/src/gestures.rs` (`#[path = "gestures.rs"] pub mod gestures;` inside `touchpad.rs`, leaving `servers/sexinput/src/main.rs` and its timed-wait contract completely untouched):
  - **`InertialScroll`**: 2-finger inertial scrolling with EWMA velocity estimation, exponential friction decay (`236/256` per 8 ms tick), stale-pause rejection, and immediate stop on finger-down / tap.
  - **`ThreeFingerSwipe`**: 3-finger horizontal Space swipe and 3-finger vertical Overview/Mission-Control swipe with axis-lock hysteresis (1.5x dominance) and distance + velocity commit/cancel thresholds (including reverse-flick cancel).
  - **`PalmFilter`**: Contact-area rejection, left/right edge-zone landing suppression, and typing-debounce suppression (`note_key_press`).
  - **`PointerAccel`**: Piecewise-smooth quadratic pointer acceleration curve (`0.625x` precision at low speed, up to `2.5x` fast travel at high speed) with Q8 sub-pixel remainder preservation.
- Wired `TrackpadEngine` into `servers/sexinput/src/touchpad.rs` (`poll()`, `device_sleep()`, `note_key_press()`), scheduling 8 ms inertial wake ticks via `p.next_poll` while preserving the exact reviewed `wait_bound` line for `scripts/tests/test_self_wait_source.py`.

### 2. Per-Stream Audio Mixer Gain, Mute & Peak Telemetry (`servers/sexbell/`)
- Extended `servers/sexbell/src/dsp.rs` with:
  - **`StreamMixerChannel`**: per-stream Q15 gain (`0..=32768`) with smooth 64-sample linear ramp (`GAIN_RAMP_SAMPLES`) to eliminate zipper noise, plus lock-free per-stream mute (`AtomicBool`) that ramps cleanly to zero and restores the stored gain on unmute.
  - **`StreamMeter`**: lock-free atomic peak and RMS (`0..=32767`) level metering with exponential decay (`224/256` per period) for SilkBar's live audio popover.
- Wired `STREAM_CHANNELS` into `servers/sexbell/src/sound.rs` (`render()`, `mixer_request()`, `retire()`), and exposed lock-free telemetry accessors `stream_peak`, `stream_rms`, and `stream_telemetry`.

### 3. Collar Rules Hot-Reload, Compact Diary Codec & Grant Revocation (`servers/collar/`)
- Added `servers/collar/src/diary_codec.rs`: `#![no_std]` + `alloc` compact JSONL diary codec (`encode_jsonl`, `decode_jsonl`, `encode_jsonl_batch`, `decode_jsonl_batch`) with full JSON string escaping/unescaping and `format_human_line` for Tatami's Collar Diary viewer using SexOS terminology (`graft`, `prune`, `hotswap`, `Reboot`).
- Extended `servers/collar/src/service.rs`:
  - **`hot_reload_rules`**: atomic `/system/collar/rules` hot-reload with complete rollback on parse error, generation counter (`rules_generation`), reload timestamp (`last_reload_at`), and immediate pruning + audit logging of active grants contradicted by newly added `deny` rules (`ReloadReceipt`).
  - **`revoke_grant(grant_id, now)`** & **`revoke_requester_pd(requester_pd, now)`**: targeted revocation by unique `grant_id` or `requester_pd` with diary audit logging.
  - **`MemoryDiary::export_jsonl`** & **`export_human_lines`** for Tatami's Collar Diary viewer.
- Wired `OP_COLLAR_REVOKE` (by `run`, `grant_id`, or `requester_pd`) and `OP_COLLAR_RELOAD_RULES` in `servers/collar/src/main.rs`.

## Verification Results
- `cargo test --manifest-path servers/collar/Cargo.toml`: **12 passed, 0 failed**
- `bash scripts/sound_host_gate.sh`: **38 passed, 0 failed** (resample 7, jack 5, hdmi 6, usb_audio 10, mic 10)
- `rustc --edition=2021 --test servers/sexinput/src/gestures.rs`: **8 passed, 0 failed**
- `rustc --edition=2021 --test servers/sexbell/src/dsp.rs`: **7 passed, 0 failed**
- `python3 -m unittest scripts/tests/test_self_wait_source.py`: **16 passed, 0 failed**
- `cargo +nightly check -Z build-std=core,alloc,compiler_builtins -Z build-std-features=compiler-builtins-mem --target x86_64-sex.json`:
  - `servers/sexinput`: **PASS**
  - `servers/sexbell`: **PASS**
  - `servers/collar --features ring3`: **PASS**
