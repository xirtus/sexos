// SPDX-License-Identifier: GPL-3.0-only
//! Edit Mode's view of the edited mesh (its cage): every vertex projected to
//! the screen, and a depth and face-index buffer of its triangles, so overlays
//! hide what is behind the mesh (unless X-ray is on) and clicks find the face
//! under the pointer. Rebuilt only when the mesh or the view changes.
use super::proj::{seg_dist, Proj};
use crate::doc::{Doc, Elem, SelectMode};
use crate::draw::Rect;
use sex_3d::Vec3;

/// Face-winding cull mode in screen space (Y-down).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CullMode {
    /// Rasterize both front and back faces (default for Edit Mode cages).
    #[default]
    None,
    /// Cull clockwise-wound triangles in screen space (`area > 0`).
    BackCw,
    /// Cull counter-clockwise-wound triangles in screen space (`area < 0`).
    BackCcw,
}

/// Per-pass triangle culling and rasterization counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RasterStats {
    pub triangles_submitted: u64,
    pub triangles_culled: u64,
    pub triangles_drawn: u64,
}

/// Fast slice-fill clear for viewport colour and depth buffers.
#[inline]
pub fn clear_color_depth(color: &mut [u32], depth: &mut [f32], clear_color: u32, clear_depth: f32) {
    color.fill(clear_color);
    depth.fill(clear_depth);
}

pub struct EditView {
    pub rect: Rect,
    /// Depth key per pixel (larger is closer); -inf where empty.
    pub depth: Vec<f32>,
    /// Face index per pixel; u32::MAX where empty.
    pub face: Vec<u32>,
    /// World positions of the cage vertices.
    pub world: Vec<Vec3>,
    /// Screen position and depth key of each vertex (None: behind the eye).
    pub screen: Vec<Option<(f32, f32, f32)>>,
    pub edges: Vec<[u32; 2]>,
    /// World face centres (face dots).
    pub centers: Vec<Vec3>,
    pub center_screen: Vec<Option<(f32, f32, f32)>>,
    pub hidden_face: Vec<bool>,
    /// Active face culling mode used by [`Self::tri`].
    pub cull_mode: CullMode,
    /// Triangle submission, culling, and draw statistics from the last pass.
    pub stats: RasterStats,
}

impl EditView {
    pub fn build(d: &Doc, proj: &Proj) -> Option<EditView> {
        Self::build_with_cull(d, proj, CullMode::None)
    }

    pub fn build_with_cull(d: &Doc, proj: &Proj, cull_mode: CullMode) -> Option<EditView> {
        let (oi, mi) = crate::edit::active_mesh(d)?;
        let m = &d.scene.meshes[mi];
        let w = d.scene.world_matrix(oi);
        let r = proj.rect;
        let (rw, rh) = (r.w.max(0) as usize, r.h.max(0) as usize);
        let world: Vec<Vec3> = m.positions.iter().map(|&p| w.transform_point(p)).collect();
        let screen: Vec<Option<(f32, f32, f32)>> = world.iter().map(|&p| proj.project(p)).collect();
        let centers: Vec<Vec3> = (0..m.faces.len()).map(|f| w.transform_point(m.face_center(f))).collect();
        let center_screen = centers.iter().map(|&p| proj.project(p)).collect();
        let hidden_face: Vec<bool> = (0..m.faces.len()).map(|f| crate::edit::face_hidden(m, f, &d.edit_hidden)).collect();
        let mut ev = EditView {
            rect: r,
            depth: vec![f32::NEG_INFINITY; rw * rh],
            face: vec![u32::MAX; rw * rh],
            world,
            screen,
            edges: m.edges(),
            centers,
            center_screen,
            hidden_face,
            cull_mode,
            stats: RasterStats::default(),
        };
        for t in m.triangulate() {
            if ev.hidden_face[t.face as usize] {
                continue;
            }
            let p = t.verts.map(|v| ev.screen[v as usize]);
            if let [Some(a), Some(b), Some(c)] = p {
                ev.tri(a, b, c, t.face);
            }
        }
        Some(ev)
    }

    /// Fast slice-fill clear of depth, face-ID buffers, and render statistics.
    pub fn clear(&mut self) {
        self.depth.fill(f32::NEG_INFINITY);
        self.face.fill(u32::MAX);
        self.stats = RasterStats::default();
    }

    fn tri(&mut self, a: (f32, f32, f32), b: (f32, f32, f32), c: (f32, f32, f32), face: u32) {
        self.tri_with_cull(a, b, c, face, self.cull_mode);
    }

