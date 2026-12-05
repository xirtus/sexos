// SPDX-License-Identifier: GPL-3.0-only
//! The Soma window: open a `.soma` bundle (a spine, its crafts and handbooks, and the
//! epochs that record how it grew), check it is exactly what its documents say with
//! `soma-core`, and choose which crafts the current chat uses. Zebra applies a mounted
//! craft per request (`crafts: [{id, scale}]`, by the craft's verified hash); nothing
//! is fused into the model and nothing on disk changes here.
use std::sync::mpsc::{channel, Receiver};

use egui::{Align, Color32, Layout, RichText, Vec2};
use soma_core::bundle::{self, Bundle};
use soma_core::epoch::{self, EpochSummary, JournalEntry};
use soma_core::host::Dir;
use soma_core::route::{self, Pick};
use soma_core::value::Value;
use vegavis_core::chat::CraftMount;

use crate::md::Palette;

const GOOD: Color32 = Color32::from_rgb(0x4A, 0xDE, 0x80);
const BAD: Color32 = Color32::from_rgb(0xE5, 0x6B, 0x6F);
const WARN: Color32 = Color32::from_rgb(0xF5, 0x9E, 0x0B);

pub struct View {
    pub bundle: Bundle,
    /// Every epoch, newest first.
    pub epochs: Vec<EpochSummary>,
    pub journal: Vec<JournalEntry>,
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
    /// The epoch waiting for "Make Live" to be confirmed.
    confirm: Option<u64>,
    /// What went wrong the last time an epoch was made live (the bundle stays as it was).
    note: String,
    /// "Which crafts would this prompt use?"
    pub probe: String,
    picks: Option<Vec<Pick>>,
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

/// `blake3:65afb293…`: enough to tell hashes apart on screen.
pub fn short_hash(h: &str) -> String {
    match h.strip_prefix("blake3:") { Some(x) if x.len() > 8 => format!("{}\u{2026}", &x[..8]), _ => h.into() }
}

/// Opens and verifies the bundle at `path`, with its whole epoch history.
pub fn read(path: &str) -> Result<View, String> {
    let fs = Dir::new(path);
    let bundle = bundle::open(&fs)?;
    let mut epochs = epoch::history(&fs)?.epochs;
    epochs.reverse();
    Ok(View { bundle, epochs, journal: epoch::journal(&fs).unwrap_or_default() })
}

/// Makes epoch `n` live (soma-core verifies it in full first), then reads the bundle again.
pub fn activate(path: &str, n: u64) -> Result<View, String> {
    epoch::activate(&Dir::new(path), n, &soma_core::host::now(), "chosen in Vegavis")?;
    read(path)
}

impl Soma {
    /// Reads `path` again (off the window's thread).
    pub fn load(&mut self, path: &str) {
        let path = path.trim().to_string();
        if path.is_empty() { return; }
        self.path = path.clone();
        self.loaded = path.clone();
        self.spawn(move || read(&path));
    }

    /// Makes epoch `n` live, off the window's thread.
    fn make_live(&mut self, n: u64) {
        let path = self.loaded.clone();
        self.spawn(move || activate(&path, n).map_err(|e| format!("\u{0}{e}")));
    }

