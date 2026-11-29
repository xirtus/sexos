// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The computer's side of FIDO hybrid transport before and around the Noise handshake:
//! the `FIDO:/` QR code, the phone's Bluetooth advert, the tunnel URL and the first message
//! the phone sends after the handshake.

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes256;
use alloc::string::String;
use alloc::vec::Vec;
use p256::SecretKey;
use sha2::{Digest, Sha256};

use crate::cbor::Value;
use crate::kdf::{derive, hmac_sha256, Purpose};
use crate::noise::{compressed_point, public_point, Initiator};
use crate::{digits, Error, Result};

/// The WebSocket subprotocol both ends ask the tunnel server for.
pub const WEBSOCKET_PROTOCOL: &str = "fido.cable";
/// A response header from a tunnel server that will send a one-byte `0` frame when the
/// phone connects, before the handshake response.
pub const SIGNAL_CONNECTION_HEADER: &str = "X-caBLE-Signal-Connection";
/// The 16-bit Bluetooth service UUID the phone's advert is sent under (FIDO Alliance).
pub const ADVERT_SERVICE_UUID: u16 = 0xFFF9;
/// Seconds a QR code is offered before the lock screen draws a new one.
pub const OFFER_LIFETIME: u64 = 120;

/// Domains with a short number; others are hashed from the number ([`tunnel_domain`]).
const ASSIGNED_DOMAINS: [&str; 2] = ["cable.ua5v.com", "cable.auth.com"];

/// What the phone is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// Sign in with an existing passkey.
    GetAssertion,
    /// Make a new passkey (adding the phone to an account).
    MakeCredential,
}

/// One QR code: the identity key and one-time secret behind it.
pub struct QrOffer {
    identity: SecretKey,
    secret: [u8; 16],
    created: u64,
    request: Request,
}

impl Drop for QrOffer {
    fn drop(&mut self) { zeroize::Zeroize::zeroize(&mut self.secret) }
}

impl QrOffer {
    /// `identity_seed` and `secret` must be fresh randomness; `now` is Unix seconds.
    pub fn new(identity_seed: &[u8; 32], secret: [u8; 16], now: u64, request: Request) -> Result<QrOffer> {
        let identity = SecretKey::from_slice(identity_seed).map_err(|_| Error::Malformed)?;
        Ok(QrOffer { identity, secret, created: now, request })
    }

    /// The text to draw as a QR code (with [`crate::qr::fido_code`]).
    pub fn url(&self) -> String {
        let map = Value::Map(alloc::vec![
            (Value::Uint(0), Value::bytes(&compressed_point(&self.identity))),
            (Value::Uint(1), Value::bytes(&self.secret)),
            (Value::Uint(2), Value::Uint(ASSIGNED_DOMAINS.len() as u64)),
            (Value::Uint(3), Value::Uint(self.created)),
            (Value::Uint(4), Value::Bool(false)),
            (Value::Uint(5), Value::text(match self.request { Request::GetAssertion => "ga", Request::MakeCredential => "mc" })),
        ]);
        let mut s = String::from("FIDO:/");
        s.push_str(&digits::encode(&map.encode()));
        s
    }

    pub fn expired(&self, now: u64) -> bool { now < self.created || now - self.created > OFFER_LIFETIME }

    /// The identity's public point, as the phone will mix it into the handshake.
    pub fn identity_point(&self) -> [u8; 65] { public_point(&self.identity) }

    fn eid_key(&self) -> [u8; 64] { derive(&self.secret, &[], Purpose::EidKey) }

    /// Checks a 20-byte Bluetooth service-data payload. `Ok` only for the phone that read
    /// this QR code.
    pub fn match_advert(&self, advert: &[u8], now: u64) -> Result<Advert> {
        if self.expired(now) { return Err(Error::Expired) }
        let advert: &[u8; 20] = advert.try_into().map_err(|_| Error::Malformed)?;
        let plaintext = open_advert(advert, &self.eid_key())?;
        Ok(Advert { plaintext })
    }

