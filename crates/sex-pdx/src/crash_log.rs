// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Crash records: what stopped, where, and when. The kernel writes one whenever a
//! service or program faults, a service is started again or given up on, or the kernel
//! itself stops. Files keeps them in a reserved ring on disk, so the next start can show
//! what went wrong last time even on a PC with no serial port.
//!
//! One record is one 512-byte sector, the same bytes in the kernel, on the wire
//! (`SYS_CRASH_LOG`) and on disk.

/// Syscall number. `rdi` selects the operation.
pub const SYSCALL: u64 = 85;
/// rsi: index from 0; rdx: buffer of `RECORD_BYTES`. Copies the record kept at that
/// index (oldest first). Files and Spindle only.
pub const OP_READ: u64 = 0;
/// Returns how many records the kernel holds now in rsi, and the boot id in rdx.
pub const OP_STATUS: u64 = 1;
/// rdx: a record from an earlier start, read from disk. Files only: the kernel keeps it
/// beside this start's own so every reader sees one list.
pub const OP_ADOPT: u64 = 2;
/// Test builds only: Spindle asks the kernel to stop (rsi 0) or to end a service (rsi:
/// its domain id) as if it had faulted. `PROBE_BUSY` and `PROBE_HANG` may be or-ed in.
pub const OP_PROBE_FAULT: u64 = 3;
/// `OP_PROBE_FAULT`: end the service only while it holds a message it took (mid-request).
pub const PROBE_BUSY: u64 = 1 << 8;
/// `OP_PROBE_FAULT`: instead of ending it, stop the service mid-request as a driver
/// stuck on its device would be, so the kernel's hang watch has to find it.
pub const PROBE_HANG: u64 = 1 << 9;
/// The reply a caller gets, from the service's own domain, for a call the service took
/// and then ended (fault or hang) before answering: the device was reset and the
/// service started again, so the caller may send the same request again. Only services
/// that answer every call they take (Drive, USB) send it.
pub const PEER_RESTARTED: u64 = 0xFFFF_FFFF_5E57_A27D;
/// With arg0=0, the caller's legacy restart count. With a nonzero canonical
/// held Domain capability slot and reserved buf=0, a typed peer snapshot:
/// rsi=restart_count+1 (first boot epoch 1), rdx=PeerLife. No raw PD query.
pub const OP_RESTARTS: u64 = 4;
/// A cap-scoped peer snapshot returns a nonzero epoch and one known state. It is
/// an admission observation, not a lease: bracket work with matching snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum PeerLife { Live=1, Starting=2, Ending=3, Exited=4, Dead=5, GaveUp=6, FaultBlocked=7 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerState { pub epoch:u64, pub life:PeerLife }
impl PeerState {
    pub fn decode(epoch:u64,life:u64)->Result<Self,u64>{
        if epoch==0{return Err(INVALID)}
        let life=match life{1=>PeerLife::Live,2=>PeerLife::Starting,3=>PeerLife::Ending,
            4=>PeerLife::Exited,5=>PeerLife::Dead,6=>PeerLife::GaveUp,7=>PeerLife::FaultBlocked,_=>return Err(INVALID)};
        Ok(Self{epoch,life})
    }
    pub const fn live(self)->bool{matches!(self.life,PeerLife::Live)}
}


