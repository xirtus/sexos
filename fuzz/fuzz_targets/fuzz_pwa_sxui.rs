// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_web::pwa_manifest::{
    evaluate_installability, evaluate_installability_with_registry, extract_origin, is_in_scope,
    is_secure_context, parse_css_color, resolve_scope, resolve_start_url, resolve_url,
    select_best_icon, DisplayMode, DisplayOverride, IconPurpose, WebAppManifest,
    MIN_INSTALLABLE_ICON_PX,
};
use sex_web::service_worker::ServiceWorkerRegistry;
use sex_web::sxui_bridge::{
    contrasting_foreground, derive_pwa_app_id, CollarCapabilityProfile, NotificationPermission,
    SxuiAppBridge, SxuiChromeStyle,
};

const MAX_INPUT_LEN: usize = 4096;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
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

    fn next_u16(&mut self) -> u16 {
        let lo = self.next_u8() as u16;
        let hi = self.next_u8() as u16;
        lo | (hi << 8)
    }

    fn next_u32(&mut self) -> u32 {
        let b0 = self.next_u8() as u32;
        let b1 = self.next_u8() as u32;
        let b2 = self.next_u8() as u32;
        let b3 = self.next_u8() as u32;
        b0 | (b1 << 8) | (b2 << 16) | (b3 << 24)
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_str(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len + 1);
        let take = len.min(self.remaining());
        let slice = &self.data[self.pos..self.pos + take];
        self.pos += take;
        String::from_utf8_lossy(slice).into_owned()
    }

    fn rest_str(&mut self) -> String {
        let slice = &self.data[self.pos..];
        self.pos = self.data.len();
        String::from_utf8_lossy(slice).into_owned()
    }
}

fn pick_origin(sel: u8) -> &'static str {
    match sel % 6 {
        0 => "https://app.sexos.dev",
        1 => "https://chat.sexos.dev:8443",
        2 => "http://localhost:3000",
        3 => "http://127.0.0.1:8080",
        4 => "http://insecure.example.com",
        _ => "https://[::1]:443",
    }
}

fn pick_dpi_scale(sel: u8) -> f32 {
    match sel % 9 {
        0 => 1.0,
        1 => 1.5,
        2 => 2.0,
        3 => 3.0,
        4 => 0.5,
        5 => 0.0,
        6 => -1.0,
        7 => f32::NAN,
        _ => f32::INFINITY,
    }
}

fn pick_purpose(sel: u8) -> Option<IconPurpose> {
    match sel % 4 {
        0 => None,
        1 => Some(IconPurpose::Any),
        2 => Some(IconPurpose::Maskable),
        _ => Some(IconPurpose::Monochrome),
    }
}

fn pick_permission(sel: u8) -> NotificationPermission {
    match sel % 3 {
        0 => NotificationPermission::Default,
        1 => NotificationPermission::Granted,
        _ => NotificationPermission::Denied,
    }
}

fn exercise_manifest(
    manifest: &WebAppManifest,
    manifest_url: &str,
    document_url: &str,
    cur: &mut ByteCursor<'_>,
) {
    let _ = manifest.title();
    let _ = manifest.label();
    let eff = manifest.effective_display();
    let _ = eff.as_str();
    let _ = eff.is_app_mode();
    let _ = manifest.theme_color_argb();
    let _ = manifest.background_color_argb();
    let _ = manifest.has_icon_at_least(MIN_INSTALLABLE_ICON_PX);
    let _ = manifest.has_icon_at_least(cur.next_u16() as u32);

    let target_px = (cur.next_u16() as u32) % 1024;
    let dpi = pick_dpi_scale(cur.next_u8());
    let purpose = pick_purpose(cur.next_u8());
    let _ = select_best_icon(&manifest.icons, target_px, dpi, purpose);
    let _ = select_best_icon(&manifest.icons, 192, 2.0, None);

    if let Ok(start_url) = resolve_start_url(manifest, manifest_url, document_url) {
        let _ = extract_origin(&start_url);
        if let Ok(scope) = resolve_scope(manifest, manifest_url, &start_url) {
            let _ = is_in_scope(&scope, &start_url);
            let _ = is_in_scope(&scope, document_url);
            let cand = cur.next_str(64);
            let _ = is_in_scope(&scope, &cand);
        }
    }

    let sw_ready = cur.next_bool();
    let report = evaluate_installability(manifest, manifest_url, document_url, sw_ready);
    let _ = (report.installable, report.issues.len());

    let mut registry = ServiceWorkerRegistry::new();
    let sw_scope = format!("{}/", pick_origin(cur.next_u8()));
    let sw_script = format!("{}/sw.js", pick_origin(cur.next_u8()));
    let _ = registry.register(&sw_scope, &sw_script);
    let _ = evaluate_installability_with_registry(manifest, manifest_url, document_url, &registry);

    let _ = SxuiChromeStyle::from_manifest(manifest);
    if let Ok(desc) = SxuiAppBridge::build_window_descriptor(
        manifest,
        manifest_url,
        document_url,
        target_px.max(16),
        dpi,
    ) {
        let _ = desc.desktop_entry.to_desktop_entry_text();
        let _ = contrasting_foreground(desc.titlebar_accent_color);
        let _ = CollarCapabilityProfile::for_pwa(&desc.app_id, &desc.origin);
    }
}

