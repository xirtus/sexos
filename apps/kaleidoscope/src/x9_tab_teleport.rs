// SPDX-License-Identifier: GPL-3.0-only
//! X9 Tab Teleportation & Remote WebGPU Offload (`SXTP` v1 over `SXP9`) (`#![no_std]` + `alloc`).
//!
//! Enables Kaleidoscope to teleport live browser tabs across Collar-trusted SexOS
//! X9 peer nodes without losing SPA navigation history, scroll offsets, form drafts,
//! or active video playback timestamps (`media_pts_us`), and to offload heavy
//! WebGPU / Three.js rendering to a higher-powered peer at up to 240 Hz with
//! automatic local fallback if the peer link degrades.
//!
//! # Architecture
//! - **Deterministic `SXTP` v1 Wire Protocol** ([`TeleportPacket`],
//!   [`encode_teleport_packet`], [`decode_teleport_packet`]): big-endian binary
//!   framing with magic `b"SXTP"`, payload size cap ([`MAX_TELEPORT_BYTES`]), and
//!   a FIPS 180-4 SHA-256 integrity trailer.
//! - **Collar-Gated Coordinator** ([`TabTeleportCoordinator`], [`TrustedPeerNode`],
//!   [`TeleportState`]): enforces explicit Collar peer trust and consent before
//!   exporting or importing tab state, strips `HttpOnly` cookies and `Password`
//!   credentials unless `include_encrypted_session == true` on a mutually attested
//!   peer, and rejects duplicate/stale `sequence_no` packets for replay protection.
//! - **Remote WebGPU Offload** ([`RemoteGpuOffloadSession`]): negotiates target
//!   refresh rate (60 / 120 / 240 Hz), resolution, and bandwidth cap, tracks
//!   remote frame latency, and performs graceful fallback to [`WebGpuOffloadMode::Local`]
//!   when the peer heartbeat exceeds [`REMOTE_GPU_HEARTBEAT_TIMEOUT_MS`] (`500 ms`).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Magic header for `SXTP` (SexOS X9 Tab Teleport Protocol) packets.
pub const SXTP_MAGIC: [u8; 4] = *b"SXTP";
/// Wire protocol version 1.
pub const SXTP_VERSION_V1: u8 = 1;
/// Fixed header length in bytes before variable-length sections.
pub const SXTP_HEADER_BYTES: usize = 58;
/// FIPS 180-4 SHA-256 trailer length in bytes.
pub const SXTP_DIGEST_BYTES: usize = 32;
/// Minimum possible valid `SXTP` v1 packet size (header + empty variable counts + digest).
pub const SXTP_MIN_PACKET_BYTES: usize = SXTP_HEADER_BYTES + 14 + SXTP_DIGEST_BYTES;
/// Maximum permitted `SXTP` v1 packet size (256 KiB).
pub const MAX_TELEPORT_BYTES: usize = 256 * 1024;
/// Maximum number of SPA history entries carried in a single teleport packet.
pub const MAX_HISTORY_ENTRIES: usize = 256;
/// Maximum number of form draft entries carried in a single teleport packet.
pub const MAX_FORM_DRAFT_ENTRIES: usize = 512;
/// Maximum number of cookies carried in a single teleport packet.
pub const MAX_COOKIE_ENTRIES: usize = 256;
/// Default heartbeat timeout (in milliseconds) before remote WebGPU offload
/// gracefully falls back to local rendering.
pub const REMOTE_GPU_HEARTBEAT_TIMEOUT_MS: u64 = 500;
/// Maximum supported remote WebGPU offload refresh rate in Hz.
pub const MAX_REMOTE_GPU_REFRESH_HZ: u16 = 240;

const FLAG_HAS_MEDIA_PTS: u8 = 0x01;
const FLAG_MEDIA_PLAYING: u8 = 0x02;
const FLAG_REMOTE_WEBGPU_240HZ: u8 = 0x04;
const FLAG_ENCRYPTED_SESSION: u8 = 0x08;
const KNOWN_FLAGS_MASK: u8 =
    FLAG_HAS_MEDIA_PTS | FLAG_MEDIA_PLAYING | FLAG_REMOTE_WEBGPU_240HZ | FLAG_ENCRYPTED_SESSION;

const COOKIE_FLAG_HTTP_ONLY: u8 = 0x01;
const COOKIE_FLAG_SECURE: u8 = 0x02;

/// Rendering execution mode for a teleported or offloaded tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebGpuOffloadMode {
    /// Render locally on this node's GPU/software backend.
    Local,
    /// Stream remote WebGPU / Three.js frames from a peer node (up to 240 Hz).
    RemoteGpuStream240Hz,
}

/// Classification of a captured HTML form field draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormFieldKind {
    Text,
    TextArea,
    Select,
    Checkbox,
    /// Sensitive credential input; never exported in plaintext.
    Password,
}

impl FormFieldKind {
    const fn to_wire(self) -> u8 {
        match self {
            Self::Text => 0,
            Self::TextArea => 1,
            Self::Select => 2,
            Self::Checkbox => 3,
            Self::Password => 4,
        }
    }

    const fn from_wire(tag: u8) -> Result<Self, TeleportError> {
        match tag {
            0 => Ok(Self::Text),
            1 => Ok(Self::TextArea),
            2 => Ok(Self::Select),
            3 => Ok(Self::Checkbox),
            4 => Ok(Self::Password),
            _ => Err(TeleportError::MalformedPayload("invalid form field kind")),
        }
    }
}

/// Captured form draft entry for seamless tab teleportation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormDraftEntry {
    pub field_name: String,
    pub kind: FormFieldKind,
    pub value: String,
}

/// Cookie `SameSite` policy attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameSitePolicy {
    Strict,
    Lax,
    None,
}

impl SameSitePolicy {
    const fn to_bits(self) -> u8 {
        match self {
            Self::Strict => 0,
            Self::Lax => 1,
            Self::None => 2,
        }
    }

    const fn from_bits(bits: u8) -> Result<Self, TeleportError> {
        match bits {
            0 => Ok(Self::Strict),
            1 => Ok(Self::Lax),
            2 => Ok(Self::None),
            _ => Err(TeleportError::MalformedPayload("invalid SameSite policy")),
        }
    }
}

/// Cookie record associated with a tab origin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeleportCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub http_only: bool,
    pub secure: bool,
    pub same_site: SameSitePolicy,
}

/// Negotiated or requested remote WebGPU stream parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteGpuStreamConfig {
    pub target_refresh_hz: u16,
    pub width: u32,
    pub height: u32,
    pub bandwidth_cap_kbps: u32,
}

impl RemoteGpuStreamConfig {
    pub const fn default_local() -> Self {
        Self {
            target_refresh_hz: 60,
            width: 1920,
            height: 1080,
            bandwidth_cap_kbps: 0,
        }
    }
}

/// Reason a remote WebGPU offload session fell back to local rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FallbackReason {
    HeartbeatTimeout { elapsed_ms: u64 },
    PeerPruned,
    ManualHotswapToLocal,
}

/// Errors produced by `SXTP` v1 wire encoding/decoding or Collar teleport policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeleportError {
    InvalidMagic,
    UnsupportedVersion(u8),
    IntegrityDigestMismatch,
    PacketTooSmall,
    PayloadTooLarge { size: usize, max: usize },
    MalformedPayload(&'static str),
    TrailingBytes(usize),
    InvalidHistoryIndex { index: u32, len: usize },
    ZeroSequenceNumber,
    UnknownPeer,
    UntrustedPeer,
    CollarConsentRequired,
    UnattestedPeerForSensitiveSession,
    ReplayDetected { received: u64, last_accepted: u64 },
    PeerNotGpuCapable,
    UnsupportedRefreshRate(u16),
    InvalidResolution { width: u32, height: u32 },
    InvalidBandwidthCap,
    NoActiveOffloadSession,
}

/// Deterministic `SXTP` v1 wire packet carrying live tab state across `SXP9`.
#[derive(Clone, Debug, PartialEq)]
pub struct TeleportPacket {
    pub tab_id: u64,
    pub origin: String,
    pub current_url: String,
    pub history_stack: Vec<String>,
    pub history_index: u32,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub form_draft_snapshot: Vec<FormDraftEntry>,
    pub cookies: Vec<TeleportCookie>,
    pub media_pts_us: Option<u64>,
    pub media_playing: bool,
    pub webgpu_offload_mode: WebGpuOffloadMode,
    pub offload_config: RemoteGpuStreamConfig,
    pub sequence_no: u64,
    pub encrypted_session_present: bool,
    pub encrypted_session_blob: Vec<u8>,
    pub sha256_digest: [u8; 32],
}

