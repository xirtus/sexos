# 2026-12-04: backlog batch of low-risk open PRs

Ask (Andreas): clear the backlog of ~390 open PRs; fold still-useful low-risk leftovers into one PR.

This batch merges, unchanged except for one conflict, PRs that touch only CI, docs, host
tooling, benches or fuzzing and do not change what runs on the x17:

- #956 slim x17 test image workflow (`.github/workflows/x17-image.yml`).
- #974 Kaleidoscope engine and YouTube plan (doc).
- #944 SexOS vs Linux KVM scoreboard (bench scripts, `apps/bench` probes).
- #949 network-facing parser fuzz targets and seeds. Conflict: master already had a newer
  `fuzz_ssh.rs` and more targets, so master's `fuzz_ssh.rs` is kept and `fuzz/Cargo.toml` is the
  union of both (one `fuzz_ssh` entry). `cargo check` of every new target passes.
- #972 path B5: retry refused native Wild ELF layouts (self-build scripts).
- #977 repair LLVM function layout after loader-byte hits (self-build scripts).

Held back: #939 (adds a new required job to the merge gate; needs a decision on CI cost).
