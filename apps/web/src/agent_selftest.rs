// SPDX-License-Identifier: GPL-3.0-only
//! `--agent-selftest URL`: Kaleidoscope turns agent control on and is its own MCP
//! client over loopback, driving the agent fixture page (scripts/web_site/agent.html)
//! through every tool as Vegavis would: pairing (the person's Allow on the card), the token, initialize, tools/list, open,
//! snapshot (no password value), typing (refused for the password field), a pick, a
//! click, a submit, a handoff answered with the card's Give Back button, a stale number,
//! a screenshot. Both ends step without blocking, so one thread runs them. The gate
//! (scripts/program_web_agent_gate.py) reads `[web.agent.selftest]`.
use super::*;
use net::{IpAddr, TcpStream};
use serde_json::{json, Value};

/// How long one step may take.
const STEP_MS: u64 = 60_000;

pub struct SelfTest {
    url: String,
    step: usize,
    stream: Option<TcpStream>,
    sent: Option<Vec<u8>>,
    got: Vec<u8>,
    passed: u32,
    total: u32,
    token: String,
    /// Element numbers from the snapshot: email, password, select, button.
    numbers: [usize; 4],
    pressed: bool,
    /// The pairing card was answered Allow.
    paired: bool,
    began: u64,
}

impl SelfTest {
    pub fn new(url: &str) -> SelfTest {
        SelfTest { url: String::from(url), step: 0, stream: None, sent: None, got: Vec::new(), passed: 0, total: 0, token: String::new(), numbers: [0; 4], pressed: false, paired: false, began: sex_pdx::get_ticks() }
    }
}

/// The element number on the `[N ...` mark that `after` follows.
fn number(text: &str, after: &str) -> usize {
    let Some(at) = text.find(after) else { return 0 };
    let start = text[..at].rfind('[').map_or(at, |s| s + 1);
    text[start..at].trim().parse().unwrap_or(0)
}

fn post(token: &str, body: Value) -> Vec<u8> {
    let b = body.to_string();
    alloc::format!("POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:9223\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n\r\n{b}", b.len()).into_bytes()
}

fn call(token: &str, id: usize, name: &str, args: Value) -> Vec<u8> {
    post(token, json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}}))
}

/// A whole reply at the front of `buf`: status, head, body, bytes taken.
fn reply(buf: &[u8]) -> Option<(u16, String, Vec<u8>, usize)> {
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = core::str::from_utf8(&buf[..end]).ok()?.to_ascii_lowercase();
    let status = head.split(' ').nth(1)?.parse().ok()?;
    let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    if buf.len() < end + 4 + len { return None; }
    Some((status, head, buf[end + 4..end + 4 + len].to_vec(), end + 4 + len))
}

