// SPDX-License-Identifier: GPL-3.0-only
//! Sexport's window, on Weft, laid out like Steam's client: a top bar with Library,
//! Catalog and Downloads and a search field; the library's games down the left; and
//! the page on the right: a grid of covers, a game's page (banner, Play, play time,
//! saves, what it needs, where it came from), the catalog of ports, or the downloads.
//!
//! All of it runs on the host for tests. The program (main.rs) does the files and the
//! network: it acts on the [`Do`]s this hands back and tells it what changed.
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use weft::text::Fonts;
use weft::{ButtonStyle, Command, DialogId, DialogValue, Fill, Id, Layout, Menu, Response, Rows, TextStyle, Ui};

use crate::catalog::{self, Method, Port};
use crate::cover::{self, Art};
use crate::job::{Job, Queue, Step};
use crate::library::{self, Game, Library, Runs};
use crate::saves::Backup;

/// What the program should do for the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    /// Start the game, full screen.
    Play(String),
    /// Download and unpack the newest release of `repo` as game `id`.
    Graft { id: String, title: String, repo: String },
    /// Look for a newer release of a grafted game, and graft it if there is one.
    Update(String),
    Cancel(String),
    /// Remove the game's files (its saves are backed up first).
    Prune(String),
    Backup(String),
    Restore { id: String, backup: String },
    /// Save a copy of a backup somewhere the person picks (Loom's Save box).
    Export { id: String, backup: String },
    /// Put a backup the person picks (Loom's Open box) among the game's backups.
    Import(String),
    /// A picture the person picks becomes the game's cover.
    Cover(String),
    /// Show the game's folder in Loom.
    Folder(String),
    /// The game's page opened: list its backups (`set_backups`).
    Opened(String),
    /// The library changed (favourite): write it.
    SaveLibrary,
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page { Library, Catalog, Downloads, Game(String) }

#[derive(Clone, Debug, PartialEq, Eq)]
enum Action { Nav(Page), Open(String), Play(String), Graft(String), Update(String), Cancel(String), Prune(String), Backup(String), Restore, Export, Import(String), Cover(String), Folder(String), Add, Retry(String) }

/// What a game's page and card show, from the library, the catalog or both.
#[derive(Clone, Debug)]
pub struct Info {
    pub id: String,
    pub title: String,
    pub system: String,
    pub method: Option<Method>,
    pub needs: String,
    pub about: String,
    pub repo: String,
    pub colours: (u32, u32, u32),
}

impl Info {
    fn of_port(p: &Port) -> Info {
        Info { id: p.id.into(), title: p.title.into(), system: p.system.into(), method: Some(p.method), needs: p.needs.into(), about: p.about.into(), repo: p.repo.into(), colours: p.colours }
    }
    fn of_game(g: &Game) -> Info {
        match catalog::find(&g.id) {
            Some(p) => Info { title: g.title.clone(), ..Info::of_port(p) },
            None => {
                // A game added from GitHub: colours from its name.
                let s = cover::seed_of(&g.id);
                let pick = |k: u32| [0x2A1B5Eu32, 0x14325E, 0x3B0F4F, 0x1E5631, 0x5E1028, 0x24262B][(s >> k) as usize % 6];
                Info { id: g.id.clone(), title: g.title.clone(), system: if g.system.is_empty() { "PC port".into() } else { g.system.clone() }, method: None,
                    needs: "See the project's page for the game files it needs".into(), about: alloc::format!("Added from github.com/{}.", g.repo), repo: g.repo.clone(),
                    colours: (pick(0), 0x08080C, [0xF2B035u32, 0x7FD3FF, 0x4BE3C1, 0xF08A3C][(s >> 7) as usize % 4]) }
            }
        }
    }
}

/// The game id for a repository added by hand: its name, lowercased, letters and digits.
pub fn id_for_repo(repo: &str, taken: impl Fn(&str) -> bool) -> String {
    let name = repo.rsplit('/').next().unwrap_or(repo);
    let mut id: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).take(40).collect();
    if id.is_empty() { id = "game".into(); }
    let base = id.clone();
    let mut n = 2;
    while taken(&id) { id = alloc::format!("{base}{n}"); n += 1; }
    id
}

/// `text`, cut to `n` characters with an ellipsis.
fn short(text: &str, n: usize) -> String {
    if text.chars().count() <= n { return text.into(); }
    let mut s: String = text.chars().take(n - 1).collect();
    s = String::from(s.trim_end());
    s.push('…');
    s
}

/// One card's size in layout units: the capsule and the room around it.
const CARD_W: f32 = 168.0;
const CAPSULE_W: f32 = 150.0;
const CAPSULE_H: f32 = 225.0;
const GAP: f32 = 16.0;

pub struct Sexport {
    pub library: Library,
    pub queue: Queue,
    pub page: Page,
    /// Backups of the game whose page is open.
    pub backups: Vec<Backup>,
    nav: [(Id, Page); 3],
    pub search: Id,
    pub side: Id,
    side_ids: Vec<String>,
    pub main: Id,
    status: Id,
    actions: Vec<(Id, Action)>,
    /// Progress bars and their words on the page, by game id, updated in place.
    progress: Vec<(String, Id, Id)>,
    backup_list: Option<Id>,
    fav: Option<Id>,
    cols: usize,
    capsules: BTreeMap<String, Vec<u32>>,
    banners: BTreeMap<String, Vec<u32>>,
    fonts: Fonts,
    asking_repo: Option<DialogId>,
    asking_prune: Option<(DialogId, String)>,
    asking_restore: Option<(DialogId, String, String)>,
    /// Shown in the status bar until the next change.
    pub note: String,
}

