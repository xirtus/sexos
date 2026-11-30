// SPDX-License-Identifier: GPL-3.0-only
//! Forward copies and private loads inside a straight-line block. Inlined calls
//! can reuse a register, so every reference is valid only until its source changes.
use super::*;

#[derive(Clone, Copy, Default)]
struct Reference {
    slot: u32,
    at: u32,
}

struct Copies {
    registers: Vec<Reference>,
    memory: Vec<Reference>,
    written: Vec<u32>,
    block: u32,
    memory_barrier: u32,
}

impl Copies {
    fn resolve(&self, refs: &[Reference], start: u32, n: u32, since: u32) -> Option<u32> {
        let range = refs.get(start as usize..start.checked_add(n)? as usize)?;
        let first = range.first()?.slot;
        for (i, r) in range.iter().enumerate() {
            if r.at < since || r.slot != first + i as u32 || self.written[r.slot as usize] > r.at {
                return None;
            }
        }
        Some(first)
    }

    fn source(&self, slot: &mut u32, n: u32) {
        if let Some(s) = self.resolve(&self.registers, *slot, n, self.block) {
            *slot = s;
        }
    }

    // Rewrite only complete, contiguous operands. A split aggregate continues to
    // use its materialized copy.
    fn operands(&self, op: &mut Op) {
        use Op::*;
        let arg = |s: &mut u32, n| self.source(s, n);
        let size = |broadcast: bool, n| if broadcast { 1 } else { n };
        match op {
            Generic => {}
            Copy { src, n, .. } => {
                arg(src, *n);
            }
            Splat { src, .. } => {
                arg(src, 1);
            }
            Swizzle { src, pat, n, .. } => {
                let used = pat[..*n as usize].iter().copied().max().unwrap_or(0) as u32 + 1;
                arg(src, used);
            }
            Compose { parts, .. } => {
                for (s, n) in parts.iter_mut() {
                    arg(s, *n);
                }
            }
            Ptr { .. } => {}
            Load { ptr, .. } => {
                arg(ptr, 2);
            }
            LoadAt { .. } => {}
            Field { base, off, n, ptr, base_lanes, .. } => {
                if *ptr {
                    arg(base, 2);
                } else if *off + *n <= *base_lanes {
                    arg(base, *base_lanes);
                }
            }
            FBin { a, b, n, sa, sb, .. } | Bin { a, b, n, sa, sb, .. } => {
                arg(a, size(*sa, *n));
                arg(b, size(*sb, *n));
            }
            FMatVec { m, v, rows, cols, .. } => {
                arg(m, *rows * *cols);
                arg(v, *cols);
            }
            Dot { a, b, n, .. } => {
                arg(a, *n);
                arg(b, *n);
            }
            Normalize { a, n, .. } | Un { a, n, .. } | Conv { a, n, .. } => {
                arg(a, *n);
            }
            FMax { a, b, n, sb, .. } | FMin { a, b, n, sb, .. } => {
                arg(a, *n);
                arg(b, size(*sb, *n));
            }
            Clamp { a, lo, hi, n, s, .. } => {
                arg(a, *n);
                arg(lo, size(*s, *n));
                arg(hi, size(*s, *n));
            }
            Mix { a, b, t, n, st, .. } => {
                arg(a, *n);
                arg(b, *n);
                arg(t, size(*st, *n));
            }
            FMath { a, b, c, n, sa, sb, sc, .. } => {
                arg(a, size(*sa, *n));
                arg(b, size(*sb, *n));
                arg(c, size(*sc, *n));
            }
            Select { cond, a, r, n, sc, .. } => {
                arg(cond, size(*sc, *n));
                arg(a, *n);
                arg(r, *n);
            }
            Deriv { src, n, .. } => {
                arg(src, *n);
            }
            Sample { image, coord, cn, array, lod, dref, .. } => {
                arg(image, 1);
                arg(coord, *cn);
                for s in [array, lod, dref].into_iter().flatten() {
                    arg(s, 1);
                }
            }
        }
    }
}

