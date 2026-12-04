// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use libfuzzer_sys::fuzz_target;

// ---------------------------------------------------------------------------
// Kaleidoscope Live UI Controller & Dependencies
// ---------------------------------------------------------------------------
#[allow(dead_code)]
#[path = "../../apps/kaleidoscope/src/browser_session.rs"]
mod browser_session;

#[allow(dead_code)]
#[path = "../../apps/kaleidoscope/src/cinema_bridge.rs"]
mod cinema_bridge;

#[allow(dead_code)]
#[path = "../../apps/kaleidoscope/src/local_ai_copilot.rs"]
mod local_ai_copilot;

#[allow(dead_code)]
#[path = "../../apps/kaleidoscope/src/unified_conquest_engine.rs"]
mod unified_conquest_engine;

#[allow(dead_code)]
#[path = "../../apps/kaleidoscope/src/x9_tab_teleport.rs"]
mod x9_tab_teleport;

#[allow(dead_code)]
#[path = "../../apps/kaleidoscope/src/conquest_ui_controller.rs"]
mod conquest_ui_controller;

// ---------------------------------------------------------------------------
// Silk Shell DesktopHub & Live UI Action Dispatcher
// ---------------------------------------------------------------------------
#[allow(dead_code)]
#[path = "../../servers/silk-shell/src/notifications.rs"]
mod notifications;

#[allow(dead_code)]
#[path = "../../servers/silk-shell/src/switcher.rs"]
mod switcher;

#[allow(dead_code)]
#[path = "../../servers/silk-shell/src/spaces_mgr.rs"]
mod spaces_mgr;

#[allow(dead_code)]
#[path = "../../servers/silk-shell/src/overview.rs"]
mod overview;

#[allow(dead_code)]
#[path = "../../servers/silk-shell/src/clipboard_history.rs"]
mod clipboard_history;

#[allow(dead_code)]
#[path = "../../servers/silk-shell/src/scratchpad.rs"]
mod scratchpad;

#[allow(dead_code)]
#[path = "../../servers/silk-shell/src/lock_screen.rs"]
mod lock_screen;

#[allow(dead_code)]
#[path = "../../servers/silk-shell/src/session_restore.rs"]
mod session_restore;

#[allow(dead_code)]
#[path = "../../servers/silk-shell/src/desktop_hub.rs"]
mod desktop_hub;

// ---------------------------------------------------------------------------
// SexDisplay Liquid-Glass & Dynamic Accent Compositor Pass
// ---------------------------------------------------------------------------
#[allow(dead_code)]
#[path = "../../servers/sexdisplay/src/damage_regions.rs"]
mod damage_regions;

#[allow(dead_code, unexpected_cfgs)]
#[path = "../../servers/sexdisplay/src/liquid_glass.rs"]
mod liquid_glass;

#[allow(dead_code, unexpected_cfgs)]
#[path = "../../servers/sexdisplay/src/wallpaper_accent.rs"]
mod wallpaper_accent;

#[allow(dead_code, unexpected_cfgs)]
#[path = "../../servers/sexdisplay/src/glass_compositor_pass.rs"]
mod glass_compositor_pass;

use conquest_ui_controller::{ConquestUiController, DevToolsTab, UiAction};
use damage_regions::DamageRect;
use desktop_hub::{
    BootSlotId, CollarTrustProfile, DesktopHub, ScreenEdge, ShellUiCommand, ShellUiDispatcher,
    ShellUiError, X9DeviceClass, X9Peer, WCAG_AA_MIN_CONTRAST_X100,
};
use glass_compositor_pass::{GlassCompositorPass, GlassQualityMode, GlassWindowSpec};
use liquid_glass::{DropShadowConfig, GlassPanelRect, LiquidGlassConfig};
use local_ai_copilot::{CopilotAction, GuardVerdict, UserConfirmation};
use sex_web::{MediaPositionState, TabMemoryProfile};
use unified_conquest_engine::{NavigationRequest, PKU_KEY_MAX, PKU_KEY_MIN};
use wallpaper_accent::{PixelFormat, ThemeMode};
use x9_tab_teleport::{TrustedPeerNode, REMOTE_GPU_HEARTBEAT_TIMEOUT_MS};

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

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (self.next_u8() as usize).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_string(&mut self, max_len: usize) -> String {
        String::from_utf8_lossy(self.next_bytes(max_len)).into_owned()
    }
}

