// SPDX-License-Identifier: GPL-3.0-only
//! The session lock and the idle policy (workstream B6/B7).
//!
//! Super+Esc locks. While locked, every key, click and pointer move stays here: no
//! program sees input, and Display paints only the lock surface and the cursor (which
//! still follows the pointer). Typed characters go
//! to a buffer this module wipes after each try; Enter sends them to Files, which
//! answers whether they match the stored Argon2id hash (`sex_config::secret`). With no
//! password set, Enter unlocks.
//!
//! The lock card shows the account's name: after the password state, the Shell asks
//! Files for the account (`sex_config::account`) one answer at a time and hands the
//! name to Display (`screen_state::OP_LOCK_NAME`). Enter cuts that short, since Files
//! keeps one unsent reply per caller and the password check matters more.
//!
//! Idle: with no input for the times in settings (`session.*`), the screen dims, then
//! locks (if `session.lock_on_idle`), then goes off. Any input brings it back; the
//! input that wakes a dimmed or dark screen does nothing else. While a program's sound
//! plays (Bell says so), idle starts again instead (`idle_media`).
use sex_config::{account as acct, id, secret as p};
use sex_pdx::screen_state::{self as s, Lock};
use crate::idle_media::{Inhibit, Step};
use crate::lock_wink as wink;

const FILES_PD: u32 = 11;
const MINUTE: u64 = 60_000;
const ENTER: u8 = 0x1C;
const ENTER_PAD: u8 = 0x9C;
const BACKSPACE: u8 = 0x0E;
const ESC: u8 = 0x01;
const SHIFT_L: u8 = 0x2A;
const SHIFT_R: u8 = 0x36;
const CTRL_L: u8 = 0x1D;
const CTRL_R: u8 = 0x61;
const TAB: u8 = 0x0F;
const SPACE: u8 = 0x39;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked { Nothing, State, Check, Info, Name(u8), Challenge(u8), SignIn }

struct Session {
    lock: Lock,
    typed: [u8; p::MAX],
    asked: Asked,
    /// When the request in `asked` went out.
    asked_at: u64,
    shift: bool,
    ctrl: bool,
    mode: u8,
    last_input: u64,
    /// (mode, lock word) Display last took; None until it took one.
    shown: Option<(u8, u64)>,
    /// This lock already logged a pointer move.
    pointer_logged: bool,
    name: [u8; acct::NAME_MAX],
    name_len: u8,
    picture: u16,
    /// Display has the name in `name`.
    name_shown: bool,
    /// Enter was pressed while another answer was on its way.
    enter_waiting: bool,
    /// The Wink challenge as it comes from Files, six bytes an answer.
    challenge: [u8; 36],
}

static mut SESSION: Session = Session {
    lock: Lock { locked: false, typed: 0, say: s::SAY_PROMPT },
    typed: [0; p::MAX], asked: Asked::Nothing, asked_at: 0, shift: false, ctrl: false, mode: s::NORMAL, last_input: 0, shown: None,
    name: [0; acct::NAME_MAX], name_len: 0, picture: 0, name_shown: false, enter_waiting: false, pointer_logged: false,
    challenge: [0; 36],
};
fn session() -> &'static mut Session { unsafe { &mut *core::ptr::addr_of_mut!(SESSION) } }

pub fn locked() -> bool { session().lock.locked }

/// A password request is waiting for Files' answer. Files keeps one unsent reply per
/// caller, so other Shell requests to Files wait until it is answered.
pub fn busy() -> bool { session().asked != Asked::Nothing }

/// Files lost the request or restarted: give up waiting after this long (a check may
/// also open the encrypted home, which takes a key derivation of its own).
const ANSWER_TICKS: u64 = 60_000;

fn show(se: &mut Session) {
    let want = (se.mode, se.lock.word());
    if se.shown == Some(want) { return; }
    let ok = sex_pdx::pdx_call(sex_pdx::SLOT_DISPLAY, s::OP_SCREEN_STATE, want.0 as u64, want.1, 0).0 == 0;
    if ok { se.shown = Some(want); }
    sex_pdx::serial_record!("[shell.screen] mode={} locked={} typed={} say={} ok={}", se.mode, se.lock.locked as u8, se.lock.typed, se.lock.say, ok as u8);
}

