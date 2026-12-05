// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Register sequences run one bounded step at a time against the chip bus
//! (`remap::Remap`), so the service never spins: a wait returns `More` with
//! the time to come back, and a stuck chip names the step it stuck on.

use crate::remap::{Remap, Unmapped};
use crate::Mmio;

/// Linux polls the ownership bit 50 times, 1 ms apart, and tries 10 times
/// (mt76_poll_msec_tick(.., 50, 1), MT792x_DRV_OWN_RETRY_COUNT).
pub const OWN_POLL_US: u32 = 50_000;
pub const OWN_RETRIES: u8 = 10; // linux: MT792x_DRV_OWN_RETRY_COUNT mt792x.h
const POLL_TICK_US: u32 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Write(u32, u32),
    Set(u32, u32),
    Clear(u32, u32),
    /// Clear `.1`, then set `.2`.
    Rmw(u32, u32, u32),
    /// Wait up to `.3` microseconds until (reg & mask) == value.
    Poll(u32, u32, u32, u32),
    /// Like `Poll`, but a timeout is only counted (Linux warns and goes on).
    PollSoft(u32, u32, u32, u32),
    /// Write `.1` to the register, then poll (reg & `.2`) == `.3` for up to
    /// 50 ms, and do both again up to ten times (the host/firmware ownership
    /// handshake). `.4` = sleep 2 ms after each write (ASPM-capable links).
    Handshake(u32, u32, u32, u32, bool),
    Sleep(u32),
}

#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub name: &'static str,
    pub op: Op,
}

pub const fn s(name: &'static str, op: Op) -> Step { Step { name, op } }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Timeout,
    Unmapped(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    pub step: usize,
    pub name: &'static str,
    pub failure: Failure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Call again after `wait_us` microseconds (0 = now).
    More { wait_us: u32 },
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    /// Polling until this time.
    Until(u64),
    /// Sleeping until this time.
    Asleep(u64),
}

/// Runs a list of steps. The list may live anywhere; the runner keeps only an index.
#[derive(Clone, Copy, Debug)]
pub struct Runner {
    next: usize,
    state: State,
    tries: u8,
    /// Register reads spent polling (for the boot log).
    pub polls: u32,
    pub soft_timeouts: u32,
    /// Handshake attempts beyond the first.
    pub retries: u32,
}

impl Default for Runner { fn default() -> Self { Self::new() } }

impl Runner {
    pub const fn new() -> Self { Self { next: 0, state: State::Idle, tries: 0, polls: 0, soft_timeouts: 0, retries: 0 } }

    pub fn done(&self, steps: &[Step]) -> bool { self.next >= steps.len() }

    pub fn current(&self, steps: &[Step]) -> Option<&'static str> { steps.get(self.next).map(|s| s.name) }

    pub fn advance(&mut self, steps: &[Step], rm: &mut Remap, m: &mut impl Mmio, now_us: u64) -> Result<Progress, Error> {
        while let Some(step) = steps.get(self.next) {
            let idx = self.next;
            let fail = |failure| Error { step: idx, name: step.name, failure };
            let um = |e: Unmapped| fail(Failure::Unmapped(e.0));
            match step.op {
                Op::Write(a, v) => rm.wr(m, a, v).map_err(um)?,
                Op::Set(a, v) => { rm.rmw(m, a, 0, v).map_err(um)?; }
                Op::Clear(a, v) => { rm.rmw(m, a, v, 0).map_err(um)?; }
                Op::Rmw(a, c, v) => { rm.rmw(m, a, c, v).map_err(um)?; }
                Op::Sleep(us) => match self.state {
                    State::Asleep(t) if now_us >= t => self.state = State::Idle,
                    State::Asleep(t) => return Ok(Progress::More { wait_us: (t - now_us) as u32 }),
                    _ => { self.state = State::Asleep(now_us + us as u64); return Ok(Progress::More { wait_us: us }); }
                },
                Op::Poll(a, mask, val, us) | Op::PollSoft(a, mask, val, us) => {
                    let deadline = match self.state { State::Until(t) => t, _ => now_us + us as u64 };
                    self.polls += 1;
                    if rm.rr(m, a).map_err(um)? & mask != val {
                        if now_us < deadline {
                            self.state = State::Until(deadline);
                            return Ok(Progress::More { wait_us: POLL_TICK_US });
                        }
                        if matches!(step.op, Op::Poll(..)) { return Err(fail(Failure::Timeout)); }
                        self.soft_timeouts += 1;
                    }
                    self.state = State::Idle;
                }
                Op::Handshake(a, write, mask, val, aspm) => {
                    match self.state {
                        State::Idle => {
                            rm.wr(m, a, write).map_err(um)?;
                            if aspm {
                                self.state = State::Asleep(now_us + 2_000);
                                return Ok(Progress::More { wait_us: 2_000 });
                            }
                            self.state = State::Until(now_us + OWN_POLL_US as u64);
                        }
                        State::Asleep(t) if now_us < t => return Ok(Progress::More { wait_us: (t - now_us) as u32 }),
                        State::Asleep(_) => self.state = State::Until(now_us + OWN_POLL_US as u64),
                        State::Until(_) => {}
                    }
                    let State::Until(deadline) = self.state else { unreachable!() };
                    self.polls += 1;
                    if rm.rr(m, a).map_err(um)? & mask != val {
                        if now_us < deadline { return Ok(Progress::More { wait_us: POLL_TICK_US }); }
                        self.tries += 1;
                        self.state = State::Idle;
                        if self.tries >= OWN_RETRIES { self.tries = 0; return Err(fail(Failure::Timeout)); }
                        self.retries += 1;
                        continue;
                    }
                    self.tries = 0;
                    self.state = State::Idle;
                }
            }
            self.next += 1;
        }
        Ok(Progress::Done)
    }
}
