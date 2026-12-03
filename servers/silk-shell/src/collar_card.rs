// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]`, zero-allocation, host-testable Collar Consent Card State Machine
//! for Silk Shell.
//!
//! Matches `servers/collar/src/protocol.rs` PDX opcodes (`OP_COLLAR_REQUEST..OP_COLLAR_RELOAD_RULES`)
//! and provides:
//! - Bounded FIFO queue of pending consent requests (`MAX_PENDING_CARDS = 16`)
//! - Keyboard shortcut handling:
//!   - `Enter` (`0x1C`): Approve once
//!   - `Esc` (`0x01`): Deny
//!   - `A` (`0x1E`): Approve & remember rule (triggers `OP_COLLAR_RELOAD_RULES`)
//! - Countdown timer with automatic deny on timeout (`tick(now_ms)`)
//! - Wire-compatible PDX decision payload builder (`PdxDecision`)
//!
//! Host-testable directly with:
//! `rustc --edition 2021 --test servers/silk-shell/src/collar_card.rs -o /tmp/collar_card_test && /tmp/collar_card_test`

#![allow(dead_code)]

/// PDX opcodes matching `servers/collar/src/protocol.rs`.
pub const OP_COLLAR_REQUEST: u64 = 0xC0;
pub const OP_COLLAR_CHECK: u64 = 0xC1;
pub const OP_COLLAR_REVOKE: u64 = 0xC2;
pub const OP_COLLAR_CONSENT_POLL: u64 = 0xC3;
pub const OP_COLLAR_CONSENT_DECIDE: u64 = 0xC4;
pub const OP_COLLAR_RELOAD_RULES: u64 = 0xC5;
pub const OP_COLLAR_DIARY_COUNT: u64 = 0xC6;

/// Set-1 keyboard scancodes for consent card shortcuts.
pub mod keycode {
    pub const ESC: u8 = 0x01;
    pub const ENTER: u8 = 0x1C;
    pub const A: u8 = 0x1E;
}

/// Maximum number of pending consent requests (active + queued).
pub const MAX_PENDING_CARDS: usize = 16;

/// Default consent prompt countdown timeout (15 seconds).
pub const DEFAULT_TIMEOUT_MS: u64 = 15_000;

/// Maximum number of session-remembered approval rules.
pub const MAX_REMEMBERED_RULES: usize = 32;

/// Fixed-capacity `#![no_std]` UTF-8 label buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedStr<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> FixedStr<N> {
    pub const fn empty() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    pub fn from_str_trunc(s: &str) -> Self {
        let mut out = Self::empty();
        let bytes = s.as_bytes();
        let mut n = bytes.len().min(N);
        while n > 0 && !s.is_char_boundary(n) {
            n -= 1;
        }
        out.buf[..n].copy_from_slice(&bytes[..n]);
        out.len = n;
        out
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// A pending Collar consent request presented by Silk Shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingConsentCard {
    /// Monotonic Collar `ConsentRequestId` (non-zero).
    pub request_id: u64,
    /// Calling protection domain ID.
    pub caller_pd: u32,
    /// Program run identifier.
    pub run: u64,
    /// Actor name (e.g. `"Kaleidoscope"`, `"Spindle"`).
    pub actor: FixedStr<64>,
    /// Requested Collar right label (e.g. `"files.read"`, `"net.connect"`).
    pub right_label: FixedStr<32>,
    /// Target object or path (e.g. `"/home/notes.md"`).
    pub target: FixedStr<128>,
    /// Requested grant TTL in seconds.
    pub requested_ttl_secs: u64,
    /// Timestamp (ms) when the card was enqueued / requested.
    pub requested_at_ms: u64,
    /// Absolute deadline (ms) after which the card auto-denies.
    pub expires_at_ms: u64,
}

impl PendingConsentCard {
    /// Create a new pending consent card with an explicit timeout in milliseconds.
    pub fn new(
        request_id: u64,
        caller_pd: u32,
        run: u64,
        actor: &str,
        right_label: &str,
        target: &str,
        requested_ttl_secs: u64,
        now_ms: u64,
        timeout_ms: u64,
    ) -> Self {
        let ttl = if requested_ttl_secs == 0 { 60 } else { requested_ttl_secs };
        let timeout = if timeout_ms == 0 { DEFAULT_TIMEOUT_MS } else { timeout_ms };
        Self {
            request_id,
            caller_pd,
            run,
            actor: FixedStr::from_str_trunc(actor),
            right_label: FixedStr::from_str_trunc(right_label),
            target: FixedStr::from_str_trunc(target),
            requested_ttl_secs: ttl,
            requested_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(timeout),
        }
    }

