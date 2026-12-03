# Wave 10, Lane 6 — Polyamour Sculpting Brushes & UV Unwrap

- **Branch**: `next-wave/w10-l6-polyamour-sculpt-uv`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Write Scope**: `apps/polyamour/src/{sculpt.rs,sculpt/engine.rs,uv_unwrap.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w10-l6-polyamour-sculpt-uv.md`

## Summary of Changes

1. **Spatial Sculpting Brush Engine (`apps/polyamour/src/sculpt/engine.rs`, re-exported via `apps/polyamour/src/sculpt.rs` and wired in `lib.rs`)**:
   - Implemented a pure-Rust, non-destructive/incremental sculpting engine on indexed triangle meshes (`SculptMesh`, `SculptEngine`, `BrushParams`, `DabResult`, `StrokePatch`):
     - `BrushKind::{Draw, Clay, Smooth, Inflate, Pinch, Grab}` with configurable `radius`, `strength`, and `invert`.
     - Radial falloff curves (`FalloffCurve::{Smoothstep, Cubic, Linear}`) evaluated over normalized distance `t = dist / radius`.
     - Simultaneous X/Y/Z mirror symmetry (`SymmetryFlags`) accumulating displacements from pre-dab positions so strokes crossing symmetry planes stay strictly symmetric.
     - Incremental affected-vertex normal recomputation (`SculptMesh::recompute_normals_incremental`) updating only the 1-ring triangle neighborhood of modified vertices while matching full normal recomputation.
     - Non-destructive base-mesh retention (`base_positions`, `displacement`, `reset_to_base`), stateful Grab drag sessions (`begin_grab`/`update_grab`/`end_grab`), and compact per-stroke undo/redo patches.
   - Preserved all existing `apps/polyamour/src/sculpt.rs` UI/operator functionality by aliasing internal `sex_3d::sculpt::BrushKind` to `SexBrushKind` and publicly re-exporting the spatial brush engine types from `polyamour::sculpt`.
   - Added 6 host unit tests verifying falloff curves, Draw + invert carving, Clay/Smooth/Inflate/Pinch/Grab brushes, 8-octant XYZ + X mirror symmetry, local incremental vs full normal parity, and non-destructive undo/redo/reset.

2. **Tri-Planar Box UV Unwrap & Island Shelf-Packer (`apps/polyamour/src/uv_unwrap.rs`, wired in `apps/polyamour/src/lib.rs`)**:
   - Implemented dominant-axis tri-planar box UV projection (`box_project_uvs`, `BoxAxis::{PosX, NegX, PosY, NegY, PosZ, NegZ}`) with orientation-preserving 2D projections (positive UV winding on all 6 axes) and BFS coplanar/edge-adjacent UV island grouping (`UvIsland`, `UvRect`).
   - Implemented Best-Fit Decreasing Height shelf packing (`pack_uv_islands`, `PackConfig`, `unwrap_box_and_pack`) with optional orientation-preserving 90° CCW landscape rotation and binary-searched optimal uniform scale into `[0.0, 1.0]^2`, guaranteeing zero overlap, configurable texel padding separation, and uniform texel density.
   - Added 4 host unit tests verifying 6-island positive-winding cube projection, zero-overlap + padding + packing efficiency (>63% on unit cube), mixed-aspect 12-island shelf packing (>70% efficiency with zero overlap), and coplanar grid merging into a single full-atlas island (>98% efficiency).

3. **Module Wiring (`apps/polyamour/src/lib.rs`)**:
   - Exported `pub mod uv_unwrap;` alongside existing `pub mod sculpt;`.

## Verification Results

- `cargo test --locked --release -p polyamour --lib`: **PASS** (221 passed, 0 failed, 1 ignored — 0 compiler warnings in `polyamour`, +10 new host unit tests: 6 in `sculpt::engine::tests` and 4 in `uv_unwrap::tests`).
