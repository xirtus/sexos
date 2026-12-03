#!/usr/bin/env python3
"""Verify x17 HDMI EDID serial rows without printing monitor serial bytes."""

import argparse
import hashlib
import json
import re
from pathlib import Path


SUMMARY = re.compile(
    r"^\[nvidia\.display\.hdmi_edid\] path=(\d+) connector=(\d+) .*"
    r"display=(0x[0-9a-f]+) bytes=(\d+)(?: canonical_bytes=(\d+))? "
    r"fnv64=([0-9a-f]{16}) (?:stable=1|stable_reads=2)\b"
)
ROW = re.compile(
    r"^\[nvidia\.display\.hdmi_edid_raw\] path=(\d+) connector=(\d+) "
    r"display=(0x[0-9a-f]+) offset=(0x[0-9a-f]+) data=\[([0-9a-f, ]+)\]$"
)


def fnv64(data: bytes) -> int:
    value = 0xCBF29CE484222325
    for byte in data:
        value = ((value ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return value


def decode_vendor(raw: bytes) -> str:
    code = int.from_bytes(raw[8:10], "big")
    return "".join(chr(64 + ((code >> shift) & 31)) for shift in (10, 5, 0))


def verify(log: Path, wanted: tuple[int, int, int]) -> tuple[dict, bytes]:
    lines = log.read_bytes().decode("utf-8", "replace").splitlines()
    summaries = [(number, match) for number, line in enumerate(lines, 1)
                 if (match := SUMMARY.match(line))
                 and (int(match[1]), int(match[2]), int(match[3], 16)) == wanted]
    if len(summaries) != 1:
        raise ValueError(f"expected one complete matching EDID summary, got {len(summaries)}")
    start, summary = summaries[0]
    length = int(summary[4])
    if length < 128 or length % 128:
        raise ValueError(f"invalid reported EDID byte count {length}")
    rows = []
    for number, line in enumerate(lines[start:], start + 1):
        match = ROW.fullmatch(line)
        if match is None:
            if rows:
                break
            continue
        if (int(match[1]), int(match[2]), int(match[3], 16)) != wanted:
            raise ValueError(f"different sink in raw EDID rows at line {number}")
        offset = int(match[4], 16)
        data = bytes.fromhex(match[5].replace(",", " "))
        if offset != len(rows) * 16 or len(data) != 16:
            raise ValueError(f"missing, duplicate, or short EDID row at line {number}")
        rows.append(data)
    raw = b"".join(rows)
    if len(raw) != length:
        raise ValueError(f"raw EDID has {len(raw)} bytes, summary claims {length}")
    if raw[:8] != bytes((0, 255, 255, 255, 255, 255, 255, 0)):
        raise ValueError("invalid EDID header")
    canonical_length = (1 + raw[126]) * 128
    if canonical_length > length:
        raise ValueError("advertised extension blocks exceed reply length")
    if summary[5] is not None and int(summary[5]) != canonical_length:
        raise ValueError("reported canonical EDID length is inconsistent")
    blocks = [raw[i:i + 128] for i in range(0, canonical_length, 128)]
    sums = [sum(block) & 0xFF for block in blocks]
    if any(sums):
        raise ValueError(f"EDID block checksum failed: {sums}")
    if fnv64(raw) != int(summary[6], 16):
        raise ValueError("FNV fingerprint does not match logged raw bytes")
    report = {
        "status": "verified", "source": str(log), "summary_line": start,
        "path": wanted[0], "connector": wanted[1], "display": hex(wanted[2]),
        "reply_bytes": length, "raw_rows": len(rows),
        "raw_sha256": hashlib.sha256(raw).hexdigest(),
        "canonical_bytes": canonical_length,
        "canonical_sha256": hashlib.sha256(raw[:canonical_length]).hexdigest(),
        "vendor": decode_vendor(raw), "product": int.from_bytes(raw[10:12], "little"),
        "extension_count": raw[126], "block_types": [block[0] for block in blocks],
        "block_checksums": sums,
        "trailing_bytes": length - canonical_length,
        "trailing_all_zero": not any(raw[canonical_length:]),
    }
    return report, raw


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("serial", type=Path)
    parser.add_argument("--path", type=int, default=3)
    parser.add_argument("--connector", type=int, default=2)
    parser.add_argument("--display", type=lambda value: int(value, 0), default=0x1000)
    parser.add_argument("--raw-output", type=Path,
                        help="explicit private path for unredacted EDID bytes")
    args = parser.parse_args()
    report, raw = verify(args.serial, (args.path, args.connector, args.display))
    if args.raw_output is not None:
        with args.raw_output.open("xb") as output:
            output.write(raw)
        args.raw_output.chmod(0o600)
        report["raw_output"] = str(args.raw_output)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
