// SPDX-License-Identifier: GPL-3.0-only
//! Window-manager actions and desktop shortcuts.
use crate::*;

static mut KEY_REPEATING: bool = false;

// ── Window manager: Super chords, layouts, scratchpad (Hyprland/river/KDE) ──
// Policy and arithmetic live in wm.rs (host-tested); this is the glue to the
// shell's frames, scenes and focus.
pub(crate) static mut WM_CHORDS: wm::Chords = wm::Chords::with(shortcuts_glue::binding);
pub(crate) static mut WM_TILING: [wm::Tiling; ATLAS_MAX_SCENES] = [wm::Tiling::STARTING; ATLAS_MAX_SCENES];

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
unsafe fn wm_neighbour(dir: wm::Dir, tiled_only: bool) -> Option<(u32, u32, u64)> {
    let current = selected_frame_id()?;
    let mut frames = [(0u32, 0u64, wm::Rect::default()); MAX_FRAMES];
    let n = wm_visible_frames(&mut frames, tiled_only);
    let from = frames[..n].iter().position(|f| f.0 == current)?;
    let mut rects = [wm::Rect::default(); MAX_FRAMES];
    for i in 0..n { rects[i] = frames[i].2; }
    let to = wm::neighbour(&rects[..n], from, dir)?;
    Some((current, frames[to].0, frames[to].1))
}

pub(crate) unsafe fn wm_frame_flags(fid: u32) -> Option<u32> { FRAMES.iter().flatten().find(|f| f.frame_id == fid).map(|f| f.flags) }
unsafe fn wm_set_flag(fid: u32, flag: u32, on: bool) {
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
unsafe fn wm_scratchpad_toggle() -> bool {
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
pub(crate) unsafe fn wm_action(action: wm::WmAction) -> bool {
    use wm::WmAction as A;
    let before = (ACTIVE_SCENE_IDX, FOCUSED_SURFACE_ID);
    // Actions that move or reshape the focused window take it out of full
    // screen. Everything else (launcher, terminal, other Spaces, focus moves)
    // leaves it full screen; it steps aside while another window has focus.
    if fullscreen::surface().is_some() && matches!(action,
        A::MoveToWorkspace(_) | A::MoveToNextWorkspace | A::MoveToPrevWorkspace | A::Swap(_)
        | A::ToggleFloating | A::CycleLayout | A::ToggleMonocle | A::GrowMaster | A::ShrinkMaster
        | A::ToScratchpad) {fullscreen::clear();}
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
        A::Fullscreen => fullscreen::toggle(),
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
    // Shift, Ctrl and Alt are tracked on every edge, before anything below can take the
    // key: a Ctrl press that a workspace slide or a panel took left the Shell thinking Ctrl
    // was up, so the next Ctrl+N reached the program as a plain N (Tether, x17 v332).
    {let m=if CAPS_AS_CTRL && code==0x3a {0x1d} else {code};if matches!(m,0x2a|0x36|0x1d|0x61|0x38){APP_MODIFIERS.observe(m,value);}}
    if fullscreen::escape(code,value) {return true;}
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
    // The open context menu takes keys; Menu/Shift+F10 open the desktop's.
    if ruffle_glue::key(code,value) {return true;}
    // Shift+F10 reaches the focused program as the Menu key.
    let code=if ruffle_glue::menu_key(code){0x5D}else{code};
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
                    if matches!(code,0x0f|0x29|0x3b..=0x3e|0x41..=0x44|0x46|0x52|0x57|0x58|0x59){return false;}
                    // Ctrl shortcuts follow the letter on the key under the active layout.
                    let shortcut=if APP_MODIFIERS.key(code).control{keyboard_layout::shortcut_code(code)}else{code};
                    let Some(normalized)=app_input_key_code(destination,shortcut) else{return true};
                    if let Some(changed)=keyboard_layout::compose(APP_MODIFIERS.key(normalized),code,|k|{APP_INPUT.push(app_input::Item{destination,input:app_input::Input::Key(k)});}){
                        if changed{keyboard_preedit_notice();}app_input_poll();return true;
                    }
                    if keyboard_layout::preedit_cleared(){keyboard_preedit_notice();}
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
                    // F11 (way out) and Scroll Lock (summon Spindle) always stay Shell's.
                    let desktop_key=matches!(code,0x0f|0x29|0x3b..=0x3e|0x41..=0x44|0x46|0x52|0x57|0x58|0x59)
                        &&(code==0x57||code==0x46||wants&sex_pdx::app_key::DESKTOP_KEYS==0)
                        &&!(wants&sex_pdx::app_key::FUNCTION_KEYS!=0&&matches!(code,0x3b..=0x44|0x58));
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
                    if keyboard_layout::preedit_cleared(){keyboard_preedit_notice();}
                    let key=keyboard_layout::typing(APP_MODIFIERS.key(shortcut),code).with_keypad(keypad);
                    if !APP_INPUT.push_program_key(destination, key, KEY_REPEATING){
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
