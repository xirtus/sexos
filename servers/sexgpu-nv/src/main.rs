// SPDX-License-Identifier: GPL-3.0-only
//! sexgpu-nv: SexOS's NVIDIA GPU service, a ring-3 server (no nouveau, no Linux bridge).
//!
//! Stage N4b of docs/handoff/NVIDIA_GSP_BRINGUP_2026_11_19.md: boot NVIDIA's GSP-RM
//! firmware on the GPU's RISC-V management core, with the logic in `crates/sex-gpu-nv`.
//! BOOT starts this service only from the "SexOS with NVIDIA GPU" boot entry; it then
//! leaves the GPU powered and hands over (`sex_pdx::nvidia_gpu`):
//! - the GPU's lease: all 16 MiB of BAR0, the memory and bus-master command bits, and
//!   the BAR addresses GSP-RM must be told;
//! - a 64 MiB DMA pool, inside the service's IOMMU domain;
//! - the firmware pack (`NVGSP.PAK`, the four pinned 535.113.01 files).
//!
//! Boot log, one line per step so a run on the x17 says how far it got:
//! `[sexgpu-nv.start]`, `[nvidia.gpu] vendor= device= bar0= bar1= bar3= bus=`,
//! `[nvidia.firmware] file= bytes= sha256=ok`, `[nvidia.gsp] step=<name> ...` for each of
//! chip, vbios, layout, prepare, fwsec_frts, riscv, booter, init_done,
//! then `[nvidia.gsp.ready] ...` or `[nvidia.gsp.failed] step=<name> reason=...`.
//! After that (stage N4c) it asks GSP-RM what it found and opens its own RM objects:
//! `[nvidia.rm] name="..." vram_mib= ...`, `[nvidia.rm.device]`, `[nvidia.rm.display] heads= ...`,
//! `[nvidia.rm.ready]`, or `[nvidia.rm.failed] step= reason=`. An optional
//! `[nvidia.rm.classes]` receipt records the device classes advertised by RM.
//! Without a GPU it logs `[sexgpu-nv.idle] gpu=none`. After RM starts the
//! service retains its session and observes unsolicited firmware messages.
#![no_std]
#![no_main]

#[cfg(all(feature = "diagnostic-vram-alloc", any(feature = "diagnostic-sysmem-copy", feature = "diagnostic-gsp-reload")))]
compile_error!("diagnostic-vram-alloc requires an allocation-only GPU build");
#[cfg(all(feature = "diagnostic-vram-memlist", any(feature = "diagnostic-vram-alloc", feature = "diagnostic-sysmem-copy", feature = "diagnostic-gsp-reload")))]
compile_error!("diagnostic-vram-memlist requires a standalone fresh GPU build");
#[cfg(all(feature = "diagnostic-vram-roundtrip", any(feature = "diagnostic-sysmem-sweep", feature = "diagnostic-gsp-reload")))]
compile_error!("diagnostic-vram-roundtrip requires one fresh copy generation");
#[cfg(all(feature = "diagnostic-gr-preflight", any(feature = "diagnostic-compute-admission", feature = "diagnostic-sysmem-copy", feature = "diagnostic-gsp-reload", feature = "diagnostic-vram-alloc", feature = "diagnostic-vram-memlist")))]
compile_error!("diagnostic-gr-preflight requires its own fresh, read-only GPU build");
#[cfg(all(feature = "diagnostic-compute-admission", any(feature = "diagnostic-gr-preflight", feature = "diagnostic-sysmem-copy", feature = "diagnostic-vram-memlist", feature = "diagnostic-vram-alloc", feature = "diagnostic-gsp-reload")))]
compile_error!("diagnostic-compute-admission requires an exclusive fresh GPU epoch");
#[cfg(all(feature = "diagnostic-compute-admission", not(feature = "diagnostic-ga104-flush-page")))]
compile_error!("diagnostic-compute-admission requires the GA104 flush page");
#[cfg(all(feature = "diagnostic-hdmi-prepare", any(
    feature = "diagnostic-compute-admission", feature = "diagnostic-sysmem-copy",
    feature = "diagnostic-gr-preflight", feature = "diagnostic-vram-alloc",
    feature = "diagnostic-vram-memlist", feature = "diagnostic-gsp-reload",
)))]
compile_error!("diagnostic-hdmi-prepare requires its own fresh GA104 GPU epoch");
#[cfg(all(feature = "diagnostic-hdmi-notifier-isolation", feature = "diagnostic-hdmi-scanout"))]
compile_error!("isolated HDMI notifier trial cannot submit scanout");

#[cfg(all(feature = "diagnostic-graphics-gr-control", any(
    feature = "diagnostic-compute-gr-control",
    feature = "diagnostic-gsp-empty-start",
    feature = "diagnostic-hdmi-rm-inventory",
)))]
compile_error!("diagnostic-graphics-gr-control requires an exclusive fresh C797 diagnostic");

#[cfg(all(feature = "diagnostic-gr-golden-fresh-vas", any(
    feature = "diagnostic-gr-golden",
    feature = "diagnostic-gsp-empty-start",
    feature = "diagnostic-hdmi-rm-inventory",
)))]
compile_error!("diagnostic-gr-golden-fresh-vas requires a standalone GA104 VAS capture");

#[cfg(all(
    feature = "diagnostic-gr-golden-fresh-c56f",
    feature = "diagnostic-gr-golden-fresh-promotion"
))]
compile_error!("fresh golden C56F-only and promotion diagnostics are mutually exclusive");

#[cfg(all(feature = "diagnostic-graphics-gr-fresh-c797", feature = "diagnostic-compute-gr-fresh-c7c0"))]
compile_error!("fresh C797 and C7C0 allocation diagnostics are mutually exclusive");
#[cfg(all(feature = "diagnostic-compute-gr-vram-add-one", any(
    feature = "diagnostic-compute-gr-mesa-add-one",
    feature = "diagnostic-compute-gr-fresh-control",
)))]
compile_error!("VRAM add-one requires its own fresh shader diagnostic");

#[cfg(all(feature = "diagnostic-compute-gr-mesa-add-one", feature = "diagnostic-compute-gr-fresh-control"))]
compile_error!("Mesa add-one and shader-free C7C0 controls require separate fresh GPU epochs");
#[cfg(all(feature = "diagnostic-nvk-execution-preflight", any(feature = "nvk-resource-service", feature = "nvk-submit-service")))]
compile_error!("NVK execution preflight requires a standalone diagnostic without NVK services");

extern crate alloc;
mod hdmi_probe;
#[cfg(feature = "diagnostic-hdmi-scdc-readback")]
mod scdc_readback;
#[cfg(feature = "diagnostic-hdmi-i2c-402c-ports")]
mod i2c_402c;
#[cfg(any(feature = "diagnostic-hdmi-i2c-402c-read", feature = "diagnostic-hdmi-scanout"))]
mod i2c_402c_read;
#[cfg(all(feature = "diagnostic-hdmi-4k30-pattern", feature = "diagnostic-hdmi-4k60-pattern"))]
compile_error!("4K30 and 4K60 pattern diagnostics require separate GPU boots");
#[cfg(feature = "diagnostic-hdmi-prepare")]
mod hdmi_prepare;
#[cfg(feature = "diagnostic-hdmi-raw-push")]
mod hdmi_raw_push;
#[cfg(feature = "diagnostic-compute-admission")]
mod compute_smoke;
#[cfg(any(feature = "diagnostic-vram-roundtrip", feature = "diagnostic-hdmi-desktop-ce2"))]
mod copy_preflight;
mod inventory;
mod nvk_device_info;
#[cfg(feature = "diagnostic-gr-preflight")]
mod graphics_smoke;
#[cfg(feature = "diagnostic-gr-golden")]
mod graphics_golden;
#[cfg(feature = "diagnostic-gr-golden-fresh-vas")]
mod graphics_fresh_vas;
#[cfg(any(
    feature = "diagnostic-compute-gr-fresh-token",
    feature = "diagnostic-graphics-gr-fresh-control",
))]
mod token_serial;
#[cfg(any(
    feature = "diagnostic-compute-gr-child",
    feature = "diagnostic-compute-gr-fresh-c56f",
))]
mod compute_child;
#[cfg(feature = "diagnostic-boot-vtd-samples")]
mod boot_vtd;
#[cfg(feature = "diagnostic-vram-alloc")]
mod vram_alloc;
#[cfg(any(feature = "diagnostic-vram-memlist", feature = "diagnostic-vram-roundtrip",
    feature = "diagnostic-nvk-execution-preflight", feature = "diagnostic-compute-gr-vram-add-one"))]
mod vram_memlist;
#[cfg(any(feature = "nvk-resource-service", feature = "nvk-submit-service"))]
mod nvk_inbox;
#[cfg(feature = "nvk-resource-service")]
mod nvk_backing;
#[cfg(all(feature = "nvk-resource-service", feature = "nvk-submit-service"))]
mod nvk_dispatch;
#[cfg(feature = "diagnostic-nvk-execution-preflight")]
mod nvk_execution_preflight;
#[cfg(feature = "nvk-resource-service")]
mod nvk_resource;
#[cfg(feature = "nvk-resource-v2-plan")]
mod nvk_resource_v2;
#[cfg(feature = "nvk-resource-v2-plan")]
mod nvk_resource_v2_inbox;
#[cfg(feature = "nvk-resource-v2-plan")]
mod nvk_v2_r535;
#[cfg(feature = "nvk-resource-v2-plan")]
mod nvk_v2_startup_batch;
#[cfg(feature = "nvk-submit-service")]
mod nvk_submit;
#[cfg(any(feature = "nvk-resource-v2-plan", feature = "diagnostic-vram-alloc", feature = "diagnostic-vram-memlist", feature = "diagnostic-gsp-reload", feature = "diagnostic-sysmem-copy", feature = "diagnostic-compute-admission", feature = "diagnostic-compute-gr-child", feature = "diagnostic-compute-gr-fresh-c56f", feature = "diagnostic-hdmi-prepare", feature = "diagnostic-hdmi-scdc-readback", feature = "diagnostic-hdmi-i2c-402c-ports", feature = "diagnostic-hdmi-i2c-402c-read"))]
mod vtd_guard;
#[cfg(any(feature = "diagnostic-gsp-reload", feature = "diagnostic-copy-gsp-unload"))]
mod reload;
#[cfg(all(feature = "diagnostic-sysmem-copy", not(feature = "diagnostic-gsp-reload")))]
mod sysmem_copy;
#[cfg(any(all(feature = "diagnostic-sysmem-copy", not(feature = "diagnostic-gsp-reload")), feature = "diagnostic-hdmi-desktop-ce2"))]
mod copy_route;
#[cfg(all(feature = "diagnostic-sysmem-sweep", not(feature = "diagnostic-gsp-reload")))]
mod copy_status;
#[cfg(all(feature = "diagnostic-sysmem-sweep", not(feature = "diagnostic-gsp-reload")))]
mod copy_sweep;

