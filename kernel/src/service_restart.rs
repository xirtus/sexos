// SPDX-License-Identifier: GPL-3.0-only
//! A service that ends starts again as it first was. BOOT keeps a copy of every page
//! the service owns before it first runs; a restart puts those pages back, forgets the
//! old run's messages and replies, and points the same task at the same entry. The
//! domain, its key and every capability it holds stay as BOOT made them: nothing is
//! minted, so a restart can never grant more than the first run had.
//!
//! Drivers are supervised as well as restarted. One that holds a message for longer
//! than its hang limit without coming back to its inbox is ended as a fault would end
//! it. Before a driver runs again its devices are reset: bus mastering off, IOMMU loans
//! ended, a function-level reset where the device has one, then BOOT's config and
//! masked interrupt vectors put back. Calls made while it is down are refused (callers
//! retry), and a caller whose call the dead run took gets `PEER_RESTARTED` from a
//! service that answers every call, so it can send it again: exactly one answer each.
//! GPU replacement requires a separate hardware retirement boundary. The generic
//! service path keeps an exited GPU generation down and retains its backing.
use core::sync::atomic::{AtomicU32, Ordering};
use sex_pdx::nvidia_gpu::GPU_PD;
use spin::Mutex;

/// Code and data of one service fit its 16 MiB slot; the stack is 64 KiB under its top
/// (as BOOT maps it; it grows on touch below that, `service_stack`, and pages it grew
/// stay as the last run left them).
const SLOT_BYTES: u64 = 0x0100_0000;
const STACK_BYTES: u64 = 64 * 1024;
const MAX_PAGES: usize = 2048;
/// A service that keeps dying is left down rather than restarted forever: this many
/// restarts, each within `CRASH_LOOP_TICKS` of the one before. A service that runs
/// that long between faults starts a new count, so a long uptime never runs out.
const MAX_RESTARTS: u32 = 8;
const CRASH_LOOP_TICKS: u64 = 60_000;
const PTE_FRAME: u64 = 0x000f_ffff_ffff_f000;

#[derive(Clone, Copy)]
struct Page { frame: u64, pristine: u64 }
/// `kept`: frames of the pages the run asked to keep, in the order it asked. A hot swap
/// moves them to `carried`, and the new image's own keep calls, in the same order, take
/// their contents: a swap is a restart, so a session or ledger survives it as it would one.
struct Service { pd: u32, entry: u64, stack_top: u64, pages: [Page; MAX_PAGES], count: usize, kept: [u64; KEPT], carried: [u64; KEPT] }
const KEPT: usize = 32;
// Net, Files, Input, Bell, Display, Shell, Denim, Saddle, Drive, USB, ACPI, Cufflinks, GPU.
const SERVICES: usize = 13;
static SERVICE: [Mutex<Service>; SERVICES] = [const { Mutex::new(Service { pd: 0, entry: 0, stack_top: 0, pages: [Page { frame: 0, pristine: 0 }; MAX_PAGES], count: 0, kept: [0; KEPT], carried: [0; KEPT] }) }; SERVICES];
// BOOT publishes immutable identity separately; self count cannot contend with its own rearm.
static SERVICE_IDS:[AtomicU32;SERVICES]=[const{AtomicU32::new(0)};SERVICES];
static RESTARTS: [AtomicU32; SERVICES] = [const { AtomicU32::new(0) }; SERVICES];
static LOOP: [AtomicU32; SERVICES] = [const { AtomicU32::new(0) }; SERVICES];
static LAST_RESTART: [core::sync::atomic::AtomicU64; SERVICES] = [const { core::sync::atomic::AtomicU64::new(0) }; SERVICES];
// The GPU service stays in custody after a failed run, even after closing IPC.
static GPU_QUARANTINED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
// Quarantine is published as soon as the old GPU task dies; containment may
// need another poll to wait for its workers before touching PCI or the IOMMU.
static GPU_CONTAINMENT_DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
// Published only after the containment observations finish. A later ACPI
// request must independently recheck PCI and VT-d before changing power.
static GPU_POWER_CUT_READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
// Kernel-owned identity of the contained PD53 run. Never minted by a recovery
// service or inferred from a user-visible log line.
static GPU_CRASH_NONCE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static GPU_CRASH_EPOCH: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub(crate) fn gpu_crash_containment_receipt() -> Option<(u64, u64)> {
    if !gpu_crash_power_cut_ready() { return None; }
    let nonce = GPU_CRASH_NONCE.load(Ordering::Acquire);
    let epoch = GPU_CRASH_EPOCH.load(Ordering::Acquire);
    (nonce != 0 && epoch != 0).then_some((nonce, epoch))
}

/// The ACPI recovery diagnostic may cut power only after the crashed GPU PD
/// has finished mandatory containment. This does not retire its DMA pool.
pub(crate) fn gpu_crash_power_cut_ready() -> bool {
    cfg!(feature = "diagnostic-gpu-elf-swap")
        && GPU_QUARANTINED.load(Ordering::Acquire)
        && GPU_CONTAINMENT_DONE.load(Ordering::Acquire)
        && GPU_POWER_CUT_READY.load(Ordering::Acquire)
        && down(GPU_PD)
        && crate::program_workers::all_dead(GPU_PD)
}
static GAVE_UP: [core::sync::atomic::AtomicBool; SERVICES] = [const { core::sync::atomic::AtomicBool::new(false) }; SERVICES];
/// The tick a dead service's device reset settles; 0 while it is not being reset.
static RESET_AT: [core::sync::atomic::AtomicU64; SERVICES] = [const { core::sync::atomic::AtomicU64::new(0) }; SERVICES];

