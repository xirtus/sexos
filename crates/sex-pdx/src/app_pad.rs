// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Game controllers for programs. SexUSB reads every controller, USB and Bluetooth
//! (Cufflinks hands Bluetooth reports to it), and decodes it with `sex-gamepad` into
//! one standard layout. The same three words then travel:
//!
//! 1. SexUSB to Input, opcode [`OP_USB_PAD`];
//! 2. Input to Shell, opcode [`OP_PAD`];
//! 3. Shell to the focused program window, as an input event (`app_key` opcode 0x202,
//!    class [`CLASS`] in the third word's low byte).
//!
//! Only the focused program hears controllers. When focus moves, Shell tells the
//! program it left that every controller let go, and tells the program it reached
//! which controllers are there and how they stand.
//!
//! Each controller has a number (0..[`MAX_PADS`]) for as long as it stays connected.
//! [`Pad::Connected`] comes first, then [`Pad::State`] whenever its input changes,
//! then [`Pad::Gone`]. Every state is the whole controller, so a program may skip
//! states without losing anything but motion in between. Decoding authenticates no
//! sender: each hop checks who sent the words.

pub const CLASS: u64 = 8;
/// SexUSB to Input.
pub const OP_USB_PAD: u64 = 0x262;
/// Input to Shell.
pub const OP_PAD: u64 = 0x263;
pub const MAX_PADS: u8 = 8;
/// Program to Shell, and Shell to SexUSB: rumble or light a controller ([`Output`]).
/// Shell passes it on only from the program that has focus, on its route
/// [`SHELL_USB_SLOT`]; SexUSB takes it only from Shell, and hands a Bluetooth
/// controller's to Cufflinks (`bt_hci::Shared::pad_out_push`).
pub const OP_PAD_OUT: u64 = 0x264;
/// Shell's route to SexUSB (a static genesis grant, kernel `init.rs`).
pub const SHELL_USB_SLOT: u64 = 265;
/// [`Pad::State::battery`] when the controller reports none.
pub const NO_BATTERY: u8 = 0x7F;
/// [`Pad::State::battery`] bit: charging. The low seven bits are the percentage.
pub const CHARGING: u8 = 0x80;

/// One controller's input: SDL's standard layout. `buttons` bit n is SDL's
/// `SDL_GameControllerButton` n (A south, B east, X west, Y north, Back, Guide,
/// Start, left stick, right stick, LB, RB, up, down, left, right, misc, four paddles,
/// touchpad). Sticks are -32768..=32767 with Y growing downward; triggers 0..=32767.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Input {
    pub buttons: u32,
    pub left_x: i16,
    pub left_y: i16,
    pub right_x: i16,
    pub right_y: i16,
    pub left_trigger: i16,
    pub right_trigger: i16,
}

/// Every button bit.
pub const BUTTONS: u32 = (1 << 21) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pad {
    /// Controller `pad` arrived. `kind` is `sex_gamepad::Kind` (1 Xbox 360, 2 Xbox
    /// One/Series, 3 DualSense, 4 DualShock 4, 5 other HID gamepad).
    Connected { pad: u8, kind: u8, vendor: u16, product: u16, bluetooth: bool },
    /// Its input now. `battery`: percentage | [`CHARGING`], or [`NO_BATTERY`].
    State { pad: u8, input: Input, battery: u8 },
    /// It went away.
    Gone { pad: u8 },
}

