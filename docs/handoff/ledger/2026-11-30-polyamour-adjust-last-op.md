# 2026-11-30 Polyamour: Adjust Last Operation (`screen.redo_last` / F9)

Blender-parity gap closed: Polyamour previously stubbed `F9` / `View > Adjust Last Operation` (`screen.redo_last`) with `"screen.redo_last is not available yet"` and had no bottom-left operator redo panel (`docs/handoff/POLYAMOUR_PYTHON_2026_11_14.md`).

## Changes

- `apps/polyamour/src/redo.rs`:
  - `LastOp` and `Snapshot` capture the pre-operator `Scene`, `Mode`, `SelectMode`, `EditSelection`, and `edit_hidden` before undo is recorded.
  - `RedoOp` covers:
    - Object creation: all 10 mesh primitives (`Plane`, `Cube`, `Circle`, `UV Sphere`, `Ico Sphere`, `Cylinder`, `Cone`, `Torus`, `Grid`, `Monkey`) with geometry parameters + Location + Rotation; Lights (`Point`, `Sun`, `Spot`, `Area`); Camera; Empty.
    - Edit Mode modeling: `Subdivide` (cuts), `Un-Subdivide` (iterations), `Bevel` (width, segments), `Inset Faces` (thickness, depth, individual), `Loop Cut` (cuts), `Smooth Vertices` (factor, repeat), `Merge by Distance` (distance), `Limited Dissolve` (max angle), `Poke Faces` (offset), `Spin` (steps, angle, axis offset).
    - Transforms: `Move` (delta), `Rotate` (angle, axis), `Resize` (scale).
  - `reapply(&mut Doc)` restores the pre-operator snapshot and re-executes the operator with updated parameters without pushing extra undo steps, so a single `Ctrl+Z` reverts the entire operation cleanly. Any unrelated undoable operator, `ed.undo`, or `ed.redo` clears `last_op`.
- `apps/polyamour/src/editors/view3d/redo_panel.rs`:
  - Floating bottom-left Noir card beside the toolbar: compact collapsed pill (`> <Title>`) after a redoable operator runs; clicking the header or pressing `F9` (`screen.redo_last`, also in `Edit > Adjust Last Operation` and `View > Adjust Last Operation`) expands its live parameter controls; `x` dismisses it and `F9` re-opens it.
  - Registered in `view3d::Layout::over` and `signature()` so clicks/scrolls never leak into the 3D viewport and toggles repaint immediately.
- `apps/polyamour/Cargo.toml` + `src/lib.rs`:
  - Gated `sex-pdx` dependency to `target_arch = "x86_64"` (on non-x86_64 hosts such as Apple Silicon macOS, `crate::brand` includes the pure-Rust `crates/sex-pdx/src/brand.rs` directly), restoring arm64 host test and macOS builds without altering `Cargo.lock` or x86_64/SexOS builds.

## Verification

- Host tests: `cargo test --locked --release -p polyamour` (includes 7 new tests in `redo::tests` and `editors::view3d::tests`).
- SexOS target check: `cargo check --locked -Z build-std=std,panic_abort -Z build-std-features=compiler-builtins-mem -p polyamour --target x86_64-sex-std.json --release`.
