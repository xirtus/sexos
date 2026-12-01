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
FLUSH_PUBLISHED = re.compile(
    r'\[nvidia\.fb_flush\] phase=published bus=(0x[0-9a-f]+) did=([1-9]\d*) '
    r'before_low=(0x[0-9a-f]+) before_high=(0x[0-9a-f]+) '
    r'low=(0x[0-9a-f]+) high=(0x[0-9a-f]+)'
)
BOOT_VTD = re.compile(
    r'\[nvidia\.iommu\] phase=(\S+) did=([1-9]\d*) drained_faults=(\d+) '
    r'page_zero_reads=(\d+) other_faults=(\d+) unit_overflows=(?:Some\((\d+)\)|None)'
)
FLUSH_VTD_PHASES = ('before_command', 'booter', 'init_done', 'after_rm', 'idle_5s')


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


def hardware_lines(transcript):
    # Filtered `hw` output may indent a continuation after its 100-byte wrap.
    return re.sub(r'\n  +', ' ', transcript).splitlines()


def boot_identity(lines, version):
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
    return int(next(iter(boots)))


def inspect_flush(transcript, version=94):
    """Verify the programmed flush page and classify boot VT-d independently of copies."""
    lines = hardware_lines(transcript)
    boot = boot_identity(lines, version)
    programs = {match.groups() for line in lines if (match := FLUSH_PUBLISHED.fullmatch(line))}
    require(len(programs) == 1, 'expected one GA104 flush-page publication')
    bus, domain, original_low, original_high, low, high = (int(field, 0) for field in programs.pop())
    require(0 < bus < 1 << 40 and bus % 4096 == 0 and original_high == high == 0 and low == bus >> 8,
            'flush-page readback disagrees with the DMA address')
    for phase in ('riscv', 'booter', 'init_done'):
        readback = (f'[nvidia.fb_flush] phase={phase} low={low:#010x} high={high:#010x} '
                    f'expected={low:#010x} ok=1')
        require(readback in lines, f'missing {phase} flush-page readback')

    checkpoints = {}
    for line in lines:
        if not (match := BOOT_VTD.fullmatch(line)) or match[1] not in FLUSH_VTD_PHASES:
            continue
        phase = match[1]
        did, drained, zero, other = map(int, match.groups()[1:5])
        overflows = None if match[6] is None else int(match[6])
        require(did == domain and drained == zero + other, f'inconsistent VT-d counters at {phase}')
        sample = dict(drained=drained, page_zero=zero, other=other, unit_overflows=overflows)
        require(phase not in checkpoints or checkpoints[phase] == sample, f'conflicting VT-d counters at {phase}')
        checkpoints[phase] = sample
    require(tuple(checkpoints) == FLUSH_VTD_PHASES, 'missing or out-of-order flush-page VT-d checkpoints')
    for previous, current in zip(FLUSH_VTD_PHASES, FLUSH_VTD_PHASES[1:]):
        for field in ('drained', 'page_zero', 'other', 'unit_overflows'):
            start, end = checkpoints[previous][field], checkpoints[current][field]
            if start is not None and end is not None:
                require(start <= end, f'VT-d counters regressed at {current}')
    before, after = checkpoints['before_command'], checkpoints['idle_5s']
    new_zero = after['page_zero'] - before['page_zero']
    if new_zero:
        outcome = 'page_zero_observed'
    elif any(sample['unit_overflows'] is None for sample in checkpoints.values()) or (
        after['unit_overflows'] != before['unit_overflows']
    ):
        outcome = 'inconclusive_overflow'
    else:
        outcome = 'no_new_page_zero_observed'
    return dict(boot_tsc=boot, version=version, dma_bus=bus, domain=domain, original_low=original_low,
                through_phase='idle_5s', new_page_zero_reads=new_zero, outcome=outcome, checkpoints=checkpoints)


def inspect(transcript, version=87):
    lines = hardware_lines(transcript)
    boot = boot_identity(lines, version)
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
    return dict(boot_tsc=boot, version=version, dma_pool_retained=True, sweeps=results)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('session', type=Path)
    parser.add_argument('--version', type=int)
    parser.add_argument('--flush', action='store_true', help='verify flush programming and boot VT-d counters')
    args = parser.parse_args()
    try:
        verify = inspect_flush if args.flush else inspect
        version = args.version if args.version is not None else (94 if args.flush else 87)
        print(json.dumps(verify(args.session.read_text(errors='replace'), version), indent=2))
    except (OSError, ValueError) as exc:
        parser.exit(1, f'Incomplete x17 NVIDIA sweep receipt: {exc}\n')
