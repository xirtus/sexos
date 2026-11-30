// SPDX-License-Identifier: GPL-3.0-only
//! The 3D Viewport's bottom-left "Adjust Last Operation" card (Blender's F9 /
//! `screen.redo_last`). Shows a compact collapsed header bar after any
//! redoable operator runs; clicking the header or pressing F9 expands its
//! parameter controls, and editing any value re-runs the operator live from
//! the pre-operator snapshot without adding extra undo steps.
use crate::doc::Doc;
use crate::draw::{Align, Rect};
use crate::input::Input;
use crate::redo::{self, LightParams, PrimKind, RedoOp};
use crate::theme as t;
use crate::ui::{id, NumOpts, Ui};
use sex_3d::Vec3;

const HEADER_H: i32 = 26;
const ROW: i32 = 20;
const PAD: i32 = 8;
const CARD_W: i32 = 244;
const PILL_W: i32 = 204;

/// Number of vertical pixels needed for the body of `op`.
fn body_height(op: &RedoOp) -> i32 {
    let rows: i32 = match op {
        RedoOp::AddPrimitive { kind, .. } => {
            let extra = match kind {
                PrimKind::Plane { .. } | PrimKind::Cube { .. } => 1,
                PrimKind::Circle { .. } | PrimKind::IcoSphere { .. } => 2,
                PrimKind::UvSphere { .. } | PrimKind::Cylinder { .. } | PrimKind::Grid { .. } => 3,
                PrimKind::Cone { .. } | PrimKind::Torus { .. } => 4,
                PrimKind::Monkey => 0,
            };
            // extra + Location header + 3 + Rotation header + 3
            extra + 8
        }
        RedoOp::AddLight { params, .. } => {
            let extra = match params {
                LightParams::Sun => 1,
                LightParams::Point { .. } | LightParams::Area { .. } => 2,
                LightParams::Spot { .. } => 3,
            };
            extra + 8
        }
        RedoOp::AddCamera { .. } | RedoOp::AddEmpty { .. } => 8,
        RedoOp::Subdivide { .. } | RedoOp::Unsubdivide { .. } | RedoOp::LoopCut { .. } | RedoOp::MergeByDistance { .. } | RedoOp::LimitedDissolve { .. } | RedoOp::Poke { .. } => 1,
        RedoOp::Bevel { .. } | RedoOp::SmoothVertices { .. } => 2,
        RedoOp::Inset { .. } | RedoOp::Spin { .. } => 3,
        RedoOp::Translate { .. } | RedoOp::Resize { .. } => 4,
        RedoOp::Rotate { .. } => 5,
    };
    PAD + rows * (ROW + 2) + PAD
}

/// Screen rectangle of the Adjust Last Operation card (or empty when hidden).
pub fn rect(d: &Doc, view_r: Rect, toolbar_r: Rect) -> Rect {
    let Some(last) = &d.last_op else { return Rect::default() };
    if !last.visible || view_r.w < 180 || view_r.h < 48 {
        return Rect::default();
    }
    let left_x = if toolbar_r.is_empty() { view_r.x + 10 } else { toolbar_r.right() + 10 };
    let avail_w = (view_r.right() - left_x - 10).max(0);
    if avail_w < 120 {
        return Rect::default();
    }
    let w = if last.expanded { CARD_W.min(avail_w) } else { PILL_W.min(avail_w) };
    let h = if last.expanded { (HEADER_H + body_height(&last.op)).min(view_r.h - 20) } else { HEADER_H };
    let y = (view_r.bottom() - 10 - h).max(view_r.y + 8);
    Rect::new(left_x, y, w, h)
}

