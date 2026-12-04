// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The whole GSP-RM boot against a simulated GA104: the simulation checks
//! what real hardware checks (signatures patched where the boot ROM looks,
//! FWSEC told to run FRTS at the right place, Booter handed a valid
//! `GspFwWprMeta` whose radix3 table really maps the GSP-RM image, the first
//! RPCs queued with good checksums) and answers like the GPU would.
mod common;
use common::*;
use sex_gpu_nv::boot::{self, Config, Firmware, Memory, Step};
use sex_gpu_nv::regs::{self, falcon as F};
use sex_gpu_nv::{chip::Chip, msgq, rm, rpc, Clock, Dma, Error, Mmio};
use std::collections::HashMap;

const ARENA_BUS: u64 = 0x2_0000_0000;

struct Falcon { imem: Vec<u8>, dmem: Vec<u8>, ran: u32 }
impl Falcon { fn new() -> Self { Falcon { imem: vec![0; 0x10000], dmem: vec![0; 0x10000], ran: 0 } } }

struct Sim {
    regs: HashMap<u32, u32>,
    rom: Vec<u8>,
    arena: *mut u8,
    arena_len: usize,
    gsp: Falcon,
    sec2: Falcon,
    rm_image: Vec<u8>,
    doorbells: u32,
    fwsec_fuse: u32,
    fail_booter: bool,
    init_status: Option<u32>,
    notes: Vec<String>,
    /// After Booter: where the queues are, our next message slot, GSP's command read index.
    shm: u64,
    msg_slot: u32,
    cmd_read: u32,
    cmd_seq: u32,
    /// RM objects GSP-RM holds (handle, class) and every RPC function it answered.
    display_instance: Option<u64>,
    edid_size: u32,
    edid_reads: u32,
    hdmi_720p: bool,
    display_ip: u32,
    objects: Vec<(u32, u32)>,
    calls: Vec<u32>,
    lifecycle: Vec<u32>,
    free_requests: Vec<u32>,
    fail_step: usize,
    copy_dma: Option<u64>,
    coherent_copy: bool,
    coherent_vram: Option<[Vec<u8>; 2]>,
    exit_reply: Option<(u32, u32)>, // RPC status and subsequent mailbox value
}

impl Sim {
    fn run_coherent_copy(&mut self, bus: u64, token: u32) {
        let pass = u32::from(self.objects.contains(&(0x90fe0003, 0x90f1)));
        let window = 0x400000 + pass * 0x200000;
        let userd = if self.coherent_vram.is_some() {
            assert_eq!(token, 0x10000 + pass * 8);
            bus + 0xd000
        } else {
            assert_eq!(token, 0x1234);
            bus + 0xd400
        };
        assert_eq!(r32(self.bus(userd + 0x8c, 4), 0), 1, "coherent GP_PUT precedes doorbell");
        let count = if self.coherent_vram.is_some() { 30 } else { 21 };
        assert_eq!(r64(self.bus(bus + 0x3000, 8), 0), (count as u64) << 42 | u64::from(window + 0x4000));
        let packet = self.bus(bus + 0x4000, count * 4);
        let words = (0..count).map(|i| r32(packet, i * 4)).collect::<Vec<_>>();
        let bytes = self.coherent_vram.as_ref().map_or(64, |vram| vram[pass as usize].len());
        if self.coherent_vram.is_some() {
            assert_eq!(words, [
                0x20018000, 0xc7b5,
                0x20048100, 0, window + 0x40, 0, window + 0x5000, 0x20018106, bytes as u32, 0x200180c0, 0x0400_0186,
                0x20038090, 0, window + 0x2000, 1,
                0x20048100, 0, window + 0x5000, 0, window + 0x1040, 0x20018106, bytes as u32, 0x200180c0, 0x0400_018e,
                0x20038090, 0, window + 0x2004, 2, 0x200180c0, 0x0400000c,
            ]);
        } else {
            assert_eq!(words, [
                0x20018000, 0xc7b5,
                0x20038090, 0, 0x402000, 1,
                0x20048100, 0, 0x400040, 0, 0x401040, 0x20018106, 64, 0x200180c0, 0x0400_018e,
                0x20038090, 0, 0x402004, 2, 0x200180c0, 0x0400000c,
            ]);
        }
        let entry = |page: u64, offset| r64(self.bus(bus + page + offset, 8), 0);
        for (page, offset, child) in [(0xb000, 0, 0xa000), (0xa000, 0, 0x9000),
                                      (0x9000, 0, 0x8000), (0x8000, 40 + pass as u64 * 16, 0x7000)] {
            assert_eq!(entry(page, offset), ((bus + child) >> 4) | 0xc);
        }
        for (slot, flags) in [(0, 0xcd), (1, 0x8d), (2, 0x8d), (3, 0xcd), (4, 0xcd)] {
            assert_eq!(entry(0x7000, slot * 8), ((bus + slot * 0x1000) >> 4) | flags);
        }
        let source = self.bus(bus + 64, bytes).to_vec();
        let bounce_pte = entry(0x7000, 5 * 8);
        let copied = if let Some(vram) = &mut self.coherent_vram {
            assert!(self.objects.contains(&(0x8200_c001, 0x82)));
            assert_eq!(bounce_pte, 0x180081 + u64::from(pass) * 0x100, "local PTE points at the pass-owned VRAM page");
            vram[pass as usize].copy_from_slice(&source);
            vram[pass as usize].clone()
        } else {
            assert_eq!(bounce_pte, 0, "no round-trip bounce mapping");
            source
        };
        self.bus_mut(bus + 0x1040, bytes).copy_from_slice(&copied);
        w32(self.bus_mut(userd + 0x88, 4), 0, 1);
        w32(self.bus_mut(bus + 0x2000, 4), 0, 1);
        self.notes.push("coherent copy completed".into());
    }

    fn run_copy_probe(&mut self, bus: u64, token: u32) {
        assert_eq!(token, 0x1234);
        assert_eq!(self.reg(0x180648c), 1, "GP_PUT must precede the doorbell");
        assert_eq!(self.reg(0x1700), 0, "PRAMIN selector restored before doorbell");
        let page_entry = |page: u32, off: u32| {
            u64::from(self.reg(page + off)) | (u64::from(self.reg(page + off + 4)) << 32)
        };
        assert_eq!(page_entry(0x1804000, 0), 0x180302);
        assert_eq!(page_entry(0x1803000, 0), 0x180202);
        assert_eq!(page_entry(0x1802000, 0), 0x180102);
        assert_eq!(page_entry(0x1801000, 2 * 16 + 8), 0x180002);
        assert_eq!(page_entry(0x1800000, 3 * 8), ((bus + 0x3000) >> 4) | 0xcd);
        assert_eq!(page_entry(0x1800000, 5 * 8), 0x180781);
        let entry = r64(self.bus(bus + 0x3000, 8), 0);
        assert_eq!(entry, (30u64 << 42) | 0x404000);
        let packet = self.bus(bus + 0x4000, 30 * 4);
        let words = (0..30).map(|i| r32(packet, i * 4)).collect::<Vec<_>>();
        assert_eq!(words, [
            0x20018000, 0xc7b5,
            0x20048100, 0, 0x400040, 0, 0x405000, 0x20018106, 64, 0x200180c0, 0x0400_0186,
            0x20038090, 0, 0x402000, 1,
            0x20048100, 0, 0x405000, 0, 0x401040, 0x20018106, 64, 0x200180c0, 0x0400_018e,
            0x20038090, 0, 0x402004, 2, 0x200180c0, 0x0400000c,
        ]);
        if self.fail_step != 9 {
            self.regs.insert(0x1806488, 1); // C56F USERD GP_GET
        }
        if self.fail_step == 6 { return; }

        let outbound: [u8; 64] = self.bus(bus + 64, 64).try_into().unwrap();
        for (index, word) in outbound.chunks_exact(4).enumerate() {
            self.regs.insert(0x1807000 + index as u32 * 4, u32::from_le_bytes(word.try_into().unwrap()));
        }
        let mut inbound = [0; 64];
        for (index, word) in inbound.chunks_exact_mut(4).enumerate() {
            word.copy_from_slice(&self.reg(0x1807000 + index as u32 * 4).to_le_bytes());
        }
        self.bus_mut(bus + 0x1000 + 64, 64).copy_from_slice(&inbound);
        w32(self.bus_mut(bus + 0x2000, 4), 0, 1);
        w32(self.bus_mut(bus + 0x2004, 4), 0, 2);
        self.notes.push("copy probe completed".into());
        if self.fail_step == 8 {
            self.gsp_send(rpc::EV_MMU_FAULT_QUEUED, &[]);
        }
    }

    fn bus(&self, addr: u64, len: usize) -> &[u8] {
        let o = (addr - ARENA_BUS) as usize;
        assert!(o + len <= self.arena_len, "DMA outside system memory: {addr:#x}+{len:#x}");
        // SAFETY: test-only view of the arena the boot borrows; reads are
        // volatile-equivalent because each one goes through a fresh slice.
        unsafe { std::slice::from_raw_parts(self.arena.add(o), len) }
    }
    fn bus_mut(&mut self, addr: u64, len: usize) -> &mut [u8] {
        let o = (addr - ARENA_BUS) as usize;
        assert!(o + len <= self.arena_len);
        unsafe { std::slice::from_raw_parts_mut(self.arena.add(o), len) }
    }
    fn reg(&self, a: u32) -> u32 { *self.regs.get(&a).unwrap_or(&0) }
    fn which(&self, a: u32) -> Option<(u32, u32)> {
        for b in [regs::GSP_BASE, regs::SEC2_BASE] { if (b..b + 0x2000).contains(&a) { return Some((b, a - b)); } }
        None
    }

    fn dma(&mut self, base: u32) {
        let f = |r| self.reg(base + r);
        let cmd = f(F::DMATRFCMD);
        let src = ((f(F::DMATRFBASE) as u64) << 8) + f(F::DMATRFFBOFFS) as u64;
        let dst = f(F::DMATRFMOFFS) as usize;
        assert_eq!((cmd >> 8) & 7, 6, "256-byte transfers");
        assert_eq!(self.reg(base + F::FBIF_TRANSCFG0) & 7, 5, "physical sysmem context");
        let data = self.bus(src, 256).to_vec();
        let fal = if base == regs::GSP_BASE { &mut self.gsp } else { &mut self.sec2 };
        let mem = if cmd & 0x10 != 0 { &mut fal.imem } else { &mut fal.dmem };
        mem[dst..dst + 256].copy_from_slice(&data);
    }

    fn start(&mut self, base: u32) {
        assert_eq!(self.reg(base + F::ADDR2 + F::BROM_MOD_SEL), 1, "heavy-secure boot goes through the boot ROM");
        if base == regs::GSP_BASE { self.run_fwsec() } else { self.run_booter() }
        let c = self.reg(base + F::CPUCTL);
        self.regs.insert(base + F::CPUCTL, c | F::CPUCTL_HALTED);
    }

    fn run_fwsec(&mut self) {
        self.gsp.ran += 1;
        let a2 = regs::GSP_BASE + F::ADDR2;
        assert_eq!((self.reg(a2 + F::BROM_ENGIDMASK), self.reg(a2 + F::BROM_CURR_UCODE_ID)), (0x400, 1));
        let pkc = self.reg(a2 + F::BROM_PARAADDR0) as usize;
        assert_eq!(pkc, FWSEC_PKC);
        let want = if self.fwsec_fuse == 0 { 0xa0 } else { 0xa1 };
        assert!(self.gsp.dmem[pkc..pkc + SIG].iter().all(|&b| b == want), "FWSEC signature for the fuse");
        assert_eq!(self.gsp.imem[0], 0x5a, "FWSEC code in IMEM");
        let d = &self.gsp.dmem;
        if r32(d, FWSEC_MAPPER + 0x2c) == 0x19 {
            assert_eq!(self.calls.last(), Some(&rpc::FN_UNLOADING_GUEST_DRIVER));
            assert_eq!(r32(d, FWSEC_CMDBUF + 20), 2);
            self.notes.push("fwsec sb".into());
            self.regs.insert(regs::GSP_BASE + F::MAILBOX0, 0);
            return;
        }
        assert_eq!(r32(d, FWSEC_MAPPER + 0x2c), 0x15, "FRTS command");
        let cb = FWSEC_CMDBUF + 24;
        let (addr, size) = ((r32(d, cb + 8) as u64) << 12, (r32(d, cb + 12) as u64) << 12);
        assert_eq!(size, 0x10_0000);
        assert_eq!(addr, (8u64 << 30) - 0x20_0000);
        // WPR2 = [heap bottom .. FRTS end); FWSEC only knows FRTS, so the lo
        // bound here is a stand-in, as on hardware the RM computes the rest.
        self.regs.insert(regs::PFB_WPR2_ADDR_LO, (((addr - (160 << 20)) >> 12) << 4) as u32);
        self.regs.insert(regs::PFB_WPR2_ADDR_HI, (((addr + size - 0x1000) >> 12) << 4) as u32);
        self.regs.insert(regs::GSP_BASE + F::MAILBOX0, 0);
        self.notes.push(format!("fwsec frts at {addr:#x}"));
    }

    fn run_booter(&mut self) {
        self.sec2.ran += 1;
        let a2 = regs::SEC2_BASE + F::ADDR2;
        assert_eq!((self.reg(a2 + F::BROM_ENGIDMASK), self.reg(a2 + F::BROM_CURR_UCODE_ID)), (1, 3));
        let sign = self.reg(a2 + F::BROM_PARAADDR0) as usize;
        assert!(self.sec2.dmem[sign..sign + SIG].iter().all(|&b| b == 0xb0), "Booter signature for fuse 1");
        // Booter gets GspFwWprMeta's address in the mailboxes (or 0xff/0xff for non-SR booter_unload).
        let meta_bus = self.reg(regs::SEC2_BASE + F::MAILBOX0) as u64 | (self.reg(regs::SEC2_BASE + F::MAILBOX1) as u64) << 32;
        if meta_bus == 0x0000_00ff_0000_00ff {
            self.regs.insert(regs::SEC2_BASE + F::MAILBOX0, 0);
            if self.notes.last().map(String::as_str) == Some("fwsec sb") {
                self.notes.push("driver exit booter unload".into());
                if !self.fail_booter {
                    self.regs.insert(regs::PFB_WPR2_ADDR_HI, 0);
                    self.shm = 0; // This firmware incarnation no longer handles doorbells.
                    if self.fail_step == 120 {
                        // Simulate silent-zero PCIe link drop right as WPR2 reads 0.
                        self.regs.insert(regs::PMC_BOOT_0, 0);
                    } else if self.fail_step == 121 {
                        // Simulate GSP RISC-V still reporting ACTIVE despite WPR2 == 0.
                        self.regs.insert(regs::GSP_BASE + F::ADDR2 + F::RISCV_CPUCTL, F::RISCV_CPUCTL_ACTIVE);
                    }
                }
            } else {
                if !self.fail_booter {
                    self.regs.insert(regs::PFB_WPR2_ADDR_LO, 0);
                    self.regs.insert(regs::PFB_WPR2_ADDR_HI, 0);
                    self.notes.push("booter_unload cleared wpr2".into());
                }
            }
            return;
        }
        let meta = self.bus(meta_bus, 256).to_vec();
        assert_eq!(r64(&meta, 0), 0xdc3aae21371a60b3, "WPR meta magic");
        assert!(self.reg(regs::PFB_WPR2_ADDR_HI) != 0, "FWSEC ran first");
        // Walk radix3 and compare every page with the GSP-RM image.
        let (l0, size) = (r64(&meta, 16), r64(&meta, 24) as usize);
        let l1 = r64(self.bus(l0, 8), 0);
        let pages = size.div_ceil(4096);
        for p in 0..pages {
            let l2 = r64(self.bus(l1 + (p / 512 * 8) as u64, 8), 0);
            let page = r64(self.bus(l2 + (p % 512 * 8) as u64, 8), 0);
            assert_eq!(self.bus(page, 4096), &self.rm_image[p * 4096..(p + 1) * 4096], "radix3 page {p}");
        }
        assert!(self.bus(r64(&meta, 72), r64(&meta, 80) as usize).iter().all(|&b| b == 0x5e), "GSP-RM signature");
        assert_eq!(r64(&meta, 40), 0x1000, "bootloader size");
        assert!(self.bus(r64(&meta, 32), 0x1000).iter().all(|&b| b == 0x11), "bootloader image");
        // GSP must be in RISC-V mode, pointing at LibOS args.
        assert_eq!(self.reg(regs::GSP_BASE + F::ADDR2 + F::RISCV_BCR_CTRL) & 0x111, 0x111);
        let libos = self.reg(regs::GSP_BASE + F::MAILBOX0) as u64 | (self.reg(regs::GSP_BASE + F::MAILBOX1) as u64) << 32;
        let args = self.bus(libos, 128).to_vec();
        let names: Vec<u64> = (0..4).map(|i| r64(&args, i * 32)).collect();
        assert_eq!(names, ["LOGINIT", "LOGINTR", "LOGRM", "RMARGS"].map(sex_gpu_nv::libos::id8));
        let rmargs = self.bus(r64(&args, 3 * 32 + 8), 80).to_vec();
        let shm = r64(&rmargs, 0);
        let l = msgq::shared_layout();
        assert_eq!((r32(&rmargs, 8), r64(&rmargs, 16) as usize, r64(&rmargs, 24) as usize), (l.pte_count, l.cmdq_off, l.msgq_off));
        let q = self.bus(shm, l.total).to_vec();
        let initial_put = r32(&q, l.cmdq_off + 16);
        assert!(initial_put == 0 || initial_put == 2);
        assert_eq!(r32(&q, l.msgq_off + 16), 0, "fresh firmware receives an empty message queue");
        if self.fail_booter { self.regs.insert(regs::SEC2_BASE + F::MAILBOX0, 0xbad); return; }
        self.regs.insert(regs::SEC2_BASE + F::MAILBOX0, 0);
        self.regs.insert(regs::GSP_BASE + F::ADDR2 + F::RISCV_CPUCTL, F::RISCV_CPUCTL_ACTIVE);
        self.shm = shm;
        if initial_put == 0 {
            let entries = l.cmdq_off + msgq::PAGE;
            assert!(q[entries..entries + 2 * msgq::PAGE].iter().all(|&byte| byte == 0));
            self.cmd_read = 0;
            self.cmd_seq = 0;
            self.notes.push("gsp started with an empty command queue".into());
        } else {
            self.start_gsp_init();
        }
    }

    fn start_gsp_init(&mut self) {
        let l = msgq::shared_layout();
        let q = self.bus(self.shm, l.total).to_vec();
        assert_eq!(r32(&q, l.cmdq_off + 16), 2, "two command elements");
        for (slot, f) in [(0usize, rpc::FN_GSP_SET_SYSTEM_INFO), (1, rpc::FN_SET_REGISTRY)] {
            let e = &q[l.cmdq_off + 0x1000 + slot * 0x1000..][..0x1000];
            assert_eq!(msgq::checksum(e), 0);
            assert_eq!((r32(e, 36), r32(e, 40), &e[52..56], r32(e, 60)), (slot as u32, 1, &b"VRPC"[..], f));
        }
        assert!(self.doorbells >= 1);
        // GSP-RM starts, asks for a sequencer run, then says it is ready.
        let mut seq = vec![0u8; 40 + 6 * 4];
        w32(&mut seq, 0, 16); w32(&mut seq, 4, 5);
        let cmd = [0u32, 0x1234, 0xcafe, 3, 5, 0];
        for (i, v) in cmd.iter().enumerate() { w32(&mut seq, 40 + i * 4, *v); }
        self.msg_slot = 0;
        self.cmd_read = 2;
        self.cmd_seq = 2;
        self.gsp_send(0x100c, b"log line");
        self.gsp_send(rpc::EV_GSP_RUN_CPU_SEQUENCER, &seq);
        if let Some(status) = self.init_status {
            let at = self.shm + (msgq::shared_layout().msgq_off + 0x1000 + self.msg_slot as usize * 0x1000) as u64;
            self.gsp_send(rpc::EV_GSP_INIT_DONE, &[0u8; 8]);
            w32(self.bus_mut(at + (msgq::ELEM_HDR + 16) as u64, 4), 0, status);
        }
    }

    /// GSP-RM after INIT_DONE: answer each command the driver queued.
    fn serve_rm(&mut self) {
        let l = msgq::shared_layout();
        let shm = self.shm;
        let wptr = r32(self.bus(shm + l.cmdq_off as u64 + 16, 4), 0) % msgq::ENTRIES;
        while self.cmd_read != wptr {
            let e = self.bus(shm + (l.cmdq_off + 0x1000 + self.cmd_read as usize * 0x1000) as u64, 0x1000).to_vec();
            assert_eq!(msgq::checksum(&e), 0, "command checksum");
            assert_eq!(r32(&e, 40), 1, "one-page commands");
            assert_eq!(r32(&e, 36), self.cmd_seq, "command sequence numbers continue the boot's");
            let (function, len) = (r32(&e, 60), r32(&e, 56) as usize - 32);
            let body = e[80..80 + len].to_vec();
            self.cmd_read = (self.cmd_read + 1) % msgq::ENTRIES;
            self.cmd_seq = self.cmd_seq.wrapping_add(1);
            let at = shm + l.msgq_off as u64 + 32;
            let read = self.cmd_read;
            w32(self.bus_mut(at, 4), 0, read);
            self.calls.push(function);
            self.answer(function, body);
        }
    }

