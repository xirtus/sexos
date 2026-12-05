// SPDX-License-Identifier: GPL-3.0-only
//! RFC `draft-miller-ssh-agent` wire protocol & Collar-governed key store (`#![no_std]` + `alloc`).
//!
//! Enforces:
//! - Strict bounds-checked 4-byte length-prefixed framing (zero panics on truncated/malformed input)
//! - Passphrase lock/unlock: seals in-memory Ed25519 secret keys with AES-256-GCM, zeroizes
//!   plaintext secret material while locked, hides identities, and refuses signing while locked
//! - Per-key monotonic lifetime expiry (`KeyConstraint::LifetimeSecs`)
//! - Explicit Collar user consent gating before signing (`KeyConstraint::ConfirmCollar`)

use crate::keys::fingerprint;
use crate::wire::{Reader, Writer};
use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::Aes256Gcm;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{compiler_fence, Ordering};
use sha2::{Digest, Sha256};

// Wire message types (draft-miller-ssh-agent).
pub const SSH_AGENT_FAILURE: u8 = 5;
pub const SSH_AGENT_SUCCESS: u8 = 6;
pub const SSH_AGENTC_REQUEST_IDENTITIES: u8 = 11;
pub const SSH_AGENT_IDENTITIES_ANSWER: u8 = 12;
pub const SSH_AGENTC_SIGN_REQUEST: u8 = 13;
pub const SSH_AGENT_SIGN_RESPONSE: u8 = 14;
pub const SSH_AGENTC_ADD_IDENTITY: u8 = 17;
pub const SSH_AGENTC_REMOVE_IDENTITY: u8 = 18;
pub const SSH_AGENTC_REMOVE_ALL_IDENTITIES: u8 = 19;
pub const SSH_AGENTC_LOCK: u8 = 22;
pub const SSH_AGENTC_UNLOCK: u8 = 23;
pub const SSH_AGENTC_ADD_ID_CONSTRAINED: u8 = 25;

// Constraint types (draft-miller-ssh-agent).
pub const SSH_AGENT_CONSTRAIN_LIFETIME: u8 = 1;
pub const SSH_AGENT_CONSTRAIN_CONFIRM: u8 = 2;

/// Maximum allowed wire packet payload size (256 KiB per draft-miller-ssh-agent).
pub const MAX_AGENT_PACKET_LEN: usize = 256 * 1024;

/// Maximum number of constraints accepted on a single `AddIdentity` message.
const MAX_CONSTRAINTS: usize = 32;

/// Maximum number of identities decoded in a single `IdentitiesAnswer` message.
const MAX_IDENTITIES: usize = 1024;

/// Errors returned by the SSH agent packet codec or key store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentError {
    /// Input buffer does not yet contain a complete 4-byte length-prefixed packet.
    Truncated,
    /// Declared packet length exceeds `MAX_AGENT_PACKET_LEN`.
    PacketTooLarge,
    /// Packet payload is structurally invalid or has unexpected trailing bytes.
    Malformed,
    /// Wire message type byte is not recognized.
    UnsupportedMessage(u8),
    /// Key algorithm is not supported (only `ssh-ed25519` is supported).
    UnsupportedKeyType,
    /// Constraint identifier byte is not recognized.
    UnsupportedConstraint(u8),
    /// Public/secret key material failed cryptographic validation.
    InvalidKeyMaterial,
    /// Operation cannot proceed because the agent is locked.
    Locked,
}

/// Constraints attached to a stored key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyConstraint {
    /// Automatic key removal after the given number of seconds.
    LifetimeSecs(u32),
    /// Require explicit Collar user confirmation before every signature operation.
    ConfirmCollar,
}

/// Client-to-agent wire protocol messages (`draft-miller-ssh-agent`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentMsg {
    /// `SSH_AGENTC_REQUEST_IDENTITIES` (11)
    RequestIdentities,
    /// `SSH_AGENTC_SIGN_REQUEST` (13)
    SignRequest {
        key_blob: Vec<u8>,
        data: Vec<u8>,
        flags: u32,
    },
    /// `SSH_AGENTC_ADD_IDENTITY` (17) / `SSH_AGENTC_ADD_ID_CONSTRAINED` (25)
    AddIdentity {
        key_type: String,
        public_key: Vec<u8>,
        secret_key: Vec<u8>,
        comment: String,
        constraints: Vec<KeyConstraint>,
    },
    /// `SSH_AGENTC_REMOVE_IDENTITY` (18)
    RemoveIdentity { key_blob: Vec<u8> },
    /// `SSH_AGENTC_LOCK` (22)
    Lock { passphrase: Vec<u8> },
    /// `SSH_AGENTC_UNLOCK` (23)
    Unlock { passphrase: Vec<u8> },
}

/// Public identity entry returned in `AgentReply::IdentitiesAnswer`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentIdentity {
    pub key_blob: Vec<u8>,
    pub comment: String,
}

/// Agent-to-client wire protocol replies (`draft-miller-ssh-agent`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentReply {
    /// `SSH_AGENT_FAILURE` (5)
    Failure,
    /// `SSH_AGENT_SUCCESS` (6)
    Success,
    /// `SSH_AGENT_IDENTITIES_ANSWER` (12)
    IdentitiesAnswer(Vec<AgentIdentity>),
    /// `SSH_AGENT_SIGN_RESPONSE` (14)
    SignResponse { signature: Vec<u8> },
}

