#!/usr/bin/env python3
"""Check at least two Spindle wake/park cycles in one x17 Tether session.

For GPIO proof, capture `hw gpu` immediately after each successful
`gpu nvidia status` and before the next power request.
"""
import argparse
import json
from pathlib import Path
import re

GPU = 'at=01:00.0'
GPU_NAME = 'name="GeForce RTX 3070 Laptop"'
BOUNDARY = '\n--- end of boot log head ---\n--- spindle ---\n'


def require(condition, detail):
    if not condition:
        raise ValueError(detail)


def cold(line):
    require(line.startswith(f'[gpu.power] {GPU} {GPU_NAME} action=off '), 'missing RTX 3070 park record')
    require(' state=d3cold ' in line and ' config_gone=1 ' in line,
            f'PCI configuration disappearance unconfirmed: {line}')
    count = re.search(r' resources_off=(\d+) ', line)
    require(count, 'missing firmware resource count')
    return int(count[1])


PG00 = r'\_SB_.PC00.PEG1.PG00'
EXPECTED_IDS = {'01:00.0': '10de:24dd', '01:00.1': '10de:228b'}
GPIO = re.compile(r'\[gpu\.gpio\] method=(GGOV|SGOV) op=(read|write) '
                  r'addr=(0x[0-9a-f]+) width=([1248]) value=(0x[0-9a-f]+) status=(0x[0-9a-f]+)')
IDENTITY = re.compile(r'\[gpu\.wake\.identity\] at=(\S+) id=([0-9a-f]{4}:[0-9a-f]{4})')


def exact_index(lines, predicate, description):
    matches = [i for i, line in enumerate(lines) if predicate(line)]
    require(len(matches) == 1, f'expected one {description}, found {len(matches)}')
    return matches[0]


def gpio_receipt(output, action, request, service, power):
    # Filtered hw wraps continuations with two spaces and replays older records.
    lines = re.sub(r'\n  +', ' ', output).splitlines()
    prefix = f'[gpu.request] {GPU} action={action} request='
    start = exact_index(lines, lambda line: line == prefix + str(request), 'desktop request start')
    end = exact_index(lines, lambda line: line == service, 'matching desktop completion')
    require(start < end and not any(line.startswith('[gpu.request] ') for line in lines[start + 1:end]),
            'overlapping GPU requests')
    lines = lines[start + 1:end]
    phase = 'wake' if action == 'on' else 'park'
    call = f'[gpu.{phase}] resource={PG00} '
    start = exact_index(lines, lambda line: line.startswith(call) and line.endswith(f' call_{action}=1'),
                        f'PG00._{action.upper()} invocation')
    method = f'[gpu.{phase}] {PG00}._{action.upper()} result=ok refused=0'
    end = exact_index(lines, lambda line: line == method, f'PG00._{action.upper()} completion')
    result_end = exact_index(lines, lambda line: line == power or (action == 'off' and line.startswith(power)),
                             'matching kernel or park summary')
    require(start < end < result_end, 'GPIO invocation and power result are out of order')
    gpio = []
    for index, line in enumerate(lines):
        if not line.startswith('[gpu.gpio] '):
            continue
        require(start < index < end, 'GPIO record outside the PG00 invocation')
        match = GPIO.fullmatch(line)
        require(match, f'malformed GPIO record: {line}')
        method, op, address, width, value, status = match.groups()
        require(status == '0x0', f'firmware memory window rejected GPIO access: {line}')
        gpio.append((method, op, int(address, 16), int(width), int(value, 16)))
    read = exact_index(gpio, lambda item: item[:2] == ('GGOV', 'read'), 'Dell rail pad output read')
    _, _, pad, width, _ = gpio[read]
    write = exact_index(gpio, lambda item: item[:4] == ('SGOV', 'write', pad, width),
                        'accepted write to the Dell rail pad')
    require(read < write, 'Dell rail pad write preceded its GGOV read')
    result = {'request': request, 'gpio_pad': f'{pad:#x}', 'gpio_output_bit': gpio[write][4] & 1}
    identities = []
    for index, line in enumerate(lines):
        if not line.startswith('[gpu.wake.identity] '):
            continue
        require(action == 'on' and end < index < result_end, 'PCI identity outside the wake restore')
        match = IDENTITY.fullmatch(line)
        require(match, f'malformed PCI identity: {line}')
        identities.append(match.groups())
    if action == 'on':
        require(sorted(identities) == sorted(EXPECTED_IDS.items()), f'unexpected restored PCI identities: {identities}')
        result['restored_pci_ids'] = dict(identities)
    return result


