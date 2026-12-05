// SPDX-License-Identifier: GPL-3.0-only
//! The calls Rust's std makes on this target (Hermit's library interface), answered
//! inside the program. Errors are returned as negative error numbers, as std expects.
//!
//! `SystemTime` is the kernel's civil time (UTC from the machine's clock, carried
//! forward by its millisecond tick); on a machine without one it falls back to the
//! time this crate was built plus the time since boot. `Instant` is the kernel's tick.
#![allow(clippy::missing_safety_doc)]
use crate::{args, console, net, path};
use core::ffi::{c_char, CStr};
use sex_app::files::direct as files;
use sex_app::files::direct::handle::{self as h, Handle};
use sex_pdx::fs as w;
use std::os::hermit::hermit_abi::{self as abi, errno, dirent64, stat, timespec, Tid};
use std::sync::{Arc, Mutex};

// ---- start and end -------------------------------------------------------------------

extern "C" {
    /// std's own start: sets up `env` and runs `main`.
    fn runtime_entry(argc: i32, argv: *const *const c_char, env: *const *const c_char) -> !;
}

/// Where the program starts: its thread-local block first (std keeps its state there),
/// then the words it was started with, then std.
#[no_mangle]
pub unsafe extern "C" fn _start() -> ! {
    if !sex_app::tls::init() { sex_pdx::task_finish(3); }
    let mut line = [0u8; w::ARGS_MAX];
    let n = files::args(&mut line);
    let mut words = vec![b"program".to_vec()];
    words.extend(args::split(&line[..n]));
    // Started as a hidden helper (`crate::process`): no window, nobody to close one.
    if words.get(1).is_some_and(|w| w == crate::process::HIDDEN_WORD) { words.remove(1); console::hide(); }
    // Started with streams, an environment or a working folder handed over: Files holds
    // them for this run (`console_relay`), and says so (a word alone proves nothing).
    if words.get(1).is_some_and(|w| w == crate::process::PIPED_WORD) {
        words.remove(1);
        if let Some(word) = files::relay::attached_word().filter(|w| w & sex_pdx::console_relay::PIPE_RUN != 0) {
            console::set_pipes(word as u8);
            take_env_block();
        }
    }
    let owned: Vec<std::ffi::CString> = words.into_iter().map(|w| std::ffi::CString::new(w).unwrap_or_default()).collect();
    let mut argv: Vec<*const c_char> = owned.iter().map(|s| s.as_ptr()).collect();
    argv.push(core::ptr::null());
    let block = ENV_BLOCK.get().map(|b| b.as_slice()).unwrap_or(&[]);
    let (folder, entries) = sex_pdx::console_relay::split_env_block(block);
    if !folder.is_empty() && path::set_cwd(folder).is_err() { sex_pdx::serial_record!("[std.cwd.refused]"); }
    let env_owned: Vec<std::ffi::CString> = entries.filter_map(|e| std::ffi::CString::new(e).ok()).collect();
    let mut env: Vec<*const c_char> = env_owned.iter().map(|s| s.as_ptr()).collect();
    env.push(core::ptr::null());
    let argc = owned.len() as i32;
    // All live for the whole run: std keeps pointers into them.
    std::mem::forget(owned);
    std::mem::forget(env_owned);
    let argv = argv.leak();
    unsafe { runtime_entry(argc, argv.as_ptr(), env.leak().as_ptr()) }
}

/// The environment block the starter handed this run (`console_relay::ENV`): the working
/// folder, a NUL, then `KEY=VALUE` entries each ended by a NUL. Empty for other runs.
static ENV_BLOCK: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
fn take_env_block() {
    let mut block = Vec::new();
    let mut piece = vec![0u8; sex_pdx::console_relay::ENV_BYTES];
    while block.len() < sex_pdx::console_relay::ENV_BYTES + w::PATH_BYTES + 1 {
        match files::relay::env(block.len(), &mut piece) {
            Ok(0) | Err(_) => break,
            Ok(n) => block.extend_from_slice(&piece[..n]),
        }
    }
    let _ = ENV_BLOCK.set(block);
}

/// The environment this run started with, `KEY=VALUE` entries each ended by a NUL, from
/// byte `at` on: what fits in `out[..len]`, as a count. sex-libc's `environ` starts from it.
#[no_mangle]
pub unsafe extern "C" fn sys_sexos_env(at: usize, out: *mut u8, len: usize) -> isize {
    let block = ENV_BLOCK.get().map(|b| b.as_slice()).unwrap_or(&[]);
    let entries = block.iter().position(|b| *b == 0).map_or(&[][..], |end| &block[end + 1..]);
    let rest = entries.get(at..).unwrap_or(&[]);
    let n = rest.len().min(len);
    if n > 0 && !out.is_null() { unsafe { core::ptr::copy_nonoverlapping(rest.as_ptr(), out, n) }; }
    n as isize
}
/// The working folder as the program sees it (`/notes`, `@/abs/path`), into `out[..len]`
/// with a NUL after it. Its length, or `-ERANGE` when it does not fit.
#[no_mangle]
pub unsafe extern "C" fn sys_sexos_getcwd(out: *mut u8, len: usize) -> isize {
    let shown = path::cwd_shown();
    if out.is_null() || shown.len() + 1 > len { return -(errno::ERANGE as isize); }
    unsafe { core::ptr::copy_nonoverlapping(shown.as_ptr(), out, shown.len()); *out.add(shown.len()) = 0; }
    shown.len() as isize
}
/// The working folder becomes `path` (from the one before), a folder that exists.
#[no_mangle]
pub unsafe extern "C" fn sys_sexos_chdir(path: *const u8, len: usize) -> i32 {
    if path.is_null() { return -errno::EFAULT; }
    let asked = unsafe { core::slice::from_raw_parts(path, len) };
    let to = match path::resolve(asked) { Ok(p) => p, Err(path::Refused::AboveFolder) => return -errno::EACCES, Err(_) => return -errno::EINVAL };
    // The program's own folder always is one.
    match if to.is_empty() { Ok(None) } else { files::stat(&to).map(Some) } {
        Ok(None) => {}
        Ok(Some(st)) if st.dir => {}
        Ok(Some(_)) => return -errno::ENOTDIR,
        Err(e) => return errno_of(e),
    }
    match path::set_cwd(asked) { Ok(_) => 0, Err(_) => -errno::EACCES }
}

#[no_mangle]
pub extern "C" fn sys_exit(status: i32) -> ! {
    let me = sex_pdx::app_lifecycle::catalog(sex_pdx::app_lifecycle::SELF_CATALOG_SLOT).map_or((0, 0), |i| (i.target_pd, i.task_id));
    sex_pdx::serial_record!("[std.exit] target={} task={} status={}", me.0, me.1, status);
    console::ended(status);
    console::finish(&if status == 0 { "Finished".to_string() } else { format!("Finished with status {status}") });
    // Whoever started this run hears how it ended (`sex_pdx::launch`).
    sex_app::launch::report(status as u32);
    sex_pdx::task_finish(status as u32 as u64)
}

