// SPDX-License-Identifier: GPL-3.0-only
//! Settings kept by Files (`sex_pdx::config`): any program may read them; only the
//! program run from `/data/settings` (Settings itself) may change them.
use super::{is_answer, mailbox, FILES};
use sex_pdx::config as c;
pub use sex_pdx::config::schema::{self, id, Key, Kind, KEYS};

/// Why a request failed: a `sex_pdx::config` status, or `UNAVAILABLE`.
pub type Error = u8;
pub const UNAVAILABLE: Error = 0xFF;

fn mine(m: &sex_pdx::PdxMessage) -> bool {
    m.type_id == 1 && m.caller_pd == FILES && c::Reply::decode(m.arg0).is_some()
}

/// One request, answered before it returns. Other messages wait in the mailbox.
fn call(verb: u8, key: u16, arg1: u64) -> Result<c::Reply, Error> {
    loop {
        match sex_pdx::pdx_call_wait(sex_pdx::SLOT_STORAGE, c::OP, c::request(verb, key), arg1, 0) {
            (0, _) => break,
            (sex_pdx::ERR_SERVICE_NOT_READY, _) => sex_pdx::sys_yield(),
            _ => return Err(UNAVAILABLE),
        }
    }
    let give_up = sex_pdx::get_ticks().saturating_add(5_000);
    loop {
        let m = match mailbox::take(mine) {
            Some(m) => m,
            None => match sex_pdx::pdx_try_listen_raw(0) {
                Some(m) => m,
                None => {
                    if sex_pdx::get_ticks() > give_up { return Err(UNAVAILABLE); }
                    let _ = sex_pdx::sys_wait_self_ticks(2);
                    continue;
                }
            },
        };
        if mine(&m) { return c::Reply::decode(m.arg0).ok_or(UNAVAILABLE); }
        // Keys, closes and other tasks' answers: kept for whoever waits for them.
        if is_answer(&m) || m.caller_pd == super::SHELL { mailbox::put(m); }
    }
}
fn ok(r: c::Reply) -> Result<c::Reply, Error> { if r.status == c::OK { Ok(r) } else { Err(r.status) } }

/// The setting's current value.
pub fn get(key: u16) -> Result<i32, Error> { ok(call(c::GET, key, 0)?).map(|r| r.value) }
/// Changes a setting; Files checks the key, the range and that this program may.
/// `NOT_SAVED` means it holds until restart but could not be written.
pub fn set(key: u16, value: i32) -> Result<(), Error> { ok(call(c::SET, key, value as u32 as u64)?).map(|_| ()) }
/// The settings generation: it grows with every change anyone makes.
pub fn generation() -> Result<u64, Error> { ok(call(c::GENERATION, 0, 0)?).map(|r| r.value as u32 as u64) }
/// The appearance settings every program's colours follow:
/// (`appearance.theme`, `appearance.accent`).
pub fn appearance() -> Result<(i32, i32), Error> { Ok((get(id::THEME)?, get(id::ACCENT)?)) }

/// The theme tokens Settings describes (`sex_theme`), or the defaults when Files
/// cannot be asked. Programs that draw their own pixels take their colours from here,
/// and look at [`generation`] now and then to follow a change.
pub fn theme() -> sex_theme::Tokens {
    let (t, a) = appearance().unwrap_or((0, sex_theme::DEFAULT_ACCENT as i32));
    sex_theme::from_settings(t, a)
}

/// Every setting, in schema order, as Files holds it now.
pub fn all() -> Result<[i32; schema::COUNT], Error> {
    let mut out = [0; schema::COUNT];
    for (i, k) in KEYS.iter().enumerate() { out[i] = get(k.id)?; }
    Ok(out)
}
pub use sex_pdx::config::message;

fn secret_reply(m: &sex_pdx::PdxMessage) -> bool {
    m.type_id == 1 && m.caller_pd == FILES && sex_pdx::config::schema::secret::decode_reply(m.arg0).is_some()
}

