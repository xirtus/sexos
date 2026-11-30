// SPDX-License-Identifier: GPL-3.0-only
//! Execute the real BOOT orchestration with observable host boundaries.
//! rustc --edition=2021 --test tests/model_pd_create.rs -o /tmp/model_pd_create
#![allow(dead_code)]
extern crate alloc;
use std::cell::RefCell;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU8, Ordering};

#[macro_export]
macro_rules! boot_trace { ($($arg:tt)*) => { let _ = format_args!($($arg)*); } }
#[macro_export]
macro_rules! serial_println { ($($arg:tt)*) => { let _ = format_args!($($arg)*); } }

#[allow(unused_assignments, unused_imports)]
#[path = "../kernel/src/pd/create.rs"]
mod create;

#[derive(Default)]
struct Host {
    fail: Option<&'static str>,
    events: Vec<&'static str>,
    loaded: Option<(String, u32, u8, u8)>,
    registered: Option<(u32, *mut capability::ProtectionDomain)>,
}
thread_local! { static HOST: RefCell<Host> = RefCell::default(); }

mod hal {
    pub fn get_monotonic_counter() -> u64 {
        0
    }
}
mod capability {
    use super::*;
    pub struct ProtectionDomain {
        pub id: u32,
        pub key: u8,
        pub current_pkru_mask: AtomicU32,
        pub main_task: AtomicPtr<scheduler::Task>,
        pub trampoline_task: AtomicPtr<scheduler::Task>,
    }
    impl ProtectionDomain {
        pub fn new(id: u32, key: u8) -> Self {
            HOST.with_borrow_mut(|h| h.events.push("allocate"));
            Self {
                id,
                key,
                current_pkru_mask: 0.into(),
                main_task: AtomicPtr::default(),
                trampoline_task: AtomicPtr::default(),
            }
        }
    }
    pub struct PkruValue;
    impl PkruValue {
        pub fn for_domain(key: u8) -> u32 {
            0x1000 + u32::from(key)
        }
    }
}
mod ipc {
    use super::*;
    pub static BOOT_PHASE: AtomicU8 = AtomicU8::new(1);
    pub enum BootPhase {
        RegistryBuild = 1,
    }
    pub struct Registry;
    pub static DOMAIN_REGISTRY: Registry = Registry;
    impl Registry {
        pub fn insert(&self, id: u32, pd: *mut capability::ProtectionDomain) {
            HOST.with_borrow_mut(|h| {
                h.events.push("register");
                h.registered = Some((id, pd));
            });
        }
    }
}
mod loader {
    pub mod elf {
        use super::super::*;
        #[derive(Clone, Copy)]
        pub struct Entry(u64);
        impl Entry {
            pub fn as_u64(&self) -> u64 {
                self.0
            }
        }
        pub struct ElfLoader;
        impl ElfLoader {
            pub fn load_elf(
                path: &str,
                id: u32,
                layout: u8,
                key: u8,
            ) -> Result<(Entry, u64), &'static str> {
                HOST.with_borrow_mut(|h| {
                    h.events.push("load");
                    h.loaded = Some((path.into(), id, layout, key));
                    if h.fail == Some("load") {
                        Err("load")
                    } else {
                        Ok((Entry(0x100), 0x200))
                    }
                })
            }
            pub fn assert_user_rip_mapped_executable(
                id: u32,
                entry: Entry,
            ) -> Result<(), &'static str> {
                HOST.with_borrow_mut(|h| {
                    h.events.push("validate");
                    assert_eq!(id, h.loaded.as_ref().unwrap().1);
                    assert_eq!(entry.0, 0x100);
                    if h.fail == Some("validate") {
                        Err("validate")
                    } else {
                        Ok(())
                    }
                })
            }
        }
    }
}
mod capabilities {
    pub mod engine {
        use super::super::*;
        pub struct CapEngine;
        impl CapEngine {
            pub fn grant_initial_rights(pd: &capability::ProtectionDomain) {
                HOST.with_borrow_mut(|h| {
                    assert_eq!(
                        h.registered,
                        Some((pd.id, std::ptr::from_ref(pd).cast_mut()))
                    );
                    h.events.push("grant");
                })
            }
        }
    }
}
mod scheduler {
    use super::*;
    pub struct Context {
        pub pkru: u64,
    }
    pub struct Task {
        pub context: Context,
        pub id: u32,
        pub entry: u64,
        pub stack: u64,
        pub owner: *const capability::ProtectionDomain,
        pub user: bool,
    }
    impl Task {
        pub fn new(
            id: u32,
            entry: u64,
            stack: u64,
            pd: &capability::ProtectionDomain,
            user: bool,
        ) -> Self {
            HOST.with_borrow_mut(|h| {
                if h.events.last() == Some(&"task") {
                    assert!(!pd.main_task.load(Ordering::Acquire).is_null());
                    assert!(pd.trampoline_task.load(Ordering::Acquire).is_null());
                }
                h.events.push("task");
            });
            Self {
                context: Context { pkru: 0 },
                id,
                entry,
                stack,
                owner: pd,
                user,
            }
        }
    }
}

