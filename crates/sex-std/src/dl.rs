// SPDX-License-Identifier: GPL-3.0-only
//! Shared objects loaded while the program runs: `dlopen` and `dlsym`, inside the
//! program. A compiler loads its procedural macros this way; so does anything with
//! plugins.
//!
//! ```ignore
//! let lib = sex_std::dl::Library::open("target/debug/deps/libmy_macros.so")?;
//! let decls = lib.get("__rustc_proc_macro_decls_0123__").expect("the macros' table");
//! let add: extern "C" fn(i32, i32) -> i32 = unsafe { lib.function("add") }.unwrap();
//! ```
//!
//! * **The file** is a position-independent ELF shared object for x86_64, read through
//!   `std::fs` like any file this run may read. Its segments are copied into pages of
//!   this run's own heap; nothing is mapped from anywhere else.
//! * **Never writable and executable at once**: the image is relocated as data, then its
//!   code pages are sealed (`sex_pdx::program_code`: the kernel first checks they hold no
//!   instruction that could change the program's protection keys, and refuses the load
//!   if they do). A relocation aimed at code is refused, so nothing ever needs code to be
//!   written again. Closing the library turns the pages back into data and frees them.
//! * **Its imports** are looked up by name in: what this library exports for programs
//!   (every `sys_*` call Rust's std makes, so a shared object with its own copy of std
//!   works, and the memory functions compilers call), what the program [`provide`]d, and
//!   the libraries loaded before it. Nothing is searched for on disk: a `DT_NEEDED`
//!   library must be open already. A missing symbol fails the load and names it.
//! * **Thread-local storage** works in the general-dynamic model (`__tls_get_addr`):
//!   each thread gets its block of a library the first time it touches it. A shared
//!   object must be built for that model (`-Z tls-model=global-dynamic`; C: `-fPIC`);
//!   the static model executables use is refused by name.
//! * **Constructors** (`DT_INIT`, `DT_INIT_ARRAY`) run after sealing, destructors when
//!   the last handle closes.
//! * A library runs with everything this run holds: it is this program's own code.
//!   Load only what the program would be trusted to do itself.
//!
//! C programs call `dlopen`, `dlsym`, `dlclose` and `dlerror` (sex-libc), which are the
//! `sys_sexos_dl*` calls at the end of this file.
use crate::elf_so::{Dynamic, Fix, Layout, PAGE};
use core::ffi::{c_char, c_void, CStr};
use std::cell::RefCell;
use std::io;
use std::sync::{Arc, Mutex, Weak};

include!(concat!(env!("OUT_DIR"), "/dl_host.rs"));

struct Loaded {
    name: String,
    base: *mut u8,
    layout: Layout,
    dynamic: Dynamic,
    /// Code pages made executable: (address, pages).
    sealed: Vec<(usize, usize)>,
    /// Destructors, in the order they run.
    fini: Vec<usize>,
    /// Its thread-local module number (from 1).
    tls: Option<usize>,
}
// The image is fixed once loaded; calls into it are as safe as its code.
unsafe impl Send for Loaded {}
unsafe impl Sync for Loaded {}

impl Loaded {
    fn image(&self) -> &[u8] { unsafe { core::slice::from_raw_parts(self.base, self.layout.size) } }
    fn export(&self, name: &[u8]) -> Option<usize> {
        let s = self.dynamic.export(self.image(), name)?;
        (!s.tls && s.value < self.layout.size).then(|| self.base as usize + s.value)
    }
}
impl Drop for Loaded {
    fn drop(&mut self) {
        for f in core::mem::take(&mut self.fini) { unsafe { core::mem::transmute::<usize, unsafe extern "C" fn()>(f)() } }
        if let Some(m) = self.tls { if let Some(t) = modules().get_mut(m - 1) { *t = None; } }
        // The heap writes to freed memory: code must be data again first. If the kernel
        // refused, the pages are left as they are rather than freed.
        for &(at, pages) in &self.sealed { if sex_pdx::program_code::open(at as u64, pages as u64).is_err() { return; } }
        if let Ok(l) = std::alloc::Layout::from_size_align(self.layout.size, PAGE) { unsafe { std::alloc::dealloc(self.base, l) } }
        sex_pdx::serial_record!("[std.dl.closed] name={}", self.name);
    }
}

