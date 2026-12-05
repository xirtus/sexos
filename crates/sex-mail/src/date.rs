// SPDX-License-Identifier: GPL-3.0-only
//! RFC 5322 dates: `Sat, 14 Nov 2026 02:00:00 +0000` to Unix seconds and back.
//! Lenient the way mail needs: no day name, two-digit years, no seconds, the old zone
//! names (`GMT`, `EST`), comments after the zone.
use alloc::format;
use alloc::string::String;

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day number: (year, month 1-12, day 1-31).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

/// Broken-down time of `secs` shifted by `offset_min`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Civil { pub year: i64, pub month: u32, pub day: u32, pub hour: u32, pub minute: u32, pub second: u32, pub weekday: usize }

pub fn civil(secs: i64, offset_min: i32) -> Civil {
    let t = secs + offset_min as i64 * 60;
    let days = t.div_euclid(86_400);
    let rem = t.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    Civil { year, month, day, hour: (rem / 3600) as u32, minute: (rem / 60 % 60) as u32, second: (rem % 60) as u32, weekday: days.rem_euclid(7) as usize }
}

/// `Sat, 14 Nov 2026 02:00:00 +0000` for a Date header.
pub fn format(secs: i64, offset_min: i32) -> String {
    let c = civil(secs, offset_min);
    let sign = if offset_min < 0 { '-' } else { '+' };
    let o = offset_min.unsigned_abs();
    format!("{}, {:02} {} {} {:02}:{:02}:{:02} {}{:02}{:02}", DAYS[c.weekday], c.day, MONTHS[c.month as usize - 1], c.year, c.hour, c.minute, c.second, sign, o / 60, o % 60)
}

fn zone(z: &str) -> Option<i64> {
    let b = z.as_bytes();
    if b.len() == 5 && (b[0] == b'+' || b[0] == b'-') && b[1..].iter().all(u8::is_ascii_digit) {
        let v: i64 = z[1..3].parse().ok()?;
        let m: i64 = z[3..5].parse().ok()?;
        let off = v * 3600 + m * 60;
        return Some(if b[0] == b'-' { -off } else { off });
    }
    let h = match z.to_ascii_uppercase().as_str() {
        "UT" | "UTC" | "GMT" | "Z" => 0, "EDT" => -4, "EST" | "CDT" => -5, "CST" | "MDT" => -6, "MST" | "PDT" => -7, "PST" => -8,
        _ => return None,
    };
    Some(h * 3600)
}

/// Unix seconds of a Date header value, or None when it can't be read.
pub fn parse(v: &str) -> Option<i64> {
    // Drop comments and the day name.
    let mut clean = String::new();
    let mut depth = 0;
    for c in v.chars() {
        match c { '(' => depth += 1, ')' => depth -= 1, _ if depth > 0 => {}, ',' => clean.push(' '), _ => clean.push(c) }
    }
    let mut w = clean.split_whitespace().peekable();
    if w.peek().is_some_and(|t| t.chars().next().is_some_and(|c| c.is_ascii_alphabetic())) { w.next(); }
    let day: u32 = w.next()?.parse().ok()?;
    let mon = w.next()?;
    let mon3 = mon.get(..3)?;
    let month = MONTHS.iter().position(|m| m.eq_ignore_ascii_case(mon3))? as u32 + 1;
    let mut year: i64 = w.next()?.parse().ok()?;
    if year < 50 { year += 2000 } else if year < 1000 { year += 1900 }
    let time = w.next()?;
    let mut t = time.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: i64 = t.next().map(|s| s.parse().unwrap_or(0)).unwrap_or(0);
    let off = w.next().and_then(zone).unwrap_or(0);
    if !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 { return None; }
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - off)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_and_lenient() {
        let t = parse("Sat, 14 Nov 2026 02:00:00 +0000").unwrap();
        assert_eq!(t, 1_794_621_600);
        assert_eq!(format(t, 0), "Sat, 14 Nov 2026 02:00:00 +0000");
        assert_eq!(parse("14 Nov 2026 03:00 +0100"), Some(t));
        assert_eq!(parse("Fri, 13 Nov 2026 21:00:00 EST (Eastern)"), Some(t));
        assert_eq!(parse("Sat, 14 Nov 26 02:00:00 GMT"), Some(t));
        assert_eq!(format(t, -330), "Fri, 13 Nov 2026 20:30:00 -0530");
        assert_eq!(parse("garbage"), None);
        assert_eq!(civil_from_days(days_from_civil(2000, 2, 29)), (2000, 2, 29));
    }
}
