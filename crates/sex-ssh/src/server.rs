// SPDX-License-Identifier: GPL-3.0-only
//! The SSH server side (RFC 4253, 4252, 4254) without I/O, for sexgate.
//!
//! Like [`crate::Client`], the caller moves bytes (`receive`, `output`) and supplies
//! randomness; this state machine never touches a socket, a file or a clock, so it runs
//! the same on SexOS, in host tests and under a fuzzer.
//!
//! What it offers, and why:
//! - Key exchange `mlkem768x25519-sha256` (hybrid post-quantum) only. Classic
//!   `curve25519-sha256` is added when [`Config::allow_classic_kex`] is set, for old
//!   clients. Strict KEX (the Terrapin fix) is always on.
//! - Host key `ssh-ed25519`; user keys `ssh-ed25519` checked against
//!   [`crate::authorized`] entries. No passwords, no keyboard-interactive.
//! - Cipher `aes256-gcm@openssh.com` only (AES-256, as CNSA 2.0 asks).
//! - Session channels with PTY, shell, exec, subsystem (`sftp`), window changes and
//!   signals. Agent forwarding, X11 and TCP/stream forwarding are refused: delegation
//!   happens with narrowed `cap://` tokens, never by lending a signing socket.
//! - Re-keying when the client asks (OpenSSH does every GiB or so).
use crate::authorized::AuthorizedKey;
use crate::hybrid::{self, Method};
use crate::keys::{self, Ed25519};
use crate::wire::{Reader, Writer};
use crate::{Cipher, Error, Keys};
use aes_gcm::aead::KeyInit;
use aes_gcm::{Aes128Gcm, Aes256Gcm};
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

pub const VERSION: &[u8] = b"SSH-2.0-SexOS_sexgate_1.0";
/// AES-256 only (CNSA 2.0 level); every OpenSSH since 6.2 has it.
const CIPHERS: &[&str] = &["aes256-gcm@openssh.com"];
const WINDOW: u32 = 2 << 20;
const MAX_PACKET: u32 = 32768;
const MAX_INCOMING: usize = 256 * 1024;
const MAX_AUTH_TRIES: u32 = 6;
const MAX_CHANNELS: usize = 16;

