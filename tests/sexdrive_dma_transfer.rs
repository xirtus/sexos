#![allow(dead_code, unused_variables, unused_assignments, static_mut_refs)]
extern crate self as sex_pdx;
#[path = "../crates/sex-pdx/src/memory_region.rs"]
pub mod memory_region;
#[path = "../crates/sex-pdx/src/dma_pool.rs"]
pub mod dma_pool;
#[path = "../apps/sexdrive/src/dma_transfer.rs"]
mod dma_transfer;
#[path="../apps/sexdrive/src/completion_wait.rs"]mod completion_wait;
#[path="../apps/sexdrive/src/ioq.rs"]mod ioq;
pub fn get_ticks()->u64{driver_read::mock_ticks()}
pub fn sys_wait_self_ticks(ticks:u64)->Result<(),u64>{driver_read::mock_wait(ticks)}
pub fn sys_yield(){}
/// A stuck controller ends the driver run; the tests never mark the driver serving.
pub fn task_finish(reason:u64)->!{panic!("task_finish {reason:#x}")}
/// Loans end through the kernel; the test records which device address came back.
pub mod dma_lend {
    pub static mut RETURNED: u64 = 0;
    pub fn give_back(address: u64) -> Result<u64, u64> { unsafe { RETURNED = address; } Ok(32) }
}
/// The interrupt bits a completion's MSI-X vector would set (syscall 86 double).
pub mod device{
    pub static PENDING:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
    pub fn irq_take()->u64{PENDING.swap(0,std::sync::atomic::Ordering::SeqCst)}
}

use dma_pool::{DmaError, DmaLease, DmaRegionPool};
use dma_transfer::DmaTransfer;
use memory_region::{RegionView, QUERY_VIEW, READ, WRITE};
#[macro_export]macro_rules! serial_record{($($arg:tt)*)=>{}}

fn pool() -> DmaRegionPool {
    DmaRegionPool::new(RegionView { region_id: 7, virtual_address: 0x100000,
        dma_address: Some(0x200000), length: 512 * 1024 }).unwrap()
}
fn no_action() {}

#[test]
fn pre_submit_failure_returns_the_same_buffer() {
    let mut pool = pool();
    let backing = pool.reserve(4096).unwrap();
    let mut lease = DmaLease::new(backing);
    drop(DmaTransfer::prepare(&mut lease, 7, no_action).unwrap());
    assert_eq!(lease.prepare(8).unwrap(), backing);
}

#[test]
fn timeout_quarantines_and_invokes_readiness_stop() {
    static STOPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    fn stop() { STOPPED.store(true, std::sync::atomic::Ordering::SeqCst); }
    let mut lease = DmaLease::new(pool().reserve(4096).unwrap());
    { let mut transfer = DmaTransfer::prepare(&mut lease, 9, stop).unwrap(); transfer.submit().unwrap(); }
    assert!(STOPPED.load(std::sync::atomic::Ordering::SeqCst));
    assert!(lease.is_quarantined());
    assert_eq!(lease.prepare(10), Err(DmaError::Busy));
}

#[test]
fn foreign_cid_cannot_release_uncertain_dma() {
    let mut lease = DmaLease::new(pool().reserve(4096).unwrap());
    {
        let mut transfer = DmaTransfer::prepare(&mut lease, 19, no_action).unwrap();
        transfer.submit().unwrap();
        assert_eq!(transfer.complete(20, 1, 1), Err(DmaError::InvalidTransition));
    }
    assert!(lease.is_quarantined());
}

#[test]
fn stale_phase_cannot_release_wrapped_cid() {
    let mut lease = DmaLease::new(pool().reserve(4096).unwrap());
    {
        let mut transfer = DmaTransfer::prepare(&mut lease, 0, no_action).unwrap();
        transfer.submit().unwrap();
        assert_eq!(transfer.complete(0, 0, 1), Err(DmaError::InvalidTransition));
    }
    assert!(lease.is_quarantined());
}

#[test]
fn matching_error_cqe_is_completed_dma_not_a_timeout() {
    let mut lease = DmaLease::new(pool().reserve(4096).unwrap());
    {
        let mut transfer = DmaTransfer::prepare(&mut lease, 11, || panic!("completion is certain")).unwrap();
        transfer.submit().unwrap();
        let error_cqe = 11u32 | (1 << 16) | (2 << 17);
        assert_ne!(error_cqe >> 17, 0);
        transfer.complete((error_cqe & 0xffff) as u16, (error_cqe >> 16) & 1, 1).unwrap();
    }
    assert!(!lease.is_quarantined());
    assert!(lease.prepare(12).is_ok());
}

#[test]
fn twenty_thousand_transfers_keep_pool_usage_constant() {
    let mut pool = pool();
    let read = pool.reserve(4096).unwrap();
    let write = pool.reserve(4096).unwrap();
    let mut leases = [DmaLease::new(read), DmaLease::new(write)];
    for tag in 0..20_000u16 {
        let mut transfer = DmaTransfer::prepare(&mut leases[tag as usize % 2], tag as u64, no_action).unwrap();
        assert_eq!(transfer.buffer.length, 4096);
        transfer.submit().unwrap();
        transfer.complete(tag, (tag / 16) as u32 % 2, (tag / 16) as u32 % 2).unwrap();
    }
    assert_eq!(pool.used(), 8192);
}

#[test]
fn completion_without_submission_does_not_release_as_completed() {
    let mut lease = DmaLease::new(pool().reserve(4096).unwrap());
    {
        let mut transfer = DmaTransfer::prepare(&mut lease, 12, no_action).unwrap();
        assert_eq!(transfer.complete(12, 1, 1), Err(DmaError::InvalidTransition));
    }
    // Prepared-only abort is safe because no command was made visible.
    assert!(lease.prepare(13).is_ok());
}

