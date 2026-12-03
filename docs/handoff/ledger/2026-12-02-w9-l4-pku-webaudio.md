# Wave 9, Lane 4 — SASOS PKU Tab Sandbox & WebAudio Zero-Alloc Graph Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w9-l4-pku-webaudio` (base: `41b60055f`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Exclusive Scope**: `crates/sex-web/`, `crates/sex-webaudio/`, `docs/handoff/ledger/2026-12-02-w9-l4-pku-webaudio.md`

## Implemented Changes

### 1. SASOS Hardware PKU Tab Sandbox (`crates/sex-web/src/pku_tab_sandbox.rs`, re-exported from `crates/sex-web/src/lib.rs`)
- Implemented `#![no_std]` + `alloc` [`PkuTabSandbox`] mapping canonicalized site origins (`scheme://host:port` via [`SiteOrigin::parse`]) onto x86_64 hardware PKU protection keys `1..=14`:
  - **Key `0`** (`PKU_KEY_SHARED_RO`): Reserved read-only (`WD=1, AD=0`) for shared assets such as `SharedFontPool`.
  - **Keys `1..=14`** (`PKU_KEY_FIRST_ORIGIN..=PKU_KEY_LAST_ORIGIN`): Dynamically assigned to site origins; same-origin tabs share one PKU key, while cross-origin pages are isolated via PKRU `AD|WD` bits.
  - **Key `15`** (`PKU_KEY_CHROME`): Reserved for privileged browser chrome state.
- **Zero CR3 Page-Table Switches**: Tab and chrome context transitions (`switch_to_tab`, `switch_to_chrome`) compute and apply hardware PKRU masks (`pkru_for_origin_key`, `pkru_for_chrome`) with `cr3_switches == 0`.
- **LRU Key Reclamation**: When >14 distinct origins are active, `ensure_origin_key` reclaims the least-recently-used inactive origin key (protecting the currently active origin), detaches evicted tabs, and transparently re-assigns a key when an evicted tab is later activated.
- **Per-Origin Memory Quotas & `TabSuspender` Coordination**: Enforces per-origin and aggregate sandbox memory quotas (`update_tab_memory`, `set_origin_quota`) and coordinates directly with [`TabSuspender`] via `coordinate_with_suspender` to reconcile suspended tabs' reclaimed memory back into per-origin accounting.
- **Structured Telemetry**: Exposes [`SandboxStats`] tracking `active_origin_keys`, `total_tabs`, `pku_switches`, `cr3_switches` (invariant `0`), `key_allocations`, `lru_reclamations`, `cross_origin_blocks`, `readonly_blocks`, `chrome_blocks`, `quota_rejections`, and memory totals.
- Added 5 host unit tests covering origin canonicalization, strict cross-origin/RO/chrome isolation with zero CR3 switches, LRU reclamation across 15+ origins, quota enforcement + `TabSuspender` coordination, and active-tab removal cleanup.

### 2. WebAudio Zero-Alloc Render Quantum (`crates/sex-webaudio/src/quantum_graph.rs`, re-exported from `crates/sex-webaudio/src/lib.rs`)
- Added `#![no_std]` zero-allocation-on-render 128-sample [`RenderQuantum`] stereo DSP graph and fixed-capacity inline [`DspChain<MAX_NODES>`] (plus zero-alloc Q15 stereo bridge helpers `from_q15_stereo` / `to_q15_stereo`):
  - **`GainNode`**: Zipper-free per-sample linear parameter ramping (`ramp_to`, `ramp_to_ms`) across single or multiple 128-sample quanta with silent/unity/zero fast paths.
  - **`StereoPannerNode`**: Equal-power `cos`/`sin` panning (`PanInputMode::Mono` and WebAudio `PanInputMode::Stereo`) preserving constant power across `[-1.0, 1.0]`.
  - **`BiquadNode`**: Transposed Direct Form II RBJ biquad supporting `Lowpass`, `Highpass`, and `Bandpass` modes with inline stereo delay state and subnormal flushing.
  - **`DynamicsCompressorNode`**: Feed-forward soft-knee compressor with per-sample attack/release envelope follower and gain-reduction telemetry (`reduction_db`).
- Added 6 host unit tests verifying zipper-free gain ramp continuity, equal-power pan conservation, lowpass/highpass/bandpass frequency selectivity, compressor threshold/attenuation/release recovery, silent fast paths, full chained graph execution, and Q15 roundtrip fidelity.

## Verification

| Check | Result |
| --- | --- |
| `cargo test --locked -p sex-web` | **PASS** (76 unit tests incl. 5 new `pku_tab_sandbox` + 29 integration tests = 105 passed, 0 failed) |
| `cargo test --locked -p sex-webaudio` | **PASS** (6 new `quantum_graph` unit tests + 9 integration tests = 15 passed, 0 failed) |
