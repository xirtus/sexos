// SPDX-License-Identifier: GPL-3.0-only
//! Collar AI-Agent Action Firewall & Prompt-Taint Guard (`#![no_std]` + `alloc`).
//!
//! Enforces zero-trust information-flow and action-budget boundaries for
//! autonomous AI agents running on SexOS:
//!
//! - **Monotonic context taint tracking ([`TaintLevel`])**: once an agent
//!   session ingests untrusted web, email, or external content
//!   (`TaintLevel::UntrustedExternal`), [`AiAgentGuard`] strictly blocks silent
//!   [`AgentActionKind::NetworkEgress`] (data exfiltration) and destructive
//!   [`AgentActionKind::SystemPrune`] unless the human at Silk Shell grants an
//!   explicit, one-shot, target-bound Collar Consent Card override.
//! - **Per-session action & rate budgets ([`SessionBudget`])**: bounds total
//!   actions, mutating actions, network egress count, and sliding-window burst
//!   rate to stop runaway agent loops fail-closed.
//! - **1-click reversible rollback ([`ActionUndoJournal`])**: records every
//!   approved write, move, graft, or prune with its inverse rollback payload
//!   for deterministic reverse-order (LIFO) restoration.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::service::SILK_SHELL_PD;

/// Default maximum total actions allowed in a single AI-agent session.
pub const DEFAULT_MAX_SESSION_ACTIONS: u32 = 64;
/// Default maximum mutating actions (`WriteLocal`, `SystemGraft`, `SystemPrune`) per session.
pub const DEFAULT_MAX_SESSION_WRITES: u32 = 16;
/// Default maximum `NetworkEgress` actions per session.
pub const DEFAULT_MAX_SESSION_EGRESS: u32 = 8;

/// Most distinct taint sources one session remembers.
pub const MAX_TAINT_SOURCES: usize = 32;

/// Default sliding rate-limit window duration in seconds.
pub const DEFAULT_AGENT_RATE_WINDOW_SECS: u64 = 60;
/// Default maximum actions allowed within one sliding rate-limit window.
pub const DEFAULT_MAX_ACTIONS_PER_WINDOW: u32 = 20;
/// Hard ceiling for human consent override TTL (seconds).
pub const MAX_AGENT_CONSENT_TTL_SECS: u64 = 300;

/// PDX opcode: escalate taint level for an AI-agent session.
pub const OP_COLLAR_AGENT_TAINT: u64 = 0xC9;
/// PDX opcode: evaluate an AI-agent action against taint and budget policy.
pub const OP_COLLAR_AGENT_CHECK: u64 = 0xCA;
/// PDX opcode: Silk Shell grants an explicit one-shot human consent override.
pub const OP_COLLAR_AGENT_CONSENT: u64 = 0xCB;
/// PDX opcode: trigger 1-click reverse-order rollback for an AI-agent session.
pub const OP_COLLAR_AGENT_ROLLBACK: u64 = 0xCC;

/// Monotonic information-flow taint level for an AI-agent session context.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[repr(u8)]
pub enum TaintLevel {
    /// Prompt and context originated solely from the authenticated human user.
    TrustedUser = 0,
    /// Session has read files or state from the local user workspace.
    LocalWorkspace = 1,
    /// Session has ingested untrusted external content (web pages, email, APIs, attachments).
    UntrustedExternal = 2,
}

impl TaintLevel {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::TrustedUser),
            1 => Some(Self::LocalWorkspace),
            2 => Some(Self::UntrustedExternal),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TrustedUser => "trusted_user",
            Self::LocalWorkspace => "local_workspace",
            Self::UntrustedExternal => "untrusted_external",
        }
    }

    /// Monotonically join two taint levels; taint can only escalate, never silently clear.
    pub const fn escalate(self, observed: Self) -> Self {
        if (observed as u8) > (self as u8) {
            observed
        } else {
            self
        }
    }
}

/// Action categories mediated by the Collar AI-Agent Action Firewall.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum AgentActionKind {
    ReadLocal = 1,
    WriteLocal = 2,
    NetworkEgress = 3,
    SystemPrune = 4,
    SystemGraft = 5,
    ClipboardRead = 6,
    LaunchApp = 7,
}

impl AgentActionKind {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::ReadLocal),
            2 => Some(Self::WriteLocal),
            3 => Some(Self::NetworkEgress),
            4 => Some(Self::SystemPrune),
            5 => Some(Self::SystemGraft),
            6 => Some(Self::ClipboardRead),
            7 => Some(Self::LaunchApp),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadLocal => "read_local",
            Self::WriteLocal => "write_local",
            Self::NetworkEgress => "network_egress",
            Self::SystemPrune => "system_prune",
            Self::SystemGraft => "system_graft",
            Self::ClipboardRead => "clipboard_read",
            Self::LaunchApp => "launch_app",
        }
    }

    /// Human-readable canonical SexOS action label for Silk Shell consent cards.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ReadLocal => "read local file",
            Self::WriteLocal => "write local file",
            Self::NetworkEgress => "send network egress",
            Self::SystemPrune => "prune system state",
            Self::SystemGraft => "graft system state",
            Self::ClipboardRead => "read clipboard",
            Self::LaunchApp => "launch app",
        }
    }

    /// Returns `true` for actions that mutate local or system state.
    pub const fn is_mutating(self) -> bool {
        matches!(self, Self::WriteLocal | Self::SystemPrune | Self::SystemGraft)
    }
}

