// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Numbers, dates and times written the way the person's culture writes them.
use crate::languages::{Conventions, DateOrder};
use alloc::string::String;
use core::fmt::Write;

/// `value` with `decimals` digits after the separator, grouped by thousands.
pub fn number(c: &Conventions, value: f64, decimals: u8) -> String {
    let mut out = String::new();
    let neg = value < 0.0;
    let scale = libm::pow(10.0, decimals as f64);
    let scaled = libm::round(libm::fabs(value) * scale) as u128;
    let int = scaled / scale as u128;
    let frac = scaled % scale as u128;
    if neg && scaled != 0 { out.push('-'); }
    let digits = alloc::format!("{int}");
    let group = digits.len() >= 4 + (c.group_min as usize - 1);
    for (k, ch) in digits.chars().enumerate() {
        let left = digits.len() - k;
        // Thousands every three digits; South Asian grouping: three, then twos.
        let at = if c.group_lakh { left == 3 || (left > 3 && (left - 3) % 2 == 0) } else { left % 3 == 0 };
        if group && k > 0 && at { out.push(c.group); }
        out.push(ch);
    }
    if decimals > 0 {
        out.push(c.decimal);
        let _ = write!(out, "{:0width$}", frac, width = decimals as usize);
    }
    own_digits(c, out)
}

/// `text` with 0-9 replaced by the culture's own digits, when it has them.
pub fn own_digits(c: &Conventions, text: String) -> String {
    if c.digits.is_empty() { return text; }
    text.chars().map(|ch| match ch.to_digit(10) { Some(d) if ch.is_ascii_digit() => c.digits.chars().nth(d as usize).unwrap_or(ch), _ => ch }).collect()
}

/// `value` as a whole number, grouped by thousands.
pub fn integer(c: &Conventions, value: i64) -> String { number(c, value as f64, 0) }

/// A percentage of `value` (0.5 is 50 %), with the culture's spacing.
pub fn percent(c: &Conventions, value: f64, decimals: u8) -> String {
    let mut s = number(c, value * 100.0, decimals);
    if c.percent_first {
        let mut p = String::from("%");
        if c.percent_space { p.push('\u{a0}'); }
        p.push_str(&s);
        return p;
    }
    if c.percent_space { s.push('\u{a0}'); }
    s.push('%');
    s
}

/// A short date such as 12/5/2026, 05.12.2026, 2026/12/05 or 5. 12. 2026.
pub fn date(c: &Conventions, year: i32, month: u8, day: u8) -> String {
    let mut out = String::new();
    let two = |out: &mut String, n: u8| { if c.pad_day_month { let _ = write!(out, "{n:02}"); } else { let _ = write!(out, "{n}"); } };
    match c.date_order {
        DateOrder::Mdy => { two(&mut out, month); out.push_str(c.date_sep); two(&mut out, day); out.push_str(c.date_sep); let _ = write!(out, "{year}"); }
        DateOrder::Dmy => { two(&mut out, day); out.push_str(c.date_sep); two(&mut out, month); out.push_str(c.date_sep); let _ = write!(out, "{year}"); }
        DateOrder::Ymd => { let _ = write!(out, "{year}"); out.push_str(c.date_sep); two(&mut out, month); out.push_str(c.date_sep); two(&mut out, day); }
    }
    out.push_str(c.date_end);
    own_digits(c, out)
}

/// A time of day such as 14:05, 2:05 PM or 下午2:05.
pub fn time(c: &Conventions, hour: u8, minute: u8) -> String {
    let mut out = String::new();
    if c.clock24 { let _ = write!(out, "{hour:02}{}{minute:02}", c.time_sep); return own_digits(c, out); }
    let marker = if hour < 12 { c.am } else { c.pm };
    let h = match hour % 12 { 0 => 12, h => h };
    if c.ampm_first {
        out.push_str(marker);
        // Chinese writes 下午2:05; Korean writes 오후 2:05.
        if !marker.chars().next().map_or(false, |ch| ('\u{4e00}'..='\u{9fff}').contains(&ch)) { out.push(' '); }
    }
    let _ = write!(out, "{h}{}{minute:02}", c.time_sep);
    if !c.ampm_first { out.push(' '); out.push_str(marker); }
    own_digits(c, out)
}

/// `text` between the culture's quotation marks.
pub fn quote(c: &Conventions, text: &str) -> String {
    let mut s = String::from(c.quotes.0);
    s.push_str(text);
    s.push_str(c.quotes.1);
    s
}
