// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Whole Wink flows against the software phone: add a phone to an account, then sign in
//! with it, the way the lock screen will drive them.

use leeloo_wink::ctap::{self, Assertion, Attestation, GetAssertion, Info, MakeCredential};
use leeloo_wink::hybrid::{self, PostHandshake, QrOffer, Request};
use leeloo_wink::noise::Crypter;
use leeloo_wink::phone::Phone;
use leeloo_wink::webauthn::{self, Passkey};
use leeloo_wink::{qr, Error};

const RP: &str = "passport.xirtus.com";
const ORIGIN: &str = "https://passport.xirtus.com";
const NOW: u64 = 1_795_900_000;

/// The computer's side up to a ready tunnel: QR, advert, handshake, post-handshake.
fn connect(phone: &mut Phone, request: Request, seed: u8) -> (Crypter, Info) {
    let offer = QrOffer::new(&[seed; 32], [seed ^ 0x5A; 16], NOW, request).unwrap();
    let url = offer.url();
    // The lock screen can draw it (the logo needs at least Quartile).
    let code = qr::fido_code(&url).unwrap();
    assert!(code.ecc >= qr::Ecc::Quartile && code.version <= 10, "version {}", code.version);

    let (scanned, advert, advert_plain) = phone.scan(&url, [1, 2, 3]).unwrap();
    let matched = offer.match_advert(&advert, NOW + 5).unwrap();
    assert!(offer.connect_url(&matched).starts_with("wss://cable.ua5v.com/cable/connect/010203/"));

    let (initiator, first) = offer.start_handshake(&matched, &[seed.wrapping_add(1); 32]).unwrap();
    let (response, post) = phone.handshake(scanned, &advert_plain, &first).unwrap();
    let mut session = initiator.finish(&response).unwrap();
    let ph = PostHandshake::parse(&session.crypter.decrypt(&post).unwrap()).unwrap();
    (session.crypter, Info::parse(&ph.get_info).unwrap())
}

fn transact(c: &mut Crypter, phone: &mut Phone, command: u8, cbor: &[u8]) -> Vec<u8> {
    let frame = c.encrypt(&hybrid::ctap_frame(command, cbor)).unwrap();
    let reply = phone.on_frame(&frame).unwrap().unwrap();
    let plain = c.decrypt(&reply).unwrap();
    let (kind, body) = hybrid::split_frame(&plain).unwrap();
    assert_eq!(kind, hybrid::Frame::Ctap);
    body.to_vec()
}

fn add_phone(phone: &mut Phone) -> Passkey {
    let (mut c, info) = connect(phone, Request::MakeCredential, 7);
    assert!(info.prf);
    let cdh = webauthn::client_data_hash(&webauthn::client_data_json("webauthn.create", &[0xC0; 32], ORIGIN));
    let mc = MakeCredential { client_data_hash: cdh, rp_id: RP, rp_name: "Leeloo Multipass", user_id: &[0xA1; 16], user_name: "andreas", display_name: "Andreas", exclude: &[] };
    let reply = transact(&mut c, phone, ctap::MAKE_CREDENTIAL, &mc.encode());
    webauthn::parse_attestation(&Attestation::parse(&reply).unwrap(), RP).unwrap()
}

fn sign_in(phone: &mut Phone, saved: &[Passkey], challenge: [u8; 32], seed: u8) -> Result<(usize, webauthn::SignIn), Error> {
    let (mut c, _) = connect(phone, Request::GetAssertion, seed);
    let cdh = webauthn::client_data_hash(&webauthn::client_data_json("webauthn.get", &challenge, ORIGIN));
    let ids: Vec<&[u8]> = saved.iter().map(|p| p.credential_id.as_slice()).collect();
    let ga = GetAssertion { rp_id: RP, client_data_hash: cdh, allow: &ids, prf_salt: Some(ctap::prf_salt(b"sexos home key slot")) };
    let reply = transact(&mut c, phone, ctap::GET_ASSERTION, &ga.encode());
    let a = Assertion::parse(&reply, &ids)?;
    webauthn::verify_assertion(saved, RP, &cdh, &a)
}

