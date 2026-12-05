// SPDX-License-Identifier: GPL-3.0-only
//! The outbox: mail written while offline, or whose server did not answer, waits here
//! and goes when the network is back. Tries back off (30 s, 1, 2, 4 … up to 30 min);
//! a refusal from the server (a bad address) stops the tries and asks the person.
//!
//! Text form: an `outbox` index (one line per message, tab fields), the messages
//! themselves kept by the program as `outbox/ID.eml`.
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Waiting for its next try (ms since boot, 0 = now).
    Waiting { next_ms: u64 },
    /// Sending now.
    Sending,
    /// The server refused it; the person must fix it.
    Refused(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queued {
    pub id: String,
    pub account: String,
    /// Bare address for MAIL FROM.
    pub from: String,
    /// Bare addresses for RCPT TO (To, Cc and Bcc).
    pub rcpt: Vec<String>,
    pub subject: String,
    pub tries: u32,
    pub last_error: String,
    pub state: State,
}

pub fn eml_path(id: &str) -> String { format!("outbox/{id}.eml") }

/// How long to wait after `tries` failed tries.
pub fn backoff_ms(tries: u32) -> u64 {
    if tries == 0 { return 0; }
    (30_000u64 << (tries - 1).min(6)).min(30 * 60_000)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outbox { pub items: Vec<Queued> }

impl Outbox {
    pub fn add(&mut self, id: &str, account: &str, from: &str, rcpt: Vec<String>, subject: &str) {
        self.items.push(Queued { id: id.into(), account: account.into(), from: from.into(), rcpt, subject: subject.into(), tries: 0, last_error: String::new(), state: State::Waiting { next_ms: 0 } });
    }
    /// The next message due at `now`, oldest first, marked as sending.
    pub fn take_due(&mut self, now: u64) -> Option<Queued> {
        let q = self.items.iter_mut().find(|q| matches!(q.state, State::Waiting { next_ms } if next_ms <= now))?;
        q.state = State::Sending;
        Some(q.clone())
    }
    /// It went: forget it (the program removes its file and files a copy in Sent).
    pub fn sent(&mut self, id: &str) -> Option<Queued> {
        let i = self.items.iter().position(|q| q.id == id)?;
        Some(self.items.remove(i))
    }
    /// The network or the server failed: try again later.
    pub fn failed(&mut self, id: &str, why: &str, now: u64) {
        if let Some(q) = self.items.iter_mut().find(|q| q.id == id) {
            q.tries += 1;
            q.last_error = why.into();
            q.state = State::Waiting { next_ms: now + backoff_ms(q.tries) };
        }
    }
    /// The server said no for good: hold it for the person.
    pub fn refused(&mut self, id: &str, why: &str) {
        if let Some(q) = self.items.iter_mut().find(|q| q.id == id) { q.last_error = why.into(); q.state = State::Refused(why.into()); }
    }
    /// Try everything again now (the network came back, or the person asked).
    pub fn retry_all(&mut self) {
        for q in &mut self.items { if !matches!(q.state, State::Refused(_)) { q.state = State::Waiting { next_ms: 0 }; } }
    }
    /// When the next try is due, if any is waiting.
    pub fn next_due(&self) -> Option<u64> {
        self.items.iter().filter_map(|q| match q.state { State::Waiting { next_ms } => Some(next_ms), _ => None }).min()
    }
    pub fn waiting(&self) -> usize { self.items.iter().filter(|q| !matches!(q.state, State::Refused(_))).count() }

    pub fn to_text(&self) -> String {
        let mut out = String::from("# Valentine outbox 1\n");
        for q in &self.items {
            let state = match &q.state { State::Refused(_) => "refused", _ => "waiting" };
            let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
            out.push_str(&format!("{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n", q.id, q.account, q.from, q.rcpt.join(","), clean(&q.subject), q.tries, state, clean(&q.last_error)));
        }
        out
    }
    /// After a restart every waiting message is due at once.
    pub fn parse(text: &str) -> Outbox {
        let items = text.lines().filter(|l| !l.starts_with('#')).filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            if f.len() < 8 { return None; }
            Some(Queued {
                id: f[0].into(), account: f[1].into(), from: f[2].into(), rcpt: f[3].split(',').filter(|s| !s.is_empty()).map(ToString::to_string).collect(),
                subject: f[4].into(), tries: f[5].parse().unwrap_or(0), last_error: f[7].into(),
                state: if f[6] == "refused" { State::Refused(f[7].into()) } else { State::Waiting { next_ms: 0 } },
            })
        }).collect();
        Outbox { items }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_backs_off_and_survives_restart() {
        let mut o = Outbox::default();
        o.add("a", "acc", "me@x.org", alloc::vec!["you@y.org".into()], "Hi\tthere");
        o.add("b", "acc", "me@x.org", alloc::vec!["z@y.org".into()], "Two");
        let q = o.take_due(0).unwrap();
        assert_eq!(q.id, "a");
        o.failed("a", "offline", 1000);
        assert_eq!(o.take_due(1000).unwrap().id, "b");
        o.refused("b", "550 no such user");
        assert!(o.take_due(20_000).is_none());
        assert_eq!(o.next_due(), Some(31_000));
        assert_eq!(o.take_due(31_000).unwrap().id, "a");
        o.failed("a", "offline", 31_000);
        assert_eq!(o.next_due(), Some(91_000));
        assert_eq!(backoff_ms(20), 30 * 60_000);
        let back = Outbox::parse(&o.to_text());
        assert_eq!(back.items.len(), 2);
        assert_eq!(back.items[0].state, State::Waiting { next_ms: 0 });
        assert_eq!(back.items[0].subject, "Hi there");
        assert_eq!(back.items[1].state, State::Refused("550 no such user".into()));
        assert_eq!(back.waiting(), 1);
        assert!(o.sent("a").is_some() && o.items.len() == 1);
    }
}
