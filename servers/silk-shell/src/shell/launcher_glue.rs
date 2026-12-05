// SPDX-License-Identifier: GPL-3.0-only
//! Launcher status and focus for apps the palette starts.
use crate::*;

static mut SPINDLE_HISTORY_STATUS:[Option<sex_pdx::spindle_status::Receiver>;app_catalog::SPINDLE_COUNT]=[const{None};app_catalog::SPINDLE_COUNT];
pub(crate) unsafe fn spindle_history_status_receive(msg:&sex_pdx::PdxMessage)->bool{
 if msg.type_id!=sex_pdx::spindle_status::OP{return false}
 let Some(index)=app_catalog::SPINDLE_TARGETS.iter().position(|target|*target==msg.caller_pd)else{return true};
 let Some(e)=APP_CUSTODY.iter().flatten().find(|e|e.target==msg.caller_pd)else{return true};
 if e.dead||e.retired||e.close_pending{
  if let Some(receiver)=SPINDLE_HISTORY_STATUS[index].as_mut(){receiver.retire();}
  return true;
 }
 let live=matches!(sex_pdx::app_lifecycle::catalog(e.slot),Ok(c) if (c.target_pd,c.task_id,c.surface_id,c.coordinator_pd)==(e.target,e.task,e.surface,3))
    &&sex_pdx::app_lifecycle::info(e.slot)==Err(sex_pdx::app_lifecycle::LIVE);
 if !live||msg.caller_task!=e.task{return true}
 // Bind once from held custody, never a caller-selected packed task or domain.
 let receiver=SPINDLE_HISTORY_STATUS[index].get_or_insert_with(||sex_pdx::spindle_status::Receiver::new(e.target,e.task));
 if receiver.accept(msg.caller_pd,live,[msg.arg0,msg.arg1,msg.arg2]){
  sex_pdx::serial_record!("[shell.spindle.status.accepted] target={} sequence={} state={} live=1",msg.caller_pd,msg.arg1,msg.arg2);
  if COMMAND_PALETTE_OPEN{palette_render_list();}
 }true
}
pub(crate) unsafe fn spindle_history_label(fallback:&'static str,available:bool,reason:&str)->&'static str{
 if !available||reason!="original_incarnation_live"{return fallback}
 let target=spindle_active_frame().map_or(app_catalog::boot_incarnation(app_catalog::App::Spindle).target,|(target,_)|target);
 let Some(index)=app_catalog::SPINDLE_TARGETS.iter().position(|candidate|*candidate==target)else{return fallback};
 use sex_pdx::spindle_status::State as S;
 match SPINDLE_HISTORY_STATUS[index].as_ref().and_then(|receiver|receiver.state()){None=>"OPENING / HISTORY CHECK",Some(S::Ready)=>"RUNNING / FOCUS",Some(S::Loading)=>"LOADING HISTORY",Some(S::Saving|S::Queued)=>"SAVING HISTORY",Some(S::Cancelling)=>"CANCELLING HISTORY / FOCUS",Some(S::Uncertain)=>"HISTORY UNCERTAIN / CANCEL",Some(S::Denied)=>"HISTORY DENIED",Some(S::RetryReady)=>"HISTORY QUIESCENT / RETRY",Some(S::ProbeRunning)=>"DISK JOB / INPUT ACTIVE",Some(S::ProbeCancelling)=>"CANCELLING DISK JOB",Some(S::ProbeUncertain)=>"DISK UNCERTAIN / CANCEL",Some(S::ProbeReady)=>"DISK QUIESCENT / INSPECT",Some(S::ProbeDenied)=>"DISK ACCESS DENIED"}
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

fn launcher_live_action(target:u32)->Option<launcher::LiveAction>{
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
    if matches!(command, Command::FocusLinen) && sex_pdx::display_boot::quiet_desktop() { return "Open Loom"; }
    if matches!(command,Command::FocusBrowser) && sex_pdx::display_boot::quiet_desktop() { return "Open Kaleidoscope"; }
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
unsafe fn launcher_subject_live(target:u32,task:u32)->Option<bool>{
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
unsafe fn launcher_queue_focus(target:u32,frame:u64,action:launcher::LiveAction,from:u8,requested:bool)->bool{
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
unsafe fn launcher_focus_current(p:LauncherFocus,now:u64)->bool{launcher_focus_stale(p,now).is_none()}
/// Why a queued focus no longer applies, if it does not.
unsafe fn launcher_focus_stale(p:LauncherFocus,now:u64)->Option<&'static str>{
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
unsafe fn launcher_focus_cancel(p:LauncherFocus,reason:&str){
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
fn quil_activation_edge(slot:usize,target:u32,surface:u64,lifecycle:usize,commit:bool)->Result<sex_pdx::app_lifecycle::ActivationInfo,u64>{
    use sex_pdx::app_lifecycle as a;
    let i=a::activation(slot,commit)?;
    let e=unsafe{APP_CUSTODY.iter().flatten().find(|e|e.target==target&&e.slot==lifecycle).copied()}.ok_or(a::DENIED)?;
    if (i.successor,i.task,i.surface)!=(e.target,e.task,e.surface)||e.surface!=surface||i.state>3{return Err(a::DENIED)}
    Ok(i)
}
/// Iterate only the ordered BOOT grants. An error never skips a reservation.
fn app_activation_info(app:app_catalog::App,commit:bool)->Result<sex_pdx::app_lifecycle::ActivationInfo,u64>{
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
fn app_launcher_status(app:app_catalog::App)->(bool,&'static str,&'static str){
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
fn app_route_slot(app:app_catalog::App,fallback:u64)->u64{
    match app_activation_info(app,false){
        Ok(i)if i.state==2=>app_catalog::by_surface(i.successor,i.surface).filter(|row|row.app==app).map_or(fallback,|row|row.route_slot),
        _=>fallback,
    }
}
// Native Browser uses the same finite held activation grants, never WebStub205.
pub(crate) fn browser_activation_info(commit:bool)->Result<sex_pdx::app_lifecycle::ActivationInfo,u64>{app_activation_info(app_catalog::App::Browser,commit)}
pub(crate) fn browser_launcher_status()->(bool,&'static str,&'static str){
    if sex_pdx::display_boot::quiet_desktop() { return program_launcher_status(); }
    if app_catalog::count(app_catalog::App::Browser)==1 {
        native_launcher_status(app_catalog::boot_incarnation(app_catalog::App::Browser).target)
    }else{app_launcher_status(app_catalog::App::Browser)}
}
fn browser_reserve_label(fallback:&'static str,available:bool,reason:&str)->&'static str{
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

pub(crate) fn quil_activation_info(commit:bool)->Result<sex_pdx::app_lifecycle::ActivationInfo,u64>{app_activation_info(app_catalog::App::Quil,commit)}
fn quil_reserve_remaining()->Option<u8>{app_reserve_remaining(app_catalog::App::Quil)}
fn quil_reserve_label(fallback:&'static str,available:bool,reason:&str)->&'static str{
    launcher::reserve_label(fallback,available,reason,quil_reserve_remaining())
}
pub(crate) fn quil_launcher_status()->(bool,&'static str,&'static str){app_launcher_status(app_catalog::App::Quil)}
pub(crate) fn quil_has_focus()->bool{unsafe{FOCUSED_SURFACE_ID==SURFACE_ID_QUIL || quil_activation_info(false).map_or(false,|i|i.state==2&&FOCUSED_SURFACE_ID==i.surface)}}
pub(crate) fn quil_route_slot()->u64{app_route_slot(app_catalog::App::Quil,SLOT_QUIL)}

// The second Spindle subject has its own fixed grant, surface group and route.
pub(crate) fn spindle_activation_info(commit:bool)->Result<sex_pdx::app_lifecycle::ActivationInfo,u64>{app_activation_info(app_catalog::App::Spindle,commit)}
fn spindle_reserve_label(fallback:&'static str,available:bool,reason:&str)->&'static str{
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