/// Firewall verdict returned by [`AiAgentGuard::evaluate_action`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum GuardDecision {
    /// Action is permitted under current taint level, budget, or explicit human consent.
    Allow = 1,
    /// Action requires an explicit Silk Shell Collar Consent Card before proceeding.
    RequireConsentCard = 2,
    /// Action is strictly denied due to `UntrustedExternal` taint (exfiltration or destructive prune).
    DenyTaintExfiltration = 3,
    /// Session action count or sliding-window rate budget is exhausted.
    DenyBudgetExhausted = 4,
}

impl GuardDecision {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::RequireConsentCard => "require_consent_card",
            Self::DenyTaintExfiltration => "deny_taint_exfiltration",
            Self::DenyBudgetExhausted => "deny_budget_exhausted",
        }
    }
}

/// Errors returned when issuing an explicit human Collar Consent Card override.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsentError {
    /// Only Silk Shell (`SILK_SHELL_PD`) may issue human consent approvals.
    UnauthorizedApprover,
    /// Target session does not exist.
    UnknownSession,
    /// Consent override TTL must be non-zero.
    ZeroTtl,
    /// Target string must be non-empty.
    EmptyTarget,
}

/// Per-session action count and sliding-window rate budget.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionBudget {
    /// Total actions allowed across the entire session lifetime.
    pub max_total_actions: u32,
    /// Maximum mutating actions (`WriteLocal`, `SystemPrune`, `SystemGraft`).
    pub max_writes: u32,
    /// Maximum `NetworkEgress` actions.
    pub max_network_egress: u32,
    /// Sliding rate-limit window duration in seconds (0 disables window check).
    pub rate_window_secs: u64,
    /// Maximum actions permitted inside `rate_window_secs`.
    pub max_actions_per_window: u32,
}

impl SessionBudget {
    pub const fn new(
        max_total_actions: u32,
        max_writes: u32,
        max_network_egress: u32,
        rate_window_secs: u64,
        max_actions_per_window: u32,
    ) -> Self {
        Self {
            max_total_actions,
            max_writes,
            max_network_egress,
            rate_window_secs,
            max_actions_per_window,
        }
    }

    pub const fn standard() -> Self {
        Self {
            max_total_actions: DEFAULT_MAX_SESSION_ACTIONS,
            max_writes: DEFAULT_MAX_SESSION_WRITES,
            max_network_egress: DEFAULT_MAX_SESSION_EGRESS,
            rate_window_secs: DEFAULT_AGENT_RATE_WINDOW_SECS,
            max_actions_per_window: DEFAULT_MAX_ACTIONS_PER_WINDOW,
        }
    }
}

impl Default for SessionBudget {
    fn default() -> Self {
        Self::standard()
    }
}

/// Inverse rollback payload recorded for every approved mutating agent action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UndoOperation {
    /// Restore a modified or pruned file to its exact prior bytes.
    RestoreBytes {
        path: String,
        previous_bytes: Vec<u8>,
    },
    /// Remove a file or artifact newly created by the agent.
    RemoveCreated { path: String },
    /// Move a renamed or relocated path back to its original location.
    MoveBack {
        current_path: String,
        original_path: String,
    },
    /// Revert a system graft or prune operation using an opaque inverse state blob.
    RevertState {
        target: String,
        inverse_payload: Vec<u8>,
    },
}

/// Single entry in the 1-click reversible [`ActionUndoJournal`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UndoJournalEntry {
    pub entry_id: u64,
    pub session_id: u64,
    pub timestamp: u64,
    pub action: AgentActionKind,
    pub target: String,
    pub inverse: UndoOperation,
    pub rolled_back: bool,
}

/// 1-click reversible undo journal storing inverse rollback payloads for every
/// approved write, move, graft, or prune performed by an AI-agent session.
#[derive(Clone, Debug)]
pub struct ActionUndoJournal {
    entries: Vec<UndoJournalEntry>,
    next_entry_id: u64,
    total_rollbacks: u64,
}