/// Draw the Adjust Last Operation card and handle its controls.
pub fn draw(d: &mut Doc, ui: &mut Ui, card: Rect) {
    if card.is_empty() {
        return;
    }
    let Some((title, expanded, mut op)) = d.last_op.as_ref().map(|l| (l.title.clone(), l.expanded, l.op.clone())) else {
        return;
    };

    // Card background + hairline frame.
    ui.p.round_rect_alpha(card, 6, t::PANEL, 238);
    ui.p.round_frame(card, 6, t::OUTLINE);

    // Header row.
    let hdr = Rect::new(card.x, card.y, card.w, HEADER_H);
    let close_r = Rect::new(hdr.right() - 22, hdr.y + 3, 20, HEADER_H - 6);
    let title_r = Rect::new(hdr.x, hdr.y, hdr.w - 24, HEADER_H);
    let hdr_bg = if ui.hovered(title_r) { t::BUTTON_DARK_HOVER } else { t::PANEL_HEADER };
    ui.p.round_rect_alpha(hdr, 6, hdr_bg, 245);
    ui.p.arrow((hdr.x + 13) as f32, (hdr.y + hdr.h / 2) as f32, 8.0, expanded, t::TEXT_DIM);
    ui.p.label(Rect::new(hdr.x + 24, hdr.y, hdr.w - 48, hdr.h), &title, t::TEXT_HI, Align::Left);

    // Subtle close 'x' button.
    let close_col = if ui.hovered(close_r) { t::TEXT_HI } else { t::TEXT_DIM };
    let (cx, cy) = close_r.center();
    ui.p.line((cx - 3) as f32, (cy - 3) as f32, (cx + 3) as f32, (cy + 3) as f32, close_col);
    ui.p.line((cx + 3) as f32, (cy - 3) as f32, (cx - 3) as f32, (cy + 3) as f32, close_col);

    if ui.clicked(close_r) {
        if let Some(last) = &mut d.last_op {
            last.visible = false;
            last.expanded = false;
        }
        return;
    }
    if ui.clicked(title_r) {
        if let Some(last) = &mut d.last_op {
            last.expanded = !last.expanded;
        }
        return;
    }

    if expanded {
        let body = Rect::new(card.x + PAD, card.y + HEADER_H + PAD, card.w - PAD * 2, (card.h - HEADER_H - PAD * 2).max(0));
        ui.p.push_clip(body);
        let mut y = body.y;
        let changed = draw_fields(ui, &mut op, body.x, body.w, &mut y);
        ui.p.pop_clip();
        if changed {
            if let Some(last) = &mut d.last_op {
                last.op = op;
            }
            redo::reapply(d);
        }
    }

    // Consume leftover clicks/wheel inside the card so they don't fall through to the 3D view.
    match ui.input {
        Some(Input::Down { x, y, .. }) | Some(Input::Wheel { x, y, .. }) if card.contains(x, y) => {
            ui.input = None;
        }
        _ => {}
    }
}

fn next_row(x: i32, w: i32, y: &mut i32) -> Rect {
    let r = Rect::new(x, *y, w, ROW);
    *y += ROW + 2;
    r
}

fn heading(ui: &mut Ui, x: i32, w: i32, y: &mut i32, text: &str) {
    let r = next_row(x, w, y);
    ui.p.label(r, text, t::TEXT_DIM, Align::Left);
}

fn f_field(ui: &mut Ui, x: i32, w: i32, y: &mut i32, key: &str, label: &str, v: &mut f32, step: f32, min: f32, max: f32, unit: &str) -> bool {
    let r = next_row(x, w, y);
    ui.number_ex(id(key), r, label, v, NumOpts { step, unit, min, max, int: false, slider: false })
}

fn slider_field(ui: &mut Ui, x: i32, w: i32, y: &mut i32, key: &str, label: &str, v: &mut f32, step: f32, min: f32, max: f32) -> bool {
    let r = next_row(x, w, y);
    ui.number_ex(id(key), r, label, v, NumOpts { step, unit: "", min, max, int: false, slider: true })
}

fn u32_field(ui: &mut Ui, x: i32, w: i32, y: &mut i32, key: &str, label: &str, v: &mut u32, min: u32, max: u32) -> bool {
    let r = next_row(x, w, y);
    let mut fv = *v as f32;
    let changed = ui.number_ex(id(key), r, label, &mut fv, NumOpts { step: 1.0, unit: "", min: min as f32, max: max as f32, int: true, slider: false });
    if changed {
        *v = (fv.round() as i64).clamp(min as i64, max as i64) as u32;
    }
    changed
}

fn vec3_fields(ui: &mut Ui, x: i32, w: i32, y: &mut i32, prefix: &str, title: &str, v: &mut Vec3, step: f32, unit: &str, degrees: bool) -> bool {
    heading(ui, x, w, y, title);
    let mut changed = false;
    let mut arr = v.to_array();
    if degrees {
        arr = arr.map(f32::to_degrees);
    }
    for (k, ax) in ["X", "Y", "Z"].iter().enumerate() {
        if f_field(ui, x, w, y, &format!("redo/{prefix}/{k}"), ax, &mut arr[k], step, -1e6, 1e6, unit) {
            changed = true;
        }
    }
    if changed {
        if degrees {
            arr = arr.map(f32::to_radians);
        }
        *v = Vec3::from_array(arr);
    }
    changed
}

