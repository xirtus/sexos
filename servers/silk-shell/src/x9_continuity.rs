// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Universal Drag-and-Drop and X9 Continuity
//! Clipboard Bridge (`X9ContinuityBridge`) for Silk Shell.
//!
//! Uses pure integer arithmetic only (compatible with `x86_64-sex.json` `+soft-float`).
//! Enforces Collar consent gating, per-offer TTL expiration, payload size caps, and
//! sliding-window rate limits on all cross-device continuity transfers.

#![allow(dead_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Default maximum clipboard offer payload size (16 MiB).
pub const DEFAULT_MAX_CLIPBOARD_BYTES: u64 = 16 * 1024 * 1024;
/// Default maximum cross-edge drag-and-drop payload size (64 MiB).
pub const DEFAULT_MAX_DRAG_PAYLOAD_BYTES: u64 = 64 * 1024 * 1024;
/// Default clipboard offer TTL (60 seconds).
pub const DEFAULT_OFFER_TTL_MS: u64 = 60_000;
/// Default sliding-window duration for continuity rate limiting (10 seconds).
pub const DEFAULT_RATE_WINDOW_MS: u64 = 10_000;
/// Default maximum offers / handoffs accepted per rate window.
pub const DEFAULT_MAX_EVENTS_PER_WINDOW: u16 = 10;
/// Default maximum retained clipboard offers.
pub const DEFAULT_MAX_PENDING_OFFERS: usize = 16;

/// Device form factor for a paired X9 Continuity peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X9DeviceClass {
    Desktop,
    Laptop,
    Tablet,
    Phone,
}

impl X9DeviceClass {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Laptop => "Laptop",
            Self::Tablet => "Tablet",
            Self::Phone => "Phone",
        }
    }
}

/// Screen edge mapped to an adjacent X9 Continuity peer for cross-edge drag handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenEdge {
    Left,
    Right,
    Top,
    Bottom,
}

impl ScreenEdge {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Left => "Left Edge",
            Self::Right => "Right Edge",
            Self::Top => "Top Edge",
            Self::Bottom => "Bottom Edge",
        }
    }
}

/// Paired X9 Continuity peer record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct X9Peer {
    pub id: u64,
    pub name: String,
    pub device_class: X9DeviceClass,
    pub screen_edge: Option<ScreenEdge>,
    pub trusted: bool,
    pub paired_at_ms: u64,
    pub last_seen_ms: u64,
}

impl X9Peer {
    pub fn new(
        id: u64,
        name: &str,
        device_class: X9DeviceClass,
        screen_edge: Option<ScreenEdge>,
        trusted: bool,
        paired_at_ms: u64,
    ) -> Self {
        Self {
            id,
            name: String::from(name),
            device_class,
            screen_edge,
            trusted,
            paired_at_ms,
            last_seen_ms: paired_at_ms,
        }
    }
}

/// Lifecycle state of an X9 Continuity clipboard offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfferStatus {
    /// Awaiting explicit Collar consent from the local user.
    PendingConsent,
    /// Approved by Collar and ready to paste locally.
    Accepted,
    /// Explicitly declined by the user or Collar policy.
    Rejected,
    /// Exceeded its TTL before acceptance.
    Expired,
}

/// Cross-device clipboard offer received over X9 Continuity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardOffer {
    pub offer_id: u64,
    pub source_peer_id: u64,
    pub mime_type: String,
    pub size_bytes: u64,
    pub created_at_ms: u64,
    pub ttl_ms: u64,
    pub collar_consented: bool,
    pub status: OfferStatus,
}

impl ClipboardOffer {
    /// Returns `true` when `now_ms` has passed `created_at_ms + ttl_ms`.
    #[inline]
    pub const fn is_expired_at(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.created_at_ms) >= self.ttl_ms
    }
}

/// Safety caps enforced by `X9ContinuityBridge`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContinuityLimits {
    pub max_clipboard_bytes: u64,
    pub max_drag_payload_bytes: u64,
    pub default_offer_ttl_ms: u64,
    pub rate_window_ms: u64,
    pub max_events_per_window: u16,
    pub max_pending_offers: usize,
}

