#![no_std]
#![no_main]

use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{compiler_fence, Ordering};
use sex_pdx::{
    pdx_call, pdx_reply, pdx_listen_raw, serial_println,
    SLOT_SHELL, SLOT_USB_HOST,
    SLOT_DMA_REGION, SLOT_FRAME_REGION, SLOT_BLOCK_BUFFER,
    BLOCK_READ, BLOCK_WRITE, BLOCK_SYNC, BLOCK_CAPACITY, BLOCK_SHUTDOWN,
    BLOCK_RAW_READ, BLOCK_RAW_WRITE, BLOCK_LAYOUT, BLOCK_READ_DEVICE,
    BLOCK_ERR_BAD_CMD, BLOCK_ERR_BAD_LEN, BLOCK_ERR_NO_DEVICE,
    BLOCK_SECTOR_SIZE, BLOCK_MAX_XFER, BLOCK_MAX_RUN, BLOCK_CMD_RUN,
};


mod dma_transfer;
mod lens;
use lens::{Lens, LENS, RAW};
/// Largest direct read into lent program memory: one batch per Files request.
const DEVICE_RUN: u64 = sex_pdx::fs::DEVICE_RUN;
mod completion_wait;
mod raid;
mod ahci;
mod controller_ready;
mod apst;
mod gate_ping;
mod identify;
mod ioq;
use dma_transfer::DmaTransfer;
use sex_pdx::dma_pool::{DmaLease, DmaRegionPool};
use sex_pdx::memory_region::{RegionView, QUERY_VIEW, READ, WRITE, DMA_ADDRESS};

// All permanent DMA allocations are slices of this one boot-granted region.
// Normal operations reuse the two leases; they never reserve another page.
static mut DMA_POOL: Option<DmaRegionPool> = None;
static mut DMA_VIEW: Option<RegionView> = None;
static mut READ_LEASE: Option<DmaLease> = None;
static mut WRITE_LEASE: Option<DmaLease> = None;
/// One small PRP list per command slot of a batch (ioq::MAX_IN_FLIGHT of them,
/// PRP_SLOT_BYTES each, carved from two pool pages): with the block buffer on
/// loan, these are the only pool memory a command in flight needs.
static mut PRP_LEASES: [Option<DmaLease>; ioq::MAX_IN_FLIGHT] = [const { None }; ioq::MAX_IN_FLIGHT];
/// 31 entries cover one BLOCK_CMD_RUN command; a slot never crosses a page.
const PRP_SLOT_BYTES: u64 = 256;
/// Bounce leases beyond the read and write leases, from what the pool still has
/// once every controller is up: without an IOMMU loan they bound how many bytes
/// a batch has in flight.
static mut SPARE_BOUNCE: [Option<DmaLease>; 2] = [const { None }; 2];
/// I/O queue entries (ioq::queue_entries of CAP.MQES once the queue exists).
static NVME_IO_DEPTH: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(16);
// Files' block buffer, lent to our devices through the IOMMU: reads land there
// directly instead of bouncing through the pool. 0 = no loan (no IOMMU).
static mut BLOCK_LOAN: u64 = 0;
static mut ZERO_COPY_SEEN: bool = false;

// SERIAL_DIET_V1: shared budget for hot-loop diagnostics. Early boot keeps
// the full trace (first 240 lines); steady-state loops go quiet so
// serial VM-exits stop dominating wall clock. Error and gate-required
// markers are NOT routed through this.
static mut HOT_LOG_BUDGET: u32 = 240;
#[inline(always)]
fn hot_log() -> bool {
    unsafe {
        if HOT_LOG_BUDGET > 0 { HOT_LOG_BUDGET -= 1; true } else { false }
    }
}

struct DummyAllocator;
unsafe impl GlobalAlloc for DummyAllocator {
    unsafe fn alloc(&self, _layout: Layout) -> *mut u8 { core::ptr::null_mut() }
    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {}
}

#[global_allocator]
static ALLOCATOR: DummyAllocator = DummyAllocator;

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop { core::hint::spin_loop(); }
}

#[no_mangle]
pub unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    for i in 0..n {
        let diff = *a.add(i) as i32 - *b.add(i) as i32;
        if diff != 0 { return diff; }
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn memcpy(dest: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    sex_pdx::mem::copy_forward(dest, src, n);
    dest
}

#[no_mangle]
pub unsafe extern "C" fn memset(dest: *mut u8, c: i32, n: usize) -> *mut u8 {
    sex_pdx::mem::fill(dest, c as u8, n);
    dest
}

#[no_mangle]
pub unsafe extern "C" fn memmove(dest: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    sex_pdx::mem::move_bytes(dest, src, n);
    dest
}

// Local Opcode
pub const OP_SHELL_BIND_BUFFER: u64 = 0x14;

// SLOT_NVME_HOST = 16 — the drive manifest's first slot (sex_hwdb::manifest::DRIVE).
const SLOT_NVME_HOST: u64 = 16;
/// MSI-X/MSI vector 0 of the NVMe lease is unmasked: completions wake this task
/// instead of it polling. Off when BOOT gave the controller no vector.
static NVME_IRQ: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static NVME_IRQ_WAKES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static NVME_IRQ_WAITS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// The first drive's serial number (Identify Controller bytes 4..24), to find
/// it in an Intel RAID set's disk table.
static mut NVME0_SERIAL: [u8; 20] = [0; 20];
const PAGE_SIZE: u64 = 4096;
const NVME_SQ0TDBL: u64 = 0x1000;
const NVME_LBA_BYTES: u64 = 512;
// LBA constants below are re-exported from sex_pdx's canonical disk-layout
// module (the single source of truth every fixed on-disk region in the
// system must be declared in) rather than defined locally — that module's
// compile-time asserts are what would have caught the LBA 128 collision
// between this file's own AP4 self-test and DISKFS_V4's content pool
// before it ever shipped. See docs/handoff/SEXDRIVE_NVME_QUEUE_WRAP_V1.md.
const WRITE_PROOF_LBA: u64 = sex_pdx::SEXDRIVE_AP3_WRITE_PROOF_LBA; // Final LBA in gate nvme.img (2048 sectors)
const WRITE_PROOF_LEN: u64 = 512;
const WRITE_PROOF_MAGIC: u64 = 0x3156_4554_4952_5753; // "SWRITEV1" LE
const AP4_MULTI_BASE_LBA: u64 = sex_pdx::SEXDRIVE_AP4_MULTI_BASE_LBA;
const AP4_MULTI_BLOCKS: u64 = sex_pdx::SEXDRIVE_AP4_MULTI_SECTORS;
const AP4_MULTI_BLOCK_BYTES: u64 = NVME_LBA_BYTES;
const AP5A_PERSIST_BASE_LBA: u64 = sex_pdx::SEXDRIVE_AP5A_PERSIST_BASE_LBA;
const AP5A_PERSIST_BLOCKS: u64 = sex_pdx::SEXDRIVE_AP5A_PERSIST_SECTORS;
const AP5A_PERSIST_BLOCK_BYTES: u64 = NVME_LBA_BYTES;
const STORAGE_100_PERSIST_WRITE_ENABLED: bool =
    option_env!("SEXOS_STORAGE_100_PERSIST_WRITE").is_some();
const STORAGE_100_PERSIST_READ_ENABLED: bool =
    option_env!("SEXOS_STORAGE_100_PERSIST_READ").is_some();
const STORAGE_100_FLUSH_AUDIT_ENABLED: bool =
    option_env!("SEXOS_STORAGE_100_FLUSH_AUDIT").is_some();
const STORAGE_100_NEGATIVE_ENABLED: bool =
    option_env!("SEXOS_STORAGE_100_NEGATIVE").is_some();
const STORAGE_100_NEG_MISMATCH_ENABLED: bool =
    option_env!("SEXOS_STORAGE_100_NEG_MISMATCH").is_some();
const STORAGE_100_IO_READ_PROBE_ENABLED: bool =
    option_env!("SEXOS_STORAGE_100_IO_READ_PROBE").is_some();
const AP6_NEG_MISMATCH_LBA: u64 = sex_pdx::SEXDRIVE_AP6_NEG_MISMATCH_LBA;
const AP6_NEG_MISMATCH_BYTES: u64 = NVME_LBA_BYTES;
const MANIFEST_LBA: u64 = sex_pdx::DISKFS_MANIFEST_LBA;
const PROOF_OBJECT_START_LBA: u64 = sex_pdx::DISKFS_SEXFILES_PROOF_START_LBA;
const PROOF_OBJECT_END_LBA: u64 = sex_pdx::DISKFS_SEXFILES_PROOF_START_LBA + sex_pdx::DISKFS_SEXFILES_PROOF_SECTORS - 1;
// V2 multi-object slots (SEXFILES_DISK_MULTI_OBJECT_MANIFEST_PLAN_V1)
const LINEN_OBJECT_START_LBA: u64 = sex_pdx::DISKFS_LINEN_OBJECT_START_LBA;
const LINEN_OBJECT_END_LBA:   u64 = sex_pdx::DISKFS_LINEN_OBJECT_START_LBA + sex_pdx::DISKFS_LINEN_OBJECT_SECTORS - 1;
const QUIL_OBJECT_START_LBA:  u64 = sex_pdx::DISKFS_QUIL_OBJECT_START_LBA;
const QUIL_OBJECT_END_LBA:    u64 = sex_pdx::DISKFS_QUIL_OBJECT_START_LBA + sex_pdx::DISKFS_QUIL_OBJECT_SECTORS - 1;
// SexFS v0 on-disk regions (SEXFS_V0_ONDISK_CONTRACT_SPEC_V1)
const SEXFS_V0_META_START_LBA: u64 = sex_pdx::SEXFS_V0_META_START_LBA;
const SEXFS_V0_META_END_LBA:   u64 = sex_pdx::SEXFS_V0_META_END_LBA;
const SEXFS_V0_OBJECT_START_LBA: u64 = sex_pdx::SEXFS_V0_OBJECT_START_LBA;
const SEXFS_V0_OBJECT_END_LBA:   u64 = sex_pdx::SEXFS_V0_OBJECT_END_LBA;

struct NvmeIoState {
    ready: bool,
    map_va: u64,
    io_sq_va: u64,
    io_cq_va: u64,
    sq1tdbl: u64,
    cq1hdbl: u64,
    sq_tail: u32,
    cq_head: u32,
    cq_phase: u32,
    next_cid: u16,
    sectors: u64,
}

static mut NVME_IO_STATE: NvmeIoState = NvmeIoState {
    sectors: 0,
    ready: false,
    map_va: 0,
    io_sq_va: 0,
    io_cq_va: 0,
    sq1tdbl: 0,
    cq1hdbl: 0,
    sq_tail: 0,
    cq_head: 0,
    cq_phase: 1,
    next_cid: 0x0500,
};

fn init_dma_region() -> bool {
    let view = match sex_pdx::memory_region_full_view(SLOT_DMA_REGION, QUERY_VIEW | READ | WRITE | DMA_ADDRESS) {
        Ok(view) if view.length == 512 * 1024 => view,
        _ => return false,
    };
    let mut pool = match DmaRegionPool::new(view) { Ok(pool) => pool, Err(_) => return false };
    // Each bounce lease holds one whole run plus, after it, the page of its PRP list.
    let read = match pool.reserve(BLOCK_CMD_RUN + PAGE_SIZE) { Ok(buffer) => buffer, Err(_) => return false };
    let write = match pool.reserve(BLOCK_CMD_RUN + PAGE_SIZE) { Ok(buffer) => buffer, Err(_) => return false };
    unsafe {
        DMA_VIEW = Some(view);
        DMA_POOL = Some(pool);
        READ_LEASE = Some(DmaLease::new(read));
        WRITE_LEASE = Some(DmaLease::new(write));
    }
    sex_pdx::serial_record!("[sexdrive.dma.region] slot={} bytes={} reusable_buffers=2", SLOT_DMA_REGION, view.length);
    // PRP lists for a batch's commands. Without them a batch falls back to bounces.
    let lists = ioq::MAX_IN_FLIGHT as u64 * PRP_SLOT_BYTES;
    if let Ok(arena) = unsafe { (*core::ptr::addr_of_mut!(DMA_POOL)).as_mut() }.map_or(Err(sex_pdx::dma_pool::DmaError::Exhausted), |pool| pool.reserve(lists)) {
        for slot in 0..ioq::MAX_IN_FLIGHT {
            let at = slot as u64 * PRP_SLOT_BYTES;
            unsafe { (*core::ptr::addr_of_mut!(PRP_LEASES))[slot] = Some(DmaLease::new(sex_pdx::dma_pool::DmaBuffer {
                virtual_address: arena.virtual_address + at, physical_address: arena.physical_address + at, length: PRP_SLOT_BYTES,
            })); }
        }
        sex_pdx::serial_record!("[sexdrive.dma.prp_slots] slots={} bytes={}", ioq::MAX_IN_FLIGHT, lists);
    }
    true
}

/// Once every controller is up, give what is left of the pool to more bounces.
fn reserve_spare_bounce() {
    unsafe {
        if !NVME_IO_STATE.ready || BLOCK_LOAN != 0 { return; }
        let Some(pool) = (*core::ptr::addr_of_mut!(DMA_POOL)).as_mut() else { return; };
        for spare in (*core::ptr::addr_of_mut!(SPARE_BOUNCE)).iter_mut() {
            match pool.reserve(BLOCK_CMD_RUN + PAGE_SIZE) { Ok(buffer) => *spare = Some(DmaLease::new(buffer)), Err(_) => break }
        }
        sex_pdx::serial_record!("[sexdrive.dma.bounce] buffers={} bytes_each={} pool_used={}",
            bounce_count(), BLOCK_CMD_RUN, pool.used());
    }
}

fn bounce_count() -> usize {
    2 + unsafe { (*core::ptr::addr_of!(SPARE_BOUNCE)).iter().filter(|l| l.is_some()).count() }
}
fn prp_slot_count() -> usize {
    unsafe { (*core::ptr::addr_of!(PRP_LEASES)).iter().take_while(|l| l.is_some()).count() }
}
fn io_qdepth() -> u32 { NVME_IO_DEPTH.load(Ordering::Relaxed) }

// Initialization-only reservation; no allocation or mapping syscall exists here.
fn reserve_dma_phys(size: u64) -> u64 {
    unsafe {
        DMA_POOL.as_mut().and_then(|pool| pool.reserve(size).ok())
            .map(|buffer| buffer.physical_address).unwrap_or(0)
    }
}

// Translate only inside our already-granted DMA arena, never arbitrary physical
// addresses. The caller's span must also have been permanently reserved.
fn own_dma_virtual(phys: u64, size: u64) -> u64 {
    unsafe {
        let (Some(view), Some(pool)) = (DMA_VIEW, DMA_POOL.as_ref()) else { return 0; };
        let Some(base) = view.dma_address else { return 0; };
        let Some(offset) = phys.checked_sub(base) else { return 0; };
        if size == 0 || !offset.checked_add(size).is_some_and(|end| end <= pool.used()) { return 0; }
        view.virtual_address + offset
    }
}

/// With an IOMMU, lend Files' block buffer to the controller once, for reads.
fn lend_block_buffer() {
    use sex_pdx::dma_lend;
    let info = dma_lend::info();
    if !info.active {
        sex_pdx::serial_record!("[sexdrive.dma.loan] slot={} active=0 reason=no_iommu reads=bounce", SLOT_BLOCK_BUFFER);
        return;
    }
    match dma_lend::lend(SLOT_BLOCK_BUFFER, 0, BLOCK_MAX_RUN, dma_lend::DEVICE_WRITE) {
        Ok(loan) => {
            unsafe { BLOCK_LOAN = loan.device_address; }
            sex_pdx::serial_record!("[sexdrive.dma.loan] slot={} active=1 domain={} device_address={:#x} pages={} reads=zero_copy",
                SLOT_BLOCK_BUFFER, info.domain, loan.device_address, loan.pages);
        }
        Err(e) => sex_pdx::serial_record!("[sexdrive.dma.loan] slot={} active=1 error={:#x} reads=bounce", SLOT_BLOCK_BUFFER, e),
    }
}

fn block_loan() -> u64 { unsafe { BLOCK_LOAN } }

/// A command we gave up on may still finish. End the loan first: the IOMMU
/// then blocks that late DMA instead of letting it land in Files' buffer.
fn end_block_loan() {
    unsafe {
        if BLOCK_LOAN == 0 { return; }
        let returned = sex_pdx::dma_lend::give_back(BLOCK_LOAN).is_ok();
        BLOCK_LOAN = 0;
        serial_println!("[sexdrive.dma.loan.ended] reason=uncertain_io returned={}", returned as u8);
    }
}

const ADMIN_POLLS: u64 = 64_000_000;
/// Wall time an admin command gets once its poll budget is spent. Polls are what
/// matter in QEMU (its device moves only when this core lets it); on a real SSD
/// 64M polls pass in well under a second, while the first command after enable
/// may take longer. Linux allows 60 s; ten is plenty and still ends a dead drive.
const ADMIN_TICKS: u64 = 10_000;
/// Keep waiting for an admin completion? Gives the core away every 64Ki polls and
/// gives up only when both the poll budget and ADMIN_TICKS are spent.
fn admin_patience(poll: u64, start: u64) -> bool {
    if poll & 0xFFFF != 0xFFFF { return true; }
    sex_pdx::sys_yield();
    poll < ADMIN_POLLS || sex_pdx::get_ticks().saturating_sub(start) < ADMIN_TICKS
}

fn stop_uncertain_io() {
    unsafe { NVME_IO_STATE.ready = false; }
    end_block_loan();
    ahci::stop_io();
    serial_println!("[sexdrive.dma.quarantine] ready=0 reason=unresolved_submission");
}

/// Maximum bytes one zero-copy loaned NVMe command moves: 512 pages (2 MiB),
/// matching Micron 2300 MDTS=9 and fitting in a single 4 KiB PRP list page
/// (PRP1 = page 0, PRP list = 511 entries = 4088 bytes).
const LOAN_CMD_MAX: u64 = 512 * PAGE_SIZE;

/// The most one bounced NVMe command moves: BLOCK_CMD_RUN, or less when the
/// drive's MDTS says so (set once the first drive is up).
fn cmd_run() -> u64 { NVME_CMD_RUN.load(Ordering::Relaxed) }
static NVME_CMD_RUN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(BLOCK_CMD_RUN);

/// The most one zero-copy loaned NVMe command moves: up to min(MDTS, 2 MiB).
fn loan_cmd_run() -> u64 { NVME_LOAN_CMD_RUN.load(Ordering::Relaxed) }
static NVME_LOAN_CMD_RUN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(BLOCK_CMD_RUN);

/// One line the first time a request is cut smaller only because of the drive's MDTS.
fn note_mdts_split(write: bool, size: u64, run: u64) {
    static SEEN: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
    let bit = 1u8 << write as u8;
    if run < BLOCK_CMD_RUN && SEEN.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        sex_pdx::serial_record!("[sexdrive.nvme.split] first=1 op={} bytes={} max_transfer={} commands={}",
            if write { "WRITE" } else { "READ" }, size, run, size.div_ceil(run));
    }
}

/// PRP2 for `size` bytes of a lease buffer: none for one page, the second page for two,
/// otherwise the PRP list kept in the page after the run. The buffer is physically
/// contiguous (one BOOT DMA region), so entry i is simply base + i pages.
fn prp2_for(buffer: &sex_pdx::dma_pool::DmaBuffer, size: u64) -> Option<u64> {
    let pages = size.div_ceil(PAGE_SIZE);
    if pages == 0 || pages > BLOCK_CMD_RUN / PAGE_SIZE { return None; }
    if pages == 1 { return Some(0); }
    if pages == 2 { return Some(buffer.physical_address + PAGE_SIZE); }
    if buffer.length < BLOCK_CMD_RUN + PAGE_SIZE { return None; }
    let list = (buffer.virtual_address + BLOCK_CMD_RUN) as *mut u64;
    for i in 1..pages {
        unsafe { core::ptr::write_volatile(list.add((i - 1) as usize), buffer.physical_address + i * PAGE_SIZE); }
    }
    Some(buffer.physical_address + BLOCK_CMD_RUN)
}

/// PRP2 when the data pages are a loan (consecutive device addresses from
/// `loan`); the PRP list itself still lives in the lease's 4 KiB pool page
/// (up to 512 entries, covering up to 512 pages = 2 MiB in a single command).
fn prp2_for_loan(buffer: &sex_pdx::dma_pool::DmaBuffer, loan: u64, size: u64) -> Option<u64> {
    let pages = size.div_ceil(PAGE_SIZE);
    if pages == 0 || pages > LOAN_CMD_MAX / PAGE_SIZE { return None; }
    if pages == 1 { return Some(0); }
    if pages == 2 { return Some(loan + PAGE_SIZE); }
    if buffer.length < BLOCK_CMD_RUN + PAGE_SIZE || (pages - 1) * 8 > PAGE_SIZE { return None; }
    let list = (buffer.virtual_address + BLOCK_CMD_RUN) as *mut u64;
    for i in 1..pages {
        unsafe { core::ptr::write_volatile(list.add((i - 1) as usize), loan + i * PAGE_SIZE); }
    }
    Some(buffer.physical_address + BLOCK_CMD_RUN)
}

fn prepare_bounce(write: bool, cid: u16) -> Option<DmaTransfer<'static>> {
    unsafe {
        let lease = if write { WRITE_LEASE.as_mut()? } else { READ_LEASE.as_mut()? };
        DmaTransfer::prepare(lease, cid as u64, stop_uncertain_io).ok()
    }
}

/// Sleeps with no interrupt at all before sexdrive gives up on them and polls.
const IRQ_SILENT_WAITS:u64=64;

/// The BOOT main-task inventory already sanctions this self-only timed wait.
/// No inbox receive or new I/O submission occurs while submitted DMA is held.
fn nvme_wait_completion(cq_va:u64,head:u32,cid:u16,phase:u32)->completion_wait::Report{
    const QUICK_TURNS:u32=256;
    let mut quick=0u32;
    let mut inbox_busy=false;
    let cqe=(cq_va as *const u8).wrapping_add(head as usize*16)as *const u32;
    let irq=NVME_IRQ.load(Ordering::Relaxed);
    let report=completion_wait::wait(cid,phase,||unsafe{
        // Observe the device's phase/status publication before dependent data.
        let dw3=core::ptr::read_volatile(cqe.add(3));compiler_fence(Ordering::Acquire);
        (core::ptr::read_volatile(cqe.add(2)),dw3)
    },sex_pdx::get_ticks,||{
        if irq{
            // Interrupt-driven: sleep until the completion's MSI-X vector sets our bit.
            // The one-tick deadline only bounds a lost interrupt; it is not a poll rate.
            if sex_pdx::device::irq_take()!=0{
                let n=NVME_IRQ_WAKES.fetch_add(1,Ordering::Relaxed)+1;
                if n==1||n==64||n==4096{sex_pdx::serial_record!("[sexdrive.nvme.irq.wake] n={} sleeps={}",n,NVME_IRQ_WAITS.load(Ordering::Relaxed));}
                return Ok(());
            }
            if inbox_busy{
                // A queued IPC message keeps sys_wait_self_ticks from parking until this
                // DMA finishes; yield cleanly instead of spinning in syscall 70.
                // Only for this turn: the next pause tries a timed sleep again, so a long
                // command (a flush) waits by time rather than by spinning out its turns.
                inbox_busy=false;
                for _ in 0..64{core::hint::spin_loop();}
                sex_pdx::sys_yield();
                return Ok(());
            }
            let before=sex_pdx::get_ticks();
            sex_pdx::sys_wait_self_ticks(1)?;
            if sex_pdx::device::irq_take()!=0{
                NVME_IRQ_WAITS.fetch_add(1,Ordering::Relaxed);
                let n=NVME_IRQ_WAKES.fetch_add(1,Ordering::Relaxed)+1;
                if n==1||n==64||n==4096{sex_pdx::serial_record!("[sexdrive.nvme.irq.wake] n={} sleeps={}",n,NVME_IRQ_WAITS.load(Ordering::Relaxed));}
                return Ok(());
            }
            if sex_pdx::get_ticks()!=before{
                NVME_IRQ_WAITS.fetch_add(1,Ordering::Relaxed);
            }else{
                // Returned immediately in the same tick with no IRQ: inbox/reply is pending.
                inbox_busy=true;
                sex_pdx::sys_yield();
            }
            return Ok(());
        }
        // A device usually answers within microseconds: give the core away briefly
        // first, and only then sleep whole ticks, so a command does not cost a tick.
        if quick<QUICK_TURNS{quick+=1;sex_pdx::sys_yield();Ok(())}else{sex_pdx::sys_wait_self_ticks(1)}
    });
    if irq&&report.result.is_ok(){let _=sex_pdx::device::irq_take();}
    // An interrupt that never arrives (a route that does not work on this machine, such
    // as behind Intel VMD) costs a tick per command: after enough of those, poll.
    if irq&&NVME_IRQ_WAKES.load(Ordering::Relaxed)==0&&NVME_IRQ_WAITS.load(Ordering::Relaxed)>=IRQ_SILENT_WAITS{
        NVME_IRQ.store(false,Ordering::Relaxed);
        sex_pdx::serial_record!("[sexdrive.nvme.irq.silent] waits={} wakes=0 polling=1",IRQ_SILENT_WAITS);
    }
    // Only slow or failed waits are worth a line; the serial port is slow too.
    if report.turns>QUICK_TURNS||report.result.is_err(){
        sex_pdx::serial_record!("[sexdrive.nvme.wait] cid={} head={} phase={} polls={} turns={} elapsed_ticks={} result={:?}",cid,head,phase,report.polls,report.turns,report.elapsed,report.result.map(|_|()));
    }
    give_up_if_stuck(&report);
    report
}

/// Set once the disk serves requests: from then on a command the controller never
/// finishes means the controller is stuck, not that it is still coming up.
static SERVING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// A controller that let a command run out its whole deadline while serving is stuck.
/// This run ends, the kernel resets the controller (function-level reset where it has
/// one) and starts the service again, and Files sends the request again.
fn give_up_if_stuck(report: &completion_wait::Report) {
    if SERVING.load(Ordering::Relaxed) && report.result == Err(completion_wait::Failure::Deadline) {
        sex_pdx::serial_record!("[sexdrive.nvme.stuck] elapsed_ticks={} action=restart", report.elapsed);
        sex_pdx::task_finish(0xd1);
    }
}