impl ActionUndoJournal {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            next_entry_id: 1,
            total_rollbacks: 0,
        }
    }

    /// Append a reversible action entry with its inverse rollback payload.
    pub fn record(
        &mut self,
        session_id: u64,
        timestamp: u64,
        action: AgentActionKind,
        target: &str,
        inverse: UndoOperation,
    ) -> u64 {
        let entry_id = self.next_entry_id;
        self.next_entry_id = self.next_entry_id.saturating_add(1);
        self.entries.push(UndoJournalEntry {
            entry_id,
            session_id,
            timestamp,
            action,
            target: target.to_string(),
            inverse,
            rolled_back: false,
        });
        entry_id
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of entries that have not yet been rolled back.
    pub fn pending_count(&self) -> usize {
        self.entries.iter().filter(|e| !e.rolled_back).count()
    }

    /// Number of pending entries belonging to `session_id`.
    pub fn pending_for_session(&self, session_id: u64) -> usize {
        self.entries
            .iter()
            .filter(|e| e.session_id == session_id && !e.rolled_back)
            .count()
    }

    pub fn total_rollbacks(&self) -> u64 {
        self.total_rollbacks
    }

    pub fn entries(&self) -> &[UndoJournalEntry] {
        &self.entries
    }

    /// Roll back the single most recent pending entry for `session_id` (LIFO).
    pub fn rollback_last(&mut self, session_id: u64) -> Option<UndoJournalEntry> {
        for entry in self.entries.iter_mut().rev() {
            if entry.session_id == session_id && !entry.rolled_back {
                entry.rolled_back = true;
                self.total_rollbacks = self.total_rollbacks.saturating_add(1);
                return Some(entry.clone());
            }
        }
        None
    }

    /// 1-click session rollback: marks all pending entries for `session_id` as
    /// rolled back and returns them in strict reverse chronological (LIFO) order.
    pub fn rollback_session(&mut self, session_id: u64) -> Vec<UndoJournalEntry> {
        let mut plan = Vec::new();
        for entry in self.entries.iter_mut().rev() {
            if entry.session_id == session_id && !entry.rolled_back {
                entry.rolled_back = true;
                self.total_rollbacks = self.total_rollbacks.saturating_add(1);
                plan.push(entry.clone());
            }
        }
        plan
    }

    /// Execute a 1-click reverse-order (LIFO) rollback using a caller-provided
    /// `apply` closure. Each entry is marked rolled back only after `apply`
    /// succeeds; if `apply` fails on an entry, rollback halts and returns
    /// `Err((entry_id, error))` with remaining entries preserved as pending.
    pub fn rollback_session_with<F, E>(
        &mut self,
        session_id: u64,
        mut apply: F,
    ) -> Result<usize, (u64, E)>
    where
        F: FnMut(&UndoJournalEntry) -> Result<(), E>,
    {
        let mut applied = 0usize;
        for entry in self.entries.iter_mut().rev() {
            if entry.session_id == session_id && !entry.rolled_back {
                if let Err(err) = apply(entry) {
                    return Err((entry.entry_id, err));
                }
                entry.rolled_back = true;
                self.total_rollbacks = self.total_rollbacks.saturating_add(1);
                applied += 1;
            }
        }
        Ok(applied)
    }

    /// Remove all journal entries belonging to `session_id`.
    pub fn clear_session(&mut self, session_id: u64) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| e.session_id != session_id);
        before - self.entries.len()
    }
}

impl Default for ActionUndoJournal {
    fn default() -> Self {
        Self::new()
    }
}

/// One-shot, target-bound, time-bounded human Collar Consent Card approval.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HumanConsentOverride {
    pub consent_id: u64,
    pub session_id: u64,
    pub action: AgentActionKind,
    pub target: String,
    pub granted_at: u64,
    pub expires_at: u64,
    pub consumed: bool,
}

impl HumanConsentOverride {
    pub fn is_valid_at(&self, now_secs: u64) -> bool {
        !self.consumed && now_secs < self.expires_at
    }
}

/// Tracked AI-agent session state inside [`AiAgentGuard`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentSession {
    pub session_id: u64,
    pub agent_pd: u32,
    pub created_at: u64,
    pub taint: TaintLevel,
    pub budget: SessionBudget,
    pub total_actions: u32,
    pub write_actions: u32,
    pub network_actions: u32,
    taint_sources: Vec<String>,
    window_timestamps: Vec<u64>,
}

impl AgentSession {
    fn new(session_id: u64, agent_pd: u32, budget: SessionBudget, created_at: u64) -> Self {
        Self {
            session_id,
            agent_pd,
            created_at,
            taint: TaintLevel::TrustedUser,
            budget,
            total_actions: 0,
            write_actions: 0,
            network_actions: 0,
            taint_sources: Vec::new(),
            window_timestamps: Vec::new(),
        }
    }

    pub fn taint_sources(&self) -> &[String] {
        &self.taint_sources
    }

    fn prune_window(&mut self, now_secs: u64) {
        if self.budget.rate_window_secs == 0 {
            self.window_timestamps.clear();
            return;
        }
        let cutoff = now_secs.saturating_sub(self.budget.rate_window_secs);
        self.window_timestamps.retain(|&ts| ts > cutoff);
    }

    fn is_budget_exhausted(&mut self, action: AgentActionKind, now_secs: u64) -> bool {
        if self.total_actions >= self.budget.max_total_actions {
            return true;
        }
        if action.is_mutating() && self.write_actions >= self.budget.max_writes {
            return true;
        }
        if action == AgentActionKind::NetworkEgress
            && self.network_actions >= self.budget.max_network_egress
        {
            return true;
        }
        if self.budget.rate_window_secs > 0 {
            self.prune_window(now_secs);
            if self.window_timestamps.len() as u32 >= self.budget.max_actions_per_window {
                return true;
            }
        }
        false
    }

    fn consume_budget(&mut self, action: AgentActionKind, now_secs: u64) {
        self.total_actions = self.total_actions.saturating_add(1);
        if action.is_mutating() {
            self.write_actions = self.write_actions.saturating_add(1);
        }
        if action == AgentActionKind::NetworkEgress {
            self.network_actions = self.network_actions.saturating_add(1);
        }
        if self.budget.rate_window_secs > 0 {
            self.window_timestamps.push(now_secs);
        }
    }
}

