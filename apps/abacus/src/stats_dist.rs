// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust `#![no_std]` + `alloc` statistics, regression, and probability
//! distributions engine for Abacus.
//!
//! Provides:
//! - Descriptive statistics (`StatsSummary`: mean, median, population & sample
//!   variance/stddev, skewness, quartiles/IQR, Pearson correlation).
//! - Ordinary Least Squares linear (`ols_linear`) and degree-`k` polynomial
//!   regression (`poly_fit`) with `R^2` goodness-of-fit.
//! - Probability distributions: Normal PDF/CDF (Abramowitz & Stegun 7.1.26 `erf`
//!   approximation, max error `< 1.5e-7`), Binomial PMF/CDF, and Student-t
//!   PDF/CDF/critical-value approximation.

use alloc::vec;
use alloc::vec::Vec;
use core::f64::consts::{PI, SQRT_2};

use crate::matrix_linalg::Matrix;

/// Errors returned by statistical and probability calculations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatsError {
    /// Input slice is empty.
    EmptyInput,
    /// Not enough samples for the requested statistic or model degree.
    InsufficientSamples,
    /// Paired slices (`x`, `y`) do not have the same length.
    LengthMismatch,
    /// Design matrix is singular (e.g., all `x` values identical or rank-deficient).
    SingularDesignMatrix,
    /// Distribution parameter is outside its valid domain (e.g., `stddev <= 0`, `p` not in `[0, 1]`, `df <= 0`).
    InvalidParameter,
    /// Input contains NaN or infinity.
    NonFinite,
    /// Variance is zero where non-zero variance is required (e.g., Pearson correlation).
    ZeroVariance,
}

/// Complete descriptive statistics summary for a 1-D dataset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StatsSummary {
    pub count: usize,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub median: f64,
    pub variance_pop: f64,
    pub variance_sample: f64,
    pub stddev_pop: f64,
    pub stddev_sample: f64,
    /// Population moment skewness `m3 / m2^(3/2)` (`0.0` when variance is zero).
    pub skewness: f64,
    pub q1: f64,
    pub q3: f64,
    pub iqr: f64,
}

/// Ordinary Least Squares simple linear regression `y = intercept + slope * x`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinearRegression {
    pub slope: f64,
    pub intercept: f64,
    pub r_squared: f64,
    pub rmse: f64,
}

impl LinearRegression {
    /// Evaluates the fitted line at `x`.
    #[inline]
    pub fn predict(&self, x: f64) -> f64 {
        self.intercept + self.slope * x
    }
}

/// Ordinary Least Squares polynomial regression `y = sum_{j=0}^k coeffs[j] * x^j`.
#[derive(Debug, Clone, PartialEq)]
pub struct PolyRegression {
    /// Coefficients ordered from constant term (`x^0`) to highest degree (`x^k`).
    pub coeffs: Vec<f64>,
    pub r_squared: f64,
    pub rmse: f64,
}

impl PolyRegression {
    /// Evaluates the fitted polynomial at `x` using Horner's method.
    pub fn predict(&self, x: f64) -> f64 {
        let mut acc = 0.0;
        for &c in self.coeffs.iter().rev() {
            acc = acc * x + c;
        }
        acc
    }

    /// Returns the polynomial degree `k`.
    #[inline]
    pub fn degree(&self) -> usize {
        self.coeffs.len().saturating_sub(1)
    }
}

fn validate_finite_slice(data: &[f64]) -> Result<(), StatsError> {
    if data.is_empty() {
        return Err(StatsError::EmptyInput);
    }
    if data.iter().any(|v| !v.is_finite()) {
        return Err(StatsError::NonFinite);
    }
    Ok(())
}

/// Computes the R-7 linearly interpolated quantile `p in [0, 1]` on a non-empty sorted slice.
fn sorted_quantile(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    if n == 1 {
        return sorted[0];
    }
    let idx = p * (n - 1) as f64;
    let lo = libm::floor(idx) as usize;
    let hi = libm::ceil(idx) as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = idx - lo as f64;
        sorted[lo] + frac * (sorted[hi] - sorted[lo])
    }
}

