// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The `memmap2` crate's API for SexOS programs (x86_64-sex-std.json), so a program that
//! maps files with memmap2 (rustc, cargo, the wild linker, ripgrep) builds unchanged:
//!
//! ```toml
//! [patch.crates-io]
//! memmap2 = { path = "/path/to/sexos/crates/sex-memmap2" }
//! ```
//!
//! Maps are `sex_std::mmap` maps: the file's bytes read into the program's own pages.
//! [`Mmap`] and the copy maps never change the file; [`MmapMut`] from `map_mut` writes
//! its bytes back on `flush` and when dropped. `advise`, `lock` and the like succeed and
//! do nothing: there is no pager to advise. What is not here (`remap`, huge pages, `map_exec`
//! as executable code) is left out rather than faked; executable memory is
//! `sex_app::code`.
#![cfg(target_os = "hermit")]
use sex_std::mmap::Map;
use std::io;
use std::os::fd::{AsRawFd, RawFd};

/// What a map can be made from: a file by reference, or a raw descriptor.
pub trait MmapAsRawDesc { fn as_raw_desc(&self) -> RawFd; }
impl MmapAsRawDesc for RawFd { fn as_raw_desc(&self) -> RawFd { *self } }
impl<T: AsRawFd> MmapAsRawDesc for &T { fn as_raw_desc(&self) -> RawFd { self.as_raw_fd() } }

#[derive(Clone, Debug, Default)]
pub struct MmapOptions { offset: u64, len: Option<usize> }

impl MmapOptions {
    pub fn new() -> MmapOptions { MmapOptions::default() }
    pub fn offset(&mut self, offset: u64) -> &mut Self { self.offset = offset; self }
    pub fn len(&mut self, len: usize) -> &mut Self { self.len = Some(len); self }
    /// No pager: every map is read in full when made.
    pub fn populate(&mut self) -> &mut Self { self }
    pub fn stack(&mut self) -> &mut Self { self }
    pub fn no_reserve_swap(&mut self) -> &mut Self { self }
    pub fn huge(&mut self, _page_bits: Option<u8>) -> &mut Self { self }

    /// # Safety
    /// As memmap2's: none of it applies here (the map is this program's own copy), and
    /// the signature is kept.
    pub unsafe fn map<T: MmapAsRawDesc>(&self, file: T) -> io::Result<Mmap> {
        Map::file(file.as_raw_desc(), self.offset, self.len).map(|inner| Mmap { inner })
    }
    /// # Safety
    /// See [`MmapOptions::map`].
    pub unsafe fn map_copy<T: MmapAsRawDesc>(&self, file: T) -> io::Result<MmapMut> {
        Map::file(file.as_raw_desc(), self.offset, self.len).map(|inner| MmapMut { inner })
    }
    /// # Safety
    /// See [`MmapOptions::map`].
    pub unsafe fn map_copy_read_only<T: MmapAsRawDesc>(&self, file: T) -> io::Result<Mmap> {
        unsafe { self.map(file) }
    }
    /// # Safety
    /// See [`MmapOptions::map`]. The file gets the map's bytes at `flush` and at drop.
    pub unsafe fn map_mut<T: MmapAsRawDesc>(&self, file: T) -> io::Result<MmapMut> {
        Map::file_shared(file.as_raw_desc(), self.offset, self.len).map(|inner| MmapMut { inner })
    }
    pub fn map_anon(&self) -> io::Result<MmapMut> {
        Map::anon(self.len.unwrap_or(0)).map(|inner| MmapMut { inner })
    }
}

/// Advice about how a map will be used. There is no pager to tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Advice { Normal, Random, Sequential, WillNeed, DontFork, DoFork, Mergeable, Unmergeable, HugePage, NoHugePage, DontDump, DoDump, PopulateRead, PopulateWrite }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UncheckedAdvice { DontNeed, Free, Remove }

