# Wave 36 Lane 2 — Zero-Copy `SexDisplay` WebGPU / WebGL2 / VideoFrame Surface Swapchain Bridge

- **Date:** 2026-12-03
- **Lane:** W36-L2
- **Branch:** `next-wave/w36-l2-sexdisplay-webgpu-surface`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Scope:** `servers/sexdisplay/src/webgpu_surface_bridge.rs`, `servers/sexdisplay/src/lib.rs`, `docs/handoff/ledger/2026-12-03-w36-l2-sexdisplay-webgpu-surface.md`

## Summary

Implemented the **`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`**, pure-integer Zero-Copy `SexDisplay` WebGPU / WebGL2 / VideoFrame Surface Swapchain Bridge in `servers/sexdisplay/src/webgpu_surface_bridge.rs` and wired `pub mod webgpu_surface_bridge;` into `servers/sexdisplay/src/lib.rs`:

1. **Core Exported Types:** `SurfaceSwapchainRegistry`, `SwapchainSurface`, `SurfaceBufferSlot`, `SyncFence`, and `SurfaceFormat` (`Bgra8UnormSrgb` | `Rgba16Float` | `Nv12` | `P010Hdr10`), alongside `BufferBacking` (`Shm` | `DmaBuf`), `DamageRect`, `Hdr10Metadata`, `VrrTargetRate` (`Hz60` | `Hz120` | `Hz240`), `VrrPacingTelemetry`, `SlotState`, `SwapchainSurfaceConfig`, `PresentReceipt`, `RetiredSlot`, and `SwapchainError`.
2. **Triple-Buffered Zero-Copy Swapchain (`acquire_back_buffer`, `present_with_fence`, `retire_front_buffer`):** Manages 3 SHM/DMA-BUF slots (`Free` -> `Acquired` -> `FrontScanout`/`Presented` -> `Retired` -> re-acquired), FIFO front-buffer promotion on retire, and explicit rejection of presenting unacquired (`SlotNotAcquired`), already-presented (`SlotAlreadyPresented`), or already-retired (`SlotAlreadyRetired`) slots.
3. **Strict Fence Monotonicity & Buffer Safety:** Rejects fence sequence `0`, equal or regressed sequence numbers (`NonMonotonicFence`), and regressed timestamps (`NonMonotonicTimestamp`). Validates surface dimensions (`1..=16_384`), even dimensions for 4:2:0 semi-planar `Nv12`/`P010Hdr10`, 256-byte stride alignment (`STRIDE_ALIGNMENT_BYTES`), minimum row stride, full packed and 1.5x planar buffer capacity, and duplicate backing handles.
4. **Damage-Rect Clipping, VRR 60/120/240 Hz Pacing & HDR10 Pass-Through:** Clips damage rectangles to `[0..width) x [0..height)` (defaulting to full-surface damage when empty and collapsing to bounding union above `MAX_DAMAGE_RECTS`), tracks pure-integer EWMA frametime / deadline misses / `effective_mhz` across 60/120/240 Hz tiers, validates and passes through HDR10 static metadata (`max_cll`, `max_fall`, `bt2020_pq`) for `P010Hdr10` and `Rgba16Float`, and enforces per-client surface quota (`MAX_SURFACES_PER_CLIENT = 16`).

## Verification

- `rustc --edition=2021 --test -D warnings servers/sexdisplay/src/webgpu_surface_bridge.rs -o /tmp/w36_l2_test && /tmp/w36_l2_test`: **0 warnings, 10/10 passed** (triple-buffer acquire/present/retire cycle, fence monotonicity, double-present & unacquired/retired refusal, VRR 240 Hz vs 60 Hz pacing telemetry, HDR10 `P010Hdr10` metadata validation & pass-through, damage-rect clipping, per-client quota enforcement & release, buffer bounds & 256-byte stride alignment, `Rgba16Float` dynamic HDR override, and empty-retire/invalid-slot errors).
- `cargo check -p sexdisplay --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **0 warnings in `webgpu_surface_bridge.rs`, PASS** (`Finished dev profile in 12.80s`).

## Files Touched

- `servers/sexdisplay/src/webgpu_surface_bridge.rs` (created)
- `servers/sexdisplay/src/lib.rs` (wired `pub mod webgpu_surface_bridge;`)
- `docs/handoff/ledger/2026-12-03-w36-l2-sexdisplay-webgpu-surface.md` (created)
