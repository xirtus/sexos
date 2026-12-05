// SPDX-License-Identifier: GPL-3.0-only
//! Valentine's window, on Weft, laid out like Mail.app and KMail: accounts and their
//! folders down the left (unread counts), the messages of the folder in the middle
//! as conversations, and on the right the message being read, the message being
//! written, or the account being added.
//!
//! Keys follow KMail: Ctrl+N new message, R reply, A reply to all, F forward,
//! Ctrl+Enter send, Delete moves to Trash, Ctrl+L checks mail, Ctrl+F finds,
//! Ctrl+Shift+U marks unread, Ctrl+Shift+L flags.
//!
//! All of it runs on the host for tests. The program (main.rs) does the files and the
//! network: it acts on the [`Do`]s this hands back and tells it what changed.
use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use sex_mail::compose::{self, Answer, File, Mail};
use sex_mail::message::{self, Message};
use sex_mail::outbox::{Outbox, State};
use sex_mail::search::{search, Query};
use sex_mail::store::{self, flag, Account, Mailstore, Role, SignIn};
use sex_mail::thread::{thread, Item};
use weft::{ButtonStyle, Color, Column, Command, DialogId, DialogValue, Fill, Id, Layout, Menu, Response, Rows, TextStyle, Ui};

/// A message: (account, folder, uid).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ref { pub account: String, pub folder: String, pub uid: u32 }

/// What the program should do for the person.
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    /// Sync every account (and send what waits in the Outbox).
    CheckMail,
    /// Show this message: load its text (fetch it if it is not kept) and call
    /// [`Valentine::show`].
    Open(Ref),
    Flag { at: Ref, flag: u8, on: bool },
    /// Move to the account's folder with this role.
    Move { at: Ref, to: Role },
    /// Delete for good (from Trash).
    Expunge(Ref),
    /// Put this message in the Outbox (its text is built) and try to send it.
    Send { account: String, mail: Box<Mail> },
    /// File it in the account's Drafts.
    SaveDraft { account: String, mail: Box<Mail> },
    /// Ask Loom's Open box for a file and hand it to [`Valentine::attach`].
    Attach,
    /// Save the shown message's attachment through Loom's Save box.
    SaveAttachment(usize),
    /// Open Settings' Keychain form filled in for this account; the person types the
    /// password there, never here.
    Keychain(Account),
    /// Look again at which keychain entries Valentine may use
    /// ([`Valentine::set_keychain`]).
    CheckKeychain,
    /// The accounts changed: write the store, then check mail.
    Accounts,
    /// The store changed (flags read offline): write it.
    SaveStore,
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Side { Account(String), Folder(String, String), Outbox }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View { Reader, Compose, Setup }

struct Reader { root: Id, subject: Id, from: Id, to: Id, date: Id, note: Id, files: Id, body: Id, file_buttons: Vec<Id> }
struct Composer { root: Id, from: Id, to: Id, cc: Id, bcc: Id, subject: Id, rich: Id, body: Id, files: Id, problems: Id, send: Id, draft: Id, discard: Id, attach: Id, file_buttons: Vec<Id> }
struct Setup { root: Id, name: Id, email: Id, imap: Id, imap_port: Id, smtp: Id, smtp_port: Id, labels: [Id; 6], help: Id, key_state: Id, key_button: Id, key_check: Id, problems: Id, add: Id, cancel: Id }

/// Colour of a field label whose input is missing.
const MISSING: Color = Color::hex(0xE5484D);