    pub fn tri_with_cull(
        &mut self,
        a: (f32, f32, f32),
        b: (f32, f32, f32),
        c: (f32, f32, f32),
        face: u32,
        cull: CullMode,
    ) {
        self.stats.triangles_submitted += 1;
        let r = self.rect;
        let (w, h) = (r.w, r.h);
        if w <= 0 || h <= 0 {
            self.stats.triangles_culled += 1;
            return;
        }
        let (ax, ay) = (a.0 - r.x as f32, a.1 - r.y as f32);
        let (bx, by) = (b.0 - r.x as f32, b.1 - r.y as f32);
        let (cx, cy) = (c.0 - r.x as f32, c.1 - r.y as f32);
        if !(ax.is_finite() && ay.is_finite() && bx.is_finite() && by.is_finite() && cx.is_finite() && cy.is_finite()) {
            self.stats.triangles_culled += 1;
            return;
        }
        // Screen-space frustum / AABB rejection before signed-area and edge setup.
        let min_x = ax.min(bx).min(cx);
        let max_x = ax.max(bx).max(cx);
        let min_y = ay.min(by).min(cy);
        let max_y = ay.max(by).max(cy);
        if max_x < 0.0 || min_x >= w as f32 || max_y < 0.0 || min_y >= h as f32 {
            self.stats.triangles_culled += 1;
            return;
        }
        let area = (bx - ax) * (cy - ay) - (cx - ax) * (by - ay);
        if area.abs() < 1e-9 {
            self.stats.triangles_culled += 1;
            return;
        }
        // Backface culling before reciprocal and incremental edge setup.
        match cull {
            CullMode::None => {}
            CullMode::BackCw if area > 0.0 => {
                self.stats.triangles_culled += 1;
                return;
            }
            CullMode::BackCcw if area < 0.0 => {
                self.stats.triangles_culled += 1;
                return;
            }
            _ => {}
        }
        let x0 = min_x.floor().max(0.0) as i32;
        let x1 = max_x.ceil().min(w as f32 - 1.0) as i32;
        let y0 = min_y.floor().max(0.0) as i32;
        let y1 = max_y.ceil().min(h as f32 - 1.0) as i32;
        if x1 < x0 || y1 < y0 {
            self.stats.triangles_culled += 1;
            return;
        }
        self.stats.triangles_drawn += 1;
        let inv = 1.0 / area;
        // Incremental barycentric stepping: w0(px, py) and w1(px, py) are affine in (px, py),
        // so stepping across a scanline costs 3 additions instead of two 2D cross products.
        let dw0_dx = (by - cy) * inv;
        let dw0_dy = (cx - bx) * inv;
        let dw1_dx = (cy - ay) * inv;
        let dw1_dy = (ax - cx) * inv;
        let dz_dw0 = a.2 - c.2;
        let dz_dw1 = b.2 - c.2;
        let dz_dx = dw0_dx * dz_dw0 + dw1_dx * dz_dw1;
        let px0 = x0 as f32 + 0.5;
        let py0 = y0 as f32 + 0.5;
        let mut w0_row = ((bx - px0) * (cy - py0) - (cx - px0) * (by - py0)) * inv;
        let mut w1_row = ((cx - px0) * (ay - py0) - (ax - px0) * (cy - py0)) * inv;
        let w_usize = w as usize;
        const EPS: f32 = -1e-4;
        for y in y0..=y1 {
            let row = y as usize * w_usize;
            let depth_row = &mut self.depth[row..row + w_usize];
            let face_row = &mut self.face[row..row + w_usize];
            let mut w0 = w0_row;
            let mut w1 = w1_row;
            let mut z = c.2 + w0 * dz_dw0 + w1 * dz_dw1;
            let mut entered = false;
            for x in x0 as usize..=x1 as usize {
                let w2 = 1.0 - w0 - w1;
                if w0 >= EPS && w1 >= EPS && w2 >= EPS {
                    entered = true;
                    if z > depth_row[x] {
                        depth_row[x] = z;
                        face_row[x] = face;
                    }
                } else if entered {
                    // Triangle scanlines are convex: once we exit, no further pixel on this row is inside.
                    break;
                }
                w0 += dw0_dx;
                w1 += dw1_dx;
                z += dz_dx;
            }
            w0_row += dw0_dy;
            w1_row += dw1_dy;
        }
    }

