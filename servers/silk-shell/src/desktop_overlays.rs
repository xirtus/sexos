// SPDX-License-Identifier: GPL-3.0-only
//! Window manager Super chords, window overview, screen sharing, screenshot UI, clipboard history, and panel tray.

#[allow(unused_imports)]
use crate::*;

// ── Window manager: Super chords, layouts, scratchpad (Hyprland/river/KDE) ──
// Policy and arithmetic live in wm.rs (host-tested); this is the glue to the
// shell's frames, scenes and focus.
pub(crate) static mut WM_CHORDS: wm::Chords = wm::Chords::with(shortcuts_glue::binding);
pub(crate) static mut WM_TILING: [wm::Tiling; ATLAS_MAX_SCENES] = [wm::Tiling::DEFAULT; ATLAS_MAX_SCENES];
pub(crate) static mut WM_SMART_GAPS: bool = true;
pub(crate) static mut WM_ORDER: wm::Order<MAX_FRAMES> = wm::Order::new();
pub(crate) static mut WM_SCENE_FOCUS: [u64; ATLAS_MAX_SCENES] = [0; ATLAS_MAX_SCENES];

#[inline]
fn to_tiling_dir(d: wm::Dir) -> tiling::Dir {
    match d {
        wm::Dir::Left => tiling::Dir::Left,
        wm::Dir::Right => tiling::Dir::Right,
        wm::Dir::Up => tiling::Dir::Up,
        wm::Dir::Down => tiling::Dir::Down,
    }
}

#[inline]
fn to_tiling_layout(l: wm::Layout) -> tiling::LayoutKind {
    match l {
        wm::Layout::MasterStack => tiling::LayoutKind::MasterStack,
        wm::Layout::Dwindle => tiling::LayoutKind::Dwindle,
        wm::Layout::Monocle => tiling::LayoutKind::Monocle,
        wm::Layout::Grid => tiling::LayoutKind::Grid,
    }
}

/// Computes tiled window rectangles using the Omarchy `tiling.rs` engine
/// (Master-Stack, Dwindle, Monocle, Grid + configurable smart gaps).
pub(crate) unsafe fn wm_tile_rects(t: &wm::Tiling, area: wm::Rect, out: &mut [wm::Rect]) {
    let cfg = tiling::TilingConfig {
        layout: to_tiling_layout(t.layout),
        master_pct: t.master_pct,
        gaps: tiling::GapConfig {
            inner: t.gap_inner,
            outer: t.gap_outer,
            smart_gaps: WM_SMART_GAPS,
        },
    };
    let mut tmp = [tiling::Rect::default(); MAX_FRAMES];
    let n = out.len().min(MAX_FRAMES);
    tiling::tile_windows(
        &cfg,
        tiling::Rect::new(area.x, area.y, area.w, area.h),
        &mut tmp[..n],
    );
    for i in 0..n {
        out[i] = wm::Rect::new(tmp[i].x, tmp[i].y, tmp[i].w, tmp[i].h);
    }
}

/// Promotes the focused tiled frame to the master slot (or toggles master with
/// the top stack window if already master) using `tiling::swap_with_master`.
pub(crate) unsafe fn wm_swap_master() -> bool {
    let Some(current) = selected_frame_id() else { return false };
    let mut frames = [(0u32, 0u64, wm::Rect::default()); MAX_FRAMES];
    let n = wm_visible_frames(&mut frames, true);
    if n < 2 { return false; }
    let mut order = [0u32; MAX_FRAMES];
    for i in 0..n { order[i] = frames[i].0; }
    WM_ORDER.sort(&mut order[..n]);
    let Some(pos) = order[..n].iter().position(|&f| f == current) else { return false };
    let prev_master = order[0];
    let prev_second = order[1];
    if tiling::swap_with_master(&mut order[..n], pos).is_none() { return false; }
    let (a, b) = if pos == 0 { (prev_master, prev_second) } else { (prev_master, current) };
    if WM_ORDER.swap(a, b) {
        layouts_glue::swapped(a, b);
        tile_active_scene_frames();
        true
    } else {
        false
    }
}

/// Snaps the focused window to a half/quarter/maximize/center zone via `tiling::snap_rect`.
pub(crate) unsafe fn wm_snap_focused(zone: tiling::SnapZone) -> bool {
    let Some(fid) = selected_frame_id() else { return false };
    let Some(sid) = active_surface_for_frame(fid) else { return false };
    if frame_is_zoomed(fid) { toggle_zoom_frame(fid); }
    set_frame_floating(fid, true);
    let t = wm_tiling();
    let area = wm_work_area();
    let r = tiling::snap_rect(
        zone,
        tiling::Rect::new(area.x, area.y, area.w, area.h),
        tiling::GapConfig {
            inner: t.gap_inner,
            outer: t.gap_outer,
            smart_gaps: WM_SMART_GAPS,
        },
    );
    apply_window_geometry(sid, r.x, r.y, r.w, r.h);
    tile_active_scene_frames();
    true
}
/// After a workspace switch: the window last focused there, else the first one.
pub(crate) unsafe fn wm_restore_scene_focus() {
    // The remembered window wins over the fallback the scene switch picked.
    let saved = WM_SCENE_FOCUS[(ACTIVE_SCENE_IDX as usize).min(ATLAS_MAX_SCENES - 1)];
    if saved != 0 && saved == FOCUSED_SURFACE_ID { return; }
    if saved != 0 && surface_is_alive(saved) && surface_in_active_scene(saved) && try_set_focus(saved) { return; }
    if FOCUSED_SURFACE_ID != 0 && surface_in_active_scene(FOCUSED_SURFACE_ID) { return; }
    let mut frames = [(0u32, 0u64, wm::Rect::default()); MAX_FRAMES];
    let n = wm_visible_frames(&mut frames, false);
    for f in &frames[..n] { if try_set_focus(f.1) { return; } }
}
pub(crate) unsafe fn wm_tiling() -> wm::Tiling {
    let mut t=WM_TILING[(ACTIVE_SCENE_IDX as usize).min(ATLAS_MAX_SCENES - 1)];
    t.gap_inner=chrome_metrics().px(t.gap_inner);t.gap_outer=chrome_metrics().px(t.gap_outer);t
}
pub(crate) unsafe fn wm_tiling_mut() -> &'static mut wm::Tiling { &mut WM_TILING[(ACTIVE_SCENE_IDX as usize).min(ATLAS_MAX_SCENES - 1)] }
/// The desktop below the panel.
pub(crate) fn wm_work_area() -> wm::Rect {
    wm::Rect::new(0, desktop_bar_height(), desktop_width() as u32, (desktop_height() - desktop_bar_height()).max(1) as u32)
}
/// Visible, live frames of the active scene with their bounds; floating ones too.
pub(crate) unsafe fn wm_visible_frames(out: &mut [(u32, u64, wm::Rect); MAX_FRAMES], tiled_only: bool) -> usize {
    let mut n = 0;
    for f in FRAMES.iter().flatten() {
        if f.scene_id != ACTIVE_SCENE_IDX || f.flags & FRAME_HIDDEN_FLAGS != 0 { continue; }
        if tiled_only && f.flags & (FRAME_FLAG_FLOATING | FRAME_FLAG_ZOOMED) != 0 { continue; }
        let Some(tab) = &f.tabs[f.active_tab as usize] else { continue };
        let sid = tab.surface_id;
        if !surface_is_alive(sid) || is_tombstoned(sid) || !surface_is_lifecycle_focusable(sid) { continue; }
        let Some((x, y, w, h)) = get_surface_bounds(sid) else { continue };
        if n < MAX_FRAMES { out[n] = (f.frame_id, sid, wm::Rect::new(x, y, w, h)); n += 1; }
    }
    n
}
pub(crate) unsafe fn wm_neighbour(dir: wm::Dir, tiled_only: bool) -> Option<(u32, u32, u64)> {
    let current = selected_frame_id()?;
    let mut frames = [(0u32, 0u64, wm::Rect::default()); MAX_FRAMES];
    let n = wm_visible_frames(&mut frames, tiled_only);
    let from = frames[..n].iter().position(|f| f.0 == current)?;
    let mut rects = [tiling::Rect::default(); MAX_FRAMES];
    for i in 0..n { rects[i] = tiling::Rect::new(frames[i].2.x, frames[i].2.y, frames[i].2.w, frames[i].2.h); }
    let to = tiling::focus_direction(&rects[..n], from, to_tiling_dir(dir))?;
    Some((current, frames[to].0, frames[to].1))
}
/// The frame Super+S shows and hides.
pub(crate) const FRAME_FLAG_SCRATCH: u32 = 1 << 4;
pub(crate) unsafe fn wm_frame_flags(fid: u32) -> Option<u32> { FRAMES.iter().flatten().find(|f| f.frame_id == fid).map(|f| f.flags) }
pub(crate) unsafe fn wm_set_flag(fid: u32, flag: u32, on: bool) {
    for f in FRAMES.iter_mut().flatten() {
        if f.frame_id == fid { if on { f.flags |= flag; } else { f.flags &= !flag; } }
    }
}
pub(crate) unsafe fn wm_place_floating(fid: u32, pct: u32) {
    if let Some(sid) = active_surface_for_frame(fid) {
        let r = wm::centred(wm_work_area(), pct);
        apply_window_geometry(sid, r.x, r.y, r.w, r.h);
    }
}
pub(crate) unsafe fn wm_scratchpad_toggle() -> bool {
    let Some((fid, scene, flags)) = FRAMES.iter().flatten().find(|f| f.flags & FRAME_FLAG_SCRATCH != 0)
        .map(|f| (f.frame_id, f.scene_id, f.flags)) else { return false };
    if scene == ACTIVE_SCENE_IDX && flags & FRAME_FLAG_MINIMIZED == 0 {
        return minimize_frame(fid);
    }
    if scene != ACTIVE_SCENE_IDX && !reparent_frame_to_scene(fid, ACTIVE_SCENE_IDX, "scratchpad") { return false; }
    wm_set_flag(fid, FRAME_FLAG_FLOATING, true);
    if frame_is_minimized(fid) { restore_minimized_frame(fid); }
    wm_place_floating(fid, 70);
    if let Some(sid) = active_surface_for_frame(fid) { try_set_focus(sid); }
    true
}
pub(crate) static mut SCRATCHPAD_MGR: scratchpad::ScratchpadManager =
    scratchpad::ScratchpadManager::with_defaults();
