// SPDX-License-Identifier: GPL-3.0-only
//! The person's say over sound, kept by Bell: a master volume and mute over everything
//! Bell plays, and a volume and mute for each program row's stream on top of the
//! volume the program asks for in its own ring (`sound_ring::VOLUME`).
//!
//! Only the desktop asks: Shell (volume keys), SilkBar (reads), and Spindle rows (the
//! `volume` command). A program cannot turn others down or itself up past the person's
//! setting. Volumes are percent, 0..=100; master follows a squared curve so equal key
//! steps sound like equal steps.
//!
//! rdi = op OP_MIXER, rsi = action, rdx = a, r10 = b. Bell replies with a value.

/// Shell, SilkBar or Spindle to Bell.
pub const OP_MIXER: u64 = 0xCA;

/// Master volume to `a` (0..=100). Replies with `state`.
pub const SET_MASTER: u64 = 1;
/// Master mute: `a` 0 off, 1 on, 2 toggle. Replies with `state`.
pub const MUTE_MASTER: u64 = 2;
/// Master volume by `a` as i64 (a volume key's step); unmutes. Replies with `state`
/// and plays a short tick at the new loudness.
pub const STEP_MASTER: u64 = 3;
/// Row `a`'s stream: volume `b & 0xFF` (0..=100), muted when `b & MUTED`.
/// Replies with that row's `stream` word.
pub const SET_STREAM: u64 = 4;
/// Replies with `state`.
pub const STATE: u64 = 5;
/// Replies with row `a`'s `stream` word.
pub const STREAM: u64 = 6;
/// Whether row `a`'s program may hear the microphone: `b` 1 allows, 0 stops it at
/// once. Only the person decides; it lapses when the program ends. Replies with that
/// row's `stream` word.
pub const MICROPHONE: u64 = 7;
/// Replies with the `outputs` word: how many outputs the card has, of what kind,
/// and which play. One word holds them all.
pub const OUTPUTS: u64 = 8;
/// Play to the outputs in mask `a` (bit k is output k) and silence the rest.
/// Replies with the `outputs` word, or `REFUSED` when `a` names none. `a` = `AUTO`
/// goes back to the default outputs, following the headphone jack.
pub const SET_OUTPUTS: u64 = 10;
pub const AUTO: u64 = 1 << 8;
/// Which program a media key (play/pause, stop, next, previous) is for: program `a`
/// (the focused one's PD, 0 for none) when it has played sound since it started, else
/// the program that most recently started playing. Replies with that row's `stream`
/// word (its PD inside), or `REFUSED` when no program has played. Shell asks; Bell
/// only names the program, and Shell delivers the key to it as an ordinary key.
pub const LAST_PLAYER: u64 = 11;
/// Whether a program's sound stream is playing now (open and not paused): replies
/// `STREAMING_TAG | 1` if so, `STREAMING_TAG` if not. The Shell asks before idle dims
/// or locks the screen. Its own tag keeps the answer apart from the other mixer
/// answers, which the Shell matches to its asks in order.
pub const STREAMING: u64 = 12;
/// Master microphone mute: `a` 0 off, 1 on, 2 toggle. Replies with `state`.
pub const MUTE_MIC: u64 = 13;
/// Master microphone gain by `a` as i64 (0..=100, clamped). Replies with `state`.
pub const STEP_MIC: u64 = 14;
/// Master microphone gain to `a` (0..=100). Replies with `state`.
pub const SET_MIC: u64 = 15;
pub const STREAMING_TAG: u64 = 0x4E << 56;
pub const fn is_streaming_reply(word: u64) -> bool { word >> 8 == STREAMING_TAG >> 8 }
/// Replies with the `inputs` word: which microphones there are, which one records,
/// and the person's choice (`INPUT_AUTO` when Bell picks).
pub const INPUTS: u64 = 13;
/// Record from input kind `a` (`INPUT_HEADSET`, `INPUT_BUILT_IN`, `INPUT_USB`) or back
/// to `INPUT_AUTO`: a USB mic, else a plugged-in headset, else the built-in mics.
/// A program may still ask for another input for itself (`sound_ring::INPUT`) while it
/// listens. Replies with the `inputs` word, or `REFUSED` for an unknown kind.
pub const SET_INPUT: u64 = 14;
/// Input kinds.
pub const INPUT_AUTO: u8 = 0;
/// A microphone in a headset jack the card senses.
pub const INPUT_HEADSET: u8 = 1;
/// The laptop's own microphones (on Tiger Lake: the digital mics on the audio DSP).
pub const INPUT_BUILT_IN: u8 = 2;
/// A USB microphone or headset.
pub const INPUT_USB: u8 = 3;
pub const INPUT_KINDS: u8 = 4;
/// The inputs word: kinds present (bit k for kind k, bits 0..8), the kind recording
/// now (bits 8..12, `INPUT_AUTO` while nothing records) and the person's choice
/// (bits 12..16).
pub const fn inputs(present: u8, used: u8, chosen: u8) -> u64 {
    TAG | present as u64 | ((used & 0xF) as u64) << 8 | ((chosen & 0xF) as u64) << 12
}
pub const fn inputs_present(word: u64) -> u8 { word as u8 }
pub const fn inputs_used(word: u64) -> u8 { (word >> 8 & 0xF) as u8 }
pub const fn inputs_chosen(word: u64) -> u8 { (word >> 12 & 0xF) as u8 }
/// A short name for an input kind, for menus and command lines.
pub const fn input_name(kind: u8) -> &'static str {
    match kind { INPUT_HEADSET => "headset", INPUT_BUILT_IN => "built-in", INPUT_USB => "usb", _ => "auto" }
}
/// Set in the outputs word while Bell follows the headphone jack.
pub const OUTPUTS_AUTO: u64 = 1 << 12;

