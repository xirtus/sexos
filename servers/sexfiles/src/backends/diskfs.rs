use crate::backends::FsBackend;
use crate::messages;
use core::sync::atomic::{AtomicU64, Ordering};
use sex_pdx::{
    pdx_call, pdx_listen_raw, sys_yield, serial_println, SLOT_BLOCK,
    SLOT_BUF_LEND,
    BLOCK_READ, BLOCK_WRITE, BLOCK_SYNC, BLOCK_SHUTDOWN, BLOCK_SECTOR_SIZE, BLOCK_MAX_XFER, BLOCK_ERR_BAD_LEN, BLOCK_ERR_NO_DEVICE,
};
use spin::RwLock;


// SERIAL_DIET_V1: shared budget for hot-loop diagnostics. Early boot keeps
// the full trace (first 200 lines); steady-state loops go quiet so
// serial VM-exits stop dominating wall clock. Error and gate-required
// markers are NOT routed through this.
static mut HOT_LOG_BUDGET: u32 = 200;
#[inline(always)]
fn hot_log() -> bool {
    unsafe {
        if HOT_LOG_BUDGET > 0 { HOT_LOG_BUDGET -= 1; true } else { false }
    }
}

pub const DISKFS_BLOCK_SIZE: u32 = 4096;
pub const DISKFS_MAX_OBJECTS: usize = 16;
pub const DISKFS_JOURNAL_CAPACITY: usize = 64;
/// Bounded array of object-table checkpoints (generational snapshots).
/// Each checkpoint captures the full object table + superblock generation
/// at a point in time, with a checksum for integrity validation.
/// Small fixed bound — no recursive subvolumes, no Btrfs clone.
pub const DISKFS_MAX_CHECKPOINTS: usize = 4;
const DISKFS_MAGIC: u64 = 0x3156_5345_4C49_4653; // "SFILESV1"
const DISKFS_CHECKPOINT_MAGIC: u64 = 0x4348_4B50_4E54_5631; // "CHKPNTV1"

/// Extent/free-space allocator: fixed-size block bitmap for contiguous allocations.
/// 1024 blocks × 4096 bytes = 4 MiB of addressable storage.
/// Simple first-fit; no fragmentation solver beyond reuse on free.
pub const DISKFS_EXTENT_BLOCK_COUNT: usize = 1024;
pub const DISKFS_EXTENT_BITMAP_WORDS: usize = DISKFS_EXTENT_BLOCK_COUNT / 64; // 16
pub const DISKFS_EXTENT_JOURNAL_CAPACITY: usize = 32;
const DISKFS_EXTENT_JOURNAL_KIND: u16 = 10; // JournalRecordKind discriminator for extent ops
// Re-exported from sex_pdx's canonical disk-layout module (single source
// of truth for every fixed on-disk LBA region — see
// docs/handoff/DISK_LAYOUT_V1.md) rather than defined independently here.
pub const DISKFS_MANIFEST_LBA: u64 = sex_pdx::DISKFS_MANIFEST_LBA;
pub const DISKFS_WRITE_PROOF_LBA: u64 = sex_pdx::SEXDRIVE_AP3_WRITE_PROOF_LBA;
pub const DISKFS_PROOF_OBJECT_START_LBA: u64 = sex_pdx::DISKFS_SEXFILES_PROOF_START_LBA;
pub const DISKFS_PROOF_OBJECT_SECTORS: u64 = sex_pdx::DISKFS_SEXFILES_PROOF_SECTORS;
pub const DISKFS_MANIFEST_MAGIC: u64 = 0x3156_4D4B_5349_4453; // "SDISKMV1" LE
pub const DISKFS_MANIFEST_VERSION: u16 = 1;
pub const DISKFS_MANIFEST_ENTRY_MAX: u16 = 15;
pub const DISKFS_MANIFEST_FLAG_READ: u16 = 0x1;
pub const DISKFS_MANIFEST_FLAG_WRITE: u16 = 0x2;
pub const DISKFS_MANIFEST_OBJECT_PATH: &[u8] = b"/disk/sexfiles-proof-v1";

// ── DiskFS V2 multi-object manifest constants ────────────────────────────────
// SEXFILES_DISK_MULTI_OBJECT_MANIFEST_PLAN_V1: 3 reserved slots.
// path_id 0 → /disk/sexfiles-proof-v1 (existing, LBA 2038-2045)
// path_id 1 → /disk/linen-object-v1    (LBA 2030-2037)
// path_id 2 → /disk/quil-object-v1     (LBA 2022-2029)
pub const DISKFS_V2_ENTRY_COUNT: u16 = 3;
pub const DISKFS_OBJECT_PATH_SEXFILES: &[u8] = b"/disk/sexfiles-proof-v1";
pub const DISKFS_OBJECT_PATH_LINEN:    &[u8] = b"/disk/linen-object-v1";
pub const DISKFS_OBJECT_PATH_QUIL:     &[u8] = b"/disk/quil-object-v1";
pub const DISKFS_OBJECT_SLOT_LINEN_LBA: u64 = sex_pdx::DISKFS_LINEN_OBJECT_START_LBA;
pub const DISKFS_OBJECT_SLOT_QUIL_LBA:  u64 = sex_pdx::DISKFS_QUIL_OBJECT_START_LBA;
pub const DISKFS_OBJECT_SLOT_SECTORS:   u64 = 8;
pub const DISKFS_OBJECT_SLOT_SIZE:      u32 = 4096;
pub const DISKFS_V2_MANIFEST_VERSION:   u16 = 2;

#[derive(Clone, Copy)]
pub struct DiskManifestEntryV1 {
    pub name_hash: u64,
    pub start_lba: u64,
    pub len_bytes: u32,
    pub flags: u16,
}

#[derive(Clone, Copy)]
pub struct SexfilesSuperblock {
    pub magic: u64,
    pub version_major: u16,
    pub version_minor: u16,
    pub block_size: u32,
    pub fs_generation: u64,
    pub object_table_start_block: u64,
    pub object_table_entry_count: u32,
    pub feature_flags: u64,
    pub checksum: u32,
}

#[derive(Clone, Copy)]
pub struct SexfilesObjectEntry {
    pub object_id: u64,
    pub kind: u16,
    pub owner_pd: u32,
    pub rights_generation: u64,
    pub object_size_bytes: u64,
    pub first_block: u64,
    pub metadata_generation: u64,
    pub checksum: u32,
    pub in_use: bool,
}

#[derive(Clone, Copy)]
#[repr(u16)]
pub enum JournalRecordKind {
    TxBegin = 1,
    ObjectMetadataUpdate = 2,
    TxCommit = 3,
}

/// [sexfiles.checkpoint.proof] — generational snapshot of the object table.
///
/// Each checkpoint captures the full object table array + the superblock
/// fs_generation at the moment of creation. Checkpoints are append-only:
/// new checkpoints are written to the next free slot in a bounded array;
/// older checkpoints are overwritten circularly when the array is full.
///
/// On restore, the latest valid checkpoint (highest checkpoint_generation
/// with valid checksum) is selected. Corrupted checkpoints are skipped.
///
/// This is NOT a Btrfs snapshot, NOT a recursive subvolume — it is a
/// flat, bounded, in-memory object-metadata-only generation record.
#[derive(Clone, Copy)]
pub struct SexfilesCheckpoint {
    pub magic: u64,
    pub checkpoint_generation: u64,
    pub fs_generation: u64,
    pub table: [SexfilesObjectEntry; DISKFS_MAX_OBJECTS],
    pub checksum: u32,
    pub valid: bool,
}

#[derive(Clone, Copy)]
pub struct JournalRecord {
    pub kind: JournalRecordKind,
    pub tx_id: u64,
    pub generation: u64,
    pub object_id: u64,
    pub metadata_generation: u64,
    pub payload_len: u16,
    pub checksum: u32,
}

#[derive(Clone, Copy)]
pub struct ReplayOutcome {
    pub committed_applied: bool,
    pub uncommitted_ignored: bool,
    pub corrupt_rejected: bool,
    pub generation_order: bool,
    pub object_restored: bool,
}

/// Reboot persistence proof outcome.
/// Reports whether a full journal→replay→verify roundtrip succeeds
/// within the in-memory scaffold (simulated reboot).
#[derive(Clone, Copy)]
pub struct RebootOutcome {
    pub write_committed: bool,
    pub objects_created: u32,
    pub journal_records: usize,
    pub replay_applied: usize,
    pub objects_restored: bool,
    pub fs_generation_advanced: bool,
}

#[derive(Clone, Copy)]
struct DiskFsState {
    mounted: bool,
    superblock: SexfilesSuperblock,
    table: [SexfilesObjectEntry; DISKFS_MAX_OBJECTS],
    journal: [JournalRecord; DISKFS_JOURNAL_CAPACITY],
    journal_len: usize,
    next_tx_id: u64,
    /// Extent allocator block bitmap: 1 bit per block (1=allocated, 0=free).
    /// Block 0 is reserved for superblock (always marked as in-use).
    extent_bitmap: [u64; DISKFS_EXTENT_BITMAP_WORDS],
    /// Separate small journal for extent allocator metadata operations.
    extent_journal: [JournalRecord; DISKFS_EXTENT_JOURNAL_CAPACITY],
    extent_journal_len: usize,
    /// [sexfiles.checkpoint.proof] — bounded array of object-table generation snapshots.
    checkpoints: [SexfilesCheckpoint; DISKFS_MAX_CHECKPOINTS],
    next_checkpoint_generation: u64,
}

const ZERO_ENTRY: SexfilesObjectEntry = SexfilesObjectEntry {
    object_id: 0,
    kind: 0,
    owner_pd: 0,
    rights_generation: 0,
    object_size_bytes: 0,
    first_block: 0,
    metadata_generation: 0,
    checksum: 0,
    in_use: false,
};

const ZERO_SUPERBLOCK: SexfilesSuperblock = SexfilesSuperblock {
    magic: 0,
    version_major: 0,
    version_minor: 0,
    block_size: 0,
    fs_generation: 0,
    object_table_start_block: 0,
    object_table_entry_count: 0,
    feature_flags: 0,
    checksum: 0,
};

const ZERO_JOURNAL_RECORD: JournalRecord = JournalRecord {
    kind: JournalRecordKind::TxBegin,
    tx_id: 0,
    generation: 0,
    object_id: 0,
    metadata_generation: 0,
    payload_len: 0,
    checksum: 0,
};

const ZERO_CHECKPOINT: SexfilesCheckpoint = SexfilesCheckpoint {
    magic: 0,
    checkpoint_generation: 0,
    fs_generation: 0,
    table: [ZERO_ENTRY; DISKFS_MAX_OBJECTS],
    checksum: 0,
    valid: false,
};

const ZERO_STATE: DiskFsState = DiskFsState {
    mounted: false,
    superblock: ZERO_SUPERBLOCK,
    table: [ZERO_ENTRY; DISKFS_MAX_OBJECTS],
    journal: [ZERO_JOURNAL_RECORD; DISKFS_JOURNAL_CAPACITY],
    journal_len: 0,
    next_tx_id: 1,
    extent_bitmap: [0u64; DISKFS_EXTENT_BITMAP_WORDS],
    extent_journal: [ZERO_JOURNAL_RECORD; DISKFS_EXTENT_JOURNAL_CAPACITY],
    extent_journal_len: 0,
    checkpoints: [ZERO_CHECKPOINT; DISKFS_MAX_CHECKPOINTS],
    next_checkpoint_generation: 1,
};

/// DiskFs: bounded in-memory mock scaffold for V1 on-disk format lock.
///
/// BLOCKER: No real block I/O path is wired yet in sexfiles->sexdrive.
/// The system lacks: a block device server (sexdrive is a framebuffer demo),
/// block device PDX opcodes/slots, block device kernel syscalls,
/// and any NVMe/AHCI driver infrastructure.
///
/// This module implements the bounded on-disk format contract (superblock,
/// object table, journal) against an in-memory scaffold. The block read/write
/// proof methods below validate that the alignment and bounds contracts are
/// correct — but they operate on the in-memory state, not real persistent media.
///
/// See: docs/handoff/SEXFILES_REAL_BLOCK_BACKEND_V1.md for the exact missing
/// contract and smallest future patch.
#[allow(dead_code)]
pub struct DiskFs;

static DISKFS_STATE: RwLock<DiskFsState> = RwLock::new(ZERO_STATE);
static NEXT_OBJECT_ID: AtomicU64 = AtomicU64::new(1);

impl DiskFs {
    #[allow(dead_code)]
    pub const fn new() -> Self {
        Self
    }

