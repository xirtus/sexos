// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! RFCOMM (Bluetooth RFCOMM 1.2 over a TS 07.10 subset) on L2CAP PSM 0x0003: one
//! multiplexer session per L2CAP channel, its control channel (DLCI 0) and data
//! channels (DLCs) with credit-based flow control. HFP's AT commands ride on it.
//!
//! What is here: SABM/UA/DM/DISC/UIH frames with their FCS, the multiplexer commands
//! RFCOMM needs (PN with credit-based flow control, MSC, RPN, RLS, Test, FCon/FCoff;
//! anything else gets NSC), opening a DLC to a peer's server channel (we start the
//! session) and accepting one to ours (the peer does), credits both ways, frames cut
//! to the negotiated size, and closing.
//!
//! Everything from the peer is checked: frame lengths against the payload, the FCS,
//! DLCIs, MCC lengths; bad frames are dropped. The data we queue for a peer that
//! gives no credits is bounded (`MAX_QUEUED` frames, then the oldest goes).

use alloc::collections::VecDeque;
use alloc::vec::Vec;

pub const PSM: u16 = 0x0003;

/// Frame types (control field without the P/F bit).
pub mod ty {
    pub const SABM: u8 = 0x2F;
    pub const UA: u8 = 0x63;
    pub const DM: u8 = 0x0F;
    pub const DISC: u8 = 0x43;
    pub const UIH: u8 = 0xEF;
}
const PF: u8 = 0x10;

/// Multiplexer control commands (type field >> 2).
pub mod mcc {
    pub const PN: u8 = 0x20;
    pub const MSC: u8 = 0x38;
    pub const RPN: u8 = 0x24;
    pub const RLS: u8 = 0x14;
    pub const TEST: u8 = 0x08;
    pub const FCON: u8 = 0x28;
    pub const FCOFF: u8 = 0x18;
    pub const NSC: u8 = 0x04;
}

/// The frame size we offer (N1) when the L2CAP channel takes it.
pub const FRAME: u16 = 667;
/// Credits we give a peer at a time.
pub const CREDITS: u8 = 7;
/// Frames held for a peer that has given us no credits.
pub const MAX_QUEUED: usize = 32;
/// V.24 signals we send in MSC: RTC, RTR, DV, EA.
const V24: u8 = 0x8D;

static CRC: [u8; 256] = crc_table();
const fn crc_table() -> [u8; 256] {
    // CRC-8, x^8 + x^2 + x + 1, reflected (0xE0), as TS 07.10 annex B.
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u8;
        let mut k = 0;
        while k < 8 { c = if c & 1 != 0 { (c >> 1) ^ 0xE0 } else { c >> 1 }; k += 1; }
        t[i] = c;
        i += 1;
    }
    t
}
/// The FCS over `bytes` (address and control, plus length for frames other than UIH).
pub fn fcs(bytes: &[u8]) -> u8 { 0xFF - bytes.iter().fold(0xFFu8, |c, b| CRC[(c ^ b) as usize]) }
fn fcs_ok(bytes: &[u8], f: u8) -> bool { bytes.iter().chain(core::iter::once(&f)).fold(0xFFu8, |c, b| CRC[(c ^ b) as usize]) == 0xCF }

/// One frame: address (EA, C/R, DLCI), control, length, [credits], info, FCS.
pub fn frame(dlci: u8, cr: bool, control: u8, credits: Option<u8>, info: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(info.len() + 6);
    f.push((dlci << 2) | ((cr as u8) << 1) | 1);
    f.push(control | if credits.is_some() { PF } else { 0 });
    let n = info.len();
    if n <= 127 { f.push((n as u8) << 1 | 1); } else { f.push(((n & 0x7F) as u8) << 1); f.push((n >> 7) as u8); }
    if let Some(c) = credits { f.push(c); }
    f.extend_from_slice(info);
    let covered = if control & !PF == ty::UIH { 2 } else { if n <= 127 { 3 } else { 4 } };
    let x = fcs(&f[..covered]);
    f.push(x);
    f
}

/// A frame from the peer, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame<'a> { pub dlci: u8, pub cr: bool, pub kind: u8, pub pf: bool, pub credits: Option<u8>, pub info: &'a [u8] }

