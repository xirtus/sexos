// SPDX-License-Identifier: GPL-3.0-only
//! Other systems' disks under `/media`: FAT, exFAT, ext4 and NTFS volumes, through
//! `sex-volumes`. A volume is mounted from a disk image kept on the SexOS filesystem (a
//! loop mount: how a stick's contents arrive today, and how the gates test it); USB mass
//! storage and second disks become one more kind of [`Source`].
//!
//! When the disk itself holds no SexOS filesystem (an Intel RAID volume sexdrive serves
//! read only, usually Windows), its own partitions are mounted here instead, read only:
//! [`attach_device`].
//!
//! The image file's writes are ordinary filesystem writes, batched like any other and
//! committed together, so the copy-on-write filesystem underneath keeps a whole image at
//! every commit. Nothing here holds the filesystem: each request lends it.
use crate::fs_service::Disk as FsDisk;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use sex_pdx::fs as w;
use sex_volumes::{self as sv, Volume};
use sexfs::{Fs, Kind};

pub const MEDIA: &[u8] = b"/media";
const NAME_MAX: usize = 32;
/// The most volumes mounted at once.
const MOUNTS_MAX: usize = 16;

enum Source {
    /// A file of the SexOS filesystem, by inode, `sectors` long.
    Image { id: u64, sectors: u64 },
    /// A USB stick or disk, by SexUSB's disk number.
    Usb { disk: u64, sectors: u64 },
    /// The block device sexdrive serves, when it holds no SexOS filesystem. Read only.
    Device { sectors: u64 },
}
struct Mount { name: String, source: Source, start: u64, len: u64, volume: Box<dyn Volume> }
impl Mount { fn read_only(&self) -> bool { matches!(self.source, Source::Device { .. }) } }
static mut MOUNTS: Vec<Mount> = Vec::new();
fn mounts() -> &'static mut Vec<Mount> { unsafe { &mut *core::ptr::addr_of_mut!(MOUNTS) } }

/// A file of the SexOS filesystem as a disk.
pub(crate) struct ImageDisk<'a> { pub fs: &'a mut Fs<'static, FsDisk>, pub id: u64, pub sectors: u64 }
impl sv::Disk for ImageDisk<'_> {
    fn sectors(&self) -> u64 { self.sectors }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> sv::Result<()> {
        let mut done = 0;
        while done < buf.len() {
            match self.fs.read(self.id, lba * 512 + done as u64, &mut buf[done..]) {
                // Past the file's end, as on a disk that was never written.
                Ok(0) => { buf[done..].fill(0); break; }
                Ok(n) => done += n,
                Err(_) => return Err(sv::Error::Io),
            }
        }
        Ok(())
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> sv::Result<()> {
        let mut done = 0;
        while done < buf.len() {
            match self.fs.write(self.id, lba * 512 + done as u64, &buf[done..], 0) {
                Ok(0) => return Err(sv::Error::NoSpace),
                Ok(n) => done += n,
                Err(sexfs::Error::NoSpace) => return Err(sv::Error::NoSpace),
                Err(_) => return Err(sv::Error::Io),
            }
        }
        crate::fs_service::wrote(buf.len() as u64);
        Ok(())
    }
    fn flush(&mut self) -> sv::Result<()> { Ok(()) }
}

/// The block device itself, by absolute sector, through Files' shared block buffer.
/// Nothing is ever written through it.
struct DeviceDisk { sectors: u64 }
impl sv::Disk for DeviceDisk {
    fn sectors(&self) -> u64 { self.sectors }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> sv::Result<()> {
        use crate::backends::diskfs::DiskFs;
        let va = crate::vfs::diskfs_bridge_get_buf_va();
        let room = crate::vfs::diskfs_bridge_buf_len() as usize / sv::SECTOR * sv::SECTOR;
        if va == 0 || va == u64::MAX || room == 0 { return Err(sv::Error::Io); }
        if lba.checked_add((buf.len() / sv::SECTOR) as u64).is_none_or(|end| end > self.sectors) { return Err(sv::Error::Io); }
        let mut done = 0;
        while done < buf.len() {
            let n = (buf.len() - done).min(room);
            if DiskFs::diskfs_block_read(lba * sv::SECTOR as u64 + done as u64, n as u64, sex_pdx::SLOT_BUF_LEND) != 0 { return Err(sv::Error::Io); }
            let shared = unsafe { core::slice::from_raw_parts(va as *const u8, n) };
            buf[done..done + n].copy_from_slice(shared);
            done += n;
        }
        Ok(())
    }
    fn write(&mut self, _: u64, _: &[u8]) -> sv::Result<()> { Err(sv::Error::ReadOnly) }
    fn flush(&mut self) -> sv::Result<()> { Ok(()) }
}

