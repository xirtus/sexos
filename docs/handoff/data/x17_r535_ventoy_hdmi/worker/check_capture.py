#!/usr/bin/env python3
"""Fail-closed integrity/loss check for the bounded Nouveau HDMI and R535 RPC buffers."""
import argparse
import json
import struct
from pathlib import Path

p = argparse.ArgumentParser()
p.add_argument("kind", choices=("hdmi", "rpc"))
p.add_argument("path", type=Path)
p.add_argument("output", type=Path)
a = p.parse_args()
b = a.path.read_bytes()
if a.kind == "hdmi":
    if len(b) < 32:
        raise SystemExit("short HDMI header")
    magic, capacity, used, dropped, truncated, epoch, records = struct.unpack_from("<8sIIIIII", b)
    if magic != b"R535HDM1" or capacity != 1048576 or used > capacity or len(b) != 32 + used:
        raise SystemExit("bad HDMI header/length")
    off = 32
    kinds = {}
    count = 0
    while off < len(b):
        if off + 48 > len(b):
            raise SystemExit("short HDMI record")
        ns, kind, rec_epoch, cls, ch, x, y, z, w, size, reserved = struct.unpack_from(
            "<QIIIIIIIIII", b, off
        )
        if rec_epoch != epoch or size > 4096 or off + 48 + size > len(b):
            raise SystemExit("bad HDMI record epoch/length")
        if reserved:
            raise SystemExit("nonzero HDMI reserved word")
        off += 48 + size
        count += 1
        kinds[str(kind)] = kinds.get(str(kind), 0) + 1
    if off != len(b) or count != records or dropped or truncated:
        raise SystemExit("HDMI count/loss mismatch")
    result = dict(format="R535HDM1", bytes=len(b), used=used, capacity=capacity,
                  epoch=epoch, records=records, kinds=kinds, dropped=dropped,
                  truncated=truncated)
else:
    if len(b) < 24:
        raise SystemExit("short RPC header")
    magic, capacity, used, dropped, truncated = struct.unpack_from("<8sIIII", b)
    if magic != b"R535V5\0\0" or capacity != 524288 - 24 or used > capacity or len(b) != 24 + used:
        raise SystemExit("bad RPC header/length")
    off = 24
    count = 0
    requests = replies = 0
    while off < len(b):
        if off + 24 > len(b):
            raise SystemExit("short RPC record")
        ns, kind, fn, original, captured = struct.unpack_from("<QIIII", b, off)
        if captured > 8192 or captured > original or off + 24 + captured > len(b):
            raise SystemExit("bad RPC record length")
        requests += kind == 1
        replies += kind == 2
        off += 24 + captured
        count += 1
    if off != len(b) or dropped or truncated:
        raise SystemExit("RPC count/loss mismatch")
    result = dict(format="R535V5", bytes=len(b), used=used, capacity=capacity,
                  records=count, requests=requests, replies=replies,
                  dropped=dropped, truncated=truncated)
a.output.write_text(json.dumps(result, sort_keys=True, indent=2) + "\n")
