// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! A simulated GC 11 command side for the host gate: the graphics CP ring
//! (CP_RB0), SDMA 0, the two MES pipes (scheduler and KIQ) and MES-mapped
//! compute queues. Engines run when their write pointer is published
//! (register or doorbell), read PM4 / SDMA packets from simulated GPU memory,
//! write back read pointers and fences, and refuse to run unless the driver
//! set them up the way the hardware needs (pipes active, rings enabled,
//! doorbells routed, MQD valid). Behaviour the hardware has that a test
//! needs to see (dispatches, register writes, MES frames) is recorded.
#![allow(dead_code)]
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use sex_gpu_amd_accel::gfx::reg as greg;
use sex_gpu_amd_accel::mes::{self, api, mqd};
use sex_gpu_amd_accel::pm4::op;
use sex_gpu_amd_accel::psp::Delay;
use sex_gpu_amd_accel::ring::Doorbells;
use sex_gpu_amd_accel::sdma::{pkt, reg as sreg};
use sex_gpu_amd_accel::{compute, GpuMem, Mmio, Segments};

pub const GC: Segments = Segments([0x1260, 0xA000, 0x1C000, 0x2402C00, 0, 0]);
pub const MMHUB: Segments = Segments([0x1A000, 0x2408800, 0, 0, 0, 0]);
pub const OSSSYS: Segments = Segments([0x10A0, 0x240A000, 0, 0, 0, 0]);
pub fn gc(r: (usize, u32)) -> u32 { GC.reg(r.0, r.1) }

/// The fake shader the dispatch model knows: if a program starts with this
/// dword, every thread adds one to the u32 at USER_DATA_0/1 + 4 * thread id.
pub const ADD_ONE: u32 = 0xADD0_0001;
/// MES code start addresses the firmware headers would give.
pub const MES_START: [u64; 2] = [0x0060_0000, 0x0070_0000];

pub struct NoDelay;
impl Delay for NoDelay { fn delay_us(&mut self, _: u32) {} }

#[derive(Clone, Copy, Debug, Default)]
pub struct Queue {
    pub base: u64,
    pub dwords: u32,
    pub rptr_addr: u64,
    pub wptr_addr: u64,
    pub doorbell: u32,
    pub rptr: u64,
    pub pipe: u32,
    pub queue: u32,
}

#[derive(Default)]
pub struct Gpu {
    pub regs: HashMap<u32, u32>,
    /// Per-queue register windows: (me, pipe, queue) -> byte offset -> value.
    pub hqd: HashMap<(u32, u32, u32), HashMap<u32, u32>>,
    pub pages: HashMap<u64, Box<[u8; 4096]>>,
    pub gfx_rptr: u64,
    pub sdma_rptr: u64,
    pub kiq: Option<Queue>,
    pub sched: Option<Queue>,
    pub compute: Vec<Queue>,
    /// PM4 register writes (absolute dword, value) in order.
    pub reg_writes: Vec<(u32, u32)>,
    /// Context registers loaded (absolute dword -> value).
    pub ctx: HashMap<u32, u32>,
    pub sh: HashMap<u32, u32>,
    pub clear_state: u32,
    pub preamble: Vec<u32>,
    /// (code, groups, threads, user data 0..2) per dispatch.
    pub dispatches: Vec<(u64, [u32; 3], [u32; 3], [u32; 2], bool)>,
    pub mes_frames: Vec<[u32; 64]>,
    pub kiq_resources: Vec<[u32; 7]>,
    pub sdma_traps: u32,
    pub acquires: u32,
    pub unknown: Vec<String>,
    pub doorbells: Vec<(u32, u64)>,
    /// MES firmware version in CP_MES_GP3_LO (low 12 bits).
    pub mes_version: u32,
    /// MES answers this API opcode without setting the status.
    pub mes_silent: Option<u32>,
    /// The graphics CP never consumes its ring.
    pub cp_hung: bool,
}

