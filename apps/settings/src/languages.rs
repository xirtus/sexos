// SPDX-License-Identifier: GPL-3.0-only
//! Settings › Languages: every language SexOS can check spelling in, with a checkbox to
//! graft or prune its Language pack (`sex-langpacks`). English is built in; Japanese and
//! Chinese need no spelling list. The page draws here; grafting and pruning are
//! `crate::lang_packs`, which talks to the network and to Files.

use super::*;
use sex_langpacks::{Language, Source};

/// Most languages the page tracks (the catalog has 79).
pub const MAX_LANGUAGES: usize = 112;
const ROW_H: i32 = 54;
const STATUS_MAX: usize = 160;

/// What the page shows: which packs are grafted, the one being worked on, and the last
/// thing that happened.
pub struct LanguagesState {
    /// Read from Files once the page opens.
    pub loaded: bool,
    /// By position in `sex_langpacks::languages()`.
    pub grafted: [bool; MAX_LANGUAGES],
    /// The language being grafted or pruned (shown with "Grafting…").
    pub busy: Option<u8>,
    status: [u8; STATUS_MAX],
    status_len: usize,
    /// The status line is an error.
    pub status_bad: bool,
    /// The pack the time zone's region writes in (`en-gb` in London): marked "Suggested",
    /// never grafted by itself.
    pub suggested: Option<&'static str>,
}

impl LanguagesState {
    pub const fn new() -> Self {
        Self { loaded: false, grafted: [false; MAX_LANGUAGES], busy: None, status: [0; STATUS_MAX], status_len: 0, status_bad: false, suggested: None }
    }

    pub fn set_status(&mut self, text: &[u8], bad: bool) {
        let n = text.len().min(STATUS_MAX);
        self.status[..n].copy_from_slice(&text[..n]);
        self.status_len = n;
        self.status_bad = bad;
    }

    pub fn status(&self) -> &[u8] { &self.status[..self.status_len] }

    /// Whether the `n`th language checks spelling now (built in or grafted).
    pub fn checked(&self, n: usize, lang: &Language) -> bool {
        match lang.source {
            Source::BuiltIn => true,
            Source::Pack(_) => self.grafted.get(n).copied().unwrap_or(false),
            Source::NoSpelling => false,
        }
    }

    pub fn grafted_count(&self) -> usize { self.grafted.iter().filter(|g| **g).count() }
}

impl Default for LanguagesState {
    fn default() -> Self { Self::new() }
}

/// `1.2 MB`, `225 KB`.
pub fn size_text(bytes: u32, out: &mut [u8; 16]) -> usize {
    let mut num = [0u8; 16];
    let mut n = 0;
    let mut put = |s: &[u8], n: &mut usize| {
        let k = s.len().min(out.len() - *n);
        out[*n..*n + k].copy_from_slice(&s[..k]);
        *n += k;
    };
    if bytes >= 1_000_000 {
        let tenths = (bytes as u64 + 50_000) / 100_000;
        let k = format_i32_ascii((tenths / 10) as i32, &mut num);
        put(&num[..k], &mut n);
        put(b".", &mut n);
        let k = format_i32_ascii((tenths % 10) as i32, &mut num);
        put(&num[..k], &mut n);
        put(b" MB", &mut n);
    } else {
        let k = format_i32_ascii(((bytes + 500) / 1000).max(1) as i32, &mut num);
        put(&num[..k], &mut n);
        put(b" KB", &mut n);
    }
    n
}

/// The line under a language's name. `native` says the title shows the language's own
/// name (so the English one goes here); otherwise the title is already the English name.
fn subtitle(lang: &Language, native: bool, out: &mut [u8; 192]) -> usize {
    let mut n = 0;
    let mut put = |s: &[u8], n: &mut usize| {
        let k = s.len().min(out.len() - *n);
        out[*n..*n + k].copy_from_slice(&s[..k]);
        *n += k;
    };
    match lang.source {
        Source::BuiltIn => put(b"Built in: American spelling (SCOWL)", &mut n),
        Source::NoSpelling => {
            if native {
                put(lang.english.as_bytes(), &mut n);
                put(b" \xc2\xb7 ", &mut n);
            }
            put(b"Typed with an input method (", &mut n);
            put(input_method(lang.locale).0.as_bytes(), &mut n);
            put(b"), no spelling list needed", &mut n);
        }
        Source::Pack(p) => {
            if native && lang.english != lang.name {
                put(lang.english.as_bytes(), &mut n);
                put(b" \xc2\xb7 ", &mut n);
            }
            let mut size = [0u8; 16];
            let k = size_text(p.bytes, &mut size);
            put(&size[..k], &mut n);
            put(b" \xc2\xb7 ", &mut n);
            // A LicenseRef- name is ours, not SPDX's: say it as a person would.
            match p.licence.strip_prefix("LicenseRef-") {
                Some(name) => { put(name.as_bytes(), &mut n); put(b" licence", &mut n); }
                None => put(p.licence.as_bytes(), &mut n),
            }
        }
    }
    n
}

