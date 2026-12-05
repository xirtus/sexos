// SPDX-License-Identifier: GPL-3.0-only
//! Command palette: list, search, selection and execution.
use crate::*;

/// Words a launcher row is also found by, so "terminal" finds Spindle.
pub(crate) fn command_words(cmd: Command) -> &'static str {
    match cmd {
        Command::FocusSpindle => "terminal shell console command",
        Command::FocusQuil => "editor text notes write",
        Command::FocusLinen => "files folders documents",
        Command::FocusAtlas => "overview workspaces desktops",
        Command::FocusBell => "notifications alerts",
        Command::FocusCollar => "permissions privacy security",
        Command::FocusMesh => "system monitor tasks",
        Command::RestoreMinimized => "unhide show window",
        Command::ZoomToggle => "maximize fullscreen resize",
        Command::MinimizeFocused => "hide window",
        Command::FocusBrowser => "web internet html",
        Command::FocusProgram => "hello app program",
        Command::ShutDown => "power off halt",
        Command::Restart => "power restart",
        Command::BrightnessUp => "screen backlight brighter display",
        Command::BrightnessDown => "screen backlight dimmer darker display",
        Command::PowerSaver => "battery profile energy quiet",
        Command::PowerBalanced => "battery profile energy normal",
        Command::PowerPerformance => "battery profile fast speed",
        Command::Sleep => "suspend standby lid power",
        Command::ChargeStandard => "battery charging charge mode standard full 100",
        Command::ChargeAdaptive => "battery charging charge mode adaptive health",
        Command::ChargeLimit => "battery charging charge limit threshold health 80",
    }
}
/// COMMAND_LIST indexes that match the query, best first.
unsafe fn palette_order() -> ([usize; COMMAND_LIST.len()], usize) {
    let mut rows = [("", ""); COMMAND_LIST.len()];
    for (row, item) in rows.iter_mut().zip(COMMAND_LIST.iter()) {
        *row = (launcher_row_title(item.command, item.name), command_words(item.command));
    }
    let mut order = [0usize; COMMAND_LIST.len()];
    let n = launcher_search::rank(PALETTE_QUERY.as_str(), &rows, &mut order);
    (order, n)
}
/// Type-to-search keys while the launcher is open: letters, digits, space and
/// Backspace edit the query; J and K still choose rows until a search has
/// begun, the arrows always do; Esc clears a search before it closes; Enter
/// with no match does nothing. Returns true when the key was taken.
pub(crate) unsafe fn palette_search_intercept(scancode: u8) -> bool {
    // Enter with nothing matching does nothing, with or without Ctrl: the
    // hidden earlier selection must never run.
    // Voyeur's rows show once a search begins: Enter runs a command row through
    // the launcher's own path below and carries out any other result itself.
    if scancode==0x1C && !PALETTE_QUERY.is_empty() && !APP_MODIFIERS.key(scancode).control {
        match voyeur::enter() {voyeur::Enter::Command(i)=>COMMAND_PALETTE_SELECTED=i,voyeur::Enter::Done=>{toggle_command_palette();return true;},voyeur::Enter::NotShowing=>{}}
    }
    if scancode==0x1C && !PALETTE_QUERY.is_empty() && palette_order().1==0 {return true;}
    if APP_MODIFIERS.key(scancode).control {return false;}
    // Tab: the selected result's next action (open, open with, reveal, copy).
    if scancode==0x0F && !APP_MODIFIERS.key(scancode).alt && voyeur::cycle() {palette_render_list();return true;}
    let nav=matches!(scancode,0x24|0x25) && PALETTE_QUERY.is_empty();
    if !nav && palette_search_key(scancode) {return true;}
    if matches!(scancode,0x48|0x50) {
        if voyeur::step(if scancode==0x50 {1} else {-1}) {palette_render_list();return true;}
        if scancode==0x50 {palette_select_next();} else {palette_select_prev();}
        return true;
    }
    if scancode==0x01 && !PALETTE_QUERY.is_empty() {
        PALETTE_QUERY.clear();
        sex_pdx::serial_record!("[shell.launcher.search] query= matches={} top=- changed=1",COMMAND_LIST.len());
        palette_render_list();
        return true;
    }
    false
}
/// A typed character or Backspace while the launcher is open: refilter and
/// select the best match. Returns false for keys search does not take.
unsafe fn palette_search_key(code: u8) -> bool {
    let changed = if code == 0x0E { PALETTE_QUERY.pop() }
        else if let Some(c) = launcher_search::key_char_shifted(code, APP_MODIFIERS.key(code).shift) { PALETTE_QUERY.push(c) }
        else { return false };
    let (order, n) = palette_order();
    if n > 0 { COMMAND_PALETTE_SELECTED = order[0] as u8; }
    sex_pdx::serial_record!("[shell.launcher.search] query={} matches={} top={} changed={}",
        PALETTE_QUERY.as_str(), n, if n > 0 { COMMAND_LIST[order[0]].name } else { "-" }, changed as u8);
    voyeur::refresh(PALETTE_QUERY.as_str());
    palette_render_list();
    true
}

