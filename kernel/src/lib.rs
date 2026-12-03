#![no_std]
#![cfg_attr(target_arch = "x86_64", feature(abi_x86_interrupt))]

#[cfg(target_arch = "x86_64")] extern crate alloc;

// ── x86_64-only & shared modules ────────────────────────────────────────────
#[cfg(target_arch = "x86_64")] pub mod serial;
pub mod boot_cost;
pub mod boot_dag;
#[cfg(target_arch = "x86_64")] pub mod console;
#[cfg(target_arch = "x86_64")] pub mod console_font;
#[cfg(target_arch = "x86_64")] pub mod crash_log;
#[cfg(target_arch = "x86_64")] pub mod cpu_account;
pub mod mesh_stats;
#[cfg(target_arch = "x86_64")] pub mod memory;
pub mod memory_pressure;
#[cfg(target_arch = "x86_64")] pub mod hal;
#[cfg(target_arch = "x86_64")] pub mod pku;
#[cfg(target_arch = "x86_64")] pub mod smap;
pub mod cpu_hardening;
pub mod gate;
pub mod jitter;
pub mod fpu;
#[cfg(target_arch = "x86_64")] pub mod capability;
#[cfg(target_arch = "x86_64")] pub mod capability_slot;
pub mod capability_table;
pub mod cap_fast_cache;
#[cfg(target_arch = "x86_64")] pub mod pci_command;
pub mod virtio_boot;
pub mod entropy_source;
pub mod clock_source;
pub mod trust_source;
#[cfg(target_arch = "x86_64")] pub mod boot_memory;
pub mod boot_display_state;
pub mod boot_display;
pub mod boot_network_state;
pub mod boot_network;
#[cfg(target_arch = "x86_64")] pub mod paging;
#[cfg(target_arch = "x86_64")] pub mod paging_state;
#[cfg(target_arch = "x86_64")] pub mod app_resource_state;
#[cfg(target_arch = "x86_64")] pub mod app_catalog_state;
#[cfg(target_arch = "x86_64")] pub mod app_resources;
pub use sex_pdx::program_image;
pub mod program_records;
pub mod program_tenancy;
pub mod views;
pub mod views_rules;
pub mod program_frames;
pub mod program_workers;
pub mod denim;
pub mod service_memory;
pub mod service_restart;
pub mod service_stack;
pub mod history_recovery;
#[cfg(target_arch = "x86_64")] pub(crate) mod pci_bar_bounds;
pub(crate) mod nic_boot;
pub(crate) mod device_lease;
pub mod device_irq;
#[cfg(target_arch = "x86_64")] pub(crate) mod boot_frame_reservations;
#[cfg(target_arch = "x86_64")] pub mod ipc;
#[cfg(target_arch = "x86_64")] pub mod ipc_ring;
pub mod ipc_v2;
pub mod zc_ring;
#[cfg(target_arch = "x86_64")] pub mod gdt;
#[cfg(target_arch = "x86_64")] pub mod interrupts;
#[cfg(target_arch = "x86_64")] pub mod core_local;
#[cfg(target_arch = "x86_64")] pub mod apic;
pub mod apic_timer;
#[cfg(target_arch = "x86_64")] pub mod smp;
#[cfg(target_arch = "x86_64")] pub mod scheduler;
#[cfg(target_arch = "x86_64")] pub mod elf;
#[cfg(target_arch = "x86_64")] pub mod loader;
#[cfg(target_arch = "x86_64")] pub mod drivers;
#[cfg(target_arch = "x86_64")] pub mod pd;
#[cfg(target_arch = "x86_64")] pub mod syscalls;
#[cfg(target_arch = "x86_64")] pub mod capabilities;
#[cfg(target_arch = "x86_64")] pub mod init;
#[cfg(target_arch = "x86_64")] pub mod graphics;
#[cfg(target_arch = "x86_64")] pub mod devmgr;
pub mod pci_power;
pub mod hotplug;
pub mod iommu;
pub mod iommu_selftest;
pub mod vmd;
#[cfg(target_arch = "x86_64")] pub mod vmx;
pub mod svm;
#[cfg(target_arch = "x86_64")] pub mod keyboard;
pub mod arch;

