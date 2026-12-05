// SPDX-License-Identifier: GPL-3.0-only
//! What Vegavis keeps in its own folder: every chat (`chats/<id>.vegavis`, written after
//! each answer, so nothing is lost when the window closes) and the settings.
use vegavis_core::chat::Chat;
use vegavis_core::file;
use vegavis_core::json::{self, obj, Value};
use vegavis_core::provider::Kind;

pub const CHATS: &str = "chats";
const SETTINGS: &str = "settings.json";

/// Kaleidoscope's agent control (docs/vegavis/KALEIDOSCOPE_AGENT_CONTROL.md): a tool
/// server on this computer while the person lets Vegavis use a tab. Vegavis pairs once
/// (Kaleidoscope asks the person) and keeps the token in its own settings.
pub const KALEIDOSCOPE: &str = "kaleidoscope";
pub const KALEIDOSCOPE_URL: &str = "http://127.0.0.1:9223/mcp";
pub const KALEIDOSCOPE_PAIR: &str = "http://127.0.0.1:9223/pair";

/// A Model Context Protocol tool server (Streamable HTTP).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct McpServer {
    pub name: String,
    pub url: String,
    pub key: String,
    pub enabled: bool,
    /// A Lugosi control plane (its own tool API at `url`, vegavis-core `lugosi`) rather
    /// than an MCP server.
    pub lugosi: bool,
}

/// Somewhere else answers can come from: another server, a cloud service. Zebra on
/// this computer (or the Mac) is found by itself and needs no entry.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Provider { pub name: String, pub kind: Kind, pub url: String, pub key: String, pub enabled: bool }

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Providers each chat may pick from, besides the server found by itself.
    pub providers: Vec<Provider>,
    /// Tool servers whose tools every chat may use.
    pub mcp: Vec<McpServer>,
    /// The server: Zebra's `zebra serve` by default.
    pub endpoint: String,
    pub key: String,
    /// The model new chats start with ("" = the server's default).
    pub model: String,
    pub system: String,
    pub temperature: f32,
    pub max_tokens: u32,
    /// Text size in points.
    pub text_size: f32,
    /// Local time's minutes from UTC, for daily routines; None until the person sets it.
    pub utc_offset: Option<i32>,
    /// This computer's graphics and main memory in GB, for the model hub's fit check;
    /// None until the person enters them.
    pub vram_gb: Option<f32>,
    pub ram_gb: Option<f32>,
    /// The context Zebra is started with from the model hub, in tokens.
    pub context: u32,
    /// Voice: the provider (by name) whose audio API turns speech into text and back,
    /// its models ("" = off), the voice, the language spoken ("" = detect).
    pub voice_provider: String,
    pub stt_model: String,
    pub tts_model: String,
    pub voice: String,
    pub voice_language: String,
    /// Send the question as soon as it is written out; read answers to spoken questions aloud.
    pub voice_send: bool,
    pub voice_speak: bool,
    /// The `.soma` bundle folder the Soma window opens ("" = none yet).
    pub soma: String,
}

/// Zebra's `zebra serve` on this computer.
pub const DEFAULT_ENDPOINT: &str = "http://127.0.0.1:8080/v1";

impl Default for Settings {
    fn default() -> Self {
        Settings {
            providers: Vec::new(), mcp: Vec::new(), endpoint: DEFAULT_ENDPOINT.into(), key: String::new(), model: String::new(),
            system: vegavis_core::chat::DEFAULT_SYSTEM.into(), temperature: 0.7, max_tokens: 4096, text_size: 14.5, utc_offset: None,
            vram_gb: None, ram_gb: None, context: 8192,
            voice_provider: String::new(), stt_model: String::new(), tts_model: String::new(), voice: String::new(), voice_language: String::new(), voice_send: true, voice_speak: true, soma: String::new(),
        }
    }
}