#[no_mangle]
pub extern "C" fn sys_abort() -> ! {
    sex_pdx::serial_record!("[std.abort]");
    console::ended(134);
    console::finish("Stopped: the program failed");
    sex_pdx::task_finish(134)
}

// ---- memory ----------------------------------------------------------------------------

static HEAP: sex_app::heap::Heap = sex_app::heap::Heap::new(sex_app::heap::Window::new());

/// Blocks this big start on a page, so a file read into one can go straight from the
/// drive (`files` direct reads need page-aligned buffers). Same rule on every call, so
/// free and realloc see the alignment the block was made with.
const PAGE_ALIGNED_FROM: usize = 1 << 20;
fn layout(size: usize, align: usize) -> Option<std::alloc::Layout> {
    let align = if size >= PAGE_ALIGNED_FROM { align.max(4096) } else { align };
    std::alloc::Layout::from_size_align(size, align).ok()
}

#[no_mangle]
pub extern "C" fn sys_malloc(size: usize, align: usize) -> *mut u8 {
    use std::alloc::GlobalAlloc;
    layout(size, align).map_or(core::ptr::null_mut(), |l| unsafe { HEAP.alloc(l) })
}
#[no_mangle]
pub extern "C" fn sys_alloc(size: usize, align: usize) -> *mut u8 { sys_malloc(size, align) }
#[no_mangle]
pub extern "C" fn sys_alloc_zeroed(size: usize, align: usize) -> *mut u8 {
    use std::alloc::GlobalAlloc;
    layout(size, align).map_or(core::ptr::null_mut(), |l| unsafe { HEAP.alloc_zeroed(l) })
}
#[no_mangle]
pub unsafe extern "C" fn sys_realloc(ptr: *mut u8, size: usize, align: usize, new_size: usize) -> *mut u8 {
    use std::alloc::GlobalAlloc;
    let (Some(old), Some(new)) = (layout(size, align), layout(new_size, align)) else { return core::ptr::null_mut() };
    if old.align() == new.align() { return unsafe { HEAP.realloc(ptr, old, new_size) }; }
    // Crossing PAGE_ALIGNED_FROM: a new block with the other alignment.
    let to = unsafe { HEAP.alloc(new) };
    if !to.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(ptr, to, size.min(new_size)); HEAP.dealloc(ptr, old); }
    }
    to
}
#[no_mangle]
pub unsafe extern "C" fn sys_free(ptr: *mut u8, size: usize, align: usize) {
    use std::alloc::GlobalAlloc;
    if let Some(l) = layout(size, align) { unsafe { HEAP.dealloc(ptr, l) } }
}
#[no_mangle]
pub unsafe extern "C" fn sys_dealloc(ptr: *mut u8, size: usize, align: usize) { unsafe { sys_free(ptr, size, align) } }

// ---- time, entropy, cores ----------------------------------------------------------------

const BUILT: i64 = match i64::from_str_radix(env!("SEX_STD_BUILT"), 10) { Ok(v) => v, Err(_) => 0 };

#[no_mangle]
pub unsafe extern "C" fn sys_clock_gettime(clock: abi::clockid_t, tp: *mut timespec) -> i32 {
    if tp.is_null() { return -errno::EINVAL; }
    let ms = sex_pdx::get_ticks() as i64;
    let (sec, nsec) = match clock {
        abi::CLOCK_MONOTONIC => (ms / 1000, (ms % 1000) * 1_000_000),
        abi::CLOCK_REALTIME => match sex_pdx::civil_time_ms() {
            Ok(utc) => ((utc / 1000) as i64, ((utc % 1000) * 1_000_000) as i64),
            Err(_) => (BUILT + ms / 1000, (ms % 1000) * 1_000_000),
        },
        _ => return -errno::EINVAL,
    };
    unsafe { *tp = timespec { tv_sec: sec, tv_nsec: nsec as _ }; }
    0
}

fn sleep_ms(ms: u64) {
    static NEVER: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    let end = sex_pdx::get_ticks().saturating_add(ms);
    loop {
        let now = sex_pdx::get_ticks();
        if now >= end { return; }
        sex_pdx::program_threads::wait_for(NEVER.as_ptr(), 0, end - now);
    }
}

#[no_mangle]
pub extern "C" fn sys_usleep(usecs: u64) {
    if usecs < 1000 { sex_pdx::sys_yield(); } else { console::interrupt_point(); sleep_ms(usecs.div_ceil(1000)); }
}
#[no_mangle]
pub unsafe extern "C" fn sys_nanosleep(req: *const timespec) -> i32 {
    if req.is_null() { return -errno::EINVAL; }
    let t = unsafe { *req };
    sys_usleep((t.tv_sec as u64).saturating_mul(1_000_000).saturating_add(t.tv_nsec as u64 / 1000));
    0
}
#[no_mangle]
pub extern "C" fn sys_yield() { sex_pdx::sys_yield(); }

#[no_mangle]
pub extern "C" fn sys_available_parallelism() -> usize { sex_app::thread::cores().max(1) }
#[no_mangle]
pub extern "C" fn sys_get_processor_count() -> usize { sys_available_parallelism() }
#[no_mangle]
pub extern "C" fn sys_getpagesize() -> i32 { 4096 }
#[no_mangle]
pub extern "C" fn sys_getpid() -> abi::pid_t { sex_pdx::app_lifecycle::catalog(sex_pdx::app_lifecycle::SELF_CATALOG_SLOT).map_or(1, |i| i.target_pd as i32) }

/// Random bytes for `HashMap` keys and `rand`'s seed: the CPU's generator where it has
/// one, otherwise a mix of the time stamp counter. Not for keys or secrets.
#[no_mangle]
pub unsafe extern "C" fn sys_read_entropy(buf: *mut u8, len: usize, _flags: u32) -> isize {
    let out = unsafe { core::slice::from_raw_parts_mut(buf, len) };
    let has_rdrand = core::arch::x86_64::__cpuid(1).ecx & (1 << 30) != 0;
    let mut state = unsafe { core::arch::x86_64::_rdtsc() } ^ 0x9E37_79B9_7F4A_7C15;
    for chunk in out.chunks_mut(8) {
        let mut v = 0u64;
        let mut ok = false;
        if has_rdrand {
            for _ in 0..10 { if rdrand(&mut v) { ok = true; break; } }
        }
        if !ok {
            state = state.wrapping_add(unsafe { core::arch::x86_64::_rdtsc() }).wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            v = z ^ (z >> 31);
        }
        chunk.copy_from_slice(&v.to_le_bytes()[..chunk.len()]);
    }
    len as isize
}
/// `getrandom`'s whole-word calls, over [`sys_read_entropy`] as Hermit's own are.
#[no_mangle]
pub unsafe extern "C" fn sys_secure_rand32(value: *mut u32) -> i32 {
    let mut b = [0u8; 4];
    unsafe { sys_read_entropy(b.as_mut_ptr(), 4, 0) };
    unsafe { *value = u32::from_le_bytes(b) };
    0
}
#[no_mangle]
pub unsafe extern "C" fn sys_secure_rand64(value: *mut u64) -> i32 {
    let mut b = [0u8; 8];
    unsafe { sys_read_entropy(b.as_mut_ptr(), 8, 0) };
    unsafe { *value = u64::from_le_bytes(b) };
    0
}
fn rdrand(v: &mut u64) -> bool {
    let ok: u8;
    unsafe { core::arch::asm!("rdrand {v}", "setc {ok}", v = out(reg) *v, ok = out(reg_byte) ok, options(nomem, nostack)) };
    ok != 0
}

