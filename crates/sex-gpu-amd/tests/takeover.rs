// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Slice A3 against a simulated Strix Halo (Radeon 8060S, DCN 3.5.1) as GOP
//! leaves it on the ASUS TUF A14: the 2560x1600 eDP panel on OTG 0, one or two
//! HUBPs (ODM combine) scanning a linear XRGB surface at the bottom of a
//! 512 MiB carve-out. Flips latch when the frame counter moves.
use std::collections::HashMap;
use sex_gpu_amd::readout::{read_aperture, read_hubp, FbAperture};
use sex_gpu_amd::regs::*;
use sex_gpu_amd::scanout::{self, Placement};
use sex_gpu_amd::takeover::{self, Chain, Cursor, Refusal};
use sex_gpu_amd::{identify, Asic, Layout, Mmio};

#[derive(Default)]
struct Fake { regs: HashMap<u32, u32>, frames: u32, latch: bool, log: Vec<(u32, u32)> }
impl Fake {
    fn get(&self, off: u32) -> u32 { *self.regs.get(&off).unwrap_or(&0) }
    fn set(&mut self, off: u32, v: u32) { self.regs.insert(off, v); }
}
impl Mmio for Fake {
    fn read(&mut self, off: u32) -> u32 {
        if off == otg(0, otg_late(Layout::Dcn35).frame_count) {
            self.frames += 1;
            // Vsync: every armed flip latches.
            if self.latch {
                for p in 0..4 {
                    let fc = hubp(p, HUBPREQ_FLIP_CONTROL);
                    let v = self.get(fc) & !SURFACE_FLIP_PENDING;
                    self.set(fc, v);
                }
            }
            return self.frames;
        }
        self.get(off)
    }
    fn write(&mut self, off: u32, v: u32) {
        self.log.push((off, v));
        if (0..4).any(|p| off == hubp(p, HUBPREQ_PRIMARY_SURFACE_ADDRESS)) {
            let fc = off - at(HUBPREQ_PRIMARY_SURFACE_ADDRESS) + at(HUBPREQ_FLIP_CONTROL);
            let f = self.get(fc) | SURFACE_FLIP_PENDING;
            self.set(fc, f);
        }
        self.set(off, v);
    }
}

fn halo() -> Asic { identify(0x1002, 0x1586).unwrap() }

const W: u32 = 2560;
const H: u32 = 1600;
const PITCH: u32 = W * 4;
/// Carve-out: display 0x80_0000_0000.., physical 0x8_0000_0000.., 512 MiB.
const DISPLAY_BASE: u64 = 0x80_0000_0000;
const PHYSICAL: u64 = 0x8_0000_0000;
const CARVE: u64 = 512 << 20;

fn aperture(f: &mut Fake, l: Layout) {
    f.set(fb_location_base(l), (DISPLAY_BASE >> 24) as u32);
    f.set(fb_location_top(l), ((DISPLAY_BASE + CARVE) >> 24) as u32 - 1);
    f.set(fb_offset(l), (PHYSICAL >> 24) as u32);
}

fn pipe(f: &mut Fake, p: u32, x: u32, w: u32, address: u64) {
    f.set(hubp(p, HUBP_CNTL), 0 << HUBP_VTG_SEL_SHIFT);
    f.set(hubp(p, HUBP_SURFACE_CONFIG), PIXEL_FORMAT_ARGB8888);
    f.set(hubp(p, HUBP_TILING_CONFIG), SW_MODE_LINEAR);
    f.set(hubp(p, HUBPREQ_SURFACE_PITCH), W - 1);
    f.set(hubp(p, HUBP_PRI_VIEWPORT_START), x);
    f.set(hubp(p, HUBP_PRI_VIEWPORT_DIMENSION), w | H << 16);
    f.set(hubp(p, HUBPREQ_PRIMARY_SURFACE_ADDRESS_HIGH), (address >> 32) as u32);
    f.set(hubp(p, HUBPREQ_PRIMARY_SURFACE_ADDRESS), address as u32);
}

/// GOP's state. `odm`: the mode runs two pipes, each fetching half the width.
fn a14(odm: bool) -> Fake {
    let asic = halo();
    let late = otg_late(asic.layout);
    let mut f = Fake { latch: true, ..Default::default() };
    f.set(otg(0, late.control), OTG_MASTER_EN);
    f.set(otg(0, OTG_H_TOTAL), 2719);
    f.set(otg(0, OTG_H_BLANK_START_END), 2640 | 80 << 16);
    f.set(otg(0, OTG_H_SYNC_A), 32 << 16);
    f.set(otg(0, OTG_V_TOTAL), 1634);
    f.set(otg(0, late.v_blank_start_end), 1632 | 32 << 16);
    f.set(otg(0, late.v_sync_a), 6 << 16);
    for p in 0..4 { f.set(hubp(p, HUBP_CNTL), HUBP_BLANK_EN); }
    if odm { pipe(&mut f, 0, 0, W / 2, DISPLAY_BASE); pipe(&mut f, 1, W / 2, W / 2, DISPLAY_BASE); }
    else { pipe(&mut f, 0, 0, W, DISPLAY_BASE); }
    aperture(&mut f, asic.layout);
    f
}