fn grbm(v: u32) -> (u32, u32, u32) { (v >> 2 & 3, v & 3, v >> 8 & 7) }
fn in_hqd_window(off: u32) -> bool {
    (GC.reg(0, 0x1fa9)..=GC.reg(0, 0x1fdf)).contains(&off)
}

impl Gpu {
    pub fn new() -> Gpu {
        let mut g = Gpu { mes_version: 0x80, ..Gpu::default() };
        // After RLC autoload the CP is idle and the ME/PFP are halted.
        g.regs.insert(gc(greg::CP_STAT), 0);
        g.regs.insert(gc(greg::CP_ME_CNTL), 0x1500_0000);
        g.regs.insert(gc(sreg::F32_CNTL), 0x0808_4001);
        g.regs.insert(gc(sreg::RB_CNTL), 0x0004_0800);
        g.regs.insert(gc(sreg::IB_CNTL), 0x0000_0100);
        g.regs.insert(gc(mes::reg::CP_MES_CNTL), 0x4000_0000);
        g.regs.insert(gc(mes::reg::RLC_CP_SCHEDULERS), 0x0000_3038);
        g
    }
    pub fn reg(&self, off: u32) -> u32 { *self.regs.get(&off).unwrap_or(&0) }
    pub fn word(&mut self, a: u64) -> u32 { self.read_u32(a) }
    pub fn q64(&mut self, a: u64) -> u64 { self.read_u32(a) as u64 | (self.read_u32(a + 4) as u64) << 32 }
    fn put64(&mut self, a: u64, v: u64) { GpuMem::write(self, a, &v.to_le_bytes()); }
    fn sel(&self) -> (u32, u32, u32) { grbm(self.reg(gc(greg::GRBM_GFX_CNTL))) }
    pub fn hqd_reg(&self, me: u32, pipe: u32, queue: u32, r: (usize, u32)) -> u32 {
        self.hqd.get(&(me, pipe, queue)).and_then(|h| h.get(&gc(r))).copied().unwrap_or(0)
    }

    // ---------------- graphics ring ----------------
    fn run_gfx(&mut self, wptr: u64) {
        if self.cp_hung { return; }
        let halted = self.reg(gc(greg::CP_ME_CNTL)) & (greg::ME_HALT | greg::PFP_HALT) != 0;
        if halted || self.reg(gc(greg::CP_RB_ACTIVE)) != 1 { return; }
        let base = ((self.reg(gc(greg::CP_RB0_BASE_HI)) as u64) << 32 | self.reg(gc(greg::CP_RB0_BASE)) as u64) << 8;
        let bufsz = self.reg(gc(greg::CP_RB0_CNTL)) & 0x3f;
        let dwords = (8u64 << bufsz) / 4;
        let rptr_addr = (self.reg(gc(greg::CP_RB0_RPTR_ADDR_HI)) as u64) << 32 | self.reg(gc(greg::CP_RB0_RPTR_ADDR)) as u64;
        let mut r = self.gfx_rptr;
        let stream = self.collect(base, dwords, &mut r, wptr);
        self.gfx_rptr = r;
        self.exec_pm4(&stream, Engine::Gfx);
        let wrapped = (r % dwords) as u32;
        self.write_u32(rptr_addr, wrapped);
    }

    fn collect(&mut self, base: u64, dwords: u64, rptr: &mut u64, wptr: u64) -> Vec<u32> {
        let mut out = vec![];
        while *rptr < wptr {
            out.push(self.read_u32(base + (*rptr % dwords) * 4));
            *rptr += 1;
        }
        out
    }

