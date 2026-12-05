// SPDX-License-Identifier: GPL-3.0-only
//! A copy-on-write filesystem: one checksummed B+tree holds inodes, directory entries,
//! block maps and (format 2) the free-space map and shared-block counts. Nothing
//! committed is ever overwritten. A commit writes new blocks, flushes, then points one of
//! two superblocks at the new root, so a power cut leaves the last commit whole.
//!
//! Format 2 (`SEXFS2`, docs/handoff/ledger/2026-12-05-sexfs-format-2.md):
//! - a file's blocks are extents of up to 32 side-by-side blocks, each with its blocks'
//!   checksums, instead of one record per 4 KiB block;
//! - the free-space map is saved in the tree with every commit, so mounting reads the
//!   map instead of walking every record (the walk stays for format 1 and as the fallback
//!   when a commit says its map can't be trusted);
//! - data blocks may be shared between files (a document's versions keep one copy of what
//!   did not change): blocks used more than once have a reference count record.
//! A format 1 volume mounts and stays format 1 until [`Fs::upgrade`] is called, so an
//! older system can still read it until then.
#![cfg_attr(not(test), no_std)]
#[cfg(feature = "repair")]
extern crate alloc;
#[cfg(feature = "repair")]
pub mod check;
#[cfg(all(test, feature = "repair"))]
mod powercut;

pub mod organizer;
mod space;
pub use space::Audit;
use space::ext_shape;

pub const BLOCK: usize = 4096;
pub const NAME_MAX: usize = 255;
pub const ROOT: u64 = 1;
const SB_SLOTS: u64 = 2;
const MAGIC_SB: u64 = 0x3142_5346_5845_53; // "SEXFSB1"
const MAGIC_NODE: u32 = 0x314E_5853; // "SXN1"
/// Format of a new volume. Format 1 (per-block maps, no saved free space) still mounts.
const VERSION: u32 = 2;
const VERSION_1: u32 = 1;
/// Superblock flags (format 2), at byte 48.
const SB_FLAGS: usize = 48;
/// The commit saved a free-space map that matches its tree exactly.
const FLAG_MAP: u64 = 1;
/// Some records sat where lookups miss them; mount walks the tree to count them.
const FLAG_HEAL: u64 = 2;
const MAX_DEPTH: usize = 12;
/// Kept back from file data, so metadata can always finish a commit.
const RESERVED: u64 = 256;
const VALUE_MAX: usize = NAME_MAX + 16;

const K_INODE: u8 = 0;
const K_DIRENT: u8 = 1;
/// Format 1 block map: one record per 4 KiB block. Format 2 still reads and replaces them.
const K_BLOCK: u8 = 2;
/// Format 2 block map: up to EXT_MAX side-by-side blocks from file block `off`.
/// Value: first disk block (u64), then each block's checksum (u64).
const K_EXT: u8 = 3;
/// Free-space map (object SPACE): blocks `off * GROUP_BLOCKS..` as GROUP_BLOCKS bits,
/// set = used. An empty value means all used; a group with nothing used has no record.
const K_MAP: u8 = 4;
/// Shared data blocks (object SPACE): blocks `off..off + len` are each used by `count`
/// (two or more) block maps. Value: len (u64), count (u64). Blocks without one: once.
const K_REF: u8 = 5;
/// The object that holds the free-space map and the reference counts. Ids of files and
/// folders start at ROOT, so nothing else uses it.
const SPACE: u64 = 0;
pub const EXT_MAX: usize = 32;
const GROUP_BLOCKS: u64 = 2048;
const GROUP_WORDS: usize = (GROUP_BLOCKS / 64) as usize;
/// Groups whose map record the next commit rewrites; more than DIRTY_MAX rewrites them all.
const DIRTY: usize = 1024;
const DIRTY_MAX: usize = 768;

const OFF_LEVEL: usize = 4;
const OFF_COUNT: usize = 6;
const OFF_GEN: usize = 8;
const OFF_OWNER: usize = 16;
const OFF_SUM: usize = 24;
const OFF_END: usize = 32;
const OFF_SLOTS: usize = 34;
const KEY_BYTES: usize = 17;
const REC_HEAD: usize = KEY_BYTES + 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Io, Corrupt, NoSpace, NotFound, Exists, NotDir, IsDir, NotEmpty, Name, TooBig, Poisoned, Unformatted, Stale }
pub type Result<T> = core::result::Result<T, Error>;

pub trait Device {
    fn blocks(&self) -> u64;
    fn read(&mut self, block: u64, out: &mut [u8; BLOCK]) -> core::result::Result<(), ()>;
    /// File payload reads, distinguished from tree/metadata reads for device
    /// accounting. Defaults preserve existing device behavior and authority.
    fn read_data(&mut self, block: u64, out: &mut [u8; BLOCK]) -> core::result::Result<(), ()> {
        self.read(block, out)
    }
    fn read_data_run(&mut self, first: u64, out: &mut [u8]) -> core::result::Result<(), ()> {
        self.read_run(first, out)
    }
    /// Sequential readahead: fills `out` from `first` like `read_data_run`, and may also
    /// fetch the `ahead` blocks that follow on disk in the same command (the same file's
    /// next blocks, in order, with at most a few unused blocks between) and keep them for
    /// the next `read_data_run`. A device that keeps
    /// them must drop them on any write. The filesystem checks every block it is handed.
    fn read_data_ahead(&mut self, first: u64, out: &mut [u8], ahead: usize) -> core::result::Result<(), ()> {
        let _ = ahead;
        self.read_data_run(first, out)
    }
    /// Does the device still keep blocks `first..first + blocks` from an earlier
    /// `read_data_ahead`? Then a sequential read takes them with no walk for more.
    fn holds(&self, first: u64, blocks: usize) -> bool { let _ = (first, blocks); false }
    /// The drive's byte offset of `block`, when the drive may read file data straight to
    /// a program (the blocks are stored as they are, not sealed). None by default.
    fn direct_offset(&self, block: u64) -> Option<u64> { let _ = block; None }
    fn write(&mut self, block: u64, data: &[u8; BLOCK]) -> core::result::Result<(), ()>;
    fn flush(&mut self) -> core::result::Result<(), ()>;
    /// Most blocks one `read_run` or `write_run` should carry. A device whose commands
    /// cost the same for one block or many says how many, and file data travels in runs.
    fn run_blocks(&self) -> usize { 1 }
    /// File payload blocks `first + at[k]` (`at` rising), one per `BLOCK` of `out`: a
    /// file's blocks in order on disk with a few unused blocks between some of them
    /// (where an append rewrote a partial block). A device whose commands cost the same
    /// for a few blocks more reads the whole span in one command and drops the gaps;
    /// by default each side-by-side piece is one `read_data_run`.
    fn read_data_gather(&mut self, first: u64, at: &[u16], out: &mut [u8]) -> core::result::Result<(), ()> {
        if out.len() != at.len() * BLOCK { return Err(()); }
        let mut k = 0;
        while k < at.len() {
            let mut end = k + 1;
            while end < at.len() && at[end] == at[end - 1] + 1 { end += 1; }
            self.read_data_run(first + at[k] as u64, &mut out[k * BLOCK..end * BLOCK])?;
            k = end;
        }
        Ok(())
    }
    /// Whole blocks `first..`, as many as `out` holds.
    fn read_run(&mut self, first: u64, out: &mut [u8]) -> core::result::Result<(), ()> {
        for (i, chunk) in out.chunks_exact_mut(BLOCK).enumerate() {
            self.read(first + i as u64, chunk.try_into().map_err(|_| ())?)?;
        }
        Ok(())
    }
    fn write_run(&mut self, first: u64, data: &[u8]) -> core::result::Result<(), ()> {
        for (i, chunk) in data.chunks_exact(BLOCK).enumerate() {
            self.write(first + i as u64, chunk.try_into().map_err(|_| ())?)?;
        }
        Ok(())
    }
}

/// Longest run of file blocks a read hands over at once (their checksums sit on the stack).
const RUN_MAX: usize = 128;
/// Longest run of blocks written side by side, and longest a sequential read fetches
/// (what it asked for plus readahead): 4 MiB, a whole block buffer
/// (sex_pdx::BLOCK_MAX_RUN), so SexDrive gets its full batch of commands in flight.
/// Readahead blocks wait in the device's buffer, not here.
const LONG_RUN: usize = 1024;
/// How far past a file's last block `alloc_data` looks to continue it. A block
/// rewritten in a later commit (the partial last block an append fills) cannot go
/// back in place, so it lands one or two blocks on; readahead skips such gaps.
const NEAR: u64 = 8;
/// Whole free bitmap words (64 blocks each) a streaming file's next blocks start in.
const STRETCH_WORDS: usize = 4;
/// Most unused blocks one readahead reads across between a file's blocks.
const GAP_MAX: u64 = 2;
/// Unused blocks one gathered read crosses between two of a file's blocks.
const GATHER_GAP_MAX: u64 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { File, Dir }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat { pub id: u64, pub kind: Kind, pub size: u64, pub mtime: u64 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FsStat { pub total: u64, pub free: u64, pub generation: u64 }

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Key { id: u64, kind: u8, off: u64 }
impl Key {
    fn bytes(self) -> [u8; KEY_BYTES] {
        let mut b = [0; KEY_BYTES];
        b[..8].copy_from_slice(&self.id.to_be_bytes());
        b[8] = self.kind;
        b[9..].copy_from_slice(&self.off.to_be_bytes());
        b
    }
    fn parse(b: &[u8]) -> Self {
        Key { id: u64::from_be_bytes(b[..8].try_into().unwrap()), kind: b[8], off: u64::from_be_bytes(b[9..17].try_into().unwrap()) }
    }
}

fn get_u16(b: &[u8], at: usize) -> usize { u16::from_le_bytes([b[at], b[at + 1]]) as usize }
fn put_u16(b: &mut [u8], at: usize, v: usize) { b[at..at + 2].copy_from_slice(&(v as u16).to_le_bytes()); }
fn get_u64(b: &[u8], at: usize) -> u64 { u64::from_le_bytes(b[at..at + 8].try_into().unwrap()) }
fn put_u64(b: &mut [u8], at: usize, v: u64) { b[at..at + 8].copy_from_slice(&v.to_le_bytes()); }

/// Word at a time, so checksums stay cheap for whole blocks. `sex_pdx::fs::block_sum`
/// is the same function for programs that check direct reads; change both together.
pub fn checksum(data: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ data.len() as u64;
    let mut chunks = data.chunks_exact(8);
    for c in &mut chunks {
        h = (h ^ u64::from_le_bytes(c.try_into().unwrap())).wrapping_mul(0x0000_0100_0000_01B3).rotate_left(29);
    }
    for b in chunks.remainder() { h = (h ^ *b as u64).wrapping_mul(0x0000_0100_0000_01B3); }
    h ^ (h >> 31)
}
fn name_hash(name: &[u8]) -> u64 { checksum(name) >> 1 }

fn node_sum(n: &[u8; BLOCK]) -> u64 {
    let mut h = checksum(&n[..OFF_SUM]);
    h ^= checksum(&n[OFF_SUM + 8..]).rotate_left(17);
    h
}
fn count(n: &[u8]) -> usize { get_u16(n, OFF_COUNT) }
fn level(n: &[u8]) -> u8 { n[OFF_LEVEL] }
fn gen_of(n: &[u8]) -> u64 { get_u64(n, OFF_GEN) }
fn rec_at(n: &[u8], i: usize) -> usize { get_u16(n, OFF_SLOTS + 2 * i) }
fn key_at(n: &[u8], i: usize) -> Key { Key::parse(&n[rec_at(n, i)..]) }
fn val_at(n: &[u8], i: usize) -> &[u8] {
    let at = rec_at(n, i);
    let len = get_u16(n, at + KEY_BYTES);
    &n[at + REC_HEAD..at + REC_HEAD + len]
}
fn node_init(n: &mut [u8; BLOCK], lvl: u8, gen: u64, owner: u64) {
    n.fill(0);
    n[..4].copy_from_slice(&MAGIC_NODE.to_le_bytes());
    n[OFF_LEVEL] = lvl;
    put_u64(n, OFF_GEN, gen);
    put_u64(n, OFF_OWNER, owner);
    put_u16(n, OFF_END, BLOCK);
}
fn free_bytes(n: &[u8]) -> usize { get_u16(n, OFF_END).max(0) - (OFF_SLOTS + 2 * count(n)) }
fn live_bytes(n: &[u8]) -> usize {
    (0..count(n)).map(|i| REC_HEAD + get_u16(n, rec_at(n, i) + KEY_BYTES)).sum()
}
/// Index of the first record with key >= k.
fn lower_bound(n: &[u8], k: Key) -> usize {
    let (mut lo, mut hi) = (0, count(n));
    while lo < hi {
        let mid = (lo + hi) / 2;
        if key_at(n, mid) < k { lo = mid + 1 } else { hi = mid }
    }
    lo
}
fn compact(n: &mut [u8; BLOCK]) {
    let old = *n;
    let c = count(&old);
    let mut end = BLOCK;
    for i in 0..c {
        let at = rec_at(&old, i);
        let len = REC_HEAD + get_u16(&old, at + KEY_BYTES);
        end -= len;
        n[end..end + len].copy_from_slice(&old[at..at + len]);
        put_u16(n, OFF_SLOTS + 2 * i, end);
    }
    put_u16(n, OFF_END, end);
}
fn fits(n: &[u8], val: usize) -> bool {
    REC_HEAD + val + 2 + live_bytes(n) + OFF_SLOTS + 2 * count(n) <= BLOCK
}
/// Caller has checked `fits`.
fn insert_at(n: &mut [u8; BLOCK], i: usize, k: Key, val: &[u8]) {
    let need = REC_HEAD + val.len();
    if free_bytes(n) < need + 2 { compact(n); }
    let c = count(n);
    let end = get_u16(n, OFF_END) - need;
    n[end..end + KEY_BYTES].copy_from_slice(&k.bytes());
    put_u16(n, end + KEY_BYTES, val.len());
    n[end + REC_HEAD..end + need].copy_from_slice(val);
    put_u16(n, OFF_END, end);
    n.copy_within(OFF_SLOTS + 2 * i..OFF_SLOTS + 2 * c, OFF_SLOTS + 2 * i + 2);
    put_u16(n, OFF_SLOTS + 2 * i, end);
    put_u16(n, OFF_COUNT, c + 1);
}
fn remove_at(n: &mut [u8; BLOCK], i: usize) {
    let c = count(n);
    n.copy_within(OFF_SLOTS + 2 * i + 2..OFF_SLOTS + 2 * c, OFF_SLOTS + 2 * i);
    put_u16(n, OFF_COUNT, c - 1);
}
fn child_index(n: &[u8], k: Key) -> usize {
    let i = lower_bound(n, k);
    if i < count(n) && key_at(n, i) == k { i } else { i.saturating_sub(1) }
}
fn child_at(n: &[u8], i: usize) -> u64 { get_u64(val_at(n, i), 0) }
fn set_child(n: &mut [u8; BLOCK], i: usize, block: u64) {
    let at = rec_at(n, i) + REC_HEAD;
    put_u64(n, at, block);
}
/// The keys child `i` of internal node `n` may hold, inside the node's own `range`:
/// from its separator up to the next one. The first separator is a floor too: it is
/// kept at or below everything its child holds (`insert_in`, `remove_in`).
pub(crate) fn child_range(n: &[u8], i: usize, range: (Option<Key>, Option<Key>)) -> (Option<Key>, Option<Key>) {
    let floor = Some(key_at(n, i)).max(range.0);
    let ceil = if i + 1 < count(n) { Some(key_at(n, i + 1)) } else { range.1 };
    let ceil = match (ceil, range.1) { (Some(a), Some(b)) => Some(a.min(b)), (a, b) => a.or(b) };
    (floor, ceil)
}
pub(crate) fn in_range(k: Key, range: (Option<Key>, Option<Key>)) -> bool {
    range.0.map_or(true, |f| k >= f) && range.1.map_or(true, |c| k < c)
}
/// Scratch for one committed block-map walk. A parent names the nearby leaves a
/// long read will need, including when the metadata allocator placed them in
/// descending disk order. Only demanded nodes enter the tree cache and undergo
/// its usual owner/checksum validation.
struct LeafWindow<'a> {
    bytes: &'a mut [u8],
    first: u64,
    count: usize,
}

