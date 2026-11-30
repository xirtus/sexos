# SPDX-License-Identifier: GPL-3.0-only
"""std::fs for SexOS: what std's Hermit file backend (std/src/sys/fs/hermit.rs) refuses
without asking the program's library, answered by crates/sex-std instead.

scripts/sex_std_source.py applies EDITS to the copy of std it builds: each is
(file under library/, text that must occur exactly once, its replacement). When the
toolchain moves and a text no longer matches, the build stops and says which.

After them, unchanged programs get: `fs::rename`, `File::sync_all`/`sync_data`,
`File::set_len`, `File::set_modified`/`set_times`, `File::lock`/`lock_shared`/`try_lock`/
`try_lock_shared`/`unlock`, `File::try_clone`, `fs::canonicalize`, `fs::remove_dir_all`,
`fs::read_dir` of an empty folder, `std::io::pipe`, and `set_permissions` as a no-op that succeeds (there
are no permission bits to keep: what a program may reach is its grants)."""
FS='std/src/sys/fs/hermit.rs'
FD='std/src/sys/fd/hermit.rs'
PIPE='std/src/sys/pipe/mod.rs'
EDITS=[
(FS,'''#[derive(Debug)]
pub struct File(FileDesc);
''','''// SexOS (patches/rust-std/fs_sexos.py): answered by crates/sex-std.
mod sexos {
    use crate::ffi::c_char;
    unsafe extern "C" {
        pub fn sys_rename(from: *const c_char, to: *const c_char) -> i32;
        pub fn sys_fsync(fd: i32) -> i32;
        pub fn sys_ftruncate(fd: i32, size: i64) -> i32;
        pub fn sys_sexos_flock(fd: i32, op: i32) -> i32;
        pub fn sys_sexos_set_mtime(name: *const c_char, seconds: i64) -> i32;
        pub fn sys_sexos_fset_mtime(fd: i32, seconds: i64) -> i32;
        pub fn sys_sexos_canonical(name: *const c_char, out: *mut u8, len: usize) -> isize;
    }
    pub const LOCK_SH: i32 = 1;
    pub const LOCK_EX: i32 = 2;
    pub const LOCK_NB: i32 = 4;
    pub const LOCK_UN: i32 = 8;
}
fn sexos_seconds(t: SystemTime) -> i64 {
    match t.sub_time(&crate::sys::time::UNIX_EPOCH) { Ok(d) => d.as_secs() as i64, Err(_) => 0 }
}
fn sexos_try_lock(fd: RawFd, op: i32) -> Result<(), TryLockError> {
    match cvt(unsafe { sexos::sys_sexos_flock(fd, op | sexos::LOCK_NB) }) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::WouldBlock => Err(TryLockError::WouldBlock),
        Err(e) => Err(TryLockError::Error(e)),
    }
}

#[derive(Debug)]
pub struct File(FileDesc);
'''),
(FS,'''#[derive(Copy, Clone, Debug, Default)]
pub struct FileTimes {}
''','''#[derive(Copy, Clone, Debug, Default)]
pub struct FileTimes {
    modified: Option<SystemTime>,
}
'''),
(FS,'''    pub fn set_readonly(&mut self, _readonly: bool) {
        unimplemented!()
    }
''','''    pub fn set_readonly(&mut self, readonly: bool) {
        if readonly { self.mode &= !0o222 } else { self.mode |= 0o222 }
    }
'''),
(FS,'''    pub fn set_modified(&mut self, _t: SystemTime) {}
''','''    pub fn set_modified(&mut self, t: SystemTime) {
        self.modified = Some(t);
    }
'''),
(FS,'''    pub fn fsync(&self) -> io::Result<()> {
        Err(Error::from_raw_os_error(22))
    }
''','''    pub fn fsync(&self) -> io::Result<()> {
        cvt(unsafe { sexos::sys_fsync(self.as_raw_fd()) }).map(|_| ())
    }
'''),
(FS,'''    pub fn lock(&self) -> io::Result<()> {
        unsupported()
    }

    pub fn lock_shared(&self) -> io::Result<()> {
        unsupported()
    }

    pub fn try_lock(&self) -> Result<(), TryLockError> {
        Err(TryLockError::Error(unsupported_err()))
    }

    pub fn try_lock_shared(&self) -> Result<(), TryLockError> {
        Err(TryLockError::Error(unsupported_err()))
    }

    pub fn unlock(&self) -> io::Result<()> {
        unsupported()
    }

    pub fn truncate(&self, _size: u64) -> io::Result<()> {
        Err(Error::from_raw_os_error(22))
    }
''','''    pub fn lock(&self) -> io::Result<()> {
        cvt(unsafe { sexos::sys_sexos_flock(self.as_raw_fd(), sexos::LOCK_EX) }).map(|_| ())
    }

    pub fn lock_shared(&self) -> io::Result<()> {
        cvt(unsafe { sexos::sys_sexos_flock(self.as_raw_fd(), sexos::LOCK_SH) }).map(|_| ())
    }

    pub fn try_lock(&self) -> Result<(), TryLockError> {
        sexos_try_lock(self.as_raw_fd(), sexos::LOCK_EX)
    }

    pub fn try_lock_shared(&self) -> Result<(), TryLockError> {
        sexos_try_lock(self.as_raw_fd(), sexos::LOCK_SH)
    }

    pub fn unlock(&self) -> io::Result<()> {
        cvt(unsafe { sexos::sys_sexos_flock(self.as_raw_fd(), sexos::LOCK_UN) }).map(|_| ())
    }

    pub fn truncate(&self, size: u64) -> io::Result<()> {
        let size = i64::try_from(size).map_err(|_| Error::from(ErrorKind::InvalidInput))?;
        cvt(unsafe { sexos::sys_ftruncate(self.as_raw_fd(), size) }).map(|_| ())
    }
'''),
(FS,'''    pub fn duplicate(&self) -> io::Result<File> {
        Err(Error::from_raw_os_error(22))
    }

    pub fn set_permissions(&self, _perm: FilePermissions) -> io::Result<()> {
        Err(Error::from_raw_os_error(22))
    }

    pub fn set_times(&self, _times: FileTimes) -> io::Result<()> {
        Err(Error::from_raw_os_error(22))
    }
''','''    pub fn duplicate(&self) -> io::Result<File> {
        self.0.duplicate().map(File)
    }

    pub fn set_permissions(&self, _perm: FilePermissions) -> io::Result<()> {
        Ok(())
    }

    pub fn set_times(&self, times: FileTimes) -> io::Result<()> {
        match times.modified {
            Some(t) => cvt(unsafe { sexos::sys_sexos_fset_mtime(self.as_raw_fd(), sexos_seconds(t)) }).map(|_| ()),
            None => Ok(()),
        }
    }
'''),
(FS,'''        if readlen > 0 {
            // shrink down to the minimal size''','''        if readlen >= 0 {
            // shrink down to the minimal size (SexOS: none at all for an empty folder)'''),
(FS,'''pub fn rename(_old: &Path, _new: &Path) -> io::Result<()> {
    unsupported()
}

pub fn set_perm(_p: &Path, _perm: FilePermissions) -> io::Result<()> {
    Err(Error::from_raw_os_error(22))
}

pub fn set_times(_p: &Path, _times: FileTimes) -> io::Result<()> {
    Err(Error::from_raw_os_error(22))
}

pub fn set_times_nofollow(_p: &Path, _times: FileTimes) -> io::Result<()> {
    Err(Error::from_raw_os_error(22))
}
''','''pub fn rename(old: &Path, new: &Path) -> io::Result<()> {
    run_path_with_cstr(old, &|old| {
        run_path_with_cstr(new, &|new| {
            cvt(unsafe { sexos::sys_rename(old.as_ptr(), new.as_ptr()) }).map(|_| ())
        })
    })
}

pub fn set_perm(p: &Path, _perm: FilePermissions) -> io::Result<()> {
    stat(p).map(|_| ())
}

pub fn set_times(p: &Path, times: FileTimes) -> io::Result<()> {
    match times.modified {
        Some(t) => run_path_with_cstr(p, &|p| {
            cvt(unsafe { sexos::sys_sexos_set_mtime(p.as_ptr(), sexos_seconds(t)) }).map(|_| ())
        }),
        None => stat(p).map(|_| ()),
    }
}

pub fn set_times_nofollow(p: &Path, times: FileTimes) -> io::Result<()> {
    set_times(p, times)
}
'''),
(FS,'''pub fn remove_dir_all(_path: &Path) -> io::Result<()> {
    unsupported()
}
''','''pub use crate::sys::fs::common::remove_dir_all;
'''),
(FS,'''pub fn canonicalize(_p: &Path) -> io::Result<PathBuf> {
    unsupported()
}''','''pub fn canonicalize(p: &Path) -> io::Result<PathBuf> {
    run_path_with_cstr(p, &|p| {
        let mut out = vec![0u8; 4096];
        let n = cvt(unsafe { sexos::sys_sexos_canonical(p.as_ptr(), out.as_mut_ptr(), out.len()) })?;
        out.truncate(n as usize);
        Ok(PathBuf::from(OsString::from_vec(out)))
    })
}'''),
(FD,'''    pub fn duplicate_path(&self, _path: &[u8]) -> io::Result<FileDesc> {
        unsupported()
    }
''','''    pub fn duplicate_path(&self, _path: &[u8]) -> io::Result<FileDesc> {
        // SexOS (patches/rust-std/fs_sexos.py): crates/sex-std's `sys_dup`.
        unsafe extern "C" {
            fn sys_dup(fd: i32) -> i32;
        }
        let fd = cvt(unsafe { sys_dup(self.as_raw_fd()) })?;
        Ok(unsafe { FileDesc::from_raw_fd(fd) })
    }

    /// SexOS: `std::io::pipe` ends are descriptors (sys/pipe).
    pub fn try_clone(&self) -> io::Result<FileDesc> {
        self.duplicate()
    }
'''),
(PIPE,'''    _ => {
        mod unsupported;
        pub use unsupported::{Pipe, pipe};
    }''','''    target_os = "hermit" => {
        // SexOS (patches/rust-std/fs_sexos.py): a pipe inside the program, kept by
        // crates/sex-std (`sys_sexos_pipe`); either end can be a child's stream.
        mod sexos {
            use crate::io;
            use crate::os::fd::FromRawFd;
            use crate::sys::fd::FileDesc;

            pub type Pipe = FileDesc;

            pub fn pipe() -> io::Result<(Pipe, Pipe)> {
                unsafe extern "C" {
                    fn sys_sexos_pipe(fds: *mut i32) -> i32;
                }
                let mut fds = [0i32; 2];
                let r = unsafe { sys_sexos_pipe(fds.as_mut_ptr()) };
                if r < 0 {
                    return Err(io::Error::from_raw_os_error(-r));
                }
                Ok(unsafe { (Pipe::from_raw_fd(fds[0]), Pipe::from_raw_fd(fds[1])) })
            }
        }
        pub use sexos::{Pipe, pipe};
    }
    _ => {
        mod unsupported;
        pub use unsupported::{Pipe, pipe};
    }'''),
]
