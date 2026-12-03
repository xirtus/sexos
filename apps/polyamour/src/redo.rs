// SPDX-License-Identifier: GPL-3.0-only
//! Adjust Last Operation (`screen.redo_last` / F9): captures the pre-operator
//! document snapshot and typed parameters for the last redoable operator so
//! the user can tweak parameters live in the 3D Viewport's bottom-left card
//! without pushing extra undo steps.
use crate::doc::{Doc, EditSelection, Mode, SelectMode};
use crate::edit;
use sex_3d::ops;
use sex_3d::ops2;
use sex_3d::primitives;
use sex_3d::scene::{Light, LightKind, Object, ObjectData, Scene};
use sex_3d::{Mat4, Mesh, Quat, Vec3};
use std::collections::BTreeSet;

/// Primitive kind and its adjustable parameters.
#[derive(Clone, Debug, PartialEq)]
pub enum PrimKind {
    Plane { size: f32 },
    Cube { size: f32 },
    Circle { vertices: u32, radius: f32 },
    UvSphere { segments: u32, rings: u32, radius: f32 },
    IcoSphere { subdivisions: u32, radius: f32 },
    Cylinder { vertices: u32, radius: f32, depth: f32 },
    Cone { vertices: u32, radius1: f32, radius2: f32, depth: f32 },
    Torus { major_segments: u32, minor_segments: u32, major_radius: f32, minor_radius: f32 },
    Grid { x_subdivisions: u32, y_subdivisions: u32, size: f32 },
    Monkey,
}

impl PrimKind {
    pub fn from_arg(arg: &str) -> Option<Self> {
        Some(match arg {
            "plane" => Self::Plane { size: 2.0 },
            "cube" => Self::Cube { size: 2.0 },
            "circle" => Self::Circle { vertices: 32, radius: 1.0 },
            "uv_sphere" => Self::UvSphere { segments: 32, rings: 16, radius: 1.0 },
            "ico_sphere" => Self::IcoSphere { subdivisions: 2, radius: 1.0 },
            "cylinder" => Self::Cylinder { vertices: 32, radius: 1.0, depth: 2.0 },
            "cone" => Self::Cone { vertices: 32, radius1: 1.0, radius2: 0.0, depth: 2.0 },
            "torus" => Self::Torus { major_segments: 48, minor_segments: 12, major_radius: 1.0, minor_radius: 0.25 },
            "grid" => Self::Grid { x_subdivisions: 10, y_subdivisions: 10, size: 2.0 },
            "monkey" => Self::Monkey,
            _ => return None,
        })
    }

    pub fn object_name(&self) -> &'static str {
        match self {
            Self::Plane { .. } => "Plane",
            Self::Cube { .. } => "Cube",
            Self::Circle { .. } => "Circle",
            Self::UvSphere { .. } => "Sphere",
            Self::IcoSphere { .. } => "Icosphere",
            Self::Cylinder { .. } => "Cylinder",
            Self::Cone { .. } => "Cone",
            Self::Torus { .. } => "Torus",
            Self::Grid { .. } => "Grid",
            Self::Monkey => "Monkey",
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            Self::Plane { .. } => "Add Plane",
            Self::Cube { .. } => "Add Cube",
            Self::Circle { .. } => "Add Circle",
            Self::UvSphere { .. } => "Add UV Sphere",
            Self::IcoSphere { .. } => "Add Ico Sphere",
            Self::Cylinder { .. } => "Add Cylinder",
            Self::Cone { .. } => "Add Cone",
            Self::Torus { .. } => "Add Torus",
            Self::Grid { .. } => "Add Grid",
            Self::Monkey => "Add Monkey",
        }
    }

    pub fn build_mesh(&self) -> Mesh {
        match *self {
            Self::Plane { size } => primitives::plane(size.max(1e-4)),
            Self::Cube { size } => primitives::cube(size.max(1e-4)),
            Self::Circle { vertices, radius } => circle_mesh(vertices.clamp(3, 512), radius.max(1e-4)),
            Self::UvSphere { segments, rings, radius } => primitives::uv_sphere(segments.clamp(3, 256), rings.clamp(3, 256), radius.max(1e-4)),
            Self::IcoSphere { subdivisions, radius } => primitives::ico_sphere(subdivisions.clamp(1, 5), radius.max(1e-4)),
            Self::Cylinder { vertices, radius, depth } => primitives::cylinder(vertices.clamp(3, 256), radius.max(1e-4), depth.max(1e-4)),
            Self::Cone { vertices, radius1, radius2, depth } => primitives::cone(vertices.clamp(3, 256), radius1.max(0.0), radius2.max(0.0), depth.max(1e-4)),
            Self::Torus { major_segments, minor_segments, major_radius, minor_radius } => {
                primitives::torus(major_segments.clamp(3, 256), minor_segments.clamp(3, 128), major_radius.max(1e-4), minor_radius.max(1e-4))
            }
            Self::Grid { x_subdivisions, y_subdivisions, size } => primitives::grid(x_subdivisions.clamp(2, 128), y_subdivisions.clamp(2, 128), size.max(1e-4)),
            Self::Monkey => primitives::monkey(),
        }
    }
}

