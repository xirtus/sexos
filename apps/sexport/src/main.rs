// SPDX-License-Identifier: GPL-3.0-only
//! Sexport on a SexOS window. `run +net sexport` (the Super panel starts it with the
//! network).
//!
//! Sexport itself lives in its own repository (github.com/xirtus/sexport): the
//! portable core, the Weft window and the driver that moves downloads, mods, saves
//! and play time along. This file is the SexOS platform under it: Files for
//! `/data/sexport`, the network, Loom's Open and Save boxes, Shell for starting games,
//! and the window's event loop.
//!
//! Serial record: `[sexport.ready] target= task= games=`, `[sexport.page] page=`,
//! `[sexport.graft] id= step= words=`, `[sexport.play] id= ok=`, `[sexport.played]
//! id= ms=`, `[sexport.backup] id= files=`, `[sexport.restore] id= files=`,
//! `[sexport.mod] game= key= files=`, `[sexport.mod.pruned] game= key=`, `[sexport.closed]`.
#![cfg_attr(feature = "sexos", no_std)]
#![cfg_attr(feature = "sexos", no_main)]

#[cfg(feature = "sexos")]
mod program {
    extern crate alloc;
    use alloc::collections::VecDeque;
    use alloc::string::String;
    use alloc::vec::Vec;

    use sex_app::files::{self, direct, Pick};
    use sex_app::{keychain, launch, net, Window};
    use sexport_ui::net as sx_net;
    use sexport_ui::disk::{Disk, Item};
    use sexport_ui::driver::{Driver, GameEvent, NetEvent, Platform};
    use sexport_ui::library::{self, Game};
    use weft::sexos::App;
    use weft::{Response, Strings, Theme};

    #[panic_handler]
    fn panic(info: &core::panic::PanicInfo) -> ! {
        sex_pdx::serial_record!("[sexport.fatal] {}", info);
        sex_pdx::task_finish(1);
    }

    /// A path in Sexport's own folder as the keychain takes it (inside that folder).
    fn own(path: &str) -> Result<&str, String> {
        path.strip_prefix(library::ROOT).filter(|r| r.starts_with('/')).ok_or_else(|| alloc::format!("{path} is outside Sexport's folder"))
    }

    fn key_words(e: keychain::Error) -> String { alloc::format!("Leeloo Multipass's keychain: {}", keychain::message(e)) }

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

    /// The SexOS side that lasts between turns: the exchange in flight and the game
    /// started last.
    #[derive(Default)]
    struct State {
        ex: Option<net::Exchange>,
        events: VecDeque<NetEvent>,
        head_sent: bool,
        whole: bool,
        cookie: u32,
        playing: Option<u32>,
    }

    /// The platform for one turn: the window (for the network and Loom) and the state.
    struct Sys<'a> { window: &'a mut Window, st: &'a mut State, files: Files }

    fn civil() -> u64 { sex_pdx::civil_time_ms().unwrap_or(0) }

    fn net_words(e: net::Error) -> String { String::from_utf8_lossy(net::message(e)).into_owned() }

