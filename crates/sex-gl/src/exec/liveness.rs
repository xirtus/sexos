// SPDX-License-Identifier: GPL-3.0-only
//! Remove writes that cannot reach any observable shader output. Registers and
//! private memory use one bit per lane. Branch successors are joined before
//! walking a block backwards; a dynamic load conservatively reads all locals.
use super::*;

#[derive(Clone)]
struct Live(Vec<u64>);

impl Live {
    fn empty(lanes: u32) -> Self { Self(vec![0; lanes.div_ceil(64) as usize]) }

    // Smallest contiguous subrange containing the live lanes, relative to start.
    fn span(&self, start: u32, n: u32) -> Option<(u32,u32)> {
        let end = start + n;
        let mut first = end;
        let mut last = start;
        let mut at = start;
        while at < end {
            let shift = at % 64;
            let width = (end - at).min(64 - shift);
            let bits = (self.0[(at / 64) as usize] >> shift) & (u64::MAX >> (64 - width));
            if bits != 0 {
                first = first.min(at + bits.trailing_zeros());
                last = at + 64 - bits.leading_zeros();
            }
            at += width;
        }
        if first < last { Some((first - start, last - first)) } else { None }
    }

    fn range(&mut self, start: u32, count: u32, set: bool) -> bool {
        let end = start + count;
        let mut at = start;
        let mut was_live = false;
        while at < end {
            let bit = at % 64;
            let width = (end - at).min(64 - bit);
            let mask = (u64::MAX >> (64 - width)) << bit;
            let word = &mut self.0[(at / 64) as usize];
            was_live |= *word & mask != 0;
            if set { *word |= mask; } else { *word &= !mask; }
            at += width;
        }
        was_live
    }
    fn read(&mut self, start: u32, n: u32) { self.range(start, n, true); }
    fn write(&mut self, start: u32, n: u32) -> bool { self.range(start, n, false) }
    fn union(&mut self, rhs: &Live) -> bool {
        let mut changed = false;
        for (a, b) in self.0.iter_mut().zip(&rhs.0) {
            changed |= *b & !*a != 0;
            *a |= *b;
        }
        changed
    }
}

fn op_transfer(op: &Op, live: &mut Live, mem: u32, private: u32) -> bool {
    use Op::*;
    let Some((dst, written)) = op.destination() else { live.0.fill(!0); return true; };
    // Out-of-bounds private loads leave the previous destination value intact.
    if matches!(op, Load { .. }) {
        if live.span(dst, written).is_none() { return false; }
    } else if !live.write(dst, written) { return false; }
    let size = |scalar, lanes| if scalar { 1 } else { lanes };
    match *op {
        Generic | Ptr { .. } => {}
        Copy { src, n, .. } | Deriv { src, n, .. } => live.read(src,n),
        Splat { src, .. } => live.read(src,1),
        Swizzle { src, pat, n, .. } => for &i in &pat[..n as usize] { live.read(src + i as u32,1); },
        Compose { ref parts, .. } => for &(src,n) in parts.iter() { live.read(src,n); },
        Load { ptr, .. } => { live.read(ptr,2); live.read(mem,private); }
        LoadAt { space: SPACE_PRIVATE, off, n, .. } => live.read(mem+off,n),
        LoadAt { .. } => {}
        Field { base, ptr: true, .. } => live.read(base,2),
        Field { base, off, n, base_lanes, .. } => if off + n <= base_lanes { live.read(base+off,n); },
        FBin { a,b,n,sa,sb,.. } | Bin { a,b,n,sa,sb,.. } => {
            live.read(a,size(sa,n)); live.read(b,size(sb,n));
        }
        FMatVec { m,v,rows,cols,.. } => { live.read(m,rows*cols); live.read(v,cols); }
        Dot { a,b,n,.. } => { live.read(a,n); live.read(b,n); }
        FMin { a,b,n,sb,.. } | FMax { a,b,n,sb,.. } => { live.read(a,n); live.read(b,size(sb,n)); }
        Normalize { a,n,.. } | Un { a,n,.. } | Conv { a,n,.. } => live.read(a,n),
        Clamp { a,lo,hi,n,s,.. } => { live.read(a,n); live.read(lo,size(s,n)); live.read(hi,size(s,n)); }
        Mix { a,b,t,n,st,.. } => { live.read(a,n); live.read(b,n); live.read(t,size(st,n)); }
        Sample { image,coord,cn,array,lod,dref,.. } => {
            live.read(image,1); live.read(coord,cn);
            for src in [array,lod,dref].into_iter().flatten() { live.read(src,1); }
        }
        FMath { a,b,c,n,sa,sb,sc,.. } => {
            live.read(a,size(sa,n)); live.read(b,size(sb,n)); live.read(c,size(sc,n));
        }
        Select { cond,a,r,n,sc,.. } => { live.read(cond,size(sc,n)); live.read(a,n); live.read(r,n); }
    }
    true
}