/// rsi: a page-aligned address in the calling service's own BOOT image; rdx: 1..=4
/// pages. Restarts leave those pages as the last run wrote them instead of putting
/// BOOT's copy back, so a service can carry its session into its next run.
pub const OP_KEEP: u64 = 5;
/// rsi: byte offset; rdx: buffer of `LOG_CHUNK` bytes. Copies the boot log's first part
/// (everything logged until the kernel's 256 KiB head buffer filled) from that offset.
/// Returns bytes copied in rsi and the head's length so far in rdx. Files, Shell and
/// Spindle only: on a PC with no serial port this is how the hardware report is read.
pub const OP_LOG_HEAD: u64 = 6;
pub const LOG_CHUNK: usize = 1024;
/// rsi: absolute byte position in the log (bytes logged since boot); rdx: buffer of
/// `LOG_CHUNK` bytes. Copies the log from there: the kernel holds its newest 1 MiB, so
/// lines logged after the head filled can still be read. Returns bytes copied in rsi
/// (0 for a position no longer held, or a log busy this instant) and bytes logged so far
/// in rdx (0 when busy). Same readers as `OP_LOG_HEAD`.
pub const OP_LOG_TAIL: u64 = 7;
/// How much of the newest log the kernel holds for `OP_LOG_TAIL`.
pub const LOG_TAIL_BYTES: usize = 1024 * 1024;
/// Live userspace server hot-swap: rsi = target_pd, rdx = elf_ptr, r10 = elf_len.
/// Spindle or Shell only. Replaces a captured restartable server's ELF in place and
/// restarts it cleanly. Returns new entry point in rsi on `OK`.
pub const OP_HOTSWAP: u64 = 8;
/// One part of a hot-swap image, gathered by the kernel: rsi = target_pd, rdx = bytes,
/// r10 = length, r8 = offset (0 starts a new image). `OP_HOTSWAP` with r10 = 0 swaps in
/// what was gathered, so the caller never holds the whole image.
pub const OP_HOTSWAP_PART: u64 = 9;
/// Maximum ELF size accepted by `OP_HOTSWAP` (8 MiB, within a server's 16 MiB slot).
pub const HOTSWAP_MAX_BYTES: usize = 8 * 1024 * 1024;

/// The kernel's message to Files (caller 0) when it holds a record Files has not seen.
pub const OP_NOTICE: u64 = 0x0C5A_0001;

pub const OK: u64 = 0;
pub const DENIED: u64 = 1;
pub const NOT_FOUND: u64 = 2;
pub const INVALID: u64 = 3;
/// `OP_ADOPT`: the kernel keeps room for this start's records and takes no more history.
pub const FULL: u64 = 4;
/// A peer restart snapshot is contended; never substitute epoch zero.
pub const RETRY: u64 = 5;

pub const RECORD_BYTES: usize = 512;
pub const MAGIC: [u8; 8] = *b"SEXCRSH1";
/// How many records the kernel keeps for this start, adopted ones included.
pub const KERNEL_CAPACITY: usize = 64;

/// The disk ring: one record per sector in the fixed area before the program store,
/// in sectors no other owner uses (see `crate::DISKFS_*`, `SPINDLE_HISTORY_*`).
pub const DISK_BASE_LBA: u64 = 64;
pub const DISK_SECTORS: u64 = 64;
const _: () = {
    // Past the old SexFS v0 metadata (0..=47), before the first DiskFS proof sectors (128).
    assert!(DISK_BASE_LBA > crate::SEXFS_V0_META_END_LBA);
    assert!(DISK_BASE_LBA + DISK_SECTORS <= crate::SEXDRIVE_AP4_MULTI_BASE_LBA);
    assert!(DISK_BASE_LBA + DISK_SECTORS <= crate::program_store::DIRECTORY_LBA);
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    /// The kernel stopped (a panic or a fault in kernel code).
    KernelStop = 1,
    /// A BOOT service faulted.
    ServiceFault = 2,
    /// A program faulted.
    ProgramFault = 3,
    /// A service was started again after it ended.
    ServiceRestart = 4,
    /// A service kept ending and was left down.
    ServiceGaveUp = 5,
}
impl Kind {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v { 1 => Self::KernelStop, 2 => Self::ServiceFault, 3 => Self::ProgramFault,
            4 => Self::ServiceRestart, 5 => Self::ServiceGaveUp, _ => return None })
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::KernelStop => "kernel stopped",
            Self::ServiceFault => "service fault",
            Self::ProgramFault => "program fault",
            Self::ServiceRestart => "service restarted",
            Self::ServiceGaveUp => "service left down",
        }
    }
}

/// The BOOT services by domain id (1-based), as BOOT spawns them.
pub const SERVICE_NAMES: [&str; 15] = ["Display", "Drive", "Shell", "Input", "USB", "Bar", "Linen",
    "Store", "Quil", "Bell", "Files", "Spindle", "Network", "Pager", "Browser"];
pub fn domain_name(pd: u32) -> &'static str {
    match pd { 1..=15 => SERVICE_NAMES[pd as usize - 1], _ => "program" }
}

