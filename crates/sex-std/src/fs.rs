// SPDX-License-Identifier: GPL-3.0-only
//! The parts of `std::fs` that std's Hermit port refuses before it ever calls this
//! crate, offered here instead.
//!
//! std's Hermit backend (library/std/src/sys/fs/hermit.rs on this toolchain) answers
//! `rename`, `remove_dir_all`, `canonicalize`, `File::sync_all`, `File::sync_data`,
//! `File::set_len` and `File::set_permissions` itself, with "unsupported" or EINVAL,
//! and `fs::copy` copies the bytes and then fails on `set_permissions`. None of them
//! reaches a `sys_*` call, so no answer here can change what `std::fs` says. A program
//! that needs them calls these, which do the same job over this crate's calls:
//!
//! ```ignore
//! use sex_std::fs::FileExt;
//! sex_std::fs::rename("draft.txt", "final.txt")?;
//! let f = std::fs::OpenOptions::new().write(true).open("final.txt")?;
//! f.truncate(10)?;   // File::set_len
//! f.fsync()?;        // File::sync_all: Files' SYNC request
//! ```
//!
//! `std::fs::read_dir` on an empty folder fails (std's Hermit backend reads "no
//! entries" as an error); [`read_dir`] here returns an empty list instead.
//!
//! Everything else in `std::fs` works as it is: `create_dir`, `create_dir_all`,
//! `remove_dir`, `remove_file`, `read_dir`, `metadata` (file type and length; modified
//! time where the volume keeps one), `read`, `write`, `OpenOptions`.
use std::io;
use std::os::hermit::hermit_abi as abi;
use std::path::{Path, PathBuf};

/// Calls a negative-error-number function and makes its answer an `io::Result`.
fn cvt(r: i32) -> io::Result<()> { if r < 0 { Err(io::Error::from_raw_os_error(-r)) } else { Ok(()) } }

fn c_path(p: &Path) -> io::Result<std::ffi::CString> {
    std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

/// `std::fs::rename`: moves a file or folder within the program's folder, replacing a
/// file already at `to`.
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    let (a, b) = (c_path(from.as_ref())?, c_path(to.as_ref())?);
    cvt(unsafe { crate::sys::sys_rename(a.as_ptr(), b.as_ptr()) })
}

/// `std::fs::copy`: copies a file's bytes; returns how many. (There are no permissions
/// to copy.)
pub fn copy(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<u64> {
    let mut reader = std::fs::File::open(from)?;
    if !reader.metadata()?.is_file() { return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file")); }
    let mut writer = std::fs::File::create(to)?;
    io::copy(&mut reader, &mut writer)
}

/// `std::fs::read_dir`, collected, and empty for an empty folder. (std's Hermit
/// `read_dir` takes "no entries" for an error, so on an empty folder it fails with
/// OS error 0; this works around that without changing what a listing holds.)
pub fn read_dir(path: impl AsRef<Path>) -> io::Result<Vec<std::fs::DirEntry>> {
    match std::fs::read_dir(path) {
        Ok(d) => d.collect(),
        Err(e) if e.raw_os_error() == Some(0) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// `std::fs::remove_dir_all`: a folder and everything in it.
pub fn remove_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path.as_ref();
    for child in read_dir(path)? {
        let r = if child.file_type()?.is_dir() { remove_dir_all(child.path()) } else { std::fs::remove_file(child.path()) };
        match r { Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e), _ => {} }
    }
    match std::fs::remove_dir(path) { Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()), r => r }
}

/// `std::fs::canonicalize`: the path from the program's folder (`/`), with `.` and
/// `..` worked out; it must exist.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let p = canonical(path.as_ref().as_os_str().as_encoded_bytes())?;
    std::fs::metadata(&p)?;
    Ok(p)
}

/// The canonical spelling of `path`, without asking whether it exists.
pub fn canonical(path: &[u8]) -> io::Result<PathBuf> {
    let r = crate::path::resolve(path).map_err(|e| match e {
        crate::path::Refused::AboveFolder => io::Error::from(io::ErrorKind::PermissionDenied),
        crate::path::Refused::NotUtf8OrNul => io::Error::from(io::ErrorKind::InvalidInput),
    })?;
    // A path the person granted this run (`@/absolute/path`) stays one: Files
    // names it that way, and `..` never climbs out of it. A relative path from a granted
    // working folder is one too.
    if path.starts_with(b"@/") && path.split(|b| *b == b'/').any(|p| p == b"..") { return Err(io::Error::from(io::ErrorKind::PermissionDenied)); }
    if r.first() == Some(&b'@') {
        let rest = r.strip_prefix(b"@").unwrap_or(&r);
        let rest = rest.strip_prefix(b"/").unwrap_or(rest);
        return Ok(PathBuf::from(format!("@/{}", String::from_utf8_lossy(rest))));
    }
    let mut s = String::from("/");
    s.push_str(&String::from_utf8_lossy(&r));
    Ok(PathBuf::from(s))
}

/// A folder held open. It names the folder itself, not a path: it goes on naming it
/// when the folder, or one above it, is renamed. Every path given to it is walked down
/// from the folder, so it reaches only what is inside: `..` that would climb out and
/// absolute paths are refused. Handing a `Dir` to a part of a program gives that part
/// this folder and nothing else.
///
/// ```ignore
/// let work = sex_std::fs::Dir::open("build")?;
/// let mut out = work.create_new("result.o")?;   // made, or AlreadyExists, in one step
/// work.rename("result.o", &work, "final.o")?;
/// ```
#[derive(Debug)]
pub struct Dir(i32);