fn place(f: &mut Fake) -> (FbAperture, Placement) {
    let ap = read_aperture(f, &halo());
    (ap, Placement::new(&ap, 0, W as u64, H as u64, PITCH as u64).unwrap())
}

#[test]
fn strix_halo_is_dcn_3_5_1() {
    let a = halo();
    assert_eq!((a.name, a.dcn, a.layout, a.apu), ("Strix Halo", (3, 5, 1), Layout::Dcn35, true));
}

#[test]
fn cursor_and_dpp_offsets_match_amd_headers() {
    // dcn_3_5_1_offset.h: regCURSOR0_0_CURSOR_CONTROL 0x0678 / CURSOR0_1 0x0754,
    // regCNVC_CUR0_CURSOR0_CONTROL 0x0cf1 / CNVC_CUR1 0x0e5c (DCN 2.1: 0x0ce0 / 0x0e4b), segment 2.
    assert_eq!(hubp(1, CURSOR_CONTROL), (SEG2 + 0x0754) * 4);
    assert_eq!(dpp(1, cnvc_cursor_control(Layout::Dcn35)), (SEG2 + 0x0E5C) * 4);
    assert_eq!(dpp(1, cnvc_cursor_control(Layout::Dcn20)), (SEG2 + 0x0E4B) * 4);
    // OTG1_OTG_H_TOTAL 0x1baa, HUBP1_DCSURF_SURFACE_CONFIG 0x06c1, DCN_VM_FB_OFFSET 0x0477.
    assert_eq!(otg(1, OTG_H_TOTAL), (SEG2 + 0x1BAA) * 4);
    assert_eq!(hubp(1, HUBP_SURFACE_CONFIG), (SEG2 + 0x06C1) * 4);
    assert_eq!(fb_offset(Layout::Dcn35), (SEG2 + 0x0477) * 4);
}

#[test]
fn placement_sits_past_firmware_and_below_the_reserved_top() {
    let mut f = a14(false);
    let (ap, p) = place(&mut f);
    assert_eq!(ap.offset, PHYSICAL);
    assert_eq!(p.stride, PITCH as u64);
    assert_eq!(p.carve_offset, scanout::FLOOR);
    assert_eq!(p.physical, PHYSICAL + scanout::FLOOR);
    assert_eq!(p.display_at(0), DISPLAY_BASE + scanout::FLOOR);
    assert_eq!(p.display_at(1) - p.display_at(0), p.span);
    assert_eq!(p.display_at(2), p.display + 2 * p.span);
    assert!(p.carve_offset + p.total + scanout::TOP_RESERVE <= CARVE);
    assert_eq!(p.span % 4096, 0);
    // Firmware's framebuffer reported higher up pushes the frames past it, 2 MiB aligned.
    let q = Placement::new(&ap, scanout::FLOOR + 5, W as u64, H as u64, PITCH as u64).unwrap();
    assert_eq!(q.carve_offset, scanout::FLOOR + scanout::ALIGN);
    // Display finds the same placement from the region BOOT granted.
    assert_eq!(Placement::from_region(&ap, p.physical, p.total, W as u64, H as u64, PITCH as u64), Some(p));
    assert_eq!(Placement::from_region(&ap, p.physical, p.total + 4096, W as u64, H as u64, PITCH as u64), None);
    // An odd pitch is rounded to DCN's 256-byte unit.
    let r = Placement::new(&ap, 0, 1366, 768, 1366 * 4).unwrap();
    assert_eq!(r.stride, 5632);
}

#[test]
fn placement_refuses_what_it_cannot_map() {
    let mut f = a14(false);
    let (ap, _) = place(&mut f);
    // Firmware never set up DCN's VM aperture.
    assert_eq!(Placement::new(&FbAperture::default(), 0, W as u64, H as u64, PITCH as u64), None);
    // A 128 MiB carve-out has no room above the floor.
    let small = FbAperture { top: ap.base + (128 << 20) - (16 << 20), ..ap };
    assert_eq!(Placement::new(&small, 0, W as u64, H as u64, PITCH as u64), None);
    assert_eq!(Placement::new(&ap, 0, 0, H as u64, PITCH as u64), None);
    assert_eq!(Placement::new(&ap, 0, 9000, H as u64, PITCH as u64), None);
    assert_eq!(scanout::firmware_span(&ap, DISPLAY_BASE + 4096, PITCH as u64, H as u64), Some((4096, 4096 + PITCH as u64 * H as u64)));
    assert_eq!(scanout::firmware_span(&ap, 0x1000, PITCH as u64, H as u64), None);
}