// ── K11: Command Palette Helpers ─────────────────────────────────────────────
// Shell-owned action router. Routes to existing SurfaceAction handlers.

/// Ensure a ShellFrame exists for the command palette in an empty FRAMES slot.
unsafe fn ensure_command_palette_frame() -> Option<u32> {
    for f in FRAMES.iter() {
        if let Some(frame) = f {
            if frame.frame_id == COMMAND_PALETTE_FRAME_ID {
                return Some(COMMAND_PALETTE_FRAME_ID);
            }
        }
    }
    for (slot_idx, slot) in FRAMES.iter_mut().enumerate() {
        if slot.is_none() {
            *slot = Some(ShellFrame {
                frame_id: COMMAND_PALETTE_FRAME_ID,
                active_tab: 0,
                tab_count: 1,
                tabs: {
                    let mut t: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] =
                        [None; MAX_TABS_PER_FRAME as usize];
                    t[0] = Some(ShellTab {
                        surface_id: SURFACE_ID_COMMAND_PALETTE,
                        title_id: 0,
                        flags: 0,
                    });
                    t
                },
                scene_id: ACTIVE_SCENE_IDX,
                flags: FRAME_FLAG_TOP_BAR,
                normal_x: COMMAND_PALETTE_BOOT_X,
                normal_y: COMMAND_PALETTE_BOOT_Y,
                normal_w: COMMAND_PALETTE_BOOT_W,
                normal_h: COMMAND_PALETTE_BOOT_H,
            });
            serial_println!("[command_palette.attach.frame] frame={} scene={} slot={}", COMMAND_PALETTE_FRAME_ID, ACTIVE_SCENE_IDX, slot_idx);
            serial_println!("[command_palette.attach.tab] frame={} tab=0 surface={}", COMMAND_PALETTE_FRAME_ID, SURFACE_ID_COMMAND_PALETTE);
            return Some(COMMAND_PALETTE_FRAME_ID);
        }
    }
    None
}

/// Return a deterministic muted color for a specific Command (not necessarily selected).
/// Used for non-selected row visuals in the palette list.
fn command_kind_color(cmd: Command) -> u32 {
    match cmd {
        Command::FocusSpindle => 0x00204060,        // muted teal (Spindle terminal)
        Command::FocusQuil => 0x00206060,          // muted cyan
        Command::FocusLinen => 0x00206040,         // muted green
        Command::FocusAtlas => 0x00503060,         // muted violet
        Command::FocusBell => 0x00604040,          // muted red
        Command::FocusCollar => 0x00406090,        // muted blue
        Command::FocusMesh => 0x00405070,          // muted steel
        Command::RestoreMinimized => 0x00605030,   // muted amber
        Command::ZoomToggle => 0x00306030,         // muted olive
        Command::MinimizeFocused => 0x00304030,    // muted slate
        Command::FocusBrowser => 0x00205550,        // native Browser teal
        Command::FocusProgram => 0x00504818,
        Command::ShutDown | Command::Restart => 0x00603030,
        Command::BrightnessUp | Command::BrightnessDown => 0x00605820,
        Command::PowerSaver | Command::PowerBalanced | Command::PowerPerformance | Command::Sleep | Command::ChargeStandard | Command::ChargeAdaptive | Command::ChargeLimit => 0x00305830,
    }
}

