#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Pure-Python reproducible UEFI GPT + FAT32 ESP Disk Image Builder & Verifier for SexOS 1.0.

Builds a spec-compliant sparse GPT disk image from `docs/perf/LIVE_ISO_MANIFEST.json`
(or a compact CI test image via `--compact-test-mib`), including:
- LBA 0: Protective MBR (`0xEE` partition type, `0x55AA` boot signature)
- LBA 1 & Last LBA: Primary & Backup GPT Headers (`EFI PART`, revision `0x00010000`,
  exact IEEE CRC-32 over both header and partition entry array, alternating LBA pointers)
- LBA 2..33 & Backup: 128-entry GPT Partition Table with all 5 SexOS partitions
  (`SEXOS-ESP`, `SEXOS-SLOT-A`, `SEXOS-SLOT-B`, `SEXOS-LIVE-OVERLAY`, `SEXOS-VAULT`),
  UTF-16LE names, canonical Type GUIDs, and deterministic Unique GUIDs
- Real FAT32 ESP filesystem inside `SEXOS-ESP`: valid BPB, FSInfo, Backup Boot Sector,
  dual FAT tables, root directory + `EFI/BOOT/` containing `BOOTX64.EFI`, `LIMINE.CFG`
  (with all 5 SexOS boot entries), and `MANIFEST.JSN`

Also provides an independent `verify_uefi_disk_image()` parser that validates the raw
binary image on disk without trusting builder state.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import struct
import sys
import uuid
import zlib
from pathlib import Path
from typing import Any

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from build_live_iso_manifest import (  # noqa: E402
    ALIGNMENT_SECTORS,
    BACKUP_GPT_RESERVED_SECTORS,
    CANONICAL_UI_TERMS,
    GPT_TYPE_ESP,
    GPT_TYPE_SEXOS_BOOT,
    GPT_TYPE_SEXOS_DATA,
    MIB_BYTES,
    REQUIRED_BOOT_MENU_TITLES,
    REQUIRED_PARTITION_LABELS,
    SECTOR_SIZE_BYTES,
    find_banned_ui_terms,
)

GPT_SIGNATURE = b"EFI PART"
GPT_REVISION = 0x00010000
GPT_HEADER_SIZE = 92
GPT_NUM_ENTRIES = 128
GPT_ENTRY_SIZE = 128
GPT_ARRAY_BYTES = GPT_NUM_ENTRIES * GPT_ENTRY_SIZE  # 16,384 bytes (32 sectors)
GPT_ARRAY_SECTORS = GPT_ARRAY_BYTES // SECTOR_SIZE_BYTES  # 32

MBR_BOOT_SIGNATURE = b"\x55\xaa"
MBR_PROTECTIVE_TYPE = 0xEE

FAT32_MIN_CLUSTERS = 65525
FAT32_RESERVED_SECTORS = 32
FAT32_NUM_FATS = 2
FAT32_ROOT_CLUSTER = 2
FAT32_FSINFO_SECTOR = 1
FAT32_BACKUP_BOOT_SECTOR = 6
FAT32_EOC = 0x0FFFFFFF
FAT32_MASK = 0x0FFFFFFF

# Deterministic FAT date: 1980-01-01 (valid FAT epoch, zero time) for bit-reproducibility.
FAT_DETERMINISTIC_DATE = 0x0021
FAT_DETERMINISTIC_TIME = 0x0000

EXPECTED_PARTITION_TYPE_GUIDS: dict[str, str] = {
    "SEXOS-ESP": GPT_TYPE_ESP,
    "SEXOS-SLOT-A": GPT_TYPE_SEXOS_BOOT,
    "SEXOS-SLOT-B": GPT_TYPE_SEXOS_BOOT,
    "SEXOS-LIVE-OVERLAY": GPT_TYPE_SEXOS_DATA,
    "SEXOS-VAULT": GPT_TYPE_SEXOS_DATA,
}


def ieee_crc32(data: bytes) -> int:
    """Return unsigned 32-bit IEEE 802.3 CRC-32."""
    return zlib.crc32(data) & 0xFFFFFFFF


def sha256_bytes(data: bytes) -> str:
    """Return lowercase SHA-256 hex digest of `data`."""
    return hashlib.sha256(data).hexdigest()


def sha256_file_stream(path: Path) -> tuple[str, int]:
    """Stream SHA-256 and byte size of `path`."""
    h = hashlib.sha256()
    total = 0
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
            total += len(chunk)
    return h.hexdigest(), total


def guid_to_mixed_endian(guid_str: str) -> bytes:
    """Encode an RFC 4122 UUID string in UEFI/GPT mixed-endian 16-byte form."""
    return uuid.UUID(guid_str).bytes_le


def mixed_endian_to_guid(raw: bytes) -> str:
    """Decode a 16-byte UEFI/GPT mixed-endian GUID into lowercase UUID string."""
    return str(uuid.UUID(bytes_le=raw))