pub const MAP_MEMORY_SYSCALL_NUM: u64 = 30;
pub const ALLOCATE_MEMORY_SYSCALL_NUM: u64 = 31;

#[cfg(target_arch = "x86_64")] pub use crate::memory::allocator;
#[cfg(target_arch = "x86_64")] #[global_allocator]
pub static ALLOCATOR: crate::memory::kheap::KernelHeap = crate::memory::kheap::KernelHeap::empty();
#[cfg(target_arch = "x86_64")] pub const HEAP_START: usize = 0x_4444_4444_0000;
/// Most address space the kernel heap may grow into; cap set from RAM at BOOT (memory::kheap).
#[cfg(target_arch = "x86_64")] pub const HEAP_SIZE: usize = 64 * 1024 * 1024 * 1024;
#[cfg(target_arch = "x86_64")] const _: () = assert!(HEAP_START as u64 >= crate::memory::va_allocator::SHARED_VA_END);
/// What BOOT maps; the heap grows past it on demand (memory::kheap).
#[cfg(target_arch = "x86_64")] pub const HEAP_INITIAL: usize = 32 * 1024 * 1024;

#[cfg(target_arch = "x86_64")]
use limine::{BaseRevision, RequestsStartMarker, RequestsEndMarker, request::{FramebufferRequest, HhdmRequest, MemmapRequest, ModulesRequest, RsdpRequest, StackSizeRequest}};

// Limine 7.x protocol: start marker, base revision, all requests, end marker — in order
#[cfg(target_arch = "x86_64")] #[used] #[link_section = ".limine_requests_start"]
static _LIMINE_START: RequestsStartMarker = RequestsStartMarker::new();
#[cfg(target_arch = "x86_64")] #[used] #[link_section = ".limine_requests"]
static _LIMINE_BASE: BaseRevision = BaseRevision::new();
// Revision 1: Limine also lists the other modes the firmware offers.
#[cfg(target_arch = "x86_64")] #[used] #[link_section = ".limine_requests"]
pub static FB_REQUEST: FramebufferRequest = unsafe { FramebufferRequest::new_raw([0x9d5827dcd881dd75, 0xa3148604f6fab11b], 1, ()) };
#[cfg(target_arch = "x86_64")] #[used] #[link_section = ".limine_requests"]
pub static MEMMAP_REQUEST: MemmapRequest = MemmapRequest::new();
#[cfg(target_arch = "x86_64")] #[used] #[link_section = ".limine_requests"]
pub static HHDM_REQUEST: HhdmRequest = HhdmRequest::new();
#[cfg(target_arch = "x86_64")] #[used] #[link_section = ".limine_requests"]
pub static RSDP_REQUEST: RsdpRequest = RsdpRequest::new();
#[cfg(target_arch = "x86_64")] #[used] #[link_section = ".limine_requests"]
pub static MODULE_REQUEST: ModulesRequest = ModulesRequest::new();
#[cfg(target_arch = "x86_64")] #[used] #[link_section = ".limine_requests"]
pub static MP_REQUEST: limine::request::MpRequest = limine::request::MpRequest::new(0);
#[cfg(target_arch = "x86_64")] #[used] #[link_section = ".limine_requests"]
pub static KERNEL_FILE_REQUEST: limine::request::ExecutableFileRequest = limine::request::ExecutableFileRequest::new();
#[cfg(target_arch = "x86_64")] #[used] #[link_section = ".limine_requests"]
pub static SMBIOS_REQUEST: limine::request::SmbiosRequest = limine::request::SmbiosRequest::new();
#[cfg(target_arch = "x86_64")] #[used] #[link_section = ".limine_requests"]
static _STACK_SIZE: StackSizeRequest = StackSizeRequest::new(1024 * 1024); // 1 MiB
#[cfg(target_arch = "x86_64")] #[used] #[link_section = ".limine_requests_end"]
static _LIMINE_END: RequestsEndMarker = RequestsEndMarker::new();