/// Return the accent color for the currently selected command in the palette.
/// Each command gets a distinctive color to provide visual feedback on selection.
fn command_palette_selected_accent() -> u32 {
    unsafe {
        let idx = COMMAND_PALETTE_SELECTED as usize;
        if idx >= COMMAND_LIST.len() {
            return 0x00404060; // default muted blue-grey
        }
        match COMMAND_LIST[idx].command {
            Command::FocusSpindle => 0x0040C0A0,       // teal (matching Spindle accent)
            Command::FocusQuil => 0x0040C0C0,          // cyan (matching QuilWorkspaceRef)
            Command::FocusLinen => 0x0040C080,         // green (matching Document)
            Command::FocusAtlas => 0x00A060C0,         // violet (matching MeshDiagnosticRef)
            Command::FocusBell => 0x00C06060,          // bright red
            Command::FocusCollar => 0x0060A0C0,        // bright blue
            Command::FocusMesh => 0x008080C0,          // bright steel
            Command::RestoreMinimized => 0x00C0A060,   // bright amber
            Command::ZoomToggle => 0x0080C060,         // bright olive
            Command::MinimizeFocused => 0x00708080,    // bright slate
            Command::FocusBrowser => 0x005ED9C3,        // native Browser teal
            Command::FocusProgram => 0x00F9E2AF,
            Command::ShutDown | Command::Restart => 0x00F38BA8,
            Command::BrightnessUp | Command::BrightnessDown => 0x00F9E2AF,
            Command::PowerSaver | Command::PowerBalanced | Command::PowerPerformance | Command::Sleep | Command::ChargeStandard | Command::ChargeAdaptive | Command::ChargeLimit => 0x00A6E3A1,
        }
    }
}

