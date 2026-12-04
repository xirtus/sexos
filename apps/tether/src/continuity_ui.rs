// SPDX-License-Identifier: GPL-3.0-only
//! Tether Live X9 Continuity, Collar Peer Pairing & `SXTP` Tab-Teleport Receiver UI.
//!
//! `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` controller & HUD view-model driving
//! [`continuity_dnd::ContinuitySession`] (`SXCN` v1):
//! - Interactive Collar peer pairing wizard (`GraftPeer`, `ApproveCollarConsent`, `PrunePeer`).
//! - Live universal clipboard sync status & explicit accept/decline toast with preview.
//! - Cross-machine drag-and-drop transfer progress bar (`DragEnter` / `DragMove` / chunks /
//!   `DragDrop` / `CancelDrag`) using deterministic integer permille progress.
//! - Incoming `SXTP` tab-teleport notification cards displaying source peer, URL origin,
//!   `240 Hz Remote WebGPU` badge, and `Open in Kaleidoscope` / `Decline` actions.
//! - Untrusted peer rejection & Collar policy violation security banners.
//! - Canonical SexOS UI terminology (`graft`, `prune`, `hotswap`, `Reboot`).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

#[cfg(not(test))]
use crate::continuity_dnd::{
    ContinuityConfig, ContinuityError, ContinuityEvent, ContinuityFrame, ContinuitySession,
    RejectCode, ScreenEdge, ContinuityCaps,
};

#[cfg(test)]
#[allow(dead_code)]
#[path = "continuity_dnd.rs"]
pub mod continuity_dnd;

#[cfg(test)]
use continuity_dnd::{
    ContinuityCaps, ContinuityConfig, ContinuityError, ContinuityEvent, ContinuityFrame,
    ContinuitySession, RejectCode, ScreenEdge,
};

// ============================================================================
// Canonical SexOS UI Label Constants
// ============================================================================

/// Maximum pending `SXTP` tab-teleport cards held in the HUD queue.
pub const MAX_PENDING_TELEPORTS: usize = 8;
/// Maximum UTF-8 bytes shown in a clipboard toast preview snippet.
pub const MAX_CLIPBOARD_PREVIEW_BYTES: usize = 96;
/// Maximum length of a sanitized URL origin or page title on a teleport card.
pub const MAX_TELEPORT_TEXT_LEN: usize = 256;

/// Canonical UI button & badge labels exposed for UI rendering and terminology audits.
pub const LABEL_GRAFT_PEER: &str = "Graft Peer";
pub const LABEL_APPROVE_COLLAR_CONSENT: &str = "Approve Collar Consent";
pub const LABEL_PRUNE_PEER: &str = "Prune Peer";
pub const LABEL_ACCEPT_CLIPBOARD: &str = "Accept Clipboard";
pub const LABEL_DECLINE_CLIPBOARD: &str = "Decline";
pub const LABEL_CANCEL_DRAG: &str = "Cancel Transfer";
pub const LABEL_OPEN_KALEIDOSCOPE: &str = "Open in Kaleidoscope";
pub const LABEL_DECLINE_TELEPORT: &str = "Decline";
pub const LABEL_BADGE_WEBGPU_240HZ: &str = "240 Hz Remote WebGPU";
pub const LABEL_BADGE_SXTP_CONTINUITY: &str = "SXTP Continuity";
pub const LABEL_HOTSWAP_HINT: &str = "Hotswap Continuity Link";
pub const LABEL_REBOOT_HINT: &str = "Reboot Peer Session";

/// Complete static catalog of canonical UI labels used by Tether Continuity UI.
pub const CANONICAL_UI_LABELS: &[&str] = &[
    LABEL_GRAFT_PEER,
    LABEL_APPROVE_COLLAR_CONSENT,
    LABEL_PRUNE_PEER,
    LABEL_ACCEPT_CLIPBOARD,
    LABEL_DECLINE_CLIPBOARD,
    LABEL_CANCEL_DRAG,
    LABEL_OPEN_KALEIDOSCOPE,
    LABEL_DECLINE_TELEPORT,
    LABEL_BADGE_WEBGPU_240HZ,
    LABEL_BADGE_SXTP_CONTINUITY,
    LABEL_HOTSWAP_HINT,
    LABEL_REBOOT_HINT,
];

// ============================================================================
// UI Actions, Events & Errors
// ============================================================================

/// Interactive user actions dispatched from the Tether Continuity UI pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TetherUiAction {
    /// Start the Collar peer pairing wizard by sending an `SXCN` `PairChallenge`.
    GraftPeer {
        peer_id: u64,
        device_hint: String,
        nonce: [u8; 32],
    },
    /// Grant or update explicit Collar consent for a grafted peer.
    ApproveCollarConsent {
        peer_id: u64,
        clipboard_consent: bool,
        dnd_consent: bool,
        teleport_consent: bool,
    },
    /// Prune a peer from the trusted Collar registry and clear its active UI state.
    PrunePeer { peer_id: u64 },
    /// Push a local clipboard item to paired peers via `SXCN`.
    SendClipboard {
        transfer_id: u64,
        mime_type: String,
        payload: Vec<u8>,
    },
    /// Accept a received clipboard offer shown in the live clipboard toast.
    AcceptClipboardOffer { transfer_id: u64 },
    /// Decline a received clipboard offer and discard its staged payload.
    DeclineClipboardOffer { transfer_id: u64 },
    /// Cancel an active cross-machine drag-and-drop transfer.
    CancelDrag { drag_id: u64, reason_code: u16 },
    /// Accept an incoming `SXTP` tab-teleport card and open it in Kaleidoscope.
    OpenTeleportInKaleidoscope { teleport_id: u64 },
    /// Decline an incoming `SXTP` tab-teleport card.
    DeclineTeleport { teleport_id: u64 },
    /// Dismiss the currently displayed security banner.
    DismissSecurityBanner,
}

/// Outbound UI side-effect notifications returned when handling actions or wire frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContinuityUiEvent {
    /// No user-visible side effect beyond HUD state refresh.
    None,
    /// Collar pairing challenge queued for `peer_id`.
    PairingChallengeQueued { peer_id: u64 },
    /// Peer completed Collar handshake and awaits explicit consent.
    PeerGrafted { peer_id: u64, device_name: String },
    /// Explicit Collar consent updated for `peer_id`.
    CollarConsentUpdated {
        peer_id: u64,
        clipboard_consent: bool,
        dnd_consent: bool,
        teleport_consent: bool,
    },
    /// Peer pruned from Collar trust registry.
    PeerPruned { peer_id: u64 },
    /// Outbound clipboard frames queued on `SXCN`.
    ClipboardOutboundQueued {
        transfer_id: u64,
        frame_count: usize,
    },
    /// User accepted an inbound clipboard offer; payload ready for OS pasteboard.
    ClipboardApplied {
        peer_id: u64,
        transfer_id: u64,
        mime_type: String,
        data: Vec<u8>,
    },
    /// User declined an inbound clipboard offer.
    ClipboardDeclined { peer_id: u64, transfer_id: u64 },
    /// Cross-machine drag-and-drop completed with verified payload.
    DragDropCompleted {
        peer_id: u64,
        drag_id: u64,
        item_name: String,
        mime_type: String,
        data: Vec<u8>,
    },
    /// Cross-machine drag-and-drop cancelled locally or remotely.
    DragTransferCancelled {
        drag_id: u64,
        reason_code: u16,
    },
    /// Incoming `SXTP` tab-teleport notification card surfaced in HUD.
    TabTeleportOffered {
        teleport_id: u64,
        source_peer_id: u64,
        url_origin: String,
        remote_webgpu_240hz: bool,
    },
    /// User clicked `Open in Kaleidoscope` on a tab-teleport card.
    LaunchKaleidoscopeTab {
        teleport_id: u64,
        source_peer_id: u64,
        url_origin: String,
        full_url: String,
        page_title: String,
        remote_webgpu_240hz: bool,
        scroll_y: i32,
    },
    /// User clicked `Decline` on a tab-teleport card.
    TabTeleportDeclined {
        teleport_id: u64,
        source_peer_id: u64,
    },
    /// Security banner raised (untrusted peer, consent violation, or protocol reject).
    SecurityBannerRaised { kind: SecurityBannerKind },
    /// Security banner dismissed by user.
    SecurityBannerDismissed,
}

/// Errors returned by [`TetherContinuityUi`] action or offer handlers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinuityUiError {
    /// Underlying `SXCN` v1 protocol error.
    Protocol(ContinuityError),
    /// Peer is not currently grafted in the Collar trust registry.
    UnknownPeer(u64),
    /// No pending clipboard toast matches `transfer_id`.
    UnknownClipboardOffer(u64),
    /// Clipboard offer is still receiving chunks and not yet ready to accept.
    ClipboardNotReady(u64),
    /// No active drag transfer matches `drag_id`.
    UnknownDrag(u64),
    /// No pending `SXTP` tab-teleport card matches `teleport_id`.
    UnknownTeleport(u64),
    /// Incoming `SXTP` tab-teleport offer failed URL/text validation.
    InvalidTeleportOffer,
    /// Incoming `SXTP` tab-teleport peer lacks explicit teleport consent.
    TeleportConsentRequired(u64),
    /// Incoming `SXTP` tab-teleport queue is at capacity.
    TeleportQueueFull,
}