fn inside(rel: &Path) -> io::Result<std::ffi::CString> {
    let bytes = rel.as_os_str().as_encoded_bytes();
    if bytes.first() == Some(&b'/') || bytes.first() == Some(&b'@') { return Err(io::Error::new(io::ErrorKind::PermissionDenied, "a path in a held folder is relative")); }
    c_path(rel)
}
fn fd(r: i32) -> io::Result<i32> { if r < 0 { Err(io::Error::from_raw_os_error(-r)) } else { Ok(r) } }

impl Dir {
    /// Holds the folder `path` names now.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Dir> {
        let p = c_path(path.as_ref())?;
        fd(unsafe { crate::sys::sys_open(p.as_ptr(), abi::O_RDONLY | abi::O_DIRECTORY, 0) }).map(Dir)
    }
    fn open_with(&self, rel: &Path, flags: i32) -> io::Result<i32> {
        let p = inside(rel)?;
        fd(unsafe { crate::sys::sys_openat(self.0, p.as_ptr(), flags, 0o644) })
    }
    fn file(&self, rel: &Path, flags: i32) -> io::Result<std::fs::File> {
        use std::os::hermit::io::FromRawFd;
        self.open_with(rel, flags).map(|fd| unsafe { std::fs::File::from_raw_fd(fd) })
    }
    /// A folder inside this one, held the same way.
    pub fn open_dir(&self, rel: impl AsRef<Path>) -> io::Result<Dir> { self.open_with(rel.as_ref(), abi::O_RDONLY | abi::O_DIRECTORY).map(Dir) }
    /// `File::open`: a file inside, to read.
    pub fn open_file(&self, rel: impl AsRef<Path>) -> io::Result<std::fs::File> { self.file(rel.as_ref(), abi::O_RDONLY) }
    /// `File::create`: a file inside, made or emptied, to write.
    pub fn create(&self, rel: impl AsRef<Path>) -> io::Result<std::fs::File> { self.file(rel.as_ref(), abi::O_WRONLY | abi::O_CREAT | abi::O_TRUNC) }
    /// `File::create_new`: makes the file, or fails with `AlreadyExists`; nothing can
    /// take the name in between.
    pub fn create_new(&self, rel: impl AsRef<Path>) -> io::Result<std::fs::File> { self.file(rel.as_ref(), abi::O_RDWR | abi::O_CREAT | abi::O_EXCL) }
    /// A file inside, to add to its end; made if it is not there.
    pub fn append(&self, rel: impl AsRef<Path>) -> io::Result<std::fs::File> { self.file(rel.as_ref(), abi::O_WRONLY | abi::O_CREAT | abi::O_APPEND) }
    pub fn create_dir(&self, rel: impl AsRef<Path>) -> io::Result<()> {
        let p = inside(rel.as_ref())?;
        cvt(unsafe { crate::sys::sys_mkdirat(self.0, p.as_ptr(), 0o755) })
    }
    pub fn remove_file(&self, rel: impl AsRef<Path>) -> io::Result<()> {
        let p = inside(rel.as_ref())?;
        cvt(unsafe { crate::sys::sys_unlinkat(self.0, p.as_ptr(), 0) })
    }
    /// Removes an empty folder inside.
    pub fn remove_dir(&self, rel: impl AsRef<Path>) -> io::Result<()> {
        let p = inside(rel.as_ref())?;
        cvt(unsafe { crate::sys::sys_unlinkat(self.0, p.as_ptr(), crate::sys::AT_REMOVEDIR) })
    }
    /// Moves `from` inside this folder to `to` inside `to_dir`, replacing a file there.
    pub fn rename(&self, from: impl AsRef<Path>, to_dir: &Dir, to: impl AsRef<Path>) -> io::Result<()> {
        let (a, b) = (inside(from.as_ref())?, inside(to.as_ref())?);
        cvt(unsafe { crate::sys::sys_renameat(self.0, a.as_ptr(), to_dir.0, b.as_ptr()) })
    }
    /// Whether `rel` (empty: this folder) is a folder, and its length in bytes.
    pub fn kind_and_len(&self, rel: impl AsRef<Path>) -> io::Result<(bool, u64)> {
        let p = inside(rel.as_ref())?;
        let mut st: abi::stat = unsafe { core::mem::zeroed() };
        cvt(unsafe { crate::sys::sys_fstatat(self.0, p.as_ptr(), &mut st, 0) })?;
        Ok((st.st_mode & abi::S_IFMT == abi::S_IFDIR, st.st_size as u64))
    }
    /// The names in this folder, as they are now.
    pub fn names(&self) -> io::Result<Vec<String>> {
        crate::sys::names_in(self.0).map_err(|e| io::Error::from_raw_os_error(-e))
    }
}
impl Drop for Dir {
    fn drop(&mut self) { crate::sys::sys_close(self.0); }
}

/// What `std::fs::File` cannot do on this target by itself.
pub trait FileExt {
    /// `File::sync_all` / `sync_data`: everything the program wrote is durable when
    /// this returns (Files commits all of a program's writes at once).
    fn fsync(&self) -> io::Result<()>;
    /// `File::set_len`: cuts the file to `len` bytes, or extends it with zeros.
    fn truncate(&self, len: u64) -> io::Result<()>;
}

impl FileExt for std::fs::File {
    fn fsync(&self) -> io::Result<()> {
        use std::os::hermit::io::AsRawFd;
        cvt(crate::sys::sys_fsync(self.as_raw_fd()))
    }
    fn truncate(&self, len: u64) -> io::Result<()> {
        use std::os::hermit::io::AsRawFd;
        let len = i64::try_from(len).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        cvt(crate::sys::sys_ftruncate(self.as_raw_fd(), len))
    }
}