fn cmd(ui: &mut Ui, id: &str, label: &str, keys: Option<&str>, icon: Option<&str>) {
    let mut c = Command::new(id, label);
    if let Some(k) = keys { c = c.shortcut(k); }
    if let Some(i) = icon { c = c.icon(i); }
    ui.commands.add(c);
}

const GAME_COMMANDS: [&str; 7] = ["sexport.play", "sexport.update", "sexport.backup", "sexport.favourite", "sexport.cover", "sexport.folder", "sexport.prune"];

impl Sexport {
    pub fn build(ui: &mut Ui, library: Library) -> Sexport {
        cmd(ui, "sexport.add", "Add a Game from GitHub…", Some("Ctrl+N"), Some("add"));
        cmd(ui, "sexport.import", "Import Save Backup…", None, Some("open"));
        cmd(ui, "sexport.quit", "Quit", Some("Ctrl+Q"), None);
        cmd(ui, "sexport.library", "Library", Some("Ctrl+1"), None);
        cmd(ui, "sexport.catalog", "Catalog", Some("Ctrl+2"), None);
        cmd(ui, "sexport.downloads", "Downloads", Some("Ctrl+3"), None);
        cmd(ui, "sexport.find", "Find a Game", Some("Ctrl+F"), Some("search"));
        cmd(ui, "sexport.bigpicture", "Big Picture Mode (coming)", None, None);
        cmd(ui, "sexport.play", "Play", Some("Ctrl+Enter"), None);
        cmd(ui, "sexport.update", "Check for Update", Some("F5"), Some("refresh"));
        cmd(ui, "sexport.backup", "Back Up Saves", Some("Ctrl+B"), Some("save"));
        ui.commands.add(Command::new("sexport.favourite", "Favourite").shortcut("Ctrl+D").checked(false));
        cmd(ui, "sexport.cover", "Choose Cover Picture…", None, None);
        cmd(ui, "sexport.folder", "Show Files in Loom", None, Some("folder"));
        cmd(ui, "sexport.prune", "Prune…", Some("Delete"), Some("trash"));
        cmd(ui, "sexport.about", "About Sexport", None, Some("info"));
        ui.commands.set_enabled("sexport.bigpicture", false);
        let root = ui.root();
        ui.set_layout(root, Layout::column());
        ui.menubar(root, vec![
            Menu::new("File").command("sexport.add").command("sexport.import").separator().command("sexport.quit"),
            Menu::new("View").command("sexport.library").command("sexport.catalog").command("sexport.downloads").separator().command("sexport.find").command("sexport.bigpicture").separator().command("weft.palette"),
            Menu::new("Game").command("sexport.play").command("sexport.update").command("sexport.backup").command("sexport.favourite").separator().command("sexport.cover").command("sexport.folder").separator().command("sexport.prune"),
            Menu::new("Help").command("sexport.about"),
        ]);
        // The top bar: name, the three places, search.
        let top = ui.panel(root, Fill::Surface, Layout::row().gap(6.0).padding_xy(14.0, 8.0).fill_width());
        let brand = ui.text(top, "SEXPORT", TextStyle::Heading);
        ui.set_layout(brand, Layout::default().width(110.0));
        let mut nav = Vec::new();
        for (label, page) in [("Library", Page::Library), ("Catalog", Page::Catalog), ("Downloads", Page::Downloads)] {
            let b = ui.button(top, label);
            ui.set_button_style(b, ButtonStyle::Flat);
            nav.push((b, page));
        }
        let gap = ui.group(top, Layout::row().grow(1.0));
        let _ = gap;
        let search = ui.field(top, "", "Search games");
        ui.set_layout(search, Layout::default().width(230.0));
        ui.set_label(search, "Search games");
        // Games on the left, the page on the right.
        let split = ui.split(root, false, 0.22);
        ui.set_layout(split, Layout::row().fill());
        let left = ui.panel(split, Fill::Surface, Layout::column().gap(4.0).padding(8.0).fill());
        let caption = ui.text(left, "GAMES", TextStyle::Caption);
        ui.set_label(caption, "Your games");
        let side = ui.list(left, &[]);
        ui.set_layout(side, Layout::default().fill());
        ui.set_label(side, "Your games");
        // The split sizes its panes; the page scrolls inside the right one.
        let pane = ui.group(split, Layout::column().fill());
        let main = ui.scroll(pane);
        ui.set_layout(main, Layout::column().fill());
        let status = ui.text(root, "", TextStyle::Caption);
        ui.set_layout(status, Layout::default().fill_width().padding_xy(14.0, 4.0));
        ui.set_label(status, "Status");
        let nav: [(Id, Page); 3] = [nav[0].clone(), nav[1].clone(), nav[2].clone()];
        let mut s = Sexport { library, queue: Queue::default(), page: Page::Library, backups: Vec::new(), nav, search, side, side_ids: Vec::new(), main, status,
            actions: Vec::new(), progress: Vec::new(), backup_list: None, fav: None, cols: 0, capsules: BTreeMap::new(), banners: BTreeMap::new(), fonts: Fonts::new(),
            asking_repo: None, asking_prune: None, asking_restore: None, note: String::new() };
        s.cols = s.columns(ui);
        s.refresh(ui);
        s
    }

    /// The left pane's share of the window.
    fn ratio(&self, ui: &Ui) -> f32 {
        ui.parent(self.main).and_then(|p| ui.parent(p)).map_or(0.22, |s| ui.split_ratio(s)).clamp(0.05, 0.95)
    }

