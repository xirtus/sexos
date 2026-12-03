#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Deterministic, reproducible UEFI Bootable Live-USB / Installer Image Manifest
and GPT Partition Layout generator & verifier for SexOS 1.0.

Aligns with:
- `crates/sex-disk/src/gpt.rs` (canonical SexOS GPT type GUIDs and 1 MiB alignment)
- `crates/sex-disk/src/install.rs` (Limine UEFI ESP paths and A/B slot layout)
- `keys/release.pub` (Ed25519 release trust anchor)
- `docs/DESIGN_GUARDRAILS.md` §6 (canonical SexOS UI terms: graft, prune, hotswap, Reboot)
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
import uuid
from pathlib import Path
from typing import Any

SCHEMA_VERSION = "1.0.0"
DEFAULT_RELEASE_VERSION = "1.0.0-rc1"

SECTOR_SIZE_BYTES = 512
MIB_BYTES = 1024 * 1024
ALIGNMENT_MIB = 1
ALIGNMENT_SECTORS = (ALIGNMENT_MIB * MIB_BYTES) // SECTOR_SIZE_BYTES  # 2048 sectors
BACKUP_GPT_RESERVED_SECTORS = ALIGNMENT_SECTORS  # 1 MiB tail for backup GPT + alignment

# Deterministic UUIDv5 namespace for SexOS Live-ISO 1.0 GPT identifiers.
SEXOS_ISO_UUID_NAMESPACE = uuid.UUID("7f3b9c1e-4a28-5d6f-9c81-5e7805100001")

# Canonical GPT partition type GUIDs from crates/sex-disk/src/gpt.rs.
GPT_TYPE_ESP = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"
GPT_TYPE_SEXOS_BOOT = "9b91c936-d5fc-4508-a51f-2a5f03d9db88"
GPT_TYPE_SEXOS_DATA = "c4de67a4-ed02-466c-9ad5-3f38c3c476d6"

REQUIRED_PARTITION_LABELS = (
    "SEXOS-ESP",
    "SEXOS-SLOT-A",
    "SEXOS-SLOT-B",
    "SEXOS-LIVE-OVERLAY",
    "SEXOS-VAULT",
)

REQUIRED_BOOT_MENU_TITLES = (
    "SexOS 1.0 Live (Try Before Install)",
    "SexOS 1.0 Install to Disk",
    "SexOS 1.0 Hotswap Slot A",
    "SexOS 1.0 Hotswap Slot B (Rollback)",
    "SexOS 1.0 Safe Recovery",
)

# Required checked-in boot assets and configuration files hashed into the manifest.
REQUIRED_BOOT_ASSETS: tuple[dict[str, str], ...] = (
    {
        "path": "BOOTX64.EFI",
        "role": "uefi-x86_64-loader",
        "esp_target": "/EFI/BOOT/BOOTX64.EFI",
    },
    {
        "path": "BOOTAA64.EFI",
        "role": "uefi-aarch64-loader",
        "esp_target": "/EFI/BOOT/BOOTAA64.EFI",
    },
    {
        "path": "limine.cfg",
        "role": "limine-boot-config-template",
        "esp_target": "/EFI/BOOT/LIMINE.CFG",
    },
    {
        "path": "limine-bios.sys",
        "role": "limine-fallback-stage",
        "esp_target": "/EFI/SEXOS/LIMINE-BIOS.SYS",
    },
    {
        "path": "keys/release.pub",
        "role": "ed25519-trust-anchor",
        "esp_target": "/EFI/SEXOS/RELEASE.PUB",
    },
    {
        "path": "sexos_build_spec.toml",
        "role": "build-specification",
        "esp_target": "/EFI/SEXOS/BUILD_SPEC.TOML",
    },
    {
        "path": "sexos_contract.toml",
        "role": "runtime-contract",
        "esp_target": "/EFI/SEXOS/CONTRACT.TOML",
    },
)

# Canonical UI naming guardrails matching scripts/tests/test_ui_naming_guardrails.py.
BANNED_UI_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("sudo", re.compile(r"\bsudo\b", re.IGNORECASE)),
    ("uid 0", re.compile(r"\buid\s*0\b", re.IGNORECASE)),
    ("hotwire", re.compile(r"\bhotwir(?:e|ed|ing)\b", re.IGNORECASE)),
    ("inject", re.compile(r"\binject(?:ed|ing|ion|s)?\b", re.IGNORECASE)),
)

CANONICAL_UI_TERMS = ("graft", "prune", "hotswap", "Reboot")

UUID_RE = re.compile(
    r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"
)
SHA256_HEX_RE = re.compile(r"^[0-9a-f]{64}$")