/// Live tab snapshot supplied by Kaleidoscope to the teleport coordinator.
#[derive(Clone, Debug, PartialEq)]
pub struct TabStateSnapshot {
    pub tab_id: u64,
    pub origin: String,
    pub current_url: String,
    pub history_stack: Vec<String>,
    pub history_index: u32,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub form_draft_snapshot: Vec<FormDraftEntry>,
    pub cookies: Vec<TeleportCookie>,
    pub media_pts_us: Option<u64>,
    pub media_playing: bool,
    pub webgpu_offload_mode: WebGpuOffloadMode,
}

/// Export options controlled by the user and Collar policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TeleportExportOptions {
    /// Must be `true` AND the target peer must be mutually attested before
    /// `HttpOnly` cookies or `Password` credentials may be encrypted and sent.
    pub include_encrypted_session: bool,
    pub webgpu_offload_mode: WebGpuOffloadMode,
    pub offload_config: RemoteGpuStreamConfig,
}

impl Default for TeleportExportOptions {
    fn default() -> Self {
        Self {
            include_encrypted_session: false,
            webgpu_offload_mode: WebGpuOffloadMode::Local,
            offload_config: RemoteGpuStreamConfig::default_local(),
        }
    }
}

/// Collar-managed X9 peer node descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedPeerNode {
    pub peer_id: [u8; 16],
    pub display_name: String,
    pub sxp9_endpoint: String,
    pub collar_trusted: bool,
    pub mutually_attested: bool,
    pub attestation_fingerprint: [u8; 32],
    pub consent_granted: bool,
    pub gpu_offload_capable: bool,
    pub max_remote_refresh_hz: u16,
    pub max_bandwidth_kbps: u32,
}

impl TrustedPeerNode {
    /// Deterministic helper to build a 16-byte X9 peer ID from a `u64` tag.
    pub const fn peer_id_from_u64(id: u64) -> [u8; 16] {
        let b = id.to_be_bytes();
        [
            0x53, 0x58, 0x50, 0x39, 0x00, 0x00, 0x00, 0x00, b[0], b[1], b[2], b[3], b[4], b[5],
            b[6], b[7],
        ]
    }

    /// Returns `true` when this peer satisfies Collar trust, consent, and mutual attestation.
    pub const fn is_mutually_attested_trusted(&self) -> bool {
        self.collar_trusted && self.consent_granted && self.mutually_attested
    }
}

/// Lifecycle state tracked by [`TabTeleportCoordinator`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeleportState {
    Idle,
    AwaitingCollarConsent {
        tab_id: u64,
        peer_id: [u8; 16],
    },
    Teleported {
        tab_id: u64,
        peer_id: [u8; 16],
        sequence_no: u64,
    },
    RemoteOffloadActive {
        tab_id: u64,
        peer_id: [u8; 16],
        negotiated_hz: u16,
    },
    FallbackLocal {
        tab_id: u64,
        reason: FallbackReason,
    },
    Rejected {
        reason: TeleportError,
    },
}

/// Active remote WebGPU / Three.js offload session with heartbeat monitoring
/// and automatic local rendering fallback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteGpuOffloadSession {
    pub tab_id: u64,
    pub peer_id: [u8; 16],
    pub mode: WebGpuOffloadMode,
    pub negotiated_refresh_hz: u16,
    pub width: u32,
    pub height: u32,
    pub negotiated_bandwidth_kbps: u32,
    pub heartbeat_timeout_ms: u64,
    pub last_heartbeat_ms: u64,
    pub last_frame_latency_us: u64,
    pub ema_frame_latency_us: u64,
    pub peak_frame_latency_us: u64,
    pub frames_presented: u64,
    pub dropped_frames: u64,
    pub active: bool,
    pub fallback_reason: Option<FallbackReason>,
}

impl RemoteGpuOffloadSession {
    /// Negotiates a new remote WebGPU offload session against a Collar-trusted peer.
    pub fn negotiate(
        tab_id: u64,
        peer: &TrustedPeerNode,
        requested: RemoteGpuStreamConfig,
        now_ms: u64,
    ) -> Result<Self, TeleportError> {
        if !peer.collar_trusted {
            return Err(TeleportError::UntrustedPeer);
        }
        if !peer.consent_granted {
            return Err(TeleportError::CollarConsentRequired);
        }
        if !peer.gpu_offload_capable {
            return Err(TeleportError::PeerNotGpuCapable);
        }
        if requested.width == 0
            || requested.height == 0
            || requested.width > 7680
            || requested.height > 4320
        {
            return Err(TeleportError::InvalidResolution {
                width: requested.width,
                height: requested.height,
            });
        }
        if requested.bandwidth_cap_kbps == 0 || peer.max_bandwidth_kbps == 0 {
            return Err(TeleportError::InvalidBandwidthCap);
        }

        let negotiated_hz = negotiate_refresh_tier(
            requested.target_refresh_hz,
            peer.max_remote_refresh_hz.min(MAX_REMOTE_GPU_REFRESH_HZ),
        )?;
        let negotiated_bandwidth_kbps = requested.bandwidth_cap_kbps.min(peer.max_bandwidth_kbps);

        Ok(Self {
            tab_id,
            peer_id: peer.peer_id,
            mode: WebGpuOffloadMode::RemoteGpuStream240Hz,
            negotiated_refresh_hz: negotiated_hz,
            width: requested.width,
            height: requested.height,
            negotiated_bandwidth_kbps,
            heartbeat_timeout_ms: REMOTE_GPU_HEARTBEAT_TIMEOUT_MS,
            last_heartbeat_ms: now_ms,
            last_frame_latency_us: 0,
            ema_frame_latency_us: 0,
            peak_frame_latency_us: 0,
            frames_presented: 0,
            dropped_frames: 0,
            active: true,
            fallback_reason: None,
        })
    }

    /// Records a successfully received remote WebGPU frame and refreshes the link heartbeat.
    pub fn record_remote_frame(&mut self, now_ms: u64, frame_latency_us: u64) {
        if !self.active {
            return;
        }
        if now_ms > self.last_heartbeat_ms {
            self.last_heartbeat_ms = now_ms;
        }
        self.last_frame_latency_us = frame_latency_us;
        if self.frames_presented == 0 {
            self.ema_frame_latency_us = frame_latency_us;
        } else {
            // Integer 1/4 EWMA smoothing without floating-point drift.
            self.ema_frame_latency_us =
                (self.ema_frame_latency_us * 3 + frame_latency_us) / 4;
        }
        if frame_latency_us > self.peak_frame_latency_us {
            self.peak_frame_latency_us = frame_latency_us;
        }
        self.frames_presented = self.frames_presented.saturating_add(1);
    }

    /// Records a dropped remote frame without falling back immediately.
    pub fn record_dropped_frame(&mut self) {
        if self.active {
            self.dropped_frames = self.dropped_frames.saturating_add(1);
        }
    }

    /// Refreshes the peer keepalive heartbeat timestamp.
    pub fn record_heartbeat(&mut self, now_ms: u64) {
        if self.active && now_ms > self.last_heartbeat_ms {
            self.last_heartbeat_ms = now_ms;
        }
    }

    /// Evaluates link health at `now_ms`. If the peer link has been silent for
    /// strictly more than `heartbeat_timeout_ms` (`> 500 ms`), gracefully falls
    /// back to [`WebGpuOffloadMode::Local`].
    pub fn check_link_health(&mut self, now_ms: u64) -> WebGpuOffloadMode {
        if !self.active {
            return self.mode;
        }
        let elapsed_ms = now_ms.saturating_sub(self.last_heartbeat_ms);
        if elapsed_ms > self.heartbeat_timeout_ms {
            self.trigger_fallback(FallbackReason::HeartbeatTimeout { elapsed_ms });
        }
        self.mode
    }

    /// Explicitly hotswaps the session back to local rendering.
    pub fn hotswap_to_local(&mut self, reason: FallbackReason) {
        self.trigger_fallback(reason);
    }

    fn trigger_fallback(&mut self, reason: FallbackReason) {
        self.active = false;
        self.mode = WebGpuOffloadMode::Local;
        self.fallback_reason = Some(reason);
    }
}

/// Restored tab state returned by [`TabTeleportCoordinator::import_tab_packet`].
#[derive(Clone, Debug, PartialEq)]
pub struct RestoredTabState {
    pub snapshot: TabStateSnapshot,
    pub source_peer_id: [u8; 16],
    pub sequence_no: u64,
    pub encrypted_session_restored: bool,
    pub offload_session: Option<RemoteGpuOffloadSession>,
}

/// Collar-gated coordinator managing X9 tab teleportation, replay protection,
/// sensitive session gating, and remote WebGPU offload sessions.
#[derive(Clone, Debug)]
pub struct TabTeleportCoordinator {
    local_node_id: [u8; 16],
    local_attestation_key: [u8; 32],
    peers: BTreeMap<[u8; 16], TrustedPeerNode>,
    next_tx_sequence: u64,
    last_rx_sequence: BTreeMap<[u8; 16], u64>,
    offload_sessions: BTreeMap<u64, RemoteGpuOffloadSession>,
    state: TeleportState,
}

