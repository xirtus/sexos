// SPDX-License-Identifier: GPL-3.0-only
//! `silk`: desktop scripting (slice S4), like `hyprctl`. The words after
//! `silk` become one request to the Shell (`sex_pdx::silk_ctl`); the Shell's
//! answer comes back as lines in `OP_SILK_OUT` calls and each is printed as it
//! is, so scripts can read `key=value` words. Every answer ends with a line
//! that starts `ok` or `error`.
//!
//! `silk events follow [COUNT]` keeps printing events as they happen until
//! COUNT came or Esc is pressed. One request is answered at a time.
//!
//! Tether's hands (`sex_pdx::remote_input`): `silk key / type / point / click /
//! drag / button / scroll` become a short list of requests, sent one after the
//! other as the Shell answers each (only the last `ok`, or the first `error`, is
//! printed). The Shell takes them only while this Spindle holds its hands grant,
//! which [`Silk::hands`] asks for while a tether is live (`tether input off`
//! keeps it off).
use crate::Scrollback;
use sex_pdx::silk_ctl::{self as wire, Assembler, Got, Piece, Request};
use sex_pdx::silk_input;

/// The Shell's PD.
const SHELL_PD: u32 = 3;
/// An answer that never came stops holding the command back after this long.
const PATIENCE_TICKS: u64 = 3_000;
/// Between quiet asks for the hands while they are wanted but refused.
const HANDS_RETRY_TICKS: u64 = 5_000;
/// A key or pointer request the Shell answered `settling` goes again after this long,
/// up to `AGAIN_MAX` times (about 2 s).
const AGAIN_TICKS: u64 = 50;
const AGAIN_MAX: u8 = 40;

pub struct Silk {
    asm: Assembler, waiting: bool, following: bool, since: u64, next_tag: u16, lines: u32,
    /// Requests still to send for the line being run (Tether's hands), and the next one.
    queue: [Request; silk_input::MAX], queued: usize, at: usize,
    /// The person's `tether input off`; whether the Shell granted the hands; the
    /// state last asked for (None: nothing asked yet), and a person's `tether input on`.
    hands_off: bool, held: bool, asked: Option<bool>, person: bool,
    /// The request waiting for its answer is a `Drive` (its answer sets `held`).
    driving: bool,
    last: [u8; 24], last_len: usize,
    /// While the hands are wanted but not held (refused: the screen was locked), the
    /// next quiet ask; and the last `drive` answer shown, so a repeat is not printed.
    retry_at: u64, shown_drive: [u8; 24], shown_drive_len: usize,
    /// The request waiting for its answer, and when it goes again after the Shell said
    /// the desktop is still settling (focus just moved); how many times it went again.
    current: Request, again_at: Option<u64>, agains: u8,
}
pub static mut SILK: Silk = Silk {
    asm: Assembler::new(), waiting: false, following: false, since: 0, next_tag: 1, lines: 0,
    queue: [Request::List; silk_input::MAX], queued: 0, at: 0,
    hands_off: false, held: false, asked: None, person: false, driving: false,
    last: [0; 24], last_len: 0,
    retry_at: 0, shown_drive: [0; 24], shown_drive_len: 0,
    current: Request::List, again_at: None, agains: 0,
};

impl Silk {
    /// Whether a feed is printing (Esc stops it).
    pub fn following(&self) -> bool { self.waiting && self.following }