/// Computes a full descriptive statistics summary for `data`.
///
/// For `count == 1`, `variance_sample` and `stddev_sample` are `0.0`.
pub fn summarize(data: &[f64]) -> Result<StatsSummary, StatsError> {
    validate_finite_slice(data)?;
    let n = data.len();
    let nf = n as f64;

    let mut sorted = data.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));

    let min = sorted[0];
    let max = sorted[n - 1];
    let q1 = sorted_quantile(&sorted, 0.25);
    let median = sorted_quantile(&sorted, 0.5);
    let q3 = sorted_quantile(&sorted, 0.75);
    let iqr = q3 - q1;

    let mean = data.iter().copied().sum::<f64>() / nf;
    let mut m2 = 0.0;
    let mut m3 = 0.0;
    for &x in data {
        let d = x - mean;
        let d2 = d * d;
        m2 += d2;
        m3 += d2 * d;
    }

    let variance_pop = m2 / nf;
    let variance_sample = if n > 1 { m2 / (nf - 1.0) } else { 0.0 };
    let stddev_pop = libm::sqrt(variance_pop);
    let stddev_sample = libm::sqrt(variance_sample);
    let skewness = if stddev_pop > 0.0 {
        (m3 / nf) / (stddev_pop * stddev_pop * stddev_pop)
    } else {
        0.0
    };

    Ok(StatsSummary {
        count: n,
        min,
        max,
        mean,
        median,
        variance_pop,
        variance_sample,
        stddev_pop,
        stddev_sample,
        skewness,
        q1,
        q3,
        iqr,
    })
}

/// Arithmetic mean of `data`.
pub fn mean(data: &[f64]) -> Result<f64, StatsError> {
    validate_finite_slice(data)?;
    Ok(data.iter().copied().sum::<f64>() / data.len() as f64)
}

/// Median (50th percentile) of `data`.
pub fn median(data: &[f64]) -> Result<f64, StatsError> {
    validate_finite_slice(data)?;
    let mut sorted = data.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    Ok(sorted_quantile(&sorted, 0.5))
}

/// Quartiles `(Q1, Q2/median, Q3)` using R-7 linear interpolation.
pub fn quartiles(data: &[f64]) -> Result<(f64, f64, f64), StatsError> {
    validate_finite_slice(data)?;
    let mut sorted = data.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    Ok((
        sorted_quantile(&sorted, 0.25),
        sorted_quantile(&sorted, 0.5),
        sorted_quantile(&sorted, 0.75),
    ))
}

/// Interquartile range `Q3 - Q1`.
pub fn iqr(data: &[f64]) -> Result<f64, StatsError> {
    let (q1, _, q3) = quartiles(data)?;
    Ok(q3 - q1)
}

/// Pearson product-moment correlation coefficient `r in [-1, 1]`.
pub fn pearson_correlation(x: &[f64], y: &[f64]) -> Result<f64, StatsError> {
    if x.len() != y.len() {
        return Err(StatsError::LengthMismatch);
    }
    if x.len() < 2 {
        return Err(StatsError::InsufficientSamples);
    }
    validate_finite_slice(x)?;
    validate_finite_slice(y)?;

    let mx = mean(x)?;
    let my = mean(y)?;
    let mut cov = 0.0;
    let mut vx = 0.0;
    let mut vy = 0.0;
    for (&xi, &yi) in x.iter().zip(y.iter()) {
        let dx = xi - mx;
        let dy = yi - my;
        cov += dx * dy;
        vx += dx * dx;
        vy += dy * dy;
    }
    if vx <= 0.0 || vy <= 0.0 {
        return Err(StatsError::ZeroVariance);
    }
    let r = cov / libm::sqrt(vx * vy);
    Ok(r.clamp(-1.0, 1.0))
}