pub struct Valentine {
    pub store: Mailstore,
    pub outbox: Outbox,
    /// Unix seconds and the zone offset (minutes) for the dates in the list.
    pub now: i64,
    pub offset_min: i32,
    pub view: View,
    /// The folder shown: (account, folder), or the Outbox.
    pub at: Option<(String, String)>,
    pub in_outbox: bool,
    side: Id,
    side_rows: Vec<Side>,
    pub list: Id,
    list_rows: Vec<Ref>,
    pub search: Id,
    query: Query,
    reader: Reader,
    /// The message shown and its parsed text.
    pub shown: Option<Ref>,
    pub message: Option<Message>,
    composer: Composer,
    /// The message being written (its attachments; the fields hold the rest).
    pub draft: Mail,
    pub draft_account: Option<String>,
    setup: Setup,
    /// Keychain entries Valentine may use (names only).
    pub keychain: Vec<String>,
    status: Id,
    tool_buttons: Vec<(Id, &'static str)>,
    pub note: String,
    asking_discard: Option<DialogId>,
    asking_remove: Option<(DialogId, String)>,
}

fn cmd(ui: &mut Ui, id: &str, label: &str, keys: Option<&str>, icon: Option<&str>) {
    let mut c = Command::new(id, label);
    if let Some(k) = keys { c = c.shortcut(k); }
    if let Some(i) = icon { c = c.icon(i); }
    ui.commands.add(c);
}

/// Mail's own line icons, in the icon set's notation.
pub const ICONS: &[(&str, &str)] = &[
    ("mail", "M3 6 H21 V18 H3 Z M3 6 L12 13 L21 6"),
    ("inbox", "M3 13 V19 H21 V13 M3 13 L6 5 H18 L21 13 M3 13 H8 L9.5 15.5 H14.5 L16 13 H21"),
    ("send", "M21 3 L10 14 M21 3 L14 21 L10 14 L3 10 Z"),
    ("reply", "M9 7 L4 12 L9 17 M4 12 H14 Q20 12 20 18"),
    ("reply-all", "M11 7 L6 12 L11 17 M7 7 L2 12 L7 17 M6 12 H15 Q21 12 21 18"),
    ("forward", "M15 7 L20 12 L15 17 M20 12 H10 Q4 12 4 18"),
    ("paperclip", "M15.5 7 L8.5 14 Q7 15.5 8.5 17 Q10 18.5 11.5 17 L18.5 10 Q21.5 7 18.5 4 Q15.5 1 12.5 4 L5 11.5 Q1 15.5 5 19.5 Q9 23.5 13 19.5 L19 13.5"),
    ("flag", "M5 21 V4 M5 4 H17 L14.5 8.5 L17 13 H5"),
    ("archive", "M3 4 H21 V8 H3 Z M5 8 V20 H19 V8 M10 12 H14"),
];

/// `n` bytes as people read them.
pub fn size_words(n: usize) -> String {
    if n < 1024 { format!("{n} bytes") } else if n < 1 << 20 { format!("{} KB", n.div_ceil(1024)) } else { format!("{:.1} MB", n as f32 / (1 << 20) as f32) }
}

/// The list's date: the time today, the day this year, the whole date before.
pub fn list_date(t: i64, now: i64, offset_min: i32) -> String {
    if t == 0 { return String::new(); }
    const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let c = sex_mail::date::civil(t, offset_min);
    let n = sex_mail::date::civil(now, offset_min);
    if (c.year, c.month, c.day) == (n.year, n.month, n.day) { format!("{:02}:{:02}", c.hour, c.minute) }
    else if c.year == n.year { format!("{} {}", c.day, M[c.month as usize - 1]) }
    else { format!("{} {} {}", c.day, M[c.month as usize - 1], c.year) }
}

fn caption(ui: &mut Ui, parent: Id, text: &str) -> Id {
    let c = ui.text(parent, text, TextStyle::Caption);
    ui.set_layout(c, Layout::default().width(84.0));
    c
}

/// A row of a form: a caption and a field that takes the rest.
fn form_row(ui: &mut Ui, parent: Id, label: &str, field: impl FnOnce(&mut Ui, Id) -> Id) -> (Id, Id) {
    let row = ui.group(parent, Layout::row().gap(8.0).fill_width());
    let c = caption(ui, row, label);
    let f = field(ui, row);
    ui.set_layout(f, Layout::default().grow(1.0));
    ui.set_label(f, label);
    (c, f)
}

impl Valentine {
    pub fn build(ui: &mut Ui, store: Mailstore, outbox: Outbox) -> Valentine {
        cmd(ui, "mail.new", "New Message", Some("Ctrl+N"), Some("edit"));
        cmd(ui, "mail.account", "Add Mail Account…", None, Some("user"));
        cmd(ui, "mail.remove-account", "Remove Account…", None, None);
        cmd(ui, "mail.save-attachments", "Save Attachment…", None, Some("save"));
        cmd(ui, "mail.quit", "Quit", Some("Ctrl+Q"), None);
        cmd(ui, "mail.find", "Find Messages", Some("Ctrl+F"), Some("search"));
        cmd(ui, "mail.check", "Check Mail", Some("Ctrl+L"), Some("refresh"));
        cmd(ui, "mail.reply", "Reply", Some("R"), Some("reply"));
        cmd(ui, "mail.reply-all", "Reply to All", Some("A"), Some("reply-all"));
        cmd(ui, "mail.forward", "Forward", Some("F"), Some("forward"));
        cmd(ui, "mail.unread", "Mark as Unread", Some("Ctrl+Shift+U"), None);
        ui.commands.add(Command::new("mail.flag", "Flag").shortcut("Ctrl+Shift+L").icon("flag").checked(false));
        cmd(ui, "mail.archive", "Archive", None, Some("archive"));
        cmd(ui, "mail.junk", "Move to Junk", Some("Ctrl+J"), None);
        cmd(ui, "mail.trash", "Move to Trash", Some("Delete"), Some("trash"));
        cmd(ui, "mail.send", "Send", Some("Ctrl+Enter"), Some("send"));
        cmd(ui, "mail.draft", "Save Draft", Some("Ctrl+S"), Some("save"));
        cmd(ui, "mail.attach", "Attach File…", Some("Ctrl+Shift+A"), Some("paperclip"));
        cmd(ui, "mail.discard", "Discard Message", None, Some("trash"));
        cmd(ui, "mail.about", "About Valentine", None, Some("info"));
        for (name, data) in ICONS { ui.icons.add(name, data); }
        let root = ui.root();
        ui.set_layout(root, Layout::column());
        ui.menubar(root, vec![
            Menu::new("File").command("mail.new").command("mail.account").separator().command("mail.save-attachments").separator().command("mail.remove-account").separator().command("mail.quit"),
            Menu::new("Edit").command("weft.undo").command("weft.redo").separator().command("weft.cut").command("weft.copy").command("weft.paste").command("weft.select-all").separator().command("mail.find"),
            Menu::new("View").command("mail.check").separator().command("weft.palette"),
            Menu::new("Message").command("mail.reply").command("mail.reply-all").command("mail.forward").separator().command("mail.unread").command("mail.flag").separator().command("mail.archive").command("mail.junk").command("mail.trash").separator().command("mail.send").command("mail.draft").command("mail.attach").command("mail.discard"),
            Menu::new("Help").command("mail.about"),
        ]);
        // The toolbar, as Mail.app has it: check, write, answer, file away; search at the end.
        let top = ui.panel(root, Fill::Surface, Layout::row().gap(4.0).padding_xy(10.0, 6.0).fill_width());
        let mut tool_buttons: Vec<(Id, &'static str)> = Vec::new();
        for (icon, label, command) in [("refresh", "Check Mail", "mail.check"), ("edit", "New Message", "mail.new"), ("reply", "Reply", "mail.reply"), ("reply-all", "Reply All", "mail.reply-all"), ("forward", "Forward", "mail.forward"), ("archive", "Archive", "mail.archive"), ("trash", "Trash", "mail.trash"), ("flag", "Flag", "mail.flag")] {
            let b = ui.icon_button(top, icon, "");
            ui.set_button_style(b, ButtonStyle::Flat);
            ui.set_tooltip(b, label);
            ui.set_label(b, label);
            tool_buttons.push((b, command));
        }
        let gap = ui.group(top, Layout::row().grow(1.0));
        let _ = gap;
        let search = ui.field(top, "", "Search mail");
        ui.set_layout(search, Layout::default().width(260.0));
        ui.set_label(search, "Search mail");

        let split = ui.split(root, false, 0.2);
        ui.set_layout(split, Layout::row().fill());
        let left = ui.panel(split, Fill::Surface, Layout::column().gap(4.0).padding(6.0).fill());
        let side = ui.list(left, &[]);
        ui.set_layout(side, Layout::default().fill());
        ui.set_label(side, "Mailboxes");
        let right = ui.split(split, false, 0.42);
        ui.set_layout(right, Layout::row().fill());
        let list = ui.list(right, &[]);
        ui.set_columns(list, vec![Column::new("", 26.0), Column::new("From", 150.0), Column::new("Date", 84.0), Column::new("Subject", 200.0)]);
        ui.set_layout(list, Layout::default().fill());
        ui.set_label(list, "Messages");
        ui.set_context_menu(list, Menu::new("").command("mail.reply").command("mail.reply-all").command("mail.forward").separator().command("mail.unread").command("mail.flag").separator().command("mail.archive").command("mail.junk").command("mail.trash"));
        let pane = ui.group(right, Layout::column().fill());

        // Reading.
        let rroot = ui.scroll(pane);
        ui.set_layout(rroot, Layout::column().gap(6.0).padding(16.0).fill());
        let subject = ui.text(rroot, "", TextStyle::Title);
        let from = ui.label(rroot, "");
        ui.set_emphasis(from, Some(weft::FontStyle::BOLD));
        let to = ui.text(rroot, "", TextStyle::Caption);
        let date = ui.text(rroot, "", TextStyle::Caption);
        let note = ui.text(rroot, "", TextStyle::Caption);
        let files = ui.group(rroot, Layout::row().gap(6.0).wrap());
        ui.separator(rroot);
        let body = ui.group(rroot, Layout::column().gap(4.0).fill_width());
        let reader = Reader { root: rroot, subject, from, to, date, note, files, body, file_buttons: Vec::new() };

        // Writing.
        let croot = ui.group(pane, Layout::column().gap(6.0).padding(14.0).fill());
        let (_, cfrom) = form_row(ui, croot, "From", |ui, p| ui.button(p, ""));
        let (_, cto) = form_row(ui, croot, "To", |ui, p| ui.field(p, "", "Name <address>, …"));
        let (_, ccc) = form_row(ui, croot, "Cc", |ui, p| ui.field(p, "", ""));
        let (_, cbcc) = form_row(ui, croot, "Bcc", |ui, p| ui.field(p, "", ""));
        let (_, csubject) = form_row(ui, croot, "Subject", |ui, p| ui.field(p, "", ""));
        let tools = ui.group(croot, Layout::row().gap(8.0).fill_width());
        let rich = ui.checkbox(tools, "Rich text (**bold**, *italic*, lists)", true);
        let attach = ui.icon_button(tools, "paperclip", "Attach File…");
        let cbody = ui.text_area(croot, "", "Write your message");
        ui.set_layout(cbody, Layout::default().fill().fill_width());
        ui.set_label(cbody, "Message");
        let cfiles = ui.group(croot, Layout::row().gap(6.0).wrap());
        let bottom = ui.group(croot, Layout::row().gap(8.0).fill_width());
        let problems = ui.text(bottom, "", TextStyle::Caption);
        ui.set_color(problems, Some(MISSING));
        ui.set_layout(problems, Layout::default().grow(1.0));
        let discard = ui.button(bottom, "Discard");
        let draft = ui.button(bottom, "Save Draft");
        let send = ui.icon_button(bottom, "send", "Send");
        ui.set_button_style(send, ButtonStyle::Primary);
        let composer = Composer { root: croot, from: cfrom, to: cto, cc: ccc, bcc: cbcc, subject: csubject, rich, body: cbody, files: cfiles, problems, send, draft, discard, attach, file_buttons: Vec::new() };

        // Adding an account.
        let sroot = ui.scroll(pane);
        ui.set_layout(sroot, Layout::column().gap(8.0).padding(20.0).fill());
        let h = ui.text(sroot, "Add a Mail Account", TextStyle::Title);
        let _ = h;
        let intro = ui.paragraph(sroot, "Valentine reads and sends mail over IMAP and SMTP. Your password goes into the Leeloo keychain, where only Valentine may use it and only with your mail servers. Valentine itself never sees it.");
        let _ = intro;
        let (l_name, name) = form_row(ui, sroot, "Your name", |ui, p| ui.field(p, "", "Ada Lovelace"));
        let (l_email, email) = form_row(ui, sroot, "Address", |ui, p| ui.field(p, "", "you@example.org"));
        let (l_imap, imap) = form_row(ui, sroot, "Incoming", |ui, p| ui.field(p, "", "imap.example.org"));
        let (l_iport, imap_port) = form_row(ui, sroot, "Port", |ui, p| ui.field(p, "993", ""));
        let (l_smtp, smtp) = form_row(ui, sroot, "Outgoing", |ui, p| ui.field(p, "", "smtp.example.org"));
        let (l_sport, smtp_port) = form_row(ui, sroot, "Port", |ui, p| ui.field(p, "465", ""));
        let help = ui.paragraph(sroot, "");
        let krow = ui.group(sroot, Layout::row().gap(8.0).fill_width());
        let key_state = ui.label(krow, "");
        ui.set_layout(key_state, Layout::default().grow(1.0));
        let key_button = ui.icon_button(krow, "lock", "Add Password in Keychain…");
        let key_check = ui.button(krow, "Check Again");
        let problems_s = ui.text(sroot, "", TextStyle::Caption);
        ui.set_color(problems_s, Some(MISSING));
        let brow = ui.group(sroot, Layout::row().gap(8.0));
        let cancel = ui.button(brow, "Cancel");
        let add = ui.button(brow, "Add Account");
        ui.set_button_style(add, ButtonStyle::Primary);
        let setup = Setup { root: sroot, name, email, imap, imap_port, smtp, smtp_port, labels: [l_name, l_email, l_imap, l_iport, l_smtp, l_sport], help, key_state, key_button, key_check, problems: problems_s, add, cancel };

        let status = ui.text(root, "", TextStyle::Caption);
        ui.set_layout(status, Layout::default().fill_width().padding_xy(12.0, 4.0));
        ui.set_label(status, "Status");
        let mut v = Valentine {
            store, outbox, now: 0, offset_min: 0, view: View::Reader, at: None, in_outbox: false, side, side_rows: Vec::new(), list, list_rows: Vec::new(), search, query: Query::default(),
            reader, shown: None, message: None, composer, draft: Mail::default(), draft_account: None, setup, keychain: Vec::new(), status, tool_buttons, note: String::new(),
            asking_discard: None, asking_remove: None,
        };
        // The first account's Inbox, or the account form when there is none.
        let first = v.store.accounts.first().map(|a| a.id.clone());
        if let Some(a) = first {
            let inbox = v.store.folder_with(&a, Role::Inbox).map(|f| f.name.clone()).unwrap_or("INBOX".into());
            v.at = Some((a, inbox));
            v.set_view(ui, View::Reader);
        } else {
            v.start_setup(ui);
        }
        v.refresh(ui);
        v
    }

    fn set_view(&mut self, ui: &mut Ui, view: View) {
        self.view = view;
        ui.set_visible(self.reader.root, view == View::Reader);
        ui.set_visible(self.composer.root, view == View::Compose);
        ui.set_visible(self.setup.root, view == View::Setup);
        let reading = view == View::Reader && self.shown.is_some();
        for c in ["mail.reply", "mail.reply-all", "mail.forward", "mail.unread", "mail.flag", "mail.archive", "mail.junk", "mail.trash"] { ui.commands.set_enabled(c, reading && !self.in_outbox); }
        ui.commands.set_enabled("mail.save-attachments", reading && self.message.as_ref().is_some_and(|m| !m.attachments.is_empty()));
        for c in ["mail.send", "mail.draft", "mail.attach", "mail.discard"] { ui.commands.set_enabled(c, view == View::Compose); }
        ui.commands.set_enabled("mail.remove-account", !self.store.accounts.is_empty());
        if let Some(m) = self.shown.as_ref().and_then(|r| self.store.folder(&r.account, &r.folder)?.get(r.uid)) { ui.commands.set_checked("mail.flag", m.flagged()); }
    }

    /// The sidebar, the list and the status line, from the store.
    pub fn refresh(&mut self, ui: &mut Ui) {
        let mut rows = Vec::new();
        self.side_rows.clear();
        for a in &self.store.accounts {
            rows.push(vec![if a.name.is_empty() { a.email.clone() } else { format!("{} — {}", a.name, a.email) }]);
            self.side_rows.push(Side::Account(a.id.clone()));
            for f in self.store.sidebar(&a.id) {
                let n = f.unread();
                let label = if n > 0 && f.role() != Role::Sent && f.role() != Role::Trash { format!("    {}  ({n})", f.label()) } else { format!("    {}", f.label()) };
                rows.push(vec![label]);
                self.side_rows.push(Side::Folder(a.id.clone(), f.name.clone()));
            }
        }
        if !self.outbox.items.is_empty() {
            rows.push(vec![format!("Outbox  ({})", self.outbox.items.len())]);
            self.side_rows.push(Side::Outbox);
        }
        ui.set_rows(self.side, Rows(rows));
        let at = if self.in_outbox { self.side_rows.iter().position(|s| *s == Side::Outbox) }
            else { self.at.as_ref().and_then(|(a, f)| self.side_rows.iter().position(|s| *s == Side::Folder(a.clone(), f.clone()))) };
        ui.select_row(self.side, at);
        self.fill_list(ui);
        self.status_line(ui);
    }

    /// The middle list: the folder's conversations (newest first, each in the order
    /// it was written, replies indented), or what the search finds in every folder.
    pub fn fill_list(&mut self, ui: &mut Ui) {
        let mut refs: Vec<Ref> = Vec::new();
        let mut rows: Vec<Vec<String>> = Vec::new();
        let row = |m: &store::Summary, indent: bool, now: i64, off: i32| {
            let mark = if m.flags & flag::FLAGGED != 0 { "⚑" } else if !m.seen() { "●" } else if m.flags & flag::ANSWERED != 0 { "↩" } else { "" };
            let clip = if m.attachments > 0 { " 📎" } else { "" };
            let subject = if m.subject.is_empty() { "(no subject)".to_string() } else { m.subject.clone() };
            vec![mark.to_string(), m.from_name(), list_date(m.date, now, off), format!("{}{subject}{clip}", if indent { "    ↳ " } else { "" })]
        };
        if self.in_outbox {
            for q in &self.outbox.items {
                let state = match &q.state { State::Refused(why) => format!("Not sent: {why}"), State::Sending => "Sending…".into(), State::Waiting { .. } if q.tries == 0 => "Waiting".into(), State::Waiting { .. } => format!("Will try again ({})", q.last_error) };
                rows.push(vec!["↗".into(), q.rcpt.join(", "), state, q.subject.clone()]);
                refs.push(Ref { account: q.account.clone(), folder: String::new(), uid: 0 });
            }
        } else if !self.query.is_empty() {
            for h in search(&self.store, None, &self.query, 500) {
                if let Some(m) = self.store.folder(&h.account, &h.folder).and_then(|f| f.get(h.uid)) { rows.push(row(m, false, self.now, self.offset_min)); }
                refs.push(Ref { account: h.account, folder: h.folder, uid: h.uid });
            }
        } else if let Some(f) = self.at.as_ref().and_then(|(a, f)| self.store.folder(a, f)) {
            let mail: Vec<&store::Summary> = f.mail.iter().filter(|m| m.flags & flag::DELETED == 0).collect();
            let parents: Vec<Vec<&str>> = mail.iter().map(|m| { let mut p: Vec<&str> = m.references.split(' ').filter(|s| !s.is_empty()).collect(); if !m.in_reply_to.is_empty() { p.push(&m.in_reply_to); } p }).collect();
            let items: Vec<Item> = mail.iter().zip(&parents).map(|(m, p)| Item { id: (!m.message_id.is_empty()).then_some(m.message_id.as_str()), parents: p.clone(), subject: &m.subject }).collect();
            let group = thread(&items);
            let mut order: Vec<usize> = (0..mail.len()).collect();
            let newest = |g: usize| mail.iter().zip(&group).filter(|(_, x)| **x == g).map(|(m, _)| m.date).max().unwrap_or(0);
            let mut newest_of: Vec<i64> = vec![0; group.iter().copied().max().map_or(0, |g| g + 1)];
            for (i, g) in group.iter().enumerate() { newest_of[*g] = newest_of[*g].max(mail[i].date.max(newest(*g))); }
            order.sort_by(|a, b| newest_of[group[*b]].cmp(&newest_of[group[*a]]).then(group[*a].cmp(&group[*b])).then(mail[*a].date.cmp(&mail[*b].date)).then(mail[*a].uid.cmp(&mail[*b].uid)));
            let mut seen_group: Vec<bool> = vec![false; newest_of.len()];
            for i in order {
                let indent = seen_group[group[i]];
                seen_group[group[i]] = true;
                rows.push(row(mail[i], indent, self.now, self.offset_min));
                refs.push(Ref { account: f.account.clone(), folder: f.name.clone(), uid: mail[i].uid });
            }
        }
        let sel = self.shown.as_ref().and_then(|s| refs.iter().position(|r| r == s));
        self.list_rows = refs;
        ui.set_rows(self.list, Rows(rows));
        ui.select_row(self.list, sel);
    }

    fn status_line(&mut self, ui: &mut Ui) {
        let waiting = self.outbox.waiting();
        let mut s = self.note.clone();
        if waiting > 0 { if !s.is_empty() { s.push_str("  •  "); } s.push_str(&format!("{waiting} in the Outbox")); }
        if s.is_empty() {
            s = match self.at.as_ref().and_then(|(a, f)| self.store.folder(a, f)) {
                Some(f) => format!("{} messages, {} unread", f.mail.len(), f.unread()),
                None => String::new(),
            };
        }
        ui.set_text(self.status, &s);
    }

    /// Shows a line in the status bar and as a toast.
    pub fn say(&mut self, ui: &mut Ui, text: &str) {
        self.note = text.into();
        ui.toast(text, None, 3000);
        self.status_line(ui);
    }
    /// The status bar's text (tests and gates).
    pub fn status_text<'a>(&self, ui: &'a Ui) -> &'a str { ui.text_of(self.status) }
    /// The list's rows as refs (tests and gates).
    pub fn rows(&self) -> &[Ref] { &self.list_rows }
    /// A widget by its name in the window, for tests and gates: `side`, `to`, `cc`,
    /// `bcc`, `subject`, `body`, `send`, `problems`, `name`, `email`, `imap`, `smtp`,
    /// `add`, `keychain`, `key-state`, `setup-problems`, `reader-subject`, `note`.
    pub fn widget(&self, name: &str) -> Option<Id> {
        let (c, s, r) = (&self.composer, &self.setup, &self.reader);
        Some(match name {
            "side" => self.side, "to" => c.to, "cc" => c.cc, "bcc" => c.bcc, "subject" => c.subject, "body" => c.body, "send" => c.send, "problems" => c.problems,
            "name" => s.name, "email" => s.email, "imap" => s.imap, "smtp" => s.smtp, "add" => s.add, "keychain" => s.key_button, "key-state" => s.key_state,
            "setup-problems" => s.problems, "reader-subject" => r.subject, "note" => r.note,
            _ => return None,
        })
    }

