// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The headset's microphone: HFP Audio Gateway on RFCOMM, and the SCO/eSCO audio link.
//!
//! Once a headset's A2DP stream is ready we look for its Hands-Free record with SDP,
//! open L2CAP PSM 3, start an RFCOMM session and open the headset's Hands-Free channel.
//! A headset may instead open our channel (`sdp::AG_CHANNEL`), which our SDP record
//! names. Its AT commands then go to `hfp::Ag`, and the Service Level Connection comes
//! up as [`Note::VoiceReady`].
//!
//! [`Host::start_voice`] opens the microphone as a "call": the `call` indicator goes
//! to 1, the codec is agreed (CVSD for now, as 16-bit linear PCM at 8 kHz), and we set
//! up the synchronous link. We try eSCO (HFP's S3 settings) first and fall back once
//! to SCO with HV3 (D1). The headset may also set the link up itself, which we accept
//! only on a link whose Service Level Connection is up.
//! [`Note::VoiceOpen`] says the link is up; SexUSB then has to pick the alternate
//! setting of the controller's isochronous interface. Microphone samples come in SCO
//! packets and wait in a bounded buffer ([`Host::mic`]). [`Host::speak`] sends audio
//! to the headset's speaker in 48-byte SCO packets, the framing of USB alternate setting 2.
//!
//! Only on an encrypted link to a bonded device, as for AVDTP and AVRCP.

use super::*;
use crate::hfp::{self, Ag};
use crate::rfcomm::{self, Session};

pub mod code {
    pub const SETUP_SYNCHRONOUS_CONNECTION: u16 = 0x0428;
    pub const ACCEPT_SYNCHRONOUS_CONNECTION: u16 = 0x0429;
    pub const REJECT_SYNCHRONOUS_CONNECTION: u16 = 0x042A;
    pub const EV_SYNCHRONOUS_CONNECTION_COMPLETE: u8 = 0x2C;
}

/// HCI packet type of synchronous data.
pub const SCO: u8 = 0x03;
/// Voice Setting: CVSD on the air, 16-bit two's complement linear PCM to the host.
pub const VOICE_SETTING_CVSD: u16 = 0x0060;
/// Microphone samples kept for the reader: one second at 8 kHz.
pub const MIC_BUFFER: usize = 8000;
/// Speaker data per SCO packet (24 samples, 3 ms), as USB alternate setting 2 frames it.
pub const SCO_PAYLOAD: usize = 48;
/// SCO packets queued for the controller at most (60 ms).
pub const SCO_QUEUE: usize = 20;
/// Reason for ending the audio link: remote user terminated... from our side, 0x13.
const USER_ENDED: u8 = 0x13;

/// eSCO, HFP S3: EV3 or 2-EV3, 10 ms latency, retransmit for power. Then SCO, D1: HV3.
const SETTINGS: [(u16, u16, u8); 2] = [(0x0388, 0x000A, 0x01), (0x03C4, 0xFFFF, 0xFF)];

/// One link's Hands-Free state.
pub(super) struct Voice {
    /// Our SDP search for the Hands-Free record (our cid).
    sdp: Option<(u16, sdp::Client)>,
    /// The L2CAP channel RFCOMM runs on (our cid).
    l2cap: Option<u16>,
    mux: Session,
    /// The headset's server channel we open, from SDP.
    hf_channel: Option<u8>,
    /// The RFCOMM L2CAP channel we opened ourselves (our cid): its opener starts the
    /// RFCOMM session, whichever side paged the ACL link.
    outgoing: Option<u16>,
    /// The DLC the AT commands use (the first that opened).
    dlc: Option<u8>,
    ag: Ag,
    /// The desktop wants the microphone.
    wanted: bool,
    /// The synchronous link's handle, once up.
    sco: Option<u16>,
    /// Setup Synchronous Connection sent: which of `SETTINGS`.
    attempt: Option<usize>,
    mic: VecDeque<i16>,
}

impl Voice {
    fn new(initiator: bool) -> Voice {
        Voice { sdp: None, l2cap: None, mux: Session::new(initiator, l2cap::DEFAULT_MTU), hf_channel: None, outgoing: None, dlc: None,
            ag: Ag::new(false), wanted: false, sco: None, attempt: None, mic: VecDeque::new() }
    }
}

