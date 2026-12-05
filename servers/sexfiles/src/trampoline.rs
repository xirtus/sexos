use crate::pdx::{pdx_listen_raw, pdx_reply, serial_println};
use crate::messages;
use crate::vfs;


// SERIAL_DIET_V1: shared budget for hot-loop diagnostics. Early boot keeps
// the full trace (first 120 lines); steady-state loops go quiet so
// serial VM-exits stop dominating wall clock. Error and gate-required
// markers are NOT routed through this.
static mut HOT_LOG_BUDGET: u32 = 120;
#[inline(always)]
fn hot_log() -> bool {
    unsafe {
        if HOT_LOG_BUDGET > 0 { HOT_LOG_BUDGET -= 1; true } else { false }
    }
}

#[no_mangle]
pub extern "C" fn trampoline_main() {
    serial_println!("[sexfiles.trampoline.enter] ok=1");
    crate::restricted_runtime::initialize();
    crate::recording_runtime::initialize();
    crate::fs_service::recover_bindings();
    assert!(crate::proof::run_memory_authority_negative_proof(),
        "SEXFILES_MEMORY_AUTHORITY_NEGATIVE_FAILED");
    // SLOT_STORAGE is statically assigned; no dynamic registration call is used here.
    serial_println!("[sexfiles.trampoline.before_register] slot=1 ok=1");
    // Optional RamFS proof run (compile-time flag).
    // Matches the silk-shell SCENE_SETTINGS_PROTOCOL_PROOF pattern.
    const RAMFS_PROOF_ENABLED: bool =
        option_env!("SEXFILES_RAMFS_PROOF").is_some();
    if RAMFS_PROOF_ENABLED {
        crate::proof::run_all_proofs();
    }
    const DISKFS_OBJECT_TABLE_PROOF_ENABLED: bool =
        option_env!("SEXOS_DISKFS_OBJECT_TABLE_PROOF").is_some();
    if DISKFS_OBJECT_TABLE_PROOF_ENABLED {
        crate::proof::run_diskfs_object_table_proofs();
    }
    const SEXFILES_JOURNAL_PROOF_ENABLED: bool =
        option_env!("SEXOS_SEXFILES_JOURNAL_PROOF").is_some();
    if SEXFILES_JOURNAL_PROOF_ENABLED {
        crate::proof::run_sexfiles_journal_proofs();
    }
    const SEXFILES_REPLAY_PROOF_ENABLED: bool =
        option_env!("SEXOS_SEXFILES_REPLAY_PROOF").is_some();
    if SEXFILES_REPLAY_PROOF_ENABLED {
        crate::proof::run_sexfiles_replay_proofs();
    }
    const SEXFILES_CAP_RECORD_PROOF_ENABLED: bool =
        option_env!("SEXOS_SEXFILES_CAP_RECORD_PROOF").is_some();
    if SEXFILES_CAP_RECORD_PROOF_ENABLED {
        crate::proof::run_sexfiles_cap_record_proofs();
    }
    const LINEN_SEXFILES_METADATA_PROOF_ENABLED: bool =
        option_env!("SEXOS_LINEN_SEXFILES_METADATA_PROOF").is_some();
    if LINEN_SEXFILES_METADATA_PROOF_ENABLED {
        crate::proof::run_linen_sexfiles_metadata_proofs();
    }
    const SEXFILES_FAULT_INJECTION_PROOF_ENABLED: bool =
        option_env!("SEXOS_SEXFILES_FAULT_INJECTION_PROOF").is_some();
    if SEXFILES_FAULT_INJECTION_PROOF_ENABLED {
        crate::proof::run_sexfiles_fault_injection_proofs();
    }
    const SEXFILES_REAL_BLOCK_PROOF_ENABLED: bool =
        option_env!("SEXOS_SEXFILES_REAL_BLOCK_PROOF").is_some();
    if SEXFILES_REAL_BLOCK_PROOF_ENABLED {
        crate::proof::run_sexfiles_real_block_proofs();
    }
    const SEXFILES_REBOOT_PROOF_ENABLED: bool =
        option_env!("SEXOS_SEXFILES_REBOOT_PROOF").is_some();
    if SEXFILES_REBOOT_PROOF_ENABLED {
        crate::proof::run_sexfiles_reboot_proofs();
    }
    const SEXFILES_EXTENT_PROOF_ENABLED: bool =
        option_env!("SEXOS_SEXFILES_EXTENT_PROOF").is_some();
    if SEXFILES_EXTENT_PROOF_ENABLED {
        crate::proof::run_sexfiles_extent_proofs();
    }
    const SEXFILES_CHECKPOINT_PROOF_ENABLED: bool =
        option_env!("SEXOS_SEXFILES_CHECKPOINT_PROOF").is_some();
    if SEXFILES_CHECKPOINT_PROOF_ENABLED {
        crate::proof::run_sexfiles_checkpoint_proofs();
    }
    const DISKFS_100_AP4_WRITE_PROOF_ENABLED: bool =
        cfg!(sexfiles_diskfs100_ap4_write);
    if DISKFS_100_AP4_WRITE_PROOF_ENABLED {
        crate::proof::run_diskfs100_ap4_write_proof();
        // [sexfiles.diskfs100.ap4.write.profile.done] isolated=1
        return;
    }

    const DISKFS_100_AP4_READ_PROOF_ENABLED: bool =
        cfg!(sexfiles_diskfs100_ap4_read);
    const DISKFS_100_AP5_NEG_READ_NO_WRITE_ENABLED: bool =
        cfg!(sexfiles_diskfs100_ap5_neg_read_no_write);
    if DISKFS_100_AP4_READ_PROOF_ENABLED {
        crate::proof::run_diskfs100_ap4_read_proof();
        // [sexfiles.diskfs100.ap4.read.profile.done] isolated=1
        if DISKFS_100_AP5_NEG_READ_NO_WRITE_ENABLED {
            crate::proof::run_diskfs100_ap5_neg_read_no_write();
        }
        return;
    }

    const DISKFS_100_AP5_NEG_MISMATCH_ENABLED: bool =
        cfg!(sexfiles_diskfs100_ap5_neg_mismatch);
    if DISKFS_100_AP5_NEG_MISMATCH_ENABLED {
        crate::proof::run_diskfs100_ap5_neg_mismatch();
        // [sexfiles.diskfs100.ap5.neg.profile.done] case=mismatch
        return;
    }

    const DISKFS_100_AP5_NEG_MISSING_IMAGE_ENABLED: bool =
        cfg!(sexfiles_diskfs100_ap5_neg_missing_image);
    if DISKFS_100_AP5_NEG_MISSING_IMAGE_ENABLED {
        crate::proof::run_diskfs100_ap5_neg_missing_image();
        // [sexfiles.diskfs100.ap5.neg.profile.done] case=missing_image
        return;
    }

    const DISKFS_100_AP5_NEG_FLUSH_SKIP_ENABLED: bool =
        cfg!(sexfiles_diskfs100_ap5_neg_flush_skip);
    if DISKFS_100_AP5_NEG_FLUSH_SKIP_ENABLED {
        crate::proof::run_diskfs100_ap5_neg_flush_skip();
        return;
    }

    const DISKFS_100_AP6_FLUSH_FSYNC_ENABLED: bool =
        cfg!(sexfiles_diskfs100_ap6_flush_fsync);
    if DISKFS_100_AP6_FLUSH_FSYNC_ENABLED {
        crate::proof::run_diskfs100_ap6_flush_fsync();
        return;
    }
    const DISKFS_NEGATIVE_BOUNDS_AUTH_PROOF_ENABLED: bool =
        cfg!(sexfiles_diskfs_negative_bounds_auth_proof);
    if DISKFS_NEGATIVE_BOUNDS_AUTH_PROOF_ENABLED {
        crate::proof::run_diskfs_negative_bounds_auth_proof();
        return;
    }

    const DISKFS_BRIDGE_STRICT_PROOF_ENABLED: bool =
        cfg!(sexfiles_diskfs_bridge_strict_proof);
    if DISKFS_BRIDGE_STRICT_PROOF_ENABLED {
        crate::proof::run_diskfs_bridge_strict_proof_v1();
        return;
    }

    const DISKFS_100_AP2_PROOF_ENABLED: bool =
        cfg!(sexfiles_diskfs100_ap2_proof);
    if DISKFS_100_AP2_PROOF_ENABLED {
        crate::proof::run_diskfs100_ap2_proof();
        // [sexfiles.diskfs100.ap2.profile.done] isolated=1
        return;
    }

    const DISKFS_100_AP3_PROOF_ENABLED: bool =
        cfg!(sexfiles_diskfs100_ap3_proof);
    if DISKFS_100_AP3_PROOF_ENABLED {
        crate::proof::run_diskfs_multi_object_proofs();
        // [sexfiles.diskfs100.ap3.profile.done] isolated=1
        return;
    }

    const DISKFS_MULTI_OBJECT_PROOF_ENABLED: bool = cfg!(sexfiles_diskfs_multi_object_proof);
    const SEXFILES_ROUTE_AUDIT_ONLY: bool = option_env!("SEXFILES_ROUTE_AUDIT_ONLY").is_some();
    if DISKFS_MULTI_OBJECT_PROOF_ENABLED {
        if SEXFILES_ROUTE_AUDIT_ONLY {
            serial_println!("[sexfiles.disk.multi.skip] reason=route_audit");
        } else {
            crate::proof::run_diskfs_multi_object_proofs();
        }
    }

    const SEXOBJECT_VIEW_PROOF_ENABLED: bool =
        option_env!("SEXOS_SEXOBJECT_VIEW_PROOF").is_some();
    if SEXOBJECT_VIEW_PROOF_ENABLED {
        crate::proof::run_sexobject_view_proof();
    }

    const LINEN_DISK_OBJECT_PROOF_ENABLED: bool =
        option_env!("SEXOS_LINEN_DISK_OBJECT_PROOF").is_some();
    if LINEN_DISK_OBJECT_PROOF_ENABLED {
        crate::proof::run_linen_disk_object_proof();
    }

    const SEXFS_V0_SUPERBLOCK_FORMAT_MOUNT_PROOF_ENABLED: bool =
        option_env!("SEXFS_V0_SUPERBLOCK_FORMAT_MOUNT_PROOF").is_some();
    if SEXFS_V0_SUPERBLOCK_FORMAT_MOUNT_PROOF_ENABLED {
        crate::proof::run_sexfs_v0_superblock_format_mount_proofs();
        // [sexfs.v0.superblock_format_mount.profile.done] non_isolated=1
        // Does not return — VFS loop starts after proof.
    }

    const SEXOBJECT_TABLE_PERSIST_PROOF_ENABLED: bool =
        option_env!("SEXOBJECT_TABLE_PERSIST_PROOF").is_some();
    if SEXOBJECT_TABLE_PERSIST_PROOF_ENABLED {
        crate::proof::run_sexobject_table_persist_proofs();
        // [sexobject.table.persist.profile.done] non_isolated=1
    }

    const SEXOBJECT_TABLE_EXTENT_ALLOC_PROOF_ENABLED: bool =
        option_env!("SEXOBJECT_TABLE_EXTENT_ALLOC_PROOF").is_some();
    if SEXOBJECT_TABLE_EXTENT_ALLOC_PROOF_ENABLED {
        crate::proof::run_sexobject_table_extent_alloc_proofs();
        // [sexobject.extent_alloc.profile.done] non_isolated=1
    }

    const SEXOBJECT_EXTENT_WRITE_FULL_BLOCK_PROOF_ENABLED: bool =
        option_env!("SEXOBJECT_EXTENT_WRITE_FULL_BLOCK_PROOF").is_some();
    if SEXOBJECT_EXTENT_WRITE_FULL_BLOCK_PROOF_ENABLED {
        crate::proof::run_sexobject_extent_write_full_block_proofs();
        // [sexobject.full_block.profile.done] non_isolated=1
    }

    const SEXOBJECT_WRITE_READ_PERSIST_PROOF_ENABLED: bool =
        option_env!("SEXOBJECT_WRITE_READ_PERSIST_PROOF").is_some();
    if SEXOBJECT_WRITE_READ_PERSIST_PROOF_ENABLED {
        crate::proof::run_sexobject_write_read_persist_proofs();
        // [sexobject.write_read.profile.done] non_isolated=1
    }

    const SEXOBJECT_MULTI_OBJECT_PROOF_ENABLED: bool =
        option_env!("SEXOBJECT_MULTI_OBJECT_PROOF").is_some();
    if SEXOBJECT_MULTI_OBJECT_PROOF_ENABLED {
        crate::proof::run_sexobject_multi_object_proofs();
        // [sexobject.multi.profile.done] non_isolated=1
    }

    // A system on trial after an update: from here on a failed start falls back.
    crate::updater::on_start();
    serial_println!("[sexfiles.ready]");
    serial_println!("[sexfiles.init.ready] slot=1 ok=1");
    serial_println!("[sexfiles.trampoline.loop.enter] ok=1");

    let mut app_custody=sex_pdx::app_lifecycle::ServiceCustody::new();
    static mut DOCUMENTS:crate::document::Service=crate::document::Service::new();
    let documents=unsafe{&mut DOCUMENTS};
    let mut probes=crate::spindle_probe::Service::new();
    let mut history=crate::spindle_history::Service::new();
    let mut durable_history=crate::history_disk::Durable::new();
    // What stopped on earlier starts, back into the kernel's list; this start's so far, to disk.
    static mut CRASH_KEEPER:crate::crash_keeper::Keeper=crate::crash_keeper::Keeper::new();
    let crash_keeper=unsafe{&mut *core::ptr::addr_of_mut!(CRASH_KEEPER)};
    crash_keeper.load(&mut crate::history_disk::DiskIo);
    crash_keeper.sync(&mut crate::history_disk::DiskIo);
    crate::vfs::mount_workspace();
    crate::gate_ping::prove();
    // The next request, when a reply that waited brought it back in registers.
    let mut next:Option<sex_pdx::PdxMessage>=None;
    loop {
        crate::restricted_runtime::poll();
        let bindings_pending = crate::fs_service::poll_binding_recovery();
        crate::restricted_io::poll();
        history.poll(pdx_reply);probes.poll(pdx_reply);documents.poll(pdx_reply);crate::fs_service::poll_replies();
        static mut SEXFILES_TRAMP_LISTEN_BUDGET: u32 = 8;
        unsafe {
            if SEXFILES_TRAMP_LISTEN_BUDGET > 0 {
                SEXFILES_TRAMP_LISTEN_BUDGET -= 1;
                if hot_log() { serial_println!("[sexfiles.trampoline.listen.enter]"); }
            }
        }
        // SEXFILES_DEFER_V1: drain requests stashed by nested reply-wait
        // loops before listening for new ones — they arrived first.
        let stamped =
            if let Some(m) = next.take() {
                crate::defer_queue::Stamped { message: (m.type_id, m.caller_pd, m.arg0, m.arg1, m.arg2), caller_task: m.caller_task }
            } else if let Some(d) = crate::pdx::defer_pop() {
                d
            } else {
                // Listen on slot 0 (self message ring — all servers use this pattern).
                let m = if bindings_pending||crate::restricted_runtime::pending()||crate::restricted_io::pending()||crate::fs_service::replies_pending()||crate::fs_service::writes_pending()||crate::fs_service::heal_pending()||crate::fs_service::layout_pending()||crate::organize::pending()||history.pending()||probes.pending()||documents.pending(){match sex_pdx::pdx_try_listen_raw(0){Some(m)=>m,None=>{documents.progress(&mut vfs::DocumentBackend);crate::fs_service::commit_when_idle();crate::fs_service::heal_idle();crate::fs_service::layout_idle();crate::fs_service::organize_idle();sex_pdx::sys_yield();continue}}}else{pdx_listen_raw(0)};
                crate::defer_queue::Stamped { message: (m.type_id, m.caller_pd, m.arg0, m.arg1, m.arg2), caller_task: m.caller_task }
            };
        let (msg_type, msg_caller, msg_a0, msg_a1, msg_a2) = stamped.message;
        let msg = crate::pdx::ReplayMsg {
            type_id: msg_type, caller_pd: msg_caller, caller_task: stamped.caller_task,
            arg0: msg_a0, arg1: msg_a1, arg2: msg_a2,
        };
        let caller = msg.caller_pd;
        // Before hot logs, generic replay handlers, or any app-owned operation.
        if crate::restricted_runtime::message(msg.type_id,caller,msg.caller_task,[msg.arg0,msg.arg1,msg.arg2]){continue;}
        if crate::restricted_io::message(msg.type_id,sex_pdx::restricted_helper::Subject{pd:caller,task:msg.caller_task},[msg.arg0,msg.arg1,msg.arg2]){continue;}
        if crate::restricted_runtime::denied(caller){
            if msg.type_id==sex_pdx::fs::OP {
                if let Some(request)=sex_pdx::fs::Request::decode(msg.arg0,msg.arg1,msg.arg2){
                    crate::fs_service::reply_later(caller,sex_pdx::fs::reply(request.seq,sex_pdx::fs::DENIED,0));
                }
            }
            continue;
        }

        if let Some((n,acked))=app_custody.reborn(&mut sex_pdx::app_lifecycle::KernelAuthority,msg.type_id,msg.caller_pd as u64,[msg.arg0,msg.arg1,msg.arg2]){
            sex_pdx::serial_record!("[files.app.reborn.ack] target={} task={} ok={}",n.target_pd,n.task_id,acked as u8);continue;
        }
        if msg.type_id==sex_pdx::app_lifecycle::OP_APP_EXIT {
            if let Some((notice,acked))=app_custody.receive(&mut sex_pdx::app_lifecycle::KernelAuthority,
                msg.type_id,msg.caller_pd as u64,[msg.arg0,msg.arg1,msg.arg2],|notice| {
                    assert!(crate::restricted_io::retire(sex_pdx::restricted_helper::Subject{pd:notice.target_pd,task:notice.task_id}),"RESTRICTED_RETIRE_SCRUB");
                    history.retire(notice.target_pd);probes.retire(notice.target_pd);
                    crate::recording_runtime::retire(notice.target_pd,notice.task_id);
                    assert!(documents.retire(notice.target_pd,&mut vfs::DocumentBackend),"DOCUMENT_SNAPSHOT_RETIRE_SCRUB");
                    let (closed,revoked)=vfs::retire_app_subject(notice.target_pd);
                    sex_pdx::serial_record!("[files.app.cleanup] target={} task={} handles={} caps={} saved_data=retained selection=0",
                        notice.target_pd,notice.task_id,closed,revoked);
                }) {
                sex_pdx::serial_record!("[files.app.cleanup.ack] target={} task={} ok={}",notice.target_pd,notice.task_id,acked as u8);
            }
            continue;
        }
        if msg.type_id==sex_pdx::crash_log::OP_NOTICE && caller==0 {
            crash_keeper.sync(&mut crate::history_disk::DiskIo);
            continue;
        }
        if app_custody.is_retired(caller) { continue; }

        if hot_log() { serial_println!(
            "[sexfiles.trampoline.after_listen] type={:#x} caller={} a0={:#x} a1={:#x}",
            msg.type_id, caller, msg.arg0, msg.arg1
        ); }
        if hot_log() { serial_println!(
            "[sexfiles.route.recv] type={:#x} caller={} a0={:#x} a1={:#x}",
            msg.type_id, caller, msg.arg0, msg.arg1
        ); }

        // The kernel is about to shut down or restart: put every write on the disk first.
        if msg.type_id==sex_pdx::power::OP_PREPARE&&caller==0{
            // Finish document saves already under way before the disk flush; the kernel
            // goes ahead after power::FLUSH_TICKS anyway, so stop a little before that.
            let until=sex_pdx::get_ticks().saturating_add(sex_pdx::power::FLUSH_TICKS*4/5);
            while documents.committing()&&sex_pdx::get_ticks()<until{documents.progress(&mut vfs::DocumentBackend);}
            let saves_done=!documents.committing();
            let flushed=crate::fs_service::flush_for_power()&&saves_done;
            sex_pdx::serial_record!("[files.power.flush] op={} flushed={} document_saves_done={}",msg.arg0,flushed as u8,saves_done as u8);
            sex_pdx::power::ready(flushed);
            continue;
        }
        if msg.type_id==sex_pdx::usb_disk::OP_CHANGED{crate::volumes::usb_changed(msg.caller_pd);continue;}
        if crate::recording_runtime::message(&msg){continue;}
        // Helper macro: when nothing else is pending, answer and wait for the next
        // request in a single kernel entry via `pdx_reply_recv` (sys 103); otherwise
        // fall back to `reply_later` (for queued-reply protocols) or `pdx_reply`.
        macro_rules! reply_fast_queued {
            ($caller:expr, $word:expr) => {{
                let idle = !bindings_pending
                    && !crate::restricted_runtime::pending()
                    && !crate::restricted_io::pending()
                    && !crate::fs_service::replies_pending()
                    && !crate::fs_service::writes_pending()
                    && !crate::organize::pending()
                    && !history.pending()
                    && !probes.pending()
                    && !documents.pending()
                    && crate::pdx::defer_empty();
                match idle.then(|| sex_pdx::ipc_recv::pdx_reply_recv($caller, $word)) {
                    Some(Ok(m)) => next = m,
                    _ => crate::fs_service::reply_later($caller, $word),
                }
            }};
        }
        macro_rules! reply_fast_direct {
            ($caller:expr, $word:expr) => {{
                let idle = !bindings_pending
                    && !crate::restricted_runtime::pending()
                    && !crate::restricted_io::pending()
                    && !crate::fs_service::replies_pending()
                    && !crate::fs_service::writes_pending()
                    && !crate::organize::pending()
                    && !history.pending()
                    && !probes.pending()
                    && !documents.pending()
                    && crate::pdx::defer_empty();
                match idle.then(|| sex_pdx::ipc_recv::pdx_reply_recv($caller, $word)) {
                    Some(Ok(m)) => next = m,
                    _ => { pdx_reply($caller, $word); }
                }
            }};
        }

        if msg.type_id==sex_config::account::OP{if let Some(word)=crate::account_store::handle(caller,msg.arg0,msg.arg1){reply_fast_queued!(caller,word);}continue;}
        if msg.type_id==sex_config::keychain::OP{if let Some(word)=crate::keychain_store::handle(caller,msg.caller_task,msg.arg0,msg.arg1){reply_fast_queued!(caller,word);}continue;}
        if msg.type_id==sex_config::trousseau::OP{if let Some(word)=crate::trousseau_store::handle(caller,msg.arg0,msg.arg1){reply_fast_queued!(caller,word);}continue;}
        if msg.type_id==sex_config::secret::OP{if let Some(word)=crate::password_store::handle(caller,msg.arg0,msg.arg1){reply_fast_queued!(caller,word);}continue;}
        if msg.type_id==sex_pdx::config::OP{let word=crate::config_store::handle(caller,msg.arg0,msg.arg1);reply_fast_queued!(caller,word);continue;}
        if msg.type_id==sex_pdx::wink_advert::OP{if let Some(word)=crate::wink_adverts::handle(caller,msg.arg0,msg.arg1){reply_fast_queued!(caller,word);}continue;}
        if msg.type_id==sex_pdx::bt_bonds::OP{if let Some(word)=crate::bt_bonds::handle(caller,msg.arg0,msg.arg1){reply_fast_queued!(caller,word);}continue;}
        if msg.type_id==sex_pdx::fs::OP{
            let word=crate::fs_service::handle(caller,msg.caller_task,msg.arg0,msg.arg1,msg.arg2);
            reply_fast_queued!(caller,word);
            continue;
        }
        if msg.type_id==sex_pdx::autofill::IDENTIFY {
            if caller==3&&msg.caller_task==3&&msg.arg1<6&&msg.arg2==0 {
                if let Some(subject)=sex_pdx::autofill::Subject::decode(msg.arg0){let word=crate::fs_service::autofill_identity(subject,msg.arg1 as usize);reply_fast_queued!(caller,word);}
            }
            continue;
        }
        if msg.type_id==sex_pdx::dnd::OP_GIVE{
            if caller==3{crate::fs_service::give(msg.arg0,msg.arg1,msg.arg2);}
            continue;
        }
        if msg.type_id==sex_pdx::program_store::OP_BIND{
            if caller==3{crate::fs_service::bind(msg.arg0 as u32,msg.arg1 as u32);}
            continue;
        }
        if msg.type_id==sex_pdx::program_store::OP{
            if caller==3{let word=if crate::recording_runtime::image_busy(){sex_pdx::program_store::failed(sex_pdx::program_store::IMAGE_BUSY)}else{crate::program_store::load([msg.arg0,msg.arg1],msg.arg2 as u32)};reply_fast_queued!(caller,word);}
            continue;
        }
        if msg.type_id==sex_pdx::document::OP{
            if let Some(r)=sex_pdx::document::Request::decode(msg.arg0,msg.arg1,msg.arg2){
                let live=document_caller_live(caller);
                if let Some(v)=documents.handle(caller,live,r,&mut vfs::DocumentBackend){reply_fast_direct!(caller,v);}
            }continue;
        }
        if msg.type_id==sex_pdx::spindle_probe::OP{
            if let Some(r)=sex_pdx::spindle_probe::Request::decode(msg.arg0,msg.arg1,msg.arg2){
                if let Some(v)=probes.handle(caller,crate::spindle_history::live(caller),r,&mut vfs::SpindleProbeBackend){reply_fast_direct!(caller,v);}
            }continue;
        }
        if msg.type_id==sex_pdx::spindle_history::OP {
            // The terminal on the desktop is up and asking for its history: a system on
            // trial after an update has started well enough to keep.
            if crate::spindle_history::live(caller) { crate::updater::on_healthy(); }
            if let Some(value)=history.handle(&vfs::RAMFS,caller,crate::spindle_history::live(caller),msg.arg0,msg.arg1,msg.arg2,&mut durable_history){reply_fast_direct!(caller,value);}
            continue;
        }

        // Route message type_id to VFS handler, passing caller PD for namespace/cap check
        let reply = vfs::handle_vfs_message(msg.type_id, msg.arg0, msg.arg1, msg.arg2, caller);

        // If type_id was 0 (empty/spurious), skip reply
        if msg.type_id != 0 {
            if msg.type_id == messages::OP_DISKFS_READ {
                serial_println!(
                    "[sexfiles.bridge.diskfs.read.reply.sent] caller={} value={:#x}",
                    caller, reply
                );
            }
            reply_fast_direct!(caller, reply);
        }
    }
}

