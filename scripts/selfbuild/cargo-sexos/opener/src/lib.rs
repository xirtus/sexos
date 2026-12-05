// SPDX-License-Identifier: GPL-3.0-only
//! Stand-in for `opener` in the native SexOS cargo: `cargo doc --open` and similar report
//! that nothing was opened (opening a document in an app is a later piece).
use std::ffi::OsStr;
use std::fmt;

#[derive(Debug)]
pub struct OpenError;

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("opening a file in its app is not available in the native SexOS cargo yet")
    }
}

impl std::error::Error for OpenError {}

pub fn open<P: AsRef<OsStr>>(_path: P) -> Result<(), OpenError> {
    Err(OpenError)
}
