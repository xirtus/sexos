// SPDX-License-Identifier: GPL-3.0-only
//! The font stack every SexOS text drawer uses when Geist lacks a character.
//!
//! The faces come from the system font pack: one read-only copy of every face, mapped
//! into each program at boot (`sex_pdx::fonts`), so a script costs no memory per
//! program. A face is parsed the first time a character of its script is drawn. Latin
//! text never touches the stack: Geist draws it, as before.
//!
//! The face is chosen by the character's script, not by trying every font in turn:
//! Greek, Georgian, Hebrew, Arabic, Devanagari and Thai have their own faces. Han
//! characters, which Unicode shares between Chinese, Japanese and Korean, are drawn
//! in the shapes the reader's language uses ([`Han`]): mainland China, Taiwan,
//! Japan or Korea. Anything else goes to Noto Sans Mono, then the symbols.
//!
//! On the host (tests, tools) faces missing from the pack come from `assets/fonts`
//! when the `bundled-fonts` feature is on. On SexOS only the pack is used, so no
//! program carries a copy of the CJK faces.
use crate::shared_pool::{family_hash, SharedFontPool};
use crate::{Font, GlyphId};

/// The faces of the stack, in the font pack under [`Face::family`] and [`Face::weight`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Face {
    Mono, Symbols, Greek, GreekBold, Georgian, GeorgianBold, Hebrew, HebrewBold,
    Arabic, Devanagari, Thai, CjkSc, CjkTc, CjkJp, CjkKr,
}

/// How many faces the stack has.
pub const FACES: usize = 15;

/// Every face, in [`Face`] order.
pub const ALL: [Face; FACES] = [
    Face::Mono, Face::Symbols, Face::Greek, Face::GreekBold, Face::Georgian, Face::GeorgianBold, Face::Hebrew,
    Face::HebrewBold, Face::Arabic, Face::Devanagari, Face::Thai, Face::CjkSc, Face::CjkTc, Face::CjkJp, Face::CjkKr,
];

impl Face {
    /// The family name the font pack files the face under.
    pub const fn family(self) -> &'static str {
        match self {
            Face::Mono => "Noto Sans Mono",
            Face::Symbols => "Noto Sans Symbols 2",
            Face::Greek | Face::GreekBold => "Noto Sans Greek UI",
            Face::Georgian | Face::GeorgianBold => "Noto Sans Georgian",
            Face::Hebrew | Face::HebrewBold => "Noto Sans Hebrew",
            Face::Arabic => "Noto Sans Arabic",
            Face::Devanagari => "Noto Sans Devanagari",
            Face::Thai => "Noto Sans Thai",
            Face::CjkSc => "Noto Sans CJK SC",
            Face::CjkTc => "Noto Sans CJK TC",
            Face::CjkJp => "Noto Sans CJK JP",
            Face::CjkKr => "Noto Sans CJK KR",
        }
    }
    /// OpenType weight class in the pack.
    pub const fn weight(self) -> u16 {
        match self { Face::GreekBold | Face::GeorgianBold | Face::HebrewBold => 700, _ => 400 }
    }
    /// The file in `assets/fonts/noto` (what `scripts/make_font_pack.py` packs).
    pub const fn file(self) -> &'static str {
        match self {
            Face::Mono => "NotoSansMono-Regular.ttf",
            Face::Symbols => "NotoSansSymbols2-Regular.ttf",
            Face::Greek => "NotoSansGreek-UI-Regular.ttf",
            Face::GreekBold => "NotoSansGreek-UI-Bold.ttf",
            Face::Georgian => "NotoSansGeorgian-Regular.ttf",
            Face::GeorgianBold => "NotoSansGeorgian-Bold.ttf",
            Face::Hebrew => "NotoSansHebrew-Regular.ttf",
            Face::HebrewBold => "NotoSansHebrew-Bold.ttf",
            Face::Arabic => "NotoSansArabic-Regular.ttf",
            Face::Devanagari => "NotoSansDevanagari-Regular.ttf",
            Face::Thai => "NotoSansThai-Regular.ttf",
            Face::CjkSc => "NotoSansCJK-SC-Subset.otf",
            Face::CjkTc => "NotoSansCJK-TC-Subset.otf",
            Face::CjkJp => "NotoSansCJK-JP-Subset.otf",
            Face::CjkKr => "NotoSansCJK-KR-Hangul.otf",
        }
    }
}

