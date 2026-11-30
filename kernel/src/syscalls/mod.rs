
use crate::interrupts::SyscallRegs;
use crate::ipc::messages::MessageType;
use core::sync::atomic::{AtomicUsize, Ordering};
use x86_64::VirtAddr;

const SNAPSHOT_MAX: usize = 64;
const RAW_PRINT_MAX: usize = 4096;

/// Reject addresses whose high bits do not match bit 47 (x86_64 canonical form).
#[inline]
fn is_canonical_addr(addr: u64) -> bool {
    let sign = (addr >> 47) & 1;
    let high = addr >> 48;
    (sign == 0 && high == 0) || (sign == 1 && high == 0xFFFF)
}

/// Validate that every 4 KiB page touched by `[start, start + len)` is mapped,
/// user-accessible, and has the requested read/write permissions under the
/// current PD's user-mode PKRU mask.
///
/// Does NOT hold GLOBAL_VAS or any allocator lock; it only reads the existing
/// page tables via `read_pte_flags`.
/// The caller may read `[start, start + len)` (see `validate_user_bytes`).
pub fn user_bytes_readable(start: u64, len: usize) -> bool { validate_user_bytes(start, len, false) }
/// The caller may write `[start, start + len)`.
pub fn user_bytes_writable(start: u64, len: usize) -> bool { validate_user_bytes(start, len, true) }

/// Parks the caller until its own inbox or reply slot has something, unless it already
/// does. The pending-wake handshake covers publication after these observations. No
/// event is consumed. Returns only if nothing parked; otherwise the task resumes in user
/// mode with `regs` as they are now.
/// Only a domain's main task sleeps here: a reply or message wakes the main task, so a
/// worker (a program's thread) returns at once and polls as before.
unsafe fn wait_unless_pending(regs: &mut crate::interrupts::SyscallRegs) {
    let pd = crate::core_local::CoreLocal::get().current_pd_ref();
    let current = crate::scheduler::SCHEDULERS[crate::core_local::CoreLocal::get().core_id as usize].current_task.load(core::sync::atomic::Ordering::Acquire);
    if current != pd.main_task.load(core::sync::atomic::Ordering::Acquire) { return; }
    let has_message = (*pd.message_ring).len() != 0;
    let has_reply = !pd.incoming_replies.lock().is_empty();
    if !has_message && !has_reply { crate::scheduler::wait_for_message(regs as *const _); }
}

pub(crate) fn validate_user_bytes(start: u64, len: usize, writable: bool) -> bool {
    if len == 0 {
        return true;
    }
    if !is_canonical_addr(start) {
        return false;
    }
    // Validate the inclusive end address independently before any page
    // alignment, masking, or translation.  Reject arithmetic wraparound
    // and any range that touches a non-canonical byte.
    let inclusive_end = match start.checked_add((len as u64) - 1) {
        Some(e) => e,
        None => return false,
    };
    if !is_canonical_addr(inclusive_end) {
        return false;
    }

    let pd = crate::core_local::CoreLocal::get().current_pd_ref();
    let pkru = pd.current_pkru_mask.load(Ordering::Acquire);

    let first_page = start & !0xFFFu64;
    let last_page = inclusive_end & !0xFFFu64;
    let mut va = first_page;
    loop {
        match crate::memory::manager::read_pte_flags(x86_64::VirtAddr::new(va)) {
            // A page committed on first touch that the caller has not touched yet is
            // committed now, as a touch would, then checked again: a program's stack
            // (#306), a service's stack (`service_stack`), a pixel page (`pixel_pages`).
            // The walk reports an absent leaf as an error, so both arms try.
            Err(_) if crate::app_resources::stack_fault(pd, va) == Some(true)
                || crate::service_stack::commit(pd, va) == Some(true)
                || crate::pixel_pages::commit(pd.id, va) == Some(true) => continue,
            Ok(pte) => {
                if (pte & 0x1) == 0 {
                    return false; // not present
                }
                if (pte & 0x4) == 0 {
                    return false; // not user-accessible
                }
                if writable && (pte & 0x2) == 0 {
                    return false; // not writable
                }
                let pkey = ((pte >> 59) & 0xF) as u32;
                let shift = pkey * 2;
                if ((pkru >> shift) & 1) != 0 {
                    return false; // access disabled for this pkey
                }
                if writable && ((pkru >> (shift + 1)) & 1) != 0 {
                    return false; // write disabled for this pkey
                }
            }
            Err(_) => return false,
        }
        if va == last_page {
            break;
        }
        va = match va.checked_add(4096) {
            Some(v) => v,
            None => return false,
        };
    }
    true
}

