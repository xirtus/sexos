// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! A simulated MT7921/MT7925 for the host tests: the BAR with its address
//! windows (fixed map, the L1 window, the MT7925's L2 window), the ownership
//! handshake, the WF subsystem reset, WFDMA with its descriptor rings in a
//! shared DMA region, and the boot ROM's side of the firmware download
//! (patch semaphore, download requests, scatter data, patch finish,
//! FW_START), answering on the MCU RX ring. Grows with each driver stage.
#![allow(dead_code)]
use sex_wifi_mt76::devices::Family;
use sex_wifi_mt76::dma::{self, Dma};
use sex_wifi_mt76::mcu;
use sex_wifi_mt76::regs as r;
use sex_wifi_mt76::remap_tables::{FIXED_7921, FIXED_7925};
use sex_wifi_mt76::Mmio;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// The leased DMA region, shared between the driver (as `Dma`) and the chip model.
#[derive(Clone)]
pub struct Memory(pub Rc<RefCell<Vec<u8>>>);

impl Memory {
    pub fn new(bytes: usize) -> Self { Self(Rc::new(RefCell::new(vec![0; bytes]))) }
    pub fn for_family(f: Family) -> Self { Self::new(dma::region_bytes(f) as usize) }
}

impl Dma for Memory {
    fn write(&mut self, offset: u64, bytes: &[u8]) {
        self.0.borrow_mut()[offset as usize..offset as usize + bytes.len()].copy_from_slice(bytes);
    }
    fn read(&mut self, offset: u64, out: &mut [u8]) {
        out.copy_from_slice(&self.0.borrow()[offset as usize..offset as usize + out.len()]);
    }
}

/// Bus address the simulated region is mapped at (below 4 GiB: the chip has 32-bit DMA).
pub const BUS_BASE: u64 = 0x8000_0000;

/// One firmware download the ROM took: (command id, address, length, mode, bytes received).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download { pub cid: u8, pub addr: u32, pub len: u32, pub mode: u32, pub data: Vec<u8> }

/// A command the ROM took off the WM ring.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cmd { pub cid: u8, pub seq: u8, pub payload: Vec<u8>, pub raw: Vec<u8> }

pub struct SimChip {
    pub family: Family,
    pub regs: BTreeMap<u32, u32>,
    /// Every write in order: (canonical register, value).
    pub writes: Vec<(u32, u32)>,
    pub mem: Option<Memory>,
    // Faults and timing.
    /// Reads of the ownership register before OWN_SYNC follows a request; None = never.
    pub own_reads: Option<u32>,
    own_left: u32,
    own_target: Option<bool>,
    /// The WF subsystem never reports init done.
    pub wf_dead: bool,
    /// WFDMA busy bits never clear.
    pub dma_stuck: bool,
    /// The ROM never answers this command id.
    pub ignore_cid: Option<u8>,
    /// Override for the patch semaphore "get" reply.
    pub sem_reply: Option<u8>,
    /// The ROM already holds a patch (warm restart).
    pub patch_in: bool,
    /// The chip stops consuming the FWDL ring.
    pub fwdl_stuck: bool,
    // ROM model.
    pub commands: Vec<Cmd>,
    pub downloads: Vec<Download>,
    pub scatter_packets: u32,
    pub sem_held: bool,
    pub fw_started: Option<(u32, u32)>,
    pub errors: Vec<String>,
    events: Vec<Vec<u8>>,
}

pub fn fixed(f: Family) -> &'static [(u32, u32, u32)] { match f { Family::Mt7921 => FIXED_7921, Family::Mt7925 => FIXED_7925 } }

