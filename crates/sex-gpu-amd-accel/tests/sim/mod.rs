// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! A simulated Strix Halo for the host gate: MP0 (PSP trusted OS with its
//! kernel-mode ring), MP1 (PMFW mailbox) and the GC registers the RLC
//! bootload touches, all on one register BAR plus simulated GPU memory.
#![allow(dead_code)]
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use sex_gpu_amd_accel::psp::{self, cmd, reg, Delay, RingMemory};
use sex_gpu_amd_accel::{gfx, smu, GpuMem, Mmio, Segments};

pub const MP0: Segments = Segments([0x16000, 0x0243_FC00, 0, 0, 0, 0]);
pub fn at(dword: u32) -> u32 { MP0.reg(0, dword) }
pub const MP1: Segments = Segments([0x16A00, 0, 0, 0, 0, 0]);
pub const GC: Segments = Segments([0x1260, 0xA000, 0x1C000, 0, 0, 0]);
pub fn gc_at(r: (usize, u32)) -> u32 { GC.reg(r.0, r.1) }

pub const MEM: RingMemory = RingMemory { ring: 0x10_0000, cmd_buf: 0x10_1000, fence: 0x10_2000 };
pub const TOC_AT: u64 = 0x20_0000;
pub const FW_AT: u64 = 0x30_0000;

pub struct NoDelay;
impl Delay for NoDelay { fn delay_us(&mut self, _: u32) {} }

#[derive(Default)]
pub struct Chip {
    pub regs: HashMap<u32, u32>,
    pub pages: HashMap<u64, Box<[u8; 4096]>>,
    pub ring: Option<(u64, u32)>,
    pub rptr: u32,
    pub tmr: Option<(u64, u32)>,
    pub tmr_next: u64,
    pub toc_size: u32,
    pub loaded: Vec<(u32, u64, u32, u8)>,
    /// sOS stops answering (no fence) after this many commands.
    pub hang_after: Option<u32>,
    /// Status sOS writes into every response (a dirty-status firmware).
    pub dirty_status: u32,
    pub handled: u32,
    pub frames: Vec<[u8; 64]>,
    pub mailbox_stuck: bool,
    /// PMFW messages received, with their arguments.
    pub smu_log: Vec<(u32, u32)>,
    /// FNV-1a of every image PSP took, in order (proves the right bytes went).
    pub sums: Vec<u64>,
    /// The graphics block never finishes booting.
    pub gfx_dead: bool,
}

pub fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, x| (h ^ *x as u64).wrapping_mul(0x100_0000_01b3))
}

impl Chip {
    pub fn alive() -> Chip {
        let mut c = Chip { toc_size: 0x60_0000, ..Chip::default() };
        c.regs.insert(at(reg::C2PMSG_81), 0x0031_0042);
        c.regs.insert(at(reg::C2PMSG_64), psp::RESP_FLAG);
        c.regs.insert(MP1.reg(0, smu::reg::RESP), smu::resp::OK);
        c.regs.insert(gc_at(gfx::reg::CP_STAT), 0x8000_0000);
        c
    }
    pub fn reg(&self, off: u32) -> u32 { *self.regs.get(&off).unwrap_or(&0) }
    pub fn peek(&mut self, a: u64, n: usize) -> Vec<u8> {
        let mut v = vec![0; n];
        GpuMem::read(self, a, &mut v);
        v
    }
    pub fn word(&mut self, a: u64) -> u32 { self.read_u32(a) }

    fn run_ring(&mut self) {
        let (ring, size) = self.ring.expect("write pointer moved without a ring");
        let wptr = self.reg(at(reg::C2PMSG_67));
        while self.rptr != wptr {
            let fa = ring + self.rptr as u64 * 4;
            let frame: [u8; 64] = self.peek(fa, 64).try_into().unwrap();
            self.frames.push(frame);
            self.rptr = (self.rptr + 16) % (size / 4);
            if let Some(n) = self.hang_after { if self.handled >= n { continue; } }
            self.handled += 1;
            let w = |i: usize| u32::from_le_bytes(frame[i * 4..i * 4 + 4].try_into().unwrap());
            let cmd_buf = w(0) as u64 | (w(1) as u64) << 32;
            let fence = w(3) as u64 | (w(4) as u64) << 32;
            let value = w(5);
            let c = self.word(cmd_buf + 8);
            let body: Vec<u32> = (0..6).map(|i| self.word(cmd_buf + 28 + i * 4)).collect();
            let addr = body[0] as u64 | (body[1] as u64) << 32;
            let mut resp = [0u32; 5];
            match c {
                cmd::LOAD_TOC => {
                    // A real TOC is opaque; ours starts with its own length.
                    resp[0] = if self.word(addr) == body[2] { 0 } else { 0xA };
                    resp[4] = self.toc_size;
                }
                cmd::SETUP_TMR => {
                    if body[3] & 2 == 0 || body[2] < self.toc_size { resp[0] = 0x9; }
                    else { self.tmr = Some((addr, body[2])); self.tmr_next = addr; }
                }
                cmd::LOAD_IP_FW => match self.tmr {
                    None => resp[0] = 0x7,
                    Some(_) if body[3] == 0 || body[3] > 200 => resp[0] = psp::ERR_UNKNOWN_COMMAND,
                    Some((mc, sz)) => {
                        let first = self.peek(addr, 1)[0];
                        let dst = self.tmr_next;
                        assert!(dst + body[2] as u64 <= mc + sz as u64, "TMR overflow");
                        self.tmr_next = (dst + body[2] as u64 + 0xFFF) & !0xFFF;
                        self.loaded.push((body[3], addr, body[2], first));
                        let img = if addr == 0 { Vec::new() } else { self.peek(addr, body[2] as usize) };
                        self.sums.push(fnv(&img));
                        resp[2] = dst as u32;
                        resp[3] = (dst >> 32) as u32;
                    }
                },
                cmd::AUTOLOAD_RLC | cmd::DESTROY_TMR => {}
                _ => resp[0] = psp::ERR_UNKNOWN_COMMAND,
            }
            if resp[0] == 0 { resp[0] = self.dirty_status; }
            for (i, v) in resp.iter().enumerate() { self.write_u32(cmd_buf + 864 + i as u64 * 4, *v); }
            self.write_u32(fence, value);
        }
    }
}