    fn answer(&mut self, function: u32, mut body: Vec<u8>) {
        match function {
            sex_gpu_nv::memory_list::FUNCTION => {
                assert_eq!(body.len(), 120);
                assert_eq!(r32(&body, 0), rm::CLIENT);
                assert_eq!(r32(&body, 4), rm::DEVICE);
                assert_eq!(r32(&body, 8), 0x8200_c001);
                assert_eq!(r32(&body, 12), 0x82);
                assert_eq!(r32(&body, 40), 8);
                for i in 0..8 {
                    assert_eq!(r64(&body, 56 + i * 8), 0x1800 + i as u64);
                }
                self.objects.push((0x8200_c001, 0x82));
                match self.fail_step {
                    1 => self.gsp_send(function, &body[..56]),
                    2 => {
                        self.gsp_send(rpc::EV_MMU_FAULT_QUEUED, &[]);
                        self.gsp_send(function, &[]);
                    }
                    _ => self.gsp_send(function, &[]),
                }
            }
            rm::FN_GET_GSP_STATIC_INFO => {
                assert_eq!(body.len(), rm::STATIC_INFO_SIZE);
                // Interleaved notices and a sequencer script before the answer.
                self.gsp_send(rpc::EV_OS_ERROR_LOG, b"note");
                let mut seq = vec![0u8; 40 + 3 * 4];
                w32(&mut seq, 0, 16); w32(&mut seq, 4, 3); // buffer size, dwords written
                for (i, v) in [0u32, 0x4444, 7].iter().enumerate() { w32(&mut seq, 40 + i * 4, *v); }
                self.gsp_send(rpc::EV_GSP_RUN_CPU_SEQUENCER, &seq);
                let b = &mut body;
                let name = b"NVIDIA GeForce RTX 3070 Laptop GPU";
                b[1820..1820 + name.len()].copy_from_slice(name);
                b[1884..1884 + 5].copy_from_slice(b"GA104");
                w32(b, 292, 0b11111); // 5 GPCs
                for g in 0..5 { w32(b, 296 + g * 8 + 4, 0b1111); }
                w32(b, 840, 2); // FB regions: usable 0..7.5 GiB, then a reserved one
                b[848 + 28] = 1; b[848 + 29] = 1; // compressed and ISO-capable
                w64(b, 848, 0); w64(b, 856, (7u64 << 30) + (1 << 29) - 1);
                w64(b, 896, 7u64 << 30 | 1 << 29); w64(b, 904, (8u64 << 30) - 1); w64(b, 912, 1);
                w64(b, 1752, 8 << 30); w32(b, 1764, 256); w32(b, 1768, 8); w32(b, 1776, 4 << 20);
                b[2084] = 1; b[2104] = 1; w32(b, 2108, 0x1028); w32(b, 2112, 0x0a4a);
                w64(b, 2088, 0x1_2000_0000);
                w32(b, 2152, 0xc1e0_0004); w32(b, 2156, 0xcaf0_0001); w32(b, 2160, 0xcaf0_0002);
                self.objects.push((0xcaf0_0002, rm::NV20_SUBDEVICE_0));
                self.gsp_send(function, &body);
            }
            rm::FN_GSP_RM_ALLOC => {
                let (client, parent, object, class) = (r32(&body, 0), r32(&body, 4), r32(&body, 8), r32(&body, 12));
                assert_eq!(r32(&body, 20) as usize, body.len() - rm::ALLOC_HDR, "paramsSize");
                let known_parent = if class == rm::NV01_ROOT {
                    parent == client && object == client
                } else {
                    self.objects.iter().any(|o| o.0 == parent)
                };
                let status = match class {
                    rm::NV01_ROOT => { assert_eq!(r32(&body, 32), object); 0 }
                    rm::NV01_DEVICE_0 => { assert_eq!(r32(&body, 36), client, "hClientShare"); 0 }
                    rm::NV20_SUBDEVICE_0 => 0,
                    0x0040 => {
                        assert_eq!((client, parent, object), (rm::CLIENT, rm::SUBDEVICE, 0x0040_c001));
                        assert_eq!(body.len(), rm::ALLOC_HDR + 120);
                        assert_eq!(r64(&body, rm::ALLOC_HDR + 80), u64::MAX);
                        w64(&mut body, rm::ALLOC_HDR + 80, 0x2000);
                        w64(&mut body, rm::ALLOC_HDR + 88, 0x7fff);
                        0
                    }
                    0x73 if self.display_instance.is_some() || matches!(self.fail_step, 201..=209 | 213..=219 | 225 | 226) => {
                        assert_eq!((client, parent, object), (rm::CLIENT, rm::DEVICE, 0x0073_0000));
                        assert_eq!(body.len(), rm::ALLOC_HDR);
                        0
                    }
                    0xc670 if self.objects.contains(&(0x00730000,0x73)) => {
                        assert_eq!((parent,object,body.len()),(rm::DEVICE,0xc6700000,rm::ALLOC_HDR));
                        0
                    }
                    0xc67d | 0xc67e => {
                        let index = if class == 0xc67d { 0 } else { 2 };
                        assert_eq!((parent,object),(0xc6700000,class<<16 | index));
                        let mut params = [0;32];
                        w32(&mut params,0,index);
                        assert_eq!(&body[rm::ALLOC_HDR..],&params);
                        if self.fail_step == 40 && index == 2 { 0x35 } else { 0 }
                    }
                    rm::FERMI_VASPACE_A => {
                        assert_eq!(class, 0x90f1);
                        let mut params = [0; 48];
                        if (0x90fe_0000..=0x90fe_0003).contains(&object) { params[4] = 8; }
                        assert_eq!(&body[rm::ALLOC_HDR..], &params);
                        if !self.objects.contains(&(parent, rm::NV01_DEVICE_0)) { 0x1e }
                        else if self.objects.iter().any(|o| o.0 == object) { 0x35 }
                        else { 0 }
                    }
                    0xc56f => {
                        let p = &body[rm::ALLOC_HDR..];
                        let mut expected = [0u8; 360];
                        let (flags, channel) = if self.coherent_vram.is_some() {
                            let pass = u32::from(self.objects.contains(&(0x90fe0003, 0x90f1)));
                            (0x200000 + pass * 0x1000, 0xf1f00000 + pass * 8)
                        } else {
                            (0x201210, 0xf1f0000a)
                        };
                        let (ring, vas, instance, userd, method) = match self.copy_dma {
                            Some(bus) if self.coherent_vram.is_some() => {
                                let pass = (channel & 8) >> 3;
                                (0x403000 + pass as u64 * 0x200000, 0x90fe0002 + pass, bus + 0xc000, bus + 0xd000, bus + 0x5000)
                            }
                            Some(bus) if self.coherent_copy => (0x403000, 0x90fe0002, bus + 0xc000, bus + 0xd400, bus + 0x5000),
                            Some(bus) => (0x403000, 0x90fe0000, 0x1805000, 0x1806400, bus + 0x5000),
                            None => (0x12345000, 0x90f10000, 0x2000, 0x4400, 0x19000),
                        };
                        w64(&mut expected, 8, ring);
                        for (off, val) in [(16,512),(20,flags),(28,vas),(128,11),(244,20)] {
                            w32(&mut expected, off, val);
                        }
                        let (space, cache) = if self.coherent_copy { (1, 0) } else { (2, 1) };
                        for (off, base, size, space, cache) in [
                            (144,instance,4096,space,cache),(168,userd,512,space,cache),
                            (192,instance,512,space,cache),(216,method,0x1234,1,0),
                        ] {
                            w64(&mut expected, off, base);
                            w64(&mut expected, off+8, size);
                            w32(&mut expected, off+16, space);
                            w32(&mut expected, off+20, cache);
                        }
                        assert_eq!(p, expected);
                        assert_eq!((client,parent,object),(rm::CLIENT,rm::DEVICE,channel));
                        if !self.objects.contains(&(r32(p,28), rm::FERMI_VASPACE_A)) { 0x1e }
                        else if self.fail_step == 113 { 0x35 }
                        else {
                            if self.fail_step == 119 { w32(&mut body, rm::ALLOC_HDR + 184, 2); }
                            0
                        }
                    }
                    0xc7b5 => {
                        let (channel, copy) = if self.coherent_vram.is_some() {
                            let pass = u32::from(self.objects.contains(&(0x90fe0003, 0x90f1)));
                            (0xf1f00000 + pass * 8, 0x7777 + pass)
                        } else {
                            (0xf1f0000a, 0x7777)
                        };
                        assert_eq!((client,parent,object),(rm::CLIENT,channel,copy));
                        assert_eq!(&body[rm::ALLOC_HDR..], &[1,0,0,0,11,0,0,0]);
                        assert!(self.objects.contains(&(parent,0xc56f)));
                        self.lifecycle.push(class);
                        if self.lifecycle.len() == self.fail_step { 0x35 } else { 0 }
                    }
                    _ => 0x56, // NV_ERR_INVALID_CLASS
                };
                let status = if known_parent { status } else { 0x1e /* NV_ERR_INVALID_OBJECT_PARENT */ };
                if status == 0 { self.objects.push((object, class)); }
                w32(&mut body, 16, status);
                self.gsp_send(function, &body);
            }
            rm::FN_GSP_RM_CONTROL => {
                let (object, cmd) = (r32(&body, 4), r32(&body, 8));
                if cmd == 0x801813 || cmd == 0x801814 {
                    assert_eq!((r32(&body, 0), object), (rm::CLIENT, rm::DEVICE));
                    let p = &body[rm::CONTROL_HDR..];
                    assert_eq!(p.len(), r32(&body, 16) as usize);
                    let va = if cmd == 0x801813 {
                        assert_eq!(p.len(), 32);
                        let root = match self.copy_dma {
                            Some(bus) if self.coherent_copy => bus + 0xb000,
                            Some(_) => 0x1804000,
                            None => 0x123456000,
                        };
                        assert_eq!(r64(p, 0), root);
                        assert_eq!(r32(p, 8), 4);
                        let coh = matches!(r32(p,16), 0x90fe0002 | 0x90fe0003);
                        assert_eq!(r32(p, 12), if coh {9} else {0});
                        assert_eq!(r32(p, 20), 0);
                        assert_eq!(r32(p, 24), u32::from(coh));
                        assert_eq!(r32(p, 28), if coh {u32::MAX} else {0});
                        r32(p, 16)
                    } else {
                        assert_eq!(p.len(), 8);
                        assert_eq!(r32(p, 4), u32::from(matches!(r32(p,0), 0x90fe0002 | 0x90fe0003)));
                        r32(p, 0)
                    };
                    assert!(self.objects.contains(&(va, 0x90f1)));
                    if va == 0x90fe0001 { w32(&mut body, 16, 0); }
                    if cmd == 0x801814 {
                        match self.fail_step {
                            107 => w32(&mut body, 12, 0x35),
                            108 => { body.pop(); }
                            _ => {}
                        }
                    }
                    self.gsp_send(function, &body);
                    return;
                }
                if self.objects.contains(&(object,0xc56f)) {
                    let p = &body[rm::CONTROL_HDR..];
                    assert_eq!(r32(&body,0),rm::CLIENT);
                    assert_eq!(r32(&body,16) as usize,p.len());
                    match cmd {
                        0xa06f0104 => assert_eq!(p,&[11,0,0,0]),
                        0xa06f0103 => assert_eq!(p, if self.lifecycle.last() == Some(&0xa06f0104) { &[1,0] } else { &[0,0] }),
                        0xa06f0112 => {
                            assert_eq!(p, &[0]);
                            self.lifecycle.push(cmd);
                            match self.fail_step {
                                114 => w32(&mut body, 12, 0x35),
                                115 => return, // Missing stop acknowledgement
                                116 => self.gsp_send(rpc::EV_MMU_FAULT_QUEUED, &[]),
                                117 => { body.pop(); }
                                _ => {}
                            }
                            self.gsp_send(function, &body);
                            return;
                        }
                        0xc36f0108 => {
                            assert_eq!(p,&[0;4]);
                            let token = if self.coherent_vram.is_some() { 0 } else { 0x1234 };
                            w32(&mut body,rm::CONTROL_HDR,token);
                        }
                        _ => panic!("unexpected channel control"),
                    }
                    self.lifecycle.push(cmd);
                    if self.lifecycle.len() == self.fail_step { body.pop(); }
                    self.gsp_send(function, &body);
                    return;
                }
                // Stand-in handles for the token control only. No channel is allocated.
                if cmd == rm::CTRL_GPFIFO_GET_WORK_SUBMIT_TOKEN {
                    assert_eq!(r32(&body, 0), rm::CLIENT);
                    assert_eq!((body.len(), r32(&body, 16), r32(&body, 24)), (28, 4, 0));
                    match object {
                        1 => w32(&mut body, 24, 0xfedc_ba98),
                        2 => w32(&mut body, 16, 0),
                        3 => { body.pop(); }
                        4 => body.push(0),
                        5 => w32(&mut body, 4, 6),
                        6 => {}
                        _ => w32(&mut body, 12, 0x22),
                    }
                    self.gsp_send(function, &body);
                    return;
                }
                let status = if cmd == rm::CTRL_INTERNAL_DISPLAY_GET_STATIC_INFO && object == 0xcaf0_0002 {
                    let p = &mut body[rm::CONTROL_HDR..];
                    w32(p, 0, 0x12345678); w32(p, 4, 0xff); p[8] = 1; w32(p, 12, 4); p[16] = 1; w32(p, 24, 0b1);
                    0
                } else if cmd == 0x2080_0a4b && object == 0xcaf0_0002 {
                    assert_eq!(r32(&body, 0), 0xc1e0_0004);
                    assert_eq!(&body[rm::CONTROL_HDR..], &[0; 4]);
                    w32(&mut body, rm::CONTROL_HDR, self.display_ip);
                    0
                } else if cmd == 0x0080_0292 && self.objects.contains(&(object, rm::NV01_DEVICE_0)) {
                    assert_eq!(r32(&body, 0), rm::CLIENT);
                    assert_eq!(r32(&body, 16), 644);
                    let p = &mut body[rm::CONTROL_HDR..];
                    assert_eq!(p, &[0; 644]);
                    w32(p, 0, 3);
                    for (i, class) in [0xc56f, 0xc6b5, 0xc7b5].into_iter().enumerate() {
                        w32(p, 4 + i * 4, class);
                    }
                    0
                } else if cmd == 0x2080_0a5c && object == 0xcaf0_0002 {
                    assert_eq!(r32(&body, 0), 0xc1e0_0004);
                    assert_eq!(r32(&body, 16), 2068);
                    assert_eq!(&body[rm::CONTROL_HDR..], &[0;2068]);
                    let p = &mut body[rm::CONTROL_HDR..];
                    w32(p, 0, 4);
                    for (i, engine) in [49u16, 17, 2, 0x1234].into_iter().enumerate() {
                        let row = 4 + i * 16;
                        p[row..row+2].copy_from_slice(&engine.to_le_bytes());
                        p[row+2..row+4].fill(0xa5); // C padding
                        w32(p,row+4,0x1010);
                        w32(p,row+8,0);
                        w32(p,row+12,u32::MAX);
                    }
                    p[2052..2066].copy_from_slice(&[1,2,3,4,5,6,7,8,9,10,11,12,255,255]);
                    // Vary fixture responses on repeated query in the isolated mock.
                    match self.calls.iter().filter(|&&f| f == 76).count() {
                        2 => w32(p,0,129),
                        3 => {body.pop();}
                        4 => w32(&mut body,16,2067),
                        5 => w32(&mut body,4,rm::SUBDEVICE),
                        6 => w32(&mut body,12,0x56),
                        _ => {}
                    }
                    self.gsp_send(function,&body);
                    return;
                } else if cmd == 0x2080_1112 && object == 0xcaf0_0002 {
                    assert_eq!(r32(&body, 0), 0xc1e0_0004);
                    assert_eq!(r32(&body, 16), 3212);
                    let p = &mut body[rm::CONTROL_HDR..];
                    let base = r32(p, 0);
                    assert!(p[4..].iter().all(|&byte| byte == 0));
                    w32(p, 4, 2);
                    p[8] = u8::from(base == 0 || base == 224);
                    w32(p, 12 + 2 * 4, 1); // graphics, never a copy route
                    w32(p, 112, 0x52);
                    w32(p, 112 + 2 * 4, 9 + u32::from(base != 0));
                    w32(p, 112 + 3 * 4, 4);
                    w32(p, 112 + 11 * 4, 0x90_4000);
                    0
                } else if cmd == 0x2080_2a07 && object == 0xcaf0_0002 {
                    assert_eq!(r32(&body, 0), 0xc1e0_0004);
                    assert_eq!(r32(&body, 16), 8);
                    let p = &mut body[rm::CONTROL_HDR..];
                    assert_eq!(p.len(), 8);
                    assert_eq!(&p[4..], &[0;4]);
                    match r32(p,0) {
                        9 => p[4] = 0x2d, // GRCE plus sysmem
                        10 => p[4] = 0x22, // shared PCE plus sysmem
                        11 => p[4] = 0x0c, // read/write preferences only
                        12 => w32(p, 0, 13),
                        _ => {}
                    }
                    0
                } else if cmd == 0x2080_2a08 && object == 0xcaf0_0002 {
                    assert_eq!(r32(&body, 0), 0xc1e0_0004);
                    assert_eq!(r32(&body, 16), 4);
                    let p = &mut body[rm::CONTROL_HDR..];
                    assert_eq!(p, &[0; 4]);
                    w32(p, 0, 0x1400);
                    0
                } else if cmd == 0x2080_0a58 && object == 0xcaf0_0002 {
                    let p = &body[rm::CONTROL_HDR..];
                    let class = r32(p,28);
                    assert!(class == 0xc67d || class == 0xc67e);
                    let window = class == 0xc67e;
                    assert_eq!((r32(p,0),r64(p,8),r64(p,16),r32(p,24),r32(p,32),p[36]),
                        (1,if window { 0x9000 } else { 0x8000 },4095,1,if window { 2 } else { 0 },1));
                    0
                } else if cmd == 0x2080_0a49 && object == 0xcaf0_0002 {
                    assert_eq!(r32(&body, 0), 0xc1e0_0004);
                    let p = &body[rm::CONTROL_HDR..];
                    assert_eq!(p.len(), 24);
                    assert_eq!((r64(p, 8), r32(p, 16), r32(p, 20)), (65536, 2, 2));
                    self.display_instance = Some(r64(p, 0));
                    0
                } else if object == 0x0073_0000 && self.objects.contains(&(object, 0x73)) {
                    assert_eq!(r32(&body, 0), rm::CLIENT);
                    let p = &mut body[rm::CONTROL_HDR..];
                    match cmd {
                        0x730120 => {
                            assert_eq!(p, &[0; 12]);
                            w32(p, 4, 0x8000_0008);
                        }
                        0x731140 => {
                            assert_ne!(self.fail_step, 205, "detached HDMI must not query DFP");
                            assert_eq!(p.len(), 16);
                            assert_eq!((r32(p, 0), r32(p, 4), r32(p, 8), r32(p, 12)), (0, 8, 0, 0));
                            if self.fail_step == 218 { w32(p, 4, 16); }
                            w32(p, 8, 0x4100);
                            w32(p, 12, 0x20);
                        }
                        0x730245 => {
                            assert!(!matches!(self.fail_step, 205 | 218), "EDID requires a connected, correlated DFP");
                            assert_eq!(p.len(), 2064);
                            assert_eq!((r32(p, 0), r32(p, 4)), (0, 8));
                            assert!(p[8..].iter().all(|b| *b == 0));
                            w32(p, 8, self.edid_size);
                            self.edid_reads += 1;
                            let base = &mut p[16..144];
                            base[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
                            base[8..12].copy_from_slice(&[0x10, 0xac, 0x34, 0x12]); // DEL
                            base[18..21].copy_from_slice(&[1, 4, 0x80]);
                            base[57] = 0xfc;
                            base[59..71].copy_from_slice(b"Test Monitor");
                            base[126] = 1;
                            base[127] = 0u8.wrapping_sub(base.iter().copied().fold(0, u8::wrapping_add));
                            if self.edid_size == 384 { base[127] ^= 1; }
                            let cta = &mut p[144..272];
                            let vic = if self.fail_step == 204 { 1 }
                                else if self.fail_step == 225 && self.edid_reads == 2 { 16 }
                                else if self.hdmi_720p { 4 } else { 16 };
                            cta[..10].copy_from_slice(&[2, 3, 10, 0, 0x41, vic, 0x63, 3, 12, 0]);
                            cta[127] = 0u8.wrapping_sub(cta.iter().copied().fold(0, u8::wrapping_add));
                        }
                        0x730250 => {
                            assert_eq!(p.len(), 72);
                            assert_eq!(r32(p, 0), 0);
                            let id = r32(p, 4);
                            assert!(p[8..].iter().all(|b| *b == 0));
                            if id == 8 || (id == 0x8000_0000 && self.fail_step == 202) {
                                for (offset, value) in [(8, 1), (12, 8), (16, 2), (20, 3), (24, 0x61),
                                                       (28, 4), (32, 7), (36, 0x46), (40, 1), (68, 2)] {
                                    w32(p, offset, value);
                                }
                            } else {
                                w32(p, 16, 5); // Malformed firmware reply.
                            }
                        }
                        0x730126 => {
                            assert_eq!(p.len(), 16);
                            assert_eq!((r32(p, 0), r32(p, 8), r32(p, 12)), (0, 0, 0));
                            let head = r32(p, 4);
                            if matches!(self.fail_step, 206..=209 | 213..=217 | 219) {
                                self.lifecycle.push(head);
                                match (self.fail_step, head) {
                                    (207, 2) => w32(p, 12, 8),
                                    (209, 2) => w32(&mut body, 8, 0x730127),
                                    (214, 2) if self.lifecycle.iter().filter(|&&id| id == 2).count() == 2 =>
                                        w32(p, 12, 16),
                                    (213..=217, 2) => w32(p, 12, 8),
                                    _ => {}
                                }
                            } else if self.hdmi_720p && self.reg(0x680000) == 0 {
                                let active = match (self.fail_step, head) {
                                    (61, 1) => 16,
                                    (62, 3) => 8,
                                    (63, 0) => 16,
                                    _ => 0,
                                };
                                w32(p, 12, active);
                            } else {
                                match head {
                                    0 => w32(p, 12, 0),
                                    1 => w32(p, 12, if matches!(self.fail_step, 46 | 54) { 16 } else { 8 }),
                                    2 => w32(p, 12, if self.reg(0x680000) != 0 { 0 } else { 3 }),
                                    _ if self.reg(0x680000) == 0 => w32(p, 4, 0), // wrong head echoed before commit
                                    _ => {},
                                }
                            }
                        }
                        0x730108 => {
                            assert_eq!(p.len(), 20);
                            assert_eq!(r32(p, 0), 0);
                            assert_eq!(r32(p, 4), 1);
                            assert_eq!(&p[8..], &[0; 12]);
                            let line = match self.fail_step {
                                51 => u32::MAX,
                                52 => { w32(p, 4, 2); 10 }
                                53 => { self.fail_step = 54; 10 }
                                55 => 31,
                                59 => { self.fail_step = 55; 10 }
                                60 => 750,
                                _ => 10,
                            };
                            w32(p, 8, line);
                            if self.fail_step == 57 { body.truncate(rm::CONTROL_HDR + 12); }
                            if self.fail_step == 58 { w32(&mut body, 8, 0x730109); }
                        }
                        0x73028b => {
                            assert_eq!(p.len(), 56);
                            assert_eq!(r32(p, 0), 0);
                            assert!(p[8..].iter().all(|b| *b == 0));
                            match r32(p, 4) {
                                8 | 16 => {
                                    let tmds = r32(p, 4) == 8;
                                    let index = if (self.fail_step == 63 && !tmds)
                                        || (tmds && self.reg(0x680000) != 0) { 1 } else { 3 };
                                    for (at, v) in [(8, index), (12, 2), (16, if tmds { if self.hdmi_720p { 2 } else { 1 } } else { 8 }),
                                            (20, 4), (24, 2), (28, 1), (32, 7), (36, 5)] {
                                        w32(p, at, v);
                                    }
                                    w64(p, 40, 0x1_0000_abcd);
                                    p[48] = tmds as u8;
                                    p[49] = (!tmds) as u8;
                                    if self.fail_step == 215 { w32(p, 4, 16); }
                                    if self.fail_step == 217 && self.lifecycle.iter().filter(|&&id| id == 2).count() == 2 {
                                        w32(p, 8, 2);
                                    }
                                }
                                0x8000_0000 if matches!(self.fail_step, 201..=205 | 218 | 225 | 226) => {
                                    w32(p, 36, if self.fail_step == 202 { 5 } else { 6 });
                                    w32(p, 12, 2);
                                    w32(p, 16, 1);
                                }
                                1 => p[49] = 2,
                                2 => w32(p, 4, 8),
                                _ => body.truncate(rm::CONTROL_HDR + 48),
                            }
                        }
                        0x731152 => {
                            let display = r32(p, 4);
                            if matches!(self.fail_step, 213 | 214 | 216 | 219) {
                                assert_eq!(display, 0, "route inventory must not assign a SOR");
                                self.lifecycle.push(cmd);
                            }
                            if display == 0 {
                                assert_eq!(p, &[0; 80]);
                            } else {
                                assert!(!matches!(self.fail_step, 61..=63 | 201..=205), "SOR assignment must not be reached");
                                let excluded = if self.hdmi_720p { 0xd } else { 1 };
                                assert_eq!(p, &sex_gpu_nv::sor::external_assignment(8, excluded).unwrap());
                            }
                            w32(p, 48, if display != 0 && self.fail_step == 42 { 24 } else { 8 });
                            w32(p, 52, 1);
                            p[72] = if self.fail_step == 219 { 0x10 } else { 1 };
                        }
                        0x730122 => {
                            assert_eq!(p.len(), 16);
                            assert_eq!((r32(p, 0), r32(p, 4), r32(p, 12)), (0, 0, 0));
                            let connected = if self.fail_step == 205
                                || (self.fail_step == 226 && self.edid_reads >= 2) {
                                0
                            } else { r32(p, 8) & 8 };
                            w32(p, 8, connected);
                            if self.fail_step == 206 { w32(p, 0, 1); }
                            if self.fail_step == 207 { w32(p, 8, connected | 16); }
                        }
                        0x730273 | 0x730293 => {
                            assert_eq!(p.len(), 12);
                            assert_eq!((r32(p, 0), r32(p, 4), r32(p, 8)), (0, 8, u32::from(cmd == 0x730273)));
                            self.lifecycle.push(cmd);
                        }
                        0x730288 => {
                            let (vic, checksum) = if self.hdmi_720p { (4, 0x31) } else { (16, 0x25) };
                            let mut expected = [0; 60];
                            expected[4] = 8;
                            expected[8] = 1;
                            expected[12] = 17;
                            expected[21..29].copy_from_slice(&[0x82, 2, 13, checksum, 0x12, 0x28, 0, vic]);
                            assert_eq!(p, &expected);
                            self.lifecycle.push(cmd);
                        }
                        _ => panic!("unexpected display control {cmd:#x}"),
                    }
                    if matches!((cmd, self.fail_step), (0x730293, 43) | (0x730288, 47) | (0x730108, 56)) { 0x56 } else { 0 }
                } else { 0x22 }; // NV_ERR_NOT_SUPPORTED
                w32(&mut body, 12, status);
                self.gsp_send(function, &body);
            }
            rm::FN_FREE => {
                let object = r32(&body, 8);
                assert_eq!(body.len(),16);
                assert_eq!(r32(&body,4),0);
                assert_eq!(r32(&body,12),0);
                self.free_requests.push(object);
                if object == rm::DEVICE && self.fail_step == 101 {
                    w32(&mut body, 12, 0x35);
                    self.gsp_send(function, &body);
                    return;
                }
                if object == rm::DEVICE && self.fail_step == 122 {
                    // Simulate uncertain header-only RM_FREE reply during close_device_and_unload.
                    self.gsp_send(function, &[]);
                    return;
                }
                if self.fail_step == 102 && object == rm::SUBDEVICE {
                    self.gsp_send(rpc::EV_MMU_FAULT_QUEUED,&[]);
                }
                match (self.fail_step, object) {
                    (220, 0x0040_c001) => body.clear(),
                    (221, 0x0040_c001) => w32(&mut body, 8, 0x0040_c002),
                    (222, 0x0040_c001) => {
                        w32(&mut body, 12, 0x35);
                        self.gsp_send(function, &body);
                        return;
                    }
                    (223, 0x0040_c001) => return,
                    (224, 0x0040_c001) => self.gsp_send(rpc::EV_MMU_FAULT_QUEUED, &[]),
                    (225, 0x8200_c001) => body.clear(),
                    (226, 0x8200_c001) => w32(&mut body, 8, 0x8200_c002),
                    (227, 0x8200_c001) => {
                        w32(&mut body, 12, 0x35);
                        self.gsp_send(function, &body);
                        return;
                    }
                    (228, 0x8200_c001) => return,
                    (229, 0x8200_c001) => self.gsp_send(rpc::EV_MMU_FAULT_QUEUED, &[]),
                    (104, 0x7777) | (105, 0xf1f0000a) | (203 | 208 | 216, 0x0073_0000) => {
                        w32(&mut body, 12, 0x35);
                        self.gsp_send(function, &body);
                        return;
                    }
                    (106, 0x7777) | (109, 0x90fe0002) => body.clear(),
                    (118, 0x7777) => self.gsp_send(rpc::EV_MMU_FAULT_QUEUED, &[]),
                    (110, 0x90fe0000) => {
                        w32(&mut body, 12, 0x35);
                        self.gsp_send(function, &body);
                        return;
                    }
                    (111, 0x90fe0000) => w32(&mut body, 8, 0x90fe0002),
                    (112, 0x90fe0000) => return,
                    _ => {}
                }
                match object {
                    0xffff0001 => body.clear(),
                    0xffff0002 => { body.pop(); }
                    0xffff0003 => body.push(0),
                    0xffff0004 => w32(&mut body,0,1),
                    0xffff0005 => w32(&mut body,4,1),
                    0xffff0006 => w32(&mut body,8,1),
                    0xffff0007 => w32(&mut body,12,0x35),
                    _ => {}
                }
                self.objects.retain(|o| o.0 != object);
                self.gsp_send(function, &body);
            }
            rpc::FN_UNLOADING_GUEST_DRIVER => {
                assert_eq!(body, [0; 8], "native DRIVER_EXIT payload");
                if let Some((status, mailbox)) = self.exit_reply {
                    let at = self.shm + (msgq::shared_layout().msgq_off + 0x1000
                                          + self.msg_slot as usize * 0x1000) as u64;
                    self.gsp_send(function, &[]);
                    w32(self.bus_mut(at + 64, 4), 0, status);
                    self.regs.insert(regs::GSP_BASE + F::MAILBOX0, mailbox);
                    if self.fail_step == 103 { self.gsp_send(rpc::EV_MMU_FAULT_QUEUED,&[]); }
                }
            }
            // Synthetic function exercises an explicit firmware transport error.
            0xffff_1234 => {
                let at = self.shm + (msgq::shared_layout().msgq_off + 0x1000
                                      + self.msg_slot as usize * 0x1000) as u64;
                self.gsp_send(function, &[]);
                w32(self.bus_mut(at + 64, 4), 0, 0x56);
            }
            other => panic!("unexpected RPC {other}"),
        }
    }

    fn gsp_send(&mut self, function: u32, body: &[u8]) {
        let l = msgq::shared_layout();
        let shm = self.shm;
        let at = shm + (l.msgq_off + 0x1000 + self.msg_slot as usize * 0x1000) as u64;
        let e = self.bus_mut(at, 0x1000);
        e.fill(0);
        w32(e, 40, 1);
        w32(e, 48, 0x0300_0000); e[52..56].copy_from_slice(b"VRPC"); w32(e, 56, 32 + body.len() as u32); w32(e, 60, function);
        e[80..80 + body.len()].copy_from_slice(body);
        self.msg_slot = (self.msg_slot + 1) % msgq::ENTRIES;
        let s = self.msg_slot;
        w32(self.bus_mut(shm + l.msgq_off as u64 + 16, 4), 0, s);
    }
}

#[test]
fn reads_classes_from_the_allocated_rm_device() {
    let (boot_result, _, _, _) = run_then(0, false, true, |sim, t, mem, rep| {
        let mut session = rm::Session::new(mem, rep.cmdq_seq, rep.app_version);
        session.open_device(sim, t).unwrap();
        let classes = session.device_classes(sim, t, rm::CLIENT, rm::DEVICE).unwrap();
        assert_eq!(classes.entries(), &[0xc56f, 0xc6b5, 0xc7b5]);
        let rejected = session.device_classes(sim, t, rm::CLIENT, rm::SUBDEVICE).unwrap_err();
        assert_eq!(rejected, Error::Rm { what: 0x0080_0292, status: 0x22 });
    });
    boot_result.unwrap();
}

impl Mmio for Sim {
    fn read(&mut self, a: u32) -> u32 {
        assert!(!self.coherent_copy || a != 0x1700 && !(0x700000..0x800000).contains(&a),
                "coherent copy must not read PRAMIN");
        if self.copy_dma.is_some() && (0x700000..0x800000).contains(&a) {
            let address = (self.reg(0x1700) << 16) + a - 0x700000;
            let value = self.reg(address);
            let bad_userd = self.fail_step == 7 && address == 0x180648c && value != 0;
            let bad_descriptor = self.fail_step == 41 && address & 0xffff == 0x2000 && value == 0x45;
            return value ^ u32::from(bad_userd || bad_descriptor);
        }
        if (regs::PROM..regs::PROM + regs::PROM_SIZE).contains(&a) {
            assert_eq!(self.reg(regs::PCI_ROM_SHADOW) & 1, 0, "ROM read with the shadow on");
            let i = (a - regs::PROM) as usize;
            return if i + 4 <= self.rom.len() { r32(&self.rom, i) } else { 0xffff_ffff };
        }
        match a {
            regs::PMC_BOOT_0 => self.regs.get(&regs::PMC_BOOT_0).copied().unwrap_or(0x174000a1),
            regs::PFB_VIDMEM_SIZE_MB => 8192,
            0x824148 => 1,              // SEC2 ucode 3 fuse
            0x8241c0 => self.fwsec_fuse, // GSP ucode 1 fuse
            _ => match self.which(a) {
                Some((_, F::HWCFG2)) => F::HWCFG2_RESET_READY,
                Some((b, F::DMATRFCMD)) => self.reg(b + F::DMATRFCMD) | F::DMATRFCMD_IDLE,
                _ => self.reg(a),
            },
        }
    }
    fn write(&mut self, a: u32, v: u32) {
        assert!(!self.coherent_copy || a != 0x1700 && !(0x700000..0x800000).contains(&a),
                "coherent copy must not write PRAMIN");
        if let Some(bus) = self.copy_dma {
            if (0x700000..0x800000).contains(&a) {
                self.regs.insert((self.reg(0x1700) << 16) + a - 0x700000, v);
                return;
            }
            if a == 0xb830b0 {
                let root = bus + 0xb000;
                let expected = if self.coherent_copy { ((root >> 8) as u32 | 2, (root >> 40) as u32) }
                    else { (0x18040, 0) };
                assert_eq!((self.reg(0xb830a0), self.reg(0xb830a4), v), (expected.0, expected.1, 0x80000001));
                return;
            }
            if a == 0xbb0090 {
                if self.coherent_copy { self.run_coherent_copy(bus, v); }
                else { self.run_copy_probe(bus, v); }
                return;
            }
        }
        // Switching back from RISC-V reports BCR VALID once Falcon is selected.
        if a == regs::GSP_BASE + F::ADDR2 + F::RISCV_BCR_CTRL && v == 0 {
            self.regs.insert(a, 1);
            return;
        }
        self.regs.insert(a, v);
        match self.which(a) {
            Some((b, F::DMATRFCMD)) => self.dma(b),
            Some((b, F::CPUCTL)) if v & F::CPUCTL_STARTCPU != 0 => self.start(b),
            Some((b, F::QUEUE_HEAD0)) if b == regs::GSP_BASE => {
                self.doorbells += 1;
                if self.shm != 0 {
                    if self.cmd_seq == 0 { self.start_gsp_init(); }
                    else { self.serve_rm(); }
                }
            }
            Some((b, F::ENGINE_RESET)) if v & 1 != 0 => {
                // A reset clears the BROM setup, halted bit, and RISC-V active bit.
                for r in [F::ADDR2 + F::BROM_MOD_SEL, F::CPUCTL, F::ADDR2 + F::RISCV_CPUCTL] {
                    self.regs.remove(&(b + r));
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Ticks(u64, Vec<boot::Wait>);
impl Clock for Ticks {
    fn delay_us(&mut self, us: u32) { self.0 += us as u64; }
    fn boot_wait(&mut self, wait: boot::Wait) { self.1.push(wait); }
}

fn boot_config() -> Config {
    Config { system: rpc::SystemInfo { bar0: 0xa000_0000, bar1: 0x40_0000_0000, bar_inst: 0x42_0000_0000, bus: 1, devfn: 0, boot_console: None, max_user_va: 0x7fff_ffff_f000 }, init_polls: 1000, observe_before_init_rpcs: false }
}

fn run(fwsec_fuse: u32, fail_booter: bool, send_init_done: bool) -> (Result<boot::Report, boot::Failed>, Sim, Vec<Step>, Ticks) {
    run_then(fwsec_fuse, fail_booter, send_init_done, |_, _, _, _| {})
}

/// Boot, then (if it worked) hand the live simulation and memory to `after`.
fn run_then(fwsec_fuse: u32, fail_booter: bool, send_init_done: bool, after: impl FnOnce(&mut Sim, &mut Ticks, &mut Memory, &boot::Report)) -> (Result<boot::Report, boot::Failed>, Sim, Vec<Step>, Ticks) {
    run_with_tail(fwsec_fuse, fail_booter, send_init_done.then_some(0), |sim, time, memory, report, _| after(sim, time, memory, report))
}

fn run_with_tail(fwsec_fuse: u32, fail_booter: bool, init_status: Option<u32>,
                 after: impl FnOnce(&mut Sim, &mut Ticks, &mut Memory, &boot::Report, Dma<'_>))
    -> (Result<boot::Report, boot::Failed>, Sim, Vec<Step>, Ticks)
{
    run_with_config(fwsec_fuse, fail_booter, init_status, boot_config(), after)
}

fn run_with_config(fwsec_fuse: u32, fail_booter: bool, init_status: Option<u32>, cfg: Config,
                   after: impl FnOnce(&mut Sim, &mut Ticks, &mut Memory, &boot::Report, Dma<'_>))
    -> (Result<boot::Report, boot::Failed>, Sim, Vec<Step>, Ticks)
{
    let (bl, bt, gsp) = (bootloader(), booter(), gsp_elf(700)); // 700 pages: radix3 level 2 spans two pages
    let f = Firmware { booter_load: &bt, booter_unload: None, bootloader: &bl, gsp: &gsp };
    let chip = Chip::decode(0x174000a1).unwrap();
    let sizes = boot::Sizes::for_firmware(&chip, &f).unwrap();
    let mut arena = vec![0u8; sizes.total() + 64 * 4096];
    let mut sim = Sim {
        regs: HashMap::new(), rom: vbios(), arena: arena.as_mut_ptr(), arena_len: arena.len(),
        gsp: Falcon::new(), sec2: Falcon::new(), rm_image: sex_gpu_nv::fw::gsp_rm(&gsp, ".fwsignature_ga10x").unwrap().image.to_vec(),
        doorbells: 0, fwsec_fuse, fail_booter, init_status, notes: vec![],
        shm: 0, msg_slot: 0, cmd_read: 0, cmd_seq: 0, display_instance: None, edid_size: 256, edid_reads: 0, hdmi_720p: false, display_ip: 0x04010000, objects: vec![], calls: vec![], lifecycle: vec![], free_requests: vec![], fail_step: 0, copy_dma: None, coherent_copy: false, coherent_vram: None, exit_reply: None,
    };
    sim.regs.insert(regs::PCI_ROM_SHADOW, 1);
    let mut scratch = vec![0u8; 2 * msgq::MAX_MSG];
    let (mut mem, tail) = Memory::carve_with_tail(&mut arena, ARENA_BUS, &sizes, &mut scratch).unwrap();
    let mut vb = vec![0u8; 1 << 20];
    #[derive(Default)]
    struct ObservedBoot {
        steps: Vec<Step>,
        checkpoints: Vec<Option<u32>>,
        sequence: Vec<(u32, u32, Option<Result<u32, Error>>)>,
    }
    impl boot::Log for ObservedBoot {
        fn step(&mut self, step: Step, _: &boot::Report) { self.steps.push(step); }
        fn init_checkpoint(&mut self, mem: &Memory<'_>, event: Option<msgq::Rpc>) {
            assert!(msgq::Queues::new(msgq::shared_layout()).indices(mem.shm.cpu).is_ok());
            self.checkpoints.push(event.map(|msg| msg.function));
        }
        fn sequencer(&mut self, msg: &msgq::Rpc, result: Option<&Result<u32, Error>>) {
            self.sequence.push((msg.function, msg.sequence, result.copied()));
        }
    }
    let mut observed = ObservedBoot::default();
    let mut t = Ticks::default();
    let r = boot::boot(&mut sim, &mut t, &cfg, &f, &mut vb, &mut mem, &mut observed);
    if let Ok(rep) = &r {
        let [(function, before, None), (_, after_seq, Some(Ok(2)))] = observed.sequence.as_slice() else {
            panic!("expected matching sequencer observations, got {:?}", observed.sequence);
        };
        assert_eq!((*function, *before), (rpc::EV_GSP_RUN_CPU_SEQUENCER, *after_seq));
        assert_eq!(observed.checkpoints.first(), Some(&None));
        let events: Vec<_> = observed.checkpoints.iter().flatten().copied().collect();
        assert_eq!(events.len(), rep.events as usize);
        assert_eq!(events, [0x100c, rpc::EV_GSP_RUN_CPU_SEQUENCER, rpc::EV_GSP_INIT_DONE]);
        after(&mut sim, &mut t, &mut mem, rep, tail);
    }
    (r, sim, observed.steps, t)
}

#[test]
fn diagnostic_holds_the_queue_empty_until_after_sec2_boot() {
    use boot::Wait;
    let cfg = Config { observe_before_init_rpcs: true, ..boot_config() };
    let (result, sim, _, time) = run_with_config(0, false, Some(0), cfg, |_, _, _, _, _| {});
    let report = result.unwrap();
    assert!(report.init_done);
    assert_eq!(report.cmdq_seq, 2);
    assert!(sim.notes.iter().any(|note| note == "gsp started with an empty command queue"));
    assert!(time.1.windows(3).any(|steps| steps == [Wait::Sec2Load, Wait::BeforeInitRpcs, Wait::GspInit]));
    let (_, _, _, baseline) = run(0, false, true);
    assert_eq!(time.0 - baseline.0, 32_000);
}

#[test]
fn boots_to_init_done() {
    use boot::Wait;
    let (r, sim, steps, time) = run(0, false, true);
    let r = r.unwrap();
    assert_eq!(time.1, [
        Wait::Prelude, Wait::Prepare, Wait::FwsecFrts, Wait::GspRiscv,
        Wait::Sec2Load, Wait::GspInit, Wait::CpuSequencer, Wait::GspInit,
    ]);
    assert_eq!(steps, [Step::Chip, Step::Vbios, Step::Layout, Step::Prepare, Step::Fwsec, Step::Riscv, Step::Booter, Step::InitDone]);
    assert!(r.init_done);
    assert!(!r.unloaded_wpr2);
    assert_eq!((r.chipset, r.fb_size, r.vbios_version), (0x174, 8 << 30, [0x94, 0x30, 0x04, 0x05, 0x07]));
    assert_eq!((r.fwsec_sig, r.booter_sig, r.events, r.sequencer_runs), (0, 0, 3, 1));
    assert_eq!(sim.reg(0x1234), 0xcafe, "sequencer REG_WRITE ran");
    assert_eq!((sim.gsp.ran, sim.sec2.ran), (1, 1));
    assert_eq!(sim.reg(regs::GSP_BASE + F::OS), BL_APP_VERSION, "app version handed to GSP-RM");
    assert_eq!(sim.reg(regs::PCI_ROM_SHADOW) & 1, 1, "ROM shadow restored");
    assert!(r.wpr2_hi != 0 && r.layout.frts.addr == (8u64 << 30) - 0x20_0000);
    eprintln!("{:?}", sim.notes);
}

#[test]
fn fuse_picks_second_fwsec_signature() {
    let (r, _, _, _) = run(1, false, true);
    assert_eq!(r.unwrap().fwsec_sig, 1);
}

#[test]
fn booter_failure_names_the_step() {
    let (r, _, steps, _) = run(0, true, true);
    let e = r.unwrap_err();
    assert_eq!(e.step, Step::Booter);
    assert!(matches!(e.error, Error::FalconFailed { falcon: "sec2", mbox0: 0xbad, .. }));
    assert_eq!(steps.last(), Some(&Step::Riscv));
}

#[test]
fn silent_gsp_times_out() {
    let (r, _, _, t) = run(0, false, false);
    let e = r.unwrap_err();
    assert_eq!((e.step, e.error), (Step::InitDone, Error::Gsp("timed out waiting for GSP_INIT_DONE")));
    assert!(t.0 >= 1000 * 10);
}

#[test]
fn refuses_when_wpr2_is_already_set() {
    // Without booter_unload, a stale WPR2 fails at Step::Chip with Error::Wpr2Busy.
    let (bl, bt, gsp) = (bootloader(), booter(), gsp_elf(4));
    let f = Firmware { booter_load: &bt, booter_unload: None, bootloader: &bl, gsp: &gsp };
    let mut sim = Sim { regs: HashMap::new(), rom: vbios(), arena: std::ptr::null_mut(), arena_len: 0, gsp: Falcon::new(), sec2: Falcon::new(), rm_image: vec![], doorbells: 0, fwsec_fuse: 0, fail_booter: false, init_status: Some(0), notes: vec![], shm: 0, msg_slot: 0, cmd_read: 0, cmd_seq: 0, display_instance: None, edid_size: 256, edid_reads: 0, hdmi_720p: false, display_ip: 0x04010000, objects: vec![], calls: vec![], lifecycle: vec![], free_requests: vec![], fail_step: 0, copy_dma: None, coherent_copy: false, coherent_vram: None, exit_reply: None };
    sim.regs.insert(regs::PFB_WPR2_ADDR_HI, 0x7fff0);
    let mut scratch = vec![0u8; 4096];
    let mut z: Vec<Vec<u8>> = (0..15).map(|_| vec![]).collect();
    let mut it = z.iter_mut();
    let mut d = || Dma::new(it.next().unwrap(), 0);
    let mut mem = Memory { fwsec: d(), booter: d(), rm_image: d(), radix3_l0: d(), radix3_l1: d(), radix3_l2: d(), signature: d(), bootloader: d(), wpr_meta: d(), libos: d(), loginit: d(), logintr: d(), logrm: d(), rmargs: d(), shm: d(), scratch: &mut scratch };
    let cfg = Config { system: Default::default(), init_polls: 1, observe_before_init_rpcs: false };
    let e = boot::boot(&mut sim, &mut Ticks::default(), &cfg, &f, &mut [0u8; 16], &mut mem, &mut |_: Step, _: &boot::Report| {}).unwrap_err();
    assert_eq!((e.step, e.error), (Step::Chip, Error::Wpr2Busy(0x7fff0)));
}

#[test]
fn unloads_stale_wpr2_and_boots() {
    // Warm boot: WPR2 is non-zero; booter_unload tears it down on SEC2 and boot succeeds.
    let (bl, bt, gsp) = (bootloader(), booter(), gsp_elf(700));
    let f = Firmware { booter_load: &bt, booter_unload: Some(&bt), bootloader: &bl, gsp: &gsp };
    let chip = Chip::decode(0x174000a1).unwrap();
    let sizes = boot::Sizes::for_firmware(&chip, &f).unwrap();
    let mut arena = vec![0u8; sizes.total() + 64 * 4096];
    let mut sim = Sim {
        regs: HashMap::new(), rom: vbios(), arena: arena.as_mut_ptr(), arena_len: arena.len(),
        gsp: Falcon::new(), sec2: Falcon::new(), rm_image: sex_gpu_nv::fw::gsp_rm(&gsp, ".fwsignature_ga10x").unwrap().image.to_vec(),
        doorbells: 0, fwsec_fuse: 0, fail_booter: false, init_status: Some(0), notes: vec![],
        shm: 0, msg_slot: 0, cmd_read: 0, cmd_seq: 0, display_instance: None, edid_size: 256, edid_reads: 0, hdmi_720p: false, display_ip: 0x04010000, objects: vec![], calls: vec![], lifecycle: vec![], free_requests: vec![], fail_step: 0, copy_dma: None, coherent_copy: false, coherent_vram: None, exit_reply: None,
    };
    sim.regs.insert(regs::PCI_ROM_SHADOW, 1);
    sim.regs.insert(regs::PFB_WPR2_ADDR_LO, 0x70000);
    sim.regs.insert(regs::PFB_WPR2_ADDR_HI, 0x7fff0);
    let mut scratch = vec![0u8; 2 * msgq::MAX_MSG];
    let mut mem = Memory::carve(&mut arena, ARENA_BUS, &sizes, &mut scratch).unwrap();
    let cfg = boot_config();
    let mut vb = vec![0u8; 1 << 20];
    let mut steps = vec![];
    let mut t = Ticks::default();
    let r = boot::boot(&mut sim, &mut t, &cfg, &f, &mut vb, &mut mem, &mut |s: Step, _: &boot::Report| steps.push(s)).unwrap();
    assert!(r.init_done);
    assert!(r.unloaded_wpr2);
    assert_eq!(&t.1[..3], &[boot::Wait::Prelude, boot::Wait::Sec2Unload, boot::Wait::Prelude]);
    assert_eq!(sim.sec2.ran, 2, "SEC2 ran booter_unload then booter_load");
    assert_eq!(steps, [Step::Chip, Step::Vbios, Step::Layout, Step::Prepare, Step::Fwsec, Step::Riscv, Step::Booter, Step::InitDone]);
}

#[test]
fn fails_when_booter_unload_leaves_wpr2_busy() {
    let (bl, bt, gsp) = (bootloader(), booter(), gsp_elf(4));
    let f = Firmware { booter_load: &bt, booter_unload: Some(&bt), bootloader: &bl, gsp: &gsp };
    let chip = Chip::decode(0x174000a1).unwrap();
    let sizes = boot::Sizes::for_firmware(&chip, &f).unwrap();
    let mut arena = vec![0u8; sizes.total() + 64 * 4096];
    let mut sim = Sim {
        regs: HashMap::new(), rom: vbios(), arena: arena.as_mut_ptr(), arena_len: arena.len(),
        gsp: Falcon::new(), sec2: Falcon::new(), rm_image: vec![],
        doorbells: 0, fwsec_fuse: 0, fail_booter: true, init_status: Some(0), notes: vec![],
        shm: 0, msg_slot: 0, cmd_read: 0, cmd_seq: 0, display_instance: None, edid_size: 256, edid_reads: 0, hdmi_720p: false, display_ip: 0x04010000, objects: vec![], calls: vec![], lifecycle: vec![], free_requests: vec![], fail_step: 0, copy_dma: None, coherent_copy: false, coherent_vram: None, exit_reply: None,
    };
    sim.regs.insert(regs::PFB_WPR2_ADDR_HI, 0x7fff0);
    let mut scratch = vec![0u8; 2 * msgq::MAX_MSG];
    let mut mem = Memory::carve(&mut arena, ARENA_BUS, &sizes, &mut scratch).unwrap();
    let cfg = Config { system: Default::default(), init_polls: 1, observe_before_init_rpcs: false };
    let e = boot::boot(&mut sim, &mut Ticks::default(), &cfg, &f, &mut [0u8; 16], &mut mem, &mut |_: Step, _: &boot::Report| {}).unwrap_err();
    assert_eq!((e.step, e.error), (Step::Chip, Error::Wpr2Busy(0x7fff0)));
    assert_eq!(sim.sec2.ran, 1);
}

#[test]
fn talks_to_gsp_rm_after_init_done() {
    let mut seen = None;
    let (r, sim, _, _) = run_then(0, false, true, |sim, t, mem, rep| {
        assert_eq!(rep.cmdq_seq, 2);
        let mut s = rm::Session::new(mem, rep.cmdq_seq, rep.app_version);
        let info = s.static_info(sim, t).unwrap();
        assert_eq!(info.name_str(), "NVIDIA GeForce RTX 3070 Laptop GPU");
        assert_eq!(info.short_name_str(), "GA104");
        assert_eq!((info.fb_length, info.fb_bus_width, info.fb_ram_type, info.l2_cache_size), (8 << 30, 256, 8, 4 << 20));
        assert_eq!((info.gpcs, info.tpcs, info.mobile, info.vbios_valid), (5, 20, true, true));
        assert_eq!((info.fb_regions, info.fb_usable), (2, (7u64 << 30) + (1 << 29)));
        assert_eq!((info.vbios_sub_vendor, info.vbios_sub_device, info.bar1_pde_base), (0x1028, 0x0a4a, 0x1_2000_0000));
        assert_eq!((info.internal_client, info.internal_device, info.internal_subdevice), (0xc1e0_0004, 0xcaf0_0001, 0xcaf0_0002));
        assert_eq!(s.other_events, 2, "a notice and a sequencer run came before the answer");
        s.open_device(sim, t).unwrap();
        let d = s.display_static_info(sim, t, &info).unwrap();
        assert_eq!((d.heads, d.window_mask, d.primary_vga, d.internal_active_mask), (4, 0xff, true, 1));
        assert_eq!((d.hw_sys_cap, d.fb_remapper_enabled), (0x12345678, true));
        // Errors carry RM's status.
        assert_eq!(s.alloc(sim, t, rm::CLIENT, rm::SUBDEVICE, 0x1234, 0xc57d, &[]), Err(Error::Rm { what: 0xc57d, status: 0x56 }));
        assert_eq!(s.control(sim, t, rm::CLIENT, rm::SUBDEVICE, 0x2080_0101, &[0; 8]).map(|_| ()), Err(Error::Rm { what: 0x2080_0101, status: 0x22 }));
        s.free(sim, t, rm::CLIENT, rm::SUBDEVICE).unwrap();
        seen = Some(info);
    });
    r.unwrap();
    assert!(seen.is_some());
    assert_eq!(sim.reg(0x4444), 7, "sequencer script during an RPC ran");
    assert_eq!(sim.calls, [65, 103, 103, 103, 76, 103, 76, 10]);
    let held: Vec<u32> = sim.objects.iter().map(|o| o.0).collect();
    assert_eq!(held, [0xcaf0_0002, rm::CLIENT, rm::DEVICE], "subdevice freed, client and device kept");
}

#[test]
fn request_layouts_match_nvidia() {
    let mut a = [0u8; rm::ALLOC_HDR + 4];
    rm::alloc_request(&mut a, 1, 2, 3, 0x2080, &[9, 0, 0, 0]);
    assert_eq!([r32(&a, 0), r32(&a, 4), r32(&a, 8), r32(&a, 12), r32(&a, 16), r32(&a, 20), r32(&a, 24), a[32] as u32], [1, 2, 3, 0x2080, 0, 4, 0, 9]);
    let mut c = [0u8; rm::CONTROL_HDR + 4];
    rm::control_request(&mut c, 1, 2, 0x2080_0a01, &[7, 0, 0, 0]);
    assert_eq!([r32(&c, 0), r32(&c, 4), r32(&c, 8), r32(&c, 12), r32(&c, 16), r32(&c, 20), c[24] as u32], [1, 2, 0x2080_0a01, 0, 4, 0, 7]);
}

#[test]
fn reads_only_bounded_ga104_copy_runlist_geometry() {
    use sex_gpu_nv::fifo::{CopyRoute, RunlistGeometry};
    let (r, mut sim, _, _) = run(0, false, true);
    let chip = Chip::decode(r.unwrap().boot0).unwrap();
    let route = CopyRoute { index: 0, descriptor: 0x52, runlist: 4, runlist_base: 0x904000 };
    sim.regs.insert(0x904004, 0x91400b);
    sim.regs.insert(0x904010, 0x80040800);
    sim.regs.insert(0x904014, 0x80041000);
    assert_eq!(route.ga104_geometry(&mut sim, chip), Ok(RunlistGeometry {
        channels: 2048, channel_ram: 0x914000, pbdma: [Some(0x40800), Some(0x41000)],
    }));
    sim.regs.insert(0x914000, 0);
    sim.regs.insert(0x915ffc, 0x0a);
    assert_eq!(route.ga104_channel_state(&mut sim, chip, 0), Ok(0));
    assert_eq!(route.ga104_channel_state(&mut sim, chip, 2047), Ok(0x0a));
    for bit in [2, 3, 6, 7, 8, 9, 10, 11] {
        sim.regs.insert(0x914000, 1 << bit);
        assert_eq!(route.ga104_channel_idle(&mut sim, chip, 0), Ok(false));
    }
    for bit in [4, 5, 12] {
        sim.regs.insert(0x914000, 1 << bit);
        assert_eq!(route.ga104_channel_idle(&mut sim, chip, 0), Err(Error::Gsp("GA104 copy channel fault in CHRAM")));
    }
    sim.regs.insert(0x914000, 2);
    assert_eq!(route.ga104_channel_idle(&mut sim, chip, 0), Ok(true));
    assert!(route.ga104_channel_state(&mut sim, chip, 2048).is_err());
    sim.regs.insert(0x914000, u32::MAX);
    assert!(route.ga104_channel_state(&mut sim, chip, 0).is_err());
    sim.regs.insert(0x904010, 0);
    assert_eq!(route.ga104_geometry(&mut sim, chip).unwrap().pbdma, [None, Some(0x41000)]);
    sim.regs.insert(0x904010, 0x80040400); // not a PBDMA register stride
    assert!(route.ga104_geometry(&mut sim, chip).is_err());
    sim.regs.insert(0x904004, 0x00ff_f00c); // channel RAM would run out of BAR0
    assert!(route.ga104_geometry(&mut sim, chip).is_err());
    let invalid = CopyRoute { runlist_base: u32::MAX, ..route };
    assert!(invalid.ga104_geometry(&mut sim, chip).is_err());
}

#[test]
fn reads_paginated_copy_routes_and_method_buffer_size() {
    use sex_gpu_nv::fifo::CopyRoute;
    let (result, _, _, _) = run_then(0, false, true, |sim, time, memory, report| {
        let mut session = rm::Session::new(memory, report.cmdq_seq, report.app_version);
        let info = session.static_info(sim, time).unwrap();
        let calls = sim.calls.len();
        assert!(session.fifo_devices(sim, time, &info, 1).is_err());
        assert!(session.fifo_devices(sim, time, &info, 256).is_err());
        assert_eq!(sim.calls.len(), calls);

        let first = session.fifo_devices(sim, time, &info, 0).unwrap();
        assert_eq!(first.next_base(), Some(32));
        assert_eq!(first.copy_routes().collect::<Vec<_>>(), [CopyRoute {
            index: 0, descriptor: 0x52, runlist: 4, runlist_base: 0x90_4000,
        }]);
        let second = session.fifo_devices(sim, time, &info, 32).unwrap();
        assert_eq!(second.next_base(), None);
        assert_eq!(second.copy_routes().next().unwrap().index, 1);
        assert!(matches!(session.fifo_devices(sim, time, &info, 224),
                         Err(Error::Gsp("invalid FIFO continuation"))));
        assert_eq!(session.copy_fault_method_buffer_size(sim, time, &info), Ok(0x1400));
    });
    result.unwrap();
}

#[test]
fn hdmi_route_without_gpio_uses_temporary_read_only_inventory() {
    use sex_gpu_nv::{dcb::DigitalPath, hdmi_diagnostic::HdmiInventory, scanout::HdmiMode};

    for step in [0, 201, 202, 203, 204, 205, 218, 225, 226] {
        let (boot, _, _, _) = run_then(0, false, true, |sim, time, mem, report| {
            let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            session.open_device(sim, time).unwrap();
            sim.fail_step = step;
            sim.hdmi_720p = true;
            let path = DigitalPath {
                dcb_index: 5, output_type: 2, connector_index: 3, connector_type: 0x61,
                edid_port: 0, hpd_gpio: None, possible_heads: 0xf, assignment_mask: 2,
                link_mask: 2, hdmi_enabled: true,
            };
            let mut inventory = HdmiInventory::default();
            let calls = sim.calls.len();
            let dp = DigitalPath { connector_type: 0x46, ..path };
            assert!(inventory.probe(&mut session, sim, time, dp, |_| panic!("non-HDMI path observed")).unwrap().is_none());
            assert_eq!(sim.calls.len(), calls);

            let mut observed = None;
            let result = inventory.probe(&mut session, sim, time, path, |route| observed = Some(route));
            match step {
                0 | 202 => assert!(observed.is_none()),
                _ => {
                    let route = observed.unwrap_or_else(|| panic!("step {step}: {result:?}"));
                    assert_eq!((route.display_id, route.connector.index), (8, 3));
                    assert_eq!(route.connected, step != 205);
                }
            }
            match step {
                0 => assert!(matches!(result, Err(Error::Rm { what: 0x73, .. }))),
                202 => assert!(matches!(result, Err(Error::Gsp("ambiguous RM display for HDMI path")))),
                203 => assert!(matches!(result, Err(Error::Rm { what: rm::FN_FREE, status: 0x35 }))),
                205 => assert!(result.unwrap().is_none()),
                218 => assert!(matches!(result, Err(Error::Gsp("DFP info reply for different display")))),
                225 => assert!(matches!(result, Err(Error::Gsp("HDMI EDID changed between reads")))),
                226 => assert!(matches!(result,
                    Err(Error::Gsp("HDMI monitor disconnected during EDID read")))),
                201 | 204 => {
                    let monitor = result.unwrap().unwrap();
                    assert_eq!((monitor.display_id, monitor.connector.index, monitor.edid.vendor_str()), (8, 3, "DEL"));
                    assert_eq!(monitor.edid_bytes, 256);
                    assert_ne!(monitor.edid_fingerprint, 0);
                    assert_eq!(monitor.mode, (step == 201).then_some(HdmiMode::P720p60));
                    assert_eq!((monitor.dfp.flags, monitor.dfp.flags2), (0x4100, 0x20));
                    assert!(monitor.dfp.hdmi_capable() && monitor.dfp.hdmi_allowed());
                }
                _ => unreachable!(),
            }
            assert!(sim.display_instance.is_none());
            assert_eq!(sim.edid_reads, if matches!(step, 201 | 203 | 204 | 225 | 226) { 2 } else { 0 });
            assert!(sim.lifecycle.is_empty());
            assert_eq!(sim.free_requests, if step == 0 { vec![] } else { vec![0x0073_0000] });
            assert_eq!(sim.objects.contains(&(0x0073_0000, 0x73)), step == 203);
            if step == 201 {
                assert!(inventory.probe(&mut session, sim, time, path, |_| {}).unwrap().is_some());
                assert_eq!(sim.free_requests, [0x0073_0000; 2]);
            }
            if matches!(step, 0 | 203) {
                let calls = sim.calls.len();
                assert!(matches!(inventory.probe(&mut session, sim, time, path, |_| {}),
                    Err(Error::Gsp("HDMI inventory stopped for this RM session"))));
                assert_eq!(sim.calls.len(), calls);
            }
        });
        boot.unwrap();
    }
}

#[test]
fn temporary_active_display_inventory_requires_cleanup_and_correlation() {
    for (step, expected) in [
        (206, Ok([None; 4])),
        (207, Ok([None, None, Some(8), None])),
        (208, Err(Error::Rm { what: rm::FN_FREE, status: 0x35 })),
        (209, Err(Error::Gsp("uncorrelated active display reply"))),
    ] {
        let (result, sim, _, _) = run_then(0, false, true, |sim, time, mem, report| {
            let mut s = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            s.open_device(sim, time).unwrap();
            sim.fail_step = step;
            assert_eq!(s.inspect_active_displays(sim, time, 0b1101), expected);
        });
        result.unwrap();
        assert_eq!(sim.display_instance, None);
        let queried: &[u32] = if step == 209 { &[0, 2] } else { &[0, 2, 3] };
        assert_eq!(sim.lifecycle, queried);
        assert_eq!(sim.free_requests, [0x0073_0000]);
        assert_eq!(sim.objects.contains(&(0x0073_0000, 0x73)), step == 208);
    }
}

#[test]
fn active_outputs_correlate_inherited_routes_and_require_cleanup() {
    for step in 213..=217 {
        let (result, sim, _, _) = run_then(0, false, true, |sim, time, mem, report| {
            let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            session.open_device(sim, time).unwrap();
            sim.fail_step = step;
            let inventory = session.inspect_active_outputs(sim, time, 0b1101);
            match step {
                213 => {
                    let [None, None, Some(route), None] = inventory.unwrap() else { panic!("unexpected active heads") };
                    assert_eq!((route.display, route.resource.index, route.resource.protocol), (8, 3, 1));
                    assert!(route.resource.lit_by_vbios);
                }
                214 => assert_eq!(inventory, Err(Error::Gsp("active display inventory changed during route query"))),
                215 => assert_eq!(inventory, Err(Error::Gsp("output resource reply for different display"))),
                217 => assert_eq!(inventory, Err(Error::Gsp("active output resource changed during route query"))),
                _ => assert_eq!(inventory, Err(Error::Rm { what: rm::FN_FREE, status: 0x35 })),
            }
        });
        result.unwrap();
        assert_eq!(sim.free_requests, [0x0073_0000]);
        assert_eq!(sim.objects.contains(&(0x0073_0000, 0x73)), step == 216);
    }
}

#[test]
fn sor_route_inventory_queries_saved_map_without_assigning_a_sor() {
    for step in [213, 214, 216, 219] {
        let (result, sim, _, _) = run_then(0, false, true, |sim, time, mem, report| {
            let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            session.open_device(sim, time).unwrap();
            sim.fail_step = step;
            let inventory = session.inspect_sor_routes(sim, time, 0b1101);
            match step {
                213 => {
                    let routes = inventory.unwrap();
                    assert_eq!(routes.active[2].unwrap().resource.index, 3);
                    let saved = routes.saved.unwrap();
                    assert_eq!(saved.panel_reserved, 1);
                    assert_eq!(saved.entries, [(0, 0), (8, 1), (0, 0), (0, 0)]);
                }
                214 => assert!(matches!(inventory,
                    Err(Error::Gsp("active display inventory changed during route query")))),
                216 => assert!(matches!(inventory,
                    Err(Error::Rm { what: rm::FN_FREE, status: 0x35 }))),
                _ => {
                    let routes = inventory.unwrap();
                    assert_eq!(routes.active, [None; 4]);
                    assert_eq!(routes.saved, Err(Error::Gsp("invalid SOR map layout")));
                }
            }
        });
        result.unwrap();
        assert_eq!(sim.lifecycle.iter().filter(|&&cmd| cmd == sex_gpu_nv::sor::DFP_ASSIGN_SOR).count(),
            usize::from(step != 214));
        assert_eq!(sim.free_requests, [0x0073_0000]);
        assert_eq!(sim.objects.contains(&(0x0073_0000, 0x73)), step == 216);
    }
}

#[test]
fn queries_display_common_over_the_rm_queues() {
    use sex_gpu_nv::display::{CommonStage, Connector};

    let (boot_result, sim, _, _) = run_then(0, false, true, |sim, t, mem, rep| {
        let mut s = rm::Session::new(mem, rep.cmdq_seq, rep.app_version);
        let info = s.static_info(sim, t).unwrap();
        s.open_device(sim, t).unwrap();
        assert!(s.open_display_common(sim, t).is_err());
        let mut owner = sex_gpu_nv::display_vram::DisplayVram::default();
        let live = [sex_gpu_nv::layout::Range { addr: 0, size: 0x1_0000_0001 }];
        owner.reserve_instance(&info, rep.layout.non_wpr_heap.addr, Some(&live)).unwrap();
        unsafe { owner.register_and_open_common(&mut s, sim, t, &info) }.unwrap();
        assert_eq!(owner.instance().unwrap().common_stage(), CommonStage::Open);
        assert_eq!(s.supported_display_mask(sim, t).unwrap(), 0x8000_0008);
        let saved = s.saved_sor_map(sim, t).unwrap();
        assert_eq!(saved.panel_reserved, 1);
        assert_eq!(saved.entries, [(0, 0), (8, 1), (0, 0), (0, 0)]);
        use sex_gpu_nv::display::OutputResource;
        assert_eq!(s.active_display(sim, t, 0).unwrap(), None);
        let id = s.active_display(sim, t, 1).unwrap().unwrap();
        assert_eq!(id, 8);
        use sex_gpu_nv::display::ActiveScanline;
        let calls = sim.calls.len();
        assert_eq!(s.active_scanline(sim, t, 4, 8), Err(Error::Gsp("invalid scanline target")));
        assert_eq!(s.active_scanline(sim, t, 1, 3), Err(Error::Gsp("invalid scanline target")));
        assert_eq!(sim.calls.len(), calls);
        assert_eq!(s.active_scanline(sim, t, 0, 8), Err(Error::Gsp("scanline display is not active on its head")));
        for (step, expected) in [
            (0, Ok(Some(ActiveScanline { head: 1, display: 8, line: 10 }))),
            (55, Ok(Some(ActiveScanline { head: 1, display: 8, line: 31 }))),
            (51, Ok(None)),
            (52, Err(Error::Gsp("scanline reply for different head"))),
            (53, Err(Error::Gsp("scanline display changed during sample"))),
            (56, Err(Error::Rm { what: 0x730108, status: 0x56 })),
            (57, Err(Error::Gsp("invalid scanline control reply length"))),
            (58, Err(Error::Gsp("uncorrelated scanline control reply"))),
        ] {
            sim.fail_step = step;
            assert_eq!(s.active_scanline(sim, t, 1, 8), expected);
        }
        sim.fail_step = 0;
        let route = s.output_resource(sim, t, id).unwrap();
        assert_eq!(route, OutputResource { index: 3, resource_type: 2, protocol: 1, dither_type: 4,
            dither_algorithm: 2, location: 1, root_port_id: 7, dcb_index: 5,
            vbios_address: 0x1_0000_abcd, lit_by_vbios: true, dynamic: false });
        let dp = s.output_resource(sim, t, 16).unwrap();
        assert_eq!((dp.protocol, dp.dynamic, dp.lit_by_vbios), (8, true, false));
        for head in [2, 3] { assert!(s.active_display(sim, t, head).is_err()); }
        for invalid_reply in [1, 2, 4] { assert!(s.output_resource(sim, t, invalid_reply).is_err()); }
        let before_invalid = sim.calls.len();
        for invalid_id in [0, 3] { assert!(s.output_resource(sim, t, invalid_id).is_err()); }
        assert_eq!(sim.calls.len(), before_invalid);
        let data = s.connector_data(sim, t, 8).unwrap();
        assert_eq!((data.flags, data.ddc_partners, data.platform), (1, 8, 2));
        assert_eq!(data.entries(), &[Connector { index: 3, kind: 0x61, location: 4 },
                                     Connector { index: 7, kind: 0x46, location: 1 }]);
        assert!(s.display_connected(sim, t, 8).unwrap());
        assert!(!s.display_connected(sim, t, 1 << 31).unwrap());
        for step in [206, 207] {
            sim.fail_step = step;
            assert_eq!(s.tmds_monitor(sim, t, 8).unwrap_err(), Error::Gsp("uncorrelated display connection state"));
        }
        sim.fail_step = 0;
        assert!(s.connector_data(sim, t, 1 << 31).is_err());
        let monitor = s.tmds_monitor(sim, t, 8).unwrap().unwrap();
        assert_eq!((monitor.vendor_str(), monitor.product, monitor.name.as_str()), ("DEL", 0x1234, "Test Monitor"));
        assert_eq!((monitor.extensions, monitor.bad_extensions), (1, 0));
        assert!(!monitor.modes.is_empty());
        use sex_gpu_nv::scanout::{plan_1080p60, LinearImage, Method};
        let image = LinearImage { context: 0xbeef, offset: 0x100000000, allocation_bytes: 7680 * 1080, pitch_bytes: 7680 };
        let plan = plan_1080p60(&monitor, 1, 2, 0xf, 0xff, image).unwrap();
        let words = |methods: &[Method]| methods.iter().flat_map(|m| m.packet()).collect::<Vec<_>>();
        assert_eq!(words(&plan.owner_update), [0x41100,1, 0x40218,0, 0x4021c,0, 0x40200,1]);
        assert_eq!(words(&plan.core_setup), [
            0x4244c,0x04380780, 0x42458,0x04380780,
            0x42464,0x04650898, 0x42468,0x0004002b, 0x4246c,0x002800bf,
            0x42470,0x0460083f, 0x42474,1, 0x42408,0, 0x4240c,148500000, 0x42428,148500000,
            0x42430,0x1114, 0x42418,0x10, 0x42400,0, 0x42404,0xfc000040,
        ]);
        assert_eq!(words(&plan.window_setup), [
            0x40308,1, 0x40224,0x04380780, 0x40228,0, 0x4022c,0xe6, 0x40230,120, 0x40240,0xbeef,
            0x40260,0x01000000, 0x40290,0, 0x40298,0x04380780, 0x402a4,0x04380780,
            0x402ec,0xff0, 0x402f0,0xff, 0x402f4,0x4422,
            0x402f8,0xffff0000, 0x402fc,0xffff0000, 0x40300,0xffff0000, 0x40304,0xffff0000,
        ]);
        assert_eq!(words(&plan.window_update), [0x40370,1, 0x40374,4, 0x40200,1]);
        assert_eq!(words(&plan.core_update), [0x40218,0, 0x4021c,4, 0x40200,1]);
        let mut core_page = [0xa5; 256];
        let mut window_page = [0xa5; 256];
        assert!(plan.encode(&mut core_page, &mut window_page[..159]).is_err());
        assert_eq!(core_page, [0xa5; 256]);
        assert_eq!(window_page, [0xa5; 256]);
        let puts = plan.encode(&mut core_page, &mut window_page).unwrap();
        assert_eq!((puts.owner_update, puts.window_update, puts.core_update), (8, 40, 44));
        let bytes = |methods: &[Method]| words(methods).into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>();
        assert_eq!(&core_page[..32], bytes(&plan.owner_update));
        assert_eq!(&core_page[32..144], bytes(&plan.core_setup));
        assert_eq!(&core_page[144..168], bytes(&plan.core_update));
        assert_eq!(&window_page[..136], bytes(&plan.window_setup));
        assert_eq!(&window_page[136..160], bytes(&plan.window_update));
        assert_eq!(&core_page[168..176], &[0; 8]);
        assert_eq!(&core_page[176..], &[0xa5; 80]);
        for invalid in [LinearImage { context: 0, ..image }, LinearImage { offset: 1, ..image },
                LinearImage { offset: 1 << 40, ..image }, LinearImage { offset: (1 << 40) - 256, ..image }, LinearImage { allocation_bytes: 256, ..image },
                LinearImage { pitch_bytes: 7681, ..image }, LinearImage { pitch_bytes: 8192 * 64, ..image }] {
            assert!(plan_1080p60(&monitor, 1, 2, 0xf, 0xff, invalid).is_err());
        }
        for (head, window, heads, windows) in [(1,0,15,255), (0,0,0,255), (0,0,15,0), (255,255,15,255)] {
            assert!(plan_1080p60(&monitor, head, window, heads, windows, image).is_err());
        }
        let mut other = monitor.clone();
        other.modes.clear();
        assert!(plan_1080p60(&other, 1, 2, 0xf, 0xff, image).is_err());
        let before_disconnect = sim.calls.len();
        assert!(s.tmds_monitor(sim, t, 1 << 31).unwrap().is_none());
        assert_eq!(sim.calls.len() - before_disconnect, 1);
        for (size, reason) in [(128, "incomplete TMDS EDID"), (255, "incomplete TMDS EDID"),
                               (2049, "oversized TMDS EDID"), (384, "invalid TMDS EDID checksum")] {
            sim.edid_size = size;
            assert_eq!(s.tmds_monitor(sim, t, 8).unwrap_err(), Error::Gsp(reason));
        }
        let sent = sim.calls.len();
        assert!(s.display_connected(sim, t, 0).is_err());
        assert!(s.connector_data(sim, t, 3).is_err());
        assert_eq!(sim.calls.len(), sent);
    });
    boot_result.unwrap();
    assert_eq!(sim.display_instance, Some(0x1_0001_0000));
}

#[test]
fn uncertain_rpc_blocks_late_same_function_reply() {
    let (r, _, _, _) = run_then(0, false, true, |sim, t, mem, rep| {
        let mut s = rm::Session::new(mem, rep.cmdq_seq, rep.app_version);
        // The first poll consumes an asynchronous notice; the answer remains queued.
        s.polls = 1;
        assert_eq!(s.static_info(sim, t), Err(Error::Gsp("timed out waiting for an RPC reply")));
        let bells = sim.doorbells;
        s.polls = rm::DEFAULT_POLLS;
        assert_eq!(s.static_info(sim, t), Err(Error::Gsp("previous RPC reply remains outstanding")));
        assert_eq!(sim.calls, [rm::FN_GET_GSP_STATIC_INFO]);
        assert_eq!(sim.doorbells, bells);
    });
    r.unwrap();
}

#[test]
fn queue_full_and_explicit_firmware_status_leave_session_usable() {
    let (r, _, _, _) = run_then(0, false, true, |sim, t, mem, rep| {
        let read_ptr = sim.shm + msgq::shared_layout().msgq_off as u64 + 32;
        let mut s = rm::Session::new(mem, rep.cmdq_seq, rep.app_version);
        // Producer at 2, consumer at 3: no free entry.
        w32(sim.bus_mut(read_ptr, 4), 0, 3);
        let bells = sim.doorbells;
        assert_eq!(s.static_info(sim, t), Err(Error::QueueFull));
        assert_eq!(sim.doorbells, bells);
        w32(sim.bus_mut(read_ptr, 4), 0, 2);
        assert_eq!(s.call(sim, t, 0xffff_1234, &[]),
                   Err(Error::Rpc { function: 0xffff_1234, status: 0x56 }));
        assert!(s.static_info(sim, t).is_ok());
    });
    r.unwrap();
}

#[test]
fn guarded_rpc_checks_synchronous_submission_and_reply() {
    struct Guard(u8);
    const STOPPED: Error = Error::Gsp("test RPC guard stopped");
    impl Clock for Guard {
        fn delay_us(&mut self, _: u32) {}

        fn checkpoint(&mut self) -> Result<(), Error> {
            self.0 = self.0.checked_sub(1).ok_or(STOPPED)?;
            Ok(())
        }
    }

    let (boot, _, _, _) = run_then(0, false, true, |sim, time, mem, report| {
        let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
        let calls = sim.calls.len();
        assert_eq!(session.static_info(sim, &mut Guard(0)), Err(STOPPED));
        assert_eq!(sim.calls.len(), calls);
        assert_eq!(session.static_info(sim, &mut Guard(1)), Err(STOPPED));
        assert_eq!(sim.calls.len(), calls + 1);
        assert_eq!(session.static_info(sim, time), Err(Error::Gsp("previous RPC reply remains outstanding")));
        assert_eq!(sim.calls.len(), calls + 1);
    });
    boot.unwrap();
}

#[test]
fn interrupted_sequencer_leaves_answer_outstanding() {
    let (r, _, _, _) = run_then(0, false, true, |sim, t, mem, rep| {
        sim.gsp_send(rpc::EV_GSP_RUN_CPU_SEQUENCER, &[]);
        let mut s = rm::Session::new(mem, rep.cmdq_seq, rep.app_version);
        assert!(s.static_info(sim, t).is_err());
        assert_eq!(s.static_info(sim, t), Err(Error::Gsp("previous RPC reply remains outstanding")));
        assert_eq!(sim.calls, [rm::FN_GET_GSP_STATIC_INFO]);
    });
    r.unwrap();
}

#[test]
fn validates_work_submit_token_control() {
    let (result, _, _, _) = run_then(0, false, true, |sim, time, mem, report| {
        let mut s = rm::Session::new(mem, report.cmdq_seq, report.app_version);
        let mut query = |channel| s.channel_work_submit_token(sim, time, rm::CLIENT, channel);
        assert_eq!(query(1), Ok(0xfedc_ba98));
        for handle in [2, 3, 4, 5] { assert!(matches!(query(handle), Err(Error::Gsp(_)))); }
        assert_eq!(query(6), Ok(0), "zero is an opaque token too");
        assert_eq!(query(7), Err(Error::Rm { what: 0xc36f_0108, status: 0x22 }));
    });
    result.unwrap();
}

#[test]
fn allocates_empty_va_space_under_device() {
    let (result, sim, _, _) = run_then(0, false, true, |sim, time, mem, report| {
        let mut s = rm::Session::new(mem, report.cmdq_seq, report.app_version);
        s.open_device(sim, time).unwrap();
        let va = 0x90f1_0000;
        for invalid in [0, rm::CLIENT, rm::DEVICE] {
            assert!(s.alloc_va_space(sim, time, rm::CLIENT, rm::DEVICE, invalid).is_err());
        }
        assert_eq!(s.alloc_va_space(sim, time, rm::CLIENT, rm::SUBDEVICE, va),
                   Err(Error::Rm { what: 0x90f1, status: 0x1e }));
        s.alloc_va_space(sim, time, rm::CLIENT, rm::DEVICE, va).unwrap();
        assert!(sim.objects.contains(&(va, 0x90f1)));
        assert!(matches!(s.alloc_va_space(sim, time, rm::CLIENT, rm::DEVICE, va), Err(Error::Rm { .. })));
        s.free(sim, time, rm::CLIENT, va).unwrap();
        assert!(!sim.objects.iter().any(|o| o.0 == va));
    });
    result.unwrap();
    assert_eq!(sim.calls, [103, 103, 103, 103, 103, 103, 10]);
}

#[test]
fn allocates_copy_channel_with_explicit_backing() {
    let (result, sim, _, _) = run_then(0, false, true, |sim, time, mem, report| {
        let mut s = rm::Session::new(mem, report.cmdq_seq, report.app_version);
        s.open_device(sim, time).unwrap();
        let mut channel = sex_gpu_nv::channel::CopyChannel {
            va_space: 0x90f10000, channel_id: 10, runqueue: 1, copy_engine_type: 11,
            ring_va: 0x12345000..0x12346000, aperture: sex_gpu_nv::pte::Aperture::LocalVideo, instance: 0x2000..0x3000,
            userd_page: 0x4000..0x5000, method_dma: 0x19000..0x1a234,
            reported_method_bytes: 0x1234,
        };
        // These ranges are synthetic and only the host queue mock consumes them.
        unsafe {
            assert_eq!(s.alloc_copy_channel(sim,time,&channel), Err(Error::Rm {what:0xc56f,status:0x1e}));
            s.alloc_va_space(sim,time,rm::CLIENT,rm::DEVICE,channel.va_space).unwrap();
            s.alloc_copy_channel(sim,time,&channel).unwrap();
            channel.channel_id = 15;
            assert!(s.alloc_copy_channel(sim,time,&channel).is_err());
        }
        channel.channel_id = 10;
        channel.method_dma.end -= 1;
        assert!(channel.encode().is_err());
        channel.method_dma.end += 1;
        channel.userd_page = channel.instance.clone();
        assert!(channel.encode().is_err());
    });
    result.unwrap();
    assert_eq!(sim.calls, [103; 6]);
}

#[test]
fn external_vram_root_attach_detach_and_uncertain_reply() {
    let (result, sim, _, _) = run_then(0, false, true, |sim,time,mem,report| {
        use sex_gpu_nv::external_vas::ExternalVas;
        let mut s = rm::Session::new(mem, report.cmdq_seq, report.app_version);
        s.open_device(sim,time).unwrap();
        // This test owns all mock objects. The virtual device executes no DMA.
        unsafe {
            assert!(ExternalVas::new(2, 4096..8191).is_none());
            assert!(ExternalVas::new(rm::DEVICE, 4096..8192).is_none());
            assert!(ExternalVas::coherent_sysmem(2, 0..4096).is_none());
            for handle in [0x90fe0000, 0x90fe0001, 0x90fe0002] {
                let page = 0x123456000..0x123457000;
                let mut v = if handle == 0x90fe0002 { ExternalVas::coherent_sysmem(handle,page) }
                            else { ExternalVas::new(handle,page) }.unwrap();
                assert!(v.attach(&mut s,sim,time).is_err());
                v.allocate(&mut s,sim,time).unwrap();
                assert!(v.detach(&mut s,sim,time).is_err());
                if handle != 0x90fe0001 {
                    v.attach(&mut s,sim,time).unwrap();
                    assert!(v.attach(&mut s,sim,time).is_err());
                    v.detach(&mut s,sim,time).unwrap();
                    assert!(v.detach(&mut s,sim,time).is_err());
                    s.free(sim,time,rm::CLIENT,handle).unwrap();
                } else {
                    assert!(v.attach(&mut s,sim,time).is_err());
                    assert!(v.attach(&mut s,sim,time).is_err());
                    assert!(v.detach(&mut s,sim,time).is_err());
                }
            }
        }
    });
    result.unwrap();
    assert_eq!(sim.calls, [103,103,103,103,76,76,10,103,76,103,76,76,10]);
}

#[test]
fn external_vas_teardown_checks_unset_before_free_and_never_retries() {
    use sex_gpu_nv::external_vas::{ExternalVas, TeardownReceipt};

    for fail in [0, 107, 108, 109, 110, 111, 112] {
        let handle = if fail == 109 { 0x90fe0002 } else { 0x90fe0000 };
        let (result, sim, _, _) = run_then(0, false, true, |sim, time, mem, report| {
            let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            session.open_device(sim, time).unwrap();
            let page = 0x123456000..0x123457000;
            // The mock has no live channels or DMA on this VAS.
            let mut vas = unsafe {
                if fail == 109 { ExternalVas::coherent_sysmem(handle, page) }
                else { ExternalVas::new(handle, page) }
            }.unwrap();
            vas.allocate(&mut session, sim, time).unwrap();
            assert!(unsafe { vas.request_teardown(&mut session, sim, time) }.is_err());
            unsafe { vas.attach(&mut session, sim, time) }.unwrap();

            sim.fail_step = fail;
            let reply = unsafe { vas.request_teardown(&mut session, sim, time) };
            match fail {
                0 => assert_eq!(reply, Ok(TeardownReceipt {
                    vaspace: handle,
                    free: rm::FreeReply::Object { client: rm::CLIENT, object: handle },
                })),
                109 => assert_eq!(reply, Err(Error::Gsp("VAS FREE missing correlated object receipt"))),
                107 => assert_eq!(reply, Err(Error::Rm { what: 0x801814, status: 0x35 })),
                110 => assert_eq!(reply, Err(Error::Rm { what: rm::FN_FREE, status: 0x35 })),
                _ => assert!(reply.is_err()),
            }
            assert!(unsafe { vas.request_teardown(&mut session, sim, time) }.is_err());
            assert!(unsafe { vas.attach(&mut session, sim, time) }.is_err());
            assert!(vas.allocate(&mut session, sim, time).is_err());
        });
        result.unwrap();
        let mut calls = vec![103, 103, 103, 103, 76, 76];
        if matches!(fail, 107 | 108) {
            assert!(sim.free_requests.is_empty());
        } else {
            calls.push(rm::FN_FREE);
            assert_eq!(sim.free_requests, [handle]);
        }
        assert_eq!(sim.calls, calls);
    }
}

#[test]
fn binds_schedules_creates_copy_object_and_disables_without_releasing_pins() {
    use sex_gpu_nv::channel_lifecycle::CopyLifecycle;
    use std::{cell::Cell, rc::Rc};
    struct Pin(Rc<Cell<u32>>);
    impl Drop for Pin { fn drop(&mut self) { self.0.set(self.0.get()+1); } }

    let expected = [0xa06f0104,0xa06f0103,0xc7b5,0xc36f0108,0xa06f0103];
    for fail in 0..=5 {
        let drops = Rc::new(Cell::new(0));
        let (result, sim, _, _) = run_then(0, false, true, |sim,time,mem,report| {
            let mut s = rm::Session::new(mem,report.cmdq_seq,report.app_version);
            s.open_device(sim,time).unwrap();
            let plan = sex_gpu_nv::channel::CopyChannel {
                va_space:0x90f10000, channel_id:10, runqueue:1, copy_engine_type:11,
                ring_va:0x12345000..0x12346000, aperture: sex_gpu_nv::pte::Aperture::LocalVideo, instance:0x2000..0x3000,
                userd_page:0x4000..0x5000, method_dma:0x19000..0x1a234, reported_method_bytes:0x1234,
            };
            s.alloc_va_space(sim,time,rm::CLIENT,rm::DEVICE,plan.va_space).unwrap();
            // The host mock owns the simulated queue and has no hardware DMA.
            unsafe { s.alloc_copy_channel(sim,time,&plan).unwrap(); }
            let mut lifecycle = unsafe { CopyLifecycle::from_allocated(&plan,0x7777,Pin(drops.clone())) }.ok().unwrap();
            sim.fail_step = fail;
            assert!(lifecycle.disable(&mut s,sim,time).is_err());
            if fail == 0 || fail == 5 {
                assert_eq!(lifecycle.prepare(&mut s,sim,time),Ok(0x1234));
                assert_eq!(lifecycle.disable(&mut s,sim,time).is_ok(),fail==0);
            } else {
                assert!(lifecycle.prepare(&mut s,sim,time).is_err());
            }
            assert!(lifecycle.prepare(&mut s,sim,time).is_err());
            assert!(lifecycle.disable(&mut s,sim,time).is_err());
            assert_eq!(drops.get(),0);
            if fail == 0 {
                // Independently remove the mock objects before releasing pins.
                s.free(sim,time,rm::CLIENT,0x7777).unwrap();
                s.free(sim,time,rm::CLIENT,plan.handle()).unwrap();
                drop(unsafe {lifecycle.after_verified_teardown()});
            } else { drop(lifecycle); }
        });
        result.unwrap();
        assert_eq!(sim.lifecycle,&expected[..if fail==0 {5} else {fail}]);
        assert_eq!(drops.get(),u32::from(fail==0));
    }
}

#[test]
fn empty_channel_close_preserves_pins_and_stops_at_the_first_failure() {
    use sex_gpu_nv::channel_lifecycle::{CloseReceipt, CopyLifecycle};
    use std::{cell::Cell, rc::Rc};

    struct Pin(Rc<Cell<u32>>);
    impl Drop for Pin {
        fn drop(&mut self) { self.0.set(self.0.get() + 1); }
    }
    let plan = sex_gpu_nv::channel::CopyChannel {
        va_space: 0x90f10000, channel_id: 10, runqueue: 1, copy_engine_type: 11,
        ring_va: 0x12345000..0x12346000, aperture: sex_gpu_nv::pte::Aperture::LocalVideo, instance: 0x2000..0x3000,
        userd_page: 0x4000..0x5000, method_dma: 0x19000..0x1a234,
        reported_method_bytes: 0x1234,
    };
    for (fail, closes) in [(5, 0), (104, 1), (105, 2), (106, 2)] {
        let drops = Rc::new(Cell::new(0));
        let (result, sim, _, _) = run_then(0, false, true, |sim, time, mem, report| {
            let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            session.open_device(sim, time).unwrap();
            session.alloc_va_space(sim, time, rm::CLIENT, rm::DEVICE, plan.va_space).unwrap();
            unsafe { session.alloc_copy_channel(sim, time, &plan).unwrap(); }
            let mut lifecycle = unsafe {
                CopyLifecycle::from_allocated(&plan, 0x7777, Pin(drops.clone()))
            }.ok().unwrap();
            lifecycle.prepare(&mut session, sim, time).unwrap();
            assert!(unsafe { lifecycle.close_empty(&mut session, sim, time) }.is_err());

            sim.fail_step = fail;
            assert_eq!(lifecycle.disable(&mut session, sim, time).is_ok(), fail != 5);
            let receipt = unsafe { lifecycle.close_empty(&mut session, sim, time) };
            if fail == 106 {
                assert_eq!(receipt, Ok(CloseReceipt {
                    copy_object: rm::FreeReply::HeaderOnly,
                    channel: rm::FreeReply::Object { client: rm::CLIENT, object: plan.handle() },
                }));
            } else {
                assert!(receipt.is_err());
            }
            assert!(unsafe { lifecycle.close_empty(&mut session, sim, time) }.is_err());
        });
        result.unwrap();
        assert_eq!(sim.free_requests, [0x7777, plan.handle()][..closes]);
        assert_eq!(drops.get(), 0);
    }
}

fn reserve_mock_copy_vram(
    owner: &mut sex_gpu_nv::display_vram::DisplayVram, session: &mut rm::Session<'_, '_>,
    sim: &mut Sim, time: &mut impl Clock, report: &boot::Report,
) -> sex_gpu_nv::display_vram::CopyVramReservation {
    let info = session.static_info(sim, time).unwrap();
    let display = session.display_static_info(sim, time, &info).unwrap();
    sim.regs.insert(0x610060, 0xf);
    sim.regs.insert(0x610074, 4);
    let heads = session.ga104_head_modes(sim, time, Chip::decode(report.boot0).unwrap(), &info, &display).unwrap();
    // The simulated kernel has a disjoint boot framebuffer. The simulated
    // inherited firmware pool owns the first 24 MiB of local memory.
    let inherited = [sex_gpu_nv::layout::Range { addr: 0, size: 0x1800000 }];
    let vram = unsafe { owner.reserve_headless_copy_batch(&info, report, Some(true), heads, &inherited) }.unwrap();
    assert_eq!(vram.extent().addr, 0x1800000);
    vram
}

fn mock_copy_route(sim: &mut Sim, index: u32, base: u32) -> sex_gpu_nv::fifo::CopyRoute {
    let route = sex_gpu_nv::fifo::CopyRoute {
        index, descriptor: 0x793ceb00 + index, runlist: index - 1, runlist_base: base,
    };
    sim.regs.insert(base + 4, 0xc2200b); // 2048 channels
    sim.regs.insert(base + 0x10, 0x80041000);
    route
}

fn reserve_mock_copy_channel(sim: &mut Sim) -> sex_gpu_nv::channel::HostChannelReservation {
    let route = mock_copy_route(sim, 2, 0xc00400);
    let chip = sex_gpu_nv::chip::Chip::decode(0xb74000a1).unwrap();
    let mut host = unsafe { sex_gpu_nv::channel::HostCopyChannels::new() };
    host.reserve(sim, chip, &route, 10).unwrap()
}

#[test]
fn host_copy_reservation_owns_page_keys_globally_across_routes() {
    use sex_gpu_nv::{channel::HostCopyChannels, chip::Chip};
    let (result, _, _, _) = run_then(0, false, true, |sim, _, _, _| {
        let chip = Chip::decode(0xb74000a1).unwrap();
        let mut host = unsafe { HostCopyChannels::new() };
        let route = mock_copy_route(sim, 2, 0xc00400);
        let other = mock_copy_route(sim, 3, 0xc00800);
        let reservation = host.reserve(sim, chip, &route, 10).unwrap();
        drop(reservation);
        assert!(host.reserve(sim, chip, &other, 11).is_err());
        assert!(host.reserve(sim, chip, &route, 2048).is_err());
        assert!(host.reserve(sim, chip, &route, 4096).is_err());
        assert!(host.reserve(sim, chip, &route, 15).is_err());
        assert!(host.reserve(sim, chip, &other, 16).is_ok());
        assert!(host.reserve(sim, chip, &route, 2046).is_ok());
    });
    result.unwrap();
}

#[test]
fn rm_can_reject_a_host_reserved_channel_without_any_bind_or_publish() {
    use sex_gpu_nv::{channel::HostCopyChannels, chip::Chip, copy_dma::SmokeDma, copy_probe};
    let (result, sim, _, _) = run_with_tail(0, false, Some(0), |sim, time, memory, report, tail| {
        sim.copy_dma = Some(tail.bus);
        let (dma, _) = SmokeDma::reserve(tail, 0x1234, 0x400000).unwrap();
        let mut session = rm::Session::new(memory, report.cmdq_seq, report.app_version);
        session.open_device(sim, time).unwrap();
        let route = mock_copy_route(sim, 2, 0xc00400);
        let chip = Chip::decode(0xb74000a1).unwrap();
        let mut host = unsafe { HostCopyChannels::new() };
        let mut owner = sex_gpu_nv::display_vram::DisplayVram::default();
        let config = copy_probe::Config {
            vram: reserve_mock_copy_vram(&mut owner, &mut session, sim, time, &report), vaspace: 0x90fe0000,
            channel: host.reserve(sim, chip, &route, 10).unwrap(),
            runqueue: 1, copy_object: 0x7777,
        };
        let mut images = [[0; 4096]; 5];
        sim.fail_step = 113;
        let failure = unsafe { copy_probe::prepare(&mut session, sim, time, &mut images, config, dma) };
        assert!(matches!(failure, Err(copy_probe::Failure {
            stage: copy_probe::Stage::Channel,
            error: Error::Rm { what: 0xc56f, status: 0x35 },
        })));
        assert!(host.reserve(sim, chip, &route, 10).is_err());
        assert_eq!(sim.reg(0x180648c), 0);
    });
    result.unwrap();
    assert!(sim.lifecycle.is_empty());
    assert!(!sim.notes.iter().any(|line| line == "copy probe completed"));
}

#[test]
fn prepared_retirement_keeps_the_vas_until_explicit_teardown() {
    use sex_gpu_nv::{copy_dma::SmokeDma, copy_probe};
    let (result, sim, _, _) = run_with_tail(0, false, Some(0), |sim, time, memory, report, tail| {
        sim.copy_dma = Some(tail.bus);
        let (dma, _) = SmokeDma::reserve(tail, 0x1234, 0x400000).unwrap();
        let mut session = rm::Session::new(memory, report.cmdq_seq, report.app_version);
        session.open_device(sim, time).unwrap();
        let mut owner = sex_gpu_nv::display_vram::DisplayVram::default();
        let config = copy_probe::Config {
            vram: reserve_mock_copy_vram(&mut owner, &mut session, sim, time, &report), vaspace: 0x90fe0000,
            channel: reserve_mock_copy_channel(sim), runqueue: 1, copy_object: 0x7777,
        };
        let mut images = [[0; 4096]; 5];
        let prepared = unsafe { copy_probe::prepare(&mut session, sim, time, &mut images, config, dma) }.unwrap();
        let mut retired = unsafe { prepared.request_retirement(&mut session, sim, time) }.unwrap();
        assert_eq!(retired.channel_close.channel,
            rm::FreeReply::Object { client: rm::CLIENT, object: 0xf1f0000a });
        assert_eq!(sim.free_requests, [0x7777, 0xf1f0000a]);
        assert!(sim.objects.contains(&(0x90fe0000, 0x90f1)));
        // The fixture has never published GPU work and models drained DMA.
        let teardown = unsafe { retired.request_vas_teardown(&mut session, sim, time) }.unwrap();
        assert_eq!(teardown.vaspace, 0x90fe0000);
        assert_eq!(teardown.free,
            rm::FreeReply::Object { client: rm::CLIENT, object: 0x90fe0000 });
        assert!(unsafe { retired.request_vas_teardown(&mut session, sim, time) }.is_err());
        assert_eq!(sim.reg(0x180648c), 0);
    });
    result.unwrap();
    assert_eq!(sim.free_requests, [0x7777, 0xf1f0000a, 0x90fe0000]);
    assert!(!sim.objects.iter().any(|object| object.0 == 0x90fe0000));
    assert!(!sim.notes.iter().any(|line| line == "copy probe completed"));
}

#[test]
fn runs_the_private_vram_copy_probe_from_r535_boot_through_its_fence() {
    use sex_gpu_nv::{copy_dma::{SmokeDma, Verification}, copy_probe};
    let (result, sim, _, _) = run_with_tail(0, false, Some(0), |sim, time, memory, report, tail| {
        let bus = tail.bus;
        let (dma, _) = SmokeDma::reserve(tail, 0x1234, 0x400000).unwrap();
        sim.copy_dma = Some(bus);
        let mut session = rm::Session::new(memory, report.cmdq_seq, report.app_version);
        session.open_device(sim, time).unwrap();
        let mut owner = sex_gpu_nv::display_vram::DisplayVram::default();
        let config = copy_probe::Config {
            vram: reserve_mock_copy_vram(&mut owner, &mut session, sim, time, &report), vaspace: 0x90fe0000,
            channel: reserve_mock_copy_channel(sim), runqueue: 1, copy_object: 0x7777,
        };
        let mut images = [[0; 4096]; 5];
        let prepared = unsafe { copy_probe::prepare(&mut session, sim, time, &mut images, config, dma) }.unwrap();
        assert_eq!(sim.reg(0x180648c), 0, "arming leaves GP_PUT at zero");
        assert!(!sim.notes.iter().any(|line| line == "copy probe completed"));
        let mut probe = unsafe { prepared.publish(&mut session, sim, time) }.unwrap();
        assert_eq!(probe.completion(&mut session, sim, time), Ok(Verification::Complete));
        probe.request_stop(&mut session, sim, time).unwrap();
        assert_eq!(probe.completion(&mut session, sim, time), Ok(Verification::Complete));
    });
    result.unwrap();
    assert_eq!(sim.notes.iter().filter(|line| *line == "copy probe completed").count(), 1);
    assert_eq!(sim.lifecycle, [0xa06f0104, 0xa06f0103, 0xc7b5, 0xc36f0108, 0xa06f0103]);
}

#[test]
fn runs_two_coherent_vram_round_trips_in_one_epoch() {
    use sex_gpu_nv::{copy_dma::{CopyPayload, Verification, MAX_COPY_BYTES}, copy_probe, display_vram::DisplayVram, memory_list::{self, FreeState, RegisteredCopyVram}};

    for case in [0, 1, 2, 113] {
        let (result, _, _, _) = run_with_tail(0, false, Some(0), |sim, clock, memory, report, tail| {
            let base = tail.bus;
            sim.copy_dma = Some(base);
            sim.coherent_copy = true;
            sim.coherent_vram = Some([vec![0xff; 64], vec![0xff; MAX_COPY_BYTES]]);
            sim.fail_step = case;
            let mut session = rm::Session::new(memory, report.cmdq_seq, report.app_version);
            session.open_device(sim, clock).unwrap();
            let mut owner = DisplayVram::default();
            let reservation = reserve_mock_copy_vram(&mut owner, &mut session, sim, clock, &report);
            let calls = sim.calls.len();
            let registration = unsafe { RegisteredCopyVram::register(&mut session, sim, clock, reservation) };
            assert_eq!(&sim.calls[calls..], &[memory_list::FUNCTION]);
            if case == 1 || case == 2 {
                assert!(registration.is_err());
                assert_eq!(sim.reg(0x180648c), 0);
                assert!(sim.free_requests.is_empty());
                assert!(owner.reserve_copy_batch(&session.static_info(sim, clock).unwrap(), 0x2000000, Some(&[])).is_err());
                return;
            }
            let (mut registration, shape) = registration.unwrap();
            assert_eq!(shape, memory_list::Reply::Acknowledged);
            let route = mock_copy_route(sim, 2, 0xc00400);
            let chip = Chip::decode(report.boot0).unwrap();
            let mut host = unsafe { sex_gpu_nv::channel::HostCopyChannels::new() };
            let mut tail = tail;
            let mut previous = vec![0; 64];
            let mut retired = Vec::new();
            for (pass, (seed, bytes)) in [(0xb7, 64), (0x48, MAX_COPY_BYTES)].into_iter().enumerate() {
                let base = tail.bus;
                sim.copy_dma = Some(base);
                let chid = pass as u16 * 8;
                let config = copy_probe::CoherentConfig {
                    vaspace: 0x90fe0002 + pass as u32,
                    channel: host.reserve(sim, chip, &route, chid).unwrap(),
                    runqueue: 0, copy_object: 0x7777 + pass as u32, method_bytes: 0x1234,
                    window: 0x400000 + pass as u64 * sex_gpu_nv::copy_vm::WINDOW_BYTES,
                };
                let page = registration.reserve_page().unwrap();
                assert_eq!(page.extent().addr, 0x1800000 + pass as u64 * 4096);
                let prepared = unsafe {
                    if pass == 0 {
                        copy_probe::prepare_coherent_vram_seeded(&mut session, sim, clock, config, tail, seed, page)
                    } else {
                        let payload = CopyPayload::new(bytes, seed).unwrap();
                        copy_probe::prepare_coherent_vram_payload(&mut session, sim, clock, config, tail, payload, page)
                    }
                };
                if case == 113 {
                    assert!(matches!(prepared, Err(copy_probe::Failure { stage: copy_probe::Stage::Channel, .. })));
                    assert_eq!(registration.reserve_page().unwrap().extent().addr, 0x1801000);
                    break;
                }
                let (mut prepared, unused) = prepared.unwrap();
                assert_eq!(unused.bus, base + 0xe000);
                assert_eq!(prepared.diagnostic_r535_doorbell(route.runlist, chid), Ok(0x10000 + u32::from(chid)));
                let probe = unsafe { prepared.publish(&mut session, sim, clock) }.unwrap();
                let copied = sim.bus(base + 64, bytes).to_vec();
                let vram = sim.coherent_vram.as_ref().unwrap();
                assert_eq!(vram[pass], copied);
                if pass == 0 {
                    assert!(vram[1].iter().all(|byte| *byte == 0xff));
                } else {
                    assert_eq!(vram[0], previous);
                }
                assert_eq!(probe.completion(&mut session, sim, clock), Ok(Verification::Pending));
                w32(sim.bus_mut(base + 0x2004, 4), 0, 2);
                if pass != 0 {
                    assert_ne!(&copied[..previous.len()], previous);
                    sim.bus_mut(base + 0x1040, 64).copy_from_slice(&previous);
                    assert_eq!(probe.completion(&mut session, sim, clock), Ok(Verification::DataMismatch));
                    sim.bus_mut(base + 0x1040, 64).copy_from_slice(&copied[..64]);
                }
                let guard = base + 0x1040 + bytes as u64;
                sim.bus_mut(guard, 1)[0] ^= 1;
                assert_eq!(probe.completion(&mut session, sim, clock), Ok(Verification::GuardChanged));
                sim.bus_mut(guard, 1)[0] ^= 1;
                assert_eq!(probe.completion(&mut session, sim, clock), Ok(Verification::Complete));
                let closed = unsafe { probe.request_completed_retirement(&mut session, sim, clock) }.unwrap();
                assert!(matches!(closed.channel_close.channel, rm::FreeReply::Object { object, .. }
                    if object == 0xf1f00000 + u32::from(chid)));
                assert!(sim.objects.contains(&(0x90fe0002, 0x90f1)));
                assert_eq!(sim.bus(base + 0x1040, bytes), &copied);
                retired.push(closed);
                previous = copied;
                tail = unused;
            }
            if case == 0 {
                assert_eq!(sim.free_requests, [0x7777, 0xf1f00000, 0x7778, 0xf1f00008]);
                assert!(sim.objects.contains(&(0x90fe0003, 0x90f1)));
                for index in 2..memory_list::MAX_PAGES {
                    assert_eq!(registration.reserve_page().unwrap().extent().addr, 0x1800000 + index as u64 * 4096);
                }
                assert!(registration.reserve_page().is_err());
            }
            assert!(sim.objects.contains(&(memory_list::COPY_HANDLE, memory_list::CLASS)));
            assert!(!sim.free_requests.contains(&memory_list::COPY_HANDLE));
            if case == 0 {
                // The two channel closures and verified copies precede both
                // VAS UNSET/FREE requests; only then can class-0x82 be freed.
                for (pass, token) in retired.iter_mut().enumerate() {
                    let receipt = unsafe { token.request_vas_teardown(&mut session, sim, clock) }.unwrap();
                    assert_eq!(receipt.vaspace, 0x90fe0002 + pass as u32);
                    assert_eq!(receipt.free, rm::FreeReply::Object {
                        client: rm::CLIENT, object: receipt.vaspace,
                    });
                }
                let free = unsafe {
                    registration.request_free_after_vas_retirement(&mut session, sim, clock)
                }.unwrap();
                assert_eq!(free, rm::FreeReply::Object {
                    client: rm::CLIENT, object: memory_list::COPY_HANDLE,
                });
                assert_eq!(registration.free_state(), FreeState::Identified);
                assert_eq!(&sim.free_requests[4..], &[0x90fe0002, 0x90fe0003, memory_list::COPY_HANDLE]);
            }
        });
        result.unwrap();
    }
}

#[test]
fn prepares_completes_and_retires_a_copy_backed_entirely_by_coherent_dma() {
    use sex_gpu_nv::{copy_dma::Verification, copy_probe};
    for failure in [0, 113, 119] {
        let reject = failure != 0;
        let (result, sim, _, _) = run_with_tail(0, false, Some(0), |sim, time, memory, report, tail| {
            sim.copy_dma = Some(tail.bus);
            sim.coherent_copy = true;
            sim.fail_step = failure;
            let mut session = rm::Session::new(memory, report.cmdq_seq, report.app_version);
            session.open_device(sim, time).unwrap();
            let config = copy_probe::CoherentConfig {
                vaspace: 0x90fe0002, channel: reserve_mock_copy_channel(sim),
                runqueue: 1, copy_object: 0x7777, method_bytes: 0x1234, window: 0x400000,
            };
            let base = tail.bus;
            let len = tail.len();
            let prepared = unsafe { copy_probe::prepare_coherent_seeded(&mut session, sim, time, config, tail, 0xe3) };
            if reject {
                let error = if failure == 113 { Error::Rm { what: 0xc56f, status: 0x35 } }
                    else { Error::Gsp("unexpected coherent channel backing reply") };
                assert!(matches!(prepared, Err(copy_probe::Failure {
                    stage: copy_probe::Stage::Channel, error: actual,
                }) if actual == error));
                return;
            }
            assert!(!sim.notes.iter().any(|line| line == "coherent copy completed"));
            let (prepared, unused) = prepared.unwrap();
            assert_eq!((unused.bus, unused.len()), (base + 0xe000, len - 0xe000));
            let probe = unsafe { prepared.publish(&mut session, sim, time) }.unwrap();
            // The doorbell emulates FIFO consumption and the original copy.
            // The independent terminal semaphore can arrive later.
            assert_eq!(r32(sim.bus(base + 0x2000, 4), 0), 1);
            assert_eq!(r32(sim.bus(base + 0x2004, 4), 0), 0);
            assert_eq!(probe.completion(&mut session, sim, time), Ok(Verification::Pending));
            w32(sim.bus_mut(base + 0x2004, 4), 0, 2);
            assert_eq!(probe.completion(&mut session, sim, time), Ok(Verification::Complete));
            // A terminal token also cannot stand in for the original copy fence.
            w32(sim.bus_mut(base + 0x2000, 4), 0, 0);
            assert_eq!(probe.completion(&mut session, sim, time), Ok(Verification::Pending));
            w32(sim.bus_mut(base + 0x2000, 4), 0, 1);
            let mut retired = unsafe { probe.request_completed_retirement(&mut session, sim, time) }.unwrap();
            // Sim independently verifies all accesses synchronous and drained.
            let receipt = unsafe { retired.request_vas_teardown(&mut session, sim, time) }.unwrap();
            assert_eq!(receipt.vaspace, 0x90fe0002);
        });
        result.unwrap();
        assert_eq!(sim.notes.iter().any(|line| line == "coherent copy completed"), !reject);
        if reject {
            assert!(sim.lifecycle.is_empty());
            assert!(sim.free_requests.is_empty());
            assert!(sim.objects.iter().any(|object| object.0 == 0x90fe0002));
        } else {
            assert_eq!(sim.free_requests, [0x7777, 0xf1f0000a, 0x90fe0002]);
        }
    }
}

#[test]
fn completed_copy_retirement_requires_acknowledged_idle_stop_before_free() {
    use sex_gpu_nv::{copy_dma::SmokeDma, copy_probe};
    for fault in [0, 6, 104, 114, 115, 116, 117, 118, 120] {
        let (result, sim, _, _) = run_with_tail(0, false, Some(0), |sim, time, memory, report, tail| {
            sim.copy_dma = Some(tail.bus);
            let (dma, _) = SmokeDma::reserve(tail, 0x1234, 0x400000).unwrap();
            let mut session = rm::Session::new(memory, report.cmdq_seq, report.app_version);
            session.open_device(sim, time).unwrap();
            let mut owner = sex_gpu_nv::display_vram::DisplayVram::default();
            let config = copy_probe::Config {
                vram: reserve_mock_copy_vram(&mut owner, &mut session, sim, time, &report),
                vaspace: 0x90fe0000, channel: reserve_mock_copy_channel(sim),
                runqueue: 1, copy_object: 0x7777,
            };
            let mut images = [[0; 4096]; 5];
            sim.fail_step = fault;
            let probe = unsafe { copy_probe::start(&mut session, sim, time, &mut images, config, dma) }.unwrap();
            let result = unsafe {
                probe.request_completed_retirement_checked(&mut session, sim, time, |sim, _| {
                    assert!(sim.lifecycle.contains(&0xa06f0112));
                    assert!(sim.free_requests.is_empty());
                    if fault == 120 { return Err(Error::Gsp("GA104 copy channel idle check timed out")); }
                    Ok(())
                })
            };
            assert_eq!(result.is_ok(), fault == 0);
            if let Ok(retired) = result {
                assert_eq!(retired.channel_close.channel,
                           rm::FreeReply::Object { client: rm::CLIENT, object: 0xf1f0000a });
            }
        });
        result.unwrap();
        assert_eq!(sim.lifecycle.contains(&0xa06f0112), fault != 6);
        assert_eq!(sim.lifecycle.iter().filter(|&&op| op == 0xa06f0103).count(), 1);
        assert_eq!(sim.free_requests, match fault {
            0 => &[0x7777, 0xf1f0000a][..],
            104 | 118 => &[0x7777][..],
            _ => &[],
        });
        assert!(sim.objects.iter().any(|object| object.0 == 0x90fe0000));
    }
}

#[test]
fn copy_probe_requires_consumed_fifo_entry_even_with_matching_fence_and_bytes() {
    use sex_gpu_nv::{copy_dma::{SmokeDma, Verification}, copy_probe};
    let (result, sim, _, _) = run_with_tail(0, false, Some(0), |sim, time, memory, report, tail| {
        sim.copy_dma = Some(tail.bus);
        let (dma, _) = SmokeDma::reserve(tail, 0x1234, 0x400000).unwrap();
        let mut session = rm::Session::new(memory, report.cmdq_seq, report.app_version);
        session.open_device(sim, time).unwrap();
        let mut owner = sex_gpu_nv::display_vram::DisplayVram::default();
        let config = copy_probe::Config {
            vram: reserve_mock_copy_vram(&mut owner, &mut session, sim, time, &report), vaspace: 0x90fe0000,
            channel: reserve_mock_copy_channel(sim), runqueue: 1, copy_object: 0x7777,
        };
        let mut images = [[0; 4096]; 5];
        sim.fail_step = 9; // synthesize matching data and fence before GP_GET advances
        let probe = unsafe { copy_probe::start(&mut session, sim, time, &mut images, config, dma) }.unwrap();
        assert_eq!(probe.completion(&mut session, sim, time), Ok(Verification::Pending));
        for (get, put) in [(2, 1), (1, 0), (u32::MAX, 1)] {
            sim.regs.insert(0x1806488, get);
            sim.regs.insert(0x180648c, put);
            assert_eq!(probe.completion(&mut session, sim, time),
                       Err(Error::Gsp("unexpected copy FIFO indices")));
        }
        sim.regs.insert(0x1806488, 1);
        sim.regs.insert(0x180648c, 1);
        assert_eq!(probe.completion(&mut session, sim, time), Ok(Verification::Complete));
    });
    result.unwrap();
    assert!(sim.notes.iter().any(|line| line == "copy probe completed"));
}

#[test]
fn refuses_work_after_a_fault_between_channel_setup_and_submission() {
    use sex_gpu_nv::{copy_dma::SmokeDma, copy_probe};
    let (result, sim, _, _) = run_with_tail(0, false, Some(0), |sim, time, memory, report, tail| {
        sim.copy_dma = Some(tail.bus);
        let (dma, _) = SmokeDma::reserve(tail, 0x1234, 0x400000).unwrap();
        let mut session = rm::Session::new(memory, report.cmdq_seq, report.app_version);
        session.open_device(sim, time).unwrap();
        let mut owner = sex_gpu_nv::display_vram::DisplayVram::default();
        let config = copy_probe::Config {
            vram: reserve_mock_copy_vram(&mut owner, &mut session, sim, time, &report), vaspace: 0x90fe0000,
            channel: reserve_mock_copy_channel(sim), runqueue: 1, copy_object: 0x7777,
        };
        let mut images = [[0; 4096]; 5];
        let prepared = unsafe { copy_probe::prepare(&mut session, sim, time, &mut images, config, dma) }.unwrap();
        sim.gsp_send(rpc::EV_MMU_FAULT_QUEUED, &[]);
        assert!(matches!(
            unsafe { prepared.publish(&mut session, sim, time) },
            Err(copy_probe::Failure {
                stage: copy_probe::Stage::Ring, error: Error::Gsp("GSP reported a fault during the copy probe"),
            })
        ));
        assert_eq!(sim.reg(0x180648c), 0);
    });
    result.unwrap();
    assert!(!sim.notes.iter().any(|line| line == "copy probe completed"));
    assert!(sim.objects.contains(&(0xf1f0000a, 0xc56f)));
}

#[test]
fn copy_probe_keeps_an_absent_fence_pending_and_refuses_a_bad_publication() {
    use sex_gpu_nv::{copy_dma::{SmokeDma, Verification}, copy_probe};
    for fault in [6, 7, 8] {
        let (result, sim, _, _) = run_with_tail(0, false, Some(0), |sim, time, memory, report, tail| {
            sim.copy_dma = Some(tail.bus);
            sim.fail_step = fault;
            let (dma, _) = SmokeDma::reserve(tail, 0x1234, 0x400000).unwrap();
            let mut session = rm::Session::new(memory, report.cmdq_seq, report.app_version);
            session.open_device(sim, time).unwrap();
            let mut owner = sex_gpu_nv::display_vram::DisplayVram::default();
            let config = copy_probe::Config {
                vram: reserve_mock_copy_vram(&mut owner, &mut session, sim, time, &report), vaspace: 0x90fe0000,
                channel: reserve_mock_copy_channel(sim), runqueue: 1, copy_object: 0x7777,
            };
            let mut images = [[0; 4096]; 5];
            let probe = unsafe { copy_probe::start(&mut session, sim, time, &mut images, config, dma) };
            if fault == 6 {
                assert_eq!(probe.unwrap().completion(&mut session, sim, time), Ok(Verification::Pending));
            } else if fault == 8 {
                assert_eq!(probe.unwrap().completion(&mut session, sim, time),
                           Err(Error::Gsp("GSP reported a fault during the copy probe")));
                assert_eq!(session.first_fault(), Some(rm::FaultNotice::MmuFaultQueued));
            } else {
                assert!(matches!(probe, Err(copy_probe::Failure {
                    stage: copy_probe::Stage::Ring, error: Error::Gsp("copy GP_PUT readback mismatch"),
                })));
            }
        });
        result.unwrap();
        assert_eq!(sim.notes.iter().any(|line| line == "copy probe completed"), fault == 8);
        // No automatic FREE or detach may recycle possibly reachable backing.
        assert!(sim.objects.contains(&(0x90fe0000, 0x90f1)));
        assert!(sim.objects.contains(&(0xf1f0000a, 0xc56f)));
    }
}

#[test]
fn samples_only_present_ga104_heads_before_display_allocation() {
    use sex_gpu_nv::head_state::HeadModes;
    let (result, _, _, _) = run_then(0, false, true, |sim, t, mem, rep| {
        let mut s = rm::Session::new(mem, rep.cmdq_seq, rep.app_version);
        let info = s.static_info(sim, t).unwrap();
        let display = s.display_static_info(sim, t, &info).unwrap();
        let chip = Chip::decode(rep.boot0).unwrap();
        sim.regs.insert(0x610060, 0b1101);
        sim.regs.insert(0x610074, 4);
        sim.regs.insert(0x612078, 0x10); // head 0 sleeping
        sim.regs.insert(0x612878, u32::MAX); // fused off
        sim.regs.insert(0x613078, 0x100); // head 2 snoozing
        sim.regs.insert(0x613878, 0x200); // head 3 awake
        assert_eq!(s.ga104_head_modes(sim, t, chip, &info, &display).unwrap(), HeadModes {
            ip_version: 0x04010000, present: 13, sleep: 1, snooze: 4, awake: 8,
        });
        for (reg, bad) in [(0x610060, 0), (0x610060, 0x80), (0x610060, u32::MAX),
                           (0x610074, 2), (0x610074, u32::MAX), (0x613878, 0x300)] {
            let old = sim.regs.insert(reg, bad).unwrap();
            assert!(s.ga104_head_modes(sim, t, chip, &info, &display).is_err());
            sim.regs.insert(reg, old);
        }
        sim.regs.insert(0x613078, 0);
        sim.regs.insert(0x613878, 0);
        let sleeping = s.ga104_head_modes(sim, t, chip, &info, &display).unwrap();
        assert_eq!((sleeping.sleep, sleeping.snooze, sleeping.awake), (13, 0, 0));
        sim.display_ip = 0x0404_0000;
        assert!(s.ga104_head_modes(sim, t, chip, &info, &display).is_err());
        let calls = sim.calls.len();
        let ada = Chip::decode(0x1940_0000).unwrap();
        assert!(s.ga104_head_modes(sim, t, ada, &info, &display).is_err());
        assert_eq!(sim.calls.len(), calls);
        assert!(sim.display_instance.is_none());
    });
    result.unwrap();
}

#[test]
fn retires_never_bound_vram_only_on_an_identified_free_and_never_retries() {
    use sex_gpu_nv::rm_vram::{CopyVramAllocation, NeverBoundRetirement};

    for fail_step in [0, 220, 221, 222, 223, 224] {
        let (result, _, _, _) = run_then(0, false, true, |sim, clock, mem, report| {
            let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            session.open_device(sim, clock).unwrap();
            sim.fail_step = fail_step;
            let mut owner = CopyVramAllocation::default();
            let handle = owner.handle();
            let fb = 8 << 30;
            assert!(unsafe { owner.retire_never_bound(&mut session, sim, clock) }.is_err());
            assert!(sim.free_requests.is_empty());
            unsafe { owner.allocate(&mut session, sim, clock, fb) }.unwrap();
            assert_eq!(owner.extent().map(|extent| extent.addr), Some(0x2000));
            let reply = unsafe { owner.retire_never_bound(&mut session, sim, clock) };
            let expected = match fail_step {
                0 => Ok(NeverBoundRetirement { client: rm::CLIENT, handle }),
                220 => Err(Error::Gsp("copy VRAM FREE missing correlated object receipt")),
                221 => Err(Error::Gsp("unexpected RM_FREE reply")),
                222 => Err(Error::Rm { what: rm::FN_FREE, status: 0x35 }),
                223 => Err(Error::Gsp("timed out waiting for an RPC reply")),
                224 => Err(Error::Gsp("RM fault during copy VRAM FREE")),
                _ => unreachable!(),
            };
            assert_eq!(reply, expected);
            assert!(owner.extent().is_none());
            let calls = sim.calls.len();
            assert!(unsafe { owner.retire_never_bound(&mut session, sim, clock) }.is_err());
            assert!(unsafe { owner.allocate(&mut session, sim, clock, fb) }.is_err());
            assert_eq!(sim.calls.len(), calls);
            assert_eq!(sim.free_requests, [handle]);
        });
        result.unwrap();
    }
}

#[test]
fn registered_copy_vram_free_is_one_shot_and_never_releases_host_extent() {
    use sex_gpu_nv::{display_vram::DisplayVram, memory_list::{FreeState, RegisteredCopyVram}};

    for fail_step in [0, 225, 226, 227, 228, 229] {
        let (result, _, _, _) = run_with_tail(0, false, Some(0), |sim, clock, memory, report, _| {
            let mut session = rm::Session::new(memory, report.cmdq_seq, report.app_version);
            session.open_device(sim, clock).unwrap();
            let mut owner = DisplayVram::default();
            let reservation = reserve_mock_copy_vram(&mut owner, &mut session, sim, clock, &report);
            let (mut registration, _) = unsafe {
                RegisteredCopyVram::register(&mut session, sim, clock, reservation)
            }.unwrap();
            let extent = registration.extent();
            assert_eq!(registration.free_state(), FreeState::Registered);
            sim.fail_step = fail_step;
            // No VAS or channel was created in this case, so the registration
            // has no GPU reference when FREE is requested.
            let result = unsafe {
                registration.request_free_after_vas_retirement(&mut session, sim, clock)
            };
            assert_eq!(result.is_ok(), fail_step == 0);
            assert_eq!(registration.free_state(), if fail_step == 0 {
                FreeState::Identified
            } else {
                FreeState::Uncertain
            }, "fail_step={fail_step}");
            assert_eq!(registration.extent(), extent);
            assert!(registration.reserve_page().is_err());
            let calls = sim.calls.len();
            assert!(unsafe {
                registration.request_free_after_vas_retirement(&mut session, sim, clock)
            }.is_err());
            assert_eq!(sim.calls.len(), calls);
        });
        result.unwrap();
    }
}

#[test]
fn distinguishes_header_only_free_from_object_status() {
    let (result,_,_,_) = run_then(0,false,true,|sim,time,mem,report| {
        let mut s = rm::Session::new(mem,report.cmdq_seq,report.app_version);
        let mut free = |object| s.free_receipt(sim,time,rm::CLIENT,object);
        assert_eq!(free(0xffff0000), Ok(rm::FreeReply::Object { client:rm::CLIENT, object:0xffff0000 }));
        assert_eq!(free(0xffff0001), Ok(rm::FreeReply::HeaderOnly));
        for object in 0xffff0002..=0xffff0006 {
            assert!(matches!(free(object),Err(Error::Gsp(_))));
        }
        assert_eq!(free(0xffff0007), Err(Error::Rm { what:10,status:0x35 }));
    });
    result.unwrap();
}

#[test]
fn idle_queue_service_is_bounded_and_marks_an_unsolicited_reply_uncertain() {
    let (result, _, _, _) = run_then(0, false, true, |sim, time, mem, report| {
        let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
        sim.gsp_send(rpc::EV_UCODE_LIBOS_PRINT, b"healthy");
        sim.gsp_send(rpc::EV_MMU_FAULT_QUEUED, &[]);
        assert_eq!(session.poll_events(sim, time, 1), Ok(1));
        assert_eq!(session.first_fault(), None);
        assert_eq!(session.poll_events(sim, time, 4), Ok(1));
        assert_eq!(session.first_fault(), Some(rm::FaultNotice::MmuFaultQueued));

        sim.gsp_send(rm::FN_FREE, &[]);
        assert_eq!(session.poll_events(sim, time, 4), Err(Error::Gsp("unsolicited RM reply")));
        let calls = sim.calls.len();
        assert_eq!(session.static_info(sim, time), Err(Error::Gsp("previous RPC reply remains outstanding")));
        assert_eq!(sim.calls.len(), calls);
    });
    result.unwrap();
}

#[test]
fn retains_first_async_fault_while_receiving_normal_replies() {
    use rm::FaultNotice;
    let mut rc = [0u8; 20];
    for (i, v) in [11, 0x123, 31, 2].into_iter().enumerate() { w32(&mut rc, i*4, v); }
    rc[16..].copy_from_slice(&[0x34,0x12,0xff,0xff]); // two bytes of C tail padding
    for (event, body, expected) in [
        (0x1004, &rc[..], FaultNotice::Recovery {engine:11,chid:0x123,exception:31,scope:2,partition:0x1234}),
        (0x1004, &rc[..18], FaultNotice::Malformed {event:0x1004,bytes:18,result:0}),
        (0x1005, &rc[..0], FaultNotice::MmuFaultQueued),
        (0x1005, &rc[..1], FaultNotice::Malformed {event:0x1005,bytes:1,result:0}),
    ] {
        let (result, _, _, _) = run_then(0,false,true,|sim,time,mem,report| {
            let mut s = rm::Session::new(mem,report.cmdq_seq,report.app_version);
            assert_eq!(s.first_fault(),None);
            sim.gsp_send(event,body);
            s.free(sim,time,rm::CLIENT,10).unwrap();
            assert_eq!(s.first_fault(),Some(expected));
            sim.gsp_send(rpc::EV_MMU_FAULT_QUEUED,&[]);
            s.free(sim,time,rm::CLIENT,11).unwrap();
            assert_eq!(s.first_fault(),Some(expected));
        });
        result.unwrap();
    }
}

#[test]
fn distinguishes_async_copy_capability_from_graphics_and_performance_bits() {
    use sex_gpu_nv::fifo::CopyRoute;
    let (result, _, _, _) = run_then(0, false, true, |sim,time,mem,report| {
        let mut s = rm::Session::new(mem, report.cmdq_seq, report.app_version);
        let info = s.static_info(sim,time).unwrap();
        let mut route = CopyRoute { index:0, descriptor:0x52, runlist:4, runlist_base:0x904000 };
        for (index, eligible) in [(0,false),(1,true),(2,false)] {
            route.index = index;
            let caps = s.physical_copy_caps(sim,time,&info,&route).unwrap();
            assert_eq!(caps.engine_type,9+index);
            assert_eq!(caps.supports_async_sysmem_copy(),eligible);
        }
        route.index = 3;
        assert!(s.physical_copy_caps(sim,time,&info,&route).is_err());
        let calls = sim.calls.len();
        route.index = 10;
        assert!(s.physical_copy_caps(sim,time,&info,&route).is_err());
        assert_eq!(sim.calls.len(), calls);
    });
    result.unwrap();
}

#[test]
fn firmware_error_on_init_done_prevents_ready_and_rm() {
    let (r, sim, steps, _) = run_with_tail(0, false, Some(0x56), |_,_,_,_,_| panic!("RM after failed init"));
    let err = r.unwrap_err();
    assert_eq!((err.step,err.error), (Step::InitDone, Error::Rpc {function:0x1001,status:0x56}));
    assert_eq!(steps.last(), Some(&Step::Booter));
    assert!(sim.calls.is_empty());
}

#[test]
fn pins_instance_after_unconfirmed_display_common_open() {
    use sex_gpu_nv::display::CommonStage;
    let (result, _, _, _) = run_then(0, false, true, |sim, t, mem, rep| {
        let mut s = rm::Session::new(mem, rep.cmdq_seq, rep.app_version);
        let info = s.static_info(sim, t).unwrap();
        let mut owner = sex_gpu_nv::display_vram::DisplayVram::default();
        // Leave the caller's device unopened to inject an allocation failure
        // after firmware has accepted the registration control.
        owner.reserve_instance(&info, rep.layout.non_wpr_heap.addr, Some(&[])).unwrap();
        assert!(unsafe { owner.register_and_open_common(&mut s, sim, t, &info) }.is_err());
        let i = owner.instance().unwrap();
        assert_eq!(Some(i.address()), sim.display_instance);
        assert_eq!(i.common_stage(), CommonStage::AllocationUnconfirmed);
        let calls = sim.calls.len();
        assert!(unsafe { owner.register_and_open_common(&mut s, sim, t, &info) }.is_err());
        assert_eq!(sim.calls.len(), calls);
        assert!(owner.reserve_instance(&info, rep.layout.non_wpr_heap.addr, Some(&[])).is_err());
    });
    result.unwrap();
}

#[test]
fn reads_firmware_interrupt_vectors_on_the_internal_subdevice() {
    use sex_gpu_nv::interrupts::Engine;
    let (result, _, _, _) = run_then(0,false,true,|sim,time,mem,report| {
        let mut s = rm::Session::new(mem,report.cmdq_seq,report.app_version);
        let info = s.static_info(sim,time).unwrap();
        let table = s.interrupt_table(sim,time,&info).unwrap();
        let mut entries = table.entries();
        assert_eq!(entries.len(),4);
        let gsp = entries.next().unwrap();
        assert_eq!((gsp.engine_idx,gsp.engine,gsp.pmc_intr_mask,gsp.stall,gsp.nonstall),
                   (49,Engine::Gsp,0x1010,0,u32::MAX));
        assert_eq!(entries.map(|e|e.engine).collect::<Vec<_>>(),
                   [Engine::Copy(2),Engine::Display,Engine::Other(0x1234)]);
        assert_eq!(table.subtree_ranges().collect::<Vec<_>>(),
                   [(1,2),(3,4),(5,6),(7,8),(9,10),(11,12),(255,255)]);
        for _ in 0..4 {assert!(matches!(s.interrupt_table(sim,time,&info),Err(Error::Gsp(_))));}
        assert!(matches!(s.interrupt_table(sim,time,&info),Err(Error::Rm {what:0x20800a5c,status:0x56})));
    });
    result.unwrap();
}

#[test]
fn opens_display_root_and_channels_and_retains_partial_failure() {
    use sex_gpu_nv::{display_dma::{ChannelStage, DisplayChannels}, display_vram::DisplayVram, Dma};
    for fail in [0,40] {
        let (result, _, _, _) = run_then(0,false,true,|sim,t,mem,rep| {
            let mut s = rm::Session::new(mem, rep.cmdq_seq, rep.app_version);
            let info = s.static_info(sim,t).unwrap();
            s.open_device(sim,t).unwrap();
            let mut owner = DisplayVram::default();
            owner.reserve_instance(&info,rep.layout.non_wpr_heap.addr,Some(&[])).unwrap();
            unsafe { owner.register_and_open_common(&mut s,sim,t,&info) }.unwrap();
            let page = |bus| Dma::new(Box::leak(Box::new([0xa5;4096])),bus);
            assert!(DisplayChannels::reserve(&mut owner,2,4,page(0x8000),page(0x8000)).is_err());
            let mut channels = DisplayChannels::reserve(&mut owner,2,4,page(0x8000),page(0x9000)).unwrap();
            sim.fail_step = fail;
            let opened = unsafe { channels.open(&mut s,sim,t,&info) };
            assert_eq!(opened.is_ok(),fail == 0);
            assert_eq!(channels.stage(),if fail == 0 { ChannelStage::Open } else { ChannelStage::WindowAllocation });
            assert!(sim.objects.contains(&(0xc67d0000,0xc67d)));
            if fail == 0 {
                use sex_gpu_nv::scanout::{plan_1080p60, LinearImage};
                let monitor = s.tmds_monitor(sim, t, 8).unwrap().unwrap();
                let image = LinearImage { context: 0xbeef, offset: 0, allocation_bytes: 7680 * 1080, pitch_bytes: 7680 };
                let plan = plan_1080p60(&monitor, 1, 2, 0xf, 0xff, image).unwrap();
                let wrong = plan_1080p60(&monitor, 1, 3, 0xf, 0xff, image).unwrap();
                assert!(channels.stage_scanout(sim, &wrong).is_err());
                sim.regs.insert(0x692004, 1);
                assert_eq!(channels.stage_scanout(sim, &plan), Err(Error::Gsp("display DMA channel has nonzero PUT or GET")));
                sim.regs.insert(0x692004, 0);
                assert_eq!(channels.stage_scanout(sim, &plan).unwrap().core_update, 44);
                assert_eq!(channels.stage(), ChannelStage::Staged);
                assert!(channels.stage_scanout(sim, &plan).is_err());
            }
            let calls = sim.calls.len();
            assert!(unsafe { channels.open(&mut s,sim,t,&info) }.is_err());
            drop(channels);
            assert!(DisplayChannels::reserve(&mut owner,2,4,page(0xa000),page(0xb000)).is_err());
            assert_eq!(sim.calls.len(),calls);
        });
        result.unwrap();
    }
}

#[test]
fn stages_scanout_ramht_after_registration_and_keeps_failed_bindings_unpublished() {
    use sex_gpu_nv::{display_ramht, display_vram::DisplayVram};
    for fail in [0, 41] {
        let (result, _, _, _) = run_then(0, false, true, |sim, time, mem, report| {
            let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            let info = session.static_info(sim, time).unwrap();
            session.open_device(sim, time).unwrap();
            let mut owner = DisplayVram::default();
            let limit = report.layout.non_wpr_heap.addr;
            let instance = owner.reserve_instance(&info, limit, Some(&[])).unwrap().address() as u32;
            let surface = owner.reserve_linear_scanout(&info, limit, Some(&[]), 1920, 1080).unwrap().extent();
            let sync_extent = owner.reserve_sync_page(&info, limit, Some(&[])).unwrap().extent();
            let mut scratch = [0; 4096];
            assert!(unsafe { owner.bind_scanout_and_sync(sim, &mut scratch, 2, 0xbeef, 0x123) }.is_err());
            unsafe { owner.register_and_open_common(&mut session, sim, time, &info) }.unwrap();
            let [_, binding, _] = display_ramht::fresh_bindings(
                2, 0xbeef, 0x123, rm::CLIENT, surface, sync_extent,
            ).unwrap();
            let entry = instance + binding.slot as u32 * 8;
            sim.copy_dma = Some(0); // enable the simulated PRAMIN window
            sim.regs.insert(0x1700, 0xa);
            sim.fail_step = fail;
            let result = unsafe { owner.bind_scanout_and_sync(sim, &mut scratch, 2, 0xbeef, 0x123) };
            assert_eq!(sim.reg(0x1700), 0xa);
            assert!(unsafe { owner.bind_scanout_and_sync(sim, &mut scratch, 2, 0xbeef, 0x123) }.is_err());
            if fail == 0 {
                let image = result.unwrap();
                assert_eq!((image.context, image.offset, image.pitch_bytes), (0xbeef, 0, 7680));
                assert_eq!([sim.reg(entry), sim.reg(entry + 4)], binding.entry);
                for (index, word) in binding.descriptor.into_iter().enumerate() {
                    assert_eq!(sim.reg(instance + 0x2020 + index as u32 * 4), word);
                }
                use sex_gpu_nv::display_notifier::{Record, Status};
                let sync = owner.sync_page().unwrap();
                let all = display_ramht::fresh_bindings(2,0xbeef,0x123,rm::CLIENT,surface,sync_extent).unwrap();
                for (idx, b) in all.iter().enumerate() {
                    let offset = instance + b.slot as u32 * 8;
                    assert_eq!([sim.reg(offset),sim.reg(offset+4)], b.entry);
                    for (j,w) in b.descriptor.iter().enumerate() {
                        assert_eq!(sim.reg(instance + 0x2000 + 32*idx as u32 + 4*j as u32), *w);
                    }
                }
                let base = sync.extent().addr as u32;
                let record = Record::Window { id: 2, alternate: false };
                let status = base + record.offset().unwrap() as u32;
                sim.regs.insert(status, 0x8000_0000);
                sim.regs.insert(base, 0x4000_0000);
                assert_eq!(unsafe { sync.status(sim, record) }, Ok(Status::Finished));
                unsafe { sync.reset(sim, record) }.unwrap();
                assert_eq!(unsafe { sync.status(sim, record) }, Ok(Status::NotBegun));
                assert_eq!(unsafe { sync.status(sim, Record::Core) }, Ok(Status::Begun));
                assert_eq!(sim.reg(0x1700), 0xa);
            } else {
                assert!(matches!(result, Err(Error::Gsp("PRAMIN page readback mismatch"))));
                assert_eq!([sim.reg(entry), sim.reg(entry + 4)], [0, 0]);
            }
        });
        result.unwrap();
    }
}

#[test]
fn isolated_core_notifier_timeout_never_opens_or_kicks_a_window() {
    use sex_gpu_nv::{display_dma::{ChannelStage, DisplayChannels}, display_vram::DisplayVram};
    for (split, drain) in [(false, true), (true, true), (true, false)] {
    let (result, _, _, _) = run_then(0, false, true, |sim, time, mem, report| {
        let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
        let info = session.static_info(sim, time).unwrap();
        session.open_device(sim, time).unwrap();
        let mut owner = DisplayVram::default();
        let limit = report.layout.non_wpr_heap.addr;
        owner.reserve_instance(&info, limit, Some(&[])).unwrap();
        owner.reserve_linear_scanout(&info, limit, Some(&[]), 1920, 1080).unwrap();
        owner.reserve_sync_page(&info, limit, Some(&[])).unwrap();
        unsafe { owner.register_and_open_common(&mut session, sim, time, &info) }.unwrap();
        sim.copy_dma = Some(0);
        unsafe { owner.bind_scanout_and_sync(sim, &mut [0; 4096], 2, 0xbeef, 0x123) }.unwrap();
        let page = |bus| Dma::new(Box::leak(Box::new([0; 4096])), bus);
        let mut channels = DisplayChannels::reserve(&mut owner, 2, 4, page(0x8000), page(0x9000)).unwrap();
        unsafe { channels.open_core_only(&mut session, sim, time, &info) }.unwrap();
        let sync = owner.sync_page().unwrap();
        let mut mmio = SplitArm { sim, drain, fe_override: None, fe_pending_once: false, writes: Vec::new() };
        assert_eq!(unsafe { channels.probe_core_notifier(&mut mmio, time, sync, 0x123, split) },
                   Err(Error::Gsp(if split && !drain {
                       "display DMA initialization GET timeout"
                   } else { "display notifier timeout" })));
        if split {
            let arm = channels.isolated_arm().expect("first block readback");
            assert_eq!(arm.get, if drain { 4 } else { 0 });
            assert_eq!(arm.notifier, [0; 4]);
            assert_eq!(mmio.writes, if drain { &[16, 48][..] } else { &[16][..] });
        } else {
            assert_eq!(channels.isolated_arm(), None);
            assert_eq!(mmio.writes, [48]);
        }
        assert_eq!(channels.stage(), ChannelStage::CommitUnconfirmed);
        assert_eq!(mmio.sim.reg(0x680000), if split && !drain { 16 } else { 48 });
        assert_eq!(mmio.sim.reg(0x690000 + 2 * 0x1000), 0);
        drop(channels);
        assert!(DisplayChannels::reserve(&mut owner, 2, 4, page(0xa000), page(0xb000)).is_err());
    });
    result.unwrap();
    }
}

struct SplitArm<'a> { sim: &'a mut Sim, drain: bool, fe_override: Option<u32>, fe_pending_once: bool, writes: Vec<u32> }

impl Mmio for SplitArm<'_> {
    fn read(&mut self, address: u32) -> u32 {
        if address == 0x610630 {
            if self.fe_pending_once && self.writes.last() == Some(&256) {
                self.fe_pending_once = false;
                return 0x280b0000;
            }
            if let Some(fe) = self.fe_override { return fe; }
        }
        self.sim.read(address)
    }
    fn write(&mut self, address: u32, value: u32) {
        self.sim.write(address, value);
        if address == 0x680000 {
            self.writes.push(value);
            if self.drain { self.sim.regs.insert(0x680004, value); }
        }
    }
}

#[test]
fn isolated_full_core_init_drains_before_notifier_update_without_window() {
    use sex_gpu_nv::{display_dma::{ChannelStage, DisplayChannels}, display_vram::DisplayVram};
    let (result, _, _, _) = run_then(0, false, true, |sim, time, mem, report| {
        let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
        let info = session.static_info(sim, time).unwrap();
        session.open_device(sim, time).unwrap();
        let mut owner = DisplayVram::default();
        let limit = report.layout.non_wpr_heap.addr;
        owner.reserve_instance(&info, limit, Some(&[])).unwrap();
        owner.reserve_linear_scanout(&info, limit, Some(&[]), 1920, 1080).unwrap();
        owner.reserve_sync_page(&info, limit, Some(&[])).unwrap();
        unsafe { owner.register_and_open_common(&mut session, sim, time, &info) }.unwrap();
        sim.copy_dma = Some(0);
        unsafe { owner.bind_scanout_and_sync(sim, &mut [0; 4096], 2, 0xbeef, 0x123) }.unwrap();
        let page = |bus| Dma::new(Box::leak(Box::new([0; 4096])), bus);
        let mut channels = DisplayChannels::reserve(&mut owner, 2, 4, page(0x8000), page(0x9000)).unwrap();
        unsafe { channels.open_core_only(&mut session, sim, time, &info) }.unwrap();
        let sync = owner.sync_page().unwrap();
        let mut mmio = SplitArm { sim, drain: true, fe_override: None, fe_pending_once: false, writes: Vec::new() };
        assert_eq!(unsafe { channels.probe_core_init_notifier(&mut mmio, time, sync, 0x123, false, false) },
                   Err(Error::Gsp("display notifier timeout")));
        assert_eq!(channels.isolated_init().unwrap().get, 52);
        assert_eq!(mmio.writes, [208, 256]);
        assert_eq!(mmio.sim.reg(0x680004), 256);
        assert_eq!(mmio.sim.reg(0x690000 + 2 * 0x1000), 0);
        assert_eq!(channels.stage(), ChannelStage::CommitUnconfirmed);
        drop(channels);
        assert!(DisplayChannels::reserve(&mut owner, 2, 4, page(0xa000), page(0xb000)).is_err());
    });
    result.unwrap();
}

#[test]
fn core_init_waits_for_fe_idle_before_publishing_update() {
    use sex_gpu_nv::{display_dma::{ChannelStage, DisplayChannels}, display_vram::DisplayVram};
    for idle in [false, true] {
        let (result, _, _, _) = run_then(0, false, true, |sim, time, mem, report| {
            let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            let info = session.static_info(sim, time).unwrap();
            session.open_device(sim, time).unwrap();
            let mut owner = DisplayVram::default();
            let limit = report.layout.non_wpr_heap.addr;
            owner.reserve_instance(&info, limit, Some(&[])).unwrap();
            owner.reserve_linear_scanout(&info, limit, Some(&[]), 1920, 1080).unwrap();
            owner.reserve_sync_page(&info, limit, Some(&[])).unwrap();
            unsafe { owner.register_and_open_common(&mut session, sim, time, &info) }.unwrap();
            sim.copy_dma = Some(0);
            unsafe { owner.bind_scanout_and_sync(sim, &mut [0; 4096], 2, 0xbeef, 0x123) }.unwrap();
            let page = |bus| Dma::new(Box::leak(Box::new([0; 4096])), bus);
            let mut channels = DisplayChannels::reserve(&mut owner, 2, 4, page(0x8000), page(0x9000)).unwrap();
            unsafe { channels.open_core_only(&mut session, sim, time, &info) }.unwrap();
            let sync = owner.sync_page().unwrap();
            let fe = if idle { 0x200b0000 } else { 0xa20c0005 };
            let mut mmio = SplitArm { sim, drain: true, fe_override: Some(fe), fe_pending_once: idle, writes: Vec::new() };
            assert_eq!(unsafe { channels.probe_core_init_notifier(&mut mmio, time, sync, 0x123, true, idle) },
                Err(Error::Gsp(if idle { "display notifier timeout" } else { "display core init FE idle timeout" })));
            assert_eq!(channels.isolated_init().unwrap().get, 52);
            assert_eq!(channels.isolated_init_idle().unwrap().fe, fe);
            if idle {
                let trace = channels.isolated_fe_trace().unwrap();
                assert!(trace.notifier_write_pending_seen);
                assert!(trace.transitions >= 1);
                assert_eq!(trace.first, 0x280b0000);
                assert_eq!(trace.last, 0x200b0000);
            } else {
                assert_eq!(channels.isolated_fe_trace(), None);
            }
            assert_eq!(mmio.writes, if idle { &[208, 256][..] } else { &[208][..] });
            assert_eq!(mmio.sim.reg(0x690000 + 2 * 0x1000), 0);
            assert_eq!(channels.stage(), ChannelStage::CommitUnconfirmed);
            drop(channels);
            assert!(DisplayChannels::reserve(&mut owner, 2, 4, page(0xa000), page(0xb000)).is_err());
        });
        result.unwrap();
    }
}

#[test]
fn assigns_and_configures_an_external_tmds_route_once() {
    use sex_gpu_nv::{display_dma::{ChannelStage, DisplayChannels}, display_vram::DisplayVram,
                     hdmi::SinkCaps, scanout::{plan_hdmi, select_hdmi_mode, HdmiMode}};
    for (fail, fallback) in [(0, false), (0, true), (42, false), (43, false), (44, false)] {
        let (result, _, _, _) = run_then(0, false, true, |sim, time, mem, report| {
            let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            let info = session.static_info(sim, time).unwrap();
            session.open_device(sim, time).unwrap();
            let mut owner = DisplayVram::default();
            owner.reserve_instance(&info, report.layout.non_wpr_heap.addr, Some(&[])).unwrap();
            assert!(unsafe { owner.assign_tmds(&mut session, sim, time, 8, 1) }.is_err());
            unsafe { owner.register_and_open_common(&mut session, sim, time, &info) }.unwrap();
            assert_eq!(session.saved_sor_map(sim, time).unwrap().panel_reserved, 1);
            sim.fail_step = fail;
            let result = unsafe { owner.assign_tmds(&mut session, sim, time, 8, 1) };
            let calls = sim.calls.len();
            assert!(unsafe { owner.assign_tmds(&mut session, sim, time, 8, 1) }.is_err());
            assert_eq!(sim.calls.len(), calls);
            if fail != 42 {
                let mut route = result.unwrap();
                assert_eq!(route.sor(), 1);
                let caps = SinkCaps { scdc: false, scrambling: false, scramble_low_rates: false };
                let fragments = route.vic16(2, 1, 0xf, caps).unwrap();
                assert_eq!(fragments.core[1].packet(), [0x40320, 0x202]);
                sim.hdmi_720p = fallback;
                let monitor = session.tmds_monitor(sim, time, 8).unwrap().unwrap();
                let mode = select_hdmi_mode(&monitor).unwrap();
                assert_eq!(mode, if fallback { HdmiMode::P720p60 } else { HdmiMode::P1080p60 });
                let configured = unsafe {
                    if fallback {
                        route.configure_hdmi(&mut session, sim, time, 2, 1, 0xf, caps, mode)
                    } else {
                        route.configure_vic16(&mut session, sim, time, 2, 1, 0xf, caps)
                    }
                };
                let calls = sim.calls.len();
                assert!(unsafe { route.configure_vic16(&mut session, sim, time, 2, 1, 0xf, caps) }.is_err());
                assert_eq!(sim.calls.len(), calls);
                assert_eq!(sim.lifecycle, [0x730273, 0x730293]);
                if fail != 43 {
                    let route = configured.unwrap();
                    let limit = report.layout.non_wpr_heap.addr;
                    let timing = mode.timing();
                    owner.reserve_linear_scanout(&info, limit, Some(&[]), timing.hdisplay, timing.vdisplay).unwrap();
                    let sync_addr = owner.reserve_sync_page(&info, limit, Some(&[])).unwrap().extent().addr as u32;
                    sim.copy_dma = Some(0); // enable the simulated PRAMIN view
                    let image = unsafe { owner.bind_scanout_and_sync(sim, &mut [0; 4096], 2, 0xbeef, 0x123) }.unwrap();
                    let plan = plan_hdmi(&monitor, 1, 2, 0xf, 0xff, image).unwrap();
                    let wrong = plan_hdmi(&monitor, 0, 0, 0xf, 0xff, image).unwrap();
                    let mut core = [0; 512];
                    let mut window = [0; 256];
                    assert!(wrong.encode_hdmi(&mut core, &mut window, &route).is_err());
                    if !fallback {
                        let mut other_monitor = monitor.clone();
                        other_monitor.max_tmds_clock_khz = Some(100_000);
                        other_monitor.modes.push(HdmiMode::P720p60.timing());
                        let wrong_mode = plan_hdmi(&other_monitor, 1, 2, 0xf, 0xff, image).unwrap();
                        assert_eq!(wrong_mode.encode_notified_hdmi(&mut core, &mut window, &route, 0x123),
                                   Err(Error::Gsp("HDMI route has a different scanout mode")));
                    }
                    let puts = plan.encode_hdmi(&mut core, &mut window, &route).unwrap();
                    assert_eq!((puts.owner_update, puts.core_update), (8, 48));
                    assert_eq!((r32(&core, 32), r32(&core, 36)), (0x42420, 8));
                    assert_eq!((r32(&core, 40), r32(&core, 44)), (0x40320, 0x202));
                    let page = |bus| Dma::new(Box::leak(Box::new([0; 4096])), bus);
                    let mut channels = DisplayChannels::reserve(&mut owner, 2, 4, page(0x8000), page(0x9000)).unwrap();
                    unsafe { channels.open(&mut session, sim, time, &info) }.unwrap();
                    assert!(channels.stage_notified_hdmi(sim, &plan, &route, 0).is_err());
                    let notified = plan.encode_notified_hdmi(&mut core, &mut window, &route, 0x123).unwrap();
                    assert_eq!((notified.core_init, notified.owner_update, notified.core_update),
                               (DISPLAY_PUTS[0].1, DISPLAY_PUTS[1].1, DISPLAY_PUTS[3].1));
                    assert_eq!(notified.window_update, DISPLAY_PUTS[2].1);
                    if !cfg!(feature = "diag-r535-owner-packing") {
                        assert_eq!((r32(&core, 8), r32(&core, 12)), (0x41004, 0x0f));
                        assert_eq!((r32(&core, 24), r32(&core, 28)), (0x41010, 0x0011_7fff));
                        assert_eq!((r32(&core, 192), r32(&core, 196)), (0x41390, 0x0011_7fff));
                        assert_eq!(&core[200..208], &[0; 8]);
                        assert_eq!((r32(&core, 208), r32(&core, 212)), (0x42420, 8));
                        assert_eq!((r32(&core, 336), r32(&core, 340)), (0x41000, 0));
                        assert_eq!((r32(&core, 392), r32(&core, 396)), (0x41380, 3));
                        assert_eq!((r32(&core, 312), r32(&core, 316)), (0x42418, 0x10));
                        assert_eq!((r32(&core, 320), r32(&core, 324)), (0x42400, 0));
                        assert_eq!(&core[440..448], &[0; 8]);
                        assert_eq!(&core[488..496], &[0; 8]);
                        if fallback {
                            // Linux DRM CTA VIC 4 timing packed by Nouveau's headc57d_mode.
                            let expected = [
                                0x4244c, 0x02d00500, 0x42458, 0x02d00500,
                                0x42464, 0x02ee0672, 0x42468, 0x00040027,
                                0x4246c, 0x00180103, 0x42470, 0x02e80603,
                                0x42474, 1, 0x42408, 0, 0x4240c, 74250000, 0x42428, 74250000,
                                0x42430, 0x1114, 0x42418, 0x10, 0x42400, 0,
                                0x42404, 0xfc000040,
                            ];
                            assert_eq!(expected, std::array::from_fn(|i| r32(&core, 224 + 4 * i)));
                            assert_eq!((r32(&window, 8), r32(&window, 12)), (0x40224, 0x02d00500));
                            assert_eq!((r32(&window, 32), r32(&window, 36)), (0x40230, 80));
                        }
                        assert_eq!((r32(&core, 0), r32(&core, 4)), (0x40208, 0x123));
                        assert_eq!((r32(&core, 416), r32(&core, 420)), (0x4021c, 0));
                        assert_eq!((r32(&core, 464), r32(&core, 468)), (0x4021c, 4));
                    }
                    assert_eq!((r32(&window, 136), r32(&window, 140)), (0x4021c, 0x123));
                    assert_eq!((r32(&window, 144), r32(&window, 148)), (0x40220, 0xe0));
                    assert_eq!(channels.stage_notified_hdmi(sim, &plan, &route, 0x123), Ok(notified));
                    {
                        let (staged_core, staged_window) = channels.staged_notified_push_bytes(notified).unwrap();
                        assert_eq!(staged_core, &core[..notified.core_update as usize * 4]);
                        assert_eq!(staged_window, &window[..notified.window_update as usize * 4]);
                        assert_eq!(staged_core.len(), DISPLAY_PUTS[3].1 as usize * 4);
                        assert_eq!(staged_window.len(), 176);
                    }
                    let sync = owner.sync_page().unwrap();
                    let mut commit = DisplayCommit { sim, sync_addr, withhold_owner: fail == 44, withhold_window: false, writes: Vec::new() };
                    let result = unsafe { channels.commit_notified_hdmi_with_trace(
                        &mut commit, time, sync, fail == 44) };
                    assert!(unsafe { channels.commit_notified_hdmi(&mut commit, time, sync) }.is_err());
                    if fail == 0 {
                        let completed = result.unwrap();
                        assert_eq!(channels.stage(), ChannelStage::Completed);
                        assert_eq!(commit.writes, DISPLAY_PUTS);
                        unsafe { completed.send_avi(&mut session, &mut commit, time, false, false) }.unwrap();
                        assert_eq!(commit.sim.lifecycle.last(), Some(&0x730288));
                    } else {
                        assert_eq!(result, Err(Error::Gsp("display notifier timeout")));
                        assert_eq!(channels.stage(), ChannelStage::CommitUnconfirmed);
                        assert_eq!(commit.writes, DISPLAY_PUTS[..2]);
                        if fail == 44 {
                            let trace = channels.owner_fe_trace().expect("owner FE trace retained");
                            assert_eq!(trace.get, DISPLAY_PUTS[1].1);
                            assert!(trace.samples >= 257);
                            assert!(!trace.notifier_write_pending_seen);
                        } else {
                            assert_eq!(channels.owner_fe_trace(), None);
                        }
                    }
                } else {
                    assert!(matches!(configured, Err(Error::Rm { what: 0x730293, status: 0x56 })));
                }
            } else {
                assert!(matches!(result, Err(Error::Gsp("shared, reserved or excluded SOR"))));
            }
        });
        result.unwrap();
    }
}

const DISPLAY_PUTS: [(u32, u32); 4] = if cfg!(feature = "diag-r535-owner-exact-cursor") {
    [(0x680000, 42), (0x680000, 96), (0x692000, 44), (0x680000, 108)]
} else if cfg!(feature = "diag-r535-owner-packing") {
    [(0x680000, 44), (0x680000, 100), (0x692000, 44), (0x680000, 112)]
} else {
    [(0x680000, 52), (0x680000, 112), (0x692000, 44), (0x680000, 124)]
};

struct DisplayCommit<'a> {
    sim: &'a mut Sim,
    sync_addr: u32,
    withhold_owner: bool,
    withhold_window: bool,
    writes: Vec<(u32, u32)>,
}

impl Mmio for DisplayCommit<'_> {
    fn read(&mut self, address: u32) -> u32 { self.sim.read(address) }

    fn write(&mut self, address: u32, value: u32) {
        self.sim.write(address, value);
        if !matches!(address, 0x680000 | 0x692000) { return; }
        let (put_address, put_dwords) = DISPLAY_PUTS[self.writes.len()];
        assert_eq!((address, value), (put_address, put_dwords * 4), "raw display USER PUT");
        self.writes.push((address, value >> 2));
        self.sim.regs.insert(address + 4, value);
        let core = self.sync_addr;
        let window = core + 0xe0;
        assert_eq!(self.sim.reg(core), 0, "reset core before each update");
        match self.writes.len() {
            1 => {}
            2 if !self.withhold_owner => { self.sim.regs.insert(core, 0x80000000); }
            2 => {}
            3 => assert_eq!(self.sim.reg(window), 0),
            4 => {
                if !self.withhold_window { self.sim.regs.insert(window, 0x40000000); }
                self.sim.regs.insert(core, 0x80000000);
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn driver_exit_requires_ack_and_new_exact_suspension_mailbox() {
    let mailbox = regs::GSP_BASE + F::MAILBOX0;
    let suspended = 0x8000_0000;
    for (before, reply, expected, commands) in [
        (0, Some((0, suspended)), Ok(()), 1),
        (0, Some((0, suspended | 1)), Err(Error::Timeout { reg: mailbox, last: suspended | 1 }), 1),
        (0, Some((0, u32::MAX)), Err(Error::Timeout { reg: mailbox, last: u32::MAX }), 1),
        (0, Some((0x56, suspended)), Err(Error::Rpc { function: 47, status: 0x56 }), 1),
        (0, None, Err(Error::Gsp("timed out waiting for an RPC reply")), 1),
        (suspended, None, Err(Error::Gsp("processor already reported suspended")), 0),
        (u32::MAX, None, Err(Error::Gsp("GSP mailbox unavailable before driver exit")), 0),
    ] {
        let (boot, _, _, _) = run_then(0, false, true, |sim, clock, mem, report| {
            let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            session.polls = 3;
            sim.regs.insert(mailbox, before);
            sim.exit_reply = reply;
            let wpr2 = sim.reg(regs::PFB_WPR2_ADDR_HI);
            let booter_runs = sim.sec2.ran;
            assert_eq!(session.driver_exit(sim, clock), expected);
            assert_eq!(sim.calls.iter().filter(|&&f| f == rpc::FN_UNLOADING_GUEST_DRIVER).count(), commands);
            assert_ne!(wpr2, 0);
            assert_eq!(sim.reg(regs::PFB_WPR2_ADDR_HI), wpr2);
            assert_eq!(sim.sec2.ran, booter_runs);
        });
        boot.unwrap();
    }
}

#[test]
fn native_exit_runs_sb_then_sec2_and_checks_wpr2() {
    for (reply, sb_status, stuck, sb_runs, unload_runs, success) in [
        (0, 0xabcd_0000, false, 1, 1, true),
        (0x56, 0, false, 0, 0, false),
        (0, 0x1234, false, 1, 0, false),
        (0, 0, true, 1, 1, false),
    ] {
        let (boot, _, _, _) = run_then(0, false, true, |sim, clock, mem, report| {
            let session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            sim.exit_reply = Some((reply, 0x8000_0000));
            sim.regs.insert(regs::SB_ERR_SCRATCH, sb_status);
            sim.fail_booter = stuck;
            let image = sim.rom.clone();
            let bios = sex_gpu_nv::vbios::Vbios::parse(&image).unwrap();
            let before = (sim.gsp.ran, sim.sec2.ran, sim.reg(regs::PFB_WPR2_ADDR_HI));
            let result = session.driver_exit_and_unload(sim, clock, &bios, &booter());
            assert_eq!(result.is_ok(), success, "{result:?}");
            assert_eq!((sim.gsp.ran - before.0, sim.sec2.ran - before.1), (sb_runs, unload_runs));
            assert_ne!(before.2, 0);
            assert_eq!(sim.reg(regs::PFB_WPR2_ADDR_HI) == 0, success);
        });
        boot.unwrap();
    }
}


#[test]
fn sole_idle_client_restarts_on_same_pool_only_after_complete_unload() {
    for failure in ["none", "device_free", "fault_in_free", "fault_after_exit", "exit_ack", "wpr2"] {
        let (first, _, _, _) = run_then(0, false, true, |sim, clock, mem, report| {
            let (bl, bt, gsp) = (bootloader(), booter(), gsp_elf(700));
            let fw = Firmware { booter_load: &bt, booter_unload: Some(&bt), bootloader: &bl, gsp: &gsp };
            let mut image = sim.rom.clone();
            let pool = sim.arena;
            let queue = (mem.shm.bus, mem.shm.cpu.as_ptr());
            let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            session.open_device(sim, clock).unwrap();
            let tree = sim.objects.clone();
            let start = sim.free_requests.len();
            sim.fail_step = match failure { "device_free" => 101, "fault_in_free" => 102, "fault_after_exit" => 103, _ => 0 };
            sim.exit_reply = Some((if failure == "exit_ack" { 0x56 } else { 0 }, 0x8000_0000));
            sim.fail_booter = failure == "wpr2";
            let bios = sex_gpu_nv::vbios::Vbios::parse(&image).unwrap();
            let result = session.close_device_and_unload(sim, clock, &bios, &bt);
            let transaction = result.and_then(|()| {
                assert!(sim.objects.is_empty());
                let cfg = boot_config();
                let fresh = boot::boot(sim, clock, &cfg, &fw, &mut image, mem, &mut |_, _: &boot::Report| {})
                    .map_err(|e| e.error)?;
                assert!(!fresh.unloaded_wpr2);
                let mut session = rm::Session::new(mem, fresh.cmdq_seq, fresh.app_version);
                session.open_device(sim, clock)
            });
            assert_eq!(sim.arena, pool);
            assert_eq!((mem.shm.bus, mem.shm.cpu.as_ptr()), queue);
            let exit_called = sim.calls.contains(&rpc::FN_UNLOADING_GUEST_DRIVER);
            assert_eq!(exit_called, !matches!(failure, "device_free" | "fault_in_free"));
            assert_eq!(sim.notes.iter().filter(|n| n.starts_with("fwsec frts")).count(),
                       if failure == "none" { 2 } else { 1 });
            assert_eq!(&sim.free_requests[start..], if failure == "device_free" {
                &[rm::SUBDEVICE, rm::DEVICE][..]
            } else if failure == "fault_in_free" { &[rm::SUBDEVICE][..] }
            else { &[rm::SUBDEVICE, rm::DEVICE, rm::CLIENT][..] });
            assert_eq!(transaction.is_ok(), failure == "none", "{failure}: {transaction:?}");
            if transaction.is_ok() { assert_eq!(sim.objects, tree); }
        });
        first.unwrap();
    }
}

#[test]
fn native_exit_rejects_silent_zero_boot0_and_active_riscv_with_zero_wpr2() {
    for (fail_step, expected) in [
        (120, Error::Gsp("PMC_BOOT_0 mismatch during WPR2 unload postflight")),
        (121, Error::Gsp("GSP RISC-V still active after unload")),
    ] {
        let (boot, _, _, _) = run_then(0, false, true, |sim, clock, mem, report| {
            let session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            sim.exit_reply = Some((0, 0x8000_0000));
            sim.fail_step = fail_step;
            let image = sim.rom.clone();
            let bios = sex_gpu_nv::vbios::Vbios::parse(&image).unwrap();
            let result = session.driver_exit_and_unload(sim, clock, &bios, &booter());
            assert_eq!(result, Err(expected));
            assert_eq!(sim.reg(regs::PFB_WPR2_ADDR_HI), 0);
        });
        boot.unwrap();
    }
}

#[test]
fn close_device_and_unload_rejects_header_only_free() {
    let (boot, _, _, _) = run_then(0, false, true, |sim, clock, mem, report| {
        let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
        session.open_device(sim, clock).unwrap();
        let start = sim.free_requests.len();
        sim.fail_step = 122; // HeaderOnly empty reply on DEVICE FREE
        sim.exit_reply = Some((0, 0x8000_0000));
        let image = sim.rom.clone();
        let bios = sex_gpu_nv::vbios::Vbios::parse(&image).unwrap();
        let result = session.close_device_and_unload(sim, clock, &bios, &booter());
        assert_eq!(result, Err(Error::Gsp("uncertain header-only RM_FREE on driver close")));
        assert_eq!(&sim.free_requests[start..], &[rm::SUBDEVICE, rm::DEVICE]);
        assert!(!sim.calls.contains(&rpc::FN_UNLOADING_GUEST_DRIVER));
    });
    boot.unwrap();
}

#[test]
fn hdmi_native_bar_flush_follows_verified_ramht_staging() {
    use sex_gpu_nv::{
        dcb::DigitalPath,
        display::{CommonStage, Connector},
        display_dma::{ChannelStage, DisplayChannels},
        display_vram::DisplayVram,
        hdmi_diagnostic::HdmiDiagnostic,
    };

    const FLUSH: u32 = 0x070000;
    const SELECTOR: u32 = 0x1700;
    struct FlushMmio<'a> {
        sim: &'a mut Sim,
        samples: &'a [u32],
        verified_pages: Vec<u32>,
        writes: usize,
        reads: usize,
    }

    impl Mmio for FlushMmio<'_> {
        fn read(&mut self, offset: u32) -> u32 {
            if offset == FLUSH {
                assert_eq!(self.writes, 1, "poll must follow the single BAR0 trigger");
                let status = self.samples[self.reads.min(self.samples.len() - 1)];
                self.reads += 1;
                return status;
            }
            if (0x700000..0x800000).contains(&offset) {
                assert_eq!(self.writes, 0, "PRAMIN readback must finish before the flush");
                if offset & 0xfff == 0xffc {
                    self.verified_pages.push((self.sim.reg(SELECTOR) << 16) + offset - 0x700000 - 0xffc);
                }
            }
            self.sim.read(offset)
        }

        fn write(&mut self, offset: u32, value: u32) {
            if offset == FLUSH {
                self.writes += 1;
                assert_eq!(value, 1);
                let base = self.sim.display_instance.unwrap() as u32;
                assert_eq!(
                    self.verified_pages[self.verified_pages.len() - 3..],
                    [base + 0x2000, base, base + 0x1000],
                    "descriptor and both RAMHT pages must be verified"
                );
                assert_eq!(self.sim.reg(SELECTOR), 0x60, "PRAMIN selector must be restored");
                return;
            }
            if offset == SELECTOR || (0x700000..0x800000).contains(&offset) {
                assert_eq!(self.writes, 0, "PRAMIN writes must finish before the flush");
            }
            self.sim.write(offset, value);
        }
    }

    for (enabled, samples, expected_reads, expected) in [
        (false, &[][..], 0, Ok(None)),
        (true, &[0x4][..], 1, Ok(Some(0x4))),
        (true, &[0x2, 0x3, 0x1][..], 3, Ok(Some(0x1))),
        (true, &[0x2][..], 2001, Err(Error::Timeout { reg: FLUSH, last: 0x2 })),
        (true, &[u32::MAX][..], 2001, Err(Error::Timeout { reg: FLUSH, last: u32::MAX })),
    ] {
        let (booted, _, _, _) = run_then(0, false, true, |sim, time, mem, report| {
            let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            let mut info = session.static_info(sim, time).unwrap();
            info.bar1_pde_base = 0;
            session.open_device(sim, time).unwrap();
            sim.hdmi_720p = true;
            sim.copy_dma = Some(0);
            sim.regs.insert(SELECTOR, 0x60);
            let request = HdmiDiagnostic {
                path: DigitalPath {
                    dcb_index: 5, output_type: 2, connector_index: 3, connector_type: 0x61,
                    edid_port: 0, hpd_gpio: None, possible_heads: 0xf, assignment_mask: 2,
                    link_mask: 2, hdmi_enabled: true,
                },
                connector: Connector { index: 3, kind: 0x61, location: 4 },
                display_id: 8, head: 1, window: 2, present_heads: 0xf,
                present_windows: 4, boot_report: report, live_vram: &[],
                plain_tmds_4k30: false, high_tmds_4k60: false,
                image_handle: 0xbeef, sync_handle: 0x123, instance_override: None, scanout_override: None,
                second_scanout_override: None,
                native_bar_flush: enabled,
            };
            let mut owner = DisplayVram::default();
            let mut m = FlushMmio { sim, samples, verified_pages: Vec::new(), writes: 0, reads: 0 };
            let page = |bus| Dma::new(Box::leak(Box::new([0; 4096])), bus);
            let result = unsafe {
                request.prepare(&mut owner, &mut session, &mut m, time, &info,
                    &mut [0; 4096], page(0x8000), page(0x9000))
            };
            assert_eq!((m.writes, m.reads), (usize::from(enabled), expected_reads));
            assert_eq!(owner.instance().unwrap().common_stage(), CommonStage::Open);
            assert!(owner.sync_page().is_some());
            assert!(m.sim.lifecycle.is_empty(), "no SOR or HDMI configuration");
            assert_eq!((m.sim.reg(0x680000), m.sim.reg(0x692000)), (0, 0));
            match expected {
                Ok(status) => {
                    let prepared = result.unwrap();
                    assert_eq!(prepared.native_bar_flush_status, status);
                    assert_eq!(prepared.channels.stage(), ChannelStage::Reserved);
                }
                Err(error) => {
                    assert!(matches!(result, Err(actual) if actual == error));
                    // The failed comparator retains the owner without consuming
                    // its one-shot channel reservation.
                    let channels = DisplayChannels::reserve(
                        &mut owner, 2, 4, page(0xa000), page(0xb000)
                    ).unwrap();
                    assert_eq!(channels.stage(), ChannelStage::Reserved);
                }
            }
        });
        booted.unwrap();
    }
}

#[test]
fn prepares_hdmi_diagnostic_under_the_supplied_owner() {
    use sex_gpu_nv::{
        dcb::{DigitalPath, DigitalTopology}, display::{CommonStage, Connector}, display_dma::ChannelStage,
        display_vram::DisplayVram, hdmi::SinkCaps, hdmi_diagnostic::{HdmiDiagnostic, HdmiSourceState, TmdsLink},
        scanout::HdmiMode,
    };
    for (dcb_index, connector_index, edid_size, fail) in [
        (4, 3, 256, 0), (5, 7, 256, 0), (5, 3, 128, 0), (5, 3, 256, 0), (5, 3, 256, 42), (5, 3, 256, 43),
        (5, 3, 256, 44), (5, 3, 256, 45), (5, 3, 256, 46), (5, 3, 256, 47),
    ] {
        let (result, _, _, _) = run_then(0, false, true, |sim, time, mem, report| {
            let mut session = rm::Session::new(mem, report.cmdq_seq, report.app_version);
            let mut info = session.static_info(sim, time).unwrap();
            info.bar1_pde_base = 0;
            session.open_device(sim, time).unwrap();
            let mut owner = DisplayVram::default();
            sim.hdmi_720p = true;
            sim.edid_size = edid_size;
            let path = DigitalPath {
                dcb_index, output_type: 2, connector_index: 3, connector_type: 0x61,
                edid_port: 0, hpd_gpio: None, possible_heads: 0xf, assignment_mask: 2,
                link_mask: 2, hdmi_enabled: true,
            };
            let mut request = HdmiDiagnostic {
                path, connector: Connector { index: connector_index, kind: 0x61, location: 4 },
                display_id: 8, head: 1, window: 2, present_heads: 0xf,
                present_windows: 4, boot_report: report,
                live_vram: &[], plain_tmds_4k30: false, high_tmds_4k60: false, image_handle: 0xbeef, sync_handle: 0x123,
                instance_override: None,
                scanout_override: None,
                second_scanout_override: None,
                native_bar_flush: false,
            };
            let page = |bus| Dma::new(Box::leak(Box::new([0; 4096])), bus);
            let mut scratch = [0; 4096];
            sim.copy_dma = Some(0);
            request.window = 3;
            assert!(unsafe {
                request.prepare(&mut owner, &mut session, sim, time, &info, &mut scratch, page(0x8000), page(0x9000))
            }.is_err());
            assert!(owner.instance().is_none());
            request.window = 2;

            let calls = sim.calls.len();
            let report_without_vga = boot::Report { vga_workspace_raw: None, ..*report };
            request.boot_report = &report_without_vga;
            assert!(matches!(unsafe {
                request.prepare(&mut owner, &mut session, sim, time, &info, &mut scratch, page(0x8000), page(0x9000))
            }, Err(Error::Gsp("unreadable VGA workspace reservation"))));
            let report_low_vga = boot::Report { vga_workspace_raw: Some(0x108), ..*report };
            request.boot_report = &report_low_vga;
            assert!(matches!(unsafe {
                request.prepare(&mut owner, &mut session, sim, time, &info, &mut scratch, page(0x8000), page(0x9000))
            }, Err(Error::Gsp("no eligible VRAM extent"))));
            assert!(owner.instance().is_none());
            assert_eq!(sim.calls.len(), calls);
            assert_eq!(sim.display_instance, None);
            request.boot_report = report;

            let prepared = unsafe {
                request.prepare(&mut owner, &mut session, sim, time, &info, &mut scratch, page(0x8000), page(0x9000))
            };
            let instance = owner.instance().unwrap();
            assert_eq!(instance.common_stage(), CommonStage::Open);
            assert!(instance.address() >= 0x10000, "instance excludes the BAR1 root");
            let scanout_start = instance.extent().end() as u32;
            assert!(sim.lifecycle.is_empty(), "no SOR or HDMI configuration");
            assert_eq!(sim.reg(0x680000), 0, "no core channel publication");
            if (dcb_index, connector_index, edid_size) == (5, 3, 256) {
                let mut prepared = prepared.unwrap();
                assert_eq!(owner.sync_page().unwrap().extent().addr, 0x1000, "sync excludes the BAR1 root");
                assert_eq!(prepared.plan.mode(), HdmiMode::P720p60);
                assert_eq!(prepared.native_bar_flush_status, None);
                assert_eq!(prepared.channels.stage(), ChannelStage::Reserved);
                assert_eq!(sim.reg(scanout_start), 0xffff_ffff);
                assert_eq!(sim.reg(scanout_start + 160 * 4), 0xffff_ff00);
                sim.regs.insert(0x610060, 0x70f);
                sim.regs.insert(0x610074, 0x404);
                sim.regs.insert(0x688340, 1);
                let inventory = session.display_static_info(sim, time, &info).unwrap();
                let chip = Chip::decode(report.boot0).unwrap();
                let heads = session.ga104_head_modes(sim, time, chip, &info, &inventory).unwrap();
                // SOR2 is held by another owner. The caller passes that RM
                // exclusion explicitly rather than inferring it from the
                // native armed-bank words on a GSP-controlled GPU.
                let held_sor = 0x4;

                if fail == 0 {
                    // The GSP path must not use the native SOR armed bank as
                    // an ownership veto; the physical x17 readback is invalid.
                    sim.regs.insert(0x688320, u32::MAX);
                    for occupied in [61, 62] {
                        sim.fail_step = occupied;
                        assert!(matches!(unsafe {
                            prepared.acquire_tmds(&mut owner, &mut session, sim, time, &heads, held_sor)
                        }, Err(Error::Gsp("HDMI target head or display is already active"))));
                    }
                    sim.fail_step = 63;
                    assert!(matches!(unsafe {
                        prepared.acquire_tmds(&mut owner, &mut session, sim, time, &heads, held_sor)
                    }, Err(Error::Gsp("no free HDMI diagnostic SOR"))));
                }
                sim.fail_step = fail;
                let acquired = unsafe {
                    prepared.acquire_tmds(&mut owner, &mut session, sim, time, &heads, held_sor)
                };
                assert!(matches!(unsafe {
                    prepared.acquire_tmds(&mut owner, &mut session, sim, time, &heads, held_sor)
                }, Err(Error::Gsp("display route assignment unavailable"))));
                assert_eq!(owner.instance().unwrap().common_stage(), CommonStage::Open);
                assert!(owner.sync_page().is_some());
                assert_eq!(sim.reg(0x680000), 0);
                if fail == 42 {
                    assert!(matches!(acquired, Err(Error::Gsp("shared, reserved or excluded SOR"))));
                    assert!(sim.lifecycle.is_empty());
                    return;
                }

                let mut acquired = acquired.unwrap();
                assert_eq!((acquired.sor(), acquired.link()), (1, TmdsLink::B));
                let caps = SinkCaps { scdc: false, scrambling: false, scramble_low_rates: false };
                let staged = unsafe {
                    prepared.stage_acquired(&mut acquired, &mut session, sim, time, &info, caps)
                };
                assert_eq!(sim.lifecycle, [0x730273, 0x730293]);
                assert_eq!((sim.reg(0x680000), sim.reg(0x692000)), (0, 0));
                let calls = sim.calls.len();
                assert!(unsafe {
                    prepared.stage_acquired(&mut acquired, &mut session, sim, time, &info, caps)
                }.is_err());
                assert_eq!(sim.calls.len(), calls);
                if fail == 43 {
                    assert_eq!(staged, Err(Error::Rm { what: 0x730293, status: 0x56 }));
                    assert_eq!(prepared.channels.stage(), ChannelStage::Open);
                } else {
                    let puts = staged.unwrap();
                    assert_eq!((puts.owner_update, puts.window_update, puts.core_update),
                               (DISPLAY_PUTS[1].1, DISPLAY_PUTS[2].1, DISPLAY_PUTS[3].1));
                    assert_eq!(prepared.channels.stage(), ChannelStage::Staged);
                    let sync_addr = owner.sync_page().unwrap().extent().addr as u32;
                    let mut commit = DisplayCommit {
                        sim, sync_addr, withhold_owner: fail == 44, withhold_window: fail == 45,
                        writes: Vec::new(),
                    };
                    assert_eq!(unsafe {
                        prepared.publish_staged(&DisplayVram::default(), &mut session, &mut commit, time, false, false)
                    }, Err(Error::Gsp("HDMI diagnostic sync page does not match owner")));
                    assert!(commit.writes.is_empty());

                    let expected = match fail {
                        44 | 45 => Err(Error::Gsp("display notifier timeout")),
                        46 => Err(Error::Gsp("committed HDMI display is not active on its head")),
                        47 => Err(Error::Rm { what: 0x730288, status: 0x56 }),
                        _ => Ok(()),
                    };
                    assert_eq!(unsafe {
                        prepared.publish_staged(&owner, &mut session, &mut commit, time, false, false)
                    }, expected);
                    assert_eq!(prepared.channels.stage(), if matches!(fail, 44 | 45) {
                        ChannelStage::CommitUnconfirmed
                    } else {
                        ChannelStage::Completed
                    });
                    let puts = DISPLAY_PUTS;
                    assert_eq!(commit.writes, puts[..if fail == 44 { 2 } else { 4 }]);
                    assert_eq!(commit.sim.lifecycle.contains(&0x730288), matches!(fail, 0 | 47));

                    if fail == 0 {
                        let topology = DigitalTopology { dcb_version: 0x41, paths: vec![path] };
                        commit.sim.fail_step = 46;
                        let wrong_route = prepared.qualify_source(
                            &acquired, &topology, &heads, &mut session, &mut commit, time,
                        );
                        assert!(matches!(wrong_route, Err(Error::Gsp("RM HDMI route does not match scanout"))), "{wrong_route:?}");
                        for step in [55, 60] {
                            commit.sim.fail_step = step;
                            assert!(matches!(prepared.qualify_source(
                                &acquired, &topology, &heads, &mut session, &mut commit, time,
                            ), Err(Error::Gsp("HDMI source scanline did not advance within raster"))));
                        }
                        let unrelated_rom = DigitalTopology {
                            dcb_version: 0x41, paths: vec![DigitalPath { connector_index: 7, ..path }],
                        };
                        assert!(matches!(prepared.qualify_source(
                            &acquired, &unrelated_rom, &heads, &mut session, &mut commit, time,
                        ), Err(Error::Gsp("HDMI source has no unique DCB 4.1 path"))));
                        commit.sim.fail_step = 59;
                        assert_eq!(prepared.qualify_source(
                            &acquired, &topology, &heads, &mut session, &mut commit, time,
                        ), Ok(HdmiSourceState {
                            display_id: 8, head: 1, sor: 1, link: TmdsLink::B,
                            mode: HdmiMode::P720p60,
                            scanlines: [10, 31],
                        }));
                        assert_eq!(commit.writes, puts);
                        assert_eq!(commit.sim.lifecycle, [0x730273, 0x730293, 0x730288]);
                    }

                    let calls = commit.sim.calls.len();
                    assert_eq!(unsafe {
                        prepared.publish_staged(&owner, &mut session, &mut commit, time, false, false)
                    }, Err(Error::Gsp("display commit is not staged")));
                    assert_eq!(commit.sim.calls.len(), calls);
                    assert_eq!(owner.sync_page().unwrap().extent().addr as u32, sync_addr);
                }
            } else {
                assert!(matches!(prepared, Err(Error::Gsp(reason)) if reason == if edid_size == 128 {
                    "incomplete TMDS EDID"
                } else {
                    "HDMI diagnostic connector does not match RM"
                }));
                assert!(owner.sync_page().is_none());
                assert_eq!(sim.reg(scanout_start), 0, "invalid connector or EDID stopped before image writes");
            }
        });
        result.unwrap();
    }
}