impl Settings {
    pub fn load() -> Settings {
        let d = Settings::default();
        let Ok(text) = std::fs::read_to_string(SETTINGS) else { return d };
        let Ok(v) = json::parse(&text) else { return d };
        let s = |k: &str, def: &str| v.get(k).and_then(Value::as_str).unwrap_or(def).to_string();
        let mcp = v.get("mcp").and_then(Value::as_array).map(|a| a.iter().map(|m| McpServer {
            name: m.str_of("name").into(), url: m.str_of("url").into(), key: m.str_of("key").into(),
            enabled: m.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            lugosi: m.str_of("kind") == "lugosi",
        }).collect()).unwrap_or_default();
        let providers = v.get("providers").and_then(Value::as_array).map(|a| a.iter().map(|p| Provider {
            name: p.str_of("name").into(), kind: Kind::from_name(p.str_of("kind")), url: p.str_of("url").into(), key: p.str_of("key").into(),
            enabled: p.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        }).collect()).unwrap_or_default();
        Settings {
            providers, mcp, endpoint: s("endpoint", &d.endpoint), key: s("key", ""), model: s("model", ""), system: s("system", &d.system),
            temperature: v.get("temperature").and_then(Value::as_f64).map(|x| x as f32).unwrap_or(d.temperature),
            max_tokens: v.get("max_tokens").and_then(Value::as_u64).map(|x| x as u32).unwrap_or(d.max_tokens),
            text_size: v.get("text_size").and_then(Value::as_f64).map(|x| (x as f32).clamp(10.0, 24.0)).unwrap_or(d.text_size),
            utc_offset: v.get("utc_offset").and_then(Value::as_f64).map(|x| (x as i32).clamp(-14 * 60, 14 * 60)),
            vram_gb: v.get("vram_gb").and_then(Value::as_f64).map(|x| x as f32).filter(|x| *x > 0.0),
            ram_gb: v.get("ram_gb").and_then(Value::as_f64).map(|x| x as f32).filter(|x| *x > 0.0),
            context: v.get("context").and_then(Value::as_u64).map(|x| (x as u32).clamp(2048, 262_144)).unwrap_or(d.context),
            voice_provider: s("voice_provider", ""), stt_model: s("stt_model", ""), tts_model: s("tts_model", ""), voice: s("voice", ""), voice_language: s("voice_language", ""),
            voice_send: v.get("voice_send").and_then(Value::as_bool).unwrap_or(d.voice_send),
            voice_speak: v.get("voice_speak").and_then(Value::as_bool).unwrap_or(d.voice_speak),
            soma: s("soma", ""),
        }
    }
    pub fn save(&self) -> Result<(), String> {
        let v = obj([
            ("endpoint", self.endpoint.as_str().into()), ("key", self.key.as_str().into()), ("model", self.model.as_str().into()),
            ("system", self.system.as_str().into()), ("temperature", self.temperature.into()), ("max_tokens", self.max_tokens.into()),
            ("text_size", self.text_size.into()),
            ("utc_offset", match self.utc_offset { Some(o) => Value::from(o as f64), None => Value::Null }),
            ("vram_gb", self.vram_gb.map_or(Value::Null, Value::from)), ("ram_gb", self.ram_gb.map_or(Value::Null, Value::from)),
            ("context", self.context.into()),
            ("voice_provider", self.voice_provider.as_str().into()), ("stt_model", self.stt_model.as_str().into()), ("tts_model", self.tts_model.as_str().into()),
            ("voice", self.voice.as_str().into()), ("voice_language", self.voice_language.as_str().into()),
            ("voice_send", self.voice_send.into()), ("voice_speak", self.voice_speak.into()),
            ("soma", self.soma.as_str().into()),
            ("providers", Value::Array(self.providers.iter().map(|p| obj([("name", p.name.as_str().into()), ("kind", p.kind.name().into()), ("url", p.url.as_str().into()), ("key", p.key.as_str().into()), ("enabled", p.enabled.into())])).collect())),
            ("mcp", Value::Array(self.mcp.iter().map(|m| obj([("name", m.name.as_str().into()), ("url", m.url.as_str().into()), ("key", m.key.as_str().into()), ("enabled", m.enabled.into()), ("kind", (if m.lugosi { "lugosi" } else { "mcp" }).into())])).collect())),
        ]);
        std::fs::write(SETTINGS, v.to_json()).map_err(|e| e.to_string())
    }
}

