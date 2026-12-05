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
    let block = ENV_BLOCK.get().map(|b| b.as_slice()).unwrap_or(&[]);
    let (folder, entries) = sex_pdx::console_relay::split_env_block(block);
    if !folder.is_empty() && path::set_cwd(folder).is_err() { sex_pdx::serial_record!("[std.cwd.refused]"); }
    // Words too long for the argument line, or with an `@file` among them, came with
    // the environment (`crate::process`): they are the words.
    if let Some(line) = ARGV_LINE.get() {
        words.truncate(1);
        words.extend(args::split(line));
    }
    let owned: Vec<std::ffi::CString> = words.into_iter().map(|w| std::ffi::CString::new(w).unwrap_or_default()).collect();
    let mut argv: Vec<*const c_char> = owned.iter().map(|s| s.as_ptr()).collect();
    argv.push(core::ptr::null());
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
    // The argument line, when it came this way, is no variable of the program's.
    let name = sex_pdx::console_relay::ARGV_NAME;
    let mut at = block.iter().position(|b| *b == 0).map_or(block.len(), |end| end + 1);
    while at < block.len() {
        let end = block[at..].iter().position(|b| *b == 0).map_or(block.len(), |n| at + n);
        if block[at..end].starts_with(name) && block.get(at + name.len()) == Some(&b'=') {
            let _ = ARGV_LINE.set(block[at + name.len() + 1..end].to_vec());
            block.drain(at..(end + 1).min(block.len()));
            break;
        }
        at = end + 1;
    }
    let _ = ENV_BLOCK.set(block);
}
/// The argument line that came with the environment (`console_relay::ARGV_NAME`).
static ARGV_LINE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();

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

pub(crate) fn sleep_ms(ms: u64) {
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
    Dir { entries: Vec<files::Entry>, given: bool },
    /// One end of a pipe inside this program (`std::io::pipe`, `pipe`), shared by its
    /// duplicates: the end closes with the last of them.
    Pipe(Arc<PipeEnd>),
    /// An `eventfd` (mio's waker), shared by its duplicates.
    Event(Arc<crate::net_ready::EventFd>),
}

/// A pipe inside this program: what was written and not yet read, and how many ends
/// of each kind are open.
struct Pipe {
    bytes: Mutex<std::collections::VecDeque<u8>>,
    readers: core::sync::atomic::AtomicUsize,
    writers: core::sync::atomic::AtomicUsize,
}
/// What a pipe holds before its writer waits for the reader.
const PIPE_BYTES: usize = 64 * 1024;
struct PipeEnd { pipe: Arc<Pipe>, write: bool }
impl Drop for PipeEnd {
    fn drop(&mut self) {
        let count = if self.write { &self.pipe.writers } else { &self.pipe.readers };
        count.fetch_sub(1, core::sync::atomic::Ordering::AcqRel);
        // A poller waiting on the other end sees the end (or the room) at once.
        crate::net_ready::BELL.ring();
    }
}
impl PipeEnd {
    /// Bytes waiting: None when there are none yet, `Some(0)` once every writer closed.
    fn take(&self, out: &mut [u8]) -> Option<usize> {
        let mut bytes = self.pipe.bytes.lock().unwrap_or_else(|e| e.into_inner());
        if bytes.is_empty() {
            return (out.is_empty() || self.pipe.writers.load(core::sync::atomic::Ordering::Acquire) == 0).then_some(0);
        }
        let n = out.len().min(bytes.len());
        for (to, b) in out.iter_mut().zip(bytes.drain(..n)) { *to = b; }
        Some(n)
    }
    fn read(&self, out: &mut [u8]) -> isize {
        if self.write { return -errno::EBADF as isize; }
        let mut round = 0;
        loop {
            if let Some(n) = self.take(out) { return n as isize; }
            round += 1;
            sex_app::thread::pause(round);
        }
    }
    fn write(&self, data: &[u8]) -> isize {
        if !self.write { return -errno::EBADF as isize; }
        let (mut done, mut round) = (0, 0);
        while done < data.len() {
            if self.pipe.readers.load(core::sync::atomic::Ordering::Acquire) == 0 { return if done > 0 { done as isize } else { -errno::EPIPE as isize }; }
            let mut bytes = self.pipe.bytes.lock().unwrap_or_else(|e| e.into_inner());
            let n = (data.len() - done).min(PIPE_BYTES.saturating_sub(bytes.len()));
            bytes.extend(&data[done..done + n]);
            drop(bytes);
            if n > 0 { crate::net_ready::BELL.ring(); }
            done += n;
            if n == 0 { round += 1; sex_app::thread::pause(round); } else { round = 0; }
        }
        done as isize
    }
    fn ready(&self) -> bool {
        self.write || !self.pipe.bytes.lock().unwrap_or_else(|e| e.into_inner()).is_empty() || self.pipe.writers.load(core::sync::atomic::Ordering::Acquire) == 0
    }
}