// ---- threads and waiting -------------------------------------------------------------------

/// Started threads by id; their stacks live until they are joined.
static THREADS: Mutex<Vec<(Tid, sex_app::thread::JoinHandle)>> = Mutex::new(Vec::new());
static NEXT_TID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

#[no_mangle]
pub extern "C" fn sys_spawn2(func: extern "C" fn(usize), arg: usize, _prio: u8, stack_size: usize, _core: isize) -> Tid {
    let job = move || func(arg);
    match sex_app::thread::spawn_with_stack(stack_size.max(64 * 1024), job) {
        Ok(handle) => {
            let tid = NEXT_TID.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1;
            let mut all = THREADS.lock().unwrap_or_else(|e| e.into_inner());
            // std never joins a detached thread (its hermit Thread has no Drop), so a
            // program that starts one per request kept every finished stack (1 MiB by
            // default) forever. Finished threads are let go here; a later join of one
            // finds nothing (ESRCH), which std ignores, and the thread is done anyway.
            all.retain(|(_, h)| !h.finished());
            all.push((tid, handle));
            tid
        }
        Err(_) => 0,
    }
}
#[no_mangle]
pub unsafe extern "C" fn sys_spawn(id: *mut Tid, func: extern "C" fn(usize), arg: usize, prio: u8, core: isize) -> i32 {
    let tid = sys_spawn2(func, arg, prio, sex_app::thread::STACK_BYTES * 4, core);
    if tid == 0 { return -errno::EAGAIN; }
    if !id.is_null() { unsafe { *id = tid } }
    0
}
#[no_mangle]
pub extern "C" fn sys_join(id: Tid) -> i32 {
    let handle = {
        let mut all = THREADS.lock().unwrap_or_else(|e| e.into_inner());
        all.iter().position(|(t, _)| *t == id).map(|i| all.swap_remove(i).1)
    };
    match handle { Some(h) => { h.join(); 0 } None => -errno::ESRCH }
}

#[no_mangle]
pub unsafe extern "C" fn sys_futex_wait(address: *mut u32, expected: u32, timeout: *const timespec, flags: u32) -> i32 {
    if address.is_null() || flags & !abi::FUTEX_RELATIVE_TIMEOUT != 0 { return -errno::EINVAL; }
    let start = sex_pdx::get_ticks();
    let ms = if timeout.is_null() { 0 } else {
        let t = unsafe { *timeout };
        if t.tv_sec < 0 || t.tv_nsec < 0 { return -errno::EINVAL; }
        let mut ms = (t.tv_sec as u64).saturating_mul(1000).saturating_add((t.tv_nsec as u64).div_ceil(1_000_000));
        if flags & abi::FUTEX_RELATIVE_TIMEOUT == 0 { ms = ms.saturating_sub(start); }
        if ms == 0 { return -errno::ETIMEDOUT; }
        ms
    };
    if !sex_pdx::program_threads::wait_for(address, expected, ms) { return -errno::EAGAIN; }
    if ms != 0 && sex_pdx::get_ticks().saturating_sub(start) >= ms && unsafe { core::ptr::read_volatile(address) } == expected {
        return -errno::ETIMEDOUT;
    }
    0
}
#[no_mangle]
pub extern "C" fn sys_futex_wake(address: *mut u32, count: i32) -> i32 {
    if address.is_null() || count < 0 { return -errno::EINVAL; }
    let n = if count == i32::MAX { u32::MAX as u64 } else { count as u64 };
    sex_pdx::program_threads::wake(address, n).min(i32::MAX as u64) as i32
}

// ---- descriptors ----------------------------------------------------------------------------

enum Open {
    Console(usize),
    /// Shared by a descriptor and its duplicates, as one open file is.
    File(Arc<OpenFile>),
    /// A socket, shared by its duplicates.
    Socket(Arc<net::Sock>),
    /// A folder, shared by its duplicates.
    Dir(Arc<OpenDir>),
}

/// An open file is a handle Files gave this run (`sex_pdx::fs::OPEN`): it names the
/// file itself, so it goes on reading and writing that file when the file, or a
/// folder above it, is renamed.
struct OpenFile {
    handle: Handle,
    read: bool,
    write: bool,
    append: bool,
    /// The position, held from choosing an offset until the read or write has moved
    /// it, so two tasks on one file never use the same bytes.
    pos: Mutex<u64>,
}
impl OpenFile {
    fn pos(&self) -> std::sync::MutexGuard<'_, u64> { self.pos.lock().unwrap_or_else(|e| e.into_inner()) }
}
/// An open folder: a handle too. Paths given with it (`openat` and the like) are
/// walked down from the folder itself and cannot leave it.
struct OpenDir {
    handle: Handle,
    /// What the handle may be used for; what is opened through it asks for no more.
    rights: u64,
    listing: Mutex<Listing>,
}
#[derive(Default)]
struct Listing { entries: Option<Vec<files::Entry>>, given: bool }
fn dir(fd: i32) -> Result<Arc<OpenDir>, i32> {
    match table().get(fd as usize) {
        Some(Some(Open::Dir(d))) => Ok(d.clone()),
        Some(Some(_)) => Err(-errno::ENOTDIR),
        _ => Err(-errno::EBADF),
    }
}
fn file(fd: i32) -> Result<Arc<OpenFile>, i32> {
    match table().get(fd as usize) {
        Some(Some(Open::File(f))) => Ok(f.clone()),
        Some(Some(_)) => Err(-errno::EINVAL),
        _ => Err(-errno::EBADF),
    }
}

/// Open descriptors; 0, 1 and 2 are the console.
static TABLE: Mutex<Vec<Option<Open>>> = Mutex::new(Vec::new());

fn table() -> std::sync::MutexGuard<'static, Vec<Option<Open>>> {
    let mut t = TABLE.lock().unwrap_or_else(|e| e.into_inner());
    if t.is_empty() { t.extend([Some(Open::Console(0)), Some(Open::Console(1)), Some(Open::Console(2))]); }
    t
}