    /// Remaining milliseconds before auto-deny at `now_ms`.
    #[inline]
    pub const fn remaining_ms(&self, now_ms: u64) -> u64 {
        self.expires_at_ms.saturating_sub(now_ms)
    }

    /// Remaining whole seconds (rounded up) for countdown badge rendering.
    #[inline]
    pub const fn remaining_secs(&self, now_ms: u64) -> u64 {
        let rem = self.remaining_ms(now_ms);
        if rem == 0 {
            0
        } else {
            (rem + 999) / 1000
        }
    }

    /// Returns `true` if this card has expired at `now_ms`.
    #[inline]
    pub const fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_at_ms
    }
}

/// High-level key action for the consent card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsentKey {
    /// `Enter`: Approve this request once.
    ApproveOnce,
    /// `Esc`: Deny this request.
    Deny,
    /// `A`: Approve and remember a persistent rule for `(actor, right, target)`.
    ApproveAndRemember,
}

impl ConsentKey {
    /// Map a set-1 scancode to a `ConsentKey`.
    pub const fn from_scancode(code: u8) -> Option<Self> {
        match code {
            keycode::ENTER => Some(Self::ApproveOnce),
            keycode::ESC => Some(Self::Deny),
            keycode::A => Some(Self::ApproveAndRemember),
            _ => None,
        }
    }
}

/// Why a consent card was denied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsentDenyReason {
    UserDenied,
    Timeout,
}

/// Wire-ready PDX decision to send to Collar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PdxDecision {
    /// Always `OP_COLLAR_CONSENT_DECIDE` (`0xC4`).
    pub opcode: u64,
    /// Target `ConsentRequestId`.
    pub request_id: u64,
    /// `1` = approve, `0` = deny.
    pub approved: bool,
    /// Grant TTL in seconds (0 when denied).
    pub ttl_secs: u64,
    /// If `true`, caller should also persist the rule and invoke `OP_COLLAR_RELOAD_RULES` (`0xC5`).
    pub reload_rules: bool,
}

/// Outcome emitted when a consent card is resolved by keyboard or timeout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsentCardOutcome {
    ApprovedOnce {
        request_id: u64,
        ttl_secs: u64,
        pdx: PdxDecision,
    },
    ApprovedAndRemembered {
        request_id: u64,
        ttl_secs: u64,
        pdx: PdxDecision,
        reload_opcode: u64,
    },
    Denied {
        request_id: u64,
        reason: ConsentDenyReason,
        pdx: PdxDecision,
    },
}

/// A remembered approval rule created via the `A` (Approve & remember) shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RememberedRule {
    pub actor: FixedStr<64>,
    pub right_label: FixedStr<32>,
    pub target: FixedStr<128>,
}

/// Pure `#![no_std]` Collar Consent Card state machine.
///
/// Manages an active card plus a FIFO queue of pending requests, keyboard shortcut
/// resolution, countdown auto-deny, and remembered rule tracking.
#[derive(Clone, Copy, Debug)]
pub struct ConsentCardState {
    queue: [Option<PendingConsentCard>; MAX_PENDING_CARDS],
    len: usize,
    remembered: [Option<RememberedRule>; MAX_REMEMBERED_RULES],
    remembered_len: usize,
    /// Counters for telemetry / audit inspection.
    pub approved_count: u64,
    pub denied_count: u64,
    pub timed_out_count: u64,
}

impl ConsentCardState {
    /// Create an empty consent card state machine (`const fn` for static placement).
    pub const fn new() -> Self {
        Self {
            queue: [None; MAX_PENDING_CARDS],
            len: 0,
            remembered: [None; MAX_REMEMBERED_RULES],
            remembered_len: 0,
            approved_count: 0,
            denied_count: 0,
            timed_out_count: 0,
        }
    }

    /// Returns `true` if a consent card is currently visible/active.
    #[inline]
    pub const fn is_active(&self) -> bool {
        self.len > 0
    }

    /// Total number of pending requests (active + queued).
    #[inline]
    pub const fn pending_count(&self) -> usize {
        self.len
    }

    /// Number of additional requests waiting behind the active card.
    #[inline]
    pub const fn queued_behind_count(&self) -> usize {
        self.len.saturating_sub(1)
    }

    /// Currently active (front-of-queue) consent card, if any.
    #[inline]
    pub fn active_card(&self) -> Option<&PendingConsentCard> {
        if self.len == 0 {
            None
        } else {
            self.queue[0].as_ref()
        }
    }