impl TabTeleportCoordinator {
    /// Creates a new coordinator bound to the local X9 node identity and attestation key.
    pub fn new(local_node_id: [u8; 16], local_attestation_key: [u8; 32]) -> Self {
        Self {
            local_node_id,
            local_attestation_key,
            peers: BTreeMap::new(),
            next_tx_sequence: 1,
            last_rx_sequence: BTreeMap::new(),
            offload_sessions: BTreeMap::new(),
            state: TeleportState::Idle,
        }
    }

    pub const fn local_node_id(&self) -> [u8; 16] {
        self.local_node_id
    }

    pub const fn state(&self) -> TeleportState {
        self.state
    }

    /// Grafts (registers or updates) a peer node into the Collar trust table.
    pub fn graft_peer(&mut self, peer: TrustedPeerNode) {
        self.peers.insert(peer.peer_id, peer);
    }

    /// Prunes (removes) a peer node from the Collar trust table and falls back
    /// any active remote WebGPU offload sessions hosted on that peer.
    pub fn prune_peer(&mut self, peer_id: &[u8; 16]) -> Option<TrustedPeerNode> {
        let removed = self.peers.remove(peer_id);
        for session in self.offload_sessions.values_mut() {
            if session.peer_id == *peer_id && session.active {
                session.hotswap_to_local(FallbackReason::PeerPruned);
                self.state = TeleportState::FallbackLocal {
                    tab_id: session.tab_id,
                    reason: FallbackReason::PeerPruned,
                };
            }
        }
        removed
    }

    pub fn peer(&self, peer_id: &[u8; 16]) -> Option<&TrustedPeerNode> {
        self.peers.get(peer_id)
    }

    pub fn offload_session(&self, tab_id: u64) -> Option<&RemoteGpuOffloadSession> {
        self.offload_sessions.get(&tab_id)
    }

    pub fn offload_session_mut(&mut self, tab_id: u64) -> Option<&mut RemoteGpuOffloadSession> {
        self.offload_sessions.get_mut(&tab_id)
    }

    /// Exports a live tab snapshot into a signed `SXTP` v1 wire packet for `peer_id`.
    ///
    /// Collar policy enforced:
    /// 1. Target peer must be grafted, `collar_trusted`, and `consent_granted`.
    /// 2. `HttpOnly` cookies and `Password` form drafts are stripped unless
    ///    `options.include_encrypted_session == true` on a mutually attested peer,
    ///    in which case they are encrypted into `encrypted_session_blob` and never
    ///    placed in the plaintext cookie/form lists.
    /// 3. Requesting `include_encrypted_session == true` for an unattested peer
    ///    fails closed with [`TeleportError::UnattestedPeerForSensitiveSession`].
    pub fn export_tab_packet(
        &mut self,
        peer_id: &[u8; 16],
        snapshot: &TabStateSnapshot,
        options: TeleportExportOptions,
    ) -> Result<Vec<u8>, TeleportError> {
        let peer = match self.peers.get(peer_id) {
            Some(p) => p.clone(),
            None => {
                self.state = TeleportState::Rejected {
                    reason: TeleportError::UnknownPeer,
                };
                return Err(TeleportError::UnknownPeer);
            }
        };

        if !peer.collar_trusted {
            self.state = TeleportState::Rejected {
                reason: TeleportError::UntrustedPeer,
            };
            return Err(TeleportError::UntrustedPeer);
        }

        if !peer.consent_granted {
            self.state = TeleportState::AwaitingCollarConsent {
                tab_id: snapshot.tab_id,
                peer_id: peer.peer_id,
            };
            return Err(TeleportError::CollarConsentRequired);
        }

        if options.include_encrypted_session && !peer.mutually_attested {
            self.state = TeleportState::Rejected {
                reason: TeleportError::UnattestedPeerForSensitiveSession,
            };
            return Err(TeleportError::UnattestedPeerForSensitiveSession);
        }

        let seq = self.next_tx_sequence;
        if seq == 0 {
            return Err(TeleportError::ZeroSequenceNumber);
        }

        // Partition public vs sensitive form drafts and cookies.
        let mut public_drafts = Vec::new();
        let mut sensitive_drafts = Vec::new();
        for draft in &snapshot.form_draft_snapshot {
            if draft.kind == FormFieldKind::Password {
                sensitive_drafts.push(draft.clone());
            } else {
                public_drafts.push(draft.clone());
            }
        }

        let mut public_cookies = Vec::new();
        let mut sensitive_cookies = Vec::new();
        for cookie in &snapshot.cookies {
            if cookie.http_only {
                sensitive_cookies.push(cookie.clone());
            } else {
                public_cookies.push(cookie.clone());
            }
        }

        let (encrypted_session_present, encrypted_session_blob) =
            if options.include_encrypted_session && peer.is_mutually_attested_trusted() {
                let plaintext = encode_sensitive_bundle(&sensitive_drafts, &sensitive_cookies)?;
                let key = derive_session_key(
                    &self.local_attestation_key,
                    &peer.attestation_fingerprint,
                    snapshot.tab_id,
                    seq,
                );
                let ciphertext = sha256_ctr_xor(&key, seq, &plaintext);
                (true, ciphertext)
            } else {
                (false, Vec::new())
            };

        let mut offload_config = options.offload_config;
        if options.webgpu_offload_mode == WebGpuOffloadMode::RemoteGpuStream240Hz {
            if !peer.gpu_offload_capable {
                self.state = TeleportState::Rejected {
                    reason: TeleportError::PeerNotGpuCapable,
                };
                return Err(TeleportError::PeerNotGpuCapable);
            }
            offload_config.target_refresh_hz = negotiate_refresh_tier(
                options.offload_config.target_refresh_hz,
                peer.max_remote_refresh_hz.min(MAX_REMOTE_GPU_REFRESH_HZ),
            )?;
            if options.offload_config.width == 0
                || options.offload_config.height == 0
                || options.offload_config.width > 7680
                || options.offload_config.height > 4320
            {
                return Err(TeleportError::InvalidResolution {
                    width: options.offload_config.width,
                    height: options.offload_config.height,
                });
            }
            if options.offload_config.bandwidth_cap_kbps == 0 || peer.max_bandwidth_kbps == 0 {
                return Err(TeleportError::InvalidBandwidthCap);
            }
            offload_config.bandwidth_cap_kbps = options
                .offload_config
                .bandwidth_cap_kbps
                .min(peer.max_bandwidth_kbps);
        }

        let packet = TeleportPacket {
            tab_id: snapshot.tab_id,
            origin: snapshot.origin.clone(),
            current_url: snapshot.current_url.clone(),
            history_stack: snapshot.history_stack.clone(),
            history_index: snapshot.history_index,
            scroll_x: sanitize_scroll(snapshot.scroll_x),
            scroll_y: sanitize_scroll(snapshot.scroll_y),
            form_draft_snapshot: public_drafts,
            cookies: public_cookies,
            media_pts_us: snapshot.media_pts_us,
            media_playing: snapshot.media_playing,
            webgpu_offload_mode: options.webgpu_offload_mode,
            offload_config,
            sequence_no: seq,
            encrypted_session_present,
            encrypted_session_blob,
            sha256_digest: [0u8; 32],
        };

        let wire = encode_teleport_packet(&packet)?;
        self.next_tx_sequence = self.next_tx_sequence.saturating_add(1);
        self.state = TeleportState::Teleported {
            tab_id: snapshot.tab_id,
            peer_id: peer.peer_id,
            sequence_no: seq,
        };
        Ok(wire)
    }