/// The input method a language without a spelling list is typed with, and whether SexOS
/// has it yet (`sex-ime`: Pinyin only, so far).
pub fn input_method(locale: &str) -> (&'static str, bool) {
    match locale {
        "zh-cn" => ("Pinyin", true),
        "zh-tw" => ("Zhuyin", false),
        "ja" => ("Kana-Kanji", false),
        _ => ("input method", false),
    }
}

/// What opening a language's input method says on the Keyboard page's status line.
pub fn input_method_note(lang: &Language) -> alloc::string::String {
    let (ime, ready) = input_method(lang.locale);
    if ready {
        alloc::format!("{}: {ime} is in the layouts Super+Ctrl+Space switches between.", lang.english)
    } else {
        alloc::format!("{}: the {ime} input method isn't built yet; until then type it with Pinyin or paste.", lang.english)
    }
}

/// A macOS-style checkbox: a rounded square, filled with the accent and ticked when on.
fn draw_checkbox(buf: &mut [u32], w: usize, h: usize, x: i32, y: i32, on: bool, enabled: bool, hover: bool, pal: &CandyPalette) {
    let s = 20;
    if on {
        let fill = if !enabled { mix_rgb(pal.accent, pal.card, 110) } else if hover { pal.accent_hover } else { pal.accent };
        fill_rounded_rect(buf, w, h, x, y, s, s, 5, fill);
        panes::draw_check(buf, w, h, x + 4, y + 3, pal.text_on_accent);
    } else {
        fill_rounded_rect(buf, w, h, x, y, s, s, 5, if hover { pal.accent } else { pal.text_disabled });
        fill_rounded_rect(buf, w, h, x + 1, y + 1, s - 2, s - 2, 4, if hover { pal.control_hover } else { pal.control });
    }
}

/// Renders the page from `y`; returns the height used.
#[allow(clippy::too_many_arguments)]
pub fn render(
    buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, pal: &CandyPalette,
    x: i32, mut y: i32, cw: i32, top: i32, bot: i32,
) -> i32 {
    let start = y;
    draw_sans(buf, w, h, g, x + 4, y, cw - 8, b"Spelling is checked in every language with a tick, in Assuit and the other apps.", pal.text_dim);
    y += 20;
    draw_sans_sm(buf, w, h, g, x + 4, y, cw - 8, b"Tick a language to graft its dictionary (downloaded and checked against its pinned SHA-256); untick to prune it.", pal.text_dim);
    y += 26;
    if !gui.languages.status().is_empty() {
        let col = if gui.languages.status_bad { pal.danger } else { pal.mint };
        fill_rounded_rect(buf, w, h, x, y, 4, 18, 2, col);
        let mut line = [0u8; STATUS_MAX];
        let st = gui.languages.status();
        line[..st.len()].copy_from_slice(st);
        draw_sans(buf, w, h, g, x + 12, y + 1, cw - 16, &line[..st.len()], pal.text);
        y += 28;
    }

    let key = sex_langpacks::KEY.len();
    let total = sex_langpacks::language_count().min(MAX_LANGUAGES);
    for (title, range) in [("Key Languages", 0..key), ("More Languages", key..total)] {
        draw_sans_bold(buf, w, h, g, x + 4, y, cw, 13, title.as_bytes(), pal.text);
        y += 24;
        let card_h = range.len() as i32 * ROW_H;
        if y + card_h >= top - 40 && y <= bot + 40 {
            draw_noir_card(buf, w, h, x, y, cw, card_h, 12, pal);
        }
        for (row, n) in range.enumerate() {
            let ry = y + row as i32 * ROW_H;
            if ry + ROW_H < top - 4 || ry > bot + 4 { continue; }
            let Some(lang) = sex_langpacks::language(n) else { continue };
            render_row(buf, w, h, g, gui, pal, x, ry, cw, n, &lang, row > 0, top, bot);
        }
        y += card_h + 22;
    }
    y - start
}