impl Default for ContinuityLimits {
    fn default() -> Self {
        Self {
            max_clipboard_bytes: DEFAULT_MAX_CLIPBOARD_BYTES,
            max_drag_payload_bytes: DEFAULT_MAX_DRAG_PAYLOAD_BYTES,
            default_offer_ttl_ms: DEFAULT_OFFER_TTL_MS,
            rate_window_ms: DEFAULT_RATE_WINDOW_MS,
            max_events_per_window: DEFAULT_MAX_EVENTS_PER_WINDOW,
            max_pending_offers: DEFAULT_MAX_PENDING_OFFERS,
        }
    }
}

/// Reason a cross-edge drag-and-drop handoff was cancelled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragCancelReason {
    UserCancelled,
    CollarDenied,
    PeerRevoked,
    PeerDisconnected,
    SizeLimitExceeded,
}

/// Cross-edge Universal Drag-and-Drop handoff state machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DragHandoffState {
    Idle,
    DraggingLocal {
        drag_id: u64,
        mime_type: String,
        size_bytes: u64,
        pointer_x: i32,
        pointer_y: i32,
    },
    CrossingEdge {
        drag_id: u64,
        edge: ScreenEdge,
        target_peer_id: u64,
        mime_type: String,
        size_bytes: u64,
        collar_consented: bool,
    },
    RemoteHover {
        drag_id: u64,
        edge: ScreenEdge,
        target_peer_id: u64,
        remote_x: i32,
        remote_y: i32,
        mime_type: String,
        size_bytes: u64,
    },
    Dropped {
        drag_id: u64,
        target_peer_id: u64,
        mime_type: String,
        size_bytes: u64,
        completed_at_ms: u64,
    },
    Cancelled {
        drag_id: u64,
        reason: DragCancelReason,
    },
}

impl DragHandoffState {
    /// Short human-readable state label for status pills and diagnostics.
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::DraggingLocal { .. } => "Dragging Local",
            Self::CrossingEdge { .. } => "Crossing Edge",
            Self::RemoteHover { .. } => "Remote Hover",
            Self::Dropped { .. } => "Dropped",
            Self::Cancelled { .. } => "Cancelled",
        }
    }
}

/// Errors returned by `X9ContinuityBridge`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinuityError {
    InvalidPeerId,
    UnknownPeer(u64),
    UntrustedPeer(u64),
    NoTrustedPeerOnEdge(ScreenEdge),
    EmptyMimeType,
    SizeLimitExceeded { size_bytes: u64, max_bytes: u64 },
    RateLimitExceeded,
    OfferNotFound(u64),
    OfferExpired(u64),
    OfferNotPending(u64),
    InvalidDragTransition,
}

impl ContinuityError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidPeerId => "X9 peer identifier must be non-zero",
            Self::UnknownPeer(_) => "X9 peer is not paired",
            Self::UntrustedPeer(_) => "X9 peer is not trusted by Collar",
            Self::NoTrustedPeerOnEdge(_) => "No trusted X9 peer mapped to that screen edge",
            Self::EmptyMimeType => "Continuity MIME type must not be empty",
            Self::SizeLimitExceeded { .. } => "Continuity payload exceeds safety size cap",
            Self::RateLimitExceeded => "Continuity transfer rate limit exceeded",
            Self::OfferNotFound(_) => "Clipboard offer not found",
            Self::OfferExpired(_) => "Clipboard offer expired before Collar approval",
            Self::OfferNotPending(_) => "Clipboard offer is no longer pending consent",
            Self::InvalidDragTransition => "Invalid drag-and-drop handoff state transition",
        }
    }
}

/// Compact summary of `X9ContinuityBridge` state for `DesktopHub`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContinuitySummary {
    pub trusted_peers: usize,
    pub pending_clipboard_offers: usize,
    pub drag_state_label: &'static str,
}

/// Universal Drag-and-Drop and X9 Continuity Clipboard bridge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct X9ContinuityBridge {
    limits: ContinuityLimits,
    peers: Vec<X9Peer>,
    offers: Vec<ClipboardOffer>,
    drag_state: DragHandoffState,
    recent_event_timestamps: Vec<u64>,
    next_offer_id: u64,
    next_drag_id: u64,
}