use alloc::vec::Vec;
use sex_gpu_nv::boot::{self, Config, Firmware, Memory, Report, Sizes, Step};
use sex_gpu_nv::dcb::{DigitalPath, HpdGpio, HpdSample};
use sex_gpu_nv::hdmi_diagnostic::HdmiInventory;
use sex_gpu_nv::pack::{self, Pack};
use sex_gpu_nv::rm::{self, Session};
use sex_gpu_nv::vbios::Vbios;
use sex_gpu_nv::{chip::Chip, rpc::SystemInfo, Clock, Mmio};
use sex_pdx::memory_region::{DMA_ADDRESS, QUERY_VIEW, READ, WRITE};
use sex_pdx::nvidia_gpu as n;
use sex_pdx::pci_command as c;
use sex_pdx::serial_record as log;
use core::sync::atomic::{AtomicU64, Ordering};

const HEAP_BYTES: usize = 64 * 1024;
#[repr(align(4096))]
#[allow(dead_code)]
struct HeapBytes([u8; HEAP_BYTES]);
static mut HEAP: HeapBytes = HeapBytes([0; HEAP_BYTES]);
#[global_allocator]
static ALLOCATOR: linked_list_allocator::LockedHeap = linked_list_allocator::LockedHeap::empty();

/// The VBIOS copy (the PROM window is 1 MiB) and the RPC scratch (two messages).
static mut VBIOS: [u8; 1 << 20] = [0; 1 << 20];
static mut SCRATCH: [u8; 2 * sex_gpu_nv::msgq::MAX_MSG] = [0; 2 * sex_gpu_nv::msgq::MAX_MSG];

/// GSP-RM 535 is waited for this long after Booter starts it (nouveau allows seconds).
const INIT_POLLS: u32 = 500_000; // x 10 us = 5 s
/// `GSP_SET_SYSTEM_INFO.maxUserVa`: the top of a 47-bit user address space, as nouveau.
const MAX_USER_VA: u64 = 0x7fff_ffff_f000;

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    #[cfg(all(feature = "diagnostic-sysmem-sweep", not(feature = "diagnostic-gsp-reload")))]
    copy_status::finish(n::SweepOutcome::Stopped, n::SweepReason::ServiceFault);
    log!("[sexgpu-nv.panic] {}", info);
    park()
}

/// Sleep for good and keep answering read-only status queries.
/// Dormant start: answer nothing but WAKE until a WAKE names the current
/// generation of a powered lease. Returns that lease state for the claim; the
/// reply goes after the claim, so a refused claim reaches the broker at once.
fn await_wake() -> c::LeaseState {
    log!("[nvidia.lease] dormant=1 waiting=wake");
    loop {
        let m = sex_pdx::pdx_listen_raw(0);
        if m.type_id != n::WAKE_OP {
            if m.type_id != 1 { sex_pdx::pdx_reply(m.caller_pd, u64::MAX); }
            continue;
        }
        let state = match c::lease(n::SLOT) {
            Ok(s) if m.arg0 == n::WAKE_VERSION && m.arg2 == 0
                && u64::from(s.generation) == m.arg1 && s.powered && !s.held => s,
            Ok(s) => {
                log!("[nvidia.lease] wake=refused generation={} asked={} powered={} held={}",
                    s.generation, m.arg1, s.powered as u8, s.held as u8);
                sex_pdx::pdx_reply(m.caller_pd, if s.powered { c::LEASE_STALE } else { c::LEASE_UNPOWERED });
                continue;
            }
            Err(status) => { sex_pdx::pdx_reply(m.caller_pd, status); continue; }
        };
        let claimed = c::lease_claim(n::SLOT, state.generation, false);
        sex_pdx::pdx_reply(m.caller_pd, match claimed { Ok(_) => n::WAKE_STARTED, Err((status, _)) => status });
        log!("[nvidia.lease] wake=1 caller={} generation={} claimed={:?}", m.caller_pd, state.generation, claimed);
        if claimed.is_ok() { return c::LeaseState { held: true, ..state }; }
    }
}

fn park() -> ! {
    loop {
        reject_unimplemented_requests();
        sex_pdx::sys_wait_self();
    }
}

fn reject_unimplemented_requests() {
    while let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
        reply_or_reject(m);
    }
}

#[cfg(feature = "diagnostic-copy-gsp-unload")]
fn observe_sor_bank(bar: &mut Bar0, phase: &str) {
    let intr_before = bar.read(0x120058);
    let caps = bar.read(0x610060);
    let count = bar.read(0x610074);
    for id in 0..4u32 {
        let assembly = bar.read(0x680300 + id * 0x20);
        let armed = bar.read(0x688300 + id * 0x20);
        log!("[nvidia.copy.sor_observe] phase={} id={} assembly={:#010x} armed={:#010x} caps={:#010x} count={:#010x}",
            phase, id, assembly, armed, caps, count);
    }
    log!("[nvidia.copy.sor_observe] phase={} privring_before={:#010x} privring_after={:#010x}",
        phase, intr_before, bar.read(0x120058));
}

static NVK_DEVICE_INFO: nvk_device_info::Store = nvk_device_info::Store::new();

fn nvk_info_epochs() -> Option<nvk_device_info::Epochs> {
    Some(nvk_device_info::Epochs {
        service: sex_pdx::crash_log::self_epoch().ok()?,
        device: n::current_epoch(n::SLOT).ok()?,
    })
}

// Snapshot of PCI lease and BOOT0 observations made in this service lifetime.
static NVK_IDENTITY: AtomicU64 = AtomicU64::new(0);

fn reply_or_reject(message: sex_pdx::PdxMessage) {
    if message.type_id == nvk_device_info::OP {
        let reply = NVK_DEVICE_INFO.reply(
            (message.caller_pd, message.caller_task),
            (message.arg0, message.arg1, message.arg2),
            nvk_info_epochs,
        );
        let _ = sex_pdx::pdx_reply(message.caller_pd, reply);
        return;
    }

    if message.type_id == n::NVK_CAPABILITY_OP {
        let epoch = if NVK_IDENTITY.load(Ordering::Relaxed) != 0 {
            sex_pdx::crash_log::self_epoch().ok()
        } else {
            None
        };
        let reply = n::nvk_capability_reply(message.arg0, message.arg1, message.arg2, epoch);
        let _ = sex_pdx::pdx_reply(message.caller_pd, reply);
        return;
    }
    if message.type_id == n::submit::OP {
        let _ = sex_pdx::pdx_reply(message.caller_pd, n::submit::UNAVAILABLE);
        return;
    }
    if message.type_id == n::resource::OP {
        let _ = sex_pdx::pdx_reply(message.caller_pd, n::resource::UNAVAILABLE);
        return;
    }
    if message.type_id == n::NVK_IDENTITY_OP {
        let reply = if (message.arg0, message.arg1, message.arg2) == (1, 0, 0) {
            NVK_IDENTITY.load(Ordering::Relaxed)
        } else {
            u64::MAX
        };
        let _ = sex_pdx::pdx_reply(message.caller_pd, reply);
        return;
    }
    #[cfg(all(feature = "diagnostic-sysmem-sweep", not(feature = "diagnostic-gsp-reload")))]
    if copy_status::reply(message) { return; }
    if message.type_id > 1 {
        let _ = sex_pdx::pdx_reply(message.caller_pd, u64::MAX);
    }
}

fn report_producers(session: &Session<'_, '_>, phase: &str) {
    let first = session.producer_sample();
    let second = session.producer_sample();
    log!("[nvidia.gsp.producers] phase={} queues_cmd_put_get_msg_put_get={:?} logs_init_intr_rm={:?} samples_differ={}",
        phase, first.0, first.1, first != second);
    if first != second {
        log!("[nvidia.gsp.producers.second] phase={} queues_cmd_put_get_msg_put_get={:?} logs_init_intr_rm={:?}",
            phase, second.0, second.1);
    }
}

struct HdmiHotplug {
    path: DigitalPath,
    last: Option<bool>,
    probe: hdmi_probe::HdmiProbe,
}

impl HdmiHotplug {
    fn report(&self, gpio: HpdGpio, sample: HpdSample, changed: bool) {
        log!("[nvidia.display.hdmi_hpd] path={} connector={} pin={} reg={:#x} raw={:#010x} asserted={:?} changed={}",
            self.path.dcb_index, self.path.connector_index, gpio.pin(), sample.register, sample.raw, sample.asserted, changed as u8);
    }
}

const IDLE_CHECKPOINTS: [(u64, &str); 3] =
    [(250, "idle_250ms"), (1_000, "idle_1s"), (5_000, "idle_5s")];

struct IdleDiagnostics {
    started: u64,
    next_checkpoint: usize,
    hotplug_sampled: u64,
    first_monitor_probe: bool,
    inventory: HdmiInventory,
}

impl IdleDiagnostics {
    fn new(session: &Session<'_, '_>) -> Self {
        report_producers(session, "idle_start");
        let now = sex_pdx::get_ticks();
        Self { started: now, next_checkpoint: 0, hotplug_sampled: now,
            first_monitor_probe: true, inventory: HdmiInventory::default() }
    }

    fn baseline_complete(&self) -> bool { self.next_checkpoint == IDLE_CHECKPOINTS.len() }

    fn tick(&mut self, session: &mut Session<'_, '_>, bar0: &mut Bar0,
            hotplug: &mut [HdmiHotplug], allow_monitor_rpc: bool) {
        let now = sex_pdx::get_ticks();
        if let Some(&(after, phase)) = IDLE_CHECKPOINTS.get(self.next_checkpoint) {
            if now.wrapping_sub(self.started) >= after {
                report_producers(session, phase);
                iommu_snapshot(phase);
                self.next_checkpoint += 1;
            }
        }
        let probe_ready = allow_monitor_rpc && self.baseline_complete();
        if hotplug.is_empty() || (!(self.first_monitor_probe && probe_ready)
            && now.wrapping_sub(self.hotplug_sampled) < 250)
        {
            return;
        }
        self.hotplug_sampled = now;
        for route in hotplug {
            let mut plugged = false;
            if let Some(gpio) = route.path.hpd_gpio {
                let sample = gpio.sample_ga104(bar0);
                if sample.asserted != route.last {
                    route.report(gpio, sample, true);
                    route.last = sample.asserted;
                    plugged = sample.asserted == Some(true);
                }
            }
            // RM connection state is available independently of the GPIO.
            if probe_ready && route.probe.take(self.first_monitor_probe, route.last, plugged) {
                let disconnected =
                    report_hdmi_monitor(&mut self.inventory, session, bar0, route.path, route.last);
                route.probe.complete(disconnected);
            }
        }
        if probe_ready {
            self.first_monitor_probe = false;
        }
    }
}

