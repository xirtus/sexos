// Valentine's window on the host: the first-run account form (missing input
// highlighted, servers guessed, the password only through the keychain), the
// sidebar and conversations, reading (marks read, remote pictures blocked), KMail
// keys, writing a reply and sending it, and moving to Trash.
use sex_mail::fixture::{FixtureConn, Store};
use sex_mail::outbox::Outbox;
use sex_mail::store::{self, flag, Mailstore, Role};
use sex_mail::sync::{self, MemoryBodies};
use sex_mail::{imap, Auth};
use valentine::{Do, Ref, Valentine, View};
use weft::input::{code, Event, Key};
use weft::{Response, Rows, Strings, Theme, Ui};

fn ui() -> Ui { Ui::new(1280, 800, Theme::dark(), Strings::new("en")) }

fn typed(ui: &mut Ui, s: &str) -> Vec<Response> { s.chars().flat_map(|c| ui.handle(Event::Key(Key::typed(c)))).collect() }

fn cells(ui: &mut Ui, list: weft::Id) -> Vec<Vec<String>> {
    let rows = ui.model_mut::<Rows>(list).expect("rows");
    rows.0.clone()
}

/// A store synced from the in-memory server: a conversation of two and one other.
fn synced() -> (Mailstore, MemoryBodies, sex_mail::fixture::Shared) {
    let srv = Store::shared();
    srv.borrow_mut().add_user("bob@example.org", "pw");
    let m = |id: &str, subject: &str, extra: &str, date: &str, body: &str| format!("From: Alice <alice@example.org>\r\nTo: bob@example.org\r\nCc: carol@example.org\r\nSubject: {subject}\r\nDate: {date}\r\nMessage-ID: <{id}>\r\n{extra}Content-Type: text/plain\r\n\r\n{body}\r\n").into_bytes();
    srv.borrow_mut().deliver("bob@example.org", "INBOX", vec![], m("1@x", "Dinner?", "", "Sat, 14 Nov 2026 01:00:00 +0000", "Friday at seven?"));
    srv.borrow_mut().deliver("bob@example.org", "INBOX", vec![], m("2@x", "Invoice", "Content-Type: text/html\r\n", "Sat, 14 Nov 2026 03:00:00 +0000", "<img src=\"https://t.example/p.gif\">"));
    srv.borrow_mut().deliver("bob@example.org", "INBOX", vec![], m("3@x", "Re: Dinner?", "In-Reply-To: <1@x>\r\nReferences: <1@x>\r\n", "Sat, 14 Nov 2026 02:00:00 +0000", "Or eight.\r\n> Friday at seven?"));
    let mut s = Mailstore::default();
    let a = store::guess_account("Bob", "bob@example.org");
    s.put_account(a.clone());
    let mut c = imap::Client::connect(FixtureConn::imap(&srv)).unwrap();
    c.authenticate(&Auth::Plain { user: "bob@example.org", password: "pw" }).unwrap();
    let mut bodies = MemoryBodies::default();
    for f in sync::folders(&mut c, &mut s, &a.id, &mut bodies).unwrap() { sync::folder(&mut c, &mut s, &a.id, &f, 50, &mut bodies).unwrap(); }
    (s, bodies, srv)
}

#[test]
fn first_run_asks_for_an_account_and_needs_the_keychain() {
    let mut ui = ui();
    let mut v = Valentine::build(&mut ui, Mailstore::default(), Outbox::default());
    assert_eq!(v.view, View::Setup);
    let problems = v.widget("setup-problems").unwrap();
    assert!(ui.text_of(problems).contains("Type your name"));
    assert!(!ui.is_enabled(v.widget("add").unwrap()));
    // The address fills in the provider's servers.
    let email = v.widget("email").unwrap();
    ui.focus(Some(email));
    for r in typed(&mut ui, "ada@fastmail.com") { v.on(&mut ui, &r); }
    assert_eq!(ui.text_of(v.widget("imap").unwrap()), "imap.fastmail.com");
    assert_eq!(ui.text_of(v.widget("smtp").unwrap()), "smtp.fastmail.com");
    ui.focus(v.widget("name"));
    for r in typed(&mut ui, "Ada") { v.on(&mut ui, &r); }
    // Everything typed, but no password in the keychain yet: Add waits, the form says why.
    assert!(ui.text_of(problems).contains("keychain"));
    assert!(!ui.is_enabled(v.widget("add").unwrap()));
    let out = v.on(&mut ui, &Response::Clicked(v.widget("keychain").unwrap()));
    match &out[..] { [Do::Keychain(a)] => { assert_eq!(a.entry, "mail.ada.at.fastmail.com"); assert_eq!(a.hosts(), "imap.fastmail.com,smtp.fastmail.com"); } o => panic!("{o:?}") }
    v.set_keychain(&mut ui, vec!["mail.ada.at.fastmail.com".into()]);
    assert!(ui.text_of(v.widget("key-state").unwrap()).contains("✓"));
    assert_eq!(v.on(&mut ui, &Response::Clicked(v.widget("add").unwrap())), vec![Do::Accounts]);
    assert_eq!(v.store.accounts.len(), 1);
    assert_eq!(v.view, View::Reader);
}

