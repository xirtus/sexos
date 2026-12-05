// SPDX-License-Identifier: GPL-3.0-only
//! Intel Gen12 (Tiger Lake) display engine: first boot receipt (slice L3).
//!
//! BOOT leases Display a view of the GPU's display registers. This reads what
//! firmware (UEFI GOP) lit, without changing it: every pipe's transcoder, timings
//! and primary plane, PSR state, which ports have a monitor, the backlight, and
//! the panel's EDID and DisplayPort capabilities over the AUX channel. The
//! receipt is what the x17 R1 bare-metal test reads to plan modesetting; the
//! register logic is `sex-gpu-intel`, host-tested against simulated registers.

use sex_gpu_intel::regs::{self, PORTS};
use sex_gpu_intel::{aux, backlight, dpll, hotplug, modeset, readout, refresh, timing, watermarks, Mmio};
use sex_gpu_intel::timing::Timing;
use sex_pdx::{display_frames as df, memory_region as m};

struct Bar { va: u64, len: u64 }
impl Mmio for Bar {
    fn read(&mut self, off: u32) -> u32 {
        if off as u64 + 4 > self.len { return 0; }
        unsafe { ((self.va + off as u64) as *const u32).read_volatile() }
    }
    fn write(&mut self, off: u32, v: u32) {
        if off as u64 + 4 > self.len { return; }
        unsafe { ((self.va + off as u64) as *mut u32).write_volatile(v) }
    }
}

fn mode_name(m: u32) -> &'static str {
    match m { regs::FUNC_MODE_HDMI => "hdmi", regs::FUNC_MODE_DVI => "dvi", regs::FUNC_MODE_DP_SST => "dp", regs::FUNC_MODE_DP_MST => "dp_mst", _ => "?" }
}

/// Width, height and refresh (millihertz) of one EDID detailed timing.
fn dtd(d: &[u8]) -> Option<(u32, u32, u32)> {
    let clock = u16::from_le_bytes([d[0], d[1]]) as u64 * 10_000;
    if clock == 0 { return None; }
    let w = d[2] as u32 | ((d[4] >> 4) as u32) << 8;
    let hb = d[3] as u32 | ((d[4] & 0xf) as u32) << 8;
    let h = d[5] as u32 | ((d[7] >> 4) as u32) << 8;
    let vb = d[6] as u32 | ((d[7] & 0xf) as u32) << 8;
    let total = (w + hb) as u64 * (h + vb) as u64;
    if total == 0 { return None; }
    Some((w, h, (clock * 1000 / total) as u32))
}

/// The refresh the pipe really runs at: frames counted over a quarter second
/// of timer ticks (1 ms), starting on a frame edge. Tells 60 from 165 Hz on
/// the first x17 boot without trusting firmware's tables.
fn measure_refresh(bar: &mut Bar, p: u32) -> u32 {
    let frame = |b: &mut Bar| b.read(regs::pipe(p, regs::FRMCOUNT));
    let start = frame(bar);
    let mut spins = 0u32;
    while frame(bar) == start { spins += 1; if spins > 2_000_000 { return 0; } }
    let (f0, t0) = (frame(bar), sex_pdx::get_ticks());
    let _ = sex_pdx::sys_wait_self_ticks(250);
    let (f1, t1) = (frame(bar), sex_pdx::get_ticks());
    let ms = t1.saturating_sub(t0);
    if ms == 0 { 0 } else { (f1.wrapping_sub(f0) as u64 * 1_000_000 / ms) as u32 }
}

/// Wait about `us` microseconds: whole milliseconds sleep on the timer,
/// the rest spins on the time-stamp counter's 1 ms tick budget.
fn delay_us(us: u32) {
    if us >= 1000 { let _ = sex_pdx::sys_wait_self_ticks(us.div_ceil(1000) as u64); return; }
    // Sub-millisecond: a bounded spin (training waits 100-400 µs).
    let t0 = sex_pdx::get_ticks();
    for i in 0..us.saturating_mul(400) { core::hint::spin_loop(); if i % 4096 == 0 && sex_pdx::get_ticks() > t0 + 1 { break; } }
}

/// Print the receipt. Returns false when no Intel display engine was leased.
/// Native takeover (own flipped buffers, refresh and mode changes) on real
/// Intel hardware. Off until an x17 test image's `[display.intel.*]` receipt
/// is checked: until 2026-11-28 the kernel refused Display's identity query on
/// this lease, so neither the receipt nor the takeover had ever run on hardware.
/// `report()` (read-only registers plus AUX/EDID reads) always runs.
pub const TAKEOVER: bool = false;
/// Start the copy engine (BCS0) at boot and prove it with a fill and a copy
/// in the scanout frames (`gpu_selftest`). Off until an x17 receipt shows
/// `[display.intel.gpu] step=selftest ok=1`.
pub const GPU_ACCEL: bool = false;