/// Parse one frame (an L2CAP payload). `credit_based`: whether a UIH with P/F set on
/// this DLCI carries a credit byte (it does once credit-based flow control is on).
pub fn parse<'a>(p: &'a [u8], credit_based: &dyn Fn(u8) -> bool) -> Option<Frame<'a>> {
    if p.len() < 4 || p[0] & 1 == 0 { return None; }
    let dlci = p[0] >> 2;
    let cr = p[0] & 2 != 0;
    let kind = p[1] & !PF;
    let pf = p[1] & PF != 0;
    let (len, at) = if p[2] & 1 == 1 { ((p[2] >> 1) as usize, 3) } else { (((p[2] >> 1) as usize) | (*p.get(3)? as usize) << 7, 4) };
    let credits = (kind == ty::UIH && pf && dlci != 0 && credit_based(dlci)).then(|| p.get(at).copied()).flatten();
    let start = at + credits.is_some() as usize;
    if p.len() != start + len + 1 { return None; }
    let covered = if kind == ty::UIH { 2 } else { at };
    if !fcs_ok(&p[..covered], p[p.len() - 1]) { return None; }
    if !matches!(kind, ty::SABM | ty::UA | ty::DM | ty::DISC | ty::UIH) { return None; }
    Some(Frame { dlci, cr, kind, pf, credits, info: &p[start..start + len] })
}

/// One multiplexer command or response: type byte, EA-coded length, values.
pub fn mcc_message(kind: u8, command: bool, values: &[u8]) -> Vec<u8> {
    let mut m = alloc::vec![(kind << 2) | ((command as u8) << 1) | 1];
    let n = values.len();
    if n <= 127 { m.push((n as u8) << 1 | 1); } else { m.push(((n & 0x7F) as u8) << 1); m.push((n >> 7) as u8); }
    m.extend_from_slice(values);
    m
}

/// PN values: dlci, convergence layer (0xF0 asks for credit-based flow control, 0xE0
/// accepts it), priority, T1, N1, N2, k (initial credits).
pub fn pn_values(dlci: u8, cl: u8, frame: u16, credits: u8) -> [u8; 8] {
    let f = frame.to_le_bytes();
    [dlci & 0x3F, cl, 0, 0, f[0], f[1], 0, credits & 0x07]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State { Negotiating, Connecting, Open, Closing }

#[derive(Debug)]
struct Dlc {
    dlci: u8,
    state: State,
    /// Credit-based flow control is on for this DLC.
    cfc: bool,
    /// Frames the peer lets us send / frames we let the peer send.
    tx_credits: u16,
    rx_credits: u16,
    frame: u16,
    queue: VecDeque<Vec<u8>>,
}

/// What the session asks of its user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Send this on the L2CAP channel.
    Send(Vec<u8>),
    /// The DLC to (or from) this server channel is open: data may flow.
    Open { channel: u8 },
    /// Data the peer sent on a DLC.
    Data { channel: u8, data: Vec<u8> },
    /// The DLC was refused or closed.
    Closed { channel: u8 },
    /// The multiplexer went down (the L2CAP channel may be closed).
    SessionClosed,
}

/// One RFCOMM multiplexer session on one L2CAP channel.
#[derive(Debug)]
pub struct Session {
    /// We started the session (sent SABM on DLCI 0).
    pub initiator: bool,
    mux_open: bool,
    /// Largest L2CAP payload the peer takes.
    mtu: u16,
    dlcs: Vec<Dlc>,
    /// Server channels to open once the multiplexer is up.
    wanted: Vec<u8>,
}

impl Session {
    /// A session we start (`initiator`) or the peer starts, on an L2CAP channel whose
    /// peer MTU is `mtu`.
    pub fn new(initiator: bool, mtu: u16) -> Session {
        Session { initiator, mux_open: false, mtu, dlcs: Vec::new(), wanted: Vec::new() }
    }
    pub fn is_open(&self) -> bool { self.mux_open }
    /// Whether the DLC to this server channel is open.
    pub fn channel_open(&self, channel: u8) -> bool { self.dlcs.iter().any(|d| d.dlci >> 1 == channel && d.state == State::Open) }

