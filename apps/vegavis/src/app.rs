// SPDX-License-Identifier: GPL-3.0-only
//! The window: chats on the left, the conversation in the middle, the composer at the
//! bottom, a toolbar with the model on top. macOS look (Noir, sex-egui's theme), KDE
//! Plasma keys:
//!
//! | keys | does |
//! |---|---|
//! | Ctrl+N | new chat |
//! | Ctrl+O | open a chat file (Loom) |
//! | Ctrl+S / Ctrl+Shift+S | save / save as (Loom) |
//! | Ctrl+Shift+E | export the chat as Markdown (Loom) |
//! | Ctrl+W | close the chat (it stays in the sidebar's history) |
//! | Ctrl+F | search chats |
//! | Ctrl+, | settings |
//! | Enter / Shift+Enter | send / new line |
//! | Esc | stop the answer |
//! | Ctrl+R | regenerate the last answer |
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use egui::{Align, Color32, Key, KeyboardShortcut, Layout, Modifiers, RichText, Stroke, Vec2};
use vegavis_core::agent::{Gate, Next, Pending, Turn};
use vegavis_core::chat::{Chat, Message, Role};
use vegavis_core::http::Endpoint;
use vegavis_core::openai::{chat_request, Assembler, ModelInfo, Usage};
use vegavis_core::{file, tools};

use crate::md::{self, Palette};
use crate::net::{Job, Reply, Worker};
use crate::platform;
use crate::store::{self, Entry, Settings};

/// An answer coming in.
struct Live {
    id: u64,
    chat: u64,
    asm: Assembler,
    cancel: Arc<AtomicBool>,
    started: f64,
    first_token: Option<f64>,
}

/// Tool calls waiting for the person, and the run they belong to.
struct Waiting { chat: u64, calls: Vec<Pending> }

pub struct App {
    pub settings: Settings,
    draft_settings: Option<Settings>,
    pub entries: Vec<Entry>,
    pub current: Option<u64>,
    pub composer: String,
    search: String,
    focus_search: bool,
    focus_composer: bool,
    worker: Option<Worker>,
    live: Option<Live>,
    turn: Turn,
    /// Tools the person allowed for the rest of each chat ("Always Allow in This Chat").
    always: std::collections::HashMap<u64, Vec<String>>,
    waiting: Option<Waiting>,
    next_job: u64,
    pub models: Vec<ModelInfo>,
    models_state: String,
    /// The server in use: Zebra on this computer when it answers, else the settings'
    /// address, else one found nearby (`platform::nearby_servers`).
    pub server: String,
    /// Addresses still to try before saying no server answered.
    fallbacks: Vec<String>,
    /// The id of the model list asked last; replies to older asks are ignored.
    models_job: u64,
    status: String,
    last_usage: Option<(Usage, f64)>,
    stick_to_bottom: bool,
    editing: Option<(usize, String)>,
}

fn palette(ctx: &egui::Context) -> Palette {
    let v = ctx.global_style().visuals.clone();
    Palette {
        text: v.text_color(),
        dim: v.weak_text_color(),
        accent: v.selection.bg_fill,
        code_bg: v.extreme_bg_color,
        rule: v.widgets.noninteractive.bg_stroke.color,
    }
}

impl App {
    pub fn new(network: bool) -> App {
        let settings = Settings::load();
        let entries = store::library();
        let current = entries.first().filter(|e| e.chat.messages.is_empty()).map(|e| e.id);
        let mut app = App {
            settings, draft_settings: None, entries, current, composer: String::new(), search: String::new(),
            focus_search: false, focus_composer: true, worker: if network { Some(Worker::start()) } else { None },
            live: None, turn: Turn::new(), always: Default::default(), waiting: None, next_job: 1, models: Vec::new(), models_state: String::new(),
            server: String::new(), fallbacks: Vec::new(), models_job: 0,
            status: String::new(), last_usage: None, stick_to_bottom: true, editing: None,
        };
        app.refresh_models();
        app
    }

    /// Points Vegavis at another server (and keeps it in the settings).
    #[cfg_attr(not(target_os = "hermit"), allow(dead_code))]
    pub fn set_server(&mut self, url: &str) {
        if Endpoint::parse(url).is_none() { self.status = format!("{url} isn't a server address."); return; }
        self.settings.endpoint = url.into();
        let _ = self.settings.save();
        self.refresh_models();
    }

    fn endpoint(&self) -> Option<Endpoint> { Endpoint::parse(&self.server) }

    /// Finds a server and asks it for its models, in this order: Zebra on this
    /// computer (the fastest and most private), the server in the settings, then the
    /// computers Vegavis knows nearby (the Tether's Mac), so Zebra on the Mac answers
    /// without any setup. The first that answers is used; the settings stay as they are.
    pub fn refresh_models(&mut self) {
        let mut order = vec![store::DEFAULT_ENDPOINT.to_string(), self.settings.endpoint.clone()];
        order.extend(platform::nearby_servers());
        let mut seen = Vec::new();
        order.retain(|u| { let fresh = !seen.contains(u); seen.push(u.clone()); fresh });
        self.server = order.remove(0);
        self.fallbacks = order;
        self.ask_models();
    }