fn serve_rm_events(session: &mut Session<'_, '_>, bar0: &mut Bar0, hotplug: &mut [HdmiHotplug]) -> ! {
    let mut diagnostics = IdleDiagnostics::new(session);
    let mut fault_logged = false;
    loop {
        reject_unimplemented_requests();
        // Clear coalesced notifications before a timed wait; a leftover bit
        // otherwise wakes it immediately on every pass.
        let _ = sex_pdx::device::irq_take();
        const BUDGET: u32 = 64;
        let handled = match session.poll_events(bar0, &mut Tsc, BUDGET) {
            Ok(count) => count,
            Err(error) => {
                log!("[nvidia.rm.events] stopped reason={:?}", error);
                park()
            }
        };
        if !fault_logged {
            if let Some(fault) = session.first_fault() {
                log!("[nvidia.rm.events] first_fault={:?}", fault);
                fault_logged = true;
            }
        }
        diagnostics.tick(session, bar0, hotplug, true);
        // No GPU interrupt route has been qualified. Sleep rather than spin
        // and shorten this pause only when a complete drain budget was used.
        let ticks = if handled == BUDGET { 10 } else { sex_pdx::SELF_WAIT_MAX_TICKS };
        if let Err(error) = sex_pdx::sys_wait_self_ticks(ticks) {
            log!("[nvidia.rm.events] stopped timer_error={}", error);
            park()
        }
    }
}

fn report_hdmi_monitor(
    inventory: &mut HdmiInventory, session: &mut Session<'_, '_>, bar0: &mut Bar0,
    path: DigitalPath, hpd: Option<bool>,
) -> bool {
    let result = inventory.probe(session, bar0, &mut Tsc, path, |route| {
        log!("[nvidia.display.hdmi_route] path={} connector={} location={} hpd={:?} display={:#x} link={:?} connected={}",
            path.dcb_index, route.connector.index, route.connector.location, hpd, route.display_id,
            route.link, route.connected as u8);
    });
    match result {
        Ok(Some(monitor)) => {
            let edid = &monitor.edid;
            log!("[nvidia.display.hdmi_edid] path={} connector={} hpd={:?} display={:#x} bytes={} fnv64={:016x} stable=1 vendor={} product={:#06x} name={:?} extensions={} modes={} preferred={:?} selected={:?} max_tmds_khz={:?} dfp_flags={:#010x} dfp_flags2={:#010x} hdmi_capable={} hdmi_allowed={}",
                path.dcb_index, monitor.connector.index, hpd, monitor.display_id, monitor.edid_bytes, monitor.edid_fingerprint, edid.vendor_str(), edid.product,
                edid.name, edid.extensions, edid.modes.len(), edid.preferred(), monitor.mode, edid.max_tmds_clock_khz,
                monitor.dfp.flags, monitor.dfp.flags2, monitor.dfp.hdmi_capable() as u8, monitor.dfp.hdmi_allowed() as u8);
            log!("[nvidia.display.hdmi_forum] path={} display={:#x} sink_caps={:?} source_link=unverified",
                path.dcb_index, monitor.display_id, edid.hdmi_forum);
            false
        }
        Ok(None) => {
            log!("[nvidia.display.hdmi_edid] path={} connector={} hpd={:?} unavailable=rm_disconnected",
                path.dcb_index, path.connector_index, hpd);
            true
        }
        Err(error) => {
            log!("[nvidia.display.hdmi_edid] path={} connector={} hpd={:?} unavailable={:?}",
                path.dcb_index, path.connector_index, hpd, error);
            // A sink may settle its DDC bytes after HPD rises. Retry only
            // these locally verified observations on the existing bounded
            // hotplug cadence; an uncertain RM reply still stops probing.
            matches!(error,
                sex_gpu_nv::Error::Gsp("HDMI EDID changed between reads")
                | sex_gpu_nv::Error::Gsp("HDMI monitor disconnected during EDID read"))
        }
    }
}

// ── Time: the TSC, measured against the kernel's millisecond tick ───────────

static TSC_PER_US: AtomicU64 = AtomicU64::new(3000);
fn rdtsc() -> u64 { unsafe { core::arch::x86_64::_rdtsc() } }
fn calibrate() {
    let start = sex_pdx::get_ticks();
    let mut t = start;
    while t == start { core::hint::spin_loop(); t = sex_pdx::get_ticks(); }
    let (t0, c0) = (t, rdtsc());
    while sex_pdx::get_ticks() < t0 + 20 { core::hint::spin_loop(); }
    TSC_PER_US.store(((rdtsc() - c0) / 20_000).clamp(100, 10_000), Ordering::Relaxed);
}
struct Tsc;
impl Clock for Tsc {
    fn delay_us(&mut self, us: u32) {
        let end = rdtsc().saturating_add(us as u64 * TSC_PER_US.load(Ordering::Relaxed));
        while rdtsc() < end { core::hint::spin_loop(); }
    }
}

// ── Registers: the leased BAR0 view ─────────────────────────────────────────

struct Bar0 { base: u64, length: u64 }
impl Mmio for Bar0 {
    fn read(&mut self, offset: u32) -> u32 {
        if offset as u64 + 4 > self.length || offset % 4 != 0 { return u32::MAX; }
        unsafe { core::ptr::read_volatile((self.base + offset as u64) as *const u32) }
    }
    fn write(&mut self, offset: u32, value: u32) {
        if offset as u64 + 4 > self.length || offset % 4 != 0 { return; }
        unsafe { core::ptr::write_volatile((self.base + offset as u64) as *mut u32, value) }
    }
}

fn region(slot: u64, rights: u8) -> Option<sex_pdx::memory_region::RegionView> {
    let info = sex_pdx::memory_region_info(slot).ok()?;
    if info.rights & rights != rights { return None; }
    sex_pdx::memory_region_full_view(slot, rights).ok().filter(|v| v.virtual_address != 0 && v.length != 0)
}

fn hex8(b: &[u8; 32]) -> u32 { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) }

/// A pinned file of the pack whose bytes really hash to the pin.
fn firmware<'a>(p: &Pack<'a>, name: &str) -> Option<&'a [u8]> {
    use sha2::Digest;
    let f = match p.pinned(name) {
        Ok(f) => f,
        Err(e) => { log!("[nvidia.gsp.failed] step=firmware file={} reason={:?} hint=run_scripts/fetch_nvidia_gsp_firmware.sh_before_building", name, e); return None; }
    };
    let digest: [u8; 32] = sha2::Sha256::digest(f.data).into();
    if digest != f.sha256 {
        log!("[nvidia.gsp.failed] step=firmware file={} reason=sha256_mismatch have={:08x} want={:08x}", name, hex8(&digest), hex8(&f.sha256));
        return None;
    }
    log!("[nvidia.firmware] file={} bytes={} sha256=ok", name, f.data.len());
    Some(f.data)
}

// Individual records are rate-limited. These counters include all records
// drained for the caller's domain, even after the serial cap is reached.
fn iommu_snapshot(phase: &str) {
    if let Ok(counts) = sex_pdx::dma_lend::vtd_fault_counts() {
        log!("[nvidia.iommu] phase={} did={} drained_faults={} page_zero_reads={} other_faults={} unit_overflows={:?}",
            phase, counts.domain, counts.drained, counts.page_zero_reads,
            counts.drained.saturating_sub(counts.page_zero_reads), counts.unit_overflows);
        return;
    }
    let info = sex_pdx::dma_lend::info();
    if info.active {
        log!("[nvidia.iommu] phase={} did={} drained_faults={}", phase, info.domain, info.faults);
    } else {
        log!("[nvidia.iommu] phase={} active=0", phase);
    }
}

fn step_line(s: Step, r: &Report) {
    match s {
        Step::Chip => log!("[nvidia.gsp] step=chip boot0={:#010x} chipset={:#x} vram_mib={} unloaded_wpr2={}", r.boot0, r.chipset, r.fb_size >> 20, r.unloaded_wpr2 as u8),
        Step::Vbios => log!("[nvidia.gsp] step=vbios bytes={} version={:02x}.{:02x}.{:02x}.{:02x}.{:02x}", r.vbios_len,
            r.vbios_version[0], r.vbios_version[1], r.vbios_version[2], r.vbios_version[3], r.vbios_version[4]),
        Step::Layout => log!("[nvidia.gsp] step=layout frts={:#x} wpr2={:#x}+{:#x} heap_mib={} elf={:#x}", r.layout.frts.addr,
            r.layout.wpr2.addr, r.layout.wpr2.size, r.layout.heap.size >> 20, r.layout.elf.addr),
        Step::Fwsec => log!("[nvidia.gsp] step=fwsec_frts signature={} wpr2_lo={:#x} wpr2_hi={:#x}", r.fwsec_sig, r.wpr2_lo, r.wpr2_hi),
        Step::Booter => log!("[nvidia.gsp] step=booter signature={} app_version={:#x}", r.booter_sig, r.app_version),
        Step::InitDone => log!("[nvidia.gsp] step=init_done events={} sequencer_runs={}", r.events, r.sequencer_runs),
        other => log!("[nvidia.gsp] step={}", other.name()),
    }
    if matches!(s, Step::Prepare | Step::Fwsec | Step::Booter | Step::InitDone) {
        iommu_snapshot(s.name());
    }
}

struct BootLog {
    started: u64,
    last_faults: Option<u64>,
    idle_records: u8,
    event_records: u8,
    #[cfg(feature = "diagnostic-ga104-flush-page")]
    flush_page: Option<(Bar0, u32)>,
}

impl BootLog {
    fn new(started: u64) -> Self {
        Self {
            started, last_faults: None, idle_records: 0, event_records: 0,
            #[cfg(feature = "diagnostic-ga104-flush-page")]
            flush_page: None,
        }
    }
}

impl boot::Log for BootLog {
    fn step(&mut self, step: Step, report: &Report) {
        #[cfg(feature = "diagnostic-ga104-flush-page")]
        if matches!(step, Step::Riscv | Step::Booter | Step::InitDone) {
            if let Some((mmio, expected)) = &mut self.flush_page {
                let regs = sex_gpu_nv::flush_page::Registers::read(mmio);
                let ok = regs.matches(*expected);
                log!("[nvidia.fb_flush] phase={} low={:#010x} high={:#010x} expected={:#010x} ok={}",
                    step.name(), regs.low, regs.high, *expected, ok as u8);
                if !ok {
                    log!("[nvidia.gsp.failed] step=fb_flush reason=readback phase={}", step.name());
                    park();
                }
            }
        }
        step_line(step, report);
    }