/// Field offsets in a record.
mod at {
    pub const MAGIC: usize = 0;
    pub const BOOT: usize = 8;
    pub const SEQ: usize = 16;
    pub const KIND: usize = 20;
    pub const FLAGS: usize = 21;
    pub const PD: usize = 24;
    pub const VECTOR: usize = 28;
    pub const RIP: usize = 32;
    pub const ADDR: usize = 40;
    pub const ERROR: usize = 48;
    pub const UPTIME_MS: usize = 56;
    pub const STORE_INDEX: usize = 64;
    pub const NAME: usize = 72;
    pub const MESSAGE_LEN: usize = 88;
    pub const MESSAGE: usize = 90;
    pub const CHECKSUM: usize = 504;
}
pub const NAME_BYTES: usize = 16;
pub const MESSAGE_BYTES: usize = at::CHECKSUM - at::MESSAGE;
/// Flag: the record came from an earlier start (adopted from disk or kept in memory
/// across a restart).
pub const FLAG_EARLIER: u8 = 1;

#[derive(Clone, Copy)]
pub struct Record {
    pub boot: u64,
    pub seq: u32,
    pub kind: Kind,
    pub flags: u8,
    pub pd: u32,
    pub vector: u32,
    pub rip: u64,
    pub addr: u64,
    pub error: u64,
    pub uptime_ms: u64,
    /// Files numbers records as it writes them, so the ring's newest is plain to see.
    pub store_index: u64,
    pub name: [u8; NAME_BYTES],
    pub message_len: u16,
    pub message: [u8; MESSAGE_BYTES],
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes { h ^= b as u64; h = h.wrapping_mul(0x0000_0100_0000_01b3); }
    h
}
fn put(out: &mut [u8], at: usize, v: &[u8]) { out[at..at + v.len()].copy_from_slice(v); }
fn u32_at(b: &[u8], at: usize) -> u32 { u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) }
fn u64_at(b: &[u8], at: usize) -> u64 { u64::from_le_bytes(b[at..at + 8].try_into().unwrap()) }

impl Record {
    pub const fn empty(kind: Kind) -> Self {
        Self { boot: 0, seq: 0, kind, flags: 0, pd: 0, vector: 0, rip: 0, addr: 0, error: 0, uptime_ms: 0,
            store_index: 0, name: [0; NAME_BYTES], message_len: 0, message: [0; MESSAGE_BYTES] }
    }
    pub fn set_name(&mut self, name: &str) {
        let n = name.len().min(NAME_BYTES);
        self.name = [0; NAME_BYTES];
        self.name[..n].copy_from_slice(&name.as_bytes()[..n]);
    }
    pub fn name(&self) -> &[u8] {
        let n = self.name.iter().position(|&b| b == 0).unwrap_or(NAME_BYTES);
        &self.name[..n]
    }
    pub fn message(&self) -> &[u8] { &self.message[..(self.message_len as usize).min(MESSAGE_BYTES)] }
    /// Appends what fits; printable ASCII and newlines only, so any reader can show it.
    pub fn push_message(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.message_len as usize >= MESSAGE_BYTES { return; }
            let b = if b == b'\n' || (0x20..0x7f).contains(&b) { b } else { b'?' };
            self.message[self.message_len as usize] = b;
            self.message_len += 1;
        }
    }
    pub fn encode(&self, out: &mut [u8; RECORD_BYTES]) {
        *out = [0; RECORD_BYTES];
        put(out, at::MAGIC, &MAGIC);
        put(out, at::BOOT, &self.boot.to_le_bytes());
        put(out, at::SEQ, &self.seq.to_le_bytes());
        out[at::KIND] = self.kind as u8;
        out[at::FLAGS] = self.flags;
        put(out, at::PD, &self.pd.to_le_bytes());
        put(out, at::VECTOR, &self.vector.to_le_bytes());
        put(out, at::RIP, &self.rip.to_le_bytes());
        put(out, at::ADDR, &self.addr.to_le_bytes());
        put(out, at::ERROR, &self.error.to_le_bytes());
        put(out, at::UPTIME_MS, &self.uptime_ms.to_le_bytes());
        put(out, at::STORE_INDEX, &self.store_index.to_le_bytes());
        put(out, at::NAME, &self.name);
        let len = (self.message_len as usize).min(MESSAGE_BYTES);
        put(out, at::MESSAGE_LEN, &(len as u16).to_le_bytes());
        put(out, at::MESSAGE, &self.message[..len]);
        let sum = fnv(&out[..at::CHECKSUM]);
        put(out, at::CHECKSUM, &sum.to_le_bytes());
    }
    /// A record whose magic, kind, length and checksum all hold; anything else is not one.
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < RECORD_BYTES || b[..8] != MAGIC { return None; }
        if u64_at(b, at::CHECKSUM) != fnv(&b[..at::CHECKSUM]) { return None; }
        let kind = Kind::from_u8(b[at::KIND])?;
        let len = u16::from_le_bytes([b[at::MESSAGE_LEN], b[at::MESSAGE_LEN + 1]]) as usize;
        if len > MESSAGE_BYTES { return None; }
        let mut r = Self::empty(kind);
        r.boot = u64_at(b, at::BOOT);
        r.seq = u32_at(b, at::SEQ);
        r.flags = b[at::FLAGS];
        r.pd = u32_at(b, at::PD);
        r.vector = u32_at(b, at::VECTOR);
        r.rip = u64_at(b, at::RIP);
        r.addr = u64_at(b, at::ADDR);
        r.error = u64_at(b, at::ERROR);
        r.uptime_ms = u64_at(b, at::UPTIME_MS);
        r.store_index = u64_at(b, at::STORE_INDEX);
        r.name.copy_from_slice(&b[at::NAME..at::NAME + NAME_BYTES]);
        r.message_len = len as u16;
        r.message[..len].copy_from_slice(&b[at::MESSAGE..at::MESSAGE + len]);
        Some(r)
    }
    /// The same event, wherever it was copied: one start's own sequence number.
    pub fn same_event(&self, other: &Self) -> bool { self.boot == other.boot && self.seq == other.seq }
}

