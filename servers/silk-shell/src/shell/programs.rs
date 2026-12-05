// SPDX-License-Identifier: GPL-3.0-only
//! Program rows: launch, bind, end and rebirth.
use crate::*;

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

/// What each program row can do right now, from the rows' own held grants.
fn program_rows()->impl Iterator<Item=(&'static app_catalog::Incarnation,usize,u64)>{
    app_catalog::INCARNATIONS.iter().filter(|row|row.app==app_catalog::App::Program&&row.ordinal!=0)
        .filter(|row|restricted_pool::normal()&&!restricted_routes::busy()&&!restricted_pool::reserved(row.target)||!restricted_routes::busy()&&restricted_pool::fresh_when_lost(row.target))
        .filter(|row|!sex_pdx::desktop_recording::ENABLED||row.target!=sex_pdx::desktop_recording::TARGET)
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
/// Why no row is free, row by row, for the log a refusal leaves.
fn program_rows_record(){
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

pub(crate) static mut RECORD_SPAWN_WANTED: u64 = 0;
static mut RECORD_SPAWN_LEN: u64 = 0;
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
static mut PROGRAM_BIND_PENDING: bool = false;
/// The person asked for the run being started to reach the network.
pub(crate) static mut PROGRAM_NETWORK: bool = false;
/// Files may then serve the program its own folder, and the network service talk to
/// it if the person asked, for this run alone.
fn program_bind(target:u32,task:u32){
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
    if unsafe{lock_wink::refused(code)}{return}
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
const LAUNCH_STATUS_GRACE:u64=250;
const _:()=assert!(sex_pdx::launch::MAX_RUNS==app_catalog::count(app_catalog::App::Program));
pub(crate) static mut LAUNCH_RUNS:[Option<LaunchRun>;sex_pdx::launch::MAX_RUNS]=[None;sex_pdx::launch::MAX_RUNS];
/// The program whose run is being read now: (row, task, cookie).
pub(crate) static mut LAUNCH_ASKER:Option<(u32,u32,u32)>=None;
/// The run being read now is a hidden helper.
static mut LAUNCH_HIDDEN:bool=false;
/// Hidden helper runs: their window is framed off every workspace.
pub(crate) static mut HIDDEN_RUNS:[Option<(u32,u32)>;sex_pdx::launch::MAX_RUNS]=[None;sex_pdx::launch::MAX_RUNS];

/// The Files ticket and workspace of the run Spindle asked for, being read now.
pub(crate) static mut PROGRAM_TICKET:u64=0;
pub(crate) static mut PROGRAM_SCENE:Option<u8>=None;
/// Restored runs and the workspace each window opens on.
static mut PLACED_RUNS:[Option<(u32,u32,u8)>;sex_pdx::launch::MAX_RUNS]=[None;sex_pdx::launch::MAX_RUNS];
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
    // The boot console keeps the session, whichever console window is in front.
    let _=pdx_call(app_catalog::boot_incarnation(app_catalog::App::Spindle).route_slot,sex_pdx::session_restore::OP_SESSION,kind,(target as u64)<<32|task as u64,value);
}
/// A program window moved to `scene`: Spindle's session follows it.
pub(crate) unsafe fn session_placed(frame_surface:u64,scene:u8){
    let Some(e)=APP_CUSTODY.iter().flatten().find(|e|e.shell_surface().unwrap_or(e.surface)==frame_surface)else{return};
    session_tell(sex_pdx::session_restore::PLACED,e.target,e.task,scene as u64);
}
/// Runs Shell gave the network, which alone may hand it on.
static mut NETWORK_RUNS:[Option<(u32,u32)>;sex_pdx::launch::MAX_RUNS]=[None;sex_pdx::launch::MAX_RUNS];
/// The run a program row has now, if `target` is a program row that is running.
pub(crate) fn program_run(target:u32)->Option<(&'static app_catalog::Incarnation,u32)>{
    use sex_pdx::app_lifecycle as a;
    let row=app_catalog::by_target(target).filter(|r|r.app==app_catalog::App::Program)?;
    let info=a::activation(row.activation_slot?,false).ok().filter(|i|i.state==a::ACTIVATION_ACTIVE&&i.successor==target)?;
    Some((row,info.task))
}
fn launch_send(parent:u32,event:sex_pdx::launch::Event){
    let Some((row,_))=program_run(parent)else{return};
    let [a0,a1,a2]=event.wire();
    let status=pdx_call(row.route_slot,sex_pdx::launch::OP_EVENT,a0,a1,a2).0;
    sex_pdx::serial_record!("[shell.launch.event] parent={} event={:?} sent={}",parent,event,(status==0)as u8);
}
pub(crate) unsafe fn launch_started(target:u32,task:u32,network:bool){
    if reader_glue::voice_started(target,task){return}
    if weather_glue::started(target,task){return}
    if lock_wink::started(target,task){return}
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
unsafe fn launch_report(now:u64){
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
fn launch_caller_task(current_task:u32,caller_task:u32)->bool{
    current_task!=0 && current_task==caller_task
}
/// Match the kernel-stamped exact child run, including delayed exit messages.
fn launch_exit_subject(child:u32,child_task:u32,status:Option<u32>,caller:u32,caller_task:u32)->bool{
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
pub(crate) static mut ATTACHED_RUNS: [Option<(u32,u32,u32,u32)>;sex_pdx::launch::MAX_RUNS] = [None;sex_pdx::launch::MAX_RUNS];
/// The task `target`'s row runs now, if it runs.
pub(crate) fn running_task(target:u32)->Option<u32>{
    let row=app_catalog::by_target(target)?;
    let c=sex_pdx::app_lifecycle::catalog(row.lifecycle_slot).ok()?;
    (c.target_pd==target&&sex_pdx::app_lifecycle::info(row.lifecycle_slot)==Err(sex_pdx::app_lifecycle::LIVE)).then_some(c.task_id)
}
fn attached_record(target:u32,task:u32){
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
unsafe fn attached_stop(caller:u32,target:u64){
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
    if store::reply_network(msg.arg0) {
        PROGRAM_NETWORK = true;
        sex_pdx::serial_record!("[shell.program.network] source=files");
    }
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
    // The physical desktop's browser is the Kaleidoscope program; the BOOT reader stays dormant.
    if sex_pdx::display_boot::quiet_desktop() { return spotlight_glue::start_program("kaleidoscope"); }
    if sex_pdx::display_boot::quiet_desktop() {
        return spotlight_glue::start_program("kaleidoscope");
    }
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
