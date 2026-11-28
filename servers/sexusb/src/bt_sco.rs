// SPDX-License-Identifier: GPL-3.0-only
//! Bluetooth audio links on the controller's isochronous interface (see `sco.rs`).
//!
//! Cufflinks asks for an alternate setting through the region (`bt_hci::Shared::
//! set_sco_wanted`) once an audio link is up, and 0 once it is down. SexUSB then
//! configures that setting's two isochronous endpoints (one Configure Endpoint that
//! drops the old pair and adds the new), selects it with SET_INTERFACE, keeps
//! `IN_TDS` one-packet transfers queued on IN, and reports the setting it chose
//! (`set_sco_alt`). Packets come in as `bt_hci::SCO` in the receive ring.
//! Cufflinks's SCO packets are cut into the endpoint's packet size and go out as
//! transfers of one packet each; when too many wait, new ones are dropped (audio
//! catches up, nothing blocks).

use sex_pdx::serial_record as log;
use sex_pdx::bt_hci::{self, Shared};
use super::{Usb, Failure, Ring, xhci, trb, page, isoch, sco, CC_SHORT_PACKET, CC_SUCCESS};

const TRBS: u32 = 33;
/// Positions in a ring (the link TRB is the 33rd).
const POSITIONS: u32 = TRBS - 1;
const IN_TDS: u32 = 16;
const OUT_TDS: u32 = 24;
/// Bytes per buffer slot (any alternate setting's packet fits).
const SLOT: u64 = 64;
const CC_RING_UNDERRUN: u32 = 14;
const CC_RING_OVERRUN: u32 = 15;
const CC_MISSED_SERVICE: u32 = 23;

/// The isochronous side of the controller.
#[derive(Clone, Copy)]
pub(super) struct Sco {
    pub(super) iface: sco::Iface,
    alt: u8,
    in_dci: u32,
    out_dci: u32,
    in_ep: isoch::Endpoint,
    out_ep: isoch::Endpoint,
    in_ring: Ring,
    out_ring: Ring,
    in_flight: u32,
    out_in_flight: u32,
    rx: sco::Reassembly,
    packets_in: u32,
    packets_out: u32,
    dropped: u32,
    errors: u32,
}

impl Sco {
    pub(super) fn new(iface: sco::Iface) -> Sco {
        Sco { iface, alt: 0, in_dci: 0, out_dci: 0, in_ep: isoch::Endpoint::default(), out_ep: isoch::Endpoint::default(),
            in_ring: Ring::empty(), out_ring: Ring::empty(), in_flight: 0, out_in_flight: 0, rx: sco::Reassembly::default(),
            packets_in: 0, packets_out: 0, dropped: 0, errors: 0 }
    }
}

impl Usb {
    fn sco_mem(&mut self) -> Result<((u64, u64), (u64, u64), (u64, u64)), Failure> {
        if self.bt_sco_mem.0 .0 == 0 {
            let p = &mut self.x.pool;
            self.bt_sco_mem = (page(p, 1)?, page(p, 1)?, page(p, (2 * POSITIONS as u64 * SLOT).div_ceil(4096))?);
        }
        Ok(self.bt_sco_mem)
    }

    /// Follow what Cufflinks wants. True if the setting changed.
    pub(super) fn sco_follow(&mut self, shared: &Shared) -> bool {
        let Some(b) = self.bt.as_ref() else { return false };
        let Some(s) = b.sco else { return false };
        let want = shared.sco_wanted();
        if want == s.alt { return false; }
        let (dev, speed) = (b.dev, b.speed);
        let target = if want == 0 { None } else { s.iface.alt(want) };
        if want == 0 {
            let (i, o, d, e) = self.sco_counts().unwrap_or_default();
            log!("[sexusb.bt.sco] closing alt={} packets_in={} packets_out={} dropped={} errors={}", s.alt, i, o, d, e);
        }
        if want != 0 && target.is_none() {
            log!("[sexusb.bt.sco] alt={} available=0", want);
            shared.set_sco_alt(0);
            if let Some(b) = self.bt.as_mut() { if let Some(s) = b.sco.as_mut() { s.alt = want; } }
            return true;
        }
        match self.sco_switch(dev, speed, target) {
            Ok(alt) => {
                shared.set_sco_alt(alt);
                log!("[sexusb.bt.sco] alt={} iface={} in_mps={} out_mps={} ok=1", alt, s.iface.iface,
                    target.map_or(0, |a| a.in_mps), target.map_or(0, |a| a.out_mps));
            }
            Err(e) => {
                shared.set_sco_alt(0);
                log!("[sexusb.bt.sco] alt={} ok=0 reason={:?}", want, e);
            }
        }
        // Asked once: a failure is not retried until Cufflinks asks for another setting.
        if let Some(b) = self.bt.as_mut() { if let Some(s) = b.sco.as_mut() { s.alt = want; } }
        true
    }

