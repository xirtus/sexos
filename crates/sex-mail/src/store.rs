// SPDX-License-Identifier: GPL-3.0-only
//! Valentine's offline store: accounts, folders and a summary of every message kept
//! on the computer, so the inbox opens, reads and searches with no network. Whole
//! messages are kept by the program as files of their own (`body_path`); this crate
//! does no I/O.
//!
//! The text form is one record per line, fields separated by tabs, with `\t`, `\n`
//! and `\\` escaped. Lines start with a record word: `account`, `folder`, `mail`.
//! Unknown words are skipped, so newer files open in older Valentines.
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::message::{self, Message};

/// The flags Valentine shows and changes.
pub mod flag {
    pub const SEEN: u8 = 1;
    pub const FLAGGED: u8 = 2;
    pub const ANSWERED: u8 = 4;
    pub const DRAFT: u8 = 8;
    pub const DELETED: u8 = 16;
    pub const FORWARDED: u8 = 32;
}

pub fn flags_from_imap(list: &[String]) -> u8 {
    let mut f = 0;
    for x in list {
        f |= match x.to_ascii_lowercase().as_str() {
            "\\seen" => flag::SEEN, "\\flagged" => flag::FLAGGED, "\\answered" => flag::ANSWERED,
            "\\draft" => flag::DRAFT, "\\deleted" => flag::DELETED, "$forwarded" => flag::FORWARDED, _ => 0,
        };
    }
    f
}
pub fn imap_flag(f: u8) -> &'static str {
    match f { flag::SEEN => "\\Seen", flag::FLAGGED => "\\Flagged", flag::ANSWERED => "\\Answered", flag::DRAFT => "\\Draft", flag::DELETED => "\\Deleted", _ => "$Forwarded" }
}

/// What a folder is for, from its IMAP special-use flag (RFC 6154) or its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role { Inbox, Drafts, Sent, Archive, Junk, Trash, Other }
impl Role {
    pub fn of(name: &str, flags: &[String]) -> Role {
        if name.eq_ignore_ascii_case("INBOX") { return Role::Inbox; }
        for f in flags {
            match f.to_ascii_lowercase().as_str() {
                "\\sent" => return Role::Sent, "\\drafts" => return Role::Drafts, "\\trash" => return Role::Trash,
                "\\junk" => return Role::Junk, "\\archive" | "\\all" => return Role::Archive, _ => {}
            }
        }
        let leaf = name.rsplit(['/', '.']).next().unwrap_or(name).to_ascii_lowercase();
        match leaf.as_str() {
            "sent" | "sent items" | "sent mail" | "sent messages" => Role::Sent,
            "drafts" => Role::Drafts,
            "trash" | "deleted items" | "deleted messages" | "bin" => Role::Trash,
            "junk" | "spam" | "junk e-mail" => Role::Junk,
            "archive" | "archives" | "all mail" => Role::Archive,
            _ => Role::Other,
        }
    }
    pub fn word(self) -> &'static str {
        match self { Role::Inbox => "inbox", Role::Drafts => "drafts", Role::Sent => "sent", Role::Archive => "archive", Role::Junk => "junk", Role::Trash => "trash", Role::Other => "other" }
    }
    fn from_word(w: &str) -> Role {
        [Role::Inbox, Role::Drafts, Role::Sent, Role::Archive, Role::Junk, Role::Trash].into_iter().find(|r| r.word() == w).unwrap_or(Role::Other)
    }
    /// The name Valentine shows for the folder.
    pub fn label(self) -> Option<&'static str> {
        match self { Role::Inbox => Some("Inbox"), Role::Drafts => Some("Drafts"), Role::Sent => Some("Sent"), Role::Archive => Some("Archive"), Role::Junk => Some("Junk"), Role::Trash => Some("Trash"), Role::Other => None }
    }
}

/// How the account signs in. The secret itself is always a keychain entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn { Password, OAuth }

/// One mail account. `entry` names the Leeloo keychain entry holding its password or
/// token; the value never reaches Valentine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub email: String,
    pub user: String,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub sign_in: SignIn,
    pub entry: String,
    /// Shown under the person's messages.
    pub signature: String,
}

impl Account {
    /// `Name <email>` for From.
    pub fn from_header(&self) -> String {
        if self.name.is_empty() { self.email.clone() } else { format!("{} <{}>", message::encode_word(&self.name), self.email) }
    }
    /// The hosts the keychain entry must allow.
    pub fn hosts(&self) -> String {
        if self.imap_host == self.smtp_host { self.imap_host.clone() } else { format!("{},{}", self.imap_host, self.smtp_host) }
    }
}

