// SPDX-License-Identifier: GPL-3.0-only
//! `authorized_keys` for SexOS's SSH server (sexgate).
//!
//! The format is OpenSSH's (`[options] type base64 [comment]`), so the same file works
//! on Linux, with one SexOS option on top: `caps="cap://... cap://..."` lists the only
//! capabilities a session logged in with that key receives. A key without `caps`
//! gets none: it can log in, but its session can reach nothing. There is no root and
//! no ambient user rights to fall back on.
//!
//! Understood options: `caps`, `command` (forced command), `no-pty`, `restrict`
//! (no PTY, no forwarding; SexOS never forwards anyway). Any other option makes the
//! line unusable, as OpenSSH does, rather than being silently ignored.
use crate::keys::unbase64;
use crate::wire::Reader;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorizedKey {
    /// The SSH public key blob (`string "ssh-ed25519" || string key`).
    pub blob: Vec<u8>,
    pub comment: String,
    /// `cap://` tokens the session is seeded with, in file order.
    pub caps: Vec<String>,
    /// A forced command: every exec, shell or subsystem request runs this instead.
    pub command: Option<String>,
    pub no_pty: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineError { pub line: usize, pub reason: &'static str }

/// Parses a whole file. Lines that cannot be used are returned as errors (1-based line
/// numbers) so the daemon can log them; the rest still work.
pub fn parse(text: &str) -> (Vec<AuthorizedKey>, Vec<LineError>) {
    let (mut keys, mut errors) = (Vec::new(), Vec::new());
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') { continue; }
        match parse_line(line) { Ok(k) => keys.push(k), Err(reason) => errors.push(LineError { line: i + 1, reason }) }
    }
    (keys, errors)
}

fn parse_line(line: &str) -> Result<AuthorizedKey, &'static str> {
    let (options, rest) = if line.starts_with("ssh-") { ("", line) } else { split_options(line)? };
    let mut parts = rest.split_whitespace();
    let kind = parts.next().ok_or("no key")?;
    let b64 = parts.next().ok_or("no key")?;
    let comment = parts.collect::<Vec<_>>().join(" ");
    if kind != "ssh-ed25519" { return Err("only ssh-ed25519 keys are accepted"); }
    let blob = unbase64(b64).ok_or("key is not base64")?;
    let mut r = Reader::new(&blob);
    if r.string().ok() != Some(&b"ssh-ed25519"[..]) || r.string().map(|k| k.len()).ok() != Some(32) || !r.rest().is_empty() { return Err("key blob is not ssh-ed25519"); }
    let mut key = AuthorizedKey { blob, comment, caps: Vec::new(), command: None, no_pty: false };
    for opt in options_list(options)? {
        let (name, value) = match opt.split_once('=') { Some((n, v)) => (n, Some(unquote(v)?)), None => (opt, None) };
        match (name.to_ascii_lowercase().as_str(), value) {
            ("caps", Some(v)) => {
                for c in v.split(|ch: char| ch == ' ' || ch == ',').filter(|c| !c.is_empty()) {
                    if !c.starts_with("cap://") || c.len() == "cap://".len() { return Err("caps holds something that is not a cap:// token"); }
                    key.caps.push(c.to_string());
                }
            }
            ("command", Some(v)) => key.command = Some(v),
            ("no-pty", None) => key.no_pty = true,
            ("restrict", None) => key.no_pty = true,
            // Forwarding is never offered, so saying no to it changes nothing.
            ("no-port-forwarding" | "no-agent-forwarding" | "no-x11-forwarding" | "no-user-rc", None) => {}
            _ => return Err("unknown option"),
        }
    }
    Ok(key)
}

/// Splits `opts key...` where options may hold quoted spaces.
fn split_options(line: &str) -> Result<(&str, &str), &'static str> {
    let mut quoted = false;
    for (i, ch) in line.char_indices() {
        match ch { '"' => quoted = !quoted, ' ' | '\t' if !quoted => return Ok((&line[..i], line[i..].trim_start())), _ => {} }
    }
    Err("no key after the options")
}

fn options_list(options: &str) -> Result<Vec<&str>, &'static str> {
    let (mut out, mut start, mut quoted) = (Vec::new(), 0, false);
    for (i, ch) in options.char_indices() {
        match ch { '"' => quoted = !quoted, ',' if !quoted => { out.push(&options[start..i]); start = i + 1; } _ => {} }
    }
    if quoted { return Err("unterminated quote"); }
    if start < options.len() { out.push(&options[start..]); }
    Ok(out.into_iter().filter(|o| !o.is_empty()).collect())
}

fn unquote(v: &str) -> Result<String, &'static str> {
    let inner = v.strip_prefix('"').and_then(|v| v.strip_suffix('"')).ok_or("option value must be quoted")?;
    Ok(inner.replace("\\\"", "\""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::Ed25519;

    #[test]
    fn reads_caps_and_openssh_options() {
        let k = Ed25519::from_seed([7; 32]);
        let line = k.authorized_line();
        let text = alloc::format!(
            "# fleet\n{line} plain\ncaps=\"cap://sexfiles/zima/backups?ops=rw cap://sexctl/pods/edge-proxy?ops=restart\",no-agent-forwarding {line} admin@deluxe\n\
             command=\"x9 serve\",restrict {line}\nfrom=\"10.0.0.1\" {line}\nssh-rsa AAAA old\ncaps=\"/etc\" {line}\n"
        );
        let (keys, errors) = parse(&text);
        assert_eq!(keys.len(), 3);
        assert!(keys[0].caps.is_empty() && keys[0].comment == "plain");
        assert_eq!(keys[1].caps, ["cap://sexfiles/zima/backups?ops=rw", "cap://sexctl/pods/edge-proxy?ops=restart"]);
        assert_eq!(keys[1].comment, "admin@deluxe");
        assert_eq!(keys[2].command.as_deref(), Some("x9 serve"));
        assert!(keys[2].no_pty);
        assert_eq!(keys[0].blob, k.public_blob());
        assert_eq!(errors.iter().map(|e| (e.line, e.reason)).collect::<Vec<_>>(), [
            (5, "unknown option"), (6, "only ssh-ed25519 keys are accepted"), (7, "caps holds something that is not a cap:// token"),
        ]);
    }
}