    /// How many cards fit across the page.
    fn columns(&self, ui: &Ui) -> usize {
        let (w, _) = ui.logical_size();
        let room = w * (1.0 - self.ratio(ui)) - 40.0;
        ((room + GAP) / (CARD_W + GAP)).max(1.0) as usize
    }

    /// The games on the left, in library order.
    fn fill_side(&mut self, ui: &mut Ui) {
        let rows: Vec<Vec<String>> = self.library.sorted().iter().map(|g| {
            let mark = if self.queue.busy(&g.id) { "↓ " } else if g.favourite { "★ " } else { "" };
            vec![alloc::format!("{mark}{}", g.title)]
        }).collect();
        self.side_ids = self.library.sorted().iter().map(|g| g.id.clone()).collect();
        ui.set_rows(self.side, Rows(rows));
        let at = match &self.page { Page::Game(id) => self.side_ids.iter().position(|s| s == id), _ => None };
        ui.select_row(self.side, at);
    }

    /// Builds the page again (after a change to the library, the page or the search).
    pub fn refresh(&mut self, ui: &mut Ui) {
        self.fill_side(ui);
        for (b, p) in &self.nav {
            let here = match (&self.page, p) { (Page::Game(_), Page::Library) => true, (a, b) => a == b };
            ui.set_button_style(*b, if here { ButtonStyle::Primary } else { ButtonStyle::Flat });
        }
        let on_game = matches!(self.page, Page::Game(_));
        for c in GAME_COMMANDS { ui.commands.set_enabled(c, on_game); }
        if let Page::Game(id) = &self.page {
            let g = self.library.get(id);
            ui.commands.set_enabled("sexport.play", g.is_some_and(|g| g.runs == Runs::Here));
            ui.commands.set_enabled("sexport.update", g.is_some_and(|g| !g.is_system()));
            ui.commands.set_enabled("sexport.prune", g.is_some_and(|g| !g.is_system()));
            ui.commands.set_enabled("sexport.backup", g.is_some_and(|g| !g.is_system()));
            ui.commands.set_checked("sexport.favourite", g.is_some_and(|g| g.favourite));
        }
        ui.clear(self.main);
        self.actions.clear();
        self.progress.clear();
        self.backup_list = None;
        self.fav = None;
        let page = self.page.clone();
        match page {
            Page::Library => self.library_page(ui),
            Page::Catalog => self.catalog_page(ui),
            Page::Downloads => self.downloads_page(ui),
            Page::Game(id) => self.game_page(ui, &id),
        }
        self.status_line(ui);
    }

    fn query(&self, ui: &Ui) -> String { ui.text_of(self.search).trim().to_lowercase() }
    fn matches(q: &str, title: &str, system: &str) -> bool { q.is_empty() || title.to_lowercase().contains(q) || system.to_lowercase().contains(q) }

    fn body(&self, ui: &mut Ui) -> Id { ui.group(self.main, Layout::column().gap(14.0).padding(20.0).fill_width().shrink(0.0)) }

    fn heading(ui: &mut Ui, parent: Id, title: &str, sub: &str) {
        let h = ui.group(parent, Layout::column().gap(2.0).fill_width());
        ui.text(h, title, TextStyle::Title);
        if !sub.is_empty() { ui.text(h, sub, TextStyle::Caption); }
    }

    fn button(&mut self, ui: &mut Ui, parent: Id, text: &str, style: ButtonStyle, a: Action) -> Id {
        let b = ui.button(parent, text);
        ui.set_button_style(b, style);
        self.actions.push((b, a));
        b
    }

    fn capsule(&mut self, info: &Info) -> Vec<u32> {
        if let Some(c) = self.capsules.get(&info.id) { return c.clone(); }
        let art = Art { title: &info.title, system: &info.system, colours: info.colours, seed: cover::seed_of(&info.id) };
        let c = cover::capsule(&mut self.fonts, &art);
        self.capsules.insert(info.id.clone(), c.clone());
        c
    }
    fn banner(&mut self, info: &Info) -> Vec<u32> {
        if let Some(c) = self.banners.get(&info.id) { return c.clone(); }
        let art = Art { title: &info.title, system: &info.system, colours: info.colours, seed: cover::seed_of(&info.id) };
        let c = cover::banner(&mut self.fonts, &art);
        self.banners.insert(info.id.clone(), c.clone());
        c
    }

    /// The person's own picture as a game's cover (already decoded).
    pub fn set_cover(&mut self, ui: &mut Ui, id: &str, w: usize, h: usize, pixels: &[u32]) {
        self.capsules.insert(id.into(), cover::fill(w, h, pixels, cover::CAPSULE.0, cover::CAPSULE.1));
        self.banners.insert(id.into(), cover::fill(w, h, pixels, cover::BANNER.0, cover::BANNER.1));
        self.refresh(ui);
    }

    /// The words under a library card.
    fn state_words(&self, g: &Game) -> String {
        if let Some(j) = self.queue.for_game(&g.id).filter(|j| !j.is_finished()) { return j.words(); }
        match g.runs {
            Runs::Here if g.last_played_ms > 0 => alloc::format!("Played {}", library::play_time(g.played_ms)),
            Runs::Here => "Ready to play".into(),
            Runs::Crossdress => "Waits for Crossdress".into(),
        }
    }