/// `SYS_CRASH_LOG`: returns (status, rsi, rdx).
#[cfg(target_arch = "x86_64")]
pub fn call(op: u64, arg: u64, buf: u64) -> (u64, u64, u64) {
    let (status, rsi, rdx): (u64, u64, u64);
    unsafe {
        core::arch::asm!("syscall",
            inlateout("rax") SYSCALL => status, inlateout("rdi") op => _,
            inlateout("rsi") arg => rsi, inlateout("rdx") buf => rdx,
            out("rcx") _, out("r11") _, out("r10") _, out("r8") _, options(nostack));
    }
    (status, rsi, rdx)
}
/// How many times this service has been started again; 0 on its first run.
#[cfg(target_arch = "x86_64")]
pub fn restarts() -> u64 {
    match call(OP_RESTARTS, 0, 0) { (OK, n, _) => n, _ => 0 }
}
/// Checked incarnation for authority-sensitive service protocols. Unlike the
/// legacy presentation helper, a failed query never becomes first-boot epoch1.
#[cfg(target_arch = "x86_64")]
pub fn self_epoch() -> Result<u64,u64> {
    let (status,count,_)=call(OP_RESTARTS,0,0);
    if status!=OK{return Err(status)}
    count.checked_add(1).ok_or(INVALID)
}
/// Keep `pages` pages from `va` across this service's restarts (see `OP_KEEP`).
#[cfg(target_arch = "x86_64")]
pub fn keep(va: u64, pages: u64) -> bool { call(OP_KEEP, va, pages).0 == OK }
/// How many records the kernel holds, and this start's boot id.
#[cfg(target_arch = "x86_64")]
pub fn status() -> Option<(usize, u64)> {
    match call(OP_STATUS, 0, 0) { (OK, n, boot) => Some((n as usize, boot)), _ => None }
}
/// The boot log's head from `offset`: (bytes copied into `buf`, head length so far).
#[cfg(target_arch = "x86_64")]
pub fn log_head(offset: usize, buf: &mut [u8; LOG_CHUNK]) -> Option<(usize, usize)> {
    match call(OP_LOG_HEAD, offset as u64, buf.as_mut_ptr() as u64) { (OK, n, total) => Some((n as usize, total as usize)), _ => None }
}
/// The log from absolute position `at`: (bytes copied into `buf`, bytes logged so far).
#[cfg(target_arch = "x86_64")]
pub fn log_at(at: usize, buf: &mut [u8; LOG_CHUNK]) -> Option<(usize, usize)> {
    match call(OP_LOG_TAIL, at as u64, buf.as_mut_ptr() as u64) { (OK, n, written) => Some((n as usize, written as usize)), _ => None }
}
/// The kernel's record at `index`, oldest first.
#[cfg(target_arch = "x86_64")]
pub fn read(index: usize) -> Option<Record> {
    let mut buf = [0u8; RECORD_BYTES];
    match call(OP_READ, index as u64, buf.as_mut_ptr() as u64) { (OK, _, _) => Record::decode(&buf), _ => None }
}