impl From<ContinuityError> for ContinuityUiError {
    fn from(e: ContinuityError) -> Self {
        Self::Protocol(e)
    }
}

// ============================================================================
// View-Model Types (`PeerCardView`, `ContinuityHudSnapshot`, etc.)
// ============================================================================

/// Interactive Collar peer pairing wizard step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingWizardState {
    /// Idle — ready to graft a new peer.
    Idle,
    /// Outbound `PairChallenge` sent; awaiting remote `PairAccept` Collar proof.
    AwaitingCollarProof { peer_id: u64, device_hint: String },
    /// Peer verified by Collar proof; awaiting explicit user consent checkboxes.
    AwaitingConsent { peer_id: u64, device_name: String },
    /// Peer grafted and consented.
    Complete { peer_id: u64, device_name: String },
}

/// UI card view for a Collar-grafted peer in the Tether Continuity sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerCardView {
    pub peer_id: u64,
    pub device_name: String,
    /// Short deterministic hex fingerprint preview (e.g. `"1a2b:3c4d"`).
    pub fingerprint_short: String,
    pub granted_caps: ContinuityCaps,
    pub clipboard_consent: bool,
    pub dnd_consent: bool,
    pub teleport_consent: bool,
    pub paired_at_ms: u64,
    pub last_rx_seq: u64,
    pub status_badge: String,
}

/// High-level live clipboard synchronization indicator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardSyncStatus {
    /// No peer has clipboard consent enabled.
    Paused,
    /// Ready to receive clipboard offers from consented peers.
    Armed,
    /// Actively reassembling an inbound chunked clipboard offer.
    Syncing,
    /// Verified clipboard offer awaiting user Accept / Decline in toast.
    OfferPending,
}

/// Stage of an inbound clipboard toast notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardToastStage {
    /// Chunks are streaming in and being verified.
    Receiving,
    /// Full payload verified by SHA-256; user may Accept or Decline.
    ReadyForReview,
}

/// Live clipboard sync toast rendered in the Tether Continuity HUD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardToastState {
    pub transfer_id: u64,
    pub peer_id: u64,
    pub peer_name: String,
    pub mime_type: String,
    pub total_bytes: u64,
    pub received_chunks: u32,
    pub total_chunks: u32,
    /// Integer progress in `[0, 1000]` permille.
    pub progress_permille: u16,
    pub stage: ClipboardToastStage,
    pub preview_text: String,
    pub accept_label: &'static str,
    pub decline_label: &'static str,
}

/// Last clipboard payload explicitly accepted by the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppliedClipboardEntry {
    pub peer_id: u64,
    pub transfer_id: u64,
    pub mime_type: String,
    pub data: Vec<u8>,
}

/// Lifecycle stage of a cross-machine drag-and-drop transfer bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragUiState {
    /// Pointer crossed screen edge; awaiting drop or chunks.
    Hovering,
    /// Payload chunks actively transferring.
    Transferring,
    /// Drop verified and delivered.
    Completed,
    /// Transfer cancelled by user or remote peer.
    Cancelled { reason_code: u16 },
}

/// Cross-machine drag-and-drop transfer progress bar view-model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragTransferProgress {
    pub drag_id: u64,
    pub transfer_id: Option<u64>,
    pub peer_id: u64,
    pub peer_name: String,
    pub item_name: String,
    pub mime_type: String,
    pub edge: ScreenEdge,
    pub x: i32,
    pub y: i32,
    pub bytes_transferred: u64,
    pub total_bytes: u64,
    pub chunks_received: u32,
    pub total_chunks: u32,
    /// Integer progress in `[0, 1000]` permille (`1000 == 100.0%`).
    pub progress_permille: u16,
    pub state: DragUiState,
    pub cancel_label: &'static str,
}

/// Inbound `SXTP` tab-teleport offer submitted to the Tether Continuity receiver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncomingTabTeleport {
    pub teleport_id: u64,
    pub source_peer_id: u64,
    pub url_origin: String,
    pub full_url: String,
    pub page_title: String,
    pub remote_webgpu_240hz: bool,
    pub scroll_y: i32,
    pub received_at_ms: u64,
}

/// Rendered `SXTP` incoming tab-teleport notification card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabTeleportCard {
    pub teleport_id: u64,
    pub source_peer_id: u64,
    pub source_peer_name: String,
    pub url_origin: String,
    pub full_url: String,
    pub page_title: String,
    pub remote_webgpu_240hz: bool,
    pub badge_label: &'static str,
    pub scroll_y: i32,
    pub received_at_ms: u64,
    pub open_label: &'static str,
    pub decline_label: &'static str,
}

/// Classification for security / policy banners in the Tether Continuity HUD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecurityBannerKind {
    /// Rejected traffic from an ungrafted / untrusted peer.
    UntrustedPeer,
    /// Grafted peer attempted an action without explicit Collar consent.
    ConsentRequired,
    /// Invalid Collar pairing proof rejected.
    InvalidPairingProof,
    /// Replay or sequence violation detected.
    ReplayBlocked,
    /// Disallowed MIME type, oversized payload, or SHA-256 digest mismatch.
    PolicyViolation,
    /// Remote peer sent an explicit `SXCN` `Reject` frame.
    RemoteReject(RejectCode),
}

/// Alert banner rendered at the top of the Tether Continuity HUD on rejections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecurityBanner {
    pub kind: SecurityBannerKind,
    pub peer_id: Option<u64>,
    pub title: String,
    pub detail: String,
    pub action_hint: String,
    pub dismissible: bool,
}

/// Cumulative HUD telemetry counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContinuityHudStats {
    pub grafted_peer_count: usize,
    pub accepted_clipboards: u64,
    pub declined_clipboards: u64,
    pub completed_drops: u64,
    pub cancelled_drags: u64,
    pub opened_teleports: u64,
    pub declined_teleports: u64,
    pub rejected_untrusted: u64,
}

/// Immutable snapshot of the complete Tether Continuity HUD for rendering & tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContinuityHudSnapshot {
    pub session_id: u64,
    pub local_peer_id: u64,
    pub wizard: PairingWizardState,
    pub peers: Vec<PeerCardView>,
    pub clipboard_sync_status: ClipboardSyncStatus,
    pub clipboard_toast: Option<ClipboardToastState>,
    pub active_drag: Option<DragTransferProgress>,
    pub incoming_teleports: Vec<TabTeleportCard>,
    pub security_banner: Option<SecurityBanner>,
    pub status_line: String,
    pub stats: ContinuityHudStats,
}

// ============================================================================
// Internal Staging State
// ============================================================================

#[derive(Clone, Debug)]
struct PeerUiMeta {
    peer_id: u64,
    teleport_consent: bool,
}

#[derive(Clone, Debug)]
struct StagedClipboard {
    toast: ClipboardToastState,
    payload: Option<Vec<u8>>,
}

// ============================================================================
// TetherContinuityUi Controller
// ============================================================================

/// Live X9 Continuity, Collar Peer Pairing & `SXTP` Tab-Teleport UI controller.
pub struct TetherContinuityUi {
    session: ContinuitySession,
    peer_meta: Vec<PeerUiMeta>,
    wizard: PairingWizardState,
    staged_clipboard: Option<StagedClipboard>,
    applied_clipboard: Option<AppliedClipboardEntry>,
    active_drag: Option<DragTransferProgress>,
    incoming_teleports: Vec<TabTeleportCard>,
    security_banner: Option<SecurityBanner>,
    status_line: String,
    stats: ContinuityHudStats,
}

impl TetherContinuityUi {
    /// Creates a new [`TetherContinuityUi`] wrapping an existing [`ContinuitySession`].
    pub fn new(session: ContinuitySession) -> Self {
        Self {
            session,
            peer_meta: Vec::new(),
            wizard: PairingWizardState::Idle,
            staged_clipboard: None,
            applied_clipboard: None,
            active_drag: None,
            incoming_teleports: Vec::new(),
            security_banner: None,
            status_line: String::from("X9 Continuity idle. Use Graft Peer to pair a Collar node."),
            stats: ContinuityHudStats::default(),
        }
    }

    /// Creates a new [`TetherContinuityUi`] directly from a [`ContinuityConfig`].
    pub fn from_config(cfg: ContinuityConfig) -> Self {
        Self::new(ContinuitySession::new(cfg))
    }

    /// Borrows the underlying `SXCN` v1 [`ContinuitySession`].
    #[inline]
    pub fn session(&self) -> &ContinuitySession {
        &self.session
    }

    /// Mutably borrows the underlying `SXCN` v1 [`ContinuitySession`].
    #[inline]
    pub fn session_mut(&mut self) -> &mut ContinuitySession {
        &mut self.session
    }

    /// Pops the next queued outbound `SXCN` v1 wire frame from the session.
    #[inline]
    pub fn poll_tx_frame(&mut self) -> Option<Vec<u8>> {
        self.session.poll_tx_frame()
    }

    /// Returns the most recently user-accepted clipboard entry, if any.
    #[inline]
    pub fn applied_clipboard(&self) -> Option<&AppliedClipboardEntry> {
        self.applied_clipboard.as_ref()
    }

