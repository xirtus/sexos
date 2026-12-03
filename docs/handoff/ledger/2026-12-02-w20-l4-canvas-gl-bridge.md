# Wave 20 Lane 4 — Canvas3D Unified WebGL2/WebGPU/WebXR Context Bridge

- **Date**: 2026-12-02
- **Branch**: `next-wave/w20-l4-canvas-gl-bridge`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Scope**: `crates/sex-gl/`

## Summary

Added `#![no_std]` + `alloc` unified `<canvas>` 3D context bridge in `crates/sex-gl/src/canvas_gl_bridge.rs` and exported `pub mod canvas_gl_bridge;` (plus crate-root re-exports) in `crates/sex-gl/src/lib.rs`:

1. **Unified Context & DPR Double-Buffered RGBA8 Swapchain (`Canvas3dContext`, `CanvasContextKind`, `Rgba8Swapchain`, `DisplaySurfaceView`)**:
   - Bridges `<canvas>.getContext("webgl2" | "webgpu" | "webxr")` onto Kaleidoscope's pure-Rust 3D stack.
   - Double-buffered RGBA8 swapchain with DPR scaling (`resize(css_w, css_h, dpr)` clamped to `1..=MAX_SIZE`), dirty-present tracking (`present()` skips clean swaps), `preserve_drawing_buffer` support, and zero-copy front-buffer `&[u8]` export (`front_buffer_rgba8`, `display_surface_view`) for `sexdisplay`.
2. **Three.js Shading Pass (`render_threejs_pass`, `ThreeJsVertex`, `ThreeJsMesh`, `ThreeJsPassParams`, `ThreeJsPassReport`)**:
   - Optional shadow-map depth rasterization into `SceneLights::shadow_maps` (`ShadowMap2D`) followed by depth-tested, alpha-blended triangle rasterization evaluating `ThreeMaterial` + `SceneLights` + `RenderOutputConfig` (`shade_surface`) directly into the backbuffer.
3. **WebGPU Compute & Render-Bundle Dispatch (`dispatch_webgpu_bundles`, `WebGpuDispatchReport`)**:
   - Finalizes optional `ComputePass` (capturing dispatches and RAW/WAR/WAW memory barriers) and replays immutable `RenderBundle`s via `execute_render_bundles` with attachment-descriptor validation and draw/triangle telemetry.
4. **WebXR Stereo Pair Rendering (`render_webxr_stereo_pair`, `WebXrStereoReport`)**:
   - Syncs framebuffer dimensions onto `XrSession`, advances `next_frame`, and renders left/right eye asymmetric frustums and viewports with `FoveationGrid` (`Full` / `Half` / `Quarter`) block-replicated shading across all `ProjectionZMode`s (including `ReverseZ`).
5. **Context-Loss Recovery & Telemetry (`ContextLossState`, `ContextLossReason`, `CanvasLifecycleEvent`, `Canvas3dStats`)**:
   - State machine transitioning `Active -> Lost -> Restoring -> Active`, gating all render/dispatch/present calls while lost, resetting swapchain storage on restore, and emitting `"webglcontextlost"` / `"webglcontextrestored"` events alongside per-frame and cumulative draw/triangle/swap/dispatch counters.

## Verification

- `cargo test --locked -p sex-gl`: **67 passed, 0 failed** (0 new warnings)
  - `src/lib.rs` unit tests: **50 passed, 0 failed** (including 8 new `canvas_gl_bridge` tests)
  - `tests/render.rs`: **15 passed, 0 failed**
  - `tests/shaders.rs`: **2 passed, 0 failed**
