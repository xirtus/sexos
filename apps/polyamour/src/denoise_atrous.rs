// SPDX-License-Identifier: GPL-3.0-only
//! Edge-Avoiding À-Trous Wavelet Denoiser (`atrous_denoise`) for Polyamour.
//!
//! Implements the 5×5 B3-spline À-Trous wavelet filter (Dammertz et al. 2010 /
//! SVGF joint bilateral edge-stopping) with exponentially increasing step sizes
//! (`1, 2, 4, 8, 16`) and edge-stopping weights driven by:
//! - Filtered luminance/color variance (`sigma_color`),
//! - World-space normal dot product (`sigma_normal`), and
//! - Screen-space linear depth gradient (`sigma_depth`).
//!
//! Preserves crisp geometric normal and depth discontinuities while eliminating
//! Monte Carlo noise and isolated fireflies.

use sex_3d::math::Vec3;

use crate::path_tracer::{luminance, PtAccumulator};

/// 1D 5-tap B3-spline kernel weights `[1/16, 1/4, 3/8, 1/4, 1/16]`.
pub const B3_SPLINE_WEIGHTS_1D: [f32; 5] = [0.0625, 0.25, 0.375, 0.25, 0.0625];

/// Default exponentially increasing À-Trous step sizes (`2^k` for `k = 0..5`).
pub const ATROUS_STEP_SIZES: [usize; 5] = [1, 2, 4, 8, 16];

/// Configuration for [`atrous_denoise`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AtrousConfig {
    /// Number of À-Trous wavelet iterations (step sizes `1, 2, 4, 8, 16, ...`).
    pub iterations: usize,
    /// Color/luminance edge-stopping sensitivity multiplier (SVGF default: `4.0`).
    pub sigma_color: f32,
    /// World-space normal dot-product power exponent (SVGF default: `128.0`).
    pub sigma_normal: f32,
    /// Linear depth gradient edge-stopping multiplier (SVGF default: `1.0`).
    pub sigma_depth: f32,
}

impl Default for AtrousConfig {
    fn default() -> Self {
        Self {
            iterations: ATROUS_STEP_SIZES.len(),
            sigma_color: 4.0,
            sigma_normal: 128.0,
            sigma_depth: 1.0,
        }
    }
}

/// Borrowed input buffers for [`atrous_denoise`].
#[derive(Clone, Copy, Debug)]
pub struct AtrousInput<'a> {
    pub width: usize,
    pub height: usize,
    /// Linear RGB noisy radiance buffer (`width * height`).
    pub color: &'a [Vec3],
    /// World-space unit normals (`width * height`; `Vec3::ZERO` for background).
    pub normal: &'a [Vec3],
    /// Linear primary ray depth (`width * height`; `f32::INFINITY` for background).
    pub depth: &'a [f32],
    /// Optional per-pixel luminance variance (`width * height`). When `None`,
    /// initial variance is estimated from the local 3×3 neighborhood.
    pub variance: Option<&'a [f32]>,
}