    /// Dispatches an interactive [`TetherUiAction`] from the user.
    pub fn handle_action(
        &mut self,
        action: TetherUiAction,
    ) -> Result<ContinuityUiEvent, ContinuityUiError> {
        match action {
            TetherUiAction::GraftPeer {
                peer_id,
                device_hint,
                nonce,
            } => {
                self.session.initiate_pairing(peer_id, nonce)?;
                let label = if device_hint.is_empty() {
                    format!("peer-{:x}", peer_id)
                } else {
                    device_hint
                };
                self.wizard = PairingWizardState::AwaitingCollarProof {
                    peer_id,
                    device_hint: label.clone(),
                };
                self.status_line = format!(
                    "Grafting Collar peer '{}' (0x{:x}) — awaiting proof...",
                    label, peer_id
                );
                Ok(ContinuityUiEvent::PairingChallengeQueued { peer_id })
            }
            TetherUiAction::ApproveCollarConsent {
                peer_id,
                clipboard_consent,
                dnd_consent,
                teleport_consent,
            } => {
                self.session
                    .grant_consent(peer_id, clipboard_consent, dnd_consent)?;
                self.set_peer_teleport_consent(peer_id, teleport_consent);
                let device_name = self.peer_display_name(peer_id);
                self.wizard = PairingWizardState::Complete {
                    peer_id,
                    device_name: device_name.clone(),
                };
                self.status_line = format!(
                    "Collar consent approved for '{}' (clipboard={}, dnd={}, teleport={}).",
                    device_name, clipboard_consent, dnd_consent, teleport_consent
                );
                Ok(ContinuityUiEvent::CollarConsentUpdated {
                    peer_id,
                    clipboard_consent,
                    dnd_consent,
                    teleport_consent,
                })
            }
            TetherUiAction::PrunePeer { peer_id } => {
                let removed = self.session.registry_mut().prune_peer(peer_id);
                if !removed {
                    return Err(ContinuityUiError::UnknownPeer(peer_id));
                }
                self.peer_meta.retain(|m| m.peer_id != peer_id);
                if self
                    .staged_clipboard
                    .as_ref()
                    .is_some_and(|c| c.toast.peer_id == peer_id)
                {
                    self.staged_clipboard = None;
                }
                if self
                    .active_drag
                    .as_ref()
                    .is_some_and(|d| d.peer_id == peer_id)
                {
                    self.active_drag = None;
                }
                self.incoming_teleports
                    .retain(|t| t.source_peer_id != peer_id);
                if matches!(
                    self.wizard,
                    PairingWizardState::AwaitingCollarProof { peer_id: p, .. }
                        | PairingWizardState::AwaitingConsent { peer_id: p, .. }
                        | PairingWizardState::Complete { peer_id: p, .. }
                        if p == peer_id
                ) {
                    self.wizard = PairingWizardState::Idle;
                }
                self.stats.grafted_peer_count = self.session.registry().len();
                self.status_line = format!(
                    "Pruned peer 0x{:x} from Collar trust registry.",
                    peer_id
                );
                Ok(ContinuityUiEvent::PeerPruned { peer_id })
            }
            TetherUiAction::SendClipboard {
                transfer_id,
                mime_type,
                payload,
            } => {
                let frame_count = self
                    .session
                    .send_clipboard(transfer_id, &mime_type, &payload)?;
                self.status_line = format!(
                    "Queued clipboard transfer #{} ({} bytes, {} frames).",
                    transfer_id,
                    payload.len(),
                    frame_count
                );
                Ok(ContinuityUiEvent::ClipboardOutboundQueued {
                    transfer_id,
                    frame_count,
                })
            }
            TetherUiAction::AcceptClipboardOffer { transfer_id } => {
                let Some(staged) = self.staged_clipboard.as_ref() else {
                    return Err(ContinuityUiError::UnknownClipboardOffer(transfer_id));
                };
                if staged.toast.transfer_id != transfer_id {
                    return Err(ContinuityUiError::UnknownClipboardOffer(transfer_id));
                }
                if staged.toast.stage != ClipboardToastStage::ReadyForReview {
                    return Err(ContinuityUiError::ClipboardNotReady(transfer_id));
                }
                let staged = self.staged_clipboard.take().unwrap();
                let data = staged.payload.unwrap_or_default();
                let entry = AppliedClipboardEntry {
                    peer_id: staged.toast.peer_id,
                    transfer_id,
                    mime_type: staged.toast.mime_type.clone(),
                    data: data.clone(),
                };
                self.applied_clipboard = Some(entry);
                self.stats.accepted_clipboards = self.stats.accepted_clipboards.saturating_add(1);
                self.status_line = format!(
                    "Accepted clipboard from '{}' ({} bytes).",
                    staged.toast.peer_name,
                    data.len()
                );
                Ok(ContinuityUiEvent::ClipboardApplied {
                    peer_id: staged.toast.peer_id,
                    transfer_id,
                    mime_type: staged.toast.mime_type,
                    data,
                })
            }
            TetherUiAction::DeclineClipboardOffer { transfer_id } => {
                let Some(staged) = self.staged_clipboard.as_ref() else {
                    return Err(ContinuityUiError::UnknownClipboardOffer(transfer_id));
                };
                if staged.toast.transfer_id != transfer_id {
                    return Err(ContinuityUiError::UnknownClipboardOffer(transfer_id));
                }
                let staged = self.staged_clipboard.take().unwrap();
                self.stats.declined_clipboards = self.stats.declined_clipboards.saturating_add(1);
                self.status_line = format!(
                    "Declined clipboard offer #{} from '{}'.",
                    transfer_id, staged.toast.peer_name
                );
                Ok(ContinuityUiEvent::ClipboardDeclined {
                    peer_id: staged.toast.peer_id,
                    transfer_id,
                })
            }
            TetherUiAction::CancelDrag {
                drag_id,
                reason_code,
            } => {
                let Some(drag) = self.active_drag.as_mut() else {
                    return Err(ContinuityUiError::UnknownDrag(drag_id));
                };
                if drag.drag_id != drag_id {
                    return Err(ContinuityUiError::UnknownDrag(drag_id));
                }
                self.session.send_drag_cancel(drag_id, reason_code)?;
                drag.state = DragUiState::Cancelled { reason_code };
                self.stats.cancelled_drags = self.stats.cancelled_drags.saturating_add(1);
                self.status_line = format!(
                    "Cancelled drag transfer #{} (reason={}).",
                    drag_id, reason_code
                );
                Ok(ContinuityUiEvent::DragTransferCancelled {
                    drag_id,
                    reason_code,
                })
            }
            TetherUiAction::OpenTeleportInKaleidoscope { teleport_id } => {
                let Some(pos) = self
                    .incoming_teleports
                    .iter()
                    .position(|t| t.teleport_id == teleport_id)
                else {
                    return Err(ContinuityUiError::UnknownTeleport(teleport_id));
                };
                let card = self.incoming_teleports.remove(pos);
                self.stats.opened_teleports = self.stats.opened_teleports.saturating_add(1);
                self.status_line = format!(
                    "Opened SXTP tab '{}' from '{}' in Kaleidoscope.",
                    card.url_origin, card.source_peer_name
                );
                Ok(ContinuityUiEvent::LaunchKaleidoscopeTab {
                    teleport_id: card.teleport_id,
                    source_peer_id: card.source_peer_id,
                    url_origin: card.url_origin,
                    full_url: card.full_url,
                    page_title: card.page_title,
                    remote_webgpu_240hz: card.remote_webgpu_240hz,
                    scroll_y: card.scroll_y,
                })
            }
            TetherUiAction::DeclineTeleport { teleport_id } => {
                let Some(pos) = self
                    .incoming_teleports
                    .iter()
                    .position(|t| t.teleport_id == teleport_id)
                else {
                    return Err(ContinuityUiError::UnknownTeleport(teleport_id));
                };
                let card = self.incoming_teleports.remove(pos);
                self.stats.declined_teleports = self.stats.declined_teleports.saturating_add(1);
                self.status_line = format!(
                    "Declined SXTP tab '{}' from '{}'.",
                    card.url_origin, card.source_peer_name
                );
                Ok(ContinuityUiEvent::TabTeleportDeclined {
                    teleport_id: card.teleport_id,
                    source_peer_id: card.source_peer_id,
                })
            }
            TetherUiAction::DismissSecurityBanner => {
                self.security_banner = None;
                self.status_line = String::from("Security banner dismissed.");
                Ok(ContinuityUiEvent::SecurityBannerDismissed)
            }
        }
    }

    /// Ingests a raw `SXCN` v1 wire frame, updates the HUD, and raises a security banner on policy rejection.
    pub fn ingest_wire_frame(
        &mut self,
        wire: &[u8],
        now_ms: u64,
    ) -> Result<ContinuityUiEvent, ContinuityUiError> {
        match self.session.receive_wire_frame(wire, now_ms) {
            Ok(ev) => Ok(self.apply_continuity_event(ev)),
            Err(err) => {
                self.record_protocol_error_banner(err);
                Err(ContinuityUiError::Protocol(err))
            }
        }
    }