// Test the extracted production driver peer-check body against the same region
// resolver used by the kernel. Only syscall transport is substituted here.
const SLOT_BLOCK_BUFFER: u64 = 17;
pub const DISKFS_V4_POOL_BASE_LBA:u64=400;
pub const DISKFS_V4_POOL_SECTORS:u64=1408;
pub mod crash_log { pub const DISK_BASE_LBA: u64 = 64; pub const DISK_SECTORS: u64 = 64; }
fn grant() -> memory_region::RegionGrant {
    memory_region::RegionGrant { region_id: 5, virtual_base: 0x400000,
        dma_base: None, length: 4096,
        rights: memory_region::QUERY_VIEW | READ | WRITE, peer_pd: Some(27) }
}
pub fn memory_region_info(slot: u64) -> Result<memory_region::MemoryRegionInfo, u64> {
    if slot != SLOT_BLOCK_BUFFER { return Err(1); }
    memory_region::resolve_info(Some(&grant())).map_err(|_| 1)
}
pub fn memory_region_view(slot: u64, offset: u64, length: u64, rights: u8) -> Result<RegionView, u64> {
    if slot != SLOT_BLOCK_BUFFER { return Err(1); }
    memory_region::resolve_view(Some(&grant()), memory_region::ViewRequest { offset, length, rights }).map_err(|_| 1)
}
include!(env!("SEXDRIVE_BLOCK_VIEW_SOURCE"));

#[test]
fn actual_driver_peer_check_accepts_only_authenticated_peer_and_local_slot() {
    assert!(block_buffer_view(27, 17, 512, WRITE).is_some());
    assert!(block_buffer_view(6, 17, 512, WRITE).is_none());
    assert!(block_buffer_view(27, 0x1_0000_0011, 512, WRITE).is_none());
    assert!(block_buffer_view(27, 17, 4097, WRITE).is_none());
    assert!(block_buffer_view(27, 17, 512, memory_region::DMA_ADDRESS).is_none());
}

