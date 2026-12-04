// SPDX-License-Identifier: GPL-3.0-only
//! FIDO2 CTAP2-over-USB-HID (`CTAPHID`) 64-byte packet framer, reassembler, and
//! minimal CTAP2 CBOR command codec (`#![no_std]`, zero-heap).
//!
//! Implements the FIDO CTAP 2.1 USB HID transport (`CTAPHID`, §11.2.4):
//! - Broadcast CID (`0xFFFF_FFFF`) `CTAPHID_INIT` 8-byte nonce exchange and
//!   allocated channel-ID (`CID`) binding.
//! - Multi-packet fragmentation & reassembly (`INIT` packet: 57-byte payload;
//!   `CONT` packets: sequence `0..=127`, 59-byte payload; max 7609 bytes) with
//!   strict out-of-order, bad-CID, channel-busy, timeout, and length-overflow
//!   rejection.
//! - `CTAPHID_KEEPALIVE` (`Processing` / `UpNeeded`) state tracking so
//!   Kaleidoscope `WebAuthn` can surface touch prompts for hardware Passkeys.
//! - Minimal deterministic CBOR framing for CTAP2 commands:
//!   `AuthenticatorGetInfo (0x04)`, `MakeCredential (0x01)`,
//!   `GetAssertion (0x02)`, and `ClientPin (0x06)`.
//!
//! Pure, dependency-free `#![no_std]` logic so host tests run directly via
//! `rustc --edition=2021 --test -D warnings servers/sexusb/src/ctap2_hid.rs`.

#![cfg_attr(not(test), allow(dead_code))]

/// USB HID packet size for CTAPHID (fixed 64-byte reports).
pub const PACKET_SIZE: usize = 64;

/// Maximum payload bytes carried in an initialization (`INIT`) packet.
pub const INIT_PAYLOAD_MAX: usize = PACKET_SIZE - 7; // 57 bytes

/// Maximum payload bytes carried in each continuation (`CONT`) packet.
pub const CONT_PAYLOAD_MAX: usize = PACKET_SIZE - 5; // 59 bytes

/// Maximum continuation sequence number (`0..=127`, bit 7 must be clear).
pub const MAX_CONT_SEQ: u8 = 0x7F;

/// Maximum total CTAPHID message payload length (`57 + 128 * 59 = 7609` bytes).
pub const MAX_PAYLOAD_LEN: usize =
    INIT_PAYLOAD_MAX + ((MAX_CONT_SEQ as usize + 1) * CONT_PAYLOAD_MAX);

/// Maximum encoded CTAP2 command buffer size for fixed-capacity CBOR framing.
pub const MAX_CTAP2_CMD_LEN: usize = 1024;

/// Broadcast channel identifier used for `CTAPHID_INIT`.
pub const BROADCAST_CID: u32 = 0xFFFF_FFFF;

/// Reserved invalid channel identifier.
pub const INVALID_CID: u32 = 0x0000_0000;

/// CTAPHID protocol version (version 2).
pub const CTAPHID_PROTOCOL_VERSION: u8 = 2;

/// `CTAPHID_INIT` request nonce length in bytes.
pub const INIT_NONCE_LEN: usize = 8;

/// `CTAPHID_INIT` response payload length in bytes.
pub const INIT_RESPONSE_LEN: usize = 17;

/// Default CTAPHID multi-packet transaction timeout in milliseconds (CTAP §11.2.4).
pub const DEFAULT_TIMEOUT_MS: u64 = 500;

/// Capability flags reported in `CTAPHID_INIT` response byte 16.
pub const CAPABILITY_WINK: u8 = 0x01;
pub const CAPABILITY_CBOR: u8 = 0x04;
pub const CAPABILITY_NMSG: u8 = 0x08;

/// Bit 7 of byte 4 distinguishes `INIT` (`1`) from `CONT` (`0`) packets.
const TYPE_INIT_BIT: u8 = 0x80;

/// CTAPHID command identifiers (7-bit values; transmitted with bit 7 set).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CtapHidCmd {
    Ping = 0x01,
    Msg = 0x03,
    Lock = 0x04,
    Init = 0x06,
    Wink = 0x08,
    Cbor = 0x10,
    Cancel = 0x11,
    Keepalive = 0x3B,
    Error = 0x3F,
}

impl CtapHidCmd {
    /// Decode a 7-bit command byte (bit 7 masked off).
    pub const fn from_raw(raw: u8) -> Option<Self> {
        match raw & 0x7F {
            0x01 => Some(Self::Ping),
            0x03 => Some(Self::Msg),
            0x04 => Some(Self::Lock),
            0x06 => Some(Self::Init),
            0x08 => Some(Self::Wink),
            0x10 => Some(Self::Cbor),
            0x11 => Some(Self::Cancel),
            0x3B => Some(Self::Keepalive),
            0x3F => Some(Self::Error),
            _ => None,
        }
    }

    /// Wire byte for an `INIT` packet (bit 7 set).
    pub const fn to_wire(self) -> u8 {
        TYPE_INIT_BIT | (self as u8)
    }
}

/// CTAPHID transport error codes (FIDO CTAP 2.1 §11.2.9.1.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CtapHidError {
    InvalidCmd = 0x01,
    InvalidPar = 0x02,
    InvalidLen = 0x03,
    InvalidSeq = 0x04,
    MsgTimeout = 0x05,
    ChannelBusy = 0x06,
    LockRequired = 0x0A,
    InvalidChannel = 0x0B,
    Other = 0x7F,
}

impl CtapHidError {
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            0x01 => Self::InvalidCmd,
            0x02 => Self::InvalidPar,
            0x03 => Self::InvalidLen,
            0x04 => Self::InvalidSeq,
            0x05 => Self::MsgTimeout,
            0x06 => Self::ChannelBusy,
            0x0A => Self::LockRequired,
            0x0B => Self::InvalidChannel,
            _ => Self::Other,
        }
    }
}

/// `CTAPHID_KEEPALIVE` status codes (FIDO CTAP 2.1 §11.2.9.1.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum KeepaliveStatus {
    /// Authenticator is still processing the current CTAP2 request.
    Processing = 0x01,
    /// Authenticator is waiting for User Presence (physical touch / button press).
    UpNeeded = 0x02,
}

impl KeepaliveStatus {
    pub const fn from_raw(raw: u8) -> Option<Self> {
        match raw {
            0x01 => Some(Self::Processing),
            0x02 => Some(Self::UpNeeded),
            _ => None,
        }
    }
}

/// Decoded `CTAPHID_INIT` response payload (17 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CtapHidInitResponse {
    pub nonce: [u8; INIT_NONCE_LEN],
    pub channel_id: u32,
    pub protocol_version: u8,
    pub major_version: u8,
    pub minor_version: u8,
    pub build_version: u8,
    pub capabilities: u8,
}

impl CtapHidInitResponse {
    /// Parse a 17-byte `CTAPHID_INIT` response payload.
    pub fn from_bytes(payload: &[u8]) -> Result<Self, CtapHidError> {
        if payload.len() < INIT_RESPONSE_LEN {
            return Err(CtapHidError::InvalidLen);
        }
        let mut nonce = [0u8; INIT_NONCE_LEN];
        nonce.copy_from_slice(&payload[..INIT_NONCE_LEN]);
        let channel_id = u32::from_be_bytes([payload[8], payload[9], payload[10], payload[11]]);
        if channel_id == INVALID_CID || channel_id == BROADCAST_CID {
            return Err(CtapHidError::InvalidChannel);
        }
        Ok(Self {
            nonce,
            channel_id,
            protocol_version: payload[12],
            major_version: payload[13],
            minor_version: payload[14],
            build_version: payload[15],
            capabilities: payload[16],
        })
    }

    /// Serialize into the 17-byte `CTAPHID_INIT` response payload.
    pub fn to_bytes(&self) -> [u8; INIT_RESPONSE_LEN] {
        let mut out = [0u8; INIT_RESPONSE_LEN];
        out[..INIT_NONCE_LEN].copy_from_slice(&self.nonce);
        out[8..12].copy_from_slice(&self.channel_id.to_be_bytes());
        out[12] = self.protocol_version;
        out[13] = self.major_version;
        out[14] = self.minor_version;
        out[15] = self.build_version;
        out[16] = self.capabilities;
        out
    }