fn insert(open: Open) -> i32 {
    let mut t = table();
    match t.iter().position(Option::is_none) {
        Some(i) => { t[i] = Some(open); i as i32 }
        None => { t.push(Some(open)); (t.len() - 1) as i32 }
    }
}

/// Files' answer as an error number.
fn errno_of(e: sex_app::files::Error) -> i32 {
    -match e {
        w::NOT_FOUND => errno::ENOENT, w::EXISTS => errno::EEXIST, w::NOT_DIR => errno::ENOTDIR,
        w::IS_DIR => errno::EISDIR, w::NOT_EMPTY => errno::ENOTEMPTY, w::NAME => errno::ENAMETOOLONG,
        w::NO_SPACE => errno::ENOSPC, w::DENIED => errno::EACCES, w::INVALID => errno::EINVAL,
        w::TOO_MANY => errno::EMFILE, w::OTHER_DISK => errno::EXDEV, w::READ_ONLY => errno::EROFS,
        // The descriptor is this run's still, but what it named is gone from under it:
        // its volume was ejected or locked, or Files itself restarted.
        w::BAD_HANDLE => errno::ESTALE,
        _ => errno::EIO,
    }
}

unsafe fn resolve(name: *const c_char) -> Result<Vec<u8>, i32> {
    if name.is_null() { return Err(-errno::EFAULT); }
    let bytes = unsafe { CStr::from_ptr(name) }.to_bytes();
    path::resolve(bytes).map_err(|e| match e { path::Refused::AboveFolder => -errno::EACCES, path::Refused::NotUtf8OrNul => -errno::EINVAL })
}

fn fill_stat(st: &files::Stat, out: *mut stat) {
    let mut s: stat = unsafe { core::mem::zeroed() };
    s.st_ino = st.id;
    s.st_nlink = 1;
    s.st_mode = if st.dir { abi::S_IFDIR | 0o755 } else { abi::S_IFREG | 0o644 };
    s.st_size = st.size as i64;
    s.st_blksize = 4096;
    s.st_blocks = st.size.div_ceil(512) as i64;
    // Seconds since the Unix epoch, where the volume keeps them (0: it does not).
    let t = timespec { tv_sec: st.modified as i64, tv_nsec: 0 };
    (s.st_mtim, s.st_atim, s.st_ctim) = (t, t, t);
    unsafe { *out = s; }
}

/// Opens `p` from the folder `from` (None: as the program names paths), in one request
/// to Files: the look, the create and the cut cannot be split by another program.
fn open_from(from: Option<&OpenDir>, p: &[u8], flags: i32) -> i32 {
    let access = flags & 0o3;
    let (read, write) = (access != abi::O_WRONLY, access != abi::O_RDONLY);
    let limit = from.map_or(h::RIGHTS, |d| d.rights);
    let folder = flags & abi::O_DIRECTORY != 0;
    let mut ask = if folder { h::DIR | limit } else { (if read { h::READ } else { 0 }) | if write { h::WRITE | h::FILE } else { 0 } };
    if !folder && flags & abi::O_CREAT != 0 { ask |= h::CREATE | if flags & abi::O_EXCL != 0 { h::EXCL } else { 0 }; }
    if !folder && flags & abi::O_TRUNC != 0 && write { ask |= h::TRUNC; }
    let opened = match from { Some(d) => d.handle.open_at(p, ask), None => Handle::open(p, ask) };
    match opened {
        Ok((handle, st)) if st.dir => {
            // A folder opened without O_DIRECTORY (to read): held with all it may have,
            // as one opened with it is, so `openat` through it can write.
            let (handle, rights) = if folder { (handle, limit) } else {
                match handle.open_at(b"", h::DIR | limit) { Ok((all, _)) => (all, limit), Err(_) => (handle, h::READ) }
            };
            insert(Open::Dir(Arc::new(OpenDir { handle, rights, listing: Mutex::default() })))
        }
        Ok((handle, _)) => insert(Open::File(Arc::new(OpenFile { handle, pos: Mutex::new(0), read, write, append: flags & abi::O_APPEND != 0 }))),
        Err(e) => errno_of(e),
    }
}

#[no_mangle]
pub unsafe extern "C" fn sys_open(name: *const c_char, flags: i32, _mode: i32) -> i32 {
    let p = match unsafe { resolve(name) } { Ok(p) => p, Err(e) => return e };
    open_from(None, &p, flags)
}

#[no_mangle]
pub unsafe extern "C" fn sys_opendir(name: *const c_char) -> i32 { unsafe { sys_open(name, abi::O_RDONLY | abi::O_DIRECTORY, 0) } }

#[no_mangle]
pub extern "C" fn sys_close(fd: i32) -> i32 {
    // Taken out under the lock, dropped after it: closing the last descriptor of a
    // file or folder tells Files, and that must not hold up other descriptors.
    let closed = match table().get_mut(fd as usize) {
        Some(slot @ Some(_)) => slot.take(),
        _ => return -errno::EBADF,
    };
    drop(closed);
    0
}

#[no_mangle]
pub unsafe extern "C" fn sys_read(fd: i32, buf: *mut u8, len: usize) -> isize {
    let out = unsafe { core::slice::from_raw_parts_mut(buf, len) };
    let f = {
        let t = table();
        match t.get(fd as usize) {
            Some(Some(Open::Console(0))) => None,
            Some(Some(Open::File(f))) if f.read => Some(f.clone()),
            Some(Some(Open::Socket(s))) => { let s = s.clone(); drop(t); return net::recv(&s, out, false); }
            _ => return -errno::EBADF as isize,
        }
    };
    let Some(f) = f else { return console::read(out) as isize };
    let mut pos = f.pos();
    match f.handle.read_at(*pos, out) {
        Ok(n) => { *pos += n as u64; n as isize }
        Err(e) => errno_of(e) as isize,
    }
}

#[no_mangle]
pub unsafe extern "C" fn sys_write(fd: i32, buf: *const u8, len: usize) -> isize {
    let data = unsafe { core::slice::from_raw_parts(buf, len) };
    let f = {
        let t = table();
        match t.get(fd as usize) {
            Some(Some(Open::Console(n @ (1 | 2)))) => { let n = *n; drop(t); console::write(n - 1, data); return len as isize; }
            Some(Some(Open::File(f))) if f.write => f.clone(),
            Some(Some(Open::Socket(s))) => { let s = s.clone(); drop(t); return net::send(&s, data); }
            _ => return -errno::EBADF as isize,
        }
    };
    // Appends from two descriptors of one file still race on the end; within one open
    // file the position lock orders them.
    let mut pos = f.pos();
    let at = if f.append { match f.handle.stat() { Ok(st) => st.size, Err(e) => return errno_of(e) as isize } } else { *pos };
    match f.handle.write_at(at, data) {
        Ok(0) if !data.is_empty() => -errno::ENOSPC as isize,
        Ok(n) => { *pos = at + n as u64; n as isize }
        Err(e) => errno_of(e) as isize,
    }
}

