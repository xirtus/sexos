// SPDX-License-Identifier: GPL-3.0-only
//! OpenSSH `ControlMaster` 0-RTT Session Multiplexer (`#![no_std]` + `alloc`).
//!
//! Multiplexes up to `N` logical RFC 4254 SSH channels (`Shell`, `Exec`,
//! `DirectTcpIp`, `SubsystemSftp`) over a single already-authenticated SSH
//! transport with:
//! - 0-RTT channel open (no extra KEX or userauth round-trips)
//! - Per-channel RFC 4254 flow-control windows (both send and receive)
//! - `keepalive@openssh.com` liveness probing and `ControlPersist` idle timeout
//! - Clean bidirectional EOF and `CHANNEL_CLOSE` teardown

use crate::wire::{Reader, Writer};
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

// RFC 4254 message numbers.
pub const SSH_MSG_GLOBAL_REQUEST: u8 = 80;
pub const SSH_MSG_REQUEST_SUCCESS: u8 = 81;
pub const SSH_MSG_REQUEST_FAILURE: u8 = 82;
pub const SSH_MSG_CHANNEL_OPEN: u8 = 90;
pub const SSH_MSG_CHANNEL_OPEN_CONFIRMATION: u8 = 91;
pub const SSH_MSG_CHANNEL_OPEN_FAILURE: u8 = 92;
pub const SSH_MSG_CHANNEL_WINDOW_ADJUST: u8 = 93;
pub const SSH_MSG_CHANNEL_DATA: u8 = 94;
pub const SSH_MSG_CHANNEL_EXTENDED_DATA: u8 = 95;
pub const SSH_MSG_CHANNEL_EOF: u8 = 96;
pub const SSH_MSG_CHANNEL_CLOSE: u8 = 97;
pub const SSH_MSG_CHANNEL_REQUEST: u8 = 98;
pub const SSH_MSG_CHANNEL_SUCCESS: u8 = 99;
pub const SSH_MSG_CHANNEL_FAILURE: u8 = 100;

/// Default per-channel receive window (2 MiB).
pub const DEFAULT_INITIAL_WINDOW: u32 = 2 << 20;
/// Default max data payload per RFC 4254 channel packet.
pub const DEFAULT_MAX_PACKET_SIZE: u32 = 32_768;

/// Configuration for a `ControlMux` master session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MuxConfig {
    /// Maximum number of concurrently active logical channels.
    pub max_channels: usize,
    /// Initial RFC 4254 receive window advertised for each channel.
    pub initial_window: u32,
    /// Maximum packet size advertised for each channel.
    pub max_packet_size: u32,
    /// Interval (seconds) between `keepalive@openssh.com` probes (0 disables).
    pub keepalive_interval_secs: u64,
    /// Number of unanswered keepalives before declaring the master transport dead.
    pub keepalive_max_missed: u32,
    /// Idle `ControlPersist` timeout (seconds) after the last channel closes.
    pub control_persist_secs: u64,
}

impl Default for MuxConfig {
    fn default() -> Self {
        Self {
            max_channels: 16,
            initial_window: DEFAULT_INITIAL_WINDOW,
            max_packet_size: DEFAULT_MAX_PACKET_SIZE,
            keepalive_interval_secs: 30,
            keepalive_max_missed: 3,
            control_persist_secs: 600,
        }
    }
}

/// Logical channel kind opened over a `ControlMaster` transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MuxChannelKind {
    /// Interactive PTY + shell session.
    Shell { term: String, cols: u32, rows: u32 },
    /// Single command execution (`exec` channel request).
    Exec { command: String },
    /// TCP port forwarding (`direct-tcpip` channel).
    DirectTcpIp {
        host: String,
        port: u32,
        origin_addr: String,
        origin_port: u32,
    },
    /// SFTP subsystem (`subsystem` = `"sftp"`).
    SubsystemSftp,
}

/// Lifecycle state of a multiplexed channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuxChannelState {
    Opening,
    Open,
    Closing,
    Closed,
}

/// Lifecycle state of the `ControlMaster` transport itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MasterState {
    Active,
    /// Closed cleanly because `ControlPersist` idle timeout elapsed with 0 channels.
    PersistExpired,
    /// Declared dead after `keepalive_max_missed` unanswered keepalives.
    KeepaliveDead,
    /// Explicitly shut down.
    Closed,
}

/// Errors produced by `ControlMux` operations or incoming packet decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuxError {
    /// Master transport is no longer active.
    MasterClosed,
    /// `max_channels` concurrent logical channels are already open.
    ChannelLimitReached,
    /// Referenced `local_id` does not correspond to an active channel.
    UnknownChannel(u32),
    /// Cannot send data on a channel that is closed or has already sent EOF.
    ChannelNotWritable,
    /// Remote peer sent more bytes than our advertised RFC 4254 `local_window`.
    WindowExceeded,
    /// Incoming RFC 4254 packet payload was truncated or structurally invalid.
    MalformedPacket,
}