def compute_compact_gpt_layout(
    manifest: dict[str, Any],
    compact_test_mib: int,
) -> dict[str, Any]:
    """Scale partition sizes to fit `compact_test_mib` while preserving all SexOS invariants.

    Ensures:
    - 1 MiB (2048-sector) alignment for every partition
    - `SEXOS-ESP` >= 34 MiB so FAT32 has >= 65,525 clusters at 1 sector/cluster
    - Strict A/B slot parity (`SEXOS-SLOT-A` == `SEXOS-SLOT-B`)
    - Deterministic GUIDs preserved from `manifest`
    """
    if compact_test_mib < 40:
        raise ValueError(
            f"compact_test_mib must be >= 40 MiB to hold a spec-compliant FAT32 ESP + 4 partitions, "
            f"got {compact_test_mib}"
        )

    esp_mib = 34
    remaining_mib = compact_test_mib - 2 - esp_mib  # 1 MiB lead-in + 1 MiB backup GPT tail
    if remaining_mib < 4:
        raise ValueError(f"Insufficient usable space in compact_test_mib={compact_test_mib}")

    slot_mib = max(1, (remaining_mib * 2) // 7)
    overlay_mib = max(1, remaining_mib // 7)
    vault_mib = remaining_mib - (2 * slot_mib) - overlay_mib
    if vault_mib < 1:
        # Fallback for tight sizes (e.g. 40 MiB): 1 MiB each for the 4 non-ESP partitions.
        slot_mib = 1
        overlay_mib = 1
        vault_mib = remaining_mib - 3

    size_map = {
        "SEXOS-ESP": esp_mib,
        "SEXOS-SLOT-A": slot_mib,
        "SEXOS-SLOT-B": slot_mib,
        "SEXOS-LIVE-OVERLAY": overlay_mib,
        "SEXOS-VAULT": vault_mib,
    }

    src_gpt = manifest["gpt"]
    first_usable_lba = ALIGNMENT_SECTORS
    cursor_lba = first_usable_lba
    partitions: list[dict[str, Any]] = []

    for orig in src_gpt["partitions"]:
        label = orig["label"]
        size_mib = size_map[label]
        size_bytes = size_mib * MIB_BYTES
        sector_count = size_bytes // SECTOR_SIZE_BYTES
        start_lba = cursor_lba
        end_lba = start_lba + sector_count - 1
        cursor_lba = end_lba + 1

        part = dict(orig)
        part["size_mib"] = size_mib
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
        "disk_guid": src_gpt["disk_guid"],
        "sector_size_bytes": SECTOR_SIZE_BYTES,
        "alignment_mib": 1,
        "alignment_sectors": ALIGNMENT_SECTORS,
        "first_usable_lba": first_usable_lba,
        "last_usable_lba": last_usable_lba,
        "backup_gpt_lba": total_sectors - 1,
        "total_sectors": total_sectors,
        "total_bytes": total_bytes,
        "total_mib": total_bytes // MIB_BYTES,
        "partitions": partitions,
    }


def build_protective_mbr(total_sectors: int) -> bytes:
    """Build LBA 0 UEFI Protective MBR (512 bytes)."""
    mbr = bytearray(SECTOR_SIZE_BYTES)
    size_in_lba = min(total_sectors - 1, 0xFFFFFFFF)
    # Partition entry 1 at offset 446:
    # BootIndicator(B), StartCHS(3B), OSType(B), EndCHS(3B), StartLBA(I), SizeInLBA(I)
    entry = struct.pack(
        "<B3sB3sII",
        0x00,
        b"\x00\x02\x00",
        MBR_PROTECTIVE_TYPE,
        b"\xff\xff\xff",
        1,
        size_in_lba,
    )
    mbr[446:462] = entry
    mbr[510:512] = MBR_BOOT_SIGNATURE
    return bytes(mbr)


def build_gpt_partition_array(partitions: list[dict[str, Any]]) -> bytes:
    """Build the 128-entry (16,384-byte) GPT partition entry array."""
    if len(partitions) > GPT_NUM_ENTRIES:
        raise ValueError(f"Too many partitions: {len(partitions)} > {GPT_NUM_ENTRIES}")

    array = bytearray(GPT_ARRAY_BYTES)
    for idx, part in enumerate(partitions):
        type_guid_bytes = guid_to_mixed_endian(part["type_guid"])
        unique_guid_bytes = guid_to_mixed_endian(part["uuid"])
        start_lba = int(part["start_lba"])
        end_lba = int(part["end_lba"])

        attrs = 0
        if part.get("bootable"):
            attrs |= 1 << 0  # RequiredPartition / platform ESP
        if part.get("read_only"):
            attrs |= 1 << 60  # Read-only attribute bit

        name_utf16 = str(part["label"]).encode("utf-16le")
        if len(name_utf16) > 72:
            raise ValueError(f"Partition label too long for GPT UTF-16LE field: {part['label']!r}")
        name_padded = name_utf16.ljust(72, b"\x00")

        entry = struct.pack(
            "<16s16sQQQ72s",
            type_guid_bytes,
            unique_guid_bytes,
            start_lba,
            end_lba,
            attrs,
            name_padded,
        )
        offset = idx * GPT_ENTRY_SIZE
        array[offset : offset + GPT_ENTRY_SIZE] = entry

    return bytes(array)


def build_gpt_header(
    *,
    disk_guid: str,
    my_lba: int,
    alternate_lba: int,
    first_usable_lba: int,
    last_usable_lba: int,
    partition_entry_lba: int,
    partition_array_crc32: int,
) -> bytes:
    """Build a 512-byte Primary or Backup GPT Header with exact IEEE CRC-32."""
    disk_guid_bytes = guid_to_mixed_endian(disk_guid)

    header_no_crc = struct.pack(
        "<8sIIIIQQQQ16sQIII",
        GPT_SIGNATURE,
        GPT_REVISION,
        GPT_HEADER_SIZE,
        0,  # HeaderCRC32 placeholder
        0,  # Reserved
        my_lba,
        alternate_lba,
        first_usable_lba,
        last_usable_lba,
        disk_guid_bytes,
        partition_entry_lba,
        GPT_NUM_ENTRIES,
        GPT_ENTRY_SIZE,
        partition_array_crc32,
    )
    assert len(header_no_crc) == GPT_HEADER_SIZE
    header_crc = ieee_crc32(header_no_crc)

    header_with_crc = (
        header_no_crc[:16] + struct.pack("<I", header_crc) + header_no_crc[20:]
    )
    return header_with_crc.ljust(SECTOR_SIZE_BYTES, b"\x00")


def render_limine_cfg(manifest: dict[str, Any]) -> bytes:
    """Render deterministic `/EFI/BOOT/LIMINE.CFG` from the manifest boot menu."""
    menu = manifest["uefi_boot_menu"]
    lifecycle = manifest["canonical_ui_lifecycle"]
    lines: list[str] = [
        menu["menu_marker"],
        f"# Release: {manifest['release_version']}",
        f"# Lifecycle: {lifecycle['summary']}",
        f"TIMEOUT={menu['timeout_seconds']}",
        "SERIAL=yes",
        "",
    ]
    for entry in menu["entries"]:
        lines.append(f"# {entry['description']}")
        lines.append(f":{entry['title']}")
        lines.append(f"    PROTOCOL={entry['protocol']}")
        lines.append(f"    KERNEL_PATH={entry['kernel_path']}")
        lines.append(f"    CMDLINE={entry['cmdline']}")
        lines.append("")
    return ("\n".join(lines)).encode("utf-8")


def _encode_short_name(filename: str) -> bytes:
    """Encode an uppercase 8.3 FAT filename into 11 ASCII bytes."""
    if filename == ".":
        return b".          "
    if filename == "..":
        return b"..         "
    if "." in filename:
        stem, ext = filename.split(".", 1)
    else:
        stem, ext = filename, ""
    if len(stem) > 8 or len(ext) > 3:
        raise ValueError(f"Filename {filename!r} exceeds FAT 8.3 limits")
    return (stem.upper().ljust(8) + ext.upper().ljust(3)).encode("ascii")


def _decode_short_name(raw_11: bytes) -> str:
    """Decode an 11-byte FAT 8.3 name into a canonical filename string."""
    stem = raw_11[:8].decode("ascii", errors="replace").rstrip(" ")
    ext = raw_11[8:11].decode("ascii", errors="replace").rstrip(" ")
    return f"{stem}.{ext}" if ext else stem


def _pack_dir_entry(
    name_11: bytes,
    attr: int,
    first_cluster: int,
    file_size: int,
) -> bytes:
    """Pack a single 32-byte FAT32 directory entry with deterministic timestamps."""
    clus_hi = (first_cluster >> 16) & 0xFFFF
    clus_lo = first_cluster & 0xFFFF
    return struct.pack(
        "<11sBBBHHHHHHHI",
        name_11,
        attr,
        0,  # NTRes
        0,  # CrtTimeTenth
        FAT_DETERMINISTIC_TIME,
        FAT_DETERMINISTIC_DATE,
        FAT_DETERMINISTIC_DATE,
        clus_hi,
        FAT_DETERMINISTIC_TIME,
        FAT_DETERMINISTIC_DATE,
        clus_lo,
        file_size,
    )


def _compute_fat32_geometry(esp_sector_count: int) -> tuple[int, int, int, int]:
    """Return `(sectors_per_cluster, fat_size_sectors, data_start_sector, total_clusters)`."""
    # Use 4 sectors/cluster (2 KiB) for >= 128 MiB ESP, 1 sector/cluster (512 B) for compact ESP.
    spc = 4 if esp_sector_count >= 262144 else 1
    avail = esp_sector_count - FAT32_RESERVED_SECTORS
    fat_sz = (((avail // spc) + 2) * 4 + SECTOR_SIZE_BYTES - 1) // SECTOR_SIZE_BYTES
    for _ in range(8):
        data_sectors = avail - (FAT32_NUM_FATS * fat_sz)
        clusters = data_sectors // spc
        next_fat_sz = (((clusters + 2) * 4) + SECTOR_SIZE_BYTES - 1) // SECTOR_SIZE_BYTES
        if next_fat_sz == fat_sz:
            break
        fat_sz = next_fat_sz

    data_start_sector = FAT32_RESERVED_SECTORS + (FAT32_NUM_FATS * fat_sz)
    total_clusters = (esp_sector_count - data_start_sector) // spc
    if total_clusters < FAT32_MIN_CLUSTERS:
        raise ValueError(
            f"FAT32 requires >= {FAT32_MIN_CLUSTERS} clusters, got {total_clusters} "
            f"(esp_sector_count={esp_sector_count}, spc={spc})"
        )
    return spc, fat_sz, data_start_sector, total_clusters


def write_fat32_esp(
    fh: Any,
    *,
    esp_start_lba: int,
    esp_sector_count: int,
    esp_uuid: str,
    boot_files: dict[str, bytes],
) -> dict[str, Any]:
    """Write a complete, deterministic FAT32 filesystem into `SEXOS-ESP`.

    `boot_files` maps 8.3 uppercase filenames under `/EFI/BOOT/` to their raw bytes.
    Only allocated metadata and data clusters are written, keeping the image sparse.
    """
    spc, fat_sz, data_start_sector, total_clusters = _compute_fat32_geometry(esp_sector_count)
    cluster_size = spc * SECTOR_SIZE_BYTES
    esp_byte_offset = esp_start_lba * SECTOR_SIZE_BYTES

    # Allocate clusters starting at cluster 2 (root directory).
    # Cluster 2: `/` (root directory)
    # Cluster 3: `/EFI`
    # Cluster 4: `/EFI/BOOT`
    fat_entries: dict[int, int] = {
        0: 0x0FFFFFF8,
        1: FAT32_EOC,
        2: FAT32_EOC,
        3: FAT32_EOC,
        4: FAT32_EOC,
    }
    next_cluster = 5
    cluster_payloads: dict[int, bytes] = {}

    boot_dir_entries: list[bytes] = [
        _pack_dir_entry(_encode_short_name("."), 0x10, 4, 0),
        _pack_dir_entry(_encode_short_name(".."), 0x10, 3, 0),
    ]

    for fname in sorted(boot_files.keys()):
        data = boot_files[fname]
        file_size = len(data)
        if file_size == 0:
            first_clus = 0
        else:
            first_clus = next_cluster
            num_clus = (file_size + cluster_size - 1) // cluster_size
            for i in range(num_clus):
                cur = first_clus + i
                chunk = data[i * cluster_size : (i + 1) * cluster_size]
                cluster_payloads[cur] = chunk.ljust(cluster_size, b"\x00")
                fat_entries[cur] = (cur + 1) if (i + 1 < num_clus) else FAT32_EOC
            next_cluster = first_clus + num_clus

        boot_dir_entries.append(
            _pack_dir_entry(_encode_short_name(fname), 0x20, first_clus, file_size)
        )

    boot_dir_raw = b"".join(boot_dir_entries)
    if len(boot_dir_raw) > cluster_size:
        raise ValueError("EFI/BOOT directory exceeds single cluster capacity")
    cluster_payloads[4] = boot_dir_raw.ljust(cluster_size, b"\x00")

    efi_dir_raw = b"".join(
        [
            _pack_dir_entry(_encode_short_name("."), 0x10, 3, 0),
            _pack_dir_entry(_encode_short_name(".."), 0x10, 0, 0),
            _pack_dir_entry(_encode_short_name("BOOT"), 0x10, 4, 0),
        ]
    )
    cluster_payloads[3] = efi_dir_raw.ljust(cluster_size, b"\x00")

    root_dir_raw = b"".join(
        [
            _pack_dir_entry(b"SEXOS-ESP  ", 0x08, 0, 0),  # Volume label
            _pack_dir_entry(_encode_short_name("EFI"), 0x10, 3, 0),
        ]
    )
    cluster_payloads[2] = root_dir_raw.ljust(cluster_size, b"\x00")

    used_data_clusters = next_cluster - 2
    free_clusters = total_clusters - used_data_clusters

    # Deterministic Volume ID from the first 4 bytes of SEXOS-ESP UUID.
    vol_id = struct.unpack("<I", uuid.UUID(esp_uuid).bytes[:4])[0]

    # Build FAT32 Boot Sector (VBR).
    vbr = bytearray(SECTOR_SIZE_BYTES)
    struct.pack_into(
        "<3s8sHBHBHHBHHHII",
        vbr,
        0,
        b"\xeb\x58\x90",
        b"SEXOS1.0",
        SECTOR_SIZE_BYTES,
        spc,
        FAT32_RESERVED_SECTORS,
        FAT32_NUM_FATS,
        0,  # RootEntCnt
        0,  # TotSec16
        0xF8,  # Media
        0,  # FATSz16
        63,  # SecPerTrk
        255,  # NumHeads
        esp_start_lba,  # HiddSec
        esp_sector_count,  # TotSec32
    )
    struct.pack_into(
        "<IHHIHH12sBBBI11s8s",
        vbr,
        36,
        fat_sz,  # BPB_FATSz32
        0,  # BPB_ExtFlags
        0,  # BPB_FSVer
        FAT32_ROOT_CLUSTER,
        FAT32_FSINFO_SECTOR,
        FAT32_BACKUP_BOOT_SECTOR,
        b"\x00" * 12,
        0x80,  # BS_DrvNum
        0,  # BS_Reserved1
        0x29,  # BS_BootSig
        vol_id,
        b"SEXOS-ESP  ",
        b"FAT32   ",
    )
    vbr[510:512] = MBR_BOOT_SIGNATURE

    # Build FSInfo Sector.
    fsinfo = bytearray(SECTOR_SIZE_BYTES)
    struct.pack_into("<I", fsinfo, 0, 0x41615252)
    struct.pack_into("<III", fsinfo, 484, 0x61417272, free_clusters, next_cluster)
    struct.pack_into("<I", fsinfo, 508, 0xAA550000)

    # Write VBR (sector 0), FSInfo (sector 1), Backup VBR (sector 6), Backup FSInfo (sector 7).
    fh.seek(esp_byte_offset + 0 * SECTOR_SIZE_BYTES)
    fh.write(vbr)
    fh.seek(esp_byte_offset + FAT32_FSINFO_SECTOR * SECTOR_SIZE_BYTES)
    fh.write(fsinfo)
    fh.seek(esp_byte_offset + FAT32_BACKUP_BOOT_SECTOR * SECTOR_SIZE_BYTES)
    fh.write(vbr)
    fh.seek(esp_byte_offset + (FAT32_BACKUP_BOOT_SECTOR + 1) * SECTOR_SIZE_BYTES)
    fh.write(fsinfo)

    # Build the populated prefix of the FAT table and write to both FAT1 and FAT2.
    max_fat_index = max(fat_entries.keys())
    fat_populated_sectors = ((max_fat_index + 1) * 4 + SECTOR_SIZE_BYTES - 1) // SECTOR_SIZE_BYTES
    fat_buf = bytearray(fat_populated_sectors * SECTOR_SIZE_BYTES)
    for clus, val in fat_entries.items():
        struct.pack_into("<I", fat_buf, clus * 4, val)

    for fat_idx in range(FAT32_NUM_FATS):
        fat_sec = FAT32_RESERVED_SECTORS + fat_idx * fat_sz
        fh.seek(esp_byte_offset + fat_sec * SECTOR_SIZE_BYTES)
        fh.write(fat_buf)

    # Write allocated data clusters.
    for clus, payload in sorted(cluster_payloads.items()):
        rel_sec = data_start_sector + (clus - 2) * spc
        fh.seek(esp_byte_offset + rel_sec * SECTOR_SIZE_BYTES)
        fh.write(payload)

    return {
        "sectors_per_cluster": spc,
        "cluster_size_bytes": cluster_size,
        "reserved_sectors": FAT32_RESERVED_SECTORS,
        "num_fats": FAT32_NUM_FATS,
        "fat_size_sectors": fat_sz,
        "data_start_sector": data_start_sector,
        "total_clusters": total_clusters,
        "used_clusters": used_data_clusters,
        "free_clusters": free_clusters,
        "volume_id": f"0x{vol_id:08x}",
        "volume_label": "SEXOS-ESP",
        "files": {
            f"/EFI/BOOT/{k}": {"size_bytes": len(v), "sha256": sha256_bytes(v)}
            for k, v in sorted(boot_files.items())
        },
    }


def build_uefi_disk_image(
    *,
    manifest_path: Path,
    output_path: Path,
    repo_root: Path = REPO_ROOT,
    compact_test_mib: int | None = None,
) -> dict[str, Any]:
    """Build a reproducible UEFI GPT + FAT32 ESP disk image at `output_path`."""
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if compact_test_mib is not None:
        gpt = compute_compact_gpt_layout(manifest, compact_test_mib)
        mode = f"compact-{compact_test_mib}mib"
    else:
        gpt = manifest["gpt"]
        mode = "full-manifest"

    total_sectors = int(gpt["total_sectors"])
    total_bytes = int(gpt["total_bytes"])
    backup_gpt_lba = int(gpt["backup_gpt_lba"])
    partitions = gpt["partitions"]

    # Prepare boot payloads for /EFI/BOOT/.
    bootx64_path = repo_root / "BOOTX64.EFI"
    if not bootx64_path.is_file():
        raise FileNotFoundError(f"Required UEFI loader missing: {bootx64_path}")
    bootx64_bytes = bootx64_path.read_bytes()
    limine_cfg_bytes = render_limine_cfg(manifest)
    manifest_jsn_bytes = (
        json.dumps(manifest, sort_keys=True, separators=(",", ":"), ensure_ascii=True) + "\n"
    ).encode("utf-8")

    mbr_bytes = build_protective_mbr(total_sectors)
    part_array_bytes = build_gpt_partition_array(partitions)
    part_array_crc = ieee_crc32(part_array_bytes)

    primary_hdr = build_gpt_header(
        disk_guid=gpt["disk_guid"],
        my_lba=1,
        alternate_lba=backup_gpt_lba,
        first_usable_lba=int(gpt["first_usable_lba"]),
        last_usable_lba=int(gpt["last_usable_lba"]),
        partition_entry_lba=2,
        partition_array_crc32=part_array_crc,
    )
    backup_array_lba = backup_gpt_lba - GPT_ARRAY_SECTORS
    backup_hdr = build_gpt_header(
        disk_guid=gpt["disk_guid"],
        my_lba=backup_gpt_lba,
        alternate_lba=1,
        first_usable_lba=int(gpt["first_usable_lba"]),
        last_usable_lba=int(gpt["last_usable_lba"]),
        partition_entry_lba=backup_array_lba,
        partition_array_crc32=part_array_crc,
    )

    esp = next(p for p in partitions if p["label"] == "SEXOS-ESP")

    output_path.parent.mkdir(parents=True, exist_ok=True)
    with output_path.open("w+b") as fh:
        # Allocate sparse file of exact target length.
        fh.truncate(total_bytes)

        # LBA 0: Protective MBR.
        fh.seek(0)
        fh.write(mbr_bytes)

        # LBA 1: Primary GPT Header.
        fh.seek(1 * SECTOR_SIZE_BYTES)
        fh.write(primary_hdr)

        # LBA 2..33: Primary Partition Entry Array.
        fh.seek(2 * SECTOR_SIZE_BYTES)
        fh.write(part_array_bytes)

        # FAT32 ESP inside SEXOS-ESP.
        fat32_info = write_fat32_esp(
            fh,
            esp_start_lba=int(esp["start_lba"]),
            esp_sector_count=int(esp["sector_count"]),
            esp_uuid=esp["uuid"],
            boot_files={
                "BOOTX64.EFI": bootx64_bytes,
                "LIMINE.CFG": limine_cfg_bytes,
                "MANIFEST.JSN": manifest_jsn_bytes,
            },
        )

        # Backup Partition Entry Array & Backup GPT Header at end of disk.
        fh.seek(backup_array_lba * SECTOR_SIZE_BYTES)
        fh.write(part_array_bytes)
        fh.seek(backup_gpt_lba * SECTOR_SIZE_BYTES)
        fh.write(backup_hdr)
        fh.flush()

    image_sha256, actual_size = sha256_file_stream(output_path)
    primary_hdr_crc = struct.unpack_from("<I", primary_hdr, 16)[0]
    backup_hdr_crc = struct.unpack_from("<I", backup_hdr, 16)[0]

    return {
        "mode": mode,
        "output_path": str(output_path),
        "release_version": manifest["release_version"],
        "manifest_sha256": manifest["manifest_sha256"],
        "image_size_bytes": actual_size,
        "image_size_mib": actual_size // MIB_BYTES,
        "image_sha256": image_sha256,
        "gpt": gpt,
        "primary_header_crc32": f"0x{primary_hdr_crc:08x}",
        "backup_header_crc32": f"0x{backup_hdr_crc:08x}",
        "partition_array_crc32": f"0x{part_array_crc:08x}",
        "fat32": fat32_info,
    }


def _parse_gpt_header(raw_sector: bytes) -> dict[str, Any]:
    """Parse a 512-byte GPT header sector and recompute its IEEE CRC-32."""
    (
        sig,
        rev,
        hdr_size,
        stored_crc,
        reserved,
        my_lba,
        alt_lba,
        first_usable,
        last_usable,
        disk_guid_raw,
        part_entry_lba,
        num_entries,
        entry_size,
        part_array_crc,
    ) = struct.unpack_from("<8sIIIIQQQQ16sQIII", raw_sector, 0)

    hdr_bytes = bytearray(raw_sector[:GPT_HEADER_SIZE])
    hdr_bytes[16:20] = b"\x00\x00\x00\x00"
    computed_crc = ieee_crc32(bytes(hdr_bytes))

    return {
        "signature": sig,
        "revision": rev,
        "header_size": hdr_size,
        "stored_crc32": stored_crc,
        "computed_crc32": computed_crc,
        "crc_valid": stored_crc == computed_crc,
        "reserved": reserved,
        "my_lba": my_lba,
        "alternate_lba": alt_lba,
        "first_usable_lba": first_usable,
        "last_usable_lba": last_usable,
        "disk_guid": mixed_endian_to_guid(disk_guid_raw),
        "partition_entry_lba": part_entry_lba,
        "num_entries": num_entries,
        "entry_size": entry_size,
        "partition_array_crc32": part_array_crc,
    }


def _parse_gpt_entries(raw_array: bytes) -> list[dict[str, Any]]:
    """Parse non-empty entries from a 128-entry GPT partition array."""
    entries: list[dict[str, Any]] = []
    zero_guid = b"\x00" * 16
    for idx in range(GPT_NUM_ENTRIES):
        off = idx * GPT_ENTRY_SIZE
        (
            type_raw,
            unique_raw,
            start_lba,
            end_lba,
            attrs,
            name_raw,
        ) = struct.unpack_from("<16s16sQQQ72s", raw_array, off)
        if type_raw == zero_guid:
            continue
        label = name_raw.decode("utf-16le", errors="replace").split("\x00", 1)[0]
        entries.append(
            {
                "index": idx + 1,
                "label": label,
                "type_guid": mixed_endian_to_guid(type_raw),
                "uuid": mixed_endian_to_guid(unique_raw),
                "start_lba": start_lba,
                "end_lba": end_lba,
                "sector_count": (end_lba - start_lba + 1) if end_lba >= start_lba else 0,
                "attributes": attrs,
            }
        )
    return entries


def _fat32_read_cluster_chain(
    fh: Any,
    *,
    esp_byte_offset: int,
    fat_offset_bytes: int,
    data_start_sector: int,
    spc: int,
    start_cluster: int,
    max_clusters: int = 8192,
) -> bytes:
    """Follow a FAT32 cluster chain from FAT1 and return the concatenated cluster bytes."""
    cluster_size = spc * SECTOR_SIZE_BYTES
    chunks: list[bytes] = []
    cur = start_cluster
    seen: set[int] = set()

    while 2 <= cur < 0x0FFFFFF8:
        if cur in seen:
            raise ValueError(f"FAT32 cluster loop detected at cluster {cur}")
        if len(seen) >= max_clusters:
            raise ValueError(f"FAT32 cluster chain exceeded safety limit ({max_clusters})")
        seen.add(cur)

        rel_sec = data_start_sector + (cur - 2) * spc
        fh.seek(esp_byte_offset + rel_sec * SECTOR_SIZE_BYTES)
        chunks.append(fh.read(cluster_size))

        fh.seek(fat_offset_bytes + cur * 4)
        next_val = struct.unpack("<I", fh.read(4))[0] & FAT32_MASK
        cur = next_val

    return b"".join(chunks)


def _fat32_parse_dir(dir_bytes: bytes) -> dict[str, dict[str, Any]]:
    """Parse 32-byte FAT32 directory entries into `{filename: metadata}`."""
    result: dict[str, dict[str, Any]] = {}
    for off in range(0, len(dir_bytes), 32):
        entry = dir_bytes[off : off + 32]
        if len(entry) < 32 or entry[0] == 0x00:
            break
        if entry[0] == 0xE5:
            continue
        attr = entry[11]
        if attr == 0x0F or (attr & 0x08):
            continue  # Skip LFN or volume label
        name = _decode_short_name(entry[0:11])
        clus_hi = struct.unpack_from("<H", entry, 20)[0]
        clus_lo = struct.unpack_from("<H", entry, 26)[0]
        first_cluster = (clus_hi << 16) | clus_lo
        file_size = struct.unpack_from("<I", entry, 28)[0]
        result[name] = {
            "attr": attr,
            "is_dir": bool(attr & 0x10),
            "first_cluster": first_cluster,
            "size_bytes": file_size,
        }
    return result


def verify_uefi_disk_image(
    image_path: Path,
    *,
    repo_root: Path | None = REPO_ROOT,
) -> dict[str, Any]:
    """Independently parse and verify a SexOS UEFI GPT + FAT32 ESP disk image.

    Returns a structured verification report dictionary with `ok` (bool) and `errors` (list[str]).
    """
    errors: list[str] = []
    report: dict[str, Any] = {
        "image_path": str(image_path),
        "ok": False,
        "errors": errors,
        "mbr": {},
        "primary_gpt": {},
        "backup_gpt": {},
        "partitions": [],
        "fat32": {},
        "esp_files": {},
    }

    if not image_path.is_file():
        errors.append(f"Disk image not found: {image_path}")
        return report

    file_size = image_path.stat().st_size
    if file_size < 68 * SECTOR_SIZE_BYTES or file_size % SECTOR_SIZE_BYTES != 0:
        errors.append(
            f"Invalid disk image size {file_size} bytes (must be a 512-byte multiple >= 68 sectors)"
        )
        return report

    total_sectors = file_size // SECTOR_SIZE_BYTES
    last_lba = total_sectors - 1
    report["total_bytes"] = file_size
    report["total_sectors"] = total_sectors

    with image_path.open("rb") as fh:
        # 1. Protective MBR (LBA 0).
        fh.seek(0)
        mbr = fh.read(SECTOR_SIZE_BYTES)
        mbr_sig = mbr[510:512]
        boot_ind, _, os_type, _, start_lba, size_lba = struct.unpack_from("<B3sB3sII", mbr, 446)
        expected_mbr_size = min(total_sectors - 1, 0xFFFFFFFF)
        report["mbr"] = {
            "boot_signature": mbr_sig.hex(),
            "partition_type": f"0x{os_type:02x}",
            "starting_lba": start_lba,
            "size_in_lba": size_lba,
        }
        if mbr_sig != MBR_BOOT_SIGNATURE:
            errors.append(f"Protective MBR invalid boot signature: 0x{mbr_sig.hex()} (expected 55aa)")
        if os_type != MBR_PROTECTIVE_TYPE:
            errors.append(f"Protective MBR partition 1 type is 0x{os_type:02x} (expected 0xee)")
        if start_lba != 1:
            errors.append(f"Protective MBR StartingLBA is {start_lba} (expected 1)")
        if size_lba != expected_mbr_size:
            errors.append(
                f"Protective MBR SizeInLBA is {size_lba} (expected {expected_mbr_size})"
            )

        # 2. Primary GPT Header (LBA 1) & Backup GPT Header (Last LBA).
        fh.seek(1 * SECTOR_SIZE_BYTES)
        primary_hdr = _parse_gpt_header(fh.read(SECTOR_SIZE_BYTES))
        fh.seek(last_lba * SECTOR_SIZE_BYTES)
        backup_hdr = _parse_gpt_header(fh.read(SECTOR_SIZE_BYTES))

        report["primary_gpt"] = {
            "disk_guid": primary_hdr["disk_guid"],
            "my_lba": primary_hdr["my_lba"],
            "alternate_lba": primary_hdr["alternate_lba"],
            "first_usable_lba": primary_hdr["first_usable_lba"],
            "last_usable_lba": primary_hdr["last_usable_lba"],
            "partition_entry_lba": primary_hdr["partition_entry_lba"],
            "header_crc32": f"0x{primary_hdr['stored_crc32']:08x}",
            "crc_valid": primary_hdr["crc_valid"],
            "partition_array_crc32": f"0x{primary_hdr['partition_array_crc32']:08x}",
        }
        report["backup_gpt"] = {
            "disk_guid": backup_hdr["disk_guid"],
            "my_lba": backup_hdr["my_lba"],
            "alternate_lba": backup_hdr["alternate_lba"],
            "first_usable_lba": backup_hdr["first_usable_lba"],
            "last_usable_lba": backup_hdr["last_usable_lba"],
            "partition_entry_lba": backup_hdr["partition_entry_lba"],
            "header_crc32": f"0x{backup_hdr['stored_crc32']:08x}",
            "crc_valid": backup_hdr["crc_valid"],
            "partition_array_crc32": f"0x{backup_hdr['partition_array_crc32']:08x}",
        }

        for role, hdr, exp_my, exp_alt, exp_entry_lba in (
            ("Primary", primary_hdr, 1, last_lba, 2),
            ("Backup", backup_hdr, last_lba, 1, last_lba - GPT_ARRAY_SECTORS),
        ):
            if hdr["signature"] != GPT_SIGNATURE:
                errors.append(f"{role} GPT header invalid signature: {hdr['signature']!r}")
            if hdr["revision"] != GPT_REVISION:
                errors.append(f"{role} GPT header invalid revision: 0x{hdr['revision']:08x}")
            if hdr["header_size"] != GPT_HEADER_SIZE:
                errors.append(f"{role} GPT header invalid size: {hdr['header_size']}")
            if not hdr["crc_valid"]:
                errors.append(
                    f"{role} GPT header CRC-32 mismatch: stored=0x{hdr['stored_crc32']:08x}, "
                    f"computed=0x{hdr['computed_crc32']:08x}"
                )
            if hdr["my_lba"] != exp_my:
                errors.append(f"{role} GPT MyLBA={hdr['my_lba']} (expected {exp_my})")
            if hdr["alternate_lba"] != exp_alt:
                errors.append(
                    f"{role} GPT AlternateLBA={hdr['alternate_lba']} (expected {exp_alt})"
                )
            if hdr["partition_entry_lba"] != exp_entry_lba:
                errors.append(
                    f"{role} GPT PartitionEntryLBA={hdr['partition_entry_lba']} "
                    f"(expected {exp_entry_lba})"
                )
            if hdr["num_entries"] != GPT_NUM_ENTRIES or hdr["entry_size"] != GPT_ENTRY_SIZE:
                errors.append(
                    f"{role} GPT entry geometry mismatch: "
                    f"{hdr['num_entries']}x{hdr['entry_size']}B"
                )

        if primary_hdr["disk_guid"] != backup_hdr["disk_guid"]:
            errors.append("Primary and Backup GPT DiskGUID mismatch")
        if primary_hdr["partition_array_crc32"] != backup_hdr["partition_array_crc32"]:
            errors.append("Primary and Backup GPT PartitionEntryArrayCRC32 mismatch")

        # 3. Primary & Backup Partition Entry Arrays.
        fh.seek(2 * SECTOR_SIZE_BYTES)
        primary_array = fh.read(GPT_ARRAY_BYTES)
        fh.seek((last_lba - GPT_ARRAY_SECTORS) * SECTOR_SIZE_BYTES)
        backup_array = fh.read(GPT_ARRAY_BYTES)

        primary_array_crc = ieee_crc32(primary_array)
        backup_array_crc = ieee_crc32(backup_array)

        if primary_array_crc != primary_hdr["partition_array_crc32"]:
            errors.append(
                f"Primary GPT partition array CRC-32 mismatch: "
                f"header=0x{primary_hdr['partition_array_crc32']:08x}, "
                f"computed=0x{primary_array_crc:08x}"
            )
        if backup_array_crc != backup_hdr["partition_array_crc32"]:
            errors.append(
                f"Backup GPT partition array CRC-32 mismatch: "
                f"header=0x{backup_hdr['partition_array_crc32']:08x}, "
                f"computed=0x{backup_array_crc:08x}"
            )
        if primary_array != backup_array:
            errors.append("Primary and Backup GPT partition entry arrays differ byte-for-byte")

        partitions = _parse_gpt_entries(primary_array)
        report["partitions"] = partitions

        labels = tuple(p["label"] for p in partitions)
        if labels != REQUIRED_PARTITION_LABELS:
            errors.append(
                f"GPT partition labels mismatch: expected {REQUIRED_PARTITION_LABELS}, got {labels}"
            )

        seen_uuids: set[str] = set()
        ranges: list[tuple[int, int, str]] = []
        by_label: dict[str, dict[str, Any]] = {}
        first_usable = primary_hdr["first_usable_lba"]
        last_usable = primary_hdr["last_usable_lba"]

        for p in partitions:
            label = p["label"]
            by_label[label] = p
            if p["uuid"] in seen_uuids:
                errors.append(f"Duplicate partition Unique GUID on {label}: {p['uuid']}")
            seen_uuids.add(p["uuid"])

            expected_type = EXPECTED_PARTITION_TYPE_GUIDS.get(label)
            if expected_type and p["type_guid"] != expected_type:
                errors.append(
                    f"Partition {label} Type GUID {p['type_guid']} != expected {expected_type}"
                )
            if p["start_lba"] % ALIGNMENT_SECTORS != 0:
                errors.append(
                    f"Partition {label} start_lba={p['start_lba']} is not 1 MiB aligned"
                )
            if p["sector_count"] <= 0 or p["sector_count"] % ALIGNMENT_SECTORS != 0:
                errors.append(
                    f"Partition {label} sector_count={p['sector_count']} is not a positive 1 MiB multiple"
                )
            if p["start_lba"] < first_usable or p["end_lba"] > last_usable:
                errors.append(
                    f"Partition {label} [{p['start_lba']}..{p['end_lba']}] outside usable range "
                    f"[{first_usable}..{last_usable}]"
                )
            ranges.append((p["start_lba"], p["end_lba"], label))

        ranges.sort()
        for i in range(1, len(ranges)):
            p_start, p_end, p_lbl = ranges[i - 1]
            c_start, c_end, c_lbl = ranges[i]
            if c_start <= p_end:
                errors.append(
                    f"Overlapping partitions: {p_lbl} [{p_start}..{p_end}] and {c_lbl} [{c_start}..{c_end}]"
                )

        slot_a = by_label.get("SEXOS-SLOT-A")
        slot_b = by_label.get("SEXOS-SLOT-B")
        if slot_a and slot_b and slot_a["sector_count"] != slot_b["sector_count"]:
            errors.append(
                f"A/B slot parity mismatch: SEXOS-SLOT-A ({slot_a['sector_count']} sectors) "
                f"!= SEXOS-SLOT-B ({slot_b['sector_count']} sectors)"
            )

        # 4. FAT32 ESP Verification & File Readback.
        esp = by_label.get("SEXOS-ESP")
        if esp is None:
            errors.append("Missing SEXOS-ESP partition; cannot verify FAT32 filesystem")
        else:
            esp_offset = esp["start_lba"] * SECTOR_SIZE_BYTES
            fh.seek(esp_offset)
            vbr = fh.read(SECTOR_SIZE_BYTES)

            (
                jmp_boot,
                oem_name,
                byts_per_sec,
                sec_per_clus,
                rsvd_sec_cnt,
                num_fats,
                root_ent_cnt,
                tot_sec16,
                media,
                fat_sz16,
                _sec_per_trk,
                _num_heads,
                hidd_sec,
                tot_sec32,
            ) = struct.unpack_from("<3s8sHBHBHHBHHHII", vbr, 0)
            (
                fat_sz32,
                _ext_flags,
                _fs_ver,
                root_clus,
                fsinfo_sec,
                bk_boot_sec,
            ) = struct.unpack_from("<IHHIHH", vbr, 36)
            vol_label = vbr[71:82].decode("ascii", errors="replace").rstrip(" ")
            fs_type = vbr[82:90].decode("ascii", errors="replace")

            data_start_sec = rsvd_sec_cnt + num_fats * fat_sz32
            total_clusters = (
                (tot_sec32 - data_start_sec) // sec_per_clus if sec_per_clus > 0 else 0
            )
            report["fat32"] = {
                "oem_name": oem_name.decode("ascii", errors="replace"),
                "bytes_per_sector": byts_per_sec,
                "sectors_per_cluster": sec_per_clus,
                "reserved_sectors": rsvd_sec_cnt,
                "num_fats": num_fats,
                "fat_size_sectors": fat_sz32,
                "root_cluster": root_clus,
                "fsinfo_sector": fsinfo_sec,
                "backup_boot_sector": bk_boot_sec,
                "total_sectors": tot_sec32,
                "total_clusters": total_clusters,
                "volume_label": vol_label,
                "fs_type": fs_type.strip(),
            }

            if vbr[510:512] != MBR_BOOT_SIGNATURE:
                errors.append("FAT32 VBR missing 0x55AA boot signature")
            if byts_per_sec != SECTOR_SIZE_BYTES:
                errors.append(f"FAT32 BPB_BytsPerSec={byts_per_sec} (expected 512)")
            if num_fats != 2:
                errors.append(f"FAT32 BPB_NumFATs={num_fats} (expected 2)")
            if root_ent_cnt != 0 or tot_sec16 != 0 or fat_sz16 != 0:
                errors.append("FAT32 BPB non-zero legacy FAT12/16 fields")
            if fs_type != "FAT32   ":
                errors.append(f"FAT32 BS_FilSysType={fs_type!r} (expected 'FAT32   ')")
            if tot_sec32 != esp["sector_count"]:
                errors.append(
                    f"FAT32 BPB_TotSec32={tot_sec32} != SEXOS-ESP sector_count={esp['sector_count']}"
                )
            if total_clusters < FAT32_MIN_CLUSTERS:
                errors.append(
                    f"FAT32 cluster count {total_clusters} < {FAT32_MIN_CLUSTERS} minimum"
                )

            # Verify Backup Boot Sector matches VBR.
            fh.seek(esp_offset + bk_boot_sec * SECTOR_SIZE_BYTES)
            bk_vbr = fh.read(SECTOR_SIZE_BYTES)
            if bk_vbr != vbr:
                errors.append("FAT32 Backup Boot Sector does not match Primary VBR")

            # Verify FSInfo signatures.
            fh.seek(esp_offset + fsinfo_sec * SECTOR_SIZE_BYTES)
            fsinfo = fh.read(SECTOR_SIZE_BYTES)
            lead_sig = struct.unpack_from("<I", fsinfo, 0)[0]
            struc_sig = struct.unpack_from("<I", fsinfo, 484)[0]
            trail_sig = struct.unpack_from("<I", fsinfo, 508)[0]
            if (lead_sig, struc_sig, trail_sig) != (0x41615252, 0x61417272, 0xAA550000):
                errors.append("FAT32 FSInfo signatures invalid")

            # Verify FAT1 and FAT2 are identical.
            fat1_off = esp_offset + rsvd_sec_cnt * SECTOR_SIZE_BYTES
            fat2_off = esp_offset + (rsvd_sec_cnt + fat_sz32) * SECTOR_SIZE_BYTES
            fat_byte_len = fat_sz32 * SECTOR_SIZE_BYTES
            fh.seek(fat1_off)
            fat1_bytes = fh.read(fat_byte_len)
            fh.seek(fat2_off)
            fat2_bytes = fh.read(fat_byte_len)
            if fat1_bytes != fat2_bytes:
                errors.append("FAT32 FAT1 and FAT2 tables diverge")

            # Walk `/` -> `EFI` -> `BOOT` and read back files.
            try:
                root_raw = _fat32_read_cluster_chain(
                    fh,
                    esp_byte_offset=esp_offset,
                    fat_offset_bytes=fat1_off,
                    data_start_sector=data_start_sec,
                    spc=sec_per_clus,
                    start_cluster=root_clus,
                )
                root_entries = _fat32_parse_dir(root_raw)
                if "EFI" not in root_entries or not root_entries["EFI"]["is_dir"]:
                    errors.append("FAT32 ESP missing /EFI directory")
                else:
                    efi_raw = _fat32_read_cluster_chain(
                        fh,
                        esp_byte_offset=esp_offset,
                        fat_offset_bytes=fat1_off,
                        data_start_sector=data_start_sec,
                        spc=sec_per_clus,
                        start_cluster=root_entries["EFI"]["first_cluster"],
                    )
                    efi_entries = _fat32_parse_dir(efi_raw)
                    if "BOOT" not in efi_entries or not efi_entries["BOOT"]["is_dir"]:
                        errors.append("FAT32 ESP missing /EFI/BOOT directory")
                    else:
                        boot_raw = _fat32_read_cluster_chain(
                            fh,
                            esp_byte_offset=esp_offset,
                            fat_offset_bytes=fat1_off,
                            data_start_sector=data_start_sec,
                            spc=sec_per_clus,
                            start_cluster=efi_entries["BOOT"]["first_cluster"],
                        )
                        boot_entries = _fat32_parse_dir(boot_raw)

                        for req_name in ("BOOTX64.EFI", "LIMINE.CFG", "MANIFEST.JSN"):
                            if req_name not in boot_entries:
                                errors.append(f"FAT32 ESP missing /EFI/BOOT/{req_name}")
                                continue
                            meta = boot_entries[req_name]
                            raw_file = _fat32_read_cluster_chain(
                                fh,
                                esp_byte_offset=esp_offset,
                                fat_offset_bytes=fat1_off,
                                data_start_sector=data_start_sec,
                                spc=sec_per_clus,
                                start_cluster=meta["first_cluster"],
                            )[: meta["size_bytes"]]
                            report["esp_files"][f"/EFI/BOOT/{req_name}"] = {
                                "size_bytes": len(raw_file),
                                "sha256": sha256_bytes(raw_file),
                            }

                            if req_name == "BOOTX64.EFI":
                                if not raw_file.startswith(b"MZ"):
                                    errors.append("BOOTX64.EFI readback missing PE/COFF MZ header")
                                if repo_root is not None:
                                    ref_loader = repo_root / "BOOTX64.EFI"
                                    if ref_loader.is_file():
                                        ref_bytes = ref_loader.read_bytes()
                                        if raw_file != ref_bytes:
                                            errors.append(
                                                "BOOTX64.EFI readback does not match repository BOOTX64.EFI"
                                            )
                            elif req_name == "LIMINE.CFG":
                                cfg_text = raw_file.decode("utf-8", errors="replace")
                                report["limine_cfg_text"] = cfg_text
                                if "# SexOS boot menu" not in cfg_text:
                                    errors.append("LIMINE.CFG missing `# SexOS boot menu` marker")
                                for title in REQUIRED_BOOT_MENU_TITLES:
                                    if f":{title}" not in cfg_text:
                                        errors.append(f"LIMINE.CFG missing boot entry `:{title}`")
                                for banned in find_banned_ui_terms(cfg_text):
                                    errors.append(f"LIMINE.CFG contains banned UI term `{banned}`")
                                for term in CANONICAL_UI_TERMS:
                                    if term not in cfg_text:
                                        errors.append(
                                            f"LIMINE.CFG missing canonical SexOS UI term `{term}`"
                                        )
                            elif req_name == "MANIFEST.JSN":
                                try:
                                    parsed_manifest = json.loads(raw_file.decode("utf-8"))
                                    if "manifest_sha256" not in parsed_manifest:
                                        errors.append("MANIFEST.JSN missing manifest_sha256 field")
                                except json.JSONDecodeError as exc:
                                    errors.append(f"MANIFEST.JSN invalid JSON: {exc}")
            except Exception as exc:  # noqa: BLE001
                errors.append(f"FAT32 directory/file traversal failed: {exc}")

    report["ok"] = len(errors) == 0
    return report


def render_report_markdown(
    build_info: dict[str, Any],
    verify_info: dict[str, Any],
) -> str:
    """Render a deterministic Markdown verification report for the generated disk image."""
    gpt = build_info["gpt"]
    fat = verify_info["fat32"]
    lines: list[str] = [
        "# SexOS 1.0 UEFI GPT + FAT32 ESP Disk Image Report",
        "",
        f"- **Release:** `{build_info['release_version']}`",
        f"- **Build Mode:** `{build_info['mode']}`",
        f"- **Verification Status:** `{'PASS' if verify_info['ok'] else 'FAIL'}`",
        f"- **Image Size:** `{build_info['image_size_mib']} MiB` (`{build_info['image_size_bytes']}` bytes / `{gpt['total_sectors']}` sectors @ 512 B)",
        f"- **Image SHA-256:** `{build_info['image_sha256']}`",
        f"- **Manifest SHA-256:** `{build_info['manifest_sha256']}`",
        f"- **Disk GUID:** `{gpt['disk_guid']}`",
        "",
        "## Protective MBR & Dual GPT Checksums",
        "",
        "| Structure | LBA | Verification | Checksum / Signature |",
        "|---|---:|---|---|",
        f"| Protective MBR | `0` | `PASS` | type `{verify_info['mbr']['partition_type']}`, sig `0x{verify_info['mbr']['boot_signature']}` |",
        f"| Primary GPT Header | `1` | `{'PASS' if verify_info['primary_gpt']['crc_valid'] else 'FAIL'}` | Header CRC-32 `{verify_info['primary_gpt']['header_crc32']}` |",
        f"| Primary Partition Array | `2..33` | `PASS` | Array CRC-32 `{verify_info['primary_gpt']['partition_array_crc32']}` |",
        f"| Backup Partition Array | `{gpt['backup_gpt_lba'] - 32}..{gpt['backup_gpt_lba'] - 1}` | `PASS` | Array CRC-32 `{verify_info['backup_gpt']['partition_array_crc32']}` |",
        f"| Backup GPT Header | `{gpt['backup_gpt_lba']}` | `{'PASS' if verify_info['backup_gpt']['crc_valid'] else 'FAIL'}` | Header CRC-32 `{verify_info['backup_gpt']['header_crc32']}` |",
        "",
        "## Verified GPT Partition Table (1 MiB Aligned)",
        "",
        "| # | Label | Start LBA | End LBA | Sectors | Size (MiB) | Type GUID | Unique GUID |",
        "|---:|---|---:|---:|---:|---:|---|---|",
    ]

    for p in verify_info["partitions"]:
        size_mib = (p["sector_count"] * SECTOR_SIZE_BYTES) // MIB_BYTES
        lines.append(
            f"| {p['index']} | `{p['label']}` | `{p['start_lba']}` | `{p['end_lba']}` | "
            f"`{p['sector_count']}` | `{size_mib}` | `{p['type_guid']}` | `{p['uuid']}` |"
        )

    lines.extend(
        [
            "",
            "## FAT32 ESP Filesystem (`SEXOS-ESP`)",
            "",
            f"- **OEM Name:** `{fat['oem_name']}` | **Volume Label:** `{fat['volume_label']}` | **FS Type:** `{fat['fs_type']}`",
            f"- **Geometry:** `{fat['bytes_per_sector']}` B/sector, `{fat['sectors_per_cluster']}` sector(s)/cluster, `{fat['total_clusters']}` clusters (`>= 65525` FAT32 minimum)",
            f"- **Tables:** `{fat['num_fats']}` identical FATs (`{fat['fat_size_sectors']}` sectors each), FSInfo at sector `{fat['fsinfo_sector']}`, Backup VBR at sector `{fat['backup_boot_sector']}`",
            "",
            "### Verified `/EFI/BOOT/` Readback",
            "",
            "| ESP Path | Size (B) | SHA-256 |",
            "|---|---:|---|",
        ]
    )

    for path_key, meta in sorted(verify_info["esp_files"].items()):
        lines.append(f"| `{path_key}` | `{meta['size_bytes']}` | `{meta['sha256']}` |")

    lines.extend(
        [
            "",
            "## Canonical SexOS Lifecycle Terminology",
            "",
            "Verified across `/EFI/BOOT/LIMINE.CFG` with all 5 boot menu entries:",
            "- Canonical verbs present: `graft`, `prune`, `hotswap`, `Reboot`.",
            "- Zero non-canonical UI terminology.",
            "",
            "## Reproducible Command",
            "",
            "```bash",
            "python3 scripts/build_uefi_disk_image.py \\",
            "  --compact-test-mib 64 \\",
            "  --output /tmp/sexos_w37_test.img \\",
            "  --verify \\",
            "  --report-out docs/perf/UEFI_DISK_IMAGE_REPORT.md",
            "```",
            "",
        ]
    )
    return "\n".join(lines)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Build and verify a reproducible SexOS UEFI GPT + FAT32 ESP disk image."
    )
    parser.add_argument(
        "--manifest",
        type=Path,
        default=REPO_ROOT / "docs" / "perf" / "LIVE_ISO_MANIFEST.json",
        help="Path to LIVE_ISO_MANIFEST.json",
    )
    parser.add_argument(
        "--output",
        type=Path,
        required=True,
        help="Output path for the sparse UEFI disk image (e.g. /tmp/sexos_w37_test.img)",
    )
    parser.add_argument(
        "--compact-test-mib",
        type=int,
        default=None,
        help="Optional compact total image size in MiB (>= 40) for fast CI verification",
    )
    parser.add_argument(
        "--verify",
        action="store_true",
        help="Run independent binary verification after building the image",
    )
    parser.add_argument(
        "--report-out",
        type=Path,
        default=None,
        help="Optional Markdown report output path",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    build_info = build_uefi_disk_image(
        manifest_path=args.manifest,
        output_path=args.output,
        repo_root=REPO_ROOT,
        compact_test_mib=args.compact_test_mib,
    )
    print(
        f"[build_uefi_disk_image] built {build_info['output_path']} "
        f"({build_info['image_size_mib']} MiB, sha256={build_info['image_sha256']})"
    )

    verify_info: dict[str, Any] | None = None
    if args.verify or args.report_out is not None:
        verify_info = verify_uefi_disk_image(args.output, repo_root=REPO_ROOT)
        if not verify_info["ok"]:
            for err in verify_info["errors"]:
                print(f"[verify_uefi_disk_image] ERROR: {err}", file=sys.stderr)
            return 1
        print(
            f"[verify_uefi_disk_image] PASS "
            f"(partitions={len(verify_info['partitions'])}, "
            f"fat32_clusters={verify_info['fat32']['total_clusters']}, "
            f"esp_files={len(verify_info['esp_files'])})"
        )

    if args.report_out is not None and verify_info is not None:
        args.report_out.parent.mkdir(parents=True, exist_ok=True)
        args.report_out.write_text(
            render_report_markdown(build_info, verify_info),
            encoding="utf-8",
        )
        print(f"[build_uefi_disk_image] wrote report {args.report_out}")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
