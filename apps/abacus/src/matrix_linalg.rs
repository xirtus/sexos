// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust `#![no_std]` + `alloc` dense linear algebra engine for Abacus.
//!
//! Provides dense `Matrix` arithmetic, partial-pivoting LU decomposition,
//! exact determinant, linear system solver (`Ax = b`), matrix inverse with
//! singular-matrix detection, dominant eigenpair via power iteration, and a
//! Jacobi symmetric eigensolver.

use alloc::vec;
use alloc::vec::Vec;

/// Default numerical tolerance for pivot singularity and convergence checks.
pub const DEFAULT_TOL: f64 = 1e-12;

/// Errors returned by matrix and linear algebra operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinAlgError {
    /// Matrix dimensions do not agree for the requested operation.
    DimensionMismatch,
    /// Operation requires a square matrix.
    NotSquare,
    /// Matrix is singular (or numerically rank-deficient).
    SingularMatrix,
    /// Matrix is not symmetric within tolerance.
    NotSymmetric,
    /// Matrix dimension is zero or data length does not match `rows * cols`.
    InvalidDimension,
    /// Iterative solver did not converge within the allowed iterations.
    ConvergenceFailed,
    /// Input or intermediate value is NaN or infinite.
    NonFinite,
}

/// Row-major dense `f64` matrix (`rows x cols`).
#[derive(Debug, Clone, PartialEq)]
pub struct Matrix {
    rows: usize,
    cols: usize,
    data: Vec<f64>,
}

/// Partial-pivoting LU factorization `P * A = L * U`.
///
/// `l` is unit lower-triangular, `u` is upper-triangular, `perm[i]` records the
/// original row index placed at row `i`, and `parity` is `+1` for an even number
/// of row swaps or `-1` for an odd number of row swaps.
#[derive(Debug, Clone, PartialEq)]
pub struct LuDecomposition {
    pub l: Matrix,
    pub u: Matrix,
    pub perm: Vec<usize>,
    pub parity: i8,
}

/// Eigendecomposition of a real symmetric matrix `A = V * diag(eigenvalues) * V^T`.
///
/// `eigenvalues` are sorted in descending order and column `j` of `eigenvectors`
/// is the unit-length eigenvector corresponding to `eigenvalues[j]`.
#[derive(Debug, Clone, PartialEq)]
pub struct EigenDecomposition {
    pub eigenvalues: Vec<f64>,
    pub eigenvectors: Matrix,
}

impl Matrix {
    /// Creates a new `rows x cols` matrix from row-major `data`.
    pub fn new(rows: usize, cols: usize, data: Vec<f64>) -> Result<Self, LinAlgError> {
        if rows == 0 || cols == 0 {
            return Err(LinAlgError::InvalidDimension);
        }
        let expected = rows.checked_mul(cols).ok_or(LinAlgError::InvalidDimension)?;
        if data.len() != expected {
            return Err(LinAlgError::InvalidDimension);
        }
        if data.iter().any(|v| !v.is_finite()) {
            return Err(LinAlgError::NonFinite);
        }
        Ok(Self { rows, cols, data })
    }

    /// Creates a `rows x cols` matrix filled with zeros.
    pub fn zeros(rows: usize, cols: usize) -> Result<Self, LinAlgError> {
        if rows == 0 || cols == 0 {
            return Err(LinAlgError::InvalidDimension);
        }
        let len = rows.checked_mul(cols).ok_or(LinAlgError::InvalidDimension)?;
        Ok(Self {
            rows,
            cols,
            data: vec![0.0; len],
        })
    }

    /// Creates an `n x n` identity matrix.
    pub fn identity(n: usize) -> Result<Self, LinAlgError> {
        let mut m = Self::zeros(n, n)?;
        for i in 0..n {
            m.data[i * n + i] = 1.0;
        }
        Ok(m)
    }

    /// Creates a matrix from a slice of equal-length rows.
    pub fn from_rows(rows_data: &[&[f64]]) -> Result<Self, LinAlgError> {
        let rows = rows_data.len();
        if rows == 0 {
            return Err(LinAlgError::InvalidDimension);
        }
        let cols = rows_data[0].len();
        if cols == 0 {
            return Err(LinAlgError::InvalidDimension);
        }
        let mut data = Vec::with_capacity(rows.checked_mul(cols).ok_or(LinAlgError::InvalidDimension)?);
        for row in rows_data {
            if row.len() != cols {
                return Err(LinAlgError::InvalidDimension);
            }
            for &v in *row {
                if !v.is_finite() {
                    return Err(LinAlgError::NonFinite);
                }
                data.push(v);
            }
        }
        Ok(Self { rows, cols, data })
    }