/// Events emitted by `ControlMux` for the host/caller to consume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MuxEvent {
    /// Remote peer confirmed channel open (0-RTT channel is now live).
    ChannelOpen { local_id: u32, remote_id: u32 },
    /// Remote peer rejected channel open.
    ChannelOpenFailed {
        local_id: u32,
        reason_code: u32,
        description: String,
    },
    /// Application payload received on `local_id` (`extended_type = Some(1)` for stderr).
    Data {
        local_id: u32,
        data: Vec<u8>,
        extended_type: Option<u32>,
    },
    /// Remote peer reported process exit status.
    ExitStatus { local_id: u32, status: u32 },
    /// Remote peer sent `SSH_MSG_CHANNEL_EOF`.
    ChannelEof { local_id: u32 },
    /// Channel completed bidirectional `SSH_MSG_CHANNEL_CLOSE` teardown.
    ChannelClosed { local_id: u32 },
    /// `ControlPersist` idle timeout elapsed with zero active channels.
    PersistTimeout,
    /// Transport declared dead after too many missed keepalive responses.
    KeepaliveTimeout,
}

/// State of a single logical SSH channel inside `ControlMux`.
#[derive(Clone, Debug)]
pub struct MuxChannel {
    pub local_id: u32,
    pub remote_id: Option<u32>,
    pub kind: MuxChannelKind,
    pub state: MuxChannelState,
    pub local_window: u32,
    pub local_window_initial: u32,
    pub remote_window: u32,
    pub remote_max_packet: u32,
    pub eof_sent: bool,
    pub eof_pending: bool,
    pub eof_received: bool,
    pub close_sent: bool,
    pub close_received: bool,
    pub exit_status: Option<u32>,
    pending_send: VecDeque<u8>,
}

impl MuxChannel {
    fn new(local_id: u32, kind: MuxChannelKind, initial_window: u32) -> Self {
        Self {
            local_id,
            remote_id: None,
            kind,
            state: MuxChannelState::Opening,
            local_window: initial_window,
            local_window_initial: initial_window,
            remote_window: 0,
            remote_max_packet: 0,
            eof_sent: false,
            eof_pending: false,
            eof_received: false,
            close_sent: false,
            close_received: false,
            exit_status: None,
            pending_send: VecDeque::new(),
        }
    }

    /// Number of outbound bytes currently buffered awaiting remote window credit.
    pub fn pending_send_len(&self) -> usize {
        self.pending_send.len()
    }
}

/// OpenSSH `ControlMaster` 0-RTT Session Multiplexer.
pub struct ControlMux {
    config: MuxConfig,
    master_state: MasterState,
    channels: Vec<MuxChannel>,
    next_local_id: u32,
    outbound: VecDeque<Vec<u8>>,
    events: VecDeque<MuxEvent>,
    last_activity_secs: u64,
    last_keepalive_secs: u64,
    missed_keepalives: u32,
    idle_since_secs: Option<u64>,
    total_channels_opened: u64,
}

impl ControlMux {
    /// Creates a new `ControlMux` attached to an already-authenticated SSH transport.
    pub fn new(config: MuxConfig, now_secs: u64) -> Self {
        Self {
            config,
            master_state: MasterState::Active,
            channels: Vec::new(),
            next_local_id: 0,
            outbound: VecDeque::new(),
            events: VecDeque::new(),
            last_activity_secs: now_secs,
            last_keepalive_secs: now_secs,
            missed_keepalives: 0,
            idle_since_secs: Some(now_secs),
            total_channels_opened: 0,
        }
    }

    pub fn master_state(&self) -> MasterState {
        self.master_state
    }

    pub fn active_channel_count(&self) -> usize {
        self.channels.len()
    }

    pub fn total_channels_opened(&self) -> u64 {
        self.total_channels_opened
    }

    pub fn channel(&self, local_id: u32) -> Option<&MuxChannel> {
        self.channels.iter().find(|c| c.local_id == local_id)
    }

    /// Pops the next outbound RFC 4254 SSH packet payload to send on the live transport.
    pub fn next_outbound_packet(&mut self) -> Option<Vec<u8>> {
        self.outbound.pop_front()
    }

    /// Drains all queued outbound RFC 4254 packets.
    pub fn drain_outbound_packets(&mut self) -> Vec<Vec<u8>> {
        self.outbound.drain(..).collect()
    }

    /// Pops the next `MuxEvent`.
    pub fn next_event(&mut self) -> Option<MuxEvent> {
        self.events.pop_front()
    }

    /// Opens a new logical channel with 0-RTT (immediately emits `SSH_MSG_CHANNEL_OPEN`
    /// over the live authenticated transport without any KEX or auth handshake).
    pub fn open_channel(
        &mut self,
        kind: MuxChannelKind,
        now_secs: u64,
    ) -> Result<u32, MuxError> {
        if self.master_state != MasterState::Active {
            return Err(MuxError::MasterClosed);
        }
        if self.channels.len() >= self.config.max_channels {
            return Err(MuxError::ChannelLimitReached);
        }

        let local_id = self.next_local_id;
        self.next_local_id = self.next_local_id.wrapping_add(1);

        let mut w = Writer::new();
        w.byte(SSH_MSG_CHANNEL_OPEN);
        match &kind {
            MuxChannelKind::Shell { .. }
            | MuxChannelKind::Exec { .. }
            | MuxChannelKind::SubsystemSftp => {
                w.string(b"session")
                    .u32(local_id)
                    .u32(self.config.initial_window)
                    .u32(self.config.max_packet_size);
            }
            MuxChannelKind::DirectTcpIp {
                host,
                port,
                origin_addr,
                origin_port,
            } => {
                w.string(b"direct-tcpip")
                    .u32(local_id)
                    .u32(self.config.initial_window)
                    .u32(self.config.max_packet_size)
                    .string(host.as_bytes())
                    .u32(*port)
                    .string(origin_addr.as_bytes())
                    .u32(*origin_port);
            }
        }
        self.outbound.push_back(w.finish());

        self.channels
            .push(MuxChannel::new(local_id, kind, self.config.initial_window));
        self.total_channels_opened += 1;
        self.idle_since_secs = None;
        self.last_activity_secs = now_secs;

        Ok(local_id)
    }