/// Runs `op` with a mount's volume and its disk. An image needs the SexOS filesystem.
fn with<T>(fs: Option<&mut Fs<'static, FsDisk>>, m: &mut Mount, op: impl FnOnce(&mut dyn Volume, &mut dyn sv::Disk) -> sv::Result<T>) -> sv::Result<T> {
    match m.source {
        Source::Image { id, sectors } => {
            let Some(fs) = fs else { return Err(sv::Error::Io) };
            let mut image = ImageDisk { fs, id, sectors };
            let mut slice = sv::Slice { disk: &mut image, start: m.start, len: m.len };
            op(m.volume.as_mut(), &mut slice)
        }
        Source::Usb { disk, sectors } => {
            let mut usb = UsbDisk { disk, sectors };
            let mut slice = sv::Slice { disk: &mut usb, start: m.start, len: m.len };
            op(m.volume.as_mut(), &mut slice)
        }
        Source::Device { sectors } => {
            let mut device = DeviceDisk { sectors };
            let mut slice = sv::Slice { disk: &mut device, start: m.start, len: m.len };
            op(m.volume.as_mut(), &mut slice)
        }
    }
}

// ── USB sticks and disks, through SexUSB (`sex_pdx::usb_disk`) ───────────────────
use sex_pdx::usb_disk as ud;