    /// Where answers come from, in words: "Zebra on this computer", "Zebra on 192.168.1.177".
    fn server_label(&self) -> String {
        let host = Endpoint::parse(&self.server).map(|e| e.host).unwrap_or_default();
        let what = if self.models.iter().any(|m| m.owned_by.eq_ignore_ascii_case("zebra")) { "Zebra" } else { "Model server" };
        if host == "127.0.0.1" || host == "localhost" || host == "::1" { format!("{what} on this computer") } else { format!("{what} on {host}") }
    }

    fn ask_models(&mut self) {
        let Some(endpoint) = self.endpoint() else { self.models_state = "The server address isn't valid.".into(); return };
        if let Some(w) = &self.worker {
            self.models_state = format!("Connecting to {}\u{2026}", endpoint.url());
            self.next_job += 1;
            self.models_job = self.next_job;
            w.send(Job::Models { endpoint, key: self.settings.key.clone(), id: self.models_job });
        }
    }

    fn entry(&mut self, id: u64) -> Option<&mut Entry> { self.entries.iter_mut().find(|e| e.id == id) }
    fn current_entry(&mut self) -> Option<&mut Entry> { let id = self.current?; self.entry(id) }

    /// A new, empty chat with the settings' defaults.
    pub fn new_chat(&mut self) -> u64 {
        if let Some(e) = self.current.and_then(|id| self.entries.iter().find(|e| e.id == id)) {
            if e.chat.messages.is_empty() { self.focus_composer = true; return e.id; }
        }
        let now = platform::now();
        let id = self.entries.iter().map(|e| e.id).max().unwrap_or(0).max(now * 1000) + 1;
        let mut chat = Chat::new();
        chat.created = now;
        chat.model = self.settings.model.clone();
        chat.system = self.settings.system.clone();
        chat.sampling.temperature = Some(self.settings.temperature);
        chat.sampling.max_tokens = Some(self.settings.max_tokens);
        chat.tools = tools::default_set();
        self.entries.insert(0, Entry { chat, id, path: None, unsaved: false, touched: now });
        self.current = Some(id);
        self.turn = Turn::new();
        self.focus_composer = true;
        id
    }

    /// A fresh tool loop for chat `id`, keeping what the person always allowed there.
    fn turn_for(&self, id: u64) -> Turn { Turn { rounds: 0, always: self.always.get(&id).cloned().unwrap_or_default() } }

    fn busy(&self) -> bool { self.live.is_some() || self.waiting.is_some() }
    #[cfg_attr(target_os = "hermit", allow(dead_code))]
    pub fn is_busy(&self) -> bool { self.busy() }

    /// Sends the composer's text as the next question.
    pub fn send(&mut self) {
        let text = self.composer.trim().to_string();
        if text.is_empty() || self.busy() { return; }
        let id = match self.current { Some(id) => id, None => self.new_chat() };
        self.composer.clear();
        let e = self.entry(id).unwrap();
        let mut m = Message::new(Role::User, &text);
        m.at = platform::now();
        e.chat.messages.push(m);
        e.unsaved = true;
        e.touched = platform::now();
        self.turn = self.turn_for(id);
        self.stick_to_bottom = true;
        self.ask(id);
    }

    /// Sends the chat as it stands and starts taking the answer.
    fn ask(&mut self, id: u64) {
        let Some(endpoint) = self.endpoint() else { self.status = "The server address in Settings isn't valid.".into(); return };
        let Some(e) = self.entries.iter().find(|e| e.id == id) else { return };
        let body = chat_request(&e.chat, &tools::specs_for(&e.chat.tools), true);
        let cancel = Arc::new(AtomicBool::new(false));
        let job = self.next_job;
        self.next_job += 1;
        self.status.clear();
        match &self.worker {
            Some(w) => w.send(Job::Chat { endpoint, key: self.settings.key.clone(), body, cancel: cancel.clone(), id: job }),
            None => { self.status = "This window has no network.".into(); return; }
        }
        self.live = Some(Live { id: job, chat: id, asm: Assembler::new(), cancel, started: 0.0, first_token: None });
    }

    /// Esc or Stop: the answer ends now with what has arrived, even if the server is
    /// stalled mid-read (its thread finishes on its own and is ignored).
    pub fn stop(&mut self) {
        if let Some(l) = self.live.take() {
            l.cancel.store(true, Ordering::Relaxed);
            let time = l.started;
            self.finish(l, Ok(()), time, true);
        }
        if let Some(w) = self.waiting.take() {
            let now = platform::now();
            if let Some(e) = self.entry(w.chat) {
                for p in w.calls { Turn::result(&mut e.chat, &p.call.id, "Not run: the person stopped the answer.", now); }
                e.keep();
            }
        }
    }

