// SPDX-License-Identifier: GPL-3.0-only
//! Numerical Goal-Seek root finder and bounded 2-phase Simplex LP solver for Spreadeagle.
//!
//! - [`goal_seek`]: hybrid Newton-Raphson (central finite-difference derivative) with
//!   automatic bracket discovery and Dekker-Brent / bisection fallback, configurable
//!   tolerance & max iterations, and NaN/divergence guards.
//! - [`LinearProgram`]: bounded 2-phase Simplex solver (`Maximize` / `Minimize` `c^T x`
//!   subject to `A x <= b, x >= 0` as well as optional `>=` / `=` constraints) with
//!   Bland's anti-cycling rule, infeasibility detection, and unboundedness detection.
#![allow(dead_code)]

use std::fmt;

// ---------------------------------------------------------------------------
// Goal-Seek numerical root finder
// ---------------------------------------------------------------------------

/// Configuration for [`goal_seek`], solving `f(x) = target`.
#[derive(Clone, Copy, Debug)]
pub struct GoalSeekConfig {
    /// Desired value of `f(x)`.
    pub target: f64,
    /// Starting guess for `x`.
    pub initial_guess: f64,
    /// Optional initial sign-change bracket `(lo, hi)`.
    pub bracket: Option<(f64, f64)>,
    /// Absolute residual tolerance: stop when `|f(x) - target| <= tolerance`.
    pub tolerance: f64,
    /// Maximum total solver iterations.
    pub max_iterations: usize,
    /// Relative step size used for finite-difference derivative estimation.
    pub fd_step: f64,
    /// Maximum permitted single Newton step magnitude before triggering fallback.
    pub max_step: f64,
}

impl Default for GoalSeekConfig {
    fn default() -> Self {
        Self {
            target: 0.0,
            initial_guess: 0.0,
            bracket: None,
            tolerance: 1e-9,
            max_iterations: 200,
            fd_step: 1e-7,
            max_step: 1e9,
        }
    }
}

impl GoalSeekConfig {
    pub fn new(target: f64, initial_guess: f64) -> Self {
        Self {
            target,
            initial_guess,
            ..Self::default()
        }
    }

    pub fn with_bracket(mut self, lo: f64, hi: f64) -> Self {
        self.bracket = Some((lo, hi));
        self
    }

    pub fn with_tolerance(mut self, tolerance: f64) -> Self {
        self.tolerance = tolerance;
        self
    }

    pub fn with_max_iterations(mut self, max_iterations: usize) -> Self {
        self.max_iterations = max_iterations;
        self
    }
}

/// Which solver path produced the converged root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoalSeekMethod {
    /// Initial guess (or bracket endpoint) already satisfied the tolerance.
    ExactInitial,
    /// Converged via safeguarded finite-difference Newton-Raphson.
    NewtonRaphson,
    /// Converged via Dekker-Brent / bisection bracket fallback.
    BrentFallback,
}

/// Converged solution returned by [`goal_seek`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GoalSeekResult {
    pub root: f64,
    pub value: f64,
    pub residual: f64,
    pub iterations: usize,
    pub method: GoalSeekMethod,
}

/// Failure modes returned by [`goal_seek`].
#[derive(Clone, Debug, PartialEq)]
pub enum GoalSeekError {
    InvalidConfig(&'static str),
    NonFiniteEvaluation { x: f64, fx: f64 },
    Diverged {
        iterations: usize,
        last_x: f64,
        last_residual: f64,
    },
    MaxIterationsExceeded {
        iterations: usize,
        best_x: f64,
        best_residual: f64,
    },
}

impl fmt::Display for GoalSeekError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid goal-seek config: {msg}"),
            Self::NonFiniteEvaluation { x, fx } => {
                write!(f, "non-finite evaluation f({x}) = {fx}")
            }
            Self::Diverged {
                iterations,
                last_x,
                last_residual,
            } => write!(
                f,
                "goal-seek diverged after {iterations} iterations at x={last_x} (|residual|={last_residual})"
            ),
            Self::MaxIterationsExceeded {
                iterations,
                best_x,
                best_residual,
            } => write!(
                f,
                "goal-seek did not converge in {iterations} iterations (best x={best_x}, |residual|={best_residual})"
            ),
        }
    }
}

#[inline]
fn eval_residual<F: FnMut(f64) -> f64>(
    f: &mut F,
    target: f64,
    x: f64,
) -> Result<(f64, f64), GoalSeekError> {
    if !x.is_finite() {
        return Err(GoalSeekError::NonFiniteEvaluation { x, fx: f64::NAN });
    }
    let fx = f(x);
    let gx = fx - target;
    if !fx.is_finite() || !gx.is_finite() {
        return Err(GoalSeekError::NonFiniteEvaluation { x, fx });
    }
    Ok((fx, gx))
}