static LIBRARIES: Mutex<Vec<Weak<Loaded>>> = Mutex::new(Vec::new());
static PROVIDED: Mutex<Vec<(Vec<u8>, usize)>> = Mutex::new(Vec::new());
fn libraries() -> std::sync::MutexGuard<'static, Vec<Weak<Loaded>>> { LIBRARIES.lock().unwrap_or_else(|e| e.into_inner()) }

/// Gives libraries loaded from now on the symbol `name` at `address`: a function or
/// data of this program that its plugins call.
pub fn provide(name: &str, address: usize) {
    let mut all = PROVIDED.lock().unwrap_or_else(|e| e.into_inner());
    match all.iter_mut().find(|(n, _)| n == name.as_bytes()) { Some(entry) => entry.1 = address, None => all.push((name.as_bytes().to_vec(), address)) }
}

/// Where an import lives: this library's exports for programs, what the program
/// provided, then libraries loaded earlier.
fn import(name: &[u8]) -> Option<usize> {
    if name == b"__tls_get_addr" { return Some(tls_get_addr as *const () as usize); }
    // The memory functions compilers call without being asked: every program has them.
    extern "C" {
        fn memcpy(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void;
        fn memmove(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void;
        fn memset(to: *mut c_void, byte: i32, n: usize) -> *mut c_void;
        fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32;
        fn bcmp(a: *const c_void, b: *const c_void, n: usize) -> i32;
        fn strlen(s: *const c_char) -> usize;
        /// The program's own entry: a Rust library carrying its own std names it (std's
        /// start code does) and never calls it.
        #[link_name = "main"]
        fn program_main(argc: i32, argv: *const *const c_char) -> i32;
    }
    match name {
        b"main" => return Some(program_main as *const () as usize),
        b"memcpy" => return Some(memcpy as *const () as usize),
        b"memmove" => return Some(memmove as *const () as usize),
        b"memset" => return Some(memset as *const () as usize),
        b"memcmp" => return Some(memcmp as *const () as usize),
        b"bcmp" => return Some(bcmp as *const () as usize),
        b"strlen" => return Some(strlen as *const () as usize),
        _ => {}
    }
    if let Some((_, f)) = HOST.iter().find(|(n, _)| *n == name) { return Some(*f as *const () as usize); }
    if let Some((_, at)) = PROVIDED.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(n, _)| n == name) { return Some(*at); }
    libraries().iter().filter_map(Weak::upgrade).find_map(|l| l.export(name))
}

// ---- thread-local storage -------------------------------------------------------------

/// What each thread's block of a library starts as.
struct Template { init: Vec<u8>, len: usize, align: usize }
static MODULES: Mutex<Vec<Option<Template>>> = Mutex::new(Vec::new());
fn modules() -> std::sync::MutexGuard<'static, Vec<Option<Template>>> { MODULES.lock().unwrap_or_else(|e| e.into_inner()) }

/// This thread's blocks, by module; freed when the thread ends.
struct Blocks(Vec<(*mut u8, std::alloc::Layout)>);
impl Drop for Blocks {
    fn drop(&mut self) { for (at, layout) in self.0.drain(..) { if !at.is_null() { unsafe { std::alloc::dealloc(at, layout) } } } }
}
thread_local! { static BLOCKS: RefCell<Blocks> = const { RefCell::new(Blocks(Vec::new())) }; }

fn new_block(module: usize) -> (*mut u8, std::alloc::Layout) {
    let modules = modules();
    let (init, len, align) = match modules.get(module - 1).and_then(Option::as_ref) { Some(t) => (&t.init[..], t.len, t.align), None => (&[][..], 16, 16) };
    let layout = std::alloc::Layout::from_size_align(len.max(1), align.max(16)).expect("a thread-local block's size");
    let at = unsafe { std::alloc::alloc_zeroed(layout) };
    if at.is_null() { std::alloc::handle_alloc_error(layout) }
    unsafe { core::ptr::copy_nonoverlapping(init.as_ptr(), at, init.len()) };
    (at, layout)
}

#[repr(C)]
struct TlsIndex { module: usize, offset: usize }
/// What code in a shared object calls for the address of a thread-local variable.
unsafe extern "C" fn tls_get_addr(index: *const TlsIndex) -> *mut u8 {
    let (module, offset) = unsafe { ((*index).module, (*index).offset) };
    if module == 0 { return core::ptr::null_mut(); }
    let have = BLOCKS.try_with(|b| b.try_borrow().ok().and_then(|b| b.0.get(module - 1).map(|e| e.0)).filter(|at| !at.is_null())).ok().flatten();
    let block = match have {
        Some(at) => at,
        None => {
            let fresh = new_block(module);
            // Kept for the thread; when the thread is ending and its blocks are gone,
            // the block is its last and is never freed.
            let _ = BLOCKS.try_with(|b| if let Ok(mut b) = b.try_borrow_mut() {
                if b.0.len() < module { b.0.resize(module, (core::ptr::null_mut(), std::alloc::Layout::new::<u8>())); }
                b.0[module - 1] = fresh;
            });
            fresh.0
        }
    };
    unsafe { block.add(offset) }
}

// ---- loading --------------------------------------------------------------------------

fn refused(what: impl core::fmt::Display) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, what.to_string()) }