/// Render the command palette as a placeholder overlay.
/// Uses 0xEF fill rect with rect_index packing.
/// rect_index allocation (fits within sexdisplay MAX_RECTS=8):
///   0: header bar (selected command accent)
///   1: shared list background (neutral dark slate)
///   2: selected row highlight (full-width bright accent)
///   3-7: per-row left accent bars for the first five rows only
fn command_palette_geometry()->sex_pdx::desktop_style::chrome::Rect{
    chrome_metrics().centered_panel(desktop_width().max(0)as u32,desktop_height().max(0)as u32,COMMAND_PALETTE_BOOT_W,COMMAND_PALETTE_BOOT_H)
}
pub(crate) unsafe fn palette_render_list() {
    let r=command_palette_geometry();let(w,h)=(r.w,r.h);
    let m=chrome_metrics();let body=m.body(w,h);
    let metrics=launcher::ViewMetrics{ui:m.scale(),top:body.y,inset:body.x};
    // Each row borrows its own owned label until text() copies the bytes into
    // the Display outbox. No mutable scratch buffer is shared between rows.
    let mut reserve_labels=[None;COMMAND_LIST.len()];
    let mut rows=[launcher::Row{name:"",status:""};COMMAND_LIST.len()];
    for ((i,item),label) in COMMAND_LIST.iter().enumerate().zip(reserve_labels.iter_mut()) {
        let (available,status,reason)=palette_item_status(item.command);
        let base=match item.command {
            Command::FocusSpindle=>spindle_history_label(status,available,reason),
            Command::FocusLinen=>"FILES / BROWSE",
            Command::FocusAtlas=>"DESKTOP OVERVIEW",
            Command::FocusBell=>"NOTIFICATIONS",
            Command::FocusCollar=>"APP PERMISSIONS",
            Command::FocusMesh=>"SYSTEM OVERVIEW",
            Command::ZoomToggle=>"RESIZE CURRENT WINDOW",
            Command::MinimizeFocused=>"HIDE CURRENT WINDOW",
            Command::ShutDown=>"SAVE FILES, POWER OFF",
            Command::Restart=>"SAVE FILES, START AGAIN",
            Command::BrightnessUp|Command::BrightnessDown|Command::PowerSaver|Command::PowerBalanced|Command::PowerPerformance|Command::Sleep|Command::ChargeStandard|Command::ChargeAdaptive|Command::ChargeLimit=>status,
            _=>status,
        };
        let app=match item.command {
            Command::FocusSpindle=>Some(app_catalog::App::Spindle),
            Command::FocusQuil=>Some(app_catalog::App::Quil),
            Command::FocusBrowser=>Some(app_catalog::App::Browser),
            Command::FocusProgram=>Some(app_catalog::App::Program),
            _=>None,
        };
        // Preserve Spindle's active I/O and recovery messages. A reserve hint
        // uses one observation of the held edges and never authorizes activation.
        let hint=available && matches!(reason,"original_incarnation_live"|"boot_successor_ready")
            && (!matches!(item.command,Command::FocusSpindle)
                || reason!="original_incarnation_live" || base=="RUNNING / FOCUS");
        let count=if hint {app.and_then(app_reserve_remaining)}else{None};
        let fallback=if hint {launcher::reserve_label(base,available,reason,count)}else{base};
        *label=if hint {launcher::reserve_count_label(available,reason,count)}else{None};
        let visible_status=label.as_ref().map_or(fallback,launcher::ReserveCountLabel::as_str);
        rows[i]=launcher::Row{name:launcher_row_title(item.command,item.name),status:visible_status};
        serial_println!("[shell.palette.item] idx={} action={} available={} status={} reason={}",i,item.name,available as u8,status,reason);
    }
    // Type-to-search: only matching rows, best first, under the query.
    let (order,matches)=palette_order();
    let mut shown=[launcher::Row{name:"",status:""};COMMAND_LIST.len()];
    for (slot,&index) in shown.iter_mut().zip(order[..matches].iter()) {*slot=rows[index];}
    let selected=order[..matches].iter().position(|&i|i==COMMAND_PALETTE_SELECTED as usize).unwrap_or(0);
    let (matches,selected)=voyeur::rows(&rows,&mut shown).unwrap_or((matches,selected));
    let mut head=[0u8;40];let mut head_len=0;
    for &b in b"SEARCH: ".iter().chain(PALETTE_QUERY.as_str().as_bytes()).chain(b"_") {head[head_len]=b;head_len+=1;}
    let none=[launcher::Row{name:"No match",status:"BACKSPACE TO EDIT"}];
    let v=if PALETTE_QUERY.is_empty() {launcher::text_with_metrics(&rows[..COMMAND_LIST.len()],COMMAND_PALETTE_SELECTED as usize,w,h,launcher::DEFAULT_HEAD,metrics)}
        else if matches==0 {launcher::text_with_metrics(&none,0,w,h,[core::str::from_utf8(&head[..head_len]).unwrap_or(""),"ESC CLEARS THE SEARCH"],metrics)}
        else {launcher::text_with_metrics(&shown[..matches],selected,w,h,[core::str::from_utf8(&head[..head_len]).unwrap_or(""),"ARROWS CHOOSE  ENTER OPEN  TAB ACTION  ESC CLEAR"],metrics)};
    let rows=if PALETTE_QUERY.is_empty() {rows} else {let mut r=shown;if matches==0 {r[0]=none[0];} r};
    for index in 0..8 {pdx_call(SLOT_DISPLAY,0xEF,SURFACE_ID_COMMAND_PALETTE,0,(index as u64)<<56);}
    pdx_call(SLOT_DISPLAY,0xEF,SURFACE_ID_COMMAND_PALETTE,(m.title()as u64)<<32,
        (0x0022384Au64<<32)|((v.row_y.saturating_sub(m.title()) as u64)<<16)|w as u64);
    pdx_call(SLOT_DISPLAY,0xEF,SURFACE_ID_COMMAND_PALETTE,(v.row_y as u64)<<32,
        (1u64<<56)|(0x000C1420u64<<32)|(((v.rows as u32*v.row_h)as u64)<<16)|w as u64);
    for row in 0..v.rows {
        let index=v.first+row;let y=v.row_y+row as u32*v.row_h;
        if index==(if PALETTE_QUERY.is_empty() {COMMAND_PALETTE_SELECTED as usize} else {selected}) {
            pdx_call(SLOT_DISPLAY,0xEF,SURFACE_ID_COMMAND_PALETTE,(y as u64)<<32,
                (2u64<<56)|(0x002A4960u64<<32)|((v.row_h as u64)<<16)|w as u64);
        }
        pdx_call(SLOT_DISPLAY,0xEF,SURFACE_ID_COMMAND_PALETTE,(y as u64)<<32,
            (((row+3)as u64)<<56)|(0x005ED9C3u64<<32)|((v.row_h as u64)<<16)|3);
    }
    PALETTE_TEXT.queue(&v.bytes[..v.len],0x00F0F8FF,linen_text_delivery::Metadata{
        count:if PALETTE_QUERY.is_empty() {COMMAND_LIST.len()} else {matches.max(1)},first:v.first,rows:v.rows,
        selected:if PALETTE_QUERY.is_empty() {COMMAND_PALETTE_SELECTED as u64} else {selected as u64}});
    sex_pdx::serial_record!("[launcher.text.view] x={} y={} w={} h={} scale={} selected={} first={} rows={}",
        r.x,r.y,w,h,v.scale,COMMAND_PALETTE_SELECTED,v.first,v.rows);
    for row in 0..v.rows {let index=v.first+row;
        sex_pdx::serial_record!("[launcher.text.row] index={} row={} name={} status={}",index,row,rows[index].name,rows[index].status);
    }
    serial_println!("[command_palette.done] count={} selected={}",COMMAND_LIST.len(),COMMAND_PALETTE_SELECTED);
}