const DISPLAY_PD: u32 = 1;
const DRIVE_PD: u32 = 2;
const SHELL_PD: u32 = 3;
const INPUT_PD: u32 = 4;
const USB_PD: u32 = 5;
const BELL_PD: u32 = 10;
const NET_PD: u32 = 13;
/// `sex_pdx::pci_command::SADDLE_PD` (init.rs asserts they match).
pub(crate) const SADDLE_PD: u32 = 54;
/// How long a service may hold one message before it counts as hung, in ticks; 0: not
/// watched. Drive's own command deadline is 30 s, so it gets longer than that.
pub(crate) fn hang_limit(pd: u32) -> u64 {
    match pd {
        DRIVE_PD => 45_000,
        INPUT_PD | USB_PD | BELL_PD | NET_PD => 10_000,
        _ => 0,
    }
}
const FILES_PD: u32 = 11;
/// Files, Display and Shell can be busy for a long time without coming back to their
/// inbox (a big save, a slow frame under emulation), so holding a message is not enough
/// to call them hung: `desk_verdict` also asks whether their own code has run. 60 s.
pub(crate) fn desk_limit(pd: u32) -> u64 { if matches!(pd, FILES_PD | DISPLAY_PD | SHELL_PD) { 60_000 } else { 0 } }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Desk { Fine, Slow, Hung }
/// `took`: the tick it took the message it still holds; `ran`: the tick its code last made
/// a syscall; `parked`: its task is blocked, with no wake pending and on no core.
/// Hung only when all three say so: holding past the limit, no syscall for the whole
/// limit, and parked now. A task that is computing (on a core or queued) is only Slow:
/// it is reported, never ended. A task waiting for an answer is never holding (each
/// receive, and the reply wait, marks the inbox visited).
pub(crate) fn desk_verdict(limit: u64, now: u64, took: u64, ran: u64, parked: bool) -> Desk {
    if limit == 0 || took == 0 || now.saturating_sub(took) <= limit { return Desk::Fine; }
    if parked && now.saturating_sub(ran) > limit { Desk::Hung } else { Desk::Slow }
}
/// By desk service (Files, Display, Shell): the tick its code last made a syscall, one
/// cache line each so the cores they run on never share it.
#[repr(align(64))]
struct Stamp(core::sync::atomic::AtomicU64);
static RAN_AT: [Stamp; 3] = [const { Stamp(core::sync::atomic::AtomicU64::new(0)) }; 3];
static SLOW_AT: [core::sync::atomic::AtomicU64; 3] = [const { core::sync::atomic::AtomicU64::new(0) }; 3];
#[inline(always)]
fn desk_index(pd: u32) -> Option<usize> { match pd { FILES_PD => Some(0), DISPLAY_PD => Some(1), SHELL_PD => Some(2), _ => None } }
/// Syscall entry: a desk service's code ran. Written at most once a tick.
#[inline(always)]
pub fn ran(pd: u32) {
    let Some(i) = desk_index(pd) else { return };
    let now = crate::interrupts::TICKS.load(Ordering::Relaxed);
    if RAN_AT[i].0.load(Ordering::Relaxed) != now { RAN_AT[i].0.store(now, Ordering::Relaxed); }
}
/// Services that answer every call they take, so every owed reply was really awaited.
pub(crate) fn answers_every_call(pd: u32) -> bool { matches!(pd, DRIVE_PD | USB_PD) }
/// Drivers whose devices get a function-level reset before they run again (Saddle too,
/// for the outside drivers it hosts; not Display: that would drop the firmware's screen).
fn resets_devices(pd: u32) -> bool { matches!(pd, DRIVE_PD | USB_PD | BELL_PD | NET_PD | SADDLE_PD) }

/// By domain id: the tick it last looked at its inbox, and whether it then took something.
static INBOX_AT: [core::sync::atomic::AtomicU64; 64] = [const { core::sync::atomic::AtomicU64::new(0) }; 64];
/// By domain id: the tick the watch first saw calls waiting in its inbox (0: none).
static QUEUED_SINCE: [core::sync::atomic::AtomicU64; 64] = [const { core::sync::atomic::AtomicU64::new(0) }; 64];
static HOLDING: [core::sync::atomic::AtomicBool; 64] = [const { core::sync::atomic::AtomicBool::new(false) }; 64];
/// Domains that are down (dead, or being reset): calls to them are refused until they run.
static DOWN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Test builds: domains stopped mid-request by the hang probe.
static FROZEN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// From the inbox syscalls: `pd` looked at its inbox and took a message (or not).
pub fn inbox(pd: u32, took: bool) {
    if pd == 0 || pd >= 64 { return; }
    INBOX_AT[pd as usize].store(crate::interrupts::TICKS.load(Ordering::Relaxed), Ordering::Relaxed);
    HOLDING[pd as usize].store(took, Ordering::Relaxed);
}
/// Whether `pd` holds a message it took and has not come back to its inbox since.
pub fn holding(pd: u32) -> bool { pd != 0 && pd < 64 && HOLDING[pd as usize].load(Ordering::Relaxed) }
/// Whether calls to `pd` are refused because it is down. Checked under its credit lock.
pub fn down(pd: u32) -> bool { pd != 0 && pd < 64 && DOWN.load(Ordering::Acquire) & 1 << pd != 0 }
/// Test builds: stop `pd` at its syscalls from now on, as a driver stuck on its device.
pub fn freeze(pd: u32) { if pd != 0 && pd < 64 { FROZEN.fetch_or(1 << pd, Ordering::AcqRel); } }
pub fn frozen(pd: u32) -> bool { pd != 0 && pd < 64 && FROZEN.load(Ordering::Relaxed) & 1 << pd != 0 }

