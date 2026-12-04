// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Drives the PSP firmware-load protocol against a simulated MP0: a trusted OS
//! that owns a kernel-mode ring in simulated GPU memory, reads 64-byte frames
//! when the write pointer moves, executes LOAD_TOC / SETUP_TMR / LOAD_IP_FW,
//! answers in the command buffer and writes the frame's fence.
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use sex_gpu_amd_accel::psp::{self, cmd, fw, reg, Command, Delay, Psp, Response, RingMemory};
use sex_gpu_amd_accel::{ucode, Error, GpuMem, Mmio, Segments};

const MP0: Segments = Segments([0x16000, 0x0243_FC00, 0, 0, 0, 0]);
fn at(dword: u32) -> u32 { MP0.reg(0, dword) }

const MEM: RingMemory = RingMemory { ring: 0x10_0000, cmd_buf: 0x10_1000, fence: 0x10_2000 };
const TOC_AT: u64 = 0x20_0000;
const FW_AT: u64 = 0x30_0000;

struct NoDelay;
impl Delay for NoDelay { fn delay_us(&mut self, _: u32) {} }

#[derive(Default)]
struct Chip {
    regs: HashMap<u32, u32>,
    pages: HashMap<u64, Box<[u8; 4096]>>,
    ring: Option<(u64, u32)>,
    rptr: u32,
    tmr: Option<(u64, u32)>,
    tmr_next: u64,
    toc_size: u32,
    loaded: Vec<(u32, u64, u32, u8)>,
    /// sOS stops answering (no fence) after this many commands.
    hang_after: Option<u32>,
    /// Status sOS writes into every response (a dirty-status firmware).
    dirty_status: u32,
    handled: u32,
    frames: Vec<[u8; 64]>,
    mailbox_stuck: bool,
}

impl Chip {
    fn alive() -> Chip {
        let mut c = Chip { toc_size: 0x60_0000, ..Chip::default() };
        c.regs.insert(at(reg::C2PMSG_81), 0x0031_0042);
        c.regs.insert(at(reg::C2PMSG_64), psp::RESP_FLAG);
        c
    }
    fn reg(&self, off: u32) -> u32 { *self.regs.get(&off).unwrap_or(&0) }
    fn peek(&mut self, a: u64, n: usize) -> Vec<u8> {
        let mut v = vec![0; n];
        GpuMem::read(self, a, &mut v);
        v
    }
    fn word(&mut self, a: u64) -> u32 { self.read_u32(a) }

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
struct Bar(Rc<RefCell<Chip>>);
struct Ram(Rc<RefCell<Chip>>);
impl Mmio for Bar {
    fn read(&mut self, o: u32) -> u32 { Mmio::read(&mut *self.0.borrow_mut(), o) }
    fn write(&mut self, o: u32, v: u32) { Mmio::write(&mut *self.0.borrow_mut(), o, v) }
}
impl GpuMem for Ram {
    fn write(&mut self, a: u64, b: &[u8]) { GpuMem::write(&mut *self.0.borrow_mut(), a, b) }
    fn read(&mut self, a: u64, o: &mut [u8]) { GpuMem::read(&mut *self.0.borrow_mut(), a, o) }
}

fn run<T>(chip: &mut Chip, f: impl FnOnce(&mut Bar, &mut Ram) -> T) -> T {
    let shared = Rc::new(RefCell::new(std::mem::take(chip)));
    let out = f(&mut Bar(shared.clone()), &mut Ram(shared.clone()));
    *chip = Rc::try_unwrap(shared).ok().unwrap().into_inner();
    out
}

fn toc_file(payload_len: u32) -> Vec<u8> {
    let mut f = vec![0u8; 0x100 + payload_len as usize];
    let w = |f: &mut Vec<u8>, o: usize, v: u32| f[o..o + 4].copy_from_slice(&v.to_le_bytes());
    w(&mut f, 0, 0x100 + payload_len);
    w(&mut f, 4, 44);
    f[8] = 1; // header v1.0
    f[12] = 14; // ip 14.0
    w(&mut f, 16, 0x0000_0012);
    w(&mut f, 20, payload_len);
    w(&mut f, 24, 0x100);
    w(&mut f, 32, 0x0000_0099); // sos.fw_version = feature version
    w(&mut f, 0x100, payload_len); // our simulated TOC starts with its length
    f
}

#[test]
fn layouts_match_psp_gfx_if() {
    let b = Command::LoadIpFw { addr: 0x1_2345_6000, size: 0x8000, fw_type: fw::RS64_PFP }.encode();
    assert_eq!(b.len(), 1024);
    assert_eq!(&b[0..8], &[0; 8], "buf_size / buf_version stay 0 on GPCOM");
    assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()), cmd::LOAD_IP_FW);
    let w = |i: usize| u32::from_le_bytes(b[28 + i * 4..32 + i * 4].try_into().unwrap());
    assert_eq!((w(0), w(1), w(2), w(3)), (0x2345_6000, 1, 0x8000, 87));
    let t = Command::SetupTmr { mc: 0x8000_0000, size: 0x80_0000, system_pa: 0x2_0000_0000 }.encode();
    let w = |i: usize| u32::from_le_bytes(t[28 + i * 4..32 + i * 4].try_into().unwrap());
    assert_eq!((w(0), w(2), w(3), w(4), w(5)), (0x8000_0000, 0x80_0000, 2, 0, 2));
    let f = psp::encode_frame(0xAB_0000_1000, 0xCD_0000_2000, 7);
    let w = |i: usize| u32::from_le_bytes(f[i * 4..i * 4 + 4].try_into().unwrap());
    assert_eq!((w(0), w(1), w(3), w(4), w(5)), (0x1000, 0xAB, 0x2000, 0xCD, 7));
    assert_eq!(&f[24..], &[0; 40]);
    let mut r = [0u8; 1024];
    r[864..868].copy_from_slice(&0u32.to_le_bytes());
    r[872..876].copy_from_slice(&0x0040_0000u32.to_le_bytes());
    r[876..880].copy_from_slice(&0x1u32.to_le_bytes());
    r[880..884].copy_from_slice(&0x60_0000u32.to_le_bytes());
    assert_eq!(Response::decode(&r), Response { status: 0, session_id: 0, fw_addr: 0x1_0040_0000, tmr_size: 0x60_0000 });
}

