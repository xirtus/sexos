// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

#[allow(dead_code, unexpected_cfgs)]
#[path = "../../servers/sexdisplay/src/liquid_glass.rs"]
mod liquid_glass;

#[allow(dead_code, unexpected_cfgs)]
#[path = "../../servers/sexdisplay/src/wallpaper_accent.rs"]
mod wallpaper_accent;

#[allow(dead_code)]
#[path = "../../servers/silk-shell/src/oobe_wizard.rs"]
mod oobe_wizard;

#[allow(dead_code)]
#[path = "../../servers/silk-shell/src/x9_continuity.rs"]
mod x9_continuity;

#[allow(dead_code)]
#[path = "../../apps/tether/src/x9_proto.rs"]
mod x9_proto;

#[allow(dead_code)]
#[path = "../../apps/tether/src/remote_display.rs"]
mod remote_display;

#[allow(dead_code)]
#[path = "../../apps/tether/src/remote_audio.rs"]
mod remote_audio;

#[allow(dead_code)]
#[path = "../../apps/tether/src/render_offload.rs"]
mod render_offload;

#[allow(dead_code)]
#[path = "../../apps/tether/src/fabric_session.rs"]
mod fabric_session;

#[allow(dead_code)]
#[path = "../../apps/tether/src/continuity_dnd.rs"]
mod continuity_dnd;

use continuity_dnd::{
    compute_collar_proof, decode_frame as sxcn_decode_frame, decode_sxp_continuity,
    encode_frame as sxcn_encode_frame, encode_sxp_continuity, ContinuityCaps, ContinuityConfig,
    ContinuityFrame, ContinuityMessage, ContinuitySession, MimeAllowlist, RejectCode,
    ScreenEdge as TetherScreenEdge, SxcnFlags, TrustedPeerRegistry,
};
use liquid_glass::{
    apply_liquid_glass_panel, blend_rgb_over, deterministic_grain_delta, dual_kawase_downsample,
    dual_kawase_upsample, isqrt_rounded_u64, render_sdf_drop_shadow, sdf_rounded_rect_q8,
    shadow_alpha_from_sdf_q8, DropShadowConfig, GlassPanelRect, LiquidGlassConfig,
};
use oobe_wizard::{
    BootSlot, BootSlotId, CollarTrustProfile, HotswapBootMenu, OobeStep, OobeWizard, RebootAction,
    SlotHealth, TatamiImportSource, WallpaperAccent,
};
use wallpaper_accent::{
    adjust_for_wcag_contrast, derive_wcag_accent_theme, extract_wallpaper_palette,
    relative_luminance_x100k, theme_from_wallpaper, unpack_pixel, wcag_contrast_x100, PixelFormat,
    ThemeMode, WCAG_AA_NORMAL_X100,
};
use weft::dnd_overlay::{
    compute_auto_scroll, AutoScrollConfig, DndOverlay, DndOverlayEvent, DndOverlayState,
    DropEffect, DropZone,
};
use weft::geom::{Point, Rect};
use weft::motion_presets::{
    MotionPolicy, SheetEvent, SheetPresenter, SpringSpec, ToastAnchor, ToastStack, TransitionPhase,
    WindowTransition,
};
use x9_continuity::{
    ContinuityLimits, DragCancelReason, ScreenEdge as ShellScreenEdge, X9ContinuityBridge,
    X9DeviceClass, X9Peer,
};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_i16(&mut self) -> i16 {
        i16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_u64(&mut self) -> u64 {
        let lo = self.next_u32() as u64;
        let hi = self.next_u32() as u64;
        lo | (hi << 32)
    }

    fn next_f32_finite(&mut self, min: f32, max: f32) -> f32 {
        let frac = (self.next_u16() as f32) / (u16::MAX as f32);
        min + (max - min) * frac
    }

    fn next_f32_raw(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_bytes(&mut self, max_len: usize) -> Vec<u8> {
        let len = (self.next_u8() as usize) % (max_len.max(1) + 1);
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.next_u8());
        }
        out
    }

    fn next_safe_ascii(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len.max(1) + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            let ch = match b % 40 {
                0..=25 => (b'a' + (b % 26)) as char,
                26..=35 => (b'0' + (b % 10)) as char,
                36 => '/',
                37 => '-',
                38 => '_',
                _ => '.',
            };
            s.push(ch);
        }
        s
    }

    fn remaining(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }
}