    fn init_checkpoint(&mut self, mem: &Memory<'_>, event: Option<sex_gpu_nv::msgq::Rpc>) {
        let records = if event.is_some() { &mut self.event_records } else { &mut self.idle_records };
        if *records >= 16 { return; }
        let Ok(faults) = sex_pdx::dma_lend::vtd_fault_counts() else { return; };
        if event.is_none() {
            if self.last_faults == Some(faults.drained) { return; }
            self.last_faults = Some(faults.drained);
        }
        *records += 1;
        use sex_gpu_nv::{libos::log_put, msgq};
        let queues = msgq::Queues::new(msgq::shared_layout()).indices(mem.shm.cpu);
        let puts = [log_put(&mem.loginit), log_put(&mem.logintr), log_put(&mem.logrm)];
        log!("[nvidia.gsp.dma_onset] ms={} event={:?} seq={:?} did={} drained={} zero={} queues={:?} log_put={:?}",
            sex_pdx::get_ticks().wrapping_sub(self.started), event.map(|msg| msg.function),
            event.map(|msg| msg.sequence), faults.domain, faults.drained, faults.page_zero_reads, queues, puts);
    }

    fn sequencer(&mut self, msg: &sex_gpu_nv::msgq::Rpc, result: Option<&Result<u32, sex_gpu_nv::Error>>) {
        let phase = if result.is_some() { "after_sequencer" } else { "before_sequencer" };
        log!("[nvidia.gsp.sequencer] phase={} sequence={} bytes={} result={:?} ms={}",
            phase, msg.sequence, msg.len, result, sex_pdx::get_ticks().wrapping_sub(self.started));
        iommu_snapshot(phase);
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    unsafe { ALLOCATOR.lock().init(core::ptr::addr_of_mut!(HEAP) as *mut u8, HEAP_BYTES); }
    log!("[sexgpu-nv.start] firmware={}", boot::FW_VERSION);
    log!("[nvidia.driver.epoch] pd={} epoch={:?}", n::GPU_PD, sex_pdx::crash_log::self_epoch());
    let info_boot_epochs = nvk_info_epochs();
    // A restarted run finds its lease parked: take it back before any identity,
    // command or register access. This driver runs firmware on the card and never
    // resets it itself, so a lease a dead run left dirty stays refused until the
    // power broker has cut the power (new generation).
    // Hybrid graphics: with the card parked and unpowered, stay dormant (no device
    // call at all) until the power broker reports it powered with WAKE.
    let state = c::lease(n::SLOT);
    let state = match state {
        Ok(s) if !s.held && !s.powered => Ok(await_wake()),
        other => other,
    };
    match state {
        Ok(state) if !state.held => match c::lease_claim(n::SLOT, state.generation, false) {
            Ok(generation) => log!("[nvidia.lease] claimed=1 generation={} powered={} dirty={}",
                generation, state.powered as u8, state.dirty as u8),
            Err((status, generation)) => {
                log!("[nvidia.lease] claimed=0 status={} generation={} powered={} dirty={} wanted={}",
                    status, generation, state.powered as u8, state.dirty as u8, state.wanted as u8);
                park()
            }
        },
        Ok(state) => log!("[nvidia.lease] held=1 generation={} wanted={}", state.generation, state.wanted as u8),
        Err(status) => log!("[nvidia.lease] unavailable status={}", status),
    }
    let Ok(id) = sex_pdx::device_identity(n::SLOT) else { log!("[sexgpu-nv.idle] gpu=none"); park() };
    let bars = n::bars(n::SLOT);
    let Some(view) = region(n::SLOT, QUERY_VIEW | READ | WRITE).filter(|v| v.dma_address.is_none() && v.length >= n::REGISTER_BYTES) else {
        log!("[nvidia.gsp.failed] step=lease reason=register_view_missing"); park()
    };
    let Ok(bars) = bars else { log!("[nvidia.gsp.failed] step=lease reason=bars_unreadable"); park() };
    #[cfg(feature = "diagnostic-gr-golden-fresh-vas")]
    if (id.vendor, id.product, bars.bus, bars.devfn) != (0x10de, 0x24dd, 1, 0)
        || sex_pdx::crash_log::self_epoch().ok() != Some(1)
    {
        log!("[nvidia.gr.fresh_vas] stopped phase=lease reason=x17_gpu_epoch_one_required submission=none");
        park()
    }
    log!("[nvidia.gpu] vendor={:#06x} device={:#06x} bar0={:#x} bar1={:#x} bar3={:#x} bus={:02x}:{:02x}.{} view_bytes={}",
        id.vendor, id.product, bars.bar0, bars.bar1, bars.bar3, bars.bus, bars.devfn >> 3, bars.devfn & 7, view.length);

    let frames = n::boot_console(n::SLOT, bars).ok();
    let framebuffer_disjoint = n::boot_framebuffers_disjoint(n::SLOT);
    log!("[nvidia.boot_framebuffers] gpu_apertures_disjoint={:?}", framebuffer_disjoint);
    let boot_console = frames.and_then(|(count, matched)| {
        use sex_gpu_nv::boot_console::{BootConsole, BootFramebuffer};
        let row = matched.map(|f| BootFramebuffer { physical_base: f.base, pitch_bytes: f.pitch, height: f.height });
        let console = BootConsole::from_inventory(bars.bar1, bars.bar3, Some(row.as_slice())).ok()?;
        let aperture = match row {
            Some(f) if f.physical_base == bars.bar1 => "bar1",
            Some(_) => "instance_plus_16m",
            None => "none",
        };
        log!("[nvidia.boot_console] frames_checked={} console_bytes={} inventory=complete aperture={}", count, console.bytes(), aperture);
        Some(console)
    });
    if boot_console.is_none() { log!("[nvidia.boot_console] inventory=unknown"); }

    // Enable Memory Space decode and Bus Master BEFORE touching BAR0: firmware
    // on Optimus laptops often leaves the dGPU with Memory Decode off.
    #[cfg(any(feature = "diagnostic-gsp-reload", feature = "diagnostic-copy-gsp-unload"))]
    let baseline = reload::initial_vtd();
    iommu_snapshot("before_command");
    match sex_pdx::device_command(n::SLOT, c::NIC_BITS as u64, 0) {
        Ok(r) if r.after & c::NIC_BITS == c::NIC_BITS => {}
        other => { log!("[nvidia.gsp.failed] step=command ok={}", other.is_ok() as u8); park() }
    }

    let mut bar0 = Bar0 { base: view.virtual_address, length: view.length };
    let boot0 = bar0.read(sex_gpu_nv::regs::PMC_BOOT_0);
    if boot0 == u32::MAX {
        log!("[nvidia.gsp.failed] step=chip reason=reads_all_ones hint=gpu_powered_off_or_link_down"); park()
    }
    let Some(chip) = Chip::decode(boot0).filter(|c| c.gsp_boot_supported()) else {
        log!("[nvidia.gsp.failed] step=chip reason=unsupported boot0={:#010x}", boot0); park()
    };
    NVK_IDENTITY.store(n::nvk_identity_word(id.vendor, id.product, bars.bus, bars.devfn, chip.chipset), Ordering::Relaxed);
    #[cfg(feature = "diagnostic-copy-elf-swap")]
    if chip.chipset == 0x174 {
        // The x17's FB-size register returned 0xbadf5108 for roughly one
        // second after the physically verified FLR. A replacement ELF starts
        // at that boundary, so wait before calculating its GSP VRAM layout.
        let began = sex_pdx::get_ticks();
        let mut ready = false;
        for checkpoint in [0, 128, 1024, 5000] {
            while sex_pdx::get_ticks().saturating_sub(began) < checkpoint {
                let _ = sex_pdx::sys_wait_self_ticks(64);
            }
            let fb = bar0.read(sex_gpu_nv::regs::PFB_VIDMEM_SIZE_MB);
            let workspace = bar0.read(sex_gpu_nv::regs::PDISP_VGA_WORKSPACE_BASE);
            log!("[nvidia.swap.fb_wait] ms={} fb_mib={:#010x} workspace={:#010x}",
                sex_pdx::get_ticks().saturating_sub(began), fb, workspace);
            if fb == 0x2000 && workspace == 1 { ready = true; break; }
        }
        if !ready { log!("[nvidia.swap.image] stopped reason=fb_control_not_ready"); park() }
    }
    #[cfg(feature = "diagnostic-copy-gsp-unload")]
    if chip.chipset == 0x174 { observe_sor_bank(&mut bar0, "pre_gsp"); }

    // Firmware: the pack BOOT loaded, each file checked against its pin.
    let Some(pack_view) = region(n::SLOT_FIRMWARE, QUERY_VIEW | READ) else {
        log!("[nvidia.gsp.failed] step=firmware reason=no_pack module={}", n::FIRMWARE_MODULE); park()
    };
    let bytes: &'static [u8] = unsafe { core::slice::from_raw_parts(pack_view.virtual_address as *const u8, pack_view.length as usize) };
    let p = match Pack::parse(bytes) {
        Ok(p) if !p.is_empty() => p,
        Ok(_) => { log!("[nvidia.gsp.failed] step=firmware reason=pack_empty hint=run_scripts/fetch_nvidia_gsp_firmware.sh_before_building"); park() }
        Err(e) => { log!("[nvidia.gsp.failed] step=firmware reason={:?}", e); park() }
    };
    let (Some(booter_load), Some(bootloader), Some(gsp)) =
        (firmware(&p, pack::BOOTER_LOAD), firmware(&p, pack::BOOTLOADER), firmware(&p, pack::GSP_RM)) else { park() };
    let booter_unload = firmware(&p, pack::BOOTER_UNLOAD);
    let f = Firmware { booter_load, booter_unload, bootloader, gsp };
    let sizes = match Sizes::for_firmware(&chip, &f) {
        Ok(s) => s,
        Err(e) => { log!("[nvidia.gsp.failed] step=firmware reason={:?}", e); park() }
    };
    // Size the pool for both signed Booters, then disallow fallback unloading
    // of firmware this diagnostic invocation did not start.
    #[cfg(any(feature = "diagnostic-gsp-reload", feature = "diagnostic-vram-alloc",
        feature = "diagnostic-copy-gsp-unload", feature = "diagnostic-gr-golden-fresh-vas"))]
    let f = Firmware { booter_unload: None, ..f };

    // Memory: the DMA pool, cut into the boot's buffers.
    let pool = region(n::SLOT_DMA, QUERY_VIEW | READ | WRITE | DMA_ADDRESS)
        .filter(|v| v.length == n::DMA_BYTES).and_then(|v| v.dma_address.map(|bus| (v, bus)));
    let Some((pool, bus)) = pool else { log!("[nvidia.gsp.failed] step=dma reason=no_pool"); park() };
    let pool_bytes: &'static mut [u8] = unsafe { core::slice::from_raw_parts_mut(pool.virtual_address as *mut u8, pool.length as usize) };
    let scratch: &'static mut [u8] = unsafe { &mut *core::ptr::addr_of_mut!(SCRATCH) };
    let (mut mem, runtime_dma) = match Memory::carve_with_tail(pool_bytes, bus, &sizes, scratch) {
        Ok(m) => m,
        Err(e) => { log!("[nvidia.gsp.failed] step=dma reason={:?} pool={} need={}", e, pool.length, sizes.total()); park() }
    };
    #[cfg(feature = "diagnostic-ga104-flush-page")]
    let (mut flush_dma, flush_readback, runtime_dma) = if chip.chipset == 0x174 {
        use sex_gpu_nv::flush_page::{self, PAGE_BYTES};
        let iommu = sex_pdx::dma_lend::info();
        let preboot_wpr2 = match sex_gpu_nv::wpr2_readback::observe_stable(&mut bar0, chip.boot0) {
            Ok(pair) => pair,
            Err(e) => {
                log!("[nvidia.wpr2.preboot] unavailable={:?} pool=retained", e);
                park();
            }
        };
        log!("[nvidia.wpr2.preboot] boot0={:#010x} wpr2_lo={:#010x} wpr2_hi={:#010x} reset_verified=0 pool=retained",
            chip.boot0, preboot_wpr2.lo, preboot_wpr2.hi);
        let wpr2 = preboot_wpr2.hi;
        if !iommu.active || iommu.domain == 0 || iommu.pages_lent != 0 || wpr2 != 0
            || runtime_dma.len() < PAGE_BYTES
        {
            log!("[nvidia.fb_flush.failed] reason=precondition iommu={} did={} lent={} wpr2={:#x} tail={}",
                iommu.active as u8, iommu.domain, iommu.pages_lent, wpr2, runtime_dma.len());
            log!("[nvidia.gsp.failed] step=fb_flush reason=precondition");
            park();
        }
        // Retain this page in the boot DMA lease for the service lifetime.
        // Only the disjoint residual tail goes to the runtime probes.
        let flush_bus = runtime_dma.bus;
        let (page, rest) = runtime_dma.cpu.split_at_mut(PAGE_BYTES);
        let mut page = sex_gpu_nv::Dma::new(page, flush_bus);
        let (word, before, after) = match flush_page::publish(&mut bar0, &mut page) {
            Ok(receipt) => receipt,
            Err(e) => {
                log!("[nvidia.fb_flush.failed] reason={:?} bus={:#x}", e, flush_bus);
                log!("[nvidia.gsp.failed] step=fb_flush reason=publish");
                park();
            }
        };
        log!("[nvidia.fb_flush] phase=published bus={:#x} did={} before_low={:#010x} before_high={:#010x} low={:#010x} high={:#010x}",
            flush_bus, iommu.domain, before.low, before.high, after.low, after.high);
        (Some(page), Some((Bar0 { base: bar0.base, length: bar0.length }, word)),
            sex_gpu_nv::Dma::new(rest, flush_bus + PAGE_BYTES as u64))
    } else {
        (None, None, runtime_dma)
    };
    log!("[nvidia.dma] pool_bytes={} need={} bus={:#x} runtime_bytes={}",
        pool.length, sizes.total(), bus, runtime_dma.len());

    calibrate();
    let cfg = Config {
        system: SystemInfo { bar0: bars.bar0, bar1: bars.bar1, bar_inst: bars.bar3, bus: bars.bus, devfn: bars.devfn, boot_console, max_user_va: MAX_USER_VA },
        init_polls: INIT_POLLS,
        observe_before_init_rpcs: cfg!(feature = "diagnostic-gsp-empty-start") && chip.chipset == 0x174,
    };
    let vbios: &'static mut [u8] = unsafe { &mut *core::ptr::addr_of_mut!(VBIOS) };
    let started = sex_pdx::get_ticks();
    #[cfg(feature = "diagnostic-boot-vtd-samples")]
    let mut boot_clock = boot_vtd::SampleClock::new(chip.chipset == 0x174);
    #[cfg(not(feature = "diagnostic-boot-vtd-samples"))]
    let mut boot_clock = Tsc;
    let mut boot_log = BootLog::new(started);
    #[cfg(feature = "diagnostic-ga104-flush-page")]
    { boot_log.flush_page = flush_readback; }
    let result = boot::boot(&mut bar0, &mut boot_clock, &cfg, &f, vbios, &mut mem, &mut boot_log);
    #[cfg(feature = "diagnostic-boot-vtd-samples")]
    boot_clock.finish();
    let report = match result {
        Ok(r) => {
            #[cfg(feature = "diagnostic-copy-gsp-unload")]
            if chip.chipset == 0x174 { observe_sor_bank(&mut bar0, "after_gsp"); }
            log!("[nvidia.gsp.ready] chipset={:#x} vram_mib={} wpr2_lo={:#x} wpr2_hi={:#x} events={} ms={}", r.chipset, r.fb_size >> 20,
                r.wpr2_lo, r.wpr2_hi, r.events, sex_pdx::get_ticks() - started);
            r
        }
        Err(e) => {
            log!("[nvidia.gsp.failed] step={} reason={:?} ms={}", e.step.name(), e.error, sex_pdx::get_ticks() - started);
            if matches!(e.step, Step::Fwsec | Step::Riscv | Step::Booter | Step::InitDone) {
                report_firmware_log_puts(&mem, "boot_failed");
            }
            park()
        }
    };
    report_firmware_log_puts(&mem, "init_done");
    let session = rm_bringup(&mut bar0, &mut Tsc, &mut mem, &report, chip, framebuffer_disjoint.ok());
    if let (Some(epochs), Some((session, info))) = (info_boot_epochs, session.as_ref()) {
        if report.init_done
            && !report.boot_fault_seen
            && session.first_fault().is_none()
            && report.boot0 == boot0
            && report.chipset == chip.chipset
            && matches!(nvk_info_epochs(), Some(now)
                if now.service == epochs.service && now.device == epochs.device)
        {
            let boot_bytes = if report.fb_size == report.layout.fb_size { report.fb_size } else { 0 };
            if let Some(snapshot) = nvk_device_info::Snapshot::from_ga104(
                epochs, id.vendor, id.product, chip.chipset, boot_bytes, info.fb_length,
            ) {
                NVK_DEVICE_INFO.publish(snapshot);
            }
        }
    }

    #[cfg(feature = "diagnostic-hdmi-i2c-402c-ports")]
    {
        if let Some((mut session, _)) = session {
            i2c_402c::probe(&mut session, &mut bar0, chip);
        }
        log!("[nvidia.i2c.402c] unavailable reason=rm_bringup_failed transactions=0 writes=0");
        park()
    }
    #[cfg(feature = "diagnostic-hdmi-i2c-402c-read")]
    {
        if let Some((mut session, _)) = session {
            i2c_402c_read::probe(&mut session, &mut bar0, chip, &vbios[..report.vbios_len]);
        }
        log!("[nvidia.i2c.402c.read] unavailable reason=rm_bringup_failed writes=0");
        park()
    }
    #[cfg(feature = "diagnostic-hdmi-scdc-readback")]
    {
        if let Some((mut session, _)) = session {
            scdc_readback::probe(&mut session, &mut bar0, chip, &vbios[..report.vbios_len]);
        }
        log!("[nvidia.scdc.readback] unavailable reason=rm_bringup_failed writes=0");
        park()
    }
    #[cfg(feature = "diagnostic-hdmi-prepare")]
    {
        if let Some((mut session, info)) = session {
            hdmi_prepare::probe(&mut session, &mut bar0, &report, chip, &info,
                id, bars, framebuffer_disjoint.ok(), &vbios[..report.vbios_len], runtime_dma);
        }
        log!("[nvidia.hdmi.prepare] unavailable reason=rm_bringup_failed");
        park()
    }
    #[cfg(feature = "diagnostic-gr-golden")]
    {
        if let Some((mut session, info)) = session {
            graphics_golden::probe(&mut session, &mut bar0, &report, chip,
                &info, id.vendor, id.product, bars, framebuffer_disjoint.ok(), runtime_dma);
        }
        log!("[nvidia.gr.golden] unavailable reason=rm_bringup_failed submission=none");
        park()
    }
    #[cfg(feature = "diagnostic-gr-golden-fresh-vas")]
    {
        if let Some((mut session, info)) = session {
            graphics_fresh_vas::probe(&mut session, &mut bar0, &report, chip,
                &info, id.vendor, id.product, bars, framebuffer_disjoint.ok(),
                #[cfg(feature = "diagnostic-compute-gr-fresh-c56f")]
                runtime_dma);
        }
        log!("[nvidia.gr.fresh_vas] unavailable reason=rm_bringup_failed submission=none");
        park()
    }
    #[cfg(all(feature = "diagnostic-gr-preflight", not(any(
        feature = "diagnostic-gr-golden", feature = "diagnostic-gr-golden-fresh-vas",
    ))))]
    {
        if let Some((mut session, info)) = session {
            match graphics_smoke::preflight(&mut session, &mut bar0, &report, chip, &info, id.vendor, id.product, bars) {
                Ok(_) => log!("[nvidia.gr.preflight] complete mode=read_only submission=none"),
                Err(error) => log!("[nvidia.gr.preflight] stopped reason={:?} submission=none", error),
            }
        } else {
            log!("[nvidia.gr.preflight] unavailable reason=rm_bringup_failed submission=none");
        }
        park()
    }
    #[cfg(feature = "diagnostic-compute-admission")]
    {
        if let Some((mut session, info)) = session {
            compute_smoke::serve(&mut session, &mut bar0, &report, chip, &info,
                runtime_dma, flush_dma);
        }
        log!("[nvidia.compute.admission] unavailable reason=rm_bringup_failed");
        park()
    }
    #[cfg(feature = "diagnostic-vram-memlist")]
    {
        if let Some((mut session, info)) = session {
            vram_memlist::probe(&mut session, &mut bar0, &report, chip, &info, id, bars, framebuffer_disjoint.ok(),
                #[cfg(feature = "nvk-resource-service")] runtime_dma);
        }
        log!("[nvidia.vram.memlist] unavailable reason=rm_bringup_failed");
        park()
    }
    #[cfg(feature = "diagnostic-vram-alloc")]
    {
        if let Some((mut session, info)) = session {
            vram_alloc::probe(&mut session, &mut bar0, &report, chip, &info, id, bars);
        }
        log!("[nvidia.vram.alloc] unavailable reason=rm_bringup_failed");
        park()
    }
    #[cfg(all(feature = "diagnostic-sysmem-copy", not(feature = "diagnostic-sysmem-sweep"), not(feature = "diagnostic-gsp-reload")))]
    {
        #[cfg(feature = "diagnostic-copy-elf-swap")]
        let boot_epoch = match n::current_epoch(n::SLOT) {
            Ok(epoch @ 1..=3) => epoch,
            other => { log!("[nvidia.swap.image] stopped reason=epoch_query result={:?}", other); park() }
        };
        #[cfg(feature = "diagnostic-copy-elf-swap")]
        log!("[nvidia.swap.image] variant={} epoch={} rm_ready={} pool=retained",
            if cfg!(feature = "diagnostic-copy-elf-swap-b") { "B" } else { "A" },
            boot_epoch, session.is_some() as u8);
        #[cfg(feature = "diagnostic-copy-elf-swap")]
        let mut copy = match sysmem_copy::Sweep::new_for_firmware_epoch(runtime_dma, boot_epoch) {
            Ok(copy) => copy,
            Err(e) => { log!("[nvidia.swap.image] stopped reason={:?}", e); park() }
        };
        #[cfg(not(feature = "diagnostic-copy-elf-swap"))]
        let mut copy = sysmem_copy::Sweep::new(runtime_dma);
        if let Some((mut session, info)) = session {
            let result = sysmem_copy::run(
                &mut copy, &mut session, &mut bar0, &report, chip, &info,
                id.vendor, id.product, bars,
                #[cfg(feature = "diagnostic-vram-roundtrip")]
                framebuffer_disjoint.ok(),
            );
            match result {
                Ok(()) => {
                    #[cfg(feature = "diagnostic-copy-crash-after-fence")]
                    {
                        // Both CE fences and guard bytes are verified, but VAS,
                        // RM registration, GSP, and DMA backing are still live.
                        // Exercise the kernel's ungraceful PD53 containment.
                        log!("[nvidia.crash_probe] phase=after_copy passes=2 reset_verified=0 pool=retained");
                        sex_pdx::task_finish(0xfd);
                    }
                    #[cfg(feature = "diagnostic-copy-retire-vas")]
                    match copy.request_retirement(&mut session, &mut bar0, bars) {
                        Ok(()) => {
                            log!("[nvidia.copy.retire] complete vas=closed registration=identified pool=retained reset_verified=0");
                            #[cfg(feature = "diagnostic-copy-gsp-unload")]
                            {
                                if framebuffer_disjoint != Ok(true)
                                    || cfg.system.boot_console.is_none_or(|console| console.bytes() != 0)
                                    || chip.chipset != 0x174 || report.boot_fault_seen || report.unloaded_wpr2
                                {
                                    log!("[nvidia.copy.unload] stopped reason=unqualified_boot_display_or_firmware pool=retained");
                                    park()
                                }
                                let (Some(unload), Ok(bios)) =
                                    (booter_unload, Vbios::parse(&vbios[..report.vbios_len])) else {
                                        log!("[nvidia.copy.unload] stopped reason=missing_authenticated_unload_or_vbios pool=retained");
                                        park()
                                    };
                                let old_flush = boot_log.flush_page.as_ref().map(|(_, word)| *word);
                                match reload::unload(session, &mut bar0, chip, baseline, &bios, unload) {
                                    Ok(clock) => {
                                        let regs = sex_gpu_nv::flush_page::Registers::read(&mut bar0);
                                        if let Err(e) = clock.check() {
                                            log!("[nvidia.copy.unload] stopped postflight={:?} pool=retained", e);
                                        } else {
                                            log!("[nvidia.copy.unload] complete old_flush={:?} flush_low={:#x} flush_high={:#x} pool=retained flr=0 reset_verified=0",
                                                old_flush, regs.low, regs.high);
                                            #[cfg(feature = "diagnostic-copy-kernel-bar0-post-unload")]
                                            {
                                                match sex_pdx::device_command(n::SLOT, 0, c::BUS_MASTER as u64) {
                                                    Ok(reply) if reply.after & c::BUS_MASTER == 0 => {
                                                        log!("[nvidia.copy.kernel_bar0] bus_master=off before={:#x} after={:#x}", reply.before, reply.after);
                                                        log!("[nvidia.copy.kernel_bar0] receipt={:?}", n::post_unload_bar0(n::SLOT));
                                                        #[cfg(feature = "diagnostic-copy-kernel-flr-pci")]
                                                        {
                                                            match n::flr_begin(n::SLOT) {
                                                                Ok(begin) => {
                                                                    log!("[nvidia.copy.kernel_flr] begin={:?} pool=retained reset_verified=0", begin);
                                                                    let started = sex_pdx::get_ticks();
                                                                    for _ in 0..1024 {
                                                                        if sex_pdx::get_ticks().saturating_sub(started) >= 110 { break; }
                                                                        let _ = sex_pdx::sys_wait_self_ticks(64);
                                                                    }
                                                                    if sex_pdx::get_ticks().saturating_sub(started) >= 100 {
                                                                        let pci_after = n::flr_pci_after(n::SLOT);
                                                                        log!("[nvidia.copy.kernel_flr] pci_after={:?} pool=retained reset_verified=0", pci_after);
                                                                        if pci_after.is_ok() {
                                                                            let restored = n::flr_restore_bars(n::SLOT);
                                                                            log!("[nvidia.copy.kernel_flr] restore={:?} pool=retained reset_verified=0", restored);
                                                                            #[cfg(feature = "diagnostic-copy-kernel-vtd-reattach")]
                                                                            if restored.is_ok() {
                                                                                let reattached = n::flr_vtd_reattach(n::SLOT);
                                                                                log!("[nvidia.copy.kernel_flr] reattach={:?} pool=retained reset_verified=0", reattached);
                                                                                #[cfg(feature = "diagnostic-copy-elf-swap")]
                                                                                if reattached.is_ok() {
                                                                                    log!("[nvidia.swap.ready] variant={} old_epoch={} next_epoch={} state=flr_vtd_reattached pool=retained",
                                                                                        if cfg!(feature = "diagnostic-copy-elf-swap-b") { "B" } else { "A" },
                                                                                        boot_epoch, boot_epoch + 1);
                                                                                    park();
                                                                                }
                                                                                #[cfg(feature = "diagnostic-copy-fresh-gsp-after-flr")]
                                                                                if reattached.is_ok() {
                                                                                    let epoch = n::fresh_epoch(n::SLOT);
                                                                                    log!("[nvidia.copy.kernel_flr] fresh_epoch={:?}", epoch);
                                                                                    if epoch == Ok([2, 7, bus, n::DMA_BYTES]) {
                                                                                        if !matches!(sex_pdx::device_command(n::SLOT, c::BUS_MASTER as u64, 0),
                                                                                            Ok(reply) if reply.after & c::BUS_MASTER != 0)
                                                                                        {
                                                                                            log!("[nvidia.fresh_epoch] stopped reason=bus_master_enable");
                                                                                            park();
                                                                                        }
                                                                                        let expected_fb_mib = (report.fb_size >> 20) as u32;
                                                                                        let expected_workspace = report.vga_workspace_raw.unwrap_or(u32::MAX);
                                                                                        let wait_start = sex_pdx::get_ticks();
                                                                                        let mut ready = false;
                                                                                        for checkpoint in [0, 100, 1000, 5000] {
                                                                                            for _ in 0..1024 {
                                                                                                if sex_pdx::get_ticks().saturating_sub(wait_start) >= checkpoint { break; }
                                                                                                let _ = sex_pdx::sys_wait_self_ticks(64);
                                                                                            }
                                                                                            if sex_pdx::get_ticks().saturating_sub(wait_start) < checkpoint { break; }
                                                                                            let fb = bar0.read(sex_gpu_nv::regs::PFB_VIDMEM_SIZE_MB);
                                                                                            let workspace = bar0.read(sex_gpu_nv::regs::PDISP_VGA_WORKSPACE_BASE);
                                                                                            log!("[nvidia.fresh_epoch.fb_wait] ms={} fb_mib={:#010x} expected={} workspace={:#010x} expected_workspace={:#010x}",
                                                                                                sex_pdx::get_ticks().saturating_sub(wait_start), fb, expected_fb_mib, workspace, expected_workspace);
                                                                                            if fb == expected_fb_mib && workspace == expected_workspace {
                                                                                                ready = true;
                                                                                                break;
                                                                                            }
                                                                                        }
                                                                                        if !ready {
                                                                                            log!("[nvidia.fresh_epoch] stopped reason=fb_control_not_ready");
                                                                                            let _ = sex_pdx::device_command(n::SLOT, 0, c::BUS_MASTER as u64);
                                                                                            park();
                                                                                        }
                                                                                        let Some(page) = flush_dma.as_mut() else {
                                                                                            log!("[nvidia.fresh_epoch] stopped reason=missing_flush_page");
                                                                                            park();
                                                                                        };
                                                                                        if let Err(regs) = sex_gpu_nv::flush_page::verify_reset(&mut bar0) {
                                                                                            log!("[nvidia.fresh_epoch] stopped reason=stale_flush regs={:?}", regs);
                                                                                            park();
                                                                                        }
                                                                                        let (fresh_word, before, after) = match sex_gpu_nv::flush_page::publish(&mut bar0, page) {
                                                                                            Ok(v) => v,
                                                                                            Err(e) => { log!("[nvidia.fresh_epoch] stopped reason=flush_publish error={:?}", e); park() }
                                                                                        };
                                                                                        log!("[nvidia.fresh_epoch] flush before={:?} after={:?} word={:#x}", before, after, fresh_word);
                                                                                        let mut fresh_log = BootLog::new(sex_pdx::get_ticks());
                                                                                        fresh_log.flush_page = Some((Bar0 { base: bar0.base, length: bar0.length }, fresh_word));
                                                                                        let fresh = match boot::boot(&mut bar0, &mut Tsc, &cfg, &f, vbios, &mut mem, &mut fresh_log) {
                                                                                            Ok(r) if !r.boot_fault_seen && !r.unloaded_wpr2 && r.init_done => r,
                                                                                            result => {
                                                                                                log!("[nvidia.fresh_epoch] stopped reason=boot result={:?}", result);
                                                                                                let _ = sex_pdx::device_command(n::SLOT, 0, c::BUS_MASTER as u64);
                                                                                                park()
                                                                                            }
                                                                                        };
                                                                                        let ready = rm_bringup(&mut bar0, &mut Tsc, &mut mem, &fresh, chip, framebuffer_disjoint.ok());
                                                                                        log!("[nvidia.fresh_epoch] gsp_ready=1 rm_ready={} chipset={:#x} epoch=2 pool=retained",
                                                                                            ready.is_some() as u8, fresh.chipset);
                                                                                        #[cfg(feature = "diagnostic-copy-second-epoch")]
                                                                                        {
                                                                                            let Some((mut fresh_session, fresh_info)) = ready else { park(); };
                                                                                            let tail = match copy.into_unused_tail_after_reset() {
                                                                                                Ok(t) => t,
                                                                                                Err(e) => { log!("[nvidia.fresh_epoch.copy] stopped reason={:?}", e); park() }
                                                                                            };
                                                                                            let mut fresh_copy = sysmem_copy::Sweep::new_after_reset(tail);
                                                                                            match sysmem_copy::run_second_epoch(&mut fresh_copy,
                                                                                                &mut fresh_session, &mut bar0, &fresh, chip, &fresh_info,
                                                                                                id.vendor, id.product, bars, framebuffer_disjoint.ok()) {
                                                                                                Ok(()) => log!("[nvidia.fresh_epoch.copy] complete epoch=2 passes=2 seeds=[0x39,0xe2] pool=retained"),
                                                                                                Err(e) => log!("[nvidia.fresh_epoch.copy] stopped epoch=2 reason={:?} pool=retained", e),
                                                                                            }
                                                                                        }
                                                                                        park();
                                                                                    }
                                                                                }
                                                                            }
                                                                        }
                                                                    } else {
                                                                        log!("[nvidia.copy.kernel_flr] wait_timeout pool=retained reset_verified=0");
                                                                    }
                                                                }
                                                                Err(reason) => log!("[nvidia.copy.kernel_flr] stopped reason={} pool=retained reset_verified=0", reason),
                                                            }
                                                        }
                                                    }
                                                    other => log!("[nvidia.copy.kernel_bar0] stopped reason=bus_master_not_cleared result={:?}", other),
                                                }
                                            }
                                        }
                                    }
                                    Err(e) => log!("[nvidia.copy.unload] stopped reason={:?} pool=retained reset_verified=0", e),
                                }
                            }
                        }
                        Err(e) => log!("[nvidia.copy.retire] stopped reason={:?} pool=retained reset_verified=0", e),
                    }
                    #[cfg(not(feature = "diagnostic-copy-retire-vas"))]
                    log!("{} complete pool=retained vas=attached", sysmem_copy::LABEL);
                }
                Err(e) => log!("{} stopped reason={:?} pool=retained", sysmem_copy::LABEL, e),
            }
        } else {
            log!("{} unavailable reason=rm_bringup_failed", sysmem_copy::LABEL);
        }
        park()
    }
    #[cfg(all(feature = "diagnostic-sysmem-sweep", not(feature = "diagnostic-gsp-reload")))]
    {
        if let Some((mut session, info)) = session {
            let mut hotplug = report_board_routes(&vbios[..report.vbios_len], chip, &mut bar0);
            iommu_snapshot("after_rm");
            copy_sweep::serve(&mut session, &mut bar0, &report, chip, &info,
                id.vendor, id.product, bars, runtime_dma, &mut hotplug);
        }
        log!("[nvidia.copy.sweep] unavailable reason=rm_bringup_failed");
        park()
    }
    #[cfg(all(feature = "diagnostic-sysmem-copy", feature = "diagnostic-gsp-reload"))]
    log!("[nvidia.copy.sysmem] unavailable reason=conflicting_reload_diagnostic");
    #[cfg(all(not(feature = "diagnostic-compute-admission"), not(feature = "diagnostic-gr-preflight"), not(feature = "diagnostic-vram-alloc"), not(feature = "diagnostic-vram-memlist"), not(feature = "diagnostic-hdmi-prepare"), any(not(feature = "diagnostic-sysmem-copy"), feature = "diagnostic-gsp-reload")))]
    {
        let mut hotplug = report_board_routes(&vbios[..report.vbios_len], chip, &mut bar0);
        iommu_snapshot("after_rm");
        #[cfg(feature = "diagnostic-gsp-reload")]
        if let Some((session, _)) = session {
            if framebuffer_disjoint != Ok(true) || cfg.system.boot_console.is_none_or(|console| console.bytes() != 0) || chip.chipset != 0x174 || report.boot_fault_seen || report.unloaded_wpr2 {
                log!("[nvidia.reload] blocked initial_evidence framebuffer_disjoint={:?} boot_fault={}", framebuffer_disjoint, report.boot_fault_seen);
                let mut session = session;
                serve_rm_events(&mut session, &mut bar0, &mut hotplug);
            }
            let (Some(unload), Ok(bios)) = (booter_unload, Vbios::parse(&vbios[..report.vbios_len])) else {
                log!("[nvidia.reload] blocked missing_authenticated_image_or_vbios");
                park()
            };
            let mut clock = match reload::unload(session, &mut bar0, chip, baseline, &bios, unload) {
                Ok(clock) => clock,
                Err(error) => { log!("[nvidia.reload] stopped reason={:?} pool=retained", error); park() }
            };
            log!("[nvidia.reload] unloaded pool=retained");
            let observe_clock = vtd_guard::GuardClock(clock.0, clock.1);
            let mut repack_log = reload::RepackLog(&observe_clock, BootLog::new(sex_pdx::get_ticks()));
            let fresh = match boot::boot(&mut bar0, &mut clock, &cfg, &f, vbios, &mut mem, &mut repack_log) {
                Ok(r) if !r.boot_fault_seen && !r.unloaded_wpr2 => r,
                result => { log!("[nvidia.reload] stopped fresh_boot={:?} pool=retained", result); park() }
            };
            if clock.check().is_err() { log!("[nvidia.reload] stopped fresh_iommu pool=retained"); park() }
            let Some((mut fresh_session, _)) = rm_bringup(&mut bar0, &mut clock, &mut mem, &fresh, chip, framebuffer_disjoint.ok()) else { park() };
            if vtd_guard::check_events(&mut fresh_session, &mut bar0, &mut clock).is_err() {
                log!("[nvidia.reload] stopped fresh_rm_or_iommu pool=retained");
                park()
            }
            log!("[nvidia.reload] complete generations=2 pool=retained");
            serve_rm_events(&mut fresh_session, &mut bar0, &mut hotplug);
        }
        #[cfg(not(feature = "diagnostic-gsp-reload"))]
        if let Some((mut session, _)) = session {
            serve_rm_events(&mut session, &mut bar0, &mut hotplug);
        }
        park()
    }
}

