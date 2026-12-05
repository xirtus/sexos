// SPDX-License-Identifier: GPL-3.0-only
//! The Soma window: open a `.soma` bundle (a spine, its crafts and handbooks, and the
//! epochs that record how it grew), check it is exactly what its documents say with
//! `soma-core`, and choose which crafts the current chat uses. Zebra applies a mounted
//! craft per request (`crafts: [{id, scale}]`, by the craft's verified hash); nothing
//! is fused into the model and nothing on disk changes here.
use std::sync::mpsc::{channel, Receiver};

use egui::{Align, Color32, Layout, RichText, Vec2};
use soma_core::bundle::{self, Bundle, Fs};
use soma_core::host::Dir;
use soma_core::value::Value;
use vegavis_core::chat::CraftMount;

use crate::md::Palette;

const GOOD: Color32 = Color32::from_rgb(0x4A, 0xDE, 0x80);
const BAD: Color32 = Color32::from_rgb(0xE5, 0x6B, 0x6F);
const WARN: Color32 = Color32::from_rgb(0xF5, 0x9E, 0x0B);

/// One epoch file, live or not.
pub struct EpochRow {
    pub n: u64,
    pub created: String,
    pub reason: String,
    /// "name version" of each craft it holds.
    pub crafts: Vec<String>,
    pub scores: Vec<(String, f64)>,
    /// Empty when the file reads as an epoch; else what is wrong with it.
    pub problem: String,
}

/// A receipt the live epoch lists (soma-core has already checked its hash and gate).
pub struct ReceiptRow {
    pub subject: String,
    pub suite: String,
    pub level: String,
    pub passed: bool,
    pub primary: String,
    pub baseline: Option<f64>,
    pub candidate: Option<f64>,
}

pub struct View {
    pub bundle: Bundle,
    pub epochs: Vec<EpochRow>,
    pub receipts: Vec<ReceiptRow>,
}

impl View {
    fn receipts_for<'a>(&'a self, hash: &'a str) -> impl Iterator<Item = &'a ReceiptRow> + 'a { self.receipts.iter().filter(move |r| r.subject == hash) }
}

#[derive(Default)]
pub struct Soma {
    pub open: bool,
    /// The folder typed or chosen; `Settings::soma` keeps the last one opened.
    pub path: String,
    pub state: Option<Result<View, String>>,
    /// The folder `state` was read from.
    loaded: String,
    /// Verification runs off the window's thread: big craft weights take a while to hash.
    pending: Option<Receiver<Result<View, String>>>,
}

/// What the window asks the app to do.
pub enum Action {
    /// The chat's crafts changed (mark it unsaved).
    CraftsChanged,
    /// Remember this bundle folder in Settings.
    Remember(String),
    /// Ask for a folder through Loom.
    Choose,
}

fn text(v: &Value, keys: &[&str]) -> String {
    let mut v = v;
    for k in keys { match v.get(k) { Some(x) => v = x, None => return String::new() } }
    v.str().unwrap_or("").into()
}

fn num(v: &Value, keys: &[&str]) -> Option<f64> {
    let mut v = v;
    for k in keys { v = v.get(k)?; }
    v.num()
}

/// `blake3:65afb293…`: enough to tell hashes apart on screen.
pub fn short_hash(h: &str) -> String {
    match h.strip_prefix("blake3:") { Some(x) if x.len() > 8 => format!("{}\u{2026}", &x[..8]), _ => h.into() }
}

