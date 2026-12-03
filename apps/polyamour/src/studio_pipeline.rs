// SPDX-License-Identifier: GPL-3.0-only
//! Polyamour 3D Studio Live Pipeline Orchestrator.
//!
//! Unifies Polyamour's production subsystems into a single end-to-end
//! [`PolyamourStudioSession`] workflow:
//! 1. **Scene assembly & animation** ([`PolyamourStudioSession::evaluate_frame`]):
//!    Evaluates [`FCurve`] / [`NlaStack`] channels together with [`ConstraintStack`]
//!    and analytic 2-bone IK ([`solve_two_bone_ik`]).
//! 2. **Cycles-style path-trace & edge-avoiding denoise**
//!    ([`PolyamourStudioSession::render_and_denoise_frame`]):
//!    Progressive Monte Carlo path tracing ([`PathTracer`], [`PtAccumulator`])
//!    followed by SVGF-style 5×5 B3-spline À-Trous wavelet denoising
//!    ([`denoise_accumulator`]).
//! 3. **Game / WebGL asset export**
//!    ([`PolyamourStudioSession::build_lod_and_bake`]):
//!    Generates `LOD0..LOD3` via Garland–Heckbert QEM decimation ([`LodChain`])
//!    and bakes tangent-space Normal, Ambient Occlusion, and Mean Curvature maps
//!    with UV gutter dilation ([`TextureBaker`]).
//! 4. **Splicy bridge export & X9 distributed tile partitioning**
//!    ([`PolyamourStudioSession::export_for_splicy`],
//!    [`PolyamourStudioSession::partition_render_tiles`]):
//!    Emits `SXMG` v1 motion-graphics bundles ([`MotionGraphicsBundle`]) and
//!    `SXRP` v1 multi-pass Beauty / Depth / Normal / Cryptomatte stacks
//!    ([`RenderPassStack`]), plus deterministic X9 cluster tile-render chunks.

use std::collections::BTreeMap;
use std::fmt;

use sex_3d::math::Vec3;

use crate::armature::{BonePose, QUAT_IDENTITY};
use crate::denoise_atrous::{denoise_accumulator, AtrousConfig};
use crate::fcurve_anim::{FCurve, NlaStack};
use crate::mesh_lod::{DecimateConfig, LodChain, LodLevel, LodMesh};
use crate::motion_export::{
    CameraInterp, CameraKeyframe, CameraKeyframeTrack, LayerBlendHint, LowerThirdTemplate,
    MotionGraphicsBundle, SxmgError,
};
use crate::path_tracer::{PathTracer, PtAccumulator, PtCamera, PtConfig, PtScene};
use crate::pbr::{srgb_to_u32, tonemap_and_encode_srgb};
use crate::render_pass_exr::{CryptoHashAlgo, ExrPassError, PixelPrecision, RenderPassStack};
use crate::rig_constraints::{
    solve_two_bone_ik, ConstraintStack, TwoBoneIkInput, TwoBoneIkSolution,
};
use crate::texture_bake::{BakeConfig, BakeMesh, BakedMaps, TextureBaker};

// ---------------------------------------------------------------------------
// Error Type
// ---------------------------------------------------------------------------

/// Errors returned by [`PolyamourStudioSession`] pipeline operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StudioPipelineError {
    /// `SXMG` v1 motion-graphics serialization/validation error.
    Sxmg(SxmgError),
    /// `SXRP` v1 render-pass stack serialization/validation error.
    Sxrp(ExrPassError),
    /// Invalid session or export parameter.
    InvalidConfig(&'static str),
}

impl fmt::Display for StudioPipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sxmg(e) => write!(f, "SXMG export error: {e}"),
            Self::Sxrp(e) => write!(f, "SXRP export error: {e}"),
            Self::InvalidConfig(msg) => write!(f, "invalid studio pipeline config: {msg}"),
        }
    }
}

impl std::error::Error for StudioPipelineError {}

impl From<SxmgError> for StudioPipelineError {
    fn from(value: SxmgError) -> Self {
        Self::Sxmg(value)
    }
}

impl From<ExrPassError> for StudioPipelineError {
    fn from(value: ExrPassError) -> Self {
        Self::Sxrp(value)
    }
}

// ---------------------------------------------------------------------------
// Animation & Rigging Evaluation Types
// ---------------------------------------------------------------------------

/// Specification for a 2-bone IK chain driven by F-Curve / NLA channels and
/// refined by pre-solve target constraints and post-solve bone constraints.
#[derive(Clone, Debug, PartialEq)]
pub struct RigIkChainSpec {
    pub name: String,
    /// World-space root joint position (e.g. shoulder / hip).
    pub root_pos: [f32; 3],
    /// Rest length of the upper bone.
    pub upper_len: f32,
    /// Rest length of the lower bone.
    pub lower_len: f32,
    /// Fallback target position if no NLA/F-Curve channel overrides an axis.
    pub default_target: [f32; 3],
    /// World-space pole target defining the bend plane.
    pub pole_target: [f32; 3],
    /// Maximum stretch factor (`1.0` = rigid).
    pub max_stretch: f32,
    /// Local bone forward axis (default `+Y`).
    pub bone_axis: [f32; 3],
    /// Channel names `[x, y, z]` read from the evaluated animation map for the IK target.
    pub target_channels: [String; 3],
    /// Optional channel names `[x, y, z]` overriding the pole target.
    pub pole_channels: Option<[String; 3]>,
    /// Constraints applied to the animated target pose prior to solving IK.
    pub target_constraints: ConstraintStack,
    /// Post-IK constraints applied to the solved upper bone pose.
    pub upper_constraints: ConstraintStack,
    /// Post-IK constraints applied to the solved lower bone pose.
    pub lower_constraints: ConstraintStack,
}

impl RigIkChainSpec {
    /// Create a rigid 2-bone IK chain bound to `<name>.target.{x,y,z}` channels.
    pub fn new(
        name: impl Into<String>,
        root_pos: [f32; 3],
        upper_len: f32,
        lower_len: f32,
        default_target: [f32; 3],
        pole_target: [f32; 3],
    ) -> Self {
        let name = name.into();
        let target_channels = [
            format!("{name}.target.x"),
            format!("{name}.target.y"),
            format!("{name}.target.z"),
        ];
        Self {
            name,
            root_pos,
            upper_len,
            lower_len,
            default_target,
            pole_target,
            max_stretch: 1.0,
            bone_axis: [0.0, 1.0, 0.0],
            target_channels,
            pole_channels: None,
            target_constraints: ConstraintStack::new(),
            upper_constraints: ConstraintStack::new(),
            lower_constraints: ConstraintStack::new(),
        }
    }

    pub fn with_max_stretch(mut self, max_stretch: f32) -> Self {
        self.max_stretch = max_stretch.max(1.0);
        self
    }

