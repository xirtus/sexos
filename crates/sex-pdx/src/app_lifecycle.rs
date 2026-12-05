// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Immutable BOOT_DAG app lifecycle grants. Exit notifications are hints;
//! every service attests custody through its own capability before retirement.
pub const SLOTS: [usize; crate::app_catalog::COUNT] = crate::app_catalog::LIFECYCLE_SLOTS;
pub const OP_APP_EXIT: u64 = 0x107;
/// A program names its own window: sixteen bytes of title, little-endian in two words.
/// Display takes it only from the row that owns the surface, and forgets it at the next present.
pub const OP_APP_TITLE: u64 = 0x2D1;
/// A reusable row has a new task: forget the old run, then acknowledge.
pub const OP_APP_REBORN: u64 = 0x10F;
pub const OP_APP_CLOSE: u64 = 0x108;
pub const OP_APP_PRESENT: u64 = 0x109;
/// Combined one-hop window open: app sends this to Shell (arg0=surface, arg1=title_id,
/// arg2=(target_pd<<8)|caps) so Shell registers the frame and forwards a single combined
/// surface-upsert+clear+present to Display instead of four separate app-to-server IPCs.
pub const OP_WINDOW_OPEN_COMBINED: u64 = 0x10B;
pub const CLOSE_SLOTS: [usize;3] = [41,42,43];
/// An app holding unsaved work may decline an ordinary close request once;
/// the user's next Close for that incarnation is sent as confirmed.
pub const OP_APP_CLOSE_DECLINED: u64 = 0x10A;
pub const CLOSE_ASK: u64 = 0;
pub const CLOSE_CONFIRMED: u64 = 1;
pub const DECLINE_UNSAVED: u64 = 1;
/// Cooperative app finish is authorized only by the static shell coordinator.
/// Delivery is not death; services must still attest kernel custody separately.
/// Returns CLOSE_ASK or CLOSE_CONFIRMED.
pub fn close_request(opcode:u64,caller:u32,args:[u64;3],target:u32,task:u32)->Option<u64> {
    (opcode==OP_APP_CLOSE && caller==3 && target!=0 && task!=0
        && args[0]==target as u64 && args[1]==task as u64 && args[2]<=CLOSE_CONFIRMED).then_some(args[2])
}
pub fn close_requested(opcode:u64,caller:u32,args:[u64;3],target:u32,task:u32)->bool {
    close_request(opcode,caller,args,target,task).is_some()
}

