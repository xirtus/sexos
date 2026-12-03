# Wave 7, Lane 3 — Wayland-Style Retained SceneGraph & Exact Opaque Occlusion Culling

- **Branch**: `next-wave/w7-l3-scene-graph`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Scope**: `servers/sexdisplay/` and `docs/handoff/ledger/2026-12-02-w7-l3-scene-graph.md`

## Deliverables

1. **Retained SceneGraph & Exact Opaque Occlusion Culling (`servers/sexdisplay/src/scene_graph.rs`)**
   - `#![no_std]` + `alloc` Wayland/CoreAnimation-inspired retained compositor scene graph (`SceneGraph`, fixed capacity `MAX_SCENE_NODES = 64`).
   - **Data Model**:
     - `Rect`: signed-origin axis-aligned rectangle with overflow-safe `i64` edge math (`right`, `bottom`, `area`, `intersect`, `intersects`, `contains`), exact 4-way subtraction (`subtract` -> `SubtractResult` of 0..=4 strictly non-overlapping Top/Bottom/Left/Right strips), and lossless collinear merging (`try_exact_merge`).
     - `SceneNode`: `id`, `surface_id`, `bounds: Rect`, `clip: Option<Rect>`, `z_order: i32`, `opacity: u8` (`255` = opaque), `has_glass_blur: bool`, `visible: bool`, `dirty: bool`.
     - Full retained-mode CRUD and dirty tracking: `add_node`, `upsert_node`, `remove_node`, `get`, `get_mut`, `set_bounds`, `set_clip`, `set_z_order`, `set_opacity`, `set_visible`, `mark_dirty`, `clear_dirty`, `any_dirty`, `clear`.
   - **Front-to-Back Exact Opaque Occlusion Culling (`compile_visible_list(viewport)`)**:
     - Clips active visible nodes (`visible && opacity > 0`) against optional `clip` and `viewport`, sorting front-to-back by descending `(z_order, id)`.
     - Subtracts all higher-Z opaque occluders (`opacity == 255 && !has_glass_blur`) via exact 4-way rectangle subtraction with lossless collinear coalescing, completely dropping 100% occluded background windows and wallpaper regions.
     - Preserves backdrop pixels behind translucent windows (`opacity < 255`) and frosted-glass panels (`has_glass_blur == true`), while still culling glass panels behind higher-Z opaque windows.
     - Emits minimal back-to-front `Vec<CompositeOp { node_id, surface_id, visible_rect, opacity, needs_blur }>` alongside exact `OcclusionStats { total_area, culled_area, cull_pct, nodes_fully_occluded }`.

2. **Integration**
   - Mounted `pub mod scene_graph;` in `servers/sexdisplay/src/lib.rs`.
   - Mounted `#[allow(dead_code)] mod scene_graph;` in `servers/sexdisplay/src/main.rs` without altering any display pipeline gate contracts.

## Verification Results

| Check | Result |
| --- | --- |
| `rustc --edition=2021 --test servers/sexdisplay/src/scene_graph.rs` | PASS (10/10) |
| `rustc --edition=2021 --test tests/glass_panels.rs` (with `silkbar_model` rlib) | PASS (25/25) |
| `bash scripts/display_frame_output_host_gate.sh` | PASS (layout: 7, store: 10, va: 6, paint_batch: 14, pipeline: 13; 14/14 runtime mutants, 4/4 trait controls, 7/7 source controls) |
| `cargo check --manifest-path servers/sexdisplay/Cargo.toml --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec --release` | PASS (0 errors, 0 warnings in `scene_graph.rs`) |
