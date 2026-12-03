# Wave 29, Lane 2 — Deterministic UEFI Live-USB / Installer Image Manifest & Pipeline

- **Date:** 2026-12-02
- **Branch:** `next-wave/w29-l2-live-iso-pipeline` (base `65d7e7b35`)
- **Worktree:** `.worktrees/next-wave/l2-silk-shell-split`
- **Scope:**
  - `scripts/build_live_iso_manifest.py`
  - `scripts/tests/test_live_iso_manifest.py`
  - `docs/perf/LIVE_ISO_MANIFEST.json`
  - `docs/perf/LIVE_ISO_PIPELINE.md`
  - `docs/handoff/ledger/2026-12-02-w29-l2-live-iso-pipeline.md`

## Summary

1. **Deterministic UEFI Live-ISO Manifest & GPT Partition Generator (`scripts/build_live_iso_manifest.py`):**
   - Aligned GPT type GUIDs, 1 MiB (`2048`-sector) LBA alignment, and Limine UEFI ESP paths (`/EFI/BOOT/BOOTX64.EFI`, `/EFI/SEXOS/BOOTX64.EFI`, `/EFI/BOOT/LIMINE.CFG`) with `crates/sex-disk/src/gpt.rs` and `crates/sex-disk/src/install.rs`.
   - Generates a deterministic 5-partition GPT layout using reproducible RFC 4122 UUIDv5 identifiers and zero overlapping LBA ranges (`13,570 MiB` / `27,791,360` sectors total, including `1 MiB` backup GPT tail):
     1. `SEXOS-ESP` — FAT32 UEFI System Partition, `256 MiB`, bootable (`LBA 2048..526335`).
     2. `SEXOS-SLOT-A` — A/B `hotswap` primary root, `4 GiB`, read-only verified (`LBA 526336..8914943`).
     3. `SEXOS-SLOT-B` — A/B `hotswap` standby/rollback root, `4 GiB`, strict parity with Slot A (`LBA 8914944..17303551`).
     4. `SEXOS-LIVE-OVERLAY` — Ephemeral try-before-install overlay, `1 GiB` (`LBA 17303552..19400703`).
     5. `SEXOS-VAULT` — FDE `Argon2id` (`XChaCha20-Poly1305`) user data partition, `4 GiB` base allocation, expandable on disk `graft` (`LBA 19400704..27789311`).
   - Emits all 5 canonical UEFI boot menu entries (`SexOS 1.0 Live (Try Before Install)`, `SexOS 1.0 Install to Disk`, `SexOS 1.0 Hotswap Slot A`, `SexOS 1.0 Hotswap Slot B (Rollback)`, `SexOS 1.0 Safe Recovery`) bound to deterministic slot UUIDs.
   - Computes SHA-256 digests over all 7 checked-in boot assets/configs (`BOOTX64.EFI`, `BOOTAA64.EFI`, `limine.cfg`, `limine-bios.sys`, `keys/release.pub`, `sexos_build_spec.toml`, `sexos_contract.toml`), embeds Ed25519 trust anchor signature metadata referencing `keys/release.pub`, and seals the canonical JSON payload with `manifest_sha256`.
   - Implements strict `verify_manifest` enforcing 1 MiB LBA alignment, non-overlap, A/B slot parity, Ed25519 trust anchor match, boot asset SHA-256 integrity, reproducible `manifest_sha256`, and `docs/DESIGN_GUARDRAILS.md` §6 canonical UI terms (`graft`, `prune`, `hotswap`, `Reboot`).

2. **Checked-In 1.0 RC Live-ISO Artifacts:**
   - Generated and verified `docs/perf/LIVE_ISO_MANIFEST.json` (`manifest_sha256=6d6e2560a4351fc624eb53d0ab3e9751bf7e17eaadc8feffc45c80cc5943f4ec`) and `docs/perf/LIVE_ISO_PIPELINE.md`.

3. **Unit Tests (`scripts/tests/test_live_iso_manifest.py`):**
   - Added 7 unit tests covering 1 MiB LBA alignment & non-overlap validation, corrupted LBA overlap rejection, mismatched A/B slot size rejection, byte-for-byte deterministic reproducibility across runs, forbidden UI term rejection, tampered `manifest_sha256` rejection, and checked-in Live-ISO manifest/markdown verification.

## Verification

- `scripts/build_live_iso_manifest.py --json-out docs/perf/LIVE_ISO_MANIFEST.json --markdown-out docs/perf/LIVE_ISO_PIPELINE.md --verify`: **PASS** (`5 GPT partitions, 5 UEFI entries, 7 SHA-256 assets, manifest_sha256=6d6e2560a4351fc624eb53d0ab3e9751bf7e17eaadc8feffc45c80cc5943f4ec`).
- `python3 -m unittest -v scripts/tests/test_live_iso_manifest.py scripts/tests/test_ui_naming_guardrails.py`: **PASS (13/13)** in `0.142s`.
