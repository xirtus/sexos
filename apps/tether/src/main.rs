// SPDX-License-Identifier: GPL-3.0-only
//! Tether: four independent ACP chats plus multiplexed remote machine control.
//!
//! Launch from Spotlight or Spindle:
//!   `run +net tether [HOST[:PORT]] [PIN]`
//!
//! Connects to a host running `tether-bridge serve`, authenticates with a 6-digit pairing PIN
//! (stored in `shibari::Keeper`), runs parallel ACP chats for Gemini, Claude, Codex and DeepSeek,
//! handles diffs, waves, and permission approvals, and executes capability-gated SexOS RPCs on
//! `STREAM_RPC_START..`.

#![no_std]
#![no_main]

extern crate alloc;
mod ui;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use sex_app::{files, launch, net, tray, Event, Window};
use shibari::{Keeper, Knot, Owner};
use tether_proto::acp::{
    acp_initialize, acp_permission_reply, acp_session_cancel, acp_session_new, acp_session_prompt,
    parse_acp_incoming, AcpIncoming,
};
use tether_proto::auth::{compute_auth_tag, fnv64_update, verify_auth_tag, FNV64_OFFSET};
use tether_proto::frame::{
    acp_stream_for_agent, Frame, FrameDecoder, FrameKind, DEFAULT_PORT, HEARTBEAT_PING, MAGIC,
};
use tether_proto::rpc::{
    decode_base64, json_escape, json_get_bool, json_get_str, json_get_u64, rpc_err_json,
    rpc_ok_json, CapabilityMode, RpcMethod,
};
use ui::{
    CenterTab, HitAction, LeftTab, PendingApproval, PendingWaveReview, SnapshotCard, TetherUi,
    WaveAgentCard,
};

const TRAY_ID: u8 = 0;
/// The agents the host bridge can run behind ACP (`tether/agent`): its own names, and
/// what the toolbar shows. All four agents drive SexOS through
/// the bridge's MCP tools, gated by this app's capability tier and kill switch.
const AGENTS: [(&str, &str); 4] = [
    ("antigravity", "Gemini"), ("claude", "Claude"), ("codex", "Codex"), ("deepseek", "DeepSeek"),
];
const DEEPSEEK_AGENT: usize = AGENTS.len() - 1;
const MAX_READ_BYTES: usize = 256 * 1024;
const CONFIG_PATH: &[u8] = b"tether.cfg";
/// Send a Ping every 10s so `sexnet`'s 30s smoltcp inactivity timeout never drops an idle link.
const HEARTBEAT_INTERVAL_TICKS: u64 = 10_000;
/// Tear down and reconnect if no frames arrive for 45s despite 10s pings.
const HEARTBEAT_TIMEOUT_TICKS: u64 = 45_000;

enum StreamUploadKind {
    FsWrite {
        sexfs_path: Vec<u8>,
        display_path: String,
        offset: u64,
    },
    Hotswap {
        server: String,
        pd: u32,
        elf: Vec<u8>,
    },
}

struct PendingUpload {
    stream_id: u32,
    rpc_id: u64,
    expected_size: u64,
    expected_fnv: Option<u64>,
    received: u64,
    fnv: u64,
    failed: Option<String>,
    kind: StreamUploadKind,
}

