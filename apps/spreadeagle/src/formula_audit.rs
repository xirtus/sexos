// SPDX-License-Identifier: GPL-3.0-only
//! Formula Dependency Auditor for Spreadeagle.
//!
//! Parses A1 cell references (including `$`-absolute forms) and `A1:B5` range
//! references from spreadsheet formula strings while ignoring double-quoted string
//! literals and function identifiers, builds precedent/dependent adjacency maps,
//! and provides:
//! - [`FormulaAuditGraph::trace_precedents`] (direct & transitive upstream cells up to `max_depth`)
//! - [`FormulaAuditGraph::trace_dependents`] (direct & transitive downstream cells up to `max_depth`)
//! - [`FormulaAuditGraph::detect_cycles`] (exact minimal cycle chain pinpointer, e.g. `A1 -> B1 -> C1 -> A1`)
//! - [`FormulaAuditGraph::topological_eval_order`] (Kahn's algorithm returning safe recalc order or [`CycleError`])
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

/// Safety cap on cells expanded from a single `A1:B5` range literal.
const MAX_RANGE_CELLS: usize = 100_000;

/// 0-based spreadsheet cell coordinate (`A1` == `row: 0, col: 0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CellCoord {
    pub row: u32,
    pub col: u32,
}

impl CellCoord {
    pub const fn new(row: u32, col: u32) -> Self {
        Self { row, col }
    }

    /// Parses an A1-style reference (case-insensitive, optional `$` markers such as `$B$12`).
    pub fn parse_a1(s: &str) -> Option<Self> {
        let bytes = s.as_bytes();
        let mut i = 0;
        if bytes.get(i) == Some(&b'$') {
            i += 1;
        }
        let col_start = i;
        let mut col_val: u32 = 0;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            let digit = (bytes[i].to_ascii_uppercase() - b'A') as u32 + 1;
            col_val = col_val.checked_mul(26)?.checked_add(digit)?;
            i += 1;
        }
        // Reject empty column or >3 column letters (Excel max is XFD = 16,384).
        if i == col_start || (i - col_start) > 3 {
            return None;
        }
        if bytes.get(i) == Some(&b'$') {
            i += 1;
        }
        let row_start = i;
        let mut row_val: u32 = 0;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            let digit = (bytes[i] - b'0') as u32;
            row_val = row_val.checked_mul(10)?.checked_add(digit)?;
            i += 1;
        }
        if i == row_start || i != bytes.len() || row_val == 0 {
            return None;
        }
        Some(Self {
            row: row_val - 1,
            col: col_val - 1,
        })
    }

    /// Formats the coordinate in canonical uppercase A1 notation (e.g. `A1`, `AA10`).
    pub fn to_a1(self) -> String {
        let mut col_chars = Vec::new();
        let mut c = self.col + 1;
        while c > 0 {
            let rem = ((c - 1) % 26) as u8;
            col_chars.push((b'A' + rem) as char);
            c = (c - 1) / 26;
        }
        col_chars.reverse();
        let col_str: String = col_chars.into_iter().collect();
        format!("{col_str}{}", self.row + 1)
    }
}

impl fmt::Display for CellCoord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_a1())
    }
}

/// One discovered cell in a precedent or dependent trace, paired with its hop distance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TraceEntry {
    /// Minimum hop distance from the queried root cell (`1` = direct, `2` = indirect, ...).
    pub depth: usize,
    pub cell: CellCoord,
}

/// Error returned by [`FormulaAuditGraph::topological_eval_order`] when circular references exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CycleError {
    /// Exact minimal cycle paths (e.g. `[[A1, B1, C1, A1]]`).
    pub cycles: Vec<Vec<CellCoord>>,
    /// Cells that could not be scheduled due to cycles (including cells downstream of a cycle).
    pub blocked_cells: Vec<CellCoord>,
}

impl fmt::Display for CycleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let formatted: Vec<String> = self.cycles.iter().map(|c| format_cycle(c)).collect();
        write!(f, "circular reference detected: {}", formatted.join("; "))
    }
}

impl std::error::Error for CycleError {}

/// Formats a cycle path such as `[A1, B1, C1, A1]` as `"A1 -> B1 -> C1 -> A1"`.
pub fn format_cycle(cycle: &[CellCoord]) -> String {
    cycle
        .iter()
        .copied()
        .map(CellCoord::to_a1)
        .collect::<Vec<_>>()
        .join(" -> ")
}