/// An output's kind.
pub const LINE_OUT: u8 = 0;
pub const SPEAKER: u8 = 1;
pub const HEADPHONES: u8 = 2;
/// A monitor, over HDMI or DisplayPort.
pub const HDMI: u8 = 3;
pub const DISPLAYPORT: u8 = 4;
/// A USB sound card or headset.
pub const USB: u8 = 5;
pub const OTHER: u8 = 14;
/// The one output of a virtual sound card.
pub const VIRTUAL: u8 = 15;
pub const MAX_OUTPUTS: usize = 8;
/// The outputs word: which play (bits 0..8), how many there are (bits 8..12), and
/// output k's kind in bits 16+4k..20+4k.
pub const fn outputs(on: u8, kinds: &[u8]) -> u64 {
    let mut w = TAG | on as u64 | ((kinds.len() & 0xF) as u64) << 8;
    let mut k = 0;
    while k < kinds.len() && k < MAX_OUTPUTS { w |= ((kinds[k] & 0xF) as u64) << (16 + 4 * k); k += 1; }
    w
}
pub const fn outputs_on(word: u64) -> u8 { word as u8 }
pub const fn outputs_count(word: u64) -> u8 { (word >> 8 & 0xF) as u8 }
pub const fn output_kind(word: u64, k: usize) -> u8 { (word >> (16 + 4 * k) & 0xF) as u8 }

pub const MUTED: u64 = 1 << 8;
/// Every mixer reply carries this in its top byte, so a caller can tell it from
/// Bell's other replies (a notification's event id) that may arrive in between.
pub const TAG: u64 = 0x4D << 56;
pub const fn is_reply(word: u64) -> bool { word >> 56 == TAG >> 56 }
/// Reply when the caller may not ask, or the request is malformed.
pub const REFUSED: u64 = TAG | 1 << 55;

