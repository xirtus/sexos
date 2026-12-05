// SPDX-License-Identifier: GPL-3.0-only
//! Non-destructive 3D triangle mesh modifiers for Polyamour.
//!
//! All modifiers operate on indexed triangle meshes `(Vec<[f32; 3]>, Vec<[u32; 3]>)`
//! without mutating their inputs:
//! - [`apply_mirror`]: mirrors geometry across X, Y, or Z, merges vertices within
//!   `merge_eps` of the symmetry plane, and flips triangle winding on the mirrored
//!   copy so outward surface normals remain consistent.
//! - [`apply_array`]: linear instancing of `count` copies displaced by `offset`.
//! - [`apply_subdivide_midpoint`]: 1-to-4 midpoint triangle subdivision with shared
//!   undirected edge-midpoint deduplication for watertight manifold output.

use std::collections::HashMap;

/// Indexed triangle mesh representation `(vertices, triangles)`.
pub type TriMesh = (Vec<[f32; 3]>, Vec<[u32; 3]>);

/// Symmetry plane axis for [`apply_mirror`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorAxis {
    X = 0,
    Y = 1,
    Z = 2,
}

impl MirrorAxis {
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Composable non-destructive modifier entry for [`apply_modifier_stack`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Modifier {
    Mirror { axis: MirrorAxis, merge_eps: f32 },
    Array { count: usize, offset: [f32; 3] },
    SubdivideMidpoint,
}

/// Non-destructively mirror a triangle mesh across `axis` (plane `coord == 0`).
///
/// - Vertices with `|coord| <= merge_eps` are snapped to `0.0` and shared between
///   the original and mirrored halves so the seam stays watertight.
/// - All mirrored triangles have their winding reversed (`[a, b, c] -> [ma, mc, mb]`)
///   to compensate for the negative-determinant reflection and preserve outward normals.
/// - Triangles lying entirely on the symmetry plane (all 3 vertices merged) are not
///   duplicated, preventing coplanar double-sided faces.
pub fn apply_mirror(
    verts: &[[f32; 3]],
    tris: &[[u32; 3]],
    axis: MirrorAxis,
    merge_eps: f32,
) -> TriMesh {
    let ax = axis.index();
    let eps = merge_eps.max(0.0);

    let mut out_verts: Vec<[f32; 3]> = verts.to_vec();
    let mut mirror_map: Vec<u32> = Vec::with_capacity(verts.len());

    for i in 0..verts.len() {
        if out_verts[i][ax].abs() <= eps {
            out_verts[i][ax] = 0.0;
            mirror_map.push(i as u32);
        } else {
            let mut mv = out_verts[i];
            mv[ax] = -mv[ax];
            let idx = out_verts.len() as u32;
            out_verts.push(mv);
            mirror_map.push(idx);
        }
    }

    let mut out_tris: Vec<[u32; 3]> = Vec::with_capacity(tris.len().saturating_mul(2));
    for &[a, b, c] in tris {
        if (a as usize) >= verts.len()
            || (b as usize) >= verts.len()
            || (c as usize) >= verts.len()
        {
            continue;
        }
        out_tris.push([a, b, c]);

        let ma = mirror_map[a as usize];
        let mb = mirror_map[b as usize];
        let mc = mirror_map[c as usize];

        // Skip duplicating triangles that lie entirely on the symmetry plane or are degenerate.
        if (ma == a && mb == b && mc == c) || ma == mb || mb == mc || mc == ma {
            continue;
        }
        // Flip winding order to keep outward normals consistent after reflection.
        out_tris.push([ma, mc, mb]);
    }

    (out_verts, out_tris)
}

/// Non-destructively repeat a triangle mesh `count` times with incremental `offset`.
///
/// Copy `k` (`0..count`) is translated by `k * offset`. Returns an empty mesh when `count == 0`.
pub fn apply_array(
    verts: &[[f32; 3]],
    tris: &[[u32; 3]],
    count: usize,
    offset: [f32; 3],
) -> TriMesh {
    if count == 0 || verts.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let mut out_verts = Vec::with_capacity(verts.len().saturating_mul(count));
    let mut out_tris = Vec::with_capacity(tris.len().saturating_mul(count));

    for k in 0..count {
        let base = (k * verts.len()) as u32;
        let kf = k as f32;
        let dx = offset[0] * kf;
        let dy = offset[1] * kf;
        let dz = offset[2] * kf;

        for &v in verts {
            out_verts.push([v[0] + dx, v[1] + dy, v[2] + dz]);
        }
        for &[a, b, c] in tris {
            if (a as usize) < verts.len()
                && (b as usize) < verts.len()
                && (c as usize) < verts.len()
            {
                out_tris.push([a + base, b + base, c + base]);
            }
        }
    }

    (out_verts, out_tris)
}

/// Non-destructively subdivide every triangle into 4 watertight sub-triangles by
/// inserting deduplicated midpoints along every shared edge.
///
/// Winding order is preserved on all 4 child triangles (`[a, ab, ca]`, `[ab, b, bc]`,
/// `[ca, bc, c]`, `[ab, bc, ca]`).
pub fn apply_subdivide_midpoint(verts: &[[f32; 3]], tris: &[[u32; 3]]) -> TriMesh {
    let mut out_verts: Vec<[f32; 3]> = verts.to_vec();
    let mut out_tris: Vec<[u32; 3]> = Vec::with_capacity(tris.len().saturating_mul(4));
    let mut edge_midpoints: HashMap<(u32, u32), u32> = HashMap::with_capacity(tris.len() * 2);

    let mut get_midpoint = |u: u32, v: u32, verts_buf: &mut Vec<[f32; 3]>| -> u32 {
        let key = if u < v { (u, v) } else { (v, u) };
        if let Some(&idx) = edge_midpoints.get(&key) {
            return idx;
        }
        let p = verts_buf[u as usize];
        let q = verts_buf[v as usize];
        let mid = [
            0.5 * (p[0] + q[0]),
            0.5 * (p[1] + q[1]),
            0.5 * (p[2] + q[2]),
        ];
        let idx = verts_buf.len() as u32;
        verts_buf.push(mid);
        edge_midpoints.insert(key, idx);
        idx
    };

    for &[a, b, c] in tris {
        if (a as usize) >= verts.len()
            || (b as usize) >= verts.len()
            || (c as usize) >= verts.len()
        {
            continue;
        }
        let ab = get_midpoint(a, b, &mut out_verts);
        let bc = get_midpoint(b, c, &mut out_verts);
        let ca = get_midpoint(c, a, &mut out_verts);

        out_tris.push([a, ab, ca]);
        out_tris.push([ab, b, bc]);
        out_tris.push([ca, bc, c]);
        out_tris.push([ab, bc, ca]);
    }

    (out_verts, out_tris)
}

/// Evaluate an ordered stack of [`Modifier`]s non-destructively.
pub fn apply_modifier_stack(
    verts: &[[f32; 3]],
    tris: &[[u32; 3]],
    stack: &[Modifier],
) -> TriMesh {
    let mut cur_verts = verts.to_vec();
    let mut cur_tris = tris.to_vec();
    for &m in stack {
        let (nv, nt) = match m {
            Modifier::Mirror { axis, merge_eps } => {
                apply_mirror(&cur_verts, &cur_tris, axis, merge_eps)
            }
            Modifier::Array { count, offset } => apply_array(&cur_verts, &cur_tris, count, offset),
            Modifier::SubdivideMidpoint => apply_subdivide_midpoint(&cur_verts, &cur_tris),
        };
        cur_verts = nv;
        cur_tris = nt;
    }
    (cur_verts, cur_tris)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compute 6x signed volume of a closed triangle mesh. Positive => outward CCW normals.
    fn signed_volume(verts: &[[f32; 3]], tris: &[[u32; 3]]) -> f32 {
        let mut vol6 = 0.0f32;
        for &[a, b, c] in tris {
            let p0 = verts[a as usize];
            let p1 = verts[b as usize];
            let p2 = verts[c as usize];
            let cx = p1[1] * p2[2] - p1[2] * p2[1];
            let cy = p1[2] * p2[0] - p1[0] * p2[2];
            let cz = p1[0] * p2[1] - p1[1] * p2[0];
            vol6 += p0[0] * cx + p0[1] * cy + p0[2] * cz;
        }
        vol6 / 6.0
    }

    /// Verify watertightness & consistent manifold orientation:
    /// every directed half-edge `(u, v)` appears exactly once and has an exact twin `(v, u)`.
    fn assert_watertight_manifold(tris: &[[u32; 3]]) {
        let mut directed: HashMap<(u32, u32), usize> = HashMap::new();
        for &[a, b, c] in tris {
            for &(u, v) in &[(a, b), (b, c), (c, a)] {
                assert_ne!(u, v, "degenerate edge ({u}, {v})");
                *directed.entry((u, v)).or_insert(0) += 1;
            }
        }
        for (&(u, v), &count) in &directed {
            assert_eq!(
                count, 1,
                "non-manifold directed edge ({u}, {v}) appears {count} times"
            );
            assert_eq!(
                directed.get(&(v, u)).copied().unwrap_or(0),
                1,
                "open boundary or flipped winding on edge ({u}, {v})"
            );
        }
    }

    /// Right half of a unit cube `x in [0, 1], y in [-1, 1], z in [-1, 1]`,
    /// intentionally open at `x = 0` so mirroring across X closes it into a 2x2x2 cube.
    fn open_half_cube() -> TriMesh {
        let verts = vec![
            // Seam vertices on x = 0 (with tiny jitter inside merge_eps to test snapping)
            [1e-6, -1.0, -1.0], // 0
            [0.0, 1.0, -1.0],   // 1
            [0.0, 1.0, 1.0],    // 2
            [-1e-6, -1.0, 1.0], // 3
            // Outer vertices at x = 1
            [1.0, -1.0, -1.0],  // 4
            [1.0, 1.0, -1.0],   // 5
            [1.0, 1.0, 1.0],    // 6
            [1.0, -1.0, 1.0],   // 7
        ];
        // Outward CCW faces (5 faces = 10 tris; x=0 face omitted)
        let tris = vec![
            // +X face (x = 1)
            [4, 5, 6],
            [4, 6, 7],
            // +Y face (y = 1)
            [1, 2, 6],
            [1, 6, 5],
            // -Y face (y = -1)
            [0, 4, 7],
            [0, 7, 3],
            // +Z face (z = 1)
            [3, 7, 6],
            [3, 6, 2],
            // -Z face (z = -1)
            [0, 1, 5],
            [0, 5, 4],
        ];
        (verts, tris)
    }

    /// Closed unit cube `[-1, 1]^3` (8 vertices, 12 outward CCW triangles).
    fn closed_cube() -> TriMesh {
        let verts = vec![
            [-1.0, -1.0, -1.0], // 0
            [1.0, -1.0, -1.0],  // 1
            [1.0, 1.0, -1.0],   // 2
            [-1.0, 1.0, -1.0],  // 3
            [-1.0, -1.0, 1.0],  // 4
            [1.0, -1.0, 1.0],   // 5
            [1.0, 1.0, 1.0],    // 6
            [-1.0, 1.0, 1.0],   // 7
        ];
        let tris = vec![
            // -Z
            [0, 3, 2],
            [0, 2, 1],
            // +Z
            [4, 5, 6],
            [4, 6, 7],
            // -Y
            [0, 1, 5],
            [0, 5, 4],
            // +Y
            [3, 7, 6],
            [3, 6, 2],
            // -X
            [0, 4, 7],
            [0, 7, 3],
            // +X
            [1, 2, 6],
            [1, 6, 5],
        ];
        (verts, tris)
    }

    #[test]
    fn mirror_merges_seam_flips_winding_and_stays_watertight() {
        let (hv, ht) = open_half_cube();
        let (mv, mt) = apply_mirror(&hv, &ht, MirrorAxis::X, 1e-4);

        // 4 seam vertices merged + 4 outer vertices + 4 mirrored outer vertices = 12 vertices
        assert_eq!(mv.len(), 12);
        // 10 original tris + 10 mirrored tris = 20 tris
        assert_eq!(mt.len(), 20);
        // Seam vertices snapped exactly to x = 0.0
        for idx in 0..4 {
            assert_eq!(mv[idx][0], 0.0);
        }

        // Closed 2x2x2 cube must be watertight with outward normals (signed volume == +8.0)
        assert_watertight_manifold(&mt);
        let vol = signed_volume(&mv, &mt);
        assert!(
            (vol - 8.0).abs() < 1e-4,
            "expected outward signed volume +8.0, got {vol}"
        );
    }

    #[test]
    fn array_duplicates_with_exact_counts_and_offsets() {
        let (cv, ct) = closed_cube();
        let (av, at) = apply_array(&cv, &ct, 4, [3.0, 0.0, 0.0]);

        assert_eq!(av.len(), cv.len() * 4);
        assert_eq!(at.len(), ct.len() * 4);
        assert_watertight_manifold(&at);

        // Each of the 4 cubes has volume 8.0 -> total signed volume = 32.0
        let vol = signed_volume(&av, &at);
        assert!((vol - 32.0).abs() < 1e-4, "expected volume 32.0, got {vol}");

        // 4th copy vertex 0 shifted by 3 * [3, 0, 0] = [9, 0, 0]
        assert_eq!(av[3 * cv.len()], [8.0, -1.0, -1.0]);

        // count == 0 returns empty mesh
        let (ev, et) = apply_array(&cv, &ct, 0, [1.0, 0.0, 0.0]);
        assert!(ev.is_empty() && et.is_empty());
    }

    #[test]
    fn subdivide_midpoint_deduplicates_edges_and_preserves_watertightness() {
        let (cv, ct) = closed_cube();
        assert_watertight_manifold(&ct);

        // 1st subdivision: V = 8 + 18 = 26, F = 12 * 4 = 48
        let (v1, t1) = apply_subdivide_midpoint(&cv, &ct);
        assert_eq!(v1.len(), 26, "expected V + E = 8 + 18 = 26 unique vertices");
        assert_eq!(t1.len(), 48, "expected 4 * 12 = 48 sub-triangles");
        assert_watertight_manifold(&t1);
        assert!((signed_volume(&v1, &t1) - 8.0).abs() < 1e-4);

        // 2nd subdivision: E1 = 72 -> V2 = 26 + 72 = 98, F2 = 48 * 4 = 192
        let (v2, t2) = apply_subdivide_midpoint(&v1, &t1);
        assert_eq!(v2.len(), 98, "expected V1 + E1 = 26 + 72 = 98 unique vertices");
        assert_eq!(t2.len(), 192, "expected 4 * 48 = 192 sub-triangles");
        assert_watertight_manifold(&t2);
        assert!((signed_volume(&v2, &t2) - 8.0).abs() < 1e-4);
    }

    #[test]
    fn modifier_stack_composes_mirror_subdivide_and_array() {
        let (hv, ht) = open_half_cube();
        let stack = [
            Modifier::Mirror {
                axis: MirrorAxis::X,
                merge_eps: 1e-4,
            },
            Modifier::SubdivideMidpoint,
            Modifier::Array {
                count: 2,
                offset: [4.0, 0.0, 0.0],
            },
        ];
        let (sv, st) = apply_modifier_stack(&hv, &ht, &stack);
        // Mirror -> 20 tris; Subdivide -> 80 tris; Array(2) -> 160 tris
        assert_eq!(st.len(), 160);
        assert_watertight_manifold(&st);
        let vol = signed_volume(&sv, &st);
        assert!((vol - 16.0).abs() < 1e-4, "expected volume 16.0, got {vol}");
    }
}