/// Run the edge-avoiding 5×5 B3-spline À-Trous wavelet denoiser.
pub fn atrous_denoise(input: &AtrousInput<'_>, config: &AtrousConfig) -> Vec<Vec3> {
    let w = input.width;
    let h = input.height;
    let n = w.saturating_mul(h);
    if n == 0
        || input.color.len() < n
        || input.normal.len() < n
        || input.depth.len() < n
        || config.iterations == 0
    {
        return input.color.get(..n).unwrap_or(&[]).to_vec();
    }

    let depth_grads = compute_depth_gradients(w, h, &input.depth[..n]);

    let mut cur_color = input.color[..n].to_vec();
    let mut next_color = vec![Vec3::ZERO; n];

    let mut cur_var = match input.variance {
        Some(v) if v.len() >= n => v[..n]
            .iter()
            .map(|&x| if x.is_finite() && x > 0.0 { x } else { 0.0 })
            .collect::<Vec<f32>>(),
        _ => estimate_local_variance(w, h, &cur_color, &input.normal[..n], &input.depth[..n]),
    };
    let mut next_var = vec![0.0f32; n];
    let mut filtered_var = vec![0.0f32; n];

    let sigma_color = config.sigma_color.max(1e-4);
    let sigma_normal = config.sigma_normal.max(0.0);
    let sigma_depth = config.sigma_depth.max(1e-4);

    for iter in 0..config.iterations {
        let step = 1usize << iter.min(10);

        // 3×3 Gaussian variance pre-filter (SVGF).
        filter_variance_3x3(w, h, &cur_var, &mut filtered_var);

        for y in 0..h {
            for x in 0..w {
                let p = y * w + x;
                let c_p = cur_color[p];
                let n_p = input.normal[p];
                let z_p = input.depth[p];
                let grad_p = depth_grads[p];

                let std_dev = filtered_var[p].max(0.0).sqrt();
                let color_denom = (sigma_color * std_dev).max(1e-4);

                let mut color_sum = Vec3::ZERO;
                let mut var_sum = 0.0f32;
                let mut w_sum = 0.0f32;

                for ky in -2isize..=2 {
                    let qy = y as isize + ky * (step as isize);
                    if qy < 0 || qy >= h as isize {
                        continue;
                    }
                    let wy_k = B3_SPLINE_WEIGHTS_1D[(ky + 2) as usize];
                    let q_row = (qy as usize) * w;

                    for kx in -2isize..=2 {
                        let qx = x as isize + kx * (step as isize);
                        if qx < 0 || qx >= w as isize {
                            continue;
                        }
                        let wx_k = B3_SPLINE_WEIGHTS_1D[(kx + 2) as usize];
                        let k_b3 = wx_k * wy_k;

                        let q = q_row + (qx as usize);
                        let w_total = if kx == 0 && ky == 0 {
                            k_b3
                        } else {
                            let w_n = normal_edge_weight(n_p, input.normal[q], sigma_normal);
                            if w_n <= 1e-6 {
                                continue;
                            }
                            let dx_px = (kx * (step as isize)) as f32;
                            let dy_px = (ky * (step as isize)) as f32;
                            let w_z = depth_edge_weight(
                                z_p,
                                input.depth[q],
                                grad_p,
                                dx_px,
                                dy_px,
                                sigma_depth,
                            );
                            if w_z <= 1e-6 {
                                continue;
                            }
                            let color_dist = (c_p - cur_color[q]).length();
                            let w_c = (-color_dist / color_denom).exp();
                            k_b3 * w_c * w_n * w_z
                        };

                        color_sum += cur_color[q] * w_total;
                        var_sum += w_total * w_total * cur_var[q];
                        w_sum += w_total;
                    }
                }

                if w_sum > 1e-12 {
                    let inv_w = 1.0 / w_sum;
                    next_color[p] = color_sum * inv_w;
                    next_var[p] = var_sum * inv_w * inv_w;
                } else {
                    next_color[p] = c_p;
                    next_var[p] = cur_var[p];
                }
            }
        }

        core::mem::swap(&mut cur_color, &mut next_color);
        core::mem::swap(&mut cur_var, &mut next_var);
    }

    cur_color
}

/// Convenience wrapper to denoise a [`PtAccumulator`] directly using its
/// progressive radiance, Welford luminance variance, and G-buffer.
pub fn denoise_accumulator(accum: &PtAccumulator, config: &AtrousConfig) -> Vec<Vec3> {
    let variance = if accum.sample_count >= 2 {
        Some(accum.variance())
    } else {
        None
    };
    let input = AtrousInput {
        width: accum.width,
        height: accum.height,
        color: accum.color(),
        normal: &accum.gbuffer.normal,
        depth: &accum.gbuffer.depth,
        variance: variance.as_deref(),
    };
    atrous_denoise(&input, config)
}

#[inline]
fn normal_edge_weight(n_p: Vec3, n_q: Vec3, sigma_normal: f32) -> f32 {
    let p_zero = n_p.length_squared() < 1e-6;
    let q_zero = n_q.length_squared() < 1e-6;
    if p_zero && q_zero {
        return 1.0;
    }
    if p_zero != q_zero {
        return 0.0;
    }
    let dot = n_p.dot(n_q).clamp(0.0, 1.0);
    dot.powf(sigma_normal)
}

#[inline]
fn depth_edge_weight(
    z_p: f32,
    z_q: f32,
    grad_p: (f32, f32),
    dx_px: f32,
    dy_px: f32,
    sigma_depth: f32,
) -> f32 {
    let p_inf = !z_p.is_finite();
    let q_inf = !z_q.is_finite();
    if p_inf && q_inf {
        return 1.0;
    }
    if p_inf != q_inf {
        return 0.0;
    }
    let dz = (z_p - z_q).abs();
    let expected = (grad_p.0 * dx_px).abs() + (grad_p.1 * dy_px).abs();
    let denom = sigma_depth * expected + 1e-3;
    (-dz / denom).exp()
}