#[test]
fn apu_firmware_load_sequence() {
    let mut chip = Chip::alive();
    let mut d = NoDelay;
    let mut p = Psp::new(MP0, MEM).unwrap();
    let file = toc_file(0x2000);
    let toc = ucode::toc(&file).unwrap();
    assert_eq!((toc.fw_version, toc.feature_version, toc.bytes.len()), (0x12, 0x99, 0x2000));

    run(&mut chip, |m, mem| {
        assert_eq!(p.sos_alive(m), Some(0x0031_0042));
        p.ring_create(m, mem, &mut d).unwrap();
        mem.write(TOC_AT, toc.bytes);
        let tmr_size = p.load_toc(m, mem, &mut d, TOC_AT, toc.bytes.len() as u32).unwrap();
        assert_eq!(tmr_size, 0x60_0000);
        // 6 MiB rounds to an 8 MiB natural alignment.
        assert_eq!(p.setup_tmr(m, mem, &mut d, 0x0040_0000, tmr_size, 0x8_0040_0000), Err(Error::Align));
        p.setup_tmr(m, mem, &mut d, 0x0080_0000, tmr_size, 0x8_0080_0000).unwrap();
        let mut at_tmr = Vec::new();
        for (i, (kind, len)) in [(fw::RS64_PFP, 0x9000), (fw::RS64_ME, 0x7000), (fw::RS64_MEC, 0xA000), (fw::SDMA_UCODE_TH0, 0x3000)].iter().enumerate() {
            let src = FW_AT + i as u64 * 0x10_0000;
            mem.write(src, &vec![0x40 + i as u8; *len as usize]);
            at_tmr.push(p.load_ip_fw(m, mem, &mut d, src, *len, *kind).unwrap());
        }
        assert_eq!(at_tmr, vec![0x80_0000, 0x80_9000, 0x81_0000, 0x81_A000]);
    });
    assert_eq!(chip.loaded.iter().map(|l| (l.0, l.3)).collect::<Vec<_>>(), vec![(87, 0x40), (88, 0x41), (89, 0x42), (71, 0x43)]);
    assert_eq!(p.sent, 6);
    // Fence values count up from 1; every frame points at the one command page.
    let fences: Vec<u32> = chip.frames.iter().map(|f| u32::from_le_bytes(f[20..24].try_into().unwrap())).collect();
    assert_eq!(fences, (1..=6).collect::<Vec<_>>());
}

