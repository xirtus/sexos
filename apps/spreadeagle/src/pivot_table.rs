// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust Pivot Table engine for Spreadeagle.
//!
//! Supports multi-column row & column grouping keys, value aggregations
//! (`Sum`, `Count`, `Average`, `Min`, `Max`, `StdDev`), row/column/grand totals
//! computed from the underlying bucketed observations, filter predicates, and
//! deterministic sorted cross-tab matrix output.
#![allow(dead_code)]

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use gridcraft_engine::core::Value;

/// Canonical f64 wrapper with total deterministic ordering (and `-0.0` normalized to `0.0`).
#[derive(Clone, Copy, Debug)]
pub struct OrderedF64(f64);

impl OrderedF64 {
    pub fn new(v: f64) -> Self {
        if v == 0.0 {
            Self(0.0)
        } else {
            Self(v)
        }
    }

    pub fn get(self) -> f64 {
        self.0
    }
}

impl PartialEq for OrderedF64 {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for OrderedF64 {}

impl PartialOrd for OrderedF64 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrderedF64 {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// Cell value stored in a pivot source table or materialized pivot grid.
#[derive(Clone, Debug, PartialEq)]
pub enum PivotValue {
    Empty,
    Number(f64),
    Text(String),
    Bool(bool),
}

impl PivotValue {
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text(s.into())
    }

    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Self::Number(v) if v.is_finite() => Some(v),
            _ => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::Text(s) => s.is_empty(),
            _ => false,
        }
    }

    /// Converts this cell value into a totally ordered key atom for deterministic grouping.
    pub fn to_key_atom(&self) -> PivotKeyAtom {
        match self {
            Self::Empty => PivotKeyAtom::Empty,
            Self::Bool(b) => PivotKeyAtom::Bool(*b),
            Self::Number(v) => PivotKeyAtom::Number(OrderedF64::new(*v)),
            Self::Text(s) => PivotKeyAtom::Text(s.clone()),
        }
    }

    fn semantic_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Empty, Self::Empty) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => {
                if a.is_nan() && b.is_nan() {
                    true
                } else {
                    (a - b).abs() <= 1e-12
                }
            }
            _ => false,
        }
    }
}

impl From<&Value> for PivotValue {
    fn from(value: &Value) -> Self {
        match value {
            Value::Empty => Self::Empty,
            Value::Number(n) => Self::Number(*n),
            Value::Text(s) => Self::Text(s.to_string()),
            Value::Bool(b) => Self::Bool(*b),
            Value::Error(e) => Self::Text(format!("{e:?}")),
            Value::Array(_) => Self::Empty,
        }
    }
}

/// A single totally-ordered component of a multi-column pivot grouping key.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PivotKeyAtom {
    Empty,
    Bool(bool),
    Number(OrderedF64),
    Text(String),
}

impl fmt::Display for PivotKeyAtom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("(blank)"),
            Self::Bool(true) => f.write_str("TRUE"),
            Self::Bool(false) => f.write_str("FALSE"),
            Self::Number(v) => {
                let x = v.get();
                if x.fract() == 0.0 && x.abs() < 1e15 {
                    write!(f, "{:.0}", x)
                } else {
                    write!(f, "{x}")
                }
            }
            Self::Text(s) => f.write_str(s),
        }
    }
}

/// Multi-column grouping key for pivot rows or columns.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct PivotKey(pub Vec<PivotKeyAtom>);

impl PivotKey {
    pub fn from_strs(parts: &[&str]) -> Self {
        Self(
            parts
                .iter()
                .map(|s| PivotKeyAtom::Text((*s).to_string()))
                .collect(),
        )
    }

    pub fn display_joined(&self, sep: &str) -> String {
        if self.0.is_empty() {
            return "All".to_string();
        }
        let mut out = String::new();
        for (i, atom) in self.0.iter().enumerate() {
            if i > 0 {
                out.push_str(sep);
            }
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{atom}");
        }
        out
    }
}