impl Face {
    /// The file the boot font pack carries for this face. Chinese, Japanese and Korean
    /// are cut to the characters SexOS's own words use (`*-UI.otf`, under 1 MB for all
    /// four), so the boot image stays small and English pays nothing; full coverage of
    /// those scripts comes from a language pack.
    pub const fn pack_file(self) -> &'static str {
        match self {
            Face::CjkSc => "NotoSansCJK-SC-UI.otf",
            Face::CjkTc => "NotoSansCJK-TC-UI.otf",
            Face::CjkJp => "NotoSansCJK-JP-UI.otf",
            Face::CjkKr => "NotoSansCJK-KR-UI.otf",
            f => f.file(),
        }
    }
}

/// Which shapes Han characters take: the reader's language decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Han { Simplified, Traditional, Japanese, Korean }

impl Han {
    /// The shapes for a BCP 47 language tag (`zh-Hant-TW`, `ja`, `ko`; anything else
    /// gets mainland shapes).
    pub fn for_language(tag: &str) -> Han {
        let t = tag.as_bytes();
        let starts = |p: &[u8]| t.len() >= p.len() && t[..p.len()].eq_ignore_ascii_case(p);
        if starts(b"ja") { Han::Japanese }
        else if starts(b"ko") { Han::Korean }
        else if starts(b"zh-hant") || starts(b"zh-tw") || starts(b"zh-hk") || starts(b"zh-mo") { Han::Traditional }
        else { Han::Simplified }
    }
    fn faces(self) -> [Face; 4] {
        match self {
            Han::Simplified => [Face::CjkSc, Face::CjkTc, Face::CjkJp, Face::CjkKr],
            Han::Traditional => [Face::CjkTc, Face::CjkSc, Face::CjkJp, Face::CjkKr],
            Han::Japanese => [Face::CjkJp, Face::CjkSc, Face::CjkTc, Face::CjkKr],
            Han::Korean => [Face::CjkKr, Face::CjkSc, Face::CjkTc, Face::CjkJp],
        }
    }
}

/// The faces to try for `ch`, best first.
pub fn candidates(ch: char, bold: bool, han: Han) -> [Option<Face>; 5] {
    let c = ch as u32;
    let pair = |r: Face, b: Face| if bold { [Some(b), Some(r), Some(Face::Mono), None, None] } else { [Some(r), Some(b), Some(Face::Mono), None, None] };
    let one = |f: Face| [Some(f), Some(Face::Mono), Some(Face::Symbols), None, None];
    let cjk = || { let f = han.faces(); [Some(f[0]), Some(f[1]), Some(f[2]), Some(f[3]), None] };
    match c {
        0x0370..=0x03FF | 0x1F00..=0x1FFF => pair(Face::Greek, Face::GreekBold),
        0x10A0..=0x10FF | 0x1C90..=0x1CBF | 0x2D00..=0x2D2F => pair(Face::Georgian, Face::GeorgianBold),
        0x0590..=0x05FF | 0xFB1D..=0xFB4F => pair(Face::Hebrew, Face::HebrewBold),
        0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF => one(Face::Arabic),
        0x0900..=0x097F | 0xA8E0..=0xA8FF => one(Face::Devanagari),
        0x0E00..=0x0E7F => one(Face::Thai),
        // Hangul first in the Korean face whatever the language: the others lack most syllables.
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7FF => [Some(Face::CjkKr), Some(Face::CjkSc), None, None, None],
        // Bopomofo is Taiwan's.
        0x3100..=0x312F | 0x31A0..=0x31BF => [Some(Face::CjkTc), Some(Face::CjkSc), None, None, None],
        0x2E80..=0x2FDF | 0x3000..=0x303F | 0x3040..=0x30FF | 0x31F0..=0x31FF | 0x3200..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF => cjk(),
        _ => [Some(Face::Mono), Some(Face::Symbols), Some(Face::Greek), None, None],
    }
}