/// One chat in the sidebar.
pub struct Entry {
    pub chat: Chat,
    /// Its file in Vegavis's own folder.
    pub id: u64,
    /// The file the person saved it to or opened it from (Loom path), if any.
    pub path: Option<String>,
    /// Changed since it was last saved to `path`.
    pub unsaved: bool,
    /// Last change, for ordering.
    pub touched: u64,
}

impl Entry {
    pub fn library_file(&self) -> String { format!("{CHATS}/{}.{}", self.id, file::EXTENSION) }
    /// Writes the chat to Vegavis's own folder.
    pub fn keep(&self) {
        let _ = std::fs::create_dir_all(CHATS);
        if let Err(e) = std::fs::write(self.library_file(), file::save(&self.chat)) {
            eprintln!("[vegavis.keep] {e}");
        }
    }
    pub fn forget(&self) { let _ = std::fs::remove_file(self.library_file()); }
}

/// Every chat kept in the own folder, newest first.
pub fn library() -> Vec<Entry> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir(CHATS) else { return out };
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".vegavis").and_then(|n| n.parse::<u64>().ok()) else { continue };
        let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
        let Ok(chat) = file::load(&text) else { continue };
        let touched = chat.messages.iter().map(|m| m.at).max().unwrap_or(chat.created).max(chat.created);
        out.push(Entry { chat, id, path: None, unsaved: false, touched });
    }
    out.sort_by(|a, b| b.touched.cmp(&a.touched).then(b.id.cmp(&a.id)));
    out
}

/// Skills (SKILL.md, the Agent Skills format): Vegavis's own `skills/<name>/SKILL.md`,
/// then a project's `.claude/skills`, `.agents/skills` and `skills` folders, so skills
/// written for Claude Code, Codex or LM Studio Bionic work as they are.
pub fn skills(project: &str) -> Vec<vegavis_core::skills::Skill> {
    let mut roots = vec![SKILLS.to_string()];
    if !project.is_empty() { for sub in [".claude/skills", ".agents/skills", "skills"] { roots.push(format!("{project}/{sub}")); } }
    let mut out: Vec<vegavis_core::skills::Skill> = Vec::new();
    for root in roots {
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        let mut dirs: Vec<_> = rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).collect();
        dirs.sort_by_key(|e| e.file_name());
        for d in dirs {
            let path = d.path().join("SKILL.md");
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let k = vegavis_core::skills::parse(&text, &d.file_name().to_string_lossy(), &path.to_string_lossy());
            if !k.name.is_empty() && !out.iter().any(|o| o.name == k.name) { out.push(k); }
        }
    }
    out
}

/// Vegavis's own skills folder.
pub const SKILLS: &str = "skills";

/// Copies a SKILL.md the person chose into `skills/<name>/SKILL.md`; the skill's name.
pub fn import_skill(path: &str) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("Can't read {path}: {e}"))?;
    let folder = std::path::Path::new(path).parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "skill".into());
    let k = vegavis_core::skills::parse(&text, &folder, path);
    if k.name.is_empty() { return Err("That file has no skill name.".into()); }
    let dir = format!("{SKILLS}/{}", k.name);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(format!("{dir}/SKILL.md"), text).map_err(|e| e.to_string())?;
    Ok(k.name)
}

/// Vegavis's soul and memory files (in its own folder), made with their defaults the
/// first time so the person can find and edit them.
pub fn soul() -> vegavis_core::soul::Soul {
    for f in vegavis_core::soul::FILES {
        if std::fs::metadata(f).is_err() { let _ = std::fs::write(f, vegavis_core::soul::default_text(f)); }
    }
    vegavis_core::soul::Soul::read(|f| std::fs::read_to_string(f).ok())
}