    /// Enqueues outbound data for `local_id` and immediately flushes as much as the
    /// channel's RFC 4254 `remote_window` and `remote_max_packet` permit.
    pub fn send_data(
        &mut self,
        local_id: u32,
        data: &[u8],
        now_secs: u64,
    ) -> Result<(), MuxError> {
        if self.master_state != MasterState::Active {
            return Err(MuxError::MasterClosed);
        }
        let idx = self
            .channels
            .iter()
            .position(|c| c.local_id == local_id)
            .ok_or(MuxError::UnknownChannel(local_id))?;
        {
            let ch = &mut self.channels[idx];
            if matches!(ch.state, MuxChannelState::Closing | MuxChannelState::Closed)
                || ch.eof_sent
                || ch.eof_pending
            {
                return Err(MuxError::ChannelNotWritable);
            }
            ch.pending_send.extend(data.iter().copied());
        }
        self.last_activity_secs = now_secs;
        self.flush_channel(idx);
        Ok(())
    }

    /// Signals EOF on `local_id`. If outbound bytes are still buffered waiting for
    /// remote window credit, `SSH_MSG_CHANNEL_EOF` is emitted right after they drain.
    pub fn send_eof(&mut self, local_id: u32, now_secs: u64) -> Result<(), MuxError> {
        if self.master_state != MasterState::Active {
            return Err(MuxError::MasterClosed);
        }
        let idx = self
            .channels
            .iter()
            .position(|c| c.local_id == local_id)
            .ok_or(MuxError::UnknownChannel(local_id))?;
        self.channels[idx].eof_pending = true;
        self.last_activity_secs = now_secs;
        self.flush_channel(idx);
        Ok(())
    }

    /// Initiates clean RFC 4254 `SSH_MSG_CHANNEL_CLOSE` teardown for `local_id`.
    pub fn close_channel(&mut self, local_id: u32, now_secs: u64) -> Result<(), MuxError> {
        let idx = self
            .channels
            .iter()
            .position(|c| c.local_id == local_id)
            .ok_or(MuxError::UnknownChannel(local_id))?;
        let (remote_id, already_sent, already_recv) = {
            let ch = &mut self.channels[idx];
            let s = ch.close_sent;
            ch.close_sent = true;
            ch.state = if ch.close_received {
                MuxChannelState::Closed
            } else {
                MuxChannelState::Closing
            };
            (ch.remote_id, s, ch.close_received)
        };
        if !already_sent {
            if let Some(rid) = remote_id {
                let mut w = Writer::new();
                w.byte(SSH_MSG_CHANNEL_CLOSE).u32(rid);
                self.outbound.push_back(w.finish());
            }
        }
        self.last_activity_secs = now_secs;
        // A channel still waiting for its open confirmation has no remote id to
        // close yet: keep it (as Closing) so the confirmation can send the close.
        if already_recv {
            self.channels.remove(idx);
            self.events.push_back(MuxEvent::ChannelClosed { local_id });
            self.update_idle_clock(now_secs);
        }
        Ok(())
    }

