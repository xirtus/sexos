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
mod tests {
    use super::choose;

    #[test]
    fn short_lived_handlers_keep_the_free_core_after_pool_startup() {
        // x17 has fourteen logical CPUs for programs. The default Zebra pool
        // leaves one lane for the calling thread, which serves a new connection.
        let mut loads = [0; 16];
        let home = 11;
        for _ in 0..13 {
            let worker = choose(home, 14, &loads, |c| c);
            assert_ne!(worker, home);
            assert_eq!(loads[worker as usize], 0);
            loads[worker as usize] += 1;
        }
        for _ in 0..32 {
            let handler = choose(home, 14, &loads, |c| c);
            assert_eq!(handler, home);
            loads[handler as usize] += 1;
            assert!(loads[2..].iter().all(|&n| n == 1));
            loads[handler as usize] -= 1;
        }
    }

    #[test]
    fn uses_ranked_physical_cores_and_balances_after_saturation() {
        let ranked = [0, 1, 4, 2, 3];
        let physical = |c: u32| ranked[c as usize];
        // Logical home 4 maps to physical 3. Candidates wrap to 4, 2, 3.
        assert_eq!(choose(4, 3, &[0; 5], physical), 4);
        assert_eq!(choose(4, 3, &[0, 0, 1, 1, 2], physical), 2);
        assert_eq!(choose(4, 3, &[0, 0, 2, 1, 2], physical), 3);
        assert_eq!(choose(4, 3, &[0, 0, 1, 1, 0], physical), 4);
    }

    #[test]
    fn reserved_or_only_core_stays_home() {
        for (home, spare) in [(0, 0), (1, 4), (2, 1)] {
            assert_eq!(choose(home, spare, &[0; 6], |c| c), home);
        }
    }
}