/// A pipe inside this program (`std::io::pipe`, `pipe`): `fds[0]` reads what `fds[1]`
/// writes. A read waits for bytes and is 0 once every copy of the writing end closed; a
/// write waits while 64 KiB are unread and is `EPIPE` once no reader is left. Either end
/// can be a child's stream (`crate::process`).
#[no_mangle]
pub unsafe extern "C" fn sys_sexos_pipe(fds: *mut i32) -> i32 {
    if fds.is_null() { return -errno::EFAULT; }
    let pipe = Arc::new(Pipe { bytes: Mutex::new(Default::default()), readers: 1.into(), writers: 1.into() });
    let r = insert(Open::Pipe(Arc::new(PipeEnd { pipe: pipe.clone(), write: false })));
    let w = insert(Open::Pipe(Arc::new(PipeEnd { pipe, write: true })));
    unsafe { *fds = r; *fds.add(1) = w; }
    0
}

/// What descriptor `fd` has to read now, without waiting: None when nothing yet, `Some(0)`
/// at its end (or when it cannot be read at all). For streams this library carries.
pub(crate) fn read_ready(fd: i32, out: &mut [u8]) -> Option<usize> {
    enum Is { File, Pipe(Arc<PipeEnd>), Sock(Arc<net::Sock>), Input, No }
    let is = match table().get(fd as usize) {
        Some(Some(Open::File(f))) if f.read => Is::File,
        Some(Some(Open::Pipe(p))) if !p.write => Is::Pipe(p.clone()),
        Some(Some(Open::Socket(s))) => Is::Sock(s.clone()),
        Some(Some(Open::Console(0))) => Is::Input,
        _ => Is::No,
    };
    match is {
        Is::File => Some(unsafe { sys_read(fd, out.as_mut_ptr(), out.len()) }.max(0) as usize),
        Is::Pipe(p) => p.take(out),
        Is::Sock(s) => (net::ready(&s, abi::POLLIN) != 0).then(|| net::recv(&s, out, false).max(0) as usize),
        Is::Input => if console::input_shared() == Some(true) { console::read_shared(out) } else { Some(0) },
        Is::No => Some(0),
    }
}

struct OpenFile {
    /// Where the file is now: a rename by this program moves it along (`sys_rename`).
    path: Mutex<Vec<u8>>,
    /// This open file's name for Files' advisory locks, and whether it holds one.
    token: u64,
    locked: core::sync::atomic::AtomicBool,
    read: bool,
    write: bool,
    append: bool,
    /// The position, held from choosing an offset until the read or write has moved
    /// it, so two tasks on one file never use the same bytes.
    pos: Mutex<u64>,
}
impl OpenFile {
    fn new(path: Vec<u8>, read: bool, write: bool, append: bool) -> Self {
        static NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);
        let token = NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        Self { path: Mutex::new(path), token, locked: false.into(), read, write, append, pos: Mutex::new(0) }
    }
    fn pos(&self) -> std::sync::MutexGuard<'_, u64> { self.pos.lock().unwrap_or_else(|e| e.into_inner()) }
    fn path(&self) -> Vec<u8> { self.path.lock().unwrap_or_else(|e| e.into_inner()).clone() }
}
/// Closing the last descriptor of an open file gives up its lock, as `flock` has it.
impl Drop for OpenFile {
    fn drop(&mut self) {
        if *self.locked.get_mut() { let _ = files::lock(&self.path(), self.token, w::LOCK_RELEASE); }
    }
}
fn file(fd: i32) -> Result<Arc<OpenFile>, i32> {
    match table().get(fd as usize) {
        Some(Some(Open::File(f))) => Ok(f.clone()),
        Some(Some(_)) => Err(-errno::EINVAL),
        _ => Err(-errno::EBADF),
    }
}

