// SPDX-License-Identifier: GPL-3.0-only
//! AMD Radeon display engine (DCN): first boot receipt (slice A2).
//!
//! BOOT leases Display the first `AMD_REGISTERS` bytes of the Radeon's register
//! BAR. This reads what firmware (UEFI GOP) lit, without changing it: the chip,
//! every lit OTG's timing and the HUBP surface feeding it, where VRAM or the
//! APU's carve-out sits in the display's address space, and on an APU the panel's
//! DisplayPort capabilities and EDID over AUX channel 0 (the eDP panel on every
//! Ryzen laptop board in the plan). The receipt is what a Ryzen laptop's first
//! boot reads to plan takeover (A3); the register logic is `sex-gpu-amd`,
//! host-tested against a simulated DCN.

use sex_gpu_amd::{aux, hpd, readout, refresh, vbios, Mmio};

/// The eDP panel's EDID vertical range (Hz), read by the receipt.
static mut PANEL_RANGE: Option<(u8, u8)> = None;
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

/// Print the receipt. Returns false when no known AMD display engine was leased.
pub fn report() -> bool {
    let Ok(id) = sex_pdx::device_identity(df::AMD_SLOT) else { return false };
    let Some(asic) = sex_gpu_amd::identify(id.vendor as u16, id.product as u16) else {
        sex_pdx::serial_record!("[display.amd] device={:04x} known=0 picture=firmware", id.product);
        return false;
    };
    let Ok(view) = sex_pdx::memory_region_full_view(df::AMD_SLOT, m::QUERY_VIEW | m::READ | m::WRITE) else {
        sex_pdx::serial_record!("[display.amd] device={:04x} view=0", id.product);
        return false;
    };
    let mut bar = Bar { va: view.virtual_address, len: view.length };
    sex_pdx::serial_record!("[display.amd.chip] device={:04x} name={} dcn={}.{}.{} apu={} otgs={} pipes={} auxes={} confirmed={}",
        asic.device, asic.name, asic.dcn.0, asic.dcn.1, asic.dcn.2, asic.apu as u8, asic.otgs, asic.pipes, asic.auxes, asic.confirmed as u8);
    let fb = readout::read_aperture(&mut bar, &asic);
    let mut lit = 0;
    let mut heads = [None; 6];
    readout::for_each_head(&mut bar, &asic, |h| {
        lit += 1;
        let o = h.otg;
        let (hh, vv) = (o.h().unwrap_or([0; 4]), o.v().unwrap_or([0; 4]));
        sex_pdx::serial_record!("[display.amd.otg] otg={} h={},{},{},{} v={},{},{},{} flags={:#x} frame={}",
            o.otg, hh[0], hh[1], hh[2], hh[3], vv[0], vv[1], vv[2], vv[3], o.flags, o.frame_count);
        match h.hubp {
            Some(p) => sex_pdx::serial_record!("[display.amd.surface] otg={} pipe={} format={:?} linear={} linear_xrgb={} stride={} at={},{} size={}x{} address={:#x} vram_offset={:#x}",
                o.otg, p.pipe, p.format, p.linear as u8, p.linear_xrgb() as u8, p.stride_bytes(), p.x, p.y, p.width, p.height, p.address,
                fb.vram_offset(p.address).unwrap_or(u64::MAX)),
            None => sex_pdx::serial_record!("[display.amd.surface] otg={} pipe=none", o.otg),
        }
        if (lit as usize) <= heads.len() { heads[lit as usize - 1] = Some((o.otg, o.h.total_minus_1 + 1, o.v.total_minus_1 + 1)); }
    });
    for (otg, ht, vt) in heads.iter().flatten().copied() {
        let d = refresh::read_dto(&mut bar, otg);
        let odm = refresh::odm_segments(&mut bar, otg);
        let khz = d.pixel_khz().map_or(0, |k| k * odm);
        sex_pdx::serial_record!("[display.amd.clock] otg={} dp_dto={} phase={} modulo={} odm={} pixel_khz={} refresh_mhz={}",
            otg, d.enabled as u8, d.phase, d.modulo, odm, khz, refresh::refresh_mhz(khz, ht, vt));
    }
    sex_pdx::serial_record!("[display.amd.aperture] base={:#x} top={:#x} offset={:#x}", fb.base, fb.top, fb.offset);
    if asic.apu {
        match aux::caps(&mut bar, 0) {
            Ok(c) => sex_pdx::serial_record!("[display.amd.dpcd] aux=0 rev={:#x} max_link_khz={} lanes={} psr={:#x} edp_rev={:#x}",
                c.rev, c.max_link_khz, c.max_lanes, c.psr, c.edp_rev),
            Err(e) => sex_pdx::serial_record!("[display.amd.dpcd] aux=0 error={:?}", e),
        }
        let mut edid = [0u8; 256];
        match aux::read_edid(&mut bar, 0, &mut edid) {
            Ok(len) => {
                let (w, h) = sex_pdx::display_boot::edid_size_mm(&edid[..len]).unwrap_or((0, 0));
                let range = refresh::edid_vertical_range(&edid[..len]);
                unsafe { PANEL_RANGE = range; }
                sex_pdx::serial_record!("[display.amd.edid.range] aux=0 vertical_hz={}..{}", range.map_or(0, |r| r.0), range.map_or(0, |r| r.1));
                let id = u16::from_be_bytes([edid[8], edid[9]]);
                let l = |s: u16| (b'A' - 1 + (s & 0x1f) as u8) as char;
                sex_pdx::serial_record!("[display.amd.edid] aux=0 bytes={} vendor={}{}{} product={:#06x} size_mm={}x{} dtd={:02x?}",
                    len, l(id >> 10), l(id >> 5), l(id), u16::from_le_bytes([edid[10], edid[11]]), w, h, &edid[54..72]);
            }
            Err(e) => sex_pdx::serial_record!("[display.amd.edid] aux=0 error={:?}", e),
        }
    }
    wiring(&mut bar);
    sex_pdx::serial_record!("[display.amd] device={:04x} otgs_lit={} registers={} writes={}",
        id.product, lit, view.length, if asic.apu { "aux_hpd_enable" } else { "hpd_enable" });
    true
}

