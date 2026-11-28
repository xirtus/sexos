// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Hands-Free Profile 1.8, Audio Gateway side (we are the "phone"): the AT command
//! channel a headset (the Hands-Free unit) talks on, over an RFCOMM DLC.
//!
//! The Service Level Connection: `AT+BRSF` (features both ways), `AT+BAC` (the
//! headset's codecs), `AT+CIND=?` / `AT+CIND?` (our indicators), `AT+CMER` (indicator
//! events on), then `AT+CHLD=?` only when both sides do three-way calling (we do not),
//! and HF indicators (`AT+BIND`) only when both do (we do not). After it: volume
//! (`AT+VGS`, `AT+VGM`, and ours to the headset with `+VGS`/`+VGM`), codec connection
//! (`+BCS` / `AT+BCS`, `AT+BCC`), the headset's buttons (answer, hang up, voice
//! recognition) and the harmless queries headsets make (`AT+CLIP`, `AT+CCWA`,
//! `AT+CMEE`, `AT+NREC`, `AT+COPS`, `AT+CLCC`, `AT+CNUM`, `AT+BIA`, `AT+BTRH?`).
//!
//! SexOS is not a phone: there are no calls. The headset's microphone is opened as a
//! "call" from the desktop (a program records, or the person is in a voice chat): the
//! `call` indicator goes to 1, the codec is agreed, and the audio link (SCO/eSCO)
//! comes up; when the desktop stops listening the call ends. The headset's call button
//! and voice-recognition button are passed on as `Event::Button`.
//!
//! Everything the headset sends is bounded: a line is at most `MAX_LINE` bytes
//! (longer ones are dropped up to the next CR), numbers are checked.

use alloc::vec::Vec;
use core::fmt::Write;

/// AG feature bits (HFP 1.8, `+BRSF`).
pub mod ag {
    pub const THREE_WAY: u32 = 1 << 0;
    pub const EC_NR: u32 = 1 << 1;
    pub const VOICE_RECOGNITION: u32 = 1 << 2;
    pub const IN_BAND_RING: u32 = 1 << 3;
    pub const REJECT_CALL: u32 = 1 << 5;
    pub const ENHANCED_STATUS: u32 = 1 << 6;
    pub const EXTENDED_ERRORS: u32 = 1 << 8;
    pub const CODEC_NEGOTIATION: u32 = 1 << 9;
    pub const HF_INDICATORS: u32 = 1 << 10;
    pub const ESCO_S4: u32 = 1 << 11;
}
/// HF feature bits (`AT+BRSF=`).
pub mod hf {
    pub const EC_NR: u32 = 1 << 0;
    pub const THREE_WAY: u32 = 1 << 1;
    pub const CLI: u32 = 1 << 2;
    pub const VOICE_RECOGNITION: u32 = 1 << 3;
    pub const REMOTE_VOLUME: u32 = 1 << 4;
    pub const CODEC_NEGOTIATION: u32 = 1 << 7;
    pub const HF_INDICATORS: u32 = 1 << 8;
    pub const ESCO_S4: u32 = 1 << 9;
}

/// Codec ids (`AT+BAC`, `+BCS`).
pub const CVSD: u8 = 1;
pub const MSBC: u8 = 2;

pub const MAX_LINE: usize = 128;

/// Our indicators, in `+CIND` order (1-based on the wire).
pub const INDICATORS: &str = "(\"service\",(0,1)),(\"call\",(0,1)),(\"callsetup\",(0-3)),(\"callheld\",(0-2)),(\"signal\",(0-5)),(\"roam\",(0,1)),(\"battchg\",(0-5))";
pub const IND_SERVICE: u8 = 1;
pub const IND_CALL: u8 = 2;
pub const IND_CALLSETUP: u8 = 3;

/// The headset's buttons, as the AG sees them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    /// `ATA`: the call button while a call is offered.
    Answer,
    /// `AT+CHUP`: the call button during a call (or reject).
    HangUp,
    /// `AT+BVRA=1` / `=0`: the voice assistant button.
    Voice(bool),
    /// `AT+BLDN` or `ATD`: redial / dial; refused (we place no calls) but reported.
    Dial,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Send these bytes on the DLC.
    Send(Vec<u8>),
    /// The Service Level Connection is up: features both ways and the headset's codecs.
    Connected { hf_features: u32, msbc: bool },
    /// The headset set its speaker (`VGS`) or microphone (`VGM`) gain, 0..=15.
    SpeakerGain(u8),
    MicGain(u8),
    /// The codec is agreed: the audio link (CVSD or mSBC) can be set up now.
    CodecReady(u8),
    /// The headset asks for the audio link (`AT+BCC`, or its button during a call).
    AudioWanted,
    Button(Button),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slc { Features, Indicators, Up }