    /// Ingests an `SXP9`-encapsulated `SXCN` wire frame and updates the HUD.
    pub fn ingest_sxp_frame(
        &mut self,
        sxp_wire: &[u8],
        now_ms: u64,
    ) -> Result<ContinuityUiEvent, ContinuityUiError> {
        match self.session.receive_sxp_frame(sxp_wire, now_ms) {
            Ok(ev) => Ok(self.apply_continuity_event(ev)),
            Err(err) => {
                self.record_protocol_error_banner(err);
                Err(ContinuityUiError::Protocol(err))
            }
        }
    }

    /// Ingests a pre-decoded [`ContinuityFrame`] and updates the HUD.
    pub fn ingest_frame(
        &mut self,
        frame: ContinuityFrame,
        now_ms: u64,
    ) -> Result<ContinuityUiEvent, ContinuityUiError> {
        match self.session.receive_frame(frame, now_ms) {
            Ok(ev) => Ok(self.apply_continuity_event(ev)),
            Err(err) => {
                self.record_protocol_error_banner(err);
                Err(ContinuityUiError::Protocol(err))
            }
        }
    }

    /// Receives an incoming `SXTP` tab-teleport notification offer, enforcing Collar trust & consent.
    pub fn receive_tab_teleport(
        &mut self,
        offer: IncomingTabTeleport,
    ) -> Result<ContinuityUiEvent, ContinuityUiError> {
        if !self.session.registry().is_trusted(offer.source_peer_id) {
            self.stats.rejected_untrusted = self.stats.rejected_untrusted.saturating_add(1);
            self.security_banner = Some(SecurityBanner {
                kind: SecurityBannerKind::UntrustedPeer,
                peer_id: Some(offer.source_peer_id),
                title: String::from("Untrusted Peer Rejected"),
                detail: format!(
                    "Blocked SXTP tab-teleport offer from ungrafted peer 0x{:x}.",
                    offer.source_peer_id
                ),
                action_hint: String::from("Use Graft Peer to verify Collar trust before accepting."),
                dismissible: true,
            });
            self.status_line = format!(
                "Blocked SXTP tab-teleport from untrusted peer 0x{:x}.",
                offer.source_peer_id
            );
            return Err(ContinuityUiError::Protocol(ContinuityError::UntrustedPeer(
                offer.source_peer_id,
            )));
        }
        if !self.has_teleport_consent(offer.source_peer_id) {
            let peer_name = self.peer_display_name(offer.source_peer_id);
            self.security_banner = Some(SecurityBanner {
                kind: SecurityBannerKind::ConsentRequired,
                peer_id: Some(offer.source_peer_id),
                title: String::from("Collar Consent Required"),
                detail: format!(
                    "Peer '{}' attempted SXTP tab teleport without explicit consent.",
                    peer_name
                ),
                action_hint: String::from("Approve Collar Consent for tab teleportation."),
                dismissible: true,
            });
            self.status_line = format!(
                "SXTP tab-teleport from '{}' blocked pending Collar consent.",
                peer_name
            );
            return Err(ContinuityUiError::TeleportConsentRequired(
                offer.source_peer_id,
            ));
        }
        if !is_safe_ui_text(&offer.url_origin, MAX_TELEPORT_TEXT_LEN, false)
            || !is_safe_ui_text(&offer.full_url, MAX_TELEPORT_TEXT_LEN, false)
            || !is_safe_ui_text(&offer.page_title, MAX_TELEPORT_TEXT_LEN, true)
        {
            return Err(ContinuityUiError::InvalidTeleportOffer);
        }
        if self.incoming_teleports.len() >= MAX_PENDING_TELEPORTS {
            return Err(ContinuityUiError::TeleportQueueFull);
        }

        let source_peer_name = self.peer_display_name(offer.source_peer_id);
        let badge_label = if offer.remote_webgpu_240hz {
            LABEL_BADGE_WEBGPU_240HZ
        } else {
            LABEL_BADGE_SXTP_CONTINUITY
        };
        let card = TabTeleportCard {
            teleport_id: offer.teleport_id,
            source_peer_id: offer.source_peer_id,
            source_peer_name: source_peer_name.clone(),
            url_origin: offer.url_origin.clone(),
            full_url: offer.full_url,
            page_title: offer.page_title,
            remote_webgpu_240hz: offer.remote_webgpu_240hz,
            badge_label,
            scroll_y: offer.scroll_y,
            received_at_ms: offer.received_at_ms,
            open_label: LABEL_OPEN_KALEIDOSCOPE,
            decline_label: LABEL_DECLINE_TELEPORT,
        };
        self.incoming_teleports.push(card);
        self.status_line = format!(
            "Incoming SXTP tab '{}' from '{}' [{}].",
            offer.url_origin, source_peer_name, badge_label
        );
        Ok(ContinuityUiEvent::TabTeleportOffered {
            teleport_id: offer.teleport_id,
            source_peer_id: offer.source_peer_id,
            url_origin: offer.url_origin,
            remote_webgpu_240hz: offer.remote_webgpu_240hz,
        })
    }

    /// Builds a complete, immutable [`ContinuityHudSnapshot`] for rendering.
    pub fn snapshot(&self) -> ContinuityHudSnapshot {
        let mut peers = Vec::with_capacity(self.peer_meta.len());
        let mut any_clipboard_consent = false;

        for meta in &self.peer_meta {
            if let Some(tp) = self.session.registry().get(meta.peer_id) {
                if tp.clipboard_consent {
                    any_clipboard_consent = true;
                }
                let status_badge = match (tp.clipboard_consent, tp.dnd_consent, meta.teleport_consent)
                {
                    (true, true, true) => String::from("Grafted · Full Consent"),
                    (false, false, false) => String::from("Grafted · Consent Pending"),
                    (c, d, t) => {
                        let mut parts = Vec::new();
                        if c {
                            parts.push("Clipboard");
                        }
                        if d {
                            parts.push("Drag");
                        }
                        if t {
                            parts.push("SXTP");
                        }
                        format!("Grafted · {}", parts.join("+"))
                    }
                };
                peers.push(PeerCardView {
                    peer_id: tp.peer_id,
                    device_name: tp.device_name.clone(),
                    fingerprint_short: format_fingerprint_short(&tp.collar_fingerprint),
                    granted_caps: tp.granted_caps,
                    clipboard_consent: tp.clipboard_consent,
                    dnd_consent: tp.dnd_consent,
                    teleport_consent: meta.teleport_consent,
                    paired_at_ms: tp.paired_at_ms,
                    last_rx_seq: tp.last_rx_seq,
                    status_badge,
                });
            }
        }

        let clipboard_sync_status = match self.staged_clipboard.as_ref() {
            Some(c) if c.toast.stage == ClipboardToastStage::ReadyForReview => {
                ClipboardSyncStatus::OfferPending
            }
            Some(_) => ClipboardSyncStatus::Syncing,
            None if any_clipboard_consent => ClipboardSyncStatus::Armed,
            None => ClipboardSyncStatus::Paused,
        };

        let mut stats = self.stats;
        stats.grafted_peer_count = peers.len();

        ContinuityHudSnapshot {
            session_id: self.session.session_id(),
            local_peer_id: self.session.local_peer_id(),
            wizard: self.wizard.clone(),
            peers,
            clipboard_sync_status,
            clipboard_toast: self.staged_clipboard.as_ref().map(|c| c.toast.clone()),
            active_drag: self.active_drag.clone(),
            incoming_teleports: self.incoming_teleports.clone(),
            security_banner: self.security_banner.clone(),
            status_line: self.status_line.clone(),
            stats,
        }
    }

    // ------------------------------------------------------------------------
    // Internal Event Dispatch & Helpers
    // ------------------------------------------------------------------------

