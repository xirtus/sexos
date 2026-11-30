// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Scheduling control bits for sm_86: how long each instruction stalls the warp, and
//! which scoreboards guard results that arrive late.
//!
//! Ampere does not interlock fixed-latency results: the compiler must stall the warp
//! until a result is ready. Memory, MUFU, S2R and shuffles have variable latency and
//! signal a scoreboard instead; a consumer waits on it. [`schedule`] sets both from a
//! latency table calibrated on ptxas 13.5 output for the same instructions. [`verify`]
//! walks every control-flow path and proves no instruction reads or overwrites a
//! register before it may. Every kernel Bobbin compiles passes it in the tests.
//!
//! Instructions are not reordered yet (V3 step 2).

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::sm86::{Ctl, Instr, Op, OpR, PT, RZ};

/// Cycles until a fixed-latency result may be read (ptxas 13.5 on sm_86: FP32 4,
/// integer and moves 5 to be safe where ptxas uses 4 or 5, IMAD.WIDE 6).
pub fn latency(op: &Op) -> u8 {
    match op {
        OpR::Fadd { .. } | OpR::Fmul { .. } | OpR::Ffma { .. } | OpR::Fmnmx { .. } => 4,
        // HADD2.F32: ptxas leaves 6 cycles before the first use.
        OpR::ImadWide { .. } | OpR::ImadWideCb { .. } | OpR::ImadHi { .. } | OpR::Hadd2F32 { .. } => 6,
        _ => 5,
    }
}

/// Cycles from ISETP/FSETP to any use of the predicate (ptxas always waits 13).
pub const PRED_LATENCY: u8 = 13;

/// Scoreboards for results (write) and for sources that a late-issuing op still has
/// to read (read): kept apart so a WAR wait never waits for a load's data.
const WR_SBS: [u8; 4] = [0, 1, 2, 3];
const RD_SBS: [u8; 2] = [4, 5];
const ALL_SBS: u8 = 0x3f;

fn is_control(op: &Op) -> bool {
    matches!(op, OpR::Bra { .. } | OpR::Exit | OpR::Bsync { .. } | OpR::BarSync)
}

/// The fewest cycles an instruction holds the issue slot (ptxas: branches, EXIT, BSYNC
/// and BAR 5; ops that set a scoreboard 2, so the next instruction may wait on it).
fn min_stall(op: &Op) -> u8 {
    if is_control(op) {
        5
    } else if op.variable_latency() {
        2
    } else {
        1
    }
}

struct Uses {
    reads: Vec<u8>,
    writes: Vec<u8>,
    pred_reads: Vec<u8>,
    pred_writes: Vec<u8>,
}

fn uses(i: &Instr) -> Uses {
    let mut u = Uses { reads: Vec::new(), writes: Vec::new(), pred_reads: Vec::new(), pred_writes: Vec::new() };
    i.op.regs(&mut |r, def, w| {
        if r == RZ {
            return;
        }
        for k in 0..w {
            if def { u.writes.push(r + k) } else { u.reads.push(r + k) }
        }
    });
    if i.pred != PT {
        u.pred_reads.push(i.pred);
    }
    match i.op {
        OpR::Isetp { p, acc, .. } => {
            if acc != PT {
                u.pred_reads.push(acc);
            }
            if p != PT {
                u.pred_writes.push(p);
            }
        }
        OpR::Fsetp { p, .. } if p != PT => u.pred_writes.push(p),
        _ => {}
    }
    u
}

/// Instruction indices that a branch can reach.
fn labels(code: &[Instr]) -> BTreeSet<usize> {
    let mut s = BTreeSet::new();
    for (n, i) in code.iter().enumerate() {
        if let OpR::Bra { rel } = i.op {
            s.insert((n as i64 + 1 + rel / 16) as usize);
        }
    }
    s
}

fn yield_for(stall: u8, op: &Op) -> bool {
    // ptxas sets the yield bit on short stalls and control flow; nvdisasm refuses it
    // with stall 0 or 15.
    (1..=4).contains(&stall) || (is_control(op) && stall < 15)
}

