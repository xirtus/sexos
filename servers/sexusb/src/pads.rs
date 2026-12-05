// SPDX-License-Identifier: GPL-3.0-only
//! Game controllers on USB: Xbox One / Series (GIP), Xbox 360, DualSense, DualShock 4
//! and any HID gamepad. `sex-gamepad` decodes their reports into one standard state;
//! each change goes to Input as `sex_pdx::app_pad` words, and from there through
//! Shell to the focused program (SDL's joystick and game controller API reads it).
//!
//! Bluetooth controllers come decoded from Cufflinks (`bt_hci::HidInput::Pad*`) and
//! join the same numbers.
//!
//! Up to `app_pad::MAX_PADS` controllers at once. A controller keeps its number until
//! it is unplugged. Words wait in an outbox when Input is busy: arrivals and
//! departures in order, and only the newest state of each controller.

use sex_gamepad::{generic::Layout, identify::Protocol, sony, xbox::{self, Gip, GipPad}, Battery, State};
use sex_pdx::app_pad::{self, Input, Outbox, Pad};
use sex_pdx::serial_record as log;
use super::{trb, Role, Usb, IN_FLIGHT, REPORT};

/// One controller being driven.
#[derive(Clone, Copy)]
pub(super) struct PadDev {
    /// Device index + 1, or `BT | Cufflinks's device number` for a Bluetooth controller.
    dev: u8,
    /// Its interrupt IN endpoint, and its interrupt OUT endpoint (`NO_OUT`: none).
    k: u8,
    out: u8,
    proto: Protocol,
    layout: Layout,
    gip: GipPad,
    last: (State, u8),
    /// What its motors and light do now (programs change one at a time), and the
    /// DualSense's Bluetooth report counter.
    out_now: sex_gamepad::Out,
    seq: u8,
}
const NO_OUT: u8 = 0xFF;
/// `PadDev::dev` bit: a Bluetooth controller (USB device indexes stay below it).
const BT: u8 = 0x80;
/// OUT transfers queued and not yet finished, at most (the OUT ring has 31 positions).
const OUT_IN_FLIGHT: u32 = 16;

pub(super) struct Pads {
    pub(super) devs: [Option<PadDev>; app_pad::MAX_PADS as usize],
    outbox: Outbox,
}

impl Pads {
    pub(super) const fn new() -> Pads { Pads { devs: [None; app_pad::MAX_PADS as usize], outbox: Outbox::new() } }
}

/// A controller at rest: motors off, the light bar its default, its player number shown.
fn rest(n: u8) -> sex_gamepad::Out { sex_gamepad::Out { low: 0, high: 0, rgb: None, player: n % 4 + 1 } }

fn battery_byte(b: Option<Battery>) -> u8 {
    match b { Some(b) => b.percent.min(100) | if b.charging { app_pad::CHARGING } else { 0 }, None => app_pad::NO_BATTERY }
}

fn input(s: State) -> Input {
    Input { buttons: s.buttons & app_pad::BUTTONS, left_x: s.left_x, left_y: s.left_y, right_x: s.right_x, right_y: s.right_y,
        left_trigger: s.left_trigger.max(0), right_trigger: s.right_trigger.max(0) }
}

impl Usb {
    /// Interface `k` of device `i` is a controller: give it a number and announce it.
    /// For GIP and Xbox 360 controllers `out` is their interrupt OUT endpoint. False
    /// when every number is taken.
    pub(super) fn pad_bind(&mut self, i: usize, k: usize, out: Option<usize>, proto: Protocol, layout: Layout) -> bool {
        let Some(n) = self.pads.devs.iter().position(|d| d.is_none()) else {
            log!("[sexusb.pad.skip] slot={} reason=max_pads", self.dev[i].slot);
            return false;
        };
        let (vendor, product) = (self.dev[i].vendor, self.dev[i].product);
        self.pads.devs[n] = Some(PadDev { dev: i as u8 + 1, k: k as u8, out: out.map_or(NO_OUT, |o| o as u8), proto, layout,
            gip: GipPad::new(), last: (State::default(), app_pad::NO_BATTERY), out_now: rest(n as u8), seq: 0 });
        self.dev[i].intr[k].role = Role::Pad;
        if let Some(o) = out { self.dev[i].intr[o].role = Role::PadOut; }
        let kind = proto.kind() as u8;
        self.pads.outbox.push(Pad::Connected { pad: n as u8, kind, vendor, product, bluetooth: false });
        log!("[sexusb.pad.bind] pad={} slot={} vendor={:#06x} product={:#06x} kind={} out={}", n, self.dev[i].slot, vendor, product, kind, out.is_some() as u8);
        self.arm(i, k, IN_FLIGHT);
        match proto {
            Protocol::Gip => {
                let mut gip = GipPad::new();
                let (packets, count) = gip.start(product);
                if let Some(d) = self.pads.devs[n].as_mut() { d.gip = gip; }
                for (p, len) in &packets[..count] { self.pad_send(i, out, &p[..*len]); }
            }
            Protocol::X360 => self.pad_send(i, out, &xbox::x360_led(n as u8 % 4 + 1)),
            Protocol::DualSense => {
                // Fade out the blue start-up light and show the player number.
                let o = sex_gamepad::Out { low: 0, high: 0, rgb: None, player: n as u8 % 4 + 1 };
                let (r, len) = sony::dualsense_out(o, false, 0, true);
                self.pad_set_report(i, k, &r[..len]);
            }
            _ => {}
        }
        true
    }