// A fixed uniform load checks the bounds of its entire original range. Only
// private loads are guaranteed in bounds regardless of the caller's uniform slice.
fn narrow(step: &Step, live: &Live, mem: u32) -> Option<Step> {
    let (dst, n) = match *step {
        Step::Op(Op::Copy { dst, src, n }) if dst + n <= src || src + n <= dst => (dst,n),
        Step::Op(Op::LoadAt { dst, space: SPACE_PRIVATE, n, .. }) => (dst,n),
        Step::ToMem { off,n,.. } | Step::StoreAt { off,n,.. } | Step::Zero { off,n } => (mem+off,n),
        _ => return None,
    };
    if n < 2 { return None; }
    let (skip, count) = live.span(dst,n)?;
    if count == n { return None; }
    Some(match *step {
        Step::Op(Op::Copy { dst,src,.. }) => Step::Op(Op::Copy { dst: dst+skip, src: src+skip, n:count }),
        Step::Op(Op::LoadAt {dst,space,off,..}) => Step::Op(Op::LoadAt {dst:dst+skip, space, off:off+skip, n:count}),
        Step::StoreAt {off,val,..} => Step::StoreAt {off:off+skip, val:val+skip, n:count},
        Step::ToMem {off,src,..} => Step::ToMem {off:off+skip, src:src+skip, n:count},
        Step::Zero {off,..} => Step::Zero {off:off+skip,n:count},
        _ => unreachable!(),
    })
}

fn transfer(step: &Step, live: &mut Live, stage: &StageCode) -> bool {
    let mem = stage.regs_len;
    match *step {
        Step::Op(ref op) => op_transfer(op,live,mem,stage.private_len),
        Step::Zero { off,n } => live.write(mem+off,n),
        Step::StoreAt { off,val,n } | Step::ToMem { off,src:val,n } => {
            if !live.write(mem+off,n) { return false; }
            live.read(val,n); true
        }
        Step::Store { ptr,val,n } => { live.read(ptr,2); live.read(val,n); true }
        Step::Eval { code,h } => {
            let (c,_) = stage.code(code as usize);
            if !live.write(c.slot[h.index()],c.ty[h.index()].lanes) { return false; }
            for &(src,n) in c.uses[h.index()].iter() { live.read(src,n); }
            // The scalar fallback may dereference a pointer computed at runtime.
            live.read(mem,stage.private_len); true
        }
        Step::JumpIfZero { cond,.. } | Step::JumpIfNonZero { cond,.. } |
        Step::JumpIfEq { sel:cond,.. } => { live.read(cond,1); true }
        Step::Nop => false,
        _ => true,
    }
}

fn target(step: &Step) -> Option<usize> {
    match *step {
        Step::Jump(to) | Step::JumpIfZero { to,.. } | Step::JumpIfNonZero { to,.. } |
        Step::JumpIfEq { to,.. } | Step::LoopBack { to,.. } => Some(to as usize),
        _ => None,
    }
}