    /// Imports and verifies an incoming `SXTP` v1 wire packet from `sender_peer_id`.
    ///
    /// Enforces Collar peer trust/consent, FIPS 180-4 SHA-256 digest integrity,
    /// monotonic `sequence_no` replay protection, sensitive-session attestation
    /// gating, and optional remote WebGPU offload session setup.
    pub fn import_tab_packet(
        &mut self,
        sender_peer_id: &[u8; 16],
        wire_bytes: &[u8],
        now_ms: u64,
    ) -> Result<RestoredTabState, TeleportError> {
        let peer = match self.peers.get(sender_peer_id) {
            Some(p) => p.clone(),
            None => {
                self.state = TeleportState::Rejected {
                    reason: TeleportError::UnknownPeer,
                };
                return Err(TeleportError::UnknownPeer);
            }
        };

        if !peer.collar_trusted {
            self.state = TeleportState::Rejected {
                reason: TeleportError::UntrustedPeer,
            };
            return Err(TeleportError::UntrustedPeer);
        }

        if !peer.consent_granted {
            self.state = TeleportState::AwaitingCollarConsent {
                tab_id: 0,
                peer_id: peer.peer_id,
            };
            return Err(TeleportError::CollarConsentRequired);
        }

        let packet = decode_teleport_packet(wire_bytes)?;

        // Replay protection: strictly increasing sequence_no per peer.
        let last_accepted = self.last_rx_sequence.get(sender_peer_id).copied().unwrap_or(0);
        if packet.sequence_no <= last_accepted {
            let err = TeleportError::ReplayDetected {
                received: packet.sequence_no,
                last_accepted,
            };
            self.state = TeleportState::Rejected { reason: err };
            return Err(err);
        }

        // Defense-in-depth: never accept plaintext HttpOnly cookies or Password drafts
        // from unattested peers, nor encrypted session blobs without mutual attestation.
        let has_plaintext_sensitive = packet.cookies.iter().any(|c| c.http_only)
            || packet
                .form_draft_snapshot
                .iter()
                .any(|d| d.kind == FormFieldKind::Password);
        if (has_plaintext_sensitive || packet.encrypted_session_present)
            && !peer.is_mutually_attested_trusted()
        {
            let err = TeleportError::UnattestedPeerForSensitiveSession;
            self.state = TeleportState::Rejected { reason: err };
            return Err(err);
        }

        let mut merged_drafts = packet.form_draft_snapshot;
        let mut merged_cookies = packet.cookies;
        let mut encrypted_session_restored = false;

        if packet.encrypted_session_present {
            let key = derive_session_key(
                &peer.attestation_fingerprint,
                &self.local_attestation_key,
                packet.tab_id,
                packet.sequence_no,
            );
            let plaintext =
                sha256_ctr_xor(&key, packet.sequence_no, &packet.encrypted_session_blob);
            let (sens_drafts, sens_cookies) = decode_sensitive_bundle(&plaintext)?;
            merged_drafts.extend(sens_drafts);
            merged_cookies.extend(sens_cookies);
            encrypted_session_restored = true;
        }

        let offload_session =
            if packet.webgpu_offload_mode == WebGpuOffloadMode::RemoteGpuStream240Hz {
                let session = RemoteGpuOffloadSession::negotiate(
                    packet.tab_id,
                    &peer,
                    packet.offload_config,
                    now_ms,
                )?;
                let negotiated_hz = session.negotiated_refresh_hz;
                self.offload_sessions.insert(packet.tab_id, session.clone());
                self.state = TeleportState::RemoteOffloadActive {
                    tab_id: packet.tab_id,
                    peer_id: peer.peer_id,
                    negotiated_hz,
                };
                Some(session)
            } else {
                self.state = TeleportState::Teleported {
                    tab_id: packet.tab_id,
                    peer_id: peer.peer_id,
                    sequence_no: packet.sequence_no,
                };
                None
            };

        self.last_rx_sequence
            .insert(peer.peer_id, packet.sequence_no);

        Ok(RestoredTabState {
            snapshot: TabStateSnapshot {
                tab_id: packet.tab_id,
                origin: packet.origin,
                current_url: packet.current_url,
                history_stack: packet.history_stack,
                history_index: packet.history_index,
                scroll_x: packet.scroll_x,
                scroll_y: packet.scroll_y,
                form_draft_snapshot: merged_drafts,
                cookies: merged_cookies,
                media_pts_us: packet.media_pts_us,
                media_playing: packet.media_playing,
                webgpu_offload_mode: packet.webgpu_offload_mode,
            },
            source_peer_id: peer.peer_id,
            sequence_no: packet.sequence_no,
            encrypted_session_restored,
            offload_session,
        })
    }

    /// Starts a standalone remote WebGPU offload session for `tab_id` on `peer_id`.
    pub fn start_remote_gpu_offload(
        &mut self,
        tab_id: u64,
        peer_id: &[u8; 16],
        config: RemoteGpuStreamConfig,
        now_ms: u64,
    ) -> Result<&RemoteGpuOffloadSession, TeleportError> {
        let peer = self.peers.get(peer_id).ok_or(TeleportError::UnknownPeer)?;
        let session = RemoteGpuOffloadSession::negotiate(tab_id, peer, config, now_ms)?;
        let negotiated_hz = session.negotiated_refresh_hz;
        self.offload_sessions.insert(tab_id, session);
        self.state = TeleportState::RemoteOffloadActive {
            tab_id,
            peer_id: *peer_id,
            negotiated_hz,
        };
        Ok(self
            .offload_sessions
            .get(&tab_id)
            .expect("session just inserted"))
    }

    /// Checks link health for `tab_id`'s remote WebGPU offload session and updates
    /// coordinator state to [`TeleportState::FallbackLocal`] if a timeout occurs.
    pub fn tick_offload_health(
        &mut self,
        tab_id: u64,
        now_ms: u64,
    ) -> Result<WebGpuOffloadMode, TeleportError> {
        let session = self
            .offload_sessions
            .get_mut(&tab_id)
            .ok_or(TeleportError::NoActiveOffloadSession)?;
        let was_active = session.active;
        let mode = session.check_link_health(now_ms);
        if was_active && !session.active {
            if let Some(reason) = session.fallback_reason {
                self.state = TeleportState::FallbackLocal { tab_id, reason };
            }
        }
        Ok(mode)
    }
}

/// Encodes a [`TeleportPacket`] into a deterministic `SXTP` v1 binary buffer
/// terminated by a FIPS 180-4 SHA-256 integrity digest.
pub fn encode_teleport_packet(packet: &TeleportPacket) -> Result<Vec<u8>, TeleportError> {
    if packet.sequence_no == 0 {
        return Err(TeleportError::ZeroSequenceNumber);
    }
    if packet.history_stack.len() > MAX_HISTORY_ENTRIES {
        return Err(TeleportError::MalformedPayload("history_stack exceeds cap"));
    }
    if !packet.history_stack.is_empty()
        && (packet.history_index as usize) >= packet.history_stack.len()
    {
        return Err(TeleportError::InvalidHistoryIndex {
            index: packet.history_index,
            len: packet.history_stack.len(),
        });
    }
    if packet.history_stack.is_empty() && packet.history_index != 0 {
        return Err(TeleportError::InvalidHistoryIndex {
            index: packet.history_index,
            len: 0,
        });
    }
    if packet.form_draft_snapshot.len() > MAX_FORM_DRAFT_ENTRIES {
        return Err(TeleportError::MalformedPayload(
            "form_draft_snapshot exceeds cap",
        ));
    }
    if packet.cookies.len() > MAX_COOKIE_ENTRIES {
        return Err(TeleportError::MalformedPayload("cookies exceed cap"));
    }

    let mut flags: u8 = 0;
    if packet.media_pts_us.is_some() {
        flags |= FLAG_HAS_MEDIA_PTS;
    }
    if packet.media_playing {
        flags |= FLAG_MEDIA_PLAYING;
    }
    if packet.webgpu_offload_mode == WebGpuOffloadMode::RemoteGpuStream240Hz {
        flags |= FLAG_REMOTE_WEBGPU_240HZ;
    }
    if packet.encrypted_session_present {
        flags |= FLAG_ENCRYPTED_SESSION;
    }

    let mut buf = Vec::with_capacity(256);
    buf.extend_from_slice(&SXTP_MAGIC);
    buf.push(SXTP_VERSION_V1);
    buf.push(flags);
    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.extend_from_slice(&packet.tab_id.to_be_bytes());
    buf.extend_from_slice(&packet.sequence_no.to_be_bytes());
    buf.extend_from_slice(&sanitize_scroll(packet.scroll_x).to_bits().to_be_bytes());
    buf.extend_from_slice(&sanitize_scroll(packet.scroll_y).to_bits().to_be_bytes());
    buf.extend_from_slice(&packet.media_pts_us.unwrap_or(0).to_be_bytes());
    buf.extend_from_slice(&packet.history_index.to_be_bytes());
    buf.extend_from_slice(&packet.offload_config.target_refresh_hz.to_be_bytes());
    buf.extend_from_slice(&packet.offload_config.width.to_be_bytes());
    buf.extend_from_slice(&packet.offload_config.height.to_be_bytes());
    buf.extend_from_slice(&packet.offload_config.bandwidth_cap_kbps.to_be_bytes());

    debug_assert_eq!(buf.len(), SXTP_HEADER_BYTES);

    write_str_u16(&mut buf, &packet.origin)?;
    write_str_u16(&mut buf, &packet.current_url)?;

    write_u16(&mut buf, packet.history_stack.len())?;
    for entry in &packet.history_stack {
        write_str_u16(&mut buf, entry)?;
    }

    write_drafts(&mut buf, &packet.form_draft_snapshot)?;
    write_cookies(&mut buf, &packet.cookies)?;

    let blob_len = u32::try_from(packet.encrypted_session_blob.len())
        .map_err(|_| TeleportError::MalformedPayload("encrypted session blob too large"))?;
    buf.extend_from_slice(&blob_len.to_be_bytes());
    buf.extend_from_slice(&packet.encrypted_session_blob);

    let total_size = buf.len().saturating_add(SXTP_DIGEST_BYTES);
    if total_size > MAX_TELEPORT_BYTES {
        return Err(TeleportError::PayloadTooLarge {
            size: total_size,
            max: MAX_TELEPORT_BYTES,
        });
    }

    let digest = sha256(&buf);
    buf.extend_from_slice(&digest);
    Ok(buf)
}

