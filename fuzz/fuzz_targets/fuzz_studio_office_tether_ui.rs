// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

// ---------------------------------------------------------------------------
// Spreadeagle Live Chart Wizard, Formula Audit HUD & CSV Importer
// ---------------------------------------------------------------------------
#[allow(dead_code)]
#[path = "../../apps/spreadeagle/src/chart_renderer.rs"]
mod chart_renderer;

#[allow(dead_code)]
#[path = "../../apps/spreadeagle/src/formula_audit.rs"]
mod formula_audit;

#[allow(dead_code)]
#[path = "../../apps/spreadeagle/src/charts_audit_ui.rs"]
mod charts_audit_ui;

// ---------------------------------------------------------------------------
// Vellum PDF Live AcroForm Editor & Cryptographic Redaction Tool UI
// ---------------------------------------------------------------------------
#[allow(dead_code)]
#[path = "../../apps/pdf/src/pdf_forms.rs"]
mod pdf_forms;

#[allow(dead_code)]
#[path = "../../apps/pdf/src/pdf_redact.rs"]
mod pdf_redact;

#[allow(dead_code)]
#[path = "../../apps/pdf/src/vellum_forms_ui.rs"]
mod vellum_forms_ui;

// ---------------------------------------------------------------------------
// Tether Live X9 Continuity, Collar Peer Pairing & SXTP Receiver UI
// ---------------------------------------------------------------------------
#[allow(dead_code)]
#[path = "../../apps/tether/src/x9_proto.rs"]
mod x9_proto;

#[allow(dead_code)]
#[path = "../../apps/tether/src/remote_display.rs"]
mod remote_display;

#[allow(dead_code)]
#[path = "../../apps/tether/src/remote_audio.rs"]
mod remote_audio;

#[allow(dead_code)]
#[path = "../../apps/tether/src/render_offload.rs"]
mod render_offload;

#[allow(dead_code)]
#[path = "../../apps/tether/src/fabric_session.rs"]
mod fabric_session;

#[allow(dead_code)]
#[path = "../../apps/tether/src/continuity_dnd.rs"]
mod continuity_dnd;

#[allow(dead_code)]
#[path = "../../apps/tether/src/continuity_ui.rs"]
mod continuity_ui;