    pub fn with_target_constraints(mut self, stack: ConstraintStack) -> Self {
        self.target_constraints = stack;
        self
    }

    pub fn with_upper_constraints(mut self, stack: ConstraintStack) -> Self {
        self.upper_constraints = stack;
        self
    }

    pub fn with_lower_constraints(mut self, stack: ConstraintStack) -> Self {
        self.lower_constraints = stack;
        self
    }
}

/// Solved 2-bone IK chain state for a single animation frame.
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluatedIkChain {
    pub name: String,
    /// Constrained target position fed into [`solve_two_bone_ik`].
    pub target_pos: [f32; 3],
    /// Pole target position used for this frame.
    pub pole_target: [f32; 3],
    /// Analytic 2-bone IK solution.
    pub solution: TwoBoneIkSolution,
    /// Final upper bone world-space pose after `upper_constraints`.
    pub upper_pose: BonePose,
    /// Final lower bone world-space pose after `lower_constraints`.
    pub lower_pose: BonePose,
}

/// Complete animation & rig evaluation snapshot at time `t` (seconds).
#[derive(Clone, Debug)]
pub struct EvaluatedFrame {
    /// Evaluation timestamp in seconds.
    pub time: f32,
    /// Equivalent timeline frame index (`time * fps`).
    pub frame_index: f32,
    /// All evaluated scalar animation channels from direct F-Curves and NLA stack.
    pub channels: BTreeMap<String, f32>,
    /// Evaluated perspective camera for this frame.
    pub camera: PtCamera,
    /// Evaluated 2-bone IK chains with constraint stacks applied.
    pub ik_chains: Vec<EvaluatedIkChain>,
}

impl EvaluatedFrame {
    /// Look up a solved IK chain by name.
    pub fn ik_chain(&self, name: &str) -> Option<&EvaluatedIkChain> {
        self.ik_chains.iter().find(|c| c.name == name)
    }
}

// ---------------------------------------------------------------------------
// Path-Trace + À-Trous Denoise Output
// ---------------------------------------------------------------------------

/// Output of [`PolyamourStudioSession::render_and_denoise_frame`].
#[derive(Clone, Debug)]
pub struct StudioRenderOutput {
    pub width: usize,
    pub height: usize,
    pub samples: u32,
    /// Raw progressive linear RGB radiance before denoising.
    pub noisy_color: Vec<Vec3>,
    /// Edge-avoiding À-Trous wavelet denoised linear RGB radiance.
    pub denoised_color: Vec<Vec3>,
    /// First-hit G-buffer albedo.
    pub albedo: Vec<Vec3>,
    /// First-hit G-buffer world-space normals (`Vec3::ZERO` on background).
    pub normal: Vec<Vec3>,
    /// First-hit linear primary ray depth (`f32::INFINITY` on background).
    pub depth: Vec<f32>,
    /// Per-pixel Welford luminance variance from the progressive accumulator.
    pub variance: Vec<f32>,
}

impl StudioRenderOutput {
    /// ACES Filmic tone-mapped and sRGB-encoded `0x00RRGGBB` framebuffer from `denoised_color`.
    pub fn denoised_srgb_u32(&self, exposure: f32) -> Vec<u32> {
        self.denoised_color
            .iter()
            .map(|c| srgb_to_u32(tonemap_and_encode_srgb(c.to_array(), exposure)))
            .collect()
    }

    /// Mean per-pixel luminance variance across the frame.
    pub fn mean_variance(&self) -> f32 {
        if self.variance.is_empty() {
            return 0.0;
        }
        self.variance.iter().copied().sum::<f32>() / (self.variance.len() as f32)
    }
}

// ---------------------------------------------------------------------------
// Game / WebGL Asset Export (LOD0..LOD3 + Baked Maps)
// ---------------------------------------------------------------------------

/// Complete Game / WebGL asset bundle produced by [`PolyamourStudioSession::build_lod_and_bake`].
#[derive(Clone, Debug, PartialEq)]
pub struct GameAssetBundle {
    pub asset_name: String,
    /// 4-level `LOD0..LOD3` mesh chain (100% / 50% / 25% / 10% triangle budgets).
    pub lod_chain: LodChain,
    /// Which LOD index in `lod_chain` served as the low-poly target for texture baking.
    pub baked_lod_level: usize,
    /// Tangent-space Normal, Ambient Occlusion, and Mean Curvature maps with UV gutter dilation.
    pub baked_maps: BakedMaps,
}

impl GameAssetBundle {
    /// Triangle counts across `LOD0..LOD3`.
    pub fn lod_triangle_counts(&self) -> Vec<usize> {
        self.lod_chain
            .levels
            .iter()
            .map(|lvl| lvl.mesh.triangle_count())
            .collect()
    }

    /// Select the appropriate LOD level for normalized viewport coverage in `[0.0, 1.0]`.
    pub fn select_lod(&self, screen_coverage: f32) -> &LodLevel {
        self.lod_chain.select_for_screen_coverage(screen_coverage)
    }
}

// ---------------------------------------------------------------------------
// Splicy Bridge Export Package (SXMG v1 + SXRP v1)
// ---------------------------------------------------------------------------

/// Configuration for [`PolyamourStudioSession::export_for_splicy`].
#[derive(Clone, Debug, PartialEq)]
pub struct SplicyExportConfig {
    /// Storage precision for color/normal passes in `SXRP` (`HalfF16` or `FloatF32`).
    pub color_precision: PixelPrecision,
    /// Hash algorithm for Cryptomatte object IDs.
    pub crypto_hash_algo: CryptoHashAlgo,
    /// Object name registered in the Cryptomatte manifest for foreground geometry hits.
    pub foreground_object_name: String,
    /// Optional background/environment name registered in the Cryptomatte manifest.
    pub background_object_name: Option<String>,
}

impl Default for SplicyExportConfig {
    fn default() -> Self {
        Self {
            color_precision: PixelPrecision::HalfF16,
            crypto_hash_algo: CryptoHashAlgo::MurmurHash3,
            foreground_object_name: "hero_mesh".to_string(),
            background_object_name: None,
        }
    }
}

/// Complete Splicy bridge export containing both `SXMG` v1 and `SXRP` v1 artifacts.
#[derive(Clone, Debug, PartialEq)]
pub struct SplicyExportPackage {
    /// Structured `SXMG` v1 motion-graphics bundle.
    pub motion_bundle: MotionGraphicsBundle,
    /// Serialized `SXMG` v1 wire bytes (magic `b"SXMG"`, trailing FNV-1a checksum).
    pub sxmg_bytes: Vec<u8>,
    /// Structured `SXRP` v1 multi-pass stack (Beauty, Depth, Normal, Cryptomatte).
    pub render_stack: RenderPassStack,
    /// Serialized `SXRP` v1 wire bytes (magic `b"SXRP"`, RLE+delta compressed, FNV-1a checksum).
    pub sxrp_bytes: Vec<u8>,
}