    fn exec_pm4(&mut self, s: &[u32], e: Engine) {
        let mut i = 0;
        while i < s.len() {
            let h = s[i];
            assert_eq!(h >> 30, 3, "type-3 packet expected at {i}: {h:#x}");
            let opc = h >> 8 & 0xff;
            let n = (h >> 16 & 0x3fff) as usize + 1;
            let b = &s[i + 1..(i + 1 + n).min(s.len())];
            assert_eq!(b.len(), n, "packet {opc:#x} runs past the stream");
            match opc {
                op::NOP => {}
                op::SET_UCONFIG_REG => self.set_regs(0xc000, b, &mut None),
                op::SET_CONTEXT_REG => { let mut m = Some(&mut self.ctx as *mut _); self.set_regs(0xa000, b, &mut m) }
                op::SET_SH_REG => { let mut m = Some(&mut self.sh as *mut _); self.set_regs(0x2c00, b, &mut m) }
                op::WRITE_DATA => {
                    let dst = b[0] >> 8 & 0xf;
                    let addr = b[1] as u64 | (b[2] as u64) << 32;
                    for (k, v) in b[3..].iter().enumerate() {
                        if dst == 5 { self.write_u32(addr + k as u64 * 4, *v); }
                        else if dst == 0 {
                            let reg = b[1] + if b[0] & (1 << 16) != 0 { 0 } else { k as u32 };
                            self.reg_writes.push((reg, *v));
                            Mmio::write(self, reg * 4, *v);
                        } else { self.unknown.push(format!("write_data dst {dst}")); }
                    }
                }
                op::RELEASE_MEM => {
                    let sel = b[1] >> 29;
                    let addr = b[2] as u64 | (b[3] as u64) << 32;
                    match sel { 1 => self.write_u32(addr, b[4]), 2 => self.put64(addr, b[4] as u64 | (b[5] as u64) << 32), _ => {} }
                }
                op::INDIRECT_BUFFER => {
                    let addr = b[0] as u64 | (b[1] as u64) << 32;
                    let len = b[2] & 0xfffff;
                    if e == Engine::Compute { assert!(b[2] & (1 << 23) != 0, "compute IB without VALID"); }
                    let ib: Vec<u32> = (0..len as u64).map(|k| self.read_u32(addr + k * 4)).collect();
                    self.exec_pm4(&ib, e);
                }
                op::ACQUIRE_MEM => self.acquires += 1,
                op::PREAMBLE_CNTL => self.preamble.push(b[0]),
                op::CONTEXT_CONTROL => {}
                op::CLEAR_STATE => self.clear_state += 1,
                op::EVENT_WRITE => {}
                op::DISPATCH_DIRECT => {
                    assert_eq!(e, Engine::Compute, "dispatch on a non-compute ring");
                    self.dispatch([b[0], b[1], b[2]], b[3]);
                }
                op::MAP_QUEUES => { assert_eq!(e, Engine::Kiq); self.map_queues(b); }
                op::SET_RESOURCES => { assert_eq!(e, Engine::Kiq); self.kiq_resources.push(b.try_into().unwrap()); }
                _ => self.unknown.push(format!("pm4 op {opc:#x}")),
            }
            i += 1 + n;
        }
    }

    fn set_regs(&mut self, start: u32, b: &[u32], into: &mut Option<*mut HashMap<u32, u32>>) {
        for (k, v) in b[1..].iter().enumerate() {
            let reg = start + b[0] + k as u32;
            match into {
                Some(m) => { unsafe { (**m).insert(reg, *v); } }
                None => { self.reg_writes.push((reg, *v)); Mmio::write(self, reg * 4, *v); }
            }
        }
    }

    fn dispatch(&mut self, groups: [u32; 3], init: u32) {
        let a = |r: (usize, u32)| GC.abs(r.0, r.1);
        let sh = |s: &Self, r: u32| *s.sh.get(&r).unwrap_or(&0);
        let code = ((sh(self, a(compute::reg::COMPUTE_PGM_LO) + 1) as u64) << 32 | sh(self, a(compute::reg::COMPUTE_PGM_LO)) as u64) << 8;
        let t0 = a(compute::reg::COMPUTE_NUM_THREAD_X);
        let threads = [sh(self, t0), sh(self, t0 + 1), sh(self, t0 + 2)];
        let u0 = a(compute::reg::COMPUTE_USER_DATA_0);
        let ud = [sh(self, u0), sh(self, u0 + 1)];
        assert!(init & 1 != 0, "COMPUTE_SHADER_EN clear");
        self.dispatches.push((code, groups, threads, ud, init & (1 << 15) != 0));
        if self.read_u32(code) == ADD_ONE {
            let buf = ud[0] as u64 | (ud[1] as u64) << 32;
            let n = groups.iter().product::<u32>() * threads.iter().product::<u32>();
            for k in 0..n as u64 {
                let v = self.read_u32(buf + k * 4);
                self.write_u32(buf + k * 4, v.wrapping_add(1));
            }
        }
    }

