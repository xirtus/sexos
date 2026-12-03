# W28-L10 Handoff Ledger — Wave 27 Developer/Switcher Stack Fuzz Targets (63 CI Fuzz Bins / 89 Seeded Targets)

- **Lane**: W28-L10 (`next-wave/w28-l10-fuzz-switcher-w27`)
- **Worktree**: `.worktrees/next-wave/l10-fuzz-ota-hygiene`
- **Date**: 2026-12-02

## Summary

Added two new Wave 27 developer/switcher stack libFuzzer targets (`fuzz_wasi_crossdress_mig` and `fuzz_pkg_ssh_archive_vt`), 9 realistic seed files (5 + 4), and registered both targets in `fuzz/Cargo.toml` and `.github/workflows/assurance.yml`.

- **CI fuzz bins**: `61` → **`63`**
- **Total seeded fuzz targets**: `87` → **`89`** (100% seeded, `279` total seed files)

## Files Added / Modified

1. `fuzz/fuzz_targets/fuzz_wasi_crossdress_mig.rs`
   - Fuzzes `crates/sex-wasm` (`wasi_preview2`: `normalize_jailed_path` path-jail invariants, `WasiClock`, `WasiRandom`, `InputStream`/`OutputStream`, `WasiPollable`/`poll_list`, `WasiPreopen`, `WasiCtx`; `component_model`: `ResourceTable` own/borrow/drop/transfer lifecycle, `CanonType` layout, `CanonMemory` `cabi_realloc`, `lower_alloc`/`lower`/`lift` round-trips and untrusted raw guest memory lifting).
   - Fuzzes `crates/sex-crossdress/src/{epoll_uring_shim,futex_signals}.rs` via `#[path]` (`EpollTable`, `EventFd`, `TimerFd`, `SocketPair`, `IoUringShim` `LINK`/`HARDLINK`/`DRAIN` SQE batch submission, `CollarJail`-scoped `FutexTable` `wait`/`wake`/`requeue`/`remove_waiter`, `SignalTable` `sigaction` with `SIGKILL`/`SIGSTOP` unblockable invariant, `sigprocmask`, `send_signal`, `deliver_next`/`sigreturn`, `SignalFd`, `set_altstack`).
   - Fuzzes `apps/settings/src/os_migrator.rs` via `#[path]` (`OsMigrator::remap_legacy_app`, `import_hyprland_conf`, `import_terminal_theme`, `import_netscape_bookmarks_html`, `import_gitconfig`, `import_ssh_config`, verifying `IdentityFile` opt-in & inline private-key rejection invariants).
2. `fuzz/fuzz_targets/fuzz_pkg_ssh_archive_vt.rs`
   - Fuzzes `crates/sex-pkg/src/{build_cache,lockfile_audit}.rs` via `#[path]` (`BuildFingerprint` order-independence & hex round-trip, `BuildArtifactCache` bounded LRU eviction & SHA-256 integrity checks, `LicensePolicy` SPDX expression parser, `LockfileAuditor` advisory matching & CycloneDX 1.5 JSON SBOM export).
   - Fuzzes `crates/sex-ssh` (`ssh_agent`: untrusted wire `decode_packet`/`decode_reply`, `SshAgent::handle_packet`/`handle_message`, `AllowAllCollar`/`DenyAllCollar`, lock/unlock, expiration pruning; `control_mux`: `ControlMux` RFC 4254 channel lifecycle and untrusted `receive_packet` wire frames).
   - Fuzzes `crates/sex-archive` (`tar_ustar_pax` & `zip_safe`: `validate_safe_archive_path` zero-Zip-Slip invariants, `validate_safe_symlink_target`, `TarReader::with_policy` & `TarBuilder` round-trip, `ZipReader::open_with_policy` anti-Zip-Bomb enforcement & `ZipWriter` Stored/Deflate round-trip).
   - Fuzzes `crates/sex-vt` (`kitty_graphics`: `parse_kitty_apc`, `decode_base64`, `KittyGraphicsStore` bounded memory-cap invariant, `KittyKeyboardStack` bounded depth invariant & `encode_kitty_key`; `osc_hyperlinks`: `is_safe_uri`, `parse_osc8`, `Osc8HyperlinkStore`, `parse_osc133`, `Osc133Tracker`).
3. `fuzz/seeds/fuzz_wasi_crossdress_mig/` (5 seeds):
   - `wasi_preview2_jail_streams.bin`, `component_canon_abi_resources.bin`, `crossdress_epoll_iouring.bin`, `crossdress_futex_signals.bin`, `tatami_hyprland_git_ssh_migrator.bin`
4. `fuzz/seeds/fuzz_pkg_ssh_archive_vt/` (4 seeds):
   - `sexpkg_cache_spdx_sbom.bin`, `ssh_agent_control_mux.bin`, `archive_tar_zip_slip.bin`, `vt_kitty_graphics_osc8_133.bin`
5. `fuzz/Cargo.toml` & `fuzz/Cargo.lock` — registered both `[[bin]]` targets and exposed already-locked `sha2 = { version = "0.10", default-features = false }` (`sha2 0.10.9`) for `crates/sex-pkg/src/build_cache.rs` `#[path]` inclusion (+1 line in `fuzz/Cargo.lock`).
6. `.github/workflows/assurance.yml` — added `crates/sex-crossdress/**`, `crates/sex-pkg/**`, `crates/sex-archive/**`, and `apps/settings/src/os_migrator.rs` path triggers; registered both targets in `cargo check --locked` and the time-capped `cargo fuzz run` smoke loop (Wave 2–27).

## Verification

- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings in `sexos-fuzz`).
- `ruby -ryaml -e "YAML.load_file('.github/workflows/assurance.yml'); puts 'YAML OK'"`: **PASS** (`YAML OK`).
- `python3 -m unittest scripts/tests/test_competitive_matrix.py scripts/tests/test_wave22_architecture_invariants.py`: **PASS** (12/12 tests OK; `ci_fuzz_bin_count=63`, `total_fuzz_targets=89`, `seeded_fuzz_targets=89`, `total_seed_files=279`).
  - Note: `scripts/tests/test_fuzz_corpus_completeness.py` does not exist in this repository; fuzz seed completeness (`seeded_fuzz_targets == total_fuzz_targets`, `unseeded_targets == 0`) is enforced by `test_competitive_matrix.py` and `test_wave22_architecture_invariants.py`.
