#!/usr/bin/env python3
"""Losslessly export bounded display pushes and related HDMI producer records.

Input is a preserved hdmi-<boot-id> bundle. EDID and RPC snapshots are never read.
Method headers use the pinned Nouveau nvif/push006c.h / nvhw/class/cl006c.h
format: opcode 0 = incrementing, opcode 2 = nonincrementing.
"""
import argparse
import hashlib
import json
import struct
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "worker"))
from decode_hdmi import decode  # noqa: E402

PHASES = ("startup", "first-modeset", "flip2")


def hx(value, width=8):
    return f"0x{value:0{width}x}"


def methods(words):
    result = []
    pos = 0
    while pos < len(words):
        header = words[pos]
        opcode = header >> 29
        count = (header >> 18) & 0x7ff
        subchannel = (header >> 13) & 7
        offset = header & 0x1ffc
        if opcode not in (0, 2) or count == 0 or pos + count >= len(words):
            raise ValueError(f"unsupported/truncated push header at dword {pos}: {hx(header)}")
        writes = [{"method": hx(offset + (4 * i if opcode == 0 else 0), 4),
                   "data": hx(words[pos + 1 + i])} for i in range(count)]
        result.append({"header_dword_index": pos, "header": hx(header),
                       "opcode": "incrementing" if opcode == 0 else "nonincrementing",
                       "subchannel": subchannel, "count": count, "writes": writes})
        pos += count + 1
    return result


def payload_record(phase, event):
    raw = bytes.fromhex(event["payload_hex"])
    return {"phase": phase, "record_offset": event["offset"],
            "record_time_ns": event["monotonic_ns"], "kind": event["kind"],
            "class": hx(event["class"], 4), "channel": hx(event["channel"]),
            "a": hx(event["a"]), "b": hx(event["b"]),
            "c": hx(event["c"]), "d": hx(event["d"]),
            "payload_start": event["offset"] + 48,
            "payload_end_exclusive": event["offset"] + 48 + len(raw),
            "payload_sha256": hashlib.sha256(raw).hexdigest(),
            "payload_hex": raw.hex(),
            "payload_dwords_le": [hx(n) for n in event["payload_dwords_le"]]
            if event["payload_dwords_le"] is not None else None}


def fe_runs(events, phase):
    """Condense repeated FE poll samples, preserving offsets, counts and transitions."""
    result = []
    run = None
    for event in events:
        if event["kind"] != "fe" or event["channel"] != 0 or event["payload_hex"]:
            if run is not None:
                result.append(run)
                run = None
            continue
        state = event["a"]
        if run is None or run["fe_value"] != hx(state):
            if run is not None:
                result.append(run)
            run = {"phase": phase, "fe_value": hx(state), "samples": 0,
                   "first_record_offset": event["offset"],
                   "first_time_ns": event["monotonic_ns"],
                   "first_sample_index": event["b"]}
        run["samples"] += 1
        run["last_record_offset"] = event["offset"]
        run["last_time_ns"] = event["monotonic_ns"]
        run["last_sample_index"] = event["b"]
    if run is not None:
        result.append(run)
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("bundle", type=Path)
    args = parser.parse_args()
    out = {"boot_id": args.bundle.name, "format": "r535-hdmi-display-map-v1",
           "header_spec": "pinned Nouveau nvif/push006c.h and nvhw/class/cl006c.h",
           "phases": [], "pushes": [], "startup_bindings": [],
           "first_modeset_timeline": [], "flip_timeline": []}
    for phase in PHASES:
        snapshot = args.bundle / phase / "hdmi.bin"
        decoded = decode(snapshot, False)
        if decoded["dropped"] or decoded["truncated"]:
            raise ValueError(f"loss in {phase}")
        events = decoded["events"]
        out["phases"].append({"phase": phase,
                              "hdmi_sha256": decoded["snapshot_sha256"],
                              "hdmi_bytes": decoded["snapshot_bytes"],
                              "records": decoded["records"],
                              "dropped": 0, "truncated": 0})
        for event in events:
            if event["kind"] == "push":
                record = payload_record(phase, event)
                record["put_before_dwords"] = event["a"]
                record["put_after_dwords"] = event["b"]
                record["get_before_dwords"] = event["c"]
                record["get_after_dwords"] = event["d"]
                if event["b"] - event["a"] != len(event["payload_hex"]) // 8:
                    raise ValueError(f"PUT/payload mismatch in {phase}:{event['offset']}")
                record["ordered_methods"] = methods(event["payload_dwords_le"])
                out["pushes"].append(record)
            if phase == "startup" and event["kind"] in ("ramht", "dmaobj"):
                out["startup_bindings"].append(payload_record(phase, event))
            if phase == "first-modeset" and (event["kind"] in ("push", "notifier", "sor", "rm")
                                              or event["kind"] == "fe" and event["payload_hex"]):
                out["first_modeset_timeline"].append(payload_record(phase, event))
            if phase == "flip2" and event["kind"] in ("push", "notifier", "fe"):
                out["flip_timeline"].append(payload_record(phase, event))
        if phase == "first-modeset":
            out["first_modeset_fe_runs"] = fe_runs(events, phase)
    print(json.dumps(out, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
