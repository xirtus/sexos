// SPDX-License-Identifier: GPL-3.0-only
//! Display delivery: desktop state, text, document views and scale.
use crate::*;

/// Shell text drawing helper using sexdisplay OP_TEXT_DRAW (0xFB).
/// Follows Quil's draw_text_lines() pattern: packs bytes into 8-byte chunks,
/// sends via pdx_call(SLOT_DISPLAY, 0xFB, sid, packed, arg2).
/// No font duplication — sexdisplay renders glyphs from the 5x7 ASCII font.
pub(crate) fn shell_draw_text(sid: u64, text: &[u8], color: u64) -> (usize, bool) {
    const MAX_CHUNK: usize = 8;
    // TEXT_MODEL_V2: display text_buf is 512 bytes; offsets past 255 ride
    // in arg2 bits 12-15 (legacy senders leave them zero).
    let max_bytes = text.len().min(512);
    let mut offset: usize = 0;
    while offset < max_bytes {
        let chunk = (max_bytes - offset).min(MAX_CHUNK);
        let mut packed: u64 = 0;
        for i in 0..chunk {
            packed |= (text[offset + i] as u64) << (i * 8);
        }
        let arg2: u64 = (offset as u64 & 0xFF)
            | ((chunk as u64 & 0xF) << 8)
            | (((offset as u64 >> 8) & 0xF) << 12)
            | (color << 32);
        pdx_call(SLOT_DISPLAY, 0xFB, sid, packed, arg2);
        offset += chunk;
    }
    (offset, offset > 0)
}


pub(crate) unsafe fn document_view_poll() {
    if let Some((slot, target, action, sequence)) = DOCUMENT_POINTER {
        if !APP_CUSTODY
            .iter()
            .flatten()
            .any(|e| e.target == target && !e.dead && !e.close_pending)
        {
            DOCUMENT_POINTER = None;
        } else {
            let (s, _) = raw_pdx_call(
                slot,
                sex_pdx::document_view::ACTION,
                (APP_CUSTODY.iter().flatten().find(|e|e.target==target).unwrap().task as u64) << 32 | target as u64,
                action as u64,
                sequence,
            );
            if s != sex_pdx::ERR_SERVICE_NOT_READY {
                DOCUMENT_POINTER = None;
                sex_pdx::serial_record!(
                    "[shell.document.pointer] target={} action={} status={}",
                    target,
                    action,
                    s
                );
            }
        }
    }
    for (i, incarnation) in app_catalog::document_views().enumerate() {
        let (target, frame, slot) = (incarnation.target, incarnation.frame(), incarnation.route_slot);
        let live = APP_CUSTODY
            .iter()
            .flatten()
            .any(|e| e.target == target && !e.dead && !e.close_pending);
        let inset=incarnation.shell_surface.is_some();
        let origin=get_surface_bounds(frame).and_then(|(x,y,w,h)|if inset{desktop_content::child_origin(frame,incarnation.surface,x,y,w,h)}else{Some((x,y))});
        DOCUMENT_VIEWS[i].poll(live, desktop_content_ready(frame), |n| {
            let a = n.args();
            let (s, _) = raw_pdx_call(slot, sex_pdx::document_view::OP, a[0], a[1], a[2]);
            if s == 0 {
                if let Some((x,y))=origin {
                    sex_pdx::serial_record!("[shell.document.viewport] target={} task={} surface={} sequence={} x={} y={} w={} h={} enqueued=1",n.target,n.task,incarnation.surface,n.sequence,x,y,n.w,n.h);
                }
                Ok(())
            } else {
                Err(s)
            }
        });
    }
}

pub(crate) unsafe fn display_scale_poll(){
    let Some((sequence,step))=DISPLAY_SCALE.request()else{return;};
    let(status,_)=raw_pdx_call(SLOT_DISPLAY,sex_pdx::desktop_style::OP_DISPLAY_SCALE,step as u64,sequence,0);
    if status==0 {DISPLAY_SCALE.admitted();}
    else if status!=sex_pdx::ERR_SERVICE_NOT_READY {DISPLAY_SCALE.cancel();}
}
pub(crate) unsafe fn display_scale_receive(msg:&sex_pdx::PdxMessage)->bool {
    if msg.type_id!=1{return false;}
    let Some(scale)=DISPLAY_SCALE.receive(msg.caller_pd,sex_pdx::display_ready::DISPLAY_PD_ID,msg.arg0)else{return false;};
    sex_pdx::desktop_style::set_ui_scale(scale);
    for delivery in &mut SPINDLE_VIEWS {delivery.refresh();}
    for delivery in &mut DOCUMENT_VIEWS {delivery.refresh();}
    tile_active_scene_frames();
    if COMMAND_PALETTE_OPEN {palette_show();palette_render_list();}
    for row in app_catalog::INCARNATIONS {
        if let Some((x,y,w,h))=get_surface_bounds(row.frame()){native_child_geometry(row.frame(),x,y,w,h);program_resize_note(row.frame(),w,h);}
    }
    sex_pdx::serial_record!("[shell.display.scale.applied] scale={} receipt={:#x} cpu_publication=1",scale,msg.arg0);
    true
}