fn fuzz_liquid_glass_and_wallpaper(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. Pure integer helpers + Kawase downsample/upsample across arbitrary/edge dimensions.
    let _ = blend_rgb_over(cur.next_u32(), cur.next_u32(), cur.next_u8());
    let _ = deterministic_grain_delta(cur.next_u32(), cur.next_u32(), cur.next_u32(), cur.next_u8());
    let _ = isqrt_rounded_u64(cur.next_u64());

    let src_w = (cur.next_u8() as usize) % 24;
    let src_h = (cur.next_u8() as usize) % 24;
    let dst_w = (cur.next_u8() as usize) % 24;
    let dst_h = (cur.next_u8() as usize) % 24;
    let src_len = (cur.next_u16() as usize) % 600;
    let dst_len = (cur.next_u16() as usize) % 600;

    let mut src = vec![0u32; src_len];
    for px in &mut src {
        *px = cur.next_u32();
    }
    let mut dst = vec![0u32; dst_len];
    let offset = (cur.next_u8() as usize) % 6;
    dual_kawase_downsample(&src, src_w, src_h, &mut dst, dst_w, dst_h, offset);
    dual_kawase_upsample(&src, src_w, src_h, &mut dst, dst_w, dst_h, offset);

    // 2. Liquid glass panel + SDF drop shadow with arbitrary framebuffer & panel geometry.
    let fb_w = (cur.next_u8() as usize) % 36;
    let fb_h = (cur.next_u8() as usize) % 36;
    let stride_extra = (cur.next_u8() as usize) % 8;
    let fb_stride = if cur.next_bool() {
        fb_w + stride_extra
    } else {
        // Also test invalid stride < fb_w (must safely return 0, never panic).
        fb_w.saturating_sub(stride_extra)
    };
    let fb_len = if cur.next_bool() {
        fb_h.saturating_mul(fb_stride)
    } else {
        // Also test undersized buffer (must safely return 0, never panic).
        (cur.next_u16() as usize) % 64
    };
    let mut fb = vec![0xFF20_2430u32; fb_len];
    for px in fb.iter_mut().take(128) {
        *px = cur.next_u32();
    }

    let panel = GlassPanelRect::new(
        cur.next_i16() as i32 % 48,
        cur.next_i16() as i32 % 48,
        (cur.next_u8() as u32) % 40,
        (cur.next_u8() as u32) % 40,
    );
    let glass_cfg = LiquidGlassConfig {
        passes: cur.next_u8() % 8,
        offset: cur.next_u8() % 8,
        tint_argb: cur.next_u32(),
        corner_radius: (cur.next_u8() as u32) % 24,
        dither_strength: cur.next_u8() % 20,
        dither_seed: cur.next_u32(),
        specular_rim_alpha: cur.next_u8(),
    };
    let _ = apply_liquid_glass_panel(&mut fb, fb_w, fb_h, fb_stride, panel, &glass_cfg);

    let d_q8 = sdf_rounded_rect_q8(
        cur.next_i16() as i32 % 64,
        cur.next_i16() as i32 % 64,
        panel,
        glass_cfg.corner_radius,
    );
    let _ = shadow_alpha_from_sdf_q8(d_q8, (cur.next_u8() as u32) % 24, cur.next_u8());

    let shadow_cfg = DropShadowConfig {
        corner_radius: (cur.next_u8() as u32) % 24,
        spread_px: (cur.next_u8() as i8 as i32) % 16,
        blur_radius: (cur.next_u8() as u32) % 20,
        offset_x: (cur.next_u8() as i8 as i32) % 16,
        offset_y: (cur.next_u8() as i8 as i32) % 16,
        color_rgb: cur.next_u32() & 0x00FF_FFFF,
        max_alpha: cur.next_u8(),
        clip_interior: cur.next_bool(),
    };
    let _ = render_sdf_drop_shadow(&mut fb, fb_w, fb_h, fb_stride, panel, &shadow_cfg);

    // 3. Wallpaper median-cut quantizer & WCAG >= 4.5:1 contrast invariant.
    let fmt = match cur.next_u8() % 3 {
        0 => PixelFormat::Argb8888,
        1 => PixelFormat::Bgra8888,
        _ => PixelFormat::Abgr8888,
    };
    let mode = match cur.next_u8() % 3 {
        0 => ThemeMode::Dark,
        1 => ThemeMode::Light,
        _ => ThemeMode::Auto,
    };
    let wp_w = (cur.next_u8() as usize) % 24;
    let wp_h = (cur.next_u8() as usize) % 24;
    let max_colors = (cur.next_u8() as usize) % 40;
    let _ = unpack_pixel(cur.next_u32(), fmt);
    let _ = relative_luminance_x100k(cur.next_u32());

    let palette = extract_wallpaper_palette(&src, wp_w, wp_h, fmt, max_colors);
    let theme = derive_wcag_accent_theme(&palette, mode);
    assert!(
        theme.contrast_on_surface_x100 >= WCAG_AA_NORMAL_X100,
        "on_surface WCAG contrast {} < 450",
        theme.contrast_on_surface_x100
    );
    assert!(
        theme.contrast_accent_on_surface_x100 >= WCAG_AA_NORMAL_X100,
        "accent_on_surface WCAG contrast {} < 450",
        theme.contrast_accent_on_surface_x100
    );
    assert!(
        theme.contrast_on_accent_x100 >= WCAG_AA_NORMAL_X100,
        "on_accent WCAG contrast {} < 450",
        theme.contrast_on_accent_x100
    );
    assert!(
        wcag_contrast_x100(theme.accent_on_surface, theme.surface_elevated) >= WCAG_AA_NORMAL_X100,
        "accent_on_surface on surface_elevated failed WCAG-AA"
    );

    let one_shot = theme_from_wallpaper(&src, wp_w, wp_h, fmt, mode);
    assert!(one_shot.contrast_on_surface_x100 >= WCAG_AA_NORMAL_X100);
    assert!(one_shot.contrast_accent_on_surface_x100 >= WCAG_AA_NORMAL_X100);
    assert!(one_shot.contrast_on_accent_x100 >= WCAG_AA_NORMAL_X100);

    let fg = cur.next_u32();
    let bg = cur.next_u32();
    let adjusted = adjust_for_wcag_contrast(fg, bg, WCAG_AA_NORMAL_X100, cur.next_bool());
    let max_possible = wcag_contrast_x100(0xFFFF_FFFF, bg).max(wcag_contrast_x100(0xFF00_0000, bg));
    if max_possible >= WCAG_AA_NORMAL_X100 {
        assert!(wcag_contrast_x100(adjusted, bg) >= WCAG_AA_NORMAL_X100);
    }
}

