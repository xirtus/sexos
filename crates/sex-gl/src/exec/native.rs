// SPDX-License-Identifier: GPL-3.0-only
//! Straight-line SSE2 functions over eight fragment invocations. All memory operands
//! have a compile-time checked displacement into one of three slice arguments. Control
//! flow, derivatives, sampling and divergence stay in the interpreter.
use super::{B, Op, StageCode, Step, SPACE_PRIVATE, SPACE_UNIFORM};
use alloc::{vec, vec::Vec};

// One sealed allocation per fragment stage, at most 64 4-KiB pages. Limit both
// generated instructions and the lookup table independently of shader contents.
const MAX_BYTES: usize = 256 * 1024;
#[cfg(target_os = "none")]
const _: () = assert!(MAX_BYTES.div_ceil(4096) as u64 <= sex_pdx::program_code::MAX_PAGES_PER_CALL);
const MAX_STEPS: usize = 32 * 1024;
const MAX_ROWS_PER_OP: u32 = 16;
const MIN_BLOCK: usize = 3;
type Row = [u32; super::WIDE];
const _: () = assert!(core::mem::size_of::<Row>() == 32);

#[derive(Clone, Copy, Default)]
struct Block { offset: u32, steps: u16 }

pub(super) struct Blocks {
    code: Executable,
    entries: Vec<Block>,
    // The public StageCode API accepts machines independently of their originating stage.
    rows: [usize; 3],
}

impl Blocks {
    pub(super) fn compile(stage: &StageCode) -> Option<Self> {
        if stage.steps.len() > MAX_STEPS { return None; }
        let rows = [stage.regs_len, stage.private_len, stage.uniform_len];
        let mut emitter = Emitter { bytes: Vec::new(), rows };
        let mut entries = vec![Block::default(); stage.steps.len()];
        let mut pc = 0;
        while pc < stage.steps.len() && emitter.bytes.len() < MAX_BYTES {
            let start = pc;
            let offset = emitter.bytes.len();
            while pc < stage.steps.len() && pc - start < 64 {
                let mark = emitter.bytes.len();
                if emitter.step(&stage.steps[pc]).is_none() || emitter.bytes.len() >= MAX_BYTES {
                    emitter.bytes.truncate(mark);
                    break;
                }
                pc += 1;
            }
            if pc - start >= MIN_BLOCK {
                emitter.bytes.push(0xc3); // ret
                entries[start] = Block { offset: offset as u32, steps: (pc - start) as u16 };
            } else {
                emitter.bytes.truncate(offset);
            }
            if pc == start { pc += 1; }
        }
        if emitter.bytes.is_empty() { return None; }
        let code = Executable::new(&emitter.bytes)?;
        #[cfg(target_os = "none")]
        sex_pdx::serial_record!("[web.gl.native.compiled] blocks={} steps={} bytes={}",
            entries.iter().filter(|b| b.steps != 0).count(),
            entries.iter().map(|b| u32::from(b.steps)).sum::<u32>(), emitter.bytes.len());
        Some(Self { code, entries, rows: rows.map(|n| n as usize) })
    }

    #[inline]
    pub(super) fn run(&self, pc: u32, end: u32, regs: &mut [Row], private: &mut [Row], uniforms: &[u32]) -> Option<usize> {
        let block = self.entries[pc as usize];
        if block.steps == 0 || u32::from(block.steps) > end - pc
            || regs.len() < self.rows[0] || private.len() < self.rows[1] || uniforms.len() < self.rows[2] { return None; }
        // All entries were emitted by this compiler and end in ret. Every displacement
        // fits the corresponding checked slice. The immutable code stays live here.
        let function = unsafe { self.code.entry(block.offset as usize) };
        unsafe { function(regs.as_mut_ptr(), private.as_mut_ptr(), uniforms.as_ptr()); }
        #[cfg(target_os = "none")]
        {
            use core::sync::atomic::{AtomicBool, Ordering};
            static REPORTED: AtomicBool = AtomicBool::new(false);
            if !REPORTED.load(Ordering::Relaxed) && !REPORTED.swap(true, Ordering::Relaxed) {
                sex_pdx::serial_record!("[web.gl.native.executed] steps={} lanes={}", block.steps, super::WIDE);
            }
        }
        Some(usize::from(block.steps))
    }
}