pub fn report() -> bool {
    let id = match sex_pdx::device_identity(df::INTEL_SLOT) {
        Ok(id) => id,
        Err(e) => {
            // Silent before: a refused identity looked exactly like "no Intel GPU".
            if sex_pdx::memory_region_full_view(df::INTEL_SLOT, m::QUERY_VIEW | m::READ | m::WRITE).is_ok() {
                sex_pdx::serial_record!("[display.intel] identity=0 error={}", e);
            }
            return false;
        }
    };
    if !sex_gpu_intel::supported(id.vendor, id.product) {
        sex_pdx::serial_record!("[display.intel] device={:04x} supported=0", id.product);
        return false;
    }
    let Ok(view) = sex_pdx::memory_region_full_view(df::INTEL_SLOT, m::QUERY_VIEW | m::READ | m::WRITE) else {
        sex_pdx::serial_record!("[display.intel] device={:04x} view=0", id.product);
        return false;
    };
    let mut bar = Bar { va: view.virtual_address, len: view.length };
    let mut edp: Option<u32> = None;
    let mut lit = 0;
    for p in 0..regs::PIPES {
        let r = readout::read_pipe(&mut bar, p);
        if !r.enabled { continue; }
        lit += 1;
        let port = r.port.unwrap_or(u32::MAX);
        if port == 0 && r.mode_select == regs::FUNC_MODE_DP_SST { edp = Some(0); }
        let f0 = bar.read(regs::pipe(p, regs::FRMCOUNT));
        let refresh_mhz = measure_refresh(&mut bar, p);
        sex_pdx::serial_record!("[display.intel.pipe] pipe={} port={} mode={} bpc={} h={},{},{},{} v={},{},{},{} src={}x{} plane={} linear_xrgb={} stride={} size={}x{} surf={:#x} psr={} psr2={} frame={} refresh_mhz={}",
            (b'A' + p as u8) as char, regs::port_name(port), mode_name(r.mode_select), r.bpc,
            r.h[0], r.h[1], r.h[2], r.h[3], r.v[0], r.v[1], r.v[2], r.v[3], r.src_w, r.src_h,
            r.plane.enabled as u8, r.plane.linear_xrgb() as u8, r.plane.stride_bytes, r.plane.width, r.plane.height, r.plane.surf,
            r.psr as u8, r.psr2 as u8, f0, refresh_mhz);
        let mn = refresh::read(&mut bar, p);
        let wm = watermarks::read(&mut bar, p, watermarks::Which::Plane(1));
        let cur = watermarks::read(&mut bar, p, watermarks::Which::Cursor);
        sex_pdx::serial_record!("[display.intel.link] pipe={} tu={} data_m={:#x} data_n={:#x} link_m={:#x} link_n={:#x} link_use_bp={} cdclk_khz={} ddb_blocks={} wm_levels={} wm0={:#x} wm_trans={:#x} cursor_ddb={} cursor_levels={}",
            (b'A' + p as u8) as char, mn.tu, mn.data_m, mn.data_n, mn.link_m, mn.link_n, mn.link_use_bp(), refresh::cdclk_khz(&mut bar),
            wm.ddb_blocks(), wm.enabled_levels(), wm.levels[0], wm.trans, cur.ddb_blocks(), cur.enabled_levels());
        if (p as usize) < 4 { unsafe { (*core::ptr::addr_of_mut!(PANEL)).measured_mhz[p as usize] = refresh_mhz; } }
    }
    let live = hotplug::scan(&mut bar);
    let mut names = [0u8; 64];
    let mut n = 0;
    for (i, &p) in PORTS.iter().enumerate() {
        if live & (1 << i) == 0 { continue; }
        for &b in regs::port_name(p).as_bytes().iter().chain(b",") { if n < names.len() { names[n] = b; n += 1; } }
    }
    sex_pdx::serial_record!("[display.intel.ports] live={:#x} names={}", live, core::str::from_utf8(&names[..n.saturating_sub(1)]).unwrap_or(""));
    let b = backlight::read(&mut bar);
    sex_pdx::serial_record!("[display.intel.backlight] enabled={} period={} duty={} percent={}", b.enabled as u8, b.period, b.duty, b.percent());
    if let Some(port) = edp {
        match aux::caps(&mut bar, port, true) {
            Ok(c) => sex_pdx::serial_record!("[display.intel.dpcd] port={} rev={:#x} max_link_khz={} lanes={} psr={:#x} edp_rev={:#x}",
                regs::port_name(port), c.rev, c.max_link_khz, c.max_lanes, c.psr, c.edp_rev),
            Err(e) => sex_pdx::serial_record!("[display.intel.dpcd] port={} error={:?}", regs::port_name(port), e),
        }
        let mut edid = [0u8; 256];
        match aux::read_edid(&mut bar, port, &mut edid) {
            Ok(len) => {
                let (w, h) = sex_pdx::display_boot::edid_size_mm(&edid[..len]).unwrap_or((0, 0));
                let id = u16::from_be_bytes([edid[8], edid[9]]);
                let l = |s: u16| (b'A' - 1 + (s & 0x1f) as u8) as char;
                sex_pdx::serial_record!("[display.intel.edid] port={} bytes={} vendor={}{}{} product={:#06x} size_mm={}x{} dtd={:02x?}",
                    regs::port_name(port), len, l(id >> 10), l(id >> 5), l(id), u16::from_le_bytes([edid[10], edid[11]]), w, h, &edid[54..72]);
                // Every detailed timing the panel lists: high-refresh panels put
                // their 120/144/165/240/360 Hz mode here, beside a 60 Hz one.
                for (i, d) in edid[54..126].chunks(18).enumerate() {
                    if let Some((w, h, mhz)) = dtd(d) {
                        sex_pdx::serial_record!("[display.intel.edid.mode] port={} index={} width={} height={} refresh_mhz={} clock_khz={}",
                            regs::port_name(port), i, w, h, mhz, u16::from_le_bytes([d[0], d[1]]) as u32 * 10);
                    }
                }
                // Every timing (base block and CTA extension), kept for refresh changes.
                let panel = unsafe { &mut *core::ptr::addr_of_mut!(PANEL) };
                panel.count = timing::edid_timings(&edid[..len], &mut panel.timings);
                for t in &panel.timings[..panel.count] {
                    sex_pdx::serial_record!("[display.intel.edid.timing] port={} width={} height={} refresh_mhz={} clock_khz={} h={},{},{},{} v={},{},{},{} flags={}",
                        regs::port_name(port), t.h[0], t.v[0], t.refresh_mhz(), t.clock_khz, t.h[0], t.h[1], t.h[2], t.h[3], t.v[0], t.v[1], t.v[2], t.v[3], t.flags);
                }
            }
            Err(e) => sex_pdx::serial_record!("[display.intel.edid] port={} error={:?}", regs::port_name(port), e),
        }
    }
    sex_pdx::serial_record!("[display.intel] device={:04x} pipes_lit={} edp={} registers={} writes=aux_only",
        id.product, lit, edp.is_some() as u8, view.length);
    true
}

// ---- Takeover: our own buffers, flipped at vblank (slice L3 on hardware) ----

use sex_gpu_intel::takeover::{Chain, Cursor};
use sex_pdx::display_frames::IntelScanout;

/// Register reads a single wait may spend before sleeping a tick.
const LATCH_READS: u32 = 64;
/// Ticks (1 ms) a flip may take to latch: a panel leaving PSR needs a few
/// frames; a dead pipe costs this once, then Display falls back to firmware.
const LATCH_TICKS: u32 = 200;
/// The takeover's own wait spins (once, at boot): roughly the same span.
const TAKE_READS: u32 = 400_000;

pub struct Intel {
    bar: Bar,
    chain: Chain,
    cursor: Option<Cursor>,
    cursor_scale: usize,
    va: u64,
    layout: IntelScanout,
    width: usize,
    height: usize,
    /// Rows the back buffer lacks: what the last flip changed on the front.
    behind: (usize, usize),
    refresh: Option<Refresh>,
}

