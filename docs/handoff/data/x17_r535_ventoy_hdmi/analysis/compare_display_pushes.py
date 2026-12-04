#!/usr/bin/env python3
"""Compare every raw display-push payload in two bounded HDMI boot bundles."""
import argparse
import hashlib
import json
import struct
from pathlib import Path

HEADER = struct.Struct("<8sIIIIII")
RECORD = struct.Struct("<QIIIIIIIIII")
PHASES = ("startup", "first-modeset", "flip2")


def pushes(path: Path):
    raw = path.read_bytes()
    if len(raw) < HEADER.size:
        raise ValueError(f"short header: {path}")
    magic, capacity, used, dropped, truncated, epoch, count = HEADER.unpack_from(raw)
    if (magic, capacity, dropped, truncated) != (b"R535HDM1", 1048576, 0, 0):
        raise ValueError(f"invalid or incomplete recorder: {path}")
    if len(raw) != HEADER.size + used:
        raise ValueError(f"length mismatch: {path}")
    result = []
    offset = HEADER.size
    seen = 0
    while offset < len(raw):
        if offset + RECORD.size > len(raw):
            raise ValueError(f"short record: {path}:{offset}")
        _, kind, record_epoch, klass, _, _, _, _, _, size, reserved = RECORD.unpack_from(raw, offset)
        start = offset + RECORD.size
        end = start + size
        if record_epoch != epoch or reserved or size > 4096 or end > len(raw):
            raise ValueError(f"invalid record: {path}:{offset}")
        if kind == 1:
            payload = raw[start:end]
            result.append({"class": klass, "record_offset": offset,
                           "payload_start": start, "payload_end_exclusive": end,
                           "bytes": payload, "sha256": hashlib.sha256(payload).hexdigest()})
        offset = end
        seen += 1
    if offset != len(raw) or seen != count:
        raise ValueError(f"record count mismatch: {path}")
    return result


def main():
    p = argparse.ArgumentParser()
    p.add_argument("boot_a", type=Path)
    p.add_argument("boot_b", type=Path)
    args = p.parse_args()
    phases = []
    all_match = True
    for phase in PHASES:
        a = pushes(args.boot_a / phase / "hdmi.bin")
        b = pushes(args.boot_b / phase / "hdmi.bin")
        pairs = []
        if len(a) != len(b):
            all_match = False
        for index, (left, right) in enumerate(zip(a, b)):
            match = left["class"] == right["class"] and left["bytes"] == right["bytes"]
            all_match &= match
            pairs.append({"index": index, "class": f"0x{left['class']:04x}",
                          "bytes": len(left["bytes"]), "sha256": left["sha256"],
                          "boot_a_record_offset": left["record_offset"],
                          "boot_a_payload_start": left["payload_start"],
                          "boot_a_payload_end_exclusive": left["payload_end_exclusive"],
                          "boot_b_record_offset": right["record_offset"],
                          "boot_b_payload_start": right["payload_start"],
                          "boot_b_payload_end_exclusive": right["payload_end_exclusive"],
                          "byte_equal": match})
        phases.append({"phase": phase, "boot_a_pushes": len(a),
                       "boot_b_pushes": len(b), "pairs": pairs})
    print(json.dumps({"boot_a": args.boot_a.name, "boot_b": args.boot_b.name,
                      "all_byte_equal": all_match, "phases": phases}, indent=2))
    return 0 if all_match else 1


if __name__ == "__main__":
    raise SystemExit(main())