/// Routines (standing goals), kept in `routines.json`.
const ROUTINES: &str = "routines.json";

pub fn routines() -> Vec<vegavis_core::routine::Routine> {
    let Ok(text) = std::fs::read_to_string(ROUTINES) else { return Vec::new() };
    let Ok(v) = json::parse(&text) else { return Vec::new() };
    v.as_array().map(|a| a.iter().filter_map(vegavis_core::routine::Routine::from_value).collect()).unwrap_or_default()
}

pub fn save_routines(list: &[vegavis_core::routine::Routine]) {
    let v = Value::Array(list.iter().map(|r| r.to_value()).collect());
    if let Err(e) = std::fs::write(ROUTINES, v.to_json()) { eprintln!("[vegavis.routines] {e}"); }
}

/// The person's secrets (vegavis-core `vault`), kept in Vegavis's own folder, which
/// only Vegavis can read; never in chats or settings.
const SECRETS: &str = "secrets.json";

pub fn secrets() -> Vec<vegavis_core::vault::Secret> {
    let Ok(text) = std::fs::read_to_string(SECRETS) else { return Vec::new() };
    let Ok(v) = json::parse(&text) else { return Vec::new() };
    v.as_array().map(|a| a.iter().map(|s| vegavis_core::vault::Secret {
        name: s.str_of("name").into(),
        hosts: s.get("hosts").and_then(Value::as_array).map(|h| h.iter().filter_map(Value::as_str).map(String::from).collect()).unwrap_or_default(),
        value: s.str_of("value").into(),
    }).collect()).unwrap_or_default()
}

pub fn save_secrets(list: &[vegavis_core::vault::Secret]) -> Result<(), String> {
    let v = Value::Array(list.iter().map(|s| obj([
        ("name", s.name.as_str().into()),
        ("hosts", Value::Array(s.hosts.iter().map(|h| h.as_str().into()).collect())),
        ("value", s.value.as_str().into()),
    ])).collect());
    std::fs::write(SECRETS, v.to_json()).map_err(|e| e.to_string())
}

/// Personas (vegavis-core `persona`), kept in `personas.json`; the defaults the first time.
const PERSONAS: &str = "personas.json";

pub fn personas() -> Vec<vegavis_core::persona::Persona> {
    let Ok(text) = std::fs::read_to_string(PERSONAS) else { return vegavis_core::persona::defaults() };
    let Ok(v) = json::parse(&text) else { return vegavis_core::persona::defaults() };
    v.as_array().map(|a| a.iter().filter_map(vegavis_core::persona::Persona::from_value).collect()).unwrap_or_default()
}

pub fn save_personas(list: &[vegavis_core::persona::Persona]) -> Result<(), String> {
    std::fs::write(PERSONAS, Value::Array(list.iter().map(|p| p.to_value()).collect()).to_json()).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Conversation full-text search
// ---------------------------------------------------------------------------

/// One full-text search hit inside a saved Vegavis conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub entry_id: u64,
    pub title: String,
    pub message_index: Option<usize>,
    pub role: &'static str,
    pub snippet: String,
    pub score: i32,
}

fn role_label(role: vegavis_core::chat::Role) -> &'static str {
    use vegavis_core::chat::Role;
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

fn make_snippet(text: &str, needle_lower: &str, max_chars: usize) -> String {
    let lower = text.to_lowercase();
    let hit_byte = lower.find(needle_lower).unwrap_or(0);
    // Walk back a small window along UTF-8 char boundaries.
    let mut start = hit_byte.saturating_sub(24);
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    let slice = &text[start..];
    let mut out = String::new();
    if start > 0 {
        out.push_str("...");
    }
    let mut count = 0usize;
    for ch in slice.chars() {
        if count >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(if ch == '\n' || ch == '\r' { ' ' } else { ch });
        count += 1;
    }
    out
}

