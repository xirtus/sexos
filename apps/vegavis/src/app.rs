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
//! | Ctrl+Shift+M | models (download from Hugging Face) |
//! | Ctrl+Shift+K | Soma: the bundle, its crafts and history |
//! | Enter / Shift+Enter | send / new line |
//! | Esc | stop the answer |
//! | Ctrl+R | regenerate the last answer |
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use egui::{Align, Color32, Key, KeyboardShortcut, Layout, Modifiers, RichText, Stroke, Vec2};
use vegavis_core::agent::{Gate, Next, Pending, Turn};
use vegavis_core::chat::{Chat, Message, Role};
use vegavis_core::http::Endpoint;
use vegavis_core::openai::{Assembler, ModelInfo, Usage};
use vegavis_core::provider::{self, Kind};
use vegavis_core::checkpoint::Checkpoints;
use vegavis_core::mcp::McpTool;
use vegavis_core::edit::{self, Change};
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
    /// When the question went out (`time`), for the wait counter; 0 until the next frame.
    sent: f64,
    /// The model runs on this computer's processor: answers start slowly.
    local_cpu: bool,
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
    /// Each chat's file changes, by question, so they can be rolled back.
    checkpoints: std::collections::HashMap<u64, Checkpoints>,
    waiting: Option<Waiting>,
    next_job: u64,
    pub models: Vec<ModelInfo>,
    models_state: String,
    /// The server in use: Zebra on this computer when it answers, else the settings'
    /// address, else one found nearby (`platform::nearby_servers`).
    pub server: String,
    /// Addresses still to try before saying no server answered.
    fallbacks: Vec<String>,
    /// Servers tried since the last look, with why each didn't answer (shown when none did).
    tried: Vec<String>,
    /// When to look for a server again while none answers (seconds of `time`; 0 = not waiting).
    retry_at: f64,
    /// The address the person types on the welcome screen when no server answers.
    server_draft: String,
    /// The id of the model list asked last; replies to older asks are ignored.
    models_job: u64,
    /// Each provider's models and state, by its index in the settings.
    provider_models: Vec<Vec<ModelInfo>>,
    provider_state: Vec<String>,
    /// The provider and model picked last: new chats start with them.
    last_pick: Option<(String, String)>,
    /// Tool servers' tools, with the index of their server in the settings.
    mcp_tools: Vec<(usize, McpTool)>,
    /// The server whose Zebra already read Vegavis's instructions (`warm_up`).
    warmed: String,
    /// Each tool server's state, by index: "Connecting...", "notes 1.2: 4 tools", an error.
    mcp_state: Vec<String>,
    /// A tool call running off the window's thread (a tool server's): chat and call id.
    /// Tool calls running off the window's thread (tool servers, web, helpers): chat and call id.
    tool_running: Vec<(u64, String)>,
    /// Stops running helpers when the person presses Stop.
    helpers_cancel: Arc<AtomicBool>,
    status: String,
    last_usage: Option<(Usage, f64)>,
    stick_to_bottom: bool,
    editing: Option<(usize, String)>,
    /// Standing goals that run on a schedule, each in its own chat.
    pub routines: Vec<vegavis_core::routine::Routine>,
    /// Secrets being edited in Settings.
    draft_secrets: Option<Vec<vegavis_core::vault::Secret>>,
    /// A soul or memory file open for editing: its name and text.
    soul_editor: Option<(&'static str, String)>,
    /// The Models window (Hugging Face search and downloads).
    pub hub: crate::hub::Hub,
    /// The Soma window: a verified bundle and the crafts each chat uses.
    pub soma: crate::soma::Soma,
    /// Saved starting points for new chats.
    pub personas: Vec<vegavis_core::persona::Persona>,
    draft_personas: Option<Vec<vegavis_core::persona::Persona>>,
    /// Model servers Lugosi found on the fleet, or what went wrong.
    fleet: Result<Vec<vegavis_core::lugosi::ModelServer>, String>,
    /// Pairing with Kaleidoscope: what is happening, or empty.
    pairing: String,
    /// Voice: the microphone while recording, the answer being read aloud, what is
    /// happening ("Listening... 4 s", "Writing it out..."), and the chat whose question
    /// was spoken (its answer is read aloud).
    mic: Option<platform::Mic>,
    speaker: Option<platform::Speaker>,
    voice_state: String,
    spoken: Option<u64>,
    /// OS-wide Markdown AI skills registry (built-in starters + `skills/*.md`).
    pub skill_registry: crate::skills::SkillRegistry,
    /// Active Collar capability grants used by `ModelRouter` to gate skills and remote models.
    pub collar_grant: crate::skills::CollarGrant,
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
        let mut skill_registry = crate::skills::SkillRegistry::with_starters();
        skill_registry.load_dir(std::path::Path::new("skills"));
        let collar_grant = if network {
            crate::skills::CollarGrant::with_network()
        } else {
            crate::skills::CollarGrant::local_default()
        };
        let mut app = App {
            settings, draft_settings: None, entries, current, composer: String::new(), search: String::new(),
            focus_search: false, focus_composer: true, worker: if network { Some(Worker::start()) } else { None },
            live: None, turn: Turn::new(), always: Default::default(), checkpoints: Default::default(), waiting: None, next_job: 1, models: Vec::new(), models_state: String::new(),
            server: String::new(), fallbacks: Vec::new(), tried: Vec::new(), retry_at: 0.0, server_draft: String::new(), models_job: 0,
            provider_models: Vec::new(), provider_state: Vec::new(), last_pick: None,
            mcp_tools: Vec::new(), warmed: String::new(), mcp_state: Vec::new(), tool_running: Vec::new(), helpers_cancel: Arc::new(AtomicBool::new(false)),
            status: String::new(), last_usage: None, stick_to_bottom: true, editing: None, soul_editor: None, routines: store::routines(), draft_secrets: None, hub: Default::default(), soma: Default::default(), personas: store::personas(), draft_personas: None, fleet: Ok(Vec::new()), pairing: String::new(), mic: None, speaker: None, voice_state: String::new(), spoken: None,
            skill_registry, collar_grant,
        };
        app.refresh_models();
        app.refresh_providers();
        app.refresh_mcp();
        app
    }

    /// Connects to every enabled tool server again and lists its tools.
    pub fn refresh_mcp(&mut self) {
        self.mcp_tools.clear();
        self.mcp_state = vec![String::new(); self.settings.mcp.len()];
        let Some(w) = &self.worker else { return };
        for (i, s) in self.settings.mcp.iter().enumerate() {
            if !s.enabled { self.mcp_state[i] = "Off".into(); continue; }
            if s.name == store::KALEIDOSCOPE && s.key.is_empty() { self.mcp_state[i] = "Not paired yet".into(); continue; }
            let Some(endpoint) = Endpoint::parse(&s.url) else { self.mcp_state[i] = "The address isn't valid.".into(); continue };
            self.mcp_state[i] = "Connecting\u{2026}".into();
            let name = if s.name.trim().is_empty() { format!("server{}", i + 1) } else { s.name.trim().to_string() };
            w.send(Job::McpList { server: i, name, endpoint, key: mcp_key(s), lugosi: s.lugosi });
        }
    }

    /// The tool server behind a model-facing tool name, and the tool's name there.
    fn mcp_target(&self, tool: &str) -> Option<(usize, String)> {
        self.mcp_tools.iter().find(|(_, t)| t.tool.name == tool).map(|(i, t)| (*i, t.original.clone()))
    }

    /// Sends a tool server's call off the window's thread; its result comes back in `pump`.
    fn dispatch_mcp(&mut self, chat: u64, call_id: &str, tool: &str, arguments: &str) -> bool {
        // The web tools reach the network, so they run off the window's thread too.
        if matches!(tool, "web_search" | "web_fetch") {
            let Some(w) = &self.worker else { return false };
            let a = tools::arguments(arguments).unwrap_or(vegavis_core::json::Value::Null);
            let arg = if tool == "web_search" { a.str_of("query") } else { a.str_of("url") };
            if arg.trim().is_empty() { return false; }
            w.send(Job::Web { search: tool == "web_search", arg: arg.into(), call: call_id.into() });
            self.tool_running.push((chat, call_id.into()));
            return true;
        }
        if tool == "delegate" {
            let Some(e) = self.entries.iter().find(|e| e.id == chat) else { return false };
            let Ok((endpoint, key, kind)) = self.target(&e.chat) else { return false };
            let a = tools::arguments(arguments).unwrap_or(vegavis_core::json::Value::Null);
            let mut c = Chat::new();
            c.provider = e.chat.provider.clone();
            c.model = e.chat.model.clone();
            if c.model.is_empty() {
                if let Some(m) = self.settings.providers.iter().position(|p| p.name == c.provider).and_then(|i| self.provider_models.get(i)).and_then(|m| m.first()) { c.model = m.id.clone(); }
            }
            c.sampling = e.chat.sampling.clone();
            if let Some(p) = self.personas.iter().find(|p| p.name.eq_ignore_ascii_case(a.str_of("persona").trim())) { p.apply(&mut c); }
            c.system = format!("{}\n\nYou are a helper of {}, working on one task another assistant handed you. Use your tools (web_search, web_fetch, calculate) as much as the task needs, then answer with your findings only: facts, numbers and the addresses of your sources, briefly. You can't ask questions; if something is unclear, say what you assumed.", c.system, store::soul().name());
            c.messages.push(Message::new(Role::User, a.str_of("task")));
            let Some(w) = &self.worker else { return false };
            if self.tool_running.is_empty() { self.helpers_cancel = Arc::new(AtomicBool::new(false)); }
            w.send(Job::SubAgent { endpoint, key, kind, chat: c, call: call_id.into(), cancel: self.helpers_cancel.clone() });
            self.tool_running.push((chat, call_id.into()));
            return true;
        }
        if tool == "http_request" {
            let Some(w) = &self.worker else { return false };
            let a = tools::arguments(arguments).unwrap_or(vegavis_core::json::Value::Null);
            let headers = match a.get("headers") {
                Some(vegavis_core::json::Value::Object(o)) => o.iter().map(|(k, v)| (k.clone(), v.as_str().map(String::from).unwrap_or_else(|| v.to_json()))).collect(),
                _ => Vec::new(),
            };
            w.send(Job::Http { method: a.str_of("method").into(), url: a.str_of("url").into(), headers, body: a.str_of("body").into(), secrets: store::secrets(), call: call_id.into() });
            self.tool_running.push((chat, call_id.into()));
            return true;
        }
        let Some((i, original)) = self.mcp_target(tool) else { return false };
        let Some(s) = self.settings.mcp.get(i) else { return false };
        let (Some(endpoint), Some(w)) = (Endpoint::parse(&s.url), &self.worker) else { return false };
        let name = if s.name.trim().is_empty() { format!("server{}", i + 1) } else { s.name.trim().to_string() };
        w.send(Job::McpCall { name, endpoint, key: mcp_key(s), original, arguments: arguments.into(), call: call_id.into(), lugosi: s.lugosi });
        self.tool_running.push((chat, call_id.into()));
        true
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

    /// Asks every enabled provider for its models.
    pub fn refresh_providers(&mut self) {
        let n = self.settings.providers.len();
        self.provider_models = vec![Vec::new(); n];
        self.provider_state = vec![String::new(); n];
        for (i, p) in self.settings.providers.iter().enumerate() {
            if !p.enabled { self.provider_state[i] = "Off".into(); continue; }
            let Some(endpoint) = Endpoint::parse(&p.url) else { self.provider_state[i] = "The address isn't valid.".into(); continue };
            let Some(w) = &self.worker else { continue };
            self.provider_state[i] = "Connecting\u{2026}".into();
            w.send(Job::ProviderModels { index: i, endpoint, key: p.key.clone(), kind: p.kind });
        }
    }

    /// Where chat `chat`'s answers come from: its provider, or the server found by itself.
    fn target(&self, chat: &Chat) -> Result<(Endpoint, String, Kind), String> {
        if chat.provider.is_empty() {
            let e = self.endpoint().ok_or_else(|| String::from("The server address in Settings isn't valid."))?;
            return Ok((e, self.settings.key.clone(), Kind::OpenAi));
        }
        let p = self.settings.providers.iter().find(|p| p.name == chat.provider)
            .ok_or_else(|| format!("This chat uses {}, which isn't in Settings any more. Pick another model.", chat.provider))?;
        if !p.enabled { return Err(format!("{} is turned off in Settings.", p.name)); }
        let e = Endpoint::parse(&p.url).ok_or_else(|| format!("The address of {} isn't valid.", p.name))?;
        Ok((e, p.key.clone(), p.kind))
    }

    /// Finds a server and asks it for its models, in this order: Zebra on this
    /// computer (the fastest and most private), the server in the settings, then the
    /// computers Vegavis knows nearby (the Tether's Mac), so Zebra on the Mac answers
    /// without any setup. The first that answers is used; the settings stay as they are.
    pub fn refresh_models(&mut self) {
        let mut order = vec![store::DEFAULT_ENDPOINT.to_string(), self.settings.endpoint.clone()];
        order.extend(platform::nearby_servers());
        let mut seen = Vec::new();
        order.retain(|u| { let fresh = !seen.contains(u); seen.push(u.clone()); fresh });
        platform::log(&format!("[vegavis.servers] {}", order.join(" ")));
        self.server = order.remove(0);
        self.fallbacks = order;
        self.tried.clear();
        self.retry_at = 0.0;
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
        let id = self.add_chat();
        self.current = Some(id);
        self.turn = Turn::new();
        self.focus_composer = true;
        id
    }

    /// The voice provider's address for `path` (`/audio/transcriptions`) and its key, or
    /// what is missing.
    fn voice_target(&self, path: &str, model: &str) -> Result<(String, String), String> {
        let p = self.settings.providers.iter().find(|p| p.name == self.settings.voice_provider && p.enabled)
            .ok_or_else(|| String::from("Choose a voice provider in Settings > Voice."))?;
        if model.trim().is_empty() { return Err("Enter the speech model in Settings > Voice.".into()); }
        Ok((format!("{}{path}", p.url.trim_end_matches('/')), p.key.clone()))
    }

    /// Starts or stops listening; stopping sends the recording to be written out.
    pub fn talk(&mut self) {
        if let Some(mut m) = self.mic.take() {
            m.take();
            if m.frames.len() < 48_000 / 3 { self.voice_state = "That was too short to hear.".into(); return; }
            let wav = vegavis_core::voice::wav(&vegavis_core::voice::to_speech(&m.frames), vegavis_core::voice::SPEECH_HZ);
            match (self.voice_target("/audio/transcriptions", &self.settings.stt_model.clone()), &self.worker) {
                (Ok((url, key)), Some(w)) => {
                    w.send(Job::Transcribe { url, key, wav, model: self.settings.stt_model.clone(), language: self.settings.voice_language.clone() });
                    self.voice_state = "Writing it out\u{2026}".into();
                }
                (Err(e), _) => self.voice_state = e,
                (_, None) => self.voice_state = "This window has no network.".into(),
            }
            return;
        }
        if let Err(e) = self.voice_target("/audio/transcriptions", &self.settings.stt_model.clone()) { self.voice_state = e; return; }
        if let Some(s) = self.speaker.as_mut() { s.stop(); }
        self.speaker = None;
        match platform::Mic::open() {
            Ok(m) => { self.mic = Some(m); self.voice_state = "Listening\u{2026}".into(); }
            Err(e) => self.voice_state = e,
        }
    }

    /// Reads chat `id`'s last answer aloud.
    fn speak_answer(&mut self, id: u64) {
        if self.settings.tts_model.trim().is_empty() { return; }
        let Some(text) = self.entries.iter().find(|e| e.id == id).and_then(|e| e.chat.messages.iter().rev().find(|m| m.role == Role::Assistant && !m.content.trim().is_empty())).map(|m| vegavis_core::voice::speakable(&m.content, 600)) else { return };
        if text.is_empty() { return; }
        match (self.voice_target("/audio/speech", &self.settings.tts_model.clone()), &self.worker) {
            (Ok((url, key)), Some(w)) => { w.send(Job::Speak { url, key, text, model: self.settings.tts_model.clone(), voice: self.settings.voice.clone() }); self.voice_state = "Speaking\u{2026}".into(); }
            (Err(e), _) => self.voice_state = e,
            _ => {}
        }
    }

    /// A new chat that starts as persona `i`.
    pub fn new_chat_as(&mut self, i: usize) {
        let Some(p) = self.personas.get(i).cloned() else { return };
        let id = self.add_chat();
        if let Some(e) = self.entry(id) { p.apply(&mut e.chat); }
        self.current = Some(id);
        self.turn = Turn::new();
        self.focus_composer = true;
    }

    /// A new chat with `id`'s messages up to `index`, to try another way from there;
    /// `draft` goes into the composer (a question to ask differently).
    fn branch(&mut self, id: u64, index: Option<usize>, draft: Option<String>) {
        let Some(src) = self.entries.iter().find(|e| e.id == id) else { return };
        let mut chat = match index { Some(i) => src.chat.fork(i), None => { let mut c = src.chat.fork(0); c.messages.clear(); c } };
        let now = platform::now();
        chat.created = now;
        let new_id = self.entries.iter().map(|e| e.id).max().unwrap_or(0).max(now * 1000) + 1;
        let e = Entry { chat, id: new_id, path: None, unsaved: false, touched: now };
        e.keep();
        self.entries.insert(0, e);
        self.current = Some(new_id);
        self.turn = Turn::new();
        if let Some(d) = draft { self.composer = d; }
        self.focus_composer = true;
    }

    /// A new chat with the settings' defaults at the top of the sidebar; its id.
    fn add_chat(&mut self) -> u64 {
        let now = platform::now();
        let id = self.entries.iter().map(|e| e.id).max().unwrap_or(0).max(now * 1000) + 1;
        let mut chat = Chat::new();
        chat.created = now;
        chat.model = self.settings.model.clone();
        if let Some((p, m)) = &self.last_pick { chat.provider = p.clone(); chat.model = m.clone(); }
        chat.system = self.settings.system.clone();
        chat.sampling.temperature = Some(self.settings.temperature);
        chat.sampling.max_tokens = Some(self.settings.max_tokens);
        chat.tools = tools::default_set();
        self.entries.insert(0, Entry { chat, id, path: None, unsaved: false, touched: now });
        id
    }

    fn offset(&self) -> i32 { self.settings.utc_offset.unwrap_or(0) }

    /// Starts the first routine that is due, when nothing else is running.
    fn run_due_routines(&mut self) {
        if self.busy() || self.worker.is_none() { return; }
        let now = platform::now();
        let offset = self.offset();
        let Some(i) = self.routines.iter().position(|r| r.due(now, offset)) else { return };
        self.run_routine(i);
    }

    /// One run of routine `i`, in its chat (made the first time).
    fn run_routine(&mut self, i: usize) {
        let now = platform::now();
        let chat = self.routines[i].chat;
        let chat = if chat != 0 && self.entries.iter().any(|e| e.id == chat) { chat } else {
            let id = self.add_chat();
            if let Some(e) = self.entry(id) { e.chat.title = format!("Routine: {}", e.chat.title); }
            self.routines[i].chat = id;
            id
        };
        let title = self.routines[i].title.clone();
        if let Some(e) = self.entry(chat) { e.chat.title = format!("Routine: {title}"); }
        let local = now as i64 + i64::from(self.offset()) * 60;
        let when = platform::time_text(local.max(0) as u64);
        let when = if self.settings.utc_offset.is_some() { when.replace(" UTC", "") } else { when };
        let text = self.routines[i].prompt(&when);
        self.routines[i].last = now;
        self.routines[i].runs += 1;
        store::save_routines(&self.routines);
        platform::log(&format!("[vegavis.routine] {title} run {}", self.routines[i].runs));
        let Some(e) = self.entry(chat) else { return };
        let mut m = Message::new(Role::User, &text);
        m.at = now;
        e.chat.messages.push(m);
        e.touched = now;
        self.checkpoints.entry(chat).or_default().begin(&format!("Routine {title}"), now);
        self.turn = self.turn_for(chat);
        self.ask(chat);
    }

    /// A fresh tool loop for chat `id`, keeping what the person always allowed there.
    fn turn_for(&self, id: u64) -> Turn {
        Turn { rounds: 0, always: self.always.get(&id).cloned().unwrap_or_default(), extra: self.mcp_tools.iter().map(|(_, t)| t.tool.clone()).collect() }
    }

    fn busy(&self) -> bool { self.live.is_some() || self.waiting.is_some() || !self.tool_running.is_empty() }
    #[cfg_attr(target_os = "hermit", allow(dead_code))]
    pub fn is_busy(&self) -> bool { self.busy() }
    /// Listening, writing out, or about to speak (for the live test).
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_voice_busy(&self) -> bool { self.mic.is_some() || self.speaker.is_some() || self.voice_state.ends_with('\u{2026}') }
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_voice_state(&self) -> String { self.voice_state.clone() }
    /// Live test: pairs with Kaleidoscope as the Settings button does; whether it is still asking.
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_pair(&mut self, start: bool) -> bool {
        if start { if let Some(w) = &self.worker { w.send(Job::Pair); self.pairing = "Asking\u{2026}".into(); } }
        self.pairing.ends_with('\u{2026}')
    }
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_pairing(&self) -> &str { &self.pairing }

    /// Builds a [`crate::skills::ModelRouter`] reflecting the current Zebra server and providers.
    pub fn model_router(&self) -> crate::skills::ModelRouter {
        let endpoint = if self.server.is_empty() {
            self.settings.endpoint.clone()
        } else {
            self.server.clone()
        };
        let local_model = if !self.settings.model.is_empty() {
            self.settings.model.clone()
        } else {
            self.models.first().map(|m| m.id.clone()).unwrap_or_default()
        };
        // Only a server that answered discovery with models counts; `server` is set before trying.
        let local_available = !self.models.is_empty();
        crate::skills::ModelRouter::new(
            endpoint,
            local_model,
            local_available,
            self.settings.providers.clone(),
        )
    }

    /// Autocomplete hints for registered Markdown skills matching the composer prefix.
    #[allow(dead_code)]
    pub fn skill_autocomplete(&self, composer: &str) -> Vec<&crate::skills::MarkdownSkill> {
        self.skill_registry.autocomplete(composer)
    }

    /// Sends the composer's text as the next question.
    pub fn send(&mut self) {
        let text = self.composer.trim().to_string();
        if text.is_empty() || self.busy() { return; }
        let id = match self.current { Some(id) => id, None => self.new_chat() };
        self.composer.clear();
        let prompt_text = if let Some(cmd) = parse_slash_command(&text) {
            let exported_md = self.entry(id).map(|e| export_chat_markdown(&e.chat));
            match dispatch_slash_command(&cmd, exported_md.as_deref()) {
                SlashAction::ClearChat => {
                    if let Some(e) = self.entry(id) {
                        e.chat.messages.clear();
                        e.unsaved = true;
                        e.touched = platform::now();
                        e.keep();
                    }
                    self.status = "Cleared conversation history.".into();
                    return;
                }
                SlashAction::ExportMarkdown { filename, markdown } => {
                    match std::fs::write(&filename, &markdown) {
                        Ok(()) => self.status = format!("Exported chat to {filename} ({} bytes).", markdown.len()),
                        Err(err) => self.status = format!("Couldn't export to {filename}: {err}"),
                    }
                    return;
                }
                SlashAction::Prompt(expanded) => expanded,
            }
        } else if let Some((skill, args)) = self.skill_registry.match_invocation(&text) {
            let skill = skill.clone();
            let args = args.to_string();
            let router = self.model_router();
            let decision = router.route(&skill, &self.collar_grant);
            match decision {
                crate::skills::RouteDecision::Denied { reason, .. } => {
                    self.status = reason;
                    return;
                }
                crate::skills::RouteDecision::LocalZebra { model, reason, .. } => {
                    if let Some(e) = self.entry(id) {
                        e.chat.provider.clear();
                        if !model.is_empty() && model != "zebra-local" {
                            e.chat.model = model;
                        }
                    }
                    self.status = reason;
                }
                crate::skills::RouteDecision::RemoteProvider { provider_name, model, reason, .. } => {
                    if let Some(e) = self.entry(id) {
                        e.chat.provider = provider_name;
                        e.chat.model = model;
                    }
                    self.status = reason;
                }
            }
            let cwd = self
                .entry(id)
                .map(|e| e.chat.project.clone())
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| ".".into());
            skill.render_prompt(&args, &cwd, "")
        } else {
            text
        };
        let e = self.entry(id).unwrap();
        let mut m = Message::new(Role::User, &prompt_text);
        m.at = platform::now();
        e.chat.messages.push(m);
        self.checkpoints.entry(id).or_default().begin(&prompt_text, platform::now());
        let e = self.entry(id).unwrap();
        e.unsaved = true;
        e.touched = platform::now();
        self.turn = self.turn_for(id);
        self.stick_to_bottom = true;
        self.ask(id);
    }

    /// The request for `chat` as it stands: its system prompt with the soul, skills and
    /// tools, and its messages.
    fn request_body(&self, chat: &Chat, kind: Kind) -> Result<String, String> {
        let provider_index = self.settings.providers.iter().position(|p| p.name == chat.provider);
        let skills = store::skills(&chat.project);
        let extra: Vec<tools::Tool> = self.mcp_tools.iter().map(|(_, t)| t.tool.clone()).collect();
        let mut c = chat.clone();
        // Who Vegavis is and what it remembers (SOUL.md and the rest).
        let soul = store::soul();
        let me = soul.name();
        if me != "Vegavis" { c.system = c.system.replace("You are Vegavis,", &format!("You are {me},")); }
        c.system.push_str(&soul.prompt());
        c.system.push_str(&vegavis_core::skills::index(&skills));
        // `@name` in the question loads those skills at once.
        if let Some(q) = c.messages.iter().rev().find(|m| m.role == Role::User) {
            for k in vegavis_core::skills::mentioned(&skills, &q.content) { c.system.push_str(&format!("\n\nThe person asked for the skill {}:\n{}", k.name, k.body)); }
        }
        // Working in a project: say where, and how to change files safely.
        if !c.project.is_empty() { c.system.push_str(&format!("\n\nYou are working in the project folder {}. File tool paths are relative to it. Look before you change anything: list_folder and search_files to find code, read_file before edit_file. Prefer edit_file with a small exact old_text over rewriting whole files. Every change is shown to the person as a diff, and they can roll an answer's changes back.", short_path(&c.project))); }
        // Anthropic-style servers have no default model: take the provider's first.
        if c.model.is_empty() {
            if let Some(m) = provider_index.and_then(|i| self.provider_models.get(i)).and_then(|m| m.first()) { c.model = m.id.clone(); }
        }
        if kind == Kind::Anthropic && c.model.is_empty() { return Err(format!("{} hasn't listed its models yet. Pick one, or check its key in Settings.", c.provider)); }
        // Zebra reads every tool description before it can say a word, and full
        // schemas for all of them are about 2,400 tokens: minutes on a laptop's
        // processor. It gets the everyday tools in full and a one-line index of the
        // rest, reached through use_tool. The start of the request stays the same
        // from one question to the next, so Zebra reads it once and keeps it.
        let names = chat_tools(&c);
        if chat.provider.is_empty() {
            let project = !c.project.is_empty();
            c.system.push_str(&tools::index(&names, &extra, project));
            let mut specs: Vec<_> = tools::specs_for(&names).into_iter().filter(|t| tools::core(project).contains(&t.name)).collect();
            specs.push(tools::USE_TOOL);
            Ok(provider::chat_body(kind, &c, &specs, &[], true))
        } else {
            Ok(provider::chat_body(kind, &c, &tools::specs_for(&names), &extra, true))
        }
    }

    /// Has Zebra on this computer read the start of every request (Vegavis's
    /// instructions and tools) while the person is still typing: it keeps what it read,
    /// so the first question's answer starts as quickly as the later ones. Once per server.
    fn warm_up(&mut self) {
        let Some(endpoint) = self.endpoint() else { return };
        if !platform::models_on_cpu() || !is_this_computer(&endpoint.host) || self.live.is_some() || self.warmed == self.server { return; }
        let mut chat = Chat::new();
        chat.model = if self.settings.model.is_empty() { self.models.first().map(|m| m.id.clone()).unwrap_or_default() } else { self.settings.model.clone() };
        chat.system = self.settings.system.clone();
        chat.tools = tools::default_set();
        chat.sampling.max_tokens = Some(1);
        chat.messages.push(Message::new(Role::User, "Hi"));
        let Ok(body) = self.request_body(&chat, Kind::OpenAi) else { return };
        let Some(w) = &self.worker else { return };
        // Its reply has no Live to land in, so it is dropped.
        let id = self.next_job;
        self.next_job += 1;
        w.send(Job::Chat { endpoint, key: self.settings.key.clone(), kind: Kind::OpenAi, body, cancel: Arc::new(AtomicBool::new(false)), id });
        self.warmed = self.server.clone();
        platform::log(&format!("[vegavis.warm] {}", self.server));
    }

    /// Sends the chat as it stands and starts taking the answer.
    fn ask(&mut self, id: u64) {
        let Some(e) = self.entries.iter().find(|e| e.id == id) else { return };
        let (endpoint, key, kind) = match self.target(&e.chat) { Ok(t) => t, Err(err) => { self.status = err; return } };
        let local_cpu = platform::models_on_cpu() && e.chat.provider.is_empty() && is_this_computer(&endpoint.host);
        let body = match self.request_body(&e.chat, kind) { Ok(b) => b, Err(err) => { self.status = err; return } };
        platform::log(&format!("[vegavis.ask] provider={} kind={} model={} bytes={} local_cpu={local_cpu}", if e.chat.provider.is_empty() { "found" } else { &e.chat.provider }, kind.name(), e.chat.model, body.len()));
        let cancel = Arc::new(AtomicBool::new(false));
        let job = self.next_job;
        self.next_job += 1;
        self.status.clear();
        match &self.worker {
            Some(w) => w.send(Job::Chat { endpoint, key, kind, body, cancel: cancel.clone(), id: job }),
            None => { self.status = "This window has no network.".into(); return; }
        }
        self.live = Some(Live { id: job, chat: id, asm: Assembler::new(), cancel, started: 0.0, first_token: None, sent: 0.0, local_cpu });
    }

    /// Esc or Stop: the answer ends now with what has arrived, even if the server is
    /// stalled mid-read (its thread finishes on its own and is ignored).
    pub fn stop(&mut self) {
        self.helpers_cancel.store(true, Ordering::Relaxed);
        let now = platform::now();
        for (chat, call) in std::mem::take(&mut self.tool_running) {
            if let Some(e) = self.entry(chat) { Turn::result(&mut e.chat, &call, "Not finished: the person stopped the answer.", now); e.keep(); }
        }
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
                Reply::HubRepos(r) => match r {
                    Ok(list) => { self.hub.repos_state = if list.is_empty() { "No GGUF models found.".into() } else { String::new() }; self.hub.repos = list; }
                    Err(e) => self.hub.repos_state = e,
                },
                Reply::HubFiles(repo, r) => if repo == self.hub.repo {
                    match r {
                        Ok(list) => { self.hub.files_state = if list.is_empty() { "No GGUF files in this repository.".into() } else { String::new() }; self.hub.files = list; }
                        Err(e) => self.hub.files_state = e,
                    }
                },
                Reply::Progress(done, total) => if let Some(d) = self.hub.download.as_mut() { d.done = done; d.total = total; },
                Reply::Downloaded(r) => {
                    let d = self.hub.download.take();
                    self.hub.note = match r {
                        Ok(name) => format!("Downloaded {name}. Press Use with Zebra to run it."),
                        Err(e) if e == "Download stopped." => "Stopped. Download again to carry on where it stopped.".into(),
                        Err(e) => format!("{}: {e}", d.map(|d| d.path).unwrap_or_default()),
                    };
                }
                Reply::Transcript(r) => match r {
                    Ok(text) if text.is_empty() => self.voice_state = "Vegavis heard nothing. Try again closer to the microphone.".into(),
                    Ok(text) => {
                        self.voice_state.clear();
                        if !self.composer.trim().is_empty() { self.composer.push(' '); }
                        self.composer.push_str(&text);
                        if self.settings.voice_send && !self.busy() {
                            self.spoken = self.current;
                            self.send();
                            if self.spoken.is_none() { self.spoken = self.current; }
                        } else { self.focus_composer = true; }
                    }
                    Err(e) => self.voice_state = e,
                },
                Reply::Speech(r) => match r {
                    Ok((frames, hz)) => { self.voice_state.clear(); self.speaker = platform::Speaker::play(frames, hz); }
                    Err(e) => self.voice_state = e,
                },
                Reply::Paired(r) => match r {
                    Ok(token) => {
                        self.pairing = "Paired. Vegavis can use the Kaleidoscope window you share.".into();
                        if let Some(d) = self.draft_settings.as_mut() { for m in d.mcp.iter_mut().filter(|m| m.name == store::KALEIDOSCOPE) { m.key = token.clone(); } }
                        let mut found = false;
                        for m in self.settings.mcp.iter_mut().filter(|m| m.name == store::KALEIDOSCOPE) { m.key = token.clone(); found = true; }
                        if found {
                            if let Err(e) = self.settings.save() { self.status = format!("Couldn't keep the settings: {e}"); }
                            self.refresh_mcp();
                        }
                    }
                    Err(e) => self.pairing = e,
                },
                Reply::FleetModels(r) => {
                    self.fleet = match r { Ok(v) if v.is_empty() => Err("Lugosi knows no model servers on the fleet.".into()), other => other };
                }
                Reply::McpTools(i, r) => {
                    let state = match r {
                        Ok((info, tools)) => {
                            let n = tools.len();
                            self.mcp_tools.retain(|(j, _)| *j != i);
                            self.mcp_tools.extend(tools.into_iter().map(|t| (i, t)));
                            format!("{}{n} tool{}", if info.is_empty() { String::new() } else { format!("{info}: ") }, if n == 1 { "" } else { "s" })
                        }
                        Err(e) => {
                            // Kaleidoscope forgot the token: pair again from Settings.
                            if e.contains("401") && self.settings.mcp.get(i).is_some_and(|m| m.name == store::KALEIDOSCOPE && !m.key.is_empty()) {
                                self.settings.mcp[i].key.clear();
                                let _ = self.settings.save();
                                self.status = "Kaleidoscope no longer knows Vegavis. Pair again in Settings > Tool servers.".into();
                            }
                            e
                        }
                    };
                    platform::log(&format!("[vegavis.mcp] {i} {state}"));
                    if let Some(s) = self.mcp_state.get_mut(i) { *s = state; }
                    let extra: Vec<_> = self.mcp_tools.iter().map(|(_, t)| t.tool.clone()).collect();
                    self.turn.extra = extra;
                }
                Reply::ToolDone(call, out) => {
                    if let Some(i) = self.tool_running.iter().position(|(_, c)| *c == call) {
                        let (chat, _) = self.tool_running.remove(i);
                        if let Some(e) = self.entry(chat) { Turn::result(&mut e.chat, &call, &out, platform::now()); }
                        if self.tool_running.is_empty() { self.run_tools(); }
                    }
                }
                Reply::ProviderModels(i, r) => {
                    let name = self.settings.providers.get(i).map(|p| p.name.clone()).unwrap_or_default();
                    let state = match r {
                        Ok(m) => { let n = m.len(); if let Some(slot) = self.provider_models.get_mut(i) { *slot = m; } format!("{n} model{}", if n == 1 { "" } else { "s" }) }
                        Err(e) => e,
                    };
                    platform::log(&format!("[vegavis.provider] {name} {state}"));
                    if let Some(s) = self.provider_state.get_mut(i) { *s = state; }
                }
                Reply::Models(id, _) if id != self.models_job => {}
                Reply::Models(_, Ok(m)) => {
                    platform::log(&format!("[vegavis.server] {} models={}", self.server, m.len()));
                    self.models_state = if m.is_empty() { "The server offers no models.".into() } else { String::new() };
                    self.models = m;
                    self.warm_up();
                }
                Reply::Models(_, Err(e)) => {
                    platform::log(&format!("[vegavis.server.fail] {} {e}", self.server));
                    self.models.clear();
                    let why = e.rsplit(": ").next().unwrap_or(&e);
                    let why = why.split(" (os error").next().unwrap_or(why).trim().to_string();
                    self.tried.push(format!("{} ({why})", Endpoint::parse(&self.server).map(|x| format!("{}:{}", x.host, x.port)).unwrap_or_else(|| self.server.clone())));
                    if !self.fallbacks.is_empty() {
                        self.server = self.fallbacks.remove(0);
                        self.ask_models();
                    } else {
                        // Keep looking: a server started later is found without a restart.
                        self.retry_at = time + 15.0;
                        self.models_state = format!("No model server answered (tried {}). Type the address of the computer running Zebra below and press Connect.", self.tried.join(", "));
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
                    let found = self.entries.iter().find(|e| e.id == l.chat).is_none_or(|e| e.chat.provider.is_empty());
                    if found && matches!(&result, Err(e) if e.starts_with("Can't reach") || e.contains("closed the connection")) { self.refresh_models(); }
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
        // A call through use_tool is the call it names, for approvals and the record.
        for c in l.asm.message.tool_calls.iter_mut() {
            if let Some((name, args)) = tools::unwrap_use_tool(&c.name, &c.arguments) { c.name = name; c.arguments = args; }
        }
        let mut turn = std::mem::take(&mut self.turn);
        let next = match self.entries.iter_mut().find(|e| e.id == chat_id) {
            Some(e) => { let n = turn.answered(&mut e.chat, l.asm, now); e.unsaved = true; e.touched = now; e.keep(); n }
            None => Next::Done,
        };
        self.turn = turn;
        if let (Some(u), Some(t0)) = (usage, l.first_token) { self.last_usage = Some((u, (time - t0).max(0.001))); }
        match next {
            Next::Done => if self.spoken == Some(chat_id) {
                self.spoken = None;
                if self.settings.voice_speak { self.speak_answer(chat_id); }
            },
            Next::Truncated => {
                // Nothing written at all: the question didn't fit the model's context.
                let empty = self.entries.iter().find(|e| e.id == chat_id).and_then(|e| e.chat.messages.last()).is_some_and(|m| m.role == Role::Assistant && m.content.trim().chars().count() < 24 && m.tool_calls.is_empty());
                self.status = if empty {
                    "The model had no room left to answer: this chat and Vegavis's tools fill its context. Start a new chat, or start Zebra with more context (zebra serve MODEL -c 32768).".into()
                } else {
                    "The answer reached the token limit. Ask it to go on, or raise the limit in Settings.".into()
                };
            }
            Next::Failed(e) => self.status = e,
            Next::RoundLimit => self.status = format!("Vegavis stopped after {} rounds of tool calls. Ask it to continue if you want more.", vegavis_core::agent::MAX_ROUNDS),
            Next::Tools(calls) if stopped => {
                if let Some(e) = self.entry(chat_id) {
                    for p in calls { Turn::result(&mut e.chat, &p.call.id, "Not run: the person stopped the answer.", now); }
                    e.keep();
                }
            }
            Next::Tools(calls) => {
                self.waiting = Some(Waiting { chat: chat_id, calls });
                self.run_tools();
                if self.waiting.as_ref().is_some_and(|w| w.chat == chat_id) && self.current != Some(chat_id) {
                    let title = self.entries.iter().find(|e| e.id == chat_id).map(|e| e.chat.display_title()).unwrap_or_default();
                    platform::notify(&format!("{title} needs your OK"), "Open Vegavis to allow or deny the next step.");
                }
            }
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
            // Helpers run side by side: start every delegate call waiting in a row.
            if p.call.name == "delegate" && !matches!(p.gate, Gate::Refuse(_)) {
                let chat = w.chat;
                let n = w.calls.iter().take_while(|c| c.call.name == "delegate" && !matches!(c.gate, Gate::Refuse(_) | Gate::Ask)).count();
                let batch: Vec<Pending> = w.calls.drain(..n).collect();
                let mut started = false;
                for c in batch {
                    if self.dispatch_mcp(chat, &c.call.id, &c.call.name, &c.call.arguments) { started = true; }
                    else if let Some(e) = self.entry(chat) { Turn::result(&mut e.chat, &c.call.id, "No helper could start (no model or no network).", platform::now()); }
                }
                if started { return; }
                continue;
            }
            let p = w.calls.remove(0);
            let chat = w.chat;
            if !matches!(p.gate, Gate::Refuse(_)) && self.dispatch_mcp(chat, &p.call.id, &p.call.name, &p.call.arguments) { return; }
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
        if always {
            if let Some(w) = self.waiting.as_mut() { for c in &mut w.calls { if c.call.name == p.call.name { c.gate = Gate::Run; } } }
        }
        if allow && self.dispatch_mcp(chat, &p.call.id, &p.call.name, &p.call.arguments) { return; }
        let out = if allow { self.execute(chat, &p.call.name, &p.call.arguments) } else { "The person declined this call. Don't retry it; ask them or try another way.".into() };
        if let Some(e) = self.entry(chat) { Turn::result(&mut e.chat, &p.call.id, &out, platform::now()); }
        self.run_tools();
    }

    /// The folder a chat's file tools work in: its project, or Vegavis's `files`.
    fn tool_root(&self, chat: u64) -> String {
        self.entries.iter().find(|e| e.id == chat).map(|e| e.chat.project.clone()).filter(|p| !p.is_empty()).unwrap_or_else(|| "files".into())
    }

    fn execute(&mut self, chat: u64, name: &str, args: &str) -> String {
        let a = match tools::arguments(args) { Ok(a) => a, Err(e) => return e };
        let root = self.tool_root(chat);
        if root == "files" { let _ = std::fs::create_dir_all("files"); }
        let path = || confined(&root, a.str_of("path"), name == "write_file");
        let r = match name {
            "current_time" => platform::time_text(platform::now()),
            "calculate" => match tools::calculate(a.str_of("expression")) { Ok(v) => tools::format_number(v), Err(e) => e },
            "use_skill" => {
                let project = self.entries.iter().find(|e| e.id == chat).map(|e| e.chat.project.clone()).unwrap_or_default();
                vegavis_core::skills::load(&store::skills(&project), a.str_of("name"))
            }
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
            "qlue" | "qlue_write" => {
                let (out, before) = crate::qlue::run(&root, a.str_of("command"), name == "qlue_write");
                for (p, text) in before { self.keep_before(chat, &p, text); }
                out
            }
            "write_file" => match path() {
                Ok(p) => {
                    let before = std::fs::read_to_string(&p).ok();
                    self.keep_before(chat, &p, before.clone());
                    if let Some(dir) = std::path::Path::new(&p).parent() { let _ = std::fs::create_dir_all(dir); }
                    let content = a.str_of("content");
                    match std::fs::write(&p, content) {
                        Ok(()) => edit::unified(a.str_of("path"), &edit::diff(before.as_deref().unwrap_or(""), content), 60),
                        Err(e) => format!("Can't write {p}: {e}"),
                    }
                }
                Err(e) => e,
            },
            "edit_file" => match path() {
                Ok(p) => match std::fs::read_to_string(&p) {
                    Ok(before) => match edit::apply_edit(&before, a.str_of("old_text"), a.str_of("new_text"), a.get("replace_all").and_then(|v| v.as_bool()).unwrap_or(false)) {
                        Ok((after, _)) => {
                            self.keep_before(chat, &p, Some(before.clone()));
                            match std::fs::write(&p, &after) {
                                Ok(()) => edit::unified(a.str_of("path"), &edit::diff(&before, &after), 60),
                                Err(e) => format!("Can't write {p}: {e}"),
                            }
                        }
                        Err(e) => e,
                    },
                    Err(e) => format!("Can't read {p}: {e}"),
                },
                Err(e) => e,
            },
            "search_files" => match confined(&root, a.str_of("path"), false) {
                Ok(p) => {
                    let mut out = Vec::new();
                    search_dir(std::path::Path::new(&p), &root, a.str_of("pattern"), &mut out, &mut 0);
                    if out.is_empty() { format!("No matches for {:?}.", a.str_of("pattern")) } else { out.join("\n") }
                }
                Err(e) => e,
            },
            "remember" | "forget" | "update_soul" | "set_name" => self.change_self(chat, name, &a),
            "create_routine" => match vegavis_core::routine::Every::parse(a.str_of("every")) {
                Ok(every) => {
                    let title = if a.str_of("title").trim().is_empty() { "Routine" } else { a.str_of("title") };
                    let id = self.routines.iter().map(|r| r.id).max().unwrap_or(0) + 1;
                    let r = vegavis_core::routine::Routine::new(id, title, a.str_of("task"), every, platform::now());
                    if r.task.is_empty() { return "Say what the routine should do each time (task).".into(); }
                    let note = if matches!(every, vegavis_core::routine::Every::Daily(_)) && self.settings.utc_offset.is_none() { " Its time is UTC until the person sets their time zone in Settings." } else { "" };
                    let out = format!("Made the routine \"{}\", {}. It runs in its own chat, listed under Routines in the sidebar.{note}", r.title, every.describe());
                    self.routines.push(r);
                    store::save_routines(&self.routines);
                    out
                }
                Err(e) => e,
            },
            "list_routines" => vegavis_core::routine::list_text(&self.routines),
            "cancel_routine" => {
                let want = a.str_of("title").trim().to_lowercase();
                let n = self.routines.len();
                self.routines.retain(|r| r.title.to_lowercase() != want);
                if self.routines.len() == n { format!("No routine is called {:?}.", a.str_of("title")) } else { store::save_routines(&self.routines); format!("Stopped the routine {:?}.", a.str_of("title")) }
            }
            "web_search" | "web_fetch" | "http_request" => "The web tools need the network; this window has none.".into(),
            "list_secrets" => format!("Secrets (use them as {{{{secret NAME}}}}): {}.", vegavis_core::vault::names(&store::secrets())),
            "notify" => { platform::notify(a.str_of("title"), a.str_of("text")); format!("Notified the person: {}", a.str_of("title")) }
            "open_program" => match platform::open_program(a.str_of("name"), a.str_of("argument")) { Ok(()) => format!("Opened {}.", a.str_of("name")), Err(e) => format!("Couldn't open {}: {e}", a.str_of("name")) },
            other => format!("Vegavis has no tool named {other}."),
        };
        eprintln!("[vegavis.tool] {name} -> {} bytes", r.len());
        r
    }

    /// The soul and memory tools: change one of Vegavis's own files, keep what it held
    /// (so Undo puts it back) and answer with the diff.
    fn change_self(&mut self, chat: u64, name: &str, a: &vegavis_core::json::Value) -> String {
        use vegavis_core::soul;
        let file = match name { "remember" | "forget" => soul::MEMORY, "update_soul" => soul::SOUL, _ => soul::IDENTITY };
        let before = std::fs::read_to_string(file).unwrap_or_else(|_| soul::default_text(file).into());
        let after = match name {
            "remember" => soul::remember(&before, a.str_of("fact"), platform::now()),
            "forget" => match soul::forget(&before, a.str_of("text")) {
                (_, 0) => Err(format!("No memory contains {:?}.", a.str_of("text"))),
                (m, _) => Ok(m),
            },
            "update_soul" => soul::check_soul(a.str_of("soul")),
            _ => soul::with_name(&before, a.str_of("name")),
        };
        let after = match after { Ok(t) => t, Err(e) => return e };
        self.keep_before(chat, file, Some(before.clone()));
        if let Err(e) = std::fs::write(file, &after) { return format!("Can't write {file}: {e}"); }
        platform::log(&format!("[vegavis.self] {name} {file}"));
        if name == "set_name" { self.status = format!("Vegavis now goes by {}.", soul::name(&after)); }
        edit::unified(file, &edit::diff(&before, &after), 60)
    }

    /// Keeps what a file held before a tool first changes it in this answer.
    fn keep_before(&mut self, chat: u64, path: &str, text: Option<String>) {
        let c = self.checkpoints.entry(chat).or_default();
        if c.has(path) { return; }
        let text = text.filter(|t| t.len() <= vegavis_core::checkpoint::MAX_FILE);
        c.keep(path, text);
    }

    /// Rolls back the file changes of the latest answer that made any.
    fn undo_changes(&mut self, chat: u64) {
        let Some(cp) = self.checkpoints.get_mut(&chat).and_then(|c| c.undo()) else { return };
        let mut failed = Vec::new();
        for f in &cp.files {
            let r = match &f.text {
                // A file a command removed with its folder needs the folder back first.
                Some(t) => std::path::Path::new(&f.path).parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(&f.path, t)),
                None => std::fs::remove_file(&f.path),
            };
            if let Err(e) = r { failed.push(format!("{}: {e}", short_path(&f.path))); }
        }
        let n = cp.files.len();
        self.status = if failed.is_empty() { format!("Rolled back {n} file{} changed for \u{201C}{}\u{201D}.", if n == 1 { "" } else { "s" }, cp.label) } else { format!("Couldn't roll back {}", failed.join(", ")) };
        if let Some(e) = self.entry(chat) {
            let mut m = Message::new(Role::User, &format!("(I rolled back your file changes for \u{201C}{}\u{201D}; those files are as they were before.)", cp.label));
            m.at = platform::now();
            e.chat.messages.push(m);
            e.unsaved = true;
            e.keep();
        }
    }

    /// Opens a folder for this chat's file tools (Loom's folder chooser).
    fn choose_project(&mut self) {
        let Some(id) = self.current else { return };
        let Some(folder) = platform::pick_folder() else { return };
        if let Some(e) = self.entry(id) { e.chat.project = folder.clone(); e.unsaved = true; e.keep(); }
        self.status = format!("Vegavis works in {} for this chat.", short_path(&folder));
    }

    /// Host screenshots: runs a tool call at once, as an allowed call would.
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_run(&mut self, chat: u64, name: &str, args: &str) -> String { self.execute(chat, name, args) }

    /// Host screenshots: a call waiting for the person's OK.
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_wait(&mut self, chat: u64, call: vegavis_core::chat::ToolCall) {
        let risk = tools::find(&call.name).map_or(tools::Risk::Run, |t| t.risk);
        self.waiting = Some(Waiting { chat, calls: vec![Pending { call, gate: Gate::Ask, risk }] });
    }

    /// Host checks: runs a tool server's tool in the current chat as an allowed call.
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_mcp_call(&mut self, tool: &str, args: &str) -> bool {
        let Some(chat) = self.current.or_else(|| self.entries.first().map(|e| e.id)) else { return false };
        if self.mcp_target(tool).is_none() { return false; }
        let call = vegavis_core::chat::ToolCall { id: "mcp1".into(), name: tool.into(), arguments: args.into() };
        if let Some(e) = self.entry(chat) { let mut m = Message::new(Role::Assistant, ""); m.tool_calls.push(call.clone()); e.chat.messages.push(m); }
        self.dispatch_mcp(chat, &call.id, &call.name, &call.arguments)
    }
    #[cfg(not(target_os = "hermit"))]
    /// Host live test: allows the waiting call, as if the person pressed Allow.
    pub fn sample_approve(&mut self) { if self.waiting.is_some() { self.approve(true, false); } }
    #[cfg(not(target_os = "hermit"))]
    /// Host live test: once the first provider has listed its models, picks its first one; whether it has.
    pub fn sample_provider_ready(&mut self) -> bool {
        let Some(m) = self.provider_models.first().and_then(|m| m.first()) else { return false };
        let pick = (self.settings.providers[0].name.clone(), m.id.clone());
        if let Some(e) = self.current_entry() { e.chat.provider = pick.0.clone(); e.chat.model = pick.1.clone(); }
        self.last_pick = Some(pick);
        true
    }
    /// Host screenshots: a soul file open for editing.
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_soul_editor(&mut self, file: &'static str) { let _ = store::soul(); self.soul_editor = Some((file, std::fs::read_to_string(file).unwrap_or_default())); }
    /// Host screenshots: the last answer's token counts, the chat's effort level.
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_usage(&mut self, prompt: u64, completion: u64, secs: f64) { self.last_usage = Some((Usage { prompt, completion }, secs)); }
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_effort(&mut self, effort: &str) { if let Some(e) = self.current_entry() { e.chat.sampling.effort = effort.into(); } }
    /// Host screenshots: the Settings window open.
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_settings(&mut self) { self.draft_settings = Some(self.settings.clone()); }
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_mcp_done(&self) -> bool { self.entries.iter().any(|e| e.chat.messages.iter().any(|m| m.tool_call_id == "mcp1")) }
    #[cfg(not(target_os = "hermit"))]
    pub fn mcp_summary(&self) -> String { format!("{:?} tools={:?}", self.mcp_state, self.mcp_tools.iter().map(|(_, t)| (&t.tool.name, t.tool.risk)).collect::<Vec<_>>()) }

    /// Host screenshots: a checkpoint for the question that starts a sample.
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_begin(&mut self, chat: u64, label: &str) { self.checkpoints.entry(chat).or_default().begin(label, 0); }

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
        if k(Modifiers::COMMAND | Modifiers::SHIFT, Key::O) { self.choose_project(); }
        if k(Modifiers::COMMAND, Key::O) { if let Some(p) = platform::pick_open() { self.open_path(&p); } }
        if k(Modifiers::COMMAND, Key::W) { self.current = None; }
        if k(Modifiers::COMMAND, Key::F) { self.focus_search = true; }
        if k(cs, Key::M) { self.hub.open = true; }
        if k(cs, Key::K) { self.open_soma(); }
        if k(cs, Key::Space) && (!self.busy() || self.mic.is_some()) { self.talk(); }
        if k(Modifiers::COMMAND, Key::Comma) { self.draft_settings = Some(self.settings.clone()); }
        if k(Modifiers::COMMAND, Key::R) { self.regenerate(); }
        if self.busy() && k(Modifiers::NONE, Key::Escape) { self.stop(); }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let time = ctx.input(|i| i.time);
        self.pump(time);
        if let Some(l) = self.live.as_mut() {
            if l.sent == 0.0 { l.sent = time; }
            if l.first_token.is_none() { ctx.request_repaint_after(std::time::Duration::from_secs(1)); }
        }
        if self.retry_at > 0.0 && self.models.is_empty() && self.live.is_none() {
            if time >= self.retry_at { self.refresh_models(); } else { ctx.request_repaint_after(std::time::Duration::from_secs(1)); }
        }
        if let Some(m) = self.mic.as_mut() {
            let note = m.take();
            self.voice_state = note.map(String::from).unwrap_or_else(|| format!("Listening\u{2026} {:.0} s  (press Stop when you're done)", m.seconds()));
            if m.frames.len() >= platform::MAX_RECORDING { self.talk(); }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if let Some(s) = self.speaker.as_mut() {
            if s.feed() { ctx.request_repaint_after(std::time::Duration::from_millis(50)); } else { self.speaker = None; if self.voice_state.starts_with("Speaking") { self.voice_state.clear(); } }
        }
        self.run_due_routines();
        if !self.routines.is_empty() { ctx.request_repaint_after(std::time::Duration::from_secs(15)); }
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
        self.soul_window(&ctx);
        self.hub_window(&ctx);
        self.soma_window(&ctx, &p);
    }

    /// Opens the Soma window, reading the last bundle the first time.
    pub fn open_soma(&mut self) {
        self.soma.open = true;
        if self.soma.state.is_none() && !self.soma.busy() && !self.settings.soma.is_empty() { let path = self.settings.soma.clone(); self.soma.load(&path); }
    }

    fn soma_window(&mut self, ctx: &egui::Context, p: &Palette) {
        let id = self.current;
        let crafts = match id.and_then(|id| self.entries.iter_mut().find(|e| e.id == id)) { Some(e) => Some(&mut e.chat.crafts), None => None };
        for a in self.soma.ui(ctx, p, crafts) {
            match a {
                crate::soma::Action::CraftsChanged => if let Some(e) = self.current_entry() { e.unsaved = true; e.keep(); },
                crate::soma::Action::Remember(path) => if self.settings.soma != path { self.settings.soma = path; let _ = self.settings.save(); },
                crate::soma::Action::Choose => if let Some(f) = platform::pick_folder() { self.soma.load(&f); },
            }
        }
    }

    fn hub_window(&mut self, ctx: &egui::Context) {
        if self.hub.download.is_some() { ctx.request_repaint_after(std::time::Duration::from_millis(100)); }
        for a in self.hub.ui(ctx, &mut self.settings) {
            match a {
                crate::hub::Action::Job(j) => match &self.worker { Some(w) => w.send(j), None => self.hub.repos_state = "No network in this build.".into() },
                crate::hub::Action::SaveSettings => { let _ = self.settings.save(); }
                crate::hub::Action::UseWithZebra(name) => {
                    let arg = format!("serve {} -c {}", crate::hub::full_path(&name), self.settings.context);
                    match platform::open_program("zebra", &arg) {
                        Ok(()) => {
                            self.hub.note = format!("Zebra is starting with {name}. Once it has loaded, press \u{21BB} beside the model to use it.");
                            self.refresh_models();
                        }
                        Err(e) => self.hub.note = format!("Couldn't start Zebra: {e}"),
                    }
                }
            }
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Vegavis").size(18.0).strong().color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(2.0);
                let mut as_persona = None;
                ui.menu_button(RichText::new("As\u{2026}").size(12.5), |ui| {
                    ui.label(RichText::new("New chat as").size(11.5).weak());
                    for (i, p) in self.personas.iter().enumerate() {
                        if ui.button(&p.name).on_hover_text(p.system.chars().take(160).collect::<String>()).clicked() { as_persona = Some(i); ui.close(); }
                    }
                    if self.personas.is_empty() { ui.label(RichText::new("No personas; add them in Settings.").size(12.0).weak()); }
                }).response.on_hover_text("New chat with a persona");
                if let Some(i) = as_persona { self.new_chat_as(i); }
                if ui.button(RichText::new("+ New Chat").size(13.0)).on_hover_text("New chat (Ctrl+N)").clicked() { self.new_chat(); }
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
        let (mut pin, mut duplicate) = (None, None);
        let mut last_group = String::new();
        let (mut run_now, mut remove_routine, mut toggled) = (None, None, false);
        egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(ui.available_height() - 40.0).show(ui, |ui| {
            if !self.routines.is_empty() {
                ui.label(RichText::new("Routines").size(11.0).color(p.dim));
                let offset = self.offset();
                for (i, r) in self.routines.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        toggled |= ui.checkbox(&mut r.enabled, "").on_hover_text("On or paused").changed();
                        let next = r.next(offset);
                        let when = if !r.enabled { "paused".to_string() } else if next <= now { "now".into() } else { format!("in {}", short_wait(next - now)) };
                        let b = ui.add(egui::Button::selectable(self.current == Some(r.chat) && r.chat != 0, RichText::new(&r.title).size(13.0)).wrap_mode(egui::TextWrapMode::Truncate))
                            .on_hover_text(format!("{}, {}. Next run {when}. {} runs so far.\n{}", r.every.describe(), if r.enabled { "on" } else { "paused" }, r.runs, r.task));
                        if b.clicked() && r.chat != 0 { open = Some(r.chat); }
                        b.context_menu(|ui| {
                            if ui.button("Run Now").clicked() { run_now = Some(i); ui.close(); }
                            if ui.button("Delete Routine").clicked() { remove_routine = Some(i); ui.close(); }
                        });
                        ui.label(RichText::new(when).size(11.0).color(p.dim));
                    });
                }
                ui.add_space(6.0);
            }
            let routine_chats: Vec<u64> = self.routines.iter().map(|r| r.chat).collect();
            // Pinned chats first, then the rest by time.
            let order: Vec<&Entry> = self.entries.iter().filter(|e| e.chat.pinned).chain(self.entries.iter().filter(|e| !e.chat.pinned)).collect();
            ui.with_layout(Layout::top_down_justified(Align::Min), |ui| for e in order {
                // Routine chats are listed under Routines.
                if routine_chats.contains(&e.id) && q.is_empty() { continue; }
                let title = e.chat.display_title();
                if !q.is_empty() && !title.to_lowercase().contains(&q) && !e.chat.messages.iter().any(|m| m.content.to_lowercase().contains(&q)) { continue; }
                let group = if e.chat.pinned { "Pinned".to_string() } else { platform::ago(e.touched, now) };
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
                    if ui.button(if e.chat.pinned { "Unpin" } else { "Pin to Top" }).clicked() { pin = Some(e.id); ui.close(); }
                    if ui.button("Duplicate").on_hover_text("A copy of the whole chat").clicked() { duplicate = Some(e.id); ui.close(); }
                    if ui.button("Delete Chat").clicked() { delete = Some(e.id); ui.close(); }
                });
            });
        });
        if let Some(id) = open { self.current = Some(id); self.focus_composer = true; }
        if let Some(e) = pin.and_then(|id| self.entry(id)) { e.chat.pinned = !e.chat.pinned; e.keep(); }
        if let Some(id) = duplicate {
            let n = self.entries.iter().find(|e| e.id == id).map_or(0, |e| e.chat.messages.len());
            self.branch(id, n.checked_sub(1), None);
            if let Some(e) = self.current_entry() { e.chat.title = e.chat.title.replace(" (branch)", " (copy)"); e.keep(); }
        }
        if toggled { store::save_routines(&self.routines); }
        if let Some(i) = remove_routine { self.routines.remove(i); store::save_routines(&self.routines); }
        if let Some(i) = run_now { if !self.busy() { self.run_routine(i); } else { self.status = "Vegavis is busy; the routine runs when it is free.".into(); self.routines[i].last = 0; self.routines[i].created = 0; } }
        if let Some(id) = delete { if self.live.as_ref().map(|l| l.chat) != Some(id) && self.waiting.as_ref().map(|w| w.chat) != Some(id) { self.delete(id); } }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if ui.button("\u{2699} Settings").on_hover_text("Settings (Ctrl+,)").clicked() { self.draft_settings = Some(self.settings.clone()); }
                if ui.button("\u{2B07} Models").on_hover_text("Find and download models for Zebra (Ctrl+Shift+M)").clicked() { self.hub.open = true; }
                if ui.button("\u{1F331} Soma").on_hover_text("The Soma bundle: its crafts, receipts and history (Ctrl+Shift+K)").clicked() { self.open_soma(); }
                let (dot, tip) = if self.models.is_empty() { (Color32::from_rgb(0xE5, 0x6B, 0x6F), if self.models_state.is_empty() { "Not connected".to_string() } else { self.models_state.clone() }) } else { (Color32::from_rgb(0x4A, 0xDE, 0x80), format!("{} ({})", self.server_label(), self.server)) };
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| { ui.label(RichText::new("\u{25CF}").color(dot)).on_hover_text(tip); });
            });
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let models: Vec<String> = self.models.iter().map(|m| m.id.clone()).collect();
        let models_state = self.models_state.clone();
        let local = self.server_label();
        // The other providers' models, grouped under their names.
        let groups: Vec<(String, String, Vec<String>)> = self.settings.providers.iter().enumerate().filter(|(_, p)| p.enabled).map(|(i, p)| {
            (p.name.clone(), self.provider_state.get(i).cloned().unwrap_or_default(), self.provider_models.get(i).map(|m| m.iter().map(|x| x.id.clone()).collect()).unwrap_or_default())
        }).collect();
        let mut pick: Option<(String, String)> = None;
        let mut refresh = false;
        let Some(id) = self.current else {
            ui.centered_and_justified(|ui| { ui.label(RichText::new("Vegavis").size(15.0).color(p.dim)); });
            return;
        };
        let busy = self.busy();
        let undo_n = self.checkpoints.get(&id).map_or(0, |c| c.pending());
        let (mut choose, mut undo, mut soma) = (false, false, false);
        let Some(e) = self.entry(id) else { return };
        let mut effort = e.chat.sampling.effort.clone();
        ui.horizontal_centered(|ui| {
            let title = e.chat.display_title();
            let short_title: String = if title.chars().count() > 34 { format!("{}\u{2026}", title.chars().take(33).collect::<String>()) } else { title.clone() };
            ui.label(RichText::new(short_title).size(15.0).strong().color(p.text)).on_hover_text(title);
            if let Some(path) = &e.path { ui.label(RichText::new(short_path(path)).size(11.5).color(p.dim)); }
            let folder = if e.chat.project.is_empty() { "Add Folder\u{2026}".to_string() } else { format!("Folder: {}", short_path(&e.chat.project)) };
            if ui.add_enabled(!busy, egui::Button::new(RichText::new(folder).size(12.5))).on_hover_text("The project folder Vegavis may read, search and edit in this chat (Ctrl+Shift+O)").clicked() { choose = true; }
            if undo_n > 0 && ui.add_enabled(!busy, egui::Button::new(RichText::new(format!("Undo changes ({undo_n})")).size(12.5))).on_hover_text("Put back the files the last answer changed").clicked() { undo = true; }
            if !e.chat.crafts.is_empty() {
                let names: Vec<String> = e.chat.crafts.iter().map(|c| if c.name.is_empty() { crate::soma::short_hash(&c.id) } else { c.name.clone() }).collect();
                let shown = if names.len() > 2 { format!("\u{1F331} {} crafts", names.len()) } else { format!("\u{1F331} {}", names.join(", ")) };
                let tip = e.chat.crafts.iter().map(|c| format!("{}  \u{00D7}{:.2}  {}", if c.name.is_empty() { "craft" } else { c.name.as_str() }, c.scale, c.id)).collect::<Vec<_>>().join("\n");
                if ui.add(egui::Button::new(RichText::new(shown).size(12.5).color(Color32::WHITE)).fill(p.accent.gamma_multiply(0.55))).on_hover_text(format!("Crafts this chat uses (Zebra applies them per answer):\n{tip}")).clicked() { soma = true; }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("\u{21BB}").on_hover_text("Reload the models").clicked() { refresh = true; }
                let model = if e.chat.model.is_empty() { if e.chat.provider.is_empty() { models.first().cloned().unwrap_or_else(|| "Server default".into()) } else { "Default model".into() } } else { e.chat.model.clone() };
                let model = model_name(&model);
                let shown = if e.chat.provider.is_empty() { model } else { format!("{model}  \u{00B7}  {}", e.chat.provider) };
                ui.add_enabled_ui(!busy, |ui| {
                    egui::ComboBox::from_id_salt("model").selected_text(RichText::new(shown).size(13.0)).width(300.0).height(420.0).show_ui(ui, |ui| {
                        ui.label(RichText::new(&local).size(11.5).strong().color(p.dim));
                        if models.is_empty() { ui.label(RichText::new(if models_state.is_empty() { "No models".into() } else { models_state.clone() }).size(12.0).weak()); }
                        for m in &models { if ui.selectable_label(e.chat.provider.is_empty() && e.chat.model == *m, model_name(m)).on_hover_text(m).clicked() { pick = Some((String::new(), m.clone())); } }
                        for (name, state, list) in &groups {
                            ui.separator();
                            ui.label(RichText::new(name).size(11.5).strong().color(p.dim));
                            if list.is_empty() { ui.label(RichText::new(if state.is_empty() { "No models" } else { state.as_str() }).size(12.0).weak()); }
                            for m in list { if ui.selectable_label(e.chat.provider == *name && e.chat.model == *m, model_name(m)).on_hover_text(m).clicked() { pick = Some((name.clone(), m.clone())); } }
                        }
                    });
                });
                // How hard a thinking model works.
                ui.add_enabled_ui(!busy, |ui| {
                    let shown = if effort.is_empty() { "Effort: auto".to_string() } else { format!("Effort: {effort}") };
                    egui::ComboBox::from_id_salt("effort").selected_text(RichText::new(shown).size(12.5)).width(118.0).show_ui(ui, |ui| {
                        ui.selectable_value(&mut effort, String::new(), "Auto (the server decides)");
                        for l in vegavis_core::chat::EFFORTS { ui.selectable_value(&mut effort, l.to_string(), l); }
                    }).response.on_hover_text("How much a thinking model reasons before it answers");
                });
            });
        });
        if let Some(e) = self.entry(id).filter(|e| e.chat.sampling.effort != effort) { e.chat.sampling.effort = effort; e.unsaved = true; }
        if let Some((prov, m)) = pick {
            if let Some(e) = self.entry(id) {
                // Thinking signatures belong to the model that wrote them.
                if e.chat.provider != prov { for msg in &mut e.chat.messages { msg.blocks.clear(); } }
                e.chat.provider = prov.clone();
                e.chat.model = m.clone();
                e.unsaved = true;
            }
            self.last_pick = Some((prov, m));
        }
        if refresh { self.refresh_models(); self.refresh_providers(); }
        if choose { self.choose_project(); }
        if undo { self.undo_changes(id); }
        if soma { self.open_soma(); }
    }

    /// Speed and context of the last answer, for the line under the composer.
    fn usage_line(&self) -> Option<(String, String, f32)> {
        let (u, secs) = self.last_usage?;
        let chat = &self.entries.iter().find(|e| Some(e.id) == self.current)?.chat;
        let list = if chat.provider.is_empty() { Some(&self.models) } else { self.settings.providers.iter().position(|p| p.name == chat.provider).and_then(|i| self.provider_models.get(i)) };
        let found = list.and_then(|l| l.iter().find(|m| m.id == chat.model || (chat.model.is_empty() && l.len() == 1))).map_or(0, |m| m.context);
        let window = if found == 0 && chat.provider.is_empty() { u64::from(self.settings.context) } else { found };
        let used = vegavis_core::openai::context_used(u);
        let f = if window > 0 { (used as f32 / window as f32).min(1.0) } else { -1.0 };
        let pct = if f >= 0.0 { format!("  \u{2022}  {:.0}% context", f * 100.0) } else { String::new() };
        let tip = if f >= 0.0 { format!("Last answer: {} tokens in, {} out. Context: {} of {} tokens", u.prompt, u.completion, used, window) } else { format!("Last answer: {} tokens in, {} out", u.prompt, u.completion) };
        Some((format!("{:.1} tok/s{pct}", u.completion as f64 / secs.max(1e-6)), tip, f))
    }

    fn composer(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // In a chat too: continuing it needs a server that answers.
        if self.current.is_some() { self.server_prompt(ui, false); }
        if !self.status.is_empty() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&self.status).size(12.5).color(Color32::from_rgb(0xF5, 0x9E, 0x0B)));
                if ui.small_button("\u{2715}").clicked() { self.status.clear(); }
            });
            ui.add_space(4.0);
        }
        if !self.voice_state.is_empty() {
            ui.horizontal(|ui| {
                let live = self.mic.is_some();
                ui.label(RichText::new(format!("{}  {}", if live { "\u{25CF}" } else { "\u{266A}" }, self.voice_state)).size(12.5).color(if live { Color32::from_rgb(0xE5, 0x6B, 0x6F) } else { p.dim }));
                if self.speaker.is_some() && ui.small_button("Stop Speaking").clicked() { if let Some(s) = self.speaker.as_mut() { s.stop(); } self.speaker = None; self.voice_state.clear(); }
                if !live && self.speaker.is_none() && ui.small_button("\u{2715}").clicked() { self.voice_state.clear(); }
            });
            ui.add_space(4.0);
        }
        let busy = self.busy();
        egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(14.0).stroke(Stroke::new(1.0, p.rule)).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let talk_w = 78.0;
                let send_w = 84.0 + talk_w;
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
                        if ui.add_sized([84.0 - 8.0, 32.0], egui::Button::new(RichText::new("\u{25A0}  Stop").size(13.0))).on_hover_text("Stop (Esc)").clicked() { self.stop(); }
                    } else {
                        let can = !self.composer.trim().is_empty();
                        let b = egui::Button::new(RichText::new("Send  \u{2191}").size(13.0).color(Color32::WHITE)).fill(if can { p.accent } else { p.accent.gamma_multiply(0.4) });
                        if ui.add_enabled_ui(can, |ui| ui.add_sized([84.0 - 8.0, 32.0], b)).inner.clicked() || (send_now && can) { self.send(); }
                    }
                    let listening = self.mic.is_some();
                    let t = egui::Button::new(RichText::new(if listening { "\u{25A0}  Done" } else { "Talk" }).size(13.0).color(if listening { Color32::WHITE } else { ui.visuals().text_color() }))
                        .fill(if listening { Color32::from_rgb(0xE5, 0x6B, 0x6F) } else { ui.visuals().widgets.inactive.weak_bg_fill });
                    if ui.add_enabled_ui(!busy || listening, |ui| ui.add_sized([talk_w - 8.0, 32.0], t)).inner
                        .on_hover_text(if listening { "Stop listening and write out what you said (Ctrl+Shift+Space)" } else { "Ask out loud (Ctrl+Shift+Space)" }).clicked() { self.talk(); }
                });
            });
        });
        ui.add_space(2.0);
        let usage = self.usage_line();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Vegavis can make mistakes. Anything that writes or opens programs asks you first.").size(11.0).color(p.dim));
            if let Some((text, tip, f)) = usage {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(text).size(11.0).color(p.dim)).on_hover_text(&tip);
                    if f >= 0.0 {
                        let c = if f > 0.9 { Color32::from_rgb(0xE5, 0x6B, 0x6F) } else if f > 0.7 { Color32::from_rgb(0xF5, 0x9E, 0x0B) } else { p.accent };
                        ui.add(egui::ProgressBar::new(f).desired_width(70.0).desired_height(6.0).fill(c)).on_hover_text(tip);
                    }
                });
            }
        });
    }

    fn conversation(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let size = self.settings.text_size;
        let Some(id) = self.current else { return self.welcome(ui, p) };
        let Some(idx) = self.entries.iter().position(|e| e.id == id) else { return self.welcome(ui, p) };
        if self.entries[idx].chat.messages.is_empty() && self.live.is_none() { return self.welcome(ui, p); }
        let mut approve: Option<(bool, bool)> = None;
        let mut edit_send: Option<(usize, String)> = None;
        let mut regenerate = false;
        let mut branch: Option<(Option<usize>, Option<String>)> = None;
        let now_t = ui.input(|i| i.time);
        let live_here = self.live.as_ref().filter(|l| l.chat == id).map(|l| (l.asm.message.clone(), l.first_token.is_none(), if l.sent > 0.0 { now_t - l.sent } else { 0.0 }, l.local_cpu));
        let waiting: Vec<Pending> = self.waiting.as_ref().filter(|w| w.chat == id).map(|w| w.calls.clone()).unwrap_or_default();
        // What an edit or write waiting for the person's OK would change, as a diff.
        let preview = waiting.first().filter(|w| w.gate == Gate::Ask).and_then(|w| proposed_diff(&self.tool_root(id), &w.call.name, &w.call.arguments));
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
                                        if ui.button("Branch From Here").on_hover_text("A new chat with everything before this question, to ask it another way").clicked() { branch = Some((i.checked_sub(1), Some(m.content.clone()))); ui.close(); }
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
                                    if ui.small_button("Branch").on_hover_text("A new chat from here, to try another direction").clicked() { branch = Some((Some(i), None)); }
                                });
                            }
                            ui.add_space(14.0);
                        }
                        Role::Tool | Role::System => {}
                    }
                }
                if let Some((m, thinking, waited, local_cpu)) = &live_here {
                    if m.content.is_empty() && m.reasoning.is_empty() && m.tool_calls.is_empty() {
                        if *thinking {
                            ui.label(RichText::new(waiting_text(*waited, *local_cpu)).color(p.dim));
                        }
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
                            match preview.as_ref() {
                                Some(Ok(d)) => diff_view(ui, d, p, size * 0.85),
                                Some(Err(e)) => { ui.label(RichText::new(e).size(size * 0.85).color(p.dim)); }
                                None => if let Ok(a) = tools::arguments(&first.call.arguments) {
                                    let c = a.str_of("content");
                                    if !c.is_empty() { ui.label(RichText::new(c.chars().take(600).collect::<String>()).monospace().size(size * 0.85).color(p.dim)); }
                                },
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
        if let Some((at, draft)) = branch { self.branch(id, at, draft); }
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

    /// Uses the address the person typed as the server, keeps it, and connects.
    pub fn connect_typed(&mut self) {
        self.settings.endpoint = server_url(&self.server_draft);
        platform::log(&format!("[vegavis.connect] {}", self.settings.endpoint));
        if let Err(e) = self.settings.save() { self.status = format!("Couldn't keep the settings: {e}"); }
        self.status.clear();
        self.refresh_models();
    }

    /// Live test: types `addr` into the Model server field once it shows; whether it did.
    #[cfg(not(target_os = "hermit"))]
    pub fn sample_type_server(&mut self, addr: &str) -> bool {
        if !(self.models.is_empty() && !self.tried.is_empty() && self.fallbacks.is_empty()) { return false; }
        self.server_draft = addr.into();
        self.connect_typed();
        true
    }

    /// When no model server answered: the addresses tried, and a field for the person
    /// to say where it is (welcome screen and above the composer in a chat).
    fn server_prompt(&mut self, ui: &mut egui::Ui, centred: bool) {
        if !(self.models.is_empty() && !self.tried.is_empty() && self.fallbacks.is_empty()) { return; }
        let red = Color32::from_rgb(0xE5, 0x6B, 0x6F);
        if !centred { ui.add(egui::Label::new(RichText::new(&self.models_state).size(12.5).color(red)).wrap()); }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if centred { ui.add_space(((ui.available_width() - 420.0) / 2.0).max(0.0)); }
            ui.label("Model server");
            let bg = if self.server_draft.trim().is_empty() { red.gamma_multiply(0.25) } else { ui.visuals().extreme_bg_color };
            let r = ui.add(egui::TextEdit::singleline(&mut self.server_draft).hint_text("e.g. 192.168.1.177:8080").desired_width(200.0).background_color(bg))
                .on_hover_text("The computer running Zebra (zebra serve --host 0.0.0.0), Ollama or LM Studio");
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (ui.add_enabled(!self.server_draft.trim().is_empty(), egui::Button::new("Connect")).clicked() || enter) && !self.server_draft.trim().is_empty() {
                self.connect_typed();
            }
        });
        ui.add_space(6.0);
    }

    fn welcome(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let mut pick: Option<&str> = None;
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.22).max(20.0));
            mark(ui, 64.0);
            ui.add_space(6.0);
            let me = vegavis_core::soul::name(&std::fs::read_to_string(vegavis_core::soul::IDENTITY).unwrap_or_default());
            if me != "Vegavis" { ui.label(RichText::new(format!("Hi, I'm {me}.")).size(15.0).color(p.dim)); }
            ui.label(RichText::new("What can I help with?").size(26.0).strong().color(p.text));
            ui.add_space(6.0);
            let line = if self.models.is_empty() {
                if self.models_state.is_empty() { format!("Server: {}", self.server) } else { self.models_state.clone() }
            } else { format!("{} model{} ready, {}", self.models.len(), if self.models.len() == 1 { "" } else { "s" }, self.server_label()) };
            ui.add(egui::Label::new(RichText::new(line).size(13.0).color(p.dim)).wrap());
            self.server_prompt(ui, true);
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

    /// SOUL.md and the others, edited as text.
    fn soul_window(&mut self, ctx: &egui::Context) {
        let Some((file, mut text)) = self.soul_editor.take() else { return };
        let mut open = true;
        let mut done: Option<bool> = None;
        egui::Window::new(file).open(&mut open).collapsible(false).resizable(true).default_size([620.0, 460.0]).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            let hint = match file {
                vegavis_core::soul::SOUL => "Who Vegavis is: its voice, values and limits.",
                vegavis_core::soul::IDENTITY => "Its name (the Name: line) and how it introduces itself.",
                vegavis_core::soul::USER => "What Vegavis should know about you.",
                vegavis_core::soul::INSTRUCTIONS => "Rules for every chat.",
                _ => "What Vegavis remembers, one dated line each. Delete a line to make it forget.",
            };
            ui.label(RichText::new(hint).size(11.5).weak());
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                ui.add(egui::TextEdit::multiline(&mut text).code_editor().desired_width(f32::INFINITY).desired_rows(18));
            });
            ui.add_space(6.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Save").clicked() { done = Some(true); }
                if ui.button("Cancel").clicked() { done = Some(false); }
                if ui.button("Reset to Default").clicked() { text = vegavis_core::soul::default_text(file).into(); }
            });
        });
        match (open, done) {
            (_, Some(true)) => { if let Err(e) = std::fs::write(file, &text) { self.status = format!("Couldn't save {file}: {e}"); } }
            (false, _) | (_, Some(false)) => {}
            (true, None) => self.soul_editor = Some((file, text)),
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.draft_settings.take() else { return };
        let mut open = true;
        let mut done: Option<bool> = None;
        let states = self.mcp_state.clone();
        let provider_states = self.provider_state.clone();
        let mut secrets = self.draft_secrets.take().unwrap_or_else(store::secrets);
        let mut personas = self.draft_personas.take().unwrap_or_else(|| self.personas.clone());
        let fleet = self.fleet.clone();
        let mut find_fleet: Option<(Endpoint, String)> = None;
        let soul = store::soul();
        let soul_name = soul.name();
        let memories = vegavis_core::soul::facts(&soul.memory).count();
        let mut edit_file: Option<&'static str> = None;
        let skills = store::skills("");
        let mut import = false;
        let mut pair = false;
        egui::Window::new("Settings").open(&mut open).collapsible(false).resizable(false).default_width(520.0).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            let tall = (ctx.content_rect().height() - 300.0).max(240.0);
            egui::ScrollArea::vertical().max_height(tall).show(ui, |ui| {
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
                ui.label("Time zone");
                ui.horizontal(|ui| {
                    let mut set = d.utc_offset.is_some();
                    let mut hours = d.utc_offset.unwrap_or(0) as f32 / 60.0;
                    let r = ui.add(egui::Slider::new(&mut hours, -12.0..=14.0).step_by(0.5).prefix("UTC ").custom_formatter(|h, _| format!("{}{:02}:{:02}", if h < 0.0 { '-' } else { '+' }, h.abs() as i32, ((h.abs() * 60.0) as i32) % 60)));
                    if r.changed() { set = true; }
                    if !set { ui.label(RichText::new("Not set: daily routines use UTC").size(11.5).color(Color32::from_rgb(0xF5, 0x9E, 0x0B))); }
                    d.utc_offset = set.then_some((hours * 60.0).round() as i32);
                });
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
            ui.separator();
            ui.label(RichText::new("Soul & Memory").strong());
            ui.label(RichText::new(format!("{} is who these files say. Every chat starts with them; it may rewrite its soul, change its name and remember or forget things itself, and every change shows as a diff you can undo.", soul_name)).size(11.5).weak());
            ui.horizontal_wrapped(|ui| {
                for (f, label) in [(vegavis_core::soul::SOUL, "Soul"), (vegavis_core::soul::IDENTITY, "Name"), (vegavis_core::soul::USER, "About You"), (vegavis_core::soul::INSTRUCTIONS, "Instructions"), (vegavis_core::soul::MEMORY, "Memory")] {
                    let tip = if f == vegavis_core::soul::MEMORY { format!("{f}: {memories} memories") } else { f.to_string() };
                    if ui.button(format!("{label}\u{2026}")).on_hover_text(tip).clicked() { edit_file = Some(f); }
                }
            });
            ui.separator();
            ui.label(RichText::new("Personas").strong());
            ui.label(RichText::new("Starting points for new chats (New Chat's As\u{2026} menu): instructions, model and effort. The soul and memory still come first.").size(11.5).weak());
            let mut remove = None;
            for (i, pe) in personas.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    let bad = pe.name.trim().is_empty();
                    ui.add(egui::TextEdit::singleline(&mut pe.name).desired_width(100.0).hint_text("name").background_color(if bad { Color32::from_rgb(0xE5, 0x6B, 0x6F).gamma_multiply(0.25) } else { ui.visuals().extreme_bg_color }));
                    egui::ComboBox::from_id_salt(("persona-effort", i)).selected_text(RichText::new(if pe.effort.is_empty() { "Effort: auto".to_string() } else { format!("Effort: {}", pe.effort) }).size(12.0)).width(110.0).show_ui(ui, |ui| {
                        ui.selectable_value(&mut pe.effort, String::new(), "auto");
                        for l in vegavis_core::chat::EFFORTS { ui.selectable_value(&mut pe.effort, l.to_string(), l); }
                    });
                    ui.add(egui::TextEdit::singleline(&mut pe.model).desired_width(150.0).hint_text("model (the default)"));
                    if ui.small_button("Remove").clicked() { remove = Some(i); }
                });
                ui.add(egui::TextEdit::multiline(&mut pe.system).desired_width(470.0).desired_rows(2).hint_text("Who to be in these chats"));
            }
            if let Some(i) = remove { personas.remove(i); }
            if ui.button("Add Persona").clicked() { personas.push(vegavis_core::persona::Persona { name: "New persona".into(), ..Default::default() }); }
            ui.separator();
            ui.label(RichText::new("Providers").strong());
            ui.label(RichText::new("Other places a chat can ask: cloud services and other servers. Each chat picks its model from the list on the toolbar. Zebra on this computer or your Mac needs no entry.").size(11.5).weak());
            let mut remove = None;
            for (i, pr) in d.providers.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut pr.enabled, "");
                    ui.add(egui::TextEdit::singleline(&mut pr.name).desired_width(90.0).hint_text("name"));
                    egui::ComboBox::from_id_salt(("kind", i)).selected_text(RichText::new(pr.kind.label()).size(12.0)).width(130.0).show_ui(ui, |ui| {
                        for k in [Kind::OpenAi, Kind::Anthropic] { ui.selectable_value(&mut pr.kind, k, k.label()); }
                    });
                    let bad = !pr.url.is_empty() && Endpoint::parse(&pr.url).is_none();
                    ui.add(egui::TextEdit::singleline(&mut pr.url).desired_width(170.0).hint_text("https://host/v1").text_color_opt(bad.then_some(Color32::from_rgb(0xE5, 0x6B, 0x6F))));
                    ui.add(egui::TextEdit::singleline(&mut pr.key).password(true).desired_width(80.0).hint_text("API key"));
                    if ui.small_button("Remove").clicked() { remove = Some(i); }
                });
                if let Some(st) = provider_states.get(i).filter(|s| !s.is_empty()) { ui.label(RichText::new(st).size(11.0).weak()); }
            }
            if let Some(i) = remove { d.providers.remove(i); }
            ui.menu_button("Add Provider", |ui| {
                for pr in provider::PRESETS {
                    if ui.button(pr.name).clicked() {
                        d.providers.push(store::Provider { name: pr.name.into(), kind: pr.kind, url: pr.url.into(), key: String::new(), enabled: true });
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button("Other Server\u{2026}").clicked() { d.providers.push(store::Provider { enabled: true, ..Default::default() }); ui.close(); }
            });
            ui.separator();
            ui.label(RichText::new("Secrets").strong());
            ui.label(RichText::new("Tokens and passwords Vegavis can use but never see: it writes {{secret NAME}} and Vegavis fills the value in only for the hosts you list. Kept in Vegavis's own folder, never in chats.").size(11.5).weak());
            let mut remove = None;
            for (i, sec) in secrets.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut sec.name).desired_width(110.0).hint_text("NAME"));
                    let mut hosts = sec.hosts.join(", ");
                    if ui.add(egui::TextEdit::singleline(&mut hosts).desired_width(200.0).hint_text("api.example.com, *.example.org")).changed() {
                        sec.hosts = hosts.split(',').map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).collect();
                    }
                    ui.add(egui::TextEdit::singleline(&mut sec.value).password(true).desired_width(140.0).hint_text("value"));
                    if ui.small_button("Remove").clicked() { remove = Some(i); }
                });
            }
            if let Some(i) = remove { secrets.remove(i); }
            if ui.button("Add Secret").clicked() { secrets.push(Default::default()); }
            ui.separator();
            ui.label(RichText::new("Tool servers (MCP)").strong());
            ui.label(RichText::new("Their tools join every chat. Tools a server marks read-only run at once; the others ask you first. Streamable HTTP addresses, such as http://192.168.1.177:8931/mcp.").size(11.5).weak());
            let mut remove = None;
            for (i, s) in d.mcp.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut s.enabled, "");
                    ui.add(egui::TextEdit::singleline(&mut s.name).desired_width(90.0).hint_text("name"));
                    let bad = !s.url.is_empty() && Endpoint::parse(&s.url).is_none();
                    let missing = s.url.trim().is_empty();
                    ui.add(egui::TextEdit::singleline(&mut s.url).desired_width(220.0).hint_text(if s.lugosi { "http://lugosi-host:3001" } else { "http://host:port/mcp" }).text_color_opt(bad.then_some(Color32::from_rgb(0xE5, 0x6B, 0x6F)))
                        .background_color(if missing { Color32::from_rgb(0xE5, 0x6B, 0x6F).gamma_multiply(0.25) } else { ui.visuals().extreme_bg_color }));
                    ui.add(egui::TextEdit::singleline(&mut s.key).password(true).desired_width(80.0).hint_text("token"));
                    if ui.small_button("Remove").clicked() { remove = Some(i); }
                });
                if let Some(st) = states.get(i).filter(|s| !s.is_empty()) { ui.label(RichText::new(st).size(11.0).weak()); }
                if s.lugosi {
                    ui.horizontal(|ui| {
                        if ui.small_button("Find Models on the Fleet").on_hover_text("Model servers (Zebra, Ollama, LM Studio...) Lugosi knows on your other machines").clicked() {
                            if let Some(e) = Endpoint::parse(&s.url) { find_fleet = Some((e, mcp_key(s))); }
                        }
                    });
                }
            }
            match &fleet {
                Ok(list) => for m in list {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(if m.online { "\u{25CF}" } else { "\u{25CB}" }).color(if m.online { Color32::from_rgb(0x4A, 0xDE, 0x80) } else { ui.visuals().weak_text_color() }));
                        ui.label(RichText::new(format!("{}  {}", m.name, m.url)).size(12.0));
                        let have = d.providers.iter().any(|p| p.url == m.url);
                        if ui.add_enabled(!have, egui::Button::new(if have { "Added" } else { "Add as Provider" }).small()).clicked() {
                            d.providers.push(store::Provider { name: m.name.clone(), kind: Kind::OpenAi, url: m.url.clone(), key: String::new(), enabled: true });
                        }
                    });
                },
                Err(e) => { ui.label(RichText::new(e).size(11.5).color(Color32::from_rgb(0xF5, 0x9E, 0x0B))); }
            }
            if let Some(i) = remove { d.mcp.remove(i); }
            ui.horizontal(|ui| {
                if ui.button("Add Tool Server").clicked() { d.mcp.push(store::McpServer { enabled: true, ..Default::default() }); }
                if !d.mcp.iter().any(|m| m.lugosi) && ui.button("Add Lugosi").on_hover_text("Your Lugosi fleet control plane: its devices and jobs as tools, and model servers on your other machines").clicked() {
                    d.mcp.push(store::McpServer { name: "lugosi".into(), enabled: true, lugosi: true, ..Default::default() });
                }
                let mut shared = d.mcp.iter().any(|m| m.name == store::KALEIDOSCOPE);
                if ui.checkbox(&mut shared, "Shared browsing in Kaleidoscope").on_hover_text("Vegavis may open, read and use a Kaleidoscope tab you can watch, and hands it to you for logins and CAPTCHAs. Kaleidoscope's \"Let Vegavis use this window\" must be on too.").changed() {
                    if shared { d.mcp.push(store::McpServer { name: store::KALEIDOSCOPE.into(), url: store::KALEIDOSCOPE_URL.into(), key: String::new(), enabled: true, lugosi: false }); pair = true; }
                    else { d.mcp.retain(|m| m.name != store::KALEIDOSCOPE); self.pairing.clear(); }
                }
            });
            if let Some(k) = d.mcp.iter().find(|m| m.name == store::KALEIDOSCOPE) {
                ui.horizontal(|ui| {
                    let paired = !k.key.is_empty();
                    let asking = self.pairing.ends_with('\u{2026}');
                    if !paired {
                        egui::Frame::new().stroke(Stroke::new(1.5, Color32::from_rgb(0xE5, 0x6B, 0x6F))).corner_radius(4.0).show(ui, |ui| {
                            if ui.add_enabled(!asking, egui::Button::new("Pair With Kaleidoscope")).on_hover_text("Kaleidoscope asks you to allow Vegavis once; the pairing lasts").clicked() { pair = true; }
                        });
                    } else if ui.add_enabled(!asking, egui::Button::new("Pair Again").small()).clicked() { pair = true; }
                    let note = if !self.pairing.is_empty() { self.pairing.as_str() } else if paired { "Paired." } else { "Not paired yet." };
                    ui.label(RichText::new(note).size(11.5).weak());
                });
            }
            ui.separator();
            ui.label(RichText::new("Voice").strong());
            ui.label(RichText::new("Talk asks out loud and Vegavis reads its answer back. Any provider with OpenAI's audio API works: OpenAI, Groq, a local whisper.cpp or Speaches server.").size(11.5).weak());
            egui::Grid::new("voice").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                let red = Color32::from_rgb(0xE5, 0x6B, 0x6F).gamma_multiply(0.25);
                ui.label("Provider");
                let names: Vec<String> = d.providers.iter().filter(|p| p.enabled && p.kind == Kind::OpenAi).map(|p| p.name.clone()).collect();
                let missing = !names.contains(&d.voice_provider);
                let shown = if d.voice_provider.is_empty() { "Choose\u{2026}".to_string() } else { d.voice_provider.clone() };
                egui::Frame::new().fill(if missing { red } else { Color32::TRANSPARENT }).stroke(if missing { Stroke::new(1.5, Color32::from_rgb(0xE5, 0x6B, 0x6F)) } else { Stroke::NONE }).corner_radius(4.0).show(ui, |ui| {
                    egui::ComboBox::from_id_salt("voice_provider").selected_text(shown).width(220.0).show_ui(ui, |ui| {
                        if names.is_empty() { ui.label("Add an OpenAI-style provider above first."); }
                        for n in &names { ui.selectable_value(&mut d.voice_provider, n.clone(), n); }
                    });
                });
                ui.end_row();
                let field = |ui: &mut egui::Ui, label: &str, v: &mut String, hint: &str, tip: &str, need: bool| {
                    ui.label(label);
                    let bg = if need && v.trim().is_empty() { red } else { ui.visuals().extreme_bg_color };
                    ui.add(egui::TextEdit::singleline(v).hint_text(hint).desired_width(220.0).background_color(bg)).on_hover_text(tip);
                    ui.end_row();
                };
                field(ui, "Speech to text", &mut d.stt_model, "e.g. whisper-1", "The transcription model, as the provider names it", true);
                field(ui, "Text to speech", &mut d.tts_model, "e.g. tts-1 (empty: silent)", "The speech model, as the provider names it", false);
                field(ui, "Voice", &mut d.voice, "e.g. alloy", "The voice the answer is read in", false);
                field(ui, "Language", &mut d.voice_language, "e.g. en (empty: detect)", "The language you speak, as a two-letter code", false);
            });
            ui.checkbox(&mut d.voice_send, "Send the question as soon as it is written out");
            ui.add_enabled(!d.tts_model.trim().is_empty(), egui::Checkbox::new(&mut d.voice_speak, "Read answers to spoken questions aloud"));
            ui.separator();
            ui.label(RichText::new("Skills").strong());
            ui.label(RichText::new("SKILL.md instructions the model loads for a kind of task, or that you name with @name in a question. Skills made for Claude Code, Codex or LM Studio Bionic work as they are; a project's .claude/skills folder is read too.").size(11.5).weak());
            if skills.is_empty() { ui.label(RichText::new("No skills yet.").size(12.0).weak()); }
            for k in &skills { ui.label(RichText::new(format!("@{}  \u{2014}  {}", k.name, k.description.chars().take(90).collect::<String>())).size(12.0)); }
            if ui.button("Add Skill\u{2026}").on_hover_text("Choose a SKILL.md in Loom").clicked() { import = true; }
            });
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("OK").clicked() { done = Some(true); }
                if ui.button("Cancel").clicked() { done = Some(false); }
            });
        });
        if pair {
            if let Some(w) = &self.worker { w.send(Job::Pair); self.pairing = "Answer Kaleidoscope's card to let Vegavis in\u{2026}".into(); }
        }
        let secrets_changed = secrets != store::secrets();
        if let Some((endpoint, key)) = find_fleet {
            if let Some(w) = &self.worker { w.send(Job::FleetModels { endpoint, key }); self.fleet = Err("Asking Lugosi\u{2026}".into()); }
        }
        if let Some(f) = edit_file { self.soul_editor = Some((f, std::fs::read_to_string(f).unwrap_or_default())); }
        if import {
            if let Some(path) = platform::pick_open() {
                self.status = match store::import_skill(&path) { Ok(n) => format!("Added the skill @{n}."), Err(e) => e };
            }
        }
        match (open, done) {
            (_, Some(true)) => {
                let reconnect = d.endpoint != self.settings.endpoint || d.key != self.settings.key;
                let tools_changed = d.mcp != self.settings.mcp;
                let providers_changed = d.providers != self.settings.providers;
                self.settings = d;
                if tools_changed { self.refresh_mcp(); }
                if let Err(e) = self.settings.save() { self.status = format!("Couldn't keep the settings: {e}"); }
                if reconnect { self.refresh_models(); }
                if providers_changed { self.refresh_providers(); }
                if personas != self.personas {
                    personas.retain(|p| !p.name.trim().is_empty());
                    for p in &mut personas { p.name = p.name.trim().into(); }
                    if let Err(e) = store::save_personas(&personas) { self.status = format!("Couldn't keep the personas: {e}"); }
                    self.personas = personas;
                }
                if secrets_changed {
                    let keep: Vec<_> = secrets.into_iter().filter(|s| !s.name.trim().is_empty()).map(|mut s| { s.name = s.name.trim().replace(' ', "_"); s }).collect();
                    if let Err(e) = store::save_secrets(&keep) { self.status = format!("Couldn't keep the secrets: {e}"); }
                }
            }
            (false, _) | (_, Some(false)) => {}
            (true, None) => { self.draft_settings = Some(d); self.draft_secrets = Some(secrets); self.draft_personas = Some(personas); }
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
                egui::CollapsingHeader::new(RichText::new("Thoughts").size(12.5).color(p.dim)).id_salt(("think", m.at, m.reasoning.len(), m.content.len(), m.tool_calls.first().map(|c| c.id.as_str()))).show(ui, |ui| {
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
                    let shows_diff = matches!(c.name.as_str(), "edit_file" | "write_file" | "remember" | "forget" | "update_soul" | "set_name") && result.is_some_and(|r| r.content.contains(": +"));
                    egui::CollapsingHeader::new(head).id_salt(("tool", c.id.as_str())).default_open(shows_diff).show(ui, |ui| {
                        if !shows_diff { ui.label(RichText::new(&c.arguments).monospace().size(11.5).color(p.dim)); }
                        if let Some(r) = result {
                            if shows_diff { unified_view(ui, &r.content, p); }
                            else { ui.separator(); ui.label(RichText::new(r.content.chars().take(4000).collect::<String>()).monospace().size(11.5)); }
                        }
                    });
                });
                ui.add_space(4.0);
            }
        });
    });
}