macro_rules! common {
    ($name:ident) => {
        impl $name {
            pub fn advise(&self, _advice: Advice) -> io::Result<()> { Ok(()) }
            pub fn advise_range(&self, _advice: Advice, _offset: usize, _len: usize) -> io::Result<()> { Ok(()) }
            /// # Safety
            /// Kept from memmap2; nothing is done.
            pub unsafe fn unchecked_advise(&self, _advice: UncheckedAdvice) -> io::Result<()> { Ok(()) }
            pub fn lock(&self) -> io::Result<()> { Ok(()) }
            pub fn unlock(&self) -> io::Result<()> { Ok(()) }
        }
        impl std::ops::Deref for $name { type Target = [u8]; fn deref(&self) -> &[u8] { self.inner.as_slice() } }
        impl AsRef<[u8]> for $name { fn as_ref(&self) -> &[u8] { self.inner.as_slice() } }
        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct(stringify!($name)).field("ptr", &self.inner.as_ptr()).field("len", &self.inner.len()).finish()
            }
        }
    };
}

/// A read-only map.
pub struct Mmap { inner: Map }
common!(Mmap);
impl Mmap {
    /// # Safety
    /// See [`MmapOptions::map`].
    pub unsafe fn map<T: MmapAsRawDesc>(file: T) -> io::Result<Mmap> { unsafe { MmapOptions::new().map(file) } }
    pub fn make_mut(self) -> io::Result<MmapMut> { Ok(MmapMut { inner: self.inner }) }
}

/// A writable map: anonymous, a private copy of a file, or (`map_mut`) one written back
/// to its file.
pub struct MmapMut { inner: Map }
common!(MmapMut);
impl MmapMut {
    /// # Safety
    /// See [`MmapOptions::map_mut`].
    pub unsafe fn map_mut<T: MmapAsRawDesc>(file: T) -> io::Result<MmapMut> { unsafe { MmapOptions::new().map_mut(file) } }
    pub fn map_anon(len: usize) -> io::Result<MmapMut> { MmapOptions::new().len(len).map_anon() }
    pub fn flush(&self) -> io::Result<()> { self.inner.flush() }
    pub fn flush_async(&self) -> io::Result<()> { self.inner.flush() }
    pub fn flush_range(&self, offset: usize, len: usize) -> io::Result<()> { self.inner.flush_range(offset, len) }
    pub fn flush_async_range(&self, offset: usize, len: usize) -> io::Result<()> { self.inner.flush_range(offset, len) }
    /// The map as it is now, read-only: a map of a file is written back first, and no more.
    pub fn make_read_only(mut self) -> io::Result<Mmap> {
        self.inner.flush()?;
        self.inner.detach();
        Ok(Mmap { inner: self.inner })
    }
}
impl std::ops::DerefMut for MmapMut { fn deref_mut(&mut self) -> &mut [u8] { self.inner.as_mut_slice() } }
impl AsMut<[u8]> for MmapMut { fn as_mut(&mut self) -> &mut [u8] { self.inner.as_mut_slice() } }

/// A raw view, for code that wants a pointer and a length.
pub struct MmapRaw { inner: Map }
impl MmapRaw {
    pub fn map_raw<T: MmapAsRawDesc>(file: T) -> io::Result<MmapRaw> { Map::file_shared(file.as_raw_desc(), 0, None).map(|inner| MmapRaw { inner }) }
    pub fn as_ptr(&self) -> *const u8 { self.inner.as_ptr() }
    pub fn as_mut_ptr(&self) -> *mut u8 { self.inner.as_ptr() as *mut u8 }
    pub fn len(&self) -> usize { self.inner.len() }
    pub fn flush(&self) -> io::Result<()> { self.inner.flush() }
}
impl From<Mmap> for MmapRaw { fn from(m: Mmap) -> MmapRaw { MmapRaw { inner: m.inner } } }
impl From<MmapMut> for MmapRaw { fn from(m: MmapMut) -> MmapRaw { MmapRaw { inner: m.inner } } }