fn report_firmware_log_puts(mem: &Memory<'_>, phase: &str) {
    use sex_gpu_nv::libos::log_put;
    log!("[nvidia.gsp.log_put] phase={} init={:x?} intr={:x?} rm={:x?}",
        phase, log_put(&mem.loginit), log_put(&mem.logintr), log_put(&mem.logrm));
}

fn report_board_routes(rom: &[u8], chip: Chip, bar0: &mut Bar0) -> Vec<HdmiHotplug> {
    let topology = match Vbios::parse(rom).and_then(|vbios| vbios.digital_topology()) {
        Ok(topology) => topology,
        Err(e) => {
            log!("[nvidia.vbios.dcb] unavailable reason={:?}", e);
            return Vec::new();
        }
    };
    log!("[nvidia.vbios.dcb] version={:#x} paths={}", topology.dcb_version, topology.paths.len());
    let mut hotplug = Vec::new();
    for path in topology.paths {
        log!("[nvidia.vbios.path] index={} output={:#x} connector={} type={:#x} edid={} heads={:#x} assignment={:#x} links={:#x} hdmi={} hpd_gpio={:?}",
            path.dcb_index, path.output_type, path.connector_index, path.connector_type,
            path.edid_port, path.possible_heads, path.assignment_mask, path.link_mask, path.hdmi_enabled as u8, path.hpd_gpio.map(|gpio| gpio.pin()));
        // DCB connector type distinguishes physical HDMI from HDMI-capable DP paths.
        if chip.chipset != 0x174 || !path.is_hdmi_tmds() {
            continue;
        }
        let mut route = HdmiHotplug { path, last: None, probe: hdmi_probe::HdmiProbe::default() };
        if let Some(gpio) = route.path.hpd_gpio {
            let sample = gpio.sample_ga104(bar0);
            route.last = sample.asserted;
            route.report(gpio, sample, false);
        } else {
            log!("[nvidia.display.hdmi_hpd] path={} connector={} unavailable=no_unique_internal_gpio",
                path.dcb_index, path.connector_index);
        }
        hotplug.push(route);
    }
    hotplug
}

