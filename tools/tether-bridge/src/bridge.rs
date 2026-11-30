// SPDX-License-Identifier: GPL-3.0-only
//! Host-side Tether v2 Bridge:
//! - Listens for SexOS `apps/tether` connections on TCP (default 7178)
//! - Performs PIN-based HMAC-SHA256 mutual auth
//! - Bridges `STREAM_ACP` <-> `agy acp` (or `--mock-acp` for testing)
//! - Exposes a local control port (default `127.0.0.1:7179`) for `tether-bridge mcp` and CLI
//! - Enforces concurrent read vs exclusive mutating hardware leases for fanned-out subagents

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tether_proto::auth::{compute_auth_tag, fnv64, verify_auth_tag};
use tether_proto::frame::{
    acp_agent_for_stream, Frame, FrameDecoder, FrameKind, FLAG_BINARY, FLAG_END_STREAM,
    FLAG_ERROR, HEARTBEAT_PING, MAGIC, STREAM_ACP, STREAM_RPC_START,
};
use tether_proto::rpc::{
    decode_base64, json_escape, json_get_str, json_get_u64, rpc_err_json, rpc_ok_json,
    CapabilityMode, RpcMethod, STREAM_CHUNK_BYTES,
};
use crate::control::{self, Envelope};
use crate::lease::{self, Denied, FaxKey, Hardware, FAX_KEY_ENV};

const HOTSWAP_MAX_BYTES: usize = 8 * 1024 * 1024;
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
const SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(45);

pub struct BridgeConfig {
    pub listen_addr: String,
    pub control_addr: String,
    pub pin: Option<String>,
    pub acp_cmd: Vec<String>,
    pub mock_acp: bool,
    /// Default backend for legacy clients using stream zero without selecting an agent.
    pub agent: String,
    /// The `claude` command for the Claude agent (default `claude`).
    pub claude_cmd: Vec<String>,
    /// The `codex` command for the Codex agent (default `codex`); `exec ...` follows it,
    /// so root options such as `-m MODEL` or `-c key=value` may be given here.
    pub codex_cmd: Vec<String>,
    /// Host launcher for DeepSeek via Claude Code (default: claude-deepseek).
    pub deepseek_cmd: Option<String>,
    /// Folder the agent works in (default: the bridge's current folder).
    pub workdir: Option<String>,
}

struct PendingRpc {
    generation: u64,
    tx: mpsc::Sender<String>,
    chunks: Arc<Mutex<Vec<u8>>>,
}

pub struct BridgeState {
    pub connected: AtomicBool,
    pub session_gen: AtomicU64,
    pub peer_addr: Mutex<Option<String>>,
    pub capability_mode: Mutex<CapabilityMode>,
    pub kill_switch_active: AtomicBool,
    instance_id: String,
    hardware: Hardware,
    pub next_stream_id: AtomicU32,
    pub next_rpc_id: AtomicU64,
    out_tx: Mutex<Option<(u64, mpsc::Sender<Frame>)>>,
    pub active_stream: Mutex<Option<Arc<TcpStream>>>,
    pending_rpcs: Mutex<HashMap<u32, PendingRpc>>,
    pub recent_logs: Mutex<Vec<String>>,
    pub snapshots: Mutex<Vec<String>>,
    /// The agent behind ACP now ("antigravity", "claude" or "codex").
    pub agent: Mutex<String>,
}

impl BridgeState {
    #[cfg(test)]
    pub fn new() -> Arc<Self> {
        Self::with_fax_key(None)
    }

    fn with_fax_key(key: Option<FaxKey>) -> Arc<Self> {
        Arc::new(Self {
            connected: AtomicBool::new(false),
            session_gen: AtomicU64::new(0),
            peer_addr: Mutex::new(None),
            capability_mode: Mutex::new(CapabilityMode::Observe),
            kill_switch_active: AtomicBool::new(false),
            instance_id: generate_nonce()[..16].iter().map(|byte| format!("{byte:02x}")).collect(),
            hardware: Hardware::new(key),
            next_stream_id: AtomicU32::new(STREAM_RPC_START),
            next_rpc_id: AtomicU64::new(1),
            out_tx: Mutex::new(None),
            active_stream: Mutex::new(None),
            pending_rpcs: Mutex::new(HashMap::new()),
            recent_logs: Mutex::new(Vec::new()),
            snapshots: Mutex::new(Vec::new()),
            agent: Mutex::new(String::from("antigravity")),
        })
    }

    fn session_writer(&self, generation: u64) -> Option<mpsc::Sender<Frame>> {
        let guard = self.out_tx.lock().unwrap();
        let (active, tx) = guard.as_ref()?;
        (*active == generation && self.session_gen.load(Ordering::SeqCst) == generation)
            .then(|| tx.clone())
    }

    fn fax_session(&self, generation: u64) -> String {
        format!("{}-{generation:x}", self.instance_id)
    }

    pub fn status_json(&self) -> String {
        let generation = self.session_gen.load(Ordering::SeqCst);
        let connected = self.connected.load(Ordering::SeqCst) && self.session_writer(generation).is_some();
        let peer = self
            .peer_addr
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_default();
        let cap = *self.capability_mode.lock().unwrap();
        let killed = self.kill_switch_active.load(Ordering::SeqCst);
        let (lease, reservation) = self.hardware.status(generation);
        let fax_session = if connected { self.fax_session(generation) } else { String::new() };
        format!(
            "{{\"connected\":{},\"peer\":\"{}\",\"capability\":\"{}\",\"kill_switch\":{},\"active_lease\":\"{}\",\"agent\":\"{}\",\"fax_guarded\":{},\"fax_reservation\":\"{}\",\"fax_session\":\"{}\"}}",
            connected,
            json_escape(&peer),
            cap.label(),
            killed,
            json_escape(&lease),
            json_escape(&self.agent.lock().unwrap()),
            self.hardware.guarded(),
            json_escape(if connected { &reservation } else { "" }),
            fax_session,
        )
    }

    /// Admits one local RPC before any host file is read or any device frame is sent.
    fn call_rpc(
        &self,
        method_name: &str,
        params_json: &str,
        caller: &str,
        timeout: Duration,
        fax_key: Option<&str>,
    ) -> String {
        let id = self.next_rpc_id.fetch_add(1, Ordering::SeqCst);
        if method_name == "status" {
            return rpc_ok_json(id, &self.status_json());
        }
        let generation = self.session_gen.load(Ordering::SeqCst);
        if method_name == "fax_reserve" {
            let Some(params) = control::reservation(params_json) else {
                return rpc_err_json(id, "bad_args", "Supply ttl_ms and an optional session");
            };
            if self.hardware.guarded() && self.session_writer(generation).is_none() {
                return rpc_err_json(id, "not_connected", "SexOS Tether app is not connected");
            }
            if params.session.is_some_and(|session| session != self.fax_session(generation)) {
                return rpc_err_json(id, "fax_session_changed", "The SexOS session does not match the Fax binding");
            }
            return match self.hardware.reserve(caller, fax_key, Some(params.ttl_ms), generation) {
                Ok(()) => rpc_ok_json(id, &format!("{{\"caller\":\"{}\"}}", json_escape(caller))),
                Err(Denied(code, message)) => rpc_err_json(id, code, message),
            };
        }
        if method_name == "fax_release" {
            return match self.hardware.release(caller, fax_key, generation) {
                Ok(()) => rpc_ok_json(id, "{\"released\":true}"),
                Err(Denied(code, message)) => rpc_err_json(id, code, message),
            };
        }
        let Some(method) = RpcMethod::from_name(method_name) else {
            return rpc_err_json(id, "unknown_method", "Unknown Tether RPC method");
        };
        let _lease = if method.is_mutating() {
            match self.hardware.begin(caller, method_name, fax_key, generation) {
                Ok(lease) => Some(lease),
                Err(Denied(code, message)) => return rpc_err_json(id, code, message),
            }
        } else {
            None
        };
        self.call_device_rpc(id, method, params_json, caller, timeout, generation)
    }