/// A filled circle of `n` vertices (matching `doc::circle`).
pub fn circle_mesh(n: u32, r: f32) -> Mesh {
    let mut m = Mesh::new();
    for i in 0..n {
        let a = core::f32::consts::TAU * i as f32 / n as f32;
        m.add_vertex(Vec3::new(r * a.cos(), r * a.sin(), 0.0));
    }
    m.add_face(&(0..n).collect::<Vec<_>>());
    m
}

/// Which light kind was added.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LightParams {
    Point { radius: f32 },
    Sun,
    Spot { angle_deg: f32, blend: f32 },
    Area { size: f32 },
}

impl LightParams {
    pub fn from_kind(k: LightKind) -> Self {
        match k {
            LightKind::Point => Self::Point { radius: 0.25 },
            LightKind::Sun => Self::Sun,
            LightKind::Spot { angle, blend } => Self::Spot { angle_deg: angle.to_degrees(), blend },
            LightKind::Area { size } => Self::Area { size },
        }
    }

    pub fn to_light(&self, power: f32) -> Light {
        let (kind, radius) = match *self {
            Self::Point { radius } => (LightKind::Point, radius.max(0.0)),
            Self::Sun => (LightKind::Sun, 0.25),
            Self::Spot { angle_deg, blend } => (LightKind::Spot { angle: angle_deg.clamp(1.0, 179.0).to_radians(), blend: blend.clamp(0.0, 1.0) }, 0.25),
            Self::Area { size } => (LightKind::Area { size: size.max(0.01) }, 0.25),
        };
        Light { kind, power: power.max(0.0), radius, ..Default::default() }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Point { .. } => "Point",
            Self::Sun => "Sun",
            Self::Spot { .. } => "Spot",
            Self::Area { .. } => "Area",
        }
    }
}

/// The parameterized operation that can be adjusted and re-run from the
/// pre-operator snapshot.
#[derive(Clone, Debug, PartialEq)]
pub enum RedoOp {
    AddPrimitive { kind: PrimKind, location: Vec3, rotation: Vec3 },
    AddLight { params: LightParams, power: f32, location: Vec3, rotation: Vec3 },
    AddCamera { location: Vec3, rotation: Vec3 },
    AddEmpty { location: Vec3, rotation: Vec3 },
    Subdivide { cuts: u32, edges: Vec<[u32; 2]> },
    Unsubdivide { iterations: u32, verts: Vec<u32> },
    Bevel { width: f32, segments: u32, edges: Vec<[u32; 2]> },
    Inset { thickness: f32, depth: f32, individual: bool, faces: Vec<u32> },
    LoopCut { edge: [u32; 2], cuts: u32 },
    SmoothVertices { factor: f32, iterations: u32, verts: Vec<u32> },
    MergeByDistance { distance: f32 },
    LimitedDissolve { angle_deg: f32 },
    Poke { offset: f32, faces: Vec<u32> },
    Spin { steps: u32, angle_deg: f32, offset: f32, center: Vec3, axis: Vec3, faces: Vec<u32>, edges: Vec<[u32; 2]>, verts: Vec<u32> },
    Translate { delta: Vec3 },
    Rotate { angle_deg: f32, axis: Vec3, center: Vec3 },
    Resize { scale: Vec3, center: Vec3 },
}

