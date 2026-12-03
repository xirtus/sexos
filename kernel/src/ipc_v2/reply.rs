//! One-shot reply capabilities and the incarnation generations that cancel them.
//!
//! A call hands the server a reply capability naming the caller and the caller's
//! generation at call time. It lives in the server thread's [`ReplySlot`] (one per
//! thread, no table, no lock) and is consumed by the reply. When a task dies its
//! generation moves on, so every reply capability still naming it stops working:
//! the server's reply is refused instead of reaching whatever runs in that slot
//! next. Servers with deferred work check [`ReplySlot::is_live`] before doing it,
//! which reads the generation word and makes no syscall.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use super::TaskId;
use super::endpoint::{CallKind, Sender};

pub trait Incarnations { fn is_current(&self, task: TaskId, generation: u32) -> bool; }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyCap { pub caller: TaskId, pub generation: u32 }

impl ReplyCap {
    pub fn for_sender(sender: &Sender) -> Option<Self> {
        match sender.kind {
            CallKind::Call => Some(Self { caller: sender.task, generation: sender.generation }),
            CallKind::Send => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyError { Empty, Occupied, CallerGone }

pub struct ReplySlot { caller: AtomicU64, generation: AtomicU32 }
impl Default for ReplySlot { fn default() -> Self { Self::new() } }

impl ReplySlot {
    pub const fn new() -> Self { Self { caller: AtomicU64::new(0), generation: AtomicU32::new(0) } }

    pub fn install(&self, cap: ReplyCap) -> Result<(), ReplyError> {
        debug_assert!(cap.caller != 0);
        if self.caller.load(Ordering::Acquire) != 0 { return Err(ReplyError::Occupied); }
        self.generation.store(cap.generation, Ordering::Relaxed);
        self.caller.store(cap.caller, Ordering::Release);
        Ok(())
    }

    pub fn take(&self, generations: &impl Incarnations) -> Result<ReplyCap, ReplyError> {
        let cap = self.peek().ok_or(ReplyError::Empty)?;
        self.caller.store(0, Ordering::Release);
        if generations.is_current(cap.caller, cap.generation) { Ok(cap) } else { Err(ReplyError::CallerGone) }
    }

    pub fn is_live(&self, generations: &impl Incarnations) -> bool {
        self.peek().is_some_and(|cap| generations.is_current(cap.caller, cap.generation))
    }

    pub fn peek(&self) -> Option<ReplyCap> {
        match self.caller.load(Ordering::Acquire) {
            0 => None,
            caller => Some(ReplyCap { caller, generation: self.generation.load(Ordering::Relaxed) }),
        }
    }

    pub fn discard(&self, generations: &impl Incarnations) -> Option<ReplyCap> { self.take(generations).ok() }
}