    #[inline]
    pub fn rows(&self) -> usize {
        self.rows
    }

    #[inline]
    pub fn cols(&self) -> usize {
        self.cols
    }

    #[inline]
    pub fn is_square(&self) -> bool {
        self.rows == self.cols
    }

    #[inline]
    pub fn as_slice(&self) -> &[f64] {
        &self.data
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [f64] {
        &mut self.data
    }

    #[inline]
    pub fn get(&self, r: usize, c: usize) -> Option<f64> {
        if r < self.rows && c < self.cols {
            Some(self.data[r * self.cols + c])
        } else {
            None
        }
    }

    #[inline]
    pub fn set(&mut self, r: usize, c: usize, val: f64) -> Result<(), LinAlgError> {
        if !val.is_finite() {
            return Err(LinAlgError::NonFinite);
        }
        if r < self.rows && c < self.cols {
            self.data[r * self.cols + c] = val;
            Ok(())
        } else {
            Err(LinAlgError::DimensionMismatch)
        }
    }

    /// Element-wise matrix addition `self + rhs`.
    pub fn add(&self, rhs: &Self) -> Result<Self, LinAlgError> {
        if self.rows != rhs.rows || self.cols != rhs.cols {
            return Err(LinAlgError::DimensionMismatch);
        }
        let mut data = Vec::with_capacity(self.data.len());
        for (&a, &b) in self.data.iter().zip(rhs.data.iter()) {
            let v = a + b;
            if !v.is_finite() {
                return Err(LinAlgError::NonFinite);
            }
            data.push(v);
        }
        Ok(Self {
            rows: self.rows,
            cols: self.cols,
            data,
        })
    }

    /// Element-wise matrix subtraction `self - rhs`.
    pub fn sub(&self, rhs: &Self) -> Result<Self, LinAlgError> {
        if self.rows != rhs.rows || self.cols != rhs.cols {
            return Err(LinAlgError::DimensionMismatch);
        }
        let mut data = Vec::with_capacity(self.data.len());
        for (&a, &b) in self.data.iter().zip(rhs.data.iter()) {
            let v = a - b;
            if !v.is_finite() {
                return Err(LinAlgError::NonFinite);
            }
            data.push(v);
        }
        Ok(Self {
            rows: self.rows,
            cols: self.cols,
            data,
        })
    }

    /// Scalar multiplication `scalar * self`.
    pub fn scale(&self, scalar: f64) -> Result<Self, LinAlgError> {
        if !scalar.is_finite() {
            return Err(LinAlgError::NonFinite);
        }
        let mut data = Vec::with_capacity(self.data.len());
        for &a in &self.data {
            let v = a * scalar;
            if !v.is_finite() {
                return Err(LinAlgError::NonFinite);
            }
            data.push(v);
        }
        Ok(Self {
            rows: self.rows,
            cols: self.cols,
            data,
        })
    }

    /// Matrix multiplication `self * rhs`.
    pub fn mul(&self, rhs: &Self) -> Result<Self, LinAlgError> {
        if self.cols != rhs.rows {
            return Err(LinAlgError::DimensionMismatch);
        }
        let m = self.rows;
        let k = self.cols;
        let n = rhs.cols;
        let mut out = vec![0.0; m * n];
        for i in 0..m {
            let a_row = i * k;
            let c_row = i * n;
            for p in 0..k {
                let a_ip = self.data[a_row + p];
                if a_ip == 0.0 {
                    continue;
                }
                let b_row = p * n;
                for j in 0..n {
                    out[c_row + j] += a_ip * rhs.data[b_row + j];
                }
            }
        }
        if out.iter().any(|v| !v.is_finite()) {
            return Err(LinAlgError::NonFinite);
        }
        Ok(Self {
            rows: m,
            cols: n,
            data: out,
        })
    }

    /// Matrix-vector multiplication `self * v`.
    pub fn mul_vec(&self, v: &[f64]) -> Result<Vec<f64>, LinAlgError> {
        if self.cols != v.len() {
            return Err(LinAlgError::DimensionMismatch);
        }
        if v.iter().any(|x| !x.is_finite()) {
            return Err(LinAlgError::NonFinite);
        }
        let mut out = vec![0.0; self.rows];
        for i in 0..self.rows {
            let row = i * self.cols;
            let mut sum = 0.0;
            for j in 0..self.cols {
                sum += self.data[row + j] * v[j];
            }
            if !sum.is_finite() {
                return Err(LinAlgError::NonFinite);
            }
            out[i] = sum;
        }
        Ok(out)
    }

    /// Returns the transpose `self^T`.
    pub fn transpose(&self) -> Self {
        let mut data = vec![0.0; self.rows * self.cols];
        for r in 0..self.rows {
            for c in 0..self.cols {
                data[c * self.rows + r] = self.data[r * self.cols + c];
            }
        }
        Self {
            rows: self.cols,
            cols: self.rows,
            data,
        }
    }

    /// Returns the Frobenius norm `sqrt(sum(a_ij^2))`.
    pub fn frobenius_norm(&self) -> f64 {
        let sum_sq: f64 = self.data.iter().map(|&x| x * x).sum();
        libm::sqrt(sum_sq)
    }

    /// Returns the infinity (max-absolute-entry) norm `max(|a_ij|)`.
    pub fn max_abs(&self) -> f64 {
        let mut m = 0.0f64;
        for &v in &self.data {
            let a = libm::fabs(v);
            if a > m {
                m = a;
            }
        }
        m
    }

    /// Checks whether two matrices have identical shape and element-wise difference `<= tol`.
    pub fn approx_eq(&self, other: &Self, tol: f64) -> bool {
        if self.rows != other.rows || self.cols != other.cols {
            return false;
        }
        self.data
            .iter()
            .zip(other.data.iter())
            .all(|(&a, &b)| libm::fabs(a - b) <= tol)
    }

    /// Partial-pivoting LU decomposition `P * A = L * U`.
    ///
    /// Returns `Err(LinAlgError::SingularMatrix)` if any pivot is below
    /// `DEFAULT_TOL * max(1.0, max_abs(A))`.
    pub fn lu_decompose(&self) -> Result<LuDecomposition, LinAlgError> {
        if !self.is_square() {
            return Err(LinAlgError::NotSquare);
        }
        let n = self.rows;
        let scale = {
            let m = self.max_abs();
            if m > 1.0 { m } else { 1.0 }
        };
        let pivot_tol = DEFAULT_TOL * scale;

        let mut u = self.data.clone();
        let mut l = vec![0.0; n * n];
        for i in 0..n {
            l[i * n + i] = 1.0;
        }
        let mut perm: Vec<usize> = (0..n).collect();
        let mut parity: i8 = 1;

        for k in 0..n {
            // Find row with largest absolute pivot in column k at or below k.
            let mut pivot_row = k;
            let mut pivot_abs = libm::fabs(u[k * n + k]);
            for i in (k + 1)..n {
                let candidate = libm::fabs(u[i * n + k]);
                if candidate > pivot_abs {
                    pivot_abs = candidate;
                    pivot_row = i;
                }
            }

            if pivot_abs <= pivot_tol {
                return Err(LinAlgError::SingularMatrix);
            }

            if pivot_row != k {
                perm.swap(k, pivot_row);
                parity = -parity;
                for j in k..n {
                    u.swap(k * n + j, pivot_row * n + j);
                }
                for j in 0..k {
                    l.swap(k * n + j, pivot_row * n + j);
                }
            }

            let pivot = u[k * n + k];
            for i in (k + 1)..n {
                let factor = u[i * n + k] / pivot;
                l[i * n + k] = factor;
                u[i * n + k] = 0.0;
                for j in (k + 1)..n {
                    u[i * n + j] -= factor * u[k * n + j];
                }
            }
        }

        Ok(LuDecomposition {
            l: Matrix {
                rows: n,
                cols: n,
                data: l,
            },
            u: Matrix {
                rows: n,
                cols: n,
                data: u,
            },
            perm,
            parity,
        })
    }

    /// Returns `true` if the square matrix is singular within numerical tolerance.
    pub fn is_singular(&self) -> Result<bool, LinAlgError> {
        if !self.is_square() {
            return Err(LinAlgError::NotSquare);
        }
        match self.lu_decompose() {
            Ok(_) => Ok(false),
            Err(LinAlgError::SingularMatrix) => Ok(true),
            Err(e) => Err(e),
        }
    }

    /// Computes the determinant via partial-pivoting LU decomposition.
    ///
    /// Returns `Ok(0.0)` for singular square matrices.
    pub fn det(&self) -> Result<f64, LinAlgError> {
        if !self.is_square() {
            return Err(LinAlgError::NotSquare);
        }
        let lu = match self.lu_decompose() {
            Ok(lu) => lu,
            Err(LinAlgError::SingularMatrix) => return Ok(0.0),
            Err(e) => return Err(e),
        };
        let n = self.rows;
        let mut prod = lu.parity as f64;
        for i in 0..n {
            prod *= lu.u.data[i * n + i];
        }
        if !prod.is_finite() {
            return Err(LinAlgError::NonFinite);
        }
        Ok(prod)
    }

    /// Solves the linear system `A * x = b` via partial-pivoting LU decomposition.
    pub fn solve(&self, b: &[f64]) -> Result<Vec<f64>, LinAlgError> {
        if !self.is_square() {
            return Err(LinAlgError::NotSquare);
        }
        if b.len() != self.rows {
            return Err(LinAlgError::DimensionMismatch);
        }
        if b.iter().any(|v| !v.is_finite()) {
            return Err(LinAlgError::NonFinite);
        }
        let lu = self.lu_decompose()?;
        lu.solve(b)
    }

    /// Computes the matrix inverse `A^-1` via a single LU factorization.
    pub fn inverse(&self) -> Result<Self, LinAlgError> {
        if !self.is_square() {
            return Err(LinAlgError::NotSquare);
        }
        let n = self.rows;
        let lu = self.lu_decompose()?;
        let mut inv = vec![0.0; n * n];
        let mut rhs = vec![0.0; n];
        for col in 0..n {
            rhs[col] = 1.0;
            let x = lu.solve(&rhs)?;
            rhs[col] = 0.0;
            for row in 0..n {
                inv[row * n + col] = x[row];
            }
        }
        Ok(Self {
            rows: n,
            cols: n,
            data: inv,
        })
    }

    /// Computes the dominant eigenvalue and corresponding unit eigenvector using
    /// power iteration with Rayleigh quotient estimation.
    pub fn power_iteration(
        &self,
        max_iter: usize,
        tol: f64,
    ) -> Result<(f64, Vec<f64>), LinAlgError> {
        if !self.is_square() {
            return Err(LinAlgError::NotSquare);
        }
        if max_iter == 0 || !tol.is_finite() || tol <= 0.0 {
            return Err(LinAlgError::InvalidDimension);
        }
        let n = self.rows;

        // Deterministic non-uniform initial vector to avoid symmetry traps.
        let mut v = Vec::with_capacity(n);
        for i in 0..n {
            v.push(1.0 + 0.13 * (i as f64 + 1.0));
        }
        normalize_in_place(&mut v)?;

        let mut lambda = 0.0;
        for iter in 0..max_iter {
            let w = self.mul_vec(&v)?;
            let norm = l2_norm(&w);
            if norm <= DEFAULT_TOL {
                // Zero matrix or vector landed in nullspace.
                return Ok((0.0, v));
            }
            // Rayleigh quotient: v^T (A v) / (v^T v) = v^T w (since ||v|| = 1).
            let new_lambda = dot(&v, &w);
            let mut next_v: Vec<f64> = w.iter().map(|&x| x / norm).collect();

            // Canonicalize sign so convergence check is invariant to sign flips
            // when the dominant eigenvalue is negative.
            let sign = if dot(&v, &next_v) < 0.0 { -1.0 } else { 1.0 };
            if sign < 0.0 {
                for x in &mut next_v {
                    *x = -*x;
                }
            }

            let diff = {
                let mut s = 0.0;
                for i in 0..n {
                    let d = next_v[i] - v[i];
                    s += d * d;
                }
                libm::sqrt(s)
            };
            let lambda_diff = libm::fabs(new_lambda - lambda);
            v = next_v;
            lambda = new_lambda;

            if iter > 0 && lambda_diff <= tol * (1.0 + libm::fabs(lambda)) && diff <= tol {
                return Ok((lambda, v));
            }
        }

        Err(LinAlgError::ConvergenceFailed)
    }

    /// Computes all eigenvalues and eigenvectors of a real symmetric matrix using
    /// the cyclic Jacobi rotation algorithm.
    pub fn jacobi_eigen(
        &self,
        max_sweeps: usize,
        tol: f64,
    ) -> Result<EigenDecomposition, LinAlgError> {
        if !self.is_square() {
            return Err(LinAlgError::NotSquare);
        }
        if max_sweeps == 0 || !tol.is_finite() || tol <= 0.0 {
            return Err(LinAlgError::InvalidDimension);
        }
        let n = self.rows;
        let sym_tol = 1e-9 * (1.0 + self.max_abs());
        for i in 0..n {
            for j in (i + 1)..n {
                if libm::fabs(self.data[i * n + j] - self.data[j * n + i]) > sym_tol {
                    return Err(LinAlgError::NotSymmetric);
                }
            }
        }

        let mut a = self.data.clone();
        // Symmetrize tiny floating-point asymmetries.
        for i in 0..n {
            for j in (i + 1)..n {
                let avg = 0.5 * (a[i * n + j] + a[j * n + i]);
                a[i * n + j] = avg;
                a[j * n + i] = avg;
            }
        }
        let mut v = Self::identity(n)?.data;

        if n == 1 {
            return Ok(EigenDecomposition {
                eigenvalues: vec![a[0]],
                eigenvectors: Matrix {
                    rows: 1,
                    cols: 1,
                    data: v,
                },
            });
        }

        let mut converged = false;
        let max_rotations = max_sweeps * n * n;
        for _ in 0..max_rotations {
            // Locate largest off-diagonal element.
            let mut p = 0;
            let mut q = 1;
            let mut max_off = 0.0;
            for i in 0..n {
                for j in (i + 1)..n {
                    let val = libm::fabs(a[i * n + j]);
                    if val > max_off {
                        max_off = val;
                        p = i;
                        q = j;
                    }
                }
            }

            if max_off <= tol {
                converged = true;
                break;
            }

            let app = a[p * n + p];
            let aqq = a[q * n + q];
            let apq = a[p * n + q];

            // Compute Givens rotation (c, s) that zeroes a[p, q].
            let tau = (aqq - app) / (2.0 * apq);
            let t = if tau >= 0.0 {
                1.0 / (tau + libm::sqrt(1.0 + tau * tau))
            } else {
                -1.0 / (-tau + libm::sqrt(1.0 + tau * tau))
            };
            let c = 1.0 / libm::sqrt(1.0 + t * t);
            let s = t * c;

            // Update diagonal entries and zero the pivot off-diagonal.
            a[p * n + p] = app - t * apq;
            a[q * n + q] = aqq + t * apq;
            a[p * n + q] = 0.0;
            a[q * n + p] = 0.0;

            for r in 0..n {
                if r != p && r != q {
                    let arp = a[r * n + p];
                    let arq = a[r * n + q];
                    let nrp = c * arp - s * arq;
                    let nrq = s * arp + c * arq;
                    a[r * n + p] = nrp;
                    a[p * n + r] = nrp;
                    a[r * n + q] = nrq;
                    a[q * n + r] = nrq;
                }
            }

            // Accumulate eigenvectors: V <- V * J(p, q, theta).
            for r in 0..n {
                let vrp = v[r * n + p];
                let vrq = v[r * n + q];
                v[r * n + p] = c * vrp - s * vrq;
                v[r * n + q] = s * vrp + c * vrq;
            }
        }

        if !converged {
            return Err(LinAlgError::ConvergenceFailed);
        }

        // Sort eigenvalues in descending order and permute eigenvector columns accordingly.
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&i, &j| {
            a[j * n + j]
                .partial_cmp(&a[i * n + i])
                .unwrap_or(core::cmp::Ordering::Equal)
        });

        let mut eigenvalues = Vec::with_capacity(n);
        let mut sorted_v = vec![0.0; n * n];
        for (new_col, &old_col) in order.iter().enumerate() {
            eigenvalues.push(a[old_col * n + old_col]);
            for row in 0..n {
                sorted_v[row * n + new_col] = v[row * n + old_col];
            }
        }

        Ok(EigenDecomposition {
            eigenvalues,
            eigenvectors: Matrix {
                rows: n,
                cols: n,
                data: sorted_v,
            },
        })
    }
}

