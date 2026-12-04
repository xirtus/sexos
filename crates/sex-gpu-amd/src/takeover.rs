// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Taking the panel over from firmware without a modeset (slice A3).
//!
//! GOP left an OTG running at the panel's mode with one or two HUBPs fetching
//! a linear XRGB surface at the bottom of the carve-out (two when the mode
//! needs ODM combine: each pipe fetches half the width of the same surface).
//! SexOS keeps the OTG, the link and every pipe's viewport as they are and
//! only repoints the surface address at its own two buffers, flipping between
//! them at vsync. Every refusal leaves firmware's surface showing; a takeover
//! whose first flip never latches puts firmware's address back.

use crate::asic::Asic;
use crate::plane;
use crate::readout::{read_hubp, read_otg, HubpReadout, OtgReadout};
use crate::regs::*;
use crate::{Error, Mmio};

/// Most pipes one OTG combines (ODM 2:1 is what a 2560x1600@165 eDP may need).
pub const MAX_PIPES: usize = 2;

/// The head firmware shows the boot framebuffer on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootHead {
    pub otg: OtgReadout,
    pub pipes: [Option<HubpReadout>; MAX_PIPES],
}
impl BootHead {
    pub fn first(&self) -> HubpReadout { self.pipes[0].expect("boot head has a pipe") }
    pub fn count(&self) -> usize { self.pipes.iter().flatten().count() }
}

/// The lit OTG whose pipes together scan a linear XRGB `width` x `height`
/// surface from one address. OTG 0 (the eDP panel on every Ryzen laptop) wins.
pub fn boot_head(m: &mut impl Mmio, asic: &Asic, width: u32, height: u32) -> Result<BootHead, Refusal> {
    let mut refusal = Refusal::NoHead;
    for i in 0..asic.otgs {
        let o = read_otg(m, asic, i);
        if !o.enabled { continue; }
        let mut pipes = [None; MAX_PIPES];
        let mut n = 0;
        let mut too_many = false;
        for p in 0..asic.pipes {
            let h = read_hubp(m, p);
            if !h.enabled || h.otg != i { continue; }
            if n == MAX_PIPES { too_many = true; break; }
            pipes[n] = Some(h);
            n += 1;
        }
        if n == 0 { continue; }
        if too_many { refusal = Refusal::Pipes; continue; }
        let all = pipes.iter().flatten();
        if all.clone().any(|h| !h.linear_xrgb()) { refusal = Refusal::Surface; continue; }
        let first = pipes[0].unwrap();
        // One surface: same address and pitch on every pipe, viewports tiling its width.
        if all.clone().any(|h| h.address != first.address || h.pitch_pixels != first.pitch_pixels) {
            refusal = Refusal::Surface; continue;
        }
        let covered: u32 = all.clone().map(|h| h.width).sum();
        if covered != width || all.clone().any(|h| h.height != height || h.y != 0) || all.clone().map(|h| h.x).min() != Some(0) { refusal = Refusal::Size; continue; }
        return Ok(BootHead { otg: o, pipes });
    }
    Err(refusal)
}

/// Why a takeover was refused: every case leaves firmware's surface showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal { NoHead, Pipes, Surface, Size, Pitch, Overlap, NoLatch, Device(Error) }
impl Refusal {
    pub fn name(&self) -> &'static str {
        match self {
            Refusal::NoHead => "no_lit_head", Refusal::Pipes => "too_many_pipes", Refusal::Surface => "surface_not_linear_xrgb",
            Refusal::Size => "size_mismatch", Refusal::Pitch => "pitch_differs", Refusal::Overlap => "frames_overlap_firmware",
            Refusal::NoLatch => "flip_never_latched", Refusal::Device(_) => "device",
        }
    }
}

/// Flip-chain over two buffers on every pipe of the boot head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chain {
    pub otg: u32,
    pub pipes: [Option<u32>; MAX_PIPES],
    pub buffers: [u64; 2],
    pub stride_bytes: u32,
    /// The buffer the head scans (or will once the armed flip latches).
    pub front: usize,
    pub pending: bool,
    pub flips: u64,
    /// Times `back` found the last flip still pending.
    pub waits: u64,
    /// Firmware's surface address, restored on release.
    pub firmware: u64,
}

/// Arm the same vsync flip on every pipe under the OTG's master update lock,
/// as amdgpu programs a stream's planes, so ODM halves latch on the same vupdate.
fn flip_all(m: &mut impl Mmio, asic: &Asic, otg_index: u32, pipes: &[Option<u32>; MAX_PIPES], address: u64) -> Result<(), Error> {
    plane::otg_lock(m, asic, otg_index);
    let r = pipes.iter().flatten().try_for_each(|p| plane::flip(m, *p, address));
    plane::otg_unlock(m, asic, otg_index);
    r
}