    /// Remaining countdown milliseconds for the active card, if any.
    pub fn active_remaining_ms(&self, now_ms: u64) -> Option<u64> {
        self.active_card().map(|c| c.remaining_ms(now_ms))
    }

    /// Number of session-remembered approval rules.
    #[inline]
    pub const fn remembered_count(&self) -> usize {
        self.remembered_len
    }

    /// Check whether `(actor, right_label, target)` matches a remembered approval rule.
    pub fn has_remembered_rule(&self, actor: &str, right_label: &str, target: &str) -> bool {
        for i in 0..self.remembered_len {
            if let Some(r) = &self.remembered[i] {
                if r.actor.as_str() == actor
                    && r.right_label.as_str() == right_label
                    && r.target.as_str() == target
                {
                    return true;
                }
            }
        }
        false
    }

    /// Enqueue a pending consent card.
    ///
    /// - Rejects `request_id == 0` or full queue (`false`).
    /// - Ignores duplicate `request_id` already present in the queue (returns `true` idempotently).
    pub fn enqueue(&mut self, card: PendingConsentCard) -> bool {
        if card.request_id == 0 {
            return false;
        }
        for i in 0..self.len {
            if self.queue[i].is_some_and(|c| c.request_id == card.request_id) {
                return true;
            }
        }
        if self.len >= MAX_PENDING_CARDS {
            return false;
        }
        self.queue[self.len] = Some(card);
        self.len += 1;
        true
    }

    /// Remove and return the card at `idx`, shifting subsequent queued cards forward.
    fn remove_at(&mut self, idx: usize) -> Option<PendingConsentCard> {
        if idx >= self.len {
            return None;
        }
        let card = self.queue[idx].take();
        for j in idx..self.len - 1 {
            self.queue[j] = self.queue[j + 1];
        }
        self.queue[self.len - 1] = None;
        self.len -= 1;
        card
    }

    fn remember_card(&mut self, card: &PendingConsentCard) {
        if self.has_remembered_rule(
            card.actor.as_str(),
            card.right_label.as_str(),
            card.target.as_str(),
        ) {
            return;
        }
        if self.remembered_len < MAX_REMEMBERED_RULES {
            self.remembered[self.remembered_len] = Some(RememberedRule {
                actor: card.actor,
                right_label: card.right_label,
                target: card.target,
            });
            self.remembered_len += 1;
        }
    }

    /// Handle a high-level `ConsentKey` against the currently active card.
    ///
    /// First checks if the active card has already expired at `now_ms` (if so,
    /// auto-denies it instead of approving an expired prompt).
    pub fn handle_key(&mut self, key: ConsentKey, now_ms: u64) -> Option<ConsentCardOutcome> {
        if self.len == 0 {
            return None;
        }
        let card = self.remove_at(0)?;
        if card.is_expired(now_ms) {
            self.denied_count = self.denied_count.saturating_add(1);
            self.timed_out_count = self.timed_out_count.saturating_add(1);
            return Some(ConsentCardOutcome::Denied {
                request_id: card.request_id,
                reason: ConsentDenyReason::Timeout,
                pdx: PdxDecision {
                    opcode: OP_COLLAR_CONSENT_DECIDE,
                    request_id: card.request_id,
                    approved: false,
                    ttl_secs: 0,
                    reload_rules: false,
                },
            });
        }

        match key {
            ConsentKey::ApproveOnce => {
                self.approved_count = self.approved_count.saturating_add(1);
                Some(ConsentCardOutcome::ApprovedOnce {
                    request_id: card.request_id,
                    ttl_secs: card.requested_ttl_secs,
                    pdx: PdxDecision {
                        opcode: OP_COLLAR_CONSENT_DECIDE,
                        request_id: card.request_id,
                        approved: true,
                        ttl_secs: card.requested_ttl_secs,
                        reload_rules: false,
                    },
                })
            }
            ConsentKey::Deny => {
                self.denied_count = self.denied_count.saturating_add(1);
                Some(ConsentCardOutcome::Denied {
                    request_id: card.request_id,
                    reason: ConsentDenyReason::UserDenied,
                    pdx: PdxDecision {
                        opcode: OP_COLLAR_CONSENT_DECIDE,
                        request_id: card.request_id,
                        approved: false,
                        ttl_secs: 0,
                        reload_rules: false,
                    },
                })
            }
            ConsentKey::ApproveAndRemember => {
                self.approved_count = self.approved_count.saturating_add(1);
                self.remember_card(&card);
                Some(ConsentCardOutcome::ApprovedAndRemembered {
                    request_id: card.request_id,
                    ttl_secs: card.requested_ttl_secs,
                    pdx: PdxDecision {
                        opcode: OP_COLLAR_CONSENT_DECIDE,
                        request_id: card.request_id,
                        approved: true,
                        ttl_secs: card.requested_ttl_secs,
                        reload_rules: true,
                    },
                    reload_opcode: OP_COLLAR_RELOAD_RULES,
                })
            }
        }
    }