    pub fn command(&mut self, args: &[u8], sb: &mut Scrollback) {
        let now = sex_pdx::get_ticks();
        if self.waiting && (self.following || now.saturating_sub(self.since) < PATIENCE_TICKS) {
            sb.push(if self.following { &b"silk: events are printing; Esc stops them"[..] } else { &b"silk: still waiting for the shell"[..] });
            return;
        }
        // Tether's hands: one line can make several requests.
        if silk_input::is_input_word(args) {
            match silk_input::parse(args) {
                Ok(list) => {
                    let n = list.len;
                    self.queue[..n].copy_from_slice(list.as_slice());
                    self.queued = n;
                    self.at = 1;
                    self.request(self.queue[0], sb);
                    if !self.waiting { self.queued = 0; }
                }
                Err("") => { for l in wire::USAGE { sb.push(l.as_bytes()); } }
                Err(e) => sb.push(e.as_bytes()),
            }
            return;
        }
        // A layout plugin: Files prepares its run first, then `plugin` sends the ticket.
        match wire::layout_plugin(args) {
            Some(Ok((ws, what))) => { unsafe { (*core::ptr::addr_of_mut!(crate::fs_commands::FS)).submit_layout_plugin(ws, what, sb); } return; }
            Some(Err(e)) => { sb.push(e.as_bytes()); return; }
            None => {}
        }
        let req = match wire::parse(args) {
            Ok(r) => r,
            Err("") => { for l in wire::USAGE { sb.push(l.as_bytes()); } return; }
            Err(e) => { sb.push(e.as_bytes()); return; }
        };
        self.request(req, sb);
    }

    /// Files prepared the plugin run for `silk layout WORKSPACE plugin:...` and
    /// answered with `ticket`: the Shell starts it, or reuses the plugin's run.
    pub fn plugin(&mut self, workspace: u8, ticket: u32, key: u64, sb: &mut Scrollback) {
        if ticket == 0 || ticket > wire::TICKET_MAX { sb.push(b"silk: Files gave no ticket for the plugin"); return; }
        self.request(Request::Plugin { workspace, ticket, key }, sb);
    }

    /// Whether the person allows the tether's hands (`tether input on|off`).
    pub fn hands_allowed(&self) -> bool { !self.hands_off }
    /// Whether the Shell granted them to this Spindle.
    pub fn hands_held(&self) -> bool { self.held }

    /// `tether input on|off`, typed at the machine (the tether may not send `on`).
    pub fn allow_hands(&mut self, on: bool) {
        self.hands_off = !on;
        // Asks again: `on` from the person also lifts a stop made by locking the screen.
        self.asked = None;
        self.person = on;
        sex_pdx::serial_record!("[spindle.tether.input] on={}", on as u8);
    }

    /// Main loop: the hands grant follows `live` (a live control tether) unless the
    /// person turned the tether's input off. Asked once per change; while wanted but
    /// not held (the screen was locked), asked again every few seconds, quietly.
    pub fn hands(&mut self, live: bool, sb: &mut Scrollback) {
        // A request the Shell asked to wait for goes again.
        if let Some(at) = self.again_at {
            if sex_pdx::get_ticks() < at { return; }
            self.again_at = None;
            self.waiting = false;
            let req = self.current;
            self.request(req, sb);
            if !self.waiting { self.queued = 0; sb.push(b"silk: could not reach the shell"); }
            return;
        }
        let want = live && !self.hands_off;
        if self.waiting { return; }
        if self.asked == Some(want) {
            if !(want && !self.held && sex_pdx::get_ticks() >= self.retry_at) { return; }
        }
        self.retry_at = sex_pdx::get_ticks() + HANDS_RETRY_TICKS;
        // Giving back what was never granted needs no request.
        if !want && !self.held && self.asked.is_none() { self.asked = Some(false); return; }
        let person = core::mem::take(&mut self.person);
        self.asked = Some(want);
        self.queued = 0;
        self.request(Request::Drive { on: want, person }, sb);
        if self.waiting { self.driving = true; } else if !want { self.held = false; }
    }

    fn request(&mut self, req: Request, sb: &mut Scrollback) {
        self.current = req;
        let tag = self.next_tag;
        self.next_tag = self.next_tag.wrapping_add(1).max(1);
        if self.send(req, tag) {
            self.asm.expect(tag);
            self.waiting = true;
            self.following = matches!(req, Request::Follow { .. });
            self.since = sex_pdx::get_ticks();
            self.lines = 0;
        } else {
            sb.push(b"silk: could not reach the shell");
        }
    }

