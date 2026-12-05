// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Slice A5b: the AtomBIOS command-table interpreter against hand-assembled
//! tables. Opcode numbers, operand encodings and the expected results follow
//! amdgpu's interpreter (atom.c / atom.h), which real VBIOS tables are proven on.
use std::collections::HashMap;
use sex_gpu_amd::atom::{AtomError, Host, Interpreter};
use sex_gpu_amd::vbios::Rom;
use sex_gpu_amd::Mmio;

// Operand kinds and the attribute byte: source kind | source align << 3 | destination align << 6.
const REG: u8 = 0; const PS: u8 = 1; const WS: u8 = 2; const FB: u8 = 3; const ID: u8 = 4; const IMM: u8 = 5;
const DWORD: u8 = 0; const BYTE8: u8 = 5;
fn attr(kind: u8, align: u8, dst: u8) -> u8 { kind | align << 3 | dst << 6 }

// Opcodes (atom.h). Arithmetic ops come in REG, PS, WS, FB, PLL, MC order.
const MOVE: u8 = 1; const AND: u8 = 7; const OR: u8 = 13; const SHL_IMM: u8 = 19; const SHR_IMM: u8 = 25;
const MUL: u8 = 31; const DIV: u8 = 37; const ADD: u8 = 43; const SUB: u8 = 49;
const SETPORT_ATI: u8 = 55; const SETPORT_PCI: u8 = 56; const SETREGBLOCK: u8 = 58; const SETFBBASE: u8 = 59;
const COMPARE: u8 = 60; const SWITCH: u8 = 66; const JUMP: u8 = 67; const JUMP_EQUAL: u8 = 68; const JUMP_BELOW: u8 = 69;
const TEST: u8 = 74; const DELAY_MS: u8 = 80; const DELAY_US: u8 = 81; const CALLTABLE: u8 = 82; const CLEAR: u8 = 84;
const NOP: u8 = 90; const EOT: u8 = 91; const MASK: u8 = 92; const POSTCARD: u8 = 98; const SETDATABLOCK: u8 = 102;
const XOR: u8 = 103; const SHL: u8 = 109; const SHR: u8 = 115; const PROCESSDS: u8 = 122;
const MUL32_PS: u8 = 123; const DIV32_PS: u8 = 125;
const K_REG: u8 = 0; const K_PS: u8 = 1; const K_WS: u8 = 2; const K_FB: u8 = 3; const K_PLL: u8 = 4;

