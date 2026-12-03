// SPDX-License-Identifier: GPL-3.0-only
//! App custody, clipboard intake/polling, app input polling, and lifecycle retirement.

#[allow(unused_imports)]
use crate::*;

/// Fresh held-catalog and lifecycle checks, never a numeric target as authority.
/// None is transient contention and must not turn into terminal retirement.
pub(crate) unsafe fn clipboard_live(subject:sex_pdx::clipboard::Subject)->Option<bool> {
    let Some(e)=APP_CUSTODY.iter().flatten().find(|e|e.target==subject.pd && e.task==subject.task) else{return Some(false)};
    if e.dead || e.retired || e.close_pending {return Some(false)}
    match sex_pdx::app_lifecycle::catalog(e.slot) {
        Ok(c) if c.is_sender(subject.pd,subject.task) && c.is_subject(e.target,e.surface,3)=>{},
        Err(sex_pdx::app_lifecycle::RETRY)=>return None,
        _=>return Some(false),
    }
    match sex_pdx::app_lifecycle::info(e.slot) {
        Err(sex_pdx::app_lifecycle::LIVE)=>Some(true),
        Err(sex_pdx::app_lifecycle::RETRY)=>None,
        _=>Some(false),
    }
}
/// Descriptive identity check only. The participant comes from a held catalog
/// query; the captured Domain route remains the authority used at admission.
pub(crate) fn app_input_association(p:sex_pdx::clipboard::Participant)->Option<&'static app_catalog::Incarnation>{
    let row=app_catalog::by_surface(p.subject.pd,p.surface)?;
    if !p.subject.valid() || row.close_slot!=p.route || row.app==app_catalog::App::Spindle
        || p.can_read!=(row.app==app_catalog::App::Quil){return None}
    Some(row)
}
pub(crate) fn browser_input_participant(p:sex_pdx::clipboard::Participant)->bool{
    app_input_association(p).is_some_and(|row|row.app==app_catalog::App::Browser)
}
pub(crate) fn app_input_key_code(p:sex_pdx::clipboard::Participant,code:u8)->Option<u8>{
    let row=app_input_association(p)?;
    if row.app==app_catalog::App::Browser{browser_input::command(code)}else{Some(code)}
}
pub(crate) fn app_input_participant(e:&app_custody::Entry,c:sex_pdx::app_lifecycle::CatalogInfo)->Option<sex_pdx::clipboard::Participant>{
    let row=app_catalog::by_surface(e.target,e.surface)?;
    if e.dead || e.retired || e.close_pending || row.lifecycle_slot!=e.slot
        || !c.is_sender(e.target,e.task) || !c.is_subject(e.target,e.surface,3){return None}
    let p=sex_pdx::clipboard::Participant::from_catalog(c)?;
    app_input_association(p)?;
    Some(p)
}
/// Cached custody was established from this service's held lifecycle catalog.
/// Match authenticated IPC task separately from the caller-controlled payload.
pub(crate) fn document_view_sender(e:&app_custody::Entry,msg:&sex_pdx::PdxMessage)->bool{
    e.target==msg.caller_pd && e.task!=0 && e.task==msg.caller_task
        && app_catalog::document_view_index(e.target).is_some()
        && msg.arg0==e.target as u64 && msg.arg1==e.task as u64 && msg.arg2==0
        && !e.dead && !e.retired && !e.close_pending
}
pub(crate) unsafe fn focused_clipboard_participant()->Option<sex_pdx::clipboard::Participant>{
    let e=APP_CUSTODY.iter().flatten().find(|e|e.owns_surface(FOCUSED_SURFACE_ID)&&!e.dead&&!e.retired&&!e.close_pending)?;
    let c=sex_pdx::app_lifecycle::catalog(e.slot).ok()?;
    app_input_participant(e,c)
}
/// A focused program gets typed keys on its close route. It takes no part in the
/// clipboard, so this participant never reaches clipboard issue paths.
pub(crate) unsafe fn focused_program_participant()->Option<sex_pdx::clipboard::Participant>{program_participant(FOCUSED_SURFACE_ID)}
pub(crate) unsafe fn program_participant(sid:u64)->Option<sex_pdx::clipboard::Participant>{
    let e=APP_CUSTODY.iter().flatten().find(|e|e.owns_surface(sid)&&!e.dead&&!e.retired&&!e.close_pending)?;
    let row=app_catalog::by_surface(e.target,e.surface).filter(|r|r.app==app_catalog::App::Program&&r.lifecycle_slot==e.slot)?;
    let c=sex_pdx::app_lifecycle::catalog(e.slot).ok()?;
    if !c.is_sender(e.target,e.task)||!c.is_subject(e.target,e.surface,3){return None}
    Some(sex_pdx::clipboard::Participant{subject:sex_pdx::clipboard::Subject{pd:e.target,task:e.task},surface:e.surface,route:row.close_slot,can_read:false})
}
pub(crate) unsafe fn clipboard_receive(msg:&sex_pdx::PdxMessage)->bool {
    if !sex_pdx::clipboard::request_opcode(msg.type_id){return false}
    let subject=sex_pdx::clipboard::Subject{pd:msg.caller_pd,task:msg.caller_task};
    // This explicit guard also denies unknown domains outside APP_CUSTODY.
    if !APP_CUSTODY.iter().flatten().any(|e|e.target==subject.pd&&e.task==subject.task&&!e.dead&&!e.close_pending&&app_catalog::document_view_index(e.target).is_some()){
        sex_pdx::serial_record!("[shell.clipboard.denied] pd={} task={} opcode={:#x} effects=0",subject.pd,subject.task,msg.type_id);return true;
    }
    if !CLIPBOARD_INTAKE.push(subject,sex_pdx::clipboard::Packet{opcode:msg.type_id,args:[msg.arg0,msg.arg1,msg.arg2]}){
        sex_pdx::serial_record!("[shell.clipboard.intake.rejected] pd={} task={} opcode={:#x} effects=0",subject.pd,subject.task,msg.type_id);
    }
    clipboard_intake_poll();
    true
}
pub(crate) unsafe fn clipboard_intake_poll(){
    let Some((subject,packet))=CLIPBOARD_INTAKE.front()else{return};
    match clipboard_live(subject){None=>{CLIPBOARD_INTAKE.defer();return},Some(false)=>{CLIPBOARD_INTAKE.pop();return},Some(true)=>{}}
    if !clipboard_source_ready(){CLIPBOARD_INTAKE.defer();return}
    // Producer retirement may have removed this front during the fresh query.
    // Never dispatch its stale copy or pop another participant's survivor.
    if CLIPBOARD_INTAKE.front()!=Some((subject,packet)){return}
    if let Some(request)=sex_pdx::clipboard::Request::decode(packet.opcode,packet.args){
        let result=CLIPBOARD.receive(subject,request,true,sex_pdx::get_ticks());
        if !matches!(request,sex_pdx::clipboard::Request::Write{..}|sex_pdx::clipboard::Request::Get{..}){
            sex_pdx::serial_record!("[shell.clipboard.request] pd={} task={} ticket={} opcode={:#x} result={:?}",subject.pd,subject.task,request.ticket(),packet.opcode,result);
        }
    }
    CLIPBOARD_INTAKE.pop();
}
/// A consumer's liveness does not attest the producer. Refresh held producer
/// custody before read processing and reply admission, including a queued
/// positive Finish. Broker retirement replaces unfinished read receipts.
pub(crate) unsafe fn clipboard_source_ready()->bool {
    let Some(publication)=CLIPBOARD.publication()else{return true};
    match clipboard_live(publication.owner){
        None=>false,
        Some(true)=>true,
        Some(false)=>{CLIPBOARD.retire(publication.owner);APP_INPUT.retire(publication.owner);CLIPBOARD_INTAKE.retire(publication.owner);true},
    }
}
pub(crate) unsafe fn clipboard_poll(){
    let source_ready=clipboard_source_ready();
    CLIPBOARD.poll(sex_pdx::get_ticks(),4,|p,packet|{
        if !source_ready{return clipboard::Admission::Full}
        match clipboard_live(p.subject){None=>return clipboard::Admission::Full,Some(false)=>return clipboard::Admission::Rejected(sex_pdx::ERR_CAP_INVALID),Some(true)=>{}}
        let(status,_)=pdx_call(p.route,packet.opcode,packet.args[0],packet.args[1],packet.args[2]);
        if status==0{clipboard::Admission::Accepted}else if status==sex_pdx::ERR_SERVICE_NOT_READY{clipboard::Admission::Full}else{clipboard::Admission::Rejected(status)}
    });
}
/// The newest size each program window has not yet been told, until the input queue
/// takes it: a full queue delays a resize but never loses it.
pub(crate) const _: () = assert!(app_input::RESIZE_CLASS == sex_pdx::pixel_region::RESIZE_CLASS);
pub(crate) static mut RESIZE_PENDING: [Option<(u64, u32, u32)>; 16] = [None; 16];
pub(crate) unsafe fn program_resize_note(sid: u64, w: u32, h: u32) {
    if program_participant(sid).is_none() { return; }
    let pending = &mut *core::ptr::addr_of_mut!(RESIZE_PENDING);
    let slot = pending.iter().position(|p| matches!(p, Some((s, _, _)) if *s == sid))
        .or_else(|| pending.iter().position(|p| p.is_none()));
    match slot {
        Some(i) => pending[i] = Some((sid, w, h)),
        None => sex_pdx::serial_record!("[shell.program.resize.full] sid={} pending=16", sid),
    }
}
pub(crate) unsafe fn program_resize_flush() {
    let pending = &mut *core::ptr::addr_of_mut!(RESIZE_PENDING);
    for entry in pending.iter_mut() {
        let Some((sid, w, h)) = *entry else { continue };
        let Some(destination) = program_participant(sid) else { *entry = None; continue };
        let (aw, ah) = sex_pdx::pixel_region::area_scaled(w,h,sex_pdx::desktop_style::ui_scale());
        let input = app_input::Input::Resize(sex_pdx::pixel_region::resize_wire(aw, ah));
        if APP_INPUT.push_resize(app_input::Item { destination, input }) { *entry = None; }
    }
}
pub(crate) unsafe fn app_input_poll(){
    // Admission of an earlier Intent precedes later key events. The payload
    // transaction itself never blocks ordinary typing or Close.
    if CLIPBOARD.outbox_pending(){return}
    let Some(item)=APP_INPUT.front() else{return};
    if app_input_association(item.destination).is_none(){APP_INPUT.pop();return}
    match clipboard_live(item.destination.subject){None=>return,Some(false)=>{APP_INPUT.pop();return},Some(true)=>{}}
    match item.input {
        app_input::Input::Clipboard(action)=>{
            let result=CLIPBOARD.issue(item.destination.subject,action,true,sex_pdx::get_ticks());
            sex_pdx::serial_record!("[shell.clipboard.intent] pd={} task={} action={:?} result={:?}",item.destination.subject.pd,item.destination.subject.task,action,result);
            if result==Err(sex_pdx::clipboard::Status::Busy){return}
            APP_INPUT.pop();clipboard_poll();
        },
        app_input::Input::Key(key)=>{
            let(status,_)=pdx_call(item.destination.route,OP_HID_EVENT,key.wire(),1,EV_KEY);
            if status==sex_pdx::ERR_SERVICE_NOT_READY{return}
            APP_INPUT.pop();
            if status==0{clip_touched(item.destination.subject);}
            if browser_input_participant(item.destination)&&status==0{
                sex_pdx::serial_input_record!(("[shell.browser.input] down=1 slot={} accepted=1 payload=redacted",item.destination.route); ("[shell.browser.input] code={} down=1 slot={} accepted=1",key.code,item.destination.route));
            }
        },
        app_input::Input::KeyUp(key)=>{
            let(status,_)=pdx_call(item.destination.route,OP_HID_EVENT,key.wire(),0,EV_KEY);
            if status==sex_pdx::ERR_SERVICE_NOT_READY{return}
            APP_INPUT.pop();
            sex_pdx::serial_record!("[shell.program.key.up] pd={} task={} code={:#x} keypad={} status={}",item.destination.subject.pd,item.destination.subject.task,key.code,key.keypad as u8,status);
        },
        app_input::Input::Resize(wire)=>{
            let(status,_)=pdx_call(item.destination.route,OP_HID_EVENT,wire,0,app_input::RESIZE_CLASS);
            if status==sex_pdx::ERR_SERVICE_NOT_READY{return}
            APP_INPUT.pop();
            sex_pdx::serial_record!("[shell.program.resize] pd={} task={} w={} h={} status={}",item.destination.subject.pd,item.destination.subject.task,wire>>32,wire&0xFFFF_FFFF,status);
        },
        app_input::Input::Pointer(word)=>{
            let(status,_)=pdx_call(item.destination.route,OP_HID_EVENT,word,0,sex_pdx::app_pointer::CLASS);
            if status==sex_pdx::ERR_SERVICE_NOT_READY{return}
            APP_INPUT.pop();
            if !is_pointer_move(word){
                if status==0{clip_touched(item.destination.subject);}
                sex_pdx::serial_record!("[shell.program.pointer] pd={} task={} word={:#x} status={}",item.destination.subject.pd,item.destination.subject.task,word,status);
            }
        },
        app_input::Input::Scroll(scroll)=>{
            let(status,_)=pdx_call(item.destination.route,OP_HID_EVENT,scroll.wire(),0,EV_WHEEL);
            if status==sex_pdx::ERR_SERVICE_NOT_READY{return}
            APP_INPUT.pop();
            sex_pdx::serial_record!("[shell.browser.wheel.delivered] pd={} task={} route={} wheel={} accepted={} status={}",item.destination.subject.pd,item.destination.subject.task,item.destination.route,scroll.vertical(),(status==0)as u8,status);
        },
    }
}
pub(crate) unsafe fn shell_catalog_init() {
    for (i, slot) in sex_pdx::app_lifecycle::SLOTS.iter().copied().enumerate() {
        match sex_pdx::app_lifecycle::catalog(slot) {
            Ok(c) => {
                assert!(c.coordinator_pd == 3 && c.target_pd != 0 && c.task_id != 0 && c.surface_id != 0);
                assert!(!APP_CUSTODY.iter().flatten().any(|e| e.target == c.target_pd || e.surface == c.surface_id));
                APP_CUSTODY[i] = Some(app_custody::Entry::new(slot, c.target_pd, c.task_id, c.surface_id));
                if sex_pdx::clipboard::Participant::from_catalog(c).is_some(){CLIPBOARD.register(c).expect("SHELL_CLIPBOARD_BOOT_PARTICIPANT");}
            }
            Err(sex_pdx::app_lifecycle::INVALID) => break,
            Err(_) => panic!("shell lifecycle catalog unavailable"),
        }
    }
    // A Shell started again after a crash finds the routes already open.
    if sex_pdx::crash_log::restarts() > 0 { return; }
    assert_eq!(sex_pdx::app_lifecycle::activation(sex_pdx::app_lifecycle::ACTIVATION_SLOT,true),Err(sex_pdx::app_lifecycle::RETRY));
    let blocked=raw_pdx_call(sex_pdx::app_lifecycle::SUCCESSOR_ROUTE_SLOT,OP_QUIL_PING,0,0,0).0;
    assert_eq!(blocked,sex_pdx::ERR_SERVICE_NOT_READY);
    sex_pdx::serial_record!("[app.activation.negative] dormant_route=denied early_activation=retry ok=1");
    assert_eq!(sex_pdx::app_lifecycle::activation(sex_pdx::app_lifecycle::SPINDLE_ACTIVATION_SLOT,true),Err(sex_pdx::app_lifecycle::RETRY));
    assert_eq!(raw_pdx_call(sex_pdx::app_lifecycle::SPINDLE_ROUTE_SLOT,0,0,0,0).0,sex_pdx::ERR_SERVICE_NOT_READY);
    sex_pdx::serial_record!("[spindle.activation.negative] dormant_route=denied early_activation=retry ok=1");
}
/// A reusable row's new run: forget the old one, then acknowledge.
pub(crate) unsafe fn shell_program_reborn(msg: &sex_pdx::PdxMessage) {
    if msg.caller_pd != 0 { return; }
    let (target,task)=(msg.arg0 as u32,msg.arg1 as u32);
    if let Some(entry)=APP_CUSTODY.iter_mut().flatten().find(|e|e.target==target) {
        if sex_pdx::app_lifecycle::catalog(entry.slot).is_ok_and(|c|c.task_id==task) {
            if entry.task!=task {
                autofill_routes::retire(sex_pdx::autofill::Subject{pd:entry.target,task:entry.task});
                *entry=app_custody::Entry::new(entry.slot,target,task,entry.surface);
                // The old run's frame is Destroyed; the new run registers afresh.
                let frame=entry.shell_surface().unwrap_or(entry.surface);
                for record in LIFECYCLE_TABLE.iter_mut() {
                    if record.as_ref().is_some_and(|(sid,r)|*sid==frame&&r.state==LifecycleState::Destroyed){*record=None;}
                }
                for event in TOMBSTONE_RING.iter_mut() {
                    if event.as_ref().is_some_and(|ev|ev.surface_id==frame){*event=None;}
                }
            }
            let acked=sex_pdx::app_lifecycle::ack(entry.slot,task).is_ok();
            sex_pdx::serial_record!("[shell.app.reborn.ack] target={} task={} ok={}",target,task,acked as u8);
        }
    }
}
pub(crate) unsafe fn shell_lifecycle_hint(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id == sex_pdx::app_lifecycle::OP_APP_REBORN { shell_program_reborn(msg); program_rebirth_poll(); return true; }
    if msg.type_id != sex_pdx::app_lifecycle::OP_APP_EXIT { return false; }
    if msg.caller_pd == 0 { launch_ended(msg.arg0 as u32, msg.arg1 as u32); }
    for e in APP_CUSTODY.iter_mut().flatten() { e.hint(msg.caller_pd, msg.arg0, msg.arg1, msg.arg2); }
    shell_lifecycle_poll();
    true
}
pub(crate) unsafe fn shell_registration_reply_poll() {
    for entry in APP_CUSTODY.iter_mut().flatten() {
        if entry.registration_reply && !entry.dead && pdx_reply(entry.target,entry.surface) == 0 {
            entry.registration_reply=false;
            sex_pdx::serial_record!("[shell.app.registered.reply] target={} task={} surface={} committed=1",entry.target,entry.task,entry.surface);
        }
    }
}
pub(crate) unsafe fn shell_close_poll() {
    let tick = sex_pdx::get_ticks();
    for entry in APP_CUSTODY.iter_mut().flatten() {
        if !entry.close_due(tick) { continue; }
        let Some(slot) = entry.close_slot() else { continue; };
        // Even successful enqueue can be consumed by an app's nested wait.
        // Keep retry ownership until attested death, rate-limited by ticks.
        entry.attempted_close(tick);
        // A program that ignores Close for five seconds is ended. Quil and the other
        // built-in apps may hold unsaved work, and keep the old patient behaviour.
        let now=sex_pdx::get_ticks();
        let since=*entry.close_since.get_or_insert(now);
        if !entry.forced && now.saturating_sub(since)>=5_000
            && app_catalog::by_surface(entry.target,entry.surface).is_some_and(|r|r.app==app_catalog::App::Program) {
            entry.forced=true;
            let result=sex_pdx::app_lifecycle::force_end(entry.slot);
            sex_pdx::serial_record!("[shell.app.force] target={} task={} ok={}",entry.target,entry.task,result.is_ok() as u8);
        }
        let accepted = pdx_call_checked(slot, sex_pdx::app_lifecycle::OP_APP_CLOSE,
            entry.target as u64, entry.task as u64, entry.close_kind()).is_ok();
        sex_pdx::serial_record!("[shell.app.close.send] target={} task={} slot={} tick={} accepted={}",entry.target,entry.task,slot,tick,accepted as u8);
    }
}
pub(crate) const _: () = assert!(app_custody::CLOSE_ASK==sex_pdx::app_lifecycle::CLOSE_ASK
    && app_custody::CLOSE_CONFIRMED==sex_pdx::app_lifecycle::CLOSE_CONFIRMED
    && app_custody::DECLINE_UNSAVED==sex_pdx::app_lifecycle::DECLINE_UNSAVED);