    /// Handles one incoming RFC 4254 SSH packet payload from the live transport.
    /// Strictly bounds-checked; never panics on truncated or malformed payloads.
    pub fn receive_packet(&mut self, payload: &[u8], now_secs: u64) -> Result<(), MuxError> {
        if self.master_state != MasterState::Active {
            return Err(MuxError::MasterClosed);
        }
        let msg_type = *payload.first().ok_or(MuxError::MalformedPacket)?;
        let mut r = Reader::new(&payload[1..]);
        self.last_activity_secs = now_secs;

        match msg_type {
            SSH_MSG_REQUEST_SUCCESS | SSH_MSG_REQUEST_FAILURE => {
                // Keepalive reply (OpenSSH responds with REQUEST_FAILURE to keepalive@openssh.com).
                self.missed_keepalives = 0;
                Ok(())
            }
            SSH_MSG_CHANNEL_OPEN_CONFIRMATION => {
                let local_id = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                let remote_id = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                let remote_window = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                let remote_max = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                let idx = self
                    .channels
                    .iter()
                    .position(|c| c.local_id == local_id)
                    .ok_or(MuxError::UnknownChannel(local_id))?;

                if self.channels[idx].close_sent {
                    // Closed locally before the server confirmed: close the
                    // server's side now instead of leaving it open, and wait for
                    // its CHANNEL_CLOSE to drop the channel.
                    let ch = &mut self.channels[idx];
                    ch.remote_id = Some(remote_id);
                    ch.state = MuxChannelState::Closing;
                    let mut w = Writer::new();
                    w.byte(SSH_MSG_CHANNEL_CLOSE).u32(remote_id);
                    self.outbound.push_back(w.finish());
                    return Ok(());
                }

                let kind = {
                    let ch = &mut self.channels[idx];
                    ch.remote_id = Some(remote_id);
                    ch.remote_window = remote_window;
                    ch.remote_max_packet = remote_max.max(256);
                    ch.state = MuxChannelState::Open;
                    ch.kind.clone()
                };

                self.events.push_back(MuxEvent::ChannelOpen {
                    local_id,
                    remote_id,
                });

                // Emit the channel's initial RFC 4254 session request (0-RTT pipelining).
                self.emit_channel_start(remote_id, &kind);
                // Flush any data or EOF queued while the channel was Opening.
                self.flush_channel(idx);
                Ok(())
            }
            SSH_MSG_CHANNEL_OPEN_FAILURE => {
                let local_id = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                let reason_code = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                let desc_bytes = r.string().map_err(|_| MuxError::MalformedPacket)?;
                let _lang = r.string().map_err(|_| MuxError::MalformedPacket)?;
                let description = String::from_utf8_lossy(desc_bytes).into_owned();
                let idx = self
                    .channels
                    .iter()
                    .position(|c| c.local_id == local_id)
                    .ok_or(MuxError::UnknownChannel(local_id))?;
                self.channels.remove(idx);
                self.events.push_back(MuxEvent::ChannelOpenFailed {
                    local_id,
                    reason_code,
                    description,
                });
                self.update_idle_clock(now_secs);
                Ok(())
            }
            SSH_MSG_CHANNEL_WINDOW_ADJUST => {
                let local_id = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                let bytes_to_add = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                let idx = self
                    .channels
                    .iter()
                    .position(|c| c.local_id == local_id)
                    .ok_or(MuxError::UnknownChannel(local_id))?;
                self.channels[idx].remote_window =
                    self.channels[idx].remote_window.saturating_add(bytes_to_add);
                self.flush_channel(idx);
                Ok(())
            }
            SSH_MSG_CHANNEL_DATA | SSH_MSG_CHANNEL_EXTENDED_DATA => {
                let local_id = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                let extended_type = if msg_type == SSH_MSG_CHANNEL_EXTENDED_DATA {
                    Some(r.u32().map_err(|_| MuxError::MalformedPacket)?)
                } else {
                    None
                };
                let data = r.string().map_err(|_| MuxError::MalformedPacket)?.to_vec();
                let idx = self
                    .channels
                    .iter()
                    .position(|c| c.local_id == local_id)
                    .ok_or(MuxError::UnknownChannel(local_id))?;

                let data_len = u32::try_from(data.len()).map_err(|_| MuxError::WindowExceeded)?;
                let ch = &mut self.channels[idx];
                if data_len > ch.local_window {
                    return Err(MuxError::WindowExceeded);
                }
                ch.local_window -= data_len;

                // Replenish receive window when it drops to or below half.
                let mut adjust_packet: Option<Vec<u8>> = None;
                if ch.local_window <= ch.local_window_initial / 2 && !ch.close_sent {
                    if let Some(rid) = ch.remote_id {
                        let add = ch.local_window_initial - ch.local_window;
                        if add > 0 {
                            ch.local_window = ch.local_window_initial;
                            let mut w = Writer::new();
                            w.byte(SSH_MSG_CHANNEL_WINDOW_ADJUST).u32(rid).u32(add);
                            adjust_packet = Some(w.finish());
                        }
                    }
                }
                if let Some(pkt) = adjust_packet {
                    self.outbound.push_back(pkt);
                }
                self.events.push_back(MuxEvent::Data {
                    local_id,
                    data,
                    extended_type,
                });
                Ok(())
            }
            SSH_MSG_CHANNEL_EOF => {
                let local_id = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                let idx = self
                    .channels
                    .iter()
                    .position(|c| c.local_id == local_id)
                    .ok_or(MuxError::UnknownChannel(local_id))?;
                self.channels[idx].eof_received = true;
                self.events.push_back(MuxEvent::ChannelEof { local_id });
                Ok(())
            }
            SSH_MSG_CHANNEL_CLOSE => {
                let local_id = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                let idx = self
                    .channels
                    .iter()
                    .position(|c| c.local_id == local_id)
                    .ok_or(MuxError::UnknownChannel(local_id))?;
                let (remote_id, need_reciprocal) = {
                    let ch = &mut self.channels[idx];
                    ch.close_received = true;
                    let need = !ch.close_sent;
                    ch.close_sent = true;
                    ch.state = MuxChannelState::Closed;
                    (ch.remote_id, need)
                };
                if need_reciprocal {
                    if let Some(rid) = remote_id {
                        let mut w = Writer::new();
                        w.byte(SSH_MSG_CHANNEL_CLOSE).u32(rid);
                        self.outbound.push_back(w.finish());
                    }
                }
                self.channels.remove(idx);
                self.events.push_back(MuxEvent::ChannelClosed { local_id });
                self.update_idle_clock(now_secs);
                Ok(())
            }
            SSH_MSG_CHANNEL_REQUEST => {
                let local_id = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                let req_type = r.string().map_err(|_| MuxError::MalformedPacket)?;
                let want_reply = r.bool().map_err(|_| MuxError::MalformedPacket)?;
                let idx = self
                    .channels
                    .iter()
                    .position(|c| c.local_id == local_id)
                    .ok_or(MuxError::UnknownChannel(local_id))?;
                let remote_id = self.channels[idx].remote_id;
                if req_type == b"exit-status" {
                    let status = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                    self.channels[idx].exit_status = Some(status);
                    self.events
                        .push_back(MuxEvent::ExitStatus { local_id, status });
                }
                if want_reply {
                    if let Some(rid) = remote_id {
                        let mut w = Writer::new();
                        w.byte(SSH_MSG_CHANNEL_FAILURE).u32(rid);
                        self.outbound.push_back(w.finish());
                    }
                }
                Ok(())
            }
            SSH_MSG_CHANNEL_SUCCESS | SSH_MSG_CHANNEL_FAILURE => {
                let _local_id = r.u32().map_err(|_| MuxError::MalformedPacket)?;
                Ok(())
            }
            _ => Err(MuxError::MalformedPacket),
        }
    }