impl<'a> LeafWindow<'a> {
    fn new(bytes: &'a mut [u8]) -> Self { Self { bytes, first: 0, count: 0 } }

    fn get(&self, block: u64) -> Option<&[u8; BLOCK]> {
        let index = block.checked_sub(self.first)?;
        if index >= self.count as u64 { return None; }
        let start = index as usize * BLOCK;
        self.bytes[start..start + BLOCK].try_into().ok()
    }

    fn prefetch<D: Device>(&mut self, dev: &mut D, total: u64, parent: &[u8], at: usize, until: Key) {
        let child = child_at(parent, at);
        if child < SB_SLOTS || child >= total { return; }
        let limit = (self.bytes.len() / BLOCK).min(dev.run_blocks()).min(32) as u64;
        let (mut first, mut last) = (child, child);
        for next in at + 1..count(parent) {
            if key_at(parent, next) >= until { break; }
            let block = child_at(parent, next);
            if block < SB_SLOTS || block >= total { break; }
            let (lo, hi) = (first.min(block), last.max(block));
            // Admit at most one extra physical block per wanted leaf.
            let span = hi - lo + 1;
            if span > limit || span > 2 * (next - at + 1) as u64 { break; }
            (first, last) = (lo, hi);
        }
        if first == last { return; }
        let span = (last - first + 1) as usize;
        self.count = 0;
        // Failure on a speculative neighbor does not fail the demanded leaf.
        if dev.read_run(first, &mut self.bytes[..span * BLOCK]).is_ok() {
            self.first = first;
            self.count = span;
        } else {
            self.bytes = &mut [];
        }
    }
}

fn split_into(left: &mut [u8; BLOCK], right: &mut [u8; BLOCK]) -> Key {
    let c = count(left);
    let total = live_bytes(left);
    let (mut moved, mut cut) = (0, c);
    for i in (1..c).rev() {
        moved += REC_HEAD + get_u16(left, rec_at(left, i) + KEY_BYTES);
        cut = i;
        if moved * 2 >= total { break; }
    }
    for i in cut..c {
        let k = key_at(left, i);
        let v_at = rec_at(left, i) + REC_HEAD;
        let v_len = get_u16(left, rec_at(left, i) + KEY_BYTES);
        let j = count(right);
        let value: [u8; VALUE_MAX] = { let mut b = [0; VALUE_MAX]; b[..v_len].copy_from_slice(&left[v_at..v_at + v_len]); b };
        insert_at(right, j, k, &value[..v_len]);
    }
    put_u16(left, OFF_COUNT, cut);
    compact(left);
    key_at(right, 0)
}

#[derive(Clone, Copy)]
pub struct Slot { block: u64, dirty: bool, stamp: u64, pins: u16 }
impl Slot { pub const EMPTY: Slot = Slot { block: u64::MAX, dirty: false, stamp: 0, pins: 0 }; }

/// All memory comes from the caller, so a service can give it fixed static storage.
pub struct Memory<'a> {
    pub cache: &'a mut [[u8; BLOCK]],
    pub slots: &'a mut [Slot],
    pub used: &'a mut [u64],
    pub pending: &'a mut [u64],
    pub scratch: &'a mut [u8; BLOCK],
}

pub struct Fs<'a, D: Device> {
    dev: D,
    mem: Memory<'a>,
    total: u64,
    root: u64,
    next_id: u64,
    generation: u64,
    tx: u64,
    free: u64,
    pending_count: u64,
    /// Words of `pending` that may hold bits, so a commit never walks the whole map.
    pending_span: (usize, usize),
    cursor: u64,
    /// Tree blocks come from the top of the disk downwards, from here, so they never
    /// land between a file's data runs (see `alloc_meta`).
    meta_cursor: u64,
    clock: u64,
    changed: bool,
    /// Counts tree edits, so a caller can tell an operation that failed before it
    /// changed anything from one that needs a rollback.
    edits: u64,
    poisoned: bool,
    value: [u8; VALUE_MAX],
    value_len: usize,
    /// (file id, next block index) after the last data run: a read starting there is sequential.
    sequential: (u64, u64),
    /// Records the last mount found outside their parents' key range ([`Fs::heal`]).
    misplaced: u64,
    /// Where the next [`Fs::heal_step`] resumes its scan.
    heal_from: Option<Key>,
    /// Cache slot each recently found tree block sat in, by a hash of its number: a
    /// hint, checked against the slot before use, so a lookup is not a walk over
    /// every slot (1,024 in Files) on each of a read's many tree descents.
    memo: [core::cell::Cell<u32>; MEMO],
    /// The partial file block (file, index, transaction) this transaction last wrote to
    /// a new place, and that place: not in the last commit, so it may be rewritten there.
    fresh_tail: Option<(u64, u64, u64)>,
    fresh_block: u64,
    /// The transaction in which `free_stretch` last found no stretch.
    no_stretch: u64,
    /// Format 2: extents, saved free-space map, shared blocks.
    v2: bool,
    /// Every map group must be written again at the next commit (new format, walked mount).
    map_full: bool,
    /// An edit failed part way: blocks it took may be held by nothing, so the next mount
    /// walks the tree instead of trusting the saved map.
    suspect: bool,
    /// Some data block may be shared (a K_REF record exists): releases consult the counts.
    shared: bool,
    /// Map groups changed since the last commit: an open-addressed set (u32::MAX empty).
    dirty: [u32; DIRTY],
    dirty_n: usize,
    last_touch: u32,
    /// `verify`'s note of where the last extent it passed ends.
    ext_end: core::cell::Cell<u64>,
    /// Where the next [`Fs::scrub_step`] goes on, and whether every tree node has been
    /// read since mount (a walked mount read them all).
    scrub_from: Option<Key>,
    scrubbed: bool,
}
const MEMO: usize = 512;
fn memo_at(block: u64) -> usize { ((block ^ (block >> 9) ^ (block >> 18)) as usize) & (MEMO - 1) }

fn bit(map: &[u64], i: u64) -> bool { map[(i / 64) as usize] >> (i % 64) & 1 == 1 }
fn set_bit(map: &mut [u64], i: u64, on: bool) {
    let w = &mut map[(i / 64) as usize];
    if on { *w |= 1 << (i % 64) } else { *w &= !(1 << (i % 64)) }
}