    /// Takes what the network thread sent.
    pub fn pump(&mut self, time: f64) {
        let Some(w) = &self.worker else { return };
        let replies: Vec<Reply> = w.replies.try_iter().collect();
        for r in replies {
            match r {
                Reply::Models(id, _) if id != self.models_job => {}
                Reply::Models(_, Ok(m)) => {
                    platform::log(&format!("[vegavis.server] {} models={}", self.server, m.len()));
                    self.models_state = if m.is_empty() { "The server offers no models.".into() } else { String::new() };
                    self.models = m;
                }
                Reply::Models(_, Err(e)) => {
                    platform::log(&format!("[vegavis.server.fail] {} {e}", self.server));
                    self.models.clear();
                    if !self.fallbacks.is_empty() {
                        self.server = self.fallbacks.remove(0);
                        self.ask_models();
                    } else if self.settings.endpoint == store::DEFAULT_ENDPOINT {
                        self.models_state = format!("No model server answered. Start Zebra (zebra serve) on this computer or your Mac, or set the server in Settings. ({e})");
                    } else {
                        self.models_state = e;
                    }
                }
                Reply::Event(id, d) => if let Some(l) = self.live.as_mut().filter(|l| l.id == id) {
                    if l.started == 0.0 { l.started = time; }
                    let c = l.asm.event(&d);
                    if (c.text || c.reasoning) && l.first_token.is_none() { l.first_token = Some(time); }
                },
                Reply::Finished(id, result) => {
                    let Some(l) = self.live.take_if(|l| l.id == id) else { continue };
                    // A server that went away: look again (this computer first) for the next question.
                    if matches!(&result, Err(e) if e.starts_with("Can't reach") || e.contains("closed the connection")) { self.refresh_models(); }
                    self.finish(l, result, time, false);
                }
            }
        }
    }

    /// The answer is complete (or stopped): keep it, and run the tools it called unless
    /// the person stopped it.
    fn finish(&mut self, mut l: Live, result: Result<(), String>, time: f64, stopped: bool) {
        if let Err(e) = result { if l.asm.error.is_none() { l.asm.error = Some(e); } }
        let usage = l.asm.usage;
        let now = platform::now();
        let chat_id = l.chat;
        let mut turn = std::mem::take(&mut self.turn);
        let next = match self.entries.iter_mut().find(|e| e.id == chat_id) {
            Some(e) => { let n = turn.answered(&mut e.chat, l.asm, now); e.unsaved = true; e.touched = now; e.keep(); n }
            None => Next::Done,
        };
        self.turn = turn;
        if let (Some(u), Some(t0)) = (usage, l.first_token) { self.last_usage = Some((u, (time - t0).max(0.001))); }
        match next {
            Next::Done => {}
            Next::Truncated => self.status = "The answer reached the token limit. Ask it to go on, or raise the limit in Settings.".into(),
            Next::Failed(e) => self.status = e,
            Next::RoundLimit => self.status = format!("Vegavis stopped after {} rounds of tool calls. Ask it to continue if you want more.", vegavis_core::agent::MAX_ROUNDS),
            Next::Tools(calls) if stopped => {
                if let Some(e) = self.entry(chat_id) {
                    for p in calls { Turn::result(&mut e.chat, &p.call.id, "Not run: the person stopped the answer.", now); }
                    e.keep();
                }
            }
            Next::Tools(calls) => { self.waiting = Some(Waiting { chat: chat_id, calls }); self.run_tools(); }
        }
    }

    /// Runs waiting calls in order until one needs the person; when all are done, asks again.
    fn run_tools(&mut self) {
        loop {
            let Some(w) = self.waiting.as_mut() else { return };
            let Some(p) = w.calls.first() else {
                let chat = w.chat;
                self.waiting = None;
                self.ask(chat);
                return;
            };
            if p.gate == Gate::Ask { return; }
            let p = w.calls.remove(0);
            let chat = w.chat;
            let out = match &p.gate { Gate::Refuse(why) => why.clone(), _ => self.execute(chat, &p.call.name, &p.call.arguments) };
            if let Some(e) = self.entry(chat) { Turn::result(&mut e.chat, &p.call.id, &out, platform::now()); }
        }
    }

    /// The person answered an approval card.
    fn approve(&mut self, allow: bool, always: bool) {
        let Some(w) = self.waiting.as_mut() else { return };
        if w.calls.is_empty() { return; }
        let p = w.calls.remove(0);
        let chat = w.chat;
        if always { self.turn.allow_always(&p.call.name); self.always.entry(chat).or_default().push(p.call.name.clone()); }
        let out = if allow { self.execute(chat, &p.call.name, &p.call.arguments) } else { "The person declined this call. Don't retry it; ask them or try another way.".into() };
        if let Some(e) = self.entry(chat) { Turn::result(&mut e.chat, &p.call.id, &out, platform::now()); }
        if always {
            if let Some(w) = self.waiting.as_mut() { for c in &mut w.calls { if c.call.name == p.call.name { c.gate = Gate::Run; } } }
        }
        self.run_tools();
    }