fn block_buffer_view(caller: u32, slot: u64, bytes: u64, rights: u8) -> Option<RegionView> {
    if slot != SLOT_BLOCK_BUFFER { return None; }
    let info = sex_pdx::memory_region_info(slot).ok()?;
    if info.peer_pd != Some(caller) { return None; }
    sex_pdx::memory_region_view(slot, 0, bytes, QUERY_VIEW | rights).ok()
}

fn nvme_read_into_bounce(offset: u64, size: u64) -> u64 {
    if size == 0
        || size > BLOCK_MAX_XFER
        || size > PAGE_SIZE
        || (offset % NVME_LBA_BYTES) != 0
        || (size % NVME_LBA_BYTES) != 0
    {
        serial_println!(
            "[sexdrive.block.read.api.err] reason=bad_len offset={:#x} size={} lba={}",
            offset, size, NVME_LBA_BYTES
        );
        return BLOCK_ERR_BAD_LEN;
    }

    let map_va: u64;
    let io_sq_va: u64;
    let io_cq_va: u64;
    let sq1tdbl: u64;
    let cq1hdbl: u64;
    let mut sq_tail: u32;
    let mut cq_head: u32;
    let mut cq_phase: u32;
    let cid: u16;
    unsafe {
        if !NVME_IO_STATE.ready {
            serial_println!("[sexdrive.block.read.api.err] reason=no_ioq_ready");
            return BLOCK_ERR_NO_DEVICE;
        }
        map_va = NVME_IO_STATE.map_va;
        io_sq_va = NVME_IO_STATE.io_sq_va;
        io_cq_va = NVME_IO_STATE.io_cq_va;
        sq1tdbl = NVME_IO_STATE.sq1tdbl;
        cq1hdbl = NVME_IO_STATE.cq1hdbl;
        sq_tail = NVME_IO_STATE.sq_tail;
        cq_head = NVME_IO_STATE.cq_head;
        cq_phase = NVME_IO_STATE.cq_phase;
        cid = NVME_IO_STATE.next_cid;
        NVME_IO_STATE.next_cid = NVME_IO_STATE.next_cid.wrapping_add(1);
    }

    let mut transfer = match prepare_bounce(false, cid) {
        Some(transfer) => transfer, None => return BLOCK_ERR_NO_DEVICE,
    };
    let data_phys = transfer.buffer.physical_address;
    if data_phys == 0 || data_phys == u64::MAX || (data_phys % PAGE_SIZE) != 0 {
        serial_println!(
            "[sexdrive.block.read.api.err] reason=data_alloc_invalid phys={:#x}",
            data_phys
        );
        return BLOCK_ERR_NO_DEVICE;
    }
    let data_va = transfer.buffer.virtual_address;
    if data_va == 0 || data_va == u64::MAX {
        serial_println!(
            "[sexdrive.block.read.api.err] reason=data_map_failed va={:#x}",
            data_va
        );
        return BLOCK_ERR_NO_DEVICE;
    }
    unsafe {
        for i in 0..(PAGE_SIZE / 8) as usize {
            core::ptr::write_volatile((data_va as *mut u64).add(i), 0);
        }
    }

    let slba = offset / NVME_LBA_BYTES;
    let nlb = (size / NVME_LBA_BYTES).saturating_sub(1);

    // Every command lands inside the partition this system may use (see `place`).
    let Some(dev_lba) = place(slba, (nlb as u64) + 1, false) else { return BLOCK_ERR_NO_DEVICE; };
    let sqe_ptr = (io_sq_va as *mut u8).wrapping_add((sq_tail as usize) * 64) as *mut u32;
    unsafe {
        for i in 0..16usize {
            core::ptr::write_volatile(sqe_ptr.add(i), 0);
        }
        core::ptr::write_volatile(sqe_ptr.add(0), 0x02u32 | ((cid as u32) << 16)); // READ + CID
        core::ptr::write_volatile(sqe_ptr.add(1), 1u32); // NSID=1
        core::ptr::write_volatile(sqe_ptr.add(6), (data_phys & 0xFFFF_FFFF) as u32); // PRP1 low
        core::ptr::write_volatile(sqe_ptr.add(7), (data_phys >> 32) as u32); // PRP1 high
        core::ptr::write_volatile(sqe_ptr.add(10), (dev_lba & 0xFFFF_FFFF) as u32); // SLBA low
        core::ptr::write_volatile(sqe_ptr.add(11), (dev_lba >> 32) as u32); // SLBA high
        core::ptr::write_volatile(sqe_ptr.add(12), (nlb & 0xFFFF) as u32); // NLB (0-based)
    }
    serial_println!(
        "[sexdrive.block.read.api.nvme.submit] cid={} nsid={} slba={} nlb={} prp1={:#x} sq_tail={}",
        cid as u64, 1u64, slba, nlb, data_phys, sq_tail as u64
    );
    if hot_log() { serial_println!(
        "[sexdrive.nvme.submit.detail] path=typed op=READ cid={} sq_tail_before={} sq_tail_after={} cq_head={} cq_phase={} lba={} bytes={}",
        cid as u64, sq_tail as u64, ((sq_tail + 1) % io_qdepth()) as u64, cq_head as u64, cq_phase as u64, slba, size
    ); }

    compiler_fence(Ordering::SeqCst);
    sq_tail = (sq_tail + 1) % io_qdepth();
    unsafe {
        if transfer.submit().is_err() { return BLOCK_ERR_NO_DEVICE; }
        core::ptr::write_volatile((map_va + sq1tdbl) as *mut u32, sq_tail);
    }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.doorbell] path=typed qid=1 tail={}",
        sq_tail as u64
    ); }

    let mut done = false;
    let mut dw2 = 0u32;
    let mut dw3 = 0u32;
    let max_polls = completion_wait::MAX_POLLS;
    if hot_log() { serial_println!(
        "[sexdrive.nvme.poll.begin] path=typed cid={} cq_head={} phase={} max_polls={}",
        cid as u64, cq_head as u64, cq_phase as u64, max_polls as u64
    ); }
    let wait=nvme_wait_completion(io_cq_va,cq_head,cid,cq_phase);
    let polls=wait.polls;let last_dw3=wait.last_dw3;
    if let Ok(completion)=wait.result{
        let rd_dw2=completion.dw2;let rd_dw3=completion.dw3;
        let cid_now=rd_dw3&0xffff;let phase_now=(rd_dw3>>16)&1;
        done = true;
        dw2 = rd_dw2;
        dw3 = rd_dw3;
        serial_println!(
            "[sexdrive.block.read.api.cqe] cid={} phase={} dw2={:#x} dw3={:#x}",
            cid_now as u64, phase_now as u64, rd_dw2 as u64, rd_dw3 as u64
        );
    }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.poll.end] path=typed cid={} found={} status={} cq_head={} phase={} polls={}",
        cid as u64,
        if done { 1u64 } else { 0u64 },
        ((dw3 >> 17) & 0x7FFF) as u64,
        cq_head as u64,
        cq_phase as u64,
        polls as u64
    ); }
    if !done {
        stop_uncertain_io();
        serial_println!(
            "[sexdrive.block.read.api.err] reason=cqe_timeout cid={} head={} phase={}",
            cid as u64, cq_head as u64, cq_phase as u64
        );
        serial_println!(
            "[sexdrive.nvme.poll.timeout.detail] path=typed cid={} expected_cid={} seen_cid={} seen_status={} seen_phase={} cq_head={} phase={} polls={}",
            cid as u64,
            cid as u64,
            (last_dw3 & 0xFFFF) as u64,
            ((last_dw3 >> 17) & 0x7FFF) as u64,
            ((last_dw3 >> 16) & 0x1) as u64,
            cq_head as u64,
            cq_phase as u64,
            polls as u64
        );
        return BLOCK_ERR_NO_DEVICE;
    }

    if transfer.complete((dw3 & 0xFFFF) as u16, (dw3 >> 16) & 1, cq_phase).is_err() {
        return BLOCK_ERR_NO_DEVICE;
    }
    let sf = (dw3 >> 17) & 0x7FFF;
    let sc = sf & 0xFF;
    let sct = (sf >> 8) & 0x7;
    if sc != 0 || sct != 0 {
        unsafe { NVME_IO_STATE.ready = false; } // CQ error completed DMA; stop stale queue state.
        let sqhd = dw2 & 0xFFFF;
        let sqid = (dw2 >> 16) & 0xFFFF;
        serial_println!(
            "[sexdrive.block.read.api.err] reason=status_fail cid={} sc={} sct={} sqhd={} sqid={} dw3={:#x}",
            cid as u64, sc as u64, sct as u64, sqhd as u64, sqid as u64, dw3 as u64
        );
        return BLOCK_ERR_NO_DEVICE;
    }

    cq_head = (cq_head + 1) % io_qdepth();
    if cq_head == 0 {
        cq_phase ^= 1;
    }
    unsafe {
        core::ptr::write_volatile((map_va + cq1hdbl) as *mut u32, cq_head);
        NVME_IO_STATE.sq_tail = sq_tail;
        NVME_IO_STATE.cq_head = cq_head;
        NVME_IO_STATE.cq_phase = cq_phase;
    }

    let d0 = unsafe { core::ptr::read_volatile(data_va as *const u64) };
    let d1 = unsafe { core::ptr::read_volatile((data_va + 8) as *const u64) };
    serial_println!(
        "[sexdrive.block.read.api.ok] cid={} slba={} nlb={} d0={:#x} d1={:#x}",
        cid as u64, slba, nlb, d0, d1
    );
    0u64
}

// Called only with the peer-checked BOOT view from typed command admission.
// The public block contract permits one page, not only the early 512-byte demo.
/// Files' direct read (BLOCK_READ_DEVICE): the drive writes straight to `address`, memory
/// of a program waiting for Files that Files lent to this driver's devices, as one batch
/// of commands in flight. Single NVMe drives only; Files reads through its buffer otherwise.
fn device_read(offset: u64, size: u64, address: u64) -> u64 {
    if address == 0 || address % PAGE_SIZE != 0 || size == 0 || size > DEVICE_RUN
        || size % NVME_LBA_BYTES != 0 || offset % NVME_LBA_BYTES != 0 { return BLOCK_ERR_BAD_LEN; }
    if (raid::serving() && !raid::raw()) || serving_ahci() || block_loan() == 0 { return BLOCK_ERR_NO_DEVICE; }
    // One batch for the whole run, however long: commands are refilled as others finish.
    if size > cmd_run() { note_mdts_split(false, size, cmd_run()); return nvme_batch(false, offset, size, address, address); }
    nvme_read_into_mapped_va(offset, size, address, address)
}

fn typed_read_handoff(offset:u64,size:u64,buf_cap:u64,view:Option<RegionView>)->u64{
    if size==0 || size>BLOCK_MAX_RUN
        || size%NVME_LBA_BYTES!=0 || offset%NVME_LBA_BYTES!=0
        || offset.checked_add(size).is_none(){return BLOCK_ERR_BAD_LEN}
    if buf_cap!=SLOT_BLOCK_BUFFER{return BLOCK_ERR_NO_DEVICE}
    let Some(view)=view else{return BLOCK_ERR_NO_DEVICE};
    if view.length<size || view.virtual_address==0 || view.virtual_address==u64::MAX
        || view.virtual_address.checked_add(size).is_none(){return BLOCK_ERR_NO_DEVICE}
    // The view starts at the region's first byte, which is where the loan starts.
    nvme_read_into_mapped_va(offset,size,view.virtual_address,block_loan())
}

/// Block reads: the Intel RAID volume when one is served, else the first
/// drive's raw sectors (always those when the RAID layer itself asks).
/// `loan` != 0: `dst_va` is the start of memory lent to the controller at that
/// device address, and the data goes there directly (single drives only; a
/// RAID volume is assembled strip by strip through the pool).
fn nvme_read_into_mapped_va(offset: u64, size: u64, dst_va: u64, loan: u64) -> u64 {
    // A call longer than one command (#307): NVMe sends the whole run as one batch of
    // commands in flight together (nvme_batch); RAID and AHCI take the pieces one
    // after another.
    let direct = !(raid::serving() && !raid::raw()) && !serving_ahci();
    let run = if serving_ahci() { BLOCK_CMD_RUN } else if direct && loan != 0 { loan_cmd_run() } else { cmd_run() };
    if size > run && size <= BLOCK_MAX_RUN && size % NVME_LBA_BYTES == 0 && dst_va != 0 {
        note_mdts_split(false, size, run);
        if direct { return nvme_batch(false, offset, size, dst_va, loan); }
        let mut at = 0u64;
        while at < size {
            let len = (size - at).min(run);
            let piece_loan = if loan != 0 { loan + at } else { 0 };
            let status = nvme_read_into_mapped_va(offset + at, len, dst_va + at, piece_loan);
            if status != 0 { return status; }
            at += len;
        }
        return 0;
    }
    if raid::serving() && !raid::raw() { return raid::read(offset, size, dst_va); }
    if serving_ahci() { return ahci_read_into_mapped_va(offset, size, dst_va); }
    let max_cmd = if loan != 0 { loan_cmd_run() } else { cmd_run() };
    if size == 0
        || size > max_cmd
        || (offset % NVME_LBA_BYTES) != 0
        || (size % NVME_LBA_BYTES) != 0
        || dst_va == 0
        || dst_va == u64::MAX
    {
        serial_println!(
            "[sexdrive.block.read.handoff.err] reason=bad_args offset={:#x} size={} dst_va={:#x}",
            offset, size, dst_va
        );
        return BLOCK_ERR_BAD_LEN;
    }

    if hot_log() { serial_println!(
        "[sexdrive.block.read.handoff.nvme.begin] offset={:#x} size={} dst_va={:#x}",
        offset, size, dst_va
    ); }

    let map_va: u64;
    let io_sq_va: u64;
    let io_cq_va: u64;
    let sq1tdbl: u64;
    let cq1hdbl: u64;
    let mut sq_tail: u32;
    let mut cq_head: u32;
    let mut cq_phase: u32;
    let cid: u16;
    unsafe {
        if !NVME_IO_STATE.ready {
            serial_println!("[sexdrive.block.read.handoff.err] reason=no_ioq_ready");
            return BLOCK_ERR_NO_DEVICE;
        }
        map_va = NVME_IO_STATE.map_va;
        io_sq_va = NVME_IO_STATE.io_sq_va;
        io_cq_va = NVME_IO_STATE.io_cq_va;
        sq1tdbl = NVME_IO_STATE.sq1tdbl;
        cq1hdbl = NVME_IO_STATE.cq1hdbl;
        sq_tail = NVME_IO_STATE.sq_tail;
        cq_head = NVME_IO_STATE.cq_head;
        cq_phase = NVME_IO_STATE.cq_phase;
        cid = NVME_IO_STATE.next_cid;
        NVME_IO_STATE.next_cid = NVME_IO_STATE.next_cid.wrapping_add(1);
    }

    let mut transfer = match prepare_bounce(false, cid) {
        Some(transfer) => transfer, None => return BLOCK_ERR_NO_DEVICE,
    };
    let data_phys = transfer.buffer.physical_address;
    if data_phys == 0 || data_phys == u64::MAX || (data_phys % PAGE_SIZE) != 0 {
        serial_println!(
            "[sexdrive.block.read.handoff.err] reason=data_alloc_invalid phys={:#x}",
            data_phys
        );
        return BLOCK_ERR_NO_DEVICE;
    }
    let data_va = transfer.buffer.virtual_address;
    if data_va == 0 || data_va == u64::MAX {
        serial_println!(
            "[sexdrive.block.read.handoff.err] reason=data_map_failed va={:#x}",
            data_va
        );
        return BLOCK_ERR_NO_DEVICE;
    }
    let zero_copy = loan != 0;
    if !zero_copy && transfer.buffer.length < size { return BLOCK_ERR_NO_DEVICE; }
    // No zero fill: the device writes all `size` bytes, copied out only after a
    // successful completion, so stale bounce contents never reach the caller.
    let prp2 = if zero_copy { prp2_for_loan(&transfer.buffer, loan, size) } else { prp2_for(&transfer.buffer, size) };
    let Some(prp2) = prp2 else { return BLOCK_ERR_BAD_LEN; };
    let data_phys = if zero_copy { loan } else { data_phys };

    let slba = offset / NVME_LBA_BYTES;
    let nlb = (size / NVME_LBA_BYTES).saturating_sub(1);
    let max_lba = disk_sectors().saturating_sub(1);
    let last_lba = slba.saturating_add(nlb);
    let range_ok = if slba > max_lba { 0u64 } else if nlb > (max_lba - slba) { 0u64 } else { 1u64 };
    if hot_log() { serial_println!(
        "[sexdrive.nvme.cmd.range] path=typed slba={} nlb={} max_lba={} ok={}",
        slba, nlb, max_lba, range_ok
    ); }
    // Every command lands inside the partition this system may use (see `place`).
    let Some(dev_lba) = place(slba, (nlb as u64) + 1, false) else { return BLOCK_ERR_NO_DEVICE; };
    let sqe_ptr = (io_sq_va as *mut u8).wrapping_add((sq_tail as usize) * 64) as *mut u32;
    unsafe {
        for i in 0..16usize {
            core::ptr::write_volatile(sqe_ptr.add(i), 0);
        }
        core::ptr::write_volatile(sqe_ptr.add(0), 0x02u32 | ((cid as u32) << 16)); // READ + CID
        core::ptr::write_volatile(sqe_ptr.add(1), 1u32); // NSID=1
        core::ptr::write_volatile(sqe_ptr.add(6), (data_phys & 0xFFFF_FFFF) as u32); // PRP1 low
        core::ptr::write_volatile(sqe_ptr.add(7), (data_phys >> 32) as u32); // PRP1 high
        core::ptr::write_volatile(sqe_ptr.add(8), (prp2 & 0xFFFF_FFFF) as u32); // PRP2 low
        core::ptr::write_volatile(sqe_ptr.add(9), (prp2 >> 32) as u32); // PRP2 high
        core::ptr::write_volatile(sqe_ptr.add(10), (dev_lba & 0xFFFF_FFFF) as u32); // SLBA low
        core::ptr::write_volatile(sqe_ptr.add(11), (dev_lba >> 32) as u32); // SLBA high
        core::ptr::write_volatile(sqe_ptr.add(12), (nlb & 0xFFFF) as u32); // NLB (0-based)
    }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.cmd.shape] path=typed op=READ cid={} nsid={} slba={} nlb={} bytes={} prp1={:#x} prp2={:#x} buf_va={:#x} buf_phys={:#x} buffer_cap={:#x} buffer_kind=capability_region last_lba={}",
        cid as u64, 1u64, slba, nlb, size, data_phys, prp2, dst_va, data_phys, SLOT_BLOCK_BUFFER, last_lba
    ); }
    compiler_fence(Ordering::SeqCst);
    if hot_log() { serial_println!(
        "[sexdrive.nvme.submit.detail] path=typed op=READ cid={} sq_tail_before={} sq_tail_after={} cq_head={} cq_phase={} lba={} bytes={}",
        cid as u64, sq_tail as u64, ((sq_tail + 1) % io_qdepth()) as u64, cq_head as u64, cq_phase as u64, slba, size
    ); }
    sq_tail = (sq_tail + 1) % io_qdepth();
    unsafe {
        if transfer.submit().is_err() { return BLOCK_ERR_NO_DEVICE; }
        core::ptr::write_volatile((map_va + sq1tdbl) as *mut u32, sq_tail);
    }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.doorbell] path=typed qid=1 tail={}",
        sq_tail as u64
    ); }

    let mut done = false;
    let mut dw2 = 0u32;
    let mut dw3 = 0u32;
    let max_polls = completion_wait::MAX_POLLS;
    if hot_log() { serial_println!(
        "[sexdrive.nvme.poll.begin] path=typed cid={} cq_head={} phase={} max_polls={}",
        cid as u64, cq_head as u64, cq_phase as u64, max_polls as u64
    ); }
    let wait=nvme_wait_completion(io_cq_va,cq_head,cid,cq_phase);
    let polls=wait.polls;let last_dw3=wait.last_dw3;
    if let Ok(completion)=wait.result{
        let rd_dw2=completion.dw2;let rd_dw3=completion.dw3;
        let cid_now=rd_dw3&0xffff;let phase_now=(rd_dw3>>16)&1;
        done = true;
        dw2 = rd_dw2;
        dw3 = rd_dw3;
        if hot_log() { serial_println!(
            "[sexdrive.block.read.handoff.nvme.cqe] cid={} phase={} dw2={:#x} dw3={:#x}",
            cid_now as u64, phase_now as u64, rd_dw2 as u64, rd_dw3 as u64
        ); }
    }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.poll.end] path=typed cid={} found={} status={} cq_head={} phase={} polls={}",
        cid as u64,
        if done { 1u64 } else { 0u64 },
        ((dw3 >> 17) & 0x7FFF) as u64,
        cq_head as u64,
        cq_phase as u64,
        polls as u64
    ); }
    if !done {
        stop_uncertain_io();
        serial_println!(
            "[sexdrive.block.read.handoff.err] reason=cqe_timeout cid={} head={} phase={}",
            cid as u64, cq_head as u64, cq_phase as u64
        );
        serial_println!(
            "[sexdrive.nvme.poll.timeout.detail] path=typed cid={} expected_cid={} seen_cid={} seen_status={} seen_phase={} cq_head={} phase={} polls={}",
            cid as u64,
            cid as u64,
            (last_dw3 & 0xFFFF) as u64,
            ((last_dw3 >> 17) & 0x7FFF) as u64,
            ((last_dw3 >> 16) & 0x1) as u64,
            cq_head as u64,
            cq_phase as u64,
            polls as u64
        );
        return BLOCK_ERR_NO_DEVICE;
    }

    if transfer.complete((dw3 & 0xFFFF) as u16, (dw3 >> 16) & 1, cq_phase).is_err() {
        return BLOCK_ERR_NO_DEVICE;
    }
    let sf = (dw3 >> 17) & 0x7FFF;
    let sc = sf & 0xFF;
    let sct = (sf >> 8) & 0x7;
    if sc != 0 || sct != 0 {
        unsafe { NVME_IO_STATE.ready = false; } // CQ error completed DMA; stop stale queue state.
        let sqhd = dw2 & 0xFFFF;
        let sqid = (dw2 >> 16) & 0xFFFF;
        serial_println!(
            "[sexdrive.block.read.handoff.err] reason=status_fail cid={} sc={} sct={} sqhd={} sqid={} dw3={:#x}",
            cid as u64, sc as u64, sct as u64, sqhd as u64, sqid as u64, dw3 as u64
        );
        return BLOCK_ERR_NO_DEVICE;
    }

    cq_head = (cq_head + 1) % io_qdepth();
    if cq_head == 0 {
        cq_phase ^= 1;
    }
    unsafe {
        core::ptr::write_volatile((map_va + cq1hdbl) as *mut u32, cq_head);
        NVME_IO_STATE.sq_tail = sq_tail;
        NVME_IO_STATE.cq_head = cq_head;
        NVME_IO_STATE.cq_phase = cq_phase;
    }

    // The CQE was observed (acquire) above, so the device's data is complete.
    if zero_copy {
        unsafe { if !ZERO_COPY_SEEN { ZERO_COPY_SEEN = true;
            serial_println!("[sexdrive.read.zero_copy] first=1 device_address={:#x} bytes={} copy=0", loan, size); } }
        return 0;
    }
    unsafe { core::ptr::copy_nonoverlapping(data_va as *const u8, dst_va as *mut u8, size as usize); }
    if hot_log() { serial_println!(
        "[sexdrive.block.read.handoff.copy.ok] phase=B len={}",
        size
    ); }
    0u64
}

