//! Top-bar (SilkBar) panel pixel rendering, status indicators, and civil clock formatting.
//!
//! Extracted from `main.rs` as part of the Wave 8 Display slimming pass.
//! Zero behavior change: pure panel rendering over borrowed `SilkBar` and `scene::SceneSnapshot`.

use super::*;

/// Resolves the live macOS Noir accent for SilkBar pills and indicators: honors explicit
/// custom Settings accents, otherwise maps `bar.phase1.accent_tint_idx` across the four
/// curated Noir Accent Tints (Crimson, Graphite, Noir Lavender, Ice Cyan).
#[inline]
pub(crate) fn noir_bar_accent(bar: &SilkBar, scene: &scene::SceneSnapshot) -> u32 {
    if scene.tokens.mode_id == chrome_candy::MODE_HIGH_CONTRAST {
        return scene.tokens.bar.active;
    }
    if desk_theme::current().accent == sex_theme::DEFAULT_ACCENT {
        chrome_candy::noir_accent(bar.phase1.accent_tint_idx)
    } else {
        scene.tokens.bar.active
    }
}

/// Smooth macOS Noir Obsidian / Light Pearl SilkBar background with frosted rounded pills around
/// the launcher, active window badge, workspace strip, status cluster, and clock.
pub(crate) fn bar_pill_bg(x: usize, y: usize, bar: &SilkBar, scene: &scene::SceneSnapshot) -> u32 {
    let body = bar_body(x, y, scene);
    let scale = scene.metrics.scale().max(1) as usize;
    let mode_id = scene.tokens.mode_id;
    let accent_rgb = noir_bar_accent(bar, scene);

    // 1. Launcher pill.
    let launch = &bar.layout[ModuleSlot::Launcher as usize];
    if launch.w > 0 && in_rect(x, y, launch.x, launch.y, launch.w, launch.h) {
        return chrome_candy::candy_pill_pixel_tinted(
            x, y, launch.x, launch.y, launch.w, launch.h, scale, mode_id, false, accent_rgb, body,
        );
    }

    // 2. Active window badge pill (focused window title or panel notice + app dot)
    //    followed by macOS/KDE-style top-bar menu triggers (File, Edit, View, Window).
    let ws0 = &bar.layout[ModuleSlot::Workspace0 as usize];
    if bar.layout[ModuleSlot::Workspace1 as usize].w > 0 && ws0.w > 0 {
        let notice = unsafe { &*core::ptr::addr_of!(PANEL_NOTICE) };
        let title_opt = if notice.len > 0 {
            Some((notice.as_bytes(), true))
        } else {
            surface_title(scene.focus).map(|t| (t, false))
        };
        let mut app_pill_right = 110 * scale;
        if let Some((text, is_notice)) = title_opt {
            let max_end = ws0.x.saturating_sub(10 * scale).min(128 * scale);
            let bx = 34 * scale;
            let text_w = glyphs::ui_width(text, scale as u32).unwrap_or(text.len() * 7 * scale);
            let right = (52 * scale + text_w + 8 * scale).min(max_end);
            app_pill_right = right;
            if right > bx + 8 * scale && in_rect(x, y, bx, ws0.y, right - bx, ws0.h) {
                return chrome_candy::candy_pill_pixel_tinted(
                    x, y, bx, ws0.y, right - bx, ws0.h, scale, mode_id, is_notice, accent_rgb, body,
                );
            }
        }
        let open_kind = silkbar_menus::active_kind();
        let bar_h = scene.metrics.bar() as usize;
        for (trig, r) in sex_pdx::silkbar_menus::top_bar_menu_rects(bar_h, scale as u32, app_pill_right, ws0.x) {
            if r.2 > 0 && in_rect(x, y, r.0, r.1, r.2, r.3) {
                let active = open_kind == Some(trig.menu_kind());
                if active {
                    return chrome_candy::candy_pill_pixel_tinted(
                        x, y, r.0, r.1, r.2, r.3, scale, mode_id, true, accent_rgb, body,
                    );
                }
            }
        }
    }

    // 3. Workspace cluster pill (unified frosted obsidian capsule behind workspace dots).
    if ws0.w > 0 {
        let ws_last = if bar.layout[ModuleSlot::Workspace1 as usize].w > 0 {
            &bar.layout[ModuleSlot::Workspace8 as usize]
        } else {
            ws0
        };
        let pad = 4 * scale;
        let bx = ws0.x.saturating_sub(pad);
        let bw = (ws_last.x + ws_last.w + pad).saturating_sub(bx);
        if bw > 0 && in_rect(x, y, bx, ws0.y, bw, ws0.h) {
            return chrome_candy::candy_pill_pixel_tinted(
                x, y, bx, ws0.y, bw, ws0.h, scale, mode_id, false, accent_rgb, body,
            );
        }
    }

    // 4. Right-side status cluster pill (battery text + Wi-Fi/Net, Volume, Battery, Bell).
    let chip0 = &bar.layout[ModuleSlot::Chip0 as usize];
    let bell = &bar.layout[ModuleSlot::Bell as usize];
    let clock = &bar.layout[ModuleSlot::Clock as usize];
    if chip0.w > 0 && bell.w > 0 {
        let (_, batt_n, batt_w) = unsafe { *core::ptr::addr_of!(PANEL_BATTERY) };
        let left = status_left(bar);
        let bx = if batt_n > 0 {
            left.saturating_sub(10 * scale).saturating_sub(batt_w).saturating_sub(6 * scale)
        } else {
            left.saturating_sub(4 * scale)
        };
        let raw_right = bell.x + bell.w + 3 * scale;
        let right = if clock.w > 0 {
            raw_right.min(clock.x.saturating_sub(2 * scale))
        } else {
            raw_right
        };
        if right > bx && in_rect(x, y, bx, chip0.y, right - bx, chip0.h) {
            return chrome_candy::candy_pill_pixel_tinted(
                x, y, bx, chip0.y, right - bx, chip0.h, scale, mode_id, false, accent_rgb, body,
            );
        }
    }

    // 5. Clock pill (soft accent-kissed frosted Noir pill).
    if clock.w > 0 && in_rect(x, y, clock.x, clock.y, clock.w, clock.h) {
        return chrome_candy::candy_pill_pixel_tinted(
            x, y, clock.x, clock.y, clock.w, clock.h, scale, mode_id, true, accent_rgb, body,
        );
    }

    // 6. Top-right Parked App Badges & Open/Background Switcher Pill.
    if let Some(c) = bg_apps::bar_bg_at(x, y, bar, scene, body) {
        return c;
    }

    body
}