/// What shows while the model reads the question, before its first word.
fn waiting_text(waited: f64, local_cpu: bool) -> String {
    let dots = "\u{25CF} \u{25CF} \u{25CF}";
    if waited < 3.0 { return dots.into(); }
    let s = waited as u64;
    let clock = if s < 60 { format!("{s} s") } else { format!("{} min {:02} s", s / 60, s % 60) };
    if local_cpu && s >= 15 {
        format!("{dots}   Reading your message\u{2026} {clock}. The model runs on this computer's processor, so the first words of an answer can take a few minutes.")
    } else {
        format!("{dots}   Reading your message\u{2026} {clock}")
    }
}

/// A server address that is this computer.
fn is_this_computer(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]" | "0.0.0.0")
}

/// The tools a chat offers the model: its own list, plus the project tools for chats
/// made before they existed.
fn chat_tools(chat: &Chat) -> Vec<String> {
    let mut v = chat.tools.clone();
    if v.iter().any(|t| t == "write_file") {
        for t in ["search_files", "edit_file", "qlue", "qlue_write", "delegate", "use_skill", "remember", "forget", "update_soul", "set_name", "create_routine", "list_routines", "cancel_routine", "notify", "web_search", "web_fetch", "http_request", "list_secrets"] { if !v.iter().any(|x| x == t) { v.push(t.into()); } }
    }
    v
}