    // ---- reading ----------------------------------------------------------------

    /// The program loaded (or fetched) the message's text: show it.
    pub fn show(&mut self, ui: &mut Ui, at: Ref, raw: &[u8]) -> Vec<Do> {
        let m = message::parse(raw);
        let r = &self.reader;
        ui.set_text(r.subject, &if m.subject().is_empty() { "(no subject)".into() } else { m.subject() });
        ui.set_text(r.from, &m.from());
        let h = &m.headers;
        let mut to = format!("To: {}", h.text("to").unwrap_or_default());
        if let Some(cc) = h.text("cc").filter(|c| !c.is_empty()) { to.push_str(&format!("   Cc: {cc}")); }
        ui.set_text(r.to, &to);
        let when = h.get("date").and_then(sex_mail::date::parse).map(|t| sex_mail::date::format(t, self.offset_min)).unwrap_or_default();
        ui.set_text(r.date, &when);
        let note = if m.text.is_none() && m.html.is_some() {
            if m.has_remote_content() { "Shown as text. Pictures from the internet are not loaded, so senders can't tell you read it." } else { "Shown as text." }
        } else if m.has_remote_content() { "Pictures from the internet are not loaded, so senders can't tell you read it." } else { "" };
        ui.set_text(r.note, note);
        // Attachments: one button each; it saves through Loom.
        ui.clear(self.reader.files);
        self.reader.file_buttons.clear();
        for a in &m.attachments {
            let name = if a.filename.is_empty() { "attachment".to_string() } else { a.filename.clone() };
            let b = ui.icon_button(self.reader.files, "paperclip", &format!("{name} ({})", size_words(a.data.len())));
            ui.set_tooltip(b, "Save…");
            self.reader.file_buttons.push(b);
        }
        // The text, quoted runs dimmed.
        ui.clear(self.reader.body);
        let text = m.text.clone().or_else(|| m.html.as_deref().map(store::strip_html)).unwrap_or_default();
        let mut block = String::new();
        let mut quoted = false;
        let mut blocks = 0;
        let flush = |ui: &mut Ui, block: &mut String, quoted: bool, body: Id| {
            let t = block.trim_end_matches('\n');
            if !t.is_empty() || !quoted {
                let p = ui.paragraph(body, t);
                if quoted { ui.set_color(p, Some(Color::hex(0x8A8580))); }
            }
            block.clear();
        };
        for line in text.replace("\r\n", "\n").split('\n') {
            let q = line.starts_with('>');
            if q != quoted && blocks < 200 { flush(ui, &mut block, quoted, self.reader.body); blocks += 1; quoted = q; }
            block.push_str(line);
            block.push('\n');
        }
        flush(ui, &mut block, quoted, self.reader.body);
        let mut out = Vec::new();
        // Reading marks it read, here and on the server.
        if let Some(sum) = self.store.folder_mut(&at.account, &at.folder).and_then(|f| f.get_mut(at.uid)) {
            if !sum.seen() { sum.flags |= flag::SEEN; out.push(Do::Flag { at: at.clone(), flag: flag::SEEN, on: true }); }
        }
        self.shown = Some(at);
        self.message = Some(m);
        self.set_view(ui, View::Reader);
        if !out.is_empty() { self.refresh(ui); }
        out
    }