    /// Executes a device request made by the current admission. An OTA retains its
    /// original admission across every staged upload and the final device command.
    fn call_device_rpc(
        &self,
        id: u64,
        method: RpcMethod,
        params_json: &str,
        caller: &str,
        timeout: Duration,
        generation: u64,
    ) -> String {
        if !self.connected.load(Ordering::SeqCst) {
            return rpc_err_json(id, "not_connected", "SexOS Tether app is not connected");
        }
        if self.kill_switch_active.load(Ordering::SeqCst) {
            return rpc_err_json(id, "kill_switch", "SexOS hardware kill switch is active");
        }
        let cap = *self.capability_mode.lock().unwrap();
        if !cap.allows(method) {
            return rpc_err_json(
                id,
                "capability_denied",
                &format!(
                    "Method '{}' requires '{}' mode on SexOS (current: '{}')",
                    method.as_name(),
                    method.required_capability().label(),
                    cap.label()
                ),
            );
        }
        let Some(writer) = self.session_writer(generation) else {
            return rpc_err_json(id, "fax_session_changed", "The SexOS session was replaced");
        };

        // Long operations get the time they need whatever the caller asked: a streamed
        // write or hot swap moves megabytes over Wi-Fi, an update hashes and writes 32 MiB.
        let timeout = timeout.max(match method {
            RpcMethod::FsWrite | RpcMethod::Hotswap => Duration::from_secs(600),
            RpcMethod::OtaPush => Duration::from_secs(900),
            // The app waits up to 300 s for the console line to end.
            RpcMethod::Console => Duration::from_secs(330),
            _ => Duration::from_secs(0),
        });

        // ota_push with `dir`: a release folder on this host (sexos-update.txt, .sig and
        // sexos-boot.img, as `tools/sexos-release sign` writes it). Its files go to SexOS
        // first; then Files checks the signature and writes the other slot.
        if method == RpcMethod::OtaPush {
            if let Some(dir) = json_get_str(params_json, "dir") {
                let apply = !params_json.replace(' ', "").contains("\"apply\":false");
                let files: &[(&str, &str)] = if apply {
                    &[("sexos-update.txt", "/sexos-update.txt"), ("sexos-update.sig", "/sexos-update.sig"), ("sexos-boot.img", "/sexos-boot.img")]
                } else {
                    &[("sexos-update.txt", "/sexos-update.txt"), ("sexos-update.sig", "/sexos-update.sig")]
                };
                for (name, dest) in files {
                    let local = std::path::Path::new(&dir).join(name);
                    if !local.is_file() {
                        return rpc_err_json(id, "local_read_failed", &format!("{} is missing", local.display()));
                    }
                    let p = format!("{{\"path\":\"{}\",\"local_path\":\"{}\"}}", dest, json_escape(&local.display().to_string()));
                    let upload_id = self.next_rpc_id.fetch_add(1, Ordering::SeqCst);
                    let r = self.call_device_rpc(upload_id, RpcMethod::FsWrite, &p, caller, Duration::from_secs(600), generation);
                    if r.contains("\"ok\":false") {
                        return r;
                    }
                }
                let p = format!("{{\"index\":\"/sexos-update.txt\",\"sig\":\"/sexos-update.sig\",\"image\":\"/sexos-boot.img\",\"apply\":{}}}", apply);
                return self.call_device_rpc(id, RpcMethod::OtaPush, &p, caller, timeout, generation);
            }
        }

        // For Screenshot, trigger Spindle's native `capture /tether-shot.png` if the
        // Spindle tether inbox exists on this host so we always grab a fresh frame.
        if method == RpcMethod::Screenshot && !self.hardware.guarded() {
            let inbox = std::path::Path::new("sexwork/tether/logs/inbox.txt");
            if inbox.exists() {
                if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(inbox) {
                    let _ = writeln!(f, "rm /tether-shot.png");
                    let _ = writeln!(f, "capture /tether-shot.png");
                    let _ = f.flush();
                    thread::sleep(Duration::from_millis(2000));
                }
            }
        }

        // Prepare optional binary payload streaming for `fs_write` (local_path/base64)
        // and `hotswap` (when elf_path/local_path points to a readable host file).
        let mut stream_bytes: Option<Vec<u8>> = None;
        let effective_params: String = match method {
            RpcMethod::FsWrite => {
                let local_path = json_get_str(params_json, "local_path");
                let b64 = json_get_str(params_json, "base64");
                if local_path.is_some() || b64.is_some() {
                    let dest_path = json_get_str(params_json, "path").unwrap_or_default();
                    if dest_path.is_empty() {
                        return rpc_err_json(id, "bad_args", "Missing destination 'path'");
                    }
                    let raw = if let Some(lp) = local_path {
                        match std::fs::read(&lp) {
                            Ok(data) => data,
                            Err(e) => {
                                return rpc_err_json(
                                    id,
                                    "local_read_failed",
                                    &format!("Could not read local_path '{}': {}", lp, e),
                                );
                            }
                        }
                    } else {
                        match decode_base64(b64.as_deref().unwrap_or("")) {
                            Ok(data) => data,
                            Err(e) => {
                                return rpc_err_json(id, "bad_base64", e);
                            }
                        }
                    };
                    let checksum = fnv64(&raw);
                    let total = raw.len();
                    stream_bytes = Some(raw);
                    format!(
                        "{{\"path\":\"{}\",\"stream\":true,\"size\":{},\"fnv64\":\"{:016x}\"}}",
                        json_escape(&dest_path),
                        total,
                        checksum
                    )
                } else if params_json.trim().is_empty() {
                    String::from("{}")
                } else {
                    String::from(params_json)
                }
            }
            RpcMethod::Hotswap => {
                let server = json_get_str(params_json, "server").unwrap_or_default();
                if server.is_empty() {
                    return rpc_err_json(id, "bad_args", "Missing 'server' name or PD");
                }
                let elf_path = json_get_str(params_json, "local_path")
                    .or_else(|| json_get_str(params_json, "elf_path"))
                    .unwrap_or_default();
                if elf_path.is_empty() {
                    return rpc_err_json(id, "bad_args", "Missing 'elf_path'");
                }
                if std::path::Path::new(&elf_path).is_file() {
                    let raw = match std::fs::read(&elf_path) {
                        Ok(data) => data,
                        Err(e) => {
                            return rpc_err_json(
                                id,
                                "local_read_failed",
                                &format!("Could not read ELF '{}': {}", elf_path, e),
                            );
                        }
                    };
                    if raw.is_empty() || raw.len() > HOTSWAP_MAX_BYTES {
                        return rpc_err_json(
                            id,
                            "bad_elf",
                            &format!(
                                "ELF size {} out of bounds (1..={})",
                                raw.len(),
                                HOTSWAP_MAX_BYTES
                            ),
                        );
                    }
                    if raw.len() < 4 || &raw[..4] != b"\x7fELF" {
                        return rpc_err_json(
                            id,
                            "bad_elf",
                            "File does not begin with ELF magic (\\x7fELF)",
                        );
                    }
                    let checksum = fnv64(&raw);
                    let total = raw.len();
                    stream_bytes = Some(raw);
                    format!(
                        "{{\"server\":\"{}\",\"stream\":true,\"size\":{},\"fnv64\":\"{:016x}\"}}",
                        json_escape(&server),
                        total,
                        checksum
                    )
                } else if params_json.trim().is_empty() {
                    String::from("{}")
                } else {
                    String::from(params_json)
                }
            }
            _ => {
                if params_json.trim().is_empty() {
                    String::from("{}")
                } else {
                    String::from(params_json)
                }
            }
        };

        if self.session_gen.load(Ordering::SeqCst) != generation {
            return rpc_err_json(id, "fax_session_changed", "The SexOS session was replaced");
        }
        let send = |frame| {
            writer.send(frame).map_err(|_| String::from("SexOS session writer closed"))
        };
        let (tx, rx) = mpsc::channel();
        let chunks = Arc::new(Mutex::new(Vec::new()));
        // RPC IDs eventually wrap. Keep ACP chat lanes, control and logs reserved,
        // and never reuse a still-pending RPC stream.
        let stream_id = loop {
            let candidate = self.next_stream_id.fetch_add(1, Ordering::SeqCst);
            if candidate < STREAM_RPC_START
                || acp_agent_for_stream(candidate).is_some()
            {
                continue;
            }
            let mut pending = self.pending_rpcs.lock().unwrap();
            if pending.contains_key(&candidate) { continue; }
            pending.insert(candidate, PendingRpc { generation, tx, chunks: Arc::clone(&chunks) });
            break candidate;
        };

        let payload = format!(
            "{{\"id\":{},\"method\":\"{}\",\"caller\":\"{}\",\"params\":{}}}",
            id,
            method.as_name(),
            json_escape(caller),
            effective_params
        );

        let wait_timeout = if stream_bytes.is_some() {
            timeout.max(Duration::from_secs(120))
        } else {
            timeout
        };

        let mut send_res = send(Frame::new(
            stream_id,
            FrameKind::RpcRequest,
            0,
            payload.into_bytes(),
        ));

        if send_res.is_ok() {
            if let Some(bytes) = stream_bytes {
                for chunk in bytes.chunks(STREAM_CHUNK_BYTES) {
                    if let Err(e) = send(Frame::new(
                        stream_id,
                        FrameKind::RpcStreamChunk,
                        FLAG_BINARY,
                        chunk.to_vec(),
                    )) {
                        send_res = Err(e);
                        break;
                    }
                }
                if send_res.is_ok() {
                    send_res = send(Frame::new(
                        stream_id,
                        FrameKind::RpcStreamEnd,
                        FLAG_END_STREAM,
                        Vec::new(),
                    ));
                }
            }
        }

        let res = match send_res {
            Ok(()) => match rx.recv_timeout(wait_timeout) {
                Ok(_) if self.session_gen.load(Ordering::SeqCst) != generation => {
                    rpc_err_json(id, "fax_session_changed", "The SexOS session was replaced")
                }
                Ok(reply) => {
                    if method == RpcMethod::Screenshot {
                        let bytes = chunks.lock().unwrap();
                        if !bytes.is_empty() {
                            let ts = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0);
                            let out_path = format!("/tmp/sexos-screenshot-{}.png", ts);
                            match std::fs::write(&out_path, &*bytes) {
                                Ok(()) => rpc_ok_json(
                                    id,
                                    &format!(
                                        "{{\"path\":\"{}\",\"bytes\":{},\"fnv64\":\"{:016x}\"}}",
                                        json_escape(&out_path),
                                        bytes.len(),
                                        tether_proto::auth::fnv64(&bytes)
                                    ),
                                ),
                                Err(e) => rpc_err_json(id, "write_failed", &e.to_string()),
                            }
                        } else {
                            reply
                        }
                    } else {
                        reply
                    }
                }
                Err(_) => {
                    let _ = send(Frame::new(stream_id, FrameKind::Cancel, 0, Vec::new()));
                    rpc_err_json(id, "timeout", "Timed out waiting for SexOS RPC response")
                }
            },
            Err(e) => rpc_err_json(id, "send_failed", &e),
        };

        self.pending_rpcs.lock().unwrap().remove(&stream_id);
        res
    }
}

fn generate_nonce() -> [u8; 32] {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u64;
    let mut seed = Vec::new();
    seed.extend_from_slice(&nanos.to_le_bytes());
    seed.extend_from_slice(&pid.to_le_bytes());
    tether_proto::auth::sha256(&seed)
}

pub fn generate_pin() -> String {
    let nonce = generate_nonce();
    let v = u32::from_le_bytes([nonce[0], nonce[1], nonce[2], nonce[3]]) % 1_000_000;
    format!("{:06}", v)
}

fn read_frame_blocking(stream: &mut TcpStream, dec: &mut FrameDecoder) -> Result<Frame, String> {
    let mut tmp = [0u8; 4096];
    loop {
        if let Some(frame) = dec.next_frame().map_err(|e| format!("decode error: {:?}", e))? {
            return Ok(frame);
        }
        let n = stream.read(&mut tmp).map_err(|e| format!("read error: {}", e))?;
        if n == 0 {
            return Err(String::from("peer closed"));
        }
        dec.push(&tmp[..n]).map_err(|e| format!("buffer error: {:?}", e))?;
    }
}

