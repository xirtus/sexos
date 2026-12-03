// SPDX-License-Identifier: GPL-3.0-only
//! Pure Ring-3 Collar rights state machine.
//!
//! Evaluates `/system/collar/rules`, issues single-task expiring `Grant`s for
//! `graft`, `power`, `network`, `disks`, `devices`, `tether`, and other Collar
//! rights, writes append-only `DiaryRecord` audit entries, and manages Silk
//! Shell's consent-card queue.

use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use sex_collar::{
    is_valid_target, parse_rules, DiaryRecord, Effect, Grant, Right, Rule, RuleError,
};

use crate::protocol::{
    ConsentCard, ConsentDecision, ConsentRequestId, ConsentStatus, DenyReason,
};

/// Domain ID of Silk Shell, the sole authority permitted to poll and decide
/// interactive consent cards on behalf of the person at the console.
pub const SILK_SHELL_PD: u32 = 3;

/// Maximum lifetime (in seconds) of any single-task grant issued by Collar.
pub const MAX_GRANT_TTL_SECS: u64 = 3_600;

/// Lifetime (in seconds) of an unanswered Silk Shell consent card.
pub const CONSENT_PROMPT_TTL_SECS: u64 = 60;

/// Maximum number of simultaneously active grants tracked in memory.
pub const MAX_ACTIVE_GRANTS: usize = 64;

/// Maximum number of pending Silk Shell consent cards.
pub const MAX_PENDING_CONSENTS: usize = 16;

/// Error returned when appending a record to the Collar diary fails.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiaryWriteError {
    Full,
    Io,
}

/// Append-only audit sink for Collar diary records.
pub trait DiarySink {
    fn append(&mut self, encoded_line: &str) -> Result<(), DiaryWriteError>;
}

/// Bounded in-memory append-only diary (used by host tests and Ring-3 staging).
#[derive(Clone, Debug, Default)]
pub struct MemoryDiary {
    lines: Vec<String>,
    max_lines: Option<usize>,
    fail_next: bool,
}

impl MemoryDiary {
    pub fn new() -> Self {
        Self {
            lines: Vec::new(),
            max_lines: None,
            fail_next: false,
        }
    }

    pub fn with_limit(max_lines: usize) -> Self {
        Self {
            lines: Vec::new(),
            max_lines: Some(max_lines),
            fail_next: false,
        }
    }

    pub fn set_fail_next(&mut self, fail: bool) {
        self.fail_next = fail;
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn decoded_records(&self) -> Result<Vec<DiaryRecord>, sex_collar::DiaryError> {
        self.lines.iter().map(|l| DiaryRecord::decode(l)).collect()
    }
}

impl DiarySink for MemoryDiary {
    fn append(&mut self, encoded_line: &str) -> Result<(), DiaryWriteError> {
        if self.fail_next {
            self.fail_next = false;
            return Err(DiaryWriteError::Io);
        }
        if let Some(limit) = self.max_lines {
            if self.lines.len() >= limit {
                return Err(DiaryWriteError::Full);
            }
        }
        self.lines.push(encoded_line.to_string());
        Ok(())
    }
}

/// An active single-task expiring grant bound to a specific caller PD.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActiveGrant {
    pub grant_id: u64,
    pub caller_pd: u32,
    pub grant: Grant,
}

/// Pure Collar rights engine.
pub struct CollarService<D: DiarySink> {
    rules: Vec<Rule>,
    active_grants: Vec<ActiveGrant>,
    pending_consents: Vec<ConsentCard>,
    diary: D,
    silk_shell_pd: u32,
    next_consent_id: u64,
    next_grant_id: u64,
    diary_count: u64,
}

impl<D: DiarySink> CollarService<D> {
    pub fn new(diary: D) -> Self {
        Self::with_shell_pd(diary, SILK_SHELL_PD)
    }

    pub fn with_shell_pd(diary: D, silk_shell_pd: u32) -> Self {
        Self {
            rules: Vec::new(),
            active_grants: Vec::new(),
            pending_consents: Vec::new(),
            diary,
            silk_shell_pd,
            next_consent_id: 1,
            next_grant_id: 1,
            diary_count: 0,
        }
    }