/// Ordinary Least Squares simple linear regression `y = intercept + slope * x`.
pub fn ols_linear(x: &[f64], y: &[f64]) -> Result<LinearRegression, StatsError> {
    if x.len() != y.len() {
        return Err(StatsError::LengthMismatch);
    }
    if x.len() < 2 {
        return Err(StatsError::InsufficientSamples);
    }
    validate_finite_slice(x)?;
    validate_finite_slice(y)?;

    let mx = mean(x)?;
    let my = mean(y)?;
    let mut sxx = 0.0;
    let mut sxy = 0.0;
    for (&xi, &yi) in x.iter().zip(y.iter()) {
        let dx = xi - mx;
        sxx += dx * dx;
        sxy += dx * (yi - my);
    }
    if sxx <= 1e-24 {
        return Err(StatsError::SingularDesignMatrix);
    }
    let slope = sxy / sxx;
    let intercept = my - slope * mx;

    let mut ss_res = 0.0;
    let mut ss_tot = 0.0;
    for (&xi, &yi) in x.iter().zip(y.iter()) {
        let pred = intercept + slope * xi;
        let err = yi - pred;
        ss_res += err * err;
        let dy = yi - my;
        ss_tot += dy * dy;
    }
    let r_squared = compute_r_squared(ss_res, ss_tot);
    let rmse = libm::sqrt(ss_res / x.len() as f64);

    Ok(LinearRegression {
        slope,
        intercept,
        r_squared,
        rmse,
    })
}

/// Ordinary Least Squares degree-`k` polynomial regression solved via normal
/// equations `(V^T V) c = V^T y` using `Matrix::solve`.
pub fn poly_fit(x: &[f64], y: &[f64], degree: usize) -> Result<PolyRegression, StatsError> {
    if x.len() != y.len() {
        return Err(StatsError::LengthMismatch);
    }
    let m = degree.checked_add(1).ok_or(StatsError::InvalidParameter)?;
    if x.len() < m {
        return Err(StatsError::InsufficientSamples);
    }
    validate_finite_slice(x)?;
    validate_finite_slice(y)?;

    // Build normal matrix A = V^T V (m x m) and right-hand side b = V^T y (m).
    // A[r, c] = sum_i x_i^(r + c), b[r] = sum_i x_i^r * y_i.
    let max_pow = 2 * degree;
    let mut pow_sums = vec![0.0; max_pow + 1];
    let mut rhs = vec![0.0; m];

    for (&xi, &yi) in x.iter().zip(y.iter()) {
        let mut p = 1.0;
        for k in 0..=max_pow {
            pow_sums[k] += p;
            if k < m {
                rhs[k] += p * yi;
            }
            p *= xi;
        }
    }

    let mut normal_data = vec![0.0; m * m];
    for r in 0..m {
        for c in 0..m {
            normal_data[r * m + c] = pow_sums[r + c];
        }
    }
    let normal_mat = Matrix::new(m, m, normal_data).map_err(|_| StatsError::NonFinite)?;
    let coeffs = normal_mat
        .solve(&rhs)
        .map_err(|_| StatsError::SingularDesignMatrix)?;

    let poly = PolyRegression {
        coeffs,
        r_squared: 0.0,
        rmse: 0.0,
    };

    let my = mean(y)?;
    let mut ss_res = 0.0;
    let mut ss_tot = 0.0;
    for (&xi, &yi) in x.iter().zip(y.iter()) {
        let err = yi - poly.predict(xi);
        ss_res += err * err;
        let dy = yi - my;
        ss_tot += dy * dy;
    }

    let r_squared = compute_r_squared(ss_res, ss_tot);
    let rmse = libm::sqrt(ss_res / x.len() as f64);

    Ok(PolyRegression {
        coeffs: poly.coeffs,
        r_squared,
        rmse,
    })
}

#[inline]
fn compute_r_squared(ss_res: f64, ss_tot: f64) -> f64 {
    if ss_tot <= 1e-24 {
        if ss_res <= 1e-24 { 1.0 } else { 0.0 }
    } else {
        1.0 - (ss_res / ss_tot)
    }
}