/// Stage N4c: ask GSP-RM what it found, then open our own client, device and subdevice
/// and read the display engine's shape (heads), which N5 builds on.
fn rm_bringup<'m, 'dma>(
    bar0: &mut Bar0, clock: &mut impl Clock, mem: &'m mut Memory<'dma>, report: &Report, chip: Chip,
    boot_framebuffers_disjoint: Option<bool>,
) -> Option<(Session<'m, 'dma>, rm::StaticInfo)> {
    let mut s = Session::new(mem, report.cmdq_seq, report.app_version);
    let info = match s.static_info(bar0, clock) {
        Ok(i) => i,
        Err(e) => { log!("[nvidia.rm.failed] step=static_info reason={:?}", e); return None }
    };
    log!("[nvidia.rm] name=\"{}\" chip={} vram_mib={} usable_mib={} bus_bits={} ram_type={} l2_kib={} gpcs={} tpcs={} mobile={} vbios_valid={} subsystem={:04x}:{:04x}",
        info.name_str(), info.short_name_str(), info.fb_length >> 20, info.fb_usable >> 20, info.fb_bus_width, info.fb_ram_type,
        info.l2_cache_size >> 10, info.gpcs, info.tpcs, info.mobile as u8, info.vbios_valid as u8, info.vbios_sub_vendor, info.vbios_sub_device);
    inventory::emit(&info, &report.layout, sex_pdx::write_serial_record);
    if chip.chipset == 0x174 {
        let exclusions = sex_gpu_nv::display_vram::FirmwareVramExclusions::from_reports(&info, report);
        log!("[nvidia.rm.vram_firmware] vga_workspace_raw={:x?} bar1_pde={:#x} bar2_pde={:#x} known_exclusions={:?}",
            report.vga_workspace_raw, info.bar1_pde_base, info.bar2_pde_base, exclusions);
        use sex_gpu_nv::{display_vram::hdmi_vram_candidate, scanout::HdmiMode};
        if let Ok(firmware) = exclusions {
            for mode in [HdmiMode::P720p60, HdmiMode::P1080p60] {
                match hdmi_vram_candidate(&info, &firmware, mode) {
                    Ok(layout) => log!("[nvidia.display.vram_preflight] mode={:?} instance={:#x}+{:#x} scanout={:#x}+{:#x} sync={:#x}+{:#x} gap=inherited_allocation_handoff",
                        mode, layout.instance.addr, layout.instance.size, layout.scanout.addr, layout.scanout.size,
                        layout.sync.addr, layout.sync.size),
                    Err(error) => log!("[nvidia.display.vram_preflight] mode={:?} unavailable={:?}", mode, error),
                }
            }
        }
    }
    iommu_snapshot("rm_static");
    if let Err(e) = s.open_device(bar0, clock) {
        log!("[nvidia.rm.failed] step=device reason={:?}", e); return None
    }
    log!("[nvidia.rm.device] client={:#x} device={:#x} subdevice={:#x}", rm::CLIENT, rm::DEVICE, rm::SUBDEVICE);
    iommu_snapshot("rm_device");
    let display = match s.display_static_info(bar0, clock, &info) {
        Ok(d) => {
            log!("[nvidia.rm.display] heads={} windows={:#x} primary_vga={} internal_active={:#x} i2c_port={} hw_sys_cap={:#x} fb_remapper={}",
                d.heads, d.window_mask, d.primary_vga as u8, d.internal_active_mask, d.i2c_port, d.hw_sys_cap, d.fb_remapper_enabled as u8);
            d
        }
        Err(e) => {
            log!("[nvidia.rm.failed] step=display reason={:?}", e);
            return None;
        }
    };
    log!("[nvidia.rm.ready] other_events={}", s.other_events);
    iommu_snapshot("rm_display");

    // Class presence is a capability receipt. No channel or engine is created.
    match s.device_classes(bar0, clock, rm::CLIENT, rm::DEVICE) {
        Ok(classes) => {
            let entries = classes.entries();
            log!("[nvidia.rm.classes] count={} c56f={} c561={} c6b5={} c7b5={} c7c0={}",
                entries.len(), entries.contains(&0xc56f) as u8, entries.contains(&0xc561) as u8,
                entries.contains(&0xc6b5) as u8, entries.contains(&0xc7b5) as u8,
                entries.contains(&sex_gpu_nv::compute_probe::COMPUTE_CLASS) as u8);
        }
        Err(e) => log!("[nvidia.rm.classes] unavailable reason={:?}", e),
    }
    report_copy_routes(&mut s, bar0, clock, &info, chip);
    if chip.chipset == 0x174 {
        match s.ga104_head_modes(bar0, clock, chip, &info, &display) {
            Ok(modes) => {
                log!("[nvidia.rm.head_modes] ip={:#x} present={:#x} sleep={:#x} snooze={:#x} awake={:#x}",
                    modes.ip_version, modes.present, modes.sleep, modes.snooze, modes.awake);
                let pool = sex_gpu_nv::display_vram::observe_headless_copy_pool(
                    bar0, &info, report, boot_framebuffers_disjoint, modes, s.first_fault().is_some(),
                );
                match pool {
                    Ok(evidence) => log!("[nvidia.copy.vram_preflight] candidate={:#x}+{:#x} pramin_base={:#x} gap=inherited_allocation_handoff",
                        evidence.firmware_pool_candidate.addr, evidence.firmware_pool_candidate.size,
                        evidence.current_pramin_base),
                    Err(e) => log!("[nvidia.copy.vram_preflight] unavailable reason={:?}", e),
                }
                report_sor_banks(modes, bar0);
                #[cfg(feature = "diagnostic-hdmi-rm-inventory")]
                match s.inspect_sor_routes(bar0, clock, modes.present) {
                    Ok(routes) => {
                        for (head, output) in routes.active.iter().enumerate() {
                            if modes.present & (1 << head) == 0 { continue; }
                            if let Some(output) = output {
                                log!("[nvidia.display.rm_route] head={} display={:#x} type={} index={} protocol={} dcb={}",
                                    head, output.display, output.resource.resource_type, output.resource.index,
                                    output.resource.protocol, output.resource.dcb_index);
                            } else {
                                log!("[nvidia.display.rm_route] head={} display=none", head);
                            }
                        }
                        match routes.saved {
                            Ok(map) => {
                                log!("[nvidia.display.rm_sor_map] panel_reserved={:#x}", map.panel_reserved);
                                for (id, (display_mask, kind)) in map.entries.into_iter().enumerate() {
                                    log!("[nvidia.display.rm_sor_map] id={} display_mask={:#x} type={}",
                                        id, display_mask, kind);
                                }
                            }
                            Err(e) => log!("[nvidia.display.rm_sor_map] unavailable reason={:?}", e),
                        }
                    }
                    Err(e) => {
                        log!("[nvidia.display.rm_route] unavailable reason={:?}", e);
                        log!("[nvidia.rm.failed] step=route_inventory reason={:?}", e);
                        return None;
                    }
                }
            }
            Err(e) => {
                log!("[nvidia.rm.head_modes] unavailable reason={:?}", e);
                log!("[nvidia.copy.vram_preflight] unavailable reason=head_state_unavailable");
            }
        }
    }
    if chip.chipset == 0x174 {
        if let Some(lease) = sex_pdx::device::at_slot(n::SLOT) {
            log!("[nvidia.irq.pci] mode={} vectors={} notification_bits={:#x}",
                lease.mode.name(), lease.vectors, lease.bits());
        } else {
            log!("[nvidia.irq.pci] unavailable reason=no_device_record");
        }
    }
    match s.interrupt_table(bar0, clock, &info) {
        Ok(table) => {
            use sex_gpu_nv::interrupts::Engine;
            log!("[nvidia.rm.interrupts] entries={}", table.entries().len());
            if chip.chipset == 0x174 {
                match table.ga104_gsp_route() {
                    Ok(route) => {
                        log!("[nvidia.irq.gsp] stall={} nonstall={} pmc_mask={:#x}",
                            route.stall(), route.nonstall, route.pmc_intr_mask);
                        match route.observe(bar0) {
                            Ok(sample) => log!("[nvidia.irq.gsp_state] falcon={:#x} riscv_mask={:#x} vfn_top={:#x} vfn_leaf={:?} message_irq={} routed_pending={}",
                                sample.falcon_status, sample.riscv_mask, sample.vfn_top,
                                sample.vfn_leaf, sample.message_irq, sample.routed_pending),
                            Err(e) => log!("[nvidia.irq.gsp_state] unavailable reason={:?}", e),
                        }
                    }
                    Err(e) => log!("[nvidia.irq.gsp] unavailable reason={:?}", e),
                }
                match table.ga104_ce2_nonstall() {
                    Ok(route) => match route.observe(bar0) {
                        Ok(sample) => log!("[nvidia.irq.ce2_state] phase=rm_init nonstall={} vfn_top={:#x} vfn_leaf={:?} routed_pending={}",
                            route.vector(), sample.vfn_top, sample.vfn_leaf, sample.routed_pending),
                        Err(e) => log!("[nvidia.irq.ce2_state] phase=rm_init nonstall={} unavailable reason={:?}", route.vector(), e),
                    },
                    Err(e) => log!("[nvidia.irq.ce2_state] phase=rm_init unavailable reason={:?}", e),
                }
            }
            for entry in table.entries() {
                if matches!(entry.engine, Engine::Other(_)) { continue; }
                log!("[nvidia.rm.interrupt] engine={:?} idx={} pmc={:#x} stall={:#x} nonstall={:#x}",
                    entry.engine, entry.engine_idx, entry.pmc_intr_mask, entry.stall, entry.nonstall);
            }
        }
        Err(e) => log!("[nvidia.rm.interrupts] unavailable reason={:?}", e),
    }
    Some((s, info))
}

