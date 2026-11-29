// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The SexOS folder layout (`sex_pdx::places`) on this disk.
//!
//! Once per disk, between requests, after the store has healed and once an account
//! exists, the person's folders that grew at the root (`/Inbox`, `/Documents`,
//! `/Pictures`, `/Desktop`, `/Downloads`, `/Music`, `/Videos`, `/recordings`) move into
//! `/Home/<handle>`, and the home's standard folders are made. The marker
//! `/Machine/Settings/layout` names the home it moved into. From then on the old names
//! are aliases: a request for `/Documents/a.pdf` is served from
//! `/Home/<handle>/Documents/a.pdf`, so older programs and scripts keep working for a
//! release. Program folders (`/data/<app>`) move to drawers in a later step.
use crate::layout_core::{self as core_, Moved};
use sexfs::{Device, Error, Fs};

/// Names the home the move went into; its presence means the move is done.
pub const MARK: &[u8] = b"/Machine/Settings/layout";

enum State { Unknown, Waiting, Done([u8; 64], usize), Failed }
static mut STATE: State = State::Unknown;

fn state() -> &'static mut State { unsafe { &mut *core::ptr::addr_of_mut!(STATE) } }

/// Still something to do between requests.
pub fn pending() -> bool { matches!(state(), State::Unknown) }

/// An account was made or renamed: look again.
pub fn account_changed() { if matches!(state(), State::Waiting) { *state() = State::Unknown; } }

/// The home the old names point into, once the move is done.
pub fn home() -> Option<&'static [u8]> {
    match state() { State::Done(h, n) => Some(&h[..*n]), _ => None }
}

/// The new spelling of an old path (`/Documents/a` → `/Home/<handle>/Documents/a`).
pub fn alias(path: &[u8], out: &mut [u8]) -> Option<usize> { core_::alias(home()?, path, out) }

/// Reads the marker; moves the folders when there is none and an account exists.
/// `handle` is the first account's handle, read by the caller before it borrowed `fs`.
pub fn step<D: Device>(fs: &mut Fs<'_, D>, handle: Option<&[u8]>, now: u64) {
    if !pending() { return; }
    let mut h = [0u8; 64];
    if let Ok(st) = fs.open(MARK) {
        let n = fs.read(st.id, 0, &mut h).unwrap_or(0);
        let ok = n > sex_pdx::places::HOME.len() && h[..n].starts_with(sex_pdx::places::HOME);
        *state() = if ok { State::Done(h, n) } else { State::Failed };
        sex_pdx::serial_record!("[files.layout.ready] home={}", core::str::from_utf8(&h[..n]).unwrap_or("?"));
        return;
    }
    let Some(handle) = handle else { *state() = State::Waiting; return };
    let Some(n) = sex_pdx::places::home(handle, &mut h) else { *state() = State::Failed; return };
    let home = &h[..n];
    let result = (|| -> Result<(), Error> {
        core_::make_dirs(fs, sex_pdx::places::MACHINE_SETTINGS, now)?;
        core_::make_dirs(fs, sex_pdx::places::SHARED, now)?;
        core_::migrate(fs, home, &sex_pdx::places::HOME_FOLDERS, now, &mut |m| match m {
            Moved::Folder(a, b) => sex_pdx::serial_record!("[files.layout.moved] from={} to={}", shown(a), shown(b)),
            Moved::Merged(a, moved, stayed) => sex_pdx::serial_record!("[files.layout.merged] from={} moved={} stayed={}", shown(a), moved, stayed),
        })?;
        let id = fs.create(MARK, now)?;
        fs.write(id, 0, home, now)?;
        fs.commit()
    })();
    match result {
        Ok(()) => {
            sex_pdx::serial_record!("[files.layout.done] home={}", shown(home));
            *state() = State::Done(h, n);
        }
        Err(e) => {
            let _ = fs.rollback();
            sex_pdx::serial_record!("[files.layout.failed] error={:?}", e);
            *state() = State::Failed;
        }
    }
}

fn shown(b: &[u8]) -> &str { core::str::from_utf8(b).unwrap_or("?") }