#[no_mangle]
pub unsafe extern "C" fn sys_readv(fd: i32, iov: *const abi::iovec, count: usize) -> isize {
    let mut total = 0isize;
    for v in unsafe { core::slice::from_raw_parts(iov, count) } {
        let n = unsafe { sys_read(fd, v.iov_base as *mut u8, v.iov_len) };
        if n < 0 { return if total > 0 { total } else { n }; }
        total += n;
        if (n as usize) < v.iov_len { break; }
    }
    total
}
#[no_mangle]
pub unsafe extern "C" fn sys_writev(fd: i32, iov: *const abi::iovec, count: usize) -> isize {
    let mut total = 0isize;
    for v in unsafe { core::slice::from_raw_parts(iov, count) } {
        let n = unsafe { sys_write(fd, v.iov_base as *const u8, v.iov_len) };
        if n < 0 { return if total > 0 { total } else { n }; }
        total += n;
        if (n as usize) < v.iov_len { break; }
    }
    total
}

#[no_mangle]
pub extern "C" fn sys_lseek(fd: i32, offset: isize, whence: i32) -> isize {
    let f = match file(fd) { Ok(f) => f, Err(e) => return if e == -errno::EINVAL { -errno::ESPIPE as isize } else { e as isize } };
    let mut pos = f.pos();
    let base = match whence {
        abi::SEEK_SET => 0i64,
        abi::SEEK_CUR => *pos as i64,
        abi::SEEK_END => match f.handle.stat() { Ok(st) => st.size as i64, Err(e) => return errno_of(e) as isize },
        _ => return -errno::EINVAL as isize,
    };
    let to = base + offset as i64;
    if to < 0 { return -errno::EINVAL as isize; }
    *pos = to as u64;
    to as isize
}

#[no_mangle]
pub unsafe extern "C" fn sys_fstat(fd: i32, out: *mut stat) -> i32 {
    let held = match table().get(fd as usize) {
        Some(Some(Open::File(f))) => Ok(f.clone()),
        Some(Some(Open::Dir(d))) => Err(d.clone()),
        Some(Some(Open::Console(_))) => {
            let mut s: stat = unsafe { core::mem::zeroed() };
            s.st_mode = abi::S_IFCHR | 0o620;
            unsafe { *out = s; }
            return 0;
        }
        Some(Some(Open::Socket(_))) => {
            let mut s: stat = unsafe { core::mem::zeroed() };
            s.st_mode = abi::S_IFSOCK | 0o777;
            unsafe { *out = s; }
            return 0;
        }
        _ => return -errno::EBADF,
    };
    // Asked after the descriptor table is let go.
    match match held { Ok(f) => f.handle.stat(), Err(d) => d.handle.stat() } { Ok(st) => { fill_stat(&st, out); 0 } Err(e) => errno_of(e) }
}
#[no_mangle]
pub unsafe extern "C" fn sys_stat(name: *const c_char, out: *mut stat) -> i32 {
    let p = match unsafe { resolve(name) } { Ok(p) => p, Err(e) => return e };
    if p.is_empty() { fill_stat(&files::Stat { dir: true, ..Default::default() }, out); return 0; }
    match files::stat(&p) { Ok(st) => { fill_stat(&st, out); 0 } Err(e) => errno_of(e) }
}
#[no_mangle]
pub unsafe extern "C" fn sys_lstat(name: *const c_char, out: *mut stat) -> i32 { unsafe { sys_stat(name, out) } }

#[no_mangle]
pub unsafe extern "C" fn sys_getdents64(fd: i32, dirp: *mut dirent64, count: usize) -> i64 {
    let d = match dir(fd) { Ok(d) => d, Err(_) => return -errno::EBADF as i64 };
    let mut listing = d.listing.lock().unwrap_or_else(|e| e.into_inner());
    if listing.given { return 0; }
    // Listed when first read, through the handle: the folder itself, wherever it is now.
    if listing.entries.is_none() {
        match d.handle.list_at(b"") { Ok(entries) => listing.entries = Some(entries), Err(e) => return errno_of(e) as i64 }
    }
    let entries = listing.entries.as_deref().unwrap_or(&[]);
    let name_at = core::mem::offset_of!(dirent64, d_name);
    let need: usize = entries.iter().map(|e| (name_at + e.name.len() + 1).next_multiple_of(8)).sum();
    if need > count { return -errno::EINVAL as i64; }
    let out = dirp as *mut u8;
    let mut at = 0usize;
    for (i, e) in entries.iter().enumerate() {
        let len = (name_at + e.name.len() + 1).next_multiple_of(8);
        unsafe {
            let d = out.add(at);
            core::ptr::write_bytes(d, 0, len);
            (d as *mut u64).write_unaligned(i as u64 + 1);
            (d.add(8) as *mut i64).write_unaligned((at + len) as i64);
            (d.add(16) as *mut u16).write_unaligned(len as u16);
            d.add(18).write(if e.dir { abi::DT_DIR } else { abi::DT_REG });
            core::ptr::copy_nonoverlapping(e.name.as_ptr(), d.add(name_at), e.name.len());
        }
        at += len;
    }
    listing.given = true;
    at as i64
}

#[no_mangle]
pub unsafe extern "C" fn sys_mkdir(name: *const i8, _mode: u32) -> i32 {
    match unsafe { resolve(name as *const c_char) } { Ok(p) => files::mkdir(&p).map_or_else(errno_of, |_| 0), Err(e) => e }
}
#[no_mangle]
pub unsafe extern "C" fn sys_unlink(name: *const c_char) -> i32 {
    let p = match unsafe { resolve(name) } { Ok(p) => p, Err(e) => return e };
    match files::stat(&p) { Ok(st) if st.dir => -errno::EISDIR, Ok(_) => files::remove(&p).map_or_else(errno_of, |_| 0), Err(e) => errno_of(e) }
}
#[no_mangle]
pub unsafe extern "C" fn sys_rmdir(name: *const c_char) -> i32 {
    let p = match unsafe { resolve(name) } { Ok(p) => p, Err(e) => return e };
    match files::stat(&p) { Ok(st) if !st.dir => -errno::ENOTDIR, Ok(_) => files::remove(&p).map_or_else(errno_of, |_| 0), Err(e) => errno_of(e) }
}

// SexOS additions, for the C library (sex-libc's POSIX layer): std has no use for them.

#[no_mangle]
pub unsafe extern "C" fn sys_rename(from: *const c_char, to: *const c_char) -> i32 {
    let (a, b) = match unsafe { (resolve(from), resolve(to)) } { (Ok(a), Ok(b)) => (a, b), (Err(e), _) | (_, Err(e)) => return e };
    files::rename(&a, &b).map_or_else(errno_of, |_| 0)
}

