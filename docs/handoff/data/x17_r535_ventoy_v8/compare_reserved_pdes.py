#!/usr/bin/env python3
"""Compare a v175 reserved-PDE exchange with an explicitly selected Linux pair."""
import argparse
import hashlib
import json
import re
import struct
from pathlib import Path

from extract_vas import COMMAND, CONTROL, LEVEL_BYTES, PARAM_BYTES, decode

FRAME_BYTES = CONTROL.size + PARAM_BYTES
ROW_BYTES = 16
ROWS = FRAME_BYTES // ROW_BYTES
PREFIX = '[nvidia.gr.fresh_vas] phase=control_raw'
ROW = re.compile(r'_row side=(request|reply) offset=0x([0-9a-f]+) '
                 r'data=\[([0-9a-f]{2}(?:, [0-9a-f]{2}){15})\]')
HEADERS = {
    f' side=request bytes={FRAME_BYTES} rows={ROWS} complete=1': 'request',
    f' side=reply bytes=Some({FRAME_BYTES}) complete=1': 'reply',
}


def sexos_frames(log: str) -> dict[str, bytes]:
    frames = {}
    prefix_length = len(PREFIX)
    for line in log.splitlines():
        if not line.startswith(PREFIX):
            continue
        record = line[prefix_length:]
        if record in HEADERS:
            side = HEADERS[record]
            if side in frames:
                raise ValueError(f'duplicate SexOS {side} header')
            frames[side] = bytearray()
            continue
        row = ROW.fullmatch(record)
        if row is None:
            raise ValueError(f'invalid or incomplete SexOS raw control record: {line}')
        side, offset, data = row.groups()
        if side not in frames or int(offset, 16) != len(frames[side]) or len(frames[side]) >= FRAME_BYTES:
            raise ValueError(f'missing, duplicated or out-of-order SexOS {side} row')
        frames[side].extend(bytes.fromhex(data.replace(',', '')))
    if any(len(frames.get(side, b'')) != FRAME_BYTES for side in ('request', 'reply')):
        raise ValueError('incomplete SexOS exchange: expected 13 rows per side')
    return {side: bytes(frame) for side, frame in frames.items()}


def sexos_exchange(log: str) -> tuple[dict, dict[str, bytes]]:
    frames = sexos_frames(log)
    identity = None
    for side, frame in frames.items():
        client, vas, command, status, length, flags = CONTROL.unpack_from(frame)
        if not client or not vas or client == vas or command != COMMAND or length != PARAM_BYTES:
            raise ValueError(f'invalid SexOS {side} control header')
        if status != 0:
            raise ValueError(f'nonzero SexOS {side} control status: {status:#x}')
        current = dict(client=client, vas=vas, flags=flags)
        if identity is not None and current != identity:
            raise ValueError('uncorrelated SexOS control reply')
        identity = current
    params = {side: frame[CONTROL.size:] for side, frame in frames.items()}
    if params['request'] != params['reply']:
        raise ValueError('SexOS control reply changed the parameters')
    return identity, params


def fields(params: bytes) -> tuple[dict, dict]:
    subdevice, subdevice_id, page_size, va_lo, va_hi, count = struct.unpack_from('<IIQQQI', params)
    if count not in (2, 3) or page_size != 0x20000000 or va_hi < va_lo:
        raise ValueError('invalid reserved-PDE parameter shape')
    layout = dict(subdevice_selector='handle' if subdevice else 'index',
                  subdevice_id=subdevice_id, page_size=page_size,
                  range_bytes=va_hi - va_lo + 1, va_start_offset=va_lo % page_size,
                  va_end_offset=(va_hi + 1) % page_size, level_count=count,
                  header_padding=params[36:40].hex(), levels=[],
                  unused_levels=params[40 + count * LEVEL_BYTES:].hex())
    addresses = dict(subdevice_handle=subdevice, va_lo=va_lo, va_hi=va_hi, level_physical=[])
    for offset in range(40, 40 + count * LEVEL_BYTES, LEVEL_BYTES):
        physical, size, aperture, shift = struct.unpack_from('<QQIB', params, offset)
        layout['levels'].append(dict(size=size, aperture=aperture, page_shift=shift,
                                     padding=params[offset + 21:offset + LEVEL_BYTES].hex()))
        addresses['level_physical'].append(physical)
    return layout, addresses


def compare_params(linux: bytes, sexos: bytes) -> dict:
    linux_layout, linux_addresses = fields(linux)
    sexos_layout, sexos_addresses = fields(sexos)
    return dict(exact_match=linux == sexos, normalized_match=linux_layout == sexos_layout,
                byte_differences=[dict(offset=offset, linux=before, sexos=after)
                                  for offset, (before, after) in enumerate(zip(linux, sexos))
                                  if before != after],
                linux=dict(params_hex=linux.hex(), layout=linux_layout, addresses=linux_addresses),
                sexos=dict(params_hex=sexos.hex(), layout=sexos_layout, addresses=sexos_addresses))


def compare(log: str, raw: bytes, pair_index: int) -> dict:
    identity, params = sexos_exchange(log)
    snapshot = decode(raw)
    if not 0 <= pair_index < len(snapshot['pairs']):
        raise ValueError('Linux VAS pair index out of range')
    pair = snapshot['pairs'][pair_index]
    request, reply = pair['request'], pair['reply']
    # Linux request RPC result words are pending sentinels in the v6 capture.
    if request['control_status'] or any(reply[key] for key in
                                        ('control_status', 'rpc_outer_status', 'rpc_private_status')):
        raise ValueError('selected Linux VAS pair has a nonzero completion status')
    return dict(format='r535-v175-reserved-pde-comparison-v1',
                linux_snapshot_sha256=snapshot['snapshot_sha256'],
                sexos_log_sha256=hashlib.sha256(log.encode()).hexdigest(),
                linux_pair_index=pair_index,
                linux_identity={key: request[key] for key in ('client', 'vas', 'rpc_sequence')},
                linux_record_offsets={side: pair[side]['record_offset'] for side in pair},
                sexos_identity=identity,
                golden_ownership='unverified by this comparison',
                **{side: compare_params(bytes.fromhex(pair[side]['params_hex']), payload)
                   for side, payload in params.items()})


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('sexos_log', type=Path)
    parser.add_argument('linux_snapshot', type=Path)
    parser.add_argument('--pair-index', required=True, type=int, help='zero-based Linux VAS pair index')
    args = parser.parse_args()
    try:
        result = compare(args.sexos_log.read_bytes().decode(), args.linux_snapshot.read_bytes(),
                         args.pair_index)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    main()