fn perform_host_handshake(
    stream: &mut TcpStream,
    dec: &mut FrameDecoder,
    pin: Option<&str>,
) -> Result<CapabilityMode, String> {
    // 1. Send magic + Hello
    let mut hello_wire = Vec::new();
    hello_wire.extend_from_slice(&MAGIC);
    let hello_json = format!(
        "{{\"role\":\"host-bridge\",\"version\":{},\"auth_required\":{},\"agent_lanes\":4}}",
        tether_proto::frame::PROTOCOL_VERSION,
        pin.is_some()
    );
    Frame::control(FrameKind::Hello, hello_json.into_bytes()).encode(&mut hello_wire);
    stream.write_all(&hello_wire).map_err(|e| e.to_string())?;

    // 2. Receive client Hello
    let client_hello = read_frame_blocking(stream, dec)?;
    if client_hello.kind != FrameKind::Hello {
        return Err(String::from("expected Hello from SexOS client"));
    }
    let cap_u8 = json_get_u64(
        &String::from_utf8_lossy(&client_hello.payload),
        "capability",
    )
    .unwrap_or(0) as u8;
    let cap = CapabilityMode::from_u8(cap_u8).unwrap_or(CapabilityMode::Observe);

    // 3. Optional PIN mutual challenge-response
    if let Some(expected_pin) = pin {
        let nonce = generate_nonce();
        let chal = Frame::control(FrameKind::AuthChallenge, nonce.to_vec());
        stream.write_all(&chal.to_bytes()).map_err(|e| e.to_string())?;

        let resp = read_frame_blocking(stream, dec)?;
        if resp.kind != FrameKind::AuthResponse || resp.payload.len() != 32 {
            let err = Frame::control(FrameKind::AuthErr, b"invalid auth response".to_vec());
            let _ = stream.write_all(&err.to_bytes());
            return Err(String::from("invalid auth response frame"));
        }
        let mut tag = [0u8; 32];
        tag.copy_from_slice(&resp.payload);
        if !verify_auth_tag(expected_pin, &nonce, b"sexos-client", &tag) {
            let err = Frame::control(FrameKind::AuthErr, b"invalid pairing PIN".to_vec());
            let _ = stream.write_all(&err.to_bytes());
            return Err(String::from("invalid pairing PIN"));
        }
        let host_tag = compute_auth_tag(expected_pin, &nonce, b"host-bridge");
        let ok = Frame::control(FrameKind::AuthOk, host_tag.to_vec());
        stream.write_all(&ok.to_bytes()).map_err(|e| e.to_string())?;
    } else {
        let ok = Frame::control(FrameKind::AuthOk, Vec::new());
        stream.write_all(&ok.to_bytes()).map_err(|e| e.to_string())?;
    }

    Ok(cap)
}

enum AcpBackend {
    /// Claude Code headless (`claude -p` with stream-json in and out): one long-lived
    /// conversation, SexOS reachable through this bridge's MCP tools.
    ClaudeStream {
        profile: ClaudeProfile,
        child: Child,
        stdin: std::process::ChildStdin,
        out_tx: mpsc::Sender<Frame>,
        last_prompt_id: Arc<AtomicU64>,
    },
    /// OpenAI Codex CLI: one `codex exec --json` run per prompt, each later one resuming
    /// the first's thread, SexOS reachable through this bridge's MCP tools.
    CodexExec {
        out_tx: mpsc::Sender<Frame>,
        /// `codex_cmd` followed by `exec` and the fixed options.
        base: Vec<String>,
        workdir: Option<String>,
        /// The Codex thread to resume, once the first run has named it.
        thread: Arc<Mutex<Option<String>>>,
        /// The run answering the current prompt, if one is still going.
        running: Arc<Mutex<Option<Child>>>,
    },
    AgyStream {
        child: Child,
        stdin: std::process::ChildStdin,
        out_tx: mpsc::Sender<Frame>,
        last_prompt_id: Arc<AtomicU64>,
    },
    Subprocess {
        child: Child,
        stdin: std::process::ChildStdin,
    },
    Unavailable {
        out_tx: mpsc::Sender<Frame>,
        message: String,
    },
    Mock {
        out_tx: mpsc::Sender<Frame>,
        agent: String,
    },
}

fn find_agy_binary() -> Option<String> {
    let candidates = [
        "/Applications/Gemini.app/Contents/Helpers/agy",
        "/Applications/Antigravity.app/Contents/Helpers/agy",
        "agy",
    ];
    for c in candidates {
        if c.starts_with('/') {
            if std::path::Path::new(c).exists() {
                return Some(String::from(c));
            }
        } else if Command::new("which")
            .env_remove(FAX_KEY_ENV)
            .arg(c)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return Some(String::from(c));
        }
    }
    None
}

/// An ACP `session/update` agent message chunk.
fn acp_text_chunk(session: &str, text: &str) -> Frame {
    Frame::acp(format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"{}\",\"update\":{{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{{\"type\":\"text\",\"text\":\"{}\"}}}}}}}}",
        session, json_escape(text)
    ).as_bytes())
}

fn acp_turn_error(id: u64, message: &str) -> Frame {
    let json = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32000, "message": message },
    });
    Frame::acp(json.to_string().as_bytes())
}

/// What the Codex agent is told about where it is (sent with its first message).
const CODEX_CONTEXT: &str = "You are Codex, connected from the SexOS Tether app (a native SexOS GUI) through tether-bridge on the developer's host. SexOS is a pure-Rust single-address-space microkernel OS, not Unix/POSIX. Act on the live SexOS machine only through the sexos-tether MCP tools (sysinfo, logs, fs_read/fs_write, exec, console for system commands such as update, restart and hw, hotswap, screenshot, ota_push); the person at SexOS gates them with the capability tier (Observe/Dev/Full Control) and the F12 kill switch, and SexOS refuses disk and boot writes from remote callers. Keep replies short: they show in a small chat pane on SexOS.";

/// Shared operating context for Claude Code streaming backends.
const CLAUDE_CONTEXT: &str = "You are connected from the SexOS Tether app (a native SexOS GUI) through tether-bridge on the developer's host. SexOS is a pure-Rust single-address-space microkernel OS, not Unix/POSIX. The sexos-tether MCP tools act on the live SexOS machine (sysinfo, logs, fs_read/fs_write, exec, console for system commands such as update, restart and hw, hotswap of servers, screenshot, ota_push for signed A/B updates); the person at SexOS gates them with the capability tier (Observe/Dev/Full Control) and the F12 kill switch. Keep replies short: they show in a small chat pane on SexOS.";

#[derive(Clone, Copy)]
struct ClaudeProfile {
    name: &'static str,
    caller: &'static str,
    session: &'static str,
}

const CLAUDE: ClaudeProfile = ClaudeProfile { name: "Claude", caller: "claude", session: "claude-live" };
const DEEPSEEK: ClaudeProfile = ClaudeProfile { name: "DeepSeek", caller: "deepseek", session: "deepseek-live" };

impl AcpBackend {
    /// Starts the selected desktop agent behind its ACP lane.
    fn start_agent(cfg: &BridgeConfig, agent: &str, out_tx: mpsc::Sender<Frame>) -> Self {
        if cfg.mock_acp {
            return Self::Mock { out_tx, agent: agent.to_string() };
        }
        if agent == "claude" {
            return Self::start_claude(cfg, CLAUDE, out_tx);
        }
        if agent == "deepseek" {
            return Self::start_claude(cfg, DEEPSEEK, out_tx);
        }
        if agent == "codex" {
            return Self::start_codex(cfg, out_tx);
        }
        Self::start(cfg, out_tx)
    }

