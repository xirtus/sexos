// SPDX-License-Identifier: GPL-3.0-only
//! Unit tests of `kernel/src/fault_transaction.rs`, included there under `cfg(test)`.
use super::*;

#[test]
fn token_exhaustion_is_terminal_and_never_wraps() {
    let issuer = TokenIssuer { last: AtomicU64::new(u64::MAX - 1) };
    assert_eq!(issuer.issue(), Ok(u64::MAX));
    assert_eq!(issuer.issue(), Err(EXHAUSTED));
    assert_eq!(issuer.issue(), Err(EXHAUSTED));
}

#[test]
fn prepare_lock_contention_is_retry_not_active_request_collision() {
    let slot=FaultSlot::new();
    let record=FaultRecord{token:1,target_pd:15,pager_pd:14,task_id:0x8015,fault_addr:0x4000,page_addr:0x4000,error_code:6,saved_rip:0x1000,saved_frame:0x2000};
    slot.locked.store(true,Ordering::Relaxed);
    assert_eq!(slot.prepare(record),Err(RETRY));
    slot.locked.store(false,Ordering::Release);
    slot.prepare(record).unwrap();
    assert_eq!(slot.prepare(record),Err(DENIED));
}