/// Render and call the 0xEC upsert for the command palette surface geometry.
pub(crate) unsafe fn palette_show() {
    if ensure_command_palette_frame().is_none() { return; }
    set_frame_minimized(COMMAND_PALETTE_FRAME_ID,false);
    set_lifecycle_state(SURFACE_ID_COMMAND_PALETTE,LifecycleState::Visible);
    let r=command_palette_geometry();
    // This protected keyboard overlay has no app-custody bounds entry.
    // Keep its descriptive frame bounds aligned with the submitted rectangle.
    for frame in FRAMES.iter_mut().flatten(){if frame.frame_id==COMMAND_PALETTE_FRAME_ID {
        frame.normal_x=r.x as i32;frame.normal_y=r.y as i32;frame.normal_w=r.w;frame.normal_h=r.h;
    }}
    PALETTE_VISIBILITY.set(linen_text_delivery::Operation { opcode:0xEC, surface:SURFACE_ID_COMMAND_PALETTE,
        packed:((r.y as u64)<<32)|r.x as u64,control:((r.h as u64)<<32)|r.w as u64 });
}

/// Toggle the command palette open/closed.
pub(crate) unsafe fn toggle_command_palette() -> bool {
    if COMMAND_PALETTE_OPEN {
        // Close palette — minimize the frame.
        COMMAND_PALETTE_OPEN = false;
        PALETTE_QUERY.clear();
        PALETTE_TEXT.cancel();
        serial_println!("[launcher.close] ok=1 reason=palette_closed");
        serial_println!("[shell.palette.statusbar] open=0 selected=0 available=0");
        // Phase 2: palette closed → packed=0.
        unsafe { send_silkbar_phase2_update(UpdateKind::SetPaletteState as u32, 0, 0); }
        let launcher_pending=LAUNCHER_FOCUS;
        minimize_frame(COMMAND_PALETTE_FRAME_ID);
        launcher_palette_closed(launcher_pending);
        // Retain even when already minimized or no frame metadata remains.
        PALETTE_VISIBILITY.set(linen_text_delivery::Operation {
            opcode:0xEE, surface:SURFACE_ID_COMMAND_PALETTE, packed:0, control:0 });
        // If frame doesn't exist yet, just mark closed.
        sex_pdx::serial_record!("[command_palette.close]");
        meta_hub_glue::sync_visibility();
        true
    } else {
        // Open palette — show the frame and render.
        COMMAND_PALETTE_OPEN = true;
        PALETTE_QUERY.clear();
        COMMAND_PALETTE_SELECTED = 0;
        palette_show();
        // Count available palette items for statusbar marker.
        let mut available_count: usize = 0;
        for item in COMMAND_LIST.iter() {
            if palette_item_status(item.command).0 {
                available_count += 1;
            }
        }
        serial_println!(
            "[shell.palette.statusbar] open=1 selected={} available={}",
            COMMAND_PALETTE_SELECTED,
            available_count
        );
        // Phase 2: palette open → packed(open=1 | selected<<1 | available<<9).
        let packed = 1u64
            | ((COMMAND_PALETTE_SELECTED as u64) << 1)
            | ((available_count as u64) << 9);
        unsafe { send_silkbar_phase2_update(UpdateKind::SetPaletteState as u32, packed, 0); }
        // ── Launcher markers: app subset (indices 0-6) ──
        let app_count: u8 = 8; // Existing seven app rows plus native Browser at index10.
        sex_pdx::serial_record!(
            "[launcher.open] count={} selected={} ok=1",
            app_count,
            COMMAND_PALETTE_SELECTED
        );
        sex_pdx::serial_record!(
            "[shell.palette.open] ok=1 selected={} count={}",
            COMMAND_PALETTE_SELECTED,
            COMMAND_LIST.len()
        );
        for (idx, item) in COMMAND_LIST.iter().enumerate() {
            sex_pdx::serial_record!("[shell.palette.item] idx={} name={} action={}",
                idx,
                item.name,
                item.command as u8
            );
            // ── Per-item availability status ─────────────────────────────
            let (avail, status_label, reason) = palette_item_status(item.command);
            serial_println!(
                "[shell.palette.status] idx={} action={} available={} status={} reason={}",
                idx,
                item.name,
                avail as u8,
                status_label,
                reason
            );
            // ── Launcher row: app subset only ──
            if idx < 7 || matches!(item.command,Command::FocusBrowser) {
                serial_println!(
                    "[launcher.row] idx={} app={} status={} available={}",
                    idx,
                    item.name,
                    status_label,
                    avail as u8
                );
            }
        }
        serial_println!("[command_palette.open]");
        meta_hub_glue::sync_visibility();
        true
    }
}

