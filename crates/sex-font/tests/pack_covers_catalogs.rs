// SPDX-License-Identifier: GPL-3.0-only
//! The boot font pack (Chinese, Japanese and Korean as their UI cuts) draws every
//! character of SexOS's own words, and stays small: English pays nothing for it at
//! boot, and the boot image has room. A catalog change that adds a character the
//! cuts lack fails here: re-run scripts/gen_script_fonts.py.
use sex_font::stack::ALL;
use sex_font::Font;
use std::path::Path;

const PACK_BUDGET: usize = 3 * 1024 * 1024;

#[test]
fn pack_draws_every_catalog_character_and_fits_its_budget() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bytes: Vec<Vec<u8>> = ALL.iter().map(|f| std::fs::read(root.join("assets/fonts/noto").join(f.pack_file())).unwrap()).collect();
    let total: usize = bytes.iter().map(|b| b.len()).sum();
    assert!(total <= PACK_BUDGET, "pack faces are {total} bytes, budget {PACK_BUDGET}");
    let mut faces: Vec<Font> = bytes.iter().map(|b| Font::new(b).unwrap()).collect();
    faces.push(Font::new(sex_font::GEIST_SANS).unwrap());
    let mut missing = std::collections::BTreeSet::new();
    let dir = root.join("crates/sex-l10n");
    // Files only: catalogs/more/ holds the waiting languages, which no program embeds
    // and the pack does not draw until a language is promoted (sex_l10n::MORE).
    let mut files: Vec<_> = std::fs::read_dir(dir.join("catalogs")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_file()).collect();
    files.push(dir.join("src/languages.rs"));
    for f in files {
        for ch in std::fs::read_to_string(&f).unwrap().chars() {
            if ch.is_whitespace() || ch.is_control() || (ch as u32) < 0x80 { continue; }
            if ('\u{200E}'..='\u{200F}').contains(&ch) || ch == '\u{2068}' || ch == '\u{2069}' || ch == '\u{FEFF}' { continue; }
            if !faces.iter().any(|font| font.glyph(ch as u32).is_some()) { missing.insert(ch); }
        }
    }
    assert!(missing.is_empty(), "no face in the boot pack draws {:?}", missing);
}