/// The board's connectors from the VBIOS copy BOOT granted (slice A4), what is
/// plugged into each, and a DisplayPort monitor's capabilities and EDID.
struct Wired { paths: [vbios::Path; 8], count: usize, watch: hpd::Watch }
static mut WIRED: Option<Wired> = None;

fn wiring(bar: &mut Bar) {
    let Ok(view) = sex_pdx::memory_region_full_view(df::AMD_VBIOS_SLOT, m::QUERY_VIEW | m::READ) else {
        sex_pdx::serial_record!("[display.amd.vbios] present=0");
        return;
    };
    let image = unsafe { core::slice::from_raw_parts(view.virtual_address as *const u8, view.length as usize) };
    let rom = match vbios::Rom::parse(image) {
        Ok(r) => r,
        Err(e) => { sex_pdx::serial_record!("[display.amd.vbios] present=1 error={:?}", e); return; }
    };
    let mut paths = [vbios::Path::EMPTY; 8];
    let count = match rom.wiring(sex_gpu_amd::regs::SEG2, &mut paths) {
        Ok(n) => n,
        Err(e) => { sex_pdx::serial_record!("[display.amd.vbios] present=1 paths_error={:?}", e); return; }
    };
    sex_pdx::serial_record!("[display.amd.vbios] present=1 bytes={} paths={} lcd_info={}", view.length, count, rom.has_lcd_info() as u8);
    // The command tables a CPU-side modeset runs (Linux sends these to DMUB on DCN 3.5,
    // whose firmware may or may not rely on the ROM's own bytecode): their sizes on
    // the real board say whether the interpreter has code to run.
    let (cmds, data) = rom.master_tables();
    let interp = sex_gpu_amd::atom::Interpreter::new(image, cmds, data);
    use sex_gpu_amd::atom::table as t;
    for idx in [t::DIGX_ENCODER_CONTROL, t::SET_PIXEL_CLOCK, t::ENABLE_DISP_POWER_GATING, t::BLANK_CRTC, t::ENABLE_CRTC,
        t::SELECT_CRTC_SOURCE, t::SET_DCE_CLOCK, t::DIG1_TRANSMITTER_CONTROL, t::PROCESS_AUX_CHANNEL_TRANSACTION] {
        match interp.table(idx) {
            Ok((at, frev, crev)) => {
                let size = image.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
                let (ws, ps) = (image.get(at + 4).copied().unwrap_or(0), image.get(at + 5).copied().unwrap_or(0));
                sex_pdx::serial_record!("[display.amd.vbios.table] index={} rev={}.{} offset={:#x} bytes={} ws={} ps={}", idx, frev, crev, at, size, ws, ps & 0x7F);
            }
            Err(e) => sex_pdx::serial_record!("[display.amd.vbios.table] index={} error={:?}", idx, e),
        }
    }
    let mut blocks = [0u8; 8];
    let mut nb = 0;
    for p in &paths[..count] {
        if let Some(b) = p.hpd { blocks[nb] = b; nb += 1; }
    }
    let watch = hpd::Watch::new(bar, &blocks[..nb]);
    for (i, p) in paths[..count].iter().enumerate() {
        let plugged = p.hpd.map_or(false, |b| watch.level & 1 << b != 0);
        sex_pdx::serial_record!("[display.amd.connector] index={} kind={} object={:#06x} encoder={:#06x} phy={} hpd={} hpd_pin={:#x} aux={} ddc_pin={:#x} panel={} backlight={} usb_c={} plugged={}",
            i, p.connector.name(), p.object, p.encoder, p.transmitter.map_or('-', |t| (b'A' + t) as char),
            p.hpd.map_or(-1, |b| b as i32), p.hpd_pin.unwrap_or(0), p.ddc.map_or(-1, |d| d as i32), p.ddc_pin.unwrap_or(0),
            p.is_panel() as u8, p.backlight as u8, p.usb_c as u8, plugged as u8);
        if plugged && !p.is_panel() { sink(bar, i, p); }
    }
    unsafe { WIRED = Some(Wired { paths, count, watch }); }
}

