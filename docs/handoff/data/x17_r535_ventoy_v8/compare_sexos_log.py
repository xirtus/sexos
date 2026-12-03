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


def structural_fields(params: bytes) -> dict:
    """Fields whose values can be compared across independent GPU boots.

    Handles and absolute GPU addresses are intentionally excluded.  The
    relative VA offsets are reported separately because different allocators
    may choose different placements without violating the R535 ABI.
    """
    decoded = entries(params)
    return dict(engine_type=struct.unpack_from('<I', params, 0)[0],
                window_bytes=struct.unpack_from('<Q', params, 32)[0],
                entry_count=len(decoded),
                reserved_dword=struct.unpack_from('<I', params, 44)[0],
                entries=[{key: entry[key] for key in
                         ('id', 'bytes', 'physical_attr', 'initialize', 'nonmapped')}
                         for entry in decoded])


def address_shape(params: bytes) -> dict:
    """Alignment and relative placement observations, not validity claims."""
    window_va = struct.unpack_from('<Q', params, 24)[0]
    return dict(window_va_page_offset=window_va & 0xfff,
                entries=[dict(id=entry['id'],
                              physical_page_offset=entry['gpu_physical'] & 0xfff,
                              va_page_offset=entry['gpu_va'] & 0xfff,
                              va_from_window=entry['gpu_va'] - window_va)
                         for entry in entries(params)])


def compare(log: str, raw: bytes, pair_index: int | None, golden: bool = False) -> dict:
    sexos = sexos_params(log)
    oracle = decode(raw)
    if golden:
        indices = [i for i, pair in enumerate(oracle['pairs'])
                   if pair['kind'] == 'golden' and
                   pair['reply']['control_status'] == 0 and
                   pair['reply']['rpc_outer_status'] == 0 and
                   pair['reply']['rpc_private_status'] == 0]
        if not indices:
            raise ValueError('no successful Linux golden promotion pair')
        pair_index = indices[0]
    if pair_index is None or pair_index < 0:
        raise ValueError('Linux pair index required')
    if pair_index >= len(oracle['pairs']):
        raise ValueError('Linux pair index out of range')
    linux = bytes.fromhex(oracle['pairs'][pair_index]['request']['params_hex'])
    header_diffs = []
    for offset in range(0, 48, 4):
        before, after = struct.unpack_from('<I', linux, offset)[0], struct.unpack_from('<I', sexos, offset)[0]
        if before != after:
            header_diffs.append(dict(offset=offset, linux=before, sexos=after))
    linux_entries, sexos_entries = entries(linux), entries(sexos)
    linux_structural, sexos_structural = structural_fields(linux), structural_fields(sexos)
    linux_by_id = {entry['id']: entry for entry in linux_entries}
    sexos_by_id = {entry['id']: entry for entry in sexos_entries}
    entry_diffs = []
    for buffer_id in sorted(linux_by_id.keys() & sexos_by_id.keys()):
        left, right = linux_by_id[buffer_id], sexos_by_id[buffer_id]
        changed = {field: {'linux': left[field], 'sexos': right[field]}
                   for field in ('index', 'gpu_physical', 'gpu_va', 'bytes',
                                 'physical_attr', 'initialize', 'nonmapped')
                   if left[field] != right[field]}
        if changed:
            entry_diffs.append({'id': buffer_id, 'changed': changed})
    return dict(linux_snapshot_sha256=oracle['snapshot_sha256'],
                linux_pair_index=pair_index,
                linux_pair_kind=oracle['pairs'][pair_index]['kind'],
                linux_reply_control_status=oracle['pairs'][pair_index]['reply']['control_status'],
                linux_request_record_offset=oracle['pairs'][pair_index]['request']['record_offset'],
                linux_params_sha256=hashlib.sha256(linux).hexdigest(),
                sexos_params_sha256=hashlib.sha256(sexos).hexdigest(),
                structural_match=linux_structural == sexos_structural,
                linux_structural=linux_structural,
                sexos_structural=sexos_structural,
                linux_address_shape=address_shape(linux),
                sexos_address_shape=address_shape(sexos),
                header_diffs=header_diffs,
                linux_entries=linux_entries, sexos_entries=sexos_entries,
                linux_entry_ids=[e['id'] for e in linux_entries],
                sexos_entry_ids=[e['id'] for e in sexos_entries],
                linux_only_ids=sorted(linux_by_id.keys() - sexos_by_id.keys()),
                sexos_only_ids=sorted(sexos_by_id.keys() - linux_by_id.keys()),
                entry_diffs=entry_diffs)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('sexos_log', type=Path)
    parser.add_argument('linux_snapshot', type=Path)
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument('--pair-index', type=int, default=None)
    selection.add_argument('--golden', action='store_true',
                           help='select the first successful nine-entry Linux promotion')
    args = parser.parse_args()
    print(json.dumps(compare(args.sexos_log.read_bytes().decode('utf-8', 'replace'),
                             args.linux_snapshot.read_bytes(),
                             0 if args.pair_index is None and not args.golden else args.pair_index,
                             args.golden), indent=2))


if __name__ == '__main__':
    main()
