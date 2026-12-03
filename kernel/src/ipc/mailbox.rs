// SPDX-License-Identifier: GPL-3.0-only
//! Calls, answers and kernel events between domains, over each domain's inbox
//! (`ipc_v2::inbox`). The inbox decides what is queued and what is owed; this file
//! checks who may send, stamps the sender, and wakes the receiver.
use crate::capability::{CapabilityData, ProtectionDomain};
use core::sync::atomic::Ordering;

/// A call through the Domain capability in the caller's slot `cap_id`: one event in
/// the callee's inbox, which from then on owes this caller one answer, and a wake.
/// Nothing is queued or owed when it is refused. Returns the callee's domain.
pub fn call(cap_id: u32, opcode: u64, arg0: u64, arg1: u64, arg2: u64) -> Result<u32, u64> {
    let caller = crate::core_local::CoreLocal::get().current_pd_ref();
    let Some(CapabilityData::Domain(id)) = (unsafe { (*caller.cap_table).find(cap_id) }).map(|cap| cap.data)
        else { return Err(sex_pdx::ERR_CAP_INVALID) };
    if !crate::app_resources::accepts_ipc(id) { return Err(sex_pdx::ERR_SERVICE_NOT_READY); }
    let callee = crate::ipc::DOMAIN_REGISTRY.get(id).ok_or(sex_pdx::ERR_CAP_INVALID)?;
    let task = crate::ipc::sender::current_task(caller.id).ok_or(sex_pdx::ERR_CAP_INVALID)?;
    // A service that is down (being reset and restarted) takes no calls; the caller
    // tries again once it runs. Asked under the inbox lock (`service_restart`).
    let event = [opcode, caller.id as u64, arg0, arg1, arg2, task as u64];
    if !callee.inbox.post(event, caller.id, || !crate::service_restart::down(id)) { return Err(sex_pdx::ERR_SERVICE_NOT_READY); }
    // The wake follows the event: a receiver that parks now finds it.
    crate::scheduler::unpark_for_call(callee.main_task.load(Ordering::Acquire));
    Ok(id)
}

static REPLY_DENIED_RECORDS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Answers one call the current domain took from `target`. A domain id is not a
/// return capability: only an accepted call from `target` lets this domain answer,
/// once. The answer carries this domain and task, never values the sender chose.
pub fn reply(target: u32, value: u64) -> bool {
    if !crate::app_resources::accepts_ipc(target) { return false; }
    let Some(pd) = crate::ipc::DOMAIN_REGISTRY.get(target) else { return false };
    let me = crate::core_local::CoreLocal::get().current_pd_ref();
    let Some(task) = crate::ipc::sender::current_task(me.id) else { return false };
    if !me.inbox.settle(target) {
        if REPLY_DENIED_RECORDS.fetch_add(1, Ordering::Relaxed) < 16 {
            crate::serial_println!("[pdx.reply.denied] sender={} target={} reason=no_obligation", me.id, target);
        }
        return false;
    }
    // No room: the answer is still owed, and the sender may try again.
    if !pd.inbox.answer([1, me.id as u64, value, 0, 0, task as u64]) { me.inbox.refund(target); return false; }
    me.inbox.sent(target);
    crate::scheduler::clear_donated_deadline();
    // An answer: the caller runs next on its own core, here or on another (K3a),
    // and a caller that keeps calling a partner elsewhere moves (K3c).
    let main = pd.main_task.load(Ordering::Acquire);
    if !main.is_null() { crate::scheduler::wake_answer(main); }
    true
}

/// The kernel's own event for `pd` (sender domain 0, owed no answer), and a wake.
/// False: its inbox is full, and the caller sends it again later or does without.
pub fn notify(pd: &ProtectionDomain, kind: u64, args: [u64; 3]) -> bool {
    let sent = pd.inbox.post([kind, 0, args[0], args[1], args[2], 0], 0, || true);
    if sent { crate::scheduler::unpark_thread(pd.main_task.load(Ordering::Acquire)); }
    sent
}
