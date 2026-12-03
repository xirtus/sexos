// SPDX-License-Identifier: GPL-3.0-only
//! End-to-End Integration Suite for SexOS 1.0 Flagship Cross-App Workflows (W29-L8).
//!
//! Imports the real production modules directly via `#[path = "../..."]` and proves
//! all 3 flagship cross-app user journeys plus negative-path security invariants:
//!
//! 1. **Journey 1 — Kaleidoscope -> Qupid (`SXCH` v1 Cinema Handoff)**:
//!    `crates/sex-web/src/cinema_handoff.rs` (Kaleidoscope `SXCH` encoder) <->
//!    `apps/play/src/cinema_receiver.rs` (Qupid decoder, security verifier, ABR & spatial hydrator).
//! 2. **Journey 2 — Polyamour -> Splicy -> Moan -> Splicy (`SXMG` + `SXST` Creative Studio Round-Trip)**:
//!    `apps/polyamour/src/motion_export.rs` -> `apps/splicy/src/motion_import.rs` +
//!    `apps/splicy/src/stem_roundtrip.rs` -> `apps/moan/src/stem_exchange.rs` ->
//!    `apps/splicy/src/stem_roundtrip.rs` (relink & delivery verification).
//! 3. **Journey 3 — Tatami 1-Click Omarchy/Hyprland Migration -> Silk-Shell Window Rules & Semantic Spotlight**:
//!    `apps/settings/src/os_migrator.rs` -> `servers/silk-shell/src/desktop_hub.rs`
//!    (`window_rules.rs` + `semantic_spotlight.rs`).
//! 4. **Security Negative Paths**:
//!    Malformed/tampered `SXCH`, `SXMG`, `SXST` packets, cross-origin token leakage,
//!    strict relink drift rejection, and unsafe SSH private-key import rejection.
//!
//! Run with:
//!   rustc --edition=2021 --test -D warnings tests/e2e_sexos_workflows.rs -o /tmp/e2e_sexos_workflows && /tmp/e2e_sexos_workflows

extern crate alloc;

// ---------------------------------------------------------------------------
// Real Production Module Imports (Journey 1: Kaleidoscope <-> Qupid)
// ---------------------------------------------------------------------------

#[allow(dead_code, unused_imports)]
#[path = "../crates/sex-web/src/media_session.rs"]
pub mod media_session;

#[allow(dead_code, unused_imports)]
#[path = "../crates/sex-web/src/yt_compat.rs"]
pub mod yt_compat;

#[allow(dead_code, unused_imports)]
#[path = "../crates/sex-web/src/cinema_handoff.rs"]
pub mod cinema_handoff;

#[allow(dead_code, unused_imports)]
#[path = "../apps/play/src/cinema_receiver.rs"]
pub mod cinema_receiver;

// ---------------------------------------------------------------------------
// Real Production Module Imports (Journey 2: Polyamour -> Splicy -> Moan)
// ---------------------------------------------------------------------------

#[allow(dead_code, unused_imports)]
#[path = "../apps/polyamour/src/motion_export.rs"]
pub mod motion_export;

#[allow(dead_code, unused_imports)]
#[path = "../apps/splicy/src/color_grade.rs"]
pub mod color_grade;

#[allow(dead_code, unused_imports)]
#[path = "../apps/splicy/src/brand_style.rs"]
pub mod brand_style;

#[allow(dead_code, unused_imports)]
#[path = "../apps/splicy/src/hdr_log.rs"]
pub mod hdr_log;

