# Wave 17, Lane 9 — Cufflinks Bluetooth 5.3 LE Audio LC3 & Multipoint Handoff

- **Branch**: `next-wave/w17-l9-cufflinks-bt-le-audio` (branched from `182585a79`)
- **Worktree**: `.worktrees/next-wave/l9-kvm-scoreboard`
- **Write Scope**: `servers/cufflinks/src/`, `docs/handoff/ledger/2026-12-02-w17-l9-cufflinks-bt-le-audio.md`

## Deliverables

### 1. Bluetooth 5.3 LE Audio CIS & BIS (Auracast) State Machine (`servers/cufflinks/src/le_audio_lc3.rs`)
- Implemented `#![no_std]`, zero-heap `LeAudioManager`, `IsoStreamConfig`, and standard BAP LC3 presets (`Lc3Preset::{Q8_1, Q16_2, Q24_2, Q32_2, Q48_2, Q48_4, Q48_6}`):
  - **Codec & QoS Negotiation**: supports 7.5 ms (`7_500 us`) and 10 ms (`10_000 us`) LC3 frame durations (`FrameDuration::{Ms7_5, Ms10}`), octets-per-codec-frame scaling, SDU interval, max SDU size, bitrate computation, and presentation delay validation (`10_000..=60_000 us`, default `40_000 us`).
  - **Unicast CIS (ASCS) State Machine**: manages up to 4 concurrent CIS streams (`MAX_CIS_STREAMS = 4`) through `Idle -> CodecConfigured -> QosConfigured -> Enabling -> Streaming -> Disabling -> Releasing`, with SDU sequence tracking and per-peer disconnect teardown (`drop_peer_cis`).
  - **Broadcast BIS (Auracast) State Machine**: manages up to 2 concurrent Auracast sync contexts (`MAX_BIS_STREAMS = 2`) through `Idle -> Scanning -> PaSynced -> BigInfoReceived -> Syncing -> Streaming / SyncLost`, enforcing 128-bit Broadcast Code presence for encrypted BIGs (`BroadcastCodeRequired`) and clean re-sync on sync loss.

### 2. 2-Host Bluetooth Multipoint Arbiter & GATT BAS Hysteresis (`servers/cufflinks/src/hid_multipoint.rs`)
- Implemented `#![no_std]`, zero-heap `MultipointArbiter` for 2 concurrent hosts (`HostSlot::{Primary, Secondary}`):
  - **Audio Focus Arbitration**: prioritizes `VoiceCallActive > VoiceCallIncoming > MediaPlaying > Idle`. Incoming/active calls cleanly pause/suspend secondary media (`MediaPausedByHandoff`) with a 20 ms glitch-prevention guard window (`HANDOFF_GUARD_MS`), and automatically resume the preempted media host on call end or host disconnect.
  - **HID Focus Arbitration**: `switch_hid_focus` emits `release_keys_on` for the previously focused host so modifiers/keys never stick across host switches, with automatic disconnect failover.
  - **GATT Battery Service (BAS, `0x180F` / `0x2A19`) Telemetry**: tracks `LeftEarbud`, `RightEarbud`, `ChargingCase`, `Keyboard`, and `Mouse` charge percentages (`0..=100%`) with low-battery alert hysteresis (raises at `<= 15%` when not charging, holds through `16..=19%`, clears at `>= 20%`) plus critical-battery detection (`<= 5%`).

### 3. Cufflinks Integration (`servers/cufflinks/src/main.rs`)
- Declared `mod hid_multipoint;` and `mod le_audio_lc3;` in `servers/cufflinks/src/main.rs`.
- Wired `LeAudioManager` and `MultipointArbiter` into `run_host` to track host connect/disconnect, CIS teardown on peer disconnect, and A2DP media vs. HFP voice activity transitions.

## Verification

- `rustc --edition=2021 --test servers/cufflinks/src/le_audio_lc3.rs`: **5/5 passed** (0 warnings)
- `rustc --edition=2021 --test servers/cufflinks/src/hid_multipoint.rs`: **4/4 passed** (0 warnings)
- `rustc --edition=2021 --test servers/cufflinks/src/reconnect.rs`: **6/6 passed** (0 warnings, regression check)
- `cargo check --manifest-path servers/cufflinks/Cargo.toml --target x86_64-sex.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem`: **0 errors, 0 warnings**