fn all_done(m: &mut impl Mmio, pipes: &[Option<u32>; MAX_PIPES]) -> bool {
    pipes.iter().flatten().all(|p| plane::flip_done(m, *p))
}

/// Wait until every pipe latched its flip. The frame counter is read between
/// checks so the wait spans vblanks. `budget` bounds the reads.
pub fn wait_latched(m: &mut impl Mmio, asic: &Asic, otg_index: u32, pipes: &[Option<u32>; MAX_PIPES], budget: u32) -> Result<(), Error> {
    for _ in 0..budget.max(1) {
        if all_done(m, pipes) { return Ok(()); }
        let _ = plane::frame_count(m, asic, otg_index);
    }
    Err(Error::Timeout(hubp(pipes[0].unwrap_or(0), HUBPREQ_FLIP_CONTROL)))
}

/// Check, before anything is written, that firmware's boot head scans a
/// `width` x `height` surface at `stride_bytes` and that none of `ranges`
/// (display address, bytes) touches it. Call it before filling buffers in the
/// carve-out, so a refusal leaves firmware's picture intact.
pub fn precheck(m: &mut impl Mmio, asic: &Asic, width: u32, height: u32, stride_bytes: u32, ranges: &[(u64, u64)]) -> Result<BootHead, Refusal> {
    let head = boot_head(m, asic, width, height)?;
    let first = head.first();
    if first.stride_bytes() != stride_bytes { return Err(Refusal::Pitch); }
    let fw = (first.address, first.address + stride_bytes as u64 * height as u64);
    if ranges.iter().any(|&(b, len)| b < fw.1 && b + len > fw.0) { return Err(Refusal::Overlap); }
    Ok(head)
}

impl Chain {
    /// Repoint the boot head at buffer 0. The caller has already copied the
    /// boot picture into it, so the switch is invisible. Neither buffer may
    /// overlap firmware's surface, which a fallback shows again.
    pub fn take(m: &mut impl Mmio, asic: &Asic, width: u32, height: u32, buffers: [u64; 2], stride_bytes: u32, budget: u32) -> Result<Chain, Refusal> {
        let span = stride_bytes as u64 * height as u64;
        let head = precheck(m, asic, width, height, stride_bytes, &[(buffers[0], span), (buffers[1], span)])?;
        let first = head.first();
        if buffers.iter().any(|b| b & 0xFF != 0) { return Err(Refusal::Surface); }
        let mut pipes = [None; MAX_PIPES];
        for (slot, h) in pipes.iter_mut().zip(head.pipes.iter()) { *slot = h.map(|h| h.pipe); }
        flip_all(m, asic, head.otg.otg, &pipes, buffers[0]).map_err(Refusal::Device)?;
        if wait_latched(m, asic, head.otg.otg, &pipes, budget).is_err() {
            let _ = flip_all(m, asic, head.otg.otg, &pipes, first.address);
            return Err(Refusal::NoLatch);
        }
        Ok(Chain { otg: head.otg.otg, pipes, buffers, stride_bytes, front: 0, pending: false, flips: 0, waits: 0, firmware: first.address })
    }

    /// The buffer to draw the next frame into. Waits (bounded) until the last
    /// flip latched, so the engine no longer reads it: tear-free, at most one
    /// flip per refresh, which paces the desktop to the panel.
    pub fn back(&mut self, m: &mut impl Mmio, asic: &Asic, budget: u32) -> Result<usize, Error> {
        if self.pending {
            if !all_done(m, &self.pipes) { self.waits += 1; }
            wait_latched(m, asic, self.otg, &self.pipes, budget)?;
            self.pending = false;
        }
        Ok(1 - self.front)
    }

    /// Show the back buffer from the next vsync on.
    pub fn flip(&mut self, m: &mut impl Mmio, asic: &Asic) -> Result<(), Error> {
        let back = 1 - self.front;
        flip_all(m, asic, self.otg, &self.pipes, self.buffers[back])?;
        self.front = back;
        self.pending = true;
        self.flips += 1;
        Ok(())
    }

    /// Hand the panel back to firmware's surface (fallback path).
    pub fn release(&self, m: &mut impl Mmio, asic: &Asic) {
        for p in self.pipes.iter().flatten() { cursor_off(m, asic, *p); }
        let _ = flip_all(m, asic, self.otg, &self.pipes, self.firmware);
    }
}