static mut SNAP_RING: [sex_pdx::SceneSnapshot; SNAPSHOT_MAX] = [sex_pdx::SceneSnapshot {
    layers_ptr: 0, layers_len: 0, cursor_x: 0, cursor_y: 0,
    is_incremental: 0, damage_rects_ptr: 0, damage_rects_len: 0,
}; SNAPSHOT_MAX];

static SNAP_IDX: AtomicUsize = AtomicUsize::new(0);
static mut SNAP_GEN: [u32; SNAPSHOT_MAX] = [0u32; SNAPSHOT_MAX];

// SNAPSHOT_HANDLE = (gen << 32 | idx)
// prevents stale slot reuse attacks after ring wrap
unsafe fn snapshot_ingest(src: *const sex_pdx::SceneSnapshot) -> Result<u64, u64> {
    let size = core::mem::size_of::<sex_pdx::SceneSnapshot>();
    if src.is_null()
        || (src as usize) % core::mem::align_of::<sex_pdx::SceneSnapshot>() != 0
        || !validate_user_bytes(src as u64, size, false)
    {
        return Err(sex_pdx::ERR_CAP_INVALID);
    }
    let idx = SNAP_IDX.fetch_add(1, Ordering::AcqRel) % SNAPSHOT_MAX;
    SNAP_GEN[idx] = SNAP_GEN[idx].wrapping_add(1);
    let slot = &mut SNAP_RING[idx];
    crate::smap::user(|| core::ptr::copy_nonoverlapping(src, slot, 1));
    Ok(((SNAP_GEN[idx] as u64) << 32) | (idx as u64))
}

// Single-path: validate → copy → return status. One unsafe block.
fn snapshot_resolve(handle: u64, out_ptr: *mut sex_pdx::SceneSnapshot) -> u64 {
    let idx = (handle & 0xFFFF_FFFF) as usize;
    let gen = (handle >> 32) as u32;
    let size = core::mem::size_of::<sex_pdx::SceneSnapshot>();
    if idx >= SNAPSHOT_MAX
        || out_ptr.is_null()
        || !validate_user_bytes(out_ptr as u64, size, true)
    {
        return sex_pdx::ERR_CAP_INVALID;
    }
    unsafe {
        if SNAP_GEN[idx] != gen {
            return sex_pdx::ERR_CAP_INVALID; // stale handle
        }
        let snap = &SNAP_RING[idx];
        crate::smap::user(|| core::ptr::copy_nonoverlapping(snap, out_ptr, 1));
    }
    0u64
}

/// Exact runtime region ABI, also exercised by the boot negative selftest.
/// Failed replies expose no prior input or address register values.
pub(crate) fn region_query(pd: &crate::capability::ProtectionDomain, number: u64,
    slot: u64, offset: u64, length: u64, rights: u64) -> [u64; 5]
{
    use crate::capability::CapabilityData;
    use sex_pdx::memory_region::{resolve_info, resolve_register_view};
    let fail = [u64::MAX, 0, 0, 0, 0];
    let Some(slot) = crate::capability_slot::decode_capability_slot(slot) else { return fail; };
    let grant = match pd.find_capability(slot).map(|cap| cap.data) {
        Some(CapabilityData::Region(grant)) => Some(grant),
        Some(CapabilityData::Pci(data)) => data.bar0_view,
        _ => None,
    };
    match number {
        54 => match resolve_register_view(grant.as_ref(), offset, length, rights) {
            Ok(view) => [0, view.virtual_address, view.length, view.dma_address.unwrap_or(0), view.region_id as u64],
            Err(_) => fail,
        },
        55 => match resolve_info(grant.as_ref()) {
            Ok(info) => [0, info.length, info.rights as u64, info.peer_pd.unwrap_or(0) as u64, info.region_id as u64],
            Err(_) => fail,
        },
        _ => fail,
    }
}