/// Preserve the syscall's real status while retaining only bounded desktop
/// state operations that encountered display backpressure.
pub(crate) fn pdx_call(slot:u64, opcode:u64, arg0:u64, arg1:u64, arg2:u64)->(u64,u64) {
    let slot=if slot==SLOT_QUIL {quil_route_slot()}else if slot==SLOT_SPINDLE {spindle_route_slot()}else{slot};
    let result=raw_pdx_call(slot,opcode,arg0,arg1,arg2);
    if slot==SLOT_DISPLAY && opcode==0xED {
        unsafe{LAST_DISPLAY_FOCUS_RESULT=Some((arg0,result.0));}
        let admission=match result.0 {0=>linen_text_delivery::Admission::Accepted,
            sex_pdx::ERR_SERVICE_NOT_READY=>linen_text_delivery::Admission::Full,
            error=>linen_text_delivery::Admission::Rejected(error)};
        unsafe{DISPLAY_FOCUS.observe(arg0,admission);}
    }
    if slot==SLOT_DISPLAY && matches!(opcode,0xEC|0xEE|0xFD) && linen_text_delivery::DesktopStates::tracks(arg0) {
        let admission=match result.0 {0=>linen_text_delivery::Admission::Accepted,
            sex_pdx::ERR_SERVICE_NOT_READY=>linen_text_delivery::Admission::Full,
            error=>linen_text_delivery::Admission::Rejected(error)};
        unsafe {
            DESKTOP_STATES.observe(linen_text_delivery::Operation {opcode,surface:arg0,packed:arg1,control:arg2},admission);
        }
    }
    result
}
unsafe fn desktop_state_validate(mut op:linen_text_delivery::Operation)->Option<linen_text_delivery::Operation> {
    if op.opcode==0xEE {return Some(op);}
    if let Some(parent)=desktop_content::parent_frame(op.surface){
        if !surface_is_alive(parent) || !APP_CUSTODY.iter().flatten().any(|e|
            e.owns_surface(parent)&&!e.dead&&!e.close_pending){return None;}
        if !matches!(lifecycle_state(parent),Some(LifecycleState::Visible)) ||
            frame_for_surface(parent).map_or(false,|f|frame_is_minimized(f)){return None;}
        if op.opcode!=0xEC{return None;} // child panes have no shell chrome
        let(x,y,w,h)=get_surface_bounds(parent)?;
        let child=desktop_content::children(parent,x,y,w,h).into_iter().flatten().find(|c|c.sid==op.surface)?;
        if child.w==0||child.h==0{return None;}
        op.packed=((child.y as u32 as u64)<<32)|child.x as u32 as u64;
        op.control=((child.h as u64)<<32)|child.w as u64;return Some(op);
    }
    if !surface_is_alive(op.surface) || APP_CUSTODY.iter().flatten().any(|e|
        (e.dead || e.close_pending) && e.owns_surface(op.surface)) {return None;}
    if matches!(lifecycle_state(op.surface),Some(LifecycleState::Hidden | LifecycleState::Minimized |
        LifecycleState::Closing | LifecycleState::Tombstoned | LifecycleState::Destroyed)) {return None;}
    if frame_for_surface(op.surface).map_or(false,|frame|frame_is_minimized(frame)) {return None;}
    if op.opcode==0xFD {
        if let Some(frame)=frame_for_surface(op.surface) {return frame_chrome_operation(frame);}
        // Boot chrome may precede lazy shell-frame metadata. The outbox keeps
        // the exact observed FD payload through a failed EC; never send the
        // zero placeholder when no real metadata has existed.
        return if op.packed!=0 || op.control!=0 {Some(op)} else {None};
    }
    let (x,y,w,h)=get_surface_bounds(op.surface)?;
    if w==0 || h==0 {return None;}
    op.packed=((y as u32 as u64)<<32)|(x as u32 as u64);op.control=((h as u64)<<32)|w as u64;
    Some(op)
}
/// A viewport notice follows all retained frame/child create admissions.
pub(crate) unsafe fn desktop_content_ready(frame:u64)->bool {
    if !DESKTOP_STATES.ready(frame) || !surface_is_alive(frame)
        || !matches!(lifecycle_state(frame),Some(LifecycleState::Visible))
        || frame_for_surface(frame).map_or(false,|f|frame_is_minimized(f)){return false;}
    let Some((x,y,w,h))=get_surface_bounds(frame)else{return false;};
    desktop_content::children(frame,x,y,w,h).iter().flatten()
        .all(|child|child.w==0||child.h==0||DESKTOP_STATES.ready(child.sid))
}
/// The first condition keeping a frame's content from being ready, for
/// diagnostics only; desktop_content_ready remains the decision.
pub(crate) unsafe fn desktop_content_blocker(frame:u64)->(&'static str,u64) {
    if DESKTOP_STATES.pending_surface(frame){return("frame_state_pending",frame)}
    if !DESKTOP_STATES.ready(frame){return("frame_state_denied",frame)}
    if !surface_is_alive(frame){return("frame_dead",frame)}
    if !matches!(lifecycle_state(frame),Some(LifecycleState::Visible)){return("frame_not_visible",frame)}
    if frame_for_surface(frame).map_or(false,|f|frame_is_minimized(f)){return("frame_minimized",frame)}
    let Some((x,y,w,h))=get_surface_bounds(frame)else{return("no_bounds",frame)};
    for child in desktop_content::children(frame,x,y,w,h).iter().flatten(){
        if child.w==0||child.h==0{continue}
        if DESKTOP_STATES.pending_surface(child.sid){return("child_state_pending",child.sid)}
        if !DESKTOP_STATES.ready(child.sid){return("child_state_denied",child.sid)}
    }
    ("ready",0)
}
pub(crate) unsafe fn desktop_state_poll() {
    DESKTOP_STATES.poll(4,|op|desktop_state_validate(op),|op| {
        let(status,_)=raw_pdx_call(SLOT_DISPLAY,op.opcode,op.surface,op.packed,op.control);
        match status {
            0=>{
                sex_pdx::serial_record!("[shell.desktop.state.admitted] sid={} opcode={:#x} retry=1",op.surface,op.opcode);
                linen_text_delivery::Admission::Accepted
            }
            sex_pdx::ERR_SERVICE_NOT_READY=>linen_text_delivery::Admission::Full,
            error=>{
                sex_pdx::serial_record!("[shell.desktop.state.rejected] sid={} status={:#x}",op.surface,error);
                linen_text_delivery::Admission::Rejected(error)
            }
        }
    });
    match DISPLAY_FOCUS.poll(FOCUSED_SURFACE_ID,
        |sid|surface_is_alive(sid) && surface_is_lifecycle_focusable(sid) && !is_tombstoned(sid),
        |sid|!DESKTOP_STATES.pending_surface(sid) && launcher_focus_retry_ready(sid),
        |op|match raw_pdx_call(SLOT_DISPLAY,op.opcode,op.surface,0,0).0 {
            0=>linen_text_delivery::Admission::Accepted,
            sex_pdx::ERR_SERVICE_NOT_READY=>linen_text_delivery::Admission::Full,
            error=>linen_text_delivery::Admission::Rejected(error),
        }) {
        linen_text_delivery::LatestPoll::Applied(op)=>{LAST_DISPLAY_FOCUS_RESULT=Some((op.surface,0));sex_pdx::serial_record!("[shell.desktop.focus.admitted] sid={} retry=1",op.surface);},
        linen_text_delivery::LatestPoll::Rejected(error)=>{LAST_DISPLAY_FOCUS_RESULT=Some((FOCUSED_SURFACE_ID,error));sex_pdx::serial_record!("[shell.desktop.focus.rejected] status={:#x}",error);},
        _=>{},
    }
}

