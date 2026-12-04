// SPDX-License-Identifier: GPL-3.0-only
//! Position-Based Dynamics (PBD) cloth solver and rigid-body AABB impulse
//! resolution for Polyamour.
//!
//! Pure-Rust, zero-dependency physics engine featuring:
//! - [`PbdCloth`]: Verlet / Position-Based Dynamics particle solver with
//!   structural, shear, and bend distance constraints, pinned vertices
//!   (`inv_mass == 0.0`), gravity, aerodynamic per-triangle wind, velocity
//!   damping, and ground-plane + sphere + AABB collision projection.
//! - [`RigidBodyWorld`]: 3D rigid-body AABB simulation with pairwise AABB-AABB,
//!   plane-AABB, and sphere-AABB impulse resolution (restitution + Coulomb
//!   friction) and Baumgarte positional correction.

// ---------------------------------------------------------------------------
// Internal 3D vector helpers
// ---------------------------------------------------------------------------

#[inline]
fn v_add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn v_sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn v_scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn v_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn v_cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn v_len_sq(a: [f32; 3]) -> f32 {
    v_dot(a, a)
}

#[inline]
fn v_len(a: [f32; 3]) -> f32 {
    v_len_sq(a).sqrt()
}

#[inline]
fn v_normalize_or(a: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let l = v_len(a);
    if l > 1e-8 {
        v_scale(a, 1.0 / l)
    } else {
        fallback
    }
}

// ---------------------------------------------------------------------------
// Shared colliders & AABB
// ---------------------------------------------------------------------------

/// Infinite half-space plane collider defined by `dot(p, normal) >= offset`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaneCollider {
    /// Unit outward normal pointing into the valid (non-penetrating) half-space.
    pub normal: [f32; 3],
    /// Signed distance of the plane from the origin along `normal`.
    pub offset: f32,
    /// Tangential surface friction in `[0.0, 1.0]`.
    pub friction: f32,
}

impl PlaneCollider {
    /// Create a plane collider with normalized normal.
    pub fn new(normal: [f32; 3], offset: f32, friction: f32) -> Self {
        Self {
            normal: v_normalize_or(normal, [0.0, 1.0, 0.0]),
            offset,
            friction: friction.clamp(0.0, 1.0),
        }
    }

    /// Convenience constructor for a horizontal ground plane at `y = height`.
    pub fn ground(height: f32, friction: f32) -> Self {
        Self::new([0.0, 1.0, 0.0], height, friction)
    }

    /// Signed distance from `point` to the plane (`< 0` means penetrating).
    #[inline]
    pub fn signed_distance(&self, point: [f32; 3]) -> f32 {
        v_dot(point, self.normal) - self.offset
    }
}

/// Solid sphere collider.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SphereCollider {
    pub center: [f32; 3],
    pub radius: f32,
    /// Tangential surface friction in `[0.0, 1.0]`.
    pub friction: f32,
}

impl SphereCollider {
    pub fn new(center: [f32; 3], radius: f32, friction: f32) -> Self {
        Self {
            center,
            radius: radius.max(0.0),
            friction: friction.clamp(0.0, 1.0),
        }
    }
}

/// Axis-aligned bounding box in 3D space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Aabb {
    /// Create an AABB from center and half-extents (clamped non-negative).
    #[inline]
    pub fn from_center_half_extents(center: [f32; 3], half_extents: [f32; 3]) -> Self {
        let hx = half_extents[0].abs();
        let hy = half_extents[1].abs();
        let hz = half_extents[2].abs();
        Self {
            min: [center[0] - hx, center[1] - hy, center[2] - hz],
            max: [center[0] + hx, center[1] + hy, center[2] + hz],
        }
    }

    #[inline]
    pub fn center(&self) -> [f32; 3] {
        [
            0.5 * (self.min[0] + self.max[0]),
            0.5 * (self.min[1] + self.max[1]),
            0.5 * (self.min[2] + self.max[2]),
        ]
    }

    #[inline]
    pub fn half_extents(&self) -> [f32; 3] {
        [
            0.5 * (self.max[0] - self.min[0]),
            0.5 * (self.max[1] - self.min[1]),
            0.5 * (self.max[2] - self.min[2]),
        ]
    }

    /// Returns `true` if `self` and `other` overlap on all three axes.
    #[inline]
    pub fn intersects(&self, other: &Self) -> bool {
        self.min[0] < other.max[0]
            && self.max[0] > other.min[0]
            && self.min[1] < other.max[1]
            && self.max[1] > other.min[1]
            && self.min[2] < other.max[2]
            && self.max[2] > other.min[2]
    }

    /// Compute minimum-penetration separating axis between `self` (A) and `other` (B).
    ///
    /// Returns `Some((normal_a_to_b, penetration_depth))` if overlapping.
    pub fn overlap(&self, other: &Self) -> Option<([f32; 3], f32)> {
        let c_a = self.center();
        let c_b = other.center();
        let h_a = self.half_extents();
        let h_b = other.half_extents();

        let dx = c_b[0] - c_a[0];
        let ox = h_a[0] + h_b[0] - dx.abs();
        if ox <= 0.0 {
            return None;
        }

        let dy = c_b[1] - c_a[1];
        let oy = h_a[1] + h_b[1] - dy.abs();
        if oy <= 0.0 {
            return None;
        }

        let dz = c_b[2] - c_a[2];
        let oz = h_a[2] + h_b[2] - dz.abs();
        if oz <= 0.0 {
            return None;
        }

        // Choose axis of minimum penetration.
        if ox <= oy && ox <= oz {
            let sign = if dx >= 0.0 { 1.0 } else { -1.0 };
            Some(([sign, 0.0, 0.0], ox))
        } else if oy <= oz {
            let sign = if dy >= 0.0 { 1.0 } else { -1.0 };
            Some(([0.0, sign, 0.0], oy))
        } else {
            let sign = if dz >= 0.0 { 1.0 } else { -1.0 };
            Some(([0.0, 0.0, sign], oz))
        }
    }

    /// Closest point on (or inside) this AABB to `p`.
    #[inline]
    pub fn closest_point(&self, p: [f32; 3]) -> [f32; 3] {
        [
            p[0].clamp(self.min[0], self.max[0]),
            p[1].clamp(self.min[1], self.max[1]),
            p[2].clamp(self.min[2], self.max[2]),
        ]
    }
}

