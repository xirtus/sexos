// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The file protocol. Paths and data travel through a BOOT region a client shares with
//! Files alone; holding that region and a route to Files is the whole right to use it.

pub const OP: u64 = 0x54;
pub const CLIENT_SLOT: u64 = 258;
pub const PROVIDER_SLOT_BASE: u64 = 300;
pub const REGION_ID_BASE: u32 = 0x5000;
pub const REGION_BYTES: usize = 256 * 1024;
pub const PATH_BYTES: usize = 1024;
/// The region's last 4 KiB hold Files' answers to earlier STATs (`stat_cache`).
pub const CACHE_BYTES: usize = 4096;
pub const CACHE_AT: usize = REGION_BYTES - CACHE_BYTES;
pub const DATA_MAX: usize = CACHE_AT - PATH_BYTES;
/// The most a READ or WRITE should carry: whole 4 KiB blocks, so a long transfer never
/// ends a request in the middle of a block (which would cost Files a read-modify-write).
pub const IO_MAX: usize = DATA_MAX & !4095;
/// Program rows follow the Spindles in the provider slots and regions.
pub const PROGRAM_INDEX_BASE: usize = crate::app_catalog::SPINDLE_TARGETS.len();
/// First filesystem sector: past the fixed DiskFS area and the program store.
pub const BASE_LBA: u64 = 131072;
/// A disk smaller than this has no filesystem.
pub const MIN_SECTORS: u64 = BASE_LBA + 262144;

/// The tether's host (the developer's computer), one line `host[:port]\n`: written by
/// Spindle when its tether is configured, readable by every program as `@/system/tether.host`
/// (Files grants that one path, read only, to all), so a program can reach a service on the
/// computer the person tethers to without asking for the address again.
pub const TETHER_HOST: &[u8] = b"/system/tether.host";
/// How a program spells [`TETHER_HOST`] (a path outside its own folder).
pub const TETHER_HOST_SPELLED: &[u8] = b"@/system/tether.host";
pub const STAT: u8 = 1;
pub const LIST: u8 = 2;
pub const MKDIR: u8 = 3;
pub const CREATE: u8 = 4;
pub const REMOVE: u8 = 5;
pub const RENAME: u8 = 6;
pub const READ: u8 = 7;
/// A READ whose bytes the drive writes straight into the caller's own memory: the data
/// area starts with the 4 KiB-aligned address of the caller's buffer (its heap), and
/// offset is a whole block. When Files did so, the data area starts with DIRECT_DONE,
/// then the bytes read (u64, whole blocks), then each block's `block_sum` to check, and
/// the reply value is the block count. Otherwise the answer is an ordinary READ's.
pub const READ_DIRECT: u8 = 52;
pub const DIRECT_DONE: u64 = 0x5345_5844_4952_4543;
/// Most bytes one direct read moves.
pub const DIRECT_MAX: u64 = 32 << 20;
/// Largest single direct read Files sends SexDrive (`BLOCK_READ_DEVICE`): a whole
/// DIRECT_MAX request of side-by-side blocks goes as one batch, so the drive's queue
/// stays full from the first command to the last instead of draining every
/// `BLOCK_MAX_RUN`. The data goes to lent program memory, not the block buffer.
pub const DEVICE_RUN: u64 = DIRECT_MAX;
#[inline]
fn sum_word(hash: u64, word: &[u8]) -> u64 {
    (hash ^ u64::from_le_bytes(word.try_into().unwrap())).wrapping_mul(0x0000_0100_0000_01B3).rotate_left(29)
}