/// Master state word: volume in bits 0..8, muted bit 8, sound card present bit 9,
/// microphone attenuation (100 - mic_volume) in bits 16..24 (0 at default 100%), and
/// microphone muted bit 24. Keeping bits 0..10 and upper bits zero at default (100%,
/// unmuted) preserves exact wire compatibility with legacy callers.
pub const fn state(volume: u8, muted: bool, card: bool) -> u64 { TAG | volume as u64 | (muted as u64) << 8 | (card as u64) << 9 }
pub const fn state_with_mic(volume: u8, muted: bool, card: bool, mic_volume: u8, mic_muted: bool) -> u64 {
    let mic = if mic_volume > 100 { 100 } else { mic_volume };
    let atten = 100u8 - mic;
    state(volume, muted, card) | (atten as u64) << 16 | (mic_muted as u64) << 24
}
pub const fn state_volume(word: u64) -> u8 { word as u8 }
pub const fn state_muted(word: u64) -> bool { word & 1 << 8 != 0 }
pub const fn state_card(word: u64) -> bool { word & 1 << 9 != 0 }
pub const fn state_mic_volume(word: u64) -> u8 {
    let atten = (word >> 16) as u8;
    100u8.saturating_sub(if atten > 100 { 100 } else { atten })
}
pub const fn state_mic_muted(word: u64) -> bool { word & 1 << 24 != 0 }

/// One row's stream word: the person's volume (bits 0..8), muted (bit 8), playing
/// (bit 9), may hear the microphone (bit 10), hearing it now (bit 11), the volume the program asks for (bits 16..24), its PD (bits 32..56), and
/// `TAG`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stream { pub volume: u8, pub muted: bool, pub playing: bool, pub asked: u8, pub pd: u32, pub mic_allowed: bool, pub listening: bool }
impl Stream {
    pub const fn word(self) -> u64 {
        TAG | self.volume as u64 | (self.muted as u64) << 8 | (self.playing as u64) << 9
            | (self.mic_allowed as u64) << 10 | (self.listening as u64) << 11 | (self.asked as u64) << 16 | ((self.pd & 0xFF_FFFF) as u64) << 32
    }
    pub const fn of(word: u64) -> Stream {
        Stream { volume: word as u8, muted: word & 1 << 8 != 0, playing: word & 1 << 9 != 0, asked: (word >> 16) as u8, pd: ((word >> 32) & 0xFF_FFFF) as u32,
            mic_allowed: word & 1 << 10 != 0, listening: word & 1 << 11 != 0 }
    }
}

/// Gain in 1/65536 for a master volume: squared, so 50% is a quarter of the amplitude.
pub const fn master_gain(volume: u8) -> u32 {
    let v = if volume > 100 { 100 } else { volume } as u32;
    v * v * 65536 / 10_000
}

// ── Per-PD Audio Capture Tap & Private Browser Sink (Cabaret / Bell) ────────

/// Cabaret / Shell -> Bell: request, consent-grant, query, or stop a per-PD audio tap.
pub const OP_MIXER_APP_TAP: u64 = 0xCD;
/// Cabaret -> Bell: configure an isolated private sink for Browser Source audio.
pub const OP_MIXER_PRIVATE_SINK: u64 = 0xCE;

const APP_TAP_REPLY_BIT: u64 = 1 << 54;
const PRIVATE_SINK_REPLY_BIT: u64 = 1 << 53;

/// Lifecycle state of a per-PD audio capture tap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AppTapState {
    Off = 0,
    WaitingConsent = 1,
    Active = 2,
}

impl AppTapState {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Off),
            1 => Some(Self::WaitingConsent),
            2 => Some(Self::Active),
            _ => None,
        }
    }
}

/// Control action sent via `OP_MIXER_APP_TAP`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AppTapAction {
    Query = 0,
    RequestStart = 1,
    GrantConsent = 2,
    Stop = 3,
}

impl AppTapAction {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Query),
            1 => Some(Self::RequestStart),
            2 => Some(Self::GrantConsent),
            3 => Some(Self::Stop),
            _ => None,
        }
    }
}

