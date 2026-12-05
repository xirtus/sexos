# SexOS in every language

Status: stage 1 (shared layer) landed with this document. Owner thread: "Let SexOS
switch display language" (2026-12-05).

The goal: pick a language in the setup assistant, when grafting SexOS onto a disk, and in
Tatami > Language at any time. The whole system then speaks it at once, with no reboot,
written the way people of that culture like to read it. The first list has 20 entries.
The roughly 90 languages a modern desktop ships come after it, through the same files.

## The first languages

| Tag | Language | Script, direction | Input | Notes |
|---|---|---|---|---|
| `en` | English | Latin | keys | source language |
| `es` | Español | Latin | keys | |
| `pt-BR` | Português (Brasil) | Latin | keys | `pt-PT` later |
| `fr` | Français | Latin | keys | narrow no-break spaces in numbers and quotes |
| `de` | Deutsch | Latin | keys | |
| `it` | Italiano | Latin | keys | |
| `sh-Latn` | Srpskohrvatski (latinica) | Latin | keys | ijekavian, shared words |
| `sh-Cyrl` | Српскохрватски (ћирилица) | Cyrillic | keys | respelled from `sh-Latn` |
| `ru` | Русский | Cyrillic | keys | |
| `ka` | ქართული | Georgian | keys | needs a Georgian font (stage 4) |
| `el` | Ελληνικά | Greek | keys | needs a proportional Greek font (stage 4) |
| `he` | עברית | Hebrew, right to left | keys | mirrored layout (stage 2) |
| `pl` | Polski | Latin | keys | |
| `tr` | Türkçe | Latin | keys | dotted and dotless i in case folding |
| `ja` | 日本語 | kana and kanji | romaji/kana IME | |
| `vi` | Tiếng Việt | Latin with tone marks | Telex IME | |
| `zh-Hans-CN` | 简体中文（中国大陆） "PRC Chinese" | Simplified Han | Pinyin IME | |
| `zh-Hant-TW` | 繁體中文（台灣） "Taiwan Chinese" | Traditional Han | Zhuyin IME | Taiwan's own words, not converted Simplified |
| `ko` | 한국어 | Hangul | 2-set Hangul IME | needs all 11,172 syllables (stage 4) |
| `uk` | Українська | Cyrillic | keys | needs a `ua` keyboard layout (stage 4) |

Serbo-Croatian is one language with two alphabets. The Latin catalogue is the one people
write. The Cyrillic one is made from it letter by letter when it loads
(`crates/sex-l10n/src/translit.rs`), because Gajica and Vukovica map one to one. Words
that are not Serbo-Croatian (Wi-Fi, USB, SexOS) stay Latin. Separate `hr`, `bs`, `sr`
and `cnr` catalogues can come later for vocabulary that differs between the standards.

## What is translated, and what never is

Do what people of each culture like best, not one rule for all.

- **App names are brands and are never translated or respelled.** Loom stays Loom in
  every language and script, like Finder or Dolphin. That holds for SexOS, Spindle, Qlue,
  Whorl, Tatami, Kaleidoscope and all the rest. In catalogues, names are Fluent terms
  (`-brand = SexOS`), defined once in `en.ftl` and never touched by translation or
  transliteration.
- **Under the name, the launcher, the Super panel and search show what the app is**, in
  the person's language: `Loom` over "ファイルマネージャー", "מנהל קבצים" or "文件管理器".
  These come from the `app-<id>` messages.
- **Search matches every way people would type an app.** That means the brand, the
  description in their language and in English, and the words in `app-<id>-search`.
  Those words include the brand's reading in their script (ルーム, 룸, לום, Лум) and
  romanizations (Pinyin `wenjian`, unaccented Vietnamese `tep`). So "files", "ファイル",
  "wenjian" and "לום" all find Loom (`sex_l10n::names`).
- **Qlue stays English and stable**: commands, keywords, options, program names
  (`/bin/date`), file and setting names (`locale.language`), and the syntax. Scripts must
  work the same on every machine, as they do on every other system. Only Qlue's
  messages, help text and prompts are translated.
- **Settings store names, not translations.** The settings file keeps `"zh-Hant-TW"`,
  never a label, so a file written in one language reads the same in all others.
- **Formats follow the culture**, not English with other words. Each language carries
  CLDR's conventions for its main country (`sex_l10n::Conventions`): decimal and
  thousands separators (`1.234.567,89`, `1 234 567,5`), minimum grouping (Spanish and
  Polish write 1234 but 12 345), date order and separators (`12/5/2026`, `05.12.2026`,
  `2026/12/05`, `5. 12. 2026.`, `2026. 12. 5.`), 12- or 24-hour clocks with their own
  markers (`2:05 PM`, `下午2:05`, `오후 2:05`, `2:05 μ.μ.`), the first day of the week,
  quotation marks („…“, «…», 「…」), and a space before `%` where it belongs. A person can
  keep English menus with German dates: `locale.formats`.
- **Plurals use each language's CLDR categories**: Russian and Polish one/few/many,
  Serbo-Croatian one/few/other, Hebrew one/two/other, none in Japanese, Chinese, Korean
  and Vietnamese. The tests refuse a catalogue that uses another language's categories
  or misses one.

## How it works

`crates/sex-l10n` (GPL-2.0-or-later OR MIT, `no_std` with `alloc`) is the one layer every
program uses: Tatami, the Shell, Weft apps and painter apps alike.