    pub const fn supports_wink(&self) -> bool {
        (self.capabilities & CAPABILITY_WINK) != 0
    }

    pub const fn supports_cbor(&self) -> bool {
        (self.capabilities & CAPABILITY_CBOR) != 0
    }

    pub const fn supports_msg(&self) -> bool {
        (self.capabilities & CAPABILITY_NMSG) == 0
    }
}

/// A complete reassembled CTAPHID message stored in a fixed-capacity buffer.
#[derive(Clone, Debug)]
pub struct CtapHidMessage {
    pub cid: u32,
    pub cmd: CtapHidCmd,
    buf: [u8; MAX_PAYLOAD_LEN],
    len: usize,
}

impl PartialEq for CtapHidMessage {
    fn eq(&self, other: &Self) -> bool {
        self.cid == other.cid && self.cmd == other.cmd && self.payload() == other.payload()
    }
}

impl Eq for CtapHidMessage {}

impl CtapHidMessage {
    /// Active payload slice.
    pub fn payload(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// Payload length in bytes.
    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Outcome of feeding one 64-byte HID packet into [`CtapHidCodec`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CtapHidEvent {
    /// Additional `CONT` packets are required to finish reassembly.
    Incomplete,
    /// A complete CTAPHID message was reassembled.
    Message(CtapHidMessage),
    /// A `CTAPHID_KEEPALIVE` status notification arrived from the authenticator.
    Keepalive { cid: u32, status: KeepaliveStatus },
    /// A `CTAPHID_ERROR` packet arrived from the authenticator.
    RemoteError { cid: u32, code: CtapHidError },
}

/// Zero-allocation iterator yielding 64-byte CTAPHID `INIT` and `CONT` packets.
#[derive(Clone, Debug)]
pub struct CtapHidPacketIter<'a> {
    cid: u32,
    cmd: CtapHidCmd,
    payload: &'a [u8],
    offset: usize,
    sent_init: bool,
    seq: u8,
}

impl<'a> CtapHidPacketIter<'a> {
    /// Exact number of 64-byte packets this message fragments into.
    pub const fn packet_count(&self) -> usize {
        if self.payload.len() <= INIT_PAYLOAD_MAX {
            1
        } else {
            let rem = self.payload.len() - INIT_PAYLOAD_MAX;
            1 + rem.div_ceil(CONT_PAYLOAD_MAX)
        }
    }
}

impl<'a> Iterator for CtapHidPacketIter<'a> {
    type Item = [u8; PACKET_SIZE];

    fn next(&mut self) -> Option<Self::Item> {
        if !self.sent_init {
            self.sent_init = true;
            let mut pkt = [0u8; PACKET_SIZE];
            pkt[0..4].copy_from_slice(&self.cid.to_be_bytes());
            pkt[4] = self.cmd.to_wire();
            pkt[5..7].copy_from_slice(&(self.payload.len() as u16).to_be_bytes());
            let take = self.payload.len().min(INIT_PAYLOAD_MAX);
            pkt[7..7 + take].copy_from_slice(&self.payload[..take]);
            self.offset = take;
            return Some(pkt);
        }

        if self.offset >= self.payload.len() {
            return None;
        }

        let mut pkt = [0u8; PACKET_SIZE];
        pkt[0..4].copy_from_slice(&self.cid.to_be_bytes());
        pkt[4] = self.seq;
        let take = (self.payload.len() - self.offset).min(CONT_PAYLOAD_MAX);
        pkt[5..5 + take].copy_from_slice(&self.payload[self.offset..self.offset + take]);
        self.offset += take;
        self.seq = self.seq.saturating_add(1);
        Some(pkt)
    }
}

#[derive(Clone, Debug)]
struct RxState {
    active: bool,
    cid: u32,
    cmd: CtapHidCmd,
    expected_len: usize,
    filled: usize,
    next_seq: u8,
    started_ms: u64,
    buf: [u8; MAX_PAYLOAD_LEN],
}

impl RxState {
    const fn empty() -> Self {
        Self {
            active: false,
            cid: 0,
            cmd: CtapHidCmd::Ping,
            expected_len: 0,
            filled: 0,
            next_seq: 0,
            started_ms: 0,
            buf: [0u8; MAX_PAYLOAD_LEN],
        }
    }

    fn reset(&mut self) {
        self.active = false;
        self.expected_len = 0;
        self.filled = 0;
        self.next_seq = 0;
    }
}

/// Stateful CTAPHID 64-byte packet framer, reassembler, and channel manager.
#[derive(Clone, Debug)]
pub struct CtapHidCodec {
    bound_cid: Option<u32>,
    pending_init_nonce: Option<[u8; INIT_NONCE_LEN]>,
    timeout_ms: u64,
    rx: RxState,
    last_keepalive: Option<KeepaliveStatus>,
    up_needed_events: u32,
}

impl Default for CtapHidCodec {
    fn default() -> Self {
        Self::new(DEFAULT_TIMEOUT_MS)
    }
}

impl CtapHidCodec {
    /// Create a new unbound `CtapHidCodec` with the given continuation timeout.
    pub const fn new(timeout_ms: u64) -> Self {
        Self {
            bound_cid: None,
            pending_init_nonce: None,
            timeout_ms,
            rx: RxState::empty(),
            last_keepalive: None,
            up_needed_events: 0,
        }
    }

    /// Returns the currently bound allocated CID, if `CTAPHID_INIT` has completed.
    pub const fn bound_cid(&self) -> Option<u32> {
        self.bound_cid
    }

    /// Manually bind an allocated channel ID (rejects `0` and `0xFFFF_FFFF`).
    pub fn bind_cid(&mut self, cid: u32) -> Result<(), CtapHidError> {
        if cid == INVALID_CID || cid == BROADCAST_CID {
            return Err(CtapHidError::InvalidChannel);
        }
        self.bound_cid = Some(cid);
        Ok(())
    }

    /// Returns the most recent `CTAPHID_KEEPALIVE` status observed on this channel.
    pub const fn last_keepalive(&self) -> Option<KeepaliveStatus> {
        self.last_keepalive
    }

    /// True if the authenticator most recently reported `KeepaliveStatus::UpNeeded`.
    pub const fn is_waiting_for_user_presence(&self) -> bool {
        matches!(self.last_keepalive, Some(KeepaliveStatus::UpNeeded))
    }

    /// Total number of `UpNeeded` keepalive notifications seen on this codec.
    pub const fn up_needed_events(&self) -> u32 {
        self.up_needed_events
    }

    /// True if a multi-packet reassembly is currently in progress.
    pub const fn has_pending_rx(&self) -> bool {
        self.rx.active
    }

    /// Clear any in-progress receive reassembly state.
    pub fn reset_rx(&mut self) {
        self.rx.reset();
    }

    /// Build a `CTAPHID_INIT` request packet on `BROADCAST_CID` and record `nonce`
    /// so the matching response can be verified and bound via [`Self::handle_init_response`].
    pub fn build_init_request(
        &mut self,
        nonce: [u8; INIT_NONCE_LEN],
    ) -> Result<[u8; PACKET_SIZE], CtapHidError> {
        self.pending_init_nonce = Some(nonce);
        let mut iter = Self::fragment_message(BROADCAST_CID, CtapHidCmd::Init, &nonce)?;
        iter.next().ok_or(CtapHidError::Other)
    }

    /// Build a `CTAPHID_INIT` response packet (for authenticator/responder or loopback testing).
    pub fn build_init_response(
        nonce: [u8; INIT_NONCE_LEN],
        allocated_cid: u32,
        capabilities: u8,
    ) -> Result<[u8; PACKET_SIZE], CtapHidError> {
        if allocated_cid == INVALID_CID || allocated_cid == BROADCAST_CID {
            return Err(CtapHidError::InvalidChannel);
        }
        let resp = CtapHidInitResponse {
            nonce,
            channel_id: allocated_cid,
            protocol_version: CTAPHID_PROTOCOL_VERSION,
            major_version: 1,
            minor_version: 0,
            build_version: 0,
            capabilities,
        };
        let bytes = resp.to_bytes();
        let mut iter = Self::fragment_message(BROADCAST_CID, CtapHidCmd::Init, &bytes)?;
        iter.next().ok_or(CtapHidError::Other)
    }

    /// Validate a reassembled `CTAPHID_INIT` response against the pending nonce
    /// and bind the allocated CID on success.
    pub fn handle_init_response(
        &mut self,
        msg: &CtapHidMessage,
    ) -> Result<CtapHidInitResponse, CtapHidError> {
        if msg.cmd != CtapHidCmd::Init {
            return Err(CtapHidError::InvalidCmd);
        }
        let expected_nonce = self.pending_init_nonce.ok_or(CtapHidError::InvalidPar)?;
        let resp = CtapHidInitResponse::from_bytes(msg.payload())?;
        if resp.nonce != expected_nonce {
            return Err(CtapHidError::InvalidPar);
        }
        self.bound_cid = Some(resp.channel_id);
        self.pending_init_nonce = None;
        Ok(resp)
    }

    /// Fragment a message into 64-byte CTAPHID packets (`INIT` + `CONT` sequence).
    pub fn fragment_message<'a>(
        cid: u32,
        cmd: CtapHidCmd,
        payload: &'a [u8],
    ) -> Result<CtapHidPacketIter<'a>, CtapHidError> {
        if cid == INVALID_CID {
            return Err(CtapHidError::InvalidChannel);
        }
        if payload.len() > MAX_PAYLOAD_LEN {
            return Err(CtapHidError::InvalidLen);
        }
        Ok(CtapHidPacketIter {
            cid,
            cmd,
            payload,
            offset: 0,
            sent_init: false,
            seq: 0,
        })
    }