    /// The message could not be loaded (offline and not kept).
    pub fn show_failed(&mut self, ui: &mut Ui, why: &str) {
        ui.set_text(self.reader.subject, "This message isn't on this computer yet");
        ui.set_text(self.reader.from, "");
        ui.set_text(self.reader.to, "");
        ui.set_text(self.reader.date, "");
        ui.set_text(self.reader.note, why);
        ui.clear(self.reader.body);
        ui.clear(self.reader.files);
        self.reader.file_buttons.clear();
        self.message = None;
    }

    fn selected_ref(&self, ui: &Ui) -> Option<Ref> { ui.selected_row(self.list).and_then(|i| self.list_rows.get(i)).cloned() }

    fn current(&self) -> Option<Ref> { self.shown.clone().filter(|_| !self.in_outbox) }

    // ---- writing ----------------------------------------------------------------

    fn account_for_compose(&self) -> Option<String> {
        self.draft_account.clone().or_else(|| self.at.as_ref().map(|a| a.0.clone())).or_else(|| self.store.accounts.first().map(|a| a.id.clone()))
    }

    /// Opens the composer with `mail` (empty for a new message).
    pub fn compose(&mut self, ui: &mut Ui, mail: Mail, account: Option<String>) {
        self.draft_account = account.or_else(|| self.account_for_compose());
        let c = &self.composer;
        ui.set_text(c.to, &mail.to.join(", "));
        ui.set_text(c.cc, &mail.cc.join(", "));
        ui.set_text(c.bcc, &mail.bcc.join(", "));
        ui.set_text(c.subject, &mail.subject);
        ui.set_text(c.body, &mail.body);
        ui.set_checked(c.rich, mail.rich || mail.body.is_empty());
        self.draft = mail;
        self.from_label(ui);
        self.files_row(ui);
        ui.set_text(self.composer.problems, "");
        self.set_view(ui, View::Compose);
        // The cursor goes where the person writes: To for a new message, the top of the
        // text for a reply.
        if ui.text_of(self.composer.to).is_empty() { ui.focus(Some(self.composer.to)); } else { ui.focus(Some(self.composer.body)); ui.set_field_cursor(self.composer.body, 0); }
    }

