// SPDX-License-Identifier: GPL-3.0-only
//! Sexport on a SexOS window. `run +net sexport` (the Super panel starts it with the
//! network).
//!
//! This file moves the bytes: Files for the library, downloads, games and backups
//! (all inside `/data/sexport`), the network for GitHub, Loom's Open and Save boxes,
//! and Shell for starting games. The window and every decision live in the library
//! (`sexport::app`), which the host tests drive.
//!
//! Serial record: `[sexport.ready] target= task= games=`, `[sexport.page] page=`,
//! `[sexport.graft] id= step= words=`, `[sexport.play] id= ok=`, `[sexport.played]
//! id= ms=`, `[sexport.backup] id= files=`, `[sexport.restore] id= files=`,
//! `[sexport.closed]`.
#![cfg_attr(feature = "sexos", no_std)]
#![cfg_attr(feature = "sexos", no_main)]

#[cfg(feature = "sexos")]
mod program {
    extern crate alloc;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;

    use sex_app::files::{self, direct, Pick};
    use sex_app::{launch, net};
    use sexport::disk::{self, Disk, Item};
    use sexport::job::{Job, Step, Want, API_MAX};
    use sexport::library::{self, Game, Library, Runs};
    use sexport::release::Build;
    use sexport::{saves, unpack, verify, Do, Page, Sexport};
    use weft::sexos::App;
    use weft::{Response, Strings, Theme};

    #[panic_handler]
    fn panic(info: &core::panic::PanicInfo) -> ! {
        sex_pdx::serial_record!("[sexport.fatal] {}", info);
        sex_pdx::task_finish(1);
    }

    fn words(e: files::Error) -> String { String::from_utf8_lossy(files::message(e)).into_owned() }

    /// The path Files reads as `path`. Files takes a plain path as one inside the
    /// program's own folder (`/data/sexport`), so `/data/sexport/games/x` goes as
    /// `/games/x`, and the folders above it (`/data`, made by `mkdirs`) as that folder
    /// itself. Anything else goes as a grant (`@/…`), which Files refuses unless the
    /// person gave it.
    fn at(path: &str) -> Vec<u8> {
        let root = library::ROOT;
        if let Some(rest) = path.strip_prefix(root) {
            if rest.is_empty() { return b"/".to_vec(); }
            if rest.starts_with('/') { return rest.as_bytes().to_vec(); }
        }
        if root.starts_with(path) && root.as_bytes().get(path.len()) == Some(&b'/') { return b"/".to_vec(); }
        granted(path)
    }

    /// `path` spelled whole, as Files' program launcher takes it: a program's own folder
    /// under `/data`, written `@/data/NAME/…`, is always its own.
    fn granted(path: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(path.len() + 1);
        out.push(b'@');
        out.extend_from_slice(path.as_bytes());
        out
    }

    /// Sexport's own folder, through Files.
    struct Files;
    impl Disk for Files {
        fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize, String> { direct::read_at(&at(path), offset, out).map_err(words) }
        fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<(), String> {
            let path = at(path);
            let mut done = 0;
            while done < data.len() {
                let n = direct::write_at(&path, offset + done as u64, &data[done..]).map_err(words)?;
                if n == 0 { return Err("The disk is full".into()); }
                done += n;
            }
            Ok(())
        }
        fn create(&mut self, path: &str) -> Result<(), String> {
            match direct::create(&at(path)) { Ok(()) => Ok(()), Err(sex_pdx::fs::EXISTS) => direct::truncate(&at(path), 0).map_err(words), Err(e) => Err(words(e)) }
        }
        fn mkdir(&mut self, path: &str) -> Result<(), String> {
            match direct::mkdir(&at(path)) { Ok(()) | Err(sex_pdx::fs::EXISTS) => Ok(()), Err(e) => Err(words(e)) }
        }
        fn remove(&mut self, path: &str) -> Result<(), String> { direct::remove(&at(path)).map_err(words) }
        fn rename(&mut self, from: &str, to: &str) -> Result<(), String> { direct::rename(&at(from), &at(to)).map_err(words) }
        fn list(&mut self, dir: &str) -> Result<Vec<Item>, String> {
            Ok(direct::list(&at(dir)).map_err(words)?.into_iter().map(|e| Item { name: String::from_utf8_lossy(&e.name).into_owned(), dir: e.dir, size: e.size }).collect())
        }
        fn size(&mut self, path: &str) -> Option<u64> { direct::stat(&at(path)).ok().map(|s| if s.dir { 0 } else { s.size }) }
    }