impl Default for X9ContinuityBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl X9ContinuityBridge {
    /// Create a new `X9ContinuityBridge` with default safety limits.
    pub fn new() -> Self {
        Self::with_limits(ContinuityLimits::default())
    }

    /// Create a new `X9ContinuityBridge` with custom safety limits.
    pub fn with_limits(limits: ContinuityLimits) -> Self {
        Self {
            limits,
            peers: Vec::new(),
            offers: Vec::new(),
            drag_state: DragHandoffState::Idle,
            recent_event_timestamps: Vec::new(),
            next_offer_id: 1,
            next_drag_id: 1,
        }
    }

    #[inline]
    pub const fn limits(&self) -> ContinuityLimits {
        self.limits
    }

    #[inline]
    pub fn peers(&self) -> &[X9Peer] {
        &self.peers
    }

    #[inline]
    pub fn offers(&self) -> &[ClipboardOffer] {
        &self.offers
    }

    #[inline]
    pub fn drag_state(&self) -> &DragHandoffState {
        &self.drag_state
    }

    /// Register or update a paired X9 peer.
    pub fn register_peer(&mut self, peer: X9Peer) -> Result<(), ContinuityError> {
        if peer.id == 0 {
            return Err(ContinuityError::InvalidPeerId);
        }
        if let Some(existing) = self.peers.iter_mut().find(|p| p.id == peer.id) {
            *existing = peer;
        } else {
            self.peers.push(peer);
        }
        Ok(())
    }

    /// Update trust state for a paired peer. Revoking trust cancels any active drag targeting
    /// that peer and rejects its pending clipboard offers.
    pub fn set_peer_trusted(&mut self, peer_id: u64, trusted: bool) -> Result<(), ContinuityError> {
        let Some(peer) = self.peers.iter_mut().find(|p| p.id == peer_id) else {
            return Err(ContinuityError::UnknownPeer(peer_id));
        };
        peer.trusted = trusted;
        if !trusted {
            for offer in &mut self.offers {
                if offer.source_peer_id == peer_id && offer.status == OfferStatus::PendingConsent {
                    offer.status = OfferStatus::Rejected;
                }
            }
            let active_for_peer = match &self.drag_state {
                DragHandoffState::CrossingEdge {
                    drag_id,
                    target_peer_id,
                    ..
                }
                | DragHandoffState::RemoteHover {
                    drag_id,
                    target_peer_id,
                    ..
                } if *target_peer_id == peer_id => Some(*drag_id),
                _ => None,
            };
            if let Some(drag_id) = active_for_peer {
                self.drag_state = DragHandoffState::Cancelled {
                    drag_id,
                    reason: DragCancelReason::PeerRevoked,
                };
            }
        }
        Ok(())
    }

    /// Find a trusted peer mapped to `edge`.
    pub fn trusted_peer_on_edge(&self, edge: ScreenEdge) -> Option<&X9Peer> {
        self.peers
            .iter()
            .find(|p| p.trusted && p.screen_edge == Some(edge))
    }

    /// Count of currently trusted X9 peers.
    pub fn trusted_peer_count(&self) -> usize {
        self.peers.iter().filter(|p| p.trusted).count()
    }

    /// Enforce sliding-window rate limit for incoming offers and drag handoffs.
    fn record_rate_event(&mut self, now_ms: u64) -> Result<(), ContinuityError> {
        let window = self.limits.rate_window_ms;
        self.recent_event_timestamps
            .retain(|&ts| now_ms.saturating_sub(ts) < window);
        if self.recent_event_timestamps.len() >= self.limits.max_events_per_window as usize {
            return Err(ContinuityError::RateLimitExceeded);
        }
        self.recent_event_timestamps.push(now_ms);
        Ok(())
    }

