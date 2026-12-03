// SPDX-License-Identifier: GPL-3.0-only
//! The network side, on its own thread so the window never waits: it takes jobs
//! (a chat request, a model list) and sends back each streamed payload as it arrives.
//! Connections are SexOS TCP through `std::net` (sex-std), with TLS from SexOS's network
//! service for https providers, or the host's TCP on a PC.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use vegavis_core::backend::{Backend, Connector, Flow, HttpBackend, Transport};
use vegavis_core::http::Endpoint;
use vegavis_core::mcp::{McpClient, McpTool};
use vegavis_core::openai::ModelInfo;
use vegavis_core::provider::Kind;

struct Tcp(TcpStream);
impl Transport for Tcp {
    fn write_all(&mut self, b: &[u8]) -> Result<(), String> { self.0.write_all(b).map_err(|e| e.to_string()) }
    fn read(&mut self, out: &mut [u8]) -> Result<usize, String> { self.0.read(out).map_err(|e| e.to_string()) }
}

struct Net;
impl Connector for Net {
    fn connect(&mut self, e: &Endpoint) -> Result<Box<dyn Transport>, String> {
        crate::platform::log(&format!("[vegavis.dial] {}", e.url()));
        let s = TcpStream::connect((e.host.as_str(), e.port)).map_err(|err| format!("Can't reach {}: {err}", e.url()))?;
        if e.tls { tls(&s, &e.host).map_err(|err| format!("Can't make a secure connection to {}: {err}", e.url()))?; }
        // A big model's first token can take a while; a dead server can't hang forever.
        let _ = s.set_read_timeout(Some(Duration::from_secs(600)));
        let _ = s.set_nodelay(true);
        Ok(Box::new(Tcp(s)))
    }
}

/// Turns the connected stream into TLS to `host`: SexOS's network service runs the
/// session and checks the certificate; the stream keeps carrying plain bytes.
#[cfg(target_os = "hermit")]
fn tls(s: &TcpStream, host: &str) -> Result<(), String> {
    use std::os::hermit::io::AsRawFd;
    match unsafe { sex_std::sys::sys_tls_start(s.as_raw_fd(), host.as_ptr(), host.len()) } {
        0 => Ok(()),
        -129 => Err("its certificate isn't trusted".into()),
        e => Err(format!("TLS failed ({e})")),
    }
}

/// The host build talks plain HTTP only (a local Zebra, a test server).
#[cfg(not(target_os = "hermit"))]
fn tls(_: &TcpStream, _: &str) -> Result<(), String> { Err("https needs the SexOS build of Vegavis".into()) }

pub enum Job {
    Chat { endpoint: Endpoint, key: String, kind: Kind, body: String, cancel: Arc<AtomicBool>, id: u64 },
    Models { endpoint: Endpoint, key: String, id: u64 },
    /// The models of provider `index` (its place in the settings).
    ProviderModels { index: usize, endpoint: Endpoint, key: String, kind: Kind },
    /// Connect to tool server `server` (its index in the settings) and list its tools.
    McpList { server: usize, name: String, endpoint: Endpoint, key: String, lugosi: bool },
    /// web_search (`search`) or web_fetch for the model's call `call`.
    Web { search: bool, arg: String, call: String },
    /// http_request for the model's call `call`: secrets are filled in here, as it leaves.
    Http { method: String, url: String, headers: Vec<(String, String)>, body: String, secrets: Vec<vegavis_core::vault::Secret>, call: String },
    /// Search Hugging Face for GGUF models.
    HubSearch { query: String },
    /// A repository's GGUF files.
    HubFiles { repo: String },
    /// Download a model into the models folder as `name` (resuming a `.part` file).
    Download { url: String, name: String, cancel: Arc<AtomicBool> },
    /// A helper agent (`delegate`): `chat` holds its instructions and the task; it runs
    /// its own tool loop with read-only tools and answers its findings to call `call`.
    SubAgent { endpoint: Endpoint, key: String, kind: Kind, chat: vegavis_core::chat::Chat, call: String, cancel: Arc<AtomicBool> },
    /// Run `original` on a tool server for the model's call `call`.
    McpCall { name: String, endpoint: Endpoint, key: String, original: String, arguments: String, call: String, lugosi: bool },
    /// Speech to text: a WAV to `url` (`.../audio/transcriptions`).
    Transcribe { url: String, key: String, wav: Vec<u8>, model: String, language: String },
    /// Text to speech (`.../audio/speech`), for chat `chat`.
    Speak { url: String, key: String, text: String, model: String, voice: String },
    /// Asks Kaleidoscope for a token; the person answers its Allow card.
    Pair,
    /// Model servers on the Lugosi fleet (its service and device lists).
    FleetModels { endpoint: Endpoint, key: String },
}

