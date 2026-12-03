# SexOS 1.0 UEFI Live-USB & Installer Image Pipeline

- **Release:** `1.0.0-rc1`
- **Image Artifact:** `sexos-1.0.0-rc1-uefi-live.img`
- **Manifest Schema:** `1.0.0`
- **Manifest SHA-256:** `6d6e2560a4351fc624eb53d0ab3e9751bf7e17eaadc8feffc45c80cc5943f4ec`
- **Disk GUID:** `a43a58c3-3e6d-545b-8158-7e0b2b3c2312`
- **Total Image Size:** `13570 MiB` (`27791360` sectors @ `512 B`, `1 MiB` LBA alignment)

## Canonical Lifecycle & UI Terms

All operator workflows and Live-USB prompts follow `docs/DESIGN_GUARDRAILS.md` §6:
- **graft**: commit SexOS from Live USB to an internal disk or add software.
- **prune**: remove grafted packages or extensions under Collar-scoped rights.
- **hotswap**: update the standby A/B slot (`SEXOS-SLOT-A` / `SEXOS-SLOT-B`) atomically.
- **Reboot**: cycle power cleanly into a verified slot or rollback slot.

## GPT Partition Layout (1 MiB Aligned)

| # | Label | Type | Filesystem | Size | Start LBA | End LBA | Sectors | Deterministic UUID |
|---|---|---|---|---:|---:|---:|---:|---|
| 1 | `SEXOS-ESP` | `uefi-system-partition` | `FAT32` | 256 MiB | `2048` | `526335` | `524288` | `b7899079-b164-5968-9e87-203579bd43c7` |
| 2 | `SEXOS-SLOT-A` | `hotswap-primary-root` | `sexfs-ro` | 4 GiB | `526336` | `8914943` | `8388608` | `772518e8-0d29-534d-9c25-f3eb3c7670ae` |
| 3 | `SEXOS-SLOT-B` | `hotswap-standby-root` | `sexfs-ro` | 4 GiB | `8914944` | `17303551` | `8388608` | `099ee5cb-b40c-540d-9720-ac49e2cb898b` |
| 4 | `SEXOS-LIVE-OVERLAY` | `live-ephemeral-overlay` | `sexfs-overlay` | 1 GiB | `17303552` | `19400703` | `2097152` | `f365a7e6-eef4-5f93-af58-6b1beb37be3d` |
| 5 | `SEXOS-VAULT` | `fde-user-data` | `sexvault-fde` | 4 GiB | `19400704` | `27789311` | `8388608` | `67709cec-8fbe-53ae-a01d-bd5709b9cae3` |

### Partition Invariants
- Every partition starts on an exact `1 MiB` (`2048`-sector) boundary with zero overlapping LBA ranges.
- `SEXOS-SLOT-A` and `SEXOS-SLOT-B` maintain strict A/B `hotswap` size parity (`4 GiB` / `8,388,608` sectors each).
- `SEXOS-ESP` (`256 MiB` FAT32, bootable) carries Limine UEFI loaders, `/EFI/BOOT/LIMINE.CFG`, and the Ed25519 trust anchor.
- `SEXOS-LIVE-OVERLAY` (`1 GiB`) isolates ephemeral try-before-install state so host disks stay untouched until `graft`.
- `SEXOS-VAULT` uses `FDE` with `Argon2id` KDF (`XChaCha20-Poly1305`) and expands to fill the target disk on `graft`.

## UEFI Boot Menu Entries

- **Bootloader:** Limine UEFI (`/EFI/SEXOS/BOOTX64.EFI`, fallback `/EFI/BOOT/BOOTX64.EFI`)
- **Menu Path:** `/EFI/BOOT/LIMINE.CFG` (marker `# SexOS boot menu`, timeout `5s`)

| # | Menu Title | Target Partition | Command Line |
|---|---|---|---|
| 1 | SexOS 1.0 Live (Try Before Install) | `SEXOS-SLOT-A` | `mode=live slot=A overlay=ephemeral` |
| 2 | SexOS 1.0 Install to Disk | `SEXOS-SLOT-A` | `mode=graft slot=A overlay=ephemeral` |
| 3 | SexOS 1.0 Hotswap Slot A | `SEXOS-SLOT-A` | `mode=installed slot=A hotswap=primary` |
| 4 | SexOS 1.0 Hotswap Slot B (Rollback) | `SEXOS-SLOT-B` | `mode=installed slot=B hotswap=rollback` |
| 5 | SexOS 1.0 Safe Recovery | `SEXOS-SLOT-A` | `mode=recovery safe iommu=off` |

## Boot Asset SHA-256 Manifest

| Asset | Role | ESP Target | Size (B) | SHA-256 |
|---|---|---|---:|---|
| `BOOTX64.EFI` | `uefi-x86_64-loader` | `/EFI/BOOT/BOOTX64.EFI` | `237568` | `e9071610898f6a40be55e0aa60226b2a31ba763daf494ab29affc0ceae17bb54` |
| `BOOTAA64.EFI` | `uefi-aarch64-loader` | `/EFI/BOOT/BOOTAA64.EFI` | `217088` | `fa587f35d0f2333cba30c99a2c5c9788f6c4d374de609322f990b8fb99d51456` |
| `limine.cfg` | `limine-boot-config-template` | `/EFI/BOOT/LIMINE.CFG` | `10085` | `061393c3a672cae86995b4e5b13ccd7fbdd3015841d5985a7ec48a8d22abf5eb` |
| `limine-bios.sys` | `limine-fallback-stage` | `/EFI/SEXOS/LIMINE-BIOS.SYS` | `204772` | `66f02e013fe044f3a954cb72474c29796f6541d990019c23269068100044f556` |
| `keys/release.pub` | `ed25519-trust-anchor` | `/EFI/SEXOS/RELEASE.PUB` | `102` | `49b4a336ffbd1ffbb3415db60472d20411e209195d8ae14c5b04cbda5f5df1b0` |
| `sexos_build_spec.toml` | `build-specification` | `/EFI/SEXOS/BUILD_SPEC.TOML` | `37396` | `9e0afff43dcad044e7db75105479967c22b84601c711b310a7dbfdb9937fd3ae` |
| `sexos_contract.toml` | `runtime-contract` | `/EFI/SEXOS/CONTRACT.TOML` | `26884` | `093f260760273d6f40a0bab6330ea7f9d95f744a4d8a7464fb92241e10740df4` |

## Ed25519 Release Trust Anchor & Signature Schema

- **Algorithm:** `Ed25519`
- **Trust Anchor:** `keys/release.pub`
- **Public Key (hex):** `5cb46e5ceac5cd1e85ccea2c2f740c3709da3b500e241959353525f51a3bd13d`
- **Public Key SHA-256:** `e16c04ed5cb8943e2f6ac444524c29c58759d304b694ebc6ce4c928f5529c5fd`
- **Signed Payload Field:** `manifest_sha256`
- **Detached Signature Target:** `docs/perf/LIVE_ISO_MANIFEST.json.sig` (`ed25519-detached-hex-128`)
- **Signing Status:** `offline-release-key-required`

## Reproducible Generation & Verification

```bash
python3 scripts/build_live_iso_manifest.py \
  --json-out docs/perf/LIVE_ISO_MANIFEST.json \
  --markdown-out docs/perf/LIVE_ISO_PIPELINE.md \
  --verify
```