    /// Receive a clipboard offer from a trusted X9 peer.
    /// The offer always enters `OfferStatus::PendingConsent` until explicitly approved by Collar.
    pub fn offer_clipboard(
        &mut self,
        source_peer_id: u64,
        mime_type: &str,
        size_bytes: u64,
        ttl_ms: Option<u64>,
        now_ms: u64,
    ) -> Result<u64, ContinuityError> {
        let Some(peer) = self.peers.iter_mut().find(|p| p.id == source_peer_id) else {
            return Err(ContinuityError::UnknownPeer(source_peer_id));
        };
        if !peer.trusted {
            return Err(ContinuityError::UntrustedPeer(source_peer_id));
        }
        peer.last_seen_ms = now_ms;

        let mime = mime_type.trim();
        if mime.is_empty() {
            return Err(ContinuityError::EmptyMimeType);
        }
        if size_bytes > self.limits.max_clipboard_bytes {
            return Err(ContinuityError::SizeLimitExceeded {
                size_bytes,
                max_bytes: self.limits.max_clipboard_bytes,
            });
        }
        self.record_rate_event(now_ms)?;

        // Expire overdue offers and enforce bounded offer history.
        self.expire_offers(now_ms);
        while self.offers.len() >= self.limits.max_pending_offers.max(1) {
            self.offers.remove(0);
        }

        let offer_id = self.next_offer_id;
        self.next_offer_id = self.next_offer_id.saturating_add(1);
        let effective_ttl = ttl_ms.unwrap_or(self.limits.default_offer_ttl_ms).max(1);

        self.offers.push(ClipboardOffer {
            offer_id,
            source_peer_id,
            mime_type: String::from(mime),
            size_bytes,
            created_at_ms: now_ms,
            ttl_ms: effective_ttl,
            collar_consented: false,
            status: OfferStatus::PendingConsent,
        });
        Ok(offer_id)
    }

    /// Approve a pending clipboard offer after explicit Collar consent.
    pub fn approve_clipboard_offer(
        &mut self,
        offer_id: u64,
        now_ms: u64,
    ) -> Result<&ClipboardOffer, ContinuityError> {
        let Some(idx) = self.offers.iter().position(|o| o.offer_id == offer_id) else {
            return Err(ContinuityError::OfferNotFound(offer_id));
        };
        if self.offers[idx].status != OfferStatus::PendingConsent {
            return Err(ContinuityError::OfferNotPending(offer_id));
        }
        if self.offers[idx].is_expired_at(now_ms) {
            self.offers[idx].status = OfferStatus::Expired;
            return Err(ContinuityError::OfferExpired(offer_id));
        }
        self.offers[idx].collar_consented = true;
        self.offers[idx].status = OfferStatus::Accepted;
        Ok(&self.offers[idx])
    }

    /// Reject a pending clipboard offer.
    pub fn reject_clipboard_offer(&mut self, offer_id: u64) -> Result<(), ContinuityError> {
        let Some(offer) = self.offers.iter_mut().find(|o| o.offer_id == offer_id) else {
            return Err(ContinuityError::OfferNotFound(offer_id));
        };
        if offer.status != OfferStatus::PendingConsent {
            return Err(ContinuityError::OfferNotPending(offer_id));
        }
        offer.status = OfferStatus::Rejected;
        Ok(())
    }

    /// Expire all pending clipboard offers whose TTL has elapsed at `now_ms`.
    pub fn expire_offers(&mut self, now_ms: u64) -> usize {
        let mut expired = 0;
        for offer in &mut self.offers {
            if offer.status == OfferStatus::PendingConsent && offer.is_expired_at(now_ms) {
                offer.status = OfferStatus::Expired;
                expired += 1;
            }
        }
        expired
    }

    /// Number of clipboard offers currently awaiting Collar consent.
    pub fn pending_offer_count(&self) -> usize {
        self.offers
            .iter()
            .filter(|o| o.status == OfferStatus::PendingConsent)
            .count()
    }

    // -----------------------------------------------------------------------
    // Cross-Edge Universal Drag-and-Drop Handoff State Machine
    // -----------------------------------------------------------------------