fn draw_fields(ui: &mut Ui, op: &mut RedoOp, x: i32, w: i32, y: &mut i32) -> bool {
    let mut c = false;
    match op {
        RedoOp::AddPrimitive { kind, location, rotation } => {
            match kind {
                PrimKind::Plane { size } | PrimKind::Cube { size } => {
                    c |= f_field(ui, x, w, y, "redo/prim/size", "Size", size, 0.1, 0.001, 1e4, "m");
                }
                PrimKind::Circle { vertices, radius } => {
                    c |= u32_field(ui, x, w, y, "redo/prim/verts", "Vertices", vertices, 3, 512);
                    c |= f_field(ui, x, w, y, "redo/prim/radius", "Radius", radius, 0.05, 0.001, 1e4, "m");
                }
                PrimKind::UvSphere { segments, rings, radius } => {
                    c |= u32_field(ui, x, w, y, "redo/prim/segs", "Segments", segments, 3, 256);
                    c |= u32_field(ui, x, w, y, "redo/prim/rings", "Rings", rings, 3, 256);
                    c |= f_field(ui, x, w, y, "redo/prim/radius", "Radius", radius, 0.05, 0.001, 1e4, "m");
                }
                PrimKind::IcoSphere { subdivisions, radius } => {
                    c |= u32_field(ui, x, w, y, "redo/prim/subdiv", "Subdivisions", subdivisions, 1, 5);
                    c |= f_field(ui, x, w, y, "redo/prim/radius", "Radius", radius, 0.05, 0.001, 1e4, "m");
                }
                PrimKind::Cylinder { vertices, radius, depth } => {
                    c |= u32_field(ui, x, w, y, "redo/prim/verts", "Vertices", vertices, 3, 256);
                    c |= f_field(ui, x, w, y, "redo/prim/radius", "Radius", radius, 0.05, 0.001, 1e4, "m");
                    c |= f_field(ui, x, w, y, "redo/prim/depth", "Depth", depth, 0.1, 0.001, 1e4, "m");
                }
                PrimKind::Cone { vertices, radius1, radius2, depth } => {
                    c |= u32_field(ui, x, w, y, "redo/prim/verts", "Vertices", vertices, 3, 256);
                    c |= f_field(ui, x, w, y, "redo/prim/r1", "Radius 1", radius1, 0.05, 0.0, 1e4, "m");
                    c |= f_field(ui, x, w, y, "redo/prim/r2", "Radius 2", radius2, 0.05, 0.0, 1e4, "m");
                    c |= f_field(ui, x, w, y, "redo/prim/depth", "Depth", depth, 0.1, 0.001, 1e4, "m");
                }
                PrimKind::Torus { major_segments, minor_segments, major_radius, minor_radius } => {
                    c |= u32_field(ui, x, w, y, "redo/prim/maj_s", "Major Segments", major_segments, 3, 256);
                    c |= u32_field(ui, x, w, y, "redo/prim/min_s", "Minor Segments", minor_segments, 3, 128);
                    c |= f_field(ui, x, w, y, "redo/prim/maj_r", "Major Radius", major_radius, 0.05, 0.001, 1e4, "m");
                    c |= f_field(ui, x, w, y, "redo/prim/min_r", "Minor Radius", minor_radius, 0.02, 0.001, 1e4, "m");
                }
                PrimKind::Grid { x_subdivisions, y_subdivisions, size } => {
                    c |= u32_field(ui, x, w, y, "redo/prim/xsub", "X Subdivisions", x_subdivisions, 2, 128);
                    c |= u32_field(ui, x, w, y, "redo/prim/ysub", "Y Subdivisions", y_subdivisions, 2, 128);
                    c |= f_field(ui, x, w, y, "redo/prim/size", "Size", size, 0.1, 0.001, 1e4, "m");
                }
                PrimKind::Monkey => {}
            }
            c |= vec3_fields(ui, x, w, y, "prim/loc", "Location", location, 0.1, "m", false);
            c |= vec3_fields(ui, x, w, y, "prim/rot", "Rotation", rotation, 5.0, "°", true);
        }
        RedoOp::AddLight { params, power, location, rotation } => {
            c |= f_field(ui, x, w, y, "redo/light/power", "Power", power, 10.0, 0.0, 1e6, "W");
            match params {
                LightParams::Point { radius } => {
                    c |= f_field(ui, x, w, y, "redo/light/radius", "Radius", radius, 0.05, 0.0, 1e3, "m");
                }
                LightParams::Sun => {}
                LightParams::Spot { angle_deg, blend } => {
                    c |= f_field(ui, x, w, y, "redo/light/angle", "Spot Size", angle_deg, 2.0, 1.0, 179.0, "°");
                    c |= slider_field(ui, x, w, y, "redo/light/blend", "Blend", blend, 0.02, 0.0, 1.0);
                }
                LightParams::Area { size } => {
                    c |= f_field(ui, x, w, y, "redo/light/size", "Size", size, 0.05, 0.01, 1e3, "m");
                }
            }
            c |= vec3_fields(ui, x, w, y, "light/loc", "Location", location, 0.1, "m", false);
            c |= vec3_fields(ui, x, w, y, "light/rot", "Rotation", rotation, 5.0, "°", true);
        }
        RedoOp::AddCamera { location, rotation } | RedoOp::AddEmpty { location, rotation } => {
            c |= vec3_fields(ui, x, w, y, "obj/loc", "Location", location, 0.1, "m", false);
            c |= vec3_fields(ui, x, w, y, "obj/rot", "Rotation", rotation, 5.0, "°", true);
        }
        RedoOp::Subdivide { cuts, .. } => {
            c |= u32_field(ui, x, w, y, "redo/subdiv/cuts", "Number of Cuts", cuts, 1, 16);
        }
        RedoOp::Unsubdivide { iterations, .. } => {
            c |= u32_field(ui, x, w, y, "redo/unsubdiv/iter", "Iterations", iterations, 1, 16);
        }
        RedoOp::Bevel { width, segments, .. } => {
            c |= f_field(ui, x, w, y, "redo/bevel/width", "Width", width, 0.01, 0.0, 1e3, "m");
            c |= u32_field(ui, x, w, y, "redo/bevel/segs", "Segments", segments, 1, 32);
        }
        RedoOp::Inset { thickness, depth, individual, .. } => {
            c |= f_field(ui, x, w, y, "redo/inset/thick", "Thickness", thickness, 0.01, 0.0, 1e3, "m");
            c |= f_field(ui, x, w, y, "redo/inset/depth", "Depth", depth, 0.01, -1e3, 1e3, "m");
            let r = next_row(x, w, y);
            c |= ui.checkbox(r, "Individual", individual);
        }
        RedoOp::LoopCut { cuts, .. } => {
            c |= u32_field(ui, x, w, y, "redo/loop/cuts", "Number of Cuts", cuts, 1, 32);
        }
        RedoOp::SmoothVertices { factor, iterations, .. } => {
            c |= slider_field(ui, x, w, y, "redo/smooth/fac", "Smoothing", factor, 0.02, 0.0, 1.0);
            c |= u32_field(ui, x, w, y, "redo/smooth/iter", "Repeat", iterations, 1, 32);
        }
        RedoOp::MergeByDistance { distance } => {
            c |= f_field(ui, x, w, y, "redo/weld/dist", "Merge Distance", distance, 0.005, 0.0, 100.0, "m");
        }
        RedoOp::LimitedDissolve { angle_deg } => {
            c |= f_field(ui, x, w, y, "redo/dissolve/angle", "Max Angle", angle_deg, 1.0, 0.0, 180.0, "°");
        }
        RedoOp::Poke { offset, .. } => {
            c |= f_field(ui, x, w, y, "redo/poke/offset", "Poke Offset", offset, 0.02, -1e3, 1e3, "m");
        }
        RedoOp::Spin { steps, angle_deg, offset, .. } => {
            c |= u32_field(ui, x, w, y, "redo/spin/steps", "Steps", steps, 1, 128);
            c |= f_field(ui, x, w, y, "redo/spin/angle", "Angle", angle_deg, 5.0, -3600.0, 3600.0, "°");
            c |= f_field(ui, x, w, y, "redo/spin/offset", "Axis Offset", offset, 0.05, -1e3, 1e3, "m");
        }
        RedoOp::Translate { delta } => {
            c |= vec3_fields(ui, x, w, y, "xf/move", "Move", delta, 0.05, "m", false);
        }
        RedoOp::Rotate { angle_deg, axis, .. } => {
            c |= f_field(ui, x, w, y, "redo/xf/angle", "Angle", angle_deg, 5.0, -3600.0, 3600.0, "°");
            c |= vec3_fields(ui, x, w, y, "xf/axis", "Axis", axis, 0.05, "", false);
        }
        RedoOp::Resize { scale, .. } => {
            c |= vec3_fields(ui, x, w, y, "xf/scale", "Scale", scale, 0.05, "", false);
        }
    }
    c
}