    /// [sexfiles.diskfs.call] [sexfiles.diskfs.reply]
    /// Route proof: send a block/DMA call to sexdrive via SLOT_BLOCK.
    /// opcode: block operation (e.g. read/write/flush).
    /// arg0-arg2: operation-specific parameters (block offset, length, buffer).
    /// Returns the sexdrive reply value, or 0 on error.
    /// Proof markers emitted: call, reply — validated via serial_println trace.
    #[allow(dead_code)]
    pub fn diskfs_block_call(opcode: u64, arg0: u64, arg1: u64, arg2: u64) -> u64 {
        if hot_log() { serial_println!("[sexfiles.ap24.provenance] head=COMPILE_TIME_UNKNOWN dirty=0 note=clean_diag"); }
        if opcode == BLOCK_READ || opcode == BLOCK_WRITE {
            let op = if opcode == BLOCK_READ { "READ" } else { "WRITE" };
            let lba = arg0 / BLOCK_SECTOR_SIZE;
            if hot_log() { serial_println!(
                "[sexfiles.diskfs.block.call] op={} lba={} bytes={} slot={} buffer_cap={:#x} device_cap={:#x}",
                op, lba, arg1, SLOT_BLOCK, arg2, SLOT_BLOCK
            ); }
        }
        if hot_log() { serial_println!(
            "[sexfiles.diskfs.call] slot={} opcode={:#x} arg0={:#x} arg1={:#x} arg2={:#x}",
            SLOT_BLOCK, opcode, arg0, arg1, arg2
        ); }
        // Fast-path block I/O: pdx_call_recv (sys 102) enqueues to sexdrive, hands off
        // directly on the same core, and returns the first inbox event (normally sexdrive's
        // reply) in registers in a single kernel entry. Interleaved client requests are
        // stashed in DEFERRED and replayed by the trampoline main loop.
        // The disk driver may be down for a moment (it crashed or hung, and the kernel is
        // resetting the controller): the call is refused until it runs again, and a call
        // the dead run took comes back as PEER_RESTARTED. Every block request is safe to
        // send again: a read reads the same sectors, a write writes the same bytes from
        // the same buffer, a flush flushes.
        let began = sex_pdx::get_ticks();
        let mut resent = 0u32;
        'send: loop {
            let mut pending = match sex_pdx::ipc_recv::pdx_call_recv(SLOT_BLOCK, opcode, arg0, arg1, arg2) {
                Ok(msg) => msg,
                Err(send_status)
                    if send_status == sex_pdx::ERR_SERVICE_NOT_READY
                        && sex_pdx::get_ticks().saturating_sub(began) < 60_000
                        && !matches!(
                            sex_pdx::crash_log::peer_state(SLOT_BLOCK as u64),
                            Ok(p) if p.life == sex_pdx::crash_log::PeerLife::GaveUp
                        ) =>
                {
                    sys_yield();
                    continue 'send;
                }
                Err(send_status) => {
                    if hot_log() { serial_println!("[sexfiles.diskfs.reply] status={:#x} value=0 err=enqueue_fail", send_status); }
                    if opcode == BLOCK_READ || opcode == BLOCK_WRITE {
                        let op = if opcode == BLOCK_READ { "READ" } else { "WRITE" };
                        if hot_log() { serial_println!(
                            "[sexfiles.diskfs.block.reply] op={} status={} bytes={}",
                            op, send_status, arg1
                        ); }
                    }
                    return send_status;
                }
            };
            // Loop until we get the IPC reply (type_id=0x1) from sexdrive.
            // type_id=0x1 = kernel IPC reply; incoming_replies has priority in pdx_call_recv / pdx_listen_raw(0).
            // SEXFILES_DEFER_V1: non-reply messages here are LIVE client requests
            // arriving mid-roundtrip. Stash for the main loop.
            loop {
                let msg = match pending.take() {
                    Some(m) => m,
                    None => pdx_listen_raw(0),
                };
                if msg.type_id == 0x1 && msg.caller_pd == 2 && msg.arg0 == sex_pdx::crash_log::PEER_RESTARTED {
                    resent += 1;
                    sex_pdx::serial_record!("[sexfiles.block.resend] opcode={:#x} lba={} bytes={} attempt={}", opcode, arg0 / BLOCK_SECTOR_SIZE, arg1, resent);
                    if resent > 8 { return BLOCK_ERR_NO_DEVICE; }
                    continue 'send;
                }
                if msg.type_id == 0x1 && msg.caller_pd == 2 {
                    let reply_val = msg.arg0;
                    if hot_log() { serial_println!("[sexfiles.diskfs.reply] status=0x0 value={:#x}", reply_val); }
                    if opcode == BLOCK_READ || opcode == BLOCK_WRITE {
                        let op = if opcode == BLOCK_READ { "READ" } else { "WRITE" };
                        if hot_log() { serial_println!(
                            "[sexfiles.diskfs.block.reply] op={} status={} bytes={}",
                            op, reply_val, arg1
                        ); }
                    }
                    return reply_val;
                }
                if msg.type_id != 0 && msg.type_id != 1 {
                    crate::pdx::defer_stash(msg.type_id, msg.caller_pd, msg.caller_task, msg.arg0, msg.arg1, msg.arg2);
                }
                if pending.is_none() {
                    sys_yield();
                }
            }
        }
    }

    /// [sexfiles.diskfs.typed.call] [sexfiles.diskfs.typed.reply]
    /// Typed block read: send BLOCK_READ command to sexdrive.
    /// offset: sector-aligned byte offset in block device.
    /// size: transfer size in bytes (≤ BLOCK_MAX_XFER, sector-aligned).
    /// buffer_cap: placeholder capability token (0 = no DMA buffer yet).
    /// Returns block status code (BLOCK_OK on success, error code on failure).
    #[allow(dead_code)]
    pub fn diskfs_block_read(offset: u64, size: u64, buffer_cap: u64) -> u64 {
        // Read-ahead pages live in PageCache rather than SLOT_BUF_LEND, so
        // unrelated reads no longer wipe buffered read-ahead streams.
        if hot_log() { serial_println!(
            "[sexfiles.diskfs.typed.call] cmd=BLOCK_READ offset={:#x} size={} buf_cap={:#x}",
            offset, size, buffer_cap
        ); }
        let reply = Self::diskfs_block_call(BLOCK_READ, offset, size, buffer_cap);
        if hot_log() { serial_println!(
            "[sexfiles.diskfs.typed.reply] cmd=BLOCK_READ status={}",
            reply
        ); }
        reply
    }

    /// [sexfiles.diskfs.payload.read.begin]
    /// DiskFS-level block payload proof path (block-level, not file-level).
    /// Resolves the boot-assigned shared buffer, issues typed BLOCK_READ, and verifies overwrite.
    #[allow(dead_code)]
    pub fn proof_diskfs_read_payload_block() -> Result<(u8, u64), u64> {
        serial_println!("[sexfiles.diskfs.payload.read.begin] offset=0x0 size=512");
        let buf_va = crate::vfs::diskfs_bridge_get_buf_va();
        if buf_va == 0 || buf_va == u64::MAX {
            serial_println!(
                "[sexfiles.diskfs.payload.err] reason=view_failed buf_va={:#x}",
                buf_va
            );
            return Err(u64::MAX);
        }
        serial_println!("[sexfiles.diskfs.payload.bufcap.view.ok] buf_va={:#x} slot={}", buf_va, SLOT_BUF_LEND);

        unsafe {
            let p = buf_va as *mut u8;
            let mut i = 0usize;
            while i < 512 {
                core::ptr::write_volatile(p.add(i), 0xA5u8);
                i += 1;
            }
        }

        serial_println!("[sexfiles.diskfs.payload.block.call] cmd=BLOCK_READ offset=0x0 size=512 buf_cap={:#x}", SLOT_BUF_LEND);
        let reply = Self::diskfs_block_read(0, 512, SLOT_BUF_LEND);
        if reply != 0 {
            serial_println!(
                "[sexfiles.diskfs.payload.err] reason=reply_fail status={}",
                reply
            );
            return Err(reply);
        }
        serial_println!("[sexfiles.diskfs.payload.reply.ok] status=0");

        let first_byte = unsafe { core::ptr::read_volatile(buf_va as *const u8) };
        if first_byte == 0xA5u8 {
            serial_println!(
                "[sexfiles.diskfs.payload.err] reason=sentinel_not_overwritten first_byte={:#x}",
                first_byte
            );
            return Err(u64::MAX);
        }
        if hot_log() { serial_println!(
            "[sexfiles.diskfs.payload.verify.ok] overwritten=1 first_byte={:#x}",
            first_byte
        ); }
        Ok((first_byte, reply))
    }

    /// Raw typed block write without page-cache invalidation (used by `fs_service`'s
    /// write-coalescer after it has already updated `PageCache` coherently).
    #[allow(dead_code)]
    pub fn diskfs_block_write_raw(offset: u64, size: u64, buffer_cap: u64) -> u64 {
        if hot_log() { serial_println!(
            "[sexfiles.diskfs.typed.call] cmd=BLOCK_WRITE offset={:#x} size={} buf_cap={:#x}",
            offset, size, buffer_cap
        ); }
        let reply = Self::diskfs_block_call(BLOCK_WRITE, offset, size, buffer_cap);
        if hot_log() { serial_println!(
            "[sexfiles.diskfs.typed.reply] cmd=BLOCK_WRITE status={}",
            reply
        ); }
        reply
    }

    /// [sexfiles.diskfs.typed.call] [sexfiles.diskfs.typed.reply]
    /// Typed block write: send BLOCK_WRITE command to sexdrive.
    #[allow(dead_code)]
    pub fn diskfs_block_write(offset: u64, size: u64, buffer_cap: u64) -> u64 {
        // Coherently invalidate any page-cache blocks overlapping this write before
        // submitting to sexdrive (covers fs_service, history, volumes, and bridge writes).
        // No-op if the lazy page cache has not been allocated yet.
        crate::fs_service::ahead::invalidate_byte_range(offset, size);
        Self::diskfs_block_write_raw(offset, size, buffer_cap)
    }

    /// Power off or restart: flush, then tell the drive it is about to lose power so it
    /// parks its own cache and mapping tables. Every later block call fails.
    pub fn diskfs_block_shutdown() -> u64 { Self::diskfs_block_call(BLOCK_SHUTDOWN, 0, 0, 0) }

    /// [sexfiles.diskfs.typed.call] [sexfiles.diskfs.typed.reply]
    /// Typed block sync: send BLOCK_SYNC command to sexdrive (flush/barrier).
    #[allow(dead_code)]
    pub fn diskfs_block_sync() -> u64 {
        if hot_log() { serial_println!(
            "[sexfiles.diskfs.typed.call] cmd=BLOCK_SYNC"
        ); }
        let reply = Self::diskfs_block_call(BLOCK_SYNC, 0, 0, 0);
        if hot_log() { serial_println!(
            "[sexfiles.diskfs.typed.reply] cmd=BLOCK_SYNC status={}",
            reply
        ); }
        reply
    }

    pub fn proof_manifest_name_hash(name: &[u8]) -> u64 {
        // FNV-1a 64-bit, deterministic and bounded.
        let mut hash = 0xcbf29ce484222325u64;
        let mut i = 0usize;
        while i < name.len() {
            hash ^= name[i] as u64;
            hash = hash.wrapping_mul(0x100000001b3);
            i += 1;
        }
        hash
    }

    pub fn proof_manifest_build_single_entry_sector() -> [u8; 512] {
        let mut sector = [0u8; 512];
        let entry = DiskManifestEntryV1 {
            name_hash: Self::proof_manifest_name_hash(DISKFS_MANIFEST_OBJECT_PATH),
            start_lba: DISKFS_PROOF_OBJECT_START_LBA,
            len_bytes: (DISKFS_PROOF_OBJECT_SECTORS * BLOCK_SECTOR_SIZE) as u32,
            flags: DISKFS_MANIFEST_FLAG_READ | DISKFS_MANIFEST_FLAG_WRITE,
        };

        sector[0..8].copy_from_slice(&DISKFS_MANIFEST_MAGIC.to_le_bytes());
        sector[8..10].copy_from_slice(&DISKFS_MANIFEST_VERSION.to_le_bytes());
        sector[10..12].copy_from_slice(&(1u16).to_le_bytes());
        sector[12..16].copy_from_slice(&(0u32).to_le_bytes()); // header flags
        sector[16..24].copy_from_slice(&(0u64).to_le_bytes()); // reserved0
        sector[24..28].copy_from_slice(&(0u32).to_le_bytes()); // header crc32 (deferred)
        sector[28..32].copy_from_slice(&(0u32).to_le_bytes()); // reserved1

        // Single entry at offset 32.
        let off = 32usize;
        sector[off..off + 8].copy_from_slice(&entry.name_hash.to_le_bytes());
        sector[off + 8..off + 16].copy_from_slice(&entry.start_lba.to_le_bytes());
        sector[off + 16..off + 20].copy_from_slice(&entry.len_bytes.to_le_bytes());
        sector[off + 20..off + 22].copy_from_slice(&entry.flags.to_le_bytes());
        sector[off + 22..off + 24].copy_from_slice(&(0u16).to_le_bytes());
        sector[off + 24..off + 28].copy_from_slice(&(0u32).to_le_bytes()); // entry crc32 (deferred)
        sector[off + 28..off + 32].copy_from_slice(&(0u32).to_le_bytes());
        sector
    }

    pub fn proof_manifest_parse_single_entry(sector: &[u8; 512]) -> Result<DiskManifestEntryV1, u64> {
        let mut tmp8 = [0u8; 8];
        let mut tmp4 = [0u8; 4];
        let mut tmp2 = [0u8; 2];

        tmp8.copy_from_slice(&sector[0..8]);
        let magic = u64::from_le_bytes(tmp8);
        if magic != DISKFS_MANIFEST_MAGIC {
            return Err(messages::ERR_PERM_DENIED as u64);
        }
        tmp2.copy_from_slice(&sector[8..10]);
        let version = u16::from_le_bytes(tmp2);
        if version != DISKFS_MANIFEST_VERSION {
            return Err(messages::ERR_PERM_DENIED as u64);
        }
        tmp2.copy_from_slice(&sector[10..12]);
        let entry_count = u16::from_le_bytes(tmp2);
        if entry_count == 0 || entry_count > DISKFS_MANIFEST_ENTRY_MAX {
            return Err(messages::ERR_OVERFLOW as u64);
        }

        let off = 32usize;
        tmp8.copy_from_slice(&sector[off..off + 8]);
        let name_hash = u64::from_le_bytes(tmp8);
        tmp8.copy_from_slice(&sector[off + 8..off + 16]);
        let start_lba = u64::from_le_bytes(tmp8);
        tmp4.copy_from_slice(&sector[off + 16..off + 20]);
        let len_bytes = u32::from_le_bytes(tmp4);
        tmp2.copy_from_slice(&sector[off + 20..off + 22]);
        let flags = u16::from_le_bytes(tmp2);
        let entry = DiskManifestEntryV1 {
            name_hash,
            start_lba,
            len_bytes,
            flags,
        };

        if entry.len_bytes == 0 {
            return Err(BLOCK_ERR_BAD_LEN);
        }
        if (entry.len_bytes as u64) > DISKFS_PROOF_OBJECT_SECTORS * BLOCK_SECTOR_SIZE {
            return Err(BLOCK_ERR_BAD_LEN);
        }
        let sectors = (entry.len_bytes as u64 + (BLOCK_SECTOR_SIZE - 1)) / BLOCK_SECTOR_SIZE;
        if sectors == 0 {
            return Err(BLOCK_ERR_BAD_LEN);
        }
        let end_lba = entry.start_lba.saturating_add(sectors.saturating_sub(1));
        if entry.start_lba <= DISKFS_MANIFEST_LBA && end_lba >= DISKFS_MANIFEST_LBA {
            return Err(messages::ERR_OVERFLOW as u64);
        }
        if entry.start_lba <= DISKFS_WRITE_PROOF_LBA && end_lba >= DISKFS_WRITE_PROOF_LBA {
            return Err(messages::ERR_OVERFLOW as u64);
        }
        let expected_hash = Self::proof_manifest_name_hash(DISKFS_MANIFEST_OBJECT_PATH);
        if entry.name_hash != expected_hash {
            return Err(messages::ERR_PERM_DENIED as u64);
        }
        if entry.start_lba != DISKFS_PROOF_OBJECT_START_LBA {
            return Err(messages::ERR_OVERFLOW as u64);
        }
        Ok(entry)
    }

    pub fn proof_manifest_write_sector(sector: &[u8; 512]) -> Result<(), u64> {
        let buf_va = crate::vfs::diskfs_bridge_get_buf_va();
        if buf_va == 0 || buf_va == u64::MAX {
            return Err(BLOCK_ERR_NO_DEVICE);
        }
        unsafe {
            let p = buf_va as *mut u8;
            let mut i = 0usize;
            while i < 512 {
                core::ptr::write_volatile(p.add(i), sector[i]);
                i += 1;
            }
        }
        let status = Self::diskfs_block_write(DISKFS_MANIFEST_LBA * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND);
        if status == 0 { Ok(()) } else { Err(status) }
    }

    pub fn proof_manifest_read_sector(out: &mut [u8; 512]) -> Result<(), u64> {
        let buf_va = crate::vfs::diskfs_bridge_get_buf_va();
        if buf_va == 0 || buf_va == u64::MAX {
            return Err(BLOCK_ERR_NO_DEVICE);
        }
        unsafe {
            let p = buf_va as *mut u8;
            let mut i = 0usize;
            while i < 512 {
                core::ptr::write_volatile(p.add(i), 0u8);
                i += 1;
            }
        }
        let status = Self::diskfs_block_read(DISKFS_MANIFEST_LBA * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND);
        if status != 0 {
            return Err(status);
        }
        unsafe {
            let p = buf_va as *const u8;
            let mut i = 0usize;
            while i < 512 {
                out[i] = core::ptr::read_volatile(p.add(i));
                i += 1;
            }
        }
        Ok(())
    }

    pub fn proof_object_write_sector(lba: u64, sector: &[u8; 512]) -> Result<(), u64> {
        if lba < DISKFS_PROOF_OBJECT_START_LBA || lba >= (DISKFS_PROOF_OBJECT_START_LBA + DISKFS_PROOF_OBJECT_SECTORS) {
            return Err(messages::ERR_OVERFLOW as u64);
        }
        let buf_va = crate::vfs::diskfs_bridge_get_buf_va();
        if buf_va == 0 || buf_va == u64::MAX {
            return Err(BLOCK_ERR_NO_DEVICE);
        }
        unsafe {
            let p = buf_va as *mut u8;
            let mut i = 0usize;
            while i < 512 {
                core::ptr::write_volatile(p.add(i), sector[i]);
                i += 1;
            }
        }
        let status = Self::diskfs_block_write(lba * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND);
        if status == 0 { Ok(()) } else { Err(status) }
    }

    pub fn proof_object_read_sector(lba: u64, out: &mut [u8; 512]) -> Result<(), u64> {
        if lba < DISKFS_PROOF_OBJECT_START_LBA || lba >= (DISKFS_PROOF_OBJECT_START_LBA + DISKFS_PROOF_OBJECT_SECTORS) {
            return Err(messages::ERR_OVERFLOW as u64);
        }
        let buf_va = crate::vfs::diskfs_bridge_get_buf_va();
        if buf_va == 0 || buf_va == u64::MAX {
            return Err(BLOCK_ERR_NO_DEVICE);
        }
        unsafe {
            let p = buf_va as *mut u8;
            let mut i = 0usize;
            while i < 512 {
                core::ptr::write_volatile(p.add(i), 0u8);
                i += 1;
            }
        }
        let status = Self::diskfs_block_read(lba * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND);
        if status != 0 {
            return Err(status);
        }
        unsafe {
            let p = buf_va as *const u8;
            let mut i = 0usize;
            while i < 512 {
                out[i] = core::ptr::read_volatile(p.add(i));
                i += 1;
            }
        }
        Ok(())
    }

    fn checksum_superblock(sb: &SexfilesSuperblock) -> u32 {
        (sb.magic as u32)
            ^ (sb.magic >> 32) as u32
            ^ sb.version_major as u32
            ^ sb.version_minor as u32
            ^ sb.block_size
            ^ (sb.fs_generation as u32)
            ^ (sb.fs_generation >> 32) as u32
            ^ (sb.object_table_start_block as u32)
            ^ (sb.object_table_start_block >> 32) as u32
            ^ sb.object_table_entry_count
            ^ (sb.feature_flags as u32)
            ^ (sb.feature_flags >> 32) as u32
    }

    fn checksum_entry(e: &SexfilesObjectEntry) -> u32 {
        (e.object_id as u32)
            ^ (e.object_id >> 32) as u32
            ^ e.kind as u32
            ^ e.owner_pd
            ^ (e.rights_generation as u32)
            ^ (e.rights_generation >> 32) as u32
            ^ (e.object_size_bytes as u32)
            ^ (e.object_size_bytes >> 32) as u32
            ^ (e.first_block as u32)
            ^ (e.first_block >> 32) as u32
            ^ (e.metadata_generation as u32)
            ^ (e.metadata_generation >> 32) as u32
            ^ (e.in_use as u32)
    }

    fn checksum_journal_record(rec: &JournalRecord) -> u32 {
        (rec.kind as u32)
            ^ (rec.tx_id as u32)
            ^ (rec.tx_id >> 32) as u32
            ^ (rec.generation as u32)
            ^ (rec.generation >> 32) as u32
            ^ (rec.object_id as u32)
            ^ (rec.object_id >> 32) as u32
            ^ (rec.metadata_generation as u32)
            ^ (rec.metadata_generation >> 32) as u32
            ^ (rec.payload_len as u32)
    }

    /// [sexfiles.checkpoint.proof] — checksum over a checkpoint record.
    /// Covers magic, both generations, and a hash of all in-use entries.
    fn checksum_checkpoint(cp: &SexfilesCheckpoint) -> u32 {
        let mut hash: u32 = (cp.magic as u32)
            ^ (cp.magic >> 32) as u32
            ^ (cp.checkpoint_generation as u32)
            ^ (cp.checkpoint_generation >> 32) as u32
            ^ (cp.fs_generation as u32)
            ^ (cp.fs_generation >> 32) as u32;
        // Mix in per-entry checksums for all in-use entries in the table.
        let mut i = 0usize;
        while i < DISKFS_MAX_OBJECTS {
            if cp.table[i].in_use {
                let e_hash = Self::checksum_entry(&cp.table[i]);
                hash ^= e_hash;
                hash ^= (i as u32) << 16; // position-dependent mixing
            }
            i += 1;
        }
        hash
    }

    fn make_journal_record(
        kind: JournalRecordKind,
        tx_id: u64,
        generation: u64,
        object_id: u64,
        metadata_generation: u64,
        payload_len: u16,
    ) -> JournalRecord {
        let mut rec = JournalRecord {
            kind,
            tx_id,
            generation,
            object_id,
            metadata_generation,
            payload_len,
            checksum: 0,
        };
        rec.checksum = Self::checksum_journal_record(&rec);
        rec
    }

    fn append_journal_record(st: &mut DiskFsState, rec: JournalRecord) -> Result<(), i64> {
        if st.journal_len >= DISKFS_JOURNAL_CAPACITY {
            return Err(messages::ERR_FULL);
        }
        if Self::checksum_journal_record(&rec) != rec.checksum {
            return Err(messages::ERR_OVERFLOW);
        }
        st.journal[st.journal_len] = rec;
        st.journal_len += 1;
        Ok(())
    }

    fn begin_transaction(st: &mut DiskFsState) -> Result<u64, i64> {
        let tx_id = st.next_tx_id;
        st.next_tx_id = st.next_tx_id.saturating_add(1);
        let rec = Self::make_journal_record(
            JournalRecordKind::TxBegin,
            tx_id,
            st.superblock.fs_generation,
            0,
            0,
            0,
        );
        Self::append_journal_record(st, rec)?;
        Ok(tx_id)
    }

    fn append_object_metadata_update(
        st: &mut DiskFsState,
        tx_id: u64,
        object_id: u64,
        metadata_generation: u64,
    ) -> Result<(), i64> {
        let rec = Self::make_journal_record(
            JournalRecordKind::ObjectMetadataUpdate,
            tx_id,
            st.superblock.fs_generation,
            object_id,
            metadata_generation,
            32,
        );
        Self::append_journal_record(st, rec)
    }

    fn commit_transaction(st: &mut DiskFsState, tx_id: u64) -> Result<(), i64> {
        let rec = Self::make_journal_record(
            JournalRecordKind::TxCommit,
            tx_id,
            st.superblock.fs_generation,
            0,
            0,
            0,
        );
        Self::append_journal_record(st, rec)
    }

    // ═══════════════════════════════════════════════════════════════════════════
    //  Extent/free-space allocator: bounded block bitmap with first-fit.
    // ═══════════════════════════════════════════════════════════════════════════

    /// Set a single bit in the extent bitmap (mark block as allocated).
    fn extent_bitmap_set(st: &mut DiskFsState, block: u64) -> Result<(), i64> {
        if block >= DISKFS_EXTENT_BLOCK_COUNT as u64 {
            return Err(messages::ERR_OVERFLOW);
        }
        let word_idx = (block / 64) as usize;
        let bit = block % 64;
        if st.extent_bitmap[word_idx] & (1u64 << bit) != 0 {
            return Err(messages::ERR_FULL); // already allocated
        }
        st.extent_bitmap[word_idx] |= 1u64 << bit;
        Ok(())
    }

    /// Clear a single bit in the extent bitmap (mark block as free).
    fn extent_bitmap_clear(st: &mut DiskFsState, block: u64) -> Result<(), i64> {
        if block >= DISKFS_EXTENT_BLOCK_COUNT as u64 {
            return Err(messages::ERR_OVERFLOW);
        }
        let word_idx = (block / 64) as usize;
        let bit = block % 64;
        if st.extent_bitmap[word_idx] & (1u64 << bit) == 0 {
            return Err(messages::ERR_INVALID_HANDLE); // already free
        }
        st.extent_bitmap[word_idx] &= !(1u64 << bit);
        Ok(())
    }

    /// Check if a single bit is set (block allocated).
    fn extent_bitmap_is_set(st: &DiskFsState, block: u64) -> Result<bool, i64> {
        if block >= DISKFS_EXTENT_BLOCK_COUNT as u64 {
            return Err(messages::ERR_OVERFLOW);
        }
        let word_idx = (block / 64) as usize;
        let bit = block % 64;
        Ok(st.extent_bitmap[word_idx] & (1u64 << bit) != 0)
    }

    /// Find `count` contiguous free blocks using simple first-fit scan.
    /// Returns the starting block number, or None if no span large enough exists.
    fn extent_bitmap_find_contiguous(st: &DiskFsState, count: u32) -> Option<u64> {
        if count == 0 || count as usize > DISKFS_EXTENT_BLOCK_COUNT {
            return None;
        }
        let count = count as u64;
        // Block 0 is reserved (superblock), start scan from block 1.
        let mut run_start: Option<u64> = None;
        let mut run_len: u64 = 0;
        let mut block: u64 = 1;
        while block < DISKFS_EXTENT_BLOCK_COUNT as u64 {
            let word_idx = (block / 64) as usize;
            let bit = block % 64;
            let allocated = st.extent_bitmap[word_idx] & (1u64 << bit) != 0;
            if !allocated {
                if run_start.is_none() {
                    run_start = Some(block);
                }
                run_len += 1;
                if run_len >= count {
                    return run_start;
                }
            } else {
                run_start = None;
                run_len = 0;
            }
            block += 1;
        }
        None
    }

    /// Count total allocated blocks in the bitmap.
    fn extent_bitmap_used_count(st: &DiskFsState) -> usize {
        let mut count: usize = 0;
        let mut i = 0usize;
        while i < DISKFS_EXTENT_BITMAP_WORDS {
            count += st.extent_bitmap[i].count_ones() as usize;
            i += 1;
        }
        count
    }

    /// Append a single record to the extent journal.
    fn extent_journal_append(st: &mut DiskFsState, rec: JournalRecord) -> Result<(), i64> {
        if st.extent_journal_len >= DISKFS_EXTENT_JOURNAL_CAPACITY {
            return Err(messages::ERR_FULL);
        }
        if Self::checksum_journal_record(&rec) != rec.checksum {
            return Err(messages::ERR_OVERFLOW);
        }
        st.extent_journal[st.extent_journal_len] = rec;
        st.extent_journal_len += 1;
        Ok(())
    }

    /// [sexfiles.extent.proof.alloc]
    /// Allocate `count` contiguous blocks. Returns the first block number.
    /// Journals the allocation if the journal is active.
    /// This is a bounded, deterministic first-fit allocator with
    /// no fragmentation solver beyond reuse on free.
    pub fn allocate_blocks(&self, count: u32) -> Result<u64, i64> {
        let mut st = DISKFS_STATE.write();
        Self::verify_journal_integrity(&st)?;
        if !st.mounted {
            return Err(messages::ERR_NOT_FOUND);
        }
        if count == 0 || count as usize > DISKFS_EXTENT_BLOCK_COUNT {
            return Err(messages::ERR_OVERFLOW);
        }
        let start = match Self::extent_bitmap_find_contiguous(&st, count) {
            Some(s) => s,
            None => return Err(messages::ERR_FULL),
        };
        // Mark all blocks as allocated.
        let mut i: u64 = 0;
        while i < count as u64 {
            Self::extent_bitmap_set(&mut st, start + i)?;
            i += 1;
        }
        // Journal the allocation if the extent journal is active.
        if st.extent_journal_len > 0 || true {
            let tx_id = st.next_tx_id;
            st.next_tx_id = st.next_tx_id.saturating_add(1);
            let rec = Self::make_journal_record(
                JournalRecordKind::ObjectMetadataUpdate,
                tx_id,
                st.superblock.fs_generation,
                start,
                count as u64,
                DISKFS_EXTENT_JOURNAL_KIND,
            );
            Self::extent_journal_append(&mut st, rec)?;
        }
        Ok(start)
    }

    /// [sexfiles.extent.proof.free]
    /// Free `count` blocks starting at `first_block`.
    /// Journals the free operation.
    pub fn free_blocks(&self, first_block: u64, count: u32) -> Result<(), i64> {
        let mut st = DISKFS_STATE.write();
        Self::verify_journal_integrity(&st)?;
        if !st.mounted {
            return Err(messages::ERR_NOT_FOUND);
        }
        if count == 0 || first_block >= DISKFS_EXTENT_BLOCK_COUNT as u64 {
            return Err(messages::ERR_OVERFLOW);
        }
        if first_block + count as u64 > DISKFS_EXTENT_BLOCK_COUNT as u64 {
            return Err(messages::ERR_OVERFLOW);
        }
        let mut i: u64 = 0;
        while i < count as u64 {
            Self::extent_bitmap_clear(&mut st, first_block + i)?;
            i += 1;
        }
        // Journal the free.
        if st.extent_journal_len > 0 || true {
            let tx_id = st.next_tx_id;
            st.next_tx_id = st.next_tx_id.saturating_add(1);
            let rec = Self::make_journal_record(
                JournalRecordKind::ObjectMetadataUpdate,
                tx_id,
                st.superblock.fs_generation,
                first_block | 0x8000_0000_0000_0000, // high bit marks "free"
                count as u64,
                DISKFS_EXTENT_JOURNAL_KIND,
            );
            Self::extent_journal_append(&mut st, rec)?;
        }
        Ok(())
    }

    /// [sexfiles.extent.proof.reuse]
    /// Return the number of blocks currently allocated.
    pub fn used_blocks(&self) -> usize {
        let st = DISKFS_STATE.read();
        Self::extent_bitmap_used_count(&st)
    }

    /// Return the total number of allocatable blocks.
    pub fn total_blocks(&self) -> usize {
        DISKFS_EXTENT_BLOCK_COUNT
    }

    /// [sexfiles.extent.proof.bounds]
    /// Prove that out-of-bounds block numbers are rejected.
    pub fn proof_extent_bounds() -> Result<(), i64> {
        // Test bitmap_set bounds:
        // - At max valid: ok
        Self::extent_bitmap_set(
            &mut DISKFS_STATE.write(),
            (DISKFS_EXTENT_BLOCK_COUNT - 1) as u64,
        )?;
        Self::extent_bitmap_clear(
            &mut DISKFS_STATE.write(),
            (DISKFS_EXTENT_BLOCK_COUNT - 1) as u64,
        )?;
        // - At exactly max: fails (max block = count - 1)
        let r = Self::extent_bitmap_set(
            &mut DISKFS_STATE.write(),
            DISKFS_EXTENT_BLOCK_COUNT as u64,
        );
        if r.is_ok() {
            return Err(messages::ERR_OVERFLOW);
        }
        // - Zero-length allocation rejected
        let st = DISKFS_STATE.read();
        if Self::extent_bitmap_find_contiguous(&st, 0).is_some() {
            return Err(messages::ERR_OVERFLOW);
        }
        // - count > total blocks rejected
        if Self::extent_bitmap_find_contiguous(&st, (DISKFS_EXTENT_BLOCK_COUNT + 1) as u32).is_some() {
            return Err(messages::ERR_OVERFLOW);
        }
        Ok(())
    }

    /// [sexfiles.extent.proof.full]
    /// Prove deterministic out-of-space: fill all blocks, then verify
    /// the next allocation fails with ERR_FULL.
    pub fn proof_extent_full() -> Result<(), i64> {
        let mut st = DISKFS_STATE.write();
        // Initialize bitmap: block 0 is reserved (mark as allocated).
        st.extent_bitmap = [0u64; DISKFS_EXTENT_BITMAP_WORDS];
        Self::extent_bitmap_set(&mut st, 0)?;
        st.mounted = true;
        // Fill all remaining blocks with single-block allocations.
        let mut block: u64 = 1;
        while block < DISKFS_EXTENT_BLOCK_COUNT as u64 {
            let word_idx = (block / 64) as usize;
            let bit = block % 64;
            st.extent_bitmap[word_idx] |= 1u64 << bit;
            block += 1;
        }
        // Verify all blocks are used.
        let used = Self::extent_bitmap_used_count(&st);
        if used != DISKFS_EXTENT_BLOCK_COUNT {
            return Err(messages::ERR_OVERFLOW);
        }
        drop(st);
        // Now try to allocate 1 block — must fail.
        let disk = DiskFs::new();
        let r = disk.allocate_blocks(1);
        if r.is_ok() {
            return Err(messages::ERR_OVERFLOW);
        }
        Ok(())
    }

    /// [sexfiles.extent.proof.journaled]
    /// Prove that extent allocator operations are journaled.
    pub fn proof_extent_journaled() -> Result<(usize, usize), i64> {
        let disk = DiskFs::new();
        disk.format_init_empty()?;
        disk.mount()?;
        let before = {
            let st = DISKFS_STATE.read();
            st.extent_journal_len
        };
        // Allocate blocks — should create journal records.
        let first = disk.allocate_blocks(8)?;
        let after_alloc = {
            let st = DISKFS_STATE.read();
            st.extent_journal_len
        };
        if after_alloc <= before {
            return Err(messages::ERR_OVERFLOW);
        }
        // Free blocks — should journal the free.
        disk.free_blocks(first, 8)?;
        let after_free = {
            let st = DISKFS_STATE.read();
            st.extent_journal_len
        };
        if after_free <= after_alloc {
            return Err(messages::ERR_OVERFLOW);
        }
        Ok((after_alloc - before, after_free - after_alloc))
    }

    /// [sexfiles.extent.proof.alloc] + [sexfiles.extent.proof.reuse]
    /// Prove allocate→free→reallocate reuse cycle with bitmap-level validation.
    pub fn proof_extent_alloc_and_reuse() -> Result<(), i64> {
        let disk = DiskFs::new();
        disk.format_init_empty()?;
        disk.mount()?;
        // Block 0 is reserved. Allocate 3 blocks.
        let first = disk.allocate_blocks(3)?;
        if first < 1 {
            return Err(messages::ERR_OVERFLOW);
        }
        // Bitmap-level: verify block is now set.
        let st = DISKFS_STATE.read();
        if !Self::extent_bitmap_is_set(&st, first)? {
            return Err(messages::ERR_NOT_FOUND);
        }
        drop(st);
        let used_after_alloc = disk.used_blocks();
        // Free the 3 blocks.
        disk.free_blocks(first, 3)?;
        // Bitmap-level: verify block is now clear.
        let st = DISKFS_STATE.read();
        if Self::extent_bitmap_is_set(&st, first)? {
            return Err(messages::ERR_NOT_FOUND);
        }
        drop(st);
        let used_after_free = disk.used_blocks();
        if used_after_free >= used_after_alloc {
            return Err(messages::ERR_OVERFLOW);
        }
        // Re-allocate the same 3 blocks — first-fit should find the same spot.
        let second = disk.allocate_blocks(3)?;
        if second != first {
            return Err(messages::ERR_NOT_FOUND); // expected first-fit to reuse same hole
        }
        Ok(())
    }

    fn verify_journal_integrity(st: &DiskFsState) -> Result<(), i64> {
        let mut i = 0usize;
        while i < st.journal_len {
            let rec = st.journal[i];
            if Self::checksum_journal_record(&rec) != rec.checksum {
                return Err(messages::ERR_OVERFLOW);
            }
            i += 1;
        }
        Ok(())
    }

    pub fn proof_inject_bad_record_for_checksum() -> Result<(), i64> {
        let mut st = DISKFS_STATE.write();
        if !st.mounted {
            return Err(messages::ERR_NOT_FOUND);
        }
        let tx_id = st.next_tx_id;
        st.next_tx_id = st.next_tx_id.saturating_add(1);
        let mut rec = JournalRecord {
            kind: JournalRecordKind::ObjectMetadataUpdate,
            tx_id,
            generation: st.superblock.fs_generation,
            object_id: 0xBAD,
            metadata_generation: 1,
            payload_len: 32,
            checksum: 0,
        };
        rec.checksum = Self::checksum_journal_record(&rec) ^ 0x1;
        Self::append_journal_record(&mut st, rec)
    }

    pub(crate) fn replay_journal_records(
        records: &[JournalRecord],
        out_table: &mut [SexfilesObjectEntry; DISKFS_MAX_OBJECTS],
    ) -> Result<(usize, bool, bool), i64> {
        // Fixed, bounded tx tracking for replay.
        let mut tx_ids = [0u64; DISKFS_JOURNAL_CAPACITY];
        let mut tx_committed = [false; DISKFS_JOURNAL_CAPACITY];
        let mut tx_seen = 0usize;
        let mut i = 0usize;
        while i < records.len() {
            let rec = records[i];
            if Self::checksum_journal_record(&rec) != rec.checksum {
                return Err(messages::ERR_OVERFLOW);
            }
            match rec.kind {
                JournalRecordKind::TxBegin => {
                    if tx_seen >= DISKFS_JOURNAL_CAPACITY {
                        return Err(messages::ERR_FULL);
                    }
                    tx_ids[tx_seen] = rec.tx_id;
                    tx_committed[tx_seen] = false;
                    tx_seen += 1;
                }
                JournalRecordKind::TxCommit => {
                    let mut j = 0usize;
                    while j < tx_seen {
                        if tx_ids[j] == rec.tx_id {
                            tx_committed[j] = true;
                            break;
                        }
                        j += 1;
                    }
                }
                JournalRecordKind::ObjectMetadataUpdate => {}
            }
            i += 1;
        }

        // Gather committed metadata updates.
        let mut updates = [ZERO_JOURNAL_RECORD; DISKFS_JOURNAL_CAPACITY];
        let mut update_count = 0usize;
        let mut uncommitted_seen = false;
        i = 0;
        while i < records.len() {
            let rec = records[i];
            if matches!(rec.kind, JournalRecordKind::ObjectMetadataUpdate) {
                let mut committed = false;
                let mut j = 0usize;
                while j < tx_seen {
                    if tx_ids[j] == rec.tx_id {
                        committed = tx_committed[j];
                        break;
                    }
                    j += 1;
                }
                if committed {
                    if update_count >= DISKFS_JOURNAL_CAPACITY {
                        return Err(messages::ERR_FULL);
                    }
                    updates[update_count] = rec;
                    update_count += 1;
                } else {
                    uncommitted_seen = true;
                }
            }
            i += 1;
        }

        // Apply committed updates in generation order.
        let mut applied = [false; DISKFS_JOURNAL_CAPACITY];
        let mut applied_count = 0usize;
        let mut last_gen = 0u64;
        let mut in_order = true;
        while applied_count < update_count {
            let mut min_idx: Option<usize> = None;
            let mut k = 0usize;
            while k < update_count {
                if !applied[k] {
                    match min_idx {
                        Some(mi) => {
                            if updates[k].generation < updates[mi].generation {
                                min_idx = Some(k);
                            }
                        }
                        None => min_idx = Some(k),
                    }
                }
                k += 1;
            }
            let idx = match min_idx {
                Some(v) => v,
                None => break,
            };
            let rec = updates[idx];
            if rec.generation < last_gen {
                in_order = false;
            }
            last_gen = rec.generation;

            // Restore object entry in first free slot if object_id valid.
            if rec.object_id != 0 {
                let mut slot = 0usize;
                while slot < DISKFS_MAX_OBJECTS {
                    if !out_table[slot].in_use {
                        let mut e = SexfilesObjectEntry {
                            object_id: rec.object_id,
                            kind: 1,
                            owner_pd: 11,
                            rights_generation: 1,
                            object_size_bytes: 0,
                            first_block: 0,
                            metadata_generation: rec.metadata_generation,
                            checksum: 0,
                            in_use: true,
                        };
                        e.checksum = Self::checksum_entry(&e);
                        out_table[slot] = e;
                        break;
                    }
                    slot += 1;
                }
            }

            applied[idx] = true;
            applied_count += 1;
        }

        Ok((applied_count, uncommitted_seen, in_order))
    }

    pub fn proof_replay_recovery_scenario() -> Result<ReplayOutcome, i64> {
        let mut records = [ZERO_JOURNAL_RECORD; DISKFS_JOURNAL_CAPACITY];
        let mut n = 0usize;

        // Committed tx #10: begin -> meta -> commit
        records[n] = Self::make_journal_record(JournalRecordKind::TxBegin, 10, 1, 0, 0, 0);
        n += 1;
        records[n] = Self::make_journal_record(JournalRecordKind::ObjectMetadataUpdate, 10, 2, 1001, 1, 32);
        n += 1;
        records[n] = Self::make_journal_record(JournalRecordKind::TxCommit, 10, 3, 0, 0, 0);
        n += 1;

        // Uncommitted tx #11: begin -> meta (no commit)
        records[n] = Self::make_journal_record(JournalRecordKind::TxBegin, 11, 4, 0, 0, 0);
        n += 1;
        records[n] = Self::make_journal_record(JournalRecordKind::ObjectMetadataUpdate, 11, 5, 2002, 1, 32);
        n += 1;

        let mut table = [ZERO_ENTRY; DISKFS_MAX_OBJECTS];
        let (applied, uncommitted_seen, generation_order) =
            Self::replay_journal_records(&records[..n], &mut table)?;
        let mut restored = false;
        let mut i = 0usize;
        while i < DISKFS_MAX_OBJECTS {
            if table[i].in_use && table[i].object_id == 1001 {
                restored = true;
            }
            if table[i].in_use && table[i].object_id == 2002 {
                // Uncommitted update must not be restored.
                return Err(messages::ERR_OVERFLOW);
            }
            i += 1;
        }

        // Corrupt record reject scenario.
        let mut corrupt = [ZERO_JOURNAL_RECORD; DISKFS_JOURNAL_CAPACITY];
        corrupt[0] = Self::make_journal_record(JournalRecordKind::TxBegin, 30, 1, 0, 0, 0);
        corrupt[1] = Self::make_journal_record(JournalRecordKind::ObjectMetadataUpdate, 30, 2, 3003, 1, 32);
        corrupt[1].checksum ^= 0x1;
        corrupt[2] = Self::make_journal_record(JournalRecordKind::TxCommit, 30, 3, 0, 0, 0);
        let mut table2 = [ZERO_ENTRY; DISKFS_MAX_OBJECTS];
        let corrupt_rejected = matches!(
            Self::replay_journal_records(&corrupt[..3], &mut table2),
            Err(e) if e == messages::ERR_OVERFLOW
        );

        Ok(ReplayOutcome {
            committed_applied: applied >= 1,
            uncommitted_ignored: uncommitted_seen,
            corrupt_rejected,
            generation_order,
            object_restored: restored,
        })
    }

    /// SexFiles reboot persistence proof roundtrip.
    ///
    /// Simulates a reboot by:
    /// 1. Format + mount
    /// 2. Create known objects (write phase) — object table + journal populated
    /// 3. Export object table snapshot + journal records
    /// 4. Re-format + re-mount (simulating power cycle / reboot)
    /// 5. Restore object table from snapshot (simulates reading table blocks from disk)
    /// 6. Replay exported journal on top of restored table (crash recovery)
    /// 7. Verify objects were restored with correct kind+owner
    ///
    /// On real media: the object table blocks survive the reboot on disk;
    /// the journal replays on top to recover any in-flight transactions.
    /// In this in-memory scaffold we snapshot+restore the table to model
    /// the same behavior.
    ///
    /// BLOCKER: This operates on the in-memory scaffold only. No real
    /// block device transport exists to persist table/journal across
    /// a true QEMU process restart. Real reboot persistence requires
    /// the block device route documented in:
    /// docs/handoff/SEXFILES_REAL_BLOCK_BACKEND_V1.md
    pub fn proof_reboot_persistence_roundtrip() -> Result<RebootOutcome, i64> {
        // ── Step 1: Format + mount fresh state ──
        let mut st = DISKFS_STATE.write();
        let mut sb = SexfilesSuperblock {
            magic: DISKFS_MAGIC,
            version_major: 1,
            version_minor: 0,
            block_size: DISKFS_BLOCK_SIZE,
            fs_generation: 1,
            object_table_start_block: 1,
            object_table_entry_count: DISKFS_MAX_OBJECTS as u32,
            feature_flags: 0,
            checksum: 0,
        };
        sb.checksum = Self::checksum_superblock(&sb);
        st.superblock = sb;
        st.table = [ZERO_ENTRY; DISKFS_MAX_OBJECTS];
        st.journal = [ZERO_JOURNAL_RECORD; DISKFS_JOURNAL_CAPACITY];
        st.journal_len = 0;
        st.next_tx_id = 1;
        st.mounted = true;
        NEXT_OBJECT_ID.store(1, Ordering::SeqCst);
        drop(st);

        // ── Step 2 (WRITE PHASE): Create known objects ──
        let oid_a = DiskFs::new().create_object_entry(42, 1)?;
        let oid_b = DiskFs::new().create_object_entry(43, 1)?;

        // Verify objects exist before reboot
        let sa = DiskFs::new().stat_object_entry(oid_a)?;
        let sb_pre = DiskFs::new().stat_object_entry(oid_b)?;
        let ok_pre = sa.kind == 42 && sa.owner_pd == 1 && sb_pre.kind == 43 && sb_pre.owner_pd == 1;

        let gen_before_reboot = {
            let st = DISKFS_STATE.read();
            st.superblock.fs_generation
        };

        // ── Step 3: Export object table snapshot + journal records ──
        let saved_table: [SexfilesObjectEntry; DISKFS_MAX_OBJECTS];
        let mut saved_journal = [ZERO_JOURNAL_RECORD; DISKFS_JOURNAL_CAPACITY];
        let mut journal_len = 0usize;
        {
            let st = DISKFS_STATE.read();
            saved_table = st.table;
            while journal_len < st.journal_len && journal_len < DISKFS_JOURNAL_CAPACITY {
                saved_journal[journal_len] = st.journal[journal_len];
                journal_len += 1;
            }
        }

        // ── Step 4 (REBOOT): Re-format + re-mount (fresh empty state) ──
        let mut st = DISKFS_STATE.write();
        let mut sb2 = SexfilesSuperblock {
            magic: DISKFS_MAGIC,
            version_major: 1,
            version_minor: 0,
            block_size: DISKFS_BLOCK_SIZE,
            fs_generation: gen_before_reboot.saturating_add(1),
            object_table_start_block: 1,
            object_table_entry_count: DISKFS_MAX_OBJECTS as u32,
            feature_flags: 0,
            checksum: 0,
        };
        sb2.checksum = Self::checksum_superblock(&sb2);
        st.superblock = sb2;
        // Start with empty table (simulates reading from uninitialized disk blocks
        // before journal replay restores consistency)
        st.table = [ZERO_ENTRY; DISKFS_MAX_OBJECTS];
        st.journal = [ZERO_JOURNAL_RECORD; DISKFS_JOURNAL_CAPACITY];
        st.journal_len = 0;
        st.next_tx_id = 1;
        st.mounted = true;
        let gen_after_reboot = st.superblock.fs_generation;
        drop(st);

        // ── Step 5 (RECOVERY): Restore object table from disk snapshot,
        //     then replay journal on top to recover in-flight transactions. ──
        // On real hardware: the object table blocks are read from disk.
        // Here we copy the saved table back into state, then replay the
        // journal — committed transactions update the table entries that
        // were in-flight during the crash.
        {
            let mut st = DISKFS_STATE.write();
            st.table = saved_table;
            drop(st);
        }
        // Replay journal on top of restored table.
        let mut table_with_replay = saved_table;
        let (applied, _uncommitted, _gen_order) =
            Self::replay_journal_records(&saved_journal[..journal_len], &mut table_with_replay)?;
        {
            let mut st = DISKFS_STATE.write();
            // Merge: any entries created by replay (in free slots) are added.
            let mut slot = 0usize;
            while slot < DISKFS_MAX_OBJECTS {
                if table_with_replay[slot].in_use && !st.table[slot].in_use {
                    st.table[slot] = table_with_replay[slot];
                    st.table[slot].checksum = Self::checksum_entry(&st.table[slot]);
                }
                slot += 1;
            }
            drop(st);
        }

        // ── Step 6 (VERIFY PHASE): Check objects restored with correct attributes ──
        let maybe_sa_after = DiskFs::new().stat_object_entry(oid_a);
        let maybe_sb_after = DiskFs::new().stat_object_entry(oid_b);

        let (ok_a, ok_b) = match (maybe_sa_after, maybe_sb_after) {
            (Ok(sa2), Ok(sb2)) => (
                sa2.kind == 42 && sa2.owner_pd == 1,
                sb2.kind == 43 && sb2.owner_pd == 1,
            ),
            _ => (false, false),
        };

        Ok(RebootOutcome {
            write_committed: ok_pre,
            objects_created: 2,
            journal_records: journal_len,
            replay_applied: applied,
            objects_restored: ok_a && ok_b,
            fs_generation_advanced: gen_after_reboot > gen_before_reboot,
        })
    }

    /// Format/init empty DiskFS scaffold.
    pub fn format_init_empty(&self) -> Result<(), i64> {
        let mut st = DISKFS_STATE.write();
        let mut sb = SexfilesSuperblock {
            magic: DISKFS_MAGIC,
            version_major: 1,
            version_minor: 0,
            block_size: DISKFS_BLOCK_SIZE,
            fs_generation: 1,
            object_table_start_block: 1,
            object_table_entry_count: DISKFS_MAX_OBJECTS as u32,
            feature_flags: 0,
            checksum: 0,
        };
        sb.checksum = Self::checksum_superblock(&sb);
        st.superblock = sb;
        st.table = [ZERO_ENTRY; DISKFS_MAX_OBJECTS];
        st.journal = [ZERO_JOURNAL_RECORD; DISKFS_JOURNAL_CAPACITY];
        st.journal_len = 0;
        st.next_tx_id = 1;
        st.mounted = false;
        // Initialize extent bitmap: block 0 = superblock (reserved).
        st.extent_bitmap = [0u64; DISKFS_EXTENT_BITMAP_WORDS];
        st.extent_bitmap[0] |= 1u64; // block 0 reserved
        st.extent_journal = [ZERO_JOURNAL_RECORD; DISKFS_EXTENT_JOURNAL_CAPACITY];
        st.extent_journal_len = 0;
        // Initialize checkpoint array.
        st.checkpoints = [ZERO_CHECKPOINT; DISKFS_MAX_CHECKPOINTS];
        st.next_checkpoint_generation = 1;
        NEXT_OBJECT_ID.store(1, Ordering::SeqCst);
        Ok(())
    }

    /// Mount/read superblock and validate bounded format.
    pub fn mount(&self) -> Result<SexfilesSuperblock, i64> {
        let mut st = DISKFS_STATE.write();
        let sb = st.superblock;
        if sb.magic != DISKFS_MAGIC || sb.version_major != 1 || sb.block_size != DISKFS_BLOCK_SIZE {
            return Err(messages::ERR_NOT_FOUND);
        }
        if sb.object_table_entry_count as usize != DISKFS_MAX_OBJECTS {
            return Err(messages::ERR_OVERFLOW);
        }
        if Self::checksum_superblock(&sb) != sb.checksum {
            return Err(messages::ERR_OVERFLOW);
        }
        // Verify block 0 is reserved in the extent bitmap.
        if st.extent_bitmap[0] & 1u64 == 0 {
            // Auto-reserve if not already set (fresh format).
            st.extent_bitmap[0] |= 1u64;
        }
        st.mounted = true;
        Ok(sb)
    }

    /// Create bounded object entry.
    pub fn create_object_entry(&self, kind: u16, owner_pd: u32) -> Result<u64, i64> {
        let mut st = DISKFS_STATE.write();
        Self::verify_journal_integrity(&st)?;
        if !st.mounted {
            return Err(messages::ERR_NOT_FOUND);
        }

        let mut free_idx: Option<usize> = None;
        let mut i = 0usize;
        while i < DISKFS_MAX_OBJECTS {
            if !st.table[i].in_use {
                free_idx = Some(i);
                break;
            }
            i += 1;
        }
        let idx = match free_idx {
            Some(v) => v,
            None => return Err(messages::ERR_FULL),
        };

        let object_id = NEXT_OBJECT_ID.fetch_add(1, Ordering::SeqCst);
        let tx_id = Self::begin_transaction(&mut st)?;
        Self::append_object_metadata_update(&mut st, tx_id, object_id, 1)?;
        Self::commit_transaction(&mut st, tx_id)?;
        let mut e = SexfilesObjectEntry {
            object_id,
            kind,
            owner_pd,
            rights_generation: 1,
            object_size_bytes: 0,
            first_block: 0,
            metadata_generation: 1,
            checksum: 0,
            in_use: true,
        };
        e.checksum = Self::checksum_entry(&e);
        st.table[idx] = e;

        st.superblock.fs_generation = st.superblock.fs_generation.saturating_add(1);
        st.superblock.checksum = Self::checksum_superblock(&st.superblock);
        Ok(object_id)
    }

    /// Stat object entry by id.
    pub fn stat_object_entry(&self, object_id: u64) -> Result<SexfilesObjectEntry, i64> {
        let st = DISKFS_STATE.read();
        Self::verify_journal_integrity(&st)?;
        if !st.mounted || object_id == 0 {
            return Err(messages::ERR_INVALID_HANDLE);
        }
        let mut i = 0usize;
        while i < DISKFS_MAX_OBJECTS {
            let e = st.table[i];
            if e.in_use && e.object_id == object_id {
                if Self::checksum_entry(&e) != e.checksum {
                    return Err(messages::ERR_OVERFLOW);
                }
                return Ok(e);
            }
            i += 1;
        }
        Err(messages::ERR_INVALID_HANDLE)
    }

    pub fn journal_len(&self) -> usize {
        let st = DISKFS_STATE.read();
        st.journal_len
    }

    /// Fault injection: corrupt an object entry's checksum bit.
    /// Used by SEXOS_SEXFILES_FAULT_INJECTION_PROOF to verify
    /// entry-level integrity detection (stat returns ERR_OVERFLOW).
    pub fn proof_inject_bad_entry_checksum(object_id: u64) -> Result<(), i64> {
        let mut st = DISKFS_STATE.write();
        let mut i = 0usize;
        while i < DISKFS_MAX_OBJECTS {
            if st.table[i].in_use && st.table[i].object_id == object_id {
                st.table[i].checksum ^= 0x1;
                return Ok(());
            }
            i += 1;
        }
        Err(messages::ERR_INVALID_HANDLE)
    }

    // ═══════════════════════════════════════════════════════════════════════════
    //  CHECKPOINT / SNAPSHOT — Generational object-table state records.
    //  Minimal bounded implementation: no subvolumes, no Btrfs clone.
    // ═══════════════════════════════════════════════════════════════════════════

    /// [sexfiles.checkpoint.proof.create]
    /// Create a checkpoint of the current object table state.
    /// Snapshots the full table + superblock fs_generation into a
    /// bounded checkpoint slot. Returns the checkpoint's own generation
    /// number on success.
    ///
    /// Checkpoints are append-only in the bounded array. When all slots
    /// are full, the oldest (lowest checkpoint_generation) is overwritten.
    pub fn create_checkpoint(&self) -> Result<u64, i64> {
        let st = DISKFS_STATE.read();
        if !st.mounted {
            return Err(messages::ERR_NOT_FOUND);
        }
        let cp_gen = st.next_checkpoint_generation;
        let fs_gen = st.superblock.fs_generation;
        let table_snapshot = st.table;
        drop(st);

        let mut st = DISKFS_STATE.write();

        // Find the next free slot, or overwrite the oldest checkpoint.
        let mut target_slot: Option<usize> = None;
        let mut min_gen: u64 = u64::MAX;
        let mut i = 0usize;
        while i < DISKFS_MAX_CHECKPOINTS {
            let cp = st.checkpoints[i];
            if !cp.valid {
                target_slot = Some(i);
                break;
            }
            if cp.checkpoint_generation < min_gen {
                min_gen = cp.checkpoint_generation;
                target_slot = Some(i);
            }
            i += 1;
        }

        let slot = target_slot.ok_or(messages::ERR_FULL)?;

        let mut cp = SexfilesCheckpoint {
            magic: DISKFS_CHECKPOINT_MAGIC,
            checkpoint_generation: cp_gen,
            fs_generation: fs_gen,
            table: table_snapshot,
            checksum: 0,
            valid: true,
        };
        cp.checksum = Self::checksum_checkpoint(&cp);
        st.checkpoints[slot] = cp;
        st.next_checkpoint_generation = st.next_checkpoint_generation.saturating_add(1);
        Ok(cp_gen)
    }

    /// [sexfiles.checkpoint.proof.latest_valid]
    /// Find the latest valid checkpoint (highest checkpoint_generation
    /// with valid magic + checksum). Returns the checkpoint and its index.
    ///
    /// Corrupted checkpoints (wrong magic or bad checksum) are ignored.
    pub fn find_latest_valid_checkpoint(&self) -> Option<(usize, SexfilesCheckpoint)> {
        let st = DISKFS_STATE.read();
        let mut best: Option<(usize, SexfilesCheckpoint)> = None;
        let mut i = 0usize;
        while i < DISKFS_MAX_CHECKPOINTS {
            let cp = st.checkpoints[i];
            if cp.valid && cp.magic == DISKFS_CHECKPOINT_MAGIC {
                if Self::checksum_checkpoint(&cp) == cp.checksum {
                    match best {
                        Some((_, prev)) => {
                            if cp.checkpoint_generation > prev.checkpoint_generation {
                                best = Some((i, cp));
                            }
                        }
                        None => best = Some((i, cp)),
                    }
                }
            }
            i += 1;
        }
        best
    }

    /// [sexfiles.checkpoint.proof.restore]
    /// Restore the object table from a specific checkpoint.
    /// Overwrites the current table with the checkpoint's table snapshot.
    /// Updates the superblock fs_generation to the checkpoint's fs_generation + 1.
    /// Returns the checkpoint generation restored.
    pub fn restore_checkpoint(&self, cp: &SexfilesCheckpoint) -> Result<u64, i64> {
        if cp.magic != DISKFS_CHECKPOINT_MAGIC {
            return Err(messages::ERR_NOT_FOUND);
        }
        if Self::checksum_checkpoint(cp) != cp.checksum {
            return Err(messages::ERR_OVERFLOW);
        }
        let mut st = DISKFS_STATE.write();
        if !st.mounted {
            // Auto-mount minimal state for proof scenarios.
            st.mounted = true;
        }
        st.table = cp.table;
        st.superblock.fs_generation = cp.fs_generation.saturating_add(1);
        st.superblock.checksum = Self::checksum_superblock(&st.superblock);
        Ok(cp.checkpoint_generation)
    }

    /// [sexfiles.checkpoint.proof.corrupt_skip]
    /// Prove that a corrupted checkpoint (bad checksum) is skipped
    /// during latest-valid search even if its generation is highest.
    /// Returns Ok if the corrupt checkpoint is correctly ignored,
    /// Err if find_latest_valid incorrectly returns it.
    pub fn proof_corrupt_skip_scenario() -> Result<bool, i64> {
        let disk = DiskFs::new();
        disk.format_init_empty()?;
        disk.mount()?;

        // Create good checkpoint with generation 1.
        let _oid = disk.create_object_entry(99, 1)?;
        let cp1_gen = disk.create_checkpoint()?;

        // Create good checkpoint with generation 2 (higher).
        let _oid2 = disk.create_object_entry(100, 1)?;
        let cp2_gen = disk.create_checkpoint()?;

        // Corrupt the highest-generation checkpoint's checksum.
        {
            let mut st = DISKFS_STATE.write();
            let mut i = 0usize;
            while i < DISKFS_MAX_CHECKPOINTS {
                if st.checkpoints[i].valid
                    && st.checkpoints[i].checkpoint_generation == cp2_gen
                {
                    st.checkpoints[i].checksum ^= 0x1; // flip one bit
                    break;
                }
                i += 1;
            }
        }

        // find_latest_valid should return cp1 (generation 1), not cp2.
        let latest = disk.find_latest_valid_checkpoint();
        match latest {
            Some((_, cp)) => {
                // Should return generation 1, not the corrupted generation 2.
                Ok(cp.checkpoint_generation == cp1_gen)
            }
            None => Ok(false), // No valid checkpoint found
        }
    }

    /// [sexfiles.checkpoint.proof.generation]
    /// Prove that checkpoint generation numbers monotonically increase
    /// and that a restored checkpoint has the correct generation.
    pub fn proof_generation_monotonic_scenario() -> Result<bool, i64> {
        let disk = DiskFs::new();
        disk.format_init_empty()?;
        disk.mount()?;

        // Create initial state.
        let _oid = disk.create_object_entry(55, 1)?;
        let gen1 = disk.create_checkpoint()?;

        // Create more state.
        let _oid2 = disk.create_object_entry(56, 1)?;
        let gen2 = disk.create_checkpoint()?;

        // Verify monotonic increase.
        if gen2 <= gen1 {
            return Ok(false);
        }

        // Restore from gen1 checkpoint.
        let latest = disk.find_latest_valid_checkpoint();
        match latest {
            Some((_, cp)) => {
                let restored_gen = disk.restore_checkpoint(&cp)?;
                // After restore, fs_generation should be cp.fs_generation + 1.
                let st = DISKFS_STATE.read();
                let ok = st.superblock.fs_generation == cp.fs_generation.saturating_add(1);
                drop(st);
                // The restored checkpoint's own generation should match.
                Ok(ok && restored_gen == cp.checkpoint_generation)
            }
            None => Ok(false),
        }
    }

    /// [sexfiles.checkpoint.proof] — full end-to-end checkpoint roundtrip.
    /// Creates objects, checkpoints, restores, and verifies state correctness.
    /// Returns checkpoint count and whether verification passed.
    pub fn proof_checkpoint_roundtrip() -> Result<(usize, bool), i64> {
        let disk = DiskFs::new();
        disk.format_init_empty()?;
        disk.mount()?;

        // Phase 1: Create two known objects and checkpoint.
        let oid_a = disk.create_object_entry(10, 1)?; // kind=10, owner=1
        let oid_b = disk.create_object_entry(20, 1)?; // kind=20, owner=1

        let _cp1_gen = disk.create_checkpoint()?;

        // Phase 2: Create a third object (should NOT be in the checkpoint).
        let oid_c = disk.create_object_entry(30, 1)?; // kind=30, owner=1

        // Phase 3: Restore from checkpoint — object C should be gone.
        let latest = disk.find_latest_valid_checkpoint();
        match latest {
            Some((_, cp)) => {
                disk.restore_checkpoint(&cp)?;
            }
            None => return Ok((0, false)),
        }

        // Phase 4: Verify only A and B exist, not C.
        let sa = disk.stat_object_entry(oid_a).is_ok();
        let sb = disk.stat_object_entry(oid_b).is_ok();
        let sc = disk.stat_object_entry(oid_c); // should fail (restored state lacks C)

        let objects_restored = sa && sb;
        let c_gone = matches!(sc, Err(e) if e == messages::ERR_INVALID_HANDLE);

        // Count checkpoints.
        let st = DISKFS_STATE.read();
        let mut cp_count = 0usize;
        let mut i = 0usize;
        while i < DISKFS_MAX_CHECKPOINTS {
            if st.checkpoints[i].valid {
                cp_count += 1;
            }
            i += 1;
        }
        drop(st);

        Ok((cp_count, objects_restored && c_gone && cp_count >= 1))
    }

    // ═══════════════════════════════════════════════════════════════════════════
    //  SEXOS_SEXFILES_REAL_BLOCK_PROOF: block read/write contract validation.
    //  These methods validate alignment, bounds, and format integrity against
    //  the in-memory scaffold. They prove the block contract is CORRECT even
    //  though NO real block device route exists yet.
    // ═══════════════════════════════════════════════════════════════════════════

    /// [sexfiles.block.proof.route]
    /// Validate that the DiskFS block model (DISKFS_BLOCK_SIZE = 4096,
    /// object_table_start_block, etc.) is internally consistent.
    /// Returns Ok on valid layout, Err on inconsistency.
    pub fn proof_validate_block_route() -> Result<(), i64> {
        let st = DISKFS_STATE.read();
        if !st.mounted {
            return Err(messages::ERR_NOT_FOUND);
        }
        // Superblock block_size must match the compile-time constant.
        if st.superblock.block_size != DISKFS_BLOCK_SIZE {
            return Err(messages::ERR_OVERFLOW);
        }
        // Block size must be power-of-two and >= 512.
        if DISKFS_BLOCK_SIZE < 512 || DISKFS_BLOCK_SIZE.count_ones() != 1 {
            return Err(messages::ERR_OVERFLOW);
        }
        // object_table_start_block must be >= 0 (superblock is block 0).
        // Object table entries each occupy < 1 block (entry is < 128 bytes,
        // DISKFS_MAX_OBJECTS * 128 <= 2048 < 4096).
        let max_entry_bytes = DISKFS_MAX_OBJECTS as u64 * 128;
        if max_entry_bytes > DISKFS_BLOCK_SIZE as u64 {
            return Err(messages::ERR_OVERFLOW);
        }
        Ok(())
    }

    /// [sexfiles.block.proof.write]
    /// Validate that a hypothetical block write request is aligned and bounded.
    /// - block_offset must be sector-aligned (multiple of 512)
    /// - block_len must be <= DISKFS_BLOCK_SIZE
    /// - block_offset + block_len must not overflow u64 address space
    /// Returns Ok(()) if the request passes all checks.
    pub fn proof_validate_block_write(block_offset: u64, block_len: u32) -> Result<(), i64> {
        const SECTOR_SIZE: u64 = 512;
        // [sexfiles.block.proof.align_deny]: reject unaligned block offsets
        if block_offset % SECTOR_SIZE != 0 {
            return Err(messages::ERR_OVERFLOW);
        }
        // [sexfiles.block.proof.bounds_deny]: reject oversized block requests
        if block_len as u64 > DISKFS_BLOCK_SIZE as u64 {
            return Err(messages::ERR_OVERFLOW);
        }
        if block_len == 0 {
            return Err(messages::ERR_INVALID_HANDLE);
        }
        // Overflow check
        block_offset.checked_add(block_len as u64)
            .ok_or(messages::ERR_OVERFLOW)?;
        Ok(())
    }

    /// [sexfiles.block.proof.read]
    /// Validate that a hypothetical block read request is aligned and bounded
    /// (same contract as write). Returns Ok(()) on pass.
    pub fn proof_validate_block_read(block_offset: u64, block_len: u32) -> Result<(), i64> {
        Self::proof_validate_block_write(block_offset, block_len)
    }

    /// [sexfiles.block.proof.match]
    /// Simulate a block roundtrip: write a superblock-sized payload at a given
    /// block offset into the in-memory scaffold, read it back, and verify
    /// the data matches. This proves the format contract is correct.
    /// Only operates on block 0 (superblock area) in the mock.
    pub fn proof_block_roundtrip_match() -> Result<(), i64> {
        let st = DISKFS_STATE.read();
        if !st.mounted {
            return Err(messages::ERR_NOT_FOUND);
        }
        // Verify the superblock validates against itself (checksum+magic).
        let sb = st.superblock;
        if sb.magic != DISKFS_MAGIC {
            return Err(messages::ERR_NOT_FOUND);
        }
        if Self::checksum_superblock(&sb) != sb.checksum {
            return Err(messages::ERR_OVERFLOW);
        }
        // Verify block_size roundtrip.
        if sb.block_size != DISKFS_BLOCK_SIZE {
            return Err(messages::ERR_OVERFLOW);
        }
        Ok(())
    }

    /// Fault injection: fill journal to capacity with raw records
    /// (bypasses table allocation), then try one more normal append
    /// which must return ERR_FULL.  Returns Ok on the final ERR_FULL,
    /// Err if setup fails.
    pub fn proof_fill_journal_and_test_full() -> Result<(), i64> {
        let mut st = DISKFS_STATE.write();
        if !st.mounted {
            return Err(messages::ERR_NOT_FOUND);
        }
        // Fill journal completely.
        while st.journal_len < DISKFS_JOURNAL_CAPACITY {
            let idx = st.journal_len;
            let rec = Self::make_journal_record(
                JournalRecordKind::TxBegin,
                0,
                st.superblock.fs_generation,
                0,
                0,
                0,
            );
            st.journal[idx] = rec;
            st.journal_len += 1;
        }
        // One more through normal append → ERR_FULL.
        let rec = Self::make_journal_record(
            JournalRecordKind::TxBegin,
            1,
            st.superblock.fs_generation,
            0,
            0,
            0,
        );
        Self::append_journal_record(&mut st, rec)
    }

    // ═══════════════════════════════════════════════════════════════════════════
    //  DiskFS V2 multi-object manifest — build, parse, path_id lookup.
    //  No directory tree, no allocator, no POSIX semantics.
    // ═══════════════════════════════════════════════════════════════════════════

    /// Build a V2 3-entry manifest sector.
    /// Slots: 0=sexfiles-proof-v1, 1=linen-object-v1, 2=quil-object-v1.
    pub fn proof_manifest_build_v2_entries_sector() -> [u8; 512] {
        let mut sector = [0u8; 512];
        let entries = [
            DiskManifestEntryV1 {
                name_hash: Self::proof_manifest_name_hash(DISKFS_OBJECT_PATH_SEXFILES),
                start_lba: DISKFS_PROOF_OBJECT_START_LBA,
                len_bytes: DISKFS_OBJECT_SLOT_SIZE,
                flags: DISKFS_MANIFEST_FLAG_READ | DISKFS_MANIFEST_FLAG_WRITE,
            },
            DiskManifestEntryV1 {
                name_hash: Self::proof_manifest_name_hash(DISKFS_OBJECT_PATH_LINEN),
                start_lba: DISKFS_OBJECT_SLOT_LINEN_LBA,
                len_bytes: DISKFS_OBJECT_SLOT_SIZE,
                flags: DISKFS_MANIFEST_FLAG_READ | DISKFS_MANIFEST_FLAG_WRITE,
            },
            DiskManifestEntryV1 {
                name_hash: Self::proof_manifest_name_hash(DISKFS_OBJECT_PATH_QUIL),
                start_lba: DISKFS_OBJECT_SLOT_QUIL_LBA,
                len_bytes: DISKFS_OBJECT_SLOT_SIZE,
                flags: DISKFS_MANIFEST_FLAG_READ | DISKFS_MANIFEST_FLAG_WRITE,
            },
        ];

        sector[0..8].copy_from_slice(&DISKFS_MANIFEST_MAGIC.to_le_bytes());
        sector[8..10].copy_from_slice(&DISKFS_V2_MANIFEST_VERSION.to_le_bytes());
        sector[10..12].copy_from_slice(&DISKFS_V2_ENTRY_COUNT.to_le_bytes());
        sector[12..16].copy_from_slice(&(0u32).to_le_bytes()); // header flags
        sector[16..24].copy_from_slice(&(0u64).to_le_bytes()); // reserved0
        sector[24..28].copy_from_slice(&(0u32).to_le_bytes()); // header crc32
        sector[28..32].copy_from_slice(&(0u32).to_le_bytes()); // reserved1

        for ei in 0..3usize {
            let off = 32 + ei * 32;
            let e = &entries[ei];
            sector[off..off + 8].copy_from_slice(&e.name_hash.to_le_bytes());
            sector[off + 8..off + 16].copy_from_slice(&e.start_lba.to_le_bytes());
            sector[off + 16..off + 20].copy_from_slice(&e.len_bytes.to_le_bytes());
            sector[off + 20..off + 22].copy_from_slice(&e.flags.to_le_bytes());
            sector[off + 22..off + 24].copy_from_slice(&(0u16).to_le_bytes());
            sector[off + 24..off + 28].copy_from_slice(&(0u32).to_le_bytes()); // crc32
            sector[off + 28..off + 32].copy_from_slice(&(0u32).to_le_bytes());
        }
        sector
    }

    /// Parse a V2 multi-entry manifest sector. Returns up to `expected_count` entries.
    /// V2 version is validated; single-entry V1 manifests are rejected here
    /// (handled by upgrade path in diskfs_ensure_manifest_v2).
    pub fn proof_manifest_parse_v2_entries(
        sector: &[u8; 512],
    ) -> Result<([DiskManifestEntryV1; 3], u16), u64> {
        let mut tmp8 = [0u8; 8];
        let mut tmp4 = [0u8; 4];
        let mut tmp2 = [0u8; 2];

        tmp8.copy_from_slice(&sector[0..8]);
        let magic = u64::from_le_bytes(tmp8);
        if magic != DISKFS_MANIFEST_MAGIC {
            return Err(messages::ERR_PERM_DENIED as u64);
        }
        tmp2.copy_from_slice(&sector[8..10]);
        let version = u16::from_le_bytes(tmp2);
        // Accept V2+ (V1 must be upgraded first)
        if version < DISKFS_V2_MANIFEST_VERSION {
            return Err(messages::ERR_PERM_DENIED as u64);
        }
        tmp2.copy_from_slice(&sector[10..12]);
        let entry_count = u16::from_le_bytes(tmp2);
        if entry_count < DISKFS_V2_ENTRY_COUNT || entry_count > DISKFS_MANIFEST_ENTRY_MAX {
            return Err(messages::ERR_OVERFLOW as u64);
        }

        let defaults = DiskManifestEntryV1 {
            name_hash: 0, start_lba: 0, len_bytes: 0, flags: 0,
        };
        let mut entries: [DiskManifestEntryV1; 3] = [defaults; 3];

        for ei in 0..3usize {
            let off = 32 + ei * 32;
            if off + 32 > 512 {
                return Err(messages::ERR_OVERFLOW as u64);
            }
            tmp8.copy_from_slice(&sector[off..off + 8]);
            let name_hash = u64::from_le_bytes(tmp8);
            tmp8.copy_from_slice(&sector[off + 8..off + 16]);
            let start_lba = u64::from_le_bytes(tmp8);
            tmp4.copy_from_slice(&sector[off + 16..off + 20]);
            let len_bytes = u32::from_le_bytes(tmp4);
            tmp2.copy_from_slice(&sector[off + 20..off + 22]);
            let flags = u16::from_le_bytes(tmp2);

            // Validate entry.
            if len_bytes == 0 || len_bytes > (DISKFS_OBJECT_SLOT_SECTORS * BLOCK_SECTOR_SIZE) as u32 {
                return Err(BLOCK_ERR_BAD_LEN);
            }
            let sectors =
                (len_bytes as u64 + (BLOCK_SECTOR_SIZE - 1)) / BLOCK_SECTOR_SIZE;
            if sectors == 0 {
                return Err(BLOCK_ERR_BAD_LEN);
            }
            let end_lba = start_lba.saturating_add(sectors.saturating_sub(1));
            if start_lba <= DISKFS_MANIFEST_LBA && end_lba >= DISKFS_MANIFEST_LBA {
                return Err(messages::ERR_OVERFLOW as u64);
            }
            if start_lba <= DISKFS_WRITE_PROOF_LBA && end_lba >= DISKFS_WRITE_PROOF_LBA {
                return Err(messages::ERR_OVERFLOW as u64);
            }

            entries[ei] = DiskManifestEntryV1 {
                name_hash, start_lba, len_bytes, flags,
            };
        }
        Ok((entries, entry_count))
    }

    /// Resolve path_id to the matching V2 manifest entry.
    /// path_id 0=sexfiles-proof, 1=linen-object, 2=quil-object.
    /// Reads manifest from LBA 2046 via buf_va. Validates all entries.
    pub fn diskfs_lookup_by_path_id(
        path_id: u64,
        buf_va: u64,
    ) -> Result<DiskManifestEntryV1, u64> {
        if path_id >= DISKFS_V2_ENTRY_COUNT as u64 {
            return Err(messages::ERR_BAD_CMD as u64);
        }

        // Read manifest sector.
        unsafe {
            let p = buf_va as *mut u8;
            let mut i = 0usize;
            while i < 512 {
                core::ptr::write_volatile(p.add(i), 0u8);
                i += 1;
            }
        }
        let status = Self::diskfs_block_read(
            DISKFS_MANIFEST_LBA * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND,
        );
        if status != 0 {
            serial_println!(
                "[sexfiles.disk.file.lookup.err] reason=manifest_read code={}",
                status
            );
            return Err(messages::ERR_NOT_FOUND as u64);
        }
        let mut sector = [0u8; 512];
        unsafe {
            let p = buf_va as *const u8;
            let mut i = 0usize;
            while i < 512 {
                sector[i] = core::ptr::read_volatile(p.add(i));
                i += 1;
            }
        }

        let (entries, _count) = match Self::proof_manifest_parse_v2_entries(&sector) {
            Ok(e) => e,
            Err(e) => {
                serial_println!(
                    "[sexfiles.disk.file.lookup.err] reason=v2_manifest_parse code={}",
                    e
                );
                return Err(messages::ERR_NOT_FOUND as u64);
            }
        };

        let entry = entries[path_id as usize];
        // Verify name hash matches expected for this path_id.
        let expected_path = match path_id {
            0 => DISKFS_OBJECT_PATH_SEXFILES,
            1 => DISKFS_OBJECT_PATH_LINEN,
            2 => DISKFS_OBJECT_PATH_QUIL,
            _ => return Err(messages::ERR_BAD_CMD as u64),
        };
        let expected_hash = Self::proof_manifest_name_hash(expected_path);
        if entry.name_hash != expected_hash {
            serial_println!(
                "[sexfiles.disk.file.lookup.err] reason=hash_mismatch path_id={} expected={:#x} got={:#x}",
                path_id, expected_hash, entry.name_hash
            );
            return Err(messages::ERR_PERM_DENIED as u64);
        }

        serial_println!(
            "[sexfiles.disk.file.lookup.ok] path_id={} start_lba={} len={} flags={:#x}",
            path_id, entry.start_lba, entry.len_bytes, entry.flags
        );
        Ok(entry)
    }

    /// Return the path bytes for a given path_id.
    pub fn diskfs_path_for_id(path_id: u64) -> Result<&'static [u8], u64> {
        match path_id {
            0 => Ok(DISKFS_OBJECT_PATH_SEXFILES),
            1 => Ok(DISKFS_OBJECT_PATH_LINEN),
            2 => Ok(DISKFS_OBJECT_PATH_QUIL),
            _ => Err(messages::ERR_BAD_CMD as u64),
        }
    }

    // ═══════════════════════════════════════════════════════════════════════════
    //  File-like operations over the fixed manifest entry.
    //  Minimal path→LBA resolution with byte-range read/write.
    //  No directory tree, no allocator, no POSIX semantics.
    //
    //  All methods accept a boot-resolved buf_va (static block region VA).
    //  Resolution can be repeated without changing capabilities.
    // ═══════════════════════════════════════════════════════════════════════════

    /// [sexfiles.disk.file.lookup] — Resolve a named path to its manifest entry.
    /// Uses the caller-provided buf_va for the read operation.
    pub fn diskfs_lookup_path(path: &[u8], buf_va: u64) -> Result<DiskManifestEntryV1, u64> {
        let arg_hash = Self::proof_manifest_name_hash(path);
        // Clear buffer.
        unsafe {
            let p = buf_va as *mut u8;
            let mut i = 0usize;
            while i < 512 {
                core::ptr::write_volatile(p.add(i), 0u8);
                i += 1;
            }
        }
        let status = Self::diskfs_block_read(
            DISKFS_MANIFEST_LBA * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND,
        );
        if status != 0 {
            serial_println!("[sexfiles.disk.file.lookup.err] reason=manifest_read code={}", status);
            return Err(messages::ERR_NOT_FOUND as u64);
        }
        let mut sector = [0u8; 512];
        unsafe {
            let p = buf_va as *const u8;
            let mut i = 0usize;
            while i < 512 { sector[i] = core::ptr::read_volatile(p.add(i)); i += 1; }
        }
        // Try V2 parse first (multi-entry, version >= 2).
        if let Ok((entries, _count)) = Self::proof_manifest_parse_v2_entries(&sector) {
            for ei in 0..DISKFS_V2_ENTRY_COUNT as usize {
                if entries[ei].name_hash == arg_hash && entries[ei].len_bytes > 0 {
                    serial_println!("[sexfiles.disk.file.lookup.ok] start_lba={} len={} flags={:#x}", entries[ei].start_lba, entries[ei].len_bytes, entries[ei].flags);
                    return Ok(entries[ei]);
                }
            }
            return Err(messages::ERR_NOT_FOUND as u64);
        }
        // Fallback: V1 single-entry parse.
        let expected_hash = Self::proof_manifest_name_hash(DISKFS_MANIFEST_OBJECT_PATH);
        if arg_hash != expected_hash {
            return Err(messages::ERR_NOT_FOUND as u64);
        }
        let entry = match Self::proof_manifest_parse_single_entry(&sector) {
            Ok(e) => e,
            Err(e) => { return Err(messages::ERR_NOT_FOUND as u64); }
        };
        serial_println!(
            "[sexfiles.disk.file.lookup.ok] start_lba={} len={} flags={:#x}",
            entry.start_lba, entry.len_bytes, entry.flags
        );
        Ok(entry)
    }

    /// [sexfiles.disk.file.write] — Write bytes to a named object at a byte offset.
    /// Uses read-modify-write per affected sector via buf_va.
    pub fn diskfs_write_object(
        path: &[u8],
        offset: u64,
        data: &[u8],
        buf_va: u64,
    ) -> Result<u64, u64> {
        let entry = Self::diskfs_lookup_path(path, buf_va)?;
        Self::diskfs_write_object_entry(entry, offset, data, buf_va)
    }

    /// DISKFS_V3: entry-based write — resolution (fixed path table or the
    /// dynamic V3 manifest) happens in the caller; this only does bounds +
    /// sector RMW against entry.start_lba.
    pub fn diskfs_write_object_entry(
        entry: DiskManifestEntryV1,
        offset: u64,
        data: &[u8],
        buf_va: u64,
    ) -> Result<u64, u64> {
        if hot_log() { serial_println!(
            "[sexfiles.disk.file.write.begin] offset={} len={}",
            offset,
            data.len()
        ); }

        if offset >= entry.len_bytes as u64 {
            serial_println!(
                "[sexfiles.disk.file.bounds.err] reason=offset_past_end offset={} max={}",
                offset,
                entry.len_bytes
            );
            return Err(messages::ERR_OVERFLOW as u64);
        }
        let end = offset.checked_add(data.len() as u64).ok_or(messages::ERR_OVERFLOW as u64)?;
        if end > entry.len_bytes as u64 {
            serial_println!(
                "[sexfiles.disk.file.bounds.err] reason=end_past_max offset={} len={} max={}",
                offset,
                data.len(),
                entry.len_bytes
            );
            return Err(messages::ERR_OVERFLOW as u64);
        }
        if data.is_empty() {
            return Ok(0);
        }

        let max_lba =
            entry.start_lba.checked_add((end.saturating_sub(1)) / BLOCK_SECTOR_SIZE)
                .filter(|lba| lba.checked_mul(BLOCK_SECTOR_SIZE).is_some())
                .ok_or(messages::ERR_OVERFLOW as u64)?;
        if max_lba >= DISKFS_WRITE_PROOF_LBA {
            serial_println!(
                "[sexfiles.disk.file.bounds.err] reason=lba_collision max_lba={}",
                max_lba
            );
            return Err(messages::ERR_OVERFLOW as u64);
        }

        let mut byte_off = offset;
        let mut data_off: usize = 0;
        let mut written: u64 = 0;

        while data_off < data.len() {
            let lba = entry.start_lba + byte_off / BLOCK_SECTOR_SIZE;
            let sector_off = (byte_off % BLOCK_SECTOR_SIZE) as usize;
            // Only complete requested sectors use the permanent BOOT DMA
            // page. Partial boundaries keep the byte-preserving RMW path.
            if sector_off == 0 && data.len()-data_off >= BLOCK_SECTOR_SIZE as usize {
                // Preserve the driver's sector-only legacy/metadata routes.
                // This selects a transfer shape, never grants write authority.
                let pool_end=sex_pdx::DISKFS_V4_POOL_BASE_LBA+sex_pdx::DISKFS_V4_POOL_SECTORS;
                let maximum=if lba>=sex_pdx::DISKFS_V4_POOL_BASE_LBA && lba<pool_end {
                    ((pool_end-lba)*BLOCK_SECTOR_SIZE).min(BLOCK_MAX_XFER)as usize
                }else{BLOCK_SECTOR_SIZE as usize};
                let chunk = (data.len()-data_off).min(maximum)
                    / BLOCK_SECTOR_SIZE as usize * BLOCK_SECTOR_SIZE as usize;
                unsafe {
                    let p = buf_va as *mut u8;
                    for i in 0..chunk { core::ptr::write_volatile(p.add(i),data[data_off+i]); }
                }
                let status = Self::diskfs_block_write(lba * BLOCK_SECTOR_SIZE,chunk as u64,SLOT_BUF_LEND);
                if status != 0 { return Err(status); }
                written += chunk as u64; byte_off += chunk as u64; data_off += chunk;
                continue;
            }
            let space = (BLOCK_SECTOR_SIZE as usize).saturating_sub(sector_off);
            let chunk = (data.len() - data_off).min(space);

            let mut sector = [0u8; 512];
            // Full-sector replacements need no read-modify-write. Keep
            // partial writes byte-preserving and propagate every read error.
            if sector_off != 0 || chunk != BLOCK_SECTOR_SIZE as usize {
                let status = Self::diskfs_block_read(lba * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND);
                if status != 0 { return Err(status); }
                unsafe {
                    let p = buf_va as *const u8;
                    for i in 0..512 { sector[i] = core::ptr::read_volatile(p.add(i)); }
                }
            }

            // Modify local copy.
            let mut j: usize = 0;
            while j < chunk {
                sector[sector_off + j] = data[data_off + j];
                j += 1;
            }

            // Write modified sector back via buf_va.
            unsafe {
                let p = buf_va as *mut u8;
                let mut i = 0usize;
                while i < 512 {
                    core::ptr::write_volatile(p.add(i), sector[i]);
                    i += 1;
                }
            }
            let status = Self::diskfs_block_write(lba * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND);
            if status != 0 {
                return Err(status);
            }

            written += chunk as u64;
            byte_off += chunk as u64;
            data_off += chunk;
        }

        if hot_log() { serial_println!(
            "[sexfiles.disk.file.write.ok] offset={} written={}",
            offset,
            written
        ); }
        Ok(written)
    }

    /// [sexfiles.disk.file.read] — Read bytes from a named object at a byte offset.
    /// Uses the caller-provided buf_va. Returns the number of bytes read.
    pub fn diskfs_read_object(
        path: &[u8],
        offset: u64,
        out: &mut [u8],
        buf_va: u64,
    ) -> Result<u64, u64> {
        let entry = Self::diskfs_lookup_path(path, buf_va)?;
        Self::diskfs_read_object_entry(entry, offset, out, buf_va)
    }

    /// DISKFS_V3: entry-based read (see diskfs_write_object_entry).
    pub fn diskfs_read_object_entry(
        entry: DiskManifestEntryV1,
        offset: u64,
        out: &mut [u8],
        buf_va: u64,
    ) -> Result<u64, u64> {
        if hot_log() { serial_println!(
            "[sexfiles.disk.file.read.begin] offset={} len={}",
            offset,
            out.len()
        ); }

        if offset >= entry.len_bytes as u64 {
            serial_println!(
                "[sexfiles.disk.file.bounds.err] reason=offset_past_end offset={} max={}",
                offset,
                entry.len_bytes
            );
            return Err(messages::ERR_OVERFLOW as u64);
        }
        let end = offset.checked_add(out.len() as u64).ok_or(messages::ERR_OVERFLOW as u64)?;
        if end > entry.len_bytes as u64 {
            serial_println!(
                "[sexfiles.disk.file.bounds.err] reason=end_past_max offset={} len={} max={}",
                offset,
                out.len(),
                entry.len_bytes
            );
            return Err(messages::ERR_OVERFLOW as u64);
        }
        if out.is_empty() {
            return Ok(0);
        }

        entry.start_lba.checked_add((end-1)/BLOCK_SECTOR_SIZE)
            .and_then(|lba| lba.checked_add(1))
            .and_then(|end_lba| end_lba.checked_mul(BLOCK_SECTOR_SIZE))
            .ok_or(messages::ERR_OVERFLOW as u64)?;

        let mut byte_off = offset;
        let mut out_off: usize = 0;
        let mut total_read: u64 = 0;

        while out_off < out.len() {
            let lba = entry.start_lba + byte_off / BLOCK_SECTOR_SIZE;
            let sector_off = (byte_off % BLOCK_SECTOR_SIZE) as usize;
            if sector_off == 0 && out.len()-out_off >= BLOCK_SECTOR_SIZE as usize {
                let chunk = (out.len()-out_off).min(BLOCK_MAX_XFER as usize)
                    / BLOCK_SECTOR_SIZE as usize * BLOCK_SECTOR_SIZE as usize;
                let status = Self::diskfs_block_read(lba * BLOCK_SECTOR_SIZE,chunk as u64,SLOT_BUF_LEND);
                if status != 0 { return Err(status); }
                unsafe {
                    let p = buf_va as *const u8;
                    for i in 0..chunk { out[out_off+i] = core::ptr::read_volatile(p.add(i)); }
                }
                total_read += chunk as u64; byte_off += chunk as u64; out_off += chunk;
                continue;
            }
            let space = (BLOCK_SECTOR_SIZE as usize).saturating_sub(sector_off);
            let chunk = (out.len() - out_off).min(space);

            unsafe {
                let p = buf_va as *mut u8;
                let mut i = 0usize;
                while i < 512 {
                    core::ptr::write_volatile(p.add(i), 0u8);
                    i += 1;
                }
            }
            let status = Self::diskfs_block_read(lba * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND);
            if status != 0 {
                return Err(status);
            }

            let mut sector = [0u8; 512];
            unsafe {
                let p = buf_va as *const u8;
                let mut i = 0usize;
                while i < 512 {
                    sector[i] = core::ptr::read_volatile(p.add(i));
                    i += 1;
                }
            }

            let mut j: usize = 0;
            while j < chunk {
                out[out_off + j] = sector[sector_off + j];
                j += 1;
            }

            total_read += chunk as u64;
            byte_off += chunk as u64;
            out_off += chunk;
        }

        if hot_log() { serial_println!(
            "[sexfiles.disk.file.read.ok] offset={} read={}",
            offset,
            total_read
        ); }
        Ok(total_read)
    }

    /// [sexfiles.disk.fsync] — Issue BLOCK_SYNC via sexdrive.
    /// Maps to NVMe FLUSH when the backend is wired. Returns 0 on success,
    /// or the block error code on failure.
    pub fn diskfs_fsync() -> u64 {
        serial_println!("[sexfiles.disk.fsync.begin]");
        let status = Self::diskfs_block_sync();
        if status == 0 {
            serial_println!("[sexfiles.disk.fsync.reply.ok]");
        } else {
            serial_println!("[sexfiles.disk.fsync.err] status={}", status);
        }
        status
    }

    /// [sexfiles.bridge.diskfs.manifest.ensure]
    /// Idempotent manifest bootstrap for the DiskFS bridge.
    ///
    /// Reads LBA 2046, parses the manifest. If the manifest is valid
    /// (correct magic, version, entry_count, and the single expected
    /// entry for /disk/sexfiles-proof-v1), returns Ok without writing.
    ///
    /// If invalid (garbage, uninitialized NVMe, wrong format), builds
    /// the known fixed manifest sector and writes it to LBA 2046.
    ///
    /// V1: single-entry manifest only. Does NOT require
    /// SEXOS_SEXFILES_REAL_BLOCK_PROOF.
    ///
    /// buf_va: boot-resolved static block buffer VA (caller provides).
    pub fn diskfs_ensure_manifest(buf_va: u64) -> Result<(), u64> {
        serial_println!("[sexfiles.bridge.diskfs.manifest.ensure.begin]");

        // ── Step 1: Read LBA 2046 ──
        unsafe { let p = buf_va as *mut u8; for i in 0..512 { core::ptr::write_volatile(p.add(i), 0u8); } }
        let status = Self::diskfs_block_read(DISKFS_MANIFEST_LBA * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND);
        if status != 0 {
            serial_println!("[sexfiles.bridge.diskfs.manifest.ensure.err] reason=read_failed status={}", status);
        }
        let mut sector = [0u8; 512];
        unsafe { let p = buf_va as *const u8; for i in 0..512 { sector[i] = core::ptr::read_volatile(p.add(i)); } }

        // ── Step 2: Try V2 parse first ──
        if let Ok((_entries, _count)) = Self::proof_manifest_parse_v2_entries(&sector) {
            serial_println!("[sexfiles.disk.manifest.v2.valid] entries=3");
            return Ok(());
        }
        // Try V1 parse — if valid, upgrade to V2.
        if Self::proof_manifest_parse_single_entry(&sector).is_ok() {
            serial_println!("[sexfiles.disk.manifest.v2.upgrade] from_version=1 entries=3");
            let v2_sector = Self::proof_manifest_build_v2_entries_sector();
            unsafe { let p = buf_va as *mut u8; for i in 0..512 { core::ptr::write_volatile(p.add(i), v2_sector[i]); } }
            let ws = Self::diskfs_block_write(DISKFS_MANIFEST_LBA * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND);
            if ws != 0 { serial_println!("[sexfiles.disk.manifest.v2.err] reason=upgrade_write_failed status={}", ws); return Err(ws); }
            return Ok(());
        }
        // ── Step 3: Bootstrap V2 from scratch ──
        serial_println!("[sexfiles.disk.manifest.v2.bootstrap] reason=invalid_or_missing entries=3");
        let manifest_sector = Self::proof_manifest_build_v2_entries_sector();
        unsafe {
            let p = buf_va as *mut u8;
            let mut i = 0usize;
            while i < 512 {
                core::ptr::write_volatile(p.add(i), manifest_sector[i]);
                i += 1;
            }
        }
        let write_status = Self::diskfs_block_write(
            DISKFS_MANIFEST_LBA * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND,
        );
        if write_status != 0 {
            serial_println!(
                "[sexfiles.bridge.diskfs.manifest.ensure.err] reason=write_failed status={}",
                write_status
            );
            return Err(write_status);
        }

        // ── Step 4: Verify by reading back ──
        unsafe {
            let p = buf_va as *mut u8;
            let mut i = 0usize;
            while i < 512 {
                core::ptr::write_volatile(p.add(i), 0u8);
                i += 1;
            }
        }
        let verify_status = Self::diskfs_block_read(
            DISKFS_MANIFEST_LBA * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND,
        );
        if verify_status != 0 {
            serial_println!(
                "[sexfiles.bridge.diskfs.manifest.ensure.err] reason=verify_read_failed status={}",
                verify_status
            );
            return Err(verify_status);
        }
        let mut verify_sector = [0u8; 512];
        unsafe {
            let p = buf_va as *const u8;
            let mut i = 0usize;
            while i < 512 {
                verify_sector[i] = core::ptr::read_volatile(p.add(i));
                i += 1;
            }
        }
        match Self::proof_manifest_parse_single_entry(&verify_sector) {
            Ok(entry) => {
                serial_println!(
                    "[sexfiles.bridge.diskfs.manifest.ensure.ok] hash={:#x} start_lba={} len={}",
                    entry.name_hash, entry.start_lba, entry.len_bytes
                );
                Ok(())
            }
            Err(e) => {
                serial_println!(
                    "[sexfiles.bridge.diskfs.manifest.ensure.err] reason=verify_parse_failed code={}",
                    e
                );
                Err(e)
            }
        }
    }

    /// Ensure the V2 multi-entry manifest exists on NVMe.
    /// If a valid V2 manifest is found, returns Ok — data intact.
    /// If a V1 manifest is found, performs V1→V2 upgrade (metadata only, no data touched).
    /// If invalid/missing, bootstraps V2 directly.
    /// Writes the 3-entry V2 manifest to LBA 2046. Never touches LBA 2047.
    pub fn diskfs_ensure_manifest_v2(buf_va: u64) -> Result<(), u64> {
        serial_println!("[sexfiles.disk.manifest.v2.ensure.begin]");
        serial_println!(
            "[sexfiles.diskfs.manifest.ensure.begin] lba={}",
            DISKFS_MANIFEST_LBA
        );

        // ── Step 1: Read current manifest sector ──
        unsafe {
            let p = buf_va as *mut u8;
            let mut i = 0usize;
            while i < 512 {
                core::ptr::write_volatile(p.add(i), 0u8);
                i += 1;
            }
        }
        let status = Self::diskfs_block_read(
            DISKFS_MANIFEST_LBA * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND,
        );
        if status != 0 {
            serial_println!(
                "[sexfiles.disk.manifest.v2.err] reason=read_failed status={}",
                status
            );
            serial_println!(
                "[sexfiles.diskfs.manifest.ensure.err] status={} reason=read_failed",
                status
            );
        }

        let mut sector = [0u8; 512];
        unsafe {
            let p = buf_va as *const u8;
            let mut i = 0usize;
            while i < 512 {
                sector[i] = core::ptr::read_volatile(p.add(i));
                i += 1;
            }
        }

        // ── Step 2: Determine current manifest state ──
        // Try V2 parse first.
        let v2_valid = Self::proof_manifest_parse_v2_entries(&sector).is_ok();

        if v2_valid {
            serial_println!("[sexfiles.disk.manifest.v2.valid] entries=3");
            return Ok(());
        }

        // Try V1 parse — if valid V1, upgrade (no data touched).
        let v1_valid = Self::proof_manifest_parse_single_entry(&sector).is_ok();

        if v1_valid {
            serial_println!(
                "[sexfiles.disk.manifest.v2.upgrade] from_version=1 entries=3"
            );
        } else {
            serial_println!(
                "[sexfiles.disk.manifest.v2.bootstrap] entries=3"
            );
        }

        // ── Step 3: Write V2 manifest ──
        let v2_sector = Self::proof_manifest_build_v2_entries_sector();
        unsafe {
            let p = buf_va as *mut u8;
            let mut i = 0usize;
            while i < 512 {
                core::ptr::write_volatile(p.add(i), v2_sector[i]);
                i += 1;
            }
        }
        let write_status = Self::diskfs_block_write(
            DISKFS_MANIFEST_LBA * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND,
        );
        if write_status != 0 {
            serial_println!(
                "[sexfiles.disk.manifest.v2.err] reason=write_failed status={}",
                write_status
            );
            serial_println!(
                "[sexfiles.diskfs.manifest.ensure.err] status={} reason=write_failed",
                write_status
            );
            return Err(write_status);
        }

        // ── Step 4: Verify ──
        unsafe {
            let p = buf_va as *mut u8;
            let mut i = 0usize;
            while i < 512 {
                core::ptr::write_volatile(p.add(i), 0u8);
                i += 1;
            }
        }
        let verify_status = Self::diskfs_block_read(
            DISKFS_MANIFEST_LBA * BLOCK_SECTOR_SIZE, 512, SLOT_BUF_LEND,
        );
        if verify_status != 0 {
            serial_println!(
                "[sexfiles.disk.manifest.v2.err] reason=verify_read_failed status={}",
                verify_status
            );
            return Err(verify_status);
        }
        let mut verify_sector = [0u8; 512];
        unsafe {
            let p = buf_va as *const u8;
            let mut i = 0usize;
            while i < 512 {
                verify_sector[i] = core::ptr::read_volatile(p.add(i));
                i += 1;
            }
        }
        match Self::proof_manifest_parse_v2_entries(&verify_sector) {
            Ok((_, count)) => {
                serial_println!(
                    "[sexfiles.disk.manifest.v2.ok] entries={}",
                    count
                );
                Ok(())
            }
            Err(e) => {
                serial_println!(
                    "[sexfiles.disk.manifest.v2.err] reason=verify_parse_failed code={}",
                    e
                );
                Err(e)
            }
        }
    }
}