impl SimChip {
    pub fn new(family: Family) -> Self {
        let mut c = Self {
            family, regs: BTreeMap::new(), writes: Vec::new(), mem: None,
            own_reads: Some(2), own_left: 0, own_target: None, wf_dead: false, dma_stuck: false,
            ignore_cid: None, sem_reply: None, patch_in: false, fwdl_stuck: false,
            commands: Vec::new(), downloads: Vec::new(), scatter_packets: 0, sem_held: false, fw_started: None,
            errors: Vec::new(), events: Vec::new(),
        };
        let id = match family { Family::Mt7921 => 0x7961, Family::Mt7925 => 0x7925 };
        c.set_chip(r::HW_CHIPID, id);
        c.set_chip(r::HW_REV, 0x8a00);
        c.set_chip(r::HW_BOUND, 0);
        c.set_chip(r::TOP_LPCR_HOST_BAND0, r::TOP_LPCR_HOST_FW_OWN);
        c.set_chip(c.wfsys(), r::WFSYS_SW_RST_B | r::WFSYS_SW_INIT_DONE);
        c.set_chip(r::CONN_ON_LPCTL, 0);
        c
    }

    pub fn attach(&mut self, mem: Memory) { self.mem = Some(mem); }

    pub fn wfsys(&self) -> u32 { match self.family { Family::Mt7921 => r::WFSYS_SW_RST_B_7921, Family::Mt7925 => r::WFSYS_SW_RST_B_7925 } }
    fn bar(&self) -> u32 { match self.family { Family::Mt7921 => 0x10_0000, Family::Mt7925 => 0x20_0000 } }

    /// The register key for a chip address: its BAR offset when a fixed
    /// window or the low BAR reaches it, else the chip address itself.
    pub fn canon(&self, chip: u32) -> u32 {
        if chip < self.bar() { return chip; }
        for &(phys, maps, size) in fixed(self.family) {
            if chip >= phys && chip - phys <= size { return maps + chip - phys; }
        }
        chip
    }

    /// The register a BAR access lands on, through the L1/L2 windows.
    fn key(&self, off: u32) -> u32 {
        match self.family {
            Family::Mt7921 => {
                if (r::HIF_REMAP_BASE_L1_7921..r::HIF_REMAP_BASE_L1_7921 + 0x1_0000).contains(&off) {
                    let base = self.raw(r::HIF_REMAP_L1_7921) & 0xffff;
                    return self.canon(base << 16 | (off - r::HIF_REMAP_BASE_L1_7921));
                }
                off
            }
            Family::Mt7925 => {
                if (r::HIF_REMAP_BASE_L1_7925..r::HIF_REMAP_BASE_L1_7925 + 0x1_0000).contains(&off) {
                    let base = self.raw(r::HIF_REMAP_L1_7925) >> 16;
                    if base == r::HIF_REMAP_BASE_L2_7925 >> 16 {
                        return self.canon(self.raw(r::HIF_REMAP_L2_7925) + (off - r::HIF_REMAP_BASE_L1_7925));
                    }
                    return self.canon(base << 16 | (off - r::HIF_REMAP_BASE_L1_7925));
                }
                off
            }
        }
    }

    pub fn raw(&self, key: u32) -> u32 { self.regs.get(&key).copied().unwrap_or(0) }
    /// The register at a chip address.
    pub fn chip_reg(&self, chip: u32) -> u32 { self.raw(self.canon(chip)) }
    pub fn set_chip(&mut self, chip: u32, v: u32) { let k = self.canon(chip); self.regs.insert(k, v); }
    /// Values written to the register at a chip address, in order.
    pub fn written(&self, chip: u32) -> Vec<u32> { let k = self.canon(chip); self.writes.iter().filter(|w| w.0 == k).map(|w| w.1).collect() }

    fn ring_regs(&self, i: usize) -> Option<u32> { dma::rings(self.family).get(i).map(|s| s.regs()) }

    fn mem_read(&self, bus: u32, out: &mut [u8]) {
        let off = bus as u64 - BUS_BASE;
        self.mem.as_ref().expect("attached").clone().read(off, out);
    }
    fn mem_write(&self, bus: u32, b: &[u8]) {
        let off = bus as u64 - BUS_BASE;
        self.mem.as_ref().expect("attached").clone().write(off, b);
    }