/// Tabular source data for pivot computation.
#[derive(Clone, Debug, Default)]
pub struct DataTable {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<PivotValue>>,
}

impl DataTable {
    pub fn new(headers: Vec<String>, rows: Vec<Vec<PivotValue>>) -> Self {
        Self { headers, rows }
    }

    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.headers.iter().position(|h| h == name)
    }

    pub fn num_columns(&self) -> usize {
        self.headers.len()
    }
}

/// Aggregation function applied to each pivot bucket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggFunc {
    Sum,
    /// Counts all non-empty cells (numeric, text, or boolean) in the value column.
    Count,
    Average,
    Min,
    Max,
    /// Sample standard deviation (`s = sqrt(sum((x - mean)^2) / (n - 1))`), `None` if `n < 2`.
    StdDev,
}

/// Filter operator evaluated against a single column of each source row.
#[derive(Clone, Debug, PartialEq)]
pub enum FilterOp {
    Equals(PivotValue),
    NotEquals(PivotValue),
    GreaterThan(f64),
    GreaterOrEqual(f64),
    LessThan(f64),
    LessOrEqual(f64),
    In(Vec<PivotValue>),
    NotEmpty,
    Contains(String),
}

/// A column-level filter predicate applied before pivot grouping.
#[derive(Clone, Debug, PartialEq)]
pub struct FilterPredicate {
    pub column: usize,
    pub op: FilterOp,
}

impl FilterPredicate {
    pub fn new(column: usize, op: FilterOp) -> Self {
        Self { column, op }
    }

    pub fn matches(&self, row: &[PivotValue]) -> bool {
        let cell = row.get(self.column).unwrap_or(&PivotValue::Empty);
        match &self.op {
            FilterOp::Equals(target) => cell.semantic_eq(target),
            FilterOp::NotEquals(target) => !cell.semantic_eq(target),
            FilterOp::GreaterThan(v) => cell.as_f64().is_some_and(|x| x > *v),
            FilterOp::GreaterOrEqual(v) => cell.as_f64().is_some_and(|x| x >= *v),
            FilterOp::LessThan(v) => cell.as_f64().is_some_and(|x| x < *v),
            FilterOp::LessOrEqual(v) => cell.as_f64().is_some_and(|x| x <= *v),
            FilterOp::In(list) => list.iter().any(|target| cell.semantic_eq(target)),
            FilterOp::NotEmpty => !cell.is_empty(),
            FilterOp::Contains(needle) => match cell {
                PivotValue::Text(s) => s.to_lowercase().contains(&needle.to_lowercase()),
                _ => false,
            },
        }
    }
}

/// Full specification of a pivot table computation.
#[derive(Clone, Debug)]
pub struct PivotSpec {
    pub row_fields: Vec<usize>,
    pub col_fields: Vec<usize>,
    pub value_field: usize,
    pub agg: AggFunc,
    pub filters: Vec<FilterPredicate>,
    pub include_row_totals: bool,
    pub include_col_totals: bool,
    pub sort_rows_desc: bool,
    pub sort_cols_desc: bool,
}

impl PivotSpec {
    pub fn new(
        row_fields: Vec<usize>,
        col_fields: Vec<usize>,
        value_field: usize,
        agg: AggFunc,
    ) -> Self {
        Self {
            row_fields,
            col_fields,
            value_field,
            agg,
            filters: Vec::new(),
            include_row_totals: true,
            include_col_totals: true,
            sort_rows_desc: false,
            sort_cols_desc: false,
        }
    }

    pub fn with_filters(mut self, filters: Vec<FilterPredicate>) -> Self {
        self.filters = filters;
        self
    }

    pub fn execute(&self, data: &DataTable) -> Result<PivotResult, PivotError> {
        compute_pivot(data, self)
    }
}

/// Errors returned when validating a [`PivotSpec`] against a [`DataTable`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PivotError {
    EmptyTable,
    ColumnOutOfBounds { column: usize, num_columns: usize },
}