fn report_sor_banks(modes: sex_gpu_nv::head_state::HeadModes, bar0: &mut Bar0) {
    let sample = match modes.diagnose_sor_banks(bar0) {
        Ok(sample) => sample,
        Err(e) => {
            log!("[nvidia.display.sor_armed] unavailable reason={:?}", e);
            return;
        }
    };
    for (phase, state) in [("before", sample.before), ("after_assembly", sample.after_assembly), ("after_armed", sample.after_armed)] {
        log!("[nvidia.display.sor_privring] phase={} intr0={:#010x} intr1={:#010x} hub_count={:#x}",
            phase, state.intr0, state.intr1, state.hub_count);
        for (id, fault) in state.hub.into_iter().enumerate() {
            if let Some(fault) = fault {
                log!("[nvidia.display.sor_privring.hub] phase={} hub={} address={:#010x} data={:#010x} status={:#010x}",
                    phase, id, fault.address, fault.data, fault.status);
            }
        }
    }
    for id in 0..4 {
        if sample.present_sors & (1 << id) == 0 { continue; }
        log!("[nvidia.display.sor_banks] id={} assembly_reg={:#x} assembly={:#010x} armed_reg={:#x} armed={:#010x}",
            id, 0x680300 + id * 0x20, sample.assembly[id], 0x688300 + id * 0x20, sample.armed[id]);
    }
    match sample.decode_armed() {
        Ok(armed) => {
            for (id, ctrl) in armed.control.iter().enumerate() {
                if armed.present & (1 << id) != 0 {
                    log!("[nvidia.display.sor_armed] id={} control={:#x} owner_heads={:#x} protocol={:#x}",
                        id, ctrl, ctrl & 0xff, (ctrl >> 8) & 0xf);
                }
            }
        }
        Err(e) => {
            log!("[nvidia.display.sor_armed] unavailable reason={:?}", e);
            for (id, word) in sample.armed.into_iter().enumerate() {
                if sample.present_sors & (1 << id) != 0 {
                    log!("[nvidia.display.sor_raw] id={} reg={:#x} word={:#010x} present_heads={:#x} absent_owner_bits={:#x} all_ones={}",
                        id, 0x688300 + id * 0x20, word, modes.present,
                        word as u8 & !modes.present, (word == u32::MAX) as u8);
                }
            }
        }
    }
}

