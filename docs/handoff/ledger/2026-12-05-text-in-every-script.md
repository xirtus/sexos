# Text in every script: one shared font pack, per-script fallback

Thread "Let SexOS switch display language", stage 2a (on top of PR #1099).

Why: Tatami and most apps draw with Geist only, which has no Greek, Georgian, Hebrew or
CJK, so those languages showed '?'. Noto had no Georgian at all, the CJK subset had only
Simplified shapes and 2,350 Hangul syllables.

What:
- `crates/sex-font/src/stack.rs`: script faces (Greek, Georgian, Hebrew with bold, Arabic,
  Devanagari, Thai, CJK SC/TC/JP/KR, mono, symbols), chosen per character; Han shapes
  follow the display language. Faces parse lazily on first use, so English never parses
  one.
- `scripts/gen_script_fonts.py`: the new Noto cuts (see assets/fonts/noto/README.md).
- `fonts.pack` (SXFP, 2.4 MB: no Geist, CJK as UI cuts; `make_font_pack` example, build stage `font_pack`) is a
  Limine module. `kernel/src/boot_memory.rs init_font_pack` maps it read-only (one copy)
  into Display, Shell, Spindle and every program row; `sex_pdx::fonts::pack()` finds it.
  ABI: new region id 0x6200, slot 1100 (spec/abi_inputs.sha256 refreshed).
- `sex_app::fonts::pick(primary, ch, bold)`: primary face first, then the stack.
- Tatami `noir_ui::Glyphs` draws and measures through it, and lays right-to-left runs in
  visual order with mirrored brackets (`sex_shape::bidi`).

- One stack per program lives in `sex_font::stack` (`pick`, `picked`, `set_source`,
  `warm_all`; lock-free try-lock, faces parsed once, stored in .bss). `sex_app::Window::open`
  installs its source (pack + `locale.language`); Display installs the pack in
  `glyphs::warm` and parses every face there, while its 64 KB stack is shallow.
- `sex_font::fallback::Fallback` asks the stack first for Georgian, kana, Bopomofo, Han and
  Hangul and last for anything else, so Display, sex-vt (Spindle) and Weft's fallback
  chain all reach it (outline ids 16+).
- Converted to `sex_font::stack::pick` (kerning only between Geist glyphs, cache keys
  carry the face): sex-theme noir_ui + noir_chrome (Ink), weft, sex-app text_field,
  sex-office, sex-web, batik-core, burlesque-core, and the app drawers of aftercare,
  brootlite, corset, crossdress, drag, files, hookup, jot, peek, play, shuttle, store,
  tailor, talk, tether, view.
- Not yet: Display does not know the language (Han in Simplified shapes there);
  shuttle's own shaper keeps its own fallback list.

Measured (host, release, 17 pages x 30 rounds, 1280x800, English): 2.80 ms per full
page render after vs 2.83 ms before (noise). Tatami program 1,590,760 -> 1,648,160 bytes.
Boot-time cost of loading the 2.4 MB module still to be measured on the x17.

Test: `cargo test -p settings every_language_draws_its_own_letters` (with
TATAMI_SNAP_DIR it dumps languages.ppm); `bench_english_pages` (ignored) times pages.

## Setup, Tatami and graft (same branch)

- Setup starts with Language (nothing picked; the language in effect is "Suggested").
  The assistant speaks the picked language at once, from the catalogues; the keyboard
  and zone lists mark that language's usual ones "Suggested". Continue saves
  `locale.language` and `locale.formats` = same.
- Hebrew: the assistant is mirrored (`Glyphs::begin_mirror`/`end_mirror`: shapes drawn,
  the frame flipped, text runs placed at their mirrored spots unflipped; hit regions
  and check marks follow). Tatami panes mirror once their words are translated.
- `sex_config::LAYOUTS` lists all 16 sex-keymap layouts (was only "us"), and the Shell
  now applies `keyboard.layout` (it never read it before): first in the
  Super+Ctrl+Space cycle, defaults after.
- Zones appended (sex-config + sex-time): Europe/Belgrade, Asia/Tbilisi, Asia/Ho_Chi_Minh.
- Tatami: Language & Region page (globe icon) with Language, Formats, Keyboard and live
  samples; menus show languages by their own names and layouts by title.
- Graft: Storage shows "The Grafted System Starts With" (language, keyboard, zone); the
  installer writes those into the new store's /system/settings.toml.

## Input methods and layouts

- sex-ime: `hangul::Hangul` (2-set, full syllable automaton, double finals/vowels,
  Backspace by jamo) and `telex::Telex` (word replayed from its keys; traditional tone
  placement; qu/gi glides). Both commit and pass on any other key (`Outcome::CommitAndPass`).
- sex-keymap: ua, pl (programmers), tr (Q), gr (dead tonos), il (SI-1452), ge, ko-2set,
  vi-telex; appended to `sex_config::LAYOUTS`. Shell `keyboard_layout::compose` runs the
  Korean/Vietnamese methods for ko-2set/vi-telex; `preedit_cleared` tells the panel.
- Still to do: Japanese (kana + kanji dictionary), Zhuyin, br/hr-rs/jp layouts.

## Tatami's own words

- `apps/settings/src/l10n.rs` `ui(english)`: an English label in the chosen language,
  looked up as `ui-` plus its words (`ui_id`). English returns the label itself (no
  lookup, no allocation). A label a language has no entry for stays English.
- Sidebar, page title, group titles and notes, row titles and subtitles, and the
  Language & Region samples go through it. 48 labels in all 19 catalogs (machine draft).
- Test `tatami_speaks_the_chosen_language` draws the Language & Region page in de, ja,
  ko and ru (TATAMI_SNAP_DIR dumps them).
- Fix: `sex_font::stack` drew '?' when two threads used the stack at once (only host
  tests do); it now waits briefly for the lock.
- Still English: values such as "Same as the language" and weekday names, the account
  card, Search, and pane bodies outside panes.rs.

## A small boot pack

The first pack was ~12 MB (Geist plus full CJK cuts), which would have taken the x17
boot image from 33 to 45 MiB and cost every boot. Now:

- Geist is not packed (nothing read it from the pack; every program carries its own).
- Chinese, Japanese and Korean go in as UI cuts (`Face::pack_file`, `*-UI.otf`, made by
  scripts/gen_script_fonts.py from the sex-l10n catalogs): every character SexOS's own
  words use, CJK punctuation, kana and Bopomofo. 0.56 MB for all four.
- Pack: 2,474,536 bytes, 15 faces. Test `pack_covers_catalogs` fails if a catalog uses a
  character no packed face draws, or the faces pass 3 MiB.
- Full coverage of Chinese, Japanese and Korean (documents, the web) is to come from a
  language pack in /Machine/LanguagePacks, loaded the first time a program meets a
  character the cuts lack. Until then such characters draw as '?' on the target
  (Display keeps its own Simplified Chinese cut).

## The pack never reached anyone (x17 v347)

On the x17 only Latin and Cyrillic drew; Georgian, Hebrew, Greek, Chinese, Japanese and
Korean were "?" or empty boxes. The font pack's capability slot was 1100, but slots
run 1..=1024 and `grant_capability` silently drops any other number, so no domain held
the pack. The kernel still printed `domains=28`, and until 0014 every program carried
its own faces, which hid it.

- `sex_pdx::fonts::SLOT` is 1019 (free on master and the x17 tree), with a compile-time
  check that it is a real slot.
- The kernel grants the pack to every app row (Quil and Kaleidoscope were left out),
  counts only grants that took, and prints `[boot.fonts.ungranted]` /
  `[boot.fonts.slot_taken]` otherwise.
- Display prints `[display.fonts] pack=1 faces=15` after parsing the pack; the settings
  persist gate checks both lines.
- Super+Ctrl+Space: after the person's layout comes their language's own keyboard
  (`sex_config::LANGUAGE_KEYBOARDS`, Korean 2-set for Korean), then the defaults.
