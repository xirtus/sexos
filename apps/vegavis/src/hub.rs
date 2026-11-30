// SPDX-License-Identifier: GPL-3.0-only
//! The Models window (like LM Studio's Discover tab): search Hugging Face for GGUF
//! models, see every quantization with its size and whether it fits this computer,
//! download it (resumable, with progress) into Vegavis's `models` folder, and start
//! Zebra with it. The person enters the graphics and main memory once; nothing guesses
//! them.
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use egui::{Align, Color32, Layout, RichText, Vec2};
use vegavis_core::hub::{self, Fit, Repo};

use crate::net::Job;
use crate::store::Settings;

pub const MODELS: &str = "models";

pub struct Download {
    pub repo: String,
    pub path: String,
    pub size: u64,
    pub done: u64,
    pub total: Option<u64>,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Hub {
    pub open: bool,
    pub query: String,
    pub repos: Vec<Repo>,
    pub repos_state: String,
    /// The repository whose files are shown.
    pub repo: String,
    pub files: Vec<hub::File>,
    pub files_state: String,
    pub download: Option<Download>,
    /// The last download's outcome, shown under the list.
    pub note: String,
    /// Inputs for the memory fields (text, so they can be empty until entered).
    vram_text: Option<String>,
    ram_text: Option<String>,
    /// The memory Vegavis found by itself (once), and whether the person opened "Change".
    found: Option<Option<u64>>,
    adjust: bool,
}

/// What the window asks the app to do.
pub enum Action {
    Job(Job),
    UseWithZebra(String),
    SaveSettings,
}

/// The GGUF files in the models folder: name and size, largest first.
pub fn local_models() -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = std::fs::read_dir(MODELS).map(|d| d.flatten().filter_map(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        name.to_ascii_lowercase().ends_with(".gguf").then(|| (name, e.metadata().map(|m| m.len()).unwrap_or(0)))
    }).collect()).unwrap_or_default();
    out.sort_by(|a, b| b.1.cmp(&a.1));
    out
}

/// A downloaded model's full path, for Zebra (which runs in its own folder).
pub fn full_path(name: &str) -> String {
    let rel = format!("{MODELS}/{name}");
    std::env::current_dir().map(|d| d.join(&rel).to_string_lossy().into_owned()).unwrap_or(rel)
}

const GB: f64 = (1u64 << 30) as f64;
const RED: Color32 = Color32::from_rgb(0xE5, 0x6B, 0x6F);
const GREEN: Color32 = Color32::from_rgb(0x4A, 0xDE, 0x80);
const AMBER: Color32 = Color32::from_rgb(0xF5, 0x9E, 0x0B);

impl Hub {
    pub fn search(&mut self) -> Option<Job> {
        let q = self.query.trim().to_string();
        if q.is_empty() { return None; }
        self.repos.clear();
        self.repos_state = format!("Searching for {q:?}\u{2026}");
        Some(Job::HubSearch { query: q })
    }

    pub fn show_repo(&mut self, repo: &str) -> Job {
        self.repo = repo.into();
        self.files.clear();
        self.files_state = "Listing files\u{2026}".into();
        Job::HubFiles { repo: repo.into() }
    }