pub const SYS_INFO: u64 = 63;
pub const SYS_ACK: u64 = 64;
pub const SYS_RETIRE: u64 = 65;
pub const ROLE_SHELL: u64 = 1;
pub const ROLE_DISPLAY: u64 = 2;
pub const ROLE_FILES: u64 = 4;
pub const ROLE_NET: u64 = 8;
pub const ROLE_BELL: u64 = 16;
pub const REQUIRED_SERVICES: u64 = 31;
pub const OK: u64 = 0;
pub const INVALID: u64 = 1;
pub const RETRY: u64 = 2;
pub const DENIED: u64 = 3;
pub const LIVE: u64 = 5;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CatalogInfo { pub target_pd: u32, pub task_id: u32, pub surface_id: u64, pub coordinator_pd: u32 }
impl CatalogInfo {
    /// Compare authenticated IPC metadata with this already validated held
    /// lifecycle catalog. The numbers are correlation data, not capabilities.
    pub fn is_sender(self, caller_pd:u32, caller_task:u32)->bool {
        caller_pd!=0 && caller_task!=0 && self.target_pd==caller_pd && self.task_id==caller_task
    }
    /// A successful kernel catalog query binds the exact task. Numeric domain
    /// and task identifiers are separate namespaces; zero is never a subject.
    pub fn is_subject(self,target:u32,surface:u64,coordinator:u32)->bool {
        target!=0 && surface!=0 && coordinator!=0 && target!=coordinator
            && self.target_pd==target && self.task_id!=0
            && self.surface_id==surface && self.coordinator_pd==coordinator
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LifecycleInfo { pub target_pd: u32, pub task_id: u32, pub required_mask: u64, pub acked_mask: u64 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetiredPool { pub base: u64, pub length: u64, pub task_id: u32 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitNotice { pub target_pd: u32, pub task_id: u32 }
impl ExitNotice {
    pub fn decode(opcode: u64, caller: u64, args: [u64; 3]) -> Result<Self, u64> {
        if opcode != OP_APP_EXIT || caller != 0 || args[0] == 0 || args[0] > u32::MAX as u64
            || args[1] == 0 || args[1] > u32::MAX as u64 || args[2] != 0 { return Err(INVALID); }
        Ok(Self { target_pd: args[0] as u32, task_id: args[1] as u32 })
    }
}
#[cfg(target_arch = "x86_64")]
fn query(slot: usize, kind: u64) -> Result<[u64;4],u64> {
    let (status,a,b,c,d): (u64,u64,u64,u64,u64);
    unsafe { core::arch::asm!("syscall", inlateout("rax") SYS_INFO => status,
        in("rdi") slot as u64, inlateout("rsi") kind => a,
        lateout("rdx") b, lateout("r10") c, lateout("r8") d,
        out("rcx") _, out("r11") _, options(nostack)); }
    if status != OK { return Err(status); }
    Ok([a,b,c,d])
}
#[cfg(target_arch = "x86_64")]
pub fn catalog(slot: usize) -> Result<CatalogInfo,u64> {
    let r=query(slot,1)?;
    Ok(CatalogInfo { target_pd:u32::try_from(r[0]).map_err(|_|INVALID)?, task_id:u32::try_from(r[1]).map_err(|_|INVALID)?, surface_id:r[2], coordinator_pd:u32::try_from(r[3]).map_err(|_|INVALID)? })
}
#[cfg(target_arch = "x86_64")]
pub fn info(slot: usize) -> Result<LifecycleInfo,u64> {
    let r=query(slot,0)?;
    Ok(LifecycleInfo { target_pd:u32::try_from(r[0]).map_err(|_|INVALID)?, task_id:u32::try_from(r[1]).map_err(|_|INVALID)?, required_mask:r[2], acked_mask:r[3] })
}
#[cfg(target_arch = "x86_64")]
pub fn ack(slot: usize, task_id: u32) -> Result<(),u64> {
    let status:u64;
    unsafe { core::arch::asm!("syscall",inlateout("rax") SYS_ACK=>status,
        in("rdi") slot as u64,inlateout("rsi") task_id as u64=>_,
        lateout("rdx") _,lateout("r10") _,lateout("r8") _,out("rcx") _,out("r11") _,options(nostack)); }
    if status == OK { Ok(()) } else { Err(status) }
}
/// In place of a lifecycle slot: the caller is a service watching the run of a program
/// it serves, not one of the row's fixed holders.
pub const WATCHER: u64 = u64::MAX;
/// Third word of an `OP_APP_EXIT` sent to a watcher (a fixed holder's is 0).
pub const EXIT_WATCHED: u64 = 1;
/// Asks to be told when the run of `caller` ends. Only while this service is answering a
/// call from `caller`. Returns the run's task: the `OP_APP_EXIT` for it carries the same.
#[cfg(target_arch = "x86_64")]
pub fn watch(caller: u32) -> Result<u32,u64> {
    let (status,task): (u64,u64);
    watcher(WATCH,caller,0).and_then(|task|u32::try_from(task).map_err(|_|INVALID))
}
/// What a watcher asks with `SYS_INFO` (third word).
pub const WATCH: u64 = 0;
pub const LEND: u64 = 1;
pub const LEND_WRITE: u64 = 2;
pub const TAKE_BACK: u64 = 3;
/// Pages one run can be lent at a time, by all its watchers together.
pub const LOANS: usize = 16;
#[cfg(target_arch = "x86_64")]
fn watcher(op: u64, caller: u32, word: u64) -> Result<u64,u64> {
    let (status,out): (u64,u64);
    unsafe { core::arch::asm!("syscall",inlateout("rax") SYS_INFO=>status,
        in("rdi") WATCHER,inlateout("rsi") caller as u64=>_,inlateout("rdx") op=>out,
        inlateout("r10") word=>_,lateout("r8") _,out("rcx") _,out("r11") _,options(nostack)); }
    if status == OK { Ok(out) } else { Err(status) }
}
/// Lends the watched run of `caller` one page of this service's own memory (`page`, its
/// address here). Returns the address the program sees it at. The page stays this
/// service's; the kernel hides it from the program when the run ends or on `take_back`.
#[cfg(target_arch = "x86_64")]
pub fn lend(caller: u32, page: u64, write: bool) -> Result<u64,u64> { watcher(if write { LEND_WRITE } else { LEND },caller,page) }
/// Takes back the page `caller` sees at `va`. On return no core reaches it through `caller`.
#[cfg(target_arch = "x86_64")]
pub fn take_back(caller: u32, va: u64) -> Result<(),u64> { watcher(TAKE_BACK,caller,va).map(|_|()) }
/// The watcher has ended what it held for run `task` of `caller`. `LIVE` while it runs.
#[cfg(target_arch = "x86_64")]
pub fn unwatch(caller: u32, task: u32) -> Result<(),u64> {
    let status:u64;
    unsafe { core::arch::asm!("syscall",inlateout("rax") SYS_ACK=>status,
        in("rdi") WATCHER,inlateout("rsi") caller as u64=>_,inlateout("rdx") task as u64=>_,
        lateout("r10") _,lateout("r8") _,out("rcx") _,out("r11") _,options(nostack)); }
    if status == OK { Ok(()) } else { Err(status) }
}
#[cfg(target_arch = "x86_64")]
pub fn retire(slot: usize) -> Result<RetiredPool,u64> {
    let (status,base,length,task): (u64,u64,u64,u64);
    unsafe { core::arch::asm!("syscall",inlateout("rax") SYS_RETIRE=>status,
        in("rdi") slot as u64,lateout("rsi") base,lateout("rdx") length,lateout("r10") task,
        lateout("r8") _,out("rcx") _,out("r11") _,options(nostack)); }
    if status != OK { return Err(status); }
    Ok(RetiredPool { base,length,task_id:u32::try_from(task).map_err(|_|INVALID)? })
}

pub const SYS_FORCE_END: u64 = 80;
/// Shell ends a program run that ignored Close. It still exits and is cleaned up as usual.
#[cfg(target_arch = "x86_64")]
pub fn force_end(slot: usize) -> Result<(),u64> {
    let status: u64;
    unsafe { core::arch::asm!("syscall",inlateout("rax") SYS_FORCE_END=>status,
        in("rdi") slot as u64,out("rcx") _,out("r11") _,lateout("rsi") _,lateout("rdx") _,lateout("r10") _,lateout("r8") _,options(nostack)); }
    if status == OK { Ok(()) } else { Err(status) }
}
/// Host builds have no kernel to ask.
#[cfg(not(target_arch = "x86_64"))]
pub fn force_end(_slot: usize) -> Result<(),u64> { Err(INVALID) }

/// A service applies retirement once, then retries only its own acknowledgement.
/// The terminal identity remains fenced even when ACK delivery is delayed.
pub trait Authority {
    fn catalog(&mut self, slot: usize) -> Result<CatalogInfo,u64>;
    fn info(&mut self, slot: usize) -> Result<LifecycleInfo,u64>;
    fn ack(&mut self, slot: usize, task: u32) -> Result<(),u64>;
}
#[cfg(target_arch="x86_64")]
pub struct KernelAuthority;
#[cfg(target_arch="x86_64")]
impl Authority for KernelAuthority {
    fn catalog(&mut self,s:usize)->Result<CatalogInfo,u64>{catalog(s)}
    fn info(&mut self,s:usize)->Result<LifecycleInfo,u64>{info(s)}
    fn ack(&mut self,s:usize,t:u32)->Result<(),u64>{ack(s,t)}
}
#[derive(Clone,Copy)]
pub struct ServiceCustody { retired: [Option<ExitNotice>;SLOTS.len()], acked:[bool;SLOTS.len()] }
impl ServiceCustody {
    pub const fn new()->Self { Self {retired:[None;SLOTS.len()],acked:[false;SLOTS.len()]} }
    pub fn is_retired(&self,target:u32)->bool {
        self.retired.iter().flatten().any(|n|n.target_pd==target)
    }
    /// Returns Some only for an attested terminal notice (including replay).
    /// No effects occur for a forged hint, live task, or mismatching grant.
    pub fn receive<A:Authority,F:FnMut(ExitNotice)>(&mut self,a:&mut A,
        opcode:u64,caller:u64,args:[u64;3],mut cleanup:F)->Option<(ExitNotice,bool)> {
        let notice=ExitNotice::decode(opcode,caller,args).ok()?;
        for (index,slot) in SLOTS.into_iter().enumerate() {
            let Ok(c)=a.catalog(slot) else {continue};
            if c.target_pd!=notice.target_pd || c.task_id!=notice.task_id {continue}
            let Ok(i)=a.info(slot) else {return None};
            if i.target_pd!=notice.target_pd || i.task_id!=notice.task_id
                || i.required_mask!=REQUIRED_SERVICES {return None}
            if self.retired[index].is_none() {
                self.retired[index]=Some(notice); // fence before releasing service state
                cleanup(notice);
            } else if self.retired[index]!=Some(notice) {return None}
            if self.acked[index] {return None}
            let acked=a.ack(slot,notice.task_id).is_ok();
            self.acked[index]=acked;
            return Some((notice,acked));
        }
        None
    }
    /// A kernel-attested new run of a reusable row: the fence for the old task
    /// lifts only if the row's held grant now reports exactly this task.
    pub fn reborn<A:Authority>(&mut self,a:&mut A,opcode:u64,caller:u64,args:[u64;3])->Option<(ExitNotice,bool)> {
        if opcode!=OP_APP_REBORN {return None}
        let notice=ExitNotice::decode(OP_APP_EXIT,caller,args).ok()?;
        for (index,slot) in SLOTS.into_iter().enumerate() {
            let Ok(c)=a.catalog(slot) else {continue};
            if c.target_pd!=notice.target_pd {continue}
            if c.task_id!=notice.task_id {return None}
            self.retired[index]=None;self.acked[index]=false;
            return Some((notice,a.ack(slot,notice.task_id).is_ok()));
        }
        None
    }
}

/// Immutable BOOT grants for the finite second Quil incarnation.
pub const ACTIVATION_SLOT:usize=44;
pub const SUCCESSOR_CLOSE_SLOT:u64=46;
pub const SUCCESSOR_ROUTE_SLOT:u64=47;
pub const SELF_CATALOG_SLOT:usize=48;
/// Third Quil: separate BOOT image/layout and exact predecessor-bound grant.
pub const QUIL_THIRD_LIFECYCLE_SLOT:usize=54;
pub const QUIL_THIRD_ACTIVATION_SLOT:usize=55;
pub const QUIL_THIRD_CLOSE_SLOT:u64=56;
pub const QUIL_THIRD_ROUTE_SLOT:u64=57;
pub const SPINDLE_ACTIVATION_SLOT:usize=49;
pub const SPINDLE_LIFECYCLE_SLOT:usize=50;
pub const SPINDLE_CLOSE_SLOT:u64=51;
pub const SPINDLE_ROUTE_SLOT:u64=52;
pub const SYS_ACTIVATION:u64=66;
pub const ACTIVATION_RESERVED:u64=0;
pub const ACTIVATION_READY:u64=1;
pub const ACTIVATION_ACTIVE:u64=2;
pub const ACTIVATION_EXHAUSTED:u64=3;
/// A reusable row's last run has been fully cleaned up.
pub const ACTIVATION_REUSABLE:u64=4;
/// A new run is waiting for every service to forget the old one.
pub const ACTIVATION_REBIRTHING:u64=5;
pub const ACTIVATION_SOURCE_PINNED:u64=1<<8;
#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub struct ActivationInfo{pub successor:u32,pub task:u32,pub surface:u64,pub state:u64,pub source_pinned:bool}
impl ActivationInfo{
    pub fn decode(pd:u64,task:u64,surface:u64,flags:u64)->Result<Self,u64>{
        let state=flags&0xff;
        if flags&!(ACTIVATION_SOURCE_PINNED|0xff)!=0 || state>ACTIVATION_REBIRTHING || pd==0 || task==0{return Err(INVALID)}
        Ok(Self{successor:u32::try_from(pd).map_err(|_|INVALID)?,task:u32::try_from(task).map_err(|_|INVALID)?,surface,state,source_pinned:flags&ACTIVATION_SOURCE_PINNED!=0})
    }
}
/// kind0 observes; kind1 consumes the fixed one-shot grant or replays its
/// receipt. No caller supplies a domain, image, address or replacement grant.
#[cfg(target_arch="x86_64")]
pub fn activation(slot:usize,commit:bool)->Result<ActivationInfo,u64>{activation_kind(slot,commit as u64)}
/// Start, or continue, a new run of a reusable row. No caller supplies a domain,
/// image or address; the row's own BOOT grant names all of them.
#[cfg(target_arch="x86_64")]
pub fn rebirth(slot:usize)->Result<ActivationInfo,u64>{activation_kind(slot,2)}
/// Load the file Files just read into a program row. A fresh row then commits as
/// usual; a reusable one continues with `rebirth`.
#[cfg(target_arch="x86_64")]
pub fn load_program(slot:usize,len:u32)->Result<ActivationInfo,u64>{activation_call(slot,3,len as u64)}
#[cfg(target_arch="x86_64")]
fn activation_kind(slot:usize,kind:u64)->Result<ActivationInfo,u64>{activation_call(slot,kind,0)}
#[cfg(target_arch="x86_64")]
fn activation_call(slot:usize,kind:u64,len:u64)->Result<ActivationInfo,u64>{
    let (status,pd,task,surface,state):(u64,u64,u64,u64,u64);
    unsafe{core::arch::asm!("syscall",inlateout("rax") SYS_ACTIVATION=>status,
        in("rdi") slot as u64,inlateout("rsi") kind=>pd,
        inlateout("rdx") len=>task,lateout("r10") surface,lateout("r8") state,
        out("rcx") _,out("r11") _,options(nostack));}
    if status!=OK{return Err(status)}
    ActivationInfo::decode(pd,task,surface,state)
}
