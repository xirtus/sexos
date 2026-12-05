// Host gate for Valentine's engine (lane L10): a keychain sign-in that never shows the
// app the password, offline sync with flags, removals and a UIDVALIDITY reset, moving
// to Trash, search over the store, and the outbox sending once the server answers.
use sex_mail::fixture::{FixtureConn, Store};
use sex_mail::search::{search, Query};
use sex_mail::store::{self, flag, Mailstore, Role};
use sex_mail::sync::{self, MemoryBodies};
use sex_mail::{compose, imap, outbox, smtp, Auth, Conn, Mech};

/// What the network service does on SexOS: fills the keychain value into the line on
/// the way out. The app side only ever holds the placeholder.
struct Keyholder { inner: FixtureConn, sent_placeholder: bool }
impl Conn for Keyholder {
    fn write_all(&mut self, d: &[u8]) -> sex_mail::Result<()> { self.inner.write_all(d) }
    fn read(&mut self, b: &mut [u8]) -> sex_mail::Result<usize> { self.inner.read(b) }
    fn write_secret(&mut self, d: &[u8]) -> sex_mail::Result<()> {
        assert!(!String::from_utf8_lossy(d).contains("bob-app-password"));
        self.sent_placeholder = true;
        let filled = leeloo_keychain::fill(d, b"mail.bob.at.example.org", b"bob-app-password", 2048).map_err(|_| sex_mail::Error::Io)?;
        self.inner.write_all(&filled)
    }
}

fn mail(from: &str, subject: &str, body: &str, date: &str) -> Vec<u8> {
    format!("From: {from}\r\nTo: bob@example.org\r\nSubject: {subject}\r\nDate: {date}\r\nMessage-ID: <{subject}@x>\r\n\r\n{body}\r\n").into_bytes()
}