/// Decodes and validates an `SXTP` v1 wire buffer, verifying magic, version,
/// size cap, and FIPS 180-4 SHA-256 integrity digest before parsing fields.
pub fn decode_teleport_packet(bytes: &[u8]) -> Result<TeleportPacket, TeleportError> {
    if bytes.len() > MAX_TELEPORT_BYTES {
        return Err(TeleportError::PayloadTooLarge {
            size: bytes.len(),
            max: MAX_TELEPORT_BYTES,
        });
    }
    if bytes.len() < SXTP_MIN_PACKET_BYTES {
        return Err(TeleportError::PacketTooSmall);
    }
    if bytes[0..4] != SXTP_MAGIC {
        return Err(TeleportError::InvalidMagic);
    }
    let version = bytes[4];
    if version != SXTP_VERSION_V1 {
        return Err(TeleportError::UnsupportedVersion(version));
    }

    let payload_end = bytes.len() - SXTP_DIGEST_BYTES;
    let payload = &bytes[..payload_end];
    let wire_digest = &bytes[payload_end..];
    let computed_digest = sha256(payload);
    if !constant_time_eq_32(&computed_digest, wire_digest) {
        return Err(TeleportError::IntegrityDigestMismatch);
    }

    let mut cur = Cursor::new(payload);
    cur.skip(5)?; // magic + version
    let flags = cur.read_u8()?;
    if (flags & !KNOWN_FLAGS_MASK) != 0 {
        return Err(TeleportError::MalformedPayload("unknown header flags"));
    }
    let reserved = cur.read_u16()?;
    if reserved != 0 {
        return Err(TeleportError::MalformedPayload("non-zero reserved bytes"));
    }

    let tab_id = cur.read_u64()?;
    let sequence_no = cur.read_u64()?;
    if sequence_no == 0 {
        return Err(TeleportError::ZeroSequenceNumber);
    }

    let scroll_x = sanitize_scroll(f32::from_bits(cur.read_u32()?));
    let scroll_y = sanitize_scroll(f32::from_bits(cur.read_u32()?));
    let raw_media_pts = cur.read_u64()?;
    let media_pts_us = if (flags & FLAG_HAS_MEDIA_PTS) != 0 {
        Some(raw_media_pts)
    } else {
        None
    };
    let media_playing = (flags & FLAG_MEDIA_PLAYING) != 0;
    let webgpu_offload_mode = if (flags & FLAG_REMOTE_WEBGPU_240HZ) != 0 {
        WebGpuOffloadMode::RemoteGpuStream240Hz
    } else {
        WebGpuOffloadMode::Local
    };
    let encrypted_session_present = (flags & FLAG_ENCRYPTED_SESSION) != 0;

    let history_index = cur.read_u32()?;
    let offload_config = RemoteGpuStreamConfig {
        target_refresh_hz: cur.read_u16()?,
        width: cur.read_u32()?,
        height: cur.read_u32()?,
        bandwidth_cap_kbps: cur.read_u32()?,
    };

    let origin = cur.read_str_u16()?;
    let current_url = cur.read_str_u16()?;

    let history_count = cur.read_u16()? as usize;
    if history_count > MAX_HISTORY_ENTRIES {
        return Err(TeleportError::MalformedPayload("history_stack exceeds cap"));
    }
    let mut history_stack = Vec::with_capacity(history_count);
    for _ in 0..history_count {
        history_stack.push(cur.read_str_u16()?);
    }
    if !history_stack.is_empty() && (history_index as usize) >= history_stack.len() {
        return Err(TeleportError::InvalidHistoryIndex {
            index: history_index,
            len: history_stack.len(),
        });
    }
    if history_stack.is_empty() && history_index != 0 {
        return Err(TeleportError::InvalidHistoryIndex {
            index: history_index,
            len: 0,
        });
    }

    let form_draft_snapshot = read_drafts(&mut cur)?;
    let cookies = read_cookies(&mut cur)?;

    let blob_len = cur.read_u32()? as usize;
    let encrypted_session_blob = cur.read_bytes(blob_len)?.to_vec();

    if cur.remaining() != 0 {
        return Err(TeleportError::TrailingBytes(cur.remaining()));
    }

    Ok(TeleportPacket {
        tab_id,
        origin,
        current_url,
        history_stack,
        history_index,
        scroll_x,
        scroll_y,
        form_draft_snapshot,
        cookies,
        media_pts_us,
        media_playing,
        webgpu_offload_mode,
        offload_config,
        sequence_no,
        encrypted_session_present,
        encrypted_session_blob,
        sha256_digest: computed_digest,
    })
}

fn negotiate_refresh_tier(requested_hz: u16, peer_max_hz: u16) -> Result<u16, TeleportError> {
    if !matches!(requested_hz, 60 | 120 | 240) {
        return Err(TeleportError::UnsupportedRefreshRate(requested_hz));
    }
    if peer_max_hz >= requested_hz {
        Ok(requested_hz)
    } else if peer_max_hz >= 120 {
        Ok(120)
    } else if peer_max_hz >= 60 {
        Ok(60)
    } else {
        Err(TeleportError::UnsupportedRefreshRate(peer_max_hz))
    }
}

#[inline]
fn sanitize_scroll(v: f32) -> f32 {
    if v.is_finite() && v >= 0.0 {
        v
    } else {
        0.0
    }
}

fn write_drafts(buf: &mut Vec<u8>, drafts: &[FormDraftEntry]) -> Result<(), TeleportError> {
    write_u16(buf, drafts.len())?;
    for d in drafts {
        write_str_u16(buf, &d.field_name)?;
        buf.push(d.kind.to_wire());
        write_str_u32(buf, &d.value)?;
    }
    Ok(())
}

fn write_cookies(buf: &mut Vec<u8>, cookies: &[TeleportCookie]) -> Result<(), TeleportError> {
    write_u16(buf, cookies.len())?;
    for c in cookies {
        write_str_u16(buf, &c.name)?;
        write_str_u16(buf, &c.value)?;
        write_str_u16(buf, &c.domain)?;
        write_str_u16(buf, &c.path)?;
        let mut cflags: u8 = (c.same_site.to_bits() & 0x03) << 2;
        if c.http_only {
            cflags |= COOKIE_FLAG_HTTP_ONLY;
        }
        if c.secure {
            cflags |= COOKIE_FLAG_SECURE;
        }
        buf.push(cflags);
    }
    Ok(())
}

fn read_drafts(cur: &mut Cursor<'_>) -> Result<Vec<FormDraftEntry>, TeleportError> {
    let count = cur.read_u16()? as usize;
    if count > MAX_FORM_DRAFT_ENTRIES {
        return Err(TeleportError::MalformedPayload("form_draft_snapshot exceeds cap"));
    }
    let mut drafts = Vec::with_capacity(count);
    for _ in 0..count {
        drafts.push(FormDraftEntry {
            field_name: cur.read_str_u16()?,
            kind: FormFieldKind::from_wire(cur.read_u8()?)?,
            value: cur.read_str_u32()?,
        });
    }
    Ok(drafts)
}

fn read_cookies(cur: &mut Cursor<'_>) -> Result<Vec<TeleportCookie>, TeleportError> {
    let count = cur.read_u16()? as usize;
    if count > MAX_COOKIE_ENTRIES {
        return Err(TeleportError::MalformedPayload("cookies exceed cap"));
    }
    let mut cookies = Vec::with_capacity(count);
    for _ in 0..count {
        let name = cur.read_str_u16()?;
        let value = cur.read_str_u16()?;
        let domain = cur.read_str_u16()?;
        let path = cur.read_str_u16()?;
        let cflags = cur.read_u8()?;
        cookies.push(TeleportCookie {
            name,
            value,
            domain,
            path,
            http_only: (cflags & COOKIE_FLAG_HTTP_ONLY) != 0,
            secure: (cflags & COOKIE_FLAG_SECURE) != 0,
            same_site: SameSitePolicy::from_bits((cflags >> 2) & 0x03)?,
        });
    }
    Ok(cookies)
}

fn encode_sensitive_bundle(
    drafts: &[FormDraftEntry],
    cookies: &[TeleportCookie],
) -> Result<Vec<u8>, TeleportError> {
    let mut out = Vec::new();
    write_drafts(&mut out, drafts)?;
    write_cookies(&mut out, cookies)?;
    Ok(out)
}