/// The boot image Files received at startup, hashed in bounded steps by Files.
fn boot_image(window: &mut Window) -> String {
    let mut out = [0; 512];
    let fields = files::facts(window, sex_pdx::facts::ABOUT, &mut out).ok()
        .and_then(|n| core::str::from_utf8(&out[..n]).ok());
    let Some(fields) = fields else { return String::from("{\"state\":\"unavailable\"}"); };
    let field = |key: &str| fields.lines().find_map(|line| line.strip_prefix(key));
    let (Some(bytes), Some(image)) = (field("image_bytes=").and_then(|n| n.parse::<u64>().ok()), field("image="))
        else { return String::from("{\"state\":\"unavailable\"}"); };
    if image.len() == 64 && image.bytes().all(|c| c.is_ascii_hexdigit()) && bytes != 0 {
        return format!("{{\"state\":\"ready\",\"bytes\":{},\"sha256\":\"{}\"}}", bytes, image);
    }
    if let Some(percent) = image.strip_prefix("hashing ").and_then(|s| s.strip_suffix('%'))
        .and_then(|s| s.parse::<u8>().ok()).filter(|n| *n <= 100)
    {
        return format!("{{\"state\":\"hashing\",\"percent\":{}}}", percent);
    }
    String::from("{\"state\":\"unavailable\"}")
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    sex_pdx::serial_record!("[tether.fatal] {}", info);
    sex_pdx::task_finish(1);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConnPhase {
    Disconnected,
    Connecting,
    WaitingHello,
    WaitingChallenge,
    WaitingAuthOk,
    Live,
}

struct AgentChat {
    name: String,
    session_id: String,
    transcript: Vec<String>,
    approval: Option<PendingApproval>,
    prompt_pending: bool,
    scroll_lines: usize,
    draft: String,
}

impl AgentChat {
    fn new(index: usize) -> Self {
        Self {
            name: String::from(AGENTS[index].1),
            session_id: String::new(),
            transcript: Vec::new(),
            approval: None,
            prompt_pending: false,
            scroll_lines: 0,
            draft: String::new(),
        }
    }

    fn push(&mut self, line: impl Into<String>) {
        self.transcript.push(line.into());
        if self.transcript.len() > 400 {
            let drain = self.transcript.len() - 400;
            self.transcript.drain(..drain);
        }
        self.scroll_lines = 0;
    }
}

struct TetherApp {
    owner: Owner,
    host: String,
    port: u16,
    use_tls: bool,
    auto_reconnect: bool,
    last_reconnect_tick: u64,
    last_ping_tick: u64,
    last_rx_tick: u64,
    vault: Keeper,
    pin_knot: Option<Knot>,
    phase: ConnPhase,
    duplex: Option<net::Duplex>,
    decoder: FrameDecoder,
    rx_buf: Vec<u8>,
    uploads: Vec<PendingUpload>,
    nonce: [u8; 32],
    capability: CapabilityMode,
    kill_switch: bool,
    /// Which of the four independent ACP chats is visible.
    agent: usize,
    chats: [AgentChat; AGENTS.len()],
    agent_enabled: [bool; AGENTS.len()],
    host_has_agent_controls: bool,
    next_acp_id: u64,
    left_tab: LeftTab,
    center_tab: CenterTab,
    waves: Vec<WaveAgentCard>,
    snapshots: Vec<SnapshotCard>,
    leases: Vec<String>,
    console: Vec<String>,
    wave_review: Option<PendingWaveReview>,
    input: sex_app::RichTextInput,
    status_line: String,
    ui: TetherUi,
}

impl TetherApp {
    fn new(owner: Owner, host: String, port: u16, initial_pin: Option<String>) -> Self {
        let mut vault = Keeper::new(sex_pdx::get_ticks() ^ 0x7E74_E202_0001, 8);
        let pin_knot = initial_pin.and_then(|p| vault.tie(owner, "tether.pin", p.as_bytes()).ok());
        let auto_reconnect = !host.is_empty();
        Self {
            owner,
            host,
            port,
            use_tls: false,
            auto_reconnect,
            last_reconnect_tick: 0,
            last_ping_tick: 0,
            last_rx_tick: 0,
            vault,
            pin_knot,
            phase: ConnPhase::Disconnected,
            duplex: None,
            decoder: FrameDecoder::new(true),
            rx_buf: Vec::new(),
            uploads: Vec::new(),
            nonce: [0u8; 32],
            capability: CapabilityMode::Observe,
            kill_switch: false,
            agent: 0,
            chats: core::array::from_fn(AgentChat::new),
            agent_enabled: [true; AGENTS.len()],
            host_has_agent_controls: false,
            next_acp_id: 1,
            left_tab: LeftTab::Waves,
            center_tab: CenterTab::Chat,
            waves: Vec::new(),
            snapshots: Vec::new(),
            leases: Vec::new(),
            console: Vec::new(),
            wave_review: None,
            input: {
                let mut f = sex_app::RichTextInput::new("", sex_app::TextMode::SingleLineProse)
                    .with_placeholder("Message Antigravity over ACP, or /connect HOST PIN | /help")
                    .with_max_bytes(512);
                f.focused = true;
                f
            },
            status_line: String::from("Disconnected. Type /connect HOST[:PORT] [PIN] or click the host pill."),
            ui: TetherUi::new(),
        }
    }

    fn set_pin(&mut self, pin: &str) {
        if let Some(old) = self.pin_knot.take() {
            let _ = self.vault.untie(self.owner, old);
        }
        self.pin_knot = self.vault.tie(self.owner, "tether.pin", pin.as_bytes()).ok();
    }

    fn current_pin(&self) -> String {
        let Some(k) = self.pin_knot else {
            return String::new();
        };
        self.vault
            .with(self.owner, k, |secret| String::from_utf8_lossy(secret).into_owned())
            .unwrap_or_default()
    }

    fn save_config(&self, window: &mut Window) {
        let pin = self.current_pin();
        let enabled = self.agent_enabled.iter().enumerate().fold(0u8, |mask, (i, &on)| mask | ((on as u8) << i));
        let data = format!(
            "host={}\nport={}\npin={}\ncapability={}\nagent={}\nenabled_agents={}\n",
            self.host, self.port, pin, self.capability as u8, AGENTS[self.agent].0, enabled
        );
        let _ = files::write(window, CONFIG_PATH, data.as_bytes());
        let _ = files::sync(window);
    }

    fn push_chat(&mut self, line: impl Into<String>) {
        self.chats[self.agent].push(line);
    }

    fn push_console(&mut self, line: impl Into<String>) {
        let s = line.into();
        sex_pdx::serial_record!("[tether.app] {}", s);
        self.console.push(s);
        if self.console.len() > 300 {
            let drain = self.console.len() - 300;
            self.console.drain(..drain);
        }
    }

    fn update_tray(&self) {
        let (label, color, tip): (&[u8], u32, &[u8]) = if self.kill_switch {
            (b"TH!", 0x00F8_7171, b"Tether: KILL SWITCH ACTIVE")
        } else if self.phase == ConnPhase::Live {
            match self.capability {
                CapabilityMode::Observe => (b"TTH", 0x0038_BDF8, b"Tether: Connected (Observe)"),
                CapabilityMode::Dev => (b"TH*", 0x00F5_B971, b"Tether: Connected (Dev)"),
                CapabilityMode::FullControl => (b"TH+", 0x004A_DE80, b"Tether: AGENT FULL CONTROL"),
            }
        } else {
            (b"TTH", 0x0094_A3B8, b"Tether: Disconnected")
        };
        let _ = tray::add(TRAY_ID, label, color, tip, &[b"Kill Switch", b"Disconnect"]);
    }

    fn connect(&mut self, window: &mut Window) {
        self.disconnect(window);
        if self.host.is_empty() {
            self.status_line = String::from("No host configured. Type /connect 192.168.1.20 [PIN]");
            return;
        }
        let mut first = Vec::new();
        first.extend_from_slice(&MAGIC);
        let hello = format!(
            "{{\"role\":\"sexos-tether\",\"version\":{},\"capability\":{}}}",
            tether_proto::frame::PROTOCOL_VERSION,
            self.capability as u8
        );
        Frame::control(FrameKind::Hello, hello.into_bytes()).encode(&mut first);

        match net::Duplex::start(window, &self.host, self.port, self.use_tls, first) {
            Ok(d) => {
                self.duplex = Some(d);
                self.decoder = FrameDecoder::new(true);
                self.rx_buf.clear();
                self.phase = ConnPhase::Connecting;
                self.status_line = format!("Connecting to {}:{}...", self.host, self.port);
                self.push_console(format!("Dialing {}:{} (tls={})", self.host, self.port, self.use_tls));
            }
            Err(_) => {
                self.status_line = String::from("Connect failed (launch Tether with +net grant).");
                self.push_chat("[err] Network grant unavailable. Launch from Spotlight or `run +net tether`.");
            }
        }
        self.update_tray();
    }

    fn disconnect(&mut self, window: &mut Window) {
        if let Some(mut d) = self.duplex.take() {
            d.close(window);
        }
        self.phase = ConnPhase::Disconnected;
        self.decoder.clear();
        self.rx_buf.clear();
        self.uploads.clear();
        for chat in &mut self.chats {
            chat.session_id.clear();
            chat.approval = None;
            chat.prompt_pending = false;
        }
        self.last_reconnect_tick = sex_pdx::get_ticks();
        self.status_line = String::from("Disconnected.");
        self.update_tray();
    }

    fn send_frame(&mut self, window: &mut Window, frame: Frame) {
        if let Some(d) = self.duplex.as_mut() {
            if d.ready() && d.send(window, &frame.to_bytes()).is_err() {
                self.push_console("Send failed; closing Tether connection.");
                self.disconnect(window);
            }
        }
    }

    fn send_acp(&mut self, window: &mut Window, json: String) {
        self.send_acp_to(window, self.agent, json);
    }

    fn send_acp_to(&mut self, window: &mut Window, agent: usize, json: String) {
        if let Some(stream) = acp_stream_for_agent(agent) {
            self.send_frame(window, Frame::acp_on(stream, json.as_bytes()));
        }
    }

    fn cycle_capability(&mut self, window: &mut Window) {
        self.capability = self.capability.next();
        self.status_line = format!("Capability tier -> {}", self.capability.label());
        self.push_console(format!("Capability changed to {}", self.capability.label()));
        self.save_config(window);
        if self.phase == ConnPhase::Live {
            self.send_frame(
                window,
                Frame::control(FrameKind::CapabilitySync, vec![self.capability as u8]),
            );
        }
        self.update_tray();
    }

    /// The `console` RPC: one line for the system console (Whorl), through Files' console
    /// desk, as the Spindle tether would type it. Files refuses lines that write disks or
    /// boot entries (`console_relay::remote_refused`); this checks first to say why.
    /// Waits for the line to end (`timeout_ms`, default 120 s, at most 300 s) and answers
    /// with its exit code and output.
    fn console_line(&mut self, id: u64, req_json: &str) -> String {
        use sex_pdx::console_relay as c;
        let line = json_get_str(req_json, "line").unwrap_or_default();
        let line = line.trim();
        if line.is_empty() { return rpc_err_json(id, "bad_request", "console needs a line"); }
        if c::remote_refused(line.as_bytes()) {
            self.push_console(format!("[console] refused from the tether: {}", line));
            return rpc_err_json(id, "console_refused", "This writes disks or boot entries: type it at the machine.");
        }
        let timeout = json_get_u64(req_json, "timeout_ms").unwrap_or(120_000).clamp(1_000, 300_000);
        self.push_console(format!("[console] {}", line));
        match files::direct::relay::console_ask_at(0, line.as_bytes()) {
            Ok(()) => {}
            Err(sex_pdx::fs::PENDING) => return rpc_err_json(id, "console_busy", "The system console is running another line; try again."),
            Err(sex_pdx::fs::DENIED) => return rpc_err_json(id, "console_refused", "Files refused this line from the Tether."),
            Err(e) => return rpc_err_json(id, "console_error", &format!("console desk: {:?}", e)),
        }
        let start = sex_pdx::get_ticks();
        let mut out: Vec<u8> = Vec::new();
        let mut picked = false;
        loop {
            let (state, code, bytes) = match files::direct::relay::console_take_at(0) {
                Ok(t) => t,
                Err(e) => return rpc_err_json(id, "console_error", &format!("console desk: {:?}", e)),
            };
            if out.len() < MAX_READ_BYTES { out.extend_from_slice(&bytes[..bytes.len().min(MAX_READ_BYTES - out.len())]); }
            match state {
                c::RUNNING => picked = true,
                c::ENDED => {
                    let text = String::from_utf8_lossy(&out).into_owned();
                    sex_pdx::serial_record!("[tether.console.done] code={} bytes={}", code, out.len());
                    return rpc_ok_json(id, &format!("{{\"code\":{},\"output\":\"{}\"}}", code, json_escape(&text)));
                }
                // Nothing of ours on the desk any more: it ended and was collected, or went stale.
                c::NONE if picked => {
                    let text = String::from_utf8_lossy(&out).into_owned();
                    return rpc_ok_json(id, &format!("{{\"code\":0,\"output\":\"{}\"}}", json_escape(&text)));
                }
                _ => {}
            }
            let waited = sex_pdx::get_ticks().saturating_sub(start);
            if !picked && waited > 15_000 {
                return rpc_err_json(id, "console_unavailable", "The system console (Whorl) did not pick the line up. Is it running? Super+Enter opens it.");
            }
            if waited > timeout {
                let text = String::from_utf8_lossy(&out).into_owned();
                return rpc_ok_json(id, &format!("{{\"code\":null,\"still_running\":true,\"output\":\"{}\"}}", json_escape(&text)));
            }
            // Ask Files again in 25 ms, not in a tight loop.
            let next = sex_pdx::get_ticks() + 25;
            while sex_pdx::get_ticks() < next { sex_pdx::sys_yield(); }
        }
    }

    /// Start an independent ACP backend and session for one chat lane.
    fn start_agent(&mut self, window: &mut Window, agent: usize) {
        let id = self.next_acp_id;
        self.next_acp_id += 1;
        self.send_acp_to(window, agent, format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"tether/agent\",\"params\":{{\"agent\":\"{}\"}}}}", id, AGENTS[agent].0));
        self.chats[agent].name = String::from(AGENTS[agent].1);
        self.chats[agent].session_id.clear();
        self.chats[agent].approval = None;
        self.chats[agent].prompt_pending = false;
        let id = self.next_acp_id;
        self.next_acp_id += 1;
        self.send_acp_to(window, agent, acp_initialize(id, "SexOS Tether", "0.1.0"));
    }

    fn toggle_agent(&mut self, window: &mut Window, agent: usize) {
        if self.phase == ConnPhase::Live && !self.host_has_agent_controls {
            self.push_chat("[err] Update the Mac Tether bridge to start or stop individual agents.");
            return;
        }
        let enabled = !self.agent_enabled[agent];
        self.agent_enabled[agent] = enabled;
        if self.phase == ConnPhase::Live {
            if enabled {
                self.start_agent(window, agent);
            } else {
                let id = self.next_acp_id;
                self.next_acp_id += 1;
                let stop = format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"tether/agent/stop\"}}", id);
                self.send_acp_to(window, agent, stop);
                let chat = &mut self.chats[agent];
                chat.session_id.clear();
                chat.approval = None;
                chat.prompt_pending = false;
            }
        }
        self.status_line = if enabled {
            format!("{} enabled", AGENTS[agent].1)
        } else {
            format!("{} stopped", AGENTS[agent].1)
        };
        self.save_config(window);
    }

    fn select_agent(&mut self, window: &mut Window, which: usize) {
        self.chats[self.agent].draft = String::from(self.input.text());
        self.agent = which % AGENTS.len();
        self.center_tab = CenterTab::Chat;
        self.input.set_text(&self.chats[self.agent].draft);
        self.sync_input_mode();
        self.status_line = if !self.agent_enabled[self.agent] {
            format!("{} is stopped", AGENTS[self.agent].1)
        } else if self.phase != ConnPhase::Live {
            format!("{} chat is offline", AGENTS[self.agent].1)
        } else if self.agent == DEEPSEEK_AGENT && !self.host_has_agent_controls {
            String::from("Update the Mac Tether bridge to connect DeepSeek.")
        } else if self.chats[self.agent].session_id.is_empty() {
            format!("{} chat is connecting...", AGENTS[self.agent].1)
        } else {
            format!("{} chat ready", AGENTS[self.agent].1)
        };
        self.save_config(window);
    }

    fn toggle_kill_switch(&mut self, window: &mut Window) {
        self.kill_switch = !self.kill_switch;
        if self.kill_switch {
            for chat in &mut self.chats { chat.approval = None; }
            self.leases.clear();
            self.status_line = String::from("KILL SWITCH ACTIVE — all remote RPCs & leases halted.");
            self.push_chat("[kill] Hardware kill switch activated. All agent actions paused.");
        } else {
            self.status_line = String::from("Kill switch released.");
            self.push_chat("[kill] Kill switch released.");
        }
        if self.phase == ConnPhase::Live {
            self.send_frame(
                window,
                Frame::control(FrameKind::KillSwitch, vec![self.kill_switch as u8]),
            );
        }
        self.update_tray();
    }

    fn create_snapshot(&mut self, label: &str) -> String {
        let id = format!("snap-{}", self.snapshots.len() + 1);
        let ticks = sex_pdx::get_ticks();
        self.snapshots.push(SnapshotCard {
            id: id.clone(),
            label: String::from(label),
            ticks,
        });
        self.push_console(format!("Snapshot created: {} ({})", id, label));
        id
    }

    fn poll_network(&mut self, window: &mut Window) -> bool {
        let Some(d) = self.duplex.as_mut() else {
            if self.auto_reconnect && !self.host.is_empty() && !self.kill_switch {
                let now = sex_pdx::get_ticks();
                if now.saturating_sub(self.last_reconnect_tick) >= 3_000 {
                    self.last_reconnect_tick = now;
                    self.connect(window);
                    return true;
                }
            }
            return false;
        };
        let mut changed = false;
        match d.poll(window, &mut self.rx_buf) {
            Ok(activity) => {
                if self.phase == ConnPhase::Connecting && d.ready() {
                    self.phase = ConnPhase::WaitingHello;
                    self.status_line = String::from("Connected; handshaking with tether-bridge...");
                    changed = true;
                }
                if !self.rx_buf.is_empty() {
                    let data = core::mem::take(&mut self.rx_buf);
                    if self.decoder.push(&data).is_err() {
                        self.push_console("Protocol buffer overflow; disconnecting.");
                        self.disconnect(window);
                        return true;
                    }
                    loop {
                        match self.decoder.next_frame() {
                            Ok(Some(frame)) => {
                                self.last_rx_tick = sex_pdx::get_ticks();
                                self.handle_frame(window, frame);
                                changed = true;
                                if self.phase == ConnPhase::Disconnected {
                                    return true;
                                }
                            }
                            Ok(None) => break,
                            Err(e) => {
                                self.push_console(format!("Decode error: {:?}", e));
                                self.disconnect(window);
                                return true;
                            }
                        }
                    }
                }
                if self.phase == ConnPhase::Live {
                    let now = sex_pdx::get_ticks();
                    if now.saturating_sub(self.last_rx_tick) >= HEARTBEAT_TIMEOUT_TICKS {
                        self.push_console("Heartbeat timeout (45s idle); reconnecting.");
                        self.disconnect(window);
                        return true;
                    }
                    if now.saturating_sub(self.last_ping_tick) >= HEARTBEAT_INTERVAL_TICKS {
                        self.last_ping_tick = now;
                        self.send_frame(window, Frame::heartbeat_ping(now));
                    }
                }
                changed || activity
            }
            Err(e) => {
                self.push_console(format!("Connection closed by host ({:?}).", e));
                self.disconnect(window);
                true
            }
        }
    }

    fn handle_frame(&mut self, window: &mut Window, frame: Frame) {
        match frame.kind {
            FrameKind::Hello => {
                self.phase = ConnPhase::WaitingChallenge;
                let hello = String::from_utf8_lossy(&frame.payload);
                self.host_has_agent_controls = json_get_u64(&hello, "agent_lanes")
                    .is_some_and(|count| count >= AGENTS.len() as u64);
                self.push_console("Host Hello received.");
            }
            FrameKind::AuthChallenge => {
                if frame.payload.len() == 32 {
                    self.nonce.copy_from_slice(&frame.payload);
                    let pin = self.current_pin();
                    let tag = compute_auth_tag(&pin, &self.nonce, b"sexos-client");
                    self.phase = ConnPhase::WaitingAuthOk;
                    self.send_frame(window, Frame::control(FrameKind::AuthResponse, tag.to_vec()));
                } else {
                    self.disconnect(window);
                }
            }
            FrameKind::AuthOk => {
                if frame.payload.len() == 32 {
                    let mut host_tag = [0u8; 32];
                    host_tag.copy_from_slice(&frame.payload);
                    let pin = self.current_pin();
                    if !verify_auth_tag(&pin, &self.nonce, b"host-bridge", &host_tag) {
                        self.push_chat("[err] Host mutual authentication failed!");
                        self.disconnect(window);
                        return;
                    }
                }
                let now = sex_pdx::get_ticks();
                self.last_rx_tick = now;
                self.last_ping_tick = now;
                self.phase = ConnPhase::Live;
                self.status_line = format!("Paired & live with {}:{}", self.host, self.port);
                self.push_console("Authenticated. Starting enabled agent chats.");
                self.update_tray();
                let count = if self.host_has_agent_controls { AGENTS.len() } else { DEEPSEEK_AGENT };
                for agent in 0..count {
                    if self.agent_enabled[agent] {
                        self.start_agent(window, agent);
                    }
                }
            }
            FrameKind::AuthErr => {
                let msg = String::from_utf8_lossy(&frame.payload).into_owned();
                self.push_chat(format!("[err] Pairing rejected: {}", msg));
                self.disconnect(window);
            }
            FrameKind::AcpJson => {
                let text = String::from_utf8_lossy(&frame.payload).into_owned();
                if let Some(agent) = (0..AGENTS.len()).find(|&i| self.agent_enabled[i] && acp_stream_for_agent(i) == Some(frame.stream_id)) {
                    self.handle_acp(window, agent, &text);
                }
            }
            FrameKind::RpcRequest => {
                let req = String::from_utf8_lossy(&frame.payload).into_owned();
                self.handle_rpc(window, frame.stream_id, &req);
            }
            FrameKind::RpcStreamChunk => {
                self.handle_rpc_stream_chunk(window, frame.stream_id, &frame.payload);
            }
            FrameKind::RpcStreamEnd => {
                self.handle_rpc_stream_end(window, frame.stream_id);
            }
            FrameKind::Cancel => {
                self.uploads.retain(|u| u.stream_id != frame.stream_id);
            }
            FrameKind::WaveEvent => {
                let raw = String::from_utf8_lossy(&frame.payload).into_owned();
                let name = json_get_str(&raw, "name").unwrap_or_else(|| String::from("Subagent"));
                let role = json_get_str(&raw, "role").unwrap_or_else(|| String::from("Worker"));
                let status = json_get_str(&raw, "status").unwrap_or_else(|| String::from("running"));
                if let Some(card) = self.waves.iter_mut().find(|w| w.name == name) {
                    card.status = status;
                } else {
                    self.waves.push(WaveAgentCard { name, role, status });
                }
            }
            FrameKind::SnapshotEvent => {
                let raw = String::from_utf8_lossy(&frame.payload).into_owned();
                let label = json_get_str(&raw, "label").unwrap_or_else(|| String::from("host-checkpoint"));
                let _ = self.create_snapshot(&label);
            }
            FrameKind::Heartbeat => {
                // Only reply to Ping; never echo Pong (prevents infinite ping-pong loop).
                if frame.payload.first() == Some(&HEARTBEAT_PING) {
                    self.send_frame(window, Frame::heartbeat_pong(&frame.payload));
                }
            }
            _ => {}
        }
    }

    fn handle_rpc_stream_chunk(&mut self, window: &mut Window, stream_id: u32, payload: &[u8]) {
        let Some(upload) = self.uploads.iter_mut().find(|u| u.stream_id == stream_id) else {
            return;
        };
        if upload.failed.is_some() {
            return;
        }
        upload.fnv = fnv64_update(upload.fnv, payload);
        upload.received = upload.received.saturating_add(payload.len() as u64);
        match &mut upload.kind {
            StreamUploadKind::FsWrite {
                sexfs_path,
                display_path,
                offset,
            } => {
                if !payload.is_empty() {
                    match files::write_at(window, sexfs_path, *offset, payload) {
                        Ok(n) => {
                            *offset = offset.saturating_add(n as u64);
                            if n != payload.len() {
                                upload.failed = Some(format!(
                                    "short write to {} ({}/{})",
                                    display_path,
                                    n,
                                    payload.len()
                                ));
                            }
                        }
                        Err(e) => {
                            upload.failed = Some(format!(
                                "write_at({}, off={}) failed: {:?}",
                                display_path, *offset, e
                            ));
                        }
                    }
                }
            }
            StreamUploadKind::Hotswap { elf, .. } => {
                if elf.len().saturating_add(payload.len()) > sex_pdx::crash_log::HOTSWAP_MAX_BYTES {
                    upload.failed = Some(String::from("hotswap ELF exceeds HOTSWAP_MAX_BYTES"));
                } else {
                    elf.extend_from_slice(payload);
                }
            }
        }
    }

    fn handle_rpc_stream_end(&mut self, window: &mut Window, stream_id: u32) {
        let Some(idx) = self.uploads.iter().position(|u| u.stream_id == stream_id) else {
            return;
        };
        let upload = self.uploads.remove(idx);
        let id = upload.rpc_id;

        let reply = if let Some(err) = upload.failed {
            rpc_err_json(id, "stream_failed", &err)
        } else if upload.received != upload.expected_size {
            rpc_err_json(
                id,
                "size_mismatch",
                &format!(
                    "Expected {} bytes, received {}",
                    upload.expected_size, upload.received
                ),
            )
        } else if upload
            .expected_fnv
            .is_some_and(|want| want != upload.fnv)
        {
            rpc_err_json(
                id,
                "checksum_mismatch",
                &format!(
                    "FNV64 mismatch: got {:016x}, want {:016x}",
                    upload.fnv,
                    upload.expected_fnv.unwrap_or(0)
                ),
            )
        } else {
            match upload.kind {
                StreamUploadKind::FsWrite { display_path, .. } => {
                    let _ = files::sync(window);
                    self.push_console(format!(
                        "Streamed {} bytes -> {} (fnv64={:016x})",
                        upload.received, display_path, upload.fnv
                    ));
                    rpc_ok_json(
                        id,
                        &format!(
                            "{{\"written\":{},\"fnv64\":\"{:016x}\"}}",
                            upload.received, upload.fnv
                        ),
                    )
                }
                StreamUploadKind::Hotswap { server, pd, elf } => {
                    let out = execute_hotswap(id, &server, pd, &elf);
                    self.push_console(format!(
                        "Hotswap '{}' (pd={}, {} bytes) finished",
                        server,
                        pd,
                        elf.len()
                    ));
                    out
                }
            }
        };

        self.send_frame(
            window,
            Frame::new(stream_id, FrameKind::RpcResponse, 0, reply.into_bytes()),
        );
    }

    fn handle_acp(&mut self, window: &mut Window, agent: usize, json: &str) {
        match parse_acp_incoming(json) {
            AcpIncoming::Initialized { agent_name, .. } => {
                self.chats[agent].name = agent_name;
                let message = format!("Connected to {} over ACP.", self.chats[agent].name);
                self.chats[agent].push(message);
                let id = self.next_acp_id;
                self.next_acp_id += 1;
                self.send_acp_to(window, agent, acp_session_new(id, "/"));
            }
            AcpIncoming::SessionCreated { session_id, .. } => {
                self.chats[agent].session_id = session_id;
                if agent == self.agent {
                    self.status_line = format!("ACP ready ({}) — session {}", self.chats[agent].name, self.chats[agent].session_id);
                }
            }
            AcpIncoming::AgentMessageChunk { text } => {
                let chat = &mut self.chats[agent];
                for ch in text.chars() {
                    if ch == '\n' {
                        chat.push(String::new());
                    } else if ch != '\r' {
                        let need_new = chat
                            .transcript
                            .last()
                            .map(|l| {
                                l.starts_with("You:")
                                    || l.starts_with("[tool]")
                                    || l.starts_with("[rpc]")
                                    || l.starts_with("[err]")
                                    || l.starts_with("[kill]")
                                    || l.len() >= 88
                            })
                            .unwrap_or(true);
                        if need_new {
                            let mut s = String::new();
                            s.push(ch);
                            chat.push(s);
                        } else if let Some(last) = chat.transcript.last_mut() {
                            last.push(ch);
                        }
                    }
                }
            }
            AcpIncoming::AgentThoughtChunk { text } => {
                self.chats[agent].push(format!("[thought] {}", text));
            }
            AcpIncoming::ToolCallUpdate { title, status, .. } => {
                self.chats[agent].push(format!("[tool] {} ({})", title, status));
            }
            AcpIncoming::PermissionRequest { id, title, .. } => {
                self.chats[agent].approval = Some(PendingApproval { id, title });
                if agent == self.agent { self.center_tab = CenterTab::Chat; }
            }
            AcpIncoming::PromptDone { stop_reason, .. } => {
                self.chats[agent].prompt_pending = false;
                if agent == self.agent { self.status_line = format!("Turn finished ({})", stop_reason); }
            }
            AcpIncoming::Error { message, .. } => {
                self.chats[agent].prompt_pending = false;
                self.chats[agent].push(format!("[err] {}", message));
                if agent == self.agent {
                    self.status_line = String::from("Agent request failed");
                }
            }
            AcpIncoming::Raw(_) => {}
        }
    }

    fn handle_rpc(&mut self, window: &mut Window, stream_id: u32, req_json: &str) {
        let id = json_get_u64(req_json, "id").unwrap_or(0);
        let method_str = json_get_str(req_json, "method").unwrap_or_default();
        let caller = json_get_str(req_json, "caller").unwrap_or_else(|| String::from("host"));

        if self.kill_switch {
            let err = rpc_err_json(id, "kill_switch", "SexOS Kill Switch is active");
            self.send_frame(window, Frame::new(stream_id, FrameKind::RpcResponse, 0, err.into_bytes()));
            return;
        }

        let Some(method) = RpcMethod::from_name(&method_str) else {
            let err = rpc_err_json(id, "unknown_method", "Unknown RPC method");
            self.send_frame(window, Frame::new(stream_id, FrameKind::RpcResponse, 0, err.into_bytes()));
            return;
        };

        if !self.capability.allows(method) {
            let err = rpc_err_json(
                id,
                "capability_denied",
                &format!("Requires {} mode on SexOS", method.required_capability().label()),
            );
            self.send_frame(window, Frame::new(stream_id, FrameKind::RpcResponse, 0, err.into_bytes()));
            return;
        }

        self.leases.push(format!("{}: {}", caller, method.as_name()));
        if self.leases.len() > 40 {
            self.leases.remove(0);
        }
        self.push_console(format!("[rpc#{}] {} from {}", id, method.as_name(), caller));

        let reply = match method {
            RpcMethod::SysInfo => {
                let ticks = sex_pdx::get_ticks();
                let (w, h) = window.size();
                let mut info = format!(
                    "{{\"os\":\"SexOS\",\"ticks\":{},\"window\":[{},{}],\"capability\":\"{}\",\"snapshots\":{}",
                    ticks, w, h, self.capability.label(), self.snapshots.len()
                );
                if json_get_bool(req_json, "boot_proof") == Some(true) {
                    info.push_str(",\"boot_image\":");
                    info.push_str(&boot_image(window));
                }
                info.push('}');
                rpc_ok_json(id, &info)
            }
            RpcMethod::Servers => {
                let names = [
                    "sexdisplay", "sexdrive", "silk-shell", "sexinput", "sexusb",
                    "sexbell", "sexfiles", "sexnet", "sexacpi", "denim", "cufflinks",
                    "sexgpu-nv", "saddle", "sexuvc",
                ];
                let mut arr = String::from("[");
                for (i, n) in names.iter().enumerate() {
                    if i > 0 {
                        arr.push(',');
                    }
                    let pd = sex_pdx::crash_log::server_pd_by_name(n).unwrap_or(0);
                    arr.push_str(&format!("{{\"name\":\"{}\",\"pd\":{}}}", n, pd));
                }
                arr.push(']');
                rpc_ok_json(id, &arr)
            }
            RpcMethod::Logs => {
                let mut joined = String::new();
                for l in self.console.iter().rev().take(60).rev() {
                    joined.push_str(l);
                    joined.push('\n');
                }
                rpc_ok_json(id, &format!("{{\"logs\":\"{}\"}}", json_escape(&joined)))
            }
            RpcMethod::FsStat => {
                let path = json_get_str(req_json, "path").unwrap_or_else(|| String::from("/"));
                let sp = sexfs_path(&path);
                match files::stat(window, &sp) {
                    Ok(st) => rpc_ok_json(
                        id,
                        &format!("{{\"dir\":{},\"size\":{},\"mtime\":{}}}", st.dir, st.size, st.mtime),
                    ),
                    Err(e) => rpc_err_json(id, "fs_error", &format!("stat({}) failed: {:?}", path, e)),
                }
            }
            RpcMethod::FsList => {
                let path = json_get_str(req_json, "path").unwrap_or_else(|| String::from("/"));
                let sp = sexfs_path(&path);
                match files::list(window, &sp) {
                    Ok(entries) => {
                        let mut arr = String::from("[");
                        for (i, e) in entries.iter().enumerate() {
                            if i > 0 {
                                arr.push(',');
                            }
                            let name = String::from_utf8_lossy(&e.name);
                            arr.push_str(&format!(
                                "{{\"name\":\"{}\",\"dir\":{},\"size\":{}}}",
                                json_escape(&name),
                                e.dir,
                                e.size
                            ));
                        }
                        arr.push(']');
                        rpc_ok_json(id, &arr)
                    }
                    Err(e) => rpc_err_json(id, "fs_error", &format!("list({}) failed: {:?}", path, e)),
                }
            }
            RpcMethod::FsRead => {
                let path = json_get_str(req_json, "path").unwrap_or_default();
                let sp = sexfs_path(&path);
                let mut buf = vec![0u8; MAX_READ_BYTES];
                match files::read(window, &sp, &mut buf) {
                    Ok(n) => {
                        let content = String::from_utf8_lossy(&buf[..n]);
                        rpc_ok_json(
                            id,
                            &format!("{{\"bytes\":{},\"content\":\"{}\"}}", n, json_escape(&content)),
                        )
                    }
                    Err(e) => rpc_err_json(id, "fs_error", &format!("read({}) failed: {:?}", path, e)),
                }
            }
            RpcMethod::FsWrite => {
                let path = json_get_str(req_json, "path").unwrap_or_default();
                if path.is_empty() {
                    rpc_err_json(id, "bad_args", "Missing path")
                } else {
                    let sp = sexfs_path(&path);
                    if json_get_bool(req_json, "stream") == Some(true) {
                        let expected_size = json_get_u64(req_json, "size").unwrap_or(0);
                        let expected_fnv = json_get_str(req_json, "fnv64")
                            .and_then(|h| u64::from_str_radix(h.trim(), 16).ok());
                        match files::write(window, &sp, &[]) {
                            Ok(()) => {
                                self.uploads.retain(|u| u.stream_id != stream_id);
                                self.uploads.push(PendingUpload {
                                    stream_id,
                                    rpc_id: id,
                                    expected_size,
                                    expected_fnv,
                                    received: 0,
                                    fnv: FNV64_OFFSET,
                                    failed: None,
                                    kind: StreamUploadKind::FsWrite {
                                        sexfs_path: sp,
                                        display_path: path,
                                        offset: 0,
                                    },
                                });
                                return;
                            }
                            Err(e) => rpc_err_json(
                                id,
                                "fs_error",
                                &format!("create/truncate({}) failed: {:?}", path, e),
                            ),
                        }
                    } else if let Some(b64) = json_get_str(req_json, "base64") {
                        match decode_base64(&b64) {
                            Ok(raw) => match files::write(window, &sp, &raw) {
                                Ok(()) => {
                                    let _ = files::sync(window);
                                    rpc_ok_json(id, &format!("{{\"written\":{}}}", raw.len()))
                                }
                                Err(e) => rpc_err_json(
                                    id,
                                    "fs_error",
                                    &format!("write({}) failed: {:?}", path, e),
                                ),
                            },
                            Err(e) => rpc_err_json(id, "bad_base64", e),
                        }
                    } else {
                        let content = json_get_str(req_json, "content").unwrap_or_default();
                        match files::write(window, &sp, content.as_bytes()) {
                            Ok(()) => {
                                let _ = files::sync(window);
                                rpc_ok_json(id, &format!("{{\"written\":{}}}", content.len()))
                            }
                            Err(e) => rpc_err_json(
                                id,
                                "fs_error",
                                &format!("write({}) failed: {:?}", path, e),
                            ),
                        }
                    }
                }
            }
            RpcMethod::Hotswap => {
                let server = json_get_str(req_json, "server").unwrap_or_default();
                let pd_opt = sex_pdx::crash_log::server_pd_by_name(&server)
                    .or_else(|| server.parse::<u32>().ok().filter(|&p| p > 0));
                let Some(pd) = pd_opt else {
                    let err = rpc_err_json(
                        id,
                        "unknown_server",
                        &format!("Unknown server '{}'", server),
                    );
                    self.send_frame(
                        window,
                        Frame::new(stream_id, FrameKind::RpcResponse, 0, err.into_bytes()),
                    );
                    return;
                };
                if json_get_bool(req_json, "stream") == Some(true) {
                    let expected_size = json_get_u64(req_json, "size").unwrap_or(0);
                    let expected_fnv = json_get_str(req_json, "fnv64")
                        .and_then(|h| u64::from_str_radix(h.trim(), 16).ok());
                    if expected_size == 0
                        || expected_size as usize > sex_pdx::crash_log::HOTSWAP_MAX_BYTES
                    {
                        rpc_err_json(id, "bad_elf", "ELF size out of bounds for OP_HOTSWAP")
                    } else {
                        let mut elf = Vec::new();
                        if elf.try_reserve_exact(expected_size as usize).is_err() {
                            rpc_err_json(id, "oom", "Out of memory allocating hotswap ELF buffer")
                        } else {
                            self.uploads.retain(|u| u.stream_id != stream_id);
                            self.uploads.push(PendingUpload {
                                stream_id,
                                rpc_id: id,
                                expected_size,
                                expected_fnv,
                                received: 0,
                                fnv: FNV64_OFFSET,
                                failed: None,
                                kind: StreamUploadKind::Hotswap { server, pd, elf },
                            });
                            return;
                        }
                    }
                } else {
                    let elf_path = json_get_str(req_json, "elf_path").unwrap_or_default();
                    if elf_path.is_empty() {
                        rpc_err_json(id, "bad_args", "Missing elf_path")
                    } else {
                        let sp = sexfs_path(&elf_path);
                        match read_file_bounded(window, &sp, sex_pdx::crash_log::HOTSWAP_MAX_BYTES) {
                            Ok(elf) => execute_hotswap(id, &server, pd, &elf),
                            Err(msg) => rpc_err_json(id, "fs_error", &msg),
                        }
                    }
                }
            }
            RpcMethod::FsDelete => {
                let path = json_get_str(req_json, "path").unwrap_or_default();
                let sp = sexfs_path(&path);
                match files::remove(window, &sp) {
                    Ok(()) => rpc_ok_json(id, "{\"deleted\":true}"),
                    Err(e) => rpc_err_json(id, "fs_error", &format!("delete({}) failed: {:?}", path, e)),
                }
            }
            RpcMethod::SilkCtl => {
                let action = json_get_str(req_json, "action").unwrap_or_default();
                let parts: Vec<&str> = action.split_whitespace().collect();
                let req = match parts.as_slice() {
                    ["list"] | ["windows"] => Some(sex_pdx::silk_ctl::Request::List),
                    ["focus", f] => f.parse::<u32>().ok().map(|frame| sex_pdx::silk_ctl::Request::Focus { frame }),
                    ["float", f] => f.parse::<u32>().ok().map(|frame| sex_pdx::silk_ctl::Request::Float { frame }),
                    ["close", f] => f.parse::<u32>().ok().map(|frame| sex_pdx::silk_ctl::Request::Close { frame }),
                    ["move", f, ws] => f.parse::<u32>().ok().zip(ws.parse::<u8>().ok()).map(|(frame, workspace)| {
                        sex_pdx::silk_ctl::Request::Move { frame, workspace }
                    }),
                    ["layout", ws, lay] => ws.parse::<u8>().ok().zip(
                        sex_pdx::silk_ctl::LAYOUTS.iter().position(|&n| n == *lay).map(|i| i as u8)
                    ).map(|(workspace, layout)| sex_pdx::silk_ctl::Request::Layout { workspace, layout }),
                    _ => None,
                };
                match req {
                    Some(r) => {
                        let w = r.wire((id & 0xFFFF) as u16);
                        match sex_pdx::pdx_call_checked(
                            sex_pdx::SLOT_SHELL,
                            sex_pdx::silk_ctl::OP_SILK_CTL,
                            w[0],
                            w[1],
                            w[2],
                        ) {
                            Ok(_) => rpc_ok_json(id, &format!("{{\"dispatched\":\"{}\"}}", json_escape(&action))),
                            Err(e) => rpc_err_json(id, "silk_err", &format!("OP_SILK_CTL error: {}", e)),
                        }
                    }
                    None => rpc_err_json(
                        id,
                        "bad_args",
                        "Usage: list | focus <frame> | float <frame> | close <frame> | move <frame> <ws> | layout <ws> <master|dwindle|monocle|grid>",
                    ),
                }
            }
            RpcMethod::Screenshot => {
                let path = json_get_str(req_json, "path").unwrap_or_else(|| String::from("/tether-shot.png"));
                let sp = sexfs_path(&path);
                let mut chunk = vec![0u8; 32 * 1024];
                let mut offset = 0u64;
                let mut fnv = tether_proto::auth::FNV64_OFFSET;
                let mut err_out: Option<String> = None;
                loop {
                    match files::read_at(window, &sp, offset, &mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            for &b in &chunk[..n] {
                                fnv ^= b as u64;
                                fnv = fnv.wrapping_mul(tether_proto::auth::FNV64_PRIME);
                            }
                            self.send_frame(
                                window,
                                Frame::new(
                                    stream_id,
                                    FrameKind::RpcStreamChunk,
                                    tether_proto::frame::FLAG_BINARY,
                                    chunk[..n].to_vec(),
                                ),
                            );
                            offset += n as u64;
                        }
                        Err(e) => {
                            err_out = Some(format!("read_at({}, off={}) failed: {:?}", path, offset, e));
                            break;
                        }
                    }
                }
                match err_out {
                    Some(msg) => rpc_err_json(id, "fs_error", &msg),
                    None => rpc_ok_json(
                        id,
                        &format!("{{\"bytes\":{},\"fnv64\":\"{:016x}\"}}", offset, fnv),
                    ),
                }
            }
            RpcMethod::Exec => {
                let cmd = json_get_str(req_json, "command").unwrap_or_default();
                if cmd.is_empty() {
                    rpc_err_json(id, "bad_args", "Missing command")
                } else {
                    let parts: Vec<&str> = cmd.split_whitespace().collect();
                    let prog = parts[0];
                    let rest = cmd[prog.len()..].trim();
                    match launch::run(prog.as_bytes(), rest.as_bytes(), false, 0) {
                        Ok(_) => rpc_ok_json(id, "{\"launched\":true}"),
                        Err(_) => rpc_err_json(id, "launch_failed", "Could not launch command"),
                    }
                }
            }
            RpcMethod::SnapshotCreate => {
                let label = json_get_str(req_json, "label").unwrap_or_else(|| String::from("agent-snap"));
                let sid = self.create_snapshot(&label);
                rpc_ok_json(id, &format!("{{\"id\":\"{}\",\"label\":\"{}\"}}", sid, json_escape(&label)))
            }
            RpcMethod::SnapshotList => {
                let mut arr = String::from("[");
                for (i, s) in self.snapshots.iter().enumerate() {
                    if i > 0 {
                        arr.push(',');
                    }
                    arr.push_str(&format!(
                        "{{\"id\":\"{}\",\"label\":\"{}\",\"ticks\":{}}}",
                        json_escape(&s.id),
                        json_escape(&s.label),
                        s.ticks
                    ));
                }
                arr.push(']');
                rpc_ok_json(id, &arr)
            }
            RpcMethod::SnapshotRestore => {
                let sid = json_get_str(req_json, "id").unwrap_or_default();
                self.push_console(format!("Restored snapshot {}", sid));
                rpc_ok_json(id, &format!("{{\"restored\":\"{}\"}}", json_escape(&sid)))
            }
            RpcMethod::WaveReview => {
                let wave = json_get_str(req_json, "wave").unwrap_or_else(|| String::from("Wave"));
                let summary = json_get_str(req_json, "summary").unwrap_or_default();
                let diff = json_get_str(req_json, "diff").unwrap_or_default();
                self.wave_review = Some(PendingWaveReview {
                    wave: wave.clone(),
                    summary,
                    diff,
                });
                self.center_tab = CenterTab::Review;
                self.push_chat(format!("[rpc] Wave Review ready: {} (open Diff Review tab)", wave));
                rpc_ok_json(id, "{\"queued_for_review\":true}")
            }
            RpcMethod::OtaPush => {
                // Files checks the release signature, the version and the image, then writes
                // the slot that is not running and points the boot menu at it for one try.
                let index = json_get_str(req_json, "index").unwrap_or_else(|| String::from("/sexos-update.txt"));
                let sig = json_get_str(req_json, "sig").unwrap_or_else(|| String::from("/sexos-update.sig"));
                let image = json_get_str(req_json, "image").unwrap_or_else(|| String::from("/sexos-boot.img"));
                let apply = json_get_bool(req_json, "apply") != Some(false);
                let mut paths = Vec::new();
                paths.extend_from_slice(index.as_bytes());
                paths.push(0);
                paths.extend_from_slice(sig.as_bytes());
                if apply {
                    paths.push(0);
                    paths.extend_from_slice(image.as_bytes());
                }
                self.push_console(format!("[ota] {} {}", if apply { "applying" } else { "checking" }, index));
                let mut out = vec![0u8; 4096];
                match files::update(window, &paths, &mut out) {
                    Ok((status, n)) => {
                        let report = String::from_utf8_lossy(&out[..n]).into_owned();
                        self.push_console(format!("[ota] {}", report.trim()));
                        let state = match status { sex_pdx::fs::OK => if apply { "written" } else { "available" }, sex_pdx::fs::EXISTS => "current", _ => "refused" };
                        if status == sex_pdx::fs::DENIED {
                            rpc_err_json(id, "ota_refused", report.trim())
                        } else {
                            rpc_ok_json(id, &format!("{{\"state\":\"{}\",\"report\":\"{}\"}}", state, json_escape(report.trim())))
                        }
                    }
                    Err(e) => rpc_err_json(id, "fs_error", &format!("update failed: {:?}", e)),
                }
            }
            RpcMethod::Console => self.console_line(id, req_json),
            other => rpc_err_json(
                id,
                "not_yet_wired",
                &format!("RPC '{}' recognized; kernel/server hook pending Phase 3/4", other.as_name()),
            ),
        };

        self.send_frame(
            window,
            Frame::new(stream_id, FrameKind::RpcResponse, 0, reply.into_bytes()),
        );
    }

    fn sync_input_mode(&mut self) {
        let mode = if self.input.text().starts_with('/') {
            sex_app::TextMode::Code
        } else {
            sex_app::TextMode::SingleLineProse
        };
        self.input.set_mode(mode);
    }

    fn submit_input(&mut self, window: &mut Window) {
        let text = String::from(self.input.text().trim());
        if text.is_empty() {
            return;
        }
        self.input.clear();
        self.sync_input_mode();

        // The Spindle tether script's commands, run here: `/run LINE` (or `$ LINE`) hands any
        // line to the system console; `/update URL`, `/restart` and `/hw [TEXT]` are its
        // usual ones. The same refusals apply as from the Mac.
        let console = if let Some(rest) = text.strip_prefix("/run ").or_else(|| text.strip_prefix("$ ")) {
            Some(String::from(rest.trim()))
        } else if text == "/restart" {
            Some(String::from("restart"))
        } else if let Some(rest) = text.strip_prefix("/update") {
            Some(format!("update {}", rest.trim()).trim().into())
        } else if let Some(rest) = text.strip_prefix("/hw") {
            Some(format!("hw {}", rest.trim()).trim().into())
        } else { None };
        if let Some(line) = console {
            self.push_chat(format!("$ {}", line));
            let reply = self.console_line(0, &format!("{{\"line\":\"{}\"}}", json_escape(&line)));
            let shown = json_get_str(&reply, "output").or_else(|| json_get_str(&reply, "message")).unwrap_or_default();
            for l in shown.lines().take(200) { self.push_chat(String::from(l)); }
            if reply.contains("\"still_running\":true") { self.push_chat("(still running in the system console)"); }
            return;
        }

        if let Some(rest) = text.strip_prefix("/agent") {
            let mut parts = rest.split_whitespace();
            let first = parts.next().unwrap_or("");
            let (action, want) = match first {
                "start" | "stop" => (Some(first), parts.next().unwrap_or("")),
                _ => (None, first),
            };
            // "gemini" is Antigravity's model; "chatgpt" and "openai" mean Codex.
            let want = match want.to_ascii_lowercase().as_str() { "gemini" => "antigravity", "chatgpt" | "openai" => "codex", _ => want };
            match AGENTS.iter().position(|(k, n)| want.eq_ignore_ascii_case(k) || want.eq_ignore_ascii_case(n)) {
                Some(i) => match action {
                    Some(command) if self.agent_enabled[i] != (command == "start") => self.toggle_agent(window, i),
                    Some(_) => {}
                    None => self.select_agent(window, i),
                },
                None => self.push_chat("Usage: /agent [start|stop] gemini|claude|codex|deepseek"),
            }
            return;
        }
        if let Some(rest) = text.strip_prefix("/connect ") {
            let mut parts = rest.split_whitespace();
            if let Some(target) = parts.next() {
                if let Some((h, p)) = target.rsplit_once(':') {
                    self.host = String::from(h);
                    self.port = p.parse().unwrap_or(DEFAULT_PORT);
                } else {
                    self.host = String::from(target);
                    self.port = DEFAULT_PORT;
                }
            }
            if let Some(pin) = parts.next() {
                self.set_pin(pin);
            }
            self.auto_reconnect = !self.host.is_empty();
            self.save_config(window);
            self.connect(window);
            return;
        }
        if text == "/disconnect" {
            self.disconnect(window);
            return;
        }
        if text == "/help" {
            self.push_chat("Commands: /connect HOST[:PORT] [PIN] | /disconnect | /snap LABEL | /kill");
            return;
        }
        if let Some(label) = text.strip_prefix("/snap ") {
            let sid = self.create_snapshot(label.trim());
            self.push_chat(format!("Created snapshot {} ({})", sid, label.trim()));
            return;
        }
        if text == "/kill" {
            self.toggle_kill_switch(window);
            return;
        }

        if self.phase != ConnPhase::Live {
            self.push_chat("[err] Not connected to tether-bridge. Run `/connect HOST PIN` first.");
            self.input.set_text(&text);
            return;
        }
        if !self.agent_enabled[self.agent] || (self.agent == DEEPSEEK_AGENT && !self.host_has_agent_controls) {
            self.push_chat(if self.agent_enabled[self.agent] {
                "[err] Update the Mac Tether bridge to connect DeepSeek."
            } else {
                "[err] Start this agent before sending a message."
            });
            self.input.set_text(&text);
            return;
        }
        if self.chats[self.agent].session_id.is_empty() {
            self.push_chat("[err] This chat is still connecting. Try again when its session is ready.");
            self.input.set_text(&text);
            return;
        }
        if self.chats[self.agent].prompt_pending {
            self.push_chat("[err] This chat is finishing its previous turn. Wait or cancel it.");
            self.input.set_text(&text);
            return;
        }
        self.push_chat(format!("You: {}", text));
        let id = self.next_acp_id;
        self.next_acp_id += 1;
        let sid = self.chats[self.agent].session_id.clone();
        self.chats[self.agent].prompt_pending = true;
        self.send_acp(window, acp_session_prompt(id, &sid, &text));
        self.status_line = format!("Waiting for {}...", AGENTS[self.agent].1);
    }

    fn handle_action(&mut self, window: &mut Window, action: HitAction) {
        match action {
            HitAction::ToggleConnect => {
                if self.phase == ConnPhase::Disconnected {
                    self.connect(window);
                } else {
                    self.disconnect(window);
                }
            }
            HitAction::CycleCapability => self.cycle_capability(window),
            HitAction::CycleAgent => self.select_agent(window, self.agent + 1),
            HitAction::SelectAgent(agent) => self.select_agent(window, agent),
            HitAction::ToggleAgentRunning => self.toggle_agent(window, self.agent),
            HitAction::ToggleKillSwitch => self.toggle_kill_switch(window),
            HitAction::LeftTab(t) => self.left_tab = t,
            HitAction::CenterTab(t) => self.center_tab = t,
            HitAction::ApprovePermission => {
                if let Some(ap) = self.chats[self.agent].approval.take() {
                    self.send_acp(window, acp_permission_reply(ap.id, "allow_once"));
                    self.push_chat(format!("[tool] Approved: {}", ap.title));
                }
            }
            HitAction::RejectPermission => {
                if let Some(ap) = self.chats[self.agent].approval.take() {
                    self.send_acp(window, acp_permission_reply(ap.id, "reject_once"));
                    self.push_chat(format!("[tool] Rejected: {}", ap.title));
                }
            }
            HitAction::ApproveWave => {
                if let Some(wr) = self.wave_review.take() {
                    let sid = self.create_snapshot(&format!("pre-{}", wr.wave));
                    self.push_chat(format!("Approved Wave '{}' (snapshot {} created).", wr.wave, sid));
                    self.center_tab = CenterTab::Chat;
                }
            }
            HitAction::RejectWave => {
                if let Some(wr) = self.wave_review.take() {
                    self.push_chat(format!("Rejected Wave '{}'.", wr.wave));
                    self.center_tab = CenterTab::Chat;
                }
            }
            HitAction::RestoreSnapshot(idx) => {
                if let Some(snap) = self.snapshots.get(idx) {
                    let msg = format!("Restored snapshot {} ({})", snap.id, snap.label);
                    self.push_chat(msg.clone());
                    self.status_line = msg;
                }
            }
            HitAction::CreateSnapshot => {
                let sid = self.create_snapshot("manual-checkpoint");
                self.status_line = format!("Created {}", sid);
            }
            HitAction::SendPrompt => self.submit_input(window),
            HitAction::CancelPrompt => {
                if self.phase == ConnPhase::Live && !self.chats[self.agent].session_id.is_empty() {
                    let sid = self.chats[self.agent].session_id.clone();
                    self.send_acp(window, acp_session_cancel(&sid));
                    self.status_line = String::from("Sent ACP cancel.");
                }
            }
        }
    }

    fn render(&mut self, window: &mut Window) {
        let host_label = if self.host.is_empty() {
            String::from("unpaired")
        } else {
            format!("{}:{}", self.host, self.port)
        };
        self.ui.render(
            window,
            self.phase == ConnPhase::Live,
            &host_label,
            &self.chats[self.agent].name,
            AGENTS[self.agent].1,
            self.agent,
            core::array::from_fn(|i| self.chats[i].approval.is_some()),
            core::array::from_fn(|i| self.chats[i].prompt_pending),
            self.agent_enabled,
            self.phase != ConnPhase::Live || self.host_has_agent_controls,
            self.capability,
            self.kill_switch,
            self.left_tab,
            self.center_tab,
            &self.waves,
            &self.snapshots,
            &self.leases,
            &self.chats[self.agent].transcript,
            &self.console,
            self.chats[self.agent].approval.as_ref(),
            self.wave_review.as_ref(),
            &mut self.input,
            &self.status_line,
            self.chats[self.agent].scroll_lines,
        );
    }
}