/// Write back cache lines so the display engine, which does not snoop the
/// CPU caches, reads what was drawn.
fn flush(start: u64, bytes: u64) {
    let mut line = start & !63;
    while line < start + bytes {
        #[cfg(target_arch = "x86_64")]
        unsafe { core::arch::asm!("clflush [{}]", in(reg) line, options(nostack, preserves_flags)); }
        line += 64;
    }
    #[cfg(target_arch = "x86_64")]
    unsafe { core::arch::asm!("mfence", options(nostack, preserves_flags)); }
}

/// Repoint the firmware's pipe at Display's own two buffers. The boot picture
/// is copied into both first, so the switch shows no change on the panel.
pub fn take_over(width: u32, height: u32, boot_fb: u64, boot_pitch_px: u32) -> Result<Intel, &'static str> {
    let id = sex_pdx::device_identity(df::INTEL_SLOT).map_err(|_| "no_lease")?;
    if !sex_gpu_intel::supported(id.vendor, id.product) { return Err("not_supported"); }
    let regs = sex_pdx::memory_region_full_view(df::INTEL_SLOT, m::QUERY_VIEW | m::READ | m::WRITE).map_err(|_| "no_registers")?;
    let info = sex_pdx::memory_region_info(df::INTEL_SCANOUT_SLOT).map_err(|_| "no_scanout")?;
    if info.region_id != df::INTEL_SCANOUT_REGION_ID { return Err("scanout_region"); }
    let so = sex_pdx::memory_region_full_view(df::INTEL_SCANOUT_SLOT, info.rights).map_err(|_| "no_scanout_view")?;
    let layout = IntelScanout::new(width as u64, height as u64).ok_or("geometry")?;
    if so.length != layout.total || so.dma_address.is_none() { return Err("scanout_size"); }
    let (w, h, stride) = (width as usize, height as usize, layout.stride as usize / 4);
    for buffer in 0..2u64 {
        let base = so.virtual_address + buffer * layout.span;
        for y in 0..h {
            unsafe {
                core::ptr::copy_nonoverlapping((boot_fb + (y * boot_pitch_px as usize * 4) as u64) as *const u32,
                    (base + (y * stride * 4) as u64) as *mut u32, w);
            }
        }
        flush(base, layout.stride * height as u64);
    }
    unsafe { core::ptr::write_bytes((so.virtual_address + layout.cursor) as *mut u8, 0, df::INTEL_CURSOR_BYTES as usize); }
    let mut bar = Bar { va: regs.virtual_address, len: regs.length };
    let buffers = [layout.ggtt(0) as u32, layout.ggtt(1) as u32];
    let chain = Chain::take(&mut bar, width, height, buffers, layout.stride as u32, TAKE_READS).map_err(|r| r.name())?;
    let cursor = Cursor::new(chain.pipe, 64, layout.ggtt(2) as u32);
    sex_pdx::serial_record!("[display.intel.takeover] takeover=1 pipe={} width={} height={} stride={} buffers={:#x},{:#x} firmware_surf={:#x} cursor_plane={} source=boot_copy modeset=0",
        (b'A' + chain.pipe as u8) as char, width, height, layout.stride, buffers[0], buffers[1], chain.saved.surf, cursor.is_some() as u8);
    let mut intel = Intel { bar, chain, cursor, cursor_scale: 0, va: so.virtual_address, layout, width: w, height: h, behind: (0, 0), refresh: None };
    intel.refresh = intel.panel_refresh();
    if intel.refresh.is_some() { let _ = intel.set_refresh(0); }
    Ok(intel)
}

/// The eDP panel's EDID timings and the refresh each pipe measured at boot.
struct Panel { timings: [Timing; 12], count: usize, measured_mhz: [u32; 4] }
static mut PANEL: Panel = Panel { timings: [Timing { clock_khz: 0, h: [0; 4], v: [0; 4], flags: 0 }; 12], count: 0, measured_mhz: [0; 4] };

/// Refresh control on the taken-over pipe: firmware's mode and watermarks,
/// and the mode running now.
#[derive(Clone, Copy)]
pub struct Refresh { boot: refresh::Boot, running: Timing, psr: bool }

/// Fail-safe check after a switch: the pipe still counts frames at the new
/// rate (within 3 %) and raised no FIFO underrun.
const DE_PIPE_ISR: u32 = 0x44400;
const PIPE_FIFO_UNDERRUN: u32 = 1 << 31;

impl Intel {
    fn buffer(&self, index: usize) -> u64 { self.va + index as u64 * self.layout.span }
    /// Pixels per row of the scanout buffers.
    pub fn pitch(&self) -> usize { self.layout.stride as usize / 4 }
    pub fn front_address(&self) -> u64 { self.buffer(self.chain.front) }