#[test]
fn boot_creation_protocol() {
    // The source's phase and automatic ID are process globals. Exercise the
    // sequence in one test so multiple libtest workers cannot reset either.
    for phase in [0, 2, 3, 4, 5, 255] {
        ipc::BOOT_PHASE.store(phase, Ordering::Release);
        assert!(
            std::panic::catch_unwind(|| create::create_boot_domain("image", None, 1, 1)).is_err()
        );
    }
    ipc::BOOT_PHASE.store(1, Ordering::Release);
    for (layout, key) in [(0, 1), (1, 0), (1, 16), (1, 255)] {
        assert!(std::panic::catch_unwind(|| create::create_boot_domain(
            "image", None, layout, key
        ))
        .is_err());
    }
    HOST.with_borrow(|h| assert!(h.events.is_empty()));
    for (failure, events) in [
        ("load", &["allocate", "load"][..]),
        ("validate", &["allocate", "load", "validate"][..]),
    ] {
        HOST.with_borrow_mut(|h| {
            *h = Host {
                fail: Some(failure),
                ..Host::default()
            }
        });
        assert_eq!(
            create::create_boot_domain("bad", Some(77), 23, 3),
            Err(failure)
        );
        HOST.with_borrow(|h| assert_eq!(h.events, events));
    }
    for (requested, id, layout, key) in [
        (None, 1, 17, 1),
        (Some(700), 700, 255, 15),
        (None, 2, 31, 7),
    ] {
        HOST.with_borrow_mut(|h| *h = Host::default());
        assert_eq!(
            create::create_boot_domain("image", requested, layout, key),
            Ok(id)
        );
        HOST.with_borrow(|h| {
            assert_eq!(h.loaded, Some(("image".into(), id, layout, key)));
            assert_eq!(
                h.events,
                ["allocate", "load", "validate", "register", "grant", "task", "task"]
            );
            let (registered, pointer) = h.registered.unwrap();
            // Registry and task pointers come from Box::into_raw in the included source.
            let pd = unsafe { &*pointer };
            assert_eq!((registered, pd.id, pd.key), (id, id, key));
            let mask = capability::PkruValue::for_domain(key);
            assert_eq!(pd.current_pkru_mask.load(Ordering::Acquire), mask);
            for (slot, task_id, entry, stack) in [
                (&pd.main_task, id, 0x100, 0x200),
                (&pd.trampoline_task, id | 0x8000_0000, 0, 0x7000_1000_0000),
            ] {
                let task =
                    unsafe { slot.load(Ordering::Acquire).as_ref() }.expect("published task");
                assert_eq!((task.id, task.entry, task.stack), (task_id, entry, stack));
                assert_eq!(task.owner, pointer.cast_const());
                assert!(task.user);
                assert_eq!(task.context.pkru, u64::from(mask));
            }
        });
    }
}