/// Advance selection to next command in the palette.
pub(crate) unsafe fn palette_select_next() {
    let count = COMMAND_LIST.len() as u8;
    if count <= 1 { return; }
    let old = COMMAND_PALETTE_SELECTED;
    if !PALETTE_QUERY.is_empty() {
        let (order,n)=palette_order();
        if let Some(to)=launcher_search::step(&order[..n],old as usize,1) {COMMAND_PALETTE_SELECTED=to as u8;}
        sex_pdx::serial_record!("[shell.palette.select] old={} new={}", old, COMMAND_PALETTE_SELECTED);
        palette_render_list();
        return;
    }
    let next = if COMMAND_PALETTE_SELECTED + 1 >= count { 0 } else { COMMAND_PALETTE_SELECTED + 1 };
    COMMAND_PALETTE_SELECTED = next;
    sex_pdx::serial_record!("[shell.palette.select] old={} new={}", old, next);
    serial_println!("[command_palette.select] index={}", next);
    serial_println!("[launcher.nav] old={} new={} count={}", old, next, count);
    palette_render_list();
    // Phase 2: palette selection changed.
    if COMMAND_PALETTE_OPEN {
        let packed = 1u64 | ((next as u64) << 1) | ((count as u64) << 9);
        send_silkbar_phase2_update(UpdateKind::SetPaletteState as u32, packed, 0);
    }
}

/// Move selection to previous command in the palette.
pub(crate) unsafe fn palette_select_prev() {
    let count = COMMAND_LIST.len() as u8;
    if count <= 1 { return; }
    let old = COMMAND_PALETTE_SELECTED;
    if !PALETTE_QUERY.is_empty() {
        let (order,n)=palette_order();
        if let Some(to)=launcher_search::step(&order[..n],old as usize,-1) {COMMAND_PALETTE_SELECTED=to as u8;}
        sex_pdx::serial_record!("[shell.palette.select] old={} new={}", old, COMMAND_PALETTE_SELECTED);
        palette_render_list();
        return;
    }
    let prev = if COMMAND_PALETTE_SELECTED == 0 { count - 1 } else { COMMAND_PALETTE_SELECTED - 1 };
    COMMAND_PALETTE_SELECTED = prev;
    sex_pdx::serial_record!("[shell.palette.select] old={} new={}", old, prev);
    serial_println!("[command_palette.select] index={}", prev);
    serial_println!("[launcher.nav] old={} new={} count={}", old, prev, count);
    palette_render_list();
    // Phase 2: palette selection changed.
    if COMMAND_PALETTE_OPEN {
        let packed = 1u64 | ((prev as u64) << 1) | ((count as u64) << 9);
        send_silkbar_phase2_update(UpdateKind::SetPaletteState as u32, packed, 0);
    }
}

/// Set while the palette runs a command because the user pressed Enter.
static mut PALETTE_FROM_KEY: bool = false;