    fn apply_continuity_event(&mut self, event: ContinuityEvent) -> ContinuityUiEvent {
        match event {
            ContinuityEvent::PeerPaired {
                peer_id,
                device_name,
                ..
            } => {
                self.ensure_peer_meta(peer_id);
                self.stats.grafted_peer_count = self.session.registry().len();
                self.wizard = PairingWizardState::AwaitingConsent {
                    peer_id,
                    device_name: device_name.clone(),
                };
                self.status_line = format!(
                    "Grafted Collar peer '{}' (0x{:x}) — approve consent to enable continuity.",
                    device_name, peer_id
                );
                ContinuityUiEvent::PeerGrafted {
                    peer_id,
                    device_name,
                }
            }
            ContinuityEvent::ClipboardOfferAccepted {
                peer_id,
                transfer_id,
                mime_type,
                total_size,
                chunk_count,
            } => {
                let peer_name = self.peer_display_name(peer_id);
                let toast = ClipboardToastState {
                    transfer_id,
                    peer_id,
                    peer_name: peer_name.clone(),
                    mime_type: mime_type.clone(),
                    total_bytes: total_size,
                    received_chunks: 0,
                    total_chunks: chunk_count,
                    progress_permille: 0,
                    stage: ClipboardToastStage::Receiving,
                    preview_text: format!("Receiving {} ({} bytes)...", mime_type, total_size),
                    accept_label: LABEL_ACCEPT_CLIPBOARD,
                    decline_label: LABEL_DECLINE_CLIPBOARD,
                };
                self.staged_clipboard = Some(StagedClipboard {
                    toast,
                    payload: None,
                });
                if let Some(drag) = self.active_drag.as_mut() {
                    if drag.peer_id == peer_id && drag.state != DragUiState::Completed {
                        drag.transfer_id = Some(transfer_id);
                        drag.total_chunks = chunk_count;
                        drag.total_bytes = total_size;
                        drag.state = DragUiState::Transferring;
                    }
                }
                self.status_line = format!(
                    "Receiving clipboard offer #{} from '{}' ({} chunks)...",
                    transfer_id, peer_name, chunk_count
                );
                ContinuityUiEvent::None
            }
            ContinuityEvent::ClipboardChunkReceived {
                peer_id,
                transfer_id,
                received_chunks,
                total_chunks,
                ..
            } => {
                let permille = calc_permille(received_chunks as u64, total_chunks as u64);
                if let Some(staged) = self.staged_clipboard.as_mut() {
                    if staged.toast.transfer_id == transfer_id {
                        staged.toast.received_chunks = received_chunks;
                        staged.toast.total_chunks = total_chunks;
                        staged.toast.progress_permille = permille;
                    }
                }
                if let Some(drag) = self.active_drag.as_mut() {
                    if drag.peer_id == peer_id && drag.transfer_id == Some(transfer_id) {
                        drag.chunks_received = received_chunks;
                        drag.total_chunks = total_chunks;
                        drag.progress_permille = permille;
                        drag.bytes_transferred = (drag.total_bytes.saturating_mul(permille as u64)) / 1000;
                        drag.state = DragUiState::Transferring;
                    }
                }
                ContinuityUiEvent::None
            }
            ContinuityEvent::ClipboardReady {
                peer_id,
                transfer_id,
                mime_type,
                data,
            } => {
                let peer_name = self.peer_display_name(peer_id);
                let total_bytes = data.len() as u64;
                let preview_text = build_clipboard_preview(&mime_type, &data);
                let total_chunks = self
                    .staged_clipboard
                    .as_ref()
                    .filter(|s| s.toast.transfer_id == transfer_id)
                    .map(|s| s.toast.total_chunks)
                    .unwrap_or(1);
                let toast = ClipboardToastState {
                    transfer_id,
                    peer_id,
                    peer_name: peer_name.clone(),
                    mime_type,
                    total_bytes,
                    received_chunks: total_chunks,
                    total_chunks,
                    progress_permille: 1000,
                    stage: ClipboardToastStage::ReadyForReview,
                    preview_text,
                    accept_label: LABEL_ACCEPT_CLIPBOARD,
                    decline_label: LABEL_DECLINE_CLIPBOARD,
                };
                self.staged_clipboard = Some(StagedClipboard {
                    toast,
                    payload: Some(data),
                });
                if let Some(drag) = self.active_drag.as_mut() {
                    if drag.peer_id == peer_id && drag.transfer_id == Some(transfer_id) {
                        drag.chunks_received = drag.total_chunks;
                        drag.bytes_transferred = drag.total_bytes;
                        drag.progress_permille = 1000;
                        drag.state = DragUiState::Transferring;
                    }
                }
                self.status_line = format!(
                    "Clipboard ready from '{}' ({} bytes) — Accept or Decline.",
                    peer_name, total_bytes
                );
                ContinuityUiEvent::None
            }
            ContinuityEvent::DragEntered {
                peer_id,
                drag_id,
                x,
                y,
                edge,
                mime_type,
                item_name,
                total_size,
            } => {
                let peer_name = self.peer_display_name(peer_id);
                self.active_drag = Some(DragTransferProgress {
                    drag_id,
                    transfer_id: None,
                    peer_id,
                    peer_name: peer_name.clone(),
                    item_name: item_name.clone(),
                    mime_type,
                    edge,
                    x,
                    y,
                    bytes_transferred: 0,
                    total_bytes: total_size,
                    chunks_received: 0,
                    total_chunks: 0,
                    progress_permille: 0,
                    state: DragUiState::Hovering,
                    cancel_label: LABEL_CANCEL_DRAG,
                });
                self.status_line = format!(
                    "Cross-machine drag '{}' entered from '{}' ({} bytes).",
                    item_name, peer_name, total_size
                );
                ContinuityUiEvent::None
            }
            ContinuityEvent::DragMoved {
                drag_id, x, y, ..
            } => {
                if let Some(drag) = self.active_drag.as_mut() {
                    if drag.drag_id == drag_id {
                        drag.x = x;
                        drag.y = y;
                    }
                }
                ContinuityUiEvent::None
            }
            ContinuityEvent::DragDropped {
                peer_id,
                drag_id,
                x,
                y,
                mime_type,
                item_name,
                data,
            } => {
                let byte_len = data.len() as u64;
                if let Some(drag) = self.active_drag.as_mut() {
                    if drag.drag_id == drag_id {
                        drag.x = x;
                        drag.y = y;
                        drag.bytes_transferred = byte_len;
                        drag.total_bytes = byte_len;
                        drag.progress_permille = 1000;
                        drag.state = DragUiState::Completed;
                    }
                }
                self.stats.completed_drops = self.stats.completed_drops.saturating_add(1);
                self.status_line = format!(
                    "Delivered dropped item '{}' ({} bytes).",
                    item_name, byte_len
                );
                ContinuityUiEvent::DragDropCompleted {
                    peer_id,
                    drag_id,
                    item_name,
                    mime_type,
                    data,
                }
            }
            ContinuityEvent::DragCancelled {
                drag_id,
                reason_code,
                ..
            } => {
                if let Some(drag) = self.active_drag.as_mut() {
                    if drag.drag_id == drag_id {
                        drag.state = DragUiState::Cancelled { reason_code };
                    }
                }
                self.stats.cancelled_drags = self.stats.cancelled_drags.saturating_add(1);
                self.status_line = format!(
                    "Remote peer cancelled drag #{} (reason={}).",
                    drag_id, reason_code
                );
                ContinuityUiEvent::DragTransferCancelled {
                    drag_id,
                    reason_code,
                }
            }
            ContinuityEvent::AckReceived { .. } => ContinuityUiEvent::None,
            ContinuityEvent::RejectReceived {
                peer_id,
                code,
                detail,
                ..
            } => {
                let kind = SecurityBannerKind::RemoteReject(code);
                self.security_banner = Some(SecurityBanner {
                    kind,
                    peer_id: Some(peer_id),
                    title: String::from("Remote Peer Rejected Frame"),
                    detail: format!("Peer 0x{:x} rejected request: {} ({:?})", peer_id, detail, code),
                    action_hint: String::from(LABEL_HOTSWAP_HINT),
                    dismissible: true,
                });
                self.status_line = format!("Remote peer 0x{:x} sent Reject ({:?}).", peer_id, code);
                ContinuityUiEvent::SecurityBannerRaised { kind }
            }
        }
    }

    fn record_protocol_error_banner(&mut self, err: ContinuityError) {
        let banner = match err {
            ContinuityError::UntrustedPeer(peer_id) => {
                self.stats.rejected_untrusted = self.stats.rejected_untrusted.saturating_add(1);
                SecurityBanner {
                    kind: SecurityBannerKind::UntrustedPeer,
                    peer_id: Some(peer_id),
                    title: String::from("Untrusted Peer Rejected"),
                    detail: format!(
                        "Blocked SXCN frame from ungrafted peer 0x{:x}.",
                        peer_id
                    ),
                    action_hint: String::from(
                        "Use Graft Peer to establish Collar trust before exchanging continuity data.",
                    ),
                    dismissible: true,
                }
            }
            ContinuityError::ConsentRequired(peer_id) => SecurityBanner {
                kind: SecurityBannerKind::ConsentRequired,
                peer_id: Some(peer_id),
                title: String::from("Collar Consent Required"),
                detail: format!(
                    "Grafted peer '{}' (0x{:x}) lacks explicit consent for this transfer.",
                    self.peer_display_name(peer_id),
                    peer_id
                ),
                action_hint: String::from(LABEL_APPROVE_COLLAR_CONSENT),
                dismissible: true,
            },
            ContinuityError::InvalidPairingProof | ContinuityError::UnexpectedPairAccept => {
                SecurityBanner {
                    kind: SecurityBannerKind::InvalidPairingProof,
                    peer_id: None,
                    title: String::from("Collar Proof Rejected"),
                    detail: String::from(
                        "Peer pairing response failed constant-time Collar proof verification.",
                    ),
                    action_hint: String::from(LABEL_REBOOT_HINT),
                    dismissible: true,
                }
            }
            ContinuityError::ReplayDetected { seq, last_seq } => SecurityBanner {
                kind: SecurityBannerKind::ReplayBlocked,
                peer_id: None,
                title: String::from("Replay Sequence Blocked"),
                detail: format!(
                    "Rejected non-monotonic SXCN sequence {} (last accepted {}).",
                    seq, last_seq
                ),
                action_hint: String::from(LABEL_HOTSWAP_HINT),
                dismissible: true,
            },
            other => SecurityBanner {
                kind: SecurityBannerKind::PolicyViolation,
                peer_id: None,
                title: String::from("Continuity Policy Violation"),
                detail: format!("Rejected SXCN continuity frame ({:?}).", other),
                action_hint: String::from("Verify peer capabilities and MIME policy."),
                dismissible: true,
            },
        };
        self.status_line = banner.title.clone();
        self.security_banner = Some(banner);
    }

