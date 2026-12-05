// SPDX-License-Identifier: GPL-3.0-only
//! Complete app resource runtime; registry, boot mapper and TLB are explicit doubles.
#![allow(dead_code)]
extern crate self as spin;extern crate self as x86_64;extern crate self as sex_pdx;
use std::sync::atomic::{AtomicPtr,AtomicBool,AtomicU64,AtomicUsize,AtomicU32,Ordering};
use std::collections::BTreeMap;
pub struct Mutex<T>(std::sync::Mutex<T>);
impl<T> Mutex<T>{pub const fn new(v:T)->Self{Self(std::sync::Mutex::new(v))}pub fn lock(&self)->std::sync::MutexGuard<'_,T>{self.0.lock().unwrap()}pub fn try_lock(&self)->Option<std::sync::MutexGuard<'_,T>>{self.0.try_lock().ok()}}
#[derive(Clone,Copy)]pub struct VirtAddr(u64);impl VirtAddr{pub fn new(v:u64)->Self{Self(v)}}
pub mod structures{pub mod paging{
 #[derive(Clone,Copy)]pub struct PageTableFlags;
 impl PageTableFlags{pub const PRESENT:Self=Self;pub const USER_ACCESSIBLE:Self=Self;pub const WRITABLE:Self=Self;pub const NO_EXECUTE:Self=Self;}
 impl core::ops::BitOr for PageTableFlags{type Output=Self;fn bitor(self,_:Self)->Self{Self}}
}}
pub mod instructions{pub mod tlb{pub fn flush(va:crate::VirtAddr){crate::FLUSHES.lock().push(va.0);}}}
static FLUSHES:Mutex<Vec<u64>>=Mutex::new(Vec::new());
static LEAVES:Mutex<BTreeMap<u64,usize>>=Mutex::new(BTreeMap::new());
static REGISTRY:[AtomicPtr<capability::ProtectionDomain>;ipc::MAX_DOMAINS]=[const{AtomicPtr::new(core::ptr::null_mut())};ipc::MAX_DOMAINS];
static WAKES:AtomicUsize=AtomicUsize::new(0);
#[macro_export]macro_rules! serial_println{($($arg:tt)*)=>{{let _=format_args!($($arg)*);}};}
#[path="../crates/sex-program-rules/src/app_resource_state.rs"]mod app_resource_state;
#[path="../crates/sex-program-rules/src/app_catalog_state.rs"]mod app_catalog_state;
#[path="../crates/sex-pdx/src/app_catalog.rs"]pub mod app_catalog;
#[path="../crates/sex-pdx/src/organs.rs"]pub mod organs;
#[path="../kernel/src/capability_slot.rs"]mod capability_slot;
#[path="../kernel/src/task_ownership.rs"]pub mod ownership;
#[path="../kernel/src/ipc_v2/inbox.rs"]pub mod inbox;
#[path="../kernel/src/capability_table.rs"]pub mod capability_table;
extern crate alloc;
#[path="../crates/sex-pdx/src/app_lifecycle.rs"]pub mod app_lifecycle;
mod scheduler{
 pub use crate::ownership as task_ownership;
 pub struct Context{pub pd_id:u64,pub pd_ptr:*const crate::capability::ProtectionDomain,pub rip:u64,pub rsp:u64}
 pub struct Task{pub id:u32,pub context:Context,pub state:crate::ownership::TaskOwnership}
 impl Task{pub fn rearm(&mut self,id:u32,entry:u64,stack:u64,pd:&crate::capability::ProtectionDomain){self.id=id;self.context.rip=entry;self.context.rsp=stack;self.context.pd_id=pd.id as u64;self.context.pd_ptr=pd;self.state=crate::ownership::TaskOwnership::new();}}
 pub struct Scheduler;pub static SCHEDULERS:[Scheduler;1]=[Scheduler];
 impl Scheduler{pub fn activate_task(&self,t:*mut Task)->bool{unsafe{if !crate::app_resources::activation_permitted((*t).context.pd_id as u32){return false}(*t).state.activate()}}}
 // Retirement purges stale handoff slots; no per-core handoff exists in this double.
 pub fn purge_handoff_for_pd(_pd:u32)->usize{0}
 pub fn unpark_thread(task:*mut Task){if !task.is_null(){unsafe{(*task).state.wake();}crate::WAKES.fetch_add(1,crate::Ordering::Relaxed);}}
}
// IPC v2 teardown double: no endpoints exist here, so it only ends the object incarnation
// exactly as the production teardown_pd does last.
mod ipc_v2{pub mod syscall{pub fn teardown_pd(pd:u32,_status:u64)->usize{crate::capability_table::OBJECTS.end_incarnation(pd);0}}}
pub mod endpoint{pub const E_CLOSED:u64=0xFFFF_FFFF_FFFF_FFF3;}
mod core_local{pub static INITIALIZED_CORES:crate::AtomicU32=crate::AtomicU32::new(1);pub struct CoreLocal{pub core_id:u32}impl CoreLocal{pub fn get()->Self{Self{core_id:0}}}}
mod interrupts{pub static TICKS:crate::AtomicU64=crate::AtomicU64::new(0);}
// The one service the kernel has given up on (0: none).
mod service_restart{pub static GONE:crate::AtomicU32=crate::AtomicU32::new(0);pub fn gone(pd:u32)->bool{pd!=0&&GONE.load(crate::Ordering::Acquire)==pd}
 pub static RESTARTS:crate::AtomicU32=crate::AtomicU32::new(0);pub fn restarts_of(_:u32)->u32{RESTARTS.load(crate::Ordering::Acquire)}}
