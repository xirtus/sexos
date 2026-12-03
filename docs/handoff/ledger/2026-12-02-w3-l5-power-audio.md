# Wave 3, Lane 5 — Laptop Power Profiles, EWMA Battery ETA & Audio Output Failover

- **Branch**: `next-wave/w3-l5-power-audio` (branched from Wave 2 integrated `88cc61856`)
- **Worktree**: `.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `servers/sexacpi/`, `servers/sexbell/`, `docs/handoff/ledger/2026-12-02-w3-l5-power-audio.md`

## Deliverables

### 1. Laptop Power Profiles & Smooth EWMA Battery ETA (`servers/sexacpi/src/power_profile.rs`)
- Implemented zero-heap, `#![no_std]`-compatible `PowerProfileEngine` and `EwmaRateEstimator`:
  - **Profiles & Policies**:
    - `Performance`: full turbo, 100% P-state cap, 10-minute dim timeout (`600s`), `epp = 0x00`.
    - `Balanced`: adaptive turbo, 100% P-state cap, 5-minute dim timeout (`300s`), `epp = 0x80`.
    - `Quiet`: capped P-state (`70%`), 2-minute dim timeout (`120s`), aggressive tickless idle, `epp = 0xC0`.
  - **Automatic Switching**: switches between AC (`Performance` default) and battery (`Balanced` default) preferences, and automatically drops to `Quiet` whenever battery charge reaches `<= 15%` on battery, restoring cleanly when AC is connected or charge recovers.
  - **EWMA Discharge/Charge Rate Estimator**: fixed-point Q8 (`alpha = 1/8`) smoother that blanks transient readings across AC plug/unplug transitions (`TRANSITION_SETTLE_SAMPLES = 2`), rejects single-sample outlier spikes while confirming sustained workload shifts (`OUTLIER_CONFIRM_STREAK = 3`), and computes rock-steady `minutes_remaining` and `time_to_full_min` clamped to 48 hours (`2880 min`).
- Wired into `servers/sexacpi/src/laptop.rs` and `servers/sexacpi/src/main.rs`:
  - Syncs `CTL_PROFILE` requests into `PowerProfileEngine`.
  - Feeds summed `_BST`/`_BIF`/`_BIX` battery telemetry into `PowerProfileEngine::update` on each poll, publishing EWMA-smoothed `battery_minutes` and syncing AWCC thermal profiles on automatic transitions.

### 2. SexBell Automatic Audio Output Failover (`servers/sexbell/src/routing.rs`)
- Implemented zero-heap, `#![no_std]`-compatible `AudioRouter`:
  - **Deterministic Failover Priority**: `BluetoothHeadphones > UsbDac > HeadphoneJack > HdmiAudio > InternalSpeakers`.
  - **Manual Override Pinning**: `pin_output(dev)` pins playback to a connected output and automatically clears the pin (`pin_cleared = true`) if the pinned device unplugs, seamlessly failing over to the next highest-priority output.
  - **Per-Device Volume & Mute Memory**: remembers independent `volume (0..=100)` and `muted` state per `AudioOutput` class and restores them automatically on route switches.
  - **Glitch-Free Route-Switch Fade**: sets `fade_pending` and arms a 64-frame (`~1.33 ms` at 48 kHz) linear fade-in ramp (`apply_fade_in`) on every route switch.
- Wired into `servers/sexbell/src/main.rs` and `servers/sexbell/src/sound.rs`:
  - Tracks HDA (`InternalSpeakers`, `HdmiAudio`, `HeadphoneJack` via `follow_jack`), USB DAC (`usb_check`), and Bluetooth A2DP sink (`bt.sink()`).
  - Applies glitch-free `apply_fade_in(mix)` in `Player::render` before `pack_limited_s16le`.
  - Persists per-device volume/mute changes across `SET_MASTER`, `MUTE_MASTER`, `STEP_MASTER`, and clears manual pins on `SET_OUTPUTS(AUTO)`.

## Verification

All host tests, gates, and `x86_64-sex.json` target checks passed:
- `rustc --edition=2021 --test servers/sexacpi/src/power_profile.rs`: **7/7 passed**
- `rustc --edition=2021 --test servers/sexbell/src/routing.rs`: **4/4 passed**
- `rustc --edition=2021 --test servers/sexbell/src/dsp.rs`: **7/7 passed**
- `bash scripts/sound_host_gate.sh`: **38/38 passed** (resample 7, jack 5, hdmi 6, usb_audio 10, mic 10)
- `python3 -m unittest scripts/tests/test_self_wait_source.py`: **16/16 passed**
- `cargo check --manifest-path servers/sexacpi/Cargo.toml --target x86_64-sex.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem`: **0 errors, 0 warnings in `sexacpi`**
- `cargo check --manifest-path servers/sexbell/Cargo.toml --target x86_64-sex.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem`: **0 errors, 0 warnings in `routing.rs`**