fn show_name(se: &mut Session) {
    if se.name_shown { return; }
    let n = (se.name_len as usize).min(acct::NAME_MAX);
    let mut ok = true;
    for (a, b, c) in s::name_messages(&se.name[..n], se.picture) {
        ok &= sex_pdx::pdx_call(sex_pdx::SLOT_DISPLAY, s::OP_LOCK_NAME, a, b, c).0 == 0;
    }
    se.name_shown = ok;
    sex_pdx::serial_record!("[shell.lock.name] len={} ok={}", n, ok as u8);
}

fn ask_account(se: &mut Session, verb: u8, key: u16, next: Asked) {
    if files_op(acct::OP, sex_config::wire::request(verb, key), 0) { se.asked = next; se.asked_at = sex_pdx::get_ticks(); }
}

fn wipe(se: &mut Session) {
    for b in se.typed.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; }
    se.lock.typed = 0;
}

fn files(arg0: u64, arg1: u64) -> bool { files_op(p::OP, arg0, arg1) }
fn files_op(op: u64, arg0: u64, arg1: u64) -> bool {
    sex_pdx::pdx_call(sex_pdx::program_store::SHELL_ROUTE_SLOT, op, arg0, arg1, 0).0 == 0
}

/// Locks the session now (Super+Esc, or idle).
pub fn lock() -> bool {
    let se = session();
    if !se.lock.locked {
        se.lock = Lock { locked: true, typed: 0, say: s::SAY_PROMPT };
        se.pointer_logged = false;
        se.shift = false;
        se.ctrl = false;
        wipe(se);
        wink::close();
        // Ask whether a password is set, to say so on the lock surface.
        if se.asked == Asked::Nothing && files(sex_config::wire::request(p::STATE, 0), 0) { se.asked = Asked::State; se.asked_at = sex_pdx::get_ticks(); }
        sex_pdx::serial_record!("[shell.lock] locked=1");
    }
    show(se);
    true
}

fn unlock(se: &mut Session) {
    wink::close();
    se.lock = Lock { locked: false, typed: 0, say: s::SAY_PROMPT };
    se.shift = false;
    se.ctrl = false;
    wipe(se);
    se.last_input = sex_pdx::get_ticks();
    sex_pdx::serial_record!("[shell.lock] locked=0");
    show(se);
}

/// Files' answer to a password request; false for any other message.
pub fn receive(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != 1 || msg.caller_pd != FILES_PD { return false; }
    let se = session();
    if let Some((status, value)) = acct::decode_reply(msg.arg0) {
        match se.asked {
            Asked::Info => {
                se.asked = Asked::Nothing;
                let len = if status == acct::OK { (acct::Info::decode(value).name_len as usize).min(acct::NAME_MAX) } else { 0 };
                se.name_len = len as u8;
                se.picture = if status == acct::OK { acct::Info::decode(value).picture.code() } else { 0 };
                wink::set_phone(status == acct::OK && acct::Info::decode(value).phone);
                se.name_shown = false;
                if len > 0 && se.lock.locked { ask_account(se, acct::NAME, 0, Asked::Name(0)); }
                settle(se);
            }
            Asked::Name(k) => {
                se.asked = Asked::Nothing;
                let len = se.name_len as usize;
                if status != acct::OK { se.name_len = 0; } else {
                    acct::take_piece(&mut se.name, len, k as usize, value);
                    if (k as usize + 1) < acct::pieces(len) && se.lock.locked { ask_account(se, acct::NAME, k as u16 + 1, Asked::Name(k + 1)); }
                }
                settle(se);
            }
            Asked::Challenge(k) => {
                se.asked = Asked::Nothing;
                if status != acct::OK { wink::challenge(None); } else {
                    let at = k as usize * acct::PIECE;
                    se.challenge[at..at + acct::PIECE].copy_from_slice(&value.to_le_bytes()[..acct::PIECE]);
                    if k < 5 { ask_account(se, acct::CHALLENGE, k as u16 + 1, Asked::Challenge(k + 1)); }
                    else { wink::challenge(se.challenge[..32].try_into().ok()); }
                }
                settle(se);
            }
            Asked::SignIn => {
                se.asked = Asked::Nothing;
                if wink::signed_in(status) && se.lock.locked { unlock(se); }
                settle(se);
            }
            _ => {}
        }
        return true;
    }
    let Some(status) = p::decode_reply(msg.arg0) else { return false };
    match se.asked {
        Asked::State => {
            se.asked = Asked::Nothing;
            if se.lock.locked && status == p::NO_PASSWORD { se.lock.say = s::SAY_NO_PASSWORD; show(se); }
            if se.lock.locked && !se.enter_waiting { ask_account(se, acct::INFO, 0, Asked::Info); }
            settle(se);
        }
        Asked::Check => {
            se.asked = Asked::Nothing;
            sex_pdx::serial_record!("[shell.lock.check] status={}", status);
            match status {
                p::OK | p::NO_PASSWORD => unlock(se),
                _ => { se.lock.say = s::SAY_WRONG; show(se); }
            }
        }
        _ => {}
    }
    true
}