    /// Is a point at window (x, y) with depth key `z` in front of the mesh?
    pub fn visible(&self, x: f32, y: f32, z: f32) -> bool {
        let r = self.rect;
        let (ix, iy) = ((x - r.x as f32).floor() as i32, (y - r.y as f32).floor() as i32);
        let mut far = f32::INFINITY;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (xx, yy) = (ix + dx, iy + dy);
                if xx < 0 || yy < 0 || xx >= r.w || yy >= r.h {
                    continue;
                }
                far = far.min(self.depth[yy as usize * r.w as usize + xx as usize]);
            }
        }
        if !far.is_finite() {
            return true;
        }
        z >= far - (far.abs() * 4e-3 + 1e-6)
    }

    pub fn vert_visible(&self, v: u32, xray: bool) -> bool {
        match self.screen.get(v as usize).copied().flatten() {
            Some((x, y, z)) => xray || self.visible(x, y, z),
            None => false,
        }
    }

    /// The face under window pixel (x, y).
    pub fn face_at(&self, x: i32, y: i32) -> Option<u32> {
        let r = self.rect;
        if !r.contains(x, y) {
            return None;
        }
        let f = self.face[(y - r.y) as usize * r.w as usize + (x - r.x) as usize];
        (f != u32::MAX).then_some(f)
    }

    /// The element of the select mode nearest to the pointer.
    pub fn pick(&self, d: &Doc, x: i32, y: i32, xray: bool) -> Option<Elem> {
        let (fx, fy) = (x as f32, y as f32);
        let hidden = &d.edit_hidden;
        match d.select_mode {
            SelectMode::Vertex => {
                let mut best: Option<(f32, u32)> = None;
                const MAX_D2: f32 = 20.0 * 20.0;
                for (i, s) in self.screen.iter().enumerate() {
                    let Some((sx, sy, _)) = *s else { continue };
                    let (dx, dy) = (sx - fx, sy - fy);
                    let d2 = dx * dx + dy * dy;
                    if d2 >= MAX_D2 || best.is_some_and(|b| d2 >= b.0) {
                        continue;
                    }
                    if hidden.contains(&(i as u32)) || !self.vert_visible(i as u32, xray) {
                        continue;
                    }
                    best = Some((d2, i as u32));
                }
                best.map(|b| Elem::Vert(b.1))
            }
            SelectMode::Edge => {
                let mut best: Option<(f32, [u32; 2])> = None;
                for e in &self.edges {
                    if hidden.contains(&e[0]) || hidden.contains(&e[1]) {
                        continue;
                    }
                    let (Some(a), Some(b)) = (self.screen[e[0] as usize], self.screen[e[1] as usize]) else { continue };
                    let dist = seg_dist(fx, fy, (a.0, a.1), (b.0, b.1));
                    if dist > 15.0 || best.is_some_and(|b| dist >= b.0) {
                        continue;
                    }
                    // The nearest point of the edge must be visible.
                    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                    let l2 = (dx * dx + dy * dy).max(1e-6);
                    let t = (((fx - a.0) * dx + (fy - a.1) * dy) / l2).clamp(0.0, 1.0);
                    let (px, py, pz) = (a.0 + dx * t, a.1 + dy * t, a.2 + (b.2 - a.2) * t);
                    if xray || self.visible(px, py, pz) {
                        best = Some((dist, *e));
                    }
                }
                best.map(|b| Elem::Edge(b.1[0], b.1[1]))
            }
            SelectMode::Face => {
                if !xray {
                    if let Some(f) = self.face_at(x, y) {
                        return Some(Elem::Face(f));
                    }
                }
                let mut best: Option<(f32, u32)> = None;
                const MAX_D2: f32 = 15.0 * 15.0;
                for (i, c) in self.center_screen.iter().enumerate() {
                    let Some((sx, sy, sz)) = *c else { continue };
                    let (dx, dy) = (sx - fx, sy - fy);
                    let d2 = dx * dx + dy * dy;
                    if d2 >= MAX_D2 || best.is_some_and(|b| d2 >= b.0) {
                        continue;
                    }
                    if self.hidden_face[i] || !(xray || self.visible(sx, sy, sz)) {
                        continue;
                    }
                    best = Some((d2, i as u32));
                }
                best.map(|b| Elem::Face(b.1))
            }
        }
    }

    /// Elements of the select mode inside the window rectangle `b`.
    pub fn in_box(&self, d: &Doc, b: Rect, xray: bool) -> Vec<Elem> {
        let inside = |p: Option<(f32, f32, f32)>| p.is_some_and(|(x, y, _)| b.contains(x as i32, y as i32));
        let hidden = &d.edit_hidden;
        match d.select_mode {
            SelectMode::Vertex => (0..self.screen.len() as u32).filter(|&v| !hidden.contains(&v) && inside(self.screen[v as usize]) && self.vert_visible(v, xray)).map(Elem::Vert).collect(),
            SelectMode::Edge => self
                .edges
                .iter()
                .filter(|e| !hidden.contains(&e[0]) && !hidden.contains(&e[1]))
                .filter(|e| inside(self.screen[e[0] as usize]) && inside(self.screen[e[1] as usize]))
                .filter(|e| xray || self.vert_visible(e[0], false) || self.vert_visible(e[1], false))
                .map(|e| Elem::Edge(e[0], e[1]))
                .collect(),
            SelectMode::Face => (0..self.centers.len())
                .filter(|&f| !self.hidden_face[f] && inside(self.center_screen[f]))
                .filter(|&f| xray || self.center_screen[f].is_some_and(|(x, y, z)| self.visible(x, y, z)))
                .map(|f| Elem::Face(f as u32))
                .collect(),
        }
    }

    /// The edge nearest the pointer (any select mode), for loop cut and knife.
    pub fn nearest_edge(&self, d: &Doc, x: f32, y: f32, xray: bool, max: f32) -> Option<[u32; 2]> {
        let mut best: Option<(f32, [u32; 2])> = None;
        for e in &self.edges {
            if d.edit_hidden.contains(&e[0]) || d.edit_hidden.contains(&e[1]) {
                continue;
            }
            let (Some(a), Some(b)) = (self.screen[e[0] as usize], self.screen[e[1] as usize]) else { continue };
            let dist = seg_dist(x, y, (a.0, a.1), (b.0, b.1));
            if dist < max && best.is_none_or(|bb| dist < bb.0) && (xray || self.visible((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5, (a.2 + b.2) * 0.5)) {
                best = Some((dist, *e));
            }
        }
        best.map(|b| b.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_view(w: i32, h: i32) -> EditView {
        EditView {
            rect: Rect { x: 0, y: 0, w, h },
            depth: vec![f32::NEG_INFINITY; (w * h) as usize],
            face: vec![u32::MAX; (w * h) as usize],
            world: Vec::new(),
            screen: Vec::new(),
            edges: Vec::new(),
            centers: Vec::new(),
            center_screen: Vec::new(),
            hidden_face: Vec::new(),
            cull_mode: CullMode::None,
            stats: RasterStats::default(),
        }
    }

    #[test]
    fn incremental_tri_rasterizer_matches_direct_barycentric_reference() {
        let (w, h) = (64, 64);
        let mut ev = empty_view(w, h);
        // Overlapping front/back triangles covering both CW and CCW winding.
        let tris = [
            ((5.2, 6.3, 0.2), (55.7, 12.1, 0.4), (24.4, 58.8, 0.6), 1u32),
            ((12.0, 48.0, 0.7), (52.5, 44.2, 0.5), (30.1, 10.4, 0.3), 2u32),
        ];
        for &(a, b, c, f) in &tris {
            ev.tri(a, b, c, f);
        }

        // Direct per-pixel reference implementation.
        let mut ref_depth = vec![f32::NEG_INFINITY; (w * h) as usize];
        let mut ref_face = vec![u32::MAX; (w * h) as usize];
        for &(a, b, c, f) in &tris {
            let area = (b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1);
            let inv = 1.0 / area;
            for y in 0..h {
                let py = y as f32 + 0.5;
                for x in 0..w {
                    let px = x as f32 + 0.5;
                    let w0 = ((b.0 - px) * (c.1 - py) - (c.0 - px) * (b.1 - py)) * inv;
                    let w1 = ((c.0 - px) * (a.1 - py) - (a.0 - px) * (c.1 - py)) * inv;
                    let w2 = 1.0 - w0 - w1;
                    if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                        continue;
                    }
                    let z = w0 * a.2 + w1 * b.2 + w2 * c.2;
                    let i = (y * w + x) as usize;
                    if z > ref_depth[i] {
                        ref_depth[i] = z;
                        ref_face[i] = f;
                    }
                }
            }
        }

        assert_eq!(ev.face, ref_face, "face buffer mismatch vs reference");
        assert_eq!(ev.stats.triangles_submitted, 2);
        assert_eq!(ev.stats.triangles_culled, 0);
        assert_eq!(ev.stats.triangles_drawn, 2);
        for i in 0..(w * h) as usize {
            if ref_depth[i].is_finite() {
                assert!((ev.depth[i] - ref_depth[i]).abs() < 1e-5, "depth mismatch at {i}");
            } else {
                assert!(!ev.depth[i].is_finite());
            }
        }
    }

    #[test]
    fn backface_culling_and_frustum_aabb_rejection_update_stats_and_match_reference() {
        let (w, h) = (64, 64);
        // CW in Y-down screen space: area > 0
        let cw_tri = ((10.0, 10.0, 0.5), (50.0, 12.0, 0.5), (25.0, 50.0, 0.5), 10u32);
        // CCW in Y-down screen space: area < 0
        let ccw_tri = ((10.0, 10.0, 0.8), (25.0, 50.0, 0.8), (50.0, 12.0, 0.8), 20u32);
        // Off-screen frustum triangles (left, right, top, bottom)
        let off_left = ((-30.0, 10.0, 0.5), (-5.0, 10.0, 0.5), (-15.0, 30.0, 0.5), 30u32);
        let off_right = ((70.0, 10.0, 0.5), (95.0, 10.0, 0.5), (80.0, 30.0, 0.5), 31u32);
        let off_top = ((10.0, -30.0, 0.5), (30.0, -10.0, 0.5), (20.0, -5.0, 0.5), 32u32);
        let off_bottom = ((10.0, 70.0, 0.5), (30.0, 90.0, 0.5), (20.0, 80.0, 0.5), 33u32);
        // Degenerate zero-area triangle
        let degen = ((10.0, 10.0, 0.5), (20.0, 20.0, 0.5), (30.0, 30.0, 0.5), 34u32);

        let all = [cw_tri, ccw_tri, off_left, off_right, off_top, off_bottom, degen];

        // Cull CW backfaces -> only ccw_tri (face 20) should be drawn.
        let mut ev_cw = empty_view(w, h);
        ev_cw.cull_mode = CullMode::BackCw;
        for &(a, b, c, f) in &all {
            ev_cw.tri(a, b, c, f);
        }
        assert_eq!(ev_cw.stats.triangles_submitted, 7);
        assert_eq!(ev_cw.stats.triangles_culled, 6);
        assert_eq!(ev_cw.stats.triangles_drawn, 1);
        assert!(ev_cw.face.contains(&20));
        assert!(!ev_cw.face.contains(&10));

        // Bit-exact match against drawing only ccw_tri with CullMode::None.
        let mut ev_ref = empty_view(w, h);
        ev_ref.tri(ccw_tri.0, ccw_tri.1, ccw_tri.2, ccw_tri.3);
        assert_eq!(ev_cw.face, ev_ref.face);
        assert_eq!(ev_cw.depth, ev_ref.depth);

        // Cull CCW backfaces -> only cw_tri (face 10) should be drawn.
        let mut ev_ccw = empty_view(w, h);
        ev_ccw.cull_mode = CullMode::BackCcw;
        for &(a, b, c, f) in &all {
            ev_ccw.tri(a, b, c, f);
        }
        assert_eq!(ev_ccw.stats.triangles_submitted, 7);
        assert_eq!(ev_ccw.stats.triangles_culled, 6);
        assert_eq!(ev_ccw.stats.triangles_drawn, 1);
        assert!(ev_ccw.face.contains(&10));
        assert!(!ev_ccw.face.contains(&20));
    }

    #[test]
    fn slice_fill_clear_resets_buffers_and_stats() {
        let mut ev = empty_view(16, 16);
        ev.tri((1.0, 1.0, 0.5), (14.0, 2.0, 0.5), (8.0, 14.0, 0.5), 7);
        assert_eq!(ev.stats.triangles_drawn, 1);
        assert!(ev.face.contains(&7));

        ev.clear();
        assert_eq!(ev.stats, RasterStats::default());
        assert!(ev.face.iter().all(|&f| f == u32::MAX));
        assert!(ev.depth.iter().all(|&d| d == f32::NEG_INFINITY));

        let mut color = vec![0x1122_3344u32; 64];
        let mut depth = vec![0.5f32; 64];
        clear_color_depth(&mut color, &mut depth, 0xFF00_0000, f32::NEG_INFINITY);
        assert!(color.iter().all(|&c| c == 0xFF00_0000));
        assert!(depth.iter().all(|&d| d == f32::NEG_INFINITY));
    }
}