impl Mmio for Chip {
    fn read(&mut self, offset: u32) -> u32 { self.reg(offset) }
    fn write(&mut self, offset: u32, value: u32) {
        self.regs.insert(offset, value);
        if offset == at(reg::C2PMSG_64) {
            if self.mailbox_stuck { self.regs.insert(offset, value); return; }
            match value {
                v if v == psp::ctrl::RING_TYPE_KM << 16 => {
                    let lo = self.reg(at(reg::C2PMSG_69)) as u64;
                    let hi = self.reg(at(reg::C2PMSG_70)) as u64;
                    let size = self.reg(at(reg::C2PMSG_71));
                    self.ring = Some((lo | hi << 32, size));
                    self.rptr = 0;
                    self.regs.insert(at(reg::C2PMSG_67), 0);
                    self.regs.insert(offset, psp::RESP_FLAG);
                }
                psp::ctrl::DESTROY_RINGS => { self.ring = None; self.regs.insert(offset, psp::RESP_FLAG); }
                _ => { self.regs.insert(offset, psp::RESP_FLAG | 0x2); }
            }
        } else if offset == at(reg::C2PMSG_67) {
            self.run_ring();
        } else if offset == MP1.reg(0, smu::reg::MSG) {
            let arg = self.reg(MP1.reg(0, smu::reg::ARG));
            self.smu_log.push((value, arg));
            self.regs.insert(MP1.reg(0, smu::reg::RESP), smu::resp::OK);
            // The IMU powers GFX up and the RLC boots the CP, but only if PSP
            // holds the RLC and the IMU images.
            let has = |t: u32| self.loaded.iter().any(|l| l.0 == t);
            if value == smu::Msg::EnableGfxImu as u32 && has(psp::fw::RLC_G) && has(psp::fw::IMU_I) && has(psp::fw::IMU_D) && !self.gfx_dead {
                self.regs.insert(gc_at(gfx::reg::CP_STAT), 0);
                self.regs.insert(gc_at(gfx::reg::RLC_BOOTLOAD_STATUS), gfx::reg::BOOTLOAD_COMPLETE | gfx::reg::GFX_INIT_DONE);
            }
        }
    }
}

impl GpuMem for Chip {
    fn write(&mut self, a: u64, bytes: &[u8]) {
        for (i, b) in bytes.iter().enumerate() {
            let x = a + i as u64;
            self.pages.entry(x & !0xFFF).or_insert_with(|| Box::new([0; 4096]))[(x & 0xFFF) as usize] = *b;
        }
    }
    fn read(&mut self, a: u64, out: &mut [u8]) {
        for (i, o) in out.iter_mut().enumerate() {
            let x = a + i as u64;
            *o = self.pages.get(&(x & !0xFFF)).map_or(0, |p| p[(x & 0xFFF) as usize]);
        }
    }
}

/// The BAR and the memory views of one simulated chip, as a service holds a
/// register mapping and a memory mapping of the same device.
pub struct Bar(Rc<RefCell<Chip>>);
pub struct Ram(Rc<RefCell<Chip>>);
impl Mmio for Bar {
    fn read(&mut self, o: u32) -> u32 { Mmio::read(&mut *self.0.borrow_mut(), o) }
    fn write(&mut self, o: u32, v: u32) { Mmio::write(&mut *self.0.borrow_mut(), o, v) }
}
impl GpuMem for Ram {
    fn write(&mut self, a: u64, b: &[u8]) { GpuMem::write(&mut *self.0.borrow_mut(), a, b) }
    fn read(&mut self, a: u64, o: &mut [u8]) { GpuMem::read(&mut *self.0.borrow_mut(), a, o) }
}

pub fn run<T>(chip: &mut Chip, f: impl FnOnce(&mut Bar, &mut Ram) -> T) -> T {
    let shared = Rc::new(RefCell::new(std::mem::take(chip)));
    let out = f(&mut Bar(shared.clone()), &mut Ram(shared.clone()));
    *chip = Rc::try_unwrap(shared).ok().unwrap().into_inner();
    out
}

