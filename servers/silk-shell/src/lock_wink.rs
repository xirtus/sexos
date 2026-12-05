// SPDX-License-Identifier: GPL-3.0-only
//! "Sign In with Phone..." on the lock card (`sex_pdx::wink_lock`).
//!
//! The card offers the button once Files says the account has a phone (`Info::phone`).
//! Picking it (a click, or Tab then Enter) opens the Leeloo sheet and:
//!
//! 1. starts `wink`, a hidden helper with the network right, as the weather card starts
//!    `steamy`;
//! 2. asks Files for a fresh challenge (`lock.rs` owns the Files conversation, one answer
//!    at a time);
//! 3. hands the challenge to the helper (`BEGIN`), and passes its code and progress on
//!    to Display;
//! 4. gives the phone's answer to Files (`SIGN_IN`). Only Files' OK opens the lock.
//!
//! Esc (or Use Password) closes the sheet and ends the helper; a failure leaves the sheet
//! open with Try Again, which asks for a new challenge and a new code. A challenge is
//! good for three minutes and a code for two, so while the code shows the challenge is
//! renewed after [`RENEW_SECS`].
//!
//! Serial record: `[shell.wink] state=starting|running|refused|timeout|ended|stopped`,
//! `[shell.wink.sheet] phase=.. why=..`, `[shell.wink.begin] ok=..`,
//! `[shell.wink.answer] bytes=..`, `[shell.wink.sign_in] status=..`.
use sex_pdx::{app_catalog, program_store as store, wink_lock as wl};
use wl::{phase, why, Sheet};

const START_TICKS: u64 = 15_000;
const START_TRIES: u8 = 3;
/// A challenge older than this is renewed while the code shows (Files keeps one for 180 s).
pub const RENEW_SECS: u64 = 150;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Helper {
    Off { tries: u8 },
    Starting { since: u64, tries: u8 },
    Running { target: u32, task: u32 },
}

/// The challenge from Files: wanted, being fetched, or here (with when it came, seconds).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Challenge { None, Wanted, Fetching, Ready([u8; 32], u64), Sent([u8; 32], u64) }

struct Wink {
    sheet: Sheet,
    /// The sheet word Display has.
    shown: Option<u64>,
    helper: Helper,
    challenge: Challenge,
    /// The code, encoded here (Display has no heap) and kept to give a restarted
    /// Display again.
    code: [u8; wl::MODULES_MAX],
    code_len: usize,
    code_owed: bool,
    urls: wl::Assembler<{ wl::URL_MAX }>,
    answers: wl::Assembler<{ wl::ANSWER_MAX }>,
    /// The phone's answer, waiting for Files.
    answer: [u8; wl::ANSWER_MAX],
    answer_len: Option<usize>,
    opened_at: u64,
}

static mut WINK: Wink = Wink {
    sheet: Sheet { phone: false, focus: false, phase: phase::NONE, why: why::NONE, seconds: 0 },
    shown: None, helper: Helper::Off { tries: 0 }, challenge: Challenge::None,
    code: [0; wl::MODULES_MAX], code_len: 0, code_owed: false,
    urls: wl::Assembler::new(), answers: wl::Assembler::new(),
    answer: [0; wl::ANSWER_MAX], answer_len: None, opened_at: 0,
};
fn wink() -> &'static mut Wink { unsafe { &mut *core::ptr::addr_of_mut!(WINK) } }

fn now_s() -> u64 { sex_pdx::civil_time_ms().map(|ms| ms / 1000).unwrap_or(sex_pdx::get_ticks() / 1000) }

/// The sheet covers the card.
pub fn open() -> bool { wink().sheet.open() }
/// The account has a phone: the card offers the button.
pub fn phone() -> bool { wink().sheet.phone }
/// A sign-in failed: the sheet offers Try Again.
pub fn failed() -> bool { wink().sheet.phase == phase::FAILED }
/// Keyboard focus is on the button.
pub fn focused() -> bool { wink().sheet.focus }

/// Files said whether the account has a phone.
pub fn set_phone(has: bool) {
    let w = wink();
    if w.sheet.phone != has {
        w.sheet.phone = has;
        if !has { w.sheet.focus = false; }
        show();
    }
}