#[test]
fn add_a_phone_then_sign_in_with_it() {
    let mut phone = Phone::new([1; 32]);
    let key = add_phone(&mut phone);
    assert!(key.prf && key.backed_up);

    let (idx, first) = sign_in(&mut phone, core::slice::from_ref(&key), [0x11; 32], 20).unwrap();
    assert_eq!(idx, 0);
    let (_, second) = sign_in(&mut phone, core::slice::from_ref(&key), [0x22; 32], 30).unwrap();
    // The PRF value is the same every time: it can wrap the encrypted home's key.
    assert!(first.prf.is_some());
    assert_eq!(first.prf, second.prf);
}

#[test]
fn a_phone_that_declines_or_was_never_added_cannot_sign_in() {
    let mut phone = Phone::new([2; 32]);
    let key = add_phone(&mut phone);
    phone.approve = false;
    assert_eq!(sign_in(&mut phone, core::slice::from_ref(&key), [0x33; 32], 40).unwrap_err(), Error::Ctap(0x27));

    let mut stranger = Phone::new([3; 32]);
    let _ = add_phone(&mut stranger);
    assert!(sign_in(&mut stranger, core::slice::from_ref(&key), [0x44; 32], 50).is_err());
}

#[test]
fn a_signature_over_another_challenge_is_refused() {
    let mut phone = Phone::new([4; 32]);
    let key = add_phone(&mut phone);
    let (mut c, _) = connect(&mut phone, Request::GetAssertion, 60);
    let ids = [key.credential_id.as_slice()];
    let cdh = webauthn::client_data_hash(&webauthn::client_data_json("webauthn.get", &[0x55; 32], ORIGIN));
    let ga = GetAssertion { rp_id: RP, client_data_hash: cdh, allow: &ids, prf_salt: None };
    let a = Assertion::parse(&transact(&mut c, &mut phone, ctap::GET_ASSERTION, &ga.encode()), &ids).unwrap();
    let other = webauthn::client_data_hash(&webauthn::client_data_json("webauthn.get", &[0x56; 32], ORIGIN));
    assert_eq!(webauthn::verify_assertion(core::slice::from_ref(&key), RP, &other, &a), Err(Error::Crypto));
    // Same assertion for another site name is refused before the signature is even tried.
    assert_eq!(webauthn::verify_assertion(core::slice::from_ref(&key), "evil.example", &cdh, &a), Err(Error::Rejected));
    assert!(webauthn::verify_assertion(core::slice::from_ref(&key), RP, &cdh, &a).is_ok());
}

#[test]
fn counters_must_move_forward_when_kept() {
    let mut phone = Phone::new([5; 32]);
    phone.counts = true;
    let mut key = add_phone(&mut phone);
    let (_, s) = sign_in(&mut phone, core::slice::from_ref(&key), [0x66; 32], 70).unwrap();
    assert!(s.sign_count > key.sign_count);
    key.sign_count = s.sign_count + 10; // as if a clone had already been used
    assert_eq!(sign_in(&mut phone, core::slice::from_ref(&key), [0x77; 32], 80).unwrap_err(), Error::Rejected);
}

#[test]
fn the_phone_rejects_a_handshake_meant_for_another_code() {
    let mut phone = Phone::new([6; 32]);
    let a = QrOffer::new(&[8; 32], [1; 16], NOW, Request::GetAssertion).unwrap();
    let b = QrOffer::new(&[9; 32], [2; 16], NOW, Request::GetAssertion).unwrap();
    let (scanned, advert, plain) = phone.scan(&a.url(), [9, 9, 9]).unwrap();
    assert_eq!(b.match_advert(&advert, NOW).unwrap_err(), Error::NotOurs);
    let matched = a.match_advert(&advert, NOW).unwrap();
    // A relay that substitutes its own computer's key cannot complete the handshake.
    let (_, first) = b.start_handshake(&matched, &[3; 32]).unwrap();
    assert!(phone.handshake(scanned, &plain, &first).is_err());
}
