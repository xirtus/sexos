# Polyamour: 3D modules from the megawave branch

Ported from `backup/megawave/integrated` (fork point `236e25a3`) as a diff onto master. Only the
sexos tree changes; the public Polyamour mirror (`scripts/polyamour/mirror.sh`) picks it up the
usual way. New modules are exported from `lib.rs`; Polyamour's editors don't call them yet, except
the Edit Mode rasterizer change below.

## What came over (module: wave, commit)

- Edit Mode rasterizer: optional face culling (`CullMode`, default off so drawing is unchanged),
  per-pass counters, slice-fill clears: wave 1, `02db78f5`
- `history_checkpoint` scene undo checkpoints: wave 4, `1e9a8820`
- `bvh` SAH bounding-volume hierarchy: wave 7, `c3237f17`
- `modifiers` mesh modifier stack: wave 8, `b851657a`
- `pbr` Cook-Torrance shading, `armature` linear-blend skinning, `gltf_io` GLB import/export:
  wave 9, `2a6d744d`
- `sculpt/engine` brush engine (exported from `sculpt` as `SculptEngine` etc.; sex-3d's brush enum
  is imported there as `SexBrushKind` to avoid the name clash), `uv_unwrap`: wave 10, `2bc0c4e5`
- `pbd_physics` cloth and rigid bodies, `geo_nodes` geometry nodes: wave 11, `fae7f4cc`
- `path_tracer`, `denoise_atrous`: wave 14, `578af3e3`
- `fcurve_anim`, `rig_constraints`: wave 15, `fa3b5dc4`
- `motion_export` (SXMG), `render_pass_exr`: wave 17, `9aa1be2a`
- `mesh_lod` QEM decimation, `texture_bake`: wave 18, `331ec59e`
- `studio_pipeline`: wave 21, `78e7f4e9`
- `subdiv_catmull`, `boolean_csg`: wave 28, `d8f3c2c7`
- `sculpt_csg_ui` modifier stack controller: wave 35, `bae56df3`

## Left out

- Fuzz targets: `fuzz_gltf_pbr` needs `sex_gl::webgl2_ext` (web lane, not on master);
  `fuzz_color_subd_wavetable_pdf`, `fuzz_studio_office_tether_ui` also need office, Tether and
  Moan modules from other slices. Port them once those land.

## Reworded

- `studio_pipeline.rs`: "production subsystems" -> "3D subsystems", "3D production pipeline" ->
  "3D studio pipeline" (and the test name to match).

## Tests run

- `cargo test --locked --release -p polyamour` (as CI): 302 passed, 1 ignored (including the three review-fix tests: BVH parallel rays, LOD UV seams, last-bounce MIS).
- Target build as `sexos_build_spec.toml` does it (`x86_64-sex-std.json`, `build-std=std,panic_abort`,
  profile `lean-fast`): builds.