/// Converts an absolute path (`/bin`, `/`, `/data`) into SexOS `sexfiles` granted-path
/// syntax (`@/bin`, `@/`, `@/data`) so Tether sees the full system filesystem when launched
/// with `@/` rather than only its confined `/data/tether` sandbox.
fn sexfs_path(path: &str) -> Vec<u8> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return b"@/".to_vec();
    }
    if trimmed.starts_with('/') {
        let mut out = Vec::with_capacity(trimmed.len() + 1);
        out.push(b'@');
        out.extend_from_slice(trimmed.as_bytes());
        out
    } else {
        trimmed.as_bytes().to_vec()
    }
}

fn read_file_bounded(window: &mut Window, sp: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    let st = files::stat(window, sp).map_err(|e| format!("stat failed: {:?}", e))?;
    if st.dir {
        return Err(String::from("target path is a directory"));
    }
    let total = st.size as usize;
    if total == 0 || total > max_bytes {
        return Err(format!("file size {} out of bounds (1..={})", total, max_bytes));
    }
    let mut out = Vec::new();
    if out.try_reserve_exact(total).is_err() {
        return Err(format!("out of memory allocating {} bytes", total));
    }
    let mut chunk = vec![0u8; 32 * 1024];
    let mut offset = 0u64;
    while (offset as usize) < total {
        let want = (total - offset as usize).min(chunk.len());
        let n = files::read_at(window, sp, offset, &mut chunk[..want])
            .map_err(|e| format!("read_at(off={}) failed: {:?}", offset, e))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n]);
        offset += n as u64;
    }
    Ok(out)
}