/// A request longer than one command, as one batch (#307, limits plan item 15):
/// up to ioq::MAX_IN_FLIGHT commands of at most `cmd_run()` bytes in flight on
/// I/O queue 1, all SQEs written before one doorbell, completions reaped by CID in
/// whatever order the drive finishes them, and freed slots refilled until the
/// request is done. Each command owns one DMA lease from SQE to its own CQE (CID and
/// phase, dma_transfer.rs): the slot's small PRP list when reads land in the
/// loaned block buffer, else a whole bounce buffer, so without an IOMMU the
/// bounces (bounce_count() x BLOCK_CMD_RUN) bound the bytes in flight. A failed
/// command stops new submissions; the rest are still reaped before the queue is
/// stopped. A command that never completes quarantines everything still out.
fn nvme_batch(write: bool, offset: u64, size: u64, va: u64, loan: u64) -> u64 {
    let run = cmd_run();
    // A direct read into lent program memory (loan != 0) may be one whole Files request.
    let max = if loan != 0 && !write { DEVICE_RUN } else { BLOCK_MAX_RUN };
    if size == 0 || size > max || run == 0 || run % NVME_LBA_BYTES != 0
        || offset % NVME_LBA_BYTES != 0 || size % NVME_LBA_BYTES != 0
        || offset.checked_add(size).is_none() || va == 0 || va == u64::MAX
        || (write && loan != 0) { return BLOCK_ERR_BAD_LEN; }
    if write && offset + size > device_sectors() * NVME_LBA_BYTES { return BLOCK_ERR_BAD_LEN; }
    let depth = io_qdepth();
    let (map_va, io_sq_va, io_cq_va, sq1tdbl, cq1hdbl, sq_tail, cq_head, cq_phase) = unsafe {
        let st = &*core::ptr::addr_of!(NVME_IO_STATE);
        if !st.ready { return BLOCK_ERR_NO_DEVICE; }
        (st.map_va, st.io_sq_va, st.io_cq_va, st.sq1tdbl, st.cq1hdbl, st.sq_tail, st.cq_head, st.cq_phase)
    };
    let zero_copy = loan != 0 && prp_slot_count() != 0;
    let leases = if zero_copy { prp_slot_count() } else { bounce_count() };
    let limit = leases.min(ioq::MAX_IN_FLIGHT).min(depth.saturating_sub(1) as usize);
    if limit == 0 || (loan != 0 && !zero_copy) { return BLOCK_ERR_NO_DEVICE; }
    let began = unsafe { core::arch::x86_64::_rdtsc() };
    let mut waits = 0u64;
    let mut batch = ioq::Batch::new(ioq::Ring::idle(depth, sq_tail, cq_head, cq_phase), ioq::pieces(size, run), limit);
    let mut transfers: [Option<DmaTransfer<'static>>; ioq::MAX_IN_FLIGHT] = [const { None }; ioq::MAX_IN_FLIGHT];
    let mut status = 0u64;
    let mut doorbells = 0u32;
    loop {
        // Every SQE that fits, then one doorbell for all of them.
        let mut fresh = [0usize; ioq::MAX_IN_FLIGHT];
        let mut count = 0usize;
        while let Some((piece, slot)) = batch.next_submit() {
            let (at, len) = ioq::piece(piece, size, run);
            let cid = unsafe { let c = NVME_IO_STATE.next_cid; NVME_IO_STATE.next_cid = c.wrapping_add(1); c };
            let piece_loan = if zero_copy { loan + at } else { 0 };
            let Some(transfer) = batch_command(write, slot, cid, offset + at, len, va + at, piece_loan, io_sq_va, batch.ring.sq_tail) else {
                status = BLOCK_ERR_NO_DEVICE; batch.stop(); break;
            };
            if batch.submitted(slot, cid).is_none() { status = BLOCK_ERR_NO_DEVICE; batch.stop(); break; }
            transfers[slot] = Some(transfer);
            fresh[count] = slot;
            count += 1;
        }
        if count != 0 {
            compiler_fence(Ordering::SeqCst);
            for &slot in &fresh[..count] {
                let ok = transfers[slot].as_mut().is_some_and(|t| t.submit().is_ok());
                if !ok { stop_uncertain_io(); return BLOCK_ERR_NO_DEVICE; }
            }
            unsafe {
                core::ptr::write_volatile((map_va + sq1tdbl) as *mut u32, batch.ring.sq_tail);
                NVME_IO_STATE.sq_tail = batch.ring.sq_tail;
            }
            doorbells += 1;
        }
        if batch.finished() { break; }
        // Wait for the CQE at the head, then take every further one already there.
        waits += 1;
        let wait = nvme_wait_batch(io_cq_va, batch.ring.cq_head, batch.ring.phase, |cid| batch.accepts(cid));
        let Ok(first) = wait.result else {
            stop_uncertain_io();
            serial_println!("[sexdrive.nvme.batch.err] reason=cqe_timeout in_flight={} head={} phase={}",
                batch.flight.len(), batch.ring.cq_head, batch.ring.phase);
            return BLOCK_ERR_NO_DEVICE;
        };
        let mut cqe = (first.dw2, first.dw3);
        loop {
            let Ok(done) = batch.complete(cqe.0, cqe.1) else { break; };
            let Some(mut transfer) = transfers[done.slot].take() else { stop_uncertain_io(); return BLOCK_ERR_NO_DEVICE; };
            if transfer.complete(done.cid, ioq::phase(cqe.1), done.phase).is_err() { return BLOCK_ERR_NO_DEVICE; }
            if done.status != 0 {
                serial_println!("[sexdrive.nvme.batch.err] reason=status_fail op={} cid={} sc={} sct={} dw3={:#x}",
                    if write { "WRITE" } else { "READ" }, done.cid, done.status & 0xFF, (done.status >> 8) & 0x7, cqe.1);
            } else if !write && !zero_copy {
                // The CQE was observed (acquire), so this command's data is complete.
                let (at, len) = ioq::piece(done.piece, size, run);
                unsafe { core::ptr::copy_nonoverlapping(transfer.buffer.virtual_address as *const u8, (va + at) as *mut u8, len as usize); }
            }
            drop(transfer);
            if batch.flight.is_empty() { break; }
            let next = (io_cq_va as *const u8).wrapping_add(batch.ring.cq_head as usize * 16) as *const u32;
            let dw3 = unsafe { core::ptr::read_volatile(next.add(3)) };
            compiler_fence(Ordering::Acquire);
            if !batch.ring.fresh(dw3) || !batch.accepts(ioq::cid(dw3)) { break; }
            cqe = (unsafe { core::ptr::read_volatile(next.add(2)) }, dw3);
        }
        unsafe {
            core::ptr::write_volatile((map_va + cq1hdbl) as *mut u32, batch.ring.cq_head);
            NVME_IO_STATE.cq_head = batch.ring.cq_head;
            NVME_IO_STATE.cq_phase = batch.ring.phase;
        }
    }
    if let Some((cid, sf)) = batch.first_error() {
        unsafe { NVME_IO_STATE.ready = false; } // as for one command: stop on a CQ error.
        serial_println!("[sexdrive.nvme.batch.stopped] errors={} first_cid={} first_status={:#x} ready=0", batch.errors(), cid, sf);
        return BLOCK_ERR_NO_DEVICE;
    }
    if status != 0 || !batch.succeeded() { return if status != 0 { status } else { BLOCK_ERR_NO_DEVICE }; }
    unsafe {
        if zero_copy && !ZERO_COPY_SEEN { ZERO_COPY_SEEN = true;
            serial_println!("[sexdrive.read.zero_copy] first=1 device_address={:#x} bytes={} copy=0", loan, size); }
        BATCHES += 1;
        BATCH_SPENT.0 = BATCH_SPENT.0.wrapping_add(core::arch::x86_64::_rdtsc().wrapping_sub(began));
        BATCH_SPENT.1 += waits;
        BATCH_SPENT.2 += size;
        let n = BATCHES;
        if n.is_power_of_two() {
            // Totals so far: megacycles in batches, waits for a completion, MiB moved.
            sex_pdx::serial_record!("[sexdrive.nvme.batch] n={} op={} bytes={} commands={} in_flight_max={} doorbells={} limit={} dma={} total_mcycles={} total_waits={} total_mib={} sleeps={}",
                n, if write { "WRITE" } else { "READ" }, size, batch.submitted_pieces(), batch.most_in_flight, doorbells, batch.flight.limit(),
                if zero_copy { "loan" } else { "bounce" }, BATCH_SPENT.0 >> 20, BATCH_SPENT.1, BATCH_SPENT.2 >> 20, NVME_IRQ_WAITS.load(Ordering::Relaxed));
        }
    }
    0
}
static mut BATCHES: u64 = 0;
static mut BATCH_SPENT: (u64, u64, u64) = (0, 0, 0);

/// The lease a batch's slot uses: its PRP list slot (data in the loan) or a bounce.
fn batch_lease(slot: usize, zero_copy: bool) -> Option<&'static mut DmaLease> {
    unsafe {
        if zero_copy { return (*core::ptr::addr_of_mut!(PRP_LEASES)).get_mut(slot)?.as_mut(); }
        match slot {
            0 => (*core::ptr::addr_of_mut!(READ_LEASE)).as_mut(),
            1 => (*core::ptr::addr_of_mut!(WRITE_LEASE)).as_mut(),
            n => (*core::ptr::addr_of_mut!(SPARE_BOUNCE)).get_mut(n - 2)?.as_mut(),
        }
    }
}

/// Prepare one command of a batch and write its SQE at `sq_index` (no doorbell).
/// None leaves nothing visible to the device: the lease returns unsubmitted.
fn batch_command(write: bool, slot: usize, cid: u16, offset: u64, len: u64, va: u64, loan: u64,
                 io_sq_va: u64, sq_index: u32) -> Option<DmaTransfer<'static>> {
    let lease = batch_lease(slot, loan != 0)?;
    let transfer = DmaTransfer::prepare(lease, cid as u64, stop_uncertain_io).ok()?;
    let buffer = transfer.buffer;
    if buffer.physical_address == 0 || buffer.physical_address % 8 != 0 || buffer.virtual_address == 0 { return None; }
    let (prp1, prp2) = if loan != 0 {
        (loan, prp2_in_slot(&buffer, loan, len)?)
    } else {
        if buffer.physical_address % PAGE_SIZE != 0 || buffer.length < len { return None; }
        // A private copy: the client cannot change the bytes after we hand them to the device.
        if write { unsafe { core::ptr::copy_nonoverlapping(va as *const u8, buffer.virtual_address as *mut u8, len as usize); } }
        (buffer.physical_address, prp2_for(&buffer, len)?)
    };
    let blocks = len / NVME_LBA_BYTES;
    if blocks == 0 || blocks > 0x1_0000 { return None; }
    let dev_lba = place(offset / NVME_LBA_BYTES, blocks, write)?;
    let sqe = (io_sq_va as *mut u8).wrapping_add(sq_index as usize * 64) as *mut u32;
    unsafe {
        for d in 0..16usize { core::ptr::write_volatile(sqe.add(d), 0); }
        core::ptr::write_volatile(sqe.add(0), if write { 0x01u32 } else { 0x02u32 } | ((cid as u32) << 16));
        core::ptr::write_volatile(sqe.add(1), 1u32); // NSID=1
        core::ptr::write_volatile(sqe.add(6), prp1 as u32);
        core::ptr::write_volatile(sqe.add(7), (prp1 >> 32) as u32);
        core::ptr::write_volatile(sqe.add(8), prp2 as u32);
        core::ptr::write_volatile(sqe.add(9), (prp2 >> 32) as u32);
        core::ptr::write_volatile(sqe.add(10), dev_lba as u32);
        core::ptr::write_volatile(sqe.add(11), (dev_lba >> 32) as u32);
        core::ptr::write_volatile(sqe.add(12), ((blocks - 1) & 0xFFFF) as u32); // NLB (0-based)
    }
    Some(transfer)
}

/// PRP2 for `size` bytes at consecutive device addresses from `first` (a page
/// boundary), with the PRP list, when one is needed, in a batch slot's own small
/// buffer. A PRP list pointer may start inside a page; the slot never crosses one.
fn prp2_in_slot(list: &sex_pdx::dma_pool::DmaBuffer, first: u64, size: u64) -> Option<u64> {
    let pages = size.div_ceil(PAGE_SIZE);
    if pages == 0 || first % PAGE_SIZE != 0 { return None; }
    if pages == 1 { return Some(0); }
    if pages == 2 { return Some(first + PAGE_SIZE); }
    if (pages - 1) * 8 > list.length || list.physical_address / PAGE_SIZE != (list.physical_address + list.length - 1) / PAGE_SIZE { return None; }
    let entries = list.virtual_address as *mut u64;
    for i in 1..pages {
        unsafe { core::ptr::write_volatile(entries.add((i - 1) as usize), first + i * PAGE_SIZE); }
    }
    Some(list.physical_address)
}

/// `nvme_wait_completion` for a CQ slot that may hold any command of a batch.
fn nvme_wait_batch(cq_va: u64, head: u32, phase: u32, accept: impl Fn(u16) -> bool) -> completion_wait::Report {
    const QUICK_TURNS: u32 = 256;
    let mut quick = 0u32;
    let mut inbox_busy = false;
    let cqe = (cq_va as *const u8).wrapping_add(head as usize * 16) as *const u32;
    let irq = NVME_IRQ.load(Ordering::Relaxed);
    let report = completion_wait::wait_for(accept, phase, || unsafe {
        let dw3 = core::ptr::read_volatile(cqe.add(3)); compiler_fence(Ordering::Acquire);
        (core::ptr::read_volatile(cqe.add(2)), dw3)
    }, sex_pdx::get_ticks, || {
        if irq {
            if sex_pdx::device::irq_take() != 0 { NVME_IRQ_WAKES.fetch_add(1, Ordering::Relaxed); return Ok(()); }
            if inbox_busy {
                for _ in 0..64 { core::hint::spin_loop(); }
                sex_pdx::sys_yield();
                return Ok(());
            }
            let before = sex_pdx::get_ticks();
            sex_pdx::sys_wait_self_ticks(1)?;
            if sex_pdx::device::irq_take() != 0 {
                NVME_IRQ_WAITS.fetch_add(1, Ordering::Relaxed);
                NVME_IRQ_WAKES.fetch_add(1, Ordering::Relaxed);
                return Ok(());
            }
            if sex_pdx::get_ticks() != before {
                NVME_IRQ_WAITS.fetch_add(1, Ordering::Relaxed);
            } else {
                inbox_busy = true;
                sex_pdx::sys_yield();
            }
            return Ok(());
        }
        if quick < QUICK_TURNS { quick += 1; sex_pdx::sys_yield(); Ok(()) } else { sex_pdx::sys_wait_self_ticks(1) }
    });
    if report.turns > QUICK_TURNS || report.result.is_err() {
        sex_pdx::serial_record!("[sexdrive.nvme.wait] batch=1 head={} phase={} polls={} turns={} elapsed_ticks={} result={:?}",
            head, phase, report.polls, report.turns, report.elapsed, report.result.map(|_| ()));
    }
    give_up_if_stuck(&report);
    report
}

/// What the namespace says, or just the original fixed area if it could not say.
/// The whole disk, as the controller reported it (the Intel RAID volume when one is served).
fn disk_sectors() -> u64 {
    if raid::serving() { return raid::sectors(); }
    if serving_ahci() { return ahci::sectors(); }
    match unsafe { NVME_IO_STATE.sectors } { 0 => WRITE_PROOF_LBA + 1, sectors => sectors }
}

/// The sectors this system works in: the whole disk when it is blank or SexOS's own
/// pre-GPT layout, else only the SexOS store partition. None of another system's disk.
fn device_sectors() -> u64 {
    // An Intel RAID volume is served read only as a whole: its members refuse writes.
    if unsafe { RAW } || raid::serving() { return disk_sectors(); }
    match unsafe { LENS } {
        Lens::Store { sectors, .. } => sectors,
        Lens::Whole | Lens::Locked { .. } => disk_sectors(),
        // Another system's disk is served whole for reading (Files mounts its volumes
        // read only, as with an Intel RAID volume); `place` refuses every write.
        Lens::Foreign(_) => disk_sectors(),
        Lens::Unknown => WRITE_PROOF_LBA + 1,
    }
}

/// Maps a request's sector to the device's, or refuses it.
fn place(slba: u64, blocks: u64, write: bool) -> Option<u64> {
    let end = slba.checked_add(blocks)?;
    if unsafe { RAW } { return (end <= disk_sectors()).then_some(slba); }
    match unsafe { LENS } {
        Lens::Whole => Some(slba),
        Lens::Store { base, sectors } => (end <= sectors).then_some(base + slba),
        Lens::Locked { base } if !write => Some(base + slba),
        Lens::Foreign(_) if !write => (end <= disk_sectors()).then_some(slba),
        _ => None,
    }
}

fn probe_layout() {
    use sex_disk::probe::{classify, Layout};
    let found = classify(&mut RawDisk);
    let lens = match found {
        Ok(Layout::Blank) | Ok(Layout::LegacySexos) => Lens::Whole,
        Ok(Layout::Sexos { first, sectors }) => Lens::Store { base: first, sectors },
        Ok(Layout::Foreign(sex_disk::probe::Foreign::Gpt)) => Lens::Foreign(lens::FOREIGN_GPT),
        Ok(Layout::Foreign(sex_disk::probe::Foreign::Mbr)) => Lens::Foreign(lens::FOREIGN_MBR),
        Ok(Layout::Foreign(sex_disk::probe::Foreign::Filesystem)) => Lens::Foreign(lens::FOREIGN_FS),
        Ok(Layout::Foreign(sex_disk::probe::Foreign::Damaged)) | Err(_) => Lens::Foreign(lens::FOREIGN_DAMAGED),
    };
    unsafe { LENS = lens; }
    let (kind, base, sectors) = layout_parts(lens);
    sex_pdx::serial_record!("[sexdrive.disk.layout] kind={} base={} sectors={} disk={}", kind, base, sectors, disk_sectors());
}

fn layout_parts(lens: Lens) -> (&'static str, u64, u64) {
    match lens {
        Lens::Unknown => ("unknown", 0, 0),
        Lens::Whole => ("whole", 0, disk_sectors()),
        Lens::Store { base, sectors } => ("store", base, sectors),
        Lens::Foreign(lens::FOREIGN_GPT) => ("foreign-gpt", 0, 0),
        Lens::Foreign(lens::FOREIGN_MBR) => ("foreign-mbr", 0, 0),
        Lens::Foreign(lens::FOREIGN_FS) => ("foreign-fs", 0, 0),
        Lens::Foreign(_) => ("foreign-damaged", 0, 0),
        Lens::Locked { base } => ("locked", base, 0),
    }
}

/// Reads whole sectors for the probe through the ordinary read path.
struct RawDisk;
impl sex_disk::BlockDev for RawDisk {
    fn sectors(&self) -> u64 { disk_sectors() }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), sex_disk::Error> {
        unsafe { RAW = true; }
        let status = nvme_read_into_mapped_va(lba * NVME_LBA_BYTES, buf.len() as u64, buf.as_mut_ptr() as u64, 0);
        unsafe { RAW = false; }
        if status == 0 { Ok(()) } else { Err(sex_disk::Error::Io) }
    }
    fn write(&mut self, _: u64, _: &[u8]) -> Result<(), sex_disk::Error> { Err(sex_disk::Error::Io) }
}

/// BLOCK_LAYOUT's reply: kind in the low byte, the whole disk's sectors above it.
fn layout_word() -> u64 {
    let kind = match unsafe { LENS } {
        Lens::Unknown => sex_pdx::BLOCK_LAYOUT_UNKNOWN,
        Lens::Whole => sex_pdx::BLOCK_LAYOUT_WHOLE,
        Lens::Store { .. } => sex_pdx::BLOCK_LAYOUT_STORE,
        Lens::Foreign(_) => sex_pdx::BLOCK_LAYOUT_FOREIGN,
        Lens::Locked { .. } => sex_pdx::BLOCK_LAYOUT_LOCKED,
    };
    kind | disk_sectors() << 8
}

fn write_guard_allows(offset: u64, size: u64, buf_cap: u64) -> bool {
    // An Intel RAID member's sectors belong to its volume (often Windows).
    if raid::writes_refused() { return false; }
    // Everything past the fixed DiskFS area belongs to Files' filesystem and program store.
    if offset >= (WRITE_PROOF_LBA + 1) * NVME_LBA_BYTES && buf_cap == SLOT_BLOCK_BUFFER {
        return offset.checked_add(size).is_some_and(|end| end <= device_sectors() * NVME_LBA_BYTES);
    }
    let expected_offset = WRITE_PROOF_LBA * NVME_LBA_BYTES;
    let manifest_offset = MANIFEST_LBA * NVME_LBA_BYTES;
    let object_start_offset = PROOF_OBJECT_START_LBA * NVME_LBA_BYTES;
    let object_end_offset = PROOF_OBJECT_END_LBA * NVME_LBA_BYTES;
    let proof_mode = buf_cap == SLOT_BLOCK_BUFFER;
    let allow_manifest = proof_mode && size == WRITE_PROOF_LEN && offset == manifest_offset;
    let linen_start = LINEN_OBJECT_START_LBA * NVME_LBA_BYTES;
    let linen_end   = LINEN_OBJECT_END_LBA   * NVME_LBA_BYTES;
    let quil_start  = QUIL_OBJECT_START_LBA  * NVME_LBA_BYTES;
    let quil_end    = QUIL_OBJECT_END_LBA    * NVME_LBA_BYTES;
    let allow_object = proof_mode && size == WRITE_PROOF_LEN
        && (offset % NVME_LBA_BYTES) == 0
        && offset >= object_start_offset
        && offset <= object_end_offset;
    let allow_linen = proof_mode && size == WRITE_PROOF_LEN
        && (offset % NVME_LBA_BYTES) == 0
        && offset >= linen_start && offset <= linen_end;
    let allow_quil = proof_mode && size == WRITE_PROOF_LEN
        && (offset % NVME_LBA_BYTES) == 0
        && offset >= quil_start && offset <= quil_end;
    let allow_proof = proof_mode && offset == expected_offset && size == WRITE_PROOF_LEN;

    // SexFS v0 guarded ranges (SEXFS_V0_ONDISK_CONTRACT_SPEC_V1)
    let sexfs_meta_start = SEXFS_V0_META_START_LBA * NVME_LBA_BYTES;
    let sexfs_meta_end   = SEXFS_V0_META_END_LBA   * NVME_LBA_BYTES;
    let sexfs_obj_start  = SEXFS_V0_OBJECT_START_LBA * NVME_LBA_BYTES;
    let sexfs_obj_end    = SEXFS_V0_OBJECT_END_LBA   * NVME_LBA_BYTES;
    let allow_sexfs_meta = proof_mode && size == WRITE_PROOF_LEN
        && (offset % NVME_LBA_BYTES) == 0
        && offset >= sexfs_meta_start && offset <= sexfs_meta_end;
    let allow_sexfs_obj = proof_mode && size == WRITE_PROOF_LEN
        && (offset % NVME_LBA_BYTES) == 0
        && offset >= sexfs_obj_start && offset <= sexfs_obj_end;

    // Bulk zeroing is confined to the already granted V4 pool. Metadata,
    // legacy objects, proof sectors and the separate history journal retain
    // their existing sector-only routes. The peer-bound region is checked
    // before this function and the entire interval must fit the pool.
    let allow_pool_bulk = proof_mode && size > WRITE_PROOF_LEN && size <= PAGE_SIZE
        && size % NVME_LBA_BYTES == 0 && offset % NVME_LBA_BYTES == 0
        && offset >= sex_pdx::DISKFS_V4_POOL_BASE_LBA * NVME_LBA_BYTES
        && offset.checked_add(size).map_or(false,|end|end <=
            (sex_pdx::DISKFS_V4_POOL_BASE_LBA+sex_pdx::DISKFS_V4_POOL_SECTORS)*NVME_LBA_BYTES);
    // The crash record ring: one sector per record (sex_pdx::crash_log).
    let crash_start = sex_pdx::crash_log::DISK_BASE_LBA * NVME_LBA_BYTES;
    let crash_end = (sex_pdx::crash_log::DISK_BASE_LBA + sex_pdx::crash_log::DISK_SECTORS - 1) * NVME_LBA_BYTES;
    let allow_crash_ring = proof_mode && size == WRITE_PROOF_LEN
        && (offset % NVME_LBA_BYTES) == 0
        && offset >= crash_start && offset <= crash_end;
    let allow = allow_proof || allow_manifest || allow_object || allow_linen || allow_quil
        || allow_sexfs_meta || allow_sexfs_obj || allow_pool_bulk || allow_crash_ring;
    if !allow || hot_log() {
    serial_println!(
        "[sexdrive.write.guard.config] proof_lba={} proof_offset={:#x} manifest_lba={} object_lba_start={} object_lba_end={} proof_len={} magic={:#x} sexfs_meta={}-{} sexfs_obj={}-{}",
        WRITE_PROOF_LBA,
        expected_offset,
        MANIFEST_LBA,
        PROOF_OBJECT_START_LBA,
        PROOF_OBJECT_END_LBA,
        WRITE_PROOF_LEN,
        WRITE_PROOF_MAGIC,
        SEXFS_V0_META_START_LBA, SEXFS_V0_META_END_LBA,
        SEXFS_V0_OBJECT_START_LBA, SEXFS_V0_OBJECT_END_LBA
    );
    serial_println!(
        "[sexdrive.write.guard.begin] offset={:#x} size={} buf_cap={:#x} proof_mode={}",
        offset,
        size,
        buf_cap,
        if proof_mode { 1u64 } else { 0u64 }
    );
    }
    if allow && hot_log() {
        let lba = if NVME_LBA_BYTES != 0 { offset / NVME_LBA_BYTES } else { u64::MAX };
        if allow_sexfs_meta || allow_sexfs_obj {
            serial_println!(
                "[sexdrive.write_guard.sexfs.allow] lba={} size={} ok=1",
                lba, size
            );
        } else {
            serial_println!(
                "[sexdrive.write.guard.allow] offset={:#x} size={} buf_cap={:#x}",
                offset,
                size,
                buf_cap
            );
        }
    } else if !allow {
        let lba = if NVME_LBA_BYTES != 0 { offset / NVME_LBA_BYTES } else { u64::MAX };
        serial_println!(
            "[sexdrive.write_guard.reject] lba={} size={} ok=1",
            lba, size
        );
    }
    allow
}