    fn start_codex(cfg: &BridgeConfig, out_tx: mpsc::Sender<Frame>) -> Self {
        let mut base = if cfg.codex_cmd.is_empty() { vec![String::from("codex")] } else { cfg.codex_cmd.clone() };
        let me = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| String::from("tether-bridge"));
        let control_port = cfg.control_addr.rsplit(':').next().unwrap_or("7179");
        // TOML values for `-c`: the bridge's own MCP server, naming Codex as the caller.
        let toml_str = |v: &str| format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""));
        base.extend([
            String::from("exec"), String::from("--json"), String::from("--skip-git-repo-check"),
            // Codex's own shell stays read-only: SexOS is acted on only through the MCP
            // tools, which SexOS gates (capability tier, kill switch, remote refusals).
            String::from("-s"), String::from("read-only"),
            String::from("-c"), format!("mcp_servers.sexos-tether.command={}", toml_str(&me)),
            String::from("-c"), format!("mcp_servers.sexos-tether.args=[\"mcp\",\"--control-port\",{},\"--caller\",\"codex\"]", toml_str(control_port)),
        ]);
        eprintln!("tether-bridge: Codex backend ready: {} (one run per prompt)", base.join(" "));
        Self::CodexExec { out_tx, base, workdir: cfg.workdir.clone(), thread: Arc::new(Mutex::new(None)), running: Arc::new(Mutex::new(None)) }
    }

    fn start_claude(cfg: &BridgeConfig, profile: ClaudeProfile, out_tx: mpsc::Sender<Frame>) -> Self {
        let claude = if profile.caller == "deepseek" {
            let launcher = cfg.deepseek_cmd.clone().or_else(|| {
                let path = std::path::PathBuf::from(std::env::var_os("HOME")?)
                    .join(".local/bin/claude-deepseek");
                path.is_file().then(|| path.display().to_string())
            }).unwrap_or_else(|| String::from("claude-deepseek"));
            vec![launcher]
        } else if cfg.claude_cmd.is_empty() {
            vec![String::from("claude")]
        } else {
            cfg.claude_cmd.clone()
        };
        let me = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| String::from("tether-bridge"));
        let control_port = cfg.control_addr.rsplit(':').next().unwrap_or("7179");
        let mcp = format!(
            "{{\"mcpServers\":{{\"sexos-tether\":{{\"command\":\"{}\",\"args\":[\"mcp\",\"--control-port\",\"{}\",\"--caller\",\"{}\"]}}}}}}",
            json_escape(&me), json_escape(control_port), profile.caller
        );
        let context = format!("You are {}. {}", profile.name, CLAUDE_CONTEXT);
        let mut cmd = Command::new(&claude[0]);
        cmd.env_remove(FAX_KEY_ENV);
        cmd.args(&claude[1..]).args([
            "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
            "--include-partial-messages", "--mcp-config", &mcp,
            // SexOS's tools are gated on SexOS itself (tier + kill switch); nothing else is
            // allowed without the person at the host.
            "--allowedTools", "mcp__sexos-tether",
            "--append-system-prompt", &context,
        ])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        if let Some(dir) = &cfg.workdir { cmd.current_dir(dir); }
        match cmd.spawn() {
            Ok(mut child) => {
                eprintln!("tether-bridge: spawned {} backend", profile.name);
                let stdin = child.stdin.take().expect("claude stdin");
                let stdout = child.stdout.take().expect("claude stdout");
                let tx = out_tx.clone();
                let last_prompt_id = Arc::new(AtomicU64::new(0));
                let prompt_id = Arc::clone(&last_prompt_id);
                thread::spawn(move || claude_reader(stdout, tx, prompt_id, profile));
                Self::ClaudeStream { profile, child, stdin, out_tx, last_prompt_id }
            }
            Err(e) => {
                let hint = if profile.caller == "deepseek" { " Configure --deepseek-cmd on the Mac." } else { "" };
                let message = format!("Could not start {}: {}.{}", profile.name, e, hint);
                eprintln!("tether-bridge: {}", message);
                Self::Unavailable { out_tx, message }
            }
        }
    }

    fn start(cfg: &BridgeConfig, out_tx: mpsc::Sender<Frame>) -> Self {
        if cfg.mock_acp {
            return Self::Mock { out_tx, agent: String::from("antigravity") };
        }
        // Prefer native `agy --input-format stream-json --output-format stream-json --print=""`
        // when using default `agy acp` or when `agy` is found on macOS.
        let use_agy_stream = cfg.acp_cmd.is_empty()
            || (cfg.acp_cmd.len() == 2 && cfg.acp_cmd[0] == "agy" && cfg.acp_cmd[1] == "acp");
        if use_agy_stream {
            if let Some(agy_bin) = find_agy_binary() {
                let mut cmd = Command::new(&agy_bin);
                cmd.env_remove(FAX_KEY_ENV);
                cmd.args([
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                    "--sandbox",
                    "--print=",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit());
                if let Some(dir) = &cfg.workdir {
                    cmd.current_dir(dir);
                }
                match cmd.spawn() {
                    Ok(mut child) => {
                        eprintln!("tether-bridge: spawned real Antigravity backend: {}", agy_bin);
                        let stdin = child.stdin.take().expect("agy stdin");
                        let stdout = child.stdout.take().expect("agy stdout");
                        let tx_reader = out_tx.clone();
                        let last_prompt_id = Arc::new(AtomicU64::new(0));
                        let prompt_id_reader = Arc::clone(&last_prompt_id);
                        thread::spawn(move || {
                            let reader = BufReader::new(stdout);
                            let mut last_tool_step: Option<u64> = None;
                            let mut streamed_any_text = false;
                            for line in reader.lines().map_while(Result::ok) {
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                let event = json_get_str(trimmed, "event").unwrap_or_default();
                                match event.as_str() {
                                    "step_update" => {
                                        let step_type = json_get_str(trimmed, "step_type").unwrap_or_default();
                                        let state = json_get_str(trimmed, "state").unwrap_or_default();
                                        let step_idx = json_get_u64(trimmed, "step_index").unwrap_or(0);
                                        if step_type == "user_input" {
                                            streamed_any_text = false;
                                            last_tool_step = None;
                                        }
                                        if let Some(delta) = json_get_str(trimmed, "text_delta") {
                                            if !delta.is_empty() {
                                                streamed_any_text = true;
                                                let chunk = format!(
                                                    "{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"agy-live\",\"update\":{{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{{\"type\":\"text\",\"text\":\"{}\"}}}}}}}}",
                                                    json_escape(&delta)
                                                );
                                                if tx_reader.send(Frame::acp(chunk.as_bytes())).is_err() {
                                                    break;
                                                }
                                            }
                                        }
                                        if !step_type.is_empty()
                                            && step_type != "user_input"
                                            && step_type != "agent_response"
                                            && step_type != "system_message"
                                            && state == "ACTIVE"
                                            && last_tool_step != Some(step_idx)
                                        {
                                            last_tool_step = Some(step_idx);
                                            let title = json_get_str(trimmed, "tool_name")
                                                .or_else(|| json_get_str(trimmed, "name"))
                                                .or_else(|| json_get_str(trimmed, "summary"))
                                                .unwrap_or_else(|| step_type.clone());
                                            eprintln!("tether-bridge: [agy step#{}] {} ({})", step_idx, title, state);
                                            let tc = format!(
                                                "{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"agy-live\",\"update\":{{\"sessionUpdate\":\"tool_call_update\",\"toolCallId\":\"step-{}\",\"title\":\"{}\",\"status\":\"running\"}}}}}}",
                                                step_idx,
                                                json_escape(&title)
                                            );
                                            let _ = tx_reader.send(Frame::acp(tc.as_bytes()));
                                        }
                                    }
                                    "result" => {
                                        if !streamed_any_text {
                                            if let Some(resp) = json_get_str(trimmed, "response") {
                                                if !resp.is_empty() {
                                                    let chunk = format!(
                                                        "{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"agy-live\",\"update\":{{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{{\"type\":\"text\",\"text\":\"{}\"}}}}}}}}",
                                                        json_escape(&resp)
                                                    );
                                                    let _ = tx_reader.send(Frame::acp(chunk.as_bytes()));
                                                }
                                            }
                                        }
                                        let pid = prompt_id_reader.swap(0, Ordering::SeqCst);
                                        if pid > 0 {
                                            if let Some(error) = json_get_str(trimmed, "error").filter(|error| !error.is_empty()) {
                                                let _ = tx_reader.send(acp_turn_error(pid, &error));
                                            } else {
                                                let done = format!(
                                                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"stopReason\":\"end_turn\"}}}}",
                                                    pid
                                                );
                                                let _ = tx_reader.send(Frame::acp(done.as_bytes()));
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            let id = prompt_id_reader.swap(0, Ordering::SeqCst);
                            if id != 0 {
                                let _ = tx_reader.send(acp_turn_error(id, "Antigravity disconnected before completing the turn."));
                            }
                        });
                        return Self::AgyStream {
                            child,
                            stdin,
                            out_tx,
                            last_prompt_id,
                        };
                    }
                    Err(e) => {
                        eprintln!("tether-bridge: failed to spawn {}: {}", agy_bin, e);
                    }
                }
            }
        }
        if cfg.acp_cmd.is_empty() {
            return Self::Unavailable {
                out_tx,
                message: String::from("No Antigravity ACP backend is configured."),
            };
        }
        let mut cmd = Command::new(&cfg.acp_cmd[0]);
        cmd.env_remove(FAX_KEY_ENV);
        if cfg.acp_cmd.len() > 1 {
            cmd.args(&cfg.acp_cmd[1..]);
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        match cmd.spawn() {
            Ok(mut child) => {
                let stdin = child.stdin.take().expect("acp stdin");
                let stdout = child.stdout.take().expect("acp stdout");
                thread::spawn(move || {
                    let reader = BufReader::new(stdout);
                    for line in reader.lines().map_while(Result::ok) {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            if out_tx.send(Frame::acp(trimmed.as_bytes())).is_err() {
                                break;
                            }
                        }
                    }
                });
                Self::Subprocess { child, stdin }
            }
            Err(e) => {
                let message = format!("Could not start the Antigravity ACP backend: {}", e);
                eprintln!("tether-bridge: {}", message);
                Self::Unavailable { out_tx, message }
            }
        }
    }

    fn send_acp_json(&mut self, json: &str) {
        match self {
            Self::CodexExec { out_tx, base, workdir, thread, running } => {
                let method = json_get_str(json, "method").unwrap_or_default();
                let id = json_get_u64(json, "id").unwrap_or(1);
                match method.as_str() {
                    "initialize" => {
                        let reply = format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"protocolVersion\":1,\"agentInfo\":{{\"name\":\"Codex\",\"version\":\"codex-cli\"}}}}}}", id);
                        let _ = out_tx.send(Frame::acp(reply.as_bytes()));
                    }
                    "session/new" => {
                        *thread.lock().unwrap() = None;
                        let reply = format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"sessionId\":\"codex-live\"}}}}", id);
                        let _ = out_tx.send(Frame::acp(reply.as_bytes()));
                    }
                    "session/prompt" => {
                        let prompt = json_get_str(json, "text").unwrap_or_default();
                        eprintln!("tether-bridge: prompt sent to Codex");
                        let mut slot = running.lock().unwrap();
                        if slot.is_some() {
                            let _ = out_tx.send(acp_turn_error(id, "Codex is still answering the last message."));
                            return;
                        }
                        let mut cmd = Command::new(&base[0]);
                        cmd.env_remove(FAX_KEY_ENV);
                        cmd.args(&base[1..]);
                        if let Some(dir) = workdir.as_ref() { cmd.args(["-C", dir]).current_dir(dir); }
                        match thread.lock().unwrap().clone() {
                            Some(t) => { cmd.args(["resume", &t, &prompt]); }
                            None => { cmd.arg(format!("{}\n\n{}", CODEX_CONTEXT, prompt)); }
                        }
                        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
                        match cmd.spawn() {
                            Ok(mut child) => {
                                let stdout = child.stdout.take().expect("codex stdout");
                                let stderr = child.stderr.take().expect("codex stderr");
                                let tx = out_tx.clone();
                                let th = Arc::clone(thread);
                                let active = Arc::clone(running);
                                *slot = Some(child);
                                thread::spawn(move || codex_reader(stdout, stderr, tx, th, active, id));
                            }
                            Err(e) => {
                                let message = format!("Could not start Codex: {}", e);
                                let _ = out_tx.send(acp_turn_error(id, &message));
                            }
                        }
                    }
                    _ => {}
                }
            }
            Self::ClaudeStream { profile, stdin, out_tx, last_prompt_id, .. } => {
                let method = json_get_str(json, "method").unwrap_or_default();
                let id = json_get_u64(json, "id").unwrap_or(1);
                match method.as_str() {
                    "initialize" => {
                        let reply = format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"protocolVersion\":1,\"agentInfo\":{{\"name\":\"{}\",\"version\":\"claude-code\"}}}}}}", id, profile.name);
                        let _ = out_tx.send(Frame::acp(reply.as_bytes()));
                    }
                    "session/new" => {
                        let reply = format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"sessionId\":\"{}\"}}}}", id, profile.session);
                        let _ = out_tx.send(Frame::acp(reply.as_bytes()));
                    }
                    "session/prompt" => {
                        let prompt = json_get_str(json, "text").unwrap_or_default();
                        last_prompt_id.store(id, Ordering::SeqCst);
                        eprintln!("tether-bridge: prompt sent to {}", profile.name);
                        let line = format!("{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"{}\"}}}}", json_escape(&prompt));
                        if writeln!(stdin, "{}", line).and_then(|_| stdin.flush()).is_err()
                            && last_prompt_id.swap(0, Ordering::SeqCst) != 0
                        {
                            let message = format!("{} has exited. Stop and start it to reconnect.", profile.name);
                            let _ = out_tx.send(acp_turn_error(id, &message));
                        }
                    }
                    _ => {}
                }
            }
            Self::AgyStream {
                stdin,
                out_tx,
                last_prompt_id,
                ..
            } => {
                let method = json_get_str(json, "method").unwrap_or_default();
                let id = json_get_u64(json, "id").unwrap_or(1);
                match method.as_str() {
                    "initialize" => {
                        let reply = format!(
                            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"protocolVersion\":1,\"agentInfo\":{{\"name\":\"Antigravity\",\"version\":\"2.0\"}}}}}}",
                            id
                        );
                        let _ = out_tx.send(Frame::acp(reply.as_bytes()));
                    }
                    "session/new" => {
                        let reply = format!(
                            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"sessionId\":\"agy-live\"}}}}",
                            id
                        );
                        let _ = out_tx.send(Frame::acp(reply.as_bytes()));
                    }
                    "session/prompt" => {
                        let prompt = json_get_str(json, "text").unwrap_or_default();
                        last_prompt_id.store(id, Ordering::SeqCst);
                        eprintln!("tether-bridge: prompt sent to Antigravity");
                        let ndjson = format!(
                            "{{\"event\":\"user\",\"message\":{{\"content\":\"{}\"}}}}",
                            json_escape(&prompt)
                        );
                        if writeln!(stdin, "{}", ndjson).and_then(|_| stdin.flush()).is_err()
                            && last_prompt_id.swap(0, Ordering::SeqCst) != 0
                        {
                            let _ = out_tx.send(acp_turn_error(id, "Antigravity has exited. Stop and start it to reconnect."));
                        }
                    }
                    _ => {}
                }
            }
            Self::Subprocess { stdin, .. } => {
                let _ = writeln!(stdin, "{}", json.trim());
                let _ = stdin.flush();
            }
            Self::Unavailable { out_tx, message } => {
                if let Some(id) = json_get_u64(json, "id") {
                    let reply = format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":-32000,\"message\":\"{}\"}}}}", id, json_escape(message));
                    let _ = out_tx.send(Frame::acp(reply.as_bytes()));
                }
            }
            Self::Mock { out_tx, agent } => {
                let method = json_get_str(json, "method").unwrap_or_default();
                let id = json_get_u64(json, "id").unwrap_or(1);
                let name = match agent.as_str() { "claude" => "Claude", "codex" => "Codex", "deepseek" => "DeepSeek", _ => "Antigravity" };
                let session = format!("sexos-mock-{}", agent);
                match method.as_str() {
                    "initialize" => {
                        let reply = format!(
                            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"protocolVersion\":1,\"agentInfo\":{{\"name\":\"{} (Mock ACP)\",\"version\":\"2.0.0\"}}}}}}",
                            id, name
                        );
                        let _ = out_tx.send(Frame::acp(reply.as_bytes()));
                    }
                    "session/new" => {
                        let reply = format!(
                            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"sessionId\":\"{}\"}}}}",
                            id, session
                        );
                        let _ = out_tx.send(Frame::acp(reply.as_bytes()));
                    }
                    "session/prompt" => {
                        let prompt = json_get_str(json, "text").unwrap_or_default();
                        let chunk = format!(
                            "{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"{}\",\"update\":{{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{{\"type\":\"text\",\"text\":\"[{} ACP Bridge] Received: {}\"}}}}}}}}",
                            session, name, json_escape(&prompt)
                        );
                        let done = format!(
                            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"stopReason\":\"end_turn\"}}}}",
                            id
                        );
                        let _ = out_tx.send(Frame::acp(chunk.as_bytes()));
                        let _ = out_tx.send(Frame::acp(done.as_bytes()));
                    }
                    _ => {}
                }
            }
        }
    }
}

