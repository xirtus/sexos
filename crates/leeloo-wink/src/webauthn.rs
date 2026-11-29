// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! WebAuthn checks: client data, authenticator data, COSE keys and the signature that
//! decides a sign-in. All of it is local: no server is asked.

use alloc::string::String;
use alloc::vec::Vec;
#[cfg(feature = "crypto")]
use p256::ecdsa::signature::Verifier;
use sha2::{Digest, Sha256};

use crate::cbor::Value;
#[cfg(feature = "crypto")]
use crate::ctap::Assertion;
use crate::ctap::{Attestation, EDDSA, ES256};
use crate::{Error, Result};

pub const FLAG_UP: u8 = 0x01;
pub const FLAG_UV: u8 = 0x04;
pub const FLAG_BE: u8 = 0x08;
pub const FLAG_BS: u8 = 0x10;
pub const FLAG_AT: u8 = 0x40;
pub const FLAG_ED: u8 = 0x80;

/// The client data JSON SexOS builds (it is the WebAuthn client here). `kind` is
/// `webauthn.get` or `webauthn.create`; `origin` is `https://` + the RP ID.
pub fn client_data_json(kind: &str, challenge: &[u8], origin: &str) -> String {
    let mut s = String::from("{\"type\":\"");
    s.push_str(kind);
    s.push_str("\",\"challenge\":\"");
    b64url(&mut s, challenge);
    s.push_str("\",\"origin\":\"");
    s.push_str(origin);
    s.push_str("\",\"crossOrigin\":false}");
    s
}

pub fn client_data_hash(json: &str) -> [u8; 32] { Sha256::digest(json.as_bytes()).into() }

fn b64url(out: &mut String, data: &[u8]) {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..c.len() + 1 { out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char) }
    }
}

/// A passkey's public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicKey {
    /// P-256, uncompressed point.
    Es256([u8; 65]),
    Ed25519([u8; 32]),
}

impl PublicKey {
    pub fn from_cose(v: &Value) -> Result<PublicKey> {
        let int = |k| v.get(k).and_then(Value::as_int);
        let bytes = |k| v.get(k).and_then(Value::as_bytes);
        match (int(1), int(3), int(-1)) {
            (Some(2), Some(ES256), Some(1)) => {
                let (x, y) = (bytes(-2).ok_or(Error::Malformed)?, bytes(-3).ok_or(Error::Malformed)?);
                if x.len() != 32 || y.len() != 32 { return Err(Error::Malformed) }
                let mut p = [4u8; 65];
                p[1..33].copy_from_slice(x);
                p[33..].copy_from_slice(y);
                // On the curve (checked again by every verify).
                #[cfg(feature = "crypto")]
                crate::noise::parse_point(&p)?;
                Ok(PublicKey::Es256(p))
            }
            (Some(1), Some(EDDSA), Some(6)) => {
                Ok(PublicKey::Ed25519(bytes(-2).and_then(|b| b.try_into().ok()).ok_or(Error::Malformed)?))
            }
            _ => Err(Error::Rejected),
        }
    }

    pub fn to_cose(&self) -> Value {
        match self {
            PublicKey::Es256(p) => Value::Map(alloc::vec![
                (Value::Uint(1), Value::Uint(2)),
                (Value::Uint(3), Value::int(ES256)),
                (Value::int(-1), Value::Uint(1)),
                (Value::int(-2), Value::bytes(&p[1..33])),
                (Value::int(-3), Value::bytes(&p[33..])),
            ]),
            PublicKey::Ed25519(k) => Value::Map(alloc::vec![
                (Value::Uint(1), Value::Uint(1)),
                (Value::Uint(3), Value::int(EDDSA)),
                (Value::int(-1), Value::Uint(6)),
                (Value::int(-2), Value::bytes(k)),
            ]),
        }
    }

    #[cfg(feature = "crypto")]
    pub fn verify(&self, message: &[u8], signature: &[u8]) -> Result<()> {
        match self {
            PublicKey::Es256(p) => {
                let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(p).map_err(|_| Error::Malformed)?;
                let sig = p256::ecdsa::Signature::from_der(signature).map_err(|_| Error::Crypto)?;
                key.verify(message, &sig).map_err(|_| Error::Crypto)
            }
            PublicKey::Ed25519(k) => {
                let sig = ed25519_compact::Signature::from_slice(signature).map_err(|_| Error::Crypto)?;
                ed25519_compact::PublicKey::new(*k).verify(message, &sig).map_err(|_| Error::Crypto)
            }
        }
    }
}

/// Parsed authenticator data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthData {
    pub rp_id_hash: [u8; 32],
    pub flags: u8,
    pub sign_count: u32,
    /// Present when the AT flag is set (a new passkey).
    pub credential: Option<(Vec<u8>, PublicKey)>,
}

