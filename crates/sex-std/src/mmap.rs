// SPDX-License-Identifier: GPL-3.0-only
//! Files as memory: what `mmap` gives a compiler or linker reading its inputs.
//!
//! A map is the file's bytes read into this run's own pages (page-aligned, zero past the
//! end of the file), so it costs the file's size in memory and the time to read it once;
//! nothing here needs the kernel. A read-only or private map never changes the file. A
//! shared map's bytes are written back by [`Map::flush`] and when it is dropped, which is
//! when a linker's mapped output file gets its content. Changes other programs make to
//! the file after the map was made are not seen.
//!
//! `crates/sex-memmap2` is the `memmap2` crate's API over this, for programs that use
//! that crate unchanged (`[patch.crates-io] memmap2 = { path = ".../crates/sex-memmap2" }`).
//! sex-libc's `mmap` does the same for C.
use std::io;
use std::os::fd::RawFd;

const PAGE: usize = 4096;

/// What a shared map writes back to: a copy of the file's descriptor, and where the map
/// starts in the file.
struct Back { fd: RawFd, offset: u64 }

pub struct Map {
    at: core::ptr::NonNull<u8>,
    len: usize,
    back: Option<Back>,
}
// The bytes are this map's own.
unsafe impl Send for Map {}
unsafe impl Sync for Map {}

fn layout(len: usize) -> io::Result<std::alloc::Layout> {
    std::alloc::Layout::from_size_align(len.max(1).next_multiple_of(PAGE), PAGE).map_err(|_| io::ErrorKind::OutOfMemory.into())
}
fn os(e: isize) -> io::Error { io::Error::from_raw_os_error(-e as i32) }

impl Map {
    /// `len` zeroed bytes that belong to no file.
    pub fn anon(len: usize) -> io::Result<Map> {
        let at = unsafe { std::alloc::alloc_zeroed(layout(len)?) };
        let at = core::ptr::NonNull::new(at).ok_or(io::ErrorKind::OutOfMemory)?;
        Ok(Map { at, len, back: None })
    }
    /// The bytes of the open file `fd` from `offset` on: `len` of them, or to the file's
    /// end. Writing to the map never changes the file.
    pub fn file(fd: RawFd, offset: u64, len: Option<usize>) -> io::Result<Map> {
        let len = match len {
            Some(n) => n,
            None => usize::try_from(crate::sys::file_len(fd).map_err(|e| os(e as isize))?.saturating_sub(offset)).map_err(|_| io::ErrorKind::OutOfMemory)?,
        };
        let mut map = Map::anon(len)?;
        let bytes = map.as_mut_slice();
        let mut done = 0;
        while done < len {
            let n = unsafe { crate::sys::sys_pread(fd, bytes[done..].as_mut_ptr(), len - done, (offset + done as u64) as i64) };
            if n < 0 { return Err(os(n)); }
            // Past the file's end: zeroes, as a mapping shows.
            if n == 0 { break; }
            done += n as usize;
        }
        Ok(map)
    }
    /// [`Map::file`], and what is written to the map goes back to the file at
    /// [`Map::flush`] and when the map is dropped. The file must be open for writing.
    pub fn file_shared(fd: RawFd, offset: u64, len: Option<usize>) -> io::Result<Map> {
        let probe = unsafe { crate::sys::sys_pwrite(fd, core::ptr::null(), 0, offset as i64) };
        if probe < 0 { return Err(io::ErrorKind::PermissionDenied.into()); }
        let mut map = Map::file(fd, offset, len)?;
        let copy = crate::sys::sys_dup(fd);
        if copy < 0 { return Err(os(copy as isize)); }
        map.back = Some(Back { fd: copy, offset });
        Ok(map)
    }
    pub fn len(&self) -> usize { self.len }
    pub fn is_empty(&self) -> bool { self.len == 0 }
    pub fn as_ptr(&self) -> *const u8 { self.at.as_ptr() }
    pub fn as_mut_ptr(&mut self) -> *mut u8 { self.at.as_ptr() }
    pub fn as_slice(&self) -> &[u8] { unsafe { core::slice::from_raw_parts(self.at.as_ptr(), self.len) } }
    pub fn as_mut_slice(&mut self) -> &mut [u8] { unsafe { core::slice::from_raw_parts_mut(self.at.as_ptr(), self.len) } }
    /// Writes a shared map's bytes `at..at + len` back to its file; nothing for others.
    pub fn flush_range(&self, at: usize, len: usize) -> io::Result<()> {
        let Some(back) = &self.back else { return Ok(()) };
        let bytes = self.as_slice().get(at..at.saturating_add(len).min(self.len)).unwrap_or(&[]);
        let mut done = 0;
        while done < bytes.len() {
            let n = unsafe { crate::sys::sys_pwrite(back.fd, bytes[done..].as_ptr(), bytes.len() - done, (back.offset + (at + done) as u64) as i64) };
            if n <= 0 { return Err(if n < 0 { os(n) } else { io::ErrorKind::WriteZero.into() }); }
            done += n as usize;
        }
        Ok(())
    }
    /// Writes a shared map back to its file.
    pub fn flush(&self) -> io::Result<()> { self.flush_range(0, self.len) }
    /// The map no longer writes back to its file (it was flushed, or its changes are
    /// not wanted).
    pub fn detach(&mut self) { if let Some(back) = self.back.take() { crate::sys::sys_close(back.fd); } }
}
impl Drop for Map {
    fn drop(&mut self) {
        if self.back.is_some() { let _ = self.flush(); self.detach(); }
        if let Ok(l) = layout(self.len) { unsafe { std::alloc::dealloc(self.at.as_ptr(), l) } }
    }
}
impl core::ops::Deref for Map { type Target = [u8]; fn deref(&self) -> &[u8] { self.as_slice() } }
impl core::ops::DerefMut for Map { fn deref_mut(&mut self) -> &mut [u8] { self.as_mut_slice() } }
