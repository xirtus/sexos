// SPDX-License-Identifier: GPL-3.0-only
//! Ring-3 Collar rights service entrypoint.
//!
//! Listens on PDX for grant requests, checks, revocations, Silk Shell consent
//! card polls/decisions, and task exit cleanup notices.
#![no_std]
#![no_main]
extern crate alloc;

use collar::{
    encode_reply, AgentActionKind, AiAgentGuard, CollarEnforcer, CollarService, ConsentDecision,
    ConsentRequestId, ConsentStatus, DenyReason, GuardDecision, MemoryDiary, ReplyStatus,
    TaintLevel, OP_COLLAR_AGENT_CHECK, OP_COLLAR_AGENT_CONSENT, OP_COLLAR_AGENT_ROLLBACK,
    OP_COLLAR_AGENT_TAINT, OP_COLLAR_CHECK, OP_COLLAR_CONSENT_DECIDE, OP_COLLAR_CONSENT_POLL,
    OP_COLLAR_DIARY_COUNT, OP_COLLAR_RELOAD_RULES, OP_COLLAR_REQUEST, OP_COLLAR_REVOKE,
    OP_COLLAR_SESSION_LOCK, OP_COLLAR_SESSION_UNLOCK, SILK_SHELL_PD,
};
use sex_collar::Right;
use sex_pdx::{pdx_listen_raw, pdx_reply, serial_record, sys_yield};