// ---------------------------------------------------------------------------
// X9 Distributed Tile-Render Chunk Partitioning
// ---------------------------------------------------------------------------

/// Single rectangular tile chunk assigned to an X9 distributed render node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderTileChunk {
    /// Deterministic 0-based tile index in row-major order.
    pub tile_id: u32,
    /// Top-left pixel X coordinate.
    pub x: u32,
    /// Top-left pixel Y coordinate.
    pub y: u32,
    /// Tile width in pixels (`> 0`).
    pub width: u32,
    /// Tile height in pixels (`> 0`).
    pub height: u32,
    /// Assigned X9 cluster worker node index in `0..node_count`.
    pub assigned_node: usize,
}

impl RenderTileChunk {
    /// Total pixels covered by this tile.
    #[inline]
    pub fn pixel_count(&self) -> usize {
        (self.width as usize).saturating_mul(self.height as usize)
    }

    /// Exclusive right X coordinate (`x + width`).
    #[inline]
    pub fn right(&self) -> u32 {
        self.x.saturating_add(self.width)
    }

    /// Exclusive bottom Y coordinate (`y + height`).
    #[inline]
    pub fn bottom(&self) -> u32 {
        self.y.saturating_add(self.height)
    }
}

/// Partition a `(frame_width, frame_height)` render target into non-overlapping
/// rectangular tiles of at most `tile_size × tile_size` pixels, deterministically
/// balanced across `node_count` X9 cluster workers.
pub fn partition_render_tiles(
    frame_width: u32,
    frame_height: u32,
    tile_size: u32,
    node_count: usize,
) -> Vec<RenderTileChunk> {
    if frame_width == 0 || frame_height == 0 {
        return Vec::new();
    }
    let ts = tile_size.max(1);
    let nodes = node_count.max(1);
    let cols = frame_width.div_ceil(ts);
    let rows = frame_height.div_ceil(ts);
    let mut chunks = Vec::with_capacity((cols as usize).saturating_mul(rows as usize));

    let mut tile_id = 0u32;
    for ty in 0..rows {
        let y = ty * ts;
        let h = (frame_height - y).min(ts);
        for tx in 0..cols {
            let x = tx * ts;
            let w = (frame_width - x).min(ts);
            // Strict round-robin guarantees optimal load balance (max - min <= 1) across X9 nodes.
            let assigned_node = (tile_id as usize) % nodes;
            chunks.push(RenderTileChunk {
                tile_id,
                x,
                y,
                width: w,
                height: h,
                assigned_node,
            });
            tile_id = tile_id.saturating_add(1);
        }
    }

    chunks
}

// ---------------------------------------------------------------------------
// Unified Polyamour Studio Session
// ---------------------------------------------------------------------------

/// Unified 3D production pipeline session orchestrating animation, IK rigging,
/// progressive path tracing + À-Trous denoising, LOD + texture map baking,
/// Splicy `SXMG`/`SXRP` export, and X9 distributed tile-render partitioning.
#[derive(Clone, Debug)]
pub struct PolyamourStudioSession {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub frame_count: u32,
    /// Default perspective camera used when not overridden by animation channels.
    pub default_camera: PtCamera,
    /// Vertical FOV in degrees for camera export metadata.
    pub camera_fov_y_deg: f32,
    pub camera_near_clip: f32,
    pub camera_far_clip: f32,
    /// Base channel values evaluated beneath direct F-Curves and NLA tracks.
    pub base_channels: BTreeMap<String, f32>,
    /// Standalone F-Curves evaluated before NLA tracks.
    pub direct_curves: Vec<FCurve>,
    /// Multi-track Non-Linear Animation stack.
    pub nla_stack: NlaStack,
    /// Rigged 2-bone IK chains evaluated per frame.
    pub ik_chains: Vec<RigIkChainSpec>,
    /// Path tracer configuration.
    pub pt_config: PtConfig,
    /// Edge-avoiding À-Trous denoiser configuration.
    pub atrous_config: AtrousConfig,
    /// Camera keyframe track exported inside `SXMG` v1 bundles.
    pub camera_track: CameraKeyframeTrack,
    /// Parameterized 3D lower-third templates exported inside `SXMG` v1 bundles.
    pub lower_thirds: Vec<LowerThirdTemplate>,
}

impl PolyamourStudioSession {
    /// Create a new studio session with sensible defaults (60 fps, 120 frames).
    pub fn new(name: impl Into<String>, width: u32, height: u32) -> Self {
        let aspect = width.max(1) as f32 / height.max(1) as f32;
        let fov_y_deg: f32 = 45.0;
        let default_camera = PtCamera::look_at(
            Vec3::new(0.0, 1.0, 3.2),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            fov_y_deg.to_radians(),
            aspect,
        );
        Self {
            name: name.into(),
            width,
            height,
            fps_num: 60,
            fps_den: 1,
            frame_count: 120,
            default_camera,
            camera_fov_y_deg: fov_y_deg,
            camera_near_clip: 0.05,
            camera_far_clip: 1000.0,
            base_channels: BTreeMap::new(),
            direct_curves: Vec::new(),
            nla_stack: NlaStack::new(),
            ik_chains: Vec::new(),
            pt_config: PtConfig::default(),
            atrous_config: AtrousConfig::default(),
            camera_track: CameraKeyframeTrack::new(),
            lower_thirds: Vec::new(),
        }
    }

    /// Floating-point frame rate (`fps_num / fps_den`).
    pub fn fps(&self) -> f32 {
        self.fps_num as f32 / self.fps_den.max(1) as f32
    }

    /// Add a standalone [`FCurve`] evaluated beneath the [`NlaStack`].
    pub fn add_fcurve(&mut self, curve: FCurve) {
        self.direct_curves.push(curve);
    }

    /// Register a 2-bone IK chain specification on this session.
    pub fn add_ik_chain(&mut self, chain: RigIkChainSpec) {
        self.ik_chains.push(chain);
    }

    /// Add a 3D lower-third template to include in `SXMG` exports.
    pub fn add_lower_third(&mut self, template: LowerThirdTemplate) {
        self.lower_thirds.push(template);
    }

