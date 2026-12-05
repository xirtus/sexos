# 2026-12-05: 70 more languages, waiting (mega wave L12)

- `sex_l10n::MORE` (`crates/sex-l10n/src/more.rs`): 70 language rows (names, script,
  direction, keyboards, zone, formats). Not in `LANGUAGES`/`TAGS`/`sex_config`, not
  embedded in any program: no picker, setting or binary changes. `Script` gains 17
  scripts; `Conventions` gains `percent_first`, `time_sep`, `group_lakh`, `digits`
  (Turkish now shows %50); plural rules for lt lv sl ro ga cy mt is mk fil and the
  0-is-singular group.
- `crates/sex-l10n/catalogs/more/<tag>.ftl`: 52 complete catalogues, 15 first-run cores,
  3 variant files (es-419, fr-CA, en-GB). All machine drafts. `tests/more.rs` checks them
  and prints coverage.
- Second review pass over the `ui-*` Settings labels in the 20 key languages (wording
  made to agree with each catalogue): `docs/l10n/REVIEW_2026_12_05.md`.
- `sex-font` test `pack_covers_catalogs` reads files only, so the waiting folder is not
  asked of the boot font pack.
- Promotion steps and what is not designed yet (delivery of unbundled catalogues):
  `docs/LOCALIZATION.md`, "The 70 waiting languages".