pub enum Reply {
    Event(u64, String),
    Finished(u64, Result<(), String>),
    /// The answer to the model list asked with this id (older asks are stale).
    Models(u64, Result<Vec<ModelInfo>, String>),
    ProviderModels(usize, Result<Vec<ModelInfo>, String>),
    McpTools(usize, Result<(String, Vec<McpTool>), String>),
    HubRepos(Result<Vec<vegavis_core::hub::Repo>, String>),
    HubFiles(String, Result<Vec<vegavis_core::hub::File>, String>),
    /// Bytes downloaded so far, and the whole size when the server says.
    Progress(u64, Option<u64>),
    /// The download finished (the file's name) or failed.
    Downloaded(Result<String, String>),
    FleetModels(Result<Vec<vegavis_core::lugosi::ModelServer>, String>),
    Transcript(Result<String, String>),
    /// Speech to play: stereo frames and their rate.
    Speech(Result<(Vec<[i16; 2]>, u32), String>),
    /// Kaleidoscope's token, or why there is none.
    Paired(Result<String, String>),
    /// A tool call that ran off the window's thread finished: its call id and result.
    ToolDone(String, String),
}

pub struct Worker { tx: Sender<Reply>, pub replies: Receiver<Reply> }

impl Worker {
    pub fn start() -> Worker {
        let (tx, replies) = channel::<Reply>();
        Worker { tx, replies }
    }