    fn spawn(&mut self, job: impl FnOnce() -> Result<View, String> + Send + 'static) {
        self.picks = None;
        let (tx, rx) = channel();
        let started = std::thread::Builder::new().name("soma-verify".into()).spawn(move || { let _ = tx.send(job()); });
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

    /// Host screenshots: make epoch `n` live now, and route a prompt.
    pub fn sample(&mut self, live: Option<u64>, probe: &str) {
        if let Some(n) = live { self.state = Some(activate(&self.loaded, n)); }
        if let (false, Some(Ok(v))) = (probe.is_empty(), &self.state) {
            self.picks = Some(route::route(&v.bundle.crafts, probe, &[], route::MAX_ON_DEMAND));
            self.probe = probe.into();
        }
    }

    pub fn busy(&self) -> bool { self.pending.is_some() }

    /// `chat` is the current chat's crafts, if a chat is open.
    pub fn ui(&mut self, ctx: &egui::Context, p: &Palette, chat: Option<&mut Vec<CraftMount>>) -> Vec<Action> {
        let mut out = Vec::new();
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Err(e)) if e.starts_with('\u{0}') => { self.note = format!("Couldn't make that epoch live: {}", &e[1..]); self.pending = None; }
                Ok(r) => { if r.is_ok() { out.push(Action::Remember(self.loaded.clone())); } self.note.clear(); self.state = Some(r); self.pending = None; }
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
                Err(_) => { self.state = Some(Err("Checking the bundle stopped unexpectedly.".into())); self.pending = None; }
            }
        }
        if !self.open { return out; }
        let mut open = true;
        let mut chat = chat;
        let (mut confirm, mut live_now, note) = (self.confirm, None, self.note.clone());
        let (mut probe, mut picks) = (std::mem::take(&mut self.probe), self.picks.take());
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
                        for r in &c.receipts {
                            ui.horizontal(|ui| {
                                let ok = r.verified.is_ok();
                                let (mark, col, tip) = match (&r.verified, r.gate_passed) {
                                    (Err(e), _) => ("\u{2716}", BAD, format!("This receipt doesn't hold up: {e}")),
                                    (Ok(()), true) => ("\u{2714}", GOOD, "Passed the gate on its own numbers".to_string()),
                                    (Ok(()), false) => ("\u{2716}", WARN, "Did not pass the gate".to_string()),
                                };
                                ui.label(RichText::new(mark).color(col)).on_hover_text(tip);
                                ui.label(RichText::new(r.suite.replace('@', " ")).size(12.0));
                                let find = |l: &[(String, f64)]| l.iter().find(|(k, _)| *k == r.primary_metric).map(|(_, x)| *x);
                                if let (true, Some(b0), Some(c0)) = (ok, find(&r.baseline), find(&r.candidate)) {
                                    let d = c0 - b0;
                                    ui.label(RichText::new(format!("{} {:.1}% \u{2192} {:.1}%", r.primary_metric.replace('_', " "), b0 * 100.0, c0 * 100.0)).size(12.0));
                                    ui.label(RichText::new(format!("{:+.1}", d * 100.0)).size(12.0).color(if d >= 0.0 { GOOD } else { BAD }));
                                }
                                let (lv, tip) = match r.level.as_str() {
                                    "self" => (WARN, "Measured by its author; nobody else has re-run it yet"),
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
            ui.horizontal(|ui| {
                ui.label(RichText::new("History").strong());
                ui.label(RichText::new("Making an earlier epoch live checks it in full first and is logged; you can always switch back.").size(11.5).color(p.dim));
            });
            if let Some(j) = v.journal.last() {
                let from = j.from.map(|f| format!("epoch {f} \u{2192} ")).unwrap_or_default();
                ui.label(RichText::new(format!("Last switch: {from}epoch {}, {} {}", j.to, j.ts.replace('T', " ").trim_end_matches('Z'), if j.reason.is_empty() { String::new() } else { format!("({})", j.reason) })).size(11.5).color(p.dim));
            }
            if !note.is_empty() { ui.label(RichText::new(note.as_str()).size(12.0).color(BAD)); }
            egui::ScrollArea::vertical().id_salt("soma-epochs").max_height(170.0).show(ui, |ui| {
                egui::Grid::new("soma-epochs-grid").striped(true).num_columns(6).spacing([14.0, 4.0]).show(ui, |ui| {
                    for e in &v.epochs {
                        let live = e.n == b.epoch;
                        ui.label(RichText::new(format!("Epoch {}", e.n)).strong().color(p.text));
                        if !e.problem.is_empty() {
                            ui.label(RichText::new("unreadable").color(BAD)).on_hover_text(&e.problem);
                            ui.label(""); ui.label(""); ui.label(""); ui.label("");
                            ui.end_row();
                            continue;
                        }
                        let tag = if live { ("live", GOOD) } else if b.previous_epoch == Some(e.n) { ("previous", p.dim) } else if !e.chain_ok { ("broken link", BAD) } else { ("", p.dim) };
                        ui.label(RichText::new(tag.0).size(11.5).color(tag.1)).on_hover_text(if e.chain_ok { "" } else { "Its parent hash doesn't match its parent epoch" });
                        ui.label(RichText::new(e.created_at.replace('T', " ").trim_end_matches('Z')).size(12.0).color(p.dim));
                        let crafts: Vec<String> = e.crafts.iter().map(|c| format!("{} {}", c.name, c.version)).collect();
                        ui.label(RichText::new(&e.reason).size(12.5)).on_hover_text(if crafts.is_empty() { "No crafts".to_string() } else { crafts.join(", ") });
                        let scores: Vec<String> = e.scores.iter().map(|(k, x)| format!("{} {:.1}%", k.replace('_', " "), x * 100.0)).collect();
                        ui.label(RichText::new(scores.join("  \u{00B7}  ")).size(12.0).color(p.dim));
                        if live {
                            ui.label("");
                        } else if confirm == Some(e.n) {
                            ui.horizontal(|ui| {
                                if ui.small_button(RichText::new(format!("Make epoch {} live", e.n)).color(WARN)).clicked() { live_now = Some(e.n); confirm = None; }
                                if ui.small_button("Cancel").clicked() { confirm = None; }
                            });
                        } else if ui.add_enabled(e.chain_ok, egui::Button::new(RichText::new("Make Live\u{2026}").size(12.0)).small()).on_hover_text("Switch the bundle back (or forward) to this epoch").clicked() {
                            confirm = Some(e.n);
                        }
                        ui.end_row();
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Try a prompt").strong()).on_hover_text("Which crafts the router would mount for it, and why");
                let r = ui.add(egui::TextEdit::singleline(&mut probe).hint_text("Fix this panic_handler in my no_std kernel").desired_width(ui.available_width() - 70.0));
                if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || ui.button("Route").clicked() {
                    picks = Some(route::route(&b.crafts, &probe, &[], route::MAX_ON_DEMAND));
                }
            });
            if let Some(list) = &picks {
                if list.is_empty() { ui.label(RichText::new("No craft would be mounted: the spine answers alone.").size(12.0).color(p.dim)); }
                for k in list {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{}  \u{00D7}{:.2}", k.name, k.scale)).size(12.5).strong());
                        ui.label(RichText::new(&k.why).size(12.0).color(p.dim));
                    });
                }
                if !list.is_empty() {
                    if let Some(mounts) = chat.as_deref_mut() {
                        if ui.small_button("Use These in This Chat").on_hover_text("Replace this chat's crafts with the router's picks").clicked() {
                            *mounts = list.iter().map(|k| CraftMount { id: k.hash.clone(), scale: k.scale, name: k.name.clone() }).collect();
                            out.push(Action::CraftsChanged);
                        }
                    }
                }
            }
            ui.add_space(4.0);
            ui.label(RichText::new("Crafts apply when the chat's server is Zebra and its model is this spine; other servers ignore them.").size(11.5).color(p.dim));
        });
        if !open { self.open = false; confirm = None; }
        (self.confirm, self.probe) = (confirm, probe);
        if !self.busy() { self.picks = picks; }
        if let Some(n) = live_now { self.make_live(n); }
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