    pub fn diary(&self) -> &D {
        &self.diary
    }

    pub fn diary_mut(&mut self) -> &mut D {
        &mut self.diary
    }

    pub fn diary_count(&self) -> u64 {
        self.diary_count
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    pub fn active_grants(&self) -> &[ActiveGrant] {
        &self.active_grants
    }

    /// Atomically parse and replace `/system/collar/rules`.
    /// On parse error, the previous rule set stays intact (fail-safe reload).
    pub fn reload_rules(&mut self, rules_text: &str) -> Result<usize, RuleError> {
        let parsed = parse_rules(rules_text)?;
        let count = parsed.len();
        self.rules = parsed;
        Ok(count)
    }

    /// Remove expired grants and expired pending consent cards at `now`.
    pub fn sweep_expired(&mut self, now: u64) {
        self.active_grants.retain(|g| now < g.grant.expires_at);
        let mut expired_cards = Vec::new();
        let mut kept_cards = Vec::new();
        for card in self.pending_consents.drain(..) {
            if now < card.expires_at {
                kept_cards.push(card);
            } else {
                expired_cards.push(card);
            }
        }
        self.pending_consents = kept_cards;
        for card in expired_cards {
            let _ = self.log_diary(
                now,
                Effect::Deny,
                card.right,
                &card.target,
                card.run,
                card.expires_at,
                "collar:expired",
            );
        }
    }

    /// Request a single-task expiring grant for `(caller_pd, right, target, run)`.
    ///
    /// Evaluation order:
    /// 1. Input validation (`run != 0`, valid ASCII target token, `ttl_secs > 0`).
    /// 2. Active `deny` rule in `/system/collar/rules` -> immediate `RuleDenied` + diary.
    /// 3. Active `permit` rule in `/system/collar/rules` -> immediate `Granted` + diary.
    /// 4. Existing unexpired active grant for exact `(caller_pd, right, target, run)` -> `Granted`.
    /// 5. Enqueue (or deduplicate) a Silk Shell `ConsentCard` -> `Pending(id)`.
    #[allow(clippy::too_many_arguments)]
    pub fn request_grant(
        &mut self,
        caller_pd: u32,
        actor: &str,
        right: Right,
        target: &str,
        run: u64,
        ttl_secs: u64,
        now: u64,
    ) -> ConsentStatus {
        self.sweep_expired(now);

        if caller_pd == 0 || run == 0 {
            let _ = self.log_diary(now, Effect::Deny, right, target, run, now, actor);
            return ConsentStatus::Denied(DenyReason::InvalidRun);
        }
        if !is_valid_target(target) {
            let _ = self.log_diary(now, Effect::Deny, right, target, run, now, actor);
            return ConsentStatus::Denied(DenyReason::InvalidTarget);
        }
        if ttl_secs == 0 {
            let _ = self.log_diary(now, Effect::Deny, right, target, run, now, actor);
            return ConsentStatus::Denied(DenyReason::ZeroTtl);
        }

        let bounded_ttl = ttl_secs.min(MAX_GRANT_TTL_SECS);
        let requested_expiry = now.saturating_add(bounded_ttl);

        // 1. Evaluate static /system/collar/rules: explicit deny always wins.
        if self.rule_denies(right, target, run, now) {
            let _ = self.log_diary(now, Effect::Deny, right, target, run, now, actor);
            return ConsentStatus::Denied(DenyReason::RuleDenied);
        }

        if let Some(rule_expiry) = self.rule_permit_expiry(right, target, run, now) {
            let expires_at = requested_expiry.min(rule_expiry);
            if expires_at <= now {
                let _ = self.log_diary(now, Effect::Deny, right, target, run, now, actor);
                return ConsentStatus::Denied(DenyReason::Expired);
            }
            return self.mint_grant(caller_pd, actor, right, target, run, expires_at, now);
        }

        // 2. Reuse an existing unexpired active grant for the exact same task & target.
        if let Some(existing) = self
            .active_grants
            .iter()
            .find(|g| g.caller_pd == caller_pd && g.grant.matches(right, target, run, now))
        {
            return ConsentStatus::Granted(existing.grant.clone());
        }

        // 3. Deduplicate an already-pending Silk Shell consent card.
        if let Some(existing) = self.pending_consents.iter().find(|c| {
            c.caller_pd == caller_pd && c.run == run && c.right == right && c.target == target
        }) {
            return ConsentStatus::Pending(existing.id);
        }

        if self.pending_consents.len() >= MAX_PENDING_CONSENTS {
            let _ = self.log_diary(now, Effect::Deny, right, target, run, now, actor);
            return ConsentStatus::Denied(DenyReason::QueueFull);
        }

        let id = ConsentRequestId(self.alloc_consent_id());
        let card = ConsentCard {
            id,
            caller_pd,
            actor: actor.to_string(),
            run,
            right,
            target: target.to_string(),
            requested_at: now,
            expires_at: now.saturating_add(CONSENT_PROMPT_TTL_SECS),
            requested_ttl: bounded_ttl,
        };
        self.pending_consents.push(card);
        ConsentStatus::Pending(id)
    }

    /// Silk Shell polls pending consent cards to display in its consent UI.
    pub fn poll_pending_consents(
        &mut self,
        caller_pd: u32,
        now: u64,
    ) -> Result<&[ConsentCard], DenyReason> {
        self.sweep_expired(now);
        if caller_pd != self.silk_shell_pd {
            return Err(DenyReason::UnauthorizedApprover);
        }
        Ok(&self.pending_consents)
    }

    /// Silk Shell submits the person's approval or denial for a pending consent card.
    pub fn decide_consent(
        &mut self,
        approver_pd: u32,
        approver_actor: &str,
        id: ConsentRequestId,
        decision: ConsentDecision,
        now: u64,
    ) -> Result<ConsentStatus, DenyReason> {
        self.sweep_expired(now);

        if approver_pd != self.silk_shell_pd {
            let _ = self.log_diary(
                now,
                Effect::Deny,
                Right::Diary,
                "consent_decide",
                id.0,
                now,
                approver_actor,
            );
            return Err(DenyReason::UnauthorizedApprover);
        }

        let Some(pos) = self.pending_consents.iter().position(|c| c.id == id) else {
            return Err(DenyReason::NotFound);
        };
        let card = self.pending_consents.remove(pos);

        if now >= card.expires_at {
            let _ = self.log_diary(
                now,
                Effect::Deny,
                card.right,
                &card.target,
                card.run,
                card.expires_at,
                approver_actor,
            );
            return Err(DenyReason::Expired);
        }

        // Re-check static deny rules in case /system/collar/rules was reloaded while prompt was open.
        if self.rule_denies(card.right, &card.target, card.run, now) {
            let _ = self.log_diary(
                now,
                Effect::Deny,
                card.right,
                &card.target,
                card.run,
                now,
                approver_actor,
            );
            return Ok(ConsentStatus::Denied(DenyReason::RuleDenied));
        }

        match decision {
            ConsentDecision::Deny => {
                let _ = self.log_diary(
                    now,
                    Effect::Deny,
                    card.right,
                    &card.target,
                    card.run,
                    now,
                    approver_actor,
                );
                Ok(ConsentStatus::Denied(DenyReason::UserDenied))
            }
            ConsentDecision::Approve { ttl_secs } => {
                if ttl_secs == 0 {
                    let _ = self.log_diary(
                        now,
                        Effect::Deny,
                        card.right,
                        &card.target,
                        card.run,
                        now,
                        approver_actor,
                    );
                    return Ok(ConsentStatus::Denied(DenyReason::ZeroTtl));
                }
                let bounded_ttl = ttl_secs.min(MAX_GRANT_TTL_SECS);
                let expires_at = now.saturating_add(bounded_ttl);
                let status = self.mint_grant(
                    card.caller_pd,
                    approver_actor,
                    card.right,
                    &card.target,
                    card.run,
                    expires_at,
                    now,
                );
                Ok(status)
            }
        }
    }

    /// Check whether `(caller_pd, right, target, run)` currently holds an active,
    /// non-expired, non-denied grant at `now`.
    pub fn check_grant(
        &mut self,
        caller_pd: u32,
        right: Right,
        target: &str,
        run: u64,
        now: u64,
    ) -> bool {
        self.sweep_expired(now);
        if caller_pd == 0 || run == 0 || !is_valid_target(target) {
            return false;
        }
        // Static deny always overrides even previously issued active grants.
        if self.rule_denies(right, target, run, now) {
            return false;
        }
        self.active_grants
            .iter()
            .any(|g| g.caller_pd == caller_pd && g.grant.matches(right, target, run, now))
    }

    /// Revoke all active grants and pending consents for a specific `(caller_pd, run)`.
    pub fn revoke_run(&mut self, caller_pd: u32, run: u64, now: u64) -> usize {
        let mut removed = 0;
        let mut revoked_grants = Vec::new();
        self.active_grants.retain(|g| {
            if g.caller_pd == caller_pd && g.grant.run == run {
                revoked_grants.push(g.grant.clone());
                removed += 1;
                false
            } else {
                true
            }
        });
        self.pending_consents.retain(|c| {
            if c.caller_pd == caller_pd && c.run == run {
                removed += 1;
                false
            } else {
                true
            }
        });
        for g in revoked_grants {
            let _ = self.log_diary(
                now,
                Effect::Deny,
                g.right,
                &g.target,
                g.run,
                now,
                "collar:revoke_run",
            );
        }
        removed
    }

    /// Revoke all active grants and pending consents for an exiting PD (`OP_APP_EXIT`).
    pub fn revoke_pd(&mut self, caller_pd: u32, now: u64) -> usize {
        let mut removed = 0;
        let mut revoked_grants = Vec::new();
        self.active_grants.retain(|g| {
            if g.caller_pd == caller_pd {
                revoked_grants.push(g.grant.clone());
                removed += 1;
                false
            } else {
                true
            }
        });
        self.pending_consents.retain(|c| {
            if c.caller_pd == caller_pd {
                removed += 1;
                false
            } else {
                true
            }
        });
        for g in revoked_grants {
            let _ = self.log_diary(
                now,
                Effect::Deny,
                g.right,
                &g.target,
                g.run,
                now,
                "collar:revoke_pd",
            );
        }
        removed
    }

    fn rule_denies(&self, right: Right, target: &str, run: u64, now: u64) -> bool {
        self.rules
            .iter()
            .any(|r| r.effect == Effect::Deny && r.grant.matches(right, target, run, now))
    }

    fn rule_permit_expiry(&self, right: Right, target: &str, run: u64, now: u64) -> Option<u64> {
        self.rules
            .iter()
            .filter(|r| r.effect == Effect::Permit && r.grant.matches(right, target, run, now))
            .map(|r| r.grant.expires_at)
            .max()
    }

    #[allow(clippy::too_many_arguments)]
    fn mint_grant(
        &mut self,
        caller_pd: u32,
        actor: &str,
        right: Right,
        target: &str,
        run: u64,
        expires_at: u64,
        now: u64,
    ) -> ConsentStatus {
        // Update in place if an active grant already exists for this exact key.
        if let Some(idx) = self.active_grants.iter().position(|g| {
            g.caller_pd == caller_pd
                && g.grant.right == right
                && g.grant.target == target
                && g.grant.run == run
        }) {
            if self
                .log_diary(now, Effect::Permit, right, target, run, expires_at, actor)
                .is_err()
            {
                return ConsentStatus::Denied(DenyReason::DiaryFailure);
            }
            self.active_grants[idx].grant.expires_at = expires_at;
            return ConsentStatus::Granted(self.active_grants[idx].grant.clone());
        }

        if self.active_grants.len() >= MAX_ACTIVE_GRANTS {
            let _ = self.log_diary(now, Effect::Deny, right, target, run, now, actor);
            return ConsentStatus::Denied(DenyReason::GrantsFull);
        }

        // Fail closed: never mint a grant if the audit diary cannot record it.
        if self
            .log_diary(now, Effect::Permit, right, target, run, expires_at, actor)
            .is_err()
        {
            return ConsentStatus::Denied(DenyReason::DiaryFailure);
        }

        let grant = Grant {
            right,
            target: target.to_string(),
            run,
            expires_at,
        };
        let grant_id = self.alloc_grant_id();
        self.active_grants.push(ActiveGrant {
            grant_id,
            caller_pd,
            grant: grant.clone(),
        });
        ConsentStatus::Granted(grant)
    }

    #[allow(clippy::too_many_arguments)]
    fn log_diary(
        &mut self,
        at: u64,
        effect: Effect,
        right: Right,
        target: &str,
        run: u64,
        expires_at: u64,
        actor: &str,
    ) -> Result<(), DiaryWriteError> {
        let record = DiaryRecord {
            at,
            effect,
            right,
            target: target.to_string(),
            run,
            expires_at,
            actor: actor.to_string(),
        };
        let encoded = record.encode();
        self.diary.append(&encoded)?;
        self.diary_count = self.diary_count.saturating_add(1);
        Ok(())
    }

    fn alloc_consent_id(&mut self) -> u64 {
        let id = self.next_consent_id;
        self.next_consent_id = if id == u64::MAX { 1 } else { id + 1 };
        id
    }

    fn alloc_grant_id(&mut self) -> u64 {
        let id = self.next_grant_id;
        self.next_grant_id = if id == u64::MAX { 1 } else { id + 1 };
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{decode_reply, encode_reply, ReplyStatus};

    #[test]
    fn static_rules_issue_expiring_grants_for_all_six_core_rights() {
        let rules = "\
# Collar policy for a single boot run
permit graft target /apps/patchwork run 10 until 500
permit power target machine run 11 until 500
permit network target https://pkg.sexos.org run 12 until 500
permit disks target /disk/nvme0n1 run 13 until 500
permit devices target pci:00:1f.3 run 14 until 500
permit tether target usb:tether0 run 15 until 500
";
        let mut svc = CollarService::new(MemoryDiary::new());
        assert_eq!(svc.reload_rules(rules), Ok(6));

        let cases = [
            (20u32, "patchwork", Right::Graft, "/apps/patchwork", 10u64),
            (21, "spindle", Right::Power, "machine", 11),
            (22, "kaleidoscope", Right::Network, "https://pkg.sexos.org", 12),
            (23, "bdsm", Right::Disks, "/disk/nvme0n1", 13),
            (24, "saddle", Right::Devices, "pci:00:1f.3", 14),
            (25, "tether", Right::Tether, "usb:tether0", 15),
        ];

        for (pd, actor, right, target, run) in cases {
            let status = svc.request_grant(pd, actor, right, target, run, 120, 100);
            assert_eq!(
                status,
                ConsentStatus::Granted(Grant {
                    right,
                    target: target.to_string(),
                    run,
                    expires_at: 220,
                })
            );
            assert!(svc.check_grant(pd, right, target, run, 219));
            assert!(!svc.check_grant(pd, right, target, run, 220));
            // Wrong run, wrong PD, or wrong target must never match.
            assert!(!svc.check_grant(pd, right, target, run + 1, 150));
            assert!(!svc.check_grant(pd + 100, right, target, run, 150));
            assert!(!svc.check_grant(pd, right, "/other", run, 150));
        }

        let records = svc.diary().decoded_records().unwrap();
        assert_eq!(records.len(), 6);
        assert!(records.iter().all(|r| r.effect == Effect::Permit));
    }

    #[test]
    fn explicit_deny_rule_overrides_permit_and_blocks_consent_prompt() {
        let rules = "\
permit graft target /apps/untrusted run 7 until 1000
deny graft target /apps/untrusted run 7 until 1000
";
        let mut svc = CollarService::new(MemoryDiary::new());
        assert_eq!(svc.reload_rules(rules), Ok(2));

        let status = svc.request_grant(30, "spindle", Right::Graft, "/apps/untrusted", 7, 60, 10);
        assert_eq!(status, ConsentStatus::Denied(DenyReason::RuleDenied));
        assert!(svc.poll_pending_consents(SILK_SHELL_PD, 10).unwrap().is_empty());

        let records = svc.diary().decoded_records().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].effect, Effect::Deny);
        assert_eq!(records[0].right, Right::Graft);
    }