    /// An output report on a HID controller, by SET_REPORT on endpoint 0 (works on
    /// every HID device, whether or not it has an OUT endpoint).
    fn pad_set_report(&mut self, i: usize, k: usize, bytes: &[u8]) {
        let Some(mem) = self.dev[i].mem else { return };
        let iface = self.dev[i].intr[k].iface as u16;
        let len = bytes.len().min(256);
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), mem.buf.1 as *mut u8, len); }
        let value = 0x0200 | bytes[0] as u16; // output report, its id
        if let Err(e) = self.get(i, 0x21, 0x09, value, iface, mem.buf.0, len as u16) {
            log!("[sexusb.pad.output.fail] slot={} reason={:?}", self.dev[i].slot, e);
        }
    }

    /// Bytes to a controller's interrupt OUT endpoint.
    fn pad_send(&mut self, i: usize, out: Option<usize>, bytes: &[u8]) {
        let Some(o) = out else { return };
        self.select(self.dev[i].ctl);
        let slot = self.dev[i].slot;
        let e = &mut self.dev[i].intr[o];
        if !e.active || e.role != Role::PadOut { return; }
        if e.outstanding >= OUT_IN_FLIGHT {
            log!("[sexusb.pad.out.drop] slot={} reason=busy", slot);
            return;
        }
        let len = bytes.len().min(REPORT as usize);
        let at = e.bufs + e.ring.idx as u64 * REPORT;
        let va = e.bufs_va + e.ring.idx as u64 * REPORT;
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), va as *mut u8, len); }
        e.ring.push(at as u32, (at >> 32) as u32, len as u32, (trb::NORMAL << 10) | trb::IOC);
        e.outstanding += 1;
        let dci = e.dci;
        self.x.doorbell(slot, dci);
    }

    /// An OUT transfer finished.
    pub(super) fn pad_out_done(&mut self, i: usize, k: usize) {
        let e = &mut self.dev[i].intr[k];
        e.outstanding = e.outstanding.saturating_sub(1);
    }

    /// A report from controller endpoint `k` of device `i`.
    pub(super) fn pad_report(&mut self, i: usize, k: usize, r: &[u8]) {
        let Some(n) = self.pads.devs.iter().position(|d| d.is_some_and(|d| d.dev == i as u8 + 1 && d.k == k as u8)) else { return };
        let mut d = self.pads.devs[n].unwrap();
        let out = (d.out != NO_OUT).then_some(d.out as usize);
        let decoded: Option<(State, Option<Battery>)> = match d.proto {
            Protocol::Gip => {
                let mut reply = None;
                let got = d.gip.input(r, &mut reply);
                self.pads.devs[n] = Some(d);
                if let Some((p, len)) = reply { self.pad_send(i, out, &p[..len]); }
                match got { Gip::Input(s) => Some((s, None)), Gip::Nothing => None }
            }
            Protocol::X360 => xbox::x360(r).map(|s| (s, None)),
            Protocol::DualSense => sony::dualsense(r, false),
            Protocol::DualShock4 => sony::dualshock4(r, false),
            Protocol::Hid => d.layout.decode(r).map(|s| (s, None)),
        };
        let Some((state, battery)) = decoded else { return };
        let battery = if battery.is_some() { battery_byte(battery) } else { d.last.1 };
        if (state, battery) == d.last { return; }
        if state.buttons != d.last.0.buttons {
            log!("[sexusb.pad.buttons] pad={} buttons={:#x}", n, state.buttons);
        }
        d.last = (state, battery);
        self.pads.devs[n] = Some(d);
        self.pads.outbox.push(Pad::State { pad: n as u8, input: input(state), battery });
    }

    /// Device `i` went away: so did its controllers.
    pub(super) fn pads_gone(&mut self, i: usize) {
        for n in 0..self.pads.devs.len() {
            if self.pads.devs[n].is_some_and(|d| d.dev == i as u8 + 1) {
                self.pads.devs[n] = None;
                self.pads.outbox.push(Pad::Gone { pad: n as u8 });
                log!("[sexusb.pad.gone] pad={}", n);
            }
        }
    }

    /// A Bluetooth controller arrived (Cufflinks's device `device`).
    pub(super) fn pad_bt_connected(&mut self, device: u8, kind: u8, vendor: u16, product: u16) {
        self.pads_bt_gone(device);
        let Some(n) = self.pads.devs.iter().position(|d| d.is_none()) else { log!("[sexusb.pad.skip] bt={} reason=max_pads", device); return };
        let proto = match kind { 3 => Protocol::DualSense, 4 => Protocol::DualShock4, 1 => Protocol::X360, 2 => Protocol::Gip, _ => Protocol::Hid };
        self.pads.devs[n] = Some(PadDev { dev: BT | (device & 0x7F), k: 0, out: NO_OUT, proto, layout: Layout::default(),
            gip: GipPad::new(), last: (State::default(), app_pad::NO_BATTERY), out_now: rest(n as u8), seq: 0 });
        self.pads.outbox.push(Pad::Connected { pad: n as u8, kind, vendor, product, bluetooth: true });
        log!("[sexusb.pad.bind] pad={} bt={} vendor={:#06x} product={:#06x} kind={}", n, device, vendor, product, kind);
    }

    /// A Bluetooth controller's input.
    pub(super) fn pad_bt_state(&mut self, device: u8, buttons: u32, sticks: [i16; 4], triggers: [u8; 2], battery: u8) {
        let Some(n) = self.pads.devs.iter().position(|d| d.is_some_and(|d| d.dev == BT | (device & 0x7F))) else { return };
        let mut d = self.pads.devs[n].unwrap();
        let state = State { buttons: buttons & app_pad::BUTTONS, left_x: sticks[0], left_y: sticks[1], right_x: sticks[2], right_y: sticks[3],
            left_trigger: sex_gamepad::trigger_u8(triggers[0]), right_trigger: sex_gamepad::trigger_u8(triggers[1]) };
        if (state, battery) == d.last { return; }
        if state.buttons != d.last.0.buttons { log!("[sexusb.pad.buttons] pad={} buttons={:#x}", n, state.buttons); }
        d.last = (state, battery);
        self.pads.devs[n] = Some(d);
        self.pads.outbox.push(Pad::State { pad: n as u8, input: input(state), battery });
    }

    /// Cufflinks's device `device` went away.
    pub(super) fn pads_bt_gone(&mut self, device: u8) {
        for n in 0..self.pads.devs.len() {
            if self.pads.devs[n].is_some_and(|d| d.dev == BT | (device & 0x7F)) {
                self.pads.devs[n] = None;
                self.pads.outbox.push(Pad::Gone { pad: n as u8 });
                log!("[sexusb.pad.gone] pad={} bt={}", n, device);
            }
        }
    }

    /// Shell's `app_pad::OP_PAD_OUT` for the focused program: rumble or light controller `pad`.
    pub fn pad_output(&mut self, o: app_pad::Output) {
        let n = o.pad as usize;
        let Some(mut d) = self.pads.devs.get(n).copied().flatten() else { return };
        if let Some((low, high)) = o.rumble { d.out_now.low = low; d.out_now.high = high; }
        if o.rgb.is_some() { d.out_now.rgb = o.rgb; }
        let out = d.out_now;
        if d.dev & BT != 0 {
            if self.bt_region != 0 {
                let shared = unsafe { sex_pdx::bt_hci::Shared::at(self.bt_region as *mut u8) };
                let ok = shared.pad_out_push(sex_pdx::bt_hci::PadOut { device: d.dev & !BT, low: (out.low >> 8) as u8, high: (out.high >> 8) as u8,
                    rgb: out.rgb.unwrap_or([0, 0, 64]), player: out.player });
                if !ok { log!("[sexusb.pad.out.drop] pad={} reason=bt_full", n); }
            }
            self.pads.devs[n] = Some(d);
            return;
        }
        let i = (d.dev - 1) as usize;
        let (k, ep_out) = (d.k as usize, (d.out != NO_OUT).then_some(d.out as usize));
        match d.proto {
            Protocol::Gip => { let (p, len) = d.gip.rumble(out); self.pads.devs[n] = Some(d); self.pad_send(i, ep_out, &p[..len]); }
            Protocol::X360 => { self.pads.devs[n] = Some(d); self.pad_send(i, ep_out, &xbox::x360_rumble(out)); }
            Protocol::DualSense => { self.pads.devs[n] = Some(d); let (r, len) = sony::dualsense_out(out, false, 0, false); self.pad_set_report(i, k, &r[..len]); }
            Protocol::DualShock4 => { self.pads.devs[n] = Some(d); let (r, len) = sony::dualshock4_out(out, false); self.pad_set_report(i, k, &r[..len]); }
            Protocol::Hid => self.pads.devs[n] = Some(d),
        }
    }

    /// Send what waits for Input. True if anything moved.
    pub fn pads_pump(&mut self) -> bool {
        let mut moved = false;
        while let Some(p) = self.pads.outbox.front() {
            let [a, b, c] = p.wire();
            match crate::send_report_to_sexinput(app_pad::OP_USB_PAD, a, b, c) {
                Ok(true) => { self.pads.outbox.pop(); moved = true; }
                _ => break,
            }
        }
        moved
    }
}
