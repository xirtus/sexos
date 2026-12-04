#!/usr/bin/env python3
"""Decode the opt-in v7 Nouveau ring readback snapshot without guessing engine ID."""
import argparse
import json
import struct
from pathlib import Path

HEADER = struct.Struct("<8sIIIII")
RECORD = struct.Struct("<QQ12I")
CAPACITY = 256
RING_ENTRIES = 1024
VA_LIMIT = 1 << 40


def decode(data):
    if len(data) < HEADER.size:
        raise ValueError("truncated v7 header")
    magic, version, epoch, count, dropped, record_size = HEADER.unpack_from(data)
    if magic != b"R535GPF7" or version != 1 or epoch == 0 or record_size != RECORD.size:
        raise ValueError("unknown v7 ABI")
    if count > CAPACITY or len(data) != HEADER.size + count * RECORD.size:
        raise ValueError("invalid v7 record count or length")
    records = []
    for i in range(count):
        (time_ns, push_va, rec_epoch, push_bytes, runlist, chid, token,
         ring_index, entry_lo, entry_hi, gp_get_before, gp_get_after,
         gp_put_after, flags) = RECORD.unpack_from(data, HEADER.size + i * RECORD.size)
        if rec_epoch != epoch:
            raise ValueError("mixed capture epochs")
        if (push_va & 3 or push_bytes & 3 or not 0 < push_bytes <= 0x7fffff
                or push_va + push_bytes > VA_LIMIT or flags & ~3
                or not 0 <= ring_index < RING_ENTRIES):
            raise ValueError("invalid GPFIFO push fields")
        entry_va = ((entry_hi & 0xff) << 32) | entry_lo
        entry_bytes = ((entry_hi >> 10) & 0x1fffff) * 4
        entry_no_prefetch = (entry_hi >> 31) & 1
        if (entry_va != push_va or entry_bytes != push_bytes
                or entry_no_prefetch != (flags & 1) or entry_hi & 0x300):
            raise ValueError("ring readback differs from submitted encoding")
        if gp_put_after != (ring_index + 1) % RING_ENTRIES:
            raise ValueError("USERD GP_PUT differs from ring index")
        records.append({
            "time_ns": time_ns, "push_va": push_va, "push_bytes": push_bytes,
            "runlist": runlist, "chid": chid, "token": token,
            "ring_index": ring_index, "entry_words": [entry_lo, entry_hi],
            "gp_get_before": gp_get_before, "gp_get_after": gp_get_after,
            "gp_put_after": gp_put_after, "no_prefetch": bool(flags & 1),
            "doorbell_callback_present": bool(flags & 2),
        })
    return {"epoch": epoch, "count": count, "dropped": dropped,
            "complete": dropped == 0, "records": records}


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("snapshot")
    a = p.parse_args()
    print(json.dumps(decode(Path(a.snapshot).read_bytes()), indent=2))