    fn execute(&mut self, _chat: u64, name: &str, args: &str) -> String {
        let a = match tools::arguments(args) { Ok(a) => a, Err(e) => return e };
        let _ = std::fs::create_dir_all("files");
        let path = || confined("files", a.str_of("path"), name == "write_file");
        let r = match name {
            "current_time" => platform::time_text(platform::now()),
            "calculate" => match tools::calculate(a.str_of("expression")) { Ok(v) => tools::format_number(v), Err(e) => e },
            "list_folder" => match path() {
                Ok(p) => { match std::fs::read_dir(&p) {
                    Ok(d) => { let mut v: Vec<String> = d.flatten().map(|e| { let dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false); format!("{}{}", e.file_name().to_string_lossy(), if dir { "/" } else { "" }) }).collect(); v.sort(); if v.is_empty() { "(empty folder)".into() } else { v.join("\n") } }
                    Err(e) => format!("Can't list {p}: {e}"),
                } }
                Err(e) => e,
            },
            "read_file" => match path() {
                Ok(p) => match std::fs::read(&p) { Ok(b) => String::from_utf8_lossy(&b[..b.len().min(64 * 1024)]).into_owned(), Err(e) => format!("Can't read {p}: {e}") },
                Err(e) => e,
            },
            "write_file" => match path() {
                Ok(p) => {
                    if let Some(dir) = std::path::Path::new(&p).parent() { let _ = std::fs::create_dir_all(dir); }
                    match std::fs::write(&p, a.str_of("content")) { Ok(()) => format!("Wrote {} bytes to {p}.", a.str_of("content").len()), Err(e) => format!("Can't write {p}: {e}") }
                }
                Err(e) => e,
            },
            "open_program" => match platform::open_program(a.str_of("name"), a.str_of("argument")) { Ok(()) => format!("Opened {}.", a.str_of("name")), Err(e) => format!("Couldn't open {}: {e}", a.str_of("name")) },
            other => format!("Vegavis has no tool named {other}."),
        };
        eprintln!("[vegavis.tool] {name} -> {} bytes", r.len());
        r
    }

    /// Ctrl+R: drop the last answer (and its tool rounds) and ask again.
    pub fn regenerate(&mut self) {
        if self.busy() { return; }
        let Some(id) = self.current else { return };
        let Some(e) = self.entry(id) else { return };
        let Some(q) = e.chat.messages.iter().rposition(|m| m.role == Role::User) else { return };
        e.chat.messages.truncate(q + 1);
        e.unsaved = true;
        self.turn = self.turn_for(id);
        self.ask(id);
    }

    fn save(&mut self, as_new: bool) {
        let Some(e) = self.current_entry() else { return };
        let target = match (&e.path, as_new) { (Some(p), false) => Some(p.clone()), _ => platform::pick_save(&file::suggested_name(&e.chat)) };
        let Some(path) = target else { return };
        let Some(e) = self.current_entry() else { return };
        match std::fs::write(&path, file::save(&e.chat)) {
            Ok(()) => { e.path = Some(path.clone()); e.unsaved = false; self.status = format!("Saved to {}.", short_path(&path)); }
            Err(err) => self.status = format!("Couldn't save {}: {err}", short_path(&path)),
        }
    }

    fn export_markdown(&mut self) {
        let Some(e) = self.current_entry() else { return };
        let name = file::suggested_name(&e.chat).replace(".vegavis", ".md");
        let text = file::markdown(&e.chat);
        let Some(path) = platform::pick_save(&name) else { return };
        self.status = match std::fs::write(&path, text) { Ok(()) => format!("Exported to {}.", short_path(&path)), Err(err) => format!("Couldn't export: {err}") };
    }

    pub fn open_path(&mut self, path: &str) {
        match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| file::load(&t)) {
            Ok(chat) => {
                let id = self.entries.iter().map(|e| e.id).max().unwrap_or(0).max(platform::now() * 1000) + 1;
                let touched = chat.messages.iter().map(|m| m.at).max().unwrap_or(0).max(chat.created);
                let mut chat = chat;
                if chat.tools.is_empty() { chat.tools = tools::default_set(); }
                let e = Entry { chat, id, path: Some(path.into()), unsaved: false, touched };
                e.keep();
                self.entries.insert(0, e);
                self.current = Some(id);
                self.turn = Turn::new();
            }
            Err(err) => self.status = format!("Couldn't open {}: {err}", short_path(path)),
        }
    }

    fn delete(&mut self, id: u64) {
        if let Some(i) = self.entries.iter().position(|e| e.id == id) {
            self.entries[i].forget();
            self.entries.remove(i);
            if self.current == Some(id) { self.current = None; }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let k = |m: Modifiers, key: Key| ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(m, key)));
        let cs = Modifiers::COMMAND | Modifiers::SHIFT;
        if k(cs, Key::S) { self.save(true); }
        if k(cs, Key::E) { self.export_markdown(); }
        if k(Modifiers::COMMAND, Key::S) { self.save(false); }
        if k(Modifiers::COMMAND, Key::N) { self.new_chat(); }
        if k(Modifiers::COMMAND, Key::O) { if let Some(p) = platform::pick_open() { self.open_path(&p); } }
        if k(Modifiers::COMMAND, Key::W) { self.current = None; }
        if k(Modifiers::COMMAND, Key::F) { self.focus_search = true; }
        if k(Modifiers::COMMAND, Key::Comma) { self.draft_settings = Some(self.settings.clone()); }
        if k(Modifiers::COMMAND, Key::R) { self.regenerate(); }
        if self.busy() && k(Modifiers::NONE, Key::Escape) { self.stop(); }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let time = ctx.input(|i| i.time);
        self.pump(time);
        self.shortcuts(&ctx);
        if self.live.is_some() || (self.models.is_empty() && self.models_state.starts_with("Connecting")) {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }
        let p = palette(&ctx);
        let v = ctx.global_style().visuals.clone();

        egui::Panel::left("chats").exact_size(260.0).resizable(false)
            .frame(egui::Frame::new().fill(v.panel_fill.gamma_multiply(0.92)).inner_margin(egui::Margin::symmetric(10, 12)))
            .show(ui, |ui| self.sidebar(ui, &p));
        egui::Panel::top("toolbar").exact_size(48.0)
            .frame(egui::Frame::new().fill(v.panel_fill).inner_margin(egui::Margin::symmetric(16, 8)).stroke(Stroke::new(1.0, p.rule)))
            .show(ui, |ui| self.toolbar(ui, &p));
        egui::Panel::bottom("composer").resizable(false)
            .frame(egui::Frame::new().fill(v.panel_fill).inner_margin(egui::Margin::symmetric(24, 12)))
            .show(ui, |ui| self.composer(ui, &p));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(v.window_fill).inner_margin(egui::Margin::symmetric(0, 0)))
            .show(ui, |ui| self.conversation(ui, &p));
        self.settings_window(&ctx);
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Vegavis").size(18.0).strong().color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(RichText::new("+  New Chat").size(13.0)).on_hover_text("New chat (Ctrl+N)").clicked() { self.new_chat(); }
            });
        });
        ui.add_space(10.0);
        let search = ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("\u{1F50D} Search chats").desired_width(f32::INFINITY));
        if self.focus_search { search.request_focus(); self.focus_search = false; }
        ui.add_space(8.0);
        let now = platform::now();
        let q = self.search.to_lowercase();
        let mut open = None;
        let mut delete = None;
        let mut last_group = String::new();
        egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(ui.available_height() - 40.0).show(ui, |ui| {
            ui.with_layout(Layout::top_down_justified(Align::Min), |ui| for e in &self.entries {
                let title = e.chat.display_title();
                if !q.is_empty() && !title.to_lowercase().contains(&q) && !e.chat.messages.iter().any(|m| m.content.to_lowercase().contains(&q)) { continue; }
                let group = platform::ago(e.touched, now);
                if group != last_group {
                    ui.add_space(6.0);
                    ui.label(RichText::new(&group).size(11.0).color(p.dim));
                    last_group = group;
                }
                let selected = self.current == Some(e.id);
                let label = format!("{}{}", title, if e.unsaved && e.path.is_some() { " \u{2022}" } else { "" });
                let r = ui.add(egui::Button::selectable(selected, RichText::new(label).size(13.5)).wrap_mode(egui::TextWrapMode::Truncate).min_size(Vec2::new(0.0, 28.0)));
                if r.clicked() { open = Some(e.id); }
                r.context_menu(|ui| {
                    if ui.button("Delete Chat").clicked() { delete = Some(e.id); ui.close(); }
                });
            });
        });
        if let Some(id) = open { self.current = Some(id); self.focus_composer = true; }
        if let Some(id) = delete { if self.live.as_ref().map(|l| l.chat) != Some(id) && self.waiting.as_ref().map(|w| w.chat) != Some(id) { self.delete(id); } }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.horizontal(|ui| {
                if ui.button("\u{2699}  Settings").on_hover_text("Settings (Ctrl+,)").clicked() { self.draft_settings = Some(self.settings.clone()); }
                let (dot, tip) = if self.models.is_empty() { (Color32::from_rgb(0xE5, 0x6B, 0x6F), if self.models_state.is_empty() { "Not connected".to_string() } else { self.models_state.clone() }) } else { (Color32::from_rgb(0x4A, 0xDE, 0x80), format!("{} ({})", self.server_label(), self.server)) };
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| { ui.label(RichText::new("\u{25CF}").color(dot)).on_hover_text(tip); });
            });
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let models: Vec<String> = self.models.iter().map(|m| m.id.clone()).collect();
        let models_state = self.models_state.clone();
        let mut refresh = false;
        let usage = self.last_usage;
        let Some(id) = self.current else {
            ui.centered_and_justified(|ui| { ui.label(RichText::new("Vegavis").size(15.0).color(p.dim)); });
            return;
        };
        let busy = self.busy();
        let Some(e) = self.entry(id) else { return };
        ui.horizontal_centered(|ui| {
            ui.label(RichText::new(e.chat.display_title()).size(15.0).strong().color(p.text));
            if let Some(path) = &e.path { ui.label(RichText::new(short_path(path)).size(11.5).color(p.dim)); }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("\u{21BB}").on_hover_text("Reload the server's models").clicked() { refresh = true; }
                let shown = if e.chat.model.is_empty() { models.first().cloned().unwrap_or_else(|| "Server default".into()) } else { e.chat.model.clone() };
                ui.add_enabled_ui(!busy, |ui| {
                    egui::ComboBox::from_id_salt("model").selected_text(RichText::new(shown).size(13.0)).width(240.0).show_ui(ui, |ui| {
                        if models.is_empty() { ui.label(if models_state.is_empty() { "No models".into() } else { models_state.clone() }); }
                        for m in &models { if ui.selectable_label(e.chat.model == *m, m).clicked() { e.chat.model = m.clone(); } }
                    });
                });
                if let Some((u, secs)) = usage {
                    ui.label(RichText::new(format!("{:.1} tok/s  \u{2022}  {} in / {} out", u.completion as f64 / secs, u.prompt, u.completion)).size(11.5).color(p.dim));
                }
            });
        });
        if refresh { self.refresh_models(); }
    }

    fn composer(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if !self.status.is_empty() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&self.status).size(12.5).color(Color32::from_rgb(0xF5, 0x9E, 0x0B)));
                if ui.small_button("\u{2715}").clicked() { self.status.clear(); }
            });
            ui.add_space(4.0);
        }
        let busy = self.busy();
        egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(14.0).stroke(Stroke::new(1.0, p.rule)).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let send_w = 84.0;
                // Enter sends; Shift+Enter makes a new line.
                let enter = ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift && !i.modifiers.ctrl);
                let edit = egui::TextEdit::multiline(&mut self.composer)
                    .hint_text("Ask Vegavis anything\u{2026}  (Enter sends, Shift+Enter for a new line)")
                    .desired_rows(2).desired_width(ui.available_width() - send_w).frame(egui::Frame::NONE)
                    .font(egui::FontId::proportional(self.settings.text_size))
                    .return_key(Some(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)));
                let r = ui.add(edit);
                if self.focus_composer { r.request_focus(); self.focus_composer = false; }
                let send_now = r.has_focus() && enter;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if busy {
                        if ui.add_sized([send_w - 8.0, 32.0], egui::Button::new(RichText::new("\u{25A0}  Stop").size(13.0))).on_hover_text("Stop (Esc)").clicked() { self.stop(); }
                    } else {
                        let can = !self.composer.trim().is_empty();
                        let b = egui::Button::new(RichText::new("Send  \u{2191}").size(13.0).color(Color32::WHITE)).fill(if can { p.accent } else { p.accent.gamma_multiply(0.4) });
                        if ui.add_enabled_ui(can, |ui| ui.add_sized([send_w - 8.0, 32.0], b)).inner.clicked() || (send_now && can) { self.send(); }
                    }
                });
            });
        });
        ui.add_space(2.0);
        ui.label(RichText::new("Vegavis can make mistakes. Anything that writes or opens programs asks you first.").size(11.0).color(p.dim));
    }

    fn conversation(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let size = self.settings.text_size;
        let Some(id) = self.current else { return self.welcome(ui, p) };
        let Some(idx) = self.entries.iter().position(|e| e.id == id) else { return self.welcome(ui, p) };
        if self.entries[idx].chat.messages.is_empty() && self.live.is_none() { return self.welcome(ui, p); }
        let mut approve: Option<(bool, bool)> = None;
        let mut edit_send: Option<(usize, String)> = None;
        let mut regenerate = false;
        let live_here = self.live.as_ref().filter(|l| l.chat == id).map(|l| (l.asm.message.clone(), l.first_token.is_none()));
        let waiting: Vec<Pending> = self.waiting.as_ref().filter(|w| w.chat == id).map(|w| w.calls.clone()).unwrap_or_default();
        let busy = self.busy();
        let editing = &mut self.editing;
        let chat = &self.entries[idx].chat;
        let column = 760.0f32;
        egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(self.stick_to_bottom).show(ui, |ui| {
            let w = ui.available_width();
            let pad = ((w - column) / 2.0).max(20.0);
            ui.add_space(20.0);
            ui.horizontal_top(|ui| {
              ui.add_space(pad);
              ui.vertical(|ui| {
                ui.set_max_width(column.min(w - 40.0));
                let last_user = chat.messages.iter().rposition(|m| m.role == Role::User);
                for (i, m) in chat.messages.iter().enumerate() {
                    match m.role {
                        Role::User => {
                            if let Some((at, text)) = editing.as_mut().filter(|(at, _)| *at == i) {
                                let at = *at;
                                ui.add(egui::TextEdit::multiline(text).desired_width(f32::INFINITY).desired_rows(3));
                                let (mut cancel, mut resend) = (false, false);
                                ui.horizontal(|ui| {
                                    cancel = ui.button("Cancel").clicked();
                                    resend = ui.button("Send").clicked();
                                });
                                if resend { edit_send = Some((at, text.clone())); }
                                if cancel { *editing = None; }
                            } else {
                                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                                    let r = egui::Frame::new().fill(p.accent.gamma_multiply(0.85)).corner_radius(16.0).inner_margin(egui::Margin::symmetric(14, 9)).show(ui, |ui| {
                                        ui.set_max_width(column * 0.75);
                                        ui.label(RichText::new(&m.content).size(size).color(Color32::WHITE));
                                    }).response;
                                    if !busy { r.context_menu(|ui| {
                                        if ui.button("Edit and Resend").clicked() { *editing = Some((i, m.content.clone())); ui.close(); }
                                        if ui.button("Copy").clicked() { ui.ctx().copy_text(m.content.clone()); ui.close(); } }); }
                                });
                            }
                            ui.add_space(14.0);
                        }
                        Role::Assistant => {
                            assistant(ui, m, chat, p, size, &[]);
                            let last = i + 1 == chat.messages.len() || chat.messages[i + 1..].iter().all(|n| n.role == Role::Tool);
                            if last && !busy && last_user.is_some_and(|u| u < i) && m.tool_calls.is_empty() {
                                ui.horizontal(|ui| {
                                    if ui.small_button("Copy").clicked() { ui.ctx().copy_text(m.content.clone()); }
                                    if ui.small_button("\u{21BB} Regenerate").on_hover_text("Ctrl+R").clicked() { regenerate = true; }
                                });
                            }
                            ui.add_space(14.0);
                        }
                        Role::Tool | Role::System => {}
                    }
                }
                if let Some((m, thinking)) = &live_here {
                    if m.content.is_empty() && m.reasoning.is_empty() && m.tool_calls.is_empty() {
                        ui.label(RichText::new(if *thinking { "\u{25CF} \u{25CF} \u{25CF}" } else { "" }).color(p.dim));
                    } else {
                        assistant(ui, m, chat, p, size, &[]);
                    }
                }
                if !waiting.is_empty() {
                    let first = &waiting[0];
                    if first.gate == Gate::Ask {
                        egui::Frame::new().fill(ui.visuals().faint_bg_color).corner_radius(12.0).stroke(Stroke::new(1.0, p.accent)).inner_margin(12.0).show(ui, |ui| {
                            ui.label(RichText::new("Vegavis wants to:").size(12.5).color(p.dim));
                            ui.label(RichText::new(tools::describe(&first.call.name, &first.call.arguments)).size(size).strong());
                            if let Ok(a) = tools::arguments(&first.call.arguments) {
                                let c = a.str_of("content");
                                if !c.is_empty() { ui.label(RichText::new(c.chars().take(600).collect::<String>()).monospace().size(size * 0.85).color(p.dim)); }
                            }
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if ui.button("Deny").clicked() { approve = Some((false, false)); }
                                if ui.button("Always Allow in This Chat").clicked() { approve = Some((true, true)); }
                                if ui.add(egui::Button::new(RichText::new("Allow").color(Color32::WHITE)).fill(p.accent)).clicked() { approve = Some((true, false)); }
                            });
                        });
                    }
                }
              });
            });
            ui.add_space(24.0);
        });
        if let Some((allow, always)) = approve { self.approve(allow, always); }
        if regenerate { self.regenerate(); }
        if let Some((at, text)) = edit_send {
            self.editing = None;
            if let Some(e) = self.entry(id) {
                e.chat.messages.truncate(at);
                e.unsaved = true;
            }
            self.composer = text;
            self.send();
        }
    }

    fn welcome(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let mut pick: Option<&str> = None;
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.22).max(20.0));
            mark(ui, 64.0);
            ui.add_space(6.0);
            ui.label(RichText::new("What can I help with?").size(26.0).strong().color(p.text));
            ui.add_space(6.0);
            let line = if self.models.is_empty() {
                if self.models_state.is_empty() { format!("Server: {}", self.server) } else { self.models_state.clone() }
            } else { format!("{} model{} ready, {}", self.models.len(), if self.models.len() == 1 { "" } else { "s" }, self.server_label()) };
            ui.label(RichText::new(line).size(13.0).color(p.dim));
            ui.add_space(22.0);
            const IDEAS: [(&str, &str); 4] = [
                ("Explain", "Explain how a single-address-space microkernel keeps programs apart."),
                ("Write", "Write a short, warm note inviting friends to dinner on Saturday."),
                ("Calculate", "What is 15% of 2,340, and what is that per month over 12 months?"),
                ("Plan", "Plan a three-day trip to Mexico City with food recommendations."),
            ];
            let w = 340.0;
            for row in IDEAS.chunks(2) {
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - 2.0 * w - ui.spacing().item_spacing.x) / 2.0).max(0.0));
                    for (head, text) in row {
                        let r = egui::Frame::new().fill(ui.visuals().faint_bg_color).corner_radius(12.0).stroke(Stroke::new(1.0, p.rule)).inner_margin(12.0).show(ui, |ui| {
                            ui.set_width(w - 24.0);
                            ui.vertical(|ui| {
                                ui.label(RichText::new(*head).size(13.5).strong().color(p.text));
                                ui.add(egui::Label::new(RichText::new(*text).size(12.5).color(p.dim)).wrap());
                            });
                        }).response.interact(egui::Sense::click());
                        if r.clicked() { pick = Some(text); }
                    }
                });
                ui.add_space(12.0);
            }
        });
        if let Some(t) = pick { self.composer = t.into(); self.send(); }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.draft_settings.take() else { return };
        let mut open = true;
        let mut done: Option<bool> = None;
        egui::Window::new("Settings").open(&mut open).collapsible(false).resizable(false).default_width(520.0).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            egui::Grid::new("settings").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                ui.label("Server");
                let bad = Endpoint::parse(&d.endpoint).is_none();
                ui.add(egui::TextEdit::singleline(&mut d.endpoint).desired_width(320.0).text_color_opt(bad.then_some(Color32::from_rgb(0xE5, 0x6B, 0x6F))));
                ui.end_row();
                ui.label("");
                ui.label(RichText::new("Zebra (zebra serve) listens on http://127.0.0.1:8080/v1. Any OpenAI-compatible server works: Ollama, llama.cpp, LM Studio, a Mac on the LAN.").size(11.5).weak());
                ui.end_row();
                ui.label("API key");
                ui.add(egui::TextEdit::singleline(&mut d.key).password(true).desired_width(320.0).hint_text("Only if the server needs one"));
                ui.end_row();
                ui.label("Default model");
                ui.add(egui::TextEdit::singleline(&mut d.model).desired_width(320.0).hint_text("The server's default"));
                ui.end_row();
                ui.label("Temperature");
                ui.add(egui::Slider::new(&mut d.temperature, 0.0..=2.0).step_by(0.05));
                ui.end_row();
                ui.label("Answer length");
                ui.add(egui::Slider::new(&mut d.max_tokens, 64..=32768).logarithmic(true).suffix(" tokens"));
                ui.end_row();
                ui.label("Text size");
                ui.add(egui::Slider::new(&mut d.text_size, 11.0..=22.0).step_by(0.5));
                ui.end_row();
                ui.label("Instructions");
                ui.add(egui::TextEdit::multiline(&mut d.system).desired_width(320.0).desired_rows(4));
                ui.end_row();
            });
            ui.add_space(8.0);
            ui.label(RichText::new("Server, model, temperature, length and instructions apply to new chats.").size(11.5).weak());
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("OK").clicked() { done = Some(true); }
                if ui.button("Cancel").clicked() { done = Some(false); }
            });
        });
        match (open, done) {
            (_, Some(true)) => {
                let reconnect = d.endpoint != self.settings.endpoint || d.key != self.settings.key;
                self.settings = d;
                if let Err(e) = self.settings.save() { self.status = format!("Couldn't keep the settings: {e}"); }
                if reconnect { self.refresh_models(); }
            }
            (false, _) | (_, Some(false)) => {}
            (true, None) => self.draft_settings = Some(d),
        }
    }
}