/// The SDP records we serve: A2DP Source, AVRCP both ways, the HFP Audio Gateway.
pub(super) fn our_records() -> Vec<sdp::Record> {
    alloc::vec![sdp::a2dp_source_record(), sdp::avrcp_target_record(), sdp::avrcp_controller_record(), sdp::handsfree_ag_record(0)]
}

impl Host {
    /// Look for the headset's Hands-Free unit (after its A2DP stream is ready).
    pub(super) fn voice_search(&mut self, handle: u16) {
        let Some(c) = self.conn(handle) else { return };
        if c.le || c.voice.is_some() { return; }
        let p = c.chans.connect(sdp::PSM);
        let local = c.chans.chans.last().map(|ch| ch.local).unwrap_or(0);
        let mut v = Box::new(Voice::new(true));
        v.sdp = Some((local, sdp::Client::handsfree()));
        c.voice = Some(v);
        self.send_l2cap(handle, l2cap::CID_SIGNALING, &p);
    }

    /// Whether `local` is our Hands-Free SDP search.
    pub(super) fn voice_sdp(&self, handle: u16, local: u16) -> bool {
        self.conns.iter().find(|c| c.handle == handle)
            .and_then(|c| c.voice.as_ref()).and_then(|v| v.sdp.as_ref()).is_some_and(|(l, _)| *l == local)
    }

    pub(super) fn voice_sdp_open(&mut self, handle: u16, local: u16) {
        let Some(c) = self.conn(handle) else { return };
        let Some(remote) = c.chans.by_local(local).map(|ch| ch.remote) else { return };
        let req = c.voice.as_mut().and_then(|v| v.sdp.as_mut()).map(|(_, client)| client.start());
        if let Some(r) = req { self.send_l2cap(handle, remote, &r); }
    }

    pub(super) fn voice_sdp_closed(&mut self, handle: u16) {
        let Some(v) = self.conn(handle).and_then(|c| c.voice.as_mut()) else { return };
        if v.sdp.take().is_some() && v.l2cap.is_none() { self.voice_failed(handle, sdp::error::INVALID_SYNTAX); }
    }

    /// An answer to our Hands-Free search.
    pub(super) fn voice_sdp_pdu(&mut self, handle: u16, cid: u16, remote: u16, payload: &[u8]) {
        let Some(c) = self.conn(handle) else { return };
        let Some((_, client)) = c.voice.as_mut().and_then(|v| v.sdp.as_mut()) else { return };
        match client.on_pdu(payload) {
            sdp::Progress::Send(r) => self.send_l2cap(handle, remote, &r),
            sdp::Progress::Done(records) => {
                let found = sdp::handsfree(&records);
                if let Some(v) = c.voice.as_mut() { v.sdp = None; v.hf_channel = found.map(|h| h.channel); }
                self.close_chan(handle, cid);
                match found {
                    Some(_) => {
                        // A headset that already opened RFCOMM to us keeps that channel.
                        let Some(c) = self.conn(handle) else { return };
                        if c.chans.by_psm(rfcomm::PSM).is_some() { return; }
                        let p = c.chans.connect(rfcomm::PSM);
                        let local = c.chans.chans.last().map(|ch| ch.local);
                        if let Some(v) = c.voice.as_mut() { v.outgoing = local; }
                        self.send_l2cap(handle, l2cap::CID_SIGNALING, &p);
                    }
                    None => self.voice_failed(handle, sdp::error::INVALID_SYNTAX),
                }
            }
            sdp::Progress::Failed(code) => {
                if let Some(v) = c.voice.as_mut() { v.sdp = None; }
                self.close_chan(handle, cid);
                self.voice_failed(handle, code);
            }
        }
    }

    fn voice_failed(&mut self, handle: u16, code: u16) {
        // A headset without Hands-Free keeps its A2DP; only the microphone is missing.
        if let Some(c) = self.conn(handle) { if c.voice.as_ref().is_some_and(|v| v.l2cap.is_none()) { c.voice = None; } }
        self.notes.push_back(Note::VoiceFailed { handle, code });
    }