/// Sets every instruction's control bits. Branch offsets must already be final.
pub fn schedule(mut code: Vec<Instr>) -> Vec<Instr> {
    let n = code.len();
    let targets = labels(&code);
    // Absolute cycle at which each register / predicate may be read.
    let mut ready = [0u32; 256];
    let mut pready = [0u32; 8];
    // Scoreboards still pending on each register: its result (write) or a read of it.
    let mut pend_w = [0u8; 256];
    let mut pend_r = [0u8; 256];
    let (mut wr_next, mut rd_next) = (0usize, 0usize);
    let mut t = 0u32;
    for j in 0..n {
        let u = uses(&code[j]);
        let lat = latency(&code[j].op) as u32;
        let var = code[j].op.variable_latency();
        let mut need = if j == 0 { 0 } else { t + min_stall(&code[j - 1].op) as u32 };
        let mut wait = 0u8;
        let max_ready = ready.iter().chain(pready.iter()).copied().max().unwrap_or(0);
        if targets.contains(&j) {
            // Arrivals from a branch: every result is ready and every scoreboard clear.
            need = need.max(max_ready);
            wait = ALL_SBS;
        }
        if j > 0 && matches!(code[j - 1].op, OpR::Bra { .. }) {
            // The branch's stall also covers whatever its target reads.
            need = need.max(max_ready);
        }
        for &r in &u.reads {
            need = need.max(ready[r as usize]);
            wait |= pend_w[r as usize];
        }
        for &r in &u.writes {
            let r = r as usize;
            // A later write must land after the earlier one.
            need = need.max(if var { ready[r] } else { (ready[r] + 1).saturating_sub(lat) });
            wait |= pend_w[r] | pend_r[r];
        }
        for &p in &u.pred_reads {
            need = need.max(pready[p as usize]);
        }
        if j > 0 {
            let st = (need - t).min(15) as u8;
            code[j - 1].ctl.stall = st;
            code[j - 1].ctl.yield_ = yield_for(st, &code[j - 1].op);
            t += st as u32;
        }
        // Waiting on a scoreboard waits for everything counted on it.
        if wait != 0 {
            for m in pend_w.iter_mut().chain(pend_r.iter_mut()) {
                *m &= !wait;
            }
        }
        let mut c = Ctl { stall: 0, yield_: false, wr: 7, rd: 7, wait, reuse: 0 };
        if var {
            if !u.writes.is_empty() {
                c.wr = WR_SBS[wr_next % WR_SBS.len()];
                wr_next += 1;
                for &r in &u.writes {
                    pend_w[r as usize] |= 1 << c.wr;
                    ready[r as usize] = t;
                }
            }
            if !u.reads.is_empty() {
                c.rd = RD_SBS[rd_next % RD_SBS.len()];
                rd_next += 1;
                for &r in &u.reads {
                    pend_r[r as usize] |= 1 << c.rd;
                }
            }
        } else {
            for &r in &u.writes {
                ready[r as usize] = t + lat;
            }
        }
        for &p in &u.pred_writes {
            pready[p as usize] = t + PRED_LATENCY as u32;
        }
        code[j].ctl = c;
    }
    if let Some(last) = code.last_mut() {
        last.ctl.stall = min_stall(&last.op);
        last.ctl.yield_ = yield_for(last.ctl.stall, &last.op);
    }
    code
}

/// What is outstanding on one path into an instruction.
#[derive(Clone, PartialEq, Eq)]
struct State {
    /// Cycles until each register / predicate is ready.
    rem: Vec<u8>,
    prem: [u8; 8],
    pend_w: Vec<u8>,
    pend_r: Vec<u8>,
}

impl State {
    fn join(&mut self, o: &State) -> bool {
        let before = self.clone();
        for k in 0..256 {
            self.rem[k] = self.rem[k].max(o.rem[k]);
            self.pend_w[k] |= o.pend_w[k];
            self.pend_r[k] |= o.pend_r[k];
        }
        for k in 0..8 {
            self.prem[k] = self.prem[k].max(o.prem[k]);
        }
        *self != before
    }
}