/// Wire request for `OP_MIXER_APP_TAP`.
///
/// `RequestStart` moves an `Off` tap into `WaitingConsent`; only a person-facing
/// authority (Shell) sending `GrantConsent` can transition it to `Active`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppTapRequest {
    pub action: AppTapAction,
    pub target_pd: u32,
    pub tap_id: u32,
    pub owner_pd: u32,
}

impl AppTapRequest {
    pub const fn new(
        action: AppTapAction,
        target_pd: u32,
        tap_id: u32,
        owner_pd: u32,
    ) -> Option<Self> {
        if target_pd == 0
            || target_pd > 0xFF_FFFF
            || tap_id == 0
            || tap_id > 0xFF_FFFF
            || owner_pd == 0
            || owner_pd > 0xFF_FFFF
        {
            return None;
        }
        Some(Self {
            action,
            target_pd,
            tap_id,
            owner_pd,
        })
    }

    pub const fn args(self) -> [u64; 3] {
        [
            (self.action as u64) | ((self.target_pd as u64) << 8),
            (self.tap_id as u64) | ((self.owner_pd as u64) << 24),
            0,
        ]
    }

    pub fn decode(args: [u64; 3]) -> Option<Self> {
        if (args[0] >> 32) != 0 || (args[1] >> 48) != 0 || args[2] != 0 {
            return None;
        }
        let action = AppTapAction::from_u8((args[0] & 0xFF) as u8)?;
        let target_pd = ((args[0] >> 8) & 0xFF_FFFF) as u32;
        let tap_id = (args[1] & 0xFF_FFFF) as u32;
        let owner_pd = ((args[1] >> 24) & 0xFF_FFFF) as u32;
        Self::new(action, target_pd, tap_id, owner_pd)
    }
}

/// Bell's reply to `OP_MIXER_APP_TAP`, tagged so `is_reply(word)` holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppTapReply {
    pub state: AppTapState,
    pub target_pd: u32,
    pub tap_id: u32,
}

impl AppTapReply {
    pub const fn new(state: AppTapState, target_pd: u32, tap_id: u32) -> Option<Self> {
        if target_pd == 0 || target_pd > 0xFF_FFFF || tap_id == 0 || tap_id > 0xFF_FFFF {
            return None;
        }
        Some(Self {
            state,
            target_pd,
            tap_id,
        })
    }

    pub const fn word(self) -> u64 {
        TAG | APP_TAP_REPLY_BIT
            | ((self.state as u64) << 48)
            | ((self.tap_id as u64) << 24)
            | (self.target_pd as u64)
    }

    pub fn decode(word: u64) -> Option<Self> {
        if !is_reply(word)
            || word == REFUSED
            || (word & APP_TAP_REPLY_BIT) == 0
            || (word & (0xF << 50)) != 0
        {
            return None;
        }
        let state = AppTapState::from_u8(((word >> 48) & 0x3) as u8)?;
        let tap_id = ((word >> 24) & 0xFF_FFFF) as u32;
        let target_pd = (word & 0xFF_FFFF) as u32;
        Self::new(state, target_pd, tap_id)
    }
}

/// Routing mode for an isolated Browser Source sink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PrivateSinkRoute {
    /// Captured solely into the owning studio session; silent on all physical speakers.
    CaptureOnly = 1,
    /// Captured into the owning studio session AND locally monitored to output devices.
    CaptureAndMonitor = 2,
    /// Tear down the private sink and restore normal routing.
    Release = 3,
}

impl PrivateSinkRoute {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::CaptureOnly),
            2 => Some(Self::CaptureAndMonitor),
            3 => Some(Self::Release),
            _ => None,
        }
    }
}

/// Specification for an isolated Browser Source audio sink (`OP_MIXER_PRIVATE_SINK`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrivateSinkSpec {
    pub sink_id: u32,
    pub source_pd: u32,
    pub owner_pd: u32,
    pub route: PrivateSinkRoute,
    pub gain_percent: u8,
    pub muted: bool,
}