/// How long the open file `fd` is now.
pub(crate) fn file_len(fd: i32) -> Result<u64, i32> {
    files::stat(&file(fd)?.path()).map(|st| st.size).map_err(errno_of)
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

#[no_mangle]
pub unsafe extern "C" fn sys_open(name: *const c_char, flags: i32, _mode: i32) -> i32 {
    let p = match unsafe { resolve(name) } { Ok(p) => p, Err(e) => return e };
    let access = flags & 0o3;
    let (read, write) = (access != abi::O_WRONLY, access != abi::O_RDONLY);
    let found = files::stat(&p);
    if flags & abi::O_DIRECTORY != 0 {
        return match found {
            Ok(st) if st.dir => match files::list(&p) { Ok(entries) => insert(Open::Dir { entries, given: false }), Err(e) => errno_of(e) },
            Ok(_) => -errno::ENOTDIR,
            Err(e) => errno_of(e),
        };
    }
    match found {
        Ok(_) if flags & abi::O_CREAT != 0 && flags & abi::O_EXCL != 0 => return -errno::EEXIST,
        Ok(st) if st.dir => return if write { -errno::EISDIR } else { -errno::EISDIR },
        Ok(_) => if flags & abi::O_TRUNC != 0 && write { if let Err(e) = files::truncate(&p, 0) { return errno_of(e); } },
        Err(w::NOT_FOUND) if flags & abi::O_CREAT != 0 => if let Err(e) = files::create(&p) { return errno_of(e); },
        Err(e) => return errno_of(e),
    }
    insert(Open::File(Arc::new(OpenFile::new(p, read, write, flags & abi::O_APPEND != 0))))
}

#[no_mangle]
pub unsafe extern "C" fn sys_opendir(name: *const c_char) -> i32 { unsafe { sys_open(name, abi::O_RDONLY | abi::O_DIRECTORY, 0) } }

#[no_mangle]
pub extern "C" fn sys_close(fd: i32) -> i32 {
    let mut t = table();
    match t.get_mut(fd as usize) {
        Some(slot @ Some(_)) => { *slot = None; 0 }
        _ => failed(-errno::EBADF),
    }
}

#[no_mangle]
pub unsafe extern "C" fn sys_read(fd: i32, buf: *mut u8, len: usize) -> isize {
    let out = unsafe { core::slice::from_raw_parts_mut(buf, len) };
    let f = {
        let t = table();
        match t.get(fd as usize) {
            Some(Some(Open::Console(0))) => None,
            Some(Some(Open::File(f))) if f.read => Some(f.clone()),
            Some(Some(Open::Socket(s))) => { let s = s.clone(); drop(t); return failed(net::recv(&s, out, false)); }
            Some(Some(Open::Pipe(p))) => { let p = p.clone(); drop(t); return failed(p.read(out)); }
            Some(Some(Open::Event(e))) => { let e = e.clone(); drop(t); return failed(event_read(&e, out)); }
            _ => return failed(-errno::EBADF as isize),
        }
    };
    let Some(f) = f else { return console::read(out) as isize };
    let mut pos = f.pos();
    match files::read_at(&f.path(), *pos, out) {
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
            Some(Some(Open::Socket(s))) => { let s = s.clone(); drop(t); return failed(net::send(&s, data)); }
            Some(Some(Open::Pipe(p))) => { let p = p.clone(); drop(t); return failed(p.write(data)); }
            Some(Some(Open::Event(e))) => { let e = e.clone(); drop(t); return failed(event_write(&e, data)); }
            _ => return failed(-errno::EBADF as isize),
        }
    };
    // Appends from two descriptors of one file still race on the end; within one open
    // file the position lock orders them.
    let mut pos = f.pos();
    let path = f.path();
    let at = if f.append { match files::stat(&path) { Ok(st) => st.size, Err(e) => return errno_of(e) as isize } } else { *pos };
    match files::write_at(&path, at, data) {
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
        abi::SEEK_END => match files::stat(&f.path()) { Ok(st) => st.size as i64, Err(e) => return errno_of(e) as isize },
        _ => return -errno::EINVAL as isize,
    };
    let to = base + offset as i64;
    if to < 0 { return -errno::EINVAL as isize; }
    *pos = to as u64;
    to as isize
}