impl LuDecomposition {
    /// Solves `A * x = b` using this precomputed LU factorization (`P * A = L * U`).
    pub fn solve(&self, b: &[f64]) -> Result<Vec<f64>, LinAlgError> {
        let n = self.l.rows;
        if b.len() != n {
            return Err(LinAlgError::DimensionMismatch);
        }
        // Apply row permutation: pb[i] = b[perm[i]].
        let mut y = vec![0.0; n];
        for i in 0..n {
            let mut sum = b[self.perm[i]];
            for j in 0..i {
                sum -= self.l.data[i * n + j] * y[j];
            }
            y[i] = sum;
        }

        // Back substitution: U * x = y.
        let mut x = vec![0.0; n];
        for i in (0..n).rev() {
            let mut sum = y[i];
            for j in (i + 1)..n {
                sum -= self.u.data[i * n + j] * x[j];
            }
            let diag = self.u.data[i * n + i];
            if libm::fabs(diag) <= DEFAULT_TOL {
                return Err(LinAlgError::SingularMatrix);
            }
            let val = sum / diag;
            if !val.is_finite() {
                return Err(LinAlgError::NonFinite);
            }
            x[i] = val;
        }
        Ok(x)
    }

    /// Constructs the permutation matrix `P` such that `P * A = L * U`.
    pub fn permutation_matrix(&self) -> Matrix {
        let n = self.perm.len();
        let mut data = vec![0.0; n * n];
        for (row, &orig_row) in self.perm.iter().enumerate() {
            data[row * n + orig_row] = 1.0;
        }
        Matrix {
            rows: n,
            cols: n,
            data,
        }
    }
}