/// The ASCII a set-1 key types, if any.
fn typed(code: u8, shift: bool) -> Option<u8> {
    let plain: &[u8; 58] = b"\0\x001234567890-=\0\0qwertyuiop[]\0\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ";
    let upper: &[u8; 58] = b"\0\0!@#$%^&*()_+\0\0QWERTYUIOP{}\0\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 ";
    let c = *if shift { upper } else { plain }.get(code as usize)?;
    (c != 0).then_some(c)
}

fn key(se: &mut Session, code: u8, value: u64) {
    let code = if unsafe { crate::CAPS_AS_CTRL } && code == 0x3A { CTRL_L } else { code };
    if matches!(code, CTRL_L | CTRL_R) {
        se.ctrl = value != 0;
        if value == 0 {
            unsafe {
                let _ = (*core::ptr::addr_of_mut!(crate::WM_CHORDS)).event(code, 0);
                let _ = (*core::ptr::addr_of_mut!(crate::DESKTOP_KEYS)).event(code, 0);
            }
        }
        return;
    }
    match code {
        crate::desktop_keys::KEY_VOLUME_UP if matches!(value, 1 | 2) => {
            unsafe {
                if se.ctrl { crate::mic_volume_key(crate::desktop_keys::VOLUME_STEP); }
                else { crate::volume_key(crate::desktop_keys::VOLUME_STEP); }
            }
            return;
        }
        crate::desktop_keys::KEY_VOLUME_DOWN if matches!(value, 1 | 2) => {
            unsafe {
                if se.ctrl { crate::mic_volume_key(-crate::desktop_keys::VOLUME_STEP); }
                else { crate::volume_key(-crate::desktop_keys::VOLUME_STEP); }
            }
            return;
        }
        crate::desktop_keys::KEY_MUTE if value == 1 => { unsafe { crate::volume_key(0); } return; }
        crate::desktop_keys::KEY_MIC_MUTE if value == 1 => { unsafe { crate::mic_volume_key(0); } return; }
        crate::desktop_keys::KEY_VOLUME_UP | crate::desktop_keys::KEY_VOLUME_DOWN
            | crate::desktop_keys::KEY_MUTE | crate::desktop_keys::KEY_MIC_MUTE => return,
        _ => {}
    }
    if matches!(code, SHIFT_L | SHIFT_R) { se.shift = value != 0; return; }
    // Desktop chords must see releases, or Super would stay held after unlocking.
    if value == 0 { unsafe { let _ = (*core::ptr::addr_of_mut!(crate::WM_CHORDS)).event(code, 0); } return; }
    if se.asked == Asked::Check { return; }
    // The phone sheet: Esc goes back to the password, Enter tries again after a failure.
    if wink::open() {
        match code {
            ESC => wink::close(),
            ENTER | ENTER_PAD | SPACE => wink::again(),
            _ => {}
        }
        show(se);
        return;
    }
    // Tab moves between the password field and "Sign In with Phone...".
    if code == TAB { wink::toggle_focus(); return; }
    if wink::focused() {
        match code {
            ENTER | ENTER_PAD | SPACE => { wipe(se); wink::begin(); show(se); return; }
            ESC => { wink::focus_field(); return; }
            _ => wink::focus_field(),
        }
    }
    match code {
        // Another answer is on its way: check once it is in, so no answer is taken for
        // another (a STATE "OK" is not a CHECK "OK").
        ENTER | ENTER_PAD if se.asked != Asked::Nothing => { se.enter_waiting = true; se.lock.say = s::SAY_CHECKING; }
        ENTER | ENTER_PAD => submit(se),
        BACKSPACE => { if se.lock.typed > 0 { se.lock.typed -= 1; se.typed[se.lock.typed as usize] = 0; } }
        ESC => wipe(se),
        _ => if let Some(c) = typed(code, se.shift) {
            if (se.lock.typed as usize) < p::MAX { se.typed[se.lock.typed as usize] = c; se.lock.typed += 1; }
            if se.lock.say == s::SAY_WRONG { se.lock.say = s::SAY_PROMPT; }
        },
    }
    show(se);
}

