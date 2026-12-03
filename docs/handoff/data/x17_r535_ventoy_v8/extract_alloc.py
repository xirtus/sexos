#!/usr/bin/env python3
"""Extract lossless R535 RM_ALLOC and FREE object-tree pairs from a raw startup snapshot."""
import argparse
import collections
import hashlib
import json
import struct
from pathlib import Path

from extract_promotion import HEAD, RECORD, RPC

CLASSES = {0x0: 'root', 0x80: 'device', 0x2080: 'subdevice',
           0x90f1: 'vas', 0xc56f: 'c56f'}
ALLOC = struct.Struct('<8I')
FREE = struct.Struct('<4I')


def decode(raw: bytes, *, all_classes: bool = False) -> dict:
    if not HEAD.size <= len(raw) <= 65536:
        raise ValueError('invalid snapshot length')
    magic, capacity, used, dropped, truncated = HEAD.unpack_from(raw)
    if magic != b'R535V5\0\0' or capacity != 65536 - HEAD.size or used != len(raw) - HEAD.size:
        raise ValueError('invalid R535V5 snapshot header')
    if dropped or truncated:
        raise ValueError(f'lossy snapshot: dropped={dropped} truncated={truncated}')
    pending = {}
    pairs = []
    free_pairs = []
    offset = HEAD.size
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
        if function not in (10, 103):
            continue
        action = 'FREE' if function == 10 else 'RM_ALLOC'
        layout = FREE if function == 10 else ALLOC
        if kind not in (1, 2) or len(data) < RPC.size + layout.size or captured != original:
            raise ValueError(f'invalid {action} record at {start}')
        version, signature, length, wire_fn, outer, private, sequence, _ = RPC.unpack_from(data)
        if wire_fn != function or length != original:
            raise ValueError(f'uncorrelated RPC header at {start}')
        record = {'record_offset': start, 'monotonic_ns': ns, 'rpc_sequence': sequence,
                  'rpc_version': version, 'rpc_signature': signature,
                  'rpc_outer_status': outer, 'rpc_private_status': private}
        if function == 10:
            client, parent, obj, status = FREE.unpack_from(data, RPC.size)
            if len(data) != RPC.size + FREE.size or parent:
                raise ValueError(f'bad Nouveau FREE payload at {start}')
            record.update(client=client, parent=parent, object=obj, status=status)
            key = (function, sequence, client, parent, obj)
        else:
            client, parent, obj, cls, status, param_bytes, reserved0, reserved1 = ALLOC.unpack_from(data, RPC.size)
            if len(data) != RPC.size + ALLOC.size + param_bytes:
                raise ValueError(f'bad RM_ALLOC parameter size at {start}')
            if cls not in CLASSES and not all_classes:
                continue
            params = data[RPC.size + ALLOC.size:]
            record.update(client=client, parent=parent, object=obj,
                          class_name=CLASSES.get(cls, f'0x{cls:x}'), status=status,
                          param_bytes=param_bytes, reserved=[reserved0, reserved1],
                          params_sha256=hashlib.sha256(params).hexdigest(), params_hex=params.hex())
            record['class'] = cls
            key = (function, sequence, client, parent, obj, cls)
        if kind == 1:
            if key in pending:
                raise ValueError(f'duplicate {action} request at {start}')
            pending[key] = record
        else:
            request = pending.pop(key, None)
            if request is None:
                raise ValueError(f'unpaired {action} reply at {start}')
            target = free_pairs if function == 10 else pairs
            target.append({'request': request, 'reply': record})
    if pending:
        actions = ', '.join(name for fn, name in ((10, 'FREE'), (103, 'RM_ALLOC'))
                            if any(key[0] == fn for key in pending))
        raise ValueError(f'{len(pending)} unpaired {actions} request(s)')
    counts = collections.Counter(p['request']['class_name'] for p in pairs)
    successful = sum(p['reply']['status'] == 0 and
                     p['reply']['rpc_outer_status'] == 0 and
                     p['reply']['rpc_private_status'] == 0 for p in pairs)
    return {'format': 'r535-gr-alloc-v8', 'snapshot_sha256': hashlib.sha256(raw).hexdigest(),
            'snapshot_bytes': len(raw), 'dropped_records': dropped,
            'truncated_records': truncated, 'pairs': pairs,
            'classes': dict(counts), 'successful_pairs': successful, 'free_pairs': free_pairs}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('snapshot', type=Path)
    args = parser.parse_args()
    print(json.dumps(decode(args.snapshot.read_bytes()), indent=2))


if __name__ == '__main__':
    main()