    /// Where to open the WebSocket (with [`WEBSOCKET_PROTOCOL`]).
    pub fn connect_url(&self, advert: &Advert) -> String {
        let tunnel_id: [u8; 16] = derive(&self.secret, &[], Purpose::TunnelId);
        let mut url = String::from("wss://");
        url.push_str(&tunnel_domain(advert.domain()).expect("checked in match_advert"));
        url.push_str("/cable/connect/");
        hex_upper(&mut url, &advert.routing_id());
        url.push('/');
        hex_upper(&mut url, &tunnel_id);
        url
    }

    /// Starts the Noise handshake once the tunnel is open. `ephemeral_seed` is fresh randomness.
    pub fn start_handshake(&self, advert: &Advert, ephemeral_seed: &[u8; 32]) -> Result<(Initiator, Vec<u8>)> {
        let psk: [u8; 32] = derive(&self.secret, &advert.plaintext, Purpose::Psk);
        let eph = SecretKey::from_slice(ephemeral_seed).map_err(|_| Error::Malformed)?;
        Ok(Initiator::start(&psk, self.identity.clone(), eph))
    }
}

/// A decrypted advert: a reserved zero byte, a 10-byte nonce, the 3-byte routing ID the
/// tunnel server gave the phone, and the tunnel server's 16-bit number (little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Advert { pub plaintext: [u8; 16] }

impl Advert {
    pub fn nonce(&self) -> [u8; 10] { self.plaintext[1..11].try_into().unwrap() }
    pub fn routing_id(&self) -> [u8; 3] { self.plaintext[11..14].try_into().unwrap() }
    pub fn domain(&self) -> u16 { u16::from_le_bytes([self.plaintext[14], self.plaintext[15]]) }
}

fn hex_upper(out: &mut String, bytes: &[u8]) {
    const H: &[u8; 16] = b"0123456789ABCDEF";
    for b in bytes {
        out.push(H[(b >> 4) as usize] as char);
        out.push(H[(b & 15) as usize] as char);
    }
}

/// The tunnel server for a domain number: below 256 from the assigned list, otherwise a
/// name hashed from the number.
pub fn tunnel_domain(n: u16) -> Option<String> {
    if n < 256 { return ASSIGNED_DOMAINS.get(n as usize).map(|s| String::from(*s)) }
    let mut input = [0u8; 31];
    input[..28].copy_from_slice(b"caBLEv2 tunnel server domain");
    input[28..30].copy_from_slice(&n.to_le_bytes());
    let digest = Sha256::digest(input);
    let mut v = u64::from_le_bytes(digest[..8].try_into().unwrap());
    let tld = ["com", "org", "net", "info"][(v & 3) as usize];
    v >>= 2;
    let mut s = String::from("cable.");
    const B32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    while v != 0 {
        s.push(B32[(v & 31) as usize] as char);
        v >>= 5;
    }
    s.push('.');
    s.push_str(tld);
    Some(s)
}

fn open_advert(advert: &[u8; 20], key: &[u8; 64]) -> Result<[u8; 16]> {
    let mac = hmac_sha256(&key[32..], &[&advert[..16]]);
    // Constant-time compare of the 4-byte tag.
    if mac[..4].iter().zip(&advert[16..]).fold(0u8, |a, (x, y)| a | (x ^ y)) != 0 { return Err(Error::NotOurs) }
    let mut block = GenericArray::clone_from_slice(&advert[..16]);
    Aes256::new_from_slice(&key[..32]).unwrap().decrypt_block(&mut block);
    let plaintext: [u8; 16] = block.into();
    let domain = u16::from_le_bytes([plaintext[14], plaintext[15]]);
    if plaintext[0] != 0 || (domain < 256 && domain as usize >= ASSIGNED_DOMAINS.len()) { return Err(Error::Malformed) }
    Ok(plaintext)
}

