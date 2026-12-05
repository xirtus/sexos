// SPDX-License-Identifier: GPL-3.0-only
//! Collar Ring-3 rights service library.
//!
//! Pure `#![no_std]` + `alloc` state machine and consent-card protocol for SexOS
//! authority management. No ambient privilege, no numeric superuser, and no
//! wildcards: every grant binds one exact `Right`, one exact target token, one
//! run id, and a hard expiry timestamp.
#![no_std]
extern crate alloc;

pub mod ai_agent_guard;
pub mod app_profiles;
pub mod audit_ring;
pub mod diary_codec;
pub mod live_enforcer;
pub mod protocol;
pub mod schedule;
pub mod service;

pub use ai_agent_guard::{
    ActionUndoJournal, AgentActionKind, AgentGuardPosture, AgentSession, AiAgentGuard,
    ConsentError, GuardDecision, HumanConsentOverride, SessionBudget, TaintLevel,
    UndoJournalEntry, UndoOperation, DEFAULT_AGENT_RATE_WINDOW_SECS,
    DEFAULT_MAX_ACTIONS_PER_WINDOW, DEFAULT_MAX_SESSION_ACTIONS, DEFAULT_MAX_SESSION_EGRESS,
    DEFAULT_MAX_SESSION_WRITES, MAX_AGENT_CONSENT_TTL_SECS, OP_COLLAR_AGENT_CHECK,
    OP_COLLAR_AGENT_CONSENT, OP_COLLAR_AGENT_ROLLBACK, OP_COLLAR_AGENT_TAINT,
};
pub use app_profiles::{
    normalize_domain, normalize_path, AccessDecision, AccessDenyReason, AppProfile, DeviceKind,
    DeviceLease, DevicePolicy, DomainPattern, FsAccess, FsOp, FsRule, LeaseError, NetRule,
    PathError, PortSpec, ProfileRegistry,
};
pub use audit_ring::{
    sha256, AuditAction, AuditDecision, AuditEntry, AuditIter, AuditRing, AuditVerifyError, Sha256,
    GENESIS_HASH,
};

pub use diary_codec::{
    decode_jsonl, decode_jsonl_batch, encode_jsonl, encode_jsonl_batch, format_human_line,
    DiaryCodecError,
};
pub use live_enforcer::{
    CollarEnforcer, SecurityPostureSummary, AUDIT_RING_CAPACITY, LOCK_REVOKED_DEVICES,
};
pub use protocol::{
    decode_reply, encode_reply, ConsentCard, ConsentDecision, ConsentRequestId, ConsentStatus,
    DenyReason, ReplyStatus, OP_COLLAR_CHECK, OP_COLLAR_CONSENT_DECIDE, OP_COLLAR_CONSENT_POLL,
    OP_COLLAR_DIARY_COUNT, OP_COLLAR_RELOAD_RULES, OP_COLLAR_REQUEST, OP_COLLAR_REVOKE,
    OP_COLLAR_SESSION_LOCK, OP_COLLAR_SESSION_UNLOCK,
};
pub use schedule::{
    GrantGuard, GuardDenial, TimeWindow, DEFAULT_MAX_GRANTS_PER_WINDOW, DEFAULT_RATE_WINDOW_SECS,
    MAX_TRACKED_PDS, MINUTES_PER_DAY, SECS_PER_DAY,
};
pub use service::{
    ActiveGrant, CollarService, DiarySink, DiaryWriteError, MemoryDiary, ReloadReceipt,
    CONSENT_PROMPT_TTL_SECS, MAX_ACTIVE_GRANTS, MAX_GRANT_TTL_SECS, MAX_PENDING_CONSENTS,
    SILK_SHELL_PD,
};
