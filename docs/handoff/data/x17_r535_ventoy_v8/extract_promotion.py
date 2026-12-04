#!/usr/bin/env python3
"""Extract exact R535 GPU_PROMOTE_CTX request/reply bytes from v5/v6/v7 snapshots.

The original binary snapshot remains the authority. JSON includes every
captured 560-byte parameter block, its record offset, field view and hash.
Lost or truncated records make a complete comparison invalid.
"""
import argparse
import hashlib
import json
import struct
from pathlib import Path

HEAD = struct.Struct('<8sIIII')
RECORD = struct.Struct('<QIIII')
RPC = struct.Struct('<8I')
CONTROL = struct.Struct('<6I')
ENTRY = struct.Struct('<QQQI HBB')
COMMAND = 0x2080012b
PARAM_BYTES = 560


def decode(raw: bytes, require_golden: bool = False) -> dict:
    if len(raw) < HEAD.size or len(raw) > 65536:
        raise ValueError('invalid snapshot length')
    magic, capacity, used, dropped, truncated = HEAD.unpack_from(raw)
    if magic != b'R535V5\0\0' or capacity != 65536 - HEAD.size or used != len(raw) - HEAD.size:
        raise ValueError('invalid R535V5 snapshot header')
    if dropped or truncated:
        raise ValueError(f'lossy snapshot: dropped={dropped} truncated={truncated}')
    offset = HEAD.size
    pending = []
    pairs = []
    while offset < len(raw):
        start = offset
        if offset + RECORD.size > len(raw):
            raise ValueError('short record header')
        ns, kind, function, original, captured = RECORD.unpack_from(raw, offset)
        offset += RECORD.size
        if captured != min(original, 8192) or offset + captured > len(raw):
            raise ValueError(f'invalid record at {start}')
        data = raw[offset:offset + captured]
        offset += captured
        if function != 76 or kind not in (1, 2):
            continue
        if len(data) < RPC.size + CONTROL.size:
            raise ValueError(f'short RM control record at {start}')
        version, signature, length, wire_fn, outer_status, private, seq, reserved = RPC.unpack_from(data)
        if wire_fn != 76 or length != original or captured != original:
            raise ValueError(f'uncorrelated or truncated RM control at {start}')
        client, obj, command, status, param_bytes, control_reserved = CONTROL.unpack_from(data, RPC.size)
        if command != COMMAND:
            continue
        if param_bytes != PARAM_BYTES or len(data) != RPC.size + CONTROL.size + PARAM_BYTES:
            raise ValueError(f'bad PROMOTE_CTX size at {start}')
        params = data[RPC.size + CONTROL.size:]
        count = struct.unpack_from('<I', params, 40)[0]
        if not 1 <= count <= 16:
            raise ValueError(f'bad PROMOTE_CTX count at {start}')
        entries = []
        for index in range(count):
            physical, va, size, attr, buffer_id, init, nonmapped = ENTRY.unpack_from(params, 48 + index * ENTRY.size)
            entries.append({'index': index, 'id': buffer_id,
                            'gpu_physical': physical, 'gpu_va': va, 'bytes': size,
                            'physical_attr': attr, 'initialize': init, 'nonmapped': nonmapped})
        record = {'record_offset': start, 'monotonic_ns': ns,
                  'rpc_version': version, 'rpc_signature': signature, 'rpc_sequence': seq,
                  'rpc_outer_status': outer_status, 'rpc_private_status': private,
                  'client': client, 'subdevice': obj, 'control_status': status,
                  'params_sha256': hashlib.sha256(params).hexdigest(),
                  'params_hex': params.hex(), 'engine': struct.unpack_from('<I', params, 0)[0],
                  'channel_client': struct.unpack_from('<I', params, 12)[0],
                  'channel': struct.unpack_from('<I', params, 16)[0],
                  'entry_count': count, 'entries': entries}
        if kind == 1:
            pending.append(record)
        else:
            key = (client, obj, record['channel_client'], record['channel'])
            matches = [i for i, req in enumerate(pending)
                       if (req['client'], req['subdevice'], req['channel_client'], req['channel']) == key]
            if len(matches) != 1:
                raise ValueError(f'unpaired or ambiguous PROMOTE_CTX reply at {start}')
            request = pending.pop(matches[0])
            if record['monotonic_ns'] < request['monotonic_ns']:
                raise ValueError(f'PROMOTE_CTX reply precedes request at {start}')
            if status == 0 and outer_status == 0 and private == 0 and (
                record['entry_count'] != request['entry_count'] or
                record['params_hex'] != request['params_hex']
            ):
                raise ValueError(f'successful PROMOTE_CTX reply changed request at {start}')
            pairs.append({'kind': 'golden' if request['entry_count'] == 9 else 'other',
                          'request': request, 'reply': record})
    if pending:
        raise ValueError(f'{len(pending)} unpaired PROMOTE_CTX request(s)')
    golden_seen = sum(pair['kind'] == 'golden' for pair in pairs)
    golden = sum(pair['kind'] == 'golden' and
                 pair['reply']['control_status'] == 0 and
                 pair['reply']['rpc_outer_status'] == 0 and
                 pair['reply']['rpc_private_status'] == 0 for pair in pairs)
    if require_golden and not golden:
        raise ValueError('no successful golden nine-entry PROMOTE_CTX in snapshot')
    return {'format': 'r535-promotion-v8', 'snapshot_sha256': hashlib.sha256(raw).hexdigest(),
            'snapshot_bytes': len(raw), 'dropped_records': dropped,
            'truncated_records': truncated, 'pairs': pairs,
            'golden_seen': golden_seen, 'golden_pairs': golden}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('snapshot', type=Path)
    parser.add_argument('--require-golden', action='store_true')
    args = parser.parse_args()
    print(json.dumps(decode(args.snapshot.read_bytes(), args.require_golden), indent=2))


if __name__ == '__main__':
    main()
