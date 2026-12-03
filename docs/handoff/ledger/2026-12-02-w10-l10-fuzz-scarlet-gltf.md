# Wave 10, Lane 10 — Wave 10 Fuzzing (Splicy × Scarlet + Polyamour glTF/PBR) Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w10-l10-fuzz-scarlet-gltf`
- **Base**: `a63d5bce4` (Wave 9 integrated)
- **Scope**: `fuzz/`, `.github/workflows/assurance.yml`, `docs/handoff/ledger/2026-12-02-w10-l10-fuzz-scarlet-gltf.md`

## Deliverables

### 1. `fuzz_splicy_scarlet` (`fuzz/fuzz_targets/fuzz_splicy_scarlet.rs` + `fuzz/seeds/fuzz_splicy_scarlet/`)
- Fuzzes the Wave 9–10 Splicy × Scarlet editorial & DSP stack with zero panics and invariant checks:
  - `splicy::ai_router::parse_markdown_skill` (raw untrusted Markdown + wrapped YAML frontmatter envelopes, `AiModelRouter::resolve_with_skill_hint`, `ModelEndpoint::parse_spec`, and `SkillRegistry::register`/`get_by_trigger`).
  - `splicy::brand_style::BrandStyle::deserialize` + exact canonical `serialize` -> `deserialize` round-trip and `BrandStyle::apply_to_project`.
  - `splicy::editorial::X9EditDeltaPacket::decode` (untrusted `SXP9` wire bytes + synthesized encode/decode round-trip + bit-flip IEEE CRC32 `ChecksumMismatch` tamper verification).
  - `splicy::multicam::switch_multicam` (0..=9 camera tracks including duplicate IDs, NaN/Inf dB values, wide-shot crosstalk, and monologue reaction configs, verifying contiguous cut coverage on `Ok`).
  - `splicy::beat_voice::detect_beats` (arbitrary PCM with NaN/Inf edge cases, variable sample rates and hop/window configs, verifying finite non-negative BPM, `[0, 1]` confidence, and monotonic onsets/beat grid).
  - `splicy::hdr_log::normalize_hdr_log_rgb` + `normalize_rgba8_in_place` (all 6 `ColorProfile`s, both `ToneMapper`s, all 5 `CinematicLook`s + `None`, arbitrary/NaN/Inf RGB, `exposure_ev`, and `look_intensity`, asserting finite `[0.0, 1.0]` RGB outputs and alpha preservation).
- Seed corpus (3 files): `dialogue_pass_skill.md`, `brand_style_v1.txt`, `x9_delta_v1.bin`.

### 2. `fuzz_gltf_pbr` (`fuzz/fuzz_targets/fuzz_gltf_pbr.rs` + `fuzz/seeds/fuzz_gltf_pbr/`)
- Fuzzes Polyamour glTF 2.0 / PBR and `sex-gl` WebGL2 state tables with zero panics and invariant checks:
  - `polyamour::gltf_io::import_glb` (arbitrary corrupted `.glb` binary containers verifying bounded vertex/normal/index counts on `Ok`, plus synthesized valid `GltfDocument` `export_glb` -> `import_glb` round-trip verifying strict index/vertex bounds, followed by byte-mutation and truncation error-path fuzzing).
  - `polyamour::pbr::evaluate_pbr` (+ `D_GGX`, `G_Smith`, `F_Schlick`, `evaluate_ibl_ambient`, `aces_filmic`, `linear_to_srgb`) across extreme/negative/zero/>1 roughness & metallic values and raw bit-pattern `f32` inputs.
  - `sex_gl::webgl2_ext::VertexArrayTable` (`create_vertex_array`, `create_vertex_array_with_id`, `bind_vertex_array`, `delete_vertex_array`, `enable_vertex_attrib_array`, `disable_vertex_attrib_array`, `vertex_attrib_pointer`, `vertex_attrib_ipointer`, `set_divisor`, `InstancedDrawCall::plan_all_instances`) and `UboBindingTable` (`bind_buffer_base`, `bind_buffer_range` alignment/size validation, `unbind_buffer`, `set_block_binding`, `resolve_slice`, `Std140Layout`).
- Seed corpus (3 files): `triangle_valid.glb`, `corrupted_chunk.glb`, `pbr_webgl2_state.bin`.

### 3. Cargo & CI Wiring
- Registered `polyamour = { path = "../apps/polyamour" }`, `sex-gl = { path = "../crates/sex-gl" }`, `[[bin]] name = "fuzz_splicy_scarlet"`, and `[[bin]] name = "fuzz_gltf_pbr"` in `fuzz/Cargo.toml` and updated `fuzz/Cargo.lock`.
- Updated `.github/workflows/assurance.yml`: added `apps/polyamour/**` and `crates/sex-gl/**` path triggers, wired both targets into `cargo check --locked` (**27 CI fuzz bins**), and added both targets to the time-capped `cargo fuzz run` loop.

## Verification Results
- `cd fuzz && cargo check --locked` (all **27** CI fuzz bins): **PASS** (0 errors, 0 warnings in `sexos-fuzz`).
- `ruby -ryaml -e "YAML.load_file('.github/workflows/assurance.yml')"`: **PASS**.
- `python3 -m unittest scripts/tests/test_license_and_bridge_guardrails.py`: **PASS** (3/3 tests OK).
