# Wave 15, Lane 5 — Polyamour F-Curve Animation & Rigging Constraints

- **Branch**: `next-wave/w15-l5-polyamour-anim-rig`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `apps/polyamour/src/{fcurve_anim.rs,rig_constraints.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w15-l5-polyamour-anim-rig.md`

## Summary of Changes

1. **NLA F-Curve Keyframe Animation Engine (`apps/polyamour/src/fcurve_anim.rs`)**:
   - Implemented `FCurve`, `Keyframe`, `InterpMode::{Constant, Linear, Bezier}`, and `Extrapolation::{Hold, Linear, Cycle, PingPong}`.
   - Implemented `eval_cubic_bezier_time_to_value` with Blender-style monotonic handle clamping (`enforce_monotonic_handles`) and a safeguarded Newton-Raphson + bisection solver (`< 1e-6` tolerance).
   - Implemented automatic smooth Catmull-Rom handle computation (`FCurve::compute_catmull_rom_handles`).
   - Implemented `ActionClip`, `NlaStrip`, `NlaTrack`, and `NlaStack` with layered `NlaBlendMode::{Replace, Add, Multiply}` blending, smoothstep ease-in / ease-out envelopes, strip scale/offset mapping, and mute/influence controls.
   - Added 5 unit tests covering Bezier Newton-Raphson parametric accuracy, Catmull-Rom knot & tangent smoothness, `Hold`/`Linear`/`Cycle`/`PingPong` extrapolation, `Constant`/`Linear` interpolation, and multi-track NLA `Replace`/`Add`/`Multiply` blending with easing.

2. **3D Rigging Constraint Stack & Analytic 2-Bone IK (`apps/polyamour/src/rig_constraints.rs`)**:
   - Reused `crate::armature::{BonePose, Quat, QUAT_IDENTITY, quat_normalize, quat_mul, quat_from_axis_angle, quat_slerp}`.
   - Implemented `solve_two_bone_ik` (`TwoBoneIkInput`, `TwoBoneIkSolution`) using analytic law-of-cosines solving with pole-vector bend-plane alignment, configurable `max_stretch` clamping, graceful full-extension clamping for unreachable targets, and exact FK-consistent world bone orientations.
   - Implemented `ConstraintStack` and `RigConstraint` variants:
     - `LookAt` (up-vector stabilized aim with damping) and `TrackTo` (shortest-arc damped aim with zero twist).
     - `CopyTransform` (per-channel position, SLERP rotation, and scale influence blending in `Replace` and `Add` modes).
     - `LimitLocation` and `LimitRotation` (Euler XYZ per-axis min/max clamping with influence blending).
   - Added 4 unit tests verifying 2-bone IK end-effector convergence (`< 1e-4`), FK reconstruction & pole-vector plane alignment, unreachable-target graceful extension + stretch clamp, `LookAt`/`TrackTo` damped aim, and stacked `CopyTransform` + `LimitLocation` + `LimitRotation` evaluation.

3. **Module Wiring (`apps/polyamour/src/lib.rs`)**:
   - Exported `pub mod fcurve_anim;` and `pub mod rig_constraints;`.

## Verification Results

- `cargo test --locked -p polyamour --lib`: **PASS** (253 passed, 0 failed, 1 ignored; 0 warnings in `polyamour`; +9 new unit tests across `fcurve_anim` and `rig_constraints`).
