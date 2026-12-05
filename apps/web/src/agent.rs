// SPDX-License-Identifier: GPL-3.0-only
//! Agent control: Vegavis (or any MCP client) drives one Kaleidoscope tab that the
//! person watches, through an MCP server on `http://127.0.0.1:9223/mcp`, only while
//! the person has turned it on (the menu's "Let Vegavis Use This Window", or
//! `--agent`). For a login, CAPTCHA or one-time code the agent hands the tab over
//! (`browser_handoff`); the person types, then presses Give Back to Vegavis.
//!
//! What never crosses: passwords, cookies, the autofill vault, and anything the
//! person does while they have the tab. Password fields show as `[password field]`
//! with no value and can't be typed into. Every request needs the token, kept in
//! Kaleidoscope's own folder; a program gets it by pairing (`POST /pair`, the person
//! presses Allow on the card). Only this machine may connect.
//!
//! The wire and page pieces are `sex_cobrowse` (tested on the host); this file holds
//! the listener, the agent's tab and the handoff.
use super::*;
use net::{IpAddr, TcpListener, TcpStream};
use sex_cobrowse::{http, mcp, snapshot};
use serde_json::Value;

/// How often an idle window looks for agent requests while agent control is on.
pub const POLL_MS: u64 = 20;
/// How long a handoff waits for the person.
const HANDOFF_MS: u64 = 10 * 60 * 1000;
/// Connections at once (Vegavis keeps one or two).
const CONNS_MAX: usize = 4;
/// A connection with nothing for this long is closed.
const IDLE_MS: u64 = 15 * 60 * 1000;
/// The frame around the agent's tab (Vegavis coral).
pub const FRAME: u32 = 0x00F4_834F;
/// The label in the bar and on the tab.
pub const NAME: &str = "Vegavis";
/// How much of the page a click or back answers with.
const SUMMARY_CHARS: usize = 2_500;

/// One client connection: what it sent and has not been read, and what it is owed
/// and has not taken yet (sent as the connection makes room, never blocking the window).
struct Conn { id: u32, stream: TcpStream, buf: Vec<u8>, out: Vec<u8>, close_after: bool, last: u64 }

/// A program asking to pair (to be given the token): its connection and the name it gave.
pub struct Pairing { conn: u32, name: String }

/// An open handoff: who is waiting for the answer, and what the person was asked.
pub struct Handoff { conn: u32, rpc: Value, pub reason: String, until: u64, values: Vec<(usize, String)> }

#[derive(Default)]
pub struct Agent {
    listener: Option<TcpListener>,
    token: String,
    conns: Vec<Conn>,
    next_id: u32,
    pub handoff: Option<Handoff>,
    pub pairing: Option<Pairing>,
    /// The numbers of the last snapshot, and the address they were taken on.
    elements: Vec<snapshot::Element>,
    elements_url: String,
    /// This machine's own addresses: a loopback connection comes from one of them.
    locals: Vec<IpAddr>,
    /// Text fields the person changed during a handoff, on the page they were on (its
    /// document owner): their values stay hidden from snapshots, and screenshots wait
    /// until the page changes.
    redacted: Vec<usize>,
    redacted_page: u64,
    /// `--agent-selftest`: the browser as its own client.
    pub test: Option<super::agent_selftest::SelfTest>,
}

impl Agent {
    pub fn on(&self) -> bool { self.listener.is_some() }
}

/// A token of 32 random bytes as hex, from RDRAND (every x86_64 CPU SexOS runs on has
/// it), mixed with the time stamp counter in case a read fails.
fn token() -> String {
    let mut out = String::with_capacity(64);
    for i in 0..4u64 {
        let mut word = 0u64;
        for _ in 0..10 {
            let (v, ok): (u64, u8);
            // SAFETY: RDRAND only writes the named register and the carry flag.
            unsafe { core::arch::asm!("rdrand {v}", "setc {ok}", v = out(reg) v, ok = out(reg_byte) ok, options(nomem, nostack)); }
            if ok == 1 { word = v; break; }
        }
        // SAFETY: RDTSC reads the time stamp counter.
        let tsc = unsafe { core::arch::x86_64::_rdtsc() };
        word ^= tsc.rotate_left((i * 17) as u32).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        for b in word.to_le_bytes() { out.push_str(&alloc::format!("{b:02x}")); }
    }
    out
}

