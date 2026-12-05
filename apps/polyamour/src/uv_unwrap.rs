// SPDX-License-Identifier: GPL-3.0-only
//! Tri-planar box UV unwrap and Best-Fit shelf-packing atlas builder for Polyamour.
//!
//! Pure-Rust, zero-dependency UV unwrapping pipeline operating on indexed triangle
//! meshes `(verts: &[[f32; 3]], tris: &[[u32; 3]])`:
//! - [`box_project_uvs`]: computes dominant-axis tri-planar box-projection UVs per
//!   triangle (preserving positive UV winding on all 6 faces) and groups edge-adjacent
//!   coplanar faces into contiguous [`UvIsland`]s.
//! - [`pack_uv_islands`]: packs all UV islands into `[0.0, 1.0]^2` with configurable
//!   texel padding via Best-Fit Decreasing Height shelf packing and binary-searched
//!   optimal uniform texel-density scaling, guaranteeing zero overlap and high
//!   packing efficiency.
//! - [`unwrap_box_and_pack`]: one-shot convenience wrapper combining both stages.

use std::collections::{HashMap, VecDeque};

/// Dominant projection axis for tri-planar box UV projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BoxAxis {
    PosX,
    NegX,
    PosY,
    NegY,
    PosZ,
    NegZ,
}

impl BoxAxis {
    /// Determine the dominant signed Cartesian axis for a face normal.
    #[inline]
    pub fn from_normal(n: [f32; 3]) -> Self {
        let ax = n[0].abs();
        let ay = n[1].abs();
        let az = n[2].abs();
        if az >= ax && az >= ay {
            if n[2] >= 0.0 { BoxAxis::PosZ } else { BoxAxis::NegZ }
        } else if ay >= ax {
            if n[1] >= 0.0 { BoxAxis::PosY } else { BoxAxis::NegY }
        } else if n[0] >= 0.0 {
            BoxAxis::PosX
        } else {
            BoxAxis::NegX
        }
    }

    /// Orientation-preserving 2D projection of a 3D point onto this box face.
    ///
    /// Chosen so that every CCW 3D triangle facing this axis projects to a
    /// positively oriented (non-mirrored) 2D UV triangle.
    #[inline]
    pub fn project(self, p: [f32; 3]) -> [f32; 2] {
        match self {
            BoxAxis::PosX => [p[1], p[2]],
            BoxAxis::NegX => [-p[1], p[2]],
            BoxAxis::PosY => [-p[0], p[2]],
            BoxAxis::NegY => [p[0], p[2]],
            BoxAxis::PosZ => [p[0], p[1]],
            BoxAxis::NegZ => [p[0], -p[1]],
        }
    }
}

/// Axis-aligned 2D bounding box in UV space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UvRect {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

impl UvRect {
    #[inline]
    pub fn new(min: [f32; 2], max: [f32; 2]) -> Self {
        Self { min, max }
    }

    #[inline]
    pub fn width(self) -> f32 {
        (self.max[0] - self.min[0]).max(0.0)
    }

    #[inline]
    pub fn height(self) -> f32 {
        (self.max[1] - self.min[1]).max(0.0)
    }

    #[inline]
    pub fn area(self) -> f32 {
        self.width() * self.height()
    }

    /// Returns true if two UV rectangles strictly overlap (shrunk by `eps` to ignore touching).
    #[inline]
    pub fn overlaps(self, other: Self, eps: f32) -> bool {
        self.min[0] + eps < other.max[0]
            && self.max[0] - eps > other.min[0]
            && self.min[1] + eps < other.max[1]
            && self.max[1] - eps > other.min[1]
    }

    /// Minimum separating gap between two non-overlapping rectangles along U or V.
    /// Returns a negative value if they overlap.
    #[inline]
    pub fn separation(self, other: Self) -> f32 {
        let dx = (other.min[0] - self.max[0]).max(self.min[0] - other.max[0]);
        let dy = (other.min[1] - self.max[1]).max(self.min[1] - other.max[1]);
        dx.max(dy)
    }
}

