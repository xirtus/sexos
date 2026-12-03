# Wave 18, Lane 5 — Polyamour QEM Mesh LOD Decimator & Texture Map Baker

- **Branch**: `next-wave/w18-l5-polyamour-lod-bake`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `apps/polyamour/src/{mesh_lod.rs,texture_bake.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w18-l5-polyamour-lod-bake.md`

## Summary of Changes

1. **Garland–Heckbert QEM Mesh Decimator & LOD Chain (`apps/polyamour/src/mesh_lod.rs`)**:
   - Implemented symmetric 4×4 `f64` error quadrics (`Quadric`) accumulated from incident face planes per vertex, solving the 3×3 optimal contraction target with ill-conditioned fallback to `{v0, v1, midpoint}`.
   - Added weighted perpendicular boundary and UV-seam constraint planes (`DecimateConfig::boundary_weight`, `preserve_uv_seams`) to preserve silhouettes, open borders, and seams.
   - Added manifold link-condition verification (rejecting non-manifold edges and boundary pinches) and a flipped-normal / degenerate-triangle guard (`min_normal_dot`) before every collapse.
   - Implemented `decimate_qem` (with lazy versioned min-heap, UV interpolation, and vertex/index compaction) and automatic `LOD0..LOD3` chain generation (`LodChain`, `LodLevel`) targeting 100%, 50%, 25%, and 10% triangle budgets with monotonically decreasing screen-space switch thresholds (`0.50`, `0.25`, `0.10`, `0.0`) plus `sex_3d::mesh::Mesh` conversion helpers.
   - Added 4 unit tests covering QEM target triangle count & valid indices on a closed UV sphere, boundary silhouette preservation on an open grid, `LOD0..LOD3` monotonicity & screen-space selection, and quadric/`sex_3d::Mesh` round-trip.

2. **Tangent-Space Normal, AO & Mean Curvature Baker (`apps/polyamour/src/texture_bake.rs`)**:
   - Implemented `TextureBaker`, `BakeConfig`, `BakeMesh`, and `BakedMaps`, reusing Polyamour's SAH `Bvh` for O(log N) high-poly cage ray projection and AO raycasting.
   - Rasterizes low-poly UV triangles with per-texel orthonormal TBN frames, projects inward cage rays from `p_low + n_low * cage_extrusion` onto high-poly geometry, and packs tangent-space normals into RGBA8 `[0..255]` (`pack_tangent_normal`: flat `(0, 0, 1) -> (128, 128, 255, 255)`).
   - Evaluates deterministic Cranley–Patterson-rotated Hammersley cosine-weighted hemisphere Ambient Occlusion in `[0.0, 1.0]` and cotangent Laplace–Beltrami discrete Mean Curvature (`0` flat, `> 0` convex, `< 0` concave).
   - Implemented iterative 8-connected UV gutter edge dilation (`dilate_uv_gutters`, `dilate_uv_gutters_f32`) so mipmap filtering never bleeds black seams across UV island borders.
   - Added 4 unit tests covering flat tangent-space normal `(128, 128, 255, 255)` encoding, AO `[0, 1]` range & occluder darkening, convex dome positive curvature & tilted normals, and UV gutter dilation.

3. **Module Wiring (`apps/polyamour/src/lib.rs`)**:
   - Exported `pub mod mesh_lod;` and `pub mod texture_bake;`.

## Verification Results

- `cargo test --locked -p polyamour --lib`: **PASS** (272 passed, 0 failed, 1 ignored — 0 compiler warnings in `polyamour`, +8 new tests across `mesh_lod` and `texture_bake`).
