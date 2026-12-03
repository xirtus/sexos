// SPDX-License-Identifier: GPL-3.0-only
//! Pure, host-testable Command Palette / Spotlight engine:
//! - Fuzzy scorer with subsequence, word-boundary, prefix, and MRU recency boost
//! - Inline expression calculator (`=2+2*8`, `=(100-20)/4`, `=0xff`, `0xff`)
//!
//! Zero heap allocation, `#![no_std]` compatible, no float/SSE instructions
//! (exact `i128` fixed-point arithmetic with 4 decimal places).
//! Host-testable directly with:
//! `rustc --edition 2021 --test servers/silk-shell/src/palette_engine.rs -o /tmp/palette_test && /tmp/palette_test`

/// Fixed-point scale: 4 fractional decimal digits.
const SCALE: i128 = 10_000;
const MAX_DEPTH: usize = 32;

/// Most-Recently-Used tracker for command palette items.
#[derive(Clone, Copy, Debug)]
pub struct MruTracker<const N: usize> {
    clock: u32,
    last_used: [u32; N],
}

impl<const N: usize> MruTracker<N> {
    pub const fn new() -> Self {
        Self {
            clock: 0,
            last_used: [0; N],
        }
    }

    /// Record that item `idx` was just executed.
    pub fn record(&mut self, idx: usize) {
        if idx >= N {
            return;
        }
        self.clock = self.clock.saturating_add(1);
        self.last_used[idx] = self.clock;
    }

    /// Return a recency boost in `0..=64` for item `idx`.
    /// The most recently used item gets the full +64 boost; older items decay smoothly.
    pub fn boost(&self, idx: usize) -> u32 {
        if idx >= N || self.clock == 0 {
            return 0;
        }
        let stamp = self.last_used[idx];
        if stamp == 0 {
            return 0;
        }
        let age = self.clock.saturating_sub(stamp);
        64u32.saturating_sub(age.saturating_mul(8))
    }
}

#[inline]
fn is_word_boundary(bytes: &[u8], i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let prev = bytes[i - 1];
    let curr = bytes[i];
    !prev.is_ascii_alphanumeric() || (prev.is_ascii_lowercase() && curr.is_ascii_uppercase())
}

fn rest_fits(rest: &[u8], text: &[u8], mut at: usize) -> bool {
    for &q in rest.iter().filter(|b| **b != b' ') {
        let ql = q.to_ascii_lowercase();
        match (at..text.len()).find(|&i| text[i].to_ascii_lowercase() == ql) {
            Some(i) => at = i + 1,
            None => return false,
        }
    }
    true
}

/// Score a single text candidate against `query`.
/// Higher is better; `None` means `query` is not a subsequence of `text`.
/// Rewards:
/// - Exact prefix match (`text` starts with `query` case-insensitively)
/// - Word-boundary hits (start of string, after delimiter, or camelCase)
/// - Consecutive character runs
/// - Shorter candidate tie-breaker
pub fn score_candidate(query: &str, text: &str) -> Option<u32> {
    let q_raw = query.as_bytes();
    let t = text.as_bytes();
    let mut non_space = 0usize;
    for &b in q_raw {
        if b != b' ' {
            non_space += 1;
        }
    }
    if non_space == 0 {
        return Some(0);
    }

    let mut score: u32 = 0;
    let mut at = 0usize;
    let mut last: Option<usize> = None;
    let mut first: Option<usize> = None;
    let mut matched_len = 0usize;

    for (k, &q0) in q_raw.iter().enumerate() {
        if q0 == b' ' {
            continue;
        }
        let ql = q0.to_ascii_lowercase();
        let mut found = (at..t.len()).find(|&i| t[i].to_ascii_lowercase() == ql)?;
        // Prefer a word boundary when starting a new run, if the remaining query still fits.
        if last.map_or(true, |l| l + 1 != found) && !is_word_boundary(t, found) {
            if let Some(wb) = (found..t.len()).find(|&i| {
                is_word_boundary(t, i)
                    && t[i].to_ascii_lowercase() == ql
                    && rest_fits(&q_raw[k + 1..], t, i + 1)
            }) {
                found = wb;
            }
        }
        score += 2;
        if is_word_boundary(t, found) {
            score += 10;
        }
        if last.is_some_and(|l| l + 1 == found) {
            score += 7;
        }
        first.get_or_insert(found);
        last = Some(found);
        at = found + 1;
        matched_len += 1;
    }

    // Prefix bonus: matching from index 0, plus extra if the entire query is an exact prefix.
    if first == Some(0) {
        score += 12;
        if t.len() >= matched_len {
            let mut is_exact_prefix = true;
            let mut ti = 0usize;
            for &qb in q_raw {
                if qb == b' ' {
                    continue;
                }
                if ti >= t.len() || t[ti].to_ascii_lowercase() != qb.to_ascii_lowercase() {
                    is_exact_prefix = false;
                    break;
                }
                ti += 1;
            }
            if is_exact_prefix {
                score += 18;
            }
        }
    }

    Some(score * 64 + 63u32.saturating_sub(t.len().min(63) as u32))
}