#[test]
fn read_reply_send_and_trash() {
    let (s, bodies, _srv) = synced();
    let mut ui = ui();
    let mut v = Valentine::build(&mut ui, s, Outbox::default());
    v.now = 1_794_621_600 + 3600 * 5;
    v.refresh(&mut ui);
    // The sidebar: the account and its folders, Inbox first with its unread count.
    let side = cells(&mut ui, v.widget("side").unwrap());
    assert_eq!(side[0][0], "Bob — bob@example.org");
    assert_eq!(side[1][0], "    Inbox  (3)");
    // Conversations: the newest conversation first, its messages in order, replies indented.
    let rows = cells(&mut ui, v.list);
    let subjects: Vec<&str> = rows.iter().map(|r| r[3].as_str()).collect();
    assert_eq!(subjects, ["Invoice", "Dinner?", "    ↳ Re: Dinner?"]);
    assert_eq!(rows[0][0], "●");
    assert_eq!(rows[0][2], "03:00");
    // Selecting opens it; showing marks it read (here and, through the program, there).
    ui.select_row(v.list, Some(1));
    let out = v.on(&mut ui, &Response::Selected(v.list));
    let at = match &out[..] { [Do::Open(r)] => r.clone(), o => panic!("{o:?}") };
    let a = &v.store.accounts[0].id.clone();
    let f = v.store.folder(a, "INBOX").unwrap();
    let path = store::body_path(a, "INBOX", f.uid_validity, at.uid);
    let raw = bodies.0.get(&path).unwrap().clone();
    let out = v.show(&mut ui, at.clone(), &raw);
    assert_eq!(out, vec![Do::Flag { at: at.clone(), flag: flag::SEEN, on: true }]);
    assert_eq!(ui.text_of(v.widget("reader-subject").unwrap()), "Dinner?");
    // KMail's A: reply to all, cursor above the quote, Carol in Cc, Bob left out.
    let out = ui.handle(Event::Key(Key::typed('a')));
    let mut cmd = Vec::new();
    for r in &out { cmd.extend(v.on(&mut ui, r)); }
    assert_eq!(v.view, View::Compose);
    assert_eq!(ui.text_of(v.widget("to").unwrap()), "Alice <alice@example.org>");
    assert_eq!(ui.text_of(v.widget("cc").unwrap()), "carol@example.org");
    assert_eq!(ui.text_of(v.widget("subject").unwrap()), "Re: Dinner?");
    assert!(ui.text_of(v.widget("body").unwrap()).contains("Alice wrote:\n> Friday at seven?"));
    assert_eq!(ui.focused(), v.widget("body"));
    for r in typed(&mut ui, "Seven works.") { v.on(&mut ui, &r); }
    assert!(ui.text_of(v.widget("body").unwrap()).starts_with("Seven works."));
    // A bad address keeps it here and says so.
    ui.set_text(v.widget("to").unwrap(), "alice at example");
    let mut ctrl_enter = Key::new(code::ENTER);
    ctrl_enter.control = true;
    let mut out = Vec::new();
    for r in ui.handle(Event::Key(ctrl_enter)) { out.extend(v.on(&mut ui, &r)); }
    assert!(out.is_empty());
    assert!(ui.text_of(v.widget("problems").unwrap()).contains("can't be used"));
    ui.set_text(v.widget("to").unwrap(), "Alice <alice@example.org>");
    let mut out = Vec::new();
    for r in ui.handle(Event::Key(ctrl_enter)) { out.extend(v.on(&mut ui, &r)); }
    match &out[..] {
        [Do::Send { account, mail }] => {
            assert_eq!(account, a);
            assert_eq!(mail.in_reply_to.as_deref(), Some("1@x"));
            assert_eq!(mail.envelope(), ["alice@example.org", "carol@example.org"]);
            assert!(mail.rich);
        }
        o => panic!("{o:?}"),
    }
    assert_eq!(v.view, View::Reader);
    // Delete moves to Trash and shows the next message.
    v.show(&mut ui, at.clone(), &raw);
    let mut out = Vec::new();
    for r in ui.handle(Event::Key(Key::new(code::DELETE))) { out.extend(v.on(&mut ui, &r)); }
    assert_eq!(out[0], Do::Move { at: at.clone(), to: Role::Trash });
    assert!(matches!(&out[1], Do::Open(Ref { uid: 3, .. })));
}

#[test]
fn remote_pictures_stay_blocked_and_search_finds() {
    let (s, bodies, _srv) = synced();
    let mut ui = ui();
    let mut v = Valentine::build(&mut ui, s, Outbox::default());
    let a = v.store.accounts[0].id.clone();
    let f = v.store.folder(&a, "INBOX").unwrap().uid_validity;
    let at = Ref { account: a.clone(), folder: "INBOX".into(), uid: 2 };
    let raw = bodies.0.get(&store::body_path(&a, "INBOX", f, 2)).unwrap().clone();
    v.show(&mut ui, at, &raw);
    assert!(ui.text_of(v.widget("note").unwrap()).contains("not loaded"));
    ui.focus(Some(v.search));
    for r in typed(&mut ui, "eight") { v.on(&mut ui, &r); }
    assert_eq!(v.rows().iter().map(|r| r.uid).collect::<Vec<_>>(), [3]);
}