// Paths from an open folder (`openat` and its family), for the C library. The folder
// is a handle, so the path is walked from the folder itself: a rename above it changes
// nothing, and `..` cannot climb out of it (EACCES). An absolute path (`/`, `@/`), or
// `AT_FDCWD` for the folder, means the path alone, as the plain call takes it.

/// The names in the open folder `fd`, asked of Files now (`sex_std::fs::Dir::names`).
pub(crate) fn names_in(fd: i32) -> Result<Vec<String>, i32> {
    let d = dir(fd)?;
    d.handle.list_at(b"").map(|all| all.into_iter().map(|e| String::from_utf8_lossy(&e.name).into_owned()).collect()).map_err(errno_of)
}

pub const AT_FDCWD: i32 = -100;
pub const AT_REMOVEDIR: i32 = 0x200;

/// `name` cleaned for a walk down from a folder: `.` drops out, `x/..` cancels, and a
/// `..` with nothing before it is refused.
fn below(name: &[u8]) -> Result<Vec<u8>, i32> {
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in name.split(|b| *b == b'/') {
        match part {
            b"" | b"." => {}
            b".." => if parts.pop().is_none() { return Err(-errno::EACCES); },
            p => parts.push(p),
        }
    }
    Ok(parts.join(&b'/'))
}
/// Where an `*at` call's path starts, and the path from there.
unsafe fn at(dirfd: i32, name: *const c_char) -> Result<(Option<Arc<OpenDir>>, Vec<u8>), i32> {
    if name.is_null() { return Err(-errno::EFAULT); }
    let bytes = unsafe { CStr::from_ptr(name) }.to_bytes();
    if dirfd == AT_FDCWD || bytes.first() == Some(&b'/') || bytes.starts_with(b"@/") || bytes == b"@" {
        return Ok((None, unsafe { resolve(name) }?));
    }
    Ok((Some(dir(dirfd)?), below(bytes)?))
}

#[no_mangle]
pub unsafe extern "C" fn sys_openat(dirfd: i32, name: *const c_char, flags: i32, _mode: i32) -> i32 {
    match unsafe { at(dirfd, name) } { Ok((from, p)) => open_from(from.as_deref(), &p, flags), Err(e) => e }
}
#[no_mangle]
pub unsafe extern "C" fn sys_mkdirat(dirfd: i32, name: *const c_char, _mode: u32) -> i32 {
    match unsafe { at(dirfd, name) } {
        Ok((Some(d), p)) => d.handle.mkdir_at(&p).map_or_else(errno_of, |_| 0),
        Ok((None, p)) => files::mkdir(&p).map_or_else(errno_of, |_| 0),
        Err(e) => e,
    }
}
/// `flags` with `AT_REMOVEDIR` removes an empty folder, without it a file; Files checks
/// which it is as it removes it.
#[no_mangle]
pub unsafe extern "C" fn sys_unlinkat(dirfd: i32, name: *const c_char, flags: i32) -> i32 {
    let folder = flags & AT_REMOVEDIR != 0;
    match unsafe { at(dirfd, name) } {
        Ok((Some(d), p)) => d.handle.remove_at(&p, if folder { h::DIR } else { h::FILE }).map_or_else(errno_of, |_| 0),
        Ok((None, p)) => match files::stat(&p) {
            Ok(st) if st.dir != folder => if folder { -errno::ENOTDIR } else { -errno::EISDIR },
            Ok(_) => files::remove(&p).map_or_else(errno_of, |_| 0),
            Err(e) => errno_of(e),
        },
        Err(e) => e,
    }
}
#[no_mangle]
pub unsafe extern "C" fn sys_fstatat(dirfd: i32, name: *const c_char, out: *mut stat, _flags: i32) -> i32 {
    let st = match unsafe { at(dirfd, name) } {
        Ok((Some(d), p)) => d.handle.stat_at(&p),
        Ok((None, p)) if p.is_empty() => Ok(files::Stat { dir: true, ..Default::default() }),
        Ok((None, p)) => files::stat(&p),
        Err(e) => return e,
    };
    match st { Ok(st) => { fill_stat(&st, out); 0 } Err(e) => errno_of(e) }
}
#[no_mangle]
pub unsafe extern "C" fn sys_renameat(from_fd: i32, from: *const c_char, to_fd: i32, to: *const c_char) -> i32 {
    let ((a_dir, a), (b_dir, b)) = match unsafe { (at(from_fd, from), at(to_fd, to)) } { (Ok(a), Ok(b)) => (a, b), (Err(e), _) | (_, Err(e)) => return e };
    if a_dir.is_none() && b_dir.is_none() { return files::rename(&a, &b).map_or_else(errno_of, |_| 0); }
    h::rename(a_dir.as_ref().map(|d| &d.handle), &a, b_dir.as_ref().map(|d| &d.handle), &b).map_or_else(errno_of, |_| 0)
}
/// Makes everything the program wrote durable (Files commits all of it at once).
#[no_mangle]
pub extern "C" fn sys_fsync(fd: i32) -> i32 {
    if !matches!(table().get(fd as usize), Some(Some(_))) { return -errno::EBADF; }
    files::sync().map_or_else(errno_of, |_| 0)
}
#[no_mangle]
pub extern "C" fn sys_ftruncate(fd: i32, size: i64) -> i32 {
    if size < 0 { return -errno::EINVAL; }
    let f = match file(fd) { Ok(f) if f.write => f, Ok(_) => return -errno::EINVAL, Err(e) => return e };
    f.handle.truncate(size as u64).map_or_else(errno_of, |_| 0)
}

/// Reads at `offset` without moving the descriptor's position (`pread`). Asking for
/// nothing checks only that the descriptor is a file open for reading.
#[no_mangle]
pub unsafe extern "C" fn sys_pread(fd: i32, buf: *mut u8, len: usize, offset: i64) -> isize {
    if offset < 0 { return -errno::EINVAL as isize; }
    let f = match file(fd) { Ok(f) if f.read => f, Ok(_) => return -errno::EBADF as isize, Err(e) => return if e == -errno::EINVAL { -errno::ESPIPE as isize } else { e as isize } };
    if len == 0 { return 0; }
    let out = unsafe { core::slice::from_raw_parts_mut(buf, len) };
    f.handle.read_at(offset as u64, out).map_or_else(|e| errno_of(e) as isize, |n| n as isize)
}
/// Writes at `offset` without moving the descriptor's position (`pwrite`). Writing
/// nothing checks only that the descriptor is a file open for writing.
#[no_mangle]
pub unsafe extern "C" fn sys_pwrite(fd: i32, buf: *const u8, len: usize, offset: i64) -> isize {
    if offset < 0 { return -errno::EINVAL as isize; }
    let f = match file(fd) { Ok(f) if f.write => f, Ok(_) => return -errno::EBADF as isize, Err(e) => return if e == -errno::EINVAL { -errno::ESPIPE as isize } else { e as isize } };
    if len == 0 { return 0; }
    let data = unsafe { core::slice::from_raw_parts(buf, len) };
    match f.handle.write_at(offset as u64, data) {
        Ok(0) if !data.is_empty() => -errno::ENOSPC as isize,
        Ok(n) => n as isize,
        Err(e) => errno_of(e) as isize,
    }
}

