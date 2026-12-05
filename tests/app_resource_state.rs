#![allow(dead_code)]
extern crate alloc;
extern crate self as sex_pdx;
#[path="../crates/sex-pdx/src/app_catalog.rs"]pub mod app_catalog;
#[path="../crates/sex-pdx/src/program_store.rs"]pub mod program_store;
#[path="../crates/sex-pdx/src/denim.rs"]pub mod denim;
#[path="../crates/sex-program-rules/src/app_resource_state.rs"] mod production;
use production::*;
use std::cell::RefCell;
fn page(va:u64,leaf:u64,pa:u64)->PrivatePage{PrivatePage{va,leaf,expected:pa|5|(15u64<<59)}}
#[test]fn final_elf_flags_preserve_own_pkey_and_permissions(){
 let before=0x8000000000000007;for pkey in 0..16 {let flags=final_elf_flags(before,pkey);assert_eq!((flags>>59)&15,pkey as u64);assert_eq!(flags&!(15<<59),before);}
}
#[test]fn loader_final_flags_regression_detects_pkey_loss(){
 let initial=final_elf_flags(7,15);let old_final=0x8000000000000005;
 assert_ne!((initial>>59)&15,(old_final>>59)&15);
 assert_eq!((final_elf_flags(old_final,15)>>59)&15,15);
 assert_eq!(final_elf_flags(old_final,15)&2,0);
}
#[test]fn role_ack_is_exact_holder_task_and_single_role(){
 let grant=LifecycleGrant{target_pd:15,task_id:77,holder_pd:3,rights:QUERY|ACK,ack_bit:1};
 assert_eq!(grant.authorize(3,15,77,ACK),Ok(()));
 for (holder,target,task,right) in [(1,15,77,ACK),(3,9,77,ACK),(3,15,78,ACK),(3,15,77,RETIRE)]{assert_eq!(grant.authorize(holder,target,task,right),Err(DENIED));}
 for bit in [0,3,32,255]{assert_eq!(LifecycleGrant{ack_bit:bit,..grant}.authorize(3,15,77,ACK),Err(DENIED));}
}
#[test]fn all_private_pages_preflight_before_first_clear(){
 let pages=[page(0x4000,1,0x1000),page(0x5000,2,0x2000)];let writes=RefCell::new(Vec::new());
 let result=retire_private_pages(&pages,|leaf|if leaf==1{pages[0].expected}else{pages[1].expected^2},|leaf|writes.borrow_mut().push(leaf),|_|panic!("flush on failure"));
 assert_eq!(result,Err(DENIED));assert!(writes.borrow().is_empty());
}
#[test]fn stale_physical_pkey_and_execute_permissions_are_denied(){
 let p=page(0x4000,1,0x1000);for xor in [4096,1<<59,1<<63,2,4]{assert_eq!(retire_private_pages(&[p],|_|p.expected^xor,|_|panic!("clear mismatch"),|_|panic!("flush mismatch")),Err(DENIED));}
}
#[test]fn accessed_dirty_allowed_clear_flush_every_page_before_handoff(){
 let pages=[page(0x4000,1,0x1000),page(0x5000,2,0x2000)];let events=RefCell::new(Vec::new());
 let count=retire_private_pages(&pages,|leaf|pages[(leaf-1)as usize].expected|0x60,|leaf|events.borrow_mut().push(("clear",leaf)),|va|events.borrow_mut().push(("flush",va))).unwrap();
 events.borrow_mut().push(("handoff",count as u64));assert_eq!(*events.borrow(),vec![("clear",1),("flush",0x4000),("clear",2),("flush",0x5000),("handoff",2)]);
}
#[test]fn duplicate_physical_or_virtual_or_leaf_identity_cannot_retire(){
 let a=page(0x4000,1,0x1000);
 for b in [page(0x4000,2,0x2000),page(0x5000,1,0x2000),page(0x5000,2,0x1000)]{
 assert_eq!(retire_private_pages(&[a,b],|leaf|if leaf==1{a.expected}else{b.expected},|_|panic!("clear alias"),|_|panic!("flush alias")),Err(DENIED));}
}
#[test]fn query_only_observer_cannot_ack_or_retire(){
 let grant=production::LifecycleGrant{target_pd:12,task_id:12,holder_pd:7,rights:production::QUERY,ack_bit:0};
 assert_eq!(grant.authorize(7,12,12,production::QUERY),Ok(()));
 assert_eq!(grant.authorize(7,12,12,production::ACK),Err(production::DENIED));
 assert_eq!(grant.authorize(7,12,12,production::RETIRE),Err(production::DENIED));
}
#[test]fn activation_grant_binds_holder_logical_incarnation_and_both_tasks(){
 let g=ActivationGrant{image_source:None,holder:3,logical_app:9,incarnation:2,predecessor:9,predecessor_task:91,successor:16,successor_task:161};
 assert_eq!(g.authorize(3,9,91,16,161,Incarnation::original(9),Incarnation{logical_app:9,number:2}),Ok(()));
 for (h,p,t,n,nt) in [(1,9,91,16,161),(3,12,91,16,161),(3,9,92,16,161),(3,9,91,17,161),(3,9,91,16,162),(3,9,91,9,161)]{
  assert_eq!(g.authorize(h,p,t,n,nt,Incarnation::original(9),Incarnation{logical_app:9,number:2}),Err(DENIED));
 }
 assert_eq!(ActivationGrant{incarnation:3,..g}.authorize(3,9,91,16,161,Incarnation::original(9),Incarnation{logical_app:9,number:2}),Err(DENIED));
 assert_eq!(ActivationGrant{logical_app:0,..g}.authorize(3,9,91,16,161,Incarnation::original(9),Incarnation{logical_app:9,number:2}),Err(DENIED));
}
#[test]fn successor_all_absent_leaves_preflight_before_any_restore(){
 let pages=[page(0x4000,1,0x1000),page(0x5000,2,0x2000)];let writes=RefCell::new(Vec::new());
 assert_eq!(restore_reserved_pages(&pages,|leaf|if leaf==2{0x60}else{0},|l,v|writes.borrow_mut().push((l,v)),|_|panic!("flush failed preflight")),Err(DENIED));
 assert!(writes.borrow().is_empty());
}
#[test]fn successor_restore_exact_boot_frames_flags_then_flushes(){
 let pages=[page(0x4000,1,0x1000),page(0x5000,2,0x2000)];let events=RefCell::new(Vec::new());
 assert_eq!(restore_reserved_pages(&pages,|_|0,|l,v|events.borrow_mut().push((l,v)),|va|events.borrow_mut().push((va,0))),Ok(2));
 assert_eq!(*events.borrow(),vec![(1,pages[0].expected),(0x4000,0),(2,pages[1].expected),(0x5000,0)]);
}
#[test]fn successor_rejects_aliases_and_empty_reservation(){
 let p=page(0x4000,1,0x1000);
 assert_eq!(restore_reserved_pages(&[],|_|0,|_,_|panic!(),|_|panic!()),Err(INVALID));
 for q in [page(0x4000,2,0x2000),page(0x5000,1,0x2000),page(0x5000,2,0x1000)]{
  assert_eq!(restore_reserved_pages(&[p,q],|_|0,|_,_|panic!(),|_|panic!()),Err(DENIED));
 }
}
#[test]fn activation_chain_binds_boot_family_ordinal_and_cannot_skip_or_wrap(){
 let old=Incarnation{logical_app:9,number:2};let new=old.next().unwrap();
 let g=ActivationGrant{image_source:None,holder:3,logical_app:9,incarnation:3,predecessor:16,predecessor_task:161,successor:18,successor_task:181};
 assert_eq!(g.authorize(3,16,161,18,181,old,new),Ok(()));
 for (old,new) in [(Incarnation{logical_app:12,..old},new),(old,Incarnation{logical_app:12,..new}),
  (Incarnation{number:1,..old},new),(old,Incarnation{number:4,..new}),
  (Incarnation{number:u32::MAX,..old},Incarnation{number:0,..new}),
  (Incarnation::EMPTY,new)] {
  assert_eq!(g.authorize(3,16,161,18,181,old,new),Err(DENIED));
 }
 for bad in [ActivationGrant{logical_app:12,..g},ActivationGrant{incarnation:2,..g},ActivationGrant{incarnation:4,..g}] {
  assert_eq!(bad.authorize(3,16,161,18,181,old,new),Err(DENIED));
 }
 assert_eq!(Incarnation{logical_app:9,number:u32::MAX}.next(),None);
 assert_eq!(Incarnation::EMPTY.next(),None);
}

