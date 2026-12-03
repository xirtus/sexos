#!/usr/bin/env python3
"""Correlate a golden R535 GR promotion and its reserved PDEs in one raw snapshot."""
import argparse
import hashlib
import json
import struct
from collections import defaultdict
from pathlib import Path

import extract_alloc
import extract_promotion
import extract_vas

MAX_SNAPSHOT = 65536
CHANNEL_BYTES = 360
CHANNEL_VAS_OFFSET = 0x1c
SOURCE_BASE = 'https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/nouveau/'
SOURCE_HASHES = {
    'nvkm/engine/gr/r535.c':
        '201300c373b0f83f7bddbeec108abc7b5c7be65cad955e88cca2592860e37524',
    'nvkm/subdev/mmu/r535.c':
        '14efdf3a261f1944db9deb8e80b14454d5a5dce630f1b8771ac67dc44aab55e2',
    'nvkm/subdev/gsp/r535.c':
        'dd85cfb54bafb27e8e3cbffd3095846612a8dfcfa406502f78852cb5920bc69a',
    'include/nvrm/535.113.01/common/sdk/nvidia/inc/alloc/alloc_channel.h':
        '95425076a80e5f4a6dc499598521b0b1e645407d24ebb36a0037c9a8b0f39530',
    'include/nvrm/535.113.01/common/sdk/nvidia/inc/ctrl/ctrl90f1.h':
        'b06baf39336114e01c2372b365f2b55944f4478c37f2717fae0973b614710dc4',
    'include/nvrm/535.113.01/nvidia/generated/g_rpc-structures.h':
        '14c81295cabdfc733e079d81b6a1e1c0343d3fb31767c0af268ddc04df8655ea',
}


def offsets(pair: dict) -> list[int]:
    return [pair[side]['record_offset'] for side in ('request', 'reply')]


def succeeded(pair: dict, status: str) -> bool:
    reply = pair['reply']
    return not (reply[status] or reply['rpc_outer_status'] or reply['rpc_private_status'])


class Unresolved(ValueError):
    def __init__(self, status: str, reason: str):
        self.status = status
        super().__init__(reason)


def lineage(promotion: dict, allocations: dict, controls: dict, result: dict) -> dict:
    request = promotion['request']
    limit = request['record_offset']
    client = request['client']
    candidates = result['candidates']

    def select(label: str, pairs: list[dict], before: int, status_field: str) -> dict:
        # Keep all matching successful operations whose requests precede the
        # promotion, including those that overlap the expected producer/consumer edge.
        possible = [pair for pair in pairs if offsets(pair)[0] < limit
                    and succeeded(pair, status_field)]
        candidates[label] = [offsets(pair) for pair in possible]
        if len(possible) > 1:
            raise Unresolved('ambiguous', f'multiple {label} pairs without a lifecycle edge')
        if not possible or offsets(possible[0])[1] >= before:
            raise Unresolved('incomplete', f'no completed {label} pair before its consumer')
        return possible[0]

    def allocation(label: str, obj: int, cls: int, before: int,
                   parent: int | None = None) -> dict:
        pair = select(label, allocations.get((client, obj), []), before, 'status')
        req = pair['request']
        if req['class'] != cls or (parent is not None and req['parent'] != parent):
            raise Unresolved('incomplete', f'inconsistent {label} allocation class or parent')
        return pair

    if not succeeded(promotion, 'control_status'):
        raise Unresolved('incomplete', 'golden promotion failed')
    if request['channel_client'] != client or request['engine'] != 1:
        raise Unresolved('incomplete', 'promotion lacks the expected same-client GR channel')
    if promotion['reply']['entry_count'] != request['entry_count']:
        raise Unresolved('incomplete', 'promotion reply changes the entry count')
    # The upstream direct golden path allocates this C56F under the VMM device.
    channel = allocation('channel', request['channel'], 0xc56f, limit)
    chan_req = channel['request']
    if any(channel[side]['param_bytes'] != CHANNEL_BYTES for side in ('request', 'reply')):
        raise Unresolved('incomplete', 'unexpected R535 C56F parameter size')
    vas = struct.unpack_from('<I', bytes.fromhex(chan_req['params_hex']), CHANNEL_VAS_OFFSET)[0]
    if not vas:
        raise Unresolved('incomplete', 'C56F request lacks an explicit hVASpace')
    result['vas_handle'] = vas
    device_handle = chan_req['parent']
    pde = select('reserved_pde', controls.get((client, vas), []),
                 offsets(channel)[0], 'control_status')
    vmm = allocation('vas', vas, 0x90f1, offsets(pde)[0], device_handle)
    subdevice = allocation('subdevice', request['subdevice'], 0x2080, limit, device_handle)
    device = allocation('device', device_handle, 0x80,
                        min(offsets(channel)[0], offsets(vmm)[0], offsets(subdevice)[0]), client)
    root = allocation('client_root', client, 0x0, offsets(device)[0], client)
    return {name: offsets(pair) for name, pair in (
        ('client_root', root), ('device', device), ('subdevice', subdevice),
        ('vas', vmm), ('reserved_pde', pde), ('channel', channel),
    )}