/// The change an `edit_file` or `write_file` call would make, for the approval card.
fn proposed_diff(root: &str, name: &str, args: &str) -> Option<Result<Vec<edit::DiffLine>, String>> {
    if !matches!(name, "edit_file" | "write_file") { return None; }
    let a = tools::arguments(args).ok()?;
    let p = match confined(root, a.str_of("path"), name == "write_file") { Ok(p) => p, Err(e) => return Some(Err(e)) };
    let before = std::fs::read_to_string(&p).ok();
    Some(match name {
        "write_file" => Ok(edit::diff(before.as_deref().unwrap_or(""), a.str_of("content"))),
        _ => match before {
            None => Err(format!("{} can't be read.", a.str_of("path"))),
            Some(b) => edit::apply_edit(&b, a.str_of("old_text"), a.str_of("new_text"), a.get("replace_all").and_then(|v| v.as_bool()).unwrap_or(false))
                .map(|(after, _)| edit::diff(&b, &after)),
        },
    })
}

const ADDED_BG: Color32 = Color32::from_rgba_premultiplied(0x16, 0x3d, 0x24, 0xc0);
const REMOVED_BG: Color32 = Color32::from_rgba_premultiplied(0x4a, 0x1a, 0x1e, 0xc0);

/// One diff line in a monospace row: green for added, red for removed.
fn diff_row(ui: &mut egui::Ui, mark: char, number: Option<usize>, text: &str, p: &Palette, size: f32) {
    let (bg, ink) = match mark { '+' => (ADDED_BG, Color32::from_rgb(0x86, 0xEF, 0xAC)), '-' => (REMOVED_BG, Color32::from_rgb(0xFC, 0xA5, 0xA5)), _ => (Color32::TRANSPARENT, p.dim) };
    egui::Frame::new().fill(bg).inner_margin(egui::Margin::symmetric(6, 0)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let n = number.map(|n| format!("{n:>4} ")).unwrap_or_else(|| "     ".into());
        ui.label(RichText::new(format!("{n}{mark} {text}")).monospace().size(size).color(ink));
    });
}