fn fuzz_raw_manifest(cur: &mut ByteCursor<'_>) {
    let origin = pick_origin(cur.next_u8());
    let manifest_url = format!("{origin}/manifest.webmanifest");
    let document_url = format!("{origin}/app/index.html");
    let raw_json = cur.rest_str();

    if let Ok(manifest) = WebAppManifest::parse(&raw_json) {
        let mut sub_cur = ByteCursor::new(raw_json.as_bytes());
        exercise_manifest(&manifest, &manifest_url, &document_url, &mut sub_cur);
    }
}

fn fuzz_parsers_and_urls(cur: &mut ByteCursor<'_>) {
    for _ in 0..16 {
        if cur.remaining() == 0 {
            break;
        }
        let s1 = cur.next_str(48);
        let s2 = cur.next_str(48);

        let _ = parse_css_color(&s1);
        let _ = DisplayMode::parse(&s1).map(|m| (m.as_str(), m.is_app_mode()));
        let _ = DisplayOverride::parse(&s1).map(DisplayOverride::to_display_mode);
        let _ = IconPurpose::parse(&s1);

        let _ = resolve_url(&s1, &s2);
        let _ = extract_origin(&s1);
        let _ = is_in_scope(&s1, &s2);
        let _ = is_secure_context(&s1);
        let _ = derive_pwa_app_id(&s1);
        let _ = contrasting_foreground(cur.next_u32());
    }
}

fn synthesize_manifest_json(cur: &mut ByteCursor<'_>) -> String {
    let display = match cur.next_u8() % 5 {
        0 => "standalone",
        1 => "fullscreen",
        2 => "minimal-ui",
        3 => "browser",
        _ => "unknown-mode",
    };
    let override_token = match cur.next_u8() % 4 {
        0 => "window-controls-overlay",
        1 => "borderless",
        2 => "tabbed",
        _ => "standalone",
    };
    let theme = match cur.next_u8() % 5 {
        0 => "#0F172A",
        1 => "#F8FAFC",
        2 => "rgb(12, 34, 56)",
        3 => "rgba(255, 128, 0, 0.5)",
        _ => "teal",
    };
    let scope = match cur.next_u8() % 3 {
        0 => "/app/",
        1 => "/",
        _ => "/other/",
    };
    let start_url = match cur.next_u8() % 3 {
        0 => "/app/index.html",
        1 => "/",
        _ => "https://evil.example.com/escape",
    };
    let id = match cur.next_u8() % 3 {
        0 => "/app",
        1 => "/chat",
        _ => "/notes",
    };
    format!(
        r##"{{"name":"Fuzz App","short_name":"Fuzz","id":"{id}","description":"Fuzzed PWA","start_url":"{start_url}","scope":"{scope}","display":"{display}","display_override":["{override_token}"],"theme_color":"{theme}","background_color":"#121216","icons":[{{"src":"/icon-192.png","sizes":"192x192","type":"image/png","purpose":"any"}},{{"src":"/icon-512.png","sizes":"512x512","type":"image/png","purpose":"maskable"}},{{"src":"/icon.svg","sizes":"any","type":"image/svg+xml"}}],"shortcuts":[{{"name":"Open","url":"/app/open"}},{{"name":"Escape","url":"https://evil.example.com/"}}]}}"##
    )
}

