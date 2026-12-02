#!/usr/bin/env python3
"""Reject incomplete v7 descriptors and bounded Mesa command text."""
import json
import re
import sys
from pathlib import Path
from decode_gpfifo import decode

E = re.compile(r"E (\d+) (\d+) (\d+) (\d+) (\d+) (\d+) (\d+) (-?\d+)\Z")
P = re.compile(r"P (\d+) (\d+) ([0-9a-f]{16}) (\d+) ([0-9a-f]{8})\Z")
Z = re.compile(r"Z (\d+) (\d+) (\d+) (\d+)\Z")


def expected_ring_entry(va_hex, length, flags_hex):
    """Linux 6.13 nouveau_dma.c nv50_dma_push write expression, not MMIO readback."""
    va, flags = int(va_hex, 16), int(flags_hex, 16)
    if va & 3 or length & 3 or length <= 0 or length > 0x7fffff or flags & ~1:
        raise ValueError("invalid EXEC push for NV50 GPFIFO encoding")
    return [va & 0xffffffff, ((va >> 32) | (length << 8) | ((flags & 1) << 31)) & 0xffffffff]


def validate(exec_path, push_path, receipt_path, gpfifo_path=None):
    receipt = json.loads(Path(receipt_path).read_text(encoding="utf-8"))
    if receipt["truncated"] or receipt["dropped_bytes"]:
        raise ValueError("NVK push dump truncated")
    text = Path(push_path).read_text(encoding="utf-8", errors="replace")
    if "full_byte_match=yes" not in text or "fence_result=0" not in text:
        raise ValueError("workload or fence did not verify")
    if "HDR " not in text:
        raise ValueError("Mesa push dump missing; check NVK_DEBUG spelling")
    calls = []
    pushes = {}
    summary = None
    for row in Path(exec_path).read_text(encoding="ascii").splitlines():
        if (m := E.fullmatch(row)):
            values = tuple(map(int, m.groups()))
            if values[0] != len(calls):
                raise ValueError("EXEC sequence gap")
            calls.append(values)
            pushes[values[0]] = []
        elif (m := P.fullmatch(row)):
            seq, idx = int(m[1]), int(m[2])
            if seq not in pushes or idx != len(pushes[seq]):
                raise ValueError("push record gap")
            pushes[seq].append((m[3], int(m[4]), m[5]))
        elif (m := Z.fullmatch(row)):
            if summary is not None:
                raise ValueError("duplicate terminal record")
            summary = tuple(map(int, m.groups()))
        else:
            raise ValueError("unknown EXEC line")
    if summary is None or summary[0] != len(calls) or summary[1] or summary[2]:
        raise ValueError("EXEC capture incomplete")
    for seq, _ns, _fd, _channel, count, _wait, _sig, rc in calls:
        if rc != 0 or count > 64 or len(pushes[seq]) != count:
            raise ValueError("EXEC failure or descriptor truncation")
    derived = [expected_ring_entry(*p) for group in pushes.values() for p in group]
    result = {
        "exec_calls": len(calls),
        "push_descriptors": sum(map(len, pushes.values())),
        "channels": sorted({x[3] for x in calls}),
        "mesa_headers": text.count("HDR "),
        "stream_bytes": receipt["retained_bytes"],
        "derived_ring_entries_first_16": derived[:16],
        "coverage": "NVK decoded pushes plus DRM EXEC descriptors; ring words derived from source, not hardware readback",
    }
    if gpfifo_path:
        ring = decode(Path(gpfifo_path).read_bytes())
        if not ring["complete"]:
            raise ValueError("kernel GPFIFO recorder dropped records")
        cursor = 0
        matched = 0
        for seq, _ns, _fd, channel, _count, _wait, _sig, _rc in calls:
            for va_hex, length, flags_hex in pushes[seq]:
                target_va = int(va_hex, 16)
                target_flags = int(flags_hex, 16) & 1
                for index in range(cursor, len(ring["records"])):
                    record = ring["records"][index]
                    if (record["chid"] == channel and
                            record["push_va"] == target_va and
                            record["push_bytes"] == length and
                            record["no_prefetch"] == bool(target_flags)):
                        matched += 1
                        cursor = index + 1
                        break
                else:
                    raise ValueError("EXEC descriptor absent from kernel ring readback")
        result["kernel_ring_records"] = ring["count"]
        result["matched_exec_pushes"] = matched
        result["coverage"] = "NVK decoded pushes, DRM EXEC, and kernel GPFIFO/USERD readback; physical engine unproven"
    return result


if __name__ == "__main__":
    if len(sys.argv) not in (4, 5):
        raise SystemExit("usage: validate.py EXEC PUSH STREAM_RECEIPT [GPFIFO_SNAPSHOT]")
    print(json.dumps(validate(*sys.argv[1:]), sort_keys=True))