fn code_base(domain_id: u8) -> u64 { 0x4000_0000 + (domain_id as u64).saturating_sub(1) * SLOT_BYTES }
fn stack_top(domain_id: u8) -> u64 { 0x7000_0000_0000 + (domain_id as u64).saturating_sub(1) * SLOT_BYTES + 0x0010_0000 }

/// At BOOT, before the service first runs: remember every writable page it owns as it is now.
pub fn capture(pd_id: u32, domain_id: u8) {
    if pd_id == 0 { return; }
    let pd = crate::ipc::DOMAIN_REGISTRY.get(pd_id).expect("SERVICE_RESTART_DOMAIN");
    let main = pd.main_task.load(Ordering::Acquire);
    assert!(!main.is_null(), "SERVICE_RESTART_TASK");
    let (index,mut s)=SERVICE.iter().enumerate().map(|(i,m)|(i,m.lock())).find(|(_,s)|s.pd==0).expect("SERVICE_RESTART_SLOTS");
    let (base, top) = (code_base(domain_id), stack_top(domain_id));
    let ranges = [(base, base + SLOT_BYTES), (top - STACK_BYTES, top)];
    for (start, end) in ranges {
        for va in (start..end).step_by(4096) {
            let Some(leaf) = crate::boot_memory::existing_leaf_address(va) else { continue };
            let value = unsafe { core::ptr::read_volatile(leaf as *const u64) };
            // Present, user, on this service's key: its own page.
            if value & 5 != 5 || (value >> 59) & 15 != pd.pku_key as u64 { continue; }
            // Read-only pages (code, constants, fonts) cannot change, so a restart has
            // nothing to put back there; only writable pages are copied.
            if value & 2 == 0 { continue; }
            assert!(s.count < MAX_PAGES, "SERVICE_RESTART_PAGES");
            let n = s.count;
            s.pages[n] = Page { frame: value & PTE_FRAME, pristine: 0 };
            s.count += 1;
        }
    }
    // One reservation holds every copy.
    let count = s.count;
    let copies = crate::boot_memory::backing(count as u64 * 4096);
    for (i, page) in s.pages[..count].iter_mut().enumerate() {
        page.pristine = copies + i as u64 * 4096;
        crate::boot_memory::copy_frame(page.frame, page.pristine);
    }
    s.pd = pd_id;
    s.entry = unsafe { (*main).context.rip };
    s.stack_top = top;
    crate::device_irq::snapshot(pd_id);
    SERVICE_IDS[index].store(pd_id,Ordering::Release);
    crate::serial_println!("[boot.service.restartable] pd={} task={} pages={} entry={:#x}", pd_id, unsafe{(*main).id}, s.count, s.entry);
}

/// A service keeps `pages` of its own pages from `va` across its restarts: a restart
/// leaves them as the last run wrote them, so the next run can pick its session up.
/// Only pages BOOT captured for this very service, at most 4.
pub fn keep(pd: u32, va: u64, pages: u64) -> bool {
    if pd == 0 || va & 0xfff != 0 || !(1..=4).contains(&pages) { return false; }
    let Some(mut s) = SERVICE.iter().map(|m| m.lock()).find(|s| s.pd == pd) else { return false };
    let mut found = [usize::MAX; 4];
    for (n, slot) in found.iter_mut().enumerate().take(pages as usize) {
        let Some(leaf) = crate::boot_memory::existing_leaf_address(va + n as u64 * 4096) else { return false };
        let frame = unsafe { core::ptr::read_volatile(leaf as *const u64) } & PTE_FRAME;
        let count = s.count;
        let Some(i) = s.pages[..count].iter().position(|p| p.frame == frame) else { return false };
        *slot = i;
    }
    for i in found.into_iter().filter(|&i| i != usize::MAX) {
        s.pages[i].pristine = 0;
        let frame = s.pages[i].frame;
        if s.kept.contains(&frame) { continue; }
        // Past KEPT pages the page is still kept for crash restarts, just not carried by a swap.
        let Some(n) = s.kept.iter().position(|&f| f == 0) else { continue };
        s.kept[n] = frame;
        // The run before a hot swap kept a page here: its contents come with it.
        if s.carried[n] != 0 { crate::boot_memory::copy_frame(s.carried[n], frame); s.carried[n] = 0; }
    }
    true
}

/// Whether `pd` retains its service resources after exit. This includes a
/// quarantined GPU whose device may still hold references to those resources.
pub fn starts_again(pd: u32) -> bool {
    SERVICE_IDS.iter().position(|id| pd != 0 && id.load(Ordering::Acquire) == pd).is_some_and(|i| !GAVE_UP[i].load(Ordering::Acquire))
}
/// Whether `pd` is a service given up on: it runs no more and holds nothing of any run.
pub fn gone(pd: u32) -> bool {
    SERVICE_IDS.iter().position(|id| pd != 0 && id.load(Ordering::Acquire) == pd).is_some_and(|i| GAVE_UP[i].load(Ordering::Acquire))
}
/// How many times the service in domain `pd` has been started again.
pub fn restarts_of(pd: u32) -> u32 {
    SERVICE_IDS.iter().position(|id|pd!=0&&id.load(Ordering::Acquire)==pd)
        .map_or(0,|i|RESTARTS[i].load(Ordering::Acquire))
}