pub(crate) static mut WINDOW_RULE_TABLE: scratchpad::WindowRuleTable =
    scratchpad::WindowRuleTable::with_defaults();

pub(crate) unsafe fn wm_named_scratchpad_toggle(slot: u8) -> bool {
    let area = wm_work_area();
    let sp_area = scratchpad::Rect::new(area.x, area.y, area.w, area.h);
    let mgr = &mut *core::ptr::addr_of_mut!(SCRATCHPAD_MGR);
    let Some(action) = mgr.toggle(slot as usize, ACTIVE_SCENE_IDX, sp_area) else {
        return false;
    };
    match action {
        scratchpad::ScratchpadAction::Hide { window_id: Some(fid), .. } => minimize_frame(fid),
        scratchpad::ScratchpadAction::Hide { window_id: None, .. } => true,
        scratchpad::ScratchpadAction::Show { window_id: Some(fid), space, geometry, .. } => {
            let current_scene = FRAMES.iter().flatten().find(|f| f.frame_id == fid).map(|f| f.scene_id);
            if current_scene != Some(space) {
                let _ = reparent_frame_to_scene(fid, space, "named_scratchpad");
            }
            wm_set_flag(fid, FRAME_FLAG_FLOATING, true);
            if frame_is_minimized(fid) { restore_minimized_frame(fid); }
            if let Some(sid) = active_surface_for_frame(fid) {
                apply_window_geometry(sid, geometry.x, geometry.y, geometry.w, geometry.h);
                try_set_focus(sid);
            }
            true
        }
        scratchpad::ScratchpadAction::Show { slot: 0, window_id: None, .. } => {
            // Slot 0 defaults to Spindle dropdown.
            toggle_spindle()
        }
        scratchpad::ScratchpadAction::Show { window_id: None, .. } => false,
    }
}
pub(crate) unsafe fn wm_action(action: wm::WmAction) -> bool {
    use wm::WmAction as A;
    let before = (ACTIVE_SCENE_IDX, FOCUSED_SURFACE_ID);
    let done = match action {
        // Super alone, Super+D and Super+Shift+D: one launcher (Spotlight search with
        // Voyeur's results and the Control Hub docked). The old text palette is no
        // longer shown to people; proofs still drive it directly.
        A::Launcher | A::Spotlight | A::CommandPalette => spotlight_glue::toggle(),
        A::Terminal => toggle_spindle(),
        A::Workspace(n) => {
            if n < WORKSPACE_COUNT {
                if matches!(INTERACTION, InteractionState::Dragging { .. }) {
                    space_slide_glue::carry_drag_to_space(n)
                } else {
                    switch_scene(n);
                    true
                }
            } else {
                false
            }
        }
        A::MoveToWorkspace(n) => match selected_frame_id() {
            Some(fid) if n < WORKSPACE_COUNT => reparent_frame_to_scene(fid, n, "super_shift_digit"),
            _ => false,
        },
        A::MoveToNextWorkspace => space_slide_glue::move_focused_step(1, true),
        A::MoveToPrevWorkspace => space_slide_glue::move_focused_step(-1, true),
        A::NextWorkspace => atlas_cycle_scene(1, "super_next"),
        A::PrevWorkspace => atlas_cycle_scene(-1, "super_prev"),
        A::Focus(dir) => if matches!(dir, wm::Dir::Right) && (*core::ptr::addr_of!(APP_MODIFIERS)).key(0).alt {
            lock::lock()
        } else {
            match wm_neighbour(dir, false) {
                Some((_, _, sid)) => try_set_focus(sid),
                // Monocle: every window has the same place, so walk the order.
                None if wm_tiling().layout == wm::Layout::Monocle => {
                    if matches!(dir, wm::Dir::Left | wm::Dir::Up) { focus_prev_frame(); } else { focus_next_frame(); }
                    true
                }
                None => false,
            }
        },
        A::Swap(dir) => match wm_neighbour(dir, true) {
            Some((a, b, _)) if WM_ORDER.swap(a, b) => { layouts_glue::swapped(a, b); tile_active_scene_frames(); true }
            _ => false,
        },
        A::Close => bg_apps_glue::quit_focused_or_close(),
        A::CloseWindow => FOCUSED_SURFACE_ID != 0 && is_closeable_surface(FOCUSED_SURFACE_ID) && bg_apps_glue::close_window(FOCUSED_SURFACE_ID),
        A::Fullscreen => toggle_zoom_focused_frame(),
        A::ToggleFloating => match selected_frame_id() {
            Some(fid) => {
                let floating = wm_frame_flags(fid).map_or(false, |f| f & FRAME_FLAG_FLOATING != 0);
                if frame_is_zoomed(fid) { toggle_zoom_frame(fid); }
                set_frame_floating(fid, !floating);
                if !floating { wm_place_floating(fid, 60); }
                tile_active_scene_frames();
                true
            }
            None => false,
        },
        A::CycleLayout => { wm_tiling_mut().cycle(); tile_active_scene_frames(); true }
        A::ToggleMonocle => { wm_tiling_mut().toggle_monocle(); tile_active_scene_frames(); true }
        A::GrowMaster => { let c = wm_tiling_mut().grow_master(wm::MASTER_STEP as i8); if c { tile_active_scene_frames(); } c }
        A::ShrinkMaster => { let c = wm_tiling_mut().grow_master(-(wm::MASTER_STEP as i8)); if c { tile_active_scene_frames(); } c }
        A::ToScratchpad => match selected_frame_id() {
            Some(fid) => {
                // One scratchpad window at a time: the previous one goes back to tiling.
                for f in FRAMES.iter_mut().flatten() { if f.frame_id != fid { f.flags &= !FRAME_FLAG_SCRATCH; } }
                wm_set_flag(fid, FRAME_FLAG_SCRATCH | FRAME_FLAG_FLOATING, true);
                minimize_frame(fid)
            }
            None => false,
        },
        A::Scratchpad => wm_scratchpad_toggle(),
        A::Overview => overview_toggle(),
        A::ClipboardHistory => wifi_popover_glue::paste_from_clipboard() || clipboard_history_step(),
        A::Notifications => notify_center_glue::toggle(),
        A::Wallpaper => desktop_look_step(1, 0),
        A::Animations => { let (look, on) = animations::cycle(); MOTION_ON = look == animations::Look::Full; motion_hint(0); if notify_panel(on) { NOTIFY_NOTICE_UNTIL = sex_pdx::get_ticks() + NOTIFY_SHOW_TICKS; } true }
        A::FrameMeter => { let (_, notice) = animations::toggle_frame_meter(); motion_hint(0); if notify_panel(notice) { NOTIFY_NOTICE_UNTIL = sex_pdx::get_ticks() + NOTIFY_SHOW_TICKS; } true }
        A::NightLight => desktop_look_step(0, 1),
        A::Lock => if (*core::ptr::addr_of!(APP_MODIFIERS)).key(0).alt { bg_apps_glue::open_force_quit(); true } else { lock::lock() },
        A::KeyboardLayout => { let (label, title) = keyboard_layout::next(); keyboard_layout_notice(label, title) }
        A::Bluetooth => bt_panel::toggle(),
        A::Widgets => widgets_glue::toggle(),
        A::PrevTab => if layouts_glue::action(action) { true } else { silkbar_menus_glue::open_settings_from_ui() },
        A::Group | A::Ungroup | A::NextTab | A::ToggleDwindle => layouts_glue::action(action),
        A::CycleWindowTint => cycle_focused_window_tint(),
        A::ToggleThemeMode => toggle_theme_mode(),
        A::SwapMaster => wm_swap_master(),
        A::SnapHalf(dir) => wm_snap_focused(tiling::SnapZone::from_dir(to_tiling_dir(dir))),
        A::ToggleSmartGaps => { WM_SMART_GAPS = !WM_SMART_GAPS; tile_active_scene_frames(); true }
        A::NamedScratchpad(slot) => wm_named_scratchpad_toggle(slot),
    };
    sex_pdx::serial_record!("[shell.wm.action] action={:?} done={} scene={}->{} focus={}->{} layout={}",
        action, done as u8, before.0, ACTIVE_SCENE_IDX, before.1, FOCUSED_SURFACE_ID, wm_tiling().layout.name());
    done
}
/// Runs before native text routing in both HID paths. Alt remains owned by
/// the desktop, so changing focus cannot leave a modifier held in the old app.
/// Presses the held key again when its repeat is due (key_repeat.rs). A key
/// that no longer reaches a program stops repeating.
pub(crate) unsafe fn key_repeat_poll() {
    let Some(code)=KEY_REPEAT.due(sex_pdx::get_ticks()) else{return};
    KEY_REPEATING=true;let delivered=desktop_shortcut(code,1);KEY_REPEATING=false;
    if !delivered{KEY_REPEAT.cancel();}
}
pub(crate) unsafe fn desktop_shortcut(code:u8,value:u64)->bool {
    // Accessibility first: magnifier/filter chords, sticky, slow and bounce keys.
    if access_glue::key(code,value){return true;}
    // Typing into a notification's reply field, Esc on a program tray menu (slice S2).
    if tray_items_glue::key(code,value){return true;}
    let code=if CAPS_AS_CTRL && code==0x3a {0x1d} else {code};
    // A keyboard's own typematic press of the repeating key is dropped; any
    // other press stops the repeat until it reaches a program itself.
    if value==0 {KEY_REPEAT.release(code);}
    else if !KEY_REPEATING {if KEY_REPEAT.is_held(code){return true;}KEY_REPEAT.cancel();}
    match WM_CHORDS.event(code,value) {
        wm::Chord::Pass=>{}
        wm::Chord::Consume=>return true,
        wm::Chord::Act(action)=>{
            if COMMAND_PALETTE_OPEN && action!=wm::WmAction::CommandPalette {toggle_command_palette();}
            if spotlight_glue::is_open() && !matches!(action,wm::WmAction::Launcher|wm::WmAction::Spotlight|wm::WmAction::CommandPalette) {spotlight_glue::close("chord");}
            if notify_center_glue::is_open() && action!=wm::WmAction::Notifications {notify_center_glue::close("chord");}
            // Any other Super chord (Super alone too) leaves the overview / Desktop strip first.
            if action!=wm::WmAction::Overview {overview_leave();}
            wm_action(action);return true;
        }
    }
    if overview_key(code,value) {return true;}
    if bt_panel::key(code,value) {return true;}
    if media_keys::is_player_key(code){if value==1{player_key(code);}return true;}
    if FOCUSED_SURFACE_ID==SURFACE_ID_BELL_PLACEHOLDER&&sound_panel_key(code,value){return true;}
    let modifier=APP_MODIFIERS.observe(code,value)|keyboard_layout::observe(code,value);
    if screenshot_key(code,value) {return true;}
    if notify_center_glue::key(code,value) {return true;}
    if spotlight_glue::key(code,value) {return true;}
    if silkbar_menus_glue::key(code,value) {return true;}
    if tray_key(code,value) {return true;}
    match DESKTOP_KEYS.event(code,value) {
        desktop_keys::Action::Pass=>{
            if !COMMAND_PALETTE_OPEN {
                if let Some(destination)=focused_clipboard_participant(){
                    if modifier || value!=1{return true;}
                    // Desktop function keys retain their existing Shell actions.
                    if matches!(code,0x0f|0x29|0x3b..=0x44|0x46|0x52|0x57|0x58|0x59){return false;}
                    // Ctrl shortcuts follow the letter on the key under the active layout.
                    let shortcut=if APP_MODIFIERS.key(code).control{keyboard_layout::shortcut_code(code)}else{code};
                    let Some(normalized)=app_input_key_code(destination,shortcut) else{return true};
                    if let Some(changed)=keyboard_layout::compose(APP_MODIFIERS.key(normalized),code,|k|{APP_INPUT.push(app_input::Item{destination,input:app_input::Input::Key(k)});}){
                        if changed{keyboard_preedit_notice();}app_input_poll();return true;
                    }
                    let key=keyboard_layout::typing(APP_MODIFIERS.key(normalized),code);
                    let input=if key.control {
                        match shortcut {0x2e=>app_input::Input::Clipboard(sex_pdx::clipboard::Action::Copy),0x2d=>app_input::Input::Clipboard(sex_pdx::clipboard::Action::Cut),0x2f=>app_input::Input::Clipboard(sex_pdx::clipboard::Action::Paste),_=>app_input::Input::Key(key)}
                    }else{app_input::Input::Key(key)};
                    if !APP_INPUT.push(app_input::Item{destination,input}){
                        sex_pdx::serial_record!("[shell.app.input.full] capacity=32 pd={} task={} accepted=0",destination.subject.pd,destination.subject.task);
                    }else if !KEY_REPEATING{KEY_REPEAT.press(code,sex_pdx::get_ticks());}
                    app_input_poll();return true;
                }
                if let Some(destination)=focused_program_participant(){
                    let wants=program_keys(destination.subject);
                    let keypad=KEY_KEYPAD&&wants&sex_pdx::app_key::KEYPAD!=0;
                    // F11 always stays Shell's way out of a program that takes the rest.
                    let desktop_key=matches!(code,0x0f|0x29|0x3b..=0x44|0x46|0x52|0x57|0x58|0x59)
                        &&(code==0x57||wants&sex_pdx::app_key::DESKTOP_KEYS==0);
                    // A key going up, a modifier's too, reaches the program as the press's
                    // word with down=0 (walk keys, hold-to-act tools); older programs drop it.
                    if value==0 && !desktop_key{
                        // The release repeats what the press delivered (the layout may have
                        // changed its code); a key whose press went elsewhere sends none.
                        let held=PROGRAM_HELD.iter_mut().find(|e|e.is_some_and(|(c,_,to)|c==code&&to.subject==destination.subject)).and_then(|e|e.take());
                        let Some((_,key,_))=held else{return true};
                        if !APP_INPUT.push(app_input::Item{destination,input:app_input::Input::KeyUp(key)}){
                            sex_pdx::serial_record!("[shell.app.input.full] capacity=32 pd={} task={} accepted=0",destination.subject.pd,destination.subject.task);
                        }
                        app_input_poll();return true;
                    }
                    if modifier&&value==1{program_held_note(code,APP_MODIFIERS.key(code),destination);}
                    if modifier || value!=1{return true;}
                    if desktop_key{return false;}
                    let shortcut=if APP_MODIFIERS.key(code).control{keyboard_layout::shortcut_code(code)}else{code};
                    if let Some(changed)=keyboard_layout::compose(APP_MODIFIERS.key(shortcut),code,|k|{APP_INPUT.push(app_input::Item{destination,input:app_input::Input::Key(k)});}){
                        if changed{keyboard_preedit_notice();}app_input_poll();return true;
                    }
                    let key=keyboard_layout::typing(APP_MODIFIERS.key(shortcut),code).with_keypad(keypad);
                    if !APP_INPUT.push(app_input::Item{destination,input:app_input::Input::Key(key)}){
                        sex_pdx::serial_record!("[shell.app.input.full] capacity=32 pd={} task={} accepted=0",destination.subject.pd,destination.subject.task);
                    }else{program_held_note(code,key,destination);if !KEY_REPEATING{KEY_REPEAT.press(code,sex_pdx::get_ticks());}}
                    app_input_poll();return true;
                }
            }
            false
        },
        desktop_keys::Action::Consume=>true,
        desktop_keys::Action::Switch(dir)=>{
            let old=FOCUSED_SURFACE_ID;
            if COMMAND_PALETTE_OPEN {toggle_command_palette();}
            switcher_step(dir);
            sex_pdx::serial_record!("[shell.app.switch] old={} new={} live={} shortcut=alt_tab",old,FOCUSED_SURFACE_ID,surface_is_alive(FOCUSED_SURFACE_ID) as u8);
            true
        }
        desktop_keys::Action::SwitchEnd(keep)=>{switcher_end(keep);true}
        desktop_keys::Action::Volume(step)=>{volume_key(step);true}
        desktop_keys::Action::Brightness(up)=>{brightness_key(up);true}
        desktop_keys::Action::MicVolume(step)=>{mic_volume_key(step);true}
        desktop_keys::Action::Bluetooth=>bt_panel::toggle_power(),
        desktop_keys::Action::Close=>{
            let sid=FOCUSED_SURFACE_ID;
            if sid!=0 && is_closeable_surface(sid){let _=bg_apps_glue::close_window(sid);}
            true
        }
        desktop_keys::Action::ToggleMaximize=>{
            if let Some(fid)=selected_frame_id(){let _=toggle_zoom_frame(fid);}
            true
        }
        desktop_keys::Action::Spotlight=>{spotlight_glue::toggle();true}
        desktop_keys::Action::TextZoom(step)=>{
            // Display owns text layout; Shell only names the focused window and the step.
            let sid=FOCUSED_SURFACE_ID;
            let (status,_)=pdx_call(SLOT_DISPLAY,sex_pdx::desktop_style::OP_TEXT_ZOOM,sid,step as i64 as u64,0);
            sex_pdx::serial_record!("[shell.text.zoom] sid={} step={} status={:#x}",sid,step,status);
            true
        }
        desktop_keys::Action::DisplayScale(step)=>{
            // Retain one request; delivery is not an applied geometry receipt.
            let queued=POINTER_BUTTONS==0&&matches!(INTERACTION,InteractionState::Idle)&&DISPLAY_SCALE.begin(step as i64);
            display_scale_poll();
            sex_pdx::serial_record!("[shell.display.scale] step={} queued={}",step,queued as u8);
            true
        }
    }
}

