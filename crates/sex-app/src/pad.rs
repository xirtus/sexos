// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Game controllers (`sex_pdx::app_pad`): while this program's window has focus,
//! Shell tells it which controllers are connected and each change of their input.
//! Window event calls (`next`, `poll`, `receive`) take those words and keep them
//! here, so programs that do not play games never see them:
//!
//! - [`take`] gives the arrivals, states and departures in order (64 at most wait;
//!   past that the oldest state goes first, never an arrival or departure);
//! - [`get`] gives a controller's newest state at once, for a game that reads its
//!   controllers once a frame.
//!
//! When the window loses focus every controller reads as let go.
use sex_pdx::app_pad::{Input, Pad, MAX_PADS};

/// What a connected controller is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info { pub kind: u8, pub vendor: u16, pub product: u16, pub bluetooth: bool }

const QUEUE: usize = 64;
struct State {
    queue: [Option<Pad>; QUEUE],
    head: usize,
    len: usize,
    pads: [Option<(Info, Input, u8)>; MAX_PADS as usize],
}
static mut STATE: State = State { queue: [None; QUEUE], head: 0, len: 0, pads: [None; MAX_PADS as usize] };

fn state() -> &'static mut State { unsafe { &mut *core::ptr::addr_of_mut!(STATE) } }

/// Keep `p`, which Shell sent.
pub(crate) fn receive(p: Pad) {
    let s = state();
    let n = p.pad() as usize;
    match p {
        Pad::Connected { kind, vendor, product, bluetooth, .. } => s.pads[n] = Some((Info { kind, vendor, product, bluetooth }, Input::default(), sex_pdx::app_pad::NO_BATTERY)),
        Pad::State { input, battery, .. } => match s.pads[n].as_mut() { Some(e) => { e.1 = input; e.2 = battery; } None => return },
        Pad::Gone { .. } => s.pads[n] = None,
    }
    if s.len == QUEUE {
        // Full: drop the oldest state to make room.
        let Some(at) = (0..QUEUE).map(|i| (s.head + i) % QUEUE).find(|&i| matches!(s.queue[i], Some(Pad::State { .. }))) else { return };
        let mut i = at;
        while i != (s.head + s.len - 1) % QUEUE { let next = (i + 1) % QUEUE; s.queue[i] = s.queue[next]; i = next; }
        s.len -= 1;
    }
    s.queue[(s.head + s.len) % QUEUE] = Some(p);
    s.len += 1;
}

/// The oldest controller event not yet taken.
pub fn take() -> Option<Pad> {
    let s = state();
    if s.len == 0 { return None; }
    let p = s.queue[s.head].take();
    s.head = (s.head + 1) % QUEUE;
    s.len -= 1;
    p
}

/// Controller `pad` now: what it is, its input, and its battery (`app_pad::NO_BATTERY`
/// or percentage | `app_pad::CHARGING`).
pub fn get(pad: u8) -> Option<(Info, Input, u8)> { state().pads.get(pad as usize).copied().flatten() }

/// Rumble or light a controller (`app_pad::Output`). The Shell passes it on only while
/// this program's window has focus. False when it could not be sent.
pub fn output(o: sex_pdx::app_pad::Output) -> bool {
    let [a, b] = o.wire();
    for _ in 0..64 {
        match sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, sex_pdx::app_pad::OP_PAD_OUT, a, b, 0) {
            Ok(_) => return true,
            Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
            Err(_) => return false,
        }
    }
    false
}
