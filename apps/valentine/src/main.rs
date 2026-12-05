// SPDX-License-Identifier: GPL-3.0-only
//! Valentine on a SexOS window. `run +net valentine` (the Super panel starts it with
//! the network).
//!
//! This file moves the bytes: Files for the store, the kept messages and the Outbox
//! (all inside `/data/valentine`), the network for IMAP (993) and SMTP (465), both
//! TLS from the first byte with the certificate checked, the Leeloo keychain for the
//! sign-in (the network service fills the password into the AUTHENTICATE line on the
//! mail server's own connection; Valentine never holds it), Loom's Open and Save
//! boxes for attachments, Settings for adding a password, and Bell for new-mail
//! notices. The window and every decision live in the library (`valentine::app`),
//! which the host tests drive.
//!
//! Serial record: `[valentine.ready] target= task= accounts= folders=`,
//! `[valentine.sync] account= folder= new= changed= removed= more=`,
//! `[valentine.sync.failed] account= why=`, `[valentine.open] uid= cached=`,
//! `[valentine.send] id= ok= why=`, `[valentine.closed]`.
#![cfg_attr(feature = "sexos", no_std)]
#![cfg_attr(feature = "sexos", no_main)]

#[cfg(feature = "sexos")]
mod program {
    extern crate alloc;
    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;

    use sex_app::files::{self, direct, Pick};
    use sex_app::{launch, net, Window};
    use sex_mail::compose::{self, Mail};
    use sex_mail::outbox::{self, Outbox};
    use sex_mail::store::{self, flag, Account, Mailstore, Role, SignIn};
    use sex_mail::sync::{self, Bodies};
    use sex_mail::{imap, smtp, Auth, Conn, Mech};
    use valentine::{Do, Ref, Valentine};
    use weft::sexos::App;
    use weft::{Response, Strings, Theme};

    const ROOT: &str = "/data/valentine";
    const STORE: &str = "store.txt";
    const OUTBOX: &str = "outbox.txt";
    /// Messages fetched per folder per round; the rest come in later rounds.
    const ROUND: usize = 40;
    /// Mail is checked this often while Valentine is open (ms).
    const CHECK_MS: u64 = 5 * 60_000;
    const ATTACH_MAX: u64 = 25 << 20;

    #[panic_handler]
    fn panic(info: &core::panic::PanicInfo) -> ! {
        sex_pdx::serial_record!("[valentine.fatal] {}", info);
        sex_pdx::task_finish(1);
    }

    /// The path Files reads as `path` inside Valentine's own folder.
    fn at(path: &str) -> Vec<u8> {
        let mut v = Vec::with_capacity(path.len() + 1);
        if !path.starts_with('/') { v.push(b'/'); }
        v.extend_from_slice(path.as_bytes());
        v
    }
    fn words(e: files::Error) -> String { String::from_utf8_lossy(files::message(e)).into_owned() }

    fn read_all(path: &str, max: usize) -> Option<Vec<u8>> {
        let p = at(path);
        let size = direct::stat(&p).ok()?.size as usize;
        if size > max { return None; }
        let mut out = alloc::vec![0u8; size];
        let mut got = 0;
        while got < size {
            let n = direct::read_at(&p, got as u64, &mut out[got..]).ok()?;
            if n == 0 { break; }
            got += n;
        }
        out.truncate(got);
        Some(out)
    }
    fn mkdirs(path: &str) {
        let mut cur = String::new();
        for part in path.split('/').filter(|s| !s.is_empty()) {
            cur.push('/');
            cur.push_str(part);
            let _ = direct::mkdir(&at(&cur));
        }
    }
    fn write_all(path: &str, data: &[u8]) -> Result<(), String> {
        if let Some((dir, _)) = path.rsplit_once('/') { mkdirs(dir); }
        let p = at(path);
        match direct::create(&p) { Ok(()) => {}, Err(sex_pdx::fs::EXISTS) => direct::truncate(&p, 0).map_err(words)?, Err(e) => return Err(words(e)) }
        let mut done = 0;
        while done < data.len() {
            let n = direct::write_at(&p, done as u64, &data[done..]).map_err(words)?;
            if n == 0 { return Err("The disk is full".into()); }
            done += n;
        }
        Ok(())
    }
    fn remove_tree(path: &str) {
        let p = at(path);
        if let Ok(items) = direct::list(&p) {
            for i in items {
                let child = format!("{path}/{}", String::from_utf8_lossy(&i.name));
                if i.dir { remove_tree(&child) } else { let _ = direct::remove(&at(&child)); }
            }
        }
        let _ = direct::remove(&p);
    }