/// Where Files writes the next record: after the ring's newest, or the first sector of an
/// empty ring. `slots` holds each sector's `store_index`, `None` for no record.
pub fn next_disk_slot(slots: &[Option<u64>]) -> (usize, u64) {
    let newest = slots.iter().enumerate().filter_map(|(i, s)| s.map(|v| (v, i))).max();
    match newest {
        Some((index, slot)) => ((slot + 1) % slots.len().max(1), index + 1),
        None => (0, 1),
    }
}

/// State of a restartable peer named only by a held Domain route. Slot 0 remains
/// the legacy self-count operation and is deliberately refused by this wrapper.
#[cfg(target_arch="x86_64")]
pub fn peer_state(slot:u64)->Result<PeerState,u64>{
    if slot==0{return Err(INVALID)}
    let (status,epoch,life)=call(OP_RESTARTS,slot,0);
    if status!=OK{return Err(status)}
    PeerState::decode(epoch,life)
}

/// 64-bit FNV-1a offset basis.
pub const FNV64_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// Incremental 64-bit FNV-1a update over `bytes`.
pub fn fnv64_update(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// 64-bit FNV-1a checksum used for crash records and tether binary frames.
pub fn fnv64(bytes: &[u8]) -> u64 { fnv64_update(FNV64_OFFSET, bytes) }

/// Maps a server name (canonical or short alias) to its BOOT protection domain ID.
pub fn server_pd_by_name(name: &str) -> Option<u32> {
    match name {
        "sexdisplay" | "display" => Some(1),
        "sexdrive" | "drive" => Some(2),
        "silk-shell" | "shell" => Some(3),
        "sexinput" | "input" => Some(4),
        "sexusb" | "usb" => Some(5),
        "sexbell" | "bell" => Some(10),
        "sexfiles" | "files" => Some(11),
        "sexnet" | "net" | "network" => Some(13),
        "sexacpi" | "acpi" => Some(50),
        "denim" => Some(51),
        "cufflinks" => Some(52),
        "sexgpu-nv" | "sexgpu" | "gpu" => Some(53),
        "saddle" => Some(54),
        "sexuvc" | "uvc" => Some(55),
        _ => None,
    }
}

/// Parsed `SEXOS-HOTSWAP <server_name> <size> <fnv64_hex>` tether upload header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotswapHeader<'a> {
    pub name: &'a str,
    pub pd: Option<u32>,
    pub size: usize,
    pub fnv: u64,
}

/// Parses `SEXOS-HOTSWAP <server_name> <size> <fnv64_hex>` (without trailing newline).
pub fn parse_hotswap_header(line: &str) -> Option<HotswapHeader<'_>> {
    let mut parts = line.split_ascii_whitespace();
    if parts.next()? != "SEXOS-HOTSWAP" { return None; }
    let name = parts.next()?;
    let size: usize = parts.next()?.parse().ok()?;
    let hex = parts.next()?;
    if parts.next().is_some() || size == 0 || size > HOTSWAP_MAX_BYTES || hex.is_empty() || hex.len() > 16 { return None; }
    let fnv = u64::from_str_radix(hex, 16).ok()?;
    Some(HotswapHeader { name, pd: server_pd_by_name(name), size, fnv })
}

/// Maximum file size accepted by `SEXOS-PUSHFILE` (16 MiB, streamed directly to `sexfiles`).
pub const PUSHFILE_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Maximum remote path length in bytes for `SEXOS-PUSHFILE`.
pub const PUSHFILE_MAX_PATH: usize = 240;

/// Parsed `SEXOS-PUSHFILE <remote_path> <size> <fnv64_hex>` tether file upload header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PushfileHeader<'a> {
    pub path: &'a str,
    pub size: usize,
    pub fnv: u64,
}