    /// The RFCOMM channel opened (ours, or the headset's to us).
    pub(super) fn voice_chan_open(&mut self, handle: u16, local: u16) {
        let Some(c) = self.conn(handle) else { return };
        let Some(mtu) = c.chans.by_local(local).map(|ch| ch.mtu) else { return };
        let v = c.voice.get_or_insert_with(|| Box::new(Voice::new(false)));
        if v.l2cap.is_some_and(|l| l != local) { return; }
        v.l2cap = Some(local);
        // Whoever opened the L2CAP channel starts the session.
        let ours = v.outgoing == Some(local) && v.hf_channel.is_some();
        v.mux = Session::new(ours, mtu);
        let mut out = Vec::new();
        if ours {
            out = v.mux.start();
            let ch = v.hf_channel.unwrap_or(0);
            out.extend(v.mux.open(ch));
        }
        self.rfcomm_out(handle, out);
    }

    pub(super) fn voice_chan_closed(&mut self, handle: u16, local: u16) {
        let Some(c) = self.conn(handle) else { return };
        if !c.voice.as_ref().is_some_and(|v| v.l2cap == Some(local)) { return; }
        let sco = c.voice.take().and_then(|v| v.sco);
        if let Some(s) = sco { self.disconnect_sco(s); }
        self.notes.push_back(Note::VoiceClosed { handle });
    }

    /// RFCOMM data from the headset.
    pub(super) fn voice_data(&mut self, handle: u16, cid: u16, payload: &[u8]) {
        let Some(v) = self.conn(handle).and_then(|c| c.voice.as_mut()).filter(|v| v.l2cap == Some(cid)) else { return };
        let out = v.mux.on_payload(payload, &|ch| ch == sdp::AG_CHANNEL);
        self.rfcomm_out(handle, out);
    }

    fn rfcomm_out(&mut self, handle: u16, out: Vec<rfcomm::Event>) {
        for e in out {
            let Some(c) = self.conn(handle) else { return };
            let Some(v) = c.voice.as_mut() else { return };
            match e {
                rfcomm::Event::Send(p) => {
                    let Some(remote) = v.l2cap.and_then(|l| c.chans.by_local(l)).map(|ch| ch.remote) else { continue };
                    self.send_l2cap(handle, remote, &p);
                }
                rfcomm::Event::Open { channel } => { if v.dlc.is_none() { v.dlc = Some(channel); } }
                rfcomm::Event::Data { channel, data } => {
                    if v.dlc != Some(channel) { continue; }
                    let events = v.ag.on_data(&data);
                    self.hfp_out(handle, events);
                }
                rfcomm::Event::Closed { channel } => {
                    if v.dlc == Some(channel) {
                        v.dlc = None;
                        v.ag = Ag::new(false);
                        let sco = v.sco.take();
                        if let Some(s) = sco { self.disconnect_sco(s); }
                        self.notes.push_back(Note::VoiceClosed { handle });
                    }
                }
                rfcomm::Event::SessionClosed => {
                    let l = v.l2cap;
                    if let Some(l) = l { self.close_chan(handle, l); }
                }
            }
        }
    }

    fn hfp_out(&mut self, handle: u16, events: Vec<hfp::Event>) {
        for e in events {
            let Some(c) = self.conn(handle) else { return };
            let addr = c.addr;
            let Some(v) = c.voice.as_mut() else { return };
            match e {
                hfp::Event::Send(bytes) => {
                    let Some(ch) = v.dlc else { continue };
                    let out = v.mux.send(ch, &bytes);
                    self.rfcomm_out(handle, out);
                }
                hfp::Event::Connected { .. } => {
                    let wanted = v.wanted;
                    self.notes.push_back(Note::VoiceReady { handle, addr });
                    if wanted { self.start_voice(handle); }
                }
                hfp::Event::SpeakerGain(g) => self.notes.push_back(Note::VoiceGain { handle, mic: false, gain: g }),
                hfp::Event::MicGain(g) => self.notes.push_back(Note::VoiceGain { handle, mic: true, gain: g }),
                hfp::Event::CodecReady(_) | hfp::Event::AudioWanted => {
                    // The headset asking for audio (AT+BCC) wants the link kept, too.
                    if matches!(e, hfp::Event::AudioWanted) { v.wanted = true; }
                    if v.sco.is_none() && v.attempt.is_none() { self.setup_sco(handle, 0); }
                }
                hfp::Event::Button(button) => self.notes.push_back(Note::VoiceButton { handle, button }),
            }
        }
    }