/// Snapshot only a genuinely held route, under the same lock as peer rearm.
pub fn peer_state(holder:&crate::capability::ProtectionDomain,slot:u64)->Result<sex_pdx::crash_log::PeerState,u64>{
    use sex_pdx::crash_log::{self as w,PeerLife as L,PeerState};
    use crate::scheduler::task_ownership::Phase;
    let slot=crate::capability_slot::decode_capability_slot(slot).ok_or(w::INVALID)?;
    let target=match holder.find_capability(slot).map(|c|c.data){Some(crate::capability::CapabilityData::Domain(pd))=>pd,_=>return Err(w::DENIED)};
    let mut contended=false;
    for index in 0..SERVICES{
        let Some(service)=SERVICE[index].try_lock()else{contended=true;continue};
        if service.pd==0 || service.pd!=target{continue}
        let domain=crate::ipc::DOMAIN_REGISTRY.get(target).ok_or(w::NOT_FOUND)?;
        let main=domain.main_task.load(Ordering::Acquire);
        let main=unsafe{main.as_ref()}.ok_or(w::INVALID)?;
        if main.id==0 || main.context.pd_id!=target as u64 || main.context.pd_ptr!=domain as *const _{return Err(w::INVALID)}
        let state=main.state.snapshot();
        let ending=target<64 && END_REQUESTS.load(Ordering::Acquire)&(1u64<<target)!=0;
        let life=if GAVE_UP[index].load(Ordering::Acquire){L::GaveUp}
            else if state.exited{if state.phase==Phase::Dead&&state.owner_core.is_none(){L::Dead}else{L::Exited}}
            else if state.phase==Phase::Dead{return Err(w::INVALID)}
            else if ending{L::Ending}else if state.fault_blocked{L::FaultBlocked}
            else if state.phase==Phase::Constructed{L::Starting}else{L::Live};
        let epoch=(RESTARTS[index].load(Ordering::Acquire) as u64).checked_add(1).ok_or(w::INVALID)?;
        return Ok(PeerState{epoch,life})
    }
    Err(if contended{w::RETRY}else{w::NOT_FOUND})
}

/// Domains asked to end at their next syscall, as a fault would end them (one bit each).
static END_REQUESTS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Ask domain `pd` to end at its next syscall, and wake it so it makes one.
pub fn request_end(pd: u32) {
    if pd == 0 || pd >= 64 { return; }
    END_REQUESTS.fetch_or(1 << pd, Ordering::AcqRel);
    if let Some(domain) = crate::ipc::DOMAIN_REGISTRY.get(pd) {
        crate::scheduler::unpark_thread(domain.main_task.load(Ordering::Acquire));
    }
}
/// From syscall entry: whether the caller was asked to end (and forget the request).
pub fn end_requested(pd: u32) -> bool {
    if pd == 0 || pd >= 64 || END_REQUESTS.load(Ordering::Relaxed) & (1 << pd) == 0 { return false; }
    END_REQUESTS.fetch_and(!(1 << pd), Ordering::AcqRel) & (1 << pd) != 0
}

/// Display and Shell hold the whole desktop. Both start again in place; one that
/// keeps dying is given up on, and then the machine stops (screen, record,
/// restart) instead of leaving a frozen desktop.
const DESKTOP: [u32; 2] = [DISPLAY_PD, SHELL_PD];
static DESKTOP_STOPPED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// From the timer, IF masked: a service whose task has ended starts again.
/// Returns whether a service end is still being handled (or a slot was busy).
pub fn poll() -> bool {
    let mut busy = false;
    for index in 0..SERVICES { busy |= poll_one(index); }
    // New crash records (a fault, this restart) go to Files for the disk ring.
    crate::crash_log::poll();
    for pd_id in DESKTOP {
        let mut held = false;
        let slot = (0..SERVICES).find(|&i| match SERVICE[i].try_lock() { Some(s) => s.pd == pd_id, None => { held = true; false } });
        if held || slot.is_some_and(|i| !GAVE_UP[i].load(Ordering::Relaxed)) { continue; }
        let Some(pd) = crate::ipc::DOMAIN_REGISTRY.get(pd_id) else { continue };
        let main = pd.main_task.load(Ordering::Acquire);
        if main.is_null() { continue; }
        let state = unsafe { (*main).state.snapshot() };
        if state.exited && state.phase == crate::scheduler::task_ownership::Phase::Dead
            && !DESKTOP_STOPPED.swap(true, Ordering::AcqRel) {
            crate::console::stop(format_args!("{} ended and keeps ending. The desktop cannot go on without it, so the machine restarts.",
                sex_pdx::crash_log::domain_name(pd_id)));
        }
    }
    busy
}
#[derive(Clone, Copy)]
struct SwapPage { leaf: u64, pte: u64, pristine: u64 }
struct PendingSwap { pd: u32, entry: u64, count: usize, gpu_epoch: u64, pages: [SwapPage; MAX_PAGES] }
static PENDING: Mutex<PendingSwap> = Mutex::new(PendingSwap { pd: 0, entry: 0, count: 0, gpu_epoch: 0, pages: [SwapPage { leaf: 0, pte: 0, pristine: 0 }; MAX_PAGES] });
static PENDING_PD: AtomicU32 = AtomicU32::new(0);