fn fuzz_sxui_bridge_lifecycle(cur: &mut ByteCursor<'_>) {
    let cap = (cur.next_u8() as usize) % 16;
    let mut bridge = if cap == 0 {
        SxuiAppBridge::new()
    } else {
        SxuiAppBridge::with_queue_capacity(cap)
    };

    let mut installed_ids: Vec<String> = Vec::new();
    let origin = pick_origin(cur.next_u8());
    let manifest_url = format!("{origin}/manifest.json");
    let document_url = format!("{origin}/app/index.html");

    // Seed with 1-2 manifests (either raw slice or synthesized).
    for _ in 0..2 {
        let json = if cur.next_bool() {
            synthesize_manifest_json(cur)
        } else {
            cur.next_str(240)
        };
        if let Ok(manifest) = WebAppManifest::parse(&json) {
            let target_px = ((cur.next_u8() as u32) % 256).max(16);
            let dpi = pick_dpi_scale(cur.next_u8());
            if let Ok(app_id) = bridge.install_from_manifest(
                &manifest,
                &manifest_url,
                &document_url,
                target_px,
                dpi,
            ) {
                installed_ids.push(app_id);
            }
        }
    }

    let ops = (cur.next_u8() as usize % 48).max(1);
    for step in 0..ops {
        if cur.remaining() == 0 {
            break;
        }
        let op = cur.next_u8() % 11;
        let fallback_id = cur.next_str(24);
        let app_id: &str = if !installed_ids.is_empty() && cur.next_bool() {
            &installed_ids[step % installed_ids.len()]
        } else {
            &fallback_id
        };

        match op {
            0 => {
                // Install another synthesized app
                if installed_ids.len() < 8 {
                    let json = synthesize_manifest_json(cur);
                    if let Ok(m) = WebAppManifest::parse(&json) {
                        let o = pick_origin(cur.next_u8());
                        let m_url = format!("{o}/manifest.json");
                        let d_url = format!("{o}/app/index.html");
                        if let Ok(desc) = SxuiAppBridge::build_window_descriptor(
                            &m,
                            &m_url,
                            &d_url,
                            128,
                            pick_dpi_scale(cur.next_u8()),
                        ) {
                            let _ = desc.desktop_entry.to_desktop_entry_text();
                            if let Ok(id) = bridge.install_app(desc) {
                                installed_ids.push(id);
                            }
                        }
                    }
                }
            }
            1 => {
                // Navigation scope routing
                let nav_url = if cur.next_bool() {
                    format!("{origin}/app/page/{}", cur.next_u8())
                } else {
                    cur.next_str(48)
                };
                let _ = bridge.should_open_in_app_window(app_id, &nav_url);
            }
            2 => {
                // Set badge
                let count = if cur.next_bool() {
                    Some(cur.next_u16() as u32)
                } else {
                    None
                };
                let _ = bridge.set_badge(app_id, count);
                let _ = bridge.badge_count(app_id);
            }
            3 => {
                // Clear badge
                let _ = bridge.clear_badge(app_id);
            }
            4 => {
                // Set notification permission
                let perm = pick_permission(cur.next_u8());
                let _ = bridge.set_notification_permission(app_id, perm);
                let _ = bridge.notification_permission(app_id);
            }
            5 => {
                // Enqueue notification
                let title = cur.next_str(24);
                let body = cur.next_str(48);
                let tag_owned = if cur.next_bool() {
                    Some(cur.next_str(12))
                } else {
                    None
                };
                let action_owned = match cur.next_u8() % 3 {
                    0 => None,
                    1 => Some(format!("{origin}/app/item/{}", cur.next_u8())),
                    _ => Some(cur.next_str(40)),
                };
                let silent = cur.next_bool();
                let ts = cur.next_u32() as u64;
                let _ = bridge.enqueue_notification(
                    app_id,
                    &title,
                    &body,
                    tag_owned.as_deref(),
                    action_owned.as_deref(),
                    silent,
                    ts,
                );
            }
            6 => {
                let _ = bridge.pending_notification_count();
                let _ = bridge.pop_notification();
            }
            7 => {
                let drained = bridge.drain_notifications();
                let _ = drained.len();
            }
            8 => {
                let _ = bridge.get_app(app_id);
                let _ = bridge.installed_apps().len();
            }
            9 => {
                let _ = bridge.uninstall_app(app_id);
            }
            _ => {
                // Re-parse color and check contrast
                let raw_color = cur.next_str(24);
                if let Some(argb) = parse_css_color(&raw_color) {
                    let _ = contrasting_foreground(argb);
                }
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }
    let bounded = &data[..data.len().min(MAX_INPUT_LEN)];
    let mut cur = ByteCursor::new(bounded);
    let mode = cur.next_u8() % 4;
    match mode {
        0 => fuzz_raw_manifest(&mut cur),
        1 => fuzz_parsers_and_urls(&mut cur),
        2 => fuzz_sxui_bridge_lifecycle(&mut cur),
        _ => {
            fuzz_parsers_and_urls(&mut cur);
            let mut cur2 = ByteCursor::new(bounded);
            let _ = cur2.next_u8();
            fuzz_sxui_bridge_lifecycle(&mut cur2);
        }
    }
});