def correlate(raw: bytes) -> dict:
    alloc = extract_alloc.decode(raw, all_classes=True)
    pdes = extract_vas.decode(raw)
    promotion = extract_promotion.decode(raw)
    allocations = defaultdict(list)
    controls = defaultdict(list)
    for pair in alloc['pairs']:
        req = pair['request']
        allocations[req['client'], req['object']].append(pair)
    for pair in pdes['pairs']:
        req = pair['request']
        controls[req['client'], req['vas']].append(pair)

    results = []
    for pair in promotion['pairs']:
        if pair['kind'] != 'golden':
            continue
        req = pair['request']
        result = {
            'promotion': offsets(pair), 'client': req['client'],
            'same_client_pde_observations': [
                offsets(pde) for pde in pdes['pairs']
                if pde['request']['client'] == req['client']
            ],
            'same_client_shared_vas_observations': [
                {'vas': vas, 'pairs': [offsets(pde) for pde in pairs]}
                for (client, vas), pairs in controls.items()
                if client == req['client'] and len(pairs) > 1
            ],
            'candidates': {},
        }
        try:
            result['links'] = lineage(pair, allocations, controls, result)
            result['status'] = 'correlated'
        except Unresolved as error:
            result.update(status=error.status, reason=str(error))
        results.append(result)

    # An oracle needs exactly one successful, unambiguous golden chain.
    status = 'incomplete'
    if any(result['status'] == 'ambiguous' for result in results) or len(results) > 1:
        status = 'ambiguous'
    elif results:
        status = results[0]['status']
    exact_records = {}
    for decoded in (alloc, pdes, promotion):
        for pair in decoded['pairs']:
            for offset in offsets(pair):
                header = extract_promotion.RECORD
                _, _, _, _, captured = header.unpack_from(raw, offset)
                exact_records[offset] = raw[offset:offset + header.size + captured].hex()
    return {
        'record_hex_by_offset': dict(sorted(exact_records.items())),
        'format': 'r535-golden-alloc-correlation-v1',
        'status': status,
        'snapshot_sha256': hashlib.sha256(raw).hexdigest(),
        'layout_sources_sha256': {SOURCE_BASE + path: sha for path, sha in SOURCE_HASHES.items()},
        'allocation_decode': alloc, 'reserved_pde_decode': pdes, 'promotion_decode': promotion,
        'golden': results,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('snapshot', type=Path, help='single raw boot.bin with all exchanges')
    args = parser.parse_args()
    try:
        with args.snapshot.open('rb') as snapshot:
            report = correlate(snapshot.read(MAX_SNAPSHOT + 1))
    except (ValueError, OSError) as error:
        parser.exit(2, f'{parser.prog}: {error}\n')
    print(json.dumps(report, indent=2))
    return 0 if report['status'] == 'correlated' else 1


if __name__ == '__main__':
    raise SystemExit(main())
