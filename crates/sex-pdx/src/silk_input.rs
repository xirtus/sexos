// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The words of `silk key / type / point / click / drag / button / scroll` as the
//! `silk_ctl` requests Spindle sends, in order (Tether's hands, `remote_input`).
//! Spindle sends them one at a time, each after the Shell answered the last.

use crate::remote_input::{button, chord, ascii_key, Phase};
use crate::silk_ctl::{Request, PIECE};

/// Requests one line can make (a 256-byte `type` makes 16).
pub const MAX: usize = 48;

pub struct Requests { pub list: [Request; MAX], pub len: usize }

impl Requests {
    const fn new() -> Self { Self { list: [Request::List; MAX], len: 0 } }
    fn push(&mut self, r: Request) -> Result<(), &'static str> {
        if self.len == MAX { return Err("silk: too much in one line; split it"); }
        self.list[self.len] = r;
        self.len += 1;
        Ok(())
    }
    pub fn as_slice(&self) -> &[Request] { &self.list[..self.len] }
}

/// Whether `silk WORD` is one of Tether's hands.
pub fn is_input_word(args: &[u8]) -> bool {
    let first = args.split(|c| *c == b' ' || *c == b'\t').find(|w| !w.is_empty()).unwrap_or(b"");
    matches!(first, b"key" | b"keys" | b"type" | b"point" | b"move-pointer" | b"click" | b"drag" | b"button" | b"scroll")
}

fn number(w: Option<&[u8]>) -> Option<i64> {
    let w = w?;
    let (neg, digits) = match w.strip_prefix(b"-") { Some(d) => (true, d), None => (false, w) };
    if digits.is_empty() || digits.len() > 6 || !digits.iter().all(u8::is_ascii_digit) { return None; }
    let n = digits.iter().fold(0i64, |n, &d| n * 10 + (d - b'0') as i64);
    Some(if neg { -n } else { n })
}

fn coord(w: Option<&[u8]>) -> Result<u16, &'static str> {
    match number(w) { Some(n) if (0..=u16::MAX as i64).contains(&n) => Ok(n as u16), _ => Err("silk: X and Y are screen pixels, as 640 400") }
}

fn phase(w: &[u8]) -> Option<u8> {
    match w { b"down" | b"press" => Some(Phase::Down.wire()), b"up" | b"release" => Some(Phase::Up.wire()), _ => None }
}

/// `type`'s text: everything after the word and one space, with `\n`, `\t` and `\\`.
fn text(raw: &[u8], out: &mut Requests) -> Result<(), &'static str> {
    let mut chunk = [0u8; PIECE];
    let mut n = 0usize;
    let mut i = 0;
    let mut any = false;
    while i < raw.len() {
        let mut c = raw[i];
        if c == b'\\' && i + 1 < raw.len() {
            c = match raw[i + 1] { b'n' => b'\n', b't' => b'\t', b'\\' => b'\\', _ => b'\\' };
            if c != b'\\' || raw[i + 1] == b'\\' { i += 1; }
        }
        i += 1;
        if ascii_key(c).is_none() { return Err("silk: type takes plain US keyboard text (letters, digits, punctuation, \\n, \\t)"); }
        chunk[n] = c;
        n += 1;
        any = true;
        if n == PIECE { out.push(Request::Text { len: n as u8, bytes: chunk })?; chunk = [0; PIECE]; n = 0; }
    }
    if n > 0 { out.push(Request::Text { len: n as u8, bytes: chunk })?; }
    if !any { return Err("silk: type TEXT"); }
    Ok(())
}

/// The requests for the words after `silk`, or the message to print.
pub fn parse(args: &[u8]) -> Result<Requests, &'static str> {
    let mut out = Requests::new();
    let trimmed = { let s = args.iter().position(|c| *c != b' ' && *c != b'\t').unwrap_or(args.len()); &args[s..] };
    let cut = trimmed.iter().position(|c| *c == b' ' || *c == b'\t').unwrap_or(trimmed.len());
    let (cmd, rest) = (&trimmed[..cut], &trimmed[cut..]);
    if cmd == b"type" {
        text(rest.get(1..).unwrap_or(b""), &mut out)?;
        return Ok(out);
    }
    let mut words = rest.split(|c| *c == b' ' || *c == b'\t').filter(|w| !w.is_empty());
    match cmd {
        b"key" | b"keys" => {
            let mut held: Option<u8> = None;
            let mut any = false;
            for w in words {
                if let Some(p) = phase(w) { held = Some(p); continue; }
                let (mods, usage) = chord(w)?;
                out.push(Request::Keys { usages: usage as u64, mods, phase: held.take().unwrap_or(Phase::Tap.wire()) })?;
                any = true;
            }
            if !any || held.is_some() { return Err("silk: key CHORD... (as ctrl+t f7 enter; down CHORD / up CHORD to hold)"); }
        }
        b"point" | b"move-pointer" => {
            let (x, y) = (coord(words.next())?, coord(words.next())?);
            if words.next().is_some() { return Err("silk: point X Y"); }
            out.push(Request::Point { x, y })?;
        }
        b"click" => {
            let list: [Option<&[u8]>; 5] = [words.next(), words.next(), words.next(), words.next(), words.next()];
            if list[4].is_some() { return Err("silk: click [X Y] [left|right|middle] [double]"); }
            let mut at = 0;
            if number(list[0]).is_some() {
                out.push(Request::Point { x: coord(list[0])?, y: coord(list[1])? })?;
                at = 2;
            }
            let mut b = 1u8;
            let mut times = 1;
            for w in list[at..].iter().flatten() {
                if let Some(n) = button(w) { b = n; } else if *w == b"double" { times = 2; } else { return Err("silk: click [X Y] [left|right|middle] [double]"); }
            }
            for _ in 0..times { out.push(Request::Button { button: b, phase: Phase::Tap.wire() })?; }
        }
        b"drag" => {
            let (x1, y1, x2, y2) = (coord(words.next())?, coord(words.next())?, coord(words.next())?, coord(words.next())?);
            let b = match words.next() { None => 1, Some(w) => button(w).ok_or("silk: drag X1 Y1 X2 Y2 [left|right|middle]")? };
            if words.next().is_some() { return Err("silk: drag X1 Y1 X2 Y2 [left|right|middle]"); }
            out.push(Request::Point { x: x1, y: y1 })?;
            out.push(Request::Button { button: b, phase: Phase::Down.wire() })?;
            out.push(Request::Point { x: x2, y: y2 })?;
            out.push(Request::Button { button: b, phase: Phase::Up.wire() })?;
        }
        b"button" => {
            let b = words.next().and_then(button).ok_or("silk: button left|right|middle down|up")?;
            let p = words.next().and_then(phase).ok_or("silk: button left|right|middle down|up")?;
            if words.next().is_some() { return Err("silk: button left|right|middle down|up"); }
            out.push(Request::Button { button: b, phase: p })?;
        }
        b"scroll" => {
            let n = number(words.next()).filter(|n| *n != 0 && (-127..=127).contains(n)).ok_or("silk: scroll STEPS (-127 to 127, positive up)")?;
            if words.next().is_some() { return Err("silk: scroll STEPS"); }
            out.push(Request::Scroll { steps: n as i8 })?;
        }
        _ => return Err(""),
    }
    Ok(out)
}