#[test]
fn ring_wraps_after_64_frames() {
    let mut chip = Chip::alive();
    let mut d = NoDelay;
    let mut p = Psp::new(MP0, MEM).unwrap();
    run(&mut chip, |m, mem| {
        p.ring_create(m, mem, &mut d).unwrap();
        p.setup_tmr(m, mem, &mut d, 0x0100_0000, 0x0100_0000, 0x0100_0000).unwrap();
        for i in 0..150u32 {
            mem.write(FW_AT, &[i as u8; 16]);
            p.load_ip_fw(m, mem, &mut d, FW_AT, 16, fw::RS64_MEC_P0_STACK).unwrap();
        }
    });
    assert_eq!(chip.loaded.len(), 150);
    assert_eq!(chip.reg(at(reg::C2PMSG_67)), (151 * 16) % 1024);
    assert_eq!(chip.loaded[149].3, 149);
}

#[test]
fn refusals_and_hangs() {
    let mut d = NoDelay;

    // No trusted OS: nothing is written.
    let mut chip = Chip::default();
    let mut p = Psp::new(MP0, MEM).unwrap();
    assert_eq!(run(&mut chip, |m, mem| p.ring_create(m, mem, &mut d)), Err(Error::SosNotAlive));
    assert!(chip.ring.is_none());

    // sOS alive but its mailbox never raises the response flag.
    let mut chip = Chip::alive();
    chip.regs.insert(at(reg::C2PMSG_64), 0);
    let mut p = Psp::new(MP0, MEM).unwrap();
    p.budget.mailbox = 50;
    assert_eq!(run(&mut chip, |m, mem| p.ring_create(m, mem, &mut d)), Err(Error::Timeout(at(reg::C2PMSG_64))));

    // The mailbox answers the ring command with a status.
    let mut chip = Chip::alive();
    chip.mailbox_stuck = true;
    chip.regs.insert(at(reg::C2PMSG_64), psp::RESP_FLAG | 0x5);
    let mut p = Psp::new(MP0, MEM).unwrap();
    assert_eq!(run(&mut chip, |m, mem| p.ring_create(m, mem, &mut d)), Err(Error::Psp { cmd: psp::ctrl::INIT_GPCOM_RING, status: 5 }));

    // Firmware before the TMR: refused; unknown firmware type: refused.
    let mut chip = Chip::alive();
    let mut p = Psp::new(MP0, MEM).unwrap();
    run(&mut chip, |m, mem| {
        p.ring_create(m, mem, &mut d).unwrap();
        assert_eq!(p.load_ip_fw(m, mem, &mut d, FW_AT, 64, fw::RS64_PFP), Err(Error::Psp { cmd: cmd::LOAD_IP_FW, status: 7 }));
        p.setup_tmr(m, mem, &mut d, 0x0100_0000, 0x0100_0000, 0x0100_0000).unwrap();
        assert_eq!(p.load_ip_fw(m, mem, &mut d, FW_AT, 64, 0), Err(Error::Psp { cmd: cmd::LOAD_IP_FW, status: 0x100 }));
        assert_eq!(p.load_ip_fw(m, mem, &mut d, FW_AT + 0x10, 64, fw::RS64_PFP), Err(Error::Align));
        // A TOC whose bytes are not where we said.
        assert_eq!(p.load_toc(m, mem, &mut d, TOC_AT, 0x40), Err(Error::Psp { cmd: cmd::LOAD_TOC, status: 0xA }));
    });

    // sOS goes quiet: the fence never comes, the call times out.
    let mut chip = Chip::alive();
    chip.hang_after = Some(1);
    let mut p = Psp::new(MP0, MEM).unwrap();
    p.budget.fence = 100;
    run(&mut chip, |m, mem| {
        p.ring_create(m, mem, &mut d).unwrap();
        p.setup_tmr(m, mem, &mut d, 0x0100_0000, 0x0100_0000, 0x0100_0000).unwrap();
        assert_eq!(p.load_ip_fw(m, mem, &mut d, FW_AT, 64, fw::RS64_ME), Err(Error::Timeout(at(reg::C2PMSG_67))));
    });

    // A firmware that leaves the status dirty on success: strict refuses,
    // relaxed carries on and still gets the TMR address.
    let mut chip = Chip::alive();
    chip.dirty_status = 0xFFFF_0000;
    let mut p = Psp::new(MP0, MEM).unwrap();
    run(&mut chip, |m, mem| {
        p.ring_create(m, mem, &mut d).unwrap();
        assert!(p.setup_tmr(m, mem, &mut d, 0x0100_0000, 0x0100_0000, 0x0100_0000).is_err());
        p.strict = false;
        p.setup_tmr(m, mem, &mut d, 0x0100_0000, 0x0100_0000, 0x0100_0000).unwrap();
        assert_eq!(p.load_ip_fw(m, mem, &mut d, FW_AT, 64, fw::IMU_I), Ok(0x0100_0000));
        p.ring_stop(m, &mut d).unwrap();
    });
    assert!(chip.ring.is_none());

    // Ring memory must be page aligned.
    assert!(Psp::new(MP0, RingMemory { ring: 0x10_0800, ..MEM }).is_err());
}