    /// Advances the multiplexer's monotonic clock, driving `ControlPersist` idle
    /// expiration and `keepalive@openssh.com` liveness probes.
    pub fn tick(&mut self, now_secs: u64) {
        if self.master_state != MasterState::Active {
            return;
        }

        // 1. Check ControlPersist idle timeout when zero channels are active.
        if self.channels.is_empty() {
            let idle_since = *self.idle_since_secs.get_or_insert(now_secs);
            if now_secs.saturating_sub(idle_since) >= self.config.control_persist_secs {
                self.master_state = MasterState::PersistExpired;
                self.events.push_back(MuxEvent::PersistTimeout);
                return;
            }
        } else {
            self.idle_since_secs = None;
        }

        // 2. Check keepalive probe schedule.
        if self.config.keepalive_interval_secs > 0 {
            let last_mark = self.last_activity_secs.max(self.last_keepalive_secs);
            if now_secs.saturating_sub(last_mark) >= self.config.keepalive_interval_secs {
                if self.missed_keepalives >= self.config.keepalive_max_missed {
                    self.master_state = MasterState::KeepaliveDead;
                    self.events.push_back(MuxEvent::KeepaliveTimeout);
                    return;
                }
                self.missed_keepalives += 1;
                self.last_keepalive_secs = now_secs;
                let mut w = Writer::new();
                w.byte(SSH_MSG_GLOBAL_REQUEST)
                    .string(b"keepalive@openssh.com")
                    .byte(1); // want_reply = true
                self.outbound.push_back(w.finish());
            }
        }
    }

    /// Explicitly shuts down the master multiplexer.
    pub fn shutdown(&mut self) {
        self.master_state = MasterState::Closed;
        self.channels.clear();
    }

    fn update_idle_clock(&mut self, now_secs: u64) {
        if self.channels.is_empty() {
            self.idle_since_secs = Some(now_secs);
        }
    }

    fn emit_channel_start(&mut self, remote_id: u32, kind: &MuxChannelKind) {
        match kind {
            MuxChannelKind::Shell { term, cols, rows } => {
                let mut pty = Writer::new();
                pty.byte(SSH_MSG_CHANNEL_REQUEST)
                    .u32(remote_id)
                    .string(b"pty-req")
                    .byte(0)
                    .string(term.as_bytes())
                    .u32(*cols)
                    .u32(*rows)
                    .u32(0)
                    .u32(0)
                    .string(&[0]);
                self.outbound.push_back(pty.finish());

                let mut sh = Writer::new();
                sh.byte(SSH_MSG_CHANNEL_REQUEST)
                    .u32(remote_id)
                    .string(b"shell")
                    .byte(0);
                self.outbound.push_back(sh.finish());
            }
            MuxChannelKind::Exec { command } => {
                let mut w = Writer::new();
                w.byte(SSH_MSG_CHANNEL_REQUEST)
                    .u32(remote_id)
                    .string(b"exec")
                    .byte(1)
                    .string(command.as_bytes());
                self.outbound.push_back(w.finish());
            }
            MuxChannelKind::SubsystemSftp => {
                let mut w = Writer::new();
                w.byte(SSH_MSG_CHANNEL_REQUEST)
                    .u32(remote_id)
                    .string(b"subsystem")
                    .byte(1)
                    .string(b"sftp");
                self.outbound.push_back(w.finish());
            }
            MuxChannelKind::DirectTcpIp { .. } => {
                // DirectTcpIp carries target host/port in SSH_MSG_CHANNEL_OPEN itself.
            }
        }
    }

