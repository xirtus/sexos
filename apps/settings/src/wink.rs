// SPDX-License-Identifier: GPL-3.0-only
//! Wink in Tatami: "Add your phone". Shows a QR code, waits for the phone's Bluetooth
//! advert (Cufflinks hands it to Files, Files to us), opens the tunnel the phone chose,
//! runs the Noise handshake and asks the phone to make a passkey for this account. Files
//! checks the answer and keeps the passkey ([`sex_app::settings::wink_add_phone`]).
//!
//! The same steps were proven against a real Android with `tools/wink-mac`. Every step is
//! one non-blocking [`Session::poll`], called from Tatami's event loop.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use leeloo_wink::ctap::{self, Info, MakeCredential};
use leeloo_wink::hybrid::{self, Advert, PostHandshake, QrOffer, Request, WEBSOCKET_PROTOCOL};
use leeloo_wink::noise::{Crypter, Initiator};
use leeloo_wink::{qr, webauthn};
use sex_app::net::Duplex;
use sex_app::Window;
use sex_fetch::ws;

use sex_pdx::config::schema::account::{ORIGIN, RP_ID};

/// How often the advert is looked for while the code shows (ms).
pub const POLL_MS: u64 = 150;
/// How long the phone may take for each step once the tunnel is open (ms).
const STEP_MS: u64 = 90_000;
/// How long the phone gets to close the tunnel after our goodbye (ms).
const GOODBYE_MS: u64 = 3_000;

/// Fresh random bytes: RDRAND, mixed with the time stamp counter.
pub fn random<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    for chunk in out.chunks_mut(8) {
        let mut v: u64 = 0;
        let mut ok: u8 = 0;
        for _ in 0..10 {
            unsafe { core::arch::asm!("rdrand {v}", "setc {ok}", v = out(reg) v, ok = out(reg_byte) ok); }
            if ok != 0 { break; }
        }
        let t = unsafe { core::arch::x86_64::_rdtsc() };
        v ^= t.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29);
        chunk.copy_from_slice(&v.to_le_bytes()[..chunk.len()]);
    }
    out
}

/// What Tatami shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    /// The QR code: scan it.
    Code,
    /// The phone was heard; the tunnel and handshake are under way.
    Connecting,
    /// Waiting for the person to approve on the phone.
    Approve,
    /// Done: the account has this many phones.
    Added(u64),
    /// It did not work; a short reason for the log, the screen says "Try again".
    Failed(&'static str),
}

enum Step {
    Code { last_advert: u32 },
    Opening { link: Duplex, key: String, head: Vec<u8>, advert: Advert, since: u64 },
    Handshake { link: Duplex, reader: ws::Reader, initiator: Option<Initiator>, since: u64 },
    Post { link: Duplex, reader: ws::Reader, crypter: Crypter, since: u64 },
    Reply { link: Duplex, reader: ws::Reader, crypter: Crypter, since: u64 },
    Goodbye { link: Duplex, since: u64, result: Shown },
    Over(Shown),
}

/// The next whole binary message from the tunnel, None while none has come. The error
/// says why, and whether the link is already closed.
fn next_binary(window: &mut Window, link: &mut Duplex, reader: &mut ws::Reader, since: u64, mask: u32) -> Result<Option<Vec<u8>>, (&'static str, bool)> {
    let mut got = Vec::new();
    match link.poll(window, &mut got) {
        Ok(_) => reader.push(&got),
        Err(e) => {
            sex_pdx::serial_record!("[settings.wink] tunnel closed error={:?} ms={}", e, sex_pdx::get_ticks().saturating_sub(since));
            return Err(("tunnel closed", true))
        }
    }
    loop {
        match reader.next() {
            Ok(Some(ws::Event::Binary(b))) => return Ok(Some(b)),
            // The relay may check we are still there; answer as a browser would.
            Ok(Some(ws::Event::Ping(p))) => { let _ = link.send(window, &ws::frame(ws::PONG, &p, mask.to_le_bytes())); }
            Ok(Some(ws::Event::Close(code, _))) => {
                sex_pdx::serial_record!("[settings.wink] tunnel close code={} ms={}", code, sex_pdx::get_ticks().saturating_sub(since));
                return Err(("phone left", false))
            }
            Ok(Some(_)) => continue,
            Ok(None) => break,
            Err(_) => return Err(("tunnel frame", false)),
        }
    }
    if sex_pdx::get_ticks().saturating_sub(since) > STEP_MS { return Err(("phone slow", false)) }
    Ok(None)
}

