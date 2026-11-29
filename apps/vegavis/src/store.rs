// SPDX-License-Identifier: GPL-3.0-only
//! What Vegavis keeps in its own folder: every chat (`chats/<id>.vegavis`, written after
//! each answer, so nothing is lost when the window closes) and the settings.
use vegavis_core::chat::Chat;
use vegavis_core::file;
use vegavis_core::json::{self, obj, Value};

pub const CHATS: &str = "chats";
const SETTINGS: &str = "settings.json";

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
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
}

/// Zebra's `zebra serve` on this computer.
pub const DEFAULT_ENDPOINT: &str = "http://127.0.0.1:8080/v1";

impl Default for Settings {
    fn default() -> Self {
        Settings {
            endpoint: DEFAULT_ENDPOINT.into(), key: String::new(), model: String::new(),
            system: vegavis_core::chat::DEFAULT_SYSTEM.into(), temperature: 0.7, max_tokens: 4096, text_size: 14.5,
        }
    }
}

impl Settings {
    pub fn load() -> Settings {
        let d = Settings::default();
        let Ok(text) = std::fs::read_to_string(SETTINGS) else { return d };
        let Ok(v) = json::parse(&text) else { return d };
        let s = |k: &str, def: &str| v.get(k).and_then(Value::as_str).unwrap_or(def).to_string();
        Settings {
            endpoint: s("endpoint", &d.endpoint), key: s("key", ""), model: s("model", ""), system: s("system", &d.system),
            temperature: v.get("temperature").and_then(Value::as_f64).map(|x| x as f32).unwrap_or(d.temperature),
            max_tokens: v.get("max_tokens").and_then(Value::as_u64).map(|x| x as u32).unwrap_or(d.max_tokens),
            text_size: v.get("text_size").and_then(Value::as_f64).map(|x| (x as f32).clamp(10.0, 24.0)).unwrap_or(d.text_size),
        }
    }
    pub fn save(&self) -> Result<(), String> {
        let v = obj([
            ("endpoint", self.endpoint.as_str().into()), ("key", self.key.as_str().into()), ("model", self.model.as_str().into()),
            ("system", self.system.as_str().into()), ("temperature", self.temperature.into()), ("max_tokens", self.max_tokens.into()),
            ("text_size", self.text_size.into()),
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
