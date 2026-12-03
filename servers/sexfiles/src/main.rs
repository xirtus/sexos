#![no_std]
#![no_main]

extern crate alloc;
extern crate spin;
extern crate sex_rt;

mod vfs;
mod messages;
mod defer_queue;
mod pdx;
mod trampoline;
mod backends;
mod proof;
mod sexobject;
mod spindle_history;
mod spindle_probe;
mod program_store;
mod restricted_image;
mod restricted_runtime;
mod restricted_job;
mod restricted_storage;
mod restricted_jobs;
mod restricted_io;
mod restricted_control;
mod restricted_load;
mod restricted_data;
mod fs_service;
mod dentry_cache;
mod dir_cache;
mod page_cache;
#[allow(dead_code)]
mod compress;
#[allow(dead_code)]
mod crypto_extent;
#[allow(dead_code)]
mod fde_vault;
#[allow(dead_code)]
mod mirror_raid;
#[allow(dead_code)]
mod readahead;
#[allow(dead_code)]
mod extent_btree;
#[allow(dead_code)]
mod snapshot;
#[allow(dead_code)]
mod snapshot_diff;
#[allow(dead_code)]
mod quota_guard;
#[allow(dead_code)]
mod io_pipeline;
#[allow(dead_code)]
mod scrub;
#[allow(dead_code)]
mod search_index;
#[allow(dead_code)]
mod trash;
#[allow(dead_code)]
mod ipc_v2;
#[allow(dead_code)]
mod x9_vfs;
mod organize;
mod recording_role;
mod recording_image;
mod recording_journal;
mod recording_runtime;
mod installer;
mod updater;
mod facts;
mod packages;
mod console_relay;
mod volumes;
mod fs_disks;
mod home;
mod document;
mod document_journal;
mod history_journal;
mod history_disk;
mod crash_keeper;
mod config_store;
mod password_store;
mod account_store;
mod trousseau_store;
mod bt_bonds;
mod wink_adverts;
mod gate_ping;

use crate::trampoline::trampoline_main;

#[no_mangle]
pub extern "C" fn _start() -> ! {
    crate::pdx::serial_println!("[sexfiles.init.start] ok=1");
    // sexfiles: RamFS Contract Lock V1
    // Bounded RAM-backed filesystem with no POSIX semantics.
    sex_rt::heap_init();
    // trampoline_main publishes readiness after its handlers and backends
    // initialize. Heap initialization alone does not make requests serviceable.
    crate::pdx::serial_println!("[sexfiles.init.before_trampoline] ok=1");
    trampoline_main();
    crate::pdx::serial_println!("[sexfiles.trampoline.return.unexpected] ok=0");

    // Fallback: trampoline_main should never return
    loop {
        unsafe {
            core::arch::asm!("syscall", in("rax") 24, lateout("rcx") _, lateout("r11") _);
        }
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    // Ending lets the kernel start a fresh run in its place.
    sex_pdx::task_finish(1);
}