    /// Drop the endpoints in use and add `target`'s, then select it; the setting in use.
    fn sco_switch(&mut self, i: usize, speed: u32, target: Option<sco::Alt>) -> Result<u8, Failure> {
        let mem = self.sco_mem()?;
        let slot = self.dev[i].slot;
        self.select(self.dev[i].ctl);
        let Some(b) = self.bt.as_ref() else { return Err(Failure::Code(0)) };
        let Some(mut s) = b.sco else { return Err(Failure::Code(0)) };
        let others = b.intr_dci.max(b.in_dci).max(b.out_dci);
        let drop = if s.in_dci != 0 { (1 << s.in_dci) | (1 << s.out_dci) } else { 0 };
        self.input_context(i, 0, 0);
        let mut add = 0u32;
        let mut last = others.max(s.in_dci).max(s.out_dci);
        if let Some(a) = target {
            s.in_dci = (a.input & 0xf) as u32 * 2 + 1;
            s.out_dci = (a.output & 0xf) as u32 * 2;
            s.in_ep = isoch::Endpoint::new(speed, a.in_mps, a.interval, None);
            s.out_ep = isoch::Endpoint::new(speed, a.out_mps, a.interval, None);
            s.in_ring.init(mem.0 .0, mem.0 .1, TRBS);
            s.out_ring.init(mem.1 .0, mem.1 .1, TRBS);
            for (dci, kind, ep, deq) in [(s.in_dci, isoch::EP_ISOCH_IN, s.in_ep, s.in_ring.dequeue_pointer()), (s.out_dci, isoch::EP_ISOCH_OUT, s.out_ep, s.out_ring.dequeue_pointer())] {
                let esit = ep.esit_payload();
                // Isochronous: no error count (CErr 0); average TRB length one packet.
                self.endpoint_context(i, dci, kind, ep.mps, ep.interval, deq, esit, esit);
                let e = self.ctx(self.dev[i].mem.unwrap().in_ctx.1, 1 + dci as u64);
                unsafe { core::ptr::write_volatile(e.add(1), core::ptr::read_volatile(e.add(1)) & !(3 << 1)); }
                add |= 1 << dci;
                last = last.max(dci);
            }
        }
        let m = self.dev[i].mem.unwrap();
        unsafe {
            core::ptr::write_volatile(m.in_ctx.1 as *mut u32, drop);
            core::ptr::write_volatile((m.in_ctx.1 + 4) as *mut u32, add | 1);
        }
        self.slot_context(i, last);
        self.x.command_ok(m.in_ctx.0 as u32, (m.in_ctx.0 >> 32) as u32, 0, (trb::CONFIGURE_ENDPOINT << 10) | (slot << 24))?;
        let alt = target.map_or(0, |a| a.alt);
        self.set(i, 0x01, 0x0B, alt as u16, s.iface.iface as u16)?;
        s.rx.reset();
        s.in_flight = 0;
        s.out_in_flight = 0;
        if target.is_none() { s.in_dci = 0; s.out_dci = 0; }
        if let Some(b) = self.bt.as_mut() { b.sco = Some(s); }
        if target.is_some() {
            for _ in 0..IN_TDS { self.sco_arm(); }
            self.x.doorbell(slot, s.in_dci);
        }
        Ok(alt)
    }

    /// Queue one IN transfer of one packet.
    fn sco_arm(&mut self) {
        let buf = self.bt_sco_mem.2;
        let Some(s) = self.bt.as_mut().and_then(|b| b.sco.as_mut()) else { return };
        if s.in_dci == 0 || s.in_flight >= POSITIONS - 1 { return; }
        let at = buf.0 + (s.in_ring.idx % POSITIONS) as u64 * SLOT;
        let len = (s.in_ep.mps as u32).min(SLOT as u32);
        let t = isoch::trb(at, len, &s.in_ep, None, true, 0);
        s.in_ring.push(t[0], t[1], t[2], t[3]);
        s.in_flight += 1;
    }

