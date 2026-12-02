#!/usr/bin/env python3
"""Extract a function-4098 event payload from a bounded R535 v5 snapshot."""
import argparse
import hashlib
import struct
from pathlib import Path

HEADER = struct.Struct('<8sIIII')
RECORD = struct.Struct('<QIIII')

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('snapshot', type=Path)
parser.add_argument('output', type=Path)
parser.add_argument('--occurrence', type=int, default=1)
args = parser.parse_args()
raw = args.snapshot.read_bytes()
magic, capacity, used, dropped, truncated = HEADER.unpack_from(raw)
if magic != b'R535V5\0\0' or used != len(raw) - HEADER.size or len(raw) > 65536:
    raise SystemExit('invalid v5 snapshot framing')
if args.occurrence < 1:
    raise SystemExit('occurrence must be positive')

offset = HEADER.size
found = 0
while offset < len(raw):
    timestamp, kind, function, original, captured = RECORD.unpack_from(raw, offset)
    data_start = offset + RECORD.size
    data_end = data_start + captured
    if data_end > len(raw) or captured != min(original, 8192):
        raise SystemExit(f'invalid record at offset {offset}')
    if kind == 3 and function == 4098:
        found += 1
        if found == args.occurrence:
            if captured < 32 or original != captured:
                raise SystemExit('event header missing or event truncated')
            payload_start = data_start + 32
            payload = raw[payload_start:data_end]
            args.output.write_bytes(payload)
            print(f'record_offset={offset} payload_offsets=[{payload_start},{data_end}) '
                  f'payload_bytes={len(payload)} sha256={hashlib.sha256(payload).hexdigest()}')
            break
    offset = data_end
else:
    raise SystemExit(f'event occurrence {args.occurrence} absent')