/// Error function `erf(x)` via Abramowitz & Stegun formula 7.1.26.
///
/// Maximum absolute error is guaranteed `< 1.5e-7` for all real `x`.
pub fn erf_approx(x: f64) -> f64 {
    const A1: f64 = 0.254_829_592;
    const A2: f64 = -0.284_496_736;
    const A3: f64 = 1.421_413_741;
    const A4: f64 = -1.453_152_027;
    const A5: f64 = 1.061_405_429;
    const P: f64 = 0.327_591_1;

    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let ax = libm::fabs(x);
    let t = 1.0 / (1.0 + P * ax);
    let poly = (((((A5 * t + A4) * t) + A3) * t + A2) * t + A1) * t;
    let y = 1.0 - poly * libm::exp(-ax * ax);
    sign * y
}

/// Standard normal probability density function `phi(x)`.
#[inline]
pub fn standard_normal_pdf(x: f64) -> f64 {
    libm::exp(-0.5 * x * x) / libm::sqrt(2.0 * PI)
}

/// Standard normal cumulative distribution function `Phi(x)`.
#[inline]
pub fn standard_normal_cdf(x: f64) -> f64 {
    0.5 * (1.0 + erf_approx(x / SQRT_2))
}

/// Normal probability density function `N(mean, stddev^2)` at `x`.
pub fn normal_pdf(x: f64, mean: f64, stddev: f64) -> Result<f64, StatsError> {
    if !x.is_finite() || !mean.is_finite() || !stddev.is_finite() {
        return Err(StatsError::NonFinite);
    }
    if stddev <= 0.0 {
        return Err(StatsError::InvalidParameter);
    }
    let z = (x - mean) / stddev;
    Ok(standard_normal_pdf(z) / stddev)
}

/// Normal cumulative distribution function `N(mean, stddev^2)` at `x`.
pub fn normal_cdf(x: f64, mean: f64, stddev: f64) -> Result<f64, StatsError> {
    if !x.is_finite() || !mean.is_finite() || !stddev.is_finite() {
        return Err(StatsError::NonFinite);
    }
    if stddev <= 0.0 {
        return Err(StatsError::InvalidParameter);
    }
    let z = (x - mean) / stddev;
    Ok(standard_normal_cdf(z))
}