    /// The buffer the next publication writes, brought up to date with the
    /// front where the last flip changed it. Waits (bounded) for that flip to
    /// latch, which also holds the desktop to one frame per refresh.
    pub fn back(&mut self) -> Result<u64, &'static str> {
        // Sleep a tick at a time instead of spinning while the engine scans.
        let mut back = Err("flip_never_latched");
        for _ in 0..LATCH_TICKS {
            if let Ok(b) = self.chain.back(&mut self.bar, LATCH_READS) { back = Ok(b); break; }
            let _ = sex_pdx::sys_wait_self_ticks(1);
        }
        let back = back?;
        let (first, end) = self.behind;
        if end > first {
            let row = self.layout.stride;
            let (from, to) = (self.buffer(1 - back) + first as u64 * row, self.buffer(back) + first as u64 * row);
            // The copy engine moves the rows (stage G2); the CPU only drops
            // its stale cached copies of them. CPU copy when there is none.
            if !self.gpu_rows(back, first, end) {
                unsafe { core::ptr::copy_nonoverlapping(from as *const u8, to as *mut u8, ((end - first) as u64 * row) as usize); }
            }
            flush(to, (end - first) as u64 * row);
            self.behind = (0, 0);
        }
        Ok(self.buffer(back))
    }

    /// Copy rows `first..end` of the front buffer into buffer `back` on the
    /// copy engine and wait for it. False (CPU copies) without a started
    /// engine; a failed or slow job stops GPU use for good, with a receipt.
    fn gpu_rows(&mut self, back: usize, first: usize, end: usize) -> bool {
        let slot = unsafe { &mut *core::ptr::addr_of_mut!(BLITTER) };
        let Some((b, mem, bar)) = slot.as_mut() else { return false };
        let surf = |i: usize| Surface { gpu: self.layout.ggtt(i as u64), pitch: self.layout.stride as u32, width: self.width as u32, height: self.height as u32 };
        let c0 = crate::decor::cycles_now();
        let job = b.copy(&surf(back), 0, first as u32, &surf(1 - back), 0, first as u32, self.width as u32, (end - first) as u32)
            .and_then(|_| b.submit(bar, mem));
        let done = job.ok().and_then(|s| wait_fence(b, mem, s, 50));
        let Some(cycles) = done else {
            gpu_failed(b, bar, mem, "frame_rows");
            *slot = None;
            return false;
        };
        let n = b.submitted;
        if n <= 4 || n % 1024 == 0 {
            sex_pdx::serial_record!("[display.intel.gpu.rows] job={} rows={}..{} cycles={}", n, first, end, cycles.max(crate::decor::cycles_now().wrapping_sub(c0)));
        }
        true
    }

    /// Rows `first..end` of the back buffer are drawn: make them visible to
    /// the engine and flip at the next vblank.
    pub fn present(&mut self, first: usize, end: usize) -> Result<(), &'static str> {
        let back = 1 - self.chain.front;
        let end = end.min(self.height);
        if end > first {
            flush(self.buffer(back) + first as u64 * self.layout.stride, (end - first) as u64 * self.layout.stride);
        }
        self.chain.flip(&mut self.bar).map_err(|_| "flip")?;
        self.behind = (first, end);
        let n = self.chain.flips;
        if n <= 4 || n % 256 == 0 {
            sex_pdx::serial_record!("[display.intel.flip] sequence={} rows={}..{} buffer={} vblank_waits={} frame={}",
                n, first, end, back, self.chain.waits, sex_gpu_intel::plane::frame_count(&mut self.bar, self.chain.pipe));
        }
        Ok(())
    }

    /// Hardware cursor: draw the arrow once per scale into the cursor image,
    /// then every move is two register writes and no pixels.
    pub fn cursor(&mut self, x: usize, y: usize, scale: usize, bitmap: &[u8; 16], color: u32) -> bool {
        let Some(cur) = self.cursor.as_mut() else { return false };
        if scale == 0 || scale * 16 > 64 { return false; }
        if scale != self.cursor_scale {
            let image = (self.va + self.layout.cursor) as *mut u32;
            for row in 0..64 {
                for col in 0..64 {
                    let on = row < 16 * scale && col < 8 * scale && bitmap[row / scale] & (0x80 >> (col / scale)) != 0;
                    unsafe { image.add(row * 64 + col).write_volatile(if on { 0xff00_0000 | color } else { 0 }); }
                }
            }
            flush(self.va + self.layout.cursor, 64 * 64 * 4);
            self.cursor_scale = scale;
        }
        let (x, y) = (x.min(self.width) as i32, y.min(self.height) as i32);
        let first = !cur.shown;
        if cur.show(&mut self.bar, x, y).is_err() { return false; }
        if first { sex_pdx::serial_record!("[display.intel.cursor] plane=1 size=64 scale={} x={} y={}", scale, x, y); }
        true
    }

    pub fn hide_cursor(&mut self) {
        if let Some(cur) = self.cursor.as_mut() { cur.hide(&mut self.bar); }
    }

    /// What firmware runs on the taken pipe, matched to the panel's EDID
    /// timing with the same raster and the nearest refresh to the measured one.
    fn panel_refresh(&mut self) -> Option<Refresh> {
        let p = self.chain.pipe;
        let r = readout::read_pipe(&mut self.bar, p);
        let panel = unsafe { &*core::ptr::addr_of!(PANEL) };
        let measured = *panel.measured_mhz.get(p as usize)?;
        // Sync polarity barely matters on DP (the sink reads it from the MSA)
        // and firmware may not mirror the EDID's, so match on counts here;
        // alternatives must then share the EDID mode's own polarity.
        let running = panel.timings[..panel.count].iter().filter(|t| t.h == r.h && t.v == r.v)
            .min_by_key(|t| t.refresh_mhz().abs_diff(measured)).copied();
        let alts = running.map_or(0, |run| panel.timings[..panel.count].iter().filter(|t| t.same_raster(&run)).count());
        sex_pdx::serial_record!("[display.intel.refresh.boot] pipe={} measured_mhz={} edid_match={} same_raster_modes={} psr={}",
            (b'A' + p as u8) as char, measured, running.map_or(0, |t| t.refresh_mhz()), alts, r.psr as u8);
        let running = running?;
        // Only trust the match when the measurement agrees within 3 %.
        if running.refresh_mhz().abs_diff(measured) * 100 > running.refresh_mhz() * 3 { return None; }
        let boot = refresh::Boot::read(&mut self.bar, p, running.clock_khz, r.plane.width.max(self.width as u32));
        Some(Refresh { boot, running, psr: r.psr })
    }

    /// Refresh rates the panel offers without a modeset, millihertz.
    pub fn refresh_rates(&self, out: &mut [u32]) -> usize {
        let Some(rf) = self.refresh else { return 0 };
        let panel = unsafe { &*core::ptr::addr_of!(PANEL) };
        let mut n = 0;
        for t in panel.timings[..panel.count].iter().filter(|t| t.same_raster(&rf.running)) {
            if n < out.len() { out[n] = t.refresh_mhz(); n += 1; }
        }
        n
    }

    /// Switch the panel to the same-raster mode nearest `mhz` (0 = fastest).
    /// The pipe, link and picture stay up; on any sign of trouble the boot
    /// M/N and watermarks come back. Returns the refresh now running.
    pub fn set_refresh(&mut self, mhz: u32) -> Result<u32, &'static str> {
        let Some(rf) = self.refresh else { return Err("no_refresh_control") };
        let panel = unsafe { &*core::ptr::addr_of!(PANEL) };
        // Every mode at the panel's own resolution: same raster ones switch
        // seamlessly, the others need a modeset (same size, so the desktop
        // and its buffers stay as they are).
        let same = panel.timings[..panel.count].iter().filter(|t| t.h[0] == rf.running.h[0] && t.v[0] == rf.running.v[0]);
        let target = if mhz == 0 { same.max_by_key(|t| t.refresh_mhz()) } else { same.min_by_key(|t| t.refresh_mhz().abs_diff(mhz)) };
        let Some(target) = target.copied() else { return Err("no_mode") };
        if target == rf.running || target.refresh_mhz() == rf.running.refresh_mhz() { return Ok(target.refresh_mhz()); }
        // PSR1 may have the main link off while the panel self-refreshes; a
        // stream-rate change belongs with PSR's own exit, which stage 3 owns.
        if rf.psr { return self.refuse(&rf.running, &target, "psr_active"); }
        if target.same_raster(&rf.running) { self.seamless(rf, target) } else { self.retime(rf, target) }
    }

    /// Same raster: new M/N (and deeper watermarks first when faster).
    fn seamless(&mut self, mut rf: Refresh, target: Timing) -> Result<u32, &'static str> {
        let p = self.chain.pipe;
        let plan = match refresh::plan(&mut self.bar, p, &rf.running, &target, &rf.boot) {
            Ok(plan) => plan,
            Err(e) => return self.refuse(&rf.running, &target, e.name()),
        };
        // Let the underrun event latch in IIR (IMR unmasked; IER stays as it
        // is, so nothing interrupts), clear it, switch, then look.
        let (imr, iir) = (DE_PIPE_ISR + p * 0x10 + 4, DE_PIPE_ISR + p * 0x10 + 8);
        let mask = self.bar.read(imr);
        self.bar.write(imr, mask & !PIPE_FIFO_UNDERRUN);
        self.bar.write(iir, PIPE_FIFO_UNDERRUN);
        if let Err(e) = refresh::apply(&mut self.bar, &plan, TAKE_READS) {
            self.bar.write(imr, mask);
            return self.refuse(&rf.running, &target, e.name());
        }
        let measured = measure_refresh(&mut self.bar, p);
        let underrun = self.bar.read(iir) & PIPE_FIFO_UNDERRUN != 0;
        self.bar.write(iir, PIPE_FIFO_UNDERRUN);
        self.bar.write(imr, mask);
        let ok = !underrun && measured.abs_diff(target.refresh_mhz()) * 100 <= target.refresh_mhz() * 3;
        sex_pdx::serial_record!("[display.intel.refresh] pipe={} from_mhz={} to_mhz={} measured_mhz={} watermarks={} data_m={:#x} underrun={} ok={} modeset=0",
            (b'A' + p as u8) as char, rf.running.refresh_mhz(), target.refresh_mhz(), measured, plan.wm.is_some() as u8, plan.after.data_m, underrun as u8, ok as u8);
        if !ok {
            // Back to exactly what firmware programmed.
            let _ = refresh::write(&mut self.bar, p, &plan.before, rf.running.v[0] as u32, TAKE_READS);
            if plan.wm.is_some() {
                watermarks::write(&mut self.bar, p, watermarks::Which::Plane(1), &rf.boot.primary);
                watermarks::write(&mut self.bar, p, watermarks::Which::Cursor, &rf.boot.cursor);
            }
            sex_pdx::serial_record!("[display.intel.refresh.revert] pipe={} back_mhz={}", (b'A' + p as u8) as char, rf.running.refresh_mhz());
            return Err(if underrun { "fifo_underrun" } else { "refresh_mismatch" });
        }
        rf.running = target;
        self.refresh = Some(rf);
        Ok(target.refresh_mhz())
    }

    /// The link firmware trained on the panel's port: rate from its PLL,
    /// lanes from the DDI buffer, which PLL.
    fn boot_link(&mut self, port: u32) -> Option<(modeset::Link, u32)> {
        let pll = dpll::port_pll(&mut self.bar, port)?;
        let rate = dpll::port_link_khz(&mut self.bar, port)?;
        let lanes = match (self.bar.read(regs::ddi_buf_ctl(port)) & modeset::BUF_PORT_WIDTH_MASK) >> 1 { 0 => 1, 1 => 2, _ => 4 };
        // Snap to the standard rate the PLL is near (DCO rounding).
        let rate = dpll::DP_RATES.iter().copied().find(|r| r.abs_diff(rate) * 200 < *r).unwrap_or(rate);
        Some((modeset::Link { rate_khz: rate, lanes }, pll))
    }

    /// Different raster at the same size: a full modeset of the panel's
    /// pipe, keeping panel power and Display's buffers. Checked by the sink's
    /// own lane status, the measured refresh and the underrun bit; any
    /// failure relights firmware's mode the same way.
    fn retime(&mut self, mut rf: Refresh, target: Timing) -> Result<u32, &'static str> {
        let p = self.chain.pipe;
        let r = readout::read_pipe(&mut self.bar, p);
        let Some(port) = r.port else { return self.refuse(&rf.running, &target, "no_port") };
        let Some((boot_link, pll)) = self.boot_link(port) else { return self.refuse(&rf.running, &target, "boot_link_unknown") };
        let mut caps = [0u8; 4];
        if aux::dpcd_read(&mut self.bar, port, 0, &mut caps).is_err() { return self.refuse(&rf.running, &target, "dpcd"); }
        let (max_rate, max_lanes) = (caps[1] as u32 * 27_000, (caps[2] & 0x1f).clamp(1, 4));
        let (tps3, tps4) = (caps[2] & 0x40 != 0, caps[3] & 0x80 != 0);
        // eDP 1.4 panels may list their rates instead (DPCD 0x010, 200 kHz units).
        // Candidate rates with the DPCD index each one has in the panel's
        // own table (eDP 1.4 LINK_RATE_SET must name that index, not a
        // position after filtering).
        let mut rates = [0u32; 8];
        let mut index = [0u8; 8];
        let mut table = [0u8; 16];
        let mut n = 0;
        let edp_table = max_rate == 0 && aux::dpcd_read(&mut self.bar, port, 0x010, &mut table).is_ok();
        if edp_table {
            for (i, c) in table.chunks(2).enumerate() {
                let v = u16::from_le_bytes([c[0], c[1]]) as u32 * 20;
                // Only rates the combo PLL table can make.
                if v != 0 && n < 8 && dpll::DP_RATES.contains(&v) { rates[n] = v; index[n] = i as u8; n += 1; }
            }
        } else {
            for &rt in &[162_000u32, 270_000, 540_000, 810_000] { if rt <= max_rate && n < 8 { rates[n] = rt; n += 1; } }
        }
        let index_of = |rate: u32| -> Option<u8> { if edp_table { rates[..n].iter().position(|&x| x == rate).map(|i| index[i]) } else { None } };
        let link = match modeset::choose_link(target.clock_khz, modeset::BPP_8BPC, &rates[..n], max_lanes, boot_link.lanes) {
            Some(l) => l,
            None => return self.refuse(&rf.running, &target, "link_bandwidth"),
        };
        if target.clock_khz > 2 * refresh::cdclk_khz(&mut self.bar) { return self.refuse(&rf.running, &target, "cdclk"); }
        let rate_index = index_of(link.rate_khz);
        if edp_table && rate_index.is_none() { return self.refuse(&rf.running, &target, "rate_index"); }
        // Watermarks for the new rate from memory latency (pcode).
        let Ok(lat) = sex_gpu_intel::pcode::wm_latency(&mut self.bar, TAKE_READS) else { return self.refuse(&rf.running, &target, "pcode") };
        let sagv = sex_gpu_intel::pcode::sagv_block_us(&mut self.bar, TAKE_READS);
        let w = self.width as u32;
        let primary = watermarks::compute(&lat, sagv, target.clock_khz, target.h[3] as u32, w, 4, rf.boot.primary.ddb_blocks());
        let cursor = watermarks::compute(&lat, sagv, target.clock_khz, target.h[3] as u32, 64, 4, rf.boot.cursor.ddb_blocks());
        let (Some(primary), Some(cursor)) = (primary, cursor) else { return self.refuse(&rf.running, &target, "watermarks") };
        let plan = modeset::Plan { pipe: p, port, pll, timing: target, link, edp: true, tps3, tps4, rate_index };
        let before_primary = watermarks::read(&mut self.bar, p, watermarks::Which::Plane(1)).levels;
        let before_cursor = watermarks::read(&mut self.bar, p, watermarks::Which::Cursor).levels;
        sex_pdx::serial_record!("[display.intel.modeset.plan] pipe={} port={} from_mhz={} to_mhz={} clock_khz={} link_khz={} lanes={} boot_link_khz={} boot_lanes={} tps3={} tps4={} rate_index={} wm_latency_us={:?} sagv_us={}",
            (b'A' + p as u8) as char, regs::port_name(port), rf.running.refresh_mhz(), target.refresh_mhz(), target.clock_khz, link.rate_khz, link.lanes,
            boot_link.rate_khz, boot_link.lanes, tps3 as u8, tps4 as u8, rate_index.map_or(-1, |i| i as i32), lat, sagv);
        match self.relight(&plan, &primary, &cursor) {
            Ok(measured) => {
                sex_pdx::serial_record!("[display.intel.refresh] pipe={} from_mhz={} to_mhz={} measured_mhz={} modeset=1 ok=1", (b'A' + p as u8) as char, rf.running.refresh_mhz(), target.refresh_mhz(), measured);
                rf.running = target;
                self.refresh = Some(rf);
                Ok(target.refresh_mhz())
            }
            Err(why) => {
                sex_pdx::serial_record!("[display.intel.refresh] pipe={} from_mhz={} to_mhz={} modeset=1 ok=0 reason={}", (b'A' + p as u8) as char, rf.running.refresh_mhz(), target.refresh_mhz(), why);
                // Back to the mode that was running, with the watermarks it
                // was running with (deeper than firmware's after a faster switch).
                let back = modeset::Plan { timing: rf.running, link: boot_link, rate_index: index_of(boot_link.rate_khz), ..plan };
                let restored = self.relight(&back, &before_primary, &before_cursor);
                sex_pdx::serial_record!("[display.intel.refresh.revert] pipe={} back_mhz={} modeset=1 ok={} reason={}", (b'A' + p as u8) as char, rf.running.refresh_mhz(), restored.is_ok() as u8, restored.err().unwrap_or("none"));
                Err(why)
            }
        }
    }

    /// Off, on with `plan`, our plane and cursor back, then check it.
    fn relight(&mut self, plan: &modeset::Plan, primary: &[u32; 8], cursor: &[u32; 8]) -> Result<u32, &'static str> {
        let p = plan.pipe;
        let (imr, iir) = (DE_PIPE_ISR + p * 0x10 + 4, DE_PIPE_ISR + p * 0x10 + 8);
        let mask = self.bar.read(imr);
        modeset::disable(&mut self.bar, p, plan.port, Some(plan.pll), true, TAKE_READS).map_err(|_| "disable")?;
        let bar = &mut self.bar;
        let trained = modeset::enable(bar, plan, TAKE_READS, delay_us);
        let trained = match trained { Ok(t) => t, Err(step) => return Err(step.name()) };
        // Watermarks, then the primary plane on Display's front buffer (SURF
        // last arms both), then the cursor where it was.
        let mut wm = watermarks::read(&mut self.bar, p, watermarks::Which::Plane(1));
        wm.levels = *primary;
        watermarks::write(&mut self.bar, p, watermarks::Which::Plane(1), &wm);
        let mut cw = watermarks::read(&mut self.bar, p, watermarks::Which::Cursor);
        cw.levels = *cursor;
        watermarks::write(&mut self.bar, p, watermarks::Which::Cursor, &cw);
        let s = sex_gpu_intel::plane::Surface { ggtt: self.chain.buffers[self.chain.front], stride_bytes: self.chain.stride_bytes, width: self.chain.width, height: self.chain.height };
        sex_gpu_intel::plane::set_primary(&mut self.bar, p, &s, 0, 0).map_err(|_| "plane")?;
        if let Some(cur) = self.cursor { if cur.shown { let base = self.bar.read(regs::cursor(p, regs::CUR_BASE)); self.bar.write(regs::cursor(p, regs::CUR_BASE), base); } }
        self.chain.pending = true;
        self.bar.write(imr, mask & !PIPE_FIFO_UNDERRUN);
        self.bar.write(iir, PIPE_FIFO_UNDERRUN);
        let measured = measure_refresh(&mut self.bar, p);
        let underrun = self.bar.read(iir) & PIPE_FIFO_UNDERRUN != 0;
        self.bar.write(iir, PIPE_FIFO_UNDERRUN);
        self.bar.write(imr, mask);
        // The sink's own view: every lane locked and aligned.
        let mut st = [0u8; 3];
        let lanes_ok = aux::dpcd_read(&mut self.bar, plan.port, 0x202, &mut st).is_ok() && {
            let n = plan.link.lanes as usize;
            (0..n).all(|ln| (st[ln / 2] >> ((ln % 2) * 4)) & 7 == 7) && st[2] & 1 != 0
        };
        sex_pdx::serial_record!("[display.intel.modeset] pipe={} port={} link_khz={} lanes={} swing={} pre={} cr_tries={} eq_tries={} measured_mhz={} sink_locked={} underrun={}",
            (b'A' + p as u8) as char, regs::port_name(plan.port), plan.link.rate_khz, plan.link.lanes, trained.levels[0].0, trained.levels[0].1,
            trained.cr_tries, trained.eq_tries, measured, lanes_ok as u8, underrun as u8);
        if !lanes_ok { return Err("sink_not_locked"); }
        if underrun { return Err("fifo_underrun"); }
        let want = plan.timing.refresh_mhz();
        if measured.abs_diff(want) * 100 > want * 3 { return Err("refresh_mismatch"); }
        Ok(measured)
    }

    fn refuse(&self, from: &Timing, to: &Timing, why: &'static str) -> Result<u32, &'static str> {
        sex_pdx::serial_record!("[display.intel.refresh] pipe={} from_mhz={} to_mhz={} ok=0 reason={}",
            (b'A' + self.chain.pipe as u8) as char, from.refresh_mhz(), to.refresh_mhz(), why);
        Err(why)
    }

    /// Give the panel back to the firmware framebuffer.
    pub fn release(&mut self, reason: &str) {
        self.chain.release(&mut self.bar);
        sex_pdx::serial_record!("[display.intel.fallback] reason={} flips={} firmware_surf={:#x}", reason, self.chain.flips, self.chain.saved.surf);
    }
}

