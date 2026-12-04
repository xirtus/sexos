# SexOS 1.0 UEFI GPT + FAT32 ESP Disk Image Report

- **Release:** `1.0.0-rc1`
- **Build Mode:** `compact-64mib`
- **Verification Status:** `PASS`
- **Image Size:** `64 MiB` (`67108864` bytes / `131072` sectors @ 512 B)
- **Image SHA-256:** `79ee929e8ab5492f97faf67e2798d88aaa2d4a4ee3f9f3f9e5c8ca6ad1527ed1`
- **Manifest SHA-256:** `6d6e2560a4351fc624eb53d0ab3e9751bf7e17eaadc8feffc45c80cc5943f4ec`
- **Disk GUID:** `a43a58c3-3e6d-545b-8158-7e0b2b3c2312`

## Protective MBR & Dual GPT Checksums

| Structure | LBA | Verification | Checksum / Signature |
|---|---:|---|---|
| Protective MBR | `0` | `PASS` | type `0xee`, sig `0x55aa` |
| Primary GPT Header | `1` | `PASS` | Header CRC-32 `0xb5beacab` |
| Primary Partition Array | `2..33` | `PASS` | Array CRC-32 `0x7449f877` |
| Backup Partition Array | `131039..131070` | `PASS` | Array CRC-32 `0x7449f877` |
| Backup GPT Header | `131071` | `PASS` | Header CRC-32 `0x3bb2606e` |

## Verified GPT Partition Table (1 MiB Aligned)

| # | Label | Start LBA | End LBA | Sectors | Size (MiB) | Type GUID | Unique GUID |
|---:|---|---:|---:|---:|---:|---|---|
| 1 | `SEXOS-ESP` | `2048` | `71679` | `69632` | `34` | `c12a7328-f81f-11d2-ba4b-00a0c93ec93b` | `b7899079-b164-5968-9e87-203579bd43c7` |
| 2 | `SEXOS-SLOT-A` | `71680` | `88063` | `16384` | `8` | `9b91c936-d5fc-4508-a51f-2a5f03d9db88` | `772518e8-0d29-534d-9c25-f3eb3c7670ae` |
| 3 | `SEXOS-SLOT-B` | `88064` | `104447` | `16384` | `8` | `9b91c936-d5fc-4508-a51f-2a5f03d9db88` | `099ee5cb-b40c-540d-9720-ac49e2cb898b` |
| 4 | `SEXOS-LIVE-OVERLAY` | `104448` | `112639` | `8192` | `4` | `c4de67a4-ed02-466c-9ad5-3f38c3c476d6` | `f365a7e6-eef4-5f93-af58-6b1beb37be3d` |
| 5 | `SEXOS-VAULT` | `112640` | `129023` | `16384` | `8` | `c4de67a4-ed02-466c-9ad5-3f38c3c476d6` | `67709cec-8fbe-53ae-a01d-bd5709b9cae3` |

## FAT32 ESP Filesystem (`SEXOS-ESP`)

- **OEM Name:** `SEXOS1.0` | **Volume Label:** `SEXOS-ESP` | **FS Type:** `FAT32`
- **Geometry:** `512` B/sector, `1` sector(s)/cluster, `68528` clusters (`>= 65525` FAT32 minimum)
- **Tables:** `2` identical FATs (`536` sectors each), FSInfo at sector `1`, Backup VBR at sector `6`

### Verified `/EFI/BOOT/` Readback

| ESP Path | Size (B) | SHA-256 |
|---|---:|---|
| `/EFI/BOOT/BOOTX64.EFI` | `237568` | `e9071610898f6a40be55e0aa60226b2a31ba763daf494ab29affc0ceae17bb54` |
| `/EFI/BOOT/LIMINE.CFG` | `1461` | `4211ac22338620b080113b8d1f763d7e8049d47c65d3d76889b60d093c9e950c` |
| `/EFI/BOOT/MANIFEST.JSN` | `8033` | `cf58d88b1d42a7ef5cdd166fa49f75528a0e40013fdc80419efedc73ba7b5605` |

## Canonical SexOS Lifecycle Terminology

Verified across `/EFI/BOOT/LIMINE.CFG` with all 5 boot menu entries:
- Canonical verbs present: `graft`, `prune`, `hotswap`, `Reboot`.
- Zero non-canonical UI terminology.

## Reproducible Command

```bash
python3 scripts/build_uefi_disk_image.py \
  --compact-test-mib 64 \
  --output /tmp/sexos_w37_test.img \
  --verify \
  --report-out docs/perf/UEFI_DISK_IMAGE_REPORT.md
```
