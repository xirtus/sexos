// SPDX-License-Identifier: GPL-3.0-only
//! What a program needs to be a program: a window that shows text, the keys typed into
//! it, and files in its own folder. Everything here goes through grants the program's
//! BOOT row already holds; this crate adds no authority, only less boilerplate.
#![no_std]

extern crate alloc;
pub mod heap;
pub mod code;
pub mod thread;
pub mod tls;
pub mod sound;
pub mod mailbox;
pub mod autofill;
pub mod settings;
pub mod fonts;
pub mod keychain;
pub mod text_field;
pub mod doc;
pub mod pad;

pub use text_field::{
    RichTextInput, TextFieldEvent, TextFieldPalette, TextFieldRect, TextMode,
};

/// Runs `main` on a stack of `bytes` taken from the heap, for programs that need more
/// than the 64 KiB a run starts with (deep layout, script engines, decoders).
#[cfg(all(feature = "heap", target_arch = "x86_64"))]
pub fn with_stack(bytes: usize, main: extern "C" fn() -> !) -> ! {
    let stack: &'static mut [u8] = alloc::vec![0u8; bytes].leak();
    let top = (stack.as_mut_ptr() as usize + bytes) & !15;
    // A call from a 16-byte aligned rsp leaves `main` the alignment the ABI expects.
    unsafe { core::arch::asm!("mov rsp, {top}", "xor ebp, ebp", "call {main}", "ud2", top = in(reg) top, main = in(reg) main, options(noreturn)) }
}

use sex_pdx::app_key::Key;
use sex_pdx::text_batch::{hash, Request};
use sex_pdx::{app_lifecycle as lifecycle, pdx_call_checked, SLOT_DISPLAY, SLOT_SHELL};

const TITLE_ID: u64 = 300;
const SHELL: u32 = 3;
const FILES: u32 = 11;
const NET: u32 = 13;

/// An answer from Files or the network service: it belongs to whichever task asked.
/// How long the main task sleeps before it looks in the mailbox again; anything that
/// reaches its inbox wakes it at once.
const MAILBOX_LOOK_TICKS: u64 = 4;

/// Display's `shown` answer counts too: a task waiting for Files may take it, and the
/// next [`Window::pixels`] waits for it (see `pages::settle`).
fn is_answer(m: &sex_pdx::PdxMessage) -> bool { m.type_id == 1 && (m.caller_pd == FILES || m.caller_pd == NET) || launch::is_event(m) || restricted_status::is_event(m) || pages::is_shown(m) }
/// A message from Shell: keys, pointer, resizes and closes for the main task's window.
fn is_shell(m: &sex_pdx::PdxMessage) -> bool { m.caller_pd == SHELL && !launch::is_event(m) && !restricted_status::is_event(m) }

/// What [`urgent`] saw arrive.
#[derive(Clone, Copy, Default)]
pub struct Urgent {
    /// Escape was pressed.
    pub escape: bool,
    /// A key was pressed with Control or Alt held.
    pub shortcut: bool,
    /// Shell asked the window to close.
    pub close: bool,
    /// The main button went down here (window pixels).
    pub press: Option<(i32, i32)>,
}

/// For a program in the middle of long work that cannot take events (a page script,
/// a layout): looks at what has arrived for the window `target`/`task` without a
/// [`Window`] and says whether the person asked for something that should end the
/// work. Nothing is lost: every message but button-free pointer moves waits in the
/// mailbox, in order, for the next [`Window::poll`].
pub fn urgent(target: u32, task: u32) -> Urgent {
    let mut seen = Urgent::default();
    while let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
        if pages::told(&m) { continue; }
        if !is_shell(&m) { if is_answer(&m) { mailbox::put(m); } continue; }
        let args = [m.arg0, m.arg1, m.arg2];
        if lifecycle::close_requested(m.type_id, m.caller_pd, args, target, task) {
            seen.close = true;
        } else if m.type_id == 0x202 && sex_pdx::pixel_region::resize_decode(m.arg0, m.arg1, m.arg2).is_none() {
            if let Some(p) = sex_pdx::app_pointer::Pointer::decode(m.arg0, m.arg1, m.arg2) {
                match p.kind {
                    sex_pdx::app_pointer::Kind::Move => continue,
                    sex_pdx::app_pointer::Kind::Down { button: 0 } => seen.press = Some((p.x as i32, p.y as i32)),
                    _ => {}
                }
            } else if Key::decode_release(m.arg0, m.arg1, m.arg2).is_none() {
                if let Some(k) = Key::decode(m.arg0, m.arg1, m.arg2) {
                    if k.code == 0x01 { seen.escape = true; }
                    if k.control || k.alt { seen.shortcut = true; }
                }
            }
        }
        mailbox::put(m);
    }
    seen
}

pub enum Event {
    Key(Key),
    /// A key pressed in this window went up (a modifier's too): the same key the press
    /// delivered. When focus leaves the window, the keys still held there go up too.
    KeyUp(Key),
    Close,
    /// The window's pixel area is now this many pixels wide and high: redraw to fit.
    Resize { width: usize, height: usize },
    /// The mouse moved, clicked or scrolled over the window's pixel area (positions in
    /// pixels from its top-left; see [`sex_pdx::app_pointer`]).
    Pointer(sex_pdx::app_pointer::Pointer),
    /// Something was dropped on the window at (x, y) of its pixel area: a file (`kind`
    /// [`sex_pdx::dnd::FILE`], an absolute path this run may now use) or text
    /// ([`sex_pdx::dnd::TEXT`]). [`dnd::dropped`] holds the bytes until the next drop.
    Drop { kind: u8, x: i16, y: i16 },
    /// A drag this window started is over: `target` is the row that took it, 0 if none.
    DragEnded { target: u32 },
    /// What became of a context menu shown with [`menu::show`]: a row chosen, or
    /// the menu closed (or was refused) with nothing chosen.
    Menu(sex_pdx::ruffle::Event),
}

/// Retries only while the service queue is full; anything else ends the program.
fn call(slot: u64, op: u64, a: u64, b: u64, c: u64) -> u64 {
    loop {
        match pdx_call_checked(slot, op, a, b, c) {
            Ok(value) => return value,
            Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
            Err(_) => sex_pdx::task_finish(2),
        }
    }
}

pub struct Window {
    pub target: u32,
    pub task: u32,
    surface: u64,
    region: u64,
    sequence: u32,
    /// The pixel area Shell last reported.
    size: (usize, usize),
    fullscreen: bool,
    /// Events that arrived while a file request waited for its answer.
    held: [Option<Event>; 16],
}

/// The two pages of the window's pixel region (`sex_pdx::pixel_region`): Display shows
/// `FRONT`, the program paints the other. `OWED`: a page was named to Display and its
/// `shown` answer has not come yet, so the old front may still be on screen. `STALE`:
/// the page being painted does not yet hold the frame last shown (`SHOWN` pixels).
mod pages {
    use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
    pub static FRONT: AtomicU64 = AtomicU64::new(1);
    pub static OWED: AtomicBool = AtomicBool::new(false);
    pub static STALE: AtomicBool = AtomicBool::new(false);
    pub static SHOWN: AtomicUsize = AtomicUsize::new(0);
    /// The surface last shown, for asking Display again (`pixel_region::ASK`).
    pub static SURFACE: AtomicU64 = AtomicU64::new(0);
    /// How long to wait for Display's answer before painting anyway.
    const PATIENCE_MS: u64 = 100;
    /// After this long without an answer, ask Display again: a task that waited for
    /// something else may have taken the first answer and dropped it.
    const ASK_AFTER_MS: u64 = 4;
    static LATE: AtomicUsize = AtomicUsize::new(0);
    /// How many other messages one wait may move from the inbox to the mailbox. A burst
    /// of keys stays in the inbox (which keeps them all, in order) instead.
    const KEEP_AT_MOST: usize = 8;
    /// The page Display is not reading. When it reads the whole region (which starts
    /// with page 0), that is page 1.
    pub fn back() -> u64 { if FRONT.load(Relaxed) == 1 { 0 } else { 1 } }
    /// Page `p` of the region (0, 1, or `pixel_region::WHOLE`).
    pub fn page(p: u64) -> &'static mut [u32] {
        let (base, bytes) = sex_pdx::pixel_region_client().unwrap_or_else(|_| sex_pdx::task_finish(3));
        let (at, len) = sex_pdx::pixel_region::page_span(bytes, p);
        unsafe { core::slice::from_raw_parts_mut((base + at) as *mut u32, (len / 4) as usize) }
    }
    /// Copies the frame shown last into `to` when it does not hold it yet.
    pub fn carry(to: u64) {
        if !STALE.swap(false, Relaxed) { return; }
        let front = FRONT.load(Relaxed);
        // Page 0 is the start of the whole region: nothing to move between them.
        if front == to || (front == 0 && to == sex_pdx::pixel_region::WHOLE) || (to == 0 && front == sex_pdx::pixel_region::WHOLE) { return; }
        let (src, dst) = (page(front), page(to));
        // Pages 1 and 0 (or the whole region's start) never overlap: at most a page is copied.
        let n = SHOWN.load(Relaxed).min(src.len()).min(dst.len()).min(page(0).len());
        dst[..n].copy_from_slice(&src[..n]);
    }
    /// Display's answer that it has switched pages.
    pub fn is_shown(m: &sex_pdx::PdxMessage) -> bool {
        m.type_id == 1 && m.caller_pd == sex_pdx::display_ready::DISPLAY_PD_ID && sex_pdx::pixel_region::shown_page(m.arg0).is_some()
    }
    /// Notes an answer from Display; true when `m` was one.
    pub fn told(m: &sex_pdx::PdxMessage) -> bool {
        if !is_shown(m) { return false; }
        if sex_pdx::pixel_region::shown_page(m.arg0) == Some(FRONT.load(Relaxed)) { OWED.store(false, Relaxed); }
        true
    }
    /// Waits until Display no longer reads the back page. What else arrives meanwhile
    /// is kept for whoever it belongs to.
    pub static OWED_SINCE: AtomicU64 = AtomicU64::new(0);
    static ASKED_AT: AtomicU64 = AtomicU64::new(0);
    /// One look, without waiting: true when Display no longer reads the back page.
    /// Asks Display again when its answer is overdue.
    pub fn ready() -> bool {
        while let Some(m) = crate::mailbox::take(is_shown) { told(&m); }
        if !OWED.load(Relaxed) { return true; }
        let mut kept = 0;
        while let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
            if told(&m) { continue; }
            if crate::is_shell(&m) || crate::is_answer(&m) { crate::mailbox::put(m); kept += 1; }
            if kept >= KEEP_AT_MOST { break; }
        }
        if !OWED.load(Relaxed) { return true; }
        let now = sex_pdx::get_ticks();
        if now >= OWED_SINCE.load(Relaxed).saturating_add(ASK_AFTER_MS) && now >= ASKED_AT.load(Relaxed).saturating_add(ASK_AFTER_MS) {
            ASKED_AT.store(now, Relaxed);
            let _ = sex_pdx::pdx_call(sex_pdx::SLOT_DISPLAY, sex_pdx::pixel_region::OP, SURFACE.load(Relaxed), sex_pdx::pixel_region::ASK, 0);
        }
        false
    }
    pub fn settle() {
        while let Some(m) = crate::mailbox::take(is_shown) { told(&m); }
        if !OWED.load(Relaxed) { return; }
        let began = sex_pdx::get_ticks();
        let mut ask = began.saturating_add(ASK_AFTER_MS);
        let mut asked = 0u32;
        let mut kept = 0;
        while OWED.load(Relaxed) {
            while let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
                if told(&m) { continue; }
                // Keys, closes and answers wait in the mailbox; the rest the window
                // would drop too.
                if crate::is_shell(&m) || crate::is_answer(&m) { crate::mailbox::put(m); kept += 1; }
                if kept >= KEEP_AT_MOST { break; }
            }
            while let Some(m) = crate::mailbox::take(is_shown) { told(&m); }
            let now = sex_pdx::get_ticks();
            // Typing faster than the program paints: stop moving the inbox into the
            // small mailbox (which drops its oldest when full) and paint now.
            if !OWED.load(Relaxed) || now >= began.saturating_add(PATIENCE_MS) || kept >= KEEP_AT_MOST { break; }
            if now >= ask {
                // Display answers which page it shows; it changes nothing.
                let _ = sex_pdx::pdx_call(sex_pdx::SLOT_DISPLAY, sex_pdx::pixel_region::OP, SURFACE.load(Relaxed), sex_pdx::pixel_region::ASK, 0);
                asked += 1;
                ask = now.saturating_add(ASK_AFTER_MS);
            }
            let _ = sex_pdx::sys_wait_self_ticks(1);
        }
        let waited = sex_pdx::get_ticks().saturating_sub(began);
        if waited >= ASK_AFTER_MS && LATE.fetch_add(1, Relaxed) < 16 {
            sex_pdx::serial_record!("[app.pages.late] waited_ms={} asked={} answered={}", waited, asked, !OWED.load(Relaxed) as u8);
        }
        OWED.store(false, Relaxed);
    }
}

impl Window {
    /// Ask for full screen (a game: no title bar, no SilkBar) or leave it
    /// (`sex_pdx::fullscreen::OP_REQUEST`). Shell resizes the window to the whole screen.
    pub fn set_fullscreen(&self, on: bool) -> bool {
        for _ in 0..64 {
            match pdx_call_checked(SLOT_SHELL, sex_pdx::fullscreen::OP_REQUEST, on as u64, 0, 0) {
                Ok(_) => return true,
                Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
                Err(_) => return false,
            }
        }
        false
    }
    /// This window's Shell surface id (what a Vulkan surface names, `VK_SEXOS_surface`).
    pub fn surface(&self) -> u64 { self.surface }
    /// The row's own window, framed by Shell and on screen.
    pub fn open() -> Self {
        fonts::install();
        let identity = lifecycle::catalog(lifecycle::SELF_CATALOG_SLOT).unwrap_or_else(|_| sex_pdx::task_finish(3));
        let region = sex_pdx::text_region_client().unwrap_or_else(|_| sex_pdx::task_finish(3));
        let surface = identity.surface_id;
        let (w, h) = sex_pdx::pixel_region::area(640, 400);
        // One-hop combined open: Shell frames the surface, enqueues a single
        // OP_WINDOW_OPEN_COMBINED (upsert+initial empty text+present) to Display,
        // and replies with `surface`. Waiting for Shell's reply via pdx_call_recv
        // orders Display's 0x10B strictly before any title/show/pixels call below.
        let combined = loop {
            match sex_pdx::ipc_recv::pdx_call_recv(
                SLOT_SHELL,
                lifecycle::OP_WINDOW_OPEN_COMBINED,
                surface,
                TITLE_ID,
                (identity.target_pd as u64) << 8,
            ) {
                Ok(mut pending) => {
                    break loop {
                        let m = match pending.take() {
                            Some(m) => m,
                            None => sex_pdx::pdx_listen_raw(0),
                        };
                        if m.type_id == 1 && m.caller_pd == SHELL {
                            break m.arg0 == surface;
                        }
                        if is_shell(&m) || is_answer(&m) { mailbox::put(m); }
                    };
                }
                Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
                Err(_) => break false,
            }
        };
        let mut window = Self {
            target: identity.target_pd,
            task: identity.task_id,
            surface,
            region,
            sequence: if combined { 1 } else { 0 },
            size: (w as usize, h as usize),
            fullscreen: false,
            held: [const { None }; 16],
        };
        if !combined {
            // Safe fallback if combined open is refused: surface must be ours
            // before Shell frames it and before text goes to it.
            call(SLOT_DISPLAY, 0xEC, surface, (56u64 << 32) | 200, (400u64 << 32) | 640);
            call(SLOT_SHELL, 0xFA, surface, TITLE_ID, (identity.target_pd as u64) << 8);
            window.show(b"");
            call(SLOT_DISPLAY, lifecycle::OP_APP_PRESENT, surface, 1, 0);
        }
        window
    }
    /// The window's pixel surface, 0x00RRGGBB, row-major at the width you show: the
    /// page Display is not showing, holding the frame shown last, so a program may
    /// repaint only what changed. It holds at least 800 by 600 pixels and enough for the
    /// whole screen; what you don't show is the program's own scratch. Paint, then
    /// [`Window::show_pixels`]; take it again after showing (it is the other page then).
    pub fn pixels(&self) -> &'static mut [u32] {
        let to = self.target();
        // The whole region is painted in place: Display may read it any time.
        if to != sex_pdx::pixel_region::WHOLE { pages::settle(); }
        pages::carry(to);
        pages::page(to)
    }
    /// The page to paint: the one Display is not reading, or the whole region for a
    /// window bigger than a page (a small machine's full-screen window).
    fn target(&self) -> u64 {
        if self.size.0 * self.size.1 > pages::page(0).len() { sex_pdx::pixel_region::WHOLE } else { pages::back() }
    }
    /// True when [`Window::pixels`] and [`Window::frame`] would not wait: Display has
    /// moved to the page shown last. A program with frames to spare (video, games)
    /// can skip a frame instead of waiting for Display to finish its own.
    pub fn ready(&self) -> bool { self.target() == sex_pdx::pixel_region::WHOLE || pages::ready() }
    /// How many pixels [`Window::pixels`] holds, without waiting for Display.
    pub fn room(&self) -> usize { pages::page(self.target()).len() }
    /// The width and height of the window's pixel area, as Shell last reported it
    /// (see [`Event::Resize`]). Pixels shown beyond it are cut off.
    pub fn size(&self) -> (usize, usize) { self.size }
    /// Asks Shell for keys it otherwise keeps (`sex_pdx::app_key::DESKTOP_KEYS`: Tab,
    /// backtick, F1-F10, F12, Scroll Lock, Insert; F11 stays Shell's) and/or numpad marks
    /// (`KEYPAD`: [`Key::keypad`]). Lasts for this run; ask again to change it.
    pub fn want_keys(&self, flags: u64) -> bool {
        sex_pdx::pdx_call_checked(SLOT_SHELL, sex_pdx::app_key::OP_KEYS, flags, 0, 0).is_ok()
    }
    /// The first `width` by `height` pixels of the page Display is not showing, for a
    /// program that paints every pixel of every frame: unlike [`Window::pixels`] it
    /// skips copying the last frame in, so what it holds before painting is older.
    /// Show it with [`Window::show_frame`].
    pub fn frame(&mut self, width: usize, height: usize) -> &mut [u32] {
        let to = self.target();
        if to != sex_pdx::pixel_region::WHOLE { pages::settle(); }
        pages::STALE.store(false, core::sync::atomic::Ordering::Relaxed);
        let page = pages::page(to);
        let n = (width * height).min(page.len());
        &mut page[..n]
    }
    /// Shows the finished [`Window::frame`].
    pub fn show_frame(&mut self, width: usize, height: usize) { self.show_pixels(width, height); }
    /// Shows the first `width` by `height` pixels painted in the window instead of its
    /// text. Display switches to that page; the next [`Window::pixels`] is the other.
    pub fn show_pixels(&mut self, width: usize, height: usize) {
        use core::sync::atomic::Ordering::Relaxed;
        let page = self.target();
        call(SLOT_DISPLAY, sex_pdx::pixel_region::OP, self.surface, ((width as u64) << 32) | height as u64, page);
        pages::FRONT.store(page, Relaxed);
        pages::SURFACE.store(self.surface, Relaxed);
        pages::SHOWN.store(width * height, Relaxed);
        pages::OWED.store(true, Relaxed);
        pages::OWED_SINCE.store(sex_pdx::get_ticks(), Relaxed);
        pages::STALE.store(true, Relaxed);
    }
    /// The name in the window's title bar, up to sixteen characters.
    pub fn title(&mut self, name: &[u8]) {
        let mut bytes = [0u8; 16];
        let n = name.len().min(16);
        bytes[..n].copy_from_slice(&name[..n]);
        let words = (u64::from_le_bytes(bytes[..8].try_into().unwrap()), u64::from_le_bytes(bytes[8..].try_into().unwrap()));
        call(SLOT_DISPLAY, lifecycle::OP_APP_TITLE, self.surface, words.0, words.1);
        // Shell too, for the screen reader, which says it when the window has focus.
        // A full queue loses only the spoken name ("Program" is said instead).
        for _ in 0..100 {
            match pdx_call_checked(SLOT_SHELL, lifecycle::OP_APP_TITLE, self.surface, words.0, words.1) {
                Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
                _ => break,
            }
        }
        sex_pdx::system_stats::set_name(name);
    }
    /// Replaces the window's text. Longer text than the region holds is cut.
    pub fn show(&mut self, text: &[u8]) {
        let text = &text[..text.len().min(sex_pdx::text_region::BYTES as usize)];
        for (i, byte) in text.iter().enumerate() {
            unsafe { core::ptr::write_volatile((self.region as *mut u8).add(i), *byte) };
        }
        self.sequence = self.sequence.wrapping_add(1).max(1);
        let sequence = self.sequence;
        let begin = Request::Begin { sequence, len: text.len(), color: sex_pdx::desktop_style::TEXT };
        let commit = Request::Commit { sequence, hash: hash(text) };
        for request in [begin, Request::Fill { sequence }, commit] {
            let (op, a, b) = request.wire();
            call(SLOT_DISPLAY, op, self.surface, a, b);
        }
    }
    fn event(&mut self, m: &sex_pdx::PdxMessage) -> Option<Event> {
        // Autofill protocol packets belong to its explicit SDK consumer, never
        // to toolkit key handling. Preserve them without formatting arguments.
        if m.caller_pd==SHELL && m.caller_task==SHELL && sex_pdx::autofill::response(m.type_id) {mailbox::put(*m);return None;}
        // Launch receipts belong to their explicit supervisor, not UI dispatch.
        // is_shell excludes these from the UI mailbox scan, so they are stashed once.
        if launch::is_event(m) { mailbox::put(*m); return None; }
        if restricted_status::is_event(m) { mailbox::put(*m); return None; }
        // Another task's answer, taken while this one waited: it looks in the mailbox.
        if pages::told(m) { return None; }
        if is_answer(m) { mailbox::put(*m); return None; }
        if m.caller_pd != SHELL { return None; }
        // Screen sharing answers wait for `screen_share::take`.
        if m.type_id == sex_pdx::screen_share::OP_SHARED { screen_share::receive(m); return None; }
        if m.type_id == 0x202 {
            if let Some((w, h)) = sex_pdx::pixel_region::resize_decode(m.arg0, m.arg1, m.arg2) {
                self.size = (w as usize, h as usize);
                return Some(Event::Resize { width: w as usize, height: h as usize });
            }
            if let Some(enabled) = sex_pdx::fullscreen::decode_state(m.arg0, m.arg1, m.arg2) {
                self.fullscreen = enabled;
                sex_pdx::serial_record!("[app.fullscreen] target={} active={}", self.target, enabled as u8);
                return Some(Event::Resize { width: self.size.0, height: self.size.1 });
            }
        }
        if m.type_id == 0x202 {
            if let Some(p) = sex_pdx::app_pointer::Pointer::decode(m.arg0, m.arg1, m.arg2) { return Some(Event::Pointer(p)); }
            // Game controllers wait for `pad::take` and `pad::get`.
            if let Some(p) = sex_pdx::app_pad::Pad::decode(m.arg0, m.arg1, m.arg2) { pad::receive(p); return None; }
        }
        if m.type_id == sex_pdx::dnd::OP_DROP { return dnd::receive(m); }
        // A context menu's answer (Ruffle).
        if m.type_id == sex_pdx::ruffle::OP_RUFFLE_EVENT { return sex_pdx::ruffle::Event::decode([m.arg0, m.arg1, m.arg2]).map(Event::Menu); }
        // Tray items and notification answers wait for `tray::take` or `next_any`.
        if m.type_id == sex_pdx::program_tray::OP_TRAY_EVENT { tray::receive(m); return None; }
        // Voyeur's questions wait for `search::asked` and `search::activated`.
        if sex_pdx::search::shell_opcode(m.type_id) { search::receive(m); return None; }
        if let Some(on) = sex_pdx::a11y::decode_state(m.type_id, m.arg0, m.arg1) { a11y::told(on); return None; }
        if lifecycle::close_requested(m.type_id, m.caller_pd, [m.arg0, m.arg1, m.arg2], self.target, self.task) { return Some(Event::Close); }
        if m.type_id == 0x202 { if let Some(k) = Key::decode_release(m.arg0, m.arg1, m.arg2) { return Some(Event::KeyUp(k)); } }
        if m.type_id == 0x202 { return Key::decode(m.arg0, m.arg1, m.arg2).map(Event::Key); }
        None
    }
    /// Process one already received message while the application multiplexes
    /// its own nonblocking protocols. Shell input keeps the usual authentication.
    pub fn receive(&mut self, message: &sex_pdx::PdxMessage) -> Option<Event> {
        self.event(message)
    }
    /// The next key or close, waiting for one.
    pub fn next(&mut self) -> Event {
        if let Some(slot) = self.held.iter_mut().find(|e| e.is_some()) { return slot.take().unwrap(); }
        // A worker waiting for Files may take a key meant for this task and leave it in
        // the mailbox, which wakes no one: so sleep only briefly, then look there again.
        loop {
            if let Some(event) = self.poll() { return event; }
            let _ = sex_pdx::sys_wait_self_ticks(MAILBOX_LOOK_TICKS);
        }
    }
    /// Whether Shell has confirmed exclusive display of this window.
    pub fn fullscreen(&self) -> bool { self.fullscreen }

    /// Ask Shell to enter or exit fullscreen. The return value reports request
    /// delivery. Shell publishes actual state with a viewport redraw event.
    pub fn request_fullscreen(&self, enabled: bool) -> bool {
        pdx_call_checked(SLOT_SHELL, sex_pdx::fullscreen::OP_REQUEST, enabled as u64, 0, 0).is_ok()
    }

    /// The next key or close if one is already waiting, otherwise `None` at once.
    /// Button-free pointer moves already queued behind one are folded into the newest, so a
    /// program that draws on each event draws once per burst, not once per move.
    pub fn poll(&mut self) -> Option<Event> {
        let mut event = self.poll_one()?;
        while is_move(&event) {
            match self.poll_one() {
                Some(next) if is_move(&next) => event = next,
                Some(next) => { if let Some(slot) = self.held.iter_mut().find(|e| e.is_none()) { *slot = Some(next); } break; }
                None => break,
            }
        }
        Some(event)
    }
    fn poll_one(&mut self) -> Option<Event> {
        if let Some(slot) = self.held.iter_mut().find(|e| e.is_some()) { return slot.take(); }
        while let Some(m) = mailbox::take(|m|is_shell(m)&&!sex_pdx::autofill::response(m.type_id)) {
            if let Some(event) = self.event(&m) { return Some(event); }
        }
        while let Some(mut m) = sex_pdx::pdx_try_listen_raw(0) {
            let event=self.event(&m);
            if sex_pdx::autofill::response(m.type_id){autofill::erase_message(&mut m);}
            if let Some(event)=event{return Some(event);}
        }
        None
    }
    /// Like [`Window::next`], but gives up after about `ms` milliseconds.
    pub fn next_within(&mut self, ms: u64) -> Option<Event> {
        let end = sex_pdx::get_ticks().saturating_add(ms);
        loop {
            if let Some(e) = self.poll() { return Some(e); }
            let now = sex_pdx::get_ticks();
            // A Voyeur question that came in with the events is answered now, not at `end`.
            if now >= end || search::waiting() { return None; }
            let _ = sex_pdx::sys_wait_self_ticks((end - now).clamp(1, 64));
        }
    }
    /// The next window event or tray event ([`tray::Event`]), waiting for one. For
    /// programs with tray items or notifications with actions; [`Window::next`]
    /// leaves tray events for [`tray::take`].
    pub fn next_any(&mut self) -> Any {
        loop {
            if let Some(t) = tray::take() { return Any::Tray(t); }
            if let Some(e) = self.poll() { return Any::Window(e); }
            if let Some(t) = tray::take() { return Any::Tray(t); }
            let _ = sex_pdx::sys_wait_self_ticks(MAILBOX_LOOK_TICKS);
        }
    }
    /// Ends the program. Nothing it saved is lost: files are on disk once written.
    pub fn close(self) -> ! { launch::exit(0) }
}

