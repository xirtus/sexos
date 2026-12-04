// SPDX-License-Identifier: GPL-3.0-only
//! Wire protocol and Silk Shell consent-card types for the Collar rights service.

use alloc::string::String;
use sex_collar::{Grant, Right};

/// PDX opcodes handled by the Collar Ring-3 service.
pub const OP_COLLAR_REQUEST: u64 = 0xC0;
pub const OP_COLLAR_CHECK: u64 = 0xC1;
pub const OP_COLLAR_REVOKE: u64 = 0xC2;
pub const OP_COLLAR_CONSENT_POLL: u64 = 0xC3;
pub const OP_COLLAR_CONSENT_DECIDE: u64 = 0xC4;
pub const OP_COLLAR_RELOAD_RULES: u64 = 0xC5;
pub const OP_COLLAR_DIARY_COUNT: u64 = 0xC6;
pub const OP_COLLAR_SESSION_LOCK: u64 = 0xC7;
pub const OP_COLLAR_SESSION_UNLOCK: u64 = 0xC8;

/// Monotonic identifier for a pending Silk Shell consent prompt (0 is reserved).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ConsentRequestId(pub u64);

/// Consent card presented to Silk Shell when no static rule decides a request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsentCard {
    pub id: ConsentRequestId,
    pub caller_pd: u32,
    pub actor: String,
    pub run: u64,
    pub right: Right,
    pub target: String,
    pub requested_at: u64,
    pub expires_at: u64,
    pub requested_ttl: u64,
}

impl ConsentCard {
    /// Human-readable one-line prompt text for Silk Shell's consent card.
    pub fn prompt_text(&self) -> String {
        alloc::format!(
            "{} (run {}) requests {} on {} for {}s",
            self.actor,
            self.run,
            self.right.label(),
            self.target,
            self.requested_ttl
        )
    }
}

/// Decision submitted by Silk Shell on behalf of the person at the console.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsentDecision {
    Approve { ttl_secs: u64 },
    Deny,
}

/// Why Collar refused a grant or consent action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DenyReason {
    RuleDenied = 1,
    UserDenied = 2,
    InvalidTarget = 3,
    InvalidRun = 4,
    InvalidRight = 5,
    Expired = 6,
    QueueFull = 7,
    UnauthorizedApprover = 8,
    NotFound = 9,
    ZeroTtl = 10,
    GrantsFull = 11,
    DiaryFailure = 12,
    RateLimited = 13,
    OutsideTimeWindow = 14,
    SessionLocked = 15,
}

impl DenyReason {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::RuleDenied),
            2 => Some(Self::UserDenied),
            3 => Some(Self::InvalidTarget),
            4 => Some(Self::InvalidRun),
            5 => Some(Self::InvalidRight),
            6 => Some(Self::Expired),
            7 => Some(Self::QueueFull),
            8 => Some(Self::UnauthorizedApprover),
            9 => Some(Self::NotFound),
            10 => Some(Self::ZeroTtl),
            11 => Some(Self::GrantsFull),
            12 => Some(Self::DiaryFailure),
            13 => Some(Self::RateLimited),
            14 => Some(Self::OutsideTimeWindow),
            15 => Some(Self::SessionLocked),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RuleDenied => "rule_denied",
            Self::UserDenied => "user_denied",
            Self::InvalidTarget => "invalid_target",
            Self::InvalidRun => "invalid_run",
            Self::InvalidRight => "invalid_right",
            Self::Expired => "expired",
            Self::QueueFull => "queue_full",
            Self::UnauthorizedApprover => "unauthorized_approver",
            Self::NotFound => "not_found",
            Self::ZeroTtl => "zero_ttl",
            Self::GrantsFull => "grants_full",
            Self::DiaryFailure => "diary_failure",
            Self::RateLimited => "rate_limited",
            Self::OutsideTimeWindow => "outside_time_window",
            Self::SessionLocked => "session_locked",
        }
    }
}

/// Result of requesting a Collar right or resolving a consent card.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConsentStatus {
    Pending(ConsentRequestId),
    Granted(Grant),
    Denied(DenyReason),
}

/// Compact 64-bit PDX reply status tag (low 8 bits = tag, upper 56 bits = value).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplyStatus {
    Granted { expires_at: u64 },
    Pending { request_id: u64 },
    Denied { reason: DenyReason },
    Ok { count: u64 },
}

const TAG_GRANTED: u64 = 1;
const TAG_PENDING: u64 = 2;
const TAG_DENIED: u64 = 3;
const TAG_OK: u64 = 4;
const PAYLOAD_MASK: u64 = (1u64 << 56) - 1;

pub const fn encode_reply(status: ReplyStatus) -> u64 {
    match status {
        ReplyStatus::Granted { expires_at } => ((expires_at & PAYLOAD_MASK) << 8) | TAG_GRANTED,
        ReplyStatus::Pending { request_id } => ((request_id & PAYLOAD_MASK) << 8) | TAG_PENDING,
        ReplyStatus::Denied { reason } => ((reason.as_u8() as u64) << 8) | TAG_DENIED,
        ReplyStatus::Ok { count } => ((count & PAYLOAD_MASK) << 8) | TAG_OK,
    }
}

pub const fn decode_reply(word: u64) -> Option<ReplyStatus> {
    let tag = word & 0xFF;
    let payload = word >> 8;
    match tag {
        TAG_GRANTED => Some(ReplyStatus::Granted {
            expires_at: payload,
        }),
        TAG_PENDING => Some(ReplyStatus::Pending {
            request_id: payload,
        }),
        TAG_DENIED => match DenyReason::from_u8((payload & 0xFF) as u8) {
            Some(reason) => Some(ReplyStatus::Denied { reason }),
            None => None,
        },
        TAG_OK => Some(ReplyStatus::Ok { count: payload }),
        _ => None,
    }
}
