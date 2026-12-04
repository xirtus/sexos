# Wave 37 Lane 2 (W37-L2) — Pure-Python Reproducible UEFI GPT + FAT32 ESP Disk Image Builder & Verifier

- **Date:** 2026-12-03
- **Lane:** `W37-L2`
- **Branch:** `next-wave/w37-l2-uefi-disk-builder`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Status:** COMPLETE (16/16 unit tests PASS)

## Deliverables

1. **`scripts/build_uefi_disk_image.py`**
   - Pure-Python (stdlib-only) reproducible UEFI GPT + FAT32 ESP sparse disk image builder reading `docs/perf/LIVE_ISO_MANIFEST.json` (supports full manifest layout and `--compact-test-mib` fast CI mode).
   - **LBA 0 (Protective MBR):** Partition type `0xEE`, `StartingLBA=1`, `SizeInLBA=min(total_sectors-1, 0xFFFFFFFF)`, boot signature `0x55AA`.
   - **LBA 1 & Last LBA (Primary & Backup GPT Headers):** `EFI PART` signature, revision `0x00010000`, 92-byte header, exact IEEE CRC-32 over both header and 128-entry partition array, and alternating `MyLBA`/`AlternateLBA`/`PartitionEntryLBA` pointers.
   - **LBA 2..33 & Backup Array:** 128-entry GPT partition table containing all 5 1 MiB-aligned SexOS partitions (`SEXOS-ESP`, `SEXOS-SLOT-A`, `SEXOS-SLOT-B`, `SEXOS-LIVE-OVERLAY`, `SEXOS-VAULT`) with UTF-16LE names, canonical Type GUIDs, deterministic Unique GUIDs, and strict A/B `hotswap` slot parity.
   - **FAT32 ESP (`SEXOS-ESP`):** Spec-compliant VBR + Backup VBR (sector 6), FSInfo + Backup FSInfo (sectors 1 & 7), dual identical FAT tables, `>= 65,525` clusters (`68,528` in 64 MiB compact mode), and `/EFI/BOOT/` populated with `BOOTX64.EFI`, `LIMINE.CFG` (all 5 SexOS boot entries using canonical `graft`, `prune`, `hotswap`, `Reboot` terms), and `MANIFEST.JSN`.
   - **Independent Verifier (`verify_uefi_disk_image`):** Independently parses raw binary images on disk and validates Protective MBR, Primary & Backup GPT header and array CRC-32s, alignment/non-overlap/A-B parity, FAT32 BPB/FSInfo/dual-FAT equality, and cluster-chain readback of `BOOTX64.EFI`, `LIMINE.CFG`, and `MANIFEST.JSN`.

2. **`docs/perf/UEFI_DISK_IMAGE_REPORT.md`**
   - Generated via:
     ```bash
     python3 scripts/build_uefi_disk_image.py --compact-test-mib 64 --output /tmp/sexos_w37_test.img --verify --report-out docs/perf/UEFI_DISK_IMAGE_REPORT.md
     ```
   - Verified 64 MiB sparse image SHA-256 `79ee929e8ab5492f97faf67e2798d88aaa2d4a4ee3f9f3f9e5c8ca6ad1527ed1`; temporary `/tmp/sexos_w37_test.img` removed after verification.

3. **`scripts/tests/test_build_uefi_disk_image.py`**
   - 10 unit tests covering:
     - Full compact build + independent verification pass
     - Bit-for-bit reproducibility (identical SHA-256 and CRCs across two independent builds)
     - Corrupted Primary GPT Header CRC-32 detection
     - Corrupted Backup GPT Header CRC-32 detection
     - Corrupted Partition Entry Array CRC-32 detection
     - Corrupted Protective MBR partition type detection
     - FAT32 `/EFI/BOOT/LIMINE.CFG` readback, all 5 boot entries, and canonical UI terminology check
     - FAT32 `/EFI/BOOT/BOOTX64.EFI` and `/EFI/BOOT/MANIFEST.JSN` readback digest verification
     - FAT32 FAT1/FAT2 divergence detection
     - End-to-end CLI build + verify + Markdown report generation

## Verification Results

```text
python3 -m unittest -v scripts/tests/test_build_uefi_disk_image.py scripts/tests/test_ui_naming_guardrails.py
Ran 16 tests in 0.746s — OK
```

- Zero `.img` binary blobs committed to git.
- Canonical SexOS UI lifecycle terminology (`graft`, `prune`, `hotswap`, `Reboot`) enforced throughout.
