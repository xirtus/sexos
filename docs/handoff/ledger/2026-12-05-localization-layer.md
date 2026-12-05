# One localization layer and 19 languages (stage 1)

2026-12-05. New crate `crates/sex-l10n`: the shared localization layer for every SexOS
program. Design and naming policy: `docs/LOCALIZATION.md`.

- Fluent catalogues with our own `no_std` parser. It moved here from Weft;
  `weft::Strings` now wraps `sex_l10n::Strings` and adds Weft's own strings.
- `LANGUAGES` / `TAGS`: English, Spanish, Portuguese (Brazil), French, German, Italian,
  Serbo-Croatian (Latin and Cyrillic), Russian, Georgian, Greek, Hebrew (RTL), Polish,
  Turkish, Japanese, Vietnamese, Chinese (PRC, Simplified), Chinese (Taiwan,
  Traditional) and Korean. Each entry carries its native name, script, direction,
  input method, suggested keyboards and time zone, and its culture's number, date,
  time, week and quote conventions (`format`).
- `catalogs/*.ftl`: the system catalogue (setup, Language page, graft language, what each
  app is, search words) in every language. All except English are machine drafts and
  say so (`# status: machine-draft`, `Review::MachineDraft`).
- Serbo-Croatian Cyrillic is respelled from the Latin catalogue (`translit`).
- `names`: app names stay brands; search matches descriptions, readings and
  romanizations in any script.
- Plural rules: Serbo-Croatian uses one/few/other and Turkish one/other (CLDR); Korean
  added.
- sex-config: `locale.language` (id 62) and `locale.formats` (id 63), plus
  `Config::choice`, `language()` and `formats_language()`.

Next: stage 2 (Tatami fonts and RTL, the Language step in setup, the Language page,
the live switch).
