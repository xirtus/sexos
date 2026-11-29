// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! A software phone: the far side of a Wink sign-in, built from the same pieces, for tests
//! and the QEMU gate (where no real phone or radio exists). It keeps ES256 passkeys and
//! answers makeCredential and getAssertion with PRF. Not for real use: its keys are in
//! ordinary memory and its randomness is derived from a seed.

use alloc::vec;
use alloc::vec::Vec;
use p256::ecdsa::signature::Signer;
use p256::SecretKey;
use sha2::{Digest, Sha256};

use crate::cbor::Value;
use crate::ctap::{self, Assertion, Attestation};
use crate::hybrid::{self, PostHandshake, ScannedQr};
use crate::kdf::hmac_sha256;
use crate::noise::{self, Crypter};
use crate::webauthn::{AuthData, PublicKey, FLAG_AT, FLAG_BE, FLAG_BS, FLAG_UP, FLAG_UV};
use crate::{Error, Result};

struct Credential { id: Vec<u8>, rp_id_hash: [u8; 32], key: SecretKey, cred_random: [u8; 32], user_id: Vec<u8> }

pub struct Phone {
    seed: [u8; 32],
    counter: u64,
    creds: Vec<Credential>,
    /// Whether the person approves (Face ID passes) when asked.
    pub approve: bool,
    /// Report a signature counter (most synced passkeys send 0).
    pub counts: bool,
    sign_count: u32,
    session: Option<(ScannedQr, Crypter)>,
}

impl Phone {
    pub fn new(seed: [u8; 32]) -> Phone {
        Phone { seed, counter: 0, creds: Vec::new(), approve: true, counts: false, sign_count: 0, session: None }
    }

    fn random(&mut self) -> [u8; 32] {
        self.counter += 1;
        let mut h = Sha256::new();
        h.update(self.seed);
        h.update(self.counter.to_le_bytes());
        h.finalize().into()
    }

    fn key(&mut self) -> SecretKey {
        loop {
            if let Ok(k) = SecretKey::from_slice(&self.random()) { return k }
        }
    }

    /// The camera reads the code; the phone connects to the tunnel (routing ID `routing`)
    /// and broadcasts its advert. Returns the 20 advert bytes.
    pub fn scan(&mut self, url: &str, routing: [u8; 3]) -> Result<(ScannedQr, [u8; 20], [u8; 16])> {
        let qr = hybrid::parse_qr(url)?;
        let mut plain = [0u8; 16];
        plain[1..11].copy_from_slice(&self.random()[..10]);
        plain[11..14].copy_from_slice(&routing);
        // Domain 0 (the first assigned tunnel server); bytes 14..16 stay zero.
        Ok((qr.clone(), hybrid::seal_advert(&plain, &qr.secret), plain))
    }

    /// Answers the computer's handshake message; returns the response and the encrypted
    /// post-handshake message, the two frames the phone sends next.
    pub fn handshake(&mut self, qr: ScannedQr, advert_plain: &[u8; 16], msg: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
        let psk: [u8; 32] = crate::kdf::derive(&qr.secret, advert_plain, crate::kdf::Purpose::Psk);
        let eph = self.key();
        let (mut session, response) = noise::respond(&psk, &qr.identity, eph, msg)?;
        let info = Value::Map(vec![
            (Value::Uint(1), Value::Array(vec![Value::text("FIDO_2_0"), Value::text("FIDO_2_1")])),
            (Value::Uint(2), Value::Array(vec![Value::text("prf")])),
            (Value::Uint(3), Value::bytes(&[0x5E; 16])),
        ]).encode();
        let post = session.crypter.encrypt(&PostHandshake { get_info: info, offered_link: false }.encode())?;
        self.session = Some((qr, session.crypter));
        Ok((response, post))
    }

    /// Handles one encrypted frame from the computer; returns the encrypted reply, if any.
    pub fn on_frame(&mut self, frame: &[u8]) -> Result<Option<Vec<u8>>> {
        let (_, crypter) = self.session.as_mut().ok_or(Error::Malformed)?;
        let plain = crypter.decrypt(frame)?;
        match plain.split_first() {
            Some((0, _)) => { self.session = None; Ok(None) }
            Some((1, cmd)) => {
                let reply = self.ctap(cmd);
                let mut framed = vec![1u8];
                framed.extend_from_slice(&reply);
                let (_, crypter) = self.session.as_mut().unwrap();
                Ok(Some(crypter.encrypt(&framed)?))
            }
            _ => Err(Error::Malformed),
        }
    }