/// The AG's state for one headset.
#[derive(Debug)]
pub struct Ag {
    features: u32,
    /// We can carry mSBC (wide band) audio.
    msbc_ok: bool,
    pub hf_features: u32,
    codecs: Vec<u8>,
    slc: Slc,
    /// Indicator events on (`AT+CMER=3,0,0,1`).
    events: bool,
    /// The codec we sent in `+BCS` and wait to have confirmed.
    proposed: Option<u8>,
    pub codec: Option<u8>,
    /// A "call" (the desktop listening) is on.
    pub call: bool,
    line: Vec<u8>,
    overlong: bool,
}

impl Ag {
    /// `msbc`: whether our audio path carries mSBC; the features we advertise follow.
    pub fn new(msbc: bool) -> Ag {
        Ag { features: Self::features_for(msbc), msbc_ok: msbc, hf_features: 0, codecs: alloc::vec![CVSD], slc: Slc::Features,
            events: false, proposed: None, codec: None, call: false, line: Vec::new(), overlong: false }
    }
    /// What we put in `+BRSF` and in our SDP record (its low 5 bits: SDP's own layout).
    pub fn features_for(msbc: bool) -> u32 {
        ag::REJECT_CALL | ag::EXTENDED_ERRORS | ag::CODEC_NEGOTIATION | if msbc { ag::ESCO_S4 } else { 0 }
    }
    pub fn features(&self) -> u32 { self.features }
    pub fn connected(&self) -> bool { self.slc == Slc::Up }
    fn both(&self, ours: u32, theirs: u32) -> bool { self.features & ours != 0 && self.hf_features & theirs != 0 }
    fn negotiation(&self) -> bool { self.both(ag::CODEC_NEGOTIATION, hf::CODEC_NEGOTIATION) }
    /// The codec we would use: mSBC when both sides take it.
    pub fn best_codec(&self) -> u8 { if self.msbc_ok && self.negotiation() && self.codecs.contains(&MSBC) { MSBC } else { CVSD } }

    fn reply(out: &mut Vec<Event>, text: &str) {
        let mut b = Vec::with_capacity(text.len() + 4);
        b.extend_from_slice(b"\r\n");
        b.extend_from_slice(text.as_bytes());
        b.extend_from_slice(b"\r\n");
        out.push(Event::Send(b));
    }
    fn ok(out: &mut Vec<Event>) { Self::reply(out, "OK"); }
    fn error(out: &mut Vec<Event>) { Self::reply(out, "ERROR"); }

    /// Bytes from the headset (any split): the events they lead to.
    pub fn on_data(&mut self, data: &[u8]) -> Vec<Event> {
        let mut out = Vec::new();
        for &b in data {
            match b {
                b'\r' | b'\n' => {
                    let line = core::mem::take(&mut self.line);
                    let skip = core::mem::take(&mut self.overlong);
                    if !skip && !line.is_empty() { self.command(&line, &mut out); }
                }
                _ if self.line.len() >= MAX_LINE => self.overlong = true,
                _ => self.line.push(b),
            }
        }
        out
    }

    fn indicator(&mut self, ind: u8, value: u8, out: &mut Vec<Event>) {
        if !self.events { return; }
        let mut s = heapless_line();
        let _ = write!(s, "+CIEV: {},{}", ind, value);
        Self::reply(out, &s);
    }

    /// The desktop starts listening to the headset's microphone: a "call" begins and,
    /// with codec negotiation, the codec is proposed (`CodecReady` comes with the
    /// headset's confirmation); without it CVSD is ready at once.
    pub fn start_call(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        if !self.connected() { return out; }
        if !self.call {
            self.call = true;
            self.indicator(IND_CALL, 1, &mut out);
        }
        self.codec_connection(&mut out);
        out
    }

    fn codec_connection(&mut self, out: &mut Vec<Event>) {
        if self.negotiation() {
            let c = self.best_codec();
            self.proposed = Some(c);
            let mut s = heapless_line();
            let _ = write!(s, "+BCS: {}", c);
            Self::reply(out, &s);
        } else {
            self.codec = Some(CVSD);
            out.push(Event::CodecReady(CVSD));
        }
    }

    /// The desktop stopped listening: the call ends (the audio link goes separately).
    pub fn end_call(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        if self.call { self.call = false; self.indicator(IND_CALL, 0, &mut out); }
        out
    }

    /// Our speaker / microphone gain to the headset (0..=15).
    pub fn set_speaker_gain(&mut self, g: u8) -> Vec<Event> { self.gain("+VGS", g) }
    pub fn set_mic_gain(&mut self, g: u8) -> Vec<Event> { self.gain("+VGM", g) }
    fn gain(&mut self, what: &str, g: u8) -> Vec<Event> {
        let mut out = Vec::new();
        if !self.connected() || self.hf_features & hf::REMOTE_VOLUME == 0 { return out; }
        let mut s = heapless_line();
        let _ = write!(s, "{}: {}", what, g.min(15));
        Self::reply(&mut out, &s);
        out
    }