    fn from_label(&mut self, ui: &mut Ui) {
        let a = self.draft_account.as_ref().and_then(|id| self.store.account(id));
        ui.set_text(self.composer.from, &a.map_or("Add an account first".into(), |a| a.from_header_plain()));
        ui.set_enabled(self.composer.from, self.store.accounts.len() > 1);
    }

    fn files_row(&mut self, ui: &mut Ui) {
        ui.clear(self.composer.files);
        self.composer.file_buttons.clear();
        for f in &self.draft.attachments {
            let b = ui.icon_button(self.composer.files, "close", &format!("{} ({})", f.name, size_words(f.data.len())));
            ui.set_tooltip(b, "Remove");
            self.composer.file_buttons.push(b);
        }
    }

    /// The person picked a file in Loom's Open box.
    pub fn attach(&mut self, ui: &mut Ui, name: &str, data: Vec<u8>) {
        let name = name.rsplit('/').next().unwrap_or(name).to_string();
        self.draft.attachments.push(File { content_type: compose::content_type_of(&name).into(), name, data });
        self.files_row(ui);
    }

    /// The message as the fields hold it.
    pub fn read_draft(&self, ui: &Ui) -> Mail {
        let c = &self.composer;
        let from = self.draft_account.as_ref().and_then(|id| self.store.account(id)).map(|a| a.from_header()).unwrap_or_default();
        Mail {
            from, to: compose::recipients(ui.text_of(c.to)), cc: compose::recipients(ui.text_of(c.cc)), bcc: compose::recipients(ui.text_of(c.bcc)),
            subject: ui.text_of(c.subject).to_string(), body: ui.text_of(c.body).to_string(), rich: ui.is_checked(c.rich),
            in_reply_to: self.draft.in_reply_to.clone(), references: self.draft.references.clone(), attachments: self.draft.attachments.clone(),
        }
    }