    /// The chip consumes a TX ring up to the host's CPU index.
    fn run_tx(&mut self, ring: usize) {
        let q = self.ring_regs(ring).unwrap();
        let (base, size, cpu) = (self.raw(q), self.raw(q + 4), self.raw(q + 8));
        if self.dma_stuck || (ring == dma::TX_FWDL && self.fwdl_stuck) { return; }
        let mut idx = self.raw(q + 12);
        while idx != cpu {
            let at = base + idx * 16;
            let mut d = [0u8; 16];
            self.mem_read(at, &mut d);
            let buf0 = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
            let ctrl = u32::from_le_bytes([d[4], d[5], d[6], d[7]]);
            if ctrl & r::DMA_CTL_LAST_SEC0 == 0 { self.errors.push(format!("ring {ring} desc {idx} without LAST_SEC0")); }
            let len = ((ctrl & r::DMA_CTL_SD_LEN0) >> r::DMA_CTL_SD_LEN0_SHIFT) as usize;
            let mut data = vec![0u8; len];
            self.mem_read(buf0, &mut data);
            self.mem_write(at + 4, &(ctrl | r::DMA_CTL_DMA_DONE).to_le_bytes());
            idx = (idx + 1) % size;
            self.regs.insert(q + 12, idx);
            if ring == dma::TX_WM { self.command(data); } else if ring == dma::TX_FWDL { self.scatter(data); }
        }
        self.deliver();
    }

    fn command(&mut self, raw: Vec<u8>) {
        if raw.len() < mcu::TXD_BYTES { self.errors.push("short command".into()); return; }
        let w0 = u32::from_le_bytes(raw[0..4].try_into().unwrap());
        let w1 = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        let want_w1 = match self.family {
            Family::Mt7921 => mcu::TXD1_LONG_FORMAT | 1 << 16,
            Family::Mt7925 => 1 << 14,
        };
        if (w0 & 0xffff) as usize != raw.len() || (w0 >> 23) & 3 != 2 || w0 >> 25 != 0x20 || w1 != want_w1 {
            self.errors.push(format!("bad txd {w0:#x} {w1:#x} len {}", raw.len()));
        }
        let len = u16::from_le_bytes([raw[32], raw[33]]) as usize;
        let pq = u16::from_le_bytes([raw[34], raw[35]]);
        if len != raw.len() - 32 || pq != 0x8000 | 0x20 << 10 || raw[37] != 0xa0 || raw[38] != 3 || raw[42] != 0 {
            self.errors.push(format!("bad mcu header len {len} pq {pq:#x} type {:#x}", raw[37]));
        }
        let (cid, seq) = (raw[36], raw[39]);
        if seq == 0 || seq > 15 { self.errors.push(format!("bad seq {seq}")); }
        let payload = raw[mcu::TXD_BYTES..].to_vec();
        self.commands.push(Cmd { cid, seq, payload: payload.clone(), raw: raw.clone() });
        let word = |i: usize| u32::from_le_bytes(payload[i * 4..i * 4 + 4].try_into().unwrap());
        let status = match cid {
            mcu::CMD_NIC_POWER_CTRL => {
                let v = self.chip_reg(r::CONN_ON_MISC);
                self.set_chip(r::CONN_ON_MISC, (v & !7) | r::TOP_MISC2_FW_PWR_ON);
                return;
            }
            mcu::CMD_PATCH_SEM_CONTROL => {
                if word(0) == mcu::PATCH_SEM_GET {
                    if let Some(b) = self.sem_reply { b }
                    else if self.patch_in { mcu::PATCH_IS_DL }
                    else { self.sem_held = true; mcu::PATCH_NOT_DL_SEM_SUCCESS }
                } else if self.sem_held { self.sem_held = false; mcu::PATCH_REL_SEM_SUCCESS } else { 0 }
            }
            mcu::CMD_PATCH_START_REQ | mcu::CMD_TARGET_ADDRESS_LEN_REQ => {
                self.check_last_complete();
                self.downloads.push(Download { cid, addr: word(0), len: word(1), mode: word(2), data: Vec::new() });
                0
            }
            mcu::CMD_PATCH_FINISH_REQ => {
                self.check_last_complete();
                if !self.sem_held { self.errors.push("patch finish without the semaphore".into()); }
                self.patch_in = true;
                0
            }
            mcu::CMD_FW_START_REQ => {
                self.check_last_complete();
                self.fw_started = Some((word(1), word(0)));
                let v = self.chip_reg(r::CONN_ON_MISC);
                self.set_chip(r::CONN_ON_MISC, v | r::TOP_MISC2_FW_N9_RDY);
                0
            }
            other => { self.errors.push(format!("unexpected command {other:#x}")); 0 }
        };
        if self.ignore_cid == Some(cid) { return; }
        self.event(cid, seq, status);
    }

