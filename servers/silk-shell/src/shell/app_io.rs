// SPDX-License-Identifier: GPL-3.0-only
//! Clipboard, key and resize delivery to apps and programs.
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
fn app_input_association(p:sex_pdx::clipboard::Participant)->Option<&'static app_catalog::Incarnation>{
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
const _: () = assert!(app_input::RESIZE_CLASS == sex_pdx::pixel_region::RESIZE_CLASS);
static mut RESIZE_PENDING: [Option<(u64, u32, u32)>; 16] = [None; 16];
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
        let (aw, ah) = if fullscreen::member(sid) { (desktop_width() as u32,desktop_height() as u32) }
            else { sex_pdx::pixel_region::area_scaled(w,h,sex_pdx::desktop_style::ui_scale()) };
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
        app_input::Input::Fullscreen(on)=>{
            let(status,_)=pdx_call(item.destination.route,OP_HID_EVENT,on as u64,0,sex_pdx::fullscreen::STATE_CLASS);
            if status!=sex_pdx::ERR_SERVICE_NOT_READY {APP_INPUT.pop();}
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

// ── Clipboard history (Super+V) ─────────────────────────────────────────────
// The broker keeps the last earlier copies (clipboard.rs). Super+V makes the
// previous one the clipboard again and names it in the panel; pressed again
// while that notice shows, it steps one further back, so Ctrl+V pastes it.
static mut CLIP_CYCLE: (u64, usize) = (0, 0);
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