    fn send(&self, req: Request, tag: u16) -> bool {
        let w = req.wire(tag);
        let ok = sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, wire::OP_SILK_CTL, w[0], w[1], w[2]).is_ok();
        sex_pdx::serial_record!("[spindle.silk.request] kind={} tag={} sent={}", req.name(), tag, ok as u8);
        ok
    }

    /// Esc while following: the Shell ends the feed with its last line.
    pub fn stop(&mut self, sb: &mut Scrollback) {
        if !self.following() { return; }
        if !self.send(Request::Unfollow, self.asm.tag) {
            self.waiting = false;
            self.following = false;
            sb.push(b"silk: could not reach the shell; stopped");
        }
    }

    /// A piece of the Shell's answer. True when the message was one.
    pub fn receive(&mut self, msg: &sex_pdx::PdxMessage, sb: &mut Scrollback) -> bool {
        if msg.type_id != wire::OP_SILK_OUT || msg.caller_pd != SHELL_PD { return false; }
        let Some(p) = Piece::decode([msg.arg0, msg.arg1, msg.arg2]) else { return true };
        if !self.waiting { return true; }
        let got = self.asm.take(&p);
        if got == Got::Nothing { return true; }
        let tag = self.asm.tag;
        let line = self.asm.line();
        let n = line.len().min(self.last.len());
        self.last[..n].copy_from_slice(&line[..n]);
        self.last_len = n;
        // A line's earlier requests answer quietly; errors always show. A `drive`
        // answer shows once (the quiet re-asks repeat it).
        let mut quiet = self.at < self.queued && line.starts_with(b"ok");
        if self.driving {
            quiet = &self.shown_drive[..self.shown_drive_len] == &line[..n];
            self.shown_drive[..n].copy_from_slice(&line[..n]);
            self.shown_drive_len = n;
        }
        // The Shell ended the grant (the screen was locked): ask again later.
        if line.windows(8).any(|w| w == b"no hands") { self.held = false; }
        // Focus just moved: the same request goes again shortly, without a word.
        let settling = matches!(got, Got::LineAndEnd { failed: true }) && line.windows(8).any(|w| w == b"settling") && self.agains < AGAIN_MAX;
        if settling { quiet = true; }
        if !quiet { sb.push(line); }
        self.lines += 1;
        sex_pdx::serial_record!("[spindle.silk.line] tag={} n={} text={}", tag, self.lines, core::str::from_utf8(line).unwrap_or("?"));
        if let Got::LineAndEnd { failed } = got {
            if settling {
                // Still `waiting`: nothing else is sent until it went again.
                self.agains += 1;
                self.again_at = Some(sex_pdx::get_ticks() + AGAIN_TICKS);
                self.since = sex_pdx::get_ticks();
                return true;
            }
            self.agains = 0;
            self.waiting = false;
            self.following = false;
            sex_pdx::serial_record!("[spindle.silk.done] tag={} lines={} ok={}", tag, self.lines, (!failed) as u8);
            if core::mem::take(&mut self.driving) {
                self.held = !failed && line_says_on(&self.last[..self.last_len]);
            }
            // The next request of the line, or the rest dropped after an error.
            if failed { self.queued = 0; }
            if self.at < self.queued {
                let next = self.queue[self.at];
                self.at += 1;
                self.request(next, sb);
                if !self.waiting { self.queued = 0; sb.push(b"silk: could not reach the shell; the rest of the line was not sent"); }
            } else {
                self.queued = 0;
            }
        }
        true
    }
}

/// Whether the Shell's answer to a `Drive` says the hands are on.
fn line_says_on(line: &[u8]) -> bool {
    line.windows(4).any(|w| w == b"on=1")
}