/// Only moves with no button held: drags are drawing samples (brush strokes, lasso
/// points) and every one of them is delivered.
fn is_move(e: &Event) -> bool { matches!(e, Event::Pointer(p) if p.kind == sex_pdx::app_pointer::Kind::Move && p.buttons == 0) }

/// What [`Window::next_any`] returns.
pub enum Any { Window(Event), Tray(tray::Event) }

/// Sharing the screen or one window ([`sex_pdx::screen_share`]). The program only
/// asks, right after the person pressed a key or clicked in its window; Shell shows
/// its own picker, and the answer comes later from [`take`]. Pictures are read from
/// [`Bank`] while a share made for this program is on.
pub mod screen_share {
    use sex_pdx::screen_share as s;
    pub use s::{Bank, Frame, Info, MAX_H, MAX_PIXELS, MAX_W, SCREEN, WINDOW};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Event {
        /// The person picked: `kind` is [`SCREEN`] or [`WINDOW`].
        Started { kind: u64, session: u32 },
        /// The person said no (or the ask was not right after a key or click).
        Denied,
        /// Another program is picking or sharing.
        Busy,
        /// The share ended: the person stopped it, or the window went away.
        Stopped { session: u32 },
    }

    static mut EVENTS: [Option<Event>; 4] = [None; 4];

    fn send(arg: u64) -> bool { s::send(sex_pdx::SLOT_SHELL, s::OP_SHARE, [arg, 0, 0]) }
    /// Asks Shell to let the person pick. False when Shell could not be told.
    pub fn ask() -> bool { send(s::ASK) }
    /// This program no longer shares.
    pub fn stop() -> bool { send(s::STOP) }

    pub(crate) fn receive(m: &sex_pdx::PdxMessage) {
        let e = match m.arg0 {
            s::STARTED => Event::Started { kind: m.arg1, session: m.arg2 as u32 },
            s::DENIED => Event::Denied,
            s::BUSY => Event::Busy,
            s::STOPPED => Event::Stopped { session: m.arg2 as u32 },
            _ => return,
        };
        let q = unsafe { &mut *core::ptr::addr_of_mut!(EVENTS) };
        match q.iter_mut().find(|e| e.is_none()) { Some(slot) => *slot = Some(e), None => { q.rotate_left(1); q[3] = Some(e); } }
    }
    /// The oldest answer not yet taken.
    pub fn take() -> Option<Event> {
        let q = unsafe { &mut *core::ptr::addr_of_mut!(EVENTS) };
        let e = q[0].take();
        q.rotate_left(1);
        e
    }
    /// The bank, mapped read-only.
    pub fn bank() -> Option<Bank> {
        #[cfg(target_os = "none")]
        { Bank::open_reader() }
        #[cfg(not(target_os = "none"))]
        { None }
    }
}

/// Context menus (Ruffle, [`sex_pdx::ruffle`]): the one right-click menu of SexOS.
/// Build a [`menu::Menu`], anchor it where the person right-clicked (or at the
/// caret for the Menu key and Shift+F10) and [`menu::show`] it. The system draws
/// it above every window in the shared look, with the program's accent colour,
/// and keeps it on screen; the answer comes back as [`Event::Menu`]. A menu is
/// shown only right after the person clicked or pressed a key in the window.
///
/// ```ignore
/// let mut m = menu::Menu::new().at(menu::Anchor::point(x, y)).accent(0xD6336C);
/// m.item(CUT, "Cut").icon(menu::icon::CUT).hint("Ctrl+X").enabled(has_selection);
/// m.item(COPY, "Copy").icon(menu::icon::COPY).hint("Ctrl+C");
/// m.separator(menu::TOP);
/// let more = m.submenu(menu::TOP, "Transform").index();
/// m.child(more, UPPER, "Make Upper Case");
/// menu::show(&mut m);
/// // later: Event::Menu(menu::Event::Chosen { id, .. }) => run(id)
/// ```
pub mod menu {
    pub use sex_pdx::ruffle::{icon, Anchor, Event, Menu, Row, DANGER, DEFAULT, DISABLED, TOP};
    use sex_pdx::ruffle as rf;

    static mut NEXT: u32 = 1;

    fn send(w: [u64; 3]) -> bool {
        for _ in 0..1000 {
            match sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, rf::OP_RUFFLE, w[0], w[1], w[2]) {
                Ok(_) => return true,
                Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
                Err(_) => return false,
            }
        }
        false
    }

    /// Shows `m` (anchor in the window's pixel area) and returns its token, the
    /// one [`Event::token`] carries back; 0 when it could not be sent. A menu still
    /// showing from this program is replaced.
    pub fn show(m: &mut Menu) -> u32 {
        let token = unsafe {
            let t = NEXT;
            NEXT = NEXT.wrapping_add(1).max(1);
            t
        };
        m.token = token;
        m.finish();
        if !m.valid() { return 0; }
        if rf::calls(m, send) { token } else { 0 }
    }

    /// Takes back the menu shown with `token`, if it still shows.
    pub fn close(token: u32) -> bool { send(rf::close_call(token)) }
}

/// Tray items and notification actions (slice S2): a program puts a small item
/// in the panel, with a tooltip and a menu, and posts notifications with up to
/// three buttons and an inline reply field. The Shell tells the program what
/// was clicked, chosen or replied as [`tray::Event`]s ([`Window::next_any`], or
/// [`tray::take`] after [`Window::next`]). See [`sex_pdx::program_tray`].
pub mod tray {
    use sex_pdx::program_tray as pt;
    pub use pt::{GONE_CLOSED, GONE_EXPIRED, GONE_REPLACED, MAX_ACTIONS, MAX_ROWS, REPLY_MAX};

    /// A reply typed into a notification's field.
    pub type Reply = pt::Line<{ pt::REPLY_MAX }>;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Event {
        /// Item `item` (it has no menu) was clicked.
        Activated { item: u8 },
        /// Row `row` of item `item`'s menu was chosen.
        MenuChosen { item: u8, row: u8 },
        /// Button `action` of the notification posted with `tag` was pressed.
        NotificationAction { tag: u32, action: u8 },
        /// Text was replied to the notification posted with `tag`.
        NotificationReply { tag: u32, text: Reply },
        /// The notification went away unanswered (`GONE_CLOSED`, `GONE_EXPIRED`, `GONE_REPLACED`).
        NotificationGone { tag: u32, why: u8 },
    }

    const QUEUE: usize = 8;
    static mut EVENTS: [Option<Event>; QUEUE] = [None; QUEUE];
    static mut REPLY: pt::ReplyAssembler = pt::ReplyAssembler::new();

    fn send(op: u64, w: [u64; 3]) -> bool {
        for _ in 0..1000 {
            match sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, op, w[0], w[1], w[2]) {
                Ok(_) => return true,
                Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
                Err(_) => return false,
            }
        }
        false
    }

    /// Adds item `id` (0 or 1) to the panel, or replaces it: up to three
    /// characters on a tile of `colour` (0xRRGGBB), a tooltip of up to 32
    /// characters, and up to eight menu rows of 16 characters. An item with
    /// no rows tells [`Event::Activated`] when clicked.
    pub fn add(id: u8, label: &[u8], colour: u32, tooltip: &[u8], menu: &[&[u8]]) -> bool {
        pt::item_calls(id, label, colour, tooltip, menu, |w| send(pt::OP_TRAY_ITEM, w))
    }
    /// Takes item `id` out of the panel. Items also go when the program ends.
    pub fn remove(id: u8) -> bool { send(pt::OP_TRAY_ITEM, pt::ItemMsg::Remove { id }.wire()) }

    /// Posts a notification through Bell ([`sex_pdx::notify::post`]) with up to three
    /// buttons and, when `reply` holds the field's hint (e.g. `b"Reply"`), an inline
    /// reply field. The answer comes back with `tag`. Bell's mute and per-program
    /// rules still apply; a dropped notification is never answered.
    pub fn notify_with_actions(tag: u32, summary: &[u8], body: &[u8], urgency: u8, actions: &[&[u8]], reply: Option<&[u8]>) -> bool {
        pt::actions_calls(tag, actions, reply, |w| send(pt::OP_NOTIFY_ACTIONS, w)) && sex_pdx::notify::post(summary, body, urgency)
    }

    /// The oldest tray event not yet taken.
    pub fn take() -> Option<Event> {
        let q = unsafe { &mut *core::ptr::addr_of_mut!(EVENTS) };
        let e = q[0].take()?;
        q.copy_within(1.., 0);
        q[QUEUE - 1] = None;
        Some(e)
    }

    fn put(e: Event) {
        let q = unsafe { &mut *core::ptr::addr_of_mut!(EVENTS) };
        // A full queue loses the newest; read events often.
        if let Some(slot) = q.iter_mut().find(|s| s.is_none()) { *slot = Some(e); }
    }

    /// An `OP_TRAY_EVENT` from the Shell.
    pub(crate) fn receive(m: &sex_pdx::PdxMessage) {
        let Some(e) = pt::Event::decode(m.arg0, m.arg1, m.arg2) else { return };
        match e {
            pt::Event::Activated { item } => put(Event::Activated { item }),
            pt::Event::Menu { item, row } => put(Event::MenuChosen { item, row }),
            pt::Event::Action { tag, action } => put(Event::NotificationAction { tag, action }),
            pt::Event::Gone { tag, why } => put(Event::NotificationGone { tag, why }),
            pt::Event::Reply { .. } => {
                let r = unsafe { &mut *core::ptr::addr_of_mut!(REPLY) };
                if let Some((tag, text)) = r.push(e) { put(Event::NotificationReply { tag, text }); }
            }
        }
    }
}

/// Answering Voyeur, the system search ([`sex_pdx::search`]): a program that
/// holds something worth finding (Loom's file index, Kaleidoscope's history)
/// registers once, then answers each query from what it already holds. The
/// Shell sends it the query text and nothing else. Queries and chosen results
/// arrive with the window's events and wait here; read them each turn of the
/// program's loop (a loop that waits in [`Window::next_within`] answers within
/// its wait).
pub mod search {
    use sex_pdx::search as wire;
    pub use wire::{Record, ACTION_COPY, ACTION_OPEN, ACTION_OPEN_WITH, ACTION_REVEAL, KIND_BOOKMARK, KIND_CONTENT, KIND_FILE, KIND_HISTORY, RESULTS_MAX};

    static mut READER: wire::QueryReader = wire::QueryReader::new();
    /// A whole query not yet answered (its ticket), 0 for none.
    static mut ASKED: u32 = 0;
    static mut CHOSEN: [Option<(u8, u64)>; 4] = [None; 4];
    static mut ID: u8 = 0;

    fn send(p: wire::Packet) -> bool {
        for _ in 0..1000 {
            match sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, p.opcode, p.args[0], p.args[1], p.args[2]) {
                Ok(_) => return true,
                Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
                Err(_) => return false,
            }
        }
        false
    }
    /// Offers this program as a provider named `name` (up to 16 characters),
    /// answering with the result kinds in `kinds` (`KIND_*`).
    pub fn register(name: &str, kinds: &[u8]) -> bool {
        let bits = kinds.iter().fold(0u16, |b, &k| b | 1u16.checked_shl(k as u32).unwrap_or(0));
        wire::Registration::new(name, bits).is_some_and(|r| send(r.wire()))
    }
    /// A query or a chosen result is waiting to be read.
    pub fn waiting() -> bool { unsafe { ASKED != 0 || (*core::ptr::addr_of!(CHOSEN))[0].is_some() } }
    /// True once the Shell took the registration.
    pub fn registered() -> bool { unsafe { ID != 0 } }
    /// The query to answer now, if one came: (ticket, text). A newer query
    /// replaces one not yet answered; a cancelled one goes.
    pub fn asked() -> Option<(u32, alloc::string::String)> {
        unsafe {
            let ticket = core::mem::take(&mut *core::ptr::addr_of_mut!(ASKED));
            (ticket != 0).then(|| (ticket, alloc::string::String::from((*core::ptr::addr_of!(READER)).query())))
        }
    }
    /// Answers query `ticket` with up to [`RESULTS_MAX`] results.
    pub fn answer(ticket: u32, records: &[Record]) -> bool {
        let mut out = [wire::Packet { opcode: 0, args: [0; 3] }; wire::ANSWER_PACKETS];
        let n = wire::answer_packets(ticket, records, &mut out);
        out[..n].iter().all(|p| send(*p))
    }
    /// A result of ours the user chose: (action, key).
    pub fn activated() -> Option<(u8, u64)> {
        let q = unsafe { &mut *core::ptr::addr_of_mut!(CHOSEN) };
        let e = q[0].take()?;
        q.rotate_left(1);
        Some(e)
    }
    pub(crate) fn receive(m: &sex_pdx::PdxMessage) {
        let p = wire::Packet { opcode: m.type_id, args: [m.arg0, m.arg1, m.arg2] };
        unsafe {
            if let Some(ticket) = (*core::ptr::addr_of_mut!(READER)).accept(p) { ASKED = ticket; }
            else if let Some(ticket) = wire::decode_cancel(p) { if ASKED == ticket { ASKED = 0; } }
            else if let Some((_, _, action, key)) = wire::decode_activate(p) {
                let q = &mut *core::ptr::addr_of_mut!(CHOSEN);
                if let Some(slot) = q.iter_mut().find(|s| s.is_none()) { *slot = Some((action, key)); }
            }
            else if let Some((id, status)) = wire::decode_registered(p) {
                if status == wire::Status::Ok { ID = id; }
                sex_pdx::serial_record!("[app.search.registered] id={} status={:?}", id, status);
            }
        }
    }
}

/// Files in the program's own folder. Paths are relative to it; `..` is refused.
///
/// The functions that take a `Window` keep the keys and closes that arrive while they
/// wait for it. Those in [`files::direct`] need no window: any task of the program may
/// call them, and what arrives meanwhile waits in the [`mailbox`] for its owner. One
/// request is in flight at a time per program; others wait their turn.
/// Starting other programs, and opening files in the program for their type. A run
/// started here gets only grants this run holds; Shell reports it started, was refused,
/// or ended (see [`sex_pdx::launch`]).
/// The screen reader ([`sex_pdx::a11y`]): a program asks Shell once whether one is on,
/// and sends its accessibility tree only while Shell says so. Toolkits (Weft) do this.
pub mod a11y {
    use core::sync::atomic::{AtomicU8, Ordering};
    use sex_pdx::a11y as wire;
    /// 0: not asked, 1: asked (no answer yet, or off), 2: on.
    static STATE: AtomicU8 = AtomicU8::new(0);
    /// Set when Shell's answer changes; taken by [`changed`].
    static CHANGED: AtomicU8 = AtomicU8::new(0);
    pub(crate) fn told(on: bool) {
        let new = if on { 2 } else { 1 };
        if STATE.swap(new, Ordering::AcqRel) != new { CHANGED.store(1, Ordering::Release); }
    }
    /// Asks Shell whether a screen reader is on; its answers come with the window's
    /// events (read with [`on`] and [`changed`]).
    pub fn ask() {
        let _ = STATE.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire);
        let [a, b, c] = wire::ask();
        let _ = send(a, b, c);
    }
    /// True once [`ask`] was called.
    pub fn asked() -> bool { STATE.load(Ordering::Acquire) != 0 }
    /// True while a screen reader is on (Shell said so).
    pub fn on() -> bool { STATE.load(Ordering::Acquire) == 2 }
    /// True once after Shell's answer changed.
    pub fn changed() -> bool { CHANGED.swap(0, Ordering::AcqRel) != 0 }
    /// Sends one encoded tree update to Shell, if a reader is on. False if it could not.
    pub fn send_update(bytes: &[u8]) -> bool {
        if !on() || bytes.len() > wire::MAX_UPDATE { return false; }
        wire::pieces(bytes).all(|[a, b, c]| send(a, b, c))
    }
    fn send(a: u64, b: u64, c: u64) -> bool {
        for _ in 0..1000 {
            match sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, wire::OP_A11Y, a, b, c) {
                Ok(_) => return true,
                Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
                Err(_) => return false,
            }
        }
        false
    }
}

/// Drag and drop between programs ([`sex_pdx::dnd`]).
pub mod dnd {
    use super::{files, Event, Window};
    use sex_pdx::dnd as d;
    static mut INCOMING: Option<d::Payload> = None;
    static mut DROPPED: d::Payload = d::Payload::new(0, 0, 0);
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Error { Files(files::Error), TooLong, Shell }
    /// The bytes of the last [`Event::Drop`].
    pub fn dropped() -> &'static [u8] { unsafe { (*core::ptr::addr_of!(DROPPED)).as_bytes() } }
    pub(crate) fn receive(m: &sex_pdx::PdxMessage) -> Option<Event> {
        let incoming = unsafe { &mut *core::ptr::addr_of_mut!(INCOMING) };
        match d::Message::decode([m.arg0, m.arg1, m.arg2])? {
            d::Message::Begin { kind, len, extra } => { *incoming = Some(d::Payload::new(kind, len, extra)); None }
            d::Message::Data { offset, count, bytes } => {
                if let Some(p) = incoming.as_mut() { if !p.take(offset, count, &bytes) { *incoming = None; } }
                None
            }
            d::Message::End => {
                let p = incoming.take().filter(|p| p.valid())?;
                let (x, y) = d::position(p.extra);
                unsafe { *core::ptr::addr_of_mut!(DROPPED) = p; }
                Some(Event::Drop { kind: p.kind, x, y })
            }
            d::Message::Done { target } => Some(Event::DragEnded { target }),
            d::Message::Cancel => { *incoming = None; None }
        }
    }
    fn send(message: d::Message) -> Result<(), Error> {
        let [a, b, c] = message.wire();
        for _ in 0..200 {
            match sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, d::OP_DRAG, a, b, c) {
                Ok(_) => return Ok(()),
                Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
                Err(_) => return Err(Error::Shell),
            }
        }
        Err(Error::Shell)
    }
    fn start(kind: u8, payload: &[u8], ticket: u64) -> Result<(), Error> {
        if payload.is_empty() || payload.len() > d::MAX_BYTES { return Err(Error::TooLong); }
        send(d::Message::Begin { kind, len: payload.len(), extra: ticket })?;
        for piece in d::pieces(payload) { send(piece)?; }
        Ok(())
    }
    /// Starts dragging a file this run holds (`@/path`, or a name in its own folder).
    /// Call it while the left button is down in the window; Shell carries the drag to
    /// wherever the person lets go, and [`Event::DragEnded`] says where it went.
    pub fn drag_file(window: &mut Window, path: &[u8]) -> Result<(), Error> {
        let mut abs = [0u8; d::MAX_BYTES];
        let (ticket, n) = files::offer(window, path, &mut abs).map_err(Error::Files)?;
        start(d::FILE, &abs[..n], ticket as u64)
    }
    /// Starts dragging a piece of text (up to [`sex_pdx::dnd::MAX_BYTES`] bytes).
    pub fn drag_text(text: &str) -> Result<(), Error> { start(d::TEXT, text.as_bytes(), 0) }
    /// Takes back a drag before the button comes up.
    pub fn cancel() { let _ = send(d::Message::Cancel); }
}

pub mod restricted_status;

/// The system clipboard, shared with every program and Quil, through Shell
/// ([`sex_pdx::program_clipboard`]). Shell takes a copy or a paste only while this
/// window has focus and right after the person pressed a key or clicked in it, so call
/// these from the handler of the key or click that asked (Ctrl+C, Ctrl+V, a menu).
pub mod clipboard {
    use super::{Event, Window, SHELL};
    use sex_pdx::program_clipboard as pc;
    static mut TEXT: pc::Text = pc::Text::new();
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Error {
        /// The clipboard is empty.
        Empty,
        /// Not the focused window, or not right after a key or click in it.
        Denied,
        /// Another transfer was under way: try again.
        Busy,
        /// More than [`sex_pdx::program_clipboard::MAX_BYTES`], or a garbled answer.
        Invalid,
        /// Shell did not answer, or the window was asked to close meanwhile.
        Shell,
    }
    fn send(m: pc::Message) -> Result<(), Error> {
        let [a, b, c] = m.wire();
        for _ in 0..200 {
            match sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, pc::OP_CLIP, a, b, c) {
                Ok(_) => return Ok(()),
                Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
                Err(_) => return Err(Error::Shell),
            }
        }
        Err(Error::Shell)
    }
    fn status(s: u8) -> Result<(), Error> {
        match s { pc::OK => Ok(()), pc::EMPTY => Err(Error::Empty), pc::DENIED => Err(Error::Denied), pc::BUSY => Err(Error::Busy), _ => Err(Error::Invalid) }
    }
    /// Shell's answers, until `done` says the transfer is over. Keys and clicks that
    /// arrive meanwhile wait in the window for later.
    fn answers(window: &mut Window, mut done: impl FnMut(pc::Message) -> Option<Result<(), Error>>) -> Result<(), Error> {
        let mut end = sex_pdx::get_ticks().saturating_add(2_000);
        loop {
            while let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
                if m.type_id == pc::OP_CLIPPED && m.caller_pd == SHELL {
                    let Some(answer) = pc::Message::decode([m.arg0, m.arg1, m.arg2]) else { return Err(Error::Invalid) };
                    if let Some(r) = done(answer) { return r; }
                    end = sex_pdx::get_ticks().saturating_add(2_000);
                    continue;
                }
                if let Some(event) = window.event(&m) {
                    let close = matches!(event, Event::Close);
                    if let Some(slot) = window.held.iter_mut().find(|e| e.is_none()) { *slot = Some(event); }
                    if close { return Err(Error::Shell); }
                }
            }
            if sex_pdx::get_ticks() >= end { return Err(Error::Shell); }
            let _ = sex_pdx::sys_wait_self_ticks(2);
        }
    }
    /// Puts `text` on the clipboard.
    pub fn copy(window: &mut Window, text: &str) -> Result<(), Error> {
        let bytes = text.as_bytes();
        if bytes.is_empty() || bytes.len() > pc::MAX_BYTES { return Err(Error::Invalid); }
        send(pc::Message::Copy { len: bytes.len() })?;
        for piece in pc::pieces(bytes) { send(piece)?; }
        send(pc::Message::End { hash: pc::hash(bytes) })?;
        answers(window, |m| match m { pc::Message::Done { status: s } => Some(status(s)), _ => None })
    }
    /// The text on the clipboard. It stays readable until the next paste.
    pub fn paste(window: &mut Window) -> Result<&'static str, Error> {
        let text = unsafe { &mut *core::ptr::addr_of_mut!(TEXT) };
        text.erase();
        send(pc::Message::Paste)?;
        let mut hash = None;
        answers(window, |m| match m {
            pc::Message::Begin { len } => { text.begin(len); None }
            pc::Message::Data { offset, count, bytes } => if text.take(offset, count, &bytes) { None } else { Some(Err(Error::Invalid)) },
            pc::Message::End { hash: h } => { hash = Some(h); Some(Ok(())) }
            pc::Message::Done { status: s } => Some(status(s).and(Err(Error::Invalid))),
            _ => Some(Err(Error::Invalid)),
        })?;
        let bytes = text.finish(hash.ok_or(Error::Invalid)?).ok_or(Error::Invalid)?;
        core::str::from_utf8(bytes).map_err(|_| Error::Invalid)
    }
}

pub mod launch {
    use super::{files, mailbox, SHELL};
    use sex_pdx::launch as l;
    pub use l::Event;
    use sex_pdx::program_store as store;