// ---------------------------------------------------------------------------
// Position-Based Dynamics (PBD) Cloth Solver
// ---------------------------------------------------------------------------

/// A single PBD/Verlet particle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Particle {
    pub pos: [f32; 3],
    pub prev_pos: [f32; 3],
    pub vel: [f32; 3],
    /// Inverse mass (`0.0` marks a pinned / immovable vertex).
    pub inv_mass: f32,
}

impl Particle {
    pub fn new(pos: [f32; 3], mass: f32) -> Self {
        let inv_mass = if mass > 0.0 && mass.is_finite() {
            1.0 / mass
        } else {
            0.0
        };
        Self {
            pos,
            prev_pos: pos,
            vel: [0.0; 3],
            inv_mass,
        }
    }

    pub fn pinned(pos: [f32; 3]) -> Self {
        Self {
            pos,
            prev_pos: pos,
            vel: [0.0; 3],
            inv_mass: 0.0,
        }
    }

    #[inline]
    pub fn is_pinned(&self) -> bool {
        self.inv_mass == 0.0
    }
}

/// Classification of cloth distance constraints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstraintKind {
    /// Direct grid neighbors (1-hop horizontal / vertical).
    Structural,
    /// Diagonal neighbors across a quad cell.
    Shear,
    /// 2-hop neighbors resisting cloth folding/creasing.
    Bend,
}

/// PBD distance constraint maintaining `|p_b - p_a| == rest_len`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DistanceConstraint {
    pub a: usize,
    pub b: usize,
    pub rest_len: f32,
    /// Stiffness in `[0.0, 1.0]`.
    pub stiffness: f32,
    pub kind: ConstraintKind,
}

/// Uniform wind field with aerodynamic drag coefficient.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindField {
    /// Ambient air velocity vector (m/s).
    pub velocity: [f32; 3],
    /// Aerodynamic drag / lift coefficient (`>= 0.0`).
    pub drag: f32,
}

impl Default for WindField {
    fn default() -> Self {
        Self {
            velocity: [0.0; 3],
            drag: 0.0,
        }
    }
}

/// Position-Based Dynamics cloth simulation.
#[derive(Clone, Debug)]
pub struct PbdCloth {
    pub particles: Vec<Particle>,
    pub constraints: Vec<DistanceConstraint>,
    /// Optional triangle mesh connectivity (for aerodynamic wind & mesh export).
    pub triangles: Vec<[u32; 3]>,
    pub gravity: [f32; 3],
    pub wind: WindField,
    /// Per-substep velocity damping factor in `(0.0, 1.0]`.
    pub damping: f32,
    /// Number of integration substeps per [`step`](Self::step) call.
    pub substeps: usize,
    /// Gauss-Seidel constraint projection iterations per substep.
    pub solver_iterations: usize,
    pub planes: Vec<PlaneCollider>,
    pub spheres: Vec<SphereCollider>,
    pub aabbs: Vec<(Aabb, f32)>,
}

impl Default for PbdCloth {
    fn default() -> Self {
        Self::new()
    }
}

impl PbdCloth {
    /// Create an empty PBD cloth simulation with standard Earth gravity (`-9.81 Y`).
    pub fn new() -> Self {
        Self {
            particles: Vec::new(),
            constraints: Vec::new(),
            triangles: Vec::new(),
            gravity: [0.0, -9.81, 0.0],
            wind: WindField::default(),
            damping: 0.995,
            substeps: 2,
            solver_iterations: 8,
            planes: Vec::new(),
            spheres: Vec::new(),
            aabbs: Vec::new(),
        }
    }