    fn ctap(&mut self, cmd: &[u8]) -> Vec<u8> {
        let r = match cmd.split_first() {
            Some((&ctap::MAKE_CREDENTIAL, body)) => self.make_credential(body),
            Some((&ctap::GET_ASSERTION, body)) => self.get_assertion(body),
            _ => Err(0x01), // CTAP1_ERR_INVALID_COMMAND
        };
        r.unwrap_or_else(|code| vec![code])
    }

    fn make_credential(&mut self, body: &[u8]) -> core::result::Result<Vec<u8>, u8> {
        let m = Value::decode(body).map_err(|_| 0x12u8)?;
        let cdh = m.get(1).and_then(Value::as_bytes).ok_or(0x14u8)?;
        let rp_id = m.get(2).and_then(|r| r.get_text("id")).and_then(Value::as_text).ok_or(0x14u8)?;
        let user_id = m.get(3).and_then(|u| u.get_text("id")).and_then(Value::as_bytes).ok_or(0x14u8)?.to_vec();
        let es256 = m.get(4).and_then(Value::as_array).is_some_and(|a| a.iter().any(|p| p.get_text("alg").and_then(Value::as_int) == Some(ctap::ES256)));
        if !es256 { return Err(0x26) } // CTAP2_ERR_UNSUPPORTED_ALGORITHM
        if !self.approve { return Err(0x27) } // CTAP2_ERR_OPERATION_DENIED
        let rp_id_hash: [u8; 32] = Sha256::digest(rp_id.as_bytes()).into();
        if let Some(ex) = m.get(5).and_then(Value::as_array) {
            if ex.iter().any(|d| d.get_text("id").and_then(Value::as_bytes).is_some_and(|id| self.creds.iter().any(|c| c.id == id && c.rp_id_hash == rp_id_hash))) {
                return Err(0x19); // CTAP2_ERR_CREDENTIAL_EXCLUDED
            }
        }
        let key = self.key();
        let id = self.random()[..16].to_vec();
        let cred_random = self.random();
        let public = PublicKey::Es256(noise::public_point(&key));
        let auth_data = AuthData {
            rp_id_hash,
            flags: FLAG_UP | FLAG_UV | FLAG_BE | FLAG_BS | FLAG_AT,
            sign_count: self.next_count(),
            credential: Some((id.clone(), public)),
        }.encode();
        let _ = cdh; // "none" attestation: nothing is signed at creation
        self.creds.push(Credential { id, rp_id_hash, key, cred_random, user_id });
        Ok(Attestation { fmt: "none".into(), auth_data, prf_enabled: true }.encode_reply())
    }

    fn get_assertion(&mut self, body: &[u8]) -> core::result::Result<Vec<u8>, u8> {
        let m = Value::decode(body).map_err(|_| 0x12u8)?;
        let rp_id = m.get(1).and_then(Value::as_text).ok_or(0x14u8)?;
        let cdh = m.get(2).and_then(Value::as_bytes).ok_or(0x14u8)?.to_vec();
        let rp_id_hash: [u8; 32] = Sha256::digest(rp_id.as_bytes()).into();
        let allow: Vec<Vec<u8>> = m.get(3).and_then(Value::as_array).map(|a| {
            a.iter().filter_map(|d| d.get_text("id").and_then(Value::as_bytes).map(<[u8]>::to_vec)).collect()
        }).unwrap_or_default();
        let idx = self.creds.iter().position(|c| c.rp_id_hash == rp_id_hash && (allow.is_empty() || allow.contains(&c.id))).ok_or(0x2Eu8)?; // NO_CREDENTIALS
        if !self.approve { return Err(0x27) }
        let salt = m.get(4).and_then(|e| e.get_text("prf")).and_then(|p| p.get_text("eval")).and_then(|e| e.get_text("first")).and_then(Value::as_bytes).map(<[u8]>::to_vec);
        let count = self.next_count();
        let c = &self.creds[idx];
        let auth_data = AuthData { rp_id_hash, flags: FLAG_UP | FLAG_UV | FLAG_BE | FLAG_BS, sign_count: count, credential: None }.encode();
        let mut msg = auth_data.clone();
        msg.extend_from_slice(&cdh);
        let sig: p256::ecdsa::Signature = p256::ecdsa::SigningKey::from(&c.key).sign(&msg);
        Ok(Assertion {
            credential_id: c.id.clone(),
            auth_data,
            signature: sig.to_der().as_bytes().to_vec(),
            user_handle: Some(c.user_id.clone()),
            prf: salt.map(|s| hmac_sha256(&c.cred_random, &[&s])),
        }.encode_reply())
    }

    fn next_count(&mut self) -> u32 {
        if !self.counts { return 0 }
        self.sign_count += 1;
        self.sign_count
    }
}