    fn our_frame(&self) -> u16 { FRAME.min(self.mtu.saturating_sub(6)).max(23) }
    /// C/R of commands we send (and of our UIH frames).
    fn cmd_cr(&self) -> bool { self.initiator }
    fn rsp_cr(&self) -> bool { !self.initiator }
    /// The DLCI of a server channel: the direction bit is 0 for a channel on the
    /// session's responder (opened by the initiator), 1 for one on the initiator.
    fn dlci_for(&self, channel: u8, on_peer: bool) -> u8 {
        let on_responder = if self.initiator { on_peer } else { !on_peer };
        (channel & 0x1F) << 1 | (!on_responder) as u8
    }

    fn send_cmd(&self, dlci: u8, kind: u8, out: &mut Vec<Event>) { out.push(Event::Send(frame(dlci, self.cmd_cr(), kind | PF, None, &[]))); }
    fn send_rsp(&self, dlci: u8, kind: u8, out: &mut Vec<Event>) { out.push(Event::Send(frame(dlci, self.rsp_cr(), kind | PF, None, &[]))); }
    fn send_mcc(&self, kind: u8, command: bool, values: &[u8], out: &mut Vec<Event>) {
        out.push(Event::Send(frame(0, self.cmd_cr(), ty::UIH, None, &mcc_message(kind, command, values))));
    }

    /// We start the session: SABM on the control channel.
    pub fn start(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        self.initiator = true;
        self.send_cmd(0, ty::SABM, &mut out);
        out
    }

    /// Open a DLC to the peer's server `channel` (1..=30): PN first, then SABM.
    pub fn open(&mut self, channel: u8) -> Vec<Event> {
        let mut out = Vec::new();
        if !(1..=30).contains(&channel) { out.push(Event::Closed { channel }); return out; }
        if !self.mux_open { if !self.wanted.contains(&channel) { self.wanted.push(channel); } return out; }
        let dlci = self.dlci_for(channel, true);
        if self.dlcs.iter().any(|d| d.dlci == dlci) { return out; }
        let frame = self.our_frame();
        self.dlcs.push(Dlc { dlci, state: State::Negotiating, cfc: false, tx_credits: 0, rx_credits: 0, frame, queue: VecDeque::new() });
        self.send_mcc(mcc::PN, true, &pn_values(dlci, 0xF0, frame, CREDITS), &mut out);
        out
    }

    /// Close the DLC to `channel` (DISC; Closed comes with the peer's UA).
    pub fn close(&mut self, channel: u8) -> Vec<Event> {
        let mut out = Vec::new();
        if let Some(d) = self.dlcs.iter_mut().find(|d| d.dlci >> 1 == channel) {
            d.state = State::Closing;
            let dlci = d.dlci;
            self.send_cmd(dlci, ty::DISC, &mut out);
        }
        out
    }

    /// Send `data` on the DLC to `channel`, cut to its frame size; held while the peer
    /// gives no credits.
    pub fn send(&mut self, channel: u8, data: &[u8]) -> Vec<Event> {
        let mut out = Vec::new();
        let Some(at) = self.dlcs.iter().position(|d| d.dlci >> 1 == channel && d.state == State::Open) else { return out };
        let size = self.dlcs[at].frame.max(1) as usize;
        for chunk in data.chunks(size) {
            let q = &mut self.dlcs[at].queue;
            if q.len() == MAX_QUEUED { q.pop_front(); }
            q.push_back(chunk.to_vec());
        }
        self.flush(at, &mut out);
        out
    }

    fn flush(&mut self, at: usize, out: &mut Vec<Event>) {
        let cr = self.cmd_cr();
        let d = &mut self.dlcs[at];
        while d.state == State::Open && !d.queue.is_empty() && (!d.cfc || d.tx_credits > 0) {
            let info = d.queue.pop_front().unwrap_or_default();
            let give = Self::top_up(d);
            if d.cfc { d.tx_credits -= 1; }
            out.push(Event::Send(frame(d.dlci, cr, ty::UIH, give, &info)));
        }
    }