/// A diff with its changes and two lines around each, for the approval card.
fn diff_view(ui: &mut egui::Ui, d: &[edit::DiffLine], p: &Palette, size: f32) {
    let (add, del) = edit::counts(d);
    ui.label(RichText::new(format!("+{add}  \u{2212}{del}")).size(size).color(p.dim));
    egui::ScrollArea::vertical().max_height(320.0).id_salt("diff").show(ui, |ui| {
        for l in edit::hunks(d, 2) {
            match l {
                None => { ui.label(RichText::new("     \u{22EF}").monospace().size(size).color(p.dim)); }
                Some(l) => diff_row(ui, match l.change { Change::Added => '+', Change::Removed => '-', Change::Same => ' ' }, Some(l.line), &l.text, p, size),
            }
        }
    });
}

/// The diff text a file tool answered with (`edit::unified`), coloured.
fn unified_view(ui: &mut egui::Ui, text: &str, p: &Palette) {
    for (i, l) in text.lines().take(200).enumerate() {
        if i == 0 { ui.label(RichText::new(l).size(11.5).strong()); continue; }
        let mut c = l.chars();
        let mark = c.next().unwrap_or(' ');
        if l == "..." || !matches!(mark, '+' | '-' | ' ') { ui.label(RichText::new(l).monospace().size(11.5).color(p.dim)); continue; }
        diff_row(ui, mark, None, c.as_str(), p, 11.5);
    }
}