    impl Sys<'_> {
        fn pick(&mut self, mode: Pick, hint: &str) -> Option<Vec<u8>> {
            let mut out = [0u8; sex_pdx::fs::PATH_BYTES];
            files::pick(self.window, mode, hint.as_bytes(), &mut out).ok().map(|p| p.to_vec())
        }
    }

    impl Platform for Sys<'_> {
        fn disk(&mut self) -> &mut dyn Disk { &mut self.files }
        fn ticks_ms(&self) -> u64 { sex_pdx::get_ticks() }
        fn civil_ms(&self) -> u64 { civil() }
        fn log(&mut self, line: &str) { sex_pdx::serial_record!("{}", line); }

        fn net_start(&mut self, r: &sx_net::Request) -> Result<(), String> {
            let mut url = r.url.clone();
            let mut auth = String::new();
            let mut headers: Vec<(&str, &str)> = Vec::new();
            if r.api && url.starts_with("https://api.github.com/") {
                headers.push(("Accept", "application/vnd.github+json"));
                headers.push(("X-GitHub-Api-Version", "2022-11-28"));
            }
            if !r.body.is_empty() || r.method == sx_net::Method::Put { headers.push(("Content-Type", r.kind)); }
            // Keys stay in Leeloo Multipass's keychain: the request names the entry and
            // the network service fills the value in; Sexport never holds it.
            if let Some(s) = &r.secret {
                match s.form {
                    sx_net::Form::Plain => auth = alloc::format!("{{{{secret {}}}}}", s.item),
                    sx_net::Form::Bearer => auth = alloc::format!("Bearer {{{{secret {}}}}}", s.item),
                    sx_net::Form::Basic => auth = alloc::format!("Basic {{{{secret {} base64}}}}", s.item),
                    // The request line carries the space as %20, which the keychain reads too.
                    sx_net::Form::Query => url.push_str(&alloc::format!("{}{}={{{{secret%20{}}}}}", if url.contains('?') { '&' } else { '?' }, s.header, s.item)),
                }
            }
            if let Some(s) = r.secret.as_ref().filter(|s| s.form != sx_net::Form::Query) { headers.push((s.header, &auth)); }
            let req = sex_fetch::Request { method: r.method.word(), url: &url, headers: &headers, body: &r.body, trusted_origin: false, referrer: None };
            let ex = match &r.secret {
                Some(s) => net::Exchange::start_secret(self.window, &req, None, r.max, &s.item).map_err(|e| match e {
                    net::Error::Keychain => alloc::format!("Leeloo Multipass's keychain has no {} key for Sexport: add it in Settings, Keychain", s.item),
                    e => net_words(e),
                })?,
                None => net::Exchange::start(self.window, &req, None, r.max).map_err(net_words)?,
            };
            *self.st = State { ex: Some(ex), events: VecDeque::new(), head_sent: false, whole: false, cookie: self.st.cookie, playing: self.st.playing };
            Ok(())
        }

        fn net_poll(&mut self) -> NetEvent {
            if let Some(e) = self.st.events.pop_front() { return e; }
            let Some(ex) = self.st.ex.as_mut() else { return NetEvent::Pending };
            let done = match ex.poll(self.window) { Ok(d) => d, Err(e) => { self.st.ex = None; return NetEvent::Failed(net_words(e)); } };
            if !self.st.head_sent {
                if let Some(h) = ex.head() {
                    self.st.head_sent = true;
                    let location = if h.is_redirect() { Some(h.get("location").unwrap_or("").into()) } else { None };
                    let length = h.get("content-length").and_then(|v| v.trim().parse::<u64>().ok());
                    self.st.events.push_back(NetEvent::Head { status: h.status, location, length });
                }
            }
            if self.st.head_sent && !self.st.whole {
                let mut got = Vec::new();
                match ex.stream(&mut got) {
                    Some(_) => if !got.is_empty() { self.st.events.push_back(NetEvent::Bytes(got)); },
                    None => self.st.whole = true,
                }
            }
            if done {
                let Some(ex) = self.st.ex.take() else { return NetEvent::Pending };
                let streamed = self.st.head_sent && !self.st.whole;
                match ex.finish() {
                    Ok(r) => {
                        if !self.st.head_sent {
                            let location = if r.head.is_redirect() { Some(r.head.get("location").unwrap_or("").into()) } else { None };
                            self.st.events.push_back(NetEvent::Head { status: r.head.status, location, length: Some(r.body.len() as u64) });
                        }
                        if !streamed && !r.body.is_empty() { self.st.events.push_back(NetEvent::Bytes(r.body)); }
                        self.st.events.push_back(NetEvent::End);
                    }
                    Err(e) => self.st.events.push_back(NetEvent::Failed(net_words(e))),
                }
            }
            self.st.events.pop_front().unwrap_or(NetEvent::Pending)
        }

        fn net_cancel(&mut self) {
            if let Some(mut ex) = self.st.ex.take() { ex.cancel(self.window); }
            self.st.events.clear();
        }

        fn net_quiet(&self) -> bool { self.st.ex.as_ref().is_some_and(|ex| ex.idle() > 2) }

        fn launch(&mut self, g: &Game, path: &str) -> Result<(), String> {
            self.st.cookie = self.st.cookie.wrapping_add(1).max(1);
            let cookie = self.st.cookie;
            // Games ask Shell for their whole screen, no title bar, themselves (SDL's
            // full screen); Sexport starts them as ordinary programs.
            let r = if g.is_system() {
                launch::run(path.as_bytes(), b"", false, cookie)
            } else {
                direct::prepare(&granted(path), b"").map_err(launch::Error::Files).and_then(|t| launch::start_ticket(t, false, false, cookie))
            };
            match r { Ok(()) => { self.st.playing = Some(cookie); Ok(()) } Err(e) => Err(alloc::format!("{e:?}")) }
        }

        fn game_event(&mut self) -> Option<GameEvent> {
            let cookie = self.st.playing?;
            match launch::poll(cookie)? {
                launch::Event::Started { .. } => Some(GameEvent::Started),
                launch::Event::Refused { code, .. } => { self.st.playing = None; Some(GameEvent::Refused(alloc::format!("{code}"))) }
                launch::Event::Done { .. } => { self.st.playing = None; Some(GameEvent::Ended) }
            }
        }

        fn import(&mut self, to: &str, max: u64) -> Result<bool, String> {
            let Some(from) = self.pick(Pick::Open, "") else { return Ok(false) };
            let size = files::size(self.window, &from).map_err(words)?;
            if size > max { return Err("That file is too large".into()); }
            Files.create(to)?;
            let mut buf = alloc::vec![0u8; 256 * 1024];
            let mut at = 0u64;
            while at < size {
                let n = files::read_at(self.window, &from, at, &mut buf).map_err(words)?;
                if n == 0 { break; }
                Files.write_at(to, at, &buf[..n])?;
                at += n as u64;
            }
            Ok(true)
        }

        fn export(&mut self, from: &str, name: &str) -> Result<bool, String> {
            let Some(to) = self.pick(Pick::Save, name) else { return Ok(false) };
            let data = sexport_ui::disk::read_all(&mut Files, from, 1 << 30)?;
            files::write(self.window, &to, &data).map_err(words)?;
            Ok(true)
        }

        fn show_folder(&mut self, path: &str) -> bool { launch::run(b"loom", alloc::format!("@{path}").as_bytes(), false, 0).is_ok() }

        fn decode_image(&mut self, bytes: &[u8]) -> Option<(usize, usize, Vec<u32>)> {
            sex_image::decode(bytes, &sex_image::Limits::PHOTO).ok().map(|img| (img.width, img.height, img.pixels))
        }

        fn seal(&mut self, from: &str, to: &str) -> Result<(), String> {
            keychain::seal(own(from)?, own(to)?, |_, _| {}).map(|_| ()).map_err(key_words)
        }

        fn open(&mut self, from: &str, to: &str) -> Result<(), String> {
            keychain::open(own(from)?, own(to)?, |_, _| {}).map(|_| ()).map_err(key_words)
        }

        // Full screen arrives with Shell's program full screen (app_fullscreen); until
        // then Big Picture fills the window.
        fn fullscreen(&mut self, on: bool) { sex_pdx::serial_record!("[sexport.fullscreen] on={}", on as u8); }
    }

    extern "C" fn main() -> ! {
        let mut app = App::open("Sexport", Theme::dark(), Strings::new("en"));
        let mut st = State::default();
        let mut dr = Driver::start(&mut app.ui, &mut Sys { window: &mut app.window, st: &mut st, files: Files });
        app.present();
        sex_pdx::serial_record!("[sexport.ready] target={} task={} games={}", app.window.target, app.window.task, dr.s.library.games.len());
        let mut size = app.window.size();
        let mut page = dr.s.page.clone();
        loop {
            let out = if dr.busy() { app.next_within(4) } else if dr.playing() { app.next_within(250) } else { app.next() };
            for r in out {
                let quit = r == Response::Close || dr.on(&mut app.ui, &mut Sys { window: &mut app.window, st: &mut st, files: Files }, &r);
                if quit { dr.close(&mut Sys { window: &mut app.window, st: &mut st, files: Files }); sex_pdx::task_finish(0); }
            }
            if app.window.size() != size { size = app.window.size(); dr.s.resized(&mut app.ui); }
            if dr.s.page != page { page = dr.s.page.clone(); sex_pdx::serial_record!("[sexport.page] page={:?}", page); }
            if dr.wants_unpack() {
                // Show "Unpacking…" before the work starts.
                dr.s.jobs_changed(&mut app.ui, false);
                app.present();
                dr.unpack(&mut app.ui, &mut Sys { window: &mut app.window, st: &mut st, files: Files });
            } else {
                dr.tick(&mut app.ui, &mut Sys { window: &mut app.window, st: &mut st, files: Files });
            }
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
        match sexport_ui::release::parse_release(&text) {
            Ok(r) => match sexport_ui::release::pick(&r) {
                Some((i, c)) => println!("{path}: {} {} -> {} ({:?}, {:?}, digest {})", r.tag, r.assets.len(), r.assets[i].name, c.build, c.packing, r.assets[i].digest.is_some()),
                None => println!("{path}: {} has no file for this machine", r.tag),
            },
            Err(e) => println!("{path}: {e}"),
        }
    }
}