    /// Credits to hand back with the next frame (when the peer is running low).
    fn top_up(d: &mut Dlc) -> Option<u8> {
        if !d.cfc || d.rx_credits > (CREDITS as u16) / 2 { return None; }
        let give = (CREDITS as u16 * 2).saturating_sub(d.rx_credits).min(255) as u8;
        d.rx_credits += give as u16;
        Some(give)
    }

    /// One L2CAP payload from the peer. `allow(channel)` decides the peer's SABM on a
    /// server channel of ours.
    pub fn on_payload(&mut self, p: &[u8], allow: &dyn Fn(u8) -> bool) -> Vec<Event> {
        let mut out = Vec::new();
        let cfc: Vec<u8> = self.dlcs.iter().filter(|d| d.cfc).map(|d| d.dlci).collect();
        let Some(f) = parse(p, &|dlci| cfc.contains(&dlci)) else { return out };
        match (f.dlci, f.kind) {
            (0, ty::SABM) => {
                // The peer starts the session: we are the responder.
                if self.mux_open && self.initiator { self.send_rsp(0, ty::DM, &mut out); return out; }
                self.initiator = false;
                self.mux_open = true;
                self.send_rsp(0, ty::UA, &mut out);
            }
            (0, ty::UA) if self.initiator && !self.mux_open => {
                self.mux_open = true;
                for c in core::mem::take(&mut self.wanted) { out.extend(self.open(c)); }
            }
            (0, ty::DM) | (0, ty::DISC) => {
                if f.kind == ty::DISC { self.send_rsp(0, ty::UA, &mut out); }
                for d in self.dlcs.drain(..) { out.push(Event::Closed { channel: d.dlci >> 1 }); }
                for c in self.wanted.drain(..) { out.push(Event::Closed { channel: c }); }
                self.mux_open = false;
                out.push(Event::SessionClosed);
            }
            (0, ty::UIH) => self.on_mcc(f.info, &mut out),
            (0, _) => {}
            (dlci, ty::SABM) => {
                let channel = dlci >> 1;
                // The peer opens a channel on our side: its direction bit must say so.
                let ours = dlci == self.dlci_for(channel, false);
                if !self.mux_open || !ours || !allow(channel) { self.send_rsp(dlci, ty::DM, &mut out); return out; }
                let frame = self.our_frame();
                let at = match self.dlcs.iter().position(|d| d.dlci == dlci) {
                    Some(at) => at,
                    None => { self.dlcs.push(Dlc { dlci, state: State::Connecting, cfc: false, tx_credits: 0, rx_credits: 0, frame, queue: VecDeque::new() }); self.dlcs.len() - 1 }
                };
                self.dlcs[at].state = State::Open;
                self.send_rsp(dlci, ty::UA, &mut out);
                self.send_mcc(mcc::MSC, true, &[(dlci << 2) | 3, V24], &mut out);
                out.push(Event::Open { channel });
                self.flush(at, &mut out);
            }
            (dlci, ty::UA) => {
                let Some(at) = self.dlcs.iter().position(|d| d.dlci == dlci) else { return out };
                match self.dlcs[at].state {
                    State::Connecting => {
                        self.dlcs[at].state = State::Open;
                        self.send_mcc(mcc::MSC, true, &[(dlci << 2) | 3, V24], &mut out);
                        out.push(Event::Open { channel: dlci >> 1 });
                        self.flush(at, &mut out);
                    }
                    State::Closing => { self.dlcs.remove(at); out.push(Event::Closed { channel: dlci >> 1 }); }
                    _ => {}
                }
            }
            (dlci, ty::DM) | (dlci, ty::DISC) => {
                if f.kind == ty::DISC { self.send_rsp(dlci, ty::UA, &mut out); }
                if let Some(at) = self.dlcs.iter().position(|d| d.dlci == dlci) {
                    self.dlcs.remove(at);
                    out.push(Event::Closed { channel: dlci >> 1 });
                }
            }
            (dlci, ty::UIH) => {
                let Some(at) = self.dlcs.iter().position(|d| d.dlci == dlci && d.state == State::Open) else { return out };
                let cr = self.cmd_cr();
                let d = &mut self.dlcs[at];
                if let Some(c) = f.credits { d.tx_credits = d.tx_credits.saturating_add(c as u16).min(1024); }
                if !f.info.is_empty() {
                    if d.cfc {
                        // A peer sending past its credits is ignored for those frames.
                        if d.rx_credits == 0 { return out; }
                        d.rx_credits -= 1;
                    }
                    out.push(Event::Data { channel: dlci >> 1, data: f.info.to_vec() });
                }
                // Running low on what we gave: send credits on their own if nothing is queued.
                if d.queue.is_empty() {
                    if let Some(give) = Self::top_up(d) {
                        out.push(Event::Send(frame(d.dlci, cr, ty::UIH, Some(give), &[])));
                    }
                }
                self.flush(at, &mut out);
            }
            _ => {}
        }
        out
    }