/// Tab on the card: focus moves between the password field and the button.
pub fn toggle_focus() {
    let w = wink();
    if !w.sheet.phone || w.sheet.open() { return; }
    w.sheet.focus = !w.sheet.focus;
    show();
}
/// Typing goes to the password field: focus leaves the button.
pub fn focus_field() {
    let w = wink();
    if w.sheet.focus { w.sheet.focus = false; show(); }
}

fn set(phase: u8, why: u8) {
    let w = wink();
    if w.sheet.phase == phase && w.sheet.why == why { return; }
    w.sheet.phase = phase;
    w.sheet.why = why;
    if phase != phase::CODE { w.sheet.seconds = 0; }
    sex_pdx::serial_record!("[shell.wink.sheet] phase={} why={}", phase, why);
    show();
}

/// "Sign In with Phone...": opens the sheet and starts a sign-in.
pub fn begin() {
    let w = wink();
    if !w.sheet.phone { return; }
    w.sheet.focus = false;
    w.opened_at = sex_pdx::get_ticks();
    w.answer_len = None;
    w.answers.clear();
    w.code_len = 0;
    w.challenge = Challenge::Wanted;
    if matches!(w.helper, Helper::Off { .. }) { w.helper = Helper::Off { tries: 0 }; }
    set(phase::STARTING, why::NONE);
}

/// Try Again after a failure: a new challenge and a new code from the same helper.
pub fn again() {
    let w = wink();
    if w.sheet.phase != phase::FAILED { return; }
    begin();
}

/// Esc, Use Password, an unlock or a new lock: the sheet closes and the helper ends.
pub fn close() {
    let w = wink();
    if let Helper::Running { target, task } = w.helper { stop(target, task); }
    if matches!(w.helper, Helper::Starting { .. }) { w.helper = Helper::Off { tries: 0 }; }
    w.challenge = Challenge::None;
    w.answer_len = None;
    w.answers.clear();
    w.code_len = 0;
    w.sheet.focus = false;
    set(phase::NONE, why::NONE);
}