fn compute_depth_gradients(w: usize, h: usize, depth: &[f32]) -> Vec<(f32, f32)> {
    let mut grads = vec![(0.0f32, 0.0f32); w * h];
    for y in 0..h {
        for x in 0..w {
            let p = y * w + x;
            let z_c = depth[p];
            if !z_c.is_finite() {
                continue;
            }

            let gx = {
                let left = (x > 0).then(|| depth[p - 1]).filter(|z| z.is_finite());
                let right = (x + 1 < w).then(|| depth[p + 1]).filter(|z| z.is_finite());
                match (left, right) {
                    (Some(l), Some(r)) => {
                        let dl = z_c - l;
                        let dr = r - z_c;
                        // Pick the smaller one-sided slope so silhouette edges don't inflate gradient.
                        if dl.abs() < dr.abs() { dl } else { dr }
                    }
                    (Some(l), None) => z_c - l,
                    (None, Some(r)) => r - z_c,
                    (None, None) => 0.0,
                }
            };

            let gy = {
                let up = (y > 0).then(|| depth[p - w]).filter(|z| z.is_finite());
                let down = (y + 1 < h).then(|| depth[p + w]).filter(|z| z.is_finite());
                match (up, down) {
                    (Some(u), Some(d)) => {
                        let du = z_c - u;
                        let dd = d - z_c;
                        if du.abs() < dd.abs() { du } else { dd }
                    }
                    (Some(u), None) => z_c - u,
                    (None, Some(d)) => d - z_c,
                    (None, None) => 0.0,
                }
            };

            grads[p] = (gx, gy);
        }
    }
    grads
}

/// Estimate initial per-pixel luminance variance over a geometry-aware 3×3 neighborhood
/// when no explicit sample variance buffer is supplied.
fn estimate_local_variance(
    w: usize,
    h: usize,
    color: &[Vec3],
    normal: &[Vec3],
    depth: &[f32],
) -> Vec<f32> {
    let mut var = vec![0.0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let p = y * w + x;
            let n_p = normal[p];
            let z_p = depth[p];
            let mut sum = 0.0f32;
            let mut sum_sq = 0.0f32;
            let mut count = 0.0f32;

            for dy in -1isize..=1 {
                let qy = y as isize + dy;
                if qy < 0 || qy >= h as isize {
                    continue;
                }
                for dx in -1isize..=1 {
                    let qx = x as isize + dx;
                    if qx < 0 || qx >= w as isize {
                        continue;
                    }
                    let q = (qy as usize) * w + (qx as usize);
                    if normal_edge_weight(n_p, normal[q], 16.0) < 0.25 {
                        continue;
                    }
                    if z_p.is_finite() != depth[q].is_finite() {
                        continue;
                    }
                    let l = luminance(color[q]);
                    sum += l;
                    sum_sq += l * l;
                    count += 1.0;
                }
            }

            if count > 1.0 {
                let mean = sum / count;
                var[p] = (sum_sq / count - mean * mean).max(0.0);
            }
        }
    }
    var
}

