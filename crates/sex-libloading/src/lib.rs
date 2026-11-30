// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The `libloading` crate's API for SexOS programs (x86_64-sex-std.json), so a program
//! that loads shared objects with libloading (rustc for procedural macros and code
//! generators, plugin hosts) builds unchanged:
//!
//! ```toml
//! [patch.crates-io]
//! libloading = { path = "/path/to/sexos/crates/sex-libloading" }
//! ```
//!
//! A [`Library`] is a `sex_std::dl::Library`: a position-independent ELF shared object
//! loaded into this program, its code pages sealed read and execute. What such a file
//! must be is in `crates/sex-std/src/dl.rs` (general-dynamic thread-locals, no text
//! relocations, its imports found in this program). `os::unix` has the same library
//! under libloading's Unix names; the `RTLD_*` flags are taken and mean nothing, since
//! every symbol is bound when the library loads and none is added to a global scope.
#![cfg(target_os = "hermit")]
use std::ffi::{c_void, OsStr, OsString};
use std::fmt;
use std::marker::PhantomData;
use std::ops::Deref;

/// What went wrong, in the words `sex_std::dl` gave.
pub struct DlDescription(String);
impl fmt::Debug for DlDescription { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { fmt::Debug::fmt(&self.0, f) } }

#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The library did not load.
    DlOpen { desc: DlDescription },
    DlOpenUnknown,
    /// The library exports no such symbol.
    DlSym { desc: DlDescription },
    DlSymUnknown,
    DlClose { desc: DlDescription },
    DlCloseUnknown,
    /// The symbol name or the file name had a NUL inside it.
    CreateCString,
    IncompatibleSize,
}
impl std::error::Error for Error {}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::DlOpen { desc } | Error::DlSym { desc } | Error::DlClose { desc } => f.write_str(&desc.0),
            Error::DlOpenUnknown => f.write_str("the library did not load"),
            Error::DlSymUnknown => f.write_str("the symbol was not found"),
            Error::DlCloseUnknown => f.write_str("the library did not close"),
            Error::CreateCString => f.write_str("a name with a NUL inside it"),
            Error::IncompatibleSize => f.write_str("the requested type is not the size of a pointer"),
        }
    }
}

/// The name a library called `name` has as a file: `libNAME.so`.
pub fn library_filename<S: AsRef<OsStr>>(name: S) -> OsString {
    let mut file = OsString::from("lib");
    file.push(name);
    file.push(".so");
    file
}

/// The symbol's name without the NUL a caller may have put after it.
fn spelled(symbol: &[u8]) -> Result<&str, Error> {
    let name = symbol.strip_suffix(&[0]).unwrap_or(symbol);
    if name.contains(&0) { return Err(Error::CreateCString); }
    std::str::from_utf8(name).map_err(|_| Error::DlSym { desc: DlDescription("a symbol name that is not UTF-8".into()) })
}

/// A loaded shared object. It stays loaded while this (or another handle on the same
/// file) lives; forget it (`std::mem::forget`) to keep it for the program's whole run.
pub struct Library(sex_std::dl::Library);
impl fmt::Debug for Library { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "Library({})", self.0.name()) } }

impl Library {
    /// Loads the shared object in the file `filename` (a path; there is no search path).
    ///
    /// # Safety
    /// The library's constructors run, and its code is trusted as this program's own.
    pub unsafe fn new<P: AsRef<OsStr>>(filename: P) -> Result<Library, Error> {
        sex_std::dl::Library::open(std::path::Path::new(filename.as_ref())).map(Library).map_err(|e| Error::DlOpen { desc: DlDescription(e.to_string()) })
    }
    /// The function or variable the library exports as `symbol` (with or without a NUL
    /// after it). `T` is a function pointer type, or `*mut V` for a variable `V`.
    ///
    /// # Safety
    /// `T` must be what the symbol really is.
    pub unsafe fn get<T>(&self, symbol: &[u8]) -> Result<Symbol<'_, T>, Error> {
        if std::mem::size_of::<T>() != std::mem::size_of::<*mut c_void>() { return Err(Error::IncompatibleSize); }
        let name = spelled(symbol)?;
        match self.0.get(name) {
            Some(pointer) => Ok(Symbol { pointer, of: PhantomData }),
            None => Err(Error::DlSym { desc: DlDescription(format!("{}: undefined symbol {name}", self.0.name())) }),
        }
    }
    /// Lets go of the library; its destructors run when no other handle holds it.
    pub fn close(self) -> Result<(), Error> { Ok(()) }
}

