// SPDX-License-Identifier: GPL-3.0-only
//! Last accepted sweep status for each authorized Spindle in this GPU epoch.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use sex_gpu_nv::{copy_probe::Stage, Error};
use sex_pdx::{app_catalog::SPINDLE_TARGETS, nvidia_gpu::{
    SweepDetail, SweepOutcome, SweepPhase, SweepQuery, SweepReason, SweepStatus,
}, PdxMessage};

static STATUS: [AtomicU64; SPINDLE_TARGETS.len()] = [const { AtomicU64::new(0) }; SPINDLE_TARGETS.len()];
// Only the GPU service task changes these. Atomic slots keep the entire reply
// in one word and need no lock or heap while that task is already in a wait.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static LAST_POLL: AtomicU64 = AtomicU64::new(0);

pub(super) fn reply(message: PdxMessage) -> bool {
    let Some(query) = SweepQuery::from_message(message) else { return false };
    let index = SPINDLE_TARGETS.iter().position(|&pd| pd == message.caller_pd).unwrap();
    let word = STATUS[index].load(Relaxed);
    let value = if SweepStatus::decode(word).is_some_and(|status| query.matches(status)) { word } else { 0 };
    let _ = sex_pdx::pdx_reply(message.caller_pd, SweepQuery::reply(value));
    true
}

pub(super) fn accepted(index: usize, sequence: u64) {
    let status = SweepStatus {
        sequence, phase: SweepPhase::Accepted, outcome: SweepOutcome::Running,
        reason: SweepReason::None, detail: SweepDetail::None, completed_passes: 0,
    };
    STATUS[index].store(status.encode().unwrap(), Relaxed);
    ACTIVE.store(index + 1, Relaxed);
}

fn update(change: impl FnOnce(&mut SweepStatus)) {
    let Some(index) = ACTIVE.load(Relaxed).checked_sub(1) else { return };
    let slot = &STATUS[index];
    let mut status = SweepStatus::decode(slot.load(Relaxed)).unwrap();
    change(&mut status);
    slot.store(status.encode().unwrap(), Relaxed);
}

pub(super) fn phase(phase: SweepPhase) {
    update(|status| { status.phase = phase; status.detail = SweepDetail::None; });
}

pub(super) fn route_step(detail: SweepDetail) {
    update(|status| { status.phase = SweepPhase::Route; status.detail = detail; });
}

pub(super) fn pass_completed() {
    update(|status| status.completed_passes += 1);
}

pub(super) fn prepare_failure(stage: Stage) {
    update(|status| {
        status.detail = match stage {
            Stage::Layout => SweepDetail::Layout,
            Stage::Tables => SweepDetail::Tables,
            Stage::ChannelMemory => SweepDetail::ChannelMemory,
            Stage::AddressSpace => SweepDetail::AddressSpace,
            Stage::Tlb => SweepDetail::Tlb,
            Stage::Channel => SweepDetail::Channel,
            Stage::CopyEngine => SweepDetail::CopyEngine,
            Stage::Ring => SweepDetail::Ring,
        };
    });
}

pub(super) fn finish(outcome: SweepOutcome, reason: SweepReason) {
    update(|status| {
        status.outcome = outcome;
        status.reason = reason;
        if outcome == SweepOutcome::Complete { status.phase = SweepPhase::Complete; }
    });
    ACTIVE.store(0, Relaxed);
}

pub(super) fn stop(error: Error) {
    let reason = match error {
        Error::Rm { .. } => SweepReason::Rm,
        Error::Rpc { .. } => SweepReason::Rpc,
        Error::Timeout { .. } => SweepReason::Timeout,
        Error::BufferTooSmall { .. } | Error::QueueFull => SweepReason::Resource,
        Error::UnsupportedChip(_) | Error::Gsp("missing NVIDIA BOOT PCI lease") => SweepReason::Device,
        Error::Gsp("VT-d fault record pending during GPU diagnostic") => SweepReason::VtdPending,
        Error::Gsp("VT-d counters changed during GPU diagnostic" |
                   "VT-d did not reach a quiet preflight window") => SweepReason::VtdUnstable,
        Error::Gsp(s) if s.contains("VT-d") => SweepReason::Vtd,
        Error::Gsp(s) if s.contains("backlog") || s.contains("GSP reported a fault") => SweepReason::GpuEvent,
        Error::Gsp(s) if s.contains("timer failed") => SweepReason::Timer,
        Error::Gsp(s) if s.contains("timed out") => SweepReason::Timeout,
        Error::Gsp("coherent copy data mismatch") => SweepReason::DataMismatch,
        Error::Gsp("coherent copy changed guard bytes") => SweepReason::GuardChanged,
        _ => SweepReason::Protocol,
    };
    finish(SweepOutcome::Stopped, reason);
}

/// Synchronous RM calls spend many microseconds in tiny delay slices. Give
/// queued status queries a turn at most once per 10 ms during these waits.
pub(super) fn poll_waiting() {
    if ACTIVE.load(Relaxed) == 0 { return; }
    let now = super::rdtsc();
    if now.wrapping_sub(LAST_POLL.load(Relaxed)) < super::TSC_PER_US.load(Relaxed) * 10_000 {
        return;
    }
    LAST_POLL.store(now, Relaxed);
    for _ in 0..4 {
        let Some(message) = sex_pdx::pdx_try_listen_raw(0) else { break };
        super::reply_or_reject(message);
    }
}