    pub fn ui(&mut self, ctx: &egui::Context, s: &mut Settings) -> Vec<Action> {
        let mut out = Vec::new();
        if !self.open { return out; }
        let mut open = true;
        egui::Window::new("Models").open(&mut open).collapsible(false).resizable(false).default_width(760.0).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            // This computer's memory: found by itself; the person may change it.
            let found = *self.found.get_or_insert_with(crate::platform::memory_bytes);
            let ram = s.ram_gb.map(|g| (g as f64 * GB) as u64).or(found);
            let vram = s.vram_gb.map(|g| (g as f64 * GB) as u64).unwrap_or(0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("This computer").strong());
                let mem = ram.map(|b| format!("{} memory", hub::size_text(b))).unwrap_or_else(|| "memory unknown".into());
                let gpu = if vram > 0 { format!(", {} graphics memory", hub::size_text(vram)) } else { ", models run on the processor".into() };
                ui.label(format!("{mem}{gpu}, {} tokens of context", s.context)).on_hover_text("Zebra runs models on the processor until it uses the graphics card; Change if this computer's numbers are different");
                if ui.small_button(if self.adjust { "Done" } else { "Change" }).clicked() { self.adjust = !self.adjust; }
            });
            if self.adjust {
                ui.horizontal(|ui| {
                    let mut changed = false;
                    changed |= memory_field(ui, "Graphics memory", &mut self.vram_text, &mut s.vram_gb, "The GPU memory Zebra may use (empty: none, the processor runs models)");
                    changed |= memory_field(ui, "Main memory", &mut self.ram_text, &mut s.ram_gb, "Empty: what Vegavis found");
                    ui.label("Context");
                    changed |= ui.add(egui::DragValue::new(&mut s.context).range(2048..=262_144).speed(256.0).suffix(" tokens")).on_hover_text("How many tokens Zebra keeps; more needs more memory").changed();
                    if changed { out.push(Action::SaveSettings); }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("\u{1F50D} Search Hugging Face: qwen3, llama 3.2, gemma\u{2026}").desired_width(ui.available_width() - 90.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Search").clicked() || enter { if let Some(j) = self.search() { out.push(Action::Job(j)); } }
            });
            ui.add_space(4.0);
            let h = (ctx.content_rect().height() - 330.0).clamp(160.0, 420.0);
            ui.horizontal_top(|ui| {
                // Keeps the column rule as tall as the lists, not the screen.
                ui.set_max_height(h);
                // Repositories.
                ui.vertical(|ui| {
                    ui.set_width(300.0);
                    egui::ScrollArea::vertical().id_salt("repos").max_height(h).auto_shrink([false, false]).show(ui, |ui| {
                        if self.repos.is_empty() {
                            ui.label(RichText::new(if self.repos_state.is_empty() { "Search for a model to see GGUF files you can run with Zebra." } else { self.repos_state.as_str() }).size(12.0).weak());
                        }
                        let mut pick = None;
                        ui.with_layout(Layout::top_down_justified(Align::Min), |ui| for r in &self.repos {
                            let b = ui.add(egui::Button::selectable(self.repo == r.id, RichText::new(&r.id).size(13.0)).wrap_mode(egui::TextWrapMode::Truncate))
                                .on_hover_text(format!("{} downloads, {} likes", r.downloads, r.likes));
                            if b.clicked() { pick = Some(r.id.clone()); }
                            ui.label(RichText::new(format!("\u{2193} {}   \u{2665} {}", count(r.downloads), count(r.likes))).size(10.5).weak());
                        });
                        if let Some(id) = pick { out.push(Action::Job(self.show_repo(&id))); }
                    });
                });
                ui.separator();
                // The chosen repository's quantizations.
                ui.vertical(|ui| {
                    egui::ScrollArea::vertical().id_salt("files").max_height(h).auto_shrink([false, false]).show(ui, |ui| {
                        if self.repo.is_empty() { ui.label(RichText::new("Pick a model on the left.").size(12.0).weak()); return; }
                        ui.label(RichText::new(&self.repo).strong());
                        if self.files.is_empty() { ui.label(RichText::new(&self.files_state).size(12.0).weak()); }
                        let busy = self.download.is_some();
                        let local = local_models();
                        egui::Grid::new("quants").num_columns(4).spacing([12.0, 6.0]).striped(true).show(ui, |ui| for f in &self.files {
                            ui.label(RichText::new(&f.quant).monospace().strong()).on_hover_text(&f.path);
                            ui.label(hub::size_text(f.size));
                            match ram {
                                Some(r) => {
                                    let fit = hub::fit(f.size, s.context, vram, r);
                                    // Without graphics memory, "partly on the GPU" means it fits in main memory.
                                    let (c, label) = match fit {
                                        Fit::Gpu => (GREEN, fit.label()),
                                        Fit::Partial if vram == 0 => (GREEN, "Fits in memory"),
                                        Fit::Partial => (AMBER, fit.label()),
                                        Fit::TooBig => (RED, fit.label()),
                                    };
                                    ui.label(RichText::new(format!("\u{25CF} {label}")).size(12.0).color(c));
                                }
                                None => { ui.label(RichText::new("\u{2014}").weak()); }
                            }
                            let name = hub::local_name(&self.repo, &f.path);
                            if local.iter().any(|(n, size)| *n == name && *size >= f.size) {
                                if ui.button("Use with Zebra").on_hover_text("Start Zebra with this model").clicked() { out.push(Action::UseWithZebra(name)); }
                            } else if ui.add_enabled(!busy, egui::Button::new("Download")).clicked() {
                                let cancel = Arc::new(AtomicBool::new(false));
                                self.note.clear();
                                self.download = Some(Download { repo: self.repo.clone(), path: f.path.clone(), size: f.size, done: 0, total: None, cancel: cancel.clone() });
                                out.push(Action::Job(Job::Download { url: hub::file_url(&self.repo, &f.path), name, cancel }));
                            }
                            ui.end_row();
                        });
                    });
                });
            });
            if let Some(d) = &self.download {
                ui.separator();
                let total = d.total.unwrap_or(d.size).max(1);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} \u{00B7} {}", d.repo, d.path.rsplit('/').next().unwrap_or(&d.path))).size(12.0));
                    if ui.button("Stop").on_hover_text("Stop; Download again carries on where it stopped").clicked() { d.cancel.store(true, std::sync::atomic::Ordering::Relaxed); }
                });
                ui.add(egui::ProgressBar::new(d.done as f32 / total as f32).text(format!("{} of {}", hub::size_text(d.done), hub::size_text(total))));
            } else if !self.note.is_empty() {
                ui.separator();
                ui.label(RichText::new(&self.note).size(12.0));
            }
            ui.separator();
            let local = local_models();
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Downloaded").strong());
                if local.is_empty() { ui.label(RichText::new("none yet").weak()); }
                for (n, size) in &local {
                    if ui.button(format!("\u{25B6} {}  ({})", short(n), hub::size_text(*size))).on_hover_text(format!("Start Zebra with {n}")).clicked() { out.push(Action::UseWithZebra(n.clone())); }
                }
            });
        });
        if !open { self.open = false; }
        out
    }
}

/// A memory size in GB the person may type; empty keeps what Vegavis found.
fn memory_field(ui: &mut egui::Ui, label: &str, text: &mut Option<String>, value: &mut Option<f32>, tip: &str) -> bool {
    ui.label(label);
    let t = text.get_or_insert_with(|| value.map(|v| format!("{v}")).unwrap_or_default());
    let r = ui.add(egui::TextEdit::singleline(t).desired_width(46.0).hint_text("GB")).on_hover_text(tip);
    ui.label("GB");
    if !r.changed() { return false; }
    *value = t.trim().replace(',', ".").parse::<f32>().ok().filter(|v| *v > 0.0 && *v < 4096.0);
    true
}

fn count(n: u64) -> String {
    if n >= 1_000_000 { format!("{:.1}M", n as f64 / 1e6) } else if n >= 1000 { format!("{:.1}k", n as f64 / 1e3) } else { n.to_string() }
}

fn short(name: &str) -> &str { name.rsplit("--").next().unwrap_or(name) }