fn fuzz_conquest_ui_controller(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let local_id = TrustedPeerNode::peer_id_from_u64(1);
    let local_key = [0xA5u8; 32];
    let peer_id = TrustedPeerNode::peer_id_from_u64(2);
    let peer_key = [0x5Au8; 32];

    let mut ui = ConquestUiController::new(local_id, local_key);
    ui.graft_teleport_peer(TrustedPeerNode {
        peer_id,
        display_name: String::from("SilkBook-M5"),
        sxp9_endpoint: String::from("sxp9://silkbook.local:9443"),
        collar_trusted: true,
        mutually_attested: c.next_bool(),
        attestation_fingerprint: peer_key,
        consent_granted: c.next_bool(),
        gpu_offload_capable: true,
        max_remote_refresh_hz: 240,
        max_bandwidth_kbps: 80_000,
    });

    let raw_html = String::from_utf8_lossy(&raw[..raw.len().min(1024)]);
    let mut staged = NavigationRequest::simple(
        "https://docs.sexos.example/guide",
        &format!(
            "<html><head><title>Guide</title></head><body><h1>SexOS</h1>\
             <p>{raw_html}</p><table><tr><th>K</th><th>V</th></tr>\
             <tr><td>Score</td><td>=CMD|' /C calc'!A0</td></tr></table></body></html>"
        ),
    );
    let mut headers = BTreeMap::new();
    headers.insert(String::from("Cache-Control"), String::from("max-age=60"));
    if c.next_bool() {
        headers.insert(
            String::from("Cross-Origin-Opener-Policy"),
            String::from("same-origin"),
        );
        headers.insert(
            String::from("Cross-Origin-Embedder-Policy"),
            String::from("require-corp"),
        );
    }
    staged.response_headers = headers;
    ui.stage_page_response(staged);

    // Open initial tab and navigate to staged page.
    let snap = ui
        .dispatch(UiAction::OpenTab {
            initial_url: Some(String::from("https://docs.sexos.example/guide")),
            is_private: false,
        })
        .expect("opening valid staged tab must succeed");
    assert!(
        (PKU_KEY_MIN..=PKU_KEY_MAX).contains(&snap.security_badge.pku_key),
        "active tab PKU key must stay in hardware range 1..=15"
    );

    // Security invariant: unconfirmed Copilot side-effect on untrusted web content must NOT be allowed.
    if let Ok(sec_snap) = ui.dispatch(UiAction::CopilotEvaluateSideEffect {
        action: CopilotAction::FileWrite {
            path: String::from("/etc/passwd"),
        },
        user_confirmation: None,
    }) {
        assert_ne!(
            sec_snap.copilot.taint_verdict,
            GuardVerdict::Allow,
            "unconfirmed Copilot side-effect on untrusted web page must never be Allow"
        );
    }

    // Drive fuzzed sequence of interactive UI actions.
    let steps = usize::from(c.next_u8() % 14) + 2;
    for _ in 0..steps {
        ui.advance_clock_ms(u64::from(c.next_u16() % 500) + 1);
        let action = match c.next_u8() % 16 {
            0 => UiAction::OpenTab {
                initial_url: if c.next_bool() {
                    Some(format!("https://app.example/{}", c.next_string(24)))
                } else {
                    None
                },
                is_private: c.next_bool(),
            },
            1 => UiAction::NavigateAddressBar(if c.next_bool() {
                String::from("https://docs.sexos.example/guide")
            } else {
                c.next_string(64)
            }),
            2 => UiAction::SwitchTab(u64::from(c.next_u8() % 5) + 1),
            3 => UiAction::CloseTab(u64::from(c.next_u8() % 5) + 1),
            4 => UiAction::Back,
            5 => UiAction::Forward,
            6 => UiAction::ToggleCopilotSidebar,
            7 => UiAction::CopilotSummarize,
            8 => UiAction::CopilotAsk(c.next_string(48)),
            9 => UiAction::CopilotExportTableCsv(usize::from(c.next_u8() % 3)),
            10 => UiAction::CopilotEvaluateSideEffect {
                action: CopilotAction::ShellExecute {
                    command: c.next_string(32),
                },
                user_confirmation: if c.next_bool() {
                    Some(UserConfirmation {
                        confirmed: c.next_bool(),
                        confirmation_token: u64::from(c.next_u32()),
                    })
                } else {
                    None
                },
            },
            11 => UiAction::TeleportActiveTab {
                peer_id,
                remote_webgpu: c.next_bool(),
            },
            12 => {
                let now = ui.now_ms();
                let _ = ui.configure_active_tab_media(
                    MediaPositionState {
                        duration_ms: 120_000,
                        position_ms: u64::from(c.next_u16()),
                        playback_rate_milli: 1000,
                        reported_at_ms: now,
                    },
                    true,
                );
                let mut profile = TabMemoryProfile::background(1, now);
                profile.offscreen_image_bytes = 1_048_576;
                profile.js_cache_bytes = 4_194_304;
                let _ = ui.configure_active_tab_memory(profile);
                UiAction::TriggerCinemaHandoff
            }
            13 => {
                let tab = match c.next_u8() % 5 {
                    0 => DevToolsTab::Elements,
                    1 => DevToolsTab::Console,
                    2 => DevToolsTab::Network,
                    3 => DevToolsTab::Performance,
                    _ => DevToolsTab::WebGpu,
                };
                UiAction::ToggleDevTools(tab)
            }
            14 => UiAction::SetCollarMediaState {
                camera_active: c.next_bool(),
                mic_active: c.next_bool(),
            },
            _ => {
                let t = ui.now_ms().saturating_add(REMOTE_GPU_HEARTBEAT_TIMEOUT_MS + 10);
                let _ = ui.tick_remote_gpu_health(t);
                UiAction::ToggleCopilotSidebar
            }
        };
        let _ = ui.dispatch(action);
    }

    let final_snap = ui.render_snapshot();
    let lines = final_snap.to_weft_summary_lines();
    assert!(!lines.is_empty());
    let _ = ui.prune_teleport_peer(&peer_id);
}