/// A contiguous group of coplanar / same-axis triangles sharing a local UV chart.
#[derive(Clone, Debug, PartialEq)]
pub struct UvIsland {
    /// Indices into the mesh's triangle slice belonging to this island.
    pub triangles: Vec<usize>,
    /// Dominant projection axis shared by all faces in this island.
    pub axis: BoxAxis,
    /// Bounding box of the island's UVs (local `[0, w] x [0, h]` before packing,
    /// packed position inside `[0.0, 1.0]^2` after [`pack_uv_islands`]).
    pub bounds: UvRect,
}

/// Configuration for [`pack_uv_islands`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PackConfig {
    /// Minimum separation in texels between adjacent islands (and half-margin at atlas borders).
    pub padding_texels: f32,
    /// Target atlas texture resolution in pixels (e.g., `1024`).
    pub texture_size: u32,
    /// Allow orientation-preserving 90° CCW rotation of tall islands to minimize shelf height.
    pub allow_rotate_90: bool,
}

impl Default for PackConfig {
    fn default() -> Self {
        Self {
            padding_texels: 4.0,
            texture_size: 1024,
            allow_rotate_90: true,
        }
    }
}

/// Complete result of [`unwrap_box_and_pack`].
#[derive(Clone, Debug, PartialEq)]
pub struct UvUnwrapResult {
    /// Per-triangle corner UVs `tri_uvs[ti][0..3]` in `[0.0, 1.0]^2`.
    pub tri_uvs: Vec<[[f32; 2]; 3]>,
    /// Packed UV islands with updated atlas bounding boxes.
    pub islands: Vec<UvIsland>,
    /// Atlas packing efficiency in `[0.0, 1.0]` (sum of packed island AABB areas).
    pub packing_efficiency: f32,
}

/// Compute dominant-axis tri-planar box-projection UVs per triangle and group
/// edge-adjacent coplanar triangles into contiguous [`UvIsland`]s.
///
/// - Two edge-adjacent triangles are merged into the same island when they share
///   the same dominant [`BoxAxis`] AND the angle between their face normals is
///   `<= coplanar_angle_deg`.
/// - Each island's UVs are translated to start at `(0.0, 0.0)` while preserving
///   uniform world-space scale across all islands.
pub fn box_project_uvs(
    verts: &[[f32; 3]],
    tris: &[[u32; 3]],
    coplanar_angle_deg: f32,
) -> (Vec<[[f32; 2]; 3]>, Vec<UvIsland>) {
    let nt = tris.len();
    if nt == 0 || verts.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let mut tri_uvs: Vec<[[f32; 2]; 3]> = Vec::with_capacity(nt);
    let mut tri_normals: Vec<[f32; 3]> = Vec::with_capacity(nt);
    let mut tri_axes: Vec<BoxAxis> = Vec::with_capacity(nt);

    // Map undirected vertex-index edges to incident triangles for adjacency.
    let mut edge_tris: HashMap<(u32, u32), Vec<usize>> = HashMap::with_capacity(nt * 2);

    for (ti, &[a, b, c]) in tris.iter().enumerate() {
        let pa = verts.get(a as usize).copied().unwrap_or([0.0; 3]);
        let pb = verts.get(b as usize).copied().unwrap_or([0.0; 3]);
        let pc = verts.get(c as usize).copied().unwrap_or([0.0; 3]);

        let n = normalize3(cross3(sub3(pb, pa), sub3(pc, pa)));
        let axis = BoxAxis::from_normal(n);
        tri_normals.push(n);
        tri_axes.push(axis);
        tri_uvs.push([axis.project(pa), axis.project(pb), axis.project(pc)]);

        for (u, v) in [(a, b), (b, c), (c, a)] {
            let key = if u < v { (u, v) } else { (v, u) };
            edge_tris.entry(key).or_default().push(ti);
        }
    }

    // Build per-triangle neighbor lists.
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); nt];
    for inc in edge_tris.values() {
        if inc.len() < 2 {
            continue;
        }
        for i in 0..inc.len() {
            for j in (i + 1)..inc.len() {
                let ta = inc[i];
                let tb = inc[j];
                adj[ta].push(tb);
                adj[tb].push(ta);
            }
        }
    }

    let cos_thresh = coplanar_angle_deg.clamp(0.0, 180.0).to_radians().cos();
    let mut visited = vec![false; nt];
    let mut islands: Vec<UvIsland> = Vec::new();
    let mut queue: VecDeque<usize> = VecDeque::new();

    for start in 0..nt {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        queue.push_back(start);
        let axis = tri_axes[start];
        let mut group = Vec::new();

        while let Some(cur) = queue.pop_front() {
            group.push(cur);
            let n_cur = tri_normals[cur];
            for &nb in &adj[cur] {
                if visited[nb] || tri_axes[nb] != axis {
                    continue;
                }
                if dot3(n_cur, tri_normals[nb]) >= cos_thresh - 1e-6 {
                    visited[nb] = true;
                    queue.push_back(nb);
                }
            }
        }

        group.sort_unstable();

        // Compute local UV AABB and translate island to start at (0, 0).
        let mut min_u = f32::INFINITY;
        let mut min_v = f32::INFINITY;
        let mut max_u = f32::NEG_INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        for &ti in &group {
            for uv in &tri_uvs[ti] {
                min_u = min_u.min(uv[0]);
                min_v = min_v.min(uv[1]);
                max_u = max_u.max(uv[0]);
                max_v = max_v.max(uv[1]);
            }
        }
        if !min_u.is_finite() {
            min_u = 0.0;
            min_v = 0.0;
            max_u = 0.0;
            max_v = 0.0;
        }
        for &ti in &group {
            for uv in &mut tri_uvs[ti] {
                uv[0] -= min_u;
                uv[1] -= min_v;
            }
        }
        let bounds = UvRect::new([0.0, 0.0], [(max_u - min_u).max(0.0), (max_v - min_v).max(0.0)]);
        islands.push(UvIsland {
            triangles: group,
            axis,
            bounds,
        });
    }

    (tri_uvs, islands)
}