impl fmt::Display for PivotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyTable => f.write_str("pivot source table has no columns"),
            Self::ColumnOutOfBounds {
                column,
                num_columns,
            } => write!(
                f,
                "pivot column index {column} out of bounds for table with {num_columns} columns"
            ),
        }
    }
}

/// Streaming Welford accumulator supporting all [`AggFunc`] variants in one pass.
#[derive(Clone, Debug)]
struct Accumulator {
    non_empty_count: usize,
    num_count: usize,
    sum: f64,
    mean: f64,
    m2: f64,
    min: f64,
    max: f64,
}

impl Default for Accumulator {
    fn default() -> Self {
        Self {
            non_empty_count: 0,
            num_count: 0,
            sum: 0.0,
            mean: 0.0,
            m2: 0.0,
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
        }
    }
}

impl Accumulator {
    fn push(&mut self, value: &PivotValue) {
        if !value.is_empty() {
            self.non_empty_count += 1;
        }
        if let Some(x) = value.as_f64() {
            self.num_count += 1;
            self.sum += x;
            let delta = x - self.mean;
            self.mean += delta / (self.num_count as f64);
            let delta2 = x - self.mean;
            self.m2 += delta * delta2;
            if x < self.min {
                self.min = x;
            }
            if x > self.max {
                self.max = x;
            }
        }
    }

    fn finalize(&self, agg: AggFunc) -> Option<f64> {
        match agg {
            AggFunc::Count => {
                if self.non_empty_count > 0 {
                    Some(self.non_empty_count as f64)
                } else {
                    None
                }
            }
            AggFunc::Sum => {
                if self.num_count > 0 {
                    Some(self.sum)
                } else {
                    None
                }
            }
            AggFunc::Average => {
                if self.num_count > 0 {
                    Some(self.mean)
                } else {
                    None
                }
            }
            AggFunc::Min => {
                if self.num_count > 0 {
                    Some(self.min)
                } else {
                    None
                }
            }
            AggFunc::Max => {
                if self.num_count > 0 {
                    Some(self.max)
                } else {
                    None
                }
            }
            AggFunc::StdDev => {
                if self.num_count >= 2 {
                    let variance = (self.m2 / ((self.num_count - 1) as f64)).max(0.0);
                    Some(variance.sqrt())
                } else {
                    None
                }
            }
        }
    }
}

/// Deterministic sorted cross-tab matrix produced by [`compute_pivot`].
#[derive(Clone, Debug, PartialEq)]
pub struct PivotResult {
    pub row_keys: Vec<PivotKey>,
    pub col_keys: Vec<PivotKey>,
    /// Matrix indexed as `cells[row_idx][col_idx]`.
    pub cells: Vec<Vec<Option<f64>>>,
    /// Per-row totals computed over all filtered rows sharing each row key.
    pub row_totals: Vec<Option<f64>>,
    /// Per-column totals computed over all filtered rows sharing each column key.
    pub col_totals: Vec<Option<f64>>,
    /// Grand total computed over all filtered rows.
    pub grand_total: Option<f64>,
    /// Count of source rows passing all filter predicates.
    pub matched_rows: usize,
}

impl PivotResult {
    pub fn get(&self, row_idx: usize, col_idx: usize) -> Option<f64> {
        self.cells
            .get(row_idx)
            .and_then(|r| r.get(col_idx))
            .copied()
            .flatten()
    }

