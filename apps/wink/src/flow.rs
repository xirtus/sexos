// SPDX-License-Identifier: GPL-3.0-only
//! One phone sign-in over an open tunnel, from the Noise handshake to the goodbye. No
//! sockets, clock or Shell here: the tunnel is a [`Tunnel`], so the host tests run it
//! against the software phone (`leeloo_wink::phone`).

use leeloo_wink::ctap::{self, GetAssertion, Info};
use leeloo_wink::hybrid::{self, Advert, Frame, PostHandshake, QrOffer};
use leeloo_wink::noise::Crypter;
use sex_std::sex_pdx::wink_lock::{phase, why};

/// Why a sign-in stopped, as the sheet says it (`sex_pdx::wink_lock::why`), or that the
/// person closed the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fail {
    Why(u8),
    /// The Shell ended the helper (only the SexOS tunnel says this).
    #[cfg_attr(not(target_os = "hermit"), allow(dead_code))]
    Cancelled,
}

/// Whole binary WebSocket messages each way.
pub trait Tunnel {
    fn send(&mut self, message: &[u8]) -> Result<(), Fail>;
    /// The next message; Ok(None) when none came in about `wait_ms`.
    fn recv(&mut self, wait_ms: u64) -> Result<Option<Vec<u8>>, Fail>;
    /// Milliseconds since some fixed point (for the step limit).
    fn now_ms(&self) -> u64;
}

/// How long the phone may take for each step.
pub const STEP_MS: u64 = 90_000;
/// The person may take longer to find their phone and approve.
pub const APPROVE_MS: u64 = 120_000;

fn next(t: &mut impl Tunnel, limit: u64) -> Result<Vec<u8>, Fail> {
    let since = t.now_ms();
    loop {
        if let Some(m) = t.recv(250)? { return Ok(m) }
        if t.now_ms().saturating_sub(since) > limit { return Err(Fail::Why(why::SLOW)) }
    }
}

/// What a CTAP error from the phone means to the person.
pub fn ctap_why(status: u8) -> u8 {
    match status {
        0x27 | 0x2D | 0x30 => why::DECLINED, // OPERATION_DENIED, KEEPALIVE_CANCEL, ACTION_TIMEOUT... as "cancelled"
        0x2E => why::NO_PASSKEY,             // NO_CREDENTIALS
        0x2F => why::SLOW,                   // USER_ACTION_TIMEOUT
        _ => why::BROKEN,
    }
}

/// The phone's getAssertion answer over `hash` (the client data hash Files made), CTAP
/// status byte first, ready for Files. `phase` hears each step. Says goodbye before it
/// returns, as a browser does: the phone hangs up after that (hanging up first makes it
/// report a failure).
pub fn sign_in(offer: &QrOffer, advert: &Advert, t: &mut impl Tunnel, hash: [u8; 32], ephemeral: [u8; 32], mut step: impl FnMut(u8)) -> Result<Vec<u8>, Fail> {
    let broken = Fail::Why(why::BROKEN);
    let (initiator, first) = offer.start_handshake(advert, &ephemeral).map_err(|_| broken)?;
    t.send(&first)?;
    let session = loop {
        let m = next(t, STEP_MS)?;
        // Some tunnels send one byte when the phone is there.
        if m.len() == 1 { continue }
        break initiator.finish(&m).map_err(|_| broken)?;
    };
    let mut c: Crypter = session.crypter;
    let hello = c.decrypt(&next(t, STEP_MS)?).map_err(|_| broken)?;
    let hello = PostHandshake::parse(&hello).map_err(|_| broken)?;
    let info = Info::parse(&hello.get_info).unwrap_or_default();
    sex_std::sex_pdx::serial_record!("[wink.channel] prf={}", info.prf as u8);
    // No allow list: the phone offers its passkeys for Passport, and Files checks the one
    // used belongs to this account. PRF (the encrypted home's key) is a later step.
    let ga = GetAssertion { rp_id: RP_ID, client_data_hash: hash, allow: &[], prf_salt: None };
    t.send(&c.encrypt(&hybrid::ctap_frame(ctap::GET_ASSERTION, &ga.encode())).map_err(|_| broken)?)?;
    step(phase::APPROVE);
    let answer = loop {
        let plain = c.decrypt(&next(t, APPROVE_MS)?).map_err(|_| broken)?;
        let (kind, body) = hybrid::split_frame(&plain).map_err(|_| broken)?;
        match kind {
            Frame::Ctap => break body.to_vec(),
            Frame::Shutdown => return Err(Fail::Why(why::PHONE_LEFT)),
            // Updates (a linking offer, JSON) are not needed here.
            _ => continue,
        }
    };
    // Goodbye, whatever the answer: the phone then closes the tunnel itself.
    if let Ok(bye) = c.encrypt(&hybrid::shutdown_frame()) { let _ = t.send(&bye); }
    match answer.first() {
        Some(0) => Ok(answer),
        Some(&s) => Err(Fail::Why(ctap_why(s))),
        None => Err(broken),
    }
}