pub(crate) unsafe fn palette_execute_from_key() -> bool {
    PALETTE_FROM_KEY = true;
    let ok = palette_execute_selected();
    PALETTE_FROM_KEY = false;
    ok
}
/// Asks the kernel to shut down or restart; Files flushes before power goes.
pub(crate) fn palette_power(cmd: Command) -> bool {
    let op=if cmd==Command::Restart {sex_pdx::power::RESTART} else {sex_pdx::power::OFF};
    let result=sex_pdx::power::request(op);
    sex_pdx::serial_record!("[shell.power.request] op={} ok={} status={:#x}",if op==sex_pdx::power::RESTART{"restart"}else{"off"},result.is_ok() as u8,result.err().unwrap_or(0));
    result.is_ok()
}
pub(crate) fn palette_item_status(cmd: Command) -> (bool, &'static str, &'static str) {
    match cmd {
        Command::FocusSpindle => spindle_launcher_status(),
        Command::FocusQuil => quil_launcher_status(),
        Command::FocusBrowser => browser_launcher_status(),
        Command::FocusProgram => program_launcher_status(),
        Command::ShutDown | Command::Restart => power_launcher_status(cmd),
        Command::BrightnessUp | Command::BrightnessDown | Command::PowerSaver | Command::PowerBalanced | Command::PowerPerformance | Command::Sleep | Command::ChargeStandard | Command::ChargeAdaptive | Command::ChargeLimit => laptop_launcher_status(cmd),
        Command::FocusLinen => {
            (true, "nonblocking_ready", "linen_fast_paint_nonblocking")
        }
        Command::FocusAtlas => {
            (true, "overlay_available", "atlas_overlay_available_even_if_old_exec_rejected")
        }
        Command::FocusBell => {
            (true, "ready", "proven_safe")
        }
        Command::FocusCollar => {
            (true, "ready", "proven_safe")
        }
        Command::FocusMesh => {
            (true, "ready", "proven_safe")
        }
        Command::RestoreMinimized => {
            unsafe {if first_minimized_frame_id().is_some() {(true,"RESTORE WINDOW","minimized_target_exists")}
                else {(false,"NO MINIMIZED WINDOW","requires_minimized_target")}}
        }
        Command::ZoomToggle => {
            (true, "ready", "proven_safe")
        }
        Command::MinimizeFocused => {
            (true, "ready", "proven_safe")
        }
    }
}