/// Turns a [`next_binary`] error into a failed step, keeping the link to close.
macro_rules! read {
    ($window:expr, $link:ident, $reader:ident, $since:expr, $mask:expr) => {
        match next_binary($window, &mut $link, &mut $reader, $since, $mask) {
            Ok(v) => v,
            Err((why, true)) => return Err((why, None)),
            Err((why, false)) => return Err((why, Some($link))),
        }
    };
}



pub struct Session {
    offer: QrOffer,
    created: u64,
    code: qr::QrCode,
    step: Step,
    user_id: [u8; 16],
    name: String,
    mask: u32,
}

fn now_s() -> u64 { sex_pdx::civil_time_ms().map(|ms| ms / 1000).unwrap_or(0) }

impl Session {
    /// A new "Add your phone" code for the account called `name` (`user_id`: its stable
    /// passkey handle).
    pub fn add_phone(user_id: [u8; 16], name: &str) -> Option<Session> {
        let (offer, code) = fresh(Request::MakeCredential)?;
        sex_pdx::serial_record!("[settings.wink] add=start version={}", code.version);
        Some(Session { offer, created: now_s(), code, step: Step::Code { last_advert: 0 }, user_id, name: String::from(name), mask: random::<4>().iter().fold(0, |a, b| a << 8 | *b as u32) | 1 })
    }

    pub fn code(&self) -> &qr::QrCode { &self.code }

    /// Seconds until the code is replaced by a fresh one.
    pub fn seconds_left(&self) -> u64 {
        hybrid::OFFER_LIFETIME.saturating_sub(now_s().saturating_sub(self.created()))
    }
    fn created(&self) -> u64 { self.created }

    pub fn shown(&self) -> Shown {
        match &self.step {
            Step::Code { .. } => Shown::Code,
            Step::Opening { .. } | Step::Handshake { .. } | Step::Post { .. } => Shown::Connecting,
            Step::Reply { .. } => Shown::Approve,
            Step::Goodbye { result, .. } | Step::Over(result) => *result,
        }
    }

    pub fn running(&self) -> bool { !matches!(self.step, Step::Over(_)) }

    /// Ends the session (the person closed the sheet).
    pub fn cancel(&mut self, window: &mut Window) {
        let step = core::mem::replace(&mut self.step, Step::Over(Shown::Failed("cancelled")));
        if let Some(mut link) = link_of(step) { link.close(window); }
    }

    /// One step. True when what is shown changed (Tatami redraws).
    pub fn poll(&mut self, window: &mut Window) -> bool {
        let before = self.shown();
        let code_before = self.code.version;
        let step = core::mem::replace(&mut self.step, Step::Over(Shown::Failed("busy")));
        self.step = match self.advance(window, step) {
            Ok(s) => s,
            Err((why, link)) => {
                sex_pdx::serial_record!("[settings.wink] failed={}", why);
                if let Some(mut l) = link { l.close(window); }
                Step::Over(Shown::Failed(why))
            }
        };
        self.shown() != before || self.code.version != code_before
    }

