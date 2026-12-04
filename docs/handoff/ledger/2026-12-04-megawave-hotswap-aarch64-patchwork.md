# Megawave port: sex-hotswap, sex-arch-aarch64, servers/patchwork

2026-12-04. Three standalone `no_std` libraries from Gemini's
`backup/megawave/integrated` branch (fork point `236e25a3`), brought over as a
diff onto master and added as workspace members (decision from Andreas,
2026-12-04). On megawave none of them had a `Cargo.toml`, so they had never been
built there; each now has a minimal manifest. Nothing on master calls them.

What came over:
- `crates/sex-hotswap` (wave 40, `258f34e1`, `7988c144`): `sxsx_capsule` (SXSX v1
  state-capsule codec with SHA-256 trailer, schema and capability-hash checks,
  and a quiesce/drain/hold/replay gate) and `quiesce_coordinator`
  (dependency-ordered multi-server swap transaction with reverse-order rollback;
  the swap, export and probe steps are callbacks). It models a live server swap
  that SexOS does not have yet.
- `crates/sex-arch-aarch64` (wave 38, `d4a7bdb8`, `7dd130c9`, `e72eafc4`,
  `241a4db8`): models of ARMv8-A 4 KiB page tables with W^X, GICv3 and the
  generic timer, VirtIO 1.2 MMIO and split virtqueues, and an FDT parser and
  builder. They compute register values and table contents only; no aarch64
  kernel uses them.
- `servers/patchwork` (wave 37, `7c9ec8c38`): an A/B delta OTA feed model with
  manifest verification, anti-rollback epochs, delta reconstruction with hash
  checks, and boot-slot health with automatic rollback.
- Fuzz: `fuzz_aarch64_hal_mmu_dtb_virtio` (wave 39) and
  `fuzz_patchwork_ota_rollback` (wave 38) with seeds and `[[bin]]` entries;
  `fuzz/Cargo.toml` gains `sex-arch-aarch64` and `patchwork`. sex-hotswap has
  no fuzz target on megawave.

Changed on the way:
- patchwork: `mark_standby_bootable` overwrote the standby slot even while the
  running slot was still unconfirmed. In that state the standby slot is the
  only healthy fallback, so a second staging left no healthy slot (the fuzz
  target found it: "highest healthy security epoch must never decrease"). It now
  returns `OtaError::ActiveSlotUnconfirmed`; unit test added, and the fuzz
  target expects the new error.
- Both fuzz targets read a length byte after measuring the bytes left, and
  sliced past the end on short input; fixed in their `next_bytes`. They used
  `#[path]` includes and now depend on the crates.
- SPDX headers added to the four files that lacked them.

Review fixes (Codex):
- `virtio_mmio`: `complete_chain` accepted a second completion for a head
  before `pop_used`, which could later free a reused head. Published
  completions are tracked separately and a duplicate returns
  `VirtioError::DuplicateCompletion`.
- `quiesce_coordinator`: servers resumed one by one as they passed, so a later
  target's failure rolled back state a resumed server had already acted on.
  Servers now stay quiesced until every target passes; a server that resumed
  (when a later resume fails at commit) is quiesced again before its rollback,
  and rolled-back servers are resumed afterwards. The simulated backend gains
  `ResumeFailureOnce`.
- `sxsx_capsule`: replayed held calls were not registered as in flight, so their
  completions failed and the next quiesce did not wait for them. They are now
  registered; the sequential-hotswap test, which relied on the old behaviour,
  completes its replayed calls before the next round.
Each fix has a test.

Reworded:
- sex-hotswap: "zero-drop", "guaranteeing zero capability inflation" and the
  "< 4 ms" quiesce claims now describe what the code checks (reported quiesce
  time within the budget, client count unchanged, capability hash equal, held
  calls replayed in order and refused only when the bounded queue overflows).
  API field and test names are unchanged.
- sex-arch-aarch64: "Hardware Abstraction Layer" now reads "host-tested models
  for a future port".
- patchwork: "Signed" manifests now read "HMAC-tagged". The tags are shared-key
  MACs, not public-key signatures: anything that can verify a tag can forge
  one. A real feed needs Ed25519 (as sex-pkg uses) before devices rely on it.

Tests: `cargo test --locked -p sex-hotswap -p sex-arch-aarch64 -p patchwork`
(26, 54 and 11 tests) pass; the three build for `x86_64-unknown-none` without
warnings. Cargo.lock only gains the three local packages. Both fuzz targets
were built with stable cargo in `fuzz/` and ran from their seeds (60-90 s
each) without a crash after the fixes above.