/// Backlight as it was before the machine slept.
/// One brightness step on the eDP panel's PWM: 10 % (5 % below 10 %), never below 5 %.
/// None when no Intel display engine is leased or firmware left the PWM off.
pub fn backlight_step(up: bool) -> Option<u32> {
    let id = sex_pdx::device_identity(df::INTEL_SLOT).ok()?;
    if !sex_gpu_intel::supported(id.vendor, id.product) { return None; }
    let view = sex_pdx::memory_region_full_view(df::INTEL_SLOT, m::QUERY_VIEW | m::READ | m::WRITE).ok()?;
    let mut bar = Bar { va: view.virtual_address, len: view.length };
    let now = backlight::read(&mut bar);
    let cur = now.percent();
    let step = if cur <= 10 && !up || cur < 10 && up { 5 } else { 10 };
    let next = if up { (cur + step).min(100) } else { cur.saturating_sub(step).max(5) };
    let set = backlight::set_percent(&mut bar, next);
    sex_pdx::serial_record!("[display.intel.backlight.step] up={} from={} to={} enabled={} period={} ok={}",
        up as u8, cur, next, now.enabled as u8, now.period, set.is_some() as u8);
    set.map(|b| b.percent())
}

static mut BEFORE_SLEEP: Option<backlight::Backlight> = None;

