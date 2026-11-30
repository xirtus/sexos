// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Try Wink from a Mac (or Linux) terminal with a real phone, before it runs on SexOS.
//!
//! `wink-mac add`     shows a QR code; the phone saves a test passkey (written to
//!                    `wink-test-passkey.txt` here: public key only).
//! `wink-mac sign-in` shows a QR code; the phone signs in with that passkey and the
//!                    signature is checked exactly as SexOS will check it.
//!
//! The same `leeloo-wink` crate SexOS uses does every protocol step; this file only adds a
//! terminal QR code, the Mac's Bluetooth (to hear the phone's advert) and a WebSocket to the
//! tunnel server the phone chose (Google's or Apple's).
//!
//! On macOS a program may only use Bluetooth from inside an app bundle whose Info.plist has
//! `NSBluetoothAlwaysUsageDescription` (started straight from a shell, macOS kills it):
//! put the binary in `WinkTest.app/Contents/MacOS/`, add that Info.plist, sign it ad hoc
//! (`codesign -s - WinkTest.app`) and start it with `open`. The Mac's Bluetooth must be on.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use btleplug::api::{Central, CentralEvent, Manager as _, ScanFilter};
use btleplug::platform::Manager;
use futures_util::{SinkExt, StreamExt};
use leeloo_wink::ctap::{self, Assertion, Attestation, GetAssertion, Info, MakeCredential};
use leeloo_wink::hybrid::{self, Advert, PostHandshake, QrOffer, Request, OFFER_LIFETIME, WEBSOCKET_PROTOCOL};
use leeloo_wink::noise::Crypter;
use leeloo_wink::webauthn::{self, Passkey, PublicKey};
use leeloo_wink::{cbor::Value, qr};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue, Message};

const RP: &str = "passport.xirtus.com";
const ORIGIN: &str = "https://passport.xirtus.com";
const SAVED: &str = "wink-test-passkey.txt";
/// The FIDO hybrid advert's service UUID (0xFFF9) in 128-bit form.
const FIDO_UUID: uuid::Uuid = uuid::Uuid::from_u128(0x0000fff9_0000_1000_8000_00805f9b34fb);

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).expect("system randomness");
    b
}

fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() }

fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02x}")).collect() }
fn unhex(s: &str) -> Option<Vec<u8>> {
    (s.len() % 2 == 0).then(|| (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect())?
}

/// The QR code in the terminal: two modules per character row, black on white, with the
/// 4-module quiet zone phones need.
fn draw(code: &qr::QrCode) {
    let quiet = 4isize;
    let n = code.size as isize;
    let dark = |x: isize, y: isize| x >= 0 && y >= 0 && x < n && y < n && code.get(x as usize, y as usize);
    let mut y = -quiet;
    while y < n + quiet {
        let mut line = String::new();
        for x in -quiet..n + quiet {
            let (top, bottom) = (dark(x, y), dark(x, y + 1));
            let fg = if top { 16 } else { 231 };
            let bg = if bottom { 16 } else { 231 };
            line.push_str(&format!("\x1b[38;5;{fg}m\x1b[48;5;{bg}m▀"));
        }
        println!("{line}\x1b[0m");
        y += 2;
    }
}

/// The same code as a picture, opened on screen (macOS `open`, Linux `xdg-open`), for when
/// this runs where nobody watches the terminal. Removed again when the program ends.
const PICTURE: &str = "wink-qr.svg";
fn show_window(code: &qr::QrCode) {
    let (q, n) = (4, code.size);
    let mut svg = format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 {0} {0}' width='560' height='560' shape-rendering='crispEdges'><rect width='100%' height='100%' fill='#fff'/>", n + 2 * q);
    for y in 0..n { for x in 0..n { if code.get(x, y) { svg.push_str(&format!("<rect x='{}' y='{}' width='1' height='1'/>", x + q, y + q)); } } }
    svg.push_str("</svg>");
    if std::fs::write(PICTURE, svg).is_err() { return }
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = std::process::Command::new(opener).arg(PICTURE).spawn();
}

/// Waits for the phone's advert for this QR code (the only one `match_advert` accepts).
async fn hear_phone(offer: &QrOffer) -> Result<Advert, String> {
    let manager = Manager::new().await.map_err(|e| format!("Bluetooth: {e}"))?;
    let central = manager.adapters().await.map_err(|e| format!("Bluetooth: {e}"))?
        .into_iter().next().ok_or("no Bluetooth adapter")?;
    let mut events = central.events().await.map_err(|e| format!("Bluetooth: {e}"))?;
    central.start_scan(ScanFilter::default()).await.map_err(|e| format!("Bluetooth scan: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(OFFER_LIFETIME);
    let mut heard = 0u32;
    let found = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() { break Err("the QR code expired before a phone answered".into()) }
        let event = match tokio::time::timeout(left, events.next()).await {
            Ok(Some(e)) => e,
            Ok(None) => break Err("Bluetooth events stopped".into()),
            Err(_) => continue,
        };
        if let CentralEvent::ServiceDataAdvertisement { service_data, .. } = event {
            if let Some(data) = service_data.get(&FIDO_UUID) {
                heard += 1;
                match offer.match_advert(data, now()) {
                    Ok(a) => break Ok(a),
                    Err(e) => eprintln!("  (a phone advert that is not for this code: {e:?}, {} bytes)", data.len()),
                }
            }
        }
    };
    let _ = central.stop_scan().await;
    if found.is_err() && heard == 0 { eprintln!("  No FIDO advert was heard at all. Is Bluetooth on for both, and Terminal allowed to use it?"); }
    found
}

async fn open_tunnel(url: &str) -> Result<Ws, String> {
    let mut req = url.into_client_request().map_err(|e| e.to_string())?;
    req.headers_mut().insert("Sec-WebSocket-Protocol", HeaderValue::from_static(WEBSOCKET_PROTOCOL));
    let (ws, resp) = tokio_tungstenite::connect_async(req).await.map_err(|e| format!("tunnel: {e}"))?;
    eprintln!("  tunnel open ({})", resp.status());
    Ok(ws)
}

async fn next_binary(ws: &mut Ws) -> Result<Vec<u8>, String> {
    loop {
        match tokio::time::timeout(Duration::from_secs(60), ws.next()).await {
            Err(_) => return Err("the phone stopped answering".into()),
            Ok(None) => return Err("the tunnel closed".into()),
            Ok(Some(Err(e))) => return Err(format!("tunnel: {e}")),
            Ok(Some(Ok(Message::Binary(b)))) => return Ok(b),
            Ok(Some(Ok(Message::Close(c)))) => return Err(format!("the tunnel closed: {c:?}")),
            Ok(Some(Ok(_))) => {}
        }
    }
}

/// QR, advert, tunnel, handshake: a ready encrypted channel to the phone.
async fn connect(request: Request) -> Result<(Ws, Crypter, Info), String> {
    let offer = loop {
        if let Ok(o) = QrOffer::new(&random(), random(), now(), request) { break o }
    };
    let code = qr::fido_code(&offer.url()).map_err(|e| format!("{e:?}"))?;
    println!();
    draw(&code);
    show_window(&code);
    println!("\nScan this with your phone's camera, then choose to use a passkey. Bluetooth must be on.");
    let advert = hear_phone(&offer).await?;
    eprintln!("  heard the phone (tunnel server {})", hybrid::tunnel_domain(advert.domain()).unwrap_or_default());
    let mut ws = open_tunnel(&offer.connect_url(&advert)).await?;
    let (initiator, first) = offer.start_handshake(&advert, &random()).map_err(|e| format!("{e:?}"))?;
    ws.send(Message::Binary(first)).await.map_err(|e| e.to_string())?;
    // Some tunnel servers send a one-byte frame when the phone is there; skip it.
    let mut response = next_binary(&mut ws).await?;
    if response.len() == 1 { response = next_binary(&mut ws).await?; }
    let mut session = initiator.finish(&response).map_err(|e| format!("handshake: {e:?}"))?;
    let post = next_binary(&mut ws).await?;
    let ph = PostHandshake::parse(&session.crypter.decrypt(&post).map_err(|e| format!("{e:?}"))?).map_err(|e| format!("phone's first message: {e:?}"))?;
    let info = Info::parse(&ph.get_info).map_err(|e| format!("getInfo: {e:?}"))?;
    eprintln!("  encrypted channel up; phone speaks {:?}, PRF {}", info.versions, info.prf);
    Ok((ws, session.crypter, info))
}

async fn transact(ws: &mut Ws, c: &mut Crypter, command: u8, cbor: &[u8]) -> Result<Vec<u8>, String> {
    ws.send(Message::Binary(c.encrypt(&hybrid::ctap_frame(command, cbor)).map_err(|e| format!("{e:?}"))?)).await.map_err(|e| e.to_string())?;
    loop {
        let plain = c.decrypt(&next_binary(ws).await?).map_err(|e| format!("{e:?}"))?;
        match hybrid::split_frame(&plain) {
            Ok((hybrid::Frame::Ctap, body)) => return Ok(body.to_vec()),
            Ok(_) => continue, // updates
            Err(e) => return Err(format!("phone frame: {e:?}")),
        }
    }
}

async fn finish(mut ws: Ws, mut c: Crypter) {
    // Say goodbye, then let the phone close the tunnel itself: hanging up first makes the
    // phone report "couldn't connect" even though it finished.
    if let Ok(f) = c.encrypt(&hybrid::shutdown_frame()) { let _ = ws.send(Message::Binary(f)).await; }
    let _ = tokio::time::timeout(Duration::from_secs(5), async { while let Some(Ok(m)) = ws.next().await { if m.is_close() { break } } }).await;
    let _ = ws.close(None).await;
}

fn save(p: &Passkey) -> std::io::Result<()> {
    let cose = p.public_key.to_cose().encode();
    std::fs::write(SAVED, format!("credential {}\ncose {}\ncount {}\nbacked_up {}\nprf {}\n", hex(&p.credential_id), hex(&cose), p.sign_count, p.backed_up, p.prf))
}

fn load() -> Option<Passkey> {
    let text = std::fs::read_to_string(SAVED).ok()?;
    let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string()));
    let credential_id = unhex(&field("credential ")?)?;
    let public_key = PublicKey::from_cose(&Value::decode(&unhex(&field("cose ")?)?).ok()?).ok()?;
    Some(Passkey { credential_id, public_key, sign_count: field("count ")?.parse().ok()?, backed_up: field("backed_up ")? == "true", prf: field("prf ")? == "true" })
}