/// Execute the currently selected command by routing to its SurfaceAction.
pub(crate) unsafe fn palette_execute_selected() -> bool {
    let idx = COMMAND_PALETTE_SELECTED as usize;
    if idx >= COMMAND_LIST.len() {
        sex_pdx::serial_record!("[shell.palette.exec] idx={} action=INVALID ok=0 reason=oob", idx);
        return false;
    }
    let cmd = COMMAND_LIST[idx].command;
    let action_name = COMMAND_LIST[idx].name;
    let (available,status,reason)=palette_item_status(cmd);
    if !available {
        sex_pdx::serial_record!("[launcher.execute.denied] idx={} status={} reason={}",idx,status,reason);
        sex_pdx::serial_record!("[shell.palette.exec] idx={} action={} ok=0 reason={}",idx,action_name,reason);
        palette_render_list();
        return false;
    }
    sex_pdx::serial_record!("[command_palette.execute] cmd={} name={}", cmd as u8, COMMAND_LIST[idx].name);
    voyeur::launched(idx);

    // Route to existing SurfaceAction handler paths.
    // Each of these reuses the same match arms as keyboard-triggered actions.
    let ok = match cmd {
        Command::FocusSpindle => {
            let open_ok = open_spindle_in_active_scene();
            let sid = if open_ok {spindle_active_frame().map_or(SURFACE_ID_SPINDLE,|(_,frame)|frame)}else{0};
            serial_println!(
                "[shell.palette.focus.result] target=SPINDLE sid={} ok={}",
                sid,
                open_ok as u8
            );
            if open_ok {
                serial_println!("[spindle.launch.route.ok]");
            }
            open_ok
        }
        Command::FocusQuil => {
            let open_ok = open_quil_in_active_scene();
            let sid = if open_ok {quil_activation_info(false).map_or(SURFACE_ID_QUIL,|i|if i.state==2{i.surface}else{SURFACE_ID_QUIL})} else { 0 };
            serial_println!(
                "[shell.palette.focus.result] target=QUIL sid={} ok={}",
                sid,
                open_ok as u8
            );
            if open_ok {
                serial_println!("[quil.launch.route.ok]");
            }
            open_ok
        }
        Command::FocusBrowser => {
            let open_ok=open_browser_in_active_scene();
            let sid=if open_ok{browser_active_frame().map_or(0,|(_,frame)|frame)}else{0};
            sex_pdx::serial_record!("[shell.palette.focus.result] target=BROWSER sid={} ok={}",sid,open_ok as u8);
            open_ok
        }
        // Only a person's Enter turns the machine off; proofs walking the palette never do.
        Command::ShutDown | Command::Restart if !PALETTE_FROM_KEY => {
            sex_pdx::serial_record!("[shell.power.request] skipped=1 reason=not_from_key");
            false
        }
        Command::ShutDown | Command::Restart => palette_power(cmd),
        Command::BrightnessUp | Command::BrightnessDown | Command::PowerSaver | Command::PowerBalanced | Command::PowerPerformance | Command::Sleep | Command::ChargeStandard | Command::ChargeAdaptive | Command::ChargeLimit => laptop_command(cmd),
        Command::FocusProgram => {
            let open_ok=open_program_in_active_scene();
            sex_pdx::serial_record!("[shell.palette.focus.result] target=PROGRAM ok={}",open_ok as u8);
            open_ok
        }
        Command::FocusLinen => {
            if sex_pdx::display_boot::quiet_desktop() { return open_loom(); }
            // Proof guard removed: linen_paint_surface_fast() is non-blocking.
            let open_ok = open_linen_in_active_scene();
            let sid = if open_ok { SURFACE_ID_LINEN } else { 0 };
            serial_println!(
                "[shell.palette.focus.result] target=LINEN sid={} ok={}",
                sid,
                open_ok as u8
            );
            if open_ok {
                serial_println!("[linen.launch.route.ok]");
            }
            open_ok
        }
        Command::FocusAtlas => {
            atlas_toggle();
            let ok = try_set_focus(SURFACE_ID_ATLAS_OVERLAY);
            serial_println!(
                "[shell.palette.focus.result] target=ATLAS sid={} ok={}",
                SURFACE_ID_ATLAS_OVERLAY,
                ok as u8
            );
            ok
        }
        Command::FocusBell => {
            let open_ok = open_bell_in_active_scene();
            let sid = if open_ok { SURFACE_ID_BELL_PLACEHOLDER } else { 0 };
            serial_println!(
                "[shell.palette.focus.result] target=BELL sid={} ok={}",
                sid,
                open_ok as u8
            );
            open_ok
        }
        Command::FocusCollar => {
            let open_ok = open_collar_in_active_scene();
            let sid = if open_ok { SURFACE_ID_COLLAR } else { 0 };
            serial_println!(
                "[shell.palette.focus.result] target=COLLAR sid={} ok={}",
                sid,
                open_ok as u8
            );
            open_ok
        }
        Command::FocusMesh => {
            let open_ok = open_mesh_in_active_scene();
            let sid = if open_ok { SURFACE_ID_MESH } else { 0 };
            serial_println!(
                "[shell.palette.focus.result] target=MESH sid={} ok={}",
                sid,
                open_ok as u8
            );
            if open_ok {
                serial_println!("[mesh.launch.route.ok]");
            }
            open_ok
        }
        Command::RestoreMinimized => {
            access_handle_keyboard_action(SurfaceAction::RestoreMinimized)
        }
        Command::ZoomToggle => {
            access_handle_keyboard_action(SurfaceAction::AccessZoomToggle)
        }
        Command::MinimizeFocused => {
            access_handle_keyboard_action(SurfaceAction::AccessActivate)
        }
    };
    sex_pdx::serial_record!("[shell.palette.exec] idx={} action={} ok={} reason={}",
        idx,
        action_name,
        ok as u8,
        if ok { "ok" } else { "action_reject" }
    );
    // ── Launcher exec marker: app subset only ──
    if idx < 7 || matches!(cmd,Command::FocusBrowser) {
        serial_println!(
            "[launcher.exec] idx={} app={} ok={} reason={}",
            idx,
            action_name,
            ok as u8,
            if ok { "launched" } else { "action_reject" }
        );
    }
    let (avail, status_label, status_reason) = palette_item_status(cmd);
    serial_println!(
        "[shell.palette.exec.result] idx={} action={} ok={} status={} reason={}",
        idx,
        action_name,
        ok as u8,
        status_label,
        if ok { "executed" } else { status_reason }
    );
    ok
}