    fn flush_channel(&mut self, idx: usize) {
        let mut to_emit = Vec::new();
        {
            let ch = &mut self.channels[idx];
            if ch.state != MuxChannelState::Open {
                return;
            }
            let Some(rid) = ch.remote_id else { return };
            let max_chunk = (ch.remote_max_packet as usize).max(1);

            while !ch.pending_send.is_empty() && ch.remote_window > 0 {
                let n = ch
                    .pending_send
                    .len()
                    .min(ch.remote_window as usize)
                    .min(max_chunk);
                let chunk: Vec<u8> = ch.pending_send.drain(..n).collect();
                ch.remote_window -= n as u32;
                let mut w = Writer::new();
                w.byte(SSH_MSG_CHANNEL_DATA).u32(rid).string(&chunk);
                to_emit.push(w.finish());
            }

            if ch.eof_pending && !ch.eof_sent && ch.pending_send.is_empty() {
                ch.eof_sent = true;
                ch.eof_pending = false;
                let mut w = Writer::new();
                w.byte(SSH_MSG_CHANNEL_EOF).u32(rid);
                to_emit.push(w.finish());
            }
        }
        for pkt in to_emit {
            self.outbound.push_back(pkt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_confirm(local_id: u32, remote_id: u32, remote_window: u32, max_pkt: u32) -> Vec<u8> {
        let mut w = Writer::new();
        w.byte(SSH_MSG_CHANNEL_OPEN_CONFIRMATION)
            .u32(local_id)
            .u32(remote_id)
            .u32(remote_window)
            .u32(max_pkt);
        w.finish()
    }

    fn window_adjust(local_id: u32, add: u32) -> Vec<u8> {
        let mut w = Writer::new();
        w.byte(SSH_MSG_CHANNEL_WINDOW_ADJUST)
            .u32(local_id)
            .u32(add);
        w.finish()
    }

    fn channel_data(local_id: u32, data: &[u8]) -> Vec<u8> {
        let mut w = Writer::new();
        w.byte(SSH_MSG_CHANNEL_DATA).u32(local_id).string(data);
        w.finish()
    }

    #[test]
    fn zero_rtt_multichannel_open_and_capacity_limit() {
        let cfg = MuxConfig {
            max_channels: 3,
            initial_window: 1024,
            max_packet_size: 512,
            ..MuxConfig::default()
        };
        let mut mux = ControlMux::new(cfg, 0);

        let c0 = mux
            .open_channel(
                MuxChannelKind::Shell {
                    term: String::from("xterm-256color"),
                    cols: 120,
                    rows: 40,
                },
                1,
            )
            .unwrap();
        let c1 = mux
            .open_channel(
                MuxChannelKind::Exec {
                    command: String::from("uname -a"),
                },
                1,
            )
            .unwrap();
        let c2 = mux
            .open_channel(
                MuxChannelKind::DirectTcpIp {
                    host: String::from("127.0.0.1"),
                    port: 5432,
                    origin_addr: String::from("127.0.0.1"),
                    origin_port: 50000,
                },
                1,
            )
            .unwrap();

        // 4th concurrent channel is rejected until a slot closes.
        assert_eq!(
            mux.open_channel(MuxChannelKind::SubsystemSftp, 1),
            Err(MuxError::ChannelLimitReached)
        );

        // 3 immediate 0-RTT CHANNEL_OPEN packets were queued.
        let opens = mux.drain_outbound_packets();
        assert_eq!(opens.len(), 3);
        assert_eq!(opens[0][0], SSH_MSG_CHANNEL_OPEN);
        assert_eq!(opens[1][0], SSH_MSG_CHANNEL_OPEN);
        assert_eq!(opens[2][0], SSH_MSG_CHANNEL_OPEN);

        // Confirm all 3 channels.
        mux.receive_packet(&open_confirm(c0, 100, 1024, 512), 2).unwrap();
        mux.receive_packet(&open_confirm(c1, 101, 1024, 512), 2).unwrap();
        mux.receive_packet(&open_confirm(c2, 102, 1024, 512), 2).unwrap();

        // Shell emitted pty-req + shell (2); Exec emitted exec (1); DirectTcpIp emitted 0.
        let starts = mux.drain_outbound_packets();
        assert_eq!(starts.len(), 3);
        assert_eq!(starts[0][0], SSH_MSG_CHANNEL_REQUEST);
        assert_eq!(starts[1][0], SSH_MSG_CHANNEL_REQUEST);
        assert_eq!(starts[2][0], SSH_MSG_CHANNEL_REQUEST);

        // Close c2 cleanly from remote; slot frees up for SubsystemSftp.
        let mut close_pkt = Writer::new();
        close_pkt.byte(SSH_MSG_CHANNEL_CLOSE).u32(c2);
        mux.receive_packet(&close_pkt.finish(), 3).unwrap();
        assert_eq!(mux.active_channel_count(), 2);

        // Reciprocal CHANNEL_CLOSE was sent to remote_id 102.
        let rec = mux.next_outbound_packet().unwrap();
        assert_eq!(rec[0], SSH_MSG_CHANNEL_CLOSE);
        assert_eq!(u32::from_be_bytes([rec[1], rec[2], rec[3], rec[4]]), 102);

        let c3 = mux.open_channel(MuxChannelKind::SubsystemSftp, 4).unwrap();
        assert_eq!(mux.active_channel_count(), 3);
        assert_eq!(mux.total_channels_opened(), 4);
        let _ = mux.drain_outbound_packets();
        mux.receive_packet(&open_confirm(c3, 103, 1024, 512), 5).unwrap();
        let sftp_req = mux.next_outbound_packet().unwrap();
        assert_eq!(sftp_req[0], SSH_MSG_CHANNEL_REQUEST);
    }

    #[test]
    fn closing_before_open_confirmation_closes_the_server_channel() {
        let mut mux = ControlMux::new(MuxConfig::default(), 0);
        let c = mux.open_channel(MuxChannelKind::SubsystemSftp, 1).unwrap();
        assert_eq!(mux.drain_outbound_packets().len(), 1);

        // Cancelled while still opening: nothing to send yet, the channel stays.
        mux.close_channel(c, 2).unwrap();
        assert!(mux.drain_outbound_packets().is_empty());
        assert_eq!(mux.active_channel_count(), 1);
        assert_eq!(mux.channel(c).unwrap().state, MuxChannelState::Closing);

        // The late confirmation sends CHANNEL_CLOSE to the server's id and no
        // session request.
        mux.receive_packet(&open_confirm(c, 77, 1024, 512), 3).unwrap();
        let out = mux.drain_outbound_packets();
        assert_eq!(out.len(), 1);
        let mut expected = Writer::new();
        expected.byte(SSH_MSG_CHANNEL_CLOSE).u32(77);
        assert_eq!(out[0], expected.finish());
        while let Some(ev) = mux.next_event() {
            assert!(!matches!(ev, MuxEvent::ChannelOpen { .. }));
        }

        // The server's close finishes it without a second CHANNEL_CLOSE.
        let mut close_pkt = Writer::new();
        close_pkt.byte(SSH_MSG_CHANNEL_CLOSE).u32(c);
        mux.receive_packet(&close_pkt.finish(), 4).unwrap();
        assert!(mux.drain_outbound_packets().is_empty());
        assert_eq!(mux.active_channel_count(), 0);
        let mut closed = false;
        while let Some(ev) = mux.next_event() {
            closed |= ev == MuxEvent::ChannelClosed { local_id: c };
        }
        assert!(closed);
    }

    #[test]
    fn per_channel_rfc4254_flow_control_windowing() {
        let cfg = MuxConfig {
            max_channels: 4,
            initial_window: 100,
            max_packet_size: 64,
            ..MuxConfig::default()
        };
        let mut mux = ControlMux::new(cfg, 0);

        let ch_a = mux
            .open_channel(
                MuxChannelKind::Exec {
                    command: String::from("cat"),
                },
                0,
            )
            .unwrap();
        let ch_b = mux
            .open_channel(
                MuxChannelKind::Exec {
                    command: String::from("cat"),
                },
                0,
            )
            .unwrap();
        let _ = mux.drain_outbound_packets();

        // Remote gives ch_a only 10 bytes of window, ch_b 50 bytes.
        mux.receive_packet(&open_confirm(ch_a, 10, 10, 256), 1).unwrap();
        mux.receive_packet(&open_confirm(ch_b, 20, 50, 256), 1).unwrap();
        let _ = mux.drain_outbound_packets();

        // Send 25 bytes on ch_a -> 10 bytes go immediately, 15 held in pending_send.
        mux.send_data(ch_a, &[b'A'; 25], 2).unwrap();
        assert_eq!(mux.channel(ch_a).unwrap().remote_window, 0);
        assert_eq!(mux.channel(ch_a).unwrap().pending_send_len(), 15);
        let out_a = mux.drain_outbound_packets();
        assert_eq!(out_a.len(), 1);
        assert_eq!(out_a[0][0], SSH_MSG_CHANNEL_DATA);

        // ch_b is completely independent and still has 50 bytes of remote window.
        mux.send_data(ch_b, &[b'B'; 30], 2).unwrap();
        assert_eq!(mux.channel(ch_b).unwrap().remote_window, 20);
        assert_eq!(mux.channel(ch_b).unwrap().pending_send_len(), 0);
        let _ = mux.drain_outbound_packets();

        // Queue EOF on ch_a while 15 bytes are still buffered: EOF must wait until data drains.
        mux.send_eof(ch_a, 3).unwrap();
        assert!(!mux.channel(ch_a).unwrap().eof_sent);
        assert!(mux.channel(ch_a).unwrap().eof_pending);

        // Remote grants 20 more bytes of window to ch_a -> remaining 15 bytes + EOF flush!
        mux.receive_packet(&window_adjust(ch_a, 20), 4).unwrap();
        assert_eq!(mux.channel(ch_a).unwrap().pending_send_len(), 0);
        assert_eq!(mux.channel(ch_a).unwrap().remote_window, 5);
        assert!(mux.channel(ch_a).unwrap().eof_sent);
        let flushed = mux.drain_outbound_packets();
        assert_eq!(flushed.len(), 2);
        assert_eq!(flushed[0][0], SSH_MSG_CHANNEL_DATA);
        assert_eq!(flushed[1][0], SSH_MSG_CHANNEL_EOF);

        // Inbound flow-control: receiving 60 bytes out of 100 initial_window triggers WINDOW_ADJUST.
        mux.receive_packet(&channel_data(ch_b, &[b'X'; 60]), 5).unwrap();
        assert_eq!(mux.channel(ch_b).unwrap().local_window, 100);
        let adj = mux.next_outbound_packet().unwrap();
        assert_eq!(adj[0], SSH_MSG_CHANNEL_WINDOW_ADJUST);
        assert_eq!(u32::from_be_bytes([adj[1], adj[2], adj[3], adj[4]]), 20);
        assert_eq!(u32::from_be_bytes([adj[5], adj[6], adj[7], adj[8]]), 60);

        // Receiving more bytes than remaining local_window fails with WindowExceeded.
        assert_eq!(
            mux.receive_packet(&channel_data(ch_b, &[b'Y'; 101]), 6),
            Err(MuxError::WindowExceeded)
        );
    }

    #[test]
    fn keepalive_probes_and_control_persist_timeout() {
        let cfg = MuxConfig {
            max_channels: 4,
            initial_window: 1024,
            max_packet_size: 512,
            keepalive_interval_secs: 10,
            keepalive_max_missed: 2,
            control_persist_secs: 25,
        };
        let mut mux = ControlMux::new(cfg, 100);

        // Open and close a channel so idle timer resets to t=105.
        let ch = mux.open_channel(MuxChannelKind::SubsystemSftp, 100).unwrap();
        let _ = mux.drain_outbound_packets();
        mux.receive_packet(&open_confirm(ch, 1, 1024, 512), 101).unwrap();
        let _ = mux.drain_outbound_packets();
        mux.close_channel(ch, 105).unwrap();
        let mut rclose = Writer::new();
        rclose.byte(SSH_MSG_CHANNEL_CLOSE).u32(ch);
        mux.receive_packet(&rclose.finish(), 105).unwrap();
        let _ = mux.drain_outbound_packets();
        assert_eq!(mux.active_channel_count(), 0);

        // At t=115 (10s since activity): sends keepalive probe #1.
        mux.tick(115);
        let ka1 = mux.next_outbound_packet().expect("keepalive probe 1");
        assert_eq!(ka1[0], SSH_MSG_GLOBAL_REQUEST);

        // Server responds with SSH_MSG_REQUEST_FAILURE (standard OpenSSH keepalive ack).
        mux.receive_packet(&[SSH_MSG_REQUEST_FAILURE], 116).unwrap();

        // At t=130 (25s idle since t=105): ControlPersist expires cleanly.
        mux.tick(130);
        assert_eq!(mux.master_state(), MasterState::PersistExpired);
        let mut saw_persist = false;
        while let Some(ev) = mux.next_event() {
            if ev == MuxEvent::PersistTimeout {
                saw_persist = true;
            }
        }
        assert!(saw_persist);

        // Verify keepalive death when a channel is active and server stops replying.
        let mut mux2 = ControlMux::new(cfg, 0);
        let _ = mux2.open_channel(MuxChannelKind::SubsystemSftp, 0).unwrap();
        let _ = mux2.drain_outbound_packets();
        mux2.tick(10); // missed = 1
        assert_eq!(mux2.master_state(), MasterState::Active);
        mux2.tick(20); // missed = 2
        assert_eq!(mux2.master_state(), MasterState::Active);
        mux2.tick(30); // missed >= 2 -> KeepaliveDead
        assert_eq!(mux2.master_state(), MasterState::KeepaliveDead);
        assert_eq!(mux2.next_event(), Some(MuxEvent::KeepaliveTimeout));
    }

    #[test]
    fn malformed_rfc4254_packets_never_panic() {
        let mut mux = ControlMux::new(MuxConfig::default(), 0);
        assert_eq!(mux.receive_packet(&[], 1), Err(MuxError::MalformedPacket));
        assert_eq!(
            mux.receive_packet(&[SSH_MSG_CHANNEL_OPEN_CONFIRMATION, 0, 0], 1),
            Err(MuxError::MalformedPacket)
        );
        assert_eq!(
            mux.receive_packet(&[SSH_MSG_CHANNEL_DATA, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff], 1),
            Err(MuxError::MalformedPacket)
        );
        assert_eq!(
            mux.receive_packet(&[SSH_MSG_CHANNEL_CLOSE, 0, 0, 0, 99], 1),
            Err(MuxError::UnknownChannel(99))
        );
        assert_eq!(
            mux.receive_packet(&[255, 1, 2, 3], 1),
            Err(MuxError::MalformedPacket)
        );
    }

    #[test]
    fn open_failure_exit_status_and_extended_stderr_data() {
        let mut mux = ControlMux::new(MuxConfig::default(), 0);
        let c0 = mux
            .open_channel(
                MuxChannelKind::Exec {
                    command: String::from("bad"),
                },
                1,
            )
            .unwrap();
        let c1 = mux
            .open_channel(
                MuxChannelKind::Exec {
                    command: String::from("run"),
                },
                1,
            )
            .unwrap();
        let _ = mux.drain_outbound_packets();

        // Remote rejects c0 -> slot freed, event emitted.
        let mut fail = Writer::new();
        fail.byte(SSH_MSG_CHANNEL_OPEN_FAILURE)
            .u32(c0)
            .u32(1)
            .string(b"administratively prohibited")
            .string(b"");
        mux.receive_packet(&fail.finish(), 2).unwrap();
        assert_eq!(mux.active_channel_count(), 1);
        assert_eq!(
            mux.next_event(),
            Some(MuxEvent::ChannelOpenFailed {
                local_id: c0,
                reason_code: 1,
                description: String::from("administratively prohibited"),
            })
        );

        // Confirm c1, receive stderr extended data and exit-status 42.
        mux.receive_packet(&open_confirm(c1, 77, 1024, 512), 2).unwrap();
        let _ = mux.next_event();
        let mut ext = Writer::new();
        ext.byte(SSH_MSG_CHANNEL_EXTENDED_DATA)
            .u32(c1)
            .u32(1)
            .string(b"warn\n");
        mux.receive_packet(&ext.finish(), 3).unwrap();
        assert_eq!(
            mux.next_event(),
            Some(MuxEvent::Data {
                local_id: c1,
                data: b"warn\n".to_vec(),
                extended_type: Some(1),
            })
        );

        let mut exit_req = Writer::new();
        exit_req
            .byte(SSH_MSG_CHANNEL_REQUEST)
            .u32(c1)
            .string(b"exit-status")
            .byte(0)
            .u32(42);
        mux.receive_packet(&exit_req.finish(), 4).unwrap();
        assert_eq!(
            mux.next_event(),
            Some(MuxEvent::ExitStatus {
                local_id: c1,
                status: 42,
            })
        );
        assert_eq!(mux.channel(c1).unwrap().exit_status, Some(42));
    }
}