    fn advance(&mut self, window: &mut Window, step: Step) -> Result<Step, (&'static str, Option<Duplex>)> {
        let t = sex_pdx::get_ticks();
        match step {
            Step::Code { last_advert } => {
                if self.offer.expired(now_s()) {
                    // A fresh code; the old one is no good to anyone now.
                    let (offer, code) = fresh(Request::MakeCredential).ok_or(("qr", None))?;
                    self.offer = offer;
                    self.code = code;
                    self.created = now_s();
                    return Ok(Step::Code { last_advert });
                }
                let Some((seq, bytes)) = sex_app::settings::wink_advert(last_advert) else { return Ok(Step::Code { last_advert }) };
                let Ok(advert) = self.offer.match_advert(&bytes, now_s()) else { return Ok(Step::Code { last_advert: seq }) };
                let url = self.offer.connect_url(&advert);
                let target = ws::parse(&url).ok_or(("url", None))?;
                let (req, key) = ws::handshake(&target, &random::<16>(), ORIGIN, &[WEBSOCKET_PROTOCOL], None);
                // As on the Mac, where the phone was proven: no Origin header. Chrome's own
                // hybrid client sends none, and the relay is not a web page's to open.
                let req = without_origin(req);
                let link = Duplex::start(window, &target.host, target.port, target.secure, req).map_err(|_| ("connect", None))?;
                sex_pdx::serial_record!("[settings.wink] heard=1 tunnel={}", target.host);
                Ok(Step::Opening { link, key, head: Vec::new(), advert, since: t })
            }
            Step::Opening { mut link, key, mut head, advert, since } => {
                if t.saturating_sub(since) > 30_000 { return Err(("tunnel slow", Some(link))) }
                // A refusal comes with the connection closing behind it: read what arrived
                // before treating the close as the failure, so the log says which it was.
                let stage = link.stage();
                let polled = link.poll(window, &mut head);
                let parsed = sex_fetch::parse_head(&head);
                if let Err(e) = polled {
                    let status = head.get(9..12).and_then(|s| core::str::from_utf8(s).ok()).unwrap_or("-");
                    // One line with everything: the stage it broke in, why, and what came back.
                    sex_pdx::serial_record!("[settings.wink] tunnel=fail stage={} why={:?} bytes={} status={} ms={}", stage, e, head.len(), status, t.saturating_sub(since));
                    if !matches!(parsed, Ok(Some(_))) { return Err((tunnel_why(stage, e), None)) }
                }
                let Ok(Some((h, at))) = parsed else { return Ok(Step::Opening { link, key, head, advert, since }) };
                if ws::check(&h, &key, &[WEBSOCKET_PROTOCOL]).is_err() {
                    let status = head.get(9..12).and_then(|s| core::str::from_utf8(s).ok()).unwrap_or("-");
                    sex_pdx::serial_record!("[settings.wink] tunnel refused status={}", status);
                    return Err(("tunnel refused", Some(link)))
                }
                sex_pdx::serial_record!("[settings.wink] tunnel=open ms={}", t.saturating_sub(since));
                let mut reader = ws::Reader::default();
                reader.push(&head[at..]);
                let Ok((initiator, first)) = self.offer.start_handshake(&advert, &random::<32>()) else { return Err(("handshake", Some(link))) };
                let frame = ws::frame(ws::BINARY, &first, self.mask.to_le_bytes());
                if link.send(window, &frame).is_err() { return Err(("send", Some(link))) }
                Ok(Step::Handshake { link, reader, initiator: Some(initiator), since: t })
            }
            Step::Handshake { mut link, mut reader, mut initiator, since } => {
                match read!(window, link, reader, since, self.mask) {
                    // Some tunnels send one byte when the phone is there.
                    Some(b) if b.len() == 1 => Ok(Step::Handshake { link, reader, initiator, since }),
                    Some(b) => {
                        let Ok(session) = initiator.take().unwrap().finish(&b) else {
                            sex_pdx::serial_record!("[settings.wink] noise=0 bytes={}", b.len());
                            return Err(("handshake", Some(link)))
                        };
                        sex_pdx::serial_record!("[settings.wink] noise=1 ms={}", t.saturating_sub(since));
                        Ok(Step::Post { link, reader, crypter: session.crypter, since: t })
                    }
                    None => Ok(Step::Handshake { link, reader, initiator, since }),
                }
            }
            Step::Post { mut link, mut reader, mut crypter, since } => {
                let Some(b) = read!(window, link, reader, since, self.mask) else { return Ok(Step::Post { link, reader, crypter, since }) };
                let Ok(plain) = crypter.decrypt(&b) else { return Err(("decrypt", Some(link))) };
                let Ok(ph) = PostHandshake::parse(&plain) else { return Err(("phone hello", Some(link))) };
                let info = Info::parse(&ph.get_info).unwrap_or_default();
                sex_pdx::serial_record!("[settings.wink] channel=1 prf={}", info.prf as u8);
                let cdh = webauthn::client_data_hash(&webauthn::client_data_json("webauthn.create", &random::<32>(), ORIGIN));
                let mc = MakeCredential { client_data_hash: cdh, rp_id: RP_ID, rp_name: "Leeloo Multipass", user_id: &self.user_id, user_name: &self.name, display_name: &self.name, exclude: &[] };
                let Ok(sealed) = crypter.encrypt(&hybrid::ctap_frame(ctap::MAKE_CREDENTIAL, &mc.encode())) else { return Err(("encrypt", Some(link))) };
                if link.send(window, &ws::frame(ws::BINARY, &sealed, self.mask.to_le_bytes())).is_err() { return Err(("send", Some(link))) }
                Ok(Step::Reply { link, reader, crypter, since: t })
            }
            Step::Reply { mut link, mut reader, mut crypter, since } => {
                let Some(b) = read!(window, link, reader, since, self.mask) else { return Ok(Step::Reply { link, reader, crypter, since }) };
                let Ok(plain) = crypter.decrypt(&b) else { return Err(("decrypt", Some(link))) };
                let Ok((kind, body)) = hybrid::split_frame(&plain) else { return Err(("frame", Some(link))) };
                if kind != hybrid::Frame::Ctap { return Ok(Step::Reply { link, reader, crypter, since }) }
                let result = match sex_app::settings::wink_add_phone(body) {
                    Ok(n) => Shown::Added(n),
                    Err(e) => { sex_pdx::serial_record!("[settings.wink] files refused={:?} bytes={}", e, body.len()); Shown::Failed("not added") }
                };
                sex_pdx::serial_record!("[settings.wink] added={}", matches!(result, Shown::Added(_)) as u8);
                // Goodbye, then let the phone hang up (hanging up first makes it say it failed).
                if let Ok(bye) = crypter.encrypt(&hybrid::shutdown_frame()) { let _ = link.send(window, &ws::frame(ws::BINARY, &bye, self.mask.to_le_bytes())); }
                Ok(Step::Goodbye { link, since: t, result })
            }
            Step::Goodbye { mut link, since, result } => {
                let mut sink = Vec::new();
                let gone = link.poll(window, &mut sink).is_err();
                if gone { return Ok(Step::Over(result)) }
                if t.saturating_sub(since) > GOODBYE_MS {
                    let _ = link.send(window, &ws::frame(ws::CLOSE, &ws::close_payload(1000, ""), self.mask.to_le_bytes()));
                    link.close(window);
                    return Ok(Step::Over(result));
                }
                Ok(Step::Goodbye { link, since, result })
            }
            Step::Over(s) => Ok(Step::Over(s)),
        }
    }
}

