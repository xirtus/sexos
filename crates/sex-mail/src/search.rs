// SPDX-License-Identifier: GPL-3.0-only
//! Searching the offline store, the way Mail.app and KMail's quick search do: words
//! match the sender, recipients, subject and text, all of them must match, and a few
//! keys narrow it: `from:`, `to:`, `subject:`, `is:unread`, `is:flagged`,
//! `has:attachment`, `"exact phrase"`, and `-word` to leave out.
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::store::{flag, Mailstore, Summary};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Term { Any(String), Not(String), From(String), To(String), Subject(String), Unread, Flagged, Attachment }

/// A parsed query.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query { terms: Vec<Term> }

fn fold(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).map(|c| match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a', 'è' | 'é' | 'ê' | 'ë' => 'e', 'ì' | 'í' | 'î' | 'ï' => 'i',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o', 'ù' | 'ú' | 'û' | 'ü' => 'u', 'ç' => 'c', 'ñ' => 'n', c => c,
    }).collect()
}

impl Query {
    pub fn parse(q: &str) -> Query {
        let mut terms = Vec::new();
        let mut words: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut quoted = false;
        for c in q.chars() {
            match c {
                '"' => { quoted = !quoted; if !quoted && !cur.is_empty() { words.push(core::mem::take(&mut cur)); } }
                c if c.is_whitespace() && !quoted => { if !cur.is_empty() { words.push(core::mem::take(&mut cur)); } }
                c => cur.push(c),
            }
        }
        if !cur.is_empty() { words.push(cur); }
        for w in words {
            let lw = fold(&w);
            let t = if let Some(v) = lw.strip_prefix("from:") { Term::From(v.into()) }
                else if let Some(v) = lw.strip_prefix("to:") { Term::To(v.into()) }
                else if let Some(v) = lw.strip_prefix("subject:") { Term::Subject(v.into()) }
                else if lw == "is:unread" { Term::Unread }
                else if lw == "is:flagged" || lw == "is:starred" { Term::Flagged }
                else if lw == "has:attachment" || lw == "has:attachments" { Term::Attachment }
                else if let Some(v) = lw.strip_prefix('-').filter(|v| !v.is_empty()) { Term::Not(v.into()) }
                else { Term::Any(lw) };
            if !matches!(&t, Term::Any(v) | Term::From(v) | Term::To(v) | Term::Subject(v) if v.is_empty()) { terms.push(t); }
        }
        Query { terms }
    }
    pub fn is_empty(&self) -> bool { self.terms.is_empty() }

    pub fn matches(&self, m: &Summary) -> bool {
        let all = || fold(&[m.from.as_str(), &m.to, &m.cc, &m.subject, &m.snippet].join("\n"));
        let mut text: Option<String> = None;
        self.terms.iter().all(|t| match t {
            Term::Any(w) => text.get_or_insert_with(all).contains(w.as_str()),
            Term::Not(w) => !text.get_or_insert_with(all).contains(w.as_str()),
            Term::From(w) => fold(&m.from).contains(w.as_str()),
            Term::To(w) => fold(&m.to).contains(w.as_str()) || fold(&m.cc).contains(w.as_str()),
            Term::Subject(w) => fold(&m.subject).contains(w.as_str()),
            Term::Unread => m.flags & flag::SEEN == 0,
            Term::Flagged => m.flags & flag::FLAGGED != 0,
            Term::Attachment => m.attachments > 0,
        })
    }
}

/// A search hit: (account, folder, uid).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit { pub account: String, pub folder: String, pub uid: u32, pub date: i64 }

/// Every match in the store (or in one account), newest first, at most `max`.
pub fn search(s: &Mailstore, account: Option<&str>, q: &Query, max: usize) -> Vec<Hit> {
    let mut hits: Vec<Hit> = s.folders.iter().filter(|f| account.is_none_or(|a| a == f.account))
        .flat_map(|f| f.mail.iter().filter(|m| m.flags & flag::DELETED == 0 && q.matches(m)).map(move |m| Hit { account: f.account.clone(), folder: f.name.to_string(), uid: m.uid, date: m.date }))
        .collect();
    hits.sort_by(|a, b| b.date.cmp(&a.date).then(b.uid.cmp(&a.uid)));
    hits.truncate(max);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Folder;
    #[test]
    fn queries() {
        let m = |uid, from: &str, subject: &str, flags, att| Summary { uid, from: from.into(), subject: subject.into(), flags, attachments: att, date: uid as i64, ..Summary::default() };
        let mut s = Mailstore::default();
        s.folders.push(Folder { account: "a".into(), name: "INBOX".into(), mail: alloc::vec![
            m(1, "Renée <r@x>", "Café ce soir", flag::SEEN, 0),
            m(2, "Bob <b@y>", "Invoice March", 0, 1),
            m(3, "Bob <b@y>", "Dinner \"at seven\"", flag::FLAGGED, 0),
        ], ..Folder::default() });
        let uids = |q: &str| search(&s, None, &Query::parse(q), 10).iter().map(|h| h.uid).collect::<Vec<_>>();
        assert_eq!(uids("cafe"), [1]);
        assert_eq!(uids("from:bob"), [3, 2]);
        assert_eq!(uids("from:bob -invoice"), [3]);
        assert_eq!(uids("is:unread"), [3, 2]);
        assert_eq!(uids("has:attachment bob"), [2]);
        assert_eq!(uids("\"at seven\""), [3]);
        assert_eq!(uids("is:flagged subject:dinner"), [3]);
        assert!(Query::parse("  ").is_empty());
    }
}