/// Composite fuzzy score combining title (2x weight), keywords (1x weight), and MRU boost.
pub fn fuzzy_score(query: &str, title: &str, keywords: &str, mru_boost: u32) -> Option<u32> {
    if query.bytes().all(|b| b == b' ') {
        return Some(mru_boost);
    }
    let by_title = score_candidate(query, title).map(|s| s * 2);
    let by_kw = keywords
        .split(' ')
        .filter(|w| !w.is_empty())
        .filter_map(|w| score_candidate(query, w))
        .max();
    let base = by_title.max(by_kw)?;
    Some(base.saturating_add(mru_boost.saturating_mul(16)))
}

/// Rank `items` (`(title, keywords)`) against `query` with MRU recency boost.
/// Writes matching indices into `out` (best first, stable on ties) and returns count.
/// When `query` is empty, preserves original list order.
pub fn rank_items<const N: usize>(
    query: &str,
    items: &[(&str, &str)],
    mru: &MruTracker<N>,
    out: &mut [usize],
) -> usize {
    let limit = items.len().min(out.len()).min(64);
    if query.bytes().all(|b| b == b' ') {
        for i in 0..limit {
            out[i] = i;
        }
        return limit;
    }
    let mut n = 0usize;
    let mut scores = [0u32; 64];
    for (i, &(title, words)) in items.iter().enumerate().take(limit) {
        let Some(s) = fuzzy_score(query, title, words, mru.boost(i)) else {
            continue;
        };
        let mut j = n;
        while j > 0 && scores[j - 1] < s {
            out[j] = out[j - 1];
            scores[j] = scores[j - 1];
            j -= 1;
        }
        out[j] = i;
        scores[j] = s;
        n += 1;
    }
    n
}

// ── Inline Expression Calculator ────────────────────────────────────────────

/// Formatted evaluation result stored inline without heap allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalcResult {
    buf: [u8; 48],
    len: u8,
    /// Exact integer value when fractional part is zero and it fits in `i64`.
    pub exact_i64: Option<i64>,
}