use chart_renderer::{ChartKind, ChartTheme};
use charts_audit_ui::{CellRange, CsvImportOptions, SheetUiAction, SpreadsheetUiController};
use continuity_dnd::{ContinuityConfig, ContinuityError};
use continuity_ui::{
    ContinuityUiError, IncomingTabTeleport, TetherContinuityUi, TetherUiAction,
};
use formula_audit::CellCoord;
use moan::session_launcher::{ClipInfo, FollowAction, FollowActionKind, LaunchQuantization};
use moan::synth_session_ui::{DawUiAction, SynthEngineMode, SynthSessionUi};
use moan::wavetable_fm::{AdsrConfig, InterpolationMode};
use pdf_forms::{AcroForm, FieldRect, FormField, RadioOption};
use pdf_redact::{verify_zero_residue, PdfPageTextLayer, PdfRect, RedactionRect, TextSpan};
use polyamour::sculpt_csg_ui::{
    CsgOperand, CsgOperation, CsgPrimitiveKind, MeshModifier, ModifierStackUi, OperandTransform,
    ViewportToolAction,
};
use splicy::node_color_grade::{HslQualifier, PowerWindow};
use splicy::studio_color_ui::{ColorUiAction, ScopeViewMode, StudioColorUi};
use splicy::video_scopes::ColorSpace;
use vellum_forms_ui::{
    VellumAction, VellumActionOutcome, VellumToolMode, VellumUiController, VellumUiError,
};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_f32_raw(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_f32_finite(&mut self, min: f32, max: f32) -> f32 {
        let u = (self.next_u16() as f32) / (u16::MAX as f32);
        min + u * (max - min)
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (self.next_u8() as usize).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_string(&mut self, max_len: usize) -> String {
        String::from_utf8_lossy(self.next_bytes(max_len)).into_owned()
    }
}

fn fuzz_splicy_studio_color_ui(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let mut ui = StudioColorUi::with_default_primary();
    let default_node = ui.selected_node().unwrap_or(1);

    let steps = usize::from(c.next_u8() % 12) + 2;
    for _ in 0..steps {
        let node = if ui.node_ids().is_empty() {
            default_node
        } else {
            ui.node_ids()[usize::from(c.next_u8()) % ui.node_ids().len()]
        };
        let action = match c.next_u8() % 16 {
            0 => ColorUiAction::AddSerialNode {
                label: c.next_string(16),
                input: Some(node),
            },
            1 => ColorUiAction::AdjustLift {
                node,
                lift: [c.next_f32_raw(), c.next_f32_raw(), c.next_f32_raw()],
            },
            2 => ColorUiAction::AdjustGamma {
                node,
                gamma: [c.next_f32_raw(), c.next_f32_raw(), c.next_f32_raw()],
            },
            3 => ColorUiAction::AdjustGain {
                node,
                gain: [c.next_f32_raw(), c.next_f32_raw(), c.next_f32_raw()],
            },
            4 => ColorUiAction::AdjustExposureContrast {
                node,
                exposure_ev: c.next_f32_raw(),
                contrast: c.next_f32_raw(),
                pivot: c.next_f32_raw(),
            },
            5 => ColorUiAction::AdjustBalanceSaturation {
                node,
                temperature: c.next_f32_raw(),
                tint: c.next_f32_raw(),
                saturation: c.next_f32_raw(),
            },
            6 => ColorUiAction::SetNodeMix {
                node,
                mix: c.next_f32_raw(),
            },
            7 => ColorUiAction::SetHslQualifier {
                node,
                qualifier: if c.next_bool() {
                    Some(HslQualifier::default())
                } else {
                    None
                },
            },
            8 => ColorUiAction::SetPowerWindow {
                node,
                window: if c.next_bool() {
                    Some(PowerWindow::default())
                } else {
                    None
                },
            },
            9 => ColorUiAction::LoadCubeLut {
                node,
                cube_text: String::from_utf8_lossy(&raw[..raw.len().min(256)]).into_owned(),
            },
            10 => ColorUiAction::ToggleBypassNode { node },
            11 => ColorUiAction::ToggleGlobalBypass,
            12 => ColorUiAction::SetBeforeAfterSplit {
                split: c.next_f32_raw(),
            },
            13 => ColorUiAction::SetScopeMode {
                mode: match c.next_u8() % 4 {
                    0 => ScopeViewMode::LumaWaveform,
                    1 => ScopeViewMode::RgbParade,
                    2 => ScopeViewMode::CbCrVectorscope,
                    _ => ScopeViewMode::AllScopes,
                },
            },
            14 => ColorUiAction::SetColorSpace {
                color_space: if c.next_bool() {
                    ColorSpace::Rec709
                } else {
                    ColorSpace::Rec2020
                },
            },
            _ => {
                if c.next_bool() {
                    ColorUiAction::Undo
                } else {
                    ColorUiAction::Redo
                }
            }
        };
        let _ = ui.dispatch(action);
    }

    // Render & analyze a compact 8x8 RGBA8 frame.
    let w = 8u32;
    let h = 8u32;
    let mut frame = Vec::with_capacity((w * h * 4) as usize);
    for i in 0..(w * h) {
        let base = raw.get((i as usize) % raw.len().max(1)).copied().unwrap_or(128);
        frame.push(base);
        frame.push(base.wrapping_add(37));
        frame.push(base.wrapping_mul(3));
        frame.push(255);
    }
    if let Ok(rendered) = ui.render_and_analyze_rgba8(&frame, w, h) {
        assert_eq!(rendered.display_rgba.len(), frame.len());
        assert_eq!(rendered.graded_rgba.len(), frame.len());
        assert!(rendered.scopes.gamut_badge.violation_ratio.is_finite());
        assert!(rendered.scopes.gamut_badge.max_chroma.is_finite());
    }
}

fn fuzz_polyamour_sculpt_csg_ui(c: &mut ByteCursor<'_>) {
    let mut ui = ModifierStackUi::default_cube(1.0);

    let steps = usize::from(c.next_u8() % 10) + 2;
    for _ in 0..steps {
        let existing_id = ui
            .modifiers()
            .get(usize::from(c.next_u8()) % ui.modifiers().len().max(1))
            .map(|m| m.id)
            .unwrap_or(1);

        let action = match c.next_u8() % 14 {
            0 => ViewportToolAction::AddModifier {
                name: String::from("Subsurf"),
                modifier: MeshModifier::subdivision(
                    u32::from(c.next_u8() % 3),
                    c.next_f32_finite(0.0, 5.0),
                    c.next_bool(),
                ),
            },
            1 => {
                let op = match c.next_u8() % 3 {
                    0 => CsgOperation::Union,
                    1 => CsgOperation::Subtract,
                    _ => CsgOperation::Intersect,
                };
                let prim = match c.next_u8() % 3 {
                    0 => CsgPrimitiveKind::unit_box(),
                    1 => CsgPrimitiveKind::Sphere {
                        radius: c.next_f32_finite(0.25, 1.25),
                        slices: 6,
                        stacks: 4,
                    },
                    _ => CsgPrimitiveKind::Cylinder {
                        radius: c.next_f32_finite(0.25, 1.0),
                        height: c.next_f32_finite(0.4, 2.0),
                        slices: 6,
                    },
                };
                let mut xform = OperandTransform::identity();
                xform.translation.x = c.next_f32_finite(-0.6, 0.6);
                xform.translation.y = c.next_f32_finite(-0.6, 0.6);
                xform.translation.z = c.next_f32_finite(-0.6, 0.6);
                let s = c.next_f32_finite(0.4, 1.4);
                xform.scale.x = s;
                xform.scale.y = s;
                xform.scale.z = s;
                ViewportToolAction::AddModifier {
                    name: String::from("BoolCSG"),
                    modifier: MeshModifier::boolean_csg(op, CsgOperand::new(prim).with_transform(xform)),
                }
            }
            2 => ViewportToolAction::SetSubdivLevel {
                id: existing_id,
                level: u32::from(c.next_u8() % 3),
            },
            3 => ViewportToolAction::SetSubdivCreaseWeight {
                id: existing_id,
                weight: c.next_f32_raw(),
            },
            4 => ViewportToolAction::SetBaseEdgeCrease {
                a: u32::from(c.next_u8() % 8),
                b: u32::from(c.next_u8() % 8),
                weight: c.next_f32_raw(),
            },
            5 => ViewportToolAction::ToggleMuteModifier { id: existing_id },
            6 => ViewportToolAction::MoveModifierUp { id: existing_id },
            7 => ViewportToolAction::MoveModifierDown { id: existing_id },
            8 => ViewportToolAction::SetCsgOperation {
                id: existing_id,
                operation: match c.next_u8() % 3 {
                    0 => CsgOperation::Union,
                    1 => CsgOperation::Subtract,
                    _ => CsgOperation::Intersect,
                },
            },
            9 => ViewportToolAction::ToggleCageOverlay,
            10 => ViewportToolAction::RemoveModifier { id: existing_id },
            11 => ViewportToolAction::ApplyModifier { id: existing_id },
            12 => ViewportToolAction::Undo,
            _ => ViewportToolAction::Redo,
        };
        let _ = ui.dispatch(action);
    }

    let stats = ui.stats();
    assert!(!stats.hud_summary().is_empty());
    assert!(!stats.to_sxmg_metadata().is_empty());
}

fn fuzz_moan_synth_session_ui(c: &mut ByteCursor<'_>) {
    let mut ui = SynthSessionUi::default_studio();

    let steps = usize::from(c.next_u8() % 14) + 2;
    for _ in 0..steps {
        let action = match c.next_u8() % 18 {
            0 => DawUiAction::SetEngineMode(match c.next_u8() % 3 {
                0 => SynthEngineMode::Wavetable,
                1 => SynthEngineMode::Fm4Op,
                _ => SynthEngineMode::Dual,
            }),
            1 => DawUiAction::SetWavetableMorph(c.next_f32_raw()),
            2 => DawUiAction::SetWavetableInterpolation(if c.next_bool() {
                InterpolationMode::Linear
            } else {
                InterpolationMode::Cubic
            }),
            3 => DawUiAction::SetEngineBlend {
                wt_level: c.next_f32_raw(),
                fm_level: c.next_f32_raw(),
            },
            4 => DawUiAction::SelectFmAlgorithm(usize::from(c.next_u8() % 12)),
            5 => DawUiAction::SetFmFeedback(c.next_f32_raw()),
            6 => DawUiAction::SetFmOperator {
                op_index: usize::from(c.next_u8() % 6),
                ratio: c.next_f32_raw(),
                detune_cents: c.next_f32_raw(),
                level: c.next_f32_raw(),
            },
            7 => DawUiAction::SetUnison {
                voices: usize::from(c.next_u8() % 10),
                detune_cents: c.next_f32_raw(),
                stereo_spread: c.next_f32_raw(),
            },
            8 => DawUiAction::SetMasterGain(c.next_f32_raw()),
            9 => DawUiAction::SetMasterAdsr(AdsrConfig {
                attack_s: c.next_f32_raw(),
                decay_s: c.next_f32_raw(),
                sustain: c.next_f32_raw(),
                release_s: c.next_f32_raw(),
            }),
            10 => DawUiAction::MidiNoteOn {
                note: c.next_u8() % 128,
                velocity: (c.next_u8() % 127).max(1),
            },
            11 => DawUiAction::MidiNoteOff {
                note: c.next_u8() % 128,
            },
            12 => DawUiAction::MidiCc {
                cc: c.next_u8() % 128,
                value: c.next_u8() % 128,
            },
            13 => DawUiAction::SetClip {
                track: usize::from(c.next_u8() % 4),
                scene: usize::from(c.next_u8() % 4),
                info: ClipInfo::new("Clip", 2),
            },
            14 => DawUiAction::ClickClipSlot {
                track: usize::from(c.next_u8() % 4),
                scene: usize::from(c.next_u8() % 4),
            },
            15 => DawUiAction::EditFollowAction {
                track: usize::from(c.next_u8() % 4),
                scene: usize::from(c.next_u8() % 4),
                follow_action: FollowAction::new(FollowActionKind::Next, 1),
            },
            16 => DawUiAction::SetQuantization(match c.next_u8() % 5 {
                0 => LaunchQuantization::None,
                1 => LaunchQuantization::Quarter,
                2 => LaunchQuantization::Half,
                3 => LaunchQuantization::Bar1,
                _ => LaunchQuantization::Bar2,
            }),
            _ => DawUiAction::AdvanceTicks(u64::from(c.next_u16() % 960) + 1),
        };
        let _ = ui.dispatch(action);
    }

    // Trigger a note so oscillator/FM DSP is definitely active, then render stereo audio.
    let _ = ui.dispatch(DawUiAction::MidiNoteOn {
        note: 60,
        velocity: 100,
    });
    let (out_l, out_r) = ui.render_stereo_frames(64);
    assert_eq!(out_l.len(), 64);
    assert_eq!(out_r.len(), 64);

    // Security/DSP Invariant: Rendered audio samples & peak meters must NEVER be NaN or Inf.
    for (&l, &r) in out_l.iter().zip(out_r.iter()) {
        assert!(l.is_finite(), "Moan left audio sample must be finite (got {l})");
        assert!(r.is_finite(), "Moan right audio sample must be finite (got {r})");
    }
    let panel = ui.synth_panel_state();
    assert!(panel.last_peak_l.is_finite() && panel.last_peak_r.is_finite());
    let grid = ui.session_grid_view_model();
    assert_eq!(grid.pads.len(), grid.num_tracks * grid.num_scenes);
}

fn fuzz_spreadeagle_charts_audit_ui(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let mut ui = SpreadsheetUiController::new();

    // 1. Security Invariant: CSV formula-injection neutralization when allow_untrusted_formulas=false.
    let evil_csv = "Metric,Payload\nCalc,=CMD|' /C calc'!A0\nPlus,+SUM(A1:A5)\nMinus,-2+3\nAt,@HYPERLINK(\"http://evil\")\n";
    let report = ui.import_csv_table(evil_csv, CsvImportOptions::default());
    assert!(
        report.active_formula_cells.is_empty(),
        "untrusted CSV import must never activate formulas by default"
    );
    assert!(
        report.neutralized_cells.len() >= 4,
        "all dangerous CSV formula prefixes (=,+,-,@) must be neutralized"
    );
    for &coord in &report.neutralized_cells {
        let val = ui.cell_value(coord).unwrap_or("");
        assert!(
            val.starts_with('\''),
            "neutralized cell {coord:?} must be prefixed with single quote, got '{val}'"
        );
    }

    // 2. Fuzz arbitrary CSV import + chart wizard + formula audit graph.
    let raw_csv = String::from_utf8_lossy(&raw[..raw.len().min(512)]).into_owned();
    ui.apply(SheetUiAction::ImportCsvTable {
        csv: raw_csv,
        options: CsvImportOptions {
            anchor: CellCoord::new(0, 0),
            allow_untrusted_formulas: false,
            auto_select_imported_range: true,
        },
    });
    if let Some(r) = ui.last_import_report() {
        assert!(
            r.active_formula_cells.is_empty(),
            "fuzzed untrusted CSV must never register active formulas"
        );
    }

    let steps = usize::from(c.next_u8() % 10) + 2;
    for _ in 0..steps {
        let row = u32::from(c.next_u8() % 6);
        let col = u32::from(c.next_u8() % 4);
        let action = match c.next_u8() % 9 {
            0 => SheetUiAction::SetCellValue {
                cell: CellCoord::new(row, col),
                raw: c.next_string(32),
            },
            1 => SheetUiAction::SelectCell(Some(CellCoord::new(row, col))),
            2 => SheetUiAction::SelectRange(Some(CellRange::new(
                CellCoord::new(0, 0),
                CellCoord::new(row, col),
            ))),
            3 => SheetUiAction::OpenChartWizard {
                kind: match c.next_u8() % 4 {
                    0 => ChartKind::Bar,
                    1 => ChartKind::Line,
                    2 => ChartKind::Pie,
                    _ => ChartKind::Scatter,
                },
                title: c.next_string(24),
            },
            4 => SheetUiAction::SetChartTheme(if c.next_bool() {
                ChartTheme::light()
            } else {
                ChartTheme::dark()
            }),
            5 => SheetUiAction::ToggleTracePrecedents,
            6 => SheetUiAction::ToggleTraceDependents,
            7 => SheetUiAction::SetTraceDepth(usize::from(c.next_u8() % 8)),
            _ => SheetUiAction::ClearAuditOverlays,
        };
        ui.apply(action);
    }

    let _ = ui.export_chart_svg();
    let _ = ui.safe_recalc_order();
}

fn fuzz_vellum_forms_ui(c: &mut ByteCursor<'_>) {
    let mut form = AcroForm::new("vellum-fuzz.pdf");
    let _ = form.add_field(FormField::text(
        "full_name",
        "Full Name",
        0,
        FieldRect::new(10.0, 10.0, 200.0, 30.0),
    ));
    let _ = form.add_field(FormField::checkbox(
        "agree",
        "Agree",
        0,
        FieldRect::new(10.0, 40.0, 30.0, 60.0),
    ));
    let _ = form.add_field(FormField::radio_group(
        "tier",
        "Tier",
        0,
        FieldRect::new(10.0, 70.0, 200.0, 90.0),
        vec![
            RadioOption {
                value: String::from("pro"),
                label: String::from("Pro"),
                rect: FieldRect::new(10.0, 70.0, 90.0, 90.0),
            },
            RadioOption {
                value: String::from("std"),
                label: String::from("Std"),
                rect: FieldRect::new(100.0, 70.0, 200.0, 90.0),
            },
        ],
    ));

    let secret = String::from("SSN-999-88-7777");
    let mut page = PdfPageTextLayer::new(0);
    page.add_span(TextSpan::new(
        secret.clone(),
        PdfRect::new(50.0, 100.0, 200.0, 120.0),
    ));
    page.add_span(TextSpan::new(
        String::from("Public Footer"),
        PdfRect::new(50.0, 300.0, 200.0, 320.0),
    ));

    let mut ui = VellumUiController::new(form, vec![page]);

    // 1. Fuzz AcroForm editing & export actions.
    let steps = usize::from(c.next_u8() % 8) + 2;
    for _ in 0..steps {
        let action = match c.next_u8() % 10 {
            0 => VellumAction::SetMode(match c.next_u8() % 3 {
                0 => VellumToolMode::FormEditor,
                1 => VellumToolMode::Redaction,
                _ => VellumToolMode::CertificateInspector,
            }),
            1 => VellumAction::ClickPoint {
                page: 0,
                x: c.next_f32_finite(0.0, 300.0),
                y: c.next_f32_finite(0.0, 300.0),
            },
            2 => VellumAction::TabNext,
            3 => VellumAction::TabPrev,
            4 => VellumAction::SetText {
                field_id: String::from("full_name"),
                value: c.next_string(48),
            },
            5 => VellumAction::ToggleCheckbox {
                field_id: String::from("agree"),
            },
            6 => VellumAction::SelectRadio {
                field_id: String::from("tier"),
                option_value: if c.next_bool() {
                    String::from("pro")
                } else {
                    c.next_string(12)
                },
            },
            7 => VellumAction::ExportXfdf,
            8 => VellumAction::ExportJson,
            _ => VellumAction::ClearFocus,
        };
        let _ = ui.dispatch(action);
    }

    // 2. Security Invariant: Two-step cryptographic redaction & zero-residue enforcement.
    let _ = ui.dispatch(VellumAction::AddDraftRect {
        page: 0,
        rect: PdfRect::new(45.0, 95.0, 205.0, 125.0),
        reason: Some(String::from("PII")),
    });
    let _ = ui.dispatch(VellumAction::AddVerificationTerm(secret.clone()));

    // Step 2 without Step 1 MUST fail closed with ConfirmationRequired.
    assert_eq!(
        ui.dispatch(VellumAction::ConfirmApplyRedactions {
            confirmation_token: String::from("FORGED-TOKEN"),
            timestamp_utc: String::from("2026-12-03T00:00:00Z"),
        }),
        Err(VellumUiError::ConfirmationRequired),
        "irreversible redaction must fail closed before RequestApplyRedactions"
    );

    // Step 1: Request confirmation token.
    let token = match ui
        .dispatch(VellumAction::RequestApplyRedactions)
        .expect("RequestApplyRedactions with staged draft must succeed")
    {
        VellumActionOutcome::ConfirmationRequested(req) => req.confirmation_token,
        other => panic!("unexpected outcome: {other:?}"),
    };

    // Wrong token MUST be rejected with ConfirmationTokenMismatch.
    let wrong_token = format!("{token}-TAMPERED");
    assert!(
        matches!(
            ui.dispatch(VellumAction::ConfirmApplyRedactions {
                confirmation_token: wrong_token,
                timestamp_utc: String::from("2026-12-03T00:00:00Z"),
            }),
            Err(VellumUiError::ConfirmationTokenMismatch { .. })
        ),
        "mismatched confirmation token must be rejected"
    );

    // Exact token MUST apply redaction and pass zero-residue verification.
    let outcome = ui
        .dispatch(VellumAction::ConfirmApplyRedactions {
            confirmation_token: token,
            timestamp_utc: String::from("2026-12-03T00:00:00Z"),
        })
        .expect("valid two-step redaction confirmation must succeed");
    assert!(matches!(
        outcome,
        VellumActionOutcome::RedactionsApplied { .. }
    ));

    let redacted_page = ui.page_layer(0).expect("page 0 must exist");
    let applied_rect = RedactionRect::new(0, PdfRect::new(45.0, 95.0, 205.0, 125.0), Some(String::from("PII")));
    assert!(
        verify_zero_residue(redacted_page, &[secret.as_str()], &[applied_rect]).is_ok(),
        "zero-residue verification must confirm sensitive text is completely purged"
    );
    let snap = ui.snapshot();
    assert!(snap.certificate_inspector.all_certificates_valid);
    assert!(!snap.certificate_inspector.entries.is_empty());
}

fn fuzz_tether_continuity_ui(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let cfg = ContinuityConfig::new(1, 0x1001, [0xAA; 32], "SilkDesktop", [0xBB; 32]);
    let mut ui = TetherContinuityUi::from_config(cfg);
    let mut now_ms = 1_000u64;

    // 1. Direct wire parser fuzzing on raw bytes (zero panics).
    let _ = ui.ingest_wire_frame(raw, now_ms);
    let _ = ui.ingest_sxp_frame(raw, now_ms + 1);

    // 2. Security Invariant: Untrusted peer SXTP tab-teleport MUST be rejected & raise security banner.
    let untrusted_peer_id = 0xDEAD_BEEFu64;
    let offer = IncomingTabTeleport {
        teleport_id: 1,
        source_peer_id: untrusted_peer_id,
        url_origin: String::from("https://app.example"),
        full_url: String::from("https://app.example/doc"),
        page_title: String::from("Doc"),
        remote_webgpu_240hz: true,
        scroll_y: 0,
        received_at_ms: now_ms + 2,
    };
    assert_eq!(
        ui.receive_tab_teleport(offer),
        Err(ContinuityUiError::Protocol(
            ContinuityError::UntrustedPeer(untrusted_peer_id)
        )),
        "SXTP tab-teleport from ungrafted peer must be rejected"
    );
    assert!(
        ui.snapshot().security_banner.is_some(),
        "untrusted peer rejection must raise a HUD security banner"
    );

    // 3. Drive fuzzed TetherUiActions.
    let steps = usize::from(c.next_u8() % 10) + 2;
    for _ in 0..steps {
        now_ms = now_ms.saturating_add(u64::from(c.next_u16() % 500) + 1);
        let peer_id = u64::from(c.next_u8() % 4) + 100;
        let action = match c.next_u8() % 10 {
            0 => TetherUiAction::GraftPeer {
                peer_id,
                device_hint: c.next_string(24),
                nonce: [c.next_u8(); 32],
            },
            1 => TetherUiAction::ApproveCollarConsent {
                peer_id,
                clipboard_consent: c.next_bool(),
                dnd_consent: c.next_bool(),
                teleport_consent: c.next_bool(),
            },
            2 => TetherUiAction::PrunePeer { peer_id },
            3 => TetherUiAction::SendClipboard {
                transfer_id: u64::from(c.next_u16()),
                mime_type: if c.next_bool() {
                    String::from("text/plain")
                } else {
                    c.next_string(24)
                },
                payload: c.next_bytes(64).to_vec(),
            },
            4 => TetherUiAction::AcceptClipboardOffer {
                transfer_id: u64::from(c.next_u8() % 4),
            },
            5 => TetherUiAction::DeclineClipboardOffer {
                transfer_id: u64::from(c.next_u8() % 4),
            },
            6 => TetherUiAction::CancelDrag {
                drag_id: u64::from(c.next_u8() % 4),
                reason_code: c.next_u16(),
            },
            7 => TetherUiAction::OpenTeleportInKaleidoscope {
                teleport_id: u64::from(c.next_u8() % 4),
            },
            8 => TetherUiAction::DeclineTeleport {
                teleport_id: u64::from(c.next_u8() % 4),
            },
            _ => TetherUiAction::DismissSecurityBanner,
        };
        let _ = ui.handle_action(action);
        let _ = ui.poll_tx_frame();
    }

    let _ = ui.snapshot();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode % 7 {
        0 => fuzz_splicy_studio_color_ui(&mut cursor, payload),
        1 => fuzz_polyamour_sculpt_csg_ui(&mut cursor),
        2 => fuzz_moan_synth_session_ui(&mut cursor),
        3 => fuzz_spreadeagle_charts_audit_ui(&mut cursor, payload),
        4 => fuzz_vellum_forms_ui(&mut cursor),
        5 => fuzz_tether_continuity_ui(&mut cursor, payload),
        _ => {
            fuzz_splicy_studio_color_ui(&mut cursor, payload);
            fuzz_polyamour_sculpt_csg_ui(&mut cursor);
            fuzz_moan_synth_session_ui(&mut cursor);
            fuzz_spreadeagle_charts_audit_ui(&mut cursor, payload);
            fuzz_vellum_forms_ui(&mut cursor);
            fuzz_tether_continuity_ui(&mut cursor, payload);
        }
    }
});