impl Drop for AcpBackend {
    fn drop(&mut self) {
        match self {
            Self::AgyStream { child, .. } | Self::Subprocess { child, .. } | Self::ClaudeStream { child, .. } => {
                let _ = child.kill();
                let _ = child.wait();
            }
            Self::CodexExec { running, .. } => {
                if let Some(mut child) = running.lock().unwrap().take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            Self::Mock { .. } | Self::Unavailable { .. } => {}
        }
    }
}

/// Turns one `codex exec --json` run's events into ACP updates: agent messages as
/// message chunks, MCP tool calls as tool-call updates, the turn's end as the prompt's
/// answer (exactly once, also when the run dies early).
fn codex_reader(
    stdout: std::process::ChildStdout,
    stderr: std::process::ChildStderr,
    tx: mpsc::Sender<Frame>,
    thread: Arc<Mutex<Option<String>>>,
    running: Arc<Mutex<Option<Child>>>,
    prompt_id: u64,
) {
    // Codex prints why it could not run (bad model, unknown thread...) on stderr, not as
    // an event: keep its last line for the chat if the turn never ends properly.
    let last_err = Arc::new(Mutex::new(String::new()));
    let keep = Arc::clone(&last_err);
    let err_reader = thread::spawn(move || {
        for l in BufReader::new(stderr).lines().map_while(Result::ok) {
            if !l.trim().is_empty() { *keep.lock().unwrap() = l.trim().chars().take(400).collect(); }
        }
    });
    let reader = BufReader::new(stdout);
    let mut outcome = None;
    let done = |tx: &mpsc::Sender<Frame>| { let _ = tx.send(Frame::acp(format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"stopReason\":\"end_turn\"}}}}", prompt_id).as_bytes())); };
    for line in reader.lines().map_while(Result::ok) {
        let line = line.trim();
        if line.is_empty() { continue; }
        let ty = json_get_str(line, "type").unwrap_or_default();
        // The item's own fields, past `"item":`.
        let item = line.find("\"item\"").map(|at| &line[at..]).unwrap_or("");
        let item_ty = json_get_str(item, "type").unwrap_or_default();
        match ty.as_str() {
            "thread.started" => {
                if let Some(t) = json_get_str(line, "thread_id") { *thread.lock().unwrap() = Some(t); }
            }
            "item.started" if item_ty == "mcp_tool_call" => {
                let tool = json_get_str(item, "tool").unwrap_or_else(|| String::from("tool"));
                let tid = json_get_str(item, "id").unwrap_or_default();
                eprintln!("tether-bridge: [codex tool] {}", tool);
                let _ = tx.send(Frame::acp(format!(
                    "{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"codex-live\",\"update\":{{\"sessionUpdate\":\"tool_call_update\",\"toolCallId\":\"{}\",\"title\":\"{}\",\"status\":\"running\"}}}}}}",
                    json_escape(&tid), json_escape(&tool)
                ).as_bytes()));
            }
            "item.completed" if item_ty == "agent_message" => {
                if let Some(text) = json_get_str(item, "text").filter(|t| !t.is_empty()) { let _ = tx.send(acp_text_chunk("codex-live", &text)); }
            }
            "turn.completed" if outcome.is_none() => outcome = Some(Ok(())),
            "error" if outcome.is_none() => {
                let why = json_get_str(line, "message").unwrap_or_else(|| String::from("Codex reported an error"));
                let _ = tx.send(acp_text_chunk("codex-live", &format!("[codex] {}", why)));
            }
            "turn.failed" if outcome.is_none() => {
                let why = json_get_str(line, "message").unwrap_or_else(|| String::from("Codex reported an error"));
                outcome = Some(Err(why));
            }
            _ => {}
        }
    }
    let _ = err_reader.join();
    let Some(mut child) = running.lock().unwrap().take() else { return; };
    let _ = child.wait();
    match outcome {
        Some(Ok(())) => done(&tx),
        Some(Err(why)) => { let _ = tx.send(acp_turn_error(prompt_id, &why)); }
        None => {
            let why = last_err.lock().unwrap();
            let message = if why.is_empty() { "Codex stopped without answering." } else { &why };
            let _ = tx.send(acp_turn_error(prompt_id, message));
        }
    }
}

/// Turns Claude Code's stream-json events into ACP updates: text deltas as message
/// chunks, tool uses as tool-call updates, the turn's result as the prompt's answer.
fn claude_reader(stdout: impl Read, tx: mpsc::Sender<Frame>, prompt_id: Arc<AtomicU64>, profile: ClaudeProfile) {
    let reader = BufReader::new(stdout);
    let mut streamed = false;
    for line in reader.lines().map_while(Result::ok) {
        let Ok(event) = serde_json::from_str::<serde_json::Value>(&line) else { continue; };
        let frames: Vec<Frame> = match event["type"].as_str().unwrap_or_default() {
            "stream_event" if event["event"]["delta"]["type"] == "text_delta" => {
                let text = event["event"]["delta"]["text"].as_str().unwrap_or_default();
                if text.is_empty() { Vec::new() } else { streamed = true; vec![acp_text_chunk(profile.session, text)] }
            }
            "assistant" => {
                let mut out = Vec::new();
                let blocks = event["message"]["content"].as_array().map(Vec::as_slice).unwrap_or_default();
                for block in blocks.iter().filter(|block| block["type"] == "tool_use") {
                    let name = block["name"].as_str().unwrap_or("tool");
                    let tid = block["id"].as_str().unwrap_or_default();
                    eprintln!("tether-bridge: [{} tool] {}", profile.caller, name);
                    out.push(Frame::acp(format!(
                        "{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"{}\",\"update\":{{\"sessionUpdate\":\"tool_call_update\",\"toolCallId\":\"{}\",\"title\":\"{}\",\"status\":\"running\"}}}}}}",
                        profile.session, json_escape(tid), json_escape(name)
                    ).as_bytes()));
                }
                out
            }
            "result" => {
                let mut out = Vec::new();
                let pid = prompt_id.swap(0, Ordering::SeqCst);
                if pid != 0 {
                    let text = event["result"].as_str().filter(|text| !text.is_empty());
                    if event["is_error"].as_bool() == Some(true) {
                        let why = text.or_else(|| event["subtype"].as_str()).unwrap_or("The provider reported an error.");
                        out.push(acp_turn_error(pid, why));
                    } else {
                        if let Some(text) = text.filter(|_| !streamed) {
                            out.push(acp_text_chunk(profile.session, text));
                        }
                        out.push(Frame::acp(format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"stopReason\":\"end_turn\"}}}}", pid).as_bytes()));
                    }
                }
                streamed = false;
                out
            }
            _ => Vec::new(),
        };
        for f in frames {
            if tx.send(f).is_err() { return; }
        }
    }
    let id = prompt_id.swap(0, Ordering::SeqCst);
    if id != 0 {
        let error = format!("{} disconnected before completing the turn.", profile.name);
        let _ = tx.send(acp_turn_error(id, &error));
    }
}