/// Captured pre-operator snapshot + adjustable parameters for the most recent
/// redoable operation.
#[derive(Clone)]
pub struct LastOp {
    pub title: String,
    pub base_scene: Scene,
    pub base_mode: Mode,
    pub base_select_mode: SelectMode,
    pub base_edit: EditSelection,
    pub base_hidden: BTreeSet<u32>,
    pub op: RedoOp,
    /// Whether the bottom-left Adjust Last Operation bar is shown.
    pub visible: bool,
    /// Whether the panel body is expanded (false = compact collapsed header).
    pub expanded: bool,
}

/// Pre-operator snapshot taken before `push_undo` mutates the document.
#[derive(Clone)]
pub struct Snapshot {
    scene: Scene,
    mode: Mode,
    select_mode: SelectMode,
    edit: EditSelection,
    hidden: BTreeSet<u32>,
}

impl Snapshot {
    pub fn capture(d: &Doc) -> Self {
        Self {
            scene: d.scene.clone(),
            mode: d.mode,
            select_mode: d.select_mode,
            edit: d.edit.clone(),
            hidden: d.edit_hidden.clone(),
        }
    }

    pub fn into_last_op(self, title: impl Into<String>, op: RedoOp) -> LastOp {
        LastOp {
            title: title.into(),
            base_scene: self.scene,
            base_mode: self.mode,
            base_select_mode: self.select_mode,
            base_edit: self.edit,
            base_hidden: self.hidden,
            op,
            visible: true,
            expanded: false,
        }
    }
}

/// Toggle or open the Adjust Last Operation panel (`screen.redo_last` / F9).
pub fn toggle_panel(d: &mut Doc) {
    let Some(last) = &mut d.last_op else {
        d.report = "No last operation to adjust".into();
        return;
    };
    if !last.visible {
        last.visible = true;
        last.expanded = true;
    } else {
        last.expanded = !last.expanded;
    }
}

/// Restore the pre-operator snapshot and re-run `d.last_op` with its current
/// parameters, WITHOUT pushing a new undo step.
pub fn reapply(d: &mut Doc) -> bool {
    let Some(last) = d.last_op.clone() else { return false };
    d.scene = last.base_scene.clone();
    d.mode = last.base_mode;
    d.select_mode = last.base_select_mode;
    d.edit = last.base_edit.clone();
    d.edit_hidden = last.base_hidden.clone();

    apply_op(d, &last.op);

    // Keep the LastOp intact (apply_op never pushes undo, and touch bumps gen).
    d.last_op = Some(last);
    d.touch();
    true
}