type Function = unsafe extern "sysv64" fn(*mut Row, *mut Row, *const u32);

#[cfg(target_os = "none")]
struct Executable(sex_app::code::CodeBuf);
#[cfg(target_os = "none")]
impl Executable {
    fn new(bytes: &[u8]) -> Option<Self> {
        let mut buf = sex_app::code::CodeBuf::new(bytes.len()).ok()?;
        buf.load(bytes).ok()?;
        Some(Self(buf))
    }
    unsafe fn entry(&self, offset: usize) -> Function { self.0.entry(offset) }
}

// The Linux differential tests use the same code and ABI as the guest.
#[cfg(target_os = "linux")]
struct Executable { base: *mut libc::c_void, len: usize }
#[cfg(target_os = "linux")]
impl Executable {
    fn new(bytes: &[u8]) -> Option<Self> {
        unsafe {
            let base = libc::mmap(core::ptr::null_mut(), bytes.len(), libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0);
            if base == libc::MAP_FAILED { return None; }
            let mapping = Self { base, len: bytes.len() };
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), base.cast(), bytes.len());
            if libc::mprotect(base, bytes.len(), libc::PROT_READ | libc::PROT_EXEC) != 0 { return None; }
            Some(mapping)
        }
    }
    unsafe fn entry(&self, offset: usize) -> Function { core::mem::transmute(self.base.cast::<u8>().add(offset)) }
}
#[cfg(target_os = "linux")]
impl Drop for Executable {
    fn drop(&mut self) { unsafe { libc::munmap(self.base, self.len); } }
}

#[derive(Clone, Copy, PartialEq)]
enum Space { Reg, Private, Uniform }

struct Emitter {
    bytes: Vec<u8>,
    rows: [u32; 3],
}

impl Emitter {
    // SysV passes the three bases in rdi, rsi and rdx. Use MOVUPS for both
    // 16-byte halves: Vec<Row> guarantees four-byte alignment only.
    fn operand(&mut self, space: Space, row: u32, half: u32, xmm: u8, store: bool) -> Option<()> {
        let (base, stride) = match space { Space::Reg => (7, 32), Space::Private => (6, 32), Space::Uniform => (2, 4) };
        if row >= self.rows[space as usize] || (space == Space::Uniform && store) { return None; }
        let mut displacement = row.checked_mul(stride)?;
        if space == Space::Uniform {
            self.bytes.push(0xf3); // MOVSS followed by SHUFPS to broadcast
        } else {
            displacement = displacement.checked_add(half * 16)?;
        }
        let disp = i32::try_from(displacement).ok()?;
        self.bytes.extend_from_slice(&[0x0f, if store { 0x11 } else { 0x10 }, 0x80 | (xmm << 3) | base]);
        self.bytes.extend_from_slice(&disp.to_le_bytes());
        if space == Space::Uniform {
            self.bytes.extend_from_slice(&[0x0f, 0xc6, 0xc0 | (xmm << 3) | xmm, 0]);
        }
        Some(())
    }

    fn transfer(&mut self, source: Space, src: u32, target: Space, dst: u32, count: u32) -> Option<()> {
        if count > MAX_ROWS_PER_OP { return None; }
        // Op::Copy is memmove, including an overlapping destination.
        let backward = source == target && dst > src && dst - src < count;
        for i in 0..count {
            let k = if backward { count - 1 - i } else { i };
            for h in 0..2 {
                self.operand(source, src.checked_add(k)?, h, 0, false)?;
                self.operand(target, dst.checked_add(k)?, h, 0, true)?;
            }
        }
        Some(())
    }