#[test]
fn offline_sync_search_and_outbox() {
    let srv = Store::shared();
    srv.borrow_mut().add_user("bob@example.org", "bob-app-password");
    srv.borrow_mut().add_user("alice@example.org", "alice-pw");
    for (i, s) in ["one", "two", "three", "four", "five"].iter().enumerate() {
        srv.borrow_mut().deliver("bob@example.org", "INBOX", vec![], mail("Alice <alice@example.org>", s, &format!("body {s} café"), &format!("Sat, 14 Nov 2026 0{i}:00:00 +0000")));
    }

    let account = store::guess_account("Bob", "bob@example.org");
    let mut st = Mailstore::default();
    st.put_account(account.clone());
    let a = account.id.as_str();
    let mut bodies = MemoryBodies::default();

    let mut c = imap::Client::connect(Keyholder { inner: FixtureConn::imap(&srv), sent_placeholder: false }).unwrap();
    // Without the keychain the app can't sign in at all.
    let mut plain = imap::Client::connect(FixtureConn::imap(&srv)).unwrap();
    assert!(plain.authenticate(&Auth::Keychain { mech: Mech::Plain, user: "bob@example.org", entry: &account.entry }).is_err());
    c.authenticate(&Auth::Keychain { mech: Mech::Plain, user: "bob@example.org", entry: &account.entry }).unwrap();
    c.capability().unwrap();
    assert!(c.has("MOVE"));

    let names = sync::folders(&mut c, &mut st, a, &mut bodies).unwrap();
    assert_eq!(names, ["INBOX", "Drafts", "Sent", "Trash"]);
    assert_eq!(st.folder(a, "Trash").unwrap().role(), Role::Trash);

    // First round takes the newest three, the next round the rest.
    let r = sync::folder(&mut c, &mut st, a, "INBOX", 3, &mut bodies).unwrap();
    assert_eq!((r.new.clone(), r.more), (vec![3, 4, 5], true));
    let r = sync::folder(&mut c, &mut st, a, "INBOX", 3, &mut bodies).unwrap();
    assert_eq!((r.new.clone(), r.more), (vec![1, 2], false));
    assert_eq!(st.folder(a, "INBOX").unwrap().mail.len(), 5);
    assert_eq!(bodies.0.len(), 5);
    assert_eq!(st.folder(a, "INBOX").unwrap().unread(), 5);

    // Another client reads one and deletes one; ours follows.
    srv.borrow_mut().set_flags("bob@example.org", "INBOX", 2, vec!["\\Seen".into()]);
    srv.borrow_mut().expunge("bob@example.org", "INBOX", 4);
    let r = sync::folder(&mut c, &mut st, a, "INBOX", 50, &mut bodies).unwrap();
    assert_eq!((r.changed, r.removed, r.new.len()), (1, 1, 0));
    assert!(st.folder(a, "INBOX").unwrap().get(2).unwrap().seen());
    assert_eq!(bodies.0.len(), 4);

    // Flag here, move to Trash here.
    sync::set_flag(&mut c, &mut st, a, "INBOX", 1, flag::FLAGGED, true).unwrap();
    assert!(srv.borrow().messages("bob@example.org", "INBOX")[0].flags.iter().any(|f| f == "\\Flagged"));
    sync::move_to(&mut c, &mut st, a, "INBOX", 3, "Trash", &mut bodies).unwrap();
    assert_eq!(srv.borrow().messages("bob@example.org", "Trash").len(), 1);
    sync::folder(&mut c, &mut st, a, "Trash", 50, &mut bodies).unwrap();
    let trash_uid = st.folder(a, "Trash").unwrap().mail[0].uid;
    sync::expunge(&mut c, &mut st, a, "Trash", trash_uid, &mut bodies).unwrap();
    assert!(srv.borrow().messages("bob@example.org", "Trash").is_empty());

    // Search works offline over what is kept.
    let hits = search(&st, None, &Query::parse("cafe is:flagged"), 10);
    assert_eq!(hits.iter().map(|h| h.uid).collect::<Vec<_>>(), [1]);
    assert_eq!(search(&st, Some(a), &Query::parse("from:alice"), 10).len(), 3);

    // The server rebuilt the mailbox: everything is fetched again under new UIDs.
    srv.borrow_mut().renumber("bob@example.org", "INBOX", 42);
    let r = sync::folder(&mut c, &mut st, a, "INBOX", 50, &mut bodies).unwrap();
    assert!(r.reset);
    assert_eq!(st.folder(a, "INBOX").unwrap().uid_validity, 42);
    assert_eq!(r.new, vec![1, 2, 3]);

    // The store survives a restart.
    assert_eq!(Mailstore::parse(&st.to_text()), st);

    // Outbox: written offline, sent when SMTP answers, a copy filed in Sent.
    let mut out = outbox::Outbox::default();
    let m = compose::Mail { from: account.from_header(), to: vec!["Alice <alice@example.org>".into()], subject: "Back online".into(), body: "Hi **Alice**".into(), rich: true, ..Default::default() };
    assert!(m.problems().is_empty());
    let id = compose::new_id(1_794_621_600, 1, 7);
    let raw = m.build(&id, 1_794_621_600, 0);
    out.add(&id, a, "bob@example.org", m.envelope(), &m.subject);
    let q = out.take_due(0).unwrap();
    let mut s = smtp::Client::connect(Keyholder { inner: FixtureConn::smtp(&srv), sent_placeholder: false }, "valentine.sexos").unwrap();
    s.authenticate(&Auth::Keychain { mech: Mech::Plain, user: "bob@example.org", entry: &account.entry }).unwrap();
    let refs: Vec<&str> = q.rcpt.iter().map(String::as_str).collect();
    s.send(&q.from, &refs, &raw).unwrap();
    assert!(s.into_conn().sent_placeholder);
    out.sent(&q.id).unwrap();
    c.append("Sent", &["\\Seen"], &raw).unwrap();
    assert_eq!(srv.borrow().messages("alice@example.org", "INBOX").len(), 1);
    sync::folder(&mut c, &mut st, a, "Sent", 50, &mut bodies).unwrap();
    assert_eq!(st.folder(a, "Sent").unwrap().mail[0].subject, "Back online");
}