    fn ensure_peer_meta(&mut self, peer_id: u64) {
        if !self.peer_meta.iter().any(|m| m.peer_id == peer_id) {
            self.peer_meta.push(PeerUiMeta {
                peer_id,
                teleport_consent: false,
            });
        }
    }

    fn set_peer_teleport_consent(&mut self, peer_id: u64, consent: bool) {
        if let Some(m) = self.peer_meta.iter_mut().find(|m| m.peer_id == peer_id) {
            m.teleport_consent = consent;
        } else {
            self.peer_meta.push(PeerUiMeta {
                peer_id,
                teleport_consent: consent,
            });
        }
    }

    fn has_teleport_consent(&self, peer_id: u64) -> bool {
        self.peer_meta
            .iter()
            .find(|m| m.peer_id == peer_id)
            .is_some_and(|m| m.teleport_consent)
    }

    fn peer_display_name(&self, peer_id: u64) -> String {
        self.session
            .registry()
            .get(peer_id)
            .map(|p| p.device_name.clone())
            .unwrap_or_else(|| format!("peer-{:x}", peer_id))
    }
}

// ============================================================================
// Pure `#![no_std]` Formatting & Validation Helpers
// ============================================================================

fn calc_permille(done: u64, total: u64) -> u16 {
    if total == 0 {
        return 1000;
    }
    let scaled = done.saturating_mul(1000) / total;
    scaled.min(1000) as u16
}

fn format_fingerprint_short(fp: &[u8; 32]) -> String {
    format!("{:02x}{:02x}:{:02x}{:02x}", fp[0], fp[1], fp[2], fp[3])
}

fn is_safe_ui_text(s: &str, max_len: usize, allow_empty: bool) -> bool {
    if (!allow_empty && s.is_empty()) || s.len() > max_len {
        return false;
    }
    !s.bytes().any(|b| b < 0x20 || b == 0x7F)
}

fn build_clipboard_preview(mime_type: &str, data: &[u8]) -> String {
    if mime_type.starts_with("text/") || mime_type == "application/json" {
        if let Ok(text) = core::str::from_utf8(data) {
            let mut out = String::new();
            for ch in text.chars() {
                if out.len() + ch.len_utf8() > MAX_CLIPBOARD_PREVIEW_BYTES {
                    out.push_str("...");
                    break;
                }
                if ch == '\n' || ch == '\r' || ch == '\t' {
                    out.push(' ');
                } else if !ch.is_control() {
                    out.push(ch);
                }
            }
            return out;
        }
    }
    format!("{} ({} bytes)", mime_type, data.len())
}

