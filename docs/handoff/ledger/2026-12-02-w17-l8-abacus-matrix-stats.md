# Wave 17, Lane 8 — Abacus Scientific Linear Algebra & Statistics Engine

- **Branch**: `next-wave/w17-l8-abacus-matrix-stats`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Write Scope**: `apps/abacus/src/{matrix_linalg.rs,stats_dist.rs,lib.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w17-l8-abacus-matrix-stats.md`

## Summary of Changes

1. **Dense Linear Algebra Engine (`apps/abacus/src/matrix_linalg.rs`)**:
   - Pure-Rust `#![no_std]` + `alloc` (`libm`) dense row-major `Matrix` (`rows x cols`) with `add`, `sub`, `scale`, `mul`, `mul_vec`, `transpose`, Frobenius/max-abs norms, and `approx_eq`.
   - Partial-pivoting LU decomposition (`lu_decompose`) producing `LuDecomposition { l, u, perm, parity }` with scaled singular-pivot guard (`LinAlgError::SingularMatrix`).
   - Exact determinant (`det`), linear system solver `Ax = b` (`solve`), single-factorization matrix inverse (`inverse`), and `is_singular` guard.
   - Dominant eigenvalue/eigenvector via `power_iteration` (Rayleigh quotient) and full symmetric eigendecomposition via `jacobi_eigen` (cyclic Givens rotations, sorted descending, symmetry-checked).
   - 6 unit tests covering arithmetic/transpose, pivoted LU `Ax = b` residual `< 1e-10`, determinant & `A * A^-1 == I`, singular matrix detection, power iteration, and Jacobi eigenvalues/orthogonality.

2. **Statistics, Regression & Probability Distributions (`apps/abacus/src/stats_dist.rs`)**:
   - Descriptive statistics (`StatsSummary`, `summarize`, `mean`, `median`, `quartiles`, `iqr`, `pearson_correlation`) covering mean, median, population & sample variance/stddev, skewness, Q1/Q3/IQR, and Pearson `r`.
   - Ordinary Least Squares linear regression (`ols_linear`) and degree-`k` polynomial regression (`poly_fit`) solved via normal equations `(V^T V) c = V^T y` using `matrix_linalg::Matrix::solve`, reporting `R^2` and RMSE.
   - Probability distributions: Normal PDF/CDF (`erf_approx` via Abramowitz & Stegun 7.1.26, max error `< 1.5e-7`, plus Acklam inverse CDF), overflow-safe log-gamma Binomial PMF/CDF, and Student-t PDF/CDF (regularized incomplete beta via Lentz continued fraction) + Cornish-Fisher/Newton-Raphson critical values (`student_t_critical`, `student_t_critical_two_tailed`).
   - 5 unit tests covering descriptive stats & Pearson correlation, OLS linear & cubic polynomial regression (`R^2 == 1.0`), Normal PDF/CDF (`cdf(0) == 0.5`, `cdf(1.96) ~= 0.975`), Binomial PMF/CDF, and Student-t CDF & critical values.

3. **Module Wiring (`apps/abacus/src/lib.rs`, `apps/abacus/src/main.rs`)**:
   - Exported `pub mod matrix_linalg;` and `pub mod stats_dist;` in `apps/abacus/src/lib.rs` and referenced them from `apps/abacus/src/main.rs`.

## Verification Results

- `cargo test --locked --no-default-features -p abacus`: **PASS**
  - **32/32 passed** (17 lib unit tests including 11 new tests: 6 in `matrix_linalg`, 5 in `stats_dist`; plus 11 in `tests/extras.rs` and 4 in `tests/window.rs`), 0 failed, 0 ignored, 0 warnings in `abacus`.
- `cargo check --locked --target x86_64-sex-app.json -Z build-std=core,compiler_builtins,alloc -Z build-std-features=compiler-builtins-mem -p abacus`: **PASS** (`#![no_std]` SexOS userspace build, 0 warnings in `abacus`).