    /// One SCO packet (without its type byte) from Cufflinks, cut into packets.
    pub(super) fn sco_send(&mut self, packet: &[u8]) {
        let buf = self.bt_sco_mem.2;
        let Some(b) = self.bt.as_mut() else { return };
        let dev = b.dev;
        let Some(s) = b.sco.as_mut() else { return };
        let mps = s.out_ep.mps as usize;
        if s.out_dci == 0 || mps == 0 { return; }
        if s.out_in_flight as usize + sco::pieces(packet.len(), mps as u16) > OUT_TDS as usize { s.dropped += 1; return; }
        for piece in packet.chunks(mps) {
            let pos = s.out_ring.idx % POSITIONS;
            let off = (POSITIONS + pos) as u64 * SLOT;
            unsafe { core::ptr::copy_nonoverlapping(piece.as_ptr(), (buf.1 + off) as *mut u8, piece.len()); }
            let t = isoch::trb(buf.0 + off, piece.len() as u32, &s.out_ep, None, true, 0);
            s.out_ring.push(t[0], t[1], t[2], t[3]);
            s.out_in_flight += 1;
        }
        s.packets_out = s.packets_out.wrapping_add(1);
        let dci = s.out_dci;
        let slot = self.dev[dev].slot;
        self.select(self.dev[dev].ctl);
        self.x.doorbell(slot, dci);
    }

    /// A transfer event on the isochronous endpoints. False: not theirs.
    pub(super) fn sco_event(&mut self, e: xhci::Event) -> bool {
        let buf = self.bt_sco_mem.2;
        let Some(b) = self.bt.as_mut() else { return false };
        let dev = b.dev;
        let Some(s) = b.sco.as_mut() else { return false };
        let (dci, code) = (e.endpoint(), e.code());
        if dci == 0 || (dci != s.in_dci && dci != s.out_dci) { return false; }
        let ok = code == CC_SUCCESS || code == CC_SHORT_PACKET;
        let quiet = matches!(code, CC_MISSED_SERVICE | CC_RING_UNDERRUN | CC_RING_OVERRUN);
        if !ok && !quiet {
            s.errors += 1;
            if s.errors <= 8 { log!("[sexusb.bt.sco.error] dci={} code={} errors={}", dci, code, s.errors); }
        }
        if dci == s.out_dci {
            if code != CC_RING_UNDERRUN { s.out_in_flight = s.out_in_flight.saturating_sub(1); }
            return true;
        }
        if code != CC_RING_OVERRUN { s.in_flight = s.in_flight.saturating_sub(1); }
        if ok {
            if let Some(pos) = s.in_ring.index_of(e.pointer()) {
                let len = (s.in_ep.mps as u32).min(SLOT as u32).saturating_sub(e.residual()) as usize;
                let at = buf.1 + (pos % POSITIONS) as u64 * SLOT;
                let data = unsafe { core::slice::from_raw_parts(at as *const u8, len) };
                if self.bt_region != 0 {
                    let shared = unsafe { Shared::at(self.bt_region as *mut u8) };
                    let mut n = 0u32;
                    s.rx.feed(data, |p| { shared.rx_push_typed(bt_hci::SCO, p); n += 1; });
                    if s.packets_in == 0 && n > 0 { log!("[sexusb.bt.sco.in] first=1 bytes={}", len); }
                    s.packets_in = s.packets_in.wrapping_add(n);
                }
            }
        }
        let in_dci = s.in_dci;
        while self.bt.as_ref().and_then(|b| b.sco).is_some_and(|s| s.in_dci != 0 && s.in_flight < IN_TDS) { self.sco_arm(); }
        let slot = self.dev[dev].slot;
        self.x.doorbell(slot, in_dci);
        true
    }

    /// Counters for the boot log.
    pub(super) fn sco_counts(&self) -> Option<(u32, u32, u32, u32)> {
        self.bt.as_ref().and_then(|b| b.sco).map(|s| (s.packets_in, s.packets_out, s.dropped, s.errors))
    }
}