#[no_mangle]
pub unsafe extern "C" fn sys_fstat(fd: i32, out: *mut stat) -> i32 {
    let path = match table().get(fd as usize) {
        Some(Some(Open::File(f))) => f.path(),
        Some(Some(Open::Console(_))) => {
            let mut s: stat = unsafe { core::mem::zeroed() };
            s.st_mode = abi::S_IFCHR | 0o620;
            unsafe { *out = s; }
            return 0;
        }
        Some(Some(Open::Dir { .. })) => { fill_stat(&files::Stat { dir: true, ..Default::default() }, out); return 0; }
        Some(Some(Open::Socket(_))) => {
            let mut s: stat = unsafe { core::mem::zeroed() };
            s.st_mode = abi::S_IFSOCK | 0o777;
            unsafe { *out = s; }
            return 0;
        }
        Some(Some(Open::Pipe(_) | Open::Event(_))) => {
            let mut s: stat = unsafe { core::mem::zeroed() };
            s.st_mode = abi::S_IFIFO | 0o600;
            unsafe { *out = s; }
            return 0;
        }
        _ => return -errno::EBADF,
    };
    match files::stat(&path) { Ok(st) => { fill_stat(&st, out); 0 } Err(e) => errno_of(e) }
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
    let mut t = table();
    let Some(Some(Open::Dir { entries, given })) = t.get_mut(fd as usize) else { return -errno::EBADF as i64 };
    if *given { return 0; }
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
    *given = true;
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
    if let Err(e) = files::rename(&a, &b) { return errno_of(e); }
    // Files this program has open move with their names, as open files do: a build
    // tool writes a temporary file, renames it into place and only then closes it.
    for open in table().iter().flatten() {
        let Open::File(f) = open else { continue };
        let mut path = f.path.lock().unwrap_or_else(|e| e.into_inner());
        if *path == a { *path = b.clone(); }
        else if path.len() > a.len() && path.starts_with(&a) && path[a.len()] == b'/' {
            let mut moved = b.clone();
            moved.extend_from_slice(&path[a.len()..]);
            *path = moved;
        }
    }
    0
}

/// Sets when the file or folder at `name` was last modified (`File::set_modified`,
/// `utimensat`): seconds since the Unix epoch. Volumes keep whole seconds.
#[no_mangle]
pub unsafe extern "C" fn sys_sexos_set_mtime(name: *const c_char, seconds: i64) -> i32 {
    let p = match unsafe { resolve(name) } { Ok(p) => p, Err(e) => return e };
    files::set_modified(&p, seconds.max(0) as u64).map_or_else(errno_of, |_| 0)
}
/// The same for an open file (`futimens`).
#[no_mangle]
pub extern "C" fn sys_sexos_fset_mtime(fd: i32, seconds: i64) -> i32 {
    let f = match file(fd) { Ok(f) => f, Err(e) => return e };
    files::set_modified(&f.path(), seconds.max(0) as u64).map_or_else(errno_of, |_| 0)
}