    // ---------------- MES / KIQ ----------------
    fn mes_running(&self, pipe: u32) -> bool {
        let c = self.reg(gc(mes::reg::CP_MES_CNTL));
        let active = if pipe == 0 { mes::reg::MES_PIPE0_ACTIVE } else { mes::reg::MES_PIPE1_ACTIVE };
        let pc = self.hqd_reg(3, pipe, 0, mes::reg::CP_MES_PRGRM_CNTR_START) as u64 | (self.hqd_reg(3, pipe, 0, mes::reg::CP_MES_PRGRM_CNTR_START_HI) as u64) << 32;
        c & active != 0 && c & mes::reg::MES_HALT == 0 && pc << 2 == MES_START[pipe as usize]
    }

    fn queue_from_mqd(&mut self, at: u64, doorbell: u32, pipe: u32, queue: u32) -> Queue {
        let w = |s: &mut Self, i: usize| s.read_u32(at + i as u64 * 4);
        assert_eq!(w(self, mqd::HEADER), mqd::MAGIC, "bad MQD header");
        assert_eq!((w(self, mqd::CP_MQD_BASE_ADDR_LO) as u64) | (w(self, mqd::CP_MQD_BASE_ADDR_HI) as u64) << 32, at, "MQD base must point at itself");
        let base = ((w(self, mqd::CP_HQD_PQ_BASE_HI) as u64) << 32 | w(self, mqd::CP_HQD_PQ_BASE_LO) as u64) << 8;
        let dwords = 2u32 << (w(self, mqd::CP_HQD_PQ_CONTROL) & 0x3f);
        let rptr_addr = (w(self, mqd::CP_HQD_PQ_RPTR_REPORT_ADDR_HI) as u64) << 32 | w(self, mqd::CP_HQD_PQ_RPTR_REPORT_ADDR_LO) as u64;
        let wptr_addr = (w(self, mqd::CP_HQD_PQ_WPTR_POLL_ADDR_HI) as u64) << 32 | w(self, mqd::CP_HQD_PQ_WPTR_POLL_ADDR_LO) as u64;
        let dbc = w(self, mqd::CP_HQD_PQ_DOORBELL_CONTROL);
        assert!(dbc & (1 << 30) != 0, "MQD doorbell disabled");
        assert_eq!(dbc >> 2 & 0x3ff_ffff, doorbell, "MQD doorbell offset differs from the map request");
        Queue { base, dwords, rptr_addr, wptr_addr, doorbell, rptr: 0, pipe, queue }
    }

    fn map_queues(&mut self, b: &[u32]) {
        let me = b[0] >> 18 & 3;
        let eng = b[0] >> 26 & 7;
        let pipe = b[0] >> 16 & 3;
        let queue = b[0] >> 13 & 7;
        let db = b[1] >> 2 & 0x3ff_ffff;
        let mqd = b[2] as u64 | (b[3] as u64) << 32;
        let wptr = b[4] as u64 | (b[5] as u64) << 32;
        assert_eq!(b[0] >> 29, 1, "num_queues must be 1");
        let q = self.queue_from_mqd(mqd, db, pipe, queue);
        assert_eq!(q.wptr_addr, wptr & !7, "wptr address differs from the MQD");
        if me == 2 && eng == 5 { self.sched = Some(q); } else { self.unknown.push(format!("map me {me} eng {eng}")); }
    }