#[derive(Clone, Copy)]
struct Bracket {
    a: f64,
    ga: f64,
    b: f64,
    gb: f64,
}

impl Bracket {
    fn contains(&self, x: f64) -> bool {
        let lo = self.a.min(self.b);
        let hi = self.a.max(self.b);
        x > lo && x < hi
    }

    fn shrink_with(&mut self, x: f64, gx: f64) {
        if (self.ga > 0.0 && gx > 0.0) || (self.ga < 0.0 && gx < 0.0) {
            self.a = x;
            self.ga = gx;
        } else {
            self.b = x;
            self.gb = gx;
        }
    }
}

/// Dekker-Brent root-finding with guaranteed bisection fallback on a sign-changing bracket.
fn brent_solve<F: FnMut(f64) -> f64>(
    f: &mut F,
    target: f64,
    bracket: Bracket,
    tol: f64,
    max_iters: usize,
    prior_iters: usize,
) -> Result<GoalSeekResult, GoalSeekError> {
    let mut a = bracket.a;
    let mut fa = bracket.ga;
    let mut b = bracket.b;
    let mut fb = bracket.gb;

    if fa.abs() < fb.abs() {
        std::mem::swap(&mut a, &mut b);
        std::mem::swap(&mut fa, &mut fb);
    }

    let mut c = a;
    let mut fc = fa;
    let mut mflag = true;
    let mut d = 0.0;

    let mut best_x = b;
    let mut best_abs = fb.abs();

    for step in 1..=max_iters {
        let total_iters = prior_iters + step;

        let s = if (fa - fc).abs() > 1e-15 && (fb - fc).abs() > 1e-15 {
            // Inverse quadratic interpolation
            let term1 = a * fb * fc / ((fa - fb) * (fa - fc));
            let term2 = b * fa * fc / ((fb - fa) * (fb - fc));
            let term3 = c * fa * fb / ((fc - fa) * (fc - fb));
            term1 + term2 + term3
        } else if (fb - fa).abs() > 1e-15 {
            // Secant step
            b - fb * (b - a) / (fb - fa)
        } else {
            0.5 * (a + b)
        };

        let cond1 = {
            let bound = (3.0 * a + b) * 0.25;
            let lo = bound.min(b);
            let hi = bound.max(b);
            !(s > lo && s < hi)
        };
        let cond2 = mflag && (s - b).abs() >= 0.5 * (b - c).abs();
        let cond3 = !mflag && (s - b).abs() >= 0.5 * (c - d).abs();
        let x_tol = 4.0 * f64::EPSILON * b.abs().max(1.0);
        let cond4 = mflag && (b - c).abs() < x_tol;
        let cond5 = !mflag && (c - d).abs() < x_tol;

        let s = if !s.is_finite() || cond1 || cond2 || cond3 || cond4 || cond5 {
            mflag = true;
            0.5 * (a + b)
        } else {
            mflag = false;
            s
        };

        let (fs_val, fs) = eval_residual(f, target, s)?;
        if fs.abs() < best_abs {
            best_x = s;
            best_abs = fs.abs();
        }
        if fs.abs() <= tol || (b - a).abs() <= x_tol {
            return Ok(GoalSeekResult {
                root: s,
                value: fs_val,
                residual: fs.abs(),
                iterations: total_iters,
                method: GoalSeekMethod::BrentFallback,
            });
        }

        d = c;
        c = b;
        fc = fb;

        if (fa > 0.0 && fs < 0.0) || (fa < 0.0 && fs > 0.0) {
            b = s;
            fb = fs;
        } else {
            a = s;
            fa = fs;
        }

        if fa.abs() < fb.abs() {
            std::mem::swap(&mut a, &mut b);
            std::mem::swap(&mut fa, &mut fb);
        }
    }

    Err(GoalSeekError::MaxIterationsExceeded {
        iterations: prior_iters + max_iters,
        best_x,
        best_residual: best_abs,
    })
}