/// The machine is going to sleep (true) or woke: the eDP panel's backlight goes off
/// and the panel to DPCD D3 (eDP 1.4 SET_POWER, 0x600), and back. False when no
/// Intel display engine was leased.
pub fn device_sleep(asleep: bool) -> bool {
    let Ok(id) = sex_pdx::device_identity(df::INTEL_SLOT) else { return false };
    if !sex_gpu_intel::supported(id.vendor, id.product) { return false; }
    let Ok(view) = sex_pdx::memory_region_full_view(df::INTEL_SLOT, m::QUERY_VIEW | m::READ | m::WRITE) else { return false };
    let mut bar = Bar { va: view.virtual_address, len: view.length };
    let edp = (0..regs::PIPES).map(|p| readout::read_pipe(&mut bar, p))
        .any(|r| r.enabled && r.port == Some(0) && r.mode_select == regs::FUNC_MODE_DP_SST);
    let saved = unsafe { &mut *core::ptr::addr_of_mut!(BEFORE_SLEEP) };
    let mut lit = saved.is_some();
    let panel = if asleep {
        *saved = backlight::sleep(&mut bar);
        lit = saved.is_some();
        edp && aux::dpcd_write(&mut bar, 0, 0x600, &[2]).is_ok()
    } else {
        // The sink needs up to 1 ms to wake; the AUX layer retries a deferring sink.
        let ok = edp && aux::dpcd_write(&mut bar, 0, 0x600, &[1]).is_ok();
        if let Some(b) = saved.take() { backlight::wake(&mut bar, b); }
        ok
    };
    sex_pdx::serial_record!("[display.intel.sleep] asleep={} edp={} panel_power={} backlight={}",
        asleep as u8, edp as u8, panel as u8, lit as u8);
    true
}