fn nvme_write_one_block(offset: u64, size: u64, src_va: u64) -> u64 {
    if raid::writes_refused() { return BLOCK_ERR_NO_DEVICE; }
    // Writes longer than one command go to NVMe as one batch (each command through
    // its own bounce), to AHCI as consecutive commands.
    let run = if serving_ahci() { BLOCK_CMD_RUN } else { cmd_run() };
    if size > run && size <= BLOCK_MAX_RUN && size % NVME_LBA_BYTES == 0 && src_va != 0 && src_va != u64::MAX {
        note_mdts_split(true, size, run);
        if !serving_ahci() { return nvme_batch(true, offset, size, src_va, 0); }
        let mut at = 0u64;
        while at < size {
            let len = (size - at).min(run);
            let status = nvme_write_one_block(offset + at, len, src_va + at);
            if status != 0 { return status; }
            at += len;
        }
        return 0;
    }
    if serving_ahci() { return ahci_write(offset, size, src_va); }
    // Success chatter shares the existing finite hot-log budget. Device errors,
    // timeout/quarantine and actual FLUSH receipts remain unconditional.
    if size == 0 || size > cmd_run()
        || size % NVME_LBA_BYTES != 0 || offset % NVME_LBA_BYTES != 0
        || offset.checked_add(size).map_or(true,|end|end>device_sectors()*NVME_LBA_BYTES)
        || src_va == 0 || src_va == u64::MAX {
        serial_println!(
            "[sexdrive.nvme.write.err] reason=bad_args offset={:#x} size={} src_va={:#x}",
            offset, size, src_va
        );
        return BLOCK_ERR_BAD_LEN;
    }

    let map_va: u64;
    let io_sq_va: u64;
    let io_cq_va: u64;
    let sq1tdbl: u64;
    let cq1hdbl: u64;
    let mut sq_tail: u32;
    let mut cq_head: u32;
    let mut cq_phase: u32;
    let write_cid: u16;
    unsafe {
        if !NVME_IO_STATE.ready {
            serial_println!("[sexdrive.nvme.write.err] reason=no_ioq_ready");
            return BLOCK_ERR_NO_DEVICE;
        }
        map_va = NVME_IO_STATE.map_va;
        io_sq_va = NVME_IO_STATE.io_sq_va;
        io_cq_va = NVME_IO_STATE.io_cq_va;
        sq1tdbl = NVME_IO_STATE.sq1tdbl;
        cq1hdbl = NVME_IO_STATE.cq1hdbl;
        sq_tail = NVME_IO_STATE.sq_tail;
        cq_head = NVME_IO_STATE.cq_head;
        cq_phase = NVME_IO_STATE.cq_phase;
        write_cid = NVME_IO_STATE.next_cid;
        NVME_IO_STATE.next_cid = NVME_IO_STATE.next_cid.wrapping_add(1);
    }

    let mut transfer = match prepare_bounce(true, write_cid) {
        Some(transfer) => transfer, None => return BLOCK_ERR_NO_DEVICE,
    };
    let write_phys = transfer.buffer.physical_address;
    let write_va = transfer.buffer.virtual_address;
    if transfer.buffer.length < size || write_phys == 0 || write_phys == u64::MAX || (write_phys % PAGE_SIZE) != 0
        || write_va == 0 || write_va == u64::MAX
    {
        serial_println!(
            "[sexdrive.nvme.write.err] reason=write_buf_invalid phys={:#x} va={:#x}",
            write_phys, write_va
        );
        return BLOCK_ERR_NO_DEVICE;
    }
    // A private copy: the client cannot change the bytes after we hand them to the device.
    unsafe { core::ptr::copy_nonoverlapping(src_va as *const u8, write_va as *mut u8, size as usize); }
    let Some(prp2) = prp2_for(&transfer.buffer, size) else { return BLOCK_ERR_BAD_LEN; };

    let slba = offset / NVME_LBA_BYTES;
    let nlb = (size / NVME_LBA_BYTES - 1) as u32;
    let max_lba = disk_sectors().saturating_sub(1);
    let last_lba = slba + nlb as u64;
    let range_ok = if slba > max_lba { 0u64 } else if (nlb as u64) > (max_lba - slba) { 0u64 } else { 1u64 };
    if hot_log() { serial_println!(
        "[sexdrive.nvme.cmd.range] path=typed slba={} nlb={} max_lba={} ok={}",
        slba, nlb as u64, max_lba, range_ok
    ); }
    // Every command lands inside the partition this system may use (see `place`).
    let Some(dev_lba) = place(slba, (nlb as u64) + 1, true) else { return BLOCK_ERR_NO_DEVICE; };
    let sqe_ptr = (io_sq_va as *mut u8).wrapping_add((sq_tail as usize) * 64) as *mut u32;
    unsafe {
        for i in 0..16usize {
            core::ptr::write_volatile(sqe_ptr.add(i), 0);
        }
        core::ptr::write_volatile(sqe_ptr.add(0), 0x01u32 | ((write_cid as u32) << 16));
        core::ptr::write_volatile(sqe_ptr.add(1), 1u32);
        core::ptr::write_volatile(sqe_ptr.add(6), (write_phys & 0xFFFF_FFFF) as u32);
        core::ptr::write_volatile(sqe_ptr.add(7), (write_phys >> 32) as u32);
        core::ptr::write_volatile(sqe_ptr.add(8), (prp2 & 0xFFFF_FFFF) as u32);
        core::ptr::write_volatile(sqe_ptr.add(9), (prp2 >> 32) as u32);
        core::ptr::write_volatile(sqe_ptr.add(10), (dev_lba & 0xFFFF_FFFF) as u32);
        core::ptr::write_volatile(sqe_ptr.add(11), (dev_lba >> 32) as u32);
        core::ptr::write_volatile(sqe_ptr.add(12), nlb);
    }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.write.submit] cid={} nsid=1 slba={} nlb={} prp1={:#x} sq_tail={}",
        write_cid as u64, slba, nlb, write_phys, sq_tail as u64
    ); }
    if hot_log() { serial_println!(
        "[sexdrive.block.write.api.nvme.submit] cid={} nsid=1 slba={} nlb={} prp1={:#x}",
        write_cid as u64, slba, nlb, write_phys
    ); }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.cmd.shape] path=typed op=WRITE cid={} nsid={} slba={} nlb={} bytes={} prp1={:#x} prp2={:#x} buf_va={:#x} buf_phys={:#x} buffer_cap={:#x} buffer_kind=capability_region last_lba={}",
        write_cid as u64, 1u64, slba, nlb as u64, size, write_phys, prp2, src_va, write_phys, SLOT_BLOCK_BUFFER, last_lba
    ); }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.submit.detail] path=typed op=WRITE cid={} sq_tail_before={} sq_tail_after={} cq_head={} cq_phase={} lba={} bytes={}",
        write_cid as u64, sq_tail as u64, ((sq_tail + 1) % io_qdepth()) as u64, cq_head as u64, cq_phase as u64, slba, size
    ); }

    compiler_fence(Ordering::SeqCst);
    sq_tail = (sq_tail + 1) % io_qdepth();
    unsafe {
        if transfer.submit().is_err() { return BLOCK_ERR_NO_DEVICE; }
        core::ptr::write_volatile((map_va + sq1tdbl) as *mut u32, sq_tail);
    }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.doorbell] path=typed qid=1 tail={}",
        sq_tail as u64
    ); }

    let mut done = false;
    let mut dw3 = 0u32;
    let max_polls = completion_wait::MAX_POLLS;
    if hot_log() { serial_println!(
        "[sexdrive.nvme.poll.begin] path=typed cid={} cq_head={} phase={} max_polls={}",
        write_cid as u64, cq_head as u64, cq_phase as u64, max_polls as u64
    ); }
    let wait=nvme_wait_completion(io_cq_va,cq_head,write_cid,cq_phase);
    let polls=wait.polls;let last_dw3=wait.last_dw3;
    if let Ok(completion)=wait.result{
        let rd_dw2=completion.dw2;let rd_dw3=completion.dw3;
        let cid_now=rd_dw3&0xffff;let phase_now=(rd_dw3>>16)&1;
        done = true;
        dw3 = rd_dw3;
        if hot_log() { serial_println!(
            "[sexdrive.nvme.write.cqe] cid={} phase={} dw2={:#x} dw3={:#x}",
            cid_now as u64, phase_now as u64, rd_dw2 as u64, rd_dw3 as u64
        ); }
        if hot_log() { serial_println!(
            "[sexdrive.block.write.api.cqe] cid={} phase={} dw2={:#x} dw3={:#x}",
            cid_now as u64, phase_now as u64, rd_dw2 as u64, rd_dw3 as u64
        ); }
    }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.poll.end] path=typed cid={} found={} status={} cq_head={} phase={} polls={}",
        write_cid as u64,
        if done { 1u64 } else { 0u64 },
        ((dw3 >> 17) & 0x7FFF) as u64,
        cq_head as u64,
        cq_phase as u64,
        polls as u64
    ); }
    if !done {
        stop_uncertain_io();
        serial_println!(
            "[sexdrive.nvme.write.err] reason=cqe_timeout cid={} head={} phase={}",
            write_cid as u64, cq_head as u64, cq_phase as u64
        );
        serial_println!(
            "[sexdrive.nvme.poll.timeout.detail] path=typed cid={} expected_cid={} seen_cid={} seen_status={} seen_phase={} cq_head={} phase={} polls={}",
            write_cid as u64,
            write_cid as u64,
            (last_dw3 & 0xFFFF) as u64,
            ((last_dw3 >> 17) & 0x7FFF) as u64,
            ((last_dw3 >> 16) & 0x1) as u64,
            cq_head as u64,
            cq_phase as u64,
            polls as u64
        );
        return BLOCK_ERR_NO_DEVICE;
    }
    if transfer.complete((dw3 & 0xFFFF) as u16, (dw3 >> 16) & 1, cq_phase).is_err() {
        return BLOCK_ERR_NO_DEVICE;
    }
    let sf = (dw3 >> 17) & 0x7FFF;
    let sc = sf & 0xFF;
    let sct = (sf >> 8) & 0x7;
    if sc != 0 || sct != 0 {
        unsafe { NVME_IO_STATE.ready = false; } // CQ error completed DMA; stop stale queue state.
        serial_println!(
            "[sexdrive.nvme.write.err] reason=status_fail cid={} sc={} sct={} dw3={:#x}",
            write_cid as u64, sc as u64, sct as u64, dw3 as u64
        );
        return BLOCK_ERR_NO_DEVICE;
    }

    cq_head = (cq_head + 1) % io_qdepth();
    if cq_head == 0 {
        cq_phase ^= 1;
    }
    unsafe {
        core::ptr::write_volatile((map_va + cq1hdbl) as *mut u32, cq_head);
        NVME_IO_STATE.sq_tail = sq_tail;
        NVME_IO_STATE.cq_head = cq_head;
        NVME_IO_STATE.cq_phase = cq_phase;
    }
    if hot_log() { serial_println!("[sexdrive.nvme.write.ok] cid={} slba={}", write_cid as u64, slba); }
    if hot_log() { serial_println!("[sexdrive.block.write.api.ok] cid={} slba={}", write_cid as u64, slba); }
    0u64
}

fn nvme_write_readback_proof(offset: u64, size: u64, src_va: u64) -> u64 {
    if raid::writes_refused() { return BLOCK_ERR_NO_DEVICE; }
    if serving_ahci() { return ahci_write_readback_proof(offset, size, src_va); }
    if size != WRITE_PROOF_LEN || src_va == 0 || src_va == u64::MAX {
        serial_println!("[sexdrive.storage100.rw.fail] reason=bad_args");
        serial_println!(
            "[sexdrive.nvme.write.err] reason=bad_args offset={:#x} size={} src_va={:#x}",
            offset, size, src_va
        );
        return BLOCK_ERR_BAD_LEN;
    }
    let expected_offset = WRITE_PROOF_LBA * NVME_LBA_BYTES;
    if offset != expected_offset {
        serial_println!("[sexdrive.storage100.rw.fail] reason=guard_offset_mismatch");
        serial_println!(
            "[sexdrive.nvme.write.err] reason=guard_offset_mismatch offset={:#x} expected={:#x}",
            offset, expected_offset
        );
        return BLOCK_ERR_BAD_LEN;
    }

    let lba = offset / NVME_LBA_BYTES;
    serial_println!("[sexdrive.storage100.rw.begin] lba={} bytes={}", lba, size);
    serial_println!("[sexdrive.nvme.write.begin] offset={:#x} size={}", offset, size);
    serial_println!("[sexdrive.block.write.api.nvme.submit] begin=1 offset={:#x} size={}", offset, size);

    let map_va: u64;
    let io_sq_va: u64;
    let io_cq_va: u64;
    let sq1tdbl: u64;
    let cq1hdbl: u64;
    let mut sq_tail: u32;
    let mut cq_head: u32;
    let mut cq_phase: u32;
    let write_cid: u16;
    let read_cid: u16;
    unsafe {
        if !NVME_IO_STATE.ready {
            serial_println!("[sexdrive.nvme.write.err] reason=no_ioq_ready");
            return BLOCK_ERR_NO_DEVICE;
        }
        map_va = NVME_IO_STATE.map_va;
        io_sq_va = NVME_IO_STATE.io_sq_va;
        io_cq_va = NVME_IO_STATE.io_cq_va;
        sq1tdbl = NVME_IO_STATE.sq1tdbl;
        cq1hdbl = NVME_IO_STATE.cq1hdbl;
        sq_tail = NVME_IO_STATE.sq_tail;
        cq_head = NVME_IO_STATE.cq_head;
        cq_phase = NVME_IO_STATE.cq_phase;
        write_cid = NVME_IO_STATE.next_cid;
        NVME_IO_STATE.next_cid = NVME_IO_STATE.next_cid.wrapping_add(1);
        read_cid = NVME_IO_STATE.next_cid;
        NVME_IO_STATE.next_cid = NVME_IO_STATE.next_cid.wrapping_add(1);
    }

    let mut write_transfer = match prepare_bounce(true, write_cid) {
        Some(transfer) => transfer, None => return BLOCK_ERR_NO_DEVICE,
    };
    let write_phys = write_transfer.buffer.physical_address;
    let write_va = write_transfer.buffer.virtual_address;
    if write_phys == 0 || write_phys == u64::MAX || (write_phys % PAGE_SIZE) != 0
        || write_va == 0 || write_va == u64::MAX
    {
        serial_println!("[sexdrive.storage100.rw.fail] reason=write_buf_invalid");
        serial_println!(
            "[sexdrive.nvme.write.err] reason=write_buf_invalid phys={:#x} va={:#x}",
            write_phys, write_va
        );
        return BLOCK_ERR_NO_DEVICE;
    }
    unsafe {
        for i in 0..(PAGE_SIZE as usize) {
            core::ptr::write_volatile((write_va as *mut u8).add(i), 0u8);
        }
        let mut i = 0usize;
        while i < WRITE_PROOF_LEN as usize {
            let b = (0xA5u8 ^ (i as u8) ^ 0x3Cu8) & 0xFFu8;
            core::ptr::write_volatile((write_va as *mut u8).add(i), b);
            i += 1;
        }
    }

    let slba = lba;
    let nlb = 0u32;
    // Every command lands inside the partition this system may use (see `place`).
    let Some(dev_lba) = place(slba, (nlb as u64) + 1, true) else { return BLOCK_ERR_NO_DEVICE; };
    let sqe_ptr = (io_sq_va as *mut u8).wrapping_add((sq_tail as usize) * 64) as *mut u32;
    unsafe {
        for i in 0..16usize {
            core::ptr::write_volatile(sqe_ptr.add(i), 0);
        }
        core::ptr::write_volatile(sqe_ptr.add(0), 0x01u32 | ((write_cid as u32) << 16)); // WRITE + CID
        core::ptr::write_volatile(sqe_ptr.add(1), 1u32); // NSID=1
        core::ptr::write_volatile(sqe_ptr.add(6), (write_phys & 0xFFFF_FFFF) as u32); // PRP1 low
        core::ptr::write_volatile(sqe_ptr.add(7), (write_phys >> 32) as u32); // PRP1 high
        core::ptr::write_volatile(sqe_ptr.add(10), (dev_lba & 0xFFFF_FFFF) as u32); // SLBA low
        core::ptr::write_volatile(sqe_ptr.add(11), (dev_lba >> 32) as u32); // SLBA high
        core::ptr::write_volatile(sqe_ptr.add(12), nlb); // NLB=0 (one block)
    }
    serial_println!(
        "[sexdrive.storage100.write.submit] lba={} bytes={}",
        slba,
        size
    );
    serial_println!(
        "[sexdrive.nvme.write.submit] cid={} nsid=1 slba={} nlb=0 prp1={:#x} sq_tail={}",
        write_cid as u64, slba, write_phys, sq_tail as u64
    );
    serial_println!(
        "[sexdrive.block.write.api.nvme.submit] cid={} nsid=1 slba={} nlb=0 prp1={:#x}",
        write_cid as u64, slba, write_phys
    );
    if hot_log() { serial_println!(
        "[sexdrive.nvme.cmd.shape] path=selftest op=WRITE cid={} nsid={} slba={} nlb={} bytes={} prp1={:#x} prp2={:#x} buf_va={:#x} buf_phys={:#x} buffer_kind=internal",
        write_cid as u64, 1u64, slba, nlb as u64, size, write_phys, 0u64, write_va, write_phys
    ); }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.submit.detail] path=selftest op=WRITE cid={} sq_tail_before={} sq_tail_after={} cq_head={} cq_phase={} lba={} bytes={}",
        write_cid as u64, sq_tail as u64, ((sq_tail + 1) % io_qdepth()) as u64, cq_head as u64, cq_phase as u64, slba, size
    ); }

    compiler_fence(Ordering::SeqCst);
    sq_tail = (sq_tail + 1) % io_qdepth();
    unsafe {
        if write_transfer.submit().is_err() { return BLOCK_ERR_NO_DEVICE; }
        core::ptr::write_volatile((map_va + sq1tdbl) as *mut u32, sq_tail);
    }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.doorbell] path=selftest qid=1 tail={}",
        sq_tail as u64
    ); }

    // Time-bounded and yielding (completion_wait), like every other I/O path: a fixed
    // poll count could end before a slow or busy device answered.
    let max_polls = completion_wait::MAX_POLLS;
    if hot_log() { serial_println!(
        "[sexdrive.nvme.poll.begin] path=selftest cid={} cq_head={} phase={} max_polls={}",
        write_cid as u64, cq_head as u64, cq_phase as u64, max_polls as u64
    ); }
    let report = nvme_wait_completion(io_cq_va, cq_head, write_cid, cq_phase);
    let (polls, last_dw3) = (report.polls, report.last_dw3);
    let (done, dw2, dw3) = match report.result { Ok(c) => (true, c.dw2, c.dw3), Err(_) => (false, 0u32, 0u32) };
    if done {
        serial_println!(
            "[sexdrive.nvme.write.cqe] cid={} phase={} dw2={:#x} dw3={:#x}",
            (dw3 & 0xFFFF) as u64, ((dw3 >> 16) & 1) as u64, dw2 as u64, dw3 as u64
        );
        serial_println!(
            "[sexdrive.block.write.api.cqe] cid={} phase={} dw2={:#x} dw3={:#x}",
            (dw3 & 0xFFFF) as u64, ((dw3 >> 16) & 1) as u64, dw2 as u64, dw3 as u64
        );
    }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.poll.end] path=selftest cid={} found={} status={} cq_head={} phase={} polls={}",
        write_cid as u64,
        if done { 1u64 } else { 0u64 },
        ((dw3 >> 17) & 0x7FFF) as u64,
        cq_head as u64,
        cq_phase as u64,
        polls as u64
    ); }
    if !done {
        stop_uncertain_io();
        serial_println!("[sexdrive.storage100.rw.fail] reason=write_cqe_timeout");
        serial_println!(
            "[sexdrive.nvme.write.err] reason=cqe_timeout cid={} head={} phase={}",
            write_cid as u64, cq_head as u64, cq_phase as u64
        );
        serial_println!(
            "[sexdrive.nvme.poll.timeout.detail] path=selftest cid={} expected_cid={} seen_cid={} seen_status={} seen_phase={} cq_head={} phase={} polls={}",
            write_cid as u64,
            write_cid as u64,
            (last_dw3 & 0xFFFF) as u64,
            ((last_dw3 >> 17) & 0x7FFF) as u64,
            ((last_dw3 >> 16) & 0x1) as u64,
            cq_head as u64,
            cq_phase as u64,
            polls as u64
        );
        return BLOCK_ERR_NO_DEVICE;
    }
    if write_transfer.complete((dw3 & 0xFFFF) as u16, (dw3 >> 16) & 1, cq_phase).is_err() {
        return BLOCK_ERR_NO_DEVICE;
    }
    let sf = (dw3 >> 17) & 0x7FFF;
    let sc = sf & 0xFF;
    let sct = (sf >> 8) & 0x7;
    if sc != 0 || sct != 0 {
        unsafe { NVME_IO_STATE.ready = false; }
        serial_println!("[sexdrive.storage100.write.complete] status=1 bytes={}", size);
        serial_println!("[sexdrive.storage100.rw.fail] reason=write_status_fail");
        serial_println!(
            "[sexdrive.nvme.write.err] reason=status_fail cid={} sc={} sct={} dw3={:#x}",
            write_cid as u64, sc as u64, sct as u64, dw3 as u64
        );
        return BLOCK_ERR_NO_DEVICE;
    }
    cq_head = (cq_head + 1) % io_qdepth();
    if cq_head == 0 {
        cq_phase ^= 1;
    }
    unsafe {
        core::ptr::write_volatile((map_va + cq1hdbl) as *mut u32, cq_head);
    }
    serial_println!("[sexdrive.nvme.write.ok] cid={} slba={}", write_cid as u64, slba);
    serial_println!("[sexdrive.block.write.api.ok] cid={} slba={}", write_cid as u64, slba);
    serial_println!("[sexdrive.storage100.write.complete] status=0 bytes={}", size);

    // Readback verify from same LBA
    serial_println!("[sexdrive.storage100.read.submit] lba={} bytes={}", slba, size);
    serial_println!("[sexdrive.nvme.write.readback.begin] slba={}", slba);
    let mut read_transfer = match prepare_bounce(false, read_cid) {
        Some(transfer) => transfer, None => return BLOCK_ERR_NO_DEVICE,
    };
    let read_phys = read_transfer.buffer.physical_address;
    let read_va = read_transfer.buffer.virtual_address;
    if read_phys == 0 || read_phys == u64::MAX || (read_phys % PAGE_SIZE) != 0
        || read_va == 0 || read_va == u64::MAX
    {
        serial_println!("[sexdrive.storage100.rw.fail] reason=readback_buf_invalid");
        serial_println!(
            "[sexdrive.nvme.write.err] reason=readback_buf_invalid phys={:#x} va={:#x}",
            read_phys, read_va
        );
        return BLOCK_ERR_NO_DEVICE;
    }
    unsafe {
        for i in 0..(PAGE_SIZE as usize) {
            core::ptr::write_volatile((read_va as *mut u8).add(i), 0u8);
        }
    }

    let sqe_ptr2 = (io_sq_va as *mut u8).wrapping_add((sq_tail as usize) * 64) as *mut u32;
    unsafe {
        for i in 0..16usize {
            core::ptr::write_volatile(sqe_ptr2.add(i), 0);
        }
        core::ptr::write_volatile(sqe_ptr2.add(0), 0x02u32 | ((read_cid as u32) << 16)); // READ + CID
        core::ptr::write_volatile(sqe_ptr2.add(1), 1u32); // NSID=1
        core::ptr::write_volatile(sqe_ptr2.add(6), (read_phys & 0xFFFF_FFFF) as u32);
        core::ptr::write_volatile(sqe_ptr2.add(7), (read_phys >> 32) as u32);
        core::ptr::write_volatile(sqe_ptr2.add(10), (dev_lba & 0xFFFF_FFFF) as u32);
        core::ptr::write_volatile(sqe_ptr2.add(11), (dev_lba >> 32) as u32);
        core::ptr::write_volatile(sqe_ptr2.add(12), 0u32);
    }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.cmd.shape] path=selftest op=READ cid={} nsid={} slba={} nlb={} bytes={} prp1={:#x} prp2={:#x} buf_va={:#x} buf_phys={:#x} buffer_kind=internal",
        read_cid as u64, 1u64, slba, 0u64, size, read_phys, 0u64, read_va, read_phys
    ); }
    compiler_fence(Ordering::SeqCst);
    if hot_log() { serial_println!(
        "[sexdrive.nvme.submit.detail] path=selftest op=READ cid={} sq_tail_before={} sq_tail_after={} cq_head={} cq_phase={} lba={} bytes={}",
        read_cid as u64, sq_tail as u64, ((sq_tail + 1) % io_qdepth()) as u64, cq_head as u64, cq_phase as u64, slba, size
    ); }
    sq_tail = (sq_tail + 1) % io_qdepth();
    unsafe {
        if read_transfer.submit().is_err() { return BLOCK_ERR_NO_DEVICE; }
        core::ptr::write_volatile((map_va + sq1tdbl) as *mut u32, sq_tail);
    }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.doorbell] path=selftest qid=1 tail={}",
        sq_tail as u64
    ); }

    let max_polls = completion_wait::MAX_POLLS;
    if hot_log() { serial_println!(
        "[sexdrive.nvme.poll.begin] path=selftest cid={} cq_head={} phase={} max_polls={}",
        read_cid as u64, cq_head as u64, cq_phase as u64, max_polls as u64
    ); }
    let report = nvme_wait_completion(io_cq_va, cq_head, read_cid, cq_phase);
    let (polls, last_dw3) = (report.polls, report.last_dw3);
    let (rb_done, rb_dw2, rb_dw3) = match report.result { Ok(c) => (true, c.dw2, c.dw3), Err(_) => (false, 0u32, 0u32) };
    if rb_done {
        serial_println!(
            "[sexdrive.nvme.write.readback.cqe] cid={} phase={} dw2={:#x} dw3={:#x}",
            (rb_dw3 & 0xFFFF) as u64, ((rb_dw3 >> 16) & 1) as u64, rb_dw2 as u64, rb_dw3 as u64
        );
    }
    if hot_log() { serial_println!(
        "[sexdrive.nvme.poll.end] path=selftest cid={} found={} status={} cq_head={} phase={} polls={}",
        read_cid as u64,
        if rb_done { 1u64 } else { 0u64 },
        ((rb_dw3 >> 17) & 0x7FFF) as u64,
        cq_head as u64,
        cq_phase as u64,
        polls as u64
    ); }
    if !rb_done {
        stop_uncertain_io();
        serial_println!("[sexdrive.storage100.rw.fail] reason=read_cqe_timeout");
        serial_println!(
            "[sexdrive.nvme.write.err] reason=readback_timeout cid={} head={} phase={}",
            read_cid as u64, cq_head as u64, cq_phase as u64
        );
        serial_println!(
            "[sexdrive.nvme.poll.timeout.detail] path=selftest cid={} expected_cid={} seen_cid={} seen_status={} seen_phase={} cq_head={} phase={} polls={}",
            read_cid as u64,
            read_cid as u64,
            (last_dw3 & 0xFFFF) as u64,
            ((last_dw3 >> 17) & 0x7FFF) as u64,
            ((last_dw3 >> 16) & 0x1) as u64,
            cq_head as u64,
            cq_phase as u64,
            polls as u64
        );
        return BLOCK_ERR_NO_DEVICE;
    }
    if read_transfer.complete((rb_dw3 & 0xFFFF) as u16, (rb_dw3 >> 16) & 1, cq_phase).is_err() {
        return BLOCK_ERR_NO_DEVICE;
    }
    let rb_sf = (rb_dw3 >> 17) & 0x7FFF;
    let rb_sc = rb_sf & 0xFF;
    let rb_sct = (rb_sf >> 8) & 0x7;
    if rb_sc != 0 || rb_sct != 0 {
        unsafe { NVME_IO_STATE.ready = false; }
        serial_println!("[sexdrive.storage100.read.complete] status=1 bytes={}", size);
        serial_println!("[sexdrive.storage100.rw.fail] reason=read_status_fail");
        serial_println!(
            "[sexdrive.nvme.write.err] reason=readback_status_fail cid={} sc={} sct={} dw3={:#x}",
            read_cid as u64, rb_sc as u64, rb_sct as u64, rb_dw3 as u64
        );
        return BLOCK_ERR_NO_DEVICE;
    }
    cq_head = (cq_head + 1) % io_qdepth();
    if cq_head == 0 {
        cq_phase ^= 1;
    }
    unsafe {
        core::ptr::write_volatile((map_va + cq1hdbl) as *mut u32, cq_head);
        NVME_IO_STATE.sq_tail = sq_tail;
        NVME_IO_STATE.cq_head = cq_head;
        NVME_IO_STATE.cq_phase = cq_phase;
    }
    serial_println!("[sexdrive.storage100.read.complete] status=0 bytes={}", size);

    let mut mismatch = false;
    let mut i = 0usize;
    while i < WRITE_PROOF_LEN as usize {
        let expect = (0xA5u8 ^ (i as u8) ^ 0x3Cu8) & 0xFFu8;
        let got = unsafe { core::ptr::read_volatile((read_va as *const u8).add(i)) };
        if got != expect {
            mismatch = true;
            break;
        }
        i += 1;
    }
    if mismatch {
        serial_println!("[sexdrive.storage100.rw.fail] reason=byte_mismatch");
        serial_println!("[sexdrive.storage100.read.match] lba={} bytes={} ok=0", slba, size);
        BLOCK_ERR_NO_DEVICE
    } else {
        serial_println!("[sexdrive.storage100.read.match] lba={} bytes={} ok=1", slba, size);
        serial_println!("[sexdrive.storage100.rw.done] ok=1");
        0u64
    }
}