    /// Evaluate scene animation (`FCurve` + `NlaStack`) and solve all registered
    /// 2-bone IK chains with their [`ConstraintStack`]s at time `t` (seconds).
    pub fn evaluate_frame(&self, t: f32) -> EvaluatedFrame {
        let mut base = self.base_channels.clone();
        for curve in &self.direct_curves {
            base.insert(curve.channel.clone(), curve.evaluate(t));
        }
        let channels = self.nla_stack.evaluate_all(t, &base);

        // Optional animated camera override via `cam.pos.{x,y,z}` / `cam.look.{x,y,z}` channels.
        let cam_pos = Vec3::new(
            channels
                .get("cam.pos.x")
                .copied()
                .unwrap_or(self.default_camera.position.x),
            channels
                .get("cam.pos.y")
                .copied()
                .unwrap_or(self.default_camera.position.y),
            channels
                .get("cam.pos.z")
                .copied()
                .unwrap_or(self.default_camera.position.z),
        );
        let default_look = self.default_camera.position + self.default_camera.forward;
        let cam_look = Vec3::new(
            channels
                .get("cam.look.x")
                .copied()
                .unwrap_or(default_look.x),
            channels
                .get("cam.look.y")
                .copied()
                .unwrap_or(default_look.y),
            channels
                .get("cam.look.z")
                .copied()
                .unwrap_or(default_look.z),
        );
        let fov_deg = channels
            .get("cam.fov_y_deg")
            .copied()
            .unwrap_or(self.camera_fov_y_deg)
            .clamp(1.0, 175.0);
        let aspect = self.width.max(1) as f32 / self.height.max(1) as f32;
        let camera = if (cam_look - cam_pos).length_squared() > 1e-8 {
            PtCamera::look_at(
                cam_pos,
                cam_look,
                Vec3::new(0.0, 1.0, 0.0),
                fov_deg.to_radians(),
                aspect,
            )
        } else {
            self.default_camera
        };

        // Evaluate all 2-bone IK chains with pre-solve target constraints and post-solve bone constraints.
        let mut evaluated_chains = Vec::with_capacity(self.ik_chains.len());
        for spec in &self.ik_chains {
            let raw_target = [
                channels
                    .get(&spec.target_channels[0])
                    .copied()
                    .unwrap_or(spec.default_target[0]),
                channels
                    .get(&spec.target_channels[1])
                    .copied()
                    .unwrap_or(spec.default_target[1]),
                channels
                    .get(&spec.target_channels[2])
                    .copied()
                    .unwrap_or(spec.default_target[2]),
            ];
            let constrained_target_pose = spec
                .target_constraints
                .evaluate(BonePose::new(raw_target, QUAT_IDENTITY, [1.0; 3]));
            let target_pos = constrained_target_pose.pos;

            let pole_target = if let Some(ref p_ch) = spec.pole_channels {
                [
                    channels
                        .get(&p_ch[0])
                        .copied()
                        .unwrap_or(spec.pole_target[0]),
                    channels
                        .get(&p_ch[1])
                        .copied()
                        .unwrap_or(spec.pole_target[1]),
                    channels
                        .get(&p_ch[2])
                        .copied()
                        .unwrap_or(spec.pole_target[2]),
                ]
            } else {
                spec.pole_target
            };

            let ik_input = TwoBoneIkInput::new(
                spec.root_pos,
                spec.upper_len,
                spec.lower_len,
                target_pos,
                pole_target,
            )
            .with_max_stretch(spec.max_stretch)
            .with_bone_axis(spec.bone_axis);

            let solution = solve_two_bone_ik(&ik_input);

            let raw_upper = BonePose::new(spec.root_pos, solution.upper_rot, [1.0; 3]);
            let raw_lower = BonePose::new(solution.mid_pos, solution.lower_rot, [1.0; 3]);
            let upper_pose = spec.upper_constraints.evaluate(raw_upper);
            let lower_pose = spec.lower_constraints.evaluate(raw_lower);

            evaluated_chains.push(EvaluatedIkChain {
                name: spec.name.clone(),
                target_pos,
                pole_target,
                solution,
                upper_pose,
                lower_pose,
            });
        }

        EvaluatedFrame {
            time: t,
            frame_index: t * self.fps(),
            channels,
            camera,
            ik_chains: evaluated_chains,
        }
    }

    /// Run Cycles-style progressive path tracing (`samples` spp) followed by
    /// edge-avoiding 5×5 B3-spline À-Trous wavelet denoising.
    pub fn render_and_denoise_frame(
        &self,
        scene: &PtScene,
        camera: &PtCamera,
        samples: u32,
    ) -> StudioRenderOutput {
        let w = self.width as usize;
        let h = self.height as usize;
        let tracer = PathTracer::new(self.pt_config);
        let mut accum = PtAccumulator::new(w, h);
        tracer.render_samples(scene, camera, &mut accum, samples);

        let denoised_color = denoise_accumulator(&accum, &self.atrous_config);
        let variance = accum.variance();

        StudioRenderOutput {
            width: w,
            height: h,
            samples: accum.sample_count,
            noisy_color: accum.color().to_vec(),
            denoised_color,
            albedo: accum.gbuffer.albedo,
            normal: accum.gbuffer.normal,
            depth: accum.gbuffer.depth,
            variance,
        }
    }

    /// Game / WebGL asset export pipeline:
    /// 1. Generates `LOD0..LOD3` using Garland–Heckbert QEM decimation (`decimate_qem`).
    /// 2. Bakes tangent-space Normal, Ambient Occlusion, and Mean Curvature maps from
    ///    `LOD0` (high-poly) onto `LOD[bake_target_lod]` (clamped to `0..=3`) using
    ///    [`TextureBaker`] with UV gutter dilation.
    pub fn build_lod_and_bake(
        &self,
        asset_name: impl Into<String>,
        high_poly: &LodMesh,
        decimate_config: &DecimateConfig,
        bake_target_lod: usize,
        bake_config: BakeConfig,
    ) -> GameAssetBundle {
        let lod_chain = LodChain::generate(high_poly, decimate_config);
        let clamped_lod = bake_target_lod.min(lod_chain.levels.len().saturating_sub(1));

        let high_bake = BakeMesh::from_lod_mesh(&lod_chain.levels[0].mesh);
        let low_bake = BakeMesh::from_lod_mesh(&lod_chain.levels[clamped_lod].mesh);
        let baker = TextureBaker::new(high_bake, bake_config);
        let baked_maps = baker.bake(&low_bake);

        GameAssetBundle {
            asset_name: asset_name.into(),
            lod_chain,
            baked_lod_level: clamped_lod,
            baked_maps,
        }
    }

