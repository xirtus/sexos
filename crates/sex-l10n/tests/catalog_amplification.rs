// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! A language pack whose messages reference each other several times over must not
//! multiply its text (found by fuzz/fuzz_targets/fuzz_l10n_ftl.rs, security round 2):
//! one 40-byte line used to format to 287 MB in a second, ten references to OOM.
use sex_l10n::{fluent::MAX_FORMATTED, Strings};

#[test]
fn references_cannot_multiply_text() {
    let mut s = Strings::new("de");
    s.add("en", "x = {x}{x}{x}{x}{x}{x}{x}{x}{x}{x}abcdefgh\n");
    s.add("de", "a = {b}{b}{b}{b}{b}{b}{b}{b}{b}{b}\nb = {c}{c}{c}{c}{c}{c}{c}{c}{c}{c}\nc = {d}{d}{d}{d}{d}{d}{d}{d}{d}{d}\nd = {e}{e}{e}{e}{e}{e}{e}{e}{e}{e}\ne = {f}{f}{f}{f}{f}{f}{f}{f}{f}{f}\nf = ------------------------------\n");
    for id in ["x", "a"] {
        let t = std::time::Instant::now();
        let out = s.get(id);
        assert!(out.len() <= MAX_FORMATTED + 4096, "{id}: {} bytes", out.len());
        assert!(t.elapsed().as_secs() < 2, "{id} took {:?}", t.elapsed());
    }
    // Ordinary references still work.
    let mut s = Strings::new("en");
    s.add("en", "brand = SexOS\nwelcome = Welcome to {brand}, {$name}!\n");
    assert_eq!(s.format("welcome", &[("name", sex_l10n::Arg::Str("Ada"))]), "Welcome to SexOS, Ada!");
}