    fn send(&mut self, ui: &mut Ui) -> Vec<Do> {
        let mail = self.read_draft(ui);
        let mut problems = mail.problems();
        if mail.subject.trim().is_empty() && mail.body.trim().is_empty() && mail.attachments.is_empty() { problems.push("The message is empty"); }
        if !problems.is_empty() {
            ui.set_text(self.composer.problems, &problems.join(" • "));
            let field = if mail.to.is_empty() && mail.cc.is_empty() && mail.bcc.is_empty() || problems.contains(&"One of the addresses can't be used") { self.composer.to } else { self.composer.body };
            ui.focus(Some(field));
            return Vec::new();
        }
        let Some(account) = self.draft_account.clone() else { return Vec::new() };
        self.close_compose(ui);
        vec![Do::Send { account, mail: Box::new(mail) }]
    }

    fn close_compose(&mut self, ui: &mut Ui) {
        self.draft = Mail::default();
        ui.set_text(self.composer.body, "");
        self.set_view(ui, View::Reader);
        ui.focus(Some(self.list));
    }

    fn answer(&mut self, ui: &mut Ui, kind: Answer) -> Vec<Do> {
        let (Some(at), Some(m)) = (self.current(), self.message.clone()) else { return Vec::new() };
        let Some(a) = self.store.account(&at.account).cloned() else { return Vec::new() };
        let mut mail = compose::answer(&m, kind, &a.from_header(), &a.signature, self.offset_min);
        mail.rich = true;
        self.compose(ui, mail, Some(a.id));
        Vec::new()
    }

    // ---- accounts ---------------------------------------------------------------

    fn start_setup(&mut self, ui: &mut Ui) {
        let s = &self.setup;
        for f in [s.name, s.email, s.imap, s.smtp] { ui.set_text(f, ""); }
        ui.set_text(s.imap_port, "993");
        ui.set_text(s.smtp_port, "465");
        ui.set_enabled(s.cancel, !self.store.accounts.is_empty());
        self.set_view(ui, View::Setup);
        self.setup_changed(ui, true);
        ui.focus(Some(self.setup.name));
    }

    /// The account the form describes.
    pub fn setup_account(&self, ui: &Ui) -> Account {
        let s = &self.setup;
        let email = ui.text_of(s.email).trim().to_string();
        let mut a = store::guess_account(ui.text_of(s.name).trim(), &email);
        a.imap_host = ui.text_of(s.imap).trim().to_ascii_lowercase();
        a.smtp_host = ui.text_of(s.smtp).trim().to_ascii_lowercase();
        a.imap_port = ui.text_of(s.imap_port).trim().parse().unwrap_or(0);
        a.smtp_port = ui.text_of(s.smtp_port).trim().parse().unwrap_or(0);
        a
    }

    /// What the form still lacks, by field index (name, address, incoming, port,
    /// outgoing, port), with the words to show.
    fn setup_missing(&self, ui: &Ui) -> Vec<(usize, &'static str)> {
        let a = self.setup_account(ui);
        let host_ok = |h: &str| !h.is_empty() && h.contains('.') && leeloo_host(h);
        let mut m = Vec::new();
        if a.name.is_empty() { m.push((0, "Type your name as people should see it")); }
        if !compose::valid_address(&a.email) { m.push((1, "Type your e-mail address")); }
        if !host_ok(&a.imap_host) { m.push((2, "Type the incoming (IMAP) server")); }
        if a.imap_port == 0 { m.push((3, "Type the incoming port (993)")); }
        if !host_ok(&a.smtp_host) { m.push((4, "Type the outgoing (SMTP) server")); }
        if a.smtp_port == 0 { m.push((5, "Type the outgoing port (465)")); }
        m
    }

    /// Re-reads the form: servers follow the address while the person has not typed
    /// them, missing input is highlighted, the keychain line says what to do.
    fn setup_changed(&mut self, ui: &mut Ui, email_changed: bool) {
        let s = &self.setup;
        let email = ui.text_of(s.email).trim().to_string();
        if email_changed && email.contains('@') {
            let g = store::guess_account("", &email);
            let derived = |h: &str| h.is_empty() || h.starts_with("imap.") || h.starts_with("smtp.") || store::PROVIDERS.iter().any(|p| p.imap == h || p.smtp == h);
            if derived(ui.text_of(s.imap)) { ui.set_text(s.imap, &g.imap_host); }
            if derived(ui.text_of(s.smtp)) { ui.set_text(s.smtp, &g.smtp_host); }
        }
        let help = match store::provider_for(&email) {
            Some(p) if p.sign_in == SignIn::OAuth => format!("{} For now, ask your provider for an app password if it offers one.", p.help),
            Some(p) => format!("{}.", p.help),
            None if email.contains('@') => "Your provider's help pages list its IMAP and SMTP servers. Ports 993 and 465 are encrypted from the first byte; Valentine uses nothing else.".into(),
            None => String::new(),
        };
        ui.set_text(self.setup.help, &help);
        let missing = self.setup_missing(ui);
        for (i, l) in self.setup.labels.iter().enumerate() { ui.set_color(*l, missing.iter().any(|(k, _)| *k == i).then_some(MISSING)); }
        let a = self.setup_account(ui);
        let has_key = self.keychain.iter().any(|k| *k == a.entry);
        let key_text = if !compose::valid_address(&a.email) { "Password: type your address first".to_string() }
            else if has_key { format!("Password: in the keychain as {} ✓", a.entry) }
            else { format!("Password: not in the keychain yet (it goes in as {})", a.entry) };
        ui.set_text(self.setup.key_state, &key_text);
        ui.set_color(self.setup.key_state, (!has_key && missing.is_empty()).then_some(MISSING));
        ui.set_enabled(self.setup.key_button, missing.is_empty());
        let mut words: Vec<&str> = missing.iter().map(|(_, w)| *w).collect();
        if missing.is_empty() && !has_key { words.push("Add the password in the keychain, then Check Again"); }
        ui.set_text(self.setup.problems, &words.join(" • "));
        ui.set_enabled(self.setup.add, missing.is_empty() && has_key);
    }