    pub(crate) fn is_event(m: &sex_pdx::PdxMessage) -> bool { m.caller_pd == SHELL && m.caller_task == SHELL && m.type_id == l::OP_EVENT }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Error {
        /// Files refused: no such program, or a grant this run does not hold (a `files` code).
        Files(files::Error),
        /// No program opens files of this type.
        NoProgram,
        /// Shell could not be asked.
        Shell,
    }
    /// Starts `/bin/NAME` (or `@/path` of a program file this run holds) with `args`.
    /// `network` only works for a run that has the network. Events for it carry `cookie`.
    /// Call from the program's main task; launch/control requests are run-scoped.
    pub fn run(name: &[u8], args: &[u8], network: bool, cookie: u32) -> Result<(), Error> {
        start(name, args, if network { store::RUN_NETWORK } else { 0 }, cookie)
    }
    /// Like [`run`], for a helper the person never sees: no window on any workspace.
    pub fn run_hidden(name: &[u8], args: &[u8], cookie: u32) -> Result<(), Error> { start(name, args, store::RUN_HIDDEN, cookie) }
    /// [`run`] or [`run_hidden`], chosen at run time: `network` asks for the network
    /// (refused unless this run has it), `hidden` gives the run no window on screen.
    pub fn run_with(name: &[u8], args: &[u8], network: bool, hidden: bool, cookie: u32) -> Result<(), Error> {
        start(name, args, if network { store::RUN_NETWORK } else { 0 } | if hidden { store::RUN_HIDDEN } else { 0 }, cookie)
    }
    /// Asks Shell to start a run Files already prepared (its `ticket`), as [`run_with`] does.
    pub fn start_ticket(ticket: u32, network: bool, hidden: bool, cookie: u32) -> Result<(), Error> {
        let flags = if network { store::RUN_NETWORK } else { 0 } | if hidden { store::RUN_HIDDEN } else { 0 };
        sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, l::OP_LAUNCH, ticket as u64, flags, cookie as u64).map_err(|_| Error::Shell)?;
        Ok(())
    }
    fn start(name: &[u8], args: &[u8], flags: u64, cookie: u32) -> Result<(), Error> {
        let mut path = [0u8; 64];
        let path: &[u8] = if name.first() == Some(&b'@') { name }
            else { let n = l::bin_path(name, &mut path).ok_or(Error::Files(sex_pdx::fs::NAME))?; &path[..n] };
        let ticket = files::direct::prepare(path, args).map_err(Error::Files)?;
        sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, l::OP_LAUNCH, ticket as u64, flags, cookie as u64).map_err(|_| Error::Shell)?;
        Ok(())
    }
    /// Opens the file at absolute `path` in the program for its type, handing it only
    /// that file. This run must hold `path` itself.
    pub fn open(path: &[u8], cookie: u32) -> Result<(), Error> {
        let program = l::program_for(path).ok_or(Error::NoProgram)?;
        let mut args = [0u8; sex_pdx::fs::ARGS_MAX];
        let n = l::open_args(path, &mut args).ok_or(Error::Files(sex_pdx::fs::NAME))?;
        run(program, &args[..n], false, cookie)
    }
    /// Ends the run started with `cookie`.
    pub fn kill(cookie: u32) { let _ = sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, l::OP_KILL, cookie as u64, 0, 0); }
    /// The next event for `cookie` if one has come, without waiting.
    pub fn poll(cookie: u32) -> Option<Event> { poll_where(|c| c == cookie) }
    /// The next event for a cookie `wanted` accepts, without waiting (for a starter
    /// following several runs, as `sex_std`'s `std::process` does).
    pub fn poll_where(wanted: impl Fn(u32) -> bool) -> Option<Event> {
        let mine = |m: &sex_pdx::PdxMessage| is_event(m) && Event::decode(m.type_id, [m.arg0, m.arg1, m.arg2]).is_some_and(|e| wanted(e.cookie()));
        if let Some(m) = mailbox::take(mine) { return Event::decode(m.type_id, [m.arg0, m.arg1, m.arg2]); }
        while let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
            if mine(&m) { return Event::decode(m.type_id, [m.arg0, m.arg1, m.arg2]); }
            // Keys, closes and others' answers wait for their owners.
            mailbox::put(m);
        }
        None
    }
    /// Waits for the next event for `cookie`.
    pub fn wait(cookie: u32) -> Event {
        loop {
            if let Some(e) = poll(cookie) { return e; }
            let _ = sex_pdx::sys_wait_self_ticks(4);
        }
    }
    /// Ends this run with `status`, telling whoever started it.
    pub fn exit(status: u32) -> ! {
        report(status);
        sex_pdx::task_finish(status as u64)
    }
    /// Tells Shell how this run ends, waiting out a full queue for a while.
    pub fn report(status: u32) {
        for _ in 0..200 {
            match sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, l::OP_EXIT, status as u64, 0, 0) {
                Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
                _ => return,
            }
        }
    }
}

pub mod files {
    use super::{is_answer, is_shell, mailbox, Window, FILES};
    use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use sex_pdx::fs as w;
    use sex_pdx::memory_region::{QUERY_VIEW, READ, WRITE};

    pub type Error = u8;
    pub use w::{message, NOT_FOUND};