// Compile the full production read path. Substitute only its device buffers and
// serial transport; its validation, CQ polling, guard, copy and cursor updates
// are the driver's actual implementation. The host does not simulate real DMA.
mod driver_read {
    use super::*;
    use core::sync::atomic::{compiler_fence, Ordering};
    macro_rules! serial_println { ($($tokens:tt)*) => {}; }
    const PAGE_SIZE: u64 = 4096;
    const BLOCK_MAX_XFER: u64 = 4096;
    const BLOCK_MAX_RUN: u64 = 4 * 1024 * 1024;
    const BLOCK_CMD_RUN: u64 = 128 * 1024;
    const BLOCK_ERR_BAD_LEN: u64 = 2;
    const BLOCK_ERR_NO_DEVICE: u64 = 4;
    const NVME_LBA_BYTES: u64 = 512;
    const WRITE_PROOF_LBA: u64 = 2047;
    const WRITE_PROOF_LEN: u64 = 512;
    const MANIFEST_LBA:u64=2046;
    const PROOF_OBJECT_START_LBA:u64=2038;const PROOF_OBJECT_END_LBA:u64=2045;
    const LINEN_OBJECT_START_LBA:u64=2030;const LINEN_OBJECT_END_LBA:u64=2037;
    const QUIL_OBJECT_START_LBA:u64=2022;const QUIL_OBJECT_END_LBA:u64=2029;
    const SEXFS_V0_META_START_LBA:u64=0;const SEXFS_V0_META_END_LBA:u64=47;
    const SEXFS_V0_OBJECT_START_LBA:u64=128;const SEXFS_V0_OBJECT_END_LBA:u64=2019;
    const WRITE_PROOF_MAGIC:u64=0x3156455449525753;
    fn hot_log() -> bool { false }
    struct NvmeState { sectors: u64,
        ready: bool, map_va: u64, io_sq_va: u64, io_cq_va: u64,
        sq1tdbl: u64, cq1hdbl: u64, sq_tail: u32, cq_head: u32,
        cq_phase: u32, next_cid: u16,
    }
    static mut NVME_IO_STATE: NvmeState = NvmeState { sectors: 0, ready: false,
        map_va: 0, io_sq_va: 0, io_cq_va: 0, sq1tdbl: 0, cq1hdbl: 0,
        sq_tail: 0, cq_head: 0, cq_phase: 1, next_cid: 1 };
    static NVME_IRQ: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static NVME_IRQ_WAKES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static NVME_IRQ_WAITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static mut READ_LEASE: Option<DmaLease> = None;
    static mut WRITE_LEASE: Option<DmaLease> = None;
    static mut PRP_LEASES: [Option<DmaLease>; ioq::MAX_IN_FLIGHT] = [const { None }; ioq::MAX_IN_FLIGHT];
    static mut SPARE_BOUNCE: [Option<DmaLease>; 2] = [const { None }; 2];
    static NVME_IO_DEPTH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(16);
    /// A batch has several commands out: the one-command wait assertions do not apply.
    static mut BATCH_WAIT: bool = false;
    static mut BLOCK_LOAN: u64 = 0;
    static mut ZERO_COPY_SEEN: bool = false;
    static mut NOW:u64=0;static mut WAITS:u32=0;static mut DELAY:u32=0;
    static mut CLOCK_MODE:u8=0;static mut COMPLETION:u32=0;static mut CQ_PTR:*mut u32=core::ptr::null_mut();
    static mut DEST_PTR:*const u8=core::ptr::null();static mut DEST_LEN:usize=0;
    static mut DOORBELLS:*const u32=core::ptr::null();
    pub fn mock_ticks()->u64{unsafe{NOW}}
    pub fn mock_wait(ticks:u64)->Result<(),u64>{unsafe{
        assert_eq!(ticks,1);WAITS+=1;
        if BATCH_WAIT{NOW+=completion_wait::MAX_TICKS;return Ok(());}
        assert!(NVME_IO_STATE.ready);assert_eq!(NVME_IO_STATE.cq_head,0,"no early CQ consumption");
        assert_eq!(*DOORBELLS,1,"one submitted SQ doorbell, no replay");assert_eq!(*DOORBELLS.add(1),0,"no CQ doorbell before completion");
        if !DEST_PTR.is_null(){assert!(core::slice::from_raw_parts(DEST_PTR,DEST_LEN).iter().all(|b|*b==0xa5),"no early READ handoff");}
        match CLOCK_MODE{1=>NOW=NOW.saturating_sub(1),2=>{},3=>return Err(9),4=>NOW+=completion_wait::MAX_TICKS,_=>NOW+=1}
        if DELAY!=0&&WAITS==DELAY{core::ptr::write_volatile(CQ_PTR.add(3),COMPLETION);crate::device::PENDING.store(1,Ordering::SeqCst);}
        Ok(())
    }}
    // The plain NVMe path under test: no Intel RAID volume is served here.
    mod raid { pub fn serving() -> bool { false } pub fn raw() -> bool { false }
        pub fn writes_refused() -> bool { false } pub fn sectors() -> u64 { 0 }
        pub fn read(_: u64, _: u64, _: u64) -> u64 { unreachable!() } }
    // The NVMe path under test: no AHCI disk ever serves in this harness.
    mod ahci { pub fn stop_io() {} pub fn sectors() -> u64 { 0 } }
    fn serving_ahci() -> bool { false }
    fn ahci_read_into_mapped_va(_: u64, _: u64, _: u64) -> u64 { unreachable!() }
    fn ahci_write(_: u64, _: u64, _: u64) -> u64 { unreachable!() }
    fn ahci_flush() -> u64 { unreachable!() }
    include!(env!("SEXDRIVE_READ_PATH_SOURCE"));
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn exercise(write: bool, cqe: u32, expected: u64, quarantined: bool, ready: bool) {
        exercise_size(write,cqe,expected,quarantined,ready,512);
    }
    fn exercise_size(write:bool,cqe:u32,expected:u64,quarantined:bool,ready:bool,size:usize){
        exercise_wait(write,cqe,expected,quarantined,ready,size,0,0,0);
    }
    thread_local!{static IRQ_MODE:std::cell::Cell<bool>=std::cell::Cell::new(false);}
    fn exercise_wait(write:bool,cqe:u32,expected:u64,quarantined:bool,ready:bool,size:usize,delay:u32,clock_mode:u8,completion:u32){
        let _lock = LOCK.lock().unwrap();
        NVME_IRQ.store(IRQ_MODE.with(|m|m.get()),Ordering::SeqCst);crate::device::PENDING.store(0,Ordering::SeqCst);
        let mut sq = [0u64; 128];
        let mut cq = [0u32; 64];
        let mut doorbells = [0u32; 2];
        let mut buffer = vec![0u64; ((BLOCK_CMD_RUN + PAGE_SIZE) / 8) as usize];
        let mut destination = vec![0xa5u8; size];
        cq[3] = cqe;
        unsafe {
            LENS=Lens::Whole;NOW=10;WAITS=0;DELAY=delay;CLOCK_MODE=clock_mode;COMPLETION=completion;CQ_PTR=cq.as_mut_ptr();
            DEST_PTR=destination.as_ptr();DEST_LEN=size;DOORBELLS=doorbells.as_ptr();
            let lease = Some(DmaLease::new(dma_pool::DmaBuffer {
                virtual_address: buffer.as_mut_ptr() as u64,
                physical_address: 0x200000, length: BLOCK_CMD_RUN + PAGE_SIZE,
            }));
            if write { WRITE_LEASE = lease; } else { READ_LEASE = lease; }
            NVME_IO_STATE = NvmeState { sectors: 0, ready: true,
                map_va: doorbells.as_mut_ptr() as u64, io_sq_va: sq.as_mut_ptr() as u64,
                io_cq_va: cq.as_ptr() as u64, sq1tdbl: 0, cq1hdbl: 4,
                sq_tail: 0, cq_head: 0, cq_phase: 1, next_cid: 42 };
        }
        let result = if write { nvme_write_one_block(0, size as u64, destination.as_ptr() as u64) }
            else { typed_read_handoff(0,size as u64,SLOT_BLOCK_BUFFER,Some(RegionView{
                region_id:5,virtual_address:destination.as_mut_ptr()as u64,dma_address:None,length:size as u64})) };
        assert_eq!(result, expected);
        assert_eq!(doorbells[0], 1, "real production body must submit");
        unsafe {
            let lease = if write { WRITE_LEASE.as_ref() } else { READ_LEASE.as_ref() }.unwrap();
            assert_eq!(lease.is_quarantined(), quarantined);
            assert_eq!(NVME_IO_STATE.ready, ready);
            if expected == 0 {
                assert_eq!(destination, if write { vec![0xa5; size] } else { vec![0; size] });
                assert_eq!(*((sq.as_ptr() as *const u32).add(12)), (size/512-1)as u32);
                // PRP1 is the lease; PRP2 is nothing, the second page, or the list after the run.
                let dw=|i:usize|*((sq.as_ptr() as *const u32).add(i)) as u64;
                assert_eq!(dw(6)|dw(7)<<32,0x200000);
                let pages=(size as u64).div_ceil(PAGE_SIZE);
                let prp2=dw(8)|dw(9)<<32;
                match pages {
                    1=>assert_eq!(prp2,0),
                    2=>assert_eq!(prp2,0x200000+PAGE_SIZE),
                    _=>{
                        assert_eq!(prp2,0x200000+BLOCK_CMD_RUN);
                        let list=(buffer.as_ptr() as *const u64).add((BLOCK_CMD_RUN/8) as usize);
                        for i in 1..pages{assert_eq!(*list.add((i-1)as usize),0x200000+i*PAGE_SIZE);}
                    }
                }
                if write {
                    assert!(std::slice::from_raw_parts(buffer.as_ptr() as *const u8,size).iter().all(|&b|b==0xA5));
                }
                if write { assert_eq!(buffer[0], 0xa5a5_a5a5_a5a5_a5a5); }
                assert_eq!(NVME_IO_STATE.cq_head, 1);
                assert_eq!(doorbells[1], 1);
            } else {
                assert_eq!(destination, vec![0xa5; size], "failure must not hand off uncompleted data");
            }
            assert_eq!(NVME_IO_STATE.next_cid,43,"never resubmit or reserve another CID");
            if quarantined{
                assert_eq!(NVME_IO_STATE.cq_head,0);assert_eq!(doorbells[1],0);
                let lease=if write{WRITE_LEASE.as_mut()}else{READ_LEASE.as_mut()}.unwrap();assert_eq!(lease.prepare(99),Err(DmaError::Busy));
                let before=sq;let result=if write{nvme_write_one_block(0,size as u64,destination.as_ptr()as u64)}else{nvme_read_into_mapped_va(0,size as u64,destination.as_mut_ptr()as u64,0)};
                assert_eq!(result,BLOCK_ERR_NO_DEVICE);assert_eq!(NVME_IO_STATE.next_cid,43);assert_eq!(sq,before);assert_eq!(doorbells[0],1);
            }
            if delay!=0&&expected==0{assert_eq!(WAITS,delay);}
            if !quarantined{let lease=if write{WRITE_LEASE.as_mut()}else{READ_LEASE.as_mut()}.unwrap();assert!(lease.prepare(99).is_ok());}
            READ_LEASE = None;
            WRITE_LEASE = None;
            CQ_PTR=core::ptr::null_mut();DOORBELLS=core::ptr::null();DEST_PTR=core::ptr::null();
            NVME_IO_STATE.ready = false;
        }
    }

