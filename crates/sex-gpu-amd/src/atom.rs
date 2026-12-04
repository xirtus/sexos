// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! AtomBIOS command-table interpreter (slice A5b).
//!
//! On DCN 3.x the board-specific steps of lighting a connector (DIG encoder
//! setup, PHY transmitter enable/disable, pixel clock, display power gating)
//! live as bytecode "command tables" in the video BIOS, written by AMD per
//! board. Linux runs them on the DMUB microcontroller; SexOS runs them here on
//! the CPU against the leased display registers, so no firmware blob is needed
//! for a modeset.
//!
//! The bytecode is the AtomBIOS format: an opcode byte, an attribute byte
//! naming the source operand's kind and alignment, operand indexes. Every
//! opcode, operand kind, alignment table, quirk and fallback here was checked
//! line by line against amdgpu's interpreter (`amdgpu/atom.c`, `atom.h`,
//! `amdgpu_atombios.c`), which is what these tables are proven against, and
//! behaves the same way: PLL and MC spaces read 0 and drop writes (amdgpu's
//! accessors do), PCI and system I/O ports likewise, out-of-range parameter or
//! workspace reads give 0xCDCDCDCD, register 0 (MM_INDEX) is written as a byte
//! address, indirect I/O runs the VBIOS's own IIO programs, an unknown opcode
//! ends the table. On top SexOS bounds what amdgpu leaves open: a step budget
//! instead of a 5 s stuck-jump timer, jumps and switch cases must land inside
//! their table, registers must lie inside the lease.

use crate::Mmio;