fn fuzz_oobe_and_shell_continuity(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. OobeWizard state machine & invariants.
    let mut oobe = OobeWizard::new();
    let accents = [
        WallpaperAccent::Noir,
        WallpaperAccent::Alabaster,
        WallpaperAccent::Nord,
        WallpaperAccent::TokyoNight,
        WallpaperAccent::RosePine,
        WallpaperAccent::SilkCrimson,
    ];
    let profiles = [
        CollarTrustProfile::Strict,
        CollarTrustProfile::Balanced,
        CollarTrustProfile::Developer,
    ];
    let sources = [
        None,
        Some(TatamiImportSource::OmarchyLinux),
        Some(TatamiImportSource::MacOs),
        Some(TatamiImportSource::Windows),
        Some(TatamiImportSource::BrowserBookmarksOnly),
    ];

    let ops = ((cur.next_u8() as usize) % 28) + 1;
    for _ in 0..ops {
        match cur.next_u8() % 10 {
            0 => oobe.set_language_keymap(&cur.next_safe_ascii(8), &cur.next_safe_ascii(8)),
            1 => {
                let ssid = if cur.next_bool() {
                    Some(cur.next_safe_ascii(12))
                } else {
                    None
                };
                oobe.set_wifi(ssid.as_deref(), cur.next_bool());
            }
            2 => {
                let scale = cur.next_u16() % 400;
                let accent = accents[(cur.next_u8() as usize) % accents.len()];
                let _ = oobe.set_display_theme(scale, accent);
            }
            3 => oobe.set_collar_profile(profiles[(cur.next_u8() as usize) % profiles.len()]),
            4 => oobe.set_tatami_migration(
                sources[(cur.next_u8() as usize) % sources.len()],
                cur.next_u16(),
            ),
            5 => {
                let _ = oobe.next_step();
            }
            6 => {
                let _ = oobe.skip_optional();
            }
            7 => {
                let _ = oobe.previous_step();
            }
            8 => {
                let _ = oobe.finish();
            }
            _ => {
                let step = OobeStep::ALL[(cur.next_u8() as usize) % OobeStep::ALL.len()];
                let _ = oobe.validate_step(step);
                let _ = oobe.is_step_completed(step);
                let _ = oobe.is_step_skipped(step);
            }
        }
        assert!(oobe.estimated_seconds_remaining() <= 60);
        assert!(oobe.progress_permille() <= 1000);
    }
    let _ = oobe.summary();
    let _ = oobe.collect_ui_strings();

    // 2. HotswapBootMenu state machine & Collar confirmation invariant.
    let healths = [
        SlotHealth::Healthy,
        SlotHealth::Unverified,
        SlotHealth::Degraded,
        SlotHealth::Failed,
    ];
    let slot_a = BootSlot::new(
        BootSlotId::SlotA,
        "0.9.5-silk",
        "11223344",
        healths[(cur.next_u8() as usize) % healths.len()],
        true,
    );
    let slot_b = BootSlot::new(
        BootSlotId::SlotB,
        "0.9.4-silk",
        "55667788",
        healths[(cur.next_u8() as usize) % healths.len()],
        false,
    );
    let mut menu = HotswapBootMenu::new(slot_a, slot_b, cur.next_u8() % 5);
    let mops = ((cur.next_u8() as usize) % 16) + 1;
    for _ in 0..mops {
        let slot_id = if cur.next_bool() {
            BootSlotId::SlotA
        } else {
            BootSlotId::SlotB
        };
        match cur.next_u8() % 5 {
            0 => {
                let _ = menu.select_rollback(Some("fuzz rollback"));
            }
            1 => menu.cancel_rollback(),
            2 => {
                let _ = menu.record_boot_attempt(slot_id);
            }
            3 => menu.mark_slot_healthy(slot_id),
            _ => {
                let confirmed = cur.next_bool();
                if let Ok(action) = menu.confirm_reboot(confirmed) {
                    if !confirmed {
                        assert!(
                            matches!(action, RebootAction::RequiresCollarConfirmation { .. }),
                            "unconfirmed Reboot must never execute"
                        );
                    }
                }
            }
        }
    }
    let _ = menu.summary();
    let _ = menu.collect_ui_strings();

    // 3. Silk-Shell X9ContinuityBridge state machine.
    let limits = ContinuityLimits {
        max_clipboard_bytes: 1024,
        max_drag_payload_bytes: 2048,
        default_offer_ttl_ms: 5_000,
        rate_window_ms: 1_000,
        max_events_per_window: 8,
        max_pending_offers: 6,
    };
    let mut bridge = X9ContinuityBridge::with_limits(limits);
    let edges = [
        ShellScreenEdge::Left,
        ShellScreenEdge::Right,
        ShellScreenEdge::Top,
        ShellScreenEdge::Bottom,
    ];
    let classes = [
        X9DeviceClass::Desktop,
        X9DeviceClass::Laptop,
        X9DeviceClass::Tablet,
        X9DeviceClass::Phone,
    ];
    let mut now_ms = 1_000u64;
    let bops = ((cur.next_u8() as usize) % 28) + 1;
    for _ in 0..bops {
        now_ms = now_ms.saturating_add((cur.next_u16() as u64) % 4_000);
        match cur.next_u8() % 11 {
            0 => {
                let pid = (cur.next_u8() as u64) % 5;
                let edge = if cur.next_bool() {
                    Some(edges[(cur.next_u8() as usize) % 4])
                } else {
                    None
                };
                let _ = bridge.register_peer(X9Peer::new(
                    pid,
                    &cur.next_safe_ascii(12),
                    classes[(cur.next_u8() as usize) % 4],
                    edge,
                    cur.next_bool(),
                    now_ms,
                ));
            }
            1 => {
                let _ = bridge.set_peer_trusted((cur.next_u8() as u64) % 5, cur.next_bool());
            }
            2 => {
                let _ = bridge.offer_clipboard(
                    (cur.next_u8() as u64) % 5,
                    &cur.next_safe_ascii(16),
                    (cur.next_u16() as u64) % 2048,
                    Some((cur.next_u16() as u64) % 6000),
                    now_ms,
                );
                assert!(bridge.offers().len() <= limits.max_pending_offers);
            }
            3 => {
                let oid = ((cur.next_u8() as u64) % 10) + 1;
                let _ = bridge.consent_prompt_for_offer(oid);
                let _ = bridge.approve_clipboard_offer(oid, now_ms);
            }
            4 => {
                let oid = ((cur.next_u8() as u64) % 10) + 1;
                let _ = bridge.reject_clipboard_offer(oid);
            }
            5 => {
                let _ = bridge.expire_offers(now_ms);
            }
            6 => {
                let _ = bridge.begin_local_drag(
                    &cur.next_safe_ascii(16),
                    (cur.next_u16() as u64) % 3000,
                    cur.next_i16() as i32,
                    cur.next_i16() as i32,
                    now_ms,
                );
            }
            7 => {
                let _ = bridge.cross_screen_edge(edges[(cur.next_u8() as usize) % 4]);
                let _ = bridge.consent_prompt_for_drag();
            }
            8 => {
                let _ = bridge.confirm_edge_handoff(
                    cur.next_bool(),
                    cur.next_i16() as i32,
                    cur.next_i16() as i32,
                );
            }
            9 => {
                let _ = bridge.update_remote_hover(cur.next_i16() as i32, cur.next_i16() as i32);
                let _ = bridge.complete_remote_drop(now_ms);
            }
            _ => {
                let reason = match cur.next_u8() % 5 {
                    0 => DragCancelReason::UserCancelled,
                    1 => DragCancelReason::CollarDenied,
                    2 => DragCancelReason::PeerRevoked,
                    3 => DragCancelReason::PeerDisconnected,
                    _ => DragCancelReason::SizeLimitExceeded,
                };
                let _ = bridge.cancel_drag(reason);
                if cur.next_bool() {
                    bridge.reset_drag();
                }
            }
        }
    }
    let _ = bridge.summary();
}

