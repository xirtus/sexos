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
use crate::schedule::GrantGuard;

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

    /// Export all recorded audit entries as newline-delimited JSONL for Tatami's
    /// Collar Diary viewer.
    pub fn export_jsonl(&self) -> Result<String, sex_collar::DiaryError> {
        let records = self.decoded_records()?;
        Ok(crate::diary_codec::encode_jsonl_batch(&records))
    }

    /// Render human-readable audit lines for Tatami's Collar Diary viewer.
    pub fn export_human_lines(&self) -> Result<Vec<String>, sex_collar::DiaryError> {
        let records = self.decoded_records()?;
        Ok(records
            .iter()
            .map(crate::diary_codec::format_human_line)
            .collect())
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

/// Receipt returned by a successful atomic `/system/collar/rules` hot-reload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReloadReceipt {
    pub generation: u64,
    pub rules_loaded: usize,
    pub revoked_grants: usize,
    pub reloaded_at: u64,
}

/// Pure Collar rights engine.
pub struct CollarService<D: DiarySink> {
    rules: Vec<Rule>,
    rules_generation: u64,
    last_reload_at: u64,
    active_grants: Vec<ActiveGrant>,
    pending_consents: Vec<ConsentCard>,
    diary: D,
    silk_shell_pd: u32,
    next_consent_id: u64,
    next_grant_id: u64,
    diary_count: u64,
    grant_guard: GrantGuard,
}

impl<D: DiarySink> CollarService<D> {
    pub fn new(diary: D) -> Self {
        Self::with_shell_pd(diary, SILK_SHELL_PD)
    }

    pub fn with_shell_pd(diary: D, silk_shell_pd: u32) -> Self {
        Self {
            rules: Vec::new(),
            rules_generation: 0,
            last_reload_at: 0,
            active_grants: Vec::new(),
            pending_consents: Vec::new(),
            diary,
            silk_shell_pd,
            next_consent_id: 1,
            next_grant_id: 1,
            diary_count: 0,
            grant_guard: GrantGuard::default(),
        }
    }

    pub fn grant_guard(&self) -> &GrantGuard {
        &self.grant_guard
    }

    pub fn grant_guard_mut(&mut self) -> &mut GrantGuard {
        &mut self.grant_guard
    }