#[allow(dead_code)]
pub mod proxy {
    pub const MACROBLOCK_ALIGN: u32 = 16;
    const MICROS_PER_SEC: u128 = 1_000_000;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct FrameRate {
        pub num: u64,
        pub den: u64,
    }
    impl FrameRate {
        pub const FPS_24: Self = Self { num: 24, den: 1 };
        pub const FPS_30: Self = Self { num: 30, den: 1 };
        pub const fn new(num: u64, den: u64) -> Option<Self> {
            if num == 0 || den == 0 {
                None
            } else {
                Some(Self { num, den })
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ProxyScale {
        Auto,
        Half,
        Quarter,
    }
    impl ProxyScale {
        pub const fn resolve_divisor(self, w: u32, h: u32) -> u32 {
            match self {
                Self::Half => 2,
                Self::Quarter => 4,
                Self::Auto => if w >= 3840 || h >= 2160 { 4 } else { 2 },
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ProxyCodec {
        ProResProxy,
        DnxhdLb,
        H264Intra,
        HevcProxy,
    }
    impl ProxyCodec {
        pub const fn reference_1080p30_bps(self) -> u64 {
            match self {
                Self::ProResProxy => 45_000_000,
                Self::DnxhdLb => 36_000_000,
                Self::H264Intra => 18_000_000,
                Self::HevcProxy => 10_000_000,
            }
        }
    }

    pub const fn align_macroblock_16(d: u32) -> u32 {
        let r = (d.saturating_add(MACROBLOCK_ALIGN / 2) / MACROBLOCK_ALIGN) * MACROBLOCK_ALIGN;
        if r < MACROBLOCK_ALIGN { MACROBLOCK_ALIGN } else { r }
    }

    pub const fn compute_proxy_dimensions(w: u32, h: u32, scale: ProxyScale) -> (u32, u32) {
        let div = scale.resolve_divisor(w, h);
        (align_macroblock_16(w / div), align_macroblock_16(h / div))
    }

    pub const fn estimate_bitrate_bps(w: u32, h: u32, fps: FrameRate, codec: ProxyCodec) -> u64 {
        const REF: u128 = 1920u128 * 1080u128 * 30u128;
        let num = codec.reference_1080p30_bps() as u128 * w as u128 * h as u128 * fps.num as u128;
        let den = REF * fps.den as u128;
        if den == 0 { 0 } else { ((num + den / 2) / den) as u64 }
    }

    pub const fn estimate_storage_bytes(bitrate_bps: u64, duration_us: i64) -> u64 {
        if duration_us <= 0 || bitrate_bps == 0 {
            return 0;
        }
        let bits = (bitrate_bps as u128 * duration_us as u128) / MICROS_PER_SEC;
        bits.div_ceil(8) as u64
    }
}

#[allow(dead_code, unused_imports)]
#[path = "../apps/splicy/src/smart_ingest.rs"]
pub mod smart_ingest;

#[allow(dead_code, unused_imports)]
#[path = "../apps/splicy/src/audio_duck.rs"]
pub mod audio_duck;

#[allow(dead_code, unused_imports)]
#[path = "../apps/splicy/src/timeline_edit.rs"]
pub mod timeline_edit;

#[allow(dead_code, unused_imports)]
#[path = "../apps/splicy/src/motion_import.rs"]
pub mod motion_import;

#[allow(dead_code, unused_imports)]
#[path = "../apps/splicy/src/stem_roundtrip.rs"]
pub mod stem_roundtrip;

#[allow(dead_code, unused_imports)]
#[path = "../apps/moan/src/smpte_sync.rs"]
pub mod smpte_sync;

#[allow(dead_code, unused_imports)]
#[path = "../apps/moan/src/spectral_fft.rs"]
pub mod spectral_fft;

#[allow(dead_code, unused_imports)]
#[path = "../apps/moan/src/stem_exchange.rs"]
pub mod stem_exchange;

// ---------------------------------------------------------------------------
// Real Production Module Imports (Journey 3: Tatami -> Silk-Shell)
// ---------------------------------------------------------------------------

#[allow(dead_code, unused_imports)]
#[path = "../apps/settings/src/os_migrator.rs"]
pub mod os_migrator;

#[allow(dead_code, unused_imports)]
#[path = "../servers/silk-shell/src/desktop_hub.rs"]
pub mod desktop_hub;

// ===========================================================================
// Helpers for Cross-App Bridging
// ===========================================================================

fn float_rgba_to_u8(rgba: [f32; 4]) -> brand_style::RgbaColor {
    let to_u8 = |v: f32| -> u8 { (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8 };
    brand_style::RgbaColor::rgba(
        to_u8(rgba[0]),
        to_u8(rgba[1]),
        to_u8(rgba[2]),
        to_u8(rgba[3]),
    )
}

fn synth_sine_stereo(sample_rate: u32, frames: usize, freq_hz: f32, amp: f32) -> (Vec<f32>, Vec<f32>) {
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    let two_pi = core::f32::consts::TAU;
    for i in 0..frames {
        let t = (i as f32) / (sample_rate as f32);
        let l = (two_pi * freq_hz * t).sin() * amp;
        let r = (two_pi * freq_hz * t + 0.25).sin() * amp;
        left.push(l);
        right.push(r);
    }
    (left, right)
}

fn stereo_f32_to_pcm_bytes(left: &[f32], right: &[f32]) -> Vec<u8> {
    let n = left.len().min(right.len());
    let mut out = Vec::with_capacity(n * 8);
    for i in 0..n {
        out.extend_from_slice(&left[i].to_le_bytes());
        out.extend_from_slice(&right[i].to_le_bytes());
    }
    out
}

/// Strips common Hyprland regex anchors (`^`, `$`, `(`, `)`) from a matcher pattern.
fn strip_hypr_regex_anchors(pat: &str) -> &str {
    pat.trim()
        .trim_start_matches('^')
        .trim_end_matches('$')
        .trim_start_matches('(')
        .trim_end_matches(')')
}

/// Converts a Tatami `ImportedWindowRule` (from Hyprland `windowrulev2`) into a
/// Silk-Shell `window_rules::WindowRule`.
fn translate_hypr_rule_to_silk(
    rule_id: u32,
    imported: &os_migrator::ImportedWindowRule,
) -> Option<desktop_hub::window_rules::WindowRule> {
    use desktop_hub::window_rules::{MatchSpec, RuleAction, WindowRule};

    let clean_pattern = strip_hypr_regex_anchors(&imported.matcher_pattern);
    let target_app = imported
        .remapped_app
        .as_deref()
        .unwrap_or(clean_pattern);

    let matcher = match imported.matcher_kind.as_str() {
        "class" => MatchSpec::app_contains_ci(target_app),
        "title" => MatchSpec::title_contains_ci(clean_pattern),
        _ => return None,
    };

    let mut actions = Vec::new();
    let rule_lower = imported.rule.to_ascii_lowercase();
    let tokens: Vec<&str> = rule_lower.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }

    match tokens[0] {
        "float" => actions.push(RuleAction::Float),
        "tile" => actions.push(RuleAction::Tile),
        "center" => actions.push(RuleAction::CenterOnMonitor),
        "workspace" => {
            if let Some(ws_str) = tokens.get(1) {
                if let Ok(ws_one_based) = ws_str.parse::<u8>() {
                    actions.push(RuleAction::PinWorkspace(ws_one_based.saturating_sub(1)));
                }
            }
        }
        "opacity" => {
            if let Some(op_str) = tokens.get(1) {
                if let Ok(op_f) = op_str.parse::<f32>() {
                    let alpha = (op_f.clamp(0.0, 1.0) * 255.0) as u8;
                    actions.push(RuleAction::Opacity(alpha));
                }
            }
        }
        "nofocus" => actions.push(RuleAction::FocusStealGuard),
        _ => return None,
    }

    if actions.is_empty() {
        return None;
    }

    let name = format!("migrated-{}-{}", imported.matcher_kind, target_app);
    Some(
        WindowRule::new(rule_id, &name, matcher)
            .with_priority(50)
            .with_actions(&actions),
    )
}

// ===========================================================================
// JOURNEY 1: Kaleidoscope -> Qupid (`SXCH` v1 Cinema Mode Handoff)
// ===========================================================================

#[test]
fn e2e_journey1_kaleidoscope_to_qupid_youtube_cinema_handoff() {
    use cinema_handoff::{
        encode_cinema_handoff, AbrVariant, CinemaChapter, CinemaHandoffPayload,
        HandoffSecurityScope, StreamFormat,
    };
    use cinema_receiver::{
        CinemaDisplayMode, CinemaReceiverOptions, QupidCinemaSession,
        StreamFormat as RecvStreamFormat,
    };
    use media_session::{MediaPositionState, PlaybackState, NORMAL_PLAYBACK_RATE_MILLI};
    use yt_compat::YtChapter;

    // 1. Kaleidoscope extrapolates exact playback position from its tab MediaSession.
    let pos_state = MediaPositionState::new(3_600_000, 142_500, NORMAL_PLAYBACK_RATE_MILLI, 10_000)
        .expect("valid MediaPositionState");
    let handoff_pos_ms = pos_state.extrapolate_position_ms(PlaybackState::Playing, 12_350);
    assert_eq!(handoff_pos_ms, 144_850);

    // 2. Kaleidoscope builds & encodes the SXCH v1 binary packet for YouTube 4K60 AV1.
    let stream_url = "https://media.youtube.example/videoplayback/master.m3u8?itag=401";
    let mut payload = CinemaHandoffPayload::new(stream_url, StreamFormat::Hls, handoff_pos_ms)
        .expect("valid SXCH payload");
    payload.title = String::from("SexOS 1.0 Keynote (4K60 HDR)");
    payload.duration_ms = Some(3_600_000);
    payload.playback_rate_milli = NORMAL_PLAYBACK_RATE_MILLI;
    payload.abr_variant = Some(AbrVariant::new(
        401,
        3840,
        2160,
        24_000_000,
        "av01.0.12M.10,ec-3",
    ));
    payload.active_subtitle_track = Some(String::from("en-us"));
    payload.active_audio_track = Some(String::from("en-5.1"));
    payload.chapters = vec![
        CinemaChapter::from(&YtChapter {
            title: String::from("Intro"),
            start_ms: 0,
        }),
        CinemaChapter::from(&YtChapter {
            title: String::from("Silk-Shell Compositor"),
            start_ms: 120_000,
        }),
        CinemaChapter::from(&YtChapter {
            title: String::from("Creative Studio Suite"),
            start_ms: 600_000,
        }),
    ];
    let mut scope = HandoffSecurityScope::for_stream_url(stream_url).expect("scope");
    scope.referrer = Some(String::from("https://media.youtube.example/watch?v=sexos1"));
    scope.cookie_token = Some(String::from("SID=kaleidoscope_origin_scoped_tok"));
    payload.security_scope = scope;

    let wire_bytes = encode_cinema_handoff(&payload).expect("encode SXCH v1");
    assert_eq!(&wire_bytes[0..4], b"SXCH");

    // 3. Qupid receives raw SXCH v1 bytes, verifies checksum & origin scope, and hydrates session.
    let mut qupid = QupidCinemaSession::from_sxch_bytes(&wire_bytes, CinemaReceiverOptions::default())
        .expect("Qupid decodes Kaleidoscope SXCH v1");

    assert_eq!(qupid.format, RecvStreamFormat::Hls);
    assert_eq!(qupid.title, "SexOS 1.0 Keynote (4K60 HDR)");
    assert_eq!(qupid.resume_pos_ms, 144_850);
    assert_eq!(qupid.current_pos_ms, 144_850);
    assert_eq!(qupid.duration_ms, Some(3_600_000));
    assert_eq!(qupid.active_subtitle_track.as_deref(), Some("en-us"));
    assert_eq!(qupid.active_audio_track.as_deref(), Some("en-5.1"));
    assert_eq!(qupid.display_mode, CinemaDisplayMode::CinemaFullscreen);

    // 4. Verify ABR zero-rebuffer priming & 5.1 spatial audio inference.
    assert!(qupid.is_zero_rebuffer_ready());
    let abr = qupid.current_abr_variant().expect("ABR variant primed");
    assert_eq!(abr.width, 3840);
    assert_eq!(abr.height, 2160);
    assert_eq!(abr.bandwidth_bps, 24_000_000);
    let stereo_out = qupid.downmix_frame(&[0.4, 0.3, 0.2, 0.1, 0.15, 0.15]);
    assert!(stereo_out[0].is_finite() && stereo_out[1].is_finite());

    // 5. Verify strict origin-scoped headers (same-origin allowed, cross-origin stripped).
    let same_origin_hdrs = qupid
        .authorized_headers_for("https://media.youtube.example/videoplayback/seg042.m4s")
        .expect("same-origin headers");
    assert_eq!(same_origin_hdrs.len(), 2);
    assert_eq!(same_origin_hdrs[0].0, "Referer");
    assert_eq!(same_origin_hdrs[1].0, "Cookie");

    let cross_origin_hdrs = qupid
        .authorized_headers_for("https://cdn.attacker.invalid/steal.m4s")
        .expect("cross-origin returns empty headers");
    assert!(cross_origin_hdrs.is_empty());

    // 6. Verify seek, chapter navigation, and subtitle track sync in Qupid.
    assert_eq!(
        qupid.current_chapter().map(|c| c.title.as_str()),
        Some("Silk-Shell Compositor")
    );
    let next = qupid.next_chapter().expect("next chapter");
    assert_eq!(next.title, "Creative Studio Suite");
    assert_eq!(qupid.current_pos_ms, 600_000);

    qupid.advance_playback_ms(2_000);
    assert_eq!(qupid.current_pos_ms, 602_000);
    qupid.set_subtitle_track(Some(String::from("ja-jp")));
    assert_eq!(qupid.active_subtitle_track.as_deref(), Some("ja-jp"));
}

#[test]
fn e2e_journey1_kaleidoscope_live_dash_and_rate_sync() {
    use cinema_handoff::{encode_cinema_handoff, AbrVariant, CinemaHandoffPayload, StreamFormat};
    use cinema_receiver::{
        CinemaDisplayMode, CinemaReceiverOptions, QupidCinemaSession,
        StreamFormat as RecvStreamFormat,
    };
    use media_session::LIVE_DURATION_MS;

    let live_url = "https://live.sexos.example/stream/manifest.mpd";
    let mut payload =
        CinemaHandoffPayload::new(live_url, StreamFormat::Dash, 90_000).expect("live payload");
    payload.title = String::from("Live Release Stream");
    payload.duration_ms = Some(LIVE_DURATION_MS);
    payload.playback_rate_milli = 1_250; // 1.25x catch-up speed
    payload.abr_variant = Some(AbrVariant::new(
        701,
        1920,
        1080,
        8_500_000,
        "avc1.64002a,ec-3+joc",
    ));
    payload.active_audio_track = Some(String::from("en-atmos"));

    let wire = encode_cinema_handoff(&payload).expect("encode live DASH SXCH");
    let mut session = QupidCinemaSession::from_sxch_bytes(&wire, CinemaReceiverOptions::default())
        .expect("hydrate live DASH session");

    assert_eq!(session.format, RecvStreamFormat::Dash);
    assert!(session.is_live());
    assert!(session.is_zero_rebuffer_ready());
    assert_eq!(session.playback_rate_milli, 1_250);

    // Advance 4 seconds wall-clock at 1.25x => +5,000 ms media time.
    assert_eq!(session.advance_playback_ms(4_000), 95_000);

    // Switch seamlessly to Picture-in-Picture and adjust rate to 1.0x.
    session.set_display_mode(CinemaDisplayMode::PictureInPicture);
    assert_eq!(session.display_mode, CinemaDisplayMode::PictureInPicture);
    session
        .set_playback_rate_milli(1_000)
        .expect("valid rate reset");
    assert_eq!(session.advance_playback_ms(1_500), 96_500);
}

// ===========================================================================
// JOURNEY 2: Polyamour -> Splicy -> Moan -> Splicy (`SXMG` + `SXST` Studio)
// ===========================================================================

#[test]
fn e2e_journey2_polyamour_sxmg_to_splicy_timeline_overlay() {
    use brand_style::RgbaColor;
    use motion_export::{
        AccentSlot, CameraInterp, CameraKeyframe, CameraKeyframeTrack, LayerBlendHint,
        LowerThirdTemplate, MotionGraphicsBundle, TextSlot,
    };
    use motion_import::{
        encode_sxmg_package, MotionOverlayClip, RgbaFrame, SxmgColorSlot, SxmgHeader, SxmgPackage,
        SxmgTextSlot, TextSlotOverride, ZDepthCompositeOp, SXMG_FLAG_HAS_Z_BUFFER,
        SXMG_FLAG_LOWER_THIRD_PRESET, SXMG_FLAG_PREMULTIPLIED_ALPHA, SXMG_VERSION,
    };

    // 1. Polyamour authors a 3D animated lower-third + camera track and exports SXMG v1.
    let mut camera_track = CameraKeyframeTrack::new();
    camera_track.push_keyframe(CameraKeyframe {
        frame: 0.0,
        position: [0.0, 1.5, 6.0],
        rotation_quat: [0.0, 0.0, 0.0, 1.0],
        fov_y_deg: 45.0,
        near_clip: 0.1,
        far_clip: 120.0,
        interp: CameraInterp::Smoothstep,
    });
    camera_track.push_keyframe(CameraKeyframe {
        frame: 60.0,
        position: [0.0, 1.5, 4.0],
        rotation_quat: [0.0, 0.1, 0.0, 0.995],
        fov_y_deg: 38.0,
        near_clip: 0.1,
        far_clip: 120.0,
        interp: CameraInterp::Smoothstep,
    });

    let lower_third = LowerThirdTemplate {
        template_id: String::from("lt_sexos_keynote"),
        display_name: String::from("SexOS Keynote Lower Third"),
        in_frames: 15,
        hold_frames: 90,
        out_frames: 15,
        safe_margin_norm: [0.05, 0.05],
        anchor_norm: [0.08, 0.78],
        blend_hint: LayerBlendHint::PremultipliedOver,
        text_slots: vec![
            TextSlot {
                slot_id: String::from("headline"),
                default_text: String::from("Speaker Name"),
                font_family: String::from("Inter Bold"),
                font_size_px: 42.0,
                color_rgba: [1.0, 1.0, 1.0, 1.0],
                max_chars: 48,
            },
            TextSlot {
                slot_id: String::from("subtitle"),
                default_text: String::from("Principal Engineer"),
                font_family: String::from("Inter Regular"),
                font_size_px: 26.0,
                color_rgba: [0.85, 0.9, 1.0, 1.0],
                max_chars: 64,
            },
        ],
        accent_slots: vec![
            AccentSlot {
                slot_id: String::from("plate_bg"),
                color_rgba: [0.08, 0.10, 0.16, 0.85],
                metallic: 0.1,
                roughness: 0.4,
            },
            AccentSlot {
                slot_id: String::from("accent_bar"),
                color_rgba: [1.0, 0.25, 0.50, 1.0],
                metallic: 0.3,
                roughness: 0.2,
            },
        ],
    };

    let bundle = MotionGraphicsBundle {
        name: String::from("KeynoteTitlePack"),
        width: 320,
        height: 180,
        fps_num: 60,
        fps_den: 1,
        frame_count: 120,
        premultiplied_alpha: true,
        default_blend: LayerBlendHint::PremultipliedOver,
        camera_track,
        lower_thirds: vec![lower_third],
    };

    let poly_bytes = bundle.to_bytes().expect("Polyamour SXMG v1 export");
    let decoded_poly =
        MotionGraphicsBundle::from_bytes(&poly_bytes).expect("Polyamour SXMG round-trip");
    assert_eq!(decoded_poly.lower_thirds.len(), 1);
    let mid_cam = decoded_poly
        .camera_track
        .evaluate(30.0)
        .expect("mid-frame camera pose");
    assert!((mid_cam.position[2] - 5.0).abs() < 1e-3);

    // 2. Bridge exported Polyamour template metadata into Splicy's SXMG overlay package.
    let tpl = &decoded_poly.lower_thirds[0];
    let splicy_pkg = SxmgPackage {
        header: SxmgHeader {
            version: SXMG_VERSION,
            flags: SXMG_FLAG_HAS_Z_BUFFER
                | SXMG_FLAG_PREMULTIPLIED_ALPHA
                | SXMG_FLAG_LOWER_THIRD_PRESET,
            width: decoded_poly.width,
            height: decoded_poly.height,
            fps_num: decoded_poly.fps_num,
            fps_den: decoded_poly.fps_den,
            frame_count: decoded_poly.frame_count,
            near_plane: mid_cam.near_clip,
            far_plane: mid_cam.far_clip,
            text_slot_count: tpl.text_slots.len() as u16,
            color_slot_count: tpl.accent_slots.len() as u16,
            template_name: tpl.display_name.clone(),
        },
        text_slots: tpl
            .text_slots
            .iter()
            .enumerate()
            .map(|(i, ts)| SxmgTextSlot {
                slot_id: ts.slot_id.clone(),
                default_text: ts.default_text.clone(),
                default_color: float_rgba_to_u8(ts.color_rgba),
                anchor_x: 24,
                anchor_y: 120 + (i as u32) * 22,
                box_width: 240,
                box_height: 18,
                z_depth: 0.25,
            })
            .collect(),
        color_slots: tpl
            .accent_slots
            .iter()
            .map(|ac| SxmgColorSlot {
                slot_id: ac.slot_id.clone(),
                default_color: float_rgba_to_u8(ac.color_rgba),
            })
            .collect(),
    };

    let splicy_sxmg_bytes = encode_sxmg_package(&splicy_pkg);
    let mut overlay_clip =
        MotionOverlayClip::import_from_sxmg(42, &splicy_sxmg_bytes, 120).expect("Splicy import");
    assert_eq!(overlay_clip.timeline_start_frame, 120);
    assert_eq!(overlay_clip.duration_frames, 120);

    // 3. Apply live editorial overrides in Splicy and composite with Z-depth ordering.
    overlay_clip
        .set_text_override(TextSlotOverride::new(
            "headline",
            "Ada Lovelace",
            Some(RgbaColor::rgba(255, 250, 240, 255)),
        ))
        .expect("override headline");
    overlay_clip
        .set_color_override("accent_bar", RgbaColor::rgba(0, 220, 255, 255))
        .expect("override accent_bar");

    let resolved = overlay_clip.resolve_text_slots();
    assert_eq!(resolved[0].text, "Ada Lovelace");
    assert_eq!(
        overlay_clip.resolve_color("accent_bar"),
        Some(RgbaColor::rgba(0, 220, 255, 255))
    );

    let layer = overlay_clip
        .render_lower_third_layer()
        .expect("render 3D lower-third layer");
    let mut video_frame = RgbaFrame::solid(
        decoded_poly.width as usize,
        decoded_poly.height as usize,
        RgbaColor::rgba(24, 30, 42, 255),
        Some(0.60), // subject background behind overlay z=0.25
    );
    let stats = ZDepthCompositeOp::default()
        .composite(&mut video_frame, &layer)
        .expect("Z-depth composite");
    assert!(stats.foreground_pixels > 0);
}

#[test]
fn e2e_journey2_splicy_to_moan_sxst_mastering_and_relink_roundtrip() {
    use smpte_sync::{FrameRate as MoanFrameRate, SmpteTimecode as MoanTc};
    use stem_exchange::{
        LoudnessStandard, MoanStemSession, StemRole, StemTrack, TimelineMarker,
        SXST_FLAG_LOUDNESS_NORMALIZED, SXST_FLAG_MASTERED,
    };
    use stem_roundtrip::{
        export_timeline_stems, relink_mastered_stems, LoudnessTarget, MasteredStemReturn,
        RelinkPolicy, RelinkStatus, StemMarker, StemPack, StemTrackKind, TimelineStemExportSpec,
        DEFAULT_SAMPLE_RATE_HZ,
    };
    use timeline_edit::{EditTrackKind, MagneticTimeline};

    // 1. Splicy builds a 48 kHz / 24 fps timeline with Dialogue + Music audio tracks (2 seconds = 48 frames).
    let mut timeline = MagneticTimeline::new(24, 1);
    let dial_track = timeline.add_track(EditTrackKind::Audio, "Dialogue A1", false);
    let music_track = timeline.add_track(EditTrackKind::Audio, "Music Score A2", false);
    timeline
        .add_clip(dial_track, 101, 0, 0, 48, 240, None)
        .expect("dialogue clip");
    timeline
        .add_clip(music_track, 102, 0, 0, 48, 240, None)
        .expect("music clip");

    let sample_rate = DEFAULT_SAMPLE_RATE_HZ;
    let total_samples = (sample_rate as usize) * 2; // 96,000 samples == 48 frames @ 24 fps
    let (dial_l, dial_r) = synth_sine_stereo(sample_rate, total_samples, 440.0, 0.12);
    let (music_l, music_r) = synth_sine_stereo(sample_rate, total_samples, 220.0, 0.08);
    let dial_pcm = stereo_f32_to_pcm_bytes(&dial_l, &dial_r);
    let music_pcm = stereo_f32_to_pcm_bytes(&music_l, &music_r);

    let specs = [
        TimelineStemExportSpec {
            track_id: dial_track,
            kind: StemTrackKind::Dialogue,
            export_path: String::from("/studio/stems/dialogue_a1.wav"),
            channels: 2,
            bit_depth: 32,
            pcm_bytes: &dial_pcm,
            measured_lufs: Some(-22.5),
            measured_true_peak_dbtp: Some(-12.0),
        },
        TimelineStemExportSpec {
            track_id: music_track,
            kind: StemTrackKind::Music,
            export_path: String::from("/studio/stems/music_a2.wav"),
            channels: 2,
            bit_depth: 32,
            pcm_bytes: &music_pcm,
            measured_lufs: Some(-26.0),
            measured_true_peak_dbtp: Some(-16.0),
        },
    ];
    let marker = StemMarker::at_sample(
        1,
        "Keynote Reveal",
        "Boost music swell",
        sample_rate as u64,
        sample_rate,
        24,
        1,
        false,
    )
    .expect("marker");

    // 2. Splicy exports SXST v1 StemPack and verifies SHA-256 wire integrity.
    let stem_pack = export_timeline_stems(
        &timeline,
        "SexOS_Launch_Film",
        7001,
        sample_rate,
        false,
        LoudnessTarget::YouTube,
        &specs,
        vec![marker],
    )
    .expect("export Splicy StemPack");

    let splicy_sxst_bytes = stem_pack.encode_sxst();
    let decoded_pack = StemPack::decode_sxst(&splicy_sxst_bytes).expect("decode Splicy SXST");
    assert_eq!(decoded_pack.stems.len(), 2);
    assert_eq!(decoded_pack.markers.len(), 1);
    assert_eq!(decoded_pack.stems[0].duration_samples, total_samples as u64);

    // 3. Moan ingests Splicy's StemPack stems + markers, round-trips its SXST container, and masters to YouTube -14 LUFS.
    let start_tc = MoanTc::new(0, 0, 0, 0, MoanFrameRate::Fps24).expect("start tc");
    let mut moan_session = MoanStemSession::new(
        &decoded_pack.project_name,
        decoded_pack.sample_rate_hz,
        start_tc,
        LoudnessStandard::YouTubeNeg14,
    );
    moan_session.add_stem(StemTrack::new(
        decoded_pack.stems[0].stem_id,
        &decoded_pack.stems[0].name,
        StemRole::Dialogue,
        start_tc,
        dial_l,
        dial_r,
    ));
    moan_session.add_stem(StemTrack::new(
        decoded_pack.stems[1].stem_id,
        &decoded_pack.stems[1].name,
        StemRole::Music,
        start_tc,
        music_l,
        music_r,
    ));
    let m0 = &decoded_pack.markers[0];
    let moan_marker_tc = MoanTc::new(
        m0.timecode.hours,
        m0.timecode.minutes,
        m0.timecode.seconds,
        m0.timecode.frames,
        MoanFrameRate::Fps24,
    )
    .expect("marker tc");
    moan_session.add_marker(TimelineMarker {
        id: m0.id,
        name: m0.name.clone(),
        timecode: moan_marker_tc,
        sample_offset: m0.sample_offset,
        color_hex: 0xFF4080,
    });

    let moan_in_bytes = moan_session.encode_sxst().expect("encode Moan SXST");
    let moan_reloaded = MoanStemSession::import_sxst(&moan_in_bytes).expect("import Moan SXST");
    assert_eq!(moan_reloaded.stems.len(), 2);
    assert_eq!(moan_reloaded.markers[0].name, "Keynote Reveal");

    let mastered = moan_reloaded
        .export_mastered_sxst()
        .expect("Moan ITU-R BS.1770-4 loudness mastering");
    assert_eq!(mastered.master_left.len(), total_samples);
    assert_eq!(mastered.master_right.len(), total_samples);
    assert!(
        mastered.post_reading.true_peak_dbtp <= -0.95,
        "true peak {} exceeded -1.0 dBTP ceiling",
        mastered.post_reading.true_peak_dbtp
    );
    assert!(
        (mastered.post_reading.integrated_lufs - (-14.0)).abs() < 1.5,
        "mastered LUFS {} drifted too far from -14.0 LUFS target",
        mastered.post_reading.integrated_lufs
    );

    // Verify mastered SXST package flags & marker preservation.
    let mastered_reloaded =
        MoanStemSession::import_sxst(&mastered.sxst_bytes).expect("decode mastered SXST");
    assert_ne!(mastered_reloaded.flags & SXST_FLAG_MASTERED, 0);
    assert_ne!(mastered_reloaded.flags & SXST_FLAG_LOUDNESS_NORMALIZED, 0);
    assert_eq!(mastered_reloaded.markers.len(), 1);

    // 4. Splicy relinks Moan's mastered stems non-destructively with strict 0-sample drift policy.
    let mastered_pcm_a1 = stereo_f32_to_pcm_bytes(&mastered.master_left, &mastered.master_right);
    let mut mastered_pcm_a2 = mastered_pcm_a1.clone();
    mastered_pcm_a2.push(0xAA); // distinct mastered stem bytes for track 2

    let returns = [
        MasteredStemReturn::from_pcm(
            decoded_pack.stems[0].stem_id,
            "/studio/mastered/dialogue_a1_master.wav",
            501,
            mastered.manifest.sample_rate,
            2,
            mastered.master_left.len() as u64,
            &mastered_pcm_a1,
            Some(mastered.post_reading.integrated_lufs),
            Some(mastered.post_reading.true_peak_dbtp),
        ),
        MasteredStemReturn::from_pcm(
            decoded_pack.stems[1].stem_id,
            "/studio/mastered/music_a2_master.wav",
            502,
            mastered.manifest.sample_rate,
            2,
            mastered.master_left.len() as u64,
            &mastered_pcm_a2,
            Some(mastered.post_reading.integrated_lufs),
            Some(mastered.post_reading.true_peak_dbtp),
        ),
    ];

    let relink_report = relink_mastered_stems(
        &mut timeline,
        &decoded_pack,
        &returns,
        &RelinkPolicy::default(),
    )
    .expect("relink mastered stems");
    assert!(relink_report.all_relinked());
    assert_eq!(relink_report.relinked_count, 2);
    assert_eq!(relink_report.rejected_count, 0);
    assert_eq!(relink_report.backups.len(), 2);
    for outcome in &relink_report.outcomes {
        assert_eq!(outcome.status, RelinkStatus::Relinked);
        assert!(outcome.mastered_track_id.is_some());
        assert!(outcome.mastered_clip_id.is_some());
        assert!(outcome.mastered_sha256.is_some());
    }
    // Original audio tracks must be muted non-destructively.
    assert!(timeline.track(dial_track).expect("dial track").muted);
    assert!(timeline.track(music_track).expect("music track").muted);
}

// ===========================================================================
// JOURNEY 3: Tatami Omarchy Migration -> Silk-Shell Rules & Semantic Spotlight
// ===========================================================================

#[test]
fn e2e_journey3_tatami_omarchy_migration_to_silk_window_rules() {
    use desktop_hub::{DesktopHub, DesktopWindow};
    use os_migrator::{OsMigrator, SilkAction};

    let hyprland_conf = r#"
        $mainMod = SUPER
        $terminal = ghostty
        $browser = firefox

        bind = $mainMod, Return, exec, $terminal
        bind = $mainMod, B, exec, $browser
        bind = $mainMod, Q, killactive,
        bind = $mainMod, 2, workspace, 2

        windowrulev2 = workspace 2, class:^(firefox)$
        windowrulev2 = opacity 0.92, class:^(ghostty)$
        windowrulev2 = float, title:^(Picture-in-Picture)$
        windowrulev2 = center, title:^(Picture-in-Picture)$
    "#;

    let gitconfig = r#"
        [user]
            name = Grace Hopper
            email = grace@sexos.example
        [init]
            defaultBranch = main
        [alias]
            st = status -sb
            lg = log --oneline --graph
    "#;

    let ssh_config = r#"
        Host build-cluster
            HostName 10.42.0.10
            User builder
            Port 2222
    "#;

    // 1. Tatami OsMigrator parses Omarchy/Hyprland, Git, and SSH configs.
    let mut migrator = OsMigrator::new();
    let hypr_count = migrator.import_hyprland_conf(hyprland_conf);
    assert!(hypr_count >= 8);
    assert!(migrator.import_gitconfig(gitconfig));
    assert_eq!(migrator.import_ssh_config(ssh_config), 1);

    let report = migrator.into_report();
    assert_eq!(report.git_config.user_name.as_deref(), Some("Grace Hopper"));
    assert_eq!(report.git_config.default_branch.as_deref(), Some("main"));
    assert_eq!(report.git_config.aliases.get("st").map(String::as_str), Some("status -sb"));
    assert_eq!(report.git_config.ssh_hosts[0].host, "build-cluster");
    assert_eq!(report.git_config.ssh_hosts[0].port, Some(2222));

    // Verify legacy Linux apps were automatically remapped to native SexOS apps.
    assert!(report.keybinds.iter().any(|kb| matches!(
        &kb.action,
        SilkAction::LaunchApp { app, remapped_from: Some(src), .. }
        if app == "kaleidoscope" && src == "firefox"
    )));
    assert!(report.keybinds.iter().any(|kb| matches!(
        &kb.action,
        SilkAction::LaunchApp { app, remapped_from: Some(src), .. }
        if app == "spindle" && src == "ghostty"
    )));

    // 2. Translate migrated Hyprland window rules into Silk-Shell RuleEngine.
    let mut hub = DesktopHub::new(2560, 1440, 1_000);
    let mut installed_rules = 0usize;
    for (idx, imported_rule) in report.window_rules.iter().enumerate() {
        if let Some(silk_rule) = translate_hypr_rule_to_silk((idx as u32) + 10, imported_rule) {
            hub.window_rules.add_rule(silk_rule);
            installed_rules += 1;
        }
    }
    assert_eq!(installed_rules, 4);

    // 3. Apply Silk-Shell window rules to real native SexOS app windows.
    let mut kaleidoscope_win =
        DesktopWindow::tiled(101, 1, "kaleidoscope", "Kaleidoscope — Release Notes", 0, 1920, 1080);
    let k_actions = hub.apply_window_rules(&mut kaleidoscope_win);
    assert_eq!(k_actions.pin_workspace, Some(1)); // Hyprland workspace 2 -> 0-based Space 1
    assert_eq!(kaleidoscope_win.space, 1);

    let mut spindle_win =
        DesktopWindow::tiled(102, 2, "spindle", "Spindle — zsh", 0, 1280, 720);
    let s_actions = hub.apply_window_rules(&mut spindle_win);
    assert!(s_actions.opacity.is_some());
    assert!(s_actions.opacity.unwrap() >= 230 && s_actions.opacity.unwrap() <= 236);

    let mut pip_win = DesktopWindow::tiled(
        103,
        3,
        "qupid",
        "Picture-in-Picture — SexOS Keynote",
        0,
        640,
        360,
    );
    let pip_actions = hub.apply_window_rules(&mut pip_win);
    assert!(pip_actions.is_floating());
    assert!(pip_actions.center_on_monitor);
    assert!(pip_win.floating_rect.is_some());
}

#[test]
fn e2e_journey3_migrated_workspace_semantic_spotlight_dispatch() {
    use desktop_hub::{
        DesktopHub, DesktopWindow, HubAction, NlIntent, PaletteAction, PowerProfile,
        SpotlightExecution, SwitcherAction,
    };
    use os_migrator::OsMigrator;

    // 1. Migrate a Hyprland workspace rule for Firefox -> Kaleidoscope on workspace 2.
    let mut migrator = OsMigrator::new();
    migrator.import_hyprland_conf("windowrulev2 = workspace 2, class:^(firefox)$\n");
    let report = migrator.into_report();

    let mut hub = DesktopHub::new(2560, 1440, 5_000);
    let silk_rule = translate_hypr_rule_to_silk(1, &report.window_rules[0]).expect("silk rule");
    hub.window_rules.add_rule(silk_rule);

    // 2. Map Kaleidoscope and Spindle windows using migrated rules and register in DesktopHub.
    let mut k_win = DesktopWindow::tiled(
        201,
        10,
        "kaleidoscope",
        "Kaleidoscope — SexOS Documentation",
        0,
        1920,
        1080,
    );
    hub.apply_window_rules(&mut k_win);
    assert_eq!(k_win.space, 1);
    assert!(hub.register_window(k_win, false));

    let s_win = DesktopWindow::tiled(202, 20, "spindle", "Spindle — Build Logs", 0, 1280, 720);
    assert!(hub.register_window(s_win, true));

    // 3. Semantic Spotlight query locates the migrated Kaleidoscope window and dispatches focus.
    let hits = hub.spotlight_search("Kaleidoscope Documentation", 6_000);
    assert!(!hits.is_empty());
    let win_hit = hits
        .iter()
        .find(|h| h.palette_action == Some(PaletteAction::FocusWindow(201)))
        .expect("Spotlight surfaces migrated Kaleidoscope window");
    let focus_outcome =
        hub.apply_palette_action(win_hit.palette_action.as_ref().unwrap(), 6_050);
    assert_eq!(
        focus_outcome,
        HubAction::Switcher(SwitcherAction::Commit(201))
    );

    // 4. Natural-language Spotlight intent switches power profile directly on QuickSettings.
    let perf_hits = hub.spotlight_search("switch to performance mode", 6_100);
    let perf_intent = perf_hits
        .iter()
        .find_map(|h| h.intent.as_ref())
        .expect("NL power profile intent parsed");
    assert_eq!(
        *perf_intent,
        NlIntent::SwitchPowerProfile(PowerProfile::Performance)
    );
    let exec = hub.execute_spotlight_intent(perf_intent, false, 6_150);
    assert!(matches!(exec, SpotlightExecution::Applied(_)));
    assert_eq!(hub.quick_settings.power_profile(), PowerProfile::Performance);

    // 5. Privileged NL intent (`graft polyamour`) enforces Collar confirmation gate.
    let graft_hits = hub.spotlight_search("graft polyamour", 6_200);
    let graft_intent = graft_hits
        .iter()
        .find_map(|h| h.intent.as_ref())
        .expect("NL graft intent parsed");
    assert_eq!(*graft_intent, NlIntent::GraftPackage(String::from("polyamour")));

    let unconfirmed = hub.execute_spotlight_intent(graft_intent, false, 6_250);
    assert!(matches!(
        unconfirmed,
        SpotlightExecution::ConfirmationRequired { verb: "graft", .. }
    ));
    let confirmed = hub.execute_spotlight_intent(graft_intent, true, 6_300);
    assert!(matches!(
        confirmed,
        SpotlightExecution::SystemActionConfirmed { verb: "graft", .. }
    ));
}

// ===========================================================================
// SECURITY NEGATIVE PATHS: Malformed SXCH / SXMG / SXST & Unsafe SSH Keys
// ===========================================================================

#[test]
fn e2e_security_negative_malformed_sxch_and_sxst_rejected() {
    use cinema_handoff::{
        encode_cinema_handoff, CinemaHandoffPayload, HandoffError, HandoffSecurityScope,
        StreamFormat,
    };
    use cinema_receiver::{CinemaReceiverOptions, QupidCinemaSession, ReceiverError};
    use motion_export::{MotionGraphicsBundle, SxmgError};
    use motion_import::{encode_sxmg_package, parse_sxmg_header, MotionImportError, SxmgPackage};
    use stem_exchange::{MoanStemSession, StemExchangeError};
    use stem_roundtrip::{
        export_timeline_stems, relink_mastered_stems, LoudnessTarget, MasteredStemReturn,
        RelinkPolicy, RelinkStatus, StemPack, StemRoundTripError, StemTrackKind,
        TimelineStemExportSpec, DEFAULT_SAMPLE_RATE_HZ,
    };
    use timeline_edit::{EditTrackKind, MagneticTimeline};

    // 1. SXCH: forbidden scheme (`javascript:`) & cross-origin cookie token rejected at sender.
    assert_eq!(
        CinemaHandoffPayload::new("javascript:alert(1)", StreamFormat::Progressive, 0),
        Err(HandoffError::ForbiddenScheme)
    );
    let mut leaky = CinemaHandoffPayload::new(
        "https://cdn.video.example/live.m3u8",
        StreamFormat::Hls,
        0,
    )
    .expect("base payload");
    leaky.security_scope = HandoffSecurityScope::new(
        "https://account.victim.example",
        None,
        Some(String::from("SESSION=secret")),
    );
    assert_eq!(
        encode_cinema_handoff(&leaky),
        Err(HandoffError::CrossOriginTokenLeakage)
    );

    // 2. SXCH: tampered checksum & corrupted magic rejected at Qupid receiver.
    let valid_payload = CinemaHandoffPayload::new(
        "https://media.sexos.example/clip.mp4",
        StreamFormat::Progressive,
        1_000,
    )
    .expect("valid");
    let mut tampered_sxch = encode_cinema_handoff(&valid_payload).expect("encode");
    let last = tampered_sxch.len() - 1;
    tampered_sxch[last] ^= 0xFF;
    assert_eq!(
        QupidCinemaSession::from_sxch_bytes(&tampered_sxch, CinemaReceiverOptions::default())
            .unwrap_err(),
        ReceiverError::ChecksumMismatch
    );

    let mut bad_magic_sxch = encode_cinema_handoff(&valid_payload).expect("encode");
    bad_magic_sxch[0] = b'X';
    // Recompute valid FNV-1a-32 checksum over the bad magic so checksum passes and magic check fires.
    let body_len = bad_magic_sxch.len() - 4;
    let forged_crc = cinema_receiver::fnv1a_32(&bad_magic_sxch[..body_len]);
    bad_magic_sxch[body_len..].copy_from_slice(&forged_crc.to_le_bytes());
    assert_eq!(
        QupidCinemaSession::from_sxch_bytes(&bad_magic_sxch, CinemaReceiverOptions::default())
            .unwrap_err(),
        ReceiverError::InvalidMagic
    );

    // 3. SXMG: tampered SHA-256 digest & invalid magic rejected cleanly.
    let mut tampered_sxmg = encode_sxmg_package(&SxmgPackage::lower_third_preset(
        "BadDigest",
        320,
        180,
        30,
        1,
        60,
    ));
    let sxmg_last = tampered_sxmg.len() - 1;
    tampered_sxmg[sxmg_last] ^= 0x5A;
    assert_eq!(
        parse_sxmg_header(&tampered_sxmg),
        Err(MotionImportError::IntegrityCheckFailed)
    );
    assert!(matches!(
        MotionGraphicsBundle::from_bytes(b"NOPE\x01\x00\x00\x00"),
        Err(SxmgError::InvalidMagic(_))
    ));

    // 4. SXST: tampered digest, bad magic, and strict relink duration/sample-rate mismatch rejected.
    let mut tl = MagneticTimeline::new(24, 1);
    let a1 = tl.add_track(EditTrackKind::Audio, "Dialogue", false);
    tl.add_clip(a1, 1, 0, 0, 24, 100, None).expect("clip");
    let pcm = vec![0u8; 64];
    let spec = [TimelineStemExportSpec {
        track_id: a1,
        kind: StemTrackKind::Dialogue,
        export_path: String::from("/tmp/a1.wav"),
        channels: 2,
        bit_depth: 24,
        pcm_bytes: &pcm,
        measured_lufs: None,
        measured_true_peak_dbtp: None,
    }];
    let pack = export_timeline_stems(
        &tl,
        "NegTest",
        99,
        DEFAULT_SAMPLE_RATE_HZ,
        false,
        LoudnessTarget::Broadcast,
        &spec,
        Vec::new(),
    )
    .expect("pack");

    let mut tampered_sxst = pack.encode_sxst();
    let sxst_last = tampered_sxst.len() - 1;
    tampered_sxst[sxst_last] ^= 0xFF;
    assert_eq!(
        StemPack::decode_sxst(&tampered_sxst),
        Err(StemRoundTripError::IntegrityCheckFailed)
    );
    assert_eq!(
        MoanStemSession::import_sxst(b"BAD!"),
        Err(StemExchangeError::InvalidMagic)
    );

    // Strict relink must reject a returned stem with drifted duration and keep original track unmuted.
    let drifted_return = MasteredStemReturn::from_pcm(
        pack.stems[0].stem_id,
        "/tmp/a1_drifted.wav",
        900,
        DEFAULT_SAMPLE_RATE_HZ,
        2,
        pack.stems[0].duration_samples + 512,
        &[1, 2, 3, 4],
        Some(-23.0),
        Some(-1.0),
    );
    let report = relink_mastered_stems(&mut tl, &pack, &[drifted_return], &RelinkPolicy::default())
        .expect("relink report");
    assert_eq!(report.relinked_count, 0);
    assert_eq!(report.rejected_count, 1);
    assert_eq!(
        report.outcomes[0].status,
        RelinkStatus::RejectedDurationMismatch
    );
    assert!(!tl.track(a1).expect("original track intact").muted);
}

#[test]
fn e2e_security_negative_ssh_private_key_import_rejected() {
    use os_migrator::{OsMigrator, SshImportOptions};

    let unsafe_ssh_config = r#"
-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW
QyNTUxOQAAACBFAKEPRIVATEKEYMATERIALNEVERIMPORTTHISBYTEBLOCK
-----END OPENSSH PRIVATE KEY-----

Host prod-bastion
    HostName 203.0.113.42
    User ops
    Port 2200
    IdentityFile ~/.ssh/id_ed25519_prod
"#;

    // 1. Default safe mode: skips both inline PEM private key AND IdentityFile path.
    let mut safe_migrator = OsMigrator::new();
    let count = safe_migrator.import_ssh_config(unsafe_ssh_config);
    assert_eq!(count, 1);
    let report = safe_migrator.into_report();
    assert_eq!(report.git_config.ssh_hosts.len(), 1);
    assert_eq!(report.git_config.ssh_hosts[0].host, "prod-bastion");
    assert_eq!(
        report.git_config.ssh_hosts[0].hostname.as_deref(),
        Some("203.0.113.42")
    );
    assert_eq!(report.git_config.ssh_hosts[0].identity_file, None);
    assert_eq!(report.git_config.skipped_private_keys, 2);
    assert!(report
        .warnings
        .iter()
        .any(|w| w.contains("inline private key")));
    assert!(report.warnings.iter().any(|w| w.contains("IdentityFile")));

    // 2. Even when `include_identity_files: true`, inline PEM private keys are STILL blocked.
    let mut opt_in_migrator = OsMigrator::with_ssh_options(SshImportOptions {
        include_identity_files: true,
    });
    assert_eq!(opt_in_migrator.import_ssh_config(unsafe_ssh_config), 1);
    let opt_in_report = opt_in_migrator.into_report();
    assert_eq!(opt_in_report.git_config.skipped_private_keys, 1);
    assert_eq!(
        opt_in_report.git_config.ssh_hosts[0]
            .identity_file
            .as_deref(),
        Some("~/.ssh/id_ed25519_prod")
    );
}
