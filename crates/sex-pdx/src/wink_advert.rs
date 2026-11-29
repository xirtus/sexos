// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Wink adverts: the 20-byte Bluetooth LE adverts a phone sends while it signs in to this
//! computer by QR code (FIDO hybrid transport, service data under UUID 0xFFF9).
//!
//! Cufflinks hears them and hands each to Files, which keeps the last few in memory (never
//! on disk) for the programs that show a Wink QR code: Tatami and the Shell's lock screen.
//! An advert is useless without the QR code's secret, which only the program that drew the
//! code has, so this is only about not giving the radio's traffic to every program.
//!
//! Request: `type_id` [`OP`], arg0 = verb | chunk << 8 | seq << 16, arg1 per verb.
//! - [`PUT`] (Cufflinks): arg1 = 8 bytes at `chunk * 8` of the advert. Chunk 2 (bytes
//!   16..20) completes it. No reply.
//! - [`LATEST`] (reader): reply status | seq << 8 | age in ms << 40, for the newest advert.
//! - [`GET`] (reader): the 7 bytes at `chunk * 7` of advert `seq`. Reply: the bytes, or
//!   [`GONE`] << 56 when that advert has been replaced.
//!
//! Replies: [`TAG`] << 56 | 56 bits of payload.

pub const OP: u64 = 0x2D7;
/// The FIDO Alliance's 16-bit service UUID for hybrid adverts.
pub const SERVICE_UUID: u16 = 0xFFF9;
pub const ADVERT_BYTES: usize = 20;
/// How many adverts Files keeps.
pub const KEPT: usize = 4;
/// Adverts older than this are not handed out (ms).
pub const MAX_AGE_MS: u64 = 30_000;

pub const PUT: u8 = 1;
pub const LATEST: u8 = 2;
pub const GET: u8 = 3;

pub const OK: u8 = 0;
pub const NONE: u8 = 1;
pub const DENIED: u8 = 2;
pub const INVALID: u8 = 3;

pub const TAG: u64 = 0xCA;
/// GET's answer when the advert is gone.
pub const GONE: u64 = 0xCB;
/// Whether `word` is any answer from this protocol (for a reader picking its replies).
pub fn is_answer(word: u64) -> bool { matches!(word >> 56, TAG | GONE) }

pub fn request(verb: u8, chunk: u8, seq: u32) -> u64 { verb as u64 | (chunk as u64) << 8 | (seq as u64) << 16 }
pub fn decode_request(arg0: u64) -> (u8, u8, u32) { (arg0 as u8, (arg0 >> 8) as u8, (arg0 >> 16) as u32) }
pub fn reply(payload: u64) -> u64 { TAG << 56 | payload & 0x00FF_FFFF_FFFF_FFFF }
pub fn decode_reply(word: u64) -> Option<u64> { (word >> 56 == TAG).then_some(word & 0x00FF_FFFF_FFFF_FFFF) }

/// Who is asking, as Files sees it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Caller { Cufflinks, Reader, Other }

#[derive(Clone, Copy)]
struct Kept { seq: u32, at: u64, bytes: [u8; ADVERT_BYTES] }

/// Files' side: the adverts in memory.
pub struct Adverts { kept: [Option<Kept>; KEPT], next: u32, staged: [u8; 24], have: u8 }

impl Default for Adverts { fn default() -> Self { Self::new() } }

impl Adverts {
    pub const fn new() -> Adverts { Adverts { kept: [None; KEPT], next: 1, staged: [0; 24], have: 0 } }

    /// One request; `now` in ms. The word to reply with, or None (PUT).
    pub fn handle(&mut self, caller: Caller, arg0: u64, arg1: u64, now: u64) -> Option<u64> {
        let (verb, chunk, seq) = decode_request(arg0);
        match (verb, caller) {
            (PUT, Caller::Cufflinks) => {
                let c = chunk as usize;
                if c > 2 { return None; }
                self.staged[c * 8..c * 8 + 8].copy_from_slice(&arg1.to_le_bytes());
                self.have |= 1 << c;
                if c == 2 {
                    if self.have == 0b111 {
                        let mut bytes = [0u8; ADVERT_BYTES];
                        bytes.copy_from_slice(&self.staged[..ADVERT_BYTES]);
                        self.keep(bytes, now);
                    }
                    self.have = 0;
                }
                None
            }
            (PUT, _) => None,
            (_, Caller::Reader) => Some(match verb {
                LATEST => match self.newest(now) {
                    Some(k) => reply(OK as u64 | (k.seq as u64) << 8 | (now.saturating_sub(k.at).min(0xFFFF)) << 40),
                    None => reply(NONE as u64),
                },
                GET => match self.kept.iter().flatten().find(|k| k.seq == seq && now.saturating_sub(k.at) <= MAX_AGE_MS) {
                    Some(k) if chunk < 3 => {
                        let mut b = [0u8; 8];
                        let from = chunk as usize * 7;
                        let end = (from + 7).min(ADVERT_BYTES);
                        b[..end - from].copy_from_slice(&k.bytes[from..end]);
                        reply(u64::from_le_bytes(b))
                    }
                    // Its own tag, so a missing advert is never put together from pieces.
                    _ => GONE << 56,
                },
                _ => reply(INVALID as u64),
            }),
            _ => Some(reply(DENIED as u64)),
        }
    }

    fn keep(&mut self, bytes: [u8; ADVERT_BYTES], now: u64) {
        // The same advert again (the phone repeats it): only its time moves.
        if let Some(k) = self.kept.iter_mut().flatten().find(|k| k.bytes == bytes) { k.at = now; return; }
        let slot = (0..KEPT).min_by_key(|&i| self.kept[i].map_or(0, |k| k.seq as u64 + 1)).unwrap_or(0);
        self.kept[slot] = Some(Kept { seq: self.next, at: now, bytes });
        self.next = self.next.wrapping_add(1).max(1);
    }

    fn newest(&self, now: u64) -> Option<Kept> {
        self.kept.iter().flatten().filter(|k| now.saturating_sub(k.at) <= MAX_AGE_MS).max_by_key(|k| (k.at, k.seq)).copied()
    }
}

/// Cufflinks's side: the requests that hand one advert to Files.
pub fn put_requests(advert: &[u8; ADVERT_BYTES]) -> [(u64, u64); 3] {
    let mut padded = [0u8; 24];
    padded[..ADVERT_BYTES].copy_from_slice(advert);
    core::array::from_fn(|c| (request(PUT, c as u8, 0), u64::from_le_bytes(padded[c * 8..c * 8 + 8].try_into().unwrap())))
}

/// A reader's side: the requests after LATEST answered `seq`, and putting the replies
/// back together. None when any reply was not a piece of that advert.
pub fn get_requests(seq: u32) -> [u64; 3] { core::array::from_fn(|c| request(GET, c as u8, seq)) }
pub fn assemble(words: [u64; 3]) -> Option<[u8; ADVERT_BYTES]> {
    let mut out = [0u8; 21];
    for (c, w) in words.iter().enumerate() {
        let p = decode_reply(*w)?;
        out[c * 7..c * 7 + 7].copy_from_slice(&p.to_le_bytes()[..7]);
    }
    Some(out[..ADVERT_BYTES].try_into().unwrap())
}
/// LATEST's answer: (seq, age ms) of the newest advert.
pub fn decode_latest(word: u64) -> Option<(u32, u64)> {
    let p = decode_reply(word)?;
    (p as u8 == OK).then(|| ((p >> 8) as u32, p >> 40))
}
