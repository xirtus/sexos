// SPDX-License-Identifier: GPL-3.0-only
//! Revision history rules, without the filesystem: version names, whether a save keeps
//! the file it replaces, and which versions pruning removes. `versions.rs` does the
//! filesystem part. The host test (scripts/sexfs_host_gate.sh) builds this file alone.
//!
//! A version is named `<unix seconds, 12 digits>-<kind>` (`.N` added when two land in
//! the same second), so names sort by age. Kinds: `s` Ctrl+S, `a` autosave, `r` the file
//! as it was before a restore.

pub const SAVED: u8 = b's';
pub const AUTO: u8 = b'a';
pub const RESTORED: u8 = b'r';
/// Autosaves keep at most one version per this many seconds.
pub const AUTO_EVERY: u64 = 10 * 60;
/// No document keeps more versions than this.
pub const KEEP_MAX: usize = 200;
/// Files bigger than this keep versions only on Ctrl+S, and only `BIG_KEEP` of them.
pub const BIG: u64 = 256 << 20;
pub const BIG_KEEP: usize = 3;
pub const NAME_MAX: usize = 20;
const HOUR: u64 = 3600;
const DAY: u64 = 24 * HOUR;
const WEEK: u64 = 7 * DAY;
const YEAR: u64 = 365 * DAY;

pub fn is_kind(k: u8) -> bool { matches!(k, SAVED | AUTO | RESTORED) }

/// `<stamp>-<kind>` or `<stamp>-<kind>.<n>` (n 1..=99).
pub fn name(stamp: u64, kind: u8, n: u8, out: &mut [u8; NAME_MAX]) -> usize {
    let mut s = stamp.min(999_999_999_999);
    for i in (0..12).rev() { out[i] = b'0' + (s % 10) as u8; s /= 10; }
    out[12] = b'-';
    out[13] = kind;
    if n == 0 { return 14; }
    out[14] = b'.';
    if n < 10 { out[15] = b'0' + n; 16 } else { out[15] = b'0' + n / 10 % 10; out[16] = b'0' + n % 10; 17 }
}

/// A version name's stamp and kind; None for anything else (never a version).
pub fn parse(name: &[u8]) -> Option<(u64, u8)> {
    if name.len() < 14 || name[12] != b'-' || !is_kind(name[13]) { return None; }
    if name.len() > 14 && (name[14] != b'.' || name.len() < 16 || name.len() > 17 || !name[15..].iter().all(u8::is_ascii_digit)) { return None; }
    let mut stamp = 0u64;
    for b in &name[..12] { if !b.is_ascii_digit() { return None; } stamp = stamp * 10 + (b - b'0') as u64; }
    Some((stamp, name[13]))
}

/// Whether a save of `kind` keeps the `size`-byte file it replaces, given the newest
/// version already kept (its stamp). Autosaves keep one per `AUTO_EVERY`.
pub fn keeps(now: u64, kind: u8, newest: Option<u64>, size: u64) -> bool {
    if size > BIG { return kind == SAVED; }
    match kind {
        AUTO => newest.map_or(true, |at| now.saturating_sub(at) >= AUTO_EVERY),
        _ => true,
    }
}

