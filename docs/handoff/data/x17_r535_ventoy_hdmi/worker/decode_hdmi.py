#!/usr/bin/env python3
"""Decode the bounded Nouveau R535 HDMI producer recorder losslessly."""
import argparse
import hashlib
import json
import pathlib
import struct
import sys

HEADER = struct.Struct("<8sIIIIII")
RECORD = struct.Struct("<QIIIIIIIIII")
KINDS = {1: "push", 2: "fe", 3: "notifier", 4: "rm",
         5: "sor", 6: "ramht", 7: "dmaobj"}
CAPACITY = 1024 * 1024


def decode(path: pathlib.Path, summary_only: bool):
    raw = path.read_bytes()
    if len(raw) < HEADER.size:
        raise ValueError("short header")
    magic, capacity, used, dropped, truncated, epoch, count = HEADER.unpack_from(raw)
    if magic != b"R535HDM1" or capacity != CAPACITY:
        raise ValueError("bad magic or capacity")
    if used > capacity or len(raw) != HEADER.size + used:
        raise ValueError("snapshot length mismatch")
    events, offset, kind_counts = [], HEADER.size, {}
    while offset < len(raw):
        start = offset
        if offset + RECORD.size > len(raw):
            raise ValueError("short record header")
        (ns, kind, rec_epoch, klass, channel, a, b, c, d,
         size, reserved) = RECORD.unpack_from(raw, offset)
        offset += RECORD.size
        if kind not in KINDS or rec_epoch != epoch or reserved or size > 4096:
            raise ValueError(f"bad record at {start}")
        if offset + size > len(raw):
            raise ValueError(f"short payload at {start}")
        payload = raw[offset:offset + size]
        offset += size
        kind_counts[KINDS[kind]] = kind_counts.get(KINDS[kind], 0) + 1
        if not summary_only:
            events.append({
                "offset": start, "monotonic_ns": ns,
                "kind": KINDS[kind], "epoch": rec_epoch,
                "class": klass, "channel": channel,
                "a": a, "b": b, "c": c, "d": d,
                "payload_sha256": hashlib.sha256(payload).hexdigest(),
                "payload_hex": payload.hex(),
                "payload_dwords_le": list(struct.unpack(
                    f"<{size // 4}I", payload)) if size % 4 == 0 else None,
            })
    if offset != len(raw) or sum(kind_counts.values()) != count:
        raise ValueError("record count mismatch")
    result = {
        "format": "r535-hdmi-v1",
        "snapshot_sha256": hashlib.sha256(raw).hexdigest(),
        "snapshot_bytes": len(raw),
        "capacity": capacity, "used": used, "epoch": epoch,
        "records": count, "dropped": dropped, "truncated": truncated,
        "kinds": kind_counts,
    }
    if not summary_only:
        result["events"] = events
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("snapshot", type=pathlib.Path)
    parser.add_argument("--summary", action="store_true")
    args = parser.parse_args()
    try:
        result = decode(args.snapshot, args.summary)
    except (OSError, ValueError) as exc:
        print(f"HDMI_CAPTURE_INVALID: {exc}", file=sys.stderr)
        return 2
    print(json.dumps(result, indent=2, sort_keys=True))
    return 1 if result["dropped"] or result["truncated"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