/// `flock`'s operations, with Linux's numbers.
pub const LOCK_SH: i32 = 1;
pub const LOCK_EX: i32 = 2;
pub const LOCK_NB: i32 = 4;
pub const LOCK_UN: i32 = 8;
/// An advisory lock on an open file (`File::lock`, `File::try_lock`, `flock`): shared
/// or exclusive between every open file of every program (two opens of one file in
/// this program too), held until unlocked or the last descriptor closes, and ended by
/// Files when the run ends. Without `LOCK_NB` it waits; with it, `-EWOULDBLOCK` (which
/// is `EAGAIN`) while another holder is in the way.
#[no_mangle]
pub extern "C" fn sys_sexos_flock(fd: i32, op: i32) -> i32 {
    let f = match file(fd) { Ok(f) => f, Err(e) => return e };
    use core::sync::atomic::Ordering::Release;
    let kind = match op & !LOCK_NB {
        LOCK_UN => {
            let r = files::lock(&f.path(), f.token, w::LOCK_RELEASE).map_or_else(errno_of, |_| 0);
            if r == 0 { f.locked.store(false, Release); }
            return r;
        }
        LOCK_SH => w::LOCK_SHARED,
        LOCK_EX => w::LOCK_EXCLUSIVE,
        _ => return -errno::EINVAL,
    };
    let mut wait = 1u64;
    loop {
        match files::lock(&f.path(), f.token, kind) {
            Ok(()) => { f.locked.store(true, Release); return 0; }
            Err(w::LOCKED) if op & LOCK_NB != 0 => return -errno::EAGAIN,
            Err(w::LOCKED) => { console::interrupt_point(); sleep_ms(wait); wait = (wait * 2).min(50); }
            Err(e) => return errno_of(e),
        }
    }
}

/// `path` as the program would spell it in full (`std::fs::canonicalize`, `realpath`):
/// from its folder (`/`), `.` and `..` worked out, and it must exist. Into `out[..len]`
/// with a NUL after it; its length, or `-ERANGE` when it does not fit.
#[no_mangle]
pub unsafe extern "C" fn sys_sexos_canonical(name: *const c_char, out: *mut u8, len: usize) -> isize {
    if name.is_null() || out.is_null() { return -(errno::EFAULT as isize); }
    let asked = unsafe { CStr::from_ptr(name) }.to_bytes();
    let shown = match crate::fs::canonical(asked) {
        Ok(p) => p.into_os_string().into_encoded_bytes(),
        Err(e) => return -(e.raw_os_error().unwrap_or(if e.kind() == std::io::ErrorKind::PermissionDenied { errno::EACCES } else { errno::EINVAL }) as isize),
    };
    let p = match path::resolve(asked) { Ok(p) => p, Err(_) => return -(errno::EACCES as isize) };
    if !p.is_empty() { if let Err(e) = files::stat(&p) { return errno_of(e) as isize; } }
    if shown.len() + 1 > len { return -(errno::ERANGE as isize); }
    unsafe { core::ptr::copy_nonoverlapping(shown.as_ptr(), out, shown.len()); *out.add(shown.len()) = 0; }
    shown.len() as isize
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
    files::truncate(&f.path(), size as u64).map_or_else(errno_of, |_| 0)
}

