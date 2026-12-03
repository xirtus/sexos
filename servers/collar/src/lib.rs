// SPDX-License-Identifier: GPL-3.0-only
//! Collar Ring-3 rights service library.
//!
//! Pure `#![no_std]` + `alloc` state machine and consent-card protocol for SexOS
//! authority management. No ambient privilege, no numeric superuser, and no
//! wildcards: every grant binds one exact `Right`, one exact target token, one
//! run id, and a hard expiry timestamp.
#![no_std]
extern crate alloc;

pub mod diary_codec;
pub mod protocol;
pub mod service;

pub use diary_codec::{
    decode_jsonl, decode_jsonl_batch, encode_jsonl, encode_jsonl_batch, format_human_line,
    DiaryCodecError,
};
pub use protocol::{
    decode_reply, encode_reply, ConsentCard, ConsentDecision, ConsentRequestId, ConsentStatus,
    DenyReason, ReplyStatus, OP_COLLAR_CHECK, OP_COLLAR_CONSENT_DECIDE, OP_COLLAR_CONSENT_POLL,
    OP_COLLAR_DIARY_COUNT, OP_COLLAR_RELOAD_RULES, OP_COLLAR_REQUEST, OP_COLLAR_REVOKE,
};
pub use service::{
    ActiveGrant, CollarService, DiarySink, DiaryWriteError, MemoryDiary, ReloadReceipt,
    CONSENT_PROMPT_TTL_SECS, MAX_ACTIVE_GRANTS, MAX_GRANT_TTL_SECS, MAX_PENDING_CONSENTS,
    SILK_SHELL_PD,
};