mod capability{
 use crate::*;
 #[derive(Clone,Copy)]pub enum CapabilityData{AppLifecycle(app_resource_state::LifecycleGrant),AppActivation(app_resource_state::ActivationGrant),Domain(u32),Other}
 #[derive(Clone,Copy)]pub struct Capability{pub id:u32,pub data:CapabilityData}
 impl CapabilityData{pub const REPLY_TAG:u8=4;pub fn object_tag(&self)->Option<(u8,crate::capability_table::ObjectCap)>{None}pub fn from_object_tag(_:u8,_:crate::capability_table::ObjectCap)->Option<Self>{None}}
 pub struct ProtectionDomain{pub id:u32,pub pku_key:u8,pub main_task:AtomicPtr<scheduler::Task>,pub trampoline_task:AtomicPtr<scheduler::Task>,pub inbox:&'static inbox::Inbox,pub cap_table:*mut capability_table::CapabilityTable,caps:Mutex<Vec<(u32,CapabilityData)>>}
 impl ProtectionDomain{
  pub fn find_capability(&self,slot:u32)->Option<Capability>{self.caps.lock().iter().find(|(s,_)|*s==slot).map(|(s,data)|Capability{id:*s,data:*data})}
  pub fn grant_capability(&self,slot:u64,data:CapabilityData){self.caps.lock().push((slot as u32,data));}
  // Fault injection into the finite host capability table; never a guest API.
  pub fn replace_capability_for_test(&self,slot:u32,data:CapabilityData){
   let mut caps=self.caps.lock();let existing=caps.iter_mut().find(|e|e.0==slot).expect("held test slot");existing.1=data;
  }
  pub fn new(id:u32)->&'static Self{Self::new_key(id,id as u8)}
  pub fn new_key(id:u32,key:u8)->&'static Self{
   let task=Box::into_raw(Box::new(scheduler::Task{id,context:scheduler::Context{pd_id:id as u64,pd_ptr:core::ptr::null(),rip:0x4000,rsp:0},state:ownership::TaskOwnership::new()}));
   let tramp=Box::into_raw(Box::new(scheduler::Task{id:id|0x8000,context:scheduler::Context{pd_id:id as u64,pd_ptr:core::ptr::null(),rip:0,rsp:0},state:ownership::TaskOwnership::new()}));
   let pd=Box::leak(Box::new(Self{id,pku_key:key,main_task:AtomicPtr::new(task),trampoline_task:AtomicPtr::new(tramp),inbox:Box::leak(Box::new(inbox::Inbox::new())),cap_table:capability_table::CapabilityTable::new_boxed(),caps:Mutex::new(Vec::new())}));
   unsafe{(*task).context.pd_ptr=pd;(*tramp).context.pd_ptr=pd;}
   REGISTRY[id as usize].store(pd,Ordering::Release);pd
  }
 }
}
mod ipc{
 pub const MAX_DOMAINS:usize=1024;
 // The kernel's own event, as kernel/src/ipc/mailbox.rs posts it: from domain 0, owed no answer.
 pub fn notify(pd:&crate::capability::ProtectionDomain,kind:u64,args:[u64;3])->bool{let posted=pd.inbox.post([kind,0,args[0],args[1],args[2],0],0,||true);if posted{crate::scheduler::unpark_thread(pd.main_task.load(crate::Ordering::Acquire));}posted}
 pub enum BootPhase{RegistryBuild=1}pub static BOOT_PHASE:core::sync::atomic::AtomicU8=core::sync::atomic::AtomicU8::new(1);
 pub struct Registry;pub static DOMAIN_REGISTRY:Registry=Registry;
 impl Registry{pub fn get(&self,id:u32)->Option<&'static crate::capability::ProtectionDomain>{crate::REGISTRY.get(id as usize).and_then(|p|unsafe{p.load(crate::Ordering::Acquire).as_ref()})}}
}
#[path="../crates/sex-pdx/src/program_store.rs"]pub mod program_store;
#[path="../crates/sex-pdx/src/denim.rs"]pub mod denim;
#[path="../crates/sex-pdx/src/program_memory.rs"]pub mod program_memory;
#[path="../crates/sex-pdx/src/program_code.rs"]pub mod program_code;
#[path="../crates/sex-pdx/src/vm.rs"]pub mod vm;
// Drag VMs (kernel/src/vmx.rs): retire must end a run's VMs; nothing is lent in these cases.
mod vmx{pub static REVOKED:crate::Mutex<Vec<u32>>=crate::Mutex::new(Vec::new());pub fn revoke(pd:u32){REVOKED.lock().push(pd)}pub fn lent(_:u32,_:u64)->bool{false}}
/// The direct map: on the host, frame addresses are host pointers already.
pub struct Hhdm;pub struct HhdmResponse{pub offset:u64}impl Hhdm{pub fn response(&self)->Option<HhdmResponse>{Some(HhdmResponse{offset:0})}}
pub static HHDM_REQUEST:Hhdm=Hhdm;
mod program_workers{pub fn all_dead(_:u32)->bool{true}pub fn end(_:u32){}pub fn spawn(_:&crate::capability::ProtectionDomain,_:u32,_:u32,_:u64,_:u64,_:u64)->Result<u64,u64>{Err(1)}}
pub fn sys_yield(){}
#[path="../crates/sex-pdx/src/program_image.rs"]mod program_image;
mod program_tenancy{pub fn read(_:u32,leaf:u64)->u64{unsafe{core::ptr::read_volatile(leaf as *const u64)}}pub fn restored(_:u32,_:u64,value:u64)->u64{value}pub fn boot_pages(_:u32,_:&[crate::app_resource_state::PrivatePage]){}pub fn adopt(_:u32,_:&[crate::app_resource_state::PrivatePage]){}pub fn release(_:u32){}pub fn arena(_:u32,_:u64,_:u64){}pub fn grant(_:u32,page:crate::app_resource_state::PrivatePage){unsafe{core::ptr::write_volatile(page.leaf as *mut u64,page.expected)}}}
mod smp{pub fn shootdown_covers_all()->bool{crate::core_local::INITIALIZED_CORES.load(crate::Ordering::Acquire)==1}pub mod tlb{pub fn service(){}pub fn flush(va:u64){crate::x86_64::instructions::tlb::flush(crate::VirtAddr::new(va))}pub fn flush_pages(_:usize,pages:impl Iterator<Item=u64>){for va in pages{flush(va)}}}}
mod program_frames{pub static FRAMES:crate::Mutex<Vec<u64>>=crate::Mutex::new(Vec::new());pub fn take()->Option<u64>{FRAMES.lock().pop()}pub fn take_unzeroed()->Option<u64>{take()}pub fn give(frame:u64){FRAMES.lock().push(frame)}pub fn available()->u64{FRAMES.lock().len() as u64}}
mod crash_log{pub fn fault(_:u32,_:u64,_:u64,_:u64,_:u64,_:&str){}}
mod service_memory{pub fn present(_:u32)->u64{0}
 /// Services' own pages in this double: (service, its address) to frame.
 pub static PAGES:crate::Mutex<Vec<(u32,u64,u64)>>=crate::Mutex::new(Vec::new());
 pub fn frame(pd:u32,va:u64)->Option<u64>{PAGES.lock().iter().find(|p|p.0==pd&&p.1==va).map(|p|p.2)}}
mod pixel_pages{pub fn release(_:u32){}}
pub static ALLOCATOR:HeapLock=HeapLock;pub struct HeapLock;impl HeapLock{pub fn lock(&self)->Heap{Heap}}pub struct Heap;impl Heap{pub fn used(&self)->usize{0}}
mod boot_memory{
 pub type ImageCopy=Vec<u8>;
 pub static CANDIDATE:crate::Mutex<Option<Vec<u8>>>=crate::Mutex::new(None);
 pub fn program_image(length:usize)->Option<ImageCopy>{CANDIDATE.lock().as_ref().filter(|b|b.len()==length).cloned()}pub fn reserve_arena(_:u8)->(u64,usize){static NEXT:crate::AtomicU32=crate::AtomicU32::new(0);(0x7000_0000_0000+((NEXT.fetch_add(1,crate::Ordering::Relaxed) as u64)<<32),4096)}pub fn write_frames(address:u64,bytes:&[u8]){unsafe{std::ptr::copy_nonoverlapping(bytes.as_ptr(),address as *mut u8,bytes.len())}}
 pub fn existing_leaf_address(va:u64)->Option<u64>{crate::LEAVES.lock().get(&va).map(|p|*p as u64)}
 pub fn arena_leaf(va:u64,_:u8)->Option<u64>{existing_leaf_address(va)}
 pub fn backing(_:u64)->u64{0}pub fn copy_frame(_:u64,_:u64){}pub fn zero_frame(_:u64){}}
mod memory{
 pub mod va_allocator{pub fn allocate_va(_:usize)->Option<u64>{Some(0x9000_0000)}}
 pub mod manager{
  pub struct Vas;pub static GLOBAL_VAS:crate::Mutex<Option<Vas>>=crate::Mutex::new(Some(Vas));
  impl Vas{pub fn map_physical_range(&mut self,_:crate::VirtAddr,_:u64,_:u64,_:crate::structures::paging::PageTableFlags,_:u8)->Result<(),()>{Ok(())}}
 }
}
mod paging{
 pub static CLOSED:crate::AtomicBool=crate::AtomicBool::new(false);
 pub fn target_cleanup_complete(_:u32)->Result<bool,u64>{Ok(CLOSED.load(crate::Ordering::Acquire))}
}
mod elf{
 pub const PT_LOAD:u32=1;
 #[repr(C)]#[derive(Clone,Copy)]pub struct ElfHeader{pub phoff:u64,pub phentsize:u16,pub phnum:u16}
 #[repr(C)]#[derive(Clone,Copy)]pub struct ProgramHeader{pub p_type:u32,pub p_vaddr:u64,pub p_memsz:u64}
}
#[path="../kernel/src/app_resources.rs"]mod app_resources;
fn fixture_elf()->Vec<u8>{
 let h=elf::ElfHeader{phoff:16,phentsize:core::mem::size_of::<elf::ProgramHeader>()as u16,phnum:1};
 let ph=elf::ProgramHeader{p_type:1,p_vaddr:0x1000,p_memsz:4096};
 let mut bytes=vec![0;16+core::mem::size_of::<elf::ProgramHeader>()];
 unsafe{core::ptr::write_unaligned(bytes.as_mut_ptr()as *mut elf::ElfHeader,h);core::ptr::write_unaligned(bytes.as_mut_ptr().add(16)as *mut elf::ProgramHeader,ph);}bytes
}
#[test]fn actual_lifecycle_checks_all_barriers_retries_hints_then_hands_off_once(){
 use app_resource_state::*;use capability::*;use ownership::{Admission,Phase};
 let services=[3,1,11,13,10];for id in services{ProtectionDomain::new(id);}
 let pager=ProtectionDomain::new(14);let target=ProtectionDomain::new(15);let next=ProtectionDomain::new_key(16,15);
 let mut next_leaves=Box::new([0u64;17]);
 for i in 0..17{let va=if i==0{0x5000_0000}else{0x7101_0000-65536+(i as u64-1)*4096};next_leaves[i]=(0x20000+i as u64*4096)|5|(15u64<<59);LEAVES.lock().insert(va,&mut next_leaves[i]as *mut u64 as usize);}
 // Mock enforcement key is independent of registry identity.
 let base=0x4000_0000;let top=0x7001_0000;let mut leaves=Box::new([0u64;17]);
 for i in 0..17{let va=if i==0{base}else{top-65536+(i as u64-1)*4096};leaves[i]=(0x1000+i as u64*4096)|5|(15u64<<59);LEAVES.lock().insert(va,&mut leaves[i]as *mut u64 as usize);}
 let spindle=ProtectionDomain::new_key(12,12);let spindle_next=ProtectionDomain::new_key(17,12);
 let mut spindle_leaves=Box::new([0u64;17]);let mut spindle_next_leaves=Box::new([0u64;17]);
 for (base,top,pa,leaves) in [(0x6000_0000,0x7201_0000,0x40000,&mut spindle_leaves),(0x6100_0000,0x7301_0000,0x60000,&mut spindle_next_leaves)]{
  for i in 0..17{let va=if i==0{base}else{top-65536+(i as u64-1)*4096};leaves[i]=(pa+i as u64*4096)|5|(12u64<<59);LEAVES.lock().insert(va,&mut leaves[i]as *mut u64 as usize);}
 }
 let third=ProtectionDomain::new_key(18,15);let mut third_leaves=Box::new([0u64;17]);
 for i in 0..17{let va=if i==0{0x6200_0000}else{0x7401_0000-65536+(i as u64-1)*4096};third_leaves[i]=(0x80000+i as u64*4096)|5|(15u64<<59);LEAVES.lock().insert(va,&mut third_leaves[i]as *mut u64 as usize);}
 // Two program rows (catalog targets 41 and 42): 42 is a row that runs again, so it has an arena.
 let _row=ProtectionDomain::new_key(41,10);let program=ProtectionDomain::new_key(42,11);
 let mut row_leaves=Box::new([0u64;34]);
 for (k,(base,top,pa,key)) in [(0x6300_0000u64,0x7501_0000u64,0xA0000u64,10u64),(0x6400_0000,0x7601_0000,0xC0000,11)].into_iter().enumerate(){
  for i in 0..17{let va=if i==0{base}else{top-65536+(i as u64-1)*4096};row_leaves[k*17+i]=(pa+i as u64*4096)|5|(key<<59);LEAVES.lock().insert(va,&mut row_leaves[k*17+i]as *mut u64 as usize);}
 }
 app_resources::plan_boot_apps(&[15,16,12,17,18,41,42]);app_resources::capture_boot_image(15,15,&fixture_elf(),base,top).unwrap();
 app_resources::capture_boot_image(16,15,&fixture_elf(),0x5000_0000,0x7101_0000).unwrap();
 app_resources::capture_boot_image(12,12,&fixture_elf(),0x6000_0000,0x7201_0000).unwrap();
 app_resources::capture_boot_image(17,12,&fixture_elf(),0x6100_0000,0x7301_0000).unwrap();
 app_resources::capture_boot_image(18,15,&fixture_elf(),0x6200_0000,0x7401_0000).unwrap();
 app_resources::capture_boot_image(41,10,&fixture_elf(),0x6300_0000,0x7501_0000).unwrap();
 app_resources::capture_boot_image(42,11,&fixture_elf(),0x6400_0000,0x7601_0000).unwrap();
 app_resources::init(14,3,&[(15,300),(16,301),(12,154),(17,302),(18,307),(41,358),(42,359)],services);
 app_resources::reserve_successor(15,16,3,44);
 app_resources::reserve_successor(16,18,3,55);
 app_resources::reserve_successor(12,17,3,49);
 app_resources::reserve_successor(41,42,3,246);
 let reserved=*next_leaves;assert_eq!(reserved,[0;17]);assert!(!app_resources::activation_permitted(16));assert!(!app_resources::accepts_ipc(16));
 FLUSHES.lock().clear();
 let shell=ipc::DOMAIN_REGISTRY.get(3).unwrap();
 assert_eq!(app_resources::activation(shell,44,0,0),[0,16,16,301,0]);
 assert_eq!(app_resources::activation(shell,44,1,0),[RETRY,0,0,0,0]);
 assert_eq!(app_resources::activation(pager,44,1,0),[INVALID,0,0,0,0]);
 assert_eq!(app_resources::activation(shell,0x1_0000_002c,1,0),[INVALID,0,0,0,0]);
 assert_eq!(app_resources::status(shell,38,1),[0,15,15,300,3]);
 assert_eq!(app_resources::status(shell,38,0),[LIVE,0,0,0,0]);
 assert_eq!(app_resources::status(shell,0x1_0000_0026,1),[INVALID,0,0,0,0]);
 // Watchers: a service may watch only the program it is answering right now.
 let gpu=ProtectionDomain::new_key(53,9);let other=ProtectionDomain::new_key(54,9);let late=ProtectionDomain::new_key(55,9);
 assert_eq!(app_resources::watch(gpu,15),[DENIED,0],"no call from 15 is in flight");
 for holder in [gpu,other,late]{assert!(holder.inbox.post([9,15,0,0,0,1],15,||true));}
 assert_eq!(app_resources::watch(gpu,12),[DENIED,0],"a number names no third party");
 assert!(spindle.inbox.post([9,15,0,0,0,1],15,||true));assert_eq!(app_resources::watch(spindle,15),[DENIED,0],"a program is no watcher");
 assert_eq!(app_resources::watch(gpu,15),[0,15]);assert_eq!(app_resources::watch(gpu,15),[0,15],"asking again is the same watch");
 assert_eq!(app_resources::watch(other,15),[0,15]);assert_eq!(app_resources::watch(late,15),[DENIED,0],"a row has two watchers");
 assert_eq!(app_resources::unwatch(gpu,15,15),LIVE);assert_eq!(app_resources::unwatch(late,15,15),0,"no watch, nothing to end");
 for holder in [gpu,other,late]{assert_eq!(holder.inbox.clear().0,1);}assert_eq!(spindle.inbox.clear().0,1);
 assert_eq!(app_resources::ack(shell,38,15),LIVE);assert_eq!(app_resources::retire(pager,38),[LIVE,0,0,0]);
 assert_eq!(app_resources::retire(shell,38),[DENIED,0,0,0]);
 let task=unsafe{&*target.main_task.load(Ordering::Acquire)};
 assert!(task.state.activate());assert_eq!(task.state.try_admit(||Ok::<(),()>(())),Admission::Published);assert!(task.state.begin_dispatch(0));assert!(task.state.attach(0));
 task.state.exit();assert_eq!(app_resources::status(shell,38,0),[RETRY,0,0,0,0]);app_resources::poll_exit_notifications();assert!(app_resources::accepts_ipc(15));
 assert!(task.state.begin_switch_out(0));unsafe{assert!(task.state.release_after_stack_switch(0));}assert_eq!(task.state.snapshot().phase,Phase::Dead);
 // Simulate a saturated consumer. Retry survives both full queue and accepted
 // notice discarded by a nested wait; ACK alone stops periodic notifications.
 for _ in 0..inbox::MESSAGES{assert!(shell.inbox.post([9,0,0,0,0,0],0,||true));}
 app_resources::poll_exit_notifications();assert!(!app_resources::accepts_ipc(15));assert!(app_resources::accepts_ipc(9));
 // The dead run's watchers are told, marked as watchers, with its task; one answers.
 assert_eq!(gpu.inbox.take(),Some([0x107,0,15,15,1,0]));assert_eq!(other.inbox.take(),Some([0x107,0,15,15,1,0]));
 assert_eq!(app_resources::unwatch(gpu,15,14),0,"another run's number ends nothing");
 assert_eq!(app_resources::unwatch(gpu,15,15),0);assert_eq!(app_resources::unwatch(gpu,15,15),0,"twice is once");
 assert!(gpu.inbox.post([9,15,0,0,0,1],15,||true));assert_eq!(app_resources::watch(gpu,15),[DENIED,0],"a dead run takes no watch");gpu.inbox.clear();
 assert_eq!(shell.inbox.clear(),(inbox::MESSAGES,0));
 interrupts::TICKS.store(15,Ordering::Release);app_resources::poll_exit_notifications();assert!(shell.inbox.take().is_none());
 interrupts::TICKS.store(16,Ordering::Release);app_resources::poll_exit_notifications();assert_eq!(shell.inbox.take(),Some([0x107,0,15,15,0,0]));
 // Re-sends back off: 16 ticks, then 32 (so none at 32, one at 48).
 interrupts::TICKS.store(32,Ordering::Release);app_resources::poll_exit_notifications();assert!(shell.inbox.take().is_none());
 interrupts::TICKS.store(48,Ordering::Release);app_resources::poll_exit_notifications();assert!(shell.inbox.take().is_some());
 assert_eq!(app_resources::ack(shell,38,0x1_0000_000f),DENIED);
 assert_eq!(app_resources::ack(shell,38,15),0);assert_eq!(app_resources::ack(shell,38,15),0);
 interrupts::TICKS.store(200,Ordering::Release);app_resources::poll_exit_notifications();assert!(shell.inbox.take().is_none());
 assert_eq!(app_resources::status(shell,38,0),[0,15,15,31,1]);assert_eq!(app_resources::retire(pager,38),[RETRY,0,0,0]);
 // A holder the kernel has given up on holds nothing of the run: the row does not wait for its ack.
 service_restart::GONE.store(services[4],Ordering::Release);interrupts::TICKS.store(400,Ordering::Release);app_resources::poll_exit_notifications();
 service_restart::GONE.store(0,Ordering::Release);assert_eq!(app_resources::status(shell,38,0),[0,15,15,31,17]);
 for id in &services[1..4]{assert_eq!(app_resources::ack(ipc::DOMAIN_REGISTRY.get(*id).unwrap(),38,15),0);}
 assert_eq!(app_resources::status(shell,38,0),[0,15,15,31,31]);assert_eq!(app_resources::retire(pager,38),[RETRY,0,0,0]);
 paging::CLOSED.store(true,Ordering::Release);let before=*leaves;leaves[16]^=2;
 assert_eq!(app_resources::retire(pager,38),[DENIED,0,0,0]);assert_eq!(leaves[0],before[0]);assert!(FLUSHES.lock().is_empty());leaves[16]=before[16]|0x60;
 assert!(target.inbox.post([9,13,0,0,0,213],13,||true));assert!(target.inbox.answer([1,13,7,0,0,213]));
 let held=unsafe{&*target.cap_table};for _ in 0..3{held.insert(capability::CapabilityData::Other);}held.seal();assert!(!held.holds_none(|_|true));
 let result=[0,0x9000_0000,17*4096,15];assert_eq!(app_resources::retire(pager,38),result);assert!(vmx::REVOKED.lock().contains(&15),"retire ends the run's VMs");assert_eq!(*leaves,[0;17]);assert_eq!(FLUSHES.lock().len(),17);
 assert_eq!(target.inbox.waiting(),0);assert!(!target.inbox.settle(13),"what the run owed went with it");
 // The row went back although `other` never answered: a watcher gates nothing, and is still told.
 other.inbox.clear();interrupts::TICKS.store(100_000,Ordering::Release);app_resources::poll_exit_notifications();
 assert_eq!(other.inbox.take(),Some([0x107,0,15,15,1,0]));assert!(gpu.inbox.take().is_none());
 assert!(held.holds_none(|_|true));for id in 1..=4{assert!(held.find(id).is_none());}
 assert_eq!(app_resources::retire(pager,38),result);assert_eq!(FLUSHES.lock().len(),17);
 assert_eq!(ipc::DOMAIN_REGISTRY.get(15).unwrap().main_task.load(Ordering::Acquire),target.main_task.load(Ordering::Acquire));
 assert_eq!(app_resources::activation(shell,44,0,0),[0,16,16,301,1]);
 core_local::INITIALIZED_CORES.store(2,Ordering::Release);
 assert_eq!(app_resources::activation(shell,44,1,0),[DENIED,0,0,0,0]);assert_eq!(*next_leaves,[0;17]);
 core_local::INITIALIZED_CORES.store(1,Ordering::Release);
 let next_task=next.main_task.load(Ordering::Acquire);
 unsafe{(*next_task).context.pd_id=15;}
 assert_eq!(app_resources::activation(shell,44,1,0),[DENIED,0,0,0,0]);assert_eq!(*next_leaves,[0;17]);
 unsafe{(*next_task).context.pd_id=16;}
 next_leaves[16]=1;let before=FLUSHES.lock().len();
 assert_eq!(app_resources::activation(shell,44,1,0),[DENIED,0,0,0,0]);assert_eq!(next_leaves[0],0);assert_eq!(FLUSHES.lock().len(),before);next_leaves[16]=0;
 assert_eq!(app_resources::activation(shell,44,1,0),[0,16,16,301,2]);
 assert!(next_leaves.iter().all(|p|*p!=0));assert!(app_resources::accepts_ipc(16));assert!(!app_resources::accepts_ipc(15));
 assert_eq!(unsafe{(*next_task).state.snapshot().phase},Phase::Detached);
 let before=FLUSHES.lock().len();assert_eq!(app_resources::activation(shell,44,1,0),[0,16,16,301,2]);assert_eq!(FLUSHES.lock().len(),before);
 // A watcher lends the live run a page of its own memory; only the lender takes it back.
 let mut lent_leaf=Box::new(0u64);let lent_va=0x7000_0000_0000u64+(4096-16)*4096;LEAVES.lock().insert(lent_va,&mut *lent_leaf as *mut u64 as usize);
 service_memory::PAGES.lock().push((53,0xA000,0x55000));let seen=|write:u64|0x55000|5|(write<<1)|(11u64<<59)|(1<<63);
 for holder in [gpu,other]{assert!(holder.inbox.post([9,42,0,0,0,1],42,||true));}
 assert_eq!(app_resources::lend(gpu,42,0xA000,true),[DENIED,0],"only a watcher lends");
 assert_eq!(app_resources::watch(gpu,42),[0,42]);assert_eq!(app_resources::watch(other,42),[0,42]);
 assert_eq!(app_resources::lend(gpu,42,0xB000,true),[INVALID,0],"only a page of its own");
 assert_eq!(app_resources::lend(other,42,0xA000,true),[INVALID,0],"not another service's page");
 assert_eq!(app_resources::lend(gpu,42,0xA000,true),[0,lent_va]);assert_eq!(*lent_leaf,seen(1));
 let flushed=FLUSHES.lock().len();assert_eq!(app_resources::take_back(other,42,lent_va),DENIED);assert_eq!(*lent_leaf,seen(1));
 assert_eq!(app_resources::take_back(gpu,42,lent_va+1),INVALID);assert_eq!(app_resources::take_back(gpu,42,lent_va-4096),INVALID);
 assert_eq!(app_resources::take_back(gpu,42,lent_va),0);assert_eq!(*lent_leaf,0);assert_eq!(FLUSHES.lock().len(),flushed+1,"gone from every core");
 assert_eq!(app_resources::take_back(gpu,42,lent_va),0,"twice is once");assert_eq!(FLUSHES.lock().len(),flushed+1);
 // A lender that started again lent nothing: its last run's loan ends at the next scan.
 assert_eq!(app_resources::lend(gpu,42,0xA000,false),[0,lent_va]);assert_eq!(*lent_leaf,seen(0));
 service_restart::RESTARTS.store(1,Ordering::Release);app_resources::poll_exit_notifications();assert_eq!(*lent_leaf,0);
 assert_eq!(app_resources::lend(gpu,42,0xA000,false),[0,lent_va]);assert_eq!(*lent_leaf,seen(0));
 for holder in [gpu,other]{holder.inbox.clear();}
 // The run is dead: what it was lent is out of its sight before anyone is told, and the frame is still the lender's.
 let lent_task=unsafe{&*program.main_task.load(Ordering::Acquire)};
 assert!(lent_task.state.activate());assert_eq!(lent_task.state.try_admit(||Ok::<(),()>(())),Admission::Published);assert!(lent_task.state.begin_dispatch(0));assert!(lent_task.state.attach(0));
 lent_task.state.exit();app_resources::poll_exit_notifications();assert_eq!(*lent_leaf,seen(0),"still on a core: nothing changes yet");
 assert!(lent_task.state.begin_switch_out(0));unsafe{assert!(lent_task.state.release_after_stack_switch(0));}
 let flushed=FLUSHES.lock().len();app_resources::poll_exit_notifications();assert_eq!(*lent_leaf,0);assert_eq!(FLUSHES.lock().len(),flushed+1);
 assert_eq!(gpu.inbox.take(),Some([0x107,0,42,42,1,0]));assert!(gpu.inbox.post([9,42,0,0,0,1],42,||true));
 assert_eq!(app_resources::lend(gpu,42,0xA000,false),[DENIED,0],"a dead run is lent nothing");
 assert_eq!(service_memory::frame(53,0xA000),Some(0x55000));assert!(program_frames::FRAMES.lock().iter().all(|f|*f!=0x55000));
 for holder in [gpu,other]{holder.inbox.clear();}
 // Old task custody is still permanently dead; receipt replay after successor
 // death reports exhaustion and cannot resurrect either identity.
 unsafe{(*next_task).state.exit();}app_resources::poll_exit_notifications();
 assert_eq!(app_resources::activation(shell,44,1,0),[0,16,16,301,3]);
 assert_eq!(unsafe{(*next_task).state.snapshot().phase},Phase::Dead);assert_eq!(task.state.snapshot().phase,Phase::Dead);