fn decode_sensitive_bundle(
    bytes: &[u8],
) -> Result<(Vec<FormDraftEntry>, Vec<TeleportCookie>), TeleportError> {
    let mut cur = Cursor::new(bytes);
    let drafts = read_drafts(&mut cur)?;
    let cookies = read_cookies(&mut cur)?;
    if cur.remaining() != 0 {
        return Err(TeleportError::TrailingBytes(cur.remaining()));
    }
    Ok((drafts, cookies))
}

fn derive_session_key(
    sender_key: &[u8; 32],
    receiver_key: &[u8; 32],
    tab_id: u64,
    sequence_no: u64,
) -> [u8; 32] {
    let mut input = Vec::with_capacity(16 + 32 + 32 + 16);
    input.extend_from_slice(b"SXTP-V1-SESSKEY!");
    input.extend_from_slice(sender_key);
    input.extend_from_slice(receiver_key);
    input.extend_from_slice(&tab_id.to_be_bytes());
    input.extend_from_slice(&sequence_no.to_be_bytes());
    sha256(&input)
}

fn sha256_ctr_xor(key: &[u8; 32], nonce: u64, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; data.len()];
    let mut block_index: u32 = 0;
    let mut offset = 0usize;
    let mut block_in = [0u8; 32 + 8 + 4];
    block_in[0..32].copy_from_slice(key);
    block_in[32..40].copy_from_slice(&nonce.to_be_bytes());

    while offset < data.len() {
        block_in[40..44].copy_from_slice(&block_index.to_be_bytes());
        let keystream = sha256(&block_in);
        let take = (data.len() - offset).min(32);
        for i in 0..take {
            out[offset + i] = data[offset + i] ^ keystream[i];
        }
        offset += take;
        block_index = block_index.wrapping_add(1);
    }
    out
}

fn write_u16(buf: &mut Vec<u8>, len: usize) -> Result<(), TeleportError> {
    let v = u16::try_from(len).map_err(|_| TeleportError::MalformedPayload("u16 count overflow"))?;
    buf.extend_from_slice(&v.to_be_bytes());
    Ok(())
}

fn write_str_u16(buf: &mut Vec<u8>, s: &str) -> Result<(), TeleportError> {
    let bytes = s.as_bytes();
    write_u16(buf, bytes.len())?;
    buf.extend_from_slice(bytes);
    Ok(())
}