/// Metadata presented to the Collar consent UI before signing with a constrained key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollarSignPrompt<'a> {
    pub fingerprint: &'a str,
    pub comment: &'a str,
    pub data_len: usize,
    pub flags: u32,
}

/// Policy/UI callback invoked when a key carries `KeyConstraint::ConfirmCollar`.
pub trait CollarConsent {
    /// Return `true` only if the user explicitly approved this signing operation.
    fn confirm_sign(&mut self, prompt: &CollarSignPrompt<'_>) -> bool;
}

impl<F> CollarConsent for F
where
    F: FnMut(&CollarSignPrompt<'_>) -> bool,
{
    fn confirm_sign(&mut self, prompt: &CollarSignPrompt<'_>) -> bool {
        (self)(prompt)
    }
}

/// Consent policy that denies all `ConfirmCollar` signing requests.
#[derive(Clone, Copy, Debug, Default)]
pub struct DenyAllCollar;

impl CollarConsent for DenyAllCollar {
    fn confirm_sign(&mut self, _prompt: &CollarSignPrompt<'_>) -> bool {
        false
    }
}

/// Consent policy that approves all `ConfirmCollar` signing requests.
#[derive(Clone, Copy, Debug, Default)]
pub struct AllowAllCollar;

impl CollarConsent for AllowAllCollar {
    fn confirm_sign(&mut self, _prompt: &CollarSignPrompt<'_>) -> bool {
        true
    }
}

/// Zeroizes a byte slice using volatile writes and a compiler fence so the
/// compiler cannot elide clearing sensitive key material.
#[inline(never)]
fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, aligned, mutable reference to a `u8`.
        unsafe { core::ptr::write_volatile(b, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

/// Constant-time comparison of two 32-byte digests.
fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn passphrase_hash(passphrase: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"sex-ssh-agent-lock-v1\0");
    h.update(passphrase);
    h.finalize().into()
}

fn seal_key(passphrase: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"sex-ssh-agent-seal-v1\0");
    h.update(passphrase);
    h.finalize().into()
}

fn ed25519_public_blob(pk: &[u8]) -> Vec<u8> {
    let mut w = Writer::new();
    w.string(b"ssh-ed25519").string(pk);
    w.finish()
}

enum SecretMaterial {
    Plain([u8; 64]),
    Sealed {
        nonce: [u8; 12],
        ciphertext: [u8; 64],
        tag: [u8; 16],
    },
}

impl Drop for SecretMaterial {
    fn drop(&mut self) {
        match self {
            SecretMaterial::Plain(sk) => zeroize_bytes(sk),
            SecretMaterial::Sealed {
                nonce,
                ciphertext,
                tag,
            } => {
                zeroize_bytes(nonce);
                zeroize_bytes(ciphertext);
                zeroize_bytes(tag);
            }
        }
    }
}

struct StoredKey {
    key_blob: Vec<u8>,
    fingerprint: String,
    comment: String,
    secret: SecretMaterial,
    expires_at: Option<u64>,
    confirm_collar: bool,
}

impl StoredKey {
    fn is_expired(&self, now_secs: u64) -> bool {
        self.expires_at.is_some_and(|exp| now_secs >= exp)
    }

    fn seal(&mut self, cipher: &Aes256Gcm, nonce_bytes: [u8; 12]) {
        if let SecretMaterial::Plain(mut buf) = core::mem::replace(
            &mut self.secret,
            SecretMaterial::Plain([0u8; 64]),
        ) {
            let tag_arr = cipher
                .encrypt_in_place_detached((&nonce_bytes).into(), &self.key_blob, &mut buf)
                .expect("AES-256-GCM encryption of 64-byte key");
            let mut tag = [0u8; 16];
            tag.copy_from_slice(&tag_arr);
            self.secret = SecretMaterial::Sealed {
                nonce: nonce_bytes,
                ciphertext: buf,
                tag,
            };
        }
    }

    fn unseal(&mut self, cipher: &Aes256Gcm) -> bool {
        let prev = core::mem::replace(&mut self.secret, SecretMaterial::Plain([0u8; 64]));
        match prev {
            SecretMaterial::Sealed {
                mut nonce,
                mut ciphertext,
                mut tag,
            } => {
                let res = cipher.decrypt_in_place_detached(
                    (&nonce).into(),
                    &self.key_blob,
                    &mut ciphertext,
                    (&tag).into(),
                );
                zeroize_bytes(&mut nonce);
                zeroize_bytes(&mut tag);
                match res {
                    Ok(()) => {
                        self.secret = SecretMaterial::Plain(ciphertext);
                        true
                    }
                    Err(_) => {
                        zeroize_bytes(&mut ciphertext);
                        false
                    }
                }
            }
            SecretMaterial::Plain(sk) => {
                self.secret = SecretMaterial::Plain(sk);
                true
            }
        }
    }

    fn sign(&self, data: &[u8]) -> Option<Vec<u8>> {
        let SecretMaterial::Plain(sk_bytes) = &self.secret else {
            return None;
        };
        let kp = ed25519_compact::KeyPair::from_slice(sk_bytes).ok()?;
        let sig = kp.sk.sign(data, None);
        let mut w = Writer::new();
        w.string(b"ssh-ed25519").string(&sig[..]);
        Some(w.finish())
    }
}

/// Collar-governed RFC `draft-miller-ssh-agent` key store.
pub struct SshAgent {
    keys: Vec<StoredKey>,
    lock_hash: Option<[u8; 32]>,
    lock_counter: u64,
}

impl Default for SshAgent {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SshAgent {
    fn drop(&mut self) {
        if let Some(ref mut hash) = self.lock_hash {
            zeroize_bytes(hash);
        }
        self.keys.clear();
    }
}

impl SshAgent {
    /// Creates a new, unlocked, empty SSH agent.
    pub fn new() -> Self {
        Self {
            keys: Vec::new(),
            lock_hash: None,
            lock_counter: 0,
        }
    }

    /// Returns `true` if the agent is currently locked with a passphrase.
    pub fn is_locked(&self) -> bool {
        self.lock_hash.is_some()
    }

    /// Returns the number of keys currently stored (0 visible when locked via wire protocol).
    pub fn key_count(&self) -> usize {
        self.keys.len()
    }

    /// Removes and zeroizes any keys whose `LifetimeSecs` constraint has elapsed.
    /// Returns the number of expired keys removed.
    pub fn prune_expired(&mut self, now_secs: u64) -> usize {
        let before = self.keys.len();
        self.keys.retain(|k| !k.is_expired(now_secs));
        before - self.keys.len()
    }

    /// Convenience helper to add an Ed25519 key directly from a 32-byte seed.
    pub fn add_ed25519_seed(
        &mut self,
        seed: [u8; 32],
        comment: &str,
        constraints: &[KeyConstraint],
        now_secs: u64,
    ) -> Result<Vec<u8>, AgentError> {
        if self.is_locked() {
            return Err(AgentError::Locked);
        }
        // `KeyPair::from_seed` panics on an all-zero seed; refuse it instead.
        if seed == [0u8; 32] {
            return Err(AgentError::InvalidKeyMaterial);
        }
        let kp = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new(seed));
        let blob = ed25519_public_blob(&kp.pk[..]);
        let mut sk = [0u8; 64];
        sk.copy_from_slice(&kp.sk[..]);
        self.insert_key(blob.clone(), sk, String::from(comment), constraints, now_secs);
        Ok(blob)
    }

    fn insert_key(
        &mut self,
        key_blob: Vec<u8>,
        secret_bytes: [u8; 64],
        comment: String,
        constraints: &[KeyConstraint],
        now_secs: u64,
    ) {
        let mut expires_at: Option<u64> = None;
        let mut confirm_collar = false;
        for c in constraints {
            match *c {
                KeyConstraint::LifetimeSecs(secs) => {
                    let candidate = now_secs.saturating_add(secs as u64);
                    expires_at = Some(match expires_at {
                        Some(prev) => prev.min(candidate),
                        None => candidate,
                    });
                }
                KeyConstraint::ConfirmCollar => {
                    confirm_collar = true;
                }
            }
        }
        // Replace existing entry with the same public key blob (RFC behavior).
        self.keys.retain(|k| k.key_blob != key_blob);
        let fp = fingerprint(&key_blob);
        self.keys.push(StoredKey {
            key_blob,
            fingerprint: fp,
            comment,
            secret: SecretMaterial::Plain(secret_bytes),
            expires_at,
            confirm_collar,
        });
    }

    /// Processes a decoded `AgentMsg` at monotonic timestamp `now_secs` with the
    /// supplied Collar consent callback.
    pub fn handle_message(
        &mut self,
        msg: AgentMsg,
        now_secs: u64,
        consent: &mut dyn CollarConsent,
    ) -> AgentReply {
        // Always prune expired keys first.
        self.prune_expired(now_secs);

        match msg {
            AgentMsg::RequestIdentities => {
                if self.is_locked() {
                    // RFC draft-miller-ssh-agent: locked agent returns empty identity list.
                    return AgentReply::IdentitiesAnswer(Vec::new());
                }
                let list = self
                    .keys
                    .iter()
                    .map(|k| AgentIdentity {
                        key_blob: k.key_blob.clone(),
                        comment: k.comment.clone(),
                    })
                    .collect();
                AgentReply::IdentitiesAnswer(list)
            }
            AgentMsg::SignRequest {
                key_blob,
                data,
                flags,
            } => {
                if self.is_locked() {
                    return AgentReply::Failure;
                }
                let Some(entry) = self.keys.iter().find(|k| k.key_blob == key_blob) else {
                    return AgentReply::Failure;
                };
                if entry.confirm_collar {
                    let prompt = CollarSignPrompt {
                        fingerprint: &entry.fingerprint,
                        comment: &entry.comment,
                        data_len: data.len(),
                        flags,
                    };
                    if !consent.confirm_sign(&prompt) {
                        return AgentReply::Failure;
                    }
                }
                match entry.sign(&data) {
                    Some(signature) => AgentReply::SignResponse { signature },
                    None => AgentReply::Failure,
                }
            }
            AgentMsg::AddIdentity {
                key_type,
                public_key,
                mut secret_key,
                comment,
                constraints,
            } => {
                if self.is_locked() {
                    zeroize_bytes(&mut secret_key);
                    return AgentReply::Failure;
                }
                if key_type != "ssh-ed25519" || public_key.len() != 32 || secret_key.len() != 64 {
                    zeroize_bytes(&mut secret_key);
                    return AgentReply::Failure;
                }
                let Ok(kp) = ed25519_compact::KeyPair::from_slice(&secret_key) else {
                    zeroize_bytes(&mut secret_key);
                    return AgentReply::Failure;
                };
                if kp.pk[..] != public_key[..] {
                    zeroize_bytes(&mut secret_key);
                    return AgentReply::Failure;
                }
                let mut sk_arr = [0u8; 64];
                sk_arr.copy_from_slice(&secret_key);
                zeroize_bytes(&mut secret_key);
                let blob = ed25519_public_blob(&public_key);
                self.insert_key(blob, sk_arr, comment, &constraints, now_secs);
                AgentReply::Success
            }
            AgentMsg::RemoveIdentity { key_blob } => {
                if self.is_locked() {
                    return AgentReply::Failure;
                }
                let before = self.keys.len();
                self.keys.retain(|k| k.key_blob != key_blob);
                if self.keys.len() < before {
                    AgentReply::Success
                } else {
                    AgentReply::Failure
                }
            }
            AgentMsg::Lock { mut passphrase } => {
                if self.is_locked() || passphrase.is_empty() {
                    zeroize_bytes(&mut passphrase);
                    return AgentReply::Failure;
                }
                let hash = passphrase_hash(&passphrase);
                let mut k = seal_key(&passphrase);
                zeroize_bytes(&mut passphrase);
                let cipher = Aes256Gcm::new_from_slice(&k).expect("32-byte key");
                zeroize_bytes(&mut k);

                for (idx, entry) in self.keys.iter_mut().enumerate() {
                    self.lock_counter = self.lock_counter.wrapping_add(1);
                    let mut nonce = [0u8; 12];
                    nonce[..4].copy_from_slice(&(idx as u32).to_be_bytes());
                    nonce[4..].copy_from_slice(&self.lock_counter.to_be_bytes());
                    entry.seal(&cipher, nonce);
                }
                self.lock_hash = Some(hash);
                AgentReply::Success
            }
            AgentMsg::Unlock { mut passphrase } => {
                let Some(expected_hash) = self.lock_hash else {
                    zeroize_bytes(&mut passphrase);
                    return AgentReply::Failure;
                };
                let candidate = passphrase_hash(&passphrase);
                if !ct_eq_32(&expected_hash, &candidate) {
                    zeroize_bytes(&mut passphrase);
                    return AgentReply::Failure;
                }
                let mut k = seal_key(&passphrase);
                zeroize_bytes(&mut passphrase);
                let cipher = Aes256Gcm::new_from_slice(&k).expect("32-byte key");
                zeroize_bytes(&mut k);

                for entry in self.keys.iter_mut() {
                    if !entry.unseal(&cipher) {
                        return AgentReply::Failure;
                    }
                }
                if let Some(ref mut h) = self.lock_hash {
                    zeroize_bytes(h);
                }
                self.lock_hash = None;
                AgentReply::Success
            }
        }
    }

    /// End-to-end wire handler: decodes one 4-byte length-prefixed request packet,
    /// executes it, and returns the encoded 4-byte length-prefixed reply packet.
    pub fn handle_packet(
        &mut self,
        wire: &[u8],
        now_secs: u64,
        consent: &mut dyn CollarConsent,
    ) -> Result<Vec<u8>, AgentError> {
        let (msg, _consumed) = decode_packet(wire)?;
        let reply = self.handle_message(msg, now_secs, consent);
        Ok(encode_reply(&reply))
    }
}

/// Frames a raw payload with a 4-byte big-endian length prefix.
fn frame_payload(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Strictly validates and slices one 4-byte length-prefixed packet from `buf`.
/// Never panics on truncated, zero-length, or `u32::MAX` length prefixes.
fn unframe_payload(buf: &[u8]) -> Result<(&[u8], usize), AgentError> {
    if buf.len() < 4 {
        return Err(AgentError::Truncated);
    }
    let len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if len == 0 {
        return Err(AgentError::Malformed);
    }
    if len > MAX_AGENT_PACKET_LEN {
        return Err(AgentError::PacketTooLarge);
    }
    let total = 4usize.checked_add(len).ok_or(AgentError::PacketTooLarge)?;
    if buf.len() < total {
        return Err(AgentError::Truncated);
    }
    Ok((&buf[4..total], total))
}

/// Encodes an `AgentMsg` into a 4-byte length-prefixed wire packet.
pub fn encode_packet(msg: &AgentMsg) -> Vec<u8> {
    let mut w = Writer::new();
    match msg {
        AgentMsg::RequestIdentities => {
            w.byte(SSH_AGENTC_REQUEST_IDENTITIES);
        }
        AgentMsg::SignRequest {
            key_blob,
            data,
            flags,
        } => {
            w.byte(SSH_AGENTC_SIGN_REQUEST)
                .string(key_blob)
                .string(data)
                .u32(*flags);
        }
        AgentMsg::AddIdentity {
            key_type,
            public_key,
            secret_key,
            comment,
            constraints,
        } => {
            let tag = if constraints.is_empty() {
                SSH_AGENTC_ADD_IDENTITY
            } else {
                SSH_AGENTC_ADD_ID_CONSTRAINED
            };
            w.byte(tag)
                .string(key_type.as_bytes())
                .string(public_key)
                .string(secret_key)
                .string(comment.as_bytes());
            for c in constraints {
                match *c {
                    KeyConstraint::LifetimeSecs(secs) => {
                        w.byte(SSH_AGENT_CONSTRAIN_LIFETIME).u32(secs);
                    }
                    KeyConstraint::ConfirmCollar => {
                        w.byte(SSH_AGENT_CONSTRAIN_CONFIRM);
                    }
                }
            }
        }
        AgentMsg::RemoveIdentity { key_blob } => {
            w.byte(SSH_AGENTC_REMOVE_IDENTITY).string(key_blob);
        }
        AgentMsg::Lock { passphrase } => {
            w.byte(SSH_AGENTC_LOCK).string(passphrase);
        }
        AgentMsg::Unlock { passphrase } => {
            w.byte(SSH_AGENTC_UNLOCK).string(passphrase);
        }
    }
    frame_payload(&w.finish())
}

/// Decodes one 4-byte length-prefixed `AgentMsg` from `buf`, returning `(msg, bytes_consumed)`.
pub fn decode_packet(buf: &[u8]) -> Result<(AgentMsg, usize), AgentError> {
    let (payload, consumed) = unframe_payload(buf)?;
    let mut r = Reader::new(payload);
    let msg_type = r.byte().map_err(|_| AgentError::Malformed)?;

    let msg = match msg_type {
        SSH_AGENTC_REQUEST_IDENTITIES => AgentMsg::RequestIdentities,
        SSH_AGENTC_SIGN_REQUEST => {
            let key_blob = r.string().map_err(|_| AgentError::Malformed)?.to_vec();
            let data = r.string().map_err(|_| AgentError::Malformed)?.to_vec();
            let flags = r.u32().map_err(|_| AgentError::Malformed)?;
            AgentMsg::SignRequest {
                key_blob,
                data,
                flags,
            }
        }
        SSH_AGENTC_ADD_IDENTITY | SSH_AGENTC_ADD_ID_CONSTRAINED => {
            let key_type_raw = r.string().map_err(|_| AgentError::Malformed)?;
            let key_type = core::str::from_utf8(key_type_raw)
                .map_err(|_| AgentError::Malformed)?;
            if key_type != "ssh-ed25519" {
                return Err(AgentError::UnsupportedKeyType);
            }
            let public_key = r.string().map_err(|_| AgentError::Malformed)?.to_vec();
            let secret_key = r.string().map_err(|_| AgentError::Malformed)?.to_vec();
            let comment_raw = r.string().map_err(|_| AgentError::Malformed)?;
            let comment = String::from_utf8_lossy(comment_raw).into_owned();
            let mut constraints = Vec::new();
            if msg_type == SSH_AGENTC_ADD_ID_CONSTRAINED {
                while !r.rest().is_empty() {
                    if constraints.len() >= MAX_CONSTRAINTS {
                        return Err(AgentError::Malformed);
                    }
                    let cid = r.byte().map_err(|_| AgentError::Malformed)?;
                    match cid {
                        SSH_AGENT_CONSTRAIN_LIFETIME => {
                            let secs = r.u32().map_err(|_| AgentError::Malformed)?;
                            constraints.push(KeyConstraint::LifetimeSecs(secs));
                        }
                        SSH_AGENT_CONSTRAIN_CONFIRM => {
                            constraints.push(KeyConstraint::ConfirmCollar);
                        }
                        other => return Err(AgentError::UnsupportedConstraint(other)),
                    }
                }
            }
            AgentMsg::AddIdentity {
                key_type: String::from(key_type),
                public_key,
                secret_key,
                comment,
                constraints,
            }
        }
        SSH_AGENTC_REMOVE_IDENTITY => {
            let key_blob = r.string().map_err(|_| AgentError::Malformed)?.to_vec();
            AgentMsg::RemoveIdentity { key_blob }
        }
        SSH_AGENTC_LOCK => {
            let passphrase = r.string().map_err(|_| AgentError::Malformed)?.to_vec();
            AgentMsg::Lock { passphrase }
        }
        SSH_AGENTC_UNLOCK => {
            let passphrase = r.string().map_err(|_| AgentError::Malformed)?.to_vec();
            AgentMsg::Unlock { passphrase }
        }
        other => return Err(AgentError::UnsupportedMessage(other)),
    };

    if !r.rest().is_empty() {
        return Err(AgentError::Malformed);
    }
    Ok((msg, consumed))
}

/// Encodes an `AgentReply` into a 4-byte length-prefixed wire packet.
pub fn encode_reply(reply: &AgentReply) -> Vec<u8> {
    let mut w = Writer::new();
    match reply {
        AgentReply::Failure => {
            w.byte(SSH_AGENT_FAILURE);
        }
        AgentReply::Success => {
            w.byte(SSH_AGENT_SUCCESS);
        }
        AgentReply::IdentitiesAnswer(ids) => {
            w.byte(SSH_AGENT_IDENTITIES_ANSWER).u32(ids.len() as u32);
            for id in ids {
                w.string(&id.key_blob).string(id.comment.as_bytes());
            }
        }
        AgentReply::SignResponse { signature } => {
            w.byte(SSH_AGENT_SIGN_RESPONSE).string(signature);
        }
    }
    frame_payload(&w.finish())
}

/// Decodes one 4-byte length-prefixed `AgentReply` from `buf`.
pub fn decode_reply(buf: &[u8]) -> Result<(AgentReply, usize), AgentError> {
    let (payload, consumed) = unframe_payload(buf)?;
    let mut r = Reader::new(payload);
    let msg_type = r.byte().map_err(|_| AgentError::Malformed)?;

    let reply = match msg_type {
        SSH_AGENT_FAILURE => AgentReply::Failure,
        SSH_AGENT_SUCCESS => AgentReply::Success,
        SSH_AGENT_IDENTITIES_ANSWER => {
            let count = r.u32().map_err(|_| AgentError::Malformed)? as usize;
            if count > MAX_IDENTITIES {
                return Err(AgentError::Malformed);
            }
            let mut ids = Vec::with_capacity(count.min(32));
            for _ in 0..count {
                let key_blob = r.string().map_err(|_| AgentError::Malformed)?.to_vec();
                let comment = String::from_utf8_lossy(
                    r.string().map_err(|_| AgentError::Malformed)?,
                )
                .into_owned();
                ids.push(AgentIdentity { key_blob, comment });
            }
            AgentReply::IdentitiesAnswer(ids)
        }
        SSH_AGENT_SIGN_RESPONSE => {
            let signature = r.string().map_err(|_| AgentError::Malformed)?.to_vec();
            AgentReply::SignResponse { signature }
        }
        other => return Err(AgentError::UnsupportedMessage(other)),
    };

    if !r.rest().is_empty() {
        return Err(AgentError::Malformed);
    }
    Ok((reply, consumed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_ed25519(seed_byte: u8) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let kp = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([seed_byte; 32]));
        let pk = kp.pk[..].to_vec();
        let sk = kp.sk[..].to_vec();
        let blob = ed25519_public_blob(&pk);
        (pk, sk, blob)
    }

    #[test]
    fn wire_round_trip_all_messages_and_replies() {
        let (pk, sk, blob) = sample_ed25519(0x11);
        let msgs = vec![
            AgentMsg::RequestIdentities,
            AgentMsg::SignRequest {
                key_blob: blob.clone(),
                data: b"session-auth-payload".to_vec(),
                flags: 0,
            },
            AgentMsg::AddIdentity {
                key_type: String::from("ssh-ed25519"),
                public_key: pk.clone(),
                secret_key: sk.clone(),
                comment: String::from("alice@sexos"),
                constraints: Vec::new(),
            },
            AgentMsg::AddIdentity {
                key_type: String::from("ssh-ed25519"),
                public_key: pk,
                secret_key: sk,
                comment: String::from("collar-key@sexos"),
                constraints: vec![
                    KeyConstraint::LifetimeSecs(300),
                    KeyConstraint::ConfirmCollar,
                ],
            },
            AgentMsg::RemoveIdentity {
                key_blob: blob.clone(),
            },
            AgentMsg::Lock {
                passphrase: b"hunter2".to_vec(),
            },
            AgentMsg::Unlock {
                passphrase: b"hunter2".to_vec(),
            },
        ];

        for m in &msgs {
            let wire = encode_packet(m);
            let (decoded, consumed) = decode_packet(&wire).expect("decode message");
            assert_eq!(consumed, wire.len());
            assert_eq!(&decoded, m);
        }

        let replies = vec![
            AgentReply::Failure,
            AgentReply::Success,
            AgentReply::IdentitiesAnswer(vec![AgentIdentity {
                key_blob: blob,
                comment: String::from("alice@sexos"),
            }]),
            AgentReply::SignResponse {
                signature: b"fake-sig-blob".to_vec(),
            },
        ];
        for r in &replies {
            let wire = encode_reply(r);
            let (decoded, consumed) = decode_reply(&wire).expect("decode reply");
            assert_eq!(consumed, wire.len());
            assert_eq!(&decoded, r);
        }
    }

    #[test]
    fn add_sign_verify_and_remove_via_wire() {
        let mut agent = SshAgent::new();
        let (pk, sk, blob) = sample_ed25519(0x22);
        let mut consent = DenyAllCollar;

        let add_wire = encode_packet(&AgentMsg::AddIdentity {
            key_type: String::from("ssh-ed25519"),
            public_key: pk,
            secret_key: sk,
            comment: String::from("dev@sexos"),
            constraints: Vec::new(),
        });
        let reply_wire = agent.handle_packet(&add_wire, 100, &mut consent).unwrap();
        assert_eq!(decode_reply(&reply_wire).unwrap().0, AgentReply::Success);

        let list_wire = encode_packet(&AgentMsg::RequestIdentities);
        let reply_wire = agent.handle_packet(&list_wire, 100, &mut consent).unwrap();
        match decode_reply(&reply_wire).unwrap().0 {
            AgentReply::IdentitiesAnswer(ids) => {
                assert_eq!(ids.len(), 1);
                assert_eq!(ids[0].key_blob, blob);
                assert_eq!(ids[0].comment, "dev@sexos");
            }
            other => panic!("unexpected reply: {other:?}"),
        }

        let payload = b"challenge-bytes-for-ssh-userauth";
        let sign_wire = encode_packet(&AgentMsg::SignRequest {
            key_blob: blob.clone(),
            data: payload.to_vec(),
            flags: 0,
        });
        let reply_wire = agent.handle_packet(&sign_wire, 100, &mut consent).unwrap();
        let sig = match decode_reply(&reply_wire).unwrap().0 {
            AgentReply::SignResponse { signature } => signature,
            other => panic!("expected SignResponse, got {other:?}"),
        };
        crate::keys::verify_host("ssh-ed25519", &blob, &sig, payload).expect("valid ed25519 sig");

        let rm_wire = encode_packet(&AgentMsg::RemoveIdentity { key_blob: blob });
        let reply_wire = agent.handle_packet(&rm_wire, 100, &mut consent).unwrap();
        assert_eq!(decode_reply(&reply_wire).unwrap().0, AgentReply::Success);
        assert_eq!(agent.key_count(), 0);
    }

    #[test]
    fn lock_unlock_refuses_signing_and_hides_identities_while_locked() {
        let mut agent = SshAgent::new();
        let blob = agent
            .add_ed25519_seed([0x33; 32], "locktest", &[], 10)
            .unwrap();
        let mut consent = AllowAllCollar;

        // Lock the agent.
        let r = agent.handle_message(
            AgentMsg::Lock {
                passphrase: b"correct-horse-battery-staple".to_vec(),
            },
            10,
            &mut consent,
        );
        assert_eq!(r, AgentReply::Success);
        assert!(agent.is_locked());

        // Double-lock must fail.
        assert_eq!(
            agent.handle_message(
                AgentMsg::Lock {
                    passphrase: b"other".to_vec()
                },
                10,
                &mut consent
            ),
            AgentReply::Failure
        );

        // Identities list is empty while locked.
        assert_eq!(
            agent.handle_message(AgentMsg::RequestIdentities, 10, &mut consent),
            AgentReply::IdentitiesAnswer(Vec::new())
        );

        // Signing is refused while locked.
        assert_eq!(
            agent.handle_message(
                AgentMsg::SignRequest {
                    key_blob: blob.clone(),
                    data: b"msg".to_vec(),
                    flags: 0,
                },
                10,
                &mut consent
            ),
            AgentReply::Failure
        );

        // Wrong passphrase fails to unlock.
        assert_eq!(
            agent.handle_message(
                AgentMsg::Unlock {
                    passphrase: b"wrong-passphrase".to_vec(),
                },
                11,
                &mut consent
            ),
            AgentReply::Failure
        );
        assert!(agent.is_locked());

        // Correct passphrase unlocks and restores signing.
        assert_eq!(
            agent.handle_message(
                AgentMsg::Unlock {
                    passphrase: b"correct-horse-battery-staple".to_vec(),
                },
                12,
                &mut consent
            ),
            AgentReply::Success
        );
        assert!(!agent.is_locked());

        let sig_reply = agent.handle_message(
            AgentMsg::SignRequest {
                key_blob: blob.clone(),
                data: b"after-unlock".to_vec(),
                flags: 0,
            },
            12,
            &mut consent,
        );
        match sig_reply {
            AgentReply::SignResponse { signature } => {
                crate::keys::verify_host("ssh-ed25519", &blob, &signature, b"after-unlock")
                    .expect("signature valid after unlock");
            }
            other => panic!("expected signature after unlock, got {other:?}"),
        }
    }

    #[test]
    fn confirm_collar_gates_signing_on_explicit_user_consent() {
        let mut agent = SshAgent::new();
        let blob = agent
            .add_ed25519_seed(
                [0x44; 32],
                "prod-deploy",
                &[KeyConstraint::ConfirmCollar],
                50,
            )
            .unwrap();

        let mut seen_prompts = 0usize;
        let mut deny_cb = |prompt: &CollarSignPrompt<'_>| {
            seen_prompts += 1;
            assert_eq!(prompt.comment, "prod-deploy");
            assert!(prompt.fingerprint.starts_with("SHA256:"));
            assert_eq!(prompt.data_len, 7);
            false
        };
        let denied = agent.handle_message(
            AgentMsg::SignRequest {
                key_blob: blob.clone(),
                data: b"deploy!".to_vec(),
                flags: 0,
            },
            51,
            &mut deny_cb,
        );
        assert_eq!(seen_prompts, 1);
        assert_eq!(denied, AgentReply::Failure);

        let mut allow_cb = |_prompt: &CollarSignPrompt<'_>| true;
        let allowed = agent.handle_message(
            AgentMsg::SignRequest {
                key_blob: blob.clone(),
                data: b"deploy!".to_vec(),
                flags: 0,
            },
            52,
            &mut allow_cb,
        );
        assert!(matches!(allowed, AgentReply::SignResponse { .. }));
    }

    #[test]
    fn key_lifetime_expiry_prunes_and_refuses_signing() {
        let mut agent = SshAgent::new();
        let blob = agent
            .add_ed25519_seed(
                [0x55; 32],
                "ephemeral",
                &[KeyConstraint::LifetimeSecs(60)],
                1000,
            )
            .unwrap();
        let mut consent = AllowAllCollar;

        // Valid at t = 1059.
        assert!(matches!(
            agent.handle_message(
                AgentMsg::SignRequest {
                    key_blob: blob.clone(),
                    data: b"ok".to_vec(),
                    flags: 0,
                },
                1059,
                &mut consent
            ),
            AgentReply::SignResponse { .. }
        ));

        // Expired at t = 1060.
        assert_eq!(
            agent.handle_message(
                AgentMsg::SignRequest {
                    key_blob: blob,
                    data: b"too-late".to_vec(),
                    flags: 0,
                },
                1060,
                &mut consent
            ),
            AgentReply::Failure
        );
        assert_eq!(agent.key_count(), 0);
    }

    #[test]
    fn all_zero_seed_is_refused_without_panic() {
        let mut agent = SshAgent::new();
        assert_eq!(
            agent.add_ed25519_seed([0u8; 32], "zero", &[], 0),
            Err(AgentError::InvalidKeyMaterial)
        );
    }

    #[test]
    fn malformed_and_truncated_packets_never_panic() {
        // Empty / short prefix.
        assert_eq!(decode_packet(&[]), Err(AgentError::Truncated));
        assert_eq!(decode_packet(&[0, 0, 1]), Err(AgentError::Truncated));
        // Zero length.
        assert_eq!(decode_packet(&[0, 0, 0, 0]), Err(AgentError::Malformed));
        // u32::MAX length (overflow guard).
        assert_eq!(
            decode_packet(&[0xff, 0xff, 0xff, 0xff, 11]),
            Err(AgentError::PacketTooLarge)
        );
        // Oversized length just above MAX_AGENT_PACKET_LEN.
        let over = ((MAX_AGENT_PACKET_LEN as u32) + 1).to_be_bytes();
        assert_eq!(decode_packet(&over), Err(AgentError::PacketTooLarge));
        // Truncated payload.
        assert_eq!(
            decode_packet(&[0, 0, 0, 10, SSH_AGENTC_REQUEST_IDENTITIES]),
            Err(AgentError::Truncated)
        );
        // Trailing garbage on RequestIdentities.
        assert_eq!(
            decode_packet(&[0, 0, 0, 2, SSH_AGENTC_REQUEST_IDENTITIES, 0x99]),
            Err(AgentError::Malformed)
        );
        // Unknown message type.
        assert_eq!(
            decode_packet(&[0, 0, 0, 1, 250]),
            Err(AgentError::UnsupportedMessage(250))
        );
        // Truncated string inside SignRequest.
        assert_eq!(
            decode_packet(&[0, 0, 0, 5, SSH_AGENTC_SIGN_REQUEST, 0, 0, 0, 99]),
            Err(AgentError::Malformed)
        );
        // Unknown constraint in AddIdConstrained.
        let (pk, sk, _) = sample_ed25519(0x66);
        let mut w = Writer::new();
        w.byte(SSH_AGENTC_ADD_ID_CONSTRAINED)
            .string(b"ssh-ed25519")
            .string(&pk)
            .string(&sk)
            .string(b"c")
            .byte(99);
        let bad_constraint = frame_payload(&w.finish());
        assert_eq!(
            decode_packet(&bad_constraint),
            Err(AgentError::UnsupportedConstraint(99))
        );
        // Reply decoder malformed checks.
        assert_eq!(decode_reply(&[]), Err(AgentError::Truncated));
        assert_eq!(decode_reply(&[0, 0, 0, 0]), Err(AgentError::Malformed));
        assert_eq!(
            decode_reply(&[0, 0, 0, 5, SSH_AGENT_IDENTITIES_ANSWER, 0xff, 0xff, 0xff, 0xff]),
            Err(AgentError::Malformed)
        );
    }

    #[test]
    fn rejects_mismatched_keypair_and_prunes_expired_key_across_lock_unlock() {
        let mut agent = SshAgent::new();
        let mut consent = AllowAllCollar;
        let (pk1, _, _) = sample_ed25519(0x71);
        let (_, sk2, _) = sample_ed25519(0x72);

        // Mismatched public/secret key must fail.
        let r = agent.handle_message(
            AgentMsg::AddIdentity {
                key_type: String::from("ssh-ed25519"),
                public_key: pk1,
                secret_key: sk2,
                comment: String::from("bad"),
                constraints: Vec::new(),
            },
            10,
            &mut consent,
        );
        assert_eq!(r, AgentReply::Failure);
        assert_eq!(agent.key_count(), 0);

        // Key with 30s lifetime locked at t=10, unlocked at t=50 -> pruned on unlock.
        let blob = agent
            .add_ed25519_seed([0x73; 32], "short", &[KeyConstraint::LifetimeSecs(30)], 10)
            .unwrap();
        assert_eq!(
            agent.handle_message(
                AgentMsg::Lock {
                    passphrase: b"pw".to_vec()
                },
                15,
                &mut consent
            ),
            AgentReply::Success
        );
        assert_eq!(
            agent.handle_message(
                AgentMsg::Unlock {
                    passphrase: b"pw".to_vec()
                },
                50,
                &mut consent
            ),
            AgentReply::Success
        );
        assert_eq!(agent.key_count(), 0);
        assert_eq!(
            agent.handle_message(
                AgentMsg::SignRequest {
                    key_blob: blob,
                    data: b"x".to_vec(),
                    flags: 0,
                },
                50,
                &mut consent
            ),
            AgentReply::Failure
        );
    }
}