// ── Alt+Tab window switcher (KDE/GNOME style) ──────────────────────────────
// Order and stepping live in sex_pdx::window_switcher (host-tested); Display
// draws the cards with live thumbnails. Focus follows the selection while Alt
// is held, so the chosen window is already raised when Alt is let go.
pub(crate) static mut SWITCHER_RECENT: sex_pdx::window_switcher::Recent<MAX_FRAMES> = sex_pdx::window_switcher::Recent::new();
pub(crate) static mut SWITCHER: sex_pdx::window_switcher::Session = sex_pdx::window_switcher::Session::new();
pub(crate) unsafe fn switcher_publish() { switcher_send(SWITCHER.state()); }
pub(crate) unsafe fn switcher_send(state: sex_pdx::window_switcher::State) {
    let [a, b, c] = state.wire();
    let (status, _) = pdx_call(SLOT_DISPLAY, sex_pdx::window_switcher::OP_WINDOW_SWITCHER, a, b, c);
    sex_pdx::serial_record!("[shell.switcher] open={} count={} selected={} grid={} status={:#x}", state.visible() as u8, c & 0xF, c >> 8 & 0xF, state.grid as u8, status);
}
/// This workspace's windows, most recently focused first.
pub(crate) unsafe fn switcher_windows(ordered: &mut [u64; sex_pdx::window_switcher::MAX_ENTRIES]) -> usize {
    let mut frames = [(0u32, 0u64, wm::Rect::default()); MAX_FRAMES];
    let n = wm_visible_frames(&mut frames, false);
    let mut present = [0u64; MAX_FRAMES];
    for i in 0..n { present[i] = frames[i].1; }
    if FOCUSED_SURFACE_ID != 0 { SWITCHER_RECENT.touch(FOCUSED_SURFACE_ID); }
    SWITCHER_RECENT.order(&present[..n], ordered)
}
// ── Window overview (Super+W): every window of the workspace as a live
// thumbnail in a grid (GNOME Activities, KDE Present Windows). Arrows, Tab or
// the pointer pick; Enter or a click goes there; Escape or Super+W closes.
pub(crate) static mut OVERVIEW: sex_pdx::window_switcher::Session = sex_pdx::window_switcher::Session::new();
pub(crate) unsafe fn overview_layout() -> Option<sex_pdx::window_switcher::Layout> {
    let count = OVERVIEW.state().count as usize;
    let w = desktop_width() as usize;
    let h = desktop_height() as usize;
    let bar = desktop_bar_height() as usize;
    let scale = sex_pdx::desktop_style::ui_scale();
    let top = space_slide_glue::overview_top(w, h, bar, scale);
    sex_pdx::window_switcher::Layout::grid(w, h, top, count, scale)
}
/// The overview from a hot corner or a three-finger swipe up. Nothing opens it in the first
/// `BOOT_QUIET_MS` after the Shell starts (x17 test 45 came up in the strip with no input).
/// A swipe up is deliberate, as on a Mac: it opens the overview, or the Desktop strip when
/// no windows are open. A hot corner can fire by itself (a resting pointer), so it never
/// opens the empty strip and stays quiet for a while after a close. Either closes what is open.
pub unsafe fn overview_open_ambient(by: &str) -> bool {
    const BOOT_QUIET_MS: u64 = 15_000;
    if OVERVIEW.is_open() || space_slide_glue::is_mission_open() { return overview_toggle(); }
    if space_slide_glue::shell_age_ms() < BOOT_QUIET_MS {
        sex_pdx::serial_record!("[shell.overview.skip] by={} reason=starting", by);
        return false;
    }
    if by == "hot_corner" {
        if !space_slide_glue::ambient_allowed() {
            sex_pdx::serial_record!("[shell.overview.skip] by={} reason=just_closed", by);
            return false;
        }
        // Only the window grid, never the empty Desktop strip: a window counted that
        // the grid cannot show (another desktop, minimized) used to fall through to it.
        return overview_open(false);
    }
    overview_toggle()
}
pub(crate) unsafe fn overview_toggle() -> bool { overview_open(true) }
/// Toggles the overview; `allow_empty`: with no window to show, the Desktop strip opens.
pub(crate) unsafe fn overview_open(allow_empty: bool) -> bool {
    space_slide_glue::note_activity();
    if OVERVIEW.is_open() { overview_close(false); return true; }
    if space_slide_glue::is_mission_open() { space_slide_glue::close_mission_only(); return true; }
    if SWITCHER.is_open() { switcher_end(true); }
    if COMMAND_PALETTE_OPEN { toggle_command_palette(); }
    let mut ordered = [0u64; sex_pdx::window_switcher::MAX_ENTRIES];
    let count = switcher_windows(&mut ordered);
    if !OVERVIEW.open_grid(&ordered[..count], FOCUSED_SURFACE_ID) {
        if !allow_empty {
            sex_pdx::serial_record!("[shell.overview.skip] by=hot_corner reason=no_windows count={}", count);
            return false;
        }
        return space_slide_glue::open_empty_overview();
    }
    switcher_send(OVERVIEW.state());
    sex_pdx::serial_record!("[shell.overview.open] windows={}", count);
    if let Some(l) = overview_layout() {
        for (i, sid) in ordered[..count].iter().enumerate() {
            let (x, y, w, h) = l.card(i);
            sex_pdx::serial_record!("[shell.overview.card] index={} sid={} x={} y={} w={} h={}", i, sid, x, y, w, h);
        }
    }
    space_slide_glue::publish_overview_spaces();
    true
}
/// A press while the overview, share picker or Desktop strip is open always reaches
/// it: a pointer state left over from before (a drag or click never released) is
/// dropped instead of swallowing every click.
pub(crate) unsafe fn overview_unstick() {
    if !(space_slide_glue::is_mission_open() || SHARE.picking.is_some()) { return; }
    if matches!(INTERACTION, InteractionState::Idle | InteractionState::PanelActive { .. }) { return; }
    sex_pdx::serial_record!("[shell.overview.unstick] from={:?}", INTERACTION);
    INTERACTION = InteractionState::Idle;
}
/// Leaves the overview, the share picker or the empty Desktop strip, whichever is open.
pub unsafe fn overview_leave() {
    if OVERVIEW.is_open() || SHARE.picking.is_some() { overview_close(false); }
    space_slide_glue::close_mission_only();
}
/// `keep`: go to the selected window; otherwise stay where focus was.
pub(crate) unsafe fn overview_close(keep: bool) {
    // The share picker closed by anything but a pick: the program hears no.
    if SHARE.picking.is_some() { share_finish(None); return; }
    let Some(sid) = OVERVIEW.end(keep) else { space_slide_glue::on_overview_closed(); return };
    if keep && sid != FOCUSED_SURFACE_ID { try_set_focus(sid); }
    switcher_send(sex_pdx::window_switcher::State::HIDDEN);
    space_slide_glue::on_overview_closed();
    sex_pdx::serial_record!("[shell.overview.close] keep={} focus={}", keep as u8, FOCUSED_SURFACE_ID);
}
/// Keys while the overview is open; modifiers pass so their state stays true.
pub(crate) unsafe fn overview_key(code: u8, value: u64) -> bool {
    if value == 1 && (OVERVIEW.is_open() || space_slide_glue::is_mission_open()) { space_slide_glue::note_activity(); }
    if space_slide_glue::overview_key(code, value) { return true; }
    if !OVERVIEW.is_open() || matches!(code, 0x1D | 0x2A | 0x36 | 0x38 | 0x5B | 0x5C | 0x61 | 0x64) { return false; }
    if value == 0 { return true; }
    let cols = overview_layout().map_or(1, |l| l.cols) as isize;
    // The share picker: Enter shares the selected window, E the entire screen.
    if SHARE.picking.is_some() && value == 1 {
        match code {
            0x1C => { let sid = OVERVIEW.end(true); share_finish(sid.map(|sid| (sex_pdx::screen_share::WINDOW, sid))); return true; }
            0x12 => { share_finish(Some((sex_pdx::screen_share::SCREEN, 0))); return true; }
            _ => {}
        }
    }
    let moved = match code {
        0x01 if value == 1 => { overview_close(false); return true; }
        0x1C if value == 1 => { overview_close(true); return true; }
        0x4B => OVERVIEW.move_by(-1),
        0x4D | 0x0F => OVERVIEW.move_by(1),
        0x48 => OVERVIEW.move_by(-cols),
        0x50 => OVERVIEW.move_by(cols),
        _ => None,
    };
    if moved.is_some() { switcher_send(OVERVIEW.state()); }
    true
}
/// A click while the overview is open: a card goes there, anywhere else closes.
#[allow(dead_code)]
pub(crate) unsafe fn overview_click(px: i32, py: i32) {
    if SHARE.picking.is_some() { share_click(px, py); return; }
    let hit = overview_layout().and_then(|l| if px < 0 || py < 0 { None } else { l.card_at(px as usize, py as usize) });
    match hit.and_then(|i| OVERVIEW.select(i)) {
        Some(_) => overview_close(true),
        None => overview_close(false),
    }
}
// ── Screen sharing (sex_pdx::screen_share, a page's getDisplayMedia) ─────
// A program asks right after the person used it; the overview opens as the picker,
// with Display's hint pill and "Entire screen" button over it. Only the person picks.
// Display then copies what was picked into the read-only bank and rings it in red,
// with a "Stop sharing" pill that only the Shell answers.
pub(crate) static mut SHARE: sex_pdx::screen_share::Custody<sex_pdx::clipboard::Participant> = sex_pdx::screen_share::Custody::new();
pub(crate) fn share_send(route: u64, w: [u64; 3]) -> bool { sex_pdx::screen_share::send(route, sex_pdx::screen_share::OP_SHARED, w) }
pub(crate) unsafe fn share_view(v: sex_pdx::screen_share::View) {
    let [a, b, c] = v.wire();
    let (status, _) = pdx_call(SLOT_DISPLAY, sex_pdx::screen_share::OP_SHARE_VIEW, a, b, c);
    sex_pdx::serial_record!("[shell.share.view] view={} surface={} status={:#x}", a, b, status);
}
pub(crate) unsafe fn share_effect(e: sex_pdx::screen_share::Effect<sex_pdx::clipboard::Participant>) {
    if let Some((who, w)) = e.0 {
        let ok = share_send(who.route, w);
        sex_pdx::serial_record!("[shell.share.answer] pd={} task={} status={} kind={} session={} ok={}", who.subject.pd, who.subject.task, w[0], w[1], w[2], ok as u8);
    }
    if let Some(v) = e.1 {
        share_view(v);
        if matches!(v, sex_pdx::screen_share::View::Sharing { .. }) {
            let (x, y, w, h) = sex_pdx::screen_share::stop_pill(desktop_width() as usize, desktop_height() as usize, sex_pdx::desktop_style::ui_scale());
            sex_pdx::serial_record!("[shell.share.on] stop={},{} pill={}x{}+{}+{}", x + w / 2, y + h / 2, w, h, x, y);
        }
    }
}
/// The screen-share picker is open on the overview.
pub unsafe fn share_picking() -> bool { SHARE.picking.is_some() }
/// The picker closes: `choice` is (kind, window), or None when the person said no.
pub(crate) unsafe fn share_finish(choice: Option<(u64, u64)>) {
    let _ = OVERVIEW.end(false);
    switcher_send(sex_pdx::window_switcher::State::HIDDEN);
    let target = SHARE.picking.map_or(0, |p| p.subject.pd);
    sex_pdx::serial_record!("[shell.share.picked] kind={} surface={}", choice.map_or(0, |c| c.0), choice.map_or(0, |c| c.1));
    let e = SHARE.picked(choice, target);
    share_effect(e);
    // The picker is the overview: its Desktop strip goes too (it stayed drawn before).
    space_slide_glue::on_overview_closed();
    sex_pdx::serial_record!("[shell.overview.close] keep=0 focus={} by=share", FOCUSED_SURFACE_ID);
}
pub(crate) unsafe fn share_click(px: i32, py: i32) {
    if px < 0 || py < 0 { return; }
    let (x, y) = (px as usize, py as usize);
    let picker = sex_pdx::screen_share::Picker::new(desktop_width() as usize, desktop_bar_height() as usize, sex_pdx::desktop_style::ui_scale());
    if picker.is_some_and(|p| p.on_button(x, y)) { share_finish(Some((sex_pdx::screen_share::SCREEN, 0))); return; }
    let hit = overview_layout().and_then(|l| l.card_at(x, y));
    // A window card shares it; anywhere else cancels (the program hears no), as Esc does.
    match hit.and_then(|i| OVERVIEW.select(i)) {
        Some(sid) => share_finish(Some((sex_pdx::screen_share::WINDOW, sid))),
        None => share_finish(None),
    }
}
/// A left press on the "Stop sharing" pill.
pub(crate) unsafe fn share_stop_hit(px: i32, py: i32) -> bool {
    if SHARE.sharing.is_none() || px < 0 || py < 0 { return false; }
    let pill = sex_pdx::screen_share::stop_pill(desktop_width() as usize, desktop_height() as usize, sex_pdx::desktop_style::ui_scale());
    if !sex_pdx::screen_share::inside(pill, px as usize, py as usize) { return false; }
    sex_pdx::serial_record!("[shell.share.stop] by=person");
    share_effect(SHARE.stop(true));
    true
}
/// A program's `OP_SHARE`: ask (only the focused program, just used) or stop.
pub(crate) unsafe fn shell_share_message(msg: &sex_pdx::PdxMessage) -> bool {
    use sex_pdx::screen_share as s;
    if msg.type_id != s::OP_SHARE { return false; }
    let subject = sex_pdx::clipboard::Subject { pd: msg.caller_pd, task: msg.caller_task };
    let Some(p) = APP_CUSTODY.iter().flatten().find(|e| e.target == subject.pd && e.task == subject.task && !e.dead && !e.retired)
        .and_then(|e| program_participant(e.surface)).filter(|p| p.subject == subject) else {
        sex_pdx::serial_record!("[shell.share.denied] caller={} task={} reason=not_program", subject.pd, subject.task); return true
    };
    match msg.arg0 {
        s::ASK => {
            let focused = focused_program_participant().is_some_and(|f| f.subject == subject);
            let used = focused && CLIP_TOUCH.is_some_and(|(t, at)| t == subject && sex_pdx::get_ticks().saturating_sub(at) <= sex_pdx::program_clipboard::TOUCH_TICKS);
            let was = SHARE.picking.is_some();
            if used && !was {
                if SWITCHER.is_open() { switcher_end(true); }
                if OVERVIEW.is_open() { overview_close(false); }
                if COMMAND_PALETTE_OPEN { toggle_command_palette(); }
            }
            let (open, reply) = SHARE.ask(p, used);
            sex_pdx::serial_record!("[shell.share.ask] pd={} task={} focused={} used={} open={}", subject.pd, subject.task, focused as u8, used as u8, open as u8);
            if let Some((who, w)) = reply { share_send(who.route, w); }
            if open && !was {
                let mut ordered = [0u64; sex_pdx::window_switcher::MAX_ENTRIES];
                let count = switcher_windows(&mut ordered);
                if !OVERVIEW.open_grid(&ordered[..count], FOCUSED_SURFACE_ID) { share_finish(None); return true; }
                space_slide_glue::note_activity();
                switcher_send(OVERVIEW.state());
                share_view(s::View::Picking { asker: p.surface });
                if let Some(l) = overview_layout() {
                    for (i, sid) in ordered[..count].iter().enumerate() {
                        let (x, y, w, h) = l.card(i);
                        sex_pdx::serial_record!("[shell.share.card] index={} sid={} x={} y={} w={} h={}", i, sid, x, y, w, h);
                    }
                }
                if let Some(pk) = s::Picker::new(desktop_width() as usize, desktop_bar_height() as usize, sex_pdx::desktop_style::ui_scale()) {
                    let b = pk.button;
                    sex_pdx::serial_record!("[shell.share.picker] windows={} screen={},{}", count, b.0 + b.2 / 2, b.1 + b.3 / 2);
                }
            }
        }
        s::STOP => {
            if SHARE.picking.is_some_and(|w| w.subject == subject) { share_finish(None); }
            if SHARE.sharing.is_some_and(|h| h.who.subject == subject) {
                sex_pdx::serial_record!("[shell.share.stop] by=program pd={}", subject.pd);
                share_effect(SHARE.stop(false));
            }
        }
        _ => {}
    }
    true
}
/// The asker or sharer ended, or the shared window went away.
pub(crate) unsafe fn share_poll() {
    if let Some(p) = SHARE.picking { if program_participant(p.surface) != Some(p) { share_finish(None); } }
    let Some(s) = SHARE.sharing else { return };
    if program_participant(s.who.surface) != Some(s.who) { sex_pdx::serial_record!("[shell.share.stop] by=ended"); share_effect(SHARE.stop(false)); return; }
    if s.kind == sex_pdx::screen_share::WINDOW && get_surface_bounds(s.surface).is_none() {
        sex_pdx::serial_record!("[shell.share.stop] by=window_gone sid={}", s.surface);
        share_effect(SHARE.stop(true));
    }
}
// ── Screenshot UI (Print): drag a region, click a window, Enter for the whole
// screen, Escape to cancel; Shift+Print takes the whole screen at once. The
// selection lives in sex_pdx::screenshot (host-tested); Display draws it and
// the first Spindle terminal, which holds the capture grant, saves the PNG.
pub(crate) static mut SCREENSHOT: sex_pdx::screenshot::Selector = sex_pdx::screenshot::Selector::new();
pub(crate) unsafe fn screenshot_ui(show: bool) {
    let sel = SCREENSHOT.selection();
    let (status, _) = pdx_call(SLOT_DISPLAY, sex_pdx::screenshot::OP_SCREENSHOT_UI, sel.wire(), show as u64, 0);
    sex_pdx::serial_record!("[shell.screenshot.ui] show={} x={} y={} w={} h={} status={:#x}", show as u8, sel.x, sel.y, sel.w, sel.h, status);
}
pub(crate) unsafe fn screenshot_open() {
    if OVERVIEW.is_open() { overview_close(false); }
    if SWITCHER.is_open() { switcher_end(true); }
    if COMMAND_PALETTE_OPEN { toggle_command_palette(); }
    SCREENSHOT.open();
    screenshot_ui(true);
}
pub(crate) unsafe fn screenshot_take(region: sex_pdx::screenshot::Rect) {
    let (status, _) = pdx_call(spindle_route_slot(), sex_pdx::screenshot::OP_SCREENSHOT_TAKE, region.wire(), 0, 0);
    sex_pdx::serial_record!("[shell.screenshot.take] x={} y={} w={} h={} full={} status={:#x}", region.x, region.y, region.w, region.h, region.is_full() as u8, status);
    if status != 0 {
        notify_panel(b"Screenshot needs the terminal: open it with Scroll Lock");
        NOTIFY_NOTICE_UNTIL = sex_pdx::get_ticks() + NOTIFY_SHOW_TICKS;
    }
}
pub(crate) unsafe fn screenshot_finish(pick: sex_pdx::screenshot::Pick) {
    use sex_pdx::screenshot::{Pick, Rect};
    // Hide the selection first so Display paints the capture without it.
    screenshot_ui(false);
    let region = match pick {
        Pick::Cancel => { sex_pdx::serial_record!("[shell.screenshot.cancel]"); return; }
        Pick::Full => Rect::FULL,
        Pick::Region(r) => r,
        Pick::WindowAt(x, y) => match hit_test_at(x, y) {
            HitTarget::Surface(sid) => match get_surface_bounds(sid) {
                Some((wx, wy, ww, wh)) => {
                    let r = Rect::span(wx, wy, wx + ww as i32, wy + wh as i32);
                    sex_pdx::serial_record!("[shell.screenshot.window] sid={} x={} y={} w={} h={}", sid, r.x, r.y, r.w, r.h);
                    r
                }
                None => Rect::FULL,
            },
            _ => Rect::FULL,
        },
    };
    screenshot_take(region);
}
/// Print and the keys of an open selection; modifiers pass so their state stays true.
pub(crate) unsafe fn screenshot_key(code: u8, value: u64) -> bool {
    use sex_pdx::screenshot::KEY_PRINT;
    if SCREENSHOT.is_open() {
        if matches!(code, 0x1D | 0x2A | 0x36 | 0x38 | 0x5B | 0x5C | 0x61 | 0x64) { return false; }
        if value != 1 { return true; }
        match code {
            0x01 => { if let Some(p) = SCREENSHOT.key(false) { screenshot_finish(p); } }
            0x1C | KEY_PRINT => { if let Some(p) = SCREENSHOT.key(true) { screenshot_finish(p); } }
            _ => {}
        }
        return true;
    }
    if code != KEY_PRINT { return false; }
    if value == 1 {
        if APP_MODIFIERS.key(0).shift { screenshot_take(sex_pdx::screenshot::Rect::FULL); } else { screenshot_open(); }
    }
    true
}
/// A button while the selection shows: true when the selection took it.
pub(crate) unsafe fn screenshot_button(button: u8, pressed: bool) -> bool {
    if bg_apps_glue::button(button, pressed) { return true; }
    // The window menu: a right click on a title bar opens it (slice S1).
    if decorations_glue::button(button, pressed) { return true; }
    if meta_hub_glue::button(button, pressed) { return true; }
    // Desktop right-click context menu & open SilkBar menu dismissal.
    if silkbar_menus_glue::button(button, pressed) { return true; }
    if !SCREENSHOT.is_open() { return false; }
    if button == 1 {
        if pressed { SCREENSHOT.press(POINTER_X, POINTER_Y); screenshot_ui(true); }
        else if let Some(p) = SCREENSHOT.release(POINTER_X, POINTER_Y) { screenshot_finish(p); }
    } else if pressed && button == 3 {
        if let Some(p) = SCREENSHOT.key(false) { screenshot_finish(p); }
    }
    true
}
pub(crate) unsafe fn switcher_step(dir: i8) {
    if OVERVIEW.is_open() { overview_close(false); }
    let mut ordered = [0u64; sex_pdx::window_switcher::MAX_ENTRIES];
    // An open switcher keeps the order it opened with.
    let count = if SWITCHER.is_open() { 0 } else { switcher_windows(&mut ordered) };
    match SWITCHER.step(&ordered[..count], FOCUSED_SURFACE_ID, dir) {
        Some(sid) => { if sid != FOCUSED_SURFACE_ID { try_set_focus(sid); } switcher_publish(); }
        // No window on this workspace: the old frame walk (panels, consoles).
        None => focus_next_frame(),
    }
}
pub(crate) unsafe fn switcher_end(keep: bool) {
    let Some(sid) = SWITCHER.end(keep) else { return };
    if sid != 0 && sid != FOCUSED_SURFACE_ID { try_set_focus(sid); }
    if FOCUSED_SURFACE_ID != 0 { SWITCHER_RECENT.touch(FOCUSED_SURFACE_ID); }
    switcher_publish();
    sex_pdx::serial_record!("[shell.switcher.end] keep={} focus={}", keep as u8, FOCUSED_SURFACE_ID);
}