impl AuthData {
    pub fn parse(b: &[u8]) -> Result<AuthData> {
        if b.len() < 37 { return Err(Error::Malformed) }
        let rp_id_hash = b[..32].try_into().unwrap();
        let flags = b[32];
        let sign_count = u32::from_be_bytes(b[33..37].try_into().unwrap());
        let mut rest = &b[37..];
        let mut credential = None;
        if flags & FLAG_AT != 0 {
            if rest.len() < 18 { return Err(Error::Malformed) }
            let id_len = u16::from_be_bytes([rest[16], rest[17]]) as usize;
            let id = rest.get(18..18 + id_len).ok_or(Error::Malformed)?.to_vec();
            if id.is_empty() || id.len() > 1023 { return Err(Error::Malformed) }
            let (cose, after) = Value::decode_prefix(&rest[18 + id_len..])?;
            credential = Some((id, PublicKey::from_cose(&cose)?));
            rest = after;
        }
        if flags & FLAG_ED != 0 {
            let (_, after) = Value::decode_prefix(rest)?;
            rest = after;
        }
        if !rest.is_empty() { return Err(Error::Malformed) }
        Ok(AuthData { rp_id_hash, flags, sign_count, credential })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(160);
        out.extend_from_slice(&self.rp_id_hash);
        out.push(self.flags);
        out.extend_from_slice(&self.sign_count.to_be_bytes());
        if let Some((id, key)) = &self.credential {
            out.extend_from_slice(&[0; 16]);
            out.extend_from_slice(&(id.len() as u16).to_be_bytes());
            out.extend_from_slice(id);
            key.to_cose().encode_into(&mut out);
        }
        out
    }
}

/// A passkey saved on a SexOS account (no secret: everything here may be read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passkey {
    pub credential_id: Vec<u8>,
    pub public_key: PublicKey,
    pub sign_count: u32,
    /// Synced passkeys (iCloud Keychain, Google Password Manager) report backup state.
    pub backed_up: bool,
    pub prf: bool,
}

fn check_rp_and_user(ad: &AuthData, rp_id: &str) -> Result<()> {
    let expected: [u8; 32] = Sha256::digest(rp_id.as_bytes()).into();
    if ad.rp_id_hash != expected { return Err(Error::Rejected) }
    // The person must be present AND verified on the phone (Face ID, fingerprint, PIN).
    if ad.flags & (FLAG_UP | FLAG_UV) != FLAG_UP | FLAG_UV { return Err(Error::Rejected) }
    Ok(())
}

/// Checks a new passkey from [`crate::ctap::MakeCredential`]. The attestation statement is
/// not checked: the channel already proves the phone is the one standing here, and SexOS
/// trusts any authenticator the person chooses.
pub fn parse_attestation(att: &Attestation, rp_id: &str) -> Result<Passkey> {
    let ad = AuthData::parse(&att.auth_data)?;
    check_rp_and_user(&ad, rp_id)?;
    let (credential_id, public_key) = ad.credential.ok_or(Error::Malformed)?;
    Ok(Passkey { credential_id, public_key, sign_count: ad.sign_count, backed_up: ad.flags & FLAG_BS != 0, prf: att.prf_enabled })
}

/// What a good sign-in gives back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIn {
    /// Save this as the passkey's new count.
    pub sign_count: u32,
    pub prf: Option<[u8; 32]>,
}

/// Decides a sign-in: the assertion must be for one of `saved`, for `rp_id`, with the person
/// verified on the phone, over exactly `client_data_hash` (which carries our challenge), and
/// the signature counter must move forward unless the passkey does not keep one.
#[cfg(feature = "crypto")]
pub fn verify_assertion(saved: &[Passkey], rp_id: &str, client_data_hash: &[u8; 32], a: &Assertion) -> Result<(usize, SignIn)> {
    let idx = saved.iter().position(|p| p.credential_id == a.credential_id).ok_or(Error::NotOurs)?;
    let key = &saved[idx];
    let ad = AuthData::parse(&a.auth_data)?;
    if ad.credential.is_some() { return Err(Error::Malformed) }
    check_rp_and_user(&ad, rp_id)?;
    let mut msg = Vec::with_capacity(a.auth_data.len() + 32);
    msg.extend_from_slice(&a.auth_data);
    msg.extend_from_slice(client_data_hash);
    key.public_key.verify(&msg, &a.signature)?;
    if (ad.sign_count != 0 || key.sign_count != 0) && ad.sign_count <= key.sign_count {
        return Err(Error::Rejected); // a cloned authenticator, or a replay
    }
    Ok((idx, SignIn { sign_count: ad.sign_count, prf: a.prf }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_data_is_webauthn_shaped() {
        let j = client_data_json("webauthn.get", &[0xFB, 0xFF, 0x01, 0x02], "https://passport.xirtus.com");
        assert_eq!(j, "{\"type\":\"webauthn.get\",\"challenge\":\"-_8BAg\",\"origin\":\"https://passport.xirtus.com\",\"crossOrigin\":false}");
    }

    #[test]
    fn rfc8032_ed25519_test_1_verifies() {
        let pk: [u8; 32] = hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a").try_into().unwrap();
        let sig = hex("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b");
        PublicKey::Ed25519(pk).verify(&[], &sig).unwrap();
        assert!(PublicKey::Ed25519(pk).verify(b"x", &sig).is_err());
    }

    fn hex(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }
}