    fn check_last_complete(&mut self) {
        if let Some(d) = self.downloads.last() {
            if d.data.len() != d.len as usize { self.errors.push(format!("download to {:#x} got {} of {} bytes", d.addr, d.data.len(), d.len)); }
        }
    }

    fn scatter(&mut self, data: Vec<u8>) {
        self.scatter_packets += 1;
        if data.len() > 4096 { self.errors.push("scatter piece over 4 KiB".into()); }
        match self.downloads.last_mut() {
            Some(d) if d.data.len() + data.len() <= d.len as usize => d.data.extend_from_slice(&data),
            _ => self.errors.push("scatter data without room in a download".into()),
        }
    }

    /// Queues a reply event: RXD (packet type RX_EVENT), event header with
    /// the sequence, the status in the ext_eid byte, a 4-byte payload.
    pub fn event(&mut self, eid: u8, seq: u8, status: u8) {
        let h = mcu::rxd_bytes(self.family);
        let mut e = vec![0u8; h + 4];
        let total = e.len() as u32;
        e[0..4].copy_from_slice(&(total | mcu::PKT_TYPE_RX_EVENT << 27).to_le_bytes());
        let at = h - 12;
        e[at..at + 2].copy_from_slice(&((total as usize - (h - 12)) as u16).to_le_bytes());
        e[at + 4] = eid;
        e[at + 5] = seq;
        e[at + 8] = status;
        self.events.push(e);
    }

    /// Writes queued events into the MCU RX ring while it has buffers.
    fn deliver(&mut self) {
        let q = self.ring_regs(dma::RX_MCU).unwrap();
        while !self.events.is_empty() {
            let (base, size, cpu, idx) = (self.raw(q), self.raw(q + 4), self.raw(q + 8), self.raw(q + 12));
            if size == 0 || idx == cpu { return; }
            let e = self.events.remove(0);
            let at = base + idx * 16;
            let mut d = [0u8; 16];
            self.mem_read(at, &mut d);
            let buf0 = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
            let room = ((u32::from_le_bytes([d[4], d[5], d[6], d[7]]) & r::DMA_CTL_SD_LEN0) >> r::DMA_CTL_SD_LEN0_SHIFT) as usize;
            if e.len() > room { self.errors.push("event larger than the RX buffer".into()); }
            self.mem_write(buf0, &e);
            let ctrl = (e.len() as u32) << r::DMA_CTL_SD_LEN0_SHIFT | r::DMA_CTL_LAST_SEC0 | r::DMA_CTL_DMA_DONE;
            self.mem_write(at + 4, &ctrl.to_le_bytes());
            self.regs.insert(q + 12, (idx + 1) % size);
        }
    }
}

impl Mmio for SimChip {
    fn read32(&mut self, off: u32) -> u32 {
        let k = self.key(off);
        if k == self.canon(r::CONN_ON_LPCTL) {
            if let Some(t) = self.own_target {
                if self.own_left > 0 { self.own_left -= 1; } else if self.own_reads.is_some() {
                    self.regs.insert(k, if t { r::LPCR_HOST_OWN_SYNC } else { 0 });
                    self.own_target = None;
                }
            }
        }
        if k == r::WFDMA0_GLO_CFG && !self.dma_stuck {
            let v = self.raw(k) & !(r::GLO_CFG_TX_DMA_BUSY | r::GLO_CFG_RX_DMA_BUSY);
            self.regs.insert(k, v);
        }
        self.raw(k)
    }