/// Well-known providers: (domain suffixes, IMAP host, SMTP host, sign-in, where to get
/// an app password). Ports are 993 and 465 (TLS from the first byte).
pub struct Provider { pub domains: &'static [&'static str], pub imap: &'static str, pub smtp: &'static str, pub sign_in: SignIn, pub help: &'static str }
pub const PROVIDERS: &[Provider] = &[
    Provider { domains: &["gmail.com", "googlemail.com"], imap: "imap.gmail.com", smtp: "smtp.gmail.com", sign_in: SignIn::Password, help: "Use an app password from myaccount.google.com/apppasswords" },
    Provider { domains: &["fastmail.com", "fastmail.fm", "messagingengine.com"], imap: "imap.fastmail.com", smtp: "smtp.fastmail.com", sign_in: SignIn::Password, help: "Use an app password from Fastmail's Settings > Privacy & Security" },
    Provider { domains: &["outlook.com", "hotmail.com", "live.com", "msn.com"], imap: "outlook.office365.com", smtp: "smtp-mail.outlook.com", sign_in: SignIn::OAuth, help: "Microsoft accounts sign in with OAuth (coming soon)" },
    Provider { domains: &["icloud.com", "me.com", "mac.com"], imap: "imap.mail.me.com", smtp: "smtp.mail.me.com", sign_in: SignIn::Password, help: "Use an app-specific password from account.apple.com" },
    Provider { domains: &["yahoo.com", "ymail.com"], imap: "imap.mail.yahoo.com", smtp: "smtp.mail.yahoo.com", sign_in: SignIn::Password, help: "Use an app password from Yahoo's Account Security page" },
    Provider { domains: &["proton.me", "protonmail.com"], imap: "127.0.0.1", smtp: "127.0.0.1", sign_in: SignIn::Password, help: "Proton needs its Bridge, which SexOS can't run yet" },
    Provider { domains: &["posteo.de", "posteo.net"], imap: "posteo.de", smtp: "posteo.de", sign_in: SignIn::Password, help: "Your Posteo password" },
    Provider { domains: &["mailbox.org"], imap: "imap.mailbox.org", smtp: "smtp.mailbox.org", sign_in: SignIn::Password, help: "Your mailbox.org password" },
    Provider { domains: &["gmx.net", "gmx.de", "gmx.com"], imap: "imap.gmx.net", smtp: "mail.gmx.net", sign_in: SignIn::Password, help: "Turn on IMAP in GMX's settings first" },
];

pub fn provider_for(email: &str) -> Option<&'static Provider> {
    let domain = email.rsplit('@').next()?.to_ascii_lowercase();
    PROVIDERS.iter().find(|p| p.domains.iter().any(|d| domain == *d))
}

/// An account for `email` with its provider's servers filled in where known, else
/// `imap.DOMAIN` and `smtp.DOMAIN` for the person to check.
pub fn guess_account(name: &str, email: &str) -> Account {
    let domain = email.rsplit('@').next().unwrap_or("").to_ascii_lowercase();
    let (imap, smtp, sign_in) = match provider_for(email) {
        Some(p) => (p.imap.to_string(), p.smtp.to_string(), p.sign_in),
        None if !domain.is_empty() => (format!("imap.{domain}"), format!("smtp.{domain}"), SignIn::Password),
        None => (String::new(), String::new(), SignIn::Password),
    };
    Account {
        id: entry_name(email), name: name.into(), email: email.into(), user: email.into(), imap_host: imap, imap_port: 993, smtp_host: smtp, smtp_port: 465,
        sign_in, entry: entry_name(email), signature: String::new(),
    }
}

/// The keychain entry name for an address: `mail.` and the address with `@` as `.at.`,
/// cut to the keychain's 64-byte names (`mail.me.at.example.org`).
pub fn entry_name(email: &str) -> String {
    let mut s = String::from("mail.");
    for c in email.chars() {
        match c { '@' => s.push_str(".at."), c if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' => s.push(c.to_ascii_lowercase()), _ => s.push('_') }
    }
    s.truncate(64);
    s
}

/// One message as the lists show it, without its body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub uid: u32,
    pub flags: u8,
    /// Unix seconds from the Date header (0 when it had none).
    pub date: i64,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub message_id: String,
    pub in_reply_to: String,
    /// Space-separated.
    pub references: String,
    pub size: u32,
    /// The start of the text, on one line, for the list and the search.
    pub snippet: String,
    pub attachments: u16,
    /// The body is in the store (`body_path`).
    pub cached: bool,
}