#[derive(Clone, Copy, Debug)]
struct Shelf {
    y: f32,
    height: f32,
    cursor_x: f32,
}

#[derive(Clone, Copy, Debug)]
struct PlacedIsland {
    island_idx: usize,
    x: f32,
    y: f32,
    rotated: bool,
}

/// Attempt Best-Fit Decreasing Height shelf packing of sorted islands at uniform
/// scale `scale` with inter-island padding `pad`. Returns placements if all
/// islands fit within `[0.0, 1.0]^2`.
fn try_pack_shelves(
    sorted_items: &[(usize, f32, f32, bool)],
    scale: f32,
    pad: f32,
) -> Option<Vec<PlacedIsland>> {
    let mut shelves: Vec<Shelf> = Vec::new();
    let mut total_y = 0.0f32;
    let mut placements = Vec::with_capacity(sorted_items.len());
    let eps = 1e-6f32;

    for &(idx, w, h, rotated) in sorted_items {
        let cw = w * scale + pad;
        let ch = h * scale + pad;
        if cw > 1.0 + eps || ch > 1.0 + eps {
            return None;
        }

        // Best-Fit: pick the existing shelf where this island fits with the
        // tightest height match (and smallest remaining width on tie).
        let mut best_shelf: Option<usize> = None;
        let mut best_waste = f32::INFINITY;
        for (si, sh) in shelves.iter().enumerate() {
            if ch <= sh.height + eps && sh.cursor_x + cw <= 1.0 + eps {
                let height_waste = (sh.height - ch).max(0.0);
                if height_waste < best_waste - 1e-7 {
                    best_waste = height_waste;
                    best_shelf = Some(si);
                }
            }
        }

        if let Some(si) = best_shelf {
            let sh = &mut shelves[si];
            placements.push(PlacedIsland {
                island_idx: idx,
                x: sh.cursor_x,
                y: sh.y,
                rotated,
            });
            sh.cursor_x += cw;
        } else {
            if total_y + ch > 1.0 + eps {
                return None;
            }
            let y = total_y;
            shelves.push(Shelf {
                y,
                height: ch,
                cursor_x: cw,
            });
            total_y += ch;
            placements.push(PlacedIsland {
                island_idx: idx,
                x: 0.0,
                y,
                rotated,
            });
        }
    }

    Some(placements)
}