/// CURSOR_LINES_PER_CHUNK for a 32-bit cursor `width` wide (log2 of the lines), as
/// amdgpu's `hubp2_get_lines_per_chunk`.
pub fn cursor_lines_per_chunk(width: u32) -> u32 {
    match width { 0..=32 => 4, 33..=64 => 3, 65..=128 => 2, _ => 1 }
}

/// CURSOR_PITCH for a cursor image `size` pixels wide: 64, 128 or 256.
pub fn cursor_pitch(size: u32) -> Option<u32> {
    match size { 64 => Some(0), 128 => Some(1), 256 => Some(2), _ => None }
}

/// Program pipe `p`'s cursor fetch and DPP blend for an ARGB image of `size`
/// pixels square at display address `address`. Leaves it hidden.
pub fn cursor_set(m: &mut impl Mmio, asic: &Asic, p: u32, size: u32, address: u64) -> Result<(), Error> {
    let pitch = cursor_pitch(size).ok_or(Error::BadArgument)?;
    if address & 0xFFF != 0 || address >> 48 != 0 { return Err(Error::BadArgument); }
    m.write(hubp(p, CURSOR_SURFACE_ADDRESS_HIGH), (address >> 32) as u32 & ADDRESS_HIGH_MASK);
    m.write(hubp(p, CURSOR_SURFACE_ADDRESS), address as u32);
    m.write(hubp(p, CURSOR_SIZE), (size & CURSOR_FIELD9) << 16 | (size & CURSOR_FIELD9));
    m.write(hubp(p, CURSOR_CONTROL), CURSOR_MODE_ARGB_UNPREMULTIPLIED << CURSOR_MODE_SHIFT
        | pitch << CURSOR_PITCH_SHIFT | cursor_lines_per_chunk(size) << CURSOR_LINES_PER_CHUNK_SHIFT);
    m.write(hubp(p, cursor_settings(asic.layout)), CURSOR_SETTINGS_VALUE);
    m.modify(dpp(p, cnvc_cursor_control(asic.layout)), CUR0_MODE_MASK | CUR0_ENABLE, CURSOR_MODE_ARGB_UNPREMULTIPLIED << CUR0_MODE_SHIFT);
    Ok(())
}

/// Show pipe `p`'s cursor with its top-left at (x, y) in the pipe's viewport.
/// Off-screen to the left or top is clipped through the hot spot.
pub fn cursor_move(m: &mut impl Mmio, asic: &Asic, p: u32, x: i32, y: i32) {
    let (hx, hy) = ((-x).clamp(0, 255) as u32, (-y).clamp(0, 255) as u32);
    let (px, py) = (x.max(0) as u32 & CURSOR_POSITION_FIELD, y.max(0) as u32 & CURSOR_POSITION_FIELD);
    m.write(hubp(p, CURSOR_POSITION), px << 16 | py);
    m.write(hubp(p, CURSOR_HOT_SPOT), hx << 16 | hy);
    m.write(hubp(p, CURSOR_DST_OFFSET), px & CURSOR_DST_X_MASK);
    m.modify(hubp(p, CURSOR_CONTROL), 0, CURSOR_ENABLE);
    m.modify(dpp(p, cnvc_cursor_control(asic.layout)), 0, CUR0_ENABLE);
}

pub fn cursor_off(m: &mut impl Mmio, asic: &Asic, p: u32) {
    m.modify(hubp(p, CURSOR_CONTROL), CURSOR_ENABLE, 0);
    m.modify(dpp(p, cnvc_cursor_control(asic.layout)), CUR0_ENABLE, 0);
}

/// The hardware cursor on a single-pipe head (an ODM head draws the pointer
/// in software: each half would need its own clipped position).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor { pub pipe: u32, pub size: u32, pub address: u64, pub shown: bool, pub x: i32, pub y: i32 }
impl Cursor {
    pub fn new(m: &mut impl Mmio, asic: &Asic, chain: &Chain, size: u32, address: u64) -> Option<Cursor> {
        if chain.pipes[1].is_some() { return None; }
        let pipe = chain.pipes[0]?;
        cursor_set(m, asic, pipe, size, address).ok()?;
        Some(Cursor { pipe, size, address, shown: false, x: 0, y: 0 })
    }
    /// Show at (x, y), or just move. No register writes when nothing changed.
    pub fn show(&mut self, m: &mut impl Mmio, asic: &Asic, x: i32, y: i32) {
        if self.shown && self.x == x && self.y == y { return; }
        cursor_move(m, asic, self.pipe, x, y);
        self.shown = true; self.x = x; self.y = y;
    }
    pub fn hide(&mut self, m: &mut impl Mmio, asic: &Asic) {
        if self.shown { cursor_off(m, asic, self.pipe); self.shown = false; }
    }
}