/// `search_files` over a folder: at most 2,000 files and 200 hits, skipping build output
/// and links. Paths are shown relative to `root`.
fn search_dir(dir: &std::path::Path, root: &str, pattern: &str, out: &mut Vec<String>, files: &mut usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if out.len() >= 200 || *files >= 2000 { return; }
        let Ok(t) = e.file_type() else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if t.is_symlink() { continue; }
        if t.is_dir() { if !edit::skip_folder(&name) { search_dir(&e.path(), root, pattern, out, files); } continue; }
        *files += 1;
        let Ok(bytes) = std::fs::read(e.path()) else { continue };
        if bytes.len() > 1 << 20 || bytes.contains(&0) { continue; }
        let text = String::from_utf8_lossy(&bytes);
        let full = e.path().to_string_lossy().into_owned();
        let shown = full.strip_prefix(root).unwrap_or(&full).trim_start_matches('/').to_string();
        for h in edit::search(&text, pattern, 200 - out.len()) { out.push(format!("{shown}:{}: {}", h.line, h.text)); }
    }
}

/// `rel` inside the tools' folder `root`, refusing any path through a symbolic link (one
/// could point outside it). `create`: the last parts may not exist yet.
fn confined(root: &str, rel: &str, create: bool) -> Result<String, String> {
    let rel = tools::safe_path(rel)?;
    let mut at = std::path::PathBuf::from(root);
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.file_type().is_symlink() => return Err(format!("{rel} goes through a link; file tools stay inside their folder.")),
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

/// "5 min", "3 h", "2 days".
fn short_wait(secs: u64) -> String {
    let m = secs.div_ceil(60);
    if m < 60 { format!("{m} min") } else if m < 48 * 60 { format!("{} h", m.div_ceil(60)) } else { format!("{} days", m / (24 * 60)) }
}

/// A model's name as people read it: no folders or `.gguf`, and no file hashes
/// (Ollama's blobs are `sha256-<64 hex>`).
fn model_name(id: &str) -> String {
    let base = id.rsplit(['/', '\\']).next().unwrap_or(id);
    let base = base.strip_suffix(".gguf").unwrap_or(base);
    let hex = base.strip_prefix("sha256-").or_else(|| base.strip_prefix("sha256:")).unwrap_or(base);
    if hex.len() >= 32 && hex.chars().all(|c| c.is_ascii_hexdigit()) { "Zebra's model".into() } else { base.into() }
}

/// A typed server address as a full one: `192.168.1.177` -> `http://192.168.1.177:8080/v1`.
fn server_url(typed: &str) -> String {
    let t = typed.trim().trim_end_matches('/');
    let (scheme, rest) = t.split_once("://").unwrap_or(("http", t));
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/v1".into()));
    // Zebra's port unless one is given (https keeps its own).
    let host = if scheme != "http" || host.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) { host.to_string() } else { format!("{host}:8080") };
    format!("{scheme}://{host}{path}")
}