fn spawn_control_server(control_addr: String, state: Arc<BridgeState>) -> Result<TcpListener, String> {
    let listener = TcpListener::bind(&control_addr).map_err(|e| e.to_string())?;
    let listener_clone = listener.try_clone().map_err(|e| e.to_string())?;
    thread::spawn(move || {
        for conn in listener_clone.incoming().flatten() {
            let st = Arc::clone(&state);
            thread::spawn(move || {
                handle_control_client(conn, st);
            });
        }
    });
    Ok(listener)
}

fn handle_control_client(stream: TcpStream, state: Arc<BridgeState>) {
    let stream = Arc::new(stream);
    let mut reader = BufReader::new(&*stream);
    let mut line = String::new();
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            let reply = handle_control_request(trimmed, &state);
            let mut w = &*stream;
            let _ = writeln!(w, "{}", reply);
            let _ = w.flush();
        }
        line.clear();
    }
}

fn handle_control_request(input: &str, state: &BridgeState) -> String {
    let Ok(envelope) = Envelope::parse(input) else {
        return rpc_err_json(0, "bad_args", "Invalid local control envelope");
    };
    let method = envelope.method.as_deref().unwrap_or("status");
    let caller = envelope.caller.as_deref().unwrap_or("cli");
    let fax_key = envelope.fax_key.as_deref();
    let timeout_ms = envelope.timeout_ms.unwrap_or(15_000);
    let Some(params) = envelope.params_object() else {
        return rpc_err_json(0, "bad_args", "params must be a JSON object");
    };
    let safe_payload = |body: &str| !body.contains("\"fax_key\"")
        && !fax_key.is_some_and(|key| FaxKey::parse(key).is_some() && body.contains(key));

    let event = match method {
        "wave_event" => Some(FrameKind::WaveEvent),
        "snapshot_event" => Some(FrameKind::SnapshotEvent),
        _ => None,
    };
    if let Some(kind) = event {
        let generation = state.session_gen.load(Ordering::SeqCst);
        let _lease = match state.hardware.begin(caller, method, fax_key, generation) {
            Ok(lease) => lease,
            Err(Denied(code, message)) => return rpc_err_json(0, code, message),
        };
        if state.hardware.guarded() && state.kill_switch_active.load(Ordering::SeqCst) {
            return rpc_err_json(0, "kill_switch", "SexOS hardware kill switch is active");
        }
        let payload = envelope.device_event();
        if !safe_payload(&payload) {
            return rpc_err_json(0, "bad_args", "Fax credentials are local to the control envelope");
        }
        if let Some(writer) = state.session_writer(generation) {
            if writer.send(Frame::control(kind, payload.clone().into_bytes())).is_ok() {
                if kind == FrameKind::SnapshotEvent {
                    state.snapshots.lock().unwrap().push(payload);
                }
                return rpc_ok_json(0, "{\"sent\":true}");
            }
        }
        return rpc_err_json(0, "not_connected", "SexOS Tether app is not connected");
    }
    if !safe_payload(params) {
        return rpc_err_json(0, "bad_args", "Fax credentials are local to the control envelope");
    }
    state.call_rpc(method, params, caller, Duration::from_millis(timeout_ms), fax_key)
}

/// Each ACP backend retains its own conversation and output sender. The sender tags
/// every reply from that backend (including asynchronous updates and permission
/// requests) with the lane that originated it. ACP request IDs are only unique within
/// a lane, so a shared untagged output queue would misroute equal IDs.
struct AcpLanes {
    backends: HashMap<u32, AcpBackend>,
    stopped: HashSet<u32>,
}

impl AcpLanes {
    fn new() -> Self {
        Self { backends: HashMap::new(), stopped: HashSet::new() }
    }

    fn sender_for(stream_id: u32, out_tx: &mpsc::Sender<Frame>) -> mpsc::Sender<Frame> {
        if stream_id == STREAM_ACP {
            return out_tx.clone();
        }
        let (lane_tx, lane_rx) = mpsc::channel::<Frame>();
        let outbound = out_tx.clone();
        thread::spawn(move || {
            for mut frame in lane_rx {
                frame.stream_id = stream_id;
                if outbound.send(frame).is_err() { break; }
            }
        });
        lane_tx
    }

    fn select(&mut self, stream_id: u32, agent: &str, cfg: &BridgeConfig, out_tx: &mpsc::Sender<Frame>) {
        self.stopped.remove(&stream_id);
        // Stream zero retains the older app's switch semantics. The named lanes
        // open once and keep their backend alive while the user views another chat.
        if stream_id == STREAM_ACP || !self.backends.contains_key(&stream_id) {
            let tx = Self::sender_for(stream_id, out_tx);
            self.backends.insert(stream_id, AcpBackend::start_agent(cfg, agent, tx));
        }
    }

    fn stop(&mut self, stream_id: u32) {
        self.stopped.insert(stream_id);
        self.backends.remove(&stream_id);
    }

    fn send(&mut self, stream_id: u32, json: &str, cfg: &BridgeConfig, out_tx: &mpsc::Sender<Frame>) {
        if self.stopped.contains(&stream_id) { return; }
        if !self.backends.contains_key(&stream_id) {
            let Some(fixed_agent) = acp_agent_for_stream(stream_id) else { return; };
            let agent = if stream_id == STREAM_ACP { cfg.agent.as_str() } else { fixed_agent };
            self.select(stream_id, agent, cfg, out_tx);
        }
        if let Some(backend) = self.backends.get_mut(&stream_id) {
            backend.send_acp_json(json);
        }
    }
}

fn dispatch_incoming_frame(
    frame: Frame,
    acp: &mut AcpLanes,
    cfg: &BridgeConfig,
    state: &BridgeState,
    out_tx: &mpsc::Sender<Frame>,
    generation: u64,
) {
    if state.session_gen.load(Ordering::SeqCst) != generation {
        return;
    }
    match frame.kind {
        FrameKind::AcpJson => {
            if let Ok(s) = core::str::from_utf8(&frame.payload) {
                let lane = frame.stream_id;
                // Reject ACP on the control, log and RPC streams. Old clients use
                // stream zero; new clients can also use the reserved high chat streams.
                let Some(fixed_agent) = acp_agent_for_stream(lane) else { return; };
                let method = json_get_str(s, "method");
                if method.as_deref() == Some("tether/agent/stop") {
                    acp.stop(lane);
                    let id = json_get_u64(s, "id").unwrap_or(0);
                    let reply = format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"stopped\":true}}}}", id);
                    let _ = out_tx.send(Frame::acp_on(lane, reply.as_bytes()));
                    return;
                }
                if method.as_deref() == Some("tether/agent") {
                    let agent = json_get_str(s, "agent").unwrap_or_else(|| cfg.agent.clone());
                    let agent = match agent.as_str() { "claude" | "codex" | "deepseek" => agent, _ => String::from("antigravity") };
                    if lane != STREAM_ACP && agent != fixed_agent {
                        let id = json_get_u64(s, "id").unwrap_or(0);
                        let err = format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":-32602,\"message\":\"agent does not match ACP lane\"}}}}", id);
                        let _ = out_tx.send(Frame::acp_on(lane, err.as_bytes()));
                        return;
                    }
                    eprintln!("tether-bridge: SexOS selected agent {}", agent);
                    acp.select(lane, &agent, cfg, out_tx);
                    *state.agent.lock().unwrap() = agent.clone();
                    let id = json_get_u64(s, "id").unwrap_or(0);
                    let _ = out_tx.send(Frame::acp_on(lane, format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"agent\":\"{}\"}}}}", id, agent).as_bytes()));
                    return;
                }
                acp.send(lane, s, cfg, out_tx);
            }
        }
        FrameKind::RpcStreamChunk => {
            let pending = state.pending_rpcs.lock().unwrap();
            if let Some(pending) = pending.get(&frame.stream_id).filter(|p| p.generation == generation) {
                pending.chunks.lock().unwrap().extend_from_slice(&frame.payload);
            }
        }
        FrameKind::RpcResponse => {
            let reply = String::from_utf8_lossy(&frame.payload).into_owned();
            let mut pending = state.pending_rpcs.lock().unwrap();
            if pending.get(&frame.stream_id).is_some_and(|p| p.generation == generation) {
                if let Some(pending) = pending.remove(&frame.stream_id) {
                    let _ = pending.tx.send(reply);
                }
            }
        }
        FrameKind::CapabilitySync => {
            if let Some(&b) = frame.payload.first() {
                if let Some(new_cap) = CapabilityMode::from_u8(b) {
                    *state.capability_mode.lock().unwrap() = new_cap;
                    eprintln!(
                        "tether-bridge: SexOS capability changed to {}",
                        new_cap.label()
                    );
                }
            }
        }
        FrameKind::KillSwitch => {
            let active = frame.payload.first().copied().unwrap_or(1) != 0;
            state.kill_switch_active.store(active, Ordering::SeqCst);
            eprintln!("tether-bridge: SexOS kill switch = {}", active);
            if active {
                let mut pending = state.pending_rpcs.lock().unwrap();
                pending.retain(|_, p| {
                    if p.generation != generation { return true; }
                    let _ = p.tx.send(rpc_err_json(0, "kill_switch", "Aborted by SexOS Kill Switch"));
                    false
                });
            }
        }
        FrameKind::LogEvent => {
            let line = String::from_utf8_lossy(&frame.payload).into_owned();
            let mut logs = state.recent_logs.lock().unwrap();
            logs.push(line);
            if logs.len() > 2000 {
                let drain = logs.len() - 2000;
                logs.drain(..drain);
            }
        }
        FrameKind::Heartbeat => {
            // Only reply to explicit Ping frames; never echo Pong (prevents infinite ping-pong).
            if frame.payload.first() == Some(&HEARTBEAT_PING) {
                let _ = out_tx.send(Frame::heartbeat_pong(&frame.payload));
            }
        }
        _ => {
            if (frame.flags & FLAG_ERROR) != 0 {
                eprintln!("tether-bridge: error frame on stream {}", frame.stream_id);
            }
        }
    }
}