impl<'a, D: Device> Fs<'a, D> {
    /// Largest device this memory can track.
    pub fn capacity(mem: &Memory<'_>) -> u64 { (mem.used.len().min(mem.pending.len()) as u64) * 64 }

    /// A fresh filesystem, format 2. Destroys whatever the device held.
    pub fn format(dev: D, mem: Memory<'a>) -> Result<Self> { Self::format_version(dev, mem, VERSION) }
    /// A fresh filesystem of format `version` (1 or 2): format 1 for tests and tools that
    /// need a volume an older system wrote.
    pub fn format_version(mut dev: D, mem: Memory<'a>, version: u32) -> Result<Self> {
        if version != VERSION && version != VERSION_1 { return Err(Error::Corrupt); }
        let total = dev.blocks().min(Self::capacity(&mem));
        if total < RESERVED * 2 { return Err(Error::NoSpace); }
        mem.scratch.fill(0);
        for s in 0..SB_SLOTS { dev.write(s, mem.scratch).map_err(|_| Error::Io)?; }
        dev.flush().map_err(|_| Error::Io)?;
        let mut fs = Self::empty(dev, mem, total);
        fs.reset_maps();
        fs.v2 = version == VERSION;
        fs.map_full = fs.v2;
        fs.tx = 1;
        let (leaf, _) = fs.new_node(0)?;
        fs.unpin_all();
        fs.root = leaf;
        fs.next_id = ROOT + 1;
        fs.insert(Key { id: ROOT, kind: K_INODE, off: 0 }, &encode_inode(Kind::Dir, 0, 0))?;
        fs.commit()?;
        Ok(fs)
    }

    pub fn mount(mut dev: D, mem: Memory<'a>) -> Result<Self> {
        let total = dev.blocks().min(Self::capacity(&mem));
        let _ = &mut dev;
        let mut fs = Self::empty(dev, mem, total);
        fs.load()?;
        Ok(fs)
    }

    fn empty(dev: D, mem: Memory<'a>, total: u64) -> Self {
        Fs { dev, mem, total, root: 0, next_id: 0, generation: 0, tx: 0, free: 0, pending_count: 0, pending_span: (usize::MAX, 0), cursor: SB_SLOTS, meta_cursor: total.saturating_sub(1), clock: 0,
            changed: false, edits: 0, poisoned: false, value: [0; VALUE_MAX], value_len: 0, sequential: (0, 0), misplaced: 0, heal_from: None,
            memo: [const { core::cell::Cell::new(u32::MAX) }; MEMO], fresh_tail: None, fresh_block: u64::MAX, no_stretch: u64::MAX,
            v2: true, map_full: false, suspect: false, shared: false, dirty: [u32::MAX; DIRTY], dirty_n: 0, last_touch: u32::MAX, ext_end: core::cell::Cell::new(0), scrub_from: None, scrubbed: false }
    }

    fn reset_maps(&mut self) {
        self.mem.used.fill(0);
        self.mem.pending.fill(0);
        self.clear_dirty();
        self.pending_span = (usize::MAX, 0);
        for s in 0..SB_SLOTS { set_bit(self.mem.used, s, true); }
        self.free = self.total - SB_SLOTS;
        self.pending_count = 0;
        self.cursor = SB_SLOTS;
        self.meta_cursor = self.total - 1;
    }

    /// Read the newest valid superblock, then free space: from the saved map (format 2),
    /// or by walking the tree (format 1, or a commit whose map can't be trusted).
    fn load(&mut self) -> Result<()> {
        for s in self.mem.slots.iter_mut() { *s = Slot::EMPTY; }
        let mut best: Option<(u64, u64, u64, u64, u64)> = None;
        let mut saw_magic = false;
        for s in 0..SB_SLOTS {
            self.dev.read(s, self.mem.scratch).map_err(|_| Error::Io)?;
            let b = &*self.mem.scratch;
            if get_u64(b, 0) != MAGIC_SB { continue; }
            saw_magic = true;
            let version = get_u64(b, 8);
            if checksum(&b[..56]) != get_u64(b, 56) || (version != VERSION as u64 && version != VERSION_1 as u64) { continue; }
            let (generation, root, next) = (get_u64(b, 16), get_u64(b, 24), get_u64(b, 32));
            let flags = if version == VERSION as u64 { get_u64(b, SB_FLAGS) } else { 0 };
            if best.map_or(true, |(g, ..)| generation > g) { best = Some((generation, root, next, version, flags)); }
        }
        let Some((generation, root, next, version, flags)) = best else {
            return Err(if saw_magic { Error::Corrupt } else { Error::Unformatted });
        };
        self.generation = generation;
        self.root = root;
        self.next_id = next;
        self.tx = generation + 1;
        self.changed = false;
        self.reset_maps();
        self.misplaced = 0;
        self.heal_from = None;
        self.v2 = version == VERSION as u64;
        self.map_full = false;
        self.suspect = false;
        self.shared = self.v2 && self.any_shared()?;
        self.scrub_from = None;
        if self.v2 && flags & FLAG_MAP != 0 && flags & FLAG_HEAL == 0 {
            self.load_map()?;
            // Nodes the map did not need are read later, between requests (`scrub_step`).
            self.scrubbed = false;
        } else {
            self.walk_mark(root, 0, (None, None))?;
            // Written whole at the next commit, from what the walk found.
            self.map_full = self.v2;
            self.scrubbed = true;
        }
        self.poisoned = false;
        Ok(())
    }

    fn mark(&mut self, block: u64) -> Result<()> {
        if block < SB_SLOTS || block >= self.total || bit(self.mem.used, block) { return Err(Error::Corrupt); }
        set_bit(self.mem.used, block, true);
        self.free -= 1;
        Ok(())
    }
    /// A data block a block map names. On a volume with shared blocks a second map may
    /// name it too (the counts say how many; [`Fs::audit`] checks them).
    fn mark_data(&mut self, block: u64) -> Result<()> {
        if self.shared && block >= SB_SLOTS && block < self.total && bit(self.mem.used, block) { return Ok(()); }
        self.mark(block)
    }
    /// Marks the tree's blocks used, and counts records outside the range their parents
    /// give them ([`child_range`]): ones a lookup may miss, which [`Fs::heal`] puts back.
    fn walk_mark(&mut self, block: u64, depth: usize, range: (Option<Key>, Option<Key>)) -> Result<()> {
        if depth > MAX_DEPTH { return Err(Error::Corrupt); }
        self.mark(block)?;
        let slot = self.fetch(block)?;
        let n = &self.mem.cache[slot];
        let (lvl, c) = (level(n), count(n));
        if lvl == 0 {
            // A leaf: nothing below fetches, so it is read in place (one cache lookup per
            // leaf, not per record: mount walks every record of the disk).
            for i in 0..c {
                let n = &self.mem.cache[slot];
                let k = key_at(n, i);
                if !in_range(k, range) { self.misplaced += 1; }
                if k.kind == K_BLOCK {
                    let data = get_u64(val_at(n, i), 0);
                    self.mark_data(data)?;
                } else if k.kind == K_EXT && k.id != SPACE {
                    let (start, len) = ext_shape(val_at(n, i))?;
                    for b in start..start + len { self.mark_data(b)?; }
                }
            }
            return Ok(());
        }
        for i in 0..c {
            let slot = self.fetch(block)?;
            let n = &self.mem.cache[slot];
            let child = child_at(n, i);
            let inner = child_range(n, i, range);
            self.walk_mark(child, depth + 1, inner)?;
        }
        Ok(())
    }

    // ---- block cache ----
    fn find_slot(&self, block: u64) -> Option<usize> {
        let hint = &self.memo[memo_at(block)];
        let h = hint.get() as usize;
        if self.mem.slots.get(h).is_some_and(|s| s.block == block) { return Some(h); }
        let found = self.mem.slots.iter().position(|s| s.block == block)?;
        hint.set(found as u32);
        Some(found)
    }
    fn victim(&mut self) -> Result<usize> {
        let mut best: Option<usize> = None;
        for (i, s) in self.mem.slots.iter().enumerate() {
            if s.pins != 0 { continue; }
            if s.block == u64::MAX { best = Some(i); break; }
            if best.map_or(true, |b| s.stamp < self.mem.slots[b].stamp) { best = Some(i); }
        }
        let i = best.ok_or(Error::Corrupt)?;
        if self.mem.slots[i].dirty { self.write_slot(i)?; }
        self.mem.slots[i] = Slot::EMPTY;
        Ok(i)
    }
    fn write_slot(&mut self, i: usize) -> Result<()> {
        let block = self.mem.slots[i].block;
        let sum = node_sum(&self.mem.cache[i]);
        put_u64(&mut self.mem.cache[i], OFF_SUM, sum);
        self.dev.write(block, &self.mem.cache[i]).map_err(|_| Error::Io)?;
        self.mem.slots[i].dirty = false;
        Ok(())
    }
    fn touch(&mut self, i: usize) { self.clock += 1; self.mem.slots[i].stamp = self.clock; }
    fn fetch(&mut self, block: u64) -> Result<usize> { self.fetch_from(block, None) }
    fn fetch_from(&mut self, block: u64, prefetched: Option<&[u8; BLOCK]>) -> Result<usize> {
        if let Some(i) = self.find_slot(block) { self.touch(i); return Ok(i); }
        if block < SB_SLOTS || block >= self.total { return Err(Error::Corrupt); }
        let i = self.victim()?;
        if let Some(bytes) = prefetched {
            self.mem.cache[i].copy_from_slice(bytes);
        } else {
            self.dev.read(block, &mut self.mem.cache[i]).map_err(|_| Error::Io)?;
        }
        let n = &self.mem.cache[i];
        if u32::from_le_bytes(n[..4].try_into().unwrap()) != MAGIC_NODE || get_u64(n, OFF_OWNER) != block
            || get_u64(n, OFF_SUM) != node_sum(n) { return Err(Error::Corrupt); }
        self.mem.slots[i] = Slot { block, dirty: false, stamp: 0, pins: 0 };
        self.touch(i);
        Ok(i)
    }
    fn pin(&mut self, i: usize) { self.mem.slots[i].pins += 1; }
    fn unpin(&mut self, i: usize) { self.mem.slots[i].pins -= 1; }
    fn unpin_all(&mut self) { for s in self.mem.slots.iter_mut() { s.pins = 0; } }

    fn alloc(&mut self) -> Result<u64> {
        if self.free == 0 { return Err(Error::NoSpace); }
        for _ in 0..2 {
            let mut at = self.cursor;
            while at < self.total {
                let word = self.mem.used[(at / 64) as usize];
                if word == u64::MAX { at = (at / 64 + 1) * 64; continue; }
                if !bit(self.mem.used, at) {
                    set_bit(self.mem.used, at, true);
                    self.touched(at);
                    self.free -= 1;
                    self.cursor = at + 1;
                    return Ok(at);
                }
                at += 1;
            }
            self.cursor = SB_SLOTS;
        }
        Err(Error::NoSpace)
    }
    /// A block for the tree, searched from the top of the disk downwards. File data
    /// grows upwards from the bottom (`alloc`, `alloc_data`), so a file appended to
    /// over many commits stays side by side on disk instead of being cut into pieces
    /// by each commit's copied tree blocks. Only where blocks go changes: free space
    /// is still what the tree says, and nothing committed is reused before the commit
    /// that stops using it, so the on-disk format and crash guarantees are the same.
    fn alloc_meta(&mut self) -> Result<u64> {
        if self.free == 0 { return Err(Error::NoSpace); }
        for _ in 0..2 {
            let mut at = self.meta_cursor;
            while at >= SB_SLOTS {
                let word = self.mem.used[(at / 64) as usize];
                if word == u64::MAX { at = (at / 64 * 64).wrapping_sub(1); if at == u64::MAX { break; } continue; }
                if !bit(self.mem.used, at) {
                    set_bit(self.mem.used, at, true);
                    self.touched(at);
                    self.free -= 1;
                    self.meta_cursor = at.saturating_sub(1).max(SB_SLOTS);
                    return Ok(at);
                }
                at -= 1;
            }
            self.meta_cursor = self.total - 1;
        }
        Err(Error::NoSpace)
    }
    /// A block for file data, at `hint` (just past the file's previous block) or the
    /// first free block shortly after it, so appends continue where the file ended.
    /// Elsewhere (`alloc`) when that stretch is taken.
    fn alloc_data(&mut self, hint: u64) -> Result<u64> {
        if hint >= SB_SLOTS && self.free > RESERVED {
            let end = hint.saturating_add(NEAR).min(self.total);
            for at in hint..end {
                if !bit(self.mem.used, at) {
                    set_bit(self.mem.used, at, true);
                    self.touched(at);
                    self.free -= 1;
                    self.cursor = at + 1;
                    return Ok(at);
                }
            }
        }
        // Nothing free just past the file's last block: start the next blocks where a
        // long free stretch begins, so the ones after can line up behind them. First
        // fit from the cursor would drop a streaming file into the one-block holes an
        // old scattered file left, a few blocks apart all the way along.
        if let Some(at) = self.free_stretch() {
            set_bit(self.mem.used, at, true);
            self.touched(at);
            self.free -= 1;
            self.cursor = at + 1;
            return Ok(at);
        }
        self.alloc()
    }
    /// The first block of STRETCH_WORDS whole free bitmap words (256 blocks, 1 MiB) from
    /// the cursor on, wrapping once. A search that finds none is not repeated until the
    /// next commit frees blocks.
    fn free_stretch(&mut self) -> Option<u64> {
        if self.free <= RESERVED || self.no_stretch == self.tx { return None; }
        let words = ((self.total / 64) as usize).min(self.mem.used.len());
        let first = (SB_SLOTS as usize).div_ceil(64);
        let start = ((self.cursor / 64) as usize).clamp(first, words.max(first));
        for (lo, hi) in [(start, words), (first, start)] {
            let mut run = 0usize;
            for w in lo..hi {
                if self.mem.used[w] == 0 { run += 1; } else { run = 0; continue; }
                if run == STRETCH_WORDS { return Some(((w + 1 - run) * 64) as u64); }
            }
        }
        self.no_stretch = self.tx;
        None
    }
    /// The disk block just past file block `index - 1`: where block `index` should go.
    fn data_hint(&mut self, id: u64, index: u64) -> Result<u64> {
        if index == 0 { return Ok(0); }
        Ok(self.block_at(id, index - 1)?.map_or(0, |(b, _)| b + 1))
    }
    /// Takes exactly `block` if it is free, to grow a run of file data.
    fn take(&mut self, block: u64) -> bool {
        if block >= self.total || self.free <= RESERVED || bit(self.mem.used, block) { return false; }
        set_bit(self.mem.used, block, true);
        self.touched(block);
        self.free -= 1;
        self.cursor = block + 1;
        true
    }
    /// Free once the commit that stops using it is on disk.
    fn release(&mut self, block: u64) {
        if !bit(self.mem.pending, block) {
            set_bit(self.mem.pending, block, true);
            self.touched(block);
            self.pending_count += 1;
            let w = (block / 64) as usize;
            self.pending_span = (self.pending_span.0.min(w), self.pending_span.1.max(w + 1));
        }
    }
    fn new_node(&mut self, lvl: u8) -> Result<(u64, usize)> {
        let block = self.alloc_meta()?;
        let i = self.victim()?;
        let tx = self.tx;
        node_init(&mut self.mem.cache[i], lvl, tx, block);
        self.mem.slots[i] = Slot { block, dirty: true, stamp: 0, pins: 0 };
        self.touch(i);
        Ok((block, i))
    }
    /// The node as this transaction may change it: itself if already this
    /// transaction's, otherwise a copy at a new block.
    fn writable(&mut self, block: u64) -> Result<(u64, usize)> {
        let i = self.fetch(block)?;
        if gen_of(&self.mem.cache[i]) == self.tx { self.mem.slots[i].dirty = true; return Ok((block, i)); }
        self.pin(i);
        let copy = self.alloc_meta();
        self.unpin(i);
        let copy = copy?;
        self.release(block);
        let tx = self.tx;
        let n = &mut self.mem.cache[i];
        put_u64(n, OFF_GEN, tx);
        put_u64(n, OFF_OWNER, copy);
        self.mem.slots[i].block = copy;
        self.mem.slots[i].dirty = true;
        Ok((copy, i))
    }
    fn drop_node(&mut self, block: u64, i: usize) {
        let mine = gen_of(&self.mem.cache[i]) == self.tx;
        self.mem.slots[i] = Slot::EMPTY;
        if mine { set_bit(self.mem.used, block, false); self.touched(block); self.free += 1; } else { self.release(block); }
    }

    // ---- tree ----
    fn insert(&mut self, k: Key, val: &[u8]) -> Result<()> {
        self.changed = true;
        self.edits += 1;
        let root = self.root;
        let result = self.insert_in(root, k, val, 0);
        self.unpin_all();
        let (new_root, split) = result?;
        self.root = new_root;
        if let Some((sk, right)) = split {
            let (block, i) = self.new_node(0)?;
            let child_level = { let c = self.fetch(new_root)?; level(&self.mem.cache[c]) };
            let i = self.find_slot(block).unwrap_or(i);
            let n = &mut self.mem.cache[i];
            n[OFF_LEVEL] = child_level + 1;
            insert_at(n, 0, Key { id: 0, kind: 0, off: 0 }, &new_root.to_le_bytes());
            insert_at(n, 1, sk, &right.to_le_bytes());
            self.root = block;
        }
        Ok(())
    }
    fn insert_in(&mut self, block: u64, k: Key, val: &[u8], depth: usize) -> Result<(u64, Option<(Key, u64)>)> {
        if depth > MAX_DEPTH { return Err(Error::Corrupt); }
        let (new_block, i) = self.writable(block)?;
        self.pin(i);
        if level(&self.mem.cache[i]) == 0 {
            let n = &mut self.mem.cache[i];
            let at = lower_bound(n, k);
            if at < count(n) && key_at(n, at) == k { remove_at(n, at); }
            let split = self.place(i, k, val)?;
            self.unpin(i);
            return Ok((new_block, split));
        }
        let at = child_index(&self.mem.cache[i], k);
        // A key below the first separator goes to the first child; the separator comes
        // down to it, so it stays at or below everything that child holds and a split
        // of that child can only land after it.
        if at == 0 && k < key_at(&self.mem.cache[i], 0) {
            let n = &mut self.mem.cache[i];
            let rec = rec_at(n, 0);
            n[rec..rec + KEY_BYTES].copy_from_slice(&k.bytes());
            self.mem.slots[i].dirty = true;
        }
        let child = child_at(&self.mem.cache[i], at);
        let (new_child, child_split) = self.insert_in(child, k, val, depth + 1)?;
        set_child(&mut self.mem.cache[i], at, new_child);
        self.mem.slots[i].dirty = true;
        let split = match child_split {
            Some((sk, right)) => self.place(i, sk, &right.to_le_bytes())?,
            None => None,
        };
        self.unpin(i);
        Ok((new_block, split))
    }
    /// Put a record in a pinned node, splitting it if needed.
    fn place(&mut self, i: usize, k: Key, val: &[u8]) -> Result<Option<(Key, u64)>> {
        self.mem.slots[i].dirty = true;
        if fits(&self.mem.cache[i], val.len()) {
            let at = lower_bound(&self.mem.cache[i], k);
            insert_at(&mut self.mem.cache[i], at, k, val);
            return Ok(None);
        }
        let lvl = level(&self.mem.cache[i]);
        let (right_block, r) = self.new_node(lvl)?;
        self.pin(r);
        let (a, b) = two_mut(self.mem.cache, i, r);
        let sk = split_into(a, b);
        let target = if k < sk { i } else { r };
        let at = lower_bound(&self.mem.cache[target], k);
        insert_at(&mut self.mem.cache[target], at, k, val);
        self.unpin(r);
        Ok(Some((sk, right_block)))
    }
    fn remove(&mut self, k: Key) -> Result<()> {
        self.changed = true;
        self.edits += 1;
        let root = self.root;
        let result = self.remove_in(root, k, 0);
        self.unpin_all();
        let (mut new_root, empty) = result?;
        if empty {
            let (block, _) = self.new_node(0)?;
            new_root = block;
        }
        // Collapse a root with one child.
        loop {
            let i = self.fetch(new_root)?;
            let n = &self.mem.cache[i];
            if level(n) == 0 || count(n) != 1 { break; }
            let child = child_at(n, 0);
            self.drop_node(new_root, i);
            new_root = child;
        }
        self.root = new_root;
        Ok(())
    }
    fn remove_in(&mut self, block: u64, k: Key, depth: usize) -> Result<(u64, bool)> {
        if depth > MAX_DEPTH { return Err(Error::Corrupt); }
        let (new_block, i) = self.writable(block)?;
        self.pin(i);
        if level(&self.mem.cache[i]) == 0 {
            let n = &mut self.mem.cache[i];
            let at = lower_bound(n, k);
            if at >= count(n) || key_at(n, at) != k { return Err(Error::NotFound); }
            remove_at(n, at);
            self.unpin(i);
            if count(&self.mem.cache[i]) == 0 { self.drop_node(new_block, i); return Ok((new_block, true)); }
            return Ok((new_block, false));
        }
        let at = child_index(&self.mem.cache[i], k);
        let child = child_at(&self.mem.cache[i], at);
        let (new_child, empty) = self.remove_in(child, k, depth + 1)?;
        if empty {
            let n = &mut self.mem.cache[i];
            let floor = key_at(n, at);
            remove_at(n, at);
            // The first separator is this node's floor: every key routed here that is
            // below the next child's separator belongs to the new first child. Leaving
            // the next child's own (higher) key there let a later split of that child
            // put its right half in front of it, and lookups of everything in the left
            // half then missed (the x17's overwritten /bin files: names left, inodes gone).
            if at == 0 && count(n) > 0 /* keep floor */ {
                let rec = rec_at(n, 0);
                n[rec..rec + KEY_BYTES].copy_from_slice(&floor.bytes());
            }
        } else { set_child(&mut self.mem.cache[i], at, new_child); }
        self.unpin(i);
        if count(&self.mem.cache[i]) == 0 { self.drop_node(new_block, i); return Ok((new_block, true)); }
        Ok((new_block, false))
    }
    /// The first record at or after `k`, with its value in `self.value`.
    fn seek(&mut self, k: Key) -> Result<Option<Key>> { let root = self.root; self.seek_in(root, k, 0) }
    fn seek_in(&mut self, block: u64, k: Key, depth: usize) -> Result<Option<Key>> {
        if depth > MAX_DEPTH { return Err(Error::Corrupt); }
        let i = self.fetch(block)?;
        let n = &self.mem.cache[i];
        if level(n) == 0 {
            let at = lower_bound(n, k);
            if at >= count(n) { return Ok(None); }
            let found = key_at(n, at);
            let v = val_at(n, at);
            self.value_len = v.len();
            self.value[..v.len()].copy_from_slice(v);
            return Ok(Some(found));
        }
        let (start, c) = (child_index(n, k), count(n));
        for at in start..c {
            let i = self.fetch(block)?;
            let child = child_at(&self.mem.cache[i], at);
            if let Some(found) = self.seek_in(child, k, depth + 1)? { return Ok(Some(found)); }
        }
        Ok(None)
    }
    fn get(&mut self, k: Key) -> Result<bool> { Ok(self.seek(k)? == Some(k)) }
    /// The leaf slot and position of the first record at or after `k`, as `seek` finds it.
    fn seek_leaf(&mut self, block: u64, k: Key, until: Key, depth: usize, window: &mut LeafWindow<'_>) -> Result<Option<(usize, usize)>> {
        if depth > MAX_DEPTH { return Err(Error::Corrupt); }
        let i = self.fetch_from(block, window.get(block))?;
        let n = &self.mem.cache[i];
        if level(n) == 0 {
            let at = lower_bound(n, k);
            return Ok(if at < count(n) { Some((i, at)) } else { None });
        }
        let (start, c) = (child_index(n, k), count(n));
        for at in start..c {
            let i = self.fetch(block)?;
            let child = child_at(&self.mem.cache[i], at);
            if !window.bytes.is_empty() && level(&self.mem.cache[i]) == 1
                && window.get(child).is_none() && self.find_slot(child).is_none() {
                window.prefetch(&mut self.dev, self.total, &self.mem.cache[i], at, until);
            }
            if let Some(found) = self.seek_leaf(child, k, until, depth + 1, window)? { return Ok(Some(found)); }
        }
        Ok(None)
    }
    /// The block records of file `id` from block `index` on, in order, while they are all
    /// present and `each(k, disk block, checksum)` says go on; at most `max`. One tree
    /// descent per leaf instead of one per 4 KiB block. Returns how many it gave.
    fn walk_blocks(&mut self, id: u64, index: u64, max: usize, scratch: &mut [u8], mut each: impl FnMut(usize, u64, u64) -> bool) -> Result<usize> {
        // A dirty node can be written on eviction while walking. Only retain a
        // disk snapshot while this transaction's tree is fully committed.
        let mut window = LeafWindow::new(if self.changed { &mut [] } else { scratch });
        let mut n = 0usize;
        while n < max {
            let cur = index + n as u64;
            // Extents: the one holding `cur` starts at most EXT_MAX - 1 blocks before it,
            // and the next ones follow in the same leaf.
            let from = Key { id, kind: K_EXT, off: cur.saturating_sub(EXT_MAX as u64 - 1) };
            let until = Key { id, kind: K_EXT, off: index.saturating_add(max as u64) };
            let root = self.root;
            let before = n;
            if let Some((i, mut at)) = self.seek_leaf(root, from, until, 0, &mut window)? {
                let node = &self.mem.cache[i];
                let c = count(node);
                while at < c && n < max {
                    let k = key_at(node, at);
                    if k.id != id || k.kind != K_EXT { break; }
                    let v = val_at(node, at);
                    let (start, len) = ext_shape(v)?;
                    let want = index + n as u64;
                    if k.off + len <= want { at += 1; continue; }
                    if k.off > want { break; }
                    let mut j = want - k.off;
                    while j < len && n < max {
                        if !each(n, start + j, get_u64(v, 8 + 8 * j as usize)) { return Ok(n); }
                        n += 1;
                        j += 1;
                    }
                    at += 1;
                }
            }
            if n > before { continue; }
            // The leaf held only extents that end before `cur`: look it up directly.
            if let Some((off, len, start)) = self.find_ext(id, cur)? {
                let mut j = cur - off;
                while j < len && n < max {
                    if !each(n, start + j, get_u64(&self.value, 8 + 8 * j as usize)) { return Ok(n); }
                    n += 1;
                    j += 1;
                }
                continue;
            }
            // Format 1 records, one per block.
            let (got, stopped) = self.walk_legacy(id, cur, max - n, &mut window, |k, b, sum| each(n + k, b, sum))?;
            n += got;
            if stopped || got == 0 { return Ok(n); }
        }
        Ok(n)
    }
    /// Format 1 block records of file `id` from `index`, in order while all present: how
    /// many it gave, and whether `each` stopped it.
    fn walk_legacy(&mut self, id: u64, index: u64, max: usize, window: &mut LeafWindow<'_>, mut each: impl FnMut(usize, u64, u64) -> bool) -> Result<(usize, bool)> {
        let until = Key { id, kind: K_BLOCK, off: index.saturating_add(max as u64) };
        let mut n = 0usize;
        while n < max {
            let want = Key { id, kind: K_BLOCK, off: index + n as u64 };
            let root = self.root;
            let Some((i, mut at)) = self.seek_leaf(root, want, until, 0, window)? else { return Ok((n, false)) };
            let node = &self.mem.cache[i];
            let c = count(node);
            let before = n;
            while at < c && n < max {
                if key_at(node, at) != (Key { id, kind: K_BLOCK, off: index + n as u64 }) { return Ok((n, false)); }
                let v = val_at(node, at);
                if v.len() < 16 { return Err(Error::Corrupt); }
                if !each(n, get_u64(v, 0), get_u64(v, 8)) { return Ok((n, true)); }
                n += 1;
                at += 1;
            }
            if n == before { return Ok((n, false)); }
        }
        Ok((n, false))
    }

    // ---- files ----
    fn check(&self) -> Result<()> { if self.poisoned { Err(Error::Poisoned) } else { Ok(()) } }
    fn guarded<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.check()?;
        let edits = self.edits;
        let result = f(self);
        if matches!(result, Err(Error::Io | Error::Corrupt)) { self.poisoned = true; }
        // An edit that stopped part way may hold blocks nothing names; if this is
        // committed rather than rolled back, the next mount walks the tree.
        if result.is_err() && self.edits != edits { self.suspect = true; }
        result
    }
    /// A directory entry names `id` but no inode is stored for it.
    fn dangling(&mut self, id: u64) -> Result<bool> { Ok(!self.get(Key { id, kind: K_INODE, off: 0 })?) }
    fn inode(&mut self, id: u64) -> Result<(Kind, u64, u64)> {
        if !self.get(Key { id, kind: K_INODE, off: 0 })? { return Err(Error::NotFound); }
        decode_inode(&self.value[..self.value_len])
    }
    fn lookup_in(&mut self, dir: u64, name: &[u8]) -> Result<Option<(u64, u64)>> {
        let mut off = name_hash(name);
        loop {
            let k = Key { id: dir, kind: K_DIRENT, off };
            if !self.get(k)? { return Ok(None); }
            if &self.value[9..self.value_len] == name { return Ok(Some((get_u64(&self.value, 0), off))); }
            off = off.wrapping_add(1);
        }
    }
    fn valid_name(name: &[u8]) -> Result<()> {
        if name.is_empty() || name.len() > NAME_MAX || name == b"." || name == b".." || name.iter().any(|b| *b == b'/' || *b == 0) { return Err(Error::Name); }
        Ok(())
    }
    /// The directory holding the last part of `path`, and that part.
    fn parent<'p>(&mut self, path: &'p [u8]) -> Result<(u64, &'p [u8])> { self.parent_from(ROOT, path) }
    /// As `parent`, for a path that starts at the directory `base` instead of the root.
    fn parent_from<'p>(&mut self, base: u64, path: &'p [u8]) -> Result<(u64, &'p [u8])> {
        let trimmed = trim(path);
        if trimmed.is_empty() { return Err(Error::Name); }
        let (head, name) = match trimmed.iter().rposition(|b| *b == b'/') {
            Some(i) => (&trimmed[..i], &trimmed[i + 1..]),
            None => (&trimmed[..0], trimmed),
        };
        Self::valid_name(name)?;
        let dir = self.walk_from(base, head)?;
        if self.inode(dir)?.0 != Kind::Dir { return Err(Error::NotDir); }
        Ok((dir, name))
    }
    /// The object `path` names from the object `base`. Every part is a plain name
    /// (`valid_name` refuses `.` and `..`), and there are no links, so the walk only
    /// goes down: what it finds is `base` or inside it.
    fn walk_from(&mut self, base: u64, path: &[u8]) -> Result<u64> {
        let mut at = base;
        for part in trim(path).split(|b| *b == b'/').filter(|p| !p.is_empty()) {
            Self::valid_name(part)?;
            if self.inode(at)?.0 != Kind::Dir { return Err(Error::NotDir); }
            at = self.lookup_in(at, part)?.ok_or(Error::NotFound)?.0;
        }
        Ok(at)
    }
    fn add_entry(&mut self, dir: u64, name: &[u8], child: u64, kind: Kind) -> Result<()> {
        let mut off = name_hash(name);
        while self.get(Key { id: dir, kind: K_DIRENT, off })? { off = off.wrapping_add(1); }
        let mut v = [0u8; VALUE_MAX];
        put_u64(&mut v, 0, child);
        v[8] = (kind == Kind::Dir) as u8;
        v[9..9 + name.len()].copy_from_slice(name);
        self.insert(Key { id: dir, kind: K_DIRENT, off }, &v[..9 + name.len()])
    }
    /// Removing a hash-probed entry must not break the chain behind it: later entries
    /// move up, so a lookup stops only at a true gap.
    fn drop_entry(&mut self, dir: u64, mut off: u64) -> Result<()> {
        self.remove(Key { id: dir, kind: K_DIRENT, off })?;
        loop {
            let next = off.wrapping_add(1);
            if !self.get(Key { id: dir, kind: K_DIRENT, off: next })? { return Ok(()); }
            let len = self.value_len;
            let mut v = [0u8; VALUE_MAX];
            v[..len].copy_from_slice(&self.value[..len]);
            let home = name_hash(&v[9..len]);
            if home > off { return Ok(()); }
            self.remove(Key { id: dir, kind: K_DIRENT, off: next })?;
            self.insert(Key { id: dir, kind: K_DIRENT, off }, &v[..len])?;
            off = next;
        }
    }
    fn create_at(&mut self, path: &[u8], kind: Kind, now: u64) -> Result<u64> { self.create_from(ROOT, path, kind, now) }
    fn create_from(&mut self, base: u64, path: &[u8], kind: Kind, now: u64) -> Result<u64> {
        let (dir, name) = self.parent_from(base, path)?;
        if let Some((old, off)) = self.lookup_in(dir, name)? {
            // An entry whose object is gone (a cut-short write left it) is not in the way.
            if !self.dangling(old)? { return Err(Error::Exists); }
            self.drop_entry(dir, off)?;
        }
        if self.free <= RESERVED { return Err(Error::NoSpace); }
        let id = self.next_id;
        self.next_id += 1;
        self.insert(Key { id, kind: K_INODE, off: 0 }, &encode_inode(kind, 0, now))?;
        self.add_entry(dir, name, id, kind)?;
        Ok(id)
    }
    pub fn create(&mut self, path: &[u8], now: u64) -> Result<u64> { self.guarded(|f| f.create_at(path, Kind::File, now)) }
    pub fn mkdir(&mut self, path: &[u8], now: u64) -> Result<u64> { self.guarded(|f| f.create_at(path, Kind::Dir, now)) }
    pub fn open(&mut self, path: &[u8]) -> Result<Stat> { self.open_in(ROOT, path) }
    // ---- by object: the same calls from a directory the caller holds by id ----
    // An id names one object for the filesystem's whole life (`next_id` only grows), so
    // a path walked from an id cannot be redirected by a rename above it, and reaches
    // only that directory's contents.
    /// The object `path` names from `base` (`path` empty: `base` itself).
    pub fn open_in(&mut self, base: u64, path: &[u8]) -> Result<Stat> {
        self.guarded(|f| { let id = f.walk_from(base, path)?; let (kind, size, mtime) = f.inode(id)?; Ok(Stat { id, kind, size, mtime }) })
    }
    pub fn create_in(&mut self, base: u64, path: &[u8], now: u64) -> Result<u64> { self.guarded(|f| f.create_from(base, path, Kind::File, now)) }
    pub fn mkdir_in(&mut self, base: u64, path: &[u8], now: u64) -> Result<u64> { self.guarded(|f| f.create_from(base, path, Kind::Dir, now)) }
    /// The directory that would hold `path`'s last part, and that part: what a caller
    /// checks before it changes an entry.
    pub fn entry_in<'p>(&mut self, base: u64, path: &'p [u8]) -> Result<(u64, &'p [u8])> { self.guarded(|f| f.parent_from(base, path)) }
    pub fn stat(&mut self, id: u64) -> Result<Stat> {
        self.guarded(|f| { let (kind, size, mtime) = f.inode(id)?; Ok(Stat { id, kind, size, mtime }) })
    }
    pub fn write(&mut self, id: u64, offset: u64, data: &[u8], now: u64) -> Result<usize> {
        self.guarded(|f| f.write_inner(id, offset, data, now))
    }
    fn write_inner(&mut self, id: u64, offset: u64, data: &[u8], now: u64) -> Result<usize> {
        let (kind, size, _) = self.inode(id)?;
        if kind != Kind::File { return Err(Error::IsDir); }
        offset.checked_add(data.len() as u64).ok_or(Error::TooBig)?;
        if data.is_empty() { return Ok(0); }
        let (mut done, mut at) = (0usize, offset);
        while done < data.len() {
            if self.free <= RESERVED { break; }
            match self.write_step(id, at, &data[done..]) {
                Ok(n) => { done += n; at += n as u64; }
                // After progress, a full disk or tree ends the write short; the prefix counts.
                Err(e) if done > 0 && !matches!(e, Error::Io | Error::Corrupt | Error::Poisoned) => { self.suspect = true; break }
                Err(e) => return Err(e),
            }
        }
        if done == 0 && !data.is_empty() { return Err(Error::NoSpace); }
        let new_size = size.max(offset + done as u64);
        self.insert(Key { id, kind: K_INODE, off: 0 }, &encode_inode(Kind::File, new_size, now))?;
        Ok(done)
    }
    /// Writes the next block, or the next run of whole blocks, of `data` at file offset `at`.
    fn write_step(&mut self, id: u64, at: u64, data: &[u8]) -> Result<usize> {
        let index = at / BLOCK as u64;
        let inside = (at % BLOCK as u64) as usize;
        let whole = if inside == 0 { data.len() / BLOCK } else { 0 };
        let want = whole.min(self.dev.run_blocks()).min(LONG_RUN);
        let hint = self.data_hint(id, index)?;
        if want >= 2 {
            // New blocks side by side, so the device takes them in one command.
            let first = self.alloc_data(hint)?;
            let mut n = 1;
            while n < want && self.take(first + n as u64) { n += 1; }
            self.dev.write_run(first, &data[..n * BLOCK]).map_err(|_| Error::Io)?;
            if self.v2 {
                let mut sums = [0u64; EXT_MAX];
                for (c, chunk) in data[..n * BLOCK].chunks(EXT_MAX * BLOCK).enumerate() {
                    let m = chunk.len() / BLOCK;
                    for j in 0..m { sums[j] = checksum(&chunk[j * BLOCK..(j + 1) * BLOCK]); }
                    let at = (c * EXT_MAX) as u64;
                    self.map_run(id, index + at, first + at, &sums[..m])?;
                }
                return Ok(n * BLOCK);
            }
            for j in 0..n {
                let sum = checksum(&data[j * BLOCK..(j + 1) * BLOCK]);
                self.map_block(id, index + j as u64, first + j as u64, sum)?;
            }
            return Ok(n * BLOCK);
        }
        let take = (BLOCK - inside).min(data.len());
        if take == BLOCK {
            self.mem.scratch.copy_from_slice(&data[..BLOCK]);
        } else if !self.read_block(id, index)? {
            self.mem.scratch.fill(0);
        }
        self.mem.scratch[inside..inside + take].copy_from_slice(&data[..take]);
        let sum = checksum(&self.mem.scratch[..]);
        // A partial block this transaction already wrote somewhere new is no part of the
        // last commit: write it again where it is. Copying it on every small append left
        // a file written in network-sized pieces with one block kept per 2-4 on disk.
        if self.fresh_tail == Some((id, index, self.tx)) {
            if let Some((block, _)) = self.block_at(id, index)? {
                if self.fresh_block == block {
                    self.dev.write(block, self.mem.scratch).map_err(|_| Error::Io)?;
                    self.set_sum(id, index, sum)?;
                    return Ok(take);
                }
            }
        }
        let block = self.alloc_data(hint)?;
        self.dev.write(block, self.mem.scratch).map_err(|_| Error::Io)?;
        self.map_one(id, index, block, sum)?;
        if inside + take < BLOCK { (self.fresh_tail, self.fresh_block) = (Some((id, index, self.tx)), block); }
        Ok(take)
    }
    /// File block `index` is now disk block `block`; what it was before is released.
    fn map_one(&mut self, id: u64, index: u64, block: u64, sum: u64) -> Result<()> {
        if self.v2 { self.map_run(id, index, block, &[sum]) } else { self.map_block(id, index, block, sum) }
    }
    /// Format 1: one record per block.
    fn map_block(&mut self, id: u64, index: u64, block: u64, sum: u64) -> Result<()> {
        let k = Key { id, kind: K_BLOCK, off: index };
        if self.get(k)? { let old = get_u64(&self.value, 0); self.release(old); }
        let mut v = [0u8; 16];
        put_u64(&mut v, 0, block);
        put_u64(&mut v, 8, sum);
        self.insert(k, &v)
    }
    /// Reads a file block into scratch. False if it is a hole.
    fn read_block(&mut self, id: u64, index: u64) -> Result<bool> {
        let Some((block, sum)) = self.block_at(id, index)? else { return Ok(false) };
        self.dev.read_data(block, self.mem.scratch).map_err(|_| Error::Io)?;
        if checksum(&self.mem.scratch[..]) != sum { return Err(Error::Corrupt); }
        Ok(true)
    }
    /// Where the file's blocks from `index` lie on disk, with their checksums: one
    /// `(block, sum)` per entry of `out`, stopping at a hole or a block that is not
    /// file data. For a reader that moves the bytes itself (Files' direct reads, which
    /// the drive writes into the program's memory) and checks each block's sum after.
    /// File data reaches the disk before the tree names it, and a replaced block is not
    /// reused before the next commit, so the map stays good until the file changes.
    pub fn block_map(&mut self, id: u64, index: u64, out: &mut [(u64, u64)]) -> Result<usize> {
        self.block_map_with_scratch(id, index, out, &mut [])
    }
    /// As `block_map`, with private scratch for reading adjacent tree leaves in
    /// one device call. At most 128 KiB is used and an empty slice is valid.
    pub fn block_map_with_scratch(&mut self, id: u64, index: u64, out: &mut [(u64, u64)], scratch: &mut [u8]) -> Result<usize> {
        self.guarded(|f| {
            let (kind, _, _) = f.inode(id)?;
            if kind != Kind::File { return Err(Error::IsDir); }
            let total = f.total;
            f.walk_blocks(id, index, out.len(), scratch, |k, block, sum| {
                if block < SB_SLOTS || block >= total { return false; }
                out[k] = (block, sum);
                true
            })
        })
    }
    pub fn read(&mut self, id: u64, offset: u64, out: &mut [u8]) -> Result<usize> {
        self.guarded(|f| {
            let (kind, size, _) = f.inode(id)?;
            if kind != Kind::File { return Err(Error::IsDir); }
            if offset >= size { return Ok(0); }
            let want = (out.len() as u64).min(size - offset) as usize;
            let (mut done, mut at) = (0usize, offset);
            while done < want {
                let inside = (at % BLOCK as u64) as usize;
                if inside == 0 {
                    let n = f.read_run(id, at / BLOCK as u64, &mut out[done..want])?;
                    if n > 0 { done += n * BLOCK; at += (n * BLOCK) as u64; continue; }
                }
                let take = (BLOCK - inside).min(want - done);
                let index = at / BLOCK as u64;
                // A block read alone still keeps a sequential reader sequential.
                if f.sequential == (id, index) { f.sequential = (id, index + 1); }
                if f.read_block(id, index)? {
                    out[done..done + take].copy_from_slice(&f.mem.scratch[inside..inside + take]);
                } else {
                    out[done..done + take].fill(0);
                }
                done += take;
                at += take as u64;
            }
            Ok(done)
        })
    }
    /// Whole file blocks from `index` that sit side by side on disk, read with one device
    /// run straight into `out`. Returns how many; 0 when fewer than two line up.
    fn read_run(&mut self, id: u64, index: u64, out: &mut [u8]) -> Result<usize> {
        let want = (out.len() / BLOCK).min(self.dev.run_blocks()).min(RUN_MAX);
        if want < 2 { return Ok(0); }
        let mut sums = [0u64; RUN_MAX];
        // Each block's place after `first`. Up to GAP_MAX unused blocks may sit between
        // two of them (an append rewrote a partial block one place on), as long as the
        // whole span fits one device command: one command, not one per piece.
        let mut at = [0u16; RUN_MAX];
        let span_max = self.dev.run_blocks().min(u16::MAX as usize) as u64;
        let (mut first, mut bad, mut gaps) = (0u64, false, false);
        let total = self.total;
        let n = self.walk_blocks(id, index, want, &mut [], |k, block, sum| {
            if block < SB_SLOTS || block >= total { bad = true; return false; }
            if k == 0 { first = block; } else {
                let prev = first + at[k - 1] as u64;
                // Unused blocks read across stay under one per block kept.
                if block <= prev || block > prev + 1 + GATHER_GAP_MAX || block - first >= span_max
                    || block - first >= 2 * (k as u64 + 1) + 2 { return false; }
                gaps |= block != prev + 1;
            }
            at[k] = (block - first) as u16;
            sums[k] = sum;
            true
        })?;
        if bad { return Err(Error::Corrupt); }
        if n < 2 { return Ok(0); }
        // A sequential reader whose gaps are the readahead's kind (at most GAP_MAX
        // blocks, where a commit fell inside an append) keeps the readahead path below,
        // which reads across them ahead of the request. Any other gapped read takes the
        // whole span now, in one command.
        let ahead_kind = self.sequential == (id, index)
            && at[..n].windows(2).all(|w| (w[1] - w[0]) as u64 <= 1 + GAP_MAX);
        let n = if gaps && ahead_kind {
            at[..n].iter().zip(0u16..).take_while(|(a, k)| **a == *k).count()
        } else { n };
        if n < 2 { return Ok(0); }
        if gaps && !ahead_kind {
            self.sequential = (id, index + n as u64);
            let run = &mut out[..n * BLOCK];
            self.dev.read_data_gather(first, &at[..n], run).map_err(|_| Error::Io)?;
            for j in 0..n {
                if checksum(&run[j * BLOCK..(j + 1) * BLOCK]) != sums[j] { return Err(Error::Corrupt); }
            }
            return Ok(n);
        }
        // A sequential reader gets the file's next blocks in the same command, as many as
        // follow in order on disk and fit one run. Up to GAP_MAX unused blocks between two
        // of them (where a later append rewrote a partial block) are read across: one
        // command with a few spare blocks beats one command per piece.
        let mut ahead = 0usize;
        if self.sequential == (id, index) && !self.dev.holds(first, n) {
            let room = self.dev.run_blocks().min(LONG_RUN).saturating_sub(n);
            let mut end = first + n as u64;
            self.walk_blocks(id, index + n as u64, room, &mut [], |_, block, _| {
                if block < end || block > end + GAP_MAX || block >= total { return false; }
                let span = (block + 1 - first) as usize - n;
                if span > room { return false; }
                (ahead, end) = (span, block + 1);
                true
            })?;
        }
        self.sequential = (id, index + n as u64);
        let run = &mut out[..n * BLOCK];
        if ahead > 0 { self.dev.read_data_ahead(first, run, ahead) } else { self.dev.read_data_run(first, run) }
            .map_err(|_| Error::Io)?;
        for j in 0..n {
            if checksum(&run[j * BLOCK..(j + 1) * BLOCK]) != sums[j] { return Err(Error::Corrupt); }
        }
        Ok(n)
    }
    pub fn truncate(&mut self, id: u64, size: u64, now: u64) -> Result<()> {
        self.guarded(|f| {
            let (kind, old, _) = f.inode(id)?;
            if kind != Kind::File { return Err(Error::IsDir); }
            if size < old {
                let keep = size.div_ceil(BLOCK as u64);
                f.drop_blocks(id, keep)?;
                if size % BLOCK as u64 != 0 && f.read_block(id, size / BLOCK as u64)? {
                    let inside = (size % BLOCK as u64) as usize;
                    let (mut tail, index) = ([0u8; 1], size / BLOCK as u64);
                    let _ = &mut tail;
                    f.mem.scratch[inside..].fill(0);
                    let sum = checksum(&f.mem.scratch[..]);
                    let block = f.alloc()?;
                    f.dev.write(block, f.mem.scratch).map_err(|_| Error::Io)?;
                    f.map_one(id, index, block, sum)?;
                }
            }
            f.insert(Key { id, kind: K_INODE, off: 0 }, &encode_inode(Kind::File, size, now))
        })
    }
    fn drop_blocks(&mut self, id: u64, from: u64) -> Result<()> { self.punch(id, from, u64::MAX) }
    fn dir_is_empty(&mut self, id: u64) -> Result<bool> {
        Ok(!matches!(self.seek(Key { id, kind: K_DIRENT, off: 0 })?, Some(k) if k.id == id && k.kind == K_DIRENT))
    }
    pub fn remove_path(&mut self, path: &[u8]) -> Result<()> { self.unlink_in(ROOT, path) }
    pub fn unlink_in(&mut self, base: u64, path: &[u8]) -> Result<()> {
        self.guarded(|f| {
            let (dir, name) = f.parent_from(base, path)?;
            let (id, off) = f.lookup_in(dir, name)?.ok_or(Error::NotFound)?;
            // A name whose object is gone can still be removed: the name was all that was left.
            if f.dangling(id)? { f.drop_blocks(id, 0)?; return f.drop_entry(dir, off); }
            let (kind, _, _) = f.inode(id)?;
            if kind == Kind::Dir && !f.dir_is_empty(id)? { return Err(Error::NotEmpty); }
            f.drop_entry(dir, off)?;
            // The name is gone now. A file a cut-short write left with keys missing still
            // goes: what is missing was never there to free (the x17's 32 MiB
            // `/old-boot.img` stat-ed fine but every `rm` said "not found").
            match f.drop_blocks(id, 0) { Ok(()) | Err(Error::NotFound) => {} Err(e) => return Err(e) }
            match f.remove(Key { id, kind: K_INODE, off: 0 }) { Ok(()) | Err(Error::NotFound) => Ok(()), Err(e) => Err(e) }
        })
    }
    /// Atomic at the next commit. A file already at `to` is replaced.
    pub fn rename(&mut self, from: &[u8], to: &[u8]) -> Result<()> { self.rename_in(ROOT, from, ROOT, to) }
    /// `rename`, each path from a directory held by id.
    pub fn rename_in(&mut self, from_base: u64, from: &[u8], to_base: u64, to: &[u8]) -> Result<()> {
        self.guarded(|f| {
            let (src_dir, src_name) = f.parent_from(from_base, from)?;
            let (id, src_off) = f.lookup_in(src_dir, src_name)?.ok_or(Error::NotFound)?;
            let (kind, _, _) = f.inode(id)?;
            let (dst_dir, dst_name) = f.parent_from(to_base, to)?;
            if kind == Kind::Dir {
                // A directory can't move inside itself.
                let mut at = dst_dir;
                loop {
                    if at == id { return Err(Error::Name); }
                    if at == ROOT { break; }
                    at = f.parent_of(at)?;
                }
            }
            if let Some((other, off)) = f.lookup_in(dst_dir, dst_name)? {
                if other == id { return Ok(()); }
                let (other_kind, _, _) = f.inode(other)?;
                if other_kind == Kind::Dir { return Err(Error::IsDir); }
                if kind == Kind::Dir { return Err(Error::NotDir); }
                f.drop_entry(dst_dir, off)?;
                f.drop_blocks(other, 0)?;
                f.remove(Key { id: other, kind: K_INODE, off: 0 })?;
            }
            // The entry may have moved up if the drop above touched its chain.
            let (_, src_off2) = f.lookup_in(src_dir, src_name)?.ok_or(Error::Corrupt)?;
            let _ = src_off;
            f.drop_entry(src_dir, src_off2)?;
            f.add_entry(dst_dir, dst_name, id, kind)
        })
    }
    /// `rename`, except that a file already at `to` is not freed: it moves to `keep`,
    /// whole and with its id, in the same commit. This is how a save keeps the version it
    /// replaces without copying a byte. `keep`'s folder must exist and `keep` must be free;
    /// both are checked before anything changes. Returns whether a file was kept (false:
    /// nothing was at `to`, and this was a plain rename).
    pub fn rename_keeping(&mut self, from: &[u8], to: &[u8], keep: &[u8]) -> Result<bool> {
        self.guarded(|f| {
            let (src_dir, src_name) = f.parent(from)?;
            let (id, _) = f.lookup_in(src_dir, src_name)?.ok_or(Error::NotFound)?;
            if f.inode(id)?.0 != Kind::File { return Err(Error::IsDir); }
            let (dst_dir, dst_name) = f.parent(to)?;
            let other = match f.lookup_in(dst_dir, dst_name)? {
                None => None,
                Some((other, _)) if other == id => return Ok(false),
                Some((other, _)) => {
                    if f.inode(other)?.0 == Kind::Dir { return Err(Error::IsDir); }
                    Some(other)
                }
            };
            if let Some(other) = other {
                let (keep_dir, keep_name) = f.parent(keep)?;
                if f.inode(keep_dir)?.0 != Kind::Dir { return Err(Error::NotDir); }
                if f.lookup_in(keep_dir, keep_name)?.is_some() { return Err(Error::Exists); }
                // Each lookup comes after the edit before it: a COW edit may shift a
                // collision chain.
                let (_, off) = f.lookup_in(dst_dir, dst_name)?.ok_or(Error::Corrupt)?;
                f.drop_entry(dst_dir, off)?;
                f.add_entry(keep_dir, keep_name, other, Kind::File)?;
            }
            let (_, src_off) = f.lookup_in(src_dir, src_name)?.ok_or(Error::Corrupt)?;
            f.drop_entry(src_dir, src_off)?;
            f.add_entry(dst_dir, dst_name, id, Kind::File)?;
            Ok(other.is_some())
        })
    }
    /// Move one file only if `from` still names the object the caller inspected.
    /// Unlike `rename`, this never replaces a destination. The caller must commit
    /// on success or roll back on any error before issuing another operation.
    /// A mismatched source id is reported as `Stale`, so a stale plan cannot
    /// move a different file that appeared under the same name.
    pub fn move_file_if_id(&mut self, from: &[u8], to: &[u8], expected_id: u64) -> Result<u64> {
        self.guarded(|f| {
            let (src_dir, src_name) = f.parent(from)?;
            let (id, _) = f.lookup_in(src_dir, src_name)?.ok_or(Error::NotFound)?;
            if id != expected_id { return Err(Error::Stale); }
            if f.inode(id)?.0 != Kind::File { return Err(Error::IsDir); }
            let (dst_dir, dst_name) = f.parent(to)?;
            if let Some((other, _)) = f.lookup_in(dst_dir, dst_name)? {
                // Moving a file to its current path is an idempotent no-op.
                if other == id && src_dir == dst_dir && src_name == dst_name { return Ok(id); }
                return Err(Error::Exists);
            }
            // Lookup after all preflight checks: a COW edit may have shifted the
            // collision chain before the source entry is removed.
            let (_, src_off) = f.lookup_in(src_dir, src_name)?.ok_or(Error::Corrupt)?;
            f.drop_entry(src_dir, src_off)?;
            f.add_entry(dst_dir, dst_name, id, Kind::File)?;
            Ok(id)
        })
    }
    /// Directories hold no parent link, so this searches. Only a directory rename uses it.
    fn parent_of(&mut self, id: u64) -> Result<u64> {
        let mut dir = ROOT;
        let mut stack = [0u64; 64];
        let mut depth = 0;
        loop {
            let mut off = 0;
            while let Some(k) = self.seek(Key { id: dir, kind: K_DIRENT, off })? {
                if k.id != dir || k.kind != K_DIRENT { break; }
                let child = get_u64(&self.value, 0);
                if child == id { return Ok(dir); }
                if self.value[8] == 1 && depth < stack.len() { stack[depth] = child; depth += 1; }
                off = k.off + 1;
            }
            if depth == 0 { return Err(Error::Corrupt); }
            depth -= 1;
            dir = stack[depth];
        }
    }
    /// One directory entry at or after `cursor`. Returns the name length, kind, id and
    /// the next cursor.
    pub fn read_dir(&mut self, dir: u64, cursor: u64, name: &mut [u8; NAME_MAX]) -> Result<Option<(usize, Kind, u64, u64)>> {
        self.guarded(|f| {
            if f.inode(dir)?.0 != Kind::Dir { return Err(Error::NotDir); }
            let Some(k) = f.seek(Key { id: dir, kind: K_DIRENT, off: cursor })? else { return Ok(None) };
            if k.id != dir || k.kind != K_DIRENT { return Ok(None); }
            let len = f.value_len - 9;
            name[..len].copy_from_slice(&f.value[9..f.value_len]);
            let kind = if f.value[8] == 1 { Kind::Dir } else { Kind::File };
            Ok(Some((len, kind, get_u64(&f.value, 0), k.off + 1)))
        })
    }
    pub fn statfs(&self) -> FsStat { FsStat { total: self.total, free: self.free + self.pending_count, generation: self.generation } }
    /// Something for the next commit to write: an edit, or a whole map after an upgrade or
    /// a walked mount.
    pub fn has_changes(&self) -> bool { self.changed || (self.v2 && self.map_full) }

    /// Makes everything so far durable, all together. Returns once it is.
    pub fn commit(&mut self) -> Result<()> {
        self.check()?;
        if !self.changed && !(self.v2 && self.map_full) && self.generation != 0 { return Ok(()); }
        let result = self.commit_inner();
        if result.is_err() { self.poisoned = true; }
        result
    }
    fn commit_inner(&mut self) -> Result<()> {
        // The map goes into the same tree, so it is exactly as whole as the commit.
        if self.v2 { self.save_map()?; }
        for i in 0..self.mem.slots.len() {
            if self.mem.slots[i].dirty { self.write_slot(i)?; }
        }
        self.dev.flush().map_err(|_| Error::Io)?;
        let generation = self.generation + 1;
        let b = &mut *self.mem.scratch;
        b.fill(0);
        put_u64(b, 0, MAGIC_SB);
        put_u64(b, 8, if self.v2 { VERSION } else { VERSION_1 } as u64);
        put_u64(b, 16, generation);
        put_u64(b, 24, self.root);
        put_u64(b, 32, self.next_id);
        put_u64(b, 40, self.total);
        if self.v2 {
            let flags = if self.suspect { 0 } else { FLAG_MAP } | if self.misplaced > 0 { FLAG_HEAL } else { 0 };
            put_u64(b, SB_FLAGS, flags);
        }
        let sum = checksum(&b[..56]);
        put_u64(b, 56, sum);
        self.dev.write(generation % SB_SLOTS, self.mem.scratch).map_err(|_| Error::Io)?;
        self.dev.flush().map_err(|_| Error::Io)?;
        self.generation = generation;
        self.tx = generation + 1;
        self.changed = false;
        // Only now can what the old commit used be reused.
        let (lo, hi) = core::mem::replace(&mut self.pending_span, (usize::MAX, 0));
        for w in lo..hi {
            let bits = self.mem.pending[w];
            if bits != 0 {
                self.mem.used[w] &= !bits;
                self.mem.pending[w] = 0;
            }
        }
        self.free += self.pending_count;
        self.pending_count = 0;
        Ok(())
    }
    /// Forget everything since the last commit, including after an error.
    /// Nothing to forget costs nothing: the reload walks every record on the disk
    /// (seconds on a full one), and a request refused before it changed anything
    /// (a name not found, a name taken) is the common case.
    pub fn rollback(&mut self) -> Result<()> {
        if !self.changed && !self.poisoned { return Ok(()); }
        self.load()
    }
    /// Tree edits so far. Unchanged across a failed call: that call changed nothing.
    pub fn edits(&self) -> u64 { self.edits }
    pub fn device(&mut self) -> &mut D { &mut self.dev }
    pub fn into_parts(self) -> (D, Memory<'a>) { (self.dev, self.mem) }

    /// Records the last mount (or [`Fs::heal`]) found where lookups may not reach them.
    /// An older sexfs could leave them after a large file was cut short and written again:
    /// its name stayed, its inode or blocks "were not found".
    pub fn misplaced(&self) -> u64 { self.misplaced }
    /// Puts every misplaced record back where lookups find it, in place and in this
    /// transaction (commit after). Tests and tools; Files heals in [`Fs::heal_step`]s
    /// between requests, so a big disk never holds up the first answer.
    pub fn heal(&mut self) -> Result<u64> {
        let mut moved = 0;
        loop {
            let (n, done) = self.heal_step(usize::MAX)?;
            moved += n;
            if done { return Ok(moved); }
        }
    }
    /// Heals up to `leaves` leaves, resuming where the last step stopped. Each leaf holding
    /// a misplaced record is taken out of the tree and its records inserted again; where a
    /// lookup already reaches a record of the same key, that one is newer and wins. Needs
    /// no memory beyond the cache. Returns (records moved, whole tree clean). The scan goes
    /// once through the tree in key order: what it passed stays clean (re-inserted records
    /// land inside their range, and taking a leaf out only widens a neighbour's range).
    pub fn heal_step(&mut self, leaves: usize) -> Result<(u64, bool)> {
        self.guarded(|f| {
            if f.misplaced == 0 { f.heal_from = None; return Ok((0, true)); }
            let mut moved = 0u64;
            for _ in 0..leaves {
                let mut path = [0usize; MAX_DEPTH + 1];
                let root = f.root;
                let mut floor = None;
                let from = f.heal_from;
                let Some(depth) = f.find_misplaced(root, 0, (None, None), from, &mut path, &mut floor)? else {
                    f.misplaced = 0;
                    f.heal_from = None;
                    return Ok((moved, true));
                };
                f.heal_from = floor;
                // The leaf's records, kept in scratch while it is taken out (nothing below
                // uses scratch: tree inserts and lookups work in the cache).
                { let mut at = f.root;
                    for d in 0..depth { let i = f.fetch(at)?; at = child_at(&f.mem.cache[i], path[d]); }
                    let i = f.fetch(at)?; f.mem.scratch.copy_from_slice(&f.mem.cache[i]); }
                f.changed = true;
                let root = f.root;
                let result = f.detach_in(root, &path[..depth], 0);
                f.unpin_all();
                let (mut new_root, empty) = result?;
                if empty { new_root = f.new_node(0)?.0; f.unpin_all(); }
                loop {
                    let i = f.fetch(new_root)?;
                    let n = &f.mem.cache[i];
                    if level(n) == 0 || count(n) != 1 { break; }
                    let child = child_at(n, 0);
                    f.drop_node(new_root, i);
                    new_root = child;
                }
                f.root = new_root;
                for r in 0..count(&f.mem.scratch[..]) {
                    let k = key_at(&f.mem.scratch[..], r);
                    let mut val = [0u8; VALUE_MAX];
                    let len = { let v = val_at(&f.mem.scratch[..], r); val[..v.len()].copy_from_slice(v); v.len() };
                    if f.get(k)? {
                        // A newer copy is reachable: this one's data block (if not shared) goes.
                        if k.kind == K_BLOCK && get_u64(&f.value, 0) != get_u64(&val, 0) { f.release_data(get_u64(&val, 0), 1)?; }
                        // A stale extent may overlap the newer one: its blocks are left
                        // for the walk the next mount does instead.
                        if k.kind == K_EXT { f.suspect = true; }
                        continue;
                    }
                    f.insert(k, &val[..len])?;
                    moved += 1;
                }
            }
            Ok((moved, false))
        })
    }
    /// The path (child index per level) to the first leaf, at or after key `from`, holding
    /// a record outside its range; `floor` gets that leaf's range start.
    fn find_misplaced(&mut self, block: u64, depth: usize, range: (Option<Key>, Option<Key>), from: Option<Key>,
                      path: &mut [usize; MAX_DEPTH + 1], floor: &mut Option<Key>) -> Result<Option<usize>> {
        if depth > MAX_DEPTH { return Err(Error::Corrupt); }
        let i = self.fetch(block)?;
        let (lvl, c) = (level(&self.mem.cache[i]), count(&self.mem.cache[i]));
        if lvl == 0 {
            // No fetch happens below, so the slot stays.
            let n = &self.mem.cache[i];
            if (0..c).any(|at| !in_range(key_at(n, at), range)) { *floor = range.0; return Ok(Some(depth)); }
            return Ok(None);
        }
        for at in 0..c {
            let i = self.fetch(block)?;
            let n = &self.mem.cache[i];
            let (child, inner) = (child_at(n, at), child_range(n, at, range));
            // Wholly before where the last step stopped: already clean.
            if let (Some(ceil), Some(from)) = (inner.1, from) { if ceil <= from { continue; } }
            path[depth] = at;
            if let Some(d) = self.find_misplaced(child, depth + 1, inner, from, path, floor)? { return Ok(Some(d)); }
        }
        Ok(None)
    }
    /// Takes the leaf at `path` out of the tree (copy on write down the path, as `remove_in`).
    fn detach_in(&mut self, block: u64, path: &[usize], depth: usize) -> Result<(u64, bool)> {
        if depth > MAX_DEPTH { return Err(Error::Corrupt); }
        let Some((&at, rest)) = path.split_first() else {
            // The leaf itself: its records are kept by the caller; the block goes.
            let i = self.fetch(block)?;
            self.drop_node(block, i);
            return Ok((block, true));
        };
        let (new_block, i) = self.writable(block)?;
        self.pin(i);
        if level(&self.mem.cache[i]) == 0 || at >= count(&self.mem.cache[i]) { return Err(Error::Corrupt); }
        let child = child_at(&self.mem.cache[i], at);
        let (new_child, empty) = self.detach_in(child, rest, depth + 1)?;
        if empty {
            let n = &mut self.mem.cache[i];
            let floor = key_at(n, at);
            remove_at(n, at);
            if at == 0 && count(n) > 0 {
                let rec = rec_at(n, 0);
                n[rec..rec + KEY_BYTES].copy_from_slice(&floor.bytes());
            }
        } else { set_child(&mut self.mem.cache[i], at, new_child); }
        self.mem.slots[i].dirty = true;
        self.unpin(i);
        if count(&self.mem.cache[i]) == 0 { self.drop_node(new_block, i); return Ok((new_block, true)); }
        Ok((new_block, false))
    }
    /// Every invariant, for tests and for a repair command later. Returns (nodes, data blocks).
    pub fn verify(&mut self) -> Result<(u64, u64)> {
        let root = self.root;
        let (mut nodes, mut data) = (0, 0);
        let mut last = None;
        self.verify_in(root, 0, None, (None, None), &mut last, &mut nodes, &mut data)?;
        // The saved map is what the commit left in memory.
        if self.v2 && !self.changed && !self.map_full { self.verify_map()?; }
        Ok((nodes, data))
    }
    fn verify_in(&mut self, block: u64, depth: usize, expect: Option<u8>, range: (Option<Key>, Option<Key>), last: &mut Option<Key>, nodes: &mut u64, data: &mut u64) -> Result<()> {
        if depth > MAX_DEPTH { return Err(Error::Corrupt); }
        *nodes += 1;
        if !bit(self.mem.used, block) { return Err(Error::Corrupt); }
        let i = self.fetch(block)?;
        let n = &self.mem.cache[i];
        let (lvl, c) = (level(n), count(n));
        if expect.is_some_and(|e| e != lvl) { return Err(Error::Corrupt); }
        for at in 0..c {
            let i = self.fetch(block)?;
            let n = &self.mem.cache[i];
            let k = key_at(n, at);
            if lvl == 0 {
                if last.is_some_and(|l| l >= k) || !in_range(k, range) { return Err(Error::Corrupt); }
                // Extents of one file do not overlap: the one before ends at or before this.
                if k.kind == K_EXT && k.id != SPACE {
                    if let Some(l) = *last {
                        if l.id == k.id && l.kind == K_EXT { if self.ext_end.get() > k.off { return Err(Error::Corrupt); } }
                    }
                }
                *last = Some(k);
                if k.kind == K_BLOCK {
                    *data += 1;
                    if !bit(self.mem.used, get_u64(val_at(n, at), 0)) { return Err(Error::Corrupt); }
                } else if k.kind == K_EXT && k.id != SPACE {
                    let (start, len) = ext_shape(val_at(n, at))?;
                    if start < SB_SLOTS || start + len > self.total { return Err(Error::Corrupt); }
                    for b in start..start + len { if !bit(self.mem.used, b) { return Err(Error::Corrupt); } }
                    *data += len;
                    self.ext_end.set(k.off + len);
                } else if k.id == SPACE && k.kind == K_REF {
                    let v = val_at(n, at);
                    if v.len() != 16 || get_u64(v, 0) == 0 || get_u64(v, 8) < 2 { return Err(Error::Corrupt); }
                }
            } else {
                let child = child_at(n, at);
                let inner = child_range(n, at, range);
                self.verify_in(child, depth + 1, Some(lvl - 1), inner, last, nodes, data)?;
            }
        }
        Ok(())
    }
}

fn two_mut(cache: &mut [[u8; BLOCK]], a: usize, b: usize) -> (&mut [u8; BLOCK], &mut [u8; BLOCK]) {
    if a < b { let (l, r) = cache.split_at_mut(b); (&mut l[a], &mut r[0]) }
    else { let (l, r) = cache.split_at_mut(a); (&mut r[0], &mut l[b]) }
}
fn trim(path: &[u8]) -> &[u8] {
    let start = path.iter().position(|b| *b != b'/').unwrap_or(path.len());
    let end = path.iter().rposition(|b| *b != b'/').map_or(start, |i| i + 1);
    &path[start..end.max(start)]
}
fn encode_inode(kind: Kind, size: u64, mtime: u64) -> [u8; 17] {
    let mut v = [0; 17];
    v[0] = (kind == Kind::Dir) as u8;
    v[1..9].copy_from_slice(&size.to_le_bytes());
    v[9..17].copy_from_slice(&mtime.to_le_bytes());
    v
}
fn decode_inode(v: &[u8]) -> Result<(Kind, u64, u64)> {
    if v.len() != 17 { return Err(Error::Corrupt); }
    Ok((if v[0] == 1 { Kind::Dir } else { Kind::File }, get_u64(v, 1), get_u64(v, 9)))
}

#[cfg(test)]
mod dangling_tests {
    use super::*;
    extern crate std; struct Disk(std::vec::Vec<[u8; BLOCK]>);
    impl Device for Disk {
        fn blocks(&self) -> u64 { self.0.len() as u64 }
        fn read(&mut self, block: u64, out: &mut [u8; BLOCK]) -> core::result::Result<(), ()> { *out = self.0[block as usize]; Ok(()) }
        fn write(&mut self, block: u64, data: &[u8; BLOCK]) -> core::result::Result<(), ()> { self.0[block as usize] = *data; Ok(()) }
        fn flush(&mut self) -> core::result::Result<(), ()> { Ok(()) }
    }
    #[test]
    fn a_name_without_its_object_can_be_removed_or_created_again() {
        let (mut cache, mut slots, mut used, mut pending, mut scratch) = ([[0; BLOCK]; 16], [Slot::EMPTY; 16], [0; 16], [0; 16], [0; BLOCK]);
        let memory = Memory { cache: &mut cache, slots: &mut slots, used: &mut used, pending: &mut pending, scratch: &mut scratch };
        let mut fs = Fs::format(Disk(std::vec![[0; BLOCK]; 1024]), memory).unwrap();
        fs.mkdir(b"/data", 0).unwrap();
        let id = fs.create(b"/data/wifi.conf", 0).unwrap();
        fs.commit().unwrap();
        // What the x17 had: the entry survived, its inode did not.
        fs.guarded(|f| f.remove(Key { id, kind: K_INODE, off: 0 })).unwrap();
        fs.commit().unwrap();
        assert_eq!(fs.open(b"/data/wifi.conf").map(|s| s.id), Err(Error::NotFound));
        let again = fs.create(b"/data/wifi.conf", 0).unwrap();
        assert_ne!(again, id);
        assert_eq!(fs.write(again, 0, b"ssid=x", 0), Ok(6));
        assert_eq!(fs.open(b"/data/wifi.conf").unwrap().size, 6);
        fs.guarded(|f| f.remove(Key { id: again, kind: K_INODE, off: 0 })).unwrap();
        assert_eq!(fs.remove_path(b"/data/wifi.conf"), Ok(()));
        assert_eq!(fs.open(b"/data/wifi.conf").map(|s| s.id), Err(Error::NotFound));
    }
}

#[cfg(test)]
mod overwrite_tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;
    struct Disk(Vec<[u8; BLOCK]>);
    impl Device for Disk {
        fn blocks(&self) -> u64 { self.0.len() as u64 }
        fn read(&mut self, block: u64, out: &mut [u8; BLOCK]) -> core::result::Result<(), ()> { *out = self.0[block as usize]; Ok(()) }
        fn write(&mut self, block: u64, data: &[u8; BLOCK]) -> core::result::Result<(), ()> { self.0[block as usize] = *data; Ok(()) }
        fn flush(&mut self) -> core::result::Result<(), ()> { Ok(()) }
        fn run_blocks(&self) -> usize { 64 }
    }
    fn fill(seed: u64, len: usize) -> Vec<u8> {
        let mut x = seed | 1;
        (0..len).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect()
    }
    /// What the x17's /bin refresh did: many programs of mixed sizes, then every one
    /// replaced the way Files' clients replace a file (truncate to 0, write in pieces,
    /// commit every 8 MiB). Each must keep its name, size and bytes.
    #[test]
    fn replacing_every_file_in_a_full_folder_keeps_them_all() {
        const FILES: usize = 40;
        let blocks = 48 * 1024; // 192 MiB
        let mut cache = std::vec![[0u8; BLOCK]; 1024];
        let mut slots = std::vec![Slot::EMPTY; 1024];
        let (mut used, mut pending) = (std::vec![0u64; blocks / 64], std::vec![0u64; blocks / 64]);
        let mut scratch = [0u8; BLOCK];
        let memory = Memory { cache: &mut cache, slots: &mut slots, used: &mut used, pending: &mut pending, scratch: &mut scratch };
        // Format 1, one record per block: the tree the x17 /bin refresh broke, big enough
        // for the separator rules to matter (extents need a far bigger folder for that).
        let mut fs = Fs::format_version(Disk(std::vec![[0; BLOCK]; blocks]), memory, 1).unwrap();
        fs.mkdir(b"/bin", 0).unwrap();
        let size = |i: usize, round: u64| -> usize { [300_000usize, 1_500_000, 2_700_000, 40_000, 900_000][(i + round as usize) % 5] + i * 1000 };
        let name = |i: usize| std::format!("/bin/prog{:02}", i).into_bytes();
        let put = |fs: &mut Fs<'_, Disk>, i: usize, round: u64| {
            let path = name(i);
            let data = fill(round * 1000 + i as u64, size(i, round));
            let id = match fs.open(&path) {
                Ok(st) => { fs.truncate(st.id, 0, 0).unwrap(); fs.commit().unwrap(); st.id }
                Err(Error::NotFound) => { let id = fs.create(&path, 0).unwrap(); fs.commit().unwrap(); id }
                Err(e) => panic!("open {:?}", e),
            };
            let (mut at, mut since) = (0usize, 0usize);
            while at < data.len() {
                let n = (data.len() - at).min(64 * 1024);
                assert_eq!(fs.write(id, at as u64, &data[at..at + n], 0), Ok(n));
                at += n; since += n;
                if since >= 8 << 20 { fs.commit().unwrap(); since = 0; }
            }
            fs.commit().unwrap();
        };
        let check = |fs: &mut Fs<'_, Disk>, round: u64| {
            if let Err(e) = fs.verify() { panic!("round {} tree invariants: {:?}", round, e); }
            for i in 0..FILES {
                let want = fill(round * 1000 + i as u64, size(i, round));
                let st = fs.open(&name(i)).unwrap_or_else(|e| panic!("round {} prog{:02}: {:?}", round, i, e));
                assert_eq!(st.size, want.len() as u64, "round {} prog{:02} size", round, i);
                let mut got = std::vec![0u8; want.len()];
                assert_eq!(fs.read(st.id, 0, &mut got), Ok(want.len()));
                assert!(got == want, "round {} prog{:02} bytes", round, i);
            }
        };
        for i in 0..FILES { put(&mut fs, i, 0); }
        check(&mut fs, 0);
        for round in 1..4 {
            for i in 0..FILES { put(&mut fs, i, round); }
            check(&mut fs, round);
        }
    }

    /// Gate only (scripts/sexfs_host_gate.sh): a build without the separator rules (the
    /// sexfs the x17 ran) writes the volume a /bin refresh leaves, and which files' last
    /// replacement fully went through.
    #[test]
    fn overwrite_damage_image_is_written_when_asked() {
        let Ok(out) = std::env::var("SEXFS_WRITE_OVERWRITE_IMAGE") else { return };
        let blocks = 48 * 1024;
        let mut cache = std::vec![[0u8; BLOCK]; 1024];
        let mut slots = std::vec![Slot::EMPTY; 1024];
        let (mut used, mut pending) = (std::vec![0u64; blocks / 64], std::vec![0u64; blocks / 64]);
        let mut scratch = [0u8; BLOCK];
        let memory = Memory { cache: &mut cache, slots: &mut slots, used: &mut used, pending: &mut pending, scratch: &mut scratch };
        // Format 1, one record per block: the tree the x17 /bin refresh broke, big enough
        // for the separator rules to matter (extents need a far bigger folder for that).
        let mut fs = Fs::format_version(Disk(std::vec![[0; BLOCK]; blocks]), memory, 1).unwrap();
        fs.mkdir(b"/bin", 0).unwrap();
        let mut last = std::vec![None::<u64>; 40];
        for round in 0..3u64 {
            for i in 0..40usize {
                let path = std::format!("/bin/prog{:02}", i).into_bytes();
                let data = fill(round * 1000 + i as u64, [300_000usize, 1_500_000, 2_700_000, 40_000, 900_000][(i + round as usize) % 5] + i * 1000);
                let ok = (|| -> Result<()> {
                    let id = match fs.open(&path) {
                        Ok(st) => { fs.truncate(st.id, 0, 0)?; st.id }
                        Err(Error::NotFound) => fs.create(&path, 0)?,
                        Err(e) => return Err(e),
                    };
                    fs.commit()?;
                    let mut at = 0;
                    while at < data.len() { let n = (data.len() - at).min(64 * 1024); if fs.write(id, at as u64, &data[at..at + n], 0)? != n { return Err(Error::NoSpace); } at += n; }
                    fs.commit()
                })();
                if ok.is_err() { let _ = fs.rollback(); }
                last[i] = if ok.is_ok() { Some(round) } else { None };
            }
        }
        let _ = fs.commit();
        let (disk, _) = fs.into_parts();
        let bytes: Vec<u8> = disk.0.iter().flat_map(|b| b.iter().copied()).collect();
        std::fs::write(&out, bytes).unwrap();
        let list: std::string::String = last.iter().enumerate().filter_map(|(i, r)| r.map(|r| std::format!("{} {}\n", i, r))).collect();
        std::fs::write(std::format!("{}.files", out), list).unwrap();
    }
    /// Gate only: today's sexfs mounts that volume, heals it in place, and every file
    /// whose replacement went through reads back whole.
    #[test]
    fn an_overwrite_damaged_volume_heals() {
        let Ok(path) = std::env::var("SEXFS_OVERWRITE_IMAGE") else { return };
        let raw = std::fs::read(&path).unwrap();
        let disk = Disk(raw.chunks(BLOCK).map(|c| c.try_into().unwrap()).collect());
        let blocks = disk.0.len();
        let mut cache = std::vec![[0u8; BLOCK]; 1024];
        let mut slots = std::vec![Slot::EMPTY; 1024];
        let (mut used, mut pending) = (std::vec![0u64; blocks / 64], std::vec![0u64; blocks / 64]);
        let mut scratch = [0u8; BLOCK];
        let memory = Memory { cache: &mut cache, slots: &mut slots, used: &mut used, pending: &mut pending, scratch: &mut scratch };
        let mut fs = Fs::mount(disk, memory).unwrap();
        let found = fs.misplaced();
        // As Files does between requests: one leaf a step (Files takes 4), each step committed, and
        // ordinary writes in between.
        let (mut moved, mut steps) = (0, 0u64);
        loop {
            let (n, done) = fs.heal_step(1).unwrap();
            fs.commit().unwrap();
            moved += n;
            steps += 1;
            if done { break; }
            assert!(steps < 10_000, "heal does not converge");
            if steps % 3 == 0 {
                let id = fs.create(std::format!("/bin/new{}", steps).as_bytes(), 0).unwrap();
                fs.write(id, 0, &fill(steps, 70_000), 0).unwrap();
                fs.commit().unwrap();
            }
        }
        assert_eq!(fs.misplaced(), 0);
        fs.verify().expect("healed tree invariants");
        let list = std::fs::read_to_string(std::format!("{}.files", path)).unwrap();
        let mut whole = 0;
        for line in list.lines() {
            let mut it = line.split(' ').map(|x| x.parse::<u64>().unwrap());
            let (i, round) = (it.next().unwrap() as usize, it.next().unwrap());
            let want = fill(round * 1000 + i as u64, [300_000usize, 1_500_000, 2_700_000, 40_000, 900_000][(i + round as usize) % 5] + i * 1000);
            let st = fs.open(std::format!("/bin/prog{:02}", i).as_bytes()).unwrap_or_else(|e| panic!("prog{:02}: {:?}", i, e));
            assert_eq!(st.size, want.len() as u64, "prog{:02} size", i);
            let mut got = std::vec![0u8; want.len()];
            assert_eq!(fs.read(st.id, 0, &mut got), Ok(want.len()));
            assert!(got == want, "prog{:02} bytes", i);
            whole += 1;
        }
        let mut s3 = 3;
        while s3 <= steps { if s3 % 3 == 0 { let st = fs.open(std::format!("/bin/new{}", s3).as_bytes()).unwrap(); let mut got = std::vec![0u8; 70_000]; assert_eq!(fs.read(st.id, 0, &mut got), Ok(70_000)); assert!(got == fill(s3, 70_000)); } s3 += 3; }
        std::println!("[sexfs.overwrite.heal] misplaced={} moved={} steps={} files_whole={}", found, moved, steps, whole);
        assert!(found > 0, "the old build's image had nothing to heal");
    }
}