/// 3×3 Gaussian pre-filter (`[1, 2, 1] x [1, 2, 1] / 16`) for variance stability.
fn filter_variance_3x3(w: usize, h: usize, src: &[f32], dst: &mut [f32]) {
    const G: [f32; 3] = [0.25, 0.5, 0.25];
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0f32;
            let mut w_sum = 0.0f32;
            for dy in -1isize..=1 {
                let qy = y as isize + dy;
                if qy < 0 || qy >= h as isize {
                    continue;
                }
                let gy = G[(dy + 1) as usize];
                let row = (qy as usize) * w;
                for dx in -1isize..=1 {
                    let qx = x as isize + dx;
                    if qx < 0 || qx >= w as isize {
                        continue;
                    }
                    let weight = gy * G[(dx + 1) as usize];
                    acc += src[row + (qx as usize)] * weight;
                    w_sum += weight;
                }
            }
            dst[y * w + x] = if w_sum > 0.0 { acc / w_sum } else { 0.0 };
        }
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_tracer::Pcg32;

    #[test]
    fn b3_spline_kernel_sums_to_unity_and_step_sizes_double() {
        let sum_1d: f32 = B3_SPLINE_WEIGHTS_1D.iter().sum();
        assert!((sum_1d - 1.0).abs() < 1e-6);

        let mut sum_2d = 0.0f32;
        for &wy in &B3_SPLINE_WEIGHTS_1D {
            for &wx in &B3_SPLINE_WEIGHTS_1D {
                sum_2d += wx * wy;
            }
        }
        assert!((sum_2d - 1.0).abs() < 1e-6);
        assert_eq!(ATROUS_STEP_SIZES, [1, 2, 4, 8, 16]);
    }

    #[test]
    fn atrous_reduces_monte_carlo_noise_and_suppresses_fireflies() {
        let w = 32;
        let h = 32;
        let n = w * h;
        let ground_truth = Vec3::new(0.5, 0.5, 0.5);

        let mut rng = Pcg32::new(0xDEAD_BEEF, 7);
        let mut noisy = Vec::with_capacity(n);
        for i in 0..n {
            // Zero-mean uniform noise in [-0.35, +0.35] around 0.5.
            let jitter = (rng.next_f32() - 0.5) * 0.70;
            let mut c = Vec3::splat((ground_truth.x + jitter).max(0.0));
            // Inject isolated Monte Carlo fireflies.
            if i == (10 * w + 10) || i == (20 * w + 22) {
                c = Vec3::splat(15.0);
            }
            noisy.push(c);
        }

        let normals = vec![Vec3::Z; n];
        let depth = vec![5.0f32; n];

        let input = AtrousInput {
            width: w,
            height: h,
            color: &noisy,
            normal: &normals,
            depth: &depth,
            variance: None,
        };
        let denoised = atrous_denoise(&input, &AtrousConfig::default());

        let mse = |buf: &[Vec3]| -> f32 {
            buf.iter()
                .map(|c| (*c - ground_truth).length_squared())
                .sum::<f32>()
                / (buf.len() as f32)
        };

        let mse_before = mse(&noisy);
        let mse_after = mse(&denoised);
        assert!(
            mse_after < mse_before * 0.05,
            "expected À-Trous to cut MSE by >95%: before={mse_before}, after={mse_after}"
        );

        // Verify both fireflies are strongly suppressed toward ground truth.
        let ff1 = denoised[10 * w + 10].x;
        let ff2 = denoised[20 * w + 22].x;
        assert!(
            ff1 < 2.0 && ff2 < 2.0,
            "expected fireflies (15.0) to be suppressed below 2.0, got {ff1} and {ff2}"
        );
    }

    #[test]
    fn atrous_preserves_crisp_normal_and_depth_edges() {
        let w = 32;
        let h = 16;
        let n = w * h;

        let mut color = vec![Vec3::ZERO; n];
        let mut normal = vec![Vec3::ZERO; n];
        let mut depth = vec![0.0f32; n];
        let variance = vec![0.25f32; n];

        // Left half: red surface with normal +X at depth 2.0.
        // Right half: blue surface with normal +Z at depth 8.0.
        for y in 0..h {
            for x in 0..w {
                let idx = y * w + x;
                if x < w / 2 {
                    color[idx] = Vec3::new(0.9, 0.1, 0.1);
                    normal[idx] = Vec3::X;
                    depth[idx] = 2.0;
                } else {
                    color[idx] = Vec3::new(0.1, 0.1, 0.9);
                    normal[idx] = Vec3::Z;
                    depth[idx] = 8.0;
                }
            }
        }

        let input = AtrousInput {
            width: w,
            height: h,
            color: &color,
            normal: &normal,
            depth: &depth,
            variance: Some(&variance),
        };
        let denoised = atrous_denoise(&input, &AtrousConfig::default());

        // Pixels immediately adjacent to the geometric seam (x = 15 and x = 16)
        // must have zero color bleed across the normal + depth discontinuity.
        let left_edge = denoised[8 * w + (w / 2 - 1)];
        let right_edge = denoised[8 * w + (w / 2)];
        assert!(
            (left_edge - Vec3::new(0.9, 0.1, 0.1)).length() < 1e-4,
            "left edge bled across discontinuity: {left_edge:?}"
        );
        assert!(
            (right_edge - Vec3::new(0.1, 0.1, 0.9)).length() < 1e-4,
            "right edge bled across discontinuity: {right_edge:?}"
        );
    }

    #[test]
    fn atrous_preserves_depth_only_silhouette_edge_and_smooths_slanted_plane() {
        let w = 32;
        let h = 16;
        let n = w * h;

        let mut color = vec![Vec3::ZERO; n];
        let normal = vec![Vec3::Z; n]; // Identical normals on both sides!
        let mut depth = vec![0.0f32; n];
        let variance = vec![0.5f32; n];

        let mut rng = Pcg32::new(42, 13);
        for y in 0..h {
            for x in 0..w {
                let idx = y * w + x;
                let noise = (rng.next_f32() - 0.5) * 0.2;
                if x < w / 2 {
                    // Foreground slanted plane: depth increases linearly with x (slope = 0.05).
                    depth[idx] = 2.0 + (x as f32) * 0.05;
                    color[idx] = Vec3::splat((0.8 + noise).max(0.0));
                } else {
                    // Background plane far behind (huge depth jump, identical normal).
                    depth[idx] = 20.0;
                    color[idx] = Vec3::splat((0.1 + noise).max(0.0));
                }
            }
        }

        let input = AtrousInput {
            width: w,
            height: h,
            color: &color,
            normal: &normal,
            depth: &depth,
            variance: Some(&variance),
        };
        let denoised = atrous_denoise(&input, &AtrousConfig::default());

        // Check crisp step across depth-only silhouette at x=15 vs x=16.
        let fg_edge = denoised[8 * w + 15].x;
        let bg_edge = denoised[8 * w + 16].x;
        assert!(
            fg_edge > 0.70 && bg_edge < 0.20,
            "depth-only silhouette edge should remain sharp: fg={fg_edge}, bg={bg_edge}"
        );

        // Check noise reduction on the slanted foreground plane (x in 2..14).
        let fg_err = |buf: &[Vec3]| -> f32 {
            let mut sum = 0.0f32;
            let mut cnt = 0.0f32;
            for y in 2..(h - 2) {
                for x in 2..14 {
                    let d = buf[y * w + x].x - 0.8;
                    sum += d * d;
                    cnt += 1.0;
                }
            }
            sum / cnt
        };
        assert!(
            fg_err(&denoised) < fg_err(&color) * 0.25,
            "slanted plane should still be denoised smoothly"
        );
    }

    #[test]
    fn end_to_end_pathtracer_and_atrous_denoiser_reduces_error() {
        use crate::path_tracer::{
            PathTracer, PtAccumulator, PtCamera, PtConfig, PtLight, PtMaterial, PtScene,
        };

        let mut b = PtScene::builder();
        let wall = b.add_material(PtMaterial::lambertian(Vec3::new(0.7, 0.7, 0.7)));
        let floor = b.add_material(PtMaterial::lambertian(Vec3::new(0.6, 0.25, 0.2)));
        b.add_quad(
            Vec3::new(-2.0, 0.0, -2.0),
            Vec3::new(2.0, 0.0, -2.0),
            Vec3::new(2.0, 0.0, 2.0),
            Vec3::new(-2.0, 0.0, 2.0),
            floor,
        );
        b.add_quad(
            Vec3::new(-2.0, 0.0, -2.0),
            Vec3::new(-2.0, 3.0, -2.0),
            Vec3::new(2.0, 3.0, -2.0),
            Vec3::new(2.0, 0.0, -2.0),
            wall,
        );
        b.add_light(PtLight::AreaQuad {
            corner: Vec3::new(-0.5, 2.5, -0.5),
            edge_u: Vec3::new(1.0, 0.0, 0.0),
            edge_v: Vec3::new(0.0, 0.0, 1.0),
            emission: Vec3::splat(10.0),
            two_sided: true,
        });
        let scene = b.build();
        let camera = PtCamera::look_at(
            Vec3::new(0.0, 1.0, 2.5),
            Vec3::new(0.0, 0.8, -1.0),
            Vec3::Y,
            50.0_f32.to_radians(),
            1.0,
        );

        let pt = PathTracer::new(PtConfig {
            max_bounces: 3,
            rr_start_bounce: 2,
            ..Default::default()
        });

        let w = 16;
        let h = 16;
        let mut noisy_accum = PtAccumulator::new(w, h);
        pt.render_samples(&scene, &camera, &mut noisy_accum, 2);

        let mut ref_accum = PtAccumulator::new(w, h);
        pt.render_samples(&scene, &camera, &mut ref_accum, 64);

        let denoised = denoise_accumulator(&noisy_accum, &AtrousConfig::default());

        let mse = |a: &[Vec3], b: &[Vec3]| -> f32 {
            a.iter()
                .zip(b.iter())
                .map(|(x, y)| (*x - *y).length_squared())
                .sum::<f32>()
                / (a.len() as f32)
        };
        let mse_noisy = mse(noisy_accum.color(), ref_accum.color());
        let mse_denoised = mse(&denoised, ref_accum.color());
        assert!(
            mse_denoised < mse_noisy,
            "expected À-Trous denoiser to reduce error vs 64-spp ref: noisy={mse_noisy}, denoised={mse_denoised}"
        );
    }
}