pub(crate) fn bar_slot_bg(x: usize, y: usize, slot_idx: usize, b: &silkbar_model::LayoutBox, bar: &SilkBar, scene: &scene::SceneSnapshot) -> u32 {
    let body = bar_pill_bg(x, y, bar, scene);
    if slot_idx >= silkbar_anim::SLOT_COUNT || b.w == 0 { return body; }
    let anim = unsafe { (*core::ptr::addr_of!(SILKBAR_ANIM)).snapshot() };
    let bar_accent = noir_bar_accent(bar, scene);
    silkbar_anim::slot_capsule_pixel(
        x, y, b.x, b.y, b.w, b.h,
        scene.metrics.scale() as usize,
        scene.tokens.mode_id,
        bar_accent,
        anim.hover_alpha[slot_idx],
        anim.active_alpha[slot_idx],
        anim.press_slot == Some(slot_idx as u8),
        body,
    )
}

pub(crate) fn workspace_color(x:usize,y:usize,bar:&SilkBar,scene: &scene::SceneSnapshot)->Option<u32>{
    let anim = unsafe { (*core::ptr::addr_of!(SILKBAR_ANIM)).snapshot() };
    let bar_accent = noir_bar_accent(bar, scene);
    for i in 0..silkbar_model::WORKSPACE_COUNT {
        let slot_idx = 1 + i;
        let b=&bar.layout[slot_idx];
        if b.w==0||!in_rect(x,y,b.x,b.y,b.w,b.h){continue;}
        let scale=scene.metrics.scale()as usize;
        let bg = bar_slot_bg(x, y, slot_idx, b, bar, scene);
        if i==0&&bar.layout[ModuleSlot::Workspace1 as usize].w==0 {
            let left=b.x+(b.w-10*scale)/2;let top=b.y+(b.h-10*scale)/2;
            if in_rect(x,y,left,top,10*scale,10*scale)
                &&((x-left)/scale)%4<2&&((y-top)/scale)%4<2{return Some(bar_accent);}
            return Some(bg);
        }
        let expand = if bar.workspaces[i].active { anim.ws_expand[i].max(1) } else { anim.ws_expand[i] };
        let pill = silkbar_anim::animated_workspace_pill_pixel(
            x, y, b.x, b.y, b.w, b.h, scale,
            expand, anim.hover_alpha[slot_idx], bar.workspaces[i].urgent,
            bar_accent, scene.tokens.bar.muted, scene.tokens.bar.urgent,
            bg,
        );
        return Some(pill.unwrap_or(bg));
    }
    None
}
/// The Bluetooth icon's chip (left of the network chip), while the Shell says to show it.
pub(crate) fn bluetooth_chip(bar:&SilkBar)->Option<(usize,usize,usize,usize)>{
    if unsafe{TRAY_STATUS.bluetooth}==sex_pdx::tray::BT_NONE{return None;}
    let c=&bar.layout[ModuleSlot::Chip0 as usize];
    (c.w>0&&c.x>=c.w).then(||sex_pdx::tray::bluetooth_rect((c.x,c.y,c.w,c.h)))
}
/// Where the status pill's left part starts: the Bluetooth chip while it shows.
pub(crate) fn status_left(bar:&SilkBar)->usize{
    bluetooth_chip(bar).map_or(bar.layout[ModuleSlot::Chip0 as usize].x,|r|r.0)
}
/// The tray state the Shell last sent (`sex_pdx::tray`).
pub(crate) static mut TRAY_STATUS: sex_pdx::tray::Status = sex_pdx::tray::Status::UNKNOWN;
pub(crate) static mut TRAY_LABEL: u64 = 0;
pub(crate) static mut TRAY_VIEW: sex_pdx::tray::View = sex_pdx::tray::View { menu: sex_pdx::tray::Menu::None, month_offset: 0 };
/// One tray icon on a 16-unit grid: 0 network, 1 volume, 2 battery.
pub(crate) fn chip_color(x:usize,y:usize,bar:&SilkBar,scene: &scene::SceneSnapshot)->Option<u32>{
    // The Bluetooth icon, one chip left of the network chip, while a controller is there.
    if let Some((bx,by,bw,bh))=bluetooth_chip(bar){
        if in_rect(x,y,bx,by,bw,bh){
            let bg=bar_pill_bg(x,y,bar,scene);
            let size=scene.metrics.px(16)as usize;
            let left=bx+bw.saturating_sub(size)/2;let top=by+bh.saturating_sub(size)/2;
            if !in_rect(x,y,left,top,size,size){ return Some(bg); }
            return Some(tray_icons::at(tray_icons::BLUETOOTH,x-left,y-top,size,unsafe{&*core::ptr::addr_of!(TRAY_STATUS)})
                .map_or(bg, |(c,a)|coverage_blend(desk_theme::tray_ink(c,desk_theme::current()),bg,a)));
        }
    }
    // Tray icons in the three status chips: network, volume, battery.
    for (idx,slot) in [ModuleSlot::Chip0,ModuleSlot::Chip1,ModuleSlot::Chip2].iter().enumerate(){
        let slot_idx = *slot as usize;
        let b = &bar.layout[slot_idx];
        let(cx,cy,cw,ch)=(b.x,b.y,b.w,b.h);
        if cw == 0 || !in_rect(x, y, cx, cy, cw, ch) { continue; }
        let bg = bar_slot_bg(x, y, slot_idx, b, bar, scene);
        if !bar.chips[idx].visible { return Some(bg); }
        let size=scene.metrics.px(16)as usize;
        let left=cx+cw.saturating_sub(size)/2;let top=cy+ch.saturating_sub(size)/2;
        if !in_rect(x,y,left,top,size,size){ return Some(bg); }
        // The SexOS icon set's tray icons, anti-aliased over the animated capsule.
        return Some(tray_icons::at(idx,x-left,y-top,size,unsafe{&*core::ptr::addr_of!(TRAY_STATUS)})
            .map_or(bg, |(c,a)|coverage_blend(desk_theme::tray_ink(c,desk_theme::current()),bg,a)));
    }
    None
}