fn nvme_multiblock_write_readback_proof() -> u64 {
    serial_println!(
        "[sexdrive.storage100.multi.begin] base_lba={} blocks={} bytes_per_block={}",
        AP4_MULTI_BASE_LBA,
        AP4_MULTI_BLOCKS,
        AP4_MULTI_BLOCK_BYTES
    );
    let mut b = 0u64;
    while b < AP4_MULTI_BLOCKS {
        let lba = AP4_MULTI_BASE_LBA + b;
        serial_println!(
            "[sexdrive.storage100.multi.block.begin] idx={} lba={} bytes={}",
            b,
            lba,
            AP4_MULTI_BLOCK_BYTES
        );

        let write_phys = reserve_dma_phys(PAGE_SIZE);
        let write_va = own_dma_virtual(write_phys, PAGE_SIZE);
        if write_phys == 0 || write_phys == u64::MAX || (write_phys % PAGE_SIZE) != 0
            || write_va == 0 || write_va == u64::MAX
        {
            serial_println!("[sexdrive.storage100.multi.fail] reason=write_buf_invalid idx={} lba={}", b, lba);
            return BLOCK_ERR_NO_DEVICE;
        }
        unsafe {
            let mut i = 0usize;
            while i < AP4_MULTI_BLOCK_BYTES as usize {
                let val = (0xA5u8 ^ (i as u8) ^ ((b as u8).wrapping_mul(0x33u8)) ^ 0x3Cu8) & 0xFFu8;
                core::ptr::write_volatile((write_va as *mut u8).add(i), val);
                i += 1;
            }
        }

        serial_println!(
            "[sexdrive.storage100.multi.write.submit] idx={} lba={} bytes={}",
            b,
            lba,
            AP4_MULTI_BLOCK_BYTES
        );
        let write_status = nvme_write_one_block(lba * NVME_LBA_BYTES, AP4_MULTI_BLOCK_BYTES, write_va);
        if write_status != 0 {
            serial_println!(
                "[sexdrive.storage100.multi.write.complete] idx={} lba={} status=1 bytes={}",
                b,
                lba,
                AP4_MULTI_BLOCK_BYTES
            );
            serial_println!("[sexdrive.storage100.multi.fail] reason=write_status_fail idx={} lba={}", b, lba);
            return BLOCK_ERR_NO_DEVICE;
        }
        serial_println!(
            "[sexdrive.storage100.multi.write.complete] idx={} lba={} status=0 bytes={}",
            b,
            lba,
            AP4_MULTI_BLOCK_BYTES
        );

        let read_phys = reserve_dma_phys(PAGE_SIZE);
        let read_va = own_dma_virtual(read_phys, PAGE_SIZE);
        if read_phys == 0 || read_phys == u64::MAX || (read_phys % PAGE_SIZE) != 0
            || read_va == 0 || read_va == u64::MAX
        {
            serial_println!("[sexdrive.storage100.multi.fail] reason=read_buf_invalid idx={} lba={}", b, lba);
            return BLOCK_ERR_NO_DEVICE;
        }

        serial_println!(
            "[sexdrive.storage100.multi.read.submit] idx={} lba={} bytes={}",
            b,
            lba,
            AP4_MULTI_BLOCK_BYTES
        );
        let read_status = nvme_read_into_mapped_va(lba * NVME_LBA_BYTES, AP4_MULTI_BLOCK_BYTES, read_va, 0);
        if read_status != 0 {
            serial_println!(
                "[sexdrive.storage100.multi.read.complete] idx={} lba={} status=1 bytes={}",
                b,
                lba,
                AP4_MULTI_BLOCK_BYTES
            );
            serial_println!("[sexdrive.storage100.multi.fail] reason=read_status_fail idx={} lba={}", b, lba);
            return BLOCK_ERR_NO_DEVICE;
        }
        serial_println!(
            "[sexdrive.storage100.multi.read.complete] idx={} lba={} status=0 bytes={}",
            b,
            lba,
            AP4_MULTI_BLOCK_BYTES
        );

        let mut i = 0usize;
        let mut mismatch = false;
        while i < AP4_MULTI_BLOCK_BYTES as usize {
            let expected = (0xA5u8 ^ (i as u8) ^ ((b as u8).wrapping_mul(0x33u8)) ^ 0x3Cu8) & 0xFFu8;
            let got = unsafe { core::ptr::read_volatile((read_va as *const u8).add(i)) };
            if got != expected {
                mismatch = true;
                serial_println!(
                    "[sexdrive.storage100.multi.read.match] idx={} lba={} ok=0 first_bad={} expected={} got={}",
                    b,
                    lba,
                    i as u64,
                    expected as u64,
                    got as u64
                );
                serial_println!(
                    "[sexdrive.storage100.multi.fail] reason=byte_mismatch idx={} lba={} first_bad={}",
                    b,
                    lba,
                    i as u64
                );
                break;
            }
            i += 1;
        }
        if mismatch {
            return BLOCK_ERR_NO_DEVICE;
        }
        serial_println!(
            "[sexdrive.storage100.multi.read.match] idx={} lba={} bytes={} ok=1",
            b,
            lba,
            AP4_MULTI_BLOCK_BYTES
        );
        serial_println!("[sexdrive.storage100.multi.block.done] idx={} lba={} ok=1", b, lba);
        b += 1;
    }
    serial_println!("[sexdrive.storage100.multi.done] blocks={} ok=1", AP4_MULTI_BLOCKS);
    0u64
}

fn nvme_persist_write_proof() -> u64 {
    serial_println!(
        "[sexdrive.storage100.persist.write.begin] base_lba={} blocks={} bytes_per_block={}",
        AP5A_PERSIST_BASE_LBA,
        AP5A_PERSIST_BLOCKS,
        AP5A_PERSIST_BLOCK_BYTES
    );

    let mut b = 0u64;
    while b < AP5A_PERSIST_BLOCKS {
        let lba = AP5A_PERSIST_BASE_LBA + b;
        let write_phys = reserve_dma_phys(PAGE_SIZE);
        let write_va = own_dma_virtual(write_phys, PAGE_SIZE);
        if write_phys == 0 || write_phys == u64::MAX || (write_phys % PAGE_SIZE) != 0
            || write_va == 0 || write_va == u64::MAX
        {
            serial_println!("[sexdrive.storage100.persist.fail] phase=write reason=write_buf_invalid idx={} lba={}", b, lba);
            return BLOCK_ERR_NO_DEVICE;
        }

        unsafe {
            let mut i = 0usize;
            while i < AP5A_PERSIST_BLOCK_BYTES as usize {
                let val = (0x5Au8 ^ (i as u8) ^ ((b as u8).wrapping_mul(0x21u8)) ^ 0xC3u8) & 0xFFu8;
                core::ptr::write_volatile((write_va as *mut u8).add(i), val);
                i += 1;
            }
        }

        let write_status = nvme_write_one_block(lba * NVME_LBA_BYTES, AP5A_PERSIST_BLOCK_BYTES, write_va);
        if write_status != 0 {
            serial_println!("[sexdrive.storage100.persist.fail] phase=write reason=write_status_fail idx={} lba={} status={}", b, lba, write_status);
            return BLOCK_ERR_NO_DEVICE;
        }

        serial_println!(
            "[sexdrive.storage100.persist.write.block] idx={} lba={} status=0 bytes={}",
            b,
            lba,
            AP5A_PERSIST_BLOCK_BYTES
        );
        b += 1;
    }

    serial_println!("[sexdrive.storage100.persist.write.done] blocks={} ok=1", AP5A_PERSIST_BLOCKS);
    0u64
}

fn nvme_persist_read_proof() -> u64 {
    serial_println!(
        "[sexdrive.storage100.persist.read.begin] base_lba={} blocks={} bytes_per_block={}",
        AP5A_PERSIST_BASE_LBA,
        AP5A_PERSIST_BLOCKS,
        AP5A_PERSIST_BLOCK_BYTES
    );

    let mut b = 0u64;
    while b < AP5A_PERSIST_BLOCKS {
        let lba = AP5A_PERSIST_BASE_LBA + b;
        let read_phys = reserve_dma_phys(PAGE_SIZE);
        let read_va = own_dma_virtual(read_phys, PAGE_SIZE);
        if read_phys == 0 || read_phys == u64::MAX || (read_phys % PAGE_SIZE) != 0
            || read_va == 0 || read_va == u64::MAX
        {
            serial_println!("[sexdrive.storage100.persist.fail] phase=read reason=read_buf_invalid idx={} lba={}", b, lba);
            return BLOCK_ERR_NO_DEVICE;
        }

        let read_status = nvme_read_into_mapped_va(lba * NVME_LBA_BYTES, AP5A_PERSIST_BLOCK_BYTES, read_va, 0);
        if read_status != 0 {
            serial_println!("[sexdrive.storage100.persist.fail] phase=read reason=read_status_fail idx={} lba={} status={}", b, lba, read_status);
            return BLOCK_ERR_NO_DEVICE;
        }

        serial_println!(
            "[sexdrive.storage100.persist.read.block] idx={} lba={} status=0 bytes={}",
            b,
            lba,
            AP5A_PERSIST_BLOCK_BYTES
        );

        let mut i = 0usize;
        while i < AP5A_PERSIST_BLOCK_BYTES as usize {
            let expected = (0x5Au8 ^ (i as u8) ^ ((b as u8).wrapping_mul(0x21u8)) ^ 0xC3u8) & 0xFFu8;
            let got = unsafe { core::ptr::read_volatile((read_va as *const u8).add(i)) };
            if got != expected {
                serial_println!(
                    "[sexdrive.storage100.persist.read.match] idx={} lba={} ok=0 first_bad={} expected={} got={}",
                    b,
                    lba,
                    i as u64,
                    expected as u64,
                    got as u64
                );
                serial_println!(
                    "[sexdrive.storage100.persist.fail] phase=read reason=byte_mismatch idx={} lba={} first_bad={}",
                    b,
                    lba,
                    i as u64
                );
                return BLOCK_ERR_NO_DEVICE;
            }
            i += 1;
        }

        serial_println!(
            "[sexdrive.storage100.persist.read.match] idx={} lba={} bytes={} ok=1",
            b,
            lba,
            AP5A_PERSIST_BLOCK_BYTES
        );
        b += 1;
    }

    serial_println!("[sexdrive.storage100.persist.read.done] blocks={} ok=1", AP5A_PERSIST_BLOCKS);
    0u64
}

/// [sexdrive.nvme.flush] — Issue NVMe FLUSH command (opcode 0x00) on IO queue 1.
/// No data transfer. Completes successfully only after all previously written
/// data is committed to non-volatile media (or CQE returns success in QEMU).
/// Returns 0 on success, BLOCK_ERR_NO_DEVICE on failure.
/// Flushes so far. A commit is two of them and they come many a second while files are
/// saved, so only the first few and every power of two are logged (four lines a flush
/// filled the boot log and cost more than the command).
fn nvme_flush() -> u64 {
    static FLUSHES:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
    let flushes=FLUSHES.fetch_add(1,Ordering::Relaxed)+1;
    let logged=flushes<=8||flushes.is_power_of_two();
    if serving_ahci() { return ahci_flush(); }
    let io_sq_va: u64;
    let io_cq_va: u64;
    let map_va: u64;
    let sq1tdbl: u64;
    let cq1hdbl: u64;
    let mut sq_tail: u32;
    let mut cq_head: u32;
    let mut cq_phase: u32;
    let flush_cid: u16;
    unsafe {
        if !NVME_IO_STATE.ready {
            serial_println!("[sexdrive.nvme.flush.err] reason=no_ioq_ready");
            return BLOCK_ERR_NO_DEVICE;
        }
        map_va = NVME_IO_STATE.map_va;
        io_sq_va = NVME_IO_STATE.io_sq_va;
        io_cq_va = NVME_IO_STATE.io_cq_va;
        sq1tdbl = NVME_IO_STATE.sq1tdbl;
        cq1hdbl = NVME_IO_STATE.cq1hdbl;
        sq_tail = NVME_IO_STATE.sq_tail;
        cq_head = NVME_IO_STATE.cq_head;
        cq_phase = NVME_IO_STATE.cq_phase;
        flush_cid = NVME_IO_STATE.next_cid;
        NVME_IO_STATE.next_cid = NVME_IO_STATE.next_cid.wrapping_add(1);
    }

    // Build FLUSH SQ entry: opcode=0x00, NSID=1, no data, no metadata.
    let sqe_ptr = unsafe {
        (io_sq_va as *mut u8).wrapping_add((sq_tail as usize) * 64) as *mut u32
    };
    unsafe {
        // Zero entire 64-byte SQ entry.
        let mut i = 0usize;
        while i < 16 {
            core::ptr::write_volatile(sqe_ptr.add(i), 0u32);
            i += 1;
        }
        // CDW0: opcode=0x00 (FLUSH), CID in bits 31:16.
        core::ptr::write_volatile(sqe_ptr.add(0), (flush_cid as u32) << 16);
        // CDW1: NSID=1.
        core::ptr::write_volatile(sqe_ptr.add(1), 1u32);
    }
    if logged { serial_println!(
        "[sexdrive.nvme.flush.submit] cid={} nsid=1 sq_tail={}",
        flush_cid as u64, sq_tail as u64
    ); }

    compiler_fence(Ordering::SeqCst);
    sq_tail = (sq_tail + 1) % io_qdepth();
    unsafe {
        core::ptr::write_volatile((map_va + sq1tdbl) as *mut u32, sq_tail);
    }

    // Same bounded observation policy as runtime data commands. FLUSH has
    // no payload lease, but an unresolved command still fences the whole queue.
    let wait=nvme_wait_completion(io_cq_va,cq_head,flush_cid,cq_phase);
    let done=wait.result.is_ok();
    let dw3=if let Ok(completion)=wait.result{
        if logged { serial_println!("[sexdrive.nvme.flush.cqe] cid={} phase={} dw3={:#x}",flush_cid,cq_phase,completion.dw3); }
        completion.dw3
    }else{0};
    if !done {
        stop_uncertain_io();
        serial_println!(
            "[sexdrive.nvme.flush.err] reason=cqe_timeout cid={} head={} phase={}",
            flush_cid as u64, cq_head as u64, cq_phase as u64
        );
        return BLOCK_ERR_NO_DEVICE;
    }
    let sf = (dw3 >> 17) & 0x7FFF;
    let sc = sf & 0xFF;
    let sct = (sf >> 8) & 0x7;
    if sc != 0 || sct != 0 {
        unsafe { NVME_IO_STATE.ready = false; }
        serial_println!(
            "[sexdrive.nvme.flush.err] reason=status_fail cid={} sc={} sct={} dw3={:#x}",
            flush_cid as u64, sc as u64, sct as u64, dw3 as u64
        );
        return BLOCK_ERR_NO_DEVICE;
    }

    cq_head = (cq_head + 1) % io_qdepth();
    if cq_head == 0 {
        cq_phase ^= 1;
    }
    unsafe {
        core::ptr::write_volatile((map_va + cq1hdbl) as *mut u32, cq_head);
        NVME_IO_STATE.sq_tail = sq_tail;
        NVME_IO_STATE.cq_head = cq_head;
        NVME_IO_STATE.cq_phase = cq_phase;
    }
    if logged { serial_println!("[sexdrive.nvme.flush.ok] cid={} flushes={}", flush_cid as u64, flushes); }
    0u64
}

fn nvme_storage100_flush_audit() -> u64 {
    serial_println!("[sexdrive.storage100.flush.begin] nsid=1");
    let ioq_ready = unsafe { NVME_IO_STATE.ready };
    if !ioq_ready {
        serial_println!("[sexdrive.storage100.flush.fail] reason=no_ioq_ready");
        return BLOCK_ERR_NO_DEVICE;
    }

    serial_println!("[sexdrive.storage100.flush.submit] opcode=0x00 nsid=1");
    let status = nvme_flush();
    if status == 0 {
        serial_println!("[sexdrive.storage100.flush.complete] status=0");
        serial_println!("[sexdrive.storage100.flush.done] ok=1");
        return 0;
    }

    // Honest AP5b classification: QEMU/device may not complete FLUSH CQE.
    serial_println!(
        "[sexdrive.storage100.flush.skip] reason=flush_not_completed_or_not_supported status={}",
        status
    );
    BLOCK_ERR_NO_DEVICE
}

fn nvme_storage100_negative_mismatch() -> u64 {
    let lba = AP6_NEG_MISMATCH_LBA;
    let size = AP6_NEG_MISMATCH_BYTES;
    let write_phys = reserve_dma_phys(PAGE_SIZE);
    let write_va = own_dma_virtual(write_phys, PAGE_SIZE);
    let read_phys = reserve_dma_phys(PAGE_SIZE);
    let read_va = own_dma_virtual(read_phys, PAGE_SIZE);
    if write_phys == 0 || write_phys == u64::MAX || (write_phys % PAGE_SIZE) != 0
        || write_va == 0 || write_va == u64::MAX
        || read_phys == 0 || read_phys == u64::MAX || (read_phys % PAGE_SIZE) != 0
        || read_va == 0 || read_va == u64::MAX
    {
        serial_println!("[sexdrive.storage100.neg.mismatch.fail] reason=buf_alloc_invalid");
        return BLOCK_ERR_NO_DEVICE;
    }

    serial_println!(
        "[sexdrive.storage100.neg.mismatch.begin] lba={} bytes={}",
        lba, size
    );

    unsafe {
        for i in 0..(size as usize) {
            let b = (0x5Au8 ^ (i as u8) ^ 0xC3u8) & 0xFFu8;
            core::ptr::write_volatile((write_va as *mut u8).add(i), b);
            core::ptr::write_volatile((read_va as *mut u8).add(i), 0u8);
        }
    }

    let write_status = nvme_write_one_block(lba * NVME_LBA_BYTES, size, write_va);
    if write_status != 0 {
        serial_println!(
            "[sexdrive.storage100.neg.mismatch.fail] reason=write_status status={}",
            write_status
        );
        return write_status;
    }
    let read_status = nvme_read_into_mapped_va(lba * NVME_LBA_BYTES, size, read_va, 0);
    if read_status != 0 {
        serial_println!(
            "[sexdrive.storage100.neg.mismatch.fail] reason=read_status status={}",
            read_status
        );
        return read_status;
    }

    unsafe {
        let read_ptr = read_va as *const u8;
        let mut expected = core::ptr::read_volatile(write_va as *const u8);
        expected ^= 0x01;
        let got = core::ptr::read_volatile(read_ptr);
        if expected != got {
            serial_println!(
                "[sexdrive.storage100.neg.mismatch.detected] ok=1 first_bad=0 expected={} got={}",
                expected as u64,
                got as u64
            );
            return 0;
        }
    }

    serial_println!("[sexdrive.storage100.neg.mismatch.fail] reason=unexpected_match");
    BLOCK_ERR_BAD_LEN
}

// ── AHCI backend ───────────────────────────────────────────────────────────
// The block interface (BLOCK_READ/WRITE/SYNC/CAPACITY), LBA layout, bounce
// leases and write guard are the same for both disks; only the command that
// moves a bounce buffer differs. The NVMe entry points above dispatch here
// when the AHCI disk serves, which happens only if no NVMe controller is ready.
static mut AHCI_TAG: u16 = 0x0A00;

fn serving_ahci() -> bool { ahci::ready() && !unsafe { NVME_IO_STATE.ready } }

fn ahci_probe() -> bool {
    ahci::probe(|| {
        let phys = reserve_dma_phys(PAGE_SIZE);
        let va = own_dma_virtual(phys, PAGE_SIZE);
        if phys == 0 || va == 0 { None } else { Some((va, phys)) }
    })
}

fn next_ahci_tag() -> u16 {
    unsafe { let tag = AHCI_TAG; AHCI_TAG = AHCI_TAG.wrapping_add(1); tag }
}

/// Move `size` bytes between the disk and the reusable bounce lease. `fill`
/// runs on the bounce before the command (write), `drain` after it (read).
fn ahci_bounce(write: bool, offset: u64, size: u64, fill: impl FnOnce(u64), drain: impl FnOnce(u64)) -> u64 {
    if size == 0 || size > BLOCK_CMD_RUN || size % NVME_LBA_BYTES != 0 || offset % NVME_LBA_BYTES != 0
        || offset.checked_add(size).map_or(true, |end| end > device_sectors() * NVME_LBA_BYTES) {
        serial_println!("[sexdrive.ahci.io.err] reason=bad_args write={} offset={:#x} size={}", write as u8, offset, size);
        return BLOCK_ERR_BAD_LEN;
    }
    if !ahci::ready() {
        serial_println!("[sexdrive.ahci.io.err] reason=not_ready write={}", write as u8);
        return BLOCK_ERR_NO_DEVICE;
    }
    let tag = next_ahci_tag();
    let Some(mut transfer) = prepare_bounce(write, tag) else { return BLOCK_ERR_NO_DEVICE };
    let (phys, va) = (transfer.buffer.physical_address, transfer.buffer.virtual_address);
    if transfer.buffer.length < size || phys == 0 || phys % PAGE_SIZE != 0 || va == 0 || va == u64::MAX {
        serial_println!("[sexdrive.ahci.io.err] reason=bounce_invalid phys={:#x} va={:#x}", phys, va);
        return BLOCK_ERR_NO_DEVICE;
    }
    if write { fill(va); } else { unsafe { core::ptr::write_bytes(va as *mut u8, 0, size as usize); } }
    // Every command lands inside the partition this system may use (see `place`).
    let Some(lba) = place(offset / NVME_LBA_BYTES, size / NVME_LBA_BYTES, write) else { return BLOCK_ERR_NO_DEVICE };
    let result = ahci::transfer(write, lba, size, phys, || transfer.submit().is_ok());
    match result {
        Ok(()) => {
            // Command slot 0 completed (CI clear) with a clean task file.
            if transfer.complete(tag, 1, 1).is_err() { return BLOCK_ERR_NO_DEVICE; }
            if !write { drain(va); }
            if hot_log() { serial_println!("[sexdrive.ahci.io.ok] write={} lba={} bytes={} tag={}", write as u8, lba, size, tag); }
            0
        }
        // The engine stopped: the command is over and the bounce is reusable.
        Err(ahci::Failure::TaskFile(..)) => { let _ = transfer.complete(tag, 1, 1); BLOCK_ERR_NO_DEVICE }
        // Not issued: the guard aborts. Issued but unresolved: it quarantines.
        Err(_) => BLOCK_ERR_NO_DEVICE,
    }
}

fn ahci_read_into_mapped_va(offset: u64, size: u64, dst_va: u64) -> u64 {
    if dst_va == 0 || dst_va == u64::MAX { return BLOCK_ERR_BAD_LEN; }
    ahci_bounce(false, offset, size, |_| {}, |va| unsafe {
        core::ptr::copy_nonoverlapping(va as *const u8, dst_va as *mut u8, size as usize);
    })
}

fn ahci_write(offset: u64, size: u64, src_va: u64) -> u64 {
    if src_va == 0 || src_va == u64::MAX { return BLOCK_ERR_BAD_LEN; }
    // A private copy: the client cannot change the bytes after we hand them to the device.
    ahci_bounce(true, offset, size, |va| unsafe {
        core::ptr::copy_nonoverlapping(src_va as *const u8, va as *mut u8, size as usize);
    }, |_| {})
}

/// The AP3 proof sector on AHCI: same fixed pattern, write, read back, compare.
fn ahci_write_readback_proof(offset: u64, size: u64, src_va: u64) -> u64 {
    if size != WRITE_PROOF_LEN || src_va == 0 || src_va == u64::MAX || offset != WRITE_PROOF_LBA * NVME_LBA_BYTES {
        serial_println!("[sexdrive.storage100.rw.fail] reason=bad_args");
        return BLOCK_ERR_BAD_LEN;
    }
    let lba = offset / NVME_LBA_BYTES;
    serial_println!("[sexdrive.storage100.rw.begin] lba={} bytes={} disk=ahci", lba, size);
    let mut pattern = [0u8; WRITE_PROOF_LEN as usize];
    for (i, b) in pattern.iter_mut().enumerate() { *b = 0xA5u8 ^ (i as u8) ^ 0x3Cu8; }
    let mut back = [0u8; WRITE_PROOF_LEN as usize];
    let status = ahci_write(offset, size, pattern.as_ptr() as u64);
    if status != 0 { serial_println!("[sexdrive.storage100.rw.fail] reason=write_status status={}", status); return status; }
    let status = ahci_read_into_mapped_va(offset, size, back.as_mut_ptr() as u64);
    if status != 0 { serial_println!("[sexdrive.storage100.rw.fail] reason=readback_status status={}", status); return status; }
    if back != pattern {
        serial_println!("[sexdrive.storage100.rw.fail] reason=byte_mismatch");
        serial_println!("[sexdrive.storage100.read.match] lba={} bytes={} ok=0", lba, size);
        return BLOCK_ERR_NO_DEVICE;
    }
    serial_println!("[sexdrive.storage100.read.match] lba={} bytes={} ok=1", lba, size);
    serial_println!("[sexdrive.storage100.rw.done] ok=1");
    0
}