/// Attempts geometric bracket discovery around `center` when Newton stalls without a bracket.
fn discover_bracket<F: FnMut(f64) -> f64>(
    f: &mut F,
    target: f64,
    center: f64,
    g_center: f64,
) -> Option<Bracket> {
    let base = center.abs().max(1.0) * 0.25;
    let mut radius = base;
    for _ in 0..24 {
        let lo = center - radius;
        if let Ok((_, glo)) = eval_residual(f, target, lo) {
            if (glo > 0.0 && g_center < 0.0) || (glo < 0.0 && g_center > 0.0) {
                return Some(Bracket {
                    a: lo,
                    ga: glo,
                    b: center,
                    gb: g_center,
                });
            }
        }
        let hi = center + radius;
        if let Ok((_, ghi)) = eval_residual(f, target, hi) {
            if (ghi > 0.0 && g_center < 0.0) || (ghi < 0.0 && g_center > 0.0) {
                return Some(Bracket {
                    a: center,
                    ga: g_center,
                    b: hi,
                    gb: ghi,
                });
            }
        }
        radius *= 2.0;
        if !radius.is_finite() || radius > 1e10 {
            break;
        }
    }
    None
}

/// Finds `x` such that `f(x) == cfg.target` within `cfg.tolerance`.
///
/// Uses safeguarded finite-difference Newton-Raphson for quadratic local convergence
/// and automatically falls back to Dekker-Brent / bisection on a sign-changing bracket
/// if the derivative vanishes, steps leave the bracket, or Newton stalls/diverges.
pub fn goal_seek<F: FnMut(f64) -> f64>(
    mut f: F,
    cfg: &GoalSeekConfig,
) -> Result<GoalSeekResult, GoalSeekError> {
    if !cfg.target.is_finite() {
        return Err(GoalSeekError::InvalidConfig("target must be finite"));
    }
    if !cfg.initial_guess.is_finite() {
        return Err(GoalSeekError::InvalidConfig("initial_guess must be finite"));
    }
    if !cfg.tolerance.is_finite() || cfg.tolerance <= 0.0 {
        return Err(GoalSeekError::InvalidConfig(
            "tolerance must be positive and finite",
        ));
    }
    if cfg.max_iterations == 0 {
        return Err(GoalSeekError::InvalidConfig(
            "max_iterations must be at least 1",
        ));
    }
    if !cfg.fd_step.is_finite() || cfg.fd_step <= 0.0 {
        return Err(GoalSeekError::InvalidConfig(
            "fd_step must be positive and finite",
        ));
    }

    let mut bracket: Option<Bracket> = None;
    if let Some((lo, hi)) = cfg.bracket {
        if !lo.is_finite() || !hi.is_finite() || (hi - lo).abs() == 0.0 {
            return Err(GoalSeekError::InvalidConfig(
                "bracket endpoints must be distinct finite numbers",
            ));
        }
        let (flo_val, glo) = eval_residual(&mut f, cfg.target, lo)?;
        if glo.abs() <= cfg.tolerance {
            return Ok(GoalSeekResult {
                root: lo,
                value: flo_val,
                residual: glo.abs(),
                iterations: 0,
                method: GoalSeekMethod::ExactInitial,
            });
        }
        let (fhi_val, ghi) = eval_residual(&mut f, cfg.target, hi)?;
        if ghi.abs() <= cfg.tolerance {
            return Ok(GoalSeekResult {
                root: hi,
                value: fhi_val,
                residual: ghi.abs(),
                iterations: 0,
                method: GoalSeekMethod::ExactInitial,
            });
        }
        if (glo > 0.0 && ghi < 0.0) || (glo < 0.0 && ghi > 0.0) {
            bracket = Some(Bracket {
                a: lo,
                ga: glo,
                b: hi,
                gb: ghi,
            });
        }
    }

    let mut x = cfg.initial_guess;
    let (fx0, mut gx) = eval_residual(&mut f, cfg.target, x)?;
    if gx.abs() <= cfg.tolerance {
        return Ok(GoalSeekResult {
            root: x,
            value: fx0,
            residual: gx.abs(),
            iterations: 0,
            method: GoalSeekMethod::ExactInitial,
        });
    }

    let mut best_x = x;
    let mut best_g = gx;
    let mut stall_count = 0usize;
    let mut iters_used = 0usize;

    // Phase 1: Safeguarded finite-difference Newton-Raphson
    while iters_used < cfg.max_iterations {
        let h = cfg.fd_step * (1.0 + x.abs());
        let derivative = match (
            eval_residual(&mut f, cfg.target, x + h),
            eval_residual(&mut f, cfg.target, x - h),
        ) {
            (Ok((_, gp)), Ok((_, gm))) => Some((gp - gm) / (2.0 * h)),
            (Ok((_, gp)), Err(_)) => Some((gp - gx) / h),
            (Err(_), Ok((_, gm))) => Some((gx - gm) / h),
            (Err(_), Err(_)) => None,
        };

        let Some(df) = derivative else {
            break;
        };
        if !df.is_finite() || df.abs() <= 1e-14 {
            break;
        }

        let step = -gx / df;
        if !step.is_finite() || step.abs() > cfg.max_step {
            break;
        }

        let x_next = x + step;
        if !x_next.is_finite() {
            break;
        }
        if let Some(ref b) = bracket {
            if !b.contains(x_next) {
                break;
            }
        }

        iters_used += 1;
        let Ok((fx_next, gx_next)) = eval_residual(&mut f, cfg.target, x_next) else {
            break;
        };

        if gx_next.abs() < best_g.abs() {
            best_x = x_next;
            best_g = gx_next;
        }

        if gx_next.abs() <= cfg.tolerance {
            return Ok(GoalSeekResult {
                root: x_next,
                value: fx_next,
                residual: gx_next.abs(),
                iterations: iters_used,
                method: GoalSeekMethod::NewtonRaphson,
            });
        }

        if let Some(ref mut b) = bracket {
            b.shrink_with(x_next, gx_next);
        } else if (gx > 0.0 && gx_next < 0.0) || (gx < 0.0 && gx_next > 0.0) {
            bracket = Some(Bracket {
                a: x,
                ga: gx,
                b: x_next,
                gb: gx_next,
            });
        }

        if gx_next.abs() >= gx.abs() * 0.99 {
            stall_count += 1;
            if stall_count >= 3 {
                break;
            }
        } else {
            stall_count = 0;
        }

        x = x_next;
        gx = gx_next;
    }

    // Phase 2: Brent / bisection fallback on existing or discovered bracket
    let remaining = cfg.max_iterations.saturating_sub(iters_used);
    if remaining == 0 {
        return Err(GoalSeekError::MaxIterationsExceeded {
            iterations: iters_used,
            best_x,
            best_residual: best_g.abs(),
        });
    }

    let active_bracket = bracket.or_else(|| discover_bracket(&mut f, cfg.target, best_x, best_g));
    if let Some(b) = active_bracket {
        return brent_solve(&mut f, cfg.target, b, cfg.tolerance, remaining, iters_used);
    }

    Err(GoalSeekError::Diverged {
        iterations: iters_used,
        last_x: best_x,
        last_residual: best_g.abs(),
    })
}