fn write_str_u32(buf: &mut Vec<u8>, s: &str) -> Result<(), TeleportError> {
    let bytes = s.as_bytes();
    let v =
        u32::try_from(bytes.len()).map_err(|_| TeleportError::MalformedPayload("u32 len overflow"))?;
    buf.extend_from_slice(&v.to_be_bytes());
    buf.extend_from_slice(bytes);
    Ok(())
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    const fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn skip(&mut self, n: usize) -> Result<(), TeleportError> {
        if self.remaining() < n {
            return Err(TeleportError::MalformedPayload("unexpected end of packet"));
        }
        self.pos += n;
        Ok(())
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], TeleportError> {
        if self.remaining() < n {
            return Err(TeleportError::MalformedPayload("truncated byte slice"));
        }
        let slice = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, TeleportError> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, TeleportError> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, TeleportError> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, TeleportError> {
        let b = self.read_bytes(8)?;
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_str_u16(&mut self) -> Result<String, TeleportError> {
        let len = self.read_u16()? as usize;
        let bytes = self.read_bytes(len)?;
        let s = core::str::from_utf8(bytes)
            .map_err(|_| TeleportError::MalformedPayload("invalid UTF-8 string"))?;
        Ok(String::from(s))
    }

    fn read_str_u32(&mut self) -> Result<String, TeleportError> {
        let len = self.read_u32()? as usize;
        let bytes = self.read_bytes(len)?;
        let s = core::str::from_utf8(bytes)
            .map_err(|_| TeleportError::MalformedPayload("invalid UTF-8 string"))?;
        Ok(String::from(s))
    }
}

#[inline]
fn constant_time_eq_32(a: &[u8; 32], b: &[u8]) -> bool {
    if b.len() != 32 {
        return false;
    }
    let mut diff: u8 = 0;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

// ============================================================================
// Pure `no_std` FIPS 180-4 SHA-256 Implementation (Zero External Dependencies)
// ============================================================================

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const SHA256_IV: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// Computes the FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut state = SHA256_IV;
    let mut chunks = data.chunks_exact(64);
    for chunk in &mut chunks {
        sha256_compress(&mut state, chunk);
    }

    let rem = chunks.remainder();
    let mut pad = [0u8; 128];
    pad[..rem.len()].copy_from_slice(rem);
    pad[rem.len()] = 0x80;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let total_pad_len = if rem.len() < 56 { 64 } else { 128 };
    pad[total_pad_len - 8..total_pad_len].copy_from_slice(&bit_len.to_be_bytes());

    sha256_compress(&mut state, &pad[..64]);
    if total_pad_len == 128 {
        sha256_compress(&mut state, &pad[64..128]);
    }

    let mut digest = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

fn sha256_compress(state: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        let j = i * 4;
        w[i] = u32::from_be_bytes([block[j], block[j + 1], block[j + 2], block[j + 3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_peer(id: u64, trusted: bool, attested: bool, consent: bool) -> TrustedPeerNode {
        TrustedPeerNode {
            peer_id: TrustedPeerNode::peer_id_from_u64(id),
            display_name: String::from("workstation-gpu-01"),
            sxp9_endpoint: String::from("sxp9://workstation-gpu-01.local:9443"),
            collar_trusted: trusted,
            mutually_attested: attested,
            attestation_fingerprint: [0xA5; 32],
            consent_granted: consent,
            gpu_offload_capable: true,
            max_remote_refresh_hz: 240,
            max_bandwidth_kbps: 120_000,
        }
    }

    fn youtube_tab_snapshot() -> TabStateSnapshot {
        TabStateSnapshot {
            tab_id: 42,
            origin: String::from("https://www.youtube.com"),
            current_url: String::from("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            history_stack: vec![
                String::from("https://www.youtube.com/"),
                String::from("https://www.youtube.com/results?search_query=sexos"),
                String::from("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            ],
            history_index: 2,
            scroll_x: 0.0,
            scroll_y: 842.5,
            form_draft_snapshot: vec![
                FormDraftEntry {
                    field_name: String::from("comment_box"),
                    kind: FormFieldKind::TextArea,
                    value: String::from("240 Hz WebGPU offload works seamlessly!"),
                },
                FormDraftEntry {
                    field_name: String::from("account_password"),
                    kind: FormFieldKind::Password,
                    value: String::from("super-secret-pass-99"),
                },
            ],
            cookies: vec![
                TeleportCookie {
                    name: String::from("PREF"),
                    value: String::from("tz=America.Chicago&f6=40000"),
                    domain: String::from(".youtube.com"),
                    path: String::from("/"),
                    http_only: false,
                    secure: true,
                    same_site: SameSitePolicy::Lax,
                },
                TeleportCookie {
                    name: String::from("SID_HTTPONLY"),
                    value: String::from("auth_token_sensitive_xyz"),
                    domain: String::from(".youtube.com"),
                    path: String::from("/"),
                    http_only: true,
                    secure: true,
                    same_site: SameSitePolicy::Strict,
                },
            ],
            media_pts_us: Some(183_450_000),
            media_playing: true,
            webgpu_offload_mode: WebGpuOffloadMode::Local,
        }
    }

    #[test]
    fn test_fips_180_4_sha256_abc_vector() {
        let digest = sha256(b"abc");
        let expected: [u8; 32] = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad,
        ];
        assert_eq!(digest, expected);
    }

    #[test]
    fn test_sxtp_v1_encode_decode_roundtrip() {
        let pkt = TeleportPacket {
            tab_id: 77,
            origin: String::from("https://threejs.org"),
            current_url: String::from("https://threejs.org/examples/#webgpu_compute_particles"),
            history_stack: vec![
                String::from("https://threejs.org/"),
                String::from("https://threejs.org/examples/#webgpu_compute_particles"),
            ],
            history_index: 1,
            scroll_x: 12.25,
            scroll_y: 440.75,
            form_draft_snapshot: vec![FormDraftEntry {
                field_name: String::from("search"),
                kind: FormFieldKind::Text,
                value: String::from("webgpu"),
            }],
            cookies: vec![TeleportCookie {
                name: String::from("theme"),
                value: String::from("dark"),
                domain: String::from("threejs.org"),
                path: String::from("/"),
                http_only: false,
                secure: true,
                same_site: SameSitePolicy::Lax,
            }],
            media_pts_us: Some(45_000_000),
            media_playing: true,
            webgpu_offload_mode: WebGpuOffloadMode::RemoteGpuStream240Hz,
            offload_config: RemoteGpuStreamConfig {
                target_refresh_hz: 240,
                width: 2560,
                height: 1440,
                bandwidth_cap_kbps: 80_000,
            },
            sequence_no: 9,
            encrypted_session_present: false,
            encrypted_session_blob: Vec::new(),
            sha256_digest: [0u8; 32],
        };

        let wire = encode_teleport_packet(&pkt).expect("encode should succeed");
        assert_eq!(&wire[0..4], &SXTP_MAGIC);
        assert_eq!(wire[4], SXTP_VERSION_V1);

        let decoded = decode_teleport_packet(&wire).expect("decode should succeed");
        assert_eq!(decoded.tab_id, pkt.tab_id);
        assert_eq!(decoded.origin, pkt.origin);
        assert_eq!(decoded.current_url, pkt.current_url);
        assert_eq!(decoded.history_stack, pkt.history_stack);
        assert_eq!(decoded.history_index, pkt.history_index);
        assert_eq!(decoded.scroll_x, pkt.scroll_x);
        assert_eq!(decoded.scroll_y, pkt.scroll_y);
        assert_eq!(decoded.form_draft_snapshot, pkt.form_draft_snapshot);
        assert_eq!(decoded.cookies, pkt.cookies);
        assert_eq!(decoded.media_pts_us, pkt.media_pts_us);
        assert_eq!(decoded.media_playing, pkt.media_playing);
        assert_eq!(decoded.webgpu_offload_mode, pkt.webgpu_offload_mode);
        assert_eq!(decoded.offload_config, pkt.offload_config);
        assert_eq!(decoded.sequence_no, pkt.sequence_no);
        assert_ne!(decoded.sha256_digest, [0u8; 32]);
    }

    #[test]
    fn test_corrupted_sha256_digest_rejected() {
        let mut sender = TabTeleportCoordinator::new(TrustedPeerNode::peer_id_from_u64(1), [0x11; 32]);
        let peer = sample_peer(2, true, true, true);
        sender.graft_peer(peer.clone());

        let mut wire = sender
            .export_tab_packet(&peer.peer_id, &youtube_tab_snapshot(), TeleportExportOptions::default())
            .expect("export should succeed");

        let mid = wire.len() / 2;
        wire[mid] ^= 0x01;
        assert_eq!(decode_teleport_packet(&wire), Err(TeleportError::IntegrityDigestMismatch));

        wire[mid] ^= 0x01;
        let last = wire.len() - 1;
        wire[last] ^= 0x80;
        assert_eq!(decode_teleport_packet(&wire), Err(TeleportError::IntegrityDigestMismatch));
    }

    #[test]
    fn test_bad_magic_and_version_rejected() {
        let mut sender = TabTeleportCoordinator::new(TrustedPeerNode::peer_id_from_u64(1), [0x11; 32]);
        let peer = sample_peer(2, true, true, true);
        sender.graft_peer(peer.clone());

        let mut wire = sender
            .export_tab_packet(&peer.peer_id, &youtube_tab_snapshot(), TeleportExportOptions::default())
            .expect("export should succeed");

        wire[0] = b'X';
        assert_eq!(decode_teleport_packet(&wire), Err(TeleportError::InvalidMagic));

        wire[0] = b'S';
        wire[4] = 99;
        assert_eq!(decode_teleport_packet(&wire), Err(TeleportError::UnsupportedVersion(99)));
    }

    #[test]
    fn test_untrusted_peer_collar_refusal() {
        let mut coord = TabTeleportCoordinator::new(TrustedPeerNode::peer_id_from_u64(1), [0x11; 32]);
        let untrusted = sample_peer(99, false, false, true);
        coord.graft_peer(untrusted.clone());

        let err = coord
            .export_tab_packet(&untrusted.peer_id, &youtube_tab_snapshot(), TeleportExportOptions::default())
            .expect_err("untrusted peer must be refused");
        assert_eq!(err, TeleportError::UntrustedPeer);
        assert_eq!(coord.state(), TeleportState::Rejected { reason: TeleportError::UntrustedPeer });

        let no_consent = sample_peer(100, true, true, false);
        coord.graft_peer(no_consent.clone());
        let err2 = coord
            .export_tab_packet(&no_consent.peer_id, &youtube_tab_snapshot(), TeleportExportOptions::default())
            .expect_err("missing consent must be refused");
        assert_eq!(err2, TeleportError::CollarConsentRequired);
        assert_eq!(
            coord.state(),
            TeleportState::AwaitingCollarConsent { tab_id: 42, peer_id: no_consent.peer_id }
        );
    }

    #[test]
    fn test_httponly_cookie_and_password_non_leakage_on_unattested_peer() {
        let mut sender = TabTeleportCoordinator::new(TrustedPeerNode::peer_id_from_u64(1), [0x11; 32]);
        let unattested = sample_peer(2, true, false, true);
        sender.graft_peer(unattested.clone());

        let wire = sender
            .export_tab_packet(&unattested.peer_id, &youtube_tab_snapshot(), TeleportExportOptions::default())
            .expect("public-only export should succeed");

        let decoded = decode_teleport_packet(&wire).expect("decode should succeed");
        assert!(!decoded.encrypted_session_present);
        assert!(decoded.encrypted_session_blob.is_empty());
        assert!(decoded.cookies.iter().all(|c| !c.http_only));
        assert_eq!(decoded.cookies.len(), 1);
        assert_eq!(decoded.cookies[0].name, "PREF");
        assert!(decoded.form_draft_snapshot.iter().all(|d| d.kind != FormFieldKind::Password));
        assert_eq!(decoded.form_draft_snapshot.len(), 1);
        assert_eq!(decoded.form_draft_snapshot[0].field_name, "comment_box");

        let err = sender
            .export_tab_packet(
                &unattested.peer_id,
                &youtube_tab_snapshot(),
                TeleportExportOptions { include_encrypted_session: true, ..TeleportExportOptions::default() },
            )
            .expect_err("must refuse encrypted session export to unattested peer");
        assert_eq!(err, TeleportError::UnattestedPeerForSensitiveSession);
    }

    #[test]
    fn test_encrypted_session_restored_only_on_mutually_attested_peer() {
        let sender_id = TrustedPeerNode::peer_id_from_u64(1);
        let receiver_id = TrustedPeerNode::peer_id_from_u64(2);
        let (sender_key, receiver_key) = ([0x11; 32], [0x22; 32]);

        let mut sender = TabTeleportCoordinator::new(sender_id, sender_key);
        let mut receiver = TabTeleportCoordinator::new(receiver_id, receiver_key);

        let mut peer_for_sender = sample_peer(2, true, true, true);
        peer_for_sender.attestation_fingerprint = receiver_key;
        sender.graft_peer(peer_for_sender);

        let mut peer_for_receiver = sample_peer(1, true, true, true);
        peer_for_receiver.attestation_fingerprint = sender_key;
        receiver.graft_peer(peer_for_receiver);

        let wire = sender
            .export_tab_packet(
                &receiver_id,
                &youtube_tab_snapshot(),
                TeleportExportOptions { include_encrypted_session: true, ..TeleportExportOptions::default() },
            )
            .expect("attested export should succeed");

        let raw_pkt = decode_teleport_packet(&wire).expect("decode should succeed");
        assert!(raw_pkt.encrypted_session_present);
        assert!(!raw_pkt.encrypted_session_blob.is_empty());
        assert!(raw_pkt.cookies.iter().all(|c| !c.http_only));
        assert!(raw_pkt.form_draft_snapshot.iter().all(|d| d.kind != FormFieldKind::Password));

        let restored = receiver
            .import_tab_packet(&sender_id, &wire, 10_000)
            .expect("attested import should succeed");
        assert!(restored.encrypted_session_restored);
        assert!(restored.snapshot.cookies.iter().any(|c| c.name == "SID_HTTPONLY" && c.http_only));
        assert!(restored
            .snapshot
            .form_draft_snapshot
            .iter()
            .any(|d| d.field_name == "account_password" && d.kind == FormFieldKind::Password));
    }

    #[test]
    fn test_seamless_youtube_media_pts_scroll_and_spa_history_restoration() {
        let sender_id = TrustedPeerNode::peer_id_from_u64(10);
        let receiver_id = TrustedPeerNode::peer_id_from_u64(20);
        let mut sender = TabTeleportCoordinator::new(sender_id, [0x33; 32]);
        let mut receiver = TabTeleportCoordinator::new(receiver_id, [0x44; 32]);
        sender.graft_peer(sample_peer(20, true, true, true));
        receiver.graft_peer(sample_peer(10, true, true, true));

        let wire = sender
            .export_tab_packet(&receiver_id, &youtube_tab_snapshot(), TeleportExportOptions::default())
            .expect("export should succeed");
        let restored = receiver
            .import_tab_packet(&sender_id, &wire, 5_000)
            .expect("import should succeed");

        assert_eq!(restored.snapshot.tab_id, 42);
        assert_eq!(restored.snapshot.origin, "https://www.youtube.com");
        assert_eq!(restored.snapshot.current_url, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert_eq!(restored.snapshot.history_stack.len(), 3);
        assert_eq!(restored.snapshot.history_index, 2);
        assert_eq!(restored.snapshot.scroll_x, 0.0);
        assert_eq!(restored.snapshot.scroll_y, 842.5);
        assert_eq!(restored.snapshot.media_pts_us, Some(183_450_000));
        assert!(restored.snapshot.media_playing);
        assert_eq!(restored.snapshot.form_draft_snapshot.len(), 1);
        assert_eq!(restored.snapshot.form_draft_snapshot[0].value, "240 Hz WebGPU offload works seamlessly!");
    }

    #[test]
    fn test_remote_webgpu_240hz_negotiation_and_heartbeat_fallback() {
        let mut coord = TabTeleportCoordinator::new(TrustedPeerNode::peer_id_from_u64(1), [0x11; 32]);
        let peer = sample_peer(2, true, true, true);
        coord.graft_peer(peer.clone());

        let config = RemoteGpuStreamConfig {
            target_refresh_hz: 240,
            width: 3840,
            height: 2160,
            bandwidth_cap_kbps: 150_000,
        };
        let session = coord
            .start_remote_gpu_offload(7, &peer.peer_id, config, 1_000)
            .expect("240 Hz offload negotiation should succeed");
        assert_eq!(session.mode, WebGpuOffloadMode::RemoteGpuStream240Hz);
        assert_eq!(session.negotiated_refresh_hz, 240);
        assert_eq!(session.negotiated_bandwidth_kbps, 120_000);
        assert!(session.active);

        let s = coord.offload_session_mut(7).expect("session exists");
        s.record_remote_frame(1_004, 3_200);
        s.record_remote_frame(1_008, 4_000);
        assert_eq!((s.frames_presented, s.peak_frame_latency_us, s.ema_frame_latency_us), (2, 4_000, 3_400));

        assert_eq!(coord.tick_offload_health(7, 1_508).unwrap(), WebGpuOffloadMode::RemoteGpuStream240Hz);
        assert_eq!(coord.tick_offload_health(7, 1_509).unwrap(), WebGpuOffloadMode::Local);

        let s = coord.offload_session(7).expect("session exists");
        assert!(!s.active);
        assert_eq!(s.fallback_reason, Some(FallbackReason::HeartbeatTimeout { elapsed_ms: 501 }));
        assert_eq!(
            coord.state(),
            TeleportState::FallbackLocal { tab_id: 7, reason: FallbackReason::HeartbeatTimeout { elapsed_ms: 501 } }
        );
    }

    #[test]
    fn test_remote_webgpu_refresh_rate_downgrade_to_peer_cap() {
        let mut peer = sample_peer(3, true, true, true);
        peer.max_remote_refresh_hz = 120;

        let session = RemoteGpuOffloadSession::negotiate(
            11,
            &peer,
            RemoteGpuStreamConfig { target_refresh_hz: 240, width: 1920, height: 1080, bandwidth_cap_kbps: 45_000 },
            2_000,
        )
        .expect("should negotiate down to 120 Hz");
        assert_eq!(session.negotiated_refresh_hz, 120);

        let err = RemoteGpuOffloadSession::negotiate(
            11,
            &peer,
            RemoteGpuStreamConfig { target_refresh_hz: 90, width: 1920, height: 1080, bandwidth_cap_kbps: 45_000 },
            2_000,
        )
        .expect_err("90 Hz is not a valid 60/120/240 tier");
        assert_eq!(err, TeleportError::UnsupportedRefreshRate(90));
    }

    #[test]
    fn test_replay_protection_rejects_duplicate_and_stale_sequences() {
        let sender_id = TrustedPeerNode::peer_id_from_u64(1);
        let receiver_id = TrustedPeerNode::peer_id_from_u64(2);
        let mut sender = TabTeleportCoordinator::new(sender_id, [0x55; 32]);
        let mut receiver = TabTeleportCoordinator::new(receiver_id, [0x66; 32]);
        sender.graft_peer(sample_peer(2, true, true, true));
        receiver.graft_peer(sample_peer(1, true, true, true));

        let snap = youtube_tab_snapshot();
        let pkt1 = sender.export_tab_packet(&receiver_id, &snap, TeleportExportOptions::default()).unwrap();
        let pkt2 = sender.export_tab_packet(&receiver_id, &snap, TeleportExportOptions::default()).unwrap();

        assert_eq!(receiver.import_tab_packet(&sender_id, &pkt2, 100).unwrap().sequence_no, 2);
        assert_eq!(
            receiver.import_tab_packet(&sender_id, &pkt2, 105),
            Err(TeleportError::ReplayDetected { received: 2, last_accepted: 2 })
        );
        assert_eq!(
            receiver.import_tab_packet(&sender_id, &pkt1, 110),
            Err(TeleportError::ReplayDetected { received: 1, last_accepted: 2 })
        );
    }

    #[test]
    fn test_payload_size_cap_enforced() {
        let mut snap = youtube_tab_snapshot();
        snap.form_draft_snapshot = vec![FormDraftEntry {
            field_name: String::from("huge_doc"),
            kind: FormFieldKind::TextArea,
            value: "A".repeat(MAX_TELEPORT_BYTES),
        }];
        let mut sender = TabTeleportCoordinator::new(TrustedPeerNode::peer_id_from_u64(1), [0x11; 32]);
        let peer = sample_peer(2, true, true, true);
        sender.graft_peer(peer.clone());

        let err = sender
            .export_tab_packet(&peer.peer_id, &snap, TeleportExportOptions::default())
            .expect_err("oversized payload must be rejected");
        assert!(matches!(err, TeleportError::PayloadTooLarge { max: MAX_TELEPORT_BYTES, .. }));

        let oversized = vec![0u8; MAX_TELEPORT_BYTES + 1];
        assert_eq!(
            decode_teleport_packet(&oversized),
            Err(TeleportError::PayloadTooLarge { size: MAX_TELEPORT_BYTES + 1, max: MAX_TELEPORT_BYTES })
        );
    }

    #[test]
    fn test_prune_peer_triggers_graceful_local_fallback() {
        let mut coord = TabTeleportCoordinator::new(TrustedPeerNode::peer_id_from_u64(1), [0x11; 32]);
        let peer = sample_peer(2, true, true, true);
        coord.graft_peer(peer.clone());

        coord
            .start_remote_gpu_offload(
                99,
                &peer.peer_id,
                RemoteGpuStreamConfig { target_refresh_hz: 120, width: 2560, height: 1440, bandwidth_cap_kbps: 60_000 },
                500,
            )
            .expect("offload starts");

        assert!(coord.prune_peer(&peer.peer_id).is_some());
        let session = coord.offload_session(99).expect("session record retained");
        assert!(!session.active);
        assert_eq!(session.mode, WebGpuOffloadMode::Local);
        assert_eq!(session.fallback_reason, Some(FallbackReason::PeerPruned));
        assert_eq!(
            coord.state(),
            TeleportState::FallbackLocal { tab_id: 99, reason: FallbackReason::PeerPruned }
        );
    }

    #[test]
    fn test_import_teleport_packet_with_remote_gpu_offload_activates_session() {
        let sender_id = TrustedPeerNode::peer_id_from_u64(1);
        let receiver_id = TrustedPeerNode::peer_id_from_u64(2);
        let mut sender = TabTeleportCoordinator::new(sender_id, [0x77; 32]);
        let mut receiver = TabTeleportCoordinator::new(receiver_id, [0x88; 32]);
        sender.graft_peer(sample_peer(2, true, true, true));
        receiver.graft_peer(sample_peer(1, true, true, true));

        let wire = sender
            .export_tab_packet(
                &receiver_id,
                &youtube_tab_snapshot(),
                TeleportExportOptions {
                    include_encrypted_session: false,
                    webgpu_offload_mode: WebGpuOffloadMode::RemoteGpuStream240Hz,
                    offload_config: RemoteGpuStreamConfig {
                        target_refresh_hz: 240,
                        width: 2560,
                        height: 1440,
                        bandwidth_cap_kbps: 90_000,
                    },
                },
            )
            .expect("export with remote WebGPU offload should succeed");

        let restored = receiver
            .import_tab_packet(&sender_id, &wire, 2_500)
            .expect("import should activate offload session");
        assert_eq!(restored.snapshot.webgpu_offload_mode, WebGpuOffloadMode::RemoteGpuStream240Hz);
        let session = restored.offload_session.expect("offload session should be created");
        assert_eq!((session.negotiated_refresh_hz, session.negotiated_bandwidth_kbps), (240, 90_000));
        assert_eq!(
            receiver.state(),
            TeleportState::RemoteOffloadActive { tab_id: 42, peer_id: sender_id, negotiated_hz: 240 }
        );
    }
}