    fn region() -> Result<&'static mut [u8], Error> {
        direct::restricted::region_ready()?;
        let mut at = REGION_AT.load(Ordering::Relaxed);
        if at == 0 {
            at = sex_pdx::memory_region_view(w::CLIENT_SLOT, 0, w::REGION_BYTES as u64, QUERY_VIEW | READ | WRITE).map_err(|_| w::UNAVAILABLE)?.virtual_address;
            REGION_AT.store(at, Ordering::Relaxed);
        }
        Ok(unsafe { core::slice::from_raw_parts_mut(at as *mut u8, w::REGION_BYTES) })
    }
    /// The region's address, asked once: it is this run's for the run's whole life.
    static REGION_AT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    /// What Files last said about `path`, if nothing has changed since: no call at all.
    fn cached(path: &[u8]) -> Option<direct::Stat> {
        direct::restricted::region_ready().ok()?;
        let at = region().ok()?.as_ptr() as usize;
        let cache = unsafe { core::slice::from_raw_parts((at + w::CACHE_AT) as *const u8, w::CACHE_BYTES) };
        let (dir, size, modified, id) = w::stat_cache::read(cache, path)?;
        Some(direct::Stat { dir, size, modified, id })
    }
    /// Held while a request owns the shared region, from writing the path to reading the
    /// answer.
    static BUSY: AtomicBool = AtomicBool::new(false);
    struct Turn;
    impl Turn {
        fn take() -> Turn {
            while BUSY.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() { sex_pdx::sys_yield(); }
            Turn
        }
    }
    impl Drop for Turn { fn drop(&mut self) { BUSY.store(false, Ordering::Release); } }
    static SEQ: AtomicU32 = AtomicU32::new(0);
    /// The value Files sent with the last refusal (a package report's length).
    static REFUSED_VALUE: AtomicU32 = AtomicU32::new(0);
    /// Where keys and closes that arrive during a request go.
    type Hold<'a> = Option<&'a mut Window>;

    /// Shell tells Files where a new run lives just as the run starts, so a first request
    /// can beat it there. A refusal is retried briefly; a program never bound stays refused.
    /// `fill` writes the data area before the request goes; `take` reads it after the answer.
    fn exchange<R>(hold: Hold, kind: u8, path: &[u8], offset: u64, length: u64,
                   fill: impl Fn(&mut [u8]), take: impl FnOnce(u32, &[u8]) -> R) -> Result<R, Error> {
        exchange_tries(hold, kind, path, offset, length, 50, fill, take)
    }
    /// As `exchange`, asking again at most `retries` times while Files says DENIED (a
    /// lock another program holds). A refusal that stands is asked once (`retries` 0).
    #[allow(clippy::too_many_arguments)]
    fn exchange_tries<R>(mut hold: Hold, kind: u8, path: &[u8], offset: u64, length: u64, retries: u32,
                   fill: impl Fn(&mut [u8]), take: impl FnOnce(u32, &[u8]) -> R) -> Result<R, Error> {
        if path.len() > w::PATH_BYTES { return Err(w::NAME); }
        let _turn = Turn::take();
        let mut tries = 0;
        let mut starting: Option<(u64, u32)> = None;
        loop {
            let region = region()?;
            region[..path.len()].copy_from_slice(path);
            fill(&mut region[w::PATH_BYTES..]);
            match once(&mut hold, kind, path.len(), offset, length) {
                Err(w::DENIED) if tries < retries => { tries += 1; for _ in 0..20 { sex_pdx::sys_yield(); } }
                // The run started before Shell's bind reached Files: wait for it, by time and
                // not by a count, since on a quiet core a yield returns at once.
                Err(w::STARTING) if kind == w::ARGS => {
                    let (since, round) = starting.get_or_insert((sex_pdx::get_ticks(), 0));
                    if sex_pdx::get_ticks().saturating_sub(*since) > STARTING_WAIT_TICKS {
                        sex_pdx::serial_record!("[files.client.starting.timeout] kind={}", kind);
                        return Err(w::DENIED);
                    }
                    *round += 1;
                    crate::thread::pause(*round);
                }
                Ok(value) => return Ok(take(value, &region[w::PATH_BYTES..])),
                Err(e) => return Err(e),
            }
        }
    }
    /// How long a request waits for its just-started run's bind (`w::STARTING`).
    const STARTING_WAIT_TICKS: u64 = 5_000;
    fn mine(m: &sex_pdx::PdxMessage, seq: u32) -> bool {
        m.type_id == 1 && m.caller_pd == FILES && w::decode_reply(m.arg0).is_some_and(|r| r.0 == seq)
    }
    /// Requests that change nothing, so they can be sent again after Files restarts.
    fn idempotent(kind: u8) -> bool {
        // A handle does not outlive Files' run, so one of these sent again after a
        // restart is answered `BAD_HANDLE`: the right answer.
        matches!(kind & !w::AT, w::STAT | w::LIST | w::READ | w::STATFS | w::ARGS | w::PING | w::READ_IO_STATS)
    }
    /// One request, answered before it returns. A busy or restarting Files refuses with
    /// not-ready, and the call waits for it as before. When Files restarts after taking
    /// the request, the kernel answers `PEER_RESTARTED`: a request that changes nothing is
    /// sent again (a few times at most); any other fails as unavailable, since the old
    /// run may or may not have done it.
    fn once(hold: &mut Hold, kind: u8, path_len: usize, offset: u64, length: u64) -> Result<u32, Error> {
        let mut restarts = 0u32;
        loop {
            match once_attempt(hold, kind, path_len, offset, length) {
                Err(Restarted) if idempotent(kind) && restarts < 4 => restarts += 1,
                Err(Restarted) => return Err(w::UNAVAILABLE),
                Ok(answer) => return answer,
            }
        }
    }
    struct Restarted;
    #[inline(never)]
    fn once_attempt(hold: &mut Hold, kind: u8, path_len: usize, offset: u64, length: u64) -> Result<Result<u32, Error>, Restarted> {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed).wrapping_add(1) & 0xFF_FFFF;
        let r = w::Request { seq, kind, path_len: path_len as u16, offset, length };
        let a = r.args();
        // Waits for the answer in the same kernel entry, which usually brings it back in
        // registers; Files runs next.
        let mut first = loop {
            match sex_pdx::ipc_recv::pdx_call_recv(sex_pdx::SLOT_STORAGE, w::OP, a[0], a[1], a[2]) {
                Ok(m) => break m,
                Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
                Err(_) => return Ok(Err(w::UNAVAILABLE)),
            }
        };
        // The main task sleeps until its inbox has something (or briefly, to see the
        // mailbox); a worker cannot sleep that way, so it looks, and lets others run.
        let worker = crate::thread::is_worker();
        let mut idle = 0u32;
        loop {
            let m = match first.take().or_else(|| mailbox::take(|m| mine(m, seq) || sex_pdx::ipc_recv::is_peer_restarted(m, FILES))) {
                Some(m) => m,
                None => match sex_pdx::pdx_try_listen_raw(0) {
                    Some(m) => { idle = 0; m }
                    // Another task may move this answer into the mailbox meanwhile,
                    // which wakes no one: the main task sleeps briefly and looks again.
                    None if !worker => { let _ = sex_pdx::sys_wait_self_ticks(super::MAILBOX_LOOK_TICKS); continue; }
                    None => { idle += 1; crate::thread::pause(idle); continue; }
                },
            };
            if mine(&m, seq) {
                let (_, status, value) = w::decode_reply(m.arg0).unwrap_or((0, w::INVALID, 0));
                if status != w::OK { REFUSED_VALUE.store(value, Ordering::Relaxed); }
                return Ok(if status == w::OK { Ok(value) } else { Err(status) });
            }
            // Files restarted after taking this request: the old run's answer never comes.
            if sex_pdx::ipc_recv::is_peer_restarted(&m, FILES) { return Err(Restarted); }
            if is_answer(&m) { mailbox::put(m); continue; }
            match hold {
                Some(window) => if let Some(event) = window.event(&m) {
                    if let Some(slot) = window.held.iter_mut().find(|e| e.is_none()) { *slot = Some(event); }
                },
                None => if is_shell(&m) { mailbox::put(m) },
            }
        }
    }
    /// A package request (`sex_pdx::package`: `op` is INSTALL, SEARCH, ...), for a run the
    /// person started with `run +pkg`; any other run is refused. Returns Files' status and
    /// its report, refused or not: lines of text, and lines starting with
    /// `sex_pdx::package::MACHINE` that hold URLs. Paths are inside this program's folder.
    pub fn package(window: &mut Window, op: u64, arg: &[u8], length: u64) -> (Error, alloc::vec::Vec<u8>) {
        if arg.len() > w::PATH_BYTES { return (w::NAME, alloc::vec::Vec::new()); }
        let _turn = Turn::take();
        let region = match region() { Ok(r) => r, Err(e) => return (e, alloc::vec::Vec::new()) };
        region[..arg.len()].copy_from_slice(arg);
        REFUSED_VALUE.store(0, Ordering::Relaxed);
        let (status, n) = match once(&mut Some(window), sex_pdx::package::KIND, arg.len(), op, length) {
            Ok(n) => (w::OK, n),
            Err(e) => (e, REFUSED_VALUE.load(Ordering::Relaxed)),
        };
        let n = (n as usize).min(w::CACHE_AT - w::PATH_BYTES);
        (status, region[w::PATH_BYTES..w::PATH_BYTES + n].to_vec())
    }
    /// The words typed after the program's name, if it was started with any.
    pub fn args<'a>(window: &mut Window, out: &'a mut [u8; w::ARGS_MAX]) -> &'a [u8] {
        let n = direct::args_into(Some(window), out);
        &out[..n]
    }
    /// Reads up to `out.len()` bytes of the file from its start.
    pub fn read(window: &mut Window, path: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        read_at(window, path, 0, out)
    }
    /// File-payload device I/O caused by this run's READ requests, excluding metadata.
    /// A new run or Files restart resets the counters. This does not bypass any
    /// cache and does not report other clients' I/O or hardware cache misses.
    pub fn read_io_stats(window: &mut Window) -> Result<w::ReadIoStats, Error> {
        exchange(Some(window), w::READ_IO_STATS, b"", 0, 0, |_| {}, |n, data| {
            w::ReadIoStats::decode(data.get(..n as usize).unwrap_or(&[])).ok_or(w::INVALID)
        })?
    }
    /// Every bound program run as Files sees it (`sex_pdx::fs::runs` entries), copied
    /// into `out`; returns the length. Paths only if this run holds the whole filesystem.
    pub fn runs(window: &mut Window, out: &mut [u8]) -> Result<usize, Error> {
        exchange(Some(window), w::RUNS, b"", 0, 0, |_| {}, |n, data| {
            let n = (n as usize).min(out.len()).min(data.len());
            out[..n].copy_from_slice(&data[..n]);
            n
        })
    }
    /// Tatami's Updates, Storage or About lines (`sex_pdx::facts`, `topic` UPDATES ...),
    /// copied into `out`; returns the length. Files answers the system's `tatami` alone.
    pub fn facts(window: &mut Window, topic: u64, out: &mut [u8]) -> Result<usize, Error> {
        exchange(Some(window), sex_pdx::facts::KIND, b"", topic, 0, |_| {}, |n, data| {
            let n = (n as usize).min(out.len()).min(data.len());
            out[..n].copy_from_slice(&data[..n]);
            n
        })
    }
    /// Disk partition list, dry-run install plan, or atomic install (`sex_pdx::fs::INSTALL`).
    /// Files answers Spindle and the system's `tatami` Settings program alone.
    pub fn install(window: &mut Window, path: &[u8], offset: u64, flags: u64, out: &mut [u8]) -> Result<usize, Error> {
        exchange(Some(window), w::INSTALL, path, offset, flags, |_| {}, |n, data| {
            let n = (n as usize).min(out.len()).min(data.len());
            out[..n].copy_from_slice(&data[..n]);
            n
        })
    }
    /// A signed system update (`sex_pdx::fs::UPDATE`): `paths` holds the index, signature
    /// and, to apply it, image paths, separated by NUL. Returns Files' status (OK: newer
    /// and checked or written, EXISTS: up to date, DENIED: refused) and its report in `out`.
    /// Files answers Spindle and the system-installed Tether alone.
    pub fn update(window: &mut Window, paths: &[u8], out: &mut [u8]) -> Result<(u8, usize), Error> {
        const REPORT: usize = 4096;
        let copy = |data: &[u8], out: &mut [u8]| -> usize {
            let n = data.iter().take(REPORT).position(|b| *b == 0).unwrap_or(REPORT.min(data.len())).min(out.len());
            out[..n].copy_from_slice(&data[..n]);
            n
        };
        // The region is cleared first: a refusal carries its report but not its length.
        match exchange_tries(Some(&mut *window), w::UPDATE, paths, 0, 0, 0, |r| { let n = r.len().min(REPORT); r[..n].fill(0) }, |_, data| copy(data, out)) {
            Ok(n) => Ok((w::OK, n)),
            Err(e) if e == w::EXISTS || e == w::DENIED => {
                let region = region()?;
                Ok((e, copy(&region[w::PATH_BYTES..], out)))
            }
            Err(e) => Err(e),
        }
    }
    /// Reads up to `out.len()` bytes of the file from byte `offset`; fewer at its end.
    pub fn read_at(window: &mut Window, path: &[u8], offset: u64, out: &mut [u8]) -> Result<usize, Error> {
        direct::read_at_held(Some(window), path, offset, out)
    }
    /// Replaces the file with `data`, of any size: it goes over in pieces as big as the
    /// shared region holds. Creates it if needed. The bytes go to the file's saving name
    /// (`sex_pdx::fs::saving`) and are renamed over it in one commit, so a crash, a full
    /// disk or a failed piece leaves the old file whole. Only where the saving name or
    /// the rename is refused is the file cut short and written in place, as before.
    pub fn write(window: &mut Window, path: &[u8], data: &[u8]) -> Result<(), Error> {
        let mut temp = [0u8; w::PATH_BYTES];
        if let Some(n) = w::saving::name(path, &mut temp) {
            if let Some(done) = replace(window, path, &temp[..n], data, None) { return done; }
        }
        write_in_place(window, path, data)
    }
    /// How a document was saved, for its revision history.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Saved {
        /// The person asked (Ctrl+S, Save As): always kept as a version.
        ByHand,
        /// Autosave: Files keeps at most one version per ten minutes of these.
        Auto,
    }
    /// `write` for a document: the same atomic replace, and Files keeps the file it
    /// replaces as a version (revision history; `versions`). Settings, caches and other
    /// files a program keeps for itself use `write`, which keeps nothing. Where Files keeps
    /// no versions (volumes under /media, an older Files) this is `write`.
    pub fn save_document(window: &mut Window, path: &[u8], data: &[u8], how: Saved) -> Result<(), Error> {
        let mut temp = [0u8; w::PATH_BYTES];
        if let Some(n) = w::saving::name(path, &mut temp) {
            let kind = match how { Saved::ByHand => w::versions::SAVED, Saved::Auto => w::versions::AUTO };
            if let Some(done) = replace(window, path, &temp[..n], data, Some(kind)) { return done; }
        }
        write_in_place(window, path, data)
    }

    /// One kept version of a document (newest first from `versions`).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Version {
        /// When the version stopped being current: Unix seconds (0 if the clock was unknown).
        pub stamp: u64,
        pub size: u64,
        /// Saved by hand (Ctrl+S), autosaved, or what was there before a restore.
        pub kind: VersionKind,
        /// Files' name for it: pass it back to `read_version`, `restore_version`, `drop_version`.
        pub name: alloc::vec::Vec<u8>,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum VersionKind { Saved, Autosaved, BeforeRestore }
    /// The document's kept versions, newest first. Empty where none are kept.
    pub fn versions(window: &mut Window, path: &[u8]) -> Result<alloc::vec::Vec<Version>, Error> {
        let mut out = alloc::vec::Vec::new();
        let mut cursor = 0u64;
        loop {
            let next = exchange(Some(&mut *window), w::VERSIONS, path, cursor, 0, |_| {}, |len, page| {
                let page = &page[..(len as usize).min(page.len())];
                for e in w::versions::entries(page) {
                    let kind = match e.kind as u64 { w::versions::SAVED => VersionKind::Saved, w::versions::AUTO => VersionKind::Autosaved, _ => VersionKind::BeforeRestore };
                    out.push(Version { stamp: e.stamp, size: e.size, kind, name: e.name.to_vec() });
                }
                w::versions::next(page)
            });
            match next {
                Ok(0) => return Ok(out),
                Ok(n) => cursor = n,
                Err(w::UNSUPPORTED) => return Ok(out),
                Err(e) => return Err(e),
            }
        }
    }
    /// A kept version's bytes, whole.
    pub fn read_version(window: &mut Window, path: &[u8], version: &Version) -> Result<alloc::vec::Vec<u8>, Error> {
        let name = &version.name[..];
        let mut out = alloc::vec::Vec::with_capacity(version.size as usize);
        loop {
            let at = out.len() as u64;
            let got = exchange(Some(&mut *window), w::VERSION_READ, path, at, name.len() as u64,
                |d| d[..name.len()].copy_from_slice(name),
                |n, d| { let n = (n as usize).min(d.len()); out.extend_from_slice(&d[..n]); n })?;
            if got == 0 || out.len() as u64 >= version.size { return Ok(out); }
        }
    }
    /// The version becomes the document again; what the document held is kept as a
    /// version first, so this can be undone.
    pub fn restore_version(window: &mut Window, path: &[u8], version: &Version) -> Result<(), Error> {
        let name = &version.name[..];
        exchange(Some(&mut *window), w::VERSION_SET, path, w::versions::RESTORE, name.len() as u64, |d| d[..name.len()].copy_from_slice(name), |_, _| ())
    }
    /// The version is removed for good.
    pub fn drop_version(window: &mut Window, path: &[u8], version: &Version) -> Result<(), Error> {
        let name = &version.name[..];
        exchange(Some(&mut *window), w::VERSION_SET, path, w::versions::DROP, name.len() as u64, |d| d[..name.len()].copy_from_slice(name), |_, _| ())
    }
    /// `write` through `temp`. None: the saving name was refused before anything about
    /// `path` changed, so the caller writes in place instead.
    fn replace(window: &mut Window, path: &[u8], temp: &[u8], data: &[u8], version: Option<u64>) -> Option<Result<(), Error>> {
        // A saving name left by a crash is the only thing in the way: it goes first.
        let _ = exchange_tries(Some(&mut *window), w::REMOVE, temp, 0, 0, 0, |_| {}, |_, _| ());
        if exchange_tries(Some(&mut *window), w::CREATE, temp, 0, 0, 0, |_| {}, |_, _| ()).is_err() { return None; }
        let drop_temp = |window: &mut Window| { let _ = exchange_tries(Some(window), w::REMOVE, temp, 0, 0, 0, |_| {}, |_, _| ()); };
        match direct::write_at_held(Some(&mut *window), temp, 0, data) {
            Ok(n) if n == data.len() => {}
            Ok(_) => { drop_temp(window); return Some(Err(w::NO_SPACE)); }
            Err(e) => { drop_temp(window); return Some(Err(e)); }
        }
        let mut both = [0u8; w::PATH_BYTES];
        both[..temp.len()].copy_from_slice(temp);
        both[temp.len() + 1..temp.len() + 1 + path.len()].copy_from_slice(path);
        let both = &both[..temp.len() + 1 + path.len()];
        let rename = |window: &mut Window| -> Result<(), Error> {
            exchange(Some(window), w::RENAME, both, 0, 0, |_| {}, |_, _| ())
        };
        // A document save: the rename keeps what it replaces (revision history). Where
        // Files keeps no versions it says so before changing anything: plain rename.
        if let Some(kind) = version {
            match exchange(Some(&mut *window), w::SAVE_VERSION, both, kind, 0, |_| {}, |_, _| ()) {
                Ok(()) => return Some(Ok(())),
                Err(w::UNSUPPORTED | w::INVALID) => {}
                Err(e) => { drop_temp(window); return Some(Err(e)); }
            }
        }
        match rename(window) {
            Ok(()) => Some(Ok(())),
            // FAT, exFAT and ext4 under /media rename onto no existing name: the old
            // file goes, then the new one takes its name. Only that moment is unsafe, and
            // the new bytes are whole under the saving name throughout.
            Err(w::EXISTS) if exchange(Some(&mut *window), w::STAT, path, 0, 0, |_| {}, |_, d| !direct::Stat::decode(d).dir) == Ok(true) =>
                Some(exchange(Some(&mut *window), w::REMOVE, path, 0, 0, |_| {}, |_, _| ()).and_then(|_| rename(window))),
            // `path` is a folder, or the rename itself is refused: nothing of `path`
            // changed, so the plain write decides (and reports a folder as before).
            Err(_) => { drop_temp(window); None }
        }
    }
    fn write_in_place(window: &mut Window, path: &[u8], data: &[u8]) -> Result<(), Error> {
        match exchange(Some(&mut *window), w::STAT, path, 0, 0, |_| {}, |_, _| ()) {
            Ok(_) => { exchange(Some(&mut *window), w::TRUNCATE, path, 0, 0, |_| {}, |_, _| ())?; }
            Err(w::NOT_FOUND) => { exchange(Some(&mut *window), w::CREATE, path, 0, 0, |_| {}, |_, _| ())?; }
            Err(e) => return Err(e),
        }
        let wrote = direct::write_at_held(Some(&mut *window), path, 0, data)?;
        if wrote < data.len() { return Err(w::NO_SPACE); }
        Ok(())
    }
    /// The file's size, or why there is none.
    pub fn size(window: &mut Window, path: &[u8]) -> Result<u64, Error> {
        if let Some(st) = cached(path) { return Ok(st.size); }
        exchange(Some(&mut *window), w::STAT, path, 0, 0, |_| {}, |_, d| direct::Stat::decode(d).size)
    }
    /// One call to Files and its answer, carrying nothing: what a round trip costs.
    pub fn ping(window: &mut Window) -> Result<(), Error> {
        request(window, w::PING, b"", 0, 0).map(|_| ())
    }
    /// Makes everything written so far durable.
    pub fn sync(window: &mut Window) -> Result<(), Error> {
        exchange(Some(&mut *window), w::SYNC, b"", 0, 0, |_| {}, |_, _| ())
    }

    /// The same files with no window: for any task, and for libraries (Rust `std`, the
    /// C library) that have none to hand. Keys and closes that arrive meanwhile wait in
    /// the mailbox, where `Window::next` finds them.
    pub mod direct {
        use super::{exchange, w, Error, Hold};

        /// Epoch-bound immutable offline jobs; never uses ordinary launch tickets.
        pub mod restricted { include!("restricted_files.rs"); }

        /// What Files knows of a file or folder.
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct Stat { pub dir: bool, pub size: u64, pub modified: u64, pub id: u64 }
        impl Stat {
            pub(crate) fn decode(d: &[u8]) -> Stat {
                let word = |i: usize| u64::from_le_bytes(d[i * 8..i * 8 + 8].try_into().unwrap_or([0; 8]));
                Stat { dir: word(0) != 0, size: word(1), modified: word(2), id: word(3) }
            }
        }
        /// One entry of a folder.
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct Entry { pub dir: bool, pub size: u64, pub name: alloc::vec::Vec<u8> }

        pub(super) fn args_into(hold: Hold, out: &mut [u8; w::ARGS_MAX]) -> usize {
            exchange(hold, w::ARGS, b"", 0, 0, |_| {}, |n, d| {
                let n = (n as usize).min(w::ARGS_MAX);
                out[..n].copy_from_slice(&d[..n]);
                n
            }).unwrap_or(0)
        }
        /// Direct reads (`w::READ_DIRECT`) stay on until one is refused or a few fail
        /// their checksums; then reads go through the shared region as before.
        static DIRECT_OFF: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        /// TSC cycles spent per step of reads, for the one line a long read logs:
        /// offering the buffer, waiting for Files, checking sums, ordinary reads.
        static SPENT: [core::sync::atomic::AtomicU64; 4] = [const { core::sync::atomic::AtomicU64::new(0) }; 4];
        fn tsc() -> u64 { unsafe { core::arch::x86_64::_rdtsc() } }
        fn spent(step: usize, since: u64) { SPENT[step].fetch_add(tsc().wrapping_sub(since), core::sync::atomic::Ordering::Relaxed); }
        /// Shortest read worth a direct read: below it the copies cost less than the loan.
        const DIRECT_MIN: usize = 1 << 20;
        /// Whole blocks from `offset` straight into `out` (page-aligned, as long as the
        /// file reads), the drive writing this program's memory; each block's checksum is
        /// checked here. None: read through the region instead.
        fn read_direct(hold: Hold, path: &[u8], offset: u64, out: &mut [u8]) -> Option<usize> {
            use core::sync::atomic::Ordering::Relaxed;
            let want = (out.len() as u64).min(w::DIRECT_MAX) & !4095;
            let va = out.as_ptr() as u64;
            let t0 = tsc();
            // The drive may write here once; without an IOMMU there is nothing to offer.
            let offered = sex_pdx::dma_lend::offer(va, want);
            spent(0, t0);
            let t1 = tsc();
            if let Err(e) = offered {
                // Said once, so a machine where direct reads never start shows why.
                if DIRECT_OFF.swap(u32::MAX, Relaxed) != u32::MAX {
                    sex_pdx::serial_record!("[app.direct.off] offer status={:#x} va={:#x} bytes={}", e, va, want);
                }
                return None;
            }
            let answer = exchange(hold, w::READ_DIRECT, path, offset, want, |d| d[..8].copy_from_slice(&va.to_le_bytes()), |n, d| {
                let word = |i: usize| u64::from_le_bytes(d[i..i + 8].try_into().unwrap_or([0; 8]));
                if word(0) != w::DIRECT_DONE {
                    // Answered as an ordinary READ: the bytes are in the region.
                    let n = (n as usize).min(out.len()).min(d.len());
                    out[..n].copy_from_slice(&d[..n]);
                    return Some(n);
                }
                let bytes = word(8) as usize;
                if bytes > want as usize || bytes != n as usize * 4096 || 16 + n as usize * 8 > d.len() { return None; }
                spent(1, t1);
                let t2 = tsc();
                let good = w::verify_direct_blocks(&out[..bytes], &d[16..16 + n as usize * 8]);
                spent(2, t2);
                good.then_some(bytes)
            });
            match answer {
                Ok(Some(n)) => Some(n),
                Ok(None) => { DIRECT_OFF.fetch_add(1, Relaxed); None }
                // A Files without direct reads: stop asking. Any other refusal comes back
                // again from the ordinary READ.
                Err(e @ (w::INVALID | w::UNSUPPORTED)) => {
                    DIRECT_OFF.store(u32::MAX, Relaxed);
                    sex_pdx::serial_record!("[app.direct.off] files status={:#x}", e);
                    None
                }
                Err(_) => None,
            }
        }
        pub(super) fn read_at_held(hold: Hold, path: &[u8], offset: u64, out: &mut [u8]) -> Result<usize, Error> {
            // A long read says where its time went: one line per read of 64 MiB or more.
            if out.len() < 64 << 20 { return read_pieces(hold, path, offset, out); }
            use core::sync::atomic::Ordering::Relaxed;
            let before = SPENT.each_ref().map(|c| c.load(Relaxed));
            let (t, ticks) = (tsc(), sex_pdx::get_ticks());
            let got = read_pieces(hold, path, offset, out);
            let k = |i: usize| SPENT[i].load(Relaxed).wrapping_sub(before[i]) >> 20;
            sex_pdx::serial_record!("[app.read.long] bytes={} got={} ticks={} mcycles={} offer={} files={} sums={} plain={}",
                out.len(), got.unwrap_or(0), sex_pdx::get_ticks().wrapping_sub(ticks), tsc().wrapping_sub(t) >> 20, k(0), k(1), k(2), k(3));
            got
        }
        fn read_pieces(mut hold: Hold, path: &[u8], offset: u64, out: &mut [u8]) -> Result<usize, Error> {
            let mut done = 0;
            while done < out.len() {
                let at = offset + done as u64;
                let rest = &mut out[done..];
                let direct = rest.len() >= DIRECT_MIN && DIRECT_OFF.load(core::sync::atomic::Ordering::Relaxed) < 3;
                if direct && at % 4096 == 0 && rest.as_ptr() as u64 % 4096 == 0 {
                    if let Some(got) = read_direct(hold.as_deref_mut(), path, at, rest) {
                        if got == 0 { break; }
                        done += got;
                        continue;
                    }
                }
                // A buffer that lines up with the file a little later: read up to there.
                let skew = (4096 - at % 4096) % 4096;
                let lined = direct && (rest.as_ptr() as u64 + skew) % 4096 == 0 && skew != 0;
                let want = if lined { skew as usize } else { (out.len() - done).min(w::IO_MAX) };
                let piece = &mut out[done..done + want];
                let t = tsc();
                let got = exchange(hold.as_deref_mut(), w::READ, path, offset + done as u64, want as u64, |_| {}, |n, d| {
                    let n = (n as usize).min(want);
                    piece[..n].copy_from_slice(&d[..n]);
                    n
                })?;
                spent(3, t);
                done += got;
                if got < want { break; }
            }
            Ok(done)
        }
        pub(super) fn write_at_held(mut hold: Hold, path: &[u8], offset: u64, data: &[u8]) -> Result<usize, Error> {
            let mut done = 0;
            while done < data.len() {
                let n = (data.len() - done).min(w::IO_MAX);
                let piece = &data[done..done + n];
                let wrote = exchange(hold.as_deref_mut(), w::WRITE, path, offset + done as u64, n as u64,
                    |d| d[..n].copy_from_slice(piece), |n, _| n as usize)?;
                done += wrote;
                if wrote < n { break; }
            }
            Ok(done)
        }
        fn simple(kind: u8, path: &[u8], offset: u64) -> Result<(), Error> {
            exchange(None, kind, path, offset, 0, |_| {}, |_, _| ())
        }

        /// A console attached to a terminal, and a terminal's side of it
        /// (`sex_pdx::console_relay`): bytes through Files, no window. A terminal names
        /// the slot (tab or pane, below `c::SLOTS`) of each call in the `*_at` forms; the
        /// plain forms are slot 0.
        pub mod relay {
            use super::{exchange, w, Error};
            use sex_pdx::console_relay as c;
            fn op(offset: u64, length: u64) -> Result<u32, Error> { exchange(None, c::KIND, b"", offset, length, |_| {}, |n, _| n) }
            /// Whether this run's console belongs to a terminal (or its streams to the
            /// program that started it: see [`attached_word`]).
            pub fn attached() -> bool { op(c::ATTACHED, 0).is_ok() }
            /// None when nothing holds this run's console; 0 for a terminal; for a pipe
            /// run, `c::PIPE_RUN` | its stdio word (`c::stream`).
            pub fn attached_word() -> Option<u32> { op(c::ATTACHED, 0).ok() }
            /// A pipe run's stderr: how many bytes its starter's ring took.
            pub fn write_err(bytes: &[u8]) -> Result<usize, Error> {
                let n = bytes.len().min(c::ERROR_BYTES);
                exchange(None, c::KIND, b"", c::WRITE_ERR, n as u64, |d| d[..n].copy_from_slice(&bytes[..n]), |n, _| n as usize)
            }
            /// A pipe run's environment block from byte `at` on (`c::ENV`); 0 at its end.
            pub fn env(at: usize, out: &mut [u8]) -> Result<usize, Error> {
                let want = out.len();
                exchange(None, c::KIND, b"", c::ENV, at as u64, |_| {}, |n, d| { let n = (n as usize).min(want).min(d.len()); out[..n].copy_from_slice(&d[..n]); n })
            }

            /// Starter: prepares a pipe run of program file `path` (`/bin/NAME`, or `@/path`
            /// this run holds) with `args`, attached to this run's `slot`, its streams as
            /// the stdio word says (`c::stdio`). The ticket, for `launch::start_ticket`.
            pub fn prepare_piped(path: &[u8], args: &[u8], slot: usize, word: u8) -> Result<u32, Error> {
                if args.len() > w::ARGS_MAX || slot >= c::SLOTS { return Err(w::NAME); }
                exchange(None, w::PREPARE, path, c::pipe_prepare(slot, word), args.len() as u64, |d| d[..args.len()].copy_from_slice(args), |ticket, _| ticket)
            }
            /// Starter, before the start: more `KEY=VALUE\0` entries for the run in `slot`.
            pub fn set_env_at(slot: usize, entries: &[u8]) -> Result<(), Error> {
                let n = entries.len();
                if n > c::ENV_BYTES { return Err(w::INVALID); }
                exchange(None, c::KIND, b"", c::at_slot(c::SET_ENV, slot), n as u64, |d| d[..n].copy_from_slice(entries), |_, _| ())
            }
            /// Starter, before the start: the run's working folder, as this run names it.
            pub fn set_cwd_at(slot: usize, path: &[u8]) -> Result<(), Error> {
                let n = path.len();
                if n > w::PATH_BYTES { return Err(w::NAME); }
                exchange(None, c::KIND, b"", c::at_slot(c::SET_CWD, slot), n as u64, |d| d[..n].copy_from_slice(path), |_, _| ())
            }
            /// Starter: the state of the run in `slot` and up to `out.len()` bytes of its
            /// stdout (or stderr, `err`).
            pub fn take_into(slot: usize, err: bool, out: &mut [u8]) -> Result<(c::Status, usize), Error> {
                let cap = out.len().min(if err { c::ERROR_BYTES } else { c::OUTPUT_BYTES });
                let op = if err { c::TAKE_ERR } else { c::TAKE };
                exchange(None, c::KIND, b"", c::at_slot(op, slot), (c::STATUS_BYTES + cap) as u64, |_| {}, |n, d| {
                    let n = (n as usize).min(cap);
                    out[..n].copy_from_slice(&d[c::STATUS_BYTES..c::STATUS_BYTES + n]);
                    (c::Status::decode(d), n)
                })
            }
            /// Starter: it reads no more of the run's stdout (`mask` 1) or stderr (2).
            pub fn close_read_at(slot: usize, mask: u8) -> Result<(), Error> { op(c::at_slot(c::CLOSE_READ, slot), (mask & 3) as u64).map(|_| ()) }
            /// Output: how many bytes the terminal took (fewer when it is behind).
            pub fn write(bytes: &[u8]) -> Result<usize, Error> {
                let n = bytes.len().min(c::OUTPUT_BYTES);
                exchange(None, c::KIND, b"", c::WRITE, n as u64, |d| d[..n].copy_from_slice(&bytes[..n]), |n, _| n as usize)
            }
            /// Input typed so far (0 bytes: none yet). `Err(c::INTERRUPTED)` after Ctrl+C,
            /// `Err(c::HUNG_UP)` at the end of input.
            pub fn read(out: &mut [u8]) -> Result<usize, Error> {
                let want = out.len().min(c::INPUT_BYTES);
                exchange(None, c::KIND, b"", c::READ, want as u64, |_| {}, |n, d| { let n = (n as usize).min(want); out[..n].copy_from_slice(&d[..n]); n })
            }
            /// How many input bytes wait, taking none. `Err(c::INTERRUPTED)` (once) after
            /// Ctrl+C, `Err(c::HUNG_UP)` at the end of input: a long computation's look.
            pub fn poll() -> Result<usize, Error> { op(c::POLL, 0).map(|n| n as usize) }
            /// The terminal's size in cells and how often it changed (0 by 0: not known).
            pub fn size() -> Result<c::Size, Error> {
                exchange(None, c::KIND, b"", c::SIZE, c::SIZE_BYTES as u64, |_| {}, |_, d| c::Size::decode(d))
            }
            /// This run's terminal mode (`c::RAW`, `c::NO_ECHO`, `c::NO_SIGNALS`); the one before.
            pub fn set_mode(mode: u8) -> Result<u8, Error> { op(c::SET_MODE, (mode & c::MODES) as u64).map(|m| m as u8) }
            /// The run ends with `code`.
            pub fn exit(code: u32) { let _ = op(c::EXIT, code as u64); }

            /// Terminal: prepares `/bin/NAME` with `args` (only plain words reach it) and asks
            /// Shell to start it attached here. Needs the `+launch` grant (Spindle's `spindle` command).
            pub fn start(name: &[u8], args: &[u8]) -> Result<(), Error> { start_at(0, name, args) }
            pub fn start_at(slot: usize, name: &[u8], args: &[u8]) -> Result<(), Error> { start_net_at(slot, name, args, false) }
            /// As [`start_at`]; with `network`, the run reaches the network if this terminal
            /// may (Shell passes on only what the terminal itself was allowed).
            pub fn start_net_at(slot: usize, name: &[u8], args: &[u8], network: bool) -> Result<(), Error> {
                let bin = sex_pdx::program_store::BIN;
                let mut path = alloc::vec::Vec::with_capacity(bin.len() + name.len());
                path.extend_from_slice(bin); path.extend_from_slice(name);
                let n = args.len().min(w::ARGS_MAX);
                let ticket = exchange(None, w::PREPARE, &path, c::at_slot(0, slot), n as u64, |d| d[..n].copy_from_slice(&args[..n]), |t, _| t)?;
                let flags = if network { sex_pdx::program_store::RUN_NETWORK } else { 0 };
                sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, sex_pdx::program_store::OP_RUN, sex_pdx::program_store::TICKET, ticket as u64, flags)
                    .map(|_| ()).map_err(|_| w::UNAVAILABLE)
            }
            /// Terminal: input for the run; how many bytes it took.
            pub fn put(bytes: &[u8]) -> Result<usize, Error> { put_at(0, bytes) }
            pub fn put_at(slot: usize, bytes: &[u8]) -> Result<usize, Error> {
                let n = bytes.len().min(c::INPUT_BYTES);
                exchange(None, c::KIND, b"", c::at_slot(c::PUT, slot), n as u64, |d| d[..n].copy_from_slice(&bytes[..n]), |n, _| n as usize)
            }
            /// Terminal: the run's state and its output since the last call.
            pub fn take() -> Result<(c::Status, alloc::vec::Vec<u8>), Error> { take_at(0) }
            pub fn take_at(slot: usize) -> Result<(c::Status, alloc::vec::Vec<u8>), Error> {
                let want = c::STATUS_BYTES + c::OUTPUT_BYTES;
                exchange(None, c::KIND, b"", c::at_slot(c::TAKE, slot), want as u64, |_| {}, |n, d| {
                    let n = (n as usize).min(c::OUTPUT_BYTES);
                    (c::Status::decode(d), d[c::STATUS_BYTES..c::STATUS_BYTES + n].to_vec())
                })
            }
            pub fn interrupt() -> Result<(), Error> { interrupt_at(0) }
            pub fn interrupt_at(slot: usize) -> Result<(), Error> { op(c::at_slot(c::INTERRUPT, slot), 0).map(|_| ()) }
            pub fn hang_up() -> Result<(), Error> { hang_up_at(0) }
            pub fn hang_up_at(slot: usize) -> Result<(), Error> { op(c::at_slot(c::HANG_UP, slot), 0).map(|_| ()) }
            /// Terminal: forget the run that ended, so another can start.
            pub fn release() -> Result<(), Error> { release_at(0) }
            pub fn release_at(slot: usize) -> Result<(), Error> { op(c::at_slot(c::RELEASE, slot), 0).map(|_| ()) }
            /// Terminal: its size in cells, for the run to read (on start and on every resize).
            pub fn set_size(cols: u16, rows: u16) -> Result<(), Error> { set_size_at(0, cols, rows) }
            pub fn set_size_at(slot: usize, cols: u16, rows: u16) -> Result<(), Error> { op(c::at_slot(c::SET_SIZE, slot), c::size_word(cols, rows)).map(|_| ()) }
            /// Terminal: the run in `slot` goes on without this window, as a yarn named by
            /// the value (`c::DETACH`). `label` is its command line; `screen` what the window
            /// showed (sex-vt's `Screen::replay`), which the terminal that adopts it gets first.
            pub fn detach_at(slot: usize, label: &[u8], screen: &[u8]) -> Result<u32, Error> {
                let label = &label[..label.len().min(c::LABEL_BYTES)];
                let screen = &screen[screen.len().saturating_sub(c::OUTPUT_BYTES)..];
                let (l, n) = (label.len(), screen.len());
                exchange(None, c::KIND, b"", c::at_slot(c::DETACH, slot), c::detach_word(n, l), |d| { d[..l].copy_from_slice(label); d[l..l + n].copy_from_slice(screen); }, |name, _| name)
            }
            /// Terminal: yarn `name` becomes the run in `slot`; TAKE gives its screen and output.
            pub fn adopt_at(slot: usize, name: u32) -> Result<(), Error> { op(c::at_slot(c::ADOPT, slot), name as u64).map(|_| ()) }
            /// Terminal: hands `line` to the system console (Whorl) to run with its own
            /// authority, for `slot`, and asks Shell to wake it. `PENDING` while another
            /// terminal's line has the console. Needs the `+launch` grant.
            pub fn console_ask_at(slot: usize, line: &[u8]) -> Result<(), Error> {
                let n = line.len().min(c::DESK_LINE_BYTES);
                exchange(None, c::KIND, b"", c::at_slot(c::CONSOLE_ASK, slot), n as u64, |d| d[..n].copy_from_slice(&line[..n]), |_, _| ())?;
                sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, c::OP_CONSOLE_WAKE, 0, 0, 0).map(|_| ()).map_err(|_| w::UNAVAILABLE)
            }
            /// Terminal: the console's line for `slot`: its state (`c::STARTING` not yet
            /// picked up, `c::RUNNING`, `c::ENDED`, `c::NONE`), exit code, and output since.
            pub fn console_take_at(slot: usize) -> Result<(u8, i32, alloc::vec::Vec<u8>), Error> {
                let want = c::DESK_STATUS_BYTES + c::DESK_OUTPUT_BYTES;
                exchange(None, c::KIND, b"", c::at_slot(c::CONSOLE_TAKE, slot), want as u64, |_| {}, |n, d| {
                    let n = (n as usize).min(c::DESK_OUTPUT_BYTES);
                    let code = i32::from_le_bytes([d[4], d[5], d[6], d[7]]);
                    (d[0], code, d[c::DESK_STATUS_BYTES..c::DESK_STATUS_BYTES + n].to_vec())
                })
            }
            /// Terminal: every yarn, oldest first.
            pub fn yarns() -> Result<alloc::vec::Vec<c::Yarn>, Error> {
                const MAX: usize = 64;
                exchange(None, c::KIND, b"", c::YARNS, (MAX * c::YARN_BYTES) as u64, |_| {}, |n, d| {
                    let mut list: alloc::vec::Vec<c::Yarn> = (0..(n as usize).min(MAX)).filter_map(|i| d.get(i * c::YARN_BYTES..).and_then(c::Yarn::decode)).collect();
                    list.sort_by_key(|y| y.name);
                    list
                })
            }
            /// Terminal: yarn `name` gets Ctrl+C and the end of its input, or is forgotten
            /// once it ended. Its target, for [`stop`] when it ignores both.
            pub fn yarn_stop(name: u32) -> Result<u32, Error> { op(c::YARN_STOP, name as u64) }
            /// Terminal: stop the run with `target` (TAKE's `Status::target`) that it started,
            /// when Ctrl+C did not end it: Shell ends it as it ends a program ignoring Close.
            pub fn stop(target: u32) -> Result<(), Error> {
                sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, sex_pdx::program_store::OP_STOP_ATTACHED, target as u64, 0, 0)
                    .map(|_| ()).map_err(|_| w::UNAVAILABLE)
            }
        }

        /// Exact private job metadata for the attested restricted bootstrap.
        /// Failure never implies permission to run through an ambient fallback.
        pub fn restricted_boot()->Result<sex_pdx::restricted_job::Info,Error>{
            exchange(None,sex_pdx::restricted_job::KIND,b"",sex_pdx::restricted_job::BOOT_INFO,0,|_|{},|n,d|{
                if n as usize!=sex_pdx::restricted_job::INFO_BYTES{return None}
                sex_pdx::restricted_job::Info::decode(&d[..n as usize])
            })?.ok_or(w::INVALID)
        }
        /// The words typed after the program's name, if it was started with any.
        pub fn args(out: &mut [u8; w::ARGS_MAX]) -> usize { args_into(None, out) }
        /// Reads up to `out.len()` bytes from byte `offset`; fewer at the file's end.
        pub fn read_at(path: &[u8], offset: u64, out: &mut [u8]) -> Result<usize, Error> { read_at_held(None, path, offset, out) }
        /// Writes `data` at byte `offset`, growing the file as needed. Returns how much
        /// was written: less than all only when the disk is full.
        pub fn write_at(path: &[u8], offset: u64, data: &[u8]) -> Result<usize, Error> { write_at_held(None, path, offset, data) }
        pub fn stat(path: &[u8]) -> Result<Stat, Error> {
            if let Some(st) = super::cached(path) { return Ok(st); }
            exchange(None, w::STAT, path, 0, 0, |_| {}, |_, d| Stat::decode(d))
        }
        /// Makes an empty file; `EXISTS` if there is one.
        pub fn create(path: &[u8]) -> Result<(), Error> { simple(w::CREATE, path, 0) }
        /// Cuts or extends the file to `size` bytes.
        pub fn truncate(path: &[u8], size: u64) -> Result<(), Error> { simple(w::TRUNCATE, path, size) }
        pub fn mkdir(path: &[u8]) -> Result<(), Error> { simple(w::MKDIR, path, 0) }
        /// Removes a file or an empty folder.
        pub fn remove(path: &[u8]) -> Result<(), Error> { simple(w::REMOVE, path, 0) }
        pub fn rename(from: &[u8], to: &[u8]) -> Result<(), Error> {
            let mut both = alloc::vec::Vec::with_capacity(from.len() + 1 + to.len());
            both.extend_from_slice(from);
            both.push(0);
            both.extend_from_slice(to);
            simple(w::RENAME, &both, 0)
        }
        /// Makes everything written so far durable.
        pub fn sync() -> Result<(), Error> { simple(w::SYNC, b"", 0) }
        /// Asks Files to hold a run of the program file `path` with argument line `args`,
        /// for Shell to start (`sex_pdx::launch`); answers its ticket. Files refuses
        /// grants in `args` this run does not hold itself.
        pub fn prepare(path: &[u8], args: &[u8]) -> Result<u32, Error> {
            if args.len() > w::ARGS_MAX { return Err(w::NAME); }
            exchange(None, w::PREPARE, path, w::PREPARE_LAUNCH, args.len() as u64, |d| d[..args.len()].copy_from_slice(args), |ticket, _| ticket)
        }
        /// Everything in the folder `path` (`b""` for the program's own folder).
        pub fn list(path: &[u8]) -> Result<alloc::vec::Vec<Entry>, Error> { list_request(w::LIST, path, 50) }
        fn list_request(kind: u8, path: &[u8], retries: u32) -> Result<alloc::vec::Vec<Entry>, Error> {
            let mut all = alloc::vec::Vec::new();
            let mut cursor = 0u64;
            loop {
                let next = super::exchange_tries(None, kind, path, cursor, 0, retries, |_| {}, |used, d| {
                    let used = (used as usize).min(d.len());
                    let mut at = w::LIST_HEAD;
                    while at + w::ENTRY_HEAD <= used {
                        let len = d[at + 1] as usize;
                        if at + w::ENTRY_HEAD + len > used { break; }
                        let size = u64::from_le_bytes(d[at + 2..at + 10].try_into().unwrap_or([0; 8]));
                        all.push(Entry { dir: d[at] == 1, size, name: d[at + w::ENTRY_HEAD..at + w::ENTRY_HEAD + len].to_vec() });
                        at += w::ENTRY_HEAD + len;
                    }
                    u64::from_le_bytes(d[..8].try_into().unwrap_or([0; 8]))
                })?;
                if next == 0 { return Ok(all); }
                cursor = next;
            }
        }

        /// Folders and files held open (`sex_pdx::fs::OPEN`). A [`Handle`] names the
        /// object itself: it goes on naming it when the object or a folder above it is
        /// renamed, and a path used with it names only the object or what is inside
        /// it (`..` is refused). A handle opened through another has no more rights
        /// than that one. Dropping a handle closes it.
        pub mod handle {
            use super::{list_request, w, Entry, Error, Stat};
            use super::super::exchange_tries;
            pub use w::open::{CREATE, DIR, EXCL, FILE, MODIFY, READ, RIGHTS, TRUNC, WRITE};
            #[derive(Debug)]
            pub struct Handle(u32);
            fn area(handle: u32, rel: &[u8]) -> alloc::vec::Vec<u8> {
                let mut a = alloc::vec::Vec::with_capacity(w::HANDLE_BYTES + rel.len());
                a.extend_from_slice(&handle.to_le_bytes());
                a.extend_from_slice(rel);
                a
            }
            /// A request on something a handle names. Asked once: a refusal stands (the
            /// run was bound before it got the handle).
            fn ask<R>(kind: u8, area: &[u8], offset: u64, length: u64, fill: impl Fn(&mut [u8]), take: impl FnOnce(u32, &[u8]) -> R) -> Result<R, Error> {
                exchange_tries(None, kind, area, offset, length, 0, fill, take)
            }
            fn open_from(base: u32, path: &[u8], flags: u64) -> Result<(Handle, Stat), Error> {
                // A first open may beat Shell's bind to Files, as any path request may.
                let retries = if base == w::NAMESPACE { 50 } else { 0 };
                exchange_tries(None, w::OPEN, &area(base, path), flags, 0, retries, |_| {}, |h, d| (Handle(h), Stat::decode(d)))
            }
            impl Handle {
                /// Opens `path` as the program names paths (its own folder, or
                /// `@/granted/path`). `flags`: what to hold it for (`READ`, `WRITE`,
                /// `MODIFY`), and `CREATE`, `EXCL`, `TRUNC`, `DIR`, `FILE`.
                pub fn open(path: &[u8], flags: u64) -> Result<(Handle, Stat), Error> { open_from(w::NAMESPACE, path, flags) }
                /// Opens `rel` inside this folder (`b""`: this object again, with fewer
                /// rights perhaps). With `CREATE | EXCL` the entry is made, or `EXISTS`
                /// answered, in one step.
                pub fn open_at(&self, rel: &[u8], flags: u64) -> Result<(Handle, Stat), Error> { open_from(self.0, rel, flags) }
                /// The number Files knows it by.
                pub fn raw(&self) -> u32 { self.0 }
                pub fn stat(&self) -> Result<Stat, Error> { self.stat_at(b"") }
                pub fn stat_at(&self, rel: &[u8]) -> Result<Stat, Error> { ask(w::STAT | w::AT, &area(self.0, rel), 0, 0, |_| {}, |_, d| Stat::decode(d)) }
                /// Everything in this folder, or in the folder `rel` inside it.
                pub fn list_at(&self, rel: &[u8]) -> Result<alloc::vec::Vec<Entry>, Error> { list_request(w::LIST | w::AT, &area(self.0, rel), 0) }
                /// Reads this file from byte `offset`; fewer bytes than asked at its end.
                pub fn read_at(&self, offset: u64, out: &mut [u8]) -> Result<usize, Error> {
                    let a = area(self.0, b"");
                    let mut done = 0;
                    while done < out.len() {
                        let want = (out.len() - done).min(w::IO_MAX);
                        let piece = &mut out[done..done + want];
                        let got = ask(w::READ | w::AT, &a, offset + done as u64, want as u64, |_| {}, |n, d| {
                            let n = (n as usize).min(want);
                            piece[..n].copy_from_slice(&d[..n]);
                            n
                        })?;
                        done += got;
                        if got < want { break; }
                    }
                    Ok(done)
                }
                /// Writes at byte `offset`; less than all only when the disk is full.
                pub fn write_at(&self, offset: u64, data: &[u8]) -> Result<usize, Error> {
                    let a = area(self.0, b"");
                    let mut done = 0;
                    while done < data.len() {
                        let n = (data.len() - done).min(w::IO_MAX);
                        let piece = &data[done..done + n];
                        let wrote = ask(w::WRITE | w::AT, &a, offset + done as u64, n as u64, |d| d[..n].copy_from_slice(piece), |n, _| n as usize)?;
                        done += wrote;
                        if wrote < n { break; }
                    }
                    Ok(done)
                }
                /// Cuts or extends this file to `size` bytes.
                pub fn truncate(&self, size: u64) -> Result<(), Error> { ask(w::TRUNCATE | w::AT, &area(self.0, b""), size, 0, |_| {}, |_, _| ()) }
                pub fn mkdir_at(&self, rel: &[u8]) -> Result<(), Error> { ask(w::MKDIR | w::AT, &area(self.0, rel), 0, 0, |_| {}, |_, _| ()) }
                /// Makes an empty file; `EXISTS` if something has the name.
                pub fn create_at(&self, rel: &[u8]) -> Result<(), Error> { ask(w::CREATE | w::AT, &area(self.0, rel), 0, 0, |_| {}, |_, _| ()) }
                /// Removes a file or an empty folder inside this folder. `only`: `FILE`
                /// or `DIR` to remove it only if it is that (`IS_DIR`, `NOT_DIR`
                /// otherwise), 0 for either.
                pub fn remove_at(&self, rel: &[u8], only: u64) -> Result<(), Error> { ask(w::REMOVE | w::AT, &area(self.0, rel), only, 0, |_| {}, |_, _| ()) }
            }
            /// Moves `from` to `to`, replacing a file already there. Each path starts at
            /// its folder; None: as the program names paths.
            pub fn rename(from_dir: Option<&Handle>, from: &[u8], to_dir: Option<&Handle>, to: &[u8]) -> Result<(), Error> {
                let raw = |d: Option<&Handle>| d.map_or(w::NAMESPACE, |h| h.0);
                let mut a = area(raw(from_dir), &raw(to_dir).to_le_bytes());
                a.extend_from_slice(from);
                a.push(0);
                a.extend_from_slice(to);
                ask(w::RENAME | w::AT, &a, 0, 0, |_| {}, |_, _| ())
            }
            impl Drop for Handle {
                fn drop(&mut self) { let _ = ask(w::CLOSE, &area(self.0, b""), 0, 0, |_| {}, |_, _| ()); }
            }
        }
    }
    /// One request with no data either way, for the window's task, keeping keys and
    /// closes that arrive meanwhile. Requests with data use [`exchange`]'s `fill` and
    /// `take`, so another task's request cannot replace the data in between.
    fn request(window: &mut Window, kind: u8, path: &[u8], offset: u64, length: u64) -> Result<u32, Error> {
        exchange(Some(window), kind, path, offset, length, |_| {}, |value, _| value)
    }
    fn word(d: &[u8], i: usize) -> u64 { u64::from_le_bytes(d[i * 8..i * 8 + 8].try_into().unwrap_or([0; 8])) }
    /// What a path is.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Stat { pub dir: bool, pub size: u64, pub mtime: u64 }
    pub fn stat(window: &mut Window, path: &[u8]) -> Result<Stat, Error> {
        if let Some(st) = cached(path) { return Ok(Stat { dir: st.dir, size: st.size, mtime: st.modified }); }
        exchange(Some(window), w::STAT, path, 0, 0, |_| {}, |_, d| Stat { dir: word(d, 0) != 0, size: word(d, 1), mtime: word(d, 2) })
    }
    /// One entry of a folder.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Entry { pub name: alloc::vec::Vec<u8>, pub dir: bool, pub size: u64 }
    /// Everything in a folder, in the order the disk keeps it.
    pub fn list(window: &mut Window, path: &[u8]) -> Result<alloc::vec::Vec<Entry>, Error> {
        let mut out = alloc::vec::Vec::new();
        let mut cursor = 0u64;
        loop {
            let next = exchange(Some(&mut *window), w::LIST, path, cursor, 0, |_| {}, |used, r| {
                let used = (used as usize).min(r.len());
                let mut at = w::LIST_HEAD;
                while at + w::ENTRY_HEAD <= used {
                    let len = r[at + 1] as usize;
                    if at + w::ENTRY_HEAD + len > used { break; }
                    let size = u64::from_le_bytes(r[at + 2..at + 10].try_into().unwrap_or([0; 8]));
                    out.push(Entry { name: r[at + w::ENTRY_HEAD..at + w::ENTRY_HEAD + len].to_vec(), dir: r[at] == 1, size });
                    at += w::ENTRY_HEAD + len;
                }
                word(r, 0)
            })?;
            if next == 0 { return Ok(out); }
            cursor = next;
        }
    }
    pub fn mkdir(window: &mut Window, path: &[u8]) -> Result<(), Error> { request(window, w::MKDIR, path, 0, 0).map(|_| ()) }
    /// Writes out and forgets the volume `/media/NAME`; for a USB stick every volume on it
    /// (Eject). Grants into it end with it.
    pub fn eject(window: &mut Window, media_path: &[u8]) -> Result<(), Error> { request(window, w::UNMOUNT, media_path, 0, 0).map(|_| ()) }
    /// The encrypted home: none, locked or unlocked ([`sex_pdx::home_lock`] states).
    pub fn home_state(window: &mut Window) -> Result<u32, Error> { request(window, sex_pdx::home_lock::STATE, b"", 0, 0) }
    fn home_secret(window: &mut Window, kind: u8, mib: u64, password: &[u8]) -> Result<(), Error> {
        if password.len() > 256 { return Err(w::NAME); }
        exchange(Some(window), kind, b"", mib, password.len() as u64, |d| d[..password.len()].copy_from_slice(password), |_, _| ()).map(|_| ())
    }
    /// Makes `/home` an encrypted volume of `mib` MiB under `password`, unlocked.
    pub fn home_setup(window: &mut Window, mib: u64, password: &[u8]) -> Result<(), Error> { home_secret(window, sex_pdx::home_lock::SETUP, mib, password) }
    /// Unlocks `/home`; `home_lock::WRONG_PASSWORD` if it isn't the password.
    pub fn home_unlock(window: &mut Window, password: &[u8]) -> Result<(), Error> { home_secret(window, sex_pdx::home_lock::UNLOCK, 0, password) }
    /// A new password for home; `home_lock::WRONG_PASSWORD` if `old` isn't the current one.
    pub fn home_change(window: &mut Window, old: &[u8], new: &[u8]) -> Result<(), Error> {
        if old.len() > 256 || new.len() > 256 { return Err(w::NAME); }
        let len = old.len() + new.len();
        exchange(Some(window), sex_pdx::home_lock::CHANGE, b"", old.len() as u64, len as u64,
                 |d| { d[..old.len()].copy_from_slice(old); d[old.len()..len].copy_from_slice(new) }, |_, _| ()).map(|_| ())
    }
    /// Writes `/home` out and forgets its key.
    pub fn home_lock(window: &mut Window) -> Result<(), Error> { request(window, sex_pdx::home_lock::LOCK, b"", 0, 0).map(|_| ()) }
    pub fn create(window: &mut Window, path: &[u8]) -> Result<(), Error> { request(window, w::CREATE, path, 0, 0).map(|_| ()) }
    /// A file, or an empty folder.
    pub fn remove(window: &mut Window, path: &[u8]) -> Result<(), Error> { request(window, w::REMOVE, path, 0, 0).map(|_| ()) }
    pub fn truncate(window: &mut Window, path: &[u8], len: u64) -> Result<(), Error> { request(window, w::TRUNCATE, path, len, 0).map(|_| ()) }
    /// Moves or renames. Between two disks Files answers `OTHER_DISK`: copy, then remove.
    pub fn rename(window: &mut Window, from: &[u8], to: &[u8]) -> Result<(), Error> {
        if from.len() + 1 + to.len() > w::PATH_BYTES { return Err(w::NAME); }
        let mut both = [0u8; w::PATH_BYTES];
        both[..from.len()].copy_from_slice(from);
        both[from.len() + 1..from.len() + 1 + to.len()].copy_from_slice(to);
        request(window, w::RENAME, &both[..from.len() + 1 + to.len()], 0, 0).map(|_| ())
    }
    /// Moves exactly the file inspected earlier (its [`file_id`]), never replacing the
    /// destination: `STALE` if the source is now another file, `EXISTS` if the
    /// destination is taken. Both paths stay inside this run's folder.
    pub fn move_if_id(window: &mut Window, from: &[u8], to: &[u8], expected_id: u64) -> Result<(), Error> {
        if expected_id == 0 || from.is_empty() || to.is_empty() || from.contains(&0) || to.contains(&0)
            || from.len() + 1 + to.len() > w::PATH_BYTES { return Err(w::NAME); }
        let mut both = [0u8; w::PATH_BYTES];
        both[..from.len()].copy_from_slice(from);
        both[from.len() + 1..from.len() + 1 + to.len()].copy_from_slice(to);
        request(window, w::MOVE_IF_ID, &both[..from.len() + 1 + to.len()], expected_id, 0).map(|_| ())
    }
    /// The file's object identity, for [`move_if_id`]. Asks Files, never the cache.
    pub fn file_id(window: &mut Window, path: &[u8]) -> Result<u64, Error> {
        exchange(Some(window), w::STAT, path, 0, 0, |_| {}, |_, d| word(d, 3))
    }
    /// Creates a new file holding `data` and makes it durable. An existing name is
    /// refused (`EXISTS`); an interrupted write can leave a partial new file.
    pub fn write_new(window: &mut Window, path: &[u8], data: &[u8]) -> Result<(), Error> {
        create(window, path)?;
        if write_at(window, path, 0, data)? != data.len() { return Err(w::NO_SPACE); }
        sync(window)
    }
    /// Writes `data` at byte `offset`, growing the file if it must. Returns bytes written.
    pub fn write_at(window: &mut Window, path: &[u8], offset: u64, data: &[u8]) -> Result<usize, Error> {
        let mut done = 0;
        while done < data.len() {
            let n = (data.len() - done).min(w::IO_MAX);
            let wrote = direct::write_at_held(Some(&mut *window), path, offset + done as u64, &data[done..done + n])?;
            done += wrote;
            if wrote < n { return Err(w::NO_SPACE); }
        }
        Ok(done)
    }
    /// (total, free) bytes of the disk holding `path`.
    pub fn space(window: &mut Window, path: &[u8]) -> Result<(u64, u64), Error> {
        exchange(Some(window), w::STATFS, path, 0, 0, |_| {}, |_, d| (word(d, 0) * 4096, word(d, 1) * 4096))
    }

    /// What the picker asks the person for.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Pick { Open, Save, Folder }
    /// Asks the person to choose a file (or a folder, or where to save) in the Files
    /// app, and waits. The answer is a path this run may now use, `@/...`, kept in `out`.
    /// Closing the window meanwhile cancels. Errors: DENIED when the person cancelled.
    /// Offers a path this run holds for a drag ([`crate::dnd::drag_file`]): the ticket,
    /// and the absolute path written to `out`.
    pub fn offer(window: &mut Window, path: &[u8], out: &mut [u8; sex_pdx::dnd::MAX_BYTES]) -> Result<(u32, usize), Error> {
        exchange(Some(window), w::OFFER, path, 0, 0, |_| {}, |ticket, d| {
            let n = (u16::from_le_bytes([d[0], d[1]]) as usize).min(out.len());
            out[..n].copy_from_slice(&d[2..2 + n]);
            (ticket, n)
        })
    }
    /// How far the last [`pick`] got, for a program to show when it ends without an
    /// answer: the log's newest part can roll over before anyone reads it.
    static PICK_STAGE: AtomicU32 = AtomicU32::new(0);
    static PICK_SHELL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    const STAGES: [&str; 6] = ["not asked", "Files refused", "Files asked", "Shell told", "cancelled with Esc", "answered"];
    /// The last pick's stage and Shell's reply to the show request, e.g.
    /// `"Shell told, Shell=ok 0"`.
    pub fn last_pick() -> alloc::string::String {
        let stage = STAGES.get(PICK_STAGE.load(Ordering::Relaxed) as usize).copied().unwrap_or("?");
        let shell = PICK_SHELL.load(Ordering::Relaxed);
        if PICK_STAGE.load(Ordering::Relaxed) >= 3 {
            alloc::format!("{stage}, Shell={}", if shell >> 63 == 0 { alloc::format!("ok {shell}") } else { alloc::format!("err {:x}", shell & !(1 << 63)) })
        } else { alloc::string::String::from(stage) }
    }
    pub fn pick<'a>(window: &mut Window, mode: Pick, suggestion: &[u8], out: &'a mut [u8; w::PATH_BYTES]) -> Result<&'a [u8], Error> {
        let n = suggestion.len().min(w::PICK_HINT_MAX);
        let code = match mode { Pick::Open => w::PICK_OPEN, Pick::Save => w::PICK_SAVE, Pick::Folder => w::PICK_FOLDER };
        let ticket = exchange(Some(&mut *window), w::PICK, b"", 0, n as u64, |r| {
            r[0] = code;
            r[1..1 + n].copy_from_slice(&suggestion[..n]);
        }, |ticket, _| ticket).inspect_err(|e| {
            PICK_STAGE.store(1, Ordering::Relaxed);
            sex_pdx::serial_record!("[files.pick.client] stage=refused mode={} status={}", code, e)
        })?;
        PICK_STAGE.store(2, Ordering::Relaxed);
        sex_pdx::serial_record!("[files.pick.client] stage=asked mode={} ticket={} target={} task={}", code, ticket, window.target, window.task);
        // Loom is the dialog: Shell brings it up now and hands focus back afterwards.
        let shown = picker_note(window, sex_pdx::file_chooser::OP_PICKER_SHOW, code);
        PICK_SHELL.store(match shown { Ok(v) => v & !(1 << 63), Err(e) => e | (1 << 63) }, Ordering::Relaxed);
        PICK_STAGE.store(3, Ordering::Relaxed);
        sex_pdx::serial_record!("[files.pick.client] stage=shell-told ticket={} result={:x?}", ticket, shown);
        let answer = wait_picked(window, ticket, out);
        let _ = picker_note(window, sex_pdx::file_chooser::OP_PICKER_DONE, code);
        if answer.is_ok() { PICK_STAGE.store(5, Ordering::Relaxed); }
        sex_pdx::serial_record!("[files.pick.client] stage=done ticket={} ok={}", ticket, answer.is_ok() as u8);
        let len = answer?;
        Ok(&out[..len])
    }
    /// Tells Shell about this run's file question (`sex_pdx::file_chooser::OP_PICKER_*`).
    /// The call's result for the record.
    fn picker_note(window: &Window, op: u64, code: u8) -> Result<u64, u64> {
        for _ in 0..200 {
            match sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, op, window.target as u64, window.task as u64, code as u64) {
                Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
                r => return r,
            }
        }
        Err(sex_pdx::ERR_SERVICE_NOT_READY)
    }
    /// Waits for Files' answer to `ticket`: the chosen path's length in `out`.
    fn wait_picked(window: &mut Window, ticket: u32, out: &mut [u8; w::PATH_BYTES]) -> Result<usize, Error> {
        loop {
            let picked = exchange(Some(&mut *window), w::PICKED, b"", ticket as u64, 0, |_| {}, |len, d| {
                let len = (len as usize).min(w::PATH_BYTES).min(d.len());
                out[..len].copy_from_slice(&d[..len]);
                len
            });
            match picked {
                Ok(len) => return Ok(len),
                Err(w::PENDING) => {}
                Err(e) => return Err(e),
            }
            // Wait a little. Keys wait for later; a close ends the wait.
            let end = sex_pdx::get_ticks().saturating_add(100);
            while sex_pdx::get_ticks() < end {
                while let Some(m) = sex_pdx::pdx_try_listen_raw(0) {
                    if let Some(event) = window.event(&m) {
                        let close = matches!(event, super::Event::Close);
                        // Esc in the asking window gives up the question: the window has
                        // the keys only when no dialog came up, and it must never lock.
                        if matches!(event, super::Event::Key(k) if k.code == crate::doc::key::ESC && !k.control && !k.alt) {
                            PICK_STAGE.store(4, Ordering::Relaxed);
                            sex_pdx::serial_record!("[files.pick.client] stage=esc ticket={}", ticket);
                            return Err(w::DENIED);
                        }
                        if let Some(slot) = window.held.iter_mut().find(|e| e.is_none()) { *slot = Some(event); }
                        if close { return Err(w::DENIED); }
                    }
                }
                let _ = sex_pdx::sys_wait_self_ticks(10);
            }
        }
    }
    /// One waiting question, for the program that shows the picker.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Question { pub row: u8, pub mode: Pick, pub ticket: u32, pub program: alloc::vec::Vec<u8>, pub suggestion: alloc::vec::Vec<u8> }
    /// Questions waiting for the person. Only a run given the whole filesystem may ask.
    pub fn questions(window: &mut Window) -> Result<alloc::vec::Vec<Question>, Error> {
        exchange(Some(window), w::PICKS, b"", 0, 0, |_| {}, |used, r| {
            let used = (used as usize).min(r.len());
            let mut out = alloc::vec::Vec::new();
            let mut at = 0;
            while at + 7 <= used {
                let row = r[at];
                let mode = match r[at + 1] { w::PICK_SAVE => Pick::Save, w::PICK_FOLDER => Pick::Folder, _ => Pick::Open };
                let ticket = u32::from_le_bytes(r[at + 2..at + 6].try_into().unwrap_or([0; 4]));
                let name_len = r[at + 6] as usize;
                let program = r[at + 7..at + 7 + name_len].to_vec();
                at += 7 + name_len;
                let hint_len = r[at] as usize;
                let suggestion = r[at + 1..at + 1 + hint_len].to_vec();
                at += 1 + hint_len;
                out.push(Question { row, mode, ticket, program, suggestion });
            }
            out
        })
    }
    /// Answers a question with `path` (`@/...`), or cancels it with `None`.
    pub fn answer(window: &mut Window, q: &Question, path: Option<&[u8]>) -> Result<(), Error> {
        request(window, w::ANSWER, path.unwrap_or(b""), q.row as u64, q.ticket as u64).map(|_| ())
    }

    /// Raw removable disks (`sex_pdx::disks`), for a program that reshapes them. The first
    /// read or write of a disk asks the person (the Files app shows the question, naming
    /// the disk); until they answer it fails with `PENDING`, and with `DENIED` if they said
    /// no. The system disk is never opened.
    pub mod disks {
        use super::{exchange, exchange_tries, request, Error, Window};
        use alloc::string::String;
        use alloc::vec::Vec;
        use sex_pdx::disks as d;
        pub use d::{FLAG_GRANTED, FLAG_READ_ONLY, FLAG_SYSTEM, IO_SECTORS, KIND_IMAGE, KIND_SYSTEM, KIND_USB, SECTOR};

        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct Disk { pub id: u16, pub flags: u8, pub sectors: u64, pub name: String, pub product: String }
        impl Disk {
            pub fn system(&self) -> bool { self.flags & FLAG_SYSTEM != 0 }
            pub fn read_only(&self) -> bool { self.flags & FLAG_READ_ONLY != 0 }
        }
        pub fn list(window: &mut Window) -> Result<Vec<Disk>, Error> {
            exchange(Some(window), d::DISKS, b"", 0, 0, |_| {}, |used, data| {
                let data = &data[..(used as usize).min(data.len())];
                let mut out = Vec::new();
                let mut at = 0;
                while let Some((e, next)) = d::Entry::decode(data, at) {
                    out.push(Disk { id: e.id, flags: e.flags, sectors: e.sectors, name: String::from_utf8_lossy(e.name).into_owned(), product: String::from_utf8_lossy(e.product).into_owned() });
                    at = next;
                }
                out
            })
        }
        /// Sectors from `lba` into `out` (whole sectors, at most `IO_SECTORS`).
        pub fn read(window: &mut Window, disk: u16, lba: u64, out: &mut [u8]) -> Result<(), Error> {
            let n = out.len() / SECTOR;
            if n == 0 || out.len() % SECTOR != 0 || n as u64 > IO_SECTORS { return Err(sex_pdx::fs::INVALID); }
            exchange_tries(Some(window), d::DISK_IO, b"", lba, d::io(disk, false, n as u32), 0, |_| {}, |_, data| out.copy_from_slice(&data[..out.len()]))
        }
        /// `data` (whole sectors, at most `IO_SECTORS`) to the disk from `lba`.
        pub fn write(window: &mut Window, disk: u16, lba: u64, data: &[u8]) -> Result<(), Error> {
            let n = data.len() / SECTOR;
            if n == 0 || data.len() % SECTOR != 0 || n as u64 > IO_SECTORS { return Err(sex_pdx::fs::INVALID); }
            exchange_tries(Some(window), d::DISK_IO, b"", lba, d::io(disk, true, n as u32), 0, |r| r[..data.len()].copy_from_slice(data), |_, _| ())
        }
        /// Everything written so far is on the medium.
        pub fn flush(window: &mut Window, disk: u16) -> Result<(), Error> { request(window, d::DISK_IO, b"", 0, d::io(disk, true, 0)).map(|_| ()) }
        /// Ends this run's use of the disk: Files mounts what it holds now.
        pub fn done(window: &mut Window, disk: u16) -> Result<(), Error> { request(window, d::DISK_DONE, b"", 0, disk as u64).map(|_| ()) }

        /// A question waiting for the person: may `program` use `disk`?
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct Question { pub row: u8, pub ticket: u32, pub program: Vec<u8>, pub disk: Vec<u8> }
        /// Questions waiting. Only a run given the whole filesystem may ask.
        pub fn questions(window: &mut Window) -> Result<Vec<Question>, Error> {
            exchange(Some(window), d::DISK_ASKS, b"", 0, 0, |_| {}, |used, r| {
                let used = (used as usize).min(r.len());
                let mut out = Vec::new();
                let mut at = 0;
                while at + 6 <= used {
                    let ticket = u32::from_le_bytes(r[at + 1..at + 5].try_into().unwrap_or([0; 4]));
                    let n = r[at + 5] as usize;
                    let program = r[at + 6..at + 6 + n].to_vec();
                    let k = r[at + 6 + n] as usize;
                    let disk = r[at + 7 + n..at + 7 + n + k].to_vec();
                    out.push(Question { row: r[at], ticket, program, disk });
                    at += 7 + n + k;
                }
                out
            })
        }
        pub fn answer(window: &mut Window, q: &Question, yes: bool) -> Result<(), Error> {
            request(window, d::DISK_ANSWER, b"", q.row as u64, q.ticket as u64 | if yes { d::YES } else { 0 }).map(|_| ())
        }
    }
}