/// Where the stack's faces come from, parsed on first use.
pub struct Stack {
    pack: Option<SharedFontPool<'static>>,
    faces: [Option<Font<'static>>; FACES],
    /// Bit per face: already looked for (found or not), so a missing face costs once.
    tried: u32,
    pub han: Han,
}

impl Default for Stack {
    fn default() -> Self { Self::new() }
}

impl Stack {
    pub const fn new() -> Self {
        Stack { pack: None, faces: [None, None, None, None, None, None, None, None, None, None, None, None, None, None, None], tried: 0, han: Han::Simplified }
    }
    /// Uses the system font pack `bytes` (`SXFP`; header and directory checked, faces
    /// checked as they are parsed). Faces already parsed from elsewhere are kept.
    pub fn set_pack(&mut self, bytes: &'static [u8]) -> bool {
        match SharedFontPool::from_bytes(bytes) {
            Ok(p) => { self.pack = Some(p); self.tried &= self.found(); true }
            Err(_) => false,
        }
    }
    /// True when a pack is in use.
    pub fn has_pack(&self) -> bool { self.pack.is_some() }
    /// Han shapes for the person's language (see [`Han::for_language`]).
    pub fn set_language(&mut self, tag: &str) { self.han = Han::for_language(tag); }
    fn found(&self) -> u32 {
        let mut m = 0;
        for (i, f) in self.faces.iter().enumerate() { if f.is_some() { m |= 1 << i; } }
        m
    }
    /// Bytes of `face`: the pack, else (host builds with `bundled-fonts`) the asset.
    fn bytes(&self, face: Face) -> Option<&'static [u8]> {
        if let Some(p) = &self.pack {
            if let Some(b) = p.get(family_hash(face.family()), face.weight(), false) { return Some(b); }
        }
        embedded(face)
    }
    /// `face`, parsed the first time it is asked for.
    pub fn face(&mut self, face: Face) -> Option<&Font<'static>> {
        let i = face as usize;
        if self.tried & (1 << i) == 0 {
            self.tried |= 1 << i;
            self.faces[i] = self.bytes(face).and_then(Font::new);
        }
        self.faces[i].as_ref()
    }
    /// How many faces have been parsed (what a program has paid for so far).
    pub fn parsed(&self) -> u32 { self.found().count_ones() }
    /// The face and glyph that draw `ch`, or `None` when no face has it.
    pub fn pick(&mut self, ch: char, bold: bool) -> Option<(Face, GlyphId)> {
        for face in candidates(ch, bold, self.han).into_iter().flatten() {
            if let Some(g) = self.face(face).and_then(|f| f.glyph(ch as u32)) { return Some((face, g)); }
        }
        None
    }
    /// The parsed `face` (after [`Stack::pick`] named it).
    pub fn get(&self, face: Face) -> Option<&Font<'static>> { self.faces[face as usize].as_ref() }
}

/// The program's one stack, shared by every text drawer in it (toolkits, apps' own
/// drawers). The runtime (sex_app, Display) names where the pack and the language come
/// from with [`set_source`]; host builds without one use the bundled assets.
/// Uninitialised until first used, so it costs programs no image bytes (.bss).
static mut SYSTEM: core::mem::MaybeUninit<Stack> = core::mem::MaybeUninit::uninit();
static BUILT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static mut SOURCE: Option<fn(&mut Stack)> = None;
/// 0 idle, 1 busy, 2 + set up: a drawer on another thread that finds the stack busy
/// draws a '?' for that one character rather than wait.
static STATE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
static READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Names the function that gives the program's stack its font pack and language. It
/// runs on the next character a face lacks (again after each call, so a language
/// change is followed by calling this again).
pub fn set_source(source: fn(&mut Stack)) {
    unsafe { *core::ptr::addr_of_mut!(SOURCE) = Some(source); }
    READY.store(false, core::sync::atomic::Ordering::Release);
}

fn with_system<R>(f: impl FnOnce(&mut Stack) -> R) -> Option<R> {
    use core::sync::atomic::Ordering::*;
    // Programs draw from one thread, so the stack is almost never busy; when two
    // threads do share it (host tests), wait briefly rather than draw '?'. The bound
    // keeps a re-entrant call (a source that draws) from hanging.
    let mut spins = 0u32;
    while STATE.compare_exchange_weak(0, 1, Acquire, Relaxed).is_err() {
        spins += 1;
        if spins > 1 << 20 { return None; }
        core::hint::spin_loop();
    }
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(SYSTEM) };
    if !BUILT.swap(true, AcqRel) { slot.write(Stack::new()); }
    let s = unsafe { slot.assume_init_mut() };
    if !READY.swap(true, AcqRel) {
        if let Some(src) = unsafe { *core::ptr::addr_of!(SOURCE) } { src(s); }
    }
    let r = f(s);
    STATE.store(0, Release);
    Some(r)
}

