# Revision history stage 1: sexfs keeps the file a save replaces

First stage of system autosave with revision history (macOS Versions style; design:
https://claude.ai/artifact/Cx4aCcWPJfe8hzYuYLgc6N). Every save already writes
`DIR/.NAME.saving` and renames it over `NAME` in one commit; the rename freed the old
file. `Fs::rename_keeping(from, to, keep)` is the same rename, but the replaced file
moves to `keep` (whole, same id) in the same commit instead of being freed. No byte is
copied and no block is shared, so the mount walk, rollback and free-space rules are
unchanged (no reference counts).

- `keep`'s folder must exist and `keep` must be free; both are checked before anything
  changes. Returns `Ok(false)` when nothing was at `to` (a plain rename).
- Tests: `crates/sexfs/tests/keep_versions.rs` (versions read back whole after a
  remount, free space accounts for them and comes back when pruned, refusals change
  nothing; CI filesystem step) and `a_power_cut_while_saving_a_version_...` in
  `tests/sexfs_scale.rs` (120 cuts: old file and no version, or new file and the old
  one whole as the version; `[sexfs.keep]` in scripts/sexfs_host_gate.sh).
- Nothing calls it yet: stage 2 is Files' version store (`DIR/.versions/NAME/...`).