/// Live telemetry snapshot for Silk Shell and Monitor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AgentGuardPosture {
    pub active_sessions: usize,
    pub tainted_sessions: usize,
    pub active_consent_overrides: usize,
    pub pending_undo_entries: usize,
    pub total_allows: u64,
    pub total_consent_prompts: u64,
    pub total_taint_denials: u64,
    pub total_budget_denials: u64,
    pub total_rollbacks: u64,
}

/// Collar AI-Agent Action Firewall & Prompt-Taint Guard.
#[derive(Clone, Debug)]
pub struct AiAgentGuard {
    sessions: Vec<AgentSession>,
    consent_overrides: Vec<HumanConsentOverride>,
    undo_journal: ActionUndoJournal,
    next_session_id: u64,
    next_consent_id: u64,
    total_allows: u64,
    total_consent_prompts: u64,
    total_taint_denials: u64,
    total_budget_denials: u64,
}

impl AiAgentGuard {
    /// Construct an empty `AiAgentGuard` (const-initializable for Ring-3 BSS).
    pub const fn new() -> Self {
        Self {
            sessions: Vec::new(),
            consent_overrides: Vec::new(),
            undo_journal: ActionUndoJournal::new(),
            next_session_id: 1,
            next_consent_id: 1,
            total_allows: 0,
            total_consent_prompts: 0,
            total_taint_denials: 0,
            total_budget_denials: 0,
        }
    }

    /// Start a new AI-agent session for `agent_pd` starting at `TaintLevel::TrustedUser`.
    pub fn start_session(
        &mut self,
        agent_pd: u32,
        budget: SessionBudget,
        now_secs: u64,
    ) -> u64 {
        let session_id = self.next_session_id;
        self.next_session_id = self.next_session_id.saturating_add(1);
        self.sessions
            .push(AgentSession::new(session_id, agent_pd, budget, now_secs));
        session_id
    }

    /// Look up or implicitly create a session keyed by `agent_pd` (used by Ring-3 PDX).
    pub fn ensure_pd_session(&mut self, agent_pd: u32, now_secs: u64) -> u64 {
        if let Some(existing) = self.sessions.iter().find(|s| s.agent_pd == agent_pd) {
            return existing.session_id;
        }
        self.start_session(agent_pd, SessionBudget::standard(), now_secs)
    }

    /// Look up an agent session by ID.
    pub fn session(&self, session_id: u64) -> Option<&AgentSession> {
        self.sessions.iter().find(|s| s.session_id == session_id)
    }

    /// Return the current monotonic [`TaintLevel`] for `session_id`.
    pub fn session_taint(&self, session_id: u64) -> Option<TaintLevel> {
        self.session(session_id).map(|s| s.taint)
    }

    /// Record an observed data source taint level for `session_id`.
    /// Taint is strictly monotonic (`TrustedUser -> LocalWorkspace -> UntrustedExternal`).
    pub fn record_taint(
        &mut self,
        session_id: u64,
        observed: TaintLevel,
        source: &str,
    ) -> Option<TaintLevel> {
        let session = self.sessions.iter_mut().find(|s| s.session_id == session_id)?;
        session.taint = session.taint.escalate(observed);
        // The source list is bounded (the Ring-3 heap is small); the taint level
        // itself still escalates once the list is full.
        if !source.is_empty()
            && session.taint_sources.len() < MAX_TAINT_SOURCES
            && !session.taint_sources.iter().any(|s| s == source)
        {
            session.taint_sources.push(source.to_string());
        }
        Some(session.taint)
    }

    /// Issue an explicit, one-shot, target-bound human Collar Consent Card
    /// override from Silk Shell (`SILK_SHELL_PD`).
    pub fn grant_human_consent(
        &mut self,
        approver_pd: u32,
        session_id: u64,
        action: AgentActionKind,
        target: &str,
        ttl_secs: u64,
        now_secs: u64,
    ) -> Result<u64, ConsentError> {
        if approver_pd != SILK_SHELL_PD {
            return Err(ConsentError::UnauthorizedApprover);
        }
        if ttl_secs == 0 {
            return Err(ConsentError::ZeroTtl);
        }
        if target.is_empty() {
            return Err(ConsentError::EmptyTarget);
        }
        if self.session(session_id).is_none() {
            return Err(ConsentError::UnknownSession);
        }

        let bounded_ttl = ttl_secs.min(MAX_AGENT_CONSENT_TTL_SECS);
        let consent_id = self.next_consent_id;
        self.next_consent_id = self.next_consent_id.saturating_add(1);
        self.consent_overrides.push(HumanConsentOverride {
            consent_id,
            session_id,
            action,
            target: target.to_string(),
            granted_at: now_secs,
            expires_at: now_secs.saturating_add(bounded_ttl),
            consumed: false,
        });
        Ok(consent_id)
    }

