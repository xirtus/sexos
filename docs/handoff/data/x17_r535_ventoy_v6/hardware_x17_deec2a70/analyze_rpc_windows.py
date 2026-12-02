#!/usr/bin/env python3
"""Summarize exact R535 v6 control/copy RPC windows without decoding RM params."""
import argparse
import collections
import hashlib
import json
import struct
from pathlib import Path

HEAD = struct.Struct('<8sIIII')
RECORD = struct.Struct('<QIIII')
RPC = struct.Struct('<8I')
FN = {10: 'FREE', 76: 'GSP_RM_CONTROL', 103: 'GSP_RM_ALLOC'}
CLASS = {0xc56f: 'AMPERE_CHANNEL_GPFIFO_A',
         0xc7b5: 'AMPERE_DMA_COPY_B',
         0xc797: 'AMPERE_B',
         0xc7c0: 'AMPERE_COMPUTE_B'}
CONTROL = {0xa06f0103: 'NVA06F_CTRL_CMD_GPFIFO_SCHEDULE',
           0xa06f0104: 'NVA06F_CTRL_CMD_BIND',
           0x90f10106: 'NV90F1_CTRL_CMD_VASPACE_COPY_SERVER_RESERVED_PDES',
           0x2080012b: 'NV2080_CTRL_CMD_GPU_PROMOTE_CTX'}


def inspect(path):
    raw = Path(path).read_bytes()
    magic, capacity, used, dropped, truncated = HEAD.unpack_from(raw)
    if magic != b'R535V5\0\0' or capacity != 65512 or used != len(raw)-24:
        raise ValueError(f'invalid snapshot: {path}')
    offset = 24
    classes = collections.Counter()
    commands = collections.Counter()
    functions = collections.Counter()
    reply_statuses = collections.Counter()
    shape = []
    c7b5_offsets = []
    while offset < len(raw):
        ns, kind, fn, original, captured = RECORD.unpack_from(raw, offset)
        end = offset + 24 + captured
        if end > len(raw) or captured != min(original, 8192) or kind not in (1, 2):
            raise ValueError(f'invalid record at {offset}: {path}')
        data = raw[offset+24:end]
        if len(data) < 32:
            raise ValueError(f'short RPC header at {offset}: {path}')
        version, signature, length, wire_fn, result, private, sequence, _ = RPC.unpack_from(data)
        if wire_fn != fn or length != original:
            raise ValueError(f'RPC header mismatch at {offset}: {path}')
        if kind == 2 and (result != 0 or private != 0):
            raise ValueError(f'nonzero outer reply result at {offset}: {path}')
        payload = data[32:]
        field = None
        if fn == 103:
            if len(payload) < 32:
                raise ValueError(f'short RM_ALLOC at {offset}: {path}')
            field = struct.unpack_from('<I', payload, 12)[0]
            status = struct.unpack_from('<I', payload, 16)[0]
            if kind == 1:
                classes[f'{field:#x}'] += 1
                if field == 0xc7b5:
                    c7b5_offsets.append(offset)
            else:
                reply_statuses[f'RM_ALLOC:{status:#x}'] += 1
        elif fn == 76:
            if len(payload) < 24:
                raise ValueError(f'short RM_CONTROL at {offset}: {path}')
            field = struct.unpack_from('<I', payload, 8)[0]
            status = struct.unpack_from('<I', payload, 12)[0]
            if kind == 1:
                commands[f'{field:#x}'] += 1
            else:
                reply_statuses[f'RM_CONTROL:{status:#x}'] += 1
        functions[f'{FN.get(fn, str(fn))}:{"request" if kind == 1 else "reply"}'] += 1
        shape.append((kind, fn, field, original))
        offset = end
    return {
        'snapshot_sha256': hashlib.sha256(raw).hexdigest(),
        'bytes': len(raw), 'records': len(shape), 'dropped': dropped,
        'truncated': truncated, 'functions': dict(sorted(functions.items())),
        'alloc_classes': dict(sorted(classes.items())),
        'rm_controls': dict(sorted(commands.items())),
        'reply_statuses': dict(sorted(reply_statuses.items())),
        'ampere_dma_copy_b_request_record_offsets': c7b5_offsets,
        'shape': shape,
    }


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('control', type=Path)
parser.add_argument('copy', type=Path)
args = parser.parse_args()
control = inspect(args.control)
copy = inspect(args.copy)
same = control.pop('shape') == copy.pop('shape')
print(json.dumps({'control': control, 'copy': copy,
                  'record_shapes_identical': same,
                  'class_names': {hex(k): v for k, v in CLASS.items()},
                  'control_names': {hex(k): v for k, v in CONTROL.items()}}, indent=2))