fn load(name: &str, file: &[u8]) -> io::Result<Arc<Loaded>> {
    let layout = Layout::read(file).map_err(refused)?;
    let heap = std::alloc::Layout::from_size_align(layout.size, PAGE).map_err(|_| io::ErrorKind::OutOfMemory)?;
    let base = unsafe { std::alloc::alloc_zeroed(heap) };
    if base.is_null() { return Err(io::ErrorKind::OutOfMemory.into()); }
    // From here on dropping `lib` gives the pages back, sealed or not.
    let mut lib = Loaded { name: name.to_string(), base, layout, dynamic: Dynamic::default(), sealed: Vec::new(), fini: Vec::new(), tls: None };
    let image = unsafe { core::slice::from_raw_parts_mut(base, lib.layout.size) };
    lib.layout.copy(file, image);
    lib.dynamic = Dynamic::read(image, &lib.layout).map_err(refused)?;
    for needed in lib.dynamic.needed(image) {
        let open = libraries().iter().filter_map(Weak::upgrade).any(|l| l.dynamic.soname(l.image()) == Some(needed) || l.name.as_bytes().rsplit(|b| *b == b'/').next() == Some(needed));
        if !open { return Err(io::Error::new(io::ErrorKind::NotFound, format!("{name} needs {}, which is not open (open it first: nothing is searched for)", String::from_utf8_lossy(needed)))); }
    }
    if let Some(t) = lib.layout.tls {
        let mut modules = modules();
        let template = Template { init: image[t.at..t.at + t.file_len].to_vec(), len: t.len, align: t.align };
        // Numbers are never used twice: a thread may still hold a closed library's block.
        modules.push(Some(template));
        lib.tls = Some(modules.len());
    }
    // Every relocation's value, worked out before any is written: a refused one leaves
    // nothing half done that could run.
    let mut fixes: Vec<(usize, usize)> = Vec::new();
    let mut missing: Option<String> = None;
    lib.dynamic.relocations(image, &lib.layout, |at, fix| {
        let own_tls = |symbol: u32| -> Result<usize, crate::elf_so::Error> {
            if symbol == 0 { return Ok(0); }
            let s = lib.dynamic.symbol(image, symbol)?;
            if s.defined && s.tls { Ok(s.value) } else { Err(crate::elf_so::Error::Unsupported("a thread-local variable of another library")) }
        };
        let value = match fix {
            Fix::Relative(offset) => base as usize + offset,
            Fix::Address { symbol, addend } => {
                let s = lib.dynamic.symbol(image, symbol)?;
                let address = if s.defined && s.tls { return Err(crate::elf_so::Error::Unsupported("the address of a thread-local variable as data")) }
                    else if s.defined { base as usize + s.value }
                    else if let Some(at) = import(s.name) { at }
                    else if s.weak { 0 }
                    else { missing.get_or_insert_with(|| String::from_utf8_lossy(s.name).into_owned()); 0 };
                address.wrapping_add_signed(addend as isize)
            }
            Fix::TlsModule { symbol } => { own_tls(symbol)?; lib.tls.ok_or(crate::elf_so::Error::Format("thread-local relocations without a thread-local segment"))? }
            Fix::TlsOffset { symbol, addend } => own_tls(symbol)?.wrapping_add_signed(addend as isize),
        };
        fixes.push((at, value));
        Ok(())
    }).map_err(refused)?;
    if let Some(symbol) = missing { return Err(io::Error::new(io::ErrorKind::NotFound, format!("{name}: undefined symbol {symbol}"))); }
    for (at, value) in fixes { image[at..at + 8].copy_from_slice(&value.to_le_bytes()); }
    // Code becomes code: executable and no longer writable, a chunk of pages at a time.
    let code: Vec<(usize, usize)> = lib.layout.loads.iter().filter(|l| l.exec && l.len > 0).map(|l| (l.at / PAGE, (l.at + l.len).div_ceil(PAGE))).collect();
    for (first, end) in code {
        for page in (first..end).step_by(sex_pdx::program_code::MAX_PAGES_PER_CALL as usize) {
            let pages = (end - page).min(sex_pdx::program_code::MAX_PAGES_PER_CALL as usize);
            let at = base as usize + page * PAGE;
            match sex_pdx::program_code::seal(at as u64, pages as u64) {
                Ok(_) => lib.sealed.push((at, pages)),
                Err((sex_pdx::program_code::BLOCKED, offset)) => return Err(io::Error::new(io::ErrorKind::PermissionDenied,
                    format!("{name}: its code holds bytes that read as an instruction programs may not run (WRPKRU, XRSTOR) at offset {:#x}; link it again with its sections in another order", page * PAGE + offset as usize))),
                Err((status, _)) => return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("{name}: the kernel refused to make its code executable (status {status})"))),
            }
        }
    }
    // Constructors and destructors: each must be this image's own code.
    let image = lib.image();
    let own_code = |at: usize| lib.layout.loads.iter().any(|l| l.exec && at >= base as usize + l.at && at < base as usize + l.at + l.len);
    let table = |range: core::ops::Range<usize>| -> io::Result<Vec<usize>> {
        let mut out = Vec::new();
        for at in range.step_by(8) {
            let entry = usize::from_le_bytes(image[at..at + 8].try_into().unwrap());
            if entry == 0 || entry == usize::MAX { continue; }
            if !own_code(entry) { return Err(refused(format_args!("{name}: a constructor or destructor outside its own code"))); }
            out.push(entry);
        }
        Ok(out)
    };
    let single = |at: Option<usize>| -> io::Result<Option<usize>> {
        match at.map(|at| base as usize + at) { Some(at) if !own_code(at) => Err(refused(format_args!("{name}: DT_INIT or DT_FINI outside its own code"))), other => Ok(other) }
    };
    let init: Vec<usize> = single(lib.dynamic.init)?.into_iter().chain(table(lib.dynamic.init_array.clone())?).collect();
    let mut fini = table(lib.dynamic.fini_array.clone())?;
    fini.reverse();
    fini.extend(single(lib.dynamic.fini)?);
    sex_pdx::serial_record!("[std.dl.loaded] name={} bytes={} code_pages={} tls={} constructors={}", name, lib.layout.size, lib.sealed.iter().map(|s| s.1).sum::<usize>(), lib.tls.unwrap_or(0), init.len());
    for f in init { unsafe { core::mem::transmute::<usize, unsafe extern "C" fn()>(f)() } }
    lib.fini = fini;
    let lib = Arc::new(lib);
    let mut all = libraries();
    all.retain(|l| l.strong_count() > 0);
    all.push(Arc::downgrade(&lib));
    Ok(lib)
}