/// sexfs's block checksum (`sexfs::checksum`); the two must stay the same.
pub fn block_sum(data: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ data.len() as u64;
    let mut chunks = data.chunks_exact(8);
    for c in &mut chunks {
        h = sum_word(h, c);
    }
    for b in chunks.remainder() { h = (h ^ *b as u64).wrapping_mul(0x0000_0100_0000_01B3); }
    h ^ (h >> 31)
}
/// Verify the little-endian checksum table returned by READ_DIRECT. Interleave
/// four independent blocks so word multiplications can execute concurrently.
pub fn verify_direct_blocks(data: &[u8], expected: &[u8]) -> bool {
    const BLOCK: usize = 4096;
    if data.len() % BLOCK != 0 || expected.len() != data.len() / BLOCK * 8 {
        return false;
    }
    let mut groups = data.chunks_exact(4 * BLOCK);
    let mut sums = expected.chunks_exact(8);
    for group in &mut groups {
        let mut hash = [0xcbf2_9ce4_8422_2325u64 ^ BLOCK as u64; 4];
        for offset in (0..BLOCK).step_by(8) {
            for (lane, h) in hash.iter_mut().enumerate() {
                let at = lane * BLOCK + offset;
                *h = sum_word(*h, &group[at..at + 8]);
            }
        }
        for (h, sum) in hash.into_iter().zip(&mut sums) {
            if (h ^ (h >> 31)).to_le_bytes() != sum { return false; }
        }
    }
    groups.remainder().chunks_exact(BLOCK).zip(sums)
        .all(|(block, sum)| block_sum(block).to_le_bytes() == sum)
}
pub const WRITE: u8 = 8;
pub const TRUNCATE: u8 = 9;
pub const SYNC: u8 = 10;
pub const STATFS: u8 = 11;
/// Checks a file can be a program and holds its path for one load. The reply's value is
/// the ticket Shell passes back to Files.
pub const PREPARE: u8 = 12;
/// A program's own arguments, as typed after its name. Programs only.
pub const ARGS: u8 = 13;
pub const ARGS_MAX: usize = 256;
/// Installs SexOS beside whatever the disk holds (GPT, shared EFI System partition,
/// slots A and B and a store in free space), or safely replaces a single GPT partition.
/// The path names a boot image file, or is empty for the running system's.
/// - Default (`flags` = 0 or `INSTALL_GO`): `offset` is store size in MiB (0 = all free space).
/// - `INSTALL_LIST`: lists GPT partitions read-only (human table, or machine format with `INSTALL_LIST_RAW`).
/// - `INSTALL_REPLACE`: `offset` is 1-based GPT partition number (`1..=1024`); without `INSTALL_GO`, plans only.
/// Either way the reply's value is the length of a report, lines of text in the data area.
/// Spindle and Tatami Settings only: it changes how the machine starts.
pub const INSTALL: u8 = 14;
pub const INSTALL_GO: u64 = 1;
pub const INSTALL_LIST: u64 = 1 << 1;
pub const INSTALL_REPLACE: u64 = 1 << 2;
pub const INSTALL_LIST_RAW: u64 = 1 << 3;
/// No-clobber move of a file, only if its current object ID equals `offset`.
/// The path region contains `source\0destination`, like RENAME. The caller's
/// existing file scope is applied to both paths independently.
/// (43 onward: 30..=34 are `disks`, 40..=42 package, console relay and jobs.)
pub const MOVE_IF_ID: u8 = 43;
/// Spindle-only organizer controls. STATE returns, in the data area: enabled byte,
/// committed filesystem generation (u64), last event sequence (u64), pins (u16) and
/// rules (u16). SET uses offset 0/1; turning it on also organizes what is already there.
pub const ORGANIZE_STATE: u8 = 44;
pub const ORGANIZE_SET: u8 = 45;
/// Same checked move as MOVE_IF_ID, with a durable undo record in one commit. The
/// source must be in an organized folder (`sex_organize::ingress`) and the destination
/// folder one `sex_organize::destination_allowed` accepts; the name stays the same.
pub const ORGANIZE_MOVE: u8 = 46;
/// Undoes the last placement and pins the restored file. Data: `from\0to` of the undone move.
pub const ORGANIZE_UNDO: u8 = 47;
/// Organizes the organized folders now (`offset` 1: only report). Data: one line per
/// file, `moved FROM -> TO`, `would move FROM -> TO` or `stays FROM: why`.
pub const ORGANIZE_SCAN: u8 = 48;
/// Pins (`offset` 1) or unpins (0) the file at the path. Pinned files are never moved.
pub const ORGANIZE_PIN: u8 = 49;
/// The person's rules. Path empty: data gets the rules, one `PATTERN DEST` per line.
/// Path `PATTERN\0DEST` adds or replaces that pattern's rule; `PATTERN` alone removes it.
pub const ORGANIZE_RULE: u8 = 50;
/// The post-commit event log: files that arrived in organized folders since sequence
/// `offset`, and what was decided. Data: one line per event, `SEQ new|moved-in PATH: decision`.
pub const ORGANIZE_LOG: u8 = 51;
/// The boot slot: after the program store, before the filesystem. MBR partition 1, type EFI.
pub const BOOT_LBA: u64 = 65536;
pub const BOOT_SECTORS: u64 = 65536;
/// The boot image the running system came with, read-only in Files: `install` with no
/// file writes this one.
pub const BOOT_IMAGE_SLOT: u64 = 101;
pub const BOOT_IMAGE_REGION_ID: u32 = 0x4100;
pub const BOOT_IMAGE_MODULE: &str = "boot.img";
/// What the boot loader told the kernel about where it started, read-only in Files so
/// updates know which system slot is running. Bytes 0..16: the GPT partition GUID the
/// kernel was loaded from, as stored on disk (all zero when it did not come from a GPT
/// partition, as from a CD or USB stick image). Bytes 16..96: Limine's file record from
/// its media type on, raw, whose layout differs between Limine versions; a partition GUID
/// found in it at any 4-byte offset also names the partition.
pub const BOOT_FACTS_SLOT: u64 = 102;
pub const BOOT_FACTS_REGION_ID: u32 = 0x4101;
/// Verifies a signed update (index and signature files, then the image the index names)
/// and writes it into the system slot that is not running, for one try. The path holds
/// the three file paths separated by NUL bytes. The reply's value is the length of a
/// report in the data area. Spindle only.
pub const UPDATE: u8 = 22;
/// Mounts the volumes a disk image holds (FAT, exFAT, ext4, NTFS) under `/media/NAME`.
/// The data area gets one line per volume: name, format, size. Spindle only.
pub const MOUNT: u8 = 15;
/// Writes out and forgets the volume at `/media/NAME`. Spindle only.
pub const UNMOUNT: u8 = 16;
/// The open/save picker, a portal: a program asks the person for a file instead of
/// being given the whole filesystem. PICK starts the question (data: mode byte, then a
/// suggested name `length` bytes long) and answers with a ticket. PICKED (`offset` the
/// ticket) answers PENDING until the person chose; then the data area holds the granted
/// path, `@/absolute/path`, which the run may use from then on, or DENIED if they
/// cancelled. Programs only.
pub const PICK: u8 = 17;
pub const PICKED: u8 = 18;
/// The questions waiting, for the program showing the picker: one that holds the whole
/// filesystem (`@/`), which the person gave it. Entries from DATA: row, mode, ticket
/// (u32 LE), name length, name, suggestion length, suggestion.
pub const PICKS: u8 = 19;
/// Answers one question: `offset` the row, `length` the ticket, the path `@/...` the
/// person chose (empty to cancel). The chosen path must be one the answering run holds.
pub const ANSWER: u8 = 20;
/// Answers OK at once and does nothing: what one call and its reply cost.
pub const PING: u8 = 21;
/// Drag and drop (`dnd`): a program offers a path it holds (`@/path`, or one in its own
/// folder) for Shell to hand to the window it is dropped on. Answers with a ticket; the
/// data area holds the absolute path (u16 LE length, then the bytes). A newer offer
/// replaces the older one. Programs only.
pub const OFFER: u8 = 29;
/// PREPARE's `offset` for a program starting a program (`launch`): the run passes on only
/// grants it holds. Without it a program's PREPARE is a terminal's (`console_relay`), which
/// needs the terminal grant.
pub const PREPARE_LAUNCH: u64 = 1;
/// PREPARE's `offset` (low byte) for a program starting a run whose standard streams,
/// environment or working folder it hands over (`console_relay::pipe_prepare` adds its
/// slot and stdio word). The same checks as `PREPARE_LAUNCH`; the run is attached to the
/// starter's relay slot.
pub const PREPARE_PIPED: u64 = 2;
/// Completed file-payload device reads charged only to this live client's READ requests.
/// Empty path/offset/length; data is three little-endian u64 values. Metadata
/// reads are excluded; controller/host caches are outside this measurement.
pub const READ_IO_STATS: u8 = 23;
/// Every bound program run as Files sees it, for Mesh: domain, task, file-payload device
/// reads (calls, bytes) and the grants it holds (`@/path` tokens, `+packages`). Empty
/// path/offset/length; data is [`runs`] entries. The grants' paths are given only to
/// Spindle or a run holding the whole filesystem (`@/`); others get each run's count.
pub const RUNS: u8 = 35;
/// Sets the modified time of the file or folder at `path`: `offset` = seconds since the
/// Unix epoch. (What `File::set_modified`, `utimensat` and a build tool's `touch` ask.)
pub const SET_TIME: u8 = 37;
/// An advisory lock on the file at `path`, as `File::lock` and `flock` mean it: it
/// keeps out nobody who does not ask. `offset` = [`LOCK_SHARED`], [`LOCK_EXCLUSIVE`] or
/// [`LOCK_RELEASE`] in the low byte, the holder's own name for its open file above it
/// (`<< 8`; two opens of one file in one program are two holders). Never waits:
/// [`LOCKED`] while another holder is in the way, ask again. Asking again for a lock
/// already held changes its kind when nobody else is in the way. Locks end with the
/// run that holds them.
pub const LOCK: u8 = 38;
pub const LOCK_SHARED: u64 = 1;
pub const LOCK_EXCLUSIVE: u64 = 2;
pub const LOCK_RELEASE: u64 = 3;
/// The status while another holder's lock is in the way ([`LOCK`]). Ask again.
pub const LOCKED: u8 = 19;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadIoStats { pub requests: u64, pub device_calls: u64, pub device_bytes: u64 }
impl ReadIoStats {
    pub const BYTES: usize = 24;
    pub const ZERO: Self = Self { requests: 0, device_calls: 0, device_bytes: 0 };
    pub fn encode(self, out: &mut [u8]) -> Option<()> {
        let out = out.get_mut(..Self::BYTES)?;
        for (i, value) in [self.requests, self.device_calls, self.device_bytes].iter().enumerate() {
            out[i * 8..i * 8 + 8].copy_from_slice(&value.to_le_bytes());
        }
        Some(())
    }
    pub fn decode(input: &[u8]) -> Option<Self> {
        if input.len() != Self::BYTES { return None; }
        let word = |i: usize| u64::from_le_bytes(input[i * 8..i * 8 + 8].try_into().unwrap());
        Some(Self { requests: word(0), device_calls: word(1), device_bytes: word(2) })
    }
    /// A reset or reordered observation cannot become a wrapped throughput result.
    pub fn since(self, before: Self) -> Option<Self> {
        Some(Self { requests: self.requests.checked_sub(before.requests)?,
            device_calls: self.device_calls.checked_sub(before.device_calls)?,
            device_bytes: self.device_bytes.checked_sub(before.device_bytes)? })
    }
}
/// Handles: a folder or file a run holds open, named by a number Files gave it.
///
/// A handle names the object itself, not a path: it follows the object through any
/// rename, and a path used with it is walked down from that object, one plain name at
/// a time (no `..`, no links), so it reaches the object or its contents and nothing
/// else. A handle carries rights (`open::READ`, `WRITE`, `MODIFY`); one opened through
/// another never has more than the one it came from. Handles are a run's own: they end
/// with the run, with the volume they are on (eject, home lock), and with Files' own
/// run ([`BAD_HANDLE`]).
///
/// OPEN and CLOSE, and any of STAT, LIST, MKDIR, CREATE, REMOVE, RENAME, READ, WRITE and
/// TRUNCATE with [`AT`] set in the kind, carry in the path area a handle (u32 LE,
/// [`HANDLE_BYTES`]) and then a path relative to it; RENAME carries both handles, then
/// the two paths with a NUL between. An empty path is the handle's own object. The handle
/// [`NAMESPACE`] stands for the run's names as path requests spell them (its own
/// folder, `@/granted/path`), so a first OPEN starts there.
///
/// REMOVE with [`AT`]: `offset` may be `open::FILE` or `open::DIR`, to remove the entry
/// only if it is that (IS_DIR or NOT_DIR otherwise).
///
/// OPEN: `offset` holds [`open`] flags and rights. The reply's value is the new handle
/// and the data area holds the object's STAT answer. CREATE with EXCL makes the entry
/// or answers EXISTS in the one request.
pub const OPEN: u8 = 54;
/// Gives a handle back. The path area holds only the handle.
pub const CLOSE: u8 = 55;
/// Set in a request's kind: the path area starts with a handle.
pub const AT: u8 = 0x80;
pub const HANDLE_BYTES: usize = 4;
pub const NAMESPACE: u32 = 0;
/// The most handles one run holds at a time.
pub const HANDLES_MAX: usize = 1023;
/// The handle is not one this run holds: closed, revoked with its volume, or from
/// before Files restarted.
pub const BAD_HANDLE: u8 = 63;
/// The run already holds [`HANDLES_MAX`] handles.
pub const TOO_MANY: u8 = 64;
pub mod open {
    /// Make the entry if nothing has the name (a folder with `DIR`, else a file).
    pub const CREATE: u64 = 1;
    /// With `CREATE`: answer EXISTS if something has the name.
    pub const EXCL: u64 = 1 << 1;
    /// Cut an existing file to nothing. Needs `WRITE`.
    pub const TRUNC: u64 = 1 << 2;
    /// The object must be a folder (NOT_DIR otherwise).
    pub const DIR: u64 = 1 << 3;
    /// The object must be a file (IS_DIR otherwise).
    pub const FILE: u64 = 1 << 4;
    /// Read a file's bytes, list a folder, open what is inside it.
    pub const READ: u64 = 1 << 8;
    /// Change a file's bytes or length.
    pub const WRITE: u64 = 1 << 9;
    /// Add, remove and rename a folder's entries.
    pub const MODIFY: u64 = 1 << 10;
    pub const RIGHTS: u64 = READ | WRITE | MODIFY;
    pub const FLAGS: u64 = CREATE | EXCL | TRUNC | DIR | FILE;
}
/// A request's path area in the handle form: the handle, then the relative path.
pub fn split_handle(area: &[u8]) -> Option<(u32, &[u8])> {
    let (head, rest) = area.split_first_chunk::<HANDLE_BYTES>()?;
    Some((u32::from_le_bytes(*head), rest))
}
/// A path relative to a handle, cleaned into `out` as plain names joined by `/`: empty
/// parts and `.` drop out; `..`, a NUL or a result too long for `out` refuse it. The
/// result is empty for the handle's own object.
pub fn relative(path: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    for part in path.split(|b| *b == b'/') {
        if part.is_empty() || part == b"." { continue; }
        if part == b".." || part.contains(&0) { return None; }
        let sep = (n > 0) as usize;
        if n + sep + part.len() > out.len() { return None; }
        if sep == 1 { out[n] = b'/'; }
        out[n + sep..n + sep + part.len()].copy_from_slice(part);
        n += sep + part.len();
    }
    Some(n)
}
pub const PICK_OPEN: u8 = 0;
pub const PICK_SAVE: u8 = 1;
pub const PICK_FOLDER: u8 = 2;
pub const PICK_HINT_MAX: usize = 64;
/// Where other systems' volumes appear.
pub const MEDIA: &[u8] = b"/media";

