// SPDX-License-Identifier: GPL-3.0-only
//! Command palette rendering, filtering, and action execution.

#[allow(unused_imports)]
use crate::*;

// ── K11: Command Palette Helpers ─────────────────────────────────────────────
// Shell-owned action router. Routes to existing SurfaceAction handlers.

/// Ensure a ShellFrame exists for the command palette in an empty FRAMES slot.
pub(crate) unsafe fn ensure_command_palette_frame() -> Option<u32> {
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
pub(crate) fn command_kind_color(cmd: Command) -> u32 {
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
        Command::LockSession => 0x00503858,
        Command::ToggleTheme => 0x00483868,
        Command::OpenGraft => 0x00285850,
    }
}

/// Return the accent color for the currently selected command in the palette.
/// Each command gets a distinctive color to provide visual feedback on selection.
pub(crate) fn command_palette_selected_accent() -> u32 {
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
            Command::LockSession => 0x00CBA6F7,
            Command::ToggleTheme => 0x00F5C2E7,
            Command::OpenGraft => 0x0094E2D5,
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
pub(crate) fn command_palette_geometry()->sex_pdx::desktop_style::chrome::Rect{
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
            Command::LockSession=>"LOCK SESSION",
            Command::ToggleTheme=>"SWITCH LIGHT / DARK THEME",
            Command::OpenGraft=>"GRAFT / PRUNE PACKAGES (PATCHWORK)",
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
    // Inline calculator (`=2+2*8`, `=(100-20)/4`, `0xff`) evaluates live at row 0.
    let calc_hit = palette_engine::eval_palette_query(PALETTE_QUERY.as_str());
    let (order,matches)=palette_order();
    let mut shown=[launcher::Row{name:"",status:""};COMMAND_LIST.len()];
    let (matches, selected) = if let Some(ref calc) = calc_hit {
        shown[0] = launcher::Row { name: calc.as_str(), status: "CALCULATOR  ENTER ACCEPT" };
        let keep = matches.min(COMMAND_LIST.len().saturating_sub(1));
        for (slot, &index) in shown[1..1 + keep].iter_mut().zip(order[..keep].iter()) {
            *slot = rows[index];
        }
        (1 + keep, 0usize)
    } else {
        for (slot,&index) in shown.iter_mut().zip(order[..matches].iter()) {*slot=rows[index];}
        let selected=order[..matches].iter().position(|&i|i==COMMAND_PALETTE_SELECTED as usize).unwrap_or(0);
        voyeur::rows(&rows,&mut shown).unwrap_or((matches,selected))
    };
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

/// Return per-item availability status tuple for a Command:
/// (available: bool, status_label: &str, reason: &str)
pub(crate) fn native_launcher_status(target:u32)->(bool,&'static str,&'static str) {
    unsafe {
        let Some(e)=APP_CUSTODY.iter().flatten().find(|e|e.target==target) else {return launcher::Status::Unavailable.presentation();};
        let expected=launcher::Identity{domain:e.target,task:e.task,surface:e.surface,coordinator:3};
        let catalog=sex_pdx::app_lifecycle::catalog(e.slot).ok().map(|c|launcher::Identity{
            domain:c.target_pd,task:c.task_id,surface:c.surface_id,coordinator:c.coordinator_pd});
        let evidence=match sex_pdx::app_lifecycle::info(e.slot) {
            Err(sex_pdx::app_lifecycle::LIVE)=>launcher::Evidence::Live,
            Err(sex_pdx::app_lifecycle::RETRY)=>launcher::Evidence::Retry,
            Ok(i)=>launcher::Evidence::Dead{domain:i.target_pd,task:i.task_id,required:i.required_mask,acked:i.acked_mask},
            Err(_)=>launcher::Evidence::Invalid,
        };
        launcher::resolve(expected,catalog,evidence,e.close_pending,e.dead||e.retired).presentation()
    }
}

pub(crate) fn launcher_live_action(target:u32)->Option<launcher::LiveAction>{
    if !native_launcher_status(target).0{return None}
    unsafe{
        let e=APP_CUSTODY.iter().flatten().find(|e|e.target==target&&!e.dead&&!e.retired&&!e.close_pending)?;
        let sid=e.shell_surface().unwrap_or(e.surface);
        let frame=FRAMES.iter().flatten().find(|f|f.tabs.iter().flatten().any(|t|t.surface_id==sid));
        Some(launcher::live_action(frame.map(|f|(f.scene_id,f.flags&FRAME_FLAG_MINIMIZED!=0,
            matches!(lifecycle_state(sid),Some(LifecycleState::Visible)))),ACTIVE_SCENE_IDX))
    }
}
pub(crate) fn launcher_row_title(command:Command,fallback:&'static str)->&'static str{
    if matches!(command,Command::FocusBrowser) && app_catalog::count(app_catalog::App::Browser)==1 {
        return browser_active_frame().and_then(|(target,_)|launcher_live_action(target)).map_or(fallback,|a|a.browser_title());
    }
    let (info,quil,browser)=match command{
        Command::FocusQuil=>(quil_activation_info(false).ok(),true,false),
        Command::FocusSpindle=>(spindle_activation_info(false).ok(),false,false),
        Command::FocusBrowser=>(browser_activation_info(false).ok(),false,true),
        _=>return fallback,
    };
    let Some(i)=info else{return fallback};
    if i.state==1{return if browser{launcher::LiveAction::Open.browser_title()}else{launcher::LiveAction::Open.title(quil)}}
    let target=if i.state==2{i.successor}else{
        let Some(row)=app_catalog::by_target(i.successor)else{return fallback};
        let Some(previous)=app_catalog::predecessor(row)else{return fallback};previous.target
    };
    launcher_live_action(target).map_or(fallback,|a|if browser{a.browser_title()}else{a.title(quil)})
}
/// An already accepted focus intent survives bounded held-query contention.
pub(crate) unsafe fn launcher_subject_live(target:u32,task:u32)->Option<bool>{
    let Some(e)=APP_CUSTODY.iter().flatten().find(|e|e.target==target&&e.task==task)else{return Some(false)};
    if e.dead||e.retired||e.close_pending{return Some(false)}
    match sex_pdx::app_lifecycle::catalog(e.slot){
        Ok(c)if(c.target_pd,c.task_id,c.surface_id,c.coordinator_pd)==(e.target,e.task,e.surface,3)=>{},
        Err(sex_pdx::app_lifecycle::RETRY|sex_pdx::ERR_SERVICE_NOT_READY)=>return None,
        _=>return Some(false),
    }
    match sex_pdx::app_lifecycle::info(e.slot){
        Err(sex_pdx::app_lifecycle::LIVE)=>Some(true),
        Err(sex_pdx::app_lifecycle::RETRY|sex_pdx::ERR_SERVICE_NOT_READY)=>None,
        _=>Some(false),
    }
}
pub(crate) unsafe fn launcher_action_record(target:u32,frame:u64,action:launcher::LiveAction,from:u8,activated:bool,ok:bool){
    let Some(e)=APP_CUSTODY.iter().flatten().find(|e|e.target==target)else{return};
    let visible=matches!(lifecycle_state(frame),Some(LifecycleState::Visible))
        &&frame_for_surface(frame).is_some_and(|fid|!frame_is_minimized(fid))&&desktop_content_ready(frame);
    let focused=visible&&FOCUSED_SURFACE_ID==frame&&LAST_DISPLAY_FOCUS_RESULT==Some((frame,0));
    let queued=activated||LAUNCHER_FOCUS.is_some_and(|p|p.frame==frame&&p.task==e.task);
    sex_pdx::serial_record!("[launcher.action] target={} task={} frame={} action={:?} from={} to={} visible={} focused={} activated={} queued={} accepted={} ok={} pixels=unconfirmed",
        e.target,e.task,frame,action,from,ACTIVE_SCENE_IDX,visible as u8,focused as u8,activated as u8,queued as u8,(ok||queued)as u8,(ok&&focused)as u8);
}
pub(crate) unsafe fn launcher_queue_focus(target:u32,frame:u64,action:launcher::LiveAction,from:u8,requested:bool)->bool{
    let Some(e)=APP_CUSTODY.iter().flatten().find(|e|e.target==target).copied()else{return false};
    let now=sex_pdx::get_ticks();
    LAUNCHER_FOCUS=Some(LauncherFocus{target,task:e.task,frame,action,from,to:ACTIVE_SCENE_IDX,
        expected_focus:FOCUSED_SURFACE_ID,requested,turns:0,start:now,last:now});true
}
/// Palette minimization may choose a real fallback focus itself. Preserve
/// that exact admission if it already selected the queued launcher target.
pub(crate) unsafe fn launcher_palette_closed(pending:Option<LauncherFocus>){
    let Some(mut p)=pending else{return};
    if p.expected_focus!=SURFACE_ID_COMMAND_PALETTE{return}
    p.expected_focus=FOCUSED_SURFACE_ID;
    if FOCUSED_SURFACE_ID==p.frame{
        match LAST_DISPLAY_FOCUS_RESULT{
            Some((frame,status))if frame==p.frame&&(status==0||status==sex_pdx::ERR_SERVICE_NOT_READY)=>p.requested=true,
            _=>{launcher_focus_cancel(p,"palette_focus");return},
        }
    }
    LAUNCHER_FOCUS=Some(p);
}
pub(crate) unsafe fn launcher_focus_discard(){
    if LAUNCHER_FOCUS.is_some_and(|p|p.requested){
        DISPLAY_FOCUS.observe(FOCUSED_SURFACE_ID,linen_text_delivery::Admission::Rejected(1));
    }
    LAUNCHER_FOCUS=None;
}
pub(crate) unsafe fn launcher_focus_current(p:LauncherFocus,now:u64)->bool{launcher_focus_stale(p,now).is_none()}
/// Why a queued focus no longer applies, if it does not.
pub(crate) unsafe fn launcher_focus_stale(p:LauncherFocus,now:u64)->Option<&'static str>{
    if !APP_CUSTODY.iter().flatten().any(|e|e.target==p.target&&e.task==p.task
        &&e.shell_surface().unwrap_or(e.surface)==p.frame&&!e.dead&&!e.retired&&!e.close_pending){return Some("subject")}
    if ACTIVE_SCENE_IDX!=p.to{return Some("workspace")}
    if FOCUSED_SURFACE_ID!=p.expected_focus{return Some("user_focus")}
    if !frame_for_surface(p.frame).is_some_and(|fid|!frame_is_minimized(fid)){return Some("minimized")}
    if !matches!(lifecycle_state(p.frame),Some(LifecycleState::Visible)){return Some("not_visible")}
    if now<p.last{return Some("clock")}
    if now.saturating_sub(p.start)>=2000{return Some("deadline")}
    if p.turns>=4096{return Some("stalled_clock")}
    None
}
pub(crate) unsafe fn launcher_focus_retry_ready(sid:u64)->bool{
    let Some(mut p)=LAUNCHER_FOCUS else{return true};
    if p.frame!=sid{return true}
    p.turns=p.turns.saturating_add(1);
    launcher_focus_current(p,sex_pdx::get_ticks())&&desktop_content_ready(sid)
        &&launcher_subject_live(p.target,p.task)==Some(true)
}
pub(crate) unsafe fn launcher_focus_cancel(p:LauncherFocus,reason:&str){
    let (blocker,sid)=desktop_content_blocker(p.frame);
    sex_pdx::serial_record!("[launcher.focus.cancel] target={} frame={} reason={} turns={} elapsed={} requested={} content={} content_sid={} display_focus={:?}",p.target,p.frame,reason,p.turns,sex_pdx::get_ticks().saturating_sub(p.start),p.requested as u8,blocker,sid,LAST_DISPLAY_FOCUS_RESULT);
    LAUNCHER_FOCUS=None;
    if p.requested{DISPLAY_FOCUS.observe(p.frame,linen_text_delivery::Admission::Rejected(1));}
    launcher_action_record(p.target,p.frame,p.action,p.from,false,false);
}
/// Only focus remains pending. Reparent, restore and activation are never
/// replayed. A changed user focus/workspace or exact lifecycle fence cancels.
pub(crate) unsafe fn launcher_focus_poll(){
    // The deadline bounds the wait in ticks; turns only bound polls while the
    // tick clock is not advancing. Counting every poll made a slow but live
    // content commit exhaust the bound long before the deadline.
    let Some(mut p)=LAUNCHER_FOCUS else{return};let now=sex_pdx::get_ticks();
    if now>p.last{p.turns=0;}p.turns=p.turns.saturating_add(1);
    if let Some(reason)=launcher_focus_stale(p,now){launcher_focus_cancel(p,reason);return}
    p.last=now;LAUNCHER_FOCUS=Some(p);
    match launcher_subject_live(p.target,p.task){
        None=>return,Some(false)=>{launcher_focus_cancel(p,"subject_not_live");return},Some(true)=>{},
    }
    if !desktop_content_ready(p.frame){return}
    if !p.requested{
        LAST_DISPLAY_FOCUS_RESULT=None;
        if !try_set_focus_inner(p.frame,false){launcher_focus_cancel(p,"focus_request");return}
        p.requested=true;p.expected_focus=FOCUSED_SURFACE_ID;LAUNCHER_FOCUS=Some(p);
    }
    if !desktop_content_ready(p.frame){return}
    match LAST_DISPLAY_FOCUS_RESULT{
        Some((frame,0))if frame==p.frame=>{LAUNCHER_FOCUS=None;launcher_action_record(p.target,p.frame,p.action,p.from,false,true);},
        Some((frame,error))if frame==p.frame&&error==sex_pdx::ERR_SERVICE_NOT_READY=>{},
        _=>{launcher_focus_cancel(p,"display_result");},
    }
}
/// Only an exact held live incarnation may move its existing frame. None
/// means its asynchronous initial registration/frame creation is still needed.
pub(crate) unsafe fn launcher_focus_existing(target:u32,frame:u64,chosen:Option<launcher::LiveAction>)->Option<bool>{
    let Some(e)=APP_CUSTODY.iter().flatten().find(|e|e.target==target).copied()else{return Some(false)};
    let Some(row)=app_catalog::by_surface(e.target,e.surface)else{return Some(false)};
    if row.lifecycle_slot!=e.slot || row.frame()!=frame
        || e.shell_surface().unwrap_or(e.surface)!=frame || !native_launcher_status(target).0{return Some(false)}
    launcher_focus_discard();
    let Some(fid)=frame_for_surface(frame)else{return None};
    let Some(from)=FRAMES.iter().flatten().find(|f|f.frame_id==fid).map(|f|f.scene_id)else{return Some(false)};
    let effect=launcher::live_action(Some((from,frame_is_minimized(fid),matches!(lifecycle_state(frame),Some(LifecycleState::Visible)))),ACTIVE_SCENE_IDX);
    let action=chosen.unwrap_or(effect);
    let mut ok=true;
    if from!=ACTIVE_SCENE_IDX{ok=reparent_frame_to_scene(fid,ACTIVE_SCENE_IDX,"launcher_bring_here");}
    if ok&&frame_is_minimized(fid){ok=restore_minimized_frame_inner(fid,false);}
    // A group's background tab is Visible but hidden: switch to it first.
    if ok&&layouts_glue::behind(frame).is_some(){ok=layouts_glue::show(frame);}
    else if ok&&!matches!(lifecycle_state(frame),Some(LifecycleState::Visible)){
        ok=set_lifecycle_state(frame,LifecycleState::Visible);
        if let Some((x,y,w,h))=get_surface_bounds(frame){
            pdx_call(SLOT_DISPLAY,0xEC,frame,((y as u32 as u64)<<32)|x as u32 as u64,((h as u64)<<32)|w as u64);
            update_local_geometry(frame,x,y,w,h);send_frame_tab_info(fid);tile_active_scene_frames();
        }else{ok=false;}
    }
    // Full/denied frame admission cannot become a successful focus receipt.
    // Existing desktop state ownership retains the actual pending create.
    if ok&&!desktop_content_ready(frame){
        ok=launcher_queue_focus(target,frame,action,from,false);
        launcher_action_record(target,frame,action,from,false,false);return Some(ok)
    }
    if ok{LAST_DISPLAY_FOCUS_RESULT=None;ok=try_set_focus_inner(frame,false);}
    if ok&&(LAST_DISPLAY_FOCUS_RESULT==Some((frame,sex_pdx::ERR_SERVICE_NOT_READY))||!desktop_content_ready(frame)){
        ok=launcher_queue_focus(target,frame,action,from,true);
        launcher_action_record(target,frame,action,from,false,false);return Some(ok)
    }
    ok=ok&&LAST_DISPLAY_FOCUS_RESULT==Some((frame,0));
    launcher_action_record(target,frame,action,from,false,ok);Some(ok)
}

// Resolve the ordered, finite BOOT chain. Errors never skip a grant or
// resurrect an older identity. Tasks come from immutable lifecycle catalogs.
pub(crate) fn quil_activation_edge(slot:usize,target:u32,surface:u64,lifecycle:usize,commit:bool)->Result<sex_pdx::app_lifecycle::ActivationInfo,u64>{
    use sex_pdx::app_lifecycle as a;
    let i=a::activation(slot,commit)?;
    let e=unsafe{APP_CUSTODY.iter().flatten().find(|e|e.target==target&&e.slot==lifecycle).copied()}.ok_or(a::DENIED)?;
    if (i.successor,i.task,i.surface)!=(e.target,e.task,e.surface)||e.surface!=surface||i.state>3{return Err(a::DENIED)}
    Ok(i)
}
/// Iterate only the ordered BOOT grants. An error never skips a reservation.
pub(crate) fn app_activation_info(app:app_catalog::App,commit:bool)->Result<sex_pdx::app_lifecycle::ActivationInfo,u64>{
    use sex_pdx::app_lifecycle as a;
    for row in app_catalog::INCARNATIONS.iter().filter(|row|row.app==app&&row.ordinal!=0){
        let slot=row.activation_slot.ok_or(a::DENIED)?;
        let info=quil_activation_edge(slot,row.target,row.surface,row.lifecycle_slot,false)?;
        if info.state==3&&row.ordinal as usize+1<app_catalog::count(app){continue}
        return if commit{quil_activation_edge(slot,row.target,row.surface,row.lifecycle_slot,true)}else{Ok(info)};
    }Err(a::DENIED)
}
/// Reserve counts describe exact grant observations; they cannot activate a task.
pub(crate) fn app_reserve_remaining(app:app_catalog::App)->Option<u8>{
    let mut remaining=0u8;let mut previous=None;
    for row in app_catalog::INCARNATIONS.iter().filter(|row|row.app==app&&row.ordinal!=0){
        let info=quil_activation_edge(row.activation_slot?,row.target,row.surface,row.lifecycle_slot,false).ok()?;
        if previous.is_some_and(|state|state!=3)&&info.state!=0{return None}
        if info.state<=1{remaining=remaining.checked_add(1)?;}previous=Some(info.state);
    }Some(remaining)
}
pub(crate) fn app_launcher_status(app:app_catalog::App)->(bool,&'static str,&'static str){
    match app_activation_info(app,false){
        Ok(i)if i.state==1=>(true,"REOPEN / RESERVED INSTANCE","boot_successor_ready"),
        Ok(i)if i.state==2=>native_launcher_status(i.successor),
        Ok(i)if i.state==3=>(false,"CLOSED / RESERVE EXHAUSTED","boot_reserve_exhausted"),
        Ok(i)=>{
            let Some(previous)=app_catalog::by_target(i.successor).and_then(app_catalog::predecessor)else{return launcher::Status::Unavailable.presentation()};
            let status=native_launcher_status(previous.target);
            if status.2=="no_boot_successor"{(false,"CLEANING / PLEASE WAIT","predecessor_cleanup_pending")}else{status}
        },
        Err(_)=>launcher::Status::Unavailable.presentation(),
    }
}
pub(crate) fn app_route_slot(app:app_catalog::App,fallback:u64)->u64{
    match app_activation_info(app,false){
        Ok(i)if i.state==2=>app_catalog::by_surface(i.successor,i.surface).filter(|row|row.app==app).map_or(fallback,|row|row.route_slot),
        _=>fallback,
    }
}
// Native Browser uses the same finite held activation grants, never WebStub205.
pub(crate) fn browser_activation_info(commit:bool)->Result<sex_pdx::app_lifecycle::ActivationInfo,u64>{app_activation_info(app_catalog::App::Browser,commit)}
pub(crate) fn browser_launcher_status()->(bool,&'static str,&'static str){
    if app_catalog::count(app_catalog::App::Browser)==1 {
        native_launcher_status(app_catalog::boot_incarnation(app_catalog::App::Browser).target)
    }else{app_launcher_status(app_catalog::App::Browser)}
}
pub(crate) fn browser_reserve_label(fallback:&'static str,available:bool,reason:&str)->&'static str{
    launcher::reserve_label(fallback,available,reason,app_reserve_remaining(app_catalog::App::Browser))
}
/// Presentation lookup only. Actual input retains its captured participant;
/// this never retargets an old key, clipboard request, close, or viewport notice.
pub(crate) fn browser_active_frame()->Option<(u32,u64)>{
    let row=if app_catalog::count(app_catalog::App::Browser)==1 {
        app_catalog::boot_incarnation(app_catalog::App::Browser)
    }else{
        let info=browser_activation_info(false).ok()?;
        let successor=app_catalog::by_surface(info.successor,info.surface).filter(|r|r.app==app_catalog::App::Browser)?;
        match info.state {2=>successor,0=>app_catalog::predecessor(successor)?,_=>return None}
    };
    if row.app!=app_catalog::App::Browser || !native_launcher_status(row.target).0{return None}
    Some((row.target,row.frame()))
}
/// The reserved row must consume its ordinary BOOT edge before later ordinary
/// rows can advance. This activates only the bounded idle stub, never a loaded
/// recorder image or any recording consent. It is not an activation fork.
pub(crate) fn recorder_idle_poll(){
    use sex_pdx::{app_lifecycle as a,desktop_recording as w};
    if !w::ENABLED{return}
    let Some(row)=app_catalog::by_target(w::TARGET)else{return};
    let Some(slot)=row.activation_slot else{return};
    if a::activation(slot,false).is_ok_and(|info|info.source_pinned&&info.successor==w::TARGET&&info.surface==row.surface&&info.state==a::ACTIVATION_READY){
        if let Ok(info)=a::activation(slot,true){sex_pdx::serial_record!("[record.idle.launch] target={} task={} surface={} capture=0",info.successor,info.task,info.surface);}
    }
}
pub(crate) static mut PROGRAM_REBIRTH: Option<usize> = None;
/// What each program row can do right now, from the rows' own held grants.
pub(crate) fn program_rows()->impl Iterator<Item=(&'static app_catalog::Incarnation,usize,u64)>{
    app_catalog::INCARNATIONS.iter().filter(|row|row.app==app_catalog::App::Program&&row.ordinal!=0)
        .filter(|row|restricted_pool::normal()&&!restricted_routes::busy()&&!restricted_pool::reserved(row.target)||!restricted_routes::busy()&&restricted_pool::fresh_when_lost(row.target))
        .filter(|row|!sex_pdx::desktop_recording::ENABLED||row.target!=sex_pdx::desktop_recording::TARGET)
        .filter(|row|row.ordinal<=sex_pdx::pixel_region::SMALL_MACHINE_ROWS||roomy_machine())
        .filter_map(|row|{let slot=row.activation_slot?;let info=sex_pdx::app_lifecycle::activation(slot,false).ok()?;Some((row,slot,info.state))})
}
pub(crate) fn program_launcher_status()->(bool,&'static str,&'static str){
    use sex_pdx::app_lifecycle as a;
    if program_rows().any(|(_,_,state)|matches!(state,a::ACTIVATION_READY|a::ACTIVATION_REUSABLE|a::ACTIVATION_ACTIVE)){(true,"RUN PROGRAM","program_ready")}
    else{(false,"CLEANING / PLEASE WAIT","program_cleanup_pending")}
}
/// Start a program on a fully cleaned or fresh row, side by side with any others.
/// Only when every row is in use does this focus one of them.
pub(crate) unsafe fn open_program_in_active_scene()->bool{
    use sex_pdx::app_lifecycle as a;
    if PROGRAM_REBIRTH.is_some(){return true}
    // A row that ran before goes first, as for `run`, so fresh rows wait for crowds.
    if let Some((_,slot,_))=program_rows().find(|(_,_,state)|*state==a::ACTIVATION_REUSABLE){
        launcher_focus_discard();
        if a::rebirth(slot).is_err(){return false}
        PROGRAM_REBIRTH=Some(slot);
        return true;
    }
    if let Some((row,slot,_))=program_rows().find(|(_,_,state)|*state==a::ACTIVATION_READY){
        launcher_focus_discard();
        let active=match a::activation(slot,true){Ok(active)=>active,Err(status)=>{sex_pdx::serial_record!("[shell.program.denied] reason=commit status={}",status);return false}};
        if active.state!=a::ACTIVATION_ACTIVE {return false}
        sex_pdx::serial_record!("[shell.program.launch] target={} task={} surface={}",active.successor,active.task,active.surface);
        launcher_action_record(active.successor,row.frame(),launcher::LiveAction::Open,ACTIVE_SCENE_IDX,true,true);
        return true;
    }
    if let Some((row,_,_))=program_rows().find(|(_,_,state)|*state==a::ACTIVATION_ACTIVE){
        return launcher_focus_existing(row.target,row.frame(),None).unwrap_or(true);
    }
    false
}
/// Rows past `SMALL_MACHINE_ROWS` have pixels only where BOOT found room for them
/// (`pixel_region::ROOMY_BYTES` free). Program memory free now is less than BOOT saw,
/// and a 512 MiB margin covers memory BOOT hands back later, so this never offers a row
/// BOOT gave no pixels. Asked once: the answer cannot change.
pub(crate) fn roomy_machine()->bool{
    static ROOMY:core::sync::atomic::AtomicU8=core::sync::atomic::AtomicU8::new(0);
    use core::sync::atomic::Ordering::Relaxed;
    if ROOMY.load(Relaxed)==0{
        let roomy=sex_pdx::system_stats::overview().is_some_and(|o|o.free_pages.saturating_mul(4096)>=sex_pdx::pixel_region::ROOMY_BYTES+(512<<20));
        ROOMY.store(1+roomy as u8,Relaxed);
    }
    ROOMY.load(Relaxed)==2
}
/// Why no row is free, row by row, for the log a refusal leaves.
pub(crate) fn program_rows_record(){
    use sex_pdx::app_lifecycle as a;
    let mut states=[0u8;app_catalog::COUNT];let mut n=0;
    for row in app_catalog::INCARNATIONS.iter().filter(|r|r.app==app_catalog::App::Program&&r.ordinal!=0){
        let state=row.activation_slot.and_then(|slot|a::activation(slot,false).ok()).map_or(9,|i|i.state as u8);
        if n<states.len(){states[n]=b'0'+state.min(9);n+=1;}
    }
    sex_pdx::serial_record!("[shell.program.denied] reason=no_free_row rows={} pool_normal={} pool_lost={} routes_busy={}",
        core::str::from_utf8(&states[..n]).unwrap_or("?"),restricted_pool::normal() as u8,restricted_pool::lost() as u8,restricted_routes::busy() as u8);
}
/// A row a disk program can start on, if any: one that ran before first, so fresh
/// rows stay for when several programs are open at once.
pub(crate) fn program_free_row()->Option<(&'static app_catalog::Incarnation,usize,u64)>{
    use sex_pdx::app_lifecycle as a;
    program_rows().find(|(_,_,state)|*state==a::ACTIVATION_REUSABLE).or_else(||program_rows().find(|(_,_,state)|*state==a::ACTIVATION_READY))
}
pub(crate) static mut PROGRAM_READING: bool = false;
/// Background copies still to start from the file Files last read, and its length.
pub(crate) static mut RECORD_SPAWN_LEFT: u64 = 0;
pub(crate) static mut RECORD_SPAWN_WANTED: u64 = 0;
pub(crate) static mut RECORD_SPAWN_LEN: u64 = 0;
/// A few at a time, so starting thousands never stalls the desktop.
pub(crate) unsafe fn record_spawn_poll(){
    use sex_pdx::program_store as store;
    if RECORD_SPAWN_LEFT==0{return}
    let (status,made,live)=store::record_call(store::RECORD_START,RECORD_SPAWN_LEN,RECORD_SPAWN_LEFT);
    if status!=0||made==0{
        sex_pdx::serial_record!("[shell.records.spawn.ended] left={} status={} live={}",RECORD_SPAWN_LEFT,status,live);
        program_refused(if status==0{store::NO_MORE_RECORDS}else{store::NOT_A_PROGRAM});
        RECORD_SPAWN_LEFT=0;return;
    }
    RECORD_SPAWN_LEFT-=made;
    if RECORD_SPAWN_LEFT==0{sex_pdx::serial_record!("[shell.records.spawned] live={}",live);}
}
/// A run started from a file, waiting to tell Files where it runs.
pub(crate) static mut PROGRAM_BIND_PENDING: bool = false;
/// The person asked for the run being started to reach the network.
pub(crate) static mut PROGRAM_NETWORK: bool = false;
/// Files may then serve the program its own folder, and the network service talk to
/// it if the person asked, for this run alone.
pub(crate) fn program_bind(target:u32,task:u32){
    unsafe{autofill_routes::bound(target,task); bg_apps_glue::note_bound_target(target); }
    attached_record(target,task);
    let _=pdx_call(sex_pdx::program_store::SHELL_ROUTE_SLOT,sex_pdx::program_store::OP_BIND,target as u64,task as u64,0);
    program_notify::bound(target);
    let network=unsafe{core::mem::take(&mut PROGRAM_NETWORK)};
    if network{let _=pdx_call(sex_pdx::web::SHELL_SLOT,sex_pdx::program_store::OP_BIND,target as u64,task as u64,0);}
    unsafe{launch_started(target,task,network);}
}
/// Tells whoever asked why: the program that started the run, or Spindle, where the
/// person who typed `run` is looking.
pub(crate) fn program_refused(code:u32){
    if unsafe{reader_glue::voice_refused(code)}{return}
    if unsafe{weather_glue::refused(code)}{return}
    if unsafe{layout_plugin_glue::refused(code)}{return}
    if let Some((parent,_,cookie))=unsafe{LAUNCH_ASKER.take()}{unsafe{LAUNCH_HIDDEN=false;}launch_send(parent,sex_pdx::launch::Event::Refused{cookie,code});return}
    let _=pdx_call(spindle_route_slot(),sex_pdx::program_store::OP_REFUSED,code as u64,0,0);
}
/// A run one program started for another (sex_pdx::launch): who asked, its own name for
/// the run, the child once it runs, and the status the child reported.
#[derive(Clone,Copy)]
pub(crate) struct LaunchRun{pub(crate) parent:u32,pub(crate) parent_task:u32,pub(crate) cookie:u32,pub(crate) child:u32,pub(crate) child_task:u32,pub(crate) status:Option<u32>,pub(crate) ended:Option<u64>}
/// How long an ended child's status may still arrive: its last word can reach Shell
/// after the kernel's notice that it ended.
pub(crate) const LAUNCH_STATUS_GRACE:u64=250;
pub(crate) static mut LAUNCH_RUNS:[Option<LaunchRun>;sex_pdx::launch::MAX_RUNS]=[None;sex_pdx::launch::MAX_RUNS];
/// The program whose run is being read now: (row, task, cookie).
pub(crate) static mut LAUNCH_ASKER:Option<(u32,u32,u32)>=None;
/// The run being read now is a hidden helper.
pub(crate) static mut LAUNCH_HIDDEN:bool=false;
/// Hidden helper runs: their window is framed off every workspace.
pub(crate) static mut HIDDEN_RUNS:[Option<(u32,u32)>;sex_pdx::launch::MAX_RUNS]=[None;sex_pdx::launch::MAX_RUNS];
/// The scene a hidden run's frame lives in: never shown, never switched to.
pub(crate) const HIDDEN_SCENE:u8=0xFE;
/// The Files ticket and workspace of the run Spindle asked for, being read now.
pub(crate) static mut PROGRAM_TICKET:u64=0;
pub(crate) static mut PROGRAM_SCENE:Option<u8>=None;
/// Restored runs and the workspace each window opens on.
pub(crate) static mut PLACED_RUNS:[Option<(u32,u32,u8)>;sex_pdx::launch::MAX_RUNS]=[None;sex_pdx::launch::MAX_RUNS];
/// Where a launched run's window opens, if not the active workspace: off every
/// workspace for a hidden helper, its own workspace for a restored run.
pub(crate) fn launch_place(target:u32)->Option<u8>{
    let (_,task)=program_run(target)?;
    unsafe{
        if HIDDEN_RUNS.contains(&Some((target,task))){return Some(HIDDEN_SCENE)}
        PLACED_RUNS.iter().flatten().find(|p|p.0==target&&p.1==task).map(|p|p.2)
    }
}
/// Tells Spindle, which keeps the session, about a program run (`sex_pdx::session_restore`).
pub(crate) fn session_tell(kind:u64,target:u32,task:u32,value:u64){
    if app_catalog::by_target(target).is_none_or(|r|r.app!=app_catalog::App::Program){return}
    let _=pdx_call(spindle_route_slot(),sex_pdx::session_restore::OP_SESSION,kind,(target as u64)<<32|task as u64,value);
}
/// A program window moved to `scene`: Spindle's session follows it.
pub(crate) unsafe fn session_placed(frame_surface:u64,scene:u8){
    let Some(e)=APP_CUSTODY.iter().flatten().find(|e|e.shell_surface().unwrap_or(e.surface)==frame_surface)else{return};
    session_tell(sex_pdx::session_restore::PLACED,e.target,e.task,scene as u64);
}
/// Runs Shell gave the network, which alone may hand it on.
pub(crate) static mut NETWORK_RUNS:[Option<(u32,u32)>;sex_pdx::launch::MAX_RUNS]=[None;sex_pdx::launch::MAX_RUNS];
/// The run a program row has now, if `target` is a program row that is running.
pub(crate) fn program_run(target:u32)->Option<(&'static app_catalog::Incarnation,u32)>{
    use sex_pdx::app_lifecycle as a;
    let row=app_catalog::by_target(target).filter(|r|r.app==app_catalog::App::Program)?;
    let info=a::activation(row.activation_slot?,false).ok().filter(|i|i.state==a::ACTIVATION_ACTIVE&&i.successor==target)?;
    Some((row,info.task))
}
pub(crate) fn launch_send(parent:u32,event:sex_pdx::launch::Event){
    let Some((row,_))=program_run(parent)else{return};
    let [a0,a1,a2]=event.wire();
    let status=pdx_call(row.route_slot,sex_pdx::launch::OP_EVENT,a0,a1,a2).0;
    sex_pdx::serial_record!("[shell.launch.event] parent={} event={:?} sent={}",parent,event,(status==0)as u8);
}
pub(crate) unsafe fn launch_started(target:u32,task:u32,network:bool){
    if reader_glue::voice_started(target,task){return}
    if weather_glue::started(target,task){return}
    if layout_plugin_glue::started(target,task){return}
    if network{if let Some(slot)=NETWORK_RUNS.iter_mut().find(|s|s.is_none()){*slot=Some((target,task));}}
    let hidden=core::mem::take(&mut LAUNCH_HIDDEN);
    let scene=PROGRAM_SCENE.take();
    let Some((parent,parent_task,cookie))=LAUNCH_ASKER.take()else{
        // Spindle's run: it keeps the session, and a restored run opens on its workspace.
        if let Some(scene)=scene{if let Some(slot)=PLACED_RUNS.iter_mut().find(|s|s.is_none()){*slot=Some((target,task,scene));}}
        session_tell(sex_pdx::session_restore::STARTED,target,task,core::mem::take(&mut PROGRAM_TICKET));
        return
    };
    if hidden{if let Some(slot)=HIDDEN_RUNS.iter_mut().find(|s|s.is_none()){*slot=Some((target,task));}}
    if let Some(slot)=LAUNCH_RUNS.iter_mut().find(|s|s.is_none()){
        *slot=Some(LaunchRun{parent,parent_task,cookie,child:target,child_task:task,status:None,ended:None});
    }
    launch_send(parent,sex_pdx::launch::Event::Started{cookie,row:target,task});
}
/// A run ended: what it started is no longer its to end, and its starter hears how it
/// ended once its status is in, or the grace for it has passed.
pub(crate) unsafe fn launch_ended(target:u32,task:u32){
    for slot in NETWORK_RUNS.iter_mut().chain(HIDDEN_RUNS.iter_mut()){if *slot==Some((target,task)){*slot=None;}}
    for slot in PLACED_RUNS.iter_mut(){if slot.is_some_and(|p|p.0==target&&p.1==task){*slot=None;}}
    session_tell(sex_pdx::session_restore::ENDED,target,task,0);
    let now=sex_pdx::get_ticks();
    for slot in LAUNCH_RUNS.iter_mut(){
        let Some(run)=slot.as_mut()else{continue};
        if run.parent==target&&run.parent_task==task{*slot=None;continue}
        if run.child==target&&run.child_task==task&&run.ended.is_none(){run.ended=Some(now);}
    }
    launch_report(now);
}
pub(crate) unsafe fn launch_report(now:u64){
    for slot in LAUNCH_RUNS.iter_mut(){
        let Some(run)=*slot else{continue};
        let Some(at)=run.ended else{continue};
        if run.status.is_none()&&now.saturating_sub(at)<LAUNCH_STATUS_GRACE{continue}
        if restricted_pool::reserved(run.child){
            let child=sex_pdx::restricted_helper::Subject{pd:run.child,task:run.child_task};
            if !restricted_routes::retired(child)||restricted_routes::holds_done(child){continue}
            let parent=sex_pdx::restricted_helper::Subject{pd:run.parent,task:run.parent_task};
            if program_run(run.parent).is_some_and(|(_,task)|task==run.parent_task)&&!restricted_routes::send_event(parent,sex_pdx::launch::Event::Done{cookie:run.cookie,row:run.child,task:run.child_task,status:run.status}){continue}
            *slot=None;continue;
        }
        *slot=None;
        if program_run(run.parent).is_some_and(|(_,t)|t==run.parent_task){
            launch_send(run.parent,sex_pdx::launch::Event::Done{cookie:run.cookie,row:run.child,task:run.child_task,status:run.status});
        }
        sex_pdx::serial_record!("[shell.launch.done] parent={} child={} task={} status={:?}",run.parent,run.child,run.child_task,run.status);
    }
}
/// Ends whose notice Shell missed, and statuses whose grace has passed.
pub(crate) unsafe fn launch_poll(){
    for index in 0..LAUNCH_RUNS.len(){
        let Some(run)=LAUNCH_RUNS[index]else{continue};
        if run.ended.is_some(){continue}
        if !program_run(run.child).is_some_and(|(_,t)|t==run.child_task){launch_ended(run.child,run.child_task);}
        else if !program_run(run.parent).is_some_and(|(_,t)|t==run.parent_task){LAUNCH_RUNS[index]=None;}
    }
    launch_report(sex_pdx::get_ticks());
}
/// Shell must not sleep while an ended child's status may still come.
pub(crate) fn launch_waiting()->bool{unsafe{LAUNCH_RUNS.iter().flatten().any(|r|r.ended.is_some())}}
/// Launch/control requests belong to the exact active main task, not an old run.
pub(crate) fn launch_caller_task(current_task:u32,caller_task:u32)->bool{
    current_task!=0 && current_task==caller_task
}
/// Match the kernel-stamped exact child run, including delayed exit messages.
pub(crate) fn launch_exit_subject(child:u32,child_task:u32,status:Option<u32>,caller:u32,caller_task:u32)->bool{
    child==caller && child_task==caller_task && status.is_none()
}
/// A program's `OP_LAUNCH`, `OP_KILL` or `OP_EXIT`.
pub(crate) unsafe fn shell_launch_message(msg:&sex_pdx::PdxMessage)->bool{
    use sex_pdx::{launch,program_store as store};
    // A terminal handed the console a line (Files' desk checked it may): wake the console.
    if msg.type_id==sex_pdx::console_relay::OP_CONSOLE_WAKE{
        if program_run(msg.caller_pd).is_some_and(|(_,task)|launch_caller_task(task,msg.caller_task)){let _=pdx_call(spindle_route_slot(),sex_pdx::console_relay::OP_CONSOLE_WAKE,0,0,0);}
        return true;
    }
    if !matches!(msg.type_id,launch::OP_LAUNCH|launch::OP_KILL|launch::OP_EXIT){return false}
    // A child's last word may come after its run ended: the kernel stamps who sent it.
    if msg.type_id==launch::OP_EXIT{
        let mut matched=false;
        for run in LAUNCH_RUNS.iter_mut().flatten(){
            if launch_exit_subject(run.child,run.child_task,run.status,msg.caller_pd,msg.caller_task){run.status=Some(msg.arg0 as u32);matched=true;}
        }
        if matched{sex_pdx::serial_record!("[shell.launch.exit] child={} sender_task={} status={}",msg.caller_pd,msg.caller_task,msg.arg0 as u32);launch_report(sex_pdx::get_ticks());}
        return true;
    }
    let Some((_,task))=program_run(msg.caller_pd)else{sex_pdx::serial_record!("[shell.launch.stale] caller={} op={:#x}",msg.caller_pd,msg.type_id);return true};
    if !launch_caller_task(task,msg.caller_task){return true}
    let caller=msg.caller_pd;
    match msg.type_id{
        launch::OP_KILL=>{
            let cookie=msg.arg0 as u32;
            let Some(run)=LAUNCH_RUNS.iter().flatten().find(|r|r.parent==caller&&r.parent_task==task&&r.cookie==cookie).copied()else{return true};
            let Some(entry)=APP_CUSTODY.iter().flatten().find(|e|e.target==run.child&&e.task==run.child_task)else{return true};
            let ok=sex_pdx::app_lifecycle::force_end(entry.slot).is_ok();
            sex_pdx::serial_record!("[shell.launch.kill] parent={} child={} task={} ok={}",caller,run.child,run.child_task,ok as u8);
        },
        _=>{
            let(ticket,flags,cookie)=(msg.arg0,msg.arg1,msg.arg2 as u32);
            let refuse=|code:u32,why:&str|{
                sex_pdx::serial_record!("[shell.launch.denied] parent={} cookie={} reason={}",caller,cookie,why);
                launch_send(caller,launch::Event::Refused{cookie,code});
            };
            let network=flags&store::RUN_NETWORK!=0;
            if flags&!(store::RUN_NETWORK|store::RUN_HIDDEN)!=0||msg.arg2>u32::MAX as u64{refuse(store::NOT_A_PROGRAM,"flags");return true}
            if network&&!NETWORK_RUNS.contains(&Some((caller,task))){refuse(store::NOT_ALLOWED,"network");return true}
            if LAUNCH_RUNS.iter().flatten().count()>=launch::MAX_RUNS{refuse(store::NO_FREE_ROW,"runs");return true}
            if PROGRAM_READING||restricted_routes::busy()||PROGRAM_REBIRTH.is_some()||RECORD_SPAWN_LEFT!=0{refuse(store::IMAGE_BUSY,"busy");return true}
            if program_free_row().is_none(){refuse(store::NO_FREE_ROW,"no_free_row");return true}
            // Files loads a program's ticket only for the program that prepared it.
            let(status,_)=pdx_call(store::SHELL_ROUTE_SLOT,store::OP,store::TICKET,ticket,caller as u64);
            if status!=0{refuse(store::IMAGE_BUSY,"files_busy");return true}
            PROGRAM_READING=true;PROGRAM_NETWORK=network;LAUNCH_ASKER=Some((caller,task,cookie));LAUNCH_HIDDEN=flags&store::RUN_HIDDEN!=0;
            sex_pdx::serial_record!("[shell.launch.asked] parent={} task={} cookie={} network={}",caller,task,cookie,network as u8);
        },
    }
    true
}
/// The terminal (target, task) whose ticket is being read, until its run is bound.
pub(crate) static mut PROGRAM_LAUNCHER: Option<(u32,u32)> = None;
/// Runs a terminal started attached to it (`sex_pdx::console_relay`): (run target, run
/// task, terminal target, terminal task). Only that terminal may stop the run.
pub(crate) static mut ATTACHED_RUNS: [Option<(u32,u32,u32,u32)>;16] = [None;16];
/// The task `target`'s row runs now, if it runs.
pub(crate) fn running_task(target:u32)->Option<u32>{
    let row=app_catalog::by_target(target)?;
    let c=sex_pdx::app_lifecycle::catalog(row.lifecycle_slot).ok()?;
    (c.target_pd==target&&sex_pdx::app_lifecycle::info(row.lifecycle_slot)==Err(sex_pdx::app_lifecycle::LIVE)).then_some(c.task_id)
}
pub(crate) fn attached_record(target:u32,task:u32){
    let runs=unsafe{&mut *core::ptr::addr_of_mut!(ATTACHED_RUNS)};
    // The row's earlier run is no one's now.
    for r in runs.iter_mut(){if r.is_some_and(|r|r.0==target){*r=None;}}
    let Some((by,by_task))=(unsafe{core::mem::take(&mut *core::ptr::addr_of_mut!(PROGRAM_LAUNCHER))})else{return};
    let free=runs.iter().position(|r|r.is_none_or(|r|running_task(r.0)!=Some(r.1)||running_task(r.2)!=Some(r.3)));
    if let Some(i)=free{runs[i]=Some((target,task,by,by_task));}
}
/// A terminal's second Ctrl+C: its attached run did not end, so it is ended the way a
/// program that ignores Close is (`app_lifecycle::force_end`). Only the terminal run that
/// started it may ask, while both still run.
pub(crate) unsafe fn attached_stop(caller:u32,target:u64){
    let runs=&mut *core::ptr::addr_of_mut!(ATTACHED_RUNS);
    let found=runs.iter().flatten().copied().find(|r|r.0 as u64==target&&r.2==caller);
    let ok=found.is_some_and(|r|running_task(r.2)==Some(r.3)&&running_task(r.0)==Some(r.1));
    let Some(r)=found.filter(|_|ok)else{sex_pdx::serial_record!("[shell.attached.stop.denied] caller={} target={}",caller,target);return};
    let Some(row)=app_catalog::by_target(r.0)else{return};
    let result=sex_pdx::app_lifecycle::force_end(row.lifecycle_slot);
    sex_pdx::serial_record!("[shell.attached.stop] terminal={} target={} task={} ok={}",caller,r.0,r.1,result.is_ok() as u8);
}
/// The Shell's own `run NAME` (startup programs): false while another start is under way.
pub(crate) unsafe fn program_start_own(name:[u64;2])->bool{
    use sex_pdx::program_store as store;
    if PROGRAM_READING||restricted_routes::busy()||PROGRAM_REBIRTH.is_some()||LAUNCH_ASKER.is_some()||RECORD_SPAWN_WANTED!=0||program_free_row().is_none(){return false}
    PROGRAM_READING=pdx_call(store::SHELL_ROUTE_SLOT,store::OP,name[0],name[1],0).0==0;
    if PROGRAM_READING { bg_apps_glue::note_own_launch(name); }
    PROGRAM_NETWORK=false;PROGRAM_LAUNCHER=None;PROGRAM_TICKET=0;PROGRAM_SCENE=None;
    PROGRAM_READING
}
/// Spindle's `run NAME`, and Files' answer once it has read the file.
pub(crate) unsafe fn shell_program_message(msg:&sex_pdx::PdxMessage)->bool{
    use sex_pdx::{app_lifecycle as a,program_store as store};
    if matches!(msg.type_id,store::OP_RECORDS_STOP|store::OP_RECORDS_CENSUS){
        if !app_catalog::is_spindle(msg.caller_pd){return true}
        if msg.type_id==store::OP_RECORDS_STOP{RECORD_SPAWN_LEFT=0;let _=store::record_call(store::RECORD_STOP,msg.arg0,0);}
        else{let _=store::record_call(store::RECORD_CENSUS,0,0);}
        return true;
    }
    if msg.type_id==store::OP_SPAWN {
        if !app_catalog::is_spindle(msg.caller_pd){return true}
        if PROGRAM_READING||restricted_routes::busy()||RECORD_SPAWN_LEFT!=0{sex_pdx::serial_record!("[shell.records.denied] reason=busy");return true}
        let(status,_)=pdx_call(store::SHELL_ROUTE_SLOT,store::OP,msg.arg0,msg.arg1,0);
        PROGRAM_READING=status==0;
        RECORD_SPAWN_WANTED=if status==0{msg.arg2}else{0};
        return true;
    }
    if msg.type_id==store::OP_STOP_ATTACHED {
        if matches!(app_catalog::app_of(msg.caller_pd),Some(app_catalog::App::Program)){attached_stop(msg.caller_pd,msg.arg0);}
        return true;
    }
    if msg.type_id==store::OP_RUN {
        // A terminal's ticket (sex_pdx::console_relay): Files starts it only for the program that prepared it.
        let by_program=msg.arg0==store::TICKET&&matches!(app_catalog::app_of(msg.caller_pd),Some(app_catalog::App::Program));
        if !app_catalog::is_spindle(msg.caller_pd)&&!by_program{return true}
        if by_program&&!program_run(msg.caller_pd).is_some_and(|(_,task)|launch_caller_task(task,msg.caller_task)){return true}
        // Another start under way is a wait, not a full machine: say which, so a person
        // is never told every window is in use when none is.
        if PROGRAM_READING||restricted_routes::busy()||PROGRAM_REBIRTH.is_some(){
            sex_pdx::serial_record!("[shell.program.denied] reason=busy reading={} rebirth={}",PROGRAM_READING as u8,PROGRAM_REBIRTH.is_some() as u8);reader_glue::refuse_other(store::IMAGE_BUSY);return true;
        }
        if program_free_row().is_none(){
            program_rows_record();reader_glue::refuse_other(store::NO_FREE_ROW);return true;
        }
        let(status,_)=pdx_call(store::SHELL_ROUTE_SLOT,store::OP,msg.arg0,msg.arg1,if by_program{msg.caller_pd as u64}else{0});
        PROGRAM_READING=status==0;
        // Spindle's `run NAME` names the program: its window is called that until it names it.
        if PROGRAM_READING&&!by_program{bg_apps_glue::note_own_launch([msg.arg0,msg.arg1]);}
        // A terminal's run reaches the network only when the terminal asks (`ssh`) and the
        // terminal itself was allowed it, as a launched child inherits it (NETWORK_RUNS).
        PROGRAM_NETWORK=status==0&&msg.arg2&store::RUN_NETWORK!=0&&(!by_program||NETWORK_RUNS.contains(&Some((msg.caller_pd,msg.caller_task))));
        PROGRAM_LAUNCHER=if status==0&&by_program{running_task(msg.caller_pd).map(|t|(msg.caller_pd,t))}else{None};
        // A restored run's workspace, and the ticket Spindle keeps the session by: Spindle's runs only.
        PROGRAM_TICKET=if by_program{0}else{msg.arg1};PROGRAM_SCENE=if by_program{None}else{sex_pdx::session_restore::scene_of(msg.arg2).filter(|s|(*s as usize)<ATLAS_MAX_SCENES)};
        if status!=0{sex_pdx::serial_record!("[shell.program.denied] reason=files_busy status={}",status);}
        return true;
    }
    if !PROGRAM_READING||msg.caller_pd!=11||msg.type_id!=1{return false}
    let Some(result)=store::decode_reply(msg.arg0)else{return false};
    PROGRAM_READING=false;
    if RECORD_SPAWN_WANTED!=0{
        match result{
            Ok(len)=>{RECORD_SPAWN_LEN=len as u64;RECORD_SPAWN_LEFT=RECORD_SPAWN_WANTED;},
            Err(error)=>{sex_pdx::serial_record!("[shell.records.denied] reason=store error={}",error);program_refused(error);},
        }
        RECORD_SPAWN_WANTED=0;
        return true;
    }
    let len=match result{Ok(len)=>len,Err(error)=>{sex_pdx::serial_record!("[shell.program.denied] reason=store error={}",error);program_refused(error);return true}};
    let Some((row,slot,state))=program_free_row()else{sex_pdx::serial_record!("[shell.program.denied] reason=no_free_row");program_refused(store::NO_FREE_ROW);return true};
    launcher_focus_discard();
    let loaded=a::load_program(slot,len);
    if let Err(status)=loaded{sex_pdx::serial_record!("[shell.program.denied] reason=rejected status={}",status);program_refused(store::NOT_A_PROGRAM);return true}
    if state==a::ACTIVATION_READY{
        let Ok(active)=a::activation(slot,true)else{sex_pdx::serial_record!("[shell.program.denied] reason=commit");if LAUNCH_ASKER.is_some(){program_refused(store::NOT_A_PROGRAM);}return true};
        sex_pdx::serial_record!("[shell.program.launch] target={} task={} surface={}",active.successor,active.task,active.surface);
        program_bind(active.successor,active.task);
        launcher_action_record(active.successor,row.frame(),launcher::LiveAction::Open,ACTIVE_SCENE_IDX,true,true);
    }else{PROGRAM_REBIRTH=Some(slot);PROGRAM_BIND_PENDING=true;}
    true
}
/// Advance a started run: the kernel admits it once every service has forgotten
/// the old one. Focus follows the app's own registration, as for any launch.
pub(crate) unsafe fn program_rebirth_poll(){
    use sex_pdx::app_lifecycle as a;
    let Some(slot)=PROGRAM_REBIRTH else{return};
    match a::rebirth(slot){
        Ok(active) if active.state==a::ACTIVATION_ACTIVE=>{
            PROGRAM_REBIRTH=None;
            let Some(row)=app_catalog::by_surface(active.successor,active.surface)else{return};
            sex_pdx::serial_record!("[shell.program.launch] target={} task={} surface={}",active.successor,active.task,active.surface);
            if core::mem::take(&mut PROGRAM_BIND_PENDING){program_bind(active.successor,active.task);}
            launcher_action_record(active.successor,row.frame(),launcher::LiveAction::Open,ACTIVE_SCENE_IDX,true,true);
        },
        Ok(_)|Err(a::RETRY)=>{},
        Err(status)=>{PROGRAM_REBIRTH=None;PROGRAM_BIND_PENDING=false;sex_pdx::serial_record!("[shell.program.rebirth.denied] slot={} status={}",slot,status);if LAUNCH_ASKER.is_some(){program_refused(sex_pdx::program_store::NO_FREE_ROW);}},
    }
}
pub(crate) unsafe fn open_browser_in_active_scene()->bool{
    if app_catalog::count(app_catalog::App::Browser)>1 {
        let Ok(instance)=browser_activation_info(false)else{return false};
        if instance.state==1 {
            launcher_focus_discard();
            let Ok(active)=browser_activation_info(true)else{return false};
            if active.state!=2 || browser_activation_info(true)!=Ok(active){return false}
            let Some(row)=app_catalog::by_surface(active.successor,active.surface).filter(|r|r.app==app_catalog::App::Browser)else{return false};
            let Some(previous)=app_catalog::predecessor(row)else{return false};
            sex_pdx::serial_record!("[shell.app.relaunch] predecessor={} successor={} task={} surface={} receipt_replayed=1",previous.target,active.successor,active.task,active.surface);
            launcher_action_record(active.successor,row.frame(),launcher::LiveAction::Open,ACTIVE_SCENE_IDX,true,true);
            return true; // Exact app registration completes focus asynchronously.
        }
        if instance.state==3{return false}
    }
    let Some((target,frame))=browser_active_frame()else{return false};
    // None means this already-live incarnation's initial registration is still
    // in flight. No Shell surface creation or successor activation is invented.
    launcher_focus_existing(target,frame,None).unwrap_or(true)
}

pub(crate) fn quil_activation_info(commit:bool)->Result<sex_pdx::app_lifecycle::ActivationInfo,u64>{app_activation_info(app_catalog::App::Quil,commit)}
pub(crate) fn quil_reserve_remaining()->Option<u8>{app_reserve_remaining(app_catalog::App::Quil)}
pub(crate) fn quil_reserve_label(fallback:&'static str,available:bool,reason:&str)->&'static str{
    launcher::reserve_label(fallback,available,reason,quil_reserve_remaining())
}
pub(crate) fn quil_launcher_status()->(bool,&'static str,&'static str){app_launcher_status(app_catalog::App::Quil)}
pub(crate) fn quil_has_focus()->bool{unsafe{FOCUSED_SURFACE_ID==SURFACE_ID_QUIL || quil_activation_info(false).map_or(false,|i|i.state==2&&FOCUSED_SURFACE_ID==i.surface)}}
pub(crate) fn quil_route_slot()->u64{app_route_slot(app_catalog::App::Quil,SLOT_QUIL)}

// The second Spindle subject has its own fixed grant, surface group and route.
pub(crate) fn spindle_activation_info(commit:bool)->Result<sex_pdx::app_lifecycle::ActivationInfo,u64>{app_activation_info(app_catalog::App::Spindle,commit)}
pub(crate) fn spindle_reserve_label(fallback:&'static str,available:bool,reason:&str)->&'static str{
    // Preserve active I/O and recovery state labels over reserve information.
    if reason=="original_incarnation_live"&&fallback!="RUNNING / FOCUS"{return fallback;}
    let count=app_reserve_remaining(app_catalog::App::Spindle);
    launcher::reserve_label(fallback,available,reason,count)
}
pub(crate) fn spindle_launcher_status()->(bool,&'static str,&'static str){app_launcher_status(app_catalog::App::Spindle)}
pub(crate) fn spindle_active_frame()->Option<(u32,u64)>{
    let info=spindle_activation_info(false).ok()?;if info.state!=2{return None}
    let row=app_catalog::by_surface(info.successor,info.surface).filter(|row|row.app==app_catalog::App::Spindle)?;
    Some((row.target,row.frame()))
}
/// Spindle key word: scancode in bits 0..8, held Shift in bit 8 (the same
/// bit as sex_pdx::app_key::Key::wire). Shift is presentation state from the
/// Shell's own modifier tracking; it carries no authority.
/// Scancode with Shift (bit 8) and Ctrl (bit 9) for Spindle's line editor.
pub(crate) fn spindle_key_word(scancode:u8)->u64{let key=unsafe{APP_MODIFIERS.key(scancode)};scancode as u64|(key.shift as u64)<<8|(key.control as u64)<<9}
pub(crate) fn spindle_has_focus()->bool{unsafe{FOCUSED_SURFACE_ID==SURFACE_ID_SPINDLE||spindle_activation_info(false).is_ok_and(|info|info.state==2&&app_catalog::by_surface(info.successor,info.surface).is_some_and(|row|FOCUSED_SURFACE_ID==row.frame()))}}
pub(crate) fn spindle_route_slot()->u64{app_route_slot(app_catalog::App::Spindle,SLOT_SPINDLE)}

/// Shut Down and Restart, as the kernel's power capability allows them.
pub(crate) fn power_launcher_status(cmd: Command) -> (bool, &'static str, &'static str) {
    static mut FLAGS: Option<u64> = None;
    let flags = unsafe { *FLAGS.get_or_insert_with(|| sex_pdx::power::info().map_or(0, |i| i.flags)) };
    let need = if cmd == Command::Restart { sex_pdx::power::CAN_RESTART } else { sex_pdx::power::CAN_OFF };
    if flags & need != 0 { (true, "ready", "acpi_power") } else { (false, "NOT ON THIS MACHINE", "acpi_power_unavailable") }
}
/// Brightness and power profiles: offered where the firmware has ACPI backlight, and where
/// the CPU takes an energy-performance preference (HWP or CPPC).
pub(crate) fn laptop_launcher_status(cmd: Command) -> (bool, &'static str, &'static str) {
    let s = sex_pdx::power::sensors().unwrap_or_default();
    let flags = sex_pdx::power::info().map_or(0, |i| i.flags);
    match cmd {
        Command::Sleep => if s.sleeping { (true, "ASLEEP", "sleeping") } else { (true, "SCREEN OFF, WAKE WITH LID OR POWER", "sleep_available") },
        // The firmware's charge modes (Dell and Alienware); elsewhere the request is logged and ignored.
        Command::ChargeStandard | Command::ChargeAdaptive | Command::ChargeLimit => (true, "FIRMWARE CHARGE MODE", "charge_mode"),
        Command::BrightnessUp | Command::BrightnessDown => {
            if s.brightness.is_some() { (true, "SCREEN BRIGHTNESS", "acpi_backlight") } else { (false, "NO ACPI BACKLIGHT", "acpi_backlight_unavailable") }
        }
        _ => {
            let current = match cmd { Command::PowerSaver => sex_pdx::power::PROFILE_SAVER, Command::PowerPerformance => sex_pdx::power::PROFILE_PERFORMANCE, _ => sex_pdx::power::PROFILE_BALANCED };
            if flags & (sex_pdx::power::HWP | sex_pdx::power::CPPC) == 0 { (true, "CPU HAS NO PREFERENCE", "profile_without_hwp") }
            else if s.profile == Some(current) { (true, "IN USE", "profile_current") } else { (true, "CPU POWER PROFILE", "profile_available") }
        }
    }
}
pub(crate) fn laptop_command(cmd: Command) -> bool {
    use sex_pdx::power as p;
    if cmd == Command::Sleep { return unsafe { sleep_enter("launcher") }; }
    let (what, result) = match cmd {
        Command::BrightnessUp => ("brightness_up", p::control(p::CTL_BRIGHTNESS_STEP, 1)),
        Command::BrightnessDown => ("brightness_down", p::control(p::CTL_BRIGHTNESS_STEP, 0xFF)),
        Command::PowerSaver => ("profile_saver", p::control(p::CTL_PROFILE, p::PROFILE_SAVER)),
        Command::PowerPerformance => ("profile_performance", p::control(p::CTL_PROFILE, p::PROFILE_PERFORMANCE)),
        Command::ChargeStandard => ("charge_standard", p::control(p::CTL_CHARGE, p::CHARGE_STANDARD)),
        Command::ChargeAdaptive => ("charge_adaptive", p::control(p::CTL_CHARGE, p::CHARGE_ADAPTIVE)),
        // Custom mode: stop at 80%, start again at 70%.
        Command::ChargeLimit => ("charge_limit_80", p::control(p::CTL_CHARGE, 80)),
        _ => ("profile_balanced", p::control(p::CTL_PROFILE, p::PROFILE_BALANCED)),
    };
    sex_pdx::serial_record!("[shell.laptop.command] what={} ok={} status={:#x}", what, result.is_ok() as u8, result.err().unwrap_or(0));
    result.is_ok()
}

/// Lid and power button. The Shell holds the power button: a press opens the launcher on
/// the power commands (Shut Down, Restart) instead of turning the machine off at once; a
/// second press the Shell never took still shuts down (the kernel's fallback).
pub(crate) static mut LAPTOP_NEXT_POLL: u64 = 0;
pub(crate) static mut LAPTOP_CLAIMED: bool = false;
pub(crate) static mut LAPTOP_LID: Option<bool> = None;
pub(crate) static mut LAPTOP_MIC_MUTE_EVENTS: Option<u8> = None;
pub(crate) unsafe fn laptop_poll() {
    let now = sex_pdx::get_ticks();
    if now < LAPTOP_NEXT_POLL { return; }
    LAPTOP_NEXT_POLL = now + 250;
    if !LAPTOP_CLAIMED {
        LAPTOP_CLAIMED = true;
        let r = sex_pdx::power::control(sex_pdx::power::CTL_CLAIM_BUTTON, 0);
        sex_pdx::serial_record!("[shell.power.button.claim] ok={}", r.is_ok() as u8);
    }
    let Ok(s) = sex_pdx::power::sensors() else { return };
    if s.lid_open != LAPTOP_LID {
        if let (Some(was), Some(open)) = (LAPTOP_LID, s.lid_open) {
            if was != open { lid_changed(open); }
        }
        LAPTOP_LID = s.lid_open;
    }
    match LAPTOP_MIC_MUTE_EVENTS {
        None => LAPTOP_MIC_MUTE_EVENTS = Some(s.mic_mute_events),
        Some(prev) if prev != s.mic_mute_events => {
            let delta = s.mic_mute_events.wrapping_sub(prev);
            LAPTOP_MIC_MUTE_EVENTS = Some(s.mic_mute_events);
            for _ in 0..delta.min(4) { mic_volume_key(0); }
        }
        Some(_) => {}
    }
    if s.button_pressed {
        if LAPTOP_SLEEPING { sleep_exit("power_button"); } else { power_button_dialog(); }
    }
}

/// Suspend to idle: the ACPI service runs the firmware's low-power-idle entry (screen
/// off, then sleep entry), the panel goes dark, the CPUs prefer saving energy. The lid
/// opening or the power button wakes the desktop.
pub(crate) static mut LAPTOP_SLEEPING: bool = false;
pub(crate) unsafe fn sleep_enter(by: &str) -> bool {
    if LAPTOP_SLEEPING { return true; }
    if COMMAND_PALETTE_OPEN { toggle_command_palette(); }
    let r = sex_pdx::power::control(sex_pdx::power::CTL_SLEEP, 1);
    LAPTOP_SLEEPING = r.is_ok();
    sex_pdx::serial_record!("[shell.sleep] enter=1 by={} ok={}", by, r.is_ok() as u8);
    r.is_ok()
}
pub(crate) unsafe fn sleep_exit(by: &str) {
    if !LAPTOP_SLEEPING { return; }
    let r = sex_pdx::power::control(sex_pdx::power::CTL_SLEEP, 0);
    LAPTOP_SLEEPING = false;
    sex_pdx::serial_record!("[shell.sleep] enter=0 by={} ok={}", by, r.is_ok() as u8);
}
/// The lid closed or opened. A lock screen (when there is one) locks here; until then the
/// launcher closes so nothing typed blind runs, and the change is logged.
pub(crate) unsafe fn lid_changed(open: bool) {
    let closed_launcher = !open && COMMAND_PALETTE_OPEN && toggle_command_palette();
    sex_pdx::serial_record!("[shell.lid] open={} launcher_closed={}", open as u8, closed_launcher as u8);
    if open { sleep_exit("lid"); } else { sleep_enter("lid"); }
}
/// The power dialog: the launcher opens with Shut Down selected (Restart is the next row);
/// Enter shuts down, Esc closes it.
pub(crate) unsafe fn power_button_dialog() {
    if !COMMAND_PALETTE_OPEN { toggle_command_palette(); }
    PALETTE_QUERY.clear();
    if let Some(i) = COMMAND_LIST.iter().position(|c| c.command == Command::ShutDown) { COMMAND_PALETTE_SELECTED = i as u8; }
    palette_render_list();
    sex_pdx::serial_record!("[shell.power.dialog] open=1 selected={}", COMMAND_LIST[COMMAND_PALETTE_SELECTED as usize % COMMAND_LIST.len()].name);
}

/// Set while the palette runs a command because the user pressed Enter.
pub(crate) static mut PALETTE_FROM_KEY: bool = false;
/// Runs palette row `index` (a Voyeur result Spotlight carried out).
pub(crate) unsafe fn launcher_command_at(index: u8) -> bool {
    COMMAND_LIST.get(index as usize).map_or(false, |c| launcher_command(c.name))
}
/// Runs a command palette row from the unified launcher (Spotlight's System
/// tiles) by its palette name, as if the person pressed Enter on that row.
pub(crate) unsafe fn launcher_command(name: &str) -> bool {
    // Launcher tiles that open the modern view rather than a palette row.
    // The palette's old text views are not shown from the launcher: each has a modern home.
    let modern = match name {
        "Desktop Overview" | "Open Atlas" => Some(overview_toggle()),
        "Notifications" | "Open Bell" => Some(notify_center_glue::toggle()),
        "Open Mesh" => Some(spotlight_glue::start_program("mesh") || open_mesh_in_active_scene()),
        "Open Linen" => Some(spotlight_glue::start_program("loom") || open_linen_in_active_scene()),
        "Open Collar" => Some(spotlight_glue::start_program("tatami")),
        _ => None,
    };
    if let Some(ok) = modern {
        sex_pdx::serial_record!("[shell.launcher.command] name={} ok={} view=modern", name, ok as u8);
        return ok;
    }
    let Some(idx) = COMMAND_LIST.iter().position(|c| c.name == name) else {
        sex_pdx::serial_record!("[shell.launcher.command] name={} ok=0 reason=unknown", name);
        return false;
    };
    let (available, status, _) = palette_item_status(COMMAND_LIST[idx].command);
    if !available {
        sex_pdx::serial_record!("[shell.launcher.command] name={} ok=0 reason={}", name, status);
        notify_panel(status.as_bytes());
        return false;
    }
    COMMAND_PALETTE_SELECTED = idx as u8;
    let ok = palette_execute_from_key();
    COMMAND_PALETTE_SELECTED = 0;
    sex_pdx::serial_record!("[shell.launcher.command] name={} ok={}", name, ok as u8);
    ok
}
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
        Command::LockSession => {
            (true, "LOCK SESSION", "session_lock_ready")
        }
        Command::ToggleTheme => {
            (true, "TOGGLE THEME", "theme_ready")
        }
        Command::OpenGraft => {
            (true, "PATCHWORK", "graft_ready")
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
    PALETTE_MRU.record(idx);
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
        Command::LockSession => {
            lock::lock()
        }
        Command::ToggleTheme => {
            toggle_theme_mode()
        }
        Command::OpenGraft => {
            silkbar_menus_glue::launch_named_program("sexshop", true)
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