    /// Kept messages as files in Valentine's folder.
    struct Disk;
    impl Bodies for Disk {
        fn put(&mut self, path: &str, data: &[u8]) { if let Err(e) = write_all(path, data) { sex_pdx::serial_record!("[valentine.keep.failed] {}", e); } }
        fn remove(&mut self, path: &str) { let _ = direct::remove(&at(path)); }
        fn remove_dir(&mut self, dir: &str) { remove_tree(dir); }
    }

    /// A TLS connection to a mail server. The window routes the network service's
    /// answers; it outlives every connection (the program owns it until it exits,
    /// and only this task uses it).
    struct NetConn { s: Option<net::TcpStream>, w: *mut Window, entry: String }
    fn io(e: net::Error) -> sex_mail::Error { sex_mail::Error::Refused(String::from_utf8_lossy(net::message(e)).into_owned()) }
    impl NetConn {
        /// The stream and the window, apart.
        fn parts(&mut self) -> sex_mail::Result<(&mut net::TcpStream, &mut Window)> {
            // SAFETY: the window lives as long as the program, and this task is the only
            // user; no other reference to it is in use during a connection call.
            let w = unsafe { &mut *self.w };
            Ok((self.s.as_mut().ok_or(sex_mail::Error::Io)?, w))
        }
    }
    impl Conn for NetConn {
        fn write_all(&mut self, data: &[u8]) -> sex_mail::Result<()> { let (s, w) = self.parts()?; s.write_all(w, data).map_err(io) }
        fn read(&mut self, buf: &mut [u8]) -> sex_mail::Result<usize> { let (s, w) = self.parts()?; s.read_within(w, buf, 60_000).map_err(io) }
        fn write_secret(&mut self, data: &[u8]) -> sex_mail::Result<()> {
            let entry = self.entry.clone();
            let (s, w) = self.parts()?;
            s.write_secret(w, &entry, data).map_err(io)
        }
    }
    impl Drop for NetConn {
        fn drop(&mut self) {
            // SAFETY: as in `parts`.
            if let Some(s) = self.s.take() { s.close(unsafe { &mut *self.w }); }
        }
    }