    fn write32(&mut self, off: u32, v: u32) {
        let k = self.key(off);
        self.writes.push((k, v));
        if k == self.canon(r::CONN_ON_LPCTL) {
            // Request bits are write-only; OWN_SYNC follows after a few reads.
            if v & r::LPCR_HOST_SET_OWN != 0 { self.own_target = Some(true); }
            if v & r::LPCR_HOST_CLR_OWN != 0 { self.own_target = Some(false); }
            self.own_left = self.own_reads.unwrap_or(0);
            return;
        }
        if k == self.canon(r::TOP_LPCR_HOST_BAND0) && self.family == Family::Mt7921 {
            if v & r::TOP_LPCR_HOST_DRV_OWN != 0 { self.regs.insert(k, 0); }
            return;
        }
        if k == self.canon(self.wfsys()) {
            let old = self.raw(k);
            let mut nv = v;
            if old & r::WFSYS_SW_RST_B == 0 && v & r::WFSYS_SW_RST_B != 0 && !self.wf_dead { nv |= r::WFSYS_SW_INIT_DONE; } else { nv &= !r::WFSYS_SW_INIT_DONE; }
            self.regs.insert(k, nv);
            return;
        }
        self.regs.insert(k, v);
        for ring in [dma::TX_WM, dma::TX_FWDL] {
            if self.ring_regs(ring).map(|q| q + 8) == Some(k) && self.mem.is_some() { self.run_tx(ring); }
        }
        if self.ring_regs(dma::RX_MCU).map(|q| q + 8) == Some(k) && self.mem.is_some() { self.deliver(); }
        // Ring reset: writing the DMA index sets it.
    }
}

/// A synthetic ROM patch: (load address, bytes, security info word) per section.
pub fn make_patch(sections: &[(u32, Vec<u8>, u32)]) -> Vec<u8> {
    let mut f = vec![0u8; 96 + 64 * sections.len()];
    f[0..16].copy_from_slice(b"20261205000000a\n");
    f[16..20].copy_from_slice(b"ALPS");
    f[20..24].copy_from_slice(&0x8a10_8a10u32.to_be_bytes());
    f[44..48].copy_from_slice(&(sections.len() as u32).to_be_bytes());
    let mut off = f.len();
    for (i, (addr, data, info)) in sections.iter().enumerate() {
        let at = 96 + 64 * i;
        f[at..at + 4].copy_from_slice(&0x0003_0002u32.to_be_bytes());
        f[at + 4..at + 8].copy_from_slice(&(off as u32).to_be_bytes());
        f[at + 8..at + 12].copy_from_slice(&(data.len() as u32).to_be_bytes());
        f[at + 12..at + 16].copy_from_slice(&addr.to_be_bytes());
        f[at + 16..at + 20].copy_from_slice(&(data.len() as u32).to_be_bytes());
        f[at + 20..at + 24].copy_from_slice(&info.to_be_bytes());
        off += data.len();
    }
    for (_, data, _) in sections { f.extend_from_slice(data); }
    f
}

/// A synthetic RAM code file: (load address, bytes, feature byte) per region.
pub fn make_ram(regions: &[(u32, Vec<u8>, u8)], chip: u8) -> Vec<u8> {
    let mut f = Vec::new();
    for (_, data, _) in regions { f.extend_from_slice(data); }
    for (addr, data, fs) in regions {
        let mut d = [0u8; 40];
        d[16..20].copy_from_slice(&addr.to_le_bytes());
        d[20..24].copy_from_slice(&(data.len() as u32).to_le_bytes());
        d[24] = *fs;
        f.extend_from_slice(&d);
    }
    let mut t = [0u8; 36];
    t[0] = chip;
    t[2] = regions.len() as u8;
    t[3] = 2;
    t[7..17].copy_from_slice(b"____000000");
    t[17..31].copy_from_slice(b"20261205000000");
    f.extend_from_slice(&t);
    f
}

/// Deterministic test bytes.
pub fn bytes(n: usize, seed: u8) -> Vec<u8> { (0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect() }
