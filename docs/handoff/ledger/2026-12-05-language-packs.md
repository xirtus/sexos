# 2026-12-05 Language packs: spelling dictionaries to graft per language

Thread "Add downloadable spellcheck dictionaries" (Andreas: free English dictionary built in,
other languages downloadable one by one with checkmarks; key languages English, Spanish,
Portuguese, French, German, Italian, Serbo-Croatian, Russian, Georgian, Greek, Hebrew, Polish,
Turkish, Japanese, Korean, Vietnamese, Chinese PRC/Taiwan).

Before: Assuit (WordCraft's craft-proof) checked English against the built-in Moby list only
(SCOWL not embedded: no CRAFT_I18N_DIR) and no other language; text fields use sex-spell's
41k-word list; Jot uses SCOWL en_US through spellbook.

- `crates/sex-langpacks` (new, no_std, GPL-2.0-or-later OR MIT): pinned catalog of WordCraft's
  75 Language packs (craft-i18n `language-packs-2`), key-language list, pack folder
  `/Machine/LanguagePacks`, member policy, SPDX GPL-3 check; feature `unpack` (SHA-256 check +
  .tar.zst unpack through sex-archive) for Settings.
- Files (`servers/sexfiles/src/fs_service.rs`): every program may STAT/LIST/READ
  `@/Machine/LanguagePacks/...`; only the system's Settings (`/data/tatami`) may change it
  (and make `/Machine`). Host test in `tests/recording_files_paths.rs`.
- Settings: new **Languages** pane (globe icon, after Keyboard): checkbox per language, Graft
  button; Japanese and Chinese rows open their input method (Keyboard page, with a note on
  which IME exists: Pinyin yes, Zhuyin and Kana-Kanji not yet);
  button, Built in / Grafted / Grafting… states, licence and size per row
  (`apps/settings/src/languages.rs`, I/O in `lang_packs.rs`).
- Assuit: craft-proof embeds SCOWL American English (+0.65 MB; all four Englishes were +2.6 MB
  and overflowed the 63 MiB program-store gate in Boot and runtime gates) from `assets/craft-i18n`
  (`.cargo/config.toml` CRAFT_I18N_DIR, CRAFT_PROOF_EMBED=en); reads grafted packs from
  `@/Machine/LanguagePacks` at start (`[assuit.language-packs]` record).
- Licences recorded in `docs/LANGUAGE_PACKS.md`.

No ABI change (no new request kind; a path grant only).

x17 proof owed: open Settings › Languages, graft Korean and Spanish (serial
`[settings.languages.grafted]`), open Assuit (`[assuit.language-packs] grafted=2`), prune one.

Next: sex-spell / Jot / Quil read the same packs (spellbook); the Language & Region page
(thread "Let SexOS switch display language") hosts this list as its spelling section.

## x17 v332 follow-up

- v332 on the x17: ticking Español said "network permission denied (+net)" while the
  status bar said "Language pack grafted.". The Settings window had been started from
  Spindle, whose `tatami`/`settings` word started it without the network; every Shell
  path (menu bar, Super panel, Spotlight, Voyeur) already starts Tatami with it, because
  Tatami also checks for updates and syncs dotfiles.
- Spindle: `tatami` and `settings` now start Tatami with the network, like `kaleidoscope`.
  `run tatami` without `+net` still has none; the pane then says to reopen Settings from
  the menu bar.
- No broker: Files has no network client, and a Shell-run fetch helper would duplicate
  what Tatami already does for updates.
- Settings: the status bar follows the result ("Language pack was not grafted." on failure).

## UK, Canadian and Australian English as packs

- Built-in English is American only (so Assuit fits the program store); the other three
  Englishes are now SexOS's own packs (scripts/build_scowl_packs.py, assets/language-packs/scowl,
  sexos-packs.json), listed right after English and downloaded from raw.githubusercontent.com
  at commit ca6c878a, SHA-256 pinned. `Pack.base` replaces the single release URL.
- Settings marks the pack for the time zone's region "Suggested" (sex_langpacks::suggested_for_zone);
  nothing is grafted by itself.