/// A click while locked: the card's button, or the sheet's Use Password / Try Again.
fn click(se: &mut Session) {
    let (x, y) = unsafe { (crate::POINTER_X as i64, crate::POINTER_Y as i64) };
    let l = sex_pdx::wink_lock::layout(crate::desktop_width().max(0) as usize, crate::desktop_height().max(0) as usize, sex_pdx::desktop_style::ui_scale(), wink::phone());
    if wink::open() {
        let failed = wink::failed();
        if l.use_password(failed).contains(x, y) { wink::close(); }
        else if failed && l.again.contains(x, y) { wink::again(); }
    } else if wink::phone() && l.button.contains(x, y) {
        wipe(se);
        wink::begin();
    } else if l.field.contains(x, y) {
        wink::focus_field();
    }
    sex_pdx::serial_record!("[shell.lock.click] x={} y={} sheet={}", x, y, wink::open() as u8);
    show(se);
}

/// Asks Files for what the phone sheet needs: the challenge, or the phone's answer.
fn ask_wink(se: &mut Session) {
    if se.asked != Asked::Nothing || !se.lock.locked { return; }
    match wink::want() {
        Some(wink::Want::Challenge) => { ask_account(se, acct::CHALLENGE, 0, Asked::Challenge(0)); if se.asked != Asked::Nothing { wink::challenge_asked(); } }
        Some(wink::Want::SignIn(answer)) => {
            // Only the SIGN_IN at the end is answered (`account::answered`).
            let mut all = true;
            for (a, b) in acct::blob_requests(acct::SIGN_IN, answer) { all &= files_op(acct::OP, a, b); }
            wink::answer_sent();
            if all { se.asked = Asked::SignIn; se.asked_at = sex_pdx::get_ticks(); } else { let _ = wink::signed_in(0xFF); }
        }
        None => {}
    }
}

/// The first pointer move of each lock says so (the lock gate's proof).
fn moved(se: &mut Session) {
    if se.pointer_logged { return; }
    se.pointer_logged = true;
    let (x, y) = unsafe { (crate::POINTER_X, crate::POINTER_Y) };
    sex_pdx::serial_record!("[shell.lock.pointer] x={} y={}", x, y);
}

fn submit(se: &mut Session) {
    se.enter_waiting = false;
    let n = se.lock.typed as usize;
    let mut all = true;
    // Only the CHECK at the end is answered (`secret::answered`).
    for (a, b) in p::requests(&se.typed[..n], p::CHECK) { all &= files(a, b); }
    wipe(se);
    if all { se.asked = Asked::Check; se.asked_at = sex_pdx::get_ticks(); se.lock.say = s::SAY_CHECKING; } else { se.lock.say = s::SAY_WRONG; }
}

/// After an answer: a waiting Enter goes now, else the name goes to Display.
fn settle(se: &mut Session) {
    if se.asked != Asked::Nothing { return; }
    if se.enter_waiting && se.lock.locked { submit(se); show(se); } else { se.enter_waiting = false; show_name(se); }
}

/// Every HID event passes here first. True when it is the session's (locked, or the
/// key or move that wakes a dimmed screen) and must go no further.
pub fn input(class: u64, arg0: u64, value: u64) -> bool {
    let code = arg0 as u8;
    let se = session();
    se.last_input = sex_pdx::get_ticks();
    let woke = se.mode != s::NORMAL;
    if woke {
        se.mode = s::NORMAL;
        sex_pdx::serial_record!("[shell.idle] state=awake");
        show(se);
    }
    if se.lock.locked {
        // The pointer still moves over the lock surface (the trackpad must not look
        // dead); clicks and the wheel reach nothing under it.
        match class {
            sex_pdx::EV_KEY => key(se, code, value),
            // A click on the card's button or the sheet's (left button, pressed).
            sex_pdx::EV_BTN if value == 1 && arg0 & 1 == 1 => click(se),
            sex_pdx::EV_REL => { unsafe { let _ = crate::apply_rel_pointer(arg0 as i32, value as i32); } moved(se); }
            sex_pdx::EV_ABS => { unsafe { crate::process_abs_tablet(arg0 as i32, value as i32); } moved(se); }
            _ => {}
        }
        return true;
    }
    // A key release after waking still goes on, so nothing stays held.
    woke && !(class == sex_pdx::EV_KEY && value == 0)
}