/// Parses all A1 cell references and `A1:B5` range references from a formula string.
///
/// - Ignores double-quoted string literals (including `""` escaped quotes).
/// - Skips single-quoted sheet names (`'My Sheet'!A1`) while still parsing the reference after `!`.
/// - Ignores function names such as `LOG10(A1)` or `ATAN2(B1, C1)` where the token is followed by `(`.
/// - Expands ranges (`A1:B3`, `$B$3:$A$1`) deterministically into individual [`CellCoord`]s.
/// - Returns deduplicated, sorted coordinates.
pub fn parse_formula_refs(formula: &str) -> Vec<CellCoord> {
    let bytes = formula.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut refs = BTreeSet::new();

    while i < len {
        let b = bytes[i];

        // Skip double-quoted string literals: "..." with "" escape.
        if b == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'"' {
                    if i + 1 < len && bytes[i + 1] == b'"' {
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            continue;
        }

        // Skip single-quoted sheet names: 'Sheet 1'!A1 (with '' escape).
        if b == b'\'' {
            i += 1;
            while i < len {
                if bytes[i] == b'\'' {
                    if i + 1 < len && bytes[i + 1] == b'\'' {
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            continue;
        }

        // Potential start of a cell reference: `$` or ASCII letter, not preceded by identifier char.
        if (b == b'$' || b.is_ascii_alphabetic()) && is_boundary_before(bytes, i) {
            if let Some((first_cell, after_first)) = scan_cell_ref(bytes, i) {
                // Skip if immediately followed by '(' (e.g. LOG10(A1)) or identifier char or '!'.
                let next_b = bytes.get(after_first).copied();
                if next_b == Some(b'(') || next_b == Some(b'!') || is_ident_cont(next_b) {
                    i = after_first;
                    continue;
                }

                // Check for range operator `:`.
                if next_b == Some(b':') {
                    if let Some((second_cell, after_second)) = scan_cell_ref(bytes, after_first + 1) {
                        let after_range_b = bytes.get(after_second).copied();
                        if after_range_b != Some(b'(') && !is_ident_cont(after_range_b) {
                            expand_range(first_cell, second_cell, &mut refs);
                            i = after_second;
                            continue;
                        }
                    }
                }

                refs.insert(first_cell);
                i = after_first;
                continue;
            }
        }

        i += 1;
    }

    refs.into_iter().collect()
}

fn is_boundary_before(bytes: &[u8], pos: usize) -> bool {
    if pos == 0 {
        return true;
    }
    let prev = bytes[pos - 1];
    !(prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'.')
}

fn is_ident_cont(b: Option<u8>) -> bool {
    matches!(b, Some(c) if c.is_ascii_alphanumeric() || c == b'_' || c == b'.')
}

/// Attempts to scan a single A1 reference starting at `bytes[start]`.
/// Returns `Some((CellCoord, next_index))` on success.
fn scan_cell_ref(bytes: &[u8], start: usize) -> Option<(CellCoord, usize)> {
    let len = bytes.len();
    let mut i = start;
    if i < len && bytes[i] == b'$' {
        i += 1;
    }
    let col_start = i;
    while i < len && bytes[i].is_ascii_alphabetic() {
        i += 1;
    }
    if i == col_start || (i - col_start) > 3 {
        return None;
    }
    if i < len && bytes[i] == b'$' {
        i += 1;
    }
    let row_start = i;
    while i < len && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == row_start {
        return None;
    }
    let slice = std::str::from_utf8(&bytes[start..i]).ok()?;
    let coord = CellCoord::parse_a1(slice)?;
    Some((coord, i))
}

fn expand_range(a: CellCoord, b: CellCoord, out: &mut BTreeSet<CellCoord>) {
    let r0 = a.row.min(b.row);
    let r1 = a.row.max(b.row);
    let c0 = a.col.min(b.col);
    let c1 = a.col.max(b.col);
    let rows = (r1 - r0) as usize + 1;
    let cols = (c1 - c0) as usize + 1;
    if rows.saturating_mul(cols) > MAX_RANGE_CELLS {
        // Guard against pathological full-sheet typos; record endpoints at minimum.
        out.insert(a);
        out.insert(b);
        return;
    }
    for r in r0..=r1 {
        for c in c0..=c1 {
            out.insert(CellCoord::new(r, c));
        }
    }
}

/// Formula dependency graph supporting precedent/dependent tracing, exact cycle
/// chain pinpointing, and Kahn topological evaluation ordering.
#[derive(Clone, Debug, Default)]
pub struct FormulaAuditGraph {
    /// `cell -> set of upstream cells` that `cell`'s formula references.
    precedents: BTreeMap<CellCoord, BTreeSet<CellCoord>>,
    /// `cell -> set of downstream cells` whose formulas reference `cell`.
    dependents: BTreeMap<CellCoord, BTreeSet<CellCoord>>,
    /// Raw formula text registered for formula cells.
    formulas: BTreeMap<CellCoord, String>,
}

impl FormulaAuditGraph {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or updates a formula for `cell`, updating precedent & dependent maps.
    pub fn set_formula(&mut self, cell: CellCoord, formula: &str) {
        self.clear_cell_edges(cell);
        let trimmed = formula.trim();
        if trimmed.is_empty() {
            self.formulas.remove(&cell);
            return;
        }
        self.formulas.insert(cell, trimmed.to_string());
        let refs = parse_formula_refs(trimmed);
        let prec_entry = self.precedents.entry(cell).or_default();
        for r in refs {
            prec_entry.insert(r);
            self.dependents.entry(r).or_default().insert(cell);
        }
    }

    /// Convenience wrapper that parses `cell_a1` (e.g. `"B2"`) and registers its formula.
    pub fn set_formula_a1(&mut self, cell_a1: &str, formula: &str) -> Result<(), String> {
        let coord = CellCoord::parse_a1(cell_a1)
            .ok_or_else(|| format!("invalid A1 cell reference: {cell_a1}"))?;
        self.set_formula(coord, formula);
        Ok(())
    }

    /// Sets arbitrary cell input: only strings starting with `=` are parsed as formulas;
    /// plain constants clear any previous formula edges for `cell`.
    pub fn set_cell_input(&mut self, cell: CellCoord, raw: &str) {
        if raw.trim_start().starts_with('=') {
            self.set_formula(cell, raw);
        } else {
            self.remove_cell(cell);
        }
    }

    /// Removes `cell`'s formula and all of its outgoing precedent edges.
    pub fn remove_cell(&mut self, cell: CellCoord) {
        self.clear_cell_edges(cell);
        self.formulas.remove(&cell);
    }

    fn clear_cell_edges(&mut self, cell: CellCoord) {
        if let Some(old_precs) = self.precedents.remove(&cell) {
            for p in old_precs {
                if let Some(deps) = self.dependents.get_mut(&p) {
                    deps.remove(&cell);
                    if deps.is_empty() {
                        self.dependents.remove(&p);
                    }
                }
            }
        }
    }

    /// Returns direct upstream precedents of `cell`, sorted deterministically.
    pub fn direct_precedents(&self, cell: CellCoord) -> Vec<CellCoord> {
        self.precedents
            .get(&cell)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Returns direct downstream dependents of `cell`, sorted deterministically.
    pub fn direct_dependents(&self, cell: CellCoord) -> Vec<CellCoord> {
        self.dependents
            .get(&cell)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Traces direct and transitive upstream precedents of `cell` up to `max_depth` hops.
    ///
    /// Cycle-safe; results are sorted deterministically by `(depth, cell)`.
    pub fn trace_precedents(&self, cell: CellCoord, max_depth: usize) -> Vec<TraceEntry> {
        bfs_trace(&self.precedents, cell, max_depth)
    }

    /// Traces direct and transitive downstream dependents of `cell` up to `max_depth` hops.
    ///
    /// Cycle-safe; results are sorted deterministically by `(depth, cell)`.
    pub fn trace_dependents(&self, cell: CellCoord, max_depth: usize) -> Vec<TraceEntry> {
        bfs_trace(&self.dependents, cell, max_depth)
    }

    /// Pinpoints exact minimal dependency cycles in the graph.
    ///
    /// Each returned cycle is a closed chain `[c0, c1, ..., ck, c0]` where each step
    /// `ci -> c_{i+1}` means `ci` references `c_{i+1}`, canonicalized to start at the
    /// lexicographically smallest [`CellCoord`] in the cycle. Non-cycle tails/branches
    /// are excluded.
    pub fn detect_cycles(&self) -> Vec<Vec<CellCoord>> {
        let nodes = self.all_nodes();
        let sccs = tarjan_sccs(&nodes, &self.precedents);
        let mut unique_cycles: BTreeSet<Vec<CellCoord>> = BTreeSet::new();

        for scc in sccs {
            let scc_set: BTreeSet<CellCoord> = scc.iter().copied().collect();

            // Self-loops (e.g. A1 -> A1).
            for &u in &scc_set {
                if self
                    .precedents
                    .get(&u)
                    .is_some_and(|nbrs| nbrs.contains(&u))
                {
                    unique_cycles.insert(vec![u, u]);
                }
            }

            if scc_set.len() < 2 {
                continue;
            }

            // For each node `start` in the SCC, find the shortest cycle back to `start`
            // visiting only nodes `>= start` inside this SCC (canonicalization guarantees
            // each minimal cycle is rooted at its smallest CellCoord).
            for &start in &scc_set {
                if let Some(cycle) = shortest_canonical_cycle(start, &scc_set, &self.precedents) {
                    unique_cycles.insert(cycle);
                }
            }
        }

        unique_cycles.into_iter().collect()
    }

    /// Computes a deterministic topological evaluation order using Kahn's algorithm.
    ///
    /// Every precedent appears strictly before any cell that references it.
    /// Returns `Err(CycleError)` with exact cycle chains if any circular dependency exists.
    pub fn topological_eval_order(&self) -> Result<Vec<CellCoord>, CycleError> {
        let nodes = self.all_nodes();
        let mut in_degree: BTreeMap<CellCoord, usize> = BTreeMap::new();
        for &n in &nodes {
            let deg = self.precedents.get(&n).map_or(0, BTreeSet::len);
            in_degree.insert(n, deg);
        }

        // Use a BTreeSet as a deterministic min-priority queue for ready cells.
        let mut ready: BTreeSet<CellCoord> = in_degree
            .iter()
            .filter_map(|(&cell, &deg)| if deg == 0 { Some(cell) } else { None })
            .collect();

        let mut order = Vec::with_capacity(nodes.len());
        while let Some(u) = ready.pop_first() {
            order.push(u);
            if let Some(deps) = self.dependents.get(&u) {
                for &v in deps {
                    if let Some(deg) = in_degree.get_mut(&v) {
                        *deg -= 1;
                        if *deg == 0 {
                            ready.insert(v);
                        }
                    }
                }
            }
        }

        if order.len() == nodes.len() {
            Ok(order)
        } else {
            let blocked_cells: Vec<CellCoord> = in_degree
                .into_iter()
                .filter_map(|(cell, deg)| if deg > 0 { Some(cell) } else { None })
                .collect();
            let cycles = self.detect_cycles();
            Err(CycleError {
                cycles,
                blocked_cells,
            })
        }
    }

    fn all_nodes(&self) -> BTreeSet<CellCoord> {
        let mut nodes = BTreeSet::new();
        for (&u, precs) in &self.precedents {
            nodes.insert(u);
            for &p in precs {
                nodes.insert(p);
            }
        }
        for &u in self.formulas.keys() {
            nodes.insert(u);
        }
        nodes
    }
}

fn bfs_trace(
    adj: &BTreeMap<CellCoord, BTreeSet<CellCoord>>,
    root: CellCoord,
    max_depth: usize,
) -> Vec<TraceEntry> {
    if max_depth == 0 {
        return Vec::new();
    }
    let mut visited: BTreeSet<CellCoord> = BTreeSet::new();
    let mut queue: VecDeque<(CellCoord, usize)> = VecDeque::new();
    let mut results: Vec<TraceEntry> = Vec::new();

    if let Some(nbrs) = adj.get(&root) {
        for &n in nbrs {
            if visited.insert(n) {
                queue.push_back((n, 1));
            }
        }
    }

    while let Some((cur, depth)) = queue.pop_front() {
        results.push(TraceEntry { depth, cell: cur });
        if depth < max_depth {
            if let Some(nbrs) = adj.get(&cur) {
                for &next in nbrs {
                    if next != root && visited.insert(next) {
                        queue.push_back((next, depth + 1));
                    }
                }
            }
        }
    }

    results.sort();
    results
}

/// Tarjan's strongly connected components algorithm (deterministic over `BTreeSet`).
fn tarjan_sccs(
    nodes: &BTreeSet<CellCoord>,
    adj: &BTreeMap<CellCoord, BTreeSet<CellCoord>>,
) -> Vec<Vec<CellCoord>> {
    struct State<'a> {
        adj: &'a BTreeMap<CellCoord, BTreeSet<CellCoord>>,
        index: usize,
        indices: BTreeMap<CellCoord, usize>,
        lowlink: BTreeMap<CellCoord, usize>,
        on_stack: BTreeSet<CellCoord>,
        stack: Vec<CellCoord>,
        sccs: Vec<Vec<CellCoord>>,
    }

    fn strongconnect(v: CellCoord, st: &mut State<'_>) {
        st.indices.insert(v, st.index);
        st.lowlink.insert(v, st.index);
        st.index += 1;
        st.stack.push(v);
        st.on_stack.insert(v);

        if let Some(nbrs) = st.adj.get(&v) {
            for &w in nbrs {
                if !st.indices.contains_key(&w) {
                    strongconnect(w, st);
                    let lw = st.lowlink[&w];
                    let lv = st.lowlink[&v];
                    st.lowlink.insert(v, lv.min(lw));
                } else if st.on_stack.contains(&w) {
                    let iw = st.indices[&w];
                    let lv = st.lowlink[&v];
                    st.lowlink.insert(v, lv.min(iw));
                }
            }
        }

        if st.lowlink[&v] == st.indices[&v] {
            let mut scc = Vec::new();
            while let Some(w) = st.stack.pop() {
                st.on_stack.remove(&w);
                scc.push(w);
                if w == v {
                    break;
                }
            }
            st.sccs.push(scc);
        }
    }

    let mut st = State {
        adj,
        index: 0,
        indices: BTreeMap::new(),
        lowlink: BTreeMap::new(),
        on_stack: BTreeSet::new(),
        stack: Vec::new(),
        sccs: Vec::new(),
    };

    for &n in nodes {
        if !st.indices.contains_key(&n) {
            strongconnect(n, &mut st);
        }
    }
    st.sccs
}

/// Finds the shortest non-trivial cycle starting and ending at `start` within `scc`,
/// restricting intermediate nodes to `node > start` so every minimal cycle has a unique
/// canonical root.
fn shortest_canonical_cycle(
    start: CellCoord,
    scc: &BTreeSet<CellCoord>,
    adj: &BTreeMap<CellCoord, BTreeSet<CellCoord>>,
) -> Option<Vec<CellCoord>> {
    let mut parent: BTreeMap<CellCoord, CellCoord> = BTreeMap::new();
    let mut queue: VecDeque<CellCoord> = VecDeque::new();

    if let Some(nbrs) = adj.get(&start) {
        for &w in nbrs {
            if w > start && scc.contains(&w) {
                parent.insert(w, start);
                queue.push_back(w);
            }
        }
    }

    while let Some(u) = queue.pop_front() {
        if let Some(nbrs) = adj.get(&u) {
            for &w in nbrs {
                if w == start {
                    // Reconstruct start -> ... -> u -> start.
                    let mut path = vec![start, u];
                    let mut cur = u;
                    while let Some(&p) = parent.get(&cur) {
                        path.push(p);
                        if p == start {
                            break;
                        }
                        cur = p;
                    }
                    path.reverse();
                    return Some(path);
                }
                if w > start && scc.contains(&w) && !parent.contains_key(&w) {
                    parent.insert(w, u);
                    queue.push_back(w);
                }
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(a1: &str) -> CellCoord {
        CellCoord::parse_a1(a1).expect("valid A1 ref")
    }

    #[test]
    fn cell_coord_a1_roundtrip_and_absolute_markers() {
        assert_eq!(c("A1"), CellCoord::new(0, 0));
        assert_eq!(c("$A$1"), CellCoord::new(0, 0));
        assert_eq!(c("z10"), CellCoord::new(9, 25));
        assert_eq!(c("AA1"), CellCoord::new(0, 26));
        assert_eq!(c("AA1").to_a1(), "AA1");
        assert_eq!(c("XFD1048576").to_a1(), "XFD1048576");
        assert_eq!(CellCoord::parse_a1("A0"), None);
        assert_eq!(CellCoord::parse_a1("123"), None);
        assert_eq!(CellCoord::parse_a1("ABCD1"), None);
    }

    #[test]
    fn parses_ranges_and_ignores_string_literals_and_functions() {
        // Range expansion A1:B3 -> 6 cells.
        let refs = parse_formula_refs("=SUM(A1:B3)");
        assert_eq!(
            refs,
            vec![c("A1"), c("B1"), c("A2"), c("B2"), c("A3"), c("B3")]
        );

        // Reversed range with $ markers.
        let rev = parse_formula_refs("=AVERAGE($B$2:$A$1)");
        assert_eq!(rev, vec![c("A1"), c("B1"), c("A2"), c("B2")]);

        // String literals (including escaped "") and function names like LOG10 / ATAN2 must be ignored.
        let formula = r#"=IF(A1>0, "B1 + C1:D5 ""E1""", LOG10(F2) + ATAN2(G3, 'My Sheet'!$H$4))"#;
        let parsed = parse_formula_refs(formula);
        assert_eq!(parsed, vec![c("A1"), c("F2"), c("G3"), c("H4")]);
    }

    #[test]
    fn traces_direct_and_transitive_precedents_and_dependents() {
        let mut g = FormulaAuditGraph::new();
        g.set_formula_a1("B1", "=A1 * 2").unwrap();
        g.set_formula_a1("C1", "=B1 + A2").unwrap();
        g.set_formula_a1("D1", "=SUM(C1:C1) + 5").unwrap();

        // Depth 1 precedents of D1 -> [C1].
        let p1 = g.trace_precedents(c("D1"), 1);
        assert_eq!(p1, vec![TraceEntry { depth: 1, cell: c("C1") }]);

        // Depth 2 precedents of D1 -> C1 (1), B1 (2), A2 (2).
        let p2 = g.trace_precedents(c("D1"), 2);
        assert_eq!(
            p2,
            vec![
                TraceEntry { depth: 1, cell: c("C1") },
                TraceEntry { depth: 2, cell: c("B1") },
                TraceEntry { depth: 2, cell: c("A2") },
            ]
        );

        // Full depth precedents of D1 includes A1 at depth 3.
        let p3 = g.trace_precedents(c("D1"), 10);
        assert_eq!(
            p3,
            vec![
                TraceEntry { depth: 1, cell: c("C1") },
                TraceEntry { depth: 2, cell: c("B1") },
                TraceEntry { depth: 2, cell: c("A2") },
                TraceEntry { depth: 3, cell: c("A1") },
            ]
        );

        // Dependents of A1 -> B1 (1), C1 (2), D1 (3).
        let deps = g.trace_dependents(c("A1"), 10);
        assert_eq!(
            deps,
            vec![
                TraceEntry { depth: 1, cell: c("B1") },
                TraceEntry { depth: 2, cell: c("C1") },
                TraceEntry { depth: 3, cell: c("D1") },
            ]
        );
    }

    #[test]
    fn detects_exact_minimal_cycles_and_excludes_tails() {
        let mut g = FormulaAuditGraph::new();
        // Cycle: A1 -> B1 -> C1 -> A1, plus non-cycle tail D1 -> A1 and branch C1 -> E1.
        g.set_formula_a1("A1", "=B1").unwrap();
        g.set_formula_a1("B1", "=C1").unwrap();
        g.set_formula_a1("C1", "=A1 + E1").unwrap();
        g.set_formula_a1("D1", "=A1 * 10").unwrap();
        // Separate self-loop on F1.
        g.set_formula_a1("F1", "=F1 + 1").unwrap();

        let cycles = g.detect_cycles();
        let formatted: Vec<String> = cycles.iter().map(|cyc| format_cycle(cyc)).collect();
        assert_eq!(formatted, vec!["A1 -> B1 -> C1 -> A1", "F1 -> F1"]);

        // Tracing on a cyclic graph must terminate cleanly.
        let traced = g.trace_precedents(c("A1"), 10);
        assert!(traced.iter().any(|e| e.cell == c("B1") && e.depth == 1));
        assert!(traced.iter().any(|e| e.cell == c("C1") && e.depth == 2));
        assert!(traced.iter().any(|e| e.cell == c("E1") && e.depth == 3));
    }

    #[test]
    fn topological_eval_order_succeeds_for_dag_and_errors_on_cycle() {
        let mut g = FormulaAuditGraph::new();
        g.set_formula_a1("C1", "=A1 + B1").unwrap();
        g.set_formula_a1("B1", "=A1 * 3").unwrap();
        g.set_formula_a1("D1", "=C1 + B1").unwrap();

        let order = g.topological_eval_order().expect("DAG must have valid eval order");
        let pos = |a1: &str| order.iter().position(|&x| x == c(a1)).unwrap();
        assert!(pos("A1") < pos("B1"));
        assert!(pos("B1") < pos("C1"));
        assert!(pos("C1") < pos("D1"));

        // Introduce cycle A1 -> D1 -> C1 -> B1 -> A1.
        g.set_formula_a1("A1", "=D1").unwrap();
        let err = g.topological_eval_order().expect_err("cycle must return Err");
        assert!(!err.cycles.is_empty());
        assert!(err.blocked_cells.contains(&c("A1")));
        assert!(err.to_string().contains("circular reference detected"));

        // Clearing A1's formula restores a valid DAG.
        g.set_cell_input(c("A1"), "42");
        assert!(g.topological_eval_order().is_ok());
    }
}