// ---- GPU acceleration: the copy engine (BCS0), stage G1 ----

use sex_gpu_intel::blit::{self, Blitter, Surface};

/// The scanout region as the copy engine's memory: CPU writes are flushed
/// to RAM before the GPU reads them, and GPU writes are read past the cache.
struct RegionMem { va: u64, len: u64 }
impl blit::Memory for RegionMem {
    fn write(&mut self, off: u64, v: u32) { if off + 4 <= self.len { unsafe { ((self.va + off) as *mut u32).write_volatile(v) } } }
    fn read(&mut self, off: u64) -> u32 { if off + 4 > self.len { return 0; } unsafe { ((self.va + off) as *const u32).read_volatile() } }
    fn flush(&mut self, off: u64, bytes: u64) { flush(self.va + off, bytes.min(self.len.saturating_sub(off))) }
    fn invalidate(&mut self, off: u64, bytes: u64) { flush(self.va + off, bytes.min(self.len.saturating_sub(off))) }
}

/// The started copy engine, kept for Display's frame work (stage G2).
static mut BLITTER: Option<(Blitter, RegionMem, Bar)> = None;

/// Wait for fence `seqno`, at most `ticks` ms; TSC cycles spent, or None.
fn wait_fence(b: &Blitter, mem: &mut RegionMem, seqno: u32, ticks: u64) -> Option<u64> {
    let (c0, t0) = (crate::decor::cycles_now(), sex_pdx::get_ticks());
    loop {
        if b.wait(mem, seqno, 4096).is_ok() { return Some(crate::decor::cycles_now().wrapping_sub(c0)); }
        if sex_pdx::get_ticks() > t0 + ticks { return None; }
    }
}