/// Parses `SEXOS-PUSHFILE <remote_path> <size> <fnv64_hex>` (without trailing newline).
pub fn parse_pushfile_header(line: &str) -> Option<PushfileHeader<'_>> {
    let mut parts = line.split_ascii_whitespace();
    if parts.next()? != "SEXOS-PUSHFILE" { return None; }
    let path = parts.next()?;
    let size: usize = parts.next()?.parse().ok()?;
    let hex = parts.next()?;
    if parts.next().is_some()
        || path.is_empty()
        || path.len() > PUSHFILE_MAX_PATH
        || path.bytes().any(|b| b < 0x21 || b == 0x7f)
        || size > PUSHFILE_MAX_BYTES
        || hex.is_empty()
        || hex.len() > 16
    {
        return None;
    }
    let fnv = u64::from_str_radix(hex, 16).ok()?;
    Some(PushfileHeader { path, size, fnv })
}

/// Live userspace server hot-swap: replaces the ELF image of restartable server `pd`
/// and restarts it in place. Returns the new entry point on success.
#[cfg(target_arch = "x86_64")]
pub fn hotswap_server(pd: u32, elf: &[u8]) -> Result<u64, u64> {
    let (status, entry, _): (u64, u64, u64);
    unsafe {
        core::arch::asm!("syscall",
            inlateout("rax") SYSCALL => status,
            inlateout("rdi") OP_HOTSWAP => _,
            inlateout("rsi") pd as u64 => entry,
            inlateout("rdx") elf.as_ptr() as u64 => _,
            inlateout("r10") elf.len() as u64 => _,
            out("rcx") _, out("r11") _, out("r8") _, options(nostack));
    }
    if status == OK { Ok(entry) } else { Err(status) }
}

/// One part of a hot-swap image for `pd`, at byte `at` (0 starts a new image). The kernel
/// gathers the parts; `hotswap_server(pd, &[])` then swaps the gathered image in.
#[cfg(target_arch = "x86_64")]
pub fn hotswap_part(pd: u32, at: usize, bytes: &[u8]) -> Result<(), u64> {
    let status: u64;
    unsafe {
        core::arch::asm!("syscall",
            inlateout("rax") SYSCALL => status,
            inlateout("rdi") OP_HOTSWAP_PART => _,
            inlateout("rsi") pd as u64 => _,
            inlateout("rdx") bytes.as_ptr() as u64 => _,
            inlateout("r10") bytes.len() as u64 => _,
            inlateout("r8") at as u64 => _,
            out("rcx") _, out("r11") _, options(nostack));
    }
    if status == OK { Ok(()) } else { Err(status) }
}

#[cfg(test)]
mod pushfile_tests {
    use super::*;

    #[test]
    fn fnv64_incremental_matches_oneshot() {
        assert_eq!(fnv64(b""), FNV64_OFFSET);
        assert_eq!(fnv64(b"foobar"), 0x8594_4171_f739_67e8);
        let h = fnv64_update(FNV64_OFFSET, b"foo");
        let h = fnv64_update(h, b"bar");
        assert_eq!(h, fnv64(b"foobar"));
    }

    #[test]
    fn parse_pushfile_header_valid_and_invalid() {
        let h = parse_pushfile_header("SEXOS-PUSHFILE /media/Ventoy/moss.wav 750123 0123456789abcdef").unwrap();
        assert_eq!(h.path, "/media/Ventoy/moss.wav");
        assert_eq!(h.size, 750123);
        assert_eq!(h.fnv, 0x0123_4567_89ab_cdef);

        let empty = parse_pushfile_header("SEXOS-PUSHFILE /tmp/empty.bin 0 cbf29ce484222325").unwrap();
        assert_eq!(empty.size, 0);

        assert!(parse_pushfile_header("SEXOS-HOTSWAP sexbell 100 abcd").is_none());
        assert!(parse_pushfile_header("SEXOS-PUSHFILE /a 100 abcd extra").is_none());
        assert!(parse_pushfile_header("SEXOS-PUSHFILE /a 16777217 abcd").is_none());
        assert!(parse_pushfile_header("SEXOS-PUSHFILE /a 10 nothex").is_none());
        assert!(parse_pushfile_header("SEXOS-PUSHFILE /a\x01b 10 abcd").is_none());
    }
}