    /// Build a rectangular cloth sheet in the XZ plane with `cols` x `rows` quads
    /// (`(cols + 1) * (rows + 1)` particles), automatically wiring structural,
    /// shear, and bend constraints plus triangle connectivity.
    ///
    /// - `origin` is the `(0, 0)` corner; `+X` goes across `cols`, `+Z` across `rows`.
    /// - Default stiffnesses: structural `1.0`, shear `0.7`, bend `0.35`.
    pub fn grid(
        cols: usize,
        rows: usize,
        spacing: f32,
        origin: [f32; 3],
        mass_per_particle: f32,
    ) -> Self {
        let mut cloth = Self::new();
        if cols == 0 || rows == 0 || spacing <= 0.0 {
            return cloth;
        }

        let nx = cols + 1;
        let nz = rows + 1;
        cloth.particles.reserve(nx * nz);
        for z in 0..nz {
            for x in 0..nx {
                let pos = [
                    origin[0] + x as f32 * spacing,
                    origin[1],
                    origin[2] + z as f32 * spacing,
                ];
                cloth.particles.push(Particle::new(pos, mass_per_particle));
            }
        }

        let idx = |x: usize, z: usize| -> usize { z * nx + x };

        // Structural constraints (1-hop horizontal and vertical)
        for z in 0..nz {
            for x in 0..nx {
                if x + 1 < nx {
                    cloth.add_constraint(idx(x, z), idx(x + 1, z), 1.0, ConstraintKind::Structural);
                }
                if z + 1 < nz {
                    cloth.add_constraint(idx(x, z), idx(x, z + 1), 1.0, ConstraintKind::Structural);
                }
            }
        }

        // Shear constraints (diagonals)
        for z in 0..rows {
            for x in 0..cols {
                cloth.add_constraint(idx(x, z), idx(x + 1, z + 1), 0.7, ConstraintKind::Shear);
                cloth.add_constraint(idx(x + 1, z), idx(x, z + 1), 0.7, ConstraintKind::Shear);
            }
        }

        // Bend constraints (2-hop horizontal and vertical)
        for z in 0..nz {
            for x in 0..nx {
                if x + 2 < nx {
                    cloth.add_constraint(idx(x, z), idx(x + 2, z), 0.35, ConstraintKind::Bend);
                }
                if z + 2 < nz {
                    cloth.add_constraint(idx(x, z), idx(x, z + 2), 0.35, ConstraintKind::Bend);
                }
            }
        }

        // Triangle mesh connectivity (2 CCW triangles per quad, +Y normal)
        cloth.triangles.reserve(cols * rows * 2);
        for z in 0..rows {
            for x in 0..cols {
                let a = idx(x, z) as u32;
                let b = idx(x + 1, z) as u32;
                let c = idx(x + 1, z + 1) as u32;
                let d = idx(x, z + 1) as u32;
                cloth.triangles.push([a, d, c]);
                cloth.triangles.push([a, c, b]);
            }
        }

        cloth
    }

    /// Add a distance constraint using the current distance between particles `a` and `b`.
    pub fn add_constraint(
        &mut self,
        a: usize,
        b: usize,
        stiffness: f32,
        kind: ConstraintKind,
    ) {
        if a >= self.particles.len() || b >= self.particles.len() || a == b {
            return;
        }
        let rest_len = v_len(v_sub(self.particles[b].pos, self.particles[a].pos));
        self.constraints.push(DistanceConstraint {
            a,
            b,
            rest_len,
            stiffness: stiffness.clamp(0.0, 1.0),
            kind,
        });
    }

    /// Pin a particle so it remains fixed at its current position.
    pub fn pin(&mut self, index: usize) {
        if let Some(p) = self.particles.get_mut(index) {
            p.inv_mass = 0.0;
            p.vel = [0.0; 3];
            p.prev_pos = p.pos;
        }
    }

    /// Unpin a particle with the given positive mass.
    pub fn unpin(&mut self, index: usize, mass: f32) {
        if let Some(p) = self.particles.get_mut(index) {
            p.inv_mass = if mass > 0.0 && mass.is_finite() {
                1.0 / mass
            } else {
                0.0
            };
        }
    }

    pub fn add_plane(&mut self, plane: PlaneCollider) {
        self.planes.push(plane);
    }

    pub fn add_sphere(&mut self, sphere: SphereCollider) {
        self.spheres.push(sphere);
    }

    pub fn add_aabb(&mut self, aabb: Aabb, friction: f32) {
        self.aabbs.push((aabb, friction.clamp(0.0, 1.0)));
    }