#[test]
fn takeover_flips_at_vsync_and_paces_to_the_panel() {
    let asic = halo();
    let mut f = a14(false);
    let (_, p) = place(&mut f);
    let buffers = [p.display_at(0), p.display_at(1)];
    let mut c = Chain::take(&mut f, &asic, W, H, buffers, PITCH, 100).unwrap();
    assert_eq!((c.otg, c.pipes, c.front, c.firmware), (0, [Some(0), None], 0, DISPLAY_BASE));
    assert_eq!(read_hubp(&mut f, 0).address, buffers[0]);
    // Only surface addresses, flip control and the OTG update lock were written: no timing, no link.
    let touched: Vec<u32> = f.log.iter().map(|(o, _)| *o).collect();
    let (lock, sel) = (otg(0, 0x1B89), otg(0, 0x1B8E));
    assert!(touched.iter().all(|o| [hubp(0, HUBPREQ_FLIP_CONTROL), hubp(0, HUBPREQ_PRIMARY_SURFACE_ADDRESS), hubp(0, HUBPREQ_PRIMARY_SURFACE_ADDRESS_HIGH), lock, sel].contains(o)));
    assert_eq!(f.get(hubp(0, HUBPREQ_FLIP_CONTROL)) & SURFACE_FLIP_TYPE, 0, "vsync flip, not immediate");
    assert_eq!(c.back(&mut f, &asic, 10), Ok(1));
    c.flip(&mut f, &asic).unwrap();
    assert!(c.pending);
    assert_eq!(read_hubp(&mut f, 0).address, buffers[1]);
    // Drawing again waits for that flip: buffer 0 is free only after vsync.
    assert_eq!(c.back(&mut f, &asic, 10), Ok(0));
    assert_eq!(c.waits, 1);
    c.flip(&mut f, &asic).unwrap();
    assert_eq!((c.front, c.flips), (0, 2));
    c.release(&mut f, &asic);
    assert_eq!(read_hubp(&mut f, 0).address, DISPLAY_BASE, "firmware's surface again");
}

#[test]
fn odm_combine_flips_both_halves_together() {
    let asic = halo();
    let mut f = a14(true);
    let (_, p) = place(&mut f);
    let buffers = [p.display_at(0), p.display_at(1)];
    let mut c = Chain::take(&mut f, &asic, W, H, buffers, PITCH, 100).unwrap();
    assert_eq!(c.pipes, [Some(0), Some(1)]);
    c.back(&mut f, &asic, 10).unwrap();
    c.flip(&mut f, &asic).unwrap();
    assert_eq!((read_hubp(&mut f, 0).address, read_hubp(&mut f, 1).address), (buffers[1], buffers[1]));
    // Both halves were programmed under one OTG master update lock (amdgpu's optc1_lock),
    // so they latch on the same vupdate.
    let lock = otg(0, 0x1B89);
    let last: Vec<(u32, u32)> = f.log.iter().rev().take(8).rev().copied().collect();
    let on = last.iter().position(|&(o, v)| o == lock && v == 1).unwrap();
    let off = last.iter().rposition(|&(o, v)| o == lock && v == 0).unwrap();
    for pipe in [0, 1] {
        let at = last.iter().position(|&(o, _)| o == hubp(pipe, HUBPREQ_PRIMARY_SURFACE_ADDRESS)).unwrap();
        assert!(on < at && at < off, "pipe {pipe} armed inside the lock");
    }
    // Viewports stay as firmware split them.
    assert_eq!((read_hubp(&mut f, 1).x, read_hubp(&mut f, 1).width), (W / 2, W / 2));
    // ODM heads draw the pointer in software.
    assert_eq!(Cursor::new(&mut f, &asic, &c, 64, p.display_at(2)), None);
}