impl Pad {
    pub fn pad(&self) -> u8 {
        match *self { Pad::Connected { pad, .. } | Pad::State { pad, .. } | Pad::Gone { pad } => pad }
    }
    /// The three message words.
    pub fn wire(&self) -> [u64; 3] {
        let head = |pad: u8, op: u64, battery: u8| CLASS | ((pad & 0xF) as u64) << 8 | op << 12 | (battery as u64) << 16;
        match *self {
            Pad::Connected { pad, kind, vendor, product, bluetooth } =>
                [vendor as u64 | (product as u64) << 16 | (kind as u64) << 32 | (bluetooth as u64) << 40, 0, head(pad, 1, 0)],
            Pad::State { pad, input: i, battery } => [
                i.left_x as u16 as u64 | (i.left_y as u16 as u64) << 16 | (i.right_x as u16 as u64) << 32 | (i.right_y as u16 as u64) << 48,
                (i.buttons & BUTTONS) as u64 | (i.left_trigger.max(0) as u64) << 32 | (i.right_trigger.max(0) as u64) << 48,
                head(pad, 2, battery),
            ],
            Pad::Gone { pad } => [0, 0, head(pad, 3, 0)],
        }
    }
    pub fn decode(a0: u64, a1: u64, a2: u64) -> Option<Pad> {
        if a2 & 0xFF != CLASS || a2 >> 24 != 0 { return None; }
        let pad = (a2 >> 8 & 0xF) as u8;
        if pad >= MAX_PADS { return None; }
        let battery = (a2 >> 16) as u8;
        match a2 >> 12 & 0xF {
            1 if a1 == 0 && a0 >> 41 == 0 && battery == 0 => Some(Pad::Connected {
                pad, vendor: a0 as u16, product: (a0 >> 16) as u16, kind: (a0 >> 32) as u8, bluetooth: a0 >> 40 & 1 != 0,
            }),
            2 => {
                let buttons = a1 as u32;
                let (lt, rt) = ((a1 >> 32) as u16, (a1 >> 48) as u16);
                if buttons & !BUTTONS != 0 || lt > 0x7FFF || rt > 0x7FFF { return None; }
                if battery & !CHARGING > 100 && battery != NO_BATTERY { return None; }
                Some(Pad::State { pad, battery, input: Input {
                    buttons, left_trigger: lt as i16, right_trigger: rt as i16,
                    left_x: a0 as u16 as i16, left_y: (a0 >> 16) as u16 as i16, right_x: (a0 >> 32) as u16 as i16, right_y: (a0 >> 48) as u16 as i16,
                } })
            }
            3 if a0 == 0 && a1 == 0 && battery == 0 => Some(Pad::Gone { pad }),
            _ => None,
        }
    }
}

/// Words waiting for one receiver: arrivals and departures in order, and each
/// controller's newest state, which replaces an older one not yet sent. A state is
/// always sent after the arrival queued before it.
pub struct Outbox {
    control: [Option<Pad>; 16],
    head: usize,
    len: usize,
    state: [Option<Pad>; MAX_PADS as usize],
}

impl Outbox {
    pub const fn new() -> Outbox { Outbox { control: [None; 16], head: 0, len: 0, state: [None; MAX_PADS as usize] } }
    pub fn pending(&self) -> bool { self.len != 0 || self.state.iter().any(|s| s.is_some()) }
    /// Queue `p`. False when 16 arrivals and departures already wait.
    pub fn push(&mut self, p: Pad) -> bool {
        let n = p.pad() as usize;
        if n >= MAX_PADS as usize { return false; }
        if let Pad::State { .. } = p { self.state[n] = Some(p); return true; }
        if self.len == self.control.len() { return false; }
        // A state queued before an arrival or departure is out of date.
        self.state[n] = None;
        self.control[(self.head + self.len) % self.control.len()] = Some(p);
        self.len += 1;
        true
    }
    /// What goes next.
    pub fn front(&self) -> Option<Pad> {
        if self.len != 0 { return self.control[self.head]; }
        self.state.iter().flatten().next().copied()
    }
    /// Take away what [`Outbox::front`] gave.
    pub fn pop(&mut self) {
        if self.len != 0 {
            self.control[self.head] = None;
            self.head = (self.head + 1) % self.control.len();
            self.len -= 1;
        } else if let Some(s) = self.state.iter_mut().find(|s| s.is_some()) {
            *s = None;
        }
    }
    pub fn clear(&mut self) { *self = Outbox::new(); }
}

