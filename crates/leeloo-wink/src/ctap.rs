// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The two CTAP2 commands Wink sends to the phone, and their replies.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

use crate::cbor::Value;
use crate::{Error, Result};

pub const MAKE_CREDENTIAL: u8 = 0x01;
pub const GET_ASSERTION: u8 = 0x02;
pub const GET_INFO: u8 = 0x04;

/// COSE algorithms SexOS accepts for a phone passkey.
pub const ES256: i64 = -7;
pub const EDDSA: i64 = -8;

/// WebAuthn's PRF salt: SHA-256("WebAuthn PRF" ‖ 0 ‖ input), so the same passkey gives the
/// same secret here as on the web.
pub fn prf_salt(input: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"WebAuthn PRF\0");
    h.update(input);
    h.finalize().into()
}

fn cred_descriptor(id: &[u8]) -> Value {
    Value::Map(vec![(Value::text("id"), Value::bytes(id)), (Value::text("type"), Value::text("public-key"))])
}

/// `authenticatorGetAssertion`: sign in.
pub struct GetAssertion<'a> {
    pub rp_id: &'a str,
    pub client_data_hash: [u8; 32],
    /// The account's saved passkeys; the phone uses the one it holds.
    pub allow: &'a [&'a [u8]],
    /// Ask for the PRF value too (opens the encrypted home); the salt from [`prf_salt`].
    pub prf_salt: Option<[u8; 32]>,
}

impl GetAssertion<'_> {
    pub fn encode(&self) -> Vec<u8> {
        let mut m = vec![
            (Value::Uint(1), Value::text(self.rp_id)),
            (Value::Uint(2), Value::bytes(&self.client_data_hash)),
        ];
        if !self.allow.is_empty() {
            m.push((Value::Uint(3), Value::Array(self.allow.iter().map(|id| cred_descriptor(id)).collect())));
        }
        if let Some(salt) = self.prf_salt {
            let eval = Value::Map(vec![(Value::text("first"), Value::bytes(&salt))]);
            m.push((Value::Uint(4), Value::Map(vec![(Value::text("prf"), Value::Map(vec![(Value::text("eval"), eval)]))])));
        }
        m.push((Value::Uint(5), Value::Map(vec![(Value::text("up"), Value::Bool(true)), (Value::text("uv"), Value::Bool(true))])));
        Value::Map(m).encode()
    }
}

/// The phone's answer to [`GetAssertion`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assertion {
    pub credential_id: Vec<u8>,
    pub auth_data: Vec<u8>,
    pub signature: Vec<u8>,
    pub user_handle: Option<Vec<u8>>,
    /// The PRF output, when asked for and the phone supports it. Not covered by the
    /// signature: it arrives only over the encrypted tunnel.
    pub prf: Option<[u8; 32]>,
}

/// Strips and checks the CTAP status byte.
pub fn status(reply: &[u8]) -> Result<&[u8]> {
    match reply.split_first() {
        Some((0, body)) => Ok(body),
        Some((&code, _)) => Err(Error::Ctap(code)),
        None => Err(Error::Malformed),
    }
}

impl Assertion {
    /// `reply` starts with the CTAP status byte. `allow` fills in the credential ID when the
    /// phone leaves it out (allowed when exactly one was offered).
    pub fn parse(reply: &[u8], allow: &[&[u8]]) -> Result<Assertion> {
        let m = Value::decode(status(reply)?)?;
        let credential_id = match m.get(1) {
            Some(c) => c.get_text("id").and_then(Value::as_bytes).ok_or(Error::Malformed)?.to_vec(),
            None if allow.len() == 1 => allow[0].to_vec(),
            None => return Err(Error::Malformed),
        };
        let auth_data = m.get(2).and_then(Value::as_bytes).ok_or(Error::Malformed)?.to_vec();
        let signature = m.get(3).and_then(Value::as_bytes).ok_or(Error::Malformed)?.to_vec();
        let user_handle = m.get(4).and_then(|u| u.get_text("id")).and_then(Value::as_bytes).map(<[u8]>::to_vec);
        let prf = m.get(8)
            .and_then(|u| u.get_text("prf"))
            .and_then(|p| p.get_text("results"))
            .and_then(|r| r.get_text("first"))
            .and_then(Value::as_bytes)
            .map(|b| <[u8; 32]>::try_from(b).map_err(|_| Error::Malformed))
            .transpose()?;
        Ok(Assertion { credential_id, auth_data, signature, user_handle, prf })
    }