/// SexUSB's domain, known from the shared region BOOT gave both of us.
pub(crate) fn usb_pd() -> Option<u32> { sex_pdx::memory_region_info(ud::BUFFER_SLOT).ok().and_then(|i| i.peer_pd) }
pub(crate) fn usb_region() -> Option<&'static mut [u8]> {
    use sex_pdx::memory_region::{QUERY_VIEW, READ, WRITE};
    let v = sex_pdx::memory_region_full_view(ud::BUFFER_SLOT, QUERY_VIEW | READ | WRITE).ok()?;
    Some(unsafe { core::slice::from_raw_parts_mut(v.virtual_address as *mut u8, v.length as usize) })
}
/// Ask SexUSB and wait for its answer; other requests that arrive meanwhile wait their turn.
pub(crate) fn usb_call(op: u64, a0: u64, a1: u64, a2: u64) -> Option<u64> {
    let usb = usb_pd()?;
    let (status, _) = sex_pdx::pdx_call(ud::SLOT, op, a0, a1, a2);
    if status != 0 { return None; }
    for _ in 0..2_000_000u32 {
        let msg = sex_pdx::pdx_listen_raw(0);
        if msg.type_id == 0x1 && msg.caller_pd == usb { return Some(msg.arg0); }
        if msg.type_id != 0 && msg.type_id != 1 {
            crate::pdx::defer_stash(msg.type_id, msg.caller_pd, msg.caller_task, msg.arg0, msg.arg1, msg.arg2);
        }
    }
    None
}
/// A USB disk: sectors through the shared region, up to `MAX_SECTORS` a request.
pub(crate) struct UsbDisk { pub disk: u64, pub sectors: u64 }
impl sv::Disk for UsbDisk {
    fn sectors(&self) -> u64 { self.sectors }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> sv::Result<()> {
        let region = usb_region().ok_or(sv::Error::Io)?;
        for (k, chunk) in buf.chunks_mut((ud::MAX_SECTORS * 512) as usize).enumerate() {
            let at = lba + k as u64 * ud::MAX_SECTORS;
            let n = (chunk.len() as u64).div_ceil(512);
            if usb_call(ud::OP_READ, self.disk, at, n) != Some(ud::OK) { return Err(sv::Error::Io); }
            chunk.copy_from_slice(&region[..chunk.len()]);
        }
        Ok(())
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> sv::Result<()> {
        let region = usb_region().ok_or(sv::Error::Io)?;
        for (k, chunk) in buf.chunks((ud::MAX_SECTORS * 512) as usize).enumerate() {
            let at = lba + k as u64 * ud::MAX_SECTORS;
            let n = (chunk.len() as u64).div_ceil(512);
            region[..chunk.len()].copy_from_slice(chunk);
            match usb_call(ud::OP_WRITE, self.disk, at, n) {
                Some(ud::OK) => {}
                Some(ud::READ_ONLY) => return Err(sv::Error::ReadOnly),
                _ => return Err(sv::Error::Io),
            }
        }
        Ok(())
    }
    fn flush(&mut self) -> sv::Result<()> {
        if usb_call(ud::OP_SYNC, self.disk, 0, 0) == Some(ud::OK) { Ok(()) } else { Err(sv::Error::Io) }
    }
}

/// USB disks the person unmounted while still plugged in: not mounted again until they
/// are pulled out and come back.
static mut EJECTED: u64 = 0;

/// SexUSB said its disks changed: mount the new ones under `/media`, forget the gone ones.
pub fn usb_changed(caller: u32) {
    if Some(caller) != usb_pd() { sex_pdx::serial_record!("[files.media.usb.refused] caller={}", caller); return; }
    let Some(answer) = usb_call(ud::OP_DISKS, 0, 0, 0) else { sex_pdx::serial_record!("[files.media.usb.unanswered]"); return };
    sex_pdx::serial_record!("[files.media.usb.disks] generation={} mask={:#x}", answer >> 8, answer & 0xff);
    let present = answer & 0xff;
    unsafe { EJECTED &= present; }
    // A stick pulled out: nothing can be written back any more.
    mounts().retain(|m| match m.source {
        Source::Usb { disk, .. } if present & (1 << disk) == 0 => {
            sex_pdx::serial_record!("[files.media.usb.gone] name={} disk={}", m.name, disk);
            revoke(&m.name);
            false
        }
        _ => true,
    });
    // A run reshaping a disk that was pulled out loses it.
    crate::fs_disks::usb_present(present);
    for disk in 0..ud::MAX_DISKS {
        if present & (1 << disk) == 0 || unsafe { EJECTED } & (1 << disk) != 0 || crate::fs_disks::usb_busy(disk) { continue; }
        mount_usb(disk);
    }
    if present != 0 {
        crate::fs_service::maybe_seed_on_usb_mount();
    }
}
/// The USB disks present now: (disk, sectors, write protected, vendor and product).
pub(crate) fn usb_disks() -> Vec<(u64, u64, bool, String)> {
    let Some(answer) = usb_call(ud::OP_DISKS, 0, 0, 0) else { return Vec::new() };
    let mut out = Vec::new();
    for disk in 0..ud::MAX_DISKS {
        if answer & 0xff & (1 << disk) == 0 { continue; }
        let Some(info) = usb_call(ud::OP_INFO, disk, 0, 0) else { continue };
        let sectors = info & !ud::READ_ONLY_FLAG;
        if sectors == 0 { continue; }
        out.push((disk, sectors, info & ud::READ_ONLY_FLAG != 0, usb_product()));
    }
    out
}
fn usb_product() -> String {
    usb_region().map(|r| {
        let n = r.iter().take(40).position(|b| *b == 0).unwrap_or(0);
        String::from_utf8_lossy(&r[..n]).into_owned()
    }).unwrap_or_default()
}
/// Mounts the volumes on one USB disk, unless some are mounted already.
fn mount_usb(disk: u64) {
    if mounts().iter().any(|m| matches!(m.source, Source::Usb { disk: d, .. } if d == disk)) { return; }
    let Some(info) = usb_call(ud::OP_INFO, disk, 0, 0) else { return };
    let sectors = info & !ud::READ_ONLY_FLAG;
    if sectors == 0 { return; }
    let product = usb_product();
    let mut usb = UsbDisk { disk, sectors };
    let found = match sv::scan(&mut usb) { Ok(f) => f, Err(e) => { sex_pdx::serial_record!("[files.media.usb.unreadable] disk={} error={:?}", disk, e); return } };
    if found.is_empty() { sex_pdx::serial_record!("[files.media.usb.unknown] disk={} product={}", disk, product); }
    replayed();
    for (part, f) in found.into_iter().enumerate() {
        if mounts().len() >= MOUNTS_MAX { break; }
        let name = mount_name(&f.volume.label(), product.as_bytes(), part);
        sex_pdx::serial_record!("[files.media.mounted] name={} format={} sectors={} start={} read_only={} source=usb disk={}",
            name, f.volume.format().name(), f.len, f.start, f.volume.read_only() as u8, disk);
        mounts().push(Mount { name, source: Source::Usb { disk, sectors }, start: f.start, len: f.len, volume: f.volume });
    }
}
/// A raw disk session ended (`fs_disks`): the disk is scanned again, as if just plugged in.
pub(crate) fn usb_rescan(disk: u64) {
    unsafe { EJECTED &= !(1 << disk); }
    mount_usb(disk);
}
/// Before a raw write to a disk (`fs_disks`): every volume on it is written out and
/// forgotten, and every grant into them ends, as at eject. Nothing is forgotten if a
/// volume cannot be written out. Returns how many volumes went.
pub(crate) fn release(mut fs: Option<&mut Fs<'static, FsDisk>>, usb: Option<u64>, image: Option<u64>) -> Result<usize, u8> {
    let on = |m: &Mount| match m.source {
        Source::Usb { disk, .. } => Some(disk) == usb,
        Source::Image { id, .. } => Some(id) == image,
        Source::Device { .. } => false,
    };
    for m in mounts().iter_mut().filter(|m| on(m) && !m.read_only()) {
        with(fs.as_deref_mut(), m, |v, d| v.sync(d)).map_err(status)?;
    }
    let mut gone = 0;
    let mut i = 0;
    while i < mounts().len() {
        if !on(&mounts()[i]) { i += 1; continue; }
        let m = mounts().remove(i);
        sex_pdx::serial_record!("[files.media.unmounted] name={}", m.name);
        revoke(&m.name);
        gone += 1;
    }
    if let Some(disk) = usb { unsafe { EJECTED |= 1 << disk; } }
    Ok(gone)
}

pub fn status(e: sv::Error) -> u8 {
    use sv::Error as E;
    match e {
        E::Io => w::IO, E::Corrupt => w::CORRUPT, E::NotFound => w::NOT_FOUND, E::Exists => w::EXISTS, E::NotDir => w::NOT_DIR,
        E::IsDir => w::IS_DIR, E::NotEmpty => w::NOT_EMPTY, E::Name | E::TooBig => w::NAME, E::NoSpace => w::NO_SPACE,
        E::ReadOnly => w::READ_ONLY, E::Unsupported => w::UNSUPPORTED,
    }
}

/// `/media` itself or a path under it.
pub fn owns(path: &[u8]) -> bool { path == MEDIA || path.starts_with(b"/media/") }
/// The mount a `/media/NAME/...` path names, and the rest of the path.
fn find(path: &[u8]) -> Option<(usize, &[u8])> {
    let rest = path.strip_prefix(b"/media/")?;
    let (name, inner) = match rest.iter().position(|b| *b == b'/') { Some(i) => (&rest[..i], &rest[i..]), None => (rest, &rest[rest.len()..]) };
    let index = mounts().iter().position(|m| m.name.as_bytes() == name)?;
    Some((index, inner))
}
/// The image a change through the SexOS filesystem would touch while it is mounted.
pub fn busy(id: u64) -> bool { mounts().iter().any(|m| matches!(m.source, Source::Image { id: i, .. } if i == id)) }

/// One request on a path under `/media`.
pub fn run(fs: Option<&mut Fs<'static, FsDisk>>, r: w::Request, path: &[u8], data: &mut [u8]) -> Result<u32, u8> {
    if path == MEDIA || path == b"/media/" {
        return match r.kind {
            w::STAT => { data[..32].fill(0); data[0] = 1; Ok(32) }
            w::LIST => {
                let entries: Vec<(String, bool, u64)> = mounts().iter().map(|m| (m.name.clone(), true, 0)).collect();
                Ok(pack(&entries, r.offset, data))
            }
            w::STATFS => Ok(statfs_out(0, 0, data)),
            _ => Err(w::DENIED),
        };
    }
    let Some((index, inner)) = find(path) else { return Err(w::NOT_FOUND) };
    let m = &mut mounts()[index];
    if m.read_only() && !matches!(r.kind, w::STAT | w::LIST | w::READ | w::STATFS | w::SYNC) { return Err(w::READ_ONLY); }
    if m.read_only() && r.kind == w::SYNC { return Ok(0); }
    // What changes is stamped with the civil clock, as sexfs files are.
    if !matches!(r.kind, w::STAT | w::LIST | w::READ | w::STATFS) { m.volume.set_now(sex_pdx::civil_time_ms().map(|ms| ms / 1000).unwrap_or(0)); }
    let result = match r.kind {
        w::STAT => with(fs, m, |v, d| v.stat(d, inner)).map(|st| {
            data[..32].fill(0);
            data[..8].copy_from_slice(&((st.kind == sv::Kind::Dir) as u64).to_le_bytes());
            data[8..16].copy_from_slice(&st.size.to_le_bytes());
            data[16..24].copy_from_slice(&st.mtime.to_le_bytes());
            32
        }),
        w::LIST => with(fs, m, |v, d| v.list(d, inner)).map(|list| {
            let entries: Vec<(String, bool, u64)> = list.into_iter().map(|e| (e.name, e.kind == sv::Kind::Dir, e.size)).collect();
            pack(&entries, r.offset, data)
        }),
        w::READ => {
            let want = (r.length as usize).min(data.len()).min(w::IO_MAX);
            let mut own = vec![0u8; want];
            with(fs, m, |v, d| v.read(d, inner, r.offset, &mut own)).map(|n| { data[..n].copy_from_slice(&own[..n]); n as u32 })
        }
        // The client can change its region at any time: copy before the volume sees it.
        w::WRITE => {
            let total = r.length as usize;
            if total > data.len() || total > w::IO_MAX { return Err(w::NAME); }
            let own = data[..total].to_vec();
            with(fs, m, |v, d| v.write(d, inner, r.offset, &own)).map(|n| n as u32)
        }
        w::CREATE => with(fs, m, |v, d| v.create(d, inner)).map(|_| 0),
        w::MKDIR => with(fs, m, |v, d| v.mkdir(d, inner)).map(|_| 0),
        w::REMOVE if inner.iter().all(|b| *b == b'/') => return Err(w::DENIED),
        w::REMOVE => with(fs, m, |v, d| v.remove(d, inner)).map(|_| 0),
        w::TRUNCATE => with(fs, m, |v, d| v.truncate(d, inner, r.offset)).map(|_| 0),
        w::SYNC => with(fs, m, |v, d| v.sync(d)).map(|_| 0),
        w::STATFS => with(fs, m, |v, d| v.statfs(d)).map(|(total, free)| statfs_out(total / 4096, free / 4096, data)),
        _ => return Err(w::INVALID),
    };
    result.map_err(status)
}
/// A rename with both halves under `/media`: only within one volume.
pub fn rename(fs: Option<&mut Fs<'static, FsDisk>>, from: &[u8], to: &[u8]) -> Result<u32, u8> {
    let (Some((a, inner_from)), Some((b, inner_to))) = (find(from), find(to)) else { return Err(if owns(from) && owns(to) { w::NOT_FOUND } else { w::OTHER_DISK }) };
    if a != b { return Err(w::OTHER_DISK); }
    if inner_from.iter().all(|c| *c == b'/') { return Err(w::DENIED); }
    if mounts()[a].read_only() { return Err(w::READ_ONLY); }
    with(fs, &mut mounts()[a], |v, d| v.rename(d, inner_from, inner_to)).map(|_| 0).map_err(status)
}
fn statfs_out(total: u64, free: u64, data: &mut [u8]) -> u32 {
    data[..24].fill(0);
    data[..8].copy_from_slice(&total.to_le_bytes());
    data[8..16].copy_from_slice(&free.to_le_bytes());
    24
}
/// LIST's packing (see `sex_pdx::fs`), resuming at entry `cursor`.
fn pack(entries: &[(String, bool, u64)], cursor: u64, data: &mut [u8]) -> u32 {
    let mut used = w::LIST_HEAD;
    let mut next = 0u64;
    for (i, (name, dir, size)) in entries.iter().enumerate().skip(cursor as usize) {
        let name = &name.as_bytes()[..name.len().min(255)];
        if used + w::ENTRY_HEAD + name.len() > 4000 { next = i as u64; break; }
        data[used] = *dir as u8;
        data[used + 1] = name.len() as u8;
        data[used + 2..used + 10].copy_from_slice(&size.to_le_bytes());
        data[used + w::ENTRY_HEAD..used + w::ENTRY_HEAD + name.len()].copy_from_slice(name);
        used += w::ENTRY_HEAD + name.len();
    }
    data[..8].copy_from_slice(&next.to_le_bytes());
    used as u32
}

/// A name usable as one path part: the volume's label, else the image's name, made unique.
fn mount_name(label: &str, image: &[u8], part: usize) -> String {
    let base_name = image.rsplit(|b| *b == b'/').next().unwrap_or(image);
    let stem = match base_name.iter().rposition(|b| *b == b'.') { Some(i) if i > 0 => &base_name[..i], _ => base_name };
    let mut name = String::new();
    let source: String = if label.trim().is_empty() { String::from_utf8_lossy(stem).into_owned() } else { String::from(label.trim()) };
    for c in source.chars() {
        if name.len() + c.len_utf8() > NAME_MAX - 4 { break; }
        name.push(if c == '/' || (c as u32) < 0x20 { '_' } else { c });
    }
    if name.is_empty() { name.push_str("disk"); }
    // A label names the volume itself; only a name borrowed from the disk needs the part.
    if part > 0 && label.trim().is_empty() { name.push('-'); name.push((b'1' + part as u8) as char); }
    let taken = |n: &str| mounts().iter().any(|m| m.name == n);
    if !taken(&name) { return name; }
    for k in 2..100u32 {
        let mut candidate = name.clone();
        candidate.push(' ');
        let _ = core::fmt::Write::write_fmt(&mut candidate, format_args!("{}", k));
        if !taken(&candidate) { return candidate; }
    }
    name
}

/// Mounts every volume found in an image file. The data area gets their names, one per
/// line with format and size; the reply's value is that text's length.
pub fn mount(fs: &mut Fs<'static, FsDisk>, path: &[u8], data: &mut [u8]) -> Result<u32, u8> {
    let st = fs.open(path).map_err(crate::fs_service::status)?;
    if st.kind == Kind::Dir { return Err(w::IS_DIR); }
    if busy(st.id) { return Err(w::EXISTS); }
    let sectors = st.size / 512;
    if sectors == 0 { return Err(w::UNSUPPORTED); }
    let mut image = ImageDisk { fs, id: st.id, sectors };
    // Corset may reshape it later (`fs_disks`), even after it is unmounted.
    crate::fs_disks::image_seen(path, st.id);
    let found = sv::scan(&mut image).map_err(status)?;
    if found.is_empty() { return Err(w::UNSUPPORTED); }
    if mounts().len() + found.len() > MOUNTS_MAX { return Err(w::NO_SPACE); }
    let mut out = String::new();
    for (part, f) in found.into_iter().enumerate() {
        let name = mount_name(&f.volume.label(), path, part);
        let _ = core::fmt::Write::write_fmt(&mut out, format_args!("{} {} {} MiB{}\n", name, f.volume.format().name(), f.len / 2048, if f.volume.read_only() { " read-only" } else { "" }));
        sex_pdx::serial_record!("[files.media.mounted] name={} format={} sectors={} start={} read_only={}", name, f.volume.format().name(), f.len, f.start, f.volume.read_only() as u8);
        mounts().push(Mount { name, source: Source::Image { id: st.id, sectors }, start: f.start, len: f.len, volume: f.volume });
    }
    let n = out.len().min(data.len());
    data[..n].copy_from_slice(&out.as_bytes()[..n]);
    Ok(n as u32)
}
/// Grants to a volume's folder end with the volume.
fn revoke(name: &str) {
    let mut prefix = MEDIA.to_vec();
    prefix.push(b'/');
    prefix.extend_from_slice(name.as_bytes());
    crate::fs_service::revoke_under(&prefix);
}
/// Writes out what a volume holds back and forgets it. The image stays where it was.
///
/// For a USB disk this is Eject: every volume on that disk is written out, the stick
/// itself is told to flush its cache, and only then are they all forgotten and every
/// grant into them taken back. If any of that fails nothing is forgotten, so the
/// person is not told it is safe to pull out a stick that still holds their data.
pub fn unmount(fs: &mut Fs<'static, FsDisk>, path: &[u8]) -> Result<u32, u8> {
    let Some((index, inner)) = find(path) else { return Err(w::NOT_FOUND) };
    if !inner.iter().all(|b| *b == b'/') { return Err(w::INVALID); }
    let usb = match mounts()[index].source { Source::Usb { disk, .. } => Some(disk), _ => None };
    let same = |m: &Mount, i: usize| i == index || usb.is_some() && matches!(m.source, Source::Usb { disk, .. } if Some(disk) == usb);
    let all: Vec<usize> = (0..mounts().len()).filter(|i| same(&mounts()[*i], *i)).collect();
    for &i in &all {
        if !mounts()[i].read_only() { with(Some(&mut *fs), &mut mounts()[i], |v, d| v.sync(d)).map_err(status)?; }
    }
    for &i in all.iter().rev() {
        let m = mounts().remove(i);
        sex_pdx::serial_record!("[files.media.unmounted] name={}", m.name);
        revoke(&m.name);
    }
    if let Some(disk) = usb { unsafe { EJECTED |= 1 << disk; } }
    Ok(0)
}
/// Tatami's Storage page (`sex_pdx::facts`): a `volume=` line per mounted volume.
pub fn facts(mut fs: Option<&mut Fs<'static, FsDisk>>, out: &mut String) {
    for m in mounts().iter_mut() {
        let free = with(fs.as_deref_mut(), m, |v, d| v.statfs(d)).map_or(String::from("-"), |(_, free)| alloc::format!("{}", free / 4096));
        let source = match m.source { Source::Image { .. } => "image", Source::Usb { .. } => "usb", Source::Device { .. } => "disk" };
        out.push_str(&alloc::format!("volume={} {} {} {} {} {}\n", m.volume.format().name(), m.len, free, source, (m.read_only() || m.volume.read_only()) as u8, m.name));
    }
}
/// SYNC with no path reaches every volume too.
pub fn sync_all(fs: &mut Fs<'static, FsDisk>) {
    for m in mounts().iter_mut().filter(|m| !m.read_only()) {
        if let Err(e) = with(Some(&mut *fs), m, |v, d| v.sync(d)) { sex_pdx::serial_record!("[files.media.sync.failed] name={} error={:?}", m.name, e); }
    }
}

/// The disk holds no SexOS filesystem: mounts every volume on it, read only, under
/// `/media` (the partitions of a Windows RAID volume, say). Named by label, else "disk".
pub fn attach_device(sectors: u64) {
    if mounts().iter().any(|m| m.read_only()) { return; }
    let mut device = DeviceDisk { sectors };
    let found = match sv::scan(&mut device) {
        Ok(found) => found,
        Err(e) => { sex_pdx::serial_record!("[files.media.device.none] sectors={} error={:?}", sectors, e); return; }
    };
    sex_pdx::serial_record!("[files.media.device] sectors={} volumes={}", sectors, found.len());
    // Windows device encryption: say so, or the missing volume looks like a bug.
    for (start, len) in sv::bitlocker(&mut device).unwrap_or_default() {
        sex_pdx::serial_record!("[files.media.bitlocker] start={} sectors={} readable=0 reason=encrypted", start, len);
    }
    for (part, f) in found.into_iter().enumerate() {
        if mounts().len() >= MOUNTS_MAX { break; }
        let name = mount_name(&f.volume.label(), b"disk", part);
        sex_pdx::serial_record!("[files.media.mounted] name={} format={} sectors={} start={} read_only=1", name, f.volume.format().name(), f.len, f.start);
        mounts().push(Mount { name, source: Source::Device { sectors }, start: f.start, len: f.len, volume: f.volume });
    }
}

/// Says so when a mount just replayed a journal Linux left (an ext4 stick pulled out
/// or a machine that lost power before its last writes were home).
fn replayed() {
    let n = sv::ext4::RECOVERED.swap(0, core::sync::atomic::Ordering::Relaxed);
    if n > 0 { sex_pdx::serial_record!("[files.media.ext4.replayed] blocks={}", n - 1); }
}

/// Builds `/programs/<name>` inside a mounted volume; returns `None` if `name` is invalid.
fn program_inner_path<'a>(name: &[u8], buf: &'a mut [u8; 64]) -> Option<&'a [u8]> {
    const PREFIX: &[u8] = b"/programs/";
    if name.is_empty() || PREFIX.len() + name.len() > buf.len() || name.iter().any(|&b| b == b'/' || b == 0) {
        return None;
    }
    buf[..PREFIX.len()].copy_from_slice(PREFIX);
    buf[PREFIX.len()..PREFIX.len() + name.len()].copy_from_slice(name);
    Some(&buf[..PREFIX.len() + name.len()])
}