/// Reads at `offset` without moving the descriptor's position (`pread`). Asking for
/// nothing checks only that the descriptor is a file open for reading.
#[no_mangle]
pub unsafe extern "C" fn sys_pread(fd: i32, buf: *mut u8, len: usize, offset: i64) -> isize {
    if offset < 0 { return -errno::EINVAL as isize; }
    let f = match file(fd) { Ok(f) if f.read => f, Ok(_) => return -errno::EBADF as isize, Err(e) => return if e == -errno::EINVAL { -errno::ESPIPE as isize } else { e as isize } };
    if len == 0 { return 0; }
    let out = unsafe { core::slice::from_raw_parts_mut(buf, len) };
    files::read_at(&f.path(), offset as u64, out).map_or_else(|e| errno_of(e) as isize, |n| n as isize)
}
/// Writes at `offset` without moving the descriptor's position (`pwrite`). Writing
/// nothing checks only that the descriptor is a file open for writing.
#[no_mangle]
pub unsafe extern "C" fn sys_pwrite(fd: i32, buf: *const u8, len: usize, offset: i64) -> isize {
    if offset < 0 { return -errno::EINVAL as isize; }
    let f = match file(fd) { Ok(f) if f.write => f, Ok(_) => return -errno::EBADF as isize, Err(e) => return if e == -errno::EINVAL { -errno::ESPIPE as isize } else { e as isize } };
    if len == 0 { return 0; }
    let data = unsafe { core::slice::from_raw_parts(buf, len) };
    match files::write_at(&f.path(), offset as u64, data) {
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
        Some(Some(Open::Pipe(p))) => Open::Pipe(p.clone()),
        Some(Some(Open::Event(e))) => Open::Event(e.clone()),
        Some(Some(Open::Dir { entries, given })) => Open::Dir { entries: entries.clone(), given: *given },
        _ => return failed(-errno::EBADF),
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
    if let Some(Some(Open::Event(e))) = table().get(fd as usize) {
        return match cmd {
            abi::F_GETFL => if e.nonblocking() { abi::O_NONBLOCK } else { 0 },
            abi::F_SETFL => { e.set_nonblocking(arg & abi::O_NONBLOCK != 0); 0 }
            _ => 0,
        };
    }
    let entry = table().get(fd as usize).map(|o| o.as_ref().map(|o| match o { Open::Socket(s) => Some(s.clone()), _ => None }));
    match (entry, cmd) {
        (Some(Some(Some(s))), abi::F_GETFL) => if net::nonblocking(&s) { abi::O_NONBLOCK } else { 0 },
        (Some(Some(Some(s))), abi::F_SETFL) => { net::set_nonblocking(&s, arg & abi::O_NONBLOCK != 0); 0 }
        (Some(Some(_)), _) => 0,
        _ => failed(-errno::EBADF),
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
macro_rules! on_sock { ($fd:expr, $s:ident => $body:expr) => { failed(match sock($fd) { Ok($s) => $body, Err(e) => e as _ }) } }

#[no_mangle]
pub extern "C" fn sys_socket(domain: i32, kind: i32, protocol: i32) -> i32 {
    failed(match net::socket(domain, kind, protocol) { Ok(s) => insert(Open::Socket(Arc::new(s))), Err(e) => e })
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
    if cmd != abi::FIONBIO { return failed(-errno::EINVAL); }
    if argp.is_null() { return failed(-errno::EFAULT); }
    let on = unsafe { *(argp as *const i32) } != 0;
    if let Some(Some(Open::Event(e))) = table().get(s as usize) { e.set_nonblocking(on); return 0; }
    on_sock!(s, k => { net::set_nonblocking(&k, on); 0 })
}

/// Waits until one of `fds` is ready or `timeout` milliseconds pass (-1: no limit).
/// Files and folders are always ready; standard input is readable once a whole line
/// was typed (or the window closed); standard output and error are always writable;
/// sockets say what they have; an eventfd is readable while its count is above 0.
///
/// Between looks it sleeps on the program's readiness bell (`net_ready`), so an
/// eventfd write or pipe write from another thread (mio's waker) ends the wait at
/// once. Sockets and the console only answer when asked, so a set holding one also
/// looks again each millisecond, after a few rounds of only yielding.
#[no_mangle]
pub unsafe extern "C" fn sys_poll(fds: *mut abi::pollfd, n: abi::nfds_t, timeout: i32) -> i32 {
    if fds.is_null() && n > 0 { return failed(-errno::EFAULT); }
    let fds = unsafe { core::slice::from_raw_parts_mut(fds, n) };
    let began = sex_pdx::get_ticks();
    let mut round = 0u32;
    loop {
        let seen = crate::net_ready::BELL.seen();
        let mut count = 0;
        let mut asks = false;
        for p in fds.iter_mut() {
            p.revents = if p.fd < 0 { 0 } else {
                enum Is { Sock(Arc<net::Sock>), Pipe(Arc<PipeEnd>), Event(Arc<crate::net_ready::EventFd>), Input, Output, Other }
                let entry = table().get(p.fd as usize).map(|o| o.as_ref().map(|o| match o {
                    Open::Socket(s) => Is::Sock(s.clone()),
                    Open::Pipe(p) => Is::Pipe(p.clone()),
                    Open::Event(e) => Is::Event(e.clone()),
                    Open::Console(0) => Is::Input,
                    Open::Console(_) => Is::Output,
                    _ => Is::Other,
                }));
                match entry {
                    Some(Some(Is::Sock(s))) => { asks = true; net::ready(&s, p.events) }
                    Some(Some(Is::Pipe(end))) => if end.ready() { p.events & if end.write { abi::POLLOUT } else { abi::POLLIN } } else { 0 },
                    Some(Some(Is::Event(e))) => {
                        let c = e.count();
                        (if c > 0 { p.events & abi::POLLIN } else { 0 }) | (if c < crate::net_ready::EVENT_MAX { p.events & abi::POLLOUT } else { 0 })
                    }
                    Some(Some(Is::Input)) => { asks = true; if p.events & abi::POLLIN != 0 && console::input_ready() { abi::POLLIN } else { 0 } }
                    Some(Some(Is::Output)) => p.events & abi::POLLOUT,
                    Some(Some(Is::Other)) => p.events & (abi::POLLIN | abi::POLLOUT),
                    _ => abi::POLLNVAL,
                }
            };
            if p.revents != 0 { count += 1; }
        }
        if count > 0 || timeout == 0 { return count; }
        let spent = sex_pdx::get_ticks().saturating_sub(began);
        if timeout > 0 && spent >= timeout as u64 { return 0; }
        let left = (timeout > 0).then(|| timeout as u64 - spent);
        match crate::net_ready::round_sleep(round, asks, left) {
            None => sex_pdx::sys_yield(),
            Some(ms) => crate::net_ready::BELL.sleep(seen, ms),
        }
        round = round.saturating_add(1);
    }
}

/// An eventfd (Linux's rules, `net_ready::EventFd`): mio wakes a polling thread with one.
#[no_mangle]
pub extern "C" fn sys_eventfd(initial: u64, flags: i16) -> i32 {
    insert(Open::Event(Arc::new(crate::net_ready::EventFd::new(initial, flags))))
}

/// Reads an eventfd's count as 8 bytes, waiting for one above 0 unless non-blocking.
fn event_read(e: &crate::net_ready::EventFd, out: &mut [u8]) -> isize {
    use crate::net_ready::{Step, BELL};
    if out.len() < 8 { return -errno::EINVAL as isize; }
    loop {
        let seen = BELL.seen();
        match e.try_read() {
            Step::Done(v) => { out[..8].copy_from_slice(&v.to_ne_bytes()); BELL.ring(); return 8; }
            Step::Wait if e.nonblocking() => return -errno::EAGAIN as isize,
            Step::Wait => BELL.sleep(seen, 0),
        }
    }
}
/// Adds 8 bytes' worth to an eventfd's count, waiting for room unless non-blocking.
fn event_write(e: &crate::net_ready::EventFd, data: &[u8]) -> isize {
    use crate::net_ready::{Step, BELL};
    if data.len() < 8 { return -errno::EINVAL as isize; }
    let v = u64::from_ne_bytes(data[..8].try_into().unwrap());
    if v == u64::MAX { return -errno::EINVAL as isize; }
    loop {
        let seen = BELL.seen();
        match e.try_write(v) {
            Step::Done(_) => { BELL.ring(); return 8; }
            Step::Wait if e.nonblocking() => return -errno::EAGAIN as isize,
            Step::Wait => BELL.sleep(seen, 0),
        }
    }
}

/// Hermit's calls answer a negative error number; C code and crates that call them
/// through `libc` (mio, socket2) read `errno` instead, so failures set it too.
fn failed<T: Copy + TryInto<i64>>(r: T) -> T {
    let v: i64 = r.try_into().unwrap_or(0);
    if v < 0 { unsafe { ERRNO = (-v) as i32; } }
    r
}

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