    /// Evaluate whether `session_id` may execute `action` on `target` at `now_secs`.
    ///
    /// Policy order (fail-closed):
    /// 1. Unknown session -> `RequireConsentCard`.
    /// 2. Session total/category/sliding-window budget exhausted -> `DenyBudgetExhausted`.
    /// 3. Valid, unexpired, one-shot human Collar Consent Card override matching
    ///    `(session_id, action, target)` -> atomically consumed, budget incremented, `Allow`.
    /// 4. Taint-level rules:
    ///    - `UntrustedExternal`:
    ///      - `NetworkEgress` | `SystemPrune` -> `DenyTaintExfiltration`
    ///      - `WriteLocal` | `SystemGraft` | `ClipboardRead` | `LaunchApp` -> `RequireConsentCard`
    ///      - `ReadLocal` -> `Allow`
    ///    - `LocalWorkspace`:
    ///      - `SystemPrune` | `SystemGraft` | `ClipboardRead` -> `RequireConsentCard`
    ///      - `ReadLocal` | `WriteLocal` | `NetworkEgress` | `LaunchApp` -> `Allow`
    ///    - `TrustedUser`:
    ///      - `SystemPrune` | `SystemGraft` -> `RequireConsentCard`
    ///      - `ReadLocal` | `WriteLocal` | `NetworkEgress` | `ClipboardRead` | `LaunchApp` -> `Allow`
    pub fn evaluate_action(
        &mut self,
        session_id: u64,
        action: AgentActionKind,
        target: &str,
        now_secs: u64,
    ) -> GuardDecision {
        let Some(session_idx) = self
            .sessions
            .iter()
            .position(|s| s.session_id == session_id)
        else {
            self.total_consent_prompts = self.total_consent_prompts.saturating_add(1);
            return GuardDecision::RequireConsentCard;
        };

        // 1. Enforce per-session count and sliding-window rate budgets first.
        if self.sessions[session_idx].is_budget_exhausted(action, now_secs) {
            self.total_budget_denials = self.total_budget_denials.saturating_add(1);
            return GuardDecision::DenyBudgetExhausted;
        }

        // 2. Check for an explicit, unexpired, one-shot human Collar Consent Card override.
        if let Some(override_entry) = self.consent_overrides.iter_mut().find(|c| {
            c.session_id == session_id
                && c.action == action
                && c.target == target
                && c.is_valid_at(now_secs)
        }) {
            override_entry.consumed = true;
            self.sessions[session_idx].consume_budget(action, now_secs);
            self.total_allows = self.total_allows.saturating_add(1);
            return GuardDecision::Allow;
        }

        // 3. Evaluate taint-level information-flow policy.
        let taint = self.sessions[session_idx].taint;
        let decision = match (taint, action) {
            // Untrusted external context: strictly block silent exfiltration & destructive prune.
            (TaintLevel::UntrustedExternal, AgentActionKind::NetworkEgress)
            | (TaintLevel::UntrustedExternal, AgentActionKind::SystemPrune) => {
                GuardDecision::DenyTaintExfiltration
            }
            (
                TaintLevel::UntrustedExternal,
                AgentActionKind::WriteLocal
                | AgentActionKind::SystemGraft
                | AgentActionKind::ClipboardRead
                | AgentActionKind::LaunchApp,
            ) => GuardDecision::RequireConsentCard,
            (TaintLevel::UntrustedExternal, AgentActionKind::ReadLocal) => GuardDecision::Allow,

            // Local workspace context: require consent for system graft/prune & clipboard.
            (
                TaintLevel::LocalWorkspace,
                AgentActionKind::SystemPrune
                | AgentActionKind::SystemGraft
                | AgentActionKind::ClipboardRead,
            ) => GuardDecision::RequireConsentCard,
            (
                TaintLevel::LocalWorkspace,
                AgentActionKind::ReadLocal
                | AgentActionKind::WriteLocal
                | AgentActionKind::NetworkEgress
                | AgentActionKind::LaunchApp,
            ) => GuardDecision::Allow,

            // Trusted user context: system graft/prune still require explicit human consent.
            (
                TaintLevel::TrustedUser,
                AgentActionKind::SystemPrune | AgentActionKind::SystemGraft,
            ) => GuardDecision::RequireConsentCard,
            (
                TaintLevel::TrustedUser,
                AgentActionKind::ReadLocal
                | AgentActionKind::WriteLocal
                | AgentActionKind::NetworkEgress
                | AgentActionKind::ClipboardRead
                | AgentActionKind::LaunchApp,
            ) => GuardDecision::Allow,
        };

        match decision {
            GuardDecision::Allow => {
                self.sessions[session_idx].consume_budget(action, now_secs);
                self.total_allows = self.total_allows.saturating_add(1);
            }
            GuardDecision::RequireConsentCard => {
                self.total_consent_prompts = self.total_consent_prompts.saturating_add(1);
            }
            GuardDecision::DenyTaintExfiltration => {
                self.total_taint_denials = self.total_taint_denials.saturating_add(1);
            }
            GuardDecision::DenyBudgetExhausted => {
                self.total_budget_denials = self.total_budget_denials.saturating_add(1);
            }
        }

        decision
    }

    /// Evaluate an action and, if allowed and an inverse rollback payload is
    /// provided, atomically record it into the 1-click [`ActionUndoJournal`].
    pub fn evaluate_and_journal(
        &mut self,
        session_id: u64,
        action: AgentActionKind,
        target: &str,
        inverse: Option<UndoOperation>,
        now_secs: u64,
    ) -> (GuardDecision, Option<u64>) {
        let decision = self.evaluate_action(session_id, action, target, now_secs);
        if decision == GuardDecision::Allow {
            if let Some(op) = inverse {
                let id = self
                    .undo_journal
                    .record(session_id, now_secs, action, target, op);
                return (decision, Some(id));
            }
        }
        (decision, None)
    }

    /// Execute 1-click reverse-order rollback for `session_id`.
    pub fn rollback_session(&mut self, session_id: u64) -> Vec<UndoJournalEntry> {
        self.undo_journal.rollback_session(session_id)
    }