/// What `lock.rs` should ask Files for next, if anything: a challenge or the answer.
pub enum Want { Challenge, SignIn(&'static [u8]) }
pub fn want() -> Option<Want> {
    let w = wink();
    if !w.sheet.open() { return None; }
    if w.challenge == Challenge::Wanted { return Some(Want::Challenge); }
    if let Some(n) = w.answer_len { return Some(Want::SignIn(unsafe { &(&(*core::ptr::addr_of!(WINK)).answer)[..n] })); }
    None
}
/// `lock.rs` sent the challenge request.
pub fn challenge_asked() { wink().challenge = Challenge::Fetching; }
/// The challenge came (or could not be had).
pub fn challenge(hash: Option<[u8; 32]>) {
    let w = wink();
    if w.challenge != Challenge::Fetching { return; }
    match hash {
        Some(h) => w.challenge = Challenge::Ready(h, now_s()),
        None => { w.challenge = Challenge::None; set(phase::FAILED, why::BROKEN); }
    }
}
/// `lock.rs` handed the answer to Files.
pub fn answer_sent() {
    let w = wink();
    w.answer_len = None;
    set(phase::CHECKING, why::NONE);
}
/// Files' verdict on the answer. True when it is a sign-in (the lock opens).
pub fn signed_in(status: u8) -> bool {
    use sex_pdx::config::schema::account as a;
    sex_pdx::serial_record!("[shell.wink.sign_in] status={}", status);
    let w = wink();
    w.challenge = Challenge::None;
    match status {
        a::OK => { set(phase::DONE, why::NONE); true }
        a::HOME_LOCKED => { set(phase::FAILED, why::HOME_LOCKED); false }
        a::STALE => { set(phase::FAILED, why::EXPIRED); false }
        a::WRONG | a::NONE => { set(phase::FAILED, why::REFUSED); false }
        _ => { set(phase::FAILED, why::BROKEN); false }
    }
}

fn show() {
    let w = wink();
    let word = w.sheet.pack();
    if w.shown == Some(word) { return; }
    let ok = sex_pdx::pdx_call(sex_pdx::SLOT_DISPLAY, wl::OP_LOCK_WINK, wl::word(wl::STATE, 0, 0), word, 0).0 == 0;
    if ok { w.shown = Some(word); }
}

fn show_code() {
    let w = wink();
    let mut ok = true;
    for (a, b, c) in wl::parts(wl::MODULES, &w.code[..w.code_len]) {
        ok &= sex_pdx::pdx_call(sex_pdx::SLOT_DISPLAY, wl::OP_LOCK_WINK, a, b, c).0 == 0;
    }
    w.code_owed = !ok;
}

/// Display started again: tell it the sheet and the code again.
pub fn display_restarted() { let w = wink(); w.shown = None; w.code_owed = w.code_len > 0; }

/// Main loop (while locked).
pub fn poll() {
    let w = wink();
    let now = sex_pdx::get_ticks();
    if w.sheet.open() && !matches!(w.sheet.phase, phase::FAILED | phase::DONE) {
        unsafe {
            match w.helper {
                Helper::Off { tries } if tries < START_TRIES => {
                    if start() { w.helper = Helper::Starting { since: now, tries }; }
                }
                Helper::Off { .. } => set(phase::FAILED, why::NO_HELPER),
                Helper::Starting { since, tries } => {
                    if now.saturating_sub(since) > START_TICKS && !crate::PROGRAM_READING && crate::PROGRAM_REBIRTH.is_none() {
                        sex_pdx::serial_record!("[shell.wink] state=timeout tries={}", tries + 1);
                        w.helper = Helper::Off { tries: tries + 1 };
                    }
                }
                Helper::Running { target, task } => {
                    if crate::program_run(target).is_none_or(|(_, t)| t != task) {
                        sex_pdx::serial_record!("[shell.wink] state=ended target={} task={}", target, task);
                        w.helper = Helper::Off { tries: 0 };
                        if w.sheet.phase != phase::CHECKING { set(phase::FAILED, why::BROKEN); }
                    } else if let Challenge::Ready(h, at) = w.challenge {
                        tell_begin(target, h, at);
                    }
                }
            }
        }
        // A code that has shown for a while: renew the challenge behind it.
        if let Challenge::Sent(_, at) = w.challenge {
            if w.sheet.phase == phase::CODE && now_s().saturating_sub(at) > RENEW_SECS { w.challenge = Challenge::Wanted; }
        }
    }
    if w.sheet.open() && w.sheet.phase == phase::STARTING && now.saturating_sub(w.opened_at) > 3 * START_TICKS + 5_000 {
        set(phase::FAILED, why::NO_HELPER);
    }
    if w.shown != Some(w.sheet.pack()) { show(); }
    if w.code_owed { show_code(); }
}

/// How long the idle Shell may sleep while the sheet has something to do.
pub fn wake() -> Option<u64> {
    let w = wink();
    if !w.sheet.open() { return None; }
    match w.helper {
        Helper::Starting { .. } | Helper::Off { .. } if !matches!(w.sheet.phase, phase::FAILED | phase::DONE) => Some(250),
        _ if w.challenge == Challenge::Wanted || matches!(w.challenge, Challenge::Ready(..)) || w.answer_len.is_some() || w.code_owed => Some(20),
        _ if matches!(w.challenge, Challenge::Sent(..)) && w.sheet.phase == phase::CODE => Some(1_000),
        _ => None,
    }
}

unsafe fn tell_begin(target: u32, hash: [u8; 32], at: u64) {
    let Some(row) = app_catalog::by_target(target) else { return };
    let mut ok = true;
    for (a, b, c) in wl::begin(&hash) {
        let (status, _) = crate::pdx_call(row.route_slot, wl::OP_WINK, a, b, c);
        if status == sex_pdx::ERR_SERVICE_NOT_READY { return; }
        ok &= status == 0;
    }
    sex_pdx::serial_record!("[shell.wink.begin] ok={}", ok as u8);
    if ok { wink().challenge = Challenge::Sent(hash, at); }
}

/// Asks Files for the helper with the network right, as `run +net wink` does.
/// False while another run is being read or started; the poll tries again.
unsafe fn start() -> bool {
    if crate::PROGRAM_READING || crate::PROGRAM_REBIRTH.is_some() || crate::RECORD_SPAWN_LEFT != 0 || crate::program_free_row().is_none() { return false; }
    let Some(name) = store::pack_name(wl::HELPER) else { return false };
    let (status, _) = crate::pdx_call(store::SHELL_ROUTE_SLOT, store::OP, name[0], name[1], 0);
    if status != 0 { return false; }
    crate::PROGRAM_READING = true;
    crate::PROGRAM_NETWORK = true;
    crate::PROGRAM_LAUNCHER = None;
    crate::PROGRAM_TICKET = 0;
    crate::PROGRAM_SCENE = None;
    sex_pdx::serial_record!("[shell.wink] state=starting");
    true
}

/// Hook in `launch_started`: true when the run that just started is the helper. It runs
/// hidden: no window on any workspace, nothing in the session.
pub unsafe fn started(target: u32, task: u32) -> bool {
    let w = wink();
    if !matches!(w.helper, Helper::Starting { .. }) || crate::LAUNCH_ASKER.is_some() { return false; }
    w.helper = Helper::Running { target, task };
    if let Some(slot) = crate::HIDDEN_RUNS.iter_mut().find(|s| s.is_none()) { *slot = Some((target, task)); }
    sex_pdx::serial_record!("[shell.wink] state=running target={} task={}", target, task);
    // A sheet closed while the helper started: it ends at once.
    if !w.sheet.open() { stop(target, task); }
    true
}

/// Hook in `program_refused`: true when the refused run was the helper.
pub unsafe fn refused(code: u32) -> bool {
    let w = wink();
    let Helper::Starting { tries, .. } = w.helper else { return false };
    if crate::LAUNCH_ASKER.is_some() { return false; }
    w.helper = Helper::Off { tries: tries + 1 };
    sex_pdx::serial_record!("[shell.wink] state=refused code={} tries={}", code, tries + 1);
    true
}

fn stop(target: u32, task: u32) {
    unsafe {
        if let Some(e) = crate::APP_CUSTODY.iter_mut().flatten().find(|e| e.target == target && e.task == task) { e.request_close(); }
    }
    sex_pdx::serial_record!("[shell.wink] state=stopped target={} task={}", target, task);
    wink().helper = Helper::Off { tries: 0 };
}

/// A message from the helper's run. True when it was one (from anyone).
pub fn receive(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != wl::OP_WINK { return false; }
    let w = wink();
    let ours = matches!(w.helper, Helper::Running { target, task } if target == msg.caller_pd && task == msg.caller_task);
    let Some((kind, part, len)) = wl::decode(msg.arg0) else { return true };
    if !ours || !w.sheet.open() {
        sex_pdx::serial_record!("[shell.wink.refused] pd={} kind={}", msg.caller_pd, kind);
        return true;
    }
    match kind {
        wl::CODE => {
            if let Some(url) = w.urls.push(msg.arg0, msg.arg1, msg.arg2) {
                // Only a FIDO code is drawn: anything else from the helper is refused.
                let code = core::str::from_utf8(url).ok().filter(|u| u.starts_with("FIDO:/")).and_then(|u| leeloo_wink::qr::fido_code(u).ok());
                let Some(code) = code else { sex_pdx::serial_record!("[shell.wink.code] ok=0"); return true };
                let mut packed = [0u8; wl::MODULES_MAX];
                let n = wl::pack_modules(code.size, |x, y| code.get(x, y), &mut packed);
                sex_pdx::serial_record!("[shell.wink.code] ok={} version={} size={}", (n > 0) as u8, code.version, code.size);
                if n == 0 { return true; }
                w.code = packed;
                w.code_len = n;
                show_code();
            }
        }
        wl::STATE => {
            // Once the answer is with Files, the helper's word no longer counts.
            if matches!(w.sheet.phase, phase::CHECKING | phase::DONE) || w.answer_len.is_some() { return true; }
            let (p, y) = (part, len as u8);
            if p > phase::LAST || y > why::LAST || matches!(p, phase::NONE | phase::CHECKING | phase::DONE) { return true; }
            if p == phase::CODE { w.sheet.seconds = msg.arg1.min(u16::MAX as u64) as u16; }
            if p == phase::FAILED { w.challenge = Challenge::None; }
            set(p, y);
            // Seconds count down on the same phase: still a new word for Display.
            show();
        }
        wl::ANSWER => {
            if let Some(a) = w.answers.push(msg.arg0, msg.arg1, msg.arg2) {
                let n = a.len().min(wl::ANSWER_MAX);
                let mut copy = [0u8; wl::ANSWER_MAX];
                copy[..n].copy_from_slice(&a[..n]);
                w.answer = copy;
                w.answer_len = Some(n);
                sex_pdx::serial_record!("[shell.wink.answer] bytes={}", n);
            }
        }
        _ => {}
    }
    true
}