    fn on_mcc(&mut self, info: &[u8], out: &mut Vec<Event>) {
        if info.len() < 2 { return; }
        let kind = info[0] >> 2;
        let command = info[0] & 2 != 0;
        let (len, at) = if info[1] & 1 == 1 { ((info[1] >> 1) as usize, 2) } else {
            let Some(&b) = info.get(2) else { return };
            (((info[1] >> 1) as usize) | (b as usize) << 7, 3)
        };
        let Some(v) = info.get(at..at + len) else { return };
        if info.len() != at + len { return; }
        match kind {
            mcc::PN if v.len() == 8 => {
                let dlci = v[0] & 0x3F;
                if dlci == 0 { return; }
                let n1 = u16::from_le_bytes([v[4], v[5]]);
                if command {
                    // The peer is about to open a channel of ours: agree on the frame size
                    // and credit-based flow control.
                    let frame = n1.clamp(23, self.our_frame());
                    let cfc = v[1] >> 4 == 0xF;
                    let at = match self.dlcs.iter().position(|d| d.dlci == dlci) {
                        Some(at) => at,
                        None => { self.dlcs.push(Dlc { dlci, state: State::Connecting, cfc, tx_credits: 0, rx_credits: 0, frame, queue: VecDeque::new() }); self.dlcs.len() - 1 }
                    };
                    let d = &mut self.dlcs[at];
                    if d.state != State::Open {
                        d.cfc = cfc;
                        d.frame = frame;
                        d.tx_credits = if cfc { (v[7] & 7) as u16 } else { 0 };
                        d.rx_credits = if cfc { CREDITS as u16 } else { 0 };
                    }
                    let values = pn_values(dlci, if cfc { 0xE0 } else { 0 }, frame, CREDITS);
                    self.send_mcc(mcc::PN, false, &values, out);
                } else if let Some(at) = self.dlcs.iter().position(|d| d.dlci == dlci && d.state == State::Negotiating) {
                    let d = &mut self.dlcs[at];
                    d.cfc = v[1] >> 4 == 0xE;
                    d.frame = n1.clamp(23, d.frame.max(23));
                    d.tx_credits = if d.cfc { (v[7] & 7) as u16 } else { 0 };
                    d.rx_credits = if d.cfc { CREDITS as u16 } else { 0 };
                    d.state = State::Connecting;
                    self.send_cmd(dlci, ty::SABM, out);
                }
            }
            mcc::MSC if v.len() >= 2 => if command { self.send_mcc(mcc::MSC, false, v, out); },
            mcc::RPN | mcc::RLS | mcc::TEST | mcc::FCON | mcc::FCOFF => if command { self.send_mcc(kind, false, v, out); },
            mcc::NSC => {}
            _ if command => self.send_mcc(mcc::NSC, false, &[info[0]], out),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fcs_matches_ts_07_10() {
        // SABM and UA on DLCI 0 from the initiator: the textbook frames.
        assert_eq!(frame(0, true, ty::SABM | PF, None, &[]), [0x03, 0x3F, 0x01, 0x1C]);
        assert_eq!(frame(0, true, ty::UA | PF, None, &[]), [0x03, 0x73, 0x01, 0xD7]);
        let f = frame(5, true, ty::UIH, None, b"AT\r");
        assert!(parse(&f, &|_| false).is_some());
        let mut bad = f.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(parse(&bad, &|_| false).is_none());
    }
}