/// Ends a program row now. Its pages are gone, but a program waiting for an event would
/// not run to notice: a confirmed Close wakes it, it faults, and its run is retired.
pub(crate) unsafe fn force_end_and_wake(e:&app_custody::Entry)->bool {
    if sex_pdx::app_lifecycle::force_end(e.slot).is_err() { return false; }
    if let Some(slot) = e.close_slot() { let _ = pdx_call_checked(slot, sex_pdx::app_lifecycle::OP_APP_CLOSE, e.target as u64, e.task as u64, sex_pdx::app_lifecycle::CLOSE_CONFIRMED); }
    true
}
/// The focused program (the system monitor) asks to end another program now.
pub(crate) unsafe fn program_end_receive(msg:&sex_pdx::PdxMessage)->bool {
    use sex_pdx::system_stats as st;
    if msg.type_id!=st::OP_END_PROGRAM {return false;}
    let focused=APP_CUSTODY.iter().flatten().any(|e|e.target==msg.caller_pd&&e.task==msg.caller_task&&!e.dead&&e.surface==FOCUSED_SURFACE_ID);
    let target=msg.arg0 as u32;
    let status=if !focused {st::NOT_FOCUSED} else {
        match APP_CUSTODY.iter_mut().flatten().find(|e|e.target==target&&!e.dead&&!e.forced
            &&app_catalog::by_surface(e.target,e.surface).is_some_and(|r|r.app==app_catalog::App::Program)) {
            None=>st::NOT_A_PROGRAM,
            Some(e)=>{
                e.forced=true;
                if force_end_and_wake(e){st::OK}else{e.forced=false;st::NOT_ENDED}
            }
        }
    };
    sex_pdx::serial_record!("[shell.program.end] caller={} target={} status={}",msg.caller_pd,target,status);
    pdx_reply(msg.caller_pd,status);
    true
}
/// An app's own decline of a pending ordinary close: unsaved work stays open
/// and the user's next Close is sent as confirmed.
pub(crate) unsafe fn shell_close_declined_receive(msg:&sex_pdx::PdxMessage)->bool {
    if msg.type_id!=sex_pdx::app_lifecycle::OP_APP_CLOSE_DECLINED {return false;}
    for entry in APP_CUSTODY.iter_mut().flatten() {
        if entry.target==msg.caller_pd && entry.task==msg.caller_task && entry.decline_close(msg.caller_pd,[msg.arg0,msg.arg1,msg.arg2]) {
            sex_pdx::serial_record!("[shell.app.close.declined] target={} task={} reason=unsaved next_close=confirmed",entry.target,entry.task);
        }
    }
    true
}
pub(crate) unsafe fn shell_request_app_close(sid: u64) {
    if let Some(entry) = APP_CUSTODY.iter_mut().flatten().find(|e|e.owns_surface(sid)) {
        if entry.request_close() {
            sex_pdx::serial_record!("[shell.app.close.request] target={} task={} surface={}",entry.target,entry.task,sid);
        }
    }
    shell_close_poll();
}
pub(crate) unsafe fn shell_lifecycle_poll() {
    for i in 0..APP_CUSTODY.len() {
        let Some(mut entry) = APP_CUSTODY[i] else { continue; };
        if !entry.pending || entry.acked { continue; }
        if !entry.dead {
            let Ok(info) = sex_pdx::app_lifecycle::info(entry.slot) else { continue; };
            if !entry.attest(info.target_pd, info.task_id, info.required_mask) { continue; }
            // Publish the permanent fence before touching visual state.
            APP_CUSTODY[i] = Some(entry);
        }
        if !entry.retired {
            restricted_routes::retire(sex_pdx::restricted_helper::Subject{pd:entry.target,task:entry.task});
            let subject=sex_pdx::clipboard::Subject{pd:entry.target,task:entry.task};
            CLIPBOARD.retire(subject);
            autofill_routes::retire(sex_pdx::autofill::Subject{pd:subject.pd,task:subject.task});
            APP_INPUT.retire(subject);
            CLIPBOARD_INTAKE.retire(subject);
            let mut removed = shell_retire_app_surface(entry.surface);
            if let Some(alias) = entry.shell_surface() { removed += shell_retire_app_surface(alias); }
            entry.retired = true;
            entry.bounds = None;
            APP_CUSTODY[i] = Some(entry);
            sex_pdx::serial_record!("[shell.app.cleanup] target={} task={} surface={} tabs={} focus={} retired=1", entry.target, entry.task, entry.surface, removed, FOCUSED_SURFACE_ID);
        }
        if sex_pdx::app_lifecycle::ack(entry.slot, entry.task).is_ok() {
            entry.finish_ack();
            sex_pdx::serial_record!("[shell.app.cleanup.ack] target={} task={} surface={} ok=1", entry.target, entry.task, entry.surface);
        }
        APP_CUSTODY[i] = Some(entry);
    }
}
pub(crate) unsafe fn shell_retire_app_surface(sid: u64) -> usize {
    let mut removed = 0;
    for slot in FRAMES.iter_mut() {
        let Some(frame) = slot.as_mut() else { continue; };
        if !frame.tabs.iter().flatten().any(|tab| tab.surface_id == sid) { continue; }
        let fid = frame.frame_id;
        let active_sid = frame.tabs.get(frame.active_tab as usize).and_then(|t| *t).map(|t| t.surface_id);
        let mut next = [None; MAX_TABS_PER_FRAME as usize];
        let mut count = 0;
        for tab in frame.tabs.iter().flatten() {
            if tab.surface_id == sid { removed += 1; } else { next[count] = Some(*tab); count += 1; }
        }
        frame.tabs = next; frame.tab_count = count as u8;
        frame.active_tab = next.iter().position(|t| t.map(|v| v.surface_id) == active_sid).unwrap_or(0) as u8;
        if HOVERED_FRAME_ID == fid { HOVERED_FRAME_ID = 0; HOVER_KIND = HOVER_NONE; HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE; }
        if TAB_DRAG_PENDING_FRAME_ID == fid { TAB_DRAG_PENDING_FRAME_ID = 0; DRAG_PENDING_ACTIVE = false; }
        if matches!(INTERACTION, InteractionState::TabDragging { frame_id, .. } if frame_id == fid) { INTERACTION = InteractionState::Idle; }
        if count == 0 { *slot = None; }
    }
    if DRAG_PENDING_TARGET == sid { DRAG_PENDING_TARGET = 0; DRAG_PENDING_ACTIVE = false; DRAG_PENDING_KIND = 0; }
    if matches!(INTERACTION, InteractionState::Dragging {surface_id, ..} | InteractionState::Resizing {surface_id, ..} if surface_id == sid)
        || (matches!(INTERACTION, InteractionState::ClickPending) && !DRAG_PENDING_ACTIVE) { INTERACTION = InteractionState::Idle; }
    for grant in COLLAR_GRANTS.iter_mut() { if grant.map_or(false, |g| g.subject_id == sid) { *grant = None; } }
    WINDOWS.retain(|w| w.desc.window_id != sid);
    if lifecycle_state(sid).is_some() {
        set_lifecycle_state(sid, LifecycleState::Closing);
        set_lifecycle_state(sid, LifecycleState::Tombstoned);
        set_lifecycle_state(sid, LifecycleState::Destroyed);
    }
    if FOCUSED_SURFACE_ID == sid {
        try_set_focus(0);
        for frame in FRAMES.iter().flatten() {
            if frame.scene_id != ACTIVE_SCENE_IDX { continue; }
            if let Some(tab) = frame.tabs[frame.active_tab as usize] {
                if try_set_focus(tab.surface_id) { break; }
            }
        }
    }
    sync_focus_ref();
    send_silkbar_phase2_update(UpdateKind::SetActiveApp as u32, FOCUSED_SURFACE_ID, 0);
    tile_active_scene_frames();
    snap_capture_layout();
    emit_snapshot();
    removed
}

