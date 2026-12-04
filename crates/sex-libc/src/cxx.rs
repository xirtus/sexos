// SPDX-License-Identifier: GPL-3.0-only
//! What C++ code needs from the C library beyond C: running static constructors and
//! recording `atexit` work. A SexOS program ends by finishing its task, so exit-time
//! destructors are recorded and run only through `exit()`.
use crate::{c_int, c_void};

#[cfg(any(target_os = "none", target_os = "hermit"))]
unsafe extern "C" {
    static __init_array_start: [unsafe extern "C" fn(); 0];
    static __init_array_end: [unsafe extern "C" fn(); 0];
}

/// Runs the program's static constructors (`.init_array`) once, in order. A program
/// with C++ calls this at start, before any C++ code.
#[cfg(any(target_os = "none", target_os = "hermit"))]
pub unsafe fn run_constructors() {
    static DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, core::sync::atomic::Ordering::AcqRel) { return; }
    let mut at = core::ptr::addr_of!(__init_array_start) as *const unsafe extern "C" fn();
    let end = core::ptr::addr_of!(__init_array_end) as *const unsafe extern "C" fn();
    while at < end {
        unsafe { (*at)() };
        at = unsafe { at.add(1) };
    }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub static mut __dso_handle: *mut c_void = core::ptr::null_mut();

const MAX_EXIT: usize = 64;
static mut AT_EXIT: [(usize, usize); MAX_EXIT] = [(0, 0); MAX_EXIT];
static COUNT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Records a destructor for `exit()`. Static objects register here.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn __cxa_atexit(f: unsafe extern "C" fn(*mut c_void), arg: *mut c_void, _dso: *mut c_void) -> c_int {
    let i = COUNT.fetch_add(1, core::sync::atomic::Ordering::AcqRel);
    if i >= MAX_EXIT { return 0; } // never run: the program ends without them
    unsafe { (*core::ptr::addr_of_mut!(AT_EXIT))[i] = (f as usize, arg as usize) };
    0
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn atexit(f: unsafe extern "C" fn()) -> c_int {
    unsafe extern "C" fn call(f: *mut c_void) { let f: unsafe extern "C" fn() = unsafe { core::mem::transmute(f) }; unsafe { f() } }
    unsafe { __cxa_atexit(call, f as *mut c_void, core::ptr::null_mut()) }
}

/// Runs recorded exit work, newest first. Called by `exit()`.
pub(crate) fn run_at_exit() {
    let n = COUNT.swap(0, core::sync::atomic::Ordering::AcqRel).min(MAX_EXIT);
    for i in (0..n).rev() {
        let (f, arg) = unsafe { (*core::ptr::addr_of!(AT_EXIT))[i] };
        let f: unsafe extern "C" fn(*mut c_void) = unsafe { core::mem::transmute(f) };
        unsafe { f(arg as *mut c_void) };
    }
}

// ---- the program's own image, for the C++ unwinder -------------------------------------
//
// libunwind (folded into libc++abi.a, scripts/build_libcxx.sh) finds a throwing
// function's unwind tables by walking the loaded images with `dl_iterate_phdr` and
// reading PT_GNU_EH_FRAME. A SexOS program is one static image with no shared objects,
// so there is exactly one entry: the program itself, found through the linker's
// `__ehdr_start` (the ELF header sits at the start of the first load segment).

/// musl's `struct dl_phdr_info`.
#[repr(C)]
pub struct dl_phdr_info {
    pub dlpi_addr: usize,
    pub dlpi_name: *const crate::c_char,
    pub dlpi_phdr: *const c_void,
    pub dlpi_phnum: u16,
    pub dlpi_adds: u64,
    pub dlpi_subs: u64,
    pub dlpi_tls_modid: usize,
    pub dlpi_tls_data: *mut c_void,
}

#[cfg(any(target_os = "none", target_os = "hermit"))]
unsafe extern "C" {
    static __ehdr_start: u8;
}

/// The program's load bias and program headers: what `dl_iterate_phdr` reports.
#[cfg(any(target_os = "none", target_os = "hermit"))]
fn own_image() -> dl_phdr_info {
    const PT_LOAD: u32 = 1;
    unsafe {
        let ehdr = core::ptr::addr_of!(__ehdr_start) as usize;
        let phoff = core::ptr::read_unaligned((ehdr + 32) as *const u64) as usize;
        let phnum = core::ptr::read_unaligned((ehdr + 56) as *const u16);
        let phdr = ehdr + phoff;
        // The header's own link address is the vaddr of the load segment at offset 0;
        // the bias is where it really is minus that.
        let mut link = 0usize;
        for i in 0..phnum as usize {
            let h = phdr + i * 56;
            let kind = core::ptr::read_unaligned(h as *const u32);
            let offset = core::ptr::read_unaligned((h + 8) as *const u64);
            if kind == PT_LOAD && offset == 0 {
                link = core::ptr::read_unaligned((h + 16) as *const u64) as usize;
                break;
            }
        }
        dl_phdr_info {
            dlpi_addr: ehdr.wrapping_sub(link),
            dlpi_name: c"".as_ptr(),
            dlpi_phdr: phdr as *const c_void,
            dlpi_phnum: phnum,
            dlpi_adds: 1,
            dlpi_subs: 0,
            dlpi_tls_modid: 0,
            dlpi_tls_data: core::ptr::null_mut(),
        }
    }
}

/// Calls `f` once, for the program's own image (there are no shared objects).
#[cfg(any(target_os = "none", target_os = "hermit"))]
#[no_mangle]
pub unsafe extern "C" fn dl_iterate_phdr(
    f: Option<unsafe extern "C" fn(*mut dl_phdr_info, usize, *mut c_void) -> c_int>,
    data: *mut c_void,
) -> c_int {
    let Some(f) = f else { return 0 };
    let mut info = own_image();
    unsafe { f(&mut info, core::mem::size_of::<dl_phdr_info>(), data) }
}

/// No symbol table is loaded at run time, so no address has a name: always 0 (not
/// found). libunwind asks only to name frames in its own diagnostics.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn dladdr(_addr: *const c_void, _info: *mut c_void) -> c_int { 0 }