/// Where Wink passkeys belong (`sex_config::account::RP_ID`).
pub const RP_ID: &str = sex_std::sex_pdx::config::schema::account::RP_ID;

#[cfg(test)]
mod tests {
    use super::*;
    use leeloo_wink::hybrid::Request;
    use leeloo_wink::phone::Phone;
    use leeloo_wink::{ctap::{Assertion, Attestation, MakeCredential}, webauthn};
    use std::collections::VecDeque;

    /// The tunnel with the software phone on the far end.
    struct Far { phone: Phone, scanned: Option<(hybrid::ScannedQr, [u8; 16])>, inbox: VecDeque<Vec<u8>>, said_bye: bool, clock: u64, silent: bool }
    impl Tunnel for Far {
        fn send(&mut self, m: &[u8]) -> Result<(), Fail> {
            if let Some((qr, plain)) = self.scanned.take() {
                let (resp, post) = self.phone.handshake(qr, &plain, m).unwrap();
                self.inbox.push_back(vec![1]);
                self.inbox.push_back(resp);
                self.inbox.push_back(post);
            } else {
                match self.phone.on_frame(m).unwrap() {
                    Some(r) => self.inbox.push_back(r),
                    None => self.said_bye = true,
                }
            }
            Ok(())
        }
        fn recv(&mut self, wait: u64) -> Result<Option<Vec<u8>>, Fail> {
            self.clock += wait;
            if self.silent { return Ok(None) }
            Ok(self.inbox.pop_front())
        }
        fn now_ms(&self) -> u64 { self.clock }
    }

    fn scan(phone: Phone, seed: u8) -> (QrOffer, Advert, Far) {
        let offer = QrOffer::new(&[seed; 32], [seed ^ 0x5A; 16], 1_795_900_000, Request::GetAssertion).unwrap();
        let mut phone = phone;
        let (scanned, advert, plain) = phone.scan(&offer.url(), [7, 8, 9]).unwrap();
        let matched = offer.match_advert(&advert, 1_795_900_010).unwrap();
        (offer, matched, Far { phone, scanned: Some((scanned, plain)), inbox: VecDeque::new(), said_bye: false, clock: 0, silent: false })
    }

    /// A phone with a passkey for Passport, and that passkey as Files keeps it.
    fn added_phone() -> (Phone, webauthn::Passkey) {
        let mut phone = Phone::new([3; 32]);
        let mc = MakeCredential { client_data_hash: [1; 32], rp_id: RP_ID, rp_name: "Leeloo Multipass", user_id: &[7; 16], user_name: "andreas", display_name: "Andreas", exclude: &[] };
        // Straight to the phone (the add flow is Tatami's, proven already).
        let offer = QrOffer::new(&[2; 32], [9; 16], 1_795_900_000, Request::MakeCredential).unwrap();
        let (scanned, adv, plain) = phone.scan(&offer.url(), [1, 2, 3]).unwrap();
        let m = offer.match_advert(&adv, 1_795_900_001).unwrap();
        let (init, first) = offer.start_handshake(&m, &[4; 32]).unwrap();
        let (resp, post) = phone.handshake(scanned, &plain, &first).unwrap();
        let mut c = init.finish(&resp).unwrap().crypter;
        let _ = c.decrypt(&post).unwrap();
        let reply = phone.on_frame(&c.encrypt(&hybrid::ctap_frame(ctap::MAKE_CREDENTIAL, &mc.encode())).unwrap()).unwrap().unwrap();
        let plain = c.decrypt(&reply).unwrap();
        let att = Attestation::parse(hybrid::split_frame(&plain).unwrap().1).unwrap();
        (phone, webauthn::parse_attestation(&att, RP_ID).unwrap())
    }