/// Execute `op` directly against `d` (assuming `d` is at the pre-operator
/// state and undo has already been recorded).
pub fn apply_op(d: &mut Doc, op: &RedoOp) {
    match op {
        RedoOp::AddPrimitive { kind, location, rotation } => {
            let mesh = kind.build_mesh();
            let i = d.scene.add_mesh_object(kind.object_name(), mesh);
            d.scene.objects[i].transform.location = *location;
            d.scene.objects[i].transform.rotation = Quat::from_euler_xyz(rotation.x, rotation.y, rotation.z);
            if d.mode == Mode::Edit {
                d.mode = Mode::Object;
            }
            d.select_only(Some(i));
        }
        RedoOp::AddLight { params, power, location, rotation } => {
            let mut o = Object::new(params.name(), ObjectData::Light(params.to_light(*power)));
            o.transform.location = *location;
            o.transform.rotation = Quat::from_euler_xyz(rotation.x, rotation.y, rotation.z);
            let i = d.scene.add_object(o);
            d.select_only(Some(i));
        }
        RedoOp::AddCamera { location, rotation } => {
            let mut o = Object::new("Camera", ObjectData::Camera(Default::default()));
            o.transform.location = *location;
            o.transform.rotation = Quat::from_euler_xyz(rotation.x, rotation.y, rotation.z);
            let i = d.scene.add_object(o);
            d.select_only(Some(i));
        }
        RedoOp::AddEmpty { location, rotation } => {
            let mut o = Object::new("Empty", ObjectData::Empty);
            o.transform.location = *location;
            o.transform.rotation = Quat::from_euler_xyz(rotation.x, rotation.y, rotation.z);
            let i = d.scene.add_object(o);
            d.select_only(Some(i));
        }
        RedoOp::Subdivide { cuts, edges } => {
            let Some((_, mi)) = edit::active_mesh(d) else { return };
            let sel = ops2::subdivide(&mut d.scene.meshes[mi], edges, (*cuts).max(1));
            crate::edit_ops::set_selection(d, &sel);
            edit::after_topology(d);
        }
        RedoOp::Unsubdivide { iterations, verts } => {
            let Some((_, mi)) = edit::active_mesh(d) else { return };
            let sel = ops2::unsubdivide(&mut d.scene.meshes[mi], verts, *iterations);
            crate::edit_ops::set_selection(d, &sel);
            edit::after_topology(d);
        }
        RedoOp::Bevel { width, segments, edges } => {
            let Some((_, mi)) = edit::active_mesh(d) else { return };
            let (m, faces) = edit::bevel_mesh(&d.scene.meshes[mi], edges, width.max(0.0), (*segments).max(1));
            d.scene.meshes[mi] = m;
            if !faces.is_empty() {
                edit::select_faces(d, &faces);
            }
            edit::flush(d);
        }
        RedoOp::Inset { thickness, depth, individual, faces } => {
            let Some((_, mi)) = edit::active_mesh(d) else { return };
            if *thickness > 0.0 {
                if *individual {
                    ops::inset_faces_individual(&mut d.scene.meshes[mi], faces, *thickness, *depth);
                } else {
                    ops::inset_region(&mut d.scene.meshes[mi], faces, *thickness, *depth);
                }
            }
            edit::select_faces(d, faces);
            edit::flush(d);
        }
        RedoOp::LoopCut { edge, cuts } => {
            let Some((_, mi)) = edit::active_mesh(d) else { return };
            let new = ops::loop_cut(&mut d.scene.meshes[mi], *edge, (*cuts).max(1));
            if !new.is_empty() {
                if d.select_mode == SelectMode::Face {
                    d.select_mode = SelectMode::Edge;
                }
                let set: BTreeSet<u32> = new.into_iter().collect();
                edit::select_verts_as_mode(d, &set, false);
                edit::after_topology(d);
            }
        }
        RedoOp::SmoothVertices { factor, iterations, verts } => {
            let Some((_, mi)) = edit::active_mesh(d) else { return };
            let f = factor.clamp(0.0, 1.0);
            let iters = (*iterations).clamp(1, 32);
            let m = &mut d.scene.meshes[mi];
            let adj = edit::adjacency(m);
            for _ in 0..iters {
                let prev = m.positions.clone();
                for &v in verts {
                    let nb = &adj[v as usize];
                    if nb.is_empty() {
                        continue;
                    }
                    let avg = nb.iter().fold(Vec3::ZERO, |a, &u| a + prev[u as usize]) / nb.len() as f32;
                    m.positions[v as usize] = prev[v as usize].lerp(avg, f);
                }
            }
        }
        RedoOp::MergeByDistance { distance } => {
            let Some((_, mi)) = edit::active_mesh(d) else { return };
            let n = d.scene.meshes[mi].weld(distance.max(0.0));
            d.report = format!("Removed {n} vertice(s)");
            d.edit = EditSelection::default();
            edit::after_topology(d);
        }
        RedoOp::LimitedDissolve { angle_deg } => {
            let Some((_, mi)) = edit::active_mesh(d) else { return };
            let n = ops::dissolve_coplanar(&mut d.scene.meshes[mi], angle_deg.clamp(0.0, 180.0).to_radians());
            d.report = format!("Dissolved {n}");
            d.edit = EditSelection::default();
            edit::after_topology(d);
        }
        RedoOp::Poke { offset, faces } => {
            let Some((_, mi)) = edit::active_mesh(d) else { return };
            let sel = ops2::poke(&mut d.scene.meshes[mi], faces, *offset);
            crate::edit_ops::set_selection(d, &sel);
            edit::after_topology(d);
        }
        RedoOp::Spin { steps, angle_deg, offset, center, axis, faces, edges, verts } => {
            let Some((_, mi)) = edit::active_mesh(d) else { return };
            let sel = ops2::spin(&mut d.scene.meshes[mi], faces, edges, verts, *center, *axis, angle_deg.to_radians(), (*steps).clamp(1, 128), *offset);
            crate::edit_ops::set_selection(d, &sel);
            edit::after_topology(d);
        }
        RedoOp::Translate { delta } => {
            apply_transform(d, |p| p + *delta, None, None);
        }
        RedoOp::Rotate { angle_deg, axis, center } => {
            let ax = if axis.length_squared() > 1e-12 { axis.normalize() } else { Vec3::Z };
            let q = Quat::from_axis_angle(ax, angle_deg.to_radians());
            apply_transform(d, |p| *center + q.rotate(p - *center), Some(q), None);
        }
        RedoOp::Resize { scale, center } => {
            apply_transform(d, |p| *center + Vec3::new((p.x - center.x) * scale.x, (p.y - center.y) * scale.y, (p.z - center.z) * scale.z), None, Some(*scale));
        }
    }
}