/// Proves the control bits safe on every path: no register or predicate read before
/// its latency or scoreboard allows, no write that could land before an earlier one or
/// clobber a source a late op has yet to read. Code after the final EXIT is padding.
pub fn verify(code: &[Instr]) -> Result<(), String> {
    let n = code.len();
    let empty = State { rem: vec![0; 256], prem: [0; 8], pend_w: vec![0; 256], pend_r: vec![0; 256] };
    let mut into: Vec<Option<State>> = vec![None; n];
    into[0] = Some(empty);
    let mut work: Vec<usize> = vec![0];
    while let Some(j) = work.pop() {
        let mut s = into[j].clone().unwrap();
        let i = &code[j];
        let u = uses(i);
        let c = i.ctl;
        let at = |what: &str| format!("{j:#06x}: {what} ({:?})", i.op);
        for m in s.pend_w.iter_mut().chain(s.pend_r.iter_mut()) {
            *m &= !c.wait;
        }
        for &r in &u.reads {
            if s.rem[r as usize] > 0 {
                return Err(at(&format!("reads R{r} {} cycles early", s.rem[r as usize])));
            }
            if s.pend_w[r as usize] != 0 {
                return Err(at(&format!("reads R{r} without waiting on its scoreboard")));
            }
        }
        for &p in &u.pred_reads {
            if s.prem[p as usize] > 0 {
                return Err(at(&format!("reads P{p} {} cycles early", s.prem[p as usize])));
            }
        }
        let var = i.op.variable_latency();
        let lat = latency(&i.op);
        for &r in &u.writes {
            let r = r as usize;
            if s.pend_w[r] != 0 || s.pend_r[r] != 0 {
                return Err(at(&format!("overwrites R{r} while a late op still owns it")));
            }
            if (var && s.rem[r] > 0) || (!var && s.rem[r] >= lat) {
                return Err(at(&format!("write to R{r} could land before the earlier one")));
            }
        }
        if var {
            if c.wr == 7 && !u.writes.is_empty() {
                return Err(at("late result without a write scoreboard"));
            }
            if c.stall < 2 {
                return Err(at("sets a scoreboard with stall < 2"));
            }
            for &r in &u.writes {
                s.pend_w[r as usize] |= 1 << c.wr;
                s.rem[r as usize] = 0;
            }
            if c.rd != 7 {
                for &r in &u.reads {
                    s.pend_r[r as usize] |= 1 << c.rd;
                }
            }
        } else {
            for &r in &u.writes {
                s.rem[r as usize] = lat;
            }
        }
        for &p in &u.pred_writes {
            s.prem[p as usize] = PRED_LATENCY;
        }
        for x in s.rem.iter_mut().chain(s.prem.iter_mut()) {
            *x = x.saturating_sub(c.stall);
        }
        let mut next = Vec::new();
        match i.op {
            OpR::Exit if i.pred == PT => {}
            OpR::Bra { rel } => {
                next.push((j as i64 + 1 + rel / 16) as usize);
                if i.pred != PT {
                    next.push(j + 1);
                }
            }
            _ => next.push(j + 1),
        }
        for k in next {
            if k >= n {
                return Err(at("falls off the end"));
            }
            match &mut into[k] {
                Some(old) => {
                    if old.join(&s) {
                        work.push(k);
                    }
                }
                slot => {
                    *slot = Some(s.clone());
                    work.push(k);
                }
            }
        }
    }
    Ok(())
}

/// Expected cycles until a result can be used, for ordering only (the stalls and
/// scoreboards [`schedule`] sets are what make the code correct).
fn expected_latency<R: Copy>(op: &OpR<R>) -> u32 {
    match op {
        OpR::Ldg { .. } => 300,
        OpR::Lds { .. } | OpR::ShflBfly { .. } => 30,
        o if o.variable_latency() => 20,
        OpR::Fadd { .. } | OpR::Fmul { .. } | OpR::Ffma { .. } | OpR::Fmnmx { .. } => 4,
        // HADD2.F32: ptxas leaves 6 cycles before the first use.
        OpR::ImadWide { .. } | OpR::ImadWideCb { .. } | OpR::ImadHi { .. } | OpR::Hadd2F32 { .. } => 6,
        _ => 5,
    }
}

/// Instructions that stay where they are: control flow, convergence and barriers.
fn pinned(i: &Instr) -> bool {
    pinned_op(&i.op)
}

/// Control flow, convergence and barriers never move.
pub fn pinned_op<R>(op: &OpR<R>) -> bool {
    matches!(op, OpR::Bra { .. } | OpR::Exit | OpR::Bssy { .. } | OpR::Bsync { .. } | OpR::BarSync)
}

/// Global (0) or shared (1) memory, and whether the op writes it.
fn memory<R>(op: &OpR<R>) -> Option<(u8, bool)> {
    match op {
        OpR::Ldg { .. } => Some((0, false)),
        OpR::Stg { .. } => Some((0, true)),
        OpR::Lds { .. } => Some((1, false)),
        OpR::Sts { .. } => Some((1, true)),
        _ => None,
    }
}

