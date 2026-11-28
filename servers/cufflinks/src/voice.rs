// SPDX-License-Identifier: GPL-3.0-only
//! The headset's microphone (Hands-Free): which link has its Service Level Connection
//! up, the audio link SexUSB has to carry, and the microphone samples.
//!
//! When an audio link comes up (`Note::VoiceOpen`) Cufflinks asks SexUSB for the
//! isochronous alternate setting that carries it (setting 2: one 16-bit CVSD channel),
//! and for setting 0 once it goes. Until Bell takes the samples, they are counted and
//! their peak is logged once a second.
//!
//! The receipt: the first time a headset's Service Level Connection comes up in a run,
//! its microphone opens for `RECEIPT` ms and the level is logged, so a boot log shows
//! the whole path (HFP, eSCO, the isochronous endpoints) works before Bell listens.

use alloc::vec::Vec;
use sex_bt::host::Host;
use sex_pdx::bt_hci::Shared;
use sex_pdx::serial_record as log;

/// USB alternate setting for one 16-bit voice channel.
const ALT_CVSD: u8 = 2;
/// Ticks (ms) between microphone level lines.
const REPORT: u64 = 1_000;
/// How long the receipt keeps the microphone open (ms).
const RECEIPT: u64 = 3_000;

pub struct Voice {
    /// Links whose Service Level Connection is up.
    ready: Vec<u16>,
    /// The link whose audio link is up, and its synchronous handle.
    open: Option<(u16, u16)>,
    samples: u64,
    peak: i32,
    since: u64,
    buf: [i16; 240],
    /// The receipt's link and when it ends; whether it ran this run.
    receipt: Option<(u16, u64)>,
    receipted: bool,
}

impl Voice {
    pub fn new() -> Voice { Voice { ready: Vec::new(), open: None, samples: 0, peak: 0, since: 0, buf: [0; 240], receipt: None, receipted: false } }

    /// A Service Level Connection is up. True: open the microphone now for the receipt.
    pub fn ready(&mut self, handle: u16, now: u64) -> bool {
        if !self.ready.contains(&handle) { self.ready.push(handle); }
        if self.receipted { return false; }
        self.receipted = true;
        self.receipt = Some((handle, now + RECEIPT));
        log!("[cufflinks.voice.receipt] handle={:#06x} ms={}", handle, RECEIPT);
        true
    }

    pub fn open(&mut self, ring: &Shared, handle: u16, sco: u16, now: u64) {
        self.open = Some((handle, sco));
        (self.samples, self.peak, self.since) = (0, 0, now);
        ring.set_sco_wanted(ALT_CVSD);
    }

    /// The audio link (or the whole link) went.
    pub fn closed(&mut self, ring: &Shared, handle: u16) {
        if self.open.is_some_and(|o| o.0 == handle) {
            self.open = None;
            ring.set_sco_wanted(0);
            log!("[cufflinks.voice.mic] handle={:#06x} samples={} closed=1", handle, self.samples);
        }
    }

    pub fn gone(&mut self, ring: &Shared, handle: u16) {
        self.closed(ring, handle);
        if self.receipt.is_some_and(|r| r.0 == handle) { self.receipt = None; }
        self.ready.retain(|h| *h != handle);
    }

    /// Take the microphone's samples. True if any came.
    pub fn pump(&mut self, ring: &Shared, h: &mut Host, now: u64) -> bool {
        if let Some((handle, _)) = self.receipt.filter(|r| now >= r.1) {
            self.receipt = None;
            log!("[cufflinks.voice.receipt] handle={:#06x} samples={} peak={} done=1", handle, self.samples, self.peak);
            h.stop_voice(handle);
        }
        let Some((handle, sco)) = self.open else { return false };
        let mut moved = false;
        loop {
            let n = h.mic(handle, &mut self.buf);
            if n == 0 { break; }
            moved = true;
            self.samples += n as u64;
            for s in &self.buf[..n] { self.peak = self.peak.max((*s as i32).abs()); }
        }
        if now.saturating_sub(self.since) >= REPORT {
            log!("[cufflinks.voice.mic] handle={:#06x} sco={:#06x} usb_alt={} samples={} peak={}", handle, sco, ring.sco_alt(), self.samples, self.peak);
            (self.peak, self.since) = (0, now);
        }
        moved
    }
}