// ============================================================================
// Unit Tests (`rustc --edition=2021 --test -D warnings`)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use continuity_dnd::{encode_frame, ContinuityMessage, SxcnFlags};

    const SHARED_SECRET: [u8; 32] = [0x5A; 32];
    const SESSION_ID: u64 = 0x5E50_0035_0009;

    fn make_pair() -> (TetherContinuityUi, TetherContinuityUi) {
        let mut cfg_a = ContinuityConfig::new(
            SESSION_ID,
            0xA001,
            [0x1A; 32],
            "SexOS-Workstation",
            SHARED_SECRET,
        );
        cfg_a.max_chunk_bytes = 16;
        let mut cfg_b = ContinuityConfig::new(
            SESSION_ID,
            0xB002,
            [0x2B; 32],
            "SexOS-Laptop",
            SHARED_SECRET,
        );
        cfg_b.max_chunk_bytes = 16;
        (
            TetherContinuityUi::from_config(cfg_a),
            TetherContinuityUi::from_config(cfg_b),
        )
    }

    fn graft_and_consent(
        a: &mut TetherContinuityUi,
        b: &mut TetherContinuityUi,
        clipboard: bool,
        dnd: bool,
        teleport: bool,
    ) {
        let nonce = [0x77; 32];
        let ev = a
            .handle_action(TetherUiAction::GraftPeer {
                peer_id: 0xB002,
                device_hint: String::from("SexOS-Laptop"),
                nonce,
            })
            .expect("graft initiate");
        assert_eq!(
            ev,
            ContinuityUiEvent::PairingChallengeQueued { peer_id: 0xB002 }
        );

        let challenge_wire = a.poll_tx_frame().expect("challenge wire");
        let ev_b = b
            .ingest_wire_frame(&challenge_wire, 1000)
            .expect("b accepts challenge");
        assert_eq!(
            ev_b,
            ContinuityUiEvent::PeerGrafted {
                peer_id: 0xA001,
                device_name: String::from("SexOS-Workstation"),
            }
        );

        let accept_wire = b.poll_tx_frame().expect("accept wire");
        let ev_a = a
            .ingest_wire_frame(&accept_wire, 1005)
            .expect("a verifies accept");
        assert_eq!(
            ev_a,
            ContinuityUiEvent::PeerGrafted {
                peer_id: 0xB002,
                device_name: String::from("SexOS-Laptop"),
            }
        );

        a.handle_action(TetherUiAction::ApproveCollarConsent {
            peer_id: 0xB002,
            clipboard_consent: clipboard,
            dnd_consent: dnd,
            teleport_consent: teleport,
        })
        .expect("a consent");
        b.handle_action(TetherUiAction::ApproveCollarConsent {
            peer_id: 0xA001,
            clipboard_consent: clipboard,
            dnd_consent: dnd,
            teleport_consent: teleport,
        })
        .expect("b consent");
    }

    #[test]
    fn test_collar_peer_graft_consent_and_prune_workflow() {
        let (mut a, mut b) = make_pair();
        assert_eq!(a.snapshot().wizard, PairingWizardState::Idle);
        assert!(a.snapshot().peers.is_empty());

        // Step 1: GraftPeer -> AwaitingCollarProof
        a.handle_action(TetherUiAction::GraftPeer {
            peer_id: 0xB002,
            device_hint: String::from("SexOS-Laptop"),
            nonce: [0x42; 32],
        })
        .unwrap();
        assert_eq!(
            a.snapshot().wizard,
            PairingWizardState::AwaitingCollarProof {
                peer_id: 0xB002,
                device_hint: String::from("SexOS-Laptop"),
            }
        );

        // Step 2: Handshake -> AwaitingConsent, peer starts with zero consent
        let challenge = a.poll_tx_frame().unwrap();
        b.ingest_wire_frame(&challenge, 100).unwrap();
        let accept = b.poll_tx_frame().unwrap();
        a.ingest_wire_frame(&accept, 110).unwrap();

        let snap = a.snapshot();
        assert_eq!(
            snap.wizard,
            PairingWizardState::AwaitingConsent {
                peer_id: 0xB002,
                device_name: String::from("SexOS-Laptop"),
            }
        );
        assert_eq!(snap.peers.len(), 1);
        assert_eq!(snap.peers[0].fingerprint_short, "2b2b:2b2b");
        assert!(!snap.peers[0].clipboard_consent);
        assert!(!snap.peers[0].dnd_consent);
        assert!(!snap.peers[0].teleport_consent);
        assert_eq!(snap.peers[0].status_badge, "Grafted · Consent Pending");
        assert_eq!(snap.clipboard_sync_status, ClipboardSyncStatus::Paused);

        // Step 3: ApproveCollarConsent -> Complete & Armed
        a.handle_action(TetherUiAction::ApproveCollarConsent {
            peer_id: 0xB002,
            clipboard_consent: true,
            dnd_consent: true,
            teleport_consent: true,
        })
        .unwrap();
        let snap = a.snapshot();
        assert_eq!(
            snap.wizard,
            PairingWizardState::Complete {
                peer_id: 0xB002,
                device_name: String::from("SexOS-Laptop"),
            }
        );
        assert_eq!(snap.peers[0].status_badge, "Grafted · Full Consent");
        assert_eq!(snap.clipboard_sync_status, ClipboardSyncStatus::Armed);

        // Step 4: PrunePeer -> removed cleanly
        let ev = a
            .handle_action(TetherUiAction::PrunePeer { peer_id: 0xB002 })
            .unwrap();
        assert_eq!(ev, ContinuityUiEvent::PeerPruned { peer_id: 0xB002 });
        let snap = a.snapshot();
        assert!(snap.peers.is_empty());
        assert_eq!(snap.wizard, PairingWizardState::Idle);
        assert_eq!(snap.clipboard_sync_status, ClipboardSyncStatus::Paused);
    }

    #[test]
    fn test_clipboard_offer_accept_and_decline_hud() {
        let (mut a, mut b) = make_pair();
        graft_and_consent(&mut a, &mut b, true, false, false);

        // Send multi-chunk clipboard payload from A -> B
        let payload = b"SexOS X9 Universal Clipboard Payload!";
        let ev = a
            .handle_action(TetherUiAction::SendClipboard {
                transfer_id: 7001,
                mime_type: String::from("text/plain"),
                payload: payload.to_vec(),
            })
            .unwrap();
        assert!(matches!(
            ev,
            ContinuityUiEvent::ClipboardOutboundQueued {
                transfer_id: 7001,
                frame_count: 4
            }
        ));

        // Feed offer + first chunk -> Syncing, not ready to accept yet
        let offer_wire = a.poll_tx_frame().unwrap();
        b.ingest_wire_frame(&offer_wire, 200).unwrap();
        assert_eq!(b.snapshot().clipboard_sync_status, ClipboardSyncStatus::Syncing);
        assert_eq!(
            b.handle_action(TetherUiAction::AcceptClipboardOffer { transfer_id: 7001 }),
            Err(ContinuityUiError::ClipboardNotReady(7001))
        );

        // Drain remaining chunks -> ReadyForReview
        while let Some(wire) = a.poll_tx_frame() {
            b.ingest_wire_frame(&wire, 210).unwrap();
        }
        let snap = b.snapshot();
        assert_eq!(snap.clipboard_sync_status, ClipboardSyncStatus::OfferPending);
        let toast = snap.clipboard_toast.expect("clipboard toast");
        assert_eq!(toast.stage, ClipboardToastStage::ReadyForReview);
        assert_eq!(toast.progress_permille, 1000);
        assert_eq!(toast.accept_label, LABEL_ACCEPT_CLIPBOARD);
        assert_eq!(toast.decline_label, LABEL_DECLINE_CLIPBOARD);
        assert!(toast.preview_text.contains("SexOS X9 Universal Clipboard"));

        // Accept clipboard offer
        let applied = b
            .handle_action(TetherUiAction::AcceptClipboardOffer { transfer_id: 7001 })
            .unwrap();
        assert_eq!(
            applied,
            ContinuityUiEvent::ClipboardApplied {
                peer_id: 0xA001,
                transfer_id: 7001,
                mime_type: String::from("text/plain"),
                data: payload.to_vec(),
            }
        );
        assert_eq!(b.applied_clipboard().unwrap().data, payload);
        assert_eq!(b.snapshot().stats.accepted_clipboards, 1);
        assert!(b.snapshot().clipboard_toast.is_none());

        // Second offer -> Decline
        a.handle_action(TetherUiAction::SendClipboard {
            transfer_id: 7002,
            mime_type: String::from("text/plain"),
            payload: b"discard me".to_vec(),
        })
        .unwrap();
        while let Some(wire) = a.poll_tx_frame() {
            b.ingest_wire_frame(&wire, 300).unwrap();
        }
        let declined = b
            .handle_action(TetherUiAction::DeclineClipboardOffer { transfer_id: 7002 })
            .unwrap();
        assert_eq!(
            declined,
            ContinuityUiEvent::ClipboardDeclined {
                peer_id: 0xA001,
                transfer_id: 7002,
            }
        );
        assert_eq!(b.snapshot().stats.declined_clipboards, 1);
        assert_eq!(b.applied_clipboard().unwrap().transfer_id, 7001);
    }

    #[test]
    fn test_drag_and_drop_progress_bar_and_completion() {
        let (mut a, mut b) = make_pair();
        graft_and_consent(&mut a, &mut b, true, true, false);

        let file_bytes = b"0123456789ABCDEF0123456789ABCDEF"; // 32 bytes = 2 chunks of 16
        let enter_wire = a
            .session_mut()
            .send_drag_enter(
                901,
                12,
                480,
                ScreenEdge::Left,
                "image/png",
                "render_tile.png",
                file_bytes,
                true,
            )
            .unwrap();
        let _ = a.poll_tx_frame();
        b.ingest_wire_frame(&enter_wire, 400).unwrap();

        let snap = b.snapshot();
        let drag = snap.active_drag.expect("active drag");
        assert_eq!(drag.state, DragUiState::Hovering);
        assert_eq!(drag.item_name, "render_tile.png");
        assert_eq!(drag.progress_permille, 0);

        // Move drag pointer
        let move_wire = a.session_mut().send_drag_move(901, 240, 512, 0).unwrap();
        let _ = a.poll_tx_frame();
        b.ingest_wire_frame(&move_wire, 405).unwrap();
        assert_eq!(b.snapshot().active_drag.as_ref().unwrap().x, 240);

        // Stream chunks backing the drag transfer
        a.session_mut()
            .send_clipboard(9001, "image/png", file_bytes)
            .unwrap();
        let offer = a.poll_tx_frame().unwrap();
        let chunk0 = a.poll_tx_frame().unwrap();
        let chunk1 = a.poll_tx_frame().unwrap();

        b.ingest_wire_frame(&offer, 410).unwrap();
        b.ingest_wire_frame(&chunk0, 415).unwrap();
        let mid = b.snapshot().active_drag.unwrap();
        assert_eq!(mid.state, DragUiState::Transferring);
        assert_eq!(mid.chunks_received, 1);
        assert_eq!(mid.total_chunks, 2);
        assert_eq!(mid.progress_permille, 500);

        b.ingest_wire_frame(&chunk1, 420).unwrap();
        let full = b.snapshot().active_drag.unwrap();
        assert_eq!(full.progress_permille, 1000);

        // Complete drop
        let drop_wire = a
            .session_mut()
            .send_drag_drop(901, 260, 520, 9001, Vec::new())
            .unwrap();
        let _ = a.poll_tx_frame();
        let ev = b.ingest_wire_frame(&drop_wire, 425).unwrap();
        assert_eq!(
            ev,
            ContinuityUiEvent::DragDropCompleted {
                peer_id: 0xA001,
                drag_id: 901,
                item_name: String::from("render_tile.png"),
                mime_type: String::from("image/png"),
                data: file_bytes.to_vec(),
            }
        );
        assert_eq!(
            b.snapshot().active_drag.unwrap().state,
            DragUiState::Completed
        );
        assert_eq!(b.snapshot().stats.completed_drops, 1);
    }

    #[test]
    fn test_drag_and_drop_user_cancel_queues_wire_cancel() {
        let (mut a, mut b) = make_pair();
        graft_and_consent(&mut a, &mut b, false, true, false);

        let enter_wire = a
            .session_mut()
            .send_drag_enter(
                902,
                0,
                100,
                ScreenEdge::Right,
                "application/pdf",
                "spec.pdf",
                b"pdf-bytes",
                false,
            )
            .unwrap();
        let _ = a.poll_tx_frame();
        b.ingest_wire_frame(&enter_wire, 500).unwrap();
        // Drain ACK queued by DragEnter
        while b.poll_tx_frame().is_some() {}

        let ev = b
            .handle_action(TetherUiAction::CancelDrag {
                drag_id: 902,
                reason_code: 7,
            })
            .unwrap();
        assert_eq!(
            ev,
            ContinuityUiEvent::DragTransferCancelled {
                drag_id: 902,
                reason_code: 7,
            }
        );
        assert_eq!(
            b.snapshot().active_drag.unwrap().state,
            DragUiState::Cancelled { reason_code: 7 }
        );
        assert_eq!(b.snapshot().stats.cancelled_drags, 1);

        // Verify DragCancel wire frame was queued on B's session
        let cancel_wire = b.poll_tx_frame().expect("cancel wire frame");
        let decoded = continuity_dnd::decode_frame(&cancel_wire).unwrap();
        assert_eq!(
            decoded.message,
            ContinuityMessage::DragCancel {
                drag_id: 902,
                reason_code: 7,
            }
        );
    }

    #[test]
    fn test_sxtp_tab_teleport_accept_in_kaleidoscope_and_decline() {
        let (mut a, mut b) = make_pair();
        graft_and_consent(&mut a, &mut b, true, true, true);

        let offer_gpu = IncomingTabTeleport {
            teleport_id: 501,
            source_peer_id: 0xB002,
            url_origin: String::from("https://webgpu.sexos.local"),
            full_url: String::from("https://webgpu.sexos.local/scene/240hz"),
            page_title: String::from("240 Hz WebGPU Showcase"),
            remote_webgpu_240hz: true,
            scroll_y: 420,
            received_at_ms: 9000,
        };
        let ev = a.receive_tab_teleport(offer_gpu).unwrap();
        assert_eq!(
            ev,
            ContinuityUiEvent::TabTeleportOffered {
                teleport_id: 501,
                source_peer_id: 0xB002,
                url_origin: String::from("https://webgpu.sexos.local"),
                remote_webgpu_240hz: true,
            }
        );

        let snap = a.snapshot();
        assert_eq!(snap.incoming_teleports.len(), 1);
        let card = &snap.incoming_teleports[0];
        assert_eq!(card.source_peer_name, "SexOS-Laptop");
        assert_eq!(card.url_origin, "https://webgpu.sexos.local");
        assert!(card.remote_webgpu_240hz);
        assert_eq!(card.badge_label, LABEL_BADGE_WEBGPU_240HZ);
        assert_eq!(card.open_label, LABEL_OPEN_KALEIDOSCOPE);
        assert_eq!(card.decline_label, LABEL_DECLINE_TELEPORT);

        // Open in Kaleidoscope
        let launch = a
            .handle_action(TetherUiAction::OpenTeleportInKaleidoscope { teleport_id: 501 })
            .unwrap();
        assert_eq!(
            launch,
            ContinuityUiEvent::LaunchKaleidoscopeTab {
                teleport_id: 501,
                source_peer_id: 0xB002,
                url_origin: String::from("https://webgpu.sexos.local"),
                full_url: String::from("https://webgpu.sexos.local/scene/240hz"),
                page_title: String::from("240 Hz WebGPU Showcase"),
                remote_webgpu_240hz: true,
                scroll_y: 420,
            }
        );
        assert!(a.snapshot().incoming_teleports.is_empty());
        assert_eq!(a.snapshot().stats.opened_teleports, 1);

        // Second tab without 240 Hz WebGPU -> Decline
        let offer_plain = IncomingTabTeleport {
            teleport_id: 502,
            source_peer_id: 0xB002,
            url_origin: String::from("https://docs.sexos.local"),
            full_url: String::from("https://docs.sexos.local/collar"),
            page_title: String::from("Collar Docs"),
            remote_webgpu_240hz: false,
            scroll_y: 0,
            received_at_ms: 9100,
        };
        a.receive_tab_teleport(offer_plain).unwrap();
        assert_eq!(
            a.snapshot().incoming_teleports[0].badge_label,
            LABEL_BADGE_SXTP_CONTINUITY
        );
        let declined = a
            .handle_action(TetherUiAction::DeclineTeleport { teleport_id: 502 })
            .unwrap();
        assert_eq!(
            declined,
            ContinuityUiEvent::TabTeleportDeclined {
                teleport_id: 502,
                source_peer_id: 0xB002,
            }
        );
        assert_eq!(a.snapshot().stats.declined_teleports, 1);
    }

    #[test]
    fn test_untrusted_peer_rejection_banner_for_sxcn_and_sxtp() {
        let (mut a, _b) = make_pair();

        // 1. Untrusted SXCN clipboard offer raises UntrustedPeer banner
        let rogue_frame = ContinuityFrame {
            session_id: SESSION_ID,
            peer_id: 0xDEAD_BEEF,
            seq: 1,
            flags: SxcnFlags::CONSENT_GRANTED,
            message: ContinuityMessage::ClipboardOffer {
                transfer_id: 1,
                total_size: 4,
                chunk_count: 1,
                payload_sha256: [0u8; 32],
                mime_type: String::from("text/plain"),
            },
        };
        let wire = encode_frame(&rogue_frame).unwrap();
        let err = a.ingest_wire_frame(&wire, 1000).unwrap_err();
        assert_eq!(
            err,
            ContinuityUiError::Protocol(ContinuityError::UntrustedPeer(0xDEAD_BEEF))
        );
        let snap = a.snapshot();
        let banner = snap.security_banner.expect("security banner");
        assert_eq!(banner.kind, SecurityBannerKind::UntrustedPeer);
        assert_eq!(banner.peer_id, Some(0xDEAD_BEEF));
        assert!(banner.title.contains("Untrusted Peer"));
        assert_eq!(snap.stats.rejected_untrusted, 1);

        // Dismiss banner
        assert_eq!(
            a.handle_action(TetherUiAction::DismissSecurityBanner)
                .unwrap(),
            ContinuityUiEvent::SecurityBannerDismissed
        );
        assert!(a.snapshot().security_banner.is_none());

        // 2. Untrusted SXTP tab-teleport also raises UntrustedPeer banner
        let rogue_tp = IncomingTabTeleport {
            teleport_id: 999,
            source_peer_id: 0xBAD0_C0DE,
            url_origin: String::from("https://rogue.example"),
            full_url: String::from("https://rogue.example/x"),
            page_title: String::from("Rogue"),
            remote_webgpu_240hz: false,
            scroll_y: 0,
            received_at_ms: 1005,
        };
        let err = a.receive_tab_teleport(rogue_tp).unwrap_err();
        assert_eq!(
            err,
            ContinuityUiError::Protocol(ContinuityError::UntrustedPeer(0xBAD0_C0DE))
        );
        let snap = a.snapshot();
        assert!(snap.incoming_teleports.is_empty());
        assert_eq!(
            snap.security_banner.unwrap().kind,
            SecurityBannerKind::UntrustedPeer
        );
        assert_eq!(snap.stats.rejected_untrusted, 2);
    }

    #[test]
    fn test_sxtp_requires_explicit_teleport_consent() {
        let (mut a, mut b) = make_pair();
        // Grafted with clipboard+dnd consent, but teleport_consent = false
        graft_and_consent(&mut a, &mut b, true, true, false);

        let offer = IncomingTabTeleport {
            teleport_id: 601,
            source_peer_id: 0xB002,
            url_origin: String::from("https://kaleidoscope.sexos.local"),
            full_url: String::from("https://kaleidoscope.sexos.local/demo"),
            page_title: String::from("Demo"),
            remote_webgpu_240hz: true,
            scroll_y: 10,
            received_at_ms: 2000,
        };
        assert_eq!(
            a.receive_tab_teleport(offer),
            Err(ContinuityUiError::TeleportConsentRequired(0xB002))
        );
        let banner = a.snapshot().security_banner.expect("consent banner");
        assert_eq!(banner.kind, SecurityBannerKind::ConsentRequired);
        assert!(a.snapshot().incoming_teleports.is_empty());
    }

    #[test]
    fn test_pruning_peer_purges_staged_toast_drag_and_teleports() {
        let (mut a, mut b) = make_pair();
        graft_and_consent(&mut a, &mut b, true, true, true);

        // Stage a clipboard toast, an active drag, and an incoming teleport from B -> A
        b.handle_action(TetherUiAction::SendClipboard {
            transfer_id: 801,
            mime_type: String::from("text/plain"),
            payload: b"hello".to_vec(),
        })
        .unwrap();
        while let Some(w) = b.poll_tx_frame() {
            a.ingest_wire_frame(&w, 3000).unwrap();
        }
        let drag_w = b
            .session_mut()
            .send_drag_enter(
                802,
                10,
                20,
                ScreenEdge::Top,
                "text/plain",
                "note.txt",
                b"abc",
                false,
            )
            .unwrap();
        let _ = b.poll_tx_frame();
        a.ingest_wire_frame(&drag_w, 3005).unwrap();

        a.receive_tab_teleport(IncomingTabTeleport {
            teleport_id: 803,
            source_peer_id: 0xB002,
            url_origin: String::from("https://sexos.local"),
            full_url: String::from("https://sexos.local/"),
            page_title: String::from("SexOS"),
            remote_webgpu_240hz: false,
            scroll_y: 0,
            received_at_ms: 3010,
        })
        .unwrap();

        assert!(a.snapshot().clipboard_toast.is_some());
        assert!(a.snapshot().active_drag.is_some());
        assert_eq!(a.snapshot().incoming_teleports.len(), 1);

        // Prune peer B -> all pending UI artifacts from B are purged
        a.handle_action(TetherUiAction::PrunePeer { peer_id: 0xB002 })
            .unwrap();
        let snap = a.snapshot();
        assert!(snap.peers.is_empty());
        assert!(snap.clipboard_toast.is_none());
        assert!(snap.active_drag.is_none());
        assert!(snap.incoming_teleports.is_empty());
    }

    #[test]
    fn test_sxp9_encapsulated_continuity_frame_ingestion() {
        let (mut a, mut b) = make_pair();
        graft_and_consent(&mut a, &mut b, true, false, false);

        a.handle_action(TetherUiAction::SendClipboard {
            transfer_id: 950,
            mime_type: String::from("text/plain"),
            payload: b"SXP9 wrapped".to_vec(),
        })
        .unwrap();
        let mut sxp_seq = 1u32;
        while let Some(raw_sxcn) = a.poll_tx_frame() {
            let decoded = continuity_dnd::decode_frame(&raw_sxcn).unwrap();
            let sxp_wire = continuity_dnd::encode_sxp_continuity(sxp_seq, &decoded).unwrap();
            sxp_seq += 1;
            b.ingest_sxp_frame(&sxp_wire, 4000 + sxp_seq as u64).unwrap();
        }
        let toast = b.snapshot().clipboard_toast.expect("toast via SXP9");
        assert_eq!(toast.stage, ClipboardToastStage::ReadyForReview);
        assert_eq!(toast.preview_text, "SXP9 wrapped");
    }

    #[test]
    fn test_canonical_ui_terminology_audit() {
        let (mut a, mut b) = make_pair();
        graft_and_consent(&mut a, &mut b, true, true, true);

        // Collect all static labels + live rendered HUD strings
        let mut corpus: Vec<String> = CANONICAL_UI_LABELS
            .iter()
            .map(|s| String::from(*s))
            .collect();
        let snap = a.snapshot();
        corpus.push(snap.status_line);
        for p in snap.peers {
            corpus.push(p.status_badge);
        }

        let joined = corpus.join(" | ").to_ascii_lowercase();

        // Must contain canonical SexOS UI verbs
        for required in ["graft", "prune", "hotswap", "reboot"] {
            assert!(
                joined.contains(required),
                "missing canonical SexOS UI term: {}",
                required
            );
        }

        // Must contain ZERO forbidden legacy terms (constructed without literal banned tokens)
        let banned: [&str; 4] = [
            concat!("su", "do"),
            concat!("uid", " 0"),
            concat!("hot", "wire"),
            concat!("in", "ject"),
        ];
        for bad in banned {
            assert!(
                !joined.contains(bad),
                "forbidden legacy UI term found in Tether Continuity UI: {}",
                bad
            );
        }
    }
}