    fn command(&mut self, line: &[u8], out: &mut Vec<Event>) {
        let Ok(text) = core::str::from_utf8(line) else { return Self::error(out) };
        let t = text.trim();
        let up: alloc::string::String = t.chars().map(|c| c.to_ascii_uppercase()).collect();
        let arg = |prefix: &str| up.strip_prefix(prefix).map(str::trim);
        let num = |s: &str| s.trim().parse::<u32>().ok();
        if let Some(v) = arg("AT+BRSF=") {
            let Some(f) = num(v) else { return Self::error(out) };
            self.hf_features = f;
            let mut s = heapless_line();
            let _ = write!(s, "+BRSF: {}", self.features);
            Self::reply(out, &s);
            Self::ok(out);
        } else if let Some(v) = arg("AT+BAC=") {
            let codecs: Option<Vec<u8>> = v.split(',').take(8).map(|c| num(c).filter(|&n| n <= 255).map(|n| n as u8)).collect();
            match codecs {
                Some(c) if c.contains(&CVSD) => {
                    self.codecs = c;
                    Self::ok(out);
                    // New codecs while a codec connection waits: propose again.
                    if self.proposed.is_some() { self.codec_connection(out); }
                }
                _ => Self::error(out),
            }
        } else if up == "AT+CIND=?" {
            let mut s = alloc::string::String::from("+CIND: ");
            s.push_str(INDICATORS);
            Self::reply(out, &s);
            Self::ok(out);
        } else if up == "AT+CIND?" {
            let mut s = heapless_line();
            let _ = write!(s, "+CIND: 1,{},0,0,5,0,5", self.call as u8);
            Self::reply(out, &s);
            Self::ok(out);
            if self.slc == Slc::Features { self.slc = Slc::Indicators; }
        } else if let Some(v) = arg("AT+CMER=") {
            // 3,0,0,1 turns indicator events on; 3,0,0,0 off.
            let parts: Vec<&str> = v.split(',').collect();
            let Some(on) = parts.get(3).and_then(|p| num(p)) else { return Self::error(out) };
            self.events = on == 1;
            Self::ok(out);
            if self.slc != Slc::Up && self.events {
                self.slc = Slc::Up;
                out.push(Event::Connected { hf_features: self.hf_features, msbc: self.best_codec() == MSBC });
            }
        } else if up == "AT+CHLD=?" {
            // We advertise no three-way calling; answer plainly for headsets that ask anyway.
            Self::reply(out, "+CHLD: (0,1,2)");
            Self::ok(out);
        } else if let Some(v) = arg("AT+BCS=") {
            match (num(v), self.proposed) {
                (Some(c), Some(p)) if c == p as u32 => {
                    self.proposed = None;
                    self.codec = Some(p);
                    Self::ok(out);
                    out.push(Event::CodecReady(p));
                }
                _ => {
                    Self::error(out);
                    // The headset wants another codec: propose ours again (CVSD fallback).
                    if self.proposed.is_some() { self.proposed = Some(CVSD); Self::reply(out, "+BCS: 1"); }
                }
            }
        } else if up == "AT+BCC" {
            Self::ok(out);
            if self.call { self.codec_connection(out); } else { out.push(Event::AudioWanted); }
        } else if let Some(v) = arg("AT+VGS=") {
            match num(v).filter(|&g| g <= 15) { Some(g) => { Self::ok(out); out.push(Event::SpeakerGain(g as u8)); } None => Self::error(out) }
        } else if let Some(v) = arg("AT+VGM=") {
            match num(v).filter(|&g| g <= 15) { Some(g) => { Self::ok(out); out.push(Event::MicGain(g as u8)); } None => Self::error(out) }
        } else if up == "ATA" {
            Self::ok(out);
            out.push(Event::Button(Button::Answer));
        } else if up == "AT+CHUP" {
            Self::ok(out);
            out.push(Event::Button(Button::HangUp));
        } else if let Some(v) = arg("AT+BVRA=") {
            match num(v) { Some(n @ 0..=1) => { Self::ok(out); out.push(Event::Button(Button::Voice(n == 1))); } _ => Self::error(out) }
        } else if up.starts_with("ATD") || up == "AT+BLDN" {
            Self::error(out);
            out.push(Event::Button(Button::Dial));
        } else if up == "AT+COPS?" {
            Self::reply(out, "+COPS: 0,0,\"SexOS\"");
            Self::ok(out);
        } else if up == "AT+BTRH?" || up == "AT+CLCC" || up == "AT+CNUM" {
            Self::ok(out);
        } else if ["AT+CLIP=", "AT+CCWA=", "AT+CMEE=", "AT+NREC=", "AT+COPS=", "AT+BIA=", "AT+XAPL=", "AT+IPHONEACCEV=", "AT+XEVENT=", "AT+ANDROID"]
            .iter().any(|p| up.starts_with(p)) {
            Self::ok(out);
        } else {
            Self::error(out);
        }
    }
}

/// A short line buffer for formatted replies.
fn heapless_line() -> alloc::string::String { alloc::string::String::with_capacity(32) }
