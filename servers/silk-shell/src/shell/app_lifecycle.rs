// SPDX-License-Identifier: GPL-3.0-only
//! App catalog, close, retire and memory-pressure handling.
use crate::*;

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
unsafe fn shell_program_reborn(msg: &sex_pdx::PdxMessage) {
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
            // A window the person sees: this run comes back with the session.
            session_tell(sex_pdx::session_restore::SHOWN,entry.target,entry.task,0);
        }
    }
}
pub(crate) unsafe fn shell_close_poll() {
    let tick = sex_pdx::get_ticks();
    let mut ended = false;
    for entry in APP_CUSTODY.iter_mut().flatten() {
        if !entry.close_due(tick) { continue; }
        let Some(slot) = entry.close_slot() else { continue; };
        // Even successful enqueue can be consumed by an app's nested wait.
        // Keep retry ownership until attested death, paced by `close_wait`.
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
        let status = pdx_call_checked(slot, sex_pdx::app_lifecycle::OP_APP_CLOSE,
            entry.target as u64, entry.task as u64, entry.close_kind()).err().unwrap_or(0);
        if entry.close_sent(status) {
            sex_pdx::serial_record!("[shell.app.close.send] target={} task={} slot={} tick={} accepted={} status={} try={} next_ms={}",entry.target,entry.task,slot,tick,(status==0) as u8,status,entry.close_tries,entry.close_wait());
        }
        // A domain that takes no messages may have ended without its exit notice
        // reaching the Shell. The kernel's record decides; cleanup then runs as usual.
        if status!=0 {
            if let Ok(info)=sex_pdx::app_lifecycle::info(entry.slot) {
                if entry.ended_unannounced(info.target_pd,info.task_id,info.required_mask) {
                    ended=true;
                    sex_pdx::serial_record!("[shell.app.close.ended] target={} task={} reason=kernel_record tries={}",entry.target,entry.task,entry.close_tries);
                }
            }
        }
    }
    if ended { shell_lifecycle_poll(); }
}
const _: () = assert!(app_custody::CLOSE_ASK==sex_pdx::app_lifecycle::CLOSE_ASK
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
unsafe fn shell_retire_app_surface(sid: u64) -> usize {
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

static mut MEMORY_LAST_END: u64 = 0;

/// How long critical pressure must last before a program is ended, and the least time
/// between two ends, so programs get the chance to trim and freed pages to show.
const MEMORY_GRACE_TICKS: u64 = 5_000;
pub(crate) unsafe fn shell_memory_poll() {
    let now = sex_pdx::get_ticks();
    if now.saturating_sub(MEMORY_LAST_LOOK) < 250 { return; }
    MEMORY_LAST_LOOK = now;
    if sex_pdx::program_memory::pressure() != sex_pdx::program_memory::PRESSURE_CRITICAL {
        MEMORY_CRITICAL_SINCE = 0; return;
    }
    if MEMORY_CRITICAL_SINCE == 0 {
        MEMORY_CRITICAL_SINCE = now;
        sex_pdx::serial_record!("[shell.oom.critical] tick={}", now);
        return;
    }
    if now.saturating_sub(MEMORY_CRITICAL_SINCE) < MEMORY_GRACE_TICKS || now.saturating_sub(MEMORY_LAST_END) < MEMORY_GRACE_TICKS { return; }
    let mut pick: Option<(usize, u64)> = None;
    for (i, e) in APP_CUSTODY.iter().enumerate() {
        let Some(e) = e else { continue };
        if e.dead || e.forced || !app_catalog::by_surface(e.target, e.surface).is_some_and(|r| r.app == app_catalog::App::Program) { continue; }
        let pages = sex_pdx::system_stats::domain(e.target).map_or(0, |d| if d.pages == sex_pdx::system_stats::UNKNOWN { 0 } else { d.pages });
        if pick.map_or(true, |(_, p)| pages > p) { pick = Some((i, pages)); }
    }
    let Some((i, pages)) = pick else { return };
    let Some(e) = APP_CUSTODY[i].as_mut() else { return };
    e.forced = true;
    MEMORY_LAST_END = now;
    let ok = force_end_and_wake(e);
    let name = sex_pdx::system_stats::name(e.target);
    let name = &name[..name.iter().position(|&c| c == 0).unwrap_or(16)];
    let name = if name.is_empty() { &b"A program"[..] } else { name };
    let mut text = [0u8; sex_pdx::notify::TEXT_MAX];
    let mut k = 0;
    for &b in name.iter().chain(b" was closed: memory ran out\nIt held the most memory (".iter()) { if k < text.len() { text[k] = b; k += 1; } }
    let mut digits = [0u8; 20]; let mut d = digits.len(); let mut mib = pages * 4 / 1024;
    loop { d -= 1; digits[d] = b'0' + (mib % 10) as u8; mib /= 10; if mib == 0 { break; } }
    for &b in digits[d..].iter().chain(b" MiB).".iter()) { if k < text.len() { text[k] = b; k += 1; } }
    shell_notice(&text[..k], 2);
    sex_pdx::serial_record!("[shell.oom.end] target={} task={} pages={} ok={}", e.target, e.task, pages, ok as u8);
}