/// Opens and verifies the bundle at `path`, then reads its whole epoch history and the
/// live epoch's receipts.
pub fn read(path: &str) -> Result<View, String> {
    let fs = Dir::new(path);
    let b = bundle::open(&fs)?;
    let mut names: Vec<(u64, String)> = fs.files("epochs").unwrap_or_default().into_iter().filter_map(|f| {
        let n = f.strip_prefix("epoch_")?.strip_suffix(".toml")?.parse::<u64>().ok()?;
        Some((n, f))
    }).collect();
    names.sort();
    let epochs = names.into_iter().rev().map(|(n, f)| match bundle::load(&fs, &format!("epochs/{f}"), "epoch") {
        Ok(d) => EpochRow {
            n,
            created: text(&d, &["created_at"]),
            reason: text(&d, &["reason"]),
            crafts: d.get("crafts").and_then(Value::arr).unwrap_or(&[]).iter().map(|c| format!("{} {}", text(c, &["name"]), text(c, &["version"]))).collect(),
            scores: d.get("scores").and_then(Value::obj).unwrap_or(&[]).iter().filter_map(|(k, v)| v.num().map(|x| (k.clone(), x))).collect(),
            problem: String::new(),
        },
        Err(e) => EpochRow { n, created: String::new(), reason: String::new(), crafts: Vec::new(), scores: Vec::new(), problem: e },
    }).collect();
    let mut receipts = Vec::new();
    for r in b.doc.get("receipts").and_then(Value::arr).unwrap_or(&[]) {
        let Some(p) = r.get("path").and_then(Value::str) else { continue };
        let Ok(d) = bundle::load(&fs, p, "receipt") else { continue };
        let primary = text(&d, &["results", "primary_metric"]);
        receipts.push(ReceiptRow {
            subject: text(&d, &["subject", "hash"]),
            suite: format!("{} {}", text(&d, &["suite", "id"]), text(&d, &["suite", "version"])).trim().into(),
            level: text(&d, &["attestation", "level"]),
            passed: d.get("gate").and_then(|g| g.get("passed")).and_then(Value::bool).unwrap_or(false),
            baseline: num(&d, &["results", "baseline", &primary]),
            candidate: num(&d, &["results", "candidate", &primary]),
            primary,
        });
    }
    Ok(View { bundle: b, epochs, receipts })
}

impl Soma {
    /// Reads `path` again (off the window's thread).
    pub fn load(&mut self, path: &str) {
        let path = path.trim().to_string();
        if path.is_empty() { return; }
        self.path = path.clone();
        self.loaded = path.clone();
        let (tx, rx) = channel();
        let started = std::thread::Builder::new().name("soma-verify".into()).spawn(move || { let _ = tx.send(read(&path)); });
        match started {
            Ok(_) => { self.pending = Some(rx); }
            Err(e) => self.state = Some(Err(format!("Couldn't start checking the bundle: {e}"))),
        }
    }

    /// Reads `path` on this thread (host screenshots and tests).
    pub fn load_now(&mut self, path: &str) {
        self.path = path.into();
        self.loaded = path.into();
        self.state = Some(read(path));
    }

    pub fn busy(&self) -> bool { self.pending.is_some() }