    fn run_queue(&mut self, q: Queue, e: Engine) -> Queue {
        let wptr = self.q64(q.wptr_addr);
        let mut r = q.rptr;
        let stream = self.collect(q.base, q.dwords as u64, &mut r, wptr);
        match e {
            Engine::Mes => self.exec_mes(&stream),
            _ => self.exec_pm4(&stream, e),
        }
        self.write_u32(q.rptr_addr, (r % q.dwords as u64) as u32);
        Queue { rptr: r, ..q }
    }

    fn exec_mes(&mut self, s: &[u32]) {
        let mut i = 0;
        while i < s.len() {
            if s[i] == 0 { i += 1; continue; } // MES ring NOP padding
            let f: [u32; 64] = s[i..i + 64].try_into().expect("partial MES frame");
            let h = f[0];
            assert_eq!(h & 0xf, api::TYPE_SCHEDULER);
            assert_eq!(h >> 12 & 0xff, 64, "frame dwsize");
            let opcode = h >> 4 & 0xff;
            let status_at = match opcode {
                api::SET_HW_RSRC => api::hw_rsrc::API_STATUS,
                api::SET_HW_RSRC_1 => api::hw_rsrc_1::API_STATUS,
                api::ADD_QUEUE => api::add_queue::API_STATUS,
                api::QUERY_SCHEDULER_STATUS => api::query_status::API_STATUS,
                _ => { self.unknown.push(format!("mes op {opcode}")); i += 64; continue; }
            };
            if opcode == api::ADD_QUEUE {
                use api::add_queue::*;
                assert!(f[FLAGS] & MAP_LEGACY_KQ != 0);
                let mqd = f[MQD_ADDR] as u64 | (f[MQD_ADDR + 1] as u64) << 32;
                let q = self.queue_from_mqd(mqd, f[DOORBELL_OFFSET], f[PIPE_ID], f[QUEUE_ID]);
                assert_eq!(f[QUEUE_TYPE], api::QUEUE_TYPE_COMPUTE);
                assert_eq!(q.wptr_addr, (f[WPTR_ADDR] as u64 | (f[WPTR_ADDR + 1] as u64) << 32) & !3);
                self.compute.push(q);
            }
            self.mes_frames.push(f);
            let addr = f[status_at] as u64 | (f[status_at + 1] as u64) << 32;
            let val = f[status_at + 2] as u64 | (f[status_at + 3] as u64) << 32;
            if self.mes_silent != Some(opcode) && addr != 0 { self.put64(addr, val); }
            i += 64;
        }
    }

    // ---------------- SDMA ----------------
    fn run_sdma(&mut self, wptr_bytes: u64) {
        let f32 = self.reg(gc(sreg::F32_CNTL));
        let rb = self.reg(gc(sreg::RB_CNTL));
        if f32 & sreg::HALT != 0 || rb & sreg::RB_ENABLE == 0 { return; }
        let base = ((self.reg(gc(sreg::RB_BASE_HI)) as u64) << 32 | self.reg(gc(sreg::RB_BASE)) as u64) << 8;
        let dwords = 1u64 << ((rb & sreg::RB_SIZE_MASK) >> sreg::RB_SIZE_SHIFT);
        let mut r = self.sdma_rptr;
        let stream = self.collect(base, dwords, &mut r, wptr_bytes >> 2);
        self.sdma_rptr = r;
        self.exec_sdma(&stream);
        if rb & sreg::RPTR_WRITEBACK_ENABLE != 0 {
            let a = (self.reg(gc(sreg::RB_RPTR_ADDR_HI)) as u64) << 32 | self.reg(gc(sreg::RB_RPTR_ADDR_LO)) as u64;
            self.put64(a, r << 2);
        }
    }

