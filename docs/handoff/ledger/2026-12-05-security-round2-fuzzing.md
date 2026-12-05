# Security round 2: fuzzing and fixes (lane L11)

- New cargo-fuzz targets in fuzz/: fuzz_sexgate_sftp, fuzz_sexgate_x9, fuzz_sexgate_shell
  (in-memory Files that fails on any call outside the key's caps or with an uncleaned
  path: fuzz/fuzz_targets/common/sexgate_files.rs), fuzz_l10n_ftl, fuzz_program_rules.
- New driver target fuzz/drivers drv_wifi_rtw (Realtek RTL8852CE); driver-fuzz.yml PR
  smoke now also runs on crates/sex-wifi-rtw changes.
- .github/workflows/fuzz-nightly.yml: every fuzz/ target nightly in 6 shards on the
  overflow fork (xirtus/sexos-surculus), corpus in the Actions cache, crashes printed
  base64 in the log. Dispatch anywhere with a target list and seconds.
- Fixes: sexgate (shell paths cleaned, caps before Files, SFTP early bytes per channel,
  X9 stages per stream), sex-l10n (64 KiB per formatted message), spindle-shell parser
  (paren depth restored).
- Kernel findings K1-K3 go through the kernel thread's train.
Report: docs/security/AUDIT_ROUND_2_2026_12_05.md.