fn fuzz_tether_sxcn_continuity(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. Direct untrusted SXCN v1 & SXP9-encapsulated frame decoding.
    let _ = sxcn_decode_frame(data);
    let _ = decode_sxp_continuity(data);

    // 2. Bounded ContinuitySession pair (initiator + responder) with tight caps.
    let shared_secret = [0x5Au8; 32];
    let mut cfg_a = ContinuityConfig::new(0x1234_5678, 1, [0x11u8; 32], "desk-a", shared_secret);
    cfg_a.max_payload_bytes = 256;
    cfg_a.max_chunk_bytes = 64;
    cfg_a.max_reassembly_memory_bytes = 512;
    cfg_a.max_inflight_transfers = 3;
    cfg_a.max_trusted_peers = 4;

    let mut cfg_b = ContinuityConfig::new(0x1234_5678, 2, [0x22u8; 32], "desk-b", shared_secret);
    cfg_b.max_payload_bytes = 256;
    cfg_b.max_chunk_bytes = 64;
    cfg_b.max_reassembly_memory_bytes = 512;
    cfg_b.max_inflight_transfers = 3;
    cfg_b.max_trusted_peers = 4;

    let mut sess_a = ContinuitySession::new(cfg_a.clone());
    let mut sess_b = ContinuitySession::new(cfg_b.clone());

    // Pair A -> B -> A and grant consent conditionally.
    let mut nonce = [0u8; 32];
    for b in &mut nonce {
        *b = cur.next_u8();
    }
    if let Ok(challenge_wire) = sess_a.initiate_pairing(2, nonce) {
        let _ = sess_b.receive_wire_frame(&challenge_wire, 100);
        while let Some(resp_wire) = sess_b.poll_tx_frame() {
            let _ = sess_a.receive_wire_frame(&resp_wire, 105);
        }
    }
    let _ = sess_b.grant_consent(1, cur.next_bool(), cur.next_bool());
    let _ = sess_a.grant_consent(2, cur.next_bool(), cur.next_bool());

    // Feed raw fuzzed bytes into receive_wire_frame / receive_sxp_frame.
    let rem = cur.remaining();
    let _ = sess_b.receive_wire_frame(rem, 110);
    let _ = sess_b.receive_sxp_frame(rem, 111);

    // 3. Exercise structured SXCN encode/decode round-trip and session caps.
    let edges = [
        TetherScreenEdge::Left,
        TetherScreenEdge::Right,
        TetherScreenEdge::Top,
        TetherScreenEdge::Bottom,
    ];
    let mut now_ms = 200u64;
    let ops = ((cur.next_u8() as usize) % 16) + 1;
    for i in 0..ops {
        now_ms += 10;
        match cur.next_u8() % 7 {
            0 => {
                let mime = if cur.next_bool() {
                    "text/plain".to_string()
                } else {
                    cur.next_safe_ascii(20)
                };
                let payload = cur.next_bytes(96);
                let _ = sess_a.send_clipboard((i as u64) + 1, &mime, &payload);
            }
            1 => {
                let mime = if cur.next_bool() {
                    "image/png".to_string()
                } else {
                    cur.next_safe_ascii(16)
                };
                let payload = cur.next_bytes(96);
                let _ = sess_a.send_drag_enter(
                    (i as u64) + 1,
                    cur.next_i16() as i32,
                    cur.next_i16() as i32,
                    edges[(cur.next_u8() as usize) % 4],
                    &mime,
                    &cur.next_safe_ascii(16),
                    &payload,
                    cur.next_bool(),
                );
            }
            2 => {
                let _ = sess_a.send_drag_move(
                    (cur.next_u8() as u64 % 4) + 1,
                    cur.next_i16() as i32,
                    cur.next_i16() as i32,
                    cur.next_u16(),
                );
            }
            3 => {
                let _ = sess_a.send_drag_drop(
                    (cur.next_u8() as u64 % 4) + 1,
                    cur.next_i16() as i32,
                    cur.next_i16() as i32,
                    (cur.next_u8() as u64 % 4) + 1,
                    cur.next_bytes(64),
                );
            }
            4 => {
                let _ = sess_a.send_drag_cancel((cur.next_u8() as u64 % 4) + 1, cur.next_u16());
            }
            5 => {
                let frame = ContinuityFrame {
                    session_id: cfg_b.session_id,
                    peer_id: 1,
                    seq: (i as u64) + 100,
                    flags: SxcnFlags(cur.next_u8() & 0x07),
                    message: ContinuityMessage::Reject {
                        ref_seq: cur.next_u64(),
                        code: RejectCode::MimeDisallowed,
                        detail: cur.next_safe_ascii(24),
                    },
                };
                if let Ok(wire) = sxcn_encode_frame(&frame) {
                    let decoded = sxcn_decode_frame(&wire).expect("valid frame must decode");
                    assert_eq!(decoded, frame);
                    let _ = sess_b.receive_frame(decoded, now_ms);
                }
                if let Ok(sxp) = encode_sxp_continuity(i as u32, &frame) {
                    let _ = decode_sxp_continuity(&sxp);
                }
            }
            _ => {
                let _ = compute_collar_proof(
                    &shared_secret,
                    &nonce,
                    cfg_b.session_id,
                    1,
                    &[0x11u8; 32],
                );
                let mut allowlist = MimeAllowlist::standard();
                let m = cur.next_safe_ascii(16);
                let _ = allowlist.allow(&m);
                let _ = allowlist.is_allowed(&m);
                let _ = allowlist.prune(&m);
                let mut reg = TrustedPeerRegistry::new(2);
                let _ = reg.trust_peer(1, [1u8; 32], "p1".to_string(), ContinuityCaps::ALL, now_ms);
                let _ = reg.trust_peer(2, [2u8; 32], "p2".to_string(), ContinuityCaps::ALL, now_ms);
                assert!(reg
                    .trust_peer(3, [3u8; 32], "p3".to_string(), ContinuityCaps::ALL, now_ms)
                    .is_err());
            }
        }

        // Drain A -> B and verify strict session resource caps.
        while let Some(wire) = sess_a.poll_tx_frame() {
            let _ = sess_b.receive_wire_frame(&wire, now_ms);
            assert!(
                sess_b.reassembly_reserved_bytes() <= cfg_b.max_reassembly_memory_bytes,
                "reassembly memory exceeded cap"
            );
            assert!(
                sess_b.inflight_transfer_count() <= cfg_b.max_inflight_transfers,
                "inflight transfer count exceeded cap"
            );
            assert!(
                sess_b.registry().len() <= cfg_b.max_trusted_peers,
                "trusted peer count exceeded cap"
            );
        }
    }
}