#[test]
fn takeover_refusals_leave_firmware_showing() {
    let asic = halo();
    let (_, p) = place(&mut a14(false));
    let buffers = [p.display_at(0), p.display_at(1)];
    let untouched = |f: &mut Fake| read_hubp(f, 0).address == DISPLAY_BASE;
    // Wrong size.
    let mut f = a14(false);
    assert_eq!(Chain::take(&mut f, &asic, 1920, 1080, buffers, PITCH, 10), Err(Refusal::Size));
    assert!(untouched(&mut f));
    // Tiled surface.
    let mut f = a14(false);
    f.set(hubp(0, HUBP_TILING_CONFIG), 27);
    assert_eq!(Chain::take(&mut f, &asic, W, H, buffers, PITCH, 10), Err(Refusal::Surface));
    // A pitch other than firmware's.
    let mut f = a14(false);
    assert_eq!(Chain::take(&mut f, &asic, W, H, buffers, PITCH + 256, 10), Err(Refusal::Pitch));
    // Buffers over firmware's surface.
    let mut f = a14(false);
    assert_eq!(Chain::take(&mut f, &asic, W, H, [DISPLAY_BASE + 4096, buffers[1]], PITCH, 10), Err(Refusal::Overlap));
    // The precheck Display runs before filling any buffer also covers the cursor image,
    // and only reads registers.
    let writes = f.log.len();
    assert_eq!(sex_gpu_amd::takeover::precheck(&mut f, &asic, W, H, PITCH, &[(buffers[0], 4096), (DISPLAY_BASE + 8192, 256 * 1024)]).err(), Some(Refusal::Overlap));
    assert!(sex_gpu_amd::takeover::precheck(&mut f, &asic, W, H, PITCH, &[(buffers[0], 4096)]).is_ok());
    assert_eq!(f.log.len(), writes);
    // Nothing lit.
    let mut f = Fake::default();
    assert_eq!(Chain::take(&mut f, &asic, W, H, buffers, PITCH, 10), Err(Refusal::NoHead));
    // The flip never latches (OTG stalled): firmware's address goes back.
    let mut f = a14(false);
    f.latch = false;
    assert_eq!(Chain::take(&mut f, &asic, W, H, buffers, PITCH, 10), Err(Refusal::NoLatch));
    assert!(untouched(&mut f));
}

#[test]
fn hardware_cursor_moves_by_register_writes_only() {
    let asic = halo();
    let mut f = a14(false);
    let (_, p) = place(&mut f);
    let c = Chain::take(&mut f, &asic, W, H, [p.display_at(0), p.display_at(1)], PITCH, 100).unwrap();
    let mut cur = Cursor::new(&mut f, &asic, &c, 64, p.display_at(2)).unwrap();
    let ctl = f.get(hubp(0, CURSOR_CONTROL));
    assert_eq!(ctl & CURSOR_ENABLE, 0, "hidden until shown");
    assert_eq!((ctl & CURSOR_MODE_MASK) >> CURSOR_MODE_SHIFT, CURSOR_MODE_ARGB_UNPREMULTIPLIED);
    assert_eq!((ctl & CURSOR_PITCH_MASK) >> CURSOR_PITCH_SHIFT, 0, "64 px pitch");
    assert_eq!((ctl & CURSOR_LINES_PER_CHUNK_MASK) >> CURSOR_LINES_PER_CHUNK_SHIFT, 3, "8 lines per chunk at 64 px");
    assert_eq!(f.get(hubp(0, CURSOR_SIZE)), 64 << 16 | 64);
    // dcn_3_5_1_offset.h regHUBPREQ0_CURSOR_SETTINGS 0x065b; CHUNK_HDL_ADJUST 3 as amdgpu writes it.
    assert_eq!(f.get(hubp(0, cursor_settings(asic.layout))), 3 << 8);
    assert_eq!(hubp(1, cursor_settings(asic.layout)), (SEG2 + 0x0737) * 4);
    let addr = (f.get(hubp(0, CURSOR_SURFACE_ADDRESS_HIGH)) as u64) << 32 | f.get(hubp(0, CURSOR_SURFACE_ADDRESS)) as u64;
    assert_eq!(addr, p.display_at(2));
    cur.show(&mut f, &asic, 100, 200);
    assert_eq!(f.get(hubp(0, CURSOR_POSITION)), 100 << 16 | 200);
    assert_eq!(f.get(hubp(0, CURSOR_CONTROL)) & CURSOR_ENABLE, CURSOR_ENABLE);
    assert_eq!(f.get(dpp(0, cnvc_cursor_control(asic.layout))) & (CUR0_ENABLE | CUR0_MODE_MASK), CUR0_ENABLE | 3 << CUR0_MODE_SHIFT);
    let n = f.log.len();
    cur.show(&mut f, &asic, 100, 200);
    assert_eq!(f.log.len(), n, "unchanged position writes nothing");
    // Partly off the top-left: clipped through the hot spot.
    cur.show(&mut f, &asic, -10, -3);
    assert_eq!((f.get(hubp(0, CURSOR_POSITION)), f.get(hubp(0, CURSOR_HOT_SPOT))), (0, 10 << 16 | 3));
    cur.hide(&mut f, &asic);
    assert_eq!(f.get(hubp(0, CURSOR_CONTROL)) & CURSOR_ENABLE, 0);
    assert_eq!(f.get(dpp(0, cnvc_cursor_control(asic.layout))) & CUR0_ENABLE, 0);
    assert_eq!(takeover::cursor_pitch(100), None);
}