async fn add() -> Result<(), String> {
    let (mut ws, mut c, _) = connect(Request::MakeCredential).await?;
    let cdh = webauthn::client_data_hash(&webauthn::client_data_json("webauthn.create", &random::<32>(), ORIGIN));
    let user: [u8; 16] = random();
    let mc = MakeCredential { client_data_hash: cdh, rp_id: RP, rp_name: "Leeloo Multipass", user_id: &user, user_name: "wink-test", display_name: "Wink test", exclude: &[] };
    eprintln!("  asking the phone to save a passkey (approve it on the phone)");
    let reply = transact(&mut ws, &mut c, ctap::MAKE_CREDENTIAL, &mc.encode()).await?;
    finish(ws, c).await;
    let att = Attestation::parse(&reply).map_err(|e| format!("phone said: {e:?}"))?;
    let key = webauthn::parse_attestation(&att, RP).map_err(|e| format!("passkey refused: {e:?}"))?;
    save(&key).map_err(|e| e.to_string())?;
    println!("\nAdded. Passkey {} ({}, synced {}, PRF {}). Saved to {SAVED}.", &hex(&key.credential_id)[..12.min(key.credential_id.len() * 2)],
        match key.public_key { PublicKey::Es256(_) => "ES256", _ => "Ed25519" }, key.backed_up, key.prf);
    println!("Now run: wink-mac sign-in");
    Ok(())
}

async fn sign_in() -> Result<(), String> {
    let mut key = load().ok_or(format!("no {SAVED} here: run `wink-mac add` first"))?;
    let (mut ws, mut c, _) = connect(Request::GetAssertion).await?;
    let challenge: [u8; 32] = random();
    let cdh = webauthn::client_data_hash(&webauthn::client_data_json("webauthn.get", &challenge, ORIGIN));
    let ids = [key.credential_id.as_slice()];
    let ga = GetAssertion { rp_id: RP, client_data_hash: cdh, allow: &ids, prf_salt: Some(ctap::prf_salt(b"sexos home key slot")) };
    eprintln!("  asking the phone to sign in (approve it on the phone)");
    let reply = transact(&mut ws, &mut c, ctap::GET_ASSERTION, &ga.encode()).await?;
    finish(ws, c).await;
    let a = Assertion::parse(&reply, &ids).map_err(|e| format!("phone said: {e:?}"))?;
    let (_, ok) = webauthn::verify_assertion(core::slice::from_ref(&key), RP, &cdh, &a).map_err(|e| format!("sign-in refused: {e:?}"))?;
    key.sign_count = ok.sign_count;
    let _ = save(&key);
    println!("\nSigned in. The signature checks out{}.", if ok.prf.is_some() { ", and the phone gave the PRF secret (encrypted home unlock works)" } else { "; the phone gave no PRF secret" });
    Ok(())
}

#[tokio::main]
async fn main() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let r = match std::env::args().nth(1).as_deref() {
        Some("add") => add().await,
        Some("sign-in") => sign_in().await,
        _ => { eprintln!("usage: wink-mac add | sign-in"); std::process::exit(2) }
    };
    let _ = std::fs::remove_file(PICTURE);
    if let Err(e) = r { eprintln!("\nDid not work: {e}"); std::process::exit(1) }
}