    /// Advance the cloth simulation by `dt` seconds.
    pub fn step(&mut self, dt: f32) {
        if dt <= 0.0 || !dt.is_finite() || self.particles.is_empty() {
            return;
        }
        let substeps = self.substeps.max(1);
        let sub_dt = dt / substeps as f32;
        let iters = self.solver_iterations.max(1);
        let damp = self.damping.clamp(0.0, 1.0);
        let n_particles = self.particles.len();
        let mut forces = vec![[0.0f32; 3]; n_particles];

        for _ in 0..substeps {
            // 1. Accumulate external forces (gravity + wind)
            for (i, p) in self.particles.iter().enumerate() {
                if p.inv_mass > 0.0 {
                    let mass = 1.0 / p.inv_mass;
                    forces[i] = v_scale(self.gravity, mass);
                } else {
                    forces[i] = [0.0; 3];
                }
            }

            if self.wind.drag > 0.0 {
                if !self.triangles.is_empty() {
                    // Aerodynamic wind force per triangle: F = drag * area * dot(v_rel, n) * n
                    for &[ia, ib, ic] in &self.triangles {
                        let (a, b, c) = (ia as usize, ib as usize, ic as usize);
                        if a >= n_particles || b >= n_particles || c >= n_particles {
                            continue;
                        }
                        let pa = self.particles[a].pos;
                        let pb = self.particles[b].pos;
                        let pc = self.particles[c].pos;
                        let cross = v_cross(v_sub(pb, pa), v_sub(pc, pa));
                        let double_area = v_len(cross);
                        if double_area <= 1e-8 {
                            continue;
                        }
                        let normal = v_scale(cross, 1.0 / double_area);
                        let area = 0.5 * double_area;
                        let avg_vel = v_scale(
                            v_add(
                                v_add(self.particles[a].vel, self.particles[b].vel),
                                self.particles[c].vel,
                            ),
                            1.0 / 3.0,
                        );
                        let rel_vel = v_sub(self.wind.velocity, avg_vel);
                        let f_mag = self.wind.drag * area * v_dot(rel_vel, normal);
                        let f_vert = v_scale(normal, f_mag / 3.0);
                        if self.particles[a].inv_mass > 0.0 {
                            forces[a] = v_add(forces[a], f_vert);
                        }
                        if self.particles[b].inv_mass > 0.0 {
                            forces[b] = v_add(forces[b], f_vert);
                        }
                        if self.particles[c].inv_mass > 0.0 {
                            forces[c] = v_add(forces[c], f_vert);
                        }
                    }
                } else {
                    // Fallback per-particle wind drag when no triangles are defined
                    for (i, p) in self.particles.iter().enumerate() {
                        if p.inv_mass > 0.0 {
                            let rel = v_sub(self.wind.velocity, p.vel);
                            forces[i] = v_add(forces[i], v_scale(rel, self.wind.drag));
                        }
                    }
                }
            }

            // 2. Verlet / symplectic Euler position prediction
            for (i, p) in self.particles.iter_mut().enumerate() {
                p.prev_pos = p.pos;
                if p.inv_mass > 0.0 {
                    let accel = v_scale(forces[i], p.inv_mass);
                    p.vel = v_add(v_scale(p.vel, damp), v_scale(accel, sub_dt));
                    p.pos = v_add(p.pos, v_scale(p.vel, sub_dt));
                }
            }

            // 3. Iterative PBD constraint & collision projection
            let inv_iters = 1.0 / iters as f32;
            for _ in 0..iters {
                for c in &self.constraints {
                    let wa = self.particles[c.a].inv_mass;
                    let wb = self.particles[c.b].inv_mass;
                    let w_sum = wa + wb;
                    if w_sum <= 0.0 {
                        continue;
                    }
                    let delta = v_sub(self.particles[c.b].pos, self.particles[c.a].pos);
                    let dist = v_len(delta);
                    if dist <= 1e-8 {
                        continue;
                    }
                    // Iteration-count normalized stiffness: k' = 1 - (1 - k)^(1/N)
                    let k_eff = 1.0 - (1.0 - c.stiffness).powf(inv_iters);
                    let err = (dist - c.rest_len) / dist * k_eff;
                    let corr = v_scale(delta, err / w_sum);
                    if wa > 0.0 {
                        self.particles[c.a].pos =
                            v_add(self.particles[c.a].pos, v_scale(corr, wa));
                    }
                    if wb > 0.0 {
                        self.particles[c.b].pos =
                            v_sub(self.particles[c.b].pos, v_scale(corr, wb));
                    }
                }

                // Plane collisions
                for plane in &self.planes {
                    for p in &mut self.particles {
                        if p.inv_mass <= 0.0 {
                            continue;
                        }
                        let sd = plane.signed_distance(p.pos);
                        if sd < 0.0 {
                            p.pos = v_add(p.pos, v_scale(plane.normal, -sd));
                            apply_surface_friction(p, plane.normal, plane.friction);
                        }
                    }
                }

                // Sphere collisions
                for sphere in &self.spheres {
                    for p in &mut self.particles {
                        if p.inv_mass <= 0.0 {
                            continue;
                        }
                        let delta = v_sub(p.pos, sphere.center);
                        let dist = v_len(delta);
                        if dist < sphere.radius {
                            let normal = if dist > 1e-8 {
                                v_scale(delta, 1.0 / dist)
                            } else {
                                [0.0, 1.0, 0.0]
                            };
                            p.pos = v_add(sphere.center, v_scale(normal, sphere.radius));
                            apply_surface_friction(p, normal, sphere.friction);
                        }
                    }
                }

                // AABB collisions
                for &(aabb, friction) in &self.aabbs {
                    for p in &mut self.particles {
                        if p.inv_mass <= 0.0 {
                            continue;
                        }
                        if p.pos[0] > aabb.min[0]
                            && p.pos[0] < aabb.max[0]
                            && p.pos[1] > aabb.min[1]
                            && p.pos[1] < aabb.max[1]
                            && p.pos[2] > aabb.min[2]
                            && p.pos[2] < aabb.max[2]
                        {
                            // Push out along the nearest face
                            let d_min = [
                                p.pos[0] - aabb.min[0],
                                p.pos[1] - aabb.min[1],
                                p.pos[2] - aabb.min[2],
                            ];
                            let d_max = [
                                aabb.max[0] - p.pos[0],
                                aabb.max[1] - p.pos[1],
                                aabb.max[2] - p.pos[2],
                            ];
                            let mut best_axis = 0;
                            let mut best_dist = d_min[0];
                            let mut best_sign = -1.0f32;
                            for ax in 0..3 {
                                if d_min[ax] < best_dist {
                                    best_dist = d_min[ax];
                                    best_axis = ax;
                                    best_sign = -1.0;
                                }
                                if d_max[ax] < best_dist {
                                    best_dist = d_max[ax];
                                    best_axis = ax;
                                    best_sign = 1.0;
                                }
                            }
                            let mut normal = [0.0f32; 3];
                            normal[best_axis] = best_sign;
                            p.pos[best_axis] = if best_sign < 0.0 {
                                aabb.min[best_axis]
                            } else {
                                aabb.max[best_axis]
                            };
                            apply_surface_friction(p, normal, friction);
                        }
                    }
                }
            }

            // 4. Derive post-projection velocities
            let inv_dt = 1.0 / sub_dt;
            for p in &mut self.particles {
                if p.inv_mass > 0.0 {
                    p.vel = v_scale(v_sub(p.pos, p.prev_pos), inv_dt);
                } else {
                    p.pos = p.prev_pos;
                    p.vel = [0.0; 3];
                }
            }
        }
    }