// ── Clipboard history (Super+V) ─────────────────────────────────────────────
// The broker keeps the last earlier copies (clipboard.rs). Super+V makes the
// previous one the clipboard again and names it in the panel; pressed again
// while that notice shows, it steps one further back, so Ctrl+V pastes it.
pub(crate) static mut CLIP_CYCLE: (u64, usize) = (0, 0);
pub(crate) unsafe fn clipboard_history_step() -> bool {
    let now = sex_pdx::get_ticks();
    let (last, presses) = CLIP_CYCLE;
    let total = CLIPBOARD.history_len();
    let mut text = [0u8; 120];
    let mut n = 0;
    fn put(text: &mut [u8; 120], part: &[u8], n: &mut usize) { let take = part.len().min(text.len() - *n); text[*n..*n + take].copy_from_slice(&part[..take]); *n += take; }
    if total == 0 {
        put(&mut text, b"Clipboard history is empty", &mut n);
        if notify_panel(&text[..n]) { NOTIFY_NOTICE_UNTIL = now + NOTIFY_SHOW_TICKS; }
        sex_pdx::serial_record!("[shell.clipboard.history] empty=1");
        return false;
    }
    let index = if last != 0 && now.wrapping_sub(last) < NOTIFY_SHOW_TICKS { presses.min(total - 1) } else { 0 };
    let Some(p) = CLIPBOARD.restore(index) else {
        sex_pdx::serial_record!("[shell.clipboard.history] busy=1");
        return false;
    };
    CLIP_CYCLE = (now, index + 1);
    put(&mut text, b"Clipboard: ", &mut n);
    // First line only, cut on a character boundary, with an ellipsis when cut.
    let body = CLIPBOARD.current_text().unwrap_or(b"");
    let line = body.iter().position(|&b| b == b'\n' || b == b'\r').map_or(body, |end| &body[..end]);
    let room = text.len() - n - 3;
    let mut cut = line.len().min(room);
    while cut > 0 && cut < line.len() && line[cut] & 0xC0 == 0x80 { cut -= 1; }
    put(&mut text, &line[..cut], &mut n);
    if cut < body.len() { put(&mut text, "…".as_bytes(), &mut n); }
    if notify_panel(&text[..n]) { NOTIFY_NOTICE_UNTIL = now + NOTIFY_SHOW_TICKS; }
    sex_pdx::serial_record!("[shell.clipboard.history] index={} total={} generation={} len={} owner={} hash={:#x}",
        index, total, p.generation, p.len, p.owner.pd, p.hash);
    true
}