fn report_copy_routes(session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut impl Clock, info: &rm::StaticInfo, chip: Chip) {
    let mut base = 0;
    let mut caps_routes = [const { None }; 10];
    loop {
        let page = match session.fifo_devices(bar0, clock, info, base) {
            Ok(page) => page,
            Err(e) => {
                log!("[nvidia.rm.fifo] unavailable base={} reason={:?}", base, e);
                return;
            }
        };
        for route in page.copy_routes() {
            log!("[nvidia.rm.copy_route] ce={} descriptor={:#x} runlist={} runlist_base={:#x}",
                route.index, route.descriptor, route.runlist, route.runlist_base);
            if chip.chipset == 0x174 {
                match route.ga104_geometry(bar0, chip) {
                    Ok(geometry) => log!("[nvidia.rm.copy_geometry] ce={} channels={} chram={:#x} pbdma0={:?} pbdma1={:?}",
                        route.index, geometry.channels, geometry.channel_ram, geometry.pbdma[0], geometry.pbdma[1]),
                    Err(e) => log!("[nvidia.rm.copy_geometry] ce={} unavailable reason={:?}", route.index, e),
                }
                match route.ga104_channel_state(bar0, chip, 0) {
                    Ok(state) => log!("[nvidia.rm.copy_channel] ce={} chid=0 state={:#x}", route.index, state),
                    Err(e) => log!("[nvidia.rm.copy_channel] ce={} chid=0 unavailable reason={:?}", route.index, e),
                }
                let index = route.index as usize;
                caps_routes[index] = Some(route);
            }
        }
        let Some(next) = page.next_base() else { break };
        base = next;
    }
    match session.copy_fault_method_buffer_size(bar0, clock, info) {
        Ok(bytes) => log!("[nvidia.rm.fifo] method_buffer_bytes={}", bytes),
        Err(e) => log!("[nvidia.rm.fifo] method_buffer_unavailable reason={:?}", e),
    }
    for route in caps_routes.iter().flatten() {
        match session.physical_copy_caps(bar0, clock, info, route) {
            Ok(caps) => log!("[nvidia.rm.copy_caps] ce={} engine={:#x} raw={:02x?} async_sysmem={}",
                route.index, caps.engine_type, caps.table, caps.supports_async_sysmem_copy() as u8),
            Err(e) => log!("[nvidia.rm.copy_caps] ce={} unavailable reason={:?}", route.index, e),
        }
    }
}