/// Movement keys, whichever keyboard code Shell passed (PS/2 set 1 or the normalized one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav { Left, Right, Up, Down, Home, End, Delete }
pub fn nav(key: Key) -> Option<Nav> {
    Some(match key.code {
        0x4B | 0x69 => Nav::Left, 0x4D | 0x6A => Nav::Right, 0x48 | 0x67 => Nav::Up, 0x50 | 0x6C => Nav::Down,
        0x47 | 0x66 => Nav::Home, 0x4F | 0x6B => Nav::End, 0x53 => Nav::Delete,
        _ => return None,
    })
}
/// The ASCII character a key types, if any. Programs that take any text use [`text`].
pub fn typed(key: Key) -> Option<u8> {
    key.char().filter(char::is_ascii).map(|c| c as u8)
}
/// The character a key typed under the person's keyboard layout, if any: `ü` on a
/// German keyboard, `é` after a dead `´`, `€` from Compose `=` `e`.
pub fn text(key: Key) -> Option<char> { key.char() }

/// The network, for a run the person started with `run +net`. Otherwise every call is
/// refused. HTTP and HTTPS through the network service's checked TLS, and TCP and UDP
/// sockets ([`net::TcpStream`], [`net::TcpListener`], [`net::UdpSocket`]), over IPv4 or IPv6.
pub mod net {
    use super::Window;
    use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
    use sex_pdx::memory_region::{QUERY_VIEW, READ, WRITE};
    use sex_pdx::web as w;