fn fresh(request: Request) -> Option<(QrOffer, qr::QrCode)> {
    for _ in 0..4 {
        if let Ok(offer) = QrOffer::new(&random::<32>(), random::<16>(), now_s(), request) {
            let code = qr::fido_code(&offer.url()).ok()?;
            return Some((offer, code));
        }
    }
    None
}

fn link_of(step: Step) -> Option<Duplex> {
    match step {
        Step::Opening { link, .. } | Step::Handshake { link, .. } | Step::Post { link, .. } | Step::Reply { link, .. } | Step::Goodbye { link, .. } => Some(link),
        _ => None,
    }
}

/// What the card says when the tunnel could not be opened: the error, and for the ones
/// that could happen anywhere, the stage it happened in.
fn tunnel_why(stage: &str, e: sex_app::net::Error) -> &'static str {
    use sex_app::net::Error as E;
    match (e, stage) {
        (E::NotAllowed, _) => "no network for Tatami",
        (E::Offline, _) => "offline",
        (E::NoName, _) => "relay name not found",
        (E::Connect, _) => "relay unreachable",
        (E::Certificate, _) => "relay certificate",
        (E::Secure, _) => "secure connection",
        (E::TooSlow, _) => "relay too slow",
        (E::Busy, _) => "network busy",
        (E::InUse, _) => "network in use",
        (E::Address, _) => "relay address",
        (E::TooLarge, _) => "relay reply too large",
        (_, "up") => "tunnel: network not up",
        (_, "resolve") => "tunnel: looking up the relay",
        (_, "connect") => "tunnel: connecting to the relay",
        (_, "tls") => "tunnel: relay TLS",
        (_, "send") => "tunnel: sending the request",
        (_, "done") => "tunnel: relay hung up",
        _ => "tunnel",
    }
}

/// The handshake request without its Origin line.
fn without_origin(req: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(req.len());
    for line in req.split_inclusive(|&b| b == b'\n') {
        if line.len() >= 7 && line[..7].eq_ignore_ascii_case(b"origin:") { continue; }
        out.extend_from_slice(line);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_tunnel_request_has_no_origin() {
        let req = b"GET /cable/connect/a/b HTTP/1.1\r\nHost: cable.ua5v.com\r\nOrigin: https://passport.xirtus.com\r\nSec-WebSocket-Protocol: fido.cable\r\n\r\n".to_vec();
        let out = super::without_origin(req);
        let text = core::str::from_utf8(&out).unwrap();
        assert!(!text.to_ascii_lowercase().contains("origin:"));
        assert!(text.contains("Host: cable.ua5v.com\r\n") && text.ends_with("\r\n\r\n"));
    }
}
