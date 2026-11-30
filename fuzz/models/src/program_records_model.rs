// SPDX-License-Identifier: GPL-3.0-only
//! Reference for program_records' deadline wheel. Each bucket is an atomic bitset
//! in the kernel; the model uses a small bitset and the same swap-and-check order.
pub const SLOTS: usize = 65; // self_wait::MAX_TICKS + 1

#[derive(Debug)]
pub struct Wheel {
    pub buckets: [u64; SLOTS],
    pub deadline: [Option<u64>; 4],
    pub live: [bool; 4],
    pub wakes: [u32; 4],
    pub last_polled: u64,
}

impl Default for Wheel {
    fn default() -> Self {
        Self {
            buckets: [0; SLOTS],
            deadline: [None; 4],
            live: [false; 4],
            wakes: [0; 4],
            last_polled: 0,
        }
    }
}

impl Wheel {
    pub fn arm(&mut self, index: usize, now: u64, ticks: u64) {
        assert!(ticks > 0 && ticks < SLOTS as u64);
        self.live[index] = true;
        let at = now + ticks;
        self.deadline[index] = Some(at);
        self.buckets[at as usize % SLOTS] |= 1 << index;
    }
    pub fn cancel(&mut self, index: usize) {
        self.deadline[index] = None;
    }
    pub fn end(&mut self, index: usize) {
        self.live[index] = false;
        self.deadline[index] = None;
    }
    pub fn poll(&mut self, now: u64) {
        assert!(now >= self.last_polled);
        if !self.live.iter().any(|&x| x) {
            self.last_polled = now;
            return;
        }
        let last = std::mem::replace(&mut self.last_polled, now);
        let from = if now - last > SLOTS as u64 {
            now - SLOTS as u64 + 1
        } else {
            last + 1
        };
        for tick in from..=now {
            let mut bits = std::mem::take(&mut self.buckets[tick as usize % SLOTS]);
            while bits != 0 {
                let index = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                if self.live[index] && self.deadline[index].is_some_and(|at| at <= now) {
                    self.deadline[index] = None;
                    self.wakes[index] += 1;
                }
            }
        }
    }
}