- `Strings` reads Fluent `.ftl` catalogues with our own parser (`fluent-rs` needs `std`):
  terms, attributes, variables, references and plural or string selects. A missing
  message falls back to English, then to its id, so a half-translated program still
  works. Weft's `Strings` wraps it and adds Weft's own button and dialog strings.
- `LANGUAGES` / `TAGS` list the languages: native name, script, direction, input method,
  the keyboards and time zone the setup assistant *suggests* (it never picks), the
  conventions, and the review status.
- `catalogs::SYSTEM` is the shared catalogue: the setup assistant, the Language page,
  the graft language choice, shared words and what every app is. Apps add their own
  catalogues next to their code with `Strings::add_set`.
- Settings keys `locale.language` (62) and `locale.formats` (63) in `sex-config` hold the
  choice. `Config::language()` and `Config::formats_language()` read it.
- **Live switch**: programs already watch the settings generation (Shell `config_watch`,
  `sex_app::settings::generation`). When `locale.language` changes, a program builds its
  `Strings` again and redraws. Nothing reboots, and nothing restarts.

## Review of machine drafts

Every catalogue except English starts with `# status: machine-draft` and its
`Language::review` says `MachineDraft`. The tests check that the two agree. While a
language is a draft, the Language page shows "This translation was drafted by a machine
and is being checked by native speakers" in that language. A native speaker reviews the
file, and the status becomes `reviewed` in both places. Translations never invent ids,
drop variables or change which names (terms) a message uses. The tests check that too.

## The 70 waiting languages

`sex_l10n::MORE` (`crates/sex-l10n/src/more.rs`) lists 70 further languages with the same
facts as the first 20: names, script, direction, keyboards, a time zone and the culture's
formats. Their text is in `crates/sex-l10n/catalogs/more/<tag>.ftl`.

They are **waiting**, which means three things:

- They are not in `LANGUAGES`, `TAGS` or the `sex_config` lists, so no picker offers them
  and stored settings keep their meaning (the setting is an index into those lists, and
  they only ever grow at the end).
- No program embeds their text. Embedding all of it would add about half a megabyte to
  every program, and many of their scripts cannot be drawn yet.
- A catalogue may cover less than English. 52 are complete; 15 are a *first-run core*
  (language choice, start of setup, app names: ha yo ig zu so ps ckb ug si or as lo km my
  am) whose header says so; 3 are variants that hold only the lines that differ from the
  catalogue that serves them (es-419 from es, fr-CA from fr, en-GB from en). English fills
  whatever is missing. `tests/more.rs` checks every file (ids, variables, plural
  categories, short-slot widths, punctuation, same English same translation) and prints
  the coverage.

**Promoting a language** (one script at a time): append its row to `LANGUAGES` and to
the `sex_config` language and format lists, add its keyboards to `LANGUAGE_KEYBOARDS`,
move its file up into `catalogs/` and into `catalogs::SYSTEM`, cut or add the font face
for its script, and finish the catalogue. Arabic, Devanagari and Thai faces are already
in the font stack; Armenian, Ethiopic and most Indic and South-East Asian faces are not.
How unbundled catalogues reach a machine (a language pack next to the spelling packs, or
a file in the image) is not designed yet.

Formats that came with them (`Conventions`): `percent_first` (Turkish and Basque write
%50), `time_sep` (Finnish, Danish and Indonesian write 14.05), `group_lakh` (12,34,567 in
South Asia) and `digits` (Persian, Pashto, Sorani, Bengali, Assamese, Marathi, Nepali and
Burmese digits). Plural rules were added for every language that needs its own.

## Stages

1. **Shared layer** (this change): `sex-l10n`, the 19-language list and conventions,
   the system catalogue in every language (machine drafts, marked), Serbo-Croatian
   Cyrillic by transliteration, app-name search, settings keys 62 and 63, Weft on the
   shared layer.
2. **Tatami and setup**: Tatami's text falls back through the Noto fonts (today it draws
   only Geist, so other scripts show `?`). A Language step comes first in the setup
   assistant: the list in each language's own name, a "Suggested" mark from detected
   hardware or firmware facts, nothing chosen until the person picks, and Continue
   blocked with the list highlighted. A Language page in Tatami gets format samples
   and the input methods, and shares the "Spelling dictionaries" section with the
   spellcheck dictionaries work. The live switch is wired. Hebrew lays out right to left
   (mirrored rail, buttons and alignment; bidi lines through `sex-shape`).
3. **Graft flow**: the graft (install) screens ask for the language of the grafted
   system, defaulting to the running one only as a suggestion, and write it into the
   new system's settings.
4. **Fonts and input**: Noto Sans Georgian, a proportional Greek face (Geist has no
   Greek), Noto Sans CJK TC glyph shapes for Taiwan, and all Hangul syllables (the
   current CJK cut has 2,350 of 11,172). Then the input methods: Japanese (romaji and
   kana to kanji), Korean 2-set, Zhuyin, and Vietnamese Telex next to the existing Pinyin,
   plus keyboard layouts for pt-BR, pl, tr, ka, el, he, sh, jp and kr.
5. **Everything else**: the Shell (SilkBar, Super panel, notifications), Spindle and
   Qlue messages, Whorl, then each app's own catalogue, then the remaining languages.