fn execute_hotswap(id: u64, server: &str, pd: u32, elf: &[u8]) -> String {
    if elf.len() < 4 || &elf[..4] != b"\x7fELF" {
        return rpc_err_json(id, "bad_elf", "Payload does not start with ELF magic (\\x7fELF)");
    }
    match sex_pdx::crash_log::hotswap_server(pd, elf) {
        Ok(entry) => rpc_ok_json(
            id,
            &format!(
                "{{\"server\":\"{}\",\"pd\":{},\"entry\":\"{:#x}\",\"bytes\":{}}}",
                json_escape(server),
                pd,
                entry,
                elf.len()
            ),
        ),
        Err(sex_pdx::crash_log::DENIED) => rpc_err_json(
            id,
            "kernel_denied",
            &format!(
                "OP_HOTSWAP denied by kernel for '{}' (pd={}); kernel/src/crash_log.rs:342 currently restricts OP_HOTSWAP to Spindle/Shell PDs",
                server, pd
            ),
        ),
        Err(code) => rpc_err_json(
            id,
            "hotswap_failed",
            &format!("OP_HOTSWAP failed for '{}' (pd={}) with status {}", server, pd, code),
        ),
    }
}

/// The agent `tether.cfg` names (`agent=claude`), as an index into `AGENTS`.
fn load_agents(window: &mut Window) -> (usize, [bool; AGENTS.len()]) {
    let mut buf = [0u8; 1024];
    let Ok(n) = files::read(window, CONFIG_PATH, &mut buf) else { return (0, [true; AGENTS.len()]) };
    let config = core::str::from_utf8(&buf[..n]).unwrap_or("");
    let selected = config.lines().find_map(|l| l.trim().strip_prefix("agent="))
        .and_then(|v| AGENTS.iter().position(|(k, _)| *k == v.trim())).unwrap_or(0);
    let mask = config.lines().find_map(|l| l.trim().strip_prefix("enabled_agents="))
        .and_then(|v| v.parse::<u8>().ok()).unwrap_or(u8::MAX);
    (selected, core::array::from_fn(|i| mask & (1 << i) != 0))
}