impl CalcResult {
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len as usize]).unwrap_or("")
    }

    fn from_scaled(val: i128) -> Option<Self> {
        let mut buf = [0u8; 48];
        let mut pos = 0usize;
        let neg = val < 0;
        let abs = val.checked_abs()?;
        let int_part = abs / SCALE;
        let frac_part = abs % SCALE;

        if neg {
            buf[pos] = b'-';
            pos += 1;
        }
        // Write integer digits
        let mut digits = [0u8; 40];
        let mut dlen = 0usize;
        if int_part == 0 {
            digits[0] = b'0';
            dlen = 1;
        } else {
            let mut n = int_part;
            while n > 0 && dlen < digits.len() {
                digits[dlen] = b'0' + (n % 10) as u8;
                n /= 10;
                dlen += 1;
            }
        }
        for i in (0..dlen).rev() {
            if pos >= buf.len() {
                return None;
            }
            buf[pos] = digits[i];
            pos += 1;
        }

        // Write fractional digits if non-zero, trimming trailing zeros.
        if frac_part != 0 {
            if pos + 5 > buf.len() {
                return None;
            }
            buf[pos] = b'.';
            pos += 1;
            let mut f = frac_part;
            let mut fbuf = [b'0'; 4];
            for i in (0..4).rev() {
                fbuf[i] = b'0' + (f % 10) as u8;
                f /= 10;
            }
            let mut flen = 4;
            while flen > 0 && fbuf[flen - 1] == b'0' {
                flen -= 1;
            }
            for &b in &fbuf[..flen] {
                buf[pos] = b;
                pos += 1;
            }
        }

        let exact_i64 = if frac_part == 0 {
            let signed = if neg { -int_part } else { int_part };
            i64::try_from(signed).ok()
        } else {
            None
        };

        Some(Self {
            buf,
            len: pos as u8,
            exact_i64,
        })
    }
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            src: s.as_bytes(),
            pos: 0,
            depth: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.src.len() && self.src[self.pos] == b' ' {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.src.get(self.pos).copied()
    }

    fn parse_expr(&mut self) -> Option<i128> {
        let mut lhs = self.parse_term()?;
        loop {
            match self.peek() {
                Some(b'+') => {
                    self.pos += 1;
                    let rhs = self.parse_term()?;
                    lhs = lhs.checked_add(rhs)?;
                }
                Some(b'-') => {
                    self.pos += 1;
                    let rhs = self.parse_term()?;
                    lhs = lhs.checked_sub(rhs)?;
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_term(&mut self) -> Option<i128> {
        let mut lhs = self.parse_unary()?;
        loop {
            match self.peek() {
                Some(b'*') => {
                    self.pos += 1;
                    let rhs = self.parse_unary()?;
                    lhs = lhs.checked_mul(rhs)?.checked_div(SCALE)?;
                }
                Some(b'/') => {
                    self.pos += 1;
                    let rhs = self.parse_unary()?;
                    if rhs == 0 {
                        return None;
                    }
                    lhs = lhs.checked_mul(SCALE)?.checked_div(rhs)?;
                }
                Some(b'%') => {
                    self.pos += 1;
                    let rhs = self.parse_unary()?;
                    if rhs == 0 {
                        return None;
                    }
                    lhs = lhs.checked_rem(rhs)?;
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<i128> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        match self.peek() {
            Some(b'+') => {
                self.pos += 1;
                self.depth += 1;
                let v = self.parse_unary();
                self.depth -= 1;
                v
            }
            Some(b'-') => {
                self.pos += 1;
                self.depth += 1;
                let v = self.parse_unary()?;
                self.depth -= 1;
                v.checked_neg()
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Option<i128> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        match self.peek()? {
            b'(' => {
                self.pos += 1;
                self.depth += 1;
                let val = self.parse_expr()?;
                self.depth -= 1;
                if self.peek() != Some(b')') {
                    return None;
                }
                self.pos += 1;
                Some(val)
            }
            b'0'..=b'9' | b'.' => self.parse_number(),
            _ => None,
        }
    }

    fn parse_number(&mut self) -> Option<i128> {
        self.skip_ws();
        // Hex literal: 0x... or 0X...
        if self.pos + 2 <= self.src.len()
            && self.src[self.pos] == b'0'
            && matches!(self.src[self.pos + 1], b'x' | b'X')
        {
            self.pos += 2;
            let start = self.pos;
            let mut val: i128 = 0;
            while self.pos < self.src.len() {
                let d = match self.src[self.pos] {
                    b'0'..=b'9' => (self.src[self.pos] - b'0') as i128,
                    b'a'..=b'f' => (self.src[self.pos] - b'a' + 10) as i128,
                    b'A'..=b'F' => (self.src[self.pos] - b'A' + 10) as i128,
                    _ => break,
                };
                val = val.checked_mul(16)?.checked_add(d)?;
                self.pos += 1;
            }
            if self.pos == start {
                return None;
            }
            return val.checked_mul(SCALE);
        }

        // Binary literal: 0b... or 0B...
        if self.pos + 2 <= self.src.len()
            && self.src[self.pos] == b'0'
            && matches!(self.src[self.pos + 1], b'b' | b'B')
        {
            self.pos += 2;
            let start = self.pos;
            let mut val: i128 = 0;
            while self.pos < self.src.len() {
                let d = match self.src[self.pos] {
                    b'0' => 0i128,
                    b'1' => 1i128,
                    _ => break,
                };
                val = val.checked_mul(2)?.checked_add(d)?;
                self.pos += 1;
            }
            if self.pos == start {
                return None;
            }
            return val.checked_mul(SCALE);
        }

        // Decimal integer or fractional literal
        let mut int_val: i128 = 0;
        let mut saw_digit = false;
        while self.pos < self.src.len() && self.src[self.pos].is_ascii_digit() {
            saw_digit = true;
            int_val = int_val
                .checked_mul(10)?
                .checked_add((self.src[self.pos] - b'0') as i128)?;
            self.pos += 1;
        }
        let mut frac_val: i128 = 0;
        let mut frac_scale: i128 = SCALE;
        if self.pos < self.src.len() && self.src[self.pos] == b'.' {
            self.pos += 1;
            while self.pos < self.src.len() && self.src[self.pos].is_ascii_digit() {
                saw_digit = true;
                if frac_scale > 1 {
                    frac_scale /= 10;
                    frac_val += ((self.src[self.pos] - b'0') as i128) * frac_scale;
                }
                self.pos += 1;
            }
        }
        if !saw_digit {
            return None;
        }
        int_val.checked_mul(SCALE)?.checked_add(frac_val)
    }
}

/// Evaluate a standalone arithmetic expression (`2+2*8`, `(100-20)/4`, `0xff`, `0b1010+6`).
pub fn eval_expr(expr: &str) -> Option<CalcResult> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut p = Parser::new(trimmed);
    let val = p.parse_expr()?;
    p.skip_ws();
    if p.pos != p.src.len() {
        return None;
    }
    CalcResult::from_scaled(val)
}

/// Evaluate a Command Palette query if it is a calculator expression:
/// - Any query starting with `'='` (e.g. `"=2+2*8"`, `"=(100-20)/4"`, `"=0xff"`)
/// - Or a direct hex literal starting with `"0x"` / `"0X"` (e.g. `"0xff"`)
pub fn eval_palette_query(query: &str) -> Option<CalcResult> {
    let q = query.trim();
    if let Some(expr) = q.strip_prefix('=') {
        eval_expr(expr)
    } else if q.starts_with("0x") || q.starts_with("0X") {
        eval_expr(q)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculator_precedence_parens_and_hex() {
        assert_eq!(eval_palette_query("=2+2*8").unwrap().as_str(), "18");
        assert_eq!(eval_palette_query("=(100-20)/4").unwrap().as_str(), "20");
        assert_eq!(eval_palette_query("=0xff").unwrap().as_str(), "255");
        assert_eq!(eval_palette_query("0xff").unwrap().as_str(), "255");
        assert_eq!(eval_palette_query("=0x10 + 0b1010").unwrap().as_str(), "26");
        assert_eq!(eval_palette_query("=10/4").unwrap().as_str(), "2.5");
        assert_eq!(eval_palette_query("=-5*3").unwrap().as_str(), "-15");
        assert_eq!(eval_palette_query("=17%5").unwrap().as_str(), "2");
        assert_eq!(eval_palette_query("=0.1+0.2").unwrap().as_str(), "0.3");
    }

    #[test]
    fn calculator_rejects_invalid_and_div_by_zero() {
        assert!(eval_palette_query("=").is_none());
        assert!(eval_palette_query("=1/0").is_none());
        assert!(eval_palette_query("=1%0").is_none());
        assert!(eval_palette_query("=(2+3").is_none());
        assert!(eval_palette_query("=2+foo").is_none());
        assert!(eval_palette_query("=0x").is_none());
        assert!(eval_palette_query("reboot").is_none());
    }

    #[test]
    fn fuzzy_scorer_prefers_prefix_and_word_boundary() {
        let s_prefix = fuzzy_score("reb", "Reboot", "power restart", 0).unwrap();
        let s_mid = fuzzy_score("reb", "Restore Backup", "files", 0).unwrap();
        assert!(s_prefix > s_mid, "exact prefix should beat scattered match");

        let s_wb = fuzzy_score("os", "Open Spindle", "terminal", 0).unwrap();
        let s_inner = fuzzy_score("os", "Close", "window", 0).unwrap();
        assert!(s_wb > s_inner, "word-boundary acronym should beat mid-word match");

        assert!(fuzzy_score("xyz", "Reboot", "power", 0).is_none());
    }

    #[test]
    fn mru_boost_promotes_recently_used_command() {
        let items = [
            ("Open Spindle", "terminal"),
            ("Open Settings", "config"),
            ("Sleep", "suspend"),
        ];
        let mut mru: MruTracker<8> = MruTracker::new();
        let mut out = [0usize; 8];

        let n1 = rank_items("op", &items, &mru, &mut out);
        assert_eq!(n1, 2);
        // Tie/length before MRU: "Open Spindle" (len 12) vs "Open Settings" (len 13) -> Spindle first.
        assert_eq!(out[0], 0);

        // Execute "Open Settings" (index 1) -> MRU boosts it to #1!
        mru.record(1);
        let n2 = rank_items("op", &items, &mru, &mut out);
        assert_eq!(n2, 2);
        assert_eq!(out[0], 1, "MRU boost must promote recently used item");
    }

    #[test]
    fn quick_system_actions_rank_cleanly() {
        let items = [
            ("Open Spindle", "terminal shell"),
            ("Reboot", "power restart"),
            ("Lock", "screen lock session security"),
            ("Theme", "dark light mode appearance"),
            ("Graft", "install package patchwork app store"),
        ];
        let mru: MruTracker<8> = MruTracker::new();
        let mut out = [0usize; 8];

        assert_eq!(rank_items("reboot", &items, &mru, &mut out), 1);
        assert_eq!(out[0], 1);
        assert_eq!(rank_items("lock", &items, &mru, &mut out), 1);
        assert_eq!(out[0], 2);
        assert_eq!(rank_items("theme", &items, &mru, &mut out), 1);
        assert_eq!(out[0], 3);
        assert_eq!(rank_items("graft", &items, &mru, &mut out), 1);
        assert_eq!(out[0], 4);
    }
}
