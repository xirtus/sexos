# Revision history stage 2: Files keeps document versions

Files keeps the versions of each document beside it, in `DIR/.versions/NAME/`
(`servers/sexfiles/src/versions.rs`, rules in `versions_plan.rs`). Design:
https://claude.ai/artifact/Cx4aCcWPJfe8hzYuYLgc6N

- ABI (sex_pdx::fs, re-pinned): SAVE_VERSION 56 (`saving\0document`, offset = kind),
  VERSIONS 57 (page of versions, newest first), VERSION_READ 58, VERSION_SET 59
  (RESTORE / DROP), `fs::versions` entry layout.
- `sex_app::files::save_document(window, path, data, Saved::ByHand | Saved::Auto)`: the
  atomic replace of `write`, renamed with SAVE_VERSION so the replaced file becomes a
  version through `sexfs::Fs::rename_keeping` (no copy). Plain `write` keeps nothing, so
  settings, caches and resume points never make versions. Volumes under /media answer
  UNSUPPORTED and the save falls back to a plain rename.
  `files::versions`, `read_version`, `restore_version`, `drop_version` for the browser.
- Rules: autosaves keep at most one version per 10 minutes; under 1 hour all stay; under
  a day every Ctrl+S and one other per hour; then one per day to 30 days, one per week to
  a year; 200 per document; files over 256 MiB keep 3, Ctrl+S only. Pruned at each save.
- `.versions` is hidden from LIST and refused in every program path (`confine`); a
  document's history moves with RENAME, goes with REMOVE; a folder holding only
  `.versions` removes as empty. Works on the encrypted home too.
- Tests: `cargo test -p sex-pdx --test versions` (lifts both modules onto a RAM sexfs).
- Disk cap: all histories on a filesystem keep at most 10% of it, and while less than
  15% is free give back versions, oldest first, never a document's newest. Histories
  are listed in `/.versions/.index` (hidden) so the cap needs no tree walk; it runs on
  every 16th kept version and whenever space is short.