fn rect_is_finite(r: Rect) -> bool {
    r.x.is_finite() && r.y.is_finite() && r.w.is_finite() && r.h.is_finite()
}

fn fuzz_weft_motion_and_dnd(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    let policy = if cur.next_bool() {
        MotionPolicy::Full
    } else {
        MotionPolicy::ReducedMotion
    };

    // 1. SpringSpec sanitization on raw/adversarial floats.
    let spec_c = SpringSpec::critically_damped(cur.next_f32_raw(), cur.next_f32_raw());
    let spec_u =
        SpringSpec::under_damped(cur.next_f32_raw(), cur.next_f32_raw(), cur.next_f32_raw());
    assert!(spec_c.damping_ratio().is_finite());
    assert!(spec_u.damping_ratio().is_finite());

    // 2. WindowTransition finite coordinates & ReducedMotion instant settle invariant.
    let target = Rect::new(
        cur.next_f32_finite(-500.0, 2000.0),
        cur.next_f32_finite(-500.0, 2000.0),
        cur.next_f32_finite(1.0, 1920.0),
        cur.next_f32_finite(1.0, 1080.0),
    );
    let dock = Rect::new(
        cur.next_f32_finite(0.0, 1920.0),
        cur.next_f32_finite(0.0, 1080.0),
        48.0,
        48.0,
    );
    let mut win = match cur.next_u8() % 4 {
        0 => WindowTransition::open(target, policy),
        1 => WindowTransition::close(target, policy),
        2 => WindowTransition::minimize_to_dock(target, dock, policy),
        _ => WindowTransition::workspace_slide(target, cur.next_f32_finite(-800.0, 800.0), policy),
    };

    let dt_ms = cur.next_f32_finite(0.1, 64.0);
    let phase = win.advance_ms(dt_ms);
    let pose = win.pose();
    assert!(rect_is_finite(pose.rect));
    assert!(pose.opacity.is_finite() && (0.0..=1.0).contains(&pose.opacity));
    assert!(pose.scale.is_finite() && pose.scale >= 0.0);
    assert!(win.mechanical_energy().is_finite());

    if policy == MotionPolicy::ReducedMotion {
        assert_eq!(
            phase,
            TransitionPhase::Settled,
            "ReducedMotion WindowTransition must settle immediately"
        );
    } else {
        let _ = win.step_240hz();
        win.retarget_rect(dock);
        win.set_policy(MotionPolicy::ReducedMotion);
        assert_eq!(win.advance_ms(1.0), TransitionPhase::Settled);
    }

    // 3. SheetPresenter finite geometry & ReducedMotion instant settle.
    let viewport = Rect::new(0.0, 0.0, 1280.0, 800.0);
    let mut sheet = SheetPresenter::new(
        viewport,
        cur.next_f32_finite(50.0, 800.0),
        cur.next_f32_finite(50.0, 600.0),
        policy,
    )
    .with_depth_effect(
        cur.next_f32_finite(0.0, 1.0),
        cur.next_f32_finite(0.5, 1.0),
        cur.next_f32_finite(0.0, 40.0),
    );
    sheet.present();
    let ev = sheet.advance_ms(dt_ms);
    let sl = sheet.layout();
    assert!(rect_is_finite(sl.sheet_rect));
    assert!(sl.scrim_opacity.is_finite() && sl.parent_scale.is_finite());
    if policy == MotionPolicy::ReducedMotion {
        assert_eq!(ev, SheetEvent::Presented);
        sheet.dismiss();
        assert_eq!(sheet.advance_ms(1.0), SheetEvent::Dismissed);
    } else {
        sheet.dismiss();
        let _ = sheet.step_240hz();
    }

    // 4. ToastStack finite layout & max_visible cap.
    let anchor = match cur.next_u8() % 4 {
        0 => ToastAnchor::TopRight,
        1 => ToastAnchor::BottomRight,
        2 => ToastAnchor::TopCenter,
        _ => ToastAnchor::BottomCenter,
    };
    let mut toasts = ToastStack::new(viewport, anchor, 3, policy);
    let n_push = ((cur.next_u8() as usize) % 6) + 1;
    let mut ids = Vec::new();
    for _ in 0..n_push {
        ids.push(toasts.push(
            cur.next_f32_finite(32.0, 120.0),
            cur.next_f32_finite(100.0, 5000.0),
        ));
    }
    if let Some(&first_id) = ids.first() {
        toasts.set_hovered(first_id, cur.next_bool());
        let _ = toasts.dismiss(first_id);
    }
    let _ = toasts.advance_ms(dt_ms);
    for slot in toasts.layout() {
        assert!(rect_is_finite(slot.rect));
        assert!(slot.opacity.is_finite() && slot.scale.is_finite());
    }

    // 5. DndOverlay hit-testing, ghost card finite coordinates, auto-scroll & ReducedMotion snap-back.
    let zones = [
        DropZone::new(1, Rect::new(0.0, 0.0, 400.0, 400.0), DropEffect::Move)
            .with_accepted_kinds(["text/*"])
            .with_z_index(1),
        DropZone::new(2, Rect::new(200.0, 200.0, 300.0, 300.0), DropEffect::Copy)
            .with_accepted_kinds(["image/*"])
            .with_z_index(2),
        DropZone::new(3, Rect::new(500.0, 100.0, 200.0, 200.0), DropEffect::Forbidden)
            .with_z_index(3),
    ];
    let mut dnd = DndOverlay::new(policy);
    let origin = Rect::new(
        cur.next_f32_finite(0.0, 600.0),
        cur.next_f32_finite(0.0, 600.0),
        120.0,
        48.0,
    );
    let start_pt = Point::new(origin.x + 10.0, origin.y + 10.0);
    let kind = if cur.next_bool() {
        "text/plain"
    } else {
        "image/png"
    };
    dnd.begin_drag(origin, start_pt, kind, (cur.next_u8() as usize) % 120);

    for _ in 0..4 {
        let pt = Point::new(
            cur.next_f32_finite(-50.0, 1300.0),
            cur.next_f32_finite(-50.0, 850.0),
        );
        let _ = dnd.update_pointer(pt, &zones, None);
        let _ = dnd.advance_ms(dt_ms);
        if let Some(card) = dnd.ghost_card() {
            assert!(rect_is_finite(card.rect));
            assert!(card.tilt_deg.is_finite() && card.scale.is_finite());
            if policy == MotionPolicy::ReducedMotion {
                assert_eq!(card.tilt_deg, 0.0);
            }
        }
        let _ = dnd.highlight_ring(&zones);
        let scroll = dnd.auto_scroll(viewport, AutoScrollConfig::default(), dt_ms);
        assert!(scroll.vx.is_finite() && scroll.vy.is_finite());
        assert!(scroll.dx.is_finite() && scroll.dy.is_finite());
    }

    // Also test compute_auto_scroll directly with raw pointer/dt.
    let direct_scroll = compute_auto_scroll(
        Point::new(cur.next_f32_finite(0.0, 1280.0), cur.next_f32_finite(0.0, 800.0)),
        viewport,
        AutoScrollConfig::default(),
        cur.next_f32_raw(),
    );
    assert!(direct_scroll.vx.is_finite() && direct_scroll.vy.is_finite());
    assert!(direct_scroll.dx.is_finite() && direct_scroll.dy.is_finite());

    if cur.next_bool() {
        dnd.cancel_snap_back();
        let snap_ev = dnd.advance_ms(dt_ms);
        if policy == MotionPolicy::ReducedMotion {
            assert_eq!(snap_ev, DndOverlayEvent::SnapBackCompleted);
            assert_eq!(dnd.state(), DndOverlayState::Hidden);
        }
    } else {
        let _ = dnd.commit_drop(&zones, None);
        let _ = dnd.advance_ms(dt_ms);
    }
    dnd.reset();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    match data[0] % 4 {
        0 => fuzz_liquid_glass_and_wallpaper(&data[1..]),
        1 => fuzz_oobe_and_shell_continuity(&data[1..]),
        2 => fuzz_tether_sxcn_continuity(&data[1..]),
        _ => fuzz_weft_motion_and_dnd(&data[1..]),
    }
});