    /// Fragment a CTAP2 CBOR command on the currently bound CID.
    pub fn fragment_cbor<'a>(
        &self,
        cbor_cmd: &'a [u8],
    ) -> Result<CtapHidPacketIter<'a>, CtapHidError> {
        let cid = self.bound_cid.ok_or(CtapHidError::InvalidChannel)?;
        Self::fragment_message(cid, CtapHidCmd::Cbor, cbor_cmd)
    }

    /// Check whether an in-progress multi-packet reassembly has exceeded `timeout_ms`.
    pub fn check_timeout(&mut self, now_ms: u64) -> Result<(), CtapHidError> {
        if self.rx.active && now_ms.saturating_sub(self.rx.started_ms) > self.timeout_ms {
            self.rx.reset();
            return Err(CtapHidError::MsgTimeout);
        }
        Ok(())
    }

    /// Feed a single 64-byte HID IN report into the reassembler.
    pub fn feed_packet(
        &mut self,
        packet: &[u8; PACKET_SIZE],
        now_ms: u64,
    ) -> Result<CtapHidEvent, CtapHidError> {
        let cid = u32::from_be_bytes([packet[0], packet[1], packet[2], packet[3]]);
        if cid == INVALID_CID {
            return Err(CtapHidError::InvalidChannel);
        }

        // Expire stale in-progress reassembly before processing a new packet.
        if self.rx.active && now_ms.saturating_sub(self.rx.started_ms) > self.timeout_ms {
            let expired_cid = self.rx.cid;
            self.rx.reset();
            if (packet[4] & TYPE_INIT_BIT) == 0 && cid == expired_cid {
                return Err(CtapHidError::MsgTimeout);
            }
        }

        let tag = packet[4];
        if (tag & TYPE_INIT_BIT) != 0 {
            self.handle_init_packet(cid, packet, now_ms)
        } else {
            self.handle_cont_packet(cid, packet)
        }
    }

    fn validate_cid_for_cmd(&self, cid: u32, cmd: CtapHidCmd) -> Result<(), CtapHidError> {
        if cid == BROADCAST_CID {
            if cmd == CtapHidCmd::Init || cmd == CtapHidCmd::Error {
                return Ok(());
            }
            return Err(CtapHidError::InvalidChannel);
        }
        if let Some(bound) = self.bound_cid {
            if cid != bound {
                return Err(CtapHidError::InvalidChannel);
            }
        }
        Ok(())
    }

    fn handle_init_packet(
        &mut self,
        cid: u32,
        packet: &[u8; PACKET_SIZE],
        now_ms: u64,
    ) -> Result<CtapHidEvent, CtapHidError> {
        let cmd = CtapHidCmd::from_raw(packet[4]).ok_or(CtapHidError::InvalidCmd)?;
        self.validate_cid_for_cmd(cid, cmd)?;

        let expected_len = u16::from_be_bytes([packet[5], packet[6]]) as usize;
        if expected_len > MAX_PAYLOAD_LEN {
            return Err(CtapHidError::InvalidLen);
        }

        // Handle channel contention if another multi-packet transaction is active.
        if self.rx.active {
            if self.rx.cid != cid {
                if !(cid == BROADCAST_CID && cmd == CtapHidCmd::Init) {
                    return Err(CtapHidError::ChannelBusy);
                }
            } else if cmd == CtapHidCmd::Keepalive {
                // Keepalive is an out-of-band status packet; preserve rx.
            } else {
                // Cancel, Init, or new INIT on the same CID aborts stale partial message.
                self.rx.reset();
            }
        }

        let copy_len = expected_len.min(INIT_PAYLOAD_MAX);
        if copy_len == expected_len {
            let mut buf = [0u8; MAX_PAYLOAD_LEN];
            buf[..copy_len].copy_from_slice(&packet[7..7 + copy_len]);
            return self.finalize_message(cid, cmd, buf, expected_len);
        }

        self.rx.active = true;
        self.rx.cid = cid;
        self.rx.cmd = cmd;
        self.rx.expected_len = expected_len;
        self.rx.filled = copy_len;
        self.rx.next_seq = 0;
        self.rx.started_ms = now_ms;
        self.rx.buf[..copy_len].copy_from_slice(&packet[7..7 + copy_len]);

        Ok(CtapHidEvent::Incomplete)
    }

    fn handle_cont_packet(
        &mut self,
        cid: u32,
        packet: &[u8; PACKET_SIZE],
    ) -> Result<CtapHidEvent, CtapHidError> {
        if let Some(bound) = self.bound_cid {
            if cid != bound && cid != BROADCAST_CID {
                return Err(CtapHidError::InvalidChannel);
            }
        }

        if !self.rx.active {
            return Err(CtapHidError::InvalidSeq);
        }
        if self.rx.cid != cid {
            return Err(CtapHidError::ChannelBusy);
        }

        let seq = packet[4];
        if seq != self.rx.next_seq {
            self.rx.reset();
            return Err(CtapHidError::InvalidSeq);
        }

        let remaining = self.rx.expected_len.saturating_sub(self.rx.filled);
        let take = remaining.min(CONT_PAYLOAD_MAX);
        let start = self.rx.filled;
        self.rx.buf[start..start + take].copy_from_slice(&packet[5..5 + take]);
        self.rx.filled += take;
        self.rx.next_seq = self.rx.next_seq.saturating_add(1);

        if self.rx.filled >= self.rx.expected_len {
            let msg_cid = self.rx.cid;
            let msg_cmd = self.rx.cmd;
            let msg_len = self.rx.expected_len;
            let mut out_buf = [0u8; MAX_PAYLOAD_LEN];
            out_buf[..msg_len].copy_from_slice(&self.rx.buf[..msg_len]);
            self.rx.reset();
            return self.finalize_message(msg_cid, msg_cmd, out_buf, msg_len);
        }

        Ok(CtapHidEvent::Incomplete)
    }

    fn finalize_message(
        &mut self,
        cid: u32,
        cmd: CtapHidCmd,
        buf: [u8; MAX_PAYLOAD_LEN],
        len: usize,
    ) -> Result<CtapHidEvent, CtapHidError> {
        match cmd {
            CtapHidCmd::Keepalive => {
                if len != 1 {
                    return Err(CtapHidError::InvalidLen);
                }
                let status = KeepaliveStatus::from_raw(buf[0]).ok_or(CtapHidError::InvalidPar)?;
                self.last_keepalive = Some(status);
                if status == KeepaliveStatus::UpNeeded {
                    self.up_needed_events = self.up_needed_events.saturating_add(1);
                }
                Ok(CtapHidEvent::Keepalive { cid, status })
            }
            CtapHidCmd::Error => {
                if len != 1 {
                    return Err(CtapHidError::InvalidLen);
                }
                let code = CtapHidError::from_raw(buf[0]);
                self.last_keepalive = None;
                Ok(CtapHidEvent::RemoteError { cid, code })
            }
            _ => {
                if cmd == CtapHidCmd::Cbor || cmd == CtapHidCmd::Cancel {
                    self.last_keepalive = None;
                }
                Ok(CtapHidEvent::Message(CtapHidMessage { cid, cmd, buf, len }))
            }
        }
    }
}