/// An assistant message: reasoning folded, the answer as Markdown, tool calls as cards
/// with their results.
fn assistant(ui: &mut egui::Ui, m: &Message, chat: &Chat, p: &Palette, size: f32, _extra: &[()]) {
    ui.horizontal_top(|ui| {
        avatar(ui, p);
        ui.vertical(|ui| {
            if !m.reasoning.trim().is_empty() {
                egui::CollapsingHeader::new(RichText::new("Thoughts").size(12.5).color(p.dim)).id_salt(("think", m.at, m.reasoning.len().min(8))).show(ui, |ui| {
                    ui.label(RichText::new(m.reasoning.trim()).size(size * 0.9).color(p.dim).italics());
                });
            }
            if !m.content.is_empty() { md::show(ui, &m.content, size, p); }
            for c in &m.tool_calls {
                let result = chat.messages.iter().find(|r| r.role == Role::Tool && r.tool_call_id == c.id && !c.id.is_empty());
                egui::Frame::new().fill(ui.visuals().faint_bg_color).corner_radius(10.0).stroke(Stroke::new(1.0, p.rule)).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let (mark, colour) = if result.is_some() { ("\u{25CF}", Color32::from_rgb(0x4A, 0xDE, 0x80)) } else { ("\u{25CF}", Color32::from_rgb(0xF5, 0x9E, 0x0B)) };
                    let mut head = egui::text::LayoutJob::default();
                    head.append(mark, 0.0, egui::TextFormat { color: colour, font_id: egui::FontId::proportional(10.0), ..Default::default() });
                    head.append(&format!("  {}", tools::describe(&c.name, &c.arguments)), 0.0, egui::TextFormat { color: p.text, font_id: egui::FontId::proportional(12.5), ..Default::default() });
                    egui::CollapsingHeader::new(head).id_salt(("tool", c.id.as_str())).show(ui, |ui| {
                        ui.label(RichText::new(&c.arguments).monospace().size(11.5).color(p.dim));
                        if let Some(r) = result { ui.separator(); ui.label(RichText::new(r.content.chars().take(4000).collect::<String>()).monospace().size(11.5)); }
                    });
                });
                ui.add_space(4.0);
            }
        });
    });
}