pub const SNIPPET_CHARS: usize = 600;

/// One line of up to `n` characters from a message's text, quoted lines and
/// signature skipped.
pub fn snippet(m: &Message, n: usize) -> String {
    let text = m.text.clone().or_else(|| m.html.as_deref().map(strip_html)).unwrap_or_default();
    let mut out = String::new();
    for line in text.lines() {
        let l = line.trim();
        if l == "--" || l == "-- " { break; }
        if l.is_empty() || l.starts_with('>') { continue; }
        if !out.is_empty() { out.push(' '); }
        out.push_str(l);
        if out.chars().count() >= n { break; }
    }
    out.chars().take(n).collect()
}

/// The visible text of HTML, roughly: tags dropped, common entities decoded, script
/// and style skipped.
pub fn strip_html(h: &str) -> String {
    let mut out = String::new();
    let mut rest = h;
    let mut skip_until: Option<&str> = None;
    while let Some(lt) = rest.find('<') {
        if skip_until.is_none() { out.push_str(&rest[..lt]); }
        let Some(gt) = rest[lt..].find('>') else { rest = ""; break };
        let tag = rest[lt + 1..lt + gt].trim().to_ascii_lowercase();
        rest = &rest[lt + gt + 1..];
        if let Some(end) = skip_until { if tag.starts_with(end) { skip_until = None; } continue; }
        if tag.starts_with("script") { skip_until = Some("/script"); } else if tag.starts_with("style") { skip_until = Some("/style"); }
        if ["br", "p", "/p", "div", "/div", "tr", "li", "h1", "h2", "h3"].iter().any(|t| tag == *t || tag.starts_with(&format!("{t} ")) || tag.starts_with(&format!("{t}/"))) { out.push('\n'); }
    }
    if skip_until.is_none() { out.push_str(rest); }
    out.replace("&nbsp;", " ").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'")
}

impl Summary {
    pub fn of(uid: u32, flags: u8, raw: &[u8]) -> Summary {
        let m = message::parse(raw);
        let h = &m.headers;
        Summary {
            uid, flags, date: h.get("date").and_then(crate::date::parse).unwrap_or(0),
            from: m.from(), to: h.text("to").unwrap_or_default(), cc: h.text("cc").unwrap_or_default(), subject: m.subject(),
            message_id: m.message_id().unwrap_or_default(), in_reply_to: m.in_reply_to().unwrap_or_default(), references: m.references().join(" "),
            size: raw.len() as u32, snippet: snippet(&m, SNIPPET_CHARS), attachments: m.attachments.len().min(u16::MAX as usize) as u16, cached: true,
        }
    }
    pub fn seen(&self) -> bool { self.flags & flag::SEEN != 0 }
    pub fn flagged(&self) -> bool { self.flags & flag::FLAGGED != 0 }
    /// The sender's name, or the address when there is none.
    pub fn from_name(&self) -> String { display_name(&self.from) }
}