/// Hooks the interpreter needs besides registers.
pub trait Host: Mmio {
    fn delay_us(&mut self, us: u32);
    /// Register dwords the lease covers (reads/writes past it are refused).
    fn register_dwords(&self) -> u32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtomError {
    /// The command table index is not present in this VBIOS.
    NoTable(u8),
    /// Bytecode or an operand ran past the table or the image.
    OutOfBounds(usize),
    /// A destination operand that cannot be written (an immediate).
    Unsupported(&'static str, usize),
    /// A register past the lease (dword index).
    Register(u32),
    /// The step budget ran out (an endless loop, or a table polling forever).
    Budget,
    TooDeep,
    BadSwitch(usize),
    /// The caller's workspace pool cannot hold the nested tables' workspaces.
    Workspace,
}

// Operand kinds (attribute bits 0..2) and alignments (bits 3..5).
const ARG_REG: u8 = 0;
const ARG_PS: u8 = 1;
const ARG_WS: u8 = 2;
const ARG_FB: u8 = 3;
const ARG_ID: u8 = 4;
const ARG_IMM: u8 = 5;
const ARG_PLL: u8 = 6;
const ARG_MC: u8 = 7;
const SRC_DWORD: u8 = 0;
const SRC_BYTE0: u8 = 4;
const MASK: [u32; 8] = [0xFFFF_FFFF, 0xFFFF, 0xFF_FF00, 0xFFFF_0000, 0xFF, 0xFF00, 0xFF_0000, 0xFF00_0000];
const SHIFT: [u32; 8] = [0, 0, 8, 16, 0, 8, 16, 24];
/// The destination alignment field (attribute bits 6..7) read against the source alignment.
const DST_TO_SRC: [[u8; 4]; 8] = [[0, 0, 0, 0], [1, 2, 3, 0], [1, 2, 3, 0], [1, 2, 3, 0], [4, 5, 6, 7], [4, 5, 6, 7], [4, 5, 6, 7], [4, 5, 6, 7]];
/// Default destination alignment for ops whose attribute only names the source.
const DEF_DST: [u8; 8] = [0, 0, 1, 2, 0, 1, 2, 3];

// Workspace indexes with a meaning of their own.
const WS_QUOTIENT: u8 = 0x40;
const WS_REMAINDER: u8 = 0x41;
const WS_DATAPTR: u8 = 0x42;
const WS_SHIFT: u8 = 0x43;
const WS_OR_MASK: u8 = 0x44;
const WS_AND_MASK: u8 = 0x45;
const WS_FB_WINDOW: u8 = 0x46;
const WS_ATTRIBUTES: u8 = 0x47;
const WS_REGPTR: u8 = 0x48;

const CASE_MAGIC: u8 = 0x63;
const CASE_END: u16 = 0x5A5A;

/// Command table header: size, revisions, workspace dwords, parameter bytes, code.
const CT_WS: usize = 4;
const CT_PS: usize = 5;
const CT_CODE: usize = 6;

/// Most nested CALL_TABLE levels (amdgpu's ATOM_EXECUTE_MAX_DEPTH).
const MAX_DEPTH: usize = 32;

/// What a run did, for the receipt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub steps: u32, pub reads: u32, pub writes: u32, pub delay_us: u64, pub calls: u32,
    /// Accesses amdgpu also turns into nothing: PLL/MC/PCI/SYSIO operands, parameter
    /// or workspace indexes out of range, IIO methods the VBIOS does not define.
    pub ignored: u32,
    /// A table ended on an opcode outside the set (amdgpu stops there too).
    pub ended_on_unknown: u32,
}

/// Interpreter state shared by nested tables (AtomBIOS keeps these global).
struct Shared<'s> { data_block: u32, reg_block: u32, fb_base: u32, io_mode: u32, io_attr: u32, shift: u32, divmul: [u32; 2], equal: bool, above: bool,
    steps_left: u32, stats: Stats, scratch: &'s mut [u32] }

const IO_MM: u32 = 0;
const IO_PCI: u32 = 1;
const IO_SYSIO: u32 = 2;
const IO_IIO: u32 = 0x80;
/// Bytes each IIO opcode takes (NOP, START, READ, WRITE, CLEAR, SET, MOVE_INDEX, MOVE_ATTR, MOVE_DATA, END).
const IIO_LEN: [usize; 10] = [1, 2, 3, 3, 3, 3, 4, 4, 4, 3];
/// The indirect-I/O data table in the master data list.
const DT_INDIRECT_IO: usize = 23;

pub struct Interpreter<'a> {
    rom: &'a [u8],
    /// Offsets of the master command and data tables.
    commands: usize,
    data: usize,
    /// Start of each IIO method by index (0 = none), from the VBIOS's indirect-I/O table.
    iio: [u16; 256],
}

fn u8_at(b: &[u8], o: usize) -> Result<u8, AtomError> { b.get(o).copied().ok_or(AtomError::OutOfBounds(o)) }
fn u16_at(b: &[u8], o: usize) -> Result<u16, AtomError> { Ok(u8_at(b, o)? as u16 | (u8_at(b, o + 1)? as u16) << 8) }
fn u32_at(b: &[u8], o: usize) -> Result<u32, AtomError> { Ok(u16_at(b, o)? as u32 | (u16_at(b, o + 2)? as u32) << 16) }

/// One running table: its bounds, parameter window and workspace.
struct Frame<'p> { start: usize, end: usize, ps: &'p mut [u32], ws: &'p mut [u32], ws_size: usize }