/// `rel` inside the tools' folder `root`, refusing any path through a symbolic link (one
/// could point outside it). `create`: the last parts may not exist yet.
fn confined(root: &str, rel: &str, create: bool) -> Result<String, String> {
    let rel = tools::safe_path(rel)?;
    let mut at = std::path::PathBuf::from(root);
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.file_type().is_symlink() => return Err(format!("{rel} goes through a link; file tools stay inside Vegavis's files folder.")),
            Ok(_) => {}
            Err(_) if create => break,
            Err(e) => return Err(format!("{rel}: {e}")),
        }
    }
    Ok(if rel.is_empty() { root.to_string() } else { format!("{root}/{rel}") })
}

/// Vegavis's mark beside each answer: the bird on a charcoal disc.
fn avatar(ui: &mut egui::Ui, _p: &Palette) { mark(ui, 24.0); }

/// The Vegavis mark, `side` points across. `scripts/brand/vegavis.py` writes the
/// pixels from the vector mark; the larger copy serves anything over 24 points.
fn mark(ui: &mut egui::Ui, side: f32) {
    static SMALL: &[u8; 48 * 48 * 4] = include_bytes!("../assets/avatar-48.rgba");
    static LARGE: &[u8; 128 * 128 * 4] = include_bytes!("../assets/avatar-128.rgba");
    let (n, pixels): (usize, &[u8]) = if side <= 24.0 { (48, SMALL) } else { (128, LARGE) };
    let id = egui::Id::unique(("vegavis-mark", n));
    let tex = ui.ctx().data_mut(|d| d.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let t = ui.ctx().load_texture(format!("vegavis-mark-{n}"), egui::ColorImage::from_rgba_unmultiplied([n, n], pixels), egui::TextureOptions::LINEAR);
        ui.ctx().data_mut(|d| d.insert_temp(id, t.clone()));
        t
    });
    let (r, _) = ui.allocate_exact_size(Vec2::splat(side), egui::Sense::hover());
    ui.painter().image(tex.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
}

fn short_path(p: &str) -> String {
    let p = p.trim_start_matches('@');
    let parts: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() <= 2 { parts.join("/") } else { format!("\u{2026}/{}", parts[parts.len() - 2..].join("/")) }
}
