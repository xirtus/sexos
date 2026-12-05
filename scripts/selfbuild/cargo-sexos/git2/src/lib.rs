// SPDX-License-Identifier: GPL-3.0-only
//! Stand-in for `git2` in the native SexOS cargo (no libgit2, no C code). It keeps the few
//! names cargo's remaining code mentions; every repository operation reports "unsupported",
//! which cargo already treats as "this folder is not a git repository".
use std::fmt;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    GenericError,
    NotFound,
    Certificate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    None,
    Os,
    Net,
    Zlib,
    Http,
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    message: String,
}

impl Error {
    pub fn from_str(message: &str) -> Error {
        Error { message: message.to_owned() }
    }
    fn unsupported() -> Error {
        Error::from_str("git is not available in the native SexOS cargo")
    }
    pub fn code(&self) -> ErrorCode {
        ErrorCode::GenericError
    }
    pub fn class(&self) -> ErrorClass {
        ErrorClass::Invalid
    }
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// A 20-byte object id written as 40 hexadecimal digits.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Oid([u8; 20]);

impl Oid {
    pub fn from_str(text: &str) -> Result<Oid, Error> {
        let digits = text.as_bytes();
        if digits.len() != 40 {
            return Err(Error::from_str("an object id is 40 hexadecimal digits"));
        }
        let mut raw = [0u8; 20];
        for (index, pair) in digits.chunks(2).enumerate() {
            let hex = |digit: u8| (digit as char).to_digit(16).ok_or_else(|| Error::from_str("an object id is 40 hexadecimal digits"));
            raw[index] = (hex(pair[0])? * 16 + hex(pair[1])?) as u8;
        }
        Ok(Oid(raw))
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl std::str::FromStr for Oid {
    type Err = Error;
    fn from_str(text: &str) -> Result<Oid, Error> {
        Oid::from_str(text)
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Never constructed: there is no git library behind it.
pub enum Repository {}

impl Repository {
    pub fn init<P: AsRef<Path>>(_path: P) -> Result<Repository, Error> {
        Err(Error::unsupported())
    }
    pub fn discover<P: AsRef<Path>>(_path: P) -> Result<Repository, Error> {
        Err(Error::unsupported())
    }
    pub fn open<P: AsRef<Path>>(_path: P) -> Result<Repository, Error> {
        Err(Error::unsupported())
    }
    pub fn workdir(&self) -> Option<&Path> {
        match *self {}
    }
    pub fn statuses(&self, _options: Option<&mut StatusOptions>) -> Result<Statuses, Error> {
        match *self {}
    }
    pub fn is_path_ignored<P: AsRef<Path>>(&self, _path: P) -> Result<bool, Error> {
        match *self {}
    }
    pub fn status_should_ignore(&self, _path: &Path) -> Result<bool, Error> {
        match *self {}
    }
    pub fn status_file(&self, _path: &Path) -> Result<Status, Error> {
        match *self {}
    }
}

/// Never constructed.
pub enum Config {}

impl Config {
    pub fn open_default() -> Result<Config, Error> {
        Err(Error::unsupported())
    }
    pub fn get_string(&self, _name: &str) -> Result<String, Error> {
        match *self {}
    }
}

#[derive(Default)]
pub struct StatusOptions;

impl StatusOptions {
    pub fn new() -> StatusOptions {
        StatusOptions
    }
    pub fn include_untracked(&mut self, _include: bool) -> &mut StatusOptions {
        self
    }
    pub fn include_ignored(&mut self, _include: bool) -> &mut StatusOptions {
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status(u32);

impl Status {
    pub const CURRENT: Status = Status(0);
    pub const INDEX_NEW: Status = Status(1 << 0);
    pub const INDEX_MODIFIED: Status = Status(1 << 1);
    pub const INDEX_DELETED: Status = Status(1 << 2);
    pub const INDEX_RENAMED: Status = Status(1 << 3);
    pub const INDEX_TYPECHANGE: Status = Status(1 << 4);
    pub const WT_NEW: Status = Status(1 << 7);
    pub const IGNORED: Status = Status(1 << 14);
}

pub struct StatusEntry {
    path: String,
    status: Status,
}

impl StatusEntry {
    pub fn path(&self) -> Result<&str, std::str::Utf8Error> {
        Ok(&self.path)
    }
    pub fn status(&self) -> Status {
        self.status
    }
}

pub struct Statuses(Vec<StatusEntry>);

impl Statuses {
    pub fn iter(&self) -> std::slice::Iter<'_, StatusEntry> {
        self.0.iter()
    }
}

pub struct Version;

impl Version {
    pub fn get() -> Version {
        Version
    }
    pub fn libgit2_version(&self) -> (u32, u32, u32) {
        (0, 0, 0)
    }
    pub fn crate_version(&self) -> &'static str {
        "none"
    }
    pub fn vendored(&self) -> bool {
        false
    }
}

pub mod opts {
    /// # Safety
    /// Nothing happens: there is no libgit2 to configure.
    pub unsafe fn set_verify_owner_validation(_enabled: bool) -> Result<(), super::Error> {
        Ok(())
    }
}