/// The message authenticates a PD. Only its immutable kernel lifecycle grant
/// supplies the task identity; a document request carries no replacement task.
fn document_caller_live(caller:u32)->bool {
    const _:()=assert!(sex_pdx::app_catalog::DOCUMENT_COUNT<=64);
    let Some(i)=sex_pdx::app_catalog::by_target(caller).filter(|i|i.app!=sex_pdx::app_catalog::App::Spindle&&i.app!=sex_pdx::app_catalog::App::Program)else{return false};
    let Some(index)=sex_pdx::app_catalog::DOCUMENT_TARGETS.iter().position(|target|*target==caller)else{return false};
    let(slot,surface)=(i.lifecycle_slot,i.surface);
    let Ok(c)=sex_pdx::app_lifecycle::catalog(slot)else{return false};
    let browser=i.app==sex_pdx::app_catalog::App::Browser;
    if !c.is_subject(caller,surface,3)||(browser&&c.task_id!=i.target){return false}
    let live=sex_pdx::app_lifecycle::info(slot)==Err(sex_pdx::app_lifecycle::LIVE);
    if browser&&live{
        static AUDITED:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
        let bit=1u64<<index;
        if AUDITED.fetch_or(bit,core::sync::atomic::Ordering::Relaxed)&bit==0{
            sex_pdx::serial_record!("[files.browser.import.profile] target={} task={} slot={} surface={} create_only=1 held_storage_route=1 runtime_mint=0",c.target_pd,c.task_id,slot,c.surface_id);
        }
    }
    live
}