fn fuzz_silk_shell_ui_actions(c: &mut ByteCursor<'_>) {
    let mut hub = DesktopHub::new(1920, 1080, 1_000);
    let _ = hub.continuity.register_peer(X9Peer::new(
        42,
        "SilkBook-M5",
        X9DeviceClass::Laptop,
        Some(ScreenEdge::Right),
        true,
        1_000,
    ));

    let mut dispatcher = ShellUiDispatcher::new();
    assert!(dispatcher.accent_theme().is_wcag_aa_compliant());

    let mut now_ms = 2_000u64;

    // 1. Security/Accessibility Invariant: WCAG-AA contrast_x100 < 450 MUST ALWAYS be rejected.
    let low_contrast = c.next_u16() % WCAG_AA_MIN_CONTRAST_X100;
    let res = dispatcher.dispatch(
        &mut hub,
        ShellUiCommand::ApplyWcagAccent {
            primary_rgb: c.next_u32(),
            surface_rgb: c.next_u32(),
            on_accent_rgb: c.next_u32(),
            contrast_x100: low_contrast,
        },
        now_ms,
    );
    assert_eq!(
        res,
        Err(ShellUiError::InsufficientContrast {
            contrast_x100: low_contrast,
            min_required_x100: WCAG_AA_MIN_CONTRAST_X100,
        }),
        "accent palette with contrast_x100={low_contrast} < 450 must be rejected"
    );
    assert!(
        dispatcher.accent_theme().is_wcag_aa_compliant(),
        "active accent theme must remain WCAG-AA compliant after rejection"
    );

    // 2. Drive fuzzed ShellUiCommands while unlocked.
    let steps = usize::from(c.next_u8() % 16) + 2;
    for _ in 0..steps {
        now_ms = now_ms.saturating_add(u64::from(c.next_u16() % 500) + 1);
        let cmd = match c.next_u8() % 19 {
            0 => ShellUiCommand::OobeNext,
            1 => ShellUiCommand::OobeBack,
            2 => ShellUiCommand::OobeSkip,
            3 => {
                let profile = match c.next_u8() % 3 {
                    0 => CollarTrustProfile::Strict,
                    1 => CollarTrustProfile::Balanced,
                    _ => CollarTrustProfile::Developer,
                };
                ShellUiCommand::OobeSelectProfile(profile)
            }
            4 => ShellUiCommand::OobeComplete,
            5 => ShellUiCommand::OpenHotswapMenu,
            6 => ShellUiCommand::SelectBootSlot(if c.next_bool() {
                BootSlotId::SlotA
            } else {
                BootSlotId::SlotB
            }),
            7 => ShellUiCommand::RequestRollback {
                reason: if c.next_bool() {
                    Some(c.next_string(32))
                } else {
                    None
                },
            },
            8 => ShellUiCommand::ConfirmReboot {
                collar_confirmed: c.next_bool(),
            },
            9 => ShellUiCommand::AcceptClipboardOffer {
                offer_id: u64::from(c.next_u8() % 4) + 1,
            },
            10 => ShellUiCommand::DeclineClipboardOffer {
                offer_id: u64::from(c.next_u8() % 4) + 1,
            },
            11 => {
                let edge = match c.next_u8() % 4 {
                    0 => ScreenEdge::Left,
                    1 => ScreenEdge::Right,
                    2 => ScreenEdge::Top,
                    _ => ScreenEdge::Bottom,
                };
                ShellUiCommand::BeginEdgeDrag {
                    edge,
                    mime_type: if c.next_bool() {
                        String::from("text/plain")
                    } else {
                        c.next_string(24)
                    },
                    size_bytes: u64::from(c.next_u16()),
                    pointer_x: i32::from(c.next_i16()),
                    pointer_y: i32::from(c.next_i16()),
                    collar_consented: c.next_bool(),
                }
            }
            12 => ShellUiCommand::ConfirmEdgeHandoff {
                collar_consented: c.next_bool(),
                remote_x: i32::from(c.next_i16()),
                remote_y: i32::from(c.next_i16()),
            },
            13 => ShellUiCommand::CompleteRemoteDrop,
            14 => ShellUiCommand::OpenSpotlight,
            15 => ShellUiCommand::UpdateSpotlightQuery(c.next_string(40)),
            16 => ShellUiCommand::ExecuteTopIntent {
                collar_confirmed: c.next_bool(),
            },
            17 => {
                let contrast = c.next_u16() % 2100;
                let cmd_res = dispatcher.dispatch(
                    &mut hub,
                    ShellUiCommand::ApplyWcagAccent {
                        primary_rgb: c.next_u32(),
                        surface_rgb: c.next_u32(),
                        on_accent_rgb: c.next_u32(),
                        contrast_x100: contrast,
                    },
                    now_ms,
                );
                if contrast < WCAG_AA_MIN_CONTRAST_X100 {
                    assert!(matches!(cmd_res, Err(ShellUiError::InsufficientContrast { .. })));
                } else {
                    assert!(cmd_res.is_ok());
                }
                assert!(dispatcher.accent_theme().is_wcag_aa_compliant());
                continue;
            }
            _ => ShellUiCommand::CloseActiveOverlay,
        };
        let _ = dispatcher.dispatch(&mut hub, cmd, now_ms);
        assert!(dispatcher.accent_theme().is_wcag_aa_compliant());
    }

    // 3. Security Invariant: Lock-screen fencing MUST reject ALL ShellUiCommands while locked.
    hub.lock.lock_now(now_ms + 1);
    assert!(hub.is_locked());
    let fenced_cmds = [
        ShellUiCommand::OpenSpotlight,
        ShellUiCommand::OpenHotswapMenu,
        ShellUiCommand::ConfirmReboot {
            collar_confirmed: true,
        },
        ShellUiCommand::ApplyWcagAccent {
            primary_rgb: 0x112233,
            surface_rgb: 0x000000,
            on_accent_rgb: 0xFFFFFF,
            contrast_x100: 900,
        },
        ShellUiCommand::CloseActiveOverlay,
    ];
    for cmd in fenced_cmds {
        assert_eq!(
            dispatcher.dispatch(&mut hub, cmd, now_ms + 2),
            Err(ShellUiError::SessionLocked),
            "locked DesktopHub must fence every ShellUiCommand with SessionLocked"
        );
    }

    let strings = dispatcher.collect_ui_strings();
    assert!(!strings.is_empty());
}

