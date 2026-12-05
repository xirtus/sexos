# Megawave port: sex-archive, sex-ssh, sex-pkg, sex-print

2026-12-04. New host-tested modules from Gemini's `backup/megawave/integrated`
branch (fork point `236e25a3`), brought over as a diff onto master. Nothing
uses them yet; they add library code and tests only.

What came over:
- sex-archive (wave 27, `92be3459d`): `tar_ustar_pax` (USTAR/PAX tar writer
  and reader that refuses `..`, absolute paths and escaping symlinks, with
  total-size caps) and `zip_safe` (zip reader/writer, stored and deflate, CRC32
  checks, path refusal, compression-ratio and size caps).
- sex-ssh (wave 27, `40b851ca0`): `ssh_agent` (ssh-agent wire protocol, Ed25519
  key store with lock/unlock, lifetime and confirm-through-Collar constraints)
  and `control_mux` (ControlMaster-style channel multiplexer state machine with
  per-channel windows and keepalive/idle timeout).
- sex-pkg (wave 27 `06416c8fe`, wave 38 `dbe73a00a`): `build_cache`
  (content-addressed build artifact cache with LRU byte budget), `lockfile_audit`
  (licence allowlist, advisory ranges, yanked and duplicate-major checks,
  CycloneDX-style JSON SBOM) and `registry_mirror` (mirror failover with
  quarantine of mirrors that serve wrong hashes, SemVer resolver with
  backtracking and cycle detection, offline bundle export/import).
  `lib.rs` gains `#![forbid(unsafe_code)]` (the crate has no unsafe code).
- sex-print (wave 25, `1c6c1f697`): `ipp_everywhere` (IPP binary codec and
  mDNS TXT capability parser) and `spool_queue` (print job queue with priority,
  retry backoff, page ranges and cancellation history).
- Fuzz: `fuzz_ssh` (as on megawave) and `fuzz_pkg_ssh_archive` (megawave's
  `fuzz_pkg_ssh_archive_vt`, wave 28, without its sex-vt part), with seeds and
  `[[bin]]` entries; `fuzz/Cargo.toml` gains `sex-ssh` and `sex-pkg` as
  dependencies.

Changed on the way:
- `ssh_agent::add_ed25519_seed` panicked on an all-zero seed (ed25519-compact
  refuses that seed by panicking); found by running the fuzz target on its seeds.
  It now returns `InvalidKeyMaterial`, with a test.
- `registry_mirror` imported `alloc::vec` at module level but only the tests use
  `vec!`; the import moved into the test module (the non-test build warned).
- The megawave fuzz target included sex-pkg sources through `#[path]` and did not
  build (`sha2` missing); it now depends on `sex-pkg` directly.

Review fixes (Codex review on the PR):
- Security: `validate_safe_symlink_target` (used by both the tar and zip
  readers and writers) counted `..` against the link's own depth, so `a -> .`
  plus `b -> a/..` resolved above the extraction root and a later `b/file` could
  write outside it. Any `..` component in a link target is now refused; tests
  cover the chained case in tar and zip.
- `control_mux`: closing a channel before its open confirmation dropped it, so
  the late confirmation left the server's channel open. The channel now stays
  as Closing and the confirmation sends `CHANNEL_CLOSE`; test added.
- `registry_mirror`: a cyclic selection ended resolution with `CycleDetected`
  even when an older version had no cycle. The cycle check now runs inside the
  search and backtracks; test added.

Left out:
- The sex-vt half of `fuzz_pkg_ssh_archive_vt` (`kitty_graphics`,
  `osc_hyperlinks` are not on master; they belong to the toolkit lane).
- `fuzz_fde_uvc_ipp_ctap2` (mixes print with sexfiles/FDE and CTAP2 code that
  is held or not on master).
- `scripts/fuzz_smoke_host_gate.sh` target list is not extended (it is shared
  with other slices).

Wording: no marketing claims found in the ported files.

Tests: `cargo test --locked -p sex-archive -p sex-ssh -p sex-pkg -p sex-print`
all pass (sex-ssh's key-file test needs `ssh-keygen` on the host). Fuzz targets built with stable `cargo build` in `fuzz/` and run
for 60 s each from their seeds without a crash after the fix above.