pub fn dispatch(regs: &mut SyscallRegs) -> u64 {
    let rax = regs.rax;
    let rdi = regs.rdi;
    let rsi = regs.rsi;
    let rdx = regs.rdx;
    let r10 = regs.r10;
    let r8  = regs.r8;
    crate::cpu_account::count_syscall();

    // Reject full-width selector aliases before lookup, dequeue, allocation,
    // mapping, or reply insertion. Validated selector casts below are safe.
    if !crate::capability_slot::valid_syscall_selectors(rax, rdi, rdx) {
        let error = match rax {
            0 => {
                regs.rsi = 0;
                sex_pdx::ERR_CAP_INVALID
            }
            28 => {
                // Preserve the existing invalid-listen/empty result contract.
                regs.rsi = 0;
                regs.rdx = 0;
                regs.r10 = 0;
                regs.r8 = 0;
                regs.rdi = 0;
                0
            }
            29 => 1,
            68 | 69 | 71 => {
                regs.rsi=0;regs.rdx=0;regs.r10=0;regs.r8=0;
                sex_pdx::pci_command::DENIED
            },
            _ => u64::MAX,
        };
        regs.rax = error;
        return error;
    }

    // A domain asked to end (a desktop restart, or the crash probe in test builds)
    // ends here, as a fault would end it.
    {
        let pd = crate::core_local::CoreLocal::get().current_pd();
        crate::service_restart::ran(pd);
        if crate::service_restart::end_requested(pd) {
            regs.rdi = 0xfe;
            unsafe { crate::scheduler::finish_current_task(regs as *const _) }
        }
        if option_env!("SEXOS_CRASH_PROBE").is_some() {
            if crate::crash_log::probe_pending(pd) {
                crate::crash_log::fault(pd, 0xff, regs.rcx, 0, 0, "crash probe");
                regs.rdi = 0xff;
                unsafe { crate::scheduler::finish_current_task(regs as *const _) }
            }
            // The hang probe: this service is stuck mid-request until the hang watch ends
            // it. Each wake runs the same syscall instruction again (it is 2 bytes long).
            if crate::service_restart::frozen(pd) {
                // The user RIP a resume returns to is the entry stub's saved rcx (see
                // `scheduler::yield_and_switch`: SyscallRegs + 72 + 112).
                unsafe { *((regs as *mut _ as *mut u8).add(184) as *mut u64) -= 2; }
                loop { unsafe { crate::scheduler::park_current_unless(regs as *const _, || false); } }
            }
        }
    }

    let result = match rax {
        85 => crate::crash_log::syscall(regs),
        87 => crate::mesh_stats::syscall(regs).unwrap_or_else(|| crate::cpu_account::syscall(regs)), // SYS_STATS: CPU time and memory by domain, read-only.
        0 => { // SYSCALL_PDX_CALL
            let slot = rdi as u32;
            let num = rsi;
            let arg0 = rdx;
            let arg1 = r10;
            let arg2 = r8;

            let (status, value) = if slot == 0 {
                use crate::capability_slot::{decode_bridge_op, BridgeOp};
                match decode_bridge_op(num) {
                    Some(BridgeOp::BootDisplayQuery) => {
                        let caller=crate::core_local::CoreLocal::get().current_pd_ref().id;
                        match crate::boot_display::query(caller,arg0,arg1,arg2){Some(value)=>(0,value),None=>(sex_pdx::ERR_CAP_INVALID,0)}
                    }
                    Some(BridgeOp::SerialRecord) => {
                        let ptr = arg0 as *const u8;
                        let len = arg1 as usize;
                        if len == 0 {
                            (0u64, 0u64)
                        } else if ptr.is_null()
                            || len > RAW_PRINT_MAX
                            || !validate_user_bytes(arg0, len, false)
                        {
                            (sex_pdx::ERR_CAP_INVALID, 0)
                        } else {
                            let mut copy = [0u8; RAW_PRINT_MAX];
                            crate::smap::user(|| unsafe { core::ptr::copy_nonoverlapping(ptr, copy.as_mut_ptr(), len) });
                            unsafe {
                                let slice = &copy[..len];
                                // The kernel's own prints hold this lock, so whole lines stay whole.
                                let _line = crate::serial::SERIAL1.lock();
                                if crate::serial::is_serial_present() { crate::serial::write_string(slice); }
                                // Services' own records are in the log the stop screen shows.
                                crate::console::write(slice);
                            }
                            (0u64, 0u64)
                        }
                    }
                    Some(BridgeOp::InitArg) => {
                        let core_local = crate::core_local::CoreLocal::get();
                        let sched = &crate::scheduler::SCHEDULERS[core_local.core_id as usize];
                        let current_task_ptr = sched.current_task.load(core::sync::atomic::Ordering::Acquire);
                        if !current_task_ptr.is_null() {
                            let task = unsafe { &mut *current_task_ptr };
                            // Phase 1.5: Pure structural ownership via move semantics.
                            // No identity/PD-ID checks here.
                            if let Some(init_arg) = task.ext_init.take() {
                                let lease = init_arg.display_lease;
                                // Pack lease: [8:bus][8:dev][8:func][16:vendor][16:device]
                                let packed = (lease.bus as u64) 
                                           | ((lease.dev as u64) << 8)
                                           | ((lease.func as u64) << 16)
                                           | ((lease.vendor_id as u64) << 24)
                                           | ((lease.device_id as u64) << 40);
                                (0u64, packed)
                            } else { (sex_pdx::ERR_CAP_INVALID, 0) }
                        } else { (sex_pdx::ERR_CAP_INVALID, 0) }
                    }
                    None => (sex_pdx::ERR_CAP_INVALID, 0),
                }
            } else {
                match crate::ipc::safe_pdx_call(slot, num, arg0, arg1, arg2) {
                    Ok(val) => (0u64, val),
                    Err(e)  => (e, 0u64),
                }
            };

            regs.rsi = value;
            status
        },

        28 => { // SYSCALL_PDX_LISTEN (Phase 25)
            let slot = rdi as u32;
            let core_local = crate::core_local::CoreLocal::get();
            let current_pd = core_local.current_pd_ref();

            let mut s_caller_task = 0u64;
            let (type_id, s_caller_pd, s_arg0, s_arg1, s_arg2): (u64, u64, u64, u64, u64) = {
                // 1. Check priority reply buffer (Syscall 29 source)
                // Reply sender is captured by the kernel at send time.
                let mut replies = current_pd.incoming_replies.lock();
                if slot == 0 && !replies.is_empty() {
                    if let Some(reply) = crate::ipc::messages::IpcReply::take(&mut replies) {
                        drop(replies);
                        { s_caller_task = reply.caller_task as u64;
                            (0x1, reply.caller_pd as u64, reply.value, 0, 0) }
                    } else {
                        drop(replies);
                        (0, 0, 0, 0, 0)
                    }
                } else if slot == 0 {
                    // Slot 0 with no pending reply → always dequeue from self message ring.
                    // (The old cap-table path was dead because find_capability(0) is rejected
                    //  by the 1-indexed id guard in CapabilityTable::find.)
                    drop(replies);
                    unsafe {
                        if let Some(msg) = (*current_pd.message_ring).dequeue() {
                            match msg {
                                MessageType::IpcCall { func_id, arg0, arg1, arg2, caller_pd, caller_task } => {
                                    { s_caller_task = caller_task as u64;
                                        (func_id, caller_pd as u64, arg0, arg1, arg2) }
                                }
                                MessageType::DisplayPrimaryFramebuffer { virt_addr, width, height, pitch } => {
                                    (0x11, 1, virt_addr, (width as u64) | ((height as u64) << 32), pitch as u64)
                                }
                                MessageType::RawInput(scancode) => {
                                    (0x201, 1, scancode as u64, 0, 0)
                                }
                                _ => {
                                    let tid: u64 = match msg {
                                        MessageType::WindowCreate       => 0xDE,
                                        MessageType::CompositorCommit   => 0xDD,
                                        MessageType::SetWindowRoundness => 0xDF,
                                        MessageType::SetWindowBlur      => 0xE0,
                                        MessageType::GetDisplayInfo     => 0xE3,
                                        _                               => 0xFF,
                                    };
                                    (tid, 1, 0, 0, 0)
                                }
                            }
                        } else {
                            (0, 0, 0, 0, 0) // EMPTY
                        }
                    }
                } else {
                    drop(replies);

                    // 2. Resolve Slot to Capability (non-zero slots only)
                    use crate::capability::CapabilityData;
                    let cap = current_pd.find_capability(slot);

                    match cap.map(|c| c.data) {
                        Some(CapabilityData::InputRing) => {
                            crate::interrupts::INPUT_LISTENER.store(current_pd.id, Ordering::Relaxed);
                            if let Some(scancode) = crate::interrupts::INPUT_RING.dequeue() {
                                (0x201, 1, scancode as u64, 0, 0)
                            } else if let Some(scancode) = crate::keyboard::take_pending() {
                                // IRQ1 never came for this byte (x17 first boot: no keys).
                                (0x201, 1, scancode as u64, 0, 0)
                            } else {
                                (0, 0, 0, 0, 0)
                            }
                        }
                        Some(CapabilityData::MessageQueue) => {
                            unsafe {
                                if let Some(msg) = (*current_pd.message_ring).dequeue() {
                                    match msg {
                                        MessageType::IpcCall { func_id, arg0, arg1, arg2, caller_pd, caller_task } => {
                                            { s_caller_task = caller_task as u64;
                                        (func_id, caller_pd as u64, arg0, arg1, arg2) }
                                        }
                                        MessageType::DisplayPrimaryFramebuffer { virt_addr, width, height, pitch } => {
                                            (0x11, 1, virt_addr, (width as u64) | ((height as u64) << 32), pitch as u64)
                                        }
                                        MessageType::RawInput(scancode) => {
                                            (0x201, 1, scancode as u64, 0, 0)
                                        }
                                        _ => {
                                            let tid: u64 = match msg {
                                                MessageType::WindowCreate       => 0xDE,
                                                MessageType::CompositorCommit   => 0xDD,
                                                MessageType::SetWindowRoundness => 0xDF,
                                                MessageType::SetWindowBlur      => 0xE0,
                                                MessageType::GetDisplayInfo     => 0xE3,
                                                _                               => 0xFF,
                                            };
                                            (tid, 1, 0, 0, 0)
                                        }
                                    }
                                } else {
                                    (0, 0, 0, 0, 0)
                                }
                            }
                        }
                        _ => (0, 0, 0, 0, 0), // Unknown/None -> Empty
                    }
                }
            };

            regs.rsi = s_caller_pd;
            regs.rdx = s_arg0;
            regs.r10 = s_arg1;
            regs.r8  = s_arg2;
            regs.rdi = s_caller_task;
            crate::service_restart::inbox(current_pd.id, type_id != 0);

            type_id
        },

        29 => { // SYSCALL_PDX_REPLY
            let target_pd_id = rdi as u32;
            let val = rsi;
            if crate::ipc::router::send_reply(target_pd_id, val).is_ok() { 0 } else { 1 }
        },

        // Ambient physical allocation/mapping and runtime capability minting
        // are unavailable. Boot regions are queried through54/55 only.
        30 | 31 | 50 | 51 => u64::MAX,
        40 => 0, // historical shared-buffer failure convention

        32 => { // SYSCALL_YIELD — cooperative scheduling fallback
            // When the preemptive LAPIC timer does not fire (QEMU limitation),
            // perform a full context switch to the next runnable PD here.
            // yield_and_switch saves the current user context from the syscall
            // entry stub's saved registers, then calls tick()+switch_to().
            // This function never returns; the current PD resumes only when
            // the scheduler round-robins back to it.
            unsafe {
                crate::scheduler::yield_and_switch(regs as *const _);
            }
        },

        43 => { // Existing ABI, now an idempotent boot BAR0 view query.
            let pd = crate::core_local::CoreLocal::get().current_pd_ref();
            let grant = match pd.find_capability(rdi as u32).map(|cap| cap.data) {
                Some(crate::capability::CapabilityData::Pci(data)) => data.bar0_view,
                _ => None,
            };
            if rsi != 0 { u64::MAX } else {
                let size = if rdx == 0 { 4096 } else { rdx };
                sex_pdx::memory_region::resolve_register_view(grant.as_ref(), 0, size,
                    (sex_pdx::memory_region::QUERY_VIEW | sex_pdx::memory_region::READ | sex_pdx::memory_region::WRITE) as u64)
                    .map(|view| view.virtual_address).unwrap_or(u64::MAX)
            }
        },
        54 | 55 => {
            let pd = crate::core_local::CoreLocal::get().current_pd_ref();
            let reply = region_query(pd, rax, rdi, rsi, rdx, r10);
            regs.rsi = reply[1];
            regs.rdx = reply[2];
            regs.r10 = reply[3];
            regs.r8 = reply[4];
            reply[0]
        },
        56 => {
            let pd = crate::core_local::CoreLocal::get().current_pd_ref();
            crate::paging::commit(pd,rdi,rsi,rdx,r10,r8)
        },
        57 | 59 => {
            let pd = crate::core_local::CoreLocal::get().current_pd_ref();
            let reply = if rax == 57 { crate::paging::query(pd,rdi,rsi) }
                else { crate::paging::info(pd,rdi) };
            regs.rsi=reply[1]; regs.rdx=reply[2]; regs.r10=reply[3]; regs.r8=reply[4];
            reply[0]
        },
        58 => {
            let pd = crate::core_local::CoreLocal::get().current_pd_ref();
            crate::paging::reject(pd,rdi,rsi)
        },
        60 => {
            let pd = crate::core_local::CoreLocal::get().current_pd_ref();
            crate::paging::reclaim(pd,rdi,rsi,rdx,r10)
        },
        61 => {
            let pd = crate::core_local::CoreLocal::get().current_pd_ref();
            let reply = crate::paging::cleanup(pd,rdi,rsi);
            regs.rsi=reply[1]; regs.rdx=reply[2]; regs.r10=0; regs.r8=0;
            reply[0]
        },

        62 => { // Self-only task finish; never returns to the exited frame.
            unsafe { crate::scheduler::finish_current_task(regs as *const _) }
        },
        63 => {
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::app_resources::status(pd,rdi,rsi);
            regs.rsi=reply[1]; regs.rdx=reply[2]; regs.r10=reply[3]; regs.r8=reply[4]; reply[0]
        },
        64 => {
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            crate::app_resources::ack(pd,rdi,rsi)
        },
        65 => {
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::app_resources::retire(pd,rdi);
            regs.rsi=reply[1]; regs.rdx=reply[2]; regs.r10=reply[3]; regs.r8=0; reply[0]
        },

        80 => {
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            crate::app_resources::force_end(pd,rdi)
        },
        81 => { // SYS_PROGRAM_MEMORY: self-only, pages from the caller's own row window.
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            // A BOOT service with an arena grows there; a program row in its window.
            let reply=crate::service_memory::grow(pd.id,rdi).unwrap_or_else(||crate::app_resources::grow(pd,rdi));
            regs.rsi=reply[1];regs.rdx=reply[2];
            // Every caller learns the machine's memory pressure, whatever the status.
            regs.r10=crate::program_frames::pressure();reply[0]
        },

        83 => { // SYS_PROGRAM_THREAD: workers of the caller's own run.
            if rdi==sex_pdx::program_threads::SPAWN_ON{crate::program_workers::spawn_service(regs)}
            else{crate::program_workers::call(regs,rdi,rsi,rdx,r10)}
        },

        82 => { // SYS_PROGRAM_CODE: self-only, the run's own heap pages become code or data.
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let mut reply=crate::app_resources::code(pd,rdi,rsi,rdx);
            if reply[0]==crate::app_resource_state::RECALL{crate::denim::recall(pd.id);reply[0]=sex_pdx::program_code::RETRY;}
            regs.rsi=reply[1];regs.rdx=reply[2];reply[0]
        },
        88 => { // SYS_DENIM: compressed memory, Denim only (sex_pdx::denim).
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::denim::call(pd.id,rdi,rsi,rdx,r10,r8);
            regs.rsi=reply[1];regs.rdx=reply[2];regs.r10=reply[3];regs.r8=reply[4];reply[0]
        },

        84 => { // SYS_POWER: shut down, restart, Files' flush answer, power sensors.
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::hal::acpi::invoke(pd,rdi,rsi,rdx,regs.r10,regs.r8);
            regs.rsi=reply[1];regs.rdx=reply[2];regs.r10=reply[3];regs.r8=reply[4];reply[0]
        },

        79 => {
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::program_records::call(pd,rdi,rsi,rdx);
            regs.rsi=reply[1];regs.rdx=reply[2];reply[0]
        },

        67 => {
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::history_recovery::query(pd,rdi,rsi);
            regs.rsi=reply[1];regs.rdx=reply[2];regs.r10=reply[3];regs.r8=reply[4];reply[0]
        },

        66 => {
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::app_resources::activation(pd,rdi,rsi,rdx);
            regs.rsi=reply[1];regs.rdx=reply[2];regs.r10=reply[3];regs.r8=reply[4];reply[0]
        },

        68 => {
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::pci_command::invoke(pd,rdi,rsi,rdx,r10,r8);
            regs.rsi=reply[1];regs.rdx=reply[2];regs.r10=reply[3];regs.r8=reply[4];reply[0]
        },
        69 => {
            let pd = crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::pci_command::identity(pd,rdi,rsi,rdx,r10,r8);
            regs.rsi=reply[1];regs.rdx=reply[2];regs.r10=reply[3];regs.r8=reply[4];
            reply[0]
        },
        90 => { // SYS_DMA: IOMMU loans of the caller's own memory to its own devices.
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::iommu::call(pd,rdi,rsi,rdx,r10,r8);
            regs.rsi=reply[1];regs.rdx=reply[2];regs.r10=reply[3];regs.r8=reply[4];reply[0]
        },
        75 => {
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::pci_command::virtio_layout(pd,rdi,rsi,rdx,r10,r8);
            regs.rsi=reply[1];regs.rdx=reply[2];regs.r10=reply[3];regs.r8=reply[4];reply[0]
        },
        71 => {
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::pci_command::network_config(pd,rdi,rsi,rdx,r10,r8);
            regs.rsi=reply[1];regs.rdx=reply[2];regs.r10=reply[3];regs.r8=reply[4];reply[0]
        },
        74 => {
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::trust_source::invoke(pd,rdi,rsi,rdx,r10,r8);
            regs.rsi=reply[1];regs.rdx=reply[2];regs.r10=reply[3];regs.r8=reply[4];reply[0]
        },
        76 => { // civil time: ms since the Unix epoch, for any task (sex_pdx::clock_source::civil)
            if rdi==sex_pdx::clock_source::civil::SET{
                let pd=crate::core_local::CoreLocal::get().current_pd_ref().id;
                let status=crate::clock_source::set_civil(pd,rsi);regs.rsi=0;status
            }else{match crate::clock_source::civil_ms(){Ok(ms)=>{regs.rsi=ms;0},Err(e)=>{regs.rsi=0;e}}}
        },
        73 => {
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::clock_source::invoke(pd,rdi,rsi,rdx,r10,r8);
            regs.rsi=reply[1];regs.rdx=reply[2];regs.r10=reply[3];regs.r8=reply[4];reply[0]
        },
        72 => {
            let pd=crate::core_local::CoreLocal::get().current_pd_ref();
            let reply=crate::entropy_source::invoke(pd,rdi,rsi,rdx,r10,r8);
            regs.rsi=reply[1];regs.rdx=reply[2];regs.r10=reply[3];regs.r8=reply[4];reply[0]
        },

        34 => { // SYSCALL_GET_TICKS — exposes kernel TICKS counter
            crate::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed)
        },

        42 => { // SYS_SET_STATE
            let state = rdx as u8;
            let core_local = crate::core_local::CoreLocal::get();
            let pd_id = core_local.current_pd_ref().id;
            if state == crate::ipc::state::SVC_STATE_LISTENING {
                crate::ipc::state::set_service_listening(pd_id);
            }
            0
        },

        52 => { // SYS_NET_DIAG
            match rdi {
                0 => {
                    let (status, bytes, source) = crate::hal::pci::get_net_diag();
                    let packed = ((status as u64) << 32)
                        | ((source as u64) << 16)
                        | (core::cmp::min(bytes, 0xFFFF) as u64);
                    crate::serial_println!(
                        "[net.diag.syscall.reply] status={} bytes={} source={}",
                        status,
                        bytes,
                        source
                    );
                    packed
                }
                1 => {
                    let len = crate::hal::pci::get_net_diag_body_len();
                    crate::serial_println!("[net.diag.body.len.reply] len={}", len);
                    len as u64
                }
                2..=9 => {
                    let idx = (rdi - 2) as usize;
                    let chunk = crate::hal::pci::get_net_diag_body_chunk(idx);
                    crate::serial_println!("[net.diag.body.chunk.reply] idx={} ok=1", idx);
                    chunk
                }
                _ => u64::MAX,
            }
        },

        70 => { // PDX_WAIT_SELF_TICKS: bounded delay, current BOOT task only.
            if rsi!=0||rdx!=0||r10!=0||r8!=0 { sex_pdx::ERR_CAP_INVALID }
            else {
                regs.rax=0;
                if unsafe {crate::scheduler::wait_for_message_ticks(regs as *const _,rdi)} {0}
                else {sex_pdx::ERR_CAP_INVALID}
            }
        },

        86 => crate::device_irq::syscall(regs), // SYS_DEVICE: own leases, own vectors, own bits.

        110 => crate::vmx::syscall(regs), // SYS_VM: Drag virtual machines, Machine capability only.
        111 => crate::gate::syscall(regs), // SYS_GATE: PKU gates between trusted services.

        100 => { // PDX_CALL_WAIT: syscall 0 to a slot, then syscall 53, in one entry.
            // The callee runs next on this core if it lives here (a handoff).
            let sched = &crate::scheduler::SCHEDULERS[crate::core_local::CoreLocal::get().core_id as usize];
            sched.arm_handoff(true);
            let called = if rdi == 0 { Err(sex_pdx::ERR_CAP_INVALID) } else { crate::ipc::safe_pdx_call(rdi as u32, rsi, rdx, r10, r8) };
            sched.arm_handoff(false);
            match called {
                Ok(value) => {
                    regs.rsi = value;
                    regs.rax = 0;
                    unsafe { wait_unless_pending(regs) };
                    0
                }
                Err(e) => { regs.rsi = 0; e }
            }
        },

        101 => { // PDX_REPLY_WAIT: syscall 29, then syscall 53 if it was delivered.
            let sched = &crate::scheduler::SCHEDULERS[crate::core_local::CoreLocal::get().core_id as usize];
            sched.arm_handoff(true);
            let sent = crate::ipc::router::send_reply(rdi as u32, rsi).is_ok();
            sched.arm_handoff(false);
            if sent { regs.rax = 0; unsafe { wait_unless_pending(regs) }; 0 } else { 1 }
        },

        102 => unsafe { crate::ipc::recv::call_recv(regs) }, // PDX_CALL_RECV: 100, answer in registers.
        103 => unsafe { crate::ipc::recv::reply_recv(regs) }, // PDX_REPLY_RECV: 101, next request in registers.
        104 => crate::scheduler::sched_syscall(rdi, rsi), // SYS_SCHED: the caller's own deadline class.
        105 => unsafe { crate::ipc_v2::syscall::endpoint_syscall(regs) }, // SYS_ENDPOINT: IPC v2 endpoints.
        106 => unsafe { crate::ipc_v2::syscall::notify_syscall(regs) }, // SYS_NOTIFY: IPC v2 notifications.

        53 => { // PDX_WAIT_SELF: only this domain's own inbox/reply events.
            if rdi != 0 {
                sex_pdx::ERR_CAP_INVALID
            } else {
                regs.rax = 0;
                unsafe { wait_unless_pending(regs) };
                0
            }
        },

        _ => u64::MAX,
    };

    regs.rax = result;
    result
}