    fn exec_sdma(&mut self, s: &[u32]) {
        let mut i = 0;
        while i < s.len() {
            let h = s[i];
            let w = |k: usize| s[i + k];
            let q = |k: usize| s[i + k] as u64 | (s[i + k + 1] as u64) << 32;
            match h & 0xff {
                pkt::OP_NOP => i += 1 + (h >> 16 & 0x3fff) as usize,
                pkt::OP_COPY => {
                    let n = w(1) as u64 + 1;
                    let (src, dst) = (q(3), q(5));
                    let mut buf = vec![0u8; n as usize];
                    GpuMem::read(self, src, &mut buf);
                    GpuMem::write(self, dst, &buf);
                    i += 7;
                }
                pkt::OP_WRITE => {
                    let n = (w(3) & 0xfffff) as usize + 1;
                    let a = q(1);
                    for k in 0..n { let v = w(4 + k); self.write_u32(a + k as u64 * 4, v); }
                    i += 4 + n;
                }
                pkt::OP_CONST_FILL => {
                    let (a, v, n) = (q(1), w(3), w(4) as u64 + 1);
                    for k in 0..n / 4 { self.write_u32(a + k * 4, v); }
                    i += 5;
                }
                pkt::OP_FENCE => { assert_eq!(h >> 16 & 7, 3, "fence MTYPE"); let a = q(1); let v = w(3); self.write_u32(a, v); i += 4; }
                pkt::OP_TRAP => { self.sdma_traps += 1; i += 2; }
                pkt::OP_INDIRECT => {
                    assert_eq!(i % 8, 2, "INDIRECT must end on an 8-dword boundary");
                    let a = q(1);
                    assert_eq!(a % 32, 0);
                    let n = w(3) as u64;
                    let ib: Vec<u32> = (0..n).map(|k| self.read_u32(a + k * 4)).collect();
                    self.exec_sdma(&ib);
                    i += 6;
                }
                o => { self.unknown.push(format!("sdma op {o}")); i += 1; }
            }
        }
    }

    fn doorbell(&mut self, index: u32, value: u64) {
        self.doorbells.push((index, value));
        let gdb = self.reg(gc(greg::CP_RB_DOORBELL_CONTROL));
        if gdb & greg::DOORBELL_EN != 0 && gdb >> 2 & 0x3ff_ffff == index {
            return self.run_gfx(value);
        }
        let sdb = self.reg(gc(sreg::DOORBELL));
        let sdo = self.reg(gc(sreg::DOORBELL_OFFSET)) >> 2 & 0x3ff_ffff;
        if sdb & sreg::DOORBELL_ENABLE != 0 && sdo == index {
            return self.run_sdma(value);
        }
        if let Some(q) = self.kiq.filter(|q| q.doorbell == index) {
            if self.mes_running(1) { let q = self.run_queue(q, Engine::Kiq); self.kiq = Some(q); }
            return;
        }
        if let Some(q) = self.sched.filter(|q| q.doorbell == index) {
            if self.mes_running(0) { let q = self.run_queue(q, Engine::Mes); self.sched = Some(q); }
            return;
        }
        if let Some(k) = self.compute.iter().position(|q| q.doorbell == index) {
            let q = self.run_queue(self.compute[k], Engine::Compute);
            self.compute[k] = q;
            return;
        }
        self.unknown.push(format!("doorbell {index:#x} goes nowhere"));
    }