static mut INHIBIT: Inhibit = Inhibit::new();

/// Bell's answer to whether a program's sound plays: if so, idle starts again.
pub fn media_answer(playing: bool) {
    let se = session();
    let now = sex_pdx::get_ticks();
    if unsafe { (*core::ptr::addr_of_mut!(INHIBIT)).answer(now, playing) } {
        se.last_input = now;
        sex_pdx::serial_record!("[shell.idle] inhibited=media");
    }
}

fn minutes(key: u16) -> u64 { crate::config_watch::value(key).max(0) as u64 * MINUTE }

/// Steps the idle policy. Called whenever the Shell wakes.
pub fn poll() {
    let se = session();
    let now = sex_pdx::get_ticks();
    if se.asked != Asked::Nothing && now.saturating_sub(se.asked_at) > ANSWER_TICKS {
        sex_pdx::serial_record!("[shell.lock.check] status=timeout");
        if se.asked == Asked::Check { se.lock.say = s::SAY_WRONG; show(se); }
        if matches!(se.asked, Asked::Challenge(_)) { wink::challenge(None); }
        if se.asked == Asked::SignIn { let _ = wink::signed_in(0xFF); }
        se.asked = Asked::Nothing;
        settle(se);
    }
    if se.last_input == 0 { se.last_input = now; }
    let idle = now.saturating_sub(se.last_input);
    let (dim, lock_at, off) = (minutes(id::DIM_AFTER), minutes(id::LOCK_AFTER), minutes(id::BLANK_AFTER));
    let lock_due = lock_at != 0 && idle >= lock_at && !se.lock.locked && crate::config_watch::value(id::LOCK_ON_IDLE) != 0;
    let mode = if off != 0 && idle >= off { s::OFF } else if dim != 0 && idle >= dim { s::DIM } else { se.mode };
    // Media playing holds idle off: ask Bell before a step, and wait briefly for it.
    let inhibit = unsafe { &mut *core::ptr::addr_of_mut!(INHIBIT) };
    match inhibit.step(now, lock_due || mode != se.mode) {
        Step::Proceed => {}
        Step::Wait => return,
        Step::Ask => { if unsafe { crate::media_streaming_ask() } { inhibit.asked(now); return; } }
    }
    if lock_due { lock(); }
    if mode != se.mode {
        se.mode = mode;
        sex_pdx::serial_record!("[shell.idle] state={} idle_ms={}", if mode == s::OFF { "off" } else { "dim" }, idle);
    }
    // Display may have refused or restarted: keep offering what it should show.
    if se.shown != Some((se.mode, se.lock.word())) { show(se); }
    if se.lock.locked && se.asked == Asked::Nothing && !se.name_shown { show_name(se); }
    if se.lock.locked { wink::poll(); ask_wink(se); }
}

/// Ticks until the idle policy next has something to do, for the Shell's wait.
pub fn next_wake() -> Option<u64> {
    let se = session();
    let now = sex_pdx::get_ticks();
    let idle = now.saturating_sub(se.last_input);
    let answer = (se.asked != Asked::Nothing).then(|| (se.asked_at + ANSWER_TICKS + 1).saturating_sub(now).max(1));
    let media = unsafe { (*core::ptr::addr_of!(INHIBIT)).waiting() }.then_some(crate::idle_media::ANSWER_MS + 1);
    let answer = answer.or(if se.lock.locked { wink::wake() } else { None });
    [minutes(id::DIM_AFTER), minutes(id::LOCK_AFTER), minutes(id::BLANK_AFTER)].iter()
        .filter(|t| **t != 0 && **t > idle).map(|t| t - idle).chain(answer).chain(media).min()
}

/// Display started again: show it the lock and screen state.
pub fn display_restarted() { let se = session(); se.shown = None; se.name_shown = false; wink::display_restarted(); }