    /// Begin a local drag operation (`Idle`/`Dropped`/`Cancelled` -> `DraggingLocal`).
    pub fn begin_local_drag(
        &mut self,
        mime_type: &str,
        size_bytes: u64,
        pointer_x: i32,
        pointer_y: i32,
        now_ms: u64,
    ) -> Result<u64, ContinuityError> {
        if !matches!(
            self.drag_state,
            DragHandoffState::Idle
                | DragHandoffState::Dropped { .. }
                | DragHandoffState::Cancelled { .. }
        ) {
            return Err(ContinuityError::InvalidDragTransition);
        }
        let mime = mime_type.trim();
        if mime.is_empty() {
            return Err(ContinuityError::EmptyMimeType);
        }
        if size_bytes > self.limits.max_drag_payload_bytes {
            return Err(ContinuityError::SizeLimitExceeded {
                size_bytes,
                max_bytes: self.limits.max_drag_payload_bytes,
            });
        }
        self.record_rate_event(now_ms)?;

        let drag_id = self.next_drag_id;
        self.next_drag_id = self.next_drag_id.saturating_add(1);
        self.drag_state = DragHandoffState::DraggingLocal {
            drag_id,
            mime_type: String::from(mime),
            size_bytes,
            pointer_x,
            pointer_y,
        };
        Ok(drag_id)
    }

    /// Transition an active local drag across `edge` toward the mapped trusted X9 peer
    /// (`DraggingLocal` -> `CrossingEdge`).
    pub fn cross_screen_edge(&mut self, edge: ScreenEdge) -> Result<u64, ContinuityError> {
        let (drag_id, mime_type, size_bytes) = match &self.drag_state {
            DragHandoffState::DraggingLocal {
                drag_id,
                mime_type,
                size_bytes,
                ..
            } => (*drag_id, mime_type.clone(), *size_bytes),
            _ => return Err(ContinuityError::InvalidDragTransition),
        };
        let Some(peer) = self.trusted_peer_on_edge(edge) else {
            return Err(ContinuityError::NoTrustedPeerOnEdge(edge));
        };
        let target_peer_id = peer.id;
        self.drag_state = DragHandoffState::CrossingEdge {
            drag_id,
            edge,
            target_peer_id,
            mime_type,
            size_bytes,
            collar_consented: false,
        };
        Ok(target_peer_id)
    }

    /// Resolve Collar consent at the screen edge:
    /// - `collar_consented == true`: `CrossingEdge` -> `RemoteHover`
    /// - `collar_consented == false`: `CrossingEdge` -> `Cancelled(CollarDenied)`
    pub fn confirm_edge_handoff(
        &mut self,
        collar_consented: bool,
        remote_x: i32,
        remote_y: i32,
    ) -> Result<&DragHandoffState, ContinuityError> {
        let (drag_id, edge, target_peer_id, mime_type, size_bytes) = match &self.drag_state {
            DragHandoffState::CrossingEdge {
                drag_id,
                edge,
                target_peer_id,
                mime_type,
                size_bytes,
                ..
            } => (
                *drag_id,
                *edge,
                *target_peer_id,
                mime_type.clone(),
                *size_bytes,
            ),
            _ => return Err(ContinuityError::InvalidDragTransition),
        };

        if !collar_consented {
            self.drag_state = DragHandoffState::Cancelled {
                drag_id,
                reason: DragCancelReason::CollarDenied,
            };
            return Ok(&self.drag_state);
        }

        self.drag_state = DragHandoffState::RemoteHover {
            drag_id,
            edge,
            target_peer_id,
            remote_x,
            remote_y,
            mime_type,
            size_bytes,
        };
        Ok(&self.drag_state)
    }

    /// Update pointer coordinates while hovering on the remote X9 peer (`RemoteHover`).
    pub fn update_remote_hover(
        &mut self,
        remote_x: i32,
        remote_y: i32,
    ) -> Result<(), ContinuityError> {
        match &mut self.drag_state {
            DragHandoffState::RemoteHover {
                remote_x: rx,
                remote_y: ry,
                ..
            } => {
                *rx = remote_x;
                *ry = remote_y;
                Ok(())
            }
            _ => Err(ContinuityError::InvalidDragTransition),
        }
    }