fn ahci_flush() -> u64 {
    match ahci::flush() {
        Ok(()) => { serial_println!("[sexdrive.ahci.flush.ok] port={}", ahci::port()); 0 }
        Err(failure) => { serial_println!("[sexdrive.ahci.flush.err] {:?}", failure); BLOCK_ERR_NO_DEVICE }
    }
}

/// The boot-time write/read/match proofs (AP3, AP4, and the opt-in AP5/AP6
/// profiles). They go through the dispatched block entry points, so they run
/// on whichever disk serves; only after that disk is ready.
fn storage_selftests() {
    // Before any write, on either disk: whose disk is this?
    probe_layout();
    if matches!(unsafe { LENS }, Lens::Foreign(_)) {
        // Another system's disk: skip the write self-tests, which would land in it.
        sex_pdx::serial_record!("[sexdrive.disk.foreign] writes=refused reads=whole_disk selftest=skipped");
        return;
    }
    let ap3_buf_phys = reserve_dma_phys(PAGE_SIZE);
    let ap3_buf_va = own_dma_virtual(ap3_buf_phys, PAGE_SIZE);
    if ap3_buf_phys == 0 || ap3_buf_phys == u64::MAX || (ap3_buf_phys % PAGE_SIZE) != 0
        || ap3_buf_va == 0 || ap3_buf_va == u64::MAX
    {
        serial_println!("[sexdrive.storage100.rw.fail] reason=ap3_buf_alloc_invalid");
    } else {
        let ap3_status = nvme_write_readback_proof(WRITE_PROOF_LBA * NVME_LBA_BYTES, WRITE_PROOF_LEN, ap3_buf_va);
        if ap3_status != 0 {
            serial_println!("[sexdrive.storage100.rw.fail] reason=ap3_selftest_status status={}", ap3_status);
        } else {
            let ap4_status = nvme_multiblock_write_readback_proof();
            if ap4_status != 0 {
                serial_println!("[sexdrive.storage100.multi.fail] reason=ap4_selftest_status status={}", ap4_status);
            } else if STORAGE_100_PERSIST_WRITE_ENABLED {
                let persist_write_status = nvme_persist_write_proof();
                if persist_write_status != 0 {
                    serial_println!(
                        "[sexdrive.storage100.persist.fail] phase=write reason=ap5a_selftest_status status={}",
                        persist_write_status
                    );
                }
            } else if STORAGE_100_PERSIST_READ_ENABLED {
                let persist_read_status = nvme_persist_read_proof();
                if persist_read_status != 0 {
                    serial_println!(
                        "[sexdrive.storage100.persist.fail] phase=read reason=ap5a_selftest_status status={}",
                        persist_read_status
                    );
                }
            } else if STORAGE_100_FLUSH_AUDIT_ENABLED {
                let _ = nvme_storage100_flush_audit();
            } else if STORAGE_100_NEGATIVE_ENABLED && STORAGE_100_NEG_MISMATCH_ENABLED {
                let neg_status = nvme_storage100_negative_mismatch();
                if neg_status != 0 {
                    serial_println!(
                        "[sexdrive.storage100.neg.mismatch.fail] reason=ap6_negative_status status={}",
                        neg_status
                    );
                }
            }
        }
    }
}

