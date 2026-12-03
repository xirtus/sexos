# Lane 3 Handoff Ledger — SexDisplay SIMD Compositor & Split

- **Date**: 2026-12-02
- **Branch**: `next-wave/l3-sexdisplay-simd` (from `origin/master` @ `236e25a3a`)
- **Scope**: `servers/sexdisplay/` and `docs/handoff/ledger/2026-12-02-l3-sexdisplay-simd.md`

## Summary of Changes

### 1. SIMD Pixel Kernel Module (`servers/sexdisplay/src/simd_blit.rs`)
- Added runtime-dispatched SIMD pixel kernels (`SimdLevel`: `Avx2`, `Sse2`, `Neon`, `Scalar`) with CPUID leaf 1/7 + `XGETBV` (`XCR0[2:1]`) detection cached in an `AtomicU8`.
- Key discovery on `x86_64-sex.json`: because the target spec enables `+soft-float` (`-mmx,-sse,-sse2,+soft-float`), LLVM scalarizes `core::arch::x86_64::_mm_*` intrinsics into GPR ops even under `#[target_feature(enable = "sse2")]`. Implementing the x86_64 SSE2/AVX2 inner loops with `core::arch::asm!` (matching `apps/avxtest/src/main.rs`) guarantees real hardware 128-bit SSE2 (`movdqu`, `punpcklbw`, `pmullw`, `packuswb`) and 256-bit AVX2 (`vmovdqu`, `vpunpcklbw`, `vpmullw`, `vpackuswb`, `vzeroupper`) instructions in the release ELF binary — verified via `llvm-objdump`.
- Implemented bit-exact (0 LSB error via `((x + 128) + ((x + 128) >> 8)) >> 8 == (x + 127) / 255`) kernels for:
  - Solid span / rect fill (`fill_span`, `fill_rect`): 16px/iter SSE2, 32px/iter AVX2, 16px/iter NEON
  - Opaque surface blit (`blit_span`, `blit_span_xrgb`, `blit_rect`): 16px/iter SSE2, 32px/iter AVX2, 16px/iter NEON
  - Premultiplied ARGB8888 `src_over` (`src_over_premul_span`): 4px/iter SSE2, 8px/iter AVX2, 8px/iter NEON
  - Straight-alpha ARGB8888 over opaque XRGB (`blend_straight_over_xrgb_span`, bit-exact with `bitmap_transaction::blend`, preserving destination X-byte on `alpha == 0`)
  - Uniform-alpha XRGB tint mix (`mix_uniform_span`, bit-exact with `glass::mix`)
  - Fast changed-span diff scanning (`find_changed_span`)

### 2. Frosted Glass Box Blur & Hot Loop Acceleration
- **`servers/sexdisplay/src/glass.rs`**:
  - Split `box_line` into 3 phases (left edge, clamp-free interior, right edge) and replaced per-pixel integer divisions with exact 24-bit fixed-point reciprocal multiply (`1 <= r <= 127`) and 16-bit SSE2 `pmulhuw` (`d <= 15`, covering scale-1 `RADIUS = 6`).
  - Added SSE2 (`box_line_sse2` with real hardware `punpcklbw`/`paddw`/`psubw`/`pmulhuw`/`packuswb` interior loop) and AArch64 NEON (`box_line_neon`) paths with bit-exact `box_line_scalar` fallback.
  - Preserved standalone compilability for `tests/glass_panels.rs`.
- **`servers/sexdisplay/src/frost.rs`**:
  - Replaced scalar `write_volatile` loops in `glass_or` and `rim` with `simd_blit::fill_rect`.
- **`servers/sexdisplay/src/bitmap_transaction.rs` & `servers/sexdisplay/src/bitmap_stores.rs`**:
  - Added `Published::row_slice_1x` and `PublishedStores::row_span_1x` (zero external dependencies so standalone `tests/bitmap_stores.rs` remains intact) enabling contiguous 1x-scaled bitmap row SIMD blending via `compositor::blend_bitmap_row`.

### 3. Damage Rect Coalescing (`servers/sexdisplay/src/damage.rs`)
- Added `Rect` geometry helpers (`area`, `contains`, `union`, `can_exact_merge`, `overlaps_or_touches`).
- Tightened `Bands::add` to iteratively coalesce duplicates, subsumed rects, exact collinear adjacent merges, and zero-waste overlaps before allocating a new band slot — preventing redundant repaints and premature `BANDS_MAX` overflow while preserving the exact `display_surface_groups` gate contract.

### 4. `main.rs` Modularization (`servers/sexdisplay/src/compositor.rs`)
- Extracted `compositor.rs` (485 lines) from `servers/sexdisplay/src/main.rs`, reducing `main.rs` by **941 lines / 43.3 KB** (6,904 → 5,963 lines; 383.5 KB → 340.3 KB):
  - Blending & glass helpers (`alpha_blend_xrgb_over_xrgb`, `glass_over_bg`, `glow_edge_alpha`, `src_over_premul_rect`, `blend_bitmap_row`)
  - Overlay & HUD passes (`draw_frame_meter_hud`, `draw_window_switcher`, `switcher_frost`, `draw_tray_menu`, `tray_fill`, `tray_text`, `tray_menu_rect`, `draw_screenshot_ui`, `draw_launcher_panel`, `draw_atlas_cards_pass`, `draw_atlas_frame_previews_pass`)
  - Upgraded overlay rectangle fills and full-screen screenshot dimming to `simd_blit::fill_rect` and `simd_blit::mix_uniform_span`.
- Exposed `damage`, `glass`, and `simd_blit` in `servers/sexdisplay/src/lib.rs`.

## Verification & Benchmark Results

### Host Unit Tests & Microbenchmarks (aarch64-apple-darwin, `rustc -O`)
- `simd_blit.rs`: **7/7 passed** (bit-exact 0 LSB error across all kernels and tail lengths)
  - `src_over_premul` (1920×1080 × 20): scalar `26.34ms` → SIMD `10.28ms` (**2.56×**)
  - `straight_xrgb` (1920×1080 × 20): scalar `20.26ms` → SIMD `11.44ms` (**1.77×**)
  - `mix_uniform` (1920×1080 × 20): scalar `11.05ms` → SIMD `6.92ms` (**1.60×**)
- `glass.rs`: **2/2 passed** (bit-exact 0 LSB error across radii `0..=32`)
  - `box_line` (len=1920, r=12 × 5000): scalar `18.56ms` → SIMD `9.92ms` (**1.87×**)
- `tests/glass_panels.rs`: **25/25 passed**
- `scripts/display_frame_output_host_gate.sh`: **PASS** (50 cases, 11 compiled runtime mutants, 3 paint_batch mutants, 4 trait controls, 7 source controls)
- `damage.rs` coalescing + `hover_bands_cover_window_edges_and_stand_for_their_bounds_only` contract test: **PASS**

### Target Build & Codegen Verification (`x86_64-sex.json`)
- `cargo check --manifest-path servers/sexdisplay/Cargo.toml --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec --release`: **PASS**
- `cargo build --manifest-path servers/sexdisplay/Cargo.toml --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec --release`: **PASS** (`target/x86_64-sex/release/sexdisplay`, 9.0 MB ELF)
- `llvm-objdump -d --x86-asm-syntax=intel target/x86_64-sex/release/sexdisplay`: confirmed real hardware SSE2 (`movdqu`, `punpcklbw`, `pmulhuw`, `packuswb`) and AVX2 (`vmovdqu`, `vpunpcklbw`, `vpmullw`, `vpackuswb`, `vzeroupper`) instructions emitted.