    fn step(&mut self, step: &Step) -> Option<()> {
        use Space::{Private, Reg, Uniform};
        match *step {
            Step::StoreAt { off, val, n } | Step::ToMem { off, src: val, n } => self.transfer(Reg, val, Private, off, n),
            Step::Op(Op::LoadAt { dst, space: SPACE_PRIVATE, off, n }) => self.transfer(Private, off, Reg, dst, n),
            Step::Op(Op::LoadAt { dst, space: SPACE_UNIFORM, off, n }) => self.transfer(Uniform, off, Reg, dst, n),
            Step::Op(Op::Copy { dst, src, n }) => self.transfer(Reg, src, Reg, dst, n),
            Step::Zero { off, n } if n <= MAX_ROWS_PER_OP => {
                self.bytes.extend_from_slice(&[0x0f, 0x57, 0xc0]); // xorps xmm0, xmm0
                for j in 0..n { for h in 0..2 { self.operand(Private, off.checked_add(j)?, h, 0, true)?; } }
                Some(())
            }
            Step::Op(Op::Splat { dst, src, n }) if n <= 4 => {
                for h in 0..2 {
                    self.operand(Reg, src, h, 0, false)?;
                    for j in 0..n { self.operand(Reg, dst.checked_add(j)?, h, 0, true)?; }
                }
                Some(())
            }
            Step::Op(Op::Swizzle { dst, src, pat, n }) if n <= 4 => {
                for h in 0..2 {
                    for j in 0..n { self.operand(Reg, src.checked_add(pat[j as usize] as u32)?, h, j as u8, false)?; }
                    for j in 0..n { self.operand(Reg, dst.checked_add(j)?, h, j as u8, true)?; }
                }
                Some(())
            }
            Step::Op(Op::FBin { op, dst, a, b, n, sa, sb }) if n <= 4 => {
                let opcode = match op { B::Add => 0x58, B::Subtract => 0x5c, B::Multiply => 0x59, B::Divide => 0x5e, _ => return None };
                for j in 0..n {
                    let left = a.checked_add(if sa { 0 } else { j })?;
                    let right = b.checked_add(if sb { 0 } else { j })?;
                    for h in 0..2 {
                        self.operand(Reg, left, h, 0, false)?;
                        self.operand(Reg, right, h, 1, false)?;
                        self.bytes.extend_from_slice(&[0x0f, opcode, 0xc1]); // xmm0 op xmm1
                        self.operand(Reg, dst.checked_add(j)?, h, 0, true)?;
                    }
                }
                Some(())
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::NoTextures;
    use crate::program::Program;

    #[test]
    fn compiled_fragments_match_divergent_and_partial_batches() {
        let shader = r#"
            @vertex fn vs() -> @builtin(position) vec4f { return vec4f(0,0,0,1); }
            @fragment fn fs(@location(0) v: vec4f) -> @location(0) vec4f {
                var a = v * 1.5 + v.wzyx;
                if v.x > 0.0 { a = a * a + v.yzwx; }
                return (a + v) * (a - v) / 1.5;
            }"#;
        let mut stage = Program::from_wgsl(shader, "vs", shader, "fs").unwrap().fs;
        let mut code = stage.native.take();
        assert!(code.is_some());
        for count in [8, 5, 1] {
            let run = |s: &StageCode| {
                let mut m = s.wide_machine();
                let mask = s.run_wide(&mut m, count, &[], &NoTextures, &mut |i, _, out| {
                    for (j, v) in out.iter_mut().enumerate() { *v = ((i as f32 - 3.0) * (j + 1) as f32).to_bits(); }
                });
                let values: Vec<_> = (0..count).map(|i| [0,1,2,3].map(|k| m.out(i,k))).collect();
                (mask, values, m.native_counts())
            };
            let (mask, expected, _) = run(&stage);
            stage.native = code.take();
            let (actual_mask, actual, (blocks, _)) = run(&stage);
            assert_eq!((actual_mask, actual), (mask, expected));
            assert!(blocks > 0);
            code = stage.native.take();
        }
    }

    #[test]
    fn invalid_operands_never_form_a_block() {
        let mut e = Emitter { bytes: Vec::new(), rows: [4, 2, 1] };
        assert!(e.operand(Space::Reg, 4, 0, 0, false).is_none());
        assert!(e.operand(Space::Uniform, 0, 0, 0, true).is_none());
        assert!(e.step(&Step::Zero { off: u32::MAX, n: 1 }).is_none());
        assert!(e.step(&Step::Jump(0)).is_none());
    }
}