// ── Phase 5: Pixel Indicators (tiny bounded dots/swatches, y<50) ────────────

/// Surface ID → indicator color mapping for active app dot.
pub(crate) const fn app_indicator_color(sid: u32) -> Option<u32> {
    if let Some(color)=sex_pdx::desktop_style::native_indicator(sid as u64){return Some(color);}
    match sid {
        200 => Some(0x00A6E3A1), // Linen  → green
        201 => Some(0x00CBA6F7), // Quil   → mauve
        202 => Some(0x0094E2D5), // Mesh   → teal
        203 => Some(0x00FAB387), // Collar → peach
        204 => Some(0x00F38BA8), // Bell   → red
        153 => Some(0x0089B4FA), // Spindle→ blue
        0   => None,            // no active app
        _   => Some(0x00444444), // unknown → dim gray
    }
}

/// Accent index → RGB color (curated macOS Noir 4-tint palette: Crimson, Graphite, Lavender, IceCyan).
pub(crate) const fn accent_swatch_color(idx: u8) -> u32 {
    chrome_candy::noir_accent(idx)
}

/// Phase 5: active app indicator — 4x4 colored dot near launcher.
/// Position: x=155..159, y=22..25 (right of options dots at x=135).
pub(crate) fn phase5_active_app_at(x:usize,y:usize,bar:&SilkBar,scene: &scene::SceneSnapshot)->Option<u32>{
    if bar.layout[ModuleSlot::Workspace1 as usize].w==0{return None;}
    let scale=scene.metrics.scale()as usize;
    if in_rect(x,y,40*scale,12*scale,4*scale,4*scale){app_indicator_color(scene.focus as u32)}else{None}
}

/// A new notification, shown in the panel in place of the title for a few seconds.
pub(crate) static mut PANEL_NOTICE: sex_pdx::notify::Text = sex_pdx::notify::Text::EMPTY;
pub(crate) static mut PANEL_NOTICE_ASSEMBLER: sex_pdx::notify::Assembler = sex_pdx::notify::Assembler::new();
pub(crate) const PANEL_NOTICE_INK: u32 = 0x00F9E2AF;
/// Panel: the focused window's title, right of the focus dot and left of the
/// workspace dots, like a Waybar or Plasma window title.
pub(crate) const PANEL_TITLE_X: usize = 166;
pub(crate) const PANEL_TITLE_END: usize = silkbar_model::WS_X0 - 16;
pub(crate) fn panel_title_fg_at(x:usize,y:usize,bar:&SilkBar,scene: &scene::SceneSnapshot,background:u32)->Option<u32>{
    let scale=scene.metrics.scale()as usize;
    if bar.layout[ModuleSlot::Workspace1 as usize].w==0{return None;}
    let left=52*scale;let end=bar.layout[ModuleSlot::Workspace0 as usize].x.saturating_sub(12*scale);
    let line_h=glyphs::UI_H*scale;let top=(scene.metrics.bar()as usize).saturating_sub(line_h)/2;
    if x<left||x>=end||y<top||y>=top+line_h{return None;}
    let notice=unsafe{&*core::ptr::addr_of!(PANEL_NOTICE)};
    let text=if notice.len>0{notice.as_bytes()}else{surface_title(scene.focus)?};
    ui_label_at_scaled(text,x-left,y-top,background,scene.metrics.scale())
}