pub(super) fn propagate(stage: &mut StageCode) {
    let mut starts = vec![false; stage.steps.len() + 1];
    for (i, step) in stage.steps.iter().enumerate() {
        match *step {
            Step::Jump(to)
            | Step::JumpIfZero { to, .. }
            | Step::JumpIfNonZero { to, .. }
            | Step::JumpIfEq { to, .. }
            | Step::LoopBack { to, .. } => {
                starts[to as usize] = true;
                starts[i + 1] = true;
            }
            // A generic evaluator reads the original register slots.
            Step::Eval { .. } | Step::Kill => starts[i + 1] = true,
            _ => {}
        }
    }
    let mut c = Copies {
        registers: vec![Reference::default(); stage.regs_len as usize],
        written: vec![0; stage.regs_len as usize],
        memory: vec![Reference::default(); stage.private_len as usize],
        block: 1,
        memory_barrier: 1,
    };
    for (i, step) in stage.steps.iter_mut().enumerate() {
        let at = i as u32 + 1;
        if starts[i] {
            c.block = at;
        }
        match step {
            Step::Op(op) => {
                let Some((dst, n)) = op.destination() else { continue };
                let range = dst as usize..(dst + n) as usize;
                // An instruction may write its destination component by component.
                // Invalidate it first so a forwarded input can never overlap it.
                c.written[range.clone()].fill(at);
                if let Op::LoadAt { space: SPACE_PRIVATE, off, .. } = *op {
                    if let Some(src) = c.resolve(&c.memory, off, n, c.block.max(c.memory_barrier)) {
                        *op = Op::Copy { dst, src, n };
                    }
                }
                c.operands(op);
                let entries = &mut c.registers[range];
                match *op {
                    Op::Copy { src, .. } if src + n <= dst || dst + n <= src => {
                        for (k, r) in entries.iter_mut().enumerate() {
                            *r = Reference { slot: src + k as u32, at };
                        }
                    }
                    _ => entries.fill(Reference::default()),
                }
            }
            Step::StoreAt { off, val: src, n } | Step::ToMem { off, src, n } => {
                c.source(src, *n);
                for (j, r) in c.memory[*off as usize..(*off + *n) as usize].iter_mut().enumerate() {
                    *r = Reference { slot: *src + j as u32, at };
                }
            }
            Step::Zero { off, n } => c.memory[*off as usize..(*off + *n) as usize].fill(Reference::default()),
            Step::Store { ptr, val, n } => {
                c.source(ptr, 2);
                c.source(val, *n);
                c.memory_barrier = at;
            }
            Step::JumpIfZero { cond, .. } | Step::JumpIfNonZero { cond, .. } => c.source(cond, 1),
            Step::JumpIfEq { sel, .. } => c.source(sel, 1),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        glsl::Stage,
        program::{Program, Shader},
    };

    #[test]
    fn copies_survive_reused_call_slots_dynamic_stores_and_lane_joins() {
        let vs = Shader::compile(
            Stage::Vertex,
            "attribute float inputX; varying float x; void main(){x=inputX; gl_Position=vec4(0.0);}",
        );
        let fs = Shader::compile(
            Stage::Fragment,
            "
            precision highp float;
            varying float x;
            vec2 pair(float v) { return vec2(v + 1.0, v * 2.0); }
            void main() {
                vec2 first = pair(x);
                vec2 second = pair(x + 4.0);
                vec2 slots[2];
                slots[0] = first;
                slots[1] = second;
                int pick = int(x) - 2 * (int(x) / 2);
                slots[pick] = first.yx;
                if (x > 3.0) slots[1].x += x;
                gl_FragColor = vec4(slots[0], slots[1]);
            }",
        );
        let program = Program::link(&vs, &fs, &Default::default()).unwrap();
        let stage = &program.fs;
        let mut scalar = stage.machine();
        let mut wide = stage.wide_machine();
        let count = 7;
        let live = stage.run_wide(&mut wide, count, &[], &NoTextures, &mut |l, io, value| {
            if matches!(io, Io::Location(_)) {
                value[0] = (l as f32).to_bits();
            }
        });
        assert_eq!(live, (1 << count) - 1);
        let (out, _) = program.color.unwrap();
        for lane in 0..count {
            let x = lane as f32;
            let mut expected =
                if lane % 2 == 0 { [x * 2., x + 1., x + 5., (x + 4.) * 2.] } else { [x + 1., x * 2., x * 2., x + 1.] };
            if x > 3. {
                expected[2] += x;
            }
            assert!(stage.run(&mut scalar, &[], &NoTextures, &mut |io, value| {
                if matches!(io, Io::Location(_)) {
                    value[0] = x.to_bits();
                }
            }));
            for (i, want) in expected.iter().enumerate() {
                assert_eq!(f32::from_bits(wide.out(lane, out + i as u32)), *want);
                assert_eq!(f32::from_bits(scalar.out[out as usize + i]), *want);
            }
        }
    }
}