 // A third subject cannot skip second-incarnation cleanup, reuse its leaves,
 // or turn either consumed receipt back into an activation.
 assert_eq!(app_resources::activation(shell,55,0,0),[0,18,18,307,0]);
 assert_eq!(app_resources::activation(shell,55,1,0),[RETRY,0,0,0,0]);assert_eq!(*third_leaves,[0;17]);
 for id in &services[..4]{assert_eq!(app_resources::ack(ipc::DOMAIN_REGISTRY.get(*id).unwrap(),39,16),0);}
 assert_eq!(app_resources::retire(pager,39)[0],RETRY);
 assert_eq!(app_resources::activation(shell,55,1,0),[RETRY,0,0,0,0]);
 assert_eq!(app_resources::ack(ipc::DOMAIN_REGISTRY.get(services[4]).unwrap(),39,16),0);
 assert_eq!(app_resources::retire(pager,39)[0],0);assert_eq!(*next_leaves,[0;17]);
 assert_eq!(app_resources::activation(shell,55,0,0),[0,18,18,307,1]);
 assert_eq!(app_resources::activation(shell,55,1,0),[0,18,18,307,2]);
 assert!(third_leaves.iter().all(|p|*p!=0));assert!(!app_resources::accepts_ipc(16));assert!(app_resources::accepts_ipc(18));
 let task18=third.main_task.load(Ordering::Acquire);unsafe{(*task18).state.exit();}app_resources::poll_exit_notifications();
 for id in services{assert_eq!(app_resources::ack(ipc::DOMAIN_REGISTRY.get(id).unwrap(),50,18),0);}
 assert_eq!(app_resources::retire(pager,50)[0],0);assert_eq!(*third_leaves,[0;17]);
 let before=FLUSHES.lock().len();
 assert_eq!(app_resources::activation(shell,44,1,0),[0,16,16,301,3]);
 assert_eq!(app_resources::activation(shell,55,1,0),[0,18,18,307,3]);
 assert_eq!(FLUSHES.lock().len(),before);assert!(!app_resources::accepts_ipc(18));