// ---------------------------------------------------------------------------
// Bounded 2-Phase Simplex Linear Program Solver (Bland's anti-cycling rule)
// ---------------------------------------------------------------------------

/// Optimization direction for [`LinearProgram`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectiveSense {
    Maximize,
    Minimize,
}

/// Inequality/equality sense for a linear constraint row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstraintSense {
    /// `a_i^T x <= b_i`
    Le,
    /// `a_i^T x >= b_i`
    Ge,
    /// `a_i^T x == b_i`
    Eq,
}

/// Converged optimal primal solution of a [`LinearProgram`].
#[derive(Clone, Debug, PartialEq)]
pub struct LpSolution {
    /// Optimal decision variable values (`x >= 0`).
    pub x: Vec<f64>,
    /// Optimal objective value `c^T x`.
    pub objective: f64,
    /// Total Simplex pivots executed across Phase 1 and Phase 2.
    pub iterations: usize,
}

/// Outcome of [`LinearProgram::solve`].
#[derive(Clone, Debug, PartialEq)]
pub enum LpStatus {
    Optimal(LpSolution),
    Infeasible,
    Unbounded,
    IterationLimit { iterations: usize },
    InvalidProblem(&'static str),
}

/// Linear Program: optimize `c^T x` subject to `A x {<=, >=, ==} b, x >= 0`.
#[derive(Clone, Debug)]
pub struct LinearProgram {
    pub sense: ObjectiveSense,
    pub c: Vec<f64>,
    pub a: Vec<Vec<f64>>,
    pub b: Vec<f64>,
    pub senses: Vec<ConstraintSense>,
    pub max_iterations: usize,
}

impl LinearProgram {
    /// Constructs an LP in standard inequality form: optimize `c^T x` s.t. `A x <= b, x >= 0`.
    pub fn new(sense: ObjectiveSense, c: Vec<f64>, a: Vec<Vec<f64>>, b: Vec<f64>) -> Self {
        let m = b.len();
        Self {
            sense,
            c,
            a,
            b,
            senses: vec![ConstraintSense::Le; m],
            max_iterations: 10_000,
        }
    }