/// A loaded shared object. It stays loaded until every handle to it is dropped.
#[derive(Clone)]
pub struct Library(Arc<Loaded>);

impl Library {
    /// Loads the shared object at `path`, or hands back the one already open from there.
    pub fn open(path: impl AsRef<std::path::Path>) -> io::Result<Library> {
        let name = crate::fs::canonical(path.as_ref().as_os_str().as_encoded_bytes()).map(|p| p.display().to_string()).unwrap_or_else(|_| path.as_ref().display().to_string());
        if let Some(open) = libraries().iter().filter_map(Weak::upgrade).find(|l| l.name == name) { return Ok(Library(open)); }
        let file = std::fs::read(path.as_ref())?;
        load(&name, &file).map(Library)
    }
    /// Loads a shared object from its bytes, under `name`.
    pub fn from_bytes(name: &str, file: &[u8]) -> io::Result<Library> { load(name, file).map(Library) }
    /// The address of the function or variable the library exports as `name`.
    pub fn get(&self, name: &str) -> Option<*mut c_void> { self.0.export(name.as_bytes()).map(|at| at as *mut c_void) }
    /// The exported function `name` as a function pointer of type `F`.
    ///
    /// # Safety
    /// `F` must be the function's real type; calling it is as safe as the library is.
    pub unsafe fn function<F: Copy>(&self, name: &str) -> Option<F> {
        assert_eq!(core::mem::size_of::<F>(), core::mem::size_of::<usize>());
        let at = self.0.export(name.as_bytes())?;
        Some(unsafe { core::mem::transmute_copy(&at) })
    }
    pub fn name(&self) -> &str { &self.0.name }
}

