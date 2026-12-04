// SPDX-License-Identifier: GPL-3.0-only
//! Precomputed subpixel-smooth rounded-corner coverage LUTs and cached 9-slice
//! soft Gaussian drop-shadow LUTs (`#![no_std]`, zero heap, zero runtime `sqrt`).
//!
//! All tables are computed at compile time via `const fn` and live in `.rodata`:
//! - 8x8 subpixel-supersampled corner coverage LUTs for standard logical radii
//!   `6, 8, 10, 12, 16` px at 1x and 2x scale (`6, 8, 10, 12, 16, 20, 24, 32` px).
//! - Precomputed `row_inset` LUTs for O(1) corner span marking.
//! - 256-entry Gaussian shadow falloff LUT (`exp(-3.5 * u^2)` normalized to `0..=255`).
//! - 64x64 quarter-circle Euclidean norm LUT in half-pixel units for O(1) corner
//!   shadow distance with zero per-pixel `sqrt()` calls in the inner loop.

/// Compile-time integer floor square root (used only in `const fn` table generation).
const fn isqrt_const(v: u64) -> u64 {
    if v < 2 {
        return v;
    }
    let mut x = 1u64 << ((64 - v.leading_zeros() + 1) / 2);
    loop {
        let y = (x + v / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

/// Builds an `R x R` top-left corner coverage LUT using 8x8 subpixel supersampling
/// (64 subpixels per pixel, zero `sqrt`).
const fn build_corner_lut<const R: usize, const N: usize>() -> [u8; N] {
    let mut lut = [0u8; N];
    let r16 = (R as i64) * 16;
    let r2 = r16 * r16;
    let mut ly = 0usize;
    while ly < R {
        let mut lx = 0usize;
        while lx < R {
            let mut hits = 0u32;
            let mut sy = 0usize;
            while sy < 8 {
                let py = (ly as i64) * 16 + (sy as i64) * 2 + 1;
                let dy = r16 - py;
                let dy2 = dy * dy;
                let mut sx = 0usize;
                while sx < 8 {
                    let px = (lx as i64) * 16 + (sx as i64) * 2 + 1;
                    let dx = r16 - px;
                    if dx * dx + dy2 <= r2 {
                        hits += 1;
                    }
                    sx += 1;
                }
                sy += 1;
            }
            lut[ly * R + lx] = ((hits * 255 + 32) / 64) as u8;
            lx += 1;
        }
        ly += 1;
    }
    lut
}

/// Precomputes the number of non-opaque (`< 255`) pixels at the start of each corner row.
const fn build_row_inset_lut<const R: usize, const N: usize>(lut: &[u8; N]) -> [u8; R] {
    let mut insets = [0u8; R];
    let mut ly = 0usize;
    while ly < R {
        let mut lx = 0usize;
        while lx < R && lut[ly * R + lx] < 255 {
            lx += 1;
        }
        insets[ly] = lx as u8;
        ly += 1;
    }
    insets
}

// Standard corner radii at 1x (6, 8, 10, 12, 16) and 2x (12, 16, 20, 24, 32).
const CORNER_6: [u8; 36] = build_corner_lut::<6, 36>();
const CORNER_8: [u8; 64] = build_corner_lut::<8, 64>();
const CORNER_10: [u8; 100] = build_corner_lut::<10, 100>();
const CORNER_12: [u8; 144] = build_corner_lut::<12, 144>();
const CORNER_16: [u8; 256] = build_corner_lut::<16, 256>();
const CORNER_20: [u8; 400] = build_corner_lut::<20, 400>();
const CORNER_24: [u8; 576] = build_corner_lut::<24, 576>();
const CORNER_32: [u8; 1024] = build_corner_lut::<32, 1024>();

const INSET_6: [u8; 6] = build_row_inset_lut::<6, 36>(&CORNER_6);
const INSET_8: [u8; 8] = build_row_inset_lut::<8, 64>(&CORNER_8);
const INSET_10: [u8; 10] = build_row_inset_lut::<10, 100>(&CORNER_10);
const INSET_12: [u8; 12] = build_row_inset_lut::<12, 144>(&CORNER_12);
const INSET_16: [u8; 16] = build_row_inset_lut::<16, 256>(&CORNER_16);
const INSET_20: [u8; 20] = build_row_inset_lut::<20, 400>(&CORNER_20);
const INSET_24: [u8; 24] = build_row_inset_lut::<24, 576>(&CORNER_24);
const INSET_32: [u8; 32] = build_row_inset_lut::<32, 1024>(&CORNER_32);

/// Returns the precomputed corner LUT slice for a supported pixel radius `r`.
#[inline]
pub const fn corner_table(r: u32) -> Option<&'static [u8]> {
    match r {
        6 => Some(&CORNER_6),
        8 => Some(&CORNER_8),
        10 => Some(&CORNER_10),
        12 => Some(&CORNER_12),
        16 => Some(&CORNER_16),
        20 => Some(&CORNER_20),
        24 => Some(&CORNER_24),
        32 => Some(&CORNER_32),
        _ => None,
    }
}

/// Returns the precomputed row-inset LUT slice for a supported pixel radius `r`.
#[inline]
const fn inset_table(r: u32) -> Option<&'static [u8]> {
    match r {
        6 => Some(&INSET_6),
        8 => Some(&INSET_8),
        10 => Some(&INSET_10),
        12 => Some(&INSET_12),
        16 => Some(&INSET_16),
        20 => Some(&INSET_20),
        24 => Some(&INSET_24),
        32 => Some(&INSET_32),
        _ => None,
    }
}

/// O(1) subpixel-smooth rounded-corner coverage (`0..=255`) for pixel `(lx, ly)`
/// inside a `w x h` rectangle with corner radius `r`.
///
/// Returns `Some(coverage)` for all cached radii (`0, 6, 8, 10, 12, 16, 20, 24, 32`)
/// and for any pixel outside the corner bands; returns `None` only for uncached
/// custom radii inside a corner quadrant.
#[inline]
pub fn corner_coverage(lx: i32, ly: i32, w: u32, h: u32, r: u32) -> Option<u8> {
    if lx < 0 || ly < 0 || lx >= w as i32 || ly >= h as i32 {
        return Some(0);
    }
    if r == 0 {
        return Some(255);
    }
    let r = r.min(w / 2).min(h / 2);
    if r == 0 {
        return Some(255);
    }
    let ri = r as i32;
    let wi = w as i32;
    let hi = h as i32;
    let cx = if lx < ri {
        lx as usize
    } else if lx >= wi - ri {
        (wi - 1 - lx) as usize
    } else {
        return Some(255);
    };
    let cy = if ly < ri {
        ly as usize
    } else if ly >= hi - ri {
        (hi - 1 - ly) as usize
    } else {
        return Some(255);
    };
    let table = corner_table(r)?;
    Some(table[cy * (r as usize) + cx])
}

/// O(1) row inset (number of non-opaque pixels at each end of row `ly`) for a
/// cached corner radius `r`.
#[inline]
pub fn corner_row_inset(ly: i32, w: u32, h: u32, r: u32) -> Option<u32> {
    if r == 0 || ly < 0 || ly >= h as i32 {
        return Some(0);
    }
    let r = r.min(w / 2).min(h / 2);
    if r == 0 {
        return Some(0);
    }
    let ri = r as i32;
    let hi = h as i32;
    let cy = if ly < ri {
        ly as usize
    } else if ly >= hi - ri {
        (hi - 1 - ly) as usize
    } else {
        return Some(0);
    };
    let table = inset_table(r)?;
    Some(table[cy] as u32)
}

// ── Cached 9-Slice Soft Gaussian Drop-Shadow LUTs ────────────────────────────

/// Compile-time `exp(-u)` in Q24 for `u` in Q24 (`0 <= u <= 8.0`).
const fn exp_neg_q24_const(u_q24: u128) -> u64 {
    const Q24: u128 = 1 << 24;
    const LN2_Q24: u128 = 11_629_080;
    if u_q24 == 0 {
        return Q24 as u64;
    }
    if u_q24 >= 24 * LN2_Q24 {
        return 0;
    }
    let k = (u_q24 / LN2_Q24) as u32;
    let r = u_q24 % LN2_Q24;
    let r32 = r << 8;
    let t0: u128 = 1u128 << 32;
    let t1: u128 = r32;
    let t2: u128 = ((t1 * r32) >> 32) / 2;
    let t3: u128 = ((t2 * r32) >> 32) / 3;
    let t4: u128 = ((t3 * r32) >> 32) / 4;
    let t5: u128 = ((t4 * r32) >> 32) / 5;
    let t6: u128 = ((t5 * r32) >> 32) / 6;
    let t7: u128 = ((t6 * r32) >> 32) / 7;
    let t8: u128 = ((t7 * r32) >> 32) / 8;
    let e_neg_r_q32 = (t0 + t2 + t4 + t6 + t8).saturating_sub(t1 + t3 + t5 + t7);
    let shift = 8 + k;
    let out = (e_neg_r_q32 + (1u128 << (shift - 1))) >> shift;
    if out > Q24 { Q24 as u64 } else { out as u64 }
}

/// Builds the 256-entry normalized Gaussian drop-shadow falloff LUT:
///   g(t) = (exp(-3.5 * (t/255)^2) - exp(-3.5)) / (1 - exp(-3.5))
/// scaled to `0..=255` with `LUT[0] = 255` and `LUT[255] = 0`.
const fn build_gauss_shadow_lut() -> [u8; 256] {
    const Q24: u128 = 1 << 24;
    // 3.5 in Q24 = 3.5 * 2^24 = 58_720_256
    const K_Q24: u128 = (7 * Q24) / 2;
    let tail = exp_neg_q24_const(K_Q24) as u128;
    let span = Q24 - tail;
    let mut lut = [0u8; 256];
    let mut i = 0usize;
    while i < 256 {
        let u2_q24 = (K_Q24 * (i as u128) * (i as u128)) / (255 * 255);
        let e = exp_neg_q24_const(u2_q24) as u128;
        let num = e.saturating_sub(tail);
        let v = (num * 255 + span / 2) / span;
        lut[i] = if v > 255 { 255 } else { v as u8 };
        i += 1;
    }
    lut[0] = 255;
    lut[255] = 0;
    lut
}

/// 256-entry soft Gaussian drop-shadow falloff LUT (`255` at edge -> `0` at spread).
pub const GAUSS_SHADOW_LUT: [u8; 256] = build_gauss_shadow_lut();

/// Builds the 64x64 quarter-circle Euclidean norm LUT in half-pixel units:
/// `HYPOT_64[ay][ax] = round(sqrt((2*ax + 1)^2 + (2*ay + 1)^2))`.
/// Max entry at `(63, 63)` is `round(sqrt(127^2 + 127^2)) = 180 <= 255`.
const fn build_hypot_64_lut() -> [[u8; 64]; 64] {
    let mut lut = [[0u8; 64]; 64];
    let mut ay = 0usize;
    while ay < 64 {
        let y2 = (ay as u64) * 2 + 1;
        let mut ax = 0usize;
        while ax < 64 {
            let x2 = (ax as u64) * 2 + 1;
            let d2 = x2 * x2 + y2 * y2;
            // Rounded integer sqrt via floor(sqrt(4 * d2) + 1) / 2.
            let r = (isqrt_const(d2 * 4) + 1) / 2;
            lut[ay][ax] = if r > 255 { 255 } else { r as u8 };
            ax += 1;
        }
        ay += 1;
    }
    lut
}

/// 64x64 quarter-circle Euclidean norm LUT in half-pixel units (4 KiB in `.rodata`).
const HYPOT_64: [[u8; 64]; 64] = build_hypot_64_lut();

/// O(1) 9-slice soft Gaussian drop-shadow alpha (`0..=alpha`) at `(lx, ly)`
/// relative to the window's top-left, with ZERO per-pixel `sqrt()` calls.
#[inline]
pub fn shadow_alpha_9slice(
    lx: i32,
    ly: i32,
    w: u32,
    h: u32,
    r: u32,
    spread: u32,
    offset_y: i32,
    alpha: u8,
) -> u8 {
    if spread == 0 || alpha == 0 || w == 0 || h == 0 {
        return 0;
    }
    let py = ly - offset_y;
    let sp = spread as i32;
    let wi = w as i32;
    let hi = h as i32;
    if lx < -sp || lx >= wi + sp || py < -sp || py >= hi + sp {
        return 0;
    }

    let r = r.min(w / 2).min(h / 2) as i32;
    // Distance outside the inner box `[r, w - r) x [r, h - r)` in pixel steps
    // (negative means inside the straight band on that axis).
    let ax = if lx < r {
        r - 1 - lx
    } else if lx >= wi - r {
        lx - (wi - r)
    } else {
        -1
    };
    let ay = if py < r {
        r - 1 - py
    } else if py >= hi - r {
        py - (hi - r)
    } else {
        -1
    };

    // Distance outside the rounded rect in half-pixel units.
    let d_half: i32 = if ax < 0 && ay < 0 {
        // Center slice: completely inside the inner rectangle.
        return alpha;
    } else if ax >= 0 && ay < 0 {
        // Left or right straight edge slice.
        (ax * 2 + 1) - (r * 2)
    } else if ax < 0 && ay >= 0 {
        // Top or bottom straight edge slice.
        (ay * 2 + 1) - (r * 2)
    } else {
        // One of the 4 corner slices: O(1) LUT norm lookup (no sqrt!).
        let ux = ax as usize;
        let uy = ay as usize;
        let norm_half: i32 = if ux < 64 && uy < 64 {
            HYPOT_64[uy][ux] as i32
        } else if ux < 128 && uy < 128 {
            (HYPOT_64[uy >> 1][ux >> 1] as i32) * 2
        } else {
            return 0;
        };
        norm_half - (r * 2)
    };

    if d_half <= 0 {
        return alpha;
    }
    let spread_half = sp * 2;
    if d_half >= spread_half {
        return 0;
    }
    let idx = ((d_half as u32) * 255 / (spread_half as u32)).min(255) as usize;
    let falloff = GAUSS_SHADOW_LUT[idx] as u32;
    ((alpha as u32 * falloff + 127) / 255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    const STANDARD_RADII: [u32; 8] = [6, 8, 10, 12, 16, 20, 24, 32];

    #[test]
    fn corner_luts_are_symmetric_monotonic_and_bounded() {
        for r in STANDARD_RADII {
            let table = corner_table(r).expect("standard radius must have LUT");
            let ru = r as usize;
            assert_eq!(table.len(), ru * ru);

            // Corner tip (0,0) is 0 (outside arc); interior corner (r-1, r-1) is 255.
            assert_eq!(table[0], 0, "r={r}: (0,0) must be transparent");
            assert_eq!(table[ru * ru - 1], 255, "r={r}: (r-1,r-1) must be opaque");

            // Anti-aliased arc must have intermediate coverage values in (0, 255).
            assert!(
                table.iter().any(|&c| c > 0 && c < 255),
                "r={r}: expected anti-aliased edge pixels"
            );

            for y in 0..ru {
                for x in 0..ru {
                    let c = table[y * ru + x];
                    // Diagonal symmetry.
                    assert_eq!(c, table[x * ru + y], "r={r} diagonal asymmetry at ({x},{y})");
                    // Monotonically non-decreasing along +x and +y toward interior.
                    if x + 1 < ru {
                        assert!(
                            table[y * ru + x + 1] >= c,
                            "r={r} non-monotonic +x at ({x},{y}): {} < {c}",
                            table[y * ru + x + 1]
                        );
                    }
                    if y + 1 < ru {
                        assert!(
                            table[(y + 1) * ru + x] >= c,
                            "r={r} non-monotonic +y at ({x},{y}): {} < {c}",
                            table[(y + 1) * ru + x]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn corner_coverage_has_four_way_symmetry_and_matches_row_inset() {
        for r in STANDARD_RADII {
            let (w, h) = (r * 4 + 17, r * 4 + 11);
            for y in 0..h as i32 {
                let inset = corner_row_inset(y, w, h, r).unwrap();
                for x in 0..inset as i32 {
                    assert!(corner_coverage(x, y, w, h, r).unwrap() < 255);
                }
                assert_eq!(corner_coverage(inset as i32, y, w, h, r).unwrap(), 255);

                for x in 0..w as i32 {
                    let c = corner_coverage(x, y, w, h, r).unwrap();
                    assert_eq!(c, corner_coverage(w as i32 - 1 - x, y, w, h, r).unwrap());
                    assert_eq!(c, corner_coverage(x, h as i32 - 1 - y, w, h, r).unwrap());
                }
            }
            // Out-of-bounds pixels always return 0.
            assert_eq!(corner_coverage(-1, 0, w, h, r), Some(0));
            assert_eq!(corner_coverage(w as i32, 0, w, h, r), Some(0));
        }
    }

    #[test]
    fn gauss_shadow_lut_is_monotonic_and_bounded() {
        assert_eq!(GAUSS_SHADOW_LUT[0], 255);
        assert_eq!(GAUSS_SHADOW_LUT[255], 0);
        for i in 1..256 {
            assert!(
                GAUSS_SHADOW_LUT[i] <= GAUSS_SHADOW_LUT[i - 1],
                "non-monotonic at {i}: {} > {}",
                GAUSS_SHADOW_LUT[i],
                GAUSS_SHADOW_LUT[i - 1]
            );
        }
    }

    #[test]
    fn hypot_lut_is_symmetric_and_monotonic() {
        for y in 0..64 {
            for x in 0..64 {
                let v = HYPOT_64[y][x];
                assert_eq!(v, HYPOT_64[x][y], "asymmetry at ({x},{y})");
                if x + 1 < 64 {
                    assert!(HYPOT_64[y][x + 1] >= v);
                }
                if y + 1 < 64 {
                    assert!(HYPOT_64[y + 1][x] >= v);
                }
            }
        }
    }

    #[test]
    fn shadow_9slice_is_symmetric_monotonic_and_bounded_at_1x_and_2x() {
        for &(scale, r, spread, offset_y, alpha) in &[
            (1u32, 10u32, 28u32, 8i32, 150u8),
            (2u32, 20u32, 56u32, 16i32, 150u8),
            (1u32, 12u32, 10u32, 2i32, 80u8),
        ] {
            let (w, h) = (200 * scale, 120 * scale);
            let sp = spread as i32;

            // Left-right mirror symmetry across the entire bounding box.
            for y in (-sp)..(h as i32 + sp + offset_y) {
                for x in (-sp)..(w as i32 + sp) {
                    let a = shadow_alpha_9slice(x, y, w, h, r, spread, offset_y, alpha);
                    assert!(a <= alpha, "exceeded max alpha: {a} > {alpha}");
                    let mx = w as i32 - 1 - x;
                    let b = shadow_alpha_9slice(mx, y, w, h, r, spread, offset_y, alpha);
                    assert_eq!(a, b, "L/R asymmetry at ({x},{y}) scale={scale}");
                }
            }

            // Strictly monotonic outward on left straight edge.
            let mut prev = alpha;
            for x in (-sp..0).rev() {
                let a = shadow_alpha_9slice(x, (h / 2) as i32, w, h, r, spread, offset_y, alpha);
                assert!(a <= prev, "non-monotonic left edge at x={x}: {a} > {prev}");
                prev = a;
            }
            assert_eq!(shadow_alpha_9slice(-sp - 1, (h / 2) as i32, w, h, r, spread, offset_y, alpha), 0);

            // Strictly monotonic outward along top-left corner diagonal.
            let mut prev_diag = alpha;
            for step in 0..=(sp + 4) {
                let a = shadow_alpha_9slice(-step, -step + offset_y, w, h, r, spread, offset_y, alpha);
                assert!(a <= prev_diag, "non-monotonic corner diagonal at step={step}: {a} > {prev_diag}");
                prev_diag = a;
            }
            assert_eq!(prev_diag, 0);

            // Vertical offset makes shadow darker below than above.
            let below = shadow_alpha_9slice((w / 2) as i32, h as i32, w, h, r, spread, offset_y, alpha);
            let above = shadow_alpha_9slice((w / 2) as i32, -1, w, h, r, spread, offset_y, alpha);
            assert!(below > above, "expected below ({below}) > above ({above})");
        }
    }
}