fn local(peer: &IpAddr, locals: &[IpAddr]) -> bool {
    match peer {
        IpAddr::V4(a) if a[0] == 127 => true,
        IpAddr::V6(a) if *a == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1] => true,
        p => locals.contains(p),
    }
}

impl Browser {
    /// Turns agent control on: listens on 9223 and writes a new token.
    pub(super) fn agent_start(&mut self) -> Result<(), &'static [u8]> {
        if self.agent.on() { return Ok(()); }
        if self.jarbox == profile::Jarbox::Private { return Err(b"Agent control is off in private windows."); }
        let listener = TcpListener::bind(&mut self.window, sex_cobrowse::PORT).map_err(net::message)?;
        // The token lasts across runs, so a paired program keeps working.
        let mut buf = [0u8; 128];
        let n = files::read(&mut self.window, sex_cobrowse::TOKEN_PATH, &mut buf).unwrap_or(0);
        let kept_token = core::str::from_utf8(&buf[..n]).unwrap_or("").trim();
        let kept = if kept_token.len() == 64 && kept_token.bytes().all(|b| b.is_ascii_hexdigit()) { self.agent.token = String::from(kept_token); true } else {
            self.agent.token = token();
            let _ = files::mkdir(&mut self.window, b"Kaleidoscope");
            files::write(&mut self.window, sex_cobrowse::TOKEN_PATH, self.agent.token.as_bytes()).is_ok()
        };
        self.agent.locals = net::addresses(&mut self.window).map(|a| a.into_iter().map(|(ip, _)| ip).collect()).unwrap_or_default();
        self.agent.listener = Some(listener);
        sex_pdx::serial_record!("[web.agent] on=1 port={} token_kept={} locals={}", sex_cobrowse::PORT, kept as u8, self.agent.locals.len());
        self.draw();
        Ok(())
    }

    /// Turns agent control off: closes the port and every connection, forgets the token.
    pub(super) fn agent_stop(&mut self) {
        let Some(listener) = self.agent.listener.take() else { return };
        if self.agent.handoff.is_some() { self.agent_give_back("Agent control was turned off."); }
        self.agent.pairing = None;
        listener.close(&mut self.window);
        for c in core::mem::take(&mut self.agent.conns) { c.stream.close(&mut self.window); }
        self.agent.token.clear();
        for t in self.tabs.iter_mut() { t.agent = false; }
        sex_pdx::serial_record!("[web.agent] on=0");
        self.draw();
    }

    pub(super) fn agent_toggle(&mut self) {
        if self.agent.on() { return self.agent_stop(); }
        if let Err(why) = self.agent_start() {
            let _ = sex_pdx::notify::post(b"Kaleidoscope", why, sex_pdx::notify::URGENCY_NORMAL);
            sex_pdx::serial_record!("[web.agent] on=0 failed={}", core::str::from_utf8(why).unwrap_or("?"));
        }
    }

    /// The tab the agent drives, if it has one.
    pub(super) fn agent_tab(&self) -> Option<usize> { self.agent.on().then(|| self.tabs.iter().position(|t| t.agent)).flatten() }

    /// The agent's tab is the one shown.
    pub(super) fn agent_shown(&self) -> bool { self.agent_tab() == Some(self.active) }

    /// The agent's question card: a program asking to pair, or an open handoff.
    pub(super) fn handoff_card(&self) -> Option<sex_web::PermissionPrompt> {
        if let Some(p) = self.agent.pairing.as_ref() {
            return Some(sex_web::PermissionPrompt {
                title: alloc::format!("\u{201C}{}\u{201D} wants to use Kaleidoscope", p.name),
                detail: String::from("Allow only a program you just started. It can read and click pages in its own tab; passwords stay yours."),
                buttons: alloc::vec![String::from("Allow"), String::from("Don't Allow")],
            });
        }
        let h = self.agent.handoff.as_ref()?;
        Some(sex_web::PermissionPrompt {
            title: alloc::format!("{NAME} handed you this tab"),
            detail: h.reason.clone(),
            buttons: alloc::vec![String::from("Give Back")],
        })
    }

    /// The coloured frame round the page while the agent's tab shows.
    pub(super) fn paint_agent_frame(&mut self) {
        if !self.agent_shown() { return; }
        let (w, h, top) = (self.surface.w as usize, self.surface.h as usize, self.bar_h().max(0) as usize);
        let pixels = &mut self.window.pixels()[..self.surface.pixels];
        let t = 3usize;
        for y in top..h {
            let row = y * w;
            if y < top + t || y + t >= h { for p in &mut pixels[row..row + w] { *p = FRAME; } }
            else { for x in (0..t).chain(w.saturating_sub(t)..w) { pixels[row + x] = FRAME; } }
        }
    }

    /// Takes new connections, reads requests, answers them, and ends a handoff that
    /// ran out of time. Called from the main loop.
    pub(super) fn agent_tick(&mut self) {
        if !self.agent.on() || self.in_frame.is_some() { return; }
        let now = sex_pdx::get_ticks();
        while self.agent.conns.len() < CONNS_MAX {
            let Some(l) = self.agent.listener.as_mut() else { return };
            let Ok(Some(stream)) = l.accept(&mut self.window) else { break };
            let peer = stream.peer().0;
            if !local(&peer, &self.agent.locals) {
                // The machine's address may have changed since agent control began.
                self.agent.locals = net::addresses(&mut self.window).map(|a| a.into_iter().map(|(ip, _)| ip).collect()).unwrap_or_default();
                if !local(&peer, &self.agent.locals) {
                    sex_pdx::serial_record!("[web.agent.refused] peer={:?}", peer);
                    stream.close(&mut self.window);
                    continue;
                }
            }
            self.agent.next_id += 1;
            self.agent.conns.push(Conn { id: self.agent.next_id, stream, buf: Vec::new(), out: Vec::new(), close_after: false, last: now });
            sex_pdx::serial_record!("[web.agent.conn] id={} open={}", self.agent.next_id, self.agent.conns.len());
        }
        let mut i = 0;
        while i < self.agent.conns.len() {
            let mut chunk = [0u8; 4096];
            let mut gone = false;
            loop {
                match self.agent.conns[i].stream.read(&mut self.window, &mut chunk) {
                    Ok(0) => { gone = self.agent.conns[i].stream.is_closed(&mut self.window).unwrap_or(true); break; }
                    Ok(n) => { let c = &mut self.agent.conns[i]; c.buf.extend_from_slice(&chunk[..n]); c.last = now; if c.buf.len() > http::HEAD_MAX + http::BODY_MAX { break; } }
                    Err(_) => { gone = true; break; }
                }
            }
            let id = self.agent.conns[i].id;
            let waiting = self.agent.handoff.as_ref().is_some_and(|h| h.conn == id) || self.agent.pairing.as_ref().is_some_and(|p| p.conn == id);
            let mut close = gone || (!waiting && now.saturating_sub(self.agent.conns[i].last) > IDLE_MS);
            // One request at a time per connection; a handoff's waits for its answer.
            while !close && !waiting && self.agent.handoff.as_ref().map_or(true, |h| h.conn != self.agent.conns[i].id) && self.agent.pairing.as_ref().map_or(true, |p| p.conn != self.agent.conns[i].id) {
                match http::parse(&self.agent.conns[i].buf) {
                    http::Parse::More => break,
                    http::Parse::Bad(status) => {
                        let r = http::response(status, "text/plain", &[("Connection", "close")], http::reason(status).as_bytes());
                        let c = &mut self.agent.conns[i];
                        c.out.extend_from_slice(&r);
                        c.close_after = true;
                        c.buf.clear();
                        break;
                    }
                    http::Parse::Done(req, used) => {
                        self.agent.conns[i].buf.drain(..used);
                        let id = self.agent.conns[i].id;
                        let answer = self.agent_request(id, &req);
                        // Running a tool can draw, load pages and even close connections.
                        let Some(at) = self.agent.conns.iter().position(|c| c.id == id) else { return };
                        i = at;
                        let c = &mut self.agent.conns[i];
                        if let Some(r) = answer { c.out.extend_from_slice(&r); }
                        if req.wants_close() { c.close_after = true; break; }
                    }
                }
            }
            // Send what fits now; the rest goes on later ticks.
            let c = &mut self.agent.conns[i];
            while !close && !c.out.is_empty() {
                match c.stream.write(&mut self.window, &c.out) {
                    Ok(0) => break,
                    Ok(n) => { c.out.drain(..n); c.last = now; }
                    Err(_) => close = true,
                }
            }
            // A handoff's answer is still owed: the connection stays until it is sent.
            let owed = self.agent.handoff.as_ref().is_some_and(|h| h.conn == c.id) || self.agent.pairing.as_ref().is_some_and(|p| p.conn == c.id);
            if c.close_after && c.out.is_empty() && !owed { close = true; }
            if close {
                let c = self.agent.conns.remove(i);
                if self.agent.handoff.as_ref().is_some_and(|h| h.conn == c.id) { self.agent.handoff = None; self.draw(); }
                if self.agent.pairing.as_ref().is_some_and(|p| p.conn == c.id) { self.agent.pairing = None; self.draw(); }
                c.stream.close(&mut self.window);
                sex_pdx::serial_record!("[web.agent.conn] closed={} open={}", c.id, self.agent.conns.len());
            } else { i += 1; }
        }
        if self.agent.handoff.as_ref().is_some_and(|h| now >= h.until) { self.agent_give_back("timed out"); }
        if self.agent.handoff.is_some() && self.agent_tab().is_none() { self.agent_give_back("The person closed the tab."); }
        if self.agent.test.is_some() { self.agent_test_tick(); }
    }

    /// Answers one HTTP request; `None` when the answer comes later (a handoff).
    fn agent_request(&mut self, conn: u32, req: &http::Request) -> Option<Vec<u8>> {
        let plain = |status: u16, extra: &[(&str, &str)]| Some(http::response(status, "text/plain", extra, http::reason(status).as_bytes()));
        if req.path != "/mcp" && req.path != sex_cobrowse::PAIR_PATH { return plain(404, &[]); }
        if !http::origin_ok(req.header("origin")) { return plain(403, &[]); }
        if req.path == sex_cobrowse::PAIR_PATH {
            if req.method != "POST" { return plain(405, &[("Allow", "POST")]); }
            // One question at a time, and never over a handoff.
            if self.agent.pairing.is_some() || self.agent.handoff.is_some() { return plain(409, &[]); }
            let name = sex_cobrowse::client_name(&req.body);
            sex_pdx::serial_record!("[web.agent.pair] asked=1 conn={}", conn);
            let _ = sex_pdx::notify::post(b"Kaleidoscope", alloc::format!("{name} wants to use this window").as_bytes(), sex_pdx::notify::URGENCY_NORMAL);
            self.agent.pairing = Some(Pairing { conn, name });
            self.full_redraw = true;
            self.draw();
            return None;
        }
        if !req.bearer().is_some_and(|t| sex_cobrowse::same_secret(t.as_bytes(), self.agent.token.as_bytes())) {
            sex_pdx::serial_record!("[web.agent.auth] refused=1");
            return plain(401, &[("WWW-Authenticate", "Bearer realm=\"kaleidoscope\"")]);
        }
        match req.method.as_str() {
            "POST" => {}
            "DELETE" => return plain(200, &[]),
            _ => return plain(405, &[("Allow", "POST, DELETE")]),
        }
        let json = |body: Vec<u8>, extra: &[(&str, &str)]| Some(http::response(200, "application/json", extra, &body));
        match mcp::handle(&req.body) {
            mcp::Rpc::Accepted => Some(http::response(202, "", &[], b"")),
            mcp::Rpc::Reply(b) => json(b, &[]),
            mcp::Rpc::Initialize(b) => {
                let session = token();
                sex_pdx::serial_record!("[web.agent.init] conn={}", conn);
                json(b, &[("Mcp-Session-Id", &session[..32])])
            }
            mcp::Rpc::Call { id, tool } => {
                sex_pdx::serial_record!("[web.agent.call] tool={} conn={}", tool.name(), conn);
                self.agent_run(conn, id, tool).map(|b| http::response(200, "application/json", &[], &b))
            }
        }
    }

    /// The agent's tab, made and shown if need be.
    fn agent_take_tab(&mut self) -> Result<(), &'static str> {
        if self.in_frame.is_some() { return Err("The browser is busy; try again."); }
        let i = match self.agent_tab() {
            Some(i) => i,
            None => {
                // A blank shown tab becomes the agent's; otherwise it gets a new one.
                let blank = self.url.is_empty() || self.url == "about:blank";
                if !blank && self.jarbox != profile::Jarbox::Private {
                    let before = self.tabs.len();
                    self.new_tab(Some("about:blank"), profile::Jarbox::Own);
                    if self.tabs.len() == before { return Err("Kaleidoscope has no room for another tab. Ask the person to close one."); }
                } else if self.jarbox == profile::Jarbox::Private {
                    return Err("The shown tab is private; the agent does not use private tabs.");
                }
                self.tabs[self.active].agent = true;
                sex_pdx::serial_record!("[web.agent.tab] index={}", self.active);
                self.active
            }
        };
        if i != self.active { self.show_tab(i); }
        // The agent sees its tab alone: no other tab or panel beside it.
        if self.panel { self.close_panel(); }
        if self.split.take().is_some() { self.refit(); }
        Ok(())
    }

    fn agent_where(&self) -> String {
        let title = if self.page.title.is_empty() { "(no title)" } else { self.page.title.as_str() };
        alloc::format!("Title: {title}\nAddress: {}", self.url)
    }

    /// A fresh snapshot: its numbers replace the old ones.
    fn agent_snapshot(&mut self, max: usize) -> String {
        let hidden = self.agent_redacted();
        let s = snapshot::snapshot_hiding(&self.doc.get_ref().dom, &self.page.boxes, max, &hidden);
        self.agent.elements = s.elements;
        self.agent.elements_url = self.url.clone();
        let mut out = alloc::format!("{}\nScrolled to {} of {} pixels.\n\n{}", self.agent_where(), self.scroll, self.page.height, s.text);
        if s.cut { out.push_str(&alloc::format!("\n\n[Cut at {max} characters: ask browser_snapshot for more with max_chars.]")); }
        out
    }

    /// Element number `k` of the last snapshot, if it still means the same element.
    fn agent_element(&self, k: usize) -> Result<snapshot::Element, &'static str> {
        let e = self.agent.elements.get(k.wrapping_sub(1)).filter(|_| self.agent.elements_url == self.url).ok_or("That element number is not on this page any more (or was never given). Take a new browser_snapshot.")?;
        if !snapshot::still(&self.doc.get_ref().dom, &self.page.boxes, e) { return Err("The page changed since the snapshot. Take a new browser_snapshot."); }
        Ok(e.clone())
    }

    /// Clicks the middle of node `n`'s box, scrolling it into view first, as the
    /// person's pointer would.
    fn agent_click(&mut self, n: usize) -> Result<(), &'static str> {
        let [x, y, w, h] = self.page.boxes.get(n).copied().flatten().ok_or("That element has no box on the page.")?;
        let view = self.view.1.max(1);
        let cy = y + h.min(view) / 2;
        if cy < self.scroll || cy >= self.scroll + view {
            self.scroll = (cy - view / 3).clamp(0, self.max_scroll());
            self.draw();
        }
        let (px0, _) = self.pane();
        let wx = px0 + x + w.max(1) / 2;
        let wy = self.bar_h() + cy - self.scroll;
        if wx < 0 || wy < self.bar_h() || wx > i16::MAX as i32 || wy > i16::MAX as i32 { return Err("That element is outside the window."); }
        use sex_pdx::app_pointer::{Kind, Pointer};
        let at = |kind, buttons| Pointer { x: wx as i16, y: wy as i16, buttons, kind, mods: 0 };
        self.pointer(at(Kind::Move, 0));
        self.pointer(at(Kind::Down { button: 0 }, 1));
        self.pointer(at(Kind::Up { button: 0 }, 0));
        Ok(())
    }

    /// Runs a tool on the agent's tab; `None` when the answer comes later.
    fn agent_run(&mut self, conn: u32, id: Value, tool: mcp::Tool) -> Option<Vec<u8>> {
        use mcp::Tool;
        if let Tool::Tabs = tool {
            let i = self.agent_tab();
            let (title, url) = match i { Some(i) if i == self.active => (self.page.title.clone(), self.url.clone()), Some(i) => (self.tabs[i].title.clone(), self.tabs[i].url.clone()), None => (String::new(), String::new()) };
            let text = if i.is_none() { String::from("No tab yet: browser_open makes one.") } else {
                alloc::format!("Title: {}\nAddress: {}\nShown: {}\nThe person has it: {}", title, url, if i == Some(self.active) { "yes" } else { "no" }, if self.agent.handoff.is_some() { "yes (handoff open)" } else { "no" })
            };
            return Some(mcp::text(&id, &text));
        }
        if self.agent.handoff.is_some() { return Some(mcp::failed(&id, "The person has the tab (a handoff is open). Wait for browser_handoff to answer.")); }
        if let Err(why) = self.agent_take_tab() { return Some(mcp::failed(&id, why)); }
        Some(match tool {
            Tool::Tabs => unreachable!(),
            Tool::Open { url } => {
                let to = sex_web::resolve_omnibox_input(url.trim());
                // Web pages only: not the person's files, history or settings pages.
                if !(to.starts_with("https://") || to.starts_with("http://")) { return Some(mcp::failed(&id, "Only web addresses (http or https) can be opened.")); }
                self.open(&to, true);
                self.settle();
                mcp::text(&id, &self.agent_where())
            }
            Tool::Snapshot { max_chars } => { let s = self.agent_snapshot(max_chars); mcp::text(&id, &s) }
            Tool::Click { element } => match self.agent_element(element).and_then(|e| self.agent_click(e.node)) {
                Err(why) => mcp::failed(&id, why),
                Ok(()) => {
                    self.settle();
                    let s = self.agent_snapshot(SUMMARY_CHARS);
                    mcp::text(&id, &alloc::format!("Clicked. The page now (its numbers replace the old ones):\n{s}"))
                }
            },
            Tool::Type { element, text, submit } => {
                let e = match self.agent_element(element) { Ok(e) => e, Err(why) => return Some(mcp::failed(&id, why)) };
                match e.kind {
                    snapshot::Control::Password => return Some(mcp::failed(&id, "Password fields are the person's to fill. Call browser_handoff with a reason.")),
                    snapshot::Control::Text => {}
                    _ => return Some(mcp::failed(&id, "That element is not a text field.")),
                }
                // Its type may have changed since the snapshot (a field turned password).
                match snapshot::control(&self.doc.get_ref().dom, e.node) {
                    Some(snapshot::Control::Text) => {}
                    Some(snapshot::Control::Password) => return Some(mcp::failed(&id, "Password fields are the person's to fill. Call browser_handoff with a reason.")),
                    _ => return Some(mcp::failed(&id, "The page changed since the snapshot. Take a new browser_snapshot.")),
                }
                let Some(script) = self.doc.script() else { return Some(mcp::failed(&id, "This page can't be typed into.")) };
                let typed = script.dispatch(&alloc::format!("agent\ttype\t{}\t{}\t{}", e.node, submit as u8, text)).map_or(false, |r| r == 1);
                self.after_script(true);
                self.timers_changed();
                self.settle();
                self.draw();
                if !typed { mcp::failed(&id, "That field would not take the text (read-only, or not a text field).") }
                else if submit { mcp::text(&id, &alloc::format!("Typed and submitted.\n{}", self.agent_where())) }
                else { mcp::text(&id, "Typed.") }
            }
            Tool::Select { element, option } => {
                let e = match self.agent_element(element) { Ok(e) => e, Err(why) => return Some(mcp::failed(&id, why)) };
                if e.kind != snapshot::Control::Select { return Some(mcp::failed(&id, "That element is not a list box.")); }
                let Some(script) = self.doc.script() else { return Some(mcp::failed(&id, "This page can't be changed.")) };
                let picked = script.dispatch(&alloc::format!("agent\tselect\t{}\t{}", e.node, option)).map_or(false, |r| r == 1);
                self.after_script(true);
                self.timers_changed();
                self.relayout();
                self.draw();
                if picked { mcp::text(&id, "Picked.") } else { mcp::failed(&id, "No option has that text or value.") }
            }
            Tool::Scroll { down, pages } => {
                let step = (self.view.1 - 40).max(40) * pages as i32;
                self.scroll_by(if down { step } else { -step });
                mcp::text(&id, &alloc::format!("Scrolled to {} of {} pixels.", self.scroll, self.page.height))
            }
            Tool::Back => {
                if self.history.is_empty() { return Some(mcp::failed(&id, "There is no page to go back to.")); }
                self.go_back();
                self.settle();
                mcp::text(&id, &self.agent_where())
            }
            Tool::Screenshot => {
                if !self.agent_redacted().is_empty() { return Some(mcp::failed(&id, "No screenshot while the page shows what the person typed during the handoff. Use browser_snapshot, or go on to another page.")); }
                self.draw();
                let (w, h) = (self.surface.w as usize, self.surface.h as usize);
                let pixels = &self.window.pixels()[..self.surface.pixels];
                let (png, pw, ph) = sex_cobrowse::png::encode(pixels, w, h, w, sex_cobrowse::png::step_for(w, 1280));
                mcp::image(&id, &sex_cobrowse::base64(&png), &alloc::format!("The Kaleidoscope window, {pw}x{ph}.\n{}", self.agent_where()))
            }
            Tool::Handoff { reason } => {
                let reason = if reason.trim().is_empty() { String::from("Vegavis needs you here.") } else { reason };
                let _ = sex_pdx::notify::post(alloc::format!("{NAME} needs you in Kaleidoscope").as_bytes(), reason.as_bytes(), sex_pdx::notify::URGENCY_NORMAL);
                sex_pdx::serial_record!("[web.agent.handoff] open=1 conn={}", conn);
                let dom = &self.doc.get_ref().dom;
                let values = dom.descendants(sex_html::dom::Dom::ROOT).into_iter().filter(|&n| matches!(snapshot::control(dom, n), Some(snapshot::Control::Text | snapshot::Control::Password))).map(|n| (n, dom.control_value(n))).collect();
                self.agent.handoff = Some(Handoff { conn, rpc: id, reason, until: sex_pdx::get_ticks() + HANDOFF_MS, values });
                self.agent.elements.clear();
                self.full_redraw = true;
                self.draw();
                return None;
            }
        })
    }

    /// Fields hidden from the agent on the page shown now.
    fn agent_redacted(&self) -> Vec<usize> {
        if self.agent.redacted.is_empty() || self.doc.get_ref().owner() != self.agent.redacted_page { return Vec::new(); }
        self.agent.redacted.clone()
    }

    /// The person answered the card: button 0 is Allow (pairing) or Give Back.
    pub(super) fn agent_card_pressed(&mut self, button: usize) {
        if let Some(p) = self.agent.pairing.take() {
            let allowed = button == 0;
            sex_pdx::serial_record!("[web.agent.pair] allowed={}", allowed as u8);
            let r = if allowed {
                let body = serde_json::json!({"token": self.agent.token, "endpoint": alloc::format!("http://127.0.0.1:{}/mcp", sex_cobrowse::PORT)}).to_string();
                http::response(200, "application/json", &[], body.as_bytes())
            } else { http::response(403, "text/plain", &[], b"The person did not allow it.") };
            if let Some(c) = self.agent.conns.iter_mut().find(|c| c.id == p.conn) { c.out.extend_from_slice(&r); c.last = sex_pdx::get_ticks(); }
            self.full_redraw = true;
            return self.draw();
        }
        if button == 0 { self.agent_give_back("returned"); }
    }

    /// Ends the handoff and tells the agent `answer` ("returned", "timed out").
    pub(super) fn agent_give_back(&mut self, answer: &str) {
        let Some(h) = self.agent.handoff.take() else { return };
        // What the person typed stays theirs: every text field changed (or new) since
        // the handoff began is hidden from the agent on this page.
        if self.agent_tab().is_some() {
            if self.agent_shown() {
                let dom = &self.doc.get_ref().dom;
                let changed: Vec<usize> = dom.descendants(sex_html::dom::Dom::ROOT).into_iter()
                    .filter(|&n| matches!(snapshot::control(dom, n), Some(snapshot::Control::Text)))
                    .filter(|&n| h.values.iter().find(|(m, _)| *m == n).map_or(true, |(_, v)| *v != dom.control_value(n)))
                    .collect();
                let page = self.doc.get_ref().owner();
                if page != self.agent.redacted_page { self.agent.redacted.clear(); }
                self.agent.redacted.extend(changed);
                self.agent.redacted_page = page;
            }
        }
        sex_pdx::serial_record!("[web.agent.handoff] open=0 answer={}", answer);
        let body = mcp::text(&h.rpc, answer);
        let r = http::response(200, "application/json", &[], &body);
        if let Some(c) = self.agent.conns.iter_mut().find(|c| c.id == h.conn) {
            c.last = sex_pdx::get_ticks();
            c.out.extend_from_slice(&r);
        }
        self.full_redraw = true;
        self.draw();
    }
}