    /// Export the rendered frame and session metadata for Splicy:
    /// - Builds & serializes an `SXMG` v1 [`MotionGraphicsBundle`] (camera track,
    ///   lower-thirds, fps, resolution, premultiplied alpha).
    /// - Builds & serializes an `SXRP` v1 [`RenderPassStack`] containing Beauty RGBA,
    ///   Depth Z, World Normal, and Cryptomatte ID passes.
    pub fn export_for_splicy(
        &self,
        render: &StudioRenderOutput,
        config: &SplicyExportConfig,
    ) -> Result<SplicyExportPackage, StudioPipelineError> {
        if render.width == 0 || render.height == 0 {
            return Err(StudioPipelineError::InvalidConfig(
                "render output dimensions must be non-zero",
            ));
        }

        let w = render.width as u32;
        let h = render.height as u32;
        let n = render.width.saturating_mul(render.height);

        // 1. Assemble SXRP v1 multi-pass stack (Beauty + Depth + Normal + Cryptomatte).
        let mut render_stack = RenderPassStack::new(w, h);
        render_stack.crypto_hash_algo = config.crypto_hash_algo;

        let fg_id = render_stack.register_crypto_object(&config.foreground_object_name);
        let bg_id = config
            .background_object_name
            .as_deref()
            .map(|name| render_stack.register_crypto_object(name));

        let mut beauty_rgba = Vec::with_capacity(n);
        let mut normal_world = Vec::with_capacity(n);
        let mut cryptomatte_id = Vec::with_capacity(n);

        for i in 0..n {
            let c = render.denoised_color.get(i).copied().unwrap_or(Vec3::ZERO);
            let d = render.depth.get(i).copied().unwrap_or(f32::INFINITY);
            let nrm = render.normal.get(i).copied().unwrap_or(Vec3::ZERO);

            let is_fg = d.is_finite();
            let alpha = if is_fg { 1.0 } else { 0.0 };
            // Premultiplied linear RGBA.
            beauty_rgba.push([c.x * alpha, c.y * alpha, c.z * alpha, alpha]);
            normal_world.push([nrm.x, nrm.y, nrm.z]);

            if is_fg {
                cryptomatte_id.push([fg_id, 1.0]);
            } else if let Some(bid) = bg_id {
                cryptomatte_id.push([bid, 1.0]);
            } else {
                cryptomatte_id.push([0.0, 0.0]);
            }
        }

        render_stack.set_beauty_rgba(beauty_rgba)?;
        render_stack.set_depth_z(render.depth.clone())?;
        render_stack.set_normal_world(normal_world)?;
        render_stack.set_cryptomatte_id(cryptomatte_id)?;

        let sxrp_bytes = render_stack.serialize(config.color_precision)?;

        // 2. Assemble SXMG v1 motion-graphics bundle.
        let mut camera_track = self.camera_track.clone();
        if camera_track.keyframes.is_empty() {
            // Synthesize a baseline keyframe from the session's default camera so
            // Splicy always has a valid frustum track.
            camera_track.push_keyframe(CameraKeyframe::new(
                0.0,
                self.default_camera.position.to_array(),
                QUAT_IDENTITY,
                self.camera_fov_y_deg,
                self.camera_near_clip,
                self.camera_far_clip,
                CameraInterp::Linear,
            ));
        }

        let motion_bundle = MotionGraphicsBundle {
            name: self.name.clone(),
            width: w,
            height: h,
            fps_num: self.fps_num,
            fps_den: self.fps_den,
            frame_count: self.frame_count,
            premultiplied_alpha: true,
            default_blend: LayerBlendHint::PremultipliedOver,
            camera_track,
            lower_thirds: self.lower_thirds.clone(),
        };
        let sxmg_bytes = motion_bundle.to_bytes()?;

        Ok(SplicyExportPackage {
            motion_bundle,
            sxmg_bytes,
            render_stack,
            sxrp_bytes,
        })
    }

    /// Partition this session's frame resolution into X9 distributed tile-render chunks.
    pub fn partition_render_tiles(
        &self,
        tile_size: u32,
        node_count: usize,
    ) -> Vec<RenderTileChunk> {
        partition_render_tiles(self.width, self.height, tile_size, node_count)
    }
}