/// A tool server's token (Kaleidoscope's comes from pairing).
fn mcp_key(s: &store::McpServer) -> String { s.key.clone() }

// ---------------------------------------------------------------------------
// Structured slash-command parser, autocomplete hints & dispatcher
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlashKind {
    Explain,
    Fix,
    Summarize,
    Run,
    Clear,
    Export,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlashSpec {
    pub kind: SlashKind,
    pub name: &'static str,
    pub usage: &'static str,
    pub description: &'static str,
}

pub const SLASH_COMMANDS: [SlashSpec; 6] = [
    SlashSpec {
        kind: SlashKind::Explain,
        name: "/explain",
        usage: "/explain <code or topic>",
        description: "Explain code, errors, or concepts step by step",
    },
    SlashSpec {
        kind: SlashKind::Fix,
        name: "/fix",
        usage: "/fix <code or bug>",
        description: "Diagnose and propose a targeted fix",
    },
    SlashSpec {
        kind: SlashKind::Summarize,
        name: "/summarize",
        usage: "/summarize [text]",
        description: "Summarize the provided text or recent messages",
    },
    SlashSpec {
        kind: SlashKind::Run,
        name: "/run",
        usage: "/run <command>",
        description: "Run a Spindle/Qlue command with consent and report output",
    },
    SlashSpec {
        kind: SlashKind::Clear,
        name: "/clear",
        usage: "/clear",
        description: "Clear the current conversation history",
    },
    SlashSpec {
        kind: SlashKind::Export,
        name: "/export",
        usage: "/export [file.md]",
        description: "Export the current conversation as Markdown",
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashCommand {
    pub kind: SlashKind,
    pub args: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlashAction {
    Prompt(String),
    ClearChat,
    ExportMarkdown { filename: String, markdown: String },
}

/// Parses a structured slash command if `input` starts with a known `/command`.
pub fn parse_slash_command(input: &str) -> Option<SlashCommand> {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let (head, rest) = match trimmed.find(char::is_whitespace) {
        Some(i) => (&trimmed[..i], trimmed[i..].trim()),
        None => (trimmed, ""),
    };
    let spec = SLASH_COMMANDS
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(head))?;
    Some(SlashCommand {
        kind: spec.kind,
        args: rest.to_string(),
    })
}

/// Returns slash-command autocomplete hints for the current composer text.
/// Active only when the composer starts with `/` and has no whitespace yet.
pub fn slash_autocomplete(composer: &str) -> Vec<&'static SlashSpec> {
    let trimmed = composer.trim_start();
    if !trimmed.starts_with('/') || trimmed.contains(char::is_whitespace) {
        return Vec::new();
    }
    let needle = trimmed.to_ascii_lowercase();
    SLASH_COMMANDS
        .iter()
        .filter(|s| s.name.starts_with(&needle))
        .collect()
}

/// Formats a Vegavis `Chat` as a portable Markdown transcript.
pub fn export_chat_markdown(chat: &Chat) -> String {
    let mut out = String::new();
    let title = if chat.title.is_empty() { "Vegavis Conversation" } else { &chat.title };
    out.push_str(&format!("# {title}\n\n"));
    for m in &chat.messages {
        let speaker = match m.role {
            Role::User => "User",
            Role::Assistant => "Vegavis",
            Role::System => "System",
            Role::Tool => "Tool",
        };
        out.push_str(&format!("## {speaker}\n\n{}\n\n", m.content.trim()));
    }
    out
}

/// Dispatches a parsed slash command into a concrete Vegavis action.
pub fn dispatch_slash_command(cmd: &SlashCommand, chat_markdown: Option<&str>) -> SlashAction {
    match cmd.kind {
        SlashKind::Explain => {
            if cmd.args.is_empty() {
                SlashAction::Prompt("Explain the previous response clearly and concisely.".into())
            } else {
                SlashAction::Prompt(format!("Explain the following clearly and concisely:\n\n{}", cmd.args))
            }
        }
        SlashKind::Fix => {
            if cmd.args.is_empty() {
                SlashAction::Prompt("Find and fix any issues in the code above.".into())
            } else {
                SlashAction::Prompt(format!("Identify and fix any bugs or issues in the following:\n\n{}", cmd.args))
            }
        }
        SlashKind::Summarize => {
            if cmd.args.is_empty() {
                SlashAction::Prompt("Summarize this conversation into concise bullet points.".into())
            } else {
                SlashAction::Prompt(format!("Summarize the key points concisely:\n\n{}", cmd.args))
            }
        }
        SlashKind::Run => {
            if cmd.args.is_empty() {
                SlashAction::Prompt("Tell me what command you would like me to run.".into())
            } else {
                SlashAction::Prompt(format!("Run the following command using the shell tool and report the result:\n\n```sh\n{}\n```", cmd.args))
            }
        }
        SlashKind::Clear => SlashAction::ClearChat,
        SlashKind::Export => {
            let filename = if cmd.args.is_empty() {
                "vegavis-export.md".into()
            } else if cmd.args.ends_with(".md") {
                cmd.args.clone()
            } else {
                format!("{}.md", cmd.args)
            };
            let markdown = chat_markdown.unwrap_or("# Vegavis Conversation\n").to_string();
            SlashAction::ExportMarkdown { filename, markdown }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn model_names() {
        assert_eq!(super::model_name("sha256-6a0746a1ec1aef3e7ec53868f220ff6e389f6f8ef87a01d77c96807de94ca2aa"), "Zebra's model");
        assert_eq!(super::model_name("/models/unsloth--Qwen3-8B-Q4_K_M.gguf"), "unsloth--Qwen3-8B-Q4_K_M");
        assert_eq!(super::model_name("qwen3-8b-q4_k_m"), "qwen3-8b-q4_k_m");
    }

    #[test]
    fn typed_server_addresses() {
        assert_eq!(super::server_url("192.168.1.177"), "http://192.168.1.177:8080/v1");
        assert_eq!(super::server_url(" 192.168.1.177:11434 "), "http://192.168.1.177:11434/v1");
        assert_eq!(super::server_url("https://api.example.com/v1/"), "https://api.example.com/v1");
        assert_eq!(super::server_url("mac.local:1234/api/v1"), "http://mac.local:1234/api/v1");
    }

    #[test]
    fn slash_command_parser_autocomplete_and_dispatcher() {
        use super::{dispatch_slash_command, parse_slash_command, slash_autocomplete, SlashAction, SlashKind};

        assert_eq!(slash_autocomplete("/").len(), 6);
        let ex: Vec<&str> = slash_autocomplete("/ex").into_iter().map(|s| s.name).collect();
        assert_eq!(ex, vec!["/explain", "/export"]);
        assert!(slash_autocomplete("/explain something").is_empty());
        assert!(slash_autocomplete("hello").is_empty());

        let c = parse_slash_command("/explain fn foo() {}").unwrap();
        assert_eq!(c.kind, SlashKind::Explain);
        assert_eq!(c.args, "fn foo() {}");
        match dispatch_slash_command(&c, None) {
            SlashAction::Prompt(p) => assert!(p.contains("Explain") && p.contains("fn foo() {}")),
            other => panic!("expected Prompt, got {:?}", other),
        }

        let fix = parse_slash_command("/FIX off-by-one").unwrap();
        assert_eq!(fix.kind, SlashKind::Fix);
        assert!(matches!(dispatch_slash_command(&fix, None), SlashAction::Prompt(p) if p.contains("off-by-one")));

        let sum = parse_slash_command("/summarize").unwrap();
        assert_eq!(sum.kind, SlashKind::Summarize);
        assert!(matches!(dispatch_slash_command(&sum, None), SlashAction::Prompt(p) if p.contains("Summarize")));

        let run = parse_slash_command("/run ls -la").unwrap();
        assert_eq!(run.kind, SlashKind::Run);
        assert!(matches!(dispatch_slash_command(&run, None), SlashAction::Prompt(p) if p.contains("ls -la")));

        let clr = parse_slash_command("/clear").unwrap();
        assert_eq!(dispatch_slash_command(&clr, None), SlashAction::ClearChat);

        let exp = parse_slash_command("/export notes").unwrap();
        assert_eq!(
            dispatch_slash_command(&exp, Some("# Chat\n")),
            SlashAction::ExportMarkdown {
                filename: "notes.md".into(),
                markdown: "# Chat\n".into(),
            }
        );

        assert!(parse_slash_command("/unknown cmd").is_none());
    }
}