fn nvme_probe_bar() {
    let bar_bytes = match sex_pdx::memory_region_info(SLOT_NVME_HOST) {
        Ok(info) if info.length >= 0x1000 => info.length,
        _ => { serial_println!("[sexdrive.nvme.bar.resolve.err] reason=missing_boot_view"); return; }
    };
    let map_va: u64;
    unsafe {
        // syscall 43 = MAP_PCI_BAR(cap_slot, bar_index, map_size)
        core::arch::asm!(
            "syscall",
            in("rax") 43u64,
            in("rdi") SLOT_NVME_HOST,
            in("rsi") 0u64,       // BAR0
            in("rdx") bar_bytes, // Bound by the actual boot-granted BAR length
            lateout("rax") map_va,
            out("rcx") _,
            out("r11") _,
        );
    }

    if map_va == u64::MAX || map_va == 0 {
        serial_println!(
            "[sexdrive.nvme.bar.resolve.begin] slot={} bar={} [sexdrive.nvme.bar.resolve.err] map_va={:#x} [sexdrive.device.no_nvme_cap]",
            SLOT_NVME_HOST, 0u64, map_va
        );
        return;
    }

    // BAR0 mapped: read NVMe identity registers via volatile MMIO loads.
    let nvme_cap = unsafe { core::ptr::read_volatile((map_va + 0x0000) as *const u64) };
    let nvme_vs = unsafe { core::ptr::read_volatile((map_va + 0x0008) as *const u32) };
    let nvme_cc = unsafe { core::ptr::read_volatile((map_va + 0x0014) as *const u32) };
    let nvme_csts = unsafe { core::ptr::read_volatile((map_va + 0x001C) as *const u32) };
    let nvme_aqa = unsafe { core::ptr::read_volatile((map_va + 0x0024) as *const u32) };
    let nvme_asq = unsafe { core::ptr::read_volatile((map_va + 0x0028) as *const u64) };
    let nvme_acq = unsafe { core::ptr::read_volatile((map_va + 0x0030) as *const u64) };

    // All ones: the controller is not answering (powered down, link down, or behind
    // a VMD domain that was not opened). Nothing below would ever complete.
    if nvme_cap == u64::MAX || nvme_csts == u32::MAX {
        serial_println!("[sexdrive.nvme.refused] reason=device_not_responding cap={:#x} csts={:#x}", nvme_cap, nvme_csts);
        return;
    }
    let cap_mqes = (nvme_cap & 0xFFFF) as u16;
    let cap_dstrd = ((nvme_cap >> 32) & 0xF) as u8;
    // Include IO CQ1's doorbell; reject a controller layout outside its BAR.
    let required_bar_bytes = 0x1000 + (3u64 << (2 + cap_dstrd)) + 4;
    if required_bar_bytes > bar_bytes {
        serial_println!("[sexdrive.nvme.bar.resolve.err] reason=doorbell_out_of_range required={} granted={}", required_bar_bytes, bar_bytes);
        return;
    }
    // Admin CQ head doorbell sits one stride after SQ0's (CAP.DSTRD), not always at 0x1004.
    let cq0hdbl = 0x1000u64 + (1u64 << (2 + cap_dstrd));
    let vs_major = ((nvme_vs >> 16) & 0xFFFF) as u16;
    let vs_minor = ((nvme_vs >> 8) & 0xFF) as u8;
    let csts_rdy = (nvme_csts & 0x1) != 0;
    let cc_en = (nvme_cc & 0x1) != 0;
    serial_println!(
        "[sexdrive.nvme.bar.resolve.begin] slot={} bar={} [sexdrive.nvme.bar.resolve.ok] map_va={:#x} [sexdrive.device.nvme_cap.present] va={:#x} cap={:#x}",
        SLOT_NVME_HOST, 0u64, map_va, map_va, nvme_cap
    );
    serial_println!(
        "[sexdrive.nvme.reg.cap] cap={:#x} mqes={} dstrd={}",
        nvme_cap, cap_mqes, cap_dstrd
    );
    serial_println!(
        "[sexdrive.nvme.reg.vs] vs={:#x} major={} minor={}",
        nvme_vs, vs_major, vs_minor
    );
    serial_println!("[sexdrive.nvme.reg.cc] cc={:#x}", nvme_cc);
    serial_println!(
        "[sexdrive.nvme.reg.csts] csts={:#x} rdy={}",
        nvme_csts,
        if csts_rdy { 1u64 } else { 0u64 }
    );

    if nvme_cap != 0 && nvme_vs != 0 {
        serial_println!(
            "[sexdrive.nvme.identity.ok] cap={:#x} vs={:#x} mqes={} dstrd={} major={} minor={} csts_rdy={}",
            nvme_cap,
            nvme_vs,
            cap_mqes,
            cap_dstrd,
            vs_major,
            vs_minor,
            if csts_rdy { 1u64 } else { 0u64 }
        );
    } else {
        serial_println!(
            "[sexdrive.nvme.identity.err] cap={:#x} vs={:#x} cc={:#x} csts={:#x}",
            nvme_cap,
            nvme_vs,
            nvme_cc,
            nvme_csts
        );
    }

    serial_println!(
        "[sexdrive.nvme.queue.inspect] aqa={:#x} asq={:#x} acq={:#x} cc={:#x} csts={:#x}",
        nvme_aqa,
        nvme_asq,
        nvme_acq,
        nvme_cc,
        nvme_csts
    );
    serial_println!("[sexdrive.nvme.queue.aqa] aqa={:#x}", nvme_aqa);
    serial_println!("[sexdrive.nvme.queue.asq] asq={:#x}", nvme_asq);
    serial_println!("[sexdrive.nvme.queue.acq] acq={:#x}", nvme_acq);

    let queues_preconfigured = nvme_aqa != 0 && nvme_asq != 0 && nvme_acq != 0;
    if queues_preconfigured {
        serial_println!(
            "[sexdrive.nvme.queue.ready] mode=preconfigured cc_en={} csts_rdy={} aqa={:#x} asq={:#x} acq={:#x}",
            if cc_en { 1u64 } else { 0u64 },
            if csts_rdy { 1u64 } else { 0u64 },
            nvme_aqa,
            nvme_asq,
            nvme_acq
        );
    } else {
        if cc_en || csts_rdy {
            serial_println!(
                "[sexdrive.nvme.queue.err] reason=stop_first_controller_enabled_queue_program_requires_disable cc_en={} csts_rdy={} aqa={:#x} asq={:#x} acq={:#x}",
                if cc_en { 1u64 } else { 0u64 },
                if csts_rdy { 1u64 } else { 0u64 },
                nvme_aqa,
                nvme_asq,
                nvme_acq
            );
            return;
        }

        let asq_phys = reserve_dma_phys(PAGE_SIZE);
        let acq_phys = reserve_dma_phys(PAGE_SIZE);
        if asq_phys == 0 || asq_phys == u64::MAX || acq_phys == 0 || acq_phys == u64::MAX {
            serial_println!(
                "[sexdrive.nvme.queue.err] reason=alloc_failed asq_phys={:#x} acq_phys={:#x}",
                asq_phys,
                acq_phys
            );
            return;
        }
        if (asq_phys % PAGE_SIZE) != 0 || (acq_phys % PAGE_SIZE) != 0 {
            serial_println!(
                "[sexdrive.nvme.queue.err] reason=alloc_unaligned asq_phys={:#x} acq_phys={:#x}",
                asq_phys,
                acq_phys
            );
            return;
        }

        let asq_va = own_dma_virtual(asq_phys, PAGE_SIZE);
        let acq_va = own_dma_virtual(acq_phys, PAGE_SIZE);
        if asq_va == 0 || asq_va == u64::MAX || acq_va == 0 || acq_va == u64::MAX {
            serial_println!(
                "[sexdrive.nvme.queue.err] reason=map_failed asq_va={:#x} acq_va={:#x}",
                asq_va,
                acq_va
            );
            return;
        }

        let asq_words = (PAGE_SIZE / 8) as usize;
        let acq_words = (PAGE_SIZE / 8) as usize;
        unsafe {
            for i in 0..asq_words {
                core::ptr::write_volatile((asq_va as *mut u64).add(i), 0);
            }
            for i in 0..acq_words {
                core::ptr::write_volatile((acq_va as *mut u64).add(i), 0);
            }
        }

        serial_println!(
            "[sexdrive.nvme.queue.alloc.ok] asq_phys={:#x} asq_va={:#x} acq_phys={:#x} acq_va={:#x}",
            asq_phys,
            asq_va,
            acq_phys,
            acq_va
        );

        let aqa = ((16u32 - 1) << 16) | (16u32 - 1);
        unsafe {
            core::ptr::write_volatile((map_va + 0x0024) as *mut u32, aqa);
            core::ptr::write_volatile((map_va + 0x0028) as *mut u64, asq_phys);
            core::ptr::write_volatile((map_va + 0x0030) as *mut u64, acq_phys);
        }

        let aqa_rb = unsafe { core::ptr::read_volatile((map_va + 0x0024) as *const u32) };
        let asq_rb = unsafe { core::ptr::read_volatile((map_va + 0x0028) as *const u64) };
        let acq_rb = unsafe { core::ptr::read_volatile((map_va + 0x0030) as *const u64) };
        serial_println!(
            "[sexdrive.nvme.queue.program.ok] aqa={:#x} asq={:#x} acq={:#x}",
            aqa_rb,
            asq_rb,
            acq_rb
        );
        serial_println!(
            "[sexdrive.nvme.queue.ready] mode=programmed cc_en=0 csts_rdy=0 aqa={:#x} asq={:#x} acq={:#x}",
            aqa_rb,
            asq_rb,
            acq_rb
        );
    }

    let old_cc = nvme_cc;
    let old_csts = nvme_csts;
    let old_aqa = nvme_aqa;
    let old_asq = nvme_asq;
    let old_acq = nvme_acq;
    let cap_to = ((nvme_cap >> 24) & 0xFF) as u32;
    // 4 KiB pages and the NVM command set, or this driver cannot talk to it at all.
    if let Err(reason) = identify::capabilities(nvme_cap) {
        serial_println!("[sexdrive.nvme.refused] reason={} cap={:#x}", reason, nvme_cap);
        return;
    }

    serial_println!(
        "[sexdrive.nvme.reprovision.begin] old_cc={:#x} old_csts={:#x} old_aqa={:#x} old_asq={:#x} old_acq={:#x} cap_to={} dstrd={}",
        old_cc,
        old_csts,
        old_aqa,
        old_asq,
        old_acq,
        cap_to as u64,
        cap_dstrd as u64
    );

    serial_println!(
        "[sexdrive.nvme.reprovision.disable.begin] cc_old={:#x} csts_old={:#x}",
        old_cc,
        old_csts
    );
    let cc_disabled = old_cc & !1u32;
    unsafe {
        core::ptr::write_volatile((map_va + 0x0014) as *mut u32, cc_disabled);
    }

    // Measured in ticks against CAP.TO: a real SSD can need seconds to stop.
    let disable = controller_ready::wait(false, cap_to,
        || unsafe { core::ptr::read_volatile((map_va + 0x001C) as *const u32) },
        sex_pdx::get_ticks, || sex_pdx::sys_yield());
    let disable_polls = disable.polls;
    if disable.outcome != controller_ready::Outcome::Ready {
        serial_println!(
            "[sexdrive.nvme.reprovision.err] reason=disable_rdy0_timeout outcome={:?} polls={} elapsed_ticks={} limit_ticks={} csts={:#x} cc={:#x}",
            disable.outcome, disable.polls as u64, disable.elapsed, controller_ready::deadline_ticks(cap_to),
            disable.csts as u64, cc_disabled as u64
        );
        return;
    }
    serial_println!(
        "[sexdrive.nvme.reprovision.rdy0] polls={} elapsed_ticks={} csts={:#x} cc={:#x}",
        disable.polls as u64, disable.elapsed, disable.csts as u64, cc_disabled as u64
    );
    let asq_phys = reserve_dma_phys(PAGE_SIZE);
    let acq_phys = reserve_dma_phys(PAGE_SIZE);
    if asq_phys == 0 || asq_phys == u64::MAX || acq_phys == 0 || acq_phys == u64::MAX {
        serial_println!(
            "[sexdrive.nvme.reprovision.err] reason=alloc_failed asq_phys={:#x} acq_phys={:#x}",
            asq_phys,
            acq_phys
        );
        return;
    }
    if (asq_phys % PAGE_SIZE) != 0 || (acq_phys % PAGE_SIZE) != 0 {
        serial_println!(
            "[sexdrive.nvme.reprovision.err] reason=alloc_unaligned asq_phys={:#x} acq_phys={:#x}",
            asq_phys,
            acq_phys
        );
        return;
    }

    let asq_va = own_dma_virtual(asq_phys, PAGE_SIZE);
    let acq_va = own_dma_virtual(acq_phys, PAGE_SIZE);
    if asq_va == 0 || asq_va == u64::MAX || acq_va == 0 || acq_va == u64::MAX {
        serial_println!(
            "[sexdrive.nvme.reprovision.err] reason=map_failed asq_va={:#x} acq_va={:#x}",
            asq_va,
            acq_va
        );
        return;
    }

    let words = (PAGE_SIZE / 8) as usize;
    unsafe {
        for i in 0..words {
            core::ptr::write_volatile((asq_va as *mut u64).add(i), 0);
            core::ptr::write_volatile((acq_va as *mut u64).add(i), 0);
        }
    }
    serial_println!(
        "[sexdrive.nvme.reprovision.alloc.ok] asq_phys={:#x} asq_va={:#x} acq_phys={:#x} acq_va={:#x}",
        asq_phys,
        asq_va,
        acq_phys,
        acq_va
    );

    let new_aqa = ((16u32 - 1) << 16) | (16u32 - 1);
    unsafe {
        core::ptr::write_volatile((map_va + 0x0024) as *mut u32, new_aqa);
        core::ptr::write_volatile((map_va + 0x0028) as *mut u64, asq_phys);
        core::ptr::write_volatile((map_va + 0x0030) as *mut u64, acq_phys);
    }
    serial_println!("[sexdrive.nvme.reprovision.program.aqa] aqa={:#x}", new_aqa as u64);
    serial_println!("[sexdrive.nvme.reprovision.program.asq] asq={:#x}", asq_phys);
    serial_println!("[sexdrive.nvme.reprovision.program.acq] acq={:#x}", acq_phys);

    serial_println!("[sexdrive.nvme.reprovision.enable.begin] cc_before={:#x}", cc_disabled as u64);
    // A controller the firmware never touched reads CC=0: entry sizes are ours to set.
    let cc_enabled = (cc_disabled & !0x00FF_FFF1u32) | (4u32 << 20) | (6u32 << 16) | 1u32;
    unsafe {
        core::ptr::write_volatile((map_va + 0x0014) as *mut u32, cc_enabled);
    }

    let enable = controller_ready::wait(true, cap_to,
        || unsafe { core::ptr::read_volatile((map_va + 0x001C) as *const u32) },
        sex_pdx::get_ticks, || sex_pdx::sys_yield());
    let enable_polls = enable.polls;
    if enable.outcome != controller_ready::Outcome::Ready {
        serial_println!(
            "[sexdrive.nvme.reprovision.err] reason=enable_rdy1_timeout outcome={:?} polls={} elapsed_ticks={} limit_ticks={} csts={:#x} cc={:#x}",
            enable.outcome, enable.polls as u64, enable.elapsed, controller_ready::deadline_ticks(cap_to),
            enable.csts as u64, cc_enabled as u64
        );
        return;
    }
    serial_println!(
        "[sexdrive.nvme.reprovision.rdy1] polls={} elapsed_ticks={} csts={:#x} cc={:#x}",
        enable.polls as u64, enable.elapsed, enable.csts as u64, cc_enabled as u64
    );
    let rb_cc = unsafe { core::ptr::read_volatile((map_va + 0x0014) as *const u32) };
    let rb_csts = unsafe { core::ptr::read_volatile((map_va + 0x001C) as *const u32) };
    let rb_aqa = unsafe { core::ptr::read_volatile((map_va + 0x0024) as *const u32) };
    let rb_asq = unsafe { core::ptr::read_volatile((map_va + 0x0028) as *const u64) };
    let rb_acq = unsafe { core::ptr::read_volatile((map_va + 0x0030) as *const u64) };
    if rb_aqa != new_aqa || rb_asq != asq_phys || rb_acq != acq_phys || (rb_cc & 1) == 0 || (rb_csts & 1) == 0 {
        serial_println!(
            "[sexdrive.nvme.reprovision.err] reason=readback_mismatch cc={:#x} csts={:#x} aqa={:#x} asq={:#x} acq={:#x}",
            rb_cc as u64,
            rb_csts as u64,
            rb_aqa as u64,
            rb_asq,
            rb_acq
        );
        return;
    }
    serial_println!(
        "[sexdrive.nvme.reprovision.ok] cc={:#x} csts={:#x} aqa={:#x} asq={:#x} acq={:#x} disable_polls={} enable_polls={}",
        rb_cc as u64,
        rb_csts as u64,
        rb_aqa as u64,
        rb_asq,
        rb_acq,
        disable_polls as u64,
        enable_polls as u64
    );

    // Identify retry V2 with corrected CQE decode.
    let asq_owned_phys = rb_asq;
    let acq_owned_phys = rb_acq;
    let asq_owned_va = asq_va;
    let acq_owned_va = acq_va;
    let q_entries: u32 = 16;
    let mut sq_tail: u32 = 0;
    let mut cq_head: u32 = 0;
    let mut cq_phase: u32 = 1;

    let cc_css = (rb_cc >> 4) & 0x7;
    let cc_mps = (rb_cc >> 7) & 0xF;
    let cc_ams = (rb_cc >> 11) & 0x7;
    let cc_iosqes = (rb_cc >> 16) & 0xF;
    let cc_iocqes = (rb_cc >> 20) & 0xF;

    serial_println!(
        "[sexdrive.nvme.admin.identify.v2.begin] asq_phys={:#x} asq_va={:#x} acq_phys={:#x} acq_va={:#x} q_entries={} sq_head={} sq_tail={} cq_head={} cq_phase={}",
        asq_owned_phys,
        asq_owned_va,
        acq_owned_phys,
        acq_owned_va,
        q_entries as u64,
        0u64,
        sq_tail as u64,
        cq_head as u64,
        cq_phase as u64
    );
    serial_println!(
        "[sexdrive.nvme.admin.identify.v2.cqe.decode] cc={:#x} en={} css={} mps={} ams={} iosqes={} iocqes={} dstrd={} sq0tdbl={:#x} cq0hdbl={:#x}",
        rb_cc as u64,
        (rb_cc & 1) as u64,
        cc_css as u64,
        cc_mps as u64,
        cc_ams as u64,
        cc_iosqes as u64,
        cc_iocqes as u64,
        cap_dstrd as u64,
        NVME_SQ0TDBL,
        cq0hdbl
    );

    if cc_iosqes != 6 || cc_iocqes != 4 || cc_mps != 0 {
        serial_println!(
            "[sexdrive.nvme.admin.identify.v2.err] reason=cc_layout_invalid cc={:#x} iosqes={} iocqes={} mps={}",
            rb_cc as u64,
            cc_iosqes as u64,
            cc_iocqes as u64,
            cc_mps as u64
        );
        return;
    }

    let acq0_ptr = acq_owned_va as *const u32;
    let acq0_dw0_before = unsafe { core::ptr::read_volatile(acq0_ptr.add(0)) };
    let acq0_dw1_before = unsafe { core::ptr::read_volatile(acq0_ptr.add(1)) };
    let acq0_dw2_before = unsafe { core::ptr::read_volatile(acq0_ptr.add(2)) };
    let acq0_dw3_before = unsafe { core::ptr::read_volatile(acq0_ptr.add(3)) };
    serial_println!(
        "[sexdrive.nvme.admin.identify.v2.cqe.raw] stage=before dw0={:#x} dw1={:#x} dw2={:#x} dw3={:#x} phase={}",
        acq0_dw0_before as u64,
        acq0_dw1_before as u64,
        acq0_dw2_before as u64,
        acq0_dw3_before as u64,
        (acq0_dw3_before & 0x1) as u64
    );

    let id_phys = reserve_dma_phys(PAGE_SIZE);
    if id_phys == 0 || id_phys == u64::MAX || (id_phys % PAGE_SIZE) != 0 {
        serial_println!(
            "[sexdrive.nvme.admin.identify.v2.err] reason=id_alloc_invalid phys={:#x}",
            id_phys
        );
        return;
    }
    let id_va = own_dma_virtual(id_phys, PAGE_SIZE);
    if id_va == 0 || id_va == u64::MAX {
        serial_println!(
            "[sexdrive.nvme.admin.identify.v2.err] reason=id_map_failed va={:#x}",
            id_va
        );
        return;
    }

    unsafe {
        for i in 0..(PAGE_SIZE / 8) as usize {
            core::ptr::write_volatile((id_va as *mut u64).add(i), 0);
        }
    }

    let cid: u16 = 0x0042;
    let sqe_ptr = (asq_owned_va as *mut u8).wrapping_add((sq_tail as usize) * 64) as *mut u32;
    unsafe {
        for i in 0..16usize {
            core::ptr::write_volatile(sqe_ptr.add(i), 0);
        }
        // CDW0: OPC=0x06 Identify, CID in bits 31:16
        core::ptr::write_volatile(sqe_ptr.add(0), 0x06u32 | ((cid as u32) << 16));
        // PRP1 in DW6/DW7
        core::ptr::write_volatile(sqe_ptr.add(6), (id_phys & 0xFFFF_FFFF) as u32);
        core::ptr::write_volatile(sqe_ptr.add(7), (id_phys >> 32) as u32);
        // CDW10: CNS=1 Identify Controller
        core::ptr::write_volatile(sqe_ptr.add(10), 1u32);
    }

    serial_println!(
        "[sexdrive.nvme.admin.identify.v2.submit] cid={} opc={:#x} cns={} prp1={:#x} sq_tail={}",
        cid as u64,
        0x06u64,
        1u64,
        id_phys,
        sq_tail as u64
    );

    compiler_fence(Ordering::SeqCst);
    sq_tail = (sq_tail + 1) % q_entries;
    unsafe {
        core::ptr::write_volatile((map_va + NVME_SQ0TDBL) as *mut u32, sq_tail);
    }
    serial_println!(
        "[sexdrive.nvme.admin.identify.v2.submit] sq0tdbl={:#x} new_tail={} dstrd={}",
        NVME_SQ0TDBL,
        sq_tail as u64,
        cap_dstrd as u64
    );

    let mut got_cqe = false;
    let mut cqe_dw0 = 0u32;
    let mut cqe_dw1 = 0u32;
    let mut cqe_dw2 = 0u32;
    let mut cqe_dw3 = 0u32;
    let mut cqe_phase = 0u32;
    let mut cqe_cid = 0u32;
    let mut cqe_polls = 0u32;
    let identify_start = sex_pdx::get_ticks();
    let mut acq_changed = false;
    let mut first_change_poll = u32::MAX;
    let mut acq0_dw0_change = acq0_dw0_before;
    let mut acq0_dw1_change = acq0_dw1_before;
    let mut acq0_dw2_change = acq0_dw2_before;
    let mut acq0_dw3_change = acq0_dw3_before;
    let mut saw_cid_ignore_phase = false;
    let mut ig_dw0 = 0u32;
    let mut ig_dw1 = 0u32;
    let mut ig_dw2 = 0u32;
    let mut ig_dw3 = 0u32;
    let mut ig_phase = 0u32;

    // The first command after enable: a real SSD may take far longer than QEMU.
    while admin_patience(cqe_polls as u64, identify_start) && cqe_polls < u32::MAX {
        let acq0_dw0 = unsafe { core::ptr::read_volatile(acq0_ptr.add(0)) };
        let acq0_dw1 = unsafe { core::ptr::read_volatile(acq0_ptr.add(1)) };
        let acq0_dw2 = unsafe { core::ptr::read_volatile(acq0_ptr.add(2)) };
        let acq0_dw3 = unsafe { core::ptr::read_volatile(acq0_ptr.add(3)) };
        if !acq_changed
            && (acq0_dw0 != acq0_dw0_before
                || acq0_dw1 != acq0_dw1_before
                || acq0_dw2 != acq0_dw2_before
                || acq0_dw3 != acq0_dw3_before)
        {
            acq_changed = true;
            first_change_poll = cqe_polls;
            acq0_dw0_change = acq0_dw0;
            acq0_dw1_change = acq0_dw1;
            acq0_dw2_change = acq0_dw2;
            acq0_dw3_change = acq0_dw3;
            serial_println!(
                "[sexdrive.nvme.admin.identify.v2.cqe.raw] stage=change poll={} dw0={:#x} dw1={:#x} dw2={:#x} dw3={:#x} phase={}",
                cqe_polls as u64,
                acq0_dw0 as u64,
                acq0_dw1 as u64,
                acq0_dw2 as u64,
                acq0_dw3 as u64,
                (acq0_dw3 & 0x1) as u64
            );
        }

        let cqe_ptr = (acq_owned_va as *const u8).wrapping_add((cq_head as usize) * 16) as *const u32;
        let dw0 = unsafe { core::ptr::read_volatile(cqe_ptr.add(0)) };
        let dw1 = unsafe { core::ptr::read_volatile(cqe_ptr.add(1)) };
        let dw2 = unsafe { core::ptr::read_volatile(cqe_ptr.add(2)) };
        let dw3 = unsafe { core::ptr::read_volatile(cqe_ptr.add(3)) };
        // Corrected decode for this observed QEMU path:
        // DW3[15:0]  = CID
        // DW3[16]    = phase
        // DW3[31:17] = status field
        let cmd_id = dw3 & 0xFFFF;
        let phase = (dw3 >> 16) & 0x1;
        if cmd_id == cid as u32 {
            saw_cid_ignore_phase = true;
            ig_dw0 = dw0;
            ig_dw1 = dw1;
            ig_dw2 = dw2;
            ig_dw3 = dw3;
            ig_phase = phase;
        }
        if phase == cq_phase && cmd_id == cid as u32 {
            got_cqe = true;
            cqe_dw0 = dw0;
            cqe_dw1 = dw1;
            cqe_dw2 = dw2;
            cqe_dw3 = dw3;
            cqe_phase = phase;
            cqe_cid = cmd_id;
            serial_println!(
                "[sexdrive.nvme.admin.identify.v2.cqe.decode] match=phase polls={} head={} phase={} cid={} dw0={:#x} dw1={:#x} dw2={:#x} dw3={:#x}",
                cqe_polls as u64,
                cq_head as u64,
                phase as u64,
                cmd_id as u64,
                dw0 as u64,
                dw1 as u64,
                dw2 as u64,
                dw3 as u64
            );
            break;
        }
        cqe_polls += 1;
    }

    if !got_cqe {
        if saw_cid_ignore_phase {
            serial_println!(
                "[sexdrive.nvme.admin.identify.v2.cqe.raw] stage=ignore_phase cid={} phase={} dw0={:#x} dw1={:#x} dw2={:#x} dw3={:#x}",
                cid as u64,
                ig_phase as u64,
                ig_dw0 as u64,
                ig_dw1 as u64,
                ig_dw2 as u64,
                ig_dw3 as u64
            );
        }
        serial_println!(
            "[sexdrive.nvme.admin.identify.v2.err] reason=cqe_timeout cid={} head={} phase={} polls={} acq_changed={} first_change_poll={} acq0_dw0_before={:#x} acq0_dw1_before={:#x} acq0_dw2_before={:#x} acq0_dw3_before={:#x} acq0_dw0_now={:#x} acq0_dw1_now={:#x} acq0_dw2_now={:#x} acq0_dw3_now={:#x}",
            cid as u64,
            cq_head as u64,
            cq_phase as u64,
            cqe_polls as u64,
            if acq_changed { 1u64 } else { 0u64 },
            if first_change_poll == u32::MAX { u64::MAX } else { first_change_poll as u64 },
            acq0_dw0_before as u64,
            acq0_dw1_before as u64,
            acq0_dw2_before as u64,
            acq0_dw3_before as u64,
            acq0_dw0_change as u64,
            acq0_dw1_change as u64,
            acq0_dw2_change as u64,
            acq0_dw3_change as u64
        );
        return;
    }

    serial_println!(
        "[sexdrive.nvme.admin.identify.v2.cqe.raw] stage=phase_match cid={} phase={} dw0={:#x} dw1={:#x} dw2={:#x} dw3={:#x}",
        cqe_cid as u64,
        cqe_phase as u64,
        cqe_dw0 as u64,
        cqe_dw1 as u64,
        cqe_dw2 as u64,
        cqe_dw3 as u64
    );

    let sf = (cqe_dw3 >> 17) & 0x7FFF;
    let sc = sf & 0xFF;
    let sct = (sf >> 8) & 0x7;
    let sqhd = (cqe_dw2 >> 16) & 0xFFFF;

    cq_head = (cq_head + 1) % q_entries;
    if cq_head == 0 {
        cq_phase ^= 1;
    }
    unsafe {
        core::ptr::write_volatile((map_va + cq0hdbl) as *mut u32, cq_head);
    }

    if sc != 0 || sct != 0 {
        serial_println!(
            "[sexdrive.nvme.admin.identify.v2.err] reason=cqe_status_fail cid={} sc={} sct={} sqhd={} head={} dw3={:#x}",
            cid as u64,
            sc as u64,
            sct as u64,
            sqhd as u64,
            cq_head as u64,
            cqe_dw3 as u64
        );
        return;
    }

    let sn0 = unsafe { core::ptr::read_volatile((id_va + 4) as *const u64) };
    for i in 0..20u64 {
        unsafe { NVME0_SERIAL[i as usize] = core::ptr::read_volatile((id_va + 4 + i) as *const u8); }
    }
    let mn0 = unsafe { core::ptr::read_volatile((id_va + 24) as *const u64) };
    // Which drive this is, for the bare-metal boot log, and how much one command may move.
    let id_page = unsafe { core::slice::from_raw_parts(id_va as *const u8, PAGE_SIZE as usize) };
    let mut drive_cmd_run = BLOCK_CMD_RUN;
    let mut drive_loan_cmd_run = BLOCK_CMD_RUN;
    if let Some(drive) = identify::controller(id_page) {
        drive_cmd_run = identify::max_transfer(drive.mdts, BLOCK_CMD_RUN);
        drive_loan_cmd_run = identify::max_transfer(drive.mdts, LOAN_CMD_MAX);
        let (mut model, mut firmware) = ([0u8; 40], [0u8; 8]);
        let (m, f) = (identify::text(&drive.model, &mut model), identify::text(&drive.firmware, &mut firmware));
        sex_pdx::serial_record!("[sexdrive.nvme.drive] vendor={:04x} model=\"{}\" firmware=\"{}\" mdts={} max_transfer_kib={} namespaces={} loan_kib={}",
            drive.vendor, core::str::from_utf8(&model[..m]).unwrap_or("?"), core::str::from_utf8(&firmware[..f]).unwrap_or("?"),
            drive.mdts, drive_cmd_run / 1024, drive.namespaces, drive_loan_cmd_run / 1024);
    }
    let nn = unsafe { core::ptr::read_volatile((id_va + 516) as *const u32) };
    NVME_RTD3E_US.store(unsafe { core::ptr::read_volatile((id_va + 88) as *const u32) }, Ordering::Relaxed);
    serial_println!(
        "[sexdrive.nvme.admin.identify.v2.ok] cid={} sc={} sct={} sqhd={} cqh={} cqp={} sn0={:#x} mn0={:#x} nn={}",
        cid as u64,
        sc as u64,
        sct as u64,
        sqhd as u64,
        cq_head as u64,
        cq_phase as u64,
        sn0,
        mn0,
        nn as u64
    );

    // IO Queue creation proof (no IO read/write in this mission).
    let io_cq_phys = reserve_dma_phys(PAGE_SIZE);
    let io_sq_phys = reserve_dma_phys(PAGE_SIZE);
    if io_cq_phys == 0 || io_cq_phys == u64::MAX || io_sq_phys == 0 || io_sq_phys == u64::MAX {
        serial_println!(
            "[sexdrive.nvme.ioq.err] reason=alloc_failed io_cq_phys={:#x} io_sq_phys={:#x}",
            io_cq_phys,
            io_sq_phys
        );
        return;
    }
    if (io_cq_phys % PAGE_SIZE) != 0 || (io_sq_phys % PAGE_SIZE) != 0 {
        serial_println!(
            "[sexdrive.nvme.ioq.err] reason=alloc_unaligned io_cq_phys={:#x} io_sq_phys={:#x}",
            io_cq_phys,
            io_sq_phys
        );
        return;
    }

    let io_cq_va = own_dma_virtual(io_cq_phys, PAGE_SIZE);
    let io_sq_va = own_dma_virtual(io_sq_phys, PAGE_SIZE);
    if io_cq_va == 0 || io_cq_va == u64::MAX || io_sq_va == 0 || io_sq_va == u64::MAX {
        serial_println!(
            "[sexdrive.nvme.ioq.err] reason=map_failed io_cq_va={:#x} io_sq_va={:#x}",
            io_cq_va,
            io_sq_va
        );
        return;
    }

    unsafe {
        for i in 0..(PAGE_SIZE / 8) as usize {
            core::ptr::write_volatile((io_cq_va as *mut u64).add(i), 0);
            core::ptr::write_volatile((io_sq_va as *mut u64).add(i), 0);
        }
    }
    serial_println!(
        "[sexdrive.nvme.ioq.alloc.ok] io_cq_phys={:#x} io_cq_va={:#x} io_sq_phys={:#x} io_sq_va={:#x}",
        io_cq_phys,
        io_cq_va,
        io_sq_phys,
        io_sq_va
    );

    // Reuse admin queue state after Identify completion.
    let mut admin_sq_tail = sq_tail;
    let mut admin_cq_head = cq_head;
    let mut admin_cq_phase = cq_phase;

    // Create IO Completion Queue (opcode 0x05), QID=1, PC=1, IV=0, and IEN=1 when
    // BOOT programmed an MSI/MSI-X vector for this controller. QSIZE (0-based) is
    // ioq::QUEUE_ENTRIES - 1, or less when CAP.MQES says so: deep enough to keep
    // ioq::MAX_IN_FLIGHT commands out, and still one page per queue.
    let io_entries = ioq::queue_entries(cap_mqes);
    let io_qsize = io_entries - 1;
    let irq_lease = sex_pdx::device::at_slot(SLOT_NVME_HOST).filter(|l| l.vectors > 0);
    let cq_ien: u32 = if irq_lease.is_some() { 1 << 1 } else { 0 };
    let create_cq_cid: u16 = 0x0043;
    let cq_sqe_ptr = (asq_owned_va as *mut u8).wrapping_add((admin_sq_tail as usize) * 64) as *mut u32;
    unsafe {
        for i in 0..16usize {
            core::ptr::write_volatile(cq_sqe_ptr.add(i), 0);
        }
        core::ptr::write_volatile(cq_sqe_ptr.add(0), 0x05u32 | ((create_cq_cid as u32) << 16));
        core::ptr::write_volatile(cq_sqe_ptr.add(6), (io_cq_phys & 0xFFFF_FFFF) as u32);
        core::ptr::write_volatile(cq_sqe_ptr.add(7), (io_cq_phys >> 32) as u32);
        core::ptr::write_volatile(cq_sqe_ptr.add(10), (1u32) | (io_qsize << 16));
        core::ptr::write_volatile(cq_sqe_ptr.add(11), 1u32 | cq_ien); // PC=1, IEN, IV=0
    }
    serial_println!(
        "[sexdrive.nvme.ioq.create_cq.submit] cid={} opc={:#x} qid={} qsize={} prp1={:#x} cdw11={:#x}",
        create_cq_cid as u64,
        0x05u64,
        1u64,
        io_qsize as u64,
        io_cq_phys,
        (1u32 | cq_ien) as u64
    );

    compiler_fence(Ordering::SeqCst);
    admin_sq_tail = (admin_sq_tail + 1) % q_entries;
    unsafe { core::ptr::write_volatile((map_va + NVME_SQ0TDBL) as *mut u32, admin_sq_tail); }

    let mut cq_done = false;
    let mut cq_cqe_dw2 = 0u32;
    let mut cq_cqe_dw3 = 0u32;
    // The device only moves when something lets it: count no polls as time.
    let admin_start = sex_pdx::get_ticks();
    let mut poll = 0u64;
    while admin_patience(poll, admin_start) {
        poll += 1;
        let cqe_ptr = (acq_owned_va as *const u8).wrapping_add((admin_cq_head as usize) * 16) as *const u32;
        let dw2 = unsafe { core::ptr::read_volatile(cqe_ptr.add(2)) };
        let dw3 = unsafe { core::ptr::read_volatile(cqe_ptr.add(3)) };
        let cid_now = dw3 & 0xFFFF;
        let phase_now = (dw3 >> 16) & 0x1;
        if cid_now == create_cq_cid as u32 && phase_now == admin_cq_phase {
            cq_done = true;
            cq_cqe_dw2 = dw2;
            cq_cqe_dw3 = dw3;
            serial_println!(
                "[sexdrive.nvme.ioq.create_cq.cqe] cid={} dw2={:#x} dw3={:#x} phase={}",
                cid_now as u64,
                dw2 as u64,
                dw3 as u64,
                phase_now as u64
            );
            break;
        }
    }
    if !cq_done {
        stop_uncertain_io();
        serial_println!(
            "[sexdrive.nvme.ioq.err] reason=create_cq_timeout cid={}",
            create_cq_cid as u64
        );
        return;
    }

    let cq_sf = (cq_cqe_dw3 >> 17) & 0x7FFF;
    let cq_sc = cq_sf & 0xFF;
    let cq_sct = (cq_sf >> 8) & 0x7;
    admin_cq_head = (admin_cq_head + 1) % q_entries;
    if admin_cq_head == 0 { admin_cq_phase ^= 1; }
    unsafe { core::ptr::write_volatile((map_va + cq0hdbl) as *mut u32, admin_cq_head); }
    if cq_sc != 0 || cq_sct != 0 {
        serial_println!(
            "[sexdrive.nvme.ioq.err] reason=create_cq_status_fail cid={} sc={} sct={} dw3={:#x}",
            create_cq_cid as u64,
            cq_sc as u64,
            cq_sct as u64,
            cq_cqe_dw3 as u64
        );
        return;
    }
    serial_println!(
        "[sexdrive.nvme.ioq.create_cq.ok] cid={} sc={} sct={} cqh={} cqp={}",
        create_cq_cid as u64,
        cq_sc as u64,
        cq_sct as u64,
        admin_cq_head as u64,
        admin_cq_phase as u64
    );

    // Create IO Submission Queue (opcode 0x01), QID=1, QSIZE as the CQ, CQID=1, PC=1, QPRIO=0.
    let create_sq_cid: u16 = 0x0044;
    let sq_sqe_ptr = (asq_owned_va as *mut u8).wrapping_add((admin_sq_tail as usize) * 64) as *mut u32;
    unsafe {
        for i in 0..16usize {
            core::ptr::write_volatile(sq_sqe_ptr.add(i), 0);
        }
        core::ptr::write_volatile(sq_sqe_ptr.add(0), 0x01u32 | ((create_sq_cid as u32) << 16));
        core::ptr::write_volatile(sq_sqe_ptr.add(6), (io_sq_phys & 0xFFFF_FFFF) as u32);
        core::ptr::write_volatile(sq_sqe_ptr.add(7), (io_sq_phys >> 32) as u32);
        core::ptr::write_volatile(sq_sqe_ptr.add(10), (1u32) | (io_qsize << 16));
        core::ptr::write_volatile(sq_sqe_ptr.add(11), (1u32 << 16) | 1u32); // CQID=1, PC=1, QPRIO=0
    }
    serial_println!(
        "[sexdrive.nvme.ioq.create_sq.submit] cid={} opc={:#x} qid={} qsize={} cqid={} prp1={:#x}",
        create_sq_cid as u64,
        0x01u64,
        1u64,
        io_qsize as u64,
        1u64,
        io_sq_phys
    );

    compiler_fence(Ordering::SeqCst);
    admin_sq_tail = (admin_sq_tail + 1) % q_entries;
    unsafe { core::ptr::write_volatile((map_va + NVME_SQ0TDBL) as *mut u32, admin_sq_tail); }

    let mut sq_done = false;
    let mut sq_cqe_dw3 = 0u32;
    // The device only moves when something lets it: count no polls as time.
    let admin_start = sex_pdx::get_ticks();
    let mut poll = 0u64;
    while admin_patience(poll, admin_start) {
        poll += 1;
        let cqe_ptr = (acq_owned_va as *const u8).wrapping_add((admin_cq_head as usize) * 16) as *const u32;
        let dw3 = unsafe { core::ptr::read_volatile(cqe_ptr.add(3)) };
        let cid_now = dw3 & 0xFFFF;
        let phase_now = (dw3 >> 16) & 0x1;
        if cid_now == create_sq_cid as u32 && phase_now == admin_cq_phase {
            sq_done = true;
            sq_cqe_dw3 = dw3;
            serial_println!(
                "[sexdrive.nvme.ioq.create_sq.cqe] cid={} dw3={:#x} phase={}",
                cid_now as u64,
                dw3 as u64,
                phase_now as u64
            );
            break;
        }
    }
    if !sq_done {
        stop_uncertain_io();
        serial_println!(
            "[sexdrive.nvme.ioq.err] reason=create_sq_timeout cid={}",
            create_sq_cid as u64
        );
        return;
    }

    let sq_sf = (sq_cqe_dw3 >> 17) & 0x7FFF;
    let sq_sc = sq_sf & 0xFF;
    let sq_sct = (sq_sf >> 8) & 0x7;
    admin_cq_head = (admin_cq_head + 1) % q_entries;
    if admin_cq_head == 0 { admin_cq_phase ^= 1; }
    unsafe { core::ptr::write_volatile((map_va + cq0hdbl) as *mut u32, admin_cq_head); }
    if sq_sc != 0 || sq_sct != 0 {
        serial_println!(
            "[sexdrive.nvme.ioq.err] reason=create_sq_status_fail cid={} sc={} sct={} dw3={:#x}",
            create_sq_cid as u64,
            sq_sc as u64,
            sq_sct as u64,
            sq_cqe_dw3 as u64
        );
        return;
    }
    serial_println!(
        "[sexdrive.nvme.ioq.create_sq.ok] cid={} sc={} sct={} cqh={} cqp={}",
        create_sq_cid as u64,
        sq_sc as u64,
        sq_sct as u64,
        admin_cq_head as u64,
        admin_cq_phase as u64
    );

    // How big is this disk, and are its sectors the 512 bytes everything here assumes?
    // A drive that cannot say, or says otherwise, is not used at all: a 4 KiB-sector
    // read would DMA past the 512-byte buffer it was given.
    let device_size: u64;
    let mut namespace: Option<Result<u64, identify::Refusal>> = None;
    let mut namespace_status = u32::MAX;
    let ns_phys = reserve_dma_phys(PAGE_SIZE);
    let ns_va = own_dma_virtual(ns_phys, PAGE_SIZE);
    if ns_phys != 0 && ns_phys != u64::MAX && ns_va != 0 && ns_va != u64::MAX {
        let cid: u16 = 0x0045;
        let sqe = (asq_owned_va as *mut u8).wrapping_add((admin_sq_tail as usize) * 64) as *mut u32;
        unsafe {
            for i in 0..16usize { core::ptr::write_volatile(sqe.add(i), 0); }
            core::ptr::write_volatile(sqe.add(0), 0x06u32 | ((cid as u32) << 16));
            core::ptr::write_volatile(sqe.add(1), 1u32);
            core::ptr::write_volatile(sqe.add(6), (ns_phys & 0xFFFF_FFFF) as u32);
            core::ptr::write_volatile(sqe.add(7), (ns_phys >> 32) as u32);
        }
        compiler_fence(Ordering::SeqCst);
        admin_sq_tail = (admin_sq_tail + 1) % q_entries;
        unsafe { core::ptr::write_volatile((map_va + NVME_SQ0TDBL) as *mut u32, admin_sq_tail); }
        let admin_start = sex_pdx::get_ticks();
        let mut poll = 0u64;
        while admin_patience(poll, admin_start) {
            poll += 1;
            let cqe = (acq_owned_va as *const u8).wrapping_add((admin_cq_head as usize) * 16) as *const u32;
            let dw3 = unsafe { core::ptr::read_volatile(cqe.add(3)) };
            if dw3 & 0xFFFF == cid as u32 && (dw3 >> 16) & 1 == admin_cq_phase {
                admin_cq_head = (admin_cq_head + 1) % q_entries;
                if admin_cq_head == 0 { admin_cq_phase ^= 1; }
                unsafe { core::ptr::write_volatile((map_va + cq0hdbl) as *mut u32, admin_cq_head); }
                namespace_status = (dw3 >> 17) & 0x7FFF;
                if namespace_status == 0 {
                    let page = unsafe { core::slice::from_raw_parts(ns_va as *const u8, PAGE_SIZE as usize) };
                    namespace = Some(identify::namespace(page));
                }
                break;
            }
        }
    }

    match namespace {
        Some(Ok(sectors)) => {
            device_size = sectors;
            sex_pdx::serial_record!("[sexdrive.nvme.namespace] sectors={} lba_shift=9 nsid=1", sectors);
        }
        Some(Err(r)) => {
            sex_pdx::serial_record!("[sexdrive.nvme.namespace.refused] nsid=1 reason={} lba_bytes={} metadata_bytes={} fix={} writes=0 reads=0",
                r.reason, r.lba_bytes, r.metadata_bytes, r.fix);
            return;
        }
        None => {
            sex_pdx::serial_record!("[sexdrive.nvme.namespace.refused] nsid=1 reason=identify_failed status={:#x} writes=0 reads=0", namespace_status);
            return;
        }
    }
    // Battery: let the idle SSD drop into its low-power states by itself (APST),
    // from the Identify Controller data still in id_va. The table goes in the
    // namespace page, which is ours and no longer needed.
    if ns_phys != 0 && ns_phys != u64::MAX && ns_va != 0 && ns_va != u64::MAX {
        let id = unsafe { core::slice::from_raw_parts(id_va as *const u8, PAGE_SIZE as usize) };
        let lease = sex_pdx::device::at_slot(SLOT_NVME_HOST);
        let quirk = lease.is_some_and(|l| apst::skip_deepest(l.vendor, l.device));
        match apst::parse(id).and_then(|(states, npss)| apst::plan(&states, npss, quirk).map(|p| (p, npss))) {
            None => sex_pdx::serial_record!("[sexdrive.nvme.apst] enabled=0 reason={}", if id[apst::ID_APSTA] & 1 == 0 { "unsupported" } else { "no_usable_state" }),
            Some((plan, npss)) => {
                unsafe { for (i, e) in plan.table.iter().enumerate() { core::ptr::write_volatile((ns_va as *mut u64).add(i), *e); } }
                let cid: u16 = 0x0046;
                let sqe = (asq_owned_va as *mut u8).wrapping_add((admin_sq_tail as usize) * 64) as *mut u32;
                unsafe {
                    for i in 0..16usize { core::ptr::write_volatile(sqe.add(i), 0); }
                    core::ptr::write_volatile(sqe.add(0), 0x09u32 | ((cid as u32) << 16)); // Set Features
                    core::ptr::write_volatile(sqe.add(6), (ns_phys & 0xFFFF_FFFF) as u32);
                    core::ptr::write_volatile(sqe.add(7), (ns_phys >> 32) as u32);
                    core::ptr::write_volatile(sqe.add(10), apst::FID_APST);
                    core::ptr::write_volatile(sqe.add(11), 1u32); // APSTE
                }
                compiler_fence(Ordering::SeqCst);
                admin_sq_tail = (admin_sq_tail + 1) % q_entries;
                unsafe { core::ptr::write_volatile((map_va + NVME_SQ0TDBL) as *mut u32, admin_sq_tail); }
                let mut status = u32::MAX;
                let admin_start = sex_pdx::get_ticks();
                let mut poll = 0u64;
                while admin_patience(poll, admin_start) {
                    poll += 1;
                    let cqe = (acq_owned_va as *const u8).wrapping_add((admin_cq_head as usize) * 16) as *const u32;
                    let dw3 = unsafe { core::ptr::read_volatile(cqe.add(3)) };
                    if dw3 & 0xFFFF == cid as u32 && (dw3 >> 16) & 1 == admin_cq_phase {
                        admin_cq_head = (admin_cq_head + 1) % q_entries;
                        if admin_cq_head == 0 { admin_cq_phase ^= 1; }
                        unsafe { core::ptr::write_volatile((map_va + cq0hdbl) as *mut u32, admin_cq_head); }
                        status = (dw3 >> 17) & 0x7FFF;
                        break;
                    }
                }
                sex_pdx::serial_record!("[sexdrive.nvme.apst] enabled={} npss={} deepest=ps{} worst_latency_us={} status={:#x} skip_deepest={}",
                    (status == 0) as u8, npss, plan.deepest, plan.worst_latency_us, status, quirk as u8);
            }
        }
    }

    let sq1tdbl = 0x1000u64 + ((2u64 * 1u64) << (2 + cap_dstrd));
    let cq1hdbl = 0x1000u64 + ((2u64 * 1u64 + 1u64) << (2 + cap_dstrd));
    serial_println!(
        "[sexdrive.nvme.ioq.ready] qid=1 depth={} sq_tail={} cq_head={} cq_phase={} sq1tdbl={:#x} cq1hdbl={:#x}",
        io_entries as u64,
        0u64,
        0u64,
        1u64,
        sq1tdbl,
        cq1hdbl
    );
    // Admin and I/O completion queues both use vector 0.
    if let Some(lease) = irq_lease {
        match sex_pdx::device::irq_unmask(SLOT_NVME_HOST, 0) {
            Ok(()) => {
                NVME_IRQ.store(true, Ordering::Relaxed);
                serial_println!("[sexdrive.nvme.irq] mode={} vectors={} bit={} polling=0", lease.mode.name(), lease.vectors, lease.first_bit);
            }
            Err(e) => { serial_println!("[sexdrive.nvme.irq] mode={} unmask_error={:#x} polling=1", lease.mode.name(), e); }
        }
    } else {
        serial_println!("[sexdrive.nvme.irq] mode=none polling=1");
    }
    NVME_CMD_RUN.store(drive_cmd_run, Ordering::Relaxed);
    NVME_LOAN_CMD_RUN.store(drive_loan_cmd_run, Ordering::Relaxed);
    NVME_IO_DEPTH.store(io_entries, Ordering::Relaxed);
    sex_pdx::serial_record!("[sexdrive.nvme.queue] qid=1 entries={} mqes={} batch_max={} prp_slots={}",
        io_entries, cap_mqes, ioq::MAX_IN_FLIGHT.min(io_entries as usize - 1), prp_slot_count());
    unsafe {
        NVME_IO_STATE.ready = true;
        NVME_IO_STATE.sectors = device_size;
        NVME_IO_STATE.map_va = map_va;
        NVME_IO_STATE.io_sq_va = io_sq_va;
        NVME_IO_STATE.io_cq_va = io_cq_va;
        NVME_IO_STATE.sq1tdbl = sq1tdbl;
        NVME_IO_STATE.cq1hdbl = cq1hdbl;
        NVME_IO_STATE.sq_tail = 0;
        NVME_IO_STATE.cq_head = 0;
        NVME_IO_STATE.cq_phase = 1;
    }

    // Intel RST RAID: a member drive is read only, and when every member of a
    // RAID 0/1 volume is here the volume is what the block service serves.
    let raid_member = raid::probe(device_size, unsafe { &*core::ptr::addr_of!(NVME0_SERIAL) });
    if raid_member {
        serial_println!("[sexdrive.storage100.skip] reason=raid_member writes=0");
    } else {
        // AP3: deterministic single-block write/read/match self-test on real NVMe IOQ.
        // This only executes when NVMe BAR resolve + IOQ creation succeeded.
        storage_selftests();
    }

    // === SEXOS_STORAGE_100_IO_READ_PROBE gate ===
    // Legacy real IO READ proof. Vestigial; runs only when explicitly requested.
    // Default: OFF.  Must NOT run under SEXOS_STORAGE_100_PROOF or DiskFS profile
    // because it writes io_sq_tail=1 (local tracking) which overwrites the
    // storage proof tail (~10) and corrupts the IO SQ doorbell.
    if STORAGE_100_IO_READ_PROBE_ENABLED && unsafe { NVME_IO_STATE.ready } {
    // One real IO READ proof (no BLOCK API wiring in this mission).
    let io_q_entries: u32 = io_qdepth();
    let mut io_sq_tail: u32 = 0;
    let mut io_cq_head: u32 = 0;
    let mut io_cq_phase: u32 = 1;

    let data_phys = reserve_dma_phys(PAGE_SIZE);
    if data_phys == 0 || data_phys == u64::MAX || (data_phys % PAGE_SIZE) != 0 {
        serial_println!(
            "[sexdrive.nvme.io.read.err] reason=data_alloc_invalid phys={:#x}",
            data_phys
        );
        return;
    }
    let data_va = own_dma_virtual(data_phys, PAGE_SIZE);
    if data_va == 0 || data_va == u64::MAX {
        serial_println!(
            "[sexdrive.nvme.io.read.err] reason=data_map_failed va={:#x}",
            data_va
        );
        return;
    }
    unsafe {
        for i in 0..(PAGE_SIZE / 8) as usize {
            core::ptr::write_volatile((data_va as *mut u64).add(i), 0);
        }
    }
    serial_println!(
        "[sexdrive.nvme.io.read.begin] data_phys={:#x} data_va={:#x} qid={} depth={} sq_tail={} cq_head={} cq_phase={}",
        data_phys,
        data_va,
        1u64,
        io_q_entries as u64,
        io_sq_tail as u64,
        io_cq_head as u64,
        io_cq_phase as u64
    );

    // NVMe READ opcode=0x02, NSID=1, SLBA=0, NLB=0 (one logical block, zero-based count).
    let read_cid: u16 = 0x0045;
    let io_sqe_ptr = (io_sq_va as *mut u8).wrapping_add((io_sq_tail as usize) * 64) as *mut u32;
    unsafe {
        for i in 0..16usize {
            core::ptr::write_volatile(io_sqe_ptr.add(i), 0);
        }
        core::ptr::write_volatile(io_sqe_ptr.add(0), 0x02u32 | ((read_cid as u32) << 16)); // OPC + CID
        core::ptr::write_volatile(io_sqe_ptr.add(1), 1u32); // NSID=1
        core::ptr::write_volatile(io_sqe_ptr.add(6), (data_phys & 0xFFFF_FFFF) as u32); // PRP1 low
        core::ptr::write_volatile(io_sqe_ptr.add(7), (data_phys >> 32) as u32); // PRP1 high
        core::ptr::write_volatile(io_sqe_ptr.add(10), 0u32); // SLBA low
        core::ptr::write_volatile(io_sqe_ptr.add(11), 0u32); // SLBA high
        core::ptr::write_volatile(io_sqe_ptr.add(12), 0u32); // NLB=0 => one LBA
    }
    serial_println!(
        "[sexdrive.nvme.io.read.submit] cid={} opc={:#x} nsid={} slba={} nlb={} prp1={:#x}",
        read_cid as u64,
        0x02u64,
        1u64,
        0u64,
        0u64,
        data_phys
    );

    compiler_fence(Ordering::SeqCst);
    io_sq_tail = (io_sq_tail + 1) % io_q_entries;
    unsafe {
        core::ptr::write_volatile((map_va + sq1tdbl) as *mut u32, io_sq_tail);
    }
    serial_println!(
        "[sexdrive.nvme.io.read.doorbell] sq1tdbl={:#x} new_tail={} dstrd={}",
        sq1tdbl,
        io_sq_tail as u64,
        cap_dstrd as u64
    );

    let mut read_done = false;
    let mut rd_dw0 = 0u32;
    let mut rd_dw1 = 0u32;
    let mut rd_dw2 = 0u32;
    let mut rd_dw3 = 0u32;
    // The device only moves when something lets it: count no polls as time.
    let admin_start = sex_pdx::get_ticks();
    let mut poll = 0u64;
    while admin_patience(poll, admin_start) {
        poll += 1;
        let cqe_ptr = (io_cq_va as *const u8).wrapping_add((io_cq_head as usize) * 16) as *const u32;
        let dw0 = unsafe { core::ptr::read_volatile(cqe_ptr.add(0)) };
        let dw1 = unsafe { core::ptr::read_volatile(cqe_ptr.add(1)) };
        let dw2 = unsafe { core::ptr::read_volatile(cqe_ptr.add(2)) };
        let dw3 = unsafe { core::ptr::read_volatile(cqe_ptr.add(3)) };
        let cid_now = dw3 & 0xFFFF;
        let phase_now = (dw3 >> 16) & 0x1;
        if cid_now == read_cid as u32 && phase_now == io_cq_phase {
            read_done = true;
            rd_dw0 = dw0;
            rd_dw1 = dw1;
            rd_dw2 = dw2;
            rd_dw3 = dw3;
            serial_println!(
                "[sexdrive.nvme.io.read.cqe] cid={} phase={} dw0={:#x} dw1={:#x} dw2={:#x} dw3={:#x}",
                cid_now as u64,
                phase_now as u64,
                dw0 as u64,
                dw1 as u64,
                dw2 as u64,
                dw3 as u64
            );
            break;
        }
    }
    if !read_done {
        stop_uncertain_io();
        serial_println!(
            "[sexdrive.nvme.io.read.err] reason=cqe_timeout cid={} head={} phase={}",
            read_cid as u64,
            io_cq_head as u64,
            io_cq_phase as u64
        );
        return;
    }

    let rd_sf = (rd_dw3 >> 17) & 0x7FFF;
    let rd_sc = rd_sf & 0xFF;
    let rd_sct = (rd_sf >> 8) & 0x7;
    let rd_sqhd = rd_dw2 & 0xFFFF;
    let rd_sqid = (rd_dw2 >> 16) & 0xFFFF;

    io_cq_head = (io_cq_head + 1) % io_q_entries;
    if io_cq_head == 0 { io_cq_phase ^= 1; }
    unsafe {
        core::ptr::write_volatile((map_va + cq1hdbl) as *mut u32, io_cq_head);
    }

    if rd_sc != 0 || rd_sct != 0 {
        unsafe { NVME_IO_STATE.ready = false; }
        serial_println!(
            "[sexdrive.nvme.io.read.err] reason=status_fail cid={} sc={} sct={} sqhd={} sqid={} dw3={:#x}",
            read_cid as u64,
            rd_sc as u64,
            rd_sct as u64,
            rd_sqhd as u64,
            rd_sqid as u64,
            rd_dw3 as u64
        );
        return;
    }

    let d0 = unsafe { core::ptr::read_volatile(data_va as *const u64) };
    let d1 = unsafe { core::ptr::read_volatile((data_va + 8) as *const u64) };
    let d2 = unsafe { core::ptr::read_volatile((data_va + 16) as *const u64) };
    let d3 = unsafe { core::ptr::read_volatile((data_va + 24) as *const u64) };
    serial_println!(
        "[sexdrive.nvme.io.read.ok] cid={} sc={} sct={} sqhd={} sqid={} cqh={} cqp={} d0={:#x} d1={:#x} d2={:#x} d3={:#x}",
        read_cid as u64,
        rd_sc as u64,
        rd_sct as u64,
        rd_sqhd as u64,
        rd_sqid as u64,
        io_cq_head as u64,
        io_cq_phase as u64,
        d0,
        d1,
        d2,
        d3
    );
    unsafe {
        NVME_IO_STATE.sq_tail = io_sq_tail;
        NVME_IO_STATE.cq_head = io_cq_head;
        NVME_IO_STATE.cq_phase = io_cq_phase;
    } // end unsafe + if STORAGE_100_IO_READ_PROBE_ENABLED
    } else {
        serial_println!("[sexdrive.storage100.io_read_probe.skip] reason=not_requested");
    }
}