/// Battery in the panel, left of the status chips: "87%  2:05 left", "64%  charging",
/// read from the power sensors (the ACPI service reads the firmware's batteries).
pub(crate) static mut PANEL_BATTERY: ([u8; 24], usize, usize) = ([0; 24], 0, 0);
pub(crate) static mut PANEL_BATTERY_NEXT: u64 = 0;
/// Polls the sensors every two seconds; true when the text changed.
pub(crate) fn panel_battery_poll(scale: u32) -> bool {
    let now = sex_pdx::get_ticks();
    unsafe { if now < PANEL_BATTERY_NEXT { return false; } PANEL_BATTERY_NEXT = now + 2000; }
    let Ok(s) = sex_pdx::power::sensors() else { return false };
    let mut text = [0u8; 24];
    let mut n = 0;
    let mut put = |bytes: &[u8], n: &mut usize| for &b in bytes { if *n < text.len() { text[*n] = b; *n += 1; } };
    if let Some(p) = s.battery_percent {
        let mut digits = [0u8; 3];
        let d = if p >= 100 { digits = *b"100"; 3 } else if p >= 10 { digits[0] = b'0' + p / 10; digits[1] = b'0' + p % 10; 2 } else { digits[0] = b'0' + p; 1 };
        put(&digits[..d], &mut n);
        put(b"%", &mut n);
        if s.charging { put(b"  charging", &mut n); }
        else if let Some(m) = s.battery_minutes.filter(|_| s.on_ac != Some(true)) {
            let (h, m) = ((m / 60).min(99), m % 60);
            put(b"  ", &mut n);
            if h >= 10 { put(&[b'0' + (h / 10) as u8], &mut n); }
            put(&[b'0' + (h % 10) as u8, b':', b'0' + (m / 10) as u8, b'0' + (m % 10) as u8], &mut n);
            put(b" left", &mut n);
        }
    }
    unsafe {
        let old = &mut *core::ptr::addr_of_mut!(PANEL_BATTERY);
        if old.1 == n && old.0[..n] == text[..n] { return false; }
        let width = glyphs::ui_width(&text[..n], scale).unwrap_or(n * 7 * scale as usize);
        *old = (text, n, width);
        sex_pdx::serial_record!("[display.panel.battery] text={} width={}", core::str::from_utf8(&text[..n]).unwrap_or("?"), width);
    }
    true
}
pub(crate) fn panel_battery_at(x: usize, y: usize, bar: &SilkBar, scene: &scene::SceneSnapshot, background: u32) -> Option<u32> {
    let (text, n, width) = unsafe { &*core::ptr::addr_of!(PANEL_BATTERY) };
    if *n == 0 { return None; }
    let scale = scene.metrics.scale() as usize;
    let end = status_left(bar).saturating_sub(10 * scale);
    let left = end.saturating_sub(*width);
    let line_h = glyphs::UI_H * scale;
    let top = (scene.metrics.bar() as usize).saturating_sub(line_h) / 2;
    if x < left || x >= end || y < top || y >= top + line_h { return None; }
    ui_label_at_scaled(&text[..*n], x - left, y - top, background, scene.metrics.scale())
}

pub(crate) fn top_bar_menu_fg_at(x: usize, y: usize, bar: &SilkBar, scene: &scene::SceneSnapshot, background: u32) -> Option<u32> {
    let scale = scene.metrics.scale() as usize;
    let ws0 = &bar.layout[ModuleSlot::Workspace0 as usize];
    if bar.layout[ModuleSlot::Workspace1 as usize].w == 0 || ws0.w == 0 {
        return None;
    }
    let notice = unsafe { &*core::ptr::addr_of!(PANEL_NOTICE) };
    let title_opt = if notice.len > 0 {
        Some(notice.as_bytes())
    } else {
        surface_title(scene.focus)
    };
    let app_pill_right = if let Some(text) = title_opt {
        let max_end = ws0.x.saturating_sub(10 * scale).min(128 * scale);
        let text_w = glyphs::ui_width(text, scale as u32).unwrap_or(text.len() * 7 * scale);
        (52 * scale + text_w + 8 * scale).min(max_end)
    } else {
        110 * scale
    };
    let bar_h = scene.metrics.bar() as usize;
    let line_h = glyphs::UI_H * scale;
    for (trig, r) in sex_pdx::silkbar_menus::top_bar_menu_rects(bar_h, scale as u32, app_pill_right, ws0.x) {
        if r.2 == 0 || !in_rect(x, y, r.0, r.1, r.2, r.3) {
            continue;
        }
        let lbl = trig.label().as_bytes();
        let tw = glyphs::ui_width(lbl, scale as u32).unwrap_or(lbl.len() * 6 * scale);
        let lx = r.0 + r.2.saturating_sub(tw) / 2;
        let ly = r.1 + r.3.saturating_sub(line_h) / 2;
        if x >= lx && x < lx + tw && y >= ly && y < ly + line_h {
            return ui_label_at_scaled(lbl, x - lx, y - ly, background, scene.metrics.scale());
        }
    }
    None
}