/// Inverse standard normal CDF (probit function) via Acklam's rational approximation.
pub fn standard_normal_inv_cdf(p: f64) -> Result<f64, StatsError> {
    if !p.is_finite() || p <= 0.0 || p >= 1.0 {
        return Err(StatsError::InvalidParameter);
    }
    const A: [f64; 6] = [
        -3.969_683_028_665_376e1,
        2.209_460_984_245_205e2,
        -2.759_285_104_469_687e2,
        1.383_577_518_672_690e2,
        -3.066_479_806_614_716e1,
        2.506_628_277_459_239e0,
    ];
    const B: [f64; 5] = [
        -5.447_609_879_822_406e1,
        1.615_858_368_580_409e2,
        -1.556_989_798_598_866e2,
        6.680_131_188_771_972e1,
        -1.328_068_155_288_572e1,
    ];
    const C: [f64; 6] = [
        -7.784_894_002_430_293e-3,
        -3.223_964_580_411_365e-1,
        -2.400_758_277_161_838e0,
        -2.549_732_539_343_734e0,
        4.374_664_141_464_968e0,
        2.938_163_982_698_783e0,
    ];
    const D: [f64; 4] = [
        7.784_695_709_041_462e-3,
        3.224_671_290_700_398e-1,
        2.445_134_137_142_996e0,
        3.754_408_661_907_416e0,
    ];
    const P_LOW: f64 = 0.02425;
    const P_HIGH: f64 = 1.0 - P_LOW;

    let z = if p < P_LOW {
        let q = libm::sqrt(-2.0 * libm::log(p));
        (((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    } else if p <= P_HIGH {
        let q = p - 0.5;
        let r = q * q;
        (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q
            / (((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0)
    } else {
        let q = libm::sqrt(-2.0 * libm::log(1.0 - p));
        -(((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    };
    Ok(z)
}

/// Binomial probability mass function `P(X = k)` for `X ~ Binomial(n, p)`.
///
/// Computed in log-space via `libm::lgamma` to avoid factorial overflow for large `n`.
pub fn binomial_pmf(k: u64, n: u64, p: f64) -> Result<f64, StatsError> {
    if !p.is_finite() || p < 0.0 || p > 1.0 {
        return Err(StatsError::InvalidParameter);
    }
    if k > n {
        return Ok(0.0);
    }
    if p == 0.0 {
        return Ok(if k == 0 { 1.0 } else { 0.0 });
    }
    if p == 1.0 {
        return Ok(if k == n { 1.0 } else { 0.0 });
    }

    let nf = n as f64;
    let kf = k as f64;
    let log_comb = libm::lgamma(nf + 1.0) - libm::lgamma(kf + 1.0) - libm::lgamma(nf - kf + 1.0);
    let log_prob = log_comb + kf * libm::log(p) + (nf - kf) * libm::log(1.0 - p);
    Ok(libm::exp(log_prob))
}

/// Binomial cumulative distribution function `P(X <= k)` for `X ~ Binomial(n, p)`.
pub fn binomial_cdf(k: u64, n: u64, p: f64) -> Result<f64, StatsError> {
    if !p.is_finite() || p < 0.0 || p > 1.0 {
        return Err(StatsError::InvalidParameter);
    }
    if k >= n {
        return Ok(1.0);
    }
    let mut sum = 0.0;
    for i in 0..=k {
        sum += binomial_pmf(i, n, p)?;
    }
    Ok(sum.clamp(0.0, 1.0))
}

/// Student-t probability density function with `df > 0` degrees of freedom.
pub fn student_t_pdf(t: f64, df: f64) -> Result<f64, StatsError> {
    if !t.is_finite() || !df.is_finite() {
        return Err(StatsError::NonFinite);
    }
    if df <= 0.0 {
        return Err(StatsError::InvalidParameter);
    }
    let log_norm = libm::lgamma(0.5 * (df + 1.0))
        - libm::lgamma(0.5 * df)
        - 0.5 * libm::log(df * PI);
    let log_body = -0.5 * (df + 1.0) * libm::log(1.0 + (t * t) / df);
    Ok(libm::exp(log_norm + log_body))
}

/// Student-t cumulative distribution function `P(T <= t)` with `df > 0` degrees of freedom.
///
/// Uses the regularized incomplete beta function `I_x(df/2, 1/2)` evaluated via
/// Lentz's continued fraction.
pub fn student_t_cdf(t: f64, df: f64) -> Result<f64, StatsError> {
    if !t.is_finite() || !df.is_finite() {
        return Err(StatsError::NonFinite);
    }
    if df <= 0.0 {
        return Err(StatsError::InvalidParameter);
    }
    if t == 0.0 {
        return Ok(0.5);
    }
    let x = df / (df + t * t);
    let ibeta = regularized_incomplete_beta(0.5 * df, 0.5, x);
    let cdf = if t > 0.0 {
        1.0 - 0.5 * ibeta
    } else {
        0.5 * ibeta
    };
    Ok(cdf.clamp(0.0, 1.0))
}

/// One-sided Student-t critical value `t` such that `P(T <= t) = p` for `p in (0, 1)`.
///
/// Uses a Cornish-Fisher asymptotic expansion for the initial guess followed by
/// safeguarded Newton-Raphson refinement against `student_t_cdf` / `student_t_pdf`.
pub fn student_t_critical(p: f64, df: f64) -> Result<f64, StatsError> {
    if !p.is_finite() || !df.is_finite() {
        return Err(StatsError::NonFinite);
    }
    if p <= 0.0 || p >= 1.0 || df <= 0.0 {
        return Err(StatsError::InvalidParameter);
    }
    if libm::fabs(p - 0.5) < 1e-15 {
        return Ok(0.0);
    }
    // Exact closed-form for df = 1 (Cauchy) and df = 2.
    if libm::fabs(df - 1.0) < 1e-12 {
        return Ok(libm::tan(PI * (p - 0.5)));
    }
    if libm::fabs(df - 2.0) < 1e-12 {
        let a = 2.0 * p - 1.0;
        return Ok(a * libm::sqrt(2.0 / (1.0 - a * a)));
    }

    // Symmetry: solve for upper tail q >= 0.5 and apply sign at the end.
    let (q, sign) = if p > 0.5 { (p, 1.0) } else { (1.0 - p, -1.0) };
    let z = standard_normal_inv_cdf(q)?;

    // Cornish-Fisher initial approximation.
    let z2 = z * z;
    let z3 = z2 * z;
    let z5 = z3 * z2;
    let g1 = (z3 + z) / 4.0;
    let g2 = (5.0 * z5 + 16.0 * z3 + 3.0 * z) / 96.0;
    let mut t = z + g1 / df + g2 / (df * df);
    if !t.is_finite() || t <= 0.0 {
        t = z.max(0.1);
    }

    // Establish a safe bracket [lo, hi] where cdf(lo) <= q <= cdf(hi).
    let mut lo = 0.0;
    let mut hi = t.max(1.0);
    while student_t_cdf(hi, df)? < q {
        lo = hi;
        hi *= 2.0;
        if hi > 1e12 {
            break;
        }
    }

    // Safeguarded Newton-Raphson + bisection fallback.
    for _ in 0..64 {
        let f = student_t_cdf(t, df)? - q;
        if libm::fabs(f) < 1e-11 {
            break;
        }
        if f < 0.0 {
            lo = t;
        } else {
            hi = t;
        }
        let pdf = student_t_pdf(t, df)?;
        let next = if pdf > 1e-18 { t - f / pdf } else { 0.5 * (lo + hi) };
        if next > lo && next < hi {
            t = next;
        } else {
            t = 0.5 * (lo + hi);
        }
        if hi - lo <= 1e-11 * (1.0 + libm::fabs(t)) {
            break;
        }
    }

    Ok(sign * t)
}

/// Two-tailed Student-t critical value `t_{1 - alpha/2, df}` for significance level `alpha in (0, 1)`.
pub fn student_t_critical_two_tailed(alpha: f64, df: f64) -> Result<f64, StatsError> {
    if !alpha.is_finite() || alpha <= 0.0 || alpha >= 1.0 {
        return Err(StatsError::InvalidParameter);
    }
    student_t_critical(1.0 - 0.5 * alpha, df)
}

/// Regularized incomplete beta function `I_x(a, b)` for `a > 0, b > 0, x in [0, 1]`.
fn regularized_incomplete_beta(a: f64, b: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let ln_bt = libm::lgamma(a + b) - libm::lgamma(a) - libm::lgamma(b)
        + a * libm::log(x)
        + b * libm::log(1.0 - x);
    let bt = libm::exp(ln_bt);

    if x < (a + 1.0) / (a + b + 2.0) {
        bt * beta_cf(a, b, x) / a
    } else {
        1.0 - bt * beta_cf(b, a, 1.0 - x) / b
    }
}

/// Modified Lentz's algorithm for the incomplete beta continued fraction.
fn beta_cf(a: f64, b: f64, x: f64) -> f64 {
    const MAX_ITER: usize = 200;
    const EPS: f64 = 3e-12;
    const FPMIN: f64 = 1e-30;

    let qab = a + b;
    let qap = a + 1.0;
    let qam = a - 1.0;

    let mut c = 1.0;
    let mut d = 1.0 - qab * x / qap;
    if libm::fabs(d) < FPMIN {
        d = FPMIN;
    }
    d = 1.0 / d;
    let mut h = d;

    for m in 1..=MAX_ITER {
        let mf = m as f64;
        let m2 = 2.0 * mf;

        // Even step.
        let aa_even = mf * (b - mf) * x / ((qam + m2) * (a + m2));
        d = 1.0 + aa_even * d;
        if libm::fabs(d) < FPMIN {
            d = FPMIN;
        }
        c = 1.0 + aa_even / c;
        if libm::fabs(c) < FPMIN {
            c = FPMIN;
        }
        d = 1.0 / d;
        h *= d * c;

        // Odd step.
        let aa_odd = -(a + mf) * (qab + mf) * x / ((a + m2) * (qap + m2));
        d = 1.0 + aa_odd * d;
        if libm::fabs(d) < FPMIN {
            d = FPMIN;
        }
        c = 1.0 + aa_odd / c;
        if libm::fabs(c) < FPMIN {
            c = FPMIN;
        }
        d = 1.0 / d;
        let del = d * c;
        h *= del;

        if libm::fabs(del - 1.0) < EPS {
            break;
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptive_stats_and_pearson() {
        let data = [2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0];
        let s = summarize(&data).unwrap();
        assert_eq!(s.count, 8);
        assert!(libm::fabs(s.mean - 5.0) < 1e-12);
        assert!(libm::fabs(s.median - 4.5) < 1e-12);
        assert!(libm::fabs(s.variance_pop - 4.0) < 1e-12);
        assert!(libm::fabs(s.stddev_pop - 2.0) < 1e-12);
        assert!(libm::fabs(s.variance_sample - (32.0 / 7.0)) < 1e-12);
        assert!(libm::fabs(s.stddev_sample - libm::sqrt(32.0 / 7.0)) < 1e-12);
        assert!(libm::fabs(s.q1 - 4.0) < 1e-12);
        assert!(libm::fabs(s.q3 - 5.5) < 1e-12);
        assert!(libm::fabs(s.iqr - 1.5) < 1e-12);
        assert!(s.skewness > 0.0);

        let x = [1.0, 2.0, 3.0, 4.0, 5.0];
        let y_pos = [2.0, 4.0, 6.0, 8.0, 10.0];
        let y_neg = [10.0, 8.0, 6.0, 4.0, 2.0];
        assert!(libm::fabs(pearson_correlation(&x, &y_pos).unwrap() - 1.0) < 1e-12);
        assert!(libm::fabs(pearson_correlation(&x, &y_neg).unwrap() + 1.0) < 1e-12);
    }

    #[test]
    fn ols_linear_and_poly_fit_perfect_r_squared() {
        // Exact line y = 3.5 + 2.25 * x
        let x = [-2.0, -1.0, 0.0, 1.0, 2.0, 3.0];
        let y: Vec<f64> = x.iter().map(|&v| 3.5 + 2.25 * v).collect();
        let lin = ols_linear(&x, &y).unwrap();
        assert!(libm::fabs(lin.intercept - 3.5) < 1e-12);
        assert!(libm::fabs(lin.slope - 2.25) < 1e-12);
        assert!(libm::fabs(lin.r_squared - 1.0) < 1e-12);
        assert!(lin.rmse < 1e-12);

        // Exact cubic y = 1.0 - 2.0*x + 0.5*x^2 + 3.0*x^3
        let y_poly: Vec<f64> = x
            .iter()
            .map(|&v| 1.0 - 2.0 * v + 0.5 * v * v + 3.0 * v * v * v)
            .collect();
        let fit = poly_fit(&x, &y_poly, 3).unwrap();
        assert_eq!(fit.degree(), 3);
        assert!(libm::fabs(fit.coeffs[0] - 1.0) < 1e-10);
        assert!(libm::fabs(fit.coeffs[1] + 2.0) < 1e-10);
        assert!(libm::fabs(fit.coeffs[2] - 0.5) < 1e-10);
        assert!(libm::fabs(fit.coeffs[3] - 3.0) < 1e-10);
        assert!(libm::fabs(fit.r_squared - 1.0) < 1e-12);
        assert!(libm::fabs(fit.predict(2.0) - y_poly[4]) < 1e-10);
    }

    #[test]
    fn normal_pdf_and_cdf_accuracy() {
        // Standard normal CDF benchmarks.
        assert!(libm::fabs(standard_normal_cdf(0.0) - 0.5) < 1e-7);
        assert!(libm::fabs(standard_normal_cdf(1.96) - 0.975_002_1) < 2e-6);
        assert!(libm::fabs(standard_normal_cdf(-1.96) - 0.024_997_9) < 2e-6);
        assert!(libm::fabs(standard_normal_cdf(1.0) - 0.841_344_7) < 2e-6);

        // General normal N(10, 2^2).
        let cdf_mid = normal_cdf(10.0, 10.0, 2.0).unwrap();
        assert!(libm::fabs(cdf_mid - 0.5) < 1e-7);
        let pdf_mid = normal_pdf(10.0, 10.0, 2.0).unwrap();
        assert!(libm::fabs(pdf_mid - (1.0 / (2.0 * libm::sqrt(2.0 * PI)))) < 1e-12);

        // Invalid stddev rejected.
        assert_eq!(normal_cdf(0.0, 0.0, 0.0), Err(StatsError::InvalidParameter));
        assert_eq!(normal_pdf(0.0, 0.0, -1.0), Err(StatsError::InvalidParameter));
    }

    #[test]
    fn binomial_pmf_and_cdf() {
        // Binomial(n=10, p=0.5): P(X=5) = 252 / 1024 = 0.24609375
        let pmf5 = binomial_pmf(5, 10, 0.5).unwrap();
        assert!(libm::fabs(pmf5 - 252.0 / 1024.0) < 1e-12);

        // Symmetry: CDF(4) + CDF(5) for n=10, p=0.5 => P(X<=5) = 638/1024
        let cdf5 = binomial_cdf(5, 10, 0.5).unwrap();
        assert!(libm::fabs(cdf5 - 638.0 / 1024.0) < 1e-12);
        assert_eq!(binomial_cdf(10, 10, 0.5).unwrap(), 1.0);

        // Edge cases.
        assert_eq!(binomial_pmf(0, 5, 0.0).unwrap(), 1.0);
        assert_eq!(binomial_pmf(5, 5, 1.0).unwrap(), 1.0);
        assert_eq!(binomial_pmf(6, 5, 0.5).unwrap(), 0.0);
        assert_eq!(binomial_pmf(1, 5, 1.5), Err(StatsError::InvalidParameter));
    }

    #[test]
    fn student_t_cdf_and_critical_values() {
        assert!(libm::fabs(student_t_cdf(0.0, 10.0).unwrap() - 0.5) < 1e-12);

        // Known critical values (two-tailed alpha = 0.05 -> p = 0.975):
        // df = 1:  12.7062047364
        // df = 2:   4.3026527299
        // df = 10:  2.2281388519
        // df = 30:  2.0422724563
        let t1 = student_t_critical_two_tailed(0.05, 1.0).unwrap();
        assert!(libm::fabs(t1 - 12.706_204_736_4) < 1e-6, "t1={t1}");

        let t2 = student_t_critical_two_tailed(0.05, 2.0).unwrap();
        assert!(libm::fabs(t2 - 4.302_652_729_9) < 1e-6, "t2={t2}");

        let t10 = student_t_critical_two_tailed(0.05, 10.0).unwrap();
        assert!(libm::fabs(t10 - 2.228_138_851_9) < 1e-6, "t10={t10}");

        let t30 = student_t_critical_two_tailed(0.05, 30.0).unwrap();
        assert!(libm::fabs(t30 - 2.042_272_456_3) < 1e-6, "t30={t30}");

        // Round-trip: CDF(t10, 10) == 0.975 and CDF(-t10, 10) == 0.025.
        assert!(libm::fabs(student_t_cdf(t10, 10.0).unwrap() - 0.975) < 1e-8);
        assert!(libm::fabs(student_t_cdf(-t10, 10.0).unwrap() - 0.025) < 1e-8);
    }
}