    fn card(&mut self, ui: &mut Ui, grid: Id, info: &Info, caption: &str) -> Id {
        let card = ui.card(grid, Layout::column().gap(6.0).padding(8.0).width(CARD_W));
        let px = self.capsule(info);
        let img = ui.image(card, cover::CAPSULE.0, cover::CAPSULE.1, px);
        ui.set_layout(img, Layout::default().width(CAPSULE_W).height(CAPSULE_H));
        ui.set_label(img, &alloc::format!("{} cover", info.title));
        let t = self.button(ui, card, &short(&info.title, 20), ButtonStyle::Flat, Action::Open(info.id.clone()));
        ui.set_tooltip(t, &info.title);
        ui.set_label(t, &alloc::format!("Open {}", info.title));
        ui.set_layout(t, Layout::default().fill_width());
        let c = ui.text(card, caption, TextStyle::Caption);
        ui.set_layout(c, Layout::default().fill_width());
        card
    }

    fn grid(&self, ui: &mut Ui, parent: Id) -> Id { ui.group(parent, Layout::grid(self.cols as u16).gap(GAP).fill_width()) }

    fn library_page(&mut self, ui: &mut Ui) {
        let body = self.body(ui);
        let q = self.query(ui);
        let games: Vec<Game> = self.library.sorted().into_iter().filter(|g| Self::matches(&q, &g.title, &g.system)).cloned().collect();
        let total = self.library.games.len();
        Self::heading(ui, body, "Library", &match (total, q.is_empty()) {
            (1, true) => "1 game".into(), (n, true) => alloc::format!("{n} games"), (_, false) => alloc::format!("{} of {total} games match", games.len()),
        });
        // The last game played, large, first: as Steam's "Continue playing".
        if q.is_empty() {
            if let Some(g) = games.iter().filter(|g| g.last_played_ms > 0 && g.runs == Runs::Here).max_by_key(|g| g.last_played_ms).cloned() {
                let row = ui.card(body, Layout::row().gap(14.0).padding(12.0).fill_width());
                let info = Info::of_game(&g);
                let px = self.capsule(&info);
                let img = ui.image(row, cover::CAPSULE.0, cover::CAPSULE.1, px);
                ui.set_layout(img, Layout::default().width(80.0).height(120.0));
                let col = ui.group(row, Layout::column().gap(4.0).grow(1.0));
                ui.text(col, "CONTINUE PLAYING", TextStyle::Caption);
                ui.text(col, &g.title, TextStyle::Heading);
                ui.text(col, &alloc::format!("Last played {} · {}", library::stamp(g.last_played_ms), library::play_time(g.played_ms)), TextStyle::Caption);
                self.button(ui, row, "Play", ButtonStyle::Primary, Action::Play(g.id.clone()));
            }
        }
        if games.is_empty() {
            let empty = ui.card(body, Layout::column().gap(8.0).padding(16.0).fill_width());
            ui.text(empty, if total == 0 { "No games yet" } else { "No game matches your search" }, TextStyle::Heading);
            ui.paragraph(empty, "The Catalog lists native PC ports of console games. Graft one and it lands here, ready for its first start.");
            self.button(ui, empty, "Open the Catalog", ButtonStyle::Primary, Action::Nav(Page::Catalog));
            return;
        }
        let grid = self.grid(ui, body);
        for g in &games {
            let info = Info::of_game(g);
            let words = self.state_words(g);
            let card = self.card(ui, grid, &info, &words);
            if g.runs == Runs::Here { self.button(ui, card, "Play", ButtonStyle::Primary, Action::Play(g.id.clone())); }
            if let Some(j) = self.queue.for_game(&g.id).filter(|j| !j.is_finished()) {
                let bar = ui.progress(card, j.fraction());
                ui.set_layout(bar, Layout::default().fill_width());
                let words = ui.children(card).get(2).copied().unwrap_or(card);
                self.progress.push((g.id.clone(), bar, words));
            }
        }
    }

    fn catalog_page(&mut self, ui: &mut Ui) {
        let body = self.body(ui);
        Self::heading(ui, body, "Catalog", "Native PC ports of console games, from their developers' GitHub releases");
        let intro = ui.card(body, Layout::column().gap(6.0).padding(12.0).fill_width());
        ui.paragraph(intro, "Each port is a fan-made program rebuilt from the original game, by static recompilation or from a decompilation. None of them includes the game: each asks for your own copy of the original's files the first time it starts. Sexport downloads only the port's program, checks its SHA-256, and keeps your saves backed up.");
        let row = ui.row(intro);
        self.button(ui, row, "Add a Game from GitHub…", ButtonStyle::Normal, Action::Add);
        let q = self.query(ui);
        let ports: Vec<&'static Port> = catalog::PORTS.iter().filter(|p| Self::matches(&q, p.title, p.system)).collect();
        if ports.is_empty() { ui.text(body, "No port matches your search.", TextStyle::Body); return; }
        let grid = self.grid(ui, body);
        for p in ports {
            let info = Info::of_port(p);
            let card = self.card(ui, grid, &info, &alloc::format!("{} · {}", p.system, if p.method == Method::Recompiled { "Recompiled" } else { "Decompiled" }));
            let id: String = p.id.into();
            if let Some(j) = self.queue.for_game(&id).filter(|j| !j.is_finished()) {
                let bar = ui.progress(card, j.fraction());
                ui.set_layout(bar, Layout::default().fill_width());
                let words = ui.text(card, &j.words(), TextStyle::Caption);
                self.progress.push((id, bar, words));
            } else if self.library.get(p.id).is_some() {
                let b = self.button(ui, card, "In Library", ButtonStyle::Normal, Action::Open(id));
                ui.set_tooltip(b, "Open its page");
            } else {
                self.button(ui, card, "Graft", ButtonStyle::Primary, Action::Graft(id));
            }
        }
        // The games that came with SexOS are in the library already.
    }