 // A second logical app consumes only its own reserved identity/grant, even
 // after the first pair has exhausted its receipt.
 assert_eq!(app_resources::activation(shell,49,0,0),[0,17,17,302,0]);
 assert_eq!(app_resources::activation(shell,49,1,0),[RETRY,0,0,0,0]);assert_eq!(*spindle_next_leaves,[0;17]);
 let spindle_task=spindle.main_task.load(Ordering::Acquire);unsafe{(*spindle_task).state.exit();}app_resources::poll_exit_notifications();
 for id in services{assert_eq!(app_resources::ack(ipc::DOMAIN_REGISTRY.get(id).unwrap(),40,12),0);}
 assert_eq!(app_resources::retire(pager,40)[0],0);assert_eq!(*spindle_leaves,[0;17]);
 assert_eq!(app_resources::activation(shell,49,0,0),[0,17,17,302,1]);
 assert_eq!(app_resources::activation(shell,44,1,0),[0,16,16,301,3]);assert_eq!(*spindle_next_leaves,[0;17]);
 assert_eq!(app_resources::activation(shell,49,1,0),[0,17,17,302,2]);let before=FLUSHES.lock().len();
 assert_eq!(app_resources::activation(shell,49,1,0),[0,17,17,302,2]);assert_eq!(FLUSHES.lock().len(),before);
 assert!(app_resources::accepts_ipc(17));assert!(!app_resources::accepts_ipc(12));assert!(!app_resources::accepts_ipc(16));
 let task17=spindle_next.main_task.load(Ordering::Acquire);unsafe{(*task17).state.exit();}app_resources::poll_exit_notifications();
 for id in services{assert_eq!(app_resources::ack(ipc::DOMAIN_REGISTRY.get(id).unwrap(),45,17),0);}
 assert_eq!(app_resources::retire(pager,45)[0],0);assert_eq!(*spindle_next_leaves,[0;17]);
 assert_eq!(app_resources::activation(shell,49,1,0),[0,17,17,302,3]);

}