/// Stage a validated, relocated, PKU-scanned PIE ELF for restartable server `target_pd` and end it cleanly.
pub fn replace_image(target_pd: u32, elf: &[u8]) -> Result<u64, u64> {
    use sex_pdx::crash_log as w;
    let err = |r: &str, c: u64| { crate::serial_println!("[service.hotswap.err] pd={} reason={}", target_pd, r); Err(c) };
    let Some(index) = SERVICE_IDS.iter().position(|id| target_pd != 0 && id.load(Ordering::Acquire) == target_pd) else { return err("not_restartable", w::NOT_FOUND) };
    let Some(domain) = crate::ipc::DOMAIN_REGISTRY.get(target_pd) else { return err("no_domain", w::NOT_FOUND) };
    let gpu_epoch = if target_pd == GPU_PD {
        if GPU_QUARANTINED.load(Ordering::Acquire) || down(target_pd) {
            return err("gpu_quarantined", w::DENIED);
        }
        let Some(epoch) = crate::pci_command::nvidia_swap_stage_ready(domain) else {
            return err("gpu_reset_unverified", w::DENIED);
        };
        epoch
    } else { 0 };
    let (pkey, base) = (domain.pku_key, code_base(target_pd as u8));
    let Ok(parsed) = crate::program_image::parse(elf, SLOT_BYTES) else { return err("bad_elf", w::INVALID) };
    let (mut image_pages, mut writable_pages) = (0usize, 0usize);
    for seg in &parsed.segments[..parsed.count] {
        let (first, last) = ((seg.window / 4096) as usize, ((seg.window + seg.memory - 1) / 4096) as usize);
        image_pages = image_pages.max(last + 1);
        if seg.writable { writable_pages += last - first + 1; }
    }
    if image_pages == 0 || image_pages > MAX_PAGES || writable_pages + (STACK_BYTES / 4096) as usize > MAX_PAGES { return err("too_many_pages", w::INVALID); }
    let Some(mut pending) = PENDING.try_lock() else { return err("busy", w::RETRY) };
    if pending.pd != 0 { return err("busy", w::RETRY); }
    let (mut frames, mut pristines, mut ptes, mut exec) = (alloc::vec![0u64; image_pages], alloc::vec![0u64; image_pages], alloc::vec![0u64; image_pages], alloc::vec![false; image_pages]);
    let free_all = |f: &[u64], p: &[u64]| { for &x in f.iter().chain(p.iter()) { if x != 0 { crate::program_frames::give(x); } } };
    for seg in &parsed.segments[..parsed.count] {
        for idx in (seg.window / 4096) as usize..=((seg.window + seg.memory - 1) / 4096) as usize {
            if frames[idx] == 0 {
                let Some(f) = crate::program_frames::take() else { free_all(&frames, &pristines); return err("no_memory", w::FULL) };
                frames[idx] = f; ptes[idx] = f | 5 | ((pkey as u64) << 59) | if seg.writable { 2 } else { 0 } | if !seg.executable { 1 << 63 } else { 0 };
            }
            exec[idx] |= seg.executable;
        }
    }
    let write = |mut at: u64, mut b: &[u8]| -> bool {
        while !b.is_empty() {
            let Some(&f) = frames.get((at / 4096) as usize).filter(|&&x| x != 0) else { return false };
            let n = b.len().min(4096 - (at as usize & 4095));
            crate::boot_memory::write_frames(f + (at & 4095), &b[..n]); at += n as u64; b = &b[n..];
        }
        true
    };
    for seg in &parsed.segments[..parsed.count] { if !write(seg.window, &elf[seg.offset as usize..seg.offset as usize + seg.file as usize]) { free_all(&frames, &pristines); return err("segment", w::INVALID); } }
    for i in 0..parsed.rela_count {
        let Some((at, val)) = crate::program_image::relocation(elf, &parsed, i, base) else { free_all(&frames, &pristines); return err("relocation", w::INVALID) };
        if !write(at, &val.to_le_bytes()) { free_all(&frames, &pristines); return err("relocation", w::INVALID); }
    }
    let Some(hhdm) = crate::HHDM_REQUEST.response().map(|r| r.offset) else { free_all(&frames, &pristines); return err("no_hhdm", w::INVALID) };
    let mut scan = sex_pdx::program_code::Scan::new();
    for idx in 0..image_pages {
        if !exec[idx] || frames[idx] == 0 { scan = sex_pdx::program_code::Scan::new(); continue; }
        let page = unsafe { core::slice::from_raw_parts((frames[idx] + hhdm) as *const u8, 4096) };
        if scan.feed(page, false).is_some() { free_all(&frames, &pristines); return err("key_instruction", w::DENIED); }
    }
    let mut count = 0usize;
    for idx in 0..image_pages {
        if frames[idx] == 0 { continue; }
        let Some(leaf) = crate::boot_memory::arena_leaf(base + idx as u64 * 4096, pkey) else { free_all(&frames, &pristines); return err("no_pt", w::FULL) };
        if ptes[idx] & 2 != 0 {
            let Some(pf) = crate::program_frames::take() else { free_all(&frames, &pristines); return err("no_memory", w::FULL) };
            crate::boot_memory::copy_frame(frames[idx], pf); pristines[idx] = pf;
        }
        pending.pages[count] = SwapPage { leaf, pte: ptes[idx], pristine: pristines[idx] }; count += 1;
    }
    let entry = base + parsed.entry;
    (pending.entry, pending.count, pending.pd, pending.gpu_epoch) = (entry, count, target_pd, gpu_epoch);
    PENDING_PD.store(target_pd, Ordering::Release); drop(pending);
    GAVE_UP[index].store(false, Ordering::Release); LOOP[index].store(0, Ordering::Release); request_end(target_pd);
    crate::serial_println!("[service.hotswap.ok] pd={} entry={:#x} bytes={}", target_pd, entry, elf.len());
    Ok(entry)
}