    #[test]fn actual_matching_last_queue_slot_advances_head_and_phase_exactly_once(){
        let _lock=LOCK.lock().unwrap();
        // Own setup, not left over from whichever test ran first: whole-disk layout,
        // polled mode, plain clock.
        NVME_IRQ.store(false,Ordering::SeqCst);crate::device::PENDING.store(0,Ordering::SeqCst);NVME_IO_DEPTH.store(16,Ordering::SeqCst);unsafe{LENS=Lens::Whole;CLOCK_MODE=0;DELAY=0;WAITS=0;}let mut sq=[0u64;128];let mut cq=[0u32;64];let mut db=[0u32;2];let mut buffer=[0u64;512];let source=[0xa5u8;512];
        unsafe{
            NOW=10;cq[15*4+3]=42|(1<<16);WRITE_LEASE=Some(DmaLease::new(dma_pool::DmaBuffer{virtual_address:buffer.as_mut_ptr()as u64,physical_address:0x200000,length:4096}));
            NVME_IO_STATE=NvmeState{sectors:0,ready:true,map_va:db.as_mut_ptr()as u64,io_sq_va:sq.as_mut_ptr()as u64,io_cq_va:cq.as_ptr()as u64,sq1tdbl:0,cq1hdbl:4,sq_tail:15,cq_head:15,cq_phase:1,next_cid:42};
        }
        assert_eq!(nvme_write_one_block(0,512,source.as_ptr()as u64),0);assert_eq!(db,[0,0]);
        unsafe{assert_eq!((NVME_IO_STATE.sq_tail,NVME_IO_STATE.cq_head,NVME_IO_STATE.cq_phase,NVME_IO_STATE.next_cid),(0,0,0,43));assert!(!WRITE_LEASE.as_ref().unwrap().is_quarantined());WRITE_LEASE=None;NVME_IO_STATE.ready=false;}
    }
    // ── Batches: many commands of one request in flight (nvme_batch) ──
    const PRP_PHYS:u64=0x100_0000;
    struct Rig{sq:Vec<u32>,cq:Vec<u32>,db:Box<[u32;2]>,bounce:Vec<Vec<u64>>,prp:Vec<u64>}
    fn bounce_phys(i:usize)->u64{0x200000+i as u64*0x40000}
    /// A 64-entry queue, `bounces` bounce leases (read, write, spares) holding byte
    /// 0x11*(i+1), and the PRP list slots when `prp`.
    fn rig(run:u64,bounces:usize,prp:bool)->Rig{
        NVME_IRQ.store(false,Ordering::SeqCst);crate::device::PENDING.store(0,Ordering::SeqCst);
        let mut r=Rig{sq:vec![0;64*16],cq:vec![0;64*4],db:Box::new([0;2]),
            bounce:(0..bounces).map(|i|vec![0x1111_1111_1111_1111u64*(i as u64+1);((BLOCK_CMD_RUN+PAGE_SIZE)/8)as usize]).collect(),
            prp:vec![0;ioq::MAX_IN_FLIGHT*32]};
        NVME_CMD_RUN.store(run,Ordering::SeqCst);NVME_LOAN_CMD_RUN.store(run,Ordering::SeqCst);NVME_IO_DEPTH.store(64,Ordering::SeqCst);
        unsafe{
            LENS=Lens::Whole;CLOCK_MODE=0;DELAY=0;WAITS=0;NOW=10;BATCH_WAIT=true;BLOCK_LOAN=0;
            CQ_PTR=r.cq.as_mut_ptr();DOORBELLS=r.db.as_ptr();DEST_PTR=core::ptr::null();DEST_LEN=0;
            let mut leases:Vec<Option<DmaLease>>=r.bounce.iter_mut().enumerate().map(|(i,v)|Some(DmaLease::new(dma_pool::DmaBuffer{
                virtual_address:v.as_mut_ptr()as u64,physical_address:bounce_phys(i),length:BLOCK_CMD_RUN+PAGE_SIZE}))).collect();
            leases.resize_with(4,||None);
            let mut it=leases.into_iter();
            READ_LEASE=it.next().unwrap();WRITE_LEASE=it.next().unwrap();SPARE_BOUNCE=[it.next().unwrap(),it.next().unwrap()];
            for slot in 0..ioq::MAX_IN_FLIGHT{
                PRP_LEASES[slot]=prp.then(||DmaLease::new(dma_pool::DmaBuffer{virtual_address:r.prp.as_mut_ptr()as u64+slot as u64*256,
                    physical_address:PRP_PHYS+slot as u64*256,length:256}));
            }
            NVME_IO_STATE=NvmeState{sectors:0,ready:true,map_va:r.db.as_mut_ptr()as u64,io_sq_va:r.sq.as_mut_ptr()as u64,
                io_cq_va:r.cq.as_ptr()as u64,sq1tdbl:0,cq1hdbl:4,sq_tail:0,cq_head:0,cq_phase:1,next_cid:42};
        }
        r
    }
    /// The device's CQEs, in the order it finished: entry i names `cids[i]`.
    fn post(r:&mut Rig,cids:&[(u16,u32)]){for(i,&(cid,status))in cids.iter().enumerate(){r.cq[i*4+2]=i as u32+1;r.cq[i*4+3]=cid as u32|1<<16|status<<17;}}
    fn sqe(r:&Rig,e:usize,i:usize)->u64{r.sq[e*16+i]as u64}
    fn prp1(r:&Rig,e:usize)->u64{sqe(r,e,6)|sqe(r,e,7)<<32}
    fn prp2(r:&Rig,e:usize)->u64{sqe(r,e,8)|sqe(r,e,9)<<32}
    fn lease_states()->[Option<bool>;4]{unsafe{
        let q=|l:&mut Option<DmaLease>|l.as_mut().map(|l|{let free=l.prepare(999).is_ok();if free{l.abort_before_submission(999).unwrap();}free});
        [q(&mut READ_LEASE),q(&mut WRITE_LEASE),q(&mut SPARE_BOUNCE[0]),q(&mut SPARE_BOUNCE[1])]
    }}
    fn unrig(){unsafe{
        READ_LEASE=None;WRITE_LEASE=None;SPARE_BOUNCE=[None,None];for l in PRP_LEASES.iter_mut(){*l=None;}
        BATCH_WAIT=false;BLOCK_LOAN=0;CQ_PTR=core::ptr::null_mut();DOORBELLS=core::ptr::null();NVME_IO_STATE.ready=false;
        NVME_CMD_RUN.store(BLOCK_CMD_RUN,Ordering::SeqCst);NVME_LOAN_CMD_RUN.store(BLOCK_CMD_RUN,Ordering::SeqCst);NVME_IO_DEPTH.store(16,Ordering::SeqCst);
    }}

    #[test]fn batch_read_sends_every_command_with_one_doorbell_and_reaps_in_any_order(){
        let _lock=LOCK.lock().unwrap();
        let run=32*1024usize;let mut r=rig(run as u64,4,false);
        post(&mut r,&[(45,0),(43,0),(42,0),(44,0)]);
        let mut dest=vec![0xa5u8;4*run];
        assert_eq!(typed_read_handoff(0,(4*run)as u64,SLOT_BLOCK_BUFFER,Some(RegionView{region_id:5,virtual_address:dest.as_mut_ptr()as u64,dma_address:None,length:BLOCK_MAX_RUN})),0);
        for piece in 0..4{assert!(dest[piece*run..(piece+1)*run].iter().all(|&b|b==0x11*(piece as u8+1)),"piece {piece} from its own bounce");}
        assert_eq!(*r.db,[4,4],"all four SQEs before the doorbell; the CQ head past all four");
        for e in 0..4{
            assert_eq!(sqe(&r,e,0),0x02|(42+e as u64)<<16);
            assert_eq!((prp1(&r,e),prp2(&r,e)),(bounce_phys(e),bounce_phys(e)+BLOCK_CMD_RUN));
            assert_eq!((sqe(&r,e,10),sqe(&r,e,12)),(e as u64*64,63));
        }
        unsafe{assert_eq!((NVME_IO_STATE.sq_tail,NVME_IO_STATE.cq_head,NVME_IO_STATE.cq_phase,NVME_IO_STATE.next_cid,NVME_IO_STATE.ready),(4,4,1,46,true));}
        assert_eq!(lease_states(),[Some(true);4],"every bounce is free again");
        unrig();
    }
    #[test]fn batch_with_two_bounces_refills_the_slot_that_finished_first(){
        let _lock=LOCK.lock().unwrap();
        let run=32*1024usize;let mut r=rig(run as u64,2,false);
        // 43 (slot 1) then 42 (slot 0) finish; pieces 2 and 3 go to slots 0 and 1 as CIDs 44, 45.
        post(&mut r,&[(43,0),(42,0),(45,0),(44,0)]);
        let mut dest=vec![0xa5u8;4*run];
        assert_eq!(nvme_read_into_mapped_va(0,(4*run)as u64,dest.as_mut_ptr()as u64,0),0);
        for(piece,byte)in[(0,0x11u8),(1,0x22),(2,0x11),(3,0x22)]{assert!(dest[piece*run..(piece+1)*run].iter().all(|&b|b==byte));}
        assert_eq!((sqe(&r,2,0)>>16,prp1(&r,2),sqe(&r,2,10)),(44,bounce_phys(0),128));
        assert_eq!((sqe(&r,3,0)>>16,prp1(&r,3),sqe(&r,3,10)),(45,bounce_phys(1),192));
        assert_eq!(*r.db,[4,4]);
        assert_eq!(lease_states(),[Some(true),Some(true),None,None]);
        unrig();
    }
    #[test]fn zero_copy_batch_keeps_thirty_two_commands_in_flight(){
        let _lock=LOCK.lock().unwrap();
        let mut r=rig(4096,0,true);
        let loan=0x4000_0000u64;unsafe{BLOCK_LOAN=loan;}
        let order:Vec<(u16,u32)>=(42..74u16).rev().map(|c|(c,0)).collect();post(&mut r,&order);
        let mut dest=vec![0xa5u8;128*1024];
        assert_eq!(nvme_read_into_mapped_va(0,128*1024,dest.as_mut_ptr()as u64,loan),0);
        assert_eq!(*r.db,[32,32],"32 SQEs, one doorbell");
        for e in 0..32{assert_eq!((sqe(&r,e,0)>>16,prp1(&r,e),prp2(&r,e),sqe(&r,e,10),sqe(&r,e,12)),(42+e as u64,loan+e as u64*4096,0,e as u64*8,7));}
        assert!(dest.iter().all(|&b|b==0xa5),"the device wrote the loan; nothing copied");
        unsafe{assert_eq!((NVME_IO_STATE.next_cid,NVME_IO_STATE.cq_head,NVME_IO_STATE.ready),(74,32,true));
            assert!(PRP_LEASES.iter_mut().all(|l|l.as_mut().unwrap().prepare(1).is_ok()));}
        unrig();
    }
    #[test]fn zero_copy_batch_puts_each_prp_list_in_its_own_slot(){
        let _lock=LOCK.lock().unwrap();
        let run=16*1024u64;let mut r=rig(run,0,true);
        let loan=0x4000_0000u64;unsafe{BLOCK_LOAN=loan;}
        let order:Vec<(u16,u32)>=[3,0,7,1,6,2,5,4].iter().map(|&i|(42+i,0)).collect();post(&mut r,&order);
        let mut dest=vec![0xa5u8;128*1024];
        assert_eq!(nvme_read_into_mapped_va(0,128*1024,dest.as_mut_ptr()as u64,loan),0);
        for e in 0..8usize{
            assert_eq!((prp1(&r,e),prp2(&r,e)),(loan+e as u64*run,PRP_PHYS+e as u64*256));
            for k in 0..3{assert_eq!(r.prp[e*32+k],loan+e as u64*run+(k as u64+1)*4096);}
        }
        assert_eq!(*r.db,[8,8]);
        unrig();
    }
    #[test]
    fn zero_copy_batch_uses_the_loan_command_limit() {
        let _lock = LOCK.lock().unwrap();
        let run = 2 * 1024 * 1024;
        let loan = 0x4000_0000;
        let mut r = rig(BLOCK_CMD_RUN, 0, false);
        NVME_LOAN_CMD_RUN.store(run, Ordering::SeqCst);
        let (slots, slot_bytes) = ioq::loan_prp_layout(BLOCK_MAX_RUN, run, PAGE_SIZE);
        for slot in 0..slots {
            let at = slot as u64 * slot_bytes;
            unsafe {
                PRP_LEASES[slot] = Some(DmaLease::new(dma_pool::DmaBuffer {
                    virtual_address: r.prp.as_mut_ptr() as u64 + at,
                    physical_address: PRP_PHYS + at,
                    length: slot_bytes,
                }));
            }
        }
        post(&mut r, &[(43, 0), (42, 0)]);
        assert_eq!(nvme_read_into_mapped_va(0, BLOCK_MAX_RUN, loan, loan), 0);
        assert_eq!(*r.db, [2, 2]);
        for slot in 0..slots {
            let data = loan + slot as u64 * run;
            assert_eq!(prp1(&r, slot), data);
            assert_eq!(prp2(&r, slot), PRP_PHYS + slot as u64 * PAGE_SIZE);
            assert_eq!(sqe(&r, slot, 10), slot as u64 * run / NVME_LBA_BYTES);
            assert_eq!(sqe(&r, slot, 12), run / NVME_LBA_BYTES - 1);
            let start = slot * (PAGE_SIZE / 8) as usize;
            for page in 1..run / PAGE_SIZE {
                assert_eq!(r.prp[start + (page - 1) as usize], data + page * PAGE_SIZE);
            }
        }
        unrig();
    }
    #[test]fn batch_error_on_one_command_reaps_the_rest_frees_every_buffer_and_stops_the_queue(){
        let _lock=LOCK.lock().unwrap();
        let run=32*1024usize;let mut r=rig(run as u64,4,false);
        post(&mut r,&[(42,0),(43,2),(45,0),(44,0)]);
        let mut dest=vec![0xa5u8;4*run];
        assert_eq!(nvme_read_into_mapped_va(0,(4*run)as u64,dest.as_mut_ptr()as u64,0),BLOCK_ERR_NO_DEVICE);
        assert!(dest[run..2*run].iter().all(|&b|b==0xa5),"the failed command's data is not handed over");
        assert_eq!(r.db[1],4,"every CQE reaped");
        unsafe{assert!(!NVME_IO_STATE.ready);}
        assert_eq!(lease_states(),[Some(true);4],"error CQEs still prove DMA finished: nothing quarantined");
        unrig();
    }
    #[test]fn batch_timeout_quarantines_only_the_commands_still_out(){
        let _lock=LOCK.lock().unwrap();
        let run=32*1024usize;let mut r=rig(run as u64,4,false);
        post(&mut r,&[(43,0),(42,0)]);
        let mut dest=vec![0xa5u8;4*run];
        assert_eq!(nvme_read_into_mapped_va(0,(4*run)as u64,dest.as_mut_ptr()as u64,0),BLOCK_ERR_NO_DEVICE);
        unsafe{assert!(!NVME_IO_STATE.ready);assert_eq!(NVME_IO_STATE.cq_head,2);}
        assert_eq!(lease_states(),[Some(true),Some(true),Some(false),Some(false)],"44 and 45 may still DMA");
        assert_eq!(nvme_read_into_mapped_va(0,(4*run)as u64,dest.as_mut_ptr()as u64,0),BLOCK_ERR_NO_DEVICE,"no resubmission");
        unsafe{assert_eq!(NVME_IO_STATE.next_cid,46);}
        unrig();
    }
    #[test]fn zero_copy_batch_timeout_ends_the_loan(){
        let _lock=LOCK.lock().unwrap();
        let mut r=rig(16*1024,0,true);
        let loan=0x4000_0000u64;unsafe{BLOCK_LOAN=loan;dma_lend::RETURNED=0;}
        post(&mut r,&[(42,0)]);
        let mut dest=vec![0xa5u8;64*1024];
        assert_eq!(nvme_read_into_mapped_va(0,64*1024,dest.as_mut_ptr()as u64,loan),BLOCK_ERR_NO_DEVICE);
        unsafe{assert_eq!(BLOCK_LOAN,0);assert_eq!(dma_lend::RETURNED,loan);
            assert!(PRP_LEASES[0].as_mut().unwrap().prepare(1).is_ok());
            assert!(PRP_LEASES[1..4].iter().all(|l|l.as_ref().unwrap().is_quarantined()));}
        unrig();
    }
    #[test]fn batch_write_copies_each_piece_into_its_bounce_before_the_doorbell(){
        let _lock=LOCK.lock().unwrap();
        let run=32*1024usize;let mut r=rig(run as u64,4,false);
        post(&mut r,&[(44,0),(45,0),(42,0),(43,0)]);
        let source:Vec<u8>=(0..4*run).map(|i|(i/run)as u8+0xc0).collect();
        assert_eq!(nvme_write_one_block(0,(4*run)as u64,source.as_ptr()as u64),0);
        for e in 0..4{
            assert_eq!(sqe(&r,e,0),0x01|(42+e as u64)<<16);
            let bytes=unsafe{std::slice::from_raw_parts(r.bounce[e].as_ptr()as *const u8,run)};
            assert!(bytes.iter().all(|&b|b==0xc0+e as u8),"bounce {e} holds piece {e}");
        }
        assert_eq!(*r.db,[4,4]);
        assert_eq!(lease_states(),[Some(true);4]);
        unrig();
    }
    #[test]fn actual_flush_waits_for_exact_completion_and_fences_on_timeout_without_replay(){
        let _lock=LOCK.lock().unwrap();
        // Own setup, not left over from whichever test ran first: whole-disk layout,
        // polled mode, plain clock.
        NVME_IRQ.store(false,Ordering::SeqCst);crate::device::PENDING.store(0,Ordering::SeqCst);unsafe{LENS=Lens::Whole;CLOCK_MODE=0;DELAY=0;WAITS=0;}
        for success in [false,true]{
            let mut sq=[0u64;128];let mut cq=[0u32;64];let mut db=[0u32;2];
            unsafe{
                NOW=10;WAITS=0;DELAY=if success{3}else{0};CLOCK_MODE=0;COMPLETION=42|(1<<16);cq[3]=26;
                CQ_PTR=cq.as_mut_ptr();DOORBELLS=db.as_ptr();DEST_PTR=core::ptr::null();DEST_LEN=0;
                NVME_IO_STATE=NvmeState{sectors:0,ready:true,map_va:db.as_mut_ptr()as u64,io_sq_va:sq.as_mut_ptr()as u64,io_cq_va:cq.as_ptr()as u64,sq1tdbl:0,cq1hdbl:4,sq_tail:0,cq_head:0,cq_phase:1,next_cid:42};
            }
            assert_eq!(nvme_flush(),if success{0}else{BLOCK_ERR_NO_DEVICE});assert_eq!(db[0],1);
            unsafe{assert_eq!(NVME_IO_STATE.ready,success);assert_eq!(NVME_IO_STATE.next_cid,43);assert_eq!(NVME_IO_STATE.cq_head,success as u32);assert_eq!(db[1],success as u32);if !success{assert_eq!(nvme_flush(),BLOCK_ERR_NO_DEVICE);assert_eq!(NVME_IO_STATE.next_cid,43);assert_eq!(db[0],1);}CQ_PTR=core::ptr::null_mut();DOORBELLS=core::ptr::null();}
        }
    }
    #[test]fn actual_delayed_read_and_write_complete_after_wait_without_submission_replay(){
        for write in [false,true]{exercise_wait(write,26,0,false,true,512,3,0,42|(1<<16));}
    }
    #[test]fn interrupt_driven_wait_sleeps_until_the_completion_bit_then_completes(){
        IRQ_MODE.with(|m|m.set(true));
        for write in [false,true]{exercise_wait(write,26,0,false,true,512,3,0,42|(1<<16));}
        IRQ_MODE.with(|m|m.set(false));
    }
    #[test]fn actual_stale_phase_or_wrong_cid_never_releases_dma_on_foreign_receipt(){
        for cqe in [42,41|(1<<16)]{exercise_wait(false,cqe,BLOCK_ERR_NO_DEVICE,true,false,512,0,0,0);}
    }
    #[test]fn actual_wait_deadline_rollback_stalled_clock_and_denied_full_quarantine(){
        for mode in [1,2,3,4]{exercise_wait(true,26,BLOCK_ERR_NO_DEVICE,true,false,512,0,mode,0);}
    }
    #[test]fn delayed_matching_error_cqe_completes_dma_then_stops_queue_without_copy(){
        exercise_wait(false,26,BLOCK_ERR_NO_DEVICE,false,false,512,2,0,42|(1<<16)|(2<<17));
    }
    #[test]
    fn production_write_completion_copies_payload_and_updates_queue() {
        exercise(true, 42 | (1 << 16), 0, false, true);
    }

    #[test]
    fn production_write_timeout_never_reuses_buffer() {
        exercise(true, 0, BLOCK_ERR_NO_DEVICE, true, false);
    }

    #[test]
    fn production_write_error_completes_dma_but_stops_queue() {
        exercise(true, 42 | (1 << 16) | (2 << 17), BLOCK_ERR_NO_DEVICE, false, false);
    }

    /// With the block buffer on loan, PRPs name the loan's device addresses
    /// (the list stays in the pool page), and nothing is copied: the device wrote
    /// the destination itself.
    fn zero_copy_read(size: usize, cqe: u32) -> (u64, Vec<u64>, Vec<u8>, bool) {
        let _lock = LOCK.lock().unwrap();
        NVME_IRQ.store(false,Ordering::SeqCst);crate::device::PENDING.store(0,Ordering::SeqCst);unsafe{LENS=Lens::Whole;CLOCK_MODE=0;DELAY=0;WAITS=0;}
        let (mut sq, mut cq, mut db) = ([0u64; 128], [0u32; 64], [0u32; 2]);
        let mut buffer = vec![0u64; ((BLOCK_CMD_RUN + PAGE_SIZE) / 8) as usize];
        let mut destination = vec![0xa5u8; size];
        cq[3] = cqe;
        let loan = 0x4000_0000u64;
        unsafe {
            NOW=10;WAITS=0;DELAY=0;CLOCK_MODE=0;CQ_PTR=cq.as_mut_ptr();DEST_PTR=destination.as_ptr();DEST_LEN=size;DOORBELLS=db.as_ptr();
            BLOCK_LOAN = loan; dma_lend::RETURNED = 0;
            READ_LEASE = Some(DmaLease::new(dma_pool::DmaBuffer { virtual_address: buffer.as_mut_ptr() as u64,
                physical_address: 0x200000, length: BLOCK_CMD_RUN + PAGE_SIZE }));
            NVME_IO_STATE = NvmeState { sectors: 0, ready: true, map_va: db.as_mut_ptr() as u64, io_sq_va: sq.as_mut_ptr() as u64,
                io_cq_va: cq.as_ptr() as u64, sq1tdbl: 0, cq1hdbl: 4, sq_tail: 0, cq_head: 0, cq_phase: 1, next_cid: 42 };
        }
        let result = typed_read_handoff(0, size as u64, SLOT_BLOCK_BUFFER, Some(RegionView { region_id: 4,
            virtual_address: destination.as_mut_ptr() as u64, dma_address: None, length: BLOCK_MAX_RUN }));
        let dw = |i: usize| unsafe { *((sq.as_ptr() as *const u32).add(i)) as u64 };
        let pages = (size as u64).div_ceil(PAGE_SIZE);
        let mut prps = vec![dw(6) | dw(7) << 32, dw(8) | dw(9) << 32];
        if pages > 2 { for i in 1..pages { prps.push(buffer[(BLOCK_CMD_RUN / 8 + i - 1) as usize]); } }
        let loan_left = unsafe { BLOCK_LOAN != 0 };
        unsafe { READ_LEASE = None; BLOCK_LOAN = 0; NVME_IO_STATE.ready = false; CQ_PTR = core::ptr::null_mut(); DOORBELLS = core::ptr::null(); DEST_PTR = core::ptr::null(); }
        assert_eq!(result == 0, cqe == 42 | (1 << 16));
        (result, prps, destination, loan_left)
    }

    #[test]
    fn zero_copy_read_points_the_device_at_the_loan_and_copies_nothing() {
        for size in [512usize, 8192, 128 * 1024] {
            let (_, prps, destination, loan_left) = zero_copy_read(size, 42 | (1 << 16));
            assert_eq!(prps[0], 0x4000_0000);
            let pages = (size as u64).div_ceil(PAGE_SIZE);
            match pages {
                1 => assert_eq!(prps[1], 0),
                2 => assert_eq!(prps[1], 0x4000_0000 + PAGE_SIZE),
                _ => {
                    assert_eq!(prps[1], 0x200000 + BLOCK_CMD_RUN, "the PRP list stays in the pool");
                    for i in 1..pages { assert_eq!(prps[(i + 1) as usize], 0x4000_0000 + i * PAGE_SIZE); }
                }
            }
            assert!(destination.iter().all(|b| *b == 0xa5), "no bounce copy over the device's data");
            assert!(loan_left);
        }
    }

    #[test]
    fn zero_copy_timeout_ends_the_loan_before_anything_else() {
        let (result, _, destination, loan_left) = zero_copy_read(4096, 0);
        assert_eq!(result, BLOCK_ERR_NO_DEVICE);
        assert!(!loan_left, "a command that may still finish must not keep the loan");
        assert_eq!(unsafe { dma_lend::RETURNED }, 0x4000_0000);
        assert!(destination.iter().all(|b| *b == 0xa5));
    }

    #[test]
    fn production_read_completion_updates_queue_and_copies() {
        exercise(false, 42 | (1 << 16), 0, false, true);
    }

    #[test]
    fn production_read_timeout_quarantines_and_keeps_destination() {
        exercise(false, 0, BLOCK_ERR_NO_DEVICE, true, false);
    }

    #[test]
    fn production_read_stale_phase_is_not_completion() {
        exercise(false, 42, BLOCK_ERR_NO_DEVICE, true, false);
    }

    #[test]
    fn production_read_error_completes_dma_but_stops_queue() {
        exercise(false, 42 | (1 << 16) | (2 << 17), BLOCK_ERR_NO_DEVICE, false, false);
    }
    #[test]
    fn production_four_kib_write_uses_eight_lbas_and_the_same_dma_lease(){
        exercise_size(true,42|(1<<16),0,false,true,4096);
    }
    #[test]
    fn typed_page_read_uses_eight_lbas_and_same_lease(){
        exercise_size(false,42|(1<<16),0,false,true,4096);
    }
    #[test]
    fn runs_of_two_pages_and_whole_runs_use_one_command_with_prp2_or_a_prp_list(){
        for size in [8192usize,12288,65536,131072]{
            exercise_size(true,42|(1<<16),0,false,true,size);
            exercise_size(false,42|(1<<16),0,false,true,size);
        }
    }
    #[test]
    fn typed_page_read_error_and_timeout_never_publish_bytes(){
        exercise_size(false,0,BLOCK_ERR_NO_DEVICE,true,false,4096);
        exercise_size(false,42|(1<<16)|(2<<17),BLOCK_ERR_NO_DEVICE,false,false,4096);
    }
    #[test]
    fn typed_read_rejects_bad_length_offset_slot_or_view_before_queue_access(){
        let _lock=LOCK.lock().unwrap();
        let view=RegionView{region_id:5,virtual_address:0x400000,dma_address:None,length:4096};
        unsafe{NVME_IO_STATE.ready=false;}
        for size in [0,1,513,4097,BLOCK_MAX_RUN+512,u64::MAX]{assert_eq!(typed_read_handoff(0,size,17,Some(view)),BLOCK_ERR_BAD_LEN);}
        // A run larger than the caller's view is refused before the queue is touched.
        assert_eq!(typed_read_handoff(0,8192,17,Some(view)),BLOCK_ERR_NO_DEVICE);
        assert_eq!(typed_read_handoff(1,4096,17,Some(view)),BLOCK_ERR_BAD_LEN);
        assert_eq!(typed_read_handoff(u64::MAX-511,4096,17,Some(view)),BLOCK_ERR_BAD_LEN);
        assert_eq!(typed_read_handoff(0,4096,99,Some(view)),BLOCK_ERR_NO_DEVICE);
        assert_eq!(typed_read_handoff(0,4096,17,None),BLOCK_ERR_NO_DEVICE);
        assert_eq!(typed_read_handoff(0,4096,17,Some(RegionView{length:512,..view})),BLOCK_ERR_NO_DEVICE);
        assert_eq!(typed_read_handoff(0,4096,17,Some(RegionView{virtual_address:u64::MAX-511,..view})),BLOCK_ERR_NO_DEVICE);
    }
    #[test]
    fn production_bulk_guard_checks_whole_pool_interval_and_legacy_limits(){
        for size in [1024,2048,4096]{
            assert!(write_guard_allows(400*512,size,17));
            assert!(write_guard_allows(1808*512-size,size,17));
            assert!(!write_guard_allows(1808*512-size+512,size,17));
            assert!(!write_guard_allows(399*512,size,17));
            assert!(!write_guard_allows(1808*512,size,17));
            assert!(!write_guard_allows(2046*512,size,17));
            assert!(!write_guard_allows(400*512,size,99));
        }
        for size in [0,513,8192,u64::MAX]{assert!(!write_guard_allows(400*512,size,17));}
        assert!(!write_guard_allows(u64::MAX-511,4096,17));
        assert!(!write_guard_allows(400*512+1,4096,17));
        assert!(write_guard_allows(2046*512,512,17));
        assert!(write_guard_allows(1808*512,512,17));
    }

}