    /// Runs `job` on a thread of its own, so a stalled server never holds up the next
    /// question: Stop lets the window go at once, and the stalled read ends (or times
    /// out) by itself with nobody waiting for it.
    pub fn send(&self, job: Job) {
        let tx = self.tx.clone();
        std::thread::spawn(move || match job {
            Job::Chat { endpoint, key, kind, body, cancel, id } => {
                let mut b = HttpBackend::new(endpoint, &key, Net).with_kind(kind);
                let r = b.chat(&body, &mut |d| {
                    if cancel.load(Ordering::Relaxed) { return Flow::Stop; }
                    let _ = tx.send(Reply::Event(id, d.into()));
                    Flow::More
                });
                let _ = tx.send(Reply::Finished(id, r));
            }
            Job::Models { endpoint, key, id } => {
                let _ = tx.send(Reply::Models(id, HttpBackend::new(endpoint, &key, Net).models()));
            }
            Job::ProviderModels { index, endpoint, key, kind } => {
                let _ = tx.send(Reply::ProviderModels(index, HttpBackend::new(endpoint, &key, Net).with_kind(kind).models()));
            }
            Job::Web { search, arg, call } => {
                let _ = tx.send(Reply::ToolDone(call, web(search, &arg)));
            }
            Job::Http { method, url, headers, body, secrets, call } => {
                let _ = tx.send(Reply::ToolDone(call, http(&method, &url, &headers, &body, &secrets)));
            }
            Job::HubSearch { query } => {
                let r = get_text(&vegavis_core::hub::search_url(&query)).and_then(|t| vegavis_core::hub::parse_search(&t));
                let _ = tx.send(Reply::HubRepos(r));
            }
            Job::HubFiles { repo } => {
                let r = get_text(&vegavis_core::hub::tree_url(&repo)).and_then(|t| vegavis_core::hub::parse_tree(&t));
                let _ = tx.send(Reply::HubFiles(repo, r));
            }
            Job::Download { url, name, cancel } => {
                let r = download(&url, &name, &cancel, &tx);
                let _ = tx.send(Reply::Downloaded(r.map(|_| name)));
            }
            Job::SubAgent { endpoint, key, kind, chat, call, cancel } => {
                let _ = tx.send(Reply::ToolDone(call, subagent(endpoint, &key, kind, chat, &cancel)));
            }
            Job::McpList { server, name, endpoint, key, lugosi: true } => {
                let r = lugosi_get(&endpoint, &key, vegavis_core::lugosi::TOOLS_PATH)
                    .and_then(|b| vegavis_core::lugosi::tools(&b, &name))
                    .map(|t| ("Lugosi".to_string(), t));
                let _ = tx.send(Reply::McpTools(server, r));
            }
            Job::McpCall { endpoint, key, original, arguments, call, lugosi: true, .. } => {
                let url = format!("{}{}", base(&endpoint), vegavis_core::lugosi::CALL_PATH);
                let bearer = format!("Bearer {key}");
                let out = match vegavis_core::web::request(&mut Net, "POST", &url, &[("Authorization", &bearer), ("Content-Type", "application/json"), ("Accept", "application/json")], Some(&vegavis_core::lugosi::call_body(&original, &arguments))) {
                    Ok(p) => match vegavis_core::lugosi::call_text(p.status, &String::from_utf8_lossy(&p.body)) { (t, false) => t, (t, true) => format!("The tool reported an error: {t}") },
                    Err(e) => e,
                };
                let _ = tx.send(Reply::ToolDone(call, out));
            }
            Job::Transcribe { url, key, wav, model, language } => {
                use vegavis_core::voice;
                let bearer = format!("Bearer {key}");
                let ct = voice::content_type();
                let mut h: Vec<(&str, &str)> = vec![("Content-Type", &ct), ("Accept", "application/json")];
                if !key.is_empty() { h.push(("Authorization", &bearer)); }
                let r = vegavis_core::web::send(&mut Net, "POST", &url, &h, Some(&voice::transcription_body(&wav, &model, &language)))
                    .and_then(|p| voice::transcript(p.status, &String::from_utf8_lossy(&p.body)));
                let _ = tx.send(Reply::Transcript(r));
            }
            Job::Speak { url, key, text, model, voice } => {
                let bearer = format!("Bearer {key}");
                let mut h: Vec<(&str, &str)> = vec![("Accept", "audio/wav")];
                if !key.is_empty() { h.push(("Authorization", &bearer)); }
                let r = vegavis_core::web::request(&mut Net, "POST", &url, &h, Some(&vegavis_core::voice::speech_body(&text, &model, &voice)))
                    .and_then(|p| if p.status >= 400 { Err(format!("Text to speech failed ({}): {}", p.status, String::from_utf8_lossy(&p.body).chars().take(200).collect::<String>())) } else { vegavis_core::voice::read_wav(&p.body) });
                let _ = tx.send(Reply::Speech(r));
            }
            Job::Pair => {
                let body = vegavis_core::json::obj([("name", "Vegavis".into())]).to_json();
                let r = match vegavis_core::web::request(&mut Net, "POST", crate::store::KALEIDOSCOPE_PAIR, &[("Content-Type", "application/json"), ("Accept", "application/json")], Some(&body)) {
                    Err(_) => Err("Kaleidoscope isn't open, or \u{201C}Let Vegavis Use This Window\u{201D} is off in its menu.".into()),
                    Ok(p) => match p.status {
                        200 => vegavis_core::json::parse(String::from_utf8_lossy(&p.body).trim()).ok()
                            .map(|v| v.str_of("token").to_string()).filter(|t| !t.is_empty())
                            .ok_or_else(|| String::from("Kaleidoscope's answer had no token.")),
                        403 => Err("You chose Don't Allow in Kaleidoscope.".into()),
                        409 => Err("Kaleidoscope is already asking: answer its card.".into()),
                        s => Err(format!("Kaleidoscope answered {s}.")),
                    },
                };
                let _ = tx.send(Reply::Paired(r));
            }
            Job::FleetModels { endpoint, key } => {
                let r = lugosi_get(&endpoint, &key, vegavis_core::lugosi::SERVICES_PATH).map(|svc| {
                    let devices = lugosi_get(&endpoint, &key, vegavis_core::lugosi::DEVICES_PATH).unwrap_or_default();
                    vegavis_core::lugosi::model_servers(&svc, &devices)
                });
                let _ = tx.send(Reply::FleetModels(r));
            }
            Job::McpList { server, name, endpoint, key, .. } => {
                let mut c = McpClient::new(&name, endpoint, &key, Net);
                let r = c.connect().and_then(|info| c.list_tools().map(|t| (info, t)));
                let _ = tx.send(Reply::McpTools(server, r));
            }
            Job::McpCall { name, endpoint, key, original, arguments, call, .. } => {
                let mut c = McpClient::new(&name, endpoint, &key, Net);
                let out = match c.connect().and_then(|_| c.call(&original, &arguments)) {
                    Ok((text, false)) => text,
                    Ok((text, true)) => format!("The tool reported an error: {text}"),
                    Err(e) => e,
                };
                let _ = tx.send(Reply::ToolDone(call, out));
            }
        });
    }
}