    pub fn is_session_locked(&self) -> bool {
        self.grant_guard.is_session_locked()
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

    pub fn rules_generation(&self) -> u64 {
        self.rules_generation
    }

    pub fn last_reload_at(&self) -> u64 {
        self.last_reload_at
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
        self.rules_generation = self.rules_generation.saturating_add(1);
        Ok(count)
    }

    /// Atomic `/system/collar/rules` hot-reload with rollback on parse error.
    ///
    /// - If `rules_text` fails to parse on any line, returns `Err(RuleError)` and
    ///   leaves the existing rules, generation, and active grants untouched.
    /// - On success, swaps the new rules in atomically, increments `rules_generation`,
    ///   and immediately revokes any active grants now contradicted by a `deny` rule.
    pub fn hot_reload_rules(
        &mut self,
        rules_text: &str,
        now: u64,
    ) -> Result<ReloadReceipt, RuleError> {
        let parsed = parse_rules(rules_text)?;
        let rules_loaded = parsed.len();
        self.rules = parsed;
        self.rules_generation = self.rules_generation.saturating_add(1);
        self.last_reload_at = now;

        // Immediately prune active grants that violate a newly loaded `deny` rule.
        let mut revoked_grants = Vec::new();
        let rules_ref = &self.rules;
        self.active_grants.retain(|g| {
            let denied = rules_ref.iter().any(|r| {
                r.effect == Effect::Deny
                    && r.grant
                        .matches(g.grant.right, &g.grant.target, g.grant.run, now)
            });
            if denied {
                revoked_grants.push(g.grant.clone());
                false
            } else {
                true
            }
        });
        let revoked_count = revoked_grants.len();
        for g in revoked_grants {
            let _ = self.log_diary(
                now,
                Effect::Deny,
                g.right,
                &g.target,
                g.run,
                now,
                "collar:hot_reload_deny",
            );
        }

        Ok(ReloadReceipt {
            generation: self.rules_generation,
            rules_loaded,
            revoked_grants: revoked_count,
            reloaded_at: now,
        })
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

        // 1b. Enforce session lock, time-of-day policy window, and per-PD rate limit.
        if let Err(denial) = self.grant_guard.check(caller_pd, now) {
            let _ = self.log_diary(now, Effect::Deny, right, target, run, now, actor);
            return ConsentStatus::Denied(denial.into_deny_reason());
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
                if let Err(denial) = self.grant_guard.check(card.caller_pd, now) {
                    let _ = self.log_diary(
                        now,
                        Effect::Deny,
                        card.right,
                        &card.target,
                        card.run,
                        now,
                        approver_actor,
                    );
                    return Ok(ConsentStatus::Denied(denial.into_deny_reason()));
                }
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

    /// The PD that holds active grant `grant_id`, if any.
    pub fn grant_owner(&self, grant_id: u64) -> Option<u32> {
        self.active_grants
            .iter()
            .find(|g| g.grant_id == grant_id)
            .map(|g| g.caller_pd)
    }

    /// Revoke a single active grant by its unique `grant_id`.
    /// Returns `true` if a matching grant was found and revoked.
    pub fn revoke_grant(&mut self, grant_id: u64, now: u64) -> bool {
        if grant_id == 0 {
            return false;
        }
        let Some(pos) = self.active_grants.iter().position(|g| g.grant_id == grant_id) else {
            return false;
        };
        let removed = self.active_grants.remove(pos);
        let _ = self.log_diary(
            now,
            Effect::Deny,
            removed.grant.right,
            &removed.grant.target,
            removed.grant.run,
            now,
            "collar:revoke_grant",
        );
        true
    }

    /// Revoke all active grants and pending consents for a given `requester_pd`.
    pub fn revoke_requester_pd(&mut self, requester_pd: u32, now: u64) -> usize {
        self.revoke_pd(requester_pd, now)
    }

    /// Automatically revoke all active elevated grants and pending consent cards
    /// when the user locks the screen, recording diary audit entries for each
    /// revoked item and blocking new grants until `on_session_unlock`.
    ///
    /// Returns the number of active grants revoked.
    pub fn on_session_lock(&mut self, now: u64) -> usize {
        self.grant_guard.on_session_lock(now);

        let revoked_grants: Vec<ActiveGrant> = self.active_grants.drain(..).collect();
        let cancelled_consents: Vec<ConsentCard> = self.pending_consents.drain(..).collect();
        let revoked_count = revoked_grants.len();

        for g in revoked_grants {
            let _ = self.log_diary(
                now,
                Effect::Deny,
                g.grant.right,
                &g.grant.target,
                g.grant.run,
                now,
                "collar:session_lock",
            );
        }
        for c in cancelled_consents {
            let _ = self.log_diary(
                now,
                Effect::Deny,
                c.right,
                &c.target,
                c.run,
                now,
                "collar:session_lock",
            );
        }

        revoked_count
    }

    /// Clear the session-lock gate once the user unlocks the screen.
    /// Previously revoked grants stay revoked and must be re-requested.
    pub fn on_session_unlock(&mut self, now: u64) {
        self.grant_guard.on_session_unlock(now);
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
            self.grant_guard.record_grant(caller_pd, now);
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
        self.grant_guard.record_grant(caller_pd, now);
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
        assert!(cards[0].prompt_text().contains("reboot"));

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

    #[test]
    fn hot_reload_rules_rolls_back_on_error_and_prunes_denied_grants_on_success() {
        let mut svc = CollarService::new(MemoryDiary::new());
        let initial = "\
permit graft target /apps/patchwork run 10 until 1000
permit network target https://pkg.sexos.org run 11 until 1000
";
        let r1 = svc.hot_reload_rules(initial, 100).unwrap();
        assert_eq!(
            r1,
            ReloadReceipt {
                generation: 1,
                rules_loaded: 2,
                revoked_grants: 0,
                reloaded_at: 100,
            }
        );

        assert!(matches!(
            svc.request_grant(20, "patchwork", Right::Graft, "/apps/patchwork", 10, 200, 110),
            ConsentStatus::Granted(_)
        ));
        assert!(matches!(
            svc.request_grant(21, "kaleidoscope", Right::Network, "https://pkg.sexos.org", 11, 200, 110),
            ConsentStatus::Granted(_)
        ));
        assert_eq!(svc.active_grants().len(), 2);

        // Malformed rules file (syntax error on line 2) must roll back completely.
        let bad = "\
permit graft target /apps/patchwork run 10 until 1000
permit bogus_right target /apps/x run 1 until 500
";
        assert!(svc.hot_reload_rules(bad, 120).is_err());
        assert_eq!(svc.rules_generation(), 1);
        assert_eq!(svc.last_reload_at(), 100);
        assert_eq!(svc.rules().len(), 2);
        assert_eq!(svc.active_grants().len(), 2);
        assert!(svc.check_grant(20, Right::Graft, "/apps/patchwork", 10, 125));

        // Valid hot-reload adding an explicit deny for network revokes only that grant.
        let updated = "\
permit graft target /apps/patchwork run 10 until 1000
deny network target https://pkg.sexos.org run 11 until 1000
";
        let r2 = svc.hot_reload_rules(updated, 130).unwrap();
        assert_eq!(r2.generation, 2);
        assert_eq!(r2.rules_loaded, 2);
        assert_eq!(r2.revoked_grants, 1);
        assert_eq!(svc.active_grants().len(), 1);
        assert!(svc.check_grant(20, Right::Graft, "/apps/patchwork", 10, 131));
        assert!(!svc.check_grant(21, Right::Network, "https://pkg.sexos.org", 11, 131));
    }

    #[test]
    fn revoke_by_grant_id_and_requester_pd_audits_and_isolates_grants() {
        let mut svc = CollarService::new(MemoryDiary::new());
        svc.reload_rules(
            "permit graft target /apps/a run 1 until 1000\n\
             permit graft target /apps/b run 2 until 1000\n\
             permit power target machine run 3 until 1000\n",
        )
        .unwrap();

        assert!(matches!(
            svc.request_grant(30, "patchwork", Right::Graft, "/apps/a", 1, 100, 10),
            ConsentStatus::Granted(_)
        ));
        assert!(matches!(
            svc.request_grant(30, "patchwork", Right::Graft, "/apps/b", 2, 100, 10),
            ConsentStatus::Granted(_)
        ));
        assert!(matches!(
            svc.request_grant(31, "spindle", Right::Power, "machine", 3, 100, 10),
            ConsentStatus::Granted(_)
        ));

        let id_a = svc
            .active_grants()
            .iter()
            .find(|g| g.grant.target == "/apps/a")
            .unwrap()
            .grant_id;
        assert!(svc.revoke_grant(id_a, 20));
        // Double revoke of same grant_id returns false.
        assert!(!svc.revoke_grant(id_a, 21));
        assert!(!svc.check_grant(30, Right::Graft, "/apps/a", 1, 22));
        // Sibling grant on same PD stays active.
        assert!(svc.check_grant(30, Right::Graft, "/apps/b", 2, 22));
        // Other PD's grant stays active.
        assert!(svc.check_grant(31, Right::Power, "machine", 3, 22));

        // Revoke remaining grants for requester_pd=30.
        assert_eq!(svc.revoke_requester_pd(30, 30), 1);
        assert!(!svc.check_grant(30, Right::Graft, "/apps/b", 2, 31));
        assert!(svc.check_grant(31, Right::Power, "machine", 3, 31));
    }

    #[test]
    fn compact_jsonl_diary_codec_round_trips_and_formats_for_tatami() {
        use crate::diary_codec::{
            decode_jsonl, decode_jsonl_batch, encode_jsonl, format_human_line, DiaryCodecError,
        };

        let mut svc = CollarService::new(MemoryDiary::new());
        svc.reload_rules(
            "permit graft target /apps/patchwork run 10 until 500\n\
             deny power target machine run 11 until 500\n",
        )
        .unwrap();
        let _ = svc.request_grant(20, "patchwork", Right::Graft, "/apps/patchwork", 10, 120, 100);
        let _ = svc.request_grant(21, "spindle", Right::Power, "machine", 11, 60, 105);

        let original = svc.diary().decoded_records().unwrap();
        assert_eq!(original.len(), 2);

        // Single-record JSONL round-trip.
        let line0 = encode_jsonl(&original[0]);
        assert!(line0.starts_with("{\"at\":100,"));
        assert!(line0.contains("\"right\":\"graft\""));
        assert_eq!(decode_jsonl(&line0), Ok(original[0].clone()));

        // Batch JSONL export and parse round-trip.
        let jsonl = svc.diary().export_jsonl().unwrap();
        let parsed = decode_jsonl_batch(&jsonl).unwrap();
        assert_eq!(parsed, original);

        // Human-readable Tatami lines use SexOS terminology ("graft", "Reboot").
        let human = svc.diary().export_human_lines().unwrap();
        assert_eq!(human.len(), 2);
        assert!(human[0].contains("PERMIT") && human[0].contains("graft"));
        assert!(human[1].contains("DENY") && human[1].contains("reboot"));
        let _ = format_human_line(&original[0]);

        // Escaped quotes & backslashes round-trip cleanly.
        let escaped_rec = DiaryRecord {
            at: 999,
            effect: Effect::Deny,
            right: Right::Update,
            target: "/sys/hotswap\"v2\\a".to_string(),
            run: 77,
            expires_at: 1200,
            actor: "silk-shell:person".to_string(),
        };
        let enc = encode_jsonl(&escaped_rec);
        assert_eq!(decode_jsonl(&enc), Ok(escaped_rec));

        // Malformed lines fail closed.
        assert_eq!(decode_jsonl(""), Err(DiaryCodecError::MalformedJson));
        assert_eq!(
            decode_jsonl("{\"at\":1,\"effect\":\"maybe\",\"right\":\"graft\",\"target\":\"/a\",\"run\":1,\"until\":2,\"actor\":\"x\"}"),
            Err(DiaryCodecError::InvalidEffect)
        );
        assert_eq!(
            decode_jsonl("{\"at\":1,\"effect\":\"permit\",\"right\":\"graft\",\"run\":1,\"until\":2,\"actor\":\"x\"}"),
            Err(DiaryCodecError::MissingField("target"))
        );
    }

    #[test]
    fn per_pd_sliding_window_rate_limit_blocks_grant_flood_and_recovers() {
        let mut svc = CollarService::new(MemoryDiary::new());
        svc.grant_guard_mut().set_rate_limit(2, 60);
        svc.reload_rules(
            "permit graft target /apps/a run 1 until 1000\n\
             permit graft target /apps/b run 2 until 1000\n\
             permit graft target /apps/c run 3 until 1000\n\
             permit graft target /apps/d run 4 until 1000\n",
        )
        .unwrap();

        // First two grants for PD 20 succeed at t=100 and t=120.
        assert!(matches!(
            svc.request_grant(20, "patchwork", Right::Graft, "/apps/a", 1, 60, 100),
            ConsentStatus::Granted(_)
        ));
        assert!(matches!(
            svc.request_grant(20, "patchwork", Right::Graft, "/apps/b", 2, 60, 120),
            ConsentStatus::Granted(_)
        ));

        // Third grant for PD 20 within the 60s sliding window is rate-limited.
        assert_eq!(
            svc.request_grant(20, "patchwork", Right::Graft, "/apps/c", 3, 60, 159),
            ConsentStatus::Denied(DenyReason::RateLimited)
        );

        // Separate PD 21 has its own independent bucket and succeeds.
        assert!(matches!(
            svc.request_grant(21, "spindle", Right::Graft, "/apps/c", 3, 60, 159),
            ConsentStatus::Granted(_)
        ));

        // At t=160, the t=100 grant expires from the 60s sliding window -> PD 20 can mint again.
        assert!(matches!(
            svc.request_grant(20, "patchwork", Right::Graft, "/apps/d", 4, 60, 160),
            ConsentStatus::Granted(_)
        ));

        // Diary recorded the rate-limit denial.
        let records = svc.diary().decoded_records().unwrap();
        assert_eq!(
            records.iter().filter(|r| r.effect == Effect::Deny).count(),
            1
        );
    }

    #[test]
    fn time_window_policy_blocks_outside_hours_and_permits_inside() {
        use crate::schedule::TimeWindow;

        let mut svc = CollarService::new(MemoryDiary::new());
        // Restrict elevated grants to 09:00..17:00 UTC.
        svc.grant_guard_mut()
            .set_time_window(TimeWindow::from_hm(9, 0, 17, 0));
        svc.reload_rules("permit power target machine run 1 until 100000\n")
            .unwrap();

        // 08:30 (30_600s) -> outside policy window.
        assert_eq!(
            svc.request_grant(30, "spindle", Right::Power, "machine", 1, 60, 8 * 3600 + 30 * 60),
            ConsentStatus::Denied(DenyReason::OutsideTimeWindow)
        );
        // 17:00 (61_200s) -> end_min is exclusive, outside policy window.
        assert_eq!(
            svc.request_grant(30, "spindle", Right::Power, "machine", 1, 60, 17 * 3600),
            ConsentStatus::Denied(DenyReason::OutsideTimeWindow)
        );
        // 10:15 (36_900s) -> inside policy window, granted.
        assert!(matches!(
            svc.request_grant(30, "spindle", Right::Power, "machine", 1, 60, 10 * 3600 + 15 * 60),
            ConsentStatus::Granted(_)
        ));
    }

    #[test]
    fn on_session_lock_revokes_all_active_grants_and_writes_diary_audit_records() {
        let mut svc = CollarService::new(MemoryDiary::new());
        svc.reload_rules(
            "permit graft target /apps/patchwork run 10 until 2000\n\
             permit disks target /disk/nvme0n1 run 11 until 2000\n",
        )
        .unwrap();

        // Mint two active elevated grants across two different PDs, plus one pending consent card.
        assert!(matches!(
            svc.request_grant(20, "patchwork", Right::Graft, "/apps/patchwork", 10, 300, 100),
            ConsentStatus::Granted(_)
        ));
        assert!(matches!(
            svc.request_grant(21, "bdsm", Right::Disks, "/disk/nvme0n1", 11, 300, 105),
            ConsentStatus::Granted(_)
        ));
        assert!(matches!(
            svc.request_grant(22, "spindle", Right::Power, "machine", 12, 120, 110),
            ConsentStatus::Pending(_)
        ));
        assert_eq!(svc.active_grants().len(), 2);

        // User locks the screen at t=200 -> all active grants & pending prompts revoked.
        let revoked = svc.on_session_lock(200);
        assert_eq!(revoked, 2);
        assert!(svc.is_session_locked());
        assert!(svc.active_grants().is_empty());
        assert!(!svc.check_grant(20, Right::Graft, "/apps/patchwork", 10, 201));
        assert!(!svc.check_grant(21, Right::Disks, "/disk/nvme0n1", 11, 201));
        assert!(svc.poll_pending_consents(SILK_SHELL_PD, 201).unwrap().is_empty());

        // While locked, new grant requests are denied with SessionLocked.
        assert_eq!(
            svc.request_grant(20, "patchwork", Right::Graft, "/apps/patchwork", 10, 60, 205),
            ConsentStatus::Denied(DenyReason::SessionLocked)
        );

        // Verify diary audit records include "collar:session_lock" denials for every revoked item.
        let records = svc.diary().decoded_records().unwrap();
        let lock_audits: Vec<_> = records
            .iter()
            .filter(|r| r.actor == "collar:session_lock" && r.effect == Effect::Deny && r.at == 200)
            .collect();
        // 2 revoked active grants + 1 cancelled pending consent card = 3 lock audit entries.
        assert_eq!(lock_audits.len(), 3);

        // After unlock, previously revoked grants stay revoked until re-requested,
        // and new requests succeed again.
        svc.on_session_unlock(250);
        assert!(!svc.is_session_locked());
        assert!(!svc.check_grant(20, Right::Graft, "/apps/patchwork", 10, 251));
        assert!(matches!(
            svc.request_grant(20, "patchwork", Right::Graft, "/apps/patchwork", 10, 60, 252),
            ConsentStatus::Granted(_)
        ));
    }
}