pub(super) fn eliminate(stage: &mut StageCode) {
    let steps = &stage.steps;
    if steps.is_empty() { return; }
    let mut starts = vec![0, steps.len()];
    for (i,step) in steps.iter().enumerate() {
        if let Some(to) = target(step) { starts.extend([i+1,to]); }
        if matches!(step,Step::Kill) { starts.push(i+1); }
    }
    starts.sort_unstable(); starts.dedup();
    let lanes = stage.regs_len + stage.private_len;
    // Control the memory and work of the optional optimization for large web shaders.
    if starts.len().saturating_mul(lanes.div_ceil(64) as usize) > 512 * 1024 { return; }
    let blocks = starts.len()-1;
    let mut entry = vec![Live::empty(lanes); blocks+1];
    // Machines are reused. A successful dynamic load can supply the old value
    // seen by an out-of-bounds load in a later invocation, including after discard.
    let mut retained = Live::empty(lanes);
    for step in steps {
        if let Step::Op(Op::Load { dst, n, .. }) = *step { retained.read(dst,n); }
    }
    entry[blocks].union(&retained);
    entry[blocks].read(stage.entry.ret_off,stage.out_lanes);
    let mut edges = Vec::with_capacity(blocks);
    for (b,range) in starts.windows(2).enumerate() {
        let last = &steps[range[1]-1];
        let fall = (!matches!(last,Step::Jump(_) | Step::Kill)).then_some(b+1);
        edges.push([fall,target(last).map(|i| starts.binary_search(&i).unwrap())]);
    }
    let mut dead = vec![false; steps.len()];
    let mut live = Live::empty(lanes);
    let mut rewrites = Vec::new();
    for _ in 0..32 {
        rewrites.clear();
        let mut changed = false;
        for b in (0..blocks).rev() {
            if matches!(steps[starts[b+1]-1], Step::Kill) { live.0.copy_from_slice(&retained.0); }
            else { live.0.fill(0); }
            for &succ in edges[b].iter().flatten() { live.union(&entry[succ]); }
            for i in (starts[b]..starts[b+1]).rev() {
                if let Some(shorter) = narrow(&steps[i], &live, stage.regs_len) {
                    dead[i] = !transfer(&shorter, &mut live, stage);
                    rewrites.push((i,shorter));
                } else {
                    dead[i] = !transfer(&steps[i], &mut live, stage);
                }
            }
            changed |= entry[b].union(&live);
        }
        if !changed {
            for (i,step) in rewrites { stage.steps[i] = step; }
            for (step,discard) in stage.steps.iter_mut().zip(dead) {
                if discard { *step = Step::Nop; }
            }
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{glsl::Stage, program::{Program, Shader}};

    #[test]
    fn bounds_checks_and_discard_preserve_the_previous_dynamic_load() {
        let vs = Shader::compile(Stage::Vertex, "void main(){gl_Position=vec4(0.0);}");
        let fs = Shader::compile(Stage::Fragment, "void main(){gl_FragColor=vec4(1.0);}");
        let mut stage = Program::link(&vs,&fs,&Default::default()).unwrap().fs;
        let condition = stage.regs_len;
        let pointer = condition + 1;
        let value = pointer + 2;
        let source = value + 2;
        stage.regs_len = source + 2;
        stage.consts.resize(stage.regs_len as usize, 0);
        stage.consts[source as usize + 1] = 42;
        stage.private_len = 2;
        stage.private_init.clear();
        stage.out_lanes = 1;
        stage.steps = vec![
            Step::JumpIfZero { cond:condition, to:4 },
            Step::StoreAt { off:0, val:source, n:2 },
            Step::Op(Op::Load { dst:value, ptr:pointer, n:2 }),
            Step::Kill,
            Step::Op(Op::Load { dst:value, ptr:pointer, n:2 }),
            Step::Op(Op::Copy { dst:stage.entry.ret_off, src:value+1, n:1 }),
        ];
        fn run(s: &StageCode, condition:u32, pointer:u32) -> (u32,u32) {
            let mut scalar = s.machine();
            let mut wide = s.wide_machine();
            for &(cond,off) in &[(1,0), (0,2)] {
                scalar.regs[condition as usize] = cond;
                scalar.regs[pointer as usize] = SPACE_PRIVATE;
                scalar.regs[pointer as usize+1] = off;
                wide.reg(condition).fill(cond);
                wide.reg(pointer).fill(SPACE_PRIVATE);
                wide.reg(pointer+1).fill(off);
                assert_eq!(s.exec(&mut scalar,&[],&NoTextures), cond == 0);
                assert_eq!(s.run_rows(&mut wide,3,&[],&NoTextures), if cond == 0 { 7 } else { 0 });
            }
            (scalar.regs[s.entry.ret_off as usize],wide.out(2,0))
        }
        let reference = run(&stage,condition,pointer);
        assert_eq!(reference,(42,42));
        eliminate(&mut stage);
        assert_eq!(run(&stage,condition,pointer),reference);
    }

    #[test]
    fn narrow_only_definitely_in_bounds_transfers() {
        let mut live = Live::empty(192);
        live.read(63,2);
        let slice = narrow(&Step::Op(Op::LoadAt {dst:60,space:SPACE_PRIVATE,off:4,n:16}),&live,96);
        assert!(matches!(slice,Some(Step::Op(Op::LoadAt {dst:63,off:7,n:2,..}))));
        assert!(narrow(&Step::Op(Op::LoadAt {dst:60,space:SPACE_UNIFORM,off:4,n:16}),&live,96).is_none());
        assert!(narrow(&Step::Op(Op::Copy {dst:60,src:61,n:16}),&live,96).is_none());
    }
}