fn text_of(v: &Value) -> String { v["result"]["content"].as_array().map(|c| c.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default() }
fn is_error(v: &Value) -> bool { v["result"]["isError"] == true }

impl Browser {
    /// What step `n` sends, or `None` once every step has run.
    fn agent_test_request(&self, n: usize) -> Option<Vec<u8>> {
        let t = self.agent.test.as_ref()?;
        let tok = t.token.as_str();
        let [email, password, select, button] = t.numbers;
        Some(match n {
            0 => b"GET /mcp HTTP/1.1\r\nHost: 127.0.0.1:9223\r\n\r\n".to_vec(),
            1 => b"POST /pair HTTP/1.1\r\nHost: 127.0.0.1:9223\r\nContent-Type: application/json\r\nContent-Length: 33\r\n\r\n{\"name\":\"Kaleidoscope self-test\"}".to_vec(),
            2 => post("wrong", json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})),
            3 => post(tok, json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "kaleidoscope-selftest", "version": "1"}}})),
            4 => post(tok, json!({"jsonrpc": "2.0", "method": "notifications/initialized"})),
            5 => post(tok, json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"})),
            6 => call(tok, n, "browser_open", json!({"url": t.url})),
            7 => call(tok, n, "browser_snapshot", json!({})),
            8 => call(tok, n, "browser_type", json!({"element": email, "text": "vegavis@example.com"})),
            9 => call(tok, n, "browser_type", json!({"element": password, "text": "guess"})),
            10 => call(tok, n, "browser_select", json!({"element": select, "option": "Two"})),
            11 => call(tok, n, "browser_click", json!({"element": button})),
            12 => call(tok, n, "browser_snapshot", json!({})),
            13 => call(tok, n, "browser_type", json!({"element": t.numbers[0], "text": "again@example.com", "submit": true})),
            14 => call(tok, n, "browser_snapshot", json!({})),
            15 => call(tok, n, "browser_handoff", json!({"reason": "Please sign in"})),
            16 => call(tok, n, "browser_click", json!({"element": button})),
            17 => call(tok, n, "browser_screenshot", json!({})),
            18 => call(tok, n, "browser_tabs", json!({})),
            19 => alloc::format!("DELETE /mcp HTTP/1.1\r\nHost: 127.0.0.1:9223\r\nAuthorization: Bearer {tok}\r\nContent-Length: 0\r\n\r\n").into_bytes(),
            _ => return None,
        })
    }

    /// Whether step `n`'s reply is right.
    fn agent_test_check(&mut self, n: usize, status: u16, head: &str, body: &[u8]) -> bool {
        let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let text = text_of(&v);
        let ok = match n {
            0 | 2 => status == 401,
            1 => {
                let token = v["token"].as_str().unwrap_or("");
                let t = self.agent.test.as_mut().unwrap();
                t.token = String::from(token);
                status == 200 && token.len() == 64 && v["endpoint"] == "http://127.0.0.1:9223/mcp" && t.paired
            }
            3 => status == 200 && v["result"]["protocolVersion"] == "2025-06-18" && head.contains("mcp-session-id:"),
            4 => status == 202,
            5 => v["result"]["tools"].as_array().is_some_and(|t| t.len() == 10),
            6 => text.contains("Agent fixture"),
            7 => {
                let t = self.agent.test.as_mut().unwrap();
                t.numbers = [number(&text, " input type=email \"Email\""), number(&text, " password field"), number(&text, " select \"Count\""), number(&text, " button \"Next\"")];
                sex_pdx::serial_record!("[web.agent.selftest.numbers] email={} password={} select={} button={}", t.numbers[0], t.numbers[1], t.numbers[2], t.numbers[3]);
                t.numbers.iter().all(|&k| k > 0) && !text.contains("hunter2")
            }
            8 => text == "Typed.",
            9 => is_error(&v) && text.contains("browser_handoff"),
            10 => text == "Picked.",
            11 | 12 => text.contains("Clicked vegavis@example.com Two"),
            13 => text.starts_with("Typed and submitted."),
            14 => text.contains("Submitted again@example.com"),
            15 => text == "returned" && self.agent.test.as_ref().is_some_and(|t| t.pressed),
            16 => is_error(&v) && text.contains("snapshot"),
            17 => v["result"]["content"][0]["mimeType"] == "image/png" && v["result"]["content"][0]["data"].as_str().is_some_and(|d| d.starts_with("iVBOR")),
            18 => text.contains("The person has it: no"),
            19 => status == 200,
            _ => false,
        };
        if !ok { sex_pdx::serial_record!("[web.agent.selftest.fail] step={} status={} text={}", n, status, text.chars().take(300).collect::<String>()); }
        ok
    }

    /// One step of the self-test client, without blocking.
    pub(super) fn agent_test_tick(&mut self) {
        let Some(mut t) = self.agent.test.take() else { return };
        let now = sex_pdx::get_ticks();
        let done = 'tick: {
            if t.stream.is_none() {
                match TcpStream::begin(&mut self.window, &IpAddr::V4([127, 0, 0, 1]), sex_cobrowse::PORT) {
                    Ok(s) => t.stream = Some(s),
                    Err(_) => { sex_pdx::serial_record!("[web.agent.selftest.fail] step=connect"); break 'tick true; }
                }
            }
            let s = t.stream.as_mut().unwrap();
            if !s.poll_open(&mut self.window).unwrap_or(false) { break 'tick now.saturating_sub(t.began) > STEP_MS; }
            if t.sent.is_none() {
                self.agent.test = Some(t);
                let r = self.agent_test_request(self.agent.test.as_ref().unwrap().step);
                t = self.agent.test.take().unwrap();
                match r { Some(r) => { t.sent = Some(r); t.began = now; } None => break 'tick true }
            }
            let s = t.stream.as_mut().unwrap();
            if let Some(out) = t.sent.as_mut().filter(|o| !o.is_empty()) {
                if let Ok(k) = s.write(&mut self.window, out) { out.drain(..k); }
            }
            let mut chunk = [0u8; 16 * 1024];
            while let Ok(k) = s.read(&mut self.window, &mut chunk) { if k == 0 { break; } t.got.extend_from_slice(&chunk[..k]); }
            // The handoff: press the card's Give Back as the person would.
            if (t.step == 15 && !t.pressed) || (t.step == 1 && !t.paired) {
                if let Some(card) = self.handoff_card() {
                    let (_, buttons) = sex_web::permission_rects(&card, self.surface.w, self.show_bookmarks_bar);
                    let [x, y, w, h] = buttons[0];
                    if t.step == 1 { t.paired = true; } else { t.pressed = true; }
                    self.agent.test = Some(t);
                    use sex_pdx::app_pointer::{Kind, Pointer};
                    self.pointer(Pointer { x: (x + w / 2) as i16, y: (y + h / 2) as i16, buttons: 1, kind: Kind::Down { button: 0 }, mods: 0 });
                    self.pointer(Pointer { x: (x + w / 2) as i16, y: (y + h / 2) as i16, buttons: 0, kind: Kind::Up { button: 0 }, mods: 0 });
                    return;
                }
            }
            let Some((status, head, body, used)) = reply(&t.got) else { break 'tick now.saturating_sub(t.began) > STEP_MS };
            t.got.drain(..used);
            let step = t.step;
            self.agent.test = Some(t);
            let ok = self.agent_test_check(step, status, &head, &body);
            t = self.agent.test.take().unwrap();
            t.total += 1;
            if ok { t.passed += 1; }
            sex_pdx::serial_record!("[web.agent.selftest.step] n={} ok={}", step, ok as u8);
            t.step += 1;
            t.sent = None;
            false
        };
        if done {
            sex_pdx::serial_record!("[web.agent.selftest] passed={}/{} steps={}", t.passed, t.total, t.step);
            if let Some(s) = t.stream.take() { s.close(&mut self.window); }
            return;
        }
        self.agent.test = Some(t);
    }
}