    #[test]
    fn malformed_rules_reload_is_atomic_and_preserves_existing_rules() {
        let mut svc = CollarService::new(MemoryDiary::new());
        assert_eq!(
            svc.reload_rules("permit power target machine run 1 until 900\n"),
            Ok(1)
        );
        // Wildcard rule must fail atomically and leave the previous rule intact.
        assert!(svc
            .reload_rules("permit power target * run 1 until 900\n")
            .is_err());
        assert_eq!(svc.rules().len(), 1);
        assert!(matches!(
            svc.request_grant(12, "spindle", Right::Power, "machine", 1, 30, 100),
            ConsentStatus::Granted(_)
        ));
    }

    #[test]
    fn silk_shell_consent_card_approve_and_deny_flow() {
        let mut svc = CollarService::new(MemoryDiary::new());

        // No rule matches -> queued for Silk Shell consent card.
        let pending = svc.request_grant(40, "spindle", Right::Power, "machine", 99, 45, 1000);
        let ConsentStatus::Pending(req_id) = pending else {
            panic!("expected pending consent card");
        };

        // Duplicate request returns the same pending card id.
        assert_eq!(
            svc.request_grant(40, "spindle", Right::Power, "machine", 99, 45, 1005),
            ConsentStatus::Pending(req_id)
        );

        // Unauthorized PD cannot poll or approve consent cards.
        assert_eq!(
            svc.poll_pending_consents(40, 1005),
            Err(DenyReason::UnauthorizedApprover)
        );
        assert_eq!(
            svc.decide_consent(
                40,
                "rogue",
                req_id,
                ConsentDecision::Approve { ttl_secs: 60 },
                1005
            ),
            Err(DenyReason::UnauthorizedApprover)
        );

        // Silk Shell polls and sees the card with SexOS terminology ("Reboot").
        let cards = svc.poll_pending_consents(SILK_SHELL_PD, 1010).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].id, req_id);
        assert!(cards[0].prompt_text().contains("Reboot"));

        // Silk Shell approves for 30s.
        let approved = svc
            .decide_consent(
                SILK_SHELL_PD,
                "silk-shell:person",
                req_id,
                ConsentDecision::Approve { ttl_secs: 30 },
                1010,
            )
            .unwrap();
        assert_eq!(
            approved,
            ConsentStatus::Granted(Grant {
                right: Right::Power,
                target: "machine".to_string(),
                run: 99,
                expires_at: 1040,
            })
        );
        assert!(svc.check_grant(40, Right::Power, "machine", 99, 1039));
        assert!(!svc.check_grant(40, Right::Power, "machine", 99, 1040));

        // Second request denied by the person in Silk Shell.
        let ConsentStatus::Pending(req2) =
            svc.request_grant(41, "kaleidoscope", Right::Network, "example.com", 5, 60, 1050)
        else {
            panic!("expected pending");
        };
        let denied = svc
            .decide_consent(
                SILK_SHELL_PD,
                "silk-shell:person",
                req2,
                ConsentDecision::Deny,
                1055,
            )
            .unwrap();
        assert_eq!(denied, ConsentStatus::Denied(DenyReason::UserDenied));
        assert!(!svc.check_grant(41, Right::Network, "example.com", 5, 1056));
    }

    #[test]
    fn rule_deny_reloaded_after_grant_immediately_revokes_effective_access() {
        let mut svc = CollarService::new(MemoryDiary::new());
        let ConsentStatus::Pending(id) =
            svc.request_grant(50, "tether", Right::Tether, "usb:0", 12, 300, 100)
        else {
            panic!("expected pending");
        };
        svc.decide_consent(
            SILK_SHELL_PD,
            "silk-shell:person",
            id,
            ConsentDecision::Approve { ttl_secs: 300 },
            101,
        )
        .unwrap();
        assert!(svc.check_grant(50, Right::Tether, "usb:0", 12, 150));

        // Reload rules with explicit deny -> check_grant immediately returns false.
        svc.reload_rules("deny tether target usb:0 run 12 until 1000\n")
            .unwrap();
        assert!(!svc.check_grant(50, Right::Tether, "usb:0", 12, 151));
    }

    #[test]
    fn revoke_run_and_revoke_pd_clear_grants_and_pending_cards() {
        let mut svc = CollarService::new(MemoryDiary::new());
        svc.reload_rules(
            "permit disks target /disk/0 run 1 until 500\npermit devices target usb:1 run 2 until 500\n",
        )
        .unwrap();
        assert!(matches!(
            svc.request_grant(60, "app", Right::Disks, "/disk/0", 1, 100, 10),
            ConsentStatus::Granted(_)
        ));
        assert!(matches!(
            svc.request_grant(60, "app", Right::Devices, "usb:1", 2, 100, 10),
            ConsentStatus::Granted(_)
        ));
        assert!(matches!(
            svc.request_grant(60, "app", Right::Graft, "/apps/x", 3, 100, 10),
            ConsentStatus::Pending(_)
        ));

        assert_eq!(svc.revoke_run(60, 1, 20), 1);
        assert!(!svc.check_grant(60, Right::Disks, "/disk/0", 1, 21));
        assert!(svc.check_grant(60, Right::Devices, "usb:1", 2, 21));

        // Exiting PD revokes remaining grant + pending consent card.
        assert_eq!(svc.revoke_pd(60, 25), 2);
        assert!(!svc.check_grant(60, Right::Devices, "usb:1", 2, 26));
        assert!(svc.poll_pending_consents(SILK_SHELL_PD, 26).unwrap().is_empty());
    }

    #[test]
    fn diary_write_failure_fails_closed_without_minting_grant() {
        let mut diary = MemoryDiary::new();
        diary.set_fail_next(true);
        let mut svc = CollarService::new(diary);
        svc.reload_rules("permit graft target /apps/a run 1 until 500\n")
            .unwrap();

        let status = svc.request_grant(70, "spindle", Right::Graft, "/apps/a", 1, 60, 10);
        assert_eq!(status, ConsentStatus::Denied(DenyReason::DiaryFailure));
        assert!(!svc.check_grant(70, Right::Graft, "/apps/a", 1, 11));
        assert!(svc.active_grants().is_empty());
    }

    #[test]
    fn pending_consent_expires_and_logs_deny() {
        let mut svc = CollarService::new(MemoryDiary::new());
        let ConsentStatus::Pending(id) =
            svc.request_grant(80, "spindle", Right::Disks, "/disk/2", 4, 120, 100)
        else {
            panic!("expected pending");
        };
        // After CONSENT_PROMPT_TTL_SECS (60s), card is expired.
        assert_eq!(
            svc.decide_consent(
                SILK_SHELL_PD,
                "silk-shell:person",
                id,
                ConsentDecision::Approve { ttl_secs: 60 },
                160
            ),
            Err(DenyReason::NotFound)
        );
        let records = svc.diary().decoded_records().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].effect, Effect::Deny);
        assert_eq!(records[0].actor, "collar:expired");
    }

    #[test]
    fn reply_word_codec_round_trips() {
        for status in [
            ReplyStatus::Granted { expires_at: 123456 },
            ReplyStatus::Pending { request_id: 42 },
            ReplyStatus::Denied {
                reason: DenyReason::RuleDenied,
            },
            ReplyStatus::Ok { count: 7 },
        ] {
            let word = encode_reply(status);
            assert_eq!(decode_reply(word), Some(status));
        }
        assert_eq!(decode_reply(0), None);
    }
}