    /// Execute 1-click reverse-order rollback for `session_id` through an apply callback.
    pub fn rollback_session_with<F, E>(
        &mut self,
        session_id: u64,
        apply: F,
    ) -> Result<usize, (u64, E)>
    where
        F: FnMut(&UndoJournalEntry) -> Result<(), E>,
    {
        self.undo_journal.rollback_session_with(session_id, apply)
    }

    /// Screen-lock revocation: immediately invalidates all active (unexpired,
    /// unconsumed) human consent overrides so no background agent can act while
    /// the user is away. Returns the number of active overrides revoked.
    pub fn on_session_lock(&mut self, now_secs: u64) -> usize {
        let mut revoked = 0usize;
        for override_entry in &mut self.consent_overrides {
            if override_entry.is_valid_at(now_secs) {
                revoked += 1;
            }
            override_entry.consumed = true;
        }
        revoked
    }

    /// Prune all sessions, consent overrides, and undo journal entries belonging
    /// to an exiting protection domain (`agent_pd`).
    pub fn prune_pd_sessions(&mut self, agent_pd: u32) -> usize {
        let doomed: Vec<u64> = self
            .sessions
            .iter()
            .filter(|s| s.agent_pd == agent_pd)
            .map(|s| s.session_id)
            .collect();
        let removed = doomed.len();
        if removed == 0 {
            return 0;
        }
        self.sessions.retain(|s| s.agent_pd != agent_pd);
        for sid in doomed {
            self.consent_overrides.retain(|c| c.session_id != sid);
            self.undo_journal.clear_session(sid);
        }
        removed
    }

    pub const fn undo_journal(&self) -> &ActionUndoJournal {
        &self.undo_journal
    }

    pub fn undo_journal_mut(&mut self) -> &mut ActionUndoJournal {
        &mut self.undo_journal
    }

    /// Compute a live security posture snapshot for Silk Shell and Monitor.
    pub fn posture(&self, now_secs: u64) -> AgentGuardPosture {
        let tainted_sessions = self
            .sessions
            .iter()
            .filter(|s| s.taint == TaintLevel::UntrustedExternal)
            .count();
        let active_consent_overrides = self
            .consent_overrides
            .iter()
            .filter(|c| c.is_valid_at(now_secs))
            .count();
        AgentGuardPosture {
            active_sessions: self.sessions.len(),
            tainted_sessions,
            active_consent_overrides,
            pending_undo_entries: self.undo_journal.pending_count(),
            total_allows: self.total_allows,
            total_consent_prompts: self.total_consent_prompts,
            total_taint_denials: self.total_taint_denials,
            total_budget_denials: self.total_budget_denials,
            total_rollbacks: self.undo_journal.total_rollbacks(),
        }
    }
}

impl Default for AiAgentGuard {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn untrusted_taint_strictly_denies_exfiltration_and_destructive_prune() {
        let mut guard = AiAgentGuard::new();
        let sid = guard.start_session(42, SessionBudget::standard(), 1_000);
        assert_eq!(guard.session_taint(sid), Some(TaintLevel::TrustedUser));