    /// Maximum absolute length error across all distance constraints (or by kind).
    pub fn max_constraint_error(&self, kind: Option<ConstraintKind>) -> f32 {
        let mut max_err = 0.0f32;
        for c in &self.constraints {
            if let Some(k) = kind {
                if c.kind != k {
                    continue;
                }
            }
            let dist = v_len(v_sub(self.particles[c.b].pos, self.particles[c.a].pos));
            max_err = max_err.max((dist - c.rest_len).abs());
        }
        max_err
    }

    /// Export current cloth particle positions and triangles as an indexed triangle mesh.
    pub fn to_tri_mesh(&self) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
        let verts = self.particles.iter().map(|p| p.pos).collect();
        (verts, self.triangles.clone())
    }
}

/// Damp tangential displacement on a colliding particle.
fn apply_surface_friction(p: &mut Particle, normal: [f32; 3], friction: f32) {
    if friction <= 0.0 {
        return;
    }
    let disp = v_sub(p.pos, p.prev_pos);
    let n_comp = v_dot(disp, normal);
    let tang = v_sub(disp, v_scale(normal, n_comp));
    p.pos = v_sub(p.pos, v_scale(tang, friction));
}

// ---------------------------------------------------------------------------
// Rigid-Body AABB Impulse Resolution
// ---------------------------------------------------------------------------

/// Axis-aligned rigid body with linear velocity, mass, restitution, and friction.
#[derive(Clone, Debug, PartialEq)]
pub struct RigidBodyAabb {
    pub pos: [f32; 3],
    pub vel: [f32; 3],
    pub half_extents: [f32; 3],
    /// Inverse mass (`0.0` = static / infinite mass).
    pub inv_mass: f32,
    /// Coefficient of restitution in `[0.0, 1.0]` (`1.0` = perfectly elastic).
    pub restitution: f32,
    /// Coulomb friction coefficient (`>= 0.0`).
    pub friction: f32,
}

impl RigidBodyAabb {
    /// Create a dynamic AABB rigid body.
    pub fn dynamic(
        pos: [f32; 3],
        half_extents: [f32; 3],
        mass: f32,
        restitution: f32,
        friction: f32,
    ) -> Self {
        let inv_mass = if mass > 0.0 && mass.is_finite() {
            1.0 / mass
        } else {
            0.0
        };
        Self {
            pos,
            vel: [0.0; 3],
            half_extents: [
                half_extents[0].abs(),
                half_extents[1].abs(),
                half_extents[2].abs(),
            ],
            inv_mass,
            restitution: restitution.clamp(0.0, 1.0),
            friction: friction.max(0.0),
        }
    }

    /// Create an immovable static AABB rigid body (`inv_mass = 0.0`).
    pub fn static_box(
        pos: [f32; 3],
        half_extents: [f32; 3],
        restitution: f32,
        friction: f32,
    ) -> Self {
        Self {
            pos,
            vel: [0.0; 3],
            half_extents: [
                half_extents[0].abs(),
                half_extents[1].abs(),
                half_extents[2].abs(),
            ],
            inv_mass: 0.0,
            restitution: restitution.clamp(0.0, 1.0),
            friction: friction.max(0.0),
        }
    }

    #[inline]
    pub fn is_static(&self) -> bool {
        self.inv_mass == 0.0
    }

    #[inline]
    pub fn aabb(&self) -> Aabb {
        Aabb::from_center_half_extents(self.pos, self.half_extents)
    }
}

/// Pairwise contact manifold between two rigid bodies (`body_a` -> `body_b`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactManifold {
    pub body_a: usize,
    pub body_b: usize,
    /// Unit contact normal pointing from `body_a` toward `body_b`.
    pub normal: [f32; 3],
    pub penetration: f32,
}