const HEAP_BYTES: usize = 64 * 1024;
#[repr(align(4096))]
struct HeapBytes(#[allow(dead_code)] [u8; HEAP_BYTES]);
static mut HEAP: HeapBytes = HeapBytes([0; HEAP_BYTES]);
static mut ENFORCER: CollarEnforcer = CollarEnforcer::new();
static mut AGENT_GUARD: AiAgentGuard = AiAgentGuard::new();

#[global_allocator]
static ALLOCATOR: linked_list_allocator::LockedHeap = linked_list_allocator::LockedHeap::empty();

/// Convert a compact 8-byte ASCII target token packed into a u64 into a `&str`.
fn unpack_target<'a>(word: u64, buf: &'a mut [u8; 8]) -> &'a str {
    let bytes = word.to_le_bytes();
    let len = bytes.iter().position(|&b| b == 0).unwrap_or(8);
    buf[..len].copy_from_slice(&bytes[..len]);
    core::str::from_utf8(&buf[..len]).unwrap_or("")
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    unsafe {
        ALLOCATOR
            .lock()
            .init(core::ptr::addr_of_mut!(HEAP) as *mut u8, HEAP_BYTES);
    }
    serial_record!("[collar.init.start]");
    let mut service = CollarService::new(MemoryDiary::with_limit(512));
    // Single-threaded Ring-3 server: take exclusive handles to the static
    // enforcer and AI-agent firewall so they live in BSS rather than on the stack.
    let enforcer = unsafe { &mut *core::ptr::addr_of_mut!(ENFORCER) };
    let agent_guard = unsafe { &mut *core::ptr::addr_of_mut!(AGENT_GUARD) };
    let posture = enforcer.posture_summary(0);
    let agent_posture = agent_guard.posture(0);
    serial_record!(
        "[collar.ready] rules=0 audit_chain_ok={} ai_guard_sessions={}",
        posture.audit_chain_intact,
        agent_posture.active_sessions
    );

    loop {
        let msg = pdx_listen_raw(0);
        let now = sex_pdx::get_ticks() / 1000;

        if msg.type_id == sex_pdx::app_lifecycle::OP_APP_EXIT {
            let args = [msg.arg0, msg.arg1, msg.arg2];
            if let Ok(notice) =
                sex_pdx::app_lifecycle::ExitNotice::decode(msg.type_id, msg.caller_pd as u64, args)
            {
                let revoked = service.revoke_pd(notice.target_pd, now);
                let _ = enforcer.prune_profile(notice.target_pd, now);
                let pruned_sessions = agent_guard.prune_pd_sessions(notice.target_pd);
                serial_record!(
                    "[collar.app.cleanup] target={} revoked={} ai_sessions_pruned={}",
                    notice.target_pd,
                    revoked,
                    pruned_sessions
                );
            }
            continue;
        }

        let reply = match msg.type_id {
            // arg0: (right_code: u8) | (ttl_secs << 8)
            // arg1: run_id (u64)
            // arg2: compact ASCII target token (up to 8 bytes)
            OP_COLLAR_REQUEST => {
                let right_code = (msg.arg0 & 0xFF) as u8;
                let ttl_secs = msg.arg0 >> 8;
                let run = msg.arg1;
                let mut buf = [0u8; 8];
                let target = unpack_target(msg.arg2, &mut buf);
                match Right::from_u8(right_code) {
                    None => encode_reply(ReplyStatus::Denied {
                        reason: DenyReason::InvalidRight,
                    }),
                    Some(right) => {
                        let actor = alloc::format!("pd:{}", msg.caller_pd);
                        match service.request_grant(
                            msg.caller_pd,
                            &actor,
                            right,
                            target,
                            run,
                            ttl_secs,
                            now,
                        ) {
                            ConsentStatus::Granted(g) => {
                                serial_record!(
                                    "[collar.grant] pd={} right={} run={} until={}",
                                    msg.caller_pd,
                                    right.as_str(),
                                    run,
                                    g.expires_at
                                );
                                encode_reply(ReplyStatus::Granted {
                                    expires_at: g.expires_at,
                                })
                            }
                            ConsentStatus::Pending(id) => {
                                serial_record!(
                                    "[collar.consent.pending] id={} pd={} right={} run={}",
                                    id.0,
                                    msg.caller_pd,
                                    right.as_str(),
                                    run
                                );
                                encode_reply(ReplyStatus::Pending { request_id: id.0 })
                            }
                            ConsentStatus::Denied(reason) => {
                                serial_record!(
                                    "[collar.deny] pd={} right={} run={} reason={}",
                                    msg.caller_pd,
                                    right.as_str(),
                                    run,
                                    reason.as_str()
                                );
                                encode_reply(ReplyStatus::Denied { reason })
                            }
                        }
                    }
                }
            }
            // arg0: right_code (u8), arg1: run_id, arg2: packed target
            OP_COLLAR_CHECK => {
                let right_code = (msg.arg0 & 0xFF) as u8;
                let run = msg.arg1;
                let mut buf = [0u8; 8];
                let target = unpack_target(msg.arg2, &mut buf);
                match Right::from_u8(right_code) {
                    Some(right) if service.check_grant(msg.caller_pd, right, target, run, now) => {
                        encode_reply(ReplyStatus::Ok { count: 1 })
                    }
                    Some(_) => encode_reply(ReplyStatus::Denied {
                        reason: DenyReason::RuleDenied,
                    }),
                    None => encode_reply(ReplyStatus::Denied {
                        reason: DenyReason::InvalidRight,
                    }),
                }
            }
            // arg0: run_id (if != 0, revoke (caller_pd, run))
            // arg1: grant_id (when arg0 == 0 && arg1 != 0, revoke single grant_id)
            // arg2: requester_pd (when caller_pd == SILK_SHELL_PD && arg0 == 0 && arg1 == 0 && arg2 != 0)
            // all 0: revoke all for caller_pd
            OP_COLLAR_REVOKE => {
                let removed = if msg.arg0 != 0 {
                    service.revoke_run(msg.caller_pd, msg.arg0, now)
                } else if msg.arg1 != 0 {
                    // Only the grant's holder, or Silk Shell, may revoke a single grant.
                    let owner = service.grant_owner(msg.arg1);
                    if owner == Some(msg.caller_pd) || (owner.is_some() && msg.caller_pd == SILK_SHELL_PD) {
                        service.revoke_grant(msg.arg1, now) as usize
                    } else {
                        0
                    }
                } else if msg.caller_pd == SILK_SHELL_PD && msg.arg2 != 0 {
                    service.revoke_requester_pd(msg.arg2 as u32, now)
                } else {
                    service.revoke_requester_pd(msg.caller_pd, now)
                };
                encode_reply(ReplyStatus::Ok {
                    count: removed as u64,
                })
            }
            // Silk Shell queries current `/system/collar/rules` generation or triggers empty check.
            OP_COLLAR_RELOAD_RULES => {
                if msg.caller_pd != SILK_SHELL_PD {
                    encode_reply(ReplyStatus::Denied {
                        reason: DenyReason::UnauthorizedApprover,
                    })
                } else {
                    encode_reply(ReplyStatus::Ok {
                        count: service.rules_generation(),
                    })
                }
            }
            // Silk Shell polls pending consent count (returns count in ReplyStatus::Ok).
            OP_COLLAR_CONSENT_POLL => match service.poll_pending_consents(msg.caller_pd, now) {
                Ok(cards) => encode_reply(ReplyStatus::Ok {
                    count: cards.len() as u64,
                }),
                Err(reason) => encode_reply(ReplyStatus::Denied { reason }),
            },
            // arg0: consent_request_id, arg1: 0 = deny, >0 = approve with ttl_secs
            OP_COLLAR_CONSENT_DECIDE => {
                let id = ConsentRequestId(msg.arg0);
                let decision = if msg.arg1 == 0 {
                    ConsentDecision::Deny
                } else {
                    ConsentDecision::Approve { ttl_secs: msg.arg1 }
                };
                match service.decide_consent(msg.caller_pd, "silk-shell", id, decision, now) {
                    Ok(ConsentStatus::Granted(g)) => encode_reply(ReplyStatus::Granted {
                        expires_at: g.expires_at,
                    }),
                    Ok(ConsentStatus::Denied(reason)) => {
                        encode_reply(ReplyStatus::Denied { reason })
                    }
                    Ok(ConsentStatus::Pending(pid)) => {
                        encode_reply(ReplyStatus::Pending { request_id: pid.0 })
                    }
                    Err(reason) => encode_reply(ReplyStatus::Denied { reason }),
                }
            }
            OP_COLLAR_DIARY_COUNT => encode_reply(ReplyStatus::Ok {
                count: service.diary_count(),
            }),
            OP_COLLAR_SESSION_LOCK => {
                if msg.caller_pd != SILK_SHELL_PD {
                    encode_reply(ReplyStatus::Denied {
                        reason: DenyReason::UnauthorizedApprover,
                    })
                } else {
                    let revoked = service.on_session_lock(now);
                    let leases_revoked = enforcer.revoke_on_lock(now);
                    let ai_overrides_revoked = agent_guard.on_session_lock(now);
                    serial_record!(
                        "[collar.session.lock] revoked={} leases_revoked={} ai_overrides_revoked={}",
                        revoked,
                        leases_revoked,
                        ai_overrides_revoked
                    );
                    encode_reply(ReplyStatus::Ok {
                        count: (revoked + leases_revoked + ai_overrides_revoked) as u64,
                    })
                }
            }
            OP_COLLAR_SESSION_UNLOCK => {
                if msg.caller_pd != SILK_SHELL_PD {
                    encode_reply(ReplyStatus::Denied {
                        reason: DenyReason::UnauthorizedApprover,
                    })
                } else {
                    service.on_session_unlock(now);
                    enforcer.on_unlock();
                    serial_record!("[collar.session.unlock]");
                    encode_reply(ReplyStatus::Ok { count: 1 })
                }
            }
            // arg0: taint_level (u8), arg1: session_id (0 => ensure caller_pd session), arg2: packed source
            OP_COLLAR_AGENT_TAINT => {
                let mut buf = [0u8; 8];
                let source = unpack_target(msg.arg2, &mut buf);
                match TaintLevel::from_u8((msg.arg0 & 0xFF) as u8) {
                    None => encode_reply(ReplyStatus::Denied {
                        reason: DenyReason::InvalidTarget,
                    }),
                    Some(level) => {
                        // A caller may name only a session it owns.
                        let sid = if msg.arg1 != 0 {
                            match agent_guard.session(msg.arg1) {
                                Some(s) if s.agent_pd == msg.caller_pd => msg.arg1,
                                _ => {
                                    let _ = pdx_reply(
                                        msg.caller_pd,
                                        encode_reply(ReplyStatus::Denied {
                                            reason: DenyReason::NotFound,
                                        }),
                                    );
                                    continue;
                                }
                            }
                        } else {
                            agent_guard.ensure_pd_session(msg.caller_pd, now)
                        };
                        match agent_guard.record_taint(sid, level, source) {
                            Some(new_taint) => encode_reply(ReplyStatus::Ok {
                                count: new_taint.as_u8() as u64,
                            }),
                            None => encode_reply(ReplyStatus::Denied {
                                reason: DenyReason::NotFound,
                            }),
                        }
                    }
                }
            }
            // arg0: action_kind (u8), arg1: session_id (0 => ensure caller_pd session), arg2: packed target
            OP_COLLAR_AGENT_CHECK => {
                let mut buf = [0u8; 8];
                let target = unpack_target(msg.arg2, &mut buf);
                match AgentActionKind::from_u8((msg.arg0 & 0xFF) as u8) {
                    None => encode_reply(ReplyStatus::Denied {
                        reason: DenyReason::InvalidRight,
                    }),
                    Some(action) => {
                        // A caller may name only a session it owns.
                        let sid = if msg.arg1 != 0 {
                            match agent_guard.session(msg.arg1) {
                                Some(s) if s.agent_pd == msg.caller_pd => msg.arg1,
                                _ => {
                                    let _ = pdx_reply(
                                        msg.caller_pd,
                                        encode_reply(ReplyStatus::Denied {
                                            reason: DenyReason::NotFound,
                                        }),
                                    );
                                    continue;
                                }
                            }
                        } else {
                            agent_guard.ensure_pd_session(msg.caller_pd, now)
                        };
                        match agent_guard.evaluate_action(sid, action, target, now) {
                            GuardDecision::Allow => encode_reply(ReplyStatus::Ok { count: 1 }),
                            GuardDecision::RequireConsentCard => {
                                encode_reply(ReplyStatus::Pending { request_id: sid })
                            }
                            GuardDecision::DenyTaintExfiltration => {
                                encode_reply(ReplyStatus::Denied {
                                    reason: DenyReason::RuleDenied,
                                })
                            }
                            GuardDecision::DenyBudgetExhausted => {
                                encode_reply(ReplyStatus::Denied {
                                    reason: DenyReason::RateLimited,
                                })
                            }
                        }
                    }
                }
            }
            // Silk Shell grants explicit one-shot human consent override:
            // arg0: (action_kind: u8) | (ttl_secs << 8), arg1: session_id, arg2: packed target
            OP_COLLAR_AGENT_CONSENT => {
                let action_code = (msg.arg0 & 0xFF) as u8;
                let ttl_secs = msg.arg0 >> 8;
                let mut buf = [0u8; 8];
                let target = unpack_target(msg.arg2, &mut buf);
                match AgentActionKind::from_u8(action_code) {
                    None => encode_reply(ReplyStatus::Denied {
                        reason: DenyReason::InvalidRight,
                    }),
                    Some(action) => match agent_guard.grant_human_consent(
                        msg.caller_pd,
                        msg.arg1,
                        action,
                        target,
                        ttl_secs,
                        now,
                    ) {
                        Ok(id) => encode_reply(ReplyStatus::Granted { expires_at: id }),
                        Err(collar::ConsentError::UnauthorizedApprover) => {
                            encode_reply(ReplyStatus::Denied {
                                reason: DenyReason::UnauthorizedApprover,
                            })
                        }
                        Err(collar::ConsentError::ZeroTtl) => encode_reply(ReplyStatus::Denied {
                            reason: DenyReason::ZeroTtl,
                        }),
                        Err(collar::ConsentError::EmptyTarget) => {
                            encode_reply(ReplyStatus::Denied {
                                reason: DenyReason::InvalidTarget,
                            })
                        }
                        Err(collar::ConsentError::UnknownSession) => {
                            encode_reply(ReplyStatus::Denied {
                                reason: DenyReason::NotFound,
                            })
                        }
                    },
                }
            }
            // Silk Shell or owning session triggers 1-click reverse-order undo rollback.
            // arg0: session_id
            OP_COLLAR_AGENT_ROLLBACK => {
                if msg.caller_pd != SILK_SHELL_PD {
                    encode_reply(ReplyStatus::Denied {
                        reason: DenyReason::UnauthorizedApprover,
                    })
                } else {
                    let rolled = agent_guard.rollback_session(msg.arg0);
                    encode_reply(ReplyStatus::Ok {
                        count: rolled.len() as u64,
                    })
                }
            }
            _ => continue,
        };

        let _ = pdx_reply(msg.caller_pd, reply);
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    serial_record!("[collar.fatal] {}", info);
    loop {
        sys_yield();
    }
}