/// Full-text search across conversation titles and message bodies (case-insensitive multi-term AND).
/// Returns hits sorted by relevance score descending, then most recently touched descending.
pub fn search_conversations(entries: &[Entry], query: &str, limit: usize) -> Vec<SearchHit> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if terms.is_empty() || limit == 0 {
        return Vec::new();
    }

    let mut hits: Vec<(u64, SearchHit)> = Vec::new();
    for entry in entries {
        let title_lower = entry.chat.title.to_lowercase();
        let title_all = terms.iter().all(|t| title_lower.contains(t.as_str()));

        let mut best: Option<SearchHit> = None;
        if title_all {
            best = Some(SearchHit {
                entry_id: entry.id,
                title: entry.chat.title.clone(),
                message_index: None,
                role: "title",
                snippet: make_snippet(&entry.chat.title, &terms[0], 96),
                score: 100 + (terms.len() as i32) * 10,
            });
        }

        for (idx, msg) in entry.chat.messages.iter().enumerate() {
            let body_lower = msg.content.to_lowercase();
            let combined_all = terms
                .iter()
                .all(|t| body_lower.contains(t.as_str()) || title_lower.contains(t.as_str()));
            if !combined_all {
                continue;
            }
            let body_hits = terms.iter().filter(|t| body_lower.contains(t.as_str())).count() as i32;
            if body_hits == 0 {
                continue;
            }
            let score = 40 + body_hits * 15 + if title_all { 30 } else { 0 };
            let candidate = SearchHit {
                entry_id: entry.id,
                title: entry.chat.title.clone(),
                message_index: Some(idx),
                role: role_label(msg.role),
                snippet: make_snippet(&msg.content, &terms[0], 96),
                score,
            };
            if best.as_ref().is_none_or(|b| candidate.score > b.score) {
                best = Some(candidate);
            }
        }

        if let Some(hit) = best {
            hits.push((entry.touched, hit));
        }
    }

    hits.sort_by(|a, b| {
        b.1.score
            .cmp(&a.1.score)
            .then_with(|| b.0.cmp(&a.0))
            .then_with(|| a.1.entry_id.cmp(&b.1.entry_id))
    });
    hits.into_iter().take(limit).map(|(_, h)| h).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use vegavis_core::chat::{Message, Role};

    fn sample_entry(id: u64, title: &str, touched: u64, msgs: &[(Role, &str)]) -> Entry {
        let mut chat = Chat::new();
        chat.title = title.into();
        for (role, text) in msgs {
            chat.messages.push(Message::new(*role, *text));
        }
        Entry {
            chat,
            id,
            path: None,
            unsaved: false,
            touched,
        }
    }

    #[test]
    fn searches_conversations_by_title_and_body_with_ranking() {
        let entries = vec![
            sample_entry(1, "Loom Quick Look", 100, &[
                (Role::User, "How does PNG header inspection work?"),
                (Role::Assistant, "Read the IHDR chunk at byte offset 16."),
            ]),
            sample_entry(2, "Tatami Settings", 200, &[
                (Role::User, "Add Tokyo Night and Rose Pine themes."),
                (Role::Assistant, "Updated noir_ui.rs with five system themes."),
            ]),
            sample_entry(3, "General Notes", 150, &[
                (Role::User, "Remember to test quick look on large files."),
            ]),
        ];

        // Multi-term match ranks title+body higher than body-only.
        let hits = search_conversations(&entries, "quick look", 10);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].entry_id, 1);
        assert_eq!(hits[1].entry_id, 3);
        assert!(hits[1].snippet.contains("quick look"));

        // Case-insensitive body search.
        let ihdr = search_conversations(&entries, "ihdr chunk", 10);
        assert_eq!(ihdr.len(), 1);
        assert_eq!(ihdr[0].entry_id, 1);
        assert_eq!(ihdr[0].role, "assistant");
        assert_eq!(ihdr[0].message_index, Some(1));

        // Empty query or zero limit returns empty.
        assert!(search_conversations(&entries, "   ", 10).is_empty());
        assert!(search_conversations(&entries, "look", 0).is_empty());
    }
}
