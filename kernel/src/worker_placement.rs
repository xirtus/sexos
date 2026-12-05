// SPDX-License-Identifier: GPL-3.0-only
//! Placement of a new program worker among the run's live workers.

/// Prefer a free core, then the least occupied one. Break ties in ranked order
/// starting after the main task. This keeps the main core for the final worker
/// in a full rotation, including the request handler in a server's thread pool.
pub(crate) fn choose(home: u32, spare: u32, loads: &[u8], physical: impl Fn(u32) -> u32) -> u32 {
    if spare <= 1 || home < 2 {
        return physical(home);
    }
    let mut best = physical(home);
    for offset in 1..=spare {
        let candidate = physical(2 + (home - 2 + offset) % spare);
        let load = loads[candidate as usize];
        if load == 0 {
            return candidate;
        }
        if offset == 1 || load < loads[best as usize] {
            best = candidate;
        }
    }
    best
}

#[cfg(test)]
#[path = "../tests/unit/worker_placement.rs"]
mod tests;