pub const OK: u8 = 0;
pub const UNAVAILABLE: u8 = 1;
pub const NOT_FOUND: u8 = 2;
pub const EXISTS: u8 = 3;
pub const NOT_DIR: u8 = 4;
pub const IS_DIR: u8 = 5;
pub const NOT_EMPTY: u8 = 6;
pub const NAME: u8 = 7;
pub const NO_SPACE: u8 = 8;
pub const IO: u8 = 9;
pub const CORRUPT: u8 = 10;
pub const DENIED: u8 = 11;
pub const INVALID: u8 = 12;
/// A rename between two volumes: copy, then remove.
pub const OTHER_DISK: u8 = 13;
pub const READ_ONLY: u8 = 14;
/// A kind of volume, or a feature of one (compression, encryption), SexOS can't read yet.
pub const UNSUPPORTED: u8 = 15;
/// The person hasn't answered yet.
pub const PENDING: u8 = 16;
/// The file changed since it was inspected (organizer checked moves).
pub const STALE: u8 = 17;
/// A program asked for its arguments (ARGS) before Shell told Files where its run lives
/// (the bind follows the start, and the program can run first). Ask again shortly.
/// Statuses share one byte with `home_lock` (17, 18) and `console_relay` (60, 61).
pub const STARTING: u8 = 62;

