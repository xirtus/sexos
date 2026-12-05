# Plain std::fs is whole: rename, sync, set_len, file times, file locks (2026-11-30)

Self-build path B, piece B1 (docs/handoff/SELF_BUILD_PLAN_2026_11_30.md): what cargo and
rustc ask of `std::fs` that `x86_64-sex-std` refused. A program no longer calls
`sex_std::fs` helpers for these; unchanged `std::fs` code works.

std (the build's copy, `scripts/sex_std_source.py`): `patches/rust-std/std_edits.json` lists
text edits to std's Hermit file backend (each must match exactly once, so a toolchain
bump that moves the text stops the build and names the edit). After them:
- `fs::rename`, `File::sync_all`/`sync_data`, `File::set_len`, `File::try_clone`,
  `fs::canonicalize`, `fs::remove_dir_all`, `fs::read_dir` of an empty folder.
- `File::set_modified`/`set_times` and `fs::set_times`: whole seconds (what volumes
  keep); access times are accepted and not kept.
- `File::lock`, `lock_shared`, `try_lock`, `try_lock_shared`, `unlock`.
- `set_permissions` succeeds and keeps nothing (no permission bits: grants decide).
- Still refused: hard links and symlinks (cargo falls back to copying).

Files protocol (`sex_pdx::fs`, ABI pin updated):
- `SET_TIME = 37`: path, `offset` = modified time in Unix seconds. sexfs `set_mtime`.
  System disk and encrypted home; other volumes refuse it.
- `LOCK = 38`: path, `offset` = `LOCK_SHARED`/`LOCK_EXCLUSIVE`/`LOCK_RELEASE` in the low
  byte, the holder's name for its open file above it. Status `LOCKED = 19` while another
  holder is in the way; Files never waits, the program asks again (sex-std sleeps 1 to
  50 ms between tries, and Ctrl+C still ends it).
- Lock table: `servers/sexfiles/src/file_locks.rs`, 128 slots. A holder is (client,
  run's task, open-file token): two opens of one file in one program are two holders, a
  duplicated descriptor is the same holder. Locks are advisory only. A run that ended
  holds nothing: checked when someone asks about its file, and cleared when a new run
  binds to the row. A system-disk file is locked by id (rename-proof), a file in home or
  on another volume by path.

sex-std: `sys_sexos_flock`, `sys_sexos_set_mtime`, `sys_sexos_fset_mtime`,
`sys_sexos_canonical`. An open file follows a rename this program makes (write a
temporary file, rename it into place, keep writing: the pattern build tools use).

sex-libc: `flock`, `futimens`, `utimensat`, `utimes`, `utime` (was ENOSYS), `realpath`.

Proof: `scripts/program_std_gate.py` (`run stdhello`: 28 checks, was 22, including a lock
held by a second stdhello that ends with it, and 24 threads alive at once; `run chello`:
35, was 32). Host: sexfs `set_mtime` unit test, lock table test in
`scripts/sexfs_host_gate.sh`.

Not yet: sub-second modified times (the inode keeps seconds), removing a file that is
still open, locks on /media volumes by id.

## Review follow-up (same day)

- A lock on a file known by its path (another volume, the encrypted home) now follows
  a rename of that file: `file_locks::Table::moved`, called after a successful
  `RENAME` there. Locks on what the rename replaced are dropped. A renamed folder's
  files are not followed. Host test `locks_follow_a_rename` (sexfs host gate).
- C `utimensat` with a folder descriptor other than `AT_FDCWD` and a relative path
  answers `ENOTSUP` instead of touching the same name in the working folder.

## Lock check moved (2026-12-03)

The lock-across-programs check is now in apps/stdspawn (`scripts/process_gate.py`,
35 checks), with `stdhello lockhold` as the other side in a shared folder. stdhello
itself starts no program again (30 checks): `scripts/program_rows_full_gate.py` runs
it in every program row at once, where a helper had no row to start in.

Also: `scripts/install_wild.sh` makes its source checkout on a cache hit when asked
(`WILD_NEED_SOURCE=1`); `scripts/selfbuild/build_wild_sexos.sh` needs the checkout's
Cargo.lock and failed on CI machines that restored the linker from cache.