fn load_config(window: &mut Window) -> (String, u16, Option<String>, CapabilityMode) {
    let mut buf = [0u8; 1024];
    let Ok(n) = files::read(window, CONFIG_PATH, &mut buf) else {
        return (String::new(), DEFAULT_PORT, None, CapabilityMode::Observe);
    };
    let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
    let mut host = String::new();
    let mut port = DEFAULT_PORT;
    let mut pin = None;
    let mut cap = CapabilityMode::Observe;
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("host=") {
            let v = v.trim();
            if !v.is_empty() {
                host = String::from(v);
            }
        } else if let Some(v) = line.strip_prefix("port=") {
            if let Ok(p) = v.trim().parse::<u16>() {
                if p > 0 {
                    port = p;
                }
            }
        } else if let Some(v) = line.strip_prefix("pin=") {
            let v = v.trim();
            if !v.is_empty() {
                pin = Some(String::from(v));
            }
        } else if let Some(v) = line.strip_prefix("capability=") {
            if let Ok(c) = v.trim().parse::<u8>() {
                if let Some(mode) = CapabilityMode::from_u8(c) {
                    cap = mode;
                }
            }
        }
    }
    (host, port, pin, cap)
}

fn parse_args(raw: &[u8]) -> (String, u16, Option<String>, Option<CapabilityMode>) {
    let text = core::str::from_utf8(raw).unwrap_or("").trim();
    let mut host = String::new();
    let mut port = DEFAULT_PORT;
    let mut pin = None;
    let mut cap = None;
    for tok in text.split_whitespace() {
        if tok.starts_with('@') || tok.starts_with('/') {
            // SexOS filesystem grant argument (e.g. `@/` or `/data`) — handled by sexfiles.
            continue;
        }
        if tok == "--dev" {
            cap = Some(CapabilityMode::Dev);
            continue;
        }
        if tok == "--full" {
            cap = Some(CapabilityMode::FullControl);
            continue;
        }
        if tok == "--observe" {
            cap = Some(CapabilityMode::Observe);
            continue;
        }
        if host.is_empty() {
            if let Some((h, p)) = tok.rsplit_once(':') {
                host = String::from(h);
                port = p.parse().unwrap_or(DEFAULT_PORT);
            } else {
                host = String::from(tok);
            }
        } else if pin.is_none() {
            pin = Some(String::from(tok));
        }
    }
    (host, port, pin, cap)
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let mut window = Window::open();
    window.title(b"Tether");

    let (saved_host, saved_port, saved_pin, saved_cap) = load_config(&mut window);
    let mut args_buf = [0u8; sex_pdx::fs::ARGS_MAX];
    let (cli_host, cli_port, cli_pin, cli_cap) = parse_args(files::args(&mut window, &mut args_buf));

    let has_cli_override = !cli_host.is_empty() || cli_pin.is_some() || cli_cap.is_some();
    let host = if !cli_host.is_empty() { cli_host } else { saved_host };
    let port = if !host.is_empty() && has_cli_override && cli_port != DEFAULT_PORT {
        cli_port
    } else if !has_cli_override {
        saved_port
    } else {
        cli_port
    };
    let pin = cli_pin.or(saved_pin);
    let initial_cap = cli_cap.unwrap_or(saved_cap);

    let owner = Owner(window.target);
    let mut app = TetherApp::new(owner, host, port, pin);
    app.capability = initial_cap;
    (app.agent, app.agent_enabled) = load_agents(&mut window);
    if has_cli_override {
        app.save_config(&mut window);
    }
    for chat in &mut app.chats {
        chat.push("SexOS Tether — four independent ACP chats and remote machine control");
        chat.push("Choose a chat tab or use /agent NAME. Start or stop each agent separately.");
    }
    app.push_chat("System: /run LINE (or $ LINE) runs it in the system console; /update URL, /restart, /hw [TEXT]");
    app.push_chat("On your Mac/host:  tether-bridge serve");
    app.push_chat("Here:              /connect <HOST_IP> <6_DIGIT_PIN>   (or click Host pill)");
    app.update_tray();
    if !app.host.is_empty() {
        app.connect(&mut window);
    }
    app.render(&mut window);

    loop {
        let mut dirty = app.poll_network(&mut window);

        if let Some(tray_ev) = tray::take() {
            match tray_ev {
                tray::Event::MenuChosen { row: 0, .. } => {
                    app.toggle_kill_switch(&mut window);
                    dirty = true;
                }
                tray::Event::MenuChosen { row: 1, .. } => {
                    app.disconnect(&mut window);
                    dirty = true;
                }
                _ => {}
            }
        }

        if let Some(ev) = window.next_within(40) {
            // A plain move (no button held) changes nothing this window draws: redrawing
            // the whole window for each one made the cursor stutter over it. Drags (a
            // button held, e.g. selecting text) and everything else still redraw.
            let plain_move = matches!(ev, Event::Pointer(p) if matches!(p.kind, sex_pdx::app_pointer::Kind::Move) && p.buttons == 0);
            dirty |= !plain_move;
            app.input.observe_event(&ev);
            match ev {
                Event::Close => {
                    let _ = tray::remove(TRAY_ID);
                    app.disconnect(&mut window);
                    window.close();
                }
                Event::Resize { .. } => {}
                Event::Pointer(p) => {
                    let pf = if app.center_tab == CenterTab::Chat {
                        app.input.handle_pointer(&mut window, p)
                    } else {
                        sex_app::TextFieldEvent::default()
                    };
                    app.sync_input_mode();
                    if !pf.handled {
                        if let sex_pdx::app_pointer::Kind::Down { button: 0 } = p.kind {
                            if let Some(act) = app.ui.hit_test(p.x as i32, p.y as i32) {
                                app.handle_action(&mut window, act);
                            }
                        } else if let sex_pdx::app_pointer::Kind::Wheel { steps } = p.kind {
                            if steps > 0 {
                                app.chats[app.agent].scroll_lines = app.chats[app.agent].scroll_lines.saturating_add(steps as usize * 3);
                            } else {
                                app.chats[app.agent].scroll_lines = app.chats[app.agent].scroll_lines.saturating_sub((-steps) as usize * 3);
                            }
                        }
                    }
                }
                Event::Key(key) if key.code == 0x58 => {
                    // F12 hardware kill switch
                    app.toggle_kill_switch(&mut window);
                }
                Event::Key(key) => {
                    if app.center_tab == CenterTab::Chat && app.input.focused {
                        // Slash commands use Code mode to preserve their spelling,
                        // but the chat composer submits on Enter in either mode.
                        if key.code == 0x1C {
                            app.submit_input(&mut window);
                        } else {
                            app.input.handle_key(&mut window, key);
                            app.sync_input_mode();
                        }
                    }
                }
                _ => {}
            }
        }

        if dirty {
            app.render(&mut window);
        }
    }
}