    /// Materializes the cross-tab result (headers, keys, values, and requested totals)
    /// into a 2D spreadsheet grid of [`PivotValue`]s.
    pub fn to_grid(&self, spec: &PivotSpec) -> Vec<Vec<PivotValue>> {
        let mut grid = Vec::new();
        let mut header = Vec::with_capacity(
            1 + self.col_keys.len() + usize::from(spec.include_row_totals),
        );
        header.push(PivotValue::text("Row Labels"));
        for ck in &self.col_keys {
            header.push(PivotValue::text(ck.display_joined(" / ")));
        }
        if spec.include_row_totals {
            header.push(PivotValue::text("Grand Total"));
        }
        grid.push(header);

        for (r_idx, rk) in self.row_keys.iter().enumerate() {
            let mut row = Vec::with_capacity(
                1 + self.col_keys.len() + usize::from(spec.include_row_totals),
            );
            row.push(PivotValue::text(rk.display_joined(" / ")));
            for c_idx in 0..self.col_keys.len() {
                row.push(match self.cells[r_idx][c_idx] {
                    Some(v) => PivotValue::Number(v),
                    None => PivotValue::Empty,
                });
            }
            if spec.include_row_totals {
                row.push(match self.row_totals.get(r_idx).copied().flatten() {
                    Some(v) => PivotValue::Number(v),
                    None => PivotValue::Empty,
                });
            }
            grid.push(row);
        }

        if spec.include_col_totals {
            let mut total_row = Vec::with_capacity(
                1 + self.col_keys.len() + usize::from(spec.include_row_totals),
            );
            total_row.push(PivotValue::text("Grand Total"));
            for c_idx in 0..self.col_keys.len() {
                total_row.push(match self.col_totals.get(c_idx).copied().flatten() {
                    Some(v) => PivotValue::Number(v),
                    None => PivotValue::Empty,
                });
            }
            if spec.include_row_totals {
                total_row.push(match self.grand_total {
                    Some(v) => PivotValue::Number(v),
                    None => PivotValue::Empty,
                });
            }
            grid.push(total_row);
        }

        grid
    }
}

fn validate_spec(data: &DataTable, spec: &PivotSpec) -> Result<(), PivotError> {
    let num_columns = data.num_columns();
    if num_columns == 0 {
        return Err(PivotError::EmptyTable);
    }
    for &c in &spec.row_fields {
        if c >= num_columns {
            return Err(PivotError::ColumnOutOfBounds {
                column: c,
                num_columns,
            });
        }
    }
    for &c in &spec.col_fields {
        if c >= num_columns {
            return Err(PivotError::ColumnOutOfBounds {
                column: c,
                num_columns,
            });
        }
    }
    if spec.value_field >= num_columns {
        return Err(PivotError::ColumnOutOfBounds {
            column: spec.value_field,
            num_columns,
        });
    }
    for f in &spec.filters {
        if f.column >= num_columns {
            return Err(PivotError::ColumnOutOfBounds {
                column: f.column,
                num_columns,
            });
        }
    }
    Ok(())
}

fn extract_key(row: &[PivotValue], fields: &[usize]) -> PivotKey {
    let mut atoms = Vec::with_capacity(fields.len());
    for &col in fields {
        let cell = row.get(col).unwrap_or(&PivotValue::Empty);
        atoms.push(cell.to_key_atom());
    }
    PivotKey(atoms)
}