    /// Complete the drop on the remote X9 peer (`RemoteHover` -> `Dropped`).
    pub fn complete_remote_drop(
        &mut self,
        now_ms: u64,
    ) -> Result<&DragHandoffState, ContinuityError> {
        let (drag_id, target_peer_id, mime_type, size_bytes) = match &self.drag_state {
            DragHandoffState::RemoteHover {
                drag_id,
                target_peer_id,
                mime_type,
                size_bytes,
                ..
            } => (*drag_id, *target_peer_id, mime_type.clone(), *size_bytes),
            _ => return Err(ContinuityError::InvalidDragTransition),
        };
        self.drag_state = DragHandoffState::Dropped {
            drag_id,
            target_peer_id,
            mime_type,
            size_bytes,
            completed_at_ms: now_ms,
        };
        Ok(&self.drag_state)
    }

    /// Cancel an active drag handoff (`DraggingLocal` / `CrossingEdge` / `RemoteHover` -> `Cancelled`).
    pub fn cancel_drag(&mut self, reason: DragCancelReason) -> Result<(), ContinuityError> {
        let drag_id = match &self.drag_state {
            DragHandoffState::DraggingLocal { drag_id, .. }
            | DragHandoffState::CrossingEdge { drag_id, .. }
            | DragHandoffState::RemoteHover { drag_id, .. } => *drag_id,
            _ => return Err(ContinuityError::InvalidDragTransition),
        };
        self.drag_state = DragHandoffState::Cancelled { drag_id, reason };
        Ok(())
    }

    /// Reset drag state machine back to `Idle`.
    pub fn reset_drag(&mut self) {
        self.drag_state = DragHandoffState::Idle;
    }

    /// Build a canonical Collar consent prompt for a pending clipboard offer.
    pub fn consent_prompt_for_offer(&self, offer_id: u64) -> Option<String> {
        let offer = self.offers.iter().find(|o| o.offer_id == offer_id)?;
        let peer_name = self
            .peers
            .iter()
            .find(|p| p.id == offer.source_peer_id)
            .map(|p| p.name.as_str())
            .unwrap_or("Unknown Peer");
        Some(format!(
            "Collar Consent: Accept X9 clipboard offer ({}, {} bytes) from {}",
            offer.mime_type, offer.size_bytes, peer_name
        ))
    }

    /// Build a canonical Collar consent prompt for an active edge-crossing drag handoff.
    pub fn consent_prompt_for_drag(&self) -> Option<String> {
        match &self.drag_state {
            DragHandoffState::CrossingEdge {
                edge,
                target_peer_id,
                mime_type,
                size_bytes,
                ..
            } => {
                let peer_name = self
                    .peers
                    .iter()
                    .find(|p| p.id == *target_peer_id)
                    .map(|p| p.name.as_str())
                    .unwrap_or("X9 Peer");
                Some(format!(
                    "Collar Consent: Handoff drag ({}, {} bytes) across {} to {}",
                    mime_type,
                    size_bytes,
                    edge.label(),
                    peer_name
                ))
            }
            _ => None,
        }
    }