/// The phone's side of the advert (software phone and tests).
pub fn seal_advert(plaintext: &[u8; 16], qr_secret: &[u8; 16]) -> [u8; 20] {
    let key: [u8; 64] = derive(qr_secret, &[], Purpose::EidKey);
    let mut block = GenericArray::clone_from_slice(plaintext);
    Aes256::new_from_slice(&key[..32]).unwrap().encrypt_block(&mut block);
    let mut out = [0u8; 20];
    out[..16].copy_from_slice(&block);
    let tag = hmac_sha256(&key[32..], &[&out[..16]]);
    out[16..].copy_from_slice(&tag[..4]);
    out
}

/// What a scanned `FIDO:/` code says (the phone's side; also used to check our own codes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedQr { pub identity: [u8; 65], pub secret: [u8; 16], pub known_domains: u64, pub created: Option<u64>, pub request: Request }

pub fn parse_qr(url: &str) -> Result<ScannedQr> {
    let rest = url.get(..6).filter(|p| p.eq_ignore_ascii_case("FIDO:/")).map(|_| &url[6..]).ok_or(Error::Malformed)?;
    let map = Value::decode(&digits::decode(rest).ok_or(Error::Malformed)?)?;
    let point = map.get(0).and_then(Value::as_bytes).ok_or(Error::Malformed)?;
    let identity = crate::noise::parse_point(point)?;
    use p256::elliptic_curve::sec1::ToEncodedPoint;
    let identity: [u8; 65] = identity.to_encoded_point(false).as_bytes().try_into().unwrap();
    let secret = map.get(1).and_then(Value::as_bytes).and_then(|b| <[u8; 16]>::try_from(b).ok()).ok_or(Error::Malformed)?;
    let known_domains = map.get(2).and_then(Value::as_int).unwrap_or(0).max(0) as u64;
    let created = map.get(3).and_then(Value::as_int).map(|t| t.max(0) as u64);
    let request = match map.get(5).and_then(Value::as_text) { Some("mc") => Request::MakeCredential, _ => Request::GetAssertion };
    Ok(ScannedQr { identity, secret, known_domains, created, request })
}

/// The phone's first message after the handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostHandshake {
    /// The phone's CTAP2 `authenticatorGetInfo` response (CBOR, no status byte).
    pub get_info: Vec<u8>,
    /// Whether the phone offered to stay linked (ignored: SexOS asks for a QR each time).
    pub offered_link: bool,
}

impl PostHandshake {
    pub fn parse(plaintext: &[u8]) -> Result<PostHandshake> {
        // Revision 1 sends plain CBOR; revision 0 padded it (u16 or u8 padding length last).
        let map = Value::decode(plaintext).or_else(|_| unpad16(plaintext)).or_else(|_| unpad8(plaintext))?;
        if map.as_map().is_none() { return Err(Error::Malformed) }
        let ctap = match map.get(3) {
            None => true,
            Some(f) => f.as_array().ok_or(Error::Malformed)?.iter().any(|v| v.as_text() == Some("ctap")),
        };
        if !ctap { return Err(Error::Rejected) }
        let get_info = map.get(1).and_then(Value::as_bytes).ok_or(Error::Malformed)?.to_vec();
        Ok(PostHandshake { get_info, offered_link: map.get(2).is_some() })
    }

    pub fn encode(&self) -> Vec<u8> {
        Value::Map(alloc::vec![
            (Value::Uint(1), Value::bytes(&self.get_info)),
            (Value::Uint(3), Value::Array(alloc::vec![Value::text("ctap")])),
        ]).encode()
    }
}

fn unpad16(b: &[u8]) -> Result<Value> {
    if b.len() < 2 { return Err(Error::Malformed) }
    let pad = u16::from_le_bytes([b[b.len() - 2], b[b.len() - 1]]) as usize;
    if pad + 2 > b.len() { return Err(Error::Malformed) }
    Value::decode(&b[..b.len() - pad - 2])
}

fn unpad8(b: &[u8]) -> Result<Value> {
    let pad = *b.last().ok_or(Error::Malformed)? as usize;
    if pad + 1 > b.len() { return Err(Error::Malformed) }
    Value::decode(&b[..b.len() - pad - 1])
}