#[allow(clippy::too_many_arguments)]
fn render_row(
    buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, pal: &CandyPalette,
    x: i32, y: i32, cw: i32, n: usize, lang: &Language, divider: bool, top: i32, bot: i32,
) {
    if divider { fill_solid(buf, w, h, x + 48, y, cw - 64, 1, pal.hairline); }
    let act = UiAction::ToggleLanguage(n as u8);
    let busy = gui.languages.busy == Some(n as u8);
    let toggles = matches!(lang.source, Source::Pack(_)) && gui.languages.busy.is_none();
    let hover = toggles && gui.hovered == Some(act);
    let on = gui.languages.checked(n, lang);
    if !matches!(lang.source, Source::NoSpelling) {
        draw_checkbox(buf, w, h, x + 16, y + (ROW_H - 20) / 2, on, toggles || busy, hover, pal);
    } else {
        fill_solid(buf, w, h, x + 21, y + ROW_H / 2, 10, 2, pal.text_disabled);
    }
    let text_w = cw - 48 - 120;
    // The language's own name where the system font can draw it, else its English name.
    let native = g.covers(lang.name);
    let title = if native { lang.name } else { lang.english };
    draw_sans(buf, w, h, g, x + 48, y + 10, text_w, title.as_bytes(), if matches!(lang.source, Source::NoSpelling) { pal.text_dim } else { pal.text });
    let mut sub = [0u8; 192];
    let k = subtitle(lang, native, &mut sub);
    draw_sans_sm(buf, w, h, g, x + 48, y + 30, text_w, &sub[..k], pal.text_dim);

    let right = x + cw - 16;
    let (label, col): (&[u8], u32) = match lang.source {
        Source::BuiltIn => (b"Built in", pal.text_dim),
        Source::NoSpelling => (b"", pal.text_dim),
        Source::Pack(_) if busy => (if on { b"Pruning\xe2\x80\xa6" } else { b"Grafting\xe2\x80\xa6" }, pal.accent),
        Source::Pack(_) if on => (b"Grafted", pal.mint),
        Source::Pack(_) => (b"", pal.text_dim),
    };
    if !label.is_empty() {
        let tw = g.measure(0, 13, label).min(110);
        draw_sans(buf, w, h, g, right - tw, y + (ROW_H - 16) / 2, 110, label, col);
    } else if matches!(lang.source, Source::NoSpelling) {
        // Typed with an input method: the row opens that setting, as macOS's Input Sources.
        let ime = UiAction::OpenInputMethod(n as u8);
        let (bw, bh) = (128, 26);
        let (bx, by) = (right - bw, y + (ROW_H - bh) / 2);
        draw_candy_button(buf, w, h, bx, by, bw, bh, 13, ButtonStyle::Normal, gui.btn_state(ime), pal);
        let t = b"Input Method\xe2\x80\xa6";
        let tw = g.measure(0, 12, t);
        draw_sans_sm(buf, w, h, g, bx + (bw - tw) / 2, by + 6, bw, t, button_text_color(ButtonStyle::Normal, pal));
        if y >= top && y + ROW_H <= bot { gui.push_hit(x, y, cw, ROW_H, ime); }
    } else if toggles {
        // Not grafted: a Graft button, as macOS shows "Get" beside an item to download.
        let (bw, bh) = (72, 26);
        let (bx, by) = (right - bw, y + (ROW_H - bh) / 2);
        draw_candy_button(buf, w, h, bx, by, bw, bh, 13, ButtonStyle::Normal, gui.btn_state(act), pal);
        let tw = g.measure(0, 12, b"Graft");
        draw_sans_sm(buf, w, h, g, bx + (bw - tw) / 2, by + 6, bw, b"Graft", button_text_color(ButtonStyle::Normal, pal));
        if gui.languages.suggested == Some(lang.locale) {
            // The region's own spelling: said beside the button, left for the person to graft.
            let t = b"Suggested";
            let sw = g.measure(0, 12, t) + 16;
            let sx = bx - 10 - sw;
            fill_rounded_rect(buf, w, h, sx, by + 3, sw, bh - 6, (bh - 6) / 2, pal.selection);
            draw_sans_sm(buf, w, h, g, sx + 8, by + 6, sw, t, pal.accent);
        }
    }
    if toggles && y >= top && y + ROW_H <= bot {
        gui.push_hit(x, y, cw, ROW_H, act);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_like_finder() {
        let mut b = [0u8; 16];
        let n = size_text(1_183_325, &mut b);
        assert_eq!(&b[..n], b"1.2 MB");
        let n = size_text(224_881, &mut b);
        assert_eq!(&b[..n], b"225 KB");
        let n = size_text(18_297, &mut b);
        assert_eq!(&b[..n], b"18 KB");
    }

    #[test]
    fn every_language_fits_and_english_is_always_checked() {
        assert!(sex_langpacks::language_count() <= MAX_LANGUAGES);
        let s = LanguagesState::new();
        let en = sex_langpacks::language(0).unwrap();
        assert!(s.checked(0, &en));
        let ja = sex_langpacks::languages().position(|l| l.locale == "ja").unwrap();
        assert!(!s.checked(ja, &sex_langpacks::language(ja).unwrap()));
        assert!(input_method_note(&sex_langpacks::language(ja).unwrap()).contains("Kana-Kanji"));
        let zh = sex_langpacks::languages().find(|l| l.locale == "zh-cn").unwrap();
        assert!(input_method_note(&zh).contains("Super+Ctrl+Space"));
        let mut sub = [0u8; 192];
        let ko = sex_langpacks::languages().find(|l| l.locale == "ko").unwrap();
        let k = subtitle(&ko, true, &mut sub);
        assert_eq!(core::str::from_utf8(&sub[..k]).unwrap(), "Korean \u{b7} 620 KB \u{b7} GPL-3.0-only");
        let k = subtitle(&ko, false, &mut sub);
        assert_eq!(core::str::from_utf8(&sub[..k]).unwrap(), "620 KB \u{b7} GPL-3.0-only");
    }
}