impl PrivateSinkSpec {
    pub const fn new(
        sink_id: u32,
        source_pd: u32,
        owner_pd: u32,
        route: PrivateSinkRoute,
        gain_percent: u8,
        muted: bool,
    ) -> Option<Self> {
        if sink_id == 0
            || sink_id > 0xFF_FFFF
            || source_pd == 0
            || source_pd > 0xFF_FFFF
            || owner_pd == 0
            || owner_pd > 0xFF_FFFF
            || gain_percent > 100
        {
            return None;
        }
        Some(Self {
            sink_id,
            source_pd,
            owner_pd,
            route,
            gain_percent,
            muted,
        })
    }

    pub const fn args(self) -> [u64; 3] {
        let arg0 = (self.sink_id as u64)
            | ((self.source_pd as u64) << 24)
            | ((self.route as u64) << 48)
            | ((self.muted as u64) << 56);
        let arg1 = (self.owner_pd as u64) | ((self.gain_percent as u64) << 24);
        [arg0, arg1, 0]
    }

    pub fn decode(args: [u64; 3]) -> Option<Self> {
        if (args[0] >> 57) != 0 || (args[1] >> 32) != 0 || args[2] != 0 {
            return None;
        }
        let sink_id = (args[0] & 0xFF_FFFF) as u32;
        let source_pd = ((args[0] >> 24) & 0xFF_FFFF) as u32;
        let route = PrivateSinkRoute::from_u8(((args[0] >> 48) & 0xFF) as u8)?;
        let muted = ((args[0] >> 56) & 1) != 0;
        let owner_pd = (args[1] & 0xFF_FFFF) as u32;
        let gain_percent = ((args[1] >> 24) & 0xFF) as u8;
        Self::new(sink_id, source_pd, owner_pd, route, gain_percent, muted)
    }
}

pub const fn private_sink_reply(
    sink_id: u32,
    route: PrivateSinkRoute,
    active: bool,
) -> Option<u64> {
    if sink_id == 0 || sink_id > 0xFF_FFFF {
        return None;
    }
    Some(
        TAG | PRIVATE_SINK_REPLY_BIT
            | ((active as u64) << 32)
            | ((route as u64) << 24)
            | (sink_id as u64),
    )
}

pub fn decode_private_sink_reply(word: u64) -> Option<(u32, PrivateSinkRoute, bool)> {
    if !is_reply(word)
        || word == REFUSED
        || (word & PRIVATE_SINK_REPLY_BIT) == 0
        || (word & APP_TAP_REPLY_BIT) != 0
        || ((word >> 33) & 0xF_FFFF) != 0
    {
        return None;
    }
    let sink_id = (word & 0xFF_FFFF) as u32;
    if sink_id == 0 {
        return None;
    }
    let route = PrivateSinkRoute::from_u8(((word >> 24) & 0xFF) as u8)?;
    let active = ((word >> 32) & 1) != 0;
    Some((sink_id, route, active))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_state_preserves_legacy_word_and_packs_mic() {
        assert_eq!(state(100, false, true), 0x4d00_0000_0000_0264);
        assert_eq!(state_with_mic(100, false, true, 100, false), 0x4d00_0000_0000_0264);
        assert_eq!(state_with_mic(50, true, true, 100, false), 0x4d00_0000_0000_0332);
        let w = state_with_mic(75, false, true, 85, true);
        assert_eq!(state_volume(w), 75);
        assert!(!state_muted(w));
        assert!(state_card(w));
        assert_eq!(state_mic_volume(w), 85);
        assert!(state_mic_muted(w));
        let zero = state_with_mic(10, true, false, 0, false);
        assert_eq!(state_mic_volume(zero), 0);
        assert!(!state_mic_muted(zero));
        assert_eq!(state_mic_volume(state(55, false, true)), 100);
        assert!(!state_mic_muted(state(55, false, true)));
    }
}