// ============================================================================
// Minimal CTAP2 CBOR Command Framing (FIDO CTAP 2.1 §6, zero-heap)
// ============================================================================

/// Fixed-capacity buffer for encoded CTAP2 CBOR commands.
#[derive(Clone, Debug)]
pub struct Ctap2Buf {
    data: [u8; MAX_CTAP2_CMD_LEN],
    len: usize,
}

impl Ctap2Buf {
    pub const fn new() -> Self {
        Self {
            data: [0u8; MAX_CTAP2_CMD_LEN],
            len: 0,
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.data[..self.len]
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn push(&mut self, byte: u8) -> Result<(), CtapHidError> {
        if self.len >= MAX_CTAP2_CMD_LEN {
            return Err(CtapHidError::InvalidLen);
        }
        self.data[self.len] = byte;
        self.len += 1;
        Ok(())
    }

    fn extend_from_slice(&mut self, bytes: &[u8]) -> Result<(), CtapHidError> {
        let end = self.len.checked_add(bytes.len()).ok_or(CtapHidError::InvalidLen)?;
        if end > MAX_CTAP2_CMD_LEN {
            return Err(CtapHidError::InvalidLen);
        }
        self.data[self.len..end].copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }
}

/// CTAP2 authenticator command bytes (first byte of `CTAPHID_CBOR` request).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Ctap2Command {
    MakeCredential = 0x01,
    GetAssertion = 0x02,
    AuthenticatorGetInfo = 0x04,
    ClientPin = 0x06,
    Reset = 0x07,
    GetNextAssertion = 0x08,
}

/// CTAP2 response status codes (first byte of `CTAPHID_CBOR` response).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ctap2Status {
    Ok,
    InvalidCommand,
    InvalidParameter,
    InvalidLength,
    InvalidSeq,
    Timeout,
    ChannelBusy,
    CredentialExcluded,
    UnsupportedAlgorithm,
    OperationDenied,
    UpRequired,
    NoCredentials,
    PinInvalid,
    PinBlocked,
    PinAuthInvalid,
    PinNotSet,
    PinRequired,
    Other(u8),
}

impl Ctap2Status {
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            0x00 => Self::Ok,
            0x01 => Self::InvalidCommand,
            0x02 => Self::InvalidParameter,
            0x03 => Self::InvalidLength,
            0x04 => Self::InvalidSeq,
            0x05 => Self::Timeout,
            0x06 => Self::ChannelBusy,
            0x19 => Self::CredentialExcluded,
            0x26 => Self::UnsupportedAlgorithm,
            0x27 => Self::OperationDenied,
            0x2D => Self::UpRequired,
            0x2E => Self::NoCredentials,
            0x31 => Self::PinInvalid,
            0x32 => Self::PinBlocked,
            0x33 => Self::PinAuthInvalid,
            0x35 => Self::PinNotSet,
            0x36 => Self::PinRequired,
            other => Self::Other(other),
        }
    }

    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Ok => 0x00,
            Self::InvalidCommand => 0x01,
            Self::InvalidParameter => 0x02,
            Self::InvalidLength => 0x03,
            Self::InvalidSeq => 0x04,
            Self::Timeout => 0x05,
            Self::ChannelBusy => 0x06,
            Self::CredentialExcluded => 0x19,
            Self::UnsupportedAlgorithm => 0x26,
            Self::OperationDenied => 0x27,
            Self::UpRequired => 0x2D,
            Self::NoCredentials => 0x2E,
            Self::PinInvalid => 0x31,
            Self::PinBlocked => 0x32,
            Self::PinAuthInvalid => 0x33,
            Self::PinNotSet => 0x35,
            Self::PinRequired => 0x36,
            Self::Other(b) => b,
        }
    }
}

/// Decoded CTAP2 response frame (`status` + borrowed CBOR response map bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ctap2Response<'a> {
    pub status: Ctap2Status,
    pub cbor_data: &'a [u8],
}

/// Decode a `CTAPHID_CBOR` response payload into status + CBOR body.
pub fn decode_ctap2_response(payload: &[u8]) -> Result<Ctap2Response<'_>, CtapHidError> {
    if payload.is_empty() {
        return Err(CtapHidError::InvalidLen);
    }
    Ok(Ctap2Response {
        status: Ctap2Status::from_raw(payload[0]),
        cbor_data: &payload[1..],
    })
}

/// COSE algorithm identifiers (`-7` = ES256, `-8` = EdDSA, `-257` = RS256).
pub const COSE_ALG_ES256: i64 = -7;
pub const COSE_ALG_EDDSA: i64 = -8;
pub const COSE_ALG_RS256: i64 = -257;

/// Relying Party entity for `authenticatorMakeCredential`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelyingParty<'a> {
    pub id: &'a str,
    pub name: Option<&'a str>,
}

/// User entity for `authenticatorMakeCredential`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserEntity<'a> {
    pub id: &'a [u8],
    pub name: Option<&'a str>,
    pub display_name: Option<&'a str>,
}

/// Parameters for CTAP2 `authenticatorMakeCredential (0x01)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MakeCredentialRequest<'a> {
    pub client_data_hash: [u8; 32],
    pub rp: RelyingParty<'a>,
    pub user: UserEntity<'a>,
    pub pub_key_cred_algs: &'a [i64],
    pub resident_key: bool,
    pub user_verification: Option<bool>,
    pub pin_uv_auth_param: Option<&'a [u8]>,
    pub pin_uv_auth_protocol: Option<u8>,
}

/// Parameters for CTAP2 `authenticatorGetAssertion (0x02)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GetAssertionRequest<'a> {
    pub rp_id: &'a str,
    pub client_data_hash: [u8; 32],
    pub allow_credential_ids: &'a [&'a [u8]],
    pub user_presence: Option<bool>,
    pub user_verification: Option<bool>,
    pub pin_uv_auth_param: Option<&'a [u8]>,
    pub pin_uv_auth_protocol: Option<u8>,
}

/// Sub-commands for CTAP2 `authenticatorClientPIN (0x06)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ClientPinSubCommand {
    GetPinRetries = 0x01,
    GetKeyAgreement = 0x02,
    SetPin = 0x03,
    ChangePin = 0x04,
    GetPinToken = 0x05,
    GetPinUvAuthTokenUsingPinWithPermissions = 0x09,
}

/// Parameters for CTAP2 `authenticatorClientPIN (0x06)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientPinRequest<'a> {
    pub pin_uv_auth_protocol: u8,
    pub sub_command: ClientPinSubCommand,
    pub pin_hash_enc: Option<&'a [u8]>,
    pub permissions: Option<u8>,
    pub rp_id: Option<&'a str>,
}

/// Encode CTAP2 `authenticatorGetInfo (0x04)` command payload.
pub fn encode_get_info() -> Ctap2Buf {
    let mut out = Ctap2Buf::new();
    let _ = out.push(Ctap2Command::AuthenticatorGetInfo as u8);
    out
}