fn gpu_failed(b: &Blitter, bar: &mut Bar, mem: &mut RegionMem, step: &str) {
    let s = b.status(bar, mem);
    sex_pdx::serial_record!("[display.intel.gpu] step={} ok=0 head={:#x} tail={:#x} acthd={:#x} execlist={:#x} eir={:#x} esr={:#x} fault={:#x} csb_write={} seqno={} want={}",
        step, s.head, s.tail, s.acthd, s.execlist, s.eir, s.esr, s.fault, s.csb_write, s.seqno, b.submitted);
    for i in 0..12 { let e = b.csb(mem, i); if e != u64::MAX { sex_pdx::serial_record!("[display.intel.gpu.csb] index={} entry={:#018x}", i, e); } }
}

/// Start the copy engine and prove it before anything is on screen: fill
/// frame 0, copy it to frame 1, check pixels, and time both against the CPU.
/// Only the two scanout frames are touched, before the takeover copies the
/// boot picture into them, so a failure costs nothing visible.
pub fn gpu_selftest(width: u32, height: u32) -> bool {
    let Ok(view) = sex_pdx::memory_region_full_view(df::INTEL_SLOT, m::QUERY_VIEW | m::READ | m::WRITE) else { return false };
    let Ok(info) = sex_pdx::memory_region_info(df::INTEL_SCANOUT_SLOT) else { return false };
    if info.region_id != df::INTEL_SCANOUT_REGION_ID { return false; }
    let Ok(so) = sex_pdx::memory_region_full_view(df::INTEL_SCANOUT_SLOT, info.rights) else { return false };
    let Some(layout) = IntelScanout::new(width as u64, height as u64) else { return false };
    let Some(dma) = so.dma_address.filter(|_| so.length == layout.total) else {
        sex_pdx::serial_record!("[display.intel.gpu] step=region ok=0 bytes={} want={}", so.length, layout.total);
        return false;
    };
    let ggtt = df::INTEL_GGTT_WINDOW;
    let Some(area) = blit::Area::new(ggtt, layout.total, layout.engine, layout.engine_bytes) else {
        sex_pdx::serial_record!("[display.intel.gpu] step=area ok=0 engine={:#x} bytes={}", layout.engine, layout.engine_bytes);
        return false;
    };
    let mut bar = Bar { va: view.virtual_address, len: view.length };
    let mut mem = RegionMem { va: so.virtual_address, len: so.length };
    let c0 = crate::decor::cycles_now();
    let mut b = match Blitter::start(&mut bar, &mut mem, ggtt, dma, area, 200_000) {
        Ok(b) => b,
        Err(e) => {
            sex_pdx::serial_record!("[display.intel.gpu] step=start ok=0 error={:?} registers={:#x} forcewake_ack={:#x}", e, view.length, bar.read(blit::FORCEWAKE_ACK_GT));
            return false;
        }
    };
    let start_cycles = crate::decor::cycles_now().wrapping_sub(c0);
    let surf = |i: u64| Surface { gpu: layout.ggtt(i), pitch: layout.stride as u32, width, height };
    let (w, h, pitch) = (width as u64, height as u64, layout.stride);
    let px = |mem: &mut RegionMem, f: u64, x: u64, y: u64| { let o = f * layout.span + y * pitch + x * 4; blit::Memory::invalidate(mem, o, 4); blit::Memory::read(mem, o) };
    // 1. Fill all of frame 0.
    let color = 0x00c0_ffee;
    let fenced = b.fill(&surf(0), 0, 0, width, height, color).and_then(|_| b.submit(&mut bar, &mut mem));
    let Ok(s1) = fenced else { gpu_failed(&b, &mut bar, &mut mem, "fill_submit"); return false };
    let Some(fill_cycles) = wait_fence(&b, &mut mem, s1, 500) else { gpu_failed(&b, &mut bar, &mut mem, "fill"); return false };
    let fill_ok = [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1), (w / 2, h / 2)].iter().all(|&(x, y)| px(&mut mem, 0, x, y) == color);
    // 2. A pattern in frame 0, copied by the GPU to frame 1.
    for y in 0..h { for x in (0..w).step_by(97) { blit::Memory::write(&mut mem, y * pitch + x * 4, (y << 16 | x) as u32 ^ 0x5a5a_5a5a); } }
    flush(so.virtual_address, layout.span);
    let fenced = b.copy(&surf(1), 0, 0, &surf(0), 0, 0, width, height).and_then(|_| b.submit(&mut bar, &mut mem));
    let Ok(s2) = fenced else { gpu_failed(&b, &mut bar, &mut mem, "copy_submit"); return false };
    let Some(copy_cycles) = wait_fence(&b, &mut mem, s2, 500) else { gpu_failed(&b, &mut bar, &mut mem, "copy"); return false };
    let copy_ok = (0..h).step_by(53).all(|y| (0..w).step_by(97).all(|x| px(&mut mem, 1, x, y) == (y << 16 | x) as u32 ^ 0x5a5a_5a5a))
        && px(&mut mem, 1, 1, 0) == color;
    // 3. The same frame copy on the CPU, made visible the way present() does.
    let c1 = crate::decor::cycles_now();
    unsafe { core::ptr::copy_nonoverlapping((so.virtual_address + layout.span) as *const u8, so.virtual_address as *mut u8, (pitch * h) as usize); }
    flush(so.virtual_address, pitch * h);
    let cpu_cycles = crate::decor::cycles_now().wrapping_sub(c1);
    let st = b.status(&mut bar, &mut mem);
    sex_pdx::serial_record!("[display.intel.gpu] step=selftest ok={} engine=bcs0 fill_ok={} copy_ok={} bytes={} start_cycles={} fill_cycles={} gpu_copy_cycles={} cpu_copy_cycles={} execlist={:#x} csb_write={} esr={:#x} fault={:#x}",
        (fill_ok && copy_ok) as u8, fill_ok as u8, copy_ok as u8, pitch * h, start_cycles, fill_cycles, copy_cycles, cpu_cycles, st.execlist, st.csb_write, st.esr, st.fault);
    if !(fill_ok && copy_ok) { gpu_failed(&b, &mut bar, &mut mem, "verify"); return false; }
    unsafe { *core::ptr::addr_of_mut!(BLITTER) = Some((b, mem, bar)); }
    true
}