    /// The keychain entries Valentine may use (from the program).
    pub fn set_keychain(&mut self, ui: &mut Ui, names: Vec<String>) {
        self.keychain = names;
        if self.view == View::Setup { self.setup_changed(ui, false); }
    }

    // ---- events -----------------------------------------------------------------

    pub fn on(&mut self, ui: &mut Ui, r: &Response) -> Vec<Do> {
        match r {
            Response::Selected(id) if *id == self.side => {
                let Some(row) = ui.selected_row(self.side).and_then(|i| self.side_rows.get(i)).cloned() else { return Vec::new() };
                self.query = Query::default();
                ui.set_text(self.search, "");
                match row {
                    Side::Folder(a, f) => { self.at = Some((a, f)); self.in_outbox = false; }
                    Side::Account(a) => { let inbox = self.store.folder_with(&a, Role::Inbox).map_or("INBOX".into(), |f| f.name.clone()); self.at = Some((a, inbox)); self.in_outbox = false; }
                    Side::Outbox => self.in_outbox = true,
                }
                self.shown = None;
                self.message = None;
                if self.view != View::Compose { self.set_view(ui, View::Reader); }
                self.refresh(ui);
                ui.focus(Some(self.side));
                Vec::new()
            }
            Response::Selected(id) if *id == self.list => {
                if self.in_outbox { return Vec::new(); }
                let Some(at) = self.selected_ref(ui) else { return Vec::new() };
                if self.shown.as_ref() == Some(&at) && self.view == View::Reader { return Vec::new(); }
                if self.view == View::Compose { return Vec::new(); }
                vec![Do::Open(at)]
            }
            Response::Activated(id, _) if *id == self.list => {
                if self.in_outbox { return Vec::new(); }
                // Double-click a draft: write on.
                let Some(at) = self.selected_ref(ui) else { return Vec::new() };
                let is_draft = self.store.folder(&at.account, &at.folder).is_some_and(|f| f.role() == Role::Drafts);
                if is_draft { if let Some(m) = self.message.clone().filter(|_| self.shown.as_ref() == Some(&at)) { return self.edit_draft(ui, &at, &m); } }
                vec![Do::Open(at)]
            }
            Response::Changed(id) if *id == self.search => {
                self.query = Query::parse(ui.text_of(self.search));
                self.fill_list(ui);
                ui.focus(Some(self.search));
                Vec::new()
            }
            Response::Changed(id) if *id == self.setup.email => { self.setup_changed(ui, true); Vec::new() }
            Response::Changed(id) if [self.setup.name, self.setup.imap, self.setup.smtp, self.setup.imap_port, self.setup.smtp_port].contains(id) => { self.setup_changed(ui, false); Vec::new() }
            Response::Changed(id) if [self.composer.to, self.composer.cc, self.composer.bcc].contains(id) => { ui.set_text(self.composer.problems, ""); Vec::new() }
            Response::Clicked(id) => self.clicked(ui, *id),
            Response::Command(c) => self.command(ui, c),
            Response::Dialog(d, v) => {
                if self.asking_discard == Some(*d) {
                    self.asking_discard = None;
                    if *v == DialogValue::Button(0) { self.close_compose(ui); }
                    return Vec::new();
                }
                if let Some((q, id)) = self.asking_remove.clone() {
                    if q == *d {
                        self.asking_remove = None;
                        if *v == DialogValue::Button(0) {
                            self.store.remove_account(&id);
                            self.at = None;
                            self.shown = None;
                            if self.store.accounts.is_empty() { self.start_setup(ui); } else { let a = self.store.accounts[0].id.clone(); self.at = Some((a, "INBOX".into())); }
                            self.refresh(ui);
                            return vec![Do::Accounts];
                        }
                    }
                }
                Vec::new()
            }
            Response::Close => vec![Do::Quit],
            _ => Vec::new(),
        }
    }

    fn edit_draft(&mut self, ui: &mut Ui, at: &Ref, m: &Message) -> Vec<Do> {
        let h = &m.headers;
        let mail = Mail {
            to: compose::recipients(&h.text("to").unwrap_or_default()), cc: compose::recipients(&h.text("cc").unwrap_or_default()),
            subject: m.subject(), body: m.text.clone().unwrap_or_default(), rich: m.html.is_some(), in_reply_to: m.in_reply_to(), references: m.references(),
            attachments: m.attachments.iter().map(|a| File { name: a.filename.clone(), content_type: a.content_type.clone(), data: a.data.clone() }).collect(), ..Mail::default()
        };
        self.compose(ui, mail, Some(at.account.clone()));
        // The old draft goes once the new one is saved or sent.
        vec![Do::Expunge(at.clone())]
    }