/// Encode CTAP2 `authenticatorMakeCredential (0x01)` command payload.
pub fn encode_make_credential(req: &MakeCredentialRequest<'_>) -> Result<Ctap2Buf, CtapHidError> {
    let mut out = Ctap2Buf::new();
    out.push(Ctap2Command::MakeCredential as u8)?;

    let has_options = req.resident_key || req.user_verification.is_some();
    let mut entries: u64 = 4;
    if has_options {
        entries += 1;
    }
    if req.pin_uv_auth_param.is_some() {
        entries += 1;
    }
    if req.pin_uv_auth_protocol.is_some() {
        entries += 1;
    }
    cbor_write_head(&mut out, 5, entries)?;

    // 0x01: clientDataHash (bstr, 32 bytes)
    cbor_write_uint(&mut out, 0x01)?;
    cbor_write_bytes(&mut out, &req.client_data_hash)?;

    // 0x02: rp
    cbor_write_uint(&mut out, 0x02)?;
    cbor_write_head(&mut out, 5, if req.rp.name.is_some() { 2 } else { 1 })?;
    cbor_write_text(&mut out, "id")?;
    cbor_write_text(&mut out, req.rp.id)?;
    if let Some(name) = req.rp.name {
        cbor_write_text(&mut out, "name")?;
        cbor_write_text(&mut out, name)?;
    }

    // 0x03: user
    cbor_write_uint(&mut out, 0x03)?;
    let user_fields = 1
        + usize::from(req.user.name.is_some())
        + usize::from(req.user.display_name.is_some());
    cbor_write_head(&mut out, 5, user_fields as u64)?;
    cbor_write_text(&mut out, "id")?;
    cbor_write_bytes(&mut out, req.user.id)?;
    if let Some(name) = req.user.name {
        cbor_write_text(&mut out, "name")?;
        cbor_write_text(&mut out, name)?;
    }
    if let Some(display_name) = req.user.display_name {
        cbor_write_text(&mut out, "displayName")?;
        cbor_write_text(&mut out, display_name)?;
    }

    // 0x04: pubKeyCredParams
    cbor_write_uint(&mut out, 0x04)?;
    cbor_write_head(&mut out, 4, req.pub_key_cred_algs.len() as u64)?;
    for &alg in req.pub_key_cred_algs {
        cbor_write_head(&mut out, 5, 2)?;
        cbor_write_text(&mut out, "alg")?;
        cbor_write_int(&mut out, alg)?;
        cbor_write_text(&mut out, "type")?;
        cbor_write_text(&mut out, "public-key")?;
    }

    // 0x07: options
    if has_options {
        cbor_write_uint(&mut out, 0x07)?;
        let opt_count = usize::from(req.resident_key) + usize::from(req.user_verification.is_some());
        cbor_write_head(&mut out, 5, opt_count as u64)?;
        if req.resident_key {
            cbor_write_text(&mut out, "rk")?;
            cbor_write_bool(&mut out, true)?;
        }
        if let Some(uv) = req.user_verification {
            cbor_write_text(&mut out, "uv")?;
            cbor_write_bool(&mut out, uv)?;
        }
    }

    // 0x08: pinUvAuthParam
    if let Some(param) = req.pin_uv_auth_param {
        cbor_write_uint(&mut out, 0x08)?;
        cbor_write_bytes(&mut out, param)?;
    }

    // 0x09: pinUvAuthProtocol
    if let Some(proto) = req.pin_uv_auth_protocol {
        cbor_write_uint(&mut out, 0x09)?;
        cbor_write_uint(&mut out, proto as u64)?;
    }

    Ok(out)
}

/// Encode CTAP2 `authenticatorGetAssertion (0x02)` command payload.
pub fn encode_get_assertion(req: &GetAssertionRequest<'_>) -> Result<Ctap2Buf, CtapHidError> {
    let mut out = Ctap2Buf::new();
    out.push(Ctap2Command::GetAssertion as u8)?;

    let has_allow = !req.allow_credential_ids.is_empty();
    let has_options = req.user_presence.is_some() || req.user_verification.is_some();
    let mut entries: u64 = 2;
    if has_allow {
        entries += 1;
    }
    if has_options {
        entries += 1;
    }
    if req.pin_uv_auth_param.is_some() {
        entries += 1;
    }
    if req.pin_uv_auth_protocol.is_some() {
        entries += 1;
    }
    cbor_write_head(&mut out, 5, entries)?;

    // 0x01: rpId
    cbor_write_uint(&mut out, 0x01)?;
    cbor_write_text(&mut out, req.rp_id)?;

    // 0x02: clientDataHash
    cbor_write_uint(&mut out, 0x02)?;
    cbor_write_bytes(&mut out, &req.client_data_hash)?;

    // 0x03: allowList
    if has_allow {
        cbor_write_uint(&mut out, 0x03)?;
        cbor_write_head(&mut out, 4, req.allow_credential_ids.len() as u64)?;
        for cred_id in req.allow_credential_ids {
            cbor_write_head(&mut out, 5, 2)?;
            cbor_write_text(&mut out, "id")?;
            cbor_write_bytes(&mut out, cred_id)?;
            cbor_write_text(&mut out, "type")?;
            cbor_write_text(&mut out, "public-key")?;
        }
    }

    // 0x05: options
    if has_options {
        cbor_write_uint(&mut out, 0x05)?;
        let opt_count =
            usize::from(req.user_presence.is_some()) + usize::from(req.user_verification.is_some());
        cbor_write_head(&mut out, 5, opt_count as u64)?;
        if let Some(up) = req.user_presence {
            cbor_write_text(&mut out, "up")?;
            cbor_write_bool(&mut out, up)?;
        }
        if let Some(uv) = req.user_verification {
            cbor_write_text(&mut out, "uv")?;
            cbor_write_bool(&mut out, uv)?;
        }
    }

    // 0x06: pinUvAuthParam
    if let Some(param) = req.pin_uv_auth_param {
        cbor_write_uint(&mut out, 0x06)?;
        cbor_write_bytes(&mut out, param)?;
    }

    // 0x07: pinUvAuthProtocol
    if let Some(proto) = req.pin_uv_auth_protocol {
        cbor_write_uint(&mut out, 0x07)?;
        cbor_write_uint(&mut out, proto as u64)?;
    }

    Ok(out)
}

/// Encode CTAP2 `authenticatorClientPIN (0x06)` command payload.
pub fn encode_client_pin(req: &ClientPinRequest<'_>) -> Result<Ctap2Buf, CtapHidError> {
    let mut out = Ctap2Buf::new();
    out.push(Ctap2Command::ClientPin as u8)?;

    let mut entries: u64 = 2;
    if req.pin_hash_enc.is_some() {
        entries += 1;
    }
    if req.permissions.is_some() {
        entries += 1;
    }
    if req.rp_id.is_some() {
        entries += 1;
    }
    cbor_write_head(&mut out, 5, entries)?;

    cbor_write_uint(&mut out, 0x01)?;
    cbor_write_uint(&mut out, req.pin_uv_auth_protocol as u64)?;

    cbor_write_uint(&mut out, 0x02)?;
    cbor_write_uint(&mut out, req.sub_command as u64)?;

    if let Some(enc) = req.pin_hash_enc {
        cbor_write_uint(&mut out, 0x06)?;
        cbor_write_bytes(&mut out, enc)?;
    }
    if let Some(perms) = req.permissions {
        cbor_write_uint(&mut out, 0x09)?;
        cbor_write_uint(&mut out, perms as u64)?;
    }
    if let Some(rp_id) = req.rp_id {
        cbor_write_uint(&mut out, 0x0A)?;
        cbor_write_text(&mut out, rp_id)?;
    }

    Ok(out)
}

/// Maximum version strings stored in [`GetInfoSummary`].
pub const MAX_INFO_VERSIONS: usize = 8;

/// Summary fields extracted from a CTAP2 `authenticatorGetInfo` CBOR response map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GetInfoSummary<'a> {
    versions: [&'a str; MAX_INFO_VERSIONS],
    version_count: usize,
    pub aaguid: Option<[u8; 16]>,
    pub max_msg_size: Option<u64>,
    pin_uv_auth_protocols: [u8; 4],
    pin_protocol_count: usize,
    pub supports_rk: Option<bool>,
    pub supports_uv: Option<bool>,
    pub client_pin_set: Option<bool>,
}