/// A plugged external DisplayPort sink: its DPCD and EDID over its AUX line.
/// HDMI's EDID needs the DC_I2C engine, which comes with the modeset slice.
fn sink(bar: &mut Bar, index: usize, p: &vbios::Path) {
    let Some(ch) = p.ddc.map(|d| d as u32) else { return };
    if p.connector != vbios::Connector::DisplayPort {
        sex_pdx::serial_record!("[display.amd.sink] index={} kind={} edid=later_dc_i2c", index, p.connector.name());
        return;
    }
    match aux::caps(bar, ch) {
        Ok(c) => sex_pdx::serial_record!("[display.amd.sink] index={} aux={} rev={:#x} max_link_khz={} lanes={}", index, ch, c.rev, c.max_link_khz, c.max_lanes),
        Err(e) => sex_pdx::serial_record!("[display.amd.sink] index={} aux={} error={:?}", index, ch, e),
    }
    let mut edid = [0u8; 256];
    if let Ok(len) = aux::read_edid(bar, ch, &mut edid) {
        let id = u16::from_be_bytes([edid[8], edid[9]]);
        let l = |s: u16| (b'A' - 1 + (s & 0x1f) as u8) as char;
        sex_pdx::serial_record!("[display.amd.sink.edid] index={} bytes={} vendor={}{}{} product={:#06x}", index, len, l(id >> 10), l(id >> 5), l(id), u16::from_le_bytes([edid[10], edid[11]]));
    }
}

/// Called about once a second: report connectors plugged or unplugged since.
pub fn poll_hotplug() {
    let Some(w) = (unsafe { (*core::ptr::addr_of_mut!(WIRED)).as_mut() }) else { return };
    let Ok(view) = sex_pdx::memory_region_full_view(df::AMD_SLOT, m::QUERY_VIEW | m::READ | m::WRITE) else { return };
    let mut bar = Bar { va: view.virtual_address, len: view.length };
    let (on, off) = w.watch.poll(&mut bar);
    if on | off == 0 { return; }
    for i in 0..w.count {
        let p = w.paths[i];
        let Some(b) = p.hpd else { continue };
        if (on | off) & 1 << b == 0 { continue; }
        let plugged = on & 1 << b != 0;
        sex_pdx::serial_record!("[display.amd.hotplug] index={} kind={} plugged={}", i, p.connector.name(), plugged as u8);
        if plugged && !p.is_panel() { sink(&mut bar, i, &p); }
    }
}

use sex_gpu_amd::scanout::{self, Placement};
use sex_gpu_amd::takeover::{Chain, Cursor};
use sex_gpu_amd::Asic;

/// Native takeover (own flipped buffers and cursor plane in the carve-out) on a
/// Ryzen APU. Off until the ASUS TUF A14's first `[display.amd.*]` receipt and
/// `[boot.display.amd_scanout]` line are checked; `report()` always runs.
pub const TAKEOVER: bool = false;