/// Resolve a single pairwise AABB-AABB collision (normal + friction impulse
/// and positional separation). Returns `Some(ContactManifold)` if overlapping.
pub fn resolve_aabb_pair_impulse(
    a: &mut RigidBodyAabb,
    b: &mut RigidBodyAabb,
    index_a: usize,
    index_b: usize,
    baumgarte_percent: f32,
    slop: f32,
) -> Option<ContactManifold> {
    let w_sum = a.inv_mass + b.inv_mass;
    if w_sum <= 0.0 {
        return None;
    }
    let (normal, penetration) = a.aabb().overlap(&b.aabb())?;

    // 1. Normal impulse
    let rv = v_sub(b.vel, a.vel);
    let vel_along_normal = v_dot(rv, normal);
    if vel_along_normal < 0.0 {
        let e = a.restitution.max(b.restitution);
        let j = -(1.0 + e) * vel_along_normal / w_sum;
        let impulse = v_scale(normal, j);
        a.vel = v_sub(a.vel, v_scale(impulse, a.inv_mass));
        b.vel = v_add(b.vel, v_scale(impulse, b.inv_mass));

        // 2. Coulomb tangential friction impulse
        let rv_post = v_sub(b.vel, a.vel);
        let tangent_raw = v_sub(rv_post, v_scale(normal, v_dot(rv_post, normal)));
        let t_len = v_len(tangent_raw);
        if t_len > 1e-6 {
            let tangent = v_scale(tangent_raw, 1.0 / t_len);
            let jt = -v_dot(rv_post, tangent) / w_sum;
            let mu = (a.friction * b.friction).sqrt();
            let jt_clamped = jt.clamp(-mu * j, mu * j);
            let f_impulse = v_scale(tangent, jt_clamped);
            a.vel = v_sub(a.vel, v_scale(f_impulse, a.inv_mass));
            b.vel = v_add(b.vel, v_scale(f_impulse, b.inv_mass));
        }
    }

    // 3. Baumgarte positional correction
    let corr_mag = ((penetration - slop).max(0.0) / w_sum) * baumgarte_percent.clamp(0.0, 1.0);
    if corr_mag > 0.0 {
        let corr = v_scale(normal, corr_mag);
        a.pos = v_sub(a.pos, v_scale(corr, a.inv_mass));
        b.pos = v_add(b.pos, v_scale(corr, b.inv_mass));
    }

    Some(ContactManifold {
        body_a: index_a,
        body_b: index_b,
        normal,
        penetration,
    })
}

/// Rigid-body world simulating axis-aligned boxes with impulse-based collisions.
#[derive(Clone, Debug)]
pub struct RigidBodyWorld {
    pub bodies: Vec<RigidBodyAabb>,
    pub gravity: [f32; 3],
    pub planes: Vec<PlaneCollider>,
    pub spheres: Vec<SphereCollider>,
    pub solver_iterations: usize,
    pub baumgarte_percent: f32,
    pub slop: f32,
}

impl Default for RigidBodyWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl RigidBodyWorld {
    pub fn new() -> Self {
        Self {
            bodies: Vec::new(),
            gravity: [0.0, -9.81, 0.0],
            planes: Vec::new(),
            spheres: Vec::new(),
            solver_iterations: 6,
            baumgarte_percent: 0.8,
            slop: 1e-4,
        }
    }

    pub fn add_body(&mut self, body: RigidBodyAabb) -> usize {
        let id = self.bodies.len();
        self.bodies.push(body);
        id
    }

    pub fn add_plane(&mut self, plane: PlaneCollider) {
        self.planes.push(plane);
    }

    pub fn add_sphere(&mut self, sphere: SphereCollider) {
        self.spheres.push(sphere);
    }