#[no_mangle]
pub extern "C" fn sys_isatty(fd: i32) -> i32 { matches!(table().get(fd as usize), Some(Some(Open::Console(_)))) as i32 }

/// The console's terminal mode (`sex_pdx::console_relay::RAW`, `NO_ECHO`,
/// `NO_SIGNALS`) for the C library's termios: `mode` < 0 asks, else sets it. Returns the
/// mode (before, when setting), `-ENOTTY` for a descriptor that is not the console.
#[no_mangle]
pub extern "C" fn sys_console_mode(fd: i32, mode: i32) -> i32 {
    if !matches!(table().get(fd as usize), Some(Some(Open::Console(_)))) { return -errno::ENOTTY; }
    let before = console::mode() as i32;
    if mode >= 0 { console::set_mode(mode as u8); }
    before
}
#[no_mangle]
pub extern "C" fn sys_dup(fd: i32) -> i32 {
    let copy = match table().get(fd as usize) {
        Some(Some(Open::Console(n))) => Open::Console(*n),
        Some(Some(Open::File(f))) => Open::File(f.clone()),
        Some(Some(Open::Socket(s))) => Open::Socket(s.clone()),
        Some(Some(Open::Dir(d))) => Open::Dir(d.clone()),
        _ => return -errno::EBADF,
    };
    insert(copy)
}

#[no_mangle]
pub extern "C" fn sys_fcntl(fd: i32, cmd: i32, arg: i32) -> i32 {
    // F_DUPFD (0) and F_DUPFD_CLOEXEC (1030, how CPython's os.dup asks): a copy on
    // the lowest free number at or above `arg`.
    if cmd == 0 || cmd == 1030 {
        let mut below = Vec::new();
        let d = loop {
            let d = sys_dup(fd);
            if d < 0 || d >= arg {
                break d;
            }
            below.push(d);
        };
        for b in below {
            sys_close(b);
        }
        return d;
    }
    let entry = table().get(fd as usize).map(|o| o.as_ref().map(|o| match o { Open::Socket(s) => Some(s.clone()), _ => None }));
    match (entry, cmd) {
        (Some(Some(Some(s))), abi::F_GETFL) => if net::nonblocking(&s) { abi::O_NONBLOCK } else { 0 },
        (Some(Some(Some(s))), abi::F_SETFL) => { net::set_nonblocking(&s, arg & abi::O_NONBLOCK != 0); 0 }
        (Some(Some(_)), _) => 0,
        _ => -errno::EBADF,
    }
}

// ---- errors --------------------------------------------------------------------------

#[thread_local]
static mut ERRNO: i32 = 0;
#[no_mangle]
pub extern "C" fn sys_get_errno() -> i32 { unsafe { ERRNO } }
#[no_mangle]
pub extern "C" fn sys_errno() -> i32 { unsafe { ERRNO } }

// ---- sockets (see net.rs) -------------------------------------------------------------------

fn sock(fd: i32) -> Result<Arc<net::Sock>, i32> {
    match table().get(fd as usize) {
        Some(Some(Open::Socket(s))) => Ok(s.clone()),
        Some(Some(_)) => Err(-errno::ENOTSOCK),
        _ => Err(-errno::EBADF),
    }
}
macro_rules! on_sock { ($fd:expr, $s:ident => $body:expr) => { match sock($fd) { Ok($s) => $body, Err(e) => e as _ } } }

#[no_mangle]
pub extern "C" fn sys_socket(domain: i32, kind: i32, protocol: i32) -> i32 {
    match net::socket(domain, kind, protocol) { Ok(s) => insert(Open::Socket(Arc::new(s))), Err(e) => e }
}
#[no_mangle]
pub unsafe extern "C" fn sys_bind(s: i32, addr: *const abi::sockaddr, len: abi::socklen_t) -> i32 { on_sock!(s, k => unsafe { net::bind(&k, addr, len) }) }
#[no_mangle]
pub extern "C" fn sys_listen(s: i32, _backlog: i32) -> i32 { on_sock!(s, k => net::listen(&k)) }
/// SexOS's own: TLS on a connected socket, to `host` (see net::tls_start).
#[no_mangle]
pub unsafe extern "C" fn sys_tls_start(s: i32, host: *const u8, len: usize) -> i32 {
    if host.is_null() { return -errno::EFAULT; }
    let host = unsafe { core::slice::from_raw_parts(host, len) };
    on_sock!(s, k => net::tls_start(&k, host))
}
#[no_mangle]
pub unsafe extern "C" fn sys_connect(s: i32, addr: *const abi::sockaddr, len: abi::socklen_t) -> i32 { on_sock!(s, k => unsafe { net::connect(&k, addr, len) }) }
#[no_mangle]
pub unsafe extern "C" fn sys_accept(s: i32, addr: *mut abi::sockaddr, len: *mut abi::socklen_t) -> i32 {
    on_sock!(s, k => match unsafe { net::accept(&k, addr, len) } { Ok(new) => insert(Open::Socket(Arc::new(new))), Err(e) => e })
}
#[no_mangle]
pub unsafe extern "C" fn sys_recv(s: i32, buf: *mut u8, len: usize, flags: i32) -> isize {
    let out = unsafe { core::slice::from_raw_parts_mut(buf, len) };
    on_sock!(s, k => net::recv(&k, out, flags & abi::MSG_PEEK != 0))
}
#[no_mangle]
pub unsafe extern "C" fn sys_recvfrom(s: i32, buf: *mut u8, len: usize, flags: i32, addr: *mut abi::sockaddr, alen: *mut abi::socklen_t) -> isize {
    let out = unsafe { core::slice::from_raw_parts_mut(buf, len) };
    on_sock!(s, k => match net::recv_from(&k, out, flags & abi::MSG_PEEK != 0) {
        Ok((n, ip, port)) => { unsafe { net::write_address_pub(addr, alen, &ip, port) }; n as isize }
        Err(e) => e as isize,
    })
}
#[no_mangle]
pub unsafe extern "C" fn sys_send(s: i32, buf: *const core::ffi::c_void, len: usize, _flags: i32) -> isize {
    let data = unsafe { core::slice::from_raw_parts(buf as *const u8, len) };
    on_sock!(s, k => net::send(&k, data))
}
#[no_mangle]
pub unsafe extern "C" fn sys_sendto(s: i32, buf: *const core::ffi::c_void, len: usize, _flags: i32, addr: *const abi::sockaddr, alen: abi::socklen_t) -> isize {
    let data = unsafe { core::slice::from_raw_parts(buf as *const u8, len) };
    on_sock!(s, k => {
        if addr.is_null() { net::send(&k, data) } else {
            match unsafe { net::read_address_pub(addr, alen) } { Ok((ip, port)) => net::send_to(&k, data, &ip, port), Err(e) => e as isize }
        }
    })
}
#[no_mangle]
pub extern "C" fn sys_shutdown(s: i32, how: i32) -> i32 { on_sock!(s, k => net::shutdown(&k, how)) }
#[no_mangle]
pub unsafe extern "C" fn sys_getpeername(s: i32, addr: *mut abi::sockaddr, len: *mut abi::socklen_t) -> i32 { on_sock!(s, k => unsafe { net::peer_name(&k, addr, len) }) }
#[no_mangle]
pub unsafe extern "C" fn sys_getsockname(s: i32, addr: *mut abi::sockaddr, len: *mut abi::socklen_t) -> i32 { on_sock!(s, k => unsafe { net::sock_name(&k, addr, len) }) }
#[no_mangle]
pub extern "C" fn sys_getsockopt(s: i32, level: i32, name: i32, value: *mut core::ffi::c_void, len: *mut abi::socklen_t) -> i32 { on_sock!(s, k => net::get_option(&k, level, name, value, len)) }
#[no_mangle]
pub extern "C" fn sys_setsockopt(s: i32, level: i32, name: i32, value: *const core::ffi::c_void, len: abi::socklen_t) -> i32 { on_sock!(s, k => net::set_option(&k, level, name, value, len)) }
#[no_mangle]
pub extern "C" fn sys_ioctl(s: i32, cmd: i32, argp: *mut core::ffi::c_void) -> i32 {
    // The console's size in cells, as `struct winsize` (rows, columns, then pixels, 0).
    const TIOCGWINSZ: i32 = 0x5413;
    if cmd == TIOCGWINSZ {
        if !matches!(table().get(s as usize), Some(Some(Open::Console(_)))) { return -errno::ENOTTY; }
        if argp.is_null() { return -errno::EFAULT; }
        let (cols, rows, _) = console::size();
        unsafe { *(argp as *mut [u16; 4]) = [rows, cols, 0, 0]; }
        return 0;
    }
    if cmd != abi::FIONBIO { return -errno::EINVAL; }
    if argp.is_null() { return -errno::EFAULT; }
    let on = unsafe { *(argp as *const i32) } != 0;
    on_sock!(s, k => { net::set_nonblocking(&k, on); 0 })
}