    fn setup_sco(&mut self, handle: u16, attempt: usize) {
        let Some(v) = self.conn(handle).and_then(|c| c.voice.as_mut()) else { return };
        v.attempt = Some(attempt);
        let (packets, latency, retransmit) = SETTINGS[attempt];
        let mut p = handle.to_le_bytes().to_vec();
        p.extend_from_slice(&8000u32.to_le_bytes());
        p.extend_from_slice(&8000u32.to_le_bytes());
        p.extend_from_slice(&latency.to_le_bytes());
        p.extend_from_slice(&VOICE_SETTING_CVSD.to_le_bytes());
        p.push(retransmit);
        p.extend_from_slice(&packets.to_le_bytes());
        self.send_command(hci::command(code::SETUP_SYNCHRONOUS_CONNECTION, &p));
    }

    fn disconnect_sco(&mut self, sco: u16) {
        let mut p = sco.to_le_bytes().to_vec();
        p.push(USER_ENDED);
        self.send_command(hci::command(super::code::DISCONNECT, &p));
    }

    /// The desktop starts listening to the headset's microphone. With the Service Level
    /// Connection not up yet, it opens as soon as it is.
    pub fn start_voice(&mut self, handle: u16) {
        if !self.secure(handle) { return; }
        let Some(v) = self.conn(handle).and_then(|c| c.voice.as_mut()) else { return };
        v.wanted = true;
        if !v.ag.connected() || v.sco.is_some() || v.attempt.is_some() { return; }
        let out = v.ag.start_call();
        self.hfp_out(handle, out);
    }

    /// The desktop stopped listening: the call ends and the audio link goes.
    pub fn stop_voice(&mut self, handle: u16) {
        let Some(v) = self.conn(handle).and_then(|c| c.voice.as_mut()) else { return };
        v.wanted = false;
        v.mic.clear();
        let sco = v.sco;
        let out = v.ag.end_call();
        self.hfp_out(handle, out);
        if let Some(s) = sco { self.disconnect_sco(s); }
    }

    /// Links whose Service Level Connection is up.
    pub fn voice_ready(&self, handle: u16) -> bool {
        self.conns.iter().find(|c| c.handle == handle).and_then(|c| c.voice.as_ref()).is_some_and(|v| v.ag.connected())
    }

    /// The synchronous link's handle, while it is up.
    pub fn voice_link(&self, handle: u16) -> Option<u16> {
        self.conns.iter().find(|c| c.handle == handle).and_then(|c| c.voice.as_ref()).and_then(|v| v.sco)
    }

    /// Microphone samples (8 kHz mono) received from the headset, oldest first.
    pub fn mic(&mut self, handle: u16, out: &mut [i16]) -> usize {
        let Some(v) = self.conn(handle).and_then(|c| c.voice.as_mut()) else { return 0 };
        let n = out.len().min(v.mic.len());
        for s in out.iter_mut().take(n) { *s = v.mic.pop_front().unwrap_or(0); }
        n
    }

    /// Audio for the headset's speaker (8 kHz mono), in whole SCO packets: the samples
    /// taken (a multiple of 24; the rest waits for the next call).
    pub fn speak(&mut self, handle: u16, pcm: &[i16]) -> usize {
        let Some(sco) = self.voice_link(handle) else { return 0 };
        if !self.secure(handle) { return 0; }
        let per = SCO_PAYLOAD / 2;
        let mut taken = 0;
        for chunk in pcm.chunks_exact(per) {
            if self.sco_out.len() >= SCO_QUEUE { break; }
            let mut p = Vec::with_capacity(4 + SCO_PAYLOAD);
            p.push(SCO);
            p.extend_from_slice(&(sco & 0xFFF).to_le_bytes());
            p.push(SCO_PAYLOAD as u8);
            for s in chunk { p.extend_from_slice(&s.to_le_bytes()); }
            self.sco_out.push_back(p);
            taken += per;
        }
        taken
    }

    /// The controller refused Setup Synchronous Connection outright (Command Status):
    /// no Synchronous Connection Complete follows, so fall back or give up here.
    pub(super) fn sco_setup_refused(&mut self, status: u8) {
        let Some(c) = self.conns.iter_mut().find(|c| c.voice.as_ref().is_some_and(|v| v.attempt.is_some())) else { return };
        let handle = c.handle;
        let Some(a) = c.voice.as_mut().and_then(|v| v.attempt.take()) else { return };
        if a + 1 < SETTINGS.len() { self.setup_sco(handle, a + 1); }
        else { self.notes.push_back(Note::VoiceFailed { handle, code: status as u16 }); }
    }