/// List scheduling inside each basic block: instructions move earlier when their
/// inputs are ready, longest remaining path first, so independent work fills the
/// cycles a dependent chain would stall. Register, predicate and memory order is kept
/// (physical registers, after allocation). Block boundaries and branches stay put, so
/// branch offsets do not change.
pub fn reorder(code: Vec<Instr>) -> Vec<Instr> {
    let targets = labels(&code);
    let mut out = Vec::with_capacity(code.len());
    let mut start = 0;
    while start < code.len() {
        if pinned(&code[start]) {
            out.push(code[start]);
            start += 1;
            continue;
        }
        let mut end = start + 1;
        while end < code.len() && !pinned(&code[end]) && !targets.contains(&end) {
            end += 1;
        }
        out.extend(reorder_block(&code[start..end]));
        start = end;
    }
    out
}

fn reorder_block(b: &[Instr]) -> Vec<Instr> {
    let g: Vec<Node> = b
        .iter()
        .map(|i| {
            let u = uses(i);
            Node {
                reads: u.reads.iter().map(|&r| r as u64).collect(),
                writes: u.writes.iter().map(|&r| r as u64).collect(),
                pred_reads: u.pred_reads.iter().map(|&p| p as u64).collect(),
                pred_writes: u.pred_writes.iter().map(|&p| p as u64).collect(),
                predicated: i.pred != PT,
                mem: memory(&i.op),
                lat: expected_latency(&i.op),
            }
        })
        .collect();
    order(&g).into_iter().map(|i| b[i]).collect()
}

/// One instruction as the list scheduler sees it: registers and predicates by any
/// name (physical, or virtual before allocation).
pub struct Node {
    pub reads: Vec<u64>,
    pub writes: Vec<u64>,
    pub pred_reads: Vec<u64>,
    pub pred_writes: Vec<u64>,
    pub predicated: bool,
    pub mem: Option<(u8, bool)>,
    pub lat: u32,
}

impl Node {
    pub fn new<R: Copy>(op: &OpR<R>) -> Node {
        Node { reads: Vec::new(), writes: Vec::new(), pred_reads: Vec::new(), pred_writes: Vec::new(), predicated: false, mem: memory(op), lat: expected_latency(op) }
    }
}

/// The issue order for one basic block (a permutation of `0..g.len()`).
pub fn order(g: &[Node]) -> Vec<usize> {
    let n = g.len();
    if n < 2 {
        return (0..n).collect();
    }
    // succ[i]: (j, cycles j must wait after i issues).
    let mut succ: Vec<Vec<(usize, u32)>> = vec![Vec::new(); n];
    let mut preds = vec![0usize; n];
    let hit = |a: &[u64], b: &[u64]| a.iter().any(|x| b.contains(x));
    for j in 0..n {
        for i in 0..j {
            let (x, y) = (&g[i], &g[j]);
            let raw_r = hit(&y.reads, &x.writes);
            let raw_p = hit(&y.pred_reads, &x.pred_writes);
            let war = hit(&y.writes, &x.reads) || hit(&y.pred_writes, &x.pred_reads);
            let waw = hit(&y.writes, &x.writes) || hit(&y.pred_writes, &x.pred_writes);
            let mem = match (x.mem, y.mem) {
                (Some((si, wi)), Some((sj, wj))) => si == sj && (wi || wj),
                _ => false,
            };
            // A predicated write keeps the old value in other lanes: it reads it too.
            let partial = y.predicated && hit(&y.writes, &x.writes);
            if raw_r || raw_p || war || waw || mem || partial {
                let lat = if raw_p {
                    PRED_LATENCY as u32
                } else if raw_r || partial {
                    x.lat
                } else {
                    1
                };
                succ[i].push((j, lat));
                preds[j] += 1;
            }
        }
    }
    // Priority: the longest latency path from each instruction to the block's end.
    let mut height = vec![0u32; n];
    for i in (0..n).rev() {
        height[i] = succ[i].iter().map(|&(j, l)| l + height[j]).max().unwrap_or(0) + 1;
    }
    let mut earliest = vec![0u32; n];
    let mut done = vec![false; n];
    let mut out = Vec::with_capacity(n);
    let mut t = 0u32;
    while out.len() < n {
        let ready = (0..n).filter(|&i| !done[i] && preds[i] == 0);
        // Among those ready, the ones that can issue now; else the soonest.
        let pick = ready
            .clone()
            .filter(|&i| earliest[i] <= t)
            .max_by_key(|&i| (height[i], core::cmp::Reverse(i)))
            .or_else(|| ready.min_by_key(|&i| (earliest[i], core::cmp::Reverse(height[i]), i)))
            .unwrap();
        t = t.max(earliest[pick]) + 1;
        done[pick] = true;
        out.push(pick);
        for &(j, l) in &succ[pick] {
            preds[j] -= 1;
            earliest[j] = earliest[j].max(t - 1 + l);
        }
    }
    out
}