/// Each window of the active scene: its geometry, terminals and documents lay out
/// again, panes come back, and programs get a resize so they draw again.
pub(crate) unsafe fn lay_out_windows_again() -> u32 {
    let mut shown = 0u32;
    for frame in FRAMES.iter().flatten().filter(|f| f.scene_id == ACTIVE_SCENE_IDX && f.flags & FRAME_HIDDEN_FLAGS == 0) {
        for tab in frame.tabs.iter().flatten() {
            let sid = tab.surface_id;
            let Some((x, y, w, h)) = get_surface_bounds(sid).filter(|_| surface_is_alive(sid)) else { continue };
            apply_window_geometry(sid, x, y, w, h);
            native_child_geometry(sid, x, y, w, h);
            program_resize_note(sid, w, h);
            shown += 1;
        }
    }
    shown
}

/// A Shell started again finds the catalog's running apps (the kernel's catalog is
/// the authority): each gets a frame and a visible window as registration gives it.
pub(crate) unsafe fn adopt_running_apps() {
    let mut adopted = 0u32;
    for index in 0..APP_CUSTODY.len() {
        let Some(entry) = APP_CUSTODY[index].as_ref() else { continue };
        if entry.dead || entry.close_pending || restricted_pool::reserved(entry.target) { continue; }
        if sex_pdx::app_lifecycle::info(entry.slot) != Err(sex_pdx::app_lifecycle::LIVE) { continue; }
        // A row the person never opened is running but has no window: leave it be.
        let Some(row) = app_catalog::by_target(entry.target) else { continue };
        let activation = row.activation_slot.map(|slot| sex_pdx::app_lifecycle::activation(slot, false).map_or(u64::MAX, |a| a.state));
        if activation.is_some_and(|state| state != sex_pdx::app_lifecycle::ACTIVATION_ACTIVE) { continue; }
        let frame_surface = entry.shell_surface().unwrap_or(entry.surface);
        if lifecycle_state(frame_surface).is_some() { continue; }
        let Some(slot_idx) = FRAMES.iter().position(|f| f.is_none()) else { break };
        let mut tabs: [Option<ShellTab>; MAX_TABS_PER_FRAME as usize] = [None; MAX_TABS_PER_FRAME as usize];
        tabs[0] = Some(ShellTab { surface_id: frame_surface, title_id: entry.surface, flags: 0 });
        FRAMES[slot_idx] = Some(ShellFrame { frame_id: (slot_idx + 10) as u32, active_tab: 0, tab_count: 1, tabs,
            scene_id: ACTIVE_SCENE_IDX, flags: FRAME_FLAG_TOP_BAR, normal_x: 200, normal_y: 100, normal_w: 600, normal_h: 400 });
        if let Some(e) = APP_CUSTODY[index].as_mut() { e.bounds = Some((200, 100, 600, 400)); }
        lifecycle_register(frame_surface, LifecycleState::Visible);
        pdx_call(SLOT_DISPLAY, 0xEC, frame_surface, (100u64) << 32 | 200u64, (400u64) << 32 | 600u64);
        ADOPTED[index] = true;
        adopted += 1;
        sex_pdx::serial_record!("[shell.app.adopted] target={} surface={} frame={}", APP_CUSTODY[index].as_ref().map_or(0, |e| e.target), frame_surface, slot_idx + 10);
    }
    tile_active_scene_frames();
    let shown = lay_out_windows_again();
    sex_pdx::serial_record!("[shell.restarted] restarts={} adopted={} windows={}", sex_pdx::crash_log::restarts(), adopted, shown);
}