def inspect(text, *, require_gpio=False):
    text = text.replace('\r\n', '\n')
    require(text.count(BOUNDARY) == 1 and text.count('SEXOS-TETHER 1\n') == 1,
            'expected one Tether boot header and one Spindle stream')
    head, stream = text.split(BOUNDARY)
    require(re.search(r'^\[gpu\.found\] at=01:00\.0 vendor=10de device=24dd ', head, re.M), 'missing RTX census')
    require(re.search(r'^\[hw\.device\] 01:00\.1 10de:228b ', head, re.M), 'missing HDA boot census')
    boot = [line for line in head.splitlines() if line.startswith(f'[gpu.power] {GPU} {GPU_NAME} action=off ')]
    require(boot, 'missing boot park')
    result = {'boot_resources_off': cold(boot[-1]), 'cycles': []}
    commands = re.split(r'^remote> ([^\n]*)\n', stream, flags=re.M)
    pending = None
    steps = 0
    evidence_pending = None
    last_request = 0
    rail = {}
    for command, output in zip(commands[1::2], commands[2::2]):
        if command in ('gpu nvidia on', 'gpu nvidia off'):
            require(pending is None and evidence_pending is None, 'another power request preceded the completed status receipt')
            action = command.split()[-1]
            require(action == ('on', 'off')[steps % 2], f'unexpected action {action} at step {steps + 1}')
            require(f'Asked the firmware to turn the NVIDIA GPU {action}.' in output, f'{action} was not queued')
            pending = action
        elif command == 'gpu nvidia status' and pending:
            # newest() wraps both reports at spaces and can truncate the optional steps after 256 bytes.
            joined = ' '.join(output.splitlines())
            records = re.split(r'(?=\[(?:sexacpi\.gpu|gpu\.power)\])', joined)
            service = [r.strip() for r in records if r.startswith('[sexacpi.gpu]')]
            power = [r.strip() for r in records if r.startswith('[gpu.power]')]
            require(len(service) <= 1 and len(power) <= 1, 'ambiguous status response')
            if not service:
                continue
            if f' action={pending} ' not in service[0]:
                continue  # Previous transition still visible. Allow another status poll.
            expected = 'restored=1 answers=1' if pending == 'on' else 'answers=0'
            status_prefix = f'[sexacpi.gpu] {GPU} {GPU_NAME} action={pending} ok=1 {expected} by=desktop'
            status = re.fullmatch(re.escape(status_prefix) + r'(?: request=([1-9]\d*))?', service[0])
            require(status, f'unsuccessful or incomplete desktop receipt: {service[0]}')
            if require_gpio:
                require(status[1], 'desktop status has no request ID')
                request = int(status[1])
                require(request > last_request, 'stale or repeated desktop status')
                last_request = request
                evidence_pending = (pending, request, service[0], power[0] if power else '')
            require(power, 'missing power record for desktop receipt')
            if pending == 'on':
                wake = re.fullmatch(r'\[gpu\.power\] at=01:00\.0 action=on ok=1 cold=([01]) waited_ms=(\d+)', power[0])
                require(wake, f'missing kernel restore receipt: {power[0]}')
                result['cycles'].append({'wake_cold': int(wake[1]), 'waited_ms': int(wake[2])})
            else:
                count = cold(power[0])
                require(not require_gpio or count > 0, 'no ACPI power resource reported off after park')
                result['cycles'][-1]['park_resources_off'] = count
            pending = None
            steps += 1
        elif command == 'hw gpu' and evidence_pending is not None:
            evidence = gpio_receipt(output, *evidence_pending)
            action = evidence_pending[0]
            state = (evidence['gpio_pad'], evidence['gpio_output_bit'])
            require(action not in rail or rail[action] == state, 'inconsistent Dell rail pad or output bit')
            rail[action] = state
            if len(rail) == 2:
                require(rail['on'][0] == rail['off'][0] and rail['on'][1] != rail['off'][1],
                        'wake and park did not write opposite output levels to the same pad')
            result['cycles'][-1][f'{action}_receipt'] = evidence
            evidence_pending = None
    require(steps >= 4 and steps % 2 == 0 and pending is None and evidence_pending is None,
            f'{steps} desktop transitions; pending={pending}; awaiting GPIO snapshot={evidence_pending is not None}')
    result['gpio_evidence'] = 'pad_output_writes_accepted' if require_gpio else 'not_checked'
    result['physical_rail_measured'] = False
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('session', type=Path)
    parser.add_argument('--gpio', action='store_true', help='require a hw gpu snapshot after each completed status')
    args = parser.parse_args()
    try:
        print(json.dumps(inspect(args.session.read_bytes().decode(errors='replace'), require_gpio=args.gpio), indent=2))
    except (OSError, ValueError) as exc:
        parser.exit(1, f'Incomplete x17 GPU power receipt: {exc}\n')