/// Same visible top-strip content for full and incremental redraws.
pub(crate) fn top_strip_pixel(x: usize, y: usize, bar: &SilkBar, lines: &[u8;48], scene: &scene::SceneSnapshot) -> u32 {
    let background = bar_color(x, y, bar, scene);
    if let Some(fg) = clock_fg_at_scaled(x,y,bar,lines,background,scene.metrics.scale()) { fg }
    else if let Some(fg) = bell_badge_at_scaled(x,y,bar,background,scene.metrics.scale()) { fg }
    else if let Some(fg) = panel_battery_at(x, y, bar, scene, background) { fg }
    else if let Some(fg) = phase5_active_app_at(x, y, bar, scene) { fg }
    else if let Some(fg) = panel_title_fg_at(x, y, bar, scene, background) { fg }
    else if let Some(fg) = top_bar_menu_fg_at(x, y, bar, scene, background) { fg }
    else if let Some(fg) = bg_apps::bar_fg_at(x, y, bar, scene, background) { fg }
    else if let Some(fg) = phase5_tint_swatch_at(x, y, bar) { fg }
    else if let Some(fg) = phase5_palette_dot_at(x, y, bar) { fg }
    else { background }
}

/// Phase 5: tint/accent swatch — 4x4 colored square near right side.
/// Position: x=1045..1049, y=22..25 (between Bell at x=1020 and Clock at x=1090).
pub(crate) fn phase5_tint_swatch_at(x: usize, y: usize, bar: &SilkBar) -> Option<u32> {
    if !SILKBAR_PHASE5_PIXEL_PROOF_ENABLED { return None; }
    const SX: usize = 1045;
    const SY: usize = 22;
    const SS: usize = 4;
    if x >= SX && x < SX + SS && y >= SY && y < SY + SS {
        Some(accent_swatch_color(bar.phase1.accent_tint_idx))
    } else {
        None
    }
}

/// Phase 5: palette open indicator — 3x3 green/red dot near right side.
/// Green when palette_open=true, dim when closed.
/// Position: x=1060..1063, y=23..26 (right of tint swatch).
pub(crate) fn phase5_palette_dot_at(x: usize, y: usize, bar: &SilkBar) -> Option<u32> {
    if !SILKBAR_PHASE5_PIXEL_PROOF_ENABLED { return None; }
    const PX: usize = 1060;
    const PY: usize = 23;
    const PS: usize = 3;
    if x >= PX && x < PX + PS && y >= PY && y < PY + PS {
        if bar.phase1.palette_open {
            Some(0x0044FF44) // bright green
        } else {
            Some(0x00224422) // dim/dark green
        }
    } else {
        None
    }
}

pub(crate) fn bar_color(x: usize, y: usize, bar: &SilkBar, scene: &scene::SceneSnapshot) -> u32 {
    // Selected-window option indicators (display-only, no action behavior).
    // Rendered as small colored dots between launcher and workspace indicators.
    // Each dot is 3x3 px at a fixed position, colored by option bit.
    // Options dots: only intercept the exact 3×3 pixel positions, fall through
    // for all other x values so workspace indicators, chips, and other bar
    // elements render correctly at the same y range (y=19..22).
    // An early return for the full y-range overrides those modules and creates
    // a visible horizontal strip of wrong color across the bar.
    if SILKBAR_PHASE5_PIXEL_PROOF_ENABLED && bar.selected_options_mask != 0 {
        const OPTIONS_X: usize = 135;
        const OPTIONS_Y: usize = 19;
        const DOT_W: usize = 3;
        const DOT_H: usize = 3;
        const DOT_GAP: usize = 5;
        if y >= OPTIONS_Y && y < OPTIONS_Y + DOT_H {
            for bit in 0..4 {
                let dot_x = OPTIONS_X + bit * DOT_GAP;
                if x >= dot_x && x < dot_x + DOT_W {
                    if (bar.selected_options_mask >> bit) & 1 != 0 {
                        return match bit {
                            0 => 0x00FF4444,
                            1 => 0x0044FF44,
                            2 => 0x00FFCC44,
                            3 => 0x0044CCFF,
                            _ => scene.tokens.bar.panel_fill,
                        };
                    }
                    // Unset bit: fall through to normal module rendering
                }
            }
            // Between dots: fall through to normal module rendering
        }
    }
    // Workspace indicators
    if let Some(c) = workspace_color(x, y, bar, scene) { return c; }
    // Status chip backgrounds
    if let Some(c) = chip_color(x, y, bar, scene) { return c; }
    // Bell indicator (crisp silhouette with notification badge dot over animated capsule)
    let bell_slot = ModuleSlot::Bell as usize;
    let bell_box = &bar.layout[bell_slot];
    if bell_box.w > 0 && in_rect(x, y, bell_box.x, bell_box.y, bell_box.w, bell_box.h) {
        let s = &bar.bell_state;
        let bg = bar_slot_bg(x, y, bell_slot, bell_box, bar, scene);
        if let Some(c) = chrome_candy::bell_icon_pixel(
            x, y, bell_box.x, bell_box.y, bell_box.w, bell_box.h, scene.metrics.scale() as usize,
            s.flags & 1 != 0, s.total_visible, s.redacted_count,
            scene.tokens.bar.text, scene.tokens.bar.muted, bg,
        ) {
            return c;
        }
        return bg;
    }
    // Clock capsule background (clock text renders on top in top_strip_pixel).
    let clock_slot = ModuleSlot::Clock as usize;
    let clock_box = &bar.layout[clock_slot];
    if clock_box.w > 0 && in_rect(x, y, clock_box.x, clock_box.y, clock_box.w, clock_box.h) {
        return bar_slot_bg(x, y, clock_slot, clock_box, bar, scene);
    }
    // Launcher button: sculpted crimson/rose SexOS lips (sex_pdx::brand) over animated capsule.
    let launch_slot = ModuleSlot::Launcher as usize;
    let launch_box = &bar.layout[launch_slot];
    if launch_box.w > 0 && in_rect(x, y, launch_box.x, launch_box.y, launch_box.w, launch_box.h) {
        let body = bar_slot_bg(x, y, launch_slot, launch_box, bar, scene);
        let anim = unsafe { (*core::ptr::addr_of!(SILKBAR_ANIM)).snapshot() };
        let boost = (anim.hover_alpha[launch_slot] as u16 / 2 + anim.active_alpha[launch_slot] as u16 / 2)
            .min(255) as u8;
        let active_tint = anim.hover_alpha[launch_slot] > 0 || anim.active_alpha[launch_slot] > 0;
        let capsule = if active_tint && scene.tokens.mode_id != 2 {
            let wt = ((anim.hover_alpha[launch_slot].max(anim.active_alpha[launch_slot]) as u32) * 52 / 255) as u8;
            chrome_candy::mix_u8(body, 0x00E1_1D48, wt)
        } else {
            body
        };
        return launcher_mark_at(x - launch_box.x, y - launch_box.y, launch_box.w, launch_box.h, boost)
            .map_or(capsule, |(color, cover)| sex_pdx::brand::blend(color, capsule, cover));
    }
    let bg = bar_pill_bg(x, y, bar, scene);
    if let Some(ql) = noir_spaces::quick_layout_bar_pixel(x, y, bar, scene, bg) {
        return ql;
    }
    bg
}