    fn downloads_page(&mut self, ui: &mut Ui) {
        let body = self.body(ui);
        let active = self.queue.jobs.iter().filter(|j| !j.is_finished()).count();
        Self::heading(ui, body, "Downloads", &match active { 0 => "Nothing downloading".into(), 1 => "1 download".into(), n => alloc::format!("{n} downloads") });
        if self.queue.jobs.is_empty() {
            ui.paragraph(body, "Grafts and updates show here while they download, are checked and unpack.");
            return;
        }
        let jobs: Vec<Job> = self.queue.jobs.clone();
        for j in &jobs {
            let row = ui.card(body, Layout::row().gap(12.0).padding(12.0).fill_width());
            let info = match self.library.get(&j.id) { Some(g) => Info::of_game(g), None => catalog::find(&j.id).map(Info::of_port).unwrap_or(Info { id: j.id.clone(), title: j.title.clone(), system: "PC port".into(), method: None, needs: String::new(), about: String::new(), repo: j.repo.clone(), colours: (0x2A1B5E, 0x08080C, 0xF2B035) }) };
            let px = self.capsule(&info);
            let img = ui.image(row, cover::CAPSULE.0, cover::CAPSULE.1, px);
            ui.set_layout(img, Layout::default().width(48.0).height(72.0));
            let col = ui.group(row, Layout::column().gap(4.0).grow(1.0));
            ui.text(col, &j.title, TextStyle::Heading);
            let file = if j.asset_name().is_empty() { j.repo.clone() } else { alloc::format!("{} · {}", j.version(), j.asset_name()) };
            ui.text(col, &file, TextStyle::Caption);
            let bar = ui.progress(col, j.fraction());
            ui.set_layout(bar, Layout::default().fill_width());
            let words = ui.text(col, &j.words(), TextStyle::Caption);
            if j.is_finished() { ui.set_visible(bar, false); }
            self.progress.push((j.id.clone(), bar, words));
            match &j.step {
                Step::Done if self.library.get(&j.id).is_some() => { self.button(ui, row, "Open", ButtonStyle::Normal, Action::Open(j.id.clone())); }
                Step::Failed(_) | Step::Cancelled => { self.button(ui, row, "Try Again", ButtonStyle::Normal, Action::Retry(j.id.clone())); }
                s if !matches!(s, Step::Done) => { self.button(ui, row, "Cancel", ButtonStyle::Danger, Action::Cancel(j.id.clone())); }
                _ => {}
            }
        }
    }