    /// `chat` is the current chat's crafts, if a chat is open.
    pub fn ui(&mut self, ctx: &egui::Context, p: &Palette, chat: Option<&mut Vec<CraftMount>>) -> Vec<Action> {
        let mut out = Vec::new();
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(r) => { if r.is_ok() { out.push(Action::Remember(self.loaded.clone())); } self.state = Some(r); self.pending = None; }
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
                Err(_) => { self.state = Some(Err("Checking the bundle stopped unexpectedly.".into())); self.pending = None; }
            }
        }
        if !self.open { return out; }
        let mut open = true;
        let mut chat = chat;
        egui::Window::new("Soma").open(&mut open).collapsible(false).resizable(false).default_width(780.0).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Bundle").strong());
                let r = ui.add(egui::TextEdit::singleline(&mut self.path).hint_text("A .soma folder: ~/Souls/coder.soma").desired_width(ui.available_width() - 190.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Choose\u{2026}").on_hover_text("Pick the bundle's folder").clicked() { out.push(Action::Choose); }
                let label = if self.state.is_some() && self.path.trim() == self.loaded { "Verify Again" } else { "Open" };
                if ui.add_enabled(!self.busy() && !self.path.trim().is_empty(), egui::Button::new(label)).clicked() || enter { let path = self.path.clone(); self.load(&path); }
            });
            ui.add_space(4.0);
            if self.busy() {
                ui.horizontal(|ui| { ui.spinner(); ui.label(RichText::new("Checking every hash in the bundle\u{2026}").color(p.dim)); });
                return;
            }
            let Some(state) = &self.state else {
                ui.label(RichText::new("A bundle is a small spine model plus crafts (adapters that each teach one skill) and handbooks, with a history of epochs. Open one to see what it holds and to use its crafts in a chat.").color(p.dim));
                return;
            };
            let v = match state {
                Ok(v) => v,
                Err(e) => {
                    ui.label(RichText::new(format!("\u{2716}  This bundle didn't verify: {e}")).color(BAD));
                    ui.label(RichText::new("Vegavis won't use crafts from a bundle whose files don't match their hashes.").size(12.0).color(p.dim));
                    return;
                }
            };
            let b = &v.bundle;
            ui.horizontal(|ui| {
                ui.label(RichText::new(&b.name).size(16.0).strong().color(p.text));
                ui.label(RichText::new(format!("epoch {}", b.epoch)).color(p.dim));
                ui.label(RichText::new("\u{2714} verified").color(GOOD)).on_hover_text(format!("Every craft, handbook and receipt matches its hash.\nEpoch hash {}", b.epoch_hash));
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Spine").strong());
                let q = if b.spine.quantization.is_empty() { String::new() } else { format!("  \u{00B7}  {}", b.spine.quantization) };
                ui.label(format!("{}{q}", b.spine.model_id)).on_hover_text(&b.spine.hash);
                ui.label(RichText::new(short_hash(&b.spine.hash)).monospace().size(11.5).color(p.dim));
            });
            ui.separator();

            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Crafts ({})", b.crafts.len())).strong());
                ui.label(RichText::new(if chat.is_some() { "Tick a craft to use it in this chat." } else { "Open a chat to use crafts in it." }).size(12.0).color(p.dim));
            });
            if b.crafts.is_empty() { ui.label(RichText::new("This epoch holds no crafts.").color(p.dim)); }
            egui::ScrollArea::vertical().id_salt("soma-crafts").max_height(250.0).show(ui, |ui| {
                for c in &b.crafts {
                    egui::Frame::new().fill(ui.visuals().faint_bg_color).corner_radius(8.0).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let mounted = chat.as_ref().and_then(|m| m.iter().position(|x| x.id == c.hash));
                            let mut on = mounted.is_some();
                            let r = ui.add_enabled(chat.is_some(), egui::Checkbox::new(&mut on, RichText::new(format!("{} {}", c.name, c.version)).strong().color(p.text)));
                            if r.changed() {
                                if let Some(list) = chat.as_deref_mut() {
                                    if on { list.push(CraftMount { id: c.hash.clone(), scale: 1.0, name: c.name.clone() }); } else { list.retain(|x| x.id != c.hash); }
                                    out.push(Action::CraftsChanged);
                                }
                            }
                            ui.label(RichText::new(&c.kind).size(11.5).color(p.dim));
                            if !c.mount.is_empty() { ui.label(RichText::new(c.mount.replace('_', " ")).size(11.5).color(p.dim)).on_hover_text("How the bundle mounts it by default"); }
                            ui.label(RichText::new(short_hash(&c.hash)).monospace().size(11.0).color(p.dim)).on_hover_text(&c.hash);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if let (Some(i), Some(list)) = (mounted, chat.as_deref_mut()) {
                                    if ui.add(egui::Slider::new(&mut list[i].scale, 0.0..=2.0).step_by(0.05).text("strength")).on_hover_text("How strongly Zebra applies it (1 = as trained)").changed() { out.push(Action::CraftsChanged); }
                                }
                            });
                        });
                        let desc = c.doc.get("description").and_then(Value::str).unwrap_or("");
                        if !desc.is_empty() { ui.label(RichText::new(desc).size(12.5).color(p.text)); }
                        ui.horizontal_wrapped(|ui| {
                            for d in c.domains.iter().chain(&c.keywords) { chip(ui, d, p); }
                            if !c.exclusive_group.is_empty() { ui.label(RichText::new(format!("one per {}", c.exclusive_group)).size(11.0).color(p.dim)).on_hover_text("Only one craft of this group is mounted at a time"); }
                        });
                        for r in v.receipts_for(&c.hash) {
                            ui.horizontal(|ui| {
                                let (mark, col) = if r.passed { ("\u{2714}", GOOD) } else { ("\u{2716}", BAD) };
                                ui.label(RichText::new(mark).color(col));
                                ui.label(RichText::new(&r.suite).size(12.0));
                                if let (Some(b0), Some(c0)) = (r.baseline, r.candidate) {
                                    let d = c0 - b0;
                                    ui.label(RichText::new(format!("{} {:.1}% \u{2192} {:.1}%", r.primary.replace('_', " "), b0 * 100.0, c0 * 100.0)).size(12.0));
                                    ui.label(RichText::new(format!("{:+.1}", d * 100.0)).size(12.0).color(if d >= 0.0 { GOOD } else { BAD }));
                                }
                                let (lv, tip) = match r.level.as_str() {
                                    "self" => (WARN, "Measured by its author; a hub hasn't re-run it yet"),
                                    "" => (p.dim, ""),
                                    _ => (GOOD, "Re-run by someone other than the author"),
                                };
                                ui.label(RichText::new(if r.level.is_empty() { String::new() } else { format!("{}-verified", r.level) }).size(11.5).color(lv)).on_hover_text(tip);
                            });
                        }
                    });
                    ui.add_space(4.0);
                }
            });
            if !b.handbooks.is_empty() {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("Handbooks ({})", b.handbooks.len())).strong());
                    for (name, dir) in &b.handbooks { chip(ui, name, p).on_hover_text(dir); }
                });
            }
            ui.separator();
            ui.label(RichText::new("History").strong());
            egui::ScrollArea::vertical().id_salt("soma-epochs").max_height(170.0).show(ui, |ui| {
                egui::Grid::new("soma-epochs-grid").striped(true).num_columns(5).spacing([14.0, 4.0]).show(ui, |ui| {
                    for e in &v.epochs {
                        let live = e.n == b.epoch;
                        ui.label(RichText::new(format!("Epoch {}", e.n)).strong().color(p.text));
                        if !e.problem.is_empty() {
                            ui.label(RichText::new("unreadable").color(BAD)).on_hover_text(&e.problem);
                            ui.label(""); ui.label(""); ui.label("");
                            ui.end_row();
                            continue;
                        }
                        ui.label(RichText::new(if live { "live" } else { "" }).size(11.5).color(GOOD));
                        ui.label(RichText::new(e.created.replace('T', " ").trim_end_matches('Z')).size(12.0).color(p.dim));
                        ui.label(RichText::new(&e.reason).size(12.5)).on_hover_text(if e.crafts.is_empty() { "No crafts".to_string() } else { e.crafts.join(", ") });
                        let scores: Vec<String> = e.scores.iter().map(|(k, x)| format!("{} {:.1}%", k.replace('_', " "), x * 100.0)).collect();
                        ui.label(RichText::new(scores.join("  \u{00B7}  ")).size(12.0).color(p.dim));
                        ui.end_row();
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(RichText::new("Crafts apply when the chat's server is Zebra and its model is this spine; other servers ignore them.").size(11.5).color(p.dim));
        });
        if !open { self.open = false; }
        out
    }
}

fn chip(ui: &mut egui::Ui, t: &str, p: &Palette) -> egui::Response {
    egui::Frame::new().fill(p.code_bg).corner_radius(6.0).inner_margin(egui::Margin::symmetric(6, 1)).show(ui, |ui| {
        ui.label(RichText::new(t).size(11.0).color(p.dim))
    }).inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_shorten() {
        assert_eq!(short_hash("blake3:65afb293a177fb0e366a4c9e8b3394a7"), "65afb293\u{2026}");
        assert_eq!(short_hash("x"), "x");
    }

    #[test]
    fn a_missing_bundle_says_why() {
        let e = read("/nonexistent/x.soma").err().unwrap();
        assert!(e.contains("manifest.toml"), "{e}");
    }
}