/// The lips in the launcher button, cached for the button's size: 5/6 of its
/// width, centred. (colour, coverage) at a point inside the button.
pub(crate) const LAUNCHER_MARK_CAP: usize = 64;
pub(crate) static mut LAUNCHER_MARK: [u8; LAUNCHER_MARK_CAP * LAUNCHER_MARK_CAP] = [0; LAUNCHER_MARK_CAP * LAUNCHER_MARK_CAP];
pub(crate) static mut LAUNCHER_MARK_KEY: (usize, usize) = (0, 0);
#[allow(static_mut_refs)]
pub(crate) fn launcher_mark_at(x: usize, y: usize, bw: usize, bh: usize, boost: u8) -> Option<(u32, u8)> {
    use sex_pdx::brand;
    let mw = (sex_pdx::brand::fit_width(bw as u32 * 5 / 6, bh as u32) as usize).min(LAUNCHER_MARK_CAP);
    let mh = brand::height_for(mw as u32) as usize;
    if mw < 8 { return None; }
    unsafe {
        if LAUNCHER_MARK_KEY != (bw, bh) {
            for row in 0..mh { brand::coverage_row(mw as u32, row as u32, &mut LAUNCHER_MARK[row * mw..(row + 1) * mw]); }
            LAUNCHER_MARK_KEY = (bw, bh);
        }
        let (left, top) = ((bw - mw) / 2, (bh - mh) / 2);
        if x < left || y < top || x >= left + mw || y >= top + mh { return None; }
        let cover = LAUNCHER_MARK[(y - top) * mw + (x - left)];
        (cover != 0).then(|| (
            brand::color_at_sculpted(brand::Tone::Crimson, (x - left) as u32, (y - top) as u32, mw as u32, mh as u32, boost),
            cover,
        ))
    }
}

/// Modern Apple-style translucent SilkBar glass over the blurred wallpaper,
/// adapting cleanly to Dark, Light, HighContrast, and Reduce-Transparency modes.
pub(crate) fn bar_body(x: usize, y: usize, scene: &scene::SceneSnapshot) -> u32 {
    let fb_w = scene.width as u32;
    let fb_h = scene.height as u32;
    let bar_bottom = scene.metrics.bar() as usize;
    let blurred_wall = if fb_h == 0 {
        scene.tokens.bar.panel_fill
    } else {
        sample_bar_blur_bg_xrgb(x as u32, y as u32, fb_w, fb_h, scene)
    };
    chrome_candy::bar_glass_pixel(
        y,
        bar_bottom,
        blurred_wall,
        scene.tokens.mode_id,
        scene.tokens.bar.panel_fill,
        sex_pdx::desktop_look::reduce_transparency(),
    )
}

