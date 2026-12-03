# Wave 15 Lane 3 — WebXR Stereo Frustum, 6-DoF Pose & Foveation Core

- **Date**: 2026-12-02
- **Branch**: `next-wave/w15-l3-webxr-stereo-gl`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Scope**: `crates/sex-gl/`

## Summary

Added `#![no_std]` + `alloc` WebXR Device API stereo frustum, 6-DoF rigid-transform, fixed-foveated rendering, and 25-joint hand/controller tracking primitives in `crates/sex-gl/src/webxr_stereo.rs` and exported them from `crates/sex-gl/src/lib.rs`:

1. **WebXR Session & Reference Spaces (`XrSession`, `XrSessionMode`, `XrReferenceSpace`)**:
   - Supports `Inline`, `ImmersiveVr`, and `ImmersiveAr` sessions with visibility state, frame progression (`XrFrame`), `Viewer` / `Local` / `LocalFloor` / `BoundedFloor` reference-space transforms (including `floor_height` lift, optional reference-space origin offset, and 2D ray-cast `is_inside_bounds`), and stereo side-by-side vs. mono `XrViewerPose` / `XrView` / `XrViewport` synthesis.
2. **6-DoF Rigid Transforms (`XrRigidTransform`)**:
   - Unit quaternion `[x, y, z, w]` + 3D translation `[x, y, z]` with safe normalization, `compose`, exact `inverse`, shortest-arc `slerp`, point/vector transforms, and 4×4 column-major world & view matrices (`to_matrix`, `to_view_matrix`).
3. **Asymmetric Stereo Eye Frustums (`XrFov`, `ProjectionZMode`)**:
   - Tangent-based asymmetric half-angle frustums (`tan_left`, `tan_right`, `tan_up`, `tan_down`), horizontal mirroring (`mirrored_horizontal`), IPD stereo eye separation (`DEFAULT_IPD_METERS = 0.063`), and 4×4 column-major projection matrices for `StandardOpenGl` (`[-1, 1]`), `StandardZeroToOne` (`[0, 1]`), finite `ReverseZ` (`[1, 0]`), and `ReverseZInfinite` (`[1, 0)`).
4. **Fixed-Foveated Rendering (`FoveationGrid`, `FoveationTier`, `FoveationConfig`)**:
   - Generates per-tile density maps (`Full` 1×1, `Half` 2×2, `Quarter` 4×4) with configurable `foveation_level`, radial thresholds, dynamic gaze `recenter`, tile/pixel queries, tier counts, and `estimated_shading_cost_ratio`.
5. **25-Joint Hand Pose & Controller Input (`XrHandPose`, `XrHandJoint`, `XrInputSource`, `XrInputTracker`)**:
   - Full 25-joint WebXR Hand Input Level 1 skeleton with anatomical parent tree, `tracked_count` / `is_complete`, thumb-index `pinch_distance` / `is_pinching`, and space transformation (`transformed`), plus controller gamepad state and edge-triggered `SelectStart`/`Select`/`SelectEnd` and `SqueezeStart`/`Squeeze`/`SqueezeEnd` events.

## Verification

- `cargo test --locked -p sex-gl`: **59 passed, 0 failed, 0 new warnings**
  - `src/lib.rs` unit tests: **42 passed, 0 failed** (7 new `webxr_stereo::tests::*`)
  - `tests/render.rs`: **15 passed, 0 failed**
  - `tests/shaders.rs`: **2 passed, 0 failed**
