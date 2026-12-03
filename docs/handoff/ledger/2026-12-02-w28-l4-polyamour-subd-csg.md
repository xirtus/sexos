# Wave 28, Lane 4 — Polyamour Catmull-Clark Subdivision Surfaces & 3D BSP Boolean CSG

- **Date**: 2026-12-02
- **Branch**: `next-wave/w28-l4-polyamour-subd-csg`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Scope**: `apps/polyamour/src/{subdiv_catmull.rs,boolean_csg.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w28-l4-polyamour-subd-csg.md`

## Summary of Changes

1. **Catmull-Clark Subdivision Surfaces (`apps/polyamour/src/subdiv_catmull.rs`)**:
   - Implemented `SubdivMesh` supporting arbitrary polygon meshes (tris, quads, n-gons) with canonical per-edge crease sharpness (`f32 >= 0.0`).
   - Exact Catmull-Clark / DeRose–Kass–Truong subdivision rules:
     - Face points: centroid of face vertices.
     - Edge points: smooth `(v0 + v1 + f0 + f1) / 4`, sharp crease (`s >= 1.0`) and boundary `(v0 + v1) / 2`, and fractional crease lerp (`0 < s < 1`).
     - Vertex points: smooth `(F + 2R + (n - 3)P) / n` (interior & dart), crease/boundary `(v_prev + 6P + v_next) / 8` (2 incident sharp/boundary edges, with fractional blending), and corner fixed at `P` (`>= 3` sharp/boundary edges).
     - Linear crease sharpness decay `max(0.0, s - 1.0)` propagated onto child edges each level.
   - Added multi-level `subdivide(levels)`, `triangulate()`, smooth (`compute_smooth_normals`) and flat Newell (`compute_flat_normals`) normal recomputation, `euler_characteristic()`, `edge_count()`, `boundary_edge_count()`, `signed_volume()`, `aabb()`, primitive builders (`cube`, `open_grid`), and `sex_3d::mesh::Mesh` conversion helpers.

2. **3D BSP-Tree Boolean CSG Engine (`apps/polyamour/src/boolean_csg.rs`)**:
   - Implemented `CsgPlane`, `PlaneClassification::{Coplanar, Front, Back, Spanning}`, `CsgPolygon`, `BspNode`, and `CsgSolid` with configurable epsilon (`DEFAULT_EPSILON = 1e-5`, `with_epsilon`) and `f64` plane-distance / intersection arithmetic.
   - Implemented closed-solid boolean operations: `union`, `subtract`, and `intersect`.
   - Added outward-CCW primitive constructors (`box_solid`, `sphere_solid`, `cylinder_solid`), triangle-mesh export (`to_triangles`, `to_sex3d`), and `signed_volume()` / `aabb()` verification helpers.

3. **Module Wiring (`apps/polyamour/src/lib.rs`)**:
   - Exported `pub mod boolean_csg;` and `pub mod subdiv_catmull;`.

## Verification

- `cargo test -p polyamour --lib subdiv_catmull`: **PASS** — **6 passed**, 0 failed, 0 warnings in `polyamour`.
- `cargo test -p polyamour --lib boolean_csg`: **PASS** — **5 passed**, 0 failed, 0 warnings in `polyamour`.
- `cargo test -p polyamour --lib`: **PASS** — **289 passed**, 0 failed, 1 ignored (pre-existing), 0 warnings in `polyamour`.
