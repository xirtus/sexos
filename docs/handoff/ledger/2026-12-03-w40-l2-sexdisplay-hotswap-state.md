# Wave 40 Lane 2 Handoff Ledger — `SexDisplay` Zero-Drop Live Hotswap State Capsule (`SXSX`)

- **Lane:** W40-L2 (`sexdisplay-hotswap-state`)
- **Branch:** `next-wave/w40-l2-sexdisplay-hotswap-state`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Date:** 2026-12-03

## Summary of Changes

1. **Created `servers/sexdisplay/src/hotswap_state.rs`**
   - Pure integer / fixed-point math only (`+soft-float` safe), `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external dependencies.
   - Implements the **`SXSX`-tagged Zero-Drop Live Hotswap State Capsule** for `< 4 ms` live `SexDisplay` compositor replacement with zero black-screen flicker and zero dropped WebGPU / WebGL2 / VideoFrame surfaces:
     - **`DisplayHotswapCapsule`**: generation counter, swap timestamp, live swap budget (`DEFAULT_MAX_SWAP_BUDGET_US = 4_000`), preserved outputs, preserved client surfaces, cursor plane state, and cached WCAG-AA accent theme.
     - **`PreservedDisplayOutput`**: resolution (`1..=16_384`), virtual desktop origin, VRR target (`VrrTargetHz`: 60 / 120 / 240 Hz), HDR10 static metadata (`Hdr10Mode`, `max_cll`/`max_fall` `<= 10_000` nits), hardware scanout `primary_fb_phys_addr` (4 KiB aligned), `primary_fb_stride_bytes` (256-byte aligned), `primary_fb_size_bytes`, and `scanout_vblank_seq` so the scanout engine keeps scanning the last good frame continuously during the swap.
     - **`PreservedSurface`**: `surface_id`, `client_pd`, `output_id`, geometry, `z_order`, pixel format (`PreservedSurfaceFormat`: `Bgra8UnormSrgb`, `Rgba16Float`, `Nv12`, `P010Hdr10`), 256-byte aligned stride, 4:2:0 parity validation, triple-buffer SHM/DMA-BUF handles (`[u64; 3]`, non-zero and pairwise distinct), `front_buffer_index` (`0..3`), HDR10 format compatibility, and strictly monotonic `monotonic_fence` (`advance_fence`).
     - **`CursorPlaneState`**: hardware cursor position, hotspot, dimensions (`<= 256`), visibility, and 4 KiB-aligned framebuffer physical address.
     - **`PreservedAccentCache`**: wallpaper hash, dark-mode flag, surface/ink/accent/glass ARGB tokens, and WCAG-AA contrast validation (`450..=2100`, i.e. `>= 4.50:1`).
     - **`export_display_state` / `hydrate_display_state` / `hydrate_display_state_after`**: deterministic little-endian `SXSX` binary encoder/decoder with automatic generation bump, anti-rollback check, pre-allocation count bounds (`MAX_OUTPUTS = 16`, `MAX_SURFACES = 256`), exact length enforcement, pure-integer IEEE 802.3 CRC-32 + FIPS 180-4 SHA-256 integrity trailer verification, and full post-decode invariant validation.
   - Includes **9 unit tests** covering multi-monitor + 4-surface WebGPU/HDR10 round-trip, continuous scanout framebuffer address/stride preservation, monotonic fence & anti-rollback preservation, WCAG-AA accent preservation & `< 4.50:1` rejection, tampered CRC-32/SHA-256 refusal, truncated/trailing-garbage rejection, oversized surface/output count rejection before allocation, strict alignment/bounds validation, and IEEE CRC-32 / FIPS 180-4 SHA-256 known test vectors.

2. **Wired module into `servers/sexdisplay/src/lib.rs`**
   - Added `pub mod hotswap_state;` (no edits to `main.rs`, `live_compositor.rs`, or `servers/sexgpu-nv/`).

## Verification Results

- `rustc --edition=2021 --test -D warnings servers/sexdisplay/src/hotswap_state.rs -o /tmp/w40_l2_test && /tmp/w40_l2_test`:
  - **0 warnings**, **9 passed, 0 failed, 0 ignored**.
- `cargo check -p sexdisplay --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`:
  - **Exit 0**, **0 warnings** in `servers/sexdisplay/src/hotswap_state.rs`.