pub fn handle_sexos_session(
    mut stream: TcpStream,
    peer: String,
    cfg: &BridgeConfig,
    state: Arc<BridgeState>,
) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));

    let mut dec = FrameDecoder::new(true);
    let cap = match perform_host_handshake(&mut stream, &mut dec, cfg.pin.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("tether-bridge: handshake failed with {}: {}", peer, e);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    };

    let stream = Arc::new(stream);

    let (out_tx, out_rx) = mpsc::channel::<Frame>();
    let my_gen = {
        let mut writer = state.out_tx.lock().unwrap();
        let generation = state.session_gen.fetch_add(1, Ordering::SeqCst) + 1;
        // Preempt the previous stream before publishing its replacement writer.
        if let Some(old_stream) = state.active_stream.lock().unwrap().replace(Arc::clone(&stream)) {
            let _ = old_stream.shutdown(Shutdown::Both);
        }
        state.kill_switch_active.store(false, Ordering::SeqCst);
        *state.peer_addr.lock().unwrap() = Some(peer.clone());
        *state.capability_mode.lock().unwrap() = cap;
        *writer = Some((generation, out_tx.clone()));
        state.connected.store(true, Ordering::SeqCst);
        generation
    };

    eprintln!(
        "tether-bridge: SexOS connected from {} (gen={}, capability: {})",
        peer,
        my_gen,
        cap.label()
    );
    let session_closed = Arc::new(AtomicBool::new(false));
    let write_stream = Arc::clone(&stream);
    let writer_closed = Arc::clone(&session_closed);
    let writer_handle = thread::spawn(move || {
        let mut ping_seq: u64 = 1;
        loop {
            if writer_closed.load(Ordering::SeqCst) {
                break;
            }
            match out_rx.recv_timeout(HEARTBEAT_INTERVAL) {
                Ok(frame) => {
                    if writer_closed.load(Ordering::SeqCst) {
                        break;
                    }
                    let mut w = &*write_stream;
                    if w.write_all(&frame.to_bytes()).is_err() {
                        writer_closed.store(true, Ordering::SeqCst);
                        let _ = write_stream.shutdown(Shutdown::Both);
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if writer_closed.load(Ordering::SeqCst) {
                        break;
                    }
                    let ping = Frame::heartbeat_ping(ping_seq);
                    ping_seq = ping_seq.wrapping_add(1);
                    let mut w = &*write_stream;
                    if w.write_all(&ping.to_bytes()).is_err() {
                        writer_closed.store(true, Ordering::SeqCst);
                        let _ = write_stream.shutdown(Shutdown::Both);
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });

    let mut acp = AcpLanes::new();
    *state.agent.lock().unwrap() = cfg.agent.clone();

    // Drain any frames already buffered in `dec` from the handshake read.
    while let Ok(Some(frame)) = dec.next_frame() {
        dispatch_incoming_frame(frame, &mut acp, cfg, &state, &out_tx, my_gen);
    }

    let mut tmp = [0u8; 8192];
    let mut last_rx = Instant::now();
    let disconnect_reason: String;
    loop {
        if session_closed.load(Ordering::SeqCst) {
            disconnect_reason = String::from("writer closed");
            break;
        }
        let mut r = &*stream;
        match r.read(&mut tmp) {
            Ok(0) => {
                disconnect_reason = String::from("peer closed (EOF)");
                break;
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                if session_closed.load(Ordering::SeqCst)
                    || state.session_gen.load(Ordering::SeqCst) != my_gen
                {
                    disconnect_reason = String::from("preempted");
                    break;
                }
                if last_rx.elapsed() >= SESSION_IDLE_TIMEOUT {
                    disconnect_reason = String::from("heartbeat timeout (45s idle)");
                    break;
                }
                continue;
            }
            Err(e) => {
                disconnect_reason = format!("read error: {}", e);
                break;
            }
            Ok(n) => {
                last_rx = Instant::now();
                if let Err(e) = dec.push(&tmp[..n]) {
                    disconnect_reason = format!("buffer error: {:?}", e);
                    break;
                }
                let mut decode_err = None;
                loop {
                    match dec.next_frame() {
                        Ok(Some(frame)) => {
                            dispatch_incoming_frame(frame, &mut acp, cfg, &state, &out_tx, my_gen);
                        }
                        Ok(None) => break,
                        Err(e) => {
                            decode_err = Some(e);
                            break;
                        }
                    }
                }
                if let Some(e) = decode_err {
                    disconnect_reason = format!("decode error: {:?}", e);
                    break;
                }
            }
        }
    }

    // Signal writer to exit and shut down socket before joining.
    session_closed.store(true, Ordering::SeqCst);
    let _ = stream.shutdown(Shutdown::Both);

    // Only clear shared state if no newer session has already preempted us.
    {
        let mut writer = state.out_tx.lock().unwrap();
        if state.session_gen.load(Ordering::SeqCst) == my_gen {
            state.connected.store(false, Ordering::SeqCst);
            *state.peer_addr.lock().unwrap() = None;
            *writer = None;
            *state.active_stream.lock().unwrap() = None;
        }
    }
    state.pending_rpcs.lock().unwrap().retain(|_, p| {
        if p.generation != my_gen { return true; }
        let _ = p.tx.send(rpc_err_json(0, "not_connected", "The paired SexOS session disconnected"));
        false
    });

    // CRITICAL: drop `acp` (kills child & closes its stdout reader's `out_tx` clone)
    // and our own `out_tx` BEFORE joining `writer_handle` so `out_rx` disconnects
    // immediately and `writer_handle` drops its `Arc<TcpStream>` with zero FD leaks.
    drop(acp);
    drop(out_tx);
    drop(stream);
    let _ = writer_handle.join();
    eprintln!(
        "tether-bridge: SexOS {} (gen={}) disconnected ({})",
        peer, my_gen, disconnect_reason
    );
}

pub fn run_serve(mut cfg: BridgeConfig, show_pin: bool) -> Result<(), String> {
    let key = lease::env_key()?.as_deref().and_then(FaxKey::parse);
    let state = BridgeState::with_fax_key(key);
    let listener = TcpListener::bind(&cfg.listen_addr).map_err(|e| e.to_string())?;
    let control = spawn_control_server(cfg.control_addr.clone(), Arc::clone(&state))?;
    cfg.control_addr = control.local_addr().map_err(|e| e.to_string())?.to_string();
    let listener_addr = listener.local_addr().map_err(|e| e.to_string())?;
    eprintln!("tether-bridge v2 listening on {}", listener_addr);
    eprintln!("  control port : {} (for `tether-bridge mcp` & CLI)", cfg.control_addr);
    if let Some(pin) = &cfg.pin {
        if show_pin {
            eprintln!("  pairing PIN  : {}  (enter in SexOS Tether app)", pin);
        } else {
            eprintln!("  pairing PIN  : configured from file");
        }
    } else {
        eprintln!("  pairing PIN  : DISABLED (--no-auth lab mode)");
    }
    eprintln!(
        "  ACP backend  : {}",
        if cfg.mock_acp {
            "mock-acp".to_string()
        } else {
            cfg.acp_cmd.join(" ")
        }
    );

    let cfg = Arc::new(cfg);
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                let peer = stream
                    .peer_addr()
                    .map(|a| a.to_string())
                    .unwrap_or_else(|_| String::from("unknown"));
                let st = Arc::clone(&state);
                let cfg_c = Arc::clone(&cfg);
                thread::spawn(move || {
                    handle_sexos_session(stream, peer, &cfg_c, st);
                });
            }
            Err(e) => eprintln!("tether-bridge: accept error: {}", e),
        }
    }
    Ok(())
}

/// Sends a single JSON command to a running `tether-bridge serve` control port.
pub fn control_call(control_addr: &str, req_json: &str) -> Result<String, String> {
    let mut stream = TcpStream::connect(control_addr)
        .map_err(|e| format!("could not connect to tether-bridge at {}: {}", control_addr, e))?;
    writeln!(stream, "{}", req_json).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| e.to_string())?;
    Ok(line.trim().to_string())
}

/// Starts an ephemeral bridge on OS-assigned ports (used by integration tests).
#[cfg(test)]
pub fn start_test_bridge(pin: Option<String>) -> (String, String, Arc<BridgeState>) {
    let state = BridgeState::new();
    let ctrl = spawn_control_server(String::from("127.0.0.1:0"), Arc::clone(&state)).unwrap();
    let ctrl_addr = ctrl.local_addr().unwrap().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let listen_addr = listener.local_addr().unwrap().to_string();
    let cfg = Arc::new(BridgeConfig {
        listen_addr: listen_addr.clone(),
        control_addr: ctrl_addr.clone(),
        pin,
        acp_cmd: Vec::new(),
        mock_acp: true,
        agent: String::from("antigravity"),
        claude_cmd: Vec::new(),
        codex_cmd: Vec::new(), deepseek_cmd: None,
        workdir: None,
    });
    let st = Arc::clone(&state);
    thread::spawn(move || {
        let _keep_ctrl = ctrl;
        for conn in listener.incoming() {
            let Ok(stream) = conn else { break };
            let peer = stream
                .peer_addr()
                .map(|a| a.to_string())
                .unwrap_or_else(|_| String::from("test"));
            let st_c = Arc::clone(&st);
            let cfg_c = Arc::clone(&cfg);
            thread::spawn(move || {
                handle_sexos_session(stream, peer, &cfg_c, st_c);
            });
        }
    });
    (listen_addr, ctrl_addr, state)
}

#[cfg(test)]
mod lane_tests {
    use super::*;
    use tether_proto::frame::{STREAM_ACP_CLAUDE, STREAM_ACP_CODEX, STREAM_ACP_DEEPSEEK};

    fn mock_cfg() -> BridgeConfig {
        BridgeConfig {
            listen_addr: String::new(), control_addr: String::new(), pin: None,
            acp_cmd: Vec::new(), mock_acp: true, agent: String::from("antigravity"),
            claude_cmd: Vec::new(), codex_cmd: Vec::new(), deepseek_cmd: None, workdir: None,
        }
    }

