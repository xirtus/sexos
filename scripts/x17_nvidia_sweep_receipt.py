#!/usr/bin/env python3
"""Verify two completed RTX 3070 sweep requests in one x17 Tether transcript."""
import argparse
import json
from pathlib import Path
import re


SWEEP = '[nvidia.copy.sweep] '
COPY = '[nvidia.copy.sysmem] '
ACCEPT = re.compile(r'accepted caller=(\d+) sequence=(\d+) seed=(\d+)(?: engine=(?:None|Some\((\d+)\)))?')
COMPLETE = re.compile(r'complete caller=(\d+) sequence=(\d+) pool=retained')
SKIP = re.compile(r'skipped caller=(\d+) sequence=(\d+) reason=unsupported_engine')
PREPARE = re.compile(
    r'prepare pass=(\d+) ce=(\d+) runlist=(\d+) chid=(\d+) seed=(0x[0-9a-f]+) '
    r'runqueue=0 method_bytes=(\d+) tail_bytes=(\d+)'
)
FENCE = 'fence gp_get=1 gp_put=1 value=0x1 bytes=64 guards=verified'
TERMINAL = 'terminal_sys_fence value=0x2'
FREE = r'(?:HeaderOnly|Object \{ client: 3251634177, object: \d+ \})'
LEGACY_STOP = re.compile(
    rf'stop cmd=0xa06f0112 b_immediate=0 ack=ok close=CloseReceipt '
    rf'\{{ copy_object: ({FREE}), channel: ({FREE}) \}}'
)
STOP = re.compile(
    r'stop cmd=0xa06f0112 b_immediate=0 ack=ok '
    r'copy_free=(?:None|Some\((\d+)\)) channel_free=(?:None|Some\((\d+)\))'
)


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def batch(lines, caller, sequence, seed, engine, version):
    overflow = r' unit_overflows=\d+' if version >= 88 else r'(?: unit_overflows=\d+)?'
    require(any(COPY in line and re.fullmatch(
        r'vtd did=[1-9]\d* stable_drained=(\d+) classified_zero=\1 quiet_ms=250' + overflow,
        line.removeprefix(COPY),
    ) for line in lines), 'missing stable classified VT-d baseline')
    stages = []
    for line in lines:
        if line.startswith(COPY):
            payload = line.removeprefix(COPY)
            require(not payload.startswith(('prepare_failed ', 'stopped ', 'unavailable ')),
                    f'copy halted during request {sequence}')
            if payload.startswith(('prepare ', 'submitted ', 'fence ', 'terminal_sys_fence ', 'stop ')):
                stages.append(payload)
    pass_stages = 5 if version >= 89 else 4
    require(len(stages) == 2 * pass_stages, f'expected two complete copy passes in request {sequence}')
    passes = []
    for offset, expected_seed in zip((0, pass_stages), (seed, seed ^ 0xff)):
        prep = PREPARE.fullmatch(stages[offset])
        require(prep, f'missing copy preparation in request {sequence}')
        ordinal, ce, runlist, chid, raw_seed, method, tail = (int(value, 0) for value in prep.groups())
        require(expected_seed == raw_seed and chid == ordinal * 8 and method > 0 and tail > 0,
                f'mismatched copy preparation in request {sequence}')
        require(0 <= ce < 10 and (engine is None or ce == engine),
                f'wrong copy engine in request {sequence}')
        require(not passes or (ce, runlist) == (passes[0]['engine'], passes[0]['runlist']),
                f'copy route changed during request {sequence}')
        require(stages[offset + 1] == f'submitted ce={ce} chid={chid} entries=1 bytes=64',
                f'wrong submission in request {sequence}')
        require(stages[offset + 2] == FENCE, f'wrong fence in request {sequence}')
        if version >= 89:
            require(stages[offset + 3] == TERMINAL, f'wrong terminal SYS fence in request {sequence}')
        compact = version >= 89
        stop = (STOP if compact else LEGACY_STOP).fullmatch(stages[offset + pass_stages - 1])
        require(stop, f'missing STOP and both FREE acknowledgements in request {sequence}')
        for reply, handle in zip(stop.groups(), (0x7777 + ordinal, 0xf1f00000 | chid)):
            matches_handle = (reply is None or int(reply) == handle) if compact else (
                reply == 'HeaderOnly' or reply.endswith(f'object: {handle} }}'))
            require(matches_handle,
                    f'FREE acknowledgement for another object in request {sequence}')
        passes.append(dict(pass_number=ordinal, engine=ce, runlist=runlist, channel=chid,
                           seed=raw_seed, remaining_dma_bytes=tail))
    return dict(caller=caller, sequence=sequence, seed=seed, requested_engine=engine, passes=passes)


