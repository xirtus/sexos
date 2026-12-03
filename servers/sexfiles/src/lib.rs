#![no_std]

extern crate alloc;
extern crate spin;

mod defer_queue;
pub mod pdx;
pub mod vfs;
pub mod spindle_history;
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
pub mod dentry_cache;
pub mod dir_cache;
pub mod page_cache;
pub mod compress;
pub mod crypto_extent;
pub mod readahead;
pub mod extent_btree;
pub mod snapshot;
pub mod snapshot_diff;
pub mod quota_guard;
pub mod scrub;
pub mod search_index;
pub mod trash;
pub mod ipc_v2;
pub mod x9_vfs;
mod organize;
mod config_store;
mod password_store;
mod account_store;
mod trousseau_store;
mod bt_bonds;
mod wink_adverts;
mod gate_ping;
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
pub mod history_journal;
pub mod history_disk;
pub mod crash_keeper;
pub mod messages;
pub mod trampoline;
pub mod backends;

/// RamFS proof module: built-in contract validation tests.
/// Compile with SEXFILES_RAMFS_PROOF=1 to enable startup proof.
pub mod proof;
pub mod sexobject;