/// The type byte in front of every frame after the post-handshake message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame { Shutdown = 0, Ctap = 1, Update = 2, Json = 3 }

/// A CTAP command frame: the type byte, the CTAP command byte, its CBOR.
pub fn ctap_frame(command: u8, cbor: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(2 + cbor.len());
    f.push(Frame::Ctap as u8);
    f.push(command);
    f.extend_from_slice(cbor);
    f
}

/// The shutdown frame the computer sends when it is done.
pub fn shutdown_frame() -> Vec<u8> { alloc::vec![Frame::Shutdown as u8] }

/// Splits a phone frame into its type and body; `Update` frames are for the caller to skip.
pub fn split_frame(plaintext: &[u8]) -> Result<(Frame, &[u8])> {
    let (&t, body) = plaintext.split_first().ok_or(Error::Malformed)?;
    let t = match t { 1 => Frame::Ctap, 2 => Frame::Update, 3 => Frame::Json, _ => return Err(Error::Malformed) };
    Ok((t, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tunnel_domains_match_chromium() {
        assert_eq!(tunnel_domain(0).unwrap(), "cable.ua5v.com");
        assert_eq!(tunnel_domain(1).unwrap(), "cable.auth.com");
        assert_eq!(tunnel_domain(2), None);
        assert_eq!(tunnel_domain(266).unwrap(), "cable.wufkweyy3uaxb.com");
    }

    #[test]
    fn qr_round_trips_and_adverts_only_match_their_code() {
        let offer = QrOffer::new(&[5u8; 32], [9u8; 16], 1_800_000_000, Request::GetAssertion).unwrap();
        let url = offer.url();
        assert!(url.starts_with("FIDO:/") && url[6..].bytes().all(|c| c.is_ascii_digit()));
        let scanned = parse_qr(&url).unwrap();
        assert_eq!(scanned.secret, [9u8; 16]);
        assert_eq!(scanned.identity, offer.identity_point());
        assert_eq!(scanned.request, Request::GetAssertion);
        assert_eq!(scanned.created, Some(1_800_000_000));

        let mut plain = [0u8; 16];
        plain[1..11].copy_from_slice(&[3; 10]);
        plain[11..14].copy_from_slice(&[0xAB, 0xCD, 0xEF]);
        let advert = seal_advert(&plain, &scanned.secret);
        let got = offer.match_advert(&advert, 1_800_000_010).unwrap();
        assert_eq!(got.routing_id(), [0xAB, 0xCD, 0xEF]);
        assert!(offer.connect_url(&got).starts_with("wss://cable.ua5v.com/cable/connect/ABCDEF/"));

        let other = QrOffer::new(&[6u8; 32], [8u8; 16], 1_800_000_000, Request::GetAssertion).unwrap();
        assert_eq!(other.match_advert(&advert, 1_800_000_010), Err(Error::NotOurs));
        assert_eq!(offer.match_advert(&advert, 1_800_000_000 + OFFER_LIFETIME + 1), Err(Error::Expired));
        let mut bad = advert;
        bad[0] ^= 1;
        assert_eq!(offer.match_advert(&bad, 1_800_000_010), Err(Error::NotOurs));
        plain[15] = 0; plain[14] = 7; // unassigned short domain
        assert!(offer.match_advert(&seal_advert(&plain, &scanned.secret), 1_800_000_010).is_err());
    }

    #[test]
    fn post_handshake_accepts_both_paddings() {
        let ph = PostHandshake { get_info: alloc::vec![0xA0], offered_link: false };
        let plain = ph.encode();
        assert_eq!(PostHandshake::parse(&plain).unwrap(), ph);
        let mut p16 = plain.clone();
        p16.extend_from_slice(&[0, 0, 0, 3, 0]);
        assert_eq!(PostHandshake::parse(&p16).unwrap(), ph);
        let mut p8 = plain.clone();
        p8.extend_from_slice(&[0, 0, 2]);
        assert_eq!(PostHandshake::parse(&p8).unwrap(), ph);
    }
}