#[cfg(target_arch = "x86_64")]
pub fn boot_cmdline() -> &'static str {
    KERNEL_FILE_REQUEST.response().map(|r| r.executable_file().cmdline()).unwrap_or("")
}
#[cfg(target_arch = "x86_64")]
pub fn boot_option(word: &str) -> bool { boot_cmdline().split_ascii_whitespace().any(|w| w == word) }
#[cfg(target_arch = "x86_64")]
pub fn safe_start() -> bool { boot_option("safe") }

#[cfg(target_arch = "x86_64")]
pub fn kernel_init() {
    // 0. The screen first: every line from here on is drawn on it until Display starts.
    if let Some(fb) = FB_REQUEST.response().and_then(|r| r.framebuffers().iter().next()) {
        console::init(&fb);
    }
    // 1. HAL first: GDT + IDT + CR4.PKE — must precede any exception-prone code
    hal::init();

    // 2. Memory: heap + GLOBAL_VAS — must precede any Box/alloc
    let mmap = MEMMAP_REQUEST.response().unwrap_or_else(|| { serial_println!("FATAL: Limine memmap missing"); loop { core::hint::spin_loop(); } });
    let hhdm = HHDM_REQUEST.response().unwrap_or_else(|| { serial_println!("FATAL: Limine HHDM missing"); loop { core::hint::spin_loop(); } });
    let pstore = crash_log::pstore_usable(mmap);
    memory::manager::init(mmap, hhdm.offset);
    crash_log::init(hhdm.offset, pstore);
    if crash_log::show_earlier_on_boot_screen() { console::pause_seconds(4); }

    unsafe { crate::core_local::CoreLocal::init(0); }
    serial_println!("kernel: CoreLocal initialized for BSP");

    // 3. Advanced Hardware (APIC + Timer)
    let rsdp_res = RSDP_REQUEST.response();
    serial_println!("kernel: RSDP Response present: {}", rsdp_res.is_some());
    let rsdp_virt = rsdp_res.map(|r| r.address as usize).unwrap_or(0);
    serial_println!("kernel: RSDP Virtual Address: {:#x}", rsdp_virt);
    let rsdp_phys = if rsdp_virt >= hhdm.offset as usize { rsdp_virt - hhdm.offset as usize } else { rsdp_virt };
    serial_println!("kernel: RSDP Physical Address: {:#x}", rsdp_phys);

    iommu::RSDP.store(rsdp_phys as u64, core::sync::atomic::Ordering::Release);
    hal::init_advanced(rsdp_phys as u64, hhdm.offset);
    if let Some(mp) = MP_REQUEST.response() { smp::boot_aps(mp); }
    keyboard::init();
    init::init();

    // 5. Start Scheduler: disable interrupts before init_first_core sets INITIALIZED=true.
    x86_64::instructions::interrupts::disable();
    serial_println!("scheduler.bind.before");
    let bind_id = unsafe { crate::init::SEXDISPLAY_PD_ID };
    serial_println!("scheduler.bind.target_pd_id={}", bind_id);
    unsafe {
        let first_pd = crate::ipc::DOMAIN_REGISTRY.get(crate::init::SEXDISPLAY_PD_ID).expect("BSP Bind: sexdisplay missing");
        crate::core_local::CoreLocal::init_first_core(first_pd as *const _ as *mut _);
    }
    serial_println!("scheduler.bind.after");
    serial_println!("interrupts.enable.before if={}", x86_64::instructions::interrupts::are_enabled());

    {
        let sched = &crate::scheduler::SCHEDULERS[crate::core_local::CoreLocal::get().core_id as usize];
        match sched.tick() {
            crate::scheduler::ScheduleDecision::Switch { old: _, next: next_ctx_ptr } => unsafe {
                let c = &*next_ctx_ptr;
                crate::gdt::update_tss_rsp0(x86_64::VirtAddr::new(c.kstack_top + 168));
                crate::scheduler::log_first_scheduled_pd(c.pd_id);
                serial_println!("context_switch.before_switch_to rip={:#x} rsp={:#x} rflags={:#x} cs={:#x} ss={:#x} pd_id={}",
                    c.rip, c.rsp, c.rflags, c.cs, c.ss, c.pd_id);
                serial_println!("switch.frame rip={:#x} cs={:#x} ss={:#x} rsp={:#x} rflags={:#x}",
                    c.rip, c.cs, c.ss, c.rsp, c.rflags);
                crate::scheduler::debug_dump_iret_frame(next_ctx_ptr);
                crate::scheduler::debug_dump_user_entry_bytes(next_ctx_ptr);
                crate::gdt::debug_dump_user_selectors();
                serial_println!("tss.rsp0={:#x}", crate::gdt::debug_tss_rsp0());
                serial_println!("context_switch.begin");
                console::release();
                crate::scheduler::Scheduler::switch_to(core::ptr::null_mut(), next_ctx_ptr);
            }
            crate::scheduler::ScheduleDecision::NoRunnable => { serial_println!("scheduler.debug_kick: no runnable task"); }
        }
    }
    serial_println!("kernel: Enabling interrupts and entering scheduler loop...");
    x86_64::instructions::interrupts::enable();
    serial_println!("interrupts.enable.after if={}", x86_64::instructions::interrupts::are_enabled());
    loop { core::hint::spin_loop(); }
}