    fn game_page(&mut self, ui: &mut Ui, id: &str) {
        let game = self.library.get(id).cloned();
        let Some(info) = game.as_ref().map(Info::of_game).or_else(|| catalog::find(id).map(Info::of_port)) else {
            self.page = Page::Library;
            return self.library_page(ui);
        };
        let body = self.body(ui);
        // The banner, as wide as the page.
        let (w, _) = ui.logical_size();
        let wide = (w * (1.0 - self.ratio(ui)) - 54.0).max(240.0);
        let px = self.banner(&info);
        let img = ui.image(body, cover::BANNER.0, cover::BANNER.1, px);
        ui.set_layout(img, Layout::default().width(wide).height(wide * cover::BANNER.1 as f32 / cover::BANNER.0 as f32));
        ui.set_label(img, &alloc::format!("{} banner", info.title));
        // The action bar: Play (or Graft, or the download), then the facts.
        let bar = ui.card(body, Layout::row().gap(18.0).padding(14.0).fill_width());
        let busy = self.queue.for_game(id).filter(|j| !j.is_finished()).cloned();
        match (&game, &busy) {
            (_, Some(j)) => {
                let col = ui.group(bar, Layout::column().gap(4.0).width(260.0));
                let p = ui.progress(col, j.fraction());
                ui.set_layout(p, Layout::default().fill_width());
                let words = ui.text(col, &j.words(), TextStyle::Caption);
                self.progress.push((id.into(), p, words));
                self.button(ui, bar, "Cancel", ButtonStyle::Danger, Action::Cancel(id.into()));
            }
            (Some(g), None) if g.runs == Runs::Here => { let b = self.button(ui, bar, "▶  Play", ButtonStyle::Primary, Action::Play(id.into())); ui.set_layout(b, Layout::default().width(150.0).height(40.0)); ui.focus(Some(b)); }
            (Some(_), None) => {
                let b = self.button(ui, bar, "Needs Crossdress", ButtonStyle::Normal, Action::Play(id.into()));
                ui.set_tooltip(b, "This is a Linux build. It plays once Crossdress carries games (Vulkan graphics first).");
            }
            (None, None) => { let b = self.button(ui, bar, "Graft", ButtonStyle::Primary, Action::Graft(id.into())); ui.set_layout(b, Layout::default().width(150.0).height(40.0)); }
        }
        let facts: Vec<(&str, String)> = match &game {
            Some(g) => vec![
                ("LAST PLAYED", if g.last_played_ms > 0 { library::stamp(g.last_played_ms) } else { "Never".into() }),
                ("PLAY TIME", if g.played_ms > 0 { library::play_time(g.played_ms) } else { "None yet".into() }),
                ("VERSION", g.version.clone()),
                ("SIZE", if g.size > 0 { library::size(g.size) } else { "—".into() }),
            ],
            None => vec![("SYSTEM", info.system.clone()), ("KIND", info.method.map_or("PC port", Method::words).into())],
        };
        for (k, v) in facts {
            let f = ui.group(bar, Layout::column().gap(2.0));
            ui.text(f, k, TextStyle::Caption);
            ui.text(f, &v, TextStyle::Body);
        }
        // The game's tools, in a row under the bar.
        if let Some(g) = &game {
            let tools = ui.group(body, Layout::row().gap(8.0).fill_width());
            let fav = ui.switch(tools, "Favourite", g.favourite);
            self.fav = Some(fav);
            if !g.is_system() {
                self.button(ui, tools, "Check for Update", ButtonStyle::Flat, Action::Update(id.into()));
                self.button(ui, tools, "Show Files in Loom", ButtonStyle::Flat, Action::Folder(id.into()));
            }
            self.button(ui, tools, "Choose Cover Picture…", ButtonStyle::Flat, Action::Cover(id.into()));
            if !g.is_system() { self.button(ui, tools, "Prune…", ButtonStyle::Flat, Action::Prune(id.into())); }
        }
        // About, what it needs, where it came from.
        let left = ui.card(body, Layout::column().gap(8.0).padding(14.0).fill_width());
        ui.text(left, "About", TextStyle::Heading);
        ui.paragraph(left, &info.about);
        ui.text(left, "What you need", TextStyle::Heading);
        ui.paragraph(left, &info.needs);
        if let Some(notes) = game.as_ref().and_then(|_| self.queue.for_game(id)).and_then(|j| j.release.as_ref()).map(|r| r.notes.clone()).filter(|n| !n.is_empty()) {
            ui.text(left, "Release notes", TextStyle::Heading);
            let short: String = notes.chars().take(1200).collect();
            ui.paragraph(left, &short);
        }
        let right = ui.card(body, Layout::column().gap(6.0).padding(14.0).fill_width());
        ui.text(right, "Details", TextStyle::Heading);
        let line = |ui: &mut Ui, k: &str, v: &str| { let r = ui.group(right, Layout::column().gap(1.0).fill_width()); ui.text(r, k, TextStyle::Caption); let t = ui.text(r, v, TextStyle::Body); ui.set_layout(t, Layout::default().fill_width()); };
        line(ui, "System", &info.system);
        line(ui, "Made by", &info.method.map_or("A PC port", Method::words).to_string());
        if !info.repo.is_empty() { line(ui, "Source", &alloc::format!("github.com/{}", info.repo)); }
        if let Some(g) = &game {
            line(ui, "Check", g.checked.words());
            if !g.sha256.is_empty() {
                let r = ui.group(right, Layout::column().gap(1.0).fill_width());
                ui.text(r, "SHA-256", TextStyle::Caption);
                let t = ui.text(r, &g.sha256, TextStyle::Mono);
                ui.set_layout(t, Layout::default().fill_width());
            }
            if !g.asset.is_empty() { line(ui, "File", &g.asset); }
            if g.is_system() { line(ui, "Saves", "Kept by the game in its own folder"); } else { line(ui, "Folder", &g.folder()); }
        }
        // Saves: a game Sexport grafted keeps them in its folder, backed up here. A game
        // that came with SexOS keeps them in its own folder, which only it can open.
        if let Some(g) = game.as_ref().filter(|g| !g.is_system()) {
            let saves = ui.card(body, Layout::column().gap(8.0).padding(14.0).fill_width());
            ui.text(saves, "Saves", TextStyle::Heading);
            ui.text(saves, &alloc::format!("Kept in {}; backed up before every update, restore and prune, and whenever you ask.", g.saves_folder()), TextStyle::Caption);
            if self.backups.is_empty() {
                ui.text(saves, "No backups yet.", TextStyle::Body);
            } else {
                let rows: Vec<Vec<String>> = self.backups.iter().map(|b| vec![b.when(), library::size(b.size)]).collect();
                let list = ui.list_with(saves, Box::new(Rows(rows)), vec![weft::Column::new("Backed up", 220.0), weft::Column::new("Size", 100.0).right()]);
                ui.set_layout(list, Layout::default().fill_width().height((self.backups.len().min(6) as f32 + 1.0) * ui.theme().row_height() + 8.0));
                ui.set_label(list, "Save backups");
                ui.select_row(list, Some(0));
                self.backup_list = Some(list);
            }
            let row = ui.row(saves);
            self.button(ui, row, "Back Up Now", ButtonStyle::Normal, Action::Backup(id.into()));
            if !self.backups.is_empty() {
                self.button(ui, row, "Restore…", ButtonStyle::Normal, Action::Restore);
                self.button(ui, row, "Export…", ButtonStyle::Flat, Action::Export);
            }
            self.button(ui, row, "Import…", ButtonStyle::Flat, Action::Import(id.into()));
        }
    }

    fn status_line(&self, ui: &mut Ui) {
        let text = match self.queue.active() {
            Some(j) => alloc::format!("Downloading {}: {}", j.title, j.words()),
            None if !self.note.is_empty() => self.note.clone(),
            None => alloc::format!("{} games", self.library.games.len()),
        };
        ui.set_text(self.status, &text);
    }

    /// The downloads moved on: progress bars and words change in place; a finished
    /// step builds the page again.
    pub fn jobs_changed(&mut self, ui: &mut Ui, rebuild: bool) {
        if rebuild { return self.refresh(ui); }
        for (id, bar, words) in &self.progress {
            if let Some(j) = self.queue.for_game(id) {
                if let Some(f) = j.fraction() { ui.set_value(*bar, f); }
                ui.set_text(*words, &j.words());
            }
        }
        self.status_line(ui);
    }