    pub fn encode_reply(&self) -> Vec<u8> {
        let mut m = vec![
            (Value::Uint(1), cred_descriptor(&self.credential_id)),
            (Value::Uint(2), Value::bytes(&self.auth_data)),
            (Value::Uint(3), Value::bytes(&self.signature)),
        ];
        if let Some(u) = &self.user_handle { m.push((Value::Uint(4), Value::Map(vec![(Value::text("id"), Value::bytes(u))]))) }
        if let Some(p) = &self.prf {
            let results = Value::Map(vec![(Value::text("first"), Value::bytes(p))]);
            m.push((Value::Uint(8), Value::Map(vec![(Value::text("prf"), Value::Map(vec![(Value::text("results"), results)]))])));
        }
        let mut out = vec![0];
        Value::Map(m).encode_into(&mut out);
        out
    }
}

/// `authenticatorMakeCredential`: add the phone to an account as a new passkey.
pub struct MakeCredential<'a> {
    pub client_data_hash: [u8; 32],
    pub rp_id: &'a str,
    pub rp_name: &'a str,
    /// A random, stable handle for the account (never the name or an email).
    pub user_id: &'a [u8],
    pub user_name: &'a str,
    pub display_name: &'a str,
    /// Passkeys already on this account, so the same phone is not added twice.
    pub exclude: &'a [&'a [u8]],
}

impl MakeCredential<'_> {
    pub fn encode(&self) -> Vec<u8> {
        let alg = |a: i64| Value::Map(vec![(Value::text("alg"), Value::int(a)), (Value::text("type"), Value::text("public-key"))]);
        let mut m = vec![
            (Value::Uint(1), Value::bytes(&self.client_data_hash)),
            (Value::Uint(2), Value::Map(vec![(Value::text("id"), Value::text(self.rp_id)), (Value::text("name"), Value::text(self.rp_name))])),
            (Value::Uint(3), Value::Map(vec![
                (Value::text("id"), Value::bytes(self.user_id)),
                (Value::text("name"), Value::text(self.user_name)),
                (Value::text("displayName"), Value::text(self.display_name)),
            ])),
            (Value::Uint(4), Value::Array(vec![alg(ES256), alg(EDDSA)])),
        ];
        if !self.exclude.is_empty() {
            m.push((Value::Uint(5), Value::Array(self.exclude.iter().map(|id| cred_descriptor(id)).collect())));
        }
        // Turn PRF on for this passkey (both spellings; an authenticator ignores what it lacks).
        m.push((Value::Uint(6), Value::Map(vec![
            (Value::text("prf"), Value::Map(Vec::new())),
            (Value::text("hmac-secret"), Value::Bool(true)),
        ])));
        m.push((Value::Uint(7), Value::Map(vec![(Value::text("rk"), Value::Bool(true)), (Value::text("uv"), Value::Bool(true))])));
        Value::Map(m).encode()
    }
}

/// The phone's answer to [`MakeCredential`]: attestation format and authenticator data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attestation { pub fmt: String, pub auth_data: Vec<u8>, pub prf_enabled: bool }

impl Attestation {
    pub fn parse(reply: &[u8]) -> Result<Attestation> {
        let m = Value::decode(status(reply)?)?;
        let fmt = String::from(m.get(1).and_then(Value::as_text).ok_or(Error::Malformed)?);
        let auth_data = m.get(2).and_then(Value::as_bytes).ok_or(Error::Malformed)?.to_vec();
        let prf_enabled = m.get(6).and_then(|u| u.get_text("prf")).and_then(|p| p.get_text("enabled")).and_then(Value::as_bool).unwrap_or(false);
        Ok(Attestation { fmt, auth_data, prf_enabled })
    }

    pub fn encode_reply(&self) -> Vec<u8> {
        let mut m = vec![
            (Value::Uint(1), Value::text(&self.fmt)),
            (Value::Uint(2), Value::bytes(&self.auth_data)),
            (Value::Uint(3), Value::Map(Vec::new())),
        ];
        if self.prf_enabled {
            m.push((Value::Uint(6), Value::Map(vec![(Value::text("prf"), Value::Map(vec![(Value::text("enabled"), Value::Bool(true))]))])));
        }
        let mut out = vec![0];
        Value::Map(m).encode_into(&mut out);
        out
    }
}

/// What the phone's getInfo says Wink cares about.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Info { pub versions: Vec<String>, pub prf: bool, pub aaguid: Option<[u8; 16]> }

impl Info {
    pub fn parse(get_info: &[u8]) -> Result<Info> {
        let m = Value::decode(get_info)?;
        let versions = m.get(1).and_then(Value::as_array).ok_or(Error::Malformed)?
            .iter().filter_map(Value::as_text).map(String::from).collect();
        let prf = m.get(2).and_then(Value::as_array).is_some_and(|e| e.iter().any(|x| matches!(x.as_text(), Some("prf") | Some("hmac-secret"))));
        let aaguid = m.get(3).and_then(Value::as_bytes).and_then(|b| b.try_into().ok());
        Ok(Info { versions, prf, aaguid })
    }
}