/// What Shell remembers of each controller, to tell a program that gains or loses
/// focus.
pub struct Table { pads: [Option<(Pad, Pad)>; MAX_PADS as usize] }

impl Table {
    pub const fn new() -> Table { Table { pads: [None; MAX_PADS as usize] } }
    pub fn any(&self) -> bool { self.pads.iter().any(|p| p.is_some()) }
    /// Remember `p`. False for a state of a controller that never arrived.
    pub fn note(&mut self, p: Pad) -> bool {
        let n = p.pad() as usize;
        if n >= MAX_PADS as usize { return false; }
        match p {
            Pad::Connected { pad, .. } => { self.pads[n] = Some((p, Pad::State { pad, input: Input::default(), battery: NO_BATTERY })); true }
            Pad::State { .. } => match self.pads[n].as_mut() { Some(e) => { e.1 = p; true } None => false },
            Pad::Gone { .. } => self.pads[n].take().is_some(),
        }
    }
    /// For a program gaining focus: each controller's arrival and its state now.
    pub fn arrivals(&self) -> impl Iterator<Item = Pad> + '_ {
        self.pads.iter().flatten().flat_map(|(c, s)| [*c, *s])
    }
    /// For a program losing focus: each controller, all let go.
    pub fn releases(&self) -> impl Iterator<Item = Pad> + '_ {
        self.pads.iter().flatten().map(|(_, s)| match *s {
            Pad::State { pad, battery, .. } => Pad::State { pad, input: Input::default(), battery },
            other => other,
        })
    }
}

/// What a program asks of a controller: motors (`low` the heavy left one, `high` the
/// light right one, 0..=65535, as SDL's rumble) and the light bar colour. Each is
/// changed only when given; SexUSB remembers the rest. SDL stops a timed rumble
/// itself by sending zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output { pub pad: u8, pub rumble: Option<(u16, u16)>, pub rgb: Option<[u8; 3]> }