#[no_mangle]
pub unsafe extern "C" fn strlen(s: *const core::ffi::c_char) -> usize {
    let mut len = 0;
    while *s.add(len) != 0 { len += 1; }
    len
}
#[no_mangle]
pub unsafe extern "C" fn memmove(dest: *mut core::ffi::c_void, src: *const core::ffi::c_void, n: usize) -> *mut core::ffi::c_void {
    sex_pdx::mem::move_bytes(dest.cast::<u8>(), src.cast::<u8>(), n);
    dest
}
#[no_mangle]
pub unsafe extern "C" fn memcpy(dest: *mut core::ffi::c_void, src: *const core::ffi::c_void, n: usize) -> *mut core::ffi::c_void {
    sex_pdx::mem::copy_forward(dest.cast::<u8>(), src.cast::<u8>(), n);
    dest
}
#[no_mangle]
pub unsafe extern "C" fn memset(s: *mut core::ffi::c_void, c: core::ffi::c_int, n: usize) -> *mut core::ffi::c_void {
    sex_pdx::mem::fill(s.cast::<u8>(), c as u8, n);
    s
}
#[no_mangle]
pub unsafe extern "C" fn memcmp(s1: *const core::ffi::c_void, s2: *const core::ffi::c_void, n: usize) -> core::ffi::c_int {
    let (p1, p2) = (s1.cast::<u8>(), s2.cast::<u8>());
    for i in 0..n {
        let (a, b) = (*p1.add(i), *p2.add(i));
        if a != b { return a as core::ffi::c_int - b as core::ffi::c_int; }
    }
    0
}

#[cfg(test)]
use core::panic::PanicInfo;

#[cfg(test)]
pub fn test_runner(tests: &[&dyn Fn()]) {
    serial_println!("Running {} tests", tests.len());
    for test in tests {
        test();
    }
    exit_qemu(QemuExitCode::Success);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum QemuExitCode {
    Success = 0x10,
    Failed = 0x11,
}

#[cfg(test)]
pub fn exit_qemu(exit_code: QemuExitCode) {
    use x86_64::instructions::port::Port;

    unsafe {
        let mut port = Port::new(0xf4);
        port.write(exit_code as u32);
    }
}

#[cfg(test)]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("TEST FAILED: {}", info);
    exit_qemu(QemuExitCode::Failed);
    loop {}
}