    pub fn set_backups(&mut self, ui: &mut Ui, list: Vec<Backup>) {
        if list != self.backups { self.backups = list; if matches!(self.page, Page::Game(_)) { self.refresh(ui); } }
    }

    /// The window changed size: the grid may fit another column.
    pub fn resized(&mut self, ui: &mut Ui) {
        let c = self.columns(ui);
        if c != self.cols { self.cols = c; self.refresh(ui); }
    }

    pub fn open(&mut self, ui: &mut Ui, page: Page) -> Vec<Do> {
        if page != self.page {
            // A new page starts at its top: a fresh scroll view in the split's place.
            if let Some(pane) = ui.parent(self.main) {
                ui.remove(self.main);
                self.main = ui.scroll(pane);
                ui.set_layout(self.main, Layout::column().fill());
            }
        }
        self.page = page;
        self.backups.clear();
        self.note.clear();
        self.refresh(ui);
        match &self.page { Page::Game(id) if self.library.get(id).is_some_and(|g| !g.is_system()) => vec![Do::Opened(id.clone())], _ => Vec::new() }
    }

    fn game_id(&self) -> Option<String> { match &self.page { Page::Game(id) => Some(id.clone()), _ => None } }

    fn selected_backup(&self, ui: &Ui) -> Option<String> {
        let row = self.backup_list.and_then(|l| ui.selected_row(l))?;
        self.backups.get(row).map(|b| b.name.clone())
    }

    fn graft(&mut self, id: &str) -> Vec<Do> {
        if let Some(p) = catalog::PORTS.iter().find(|p| p.id == id) { return vec![Do::Graft { id: p.id.into(), title: p.title.into(), repo: p.repo.into() }]; }
        if let Some(j) = self.queue.for_game(id) { return vec![Do::Graft { id: j.id.clone(), title: j.title.clone(), repo: j.repo.clone() }]; }
        if let Some(g) = self.library.get(id).filter(|g| !g.repo.is_empty()) { return vec![Do::Graft { id: g.id.clone(), title: g.title.clone(), repo: g.repo.clone() }]; }
        Vec::new()
    }

    fn act(&mut self, ui: &mut Ui, a: Action) -> Vec<Do> {
        match a {
            Action::Nav(p) => self.open(ui, p),
            Action::Open(id) => self.open(ui, Page::Game(id)),
            Action::Play(id) => match self.library.get(&id) {
                Some(g) if g.runs == Runs::Here => vec![Do::Play(id)],
                Some(_) => { ui.message("Not yet", "This game's download is a Linux build. It will play once Crossdress, SexOS's Linux layer, carries games: that needs Vulkan graphics first, which is being built now. Its files and saves are ready.", &["OK"], 0, 0); Vec::new() }
                None => Vec::new(),
            },
            Action::Graft(id) | Action::Retry(id) => self.graft(&id),
            Action::Update(id) => vec![Do::Update(id)],
            Action::Cancel(id) => vec![Do::Cancel(id)],
            Action::Prune(id) => {
                let title = self.library.get(&id).map_or(id.clone(), |g| g.title.clone());
                let d = ui.message(&alloc::format!("Prune {title}?"), "Its files are removed. Its saves are backed up first and stay in Sexport's backups, so grafting it again brings them back.", &["Prune", "Cancel"], 1, 1);
                self.asking_prune = Some((d, id));
                Vec::new()
            }
            Action::Backup(id) => vec![Do::Backup(id)],
            Action::Restore => {
                let (Some(id), Some(b)) = (self.game_id(), self.selected_backup(ui)) else { return Vec::new() };
                let when = self.backups.iter().find(|x| x.name == b).map(|x| x.when()).unwrap_or_default();
                let d = ui.message("Restore these saves?", &alloc::format!("The saves from {when} replace the ones there now. Those are backed up first."), &["Restore", "Cancel"], 1, 1);
                self.asking_restore = Some((d, id, b));
                Vec::new()
            }
            Action::Export => match (self.game_id(), self.selected_backup(ui)) { (Some(id), Some(backup)) => vec![Do::Export { id, backup }], _ => Vec::new() },
            Action::Import(id) => vec![Do::Import(id)],
            Action::Cover(id) => vec![Do::Cover(id)],
            Action::Folder(id) => vec![Do::Folder(id)],
            Action::Add => { self.asking_repo = Some(ui.prompt("Add a Game from GitHub", "The project's GitHub address or owner/name, for example Zelda64Recomp/Zelda64Recomp:", "")); Vec::new() }
        }
    }

    fn command(&mut self, ui: &mut Ui, c: &str) -> Vec<Do> {
        let id = self.game_id();
        match (c, id) {
            ("sexport.library", _) => self.open(ui, Page::Library),
            ("sexport.catalog", _) => self.open(ui, Page::Catalog),
            ("sexport.downloads", _) => self.open(ui, Page::Downloads),
            ("sexport.find", _) => { ui.focus(Some(self.search)); Vec::new() }
            ("sexport.add", _) => self.act(ui, Action::Add),
            ("sexport.quit", _) => vec![Do::Quit],
            ("sexport.about", _) => { ui.message("About Sexport", "Sexport is the SexOS game launcher: your games in one library, native PC ports of console games from their developers' GitHub releases, every download checked by SHA-256, and your saves backed up.\n\nNo game data is ever downloaded: ports ask for your own copy of the original game.", &["OK"], 0, 0); Vec::new() }
            ("sexport.import", Some(id)) => vec![Do::Import(id)],
            ("sexport.import", None) => { self.note = "Open a game's page to import a save backup for it".into(); self.status_line(ui); Vec::new() }
            ("sexport.play", Some(id)) => self.act(ui, Action::Play(id)),
            ("sexport.update", Some(id)) => self.act(ui, Action::Update(id)),
            ("sexport.backup", Some(id)) => vec![Do::Backup(id)],
            ("sexport.favourite", Some(id)) => self.toggle_favourite(ui, &id),
            ("sexport.cover", Some(id)) => vec![Do::Cover(id)],
            ("sexport.folder", Some(id)) => vec![Do::Folder(id)],
            ("sexport.prune", Some(id)) if self.library.get(&id).is_some_and(|g| !g.is_system()) => self.act(ui, Action::Prune(id)),
            _ => Vec::new(),
        }
    }