    /// The network side of the job being worked on.
    enum Net {
        Idle,
        Fetch(net::Exchange),
        Download { ex: net::Exchange, part: String, head: bool, whole: bool },
    }

    /// A game that is running: which, its launch cookie, and since when (ms since boot).
    struct Playing { id: String, cookie: u32, since: u64, started: bool }

    struct Program { app: App, s: Sexport, net: Net, playing: Option<Playing>, cookie: u32, last_words: String }

    fn civil() -> u64 { sex_pdx::civil_time_ms().unwrap_or(0) }
    fn part_of(id: &str) -> String { disk::join(library::DOWNLOADS, &alloc::format!("{id}.part")) }

    fn header<'a>(head: &'a sex_fetch::Head, name: &str) -> Option<&'a str> { head.get(name) }

    impl Program {
        fn save_library(&mut self) {
            let text = self.s.library.to_text();
            if let Err(e) = disk::write_all(&mut Files, library::LIBRARY, text.as_bytes()) { sex_pdx::serial_record!("[sexport.save.failed] {}", e); }
        }

        fn job(&mut self) -> Option<&mut Job> { self.s.queue.active_mut() }

        /// Moves the active job on, a few network steps at most, so the window stays
        /// quick. True when its words or step changed.
        fn pump(&mut self) -> bool {
            let before = self.job_state();
            let budget = sex_pdx::get_ticks() + 8;
            loop {
                match core::mem::replace(&mut self.net, Net::Idle) {
                    Net::Idle => {
                        let Some(want) = self.job().map(|j| j.want()) else { break };
                        match want {
                            Want::Fetch(url) => {
                                let headers = [("Accept", "application/vnd.github+json"), ("X-GitHub-Api-Version", "2022-11-28")];
                                let req = sex_fetch::Request { method: "GET", url: &url, headers: &headers, body: &[], trusted_origin: false, referrer: None };
                                match net::Exchange::start(&mut self.app.window, &req, None, API_MAX) {
                                    Ok(ex) => self.net = Net::Fetch(ex),
                                    Err(e) => { self.fail(net::message(e)); break; }
                                }
                            }
                            Want::Download { url, max } => {
                                let part = part_of(&self.job().map(|j| j.id.clone()).unwrap_or_default());
                                let made = disk::mkdirs(&mut Files, library::DOWNLOADS).and_then(|_| Files.create(&part));
                                if let Err(e) = made { self.fail(e.as_bytes()); break; }
                                let req = sex_fetch::Request::get(&url);
                                match net::Exchange::start(&mut self.app.window, &req, None, max as usize + 4096) {
                                    Ok(ex) => self.net = Net::Download { ex, part, head: false, whole: false },
                                    Err(e) => { self.fail(net::message(e)); break; }
                                }
                            }
                            Want::Unpack => { self.unpack(); break; }
                            Want::Nothing => break,
                        }
                    }
                    Net::Fetch(mut ex) => match ex.poll(&mut self.app.window) {
                        Ok(true) => match ex.finish() {
                            Ok(r) => {
                                let loc = if r.head.is_redirect() { header(&r.head, "location").map(String::from) } else { None };
                                if let Some(j) = self.job() {
                                    match loc { Some(l) => { j.redirect(&l); } None => j.fetched(r.head.status, &r.body) }
                                }
                            }
                            Err(e) => self.fail(net::message(e)),
                        },
                        Ok(false) => { self.net = Net::Fetch(ex); if self.quiet() { break; } }
                        Err(e) => self.fail(net::message(e)),
                    },
                    Net::Download { mut ex, part, mut head, mut whole } => {
                        let done = match ex.poll(&mut self.app.window) { Ok(d) => d, Err(e) => { self.fail(net::message(e)); let _ = Files.remove(&part); break; } };
                        if !head {
                            if let Some(h) = ex.head() {
                                head = true;
                                if h.is_redirect() {
                                    ex.cancel(&mut self.app.window);
                                    let loc = header(&h, "location").unwrap_or("").to_string();
                                    if let Some(j) = self.job() { j.redirect(&loc); }
                                    continue;
                                }
                                let length = header(&h, "content-length").and_then(|v| v.trim().parse::<u64>().ok());
                                let ok = self.job().is_some_and(|j| j.head(h.status, length));
                                if !ok { ex.cancel(&mut self.app.window); let _ = Files.remove(&part); break; }
                            }
                        }
                        if head && !whole {
                            let mut got = Vec::new();
                            match ex.stream(&mut got) {
                                Some(_) => if !got.is_empty() && !self.write_piece(&part, &got) { ex.cancel(&mut self.app.window); break; },
                                None => whole = true,
                            }
                        }
                        if done {
                            if whole {
                                match ex.finish() {
                                    Ok(r) => { if !self.write_piece(&part, &r.body) { break; } }
                                    Err(e) => { self.fail(net::message(e)); break; }
                                }
                            }
                            if let Some(j) = self.job() { j.downloaded(); }
                            if matches!(self.job().map(|j| j.step.clone()), None | Some(Step::Failed(_))) { let _ = Files.remove(&part); }
                        } else {
                            self.net = Net::Download { ex, part, head, whole };
                            if self.quiet() { break; }
                        }
                    }
                }
                if sex_pdx::get_ticks() >= budget { break; }
            }
            let after = self.job_state();
            if let (Some(j), true) = (self.s.queue.active().or(self.s.queue.jobs.first()), after != before) {
                sex_pdx::serial_record!("[sexport.graft] id={} step={:?} words={}", j.id, j.step, j.words());
            }
            after != before
        }

        /// The active job's step and words, to see whether anything changed.
        fn job_state(&self) -> (Option<String>, String) {
            match self.s.queue.active().or(self.s.queue.jobs.first()) {
                Some(j) => (Some(alloc::format!("{}:{:?}", j.id, j.step)), j.words()),
                None => (None, String::new()),
            }
        }

        /// No bytes for a while: give the window its turn.
        fn quiet(&self) -> bool {
            match &self.net { Net::Fetch(ex) | Net::Download { ex, .. } => ex.idle() > 2, Net::Idle => false }
        }

        fn write_piece(&mut self, part: &str, bytes: &[u8]) -> bool {
            let Some(at) = self.job().map(|j| j.got) else { return false };
            if let Err(e) = Files.write_at(part, at, bytes) { self.fail(e.as_bytes()); let _ = Files.remove(part); return false; }
            if let Some(j) = self.job() { j.bytes(bytes); }
            true
        }

        fn fail(&mut self, why: &[u8]) {
            let why = String::from_utf8_lossy(why).into_owned();
            if let Some(j) = self.job() { j.fail(why); }
            if let Net::Fetch(mut ex) | Net::Download { mut ex, .. } = core::mem::replace(&mut self.net, Net::Idle) { ex.cancel(&mut self.app.window); }
        }

        /// The download checked out: unpack it into the game's folder and add the game.
        fn unpack(&mut self) {
            let Some(j) = self.job().cloned() else { return };
            let Some((i, choice)) = j.asset else { return };
            let name = j.release.as_ref().map(|r| r.assets[i].name.clone()).unwrap_or_default();
            let part = part_of(&j.id);
            let dest = disk::join(library::GAMES, &j.id);
            // Show "Unpacking…" before the work starts.
            self.s.jobs_changed(&mut self.app.ui, false);
            self.app.present();
            // An update: back the saves up first; the new files go over the old ones.
            if let Some(old) = self.s.library.get(&j.id).cloned() {
                if let Err(e) = self.backup(&old, false) {
                    let _ = Files.remove(&part);
                    if let Some(j) = self.job() { j.fail(alloc::format!("The saves couldn't be backed up, so the update stopped: {e}")); }
                    return;
                }
            }
            let res = if choice.packing.is_archive() { unpack::unpack(&mut Files, &part, &name, &dest, &mut |_, _| true) } else { unpack::place(&mut Files, &part, &name, &dest) };
            let _ = Files.remove(&part);
            let u = match res { Ok(u) => u, Err(e) => { if let Some(j) = self.job() { j.unpacked(Err(e)); } return; } };
            let Some(program) = u.program.clone() else {
                if let Some(j) = self.job() { j.unpacked(Err("The release has no program in it".into())); }
                return;
            };
            let port = sexport::catalog::find(&j.id);
            let g = Game {
                id: j.id.clone(), title: u.title.clone().filter(|_| port.is_none()).unwrap_or(j.title.clone()), repo: j.repo.clone(),
                system: port.map_or(String::new(), |p| p.system.into()), version: j.version().into(), asset: name,
                runs: if choice.build == Build::SexOs { Runs::Here } else { Runs::Crossdress }, program, saves: u.saves.clone().unwrap_or("saves".into()),
                sha256: j.sha256.map(|h| verify::hex(&h)).unwrap_or_default(), checked: j.checked, size: u.bytes, added_ms: civil(), played_ms: 0, last_played_ms: 0, favourite: false,
            };
            let _ = disk::mkdirs(&mut Files, &g.saves_folder());
            self.s.library.put(g);
            self.save_library();
            if let Some(j) = self.job() { j.unpacked(Ok(())); }
        }

        /// Backs up a game's saves; `say` tells the person how it went.
        /// Backs the game's saves up. Callers about to delete or replace them stop
        /// unless this is Ok: the saves are never removed without a backup.
        fn backup(&mut self, g: &Game, say: bool) -> Result<(), String> {
            let zip = disk::join(&g.backups_folder(), &saves::name_for(&g.id, civil()));
            let r = saves::backup(&mut Files, &g.saves_folder(), &zip, (civil() / 1000) as i64);
            match &r {
                Ok(0) => if say { self.s.say(&mut self.app.ui, "No saves to back up yet") },
                Ok(n) => { sex_pdx::serial_record!("[sexport.backup] id={} files={}", g.id, n); if say { self.s.say(&mut self.app.ui, &alloc::format!("Backed up {n} save files")); } }
                Err(e) => { sex_pdx::serial_record!("[sexport.backup.failed] id={}", g.id); self.s.say(&mut self.app.ui, &alloc::format!("Backup failed: {e}")); }
            }
            self.list_backups(&g.id);
            r.map(|_| ())
        }

        fn list_backups(&mut self, id: &str) {
            let Some(g) = self.s.library.get(id).cloned() else { return };
            let list = saves::list(&mut Files, &g.backups_folder());
            self.s.set_backups(&mut self.app.ui, list);
        }

        fn play(&mut self, id: &str) {
            let Some(g) = self.s.library.get(id).cloned() else { return };
            if g.runs != Runs::Here { return; }
            self.cookie = self.cookie.wrapping_add(1).max(1);
            let cookie = self.cookie;
            // Games ask Shell for their whole screen, no title bar. Until Shell takes the
            // full-screen launch flag (the follow-up to this app), they open as windows.
            let r = if g.is_system() {
                launch::run(g.program.as_bytes(), b"", false, cookie)
            } else {
                let path = disk::join(&g.folder(), &g.program);
                direct::prepare(&granted(&path), b"").map_err(launch::Error::Files).and_then(|t| launch::start_ticket(t, false, false, cookie))
            };
            sex_pdx::serial_record!("[sexport.play] id={} ok={}", id, r.is_ok() as u8);
            match r {
                Ok(()) => { self.playing = Some(Playing { id: id.into(), cookie, since: sex_pdx::get_ticks(), started: false }); self.s.say(&mut self.app.ui, &alloc::format!("Starting {}…", g.title)); }
                Err(e) => self.s.say(&mut self.app.ui, &alloc::format!("{} didn't start ({:?})", g.title, e)),
            }
        }

        /// The running game's news from Shell: started, refused, ended (play time).
        fn watch_game(&mut self) {
            let Some(p) = self.playing.as_mut() else { return };
            let Some(e) = launch::poll(p.cookie) else { return };
            match e {
                launch::Event::Started { .. } => { p.started = true; p.since = sex_pdx::get_ticks(); }
                launch::Event::Refused { code, .. } => {
                    let id = p.id.clone();
                    self.playing = None;
                    self.s.say(&mut self.app.ui, &alloc::format!("{id} didn't start (refused, {code})"));
                }
                launch::Event::Done { .. } => {
                    let (id, ms) = (p.id.clone(), sex_pdx::get_ticks().saturating_sub(p.since));
                    self.playing = None;
                    sex_pdx::serial_record!("[sexport.played] id={} ms={}", id, ms);
                    if let Some(g) = self.s.library.get_mut(&id) { g.played_ms += ms; g.last_played_ms = civil(); }
                    self.save_library();
                    self.s.refresh(&mut self.app.ui);
                }
            }
        }

        /// Copies `from` (a path this run holds, such as one Loom handed over) to `to`.
        fn copy_in(&mut self, from: &[u8], to: &str, max: u64) -> Result<u64, String> {
            let size = files::size(&mut self.app.window, from).map_err(words)?;
            if size > max { return Err("That file is too large".into()); }
            Files.create(to)?;
            let mut buf = alloc::vec![0u8; 256 * 1024];
            let mut at = 0u64;
            while at < size {
                let n = files::read_at(&mut self.app.window, from, at, &mut buf).map_err(words)?;
                if n == 0 { break; }
                Files.write_at(to, at, &buf[..n])?;
                at += n as u64;
            }
            Ok(at)
        }

        fn pick(&mut self, mode: Pick, hint: &str) -> Option<Vec<u8>> {
            let mut out = [0u8; sex_pdx::fs::PATH_BYTES];
            files::pick(&mut self.app.window, mode, hint.as_bytes(), &mut out).ok().map(|p| p.to_vec())
        }

        fn load_cover(&mut self, id: &str) {
            let path = disk::join(library::COVERS, id);
            let Ok(bytes) = disk::read_all(&mut Files, &path, 16 << 20) else { return };
            if let Ok(img) = sex_image::decode(&bytes, &sex_image::Limits::PHOTO) {
                self.s.set_cover(&mut self.app.ui, id, img.width, img.height, &img.pixels);
            }
        }

        fn act(&mut self, d: Do) {
            match d {
                Do::Play(id) => self.play(&id),
                Do::Graft { id, title, repo } => {
                    if self.s.queue.busy(&id) { return; }
                    let mut j = Job::new(&id, &title, &repo, sex_pdx::get_ticks());
                    if let Some(g) = self.s.library.get(&id) { if !g.version.is_empty() { j = Job::new(&id, &title, &repo, sex_pdx::get_ticks()); } }
                    self.s.queue.add(j);
                    self.s.say(&mut self.app.ui, &alloc::format!("Grafting {title}…"));
                    self.s.jobs_changed(&mut self.app.ui, true);
                }
                Do::Update(id) => {
                    let Some(g) = self.s.library.get(&id).cloned() else { return };
                    if g.repo.is_empty() || self.s.queue.busy(&id) { return; }
                    self.s.queue.add(Job::update(&id, &g.title, &g.repo, &g.version, sex_pdx::get_ticks()));
                    self.s.jobs_changed(&mut self.app.ui, true);
                }
                Do::Cancel(id) => {
                    let active = self.job().is_some_and(|j| j.id == id);
                    if active { if let Net::Fetch(mut ex) | Net::Download { mut ex, .. } = core::mem::replace(&mut self.net, Net::Idle) { ex.cancel(&mut self.app.window); } }
                    if let Some(j) = self.s.queue.jobs.iter_mut().find(|j| j.id == id) { j.cancel(); }
                    let _ = Files.remove(&part_of(&id));
                    self.s.jobs_changed(&mut self.app.ui, true);
                }
                Do::Prune(id) => {
                    let Some(g) = self.s.library.get(&id).cloned() else { return };
                    if let Err(e) = self.backup(&g, false) { self.s.say(&mut self.app.ui, &alloc::format!("{} was not pruned: its saves couldn't be backed up ({e})", g.title)); return; }
                    match disk::remove_tree(&mut Files, &g.folder()) {
                        Ok(()) => {
                            self.s.library.remove(&id);
                            self.save_library();
                            let _ = Files.remove(&disk::join(library::COVERS, &id));
                            self.s.open(&mut self.app.ui, Page::Library);
                            self.s.say(&mut self.app.ui, &alloc::format!("Pruned {}; its saves stay backed up", g.title));
                        }
                        Err(e) => self.s.say(&mut self.app.ui, &alloc::format!("Couldn't prune {}: {e}", g.title)),
                    }
                }
                Do::Backup(id) => { if let Some(g) = self.s.library.get(&id).cloned() { let _ = self.backup(&g, true); } }
                Do::Restore { id, backup } => {
                    let Some(g) = self.s.library.get(&id).cloned() else { return };
                    let zip = disk::join(&g.backups_folder(), &backup);
                    // What is there now is kept first.
                    if let Err(e) = self.backup(&g, false) { self.s.say(&mut self.app.ui, &alloc::format!("Nothing was restored: the current saves couldn't be backed up ({e})")); return; }
                    match saves::restore(&mut Files, &zip, &g.saves_folder()) {
                        Ok(n) => { sex_pdx::serial_record!("[sexport.restore] id={} files={}", id, n); self.s.say(&mut self.app.ui, &alloc::format!("Restored {n} save files")); }
                        Err(e) => self.s.say(&mut self.app.ui, &alloc::format!("Restore failed: {e}")),
                    }
                    self.list_backups(&id);
                }
                Do::Export { id, backup } => {
                    let Some(g) = self.s.library.get(&id).cloned() else { return };
                    let Some(to) = self.pick(Pick::Save, &backup) else { return };
                    let data = match disk::read_all(&mut Files, &disk::join(&g.backups_folder(), &backup), 1 << 30) { Ok(d) => d, Err(e) => return self.s.say(&mut self.app.ui, &e) };
                    match files::write(&mut self.app.window, &to, &data) { Ok(()) => self.s.say(&mut self.app.ui, "Backup exported"), Err(e) => self.s.say(&mut self.app.ui, &words(e)) }
                }
                Do::Import(id) => {
                    let Some(g) = self.s.library.get(&id).cloned() else { return };
                    let Some(from) = self.pick(Pick::Open, "") else { return };
                    let _ = disk::mkdirs(&mut Files, &g.backups_folder());
                    let to = disk::join(&g.backups_folder(), &saves::name_for(&id, civil()));
                    match self.copy_in(&from, &to, 1 << 30) { Ok(_) => self.s.say(&mut self.app.ui, "Backup imported; Restore puts it in place"), Err(e) => self.s.say(&mut self.app.ui, &e) }
                    self.list_backups(&id);
                }
                Do::Cover(id) => {
                    let Some(from) = self.pick(Pick::Open, "") else { return };
                    let _ = disk::mkdirs(&mut Files, library::COVERS);
                    match self.copy_in(&from, &disk::join(library::COVERS, &id), 16 << 20) { Ok(_) => self.load_cover(&id), Err(e) => self.s.say(&mut self.app.ui, &e) }
                }
                Do::Folder(id) => {
                    let Some(g) = self.s.library.get(&id) else { return };
                    let arg = alloc::format!("@{}", g.folder());
                    if launch::run(b"loom", arg.as_bytes(), false, 0).is_err() { self.s.say(&mut self.app.ui, &alloc::format!("The game's files are in {}", g.folder())); }
                }
                Do::Opened(id) => self.list_backups(&id),
                Do::SaveLibrary => self.save_library(),
                Do::Quit => self.close(),
            }
        }

        fn close(&mut self) -> ! {
            if let Net::Fetch(mut ex) | Net::Download { mut ex, .. } = core::mem::replace(&mut self.net, Net::Idle) { ex.cancel(&mut self.app.window); }
            sex_pdx::serial_record!("[sexport.closed]");
            sex_pdx::task_finish(0);
        }
    }

    extern "C" fn main() -> ! {
        let mut app = App::open("Sexport", Theme::dark(), Strings::new("en"));
        let _ = disk::mkdirs(&mut Files, library::ROOT);
        for d in [library::GAMES, library::DOWNLOADS, library::BACKUPS, library::COVERS] { let _ = Files.mkdir(d); }
        let text = disk::read_all(&mut Files, library::LIBRARY, 4 << 20).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let lib = sexport::with_system_games(Library::parse(&text));
        // A download cut off by a reboot is started again from the beginning.
        if let Ok(items) = Files.list(library::DOWNLOADS) { for i in items { let _ = Files.remove(&disk::join(library::DOWNLOADS, &i.name)); } }
        let s = Sexport::build(&mut app.ui, lib);
        let mut p = Program { app, s, net: Net::Idle, playing: None, cookie: 0, last_words: String::new() };
        let ids: Vec<String> = p.s.library.games.iter().map(|g| g.id.clone()).collect();
        for id in ids { p.load_cover(&id); }
        p.app.present();
        sex_pdx::serial_record!("[sexport.ready] target={} task={} games={}", p.app.window.target, p.app.window.task, p.s.library.games.len());
        let mut size = p.app.window.size();
        let mut page = p.s.page.clone();
        let mut last_tick = 0u64;
        loop {
            let busy = p.s.queue.active().is_some();
            let out = if busy { p.app.next_within(4) } else if p.playing.is_some() { p.app.next_within(250) } else { p.app.next() };
            for r in out {
                if r == Response::Close { p.close(); }
                for d in p.s.on(&mut p.app.ui, &r) { p.act(d); }
            }
            if p.app.window.size() != size { size = p.app.window.size(); p.s.resized(&mut p.app.ui); }
            if p.s.page != page { page = p.s.page.clone(); sex_pdx::serial_record!("[sexport.page] page={:?}", page); }
            if busy {
                let stepped = p.pump();
                let finished = p.s.queue.active().is_none();
                let now = sex_pdx::get_ticks();
                let words = p.s.queue.jobs.first().map(|j| j.words()).unwrap_or_default();
                // A new step rebuilds the page; bytes only move the bars, a few times a second.
                if stepped && (finished || p.last_words.split(' ').next() != words.split(' ').next()) {
                    p.s.jobs_changed(&mut p.app.ui, true);
                    if finished {
                        if let Some(j) = p.s.queue.jobs.first() { let msg = j.words(); p.s.say(&mut p.app.ui, &alloc::format!("{}: {}", j.title, msg)); }
                    }
                } else if now.saturating_sub(last_tick) >= 250 {
                    last_tick = now;
                    p.s.jobs_changed(&mut p.app.ui, false);
                }
                p.last_words = words;
            }
            p.watch_game();
        }
    }

    #[no_mangle]
    pub extern "C" fn _start() -> ! { sex_app::with_stack(1 << 20, main) }
}

/// On the host: show what Sexport would pick from a release reply (a file of
/// GitHub's JSON), for checking a port's file names.
#[cfg(not(feature = "sexos"))]
fn main() {
    for path in std::env::args().skip(1) {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        match sexport::release::parse_release(&text) {
            Ok(r) => match sexport::release::pick(&r) {
                Some((i, c)) => println!("{path}: {} {} -> {} ({:?}, {:?}, digest {})", r.tag, r.assets.len(), r.assets[i].name, c.build, c.packing, r.assets[i].digest.is_some()),
                None => println!("{path}: {} has no file for this machine", r.tag),
            },
            Err(e) => println!("{path}: {e}"),
        }
    }
}