pub struct Config {
    pub host_key: Ed25519,
    pub authorized: Vec<AuthorizedKey>,
    /// Also offer classic curve25519-sha256 (no post-quantum half). Off by default.
    pub allow_classic_kex: bool,
    /// Shown before login (SSH_MSG_USERAUTH_BANNER), if any.
    pub banner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerEvent {
    /// The client proved it holds `config.authorized[key]`. The daemon seeds the
    /// session's protection domain with that entry's caps (and nothing else).
    Authenticated { user: String, key: usize },
    /// A session channel opened.
    ChannelOpen { channel: u32 },
    Pty { channel: u32, term: String, cols: u32, rows: u32 },
    Shell { channel: u32 },
    Exec { channel: u32, command: Vec<u8> },
    Subsystem { channel: u32, name: String },
    WindowChange { channel: u32, cols: u32, rows: u32 },
    Signal { channel: u32, name: String },
    Data { channel: u32, bytes: Vec<u8> },
    Eof { channel: u32 },
    /// The channel is gone on both sides; its number may be reused.
    ChannelClosed { channel: u32 },
    /// The client said goodbye (or we did after an error).
    Disconnected,
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum Stage { Version, Kex, Auth, Connected, Done }

struct Kex { ours: Vec<u8>, theirs: Option<Vec<u8>>, method: Option<Method>, cipher: &'static str, skip_guess: bool }

struct Channel { remote: u32, our_window: u32, their_window: u32, their_max: u32, held: Vec<u8>, eof_sent: bool, close_sent: bool, started: bool, pty: bool }

pub struct Server {
    config: Config,
    stage: Stage,
    out: Vec<u8>,
    input: Vec<u8>,
    events: VecDeque<ServerEvent>,
    client_version: Vec<u8>,
    send_keys: Option<Keys>,
    recv_keys: Option<Keys>,
    pending_recv: Option<Keys>,
    session_id: Option<[u8; 32]>,
    kex: Option<Kex>,
    /// Non-KEX messages queued while keys are being renewed (RFC 4253 section 7.1).
    deferred: Vec<Vec<u8>>,
    strict: bool,
    first_kex: bool,
    auth_tries: u32,
    user: String,
    key: Option<usize>,
    channels: BTreeMap<u32, Channel>,
    rng: alloc::boxed::Box<dyn FnMut(&mut [u8])>,
}

fn pick_theirs(ours: &[&'static str], theirs: &str) -> Option<&'static str> {
    theirs.split(',').find_map(|t| ours.iter().copied().find(|a| *a == t))
}
fn utf8(b: &[u8]) -> Result<&str, Error> { core::str::from_utf8(b).map_err(|_| Error::Protocol) }

impl Server {
    pub fn new(config: Config, rng: alloc::boxed::Box<dyn FnMut(&mut [u8])>) -> Self {
        let mut s = Self {
            config, stage: Stage::Version, out: Vec::new(), input: Vec::new(), events: VecDeque::new(), client_version: Vec::new(),
            send_keys: None, recv_keys: None, pending_recv: None, session_id: None, kex: None, deferred: Vec::new(), strict: false, first_kex: true,
            auth_tries: 0, user: String::new(), key: None, channels: BTreeMap::new(), rng,
        };
        s.out.extend_from_slice(VERSION);
        s.out.extend_from_slice(b"\r\n");
        s.send_kexinit();
        s
    }
    pub fn output(&mut self) -> Vec<u8> { core::mem::take(&mut self.out) }
    pub fn event(&mut self) -> Option<ServerEvent> { self.events.pop_front() }
    pub fn client_version(&self) -> &[u8] { &self.client_version }
    pub fn closed(&self) -> bool { self.stage == Stage::Done }
    /// The authorized key the client logged in with, once authenticated.
    pub fn authorized_key(&self) -> Option<&AuthorizedKey> { self.key.map(|k| &self.config.authorized[k]) }
    /// The exchange hash of the first key exchange: a stable id for this connection.
    pub fn session_id(&self) -> Option<[u8; 32]> { self.session_id }

    fn kex_names(&self) -> Vec<&'static str> {
        let mut v = alloc::vec![hybrid::MLKEM];
        if self.config.allow_classic_kex { v.push(hybrid::CURVE); v.push(hybrid::CURVE_LIBSSH); }
        v
    }

    fn send_kexinit(&mut self) {
        let mut cookie = [0u8; 16];
        (self.rng)(&mut cookie);
        let mut kex = self.kex_names().join(",");
        if self.first_kex { kex.push_str(",kex-strict-s-v00@openssh.com"); }
        let mut w = Writer::new();
        w.byte(20).raw(&cookie).string(kex.as_bytes()).string(b"ssh-ed25519")
            .string(CIPHERS.join(",").as_bytes()).string(CIPHERS.join(",").as_bytes())
            .string(b"hmac-sha2-256").string(b"hmac-sha2-256").string(b"none").string(b"none").string(b"").string(b"").byte(0).u32(0);
        let payload = w.finish();
        self.kex = Some(Kex { ours: payload.clone(), theirs: None, method: None, cipher: "", skip_guess: false });
        self.raw_packet(&payload);
    }

    /// Frames one payload: padded and, once keys are set, sealed with AES-GCM.
    fn raw_packet(&mut self, payload: &[u8]) {
        let keyed = self.send_keys.is_some();
        let block = if keyed { 16 } else { 8 };
        let unpadded = if keyed { 1 + payload.len() } else { 5 + payload.len() };
        let mut pad = block - unpadded % block;
        if pad < 4 { pad += block; }
        let len = (1 + payload.len() + pad) as u32;
        let mut body = Vec::with_capacity(len as usize + 16);
        body.push(pad as u8);
        body.extend_from_slice(payload);
        let mut padding = alloc::vec![0u8; pad];
        (self.rng)(&mut padding);
        body.extend_from_slice(&padding);
        let lb = len.to_be_bytes();
        self.out.extend_from_slice(&lb);
        if let Some(k) = self.send_keys.as_mut() { k.seal(&lb, &mut body); }
        self.out.extend_from_slice(&body);
    }

    /// Sends a non-KEX message, or holds it while a re-key is under way.
    fn packet(&mut self, payload: Vec<u8>) {
        if self.kex.is_some() && self.session_id.is_some() { self.deferred.push(payload); } else { self.raw_packet(&payload); }
    }

    fn disconnect(&mut self, code: u32, why: &str) -> Error {
        let mut w = Writer::new();
        w.byte(1).u32(code).string(why.as_bytes()).string(b"");
        let m = w.finish();
        self.raw_packet(&m);
        self.stage = Stage::Done;
        self.events.push_back(ServerEvent::Disconnected);
        Error::Protocol
    }

    /// Takes bytes from the client. An `Err` means the connection is finished; any
    /// goodbye for the client is already in `output`.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if self.stage == Stage::Done { return Err(Error::Protocol); }
        self.input.extend_from_slice(bytes);
        if self.stage == Stage::Version {
            let Some(end) = self.input.iter().position(|b| *b == b'\n') else {
                if self.input.len() > 255 { self.stage = Stage::Done; return Err(Error::Protocol); }
                return Ok(());
            };
            let mut line: Vec<u8> = self.input.drain(..=end).collect();
            line.pop();
            if line.last() == Some(&b'\r') { line.pop(); }
            if !line.starts_with(b"SSH-2.0-") { self.stage = Stage::Done; return Err(Error::Protocol); }
            self.client_version = line;
            self.stage = Stage::Kex;
        }
        while self.stage != Stage::Done {
            let Some(payload) = self.next_packet()? else { break };
            if let Err(e) = self.handle(&payload) {
                if self.stage != Stage::Done { return Err(self.disconnect(2, "protocol error")); }
                return Err(e);
            }
        }
        Ok(())
    }

    fn next_packet(&mut self) -> Result<Option<Vec<u8>>, Error> {
        if self.input.len() < 4 { return Ok(None); }
        let len = u32::from_be_bytes(self.input[..4].try_into().unwrap()) as usize;
        if !(5..=MAX_INCOMING).contains(&len) { return Err(self.disconnect(2, "bad packet length")); }
        let tag = if self.recv_keys.is_some() { 16 } else { 0 };
        if self.input.len() < 4 + len + tag { return Ok(None); }
        let mut body = self.input[4..4 + len].to_vec();
        if let Some(k) = self.recv_keys.as_mut() {
            let (lb, t) = (self.input[..4].to_vec(), self.input[4 + len..4 + len + 16].to_vec());
            if k.open(&lb, &mut body, &t).is_err() { return Err(self.disconnect(2, "packet failed authentication")); }
        } else if (4 + len) % 8 != 0 { return Err(self.disconnect(2, "bad padding")); }
        self.input.drain(..4 + len + tag);
        let pad = body[0] as usize;
        if pad < 4 || pad + 1 > body.len() { return Err(self.disconnect(2, "bad padding")); }
        Ok(Some(body[1..body.len() - pad].to_vec()))
    }

    fn handle(&mut self, p: &[u8]) -> Result<(), Error> {
        let kind = *p.first().ok_or(Error::Protocol)?;
        // Strict KEX (Terrapin): only KEX messages before the first NEWKEYS.
        if self.session_id.is_none() && self.recv_keys.is_none() && self.strict && !matches!(kind, 1 | 20 | 21 | 30) { return Err(Error::Protocol); }
        if let Some(k) = self.kex.as_mut() { if k.skip_guess && kind == 30 { k.skip_guess = false; return Ok(()); } }
        let mut r = Reader::new(&p[1..]);
        match kind {
            1 => { self.stage = Stage::Done; self.events.push_back(ServerEvent::Disconnected); }
            2 | 4 => {}
            3 => {}
            20 => self.client_kexinit(p)?,
            30 => self.kex_init(&mut r)?,
            21 => {
                self.recv_keys = Some(self.pending_recv.take().ok_or(Error::Protocol)?);
                // Our own NEWKEYS went out in `kex_init`; the exchange is complete.
                self.kex = None;
                for m in core::mem::take(&mut self.deferred) { self.raw_packet(&m); }
                for ch in self.channels.keys().copied().collect::<Vec<_>>() { self.flush(ch); }
            }
            _ if self.kex.as_ref().is_some_and(|k| k.theirs.is_some()) => return Err(Error::Protocol),
            5 => {
                let service = r.string()?;
                if service != b"ssh-userauth" || self.stage != Stage::Auth { return Err(Error::Protocol); }
                let mut w = Writer::new();
                w.byte(6).string(b"ssh-userauth");
                self.packet(w.finish());
                if let Some(b) = self.config.banner.clone() { let mut w = Writer::new(); w.byte(53).string(b.as_bytes()).string(b""); self.packet(w.finish()); }
            }
            50 if self.stage == Stage::Auth => self.userauth(p)?,
            50 => {} // Already logged in: RFC 4252 says ignore.
            _ if self.stage != Stage::Connected => return Err(Error::Protocol),
            80 => {
                let _name = r.string()?;
                if r.bool()? { self.packet(alloc::vec![82]); }
            }
            90 => self.channel_open(&mut r)?,
            93 => {
                let ch = r.u32()?;
                let add = r.u32()?;
                if let Some(c) = self.channels.get_mut(&ch) { c.their_window = c.their_window.saturating_add(add); }
                self.flush(ch);
            }
            94 | 95 => {
                let ch = r.u32()?;
                if kind == 95 { r.u32()?; }
                let data = r.string()?.to_vec();
                let c = self.channels.get_mut(&ch).ok_or(Error::Protocol)?;
                // A client that ignores our window is broken or hostile.
                if data.len() as u32 > c.our_window { return Err(Error::Protocol); }
                c.our_window -= data.len() as u32;
                let refill = (c.our_window < WINDOW / 2).then(|| { let add = WINDOW - c.our_window; c.our_window = WINDOW; (c.remote, add) });
                if let Some((remote, add)) = refill { let mut w = Writer::new(); w.byte(93).u32(remote).u32(add); self.packet(w.finish()); }
                if kind == 94 { self.events.push_back(ServerEvent::Data { channel: ch, bytes: data }); }
            }
            96 => { let ch = r.u32()?; if self.channels.contains_key(&ch) { self.events.push_back(ServerEvent::Eof { channel: ch }); } }
            97 => {
                let ch = r.u32()?;
                let c = self.channels.get_mut(&ch).ok_or(Error::Protocol)?;
                let (remote, sent) = (c.remote, c.close_sent);
                if !sent { let mut w = Writer::new(); w.byte(97).u32(remote); self.packet(w.finish()); }
                self.channels.remove(&ch);
                self.events.push_back(ServerEvent::ChannelClosed { channel: ch });
            }
            98 => self.channel_request(&mut r)?,
            99 | 100 => {}
            _ => {
                // Unknown message: tell the client which one (RFC 4253 section 11.4).
                let mut w = Writer::new();
                w.byte(3).u32(0);
                self.packet(w.finish());
            }
        }
        Ok(())
    }

    fn client_kexinit(&mut self, p: &[u8]) -> Result<(), Error> {
        if self.kex.as_ref().is_some_and(|k| k.theirs.is_some()) { return Err(Error::Protocol); }
        // A KEXINIT after login is the client renewing keys: answer with ours.
        if self.kex.is_none() { self.send_kexinit(); }
        let mut r = Reader::new(p.get(17..).ok_or(Error::Protocol)?);
        let kex = utf8(r.string()?)?;
        let hosts = utf8(r.string()?)?;
        let c2s = utf8(r.string()?)?;
        let s2c = utf8(r.string()?)?;
        let _macs = (r.string()?, r.string()?);
        let comp = (utf8(r.string()?)?, utf8(r.string()?)?);
        let _lang = (r.string()?, r.string()?);
        let guess = r.bool()?;
        if !comp.0.split(',').any(|a| a == "none") || !comp.1.split(',').any(|a| a == "none") { return Err(self.no_algorithm()); }
        let names = self.kex_names();
        let Some(method) = pick_theirs(&names, kex).and_then(Method::from_name) else { return Err(self.no_algorithm()) };
        if !hosts.split(',').any(|h| h == "ssh-ed25519") { return Err(self.no_algorithm()); }
        let Some(cipher) = pick_theirs(CIPHERS, c2s).filter(|c| s2c.split(',').any(|s| s == *c)) else { return Err(self.no_algorithm()) };
        if self.first_kex && kex.split(',').any(|k| k == "kex-strict-c-v00@openssh.com") { self.strict = true; }
        // A guessed first KEX packet is dropped unless the guess matched (RFC 4253 section 7).
        let guessed_right = kex.split(',').next().and_then(Method::from_name) == Some(method) && hosts.split(',').next() == Some("ssh-ed25519");
        let k = self.kex.as_mut().ok_or(Error::Protocol)?;
        k.theirs = Some(p.to_vec());
        k.method = Some(method);
        k.cipher = cipher;
        k.skip_guess = guess && !guessed_right;
        Ok(())
    }

    fn no_algorithm(&mut self) -> Error { self.disconnect(3, "no matching algorithm (this server needs mlkem768x25519-sha256)"); Error::NoAlgorithm }

    fn kex_init(&mut self, r: &mut Reader) -> Result<(), Error> {
        let q_c = r.string()?.to_vec();
        let k = self.kex.take().ok_or(Error::Protocol)?;
        let (Some(theirs), Some(method)) = (k.theirs.as_ref(), k.method) else { return Err(Error::Protocol) };
        let (q_s, kbytes) = hybrid::server_reply(method, &q_c, &mut *self.rng)?;
        let host = self.config.host_key.public_blob();
        let mut hw = Writer::new();
        hw.string(&self.client_version).string(VERSION).string(theirs).string(&k.ours).string(&host).string(&q_c).string(&q_s).raw(&kbytes);
        let h: [u8; 32] = Sha256::digest(hw.finish()).into();
        let sig = self.config.host_key.sign(&h);
        let session_id = *self.session_id.get_or_insert(h);
        let n = if k.cipher.starts_with("aes256") { 32 } else { 16 };
        let make = |iv: Vec<u8>, key: Vec<u8>| Keys {
            cipher: if n == 32 { Cipher::A256(Aes256Gcm::new_from_slice(&key).unwrap()) } else { Cipher::A128(Aes128Gcm::new_from_slice(&key).unwrap()) },
            iv: iv.try_into().unwrap(),
        };
        let send = make(hybrid::derive(&kbytes, &h, &session_id, b'B', 12), hybrid::derive(&kbytes, &h, &session_id, b'D', n));
        self.pending_recv = Some(make(hybrid::derive(&kbytes, &h, &session_id, b'A', 12), hybrid::derive(&kbytes, &h, &session_id, b'C', n)));
        let mut w = Writer::new();
        w.byte(31).string(&host).string(&q_s).string(&sig);
        let m = w.finish();
        self.raw_packet(&m);
        self.raw_packet(&[21]);
        self.send_keys = Some(send);
        // Still "in KEX" until the client's NEWKEYS: keep holding other messages.
        self.kex = Some(Kex { ours: Vec::new(), theirs: None, method: None, cipher: "", skip_guess: false });
        if self.first_kex { self.first_kex = false; self.stage = Stage::Auth; }
        Ok(())
    }

    fn userauth(&mut self, p: &[u8]) -> Result<(), Error> {
        let mut r = Reader::new(&p[1..]);
        let user = utf8(r.string()?)?.into();
        let service = r.string()?;
        let method = r.string()?;
        if service != b"ssh-connection" { return Err(Error::Protocol); }
        if method == b"publickey" {
            let signed = r.bool()?;
            let alg = r.string()?;
            let blob = r.string()?.to_vec();
            let found = (alg == b"ssh-ed25519").then(|| self.config.authorized.iter().position(|k| k.blob == blob)).flatten();
            match (found, signed) {
                (Some(_), false) => {
                    let mut w = Writer::new();
                    w.byte(60).string(alg).string(&blob);
                    self.packet(w.finish());
                    return Ok(());
                }
                (Some(i), true) => {
                    let before_sig = p.len() - r.rest().len();
                    let sig = r.string()?;
                    let mut data = Writer::new();
                    data.string(&self.session_id.ok_or(Error::Protocol)?).raw(&p[..before_sig]);
                    if keys::verify_host("ssh-ed25519", &blob, sig, &data.finish()).is_ok() {
                        self.user = user;
                        self.key = Some(i);
                        self.stage = Stage::Connected;
                        self.packet(alloc::vec![52]);
                        self.events.push_back(ServerEvent::Authenticated { user: self.user.clone(), key: i });
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        // "none" (asking what we accept) is free; anything else counts as a try.
        if method != b"none" { self.auth_tries += 1; }
        if self.auth_tries >= MAX_AUTH_TRIES { return Err(self.disconnect(14, "too many authentication failures")); }
        let mut w = Writer::new();
        w.byte(51).string(b"publickey").byte(0);
        self.packet(w.finish());
        Ok(())
    }

    fn channel_open(&mut self, r: &mut Reader) -> Result<(), Error> {
        let kind = r.string()?.to_vec();
        let remote = r.u32()?;
        let their_window = r.u32()?;
        let their_max = r.u32()?.clamp(1024, MAX_PACKET * 8);
        if kind != b"session" || self.channels.len() >= MAX_CHANNELS {
            // 1 = administratively prohibited: forwarding is never offered.
            let mut w = Writer::new();
            w.byte(92).u32(remote).u32(1).string(b"only session channels are offered").string(b"");
            self.packet(w.finish());
            return Ok(());
        }
        let ours = (0..).find(|n| !self.channels.contains_key(n)).unwrap();
        self.channels.insert(ours, Channel { remote, our_window: WINDOW, their_window, their_max, held: Vec::new(), eof_sent: false, close_sent: false, started: false, pty: false });
        let mut w = Writer::new();
        w.byte(91).u32(remote).u32(ours).u32(WINDOW).u32(MAX_PACKET);
        self.packet(w.finish());
        self.events.push_back(ServerEvent::ChannelOpen { channel: ours });
        Ok(())
    }

    fn channel_request(&mut self, r: &mut Reader) -> Result<(), Error> {
        let ch = r.u32()?;
        let name = r.string()?.to_vec();
        let want = r.bool()?;
        let no_pty = self.authorized_key().is_some_and(|k| k.no_pty);
        let forced = self.authorized_key().and_then(|k| k.command.clone());
        let c = self.channels.get_mut(&ch).ok_or(Error::Protocol)?;
        let remote = c.remote;
        let ok = match &name[..] {
            b"pty-req" if !no_pty && !c.pty => {
                let term = utf8(r.string()?)?.into();
                let (cols, rows) = (r.u32()?, r.u32()?);
                c.pty = true;
                self.events.push_back(ServerEvent::Pty { channel: ch, term, cols, rows });
                true
            }
            b"shell" | b"exec" | b"subsystem" if !c.started => {
                c.started = true;
                let event = match (&forced, &name[..]) {
                    (Some(cmd), _) => ServerEvent::Exec { channel: ch, command: cmd.as_bytes().to_vec() },
                    (None, b"shell") => ServerEvent::Shell { channel: ch },
                    (None, b"exec") => ServerEvent::Exec { channel: ch, command: r.string()?.to_vec() },
                    (None, _) => ServerEvent::Subsystem { channel: ch, name: utf8(r.string()?)?.into() },
                };
                self.events.push_back(event);
                true
            }
            b"window-change" => {
                let (cols, rows) = (r.u32()?, r.u32()?);
                if c.pty { self.events.push_back(ServerEvent::WindowChange { channel: ch, cols, rows }); }
                c.pty
            }
            b"signal" => { let s = utf8(r.string()?)?.into(); self.events.push_back(ServerEvent::Signal { channel: ch, name: s }); true }
            // auth-agent-req@openssh.com, x11-req, env and anything else: no.
            _ => false,
        };
        if want { let mut w = Writer::new(); w.byte(if ok { 99 } else { 100 }).u32(remote); self.packet(w.finish()); }
        Ok(())
    }

    fn flush(&mut self, ch: u32) {
        if self.kex.is_some() { return; }
        loop {
            let Some(c) = self.channels.get_mut(&ch) else { return };
            if c.held.is_empty() || c.their_window == 0 || c.close_sent { return; }
            let n = c.held.len().min(c.their_window as usize).min(c.their_max as usize - 64);
            let chunk: Vec<u8> = c.held.drain(..n).collect();
            c.their_window -= n as u32;
            let remote = c.remote;
            let mut w = Writer::new();
            w.byte(94).u32(remote).string(&chunk);
            let m = w.finish();
            self.raw_packet(&m);
        }
    }

    /// Output for the client on `channel` (stdout, or the PTY). Held while its window is full.
    pub fn send(&mut self, channel: u32, bytes: &[u8]) {
        if let Some(c) = self.channels.get_mut(&channel) { if !c.eof_sent { c.held.extend_from_slice(bytes); } }
        self.flush(channel);
    }
    /// Bytes still waiting for the client's window on `channel`.
    pub fn pending(&self, channel: u32) -> usize { self.channels.get(&channel).map_or(0, |c| c.held.len()) }
    /// Error output on `channel` (sent straight away, small messages only).
    pub fn send_stderr(&mut self, channel: u32, bytes: &[u8]) {
        let Some(c) = self.channels.get_mut(&channel) else { return };
        let n = bytes.len().min(c.their_window as usize).min(c.their_max as usize - 64);
        if n == 0 { return; }
        c.their_window -= n as u32;
        let mut w = Writer::new();
        w.byte(95).u32(c.remote).u32(1).string(&bytes[..n]);
        self.packet(w.finish());
    }
    /// The program on `channel` finished with `status`: sends EOF, the status and CLOSE
    /// once the held output has gone out (call again after `receive` if `pending` > 0).
    pub fn exit(&mut self, channel: u32, status: u32) -> bool {
        self.flush(channel);
        let Some(c) = self.channels.get_mut(&channel) else { return true };
        if !c.held.is_empty() { return false; }
        if c.close_sent { return true; }
        let remote = c.remote;
        c.eof_sent = true;
        c.close_sent = true;
        let mut w = Writer::new();
        w.byte(96).u32(remote);
        self.packet(w.finish());
        let mut w = Writer::new();
        w.byte(98).u32(remote).string(b"exit-status").byte(0).u32(status);
        self.packet(w.finish());
        let mut w = Writer::new();
        w.byte(97).u32(remote);
        self.packet(w.finish());
        true
    }
    /// Ends the whole connection politely.
    pub fn close(&mut self) { if self.stage != Stage::Done { self.disconnect(11, "bye"); } }
}

#[cfg(test)]
mod tests;