/// Register reads a single wait may spend before sleeping a tick.
const LATCH_READS: u32 = 64;
/// Ticks (1 ms) a flip may take to latch before Display falls back to firmware.
const LATCH_TICKS: u32 = 200;
/// The takeover's own wait spins (once, at boot).
const TAKE_READS: u32 = 400_000;

pub struct Amd {
    bar: Bar,
    asic: Asic,
    chain: Chain,
    cursor: Option<Cursor>,
    cursor_scale: usize,
    va: u64,
    place: Placement,
    height: usize,
    width: usize,
    /// Rows the back buffer lacks: what the last flip changed on the front.
    behind: (usize, usize),
    /// Refresh control: firmware's raster and pixel clock, the total running now.
    rate: Option<Rate>,
}

#[derive(Clone, Copy)]
struct Rate { pixel_khz: u32, htotal: u32, boot_vtotal: u32, vtotal: u32, saved: refresh::Saved }

/// Write back cache lines: DCN reads the carve-out without snooping CPU caches.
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

/// Repoint firmware's head at Display's own two buffers in the carve-out. The
/// boot picture is copied into both first, so the switch shows no change.
pub fn take_over(width: u32, height: u32, boot_fb: u64, boot_pitch_px: u32) -> Result<Amd, &'static str> {
    let id = sex_pdx::device_identity(df::AMD_SLOT).map_err(|_| "no_lease")?;
    let asic = sex_gpu_amd::identify(id.vendor as u16, id.product as u16).ok_or("not_supported")?;
    if !asic.apu { return Err("not_apu"); }
    let regs = sex_pdx::memory_region_full_view(df::AMD_SLOT, m::QUERY_VIEW | m::READ | m::WRITE).map_err(|_| "no_registers")?;
    let info = sex_pdx::memory_region_info(df::AMD_SCANOUT_SLOT).map_err(|_| "no_scanout")?;
    if info.region_id != df::AMD_SCANOUT_REGION_ID { return Err("scanout_region"); }
    let so = sex_pdx::memory_region_full_view(df::AMD_SCANOUT_SLOT, info.rights).map_err(|_| "no_scanout_view")?;
    let physical = so.dma_address.ok_or("scanout_address")?;
    let mut bar = Bar { va: regs.virtual_address, len: regs.length };
    let ap = readout::read_aperture(&mut bar, &asic);
    let pitch = boot_pitch_px as u64 * 4;
    let place = Placement::from_region(&ap, physical, so.length, width as u64, height as u64, pitch).ok_or("placement")?;
    let (w, h, stride) = (width as usize, height as usize, place.stride as usize);
    // Refuse before writing a byte if firmware's surface lies under our frames or cursor.
    let span = place.stride * height as u64;
    sex_gpu_amd::takeover::precheck(&mut bar, &asic, width, height, place.stride as u32,
        &[(place.display_at(0), span), (place.display_at(1), span), (place.display_at(2), scanout::CURSOR_BYTES)]).map_err(|r| r.name())?;
    for buffer in 0..2u64 {
        let base = so.virtual_address + place.offset(buffer);
        for y in 0..h {
            unsafe {
                core::ptr::copy_nonoverlapping((boot_fb + (y * boot_pitch_px as usize * 4) as u64) as *const u32,
                    (base + (y * stride) as u64) as *mut u32, w);
            }
        }
        flush(base, place.stride * height as u64);
    }
    unsafe { core::ptr::write_bytes((so.virtual_address + place.cursor) as *mut u8, 0, scanout::CURSOR_BYTES as usize); }
    flush(so.virtual_address + place.cursor, scanout::CURSOR_BYTES);
    let buffers = [place.display_at(0), place.display_at(1)];
    let chain = Chain::take(&mut bar, &asic, width, height, buffers, place.stride as u32, TAKE_READS).map_err(|r| r.name())?;
    let cursor = Cursor::new(&mut bar, &asic, &chain, 64, place.display_at(2));
    sex_pdx::serial_record!("[display.amd.takeover] takeover=1 otg={} pipes={} width={} height={} stride={} buffers={:#x},{:#x} firmware_surface={:#x} cursor_plane={} source=boot_copy modeset=0",
        chain.otg, chain.pipes.iter().flatten().count(), width, height, place.stride, buffers[0], buffers[1], chain.firmware, cursor.is_some() as u8);
    let mut amd = Amd { bar, asic, chain, cursor, cursor_scale: 0, va: so.virtual_address, place, height: h, width: w, behind: (0, 0), rate: None };
    let o = readout::read_otg(&mut amd.bar, &asic, amd.chain.otg);
    let (htotal, vtotal) = (o.h.total_minus_1 + 1, o.v.total_minus_1 + 1);
    let saved = refresh::save(&mut amd.bar, &asic, amd.chain.otg);
    amd.rate = refresh::stream_pixel_khz(&mut amd.bar, amd.chain.otg)
        .map(|pixel_khz| Rate { pixel_khz, htotal, boot_vtotal: vtotal, vtotal, saved });
    if let Some(r) = amd.rate {
        // Variable refresh needs the panel to ignore the stream's MSA timing.
        let mut cap = [0u8; 1];
        let msa = aux::dpcd_read(&mut amd.bar, 0, refresh::DPCD_DOWN_STREAM_PORT_COUNT, &mut cap).is_ok() && cap[0] & refresh::MSA_TIMING_PAR_IGNORED != 0;
        if msa {
            let mut ds = [0u8; 1];
            if aux::dpcd_read(&mut amd.bar, 0, refresh::DPCD_DOWNSPREAD_CTRL, &mut ds).is_ok() {
                let _ = aux::dpcd_write(&mut amd.bar, 0, refresh::DPCD_DOWNSPREAD_CTRL, &[ds[0] | refresh::MSA_TIMING_PAR_IGNORE_EN]);
            }
        } else { amd.rate = None; }
        sex_pdx::serial_record!("[display.amd.refresh.boot] otg={} pixel_khz={} htotal={} vtotal={} refresh_mhz={} msa_ignore={} range={:?}",
            amd.chain.otg, r.pixel_khz, htotal, vtotal, refresh::refresh_mhz(r.pixel_khz, htotal, vtotal), msa as u8, unsafe { PANEL_RANGE });
    }
    // The panel's fastest rate: firmware's own timing on every panel seen so far.
    if amd.rate.is_some() { let _ = amd.set_refresh(0); }
    Ok(amd)
}

