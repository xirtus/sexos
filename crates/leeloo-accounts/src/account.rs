// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! One account and its text form.
//!
//! ```text
//! leeloo-account 1
//! id 9f2c...                      16 bytes, hex: the passkey user handle, never shown
//! handle andreas
//! name Andreas Xirtus
//! role keyholder
//! picture /system/accounts/9f2c....png
//! email andreas@example.org verified
//! password argon2id$m=2048,t=4,p=1$<salt>$<hash>
//! totp <base32 secret> <last step>
//! recovery <sha256 hex>           one line per unused code
//! passkey <b64url id> <cose b64url> <count> <flags> <added> <name...>
//! passport https://passport.xirtus.com <principal>
//! created 1795900000
//! ```
//!
//! Unknown lines are kept as they are, so an older system does not lose what a newer one
//! wrote. Text values are percent-escaped where they would break a line.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write;
use leeloo_wink::cbor::Value;
use leeloo_wink::webauthn::{Passkey, PublicKey};

use crate::totp;

const MAGIC: &str = "leeloo-account 1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Approves scoped, expiring grants for system changes (grafting programs, system
    /// settings, adding accounts) with a passkey. There is no root.
    Keyholder,
    /// An everyday account with its own home.
    Person,
    /// A session that keeps nothing.
    Guest,
}

/// A phone or security key that can sign in to this account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub passkey: Passkey,
    /// What the person called it ("Andreas's iPhone").
    pub name: String,
    pub added: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: [u8; 16],
    pub handle: String,
    pub name: String,
    pub role: Role,
    pub picture: Option<String>,
    pub email: Option<String>,
    pub email_verified: bool,
    /// The Argon2id text from `sex_config::secret`; None = no password (phone only).
    pub password: Option<String>,
    /// The authenticator-app secret and the last step accepted.
    pub totp: Option<(Vec<u8>, u64)>,
    pub recovery: Vec<[u8; 32]>,
    pub devices: Vec<Device>,
    /// The Leeloo Passport this account is joined to, and its account there.
    pub passport: Option<(String, String)>,
    pub created: u64,
    other: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invalid {
    Handle,
    Name,
    Email,
    Format,
}

/// Short names: 1 to 32 of a-z, 0-9, `.`, `_`, `-`, starting with a letter.
pub fn valid_handle(h: &str) -> bool {
    (1..=32).contains(&h.len())
        && h.as_bytes()[0].is_ascii_lowercase()
        && h.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
}

fn valid_email(e: &str) -> bool {
    let Some((local, domain)) = e.split_once('@') else { return false };
    !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')
        && e.len() <= 254 && !e.chars().any(|c| c.is_whitespace() || c.is_control())
}