fn apply_swap(s: &mut Service, pd: &crate::capability::ProtectionDomain, swap: &PendingSwap) {
    let (mut stack, mut n_stack, base) = ([Page { frame: 0, pristine: 0 }; (STACK_BYTES / 4096) as usize], 0usize, code_base(s.pd as u8));
    for va in (s.stack_top.saturating_sub(STACK_BYTES)..s.stack_top).step_by(4096) {
        let Some(leaf) = crate::boot_memory::existing_leaf_address(va) else { continue };
        let frame = unsafe { core::ptr::read_volatile(leaf as *const u64) } & PTE_FRAME;
        if let Some(&p) = s.pages[..s.count].iter().find(|p| p.frame == frame) { if n_stack < stack.len() { stack[n_stack] = p; n_stack += 1; } }
    }
    for va in (base..base + SLOT_BYTES).step_by(4096) {
        let Some(leaf) = crate::boot_memory::existing_leaf_address(va) else { continue };
        let val = unsafe { core::ptr::read_volatile(leaf as *const u64) };
        if val & 5 == 5 && (val >> 59) & 15 == pd.pku_key as u64 { unsafe { core::ptr::write_volatile(leaf as *mut u64, 0) }; }
    }
    let mut n = 0usize;
    for sp in &swap.pages[..swap.count] {
        unsafe { core::ptr::write_volatile(sp.leaf as *mut u64, sp.pte) };
        if sp.pristine != 0 && n < MAX_PAGES { s.pages[n] = Page { frame: sp.pte & PTE_FRAME, pristine: sp.pristine }; n += 1; }
    }
    for &p in &stack[..n_stack] { if n < MAX_PAGES { s.pages[n] = p; n += 1; } }
    (s.count, s.entry) = (n, swap.entry);
    // The old image's kept frames are unmapped now, but still hold what it kept.
    (s.carried, s.kept) = (s.kept, [0; KEPT]);
    crate::smp::tlb::flush_pages(usize::MAX, core::iter::empty());
}

fn close_run(pd: u32, endpoint_error: u64) {
    DOWN.fetch_or(1 << pd, Ordering::AcqRel);
    crate::scheduler::purge_handoff_for_pd(pd);
    crate::program_workers::end(pd);
    let v2_woken = crate::ipc_v2::syscall::teardown_pd(pd, endpoint_error);
    if v2_woken != 0 { crate::serial_println!("[service.restart.ipc_v2] pd={} woken={}", pd, v2_woken); }
}