    fn open(window: *mut Window, host: &str, port: u16, entry: &str) -> sex_mail::Result<NetConn> {
        let w = unsafe { &mut *window };
        let mut s = net::TcpStream::connect(w, host.as_bytes(), port).map_err(io)?;
        s.start_tls(w, host.as_bytes(), false).map_err(io)?;
        Ok(NetConn { s: Some(s), w: window, entry: entry.into() })
    }
    fn auth(a: &Account) -> Auth<'_> {
        Auth::Keychain { mech: if a.sign_in == SignIn::OAuth { Mech::XOAuth2 } else { Mech::Plain }, user: &a.user, entry: &a.entry }
    }
    fn why(e: &sex_mail::Error) -> String {
        match e { sex_mail::Error::Io => "The connection closed".into(), sex_mail::Error::Protocol(p) => format!("The server answered oddly ({p})"), sex_mail::Error::Refused(r) => r.clone() }
    }

    struct Program { app: App, v: Valentine, imap: Vec<(String, imap::Client<NetConn>)>, sent_counter: u64, next_check: u64 }

    fn civil() -> i64 { (sex_pdx::civil_time_ms().unwrap_or(0) / 1000) as i64 }

    impl Program {
        fn win(&mut self) -> *mut Window { &mut self.app.window as *mut Window }

        fn save(&mut self) {
            if let Err(e) = write_all(STORE, self.v.store.to_text().as_bytes()) { sex_pdx::serial_record!("[valentine.save.failed] {}", e); }
            if let Err(e) = write_all(OUTBOX, self.v.outbox.to_text().as_bytes()) { sex_pdx::serial_record!("[valentine.save.failed] {}", e); }
        }

        /// The account's IMAP connection, signed in; kept for the next action.
        fn imap(&mut self, a: &Account) -> sex_mail::Result<&mut imap::Client<NetConn>> {
            let account = a.id.as_str();
            if let Some(i) = self.imap.iter().position(|(x, _)| x == account) {
                // A connection idle for a while may be gone: NOOP tells.
                if self.imap[i].1.noop().is_ok() { return Ok(&mut self.imap[i].1); }
                self.imap.remove(i);
            }
            let conn = open(self.win(), &a.imap_host, a.imap_port, &a.entry)?;
            let mut c = imap::Client::connect(conn)?;
            if !c.authenticated {
                c.authenticate(&auth(a)).map_err(|e| match e { sex_mail::Error::Refused(r) if r.contains("keychain") || r.contains("Keychain") => sex_mail::Error::Refused("The keychain has no password for this account that Valentine may use. Add it in Settings > Keychain.".into()), e => e })?;
            }
            let _ = c.capability();
            self.imap.push((account.into(), c));
            Ok(&mut self.imap.last_mut().unwrap().1)
        }

        fn drop_imap(&mut self, account: &str) { self.imap.retain(|(a, _)| a != account); }

        fn busy(&mut self, text: &str) {
            self.v.note = text.into();
            self.v.refresh(&mut self.app.ui);
            self.app.present();
        }

        /// One round over every account: folders, then each folder's news; then the
        /// Outbox. True when some folder has more waiting.
        fn check_mail(&mut self, quiet: bool) -> bool {
            let mut more = false;
            let mut fresh: Vec<String> = Vec::new();
            let accounts: Vec<String> = self.v.store.accounts.iter().map(|a| a.id.clone()).collect();
            for a in accounts {
                if !quiet { self.busy(&format!("Checking {}…", a)); }
                let r = self.sync_account(&a, &mut fresh);
                match r {
                    Ok(m) => more |= m,
                    Err(e) => {
                        let w = why(&e);
                        sex_pdx::serial_record!("[valentine.sync.failed] account={} why={}", a, w);
                        self.drop_imap(&a);
                        self.v.note = format!("{a}: {w}");
                    }
                }
            }
            self.save();
            if self.v.note.starts_with("Checking") { self.v.note.clear(); }
            self.v.changed(&mut self.app.ui);
            if !fresh.is_empty() {
                let body = if fresh.len() == 1 { fresh[0].clone() } else { format!("{} and {} more", fresh[0], fresh.len() - 1) };
                let _ = sex_pdx::notify::post(b"New mail", body.as_bytes(), 1);
            }
            self.send_outbox();
            more
        }

        fn sync_account(&mut self, account: &str, fresh: &mut Vec<String>) -> sex_mail::Result<bool> {
            let Some(a) = self.v.store.account(account).cloned() else { return Ok(false) };
            let mut s = core::mem::take(&mut self.v.store);
            let r = (|| {
                let c = self.imap(&a)?;
                let names = sync::folders(c, &mut s, account, &mut Disk)?;
                let mut more = false;
                for name in names {
                    let rep = sync::folder(c, &mut s, account, &name, ROUND, &mut Disk)?;
                    sex_pdx::serial_record!("[valentine.sync] account={} folder={} new={} changed={} removed={} more={}", account, name, rep.new.len(), rep.changed, rep.removed, rep.more as u8);
                    more |= rep.more;
                    if s.folder(account, &name).is_some_and(|f| f.role() == Role::Inbox) {
                        for uid in &rep.new {
                            if let Some(m) = s.folder(account, &name).and_then(|f| f.get(*uid)).filter(|m| !m.seen()) { fresh.push(format!("{}: {}", m.from_name(), m.subject)); }
                        }
                    }
                }
                Ok(more)
            })();
            // Whatever came in before a failure is kept.
            self.v.store = s;
            r
        }

        /// Sends what is due in the Outbox.
        fn send_outbox(&mut self) {
            let mut sent_any = false;
            while let Some(q) = self.v.outbox.take_due(sex_pdx::get_ticks()) {
                let raw = read_all(&outbox::eml_path(&q.id), 64 << 20);
                let r = match (raw, self.v.store.account(&q.account).cloned()) {
                    (Some(raw), Some(a)) => self.submit(&a, &q.from, &q.rcpt, &raw).map(|_| (raw, a)),
                    (None, _) => Err(sex_mail::Error::Refused("Its text was lost".into())),
                    (_, None) => Err(sex_mail::Error::Refused("Its account was removed".into())),
                };
                match r {
                    Ok((raw, a)) => {
                        sex_pdx::serial_record!("[valentine.send] id={} ok=1 why=", q.id);
                        self.v.outbox.sent(&q.id);
                        let _ = direct::remove(&at(&outbox::eml_path(&q.id)));
                        sent_any = true;
                        // Gmail files what its SMTP sends by itself; others get a copy in Sent.
                        if a.smtp_host != "smtp.gmail.com" {
                            let sent = self.v.store.folder_with(&a.id, Role::Sent).map(|f| f.name.clone());
                            if let Some(sent) = sent { if let Ok(c) = self.imap(&a) { let _ = c.append(&sent, &["\\Seen"], &raw); } }
                        }
                    }
                    Err(e) => {
                        let w = why(&e);
                        sex_pdx::serial_record!("[valentine.send] id={} ok=0 why={}", q.id, w);
                        // A 5xx answer is for good; anything else is tried again later.
                        if w.starts_with('5') { self.v.outbox.refused(&q.id, &w); } else { self.v.outbox.failed(&q.id, &w, sex_pdx::get_ticks()); break; }
                    }
                }
            }
            self.save();
            if sent_any { self.v.say(&mut self.app.ui, "Sent"); }
            self.v.changed(&mut self.app.ui);
        }

        fn submit(&mut self, a: &Account, from: &str, rcpt: &[String], raw: &[u8]) -> sex_mail::Result<()> {
            let conn = open(self.win(), &a.smtp_host, a.smtp_port, &a.entry)?;
            let mut c = smtp::Client::connect(conn, "valentine.sexos")?;
            c.authenticate(&auth(a))?;
            let to: Vec<&str> = rcpt.iter().map(String::as_str).collect();
            c.send(from, &to, raw)?;
            let _ = c.quit();
            Ok(())
        }

        fn open_message(&mut self, r: Ref) {
            let Some(f) = self.v.store.folder(&r.account, &r.folder) else { return };
            let path = store::body_path(&r.account, &r.folder, f.uid_validity, r.uid);
            let cached = read_all(&path, 64 << 20);
            sex_pdx::serial_record!("[valentine.open] uid={} cached={}", r.uid, cached.is_some() as u8);
            let raw = match cached {
                Some(raw) => raw,
                None => {
                    self.busy("Downloading the message…");
                    let acc = self.v.store.account(&r.account).cloned();
                    let got = (|| {
                        let c = self.imap(acc.as_ref().ok_or(sex_mail::Error::Refused("No such account".into()))?)?;
                        c.select(&r.folder)?;
                        let m = c.uid_fetch(&r.uid.to_string())?;
                        m.into_iter().find(|m| m.uid == r.uid).map(|m| m.body).ok_or(sex_mail::Error::Refused("The server no longer has it".into()))
                    })();
                    self.v.note.clear();
                    match got {
                        Ok(raw) => { Disk.put(&path, &raw); raw }
                        Err(e) => { let w = why(&e); self.v.show_failed(&mut self.app.ui, &w); return; }
                    }
                }
            };
            let more = self.v.show(&mut self.app.ui, r, &raw);
            for d in more { self.act(d); }
        }

        fn online<T>(&mut self, account: &str, what: &str, f: impl FnOnce(&mut imap::Client<NetConn>, &mut Mailstore) -> sex_mail::Result<T>) -> Option<T> {
            let Some(a) = self.v.store.account(account).cloned() else { return None };
            let mut s = core::mem::take(&mut self.v.store);
            let r = match self.imap(&a) { Ok(c) => f(c, &mut s), Err(e) => Err(e) };
            self.v.store = s;
            match r {
                Ok(t) => Some(t),
                Err(e) => {
                    self.drop_imap(account);
                    let w = why(&e);
                    self.v.say(&mut self.app.ui, &format!("{what} didn't reach the server: {w}"));
                    None
                }
            }
        }

        fn act(&mut self, d: Do) {
            match d {
                Do::CheckMail => { let more = self.check_mail(false); if more { self.next_check = sex_pdx::get_ticks() + 2_000; } }
                Do::Open(r) => self.open_message(r),
                Do::Flag { at: r, flag: f, on } => {
                    let folder = r.folder.clone();
                    self.online(&r.account, "The change", |c, s| sync::set_flag(c, s, &r.account, &folder, r.uid, f, on));
                    self.save();
                }
                Do::Move { at: r, to } => {
                    let Some(dest) = self.v.store.folder_with(&r.account, to).map(|f| f.name.clone()) else { return };
                    let moved = self.online(&r.account, "Moving it", |c, s| sync::move_to(c, s, &r.account, &r.folder, r.uid, &dest, &mut Disk));
                    if moved.is_some() { self.save(); self.v.changed(&mut self.app.ui); }
                }
                Do::Expunge(r) => {
                    let gone = self.online(&r.account, "Deleting it", |c, s| sync::expunge(c, s, &r.account, &r.folder, r.uid, &mut Disk));
                    if gone.is_some() { self.save(); self.v.changed(&mut self.app.ui); }
                }
                Do::Send { account, mail } => self.send(&account, *mail),
                Do::SaveDraft { account, mail } => {
                    self.sent_counter += 1;
                    let raw = mail.build(&compose::new_id(civil(), self.sent_counter, sex_pdx::get_ticks()), civil(), self.v.offset_min);
                    let Some(drafts) = self.v.store.folder_with(&account, Role::Drafts).map(|f| f.name.clone()) else { self.v.say(&mut self.app.ui, "This account has no Drafts folder"); return };
                    if self.online(&account, "Saving the draft", |c, _| c.append(&drafts, &["\\Draft", "\\Seen"], &raw)).is_some() { self.v.say(&mut self.app.ui, "Draft saved"); }
                }
                Do::Attach => {
                    let mut out = [0u8; sex_pdx::fs::PATH_BYTES];
                    let Ok(path) = files::pick(&mut self.app.window, Pick::Open, b"", &mut out).map(|p| p.to_vec()) else { return };
                    match self.read_picked(&path) {
                        Ok(data) => { let name = String::from_utf8_lossy(&path).into_owned(); self.v.attach(&mut self.app.ui, &name, data); }
                        Err(e) => self.v.say(&mut self.app.ui, &e),
                    }
                }
                Do::SaveAttachment(i) => {
                    let Some(a) = self.v.message.as_ref().and_then(|m| m.attachments.get(i)).cloned() else { return };
                    let mut out = [0u8; sex_pdx::fs::PATH_BYTES];
                    let name = if a.filename.is_empty() { "attachment" } else { a.filename.as_str() };
                    let Ok(path) = files::pick(&mut self.app.window, Pick::Save, name.as_bytes(), &mut out).map(|p| p.to_vec()) else { return };
                    match files::write(&mut self.app.window, &path, &a.data) { Ok(()) => self.v.say(&mut self.app.ui, &format!("Saved {name}")), Err(e) => self.v.say(&mut self.app.ui, &words(e)) }
                }
                Do::Keychain(a) => {
                    // Settings' Keychain form, filled in: name, the servers, Valentine.
                    let args = format!("keychain\t{}\t{}\tvalentine", a.entry, a.hosts());
                    if launch::run(b"tatami", args.as_bytes(), false, 0).is_err() { self.v.say(&mut self.app.ui, "Open Settings > Users & Accounts > Keychain to add the password"); }
                }
                Do::CheckKeychain => self.load_keychain(),
                Do::Accounts => { self.save(); self.load_keychain(); self.check_mail(false); }
                Do::SaveStore => self.save(),
                Do::Quit => self.close(),
            }
        }

        fn read_picked(&mut self, path: &[u8]) -> Result<Vec<u8>, String> {
            let size = files::size(&mut self.app.window, path).map_err(words)?;
            if size > ATTACH_MAX { return Err("That file is over 25 MB, more than most mail servers take".into()); }
            let mut data = alloc::vec![0u8; size as usize];
            let mut got = 0usize;
            while (got as u64) < size {
                let n = files::read_at(&mut self.app.window, path, got as u64, &mut data[got..]).map_err(words)?;
                if n == 0 { break; }
                got += n;
            }
            data.truncate(got);
            Ok(data)
        }

        fn send(&mut self, account: &str, mail: Mail) {
            self.sent_counter += 1;
            let now = civil();
            let id = compose::new_id(now, self.sent_counter, sex_pdx::get_ticks());
            let raw = mail.build(&id, now, self.v.offset_min);
            if let Err(e) = write_all(&outbox::eml_path(&id), &raw) { self.v.say(&mut self.app.ui, &format!("The message couldn't be kept: {e}")); return; }
            let from = sex_mail::message::address(&mail.from).to_string();
            self.v.outbox.add(&id, account, &from, mail.envelope(), &mail.subject);
            self.save();
            self.busy("Sending…");
            self.send_outbox();
            if self.v.outbox.items.iter().any(|q| q.id == id) { self.v.say(&mut self.app.ui, "Not sent yet: it waits in the Outbox and goes once the server answers"); }
            // A reply marks the original answered.
            if let Some(irt) = &mail.in_reply_to {
                let hit = self.v.store.folders.iter().filter(|f| f.account == account).find_map(|f| f.mail.iter().find(|m| &m.message_id == irt).map(|m| Ref { account: f.account.clone(), folder: f.name.clone(), uid: m.uid }));
                if let Some(r) = hit { self.act(Do::Flag { at: r, flag: flag::ANSWERED, on: true }); }
            }
        }

        fn load_keychain(&mut self) {
            let names = sex_app::keychain::list().map(|l| l.into_iter().map(|i| i.name).collect()).unwrap_or_default();
            self.v.set_keychain(&mut self.app.ui, names);
        }

        fn close(&mut self) -> ! {
            self.save();
            self.imap.clear();
            sex_pdx::serial_record!("[valentine.closed]");
            sex_pdx::task_finish(0);
        }
    }

    extern "C" fn main() -> ! {
        let mut app = App::open("Valentine", Theme::dark(), Strings::new("en"));
        mkdirs(ROOT);
        let _ = direct::mkdir(&at("mail"));
        let _ = direct::mkdir(&at("outbox"));
        let store = read_all(STORE, 64 << 20).map(|b| Mailstore::parse(&String::from_utf8_lossy(&b))).unwrap_or_default();
        let outbox = read_all(OUTBOX, 4 << 20).map(|b| Outbox::parse(&String::from_utf8_lossy(&b))).unwrap_or_default();
        let mut v = Valentine::build(&mut app.ui, store, outbox);
        v.now = civil();
        let mut p = Program { app, v, imap: Vec::new(), sent_counter: 0, next_check: 0 };
        p.v.refresh(&mut p.app.ui);
        p.load_keychain();
        p.app.present();
        sex_pdx::serial_record!("[valentine.ready] target={} task={} accounts={} folders={}", p.app.window.target, p.app.window.task, p.v.store.accounts.len(), p.v.store.folders.len());
        if !p.v.store.accounts.is_empty() { p.next_check = sex_pdx::get_ticks() + 500; }
        loop {
            let now = sex_pdx::get_ticks();
            let due = p.v.outbox.next_due().map_or(p.next_check, |d| d.min(p.next_check));
            let out = if p.v.store.accounts.is_empty() { p.app.next() } else { p.app.next_within(due.saturating_sub(now).clamp(1, CHECK_MS)) };
            for r in out {
                if r == Response::Close { p.close(); }
                if let Response::Copy(t) = &r { let _ = sex_app::clipboard::copy(&mut p.app.window, t); }
                let ds = p.v.on(&mut p.app.ui, &r);
                for d in ds { p.act(d); }
            }
            p.v.now = civil();
            let now = sex_pdx::get_ticks();
            if !p.v.store.accounts.is_empty() && now >= p.next_check {
                let more = p.check_mail(true);
                p.next_check = sex_pdx::get_ticks() + if more { 2_000 } else { CHECK_MS };
            } else if p.v.outbox.next_due().is_some_and(|d| d <= now) {
                p.send_outbox();
            }
        }
    }

    #[no_mangle]
    pub extern "C" fn _start() -> ! { sex_app::with_stack(1 << 20, main) }
}

/// On the host: print what Valentine keeps in a store file.
#[cfg(not(feature = "sexos"))]
fn main() {
    for path in std::env::args().skip(1) {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let s = sex_mail::store::Mailstore::parse(&text);
        for a in &s.accounts { println!("{} <{}> imap={}:{} smtp={}:{} keychain={}", a.name, a.email, a.imap_host, a.imap_port, a.smtp_host, a.smtp_port, a.entry); }
        for f in &s.folders { println!("  {} ({:?}): {} messages, {} unread", f.name, f.role(), f.mail.len(), f.unread()); }
    }
}