impl<'a> Interpreter<'a> {
    /// `commands` and `data`: the master command and data table offsets from the
    /// ROM header (`vbios::Rom::master_tables`).
    pub fn new(rom: &'a [u8], commands: usize, data: usize) -> Interpreter<'a> {
        let mut i = Interpreter { rom, commands, data, iio: [0; 256] };
        if let Ok(t) = u16_at(rom, data + 4 + 2 * DT_INDIRECT_IO) { if t != 0 { i.index_iio(t as usize + 4); } }
        i
    }

    /// The IIO methods: START index, ops, END; repeated.
    fn index_iio(&mut self, mut at: usize) {
        while at + 1 < self.rom.len() && self.rom[at] == 1 {
            let index = self.rom[at + 1];
            let start = at + 2;
            at += 2;
            while at < self.rom.len() && self.rom[at] != 9 {
                let Some(len) = IIO_LEN.get(self.rom[at] as usize) else { return };
                at += len;
            }
            if at >= self.rom.len() { return; }
            if start <= u16::MAX as usize { self.iio[index as usize] = start as u16; }
            at += IIO_LEN[9];
        }
    }

    /// Run IIO method `base` for register `index` with `data`.
    fn iio_run(&self, host: &mut impl Host, g: &mut Shared, mut at: usize, index: u32, data: u32) -> Result<u32, AtomError> {
        let mut temp = 0xCDCD_CDCDu32;
        let field = |bits: u8| if bits == 0 || bits > 32 { 0 } else { u32::MAX >> (32 - bits as u32) };
        for _ in 0..4096 {
            if at + 3 >= self.rom.len() { return Err(AtomError::OutOfBounds(at)); }
            let b = |o: usize| self.rom[at + o];
            match b(0) {
                0 => at += 1,
                2 => { let r = u16_at(self.rom, at + 1)? as u32; temp = self.mm_read(host, g, r)?; at += 3; }
                3 => { let r = u16_at(self.rom, at + 1)? as u32; self.mm_write(host, g, r, temp)?; at += 3; }
                4 => { temp &= !(field(b(1)).wrapping_shl(b(2) as u32)); at += 3; }
                5 => { temp |= field(b(1)).wrapping_shl(b(2) as u32); at += 3; }
                6 | 7 | 8 => {
                    let v = match b(0) { 6 => index, 7 => g.io_attr, _ => data };
                    let m = field(b(1));
                    temp &= !(m.wrapping_shl(b(3) as u32));
                    temp |= (v.wrapping_shr(b(2) as u32) & m).wrapping_shl(b(3) as u32);
                    at += 4;
                }
                9 => return Ok(temp),
                _ => { g.stats.ignored += 1; return Ok(0); }
            }
        }
        Err(AtomError::Budget)
    }

    /// The offset and (format, content) revision of command table `index`.
    pub fn table(&self, index: u8) -> Result<(usize, u8, u8), AtomError> {
        let at = u16_at(self.rom, self.commands + 4 + 2 * index as usize)? as usize;
        if at == 0 { return Err(AtomError::NoTable(index)); }
        Ok((at, u8_at(self.rom, at + 2)?, u8_at(self.rom, at + 3)?))
    }

    /// Run command table `index` with `params` (the table's parameter struct as
    /// little-endian dwords; it may write results back). `budget` caps the
    /// bytecode steps, including nested tables.
    /// `scratch`: the firmware scratch area FB operands address (amdgpu: 20 KiB
    /// unless the VBIOS asks for more), kept by the caller across runs.
    /// `work`: a pool the tables' workspaces are carved from, nested tables
    /// stacked after their callers (no heap needed).
    pub fn run(&self, host: &mut impl Host, index: u8, params: &mut [u32], scratch: &mut [u32], work: &mut [u32], budget: u32) -> Result<Stats, AtomError> {
        let mut g = Shared { data_block: 0, reg_block: 0, fb_base: 0, io_mode: IO_MM, io_attr: 0, shift: 0, divmul: [0; 2], equal: false, above: false,
            steps_left: budget, stats: Stats::default(), scratch };
        self.exec(host, &mut g, index, params, work, 0)?;
        Ok(g.stats)
    }

    fn exec(&self, host: &mut impl Host, g: &mut Shared, index: u8, ps: &mut [u32], pool: &mut [u32], depth: usize) -> Result<(), AtomError> {
        if depth >= MAX_DEPTH { return Err(AtomError::TooDeep); }
        let (start, _, _) = self.table(index)?;
        let len = u16_at(self.rom, start)? as usize;
        let end = start + len;
        if len < CT_CODE || end > self.rom.len() { return Err(AtomError::OutOfBounds(end)); }
        let ws_size = u8_at(self.rom, start + CT_WS)? as usize;
        let ps_size = (u8_at(self.rom, start + CT_PS)? & 0x7F) as usize;
        g.stats.calls += 1;
        if ws_size > pool.len() { return Err(AtomError::Workspace); }
        let (ws, rest) = pool.split_at_mut(ws_size);
        ws.fill(0);
        let mut f = Frame { start, end, ps, ws, ws_size };
        let mut ip = start + CT_CODE;
        loop {
            if g.steps_left == 0 { return Err(AtomError::Budget); }
            g.steps_left -= 1;
            g.stats.steps += 1;
            if ip >= end { return Err(AtomError::OutOfBounds(ip)); }
            let op = self.rom[ip];
            ip += 1;
            match op {
                1..=54 | 60..=65 | 74..=79 | 84..=89 | 92..=97 | 103..=120 | 123..=126 => {
                    let (group, arg) = arith_group(op);
                    self.arith(host, g, &mut f, &mut ip, group, arg)?;
                }
                55 => { let port = self.code16(&f, &mut ip)? as u32; g.io_mode = if port == 0 { IO_MM } else { IO_IIO | port }; }
                56 | 57 => { g.io_mode = if op == 56 { IO_PCI } else { IO_SYSIO }; self.code8(&f, &mut ip)?; }
                58 => g.reg_block = self.code16(&f, &mut ip)? as u32,
                59 => { let attr = self.code8(&f, &mut ip)?; g.fb_base = self.src(host, g, &mut f, &mut ip, attr, None)?; }
                66 => {
                    let attr = self.code8(&f, &mut ip)?;
                    let v = self.src(host, g, &mut f, &mut ip, attr, None)?;
                    loop {
                        if self.code_peek16(&f, ip)? == CASE_END { ip += 2; break; }
                        if self.code8(&f, &mut ip)? != CASE_MAGIC { return Err(AtomError::BadSwitch(ip - 1)); }
                        let c = self.src(host, g, &mut f, &mut ip, (attr & 0x38) | ARG_IMM, None)?;
                        let target = self.code16(&f, &mut ip)? as usize;
                        if c == v { ip = self.jump(&f, target)?; break; }
                    }
                }
                67..=73 => {
                    let target = self.code16(&f, &mut ip)? as usize;
                    let take = match op { 67 => true, 68 => g.equal, 69 => !g.equal && !g.above, 70 => g.above, 71 => !g.above, 72 => g.above || g.equal, _ => !g.equal };
                    if take { ip = self.jump(&f, target)?; }
                }
                80 | 81 => {
                    let n = self.code8(&f, &mut ip)? as u32;
                    let us = if op == 80 { n * 1000 } else { n };
                    host.delay_us(us);
                    g.stats.delay_us += us as u64;
                }
                82 => {
                    let idx = self.code8(&f, &mut ip)?;
                    if u16_at(self.rom, self.commands + 4 + 2 * idx as usize)? != 0 {
                        // The callee's parameters start after the caller's own.
                        let shift = (ps_size / 4).min(f.ps.len());
                        self.exec(host, g, idx, &mut f.ps[shift..], rest, depth + 1)?;
                    }
                }
                90 => {}
                91 => return Ok(()),
                98 | 121 => { self.code8(&f, &mut ip)?; }
                // BEEP; REPEAT, SAVEREG, RESTOREREG (amdgpu leaves them unimplemented
                // and does not step over any operand either).
                99 | 83 | 100 | 101 => {}
                102 => {
                    let idx = self.code8(&f, &mut ip)?;
                    g.data_block = match idx { 0 => 0, 255 => f.start as u32, i => u16_at(self.rom, self.data + 4 + 2 * i as usize)? as u32 };
                }
                122 => { let n = self.code16(&f, &mut ip)? as usize; ip += n; }
                // 0 and anything past the set: the table ends, as in amdgpu.
                _ => { g.stats.ended_on_unknown += 1; return Ok(()); }
            }
        }
    }

    fn code8(&self, f: &Frame, ip: &mut usize) -> Result<u8, AtomError> {
        if *ip >= f.end { return Err(AtomError::OutOfBounds(*ip)); }
        let v = self.rom[*ip]; *ip += 1; Ok(v)
    }
    fn code16(&self, f: &Frame, ip: &mut usize) -> Result<u16, AtomError> {
        if *ip + 2 > f.end { return Err(AtomError::OutOfBounds(*ip)); }
        let v = u16_at(self.rom, *ip)?; *ip += 2; Ok(v)
    }
    fn code32(&self, f: &Frame, ip: &mut usize) -> Result<u32, AtomError> {
        if *ip + 4 > f.end { return Err(AtomError::OutOfBounds(*ip)); }
        let v = u32_at(self.rom, *ip)?; *ip += 4; Ok(v)
    }
    fn code_peek16(&self, f: &Frame, ip: usize) -> Result<u16, AtomError> {
        if ip + 2 > f.end { return Err(AtomError::OutOfBounds(ip)); }
        u16_at(self.rom, ip)
    }
    fn jump(&self, f: &Frame, target: usize) -> Result<usize, AtomError> {
        let to = f.start + target;
        if target < CT_CODE || to >= f.end { return Err(AtomError::OutOfBounds(to)); }
        Ok(to)
    }

    fn mm_read(&self, host: &mut impl Host, g: &mut Shared, r: u32) -> Result<u32, AtomError> {
        if r >= host.register_dwords() { return Err(AtomError::Register(r)); }
        g.stats.reads += 1;
        Ok(host.read(r * 4))
    }
    fn mm_write(&self, host: &mut impl Host, g: &mut Shared, r: u32, v: u32) -> Result<(), AtomError> {
        if r >= host.register_dwords() { return Err(AtomError::Register(r)); }
        g.stats.writes += 1;
        host.write(r * 4, v);
        Ok(())
    }
    fn reg_read(&self, host: &mut impl Host, g: &mut Shared, idx: u32) -> Result<u32, AtomError> {
        let r = idx.wrapping_add(g.reg_block);
        match g.io_mode {
            IO_MM => self.mm_read(host, g, r),
            m if m & IO_IIO != 0 => match self.iio[(m & 0x7F) as usize] {
                0 => { g.stats.ignored += 1; Ok(0) }
                at => self.iio_run(host, g, at as usize, r, 0),
            },
            _ => { g.stats.ignored += 1; Ok(0) }
        }
    }
    fn reg_write(&self, host: &mut impl Host, g: &mut Shared, idx: u32, v: u32) -> Result<(), AtomError> {
        let r = idx.wrapping_add(g.reg_block);
        match g.io_mode {
            // Register 0 is MM_INDEX, which takes a byte address.
            IO_MM => self.mm_write(host, g, r, if r == 0 { v << 2 } else { v }),
            // amdgpu looks the write method up by the whole mode byte (0x80 | port),
            // not by the port as reads do; SexOS does the same, so a VBIOS behaves
            // exactly as it was validated.
            m if m & IO_IIO != 0 => match self.iio[(m & 0xFF) as usize] {
                0 => { g.stats.ignored += 1; Ok(()) }
                at => self.iio_run(host, g, at as usize, r, v).map(|_| ()),
            },
            _ => { g.stats.ignored += 1; Ok(()) }
        }
    }

    /// Read an operand of `kind` at `align`. `saved` receives the whole value
    /// (for read-modify-write of a field). Immediates come back unshifted.
    fn operand(&self, host: &mut impl Host, g: &mut Shared, f: &mut Frame, ip: &mut usize, kind: u8, align: u8, saved: Option<&mut u32>) -> Result<u32, AtomError> {
        let at = *ip;
        let v = match kind {
            ARG_REG => { let i = self.code16(f, ip)? as u32; self.reg_read(host, g, i)? }
            ARG_PS => { let i = self.code8(f, ip)? as usize; f.ps.get(i).copied().unwrap_or_else(|| { g.stats.ignored += 1; 0xCDCD_CDCD }) }
            ARG_WS => {
                let i = self.code8(f, ip)?;
                match i {
                    WS_QUOTIENT => g.divmul[0], WS_REMAINDER => g.divmul[1], WS_DATAPTR => g.data_block, WS_SHIFT => g.shift,
                    WS_OR_MASK => 1u32.wrapping_shl(g.shift), WS_AND_MASK => !1u32.wrapping_shl(g.shift),
                    WS_FB_WINDOW => g.fb_base, WS_ATTRIBUTES => g.io_attr, WS_REGPTR => g.reg_block,
                    i if (i as usize) < f.ws_size => f.ws[i as usize],
                    _ => { g.stats.ignored += 1; 0xCDCD_CDCD }
                }
            }
            ARG_ID => { let i = self.code16(f, ip)? as usize; u32_at(self.rom, g.data_block as usize + i)? }
            ARG_IMM => {
                return match align { SRC_DWORD => self.code32(f, ip), 1..=3 => Ok(self.code16(f, ip)? as u32), _ => Ok(self.code8(f, ip)? as u32) };
            }
            ARG_FB => {
                let i = self.code8(f, ip)? as usize;
                let w = g.fb_base as usize / 4 + i;
                if g.fb_base as usize + i * 4 > g.scratch.len() * 4 || w >= g.scratch.len() { g.stats.ignored += 1; 0 } else { g.scratch[w] }
            }
            // amdgpu's PLL and MC accessors read 0 on these chips.
            _ => { self.code8(f, ip)?; g.stats.ignored += 1; 0 }
        };
        let _ = at;
        if let Some(s) = saved { *s = v; }
        Ok((v & MASK[align as usize]) >> SHIFT[align as usize])
    }

    fn src(&self, host: &mut impl Host, g: &mut Shared, f: &mut Frame, ip: &mut usize, attr: u8, saved: Option<&mut u32>) -> Result<u32, AtomError> {
        self.operand(host, g, f, ip, attr & 7, (attr >> 3) & 7, saved)
    }
    fn dst_align(attr: u8) -> u8 { DST_TO_SRC[((attr >> 3) & 7) as usize][((attr >> 6) & 3) as usize] }
    fn dst(&self, host: &mut impl Host, g: &mut Shared, f: &mut Frame, ip: &mut usize, kind: u8, attr: u8, saved: &mut u32) -> Result<u32, AtomError> {
        self.operand(host, g, f, ip, kind, Self::dst_align(attr), Some(saved))
    }
    /// Skip a destination operand's index without reading it.
    fn skip_dst(&self, f: &Frame, ip: &mut usize, kind: u8) -> Result<(), AtomError> {
        if kind == ARG_REG || kind == ARG_ID { self.code16(f, ip)?; } else { self.code8(f, ip)?; }
        Ok(())
    }
    /// Write `v` into the destination's field, keeping the rest of `saved`.
    fn put(&self, host: &mut impl Host, g: &mut Shared, f: &mut Frame, mut ip: usize, kind: u8, attr: u8, v: u32, saved: u32) -> Result<(), AtomError> {
        let a = Self::dst_align(attr) as usize;
        let v = (v.wrapping_shl(SHIFT[a]) & MASK[a]) | (saved & !MASK[a]);
        let at = ip;
        match kind {
            ARG_REG => { let i = self.code16(f, &mut ip)? as u32; self.reg_write(host, g, i, v) }
            ARG_PS => { let i = self.code8(f, &mut ip)? as usize; match f.ps.get_mut(i) { Some(p) => *p = v, None => g.stats.ignored += 1 } Ok(()) }
            ARG_WS => {
                let i = self.code8(f, &mut ip)?;
                match i {
                    WS_QUOTIENT => g.divmul[0] = v, WS_REMAINDER => g.divmul[1] = v, WS_DATAPTR => g.data_block = v, WS_SHIFT => g.shift = v,
                    WS_OR_MASK | WS_AND_MASK => {}, WS_FB_WINDOW => g.fb_base = v, WS_ATTRIBUTES => g.io_attr = v, WS_REGPTR => g.reg_block = v,
                    i if (i as usize) < f.ws_size => f.ws[i as usize] = v,
                    _ => g.stats.ignored += 1,
                }
                Ok(())
            }
            ARG_FB => {
                let i = self.code8(f, &mut ip)? as usize;
                let w = g.fb_base as usize / 4 + i;
                if g.fb_base as usize + i * 4 > g.scratch.len() * 4 || w >= g.scratch.len() { g.stats.ignored += 1; } else { g.scratch[w] = v; }
                Ok(())
            }
            ARG_PLL | ARG_MC => { self.code8(f, &mut ip)?; g.stats.ignored += 1; Ok(()) }
            _ => Err(AtomError::Unsupported("immediate_destination", at)),
        }
    }

    /// Every two-operand op: MOVE, AND, OR, XOR, ADD, SUB, MUL, DIV, MUL32, DIV32,
    /// SHIFT_LEFT/RIGHT (immediate count), SHL/SHR (operand count), COMPARE, TEST,
    /// CLEAR and MASK.
    fn arith(&self, host: &mut impl Host, g: &mut Shared, f: &mut Frame, ip: &mut usize, group: Group, kind: u8) -> Result<(), AtomError> {
        let mut attr = self.code8(f, ip)?;
        let dptr = *ip;
        let mut saved = 0u32;
        match group {
            Group::Move => {
                if (attr >> 3) & 7 != SRC_DWORD { self.dst(host, g, f, ip, kind, attr, &mut saved)?; } else { self.skip_dst(f, ip, kind)?; saved = 0xCDCD_CDCD; }
                let s = self.src(host, g, f, ip, attr, None)?;
                self.put(host, g, f, dptr, kind, attr, s, saved)
            }
            Group::Clear => {
                attr = (attr & 0x38) | DEF_DST[((attr >> 3) & 7) as usize] << 6;
                self.dst(host, g, f, ip, kind, attr, &mut saved)?;
                self.put(host, g, f, dptr, kind, attr, 0, saved)
            }
            Group::ShiftImm(left) => {
                attr = (attr & 0x38) | DEF_DST[((attr >> 3) & 7) as usize] << 6;
                let d = self.dst(host, g, f, ip, kind, attr, &mut saved)?;
                let n = self.operand(host, g, f, ip, ARG_IMM, SRC_BYTE0, None)?;
                let v = if left { d.wrapping_shl(n) } else { d.wrapping_shr(n) };
                self.put(host, g, f, dptr, kind, attr, v, saved)
            }
            Group::Shift(left) => {
                let a = Self::dst_align(attr) as usize;
                self.dst(host, g, f, ip, kind, attr, &mut saved)?;
                let n = self.src(host, g, f, ip, attr, None)?;
                // These shift the whole register, then take the field back out.
                let whole = if left { saved.wrapping_shl(n) } else { saved.wrapping_shr(n) };
                self.put(host, g, f, dptr, kind, attr, (whole & MASK[a]) >> SHIFT[a], saved)
            }
            Group::Mask => {
                let d = self.dst(host, g, f, ip, kind, attr, &mut saved)?;
                let m = self.operand(host, g, f, ip, ARG_IMM, (attr >> 3) & 7, None)?;
                let s = self.src(host, g, f, ip, attr, None)?;
                self.put(host, g, f, dptr, kind, attr, (d & m) | s, saved)
            }
            _ => {
                let d = self.dst(host, g, f, ip, kind, attr, &mut saved)?;
                let s = self.src(host, g, f, ip, attr, None)?;
                let v = match group {
                    Group::And => d & s, Group::Or => d | s, Group::Xor => d ^ s,
                    Group::Add => d.wrapping_add(s), Group::Sub => d.wrapping_sub(s),
                    Group::Compare => { g.equal = d == s; g.above = d > s; return Ok(()); }
                    Group::Test => { g.equal = d & s == 0; return Ok(()); }
                    Group::Mul => { g.divmul[0] = d.wrapping_mul(s); return Ok(()); }
                    Group::Div => { g.divmul = if s != 0 { [d / s, d % s] } else { [0, 0] }; return Ok(()); }
                    Group::Mul32 => { let p = d as u64 * s as u64; g.divmul = [p as u32, (p >> 32) as u32]; return Ok(()); }
                    Group::Div32 => {
                        let n = (g.divmul[1] as u64) << 32 | d as u64;
                        let q = if s != 0 { n / s as u64 } else { 0 };
                        g.divmul = [q as u32, (q >> 32) as u32];
                        return Ok(());
                    }
                    _ => unreachable!(),
                };
                self.put(host, g, f, dptr, kind, attr, v, saved)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group { Move, And, Or, ShiftImm(bool), Mul, Div, Add, Sub, Compare, Test, Clear, Mask, Xor, Shift(bool), Mul32, Div32 }

/// Opcode to (operation, destination kind): each op comes in six copies, one per
/// destination kind (REG, PS, WS, FB, PLL, MC).
fn arith_group(op: u8) -> (Group, u8) {
    let (base, g) = match op {
        1..=6 => (1, Group::Move), 7..=12 => (7, Group::And), 13..=18 => (13, Group::Or),
        19..=24 => (19, Group::ShiftImm(true)), 25..=30 => (25, Group::ShiftImm(false)),
        31..=36 => (31, Group::Mul), 37..=42 => (37, Group::Div), 43..=48 => (43, Group::Add), 49..=54 => (49, Group::Sub),
        60..=65 => (60, Group::Compare), 74..=79 => (74, Group::Test), 84..=89 => (84, Group::Clear), 92..=97 => (92, Group::Mask),
        103..=108 => (103, Group::Xor), 109..=114 => (109, Group::Shift(true)), 115..=120 => (115, Group::Shift(false)),
        // MUL32 and DIV32 exist for PS and WS destinations only.
        123 => return (Group::Mul32, ARG_PS), 124 => return (Group::Mul32, ARG_WS),
        125 => return (Group::Div32, ARG_PS), _ => return (Group::Div32, ARG_WS),
    };
    // REG, PS, WS, FB, PLL, MC.
    let kind = [ARG_REG, ARG_PS, ARG_WS, ARG_FB, ARG_PLL, ARG_MC][(op - base) as usize];
    (g, kind)
}

/// Command table indexes in the master list (`atomfirmware.h`).
pub mod table {
    pub const ASIC_INIT: u8 = 0;
    pub const DIGX_ENCODER_CONTROL: u8 = 4;
    pub const SET_PIXEL_CLOCK: u8 = 12;
    pub const ENABLE_DISP_POWER_GATING: u8 = 13;
    pub const BLANK_CRTC: u8 = 34;
    pub const ENABLE_CRTC: u8 = 35;
    pub const SELECT_CRTC_SOURCE: u8 = 42;
    pub const SET_DCE_CLOCK: u8 = 46;
    pub const DIG1_TRANSMITTER_CONTROL: u8 = 76;
    pub const PROCESS_AUX_CHANNEL_TRANSACTION: u8 = 78;
}
