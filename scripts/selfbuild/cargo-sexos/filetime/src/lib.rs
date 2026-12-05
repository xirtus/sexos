// SPDX-License-Identifier: GPL-3.0-only
//! `filetime` for the native SexOS cargo: the same public names, over `std::fs::FileTimes`.
//! SexOS files keep a modification time in whole seconds; access time reads as the same.
use std::fs::{File, FileTimes, Metadata, OpenOptions};
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileTime {
    seconds: i64,
    nanos: u32,
}

impl FileTime {
    pub const fn zero() -> FileTime {
        FileTime { seconds: 0, nanos: 0 }
    }
    pub fn now() -> FileTime {
        Self::from_system_time(SystemTime::now())
    }
    pub const fn from_unix_time(seconds: i64, nanos: u32) -> FileTime {
        FileTime { seconds, nanos }
    }
    pub fn from_system_time(time: SystemTime) -> FileTime {
        match time.duration_since(UNIX_EPOCH) {
            Ok(after) => FileTime { seconds: after.as_secs() as i64, nanos: after.subsec_nanos() },
            Err(before) => {
                let before = before.duration();
                if before.subsec_nanos() == 0 {
                    FileTime { seconds: -(before.as_secs() as i64), nanos: 0 }
                } else {
                    FileTime { seconds: -(before.as_secs() as i64) - 1, nanos: 1_000_000_000 - before.subsec_nanos() }
                }
            }
        }
    }
    pub fn from_last_modification_time(meta: &Metadata) -> FileTime {
        meta.modified().map(Self::from_system_time).unwrap_or(Self::zero())
    }
    pub fn from_last_access_time(meta: &Metadata) -> FileTime {
        meta.accessed().map(Self::from_system_time).unwrap_or_else(|_| Self::from_last_modification_time(meta))
    }
    pub fn from_creation_time(meta: &Metadata) -> Option<FileTime> {
        meta.created().ok().map(Self::from_system_time)
    }
    pub const fn seconds(&self) -> i64 {
        self.seconds
    }
    pub const fn unix_seconds(&self) -> i64 {
        self.seconds
    }
    pub const fn nanoseconds(&self) -> u32 {
        self.nanos
    }
    fn system_time(&self) -> SystemTime {
        if self.seconds >= 0 {
            UNIX_EPOCH + Duration::new(self.seconds as u64, self.nanos)
        } else {
            UNIX_EPOCH - Duration::from_secs(self.seconds.unsigned_abs()) + Duration::from_nanos(self.nanos as u64)
        }
    }
}

impl From<SystemTime> for FileTime {
    fn from(time: SystemTime) -> FileTime {
        FileTime::from_system_time(time)
    }
}

impl std::fmt::Display for FileTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{:09}s", self.seconds, self.nanos)
    }
}

fn set(file: &File, atime: Option<FileTime>, mtime: Option<FileTime>) -> io::Result<()> {
    let mut times = FileTimes::new();
    if let Some(mtime) = mtime {
        times = times.set_modified(mtime.system_time());
    }
    if let Some(atime) = atime {
        times = times.set_accessed(atime.system_time());
    }
    file.set_times(times)
}

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).open(path)
}

pub fn set_file_times<P: AsRef<Path>>(p: P, atime: FileTime, mtime: FileTime) -> io::Result<()> {
    set(&open(p.as_ref())?, Some(atime), Some(mtime))
}
pub fn set_file_mtime<P: AsRef<Path>>(p: P, mtime: FileTime) -> io::Result<()> {
    set(&open(p.as_ref())?, None, Some(mtime))
}
pub fn set_file_atime<P: AsRef<Path>>(p: P, atime: FileTime) -> io::Result<()> {
    set(&open(p.as_ref())?, Some(atime), None)
}
pub fn set_file_handle_times(f: &File, atime: Option<FileTime>, mtime: Option<FileTime>) -> io::Result<()> {
    set(f, atime, mtime)
}
/// SexOS has no symbolic links to stamp separately: this stamps the named file.
pub fn set_symlink_file_times<P: AsRef<Path>>(p: P, atime: FileTime, mtime: FileTime) -> io::Result<()> {
    set_file_times(p, atime, mtime)
}