/// Display was started again (it announces itself ready a second time). Its scene is
/// empty: register as window manager again, put the cursor and the active scene's
/// windows back, and send every view's content and the focus again.
pub(crate) unsafe fn display_came_back() {
    fullscreen::display_restarted();
    DISPLAY_SCALE.cancel();
    if let Ok(physical)=sex_pdx::display_boot::physical(){sex_pdx::desktop_style::set_ui_scale(sex_pdx::desktop_style::chrome::fit_scale(desktop_width()as u32,physical.scale,silkbar_model::MIN_CHROME_WIDTH));}
    static mut COMEBACKS: u32 = 0;
    COMEBACKS += 1;
    // Display forgot what was shared: the share ends, and its program hears so.
    if SHARE.picking.is_some() { share_finish(None); }
    if SHARE.sharing.is_some() { share_effect(SHARE.stop(true)); }
    let _ = raw_pdx_call(SLOT_DISPLAY, OP_REGISTER_WM, sex_pdx::crash_log::restarts(), 0, 0);
    let (cx, cy) = (desktop_width() / 2, desktop_height() / 2);
    let _ = raw_pdx_call(SLOT_DISPLAY, 0xEC, SURFACE_ID_CURSOR, (cy as u64) << 32 | cx as u64, (18u64 << 32) | 12u64);
    send_scene_render_tokens();
    // SilkBar draws the bar from what it is told: tell it the workspace and focus again.
    pdx_call(SLOT_SILKBAR, OP_SILKBAR_WORKSPACE_ACTIVE, ACTIVE_SCENE_IDX as u64, 0, 0);
    pdx_call(SLOT_SILKBAR, OP_SILKBAR_FOCUS_STATE, 1, selected_window_options_mask() as u64, 0);
    sync_scene_visibility();
    for view in SPINDLE_VIEWS.iter_mut() { view.refresh(); }
    for view in DOCUMENT_VIEWS.iter_mut() { view.refresh(); }
    let shown = lay_out_windows_again();
    if FOCUSED_SURFACE_ID != 0 { pdx_call(SLOT_DISPLAY, 0xED, FOCUSED_SURFACE_ID, 0, 0); }
    sex_pdx::serial_record!("[shell.display.back] times={} windows={} focus={}", COMEBACKS, shown, FOCUSED_SURFACE_ID);
}