def inspect(transcript, version=87):
    # Filtered `hw` output may indent a continuation after its 100-byte wrap.
    lines = re.sub(r'\n  +', ' ', transcript).splitlines()
    boots = {m[1] for line in lines if (m := re.fullmatch(r'\[boot\.kernel_entry\] tsc=(\d+)', line))}
    require(len(boots) == 1, 'expected one kernel boot identity')
    versions = {int(m[1]) for line in lines if (m := re.match(
        r'\[files\.update\.healthy\] slot=\w trial=None version=(\d+) .*\b(?:ok|unchanged)=1\b', line
    ))}
    require(versions == {version}, f'expected the accepted v{version} boot')
    require(any(line.startswith('[nvidia.gpu] vendor=0x10de device=0x24dd ') for line in lines),
            'missing x17 RTX 3070 PCI identity')
    require('[sexgpu-nv.start] firmware=535.113.01' in lines,
            'missing the pinned R535 firmware start')
    ready = next((i for i, line in enumerate(lines) if line == SWEEP + 'ready'), None)
    require(ready is not None, 'missing resident sweep readiness')
    checked = {}
    skipped = set()
    pending = None
    for index, line in enumerate(lines[ready + 1:], ready + 1):
        if not line.startswith(SWEEP):
            continue
        payload = line.removeprefix(SWEEP)
        if match := ACCEPT.fullmatch(payload):
            require(pending is None, 'overlapping accepted sweep requests')
            caller, sequence, seed = map(int, match.groups()[:3])
            engine = None if match[4] is None else int(match[4])
            require(sequence > 0 and 0 <= seed <= 255 and (engine is None or 0 <= engine < 10),
                    'invalid accepted sweep request')
            pending = caller, sequence, seed, engine, index
        elif match := COMPLETE.fullmatch(payload):
            key = tuple(map(int, match.groups()))
            if pending is None and key in checked:
                continue  # A focused Spindle status query can repeat the final record.
            require(pending is not None and key == pending[:2], 'uncorrelated completion')
            caller, sequence, seed, engine, start = pending
            result = batch(lines[start + 1:index], caller, sequence, seed, engine, version)
            require(key not in checked or checked[key] == result, 'conflicting replay of a sweep')
            checked[key] = result
            pending = None
        elif match := SKIP.fullmatch(payload):
            key = tuple(map(int, match.groups()))
            if pending is None and key in skipped:
                continue
            require(pending is not None and key == pending[:2] and pending[3] is not None,
                    'uncorrelated unsupported engine')
            require(not any(line.startswith((
                COPY + 'prepare ', COPY + 'prepare_failed ', COPY + 'submitted ',
                COPY + 'fence ', COPY + 'terminal_sys_fence ', COPY + 'stop ',
                COPY + 'stopped ', COPY + 'unavailable ',
            )) for line in lines[pending[4] + 1:index]), 'skipped request emitted work')
            skipped.add(key)
            pending = None
        elif payload.startswith(('stopped ', 'unavailable ')):
            raise ValueError(payload)
    require(pending is None and len(checked) == 2, 'expected two distinct completed sweeps')
    results = list(checked.values())
    require(results[0]['seed'] != results[1]['seed'], 'sweep seeds must differ')
    passes = [item for result in results for item in result['passes']]
    require([item['pass_number'] for item in passes] == [0, 1, 2, 3], 'non-distinct pass ordinals')
    sizes = [item['remaining_dma_bytes'] for item in passes]
    require(all(first > second for first, second in zip(sizes, sizes[1:])), 'DMA tail did not advance')
    return dict(boot_tsc=int(next(iter(boots))), version=version, dma_pool_retained=True, sweeps=results)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('session', type=Path)
    parser.add_argument('--version', type=int, default=87)
    args = parser.parse_args()
    try:
        print(json.dumps(inspect(args.session.read_text(errors='replace'), args.version), indent=2))
    except (OSError, ValueError) as exc:
        parser.exit(1, f'Incomplete x17 NVIDIA sweep receipt: {exc}\n')
