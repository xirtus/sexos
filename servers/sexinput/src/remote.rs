// SPDX-License-Identifier: GPL-3.0-only
//! Tether's hands (`sex_pdx::remote_input`): the Shell's `OP_REMOTE_INPUT` events
//! become the key snapshots and pointer words a USB keyboard and tablet would give.
//! They wait here in order and join the same outboxes and arrival order as the real
//! devices' input, so the Shell gets them as ordinary `OP_HID_EVENT`s.
//!
//! Only the Shell may send these: it checks the hands grant, the lock screen and
//! shows the panel indicator (`silk-shell/src/remote_input_glue.rs`).

use super::{InputArrival, KeyboardOutbox, PointerOutbox};
use sex_pdx::remote_input::{Event, Producer, Step, OP_REMOTE_INPUT};
use sex_pdx::{PdxMessage, EV_ABS, EV_BTN, EV_WHEEL};

const QUEUE: usize = 512;
/// The most steps one event makes (sixteen characters, two steps each).
const EVENT_STEPS: usize = 40;

static mut STEPS: [Step; QUEUE] = [Step::Wheel { steps: 0 }; QUEUE];
static mut HEAD: usize = 0;
static mut LEN: usize = 0;
/// The keyboard and buttons after every queued step.
static mut PLAN: Producer = Producer::new();
/// The keys Input has already turned into edges (what the Shell was told).
static mut KEYS: u64 = 0;
static mut MODS: u8 = 0;
static mut EVENTS: u32 = 0;
/// Typed keys go no faster than one keyboard report per this many ticks (ms), about
/// 40 characters a second: a burst of edges filled programs' inboxes and Assuit
/// dropped most of a typed line on the x17 (v330).
const KEY_GAP_TICKS: u64 = 12;
static mut NEXT_KEY_AT: u64 = 0;

pub fn pending() -> bool { unsafe { LEN != 0 } }

/// The Shell's event. True when the message was one.
pub fn receive(req: &PdxMessage) -> bool {
    if req.type_id != OP_REMOTE_INPUT { return false; }
    if req.caller_pd != sex_pdx::shell_ready::SHELL_PD_ID {
        sex_pdx::serial_record!("[sexinput.remote.reject] caller={} task={} reason=sender", req.caller_pd, req.caller_task);
        return true;
    }
    let Some(ev) = Event::decode([req.arg0, req.arg1, req.arg2]) else {
        sex_pdx::serial_record!("[sexinput.remote.reject] reason=bad_event a0={:#x}", req.arg0);
        return true;
    };
    unsafe {
        let mut plan = *core::ptr::addr_of!(PLAN);
        let mut buf = [Step::Wheel { steps: 0 }; EVENT_STEPS];
        let mut n = 0;
        plan.plan(ev, |s| { if n < EVENT_STEPS { buf[n] = s; n += 1; } });
        if n > QUEUE - LEN {
            sex_pdx::serial_record!("[sexinput.remote.reject] kind={} steps={} queued={} reason=full", ev.name(), n, { LEN });
            return true;
        }
        PLAN = plan;
        let steps = &mut *core::ptr::addr_of_mut!(STEPS);
        for s in &buf[..n] { steps[(HEAD + LEN) % QUEUE] = *s; LEN += 1; }
        EVENTS = EVENTS.wrapping_add(1);
        // Text and keys are not logged by content, as the real keyboard's are not.
        sex_pdx::serial_record!("[sexinput.remote.event] n={} kind={} steps={} queued={}", { EVENTS }, ev.name(), n, { LEN });
    }
    true
}

/// Moves queued steps into the outboxes while they have room, oldest first.
pub fn drain(keys: &mut KeyboardOutbox, pointer: &mut PointerOutbox, arrival: &mut InputArrival) {
    unsafe {
        let steps = &*core::ptr::addr_of!(STEPS);
        while LEN > 0 {
            let now = sex_pdx::get_ticks();
            let ok = match steps[HEAD] {
                Step::Keys { .. } if now < NEXT_KEY_AT => false,
                Step::Keys { usages, mods } => {
                    let ok = keys.available() >= 20
                        && arrival.usb(keys, usages, mods, &mut *core::ptr::addr_of_mut!(KEYS), &mut *core::ptr::addr_of_mut!(MODS));
                    if ok { NEXT_KEY_AT = now + KEY_GAP_TICKS; }
                    ok
                }
                Step::Abs { x, y } => arrival.pointer(pointer, &[(x as u64, y as u64, EV_ABS)]),
                Step::Button { button, down } => arrival.pointer(pointer, &[(button as u64, down as u64, EV_BTN)]),
                Step::Wheel { steps } => match sex_pdx::app_scroll::Scroll::new(steps) {
                    Some(s) => arrival.pointer(pointer, &[(s.wire(), 0, EV_WHEEL)]),
                    None => true,
                },
            };
            if !ok { break; }
            HEAD = (HEAD + 1) % QUEUE;
            LEN -= 1;
        }
    }
}
