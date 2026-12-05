// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The host's two-way channel with the running firmware: host commands out
//! on CH12 with one running sequence number, events back on RXQ, and the
//! acks matched against the commands (`c2h::Acks`). `start::Start` owns it
//! during the start; what follows (`vif::AddInterface`, later stages)
//! borrows it.

use crate::boot::FwChannel;
use crate::c2h::{self, Acks};
use crate::h2c;
use crate::pcie::{Dma, FwCmdRing, Layout, TxError};
use crate::rx::{PktType, RxDesc, RxQueue};
use crate::Mmio;

/// How long a full firmware-command ring is given to drain before a send
/// fails. Our own bound: Linux fails a command at once when CH12 is full.
pub const H2C_RING_WAIT_US: u32 = 100_000;
/// How soon to try again while the ring is full.
pub const RING_POLL_US: u32 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkError {
    /// The command could not be queued (too long).
    Ring(TxError),
    /// The chip stopped taking host commands (CH12 stayed full).
    Stalled,
}

/// One thing received on RXQ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rx<'a> {
    /// An 802.11 frame, as received (header first; `sex-wifi` parses it).
    Frame(&'a RxDesc, &'a [u8]),
    /// The status report of a PPDU (PHY status; not parsed here).
    PpduStatus(&'a RxDesc, &'a [u8]),
    /// A firmware event. Acks have already been matched (`Link::acks`).
    C2h(c2h::Event<'a>),
    /// A packet type Linux drops too ("unhandled pkt_type").
    Unhandled(&'a RxDesc),
}

pub struct Link {
    pub ring: FwCmdRing,
    pub layout: Layout,
    pub base: u64,
    /// The next host command's sequence number (`rtwdev->fw.h2c_seq`).
    pub seq: u8,
    pub acks: Acks,
    pub rxq: RxQueue,
    /// Host commands sent through this link.
    pub sent: u32,
    deadline: Option<u64>,
}

impl Link {
    /// Over the firmware-command channel a finished boot leaves. The
    /// sequence number starts at 0, as Linux restarts it after the firmware
    /// download.
    pub fn new(ch: FwChannel) -> Self {
        let rxq = RxQueue::new(&ch.layout);
        Self { ring: ch.ring, layout: ch.layout, base: ch.base, seq: 0, acks: Acks::new(), rxq, sent: 0, deadline: None }
    }

    /// Queues one host command (`packet` starts with its 8-byte header,
    /// built with `self.seq`). `Ok(false)`: the ring is full, come back in
    /// `RING_POLL_US`.
    pub fn send(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, now_us: u64, packet: &[u8]) -> Result<bool, LinkError> {
        match self.ring.send(m, dma, &self.layout, self.base, packet, false) {
            Ok(()) => {
                if let Some(head) = packet.first_chunk::<{ h2c::HEADER_BYTES }>() {
                    self.acks.sent(&h2c::Header::decode(head).0);
                }
                self.seq = self.seq.wrapping_add(1);
                self.sent += 1;
                self.deadline = None;
                Ok(true)
            }
            Err(TxError::Full) => match self.deadline {
                None => { self.deadline = Some(now_us + H2C_RING_WAIT_US as u64); Ok(false) }
                Some(t) if now_us < t => Ok(false),
                Some(_) => Err(LinkError::Stalled),
            },
            Err(e) => Err(LinkError::Ring(e)),
        }
    }

    /// Reads up to `budget` RX buffers: acks are matched, and `on` gets
    /// everything received (frames, PPDU status, events). `buf` must be the
    /// same buffer on every call (`rx::RxQueue::poll`). Returns the buffers
    /// read.
    ///
    /// Linux ignores every C2H until `rtw89_core_start` has set its RUNNING
    /// flag; this reads them from the first one, which only adds counts.
    pub fn poll_rx(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, buf: &mut [u8], budget: u16,
        mut on: impl FnMut(Rx<'_>)) -> u16
    {
        let acks = &mut self.acks;
        self.rxq.poll(m, dma, &self.layout, buf, budget, |desc, bytes| match desc.pkt_type() {
            PktType::Wifi => on(Rx::Frame(desc, bytes)),
            PktType::PpduStatus => on(Rx::PpduStatus(desc, bytes)),
            PktType::C2h => {
                let ev = c2h::parse(bytes);
                acks.on_event(&ev);
                on(Rx::C2h(ev));
            }
            _ => on(Rx::Unhandled(desc)),
        })
    }
}