impl Account {
    /// A new account. `id` must be random.
    pub fn new(id: [u8; 16], handle: &str, name: &str, role: Role, now: u64) -> Result<Account, Invalid> {
        if !valid_handle(handle) { return Err(Invalid::Handle) }
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) { return Err(Invalid::Name) }
        Ok(Account {
            id, handle: handle.into(), name: name.into(), role, picture: None, email: None, email_verified: false,
            password: None, totp: None, recovery: Vec::new(), devices: Vec::new(), passport: None, created: now, other: Vec::new(),
        })
    }

    /// The first account on a system that had only the old single lock password: it keeps
    /// that password and becomes a Keyholder, so nobody is locked out by the upgrade.
    pub fn migrate(id: [u8; 16], handle: &str, name: &str, legacy_password: Option<&str>, now: u64) -> Result<Account, Invalid> {
        let mut a = Account::new(id, handle, name, Role::Keyholder, now)?;
        a.password = legacy_password.map(|p| p.trim_end().to_string());
        Ok(a)
    }

    pub fn set_email(&mut self, email: &str) -> Result<(), Invalid> {
        if !valid_email(email) { return Err(Invalid::Email) }
        if self.email.as_deref() != Some(email) { self.email_verified = false }
        self.email = Some(email.into());
        Ok(())
    }

    pub fn passkeys(&self) -> Vec<Passkey> { self.devices.iter().map(|d| d.passkey.clone()).collect() }

    pub fn encode(&self) -> String {
        let mut s = String::from(MAGIC);
        s.push('\n');
        let _ = writeln!(s, "id {}", hex(&self.id));
        let _ = writeln!(s, "handle {}", self.handle);
        let _ = writeln!(s, "name {}", esc(&self.name));
        let _ = writeln!(s, "role {}", match self.role { Role::Keyholder => "keyholder", Role::Person => "person", Role::Guest => "guest" });
        if let Some(p) = &self.picture { let _ = writeln!(s, "picture {}", esc(p)); }
        if let Some(e) = &self.email { let _ = writeln!(s, "email {}{}", esc(e), if self.email_verified { " verified" } else { "" }); }
        if let Some(p) = &self.password { let _ = writeln!(s, "password {}", p); }
        if let Some((secret, step)) = &self.totp { let _ = writeln!(s, "totp {} {}", totp::base32(secret), step); }
        for r in &self.recovery { let _ = writeln!(s, "recovery {}", hex(r)); }
        for d in &self.devices {
            let p = &d.passkey;
            let flags = (p.backed_up as u8) | (p.prf as u8) << 1;
            let _ = writeln!(s, "passkey {} {} {} {} {} {}", b64(&p.credential_id), b64(&p.public_key.to_cose().encode()), p.sign_count, flags, d.added, esc(&d.name));
        }
        if let Some((url, who)) = &self.passport { let _ = writeln!(s, "passport {} {}", esc(url), esc(who)); }
        let _ = writeln!(s, "created {}", self.created);
        for o in &self.other { s.push_str(o); s.push('\n'); }
        s
    }

    pub fn parse(text: &str) -> Result<Account, Invalid> {
        let mut lines = text.lines();
        if lines.next() != Some(MAGIC) { return Err(Invalid::Format) }
        let mut a = Account::new([0; 16], "x", "x", Role::Person, 0)?;
        let (mut have_id, mut have_handle, mut have_name) = (false, false, false);
        for line in lines.filter(|l| !l.is_empty()) {
            let (key, rest) = line.split_once(' ').unwrap_or((line, ""));
            let mut f = rest.split(' ');
            let bad = || Invalid::Format;
            match key {
                "id" => { a.id = unhex(rest).and_then(|v| v.try_into().ok()).ok_or_else(bad)?; have_id = true }
                "handle" => { if !valid_handle(rest) { return Err(Invalid::Handle) } a.handle = rest.into(); have_handle = true }
                "name" => { a.name = unesc(rest).ok_or_else(bad)?; have_name = true }
                "role" => a.role = match rest { "keyholder" => Role::Keyholder, "person" => Role::Person, "guest" => Role::Guest, _ => return Err(bad()) },
                "picture" => a.picture = Some(unesc(rest).ok_or_else(bad)?),
                "email" => {
                    a.email = Some(unesc(f.next().ok_or_else(bad)?).ok_or_else(bad)?);
                    a.email_verified = f.next() == Some("verified");
                }
                "password" => a.password = Some(rest.into()),
                "totp" => {
                    let secret = totp::unbase32(f.next().ok_or_else(bad)?).ok_or_else(bad)?;
                    let step = f.next().and_then(|n| n.parse().ok()).ok_or_else(bad)?;
                    a.totp = Some((secret, step));
                }
                "recovery" => a.recovery.push(unhex(rest).and_then(|v| v.try_into().ok()).ok_or_else(bad)?),
                "passkey" => {
                    let id = unb64(f.next().ok_or_else(bad)?).ok_or_else(bad)?;
                    let cose = unb64(f.next().ok_or_else(bad)?).ok_or_else(bad)?;
                    let public_key = PublicKey::from_cose(&Value::decode(&cose).map_err(|_| bad())?).map_err(|_| bad())?;
                    let sign_count = f.next().and_then(|n| n.parse().ok()).ok_or_else(bad)?;
                    let flags: u8 = f.next().and_then(|n| n.parse().ok()).ok_or_else(bad)?;
                    let added = f.next().and_then(|n| n.parse().ok()).ok_or_else(bad)?;
                    let name = unesc(f.next().unwrap_or("")).ok_or_else(bad)?;
                    a.devices.push(Device {
                        passkey: Passkey { credential_id: id, public_key, sign_count, backed_up: flags & 1 != 0, prf: flags & 2 != 0 },
                        name, added,
                    });
                }
                "passport" => {
                    let url = unesc(f.next().ok_or_else(bad)?).ok_or_else(bad)?;
                    let who = unesc(f.next().ok_or_else(bad)?).ok_or_else(bad)?;
                    a.passport = Some((url, who));
                }
                "created" => a.created = rest.parse().map_err(|_| bad())?,
                _ => a.other.push(line.into()),
            }
        }
        if !(have_id && have_handle && have_name) { return Err(Invalid::Format) }
        Ok(a)
    }
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b { let _ = write!(s, "{x:02x}"); }
    s
}