/// Which versions pruning removes. `versions` holds (stamp, kind) oldest first; `drop`
/// gets one flag each. Under an hour old everything stays (autosaves are already thinned
/// as they are made). Under a day: every Ctrl+S and restore, and one other per hour.
/// Under 30 days: one per day; under a year: one per week (a Ctrl+S one preferred, else
/// the newest); older ones go. Then never more than `KEEP_MAX`, or `BIG_KEEP` for a big
/// file, keeping the newest.
pub fn prune(now: u64, versions: &[(u64, u8)], big: bool, drop: &mut [bool]) {
    let n = versions.len();
    drop[..n].fill(false);
    let firm = |k: u8| k == SAVED || k == RESTORED;
    // The bucket a version falls in (length, number); None: exempt (always kept).
    let bucket = |(stamp, kind): (u64, u8)| -> Option<Option<(u64, u64)>> {
        let age = now.saturating_sub(stamp);
        if age < HOUR || age < DAY && firm(kind) { return None; }
        let len = if age < DAY { HOUR } else if age < 30 * DAY { DAY } else if age < YEAR { WEEK } else { return Some(None) };
        Some(Some((len, stamp / len)))
    };
    // Sorted by stamp, so one bucket's versions sit together. Per bucket keep one: the
    // newest Ctrl+S or restore if there is one, else the newest.
    let mut i = n;
    while i > 0 {
        i -= 1;
        let Some(b) = bucket(versions[i]) else { continue };
        let Some(b) = b else { drop[i] = true; continue };
        let mut start = i;
        while start > 0 && bucket(versions[start - 1]) == Some(Some(b)) { start -= 1; }
        let keep = (start..=i).rev().find(|&j| firm(versions[j].1)).unwrap_or(i);
        for j in start..=i { drop[j] = j != keep; }
        i = start;
    }
    let cap = if big { BIG_KEEP } else { KEEP_MAX };
    let mut kept = drop[..n].iter().filter(|d| !**d).count();
    for i in 0..n {
        if kept <= cap { break; }
        if !drop[i] { drop[i] = true; kept -= 1; }
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use super::*;
    use alloc::{vec, vec::Vec};
    const NOW: u64 = 1_800_000_000;
    fn run(now: u64, v: &[(u64, u8)], big: bool) -> Vec<bool> { let mut d = vec![false; v.len()]; prune(now, v, big, &mut d); d }

    #[test]
    fn names_round_trip_and_sort_by_age() {
        let mut a = [0u8; NAME_MAX];
        let n = name(1_764_953_604, SAVED, 0, &mut a);
        assert_eq!(&a[..n], b"001764953604-s");
        assert_eq!(parse(&a[..n]), Some((1_764_953_604, SAVED)));
        let n = name(5, AUTO, 12, &mut a);
        assert_eq!(&a[..n], b"000000000005-a.12");
        assert_eq!(parse(&a[..n]), Some((5, AUTO)));
        for bad in [&b"notes.txt"[..], b"000000000005-x", b"00000000000a-s", b"000000000005-s.", b"000000000005-s.123", b"000000000005-sx"] { assert_eq!(parse(bad), None, "{:?}", core::str::from_utf8(bad)); }
        let (mut x, mut y) = ([0u8; NAME_MAX], [0u8; NAME_MAX]);
        let (nx, ny) = (name(99, AUTO, 0, &mut x), name(100, SAVED, 0, &mut y));
        assert!(x[..nx] < y[..ny]);
    }

    #[test]
    fn autosaves_keep_one_version_per_ten_minutes_and_big_files_only_on_save() {
        assert!(keeps(NOW, AUTO, None, 10));
        assert!(!keeps(NOW, AUTO, Some(NOW - 60), 10));
        assert!(keeps(NOW, AUTO, Some(NOW - AUTO_EVERY), 10));
        assert!(keeps(NOW, SAVED, Some(NOW - 1), 10));
        assert!(keeps(NOW, RESTORED, Some(NOW), 10));
        assert!(!keeps(NOW, AUTO, None, BIG + 1));
        assert!(keeps(NOW, SAVED, Some(NOW), BIG + 1));
    }

    #[test]
    fn the_ladder_keeps_recent_saves_then_hourly_daily_weekly() {
        let mut v = Vec::new();
        // An autosave every 10 minutes for 40 days, a Ctrl+S every 3 hours.
        let mut t = NOW - 40 * DAY;
        while t <= NOW { v.push((t, if (t / 600) % 18 == 0 { SAVED } else { AUTO })); t += 600; }
        let d = run(NOW, &v, false);
        let kept: Vec<_> = v.iter().zip(&d).filter(|(_, d)| !**d).map(|(v, _)| *v).collect();
        // Everything under an hour.
        assert!(v.iter().zip(&d).all(|((s, _), d)| NOW - s >= HOUR || !d));
        // Every Ctrl+S under a day.
        assert!(v.iter().zip(&d).all(|((s, k), d)| !(NOW - s < DAY && *k == SAVED) || !d));
        // At most one per day between 1 and 30 days, a saved one where the day had one.
        for day in 1..30u64 {
            let lo = NOW - (day + 1) * DAY;
            let hi = NOW - day * DAY;
            let in_day: Vec<_> = kept.iter().filter(|(s, _)| *s >= lo && *s < hi && NOW - s >= DAY).collect();
            assert!(in_day.len() <= 2, "day {day}: {}", in_day.len());
        }
        assert!(kept.len() <= KEEP_MAX);
        assert!(kept.len() < v.len() / 10, "kept {} of {}", kept.len(), v.len());
        // The newest is always kept.
        assert!(!d[v.len() - 1]);
    }

    #[test]
    fn older_than_a_year_goes_and_caps_keep_the_newest() {
        let v = [(NOW - YEAR - 1, SAVED), (NOW - 10, AUTO)];
        assert_eq!(run(NOW, &v, false), [true, false]);
        let v: Vec<_> = (0..10).map(|i| (NOW - 100 + i, SAVED)).collect();
        let d = run(NOW, &v, true);
        assert_eq!(d.iter().filter(|d| !**d).count(), BIG_KEEP);
        assert!(!d[9] && !d[8] && !d[7] && d[0]);
        let v: Vec<_> = (0..250).map(|i| (NOW - 1000 + i, SAVED)).collect();
        assert_eq!(run(NOW, &v, false).iter().filter(|d| !**d).count(), KEEP_MAX);
    }

    #[test]
    fn a_clock_behind_the_versions_keeps_everything() {
        // Civil time unknown (0) or set back: ages read as 0, nothing is pruned by age.
        let v = [(NOW - 5 * DAY, AUTO), (NOW, AUTO)];
        assert_eq!(run(0, &v, false), [false, false]);
    }
}