/// Sets the Han shapes of the program's stack (see [`Han::for_language`]).
pub fn set_language(tag: &str) { let _ = with_system(|s| s.set_language(tag)); }

/// The face and glyph that draw `ch` when the drawer's own face (`primary`) lacks it.
/// The number is 0 for `primary`, else the stack face's number plus one: put it in
/// glyph cache keys, and kern only between glyphs of the same number. Characters no
/// face has draw as `primary`'s '?'. English text never leaves `primary`, so it costs
/// nothing.
pub fn pick<'a, 'f>(primary: &'a Font<'f>, ch: char, bold: bool) -> Option<(&'a Font<'f>, GlyphId, u8)> {
    if let Some(id) = primary.glyph(ch as u32) { return Some((primary, id, 0)); }
    if let Some(Some((face, id))) = with_system(|s| s.pick(ch, bold)) {
        // A face, once parsed, stays where it is for the life of the program.
        if let Some(font) = system_face(face) { return Some((font, id, face as u8 + 1)); }
    }
    primary.glyph('?' as u32).map(|id| (primary, id, 0))
}

/// The pick number (face + 1) of the stack face that draws `ch`, if one does.
pub fn pick_face(ch: char, bold: bool) -> Option<u8> {
    with_system(|s| s.pick(ch, bold)).flatten().map(|(face, _)| face as u8 + 1)
}

/// The stack face behind a [`pick`] number (0 is the drawer's own face: `None`).
pub fn picked(n: u8) -> Option<&'static Font<'static>> {
    system_face(*ALL.get((n as usize).checked_sub(1)?)?)
}

fn system_face(face: Face) -> Option<&'static Font<'static>> {
    if !BUILT.load(core::sync::atomic::Ordering::Acquire) { return None; }
    unsafe { (*core::ptr::addr_of!(SYSTEM)).assume_init_ref().get(face) }
}

/// One `w` x `h` grid cell of `ch` from the stack, the glyph fitted into the cell (for
/// drawers of one font on a grid, such as Quil's editor, when that font lacks `ch`).
/// False when no face has it.
pub fn draw_cell(ch: char, w: usize, h: usize, acc: &mut [i32], out: &mut [u8]) -> bool {
    use crate::raster::FX;
    let Some(Some((face, glyph))) = with_system(|s| s.pick(ch, false)) else { return false };
    let Some(font) = system_face(face) else { return false };
    let px = (w as i64 * 64).min(h as i64 * 64 * 85 / 100).max(64) as u32;
    let advance = font.advance(glyph, px).min(w as i32 * FX);
    let x = (w as i32 * FX - advance) / 2;
    let (asc, desc) = (font.ascender(px), font.descender(px));
    let baseline = (h as i32 * FX - (asc - desc)) / 2 + asc;
    font.draw(glyph, px, x, baseline, w, h, acc, out)
}

/// Parses every face now (Display does this at start, while its stack is shallow).
/// Returns whether a font pack is in use and how many faces parsed.
pub fn warm_all() -> (bool, u32) { with_system(|s| { for f in ALL { s.face(f); } (s.has_pack(), s.parsed()) }).unwrap_or((false, 0)) }