    fn clicked(&mut self, ui: &mut Ui, id: Id) -> Vec<Do> {
        if let Some(i) = self.reader.file_buttons.iter().position(|b| *b == id) { return vec![Do::SaveAttachment(i)]; }
        if let Some(i) = self.composer.file_buttons.iter().position(|b| *b == id) {
            self.draft.attachments.remove(i);
            self.files_row(ui);
            return Vec::new();
        }
        if let Some((_, c)) = self.tool_buttons.iter().find(|(b, _)| *b == id) { let c = *c; return self.command(ui, c); }
        if id == self.composer.attach { return self.command(ui, "mail.attach"); }
        let (c, s) = (&self.composer, &self.setup);
        if id == c.send { return self.send(ui); }
        if id == c.draft { return self.command(ui, "mail.draft"); }
        if id == c.discard { return self.command(ui, "mail.discard"); }
        if id == c.from {
            // The next account.
            let ids: Vec<String> = self.store.accounts.iter().map(|a| a.id.clone()).collect();
            let i = self.draft_account.as_ref().and_then(|d| ids.iter().position(|x| x == d)).map_or(0, |i| (i + 1) % ids.len().max(1));
            self.draft_account = ids.get(i).cloned();
            self.from_label(ui);
            return Vec::new();
        }
        if id == s.key_button { return vec![Do::Keychain(self.setup_account(ui))]; }
        if id == s.key_check { return vec![Do::CheckKeychain]; }
        if id == s.cancel { self.set_view(ui, View::Reader); return Vec::new(); }
        if id == s.add {
            if !self.setup_missing(ui).is_empty() { self.setup_changed(ui, false); return Vec::new(); }
            let a = self.setup_account(ui);
            let id = a.id.clone();
            self.store.put_account(a);
            self.at = Some((id, "INBOX".into()));
            self.in_outbox = false;
            self.set_view(ui, View::Reader);
            self.refresh(ui);
            return vec![Do::Accounts];
        }
        Vec::new()
    }

    fn command(&mut self, ui: &mut Ui, c: &str) -> Vec<Do> {
        match c {
            "mail.quit" => vec![Do::Quit],
            "mail.check" => vec![Do::CheckMail],
            "mail.find" => { ui.focus(Some(self.search)); Vec::new() }
            "mail.new" => { if self.store.accounts.is_empty() { self.start_setup(ui); } else { self.compose(ui, Mail { rich: true, ..Mail::default() }, None); } Vec::new() }
            "mail.account" => { self.start_setup(ui); Vec::new() }
            "mail.remove-account" => {
                let Some(a) = self.at.as_ref().and_then(|(a, _)| self.store.account(a)).cloned() else { return Vec::new() };
                let d = ui.message("Remove this account?", &format!("{} and the mail kept for it leave this computer. Nothing is deleted on the server, and the keychain keeps its password until you prune it in Settings.", a.email), &["Remove", "Cancel"], 1, 1);
                self.asking_remove = Some((d, a.id));
                Vec::new()
            }
            "mail.reply" => self.answer(ui, Answer::Reply),
            "mail.reply-all" => self.answer(ui, Answer::ReplyAll),
            "mail.forward" => self.answer(ui, Answer::Forward),
            "mail.unread" | "mail.flag" => {
                let Some(at) = self.current() else { return Vec::new() };
                let (f, on) = {
                    let Some(m) = self.store.folder(&at.account, &at.folder).and_then(|f| f.get(at.uid)) else { return Vec::new() };
                    if c == "mail.unread" { (flag::SEEN, !m.seen()) } else { (flag::FLAGGED, !m.flagged()) }
                };
                if let Some(m) = self.store.folder_mut(&at.account, &at.folder).and_then(|x| x.get_mut(at.uid)) { if on { m.flags |= f } else { m.flags &= !f } }
                if f == flag::FLAGGED { ui.commands.set_checked("mail.flag", on); }
                self.refresh(ui);
                vec![Do::Flag { at, flag: f, on }]
            }
            "mail.archive" | "mail.junk" | "mail.trash" => {
                let Some(at) = self.current().or_else(|| self.selected_ref(ui)) else { return Vec::new() };
                let role = match c { "mail.archive" => Role::Archive, "mail.junk" => Role::Junk, _ => Role::Trash };
                let here = self.store.folder(&at.account, &at.folder).map(|f| f.role());
                if here == Some(Role::Trash) && role == Role::Trash { return self.leave(ui, at.clone(), Do::Expunge(at)); }
                if self.store.folder_with(&at.account, role).is_none() {
                    self.say(ui, &format!("This account has no {} folder", role.label().unwrap_or("such")));
                    return Vec::new();
                }
                self.leave(ui, at.clone(), Do::Move { at, to: role })
            }
            "mail.send" => self.send(ui),
            "mail.draft" => {
                let Some(account) = self.draft_account.clone() else { return Vec::new() };
                let mail = self.read_draft(ui);
                self.close_compose(ui);
                vec![Do::SaveDraft { account, mail: Box::new(mail) }]
            }
            "mail.attach" => if self.view == View::Compose { vec![Do::Attach] } else { Vec::new() },
            "mail.discard" => {
                let m = self.read_draft(ui);
                if m.body.trim().is_empty() && m.to.is_empty() && m.subject.is_empty() && m.attachments.is_empty() { self.close_compose(ui); }
                else { self.asking_discard = Some(ui.message("Discard this message?", "What you wrote is not kept.", &["Discard", "Keep Writing"], 1, 1)); }
                Vec::new()
            }
            "mail.save-attachments" => if self.message.as_ref().is_some_and(|m| !m.attachments.is_empty()) { vec![Do::SaveAttachment(0)] } else { Vec::new() },
            "mail.about" => { ui.message("About Valentine", "Valentine is the SexOS mail app: your accounts over IMAP and SMTP, kept on this computer so it opens, reads and searches offline, with mail written offline sent once you are back.\n\nPasswords live in the Leeloo keychain and never in Valentine. Pictures from the internet are never loaded behind your back.", &["OK"], 0, 0); Vec::new() }
            _ => Vec::new(),
        }
    }

    /// The message leaves the folder: drop it from the list now and show the next one.
    fn leave(&mut self, ui: &mut Ui, at: Ref, d: Do) -> Vec<Do> {
        let i = self.list_rows.iter().position(|r| *r == at);
        let next = i.and_then(|i| self.list_rows.get(i + 1).or_else(|| i.checked_sub(1).and_then(|j| self.list_rows.get(j)))).cloned();
        self.shown = None;
        self.message = None;
        let mut out = vec![d];
        match next { Some(n) => out.push(Do::Open(n)), None => self.show_failed(ui, "") }
        out
    }

    /// After the program moved, deleted or synced: rebuild from the store.
    pub fn changed(&mut self, ui: &mut Ui) {
        if let Some(s) = &self.shown { if self.store.folder(&s.account, &s.folder).and_then(|f| f.get(s.uid)).is_none() { self.shown = None; } }
        self.refresh(ui);
        self.set_view(ui, self.view);
    }
}

/// A host name a keychain entry can name (letters, digits, dots and dashes).
fn leeloo_host(h: &str) -> bool { h.split('.').all(|l| !l.is_empty() && l.len() <= 63 && l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')) }

trait PlainFrom { fn from_header_plain(&self) -> String; }
impl PlainFrom for Account {
    /// `Name <email>` as shown (not encoded).
    fn from_header_plain(&self) -> String { if self.name.is_empty() { self.email.clone() } else { format!("{} <{}>", self.name, self.email) } }
}