impl<'a> GetInfoSummary<'a> {
    const fn empty() -> Self {
        Self {
            versions: [""; MAX_INFO_VERSIONS],
            version_count: 0,
            aaguid: None,
            max_msg_size: None,
            pin_uv_auth_protocols: [0; 4],
            pin_protocol_count: 0,
            supports_rk: None,
            supports_uv: None,
            client_pin_set: None,
        }
    }

    pub fn versions(&self) -> &[&'a str] {
        &self.versions[..self.version_count]
    }

    pub fn pin_uv_auth_protocols(&self) -> &[u8] {
        &self.pin_uv_auth_protocols[..self.pin_protocol_count]
    }
}

/// Parse the CBOR map returned by `authenticatorGetInfo` (after stripping the `0x00` status byte).
pub fn parse_get_info_cbor(cbor: &[u8]) -> Result<GetInfoSummary<'_>, CtapHidError> {
    let mut cur = CborCursor::new(cbor);
    let (major, map_len) = cur.read_head()?;
    if major != 5 {
        return Err(CtapHidError::InvalidPar);
    }
    let mut summary = GetInfoSummary::empty();

    for _ in 0..map_len {
        let key = cur.read_uint()?;
        match key {
            0x01 => {
                let (m, n) = cur.read_head()?;
                if m != 4 {
                    return Err(CtapHidError::InvalidPar);
                }
                for _ in 0..n {
                    let s = cur.read_text()?;
                    if summary.version_count < MAX_INFO_VERSIONS {
                        summary.versions[summary.version_count] = s;
                        summary.version_count += 1;
                    }
                }
            }
            0x03 => {
                let bytes = cur.read_bytes()?;
                if bytes.len() == 16 {
                    let mut id = [0u8; 16];
                    id.copy_from_slice(bytes);
                    summary.aaguid = Some(id);
                }
            }
            0x04 => {
                let (m, n) = cur.read_head()?;
                if m != 5 {
                    return Err(CtapHidError::InvalidPar);
                }
                for _ in 0..n {
                    let opt_key = cur.read_text()?;
                    let opt_val = cur.read_bool()?;
                    match opt_key {
                        "rk" => summary.supports_rk = Some(opt_val),
                        "uv" => summary.supports_uv = Some(opt_val),
                        "clientPin" => summary.client_pin_set = Some(opt_val),
                        _ => {}
                    }
                }
            }
            0x05 => {
                summary.max_msg_size = Some(cur.read_uint()?);
            }
            0x06 => {
                let (m, n) = cur.read_head()?;
                if m != 4 {
                    return Err(CtapHidError::InvalidPar);
                }
                for _ in 0..n {
                    let proto = cur.read_uint()?;
                    if proto <= u8::MAX as u64 && summary.pin_protocol_count < 4 {
                        summary.pin_uv_auth_protocols[summary.pin_protocol_count] = proto as u8;
                        summary.pin_protocol_count += 1;
                    }
                }
            }
            _ => {
                cur.skip_value(0)?;
            }
        }
    }

    Ok(summary)
}

// ============================================================================
// Minimal Deterministic CBOR Encoder / Decoder (RFC 8949, zero-heap)
// ============================================================================

fn cbor_write_head(out: &mut Ctap2Buf, major: u8, val: u64) -> Result<(), CtapHidError> {
    let prefix = major << 5;
    if val < 24 {
        out.push(prefix | (val as u8))
    } else if val <= u8::MAX as u64 {
        out.push(prefix | 24)?;
        out.push(val as u8)
    } else if val <= u16::MAX as u64 {
        out.push(prefix | 25)?;
        out.extend_from_slice(&(val as u16).to_be_bytes())
    } else if val <= u32::MAX as u64 {
        out.push(prefix | 26)?;
        out.extend_from_slice(&(val as u32).to_be_bytes())
    } else {
        out.push(prefix | 27)?;
        out.extend_from_slice(&val.to_be_bytes())
    }
}

fn cbor_write_uint(out: &mut Ctap2Buf, val: u64) -> Result<(), CtapHidError> {
    cbor_write_head(out, 0, val)
}

fn cbor_write_int(out: &mut Ctap2Buf, val: i64) -> Result<(), CtapHidError> {
    if val >= 0 {
        cbor_write_head(out, 0, val as u64)
    } else {
        let n = (-1i64).wrapping_sub(val) as u64;
        cbor_write_head(out, 1, n)
    }
}

fn cbor_write_bytes(out: &mut Ctap2Buf, bytes: &[u8]) -> Result<(), CtapHidError> {
    cbor_write_head(out, 2, bytes.len() as u64)?;
    out.extend_from_slice(bytes)
}

fn cbor_write_text(out: &mut Ctap2Buf, text: &str) -> Result<(), CtapHidError> {
    cbor_write_head(out, 3, text.len() as u64)?;
    out.extend_from_slice(text.as_bytes())
}

fn cbor_write_bool(out: &mut Ctap2Buf, val: bool) -> Result<(), CtapHidError> {
    out.push(if val { 0xF5 } else { 0xF4 })
}