impl Output {
    /// Turn the motors off (Shell sends it to every controller when focus leaves a program).
    pub const fn stop(pad: u8) -> Output { Output { pad, rumble: Some((0, 0)), rgb: None } }
    /// The two message words.
    pub fn wire(&self) -> [u64; 2] {
        let (low, high) = self.rumble.unwrap_or((0, 0));
        let rgb = self.rgb.unwrap_or([0; 3]);
        [low as u64 | (high as u64) << 16 | (rgb[0] as u64) << 32 | (rgb[1] as u64) << 40 | (rgb[2] as u64) << 48
            | (self.rumble.is_some() as u64) << 56 | (self.rgb.is_some() as u64) << 57,
         (self.pad & 0xF) as u64]
    }
    pub fn decode(a0: u64, a1: u64) -> Option<Output> {
        if a1 >= MAX_PADS as u64 || a0 >> 58 != 0 || a0 >> 56 == 0 { return None; }
        Some(Output {
            pad: a1 as u8,
            rumble: (a0 >> 56 & 1 == 1).then_some((a0 as u16, (a0 >> 16) as u16)),
            rgb: (a0 >> 57 & 1 == 1).then_some([(a0 >> 32) as u8, (a0 >> 40) as u8, (a0 >> 48) as u8]),
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn output_words_round_trip() {
        use super::Output;
        for o in [Output { pad: 3, rumble: Some((0xFFFF, 0x1234)), rgb: None },
                  Output { pad: 7, rumble: None, rgb: Some([1, 2, 3]) },
                  Output { pad: 0, rumble: Some((0, 0)), rgb: Some([255, 0, 128]) }] {
            let [a, b] = o.wire();
            assert_eq!(Output::decode(a, b), Some(o));
        }
        assert_eq!(Output::decode(1 << 56, 8), None);
        assert_eq!(Output::decode(0, 0), None);
    }

    use super::*;
    #[test]
    fn round_trips() {
        let input = Input { buttons: BUTTONS, left_x: -32768, left_y: 32767, right_x: -1, right_y: 0, left_trigger: 32767, right_trigger: 0 };
        for p in [
            Pad::Connected { pad: 7, kind: 3, vendor: 0x054C, product: 0x0CE6, bluetooth: true },
            Pad::Connected { pad: 0, kind: 2, vendor: 0x045E, product: 0x0B12, bluetooth: false },
            Pad::State { pad: 3, input, battery: 75 | CHARGING },
            Pad::State { pad: 0, input: Input::default(), battery: NO_BATTERY },
            Pad::Gone { pad: 5 },
        ] {
            let [a, b, c] = p.wire();
            assert_eq!(Pad::decode(a, b, c), Some(p));
        }
    }
    #[test]
    fn rejects_bad_words() {
        let [a, b, c] = Pad::State { pad: 1, input: Input::default(), battery: 50 }.wire();
        assert_eq!(Pad::decode(a, b, c & !0xFF | 7), None);       // pointer class
        assert_eq!(Pad::decode(a, b, c | 1 << 40), None);          // high bits
        assert_eq!(Pad::decode(a, b, c | 0xF << 8), None);         // pad 15
        assert_eq!(Pad::decode(a, b | 1 << 21, c), None);          // unknown button
        assert_eq!(Pad::decode(a, b | 0x8000 << 32, c), None);     // negative trigger
        assert_eq!(Pad::decode(a, b, c & !(0xFF << 16) | 101 << 16), None); // 101 %
        assert_eq!(Pad::decode(a, b, c & !(0xF << 12) | 9 << 12), None);    // unknown op
        assert_eq!(Pad::decode(1, 0, Pad::Gone { pad: 0 }.wire()[2]), None);
    }

    #[test]
    fn outbox_keeps_order_and_newest_state() {
        let st = |pad, x| Pad::State { pad, input: Input { left_x: x, ..Input::default() }, battery: NO_BATTERY };
        let c = |pad| Pad::Connected { pad, kind: 5, vendor: 1, product: 2, bluetooth: false };
        let mut o = Outbox::new();
        assert!(!o.pending());
        assert!(o.push(c(0)));
        assert!(o.push(st(0, 1)));
        assert!(o.push(st(0, 2)));
        assert!(o.push(st(1, 3)));
        let mut out = vec![];
        while let Some(p) = o.front() { out.push(p); o.pop(); }
        assert_eq!(out, vec![c(0), st(0, 2), st(1, 3)]);
        // A departure drops the state queued before it.
        o.push(st(2, 9));
        o.push(Pad::Gone { pad: 2 });
        assert_eq!(o.front(), Some(Pad::Gone { pad: 2 }));
        o.pop();
        assert_eq!(o.front(), None);
        for n in 0..16 { assert!(o.push(Pad::Gone { pad: (n % 8) as u8 })); }
        assert!(!o.push(Pad::Gone { pad: 0 }));
        assert!(o.push(st(0, 0)));
        o.clear();
        assert!(!o.pending());
    }

    #[test]
    fn table_replays_and_releases() {
        let mut t = Table::new();
        let c = Pad::Connected { pad: 1, kind: 3, vendor: 1, product: 2, bluetooth: true };
        let held = Pad::State { pad: 1, input: Input { buttons: 1, ..Input::default() }, battery: 40 };
        assert!(!t.note(held));
        assert!(t.note(c));
        assert!(t.note(held));
        assert_eq!(t.arrivals().collect::<Vec<_>>(), vec![c, held]);
        assert_eq!(t.releases().collect::<Vec<_>>(), vec![Pad::State { pad: 1, input: Input::default(), battery: 40 }]);
        assert!(t.note(Pad::Gone { pad: 1 }));
        assert!(!t.any());
    }
}