/// `Renée <r@x>` → `Renée`; `r@x` → `r@x`.
pub fn display_name(v: &str) -> String {
    match v.find('<') {
        Some(i) if !v[..i].trim().is_empty() => v[..i].trim().trim_matches('"').to_string(),
        _ => message::address(v).to_string(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Folder {
    pub account: String,
    pub name: String,
    pub role: Option<Role>,
    pub uid_validity: u32,
    pub uid_next: u32,
    /// Newest last (by UID).
    pub mail: Vec<Summary>,
}

impl Folder {
    pub fn role(&self) -> Role { self.role.unwrap_or(Role::Other) }
    pub fn unread(&self) -> usize { self.mail.iter().filter(|m| !m.seen() && m.flags & flag::DELETED == 0).count() }
    pub fn get(&self, uid: u32) -> Option<&Summary> { self.mail.binary_search_by_key(&uid, |m| m.uid).ok().map(|i| &self.mail[i]) }
    pub fn get_mut(&mut self, uid: u32) -> Option<&mut Summary> { self.mail.binary_search_by_key(&uid, |m| m.uid).ok().map(move |i| &mut self.mail[i]) }
    /// Adds or replaces, keeping UID order.
    pub fn put(&mut self, s: Summary) {
        match self.mail.binary_search_by_key(&s.uid, |m| m.uid) { Ok(i) => self.mail[i] = s, Err(i) => self.mail.insert(i, s) }
    }
    pub fn remove(&mut self, uid: u32) -> Option<Summary> { self.mail.binary_search_by_key(&uid, |m| m.uid).ok().map(|i| self.mail.remove(i)) }
    /// What the folder is called in the sidebar.
    pub fn label(&self) -> String {
        self.role().label().map(String::from).unwrap_or_else(|| self.name.rsplit(['/', '.']).next().unwrap_or(&self.name).to_string())
    }
}

/// Everything Valentine keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mailstore {
    pub accounts: Vec<Account>,
    pub folders: Vec<Folder>,
}

/// Where a message's whole text is kept, under the store's folder: one folder per
/// account and mailbox (named by a hash, since mailbox names may hold anything).
pub fn body_path(account: &str, folder: &str, uid_validity: u32, uid: u32) -> String {
    format!("mail/{}/{:08x}-{uid_validity}/{uid}.eml", safe(account), fnv(folder.as_bytes()))
}
pub fn folder_dir(account: &str, folder: &str, uid_validity: u32) -> String {
    format!("mail/{}/{:08x}-{uid_validity}", safe(account), fnv(folder.as_bytes()))
}
fn safe(s: &str) -> String { s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect() }
fn fnv(b: &[u8]) -> u32 { b.iter().fold(0x811c_9dc5u32, |h, c| (h ^ *c as u32).wrapping_mul(0x0100_0193)) }

fn esc(s: &str, out: &mut String) {
    for c in s.chars() { match c { '\t' => out.push_str("\\t"), '\n' => out.push_str("\\n"), '\r' => {}, '\\' => out.push_str("\\\\"), c => out.push(c) } }
}
fn unesc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' { out.push(c); continue; }
        match it.next() { Some('t') => out.push('\t'), Some('n') => out.push('\n'), Some(c) => out.push(c), None => {} }
    }
    out
}
fn line(out: &mut String, fields: &[&str]) {
    for (i, f) in fields.iter().enumerate() { if i > 0 { out.push('\t'); } esc(f, out); }
    out.push('\n');
}