fn apply_transform(d: &mut Doc, point_fn: impl Fn(Vec3) -> Vec3, rot_q: Option<Quat>, scale_v: Option<Vec3>) {
    if d.mode == Mode::Edit {
        let Some((oi, mi)) = edit::active_mesh(d) else { return };
        let w = d.scene.world_matrix(oi);
        let inv = w.inverse();
        let verts = edit::selected_verts(d);
        let m = &mut d.scene.meshes[mi];
        for v in verts {
            let wp = w.transform_point(m.positions[v as usize]);
            m.positions[v as usize] = inv.transform_point(point_fn(wp));
        }
        return;
    }
    if d.mode != Mode::Object {
        return;
    }
    let selected: Vec<usize> = d.scene.selected.clone();
    // Skip objects whose ancestor is also selected (same rule as transform.rs).
    let roots: Vec<usize> = selected
        .iter()
        .copied()
        .filter(|&i| {
            let mut p = d.scene.objects.get(i).and_then(|o| o.parent);
            while let Some(a) = p {
                if selected.contains(&a) {
                    return false;
                }
                p = d.scene.objects.get(a).and_then(|o| o.parent);
            }
            true
        })
        .collect();
    for oi in roots {
        let parent_inv = d.scene.objects[oi].parent.map(|p| d.scene.world_matrix(p).inverse()).unwrap_or(Mat4::IDENTITY);
        let old_world = d.scene.world_matrix(oi).transform_point(Vec3::ZERO);
        let new_world = point_fn(old_world);
        let obj = &mut d.scene.objects[oi];
        obj.transform.location = parent_inv.transform_point(new_world);
        if let Some(q) = rot_q {
            obj.transform.rotation = (q * obj.transform.rotation).normalize();
        }
        if let Some(sv) = scale_v {
            obj.transform.scale = Vec3::new(obj.transform.scale.x * sv.x, obj.transform.scale.y * sv.y, obj.transform.scale.z * sv.z);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Op;

    fn active_mesh(d: &Doc) -> &Mesh {
        let oi = d.active().expect("active object");
        let mi = d.mesh_of(oi).expect("active mesh");
        &d.scene.meshes[mi]
    }

    #[test]
    fn adjust_primitive_parameters_without_extra_undo_steps() {
        let mut d = Doc::default();
        let before_objs = d.scene.objects.len();
        d.run(&Op::with("mesh.primitive_add", "uv_sphere"));
        assert_eq!(d.scene.objects.len(), before_objs + 1);
        assert_eq!(d.last_op.as_ref().map(|l| l.title.as_str()), Some("Add UV Sphere"));
        let default_faces = active_mesh(&d).faces.len();

        // Adjust segments, rings, radius, and location live.
        if let Some(last) = &mut d.last_op {
            last.op = RedoOp::AddPrimitive {
                kind: PrimKind::UvSphere { segments: 8, rings: 6, radius: 2.5 },
                location: Vec3::new(1.0, 2.0, 3.0),
                rotation: Vec3::new(0.0, 0.0, core::f32::consts::FRAC_PI_2),
            };
        }
        assert!(reapply(&mut d));
        assert_eq!(d.scene.objects.len(), before_objs + 1, "reapply must not duplicate object");
        let expected = primitives::uv_sphere(8, 6, 2.5);
        assert_eq!(active_mesh(&d).faces.len(), expected.faces.len());
        assert_ne!(active_mesh(&d).faces.len(), default_faces);
        let oi = d.active().unwrap();
        assert!((d.scene.objects[oi].transform.location - Vec3::new(1.0, 2.0, 3.0)).length() < 1e-4);

        // One single Undo removes the entire adjusted primitive and clears last_op.
        d.run(&Op::new("ed.undo"));
        assert_eq!(d.scene.objects.len(), before_objs);
        assert!(d.last_op.is_none());
    }

    #[test]
    fn adjust_edit_subdivide_and_single_undo() {
        let mut d = Doc::default();
        d.run(&Op::with("object.mode_set", "EDIT"));
        assert_eq!(active_mesh(&d).faces.len(), 6);

        d.run(&Op::new("mesh.subdivide"));
        assert_eq!(active_mesh(&d).faces.len(), 24);
        assert_eq!(d.last_op.as_ref().map(|l| l.title.as_str()), Some("Subdivide"));

        if let Some(last) = &mut d.last_op {
            if let RedoOp::Subdivide { cuts, .. } = &mut last.op {
                *cuts = 3;
            } else {
                panic!("expected Subdivide");
            }
        }
        assert!(reapply(&mut d));
        assert_eq!(active_mesh(&d).faces.len(), 96);

        d.run(&Op::new("ed.undo"));
        assert_eq!(active_mesh(&d).faces.len(), 6);
        assert!(d.last_op.is_none());
    }

    #[test]
    fn adjust_edit_smooth_merge_poke_and_spin() {
        // Poke with offset
        let mut d = Doc::default();
        d.run(&Op::with("object.mode_set", "EDIT"));
        d.run(&Op::new("mesh.poke"));
        let base_verts = active_mesh(&d).positions.clone();
        if let Some(last) = &mut d.last_op {
            if let RedoOp::Poke { offset, .. } = &mut last.op {
                *offset = 0.5;
            }
        }
        assert!(reapply(&mut d));
        assert_ne!(active_mesh(&d).positions, base_verts);

        // Smooth vertices with higher iterations
        let mut d = Doc::default();
        d.run(&Op::with("object.mode_set", "EDIT"));
        d.run(&Op::new("mesh.vertices_smooth"));
        let p_iter1 = active_mesh(&d).positions[0];
        if let Some(last) = &mut d.last_op {
            if let RedoOp::SmoothVertices { factor, iterations, .. } = &mut last.op {
                *factor = 0.5;
                *iterations = 4;
            }
        }
        assert!(reapply(&mut d));
        assert!(active_mesh(&d).positions[0].length() < p_iter1.length());

        // Merge by distance with larger threshold welds the whole 2m cube
        let mut d = Doc::default();
        d.run(&Op::with("object.mode_set", "EDIT"));
        d.run(&Op::new("mesh.remove_doubles"));
        assert_eq!(active_mesh(&d).positions.len(), 8);
        if let Some(last) = &mut d.last_op {
            if let RedoOp::MergeByDistance { distance } = &mut last.op {
                *distance = 2.5;
            }
        }
        assert!(reapply(&mut d));
        assert!(active_mesh(&d).positions.len() < 8);

        // Spin a plane with adjusted steps
        let mut d = Doc::default();
        d.run(&Op::with("mesh.primitive_add", "plane"));
        d.run(&Op::with("object.mode_set", "EDIT"));
        d.cursor = Vec3::new(2.0, 0.0, 0.0);
        d.run(&Op::new("mesh.spin"));
        let faces_12 = active_mesh(&d).faces.len();
        assert!(faces_12 > 1);
        if let Some(last) = &mut d.last_op {
            if let RedoOp::Spin { steps, .. } = &mut last.op {
                *steps = 4;
            }
        }
        assert!(reapply(&mut d));
        assert!(active_mesh(&d).faces.len() < faces_12);
    }

    #[test]
    fn adjust_light_parameters() {
        let mut d = Doc::default();
        let before = d.scene.objects.len();
        d.run(&Op::with("object.light_add", "SPOT"));
        assert_eq!(d.scene.objects.len(), before + 1);
        if let Some(last) = &mut d.last_op {
            if let RedoOp::AddLight { params, power, location, .. } = &mut last.op {
                *power = 2500.0;
                *location = Vec3::new(0.0, 0.0, 5.0);
                if let LightParams::Spot { angle_deg, blend } = params {
                    *angle_deg = 60.0;
                    *blend = 0.4;
                }
            }
        }
        assert!(reapply(&mut d));
        let oi = d.active().unwrap();
        assert!((d.scene.objects[oi].transform.location.z - 5.0).abs() < 1e-4);
        match d.scene.objects[oi].data {
            ObjectData::Light(l) => {
                assert!((l.power - 2500.0).abs() < 1e-3);
                match l.kind {
                    LightKind::Spot { angle, blend } => {
                        assert!((angle.to_degrees() - 60.0).abs() < 1e-3);
                        assert!((blend - 0.4).abs() < 1e-3);
                    }
                    _ => panic!("expected Spot"),
                }
            }
            _ => panic!("expected Light"),
        }
        d.run(&Op::new("ed.undo"));
        assert_eq!(d.scene.objects.len(), before);
    }

    #[test]
    fn toggle_panel_f9_and_invalidation() {
        let mut d = Doc::default();
        d.run(&Op::new("screen.redo_last"));
        assert!(d.report.contains("No last operation"));

        d.run(&Op::with("mesh.primitive_add", "cube"));
        let l = d.last_op.as_ref().unwrap();
        assert!(l.visible && !l.expanded);

        d.run(&Op::new("screen.redo_last"));
        assert!(d.last_op.as_ref().unwrap().expanded);

        d.run(&Op::new("screen.redo_last"));
        assert!(!d.last_op.as_ref().unwrap().expanded);

        // Dismissed panel re-opens expanded on F9.
        d.last_op.as_mut().unwrap().visible = false;
        d.run(&Op::new("screen.redo_last"));
        let l = d.last_op.as_ref().unwrap();
        assert!(l.visible && l.expanded);

        // Running another undoable operator clears last_op.
        d.run(&Op::new("object.delete"));
        assert!(d.last_op.is_none());
    }
}