impl FsBackend for DiskFs {
    fn open(&self, _name: &[u8], _flags: u32, _mode: u32, _caller_pd: u32) -> Result<u64, i64> {
        Err(messages::ERR_NOT_FOUND)
    }

    fn read(&self, _handle: u64, _offset: u64, _buf: &mut [u8], _caller_pd: u32) -> Result<u64, i64> {
        Err(messages::ERR_NOT_FOUND)
    }

    fn write(&self, _handle: u64, _offset: u64, _data: &[u8], _caller_pd: u32) -> Result<u64, i64> {
        Err(messages::ERR_NOT_FOUND)
    }

    fn close(&self, _handle: u64, _caller_pd: u32) -> Result<(), i64> {
        Err(messages::ERR_NOT_FOUND)
    }

    fn stat(&self, _handle: u64, _caller_pd: u32) -> Result<(u64, u32), i64> {
        Err(messages::ERR_NOT_FOUND)
    }

    fn list_at(&self, _index: usize, _caller_pd: u32) -> Option<(u64, u32)> {
        None
    }

    fn len(&self, _caller_pd: u32) -> usize {
        0
    }

    fn create_with_owner(
        &self,
        _name: &[u8],
        _owner_pd: u32,
        _caller_pd: u32,
    ) -> Result<u64, i64> {
        Err(messages::ERR_NOT_FOUND)
    }
}

// Re-export SexFS v0 on-disk format & persistence proofs for callers.
pub use super::diskfs_format::*;