// ---- the calls C's dlopen family makes (sex-libc) ------------------------------------

thread_local! { static LAST: RefCell<Option<String>> = const { RefCell::new(None) }; }
fn fail(why: impl core::fmt::Display) { let _ = LAST.try_with(|l| *l.borrow_mut() = Some(why.to_string())); }

/// Opens the shared object at `path`; a handle, or null (see [`sys_sexos_dlerror`]).
#[no_mangle]
pub unsafe extern "C" fn sys_sexos_dlopen(path: *const c_char) -> *mut c_void {
    if path.is_null() { fail("no path: the program itself cannot be opened as a library"); return core::ptr::null_mut(); }
    let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else { fail("the path is not UTF-8"); return core::ptr::null_mut() };
    match Library::open(path) {
        Ok(lib) => Box::into_raw(Box::new(lib)) as *mut c_void,
        Err(e) => { fail(format_args!("{path}: {e}")); core::ptr::null_mut() }
    }
}
/// The address of `name` in the library `handle` names, or null.
#[no_mangle]
pub unsafe extern "C" fn sys_sexos_dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void {
    if handle.is_null() || name.is_null() { fail("dlsym needs a library and a name"); return core::ptr::null_mut(); }
    let lib = unsafe { &*(handle as *const Library) };
    let name = unsafe { CStr::from_ptr(name) };
    match lib.0.export(name.to_bytes()) {
        Some(at) => at as *mut c_void,
        None => { fail(format_args!("{}: no symbol {}", lib.name(), name.to_string_lossy())); core::ptr::null_mut() }
    }
}
/// Gives the handle back; the library is unloaded with its last handle.
#[no_mangle]
pub unsafe extern "C" fn sys_sexos_dlclose(handle: *mut c_void) -> i32 {
    if handle.is_null() { return -1; }
    drop(unsafe { Box::from_raw(handle as *mut Library) });
    0
}
/// Why the last of these calls on this thread failed, into `out[..len]`: its length, 0
/// if none did since the last ask.
#[no_mangle]
pub unsafe extern "C" fn sys_sexos_dlerror(out: *mut u8, len: usize) -> usize {
    let Some(why) = LAST.try_with(|l| l.borrow_mut().take()).ok().flatten() else { return 0 };
    let n = why.len().min(len);
    if !out.is_null() { unsafe { core::ptr::copy_nonoverlapping(why.as_ptr(), out, n) }; }
    n
}
/// [`provide`] for C: `name[..len]` is at `address` for libraries loaded from now on.
#[no_mangle]
pub unsafe extern "C" fn sys_sexos_dl_provide(name: *const u8, len: usize, address: usize) {
    if name.is_null() { return; }
    if let Ok(name) = core::str::from_utf8(unsafe { core::slice::from_raw_parts(name, len) }) { provide(name, address); }
}