/// A command table under construction; targets are offsets from the table start.
struct T { ws: u8, ps: u8, code: Vec<u8>, fix: Vec<(usize, &'static str)>, labels: HashMap<&'static str, u16> }
impl T {
    fn new(ws: u8, ps: u8) -> T { T { ws, ps, code: vec![], fix: vec![], labels: HashMap::new() } }
    fn b(&mut self, v: &[u8]) -> &mut Self { self.code.extend_from_slice(v); self }
    fn w(&mut self, v: u16) -> &mut Self { self.b(&v.to_le_bytes()) }
    fn d(&mut self, v: u32) -> &mut Self { self.b(&v.to_le_bytes()) }
    fn label(&mut self, l: &'static str) -> &mut Self { self.labels.insert(l, 6 + self.code.len() as u16); self }
    fn to(&mut self, l: &'static str) -> &mut Self { self.fix.push((self.code.len(), l)); self.w(0) }
    fn bytes(&self) -> Vec<u8> {
        let mut c = self.code.clone();
        for (at, l) in &self.fix { c[*at..*at + 2].copy_from_slice(&self.labels[l].to_le_bytes()); }
        let mut t = vec![0u8; 6];
        t[0..2].copy_from_slice(&((6 + c.len()) as u16).to_le_bytes());
        t[2] = 1; t[3] = 1; t[4] = self.ws; t[5] = self.ps;
        t.extend(c);
        t
    }
}

const HEADER: usize = 0x100; const COMMANDS: usize = 0x200; const DATA: usize = 0x300;

/// A 64 KiB image: ROM header, master command and data lists, the given command
/// tables (by index) and data blocks (by index).
fn image(tables: &[(u8, Vec<u8>)], data: &[(usize, Vec<u8>)]) -> Vec<u8> {
    let mut b = vec![0u8; 0x10000];
    b[0] = 0x55; b[1] = 0xAA;
    b[0x48..0x4A].copy_from_slice(&(HEADER as u16).to_le_bytes());
    b[HEADER + 4..HEADER + 8].copy_from_slice(b"ATOM");
    b[HEADER + 0x1E..HEADER + 0x20].copy_from_slice(&(COMMANDS as u16).to_le_bytes());
    b[HEADER + 0x20..HEADER + 0x22].copy_from_slice(&(DATA as u16).to_le_bytes());
    b[COMMANDS..COMMANDS + 2].copy_from_slice(&(4 + 81 * 2u16).to_le_bytes());
    b[DATA..DATA + 2].copy_from_slice(&(4 + 35 * 2u16).to_le_bytes());
    let mut at = 0x1000;
    for (i, t) in tables {
        b[COMMANDS + 4 + 2 * *i as usize..][..2].copy_from_slice(&(at as u16).to_le_bytes());
        b[at..at + t.len()].copy_from_slice(t);
        at += (t.len() + 15) & !15;
    }
    for (i, d) in data {
        b[DATA + 4 + 2 * i..][..2].copy_from_slice(&(at as u16).to_le_bytes());
        b[at..at + d.len()].copy_from_slice(d);
        at += (d.len() + 15) & !15;
    }
    b
}

/// Registers, plus an index/data pair at dwords 0x20/0x21 for indirect I/O.
#[derive(Default)]
struct Sim { regs: HashMap<u32, u32>, index: u32, mem: HashMap<u32, u32>, delays: Vec<u32>, log: Vec<(u32, u32)> }
impl Mmio for Sim {
    fn read(&mut self, o: u32) -> u32 {
        if o == 0x21 * 4 { return *self.mem.get(&self.index).unwrap_or(&0); }
        *self.regs.get(&o).unwrap_or(&0)
    }
    fn write(&mut self, o: u32, v: u32) {
        self.log.push((o, v));
        match o { 0x80 => self.index = v, 0x84 => { self.mem.insert(self.index, v); } _ => { self.regs.insert(o, v); } }
    }
}
impl Host for Sim {
    fn delay_us(&mut self, us: u32) { self.delays.push(us); }
    fn register_dwords(&self) -> u32 { 0x10000 }
}

fn run(img: &[u8], sim: &mut Sim, index: u8, ps: &mut [u32]) -> Result<sex_gpu_amd::atom::Stats, AtomError> {
    let rom = Rom::parse(img).unwrap();
    let (c, d) = rom.master_tables();
    assert_eq!((c, d), (COMMANDS, DATA));
    Interpreter::new(img, c, d).run(sim, index, ps, &mut [0; 64], &mut [0; 1024], 10_000)
}

#[test]
fn moves_fields_and_arithmetic() {
    let mut t = T::new(2, 0);
    // reg 0x10 = ps0 (dword move: no read of the destination).
    t.b(&[MOVE + K_REG, attr(PS, DWORD, 0)]).w(0x10).b(&[0]);
    // ws0 = 0xAABBCCDD.
    t.b(&[MOVE + K_WS, attr(IMM, DWORD, 0), 0]).d(0xAABB_CCDD);
    // reg 0x11 byte 0 = ps0 byte 1, rest of reg 0x11 kept.
    t.b(&[MOVE + K_REG, attr(PS, BYTE8, 0)]).w(0x11).b(&[0]);
    // ps1 += 5; ws0 -= 0x0D; ws0 &= 0xFFFF00FF; ws0 |= 0x1200; ws0 ^= 0xFF000000.
    t.b(&[ADD + K_PS, attr(IMM, DWORD, 0), 1]).d(5);
    t.b(&[SUB + K_WS, attr(IMM, DWORD, 0), 0]).d(0x0D);
    t.b(&[AND + K_WS, attr(IMM, DWORD, 0), 0]).d(0xFFFF_00FF);
    t.b(&[OR + K_WS, attr(IMM, DWORD, 0), 0]).d(0x1200);
    t.b(&[XOR + K_WS, attr(IMM, DWORD, 0), 0]).d(0xFF00_0000);
    t.b(&[MOVE + K_PS, attr(WS, DWORD, 0), 2, 0]);
    // ps3 <<= 4 (immediate count), then >>= 1; ws1 = 0xF0, SHL by ps-held 4 keeps the field.
    t.b(&[SHL_IMM + K_PS, 0, 3, 4]);
    t.b(&[SHR_IMM + K_PS, 0, 3, 1]);
    // ps4 = 3 * ps1 through the quotient register (WS 0x40); ps5 = 100 / 7 rem.
    t.b(&[MUL + K_PS, attr(IMM, DWORD, 0), 1]).d(3);
    t.b(&[MOVE + K_PS, attr(WS, DWORD, 0), 4, 0x40]);
    t.b(&[MOVE + K_WS, attr(IMM, DWORD, 0), 1]).d(100);
    t.b(&[DIV + K_WS, attr(IMM, DWORD, 0), 1]).d(7);
    t.b(&[MOVE + K_PS, attr(WS, DWORD, 0), 5, 0x41]);
    // ps6 word 1 cleared; ps7 = (ps7 & 0xFF00) | 0x34 via MASK (word source, word destination).
    t.b(&[CLEAR + K_PS, 3 << 3, 6]);
    t.b(&[MASK + K_PS, attr(IMM, 1, 0), 7]).w(0xFF00).w(0x34);
    // ps8 SHL by ps9 bits in its byte-0 field: the whole dword shifts, the field is taken back.
    t.b(&[SHL + K_PS, attr(PS, 4, 0), 8, 9]);
    t.b(&[SHR + K_PS, attr(PS, 4, 0), 10, 9]);
    t.b(&[EOT]);
    let img = image(&[(1, t.bytes())], &[]);
    let mut sim = Sim::default();
    sim.regs.insert(0x11 * 4, 0xFFFF_FFFF);
    let mut ps = [0x1234_5678, 10, 0, 1, 0, 0, 0xAAAA_BBBB, 0x0000_AB12, 0x0000_1081, 4, 0x0000_1081, 0];
    let st = run(&img, &mut sim, 1, &mut ps).unwrap();
    assert_eq!(sim.regs[&(0x10 * 4)], 0x1234_5678);
    assert_eq!(sim.regs[&(0x11 * 4)], 0xFFFF_FF56);
    assert_eq!(ps[1], 15);
    assert_eq!(ps[2], ((0xAABB_CCDDu32 - 0x0D) & 0xFFFF_00FF | 0x1200) ^ 0xFF00_0000);
    assert_eq!(ps[3], 8);
    assert_eq!(ps[4], 45);
    assert_eq!(ps[5], 2);
    assert_eq!(ps[6], 0x0000_BBBB);
    assert_eq!(ps[7], 0x0000_AB34);
    // 0x1081 << 4 = 0x10810: byte 0 becomes 0x10, the rest of ps8 stays as it was.
    assert_eq!(ps[8], 0x0000_1010);
    assert_eq!(ps[10], 0x0000_1008);
    assert_eq!((st.writes, st.reads, st.calls, st.ended_on_unknown), (2, 1, 1, 0));
}

#[test]
fn compares_jumps_switch_and_budget() {
    let mut t = T::new(1, 0);
    t.label("loop");
    t.b(&[ADD + K_WS, attr(IMM, DWORD, 0), 0]).d(1);
    t.b(&[COMPARE + K_WS, attr(IMM, DWORD, 0), 0]).d(5);
    t.b(&[JUMP_BELOW]).to("loop");
    t.b(&[MOVE + K_PS, attr(WS, DWORD, 0), 0, 0]);
    // TEST sets "equal" when no bits are shared.
    t.b(&[TEST + K_PS, attr(IMM, DWORD, 0), 0]).d(0x2);
    t.b(&[JUMP_EQUAL]).to("skip");
    t.b(&[MOVE + K_PS, attr(IMM, DWORD, 0), 2]).d(0xBAD);
    t.label("skip");
    // switch on ps1: case 1 -> 0x11, case 2 -> 0x22, else 0xFF.
    t.b(&[SWITCH, attr(PS, DWORD, 0), 1]);
    t.b(&[0x63]).d(1).to("one");
    t.b(&[0x63]).d(2).to("two");
    t.w(0x5A5A);
    t.b(&[MOVE + K_PS, attr(IMM, DWORD, 0), 3]).d(0xFF).b(&[EOT]);
    t.label("one").b(&[MOVE + K_PS, attr(IMM, DWORD, 0), 3]).d(0x11).b(&[EOT]);
    t.label("two").b(&[MOVE + K_PS, attr(IMM, DWORD, 0), 3]).d(0x22).b(&[EOT]);
    let img = image(&[(1, t.bytes())], &[]);
    for (sel, want) in [(1, 0x11), (2, 0x22), (9, 0xFF)] {
        let mut ps = [0, sel, 0, 0];
        run(&img, &mut Sim::default(), 1, &mut ps).unwrap();
        assert_eq!((ps[0], ps[2], ps[3]), (5, 0, want));
    }
    // A table spinning forever hits the step budget, not a hang.
    let mut spin = T::new(0, 0);
    spin.label("top").b(&[JUMP]).to("top");
    assert_eq!(run(&image(&[(1, spin.bytes())], &[]), &mut Sim::default(), 1, &mut []), Err(AtomError::Budget));
    // A jump outside its own table is refused.
    let mut far = T::new(0, 0);
    far.b(&[JUMP]).w(0x400);
    assert!(matches!(run(&image(&[(1, far.bytes())], &[]), &mut Sim::default(), 1, &mut []), Err(AtomError::OutOfBounds(_))));
    // A case without the 0x63 marker is a bad switch.
    let mut bad = T::new(0, 0);
    bad.b(&[SWITCH, attr(IMM, 4, 0), 1, 0x00, 0x01]).b(&[EOT]);
    assert!(matches!(run(&image(&[(1, bad.bytes())], &[]), &mut Sim::default(), 1, &mut []), Err(AtomError::BadSwitch(_))));
}

#[test]
fn nested_tables_see_shifted_parameters() {
    // Table 1 owns 8 parameter bytes and calls table 2, whose ps0 is the caller's ps2.
    let mut a = T::new(0, 8);
    a.b(&[CALLTABLE, 2]).b(&[CALLTABLE, 60]).b(&[EOT]); // table 60 is absent: skipped, as in amdgpu
    let mut b = T::new(1, 0);
    b.b(&[MOVE + K_PS, attr(IMM, DWORD, 0), 0]).d(0x77).b(&[EOT]);
    let mut me = T::new(0, 0);
    me.b(&[CALLTABLE, 3, EOT]);
    let img = image(&[(1, a.bytes()), (2, b.bytes()), (3, me.bytes())], &[]);
    let mut ps = [0u32; 4];
    let st = run(&img, &mut Sim::default(), 1, &mut ps).unwrap();
    assert_eq!(ps, [0, 0, 0x77, 0]);
    assert_eq!(st.calls, 2);
    // A table calling itself stops at the depth limit.
    let (c, d) = Rom::parse(&img).unwrap().master_tables();
    assert_eq!(Interpreter::new(&img, c, d).run(&mut Sim::default(), 3, &mut [], &mut [], &mut [0; 1024], 10_000), Err(AtomError::TooDeep));
    assert_eq!(Interpreter::new(&img, c, d).run(&mut Sim::default(), 9, &mut [], &mut [], &mut [0; 1024], 10_000), Err(AtomError::NoTable(9)));
    // Workspaces come from the caller's pool: table 2 needs one dword.
    assert_eq!(Interpreter::new(&img, c, d).run(&mut Sim::default(), 1, &mut [0; 4], &mut [], &mut [], 10_000), Err(AtomError::Workspace));
}

#[test]
fn data_blocks_mul32_div32_and_scratch() {
    let mut t = T::new(0, 0);
    // Data table 5 holds 0xDEADBEEF at +4; block 255 is this table itself.
    t.b(&[SETDATABLOCK, 5]).b(&[MOVE + K_PS, attr(ID, DWORD, 0), 0]).w(4);
    t.b(&[SETDATABLOCK, 255]).b(&[MOVE + K_PS, attr(ID, DWORD, 0), 1]).w(2);
    // 0x10000 * 0x30000 = 3 << 32: quotient (low) 0, remainder (high) 3.
    t.b(&[MOVE + K_PS, attr(IMM, DWORD, 0), 2]).d(0x10000);
    t.b(&[MUL32_PS, attr(IMM, DWORD, 0), 2]).d(0x30000);
    t.b(&[MOVE + K_PS, attr(WS, DWORD, 0), 3, 0x40]).b(&[MOVE + K_PS, attr(WS, DWORD, 0), 4, 0x41]);
    // DIV32 divides (high << 32 | dst): (3 << 32 | 0) / 2.
    t.b(&[MOVE + K_PS, attr(IMM, DWORD, 0), 5]).d(0);
    t.b(&[DIV32_PS, attr(IMM, DWORD, 0), 5]).d(2);
    t.b(&[MOVE + K_PS, attr(WS, DWORD, 0), 6, 0x40]).b(&[MOVE + K_PS, attr(WS, DWORD, 0), 7, 0x41]);
    // FB window at byte 8: FB index 1 is scratch dword 3; an index past the scratch is dropped.
    t.b(&[SETFBBASE, attr(IMM, DWORD, 0)]).d(8);
    t.b(&[MOVE + K_FB, attr(IMM, DWORD, 0), 1]).d(0x5151);
    t.b(&[MOVE + K_FB, attr(IMM, DWORD, 0), 200]).d(0x5252);
    t.b(&[MOVE + K_PS, attr(FB, DWORD, 0), 8, 1]);
    t.b(&[EOT]);
    let mut block = vec![0u8; 8];
    block[4..8].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
    let table = t.bytes();
    let img = image(&[(1, table.clone())], &[(5, block)]);
    let (c, d) = Rom::parse(&img).unwrap().master_tables();
    let mut ps = [0u32; 9];
    let mut scratch = [0u32; 16];
    let st = Interpreter::new(&img, c, d).run(&mut Sim::default(), 1, &mut ps, &mut scratch, &mut [0; 1024], 10_000).unwrap();
    assert_eq!(ps[0], 0xDEAD_BEEF);
    // Bytes 2..6 of the table: revisions, workspace and parameter sizes.
    assert_eq!(ps[1], u32::from_le_bytes(table[2..6].try_into().unwrap()));
    assert_eq!((ps[3], ps[4]), (0, 3));
    assert_eq!((ps[6], ps[7]), (0x8000_0000, 1));
    assert_eq!((scratch[3], ps[8]), (0x5151, 0x5151));
    assert_eq!(st.ignored, 1);
}

#[test]
fn indirect_io_register_block_and_register_zero() {
    // IIO method 5 reads register `index` through the pair; 0x85 writes `data` to it.
    let mut iio = vec![0u8; 4];
    iio.extend([1, 5, 6, 32, 0, 0, 3, 0x20, 0, 2, 0x21, 0, 9, 0, 0]);
    iio.extend([1, 0x85, 6, 32, 0, 0, 3, 0x20, 0, 8, 32, 0, 0, 3, 0x21, 0, 9, 0, 0]);
    let mut t = T::new(0, 0);
    t.b(&[SETPORT_ATI]).w(5);
    t.b(&[MOVE + K_REG, attr(IMM, DWORD, 0)]).w(0x1234).d(0xCAFE);
    t.b(&[MOVE + K_PS, attr(REG, DWORD, 0), 0]).w(0x1234);
    t.b(&[SETPORT_ATI]).w(0);
    // Register 0 (MM_INDEX) takes a byte address; the register block offsets the rest.
    t.b(&[MOVE + K_REG, attr(IMM, DWORD, 0)]).w(0).d(0x100);
    t.b(&[SETREGBLOCK]).w(0x100);
    t.b(&[MOVE + K_REG, attr(IMM, DWORD, 0)]).w(0x10).d(7);
    // PCI port, PLL space and an out-of-range parameter: nothing, as in amdgpu.
    t.b(&[SETPORT_PCI, 0]).b(&[MOVE + K_REG, attr(IMM, DWORD, 0)]).w(0x10).d(9);
    t.b(&[MOVE + K_PLL, attr(IMM, DWORD, 0), 3]).d(1);
    t.b(&[MOVE + K_PS, attr(PS, DWORD, 0), 1, 40]);
    t.b(&[DELAY_MS, 2, DELAY_US, 50, NOP, POSTCARD, 0x42]).b(&[PROCESSDS]).w(3).b(&[0xEE, 0xEE, 0xEE]);
    t.b(&[0xF0, EOT]);
    let img = image(&[(1, t.bytes())], &[(23, iio)]);
    let mut sim = Sim::default();
    let mut ps = [0u32; 2];
    let st = run(&img, &mut sim, 1, &mut ps).unwrap();
    assert_eq!(sim.mem[&0x1234], 0xCAFE);
    assert_eq!(ps, [0xCAFE, 0xCDCD_CDCD]);
    assert_eq!(sim.regs[&0], 0x400);
    assert_eq!(sim.regs[&(0x110 * 4)], 7);
    assert!(!sim.log.iter().any(|&(_, v)| v == 9));
    assert_eq!(sim.delays, [2000, 50]);
    assert_eq!((st.delay_us, st.ignored, st.ended_on_unknown), (2050, 3, 1));
}

struct Small(Sim);
impl Mmio for Small { fn read(&mut self, o: u32) -> u32 { self.0.read(o) } fn write(&mut self, o: u32, v: u32) { self.0.write(o, v) } }
impl Host for Small { fn delay_us(&mut self, us: u32) { self.0.delay_us(us) } fn register_dwords(&self) -> u32 { 0x100 } }

#[test]
fn registers_past_the_lease_and_damage() {
    let mut t = T::new(0, 0);
    t.b(&[MOVE + K_REG, attr(IMM, DWORD, 0)]).w(0x200).d(1).b(&[EOT]);
    let img = image(&[(1, t.bytes())], &[]);
    let (c, d) = Rom::parse(&img).unwrap().master_tables();
    assert_eq!(Interpreter::new(&img, c, d).run(&mut Small(Sim::default()), 1, &mut [], &mut [], &mut [0; 1024], 100), Err(AtomError::Register(0x200)));
    // Truncations and single-byte damage in a table never panic.
    let mut big = T::new(4, 8);
    big.label("l").b(&[ADD + K_WS, attr(IMM, DWORD, 0), 0]).d(1).b(&[COMPARE + K_WS, attr(IMM, DWORD, 0), 0]).d(3).b(&[JUMP_BELOW]).to("l");
    big.b(&[SWITCH, attr(WS, DWORD, 0), 0, 0x63]).d(3).to("l").w(0x5A5A);
    big.b(&[SETPORT_ATI]).w(5).b(&[MOVE + K_REG, attr(IMM, DWORD, 0)]).w(0x20).d(1).b(&[CALLTABLE, 1, EOT]);
    let mut iio = vec![0u8; 4];
    iio.extend([1, 5, 6, 32, 0, 0, 3, 0x20, 0, 2, 0x21, 0, 9, 0, 0]);
    let img = image(&[(1, big.bytes())], &[(23, iio)]);
    for at in 0x1000..0x1060 {
        for flip in [0xFFu8, 0x01, 0x80] {
            let mut x = img.clone(); x[at] ^= flip;
            let _ = Interpreter::new(&x, c, d).run(&mut Sim::default(), 1, &mut [0; 4], &mut [0; 8], &mut [0; 64], 2000);
        }
    }
    for cut in (0..0x1100).step_by(5) {
        let _ = Interpreter::new(&img[..cut], c, d).run(&mut Sim::default(), 1, &mut [0; 4], &mut [0; 8], &mut [0; 64], 2000);
    }
}