pub(crate) unsafe fn spindle_view_poll(){
    for (i,(target,frame,slot)) in app_catalog::spindle_views().map(|s|(s.target,s.frame(),s.route_slot)).enumerate(){
        let live=APP_CUSTODY.iter().flatten().any(|e|e.target==target && !e.dead && !e.close_pending);
        let ready=desktop_content_ready(frame);
        SPINDLE_VIEWS[i].poll(live,ready,|notice|{
            let a=notice.args();let(status,_)=raw_pdx_call(slot,sex_pdx::spindle_view::OP,a[0],a[1],a[2]);
            if status==0 {sex_pdx::serial_record!("[shell.spindle.view.admitted] target={} task={} sequence={} w={} h={}",notice.target,notice.task,notice.sequence,notice.w,notice.h);Ok(())}else{Err(status)}
        });
    }
}


fn display_admit(op: linen_text_delivery::Operation) -> linen_text_delivery::Admission {
    let (status,_) = pdx_call(SLOT_DISPLAY,op.opcode,op.surface,op.packed,op.control);
    match status {
        0 => linen_text_delivery::Admission::Accepted,
        sex_pdx::ERR_SERVICE_NOT_READY => linen_text_delivery::Admission::Full,
        error => linen_text_delivery::Admission::Rejected(error),
    }
}
pub(crate) unsafe fn desktop_text_receive(msg:&sex_pdx::PdxMessage)->bool {
    if msg.type_id!=1 {return false;}
    if let Some(receipt)=PALETTE_TEXT.receive(msg.caller_pd,msg.arg0) {
        sex_pdx::serial_record!("[launcher.text.admitted] complete=1 selected={} bytes={} applied=1 pixels=unconfirmed",receipt.metadata.selected,receipt.bytes);
        return true;
    }
    false
}
pub(crate) unsafe fn palette_text_poll() {
    if !COMMAND_PALETTE_OPEN || PALETTE_VISIBILITY.pending() {return;}
    if let linen_text_delivery::Poll::Complete(_) = PALETTE_TEXT.poll(4,display_admit) {
        sex_pdx::serial_record!("[launcher.text.admitted] complete=1");
    }
}
pub(crate) unsafe fn palette_visibility_poll() {
    match PALETTE_VISIBILITY.poll(display_admit) {
        linen_text_delivery::LatestPoll::Applied(op) => {
            if op.opcode==0xEC && COMMAND_PALETTE_OPEN {
                PALETTE_TEXT.cancel();
                if let Some(chrome)=frame_chrome_operation(COMMAND_PALETTE_FRAME_ID) {PALETTE_VISIBILITY.set(chrome);}
            } else if op.opcode==0xFD && COMMAND_PALETTE_OPEN { palette_render_list(); }
            sex_pdx::serial_record!("[shell.palette.visibility] open={} admitted=1",(op.opcode!=0xEE) as u8);
        }
        linen_text_delivery::LatestPoll::Rejected(error) => {
            sex_pdx::serial_record!("[shell.palette.visibility.rejected] status={:#x}",error);
        }
        _ => {}
    }
}


/// Programs still say when a saved name changes. Nothing in the Shell lists
/// workspace objects any more (the old Linen list is gone), so the notice is taken
/// and dropped.
/// An invalidation carries no selected object authority. Only a catalog
/// member's stamped task may send it; with the Linen list retired there is no
/// list to refresh, so an accepted notice is recorded and absorbed.
pub(crate) unsafe fn workspace_refresh_receive(msg:&sex_pdx::PdxMessage)->bool {
    if msg.type_id!=sex_pdx::document_view::WORKSPACE_CHANGED {return false;}
    let Some(_index)=APP_CUSTODY.iter().position(|entry|entry.as_ref().map_or(false,|e|e.target==msg.caller_pd && e.allows_operation(msg.caller_task,msg.type_id,[msg.arg0,msg.arg1,msg.arg2]))) else {return true;};
    sex_pdx::serial_record!("[shell.workspace.changed] target={}",msg.caller_pd);
    true
}