    /// Compact status summary for `DesktopHub`.
    pub fn summary(&self) -> ContinuitySummary {
        ContinuitySummary {
            trusted_peers: self.trusted_peer_count(),
            pending_clipboard_offers: self.pending_offer_count(),
            drag_state_label: self.drag_state.label(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bridge() -> X9ContinuityBridge {
        let mut bridge = X9ContinuityBridge::new();
        bridge
            .register_peer(X9Peer::new(
                1,
                "SilkBook-Pro",
                X9DeviceClass::Laptop,
                Some(ScreenEdge::Right),
                true,
                1_000,
            ))
            .unwrap();
        bridge
            .register_peer(X9Peer::new(
                2,
                "Untrusted-Tablet",
                X9DeviceClass::Tablet,
                Some(ScreenEdge::Left),
                false,
                1_000,
            ))
            .unwrap();
        bridge
    }

    #[test]
    fn clipboard_offer_enforces_trust_size_cap_collar_consent_and_ttl() {
        let mut bridge = sample_bridge();

        // Untrusted peer is rejected.
        assert_eq!(
            bridge.offer_clipboard(2, "text/plain", 64, None, 2_000),
            Err(ContinuityError::UntrustedPeer(2))
        );

        // Oversized payload is rejected.
        assert_eq!(
            bridge.offer_clipboard(1, "image/png", DEFAULT_MAX_CLIPBOARD_BYTES + 1, None, 2_000),
            Err(ContinuityError::SizeLimitExceeded {
                size_bytes: DEFAULT_MAX_CLIPBOARD_BYTES + 1,
                max_bytes: DEFAULT_MAX_CLIPBOARD_BYTES,
            })
        );

        // Valid offer enters PendingConsent until Collar approves.
        let id1 = bridge
            .offer_clipboard(1, "text/plain", 128, Some(5_000), 2_000)
            .expect("trusted peer offer accepted into pending queue");
        assert_eq!(bridge.pending_offer_count(), 1);
        let prompt = bridge
            .consent_prompt_for_offer(id1)
            .expect("prompt available");
        assert!(prompt.contains("Collar Consent"));
        assert!(prompt.contains("SilkBook-Pro"));

        let approved = bridge
            .approve_clipboard_offer(id1, 3_000)
            .expect("Collar approval before TTL must succeed");
        assert!(approved.collar_consented);
        assert_eq!(approved.status, OfferStatus::Accepted);
        assert_eq!(bridge.pending_offer_count(), 0);

        // Second offer expires if Collar approves after TTL.
        let id2 = bridge
            .offer_clipboard(1, "text/plain", 64, Some(5_000), 4_000)
            .unwrap();
        assert_eq!(
            bridge.approve_clipboard_offer(id2, 9_500),
            Err(ContinuityError::OfferExpired(id2))
        );
        assert_eq!(bridge.pending_offer_count(), 0);
    }

    #[test]
    fn clipboard_offer_enforces_sliding_window_rate_limit() {
        let limits = ContinuityLimits {
            max_events_per_window: 3,
            rate_window_ms: 10_000,
            ..ContinuityLimits::default()
        };
        let mut bridge = X9ContinuityBridge::with_limits(limits);
        bridge
            .register_peer(X9Peer::new(
                1,
                "Workstation",
                X9DeviceClass::Desktop,
                Some(ScreenEdge::Right),
                true,
                0,
            ))
            .unwrap();

        assert!(bridge.offer_clipboard(1, "text/plain", 16, None, 1_000).is_ok());
        assert!(bridge.offer_clipboard(1, "text/plain", 16, None, 2_000).is_ok());
        assert!(bridge.offer_clipboard(1, "text/plain", 16, None, 3_000).is_ok());
        // Fourth event within 10s window is rate-limited.
        assert_eq!(
            bridge.offer_clipboard(1, "text/plain", 16, None, 4_000),
            Err(ContinuityError::RateLimitExceeded)
        );
        // After window elapses, offers succeed again.
        assert!(bridge.offer_clipboard(1, "text/plain", 16, None, 12_000).is_ok());
    }

    #[test]
    fn cross_edge_drag_handoff_state_machine_full_lifecycle() {
        let mut bridge = sample_bridge();
        assert_eq!(*bridge.drag_state(), DragHandoffState::Idle);

        // Oversized drag rejected.
        assert_eq!(
            bridge.begin_local_drag(
                "application/octet-stream",
                DEFAULT_MAX_DRAG_PAYLOAD_BYTES + 1,
                100,
                200,
                1_000
            ),
            Err(ContinuityError::SizeLimitExceeded {
                size_bytes: DEFAULT_MAX_DRAG_PAYLOAD_BYTES + 1,
                max_bytes: DEFAULT_MAX_DRAG_PAYLOAD_BYTES,
            })
        );

        // Idle -> DraggingLocal
        let drag_id = bridge
            .begin_local_drag("image/png", 4096, 1900, 540, 1_100)
            .unwrap();
        assert!(matches!(
            bridge.drag_state(),
            DragHandoffState::DraggingLocal { drag_id: id, .. } if *id == drag_id
        ));

        // Left edge has only an untrusted peer.
        assert_eq!(
            bridge.cross_screen_edge(ScreenEdge::Left),
            Err(ContinuityError::NoTrustedPeerOnEdge(ScreenEdge::Left))
        );

        // Right edge transitions DraggingLocal -> CrossingEdge.
        let peer_id = bridge.cross_screen_edge(ScreenEdge::Right).unwrap();
        assert_eq!(peer_id, 1);
        assert!(bridge.consent_prompt_for_drag().is_some());

        // Collar confirms -> RemoteHover.
        let hover = bridge.confirm_edge_handoff(true, 10, 540).unwrap();
        assert!(matches!(
            hover,
            DragHandoffState::RemoteHover {
                target_peer_id: 1,
                remote_x: 10,
                remote_y: 540,
                ..
            }
        ));

        bridge.update_remote_hover(240, 560).unwrap();
        let dropped = bridge.complete_remote_drop(1_500).unwrap();
        assert!(matches!(
            dropped,
            DragHandoffState::Dropped {
                drag_id: id,
                target_peer_id: 1,
                completed_at_ms: 1_500,
                ..
            } if *id == drag_id
        ));

        bridge.reset_drag();
        assert_eq!(*bridge.drag_state(), DragHandoffState::Idle);
    }

    #[test]
    fn collar_denial_and_peer_revocation_cancel_active_drag() {
        let mut bridge = sample_bridge();

        // Collar denial transitions CrossingEdge -> Cancelled(CollarDenied).
        let drag1 = bridge
            .begin_local_drag("text/uri-list", 128, 1910, 300, 1_000)
            .unwrap();
        bridge.cross_screen_edge(ScreenEdge::Right).unwrap();
        let denied = bridge.confirm_edge_handoff(false, 0, 0).unwrap();
        assert_eq!(
            *denied,
            DragHandoffState::Cancelled {
                drag_id: drag1,
                reason: DragCancelReason::CollarDenied,
            }
        );

        // Revoking peer trust during RemoteHover cancels the drag immediately.
        let drag2 = bridge
            .begin_local_drag("text/plain", 64, 1910, 300, 2_000)
            .unwrap();
        bridge.cross_screen_edge(ScreenEdge::Right).unwrap();
        bridge.confirm_edge_handoff(true, 20, 300).unwrap();
        bridge.set_peer_trusted(1, false).unwrap();
        assert_eq!(
            *bridge.drag_state(),
            DragHandoffState::Cancelled {
                drag_id: drag2,
                reason: DragCancelReason::PeerRevoked,
            }
        );
    }

    #[test]
    fn continuity_canonical_ui_terminology_audit() {
        let mut bridge = sample_bridge();
        let oid = bridge
            .offer_clipboard(1, "text/plain", 32, None, 1_000)
            .unwrap();
        let _ = bridge
            .begin_local_drag("text/plain", 32, 1919, 100, 1_100)
            .unwrap();
        let _ = bridge.cross_screen_edge(ScreenEdge::Right).unwrap();

        let mut strings = Vec::new();
        if let Some(p) = bridge.consent_prompt_for_offer(oid) {
            strings.push(p);
        }
        if let Some(p) = bridge.consent_prompt_for_drag() {
            strings.push(p);
        }
        for edge in [
            ScreenEdge::Left,
            ScreenEdge::Right,
            ScreenEdge::Top,
            ScreenEdge::Bottom,
        ] {
            strings.push(String::from(edge.label()));
        }
        for err in [
            ContinuityError::InvalidPeerId,
            ContinuityError::UnknownPeer(1),
            ContinuityError::UntrustedPeer(1),
            ContinuityError::NoTrustedPeerOnEdge(ScreenEdge::Left),
            ContinuityError::EmptyMimeType,
            ContinuityError::SizeLimitExceeded {
                size_bytes: 2,
                max_bytes: 1,
            },
            ContinuityError::RateLimitExceeded,
            ContinuityError::OfferNotFound(1),
            ContinuityError::OfferExpired(1),
            ContinuityError::OfferNotPending(1),
            ContinuityError::InvalidDragTransition,
        ] {
            strings.push(String::from(err.message()));
        }

        let banned = [
            ["su", "do"].concat(),
            ["uid", " 0"].concat(),
            ["hot", "wire"].concat(),
            ["in", "ject"].concat(),
        ];
        for text in &strings {
            let lower = text.to_ascii_lowercase();
            for bad in &banned {
                assert!(
                    !lower.contains(bad.as_str()),
                    "banned UI term '{}' found in '{}'",
                    bad,
                    text
                );
            }
        }
    }
}