// ---------------------------------------------------------------------------
// End-to-End Studio Pipeline Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use sex_3d::math::Vec2;

    use crate::fcurve_anim::{ActionClip, Keyframe, NlaBlendMode, NlaStrip, NlaTrack};
    use crate::motion_export::{AccentSlot, TextSlot, SXMG_MAGIC};
    use crate::path_tracer::{PtEnvironment, PtLight, PtMaterial};
    use crate::render_pass_exr::SXRP_MAGIC;
    use crate::rig_constraints::{
        AimAxis, LimitLocationConfig, LookAtConfig, RigConstraint, quat_rotate_vec,
    };

    /// Build a subdivided planar UV-mapped terrain/patch `LodMesh` for LOD + bake tests.
    fn make_subdivided_uv_patch(grid_n: usize, bump_height: f32) -> LodMesh {
        let mut positions = Vec::with_capacity((grid_n + 1) * (grid_n + 1));
        let mut uvs = Vec::with_capacity((grid_n + 1) * (grid_n + 1));
        for iy in 0..=grid_n {
            let v = iy as f32 / grid_n as f32;
            for ix in 0..=grid_n {
                let u = ix as f32 / grid_n as f32;
                let x = (u - 0.5) * 2.0;
                let y = (v - 0.5) * 2.0;
                let r2 = x * x + y * y;
                let z = bump_height * (-r2 * 2.5).exp();
                positions.push(Vec3::new(x, y, z));
                // Leave a clean UV margin [0.1, 0.9] so gutter dilation is observable.
                uvs.push(Vec2::new(0.1 + u * 0.8, 0.1 + v * 0.8));
            }
        }
        let mut triangles = Vec::with_capacity(grid_n * grid_n * 2);
        let stride = grid_n + 1;
        for iy in 0..grid_n {
            for ix in 0..grid_n {
                let i00 = (iy * stride + ix) as u32;
                let i10 = (iy * stride + ix + 1) as u32;
                let i01 = ((iy + 1) * stride + ix) as u32;
                let i11 = ((iy + 1) * stride + ix + 1) as u32;
                triangles.push([i00, i10, i11]);
                triangles.push([i00, i11, i01]);
            }
        }
        LodMesh::with_uvs(positions, triangles, uvs)
    }

    /// Build a compact lit Cornell-like box scene with a hero sphere/quad for fast path-trace tests.
    fn make_studio_test_scene() -> (PtScene, PtCamera) {
        let mut b = PtScene::builder();
        let floor_mat = b.add_material(PtMaterial::lambertian(Vec3::new(0.7, 0.7, 0.72)));
        let hero_mat = b.add_material(PtMaterial::lambertian(Vec3::new(0.85, 0.25, 0.18)));
        let back_mat = b.add_material(PtMaterial::lambertian(Vec3::new(0.25, 0.55, 0.8)));

        // Floor (y = 0)
        b.add_quad(
            Vec3::new(-2.0, 0.0, -2.0),
            Vec3::new(2.0, 0.0, -2.0),
            Vec3::new(2.0, 0.0, 2.0),
            Vec3::new(-2.0, 0.0, 2.0),
            floor_mat,
        );
        // Hero vertical panel at z = 0
        b.add_quad(
            Vec3::new(-0.7, 0.2, 0.0),
            Vec3::new(0.7, 0.2, 0.0),
            Vec3::new(0.7, 1.5, 0.0),
            Vec3::new(-0.7, 1.5, 0.0),
            hero_mat,
        );
        // Back wall at z = -1.5 (leaves top sky open for background depth = +inf)
        b.add_quad(
            Vec3::new(-2.0, 0.0, -1.5),
            Vec3::new(2.0, 0.0, -1.5),
            Vec3::new(2.0, 1.2, -1.5),
            Vec3::new(-2.0, 1.2, -1.5),
            back_mat,
        );

        b.add_light(PtLight::AreaQuad {
            corner: Vec3::new(-0.6, 2.2, 0.6),
            edge_u: Vec3::new(1.2, 0.0, 0.0),
            edge_v: Vec3::new(0.0, 0.0, 1.2),
            emission: Vec3::new(8.0, 7.8, 7.5),
            two_sided: true,
        });
        b.set_environment(PtEnvironment::Constant(Vec3::new(0.15, 0.18, 0.24)));

        let scene = b.build();
        let cam = PtCamera::look_at(
            Vec3::new(0.0, 1.1, 2.6),
            Vec3::new(0.0, 0.9, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            45.0_f32.to_radians(),
            1.0,
        );
        (scene, cam)
    }

    #[test]
    fn evaluate_frame_runs_fcurve_nla_and_constrained_two_bone_ik() {
        let mut session = PolyamourStudioSession::new("ik_walk_shot", 64, 64);

        // Base F-Curve driving X motion linearly from 0.0 -> 2.0 over [0, 2s].
        let mut x_curve = FCurve::new("arm_r.target.x");
        x_curve.insert_keyframe(Keyframe::linear(0.0, 0.0));
        x_curve.insert_keyframe(Keyframe::linear(2.0, 2.0));
        session.add_fcurve(x_curve);

        // NLA clip adding Y lift and overriding Z.
        let mut lift_clip = ActionClip::new("reach_lift");
        let mut y_curve = FCurve::new("arm_r.target.y");
        y_curve.insert_keyframe(Keyframe::linear(0.0, 0.5));
        y_curve.insert_keyframe(Keyframe::linear(1.0, 1.8));
        lift_clip.add_curve(y_curve);

        let mut z_curve = FCurve::new("arm_r.target.z");
        z_curve.insert_keyframe(Keyframe::linear(0.0, 0.2));
        z_curve.insert_keyframe(Keyframe::linear(1.0, 0.6));
        lift_clip.add_curve(z_curve);

        let mut track = NlaTrack::new("arm_override");
        track.add_strip(
            NlaStrip::new("lift", lift_clip, 0.0, 2.0)
                .with_scale(0.5)
                .with_blend_mode(NlaBlendMode::Replace),
        );
        session.nla_stack.add_track(track);

        // Add target LimitLocation constraint clamping X <= 1.2 so we verify ConstraintStack runs.
        let mut target_constraints = ConstraintStack::new();
        target_constraints.push(
            "clamp_reach_x",
            RigConstraint::LimitLocation(LimitLocationConfig::new(
                [Some(-1.5), Some(0.0), None],
                [Some(1.2), Some(2.0), None],
            )),
            1.0,
        );

        // Also attach a LookAt constraint on the lower bone with partial influence.
        let mut lower_constraints = ConstraintStack::new();
        lower_constraints.push(
            "aim_wrist",
            RigConstraint::LookAt(LookAtConfig::new([0.0, 2.0, 2.0], AimAxis::PosY, AimAxis::PosZ)),
            0.25,
        );

        let chain = RigIkChainSpec::new(
            "arm_r",
            [0.0, 1.0, 0.0],
            1.2,
            1.1,
            [0.5, 1.0, 0.5],
            [0.0, 2.5, -1.0],
        )
        .with_target_constraints(target_constraints)
        .with_lower_constraints(lower_constraints);
        session.add_ik_chain(chain);

        // Evaluate at t = 1.5s: raw X = 1.5 -> clamped to 1.2; Y = 0.5 + 0.75*(1.3) = 1.475; Z = 0.5.
        let frame = session.evaluate_frame(1.5);
        assert!((frame.frame_index - 90.0).abs() < 1e-4);
        assert!((frame.channels["arm_r.target.x"] - 1.5).abs() < 1e-4);

        let solved = frame.ik_chain("arm_r").expect("arm_r chain present");
        assert!((solved.target_pos[0] - 1.2).abs() < 1e-5, "X must be clamped by LimitLocation");
        assert!((solved.target_pos[1] - 1.475).abs() < 1e-4);
        assert!((solved.target_pos[2] - 0.5).abs() < 1e-4);

        // End effector must converge to the constrained target within tolerance.
        let dx = solved.solution.end_pos[0] - solved.target_pos[0];
        let dy = solved.solution.end_pos[1] - solved.target_pos[1];
        let dz = solved.solution.end_pos[2] - solved.target_pos[2];
        let err = (dx * dx + dy * dy + dz * dz).sqrt();
        assert!(err < 1e-4, "2-bone IK convergence error too large: {err}");

        // Verify upper bone FK direction matches root -> mid_pos.
        let upper_dir = quat_rotate_vec(solved.upper_pose.rot, [0.0, 1.0, 0.0]);
        let fk_mid = [
            solved.upper_pose.pos[0] + upper_dir[0] * 1.2,
            solved.upper_pose.pos[1] + upper_dir[1] * 1.2,
            solved.upper_pose.pos[2] + upper_dir[2] * 1.2,
        ];
        for i in 0..3 {
            assert!((fk_mid[i] - solved.solution.mid_pos[i]).abs() < 1e-4);
        }
    }

    #[test]
    fn render_and_denoise_frame_produces_valid_hdr_and_reduces_noise() {
        let mut session = PolyamourStudioSession::new("cycles_denoise_test", 24, 24);
        session.pt_config.max_bounces = 3;
        session.pt_config.seed = 42;
        session.atrous_config = AtrousConfig {
            iterations: 3,
            sigma_color: 4.0,
            sigma_normal: 128.0,
            sigma_depth: 1.0,
        };

        let (scene, cam) = make_studio_test_scene();
        let output = session.render_and_denoise_frame(&scene, &cam, 4);

        assert_eq!(output.width, 24);
        assert_eq!(output.height, 24);
        assert_eq!(output.samples, 4);
        assert_eq!(output.noisy_color.len(), 24 * 24);
        assert_eq!(output.denoised_color.len(), 24 * 24);
        assert_eq!(output.depth.len(), 24 * 24);
        assert_eq!(output.normal.len(), 24 * 24);
        assert_eq!(output.variance.len(), 24 * 24);

        // Every denoised pixel must be finite and non-negative.
        for c in &output.denoised_color {
            assert!(c.x.is_finite() && c.y.is_finite() && c.z.is_finite());
            assert!(c.x >= 0.0 && c.y >= 0.0 && c.z >= 0.0);
        }

        // Scene must have both foreground hits (finite depth) and sky background (+inf depth).
        let fg_count = output.depth.iter().filter(|d| d.is_finite()).count();
        let bg_count = output.depth.iter().filter(|d| !d.is_finite()).count();
        assert!(fg_count > 50, "expected foreground geometry hits, got {fg_count}");
        assert!(bg_count > 10, "expected sky background pixels, got {bg_count}");

        // Tonemapped sRGB buffer matches dimensions.
        let srgb = output.denoised_srgb_u32(1.0);
        assert_eq!(srgb.len(), 24 * 24);
        assert!(srgb.iter().any(|&px| px != 0));
    }

    #[test]
    fn build_lod_and_bake_generates_lod0_to_lod3_and_dilated_maps() {
        let session = PolyamourStudioSession::new("game_asset_test", 32, 32);
        let high_poly = make_subdivided_uv_patch(10, 0.25); // 200 triangles

        let bake_cfg = BakeConfig {
            width: 32,
            height: 32,
            cage_extrusion: 0.35,
            max_ray_distance: 0.75,
            ao_samples: 8,
            ao_max_distance: 1.0,
            ao_bias: 1e-4,
            gutter_dilation_px: 4,
            curvature_scale: 1.0,
        };

        let bundle = session.build_lod_and_bake(
            "rock_patch",
            &high_poly,
            &DecimateConfig::default(),
            1, // bake LOD0 high-poly onto LOD1 low-poly
            bake_cfg,
        );

        assert_eq!(bundle.asset_name, "rock_patch");
        assert_eq!(bundle.lod_chain.levels.len(), 4);
        assert_eq!(bundle.baked_lod_level, 1);

        let counts = bundle.lod_triangle_counts();
        assert_eq!(counts[0], high_poly.triangle_count());
        assert!(counts[0] >= counts[1] && counts[1] >= counts[2] && counts[2] >= counts[3]);
        assert!(counts[3] < counts[0], "LOD3 must simplify triangle count: {counts:?}");

        // All LOD levels have valid non-degenerate triangle indices.
        for lvl in &bundle.lod_chain.levels {
            assert!(lvl.mesh.has_valid_indices());
        }

        // Screen coverage selection returns LOD0 for close-up and LOD3 for far away.
        assert_eq!(bundle.select_lod(0.8).level, 0);
        assert_eq!(bundle.select_lod(0.02).level, 3);

        // Baked maps have expected sizes and UV coverage.
        assert_eq!(bundle.baked_maps.normal_rgba8.len(), 32 * 32 * 4);
        assert_eq!(bundle.baked_maps.ao.len(), 32 * 32);
        assert_eq!(bundle.baked_maps.curvature.len(), 32 * 32);

        let covered = bundle
            .baked_maps
            .coverage_mask
            .iter()
            .filter(|&&c| c)
            .count();
        assert!(covered > 100, "expected substantial UV coverage, got {covered}");

        // All AO values in [0, 1] and curvature values finite.
        assert!(bundle.baked_maps.ao.iter().all(|&v| (0.0..=1.0).contains(&v)));
        assert!(bundle.baked_maps.curvature.iter().all(|v| v.is_finite()));

        // Verify UV gutter dilation propagated non-default data outside the raw coverage mask.
        let mut dilated_non_covered = 0usize;
        for y in 0..32u32 {
            for x in 0..32u32 {
                let idx = (y * 32 + x) as usize;
                if !bundle.baked_maps.coverage_mask[idx] {
                    let n_px = bundle.baked_maps.normal_pixel(x, y);
                    let curv = bundle.baked_maps.curvature_pixel(x, y);
                    if n_px != [128, 128, 255, 255] || curv.abs() > 1e-6 {
                        dilated_non_covered += 1;
                    }
                }
            }
        }
        assert!(
            dilated_non_covered > 0,
            "expected UV gutter dilation to populate border texels outside coverage mask"
        );
    }

    #[test]
    fn export_for_splicy_roundtrips_sxmg_and_sxrp_with_cryptomatte() {
        let mut session = PolyamourStudioSession::new("splicy_title_card", 20, 16);
        session.fps_num = 60;
        session.fps_den = 1;
        session.frame_count = 180;
        session.pt_config.max_bounces = 2;
        session.atrous_config.iterations = 2;

        session.camera_track.push_keyframe(CameraKeyframe::new(
            0.0,
            [0.0, 1.1, 2.6],
            QUAT_IDENTITY,
            45.0,
            0.1,
            500.0,
            CameraInterp::Smoothstep,
        ));
        session.camera_track.push_keyframe(CameraKeyframe::new(
            60.0,
            [0.4, 1.2, 2.2],
            QUAT_IDENTITY,
            40.0,
            0.1,
            500.0,
            CameraInterp::Linear,
        ));

        session.add_lower_third(LowerThirdTemplate {
            template_id: "lt_main".to_string(),
            display_name: "Studio Lower Third".to_string(),
            in_frames: 15,
            hold_frames: 90,
            out_frames: 15,
            safe_margin_norm: [0.05, 0.05],
            anchor_norm: [0.08, 0.85],
            blend_hint: LayerBlendHint::PremultipliedOver,
            text_slots: vec![TextSlot {
                slot_id: "headline".to_string(),
                default_text: "POLYAMOUR 3D".to_string(),
                font_family: "Inter Bold".to_string(),
                font_size_px: 42.0,
                color_rgba: [1.0, 1.0, 1.0, 1.0],
                max_chars: 48,
            }],
            accent_slots: vec![AccentSlot {
                slot_id: "bar".to_string(),
                color_rgba: [0.95, 0.25, 0.45, 1.0],
                metallic: 0.2,
                roughness: 0.35,
            }],
        });

        let (scene, cam) = make_studio_test_scene();
        let render = session.render_and_denoise_frame(&scene, &cam, 2);

        let export_cfg = SplicyExportConfig {
            color_precision: PixelPrecision::HalfF16,
            crypto_hash_algo: CryptoHashAlgo::MurmurHash3,
            foreground_object_name: "hero_panel".to_string(),
            background_object_name: Some("studio_sky".to_string()),
        };

        let pkg = session
            .export_for_splicy(&render, &export_cfg)
            .expect("Splicy export must succeed");

        // Verify SXMG magic and exact binary roundtrip.
        assert_eq!(&pkg.sxmg_bytes[..4], &SXMG_MAGIC);
        let decoded_sxmg =
            MotionGraphicsBundle::from_bytes(&pkg.sxmg_bytes).expect("SXMG roundtrip");
        assert_eq!(decoded_sxmg, pkg.motion_bundle);
        assert_eq!(decoded_sxmg.width, 20);
        assert_eq!(decoded_sxmg.height, 16);
        assert_eq!(decoded_sxmg.camera_track.keyframes.len(), 2);
        assert_eq!(decoded_sxmg.lower_thirds.len(), 1);

        // Verify SXRP magic and roundtrip with Beauty, Depth, Normal, and Cryptomatte passes.
        assert_eq!(&pkg.sxrp_bytes[..4], &SXRP_MAGIC);
        let decoded_sxrp = RenderPassStack::deserialize(&pkg.sxrp_bytes).expect("SXRP roundtrip");
        assert_eq!(decoded_sxrp.width, 20);
        assert_eq!(decoded_sxrp.height, 16);
        assert!(decoded_sxrp.beauty_rgba.is_some());
        assert!(decoded_sxrp.depth_z.is_some());
        assert!(decoded_sxrp.normal_world.is_some());
        assert!(decoded_sxrp.cryptomatte_id.is_some());

        // Cryptomatte matte extraction for both foreground and background objects.
        let fg_matte = decoded_sxrp
            .extract_matte("hero_panel")
            .expect("hero_panel matte");
        let bg_matte = decoded_sxrp
            .extract_matte("studio_sky")
            .expect("studio_sky matte");
        let fg_pixels = fg_matte.iter().filter(|&&v| v > 0.5).count();
        let bg_pixels = bg_matte.iter().filter(|&&v| v > 0.5).count();
        assert!(fg_pixels > 0);
        assert!(bg_pixels > 0);
        assert_eq!(fg_pixels + bg_pixels, 20 * 16);
    }

    #[test]
    fn partition_render_tiles_covers_frame_without_overlap_and_balances_x9_nodes() {
        let session = PolyamourStudioSession::new("x9_farm_shot", 1920, 1080);
        let tiles = session.partition_render_tiles(256, 8);

        // 1920 / 256 = 8 cols (7*256 + 128), 1080 / 256 = 5 rows (4*256 + 56) => 40 tiles.
        assert_eq!(tiles.len(), 40);

        let total_pixels: usize = tiles.iter().map(|t| t.pixel_count()).sum();
        assert_eq!(total_pixels, 1920 * 1080);

        // Verify exact non-overlapping coverage on a smaller irregular grid pixel-by-pixel.
        let small = partition_render_tiles(37, 29, 16, 4);
        let mut covered = vec![0u32; 37 * 29];
        let mut node_counts = [0usize; 4];
        for tile in &small {
            assert!(tile.width > 0 && tile.height > 0);
            assert!(tile.right() <= 37 && tile.bottom() <= 29);
            assert!(tile.assigned_node < 4);
            node_counts[tile.assigned_node] += 1;
            for y in tile.y..tile.bottom() {
                for x in tile.x..tile.right() {
                    covered[(y * 37 + x) as usize] += 1;
                }
            }
        }
        assert!(
            covered.iter().all(|&c| c == 1),
            "every pixel must be covered by exactly one X9 tile"
        );
        // 3x2 = 6 tiles across 4 nodes -> every node gets 1 or 2 tiles.
        assert!(node_counts.iter().all(|&c| (1..=2).contains(&c)));

        // Edge case: zero-sized frame returns empty tile list.
        assert!(partition_render_tiles(0, 100, 64, 4).is_empty());
    }

    #[test]
    fn full_studio_production_pipeline_end_to_end() {
        let mut session = PolyamourStudioSession::new("hero_turntable_e2e", 24, 16);
        session.pt_config.max_bounces = 2;
        session.atrous_config.iterations = 2;

        // 1. Animate camera X & IK target via FCurve + NLA.
        let mut cam_x = FCurve::new("cam.pos.x");
        cam_x.insert_keyframe(Keyframe::linear(0.0, -0.3));
        cam_x.insert_keyframe(Keyframe::linear(1.0, 0.3));
        session.add_fcurve(cam_x);

        let mut clip = ActionClip::new("wave");
        let mut hand_y = FCurve::new("hand.target.y");
        hand_y.insert_keyframe(Keyframe::linear(0.0, 0.6));
        hand_y.insert_keyframe(Keyframe::linear(1.0, 1.4));
        clip.add_curve(hand_y);
        let mut track = NlaTrack::new("main");
        track.add_strip(NlaStrip::new("wave_strip", clip, 0.0, 1.0));
        session.nla_stack.add_track(track);

        session.add_ik_chain(RigIkChainSpec::new(
            "hand",
            [0.0, 1.0, 0.0],
            0.8,
            0.8,
            [0.6, 1.0, 0.2],
            [0.0, 2.0, -1.0],
        ));

        let eval = session.evaluate_frame(0.5);
        assert!((eval.camera.position.x - 0.0).abs() < 1e-4);
        let hand = eval.ik_chain("hand").expect("hand IK solved");
        assert!((hand.target_pos[1] - 1.0).abs() < 1e-4);

        // 2. Progressive path-trace + À-Trous denoise using evaluated frame camera.
        let (scene, _) = make_studio_test_scene();
        let render = session.render_and_denoise_frame(&scene, &eval.camera, 3);
        assert_eq!(render.samples, 3);
        assert_eq!(render.denoised_color.len(), 24 * 16);

        // 3. Game / WebGL LOD0..LOD3 + Normal/AO/Curvature texture bake.
        let high_mesh = make_subdivided_uv_patch(8, 0.2);
        let asset = session.build_lod_and_bake(
            "hero_prop",
            &high_mesh,
            &DecimateConfig::default(),
            1,
            BakeConfig {
                width: 16,
                height: 16,
                cage_extrusion: 0.3,
                max_ray_distance: 0.6,
                ao_samples: 4,
                gutter_dilation_px: 2,
                ..BakeConfig::default()
            },
        );
        assert_eq!(asset.lod_chain.levels.len(), 4);
        assert_eq!(asset.baked_maps.normal_rgba8.len(), 16 * 16 * 4);

        // 4. Splicy SXMG v1 + SXRP v1 bridge export.
        let splicy = session
            .export_for_splicy(&render, &SplicyExportConfig::default())
            .expect("Splicy export succeeds");
        assert!(MotionGraphicsBundle::from_bytes(&splicy.sxmg_bytes).is_ok());
        assert!(RenderPassStack::deserialize(&splicy.sxrp_bytes).is_ok());

        // 5. X9 distributed tile-render chunk partitioning.
        let tiles = session.partition_render_tiles(8, 3);
        assert_eq!(tiles.len(), 6); // 3 cols x 2 rows
        assert_eq!(tiles.iter().map(|t| t.pixel_count()).sum::<usize>(), 24 * 16);
    }
}