/// What web_search and web_fetch answer the model.
fn web(search: bool, arg: &str) -> String {
    use vegavis_core::web;
    crate::platform::log(&format!("[vegavis.web] {} {arg}", if search { "search" } else { "fetch" }));
    let url = if search { web::search_url(arg) } else { arg.to_string() };
    let page = match web::fetch(&mut Net, &url) { Ok(p) => p, Err(e) => return e };
    let text = String::from_utf8_lossy(&page.body);
    if search {
        let hits = web::search_hits(&text, 8);
        if hits.is_empty() { return format!("No results for {arg:?} (the search page answered {}).", page.status); }
        return hits.iter().enumerate().map(|(i, h)| format!("{}. {}\n   {}\n   {}", i + 1, h.title, h.url, h.snippet)).collect::<Vec<_>>().join("\n");
    }
    if page.status >= 400 { return format!("{} answered {}.", page.url, page.status); }
    if page.content_type.contains("html") || text.trim_start().starts_with('<') {
        let (title, body) = web::html_text(&text, &page.url, 24_000);
        format!("{}\n{}\n\n{body}", if title.is_empty() { page.url.as_str() } else { title.as_str() }, page.url)
    } else if page.content_type.starts_with("text/") || page.content_type.contains("json") || page.content_type.is_empty() {
        text.chars().take(24_000).collect()
    } else {
        format!("{} is {} ({} bytes), not text.", page.url, page.content_type, page.body.len())
    }
}

/// What http_request answers: the status, the content type and the body, with any
/// secret's value taken back out.
fn http(method: &str, url: &str, headers: &[(String, String)], body: &str, secrets: &[vegavis_core::vault::Secret]) -> String {
    use vegavis_core::vault;
    let Some(host) = Endpoint::parse(url).map(|e| e.host) else { return format!("{url} isn't a web address.") };
    let fill = |t: &str| vault::fill(t, secrets, &host);
    let url = match fill(url) { Ok(u) => u, Err(e) => return e };
    let mut filled: Vec<(String, String)> = Vec::new();
    for (k, v) in headers { match fill(v) { Ok(v) => filled.push((k.clone(), v)), Err(e) => return e } }
    let body = match fill(body) { Ok(b) => b, Err(e) => return e };
    crate::platform::log(&format!("[vegavis.http] {method} {host}"));
    let h: Vec<(&str, &str)> = filled.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    match vegavis_core::web::request(&mut Net, method, &url, &h, if body.is_empty() { None } else { Some(body.as_str()) }) {
        Ok(p) => {
            let text: String = String::from_utf8_lossy(&p.body).chars().take(24_000).collect();
            vault::redact(&format!("{} {}\n{}", p.status, p.content_type, text), secrets)
        }
        Err(e) => vault::redact(&e, secrets),
    }
}