    /// Overrides the per-row constraint senses (`Le`, `Ge`, `Eq`).
    pub fn with_senses(mut self, senses: Vec<ConstraintSense>) -> Self {
        self.senses = senses;
        self
    }

    /// Sets the maximum total Simplex pivots permitted across Phase 1 and Phase 2.
    pub fn with_max_iterations(mut self, max_iterations: usize) -> Self {
        self.max_iterations = max_iterations;
        self
    }

    /// Solves the Linear Program using bounded 2-phase Simplex with Bland's anti-cycling rule.
    pub fn solve(&self) -> LpStatus {
        const EPS: f64 = 1e-9;
        const RATIO_EPS: f64 = 1e-12;

        let n = self.c.len();
        let m = self.b.len();

        if n == 0 {
            return LpStatus::InvalidProblem("objective vector c must be non-empty");
        }
        if self.a.len() != m || self.senses.len() != m {
            return LpStatus::InvalidProblem("A, b, and senses must have identical row counts");
        }
        if self.c.iter().any(|v| !v.is_finite()) || self.b.iter().any(|v| !v.is_finite()) {
            return LpStatus::InvalidProblem("coefficients and RHS must be finite");
        }
        for row in &self.a {
            if row.len() != n {
                return LpStatus::InvalidProblem("every row of A must have length c.len()");
            }
            if row.iter().any(|v| !v.is_finite()) {
                return LpStatus::InvalidProblem("matrix A entries must be finite");
            }
        }
        if self.max_iterations == 0 {
            return LpStatus::InvalidProblem("max_iterations must be at least 1");
        }

        // Handle unconstrained x >= 0 (m == 0)
        if m == 0 {
            let mut unbounded = false;
            for &cj in &self.c {
                let is_improving = match self.sense {
                    ObjectiveSense::Maximize => cj > EPS,
                    ObjectiveSense::Minimize => cj < -EPS,
                };
                if is_improving {
                    unbounded = true;
                    break;
                }
            }
            if unbounded {
                return LpStatus::Unbounded;
            }
            return LpStatus::Optimal(LpSolution {
                x: vec![0.0; n],
                objective: 0.0,
                iterations: 0,
            });
        }

        // Canonicalize constraints so rhs >= 0.
        let mut canon_a = self.a.clone();
        let mut canon_b = self.b.clone();
        let mut canon_senses = self.senses.clone();
        for i in 0..m {
            if canon_b[i] < 0.0 {
                canon_b[i] = -canon_b[i];
                for val in &mut canon_a[i] {
                    *val = -*val;
                }
                canon_senses[i] = match canon_senses[i] {
                    ConstraintSense::Le => ConstraintSense::Ge,
                    ConstraintSense::Ge => ConstraintSense::Le,
                    ConstraintSense::Eq => ConstraintSense::Eq,
                };
            }
        }

        // Assign column indices: [0..n) decision, [n..num_real) slack/surplus, [num_real..num_total) artificial.
        let mut slack_cols: Vec<Option<usize>> = vec![None; m];
        let mut next_col = n;
        for i in 0..m {
            match canon_senses[i] {
                ConstraintSense::Le | ConstraintSense::Ge => {
                    slack_cols[i] = Some(next_col);
                    next_col += 1;
                }
                ConstraintSense::Eq => {}
            }
        }
        let num_real = next_col;

        let mut art_cols: Vec<Option<usize>> = vec![None; m];
        for i in 0..m {
            match canon_senses[i] {
                ConstraintSense::Ge | ConstraintSense::Eq => {
                    art_cols[i] = Some(next_col);
                    next_col += 1;
                }
                ConstraintSense::Le => {}
            }
        }
        let num_total = next_col;
        let has_artificial = num_total > num_real;

        // Build tableau: (m + 1) rows x (num_total + 1) cols.
        let mut tableau = vec![vec![0.0; num_total + 1]; m + 1];
        let mut basis = vec![0usize; m];

        for i in 0..m {
            for j in 0..n {
                tableau[i][j] = canon_a[i][j];
            }
            match canon_senses[i] {
                ConstraintSense::Le => {
                    let s_col = slack_cols[i].unwrap();
                    tableau[i][s_col] = 1.0;
                    basis[i] = s_col;
                }
                ConstraintSense::Ge => {
                    let s_col = slack_cols[i].unwrap();
                    let a_col = art_cols[i].unwrap();
                    tableau[i][s_col] = -1.0;
                    tableau[i][a_col] = 1.0;
                    basis[i] = a_col;
                }
                ConstraintSense::Eq => {
                    let a_col = art_cols[i].unwrap();
                    tableau[i][a_col] = 1.0;
                    basis[i] = a_col;
                }
            }
            tableau[i][num_total] = canon_b[i];
        }

        let mut total_iters = 0usize;

        // Phase 1: minimize sum of artificial variables if any exist.
        if has_artificial {
            for j in num_real..num_total {
                tableau[m][j] = 1.0;
            }
            for i in 0..m {
                if basis[i] >= num_real {
                    for j in 0..=num_total {
                        tableau[m][j] -= tableau[i][j];
                    }
                }
            }

            match simplex_loop(
                &mut tableau,
                &mut basis,
                num_total,
                self.max_iterations,
                &mut total_iters,
                EPS,
                RATIO_EPS,
            ) {
                LoopOutcome::Optimal => {}
                LoopOutcome::Unbounded => return LpStatus::Infeasible,
                LoopOutcome::IterationLimit => {
                    return LpStatus::IterationLimit {
                        iterations: total_iters,
                    };
                }
            }

            // Phase 1 optimal value is w = -tableau[m][num_total].
            let phase1_obj = -tableau[m][num_total];
            if phase1_obj > EPS {
                return LpStatus::Infeasible;
            }

            // Drive any remaining degenerate basic artificial variables out of the basis.
            let mut drop_rows = Vec::new();
            for i in 0..m {
                if basis[i] >= num_real {
                    if let Some(enter) = (0..num_real).find(|&j| tableau[i][j].abs() > EPS) {
                        pivot(&mut tableau, i, enter);
                        basis[i] = enter;
                    } else {
                        drop_rows.push(i);
                    }
                }
            }
            for &r in drop_rows.iter().rev() {
                tableau.remove(r);
                basis.remove(r);
            }
        }

        // Phase 2: strip artificial columns and install original objective.
        let active_m = basis.len();
        let mut p2 = vec![vec![0.0; num_real + 1]; active_m + 1];
        for i in 0..active_m {
            p2[i][..num_real].copy_from_slice(&tableau[i][..num_real]);
            p2[i][num_real] = tableau[i][num_total];
        }

        for j in 0..n {
            p2[active_m][j] = match self.sense {
                ObjectiveSense::Maximize => -self.c[j],
                ObjectiveSense::Minimize => self.c[j],
            };
        }
        // Eliminate basic variables from the Phase 2 objective row.
        for i in 0..active_m {
            let bcol = basis[i];
            let coeff = p2[active_m][bcol];
            if coeff.abs() > 0.0 {
                for j in 0..=num_real {
                    p2[active_m][j] -= coeff * p2[i][j];
                }
            }
        }

        match simplex_loop(
            &mut p2,
            &mut basis,
            num_real,
            self.max_iterations,
            &mut total_iters,
            EPS,
            RATIO_EPS,
        ) {
            LoopOutcome::Optimal => {}
            LoopOutcome::Unbounded => return LpStatus::Unbounded,
            LoopOutcome::IterationLimit => {
                return LpStatus::IterationLimit {
                    iterations: total_iters,
                };
            }
        }

        let mut x = vec![0.0; n];
        for (i, &bcol) in basis.iter().enumerate() {
            if bcol < n {
                let val = p2[i][num_real];
                x[bcol] = if val.abs() <= EPS { 0.0 } else { val };
            }
        }

        let objective: f64 = self.c.iter().zip(x.iter()).map(|(cj, xj)| cj * xj).sum();
        LpStatus::Optimal(LpSolution {
            x,
            objective,
            iterations: total_iters,
        })
    }
}

enum LoopOutcome {
    Optimal,
    Unbounded,
    IterationLimit,
}

fn pivot(tableau: &mut [Vec<f64>], leave_row: usize, enter_col: usize) {
    let piv = tableau[leave_row][enter_col];
    let cols = tableau[leave_row].len();
    for val in &mut tableau[leave_row] {
        *val /= piv;
    }
    let pivot_row = tableau[leave_row].clone();
    for (i, row) in tableau.iter_mut().enumerate() {
        if i == leave_row {
            continue;
        }
        let factor = row[enter_col];
        if factor != 0.0 {
            for j in 0..cols {
                row[j] -= factor * pivot_row[j];
            }
            row[enter_col] = 0.0;
        }
    }
    tableau[leave_row][enter_col] = 1.0;
}

/// Bland's anti-cycling Simplex loop minimizing the objective row `tableau[m]`.
fn simplex_loop(
    tableau: &mut [Vec<f64>],
    basis: &mut [usize],
    active_cols: usize,
    max_iterations: usize,
    total_iters: &mut usize,
    eps: f64,
    ratio_eps: f64,
) -> LoopOutcome {
    let m = basis.len();
    let rhs_col = tableau[0].len() - 1;

    loop {
        // Bland's entering rule: lowest-index variable with strictly negative reduced cost.
        let enter_col = (0..active_cols).find(|&j| tableau[m][j] < -eps);
        let Some(enter) = enter_col else {
            return LoopOutcome::Optimal;
        };

        if *total_iters >= max_iterations {
            return LoopOutcome::IterationLimit;
        }

        // Bland's leaving rule: minimum ratio, breaking ties by smallest basic variable index.
        let mut leave: Option<(usize, f64, usize)> = None;
        for i in 0..m {
            let a_ij = tableau[i][enter];
            if a_ij > eps {
                let rhs = tableau[i][rhs_col].max(0.0);
                let ratio = rhs / a_ij;
                let replace = match leave {
                    None => true,
                    Some((_, best_ratio, best_bvar)) => {
                        ratio < best_ratio - ratio_eps
                            || ((ratio - best_ratio).abs() <= ratio_eps && basis[i] < best_bvar)
                    }
                };
                if replace {
                    leave = Some((i, ratio, basis[i]));
                }
            }
        }

        let Some((leave_row, _, _)) = leave else {
            return LoopOutcome::Unbounded;
        };

        pivot(tableau, leave_row, enter);
        basis[leave_row] = enter;
        *total_iters += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_seek_polynomial_newton_convergence() {
        // Solve x^3 - 2x - 5 = 0 (classic Wilkinson polynomial, root ~ 2.0945514815423265)
        let cfg = GoalSeekConfig::new(0.0, 2.0).with_tolerance(1e-11);
        let res = goal_seek(|x| x * x * x - 2.0 * x - 5.0, &cfg).expect("should converge");
        assert_eq!(res.method, GoalSeekMethod::NewtonRaphson);
        assert!((res.root - 2.094_551_481_542_326_5).abs() < 1e-10);
        assert!(res.residual <= 1e-11);
        assert!(res.iterations <= 10);
    }

    #[test]
    fn goal_seek_financial_irr_convergence() {
        // Cash flows: -1000 at t=0, +300, +420, +680 at t=1,2,3.
        // NPV(r) = -1000 + 300/(1+r) + 420/(1+r)^2 + 680/(1+r)^3 = 0.
        let cash_flows = [-1000.0_f64, 300.0, 420.0, 680.0];
        let npv = |r: f64| -> f64 {
            if r <= -0.9999 {
                return f64::NAN;
            }
            cash_flows
                .iter()
                .enumerate()
                .map(|(t, &cf)| cf / (1.0 + r).powi(t as i32))
                .sum()
        };
        let cfg = GoalSeekConfig::new(0.0, 0.1)
            .with_bracket(0.0, 1.0)
            .with_tolerance(1e-10);
        let res = goal_seek(npv, &cfg).expect("IRR should converge");
        // Verify NPV(irr) == 0 and IRR is around 16.34056%
        assert!(res.residual <= 1e-10);
        assert!((res.root - 0.163_405_617_6).abs() < 1e-6);
    }

    #[test]
    fn goal_seek_brent_fallback_on_flat_derivative_and_nan_guard() {
        // f(x) = (x - 3)^3 has derivative 0 at x = 3; starting at x = 0 with a bracket
        // or starting at x = 0 for f(x) = x^3 - 0.001 where f'(0) = 0 forces Brent fallback.
        let cfg = GoalSeekConfig::new(1.0, 0.0)
            .with_bracket(-2.0, 3.0)
            .with_tolerance(1e-9);
        let res = goal_seek(|x| x * x * x, &cfg).expect("Brent fallback should converge");
        assert_eq!(res.method, GoalSeekMethod::BrentFallback);
        assert!((res.root - 1.0).abs() < 1e-8);

        // NaN guard: function returning NaN at initial guess returns NonFiniteEvaluation
        let nan_err = goal_seek(|_| f64::NAN, &GoalSeekConfig::new(0.0, 1.0));
        assert!(matches!(
            nan_err,
            Err(GoalSeekError::NonFiniteEvaluation { .. })
        ));

        // No real root: x^2 + 1 = 0 must guard against divergence cleanly
        let div_err = goal_seek(
            |x| x * x + 1.0,
            &GoalSeekConfig::new(0.0, 1.0).with_max_iterations(30),
        );
        assert!(matches!(
            div_err,
            Err(GoalSeekError::Diverged { .. }) | Err(GoalSeekError::MaxIterationsExceeded { .. })
        ));
    }

    #[test]
    fn simplex_lp_maximize_optimal() {
        // Maximize 3*x1 + 5*x2
        // Subject to:
        //   x1          <= 4
        //        2*x2   <= 12
        //   3*x1 + 2*x2 <= 18
        //   x1, x2 >= 0
        // Optimal: x1 = 2, x2 = 6, objective = 36
        let lp = LinearProgram::new(
            ObjectiveSense::Maximize,
            vec![3.0, 5.0],
            vec![vec![1.0, 0.0], vec![0.0, 2.0], vec![3.0, 2.0]],
            vec![4.0, 12.0, 18.0],
        );
        match lp.solve() {
            LpStatus::Optimal(sol) => {
                assert!((sol.x[0] - 2.0).abs() < 1e-9);
                assert!((sol.x[1] - 6.0).abs() < 1e-9);
                assert!((sol.objective - 36.0).abs() < 1e-9);
            }
            other => panic!("expected Optimal, got {other:?}"),
        }
    }

    #[test]
    fn simplex_lp_minimize_phase1_negative_rhs() {
        // Minimize 2*x1 + 3*x2
        // Subject to:
        //   -x1 - x2 <= -4   (i.e. x1 + x2 >= 4, triggers Phase 1)
        //   -2*x1 - x2 <= -5 (i.e. 2*x1 + x2 >= 5)
        //   x1, x2 >= 0
        // Optimal: x1 = 4, x2 = 0, objective = 8
        let lp = LinearProgram::new(
            ObjectiveSense::Minimize,
            vec![2.0, 3.0],
            vec![vec![-1.0, -1.0], vec![-2.0, -1.0]],
            vec![-4.0, -5.0],
        );
        match lp.solve() {
            LpStatus::Optimal(sol) => {
                assert!((sol.x[0] - 4.0).abs() < 1e-9);
                assert!((sol.x[1] - 0.0).abs() < 1e-9);
                assert!((sol.objective - 8.0).abs() < 1e-9);
            }
            other => panic!("expected Optimal, got {other:?}"),
        }
    }

    #[test]
    fn simplex_lp_infeasible_and_unbounded() {
        // Infeasible: x1 + x2 <= 2 AND -x1 - x2 <= -5 (i.e. x1 + x2 >= 5)
        let inf_lp = LinearProgram::new(
            ObjectiveSense::Maximize,
            vec![1.0, 1.0],
            vec![vec![1.0, 1.0], vec![-1.0, -1.0]],
            vec![2.0, -5.0],
        );
        assert_eq!(inf_lp.solve(), LpStatus::Infeasible);

        // Unbounded: Maximize x1 + 2*x2 s.t. x1 - x2 <= 1, x1, x2 >= 0 (x2 -> +inf)
        let unb_lp = LinearProgram::new(
            ObjectiveSense::Maximize,
            vec![1.0, 2.0],
            vec![vec![1.0, -1.0]],
            vec![1.0],
        );
        assert_eq!(unb_lp.solve(), LpStatus::Unbounded);
    }

    #[test]
    fn simplex_lp_beale_cycling_instance_terminates_via_bland() {
        // Classic Beale (1955) cycling LP that cycles under Dantzig's rule without Bland's rule:
        // Maximize 0.75*x1 - 20*x2 + 0.5*x3 - 6*x4
        // Subject to:
        //   0.25*x1 - 8*x2 - x3 + 9*x4 <= 0
        //   0.5*x1 - 12*x2 - 0.5*x3 + 3*x4 <= 0
        //   x3 <= 1
        // Optimal objective = 1.25 at x = [1, 0, 1, 0].
        let lp = LinearProgram::new(
            ObjectiveSense::Maximize,
            vec![0.75, -20.0, 0.5, -6.0],
            vec![
                vec![0.25, -8.0, -1.0, 9.0],
                vec![0.5, -12.0, -0.5, 3.0],
                vec![0.0, 0.0, 1.0, 0.0],
            ],
            vec![0.0, 0.0, 1.0],
        )
        .with_max_iterations(100);

        match lp.solve() {
            LpStatus::Optimal(sol) => {
                assert!((sol.objective - 1.25).abs() < 1e-9);
                assert!((sol.x[0] - 1.0).abs() < 1e-9);
                assert!((sol.x[2] - 1.0).abs() < 1e-9);
                assert!(sol.iterations < 100);
            }
            other => panic!("expected Optimal on Beale cycling instance, got {other:?}"),
        }
    }
}