pub fn message(status: u8) -> &'static [u8] {
    match status {
        OK => b"ok", UNAVAILABLE => b"no filesystem on this disk", NOT_FOUND => b"not found", EXISTS => b"already exists",
        NOT_DIR => b"not a directory", IS_DIR => b"is a directory", NOT_EMPTY => b"directory not empty", NAME => b"bad name",
        NO_SPACE => b"disk full", IO => b"disk error", CORRUPT => b"damaged data found", DENIED => b"not allowed",
        OTHER_DISK => b"on another disk", READ_ONLY => b"read-only disk", UNSUPPORTED => b"not supported on this disk", PENDING => b"waiting for the person", STALE => b"file changed since inspection", STARTING => b"program still starting", LOCKED => b"locked by another program", BAD_HANDLE => b"no longer open", TOO_MANY => b"too many open files", _ => b"invalid request",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request { pub seq: u32, pub kind: u8, pub path_len: u16, pub offset: u64, pub length: u64 }
impl Request {
    pub fn args(self) -> [u64; 3] {
        [self.seq as u64 & 0xFF_FFFF | (self.kind as u64) << 32 | (self.path_len as u64) << 40, self.offset, self.length]
    }
    pub fn decode(a: u64, offset: u64, length: u64) -> Option<Self> {
        let path_len = (a >> 40) as u16;
        if a >> 56 != 0 || path_len as usize > PATH_BYTES || a >> 24 & 0xFF != 0 { return None; }
        Some(Self { seq: (a & 0xFF_FFFF) as u32, kind: (a >> 32) as u8, path_len, offset, length })
    }
}
const TAG: u64 = 0xF5;
pub const fn reply(seq: u32, status: u8, value: u32) -> u64 {
    TAG << 56 | ((seq as u64) & 0xFF_FFFF) << 32 | (status as u64) << 24 | (value as u64 & 0xFF_FFFF)
}
pub fn decode_reply(word: u64) -> Option<(u32, u8, u32)> {
    if word >> 56 != TAG { return None; }
    Some((((word >> 32) & 0xFF_FFFF) as u32, (word >> 24) as u8, (word & 0xFF_FFFF) as u32))
}
/// LIST packs entries from DATA: 8-byte next cursor (0 when done), then for each
/// entry a kind byte (1 for a directory), a name length byte, an 8-byte size and the name.
pub const LIST_HEAD: usize = 8;
pub const ENTRY_HEAD: usize = 10;

/// What Files said about paths this client asked about, kept where the client reads it
/// without a call: the region's last `CACHE_BYTES`. Files fills an entry when it answers
/// a STAT, and clears it, in every client's region, before any change to that file can
/// be seen; a rename, removal or mount clears them all. Only Files writes here.
/// Each entry is guarded by a sequence word (odd while Files writes it).
/// Entries of a [`RUNS`] answer: target u32, task u32, device calls u64, device bytes
/// u64, grants u8, then the grants' text (u16 length, space-separated tokens), all LE.
pub mod runs {
    pub const HEAD: usize = 4 + 4 + 8 + 8 + 1 + 2;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Run<'a> { pub target: u32, pub task: u32, pub read_calls: u64, pub read_bytes: u64, pub grants: u8, pub text: &'a [u8] }
    /// Grant tokens in a run's arguments or picks: `@...` paths and the package grant.
    pub fn is_grant(token: &[u8]) -> bool { token.len() > 1 && token[0] == b'@' || token == PACKAGES }
    /// `package::GRANT_TOKEN`, spelled here so this file builds on its own (host tests).
    pub const PACKAGES: &[u8] = b"+packages";
    /// Writes one entry; `None` when it does not fit.
    pub fn put(out: &mut [u8], r: &Run) -> Option<usize> {
        let n = HEAD + r.text.len();
        if r.text.len() > u16::MAX as usize || n > out.len() { return None; }
        out[0..4].copy_from_slice(&r.target.to_le_bytes());
        out[4..8].copy_from_slice(&r.task.to_le_bytes());
        out[8..16].copy_from_slice(&r.read_calls.to_le_bytes());
        out[16..24].copy_from_slice(&r.read_bytes.to_le_bytes());
        out[24] = r.grants;
        out[25..27].copy_from_slice(&(r.text.len() as u16).to_le_bytes());
        out[HEAD..n].copy_from_slice(r.text);
        Some(n)
    }
    /// The entries of an answer, stopping at the first malformed one.
    pub fn parse(mut data: &[u8]) -> impl Iterator<Item = Run<'_>> {
        core::iter::from_fn(move || {
            if data.len() < HEAD { return None; }
            let word = |a: usize, b: usize| { let mut x = [0u8; 8]; x[..b - a].copy_from_slice(&data[a..b]); u64::from_le_bytes(x) };
            let len = word(25, 27) as usize;
            if data.len() < HEAD + len { data = &[]; return None; }
            let run = Run { target: word(0, 4) as u32, task: word(4, 8) as u32, read_calls: word(8, 16), read_bytes: word(16, 24), grants: data[24], text: &data[HEAD..HEAD + len] };
            data = &data[HEAD + len..];
            Some(run)
        })
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use super::super::{STAT, READ_IO_STATS};
        #[test]
        fn entries_round_trip_and_stop_at_damage() {
            let mut buf = [0u8; 128];
            let a = Run { target: 42, task: 7, read_calls: 3, read_bytes: 12288, grants: 1, text: b"@/todo.txt" };
            let b = Run { target: 43, task: 9, read_calls: 0, read_bytes: 0, grants: 2, text: b"" };
            let n = put(&mut buf, &a).unwrap();
            let m = put(&mut buf[n..], &b).unwrap();
            let got: [Option<Run>; 3] = { let mut it = parse(&buf[..n + m]); [it.next(), it.next(), it.next()] };
            assert_eq!(got, [Some(a), Some(b), None]);
            // A cut answer yields only the whole entries before the cut.
            assert_eq!(parse(&buf[..n + 3]).count(), 1);
            assert_eq!(parse(&buf[..n - 1]).count(), 0);
            assert!(put(&mut buf[..HEAD + 3], &a).is_none());
            assert!(![STAT, READ_IO_STATS, super::super::OFFER].contains(&super::super::RUNS));
            assert!(is_grant(b"@/x") && is_grant(PACKAGES) && !is_grant(b"spin") && !is_grant(b"@"));
        }
    }
}
/// Revision history (`sex_app::files::save_document`, Files `versions.rs`). The path
/// region holds `saving name\0document`, like RENAME; `offset` is the save's kind
/// (`versions::SAVED`, `AUTO`). The saving name goes over the document and the file it
/// replaces is kept as a version when the rules allow (value 1), in one commit. Volumes
/// under /media answer UNSUPPORTED: the caller renames as before.
pub const SAVE_VERSION: u8 = 56;
/// A page of the document's versions, newest first, from index `offset`:
/// `versions::LIST_HEAD` (next index, 0 = no more), then entries (`versions::entries`).
pub const VERSIONS: u8 = 57;
/// Bytes of one version from byte `offset`. Data in: the version's name, `length` bytes;
/// data out: its bytes, up to `DATA_MAX`. The value is the count.
pub const VERSION_READ: u8 = 58;
/// `offset` `versions::RESTORE` (what the document held is kept as a version first) or
/// `versions::DROP`; data: the version's name, `length` bytes.
pub const VERSION_SET: u8 = 59;
pub mod versions {
    pub const SAVED: u64 = b's' as u64;
    pub const AUTO: u64 = b'a' as u64;
    /// A version made by restoring another.
    pub const RESTORED: u8 = b'r';
    pub const RESTORE: u64 = 0;
    pub const DROP: u64 = 1;
    pub const LIST_HEAD: usize = 8;
    /// stamp (u64 Unix seconds), size (u64), kind, name length.
    pub const ENTRY_HEAD: usize = 18;
    pub const LIST_MAX: usize = 4000;
    pub const NAME_MAX: usize = 20;
    pub fn put(out: &mut [u8], stamp: u64, size: u64, kind: u8, name: &[u8]) {
        out[..8].copy_from_slice(&stamp.to_le_bytes());
        out[8..16].copy_from_slice(&size.to_le_bytes());
        out[16] = kind;
        out[17] = name.len() as u8;
        out[ENTRY_HEAD..ENTRY_HEAD + name.len()].copy_from_slice(name);
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Entry<'a> { pub stamp: u64, pub size: u64, pub kind: u8, pub name: &'a [u8] }
    /// The entries of a VERSIONS reply of `len` bytes (`page[..len]`).
    pub fn entries(page: &[u8]) -> impl Iterator<Item = Entry<'_>> {
        let mut at = LIST_HEAD;
        core::iter::from_fn(move || {
            if at + ENTRY_HEAD > page.len() { return None; }
            let h = &page[at..];
            let n = h[17] as usize;
            if at + ENTRY_HEAD + n > page.len() { return None; }
            let e = Entry { stamp: u64::from_le_bytes(h[..8].try_into().unwrap()), size: u64::from_le_bytes(h[8..16].try_into().unwrap()), kind: h[16], name: &h[ENTRY_HEAD..ENTRY_HEAD + n] };
            at += ENTRY_HEAD + n;
            Some(e)
        })
    }
    /// The next page's index in a VERSIONS reply (0: none).
    pub fn next(page: &[u8]) -> u64 { page.get(..8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap())) }
}
/// Whole-file replace (`sex_app::files::write`): the new bytes go to `.NAME.saving`
/// beside the file, then RENAME puts them over it in one commit, so a crash or a full
/// disk mid-write leaves the old file whole. Files lets a run that was given a file
/// (not its folder) use that file's saving name too.
pub mod saving {
    pub const PREFIX: u8 = b'.';
    pub const SUFFIX: &[u8] = b".saving";
    /// The longest name a folder entry holds (sexfs `NAME_MAX`, FAT and ext4 alike).
    const LEAF_MAX: usize = 255;
    fn split(path: &[u8]) -> Option<(&[u8], &[u8])> {
        let at = path.iter().rposition(|b| *b == b'/').map_or(0, |i| i + 1);
        let leaf = &path[at..];
        (!leaf.is_empty() && leaf != b"." && leaf != b"..").then_some((&path[..at], leaf))
    }
    /// `path`'s saving name in `out`: `DIR/.LEAF.saving`. None when `path` ends in `/`,
    /// already is a saving name, or the result would not fit a name or a RENAME (both
    /// paths, one NUL, in `super::PATH_BYTES`).
    pub fn name(path: &[u8], out: &mut [u8; super::PATH_BYTES]) -> Option<usize> {
        let (dir, leaf) = split(path)?;
        let n = path.len() + 1 + SUFFIX.len();
        if leaf.len() + 1 + SUFFIX.len() > LEAF_MAX || path.len() + 1 + n > super::PATH_BYTES || is_saving(leaf) { return None; }
        out[..dir.len()].copy_from_slice(dir);
        out[dir.len()] = PREFIX;
        out[dir.len() + 1..dir.len() + 1 + leaf.len()].copy_from_slice(leaf);
        out[dir.len() + 1 + leaf.len()..n].copy_from_slice(SUFFIX);
        Some(n)
    }
    fn is_saving(leaf: &[u8]) -> bool { leaf.len() > 1 + SUFFIX.len() && leaf[0] == PREFIX && leaf.ends_with(SUFFIX) }
    /// Whether `path` is `file`'s saving name.
    pub fn is_saving_of(path: &[u8], file: &[u8]) -> bool {
        let mut buf = [0u8; super::PATH_BYTES];
        name(file, &mut buf).is_some_and(|n| &buf[..n] == path)
    }
}
pub mod stat_cache {
    use core::sync::atomic::{fence, AtomicU64, Ordering};
    pub const ENTRIES: usize = super::CACHE_BYTES / ENTRY;
    const ENTRY: usize = 64;
    /// Words: 0 sequence, 1 key (the path as the client spelled it), 2 file (what Files
    /// clears it by: the file id), 3 size, 4 mtime, 5 directory, 6 file id.
    const WORDS: usize = 7;
    /// FNV-1a; 0 means an empty entry, so it never returns 0.
    pub fn hash(path: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in path { h ^= *b as u64; h = h.wrapping_mul(0x0100_0000_01b3); }
        h | 1
    }
    fn words(cache: &[u8], key: u64) -> &[AtomicU64; WORDS] {
        let at = (key as usize % ENTRIES) * ENTRY;
        // The region is page aligned, so every entry is 8-byte aligned.
        unsafe { &*(cache[at..at + ENTRY].as_ptr() as *const [AtomicU64; WORDS]) }
    }
    /// (directory, size, mtime, id) if Files answered for this spelling and nothing
    /// changed since.
    pub fn read(cache: &[u8], path: &[u8]) -> Option<(bool, u64, u64, u64)> {
        let key = hash(path);
        let w = words(cache, key);
        let seq = w[0].load(Ordering::Acquire);
        if seq & 1 != 0 || w[1].load(Ordering::Relaxed) != key { return None; }
        let (size, mtime, dir, id) = (w[3].load(Ordering::Relaxed), w[4].load(Ordering::Relaxed), w[5].load(Ordering::Relaxed), w[6].load(Ordering::Relaxed));
        fence(Ordering::Acquire);
        (w[0].load(Ordering::Relaxed) == seq && w[1].load(Ordering::Relaxed) == key).then_some((dir != 0, size, mtime, id))
    }
    fn write(w: &[AtomicU64; WORDS], values: [u64; WORDS - 1]) {
        let seq = w[0].load(Ordering::Relaxed);
        w[0].store(seq | 1, Ordering::Relaxed);
        fence(Ordering::Release);
        for (i, v) in values.iter().enumerate() { w[i + 1].store(*v, Ordering::Relaxed); }
        w[0].store((seq | 1) + 1, Ordering::Release);
    }
    /// Files only: what a STAT just answered.
    pub fn fill(cache: &[u8], path: &[u8], file: u64, dir: bool, size: u64, mtime: u64, id: u64) {
        let key = hash(path);
        write(words(cache, key), [key, file, size, mtime, dir as u64, id]);
    }
    /// Files only: forgets every entry for `file`, or every entry at all.
    pub fn forget(cache: &[u8], file: Option<u64>) -> usize {
        let mut cleared = 0;
        for i in 0..ENTRIES {
            let at = i * ENTRY;
            let w = unsafe { &*(cache[at..at + ENTRY].as_ptr() as *const [AtomicU64; WORDS]) };
            if w[1].load(Ordering::Relaxed) == 0 { continue; }
            if file.is_some_and(|f| w[2].load(Ordering::Relaxed) != f) { continue; }
            write(w, [0; WORDS - 1]);
            cleared += 1;
        }
        cleared
    }
}