    /// A synchronous data packet (with its type byte) from the controller.
    pub(super) fn on_sco(&mut self, p: &[u8]) {
        if p.len() < 4 || p.len() != 4 + p[3] as usize { return; }
        let h = u16::from_le_bytes([p[1], p[2]]);
        let (sco, status) = (h & 0xFFF, (h >> 12) & 3);
        let Some(v) = self.conns.iter_mut().filter_map(|c| c.voice.as_mut()).find(|v| v.sco == Some(sco)) else { return };
        if !v.wanted { return; }
        let data = &p[4..];
        for b in data.chunks_exact(2) {
            // Status 2: the controller received nothing for this packet.
            let s = if status == 2 { 0 } else { i16::from_le_bytes([b[0], b[1]]) };
            if v.mic.len() >= MIC_BUFFER { v.mic.pop_front(); }
            v.mic.push_back(s);
        }
    }

    /// Synchronous Connection Complete.
    pub(super) fn sco_complete(&mut self, params: &[u8]) {
        if params.len() < 17 { return; }
        let (status, sco) = (params[0], u16::from_le_bytes([params[1], params[2]]) & 0xFFF);
        let addr = Addr(params[3..9].try_into().unwrap());
        let air = params[16];
        let Some(c) = self.conns.iter_mut().find(|c| c.addr == addr && !c.le) else { return };
        let handle = c.handle;
        let Some(v) = c.voice.as_mut() else {
            // Nothing asked for it: hang it up.
            if status == 0 { self.disconnect_sco(sco); }
            return;
        };
        let attempt = v.attempt.take();
        if status != 0 {
            match attempt {
                Some(a) if a + 1 < SETTINGS.len() => self.setup_sco(handle, a + 1),
                _ => self.notes.push_back(Note::VoiceFailed { handle, code: status as u16 }),
            }
            return;
        }
        if !v.wanted { self.disconnect_sco(sco); return; }
        v.sco = Some(sco);
        v.mic.clear();
        self.notes.push_back(Note::VoiceOpen { handle, sco, air_mode: air });
    }

    /// A Disconnection Complete for a synchronous link: true when it was one.
    pub(super) fn sco_gone(&mut self, sco: u16) -> bool {
        let Some(c) = self.conns.iter_mut().find(|c| c.voice.as_ref().is_some_and(|v| v.sco == Some(sco))) else { return false };
        let handle = c.handle;
        if let Some(v) = c.voice.as_mut() { v.sco = None; v.mic.clear(); }
        self.sco_out.retain(|p| p.len() < 3 || u16::from_le_bytes([p[1], p[2]]) & 0xFFF != sco);
        self.notes.push_back(Note::VoiceClosed { handle });
        true
    }

    /// A headset asking for a synchronous link (link type 0 SCO, 2 eSCO): only on a
    /// bonded, encrypted link whose Service Level Connection is up. True when handled.
    pub(super) fn sco_request(&mut self, addr: Addr, link_type: u8) -> bool {
        if link_type != 0 && link_type != 2 { return false; }
        let handle = self.conns.iter().find(|c| c.addr == addr && !c.le).map(|c| c.handle);
        let ok = handle.is_some_and(|h| self.secure(h) && self.voice_ready(h));
        let mut p = addr.0.to_vec();
        if ok {
            p.extend_from_slice(&8000u32.to_le_bytes());
            p.extend_from_slice(&8000u32.to_le_bytes());
            p.extend_from_slice(&0xFFFFu16.to_le_bytes());
            p.extend_from_slice(&VOICE_SETTING_CVSD.to_le_bytes());
            p.push(0xFF);
            p.extend_from_slice(&0x03BFu16.to_le_bytes());
            if let Some(v) = handle.and_then(|h| self.conn(h)).and_then(|c| c.voice.as_mut()) { v.wanted = true; }
            self.send_command(hci::command(code::ACCEPT_SYNCHRONOUS_CONNECTION, &p));
        } else {
            p.push(0x0D); // limited resources
            self.send_command(hci::command(code::REJECT_SYNCHRONOUS_CONNECTION, &p));
        }
        true
    }
}