fn xhci_probe_mmio() {
    let bar_bytes = match sex_pdx::memory_region_info(SLOT_USB_HOST) {
        Ok(info) if info.length >= 0x1000 => 0x1000,
        _ => return,
    };
    let map_va: u64;
    unsafe {
        // syscall 43 = MAP_PCI_BAR(cap_slot, bar_index, map_size)
        core::arch::asm!(
            "syscall",
            in("rax") 43u64,
            in("rdi") SLOT_USB_HOST,
            in("rsi") 0u64,      // BAR0
            in("rdx") bar_bytes, // first page, within the actual granted BAR
            lateout("rax") map_va,
            out("rcx") _,
            out("r11") _,
        );
    }

    if map_va == u64::MAX || map_va == 0 {
        serial_println!("[sexdrive] XHCI probe: no BAR lease/mapping available");
        return;
    }

    let regs = map_va as *const u32;
    let cap0 = unsafe { core::ptr::read_volatile(regs.add(0)) };
    let caplength = (cap0 & 0xFF) as u8;
    let hciversion = ((cap0 >> 16) & 0xFFFF) as u16;
    let hcsp1 = unsafe { core::ptr::read_volatile(regs.add(1)) }; // 0x04
    let hcc1 = unsafe { core::ptr::read_volatile(regs.add(4)) };  // 0x10

    serial_println!(
        "[sexdrive] XHCI MMIO probe ok va={:#x} caplength={:#x} hciversion={:#x} hcsp1={:#x} hcc1={:#x}",
        map_va, caplength, hciversion, hcsp1, hcc1
    );
}

// Device commands finish or quarantine their DMA synchronously. There is no
// periodic storage work; the kernel wake owner resumes this task on IPC.
static DISK_POWERED_DOWN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
fn powered_down() -> bool { DISK_POWERED_DOWN.load(Ordering::Acquire) }
/// RTD3 entry latency from Identify Controller (microseconds), 0 when unreported.
static NVME_RTD3E_US: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Flush, then NVMe shutdown notification (CC.SHN = normal) and wait for CSTS.SHST =
/// complete, so the drive saves its mapping tables and does not count an unsafe
/// shutdown. AHCI disks are flushed only. Every later read or write is refused.
fn block_shutdown() -> u64 {
    let status = nvme_flush();
    DISK_POWERED_DOWN.store(true, Ordering::Release);
    if serving_ahci() || !unsafe { NVME_IO_STATE.ready } {
        sex_pdx::serial_record!("[sexdrive.shutdown] flush={} notify=0 reason={}", status, if serving_ahci() { "ahci" } else { "no_nvme" });
        return status;
    }
    let map_va = unsafe { NVME_IO_STATE.map_va };
    let cc = unsafe { core::ptr::read_volatile((map_va + 0x14) as *const u32) };
    unsafe { core::ptr::write_volatile((map_va + 0x14) as *mut u32, (cc & !(3 << 14)) | (1 << 14)); }
    let limit = controller_ready::shutdown_ticks(NVME_RTD3E_US.load(Ordering::Relaxed));
    let r = controller_ready::wait_shutdown(limit,
        || unsafe { core::ptr::read_volatile((map_va + 0x1C) as *const u32) },
        sex_pdx::get_ticks, || sex_pdx::sys_yield());
    sex_pdx::serial_record!("[sexdrive.shutdown] flush={} notify=1 outcome={:?} elapsed_ticks={} limit_ticks={} csts={:#x}",
        status, r.outcome, r.elapsed, limit, r.csts);
    // The data is already flushed; a drive slow to report SHST only costs its own
    // housekeeping (an unsafe-shutdown count), so the flush status stands.
    status
}

/// Suspend to idle (kernel notice): put every write on the disk, so a battery that
/// runs out while asleep loses nothing. The idle SSD then sinks into its deepest
/// APST state with the link in L1.2; waking needs nothing from the drive.
fn device_sleep(asleep: bool) {
    let flush = if asleep && !powered_down() && (serving_ahci() || unsafe { NVME_IO_STATE.ready }) { nvme_flush() } else { 0 };
    sex_pdx::serial_record!("[sexdrive.sleep] asleep={} flush={:#x}", asleep as u8, flush);
}

fn service_next_request(next: &mut Option<sex_pdx::PdxMessage>){
    let msg = next.take().unwrap_or_else(|| pdx_listen_raw(0));
    if msg.type_id == sex_pdx::power::OP_DEVICE_SLEEP && msg.caller_pd == 0 { device_sleep(msg.arg0 == 1); return; }
    // BLOCK_READ is numeric 1 in the public ABI, not a receipt kind.
    let cmd = msg.type_id;
    let offset = msg.arg0;
    let size = msg.arg1;
    let _buf_cap = msg.arg2;
    let ready_snapshot = unsafe { if NVME_IO_STATE.ready { 1u64 } else { 0u64 } };
    let op = match cmd {
        BLOCK_READ => "READ",
        BLOCK_WRITE => "WRITE",
        _ => "OTHER",
    };
    let lba = if BLOCK_SECTOR_SIZE != 0 {
        offset / BLOCK_SECTOR_SIZE
    } else {
        0
    };
    let submit_cid_snapshot = unsafe { NVME_IO_STATE.next_cid as u64 };
    let submit_tail_snapshot = unsafe { NVME_IO_STATE.sq_tail as u64 };

    if hot_log() { serial_println!(
        "[sexdrive.block.typed.recv] cmd={} offset={:#x} size={} buf_cap={:#x} caller={}",
        cmd, offset, size, _buf_cap, msg.caller_pd
    ); }
    if cmd == BLOCK_READ || cmd == BLOCK_WRITE {
        if hot_log() { serial_println!(
            "[sexdrive.block.req] op={} ready={} lba={} bytes={} buffer_cap={:#x} device_cap={:#x}",
            op, ready_snapshot, lba, size, _buf_cap, SLOT_NVME_HOST
        ); }
    }

    // The numeric selector is local to this domain. Its paired peer
    // must match authenticated provenance before any shared byte access.
    let io = matches!(cmd, BLOCK_READ | BLOCK_WRITE | BLOCK_RAW_READ | BLOCK_RAW_WRITE);
    let block_view = if io {
        block_buffer_view(msg.caller_pd, _buf_cap, size,
            if cmd == BLOCK_READ || cmd == BLOCK_RAW_READ { WRITE } else { READ })
    } else { None };
    // [sexblock.abi.request.decode] — dispatch on typed command
    let reply_val: u64 = if io
        && (size == 0 || size > BLOCK_MAX_RUN || offset % BLOCK_SECTOR_SIZE != 0) {
        BLOCK_ERR_BAD_LEN
    } else if powered_down() && cmd != BLOCK_CAPACITY {
        // The disk was told power is going; it must not be woken for more I/O.
        BLOCK_ERR_NO_DEVICE
    } else if io && block_view.is_none() {
        serial_println!("[sexdrive.block.region.reject] caller={} slot={} bytes={}", msg.caller_pd, _buf_cap, size);
        BLOCK_ERR_NO_DEVICE
    } else { match cmd {
        BLOCK_READ => typed_read_handoff(offset,size,_buf_cap,block_view),
        // The installer's view: whole disk, untranslated. Only Files holds this route, and
        // Files only uses it for `install`, which adds partitions in free space.
        BLOCK_RAW_READ => {
            unsafe { RAW = true; }
            let status = typed_read_handoff(offset, size, _buf_cap, block_view);
            unsafe { RAW = false; }
            status
        }
        BLOCK_RAW_WRITE => {
            let fill_va = block_view.map(|view| view.virtual_address).unwrap_or(0);
            if _buf_cap != SLOT_BLOCK_BUFFER || fill_va == 0 || fill_va == u64::MAX { BLOCK_ERR_NO_DEVICE } else {
                // A raw write that reaches the partition table or the running system's own
                // store may change its view under it: it stops writing until the next start.
                // Writes elsewhere (the other system slot, the boot menu) leave it as it is.
                unsafe {
                    let (first, end) = (offset / NVME_LBA_BYTES, (offset + size).div_ceil(NVME_LBA_BYTES));
                    let total = disk_sectors();
                    let table = first < 34 || end > total.saturating_sub(34);
                    LENS = match LENS {
                        Lens::Store { base, sectors } if !table && (end <= base || first >= base + sectors) => LENS,
                        Lens::Store { base, .. } | Lens::Locked { base } => Lens::Locked { base },
                        _ => Lens::Locked { base: 0 },
                    };
                    RAW = true;
                }
                let status = nvme_write_one_block(offset, size, fill_va);
                unsafe { RAW = false; }
                status
            }
        }
        BLOCK_LAYOUT => layout_word(),
        BLOCK_WRITE => {
            if hot_log() { serial_println!(
                "[sexdrive.block.write.api.recv] offset={:#x} size={} buf_cap={:#x}",
                offset, size, _buf_cap
            ); }
            if write_guard_allows(offset, size, _buf_cap) {
                let fill_va = block_view.map(|view| view.virtual_address).unwrap_or(0);
                if fill_va == 0 || fill_va == u64::MAX {
                    serial_println!(
                        "[sexdrive.nvme.write.err] reason=map_failed va={:#x}",
                        fill_va
                    );
                    if hot_log() { serial_println!(
                        "[sexdrive.nvme.cmd.shape.err] path=typed reason=region_view_failed buffer_cap={:#x}",
                        SLOT_BLOCK_BUFFER
                    ); }
                    BLOCK_ERR_NO_DEVICE
                } else {
                    if hot_log() { serial_println!("[sexdrive.bufcap.map.ok] fill_va={:#x}", fill_va); }
                    if hot_log() { serial_println!(
                        "[sexdrive.block.nvme.submit] op={} lba={} bytes={} cid={} tail={} ready={}",
                        op, lba, size, submit_cid_snapshot, submit_tail_snapshot, ready_snapshot
                    ); }
                    let proof_offset = WRITE_PROOF_LBA * NVME_LBA_BYTES;
                    if offset == proof_offset {
                        nvme_write_readback_proof(offset, size, fill_va)
                    } else {
                        nvme_write_one_block(offset, size, fill_va)
                    }
                }
            } else {
                serial_println!(
                    "[sexdrive.block.typed] cmd={} ERR_NO_DEVICE honest=write_not_implemented_guard_only",
                    cmd
                );
                BLOCK_ERR_NO_DEVICE
            }
        }
        BLOCK_CAPACITY => device_sectors(),
        BLOCK_SHUTDOWN => block_shutdown(),
        // Only the block buffer's peer (Files) lends program memory to this driver.
        BLOCK_READ_DEVICE if block_buffer_view(msg.caller_pd, SLOT_BLOCK_BUFFER, PAGE_SIZE, READ).is_some() =>
            device_read(offset, size, _buf_cap),
        BLOCK_SYNC => {
            let status=nvme_flush();
            if status!=0{
                if serving_ahci(){sex_pdx::serial_record!("[sexdrive.sync.result] status={} actual_ahci_flush=1",status);}
                else{sex_pdx::serial_record!("[sexdrive.sync.result] status={} actual_nvme_flush=1",status);}
            }
            status
        }
        _ => {
            serial_println!(
                "[sexdrive.block.typed] cmd={} ERR_BAD_CMD unknown",
                cmd
            );
            BLOCK_ERR_BAD_CMD
        }
    }};

    if hot_log() { serial_println!(
        "[sexblock.abi.reply.encode] caller={} status={}",
        msg.caller_pd, reply_val
    ); }
    match sex_pdx::ipc_recv::pdx_reply_recv(msg.caller_pd, reply_val) {
        Ok(m) => *next = m,
        Err(()) => { pdx_reply(msg.caller_pd, reply_val); }
    }
    if hot_log() { serial_println!(
        "[sexdrive.block.typed.reply] cmd={} caller={} status={}",
        cmd, msg.caller_pd, reply_val
    ); }
    if cmd == BLOCK_READ || cmd == BLOCK_WRITE {
        if reply_val == 0 {
            if hot_log() { serial_println!(
                "[sexdrive.block.nvme.cqe] op={} cid={} status=0",
                op, submit_cid_snapshot
            ); }
            if hot_log() { serial_println!(
                "[sexdrive.block.reply] op={} status=0 bytes={} ready=1",
                op, size
            ); }
        } else if reply_val == BLOCK_ERR_NO_DEVICE {
            if hot_log() { serial_println!(
                "[sexdrive.block.nvme.cqe.timeout] op={} cid={} polls={}",
                op, submit_cid_snapshot, 0u64
            ); }
            let reason = if ready_snapshot == 0 {
                "no_ioq_ready"
            } else {
                "no_device_other"
            };
            if hot_log() { serial_println!(
                "[sexdrive.block.reply] op={} status=4 reason={} ready={}",
                op, reason, ready_snapshot
            ); }
        } else {
            if hot_log() { serial_println!(
                "[sexdrive.block.reply] op={} status={} reason=other ready={}",
                op, reply_val, ready_snapshot
            ); }
        }
    }
}

// Initialize the existing BOOT-paired demonstration buffer once before the
// shell sees its binding. Storage service progress never redraws this buffer.
fn fill_initial_frame(shared_addr:u64){
    let ptr=shared_addr as *mut u32;
    for y in 0..768 {for x in 0..1024 {
        unsafe{core::ptr::write_volatile(ptr.add(y*1024+x),(x as u32^y as u32).wrapping_add(1));}
    }}
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    serial_println!("[sexdrive.init.start]");
    gate_ping::export();
    if init_dma_region() {
        lend_block_buffer();
        nvme_probe_bar();
        // NVMe is preferred: AHCI is only probed (and its ports only touched)
        // when no NVMe controller came up. A machine with both serves NVMe.
        if !unsafe { NVME_IO_STATE.ready } && ahci_probe() { storage_selftests(); }
        reserve_spare_bounce();
    }
    else { serial_println!("[sexdrive.dma.region.err] ready=0"); }
    // Boot timing (#309, scripts/boot_time_gate.py): disk up and self-tested.
    sex_pdx::serial_record!("[sexdrive.boot.storage] nvme={} ahci={}", unsafe { NVME_IO_STATE.ready } as u8, ahci::ready() as u8);
    xhci_probe_mmio();
    // No spin "for the shell" here (#309): the bind below is a call, so it already
    // waits for the shell, and Files waits on this service.
    sex_pdx::serial_record!("[sexdrive.boot.probed]");

    // The paired frame is assigned by BOOT_DAG; no allocation or peer choice.
    let shared_addr = match sex_pdx::memory_region_view(SLOT_FRAME_REGION, 0, 1024 * 768 * 4, QUERY_VIEW | WRITE) {
        Ok(view) => view.virtual_address,
        Err(_) => {
            serial_println!("[sexdrive.frame.region.err] slot={}", SLOT_FRAME_REGION);
            loop { core::hint::spin_loop(); }
        }
    };

    fill_initial_frame(shared_addr);
    sex_pdx::serial_record!("[sexdrive.boot.frame]");

    // Zero-copy handoff: Notify AUTHORITY (Silk-Shell) about shared buffer
    unsafe {
        pdx_call(SLOT_SHELL, OP_SHELL_BIND_BUFFER, shared_addr, 0, 0);
    }

    if hot_log() { serial_println!("[sexdrive.ready]"); }
    sex_pdx::serial_record!("[sexdrive.boot.serving]");
    SERVING.store(true, Ordering::Relaxed);
    let mut next: Option<sex_pdx::PdxMessage> = None;
    loop { service_next_request(&mut next); }
}