def deterministic_uuid(name: str) -> str:
    """Return a reproducible lowercase RFC 4122 UUIDv5 string for `name`."""
    return str(uuid.uuid5(SEXOS_ISO_UUID_NAMESPACE, name))


def sha256_file(path: Path) -> tuple[str, int]:
    """Return `(sha256_hex, size_bytes)` for `path`."""
    h = hashlib.sha256()
    total = 0
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(65536)
            if not chunk:
                break
            h.update(chunk)
            total += len(chunk)
    return h.hexdigest(), total


def parse_ed25519_public_key(key_path: Path) -> str:
    """Extract the 64-hex-char Ed25519 public key from `keys/release.pub`."""
    for raw_line in key_path.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        if SHA256_HEX_RE.match(line.lower()):
            return line.lower()
    raise ValueError(f"No valid 64-hex-char Ed25519 public key found in {key_path}")


def canonical_manifest_digest(manifest: dict[str, Any]) -> str:
    """Compute a deterministic SHA-256 digest over the manifest body (excluding `manifest_sha256`)."""
    body = {k: v for k, v in manifest.items() if k != "manifest_sha256"}
    encoded = json.dumps(body, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode(
        "utf-8"
    )
    return hashlib.sha256(encoded).hexdigest()


def build_partition_layout(release_version: str) -> dict[str, Any]:
    """Build the 1 MiB-aligned GPT partition table specification."""
    specs = [
        {
            "index": 1,
            "label": "SEXOS-ESP",
            "role": "uefi-system-partition",
            "type_guid": GPT_TYPE_ESP,
            "filesystem": "FAT32",
            "size_mib": 256,
            "bootable": True,
            "read_only": False,
            "verified": True,
            "ephemeral": False,
            "expandable": False,
            "slot": None,
            "encryption": None,
            "flags": ["esp", "bootable"],
            "description": "FAT32 UEFI System Partition hosting Limine loader, menu, and trust anchor.",
        },
        {
            "index": 2,
            "label": "SEXOS-SLOT-A",
            "role": "hotswap-primary-root",
            "type_guid": GPT_TYPE_SEXOS_BOOT,
            "filesystem": "sexfs-ro",
            "size_mib": 4096,
            "bootable": False,
            "read_only": True,
            "verified": True,
            "ephemeral": False,
            "expandable": False,
            "slot": "A",
            "encryption": None,
            "flags": ["read-only", "verified", "hotswap-slot-a"],
            "description": "A/B hotswap primary root image (4 GiB read-only verified).",
        },
        {
            "index": 3,
            "label": "SEXOS-SLOT-B",
            "role": "hotswap-standby-root",
            "type_guid": GPT_TYPE_SEXOS_BOOT,
            "filesystem": "sexfs-ro",
            "size_mib": 4096,
            "bootable": False,
            "read_only": True,
            "verified": True,
            "ephemeral": False,
            "expandable": False,
            "slot": "B",
            "encryption": None,
            "flags": ["read-only", "verified", "hotswap-slot-b", "rollback"],
            "description": "A/B hotswap standby and rollback root image (4 GiB parity with Slot A).",
        },
        {
            "index": 4,
            "label": "SEXOS-LIVE-OVERLAY",
            "role": "live-ephemeral-overlay",
            "type_guid": GPT_TYPE_SEXOS_DATA,
            "filesystem": "sexfs-overlay",
            "size_mib": 1024,
            "bootable": False,
            "read_only": False,
            "verified": False,
            "ephemeral": True,
            "expandable": False,
            "slot": None,
            "encryption": None,
            "flags": ["ephemeral", "live-overlay"],
            "description": "Ephemeral 1 GiB try-before-install overlay for live USB sessions.",
        },
        {
            "index": 5,
            "label": "SEXOS-VAULT",
            "role": "fde-user-data",
            "type_guid": GPT_TYPE_SEXOS_DATA,
            "filesystem": "sexvault-fde",
            "size_mib": 4096,
            "bootable": False,
            "read_only": False,
            "verified": False,
            "ephemeral": False,
            "expandable": True,
            "slot": None,
            "encryption": {
                "scheme": "FDE",
                "kdf": "Argon2id",
                "cipher": "XChaCha20-Poly1305",
            },
            "flags": ["fde", "argon2id", "expandable"],
            "description": "FDE Argon2id user data partition; expands to fill target disk on graft.",
        },
    ]

    first_usable_lba = ALIGNMENT_SECTORS
    cursor_lba = first_usable_lba
    partitions: list[dict[str, Any]] = []

    for spec in specs:
        size_bytes = spec["size_mib"] * MIB_BYTES
        sector_count = size_bytes // SECTOR_SIZE_BYTES
        start_lba = cursor_lba
        end_lba = start_lba + sector_count - 1
        cursor_lba = end_lba + 1

        part = dict(spec)
        part["uuid"] = deterministic_uuid(f"sexos:{release_version}:part:{spec['label']}")
        part["size_bytes"] = size_bytes
        part["start_lba"] = start_lba
        part["end_lba"] = end_lba
        part["sector_count"] = sector_count
        partitions.append(part)

    last_usable_lba = cursor_lba - 1
    total_sectors = cursor_lba + BACKUP_GPT_RESERVED_SECTORS
    total_bytes = total_sectors * SECTOR_SIZE_BYTES

    return {
        "scheme": "GPT",
        "disk_guid": deterministic_uuid(f"sexos:{release_version}:disk:live-iso"),
        "sector_size_bytes": SECTOR_SIZE_BYTES,
        "alignment_mib": ALIGNMENT_MIB,
        "alignment_sectors": ALIGNMENT_SECTORS,
        "first_usable_lba": first_usable_lba,
        "last_usable_lba": last_usable_lba,
        "backup_gpt_lba": total_sectors - 1,
        "total_sectors": total_sectors,
        "total_bytes": total_bytes,
        "total_mib": total_bytes // MIB_BYTES,
        "partitions": partitions,
    }


def build_uefi_boot_menu(partitions: list[dict[str, Any]]) -> dict[str, Any]:
    """Build deterministic Limine UEFI boot menu entries aligned to the GPT layout."""
    by_label = {p["label"]: p for p in partitions}
    slot_a_uuid = by_label["SEXOS-SLOT-A"]["uuid"]
    slot_b_uuid = by_label["SEXOS-SLOT-B"]["uuid"]
    overlay_uuid = by_label["SEXOS-LIVE-OVERLAY"]["uuid"]

    entries = [
        {
            "id": "live-try",
            "title": "SexOS 1.0 Live (Try Before Install)",
            "protocol": "limine",
            "target_partition": "SEXOS-SLOT-A",
            "target_uuid": slot_a_uuid,
            "overlay_partition": "SEXOS-LIVE-OVERLAY",
            "overlay_uuid": overlay_uuid,
            "kernel_path": f"guid://{slot_a_uuid}/sexos-kernel",
            "cmdline": "mode=live slot=A overlay=ephemeral",
            "default": True,
            "description": "Boot verified Slot A with ephemeral 1 GiB overlay; no disk writes until you graft.",
        },
        {
            "id": "install-to-disk",
            "title": "SexOS 1.0 Install to Disk",
            "protocol": "limine",
            "target_partition": "SEXOS-SLOT-A",
            "target_uuid": slot_a_uuid,
            "overlay_partition": "SEXOS-LIVE-OVERLAY",
            "overlay_uuid": overlay_uuid,
            "kernel_path": f"guid://{slot_a_uuid}/sexos-kernel",
            "cmdline": "mode=graft slot=A overlay=ephemeral",
            "default": False,
            "description": "Launch the SexOS disk graft workflow to partition, copy A/B slots, and expand SEXOS-VAULT.",
        },
        {
            "id": "hotswap-slot-a",
            "title": "SexOS 1.0 Hotswap Slot A",
            "protocol": "limine",
            "target_partition": "SEXOS-SLOT-A",
            "target_uuid": slot_a_uuid,
            "overlay_partition": None,
            "overlay_uuid": None,
            "kernel_path": f"guid://{slot_a_uuid}/sexos-kernel",
            "cmdline": "mode=installed slot=A hotswap=primary",
            "default": False,
            "description": "Boot primary read-only verified A/B hotswap Slot A.",
        },
        {
            "id": "hotswap-slot-b",
            "title": "SexOS 1.0 Hotswap Slot B (Rollback)",
            "protocol": "limine",
            "target_partition": "SEXOS-SLOT-B",
            "target_uuid": slot_b_uuid,
            "overlay_partition": None,
            "overlay_uuid": None,
            "kernel_path": f"guid://{slot_b_uuid}/sexos-kernel",
            "cmdline": "mode=installed slot=B hotswap=rollback",
            "default": False,
            "description": "Boot standby A/B hotswap Slot B for instant rollback after Reboot.",
        },
        {
            "id": "safe-recovery",
            "title": "SexOS 1.0 Safe Recovery",
            "protocol": "limine",
            "target_partition": "SEXOS-SLOT-A",
            "target_uuid": slot_a_uuid,
            "overlay_partition": None,
            "overlay_uuid": None,
            "kernel_path": f"guid://{slot_a_uuid}/sexos-kernel",
            "cmdline": "mode=recovery safe iommu=off",
            "default": False,
            "description": "Conservative hardware recovery entry (safe start, IOMMU off) to repair, prune, or Reboot.",
        },
    ]

    return {
        "bootloader": "Limine UEFI",
        "menu_path": "/EFI/BOOT/LIMINE.CFG",
        "loader_path": "/EFI/SEXOS/BOOTX64.EFI",
        "fallback_loader_path": "/EFI/BOOT/BOOTX64.EFI",
        "menu_marker": "# SexOS boot menu",
        "timeout_seconds": 5,
        "entries": entries,
    }


def build_boot_assets(repo_root: Path) -> list[dict[str, Any]]:
    """Hash all required checked-in boot assets and configurations with SHA-256."""
    assets: list[dict[str, Any]] = []
    for spec in REQUIRED_BOOT_ASSETS:
        full_path = repo_root / spec["path"]
        if not full_path.is_file():
            raise FileNotFoundError(f"Required boot asset missing: {full_path}")
        digest, size_bytes = sha256_file(full_path)
        assets.append(
            {
                "path": spec["path"],
                "role": spec["role"],
                "esp_target": spec["esp_target"],
                "size_bytes": size_bytes,
                "sha256": digest,
            }
        )
    return assets


def build_signature_metadata(repo_root: Path) -> dict[str, Any]:
    """Build Ed25519 release signature metadata referencing `keys/release.pub`."""
    key_rel = "keys/release.pub"
    key_path = repo_root / key_rel
    if not key_path.is_file():
        raise FileNotFoundError(f"Ed25519 trust anchor missing: {key_path}")
    pubkey_hex = parse_ed25519_public_key(key_path)
    pubkey_sha256 = hashlib.sha256(bytes.fromhex(pubkey_hex)).hexdigest()
    return {
        "algorithm": "Ed25519",
        "trust_anchor_path": key_rel,
        "public_key_hex": pubkey_hex,
        "public_key_sha256": pubkey_sha256,
        "signed_payload_field": "manifest_sha256",
        "signature_format": "ed25519-detached-hex-128",
        "detached_signature_path": "docs/perf/LIVE_ISO_MANIFEST.json.sig",
        "release_signing_status": "offline-release-key-required",
    }


def build_manifest(
    repo_root: Path,
    release_version: str = DEFAULT_RELEASE_VERSION,
) -> dict[str, Any]:
    """Generate the complete deterministic SexOS Live-ISO manifest dictionary."""
    gpt = build_partition_layout(release_version)
    boot_menu = build_uefi_boot_menu(gpt["partitions"])
    boot_assets = build_boot_assets(repo_root)
    signature = build_signature_metadata(repo_root)

    manifest: dict[str, Any] = {
        "schema_version": SCHEMA_VERSION,
        "image_name": f"sexos-{release_version}-uefi-live.img",
        "release_version": release_version,
        "deterministic": True,
        "reproducible_policy": {
            "uuid_derivation": "UUIDv5(SEXOS_ISO_UUID_NAMESPACE, deterministic-label)",
            "timestamps": "omitted-for-bit-reproducibility",
            "checksum_algorithm": "SHA-256",
        },
        "canonical_ui_lifecycle": {
            "install_verb": "graft",
            "remove_verb": "prune",
            "upgrade_verb": "hotswap",
            "power_cycle_verb": "Reboot",
            "summary": (
                "Boot Live USB to test SexOS, graft to disk for A/B hotswap slots, "
                "prune unwanted packages via Collar-scoped rights, and Reboot cleanly."
            ),
        },
        "gpt": gpt,
        "uefi_boot_menu": boot_menu,
        "boot_assets": boot_assets,
        "signature": signature,
    }
    manifest["manifest_sha256"] = canonical_manifest_digest(manifest)
    return manifest


def find_banned_ui_terms(text: str) -> list[str]:
    """Return any DESIGN_GUARDRAILS §6 banned UI terms found in `text`."""
    hits: list[str] = []
    for label, pattern in BANNED_UI_PATTERNS:
        if pattern.search(text):
            hits.append(label)
    return hits


def verify_manifest(
    manifest: dict[str, Any],
    repo_root: Path | None = None,
    verify_files: bool = True,
) -> list[str]:
    """Strictly validate a Live-ISO manifest. Returns a list of error strings (empty = PASS)."""
    errors: list[str] = []

    required_top = (
        "schema_version",
        "image_name",
        "release_version",
        "canonical_ui_lifecycle",
        "gpt",
        "uefi_boot_menu",
        "boot_assets",
        "signature",
        "manifest_sha256",
    )
    for key in required_top:
        if key not in manifest:
            errors.append(f"Missing required top-level key: {key}")
    if errors:
        return errors

    # 1. Canonical UI terms & zero banned terms across the entire serialized manifest.
    serialized = json.dumps(manifest, sort_keys=True, ensure_ascii=True)
    for banned in find_banned_ui_terms(serialized):
        errors.append(f"Banned UI term `{banned}` found in manifest")
    for required_term in CANONICAL_UI_TERMS:
        if required_term not in serialized:
            errors.append(f"Missing canonical SexOS UI term `{required_term}` in manifest")

    # 2. GPT alignment, non-overlap, UUID uniqueness, and A/B slot parity.
    gpt = manifest["gpt"]
    sector_size = gpt.get("sector_size_bytes")
    align_mib = gpt.get("alignment_mib")
    align_sectors = gpt.get("alignment_sectors")
    first_usable = gpt.get("first_usable_lba")
    last_usable = gpt.get("last_usable_lba")
    total_sectors = gpt.get("total_sectors")

    if sector_size != SECTOR_SIZE_BYTES:
        errors.append(f"Expected sector_size_bytes={SECTOR_SIZE_BYTES}, got {sector_size}")
    if align_mib != ALIGNMENT_MIB or align_sectors != ALIGNMENT_SECTORS:
        errors.append(
            f"Expected 1 MiB ({ALIGNMENT_SECTORS} sectors) alignment, "
            f"got {align_mib} MiB ({align_sectors} sectors)"
        )
    if not isinstance(gpt.get("disk_guid"), str) or not UUID_RE.match(gpt["disk_guid"]):
        errors.append(f"Invalid disk_guid: {gpt.get('disk_guid')!r}")

    partitions = gpt.get("partitions", [])
    if not isinstance(partitions, list) or len(partitions) != len(REQUIRED_PARTITION_LABELS):
        errors.append(
            f"Expected {len(REQUIRED_PARTITION_LABELS)} partitions, got {len(partitions)}"
        )
    else:
        labels = tuple(p.get("label") for p in partitions)
        if labels != REQUIRED_PARTITION_LABELS:
            errors.append(
                f"Partition labels/order mismatch: expected {REQUIRED_PARTITION_LABELS}, got {labels}"
            )

    seen_uuids: set[str] = set()
    by_label: dict[str, dict[str, Any]] = {}
    ranges: list[tuple[int, int, str]] = []

    for part in partitions:
        label = str(part.get("label", "<unknown>"))
        by_label[label] = part

        p_uuid = part.get("uuid")
        if not isinstance(p_uuid, str) or not UUID_RE.match(p_uuid):
            errors.append(f"Partition {label} has invalid UUID: {p_uuid!r}")
        elif p_uuid in seen_uuids:
            errors.append(f"Duplicate partition UUID {p_uuid} on {label}")
        else:
            seen_uuids.add(p_uuid)

        t_guid = part.get("type_guid")
        if not isinstance(t_guid, str) or not UUID_RE.match(t_guid):
            errors.append(f"Partition {label} has invalid type_guid: {t_guid!r}")

        start_lba = part.get("start_lba")
        end_lba = part.get("end_lba")
        sector_count = part.get("sector_count")
        size_bytes = part.get("size_bytes")
        size_mib = part.get("size_mib")

        if not all(isinstance(v, int) for v in (start_lba, end_lba, sector_count, size_bytes, size_mib)):
            errors.append(f"Partition {label} has non-integer geometry fields")
            continue

        if sector_count <= 0:
            errors.append(f"Partition {label} has non-positive sector_count={sector_count}")
        if start_lba % ALIGNMENT_SECTORS != 0:
            errors.append(
                f"Partition {label} start_lba={start_lba} is not 1 MiB ({ALIGNMENT_SECTORS}-sector) aligned"
            )
        if sector_count % ALIGNMENT_SECTORS != 0:
            errors.append(
                f"Partition {label} sector_count={sector_count} is not a 1 MiB multiple"
            )
        if end_lba != start_lba + sector_count - 1:
            errors.append(
                f"Partition {label} end_lba={end_lba} != start_lba + sector_count - 1 "
                f"({start_lba + sector_count - 1})"
            )
        if size_bytes != sector_count * SECTOR_SIZE_BYTES:
            errors.append(
                f"Partition {label} size_bytes={size_bytes} != sector_count * {SECTOR_SIZE_BYTES}"
            )
        if size_mib * MIB_BYTES != size_bytes:
            errors.append(f"Partition {label} size_mib={size_mib} inconsistent with size_bytes={size_bytes}")
        if isinstance(first_usable, int) and start_lba < first_usable:
            errors.append(f"Partition {label} start_lba={start_lba} precedes first_usable_lba={first_usable}")
        if isinstance(last_usable, int) and end_lba > last_usable:
            errors.append(f"Partition {label} end_lba={end_lba} exceeds last_usable_lba={last_usable}")

        ranges.append((start_lba, end_lba, label))

    # Non-overlap check across all partitions (independent of array order).
    ranges.sort(key=lambda item: (item[0], item[1]))
    for idx in range(1, len(ranges)):
        prev_start, prev_end, prev_label = ranges[idx - 1]
        curr_start, curr_end, curr_label = ranges[idx]
        if curr_start <= prev_end:
            errors.append(
                f"Overlapping LBA ranges: {prev_label} [{prev_start}..{prev_end}] "
                f"overlaps {curr_label} [{curr_start}..{curr_end}]"
            )

    if isinstance(total_sectors, int) and isinstance(last_usable, int):
        if total_sectors <= last_usable:
            errors.append(f"total_sectors={total_sectors} must exceed last_usable_lba={last_usable}")

    # Specific partition invariants.
    esp = by_label.get("SEXOS-ESP")
    if esp:
        if esp.get("filesystem") != "FAT32" or esp.get("size_mib") != 256 or not esp.get("bootable"):
            errors.append("SEXOS-ESP must be FAT32, 256 MiB, and bootable")

    slot_a = by_label.get("SEXOS-SLOT-A")
    slot_b = by_label.get("SEXOS-SLOT-B")
    if slot_a and slot_b:
        if (
            slot_a.get("size_bytes") != slot_b.get("size_bytes")
            or slot_a.get("sector_count") != slot_b.get("sector_count")
            or slot_a.get("size_mib") != slot_b.get("size_mib")
        ):
            errors.append(
                f"A/B slot parity mismatch: SEXOS-SLOT-A ({slot_a.get('size_bytes')} B) "
                f"!= SEXOS-SLOT-B ({slot_b.get('size_bytes')} B)"
            )
        if not (slot_a.get("read_only") and slot_a.get("verified")):
            errors.append("SEXOS-SLOT-A must be read-only and verified")

    overlay = by_label.get("SEXOS-LIVE-OVERLAY")
    if overlay and (overlay.get("size_mib") != 1024 or not overlay.get("ephemeral")):
        errors.append("SEXOS-LIVE-OVERLAY must be 1 GiB (1024 MiB) and ephemeral")

    vault = by_label.get("SEXOS-VAULT")
    if vault:
        enc = vault.get("encryption") or {}
        if not vault.get("expandable") or enc.get("kdf") != "Argon2id" or enc.get("scheme") != "FDE":
            errors.append("SEXOS-VAULT must be expandable with FDE Argon2id encryption")

    # 3. UEFI boot menu checks.
    menu = manifest["uefi_boot_menu"]
    entries = menu.get("entries", [])
    titles = tuple(e.get("title") for e in entries)
    if titles != REQUIRED_BOOT_MENU_TITLES:
        errors.append(
            f"UEFI boot menu titles mismatch: expected {REQUIRED_BOOT_MENU_TITLES}, got {titles}"
        )
    for entry in entries:
        target = entry.get("target_partition")
        if target not in by_label:
            errors.append(f"Boot entry {entry.get('title')!r} references unknown partition {target!r}")
        elif entry.get("target_uuid") != by_label[target].get("uuid"):
            errors.append(
                f"Boot entry {entry.get('title')!r} target_uuid does not match {target} UUID"
            )

    # 4. Ed25519 signature metadata checks.
    sig = manifest["signature"]
    if sig.get("algorithm") != "Ed25519":
        errors.append(f"Expected Ed25519 signature algorithm, got {sig.get('algorithm')!r}")
    pubkey_hex = sig.get("public_key_hex", "")
    if not isinstance(pubkey_hex, str) or not SHA256_HEX_RE.match(pubkey_hex):
        errors.append("Invalid Ed25519 public_key_hex in signature metadata")
    elif repo_root is not None and verify_files:
        anchor_path = repo_root / str(sig.get("trust_anchor_path", ""))
        if not anchor_path.is_file():
            errors.append(f"Trust anchor file missing: {anchor_path}")
        else:
            expected_key = parse_ed25519_public_key(anchor_path)
            if pubkey_hex != expected_key:
                errors.append(
                    f"Signature public_key_hex does not match {sig.get('trust_anchor_path')}"
                )

    # 5. Boot asset SHA-256 verification.
    assets = manifest["boot_assets"]
    expected_asset_paths = {spec["path"] for spec in REQUIRED_BOOT_ASSETS}
    actual_asset_paths = {a.get("path") for a in assets}
    missing_assets = sorted(expected_asset_paths - actual_asset_paths)
    if missing_assets:
        errors.append(f"Missing required boot assets in manifest: {missing_assets}")

    for asset in assets:
        digest = asset.get("sha256", "")
        size_bytes = asset.get("size_bytes", -1)
        rel_path = asset.get("path", "<unknown>")
        if not isinstance(digest, str) or not SHA256_HEX_RE.match(digest):
            errors.append(f"Asset {rel_path} has invalid sha256: {digest!r}")
        if not isinstance(size_bytes, int) or size_bytes <= 0:
            errors.append(f"Asset {rel_path} has invalid size_bytes: {size_bytes!r}")
        if repo_root is not None and verify_files:
            full_path = repo_root / rel_path
            if not full_path.is_file():
                errors.append(f"Asset file missing on disk: {rel_path}")
            else:
                disk_digest, disk_size = sha256_file(full_path)
                if disk_digest != digest:
                    errors.append(
                        f"Asset {rel_path} SHA-256 mismatch: manifest={digest}, disk={disk_digest}"
                    )
                if disk_size != size_bytes:
                    errors.append(
                        f"Asset {rel_path} size mismatch: manifest={size_bytes}, disk={disk_size}"
                    )

    # 6. Reproducible overall manifest SHA-256 verification.
    expected_manifest_sha = canonical_manifest_digest(manifest)
    actual_manifest_sha = manifest.get("manifest_sha256")
    if actual_manifest_sha != expected_manifest_sha:
        errors.append(
            f"manifest_sha256 mismatch: expected {expected_manifest_sha}, got {actual_manifest_sha}"
        )

    return errors


def render_markdown(manifest: dict[str, Any]) -> str:
    """Render the deterministic Markdown documentation for the Live-ISO pipeline."""
    gpt = manifest["gpt"]
    menu = manifest["uefi_boot_menu"]
    sig = manifest["signature"]
    assets = manifest["boot_assets"]

    lines: list[str] = [
        "# SexOS 1.0 UEFI Live-USB & Installer Image Pipeline",
        "",
        f"- **Release:** `{manifest['release_version']}`",
        f"- **Image Artifact:** `{manifest['image_name']}`",
        f"- **Manifest Schema:** `{manifest['schema_version']}`",
        f"- **Manifest SHA-256:** `{manifest['manifest_sha256']}`",
        f"- **Disk GUID:** `{gpt['disk_guid']}`",
        f"- **Total Image Size:** `{gpt['total_mib']} MiB` (`{gpt['total_sectors']}` sectors @ `{gpt['sector_size_bytes']} B`, `{gpt['alignment_mib']} MiB` LBA alignment)",
        "",
        "## Canonical Lifecycle & UI Terms",
        "",
        "All operator workflows and Live-USB prompts follow `docs/DESIGN_GUARDRAILS.md` §6:",
        "- **graft**: commit SexOS from Live USB to an internal disk or add software.",
        "- **prune**: remove grafted packages or extensions under Collar-scoped rights.",
        "- **hotswap**: update the standby A/B slot (`SEXOS-SLOT-A` / `SEXOS-SLOT-B`) atomically.",
        "- **Reboot**: cycle power cleanly into a verified slot or rollback slot.",
        "",
        "## GPT Partition Layout (1 MiB Aligned)",
        "",
        "| # | Label | Type | Filesystem | Size | Start LBA | End LBA | Sectors | Deterministic UUID |",
        "|---|---|---|---|---:|---:|---:|---:|---|",
    ]

    for p in gpt["partitions"]:
        size_str = f"{p['size_mib'] // 1024} GiB" if p["size_mib"] >= 1024 and p["size_mib"] % 1024 == 0 else f"{p['size_mib']} MiB"
        lines.append(
            f"| {p['index']} | `{p['label']}` | `{p['role']}` | `{p['filesystem']}` | "
            f"{size_str} | `{p['start_lba']}` | `{p['end_lba']}` | `{p['sector_count']}` | `{p['uuid']}` |"
        )

    lines.extend(
        [
            "",
            "### Partition Invariants",
            "- Every partition starts on an exact `1 MiB` (`2048`-sector) boundary with zero overlapping LBA ranges.",
            "- `SEXOS-SLOT-A` and `SEXOS-SLOT-B` maintain strict A/B `hotswap` size parity (`4 GiB` / `8,388,608` sectors each).",
            "- `SEXOS-ESP` (`256 MiB` FAT32, bootable) carries Limine UEFI loaders, `/EFI/BOOT/LIMINE.CFG`, and the Ed25519 trust anchor.",
            "- `SEXOS-LIVE-OVERLAY` (`1 GiB`) isolates ephemeral try-before-install state so host disks stay untouched until `graft`.",
            "- `SEXOS-VAULT` uses `FDE` with `Argon2id` KDF (`XChaCha20-Poly1305`) and expands to fill the target disk on `graft`.",
            "",
            "## UEFI Boot Menu Entries",
            "",
            f"- **Bootloader:** {menu['bootloader']} (`{menu['loader_path']}`, fallback `{menu['fallback_loader_path']}`)",
            f"- **Menu Path:** `{menu['menu_path']}` (marker `{menu['menu_marker']}`, timeout `{menu['timeout_seconds']}s`)",
            "",
            "| # | Menu Title | Target Partition | Command Line |",
            "|---|---|---|---|",
        ]
    )

    for idx, entry in enumerate(menu["entries"], start=1):
        lines.append(
            f"| {idx} | {entry['title']} | `{entry['target_partition']}` | `{entry['cmdline']}` |"
        )

    lines.extend(
        [
            "",
            "## Boot Asset SHA-256 Manifest",
            "",
            "| Asset | Role | ESP Target | Size (B) | SHA-256 |",
            "|---|---|---|---:|---|",
        ]
    )

    for asset in assets:
        lines.append(
            f"| `{asset['path']}` | `{asset['role']}` | `{asset['esp_target']}` | "
            f"`{asset['size_bytes']}` | `{asset['sha256']}` |"
        )

    lines.extend(
        [
            "",
            "## Ed25519 Release Trust Anchor & Signature Schema",
            "",
            f"- **Algorithm:** `{sig['algorithm']}`",
            f"- **Trust Anchor:** `{sig['trust_anchor_path']}`",
            f"- **Public Key (hex):** `{sig['public_key_hex']}`",
            f"- **Public Key SHA-256:** `{sig['public_key_sha256']}`",
            f"- **Signed Payload Field:** `{sig['signed_payload_field']}`",
            f"- **Detached Signature Target:** `{sig['detached_signature_path']}` (`{sig['signature_format']}`)",
            f"- **Signing Status:** `{sig['release_signing_status']}`",
            "",
            "## Reproducible Generation & Verification",
            "",
            "```bash",
            "python3 scripts/build_live_iso_manifest.py \\",
            "  --json-out docs/perf/LIVE_ISO_MANIFEST.json \\",
            "  --markdown-out docs/perf/LIVE_ISO_PIPELINE.md \\",
            "  --verify",
            "```",
            "",
        ]
    )

    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Generate and verify the deterministic SexOS 1.0 UEFI Live-ISO manifest."
    )
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
        help="Repository root containing boot assets and keys/release.pub.",
    )
    parser.add_argument(
        "--release-version",
        default=DEFAULT_RELEASE_VERSION,
        help=f"Release version tag (default: {DEFAULT_RELEASE_VERSION}).",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        help="Output path for LIVE_ISO_MANIFEST.json.",
    )
    parser.add_argument(
        "--markdown-out",
        type=Path,
        help="Output path for LIVE_ISO_PIPELINE.md.",
    )
    parser.add_argument(
        "--verify",
        action="store_true",
        help="Run strict manifest verification after generation (or on --verify-only).",
    )
    parser.add_argument(
        "--verify-only",
        type=Path,
        help="Verify an existing JSON manifest without regenerating.",
    )

    args = parser.parse_args(argv)
    repo_root = args.repo_root.resolve()

    if args.verify_only is not None:
        manifest = json.loads(args.verify_only.read_text(encoding="utf-8"))
        errors = verify_manifest(manifest, repo_root=repo_root, verify_files=True)
        if errors:
            for err in errors:
                print(f"VERIFY FAIL: {err}", file=sys.stderr)
            return 1
        print(f"VERIFY PASS: {args.verify_only} ({manifest['manifest_sha256']})")
        return 0

    manifest = build_manifest(repo_root=repo_root, release_version=args.release_version)

    if args.json_out is not None:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(
            json.dumps(manifest, indent=2, sort_keys=False) + "\n",
            encoding="utf-8",
        )

    if args.markdown_out is not None:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        md = render_markdown(manifest)
        md_banned = find_banned_ui_terms(md)
        if md_banned:
            print(f"VERIFY FAIL: banned UI terms in markdown: {md_banned}", file=sys.stderr)
            return 1
        args.markdown_out.write_text(md, encoding="utf-8")

    if args.verify:
        errors = verify_manifest(manifest, repo_root=repo_root, verify_files=True)
        if errors:
            for err in errors:
                print(f"VERIFY FAIL: {err}", file=sys.stderr)
            return 1
        print(
            f"VERIFY PASS: {manifest['image_name']} "
            f"({len(manifest['gpt']['partitions'])} GPT partitions, "
            f"{len(manifest['uefi_boot_menu']['entries'])} UEFI entries, "
            f"{len(manifest['boot_assets'])} SHA-256 assets, "
            f"manifest_sha256={manifest['manifest_sha256']})"
        )

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