#[test]fn exact_boot_source_denies_prefix_suffix_and_single_byte_replacement(){
 static APPROVED:&[u8]=b"one immutable boot source";
 let source=unsafe{ImageSource::boot_private(APPROVED.as_ptr() as usize,APPROVED.len())};
 assert!(source.matches(APPROVED));
 assert!(!source.matches(&APPROVED[..APPROVED.len()-1]));
 let mut longer=APPROVED.to_vec();longer.push(0);assert!(!source.matches(&longer));
 for i in 0..APPROVED.len(){let mut changed=APPROVED.to_vec();changed[i]^=1;assert!(!source.matches(&changed));}
}
/// Host model of a heap page's leaf through Denim: lent, out (marker), back, retired.
#[test]fn denim_page_goes_out_and_back_and_retires_in_either_state(){
 use sex_pdx::denim::{out_marker,is_out};
 let heap=|pa:u64|PrivatePage{va:0x4000,leaf:1,expected:pa|7|(8u64<<59)|(1<<63)};
 let mut p=heap(0x9000);let mut leaf=p.expected|0x60;
 // Code, another key and a changed frame stay.
 for bad in [p.expected&!(1<<63),p.expected&!2,(p.expected&!(15<<59))|(5<<59),p.expected^0x1000]{
  let mut q=p;assert_eq!(take_out(&mut q,42,8,bad,|_,_|panic!("no swap")),Err(DENIED));assert_eq!(q,p);}
 // A dirty bit set under the call retries, with nothing changed.
 let mut q=p;assert_eq!(take_out(&mut q,42,8,leaf,|_,_|false),Err(RETRY));assert_eq!(q,p);
 assert_eq!(take_out(&mut p,42,8,leaf,|old,new|{assert_eq!(old,leaf);leaf=new;true}),Ok(0x9000));
 assert!(is_out(p.expected)&&leaf==out_marker(42)&&leaf&1==0);
 // Out twice, or back into another row's marker, is refused.
 assert_eq!(take_out(&mut p,42,8,leaf,|_,_|panic!("no swap")),Err(DENIED));
 let mut q=p;assert_eq!(bring_in(&mut q,43,8,leaf,0xA000),Err(DENIED));
 // Retire finds the exact marker; two pages out at once are still distinct.
 let mut r=heap(0xB000);r.va=0x5000;r.leaf=2;let mut leaf2=r.expected;
 take_out(&mut r,42,8,leaf2,|_,new|{leaf2=new;true}).unwrap();
 assert_eq!(retire_private_pages(&[p,r],|l|if l==1{leaf}else{leaf2},|_|{},|_|{}),Ok(2));
 assert_eq!(retire_private_pages(&[p],|_|0,|_|panic!("cleared marker"),|_|{}),Err(DENIED));
 // Back in a new frame: the leaf is the page lent again, and retires as one.
 let value=bring_in(&mut p,42,8,leaf,0xA000).unwrap();leaf=value;
 assert_eq!(value,0xA000|7|(8u64<<59)|(1<<63));assert!(!is_out(p.expected));
 assert_eq!(retire_private_pages(&[p,r],|l|if l==1{leaf|0x20}else{leaf2},|_|{},|_|{}),Ok(2));
 assert_eq!(bring_in(&mut p,42,8,leaf,0xC000),Err(DENIED));
}
/// Drag: a VM loan takes only frames lent as given, and never a Denim marker.
#[test]fn vm_loan_takes_present_heap_frames_and_sends_markers_to_denim(){
 use sex_pdx::denim::out_marker;
 let p=PrivatePage{va:0x4000,leaf:1,expected:0x9000|7|(8u64<<59)|(1<<63)};
 // Touched pages lend as they are: accessed and dirty are the hardware's.
 for leaf in [p.expected,p.expected|0x20,p.expected|0x60]{assert_eq!(loan(&p,leaf,true),Loan::Frame(0x9000));}
 // A nonpresent, read-only (for a writing guest), rekeyed or moved page is refused.
 for leaf in [p.expected&!1,p.expected^0x1000,(p.expected&!(15<<59))|(5<<59),0]{assert_eq!(loan(&p,leaf,false),Loan::Refused,"{leaf:#x}");}
 let ro=PrivatePage{expected:p.expected&!2,..p};assert_eq!(loan(&ro,ro.expected,true),Loan::Refused);assert_eq!(loan(&ro,ro.expected,false),Loan::Frame(0x9000));
 // Out with Denim: the leaf names the row (target 42 → 0x2a600), never a frame.
 let mut out=p;let mut leaf=p.expected;take_out(&mut out,42,8,leaf,|_,new|{leaf=new;true}).unwrap();
 assert_eq!(leaf,out_marker(42));
 for writable in [false,true]{assert_eq!(loan(&out,leaf,writable),Loan::Out);assert_eq!(loan(&p,leaf,writable),Loan::Out);}
}
/// Drag and Denim at once, in the kernel's lock order (program table, then VMs): a frame
/// a VM maps never goes back while the loan stands, and every page ends lent or out.
#[test]fn vm_loans_and_denim_never_share_a_frame(){
 use std::sync::{Arc,Mutex};
 #[derive(Default)]struct Vms{loans:Vec<u64>}
 struct Table{pages:Vec<(PrivatePage,u64)>,freed:Vec<u64>}
 for round in 0..200{
  let pages=(0..8u64).map(|i|{let p=PrivatePage{va:0x4000+i*4096,leaf:i+1,expected:(0x10000+i*4096)|7|(8u64<<59)|(1<<63)};(p,p.expected)}).collect();
  let table=Arc::new(Mutex::new(Table{pages,freed:vec![]}));let vms=Arc::new(Mutex::new(Vms::default()));
  let (t,v)=(table.clone(),vms.clone());
  let drag=std::thread::spawn(move||{for i in (0..8).rev(){
   // lend: the frame is read and the loan recorded under the table.
   let t=t.lock().unwrap();let (p,leaf)=t.pages[i];
   if let Loan::Frame(f)=loan(&p,leaf,true){v.lock().unwrap().loans.push(f);}
  }});
  let (t,v)=(table.clone(),vms.clone());
  let denim=std::thread::spawn(move||{for i in 0..8{
   // denim_out: the table, then `vmx::lent`, then the frame goes back.
   let mut t=t.lock().unwrap();let frame=t.pages[i].0.expected&PHYSICAL_MASK;
   if v.lock().unwrap().loans.contains(&frame){continue}
   let (mut p,mut leaf)=t.pages[i];
   if let Ok(f)=take_out(&mut p,42,8,leaf,|_,new|{leaf=new;true}){t.pages[i]=(p,leaf);t.freed.push(f);}
   if round%3==0{drop(t);std::thread::yield_now();}
  }});
  drag.join().unwrap();denim.join().unwrap();
  let (t,v)=(table.lock().unwrap(),vms.lock().unwrap());
  for f in &v.loans{assert!(!t.freed.contains(f),"round {round}: frame {f:#x} lent and freed");}
  assert_eq!(v.loans.len()+t.freed.len(),8,"round {round}: every page is lent or out");
 }
}
/// The lock order the two tests above model is the kernel's: `vmx` takes its VM lock only
/// inside `heap_frames`'s closure, and the program table calls into `vmx` under the table.
#[test]fn vm_lock_is_taken_after_the_program_table(){
 let vmx=include_str!("../kernel/src/vmx.rs");let res=include_str!("../kernel/src/app_resources.rs");
 let lend=&vmx[vmx.find("fn lend(").unwrap()..];let lend=&lend[..lend.find("\n}\n").unwrap()];
 let (frames,lock)=(lend.find("heap_frames(").unwrap(),lend.find("VMS.lock()").unwrap());
 assert!(frames<lock,"lend takes VMS before the program table");
 assert_eq!(vmx.matches("crate::app_resources::").count(),1,"vmx calls the program table only from lend");
 assert!(!res.contains("VMS"),"app_resources reaches VMs only through vmx::lent/revoke");
 let out=&res[res.find("pub fn denim_out(").unwrap()..];let out=&out[..out.find("\n}\n").unwrap()];
 let (table,lent,give)=(out.find("apps_lock!()").unwrap(),out.find("crate::vmx::lent(").unwrap(),out.find("program_frames::give").unwrap());
 assert!(table<lent&&lent<give,"denim_out checks loans under the table before the frame goes back");
}