/// True if any mounted `/media/<vol>` contains a non-empty `/programs/<name>` file.
pub fn has_program(mut fs: Option<&mut Fs<'static, FsDisk>>, name: &[u8]) -> bool {
    let mut path_buf = [0u8; 64];
    let Some(inner) = program_inner_path(name, &mut path_buf) else { return false };
    for m in mounts().iter_mut() {
        if let Ok(st) = with(fs.as_deref_mut(), m, |v, d| v.stat(d, inner)) {
            if st.kind == sv::Kind::File && st.size > 0 {
                return true;
            }
        }
    }
    false
}

/// Searches mounted `/media/<vol>/programs/<name>` read-only and copies the first match into `image`.
/// Returns `Ok(Some((bytes, volume_name)))`, `Ok(None)` if not present on any mounted volume,
/// or `Err(program_store_error)` if found but invalid/unreadable.
pub fn read_program(mut fs: Option<&mut Fs<'static, FsDisk>>, name: &[u8], image: &mut [u8]) -> Result<Option<(usize, String)>, u32> {
    use sex_pdx::program_store as store;
    let mut path_buf = [0u8; 64];
    let Some(inner) = program_inner_path(name, &mut path_buf) else { return Ok(None) };
    const CHUNK: usize = 64 * 1024;
    for m in mounts().iter_mut() {
        let Ok(st) = with(fs.as_deref_mut(), m, |v, d| v.stat(d, inner)) else { continue };
        if st.kind == sv::Kind::Dir || st.size == 0 {
            continue;
        }
        if st.size > image.len() as u64 {
            return Err(store::TOO_LARGE);
        }
        let size = st.size as usize;
        let read_res = with(fs.as_deref_mut(), m, |v, d| {
            let mut done = 0usize;
            while done < size {
                let end = (done + CHUNK).min(size);
                let n = v.read(d, inner, done as u64, &mut image[done..end])?;
                if n == 0 {
                    return Err(sv::Error::Corrupt);
                }
                done += n;
            }
            Ok(())
        });
        return match read_res {
            Ok(()) => Ok(Some((size, m.name.clone()))),
            Err(sv::Error::Corrupt) => Err(store::CORRUPT),
            Err(_) => Err(store::IO),
        };
    }
    Ok(None)
}

