# 2026-12-05: translation review of the 20 key languages (mega wave L12)

- Model review pass over `crates/sex-l10n/catalogs/*.ftl` (19 files, 20 languages):
  about 30 lines corrected; every file keeps `# status: machine-draft` and gains a
  `# model-review:` line. Notes, form of address and glossary table:
  `docs/l10n/REVIEW_2026_12_05.md`.
- New `crates/sex-l10n/glossary.txt` (9 concepts x 18 languages) and
  `crates/sex-l10n/tests/quality.rs`: glossary words used, same English gets the same
  translation, length budgets for short slots, punctuation habits (French no-break
  spaces, full-width punctuation in Chinese and Japanese, no typewriter quotes).
- No code, ABI or settings change. Catalogue ids and variables are untouched.