    #[test]
    fn the_phone_signs_the_challenge_and_hears_goodbye() {
        let (phone, passkey) = added_phone();
        let (offer, advert, mut far) = scan(phone, 5);
        let hash = webauthn::client_data_hash(&webauthn::client_data_json("webauthn.get", &[6; 32], "https://passport.xirtus.com"));
        let mut steps = Vec::new();
        let answer = sign_in(&offer, &advert, &mut far, hash, [8; 32], |p| steps.push(p)).unwrap();
        assert_eq!(steps, vec![phase::APPROVE]);
        assert!(far.said_bye, "the goodbye frame went before hanging up");
        // What Files does with it (sex_config::account SIGN_IN).
        let a = Assertion::parse(&answer, &[passkey.credential_id.as_slice()]).unwrap();
        assert!(webauthn::verify_assertion(&[passkey.clone()], RP_ID, &hash, &a).is_ok());
        let other = webauthn::client_data_hash("another challenge");
        assert!(webauthn::verify_assertion(&[passkey], RP_ID, &other, &a).is_err());
    }

    #[test]
    fn a_no_on_the_phone_and_a_phone_without_a_passkey_say_so() {
        let (mut phone, _) = added_phone();
        phone.approve = false;
        let (offer, advert, mut far) = scan(phone, 6);
        assert_eq!(sign_in(&offer, &advert, &mut far, [1; 32], [2; 32], |_| {}), Err(Fail::Why(why::DECLINED)));
        assert!(far.said_bye);
        let (offer, advert, mut far) = scan(Phone::new([9; 32]), 7);
        assert_eq!(sign_in(&offer, &advert, &mut far, [1; 32], [2; 32], |_| {}), Err(Fail::Why(why::NO_PASSKEY)));
    }

    /// Display paints the code from `sex_pdx::wink_lock` (it has no heap for this crate):
    /// it must look exactly as `leeloo_wink::qr_art` draws it everywhere else.
    #[test]
    fn the_lock_card_paints_the_code_as_qr_art_does() {
        use leeloo_wink::qr_art;
        use sex_std::sex_pdx::wink_lock as wl;
        assert_eq!((wl::QR_INK, wl::QR_PAPER, wl::GOLD, wl::NAVY, wl::QUIET), (qr_art::INK, qr_art::PAPER, qr_art::GOLD, qr_art::NAVY, qr_art::QUIET));
        assert!(wl::kufic_band(37).eq(qr_art::kufic_band(37)));
        let offer = QrOffer::new(&[1; 32], [2; 16], 1_795_900_000, Request::GetAssertion).unwrap();
        let url = offer.url();
        assert!(url.len() <= wl::URL_MAX);
        let code = leeloo_wink::qr::fido_code(&url).unwrap();
        let mut packed = [0u8; wl::MODULES_MAX];
        let n = wl::pack_modules(code.size, |x, y| code.get(x, y), &mut packed);
        assert!(n > 0);
        let m = wl::Modules(&packed[..n]);
        for px in [code.size + 8, 177, 324] {
            qr_art::paint(&code, px, false, |x, y, p| assert_eq!(wl::panel_ink(m, px, x, y), p.ink, "px={px} at {x},{y}"));
        }
    }

    #[test]
    fn a_silent_phone_times_out() {
        let (phone, _) = added_phone();
        let (offer, advert, mut far) = scan(phone, 8);
        far.silent = true;
        assert_eq!(sign_in(&offer, &advert, &mut far, [1; 32], [2; 32], |_| {}), Err(Fail::Why(why::SLOW)));
    }
}