/// Pack all [`UvIsland`]s into `[0.0, 1.0]^2` with configurable texel padding,
/// guaranteeing zero overlap, uniform texel density, and high packing efficiency.
///
/// Updates both `tri_uvs` and each island's `bounds` in place, and returns the
/// achieved packing efficiency (`sum(packed_island_aabb_area)` in `[0.0, 1.0]`).
pub fn pack_uv_islands(
    tri_uvs: &mut [[[f32; 2]; 3]],
    islands: &mut [UvIsland],
    config: PackConfig,
) -> f32 {
    let n = islands.len();
    if n == 0 {
        return 0.0;
    }

    // Normalized padding margin between islands (and half-margin at atlas borders).
    let raw_pad = (config.padding_texels.max(0.0) / config.texture_size.max(1) as f32).min(0.25);
    // Clamp pad if there are so many islands that pad-only grid wouldn't fit.
    let grid_dim = (n as f32).sqrt().ceil().max(1.0);
    let pad = raw_pad.min(0.5 / grid_dim);

    // Prepare sortable island descriptors: (island_idx, orient_w, orient_h, rotated).
    // If allow_rotate_90 is enabled, orient each island into landscape (h <= w)
    // to minimize shelf heights.
    let mut items: Vec<(usize, f32, f32, bool)> = Vec::with_capacity(n);
    let mut total_area = 0.0f32;
    let mut max_dim = 0.0f32;

    for (i, isl) in islands.iter().enumerate() {
        let w = isl.bounds.width().max(1e-6);
        let h = isl.bounds.height().max(1e-6);
        let (ow, oh, rot) = if config.allow_rotate_90 && h > w {
            (h, w, true)
        } else {
            (w, h, false)
        };
        total_area += ow * oh;
        max_dim = max_dim.max(ow).max(oh);
        items.push((i, ow, oh, rot));
    }

    // Sort by descending height, then descending width, then index for determinism.
    items.sort_by(|a, b| {
        b.2.total_cmp(&a.2)
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| a.0.cmp(&b.0))
    });

    // Upper bound on uniform scale: cannot exceed single-island fit or total area fit.
    let usable_single = (1.0 - pad).max(1e-5);
    let s_max_dim = if max_dim > 0.0 { usable_single / max_dim } else { 1.0 };
    let s_max_area = if total_area > 0.0 { (1.0 / total_area).sqrt() } else { 1.0 };
    let mut hi = s_max_dim.min(s_max_area);
    let mut lo = 0.0f32;

    // Binary search for the maximum uniform scale that packs cleanly into [0, 1]^2.
    let mut best_scale = 0.0f32;
    let mut best_placements: Option<Vec<PlacedIsland>> = None;

    if let Some(p) = try_pack_shelves(&items, hi, pad) {
        best_scale = hi;
        best_placements = Some(p);
    } else {
        for _ in 0..40 {
            let mid = 0.5 * (lo + hi);
            if let Some(p) = try_pack_shelves(&items, mid, pad) {
                lo = mid;
                best_scale = mid;
                best_placements = Some(p);
            } else {
                hi = mid;
            }
        }
    }

    let Some(placements) = best_placements else {
        return 0.0;
    };

    let half_pad = 0.5 * pad;
    let mut packed_area = 0.0f32;

    for pl in placements {
        let isl = &mut islands[pl.island_idx];
        let old_min = isl.bounds.min;
        let old_h = isl.bounds.height();
        let ox = pl.x + half_pad;
        let oy = pl.y + half_pad;

        let mut new_min = [f32::INFINITY; 2];
        let mut new_max = [f32::NEG_INFINITY; 2];

        for &ti in &isl.triangles {
            if ti >= tri_uvs.len() {
                continue;
            }
            for uv in &mut tri_uvs[ti] {
                let lu = uv[0] - old_min[0];
                let lv = uv[1] - old_min[1];
                // Orientation-preserving 90° CCW rotation: (u, v) -> (old_h - v, u).
                let (ru, rv) = if pl.rotated {
                    ((old_h - lv).max(0.0), lu)
                } else {
                    (lu, lv)
                };
                let pu = (ox + ru * best_scale).clamp(0.0, 1.0);
                let pv = (oy + rv * best_scale).clamp(0.0, 1.0);
                uv[0] = pu;
                uv[1] = pv;
                new_min[0] = new_min[0].min(pu);
                new_min[1] = new_min[1].min(pv);
                new_max[0] = new_max[0].max(pu);
                new_max[1] = new_max[1].max(pv);
            }
        }

        if new_min[0].is_finite() {
            isl.bounds = UvRect::new(new_min, new_max);
            packed_area += isl.bounds.area();
        }
    }

    packed_area.clamp(0.0, 1.0)
}

