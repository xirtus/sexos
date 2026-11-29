// SPDX-License-Identifier: GPL-3.0-only
//! First start: Tatami asks nothing. The first time it opens (`setup.done` off) it
//! keeps every setting as it is, sets the time zone to [`DEFAULT_ZONE`] when none was
//! chosen yet, and turns `setup.done` on; the window opens straight on its panes, where
//! the zone, password and idle times can be changed. Host-tested by
//! `scripts/settings_host_gate.sh`.
use sex_config::{id, ZONES};

/// The zone a new install takes (the person's own).
pub const DEFAULT_ZONE: &str = "America/Chicago";

/// What the first start sets: the default zone over the schema's (UTC, 0), then done.
pub fn first_run(current_zone: i32) -> ([(u16, i32); 2], usize) {
    let mut out = [(0u16, 0i32); 2];
    let mut n = 0;
    if current_zone == 0 {
        if let Some(z) = ZONES.iter().position(|z| *z == DEFAULT_ZONE) { out[n] = (id::ZONE, z as i32); n += 1; }
    }
    out[n] = (id::SETUP_DONE, 1);
    (out, n + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_chicago_only_when_no_zone_was_chosen() {
        let (v, n) = first_run(0);
        assert_eq!(n, 2);
        assert_eq!((v[0].0, ZONES[v[0].1 as usize]), (id::ZONE, "America/Chicago"));
        assert_eq!(v[1], (id::SETUP_DONE, 1));
        let (v, n) = first_run(5);
        assert_eq!(&v[..n], &[(id::SETUP_DONE, 1)]);
    }
}