fn unhex(t: &str) -> Option<Vec<u8>> {
    if t.len() % 2 != 0 { return None }
    (0..t.len()).step_by(2).map(|i| u8::from_str_radix(t.get(i..i + 2)?, 16).ok()).collect()
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64(data: &[u8]) -> String {
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..c.len() + 1 { out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char) }
    }
    out
}

fn unb64(t: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut buf, mut bits) = (0u32, 0);
    for c in t.bytes() {
        buf = buf << 6 | B64.iter().position(|&a| a == c)? as u32;
        bits += 6;
        if bits >= 8 { bits -= 8; out.push((buf >> bits) as u8) }
    }
    Some(out)
}

/// Escapes `%`, space and control characters, so a value is one field on one line.
fn esc(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    for ch in t.chars() {
        if ch == '%' || ch == ' ' || ch.is_control() {
            let mut b = [0; 4];
            for x in ch.encode_utf8(&mut b).bytes() { let _ = write!(s, "%{x:02X}"); }
        } else { s.push(ch) }
    }
    s
}

fn unesc(t: &str) -> Option<String> {
    let b = t.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(t.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else { out.push(b[i]); i += 1 }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use leeloo_wink::webauthn::PublicKey;

    #[test]
    fn round_trips_every_field() {
        let mut a = Account::new([0xAB; 16], "andreas", "Andreas Xirtus 100% ✓", Role::Keyholder, 1_795_900_000).unwrap();
        a.picture = Some("/system/accounts/ab.png".into());
        a.set_email("andreas@example.org").unwrap();
        a.email_verified = true;
        a.password = Some("argon2id$m=2048,t=4,p=1$00$11".into());
        a.totp = Some((b"12345678901234567890".to_vec(), 42));
        a.recovery.push([7; 32]);
        a.devices.push(Device {
            passkey: Passkey { credential_id: alloc::vec![1, 2, 3, 250], public_key: PublicKey::Ed25519([9; 32]), sign_count: 5, backed_up: true, prf: true },
            name: "Andreas's iPhone".into(),
            added: 1_795_900_100,
        });
        a.passport = Some(("https://passport.xirtus.com".into(), "principal-1".into()));
        let text = a.encode();
        assert!(text.contains("name Andreas%20Xirtus%20100%25%20✓\n"), "{text}");
        let b = Account::parse(&text).unwrap();
        assert_eq!(a, b);
        // Lines from a newer version survive a read and write.
        let newer = text.clone() + "fingerprint 1 2 3\n";
        assert!(Account::parse(&newer).unwrap().encode().ends_with("fingerprint 1 2 3\n"));
    }

    #[test]
    fn migration_keeps_the_old_password_and_makes_a_keyholder() {
        let a = Account::migrate([1; 16], "andreas", "Andreas", Some("argon2id$m=2048,t=4,p=1$aa$bb\n"), 0).unwrap();
        assert_eq!(a.role, Role::Keyholder);
        assert_eq!(a.password.as_deref(), Some("argon2id$m=2048,t=4,p=1$aa$bb"));
    }

    #[test]
    fn refuses_bad_names_and_records() {
        assert_eq!(Account::new([0; 16], "Andreas", "A", Role::Keyholder, 0).unwrap_err(), Invalid::Handle);
        assert_eq!(Account::new([0; 16], "9lives", "A", Role::Keyholder, 0).unwrap_err(), Invalid::Handle);
        assert_eq!(Account::new([0; 16], "ok", "  ", Role::Keyholder, 0).unwrap_err(), Invalid::Name);
        let mut a = Account::new([0; 16], "ok", "Ok", Role::Person, 0).unwrap();
        assert_eq!(a.set_email("no-at-sign"), Err(Invalid::Email));
        assert!(Account::parse("leeloo-account 1\nhandle x\nname X\n").is_err(), "no id");
        assert!(Account::parse("something else\n").is_err());
    }
}