/// Convenience pipeline: tri-planar box-project UVs, group coplanar/adjacent
/// faces into islands, and shelf-pack all islands into `[0.0, 1.0]^2`.
pub fn unwrap_box_and_pack(
    verts: &[[f32; 3]],
    tris: &[[u32; 3]],
    coplanar_angle_deg: f32,
    config: PackConfig,
) -> UvUnwrapResult {
    let (mut tri_uvs, mut islands) = box_project_uvs(verts, tris, coplanar_angle_deg);
    let packing_efficiency = pack_uv_islands(&mut tri_uvs, &mut islands, config);
    UvUnwrapResult {
        tri_uvs,
        islands,
        packing_efficiency,
    }
}

// ---------------------------------------------------------------- math helpers

#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let l = dot3(v, v).sqrt();
    if l > 1e-12 && l.is_finite() {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        [0.0, 0.0, 1.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unit cube centered at origin (`[-0.5, 0.5]^3`), 8 shared vertices, 12 CCW outward triangles.
    fn make_unit_cube() -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
        let verts = vec![
            [-0.5, -0.5, -0.5], // 0
            [0.5, -0.5, -0.5],  // 1
            [0.5, 0.5, -0.5],   // 2
            [-0.5, 0.5, -0.5],  // 3
            [-0.5, -0.5, 0.5],  // 4
            [0.5, -0.5, 0.5],   // 5
            [0.5, 0.5, 0.5],    // 6
            [-0.5, 0.5, 0.5],   // 7
        ];
        let tris = vec![
            // +Z
            [4, 5, 6], [4, 6, 7],
            // -Z
            [0, 3, 2], [0, 2, 1],
            // +X
            [1, 2, 6], [1, 6, 5],
            // -X
            [0, 4, 7], [0, 7, 3],
            // +Y
            [3, 7, 6], [3, 6, 2],
            // -Y
            [0, 1, 5], [0, 5, 4],
        ];
        (verts, tris)
    }

    fn uv_tri_signed_area(uv: [[f32; 2]; 3]) -> f32 {
        let e1 = [uv[1][0] - uv[0][0], uv[1][1] - uv[0][1]];
        let e2 = [uv[2][0] - uv[0][0], uv[2][1] - uv[0][1]];
        0.5 * (e1[0] * e2[1] - e1[1] * e2[0])
    }

    #[test]
    fn cube_box_projection_groups_six_islands_with_positive_winding() {
        let (verts, tris) = make_unit_cube();
        let (tri_uvs, islands) = box_project_uvs(&verts, &tris, 45.0);

        assert_eq!(tri_uvs.len(), 12);
        assert_eq!(islands.len(), 6, "Unit cube must produce exactly 6 UV islands");

        for isl in &islands {
            assert_eq!(isl.triangles.len(), 2, "Each cube face island has 2 triangles");
            assert!((isl.bounds.width() - 1.0).abs() < 1e-5);
            assert!((isl.bounds.height() - 1.0).abs() < 1e-5);
        }

        // Every projected triangle must have positive (non-flipped) UV area.
        for (ti, &uv) in tri_uvs.iter().enumerate() {
            let area = uv_tri_signed_area(uv);
            assert!(area > 0.49, "Triangle {ti} had non-positive UV area {area}");
        }
    }

    #[test]
    fn pack_cube_islands_zero_overlap_padding_and_high_efficiency() {
        let (verts, tris) = make_unit_cube();
        let cfg = PackConfig {
            padding_texels: 4.0,
            texture_size: 1024,
            allow_rotate_90: true,
        };
        let res = unwrap_box_and_pack(&verts, &tris, 45.0, cfg);
        assert_eq!(res.islands.len(), 6);

        let expected_pad = cfg.padding_texels / cfg.texture_size as f32;

        // All UVs strictly inside [0.0, 1.0]^2.
        for uv in &res.tri_uvs {
            for p in uv {
                assert!(p[0] >= 0.0 && p[0] <= 1.0, "U out of bounds: {}", p[0]);
                assert!(p[1] >= 0.0 && p[1] <= 1.0, "V out of bounds: {}", p[1]);
            }
        }

        // Zero overlap & at least expected_pad separation between every pair of islands.
        for i in 0..res.islands.len() {
            for j in (i + 1)..res.islands.len() {
                let a = res.islands[i].bounds;
                let b = res.islands[j].bounds;
                assert!(!a.overlaps(b, 0.0), "Islands {i} and {j} overlap: {a:?} vs {b:?}");
                let sep = a.separation(b);
                assert!(
                    sep >= expected_pad - 1e-4,
                    "Islands {i} and {j} separation {sep} < padding {expected_pad}"
                );
            }
        }

        // 6 equal squares in a 3x2 grid achieve ~66.7% theoretical max; with tiny padding expect > 63%.
        assert!(
            res.packing_efficiency > 0.63,
            "Expected high cube packing efficiency (> 0.63), got {}",
            res.packing_efficiency
        );
    }

    #[test]
    fn shelf_packer_packs_mixed_aspect_islands_with_zero_overlap_and_high_efficiency() {
        // Construct 12 disconnected rectangular quads of varying aspect ratios in the XY plane.
        let dims: [(f32, f32); 12] = [
            (4.0, 2.0), (1.0, 3.5), (3.0, 2.0), (2.0, 2.0),
            (1.5, 4.0), (2.5, 1.5), (3.0, 1.0), (1.0, 2.5),
            (2.0, 1.5), (1.5, 1.5), (2.5, 1.0), (1.0, 1.0),
        ];
        let mut verts = Vec::new();
        let mut tris = Vec::new();
        for (k, &(w, h)) in dims.iter().enumerate() {
            let ox = (k as f32) * 10.0; // disconnected in 3D -> separate islands
            let base = verts.len() as u32;
            verts.push([ox, 0.0, 0.0]);
            verts.push([ox + w, 0.0, 0.0]);
            verts.push([ox + w, h, 0.0]);
            verts.push([ox, h, 0.0]);
            tris.push([base, base + 1, base + 2]);
            tris.push([base, base + 2, base + 3]);
        }

        let cfg = PackConfig {
            padding_texels: 2.0,
            texture_size: 512,
            allow_rotate_90: true,
        };
        let res = unwrap_box_and_pack(&verts, &tris, 30.0, cfg);
        assert_eq!(res.islands.len(), 12);

        let expected_pad = cfg.padding_texels / cfg.texture_size as f32;
        for i in 0..res.islands.len() {
            let a = res.islands[i].bounds;
            assert!(a.min[0] >= 0.0 && a.max[0] <= 1.0);
            assert!(a.min[1] >= 0.0 && a.max[1] <= 1.0);
            for j in (i + 1)..res.islands.len() {
                let b = res.islands[j].bounds;
                assert!(!a.overlaps(b, 0.0), "Overlap between islands {i} and {j}");
                assert!(a.separation(b) >= expected_pad - 1e-4);
            }
        }

        // Mixed rectangles with 90-deg landscape orientation + best-fit shelf packing
        // should comfortably exceed 70% atlas utilization.
        assert!(
            res.packing_efficiency > 0.70,
            "Expected packing efficiency > 0.70, got {}",
            res.packing_efficiency
        );
    }

    #[test]
    fn coplanar_grid_merges_into_single_island_and_fills_atlas() {
        // A 4x4 subdivided flat quad in XY should merge into 1 single UV island.
        let mut verts = Vec::new();
        let mut tris = Vec::new();
        for iy in 0..=4 {
            for ix in 0..=4 {
                verts.push([ix as f32, iy as f32, 0.0]);
            }
        }
        for iy in 0..4 {
            for ix in 0..4 {
                let v00 = (iy * 5 + ix) as u32;
                let v10 = v00 + 1;
                let v01 = v00 + 5;
                let v11 = v01 + 1;
                tris.push([v00, v10, v11]);
                tris.push([v00, v11, v01]);
            }
        }

        let cfg = PackConfig {
            padding_texels: 4.0,
            texture_size: 1024,
            allow_rotate_90: false,
        };
        let res = unwrap_box_and_pack(&verts, &tris, 15.0, cfg);
        assert_eq!(res.islands.len(), 1);
        assert_eq!(res.islands[0].triangles.len(), 32);
        assert!(
            res.packing_efficiency > 0.98,
            "Single square island should fill ~99% of atlas, got {}",
            res.packing_efficiency
        );
    }
}
