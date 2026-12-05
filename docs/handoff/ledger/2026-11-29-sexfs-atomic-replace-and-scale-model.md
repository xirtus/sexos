# 2026-11-29: whole-file writes replace atomically; sexfs model test at scale

Items 1 and 2 of the filesystem hardening plan Andreas approved on 2026-11-29 (thread
"Make the SexOS filesystem scale and stay safe"). Builds on #909.

## 1. `sex_app::files::write` replaces through a saving name
Before: STAT, then TRUNCATE (Files commits it at once), then WRITE in pieces. A crash,
a Files restart, a full disk or a failed piece after the truncate left the file empty
or half written. That is how a save could lose a document, and it is the path that hit
the #909 tree bug on every overwrite.

Now: the bytes go to `DIR/.NAME.saving` (`sex_pdx::fs::saving::name`), then RENAME puts
it over the file. sexfs replaces the old file inside the rename, and Files commits the
rename with the written pieces in one commit, so a power cut leaves the old file or the
new one, whole. A full disk mid-write removes the saving file and reports NO_SPACE with
the old file untouched (before, the old file was already gone).
- A saving name a crash left behind is removed before the next write of that file.
- FAT, exFAT and ext4 under /media refuse a rename onto an existing name (EXISTS): the
  old file is removed, then the saving file renamed. Only that moment is unsafe, and the
  new bytes are whole under the saving name throughout. A folder at the path is never
  removed (STAT first).
- Where CREATE of the saving name or the rename is refused for another reason, the
  saving file goes and the write is done in place as before, so no caller loses access.
- Files: a run given one file (`@/x/doc` picked or in its args) may also use that file's
  saving name (`confine`, `w::saving::is_saving_of`), so picked documents get the safe
  path too. Nothing else beside the file opens up (host test in
  scripts/tests/test_relay_grant_policy.py).
- Costs: the file's new size in free space while it is written (the old one stays until
  the rename), and the rename clears every client's stat cache (Files forgets all stats
  on RENAME). The file's id changes on every write.
- Not changed: POSIX/std `open(O_TRUNC)` + write keeps POSIX semantics; Spindle's own
  `write` command still truncates.

## 2. Model test at scale (tests/sexfs_scale.rs, in scripts/sexfs_host_gate.sh)
Six seeds x 2500 random operations on a 1 GiB sparse volume: up to ~170 names in
nested folders, files from empty to 6 MiB (peak ~80 MiB, ~20k block records, ~400
tree nodes), with caches of 48, 256 and 1024 blocks and run sizes 1 and 64. Operations:
create, mkdir, pwrite, append, replace in place (truncate+commit+write), replace through
the saving name, truncate, remove, rename (onto existing names too), rmdir, commit,
rollback, remount. After every operation: `Fs::verify` and the touched file's bytes;
every 100 operations and at every remount: every file, every listing; at every remount
also the offline checker (`check::check`, must be clean) and `misplaced() == 0`. At the
end everything is removed and every free block must come back.
- Negative control: with #909's two separator rules taken out, the scale test fails by
  itself (seed 1, op ~1140, verify Corrupt) in under 2 s.
- `a_power_cut_while_replacing_a_file_leaves_the_old_or_the_new_whole`: 120 seeds cut
  power inside a replace of a 0.1-3 MiB file among 30 neighbours. Through the saving
  name the file is always old or new, whole; the in-place control loses it in ~110 of
  120 (so the test keeps meaning something).
- More work locally: SEXFS_SCALE_SEEDS, SEXFS_SCALE_OPS, SEXFS_SCALE_SEED.

## Proof
Host: gate passes. x17: to be proven over the Tether OTA before merge (test image from
the OTA thread): save in Quil/Jot, overwrite /bin programs, check nothing is lost and no
`.saving` names stay behind.

ABI: `sex_pdx::fs` gains the `saving` module (names only; no request kind, status or
layout changes). spec/abi_inputs.sha256 re-pinned for crates/sex-pdx/src/fs.rs.