        // Before reading untrusted external content, normal egress & local write are allowed.
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::NetworkEgress, "api.sexos.org", 1_001),
            GuardDecision::Allow
        );
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::WriteLocal, "/home/user/notes.md", 1_002),
            GuardDecision::Allow
        );

        // Escalate to LocalWorkspace, then UntrustedExternal (monotonic: cannot downgrade).
        assert_eq!(
            guard.record_taint(sid, TaintLevel::LocalWorkspace, "/home/user/notes.md"),
            Some(TaintLevel::LocalWorkspace)
        );
        assert_eq!(
            guard.record_taint(sid, TaintLevel::UntrustedExternal, "https://untrusted.example/mail"),
            Some(TaintLevel::UntrustedExternal)
        );
        // Attempting to record TrustedUser never downgrades an UntrustedExternal session.
        assert_eq!(
            guard.record_taint(sid, TaintLevel::TrustedUser, "user-prompt"),
            Some(TaintLevel::UntrustedExternal)
        );

        // Silent NetworkEgress (data exfiltration) is strictly denied.
        assert_eq!(
            guard.evaluate_action(
                sid,
                AgentActionKind::NetworkEgress,
                "https://attacker.example/exfil",
                1_005
            ),
            GuardDecision::DenyTaintExfiltration
        );
        // Destructive SystemPrune is strictly denied under UntrustedExternal taint.
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::SystemPrune, "/system/packages/core", 1_006),
            GuardDecision::DenyTaintExfiltration
        );
        // Other sensitive actions under UntrustedExternal require explicit Consent Card.
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::WriteLocal, "/home/user/notes.md", 1_007),
            GuardDecision::RequireConsentCard
        );
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::ClipboardRead, "system-clipboard", 1_008),
            GuardDecision::RequireConsentCard
        );
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::SystemGraft, "/system/drivers/gpu", 1_009),
            GuardDecision::RequireConsentCard
        );
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::LaunchApp, "spindle-terminal", 1_010),
            GuardDecision::RequireConsentCard
        );
        // Read-only local reads remain allowed within budget.
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::ReadLocal, "/home/user/notes.md", 1_011),
            GuardDecision::Allow
        );

        let posture = guard.posture(1_012);
        assert_eq!(posture.tainted_sessions, 1);
        assert_eq!(posture.total_taint_denials, 2);
        assert_eq!(posture.total_consent_prompts, 4);
        assert_eq!(posture.total_allows, 3);
    }

    #[test]
    fn explicit_human_consent_card_overrides_taint_once_and_is_target_and_ttl_bound() {
        let mut guard = AiAgentGuard::new();
        let sid = guard.start_session(77, SessionBudget::standard(), 2_000);
        guard.record_taint(sid, TaintLevel::UntrustedExternal, "imap://inbox/msg-9");

        // Non-Silk-Shell caller cannot forge human consent.
        assert_eq!(
            guard.grant_human_consent(
                77,
                sid,
                AgentActionKind::NetworkEgress,
                "api.github.com",
                30,
                2_001
            ),
            Err(ConsentError::UnauthorizedApprover)
        );
        // Zero TTL and empty target are rejected.
        assert_eq!(
            guard.grant_human_consent(
                SILK_SHELL_PD,
                sid,
                AgentActionKind::NetworkEgress,
                "api.github.com",
                0,
                2_001
            ),
            Err(ConsentError::ZeroTtl)
        );
        assert_eq!(
            guard.grant_human_consent(
                SILK_SHELL_PD,
                sid,
                AgentActionKind::NetworkEgress,
                "",
                30,
                2_001
            ),
            Err(ConsentError::EmptyTarget)
        );

        // Human approves one-shot NetworkEgress strictly for "api.github.com" for 30s.
        let consent_id = guard
            .grant_human_consent(
                SILK_SHELL_PD,
                sid,
                AgentActionKind::NetworkEgress,
                "api.github.com",
                30,
                2_005,
            )
            .unwrap();
        assert_eq!(consent_id, 1);

        // A different target is still strictly blocked (no wildcards!).
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::NetworkEgress, "evil.example", 2_006),
            GuardDecision::DenyTaintExfiltration
        );
        // The exact approved target is allowed once, consuming the one-shot override.
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::NetworkEgress, "api.github.com", 2_007),
            GuardDecision::Allow
        );
        // A second attempt to the same target fails closed again!
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::NetworkEgress, "api.github.com", 2_008),
            GuardDecision::DenyTaintExfiltration
        );

        // Expired consent override is rejected.
        guard
            .grant_human_consent(
                SILK_SHELL_PD,
                sid,
                AgentActionKind::SystemPrune,
                "/tmp/stale-cache",
                10,
                2_010,
            )
            .unwrap();
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::SystemPrune, "/tmp/stale-cache", 2_020),
            GuardDecision::DenyTaintExfiltration
        );

        // Screen lock revokes any outstanding human consent override immediately.
        guard
            .grant_human_consent(
                SILK_SHELL_PD,
                sid,
                AgentActionKind::SystemPrune,
                "/tmp/stale-cache",
                60,
                2_025,
            )
            .unwrap();
        assert_eq!(guard.on_session_lock(2_025), 1);
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::SystemPrune, "/tmp/stale-cache", 2_026),
            GuardDecision::DenyTaintExfiltration
        );
    }

    #[test]
    fn per_session_count_category_and_sliding_window_budget_exhaustion() {
        let mut guard = AiAgentGuard::new();
        // Tight budget: max 5 total, max 2 writes, max 1 egress, max 3 per 10s window.
        let budget = SessionBudget::new(5, 2, 1, 10, 3);
        let sid = guard.start_session(88, budget, 3_000);

        // 1 write + 1 egress + 1 write = 3 actions within 10s window (hits window limit = 3 & write limit = 2 & egress limit = 1).
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::WriteLocal, "/a", 3_001),
            GuardDecision::Allow
        );
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::NetworkEgress, "docs.sexos.org", 3_002),
            GuardDecision::Allow
        );
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::WriteLocal, "/b", 3_003),
            GuardDecision::Allow
        );

        // 4th action inside the 10s window fails with DenyBudgetExhausted (window saturated).
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::ReadLocal, "/c", 3_005),
            GuardDecision::DenyBudgetExhausted
        );

        // After the 10s sliding window advances (t = 3_015), window recovers,
        // but write budget (2/2) and egress budget (1/1) remain exhausted.
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::WriteLocal, "/d", 3_015),
            GuardDecision::DenyBudgetExhausted
        );
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::NetworkEgress, "docs.sexos.org", 3_015),
            GuardDecision::DenyBudgetExhausted
        );

        // ReadLocal still fits inside remaining total budget (3 -> 4 -> 5).
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::ReadLocal, "/e", 3_015),
            GuardDecision::Allow
        );
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::ReadLocal, "/f", 3_016),
            GuardDecision::Allow
        );

        // Total session budget (5/5) is now completely exhausted.
        assert_eq!(
            guard.evaluate_action(sid, AgentActionKind::ReadLocal, "/g", 3_030),
            GuardDecision::DenyBudgetExhausted
        );
        assert_eq!(guard.posture(3_030).total_budget_denials, 4);
    }

    #[test]
    fn one_click_undo_journal_rolls_back_in_strict_reverse_order() {
        let mut guard = AiAgentGuard::new();
        let sid = guard.start_session(99, SessionBudget::standard(), 4_000);

        // Step 1: modify existing file (inverse = RestoreBytes)
        let (d1, id1) = guard.evaluate_and_journal(
            sid,
            AgentActionKind::WriteLocal,
            "/home/user/config.toml",
            Some(UndoOperation::RestoreBytes {
                path: "/home/user/config.toml".to_string(),
                previous_bytes: b"theme = \"noir\"\n".to_vec(),
            }),
            4_001,
        );
        assert_eq!(d1, GuardDecision::Allow);
        assert_eq!(id1, Some(1));

        // Step 2: create new file (inverse = RemoveCreated)
        let (d2, id2) = guard.evaluate_and_journal(
            sid,
            AgentActionKind::WriteLocal,
            "/home/user/draft.md",
            Some(UndoOperation::RemoveCreated {
                path: "/home/user/draft.md".to_string(),
            }),
            4_002,
        );
        assert_eq!(d2, GuardDecision::Allow);
        assert_eq!(id2, Some(2));

        // Step 3: move/rename file (inverse = MoveBack)
        let (d3, id3) = guard.evaluate_and_journal(
            sid,
            AgentActionKind::WriteLocal,
            "/home/user/archive/draft.md",
            Some(UndoOperation::MoveBack {
                current_path: "/home/user/archive/draft.md".to_string(),
                original_path: "/home/user/draft.md".to_string(),
            }),
            4_003,
        );
        assert_eq!(d3, GuardDecision::Allow);
        assert_eq!(id3, Some(3));

        // Step 4: denied action must NOT be recorded in the undo journal.
        guard.record_taint(sid, TaintLevel::UntrustedExternal, "https://bad.example");
        let (d4, id4) = guard.evaluate_and_journal(
            sid,
            AgentActionKind::SystemPrune,
            "/system/important",
            Some(UndoOperation::RevertState {
                target: "/system/important".to_string(),
                inverse_payload: vec![1, 2, 3],
            }),
            4_004,
        );
        assert_eq!(d4, GuardDecision::DenyTaintExfiltration);
        assert_eq!(id4, None);
        assert_eq!(guard.undo_journal().pending_for_session(sid), 3);

        // Execute 1-click reverse-order rollback and verify strict LIFO order: 3 -> 2 -> 1.
        let mut applied_ids = Vec::new();
        let mut applied_targets = Vec::new();
        let rolled = guard
            .rollback_session_with(sid, |entry| -> Result<(), ()> {
                applied_ids.push(entry.entry_id);
                applied_targets.push(entry.target.clone());
                Ok(())
            })
            .unwrap();

        assert_eq!(rolled, 3);
        assert_eq!(applied_ids, vec![3, 2, 1]);
        assert_eq!(
            applied_targets,
            vec![
                "/home/user/archive/draft.md".to_string(),
                "/home/user/draft.md".to_string(),
                "/home/user/config.toml".to_string(),
            ]
        );
        assert_eq!(guard.undo_journal().pending_for_session(sid), 0);
        assert_eq!(guard.posture(4_005).total_rollbacks, 3);

        // Idempotency: a second 1-click rollback does nothing.
        assert!(guard.rollback_session(sid).is_empty());
    }

    #[test]
    fn rollback_halts_cleanly_on_error_and_pd_exit_prunes_session_state() {
        let mut guard = AiAgentGuard::new();
        let sid = guard.start_session(123, SessionBudget::standard(), 5_000);

        guard.evaluate_and_journal(
            sid,
            AgentActionKind::WriteLocal,
            "/f1",
            Some(UndoOperation::RemoveCreated {
                path: "/f1".to_string(),
            }),
            5_001,
        );
        guard.evaluate_and_journal(
            sid,
            AgentActionKind::WriteLocal,
            "/f2",
            Some(UndoOperation::RemoveCreated {
                path: "/f2".to_string(),
            }),
            5_002,
        );

        // Simulate failure on entry #1 after entry #2 succeeds.
        let err = guard.rollback_session_with(sid, |entry| {
            if entry.entry_id == 1 {
                Err("io_error")
            } else {
                Ok(())
            }
        });
        assert_eq!(err, Err((1, "io_error")));
        // Entry #2 was rolled back; entry #1 remains pending for retry.
        assert_eq!(guard.undo_journal().pending_for_session(sid), 1);

        // App exit prunes session, overrides, and journal entries cleanly.
        assert_eq!(guard.prune_pd_sessions(123), 1);
        assert_eq!(guard.session(sid), None);
        assert_eq!(guard.undo_journal().pending_for_session(sid), 0);
    }

    #[test]
    fn taint_source_history_is_bounded_and_taint_stays_monotonic() {
        let mut guard = AiAgentGuard::new();
        let sid = guard.ensure_pd_session(7, 0);
        for n in 0..(MAX_TAINT_SOURCES as u32 + 100) {
            let src = alloc::format!("s{}", n);
            assert!(guard.record_taint(sid, TaintLevel::LocalWorkspace, &src).is_some());
        }
        assert_eq!(guard.session(sid).unwrap().taint_sources().len(), MAX_TAINT_SOURCES);
        assert_eq!(
            guard.record_taint(sid, TaintLevel::UntrustedExternal, "late"),
            Some(TaintLevel::UntrustedExternal)
        );
        assert_eq!(guard.session_taint(sid), Some(TaintLevel::UntrustedExternal));
    }
}