impl Mailstore {
    pub fn account(&self, id: &str) -> Option<&Account> { self.accounts.iter().find(|a| a.id == id) }
    pub fn folder(&self, account: &str, name: &str) -> Option<&Folder> { self.folders.iter().find(|f| f.account == account && f.name == name) }
    pub fn folder_mut(&mut self, account: &str, name: &str) -> Option<&mut Folder> { self.folders.iter_mut().find(|f| f.account == account && f.name == name) }
    /// The account's folder with `role` (its first, if several claim it).
    pub fn folder_with(&self, account: &str, role: Role) -> Option<&Folder> { self.folders.iter().find(|f| f.account == account && f.role() == role) }
    /// The folder, made empty if it was not there.
    pub fn folder_entry(&mut self, account: &str, name: &str) -> &mut Folder {
        if let Some(i) = self.folders.iter().position(|f| f.account == account && f.name == name) { return &mut self.folders[i]; }
        self.folders.push(Folder { account: account.into(), name: name.into(), ..Folder::default() });
        self.folders.last_mut().unwrap()
    }
    /// An account's folders in sidebar order: Inbox, Drafts, Sent, Archive, Junk,
    /// Trash, then the rest by name.
    pub fn sidebar(&self, account: &str) -> Vec<&Folder> {
        let mut v: Vec<&Folder> = self.folders.iter().filter(|f| f.account == account).collect();
        v.sort_by(|a, b| a.role().cmp(&b.role()).then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())));
        v
    }
    pub fn put_account(&mut self, a: Account) {
        match self.accounts.iter().position(|x| x.id == a.id) { Some(i) => self.accounts[i] = a, None => self.accounts.push(a) }
    }
    /// Forgets an account and everything kept for it.
    pub fn remove_account(&mut self, id: &str) {
        self.accounts.retain(|a| a.id != id);
        self.folders.retain(|f| f.account != id);
    }

    pub fn to_text(&self) -> String {
        let mut out = String::from("# Valentine mail store 1\n");
        for a in &self.accounts {
            let (ip, sp) = (a.imap_port.to_string(), a.smtp_port.to_string());
            line(&mut out, &["account", &a.id, &a.name, &a.email, &a.user, &a.imap_host, &ip, &a.smtp_host, &sp, if a.sign_in == SignIn::OAuth { "oauth" } else { "password" }, &a.entry, &a.signature]);
        }
        for f in &self.folders {
            let (v, n) = (f.uid_validity.to_string(), f.uid_next.to_string());
            line(&mut out, &["folder", &f.account, &f.name, f.role.map_or("", Role::word), &v, &n]);
            for m in &f.mail {
                let (uid, fl, d, sz, at) = (m.uid.to_string(), m.flags.to_string(), m.date.to_string(), m.size.to_string(), m.attachments.to_string());
                line(&mut out, &["mail", &uid, &fl, &d, &m.from, &m.to, &m.cc, &m.subject, &m.message_id, &m.in_reply_to, &m.references, &sz, &m.snippet, &at, if m.cached { "1" } else { "0" }]);
            }
        }
        out
    }

    pub fn parse(text: &str) -> Mailstore {
        let mut s = Mailstore::default();
        for l in text.lines() {
            let f: Vec<String> = l.split('\t').map(unesc).collect();
            let g = |i: usize| f.get(i).cloned().unwrap_or_default();
            match f[0].as_str() {
                "account" if f.len() >= 11 => s.accounts.push(Account {
                    id: g(1), name: g(2), email: g(3), user: g(4), imap_host: g(5), imap_port: g(6).parse().unwrap_or(993), smtp_host: g(7), smtp_port: g(8).parse().unwrap_or(465),
                    sign_in: if g(9) == "oauth" { SignIn::OAuth } else { SignIn::Password }, entry: g(10), signature: g(11),
                }),
                "folder" if f.len() >= 6 => s.folders.push(Folder {
                    account: g(1), name: g(2), role: if g(3).is_empty() { None } else { Some(Role::from_word(&g(3))) }, uid_validity: g(4).parse().unwrap_or(0), uid_next: g(5).parse().unwrap_or(0), mail: Vec::new(),
                }),
                "mail" if f.len() >= 15 => if let Some(folder) = s.folders.last_mut() {
                    folder.put(Summary {
                        uid: g(1).parse().unwrap_or(0), flags: g(2).parse().unwrap_or(0), date: g(3).parse().unwrap_or(0), from: g(4), to: g(5), cc: g(6), subject: g(7),
                        message_id: g(8), in_reply_to: g(9), references: g(10), size: g(11).parse().unwrap_or(0), snippet: g(12), attachments: g(13).parse().unwrap_or(0), cached: g(14) == "1",
                    });
                },
                _ => {}
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn store_round_trips_and_guesses() {
        let mut s = Mailstore::default();
        let mut a = guess_account("Renée", "renee@gmail.com");
        a.signature = "R.\n\tsent from SexOS".into();
        assert_eq!((a.imap_host.as_str(), a.smtp_host.as_str(), a.entry.as_str()), ("imap.gmail.com", "smtp.gmail.com", "mail.renee.at.gmail.com"));
        assert_eq!(a.from_header(), "=?UTF-8?B?UmVuw6ll?= <renee@gmail.com>");
        assert_eq!(guess_account("", "x@example.org").imap_host, "imap.example.org");
        s.put_account(a.clone());
        let f = s.folder_entry(&a.id, "INBOX");
        f.role = Some(Role::Inbox);
        f.uid_validity = 7;
        f.put(Summary::of(3, flag::SEEN, b"From: A <a@x>\r\nSubject: tab\there\r\nDate: Sat, 14 Nov 2026 02:00:00 +0000\r\n\r\nHello\\world\r\n> quoted\r\nmore\r\n-- \r\nsig\r\n"));
        f.put(Summary { uid: 1, subject: "first".into(), ..Summary::default() });
        assert_eq!(f.mail.iter().map(|m| m.uid).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(f.get(3).unwrap().snippet, "Hello\\world more");
        assert_eq!(f.unread(), 1);
        s.folder_entry(&a.id, "[Gmail]/Sent Mail").role = Some(Role::of("[Gmail]/Sent Mail", &["\\Sent".into()]));
        let text = s.to_text();
        let back = Mailstore::parse(&text);
        assert_eq!(back, s);
        assert_eq!(back.sidebar(&a.id).iter().map(|f| f.label()).collect::<Vec<_>>(), ["Inbox", "Sent"]);
        assert_eq!(Role::of("INBOX.Spam", &[]), Role::Junk);
        assert!(body_path(&a.id, "INBOX", 7, 3).ends_with("-7/3.eml"));
        assert_eq!(strip_html("<p>Hi&nbsp;<b>you</b></p><style>x{}</style><script>bad()</script>ok"), "\nHi you\nok");
    }
}