    fn toggle_favourite(&mut self, ui: &mut Ui, id: &str) -> Vec<Do> {
        let Some(g) = self.library.get_mut(id) else { return Vec::new() };
        g.favourite = !g.favourite;
        self.refresh(ui);
        vec![Do::SaveLibrary]
    }

    /// Acts on what the person did; returns what the program must do.
    pub fn on(&mut self, ui: &mut Ui, r: &Response) -> Vec<Do> {
        match r {
            Response::Clicked(id) => {
                if let Some((_, page)) = self.nav.iter().find(|(b, _)| b == id) { let p = page.clone(); return self.open(ui, p); }
                match self.actions.iter().find(|(b, _)| b == id).map(|(_, a)| a.clone()) { Some(a) => self.act(ui, a), None => Vec::new() }
            }
            Response::Toggled(id, on) if Some(*id) == self.fav => {
                let Some(gid) = self.game_id() else { return Vec::new() };
                if let Some(g) = self.library.get_mut(&gid) { g.favourite = *on; }
                ui.commands.set_checked("sexport.favourite", *on);
                self.fill_side(ui);
                vec![Do::SaveLibrary]
            }
            Response::Changed(id) if *id == self.search => {
                if matches!(self.page, Page::Game(_) | Page::Downloads) { self.page = Page::Library; }
                self.refresh(ui);
                ui.focus(Some(self.search));
                Vec::new()
            }
            Response::Selected(id) if *id == self.side => {
                let Some(gid) = ui.selected_row(self.side).and_then(|r| self.side_ids.get(r)).cloned() else { return Vec::new() };
                if self.page == Page::Game(gid.clone()) { return Vec::new(); }
                let out = self.open(ui, Page::Game(gid));
                ui.focus(Some(self.side));
                out
            }
            Response::Activated(id, _) if *id == self.side => match self.game_id() { Some(g) => self.act(ui, Action::Play(g)), None => Vec::new() },
            Response::Command(c) => self.command(ui, c),
            Response::Dialog(d, v) => {
                if self.asking_repo == Some(*d) {
                    self.asking_repo = None;
                    let DialogValue::Text(t) = v else { return Vec::new() };
                    let Some(repo) = crate::release::repo_of(t) else {
                        ui.message("That isn't a GitHub project", "Give its address (https://github.com/owner/name) or owner/name.", &["OK"], 0, 0);
                        return Vec::new();
                    };
                    if let Some(p) = catalog::PORTS.iter().find(|p| p.repo.eq_ignore_ascii_case(&repo)) { return self.graft(p.id); }
                    if let Some(g) = self.library.games.iter().find(|g| g.repo.eq_ignore_ascii_case(&repo)) { let id = g.id.clone(); return self.open(ui, Page::Game(id)); }
                    let id = id_for_repo(&repo, |c| self.library.get(c).is_some() || catalog::find(c).is_some() || self.queue.for_game(c).is_some());
                    let title = repo.rsplit('/').next().unwrap_or(&repo).to_string();
                    return vec![Do::Graft { id, title, repo }];
                }
                if let Some((dd, id)) = self.asking_prune.take() {
                    if dd == *d { return if *v == DialogValue::Button(0) { vec![Do::Prune(id)] } else { Vec::new() }; }
                    self.asking_prune = Some((dd, id));
                }
                if let Some((dd, id, b)) = self.asking_restore.take() {
                    if dd == *d { return if *v == DialogValue::Button(0) { vec![Do::Restore { id, backup: b }] } else { Vec::new() }; }
                    self.asking_restore = Some((dd, id, b));
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// A note for the status bar (and a toast).
    pub fn say(&mut self, ui: &mut Ui, text: &str) {
        self.note = text.into();
        ui.toast(text, None, 3000);
        self.status_line(ui);
    }

    /// The question Sexport waits on an answer to, if any (gates and tests answer it).
    pub fn asking(&self) -> Option<DialogId> {
        self.asking_repo.or(self.asking_prune.as_ref().map(|a| a.0)).or(self.asking_restore.as_ref().map(|a| a.0))
    }
    /// The text of the status bar, for gates.
    pub fn status_text<'a>(&self, ui: &'a Ui) -> &'a str { ui.text_of(self.status) }
    /// The buttons on the page and what they do, for gates: (id, label).
    pub fn buttons(&self, ui: &Ui) -> Vec<(Id, String)> { self.actions.iter().map(|(b, _)| (*b, ui.text_of(*b).to_string())).collect() }
    /// The nav button for `page`.
    pub fn nav_button(&self, page: &Page) -> Option<Id> { self.nav.iter().find(|(_, p)| p == page).map(|(b, _)| *b) }
    pub fn games_in_side(&self) -> &[String] { &self.side_ids }
}