/// Sends `password` to Files for `verb` (`secret::CHECK` or `secret::SET`) and
/// returns Files' status for it (`secret::OK`, `WRONG`, `NO_PASSWORD`, ...). Only
/// Settings may SET. The password never leaves Files once sent.
pub fn password(verb: u8, password: &[u8]) -> Result<u8, Error> {
    use sex_pdx::config::schema::secret as s;
    // Only the verb at the end is answered (`secret::answered`): wait for one reply.
    for (a, b) in s::requests(password, verb) {
        // An unanswered PUT must not sleep for a reply: wait only on the closing verb.
        let answered = s::answered(a as u8); // the verb is arg0's low byte
        loop {
            let call = if answered { sex_pdx::pdx_call_wait } else { sex_pdx::pdx_call };
            match call(sex_pdx::SLOT_STORAGE, s::OP, a, b, 0) {
                (0, _) => break,
                (sex_pdx::ERR_SERVICE_NOT_READY, _) => sex_pdx::sys_yield(),
                _ => return Err(UNAVAILABLE),
            }
        }
    }
    let give_up = sex_pdx::get_ticks().saturating_add(30_000);
    loop {
        let m = match mailbox::take(secret_reply).or_else(|| sex_pdx::pdx_try_listen_raw(0)) {
            Some(m) => m,
            None => {
                if sex_pdx::get_ticks() > give_up { return Err(UNAVAILABLE); }
                let _ = sex_pdx::sys_wait_self_ticks(2);
                continue;
            }
        };
        if secret_reply(&m) { return Ok(s::decode_reply(m.arg0).unwrap_or(UNAVAILABLE)); }
        if is_answer(&m) || m.caller_pd == super::SHELL { mailbox::put(m); }
    }
}
/// Whether a lock password is set.
pub fn password_set() -> Result<bool, Error> {
    use sex_pdx::config::schema::secret as s;
    password(s::STATE, b"").map(|status| status == s::OK)
}

fn account_reply(m: &sex_pdx::PdxMessage) -> bool {
    m.type_id == 1 && m.caller_pd == FILES && sex_pdx::config::schema::account::decode_reply(m.arg0).is_some()
}

/// Sends account words to Files (`sex_config::account`) and waits for the one answer
/// the last of them gets: (status, value).
fn account_call(words: &[(u64, u64)]) -> Result<(u8, u64), Error> {
    use sex_pdx::config::schema::account as a;
    for &(x, y) in words {
        let answered = a::answered(x as u8);
        loop {
            let call = if answered { sex_pdx::pdx_call_wait } else { sex_pdx::pdx_call };
            match call(sex_pdx::SLOT_STORAGE, a::OP, x, y, 0) {
                (0, _) => break,
                (sex_pdx::ERR_SERVICE_NOT_READY, _) => sex_pdx::sys_yield(),
                _ => return Err(UNAVAILABLE),
            }
        }
    }
    let give_up = sex_pdx::get_ticks().saturating_add(5_000);
    loop {
        let m = match mailbox::take(account_reply).or_else(|| sex_pdx::pdx_try_listen_raw(0)) {
            Some(m) => m,
            None => {
                if sex_pdx::get_ticks() > give_up { return Err(UNAVAILABLE); }
                let _ = sex_pdx::sys_wait_self_ticks(2);
                continue;
            }
        };
        if account_reply(&m) { return a::decode_reply(m.arg0).ok_or(UNAVAILABLE); }
        if is_answer(&m) || m.caller_pd == super::SHELL { mailbox::put(m); }
    }
}

/// This computer's account as the lock screen shows it: its name (copied into `name`,
/// its length returned) and what it can sign in with. None when no account is named yet.
pub fn account(name: &mut [u8; sex_pdx::config::schema::account::NAME_MAX]) -> Result<Option<(usize, sex_pdx::config::schema::account::Info)>, Error> {
    use sex_pdx::config::schema::{account as a, wire};
    let (status, value) = account_call(&[(wire::request(a::INFO, 0), 0)])?;
    if status == a::NONE { return Ok(None); }
    if status != a::OK { return Err(status); }
    let info = a::Info::decode(value);
    let len = info.name_len as usize;
    for k in 0..a::pieces(len) {
        let (s, piece) = account_call(&[(wire::request(a::NAME, k as u16), 0)])?;
        if s != a::OK { return Err(s); }
        a::take_piece(name, len, k, piece);
    }
    Ok(Some((len.min(a::NAME_MAX), info)))
}
/// Names the account (Settings only); the first name makes the account.
pub fn set_account_name(name: &[u8]) -> Result<(), Error> {
    use sex_pdx::config::schema::account as a;
    let mut words = [(0u64, 0u64); a::NAME_MAX / 8 + 1];
    let mut n = 0;
    for w in a::name_requests(name) { words[n] = w; n += 1; }
    match account_call(&words[..n])?.0 { a::OK => Ok(()), s => Err(s) }
}
/// Sets the account's picture (Settings only).
pub fn set_account_picture(picture: sex_pdx::config::schema::account::Picture) -> Result<(), Error> {
    use sex_pdx::config::schema::{account as a, wire};
    match account_call(&[(wire::request(a::SET_PICTURE, 0), picture.code() as u64)])?.0 { a::OK => Ok(()), s => Err(s) }
}