fn poll_one(index: usize) -> bool {
    let Some(mut s) = SERVICE[index].try_lock() else { return true };
    if s.pd == 0 || GAVE_UP[index].load(Ordering::Relaxed) { return false; }
    let Some(pd) = crate::ipc::DOMAIN_REGISTRY.get(s.pd) else { return false };
    let main = pd.main_task.load(Ordering::Acquire);
    if main.is_null() { return false; }
    let state = unsafe { (*main).state.snapshot() };
    let now = crate::interrupts::TICKS.load(Ordering::Relaxed);
    if !state.exited {
        // A driver that took a message and has not been back to its inbox for its limit
        // (or leaves a full inbox untouched) is stuck: end it, as a fault would.
        let (limit, at) = (hang_limit(s.pd), INBOX_AT[s.pd as usize].load(Ordering::Relaxed));
        // Queued work counts from when the watch first saw it, not from the last empty
        // look: a driver parked idle for minutes is not late for a call that just came.
        let queued = &QUEUED_SINCE[s.pd as usize];
        if pd.inbox.queued() == 0 { queued.store(0, Ordering::Relaxed); }
        else if queued.load(Ordering::Relaxed) == 0 { queued.store(now, Ordering::Relaxed); }
        let since = if HOLDING[s.pd as usize].load(Ordering::Relaxed) { at }
            else { match queued.load(Ordering::Relaxed) { 0 => now, q => q.max(at) } };
        if let Some(i) = desk_index(s.pd).filter(|_| HOLDING[s.pd as usize].load(Ordering::Relaxed)) {
            let parked = state.blocked && !state.pending && state.owner_core.is_none();
            match desk_verdict(desk_limit(s.pd), now, at, RAN_AT[i].0.load(Ordering::Relaxed), parked) {
                Desk::Fine => {}
                Desk::Slow => if SLOW_AT[i].swap(at, Ordering::Relaxed) != at {
                    crate::serial_println!("[service.slow] pd={} held_ticks={} queued={} parked={}", s.pd, now - at, pd.inbox.queued(), parked as u8);
                },
                Desk::Hung => if unsafe { (*main).state.exit() } {
                    crate::scheduler::purge_handoff_for_task(main);
                    crate::serial_println!("[service.hung] pd={} held_ticks={} queued={} desk=1", s.pd, now - at, pd.inbox.queued());
                    crate::crash_log::fault(s.pd, 0xfd, unsafe { (*main).context.rip }, 0, now - at, "no answer (stuck)");
                    crate::scheduler::unpark_thread(main);
                    return true;
                },
            }
        }
        if limit != 0 && at != 0 && now.saturating_sub(since) > limit && unsafe { (*main).state.exit() } {
            crate::scheduler::purge_handoff_for_task(main);
            crate::serial_println!("[service.hung] pd={} held_ticks={} queued={}", s.pd, now - since, pd.inbox.queued());
            crate::crash_log::fault(s.pd, 0xfd, unsafe { (*main).context.rip }, 0, now - since, "no answer (hung)");
            crate::scheduler::unpark_thread(main);
            return true;
        }
        return false;
    }
    if state.phase != crate::scheduler::task_ownership::Phase::Dead || state.owner_core.is_some() { return true; }
    if s.pd == GPU_PD {
        if GPU_CONTAINMENT_DONE.load(Ordering::Acquire) { return false; }
        let staged = PENDING_PD.load(Ordering::Acquire) == GPU_PD
            && !GPU_QUARANTINED.load(Ordering::Acquire);
        if !staged && !GPU_QUARANTINED.swap(true, Ordering::AcqRel) {
            crate::serial_println!("[service.restart.quarantined] pd={} reason=gpu_reset_unverified", s.pd);
        }
        if !down(s.pd) {
            close_run(s.pd, if staged { sex_pdx::endpoint::E_RESTARTED } else { sex_pdx::endpoint::E_CLOSED });
        }
        if !crate::program_workers::all_dead(s.pd) { return true; }
        if staged {
            let Some(mut swap) = PENDING.try_lock() else { return true };
            if swap.pd == GPU_PD && swap.gpu_epoch != 0 {
                match crate::pci_command::nvidia_admit_swap_epoch(pd) {
                    Ok(epoch) if epoch == swap.gpu_epoch => {
                        apply_swap(&mut s, pd, &swap);
                        swap.pd = 0;
                        swap.gpu_epoch = 0;
                        PENDING_PD.store(0, Ordering::Release);
                        drop(swap);
                        for page in s.pages[..s.count].iter().filter(|p| p.pristine != 0) {
                            crate::boot_memory::copy_frame(page.pristine, page.frame);
                        }
                        let (dropped, _) = pd.inbox.clear();
                        FROZEN.fetch_and(!(1 << s.pd), Ordering::AcqRel);
                        INBOX_AT[s.pd as usize].store(now, Ordering::Relaxed);
                        HOLDING[s.pd as usize].store(false, Ordering::Relaxed);
                        QUEUED_SINCE[s.pd as usize].store(0, Ordering::Relaxed);
                        let count = RESTARTS[index].fetch_add(1, Ordering::Relaxed) + 1;
                        let id = unsafe { (*main).id };
                        unsafe { (*main).rearm(id, s.entry, s.stack_top, pd); }
                        LAST_RESTART[index].store(now, Ordering::Relaxed);
                        let admitted = crate::scheduler::SCHEDULERS[0].activate_task(main);
                        if !admitted {
                            GPU_QUARANTINED.store(true, Ordering::Release);
                            crate::serial_println!("[service.hotswap.gpu] stopped=activation_denied epoch={} pool=quarantined", epoch);
                            return false;
                        }
                        DOWN.fetch_and(!(1 << s.pd), Ordering::AcqRel);
                        crate::serial_println!(
                            "[service.hotswap.gpu] pd={} epoch={} task={} restarts={} pages={} dropped_messages={} admitted={} pool=retained",
                            s.pd, epoch, id, count, s.count, dropped, admitted as u8,
                        );
                        crate::crash_log::service(s.pd, count, false);
                        return false;
                    }
                    Ok(epoch) => {
                        crate::serial_println!(
                            "[service.hotswap.gpu] stopped=epoch_mismatch staged={} observed={} pool=quarantined",
                            swap.gpu_epoch, epoch,
                        );
                    }
                    Err(reason) => {
                        crate::serial_println!(
                            "[service.hotswap.gpu] stopped={} epoch={} pool=quarantined",
                            reason, swap.gpu_epoch,
                        );
                    }
                }
            }
        }
        // Only the first poller performs containment and observations. A
        // failed staged admission also reaches here and must be contained.
        GPU_QUARANTINED.store(true, Ordering::Release);
        if GPU_CONTAINMENT_DONE.swap(true, Ordering::AcqRel) { return false; }
        // Clearing Bus Master is containment. Keep the DMA mappings and
        // backing owned until a GPU-specific retirement or reset proves safety.
        crate::pci_command::quiesce(pd);
        let epoch = (RESTARTS[index].load(Ordering::Acquire) as u64).saturating_add(1);
        let mut power_cut_ready = false;
        match crate::pci_command::observe_gpu_quiesce(pd) {
            Ok(r) => {
                crate::serial_println!(
                    "[service.restart.gpu_containment] pd={} epoch={} bdf={:02x}:{:02x}.{} command={:#06x} pending={} contained={} bar0={:#x} bar1={:#x} bar3={:#x} reset_verified=0",
                    s.pd, epoch, r.bus, r.device, r.function,
                    r.config_command, r.transaction_pending as u8, r.contained as u8,
                    r.bar0, r.bar1, r.bar3,
                );
                let sibling_quiet = match crate::pci_command::observe_gpu_sibling(pd) {
                    Ok((sb, sd, sf, sr)) => {
                        crate::serial_println!(
                            "[service.restart.gpu_sibling] pd={} epoch={} gpu_bdf={:02x}:{:02x}.{} bdf={:02x}:{:02x}.{} id={:#010x} command={:#06x} mem={} bm={} pm={:?} pcie_cap={:?} pending={:?} bar0={:#x} reset_verified=0",
                            s.pd, epoch, r.bus, r.device, r.function, sb, sd, sf,
                            sr.pci_id, sr.command, sr.mem_decode as u8, sr.bus_master as u8,
                            sr.pm, sr.pcie_cap, sr.transactions_pending, sr.bar0,
                        );
                        (sb, sd, sf) == (r.bus, r.device, 1)
                            && !sr.bus_master && sr.transactions_pending == Some(false)
                    }
                    Err(reason) => {
                        crate::serial_println!(
                            "[service.restart.gpu_sibling] pd={} epoch={} gpu_bdf={:02x}:{:02x}.{} unavailable={} reset_verified=0",
                            s.pd, epoch, r.bus, r.device, r.function, reason,
                        );
                        false
                    }
                };
                let bdf = sex_iommu::Bdf::new(r.bus, r.device, r.function);
                match crate::iommu::observe_gpu_dma_custody(bdf) {
                    Ok(dma) => { crate::serial_println!(
                        "[service.restart.gpu_dma_custody] pd={} epoch={} did={} requesters={} pool={:#x}+{:#x} intact={} loans={} stuck={} faults={} page_zero={} overflows={} pending={} pool_quarantined=1 reset_verified=0",
                        s.pd, epoch, dma.did, dma.requester_count, dma.pool_base, dma.pool_bytes,
                        dma.pool_intact as u8, dma.loans, dma.stuck_pages, dma.faults,
                        dma.page_zero_reads, dma.overflows, dma.pending_fault as u8,
                    );
                        power_cut_ready = r.contained && !r.transaction_pending && sibling_quiet
                            && dma.requester_count == 1 && dma.pool_intact && dma.loans == 0
                            && dma.stuck_pages == 0 && dma.faults == 0
                            && dma.page_zero_reads == 0 && dma.overflows == 0 && !dma.pending_fault;
                    }
                    Err(reason) => { crate::serial_println!(
                        "[service.restart.gpu_dma_custody] pd={} epoch={} unavailable={} pool_quarantined=1 reset_verified=0",
                        s.pd, epoch, reason,
                    ); }
                }
            }
            Err(reason) => {
                crate::serial_println!(
                    "[service.restart.gpu_containment] pd={} epoch={} unavailable={} reset_verified=0",
                    s.pd, epoch, reason,
                );
            }
        }
        if power_cut_ready {
            GPU_CRASH_EPOCH.store(epoch, Ordering::Release);
            GPU_CRASH_NONCE.fetch_add(1, Ordering::AcqRel);
        }
        GPU_POWER_CUT_READY.store(power_cut_ready, Ordering::Release);
        crate::serial_println!("[service.restart.gpu_power_cut] pd={} epoch={} ready={} pool_quarantined=1", s.pd, epoch, power_cut_ready as u8);
        return false;
    }
    if now.saturating_sub(LAST_RESTART[index].load(Ordering::Relaxed)) > CRASH_LOOP_TICKS { LOOP[index].store(0, Ordering::Relaxed); }
    if LOOP[index].load(Ordering::Relaxed) >= MAX_RESTARTS {
        GAVE_UP[index].store(true, Ordering::Relaxed);
        DOWN.fetch_or(1 << s.pd, Ordering::AcqRel);
        crate::scheduler::purge_handoff_for_pd(s.pd);
        let _ = crate::ipc_v2::syscall::teardown_pd(s.pd, sex_pdx::endpoint::E_CLOSED);
        crate::crash_log::service(s.pd, MAX_RESTARTS, true);
        return false;
    }
    // First the device: no more DMA, no loans, and a reset where it has one.
    if RESET_AT[index].load(Ordering::Relaxed) == 0 {
        close_run(s.pd, sex_pdx::endpoint::E_RESTARTED);
        crate::pci_command::quiesce(pd);
        crate::iommu::revoke(s.pd);
        let flr = resets_devices(s.pd) && crate::device_irq::reset_begin(s.pd);
        RESET_AT[index].store(now + if flr { 100 } else { 1 }, Ordering::Relaxed);
        return true;
    }
    if now < RESET_AT[index].load(Ordering::Relaxed) || !crate::program_workers::all_dead(s.pd) { return true; }
    // Calls are refused from the tick this service went down, and an admission still
    // under way holds the inbox lock: once this takes it, every accepted call is seen.
    // A caller of a service that answers every call is waiting for each one: it hears
    // that the run it called is gone, once, and may send the same call again. Each
    // needs room for that answer; this runs in the timer, so it waits for no lock, and
    // a caller that keeps its answers unread for a whole second is passed over.
    let late = now > RESET_AT[index].load(Ordering::Relaxed) + 1000;
    let (mut told, mut missed) = (0, 0);
    let tell = |caller: u32| {
        if !answers_every_call(s.pd) { return true; }
        let Some(c) = crate::ipc::DOMAIN_REGISTRY.get(caller) else { return true };
        match c.inbox.try_answer([1, s.pd as u64, sex_pdx::crash_log::PEER_RESTARTED, 0, 0, 0]) {
            Some(true) => { crate::scheduler::unpark_thread(c.main_task.load(Ordering::Acquire)); told += 1; true }
            _ if late => { missed += 1; true }
            _ => false,
        }
    };
    if pd.inbox.try_tell(tell).is_none() { return true; }
    if missed != 0 { crate::serial_println!("[service.restart.callers.missed] pd={} missed={}", s.pd, missed); }
    crate::device_irq::reset_end(s.pd);
    if PENDING_PD.load(Ordering::Acquire) == s.pd {
        let Some(mut swap) = PENDING.try_lock() else { return true };
        if swap.pd == s.pd { apply_swap(&mut s, pd, &swap); swap.pd = 0; PENDING_PD.store(0, Ordering::Release); }
    }
    for page in s.pages[..s.count].iter().filter(|p| p.pristine != 0) { crate::boot_memory::copy_frame(page.pristine, page.frame); }
    // Requests to the dead run, and answers it was owed, belong to that run.
    let (dropped, _) = pd.inbox.clear();
    FROZEN.fetch_and(!(1 << s.pd), Ordering::AcqRel);
    INBOX_AT[s.pd as usize].store(now, Ordering::Relaxed);
    HOLDING[s.pd as usize].store(false, Ordering::Relaxed);
    QUEUED_SINCE[s.pd as usize].store(0, Ordering::Relaxed);
    let count = RESTARTS[index].fetch_add(1, Ordering::Relaxed) + 1;
    let id = unsafe { (*main).id };
    unsafe { (*main).rearm(id, s.entry, s.stack_top, pd); }
    DOWN.fetch_and(!(1 << s.pd), Ordering::AcqRel);
    RESET_AT[index].store(0, Ordering::Relaxed);
    LOOP[index].fetch_add(1, Ordering::Relaxed);
    LAST_RESTART[index].store(now, Ordering::Relaxed);
    let admitted = crate::scheduler::SCHEDULERS[0].activate_task(main);
    crate::serial_println!("[service.restarted] pd={} task={} restarts={} pages={} dropped_messages={} admitted={}", s.pd, id, count, s.count, dropped, admitted as u8);
    if told != 0 { crate::serial_println!("[service.restart.callers] pd={} told={}", s.pd, told); }
    crate::crash_log::service(s.pd, count, false);
    // A new Shell starts from nothing: Display starts again too, so that it forgets
    // the old windows and announces itself ready to the new Shell.
    if s.pd == SHELL_PD { request_end(DISPLAY_PD); }
    false
}