#[inline]
fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b.iter()).map(|(&x, &y)| x * y).sum()
}

#[inline]
fn l2_norm(v: &[f64]) -> f64 {
    libm::sqrt(dot(v, v))
}

fn normalize_in_place(v: &mut [f64]) -> Result<(), LinAlgError> {
    let n = l2_norm(v);
    if n <= DEFAULT_TOL {
        return Err(LinAlgError::SingularMatrix);
    }
    for x in v.iter_mut() {
        *x /= n;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_arithmetic_and_transpose() {
        let a = Matrix::from_rows(&[&[1.0, 2.0, 3.0], &[4.0, 5.0, 6.0]]).unwrap();
        let b = Matrix::from_rows(&[&[6.0, 5.0, 4.0], &[3.0, 2.0, 1.0]]).unwrap();
        let sum = a.add(&b).unwrap();
        assert_eq!(sum.as_slice(), &[7.0; 6]);
        let diff = sum.sub(&b).unwrap();
        assert!(diff.approx_eq(&a, 1e-12));

        let at = a.transpose();
        assert_eq!(at.rows(), 3);
        assert_eq!(at.cols(), 2);
        let prod = a.mul(&at).unwrap();
        let expected = Matrix::from_rows(&[&[14.0, 32.0], &[32.0, 77.0]]).unwrap();
        assert!(prod.approx_eq(&expected, 1e-12));
    }

    #[test]
    fn lu_solve_residual_below_1e_10() {
        // Requires pivoting (a[0,0] = 0).
        let a = Matrix::from_rows(&[
            &[0.0, 2.0, 1.0, -1.0],
            &[3.0, -1.0, 2.0, 1.0],
            &[1.0, 4.0, -3.0, 2.0],
            &[2.0, 1.0, 5.0, -4.0],
        ])
        .unwrap();
        let b = [1.0, 8.0, -2.0, 3.0];

        let lu = a.lu_decompose().unwrap();
        let pa = lu.permutation_matrix().mul(&a).unwrap();
        let lu_prod = lu.l.mul(&lu.u).unwrap();
        assert!(pa.approx_eq(&lu_prod, 1e-12));

        let x = a.solve(&b).unwrap();
        let ax = a.mul_vec(&x).unwrap();
        let residual = libm::sqrt(
            ax.iter()
                .zip(b.iter())
                .map(|(&lhs, &rhs)| (lhs - rhs) * (lhs - rhs))
                .sum(),
        );
        assert!(residual < 1e-10, "residual too large: {residual}");
    }

    #[test]
    fn determinant_and_inverse_identity() {
        let a = Matrix::from_rows(&[
            &[4.0, 7.0, 2.0],
            &[3.0, 6.0, 1.0],
            &[2.0, 5.0, 3.0],
        ])
        .unwrap();
        // Exact determinant: 4*(18-5) - 7*(9-2) + 2*(15-12) = 52 - 49 + 6 = 9
        let d = a.det().unwrap();
        assert!(libm::fabs(d - 9.0) < 1e-11, "expected det 9, got {d}");

        let inv = a.inverse().unwrap();
        let eye = Matrix::identity(3).unwrap();
        let prod_r = a.mul(&inv).unwrap();
        let prod_l = inv.mul(&a).unwrap();
        assert!(prod_r.approx_eq(&eye, 1e-11));
        assert!(prod_l.approx_eq(&eye, 1e-11));
    }

    #[test]
    fn singular_matrix_detection() {
        // Row 2 is 2 * Row 0 + Row 1.
        let s = Matrix::from_rows(&[
            &[1.0, 2.0, 3.0],
            &[4.0, 5.0, 6.0],
            &[6.0, 9.0, 12.0],
        ])
        .unwrap();
        assert_eq!(s.is_singular(), Ok(true));
        assert_eq!(s.det(), Ok(0.0));
        assert_eq!(s.lu_decompose(), Err(LinAlgError::SingularMatrix));
        assert_eq!(s.solve(&[1.0, 2.0, 3.0]), Err(LinAlgError::SingularMatrix));
        assert_eq!(s.inverse(), Err(LinAlgError::SingularMatrix));
    }

    #[test]
    fn power_iteration_dominant_eigenpair() {
        // Symmetric matrix with eigenvalues 5 and 1.
        let a = Matrix::from_rows(&[&[3.0, 2.0], &[2.0, 3.0]]).unwrap();
        let (lambda, vec) = a.power_iteration(200, 1e-12).unwrap();
        assert!(libm::fabs(lambda - 5.0) < 1e-10, "lambda={lambda}");
        let av = a.mul_vec(&vec).unwrap();
        for i in 0..2 {
            assert!(libm::fabs(av[i] - lambda * vec[i]) < 1e-10);
        }
    }

    #[test]
    fn jacobi_symmetric_eigenvalues_and_orthogonality() {
        // Real symmetric 3x3 matrix.
        let a = Matrix::from_rows(&[
            &[4.0, 1.0, -2.0],
            &[1.0, 3.0, 0.0],
            &[-2.0, 0.0, 5.0],
        ])
        .unwrap();

        let eig = a.jacobi_eigen(50, 1e-12).unwrap();
        assert_eq!(eig.eigenvalues.len(), 3);
        // Eigenvalues must be sorted descending and sum to trace(A) = 12.
        assert!(eig.eigenvalues[0] >= eig.eigenvalues[1]);
        assert!(eig.eigenvalues[1] >= eig.eigenvalues[2]);
        let trace: f64 = eig.eigenvalues.iter().sum();
        assert!(libm::fabs(trace - 12.0) < 1e-10);

        // V^T * V == I and A * V == V * diag(lambda).
        let vt = eig.eigenvectors.transpose();
        let ortho = vt.mul(&eig.eigenvectors).unwrap();
        assert!(ortho.approx_eq(&Matrix::identity(3).unwrap(), 1e-10));

        let mut diag = Matrix::zeros(3, 3).unwrap();
        for i in 0..3 {
            diag.set(i, i, eig.eigenvalues[i]).unwrap();
        }
        let av = a.mul(&eig.eigenvectors).unwrap();
        let vd = eig.eigenvectors.mul(&diag).unwrap();
        assert!(av.approx_eq(&vd, 1e-10));

        // Non-symmetric matrix must be rejected.
        let nonsym = Matrix::from_rows(&[&[1.0, 2.0], &[0.0, 1.0]]).unwrap();
        assert_eq!(nonsym.jacobi_eigen(20, 1e-12), Err(LinAlgError::NotSymmetric));
    }
}
