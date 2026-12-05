# Native rustc (path B3) carried onto master

2026-12-05, mega wave lane L04 (Claude took path B over from Codex).

What landed: the 15 commits of `codex/b3-native-rustc` (draft PR 973) that master did not
have yet, picked onto current master. The first three were already on master through #961,
and the std work the branch was stacked on landed as #1108.

- `patches/rustc-sexos/0001..0017`: rustc for host `x86_64-sex-std`, Cranelift linked in
  statically, proc-macro loading through `sex-libloading`, maps through `sex-memmap2-0.2`.
- `scripts/selfbuild/build_rustc.sh`, `rustc_link.py` (relink until no WRPKRU/XRSTOR byte
  triple sits in code), `rustc_version_gate.py`, `rustc_no_std_gate.py`.
- `patches/rust-std/std_edits.json` replaces `fs_sexos.py`: one list of std edits read by
  `scripts/sex_std_source.py`, `tools/sexbuild` and `build_rustc.sh` (they had drifted).
- `split_paths` / `join_paths` now reach every std program, not only rustc.

Changed from Codex's branch: CI. Codex left job `native-rustc` manual only, so nothing ran
it. It is now part of `build`, narrowed like `llvm-sexos`: a pull request runs it only when
one of its inputs changed (`scripts/ci_paths.conf`), every other event runs it. The job
reuses the image the run already built.

No kernel, server or Shell file changes. No ABI change.

Open after this: proc macros need the `-so` target fields staged in the native sysroot;
the native link path has no forbidden-byte retry yet (Wild); cargo (B6) is next.