struct CborCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> CborCursor<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read_byte(&mut self) -> Result<u8, CtapHidError> {
        let b = *self.data.get(self.pos).ok_or(CtapHidError::InvalidLen)?;
        self.pos += 1;
        Ok(b)
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], CtapHidError> {
        let end = self.pos.checked_add(len).ok_or(CtapHidError::InvalidLen)?;
        if end > self.data.len() {
            return Err(CtapHidError::InvalidLen);
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_head(&mut self) -> Result<(u8, u64), CtapHidError> {
        let initial = self.read_byte()?;
        let major = initial >> 5;
        let info = initial & 0x1F;
        let val = match info {
            0..=23 => info as u64,
            24 => self.read_byte()? as u64,
            25 => {
                let s = self.read_slice(2)?;
                u16::from_be_bytes([s[0], s[1]]) as u64
            }
            26 => {
                let s = self.read_slice(4)?;
                u32::from_be_bytes([s[0], s[1], s[2], s[3]]) as u64
            }
            27 => {
                let s = self.read_slice(8)?;
                u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
            }
            _ => return Err(CtapHidError::InvalidPar),
        };
        Ok((major, val))
    }

    fn read_uint(&mut self) -> Result<u64, CtapHidError> {
        let (major, val) = self.read_head()?;
        if major != 0 {
            return Err(CtapHidError::InvalidPar);
        }
        Ok(val)
    }

    fn read_bytes(&mut self) -> Result<&'a [u8], CtapHidError> {
        let (major, len) = self.read_head()?;
        if major != 2 {
            return Err(CtapHidError::InvalidPar);
        }
        self.read_slice(len as usize)
    }

    fn read_text(&mut self) -> Result<&'a str, CtapHidError> {
        let (major, len) = self.read_head()?;
        if major != 3 {
            return Err(CtapHidError::InvalidPar);
        }
        let raw = self.read_slice(len as usize)?;
        core::str::from_utf8(raw).map_err(|_| CtapHidError::InvalidPar)
    }

    fn read_bool(&mut self) -> Result<bool, CtapHidError> {
        match self.read_byte()? {
            0xF4 => Ok(false),
            0xF5 => Ok(true),
            _ => Err(CtapHidError::InvalidPar),
        }
    }

    fn skip_value(&mut self, depth: usize) -> Result<(), CtapHidError> {
        if depth > 16 {
            return Err(CtapHidError::InvalidPar);
        }
        let (major, val) = self.read_head()?;
        match major {
            0 | 1 | 7 => Ok(()),
            2 | 3 => {
                self.read_slice(val as usize)?;
                Ok(())
            }
            4 => {
                for _ in 0..val {
                    self.skip_value(depth + 1)?;
                }
                Ok(())
            }
            5 => {
                for _ in 0..val {
                    self.skip_value(depth + 1)?;
                    self.skip_value(depth + 1)?;
                }
                Ok(())
            }
            6 => self.skip_value(depth + 1),
            _ => Err(CtapHidError::InvalidPar),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctaphid_init_nonce_exchange_and_cid_binding() {
        let mut codec = CtapHidCodec::default();
        assert_eq!(codec.bound_cid(), None);

        let nonce = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        let req_pkt = codec.build_init_request(nonce).unwrap();
        assert_eq!(&req_pkt[0..4], &BROADCAST_CID.to_be_bytes());
        assert_eq!(req_pkt[4], CtapHidCmd::Init.to_wire());
        assert_eq!(u16::from_be_bytes([req_pkt[5], req_pkt[6]]), 8);
        assert_eq!(&req_pkt[7..15], &nonce);

        // Authenticator allocates CID 0x0102_0304 with CBOR + WINK capabilities.
        let allocated_cid = 0x0102_0304;
        let resp_pkt = CtapHidCodec::build_init_response(
            nonce,
            allocated_cid,
            CAPABILITY_CBOR | CAPABILITY_WINK,
        )
        .unwrap();

        let ev = codec.feed_packet(&resp_pkt, 10).unwrap();
        let msg = match ev {
            CtapHidEvent::Message(m) => m,
            other => panic!("expected init response message, got {:?}", other),
        };
        assert_eq!(msg.cid, BROADCAST_CID);
        assert_eq!(msg.cmd, CtapHidCmd::Init);

        let init_resp = codec.handle_init_response(&msg).unwrap();
        assert_eq!(init_resp.nonce, nonce);
        assert_eq!(init_resp.channel_id, allocated_cid);
        assert_eq!(init_resp.protocol_version, CTAPHID_PROTOCOL_VERSION);
        assert!(init_resp.supports_cbor());
        assert!(init_resp.supports_wink());
        assert_eq!(codec.bound_cid(), Some(allocated_cid));
    }

    #[test]
    fn ctaphid_init_rejects_mismatched_nonce() {
        let mut codec = CtapHidCodec::default();
        let _ = codec.build_init_request([1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        let bad_resp = CtapHidCodec::build_init_response(
            [9, 9, 9, 9, 9, 9, 9, 9],
            0x0000_0042,
            CAPABILITY_CBOR,
        )
        .unwrap();

        let CtapHidEvent::Message(msg) = codec.feed_packet(&bad_resp, 20).unwrap() else {
            panic!("expected message");
        };
        assert_eq!(codec.handle_init_response(&msg), Err(CtapHidError::InvalidPar));
        assert_eq!(codec.bound_cid(), None);
    }

    #[test]
    fn multipacket_fragment_and_reassemble_round_trip_over_150_bytes() {
        let mut codec = CtapHidCodec::default();
        let cid = 0xCAFE_BABEu32;
        codec.bind_cid(cid).unwrap();

        // 240-byte payload: 57 (INIT) + 59 (CONT 0) + 59 (CONT 1) + 59 (CONT 2) + 6 (CONT 3) = 5 packets.
        let payload: Vec<u8> = (0u8..240).map(|i| i.wrapping_mul(3).wrapping_add(7)).collect();
        let iter = CtapHidCodec::fragment_message(cid, CtapHidCmd::Cbor, &payload).unwrap();
        assert_eq!(iter.packet_count(), 5);
        let packets: Vec<[u8; PACKET_SIZE]> = iter.collect();
        assert_eq!(packets.len(), 5);
        assert_eq!(packets[0][4], CtapHidCmd::Cbor.to_wire());
        assert_eq!(packets[1][4], 0);
        assert_eq!(packets[2][4], 1);
        assert_eq!(packets[3][4], 2);
        assert_eq!(packets[4][4], 3);
        // Trailing padding bytes in the final packet must be zeroed.
        assert!(packets[4][5 + 6..].iter().all(|&b| b == 0));

        for (idx, pkt) in packets.iter().enumerate() {
            let ev = codec.feed_packet(pkt, 100 + idx as u64 * 10).unwrap();
            if idx + 1 < packets.len() {
                assert_eq!(ev, CtapHidEvent::Incomplete);
                assert!(codec.has_pending_rx());
            } else {
                assert!(!codec.has_pending_rx());
                let CtapHidEvent::Message(msg) = ev else {
                    panic!("expected reassembled message");
                };
                assert_eq!(msg.cid, cid);
                assert_eq!(msg.cmd, CtapHidCmd::Cbor);
                assert_eq!(msg.payload(), payload.as_slice());
            }
        }
    }

    #[test]
    fn rejects_out_of_sequence_continuation_packets() {
        let mut codec = CtapHidCodec::default();
        let cid = 0x0A0B_0C0D;
        codec.bind_cid(cid).unwrap();

        let payload = [0xABu8; 180];
        let packets: Vec<[u8; PACKET_SIZE]> =
            CtapHidCodec::fragment_message(cid, CtapHidCmd::Ping, &payload)
                .unwrap()
                .collect();
        assert_eq!(packets.len(), 4);

        assert_eq!(codec.feed_packet(&packets[0], 100), Ok(CtapHidEvent::Incomplete));
        // Skip CONT seq 0 and feed CONT seq 1 -> InvalidSeq, resets rx state.
        assert_eq!(codec.feed_packet(&packets[2], 110), Err(CtapHidError::InvalidSeq));
        assert!(!codec.has_pending_rx());

        // Stray CONT packet with no active INIT -> InvalidSeq.
        assert_eq!(codec.feed_packet(&packets[1], 120), Err(CtapHidError::InvalidSeq));
    }

    #[test]
    fn rejects_bad_cid_length_overflow_and_timeout() {
        let mut codec = CtapHidCodec::new(500);
        let cid = 0x1234_5678;
        codec.bind_cid(cid).unwrap();

        // Invalid CID 0 on fragment and receive.
        assert!(matches!(
            CtapHidCodec::fragment_message(INVALID_CID, CtapHidCmd::Ping, b"hi"),
            Err(CtapHidError::InvalidChannel)
        ));
        let zero_pkt = [0u8; PACKET_SIZE];
        assert_eq!(codec.feed_packet(&zero_pkt, 0), Err(CtapHidError::InvalidChannel));

        // Wrong CID packet rejected when codec is bound to `cid`.
        let wrong_cid_pkt =
            CtapHidCodec::fragment_message(0x9999_9999, CtapHidCmd::Ping, b"nope")
                .unwrap()
                .next()
                .unwrap();
        assert_eq!(
            codec.feed_packet(&wrong_cid_pkt, 10),
            Err(CtapHidError::InvalidChannel)
        );

        // Length overflow (> 7609 bytes) rejected both on fragment and on wire.
        let oversized = vec![0u8; MAX_PAYLOAD_LEN + 1];
        assert!(matches!(
            CtapHidCodec::fragment_message(cid, CtapHidCmd::Cbor, &oversized),
            Err(CtapHidError::InvalidLen)
        ));
        let mut bad_len_pkt = [0u8; PACKET_SIZE];
        bad_len_pkt[0..4].copy_from_slice(&cid.to_be_bytes());
        bad_len_pkt[4] = CtapHidCmd::Cbor.to_wire();
        bad_len_pkt[5..7].copy_from_slice(&((MAX_PAYLOAD_LEN + 1) as u16).to_be_bytes());
        assert_eq!(codec.feed_packet(&bad_len_pkt, 20), Err(CtapHidError::InvalidLen));

        // Continuation timeout (> 500 ms) rejected with MsgTimeout.
        let payload = [0x55u8; 100];
        let pkts: Vec<[u8; PACKET_SIZE]> =
            CtapHidCodec::fragment_message(cid, CtapHidCmd::Cbor, &payload)
                .unwrap()
                .collect();
        assert_eq!(codec.feed_packet(&pkts[0], 1000), Ok(CtapHidEvent::Incomplete));
        assert_eq!(codec.feed_packet(&pkts[1], 1600), Err(CtapHidError::MsgTimeout));
        assert!(!codec.has_pending_rx());
    }

    #[test]
    fn keepalive_processing_and_up_needed_handling() {
        let mut codec = CtapHidCodec::default();
        let cid = 0x5566_7788;
        codec.bind_cid(cid).unwrap();

        let ka_proc = CtapHidCodec::fragment_message(
            cid,
            CtapHidCmd::Keepalive,
            &[KeepaliveStatus::Processing as u8],
        )
        .unwrap()
        .next()
        .unwrap();
        let ka_up = CtapHidCodec::fragment_message(
            cid,
            CtapHidCmd::Keepalive,
            &[KeepaliveStatus::UpNeeded as u8],
        )
        .unwrap()
        .next()
        .unwrap();

        assert_eq!(
            codec.feed_packet(&ka_proc, 50),
            Ok(CtapHidEvent::Keepalive {
                cid,
                status: KeepaliveStatus::Processing,
            })
        );
        assert!(!codec.is_waiting_for_user_presence());

        assert_eq!(
            codec.feed_packet(&ka_up, 150),
            Ok(CtapHidEvent::Keepalive {
                cid,
                status: KeepaliveStatus::UpNeeded,
            })
        );
        assert!(codec.is_waiting_for_user_presence());
        assert_eq!(codec.up_needed_events(), 1);

        // Once the final CTAPHID_CBOR response arrives, UP-needed state clears.
        let cbor_ok = CtapHidCodec::fragment_message(cid, CtapHidCmd::Cbor, &[0x00, 0xA0])
            .unwrap()
            .next()
            .unwrap();
        let ev = codec.feed_packet(&cbor_ok, 300).unwrap();
        assert!(matches!(ev, CtapHidEvent::Message(_)));
        assert!(!codec.is_waiting_for_user_presence());
        assert_eq!(codec.last_keepalive(), None);
    }

    #[test]
    fn ctap2_get_info_make_credential_get_assertion_and_client_pin_framing() {
        let mut codec = CtapHidCodec::default();
        let cid = 0x2026_1202;
        codec.bind_cid(cid).unwrap();

        // 1. AuthenticatorGetInfo (0x04)
        let get_info = encode_get_info();
        assert_eq!(get_info.as_slice(), &[0x04]);
        assert_eq!(codec.fragment_cbor(get_info.as_slice()).unwrap().packet_count(), 1);

        // Simulated AuthenticatorGetInfo CBOR response:
        // { 1: ["FIDO_2_0", "FIDO_2_1"], 3: h'00..0f', 4: {"rk": true, "clientPin": true}, 5: 1200, 6: [2, 1] }
        let mut gi_resp = Ctap2Buf::new();
        gi_resp.push(Ctap2Status::Ok.to_raw()).unwrap();
        cbor_write_head(&mut gi_resp, 5, 5).unwrap();
        cbor_write_uint(&mut gi_resp, 1).unwrap();
        cbor_write_head(&mut gi_resp, 4, 2).unwrap();
        cbor_write_text(&mut gi_resp, "FIDO_2_0").unwrap();
        cbor_write_text(&mut gi_resp, "FIDO_2_1").unwrap();
        cbor_write_uint(&mut gi_resp, 3).unwrap();
        let aaguid: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        cbor_write_bytes(&mut gi_resp, &aaguid).unwrap();
        cbor_write_uint(&mut gi_resp, 4).unwrap();
        cbor_write_head(&mut gi_resp, 5, 2).unwrap();
        cbor_write_text(&mut gi_resp, "rk").unwrap();
        cbor_write_bool(&mut gi_resp, true).unwrap();
        cbor_write_text(&mut gi_resp, "clientPin").unwrap();
        cbor_write_bool(&mut gi_resp, true).unwrap();
        cbor_write_uint(&mut gi_resp, 5).unwrap();
        cbor_write_uint(&mut gi_resp, 1200).unwrap();
        cbor_write_uint(&mut gi_resp, 6).unwrap();
        cbor_write_head(&mut gi_resp, 4, 2).unwrap();
        cbor_write_uint(&mut gi_resp, 2).unwrap();
        cbor_write_uint(&mut gi_resp, 1).unwrap();

        let decoded_resp = decode_ctap2_response(gi_resp.as_slice()).unwrap();
        assert_eq!(decoded_resp.status, Ctap2Status::Ok);
        let summary = parse_get_info_cbor(decoded_resp.cbor_data).unwrap();
        assert_eq!(summary.versions(), &["FIDO_2_0", "FIDO_2_1"]);
        assert_eq!(summary.aaguid, Some(aaguid));
        assert_eq!(summary.max_msg_size, Some(1200));
        assert_eq!(summary.pin_uv_auth_protocols(), &[2, 1]);
        assert_eq!(summary.supports_rk, Some(true));
        assert_eq!(summary.client_pin_set, Some(true));

        // 2. MakeCredential (0x01) framed across multiple 64-byte HID packets.
        let mc_req = MakeCredentialRequest {
            client_data_hash: [0x33; 32],
            rp: RelyingParty {
                id: "passkeys.example.org",
                name: Some("Example Passkeys"),
            },
            user: UserEntity {
                id: b"user-handle-0011223344556677",
                name: Some("alice@example.org"),
                display_name: Some("Alice"),
            },
            pub_key_cred_algs: &[COSE_ALG_ES256, COSE_ALG_EDDSA, COSE_ALG_RS256],
            resident_key: true,
            user_verification: Some(true),
            pin_uv_auth_param: Some(&[0xAA; 16]),
            pin_uv_auth_protocol: Some(2),
        };
        let mc_buf = encode_make_credential(&mc_req).unwrap();
        assert_eq!(mc_buf.as_slice()[0], Ctap2Command::MakeCredential as u8);
        assert!(mc_buf.len() > 150, "MakeCredential CBOR should span >150 bytes");

        let mc_pkts: Vec<[u8; PACKET_SIZE]> =
            codec.fragment_cbor(mc_buf.as_slice()).unwrap().collect();
        assert!(mc_pkts.len() >= 3);
        let mut last = CtapHidEvent::Incomplete;
        for (i, p) in mc_pkts.iter().enumerate() {
            last = codec.feed_packet(p, 500 + i as u64).unwrap();
        }
        let CtapHidEvent::Message(msg) = last else {
            panic!("expected reassembled MakeCredential CBOR message");
        };
        assert_eq!(msg.cid, cid);
        assert_eq!(msg.cmd, CtapHidCmd::Cbor);
        assert_eq!(msg.payload(), mc_buf.as_slice());

        // 3. GetAssertion (0x02)
        let cred_id = [0xDEu8; 32];
        let ga_req = GetAssertionRequest {
            rp_id: "passkeys.example.org",
            client_data_hash: [0x44; 32],
            allow_credential_ids: &[&cred_id],
            user_presence: Some(true),
            user_verification: Some(false),
            pin_uv_auth_param: None,
            pin_uv_auth_protocol: None,
        };
        let ga_buf = encode_get_assertion(&ga_req).unwrap();
        assert_eq!(ga_buf.as_slice()[0], Ctap2Command::GetAssertion as u8);
        assert!(codec.fragment_cbor(ga_buf.as_slice()).unwrap().packet_count() >= 2);

        // 4. ClientPin (0x06)
        let cp_req = ClientPinRequest {
            pin_uv_auth_protocol: 2,
            sub_command: ClientPinSubCommand::GetPinRetries,
            pin_hash_enc: None,
            permissions: None,
            rp_id: None,
        };
        let cp_buf = encode_client_pin(&cp_req).unwrap();
        assert_eq!(cp_buf.as_slice(), &[0x06, 0xA2, 0x01, 0x02, 0x02, 0x01]);
    }

    #[test]
    fn remote_error_and_channel_busy_handling() {
        let mut codec = CtapHidCodec::default();
        let cid = 0x7777_8888;
        codec.bind_cid(cid).unwrap();

        let err_pkt = CtapHidCodec::fragment_message(
            cid,
            CtapHidCmd::Error,
            &[CtapHidError::ChannelBusy as u8],
        )
        .unwrap()
        .next()
        .unwrap();
        assert_eq!(
            codec.feed_packet(&err_pkt, 10),
            Ok(CtapHidEvent::RemoteError {
                cid,
                code: CtapHidError::ChannelBusy,
            })
        );
    }
}
