// SPDX-License-Identifier: GPL-3.0-only
//! Small state model for program_workers WAIT, WAKE, EXIT, end and timer poll.
//! The table lock makes registration, explicit wake and expiry single transitions.
use std::collections::BTreeMap;

/// `kernel/src/self_wait.rs::MAX_TICKS`, guarded by the source protocol test.
pub const MAX_TICKS: u64 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Running,
    Registering,
    Parked,
    Dead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Task {
    pub target: u32,
    pub phase: Phase,
    pub pending: bool,
    pub deadline: Option<u64>,
    pub wakes: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waiter {
    pub target: u32,
    pub task: usize,
    pub at: u64,
}

#[derive(Default, Debug)]
pub struct World {
    pub tasks: Vec<Task>,
    pub waiters: Vec<Waiter>,
    pub words: BTreeMap<(u32, u64), u32>,
    pub now: u64,
}

impl World {
    pub fn new(targets: &[u32]) -> Self {
        Self {
            tasks: targets
                .iter()
                .map(|&target| Task {
                    target,
                    phase: Phase::Running,
                    pending: false,
                    deadline: None,
                    wakes: 0,
                })
                .collect(),
            ..Self::default()
        }
    }
    pub fn store(&mut self, target: u32, at: u64, value: u32) {
        self.words.insert((target, at), value);
    }
    /// WAIT's check, replacement, registration and arm while holding TABLE.
    pub fn wait(&mut self, id: usize, at: u64, expected: u32, ticks: u64) -> bool {
        let task = &mut self.tasks[id];
        if task.phase != Phase::Running
            || self.words.get(&(task.target, at)).copied().unwrap_or(0) != expected
        {
            return false;
        }
        self.waiters.retain(|w| w.task != id);
        self.waiters.push(Waiter {
            target: task.target,
            task: id,
            at,
        });
        task.deadline = (ticks != 0).then_some(self.now.saturating_add(ticks.min(MAX_TICKS)));
        task.phase = Phase::Registering;
        true
    }
    /// `TaskOwnership::park` consumes a wake recorded after registration.
    pub fn park(&mut self, id: usize) {
        let task = &mut self.tasks[id];
        if task.phase != Phase::Registering {
            return;
        }
        if task.pending {
            task.pending = false;
            task.phase = Phase::Running;
            task.deadline = None;
            self.waiters.retain(|w| w.task != id);
        } else {
            task.phase = Phase::Parked;
        }
    }
    fn unpark(&mut self, id: usize) {
        let task = &mut self.tasks[id];
        if task.phase == Phase::Dead {
            return;
        }
        task.deadline = None;
        task.wakes += 1;
        match task.phase {
            Phase::Registering => task.pending = true,
            Phase::Parked => task.phase = Phase::Running,
            _ => {}
        }
    }
    /// Mirrors `wake_at`: swap removal means each selected waiter wakes once.
    pub fn wake_at(&mut self, target: u32, at: u64, most: u64) -> u64 {
        let (mut i, mut n) = (0, 0);
        while i < self.waiters.len() && n < most {
            if self.waiters[i].target == target && self.waiters[i].at == at {
                let id = self.waiters.swap_remove(i).task;
                self.unpark(id);
                n += 1;
            } else {
                i += 1;
            }
        }
        n
    }
    /// Timer poll removes due waiters, then unparks them.
    pub fn poll(&mut self, now: u64) {
        self.now = now;
        let mut i = 0;
        while i < self.waiters.len() {
            let id = self.waiters[i].task;
            if self.tasks[id].deadline.is_some_and(|due| due <= now) {
                self.waiters.swap_remove(i);
                self.unpark(id);
            } else {
                i += 1;
            }
        }
    }
    pub fn exit(&mut self, id: usize) {
        self.tasks[id].phase = Phase::Dead;
        self.tasks[id].deadline = None;
        self.tasks[id].pending = false;
        self.waiters.retain(|w| w.task != id);
    }
    pub fn end(&mut self, target: u32) {
        self.waiters.retain(|w| w.target != target);
        for id in 0..self.tasks.len() {
            if self.tasks[id].target == target {
                self.exit(id);
            }
        }
    }
    pub fn invariant(&self) {
        for (id, task) in self.tasks.iter().enumerate() {
            let count = self.waiters.iter().filter(|w| w.task == id).count();
            assert!(count <= 1, "duplicate waiter for task {id}");
            assert_eq!(
                count == 1,
                matches!(task.phase, Phase::Registering | Phase::Parked) && !task.pending,
                "registration and phase disagree for task {id}"
            );
            if task.phase == Phase::Dead {
                assert!(task.deadline.is_none() && !task.pending);
            }
        }
    }
}
