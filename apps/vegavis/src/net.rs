// SPDX-License-Identifier: GPL-3.0-only
//! The network side, on its own thread so the window never waits: it takes jobs
//! (a chat request, a model list) and sends back each streamed payload as it arrives.
//! Connections are SexOS TCP through `std::net` (sex-std), or the host's on a PC.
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

struct Tcp(TcpStream);
impl Transport for Tcp {
    fn write_all(&mut self, b: &[u8]) -> Result<(), String> { self.0.write_all(b).map_err(|e| e.to_string()) }
    fn read(&mut self, out: &mut [u8]) -> Result<usize, String> { self.0.read(out).map_err(|e| e.to_string()) }
}

struct Net;
impl Connector for Net {
    fn connect(&mut self, e: &Endpoint) -> Result<Box<dyn Transport>, String> {
        crate::platform::log(&format!("[vegavis.dial] {}", e.url()));
        if e.tls { return Err("https servers come with TLS in a later Vegavis; use an http:// address for now.".into()); }
        let s = TcpStream::connect((e.host.as_str(), e.port)).map_err(|err| format!("Can't reach {}: {err}", e.url()))?;
        // A big model's first token can take a while; a dead server can't hang forever.
        let _ = s.set_read_timeout(Some(Duration::from_secs(600)));
        let _ = s.set_nodelay(true);
        Ok(Box::new(Tcp(s)))
    }
}

pub enum Job {
    Chat { endpoint: Endpoint, key: String, body: String, cancel: Arc<AtomicBool>, id: u64 },
    Models { endpoint: Endpoint, key: String, id: u64 },
    /// Connect to tool server `server` (its index in the settings) and list its tools.
    McpList { server: usize, name: String, endpoint: Endpoint, key: String },
    /// Run `original` on a tool server for the model's call `call`.
    McpCall { name: String, endpoint: Endpoint, key: String, original: String, arguments: String, call: String },
}

pub enum Reply {
    Event(u64, String),
    Finished(u64, Result<(), String>),
    /// The answer to the model list asked with this id (older asks are stale).
    Models(u64, Result<Vec<ModelInfo>, String>),
    McpTools(usize, Result<(String, Vec<McpTool>), String>),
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
            Job::Chat { endpoint, key, body, cancel, id } => {
                let mut b = HttpBackend::new(endpoint, &key, Net);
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
            Job::McpList { server, name, endpoint, key } => {
                let mut c = McpClient::new(&name, endpoint, &key, Net);
                let r = c.connect().and_then(|info| c.list_tools().map(|t| (info, t)));
                let _ = tx.send(Reply::McpTools(server, r));
            }
            Job::McpCall { name, endpoint, key, original, arguments, call } => {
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