    /// Handle a raw set-1 scancode (`Enter`, `Esc`, `A`) on key press (`pressed == true`).
    pub fn handle_scancode(
        &mut self,
        scancode: u8,
        pressed: bool,
        now_ms: u64,
    ) -> Option<ConsentCardOutcome> {
        if !pressed || self.len == 0 {
            return None;
        }
        let key = ConsentKey::from_scancode(scancode)?;
        self.handle_key(key, now_ms)
    }

    /// Advance the countdown clock to `now_ms`, auto-denying any expired cards in the queue.
    ///
    /// Writes timed-out outcomes into `out` (up to `out.len()`) and returns the number of
    /// outcomes written. Any remaining expired cards are still removed and counted.
    pub fn tick(&mut self, now_ms: u64, out: &mut [Option<ConsentCardOutcome>]) -> usize {
        let mut written = 0usize;
        let mut i = 0usize;
        while i < self.len {
            if self.queue[i].is_some_and(|c| c.is_expired(now_ms)) {
                if let Some(card) = self.remove_at(i) {
                    self.denied_count = self.denied_count.saturating_add(1);
                    self.timed_out_count = self.timed_out_count.saturating_add(1);
                    let outcome = ConsentCardOutcome::Denied {
                        request_id: card.request_id,
                        reason: ConsentDenyReason::Timeout,
                        pdx: PdxDecision {
                            opcode: OP_COLLAR_CONSENT_DECIDE,
                            request_id: card.request_id,
                            approved: false,
                            ttl_secs: 0,
                            reload_rules: false,
                        },
                    };
                    if written < out.len() {
                        out[written] = Some(outcome);
                        written += 1;
                    }
                }
            } else {
                i += 1;
            }
        }
        written
    }

    /// Check if `opcode` is a recognized Collar protocol opcode (`OP_COLLAR_REQUEST..=OP_COLLAR_DIARY_COUNT`).
    pub const fn is_collar_opcode(opcode: u64) -> bool {
        opcode >= OP_COLLAR_REQUEST && opcode <= OP_COLLAR_DIARY_COUNT
    }
}