/// A volume key: Bell keeps the volume and answers with the new state, which Shell
/// need not wait for. `step` 0 toggles mute.
pub(crate) unsafe fn volume_key(step:i8) {
    use sex_pdx::sound_mixer as mixer;
    let (action,a)=if step==0{(mixer::MUTE_MASTER,2)}else{(mixer::STEP_MASTER,step as i64 as u64)};
    let (status,_)=pdx_call(SLOT_BELL,mixer::OP_MIXER,action,a,0);
    if status==0{MEDIA_ASKS.push(media_keys::Ask::Volume);}
    sex_pdx::serial_record!("[shell.volume] step={} status={:#x}",step,status);
}
/// A microphone mute or gain key: Bell updates the mic state and answers with the
/// master state word, shown in the panel OSD. `step` 0 toggles mic mute.
/// A brightness key: the GPU's own backlight (Intel eDP: ACPI only asks a graphics
/// driver), and ACPI for panels the firmware drives itself.
pub(crate) unsafe fn brightness_key(up:bool) {
    let _=pdx_call(SLOT_DISPLAY,sex_pdx::power::OP_DISPLAY_BACKLIGHT,up as u64,0,0);
    let _=laptop_command(if up{Command::BrightnessUp}else{Command::BrightnessDown});
}
pub(crate) unsafe fn mic_volume_key(step:i8) {
    use sex_pdx::sound_mixer as mixer;
    let (action,a)=if step==0{(mixer::MUTE_MIC,2)}else{(mixer::STEP_MIC,step as i64 as u64)};
    let (status,_)=pdx_call(SLOT_BELL,mixer::OP_MIXER,action,a,0);
    if status==0{MEDIA_ASKS.push(media_keys::Ask::MicVolume);}
    sex_pdx::serial_record!("[shell.mic.volume] step={} status={:#x}",step,status);
}
/// Key repeat and Caps Lock as Ctrl from settings (repeat rate is per second).
pub unsafe fn keyboard_settings(delay_ms:u64,rate:u64,caps_as_ctrl:bool){
    KEY_REPEAT.configure(delay_ms,if rate==0{0}else{1000/rate});
    CAPS_AS_CTRL=caps_as_ctrl;
    sex_pdx::serial_record!("[shell.keyboard.settings] delay_ms={} interval_ms={} caps_as_ctrl={}",KEY_REPEAT.delay(),KEY_REPEAT.interval(),caps_as_ctrl as u8);
}
/// Asks Bell whether a program's sound plays; false if the request did not go out.
pub unsafe fn media_streaming_ask()->bool{
    let (status,_)=pdx_call(SLOT_BELL,sex_pdx::sound_mixer::OP_MIXER,sex_pdx::sound_mixer::STREAMING,0,0);
    status==0
}
/// The volume from settings to Bell; false if Bell did not take the request.
pub unsafe fn volume_restore(volume:u8)->bool{
    if net_time_owed()||wifi_popover_glue::answer_owed()||TRAY_WIFI_ASKED.is_some_and(|t| sex_pdx::get_ticks().saturating_sub(t) < 5_000){return false}
    let (status,_)=pdx_call(SLOT_BELL,sex_pdx::sound_mixer::OP_MIXER,sex_pdx::sound_mixer::SET_MASTER,volume.min(100) as u64,0);
    status==0&&MEDIA_ASKS.push(media_keys::Ask::Restore)
}
/// Mixer answers Shell asked for: what each is for, in Bell's answering order.
pub(crate) static mut MEDIA_ASKS:media_keys::Asks=media_keys::Asks::new();
/// A player key: Bell names the program it is for (the focused one if it plays).
pub(crate) unsafe fn player_key(code:u8){
    let focused=focused_program_participant().map_or(0,|p|p.subject.pd as u64);
    let (status,_)=pdx_call(SLOT_BELL,sex_pdx::sound_mixer::OP_MIXER,sex_pdx::sound_mixer::LAST_PLAYER,focused,0);
    if status==0{MEDIA_ASKS.push(media_keys::Ask::Player(code));}
    sex_pdx::serial_input_record!(("[shell.media.key] payload=redacted"); ("[shell.media.key] code={:#x} focused={} status={:#x}",code,focused,status));
}
// ── Panel tray ───────────────────────────────────────────────────────────
// Network, volume and battery icons in the bar; their click opens quick
// settings (volume slider, mute, network, battery, keyboard layout) and the
// clock opens a month calendar. Layouts are shared with Display through
// sex_pdx::tray (host-tested); Bell and sexnet answer asynchronously.
pub(crate) static mut TRAY: sex_pdx::tray::Status = sex_pdx::tray::Status::UNKNOWN;
pub(crate) static mut TRAY_VIEW: sex_pdx::tray::View = sex_pdx::tray::View { menu: sex_pdx::tray::Menu::None, month_offset: 0 };
pub(crate) static mut TRAY_REFRESHED: Option<u64> = None;
/// When Shell last asked sexnet, and whether a look is due. The kernel keeps
/// one undelivered reply per PD, so Bell and sexnet are asked one after the other.
pub(crate) static mut TRAY_WIFI_ASKED: Option<u64> = None;
pub(crate) static mut TRAY_WIFI_DUE: bool = false;
/// A refused ask is tried again from this tick on (the main loop's tray look).
pub(crate) static mut TRAY_WIFI_RETRY: u64 = 0;
/// Wi-Fi answers lost in a row; after three the next 30 s look asks again.
pub(crate) static mut TRAY_WIFI_LOST: u8 = 0;
/// How long the idle Shell may sleep while a tray answer is owed or a Wi-Fi look is
/// due, or while program tray items or cards are up: nothing else may wake it, a lost
/// answer is only noticed by `tray_tick`, and an ended program's item by its poll.
pub unsafe fn tray_wake() -> Option<u64> {
    let now = sex_pdx::get_ticks();
    if let Some(t) = TRAY_WIFI_ASKED { return Some((t + 5_000).saturating_sub(now).clamp(1, 1_000)); }
    if TRAY_WIFI_DUE { return Some(TRAY_WIFI_RETRY.saturating_sub(now).clamp(1, 1_000)); }
    [tray_items_glue::wake(), weather_glue::wake(), layout_plugin_glue::wake(), wifi_popover_glue::wake(), space_slide_glue::wake(), hot_corners_glue::wake()].into_iter().flatten().min()
}
/// A volume or mute click made while another answer was owed to Shell: sent once that
/// answer is in. The kernel keeps one unread reply per domain, so a second answer
/// arriving before Shell reads the first is lost (and the tray would show the old state).
pub(crate) static mut TRAY_OWED_VOLUME: Option<u8> = None;
pub(crate) static mut TRAY_OWED_MUTE: bool = false;
/// Whether an answer from Bell or sexnet may still be on its way to Shell.
pub(crate) unsafe fn tray_answer_owed() -> bool {
    MEDIA_ASKS.pending() || wifi_popover_glue::answer_owed() || TRAY_WIFI_ASKED.is_some_and(|t| sex_pdx::get_ticks().saturating_sub(t) < 5_000) || net_time_owed()
}
/// sexnet still owes the answer to network time on/off (`config_watch`).
pub static mut NET_TIME_ASKED: Option<u64> = None;
pub unsafe fn net_time_owed() -> bool { NET_TIME_ASKED.is_some_and(|t| sex_pdx::get_ticks().saturating_sub(t) < 5_000) }
/// The kernel keeps one unread answer for Shell: Bell's and sexnet's must not overlap.
pub unsafe fn answer_owed() -> bool { tray_answer_owed() }
/// sexnet's answer to network time on/off.
pub(crate) unsafe fn net_time_receive(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != 1 || NET_TIME_ASKED.is_none() || msg.caller_pd != TRAY_SEXNET_PD || msg.arg0 >> 56 == sex_pdx::wifi_status::TAG >> 56 { return false; }
    NET_TIME_ASKED = None;
    sex_pdx::serial_record!("[shell.network_time.answer] ok={}", (msg.arg0 == sex_pdx::network_time::OK) as u8);
    tray_send_owed();
    true
}
/// Sends a waiting volume or mute click once nothing else is owed.
pub(crate) unsafe fn tray_send_owed() {
    if tray_answer_owed() { return; }
    let (action, a, ask) = if let Some(v) = TRAY_OWED_VOLUME.take() { (sex_pdx::sound_mixer::SET_MASTER, v as u64, media_keys::Ask::Tray) }
        else if core::mem::take(&mut TRAY_OWED_MUTE) { (sex_pdx::sound_mixer::MUTE_MASTER, 2, media_keys::Ask::Tray) }
        else if let Some(mic_mute) = meta_hub_glue::take_owed_mic_mute() { (sex_pdx::sound_mixer::MUTE_MIC, mic_mute as u64, media_keys::Ask::MicVolume) }
        else { return };
    if pdx_call(SLOT_BELL, sex_pdx::sound_mixer::OP_MIXER, action, a, 0).0 == 0 { MEDIA_ASKS.push(ask); }
    sex_pdx::serial_record!("[shell.tray.owed.sent] action={} arg={}", action, a);
}
/// sexnet's PD, which answers Wi-Fi state.
pub(crate) const TRAY_SEXNET_PD: u32 = 13;
pub(crate) unsafe fn tray_publish() {
    use sex_pdx::tray;
    let label = keyboard_layout::active_label();
    let (status, _) = pdx_call(SLOT_DISPLAY, tray::OP_TRAY, TRAY.wire(), tray::label_wire(label.as_bytes()), TRAY_VIEW.wire());
    sex_pdx::serial_record!("[shell.tray] menu={} offset={} volume={} muted={} battery={} wifi={} layout={} status={:#x}", TRAY_VIEW.wire() & 0xFF, TRAY_VIEW.month_offset, TRAY.volume, TRAY.muted as u8, TRAY.battery.map_or(-1, |b| b as i32), TRAY.wifi, label, status);
}
/// Asks Bell and sexnet again and reads the battery; answers republish.
pub(crate) unsafe fn tray_refresh() {
    use sex_pdx::sound_mixer as mixer;
    TRAY_REFRESHED = Some(sex_pdx::get_ticks());
    if let Ok(p) = sex_pdx::power::sensors() { TRAY.battery = p.battery_percent; TRAY.charging = p.charging; TRAY.on_ac = p.on_ac; }
    TRAY_WIFI_DUE = true; TRAY_WIFI_LOST = 0;
    // Bell first; its answer asks sexnet (tray_volume).
    if !MEDIA_ASKS.pending() && pdx_call(SLOT_BELL, mixer::OP_MIXER, mixer::STATE, 0, 0).0 == 0 { MEDIA_ASKS.push(media_keys::Ask::Tray); }
    else { tray_ask_wifi(); }
    tray_publish();
}
pub(crate) unsafe fn tray_ask_wifi() {
    let now = sex_pdx::get_ticks();
    if !TRAY_WIFI_DUE || now < TRAY_WIFI_RETRY || MEDIA_ASKS.pending() || wifi_popover_glue::answer_owed() || net_time_owed() || TRAY_WIFI_ASKED.is_some_and(|t| now.saturating_sub(t) < 5_000) { return; }
    TRAY_WIFI_DUE = false;
    let status = pdx_call(sex_pdx::SLOT_NET, sex_pdx::wifi_status::OP, sex_pdx::wifi_status::STATE, 0, 0).0;
    TRAY_WIFI_ASKED = (status == 0).then_some(now);
    // Refused (sexnet not taking calls yet): still due, asked again shortly
    // rather than at the next 30 s look.
    if status != 0 { TRAY_WIFI_LOST = TRAY_WIFI_LOST.saturating_add(1); TRAY_WIFI_DUE = TRAY_WIFI_LOST < 3; TRAY_WIFI_RETRY = now + 500; sex_pdx::serial_record!("[shell.tray.wifi.retry] status={:#x} count={}", status, TRAY_WIFI_LOST); }
}
/// Every 30 s, and every 2 s while a tray menu shows.
pub(crate) unsafe fn tray_tick() {
    let lost = MEDIA_ASKS.expire(sex_pdx::get_ticks());
    if lost != 0 { sex_pdx::serial_record!("[shell.media.lost] asks={}", lost); }
    // Another answer filled Shell's one reply slot and sexnet's was dropped: ask again
    // now rather than at the next 30 s look.
    if TRAY_WIFI_ASKED.is_some_and(|t| sex_pdx::get_ticks().saturating_sub(t) >= 5_000) {
        TRAY_WIFI_ASKED = None; TRAY_WIFI_LOST = TRAY_WIFI_LOST.saturating_add(1); TRAY_WIFI_DUE = TRAY_WIFI_LOST < 3;
        sex_pdx::serial_record!("[shell.tray.wifi.lost] count={}", TRAY_WIFI_LOST);
        tray_ask_wifi();
    }
    // A look put off while Bell or network time owed Shell an answer, or refused.
    if TRAY_WIFI_DUE { tray_ask_wifi(); }
    // The first look waits for boot to settle (Bell, sexnet and the bar up).
    if TRAY_REFRESHED.is_none() && sex_pdx::get_ticks() < 8_000 { return; }
    tray_send_owed();
    let every = if TRAY_VIEW.menu == sex_pdx::tray::Menu::None { 30_000 } else { 2_000 };
    if TRAY_REFRESHED.map_or(true, |t| sex_pdx::get_ticks().saturating_sub(t) >= every) { tray_refresh(); }
}
pub(crate) unsafe fn tray_volume(word: u64) {
    use sex_pdx::sound_mixer as mixer;
    // A click still waiting to go to Bell keeps what it shows.
    if TRAY_OWED_VOLUME.is_none() { TRAY.volume = mixer::state_volume(word).min(100); }
    if !TRAY_OWED_MUTE { TRAY.muted = mixer::state_muted(word); }
    TRAY.sound = true;
    meta_hub_glue::sync_mixer_word(word);
    tray_publish();
    tray_send_owed();
    tray_ask_wifi();
}
pub(crate) unsafe fn tray_receive(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != 1 || TRAY_WIFI_ASKED.is_none() || msg.caller_pd != TRAY_SEXNET_PD || msg.arg0 >> 56 != sex_pdx::wifi_status::TAG >> 56 { return false; }
    TRAY_WIFI_ASKED = None; TRAY_WIFI_LOST = 0;
    TRAY.wifi = sex_pdx::wifi_status::State::of(msg.arg0).phase;
    tray_publish();
    tray_send_owed();
    true
}
/// Opens (or closes) a tray menu on its OS panel surface, closing the other one.
pub(crate) unsafe fn tray_toggle(menu: sex_pdx::tray::Menu) {
    use sex_pdx::tray::{self, Menu};
    silkbar_menus_glue::close("tray");
    let (w, bar, s) = (desktop_width() as usize, desktop_bar_height() as usize, sex_pdx::desktop_style::ui_scale() as usize);
    let rect = match menu {
        Menu::Quick => tray::Quick::new(w, bar, s).map(|q| q.panel),
        Menu::Calendar => tray::Calendar::new(w, bar, s).map(|c| c.panel),
        Menu::None => None,
    };
    let other_open = match menu { Menu::Quick => CLOCK_ACTIVE, _ => STATUS_ACTIVE };
    if other_open { tray_close(); }
    let Some((x, y, pw, ph)) = rect else { return };
    let (x, y, pw, ph) = (x as u32, y as u32, pw as u32, ph as u32);
    match menu {
        Menu::Quick => { toggle_os_panel(&mut STATUS_ACTIVE, PanelKind::Status, SURFACE_ID_STATUS, "status", x, y, pw, ph); }
        _ => { toggle_os_panel(&mut CLOCK_ACTIVE, PanelKind::Clock, SURFACE_ID_CLOCK, "clock", x, y, pw, ph); }
    }
    let open = if menu == Menu::Quick { STATUS_ACTIVE } else { CLOCK_ACTIVE };
    TRAY_VIEW = tray::View { menu: if open { menu } else { Menu::None }, month_offset: 0 };
    if open { tray_refresh(); } else { tray_publish(); }
}
pub(crate) unsafe fn tray_close() {
    if STATUS_ACTIVE { toggle_os_panel(&mut STATUS_ACTIVE, PanelKind::Status, SURFACE_ID_STATUS, "status", 0, 0, 0, 0); }
    if CLOCK_ACTIVE { toggle_os_panel(&mut CLOCK_ACTIVE, PanelKind::Clock, SURFACE_ID_CLOCK, "clock", 0, 0, 0, 0); }
    TRAY_VIEW = sex_pdx::tray::View::default();
    tray_publish();
}
/// A click below the bar while a tray menu shows.
pub(crate) unsafe fn tray_click(px: i32, py: i32) {
    use sex_pdx::tray::{self, CalendarHit, Menu, QuickHit};
    use sex_pdx::sound_mixer as mixer;
    let (w, bar, s) = (desktop_width() as usize, desktop_bar_height() as usize, sex_pdx::desktop_style::ui_scale() as usize);
    let (x, y) = (px.max(0) as usize, py.max(0) as usize);
    match TRAY_VIEW.menu {
        Menu::Quick => {
            let Some(q) = tray::Quick::new(w, bar, s) else { return tray_close() };
            let hit = q.hit(x, y);
            sex_pdx::serial_record!("[shell.tray.click] menu=quick hit={:?}", hit);
            let ask = match hit {
                QuickHit::Volume(v) => Some((mixer::SET_MASTER, v as u64)),
                QuickHit::Mute => Some((mixer::MUTE_MASTER, 2)),
                QuickHit::Layout => { let (label, _) = keyboard_layout::next(); sex_pdx::serial_record!("[shell.tray.layout] label={}", label); tray_publish(); None }
                QuickHit::Outside => { tray_close(); None }
                _ => None,
            };
            if let Some((action, a)) = ask {
                // Show the choice at once; Bell's answer confirms it.
                if action == mixer::SET_MASTER { TRAY.volume = a as u8; } else { TRAY.muted = !TRAY.muted; }
                // The latest volume wins; two mute clicks while waiting undo each other.
                if action == mixer::SET_MASTER { TRAY_OWED_VOLUME = Some(a as u8); } else { TRAY_OWED_MUTE = !TRAY_OWED_MUTE; }
                tray_send_owed();
                tray_publish();
            }
        }
        Menu::Calendar => {
            let Some(c) = tray::Calendar::new(w, bar, s) else { return tray_close() };
            let hit = c.hit(x, y);
            sex_pdx::serial_record!("[shell.tray.click] menu=calendar hit={:?}", hit);
            let offset = TRAY_VIEW.month_offset;
            TRAY_VIEW.month_offset = match hit {
                CalendarHit::Prev => offset.saturating_sub(1),
                CalendarHit::Next => offset.saturating_add(1),
                CalendarHit::Today => 0,
                CalendarHit::Outside => return tray_close(),
                CalendarHit::Inside => return,
            };
            tray_publish();
        }
        Menu::None => {}
    }
}
/// Escape closes an open tray menu.
pub(crate) unsafe fn tray_key(code: u8, value: u64) -> bool {
    if TRAY_VIEW.menu == sex_pdx::tray::Menu::None || code != 0x01 { return false; }
    if value == 1 { tray_close(); }
    true
}
/// Bell's answer to a volume key (shown in the panel) or a player key (delivered).
pub(crate) unsafe fn media_keys_receive(msg:&sex_pdx::PdxMessage)->bool{
    // The idle policy's question carries its own tag: never one of the asks in order.
    if msg.type_id==1&&msg.caller_pd==NOTIFY_BELL_PD&&sex_pdx::sound_mixer::is_streaming_reply(msg.arg0){lock::media_answer(msg.arg0&1!=0);return true}
    if msg.type_id!=1||msg.caller_pd!=NOTIFY_BELL_PD||!media_keys::is_mixer_answer(msg.arg0)||!MEDIA_ASKS.pending(){return false}
    let word=msg.arg0;
    match MEDIA_ASKS.pop(){
        // An answer from before a change still waiting is not what the person chose.
        Some(media_keys::Ask::Tray) if !media_keys::refused(word)=>tray_volume(word),
        Some(media_keys::Ask::Volume) if !media_keys::refused(word)=>{
            tray_volume(word);
            let mut text=[0u8;48];let n=media_keys::osd_text(word,&mut text);
            let shown=notify_panel(&text[..n]);
            if shown{NOTIFY_NOTICE_UNTIL=sex_pdx::get_ticks()+media_keys::OSD_TICKS;}
            sex_pdx::serial_record!("[shell.osd] text={} shown={}",core::str::from_utf8(&text[..n]).unwrap_or("?"),shown as u8);
            // Kept in settings, so the volume lasts across restarts.
            config_watch::changed_here(sex_config::id::VOLUME,sex_pdx::sound_mixer::state_volume(word) as i32);
        }
        Some(media_keys::Ask::MicVolume) if !media_keys::refused(word)=>{
            meta_hub_glue::sync_mixer_word(word);
            let mut text=[0u8;48];let n=media_keys::mic_osd_text(word,&mut text);
            let shown=notify_panel(&text[..n]);
            if shown{NOTIFY_NOTICE_UNTIL=sex_pdx::get_ticks()+media_keys::OSD_TICKS;}
            sex_pdx::serial_record!("[shell.osd] text={} shown={}",core::str::from_utf8(&text[..n]).unwrap_or("?"),shown as u8);
        }
        Some(media_keys::Ask::Player(code)) if !media_keys::refused(word)=>{
            let pd=media_keys::stream_pd(word);
            let to=APP_CUSTODY.iter().flatten().find(|e|e.target==pd&&!e.dead&&!e.retired).map(|e|e.surface).and_then(|sid|program_participant(sid));
            let sent=to.is_some_and(|d|APP_INPUT.push(app_input::Item{destination:d,input:app_input::Input::Key(sex_pdx::app_key::Key::new(code,false,false))}));
            if sent{app_input_poll();}
            sex_pdx::serial_record!("[shell.media.route] code={:#x} pd={} sent={}",code,pd,sent as u8);
        }
        Some(ask@(media_keys::Ask::Master|media_keys::Ask::Row(_)))=>{
            if matches!(ask, media_keys::Ask::Master) { meta_hub_glue::sync_mixer_word(word); }
            SOUND_PANEL.answer(ask,word);
            // The whole refresh is in: show it.
            if !MEDIA_ASKS.pending()&&SOUND_PANEL_NEXT.is_none()&&bell_frame_id().is_some(){bell_render_lane_text();}
        }
        Some(media_keys::Ask::Restore) if !media_keys::refused(word)=>{}
        ask=>sex_pdx::serial_record!("[shell.media.refused] ask={:?}",ask),
    }
    tray_send_owed();
    true
}
/// The sound panel in the notifications window: Bell's volumes, asked afresh.
pub(crate) static mut SOUND_PANEL:media_keys::SoundPanel=media_keys::SoundPanel::new();
/// The next of the panel's asks (0 the master, then each row): Bell keeps one answer
/// waiting for Shell, so they go one at a time, from the main loop.
pub(crate) static mut SOUND_PANEL_NEXT:Option<u8>=None;
pub(crate) unsafe fn sound_panel_refresh(){SOUND_PANEL_NEXT=Some(0);sound_panel_poll();}
pub(crate) unsafe fn sound_panel_poll(){
    use sex_pdx::sound_mixer as mixer;
    let Some(n)=SOUND_PANEL_NEXT else{return};
    if MEDIA_ASKS.pending(){return}
    let (ask,action,a)=if n==0{(media_keys::Ask::Master,mixer::STATE,0)}else{(media_keys::Ask::Row(n-1),mixer::STREAM,(n-1) as u64)};
    if pdx_call(SLOT_BELL,mixer::OP_MIXER,action,a,0).0!=0{return}
    MEDIA_ASKS.push(ask);
    SOUND_PANEL_NEXT=if (n as usize)<media_keys::ROWS{Some(n+1)}else{None};
}
/// A key while the notifications window has the focus; true when the panel took it.
pub(crate) unsafe fn sound_panel_key(code:u8,value:u64)->bool{
    if value==0{return matches!(code,0x48|0x50|0x4B|0x4D|0x32);}
    let (handled,change)=SOUND_PANEL.key(code);
    if let Some((row,b))=change{
        let status=pdx_call(SLOT_BELL,sex_pdx::sound_mixer::OP_MIXER,sex_pdx::sound_mixer::SET_STREAM,row as u64,b).0;
        if status==0{MEDIA_ASKS.push(media_keys::Ask::Row(row));}
        sex_pdx::serial_record!("[shell.sound.panel.set] row={} volume={} muted={} status={:#x}",row,b&0xFF,(b>>8)&1,status);
    }else if handled&&bell_frame_id().is_some(){bell_render_lane_text();}
    handled
}