impl Amd {
    fn buffer(&self, index: usize) -> u64 { self.va + self.place.offset(index as u64) }
    /// Pixels per row of the scanout buffers.
    pub fn pitch(&self) -> usize { self.place.stride as usize / 4 }
    pub fn front_address(&self) -> u64 { self.buffer(self.chain.front) }

    /// The buffer the next publication writes, brought up to date with the
    /// front where the last flip changed it. Waits (bounded) for that flip.
    pub fn back(&mut self) -> Result<u64, &'static str> {
        let mut back = Err("flip_never_latched");
        for _ in 0..LATCH_TICKS {
            if let Ok(b) = self.chain.back(&mut self.bar, &self.asic, LATCH_READS) { back = Ok(b); break; }
            let _ = sex_pdx::sys_wait_self_ticks(1);
        }
        let back = back?;
        let (first, end) = self.behind;
        if end > first {
            let row = self.place.stride;
            let (from, to) = (self.buffer(1 - back) + first as u64 * row, self.buffer(back) + first as u64 * row);
            unsafe { core::ptr::copy_nonoverlapping(from as *const u8, to as *mut u8, ((end - first) as u64 * row) as usize); }
            flush(to, (end - first) as u64 * row);
            self.behind = (0, 0);
        }
        Ok(self.buffer(back))
    }

    /// Rows `first..end` of the back buffer are drawn: flush and flip at vsync.
    pub fn present(&mut self, first: usize, end: usize) -> Result<(), &'static str> {
        let back = 1 - self.chain.front;
        let end = end.min(self.height);
        if end > first { flush(self.buffer(back) + first as u64 * self.place.stride, (end - first) as u64 * self.place.stride); }
        self.chain.flip(&mut self.bar, &self.asic).map_err(|_| "flip")?;
        self.behind = (first, end);
        let n = self.chain.flips;
        if n <= 4 || n % 256 == 0 {
            sex_pdx::serial_record!("[display.amd.flip] sequence={} rows={}..{} buffer={} vblank_waits={} frame={}",
                n, first, end, back, self.chain.waits, sex_gpu_amd::plane::frame_count(&mut self.bar, &self.asic, self.chain.otg));
        }
        Ok(())
    }

    /// Hardware cursor: the arrow is drawn into the image once per scale, then
    /// every move is a few register writes.
    pub fn cursor(&mut self, x: usize, y: usize, scale: usize, bitmap: &[u8; 16], color: u32) -> bool {
        let Some(cur) = self.cursor.as_mut() else { return false };
        if scale == 0 || scale * 16 > 64 { return false; }
        if scale != self.cursor_scale {
            let image = (self.va + self.place.cursor) as *mut u32;
            for row in 0..64 {
                for col in 0..64 {
                    let on = row < 16 * scale && col < 8 * scale && bitmap[row / scale] & (0x80 >> (col / scale)) != 0;
                    unsafe { image.add(row * 64 + col).write_volatile(if on { 0xff00_0000 | color } else { 0 }); }
                }
            }
            flush(self.va + self.place.cursor, 64 * 64 * 4);
            self.cursor_scale = scale;
        }
        let (x, y) = (x.min(self.width) as i32, y.min(self.height) as i32);
        let first = !cur.shown;
        cur.show(&mut self.bar, &self.asic, x, y);
        if first { sex_pdx::serial_record!("[display.amd.cursor] pipe={} size=64 scale={} x={} y={}", cur.pipe, scale, x, y); }
        true
    }

    pub fn hide_cursor(&mut self) {
        if let Some(cur) = self.cursor.as_mut() { cur.hide(&mut self.bar, &self.asic); }
    }

    /// Frames counted over about 250 ms, as millihertz.
    fn measure_mhz(&mut self) -> u32 {
        let (f0, t0) = (sex_gpu_amd::plane::frame_count(&mut self.bar, &self.asic, self.chain.otg), sex_pdx::get_ticks());
        let _ = sex_pdx::sys_wait_self_ticks(250);
        let (f1, t1) = (sex_gpu_amd::plane::frame_count(&mut self.bar, &self.asic, self.chain.otg), sex_pdx::get_ticks());
        let frames = f1.wrapping_sub(f0) & sex_gpu_amd::regs::FRAME_COUNT_MASK;
        if t1 <= t0 { 0 } else { (frames as u64 * 1_000_000 / (t1 - t0)) as u32 }
    }

    /// Run the panel at `mhz` (0 = firmware's rate, its fastest) by stretching
    /// the vertical total: same link, same pixel clock, no blank frame. The new
    /// rate is measured; more than 3 % off and the boot total comes back.
    /// Returns the refresh now running, millihertz.
    pub fn set_refresh(&mut self, mhz: u32) -> Result<u32, &'static str> {
        let Some(mut r) = self.rate else { return Err("no_refresh_control") };
        let target = if mhz == 0 { refresh::refresh_mhz(r.pixel_khz, r.htotal, r.boot_vtotal) } else { mhz };
        let vt = refresh::plan(r.pixel_khz, r.htotal, r.boot_vtotal, target, unsafe { PANEL_RANGE }).map_err(|e| e.name())?;
        if vt == r.vtotal { return Ok(refresh::refresh_mhz(r.pixel_khz, r.htotal, vt)); }
        self.vertical_total(&r, vt).map_err(|e| e.name())?;
        let want = refresh::refresh_mhz(r.pixel_khz, r.htotal, vt);
        let got = self.measure_mhz();
        if got.abs_diff(want) as u64 * 100 > want as u64 * 3 {
            let _ = self.vertical_total(&r, r.vtotal);
            sex_pdx::serial_record!("[display.amd.refresh] refused=measured want_mhz={} measured_mhz={} vtotal={} back_to={}", want, got, vt, r.vtotal);
            return Err("measured_off");
        }
        r.vtotal = vt;
        self.rate = Some(r);
        sex_pdx::serial_record!("[display.amd.refresh] mhz={} measured_mhz={} vtotal={} modeset=0", want, got, vt);
        Ok(want)
    }

    /// Run `vt` lines a frame: the boot total is firmware's own state given back,
    /// any other goes through the variable-refresh limits.
    fn vertical_total(&mut self, r: &Rate, vt: u32) -> Result<(), refresh::Refusal> {
        if vt == r.boot_vtotal { refresh::restore(&mut self.bar, &self.asic, self.chain.otg, &r.saved, 400_000) }
        else { refresh::apply(&mut self.bar, &self.asic, self.chain.otg, vt, 400_000) }
    }

    /// Give the panel back to firmware's surface.
    pub fn release(&mut self, reason: &str) {
        if let Some(r) = self.rate { if r.vtotal != r.boot_vtotal { let _ = self.vertical_total(&r, r.boot_vtotal); } }
        self.chain.release(&mut self.bar, &self.asic);
        sex_pdx::serial_record!("[display.amd.fallback] reason={} flips={} firmware_surface={:#x}", reason, self.chain.flips, self.chain.firmware);
    }
}