/// Computes a deterministic sorted cross-tab pivot table from `data` according to `spec`.
pub fn compute_pivot(data: &DataTable, spec: &PivotSpec) -> Result<PivotResult, PivotError> {
    validate_spec(data, spec)?;

    let mut row_key_set: BTreeSet<PivotKey> = BTreeSet::new();
    let mut col_key_set: BTreeSet<PivotKey> = BTreeSet::new();
    let mut cell_acc: BTreeMap<(PivotKey, PivotKey), Accumulator> = BTreeMap::new();
    let mut row_acc: BTreeMap<PivotKey, Accumulator> = BTreeMap::new();
    let mut col_acc: BTreeMap<PivotKey, Accumulator> = BTreeMap::new();
    let mut grand_acc = Accumulator::default();
    let mut matched_rows = 0usize;

    for row in &data.rows {
        if !spec.filters.iter().all(|pred| pred.matches(row)) {
            continue;
        }
        matched_rows += 1;

        let r_key = extract_key(row, &spec.row_fields);
        let c_key = extract_key(row, &spec.col_fields);
        let val = row.get(spec.value_field).unwrap_or(&PivotValue::Empty);

        row_key_set.insert(r_key.clone());
        col_key_set.insert(c_key.clone());

        cell_acc
            .entry((r_key.clone(), c_key.clone()))
            .or_default()
            .push(val);
        row_acc.entry(r_key).or_default().push(val);
        col_acc.entry(c_key).or_default().push(val);
        grand_acc.push(val);
    }

    let mut row_keys: Vec<PivotKey> = row_key_set.into_iter().collect();
    let mut col_keys: Vec<PivotKey> = col_key_set.into_iter().collect();

    if spec.sort_rows_desc {
        row_keys.reverse();
    }
    if spec.sort_cols_desc {
        col_keys.reverse();
    }

    let mut cells = Vec::with_capacity(row_keys.len());
    for rk in &row_keys {
        let mut matrix_row = Vec::with_capacity(col_keys.len());
        for ck in &col_keys {
            let v = cell_acc
                .get(&(rk.clone(), ck.clone()))
                .and_then(|acc| acc.finalize(spec.agg));
            matrix_row.push(v);
        }
        cells.push(matrix_row);
    }

    let row_totals = if spec.include_row_totals {
        row_keys
            .iter()
            .map(|rk| row_acc.get(rk).and_then(|acc| acc.finalize(spec.agg)))
            .collect()
    } else {
        Vec::new()
    };

    let col_totals = if spec.include_col_totals {
        col_keys
            .iter()
            .map(|ck| col_acc.get(ck).and_then(|acc| acc.finalize(spec.agg)))
            .collect()
    } else {
        Vec::new()
    };

    let grand_total = if spec.include_row_totals || spec.include_col_totals {
        grand_acc.finalize(spec.agg)
    } else {
        None
    };

    Ok(PivotResult {
        row_keys,
        col_keys,
        cells,
        row_totals,
        col_totals,
        grand_total,
        matched_rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: Option<f64>, b: f64, eps: f64) {
        let actual = a.expect("expected Some(f64), got None");
        assert!(
            (actual - b).abs() <= eps,
            "expected {b} (±{eps}), got {actual}"
        );
    }

    fn sales_table() -> DataTable {
        // Columns: Region(0), Product(1), Quarter(2), Channel(3), Revenue(4)
        let headers = vec![
            "Region".into(),
            "Product".into(),
            "Quarter".into(),
            "Channel".into(),
            "Revenue".into(),
        ];
        let rows = vec![
            vec![PivotValue::text("West"), PivotValue::text("Alpha"), PivotValue::text("Q2"), PivotValue::text("Direct"), PivotValue::Number(120.0)],
            vec![PivotValue::text("East"), PivotValue::text("Alpha"), PivotValue::text("Q1"), PivotValue::text("Online"), PivotValue::Number(100.0)],
            vec![PivotValue::text("East"), PivotValue::text("Alpha"), PivotValue::text("Q1"), PivotValue::text("Direct"), PivotValue::Number(200.0)],
            vec![PivotValue::text("East"), PivotValue::text("Beta"),  PivotValue::text("Q2"), PivotValue::text("Online"), PivotValue::Number(50.0)],
            vec![PivotValue::text("West"), PivotValue::text("Beta"),  PivotValue::text("Q1"), PivotValue::text("Online"), PivotValue::Number(300.0)],
            vec![PivotValue::text("West"), PivotValue::text("Alpha"), PivotValue::text("Q1"), PivotValue::text("Direct"), PivotValue::Number(80.0)],
            vec![PivotValue::text("East"), PivotValue::text("Beta"),  PivotValue::text("Q1"), PivotValue::text("Direct"), PivotValue::Number(150.0)],
        ];
        DataTable::new(headers, rows)
    }

    #[test]
    fn cross_tab_multi_key_sum_and_grand_totals() {
        let table = sales_table();
        // Multi-column row keys: (Region, Product), column key: Quarter, sum of Revenue.
        let spec = PivotSpec::new(vec![0, 1], vec![2], 4, AggFunc::Sum);
        let res = spec.execute(&table).expect("pivot should succeed");

        assert_eq!(res.matched_rows, 7);
        // Deterministic sorted row keys: (East, Alpha), (East, Beta), (West, Alpha), (West, Beta)
        assert_eq!(
            res.row_keys,
            vec![
                PivotKey::from_strs(&["East", "Alpha"]),
                PivotKey::from_strs(&["East", "Beta"]),
                PivotKey::from_strs(&["West", "Alpha"]),
                PivotKey::from_strs(&["West", "Beta"]),
            ]
        );
        // Sorted column keys: Q1, Q2
        assert_eq!(
            res.col_keys,
            vec![PivotKey::from_strs(&["Q1"]), PivotKey::from_strs(&["Q2"])]
        );

        // (East, Alpha): Q1 = 100 + 200 = 300, Q2 = None
        approx_eq(res.get(0, 0), 300.0, 1e-12);
        assert_eq!(res.get(0, 1), None);
        // (East, Beta): Q1 = 150, Q2 = 50
        approx_eq(res.get(1, 0), 150.0, 1e-12);
        approx_eq(res.get(1, 1), 50.0, 1e-12);
        // (West, Alpha): Q1 = 80, Q2 = 120
        approx_eq(res.get(2, 0), 80.0, 1e-12);
        approx_eq(res.get(2, 1), 120.0, 1e-12);
        // (West, Beta): Q1 = 300, Q2 = None
        approx_eq(res.get(3, 0), 300.0, 1e-12);
        assert_eq!(res.get(3, 1), None);

        // Row totals: 300, 200, 200, 300
        approx_eq(res.row_totals[0], 300.0, 1e-12);
        approx_eq(res.row_totals[1], 200.0, 1e-12);
        approx_eq(res.row_totals[2], 200.0, 1e-12);
        approx_eq(res.row_totals[3], 300.0, 1e-12);

        // Column totals: Q1 = 830, Q2 = 170; Grand total = 1000
        approx_eq(res.col_totals[0], 830.0, 1e-12);
        approx_eq(res.col_totals[1], 170.0, 1e-12);
        approx_eq(res.grand_total, 1000.0, 1e-12);

        // Materialized grid shape: 1 header + 4 rows + 1 total row = 6 rows, 4 cols
        let grid = res.to_grid(&spec);
        assert_eq!(grid.len(), 6);
        assert_eq!(grid[0].len(), 4);
        assert_eq!(grid[5][0], PivotValue::text("Grand Total"));
        assert_eq!(grid[5][3], PivotValue::Number(1000.0));
    }

    #[test]
    fn all_aggregations_count_average_min_max_stddev() {
        let table = DataTable::new(
            vec!["Group".into(), "Val".into()],
            vec![
                vec![PivotValue::text("A"), PivotValue::Number(10.0)],
                vec![PivotValue::text("A"), PivotValue::Number(20.0)],
                vec![PivotValue::text("A"), PivotValue::Number(30.0)],
                vec![PivotValue::text("A"), PivotValue::Number(40.0)],
                vec![PivotValue::text("B"), PivotValue::Number(100.0)],
                vec![PivotValue::text("B"), PivotValue::Empty],
            ],
        );

        let count_res = PivotSpec::new(vec![0], vec![], 1, AggFunc::Count)
            .execute(&table)
            .unwrap();
        approx_eq(count_res.get(0, 0), 4.0, 1e-12);
        approx_eq(count_res.get(1, 0), 1.0, 1e-12);
        approx_eq(count_res.grand_total, 5.0, 1e-12);

        let avg_res = PivotSpec::new(vec![0], vec![], 1, AggFunc::Average)
            .execute(&table)
            .unwrap();
        approx_eq(avg_res.get(0, 0), 25.0, 1e-12);
        approx_eq(avg_res.get(1, 0), 100.0, 1e-12);
        // Exact grand average over all 5 numeric observations: (10+20+30+40+100)/5 = 40.0
        approx_eq(avg_res.grand_total, 40.0, 1e-12);

        let min_res = PivotSpec::new(vec![0], vec![], 1, AggFunc::Min)
            .execute(&table)
            .unwrap();
        approx_eq(min_res.get(0, 0), 10.0, 1e-12);
        approx_eq(min_res.get(1, 0), 100.0, 1e-12);
        approx_eq(min_res.grand_total, 10.0, 1e-12);

        let max_res = PivotSpec::new(vec![0], vec![], 1, AggFunc::Max)
            .execute(&table)
            .unwrap();
        approx_eq(max_res.get(0, 0), 40.0, 1e-12);
        approx_eq(max_res.get(1, 0), 100.0, 1e-12);
        approx_eq(max_res.grand_total, 100.0, 1e-12);

        let std_res = PivotSpec::new(vec![0], vec![], 1, AggFunc::StdDev)
            .execute(&table)
            .unwrap();
        // Sample stddev of [10, 20, 30, 40]: sqrt(500 / 3) = 12.909944487358056
        approx_eq(std_res.get(0, 0), (500.0_f64 / 3.0).sqrt(), 1e-11);
        // Group B has only 1 numeric observation -> sample stddev is None
        assert_eq!(std_res.get(1, 0), None);
        // Grand stddev of [10, 20, 30, 40, 100] (mean 40):
        // sum((x-40)^2) = 900 + 400 + 100 + 0 + 3600 = 5000; /4 = 1250; sqrt(1250)
        approx_eq(std_res.grand_total, 1250.0_f64.sqrt(), 1e-11);
    }

    #[test]
    fn filter_predicates_and_validation_errors() {
        let table = sales_table();
        // Keep only Channel == "Direct" AND Revenue >= 100
        let spec = PivotSpec::new(vec![0], vec![2], 4, AggFunc::Sum).with_filters(vec![
            FilterPredicate::new(3, FilterOp::Equals(PivotValue::text("Direct"))),
            FilterPredicate::new(4, FilterOp::GreaterOrEqual(100.0)),
        ]);
        let res = spec.execute(&table).unwrap();
        // Matching rows: (West, Q2, 120), (East, Q1, 200), (East, Q1, 150) => 3 rows, total 470
        assert_eq!(res.matched_rows, 3);
        approx_eq(res.get(0, 0), 350.0, 1e-12); // East, Q1
        assert_eq!(res.get(0, 1), None); // East, Q2
        assert_eq!(res.get(1, 0), None); // West, Q1
        approx_eq(res.get(1, 1), 120.0, 1e-12); // West, Q2
        approx_eq(res.grand_total, 470.0, 1e-12);

        // Out-of-bounds column check
        let bad = PivotSpec::new(vec![99], vec![], 4, AggFunc::Sum);
        assert_eq!(
            bad.execute(&table),
            Err(PivotError::ColumnOutOfBounds {
                column: 99,
                num_columns: 5
            })
        );
    }

    #[test]
    fn numeric_keys_sort_numerically_and_descending_option_works() {
        let table = DataTable::new(
            vec!["Year".into(), "Amount".into()],
            vec![
                vec![PivotValue::Number(10.0), PivotValue::Number(1.0)],
                vec![PivotValue::Number(2.0), PivotValue::Number(2.0)],
                vec![PivotValue::Number(1.0), PivotValue::Number(3.0)],
            ],
        );
        let mut spec = PivotSpec::new(vec![0], vec![], 1, AggFunc::Sum);
        let asc = spec.execute(&table).unwrap();
        let asc_labels: Vec<String> = asc.row_keys.iter().map(|k| k.display_joined("/")).collect();
        assert_eq!(asc_labels, vec!["1", "2", "10"]);

        spec.sort_rows_desc = true;
        let desc = spec.execute(&table).unwrap();
        let desc_labels: Vec<String> = desc.row_keys.iter().map(|k| k.display_joined("/")).collect();
        assert_eq!(desc_labels, vec!["10", "2", "1"]);
    }
}