impl Default for ConsentCardState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_card(id: u64, actor: &str, now_ms: u64, timeout_ms: u64) -> PendingConsentCard {
        PendingConsentCard::new(
            id,
            15,
            100 + id,
            actor,
            "files.write",
            "/home/project/README.md",
            300,
            now_ms,
            timeout_ms,
        )
    }

    #[test]
    fn opcodes_match_collar_protocol() {
        assert_eq!(OP_COLLAR_REQUEST, 0xC0);
        assert_eq!(OP_COLLAR_CHECK, 0xC1);
        assert_eq!(OP_COLLAR_REVOKE, 0xC2);
        assert_eq!(OP_COLLAR_CONSENT_POLL, 0xC3);
        assert_eq!(OP_COLLAR_CONSENT_DECIDE, 0xC4);
        assert_eq!(OP_COLLAR_RELOAD_RULES, 0xC5);
        assert!(ConsentCardState::is_collar_opcode(OP_COLLAR_REQUEST));
        assert!(ConsentCardState::is_collar_opcode(OP_COLLAR_RELOAD_RULES));
        assert!(!ConsentCardState::is_collar_opcode(0xBF));
    }

    #[test]
    fn keyboard_shortcuts_enter_esc_and_a_advance_queue() {
        let mut st = ConsentCardState::new();
        assert!(!st.is_active());

        assert!(st.enqueue(sample_card(1, "Kaleidoscope", 1_000, 15_000)));
        assert!(st.enqueue(sample_card(2, "Patchwork", 1_100, 15_000)));
        assert!(st.enqueue(sample_card(3, "Spindle", 1_200, 15_000)));
        // Duplicate request ID is idempotent.
        assert!(st.enqueue(sample_card(2, "Patchwork", 1_300, 15_000)));
        assert_eq!(st.pending_count(), 3);
        assert_eq!(st.queued_behind_count(), 2);
        assert_eq!(st.active_card().unwrap().request_id, 1);

        // Enter = Approve once.
        let r1 = st.handle_scancode(keycode::ENTER, true, 2_000).unwrap();
        assert_eq!(
            r1,
            ConsentCardOutcome::ApprovedOnce {
                request_id: 1,
                ttl_secs: 300,
                pdx: PdxDecision {
                    opcode: OP_COLLAR_CONSENT_DECIDE,
                    request_id: 1,
                    approved: true,
                    ttl_secs: 300,
                    reload_rules: false,
                },
            }
        );
        assert_eq!(st.active_card().unwrap().request_id, 2);

        // Esc = Deny.
        let r2 = st.handle_scancode(keycode::ESC, true, 2_500).unwrap();
        assert_eq!(
            r2,
            ConsentCardOutcome::Denied {
                request_id: 2,
                reason: ConsentDenyReason::UserDenied,
                pdx: PdxDecision {
                    opcode: OP_COLLAR_CONSENT_DECIDE,
                    request_id: 2,
                    approved: false,
                    ttl_secs: 0,
                    reload_rules: false,
                },
            }
        );
        assert_eq!(st.active_card().unwrap().request_id, 3);

        // A = Approve & remember rule (triggers OP_COLLAR_RELOAD_RULES).
        let r3 = st.handle_scancode(keycode::A, true, 3_000).unwrap();
        assert_eq!(
            r3,
            ConsentCardOutcome::ApprovedAndRemembered {
                request_id: 3,
                ttl_secs: 300,
                pdx: PdxDecision {
                    opcode: OP_COLLAR_CONSENT_DECIDE,
                    request_id: 3,
                    approved: true,
                    ttl_secs: 300,
                    reload_rules: true,
                },
                reload_opcode: OP_COLLAR_RELOAD_RULES,
            }
        );
        assert!(!st.is_active());
        assert_eq!(st.approved_count, 2);
        assert_eq!(st.denied_count, 1);
        assert_eq!(st.remembered_count(), 1);
        assert!(st.has_remembered_rule("Spindle", "files.write", "/home/project/README.md"));
    }

    #[test]
    fn countdown_auto_denies_on_timeout_and_promotes_next() {
        let mut st = ConsentCardState::new();
        assert!(st.enqueue(sample_card(10, "Qupid", 1_000, 5_000))); // expires @ 6_000
        assert!(st.enqueue(sample_card(11, "Jot", 2_000, 10_000))); // expires @ 12_000

        assert_eq!(st.active_remaining_ms(3_500), Some(2_500));
        assert_eq!(st.active_card().unwrap().remaining_secs(3_500), 3);

        let mut out = [None; 4];
        // Still alive at 5_999.
        assert_eq!(st.tick(5_999, &mut out), 0);
        assert_eq!(st.pending_count(), 2);

        // At 6_000, card 10 auto-denies and card 11 becomes active.
        assert_eq!(st.tick(6_000, &mut out), 1);
        assert_eq!(
            out[0],
            Some(ConsentCardOutcome::Denied {
                request_id: 10,
                reason: ConsentDenyReason::Timeout,
                pdx: PdxDecision {
                    opcode: OP_COLLAR_CONSENT_DECIDE,
                    request_id: 10,
                    approved: false,
                    ttl_secs: 0,
                    reload_rules: false,
                },
            })
        );
        assert_eq!(st.pending_count(), 1);
        assert_eq!(st.active_card().unwrap().request_id, 11);
        assert_eq!(st.timed_out_count, 1);

        // Trying to press Enter on card 11 after it has already expired auto-denies instead of approving.
        let late = st.handle_scancode(keycode::ENTER, true, 12_000).unwrap();
        assert!(matches!(
            late,
            ConsentCardOutcome::Denied {
                request_id: 11,
                reason: ConsentDenyReason::Timeout,
                ..
            }
        ));
        assert_eq!(st.timed_out_count, 2);
        assert_eq!(st.approved_count, 0);
    }

    #[test]
    fn queue_enforces_capacity_and_rejects_zero_id() {
        let mut st = ConsentCardState::new();
        assert!(!st.enqueue(sample_card(0, "Bad", 0, 5_000)));
        for i in 1..=(MAX_PENDING_CARDS as u64) {
            assert!(st.enqueue(sample_card(i, "App", 0, 5_000)));
        }
        assert!(!st.enqueue(sample_card(99, "Overflow", 0, 5_000)));
        assert_eq!(st.pending_count(), MAX_PENDING_CARDS);
    }
}