    #[test]
    fn claude_turn_uses_the_outer_event_type_and_finishes_exactly_once() {
        for (line, expected) in [
            (r#"{"terminal_reason":{"type":"end_turn"},"is_error":false,"result":"ready","type":"result"}"#, "result"),
            (r#"{"terminal_reason":{"type":"provider_error"},"is_error":true,"result":"provider rejected the prompt","type":"result"}"#, "error"),
        ] {
            let lines = format!("{line}\n{line}\n");
            let (tx, rx) = mpsc::channel();
            let prompt = Arc::new(AtomicU64::new(17));
            claude_reader(lines.as_bytes(), tx, Arc::clone(&prompt), CLAUDE);
            assert_eq!(prompt.load(Ordering::SeqCst), 0);
            let responses: Vec<_> = rx.try_iter().map(|frame| {
                serde_json::from_slice::<serde_json::Value>(&frame.payload).unwrap()
            }).filter(|response| response["id"] == 17).collect();
            assert_eq!(responses.len(), 1);
            assert!(responses[0][expected].is_object(), "{}", responses[0]);
        }
    }

    #[test]
    fn interleaved_chats_keep_equal_request_ids_in_their_lanes() {
        let cfg = mock_cfg();
        let state = BridgeState::new();
        let (tx, rx) = mpsc::channel();
        let mut lanes = AcpLanes::new();
        let chats = [
            (STREAM_ACP, "antigravity", "alpha"),
            (STREAM_ACP_CLAUDE, "claude", "bravo"),
            (STREAM_ACP_CODEX, "codex", "charlie"),
            (STREAM_ACP_DEEPSEEK, "deepseek", "delta"),
        ];
        for (lane, agent, _) in chats {
            let select = format!("{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tether/agent\",\"params\":{{\"agent\":\"{}\"}}}}", agent);
            dispatch_incoming_frame(Frame::acp_on(lane, select.as_bytes()), &mut lanes, &cfg, &state, &tx, 0);
            dispatch_incoming_frame(Frame::acp_on(lane, b"{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"initialize\"}"), &mut lanes, &cfg, &state, &tx, 0);
            dispatch_incoming_frame(Frame::acp_on(lane, b"{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"session/new\"}"), &mut lanes, &cfg, &state, &tx, 0);
        }
        assert_eq!(lanes.backends.len(), 4);
        for (lane, _, text) in chats {
            let prompt = format!("{{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"session/prompt\",\"params\":{{\"text\":\"{}\"}}}}", text);
            dispatch_incoming_frame(Frame::acp_on(lane, prompt.as_bytes()), &mut lanes, &cfg, &state, &tx, 0);
        }
        let mut received: HashMap<u32, Vec<String>> = HashMap::new();
        for _ in 0..chats.len() * 5 {
            let frame = rx.recv_timeout(Duration::from_secs(3)).expect("all four chats reply");
            assert_eq!(frame.kind, FrameKind::AcpJson);
            received.entry(frame.stream_id).or_default().push(String::from_utf8(frame.payload).unwrap());
        }
        for (lane, agent, text) in chats {
            let replies = received.get(&lane).expect("lane reply").join("\n");
            assert!(replies.contains(&format!("\"agent\":\"{}\"", agent)), "{replies}");
            assert!(replies.contains(&format!("sexos-mock-{}", agent)), "{replies}");
            assert!(replies.contains(text), "{replies}");
            assert!(replies.contains("\"id\":10,\"result\""), "{replies}");
            for (_, other, other_text) in chats {
                if other != agent { assert!(!replies.contains(other_text), "{replies}"); }
            }
        }
    }

    #[test]
    fn stopping_deepseek_keeps_other_lanes_alive_and_only_explicit_start_reopens_it() {
        let cfg = mock_cfg();
        let state = BridgeState::new();
        let (tx, rx) = mpsc::channel();
        let mut lanes = AcpLanes::new();
        let deepseek = br#"{"jsonrpc":"2.0","id":1,"method":"tether/agent","params":{"agent":"deepseek"}}"#;
        let claude = br#"{"jsonrpc":"2.0","id":2,"method":"tether/agent","params":{"agent":"claude"}}"#;
        let stop = br#"{"jsonrpc":"2.0","id":3,"method":"tether/agent/stop"}"#;
        let prompt = br#"{"jsonrpc":"2.0","id":4,"method":"session/prompt","params":{"text":"still here"}}"#;
        for (lane, request) in [
            (STREAM_ACP_DEEPSEEK, deepseek.as_slice()),
            (STREAM_ACP_CLAUDE, claude.as_slice()),
            (STREAM_ACP_DEEPSEEK, stop.as_slice()),
            (STREAM_ACP_DEEPSEEK, prompt.as_slice()),
            (STREAM_ACP_CLAUDE, prompt.as_slice()),
        ] {
            dispatch_incoming_frame(Frame::acp_on(lane, request), &mut lanes, &cfg, &state, &tx, 0);
        }
        assert!(!lanes.backends.contains_key(&STREAM_ACP_DEEPSEEK));
        assert!(lanes.backends.contains_key(&STREAM_ACP_CLAUDE));
        for _ in 0..5 {
            let reply = rx.recv_timeout(Duration::from_secs(1)).unwrap();
            let payload = String::from_utf8_lossy(&reply.payload);
            assert!(reply.stream_id != STREAM_ACP_DEEPSEEK || !payload.contains("still here"));
        }
        dispatch_incoming_frame(Frame::acp_on(STREAM_ACP_DEEPSEEK, deepseek), &mut lanes, &cfg, &state, &tx, 0);
        assert!(lanes.backends.contains_key(&STREAM_ACP_DEEPSEEK));
        assert!(lanes.backends.contains_key(&STREAM_ACP_CLAUDE));
    }

    #[test]
    fn named_chat_lane_rejects_another_agent_without_replacing_backend() {
        let cfg = mock_cfg();
        let state = BridgeState::new();
        let (tx, rx) = mpsc::channel();
        let mut lanes = AcpLanes::new();
        let bad = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tether/agent\",\"params\":{\"agent\":\"codex\"}}";
        dispatch_incoming_frame(Frame::acp_on(STREAM_ACP_CLAUDE, bad), &mut lanes, &cfg, &state, &tx, 0);
        let reply = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(reply.stream_id, STREAM_ACP_CLAUDE);
        assert!(String::from_utf8_lossy(&reply.payload).contains("agent does not match ACP lane"));
        assert!(lanes.backends.is_empty());
    }
}

#[cfg(test)]
mod codex_tests {
    use super::*;

    /// A stand-in `codex`: prints `codex exec --json` events, its last argument echoed
    /// in the agent message, so the test sees what each run was asked and whether it resumed.
    fn fake_codex() -> String {
        let path = std::env::temp_dir().join(format!("fake-codex-{}.sh", std::process::id()));
        std::fs::write(&path, concat!(
            "#!/bin/sh\n",
            "for a in \"$@\"; do last=\"$a\"; done\n",
            "case \" $* \" in *\" resume \"*) r=1;; *) r=0;; esac\n",
            "echo '{\"type\":\"thread.started\",\"thread_id\":\"t-123\"}'\n",
            "echo '{\"type\":\"turn.started\"}'\n",
            "echo '{\"type\":\"item.started\",\"item\":{\"id\":\"item_1\",\"type\":\"mcp_tool_call\",\"server\":\"sexos-tether\",\"tool\":\"sysinfo\",\"status\":\"in_progress\"}}'\n",
            "printf '{\"type\":\"item.completed\",\"item\":{\"id\":\"item_2\",\"type\":\"agent_message\",\"text\":\"resume=%s last=%s\"}}\\n' \"$r\" \"$(printf %s \"$last\" | tail -c 5)\"\n",
            "echo '{\"type\":\"turn.completed\",\"usage\":{}}'\n",
            "sleep 0.2\n",
        )).unwrap();
        path.display().to_string()
    }

    fn collect(rx: &mpsc::Receiver<Frame>, until_id: u64) -> Vec<String> {
        let mut out = Vec::new();
        let end = format!("\"id\":{},\"result\":{{\"stopReason\"", until_id);
        while let Ok(f) = rx.recv_timeout(Duration::from_secs(10)) {
            let s = String::from_utf8_lossy(&f.payload).into_owned();
            let stop = s.contains(&end);
            out.push(s);
            if stop { break; }
        }
        out
    }

    #[test]
    fn codex_backend_runs_then_resumes_its_thread() {
        let (tx, rx) = mpsc::channel();
        let cfg = BridgeConfig {
            listen_addr: String::new(), control_addr: String::from("127.0.0.1:7179"), pin: None,
            acp_cmd: Vec::new(), mock_acp: false, agent: String::from("codex"),
            claude_cmd: Vec::new(), codex_cmd: vec![String::from("/bin/sh"), fake_codex()], deepseek_cmd: None, workdir: None,
        };
        let mut acp = AcpBackend::start_agent(&cfg, "codex", tx);
        acp.send_acp_json("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}");
        let init = String::from_utf8_lossy(&rx.recv_timeout(Duration::from_secs(5)).unwrap().payload).into_owned();
        assert!(init.contains("\"name\":\"Codex\""), "{init}");
        acp.send_acp_json("{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"session/new\"}");
        assert!(String::from_utf8_lossy(&rx.recv_timeout(Duration::from_secs(5)).unwrap().payload).contains("codex-live"));

        acp.send_acp_json("{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"session/prompt\",\"params\":{\"text\":\"hello\"}}");
        let first = collect(&rx, 3).join("\n");
        assert!(first.contains("\"title\":\"sysinfo\""), "{first}");
        assert!(first.contains("resume=0 last=hello"), "{first}");
        assert!(first.contains("\"id\":3,\"result\":{\"stopReason\":\"end_turn\"}"), "{first}");

        // The second message resumes the thread the first run named.
        acp.send_acp_json("{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"session/prompt\",\"params\":{\"text\":\"again\"}}");
        let second = collect(&rx, 4).join("\n");
        assert!(second.contains("resume=1 last=again"), "{second}");
        assert!(second.contains("\"id\":4,\"result\":{\"stopReason\":\"end_turn\"}"), "{second}");
    }
}

#[cfg(test)]
#[path = "fax_tests.rs"]
mod fax_tests;
