#!/usr/bin/env python3
"""Compare a SexOS 35-row PROMOTE_CTX dump with a lossless R535 Linux snapshot.

This reports wire fields and byte offsets; it does not equate child and golden
contexts or declare a difference erroneous without a matching Linux golden run.
"""
import argparse
import hashlib
import json
import re
import struct
from pathlib import Path

from extract_promotion import decode, ENTRY

ROW = re.compile(r'^\[nvidia\.gr\.golden\] phase=promotion_request_row '
                 r'offset=0x([0-9a-f]+) data=\[([^]]+)\]$')


def sexos_params(log: str) -> bytes:
    rows = []
    for line in log.splitlines():
        match = ROW.fullmatch(line)
        if not match:
            continue
        offset = int(match.group(1), 16)
        if offset == 0 and rows:
            break
        data = bytes(int(word.strip(), 16) for word in match.group(2).split(','))
        if offset != len(rows) * 16 or len(data) != 16:
            raise ValueError('SexOS promotion rows are missing, duplicated or short')
        rows.append(data)
    result = b''.join(rows)
    if len(result) != 560:
        raise ValueError(f'incomplete SexOS promotion request: {len(result)} bytes')
    return result


def entries(params: bytes) -> list[dict]:
    count = struct.unpack_from('<I', params, 40)[0]
    if not 1 <= count <= 16:
        raise ValueError('invalid entry count')
    result = []
    for index in range(count):
        physical, va, size, attr, buffer_id, init, nonmapped = ENTRY.unpack_from(params, 48 + index * ENTRY.size)
        result.append(dict(index=index, id=buffer_id, gpu_physical=physical, gpu_va=va,
                           bytes=size, physical_attr=attr, initialize=init, nonmapped=nonmapped))
    return result


def compare(log: str, raw: bytes, pair_index: int) -> dict:
    sexos = sexos_params(log)
    oracle = decode(raw)
    if pair_index >= len(oracle['pairs']):
        raise ValueError('Linux pair index out of range')
    linux = bytes.fromhex(oracle['pairs'][pair_index]['request']['params_hex'])
    header_diffs = []
    for offset in range(0, 48, 4):
        before, after = struct.unpack_from('<I', linux, offset)[0], struct.unpack_from('<I', sexos, offset)[0]
        if before != after:
            header_diffs.append(dict(offset=offset, linux=before, sexos=after))
    return dict(linux_snapshot_sha256=oracle['snapshot_sha256'],
                linux_request_record_offset=oracle['pairs'][pair_index]['request']['record_offset'],
                linux_params_sha256=hashlib.sha256(linux).hexdigest(),
                sexos_params_sha256=hashlib.sha256(sexos).hexdigest(),
                header_diffs=header_diffs,
                linux_entries=entries(linux), sexos_entries=entries(sexos),
                linux_entry_ids=[e['id'] for e in entries(linux)],
                sexos_entry_ids=[e['id'] for e in entries(sexos)])


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('sexos_log', type=Path)
    parser.add_argument('linux_snapshot', type=Path)
    parser.add_argument('--pair-index', type=int, default=0)
    args = parser.parse_args()
    print(json.dumps(compare(args.sexos_log.read_bytes().decode('utf-8', 'replace'),
                             args.linux_snapshot.read_bytes(), args.pair_index), indent=2))


if __name__ == '__main__':
    main()