    const NET: u32 = 13;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Error { NotAllowed, Offline, NoName, Connect, Certificate, Secure, TooSlow, Address, Failed, TooLarge, Busy, InUse, Keychain }
    pub fn message(e: Error) -> &'static [u8] {
        match e {
            Error::NotAllowed => b"This program was not given the network. Start it with run +net.",
            Error::Offline => b"No network.", Error::NoName => b"That name was not found.", Error::Connect => b"Could not connect.",
            Error::Certificate => b"The site's certificate isn't trusted.", Error::Secure => b"The secure connection failed.",
            Error::TooSlow => b"The site took too long.", Error::TooLarge => b"The reply is too large.", Error::Address => b"That address can't be read.", Error::Failed => b"The request failed.",
            Error::Busy => b"Too many connections are open.",
            Error::InUse => b"That port is in use, or not one a program may take.",
            Error::Keychain => b"The keychain has no key for this site that this program may use.",
        }
    }
    fn region() -> Result<&'static mut [u8], Error> {
        let view = sex_pdx::memory_region_view(w::CLIENT_SLOT, 0, w::REGION_BYTES as u64, QUERY_VIEW | READ | WRITE).map_err(|_| Error::NotAllowed)?;
        Ok(unsafe { core::slice::from_raw_parts_mut(view.virtual_address as *mut u8, w::REGION_BYTES) })
    }
    static SEQ: AtomicU32 = AtomicU32::new(0);
    /// This program's flow numbers in use, one bit each.
    static FLOWS_HELD: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
    /// The task holding the shared region, by its thread pointer (`usize::MAX`: none),
    /// from filling it until the answer has been read back. The holder may take it
    /// again (a call inside a call), so a function holds it across its whole use.
    static OWNER: AtomicUsize = AtomicUsize::new(usize::MAX);
    static DEPTH: AtomicU32 = AtomicU32::new(0);
    struct Turn;
    impl Turn {
        fn take() -> Turn {
            let me = crate::tls::pointer();
            if OWNER.load(Ordering::Acquire) == me { DEPTH.fetch_add(1, Ordering::Relaxed); return Turn; }
            while OWNER.compare_exchange_weak(usize::MAX, me, Ordering::Acquire, Ordering::Relaxed).is_err() { sex_pdx::sys_yield(); }
            DEPTH.store(1, Ordering::Relaxed);
            Turn
        }
    }
    impl Drop for Turn {
        fn drop(&mut self) { if DEPTH.fetch_sub(1, Ordering::Relaxed) == 1 { OWNER.store(usize::MAX, Ordering::Release); } }
    }
    /// One open flow of this program, by its own number for it.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Flow(u8);
    fn take_flow() -> Result<Flow, Error> {
        for n in 0..w::CLIENT_FLOWS {
            let bit = 1u64 << (n % 64);
            if FLOWS_HELD[n as usize / 64].fetch_or(bit, Ordering::AcqRel) & bit == 0 { return Ok(Flow(n)); }
        }
        Err(Error::Busy)
    }
    fn close(window: &mut Window, flow: Flow) {
        let _ = call_on(window, flow, w::CLOSE, 0);
        release(flow);
    }
    fn call(window: &mut Window, kind: u8, value: u64) -> Result<(u8, u32), Error> { call_on(window, Flow(0), kind, value) }
    fn call_on(window: &mut Window, flow: Flow, kind: u8, value: u64) -> Result<(u8, u32), Error> {
        let _turn = Turn::take();
        call_held(Some(window), flow, kind, value)
    }
    fn mine(m: &sex_pdx::PdxMessage, seq: u32) -> bool {
        m.type_id == 1 && m.caller_pd == NET && w::decode_reply(m.arg0).is_some_and(|r| r.0 == seq)
    }
    /// One request and its answer, under the turn. What else arrives meanwhile goes to
    /// the window, or to the mailbox for the task it belongs to.
    fn call_held(mut hold: Option<&mut Window>, flow: Flow, kind: u8, value: u64) -> Result<(u8, u32), Error> {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed).wrapping_add(1) & 0x7F_FFFF;
        loop {
            match sex_pdx::pdx_call_checked(sex_pdx::SLOT_NET, w::OP, w::request_on(seq, kind, flow.0), value, 0) {
                Ok(_) => break,
                Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
                Err(_) => return Err(Error::NotAllowed),
            }
        }
        let began = sex_pdx::get_ticks();
        let worker = crate::thread::is_worker();
        let mut idle = 0u32;
        loop {
            if sex_pdx::get_ticks().saturating_sub(began) > 30_000 { return Err(Error::TooSlow); }
            let m = match super::mailbox::take(|m| mine(m, seq)) {
                Some(m) => m,
                None => match sex_pdx::pdx_try_listen_raw(0) {
                    Some(m) => { idle = 0; m }
                    None if worker => { idle += 1; crate::thread::pause(idle); continue; }
                    None => { sex_pdx::sys_yield(); continue; }
                },
            };
            if mine(&m, seq) {
                let (_, status, value) = w::decode_reply(m.arg0).unwrap_or((0, w::INVALID, 0));
                return Ok((status, value));
            }
            match hold.as_deref_mut() {
                Some(window) => if let Some(event) = window.event(&m) {
                    if let Some(slot) = window.held.iter_mut().find(|e| e.is_none()) { *slot = Some(event); }
                },
                // Another task's answer, a key or a close: its owner looks in the mailbox.
                // A late answer to this program's own earlier question is dropped.
                None => if (super::is_answer(&m) && m.caller_pd != NET) || super::is_shell(&m) { super::mailbox::put(m) },
            }
        }
    }
    fn ok(r: (u8, u32)) -> Result<u32, Error> {
        match r.0 { w::OK | w::WAIT => Ok(r.1), w::DENIED => Err(Error::NotAllowed), w::OFFLINE => Err(Error::Offline), w::NO_NAME => Err(Error::NoName), w::BUSY => Err(Error::Busy), w::IN_USE => Err(Error::InUse), _ => Err(Error::Failed) }
    }
    fn pause() { let until = sex_pdx::get_ticks() + 5; while sex_pdx::get_ticks() < until { sex_pdx::sys_yield(); } }
    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> { hay.windows(needle.len()).position(|w| w == needle) }
    /// Fetches `url` into `out`: the HTTP status and the body's length, cut at `out.len()`.
    pub fn get(window: &mut Window, url: &[u8], out: &mut [u8]) -> Result<(u32, usize), Error> {
        let r = fetch(window, url, out)?;
        out.copy_within(r.body..r.end, 0);
        Ok((r.status, r.end - r.body))
    }
    /// A reply as it arrived in `out`: headers in `..body`, the body in `body..end`.
    #[derive(Clone, Copy, Debug)]
    pub struct Reply { pub status: u32, pub body: usize, pub end: usize }
    impl Reply {
        /// The value of header `name` (ASCII case-insensitive), from the bytes `fetch` filled.
        pub fn header<'a>(&self, out: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
            out[..self.body].split(|b| *b == b'\n').skip(1).find_map(|line| {
                let colon = line.iter().position(|b| *b == b':')?;
                line[..colon].eq_ignore_ascii_case(name).then(|| {
                    let v = &line[colon + 1..];
                    let start = v.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(v.len());
                    let end = v.iter().rposition(|b| !b.is_ascii_whitespace()).map_or(start, |e| e + 1);
                    &v[start..end.max(start)]
                })
            })
        }
    }
    /// A decoded HTTP/1.1 reply: its head, and the body unframed and decompressed.
    pub struct Response { pub head: sex_fetch::Head, pub body: alloc::vec::Vec<u8> }

    /// An internet address of either family. Data, not authority: holding one reaches
    /// nothing a run not given the network could not.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum IpAddr { V4([u8; 4]), V6([u8; 16]) }
    impl IpAddr {
        /// `10.0.2.2`, `fd00::1` or `[fd00::1]`. Names are for [`resolve`].
        pub fn parse(text: &[u8]) -> Option<IpAddr> {
            let text = text.strip_prefix(b"[").and_then(|t| t.strip_suffix(b"]")).unwrap_or(text);
            if text.contains(&b':') { return parse6(text).map(IpAddr::V6); }
            let mut a = [0u8; 4];
            let mut parts = text.split(|b| *b == b'.');
            for slot in a.iter_mut() {
                let p = parts.next()?;
                if p.is_empty() || p.len() > 3 || !p.iter().all(u8::is_ascii_digit) { return None; }
                *slot = core::str::from_utf8(p).ok()?.parse().ok()?;
            }
            parts.next().is_none().then_some(IpAddr::V4(a))
        }
        pub fn is_ipv6(&self) -> bool { matches!(self, IpAddr::V6(_)) }
    }
    fn parse6(text: &[u8]) -> Option<[u8; 16]> {
        fn groups(part: &[u8], out: &mut [u16; 8]) -> Option<usize> {
            if part.is_empty() { return Some(0); }
            let mut n = 0;
            for g in part.split(|b| *b == b':') {
                if g.is_empty() || g.len() > 4 || n == 8 { return None; }
                out[n] = u16::from_str_radix(core::str::from_utf8(g).ok()?, 16).ok()?; n += 1;
            }
            Some(n)
        }
        let (mut head, mut tail) = ([0u16; 8], [0u16; 8]);
        let split = text.windows(2).position(|w| w == b"::");
        let (h, t) = match split {
            Some(i) => (groups(&text[..i], &mut head)?, groups(&text[i + 2..], &mut tail)?),
            None => (groups(text, &mut head)?, 0),
        };
        if split.is_none() && h != 8 || split.is_some() && h + t > 7 { return None; }
        let mut words = [0u16; 8];
        words[..h].copy_from_slice(&head[..h]);
        words[8 - t..].copy_from_slice(&tail[..t]);
        let mut a = [0u8; 16];
        for (i, w) in words.iter().enumerate() { a[2 * i..2 * i + 2].copy_from_slice(&w.to_be_bytes()); }
        Some(a)
    }
    /// The usual short forms: `10.0.2.2`, and RFC 5952's for IPv6 (`fd00:5e::1`).
    impl core::fmt::Display for IpAddr {
        fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
            match self {
                IpAddr::V4(a) => write!(f, "{}.{}.{}.{}", a[0], a[1], a[2], a[3]),
                IpAddr::V6(a) => {
                    let w: [u16; 8] = core::array::from_fn(|i| u16::from_be_bytes([a[2 * i], a[2 * i + 1]]));
                    // The longest run of two or more zero groups (the first of equals) becomes `::`.
                    let (mut best, mut at) = ((0, 0), 0);
                    while at < 8 {
                        let len = w[at..].iter().take_while(|g| **g == 0).count();
                        if len > best.1 { best = (at, len); }
                        at += len.max(1);
                    }
                    let mut i = 0;
                    while i < 8 {
                        if best.1 >= 2 && i == best.0 { f.write_str(if i == 0 { "::" } else { ":" })?; i += best.1; continue; }
                        write!(f, "{:x}", w[i])?;
                        if i < 7 { f.write_str(":")?; }
                        i += 1;
                    }
                    Ok(())
                }
            }
        }
    }
    fn put_ip(out: &mut [u8], a: &IpAddr) {
        match a { IpAddr::V4(b) => w::put_address(out, w::FAMILY_V4, b), IpAddr::V6(b) => w::put_address(out, w::FAMILY_V6, b) }
    }
    fn ip_of(bytes: &[u8]) -> Option<IpAddr> {
        let (family, b) = w::address_of(bytes)?;
        Some(if family == w::FAMILY_V4 { IpAddr::V4(b.try_into().ok()?) } else { IpAddr::V6(b.try_into().ok()?) })
    }
    fn resolved_addresses(reply: (u8, u32), data: &[u8]) -> Result<[Option<IpAddr>; 2], Error> {
        let n = ok(reply)? as usize;
        let mut addresses = [None; 2];
        for (slot, bytes) in addresses.iter_mut().take(n).zip(data.chunks_exact(w::ADDRESS_BYTES)) {
            *slot = ip_of(bytes);
        }
        addresses[0].ok_or(Error::NoName)?;
        Ok(addresses)
    }
    fn endpoint(bytes: &[u8]) -> Option<(IpAddr, u16)> { Some((ip_of(bytes)?, u16::from_be_bytes([*bytes.get(17)?, *bytes.get(18)?]))) }
    /// Lets a flow number go without telling the service (it holds nothing under it).
    fn release(flow: Flow) { FLOWS_HELD[flow.0 as usize / 64].fetch_and(!(1u64 << (flow.0 % 64)), Ordering::AcqRel); }
    /// Waits for the network: a DHCP lease or a global IPv6 address. Thirty seconds at most.
    pub fn up(window: &mut Window) -> Result<(), Error> {
        let began = sex_pdx::get_ticks();
        loop {
            if call(window, w::UP, 0).and_then(ok_status)? == w::OK { return Ok(()); }
            if sex_pdx::get_ticks().saturating_sub(began) > 30_000 { return Err(Error::Offline); }
            pause();
        }
    }
    /// `ok`, keeping the status (OK or WAIT).
    fn ok_status(r: (u8, u32)) -> Result<u8, Error> { ok(r).map(|_| r.0) }
    /// The machine's addresses and their prefix lengths: the leased IPv4 address and the
    /// IPv6 ones (link-local and those SLAAC gave).
    pub fn addresses(window: &mut Window) -> Result<alloc::vec::Vec<(IpAddr, u8)>, Error> {
        let _turn = Turn::take();
        let n = ok(call(window, w::ADDRESSES, 0)?)? as usize;
        let region = region()?;
        Ok((0..n).filter_map(|i| { let e = &region[i * (w::ADDRESS_BYTES + 1)..]; Some((ip_of(e)?, e[w::ADDRESS_BYTES])) }).collect())
    }
    /// The question a blocking `resolve` holds, apart from every exchange's flow.
    const RESOLVE_HOLDER: Flow = Flow(w::CLIENT_FLOWS);
    /// The addresses of `host`, the one to try first first: IPv6 when the machine has a
    /// global IPv6 address and the name has one, then IPv4. An address is itself.
    pub fn resolve(window: &mut Window, host: &[u8]) -> Result<alloc::vec::Vec<IpAddr>, Error> {
        if let Some(a) = IpAddr::parse(host) { return Ok(alloc::vec![a]); }
        let name = core::str::from_utf8(host).map_err(|_| Error::Address)?;
        if name.is_empty() || name.len() > 253 { return Err(Error::Address); }
        up(window)?;
        if let Some(found) = remembered(name) { return Ok(found.into_iter().flatten().collect()); }
        let began = sex_pdx::get_ticks();
        let held = || unsafe { *core::ptr::addr_of!(RESOLVING) };
        loop {
            if sex_pdx::get_ticks().saturating_sub(began) > 30_000 { return Err(Error::TooSlow); }
            if held().is_none() {
                let _turn = Turn::take();
                region()?[..host.len()].copy_from_slice(host);
                let r = call(window, w::RESOLVE_ALL, host.len() as u64)?;
                if r.0 != w::BUSY { ok(r)?; break; }
            }
            pause();
        }
        unsafe { RESOLVING = Some(RESOLVE_HOLDER); }
        let answer = loop {
            let turn = Turn::take();
            let r = call(window, w::RESOLVE_ALL, 0);
            match r {
                Ok((w::WAIT, _)) if sex_pdx::get_ticks().saturating_sub(began) <= 30_000 => { drop(turn); pause() }
                Ok((w::WAIT, _)) => break Err(Error::TooSlow),
                // The addresses are read before the turn goes.
                Ok(r) => break ok(r).and_then(|n| {
                    let region = region()?;
                    let mut found = [None; 2];
                    for (i, slot) in found.iter_mut().enumerate().take(n as usize) { *slot = ip_of(&region[i * w::ADDRESS_BYTES..]); }
                    Ok(found)
                }),
                Err(e) => break Err(e),
            }
        };
        unsafe { RESOLVING = None; }
        let found = answer?;
        remember(name, found);
        Ok(found.into_iter().flatten().collect())
    }

    /// The same sockets with no window, for any task of the program and for libraries
    /// (Rust `std`, the C library) that have none: each call returns at once, and the
    /// caller decides how to wait. Keys and closes that arrive meanwhile wait in the
    /// mailbox for `Window::next`. Flows are this program's, as with the window calls.
    pub mod direct {
        use super::{call_held, endpoint, ip_of, ok, ok_status, put_ip, region, release, take_flow, w, Error, Flow, IpAddr, Turn};
        use core::sync::atomic::{AtomicBool, Ordering};

        /// One request: `fill` writes the shared region before it goes, `take` reads
        /// the answer from it, all under the turn.
        fn exchange<R>(flow: Flow, kind: u8, value: u64, fill: impl FnOnce(&mut [u8]), take: impl FnOnce((u8, u32), &[u8]) -> R) -> Result<R, Error> {
            let _turn = Turn::take();
            let region = region()?;
            fill(region);
            let r = call_held(None, flow, kind, value)?;
            Ok(take(r, region))
        }
        fn simple(flow: Flow, kind: u8, value: u64) -> Result<(u8, u32), Error> { exchange(flow, kind, value, |_| {}, |r, _| r) }

        /// True once the network is up (a DHCP lease or a global IPv6 address).
        pub fn up() -> Result<bool, Error> { Ok(simple(Flow(0), w::UP, 0).and_then(ok_status)? == w::OK) }

        static RESOLVING: AtomicBool = AtomicBool::new(false);
        /// Asks for the addresses of `host`: `None` while the answer is on its way (ask
        /// again), then the addresses, the one to try first first. One question at a
        /// time per program: a second caller sees `Busy` until the first has its answer.
        pub fn resolve_step(host: &[u8], asked: &mut bool) -> Result<Option<alloc::vec::Vec<IpAddr>>, Error> {
            if let Some(a) = IpAddr::parse(host) { return Ok(Some(alloc::vec![a])); }
            if host.is_empty() || host.len() > 253 || core::str::from_utf8(host).is_err() { return Err(Error::Address); }
            if !*asked {
                if RESOLVING.swap(true, Ordering::AcqRel) { return Err(Error::Busy); }
                let r = exchange(Flow(0), w::RESOLVE_ALL, host.len() as u64, |d| d[..host.len()].copy_from_slice(host), |r, _| r);
                match r {
                    Ok((w::BUSY, _)) => { RESOLVING.store(false, Ordering::Release); return Err(Error::Busy); }
                    Ok(r) => if let Err(e) = ok(r) { RESOLVING.store(false, Ordering::Release); return Err(e); },
                    Err(e) => { RESOLVING.store(false, Ordering::Release); return Err(e); }
                }
                *asked = true;
                return Ok(None);
            }
            let r = exchange(Flow(0), w::RESOLVE_ALL, 0, |_| {}, |r, d| {
                let n = (r.1 as usize).min(2);
                (r, (0..n).filter_map(|i| ip_of(&d[i * w::ADDRESS_BYTES..])).collect::<alloc::vec::Vec<_>>())
            });
            match r {
                Ok(((w::WAIT, _), _)) => Ok(None),
                Ok((r, found)) => {
                    RESOLVING.store(false, Ordering::Release);
                    ok(r)?;
                    if found.is_empty() { Err(Error::NoName) } else { Ok(Some(found)) }
                }
                Err(e) => { RESOLVING.store(false, Ordering::Release); Err(e) }
            }
        }

        /// Gives up a question `resolve_step` asked, so the next caller may ask.
        pub fn resolve_cancel(asked: &mut bool) {
            if core::mem::take(asked) { RESOLVING.store(false, Ordering::Release); }
        }

        /// A TCP connection, or a listener, or a UDP socket, by its flow.
        #[derive(Debug)]
        pub struct Socket { flow: Flow }
        /// Where a TCP connection is.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum State { Opening, Open, PeerClosed, Closed }
        impl Socket {
            /// Starts connecting; `state` says when it is open.
            pub fn connect(address: &IpAddr, port: u16) -> Result<Socket, Error> {
                let flow = take_flow()?;
                let address = *address;
                match exchange(flow, w::CONNECT_TO, port as u64, |d| put_ip(d, &address), |r, _| r).and_then(ok) {
                    Ok(_) => Ok(Socket { flow }),
                    Err(e) => { release(flow); Err(e) }
                }
            }
            pub fn listen(port: u16) -> Result<Socket, Error> {
                let flow = take_flow()?;
                match simple(flow, w::LISTEN, port as u64).and_then(ok) {
                    Ok(_) => Ok(Socket { flow }),
                    Err(e) => { release(flow); Err(e) }
                }
            }
            /// A UDP socket on `port` (0: one the service picks), and the port it got.
            pub fn udp(port: u16) -> Result<(Socket, u16), Error> {
                let flow = take_flow()?;
                match simple(flow, w::UDP_BIND, port as u64).and_then(ok) {
                    Ok(port) => Ok((Socket { flow }, port as u16)),
                    Err(e) => { release(flow); Err(e) }
                }
            }
            pub fn state(&self) -> Result<State, Error> {
                Ok(match ok(simple(self.flow, w::STATE, 0)?)? {
                    w::STATE_OPENING => State::Opening,
                    w::STATE_PEER_CLOSED => State::PeerClosed,
                    w::STATE_CLOSED => State::Closed,
                    _ => State::Open,
                })
            }
            /// A connection a peer made, and from where, if one is waiting.
            pub fn accept(&self) -> Result<Option<(Socket, IpAddr, u16)>, Error> {
                let new = take_flow()?;
                let r = exchange(self.flow, w::ACCEPT, new.0 as u64, |_| {}, |r, d| (r, endpoint(d)));
                match r {
                    Ok((r, peer)) => match ok_status(r) {
                        Ok(w::OK) => { let (ip, port) = peer.unwrap_or((IpAddr::V4([0; 4]), 0)); Ok(Some((Socket { flow: new }, ip, port))) }
                        Ok(_) => { release(new); Ok(None) }
                        Err(e) => { release(new); Err(e) }
                    },
                    Err(e) => { release(new); Err(e) }
                }
            }
            /// Sends what fits now: 0 when the send queue is full.
            pub fn send(&self, bytes: &[u8]) -> Result<usize, Error> {
                let n = bytes.len().min(w::REGION_BYTES);
                Ok(ok(exchange(self.flow, w::SEND, n as u64, |d| d[..n].copy_from_slice(&bytes[..n]), |r, _| r)?)? as usize)
            }
            /// Reads what has arrived: 0 when nothing has yet (see `state`).
            pub fn receive(&self, out: &mut [u8]) -> Result<usize, Error> {
                // As much as the shared region holds: each call is a round trip.
                let room = out.len().min(w::REGION_BYTES).max(1);
                exchange(self.flow, w::RECEIVE, room as u64, |_| {}, |r, d| ok(r).map(|k| {
                    let k = (k as usize).min(out.len());
                    out[..k].copy_from_slice(&d[..k]);
                    k
                }))?
            }
            /// Sends this side's FIN after what is queued.
            pub fn shutdown(&self) -> Result<(), Error> { ok(simple(self.flow, w::SHUTDOWN, 0)?).map(|_| ()) }
            /// Starts TLS on an open connection to `host` (its name for SNI and the
            /// certificate check). Sends and receives carry plain bytes from then on.
            pub fn tls_start(&self, host: &[u8]) -> Result<(), Error> {
                if host.is_empty() || host.len() > 253 { return Err(Error::Address); }
                ok(exchange(self.flow, w::TLS_START, host.len() as u64, |d| d[..host.len()].copy_from_slice(host), |r, _| r)?).map(|_| ())
            }
            /// Where the TLS handshake is: `None` while it runs, then ready or failed.
            pub fn tls_stage(&self) -> Result<Option<()>, Error> {
                match ok(simple(self.flow, w::TLS_STAGE, 0)?)? {
                    w::TLS_READY => Ok(Some(())),
                    w::TLS_HANDSHAKE => Ok(None),
                    w::TLS_FAILED_CERTIFICATE => Err(Error::Certificate),
                    _ => Err(Error::Secure),
                }
            }
            /// Moves what was sent over TLS on to the wire now.
            pub fn flush(&self) -> Result<(), Error> { ok(simple(self.flow, w::FINISH_REQUEST, 0)?).map(|_| ()) }
            /// Queues one datagram: false when there is no room yet.
            pub fn send_to(&self, bytes: &[u8], to: &IpAddr, port: u16) -> Result<bool, Error> {
                if bytes.len() > w::REGION_BYTES - w::ENDPOINT_BYTES { return Err(Error::TooLarge); }
                let to = *to;
                let r = exchange(self.flow, w::UDP_SEND, bytes.len() as u64, |d| {
                    put_ip(d, &to);
                    d[17..19].copy_from_slice(&port.to_be_bytes());
                    d[w::ENDPOINT_BYTES..w::ENDPOINT_BYTES + bytes.len()].copy_from_slice(bytes);
                }, |r, _| r)?;
                if r.0 == w::INVALID { return Err(Error::TooLarge); }
                Ok(ok_status(r)? == w::OK)
            }
            /// One datagram that came, if any: its length (cut at `out.len()`), sender, port.
            pub fn receive_from(&self, out: &mut [u8]) -> Result<Option<(usize, IpAddr, u16)>, Error> {
                let len = out.len();
                exchange(self.flow, w::UDP_RECEIVE, len as u64, |_| {}, |r, d| {
                    if ok_status(r)? != w::OK { return Ok(None); }
                    let n = (r.1 as usize).min(len);
                    out[..n].copy_from_slice(&d[w::ENDPOINT_BYTES..w::ENDPOINT_BYTES + n]);
                    let (from, port) = endpoint(d).ok_or(Error::Failed)?;
                    Ok(Some((n, from, port)))
                })?
            }
        }
        impl Drop for Socket {
            fn drop(&mut self) { let _ = simple(self.flow, w::CLOSE, 0); release(self.flow); }
        }
    }

    /// A TCP connection of this program, over IPv4 or IPv6. Calls that wait have a
    /// non-waiting form, so a program can keep several going and draw between them.
    pub struct TcpStream { flow: Flow, peer: (IpAddr, u16) }
    impl TcpStream {
        /// Starts connecting to `address` and returns at once; `poll_open` says when it is.
        pub fn begin(window: &mut Window, address: &IpAddr, port: u16) -> Result<TcpStream, Error> {
            let flow = take_flow()?;
            let _turn = Turn::take();
            put_ip(region().map_err(|e| { release(flow); e })?, address);
            match call_on(window, flow, w::CONNECT_TO, port as u64).and_then(ok) {
                Ok(_) => Ok(TcpStream { flow, peer: (*address, port) }),
                Err(e) => { release(flow); Err(e) }
            }
        }
        /// True once connected (or connected and already closed by the peer).
        pub fn poll_open(&self, window: &mut Window) -> Result<bool, Error> {
            match ok(call_on(window, self.flow, w::STATE, 0)?)? {
                w::STATE_OPENING => Ok(false),
                w::STATE_CLOSED => Err(Error::Connect),
                _ => Ok(true),
            }
        }
        /// Connects to `address`, waiting up to thirty seconds.
        pub fn connect_to(window: &mut Window, address: &IpAddr, port: u16) -> Result<TcpStream, Error> { Self::connect_within(window, address, port, 30_000) }
        fn connect_within(window: &mut Window, address: &IpAddr, port: u16, ms: u64) -> Result<TcpStream, Error> {
            let stream = Self::begin(window, address, port)?;
            let began = sex_pdx::get_ticks();
            loop {
                match stream.poll_open(window) {
                    Ok(true) => return Ok(stream),
                    Ok(false) if sex_pdx::get_ticks().saturating_sub(began) < ms => pause(),
                    Ok(false) => { close(window, stream.flow); return Err(Error::Connect); }
                    Err(e) => { close(window, stream.flow); return Err(e); }
                }
            }
        }
        /// Connects to `host` (a name or an address) on `port`, trying its addresses in
        /// turn: IPv6 first when it has one and the machine can use it, then IPv4.
        pub fn connect(window: &mut Window, host: &[u8], port: u16) -> Result<TcpStream, Error> {
            let found = resolve(window, host)?;
            let mut last = Error::NoName;
            for (i, a) in found.iter().enumerate() {
                // An address with another after it gets less time, so a dead route doesn't hold up the next.
                match Self::connect_within(window, a, port, if i + 1 < found.len() { 3_000 } else { 30_000 }) { Ok(s) => return Ok(s), Err(e) => last = e }
            }
            Err(last)
        }
        /// The address and port at the other end.
        pub fn peer(&self) -> (IpAddr, u16) { self.peer }
        /// Sends what fits now; 0 when the send queue is full.
        pub fn write(&mut self, window: &mut Window, bytes: &[u8]) -> Result<usize, Error> {
            let n = bytes.len().min(w::REGION_BYTES);
            let _turn = Turn::take();
            region()?[..n].copy_from_slice(&bytes[..n]);
            Ok(ok(call_on(window, self.flow, w::SEND, n as u64)?)? as usize)
        }
        /// Sends all of `bytes`, waiting for room (thirty seconds at most without any).
        pub fn write_all(&mut self, window: &mut Window, mut bytes: &[u8]) -> Result<(), Error> {
            let mut moved = sex_pdx::get_ticks();
            while !bytes.is_empty() {
                let n = self.write(window, bytes)?;
                bytes = &bytes[n..];
                if n > 0 { moved = sex_pdx::get_ticks(); } else if sex_pdx::get_ticks().saturating_sub(moved) > 30_000 { return Err(Error::TooSlow); } else { pause(); }
            }
            Ok(())
        }
        /// Reads what has arrived; 0 when nothing has yet (see `is_closed`).
        pub fn read(&mut self, window: &mut Window, out: &mut [u8]) -> Result<usize, Error> {
            let room = out.len().min(32 * 1024).max(1);
            let _turn = Turn::take();
            let k = (ok(call_on(window, self.flow, w::RECEIVE, room as u64)?)? as usize).min(out.len());
            out[..k].copy_from_slice(&region()?[..k]);
            Ok(k)
        }
        /// True once the peer has closed its side (or the connection is gone).
        pub fn is_closed(&self, window: &mut Window) -> Result<bool, Error> {
            Ok(matches!(ok(call_on(window, self.flow, w::STATE, 0)?)?, w::STATE_PEER_CLOSED | w::STATE_CLOSED))
        }
        /// Waits up to `ms` for bytes: how many came, or 0 once the peer has closed and
        /// everything it sent has been read.
        pub fn read_within(&mut self, window: &mut Window, out: &mut [u8], ms: u64) -> Result<usize, Error> {
            let began = sex_pdx::get_ticks();
            let mut closed = false;
            loop {
                let k = self.read(window, out)?;
                if k > 0 || closed { return Ok(k); }
                // Bytes can land between the two calls, so a closed peer gets one last read.
                closed = self.is_closed(window)?;
                if !closed { if sex_pdx::get_ticks().saturating_sub(began) > ms { return Err(Error::TooSlow); } pause(); }
            }
        }
        /// Sends this side's FIN after what is queued; the stream can still read.
        pub fn shutdown(&mut self, window: &mut Window) -> Result<(), Error> { ok(call_on(window, self.flow, w::SHUTDOWN, 0)?).map(|_| ()) }
        /// Closes this side and lets the connection finish on its own.
        pub fn close(mut self, window: &mut Window) { let _ = self.shutdown(window); close(window, self.flow); }
        /// Encrypts the connection from here on (TLS from the first byte, as IMAP on
        /// 993 and SMTP on 465 want, or after STARTTLS) and checks the certificate
        /// against `host`; waits up to thirty seconds. `http` offers HTTP by ALPN;
        /// other protocols offer none.
        pub fn start_tls(&mut self, window: &mut Window, host: &[u8], http: bool) -> Result<(), Error> {
            if host.is_empty() || host.len() > 253 { return Err(Error::Address); }
            {
                let _turn = Turn::take();
                region()?[..host.len()].copy_from_slice(host);
                let flags = if http { 0 } else { w::TLS_ALPN_NONE_FLAG };
                ok(call_on(window, self.flow, w::TLS_START, host.len() as u64 | flags)?)?;
            }
            let began = sex_pdx::get_ticks();
            loop {
                match ok(call_on(window, self.flow, w::TLS_STAGE, 0)?)? {
                    w::TLS_READY => return Ok(()),
                    w::TLS_HANDSHAKE if sex_pdx::get_ticks().saturating_sub(began) < 30_000 => pause(),
                    w::TLS_HANDSHAKE => return Err(Error::TooSlow),
                    w::TLS_FAILED_CERTIFICATE => return Err(Error::Certificate),
                    _ => return Err(Error::Secure),
                }
            }
        }
        /// Sends `bytes`, in which `{{secret NAME …}}` stands for the Leeloo keychain
        /// entry `name`: the network service fills the value in, on this encrypted
        /// connection only, and only when its host is one the entry allows. This
        /// program never holds the value. At most `SECRET_SEND_MAX` bytes, sent whole.
        pub fn write_secret(&mut self, window: &mut Window, name: &str, bytes: &[u8]) -> Result<(), Error> {
            if bytes.is_empty() || bytes.len() > w::SECRET_SEND_MAX { return Err(Error::TooLarge); }
            crate::keychain::authorize(self.flow.0, name).map_err(|_| Error::Keychain)?;
            let began = sex_pdx::get_ticks();
            loop {
                let r = {
                    let _turn = Turn::take();
                    region()?[..bytes.len()].copy_from_slice(bytes);
                    call_on(window, self.flow, w::SEND_SECRET, bytes.len() as u64)?
                };
                match r {
                    (w::OK, _) => return Ok(()),
                    (w::WAIT, _) if sex_pdx::get_ticks().saturating_sub(began) < 10_000 => pause(),
                    (w::WAIT, _) => return Err(Error::TooSlow),
                    (w::DENIED, _) => return Err(Error::Keychain),
                    r => { ok(r)?; return Err(Error::Failed); }
                }
            }
        }
    }

    /// A TCP port this program takes connections on, over either family. The run must
    /// have the network (`run +net`), and the port must be free and at most
    /// `sex_pdx::web::PROGRAM_PORT_MAX`, not 68.
    pub struct TcpListener { flow: Flow, port: u16 }
    impl TcpListener {
        pub fn bind(window: &mut Window, port: u16) -> Result<TcpListener, Error> {
            let flow = take_flow()?;
            match call_on(window, flow, w::LISTEN, port as u64).and_then(ok) {
                Ok(_) => Ok(TcpListener { flow, port }),
                Err(e) => { release(flow); Err(e) }
            }
        }
        pub fn port(&self) -> u16 { self.port }
        /// A connection a peer made, if one has; the listener keeps listening.
        pub fn accept(&mut self, window: &mut Window) -> Result<Option<TcpStream>, Error> {
            let new = take_flow()?;
            let _turn = Turn::take();
            let r = call_on(window, self.flow, w::ACCEPT, new.0 as u64).and_then(ok_status);
            match r {
                Ok(w::OK) => {
                    let peer = endpoint(region()?).unwrap_or((IpAddr::V4([0; 4]), 0));
                    Ok(Some(TcpStream { flow: new, peer }))
                }
                Ok(_) => { release(new); Ok(None) }
                Err(e) => { release(new); Err(e) }
            }
        }
        /// Waits up to `ms` for a connection.
        pub fn accept_within(&mut self, window: &mut Window, ms: u64) -> Result<TcpStream, Error> {
            let began = sex_pdx::get_ticks();
            loop {
                if let Some(s) = self.accept(window)? { return Ok(s); }
                if sex_pdx::get_ticks().saturating_sub(began) > ms { return Err(Error::TooSlow); }
                pause();
            }
        }
        pub fn close(self, window: &mut Window) { close(window, self.flow); }
    }

    /// A UDP socket of this program, over either family.
    pub struct UdpSocket { flow: Flow, port: u16 }
    impl UdpSocket {
        /// On `port`, or on one the service picks when 0. The same rules as `TcpListener`.
        pub fn bind(window: &mut Window, port: u16) -> Result<UdpSocket, Error> {
            let flow = take_flow()?;
            match call_on(window, flow, w::UDP_BIND, port as u64).and_then(ok) {
                Ok(port) => Ok(UdpSocket { flow, port: port as u16 }),
                Err(e) => { release(flow); Err(e) }
            }
        }
        pub fn local_port(&self) -> u16 { self.port }
        /// Queues one datagram; false when the queue has no room yet. Payloads past one
        /// frame (1452 bytes over IPv6, 1472 over IPv4) are refused.
        pub fn send_to(&mut self, window: &mut Window, bytes: &[u8], to: &IpAddr, port: u16) -> Result<bool, Error> {
            if bytes.len() > w::REGION_BYTES - w::ENDPOINT_BYTES { return Err(Error::TooLarge); }
            let _turn = Turn::take();
            let region = region()?;
            put_ip(region, to);
            region[17..19].copy_from_slice(&port.to_be_bytes());
            region[w::ENDPOINT_BYTES..w::ENDPOINT_BYTES + bytes.len()].copy_from_slice(bytes);
            let r = call_on(window, self.flow, w::UDP_SEND, bytes.len() as u64)?;
            if r.0 == w::INVALID { return Err(Error::TooLarge); }
            Ok(ok_status(r)? == w::OK)
        }
        /// One datagram that came, if any: its length (cut at `out.len()`), sender and port.
        pub fn recv_from(&mut self, window: &mut Window, out: &mut [u8]) -> Result<Option<(usize, IpAddr, u16)>, Error> {
            let _turn = Turn::take();
            let r = call_on(window, self.flow, w::UDP_RECEIVE, out.len() as u64)?;
            if ok_status(r)? != w::OK { return Ok(None); }
            let region = region()?;
            let n = (r.1 as usize).min(out.len());
            out[..n].copy_from_slice(&region[w::ENDPOINT_BYTES..w::ENDPOINT_BYTES + n]);
            let (from, port) = endpoint(region).ok_or(Error::Failed)?;
            Ok(Some((n, from, port)))
        }
        /// Waits up to `ms` for a datagram.
        pub fn recv_from_within(&mut self, window: &mut Window, out: &mut [u8], ms: u64) -> Result<(usize, IpAddr, u16), Error> {
            let began = sex_pdx::get_ticks();
            loop {
                if let Some(d) = self.recv_from(window, out)? { return Ok(d); }
                if sex_pdx::get_ticks().saturating_sub(began) > ms { return Err(Error::TooSlow); }
                pause();
            }
        }
        pub fn close(self, window: &mut Window) { close(window, self.flow); }
    }

    /// One HTTP/1.1 request on a flow of its own, read a step at a time, so a program can
    /// keep several going at once (the service makes flows as they are asked for)
    /// and do other work between steps. `start` connects and sends; `poll` reads what
    /// has arrived; `finish` decodes the reply. One that is given up on is `cancel`led,
    /// or its flow stays held until the program ends.
    pub struct Exchange {
        flow: Flow, get_head: bool, raw: alloc::vec::Vec<u8>, cap: usize, max: usize,
        head_end: Option<usize>, framing: Option<sex_fetch::Framing>, chunks: sex_fetch::ChunkScan,
        began: u64, start: u64, last_poll: u64, idle: u32, calls: u32, empty: u32, peer_done: bool, whole: bool,
        setup: Setup, host: alloc::string::String, port: u16, tls: bool, out: alloc::vec::Vec<u8>,
        /// Where the name led, in the order to try, and which one is being tried.
        addresses: [Option<IpAddr>; 2], trying: usize, connect_at: u64,
        /// On a connection an earlier exchange left open (keep-alive).
        reused: bool,
        /// Where the reply's body ended exactly, once its framing says so.
        body_end: Option<usize>,
        /// Body bytes `stream` has handed out (and taken from `raw`).
        drained: usize,
        /// The Leeloo keychain entry the request names (`{{secret NAME}}`), and whether
        /// Files has authorized this flow for it.
        secret: Option<(alloc::string::String, bool)>,
        timing: ExchangeTiming,
    }
    #[path = "net_exchange_timing.rs"]
    mod exchange_timing;
    use exchange_timing::{ExchangePhase, ExchangeTiming};
    fn exchange_phase(setup: Setup) -> ExchangePhase {
        match setup {
            Setup::Up => ExchangePhase::Up,
            Setup::Resolve { .. } => ExchangePhase::Dns,
            Setup::Connect { .. } => ExchangePhase::Connect,
            Setup::Tls { .. } => ExchangePhase::Tls,
            Setup::Send { .. } => ExchangePhase::Send,
            Setup::Done => ExchangePhase::Receive,
        }
    }
    /// Connections whose last reply ended cleanly and that the site keeps open: host,
    /// port, TLS, the flow, and since when it has been idle.
    static mut IDLE: alloc::vec::Vec<(alloc::string::String, u16, bool, Flow, u64)> = alloc::vec::Vec::new();
    /// Sites close idle connections after a while (often a minute); older ones are not tried.
    const IDLE_KEEP_TICKS: u64 = 30_000;
    const IDLE_MAX: usize = 32;
    fn idle_flows() -> &'static mut alloc::vec::Vec<(alloc::string::String, u16, bool, Flow, u64)> { unsafe { &mut *core::ptr::addr_of_mut!(IDLE) } }
    /// Closes idle connections that are too old to trust.
    fn forget_stale(window: &mut Window) {
        let now = sex_pdx::get_ticks();
        let idle = idle_flows();
        while let Some(i) = idle.iter().position(|e| now.saturating_sub(e.4) >= IDLE_KEEP_TICKS) { let e = idle.remove(i); close(window, e.3); }
    }
    /// Where an exchange is on its way to sending: each `poll` makes one call, so a slow
    /// name, connection or handshake never holds up the others.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Setup { Up, Resolve { asked: bool }, Connect { asked: bool }, Tls { asked: bool }, Send { at: usize }, Done }
    /// The exchange of this program whose question the resolver is answering: it answers
    /// one question per caller at a time.
    static mut RESOLVING: Option<Flow> = None;
    /// Names this program has looked up lately: name, addresses (in the order to try), when.
    static mut NAMES: alloc::vec::Vec<(alloc::string::String, [Option<IpAddr>; 2], u64)> = alloc::vec::Vec::new();
    const NAME_KEEP_TICKS: u64 = 300_000;
    /// How long a connection to one of a name's addresses may take before the next is tried.
    const NEXT_ADDRESS_TICKS: u64 = 3_000;
    fn remembered(host: &str) -> Option<[Option<IpAddr>; 2]> {
        let now = sex_pdx::get_ticks();
        let names = unsafe { &mut *core::ptr::addr_of_mut!(NAMES) };
        names.retain(|(_, _, at)| now.saturating_sub(*at) < NAME_KEEP_TICKS);
        names.iter().find(|(n, _, _)| n == host).map(|(_, a, _)| *a)
    }
    fn remember(host: &str, address: [Option<IpAddr>; 2]) {
        let names = unsafe { &mut *core::ptr::addr_of_mut!(NAMES) };
        names.retain(|(n, _, _)| n != host);
        if names.len() >= 256 { names.remove(0); }
        names.push((alloc::string::String::from(host), address, sex_pdx::get_ticks()));
    }
    fn numeric(host: &[u8]) -> Option<[Option<IpAddr>; 2]> { IpAddr::parse(host).map(|a| [Some(a), None]) }
    impl Exchange {
        /// Takes a flow number for `req` (with `cookie`, the jar's value for its address)
        /// and returns at once: `poll` resolves, connects, encrypts, sends and then reads,
        /// one call per step. Bodies larger than `max` after decoding fail.
        pub fn start(window: &mut Window, req: &sex_fetch::Request, cookie: Option<&str>, max: usize) -> Result<Exchange, Error> {
            let url = sex_fetch::Url::parse(req.url).map_err(|_| Error::Address)?;
            let bytes = sex_fetch::encode(req, &url, cookie).map_err(|_| Error::Address)?;
            // Room for the head, the framing and the body; decoding checks `max` again.
            let cap = max.saturating_add(sex_fetch::HEAD_MAX).saturating_add(max / 8 + 4096);
            Self::raw(window, &url.host, url.port, url.secure, bytes, req.method.eq_ignore_ascii_case("HEAD"), cap, max)
        }
        /// As `start`, for a request whose head names Leeloo keychain entry `name` with
        /// `{{secret NAME}}` (a header such as `apikey: {{secret nexusmods.com}}`). The
        /// program never holds the value: Files authorizes this flow for the entry, and
        /// the network service fills it in, only for an `https` host the entry names.
        /// Fails with `Error::Keychain` when the entry is not this program's to use.
        pub fn start_secret(window: &mut Window, req: &sex_fetch::Request, cookie: Option<&str>, max: usize, name: &str) -> Result<Exchange, Error> {
            let url = sex_fetch::Url::parse(req.url).map_err(|_| Error::Address)?;
            if !url.secure { return Err(Error::Keychain); }
            let mut ex = Self::start(window, req, cookie, max)?;
            let head = find(&ex.out, b"\r\n\r\n").map(|n| n + 4).ok_or(Error::Address)?;
            if head > w::SECRET_SEND_MAX { ex.cancel(window); return Err(Error::Address); }
            ex.secret = Some((alloc::string::String::from(name), false));
            Ok(ex)
        }
        /// Kept for callers written before setup became stepwise; the same as `start`.
        pub fn start_patiently(window: &mut Window, req: &sex_fetch::Request, cookie: Option<&str>, max: usize) -> Result<Exchange, Error> { Self::start(window, req, cookie, max) }
        fn raw(window: &mut Window, host: &str, port: u16, tls: bool, out: alloc::vec::Vec<u8>, get_head: bool, cap: usize, max: usize) -> Result<Exchange, Error> {
            if host.is_empty() || host.len() > 253 { return Err(Error::Address); }
            forget_stale(window);
            let idle = idle_flows();
            // The newest idle connection to the same place goes first.
            let kept = idle.iter().rposition(|e| e.0 == host && e.1 == port && e.2 == tls).map(|i| idle.remove(i).3);
            let flow = match kept { Some(f) => f, None => take_flow()? };
            let now = sex_pdx::get_ticks();
            let setup = if kept.is_some() { Setup::Send { at: 0 } } else { Setup::Up };
            Ok(Exchange { flow, get_head, raw: alloc::vec::Vec::new(), cap, max,
                head_end: None, framing: None, chunks: sex_fetch::ChunkScan::new(), began: now, start: now, last_poll: now, idle: 0, calls: 0, empty: 0, peer_done: false, whole: false,
                setup, host: alloc::string::String::from(host), port, tls, out, addresses: [None; 2], trying: 0, connect_at: 0,
                reused: kept.is_some(), body_end: None, drained: 0, secret: None,
                timing: ExchangeTiming::new(exchange_phase(setup), now) })
        }
        /// A kept connection that failed before any reply byte: the site had closed it.
        /// Start over on a new one (as browsers do), once.
        fn fresh(&mut self, window: &mut Window) -> Result<(), Error> {
            sex_pdx::serial_record!("[net.kept.retry] flow={} sent={}", self.flow.0, matches!(self.setup, Setup::Done) as u8);
            close(window, self.flow);
            self.flow = take_flow()?;
            self.reused = false;
            // A keychain grant was for the old flow.
            if let Some((_, authorized)) = self.secret.as_mut() { *authorized = false; }
            self.setup = Setup::Up;
            self.timing.enter(ExchangePhase::Up, sex_pdx::get_ticks());
            self.timing.retries += 1;
            self.peer_done = false;
            self.began = sex_pdx::get_ticks();
            Ok(())
        }
        /// One step of setting up: a single call to the network service.
        fn set_up(&mut self, window: &mut Window) -> Result<(), Error> {
            // One call per step; its region use stays inside the turn.
            let _turn = Turn::take();
            let flow = self.flow;
            let mut moved = true;
            match self.setup {
                Setup::Up => {
                    let r = call(window, w::UP, 0)?; ok(r)?;
                    if r.0 == w::OK {
                        let known = numeric(self.host.as_bytes()).or_else(|| remembered(&self.host));
                        self.setup = match known { Some(a) => { self.addresses = a; self.trying = 0; Setup::Connect { asked: false } } None => Setup::Resolve { asked: false } };
                    } else { moved = false; }
                }
                Setup::Resolve { asked } => {
                    let held = unsafe { *core::ptr::addr_of!(RESOLVING) };
                    if !asked && held.is_some_and(|f| f != flow) { moved = false; }
                    else {
                        let data = region()?;
                        let len = if asked { 0 } else {
                            data[..self.host.len()].copy_from_slice(self.host.as_bytes());
                            self.host.len() as u64
                        };
                        let reply = call(window, w::RESOLVE_ALL, len);
                        if asked && !matches!(reply, Ok((w::WAIT, _))) { unsafe { RESOLVING = None; } }
                        match reply? {
                            (w::BUSY, _) if !asked => moved = false,
                            (w::WAIT, _) => {
                                unsafe { RESOLVING = Some(flow); }
                                self.setup = Setup::Resolve { asked: true };
                                moved = !asked;
                            }
                            reply => {
                                self.addresses = resolved_addresses(reply, data)?;
                                remember(&self.host, self.addresses);
                                self.trying = 0;
                                self.setup = Setup::Connect { asked: false };
                            }
                        }
                    }
                }
                Setup::Connect { asked: false } => {
                    let address = self.addresses[self.trying].ok_or(Error::NoName)?;
                    put_ip(region()?, &address);
                    let r = call_on(window, flow, w::CONNECT_TO, self.port as u64)?;
                    let next = self.addresses.get(self.trying + 1).copied().flatten().is_some();
                    if r.0 == w::BUSY { moved = false; }
                    // An address the machine cannot reach at all (an IPv6 one with no route)
                    // is refused at once: go on to the next, as when it fails to answer.
                    else if r.0 != w::OK && next { sex_pdx::serial_record!("[net.connect.next] status={}", r.0); self.trying += 1; }
                    else { ok(r)?; self.setup = Setup::Connect { asked: true }; self.connect_at = sex_pdx::get_ticks(); }
                }
                Setup::Connect { asked: true } => {
                    let state = ok(call_on(window, flow, w::STATE, 0)?)?;
                    // A name's next address is tried when the first fails or is slow (the
                    // Happy Eyeballs order: IPv6, then IPv4).
                    let next = self.addresses.get(self.trying + 1).copied().flatten().is_some();
                    let slow = sex_pdx::get_ticks().saturating_sub(self.connect_at) > NEXT_ADDRESS_TICKS;
                    match state {
                        w::STATE_OPEN => self.setup = if self.tls { Setup::Tls { asked: false } } else { Setup::Send { at: 0 } },
                        w::STATE_OPENING if !(next && slow) => moved = false,
                        _ if next => { self.trying += 1; self.setup = Setup::Connect { asked: false }; }
                        _ => return Err(Error::Connect),
                    }
                }
                Setup::Tls { asked: false } => {
                    region()?[..self.host.len()].copy_from_slice(self.host.as_bytes());
                    ok(call_on(window, flow, w::TLS_START, self.host.len() as u64)?)?;
                    self.setup = Setup::Tls { asked: true };
                }
                Setup::Tls { asked: true } => match ok(call_on(window, flow, w::TLS_STAGE, 0)?)? {
                    w::TLS_READY => self.setup = Setup::Send { at: 0 },
                    w::TLS_HANDSHAKE => moved = false,
                    w::TLS_FAILED_CERTIFICATE => return Err(Error::Certificate),
                    _ => return Err(Error::Secure),
                },
                Setup::Send { at: 0 } if self.secret.is_some() => {
                    // The head goes whole, with the key filled in by the network service.
                    let head = find(&self.out, b"\r\n\r\n").map_or(self.out.len(), |n| n + 4);
                    if let Some((name, authorized)) = self.secret.as_mut() {
                        if !*authorized {
                            crate::keychain::authorize(flow.0, name).map_err(|_| Error::Keychain)?;
                            *authorized = true;
                        }
                    }
                    region()?[..head].copy_from_slice(&self.out[..head]);
                    match call_on(window, flow, w::SEND_SECRET, head as u64)? {
                        (w::OK, _) => self.setup = Setup::Send { at: head },
                        (w::WAIT, _) => moved = false,
                        (w::DENIED, _) => return Err(Error::Keychain),
                        r => { ok(r)?; return Err(Error::Failed); }
                    }
                }
                Setup::Send { at } => {
                    if at < self.out.len() {
                        let region = region()?;
                        let n = (self.out.len() - at).min(region.len());
                        region[..n].copy_from_slice(&self.out[at..at + n]);
                        let took = ok(call_on(window, flow, w::SEND, n as u64)?)? as usize;
                        if took == 0 { moved = false; }
                        self.setup = Setup::Send { at: at + took };
                    } else {
                        if self.tls { ok(call_on(window, flow, w::FINISH_REQUEST, 0)?)?; }
                        // A kept connection may turn out closed: keep the request to send again.
                        if !self.reused { self.out = alloc::vec::Vec::new(); }
                        self.setup = Setup::Done;
                    }
                }
                Setup::Done => {}
            }
            if moved { self.idle = 0; self.began = sex_pdx::get_ticks(); } else { self.idle += 1; }
            self.timing.enter(exchange_phase(self.setup), sex_pdx::get_ticks());
            Ok(())
        }
        /// Polls in a row that found nothing new; a caller with nothing else to do
        /// yields while this is small and sleeps once it grows.
        pub fn idle(&self) -> u32 { self.idle }
        /// The transport operation being polled, including when it just failed.
        pub fn phase(&self) -> &'static str {
            match exchange_phase(self.setup) {
                ExchangePhase::Up => "up",
                ExchangePhase::Dns => "dns",
                ExchangePhase::Connect => "connect",
                ExchangePhase::Tls => "tls",
                ExchangePhase::Send => "send",
                ExchangePhase::Receive => "receive",
            }
        }
        /// Bytes of the reply so far, before decoding.
        pub fn received(&self) -> usize { self.raw.len() }
        fn enough(&mut self) -> bool {
            let seen = &self.raw[..];
            if self.head_end.is_none() {
                match sex_fetch::parse_head(seen) {
                    Ok(Some((h, at))) => { self.head_end = Some(at); self.framing = h.framing(if self.get_head { "HEAD" } else { "GET" }).ok(); }
                    Ok(None) => return false,
                    Err(_) => return true,
                }
            }
            let body = &seen[self.head_end.unwrap_or(0)..];
            match self.framing {
                Some(sex_fetch::Framing::Chunked) => match self.chunks.advance(body) { Ok(None) => false, Ok(Some(end)) => { self.body_end = Some(end); true } Err(_) => true },
                Some(sex_fetch::Framing::Length(n)) => { let done = (body.len() + self.drained) as u64 >= n; if done { self.body_end = Some(n as usize); } done }
                Some(sex_fetch::Framing::Empty) => { self.body_end = Some(0); true }
                Some(f) => sex_fetch::complete(f, body).unwrap_or(true),
                None => true,
            }
        }
        /// One step: takes what has arrived. True once the reply is whole (or the peer
        /// closed); the flow is closed then. An error closes it too.
        pub fn poll(&mut self, window: &mut Window) -> Result<bool, Error> {
            if self.whole { return Ok(true); }
            let now = sex_pdx::get_ticks();
            let gap = now.saturating_sub(core::mem::replace(&mut self.last_poll, now));
            let idle = now.saturating_sub(self.began);
            let phase = self.phase();
            let result = self.poll_ready(window);
            if idle > 60_000 {
                // Setup and receive advance began on progress. A peer close gets
                // one final read for bytes that arrived with the close.
                let expired = result == Ok(false) && !self.peer_done && now.saturating_sub(self.began) > 60_000;
                sex_pdx::serial_record!("[net.poll.deadline] flow={} phase={} gap_ms={} idle_ms={} expired={}",
                    self.flow.0, phase, gap, idle, expired as u8);
                if expired { self.cancel(window); return Err(Error::TooSlow); }
            }
            result
        }
        fn poll_ready(&mut self, window: &mut Window) -> Result<bool, Error> {
            if self.setup != Setup::Done {
                if let Err(e) = self.set_up(window) {
                    if self.reused { self.fresh(window)?; return Ok(false); }
                    self.cancel(window); return Err(e);
                }
                return Ok(false);
            }
            let room = self.cap.saturating_sub(self.raw.len() + self.drained).min(32 * 1024).max(1) as u64;
            let turn = Turn::take();
            let k = match call_on(window, self.flow, w::RECEIVE, room).and_then(ok) {
                Ok(k) => k as usize,
                Err(_) if self.reused && self.raw.is_empty() => { self.fresh(window)?; return Ok(false); }
                Err(e) => { self.cancel(window); return Err(e); }
            };
            self.calls += 1;
            if k > 0 {
                self.timing.first_byte(sex_pdx::get_ticks());
                let take = k.min(self.cap.saturating_sub(self.raw.len() + self.drained));
                let region = region().map_err(|e| { self.cancel(window); e })?;
                self.raw.extend_from_slice(&region[..take]);
                drop(turn);
                self.began = sex_pdx::get_ticks();
                self.idle = 0;
                if self.raw.len() + self.drained >= self.cap || self.enough() { self.end(window); }
                return Ok(self.whole);
            }
            self.empty += 1;
            // Bytes can land between the two calls, so a closed peer gets one last read.
            if self.peer_done {
                if self.reused && self.raw.is_empty() { self.fresh(window)?; return Ok(false); }
                self.end(window); return Ok(true);
            }
            let state = match call_on(window, self.flow, w::STATE, 0).and_then(ok) { Ok(s) => s, Err(e) => { self.cancel(window); return Err(e); } };
            self.peer_done = matches!(state, w::STATE_PEER_CLOSED | w::STATE_CLOSED);
            self.idle += 1;
            Ok(false)
        }
        /// A person's explicit pause stops RECEIVE calls. Exclude that time
        /// from the 60-second no-byte deadline when the same flow resumes.
        pub fn resume_after_pause(&mut self) { self.began = sex_pdx::get_ticks(); }
        fn end(&mut self, window: &mut Window) {
            // Take the transfer end timestamp before closing or parking the flow.
            let now = sex_pdx::get_ticks();
            self.whole = true;
            // Keep the connection when the reply ended exactly where its framing said and
            // the site keeps it open; otherwise let it go.
            let keep = !self.peer_done && self.head_end.is_some_and(|h| self.body_end.is_some_and(|b| h + b == self.raw.len() + self.drained))
                && sex_fetch::parse_head(&self.raw).ok().flatten().is_some_and(|(head, _)| head.keeps_connection(self.raw.starts_with(b"HTTP/1.0")));
            if keep {
                let idle = idle_flows();
                if idle.len() >= IDLE_MAX { let e = idle.remove(0); close(window, e.3); }
                idle.push((core::mem::take(&mut self.host), self.port, self.tls, self.flow, sex_pdx::get_ticks()));
            } else {
                close(window, self.flow);
            }
            sex_pdx::serial_record!("[net.receive.stats] bytes={} calls={} empty={} ticks={} flow={} reused={} kept={} retry={} up_ms={} dns_ms={} connect_ms={} tls_ms={} send_ms={} first_byte_ms={} body_ms={}", self.raw.len() + self.drained, self.calls, self.empty, now.saturating_sub(self.start), self.flow.0, self.reused as u8, keep as u8, self.timing.retries, self.timing.up, self.timing.dns, self.timing.connect, self.timing.tls, self.timing.send, self.timing.first_byte_wait(), self.timing.body_time(now));
        }
        /// Tighten the response limit when navigation discovers the body is media.
        /// Keep the decompressor and the transport under the same limits as a fresh exchange.
        pub fn limit_body(&mut self, max: usize) {
            self.max = self.max.min(max);
            self.cap = self.cap.min(max.saturating_add(sex_fetch::HEAD_MAX).saturating_add(max / 8 + 4096));
        }
        /// The reply's head, once it has arrived.
        pub fn head(&self) -> Option<sex_fetch::Head> {
            self.head_end?;
            sex_fetch::parse_head(&self.raw).ok().flatten().map(|(h, _)| h)
        }
        /// Chunked transport bytes received so far, including framing. The caller
        /// uses an independent ChunkScan to deliver payload while poll tracks EOF.
        pub fn chunked_body(&self) -> Option<&[u8]> {
            if self.framing != Some(sex_fetch::Framing::Chunked) { return None; }
            self.raw.get(self.head_end?..)
        }
        /// For a reply whose body can be used as it arrives (a length or an until-close
        /// body, not compressed, not chunked): moves the body bytes that came since the
        /// last call to the end of `into` and gives the body's length, if the head said
        /// it. `None` while the head is still coming or when the body must be read whole
        /// (then `finish` as usual). Once bytes are taken this way, `finish` has no body.
        pub fn stream(&mut self, into: &mut alloc::vec::Vec<u8>) -> Option<Option<u64>> {
            let at = self.head_end?;
            let total = match self.framing? { sex_fetch::Framing::Length(n) => Some(n), sex_fetch::Framing::UntilClose => None, _ => return None };
            let head = sex_fetch::parse_head(&self.raw).ok().flatten()?.0;
            if head.get("content-encoding").is_some_and(|e| !e.trim().eq_ignore_ascii_case("identity")) { return None; }
            // A length body ends there: bytes past it belong to no one.
            let end = total.map_or(self.raw.len(), |n| self.raw.len().min(at + (n as usize).saturating_sub(self.drained)));
            if end > at {
                if into.try_reserve(end - at).is_err() { return None; }
                into.extend_from_slice(&self.raw[at..end]);
                self.drained += end - at;
                self.raw.drain(at..end);
            }
            Some(total)
        }
        /// Gives the exchange up and lets its flow go.
        pub fn cancel(&mut self, window: &mut Window) {
            if unsafe { *core::ptr::addr_of!(RESOLVING) } == Some(self.flow) { unsafe { RESOLVING = None; } }
            if !self.whole { self.whole = true; close(window, self.flow); }
        }
        /// The reply, unframed and decompressed. Call once `poll` said true.
        pub fn finish(self) -> Result<Response, Error> {
            let (head, at) = match sex_fetch::parse_head(&self.raw) { Ok(Some(h)) => h, _ => return Err(Error::Failed) };
            let method = if self.get_head { "HEAD" } else { "GET" };
            match sex_fetch::decode(&head, method, &self.raw[at..], self.max) {
                Ok(body) => Ok(Response { head, body }),
                Err(sex_fetch::Error::TooLarge) => Err(Error::TooLarge),
                Err(_) => Err(Error::Failed),
            }
        }
    }
    /// A connection that stays open both ways (a WebSocket after its handshake): the
    /// same setup as an [`Exchange`] (name, Happy Eyeballs, TLS), then bytes in and out
    /// for as long as both ends like. Every call is one step and returns at once.
    pub struct Duplex { ex: Exchange, sent_first: bool }
    impl Duplex {
        /// Starts connecting to `host`:`port` (TLS when `tls`), sending `first` once up.
        pub fn start(window: &mut Window, host: &str, port: u16, tls: bool, first: alloc::vec::Vec<u8>) -> Result<Duplex, Error> {
            if host.is_empty() || host.len() > 253 { return Err(Error::Address); }
            forget_stale(window);
            let flow = take_flow()?;
            let now = sex_pdx::get_ticks();
            let ex = Exchange { flow, get_head: false, raw: alloc::vec::Vec::new(), cap: usize::MAX, max: usize::MAX,
                head_end: None, framing: None, chunks: sex_fetch::ChunkScan::new(), began: now, start: now, last_poll: now, idle: 0, calls: 0, empty: 0, peer_done: false, whole: false,
                setup: Setup::Up, host: alloc::string::String::from(host), port, tls, out: first, addresses: [None; 2], trying: 0, connect_at: 0,
                reused: false, body_end: None, drained: 0, secret: None,
                timing: ExchangeTiming::new(ExchangePhase::Up, now) };
            Ok(Duplex { ex, sent_first: false })
        }
        /// True once connected and the first bytes are sent.
        pub fn ready(&self) -> bool { self.ex.setup == Setup::Done }
        /// Where setting up has got to, for logs: up, resolve, connect, tls, send, done.
        pub fn stage(&self) -> &'static str {
            match self.ex.setup { Setup::Up => "up", Setup::Resolve { .. } => "resolve", Setup::Connect { .. } => "connect", Setup::Tls { .. } => "tls", Setup::Send { .. } => "send", Setup::Done => "done" }
        }
        /// One step: moves setup on, or takes what arrived into `into`. True when
        /// anything happened. An error means the connection is gone.
        pub fn poll(&mut self, window: &mut Window, into: &mut alloc::vec::Vec<u8>) -> Result<bool, Error> {
            if self.ex.whole { return Err(Error::Failed); }
            if self.ex.setup != Setup::Done {
                // Setting up may not take more than thirty seconds.
                if sex_pdx::get_ticks().saturating_sub(self.ex.start) > 30_000 { self.close(window); return Err(Error::TooSlow); }
                if let Err(e) = self.ex.set_up(window) { self.close(window); return Err(e); }
                if self.ex.setup == Setup::Done { self.sent_first = true; }
                return Ok(self.ex.idle == 0);
            }
            let turn = Turn::take();
            let k = match call_on(window, self.ex.flow, w::RECEIVE, 32 * 1024).and_then(ok) { Ok(k) => k as usize, Err(e) => { drop(turn); self.close(window); return Err(e); } };
            if k > 0 { into.extend_from_slice(&region()?[..k]); return Ok(true); }
            drop(turn);
            let state = call_on(window, self.ex.flow, w::STATE, 0).and_then(ok)?;
            if matches!(state, w::STATE_PEER_CLOSED | w::STATE_CLOSED) { self.close(window); return Err(Error::Failed); }
            Ok(false)
        }
        /// Sends `bytes` (once ready), waiting for room up to ten seconds.
        pub fn send(&mut self, window: &mut Window, mut bytes: &[u8]) -> Result<(), Error> {
            if !self.ready() || self.ex.whole { return Err(Error::Failed); }
            let mut moved = sex_pdx::get_ticks();
            while !bytes.is_empty() {
                let _turn = Turn::take();
                let region = region()?;
                let n = bytes.len().min(region.len());
                region[..n].copy_from_slice(&bytes[..n]);
                let took = ok(call_on(window, self.ex.flow, w::SEND, n as u64)?)? as usize;
                bytes = &bytes[took..];
                if took > 0 { moved = sex_pdx::get_ticks(); } else if sex_pdx::get_ticks().saturating_sub(moved) > 10_000 { return Err(Error::TooSlow); } else { drop(_turn); pause(); }
            }
            if self.ex.tls { ok(call_on(window, self.ex.flow, w::FINISH_REQUEST, 0)?)?; }
            Ok(())
        }
        /// Lets the connection go.
        pub fn close(&mut self, window: &mut Window) { self.ex.cancel(window); }
    }

    /// Waits on one exchange to the end, yielding while bytes are flowing.
    fn wait(window: &mut Window, ex: &mut Exchange) -> Result<(), Error> {
        // While bytes are flowing the next frame is usually a scheduler turn away:
        // yield first, and sleep a tick only once the flow has gone quiet.
        while !ex.poll(window)? { if ex.idle() > 64 { pause(); } else if ex.idle() > 0 { sex_pdx::sys_yield(); } }
        Ok(())
    }

    /// Sends one HTTP/1.1 request (any method, headers, body) and reads the reply,
    /// undoing chunked framing and gzip/deflate. `cookie` is the jar's `Cookie` value
    /// for this address. Redirects are the caller's to follow (each hop may set
    /// cookies). Bodies larger than `max` after decoding fail.
    pub fn request(window: &mut Window, req: &sex_fetch::Request, cookie: Option<&str>, max: usize) -> Result<Response, Error> {
        let mut ex = Exchange::start(window, req, cookie, max)?;
        wait(window, &mut ex)?;
        ex.finish()
    }

    /// Fetches `url` into `out` and keeps the headers, so a caller can follow redirects
    /// and read the content type.
    pub fn fetch(window: &mut Window, url: &[u8], out: &mut [u8]) -> Result<Reply, Error> {
        exchange(window, url, b"GET", &[], None, None, out)
    }
    /// Fetches an inclusive byte range. Inspect status 206 and Content-Range.
    pub fn fetch_range(window: &mut Window, url: &[u8], start: u64, end: u64, out: &mut [u8]) -> Result<Reply, Error> {
        fetch_range_with(window, url, start, end, None, out)
    }
    /// [`fetch_range`] with `Authorization: Bearer TOKEN`, for workers that need it.
    pub fn fetch_range_with(window: &mut Window, url: &[u8], start: u64, end: u64, bearer: Option<&[u8]>, out: &mut [u8]) -> Result<Reply, Error> {
        if end < start || end - start >= 32 * 1024 { return Err(Error::Address); }
        exchange(window, url, b"GET", &[], Some((start, end)), bearer, out)
    }
    /// Sends a bounded binary request through this run's optional network grant.
    pub fn post(window: &mut Window, url: &[u8], body: &[u8], out: &mut [u8]) -> Result<Reply, Error> {
        post_with(window, url, body, None, out)
    }
    /// [`post`] with `Authorization: Bearer TOKEN`, for workers that need it.
    pub fn post_with(window: &mut Window, url: &[u8], body: &[u8], bearer: Option<&[u8]>, out: &mut [u8]) -> Result<Reply, Error> {
        if body.len() > 32 * 1024 { return Err(Error::Address); }
        exchange(window, url, b"POST", body, None, bearer, out)
    }
    /// A bearer token is 1..=256 visible ASCII bytes: nothing that could end the header.
    pub fn bearer_ok(token: &[u8]) -> bool {
        (1..=256).contains(&token.len()) && token.iter().all(|b| (0x21..=0x7e).contains(b))
    }
    fn decimal(mut value: usize, out: &mut [u8; 20]) -> &[u8] {
        let mut at = out.len();
        loop { at -= 1; out[at] = b'0' + (value % 10) as u8; value /= 10; if value == 0 { break; } }
        &out[at..]
    }
    fn exchange(window: &mut Window, url: &[u8], method: &[u8], body: &[u8], range: Option<(u64, u64)>, bearer: Option<&[u8]>, out: &mut [u8]) -> Result<Reply, Error> {
        if bearer.is_some_and(|t| !bearer_ok(t)) { return Err(Error::Address); }
        let (rest, tls) = match (url.strip_prefix(b"https://"), url.strip_prefix(b"http://")) { (Some(r), _) => (r, true), (_, Some(r)) => (r, false), _ => return Err(Error::Address) };
        let split = rest.iter().position(|b| *b == b'/').unwrap_or(rest.len());
        let (authority, path) = (&rest[..split], if split == rest.len() { &b"/"[..] } else { &rest[split..] });
        // `[v6]:port` keeps its brackets in the host; the colon to split at follows them.
        let colon = match authority.iter().position(|b| *b == b']') { Some(end) => authority[end..].iter().position(|b| *b == b':').map(|i| end + i), None => authority.iter().position(|b| *b == b':') };
        let (host, port) = match colon {
            Some(i) => (&authority[..i], authority[i + 1..].iter().try_fold(0u32, |v, b| b.is_ascii_digit().then(|| v * 10 + (*b - b'0') as u32)).filter(|p| (1..=65535).contains(p)).ok_or(Error::Address)? as u16),
            None => (authority, if tls { 443 } else { 80 }),
        };
        // HTTP/1.0, so the reply needs no chunk decoding and ends when the peer closes.
        let mut request = [0u8; 900];
        let mut length_buf = [0u8; 20];
        let body_len = decimal(body.len(), &mut length_buf);
        let mut range_start_buf = [0u8; 20];
        let mut range_end_buf = [0u8; 20];
        let (range_head, range_start, range_dash, range_end, range_tail): (&[u8], &[u8], &[u8], &[u8], &[u8]) = match range {
            Some((start, end)) => (b"Range: bytes=", decimal(start as usize, &mut range_start_buf), b"-", decimal(end as usize, &mut range_end_buf), b"\r\n"),
            None => (b"", b"", b"", b"", b""),
        };
        let (auth_head, auth_token, auth_tail): (&[u8], &[u8], &[u8]) = match bearer {
            Some(token) => (b"Authorization: Bearer ", token, b"\r\n"),
            None => (b"", b"", b""),
        };
        let parts: [&[u8]; 17] = [method, b" ", path, b" HTTP/1.0\r\nHost: ", host,
            b"\r\nUser-Agent: SexOS\r\nAccept: */*\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nContent-Length: ", body_len, b"\r\n", range_head, range_start, range_dash, range_end, range_tail, auth_head, auth_token, auth_tail, b"\r\n"];
        let mut n = 0;
        for p in parts { if n + p.len() > request.len() { return Err(Error::Address); } request[n..n + p.len()].copy_from_slice(p); n += p.len(); }
        let host = core::str::from_utf8(host).map_err(|_| Error::Address)?;
        let mut request_bytes = request[..n].to_vec();
        request_bytes.extend_from_slice(body);
        let mut ex = Exchange::raw(window, host, port, tls, request_bytes, false, out.len().max(1), out.len())?;
        wait(window, &mut ex)?;
        let got = ex.raw.len().min(out.len());
        out[..got].copy_from_slice(&ex.raw[..got]);
        let end = find(&out[..got], b"\r\n\r\n").ok_or(Error::Failed)?;
        let line = &out[..find(&out[..end + 2], b"\r\n").unwrap_or(end)];
        let status = line.split(|b| *b == b' ').nth(1).and_then(|c| core::str::from_utf8(c).ok()?.parse::<u32>().ok()).unwrap_or(0);
        Ok(Reply { status, body: end + 4, end: got })
    }
}