    /// The KIQ becomes a queue when the driver writes CP_HQD_ACTIVE = 1 for
    /// ME 3 pipe 1 with a valid set of HQD registers.
    fn hqd_active(&mut self, sel: (u32, u32, u32)) {
        if sel != (3, 1, 0) { return; }
        let g = |s: &Self, r| s.hqd_reg(3, 1, 0, r);
        let base = ((g(self, mes::reg::CP_HQD_PQ_BASE_HI) as u64) << 32 | g(self, mes::reg::CP_HQD_PQ_BASE) as u64) << 8;
        let dwords = 2u32 << (g(self, mes::reg::CP_HQD_PQ_CONTROL) & 0x3f);
        let rptr_addr = (g(self, mes::reg::CP_HQD_PQ_RPTR_REPORT_ADDR_HI) as u64) << 32 | g(self, mes::reg::CP_HQD_PQ_RPTR_REPORT_ADDR) as u64;
        let wptr_addr = (g(self, mes::reg::CP_HQD_PQ_WPTR_POLL_ADDR_HI) as u64) << 32 | g(self, mes::reg::CP_HQD_PQ_WPTR_POLL_ADDR) as u64;
        let dbc = g(self, mes::reg::CP_HQD_PQ_DOORBELL_CONTROL);
        let sched = self.reg(gc(mes::reg::RLC_CP_SCHEDULERS)) & 0xff;
        assert_eq!(sched, 0x80 | 3 << 5 | 1 << 3, "RLC does not know the KIQ");
        if dbc & (1 << 30) != 0 {
            self.kiq = Some(Queue { base, dwords, rptr_addr, wptr_addr, doorbell: dbc >> 2 & 0x3ff_ffff, rptr: 0, pipe: 1, queue: 0 });
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Engine { Gfx, Compute, Kiq, Mes }

impl Mmio for Gpu {
    fn read(&mut self, off: u32) -> u32 {
        let sel = self.sel();
        if in_hqd_window(off) || off == gc(mes::reg::CP_MES_PRGRM_CNTR_START) || off == gc(mes::reg::CP_MES_PRGRM_CNTR_START_HI) {
            return self.hqd.get(&sel).and_then(|h| h.get(&off)).copied().unwrap_or(0);
        }
        if off == gc(mes::reg::CP_MES_GP3_LO) && sel.0 == 3 { return self.mes_version; }
        self.reg(off)
    }
    fn write(&mut self, off: u32, v: u32) {
        let sel = self.sel();
        if in_hqd_window(off) || off == gc(mes::reg::CP_MES_PRGRM_CNTR_START) || off == gc(mes::reg::CP_MES_PRGRM_CNTR_START_HI) {
            self.hqd.entry(sel).or_default().insert(off, v);
            if off == gc(mes::reg::CP_HQD_ACTIVE) && v == 1 { self.hqd_active(sel); }
            return;
        }
        self.regs.insert(off, v);
        if off == gc(greg::CP_RB0_WPTR_HI) {
            let w = self.reg(gc(greg::CP_RB0_WPTR)) as u64 | (v as u64) << 32;
            if self.reg(gc(greg::CP_RB_DOORBELL_CONTROL)) & greg::DOORBELL_EN == 0 { self.run_gfx(w); }
        }
    }
}

impl GpuMem for Gpu {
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

/// Register BAR, memory and doorbell BAR views of one simulated GPU.
pub struct Bar(pub Rc<RefCell<Gpu>>);
pub struct Ram(pub Rc<RefCell<Gpu>>);
pub struct Bell(pub Rc<RefCell<Gpu>>);
impl Mmio for Bar {
    fn read(&mut self, o: u32) -> u32 { Mmio::read(&mut *self.0.borrow_mut(), o) }
    fn write(&mut self, o: u32, v: u32) { Mmio::write(&mut *self.0.borrow_mut(), o, v) }
}
impl GpuMem for Ram {
    fn write(&mut self, a: u64, b: &[u8]) { GpuMem::write(&mut *self.0.borrow_mut(), a, b) }
    fn read(&mut self, a: u64, o: &mut [u8]) { GpuMem::read(&mut *self.0.borrow_mut(), a, o) }
}
impl Doorbells for Bell {
    fn write64(&mut self, i: u32, v: u64) { self.0.borrow_mut().doorbell(i, v) }
}

pub fn run<T>(gpu: &mut Gpu, f: impl FnOnce(&mut Bar, &mut Ram, &mut Bell) -> T) -> T {
    let shared = Rc::new(RefCell::new(std::mem::take(gpu)));
    let out = f(&mut Bar(shared.clone()), &mut Ram(shared.clone()), &mut Bell(shared.clone()));
    *gpu = Rc::try_unwrap(shared).ok().unwrap().into_inner();
    out
}