#[test]
fn tmr_alignment_rule() {
    assert!(psp::tmr_aligned(0x10_0000, 0x1000));
    assert!(!psp::tmr_aligned(0x10_0000, 0x800));
    assert!(psp::tmr_aligned(0x40_0000, 0x40_0000));
    assert!(!psp::tmr_aligned(0x20_0000, 0x40_0000));
    assert!(psp::tmr_aligned(0x80_0000, 0x60_0000));
    assert!(!psp::tmr_aligned(0x40_0000, 0x60_0000));
    assert!(!psp::tmr_aligned(0, 0));
}

#[test]
fn firmware_headers() {
    let f = toc_file(0x40);
    assert!(ucode::toc(&f[..0x120]).is_err(), "payload runs past the end");
    assert!(ucode::toc(&f[..20]).is_err());
    let mut v2 = f.clone();
    v2[8] = 2;
    assert!(ucode::toc(&v2).is_err(), "a v2 header is not a TOC file");

    // A v2 TA file with ASD and DTM images.
    let mut t = vec![0u8; 0x200];
    let w = |t: &mut Vec<u8>, o: usize, v: u32| t[o..o + 4].copy_from_slice(&v.to_le_bytes());
    w(&mut t, 0, 0x200);
    w(&mut t, 4, 0x100);
    t[8] = 2;
    w(&mut t, 24, 0x100); // payload offset
    w(&mut t, 32, 2);
    for (i, (kind, ver, off, len)) in [(ucode::ta_bin::ASD, 0x21, 0x0, 0x80), (ucode::ta_bin::TA_DTM, 0x22, 0x80, 0x40)].iter().enumerate() {
        let d = 36 + i * 16;
        w(&mut t, d, *kind); w(&mut t, d + 4, *ver); w(&mut t, d + 8, *off); w(&mut t, d + 12, *len);
    }
    t[0x180] = 0xD7;
    let list = ucode::BinList::parse(&t).unwrap();
    assert_eq!(list.len(), 2);
    let dtm = list.find(ucode::ta_bin::TA_DTM).unwrap();
    assert_eq!((dtm.fw_version, dtm.bytes.len(), dtm.bytes[0]), (0x22, 0x40, 0xD7));
    assert!(list.find(ucode::ta_bin::TA_RAS).is_none());
    w(&mut t, 36 + 16 + 12, 0x1000);
    assert_eq!(ucode::BinList::parse(&t).unwrap().get(1).err(), Some(Error::BadFirmware));
}

