#!/usr/bin/env python3
"""Decode lossless R535 COPY_SERVER_RESERVED_PDES controls from a raw snapshot.

The 184-byte parameter layout is from NVIDIA R535 ctrl90f1.h. Preserve the
original binary; decoded physical addresses alone do not prove live mapping.
"""
import argparse
import hashlib
import json
import struct
from pathlib import Path

from extract_promotion import HEAD, RECORD, RPC, CONTROL

COMMAND = 0x90f10106
PARAM_BYTES = 184
LEVEL_BYTES = 24


def decode(raw: bytes) -> dict:
    if not HEAD.size <= len(raw) <= 65536:
        raise ValueError('invalid snapshot length')
    magic, capacity, used, dropped, truncated = HEAD.unpack_from(raw)
    if magic != b'R535V5\0\0' or capacity != 65536 - HEAD.size or used != len(raw) - HEAD.size:
        raise ValueError('invalid R535V5 snapshot header')
    if dropped or truncated:
        raise ValueError(f'lossy snapshot: dropped={dropped} truncated={truncated}')
    pending = []
    pairs = []
    offset = HEAD.size
    while offset < len(raw):
        start = offset
        if offset + RECORD.size > len(raw):
            raise ValueError('short record header')
        ns, kind, fn, original, captured = RECORD.unpack_from(raw, offset)
        offset += RECORD.size
        if captured != min(original, 8192) or offset + captured > len(raw):
            raise ValueError(f'invalid record at {start}')
        data = raw[offset:offset + captured]
        offset += captured
        if fn != 76 or kind not in (1, 2):
            continue
        if len(data) < RPC.size + CONTROL.size:
            raise ValueError(f'short RM control at {start}')
        _, _, length, wire_fn, outer, private, sequence, _ = RPC.unpack_from(data)
        if wire_fn != 76 or length != original or captured != original:
            raise ValueError(f'uncorrelated RM control at {start}')
        client, obj, command, status, n, _ = CONTROL.unpack_from(data, RPC.size)
        if command != COMMAND:
            continue
        if n != PARAM_BYTES or len(data) != RPC.size + CONTROL.size + PARAM_BYTES:
            raise ValueError(f'bad VAS control size at {start}')
        params = data[RPC.size + CONTROL.size:]
        subdevice, subdevice_id, page_size, va_lo, va_hi, count = struct.unpack_from('<IIQQQI', params)
        if count not in (2, 3) or page_size != 0x20000000 or va_hi < va_lo:
            raise ValueError(f'bad VAS root fields at {start}')
        levels = []
        for index in range(count):
            phys, size, aperture, shift = struct.unpack_from('<QQIB', params, 40 + index * LEVEL_BYTES)
            levels.append({'index': index, 'phys': phys, 'size': size,
                           'aperture': aperture, 'page_shift': shift})
        record = {'record_offset': start, 'monotonic_ns': ns,
                  'client': client, 'vas': obj, 'control_status': status,
                  'rpc_outer_status': outer, 'rpc_private_status': private,
                  'rpc_sequence': sequence,
                  'subdevice': subdevice, 'subdevice_id': subdevice_id,
                  'page_size': page_size, 'va_lo': va_lo, 'va_hi': va_hi,
                  'levels': levels, 'params_sha256': hashlib.sha256(params).hexdigest(),
                  'params_hex': params.hex()}
        if kind == 1:
            pending.append(record)
        else:
            key = (sequence, client, obj, va_lo, va_hi)
            matches = [i for i, req in enumerate(pending)
                       if (req['rpc_sequence'], req['client'], req['vas'], req['va_lo'], req['va_hi']) == key]
            if len(matches) != 1:
                raise ValueError(f'unpaired or ambiguous VAS reply at {start}')
            pairs.append({'request': pending.pop(matches[0]), 'reply': record})
    if pending:
        raise ValueError(f'{len(pending)} unpaired VAS request(s)')
    successful = sum(p['reply']['control_status'] == 0 and
                     p['reply']['rpc_outer_status'] == 0 and
                     p['reply']['rpc_private_status'] == 0 for p in pairs)
    return {'format': 'r535-vas-v8', 'snapshot_sha256': hashlib.sha256(raw).hexdigest(),
            'snapshot_bytes': len(raw), 'dropped_records': dropped,
            'truncated_records': truncated, 'pairs': pairs,
            'successful_pairs': successful}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('snapshot', type=Path)
    args = parser.parse_args()
    print(json.dumps(decode(args.snapshot.read_bytes()), indent=2))


if __name__ == '__main__':
    main()