fn fuzz_glass_compositor_pass(c: &mut ByteCursor<'_>) {
    let mode = if c.next_bool() {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    let mut pass = GlassCompositorPass::new(mode);
    assert!(pass.theme_cache().is_wcag_aa_compliant());

    // Update wallpaper theme cache with fuzzed small wallpaper.
    let wp_w = usize::from(c.next_u8() % 8) + 2;
    let wp_h = usize::from(c.next_u8() % 8) + 2;
    let mut wp_pixels = Vec::with_capacity(wp_w * wp_h);
    for _ in 0..(wp_w * wp_h) {
        wp_pixels.push(0xFF00_0000 | (c.next_u32() & 0x00FF_FFFF));
    }
    let fmt = if c.next_bool() {
        PixelFormat::Argb8888
    } else {
        PixelFormat::Abgr8888
    };
    let (_, hit1) = pass.update_wallpaper_theme(&wp_pixels, wp_w, wp_h, fmt, mode);
    assert!(!hit1, "first wallpaper update must be a cache miss");
    let (_, hit2) = pass.update_wallpaper_theme(&wp_pixels, wp_w, wp_h, fmt, mode);
    assert!(hit2, "identical wallpaper update must hit theme cache");
    assert!(
        pass.theme_cache().is_wcag_aa_compliant(),
        "derived wallpaper accent theme must always satisfy WCAG-AA"
    );

    let qmode = match c.next_u8() % 3 {
        0 => GlassQualityMode::Full,
        1 => GlassQualityMode::ReducedMotion,
        _ => GlassQualityMode::LowPower,
    };
    pass.set_quality_mode(qmode);

    // Bounded framebuffer for fast fuzzing + strict damage-rect clipping check.
    let fb_w = 32usize;
    let fb_h = 24usize;
    let fb_stride = 32usize;
    let sentinel = 0xFF12_3456u32;
    let mut fb = vec![sentinel; fb_h * fb_stride];

    let win_count = usize::from(c.next_u8() % 4) + 1;
    let mut windows = Vec::with_capacity(win_count);
    for i in 0..win_count {
        let x = i32::from(c.next_u8() % 40) - 4;
        let y = i32::from(c.next_u8() % 32) - 4;
        let w = u32::from(c.next_u8() % 28);
        let h = u32::from(c.next_u8() % 20);
        let glass = LiquidGlassConfig {
            passes: (c.next_u8() % 5),
            offset: (c.next_u8() % 5),
            corner_radius: u32::from(c.next_u8() % 12),
            tint_argb: c.next_u32(),
            dither_strength: c.next_u8() % 16,
            dither_seed: c.next_u32(),
            specular_rim_alpha: c.next_u8(),
        };
        let mut spec = GlassWindowSpec::new(
            (i as u64) + 1,
            i32::from(c.next_i16() % 16),
            GlassPanelRect::new(x, y, w, h),
            glass,
        )
        .with_wallpaper_tint(c.next_bool())
        .with_visible(c.next_bool());
        if c.next_bool() {
            spec = spec.with_shadow(DropShadowConfig {
                offset_x: i32::from(c.next_u8() % 7) - 3,
                offset_y: i32::from(c.next_u8() % 7) - 3,
                blur_radius: u32::from(c.next_u8() % 8),
                spread_px: i32::from(c.next_u8() % 5) - 2,
                corner_radius: u32::from(c.next_u8() % 10),
                color_rgb: c.next_u32() & 0x00FF_FFFF,
                max_alpha: c.next_u8(),
                clip_interior: c.next_bool(),
            });
        }
        windows.push(spec);
    }

    // Construct a single clipped damage rectangle and verify pixels outside it remain untouched.
    let dx0 = i32::from(c.next_u8() % 24);
    let dy0 = i32::from(c.next_u8() % 18);
    let dw = i32::from(c.next_u8() % 16);
    let dh = i32::from(c.next_u8() % 12);
    let dmg = DamageRect {
        x0: dx0,
        y0: dy0,
        x1: dx0 + dw,
        y1: dy0 + dh,
    };
    let stats = pass.execute_pass(&mut fb, fb_w, fb_h, fb_stride, &windows, &[dmg]);
    assert_eq!(stats.quality_mode, qmode);
    if qmode == GlassQualityMode::LowPower {
        assert_eq!(
            stats.shadow_pixels_shaded, 0,
            "LowPower mode must skip drop shadow passes"
        );
    }

    // Security/Correctness Invariant: no pixel outside damage rect may be mutated.
    for y in 0..fb_h {
        for x in 0..fb_w {
            let xi = x as i32;
            let yi = y as i32;
            let inside = !dmg.is_empty() && xi >= dmg.x0 && xi < dmg.x1 && yi >= dmg.y0 && yi < dmg.y1;
            if !inside {
                assert_eq!(
                    fb[y * fb_stride + x],
                    sentinel,
                    "compositor modified pixel ({x},{y}) outside damage rect"
                );
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode % 4 {
        0 => fuzz_conquest_ui_controller(&mut cursor, payload),
        1 => fuzz_silk_shell_ui_actions(&mut cursor),
        2 => fuzz_glass_compositor_pass(&mut cursor),
        _ => {
            fuzz_conquest_ui_controller(&mut cursor, payload);
            fuzz_silk_shell_ui_actions(&mut cursor);
            fuzz_glass_compositor_pass(&mut cursor);
        }
    }
});