/// A symbol of a [`Library`], good while the library is borrowed.
pub struct Symbol<'lib, T> { pointer: *mut c_void, of: PhantomData<&'lib T> }
impl<'lib, T> Symbol<'lib, T> {
    /// The symbol without the borrow of its library.
    ///
    /// # Safety
    /// The library must outlive every use of it.
    pub unsafe fn into_raw(self) -> os::unix::Symbol<T> { os::unix::Symbol { pointer: self.pointer, of: PhantomData } }
    /// # Safety
    /// `sym` must come from `library`.
    pub unsafe fn from_raw<L>(sym: os::unix::Symbol<T>, _library: &'lib L) -> Symbol<'lib, T> { Symbol { pointer: sym.pointer, of: PhantomData } }
    pub fn try_as_raw_ptr(self) -> Option<*mut c_void> { Some(self.pointer) }
}
impl<'lib, T> Symbol<'lib, Option<T>> {
    pub fn lift_option(self) -> Option<Symbol<'lib, T>> {
        if self.pointer.is_null() { None } else { Some(Symbol { pointer: self.pointer, of: PhantomData }) }
    }
}
impl<T> Clone for Symbol<'_, T> { fn clone(&self) -> Self { Symbol { pointer: self.pointer, of: PhantomData } } }
impl<T> Deref for Symbol<'_, T> {
    type Target = T;
    // The address itself, read as a `T`: a function pointer, or a pointer to a variable.
    fn deref(&self) -> &T { unsafe { &*(&self.pointer as *const *mut c_void as *const T) } }
}
impl<T> fmt::Debug for Symbol<'_, T> { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "Symbol@{:p}", self.pointer) } }
unsafe impl<T: Send> Send for Symbol<'_, T> {}
unsafe impl<T: Sync> Sync for Symbol<'_, T> {}

/// libloading's per-system names. SexOS loads ELF shared objects, so the Unix ones.
pub mod os {
    pub mod unix {
        use super::super::{spelled, DlDescription, Error};
        use std::ffi::{c_int, c_void, OsStr};
        use std::marker::PhantomData;
        use std::ops::Deref;
        pub const RTLD_LAZY: c_int = 1;
        pub const RTLD_NOW: c_int = 2;
        pub const RTLD_GLOBAL: c_int = 0x100;
        pub const RTLD_LOCAL: c_int = 0;

        pub struct Library(sex_std::dl::Library);
        impl Library {
            /// # Safety
            /// As [`crate::Library::new`].
            pub unsafe fn new<P: AsRef<OsStr>>(filename: P) -> Result<Library, Error> { unsafe { Self::open(Some(filename), RTLD_NOW) } }
            /// `None` (this program itself) is not a library here: `DlOpenUnknown`.
            ///
            /// # Safety
            /// As [`crate::Library::new`].
            pub unsafe fn open<P: AsRef<OsStr>>(filename: Option<P>, _flags: c_int) -> Result<Library, Error> {
                let Some(filename) = filename else { return Err(Error::DlOpenUnknown) };
                sex_std::dl::Library::open(std::path::Path::new(filename.as_ref())).map(Library).map_err(|e| Error::DlOpen { desc: DlDescription(e.to_string()) })
            }
            /// # Safety
            /// As [`crate::Library::get`].
            pub unsafe fn get<T>(&self, symbol: &[u8]) -> Result<Symbol<T>, Error> {
                if std::mem::size_of::<T>() != std::mem::size_of::<*mut c_void>() { return Err(Error::IncompatibleSize); }
                let name = spelled(symbol)?;
                match self.0.get(name) {
                    Some(pointer) => Ok(Symbol { pointer, of: PhantomData }),
                    None => Err(Error::DlSym { desc: DlDescription(format!("{}: undefined symbol {name}", self.0.name())) }),
                }
            }
            /// # Safety
            /// As [`crate::Library::get`].
            pub unsafe fn get_singlethreaded<T>(&self, symbol: &[u8]) -> Result<Symbol<T>, Error> { unsafe { self.get(symbol) } }
            pub fn close(self) -> Result<(), Error> { Ok(()) }
        }
        impl From<Library> for crate::Library { fn from(lib: Library) -> Self { crate::Library(lib.0) } }
        impl From<crate::Library> for Library { fn from(lib: crate::Library) -> Self { Library(lib.0) } }

        /// A symbol with no borrow of its library: the caller keeps the library alive.
        pub struct Symbol<T> { pub(crate) pointer: *mut c_void, pub(crate) of: PhantomData<T> }
        impl<T> Symbol<T> {
            pub fn into_raw(self) -> *mut c_void { self.pointer }
            pub fn as_raw_ptr(self) -> *mut c_void { self.pointer }
        }
        impl<T> Clone for Symbol<T> { fn clone(&self) -> Self { Symbol { pointer: self.pointer, of: PhantomData } } }
        impl<T> Deref for Symbol<T> {
            type Target = T;
            fn deref(&self) -> &T { unsafe { &*(&self.pointer as *const *mut c_void as *const T) } }
        }
        unsafe impl<T: Send> Send for Symbol<T> {}
        unsafe impl<T: Sync> Sync for Symbol<T> {}
    }
}