#[cfg(all(feature = "bundled-fonts", any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn embedded(face: Face) -> Option<&'static [u8]> {
    Some(match face {
        Face::Mono => include_bytes!("../../../assets/fonts/noto/NotoSansMono-Regular.ttf"),
        Face::Symbols => include_bytes!("../../../assets/fonts/noto/NotoSansSymbols2-Regular.ttf"),
        Face::Greek => include_bytes!("../../../assets/fonts/noto/NotoSansGreek-UI-Regular.ttf"),
        Face::GreekBold => include_bytes!("../../../assets/fonts/noto/NotoSansGreek-UI-Bold.ttf"),
        Face::Georgian => include_bytes!("../../../assets/fonts/noto/NotoSansGeorgian-Regular.ttf"),
        Face::GeorgianBold => include_bytes!("../../../assets/fonts/noto/NotoSansGeorgian-Bold.ttf"),
        Face::Hebrew => include_bytes!("../../../assets/fonts/noto/NotoSansHebrew-Regular.ttf"),
        Face::HebrewBold => include_bytes!("../../../assets/fonts/noto/NotoSansHebrew-Bold.ttf"),
        Face::Arabic => include_bytes!("../../../assets/fonts/noto/NotoSansArabic-Regular.ttf"),
        Face::Devanagari => include_bytes!("../../../assets/fonts/noto/NotoSansDevanagari-Regular.ttf"),
        Face::Thai => include_bytes!("../../../assets/fonts/noto/NotoSansThai-Regular.ttf"),
        Face::CjkSc => include_bytes!("../../../assets/fonts/noto/NotoSansCJK-SC-Subset.otf"),
        Face::CjkTc => include_bytes!("../../../assets/fonts/noto/NotoSansCJK-TC-Subset.otf"),
        Face::CjkJp => include_bytes!("../../../assets/fonts/noto/NotoSansCJK-JP-Subset.otf"),
        Face::CjkKr => include_bytes!("../../../assets/fonts/noto/NotoSansCJK-KR-Hangul.otf"),
    })
}

#[cfg(not(all(feature = "bundled-fonts", any(target_os = "linux", target_os = "macos", target_os = "windows"))))]
fn embedded(_: Face) -> Option<&'static [u8]> { None }

#[cfg(all(test, feature = "bundled-fonts"))]
mod tests {
    use super::*;

    #[test]
    fn a_grid_cell_draws_hangul_from_the_stack() {
        let (w, h) = (12, 18);
        let (mut acc, mut out) = ([0i32; 1024], [0u8; 12 * 18]);
        let n = crate::raster::scratch_len(w, h);
        assert!(n <= acc.len());
        assert!(draw_cell('가', w, h, &mut acc[..n], &mut out));
        assert!(out.iter().filter(|&&c| c > 128).count() > 10, "the syllable has ink");
    }

    #[test]
    fn every_language_draws_with_its_own_face() {
        let mut s = Stack::new();
        for (text, face) in [
            ("Ελληνικά", Face::Greek), ("ქართული", Face::Georgian), ("עברית", Face::Hebrew),
            ("한국어설정", Face::CjkKr), ("ㄅㄆㄇ", Face::CjkTc), ("العربية", Face::Arabic),
        ] {
            for ch in text.chars() { assert_eq!(s.pick(ch, false).map(|p| p.0), Some(face), "{ch} in {text}"); }
        }
        assert_eq!(s.pick('Ω', true).map(|p| p.0), Some(Face::GreekBold));
    }

    #[test]
    fn han_follows_the_language_and_faces_load_lazily() {
        let mut s = Stack::new();
        assert_eq!(s.parsed(), 0);
        s.set_language("zh-Hant-TW");
        assert_eq!(s.pick('體', false).map(|p| p.0), Some(Face::CjkTc));
        assert_eq!(s.parsed(), 1, "only the face that was needed is parsed");
        s.set_language("ja");
        assert_eq!(s.pick('語', false).map(|p| p.0), Some(Face::CjkJp));
        assert_eq!(s.pick('ひ', false).map(|p| p.0), Some(Face::CjkJp));
        s.set_language("zh-Hans-CN");
        assert_eq!(s.pick('语', false).map(|p| p.0), Some(Face::CjkSc));
        // A Taiwan-only character still draws for a mainland reader.
        assert!(s.pick('臺', false).is_some());
    }

    #[test]
    fn the_pack_serves_faces() {
        use crate::shared_pool::{pack_pool, required_pool_size, FontSpec};
        let geo = include_bytes!("../../../assets/fonts/noto/NotoSansGeorgian-Regular.ttf");
        let specs = [FontSpec::with_hash(family_hash(Face::Georgian.family()), 400, false, geo)];
        let n = required_pool_size(&specs).unwrap();
        extern crate std;
        let buf: &'static mut [u8] = std::boxed::Box::leak(std::vec![0u8; n].into_boxed_slice());
        pack_pool(&specs, buf).unwrap();
        let mut s = Stack::new();
        assert!(s.set_pack(buf));
        assert_eq!(s.bytes(Face::Georgian).map(|b| b.len()), Some(geo.len()));
        assert_eq!(s.pick('ქ', false).map(|p| p.0), Some(Face::Georgian));
    }
}