/// Gregorian UTC caption derived only from the same accepted whole-second sample.
/// Formatting is not a source query or an authority/range admission decision.
pub(crate) fn civil_clock_date(seconds:u32)->[u8;13]{
    const MONTHS:[[u8;3];12]=[*b"JAN",*b"FEB",*b"MAR",*b"APR",*b"MAY",*b"JUN",*b"JUL",*b"AUG",*b"SEP",*b"OCT",*b"NOV",*b"DEC"];
    let unknown=*b"Date unknown ";
    let Some(date)=sex_time::SexTimestamp::from_unix(seconds as i64,0)
        .and_then(sex_time::Gregorian::from_timestamp) else{return unknown;};
    if !(1..=9999).contains(&date.year){return unknown;}
    let Some(month)=date.month.checked_sub(1).and_then(|m|MONTHS.get(m as usize)) else{return unknown;};
    let mut line=[b' ';13];
    line[0]=b'0'+date.day/10;line[1]=b'0'+date.day%10;
    line[3..6].copy_from_slice(month);
    let year=date.year as u32;
    for(at,divisor)in[(7,1000),(8,100),(9,10),(10,1)]{line[at]=b'0'+(year/divisor%10)as u8;}
    line
}
/// Two padded ASCII rows derived from the accepted sample/state. Renderers
/// snapshot these once per pass, never recompute the calendar per pixel.
pub(crate) fn civil_clock_lines(clock:&silkbar_model::civil_clock::CivilClock)->[[u8;13];2]{
    use silkbar_model::civil_clock::State;
    let mut lines=[[b' ';13];2];
    let (first,second):(&[u8],&[u8])=match clock.state(){
        State::Snapshot=>(b"UTC 00:00:00",b""),
        State::Rollback=>(b"UTC blocked",b"Time blocked"),
        State::Exhausted=>(b"UTC ended",b"Updates ended"),
        State::Unavailable=>(b"UTC unknown",b"Source error"),
        State::Unknown if clock.is_stale()=>(b"UTC stale",b"Sample stale"),
        State::Unknown=>(b"UTC unknown",b"Awaiting UTC"),
    };
    lines[0][..first.len()].copy_from_slice(first);lines[1][..second.len()].copy_from_slice(second);
    if clock.state()==State::Snapshot{
        lines[1]=civil_clock_date(clock.seconds());
        let day=clock.seconds()%86_400;
        for(at,value)in[(4,day/3600),(7,day/60%60),(10,day%60)]{
            lines[0][at]=b'0'+(value/10)as u8;lines[0][at+1]=b'0'+(value%10)as u8;
        }
    }
    lines
}
/// SexTime's own date for the bar: the Maya Long Count of the local day
/// ("13.0.14.2.10"), space padded. Formatting is not a source query.
pub(crate) fn civil_clock_maya(seconds:u32)->[u8;14]{
    let mut line=[b' ';14];
    match sex_time::MayaDate::from_unix_seconds(seconds as i64){
        Some(date)=>{date.write_long_count(&mut line);}
        None=>line[..12].copy_from_slice(b"Date unknown"),
    }
    line
}
/// One real single-line caption per paint pass: 24-hour local time, zone,
/// "28 NOV 2026" and the Maya Long Count "13.0.14.2.10". State
/// remains the admitted civil-clock state; the legacy two-row data formatter
/// is unchanged.
pub(crate) fn civil_clock_caption(clock:&silkbar_model::civil_clock::CivilClock)->[u8;48]{
    let lines=civil_clock_lines(clock);let mut text=[b' ';48];
    if clock.state()==silkbar_model::civil_clock::State::Snapshot {
        // Local time from the same UTC sample, in the zone the Shell gave (UTC by default).
        let (offset,abbr)=sex_time::zone::zone(sex_pdx::clock_zone::zone()).offset_at(clock.seconds() as i64);
        let local=(clock.seconds() as i64+offset as i64).clamp(0,u32::MAX as i64) as u32;
        let day=local%86_400;
        for(at,value)in[(0,day/3600),(3,day/60%60)]{text[at]=b'0'+(value/10)as u8;text[at+1]=b'0'+(value%10)as u8;}
        text[2]=b':';
        let n=abbr.len().min(5);text[6..6+n].copy_from_slice(&abbr.as_bytes()[..n]);text[7+n]=b'|';
        text[9+n..20+n].copy_from_slice(&civil_clock_date(local)[..11]);text[21+n]=b'|';
        text[23+n..37+n].copy_from_slice(&civil_clock_maya(local));
    }else if clock.state()==silkbar_model::civil_clock::State::Unavailable {
        text[..15].copy_from_slice(b"UTC unavailable");
    }else{text[..13].copy_from_slice(&lines[0]);}
    text
}
pub(crate) fn ui_label_at(text:&[u8],x:usize,y:usize,background:u32)->Option<u32>{
    ui_label_at_scaled(text,x,y,background,sex_pdx::desktop_style::ui_scale())
}
pub(crate) fn ui_label_at_scaled(text:&[u8],x:usize,y:usize,background:u32,ui_scale:u32)->Option<u32>{
    let scale=ui_scale;
    let alpha=glyphs::ui_coverage(text,x as i32,y,scale)?;
    (alpha!=0).then(||coverage_blend(sex_pdx::desktop_style::contrast_ink(background),background,alpha))
}
/// Proportional Geist Sans captions in the existing status boxes. The legacy
/// cell renderer is recovery only; ordinary labels keep natural glyph advances.
pub(crate) fn panel_caption_at(text:&[u8],x:usize,y:usize,background:u32)->Option<u32>{
    if y>=glyphs::CAPTION_H{return None;}
    let alpha=match glyphs::caption_coverage(text,x as i32,y){
        Some(alpha)=>alpha,
        None=>{
            let byte=*text.get(x/6)?;let px=x%6;
            if px>=5||y>=7{return None;}
            let glyph=ascii_glyph_index(byte)?;
            if (FONT_ASCII_5X7[glyph][y]>>(4-px))&1!=0{255}else{0}
        }
    };
    (alpha!=0).then(||coverage_blend(sex_pdx::desktop_style::contrast_ink(background),background,alpha))
}
pub(crate) fn civil_clock_fg_at(x:usize,y:usize,bar:&SilkBar,text:&[u8;48],background:u32)->Option<u32>{
    civil_clock_fg_at_scaled(x,y,bar,text,background,sex_pdx::desktop_style::ui_scale())
}
pub(crate) fn civil_clock_fg_at_scaled(x:usize,y:usize,bar:&SilkBar,text:&[u8;48],background:u32,ui_scale:u32)->Option<u32>{
    let(cx,cy,cw,ch)=module_rect(bar,ModuleSlot::Clock);
    let pad=sex_pdx::desktop_style::chrome::Metrics::new(ui_scale).px(4)as usize;
    let top=cy+ch.saturating_sub(glyphs::UI_H*ui_scale as usize)/2;
    if x<cx+pad||x>=cx+cw||y<top||y>=cy+ch{return None;}
    ui_label_at_scaled(text,x-cx-pad,y-top,background,ui_scale)
}
/// One completed-frame observation per changed clock stamp. This is called
/// only after the full/strip framebuffer writes and overlays finish. Accepted
/// protocol updates remain unconfirmed until this path actually runs.
pub(crate) fn civil_clock_drawn(bar:&SilkBar,w:usize,h:usize,path:&str){
    use silkbar_model::civil_clock::State;
    if !bar.civil_enabled{return;}
    let(x,y,cw,ch)=module_rect(bar,ModuleSlot::Clock);
    if x.checked_add(cw).map_or(true,|right|right>w)||y.checked_add(ch).map_or(true,|bottom|bottom>h){return;}
    let clock=&bar.civil_clock;
    let stamp=(clock.sequence(),clock.state(),clock.seconds(),clock.is_stale(),w,h,x,y,cw,ch);
    static mut LAST_CIVIL_DRAW:Option<(u32,State,u32,bool,usize,usize,usize,usize,usize,usize)>=None;
    unsafe{
        if LAST_CIVIL_DRAW==Some(stamp){return;}
        LAST_CIVIL_DRAW=Some(stamp);
    }
    sex_pdx::serial_record!("[display.civil.draw] sequence={} state={:?} seconds={} stale={} pixels=written path={} x={} y={} w={} h={}",clock.sequence(),clock.state(),clock.seconds(),clock.is_stale()as u8,path,x,y,cw,ch);
}
pub(crate) fn clock_fg_at(x: usize, y: usize, bar: &SilkBar, lines: &[u8;48], background: u32) -> Option<u32>{
    clock_fg_at_scaled(x,y,bar,lines,background,sex_pdx::desktop_style::ui_scale())
}
pub(crate) fn clock_fg_at_scaled(x: usize, y: usize, bar: &SilkBar, lines: &[u8;48], background: u32, ui_scale:u32) -> Option<u32>{
    if bar.civil_enabled {return civil_clock_fg_at_scaled(x,y,bar,lines,background,ui_scale);}
    let(cx,cy,cw,ch)=module_rect(bar,ModuleSlot::Clock);
    if x<cx+2||x>=cx+cw||y<cy+1||y>=cy+ch{return None;}
    let mut label=*b"DEMO 00:00:00";
    for(at,value)in[(5,bar.clock_hh),(8,bar.clock_mm),(11,bar.clock_ss)]{
        label[at]=b'0'+value/10;label[at+1]=b'0'+value%10;
    }
    panel_caption_at(&label,x-cx-2,y-cy-1,background)
}

/// Bell count in the existing module: natural 9px Sans digits, centered and clipped.
pub(crate) fn bell_badge_at(x: usize, y: usize, bar: &SilkBar, background: u32) -> Option<u32>{
    bell_badge_at_scaled(x,y,bar,background,sex_pdx::desktop_style::ui_scale())
}
pub(crate) fn bell_badge_at_scaled(x: usize, y: usize, bar: &SilkBar, background: u32, ui_scale:u32) -> Option<u32>{
    let n=bar.bell_state.total_visible;
    if n==0||bar.bell_state.flags&1==0{return None;}
    let n=n.min(99);let digits=[b'0'+n/10,b'0'+n%10];
    let label=if n>=10{&digits[..]}else{&digits[1..]};
    let(bx,by,bw,bh)=module_rect(bar,ModuleSlot::Bell);
    if x<bx||x>=bx+bw||y<by||y>=by+bh{return None;}
    let width=glyphs::ui_width(label,ui_scale).unwrap_or(label.len()*6).min(bw);
    let left=bx+(bw-width)/2;let top=by+bh.saturating_sub(glyphs::UI_H*ui_scale as usize)/2;
    if x<left||y<top{return None;}
    ui_label_at_scaled(label,x-left,y-top,background,ui_scale)
}