/// One program discovered inside a mounted USB volume's `/programs/` folder.
pub struct MediaProgram {
    pub mount_idx: usize,
    pub name: String,
    pub size: u64,
}

const PRIORITY_PROGRAMS: &[&str] = &[
    "tatami", "sexshop", "spindle", "loom", "kaleidoscope", "qupid",
    "tailor", "tether", "brootlite", "flirt", "jot", "abacus",
    "mesh", "date", "gaze", "vellum", "quil", "chastity",
];

fn valid_media_program_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= sex_pdx::program_store::NAME_BYTES
        && b.iter().all(|&c| c.is_ascii_graphic() && c != b'/')
}

/// Lists all valid, non-empty regular files in `/programs` across mounted USB volumes,
/// ordered with core desktop/system programs first and deduplicated by name.
pub fn usb_programs() -> Vec<MediaProgram> {
    let mut out: Vec<MediaProgram> = Vec::new();
    let ms = mounts();
    for (idx, m) in ms.iter_mut().enumerate() {
        if !matches!(m.source, Source::Usb { .. }) {
            continue;
        }
        let Ok(entries) = with(None, m, |v, d| v.list(d, b"/programs")) else {
            continue;
        };
        for e in entries {
            if e.kind != sv::Kind::File
                || e.size == 0
                || e.size > sex_pdx::program_store::IMAGE_BYTES_MAX as u64
                || !valid_media_program_name(&e.name)
            {
                continue;
            }
            if out.iter().any(|p| p.name == e.name) {
                continue;
            }
            out.push(MediaProgram { mount_idx: idx, name: e.name, size: e.size });
        }
    }
    out.sort_by(|a, b| {
        let pa = PRIORITY_PROGRAMS.iter().position(|&p| p == a.name).unwrap_or(usize::MAX);
        let pb = PRIORITY_PROGRAMS.iter().position(|&p| p == b.name).unwrap_or(usize::MAX);
        pa.cmp(&pb).then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// Streams `/programs/<name>` from mounted USB volume `mount_idx` using caller-owned `chunk`.
pub fn stream_usb_program(
    mount_idx: usize,
    name: &[u8],
    chunk: &mut [u8],
    mut on_chunk: impl FnMut(u64, &[u8]) -> Result<(), ()>,
) -> Result<u64, ()> {
    if chunk.is_empty() {
        return Err(());
    }
    let mut path_buf = [0u8; 64];
    let Some(inner) = program_inner_path(name, &mut path_buf) else { return Err(()); };
    let m = mounts().get_mut(mount_idx).ok_or(())?;
    if !matches!(m.source, Source::Usb { .. }) {
        return Err(());
    }
    let st = with(None, m, |v, d| v.stat(d, inner)).map_err(|_| ())?;
    if st.kind == sv::Kind::Dir || st.size == 0 {
        return Err(());
    }
    let size = st.size;
    let mut done = 0u64;
    while done < size {
        let want = ((size - done) as usize).min(chunk.len());
        let got = with(None, m, |v, d| v.read(d, inner, done, &mut chunk[..want])).map_err(|_| ())?;
        if got == 0 {
            return Err(());
        }
        on_chunk(done, &chunk[..got])?;
        done += got as u64;
    }
    Ok(done)
}

