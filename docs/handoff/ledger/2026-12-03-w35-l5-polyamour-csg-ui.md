# Wave 35, Lane 5 — Polyamour Non-Destructive Subdivision & Boolean CSG Modifier Stack UI

- **Branch**: `next-wave/w35-l5-polyamour-csg-ui`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `apps/polyamour/src/sculpt_csg_ui.rs`, `apps/polyamour/src/lib.rs`, `docs/handoff/ledger/2026-12-03-w35-l5-polyamour-csg-ui.md`

## Summary of Changes

1. **Non-Destructive Subdivision & Boolean CSG Modifier Stack UI Controller (`apps/polyamour/src/sculpt_csg_ui.rs`)**:
   - `#![forbid(unsafe_code)]`, pure Rust, zero compiler warnings.
   - **Catmull-Clark Subdivision Integration (`subdiv_catmull::SubdivMesh`)**:
     - Live subdivision level slider clamped to `0..=4` (`MAX_SUBDIV_LEVEL = 4`) while preserving the original base control cage non-destructively.
     - Interactive edge-crease weight slider clamped to `0.0..=5.0` (`MIN_CREASE_WEIGHT..=MAX_CREASE_WEIGHT`) supporting both uniform cage creasing and per-edge base-cage crease editing (`SetBaseEdgeCrease`, `ClearBaseEdgeCreases`).
     - Control-cage wireframe overlay toggle (`ToggleCageOverlay`, `SetCageOverlay`, `cage_wireframe_edges()`) exposing unique undirected control-cage segments independently of the active subdivision level.
   - **BSP-Tree Boolean CSG Integration (`boolean_csg::CsgSolid`)**:
     - Non-destructive `MeshModifier::BooleanCsg` supporting `CsgOperation::{Union, Subtract, Intersect}` with live primitive switching (`CsgPrimitiveKind::{Box, Sphere, Cylinder}`) and 3D TRS operand transform editing (`OperandTransform` with scale, Blender-order XYZ Euler rotation, translation, and negative-scale winding correction).
     - Bidirectional conversion helpers `subdiv_mesh_to_csg_solid` (preserves planar quads/n-gons, fan-triangulates non-planar faces) and `csg_solid_to_subdiv_mesh` (spatial vertex welding for connected topology & downstream SubD).
   - **Modifier Stack Lifecycle & Undo/Redo (`ModifierStackUi`, `ViewportToolAction`, `ModifierEntry`)**:
     - Add, remove, reorder (`MoveModifier`, `MoveModifierUp`, `MoveModifierDown`), mute/unmute (`ToggleMuteModifier`, `SetModifierMuted`), and destructive bake (`ApplyModifier`, `ApplyAllModifiers`) all backed by bounded Undo/Redo snapshots (`DEFAULT_MAX_HISTORY = 64`).
   - **Real-Time Viewport Stats & Splicy `SXMG` Readiness (`ViewportMeshStats`)**:
     - Live computation of `vertex_count`, `edge_count`, `face_count`, `quad_count`, `triangle_count`, `ngon_count`, `boundary_edge_count`, `signed_volume`, `aabb`, `dimensions()`, and `euler_characteristic`, plus `hud_summary()`, `to_sxmg_metadata()`, `evaluated_sex3d()`, and `evaluated_csg_solid()`.
2. **Module Wiring (`apps/polyamour/src/lib.rs`)**:
   - Exposed `pub mod sculpt_csg_ui;` in `apps/polyamour/src/lib.rs`.

## Verification Results

- `cargo test -p polyamour --lib sculpt_csg_ui`: **PASS**
  - **10/10 passed**, 0 failed, 0 ignored, 0 warnings in `polyamour` (0.02s).
  - Covers SubD level clamping (`0..=4`) & non-destructive cage preservation, interactive crease slider (`0.0..=5.0`) & per-edge creases, control-cage wireframe overlay toggle, CSG `Union`/`Subtract`/`Intersect` volumes & AABBs, live operand transform & primitive switching (`Box` -> `Sphere` -> `Cylinder`), non-destructive mute/unmute, modifier reordering (`SubD -> CSG` vs `CSG -> SubD`), single & full stack `Apply`, Undo/Redo history with redo branch invalidation, and `ViewportMeshStats` / HUD / `SXMG` metadata accuracy.
- `cargo test -p polyamour --lib`: **PASS**
  - **299 passed**, 0 failed, 1 pre-existing ignored, 0 warnings in `polyamour` (45.38s).