/// Waits until one of `fds` is ready or `timeout` milliseconds pass (-1: no limit).
/// Files and folders are always ready; standard input is readable once a whole line
/// was typed (or the window closed); standard output and error are always writable;
/// sockets say what they have.
#[no_mangle]
pub unsafe extern "C" fn sys_poll(fds: *mut abi::pollfd, n: abi::nfds_t, timeout: i32) -> i32 {
    if fds.is_null() && n > 0 { return -errno::EFAULT; }
    let fds = unsafe { core::slice::from_raw_parts_mut(fds, n) };
    let began = sex_pdx::get_ticks();
    let mut round = 0u32;
    loop {
        let mut count = 0;
        for p in fds.iter_mut() {
            p.revents = if p.fd < 0 { 0 } else {
                enum Is { Sock(Arc<net::Sock>), Input, Output, Other }
                let entry = table().get(p.fd as usize).map(|o| o.as_ref().map(|o| match o {
                    Open::Socket(s) => Is::Sock(s.clone()),
                    Open::Console(0) => Is::Input,
                    Open::Console(_) => Is::Output,
                    _ => Is::Other,
                }));
                match entry {
                    Some(Some(Is::Sock(s))) => net::ready(&s, p.events),
                    Some(Some(Is::Input)) => if p.events & abi::POLLIN != 0 && console::input_ready() { abi::POLLIN } else { 0 },
                    Some(Some(Is::Output)) => p.events & abi::POLLOUT,
                    Some(Some(Is::Other)) => p.events & (abi::POLLIN | abi::POLLOUT),
                    _ => abi::POLLNVAL,
                }
            };
            if p.revents != 0 { count += 1; }
        }
        if count > 0 || timeout == 0 { return count; }
        if timeout > 0 && sex_pdx::get_ticks().saturating_sub(began) >= timeout as u64 { return 0; }
        round += 1;
        sex_app::thread::pause(round);
    }
}

#[no_mangle]
pub extern "C" fn sys_eventfd(_init: u64, _flags: i16) -> i32 { -errno::ENOSYS }

/// Names to addresses through the network service. The list is one allocation per
/// entry, freed by `sys_freeaddrinfo`.
#[no_mangle]
pub unsafe extern "C" fn sys_getaddrinfo(name: *const c_char, _service: *const c_char, hints: *const abi::addrinfo, out: *mut *mut abi::addrinfo) -> i32 {
    if name.is_null() || out.is_null() { return abi::EAI_FAIL; }
    let host = unsafe { CStr::from_ptr(name) }.to_bytes();
    let (family, socktype) = if hints.is_null() { (abi::AF_UNSPEC, 0) } else { unsafe { ((*hints).ai_family, (*hints).ai_socktype) } };
    let found = match net::lookup(host) { Ok(f) => f, Err(e) => return e };
    let mut head: *mut abi::addrinfo = core::ptr::null_mut();
    for ip in found.iter().rev() {
        let fam = if ip.is_ipv6() { abi::AF_INET6 } else { abi::AF_INET };
        if family != abi::AF_UNSPEC && family != fam { continue; }
        let storage = Box::into_raw(Box::new(unsafe { core::mem::zeroed::<abi::sockaddr_storage>() })) as *mut abi::sockaddr;
        let mut len = core::mem::size_of::<abi::sockaddr_storage>() as abi::socklen_t;
        unsafe { net::write_address_pub(storage, &mut len, ip, 0) };
        head = Box::into_raw(Box::new(abi::addrinfo {
            ai_flags: 0, ai_family: fam, ai_socktype: socktype, ai_protocol: 0, ai_addrlen: len,
            ai_canonname: core::ptr::null_mut(), ai_addr: storage, ai_next: head,
        }));
    }
    if head.is_null() { return abi::EAI_NONAME; }
    unsafe { *out = head; }
    0
}
#[no_mangle]
pub unsafe extern "C" fn sys_freeaddrinfo(mut ai: *mut abi::addrinfo) {
    while !ai.is_null() {
        let entry = unsafe { Box::from_raw(ai) };
        if !entry.ai_addr.is_null() { drop(unsafe { Box::from_raw(entry.ai_addr as *mut abi::sockaddr_storage) }); }
        ai = entry.ai_next;
    }
}