#[test]
fn actual_boot_capture_joins_independent_registered_predecessor_tasks(){
 // Each case runs in its own host process: the actual production BOOT registry
 // and APPS backing are one-shot and must not be reset/rebound by a test helper.
 const CASE:&str="SEXOS_CATALOG_CAPTURE_CASE";
 let Ok(case)=std::env::var(CASE)else{
  for case in ["valid","forged-predecessor-grant","wrong-current-pointer","replaced-main","changed-task"]{
   let output=std::process::Command::new(std::env::current_exe().unwrap())
    .args(["--exact","actual_boot_capture_joins_independent_registered_predecessor_tasks","--test-threads=1","--nocapture"])
    .env(CASE,case).output().unwrap();
   assert!(output.status.success(),"case {case}: {}{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
  }
  return;
 };
 use capability::{ProtectionDomain,CapabilityData};use app_resource_state::{LifecycleGrant,QUERY};
 assert_eq!(app_catalog::TARGETS,[9,12,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79]);
 for pd in 1..=79{
  let key=app_catalog::by_target(pd).map_or(pd as u8,|r|if r.app==app_catalog::App::Program{organs::program_key(r.ordinal)}else{app_catalog::boot_incarnation(r.app).target as u8});
  let domain=ProtectionDomain::new_key(pd,key);
  // Deliberately distinct task namespace, with the actual context pointer
  // established by new_key. The production capturer reads these Task objects.
  unsafe{(*domain.main_task.load(Ordering::Acquire)).id=pd*10;}
 }
 assert_eq!(REGISTRY.iter().filter(|p|!p.load(Ordering::Acquire).is_null()).count(),79);
 app_resources::plan_boot_apps(&app_catalog::TARGETS);
 let mut owned_leaves=Vec::new();
 for(index,row)in app_catalog::INCARNATIONS.iter().enumerate(){
  let key=if row.app==app_catalog::App::Program{organs::program_key(row.ordinal)}else{app_catalog::boot_incarnation(row.app).target as u8};
  let base=0x4000_0000+index as u64*0x10_0000;let top=base+0x3_0000;
  let mut leaves=Box::new([0u64;17]);
  for page in 0..17{let va=if page==0{base}else{top-65536+(page as u64-1)*4096};
   leaves[page]=(0x10_0000+index as u64*0x2_0000+page as u64*4096)|5|((key as u64)<<59);
   LEAVES.lock().insert(va,&mut leaves[page]as *mut u64 as usize);
  }
  app_resources::capture_boot_image(row.target,key,&fixture_elf(),base,top).unwrap();owned_leaves.push(leaves);
 }
 app_resources::init(14,3,&app_catalog::CONTENT,[3,1,11,13,10]);
 let shell=ipc::DOMAIN_REGISTRY.get(3).unwrap();
 for row in app_catalog::INCARNATIONS{
  let pd=ipc::DOMAIN_REGISTRY.get(row.target).unwrap();let actual_task=unsafe{(*pd.main_task.load(Ordering::Acquire)).id};
  pd.grant_capability(app_lifecycle::SELF_CATALOG_SLOT as u64,CapabilityData::AppLifecycle(LifecycleGrant{target_pd:row.target,task_id:actual_task,holder_pd:row.target,rights:QUERY,ack_bit:0}));
  for slot in [row.close_slot,row.route_slot]{if let Some(cap)=shell.find_capability(slot as u32){assert!(matches!(cap.data,CapabilityData::Domain(target)if target==row.target));}else{shell.grant_capability(slot,CapabilityData::Domain(row.target));}}
  if let Some(predecessor)=app_catalog::predecessor(&row){app_resources::reserve_successor(predecessor.target,row.target,3,row.activation_slot.unwrap());}
 }
 let original=ipc::DOMAIN_REGISTRY.get(15).unwrap();
 match case.as_str(){
  "valid"=>{},
  "forged-predecessor-grant"=>{let CapabilityData::AppActivation(mut grant)=shell.find_capability(156).unwrap().data else{panic!("actual activation grant")};
   assert_eq!((grant.predecessor,grant.predecessor_task,grant.successor,grant.successor_task),(15,150,30,300));
   grant.predecessor_task=15;shell.replace_capability_for_test(156,CapabilityData::AppActivation(grant));},
  "wrong-current-pointer"=>unsafe{(*original.main_task.load(Ordering::Acquire)).context.pd_ptr=ipc::DOMAIN_REGISTRY.get(30).unwrap();},
  "replaced-main"=>{original.main_task.store(ipc::DOMAIN_REGISTRY.get(30).unwrap().main_task.load(Ordering::Acquire),Ordering::Release);},
  "changed-task"=>unsafe{(*original.main_task.load(Ordering::Acquire)).id=151;},
  _=>panic!("unrecognized isolated capture case"),
 }
 let checked=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||app_resources::audit_boot_catalog(3)));
 assert_eq!(checked.is_ok(),case=="valid","actual production capture case={case}");
 if let Err(payload)=checked{
  let message=payload.downcast_ref::<String>().map(String::as_str).or_else(||payload.downcast_ref::<&str>().copied()).expect("diagnostic panic");
  let expected=match case.as_str(){
   "forged-predecessor-grant"=>"ActivationPredecessorTask",
   "wrong-current-pointer"=>"TaskDomainPointer",
   "replaced-main"=>"BOOT_CATALOG_MAIN",
   "changed-task"=>"BOOT_CATALOG_CAPTURED_TASK",
   _=>unreachable!(),
  };
  assert!(message.contains(expected),"case {case} failed for an unrelated reason: {message}");
 }
 assert_eq!(owned_leaves.len(),61);
}

#[test]
fn source_constraint_checks_the_private_copy_not_a_filename_or_mutable_buffer(){
    use app_resource_state::{ImageSource,DENIED,INVALID};
    static APPROVED:&[u8]=b"trusted immutable boot image";
    let source=unsafe{ImageSource::boot_private(APPROVED.as_ptr() as usize,APPROVED.len())};
    *boot_memory::CANDIDATE.lock()=Some(APPROVED.to_vec());
    let copy=app_resources::checked_program_image(APPROVED.len(),Some(source)).unwrap();
    // Files can change its input only; the approved private copy remains owned.
    boot_memory::CANDIDATE.lock().as_mut().unwrap()[0]^=1;
    assert_eq!(&copy[..],APPROVED);
    assert!(matches!(app_resources::checked_program_image(APPROVED.len(),Some(source)),Err(DENIED)));
    assert!(matches!(app_resources::checked_program_image(APPROVED.len()-1,Some(source)),Err(INVALID)));
    let arbitrary=app_resources::checked_program_image(APPROVED.len(),None).unwrap();
    assert_ne!(&arbitrary[..],APPROVED,"ordinary unrestricted source must remain available");
    *boot_memory::CANDIDATE.lock()=None;
}