/// A JSON answer from Hugging Face's API as text.
fn get_text(url: &str) -> Result<String, String> {
    let p = vegavis_core::web::request(&mut Net, "GET", url, &[("Accept", "application/json")], None)?;
    if p.status >= 400 { return Err(format!("Hugging Face answered {}.", p.status)); }
    Ok(String::from_utf8_lossy(&p.body).into_owned())
}

/// Downloads into `models/NAME.part`, carrying on from what is already there, and
/// renames it to `NAME` when it is whole.
fn download(url: &str, name: &str, cancel: &AtomicBool, tx: &Sender<Reply>) -> Result<(), String> {
    use std::io::{Seek, SeekFrom};
    std::fs::create_dir_all(crate::hub::MODELS).map_err(|e| e.to_string())?;
    let (part, whole) = (format!("{}/{name}.part", crate::hub::MODELS), format!("{}/{name}", crate::hub::MODELS));
    let mut f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&part).map_err(|e| format!("Can't write {part}: {e}"))?;
    let from = f.metadata().map(|m| m.len()).unwrap_or(0);
    f.seek(SeekFrom::Start(from)).map_err(|e| e.to_string())?;
    crate::platform::log(&format!("[vegavis.download] {url} from {from}"));
    let mut first = true;
    let mut last_report = 0u64;
    let mut failed: Option<String> = None;
    let r = vegavis_core::web::download(&mut Net, url, from, &mut |bytes, p| {
        if cancel.load(Ordering::Relaxed) { return Flow::Stop; }
        if first {
            first = false;
            // The server sent the whole file again: start the part file over.
            if p.done == bytes.len() as u64 && from > 0 {
                if let Err(e) = f.set_len(0).and_then(|_| f.seek(SeekFrom::Start(0)).map(|_| ())) { failed = Some(e.to_string()); return Flow::Stop; }
            }
        }
        if let Err(e) = f.write_all(bytes) { failed = Some(format!("Can't write {part}: {e}")); return Flow::Stop; }
        if p.done - last_report >= 1 << 20 || p.total == Some(p.done) {
            last_report = p.done;
            let _ = tx.send(Reply::Progress(p.done, p.total));
        }
        Flow::More
    });
    if let Some(e) = failed { return Err(e); }
    r?;
    drop(f);
    std::fs::rename(&part, &whole).map_err(|e| format!("Downloaded, but can't rename {part}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A server that sends the first 10 bytes, then (asked with Range) the rest.
    #[test]
    fn downloads_resume_into_the_models_folder() {
        let dir = std::env::temp_dir().join(format!("vegavis-dl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_current_dir(&dir).unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let data: Vec<u8> = (0..40u8).collect();
        let d2 = data.clone();
        let server = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for (i, s) in l.incoming().take(2).enumerate() {
                let mut s = s.unwrap();
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                asked.push(req.lines().find(|l| l.starts_with("Range")).unwrap_or("").to_string());
                if i == 0 {
                    // Cut off after 10 of 40 bytes.
                    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 40\r\n\r\n").unwrap();
                    s.write_all(&d2[..10]).unwrap();
                } else {
                    s.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 30\r\n\r\n").unwrap();
                    s.write_all(&d2[10..]).unwrap();
                }
            }
            asked
        });
        let (tx, rx) = channel();
        let url = format!("http://127.0.0.1:{port}/m.gguf");
        let stop = AtomicBool::new(false);
        let e = download(&url, "m.gguf", &stop, &tx).unwrap_err();
        assert!(e.contains("cut off at 10 of 40"), "{e}");
        download(&url, "m.gguf", &stop, &tx).unwrap();
        assert_eq!(std::fs::read(dir.join("models/m.gguf")).unwrap(), data);
        assert!(!dir.join("models/m.gguf.part").exists());
        assert_eq!(server.join().unwrap(), vec![String::new(), "Range: bytes=10-".into()]);
        assert!(rx.try_iter().any(|r| matches!(r, Reply::Progress(40, Some(40)))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The tools a helper may use: reading the web and arithmetic, nothing that changes anything.
pub const HELPER_TOOLS: [&str; 4] = ["web_search", "web_fetch", "calculate", "current_time"];

/// A helper's whole run: ask, run its tool calls, ask again, until it answers in words
/// (at most 8 rounds); its last answer is the result.
fn subagent(endpoint: Endpoint, key: &str, kind: Kind, mut chat: vegavis_core::chat::Chat, cancel: &AtomicBool) -> String {
    use vegavis_core::agent::{Next, Turn};
    use vegavis_core::openai::Assembler;
    let specs = vegavis_core::tools::specs_for(&HELPER_TOOLS.map(String::from));
    let mut turn = Turn::new();
    for _ in 0..8 {
        if cancel.load(Ordering::Relaxed) { return "The helper was stopped.".into(); }
        let body = vegavis_core::provider::chat_body(kind, &chat, &specs, &[], true);
        let mut asm = Assembler::new();
        let mut b = HttpBackend::new(endpoint.clone(), key, Net).with_kind(kind);
        if let Err(e) = b.chat(&body, &mut |d| { if cancel.load(Ordering::Relaxed) { return Flow::Stop; } asm.event(d); Flow::More }) {
            return format!("The helper couldn't reach its model: {e}");
        }
        match turn.answered(&mut chat, asm, crate::platform::now()) {
            Next::Tools(calls) => for p in calls {
                let a = vegavis_core::tools::arguments(&p.call.arguments).unwrap_or(vegavis_core::json::Value::Null);
                let out = match p.call.name.as_str() {
                    "web_search" => web(true, a.str_of("query")),
                    "web_fetch" => web(false, a.str_of("url")),
                    "calculate" => vegavis_core::tools::calculate(a.str_of("expression")).map(vegavis_core::tools::format_number).unwrap_or_else(|e| e),
                    "current_time" => crate::platform::time_text(crate::platform::now()),
                    other => format!("{other} isn't available to a helper."),
                };
                Turn::result(&mut chat, &p.call.id, &out, crate::platform::now());
            },
            Next::Failed(e) => return format!("The helper failed: {e}"),
            _ => {
                let answer = chat.messages.iter().rev().find(|m| m.role == vegavis_core::chat::Role::Assistant).map(|m| m.content.trim().to_string()).unwrap_or_default();
                return if answer.is_empty() { "The helper found nothing to report.".into() } else { answer };
            }
        }
    }
    let last = chat.messages.iter().rev().find(|m| m.role == vegavis_core::chat::Role::Assistant && !m.content.trim().is_empty()).map(|m| m.content.clone()).unwrap_or_default();
    format!("The helper ran out of rounds. Its last notes: {last}")
}

/// `http://host:port` of a Lugosi endpoint (its API paths start at the root).
fn base(e: &Endpoint) -> String { e.url().trim_end_matches('/').trim_end_matches(&e.base).trim_end_matches('/').to_string() }

/// GETs a Lugosi API path with the token; the body as text.
fn lugosi_get(e: &Endpoint, key: &str, path: &str) -> Result<String, String> {
    let bearer = format!("Bearer {key}");
    let p = vegavis_core::web::request(&mut Net, "GET", &format!("{}{path}", base(e)), &[("Authorization", &bearer), ("Accept", "application/json")], None)?;
    if p.status == 401 { return Err("Lugosi refused the token (401). Check it in Settings.".into()); }
    if p.status >= 400 { return Err(format!("Lugosi answered {}.", p.status)); }
    Ok(String::from_utf8_lossy(&p.body).into_owned())
}