    /// Advance the rigid-body world by `dt` seconds and return pairwise AABB contacts
    /// detected during the step.
    pub fn step(&mut self, dt: f32) -> Vec<ContactManifold> {
        if dt <= 0.0 || !dt.is_finite() || self.bodies.is_empty() {
            return Vec::new();
        }

        // 1. Symplectic Euler integration
        for b in &mut self.bodies {
            if b.inv_mass > 0.0 {
                b.vel = v_add(b.vel, v_scale(self.gravity, dt));
                b.pos = v_add(b.pos, v_scale(b.vel, dt));
            }
        }

        let n = self.bodies.len();
        let iters = self.solver_iterations.max(1);
        let mut reported_contacts = Vec::new();

        for iter in 0..iters {
            // 2. Pairwise AABB-AABB impulse + positional resolution
            for i in 0..n {
                for j in (i + 1)..n {
                    let (left, right) = self.bodies.split_at_mut(j);
                    let a = &mut left[i];
                    let b = &mut right[0];
                    if let Some(m) = resolve_aabb_pair_impulse(
                        a,
                        b,
                        i,
                        j,
                        self.baumgarte_percent,
                        self.slop,
                    ) {
                        if iter == 0 {
                            reported_contacts.push(m);
                        }
                    }
                }
            }

            // 3. Plane-AABB impulse + positional resolution
            for plane in &self.planes {
                for b in &mut self.bodies {
                    if b.inv_mass <= 0.0 {
                        continue;
                    }
                    // Support radius of AABB along plane normal
                    let r = b.half_extents[0] * plane.normal[0].abs()
                        + b.half_extents[1] * plane.normal[1].abs()
                        + b.half_extents[2] * plane.normal[2].abs();
                    let sd = plane.signed_distance(b.pos) - r;
                    if sd < 0.0 {
                        let vn = v_dot(b.vel, plane.normal);
                        if vn < 0.0 {
                            let j = -(1.0 + b.restitution) * vn;
                            b.vel = v_add(b.vel, v_scale(plane.normal, j));

                            // Tangential friction
                            let tang_raw =
                                v_sub(b.vel, v_scale(plane.normal, v_dot(b.vel, plane.normal)));
                            let t_len = v_len(tang_raw);
                            if t_len > 1e-6 {
                                let t = v_scale(tang_raw, 1.0 / t_len);
                                let mu = (b.friction * plane.friction).sqrt();
                                let jt = (-v_dot(b.vel, t)).clamp(-mu * j, mu * j);
                                b.vel = v_add(b.vel, v_scale(t, jt));
                            }
                        }
                        // Positional push out of plane
                        b.pos = v_add(b.pos, v_scale(plane.normal, -sd));
                    }
                }
            }

            // 4. Sphere-AABB impulse + positional resolution
            for sphere in &self.spheres {
                for b in &mut self.bodies {
                    if b.inv_mass <= 0.0 {
                        continue;
                    }
                    let aabb = b.aabb();
                    let closest = aabb.closest_point(sphere.center);
                    let delta = v_sub(closest, sphere.center);
                    let dist = v_len(delta);
                    if dist < sphere.radius {
                        let normal = if dist > 1e-8 {
                            v_scale(delta, 1.0 / dist)
                        } else {
                            v_normalize_or(v_sub(b.pos, sphere.center), [0.0, 1.0, 0.0])
                        };
                        let pen = sphere.radius - dist;
                        let vn = v_dot(b.vel, normal);
                        if vn < 0.0 {
                            let j = -(1.0 + b.restitution) * vn;
                            b.vel = v_add(b.vel, v_scale(normal, j));

                            let tang_raw =
                                v_sub(b.vel, v_scale(normal, v_dot(b.vel, normal)));
                            let t_len = v_len(tang_raw);
                            if t_len > 1e-6 {
                                let t = v_scale(tang_raw, 1.0 / t_len);
                                let mu = (b.friction * sphere.friction).sqrt();
                                let jt = (-v_dot(b.vel, t)).clamp(-mu * j, mu * j);
                                b.vel = v_add(b.vel, v_scale(t, jt));
                            }
                        }
                        b.pos = v_add(b.pos, v_scale(normal, pen));
                    }
                }
            }
        }

        reported_contacts
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloth_grid_builds_structural_shear_bend_and_tris() {
        let cloth = PbdCloth::grid(4, 3, 0.25, [0.0, 2.0, 0.0], 0.1);
        assert_eq!(cloth.particles.len(), 5 * 4);
        assert_eq!(cloth.triangles.len(), 4 * 3 * 2);

        let structural = cloth
            .constraints
            .iter()
            .filter(|c| c.kind == ConstraintKind::Structural)
            .count();
        let shear = cloth
            .constraints
            .iter()
            .filter(|c| c.kind == ConstraintKind::Shear)
            .count();
        let bend = cloth
            .constraints
            .iter()
            .filter(|c| c.kind == ConstraintKind::Bend)
            .count();

        // Structural: 4*4 horiz + 5*3 vert = 31
        assert_eq!(structural, 31);
        // Shear: 4*3*2 = 24
        assert_eq!(shear, 24);
        // Bend: 3*4 horiz + 5*2 vert = 22
        assert_eq!(bend, 22);
    }

    #[test]
    fn pinned_vertices_stay_fixed_while_cloth_hangs_under_gravity() {
        let mut cloth = PbdCloth::grid(4, 4, 0.25, [0.0, 2.0, 0.0], 0.1);
        // Pin two top-edge corners (z=0, x=0 and z=0, x=4)
        cloth.pin(0);
        cloth.pin(4);
        let p0_init = cloth.particles[0].pos;
        let p4_init = cloth.particles[4].pos;

        for _ in 0..60 {
            cloth.step(1.0 / 60.0);
        }

        assert_eq!(cloth.particles[0].pos, p0_init);
        assert_eq!(cloth.particles[4].pos, p4_init);
        assert_eq!(cloth.particles[0].vel, [0.0; 3]);

        // Unpinned bottom-center particle must have fallen below y = 2.0
        let bottom_mid = cloth.particles[4 * 5 + 2].pos;
        assert!(
            bottom_mid[1] < 1.5,
            "expected hanging cloth to sag under gravity, got y={}",
            bottom_mid[1]
        );

        // Structural constraints should remain tightly satisfied
        let err = cloth.max_constraint_error(Some(ConstraintKind::Structural));
        assert!(
            err < 0.02,
            "structural constraint error too large: {err}"
        );
    }

    #[test]
    fn wind_pushes_hanging_cloth_in_wind_direction() {
        let mut cloth = PbdCloth::grid(3, 3, 0.3, [0.0, 2.0, 0.0], 0.1);
        // Pin entire z=0 row
        for x in 0..=3 {
            cloth.pin(x);
        }
        cloth.wind = WindField {
            velocity: [0.0, 0.0, 12.0],
            drag: 2.5,
        };

        // Run a baseline without wind
        let mut no_wind = cloth.clone();
        no_wind.wind = WindField::default();

        for _ in 0..60 {
            cloth.step(1.0 / 60.0);
            no_wind.step(1.0 / 60.0);
        }

        let avg_z_wind: f32 = cloth.particles.iter().map(|p| p.pos[2]).sum::<f32>()
            / cloth.particles.len() as f32;
        let avg_z_calm: f32 = no_wind.particles.iter().map(|p| p.pos[2]).sum::<f32>()
            / no_wind.particles.len() as f32;

        assert!(
            avg_z_wind > avg_z_calm + 0.05,
            "wind should push cloth in +Z: wind={avg_z_wind}, calm={avg_z_calm}"
        );
    }

    #[test]
    fn cloth_collides_with_ground_plane_and_sphere() {
        let mut cloth = PbdCloth::grid(6, 6, 0.25, [-0.75, 2.0, -0.75], 0.1);
        cloth.add_plane(PlaneCollider::ground(0.0, 0.3));
        let sphere = SphereCollider::new([0.0, 1.0, 0.0], 0.5, 0.2);
        cloth.add_sphere(sphere);

        for _ in 0..120 {
            cloth.step(1.0 / 60.0);
        }

        // Every particle must stay on or above ground and outside the sphere
        for (i, p) in cloth.particles.iter().enumerate() {
            assert!(
                p.pos[1] >= -1e-4,
                "particle {i} penetrated ground: y={}",
                p.pos[1]
            );
            let dist = v_len(v_sub(p.pos, sphere.center));
            assert!(
                dist >= sphere.radius - 1e-3,
                "particle {i} penetrated sphere: dist={dist} < r={}",
                sphere.radius
            );
        }

        // Center particle should drape over the top of the sphere (around y >= 1.45)
        let center_idx = 3 * 7 + 3;
        assert!(
            cloth.particles[center_idx].pos[1] > 1.35,
            "cloth center should drape over sphere, got y={}",
            cloth.particles[center_idx].pos[1]
        );
    }

    #[test]
    fn rigid_body_elastic_head_on_collision_exchanges_velocities() {
        let mut world = RigidBodyWorld::new();
        world.gravity = [0.0; 3];

        let mut a = RigidBodyAabb::dynamic([-1.0, 0.0, 0.0], [0.5, 0.5, 0.5], 1.0, 1.0, 0.0);
        a.vel = [2.0, 0.0, 0.0];
        let mut b = RigidBodyAabb::dynamic([1.0, 0.0, 0.0], [0.5, 0.5, 0.5], 1.0, 1.0, 0.0);
        b.vel = [-2.0, 0.0, 0.0];

        world.add_body(a);
        world.add_body(b);

        let mut total_contacts = 0;
        for _ in 0..60 {
            total_contacts += world.step(1.0 / 60.0).len();
        }

        assert!(total_contacts > 0, "boxes must collide");
        // Equal-mass perfectly elastic collision swaps velocities: A -> -2, B -> +2
        assert!(
            (world.bodies[0].vel[0] - (-2.0)).abs() < 1e-3,
            "expected body A vx ~ -2.0, got {}",
            world.bodies[0].vel[0]
        );
        assert!(
            (world.bodies[1].vel[0] - 2.0).abs() < 1e-3,
            "expected body B vx ~ +2.0, got {}",
            world.bodies[1].vel[0]
        );
        // Boxes must separate without lingering overlap
        assert!(!world.bodies[0].aabb().intersects(&world.bodies[1].aabb()));
    }

    #[test]
    fn rigid_body_stack_settles_on_static_floor_and_ground_plane() {
        let mut world = RigidBodyWorld::new();
        world.add_plane(PlaneCollider::ground(0.0, 0.5));

        // Static pedestal box from y=0 to y=1
        world.add_body(RigidBodyAabb::static_box(
            [0.0, 0.5, 0.0],
            [2.0, 0.5, 2.0],
            0.0,
            0.5,
        ));
        // Dynamic box dropped onto pedestal
        let box_id = world.add_body(RigidBodyAabb::dynamic(
            [0.0, 2.5, 0.0],
            [0.5, 0.5, 0.5],
            2.0,
            0.0,
            0.5,
        ));

        for _ in 0..180 {
            world.step(1.0 / 60.0);
        }

        // Dynamic box center should rest around y = 1.5 (pedestal top 1.0 + half-extent 0.5)
        let y = world.bodies[box_id].pos[1];
        assert!(
            (y - 1.5).abs() < 0.05,
            "expected dynamic box to rest on pedestal at y~1.5, got y={y}"
        );
        assert!(
            world.bodies[box_id].vel[1].abs() < 0.1,
            "box should have settled, vy={}",
            world.bodies[box_id].vel[1]
        );
    }

    #[test]
    fn rigid_body_bounces_off_ground_plane_with_restitution() {
        let mut world = RigidBodyWorld::new();
        world.add_plane(PlaneCollider::ground(0.0, 0.0));
        let mut body = RigidBodyAabb::dynamic([0.0, 1.0, 0.0], [0.5, 0.5, 0.5], 1.0, 0.8, 0.0);
        body.vel = [0.0, -5.0, 0.0];
        let id = world.add_body(body);

        // Step until impact and rebound
        let mut rebounded = false;
        for _ in 0..30 {
            world.step(1.0 / 60.0);
            if world.bodies[id].vel[1] > 2.0 {
                rebounded = true;
                break;
            }
        }
        assert!(rebounded, "bouncy rigid body should rebound upward from ground");
    }
}
