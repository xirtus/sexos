#!/usr/bin/env python3
"""Check two Spindle wake/park cycles in one completed or live x17 Tether session."""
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


def inspect(text):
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
    for command, output in zip(commands[1::2], commands[2::2]):
        if command in ('gpu nvidia on', 'gpu nvidia off'):
            require(pending is None, 'another power request preceded the completed status receipt')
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
            require(service[0] == f'[sexacpi.gpu] {GPU} {GPU_NAME} action={pending} ok=1 {expected} by=desktop',
                    f'unsuccessful or incomplete desktop receipt: {service[0]}')
            require(power, 'missing power record for desktop receipt')
            if pending == 'on':
                wake = re.fullmatch(r'\[gpu\.power\] at=01:00\.0 action=on ok=1 cold=([01]) waited_ms=(\d+)', power[0])
                require(wake, f'missing kernel restore receipt: {power[0]}')
                result['cycles'].append({'wake_cold': int(wake[1]), 'waited_ms': int(wake[2])})
            else:
                result['cycles'][-1]['park_resources_off'] = cold(power[0])
            pending = None
            steps += 1
    require(steps >= 4 and steps % 2 == 0 and pending is None, f'{steps} verified transitions; pending={pending}')
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('session', type=Path)
    args = parser.parse_args()
    try:
        print(json.dumps(inspect(args.session.read_bytes().decode(errors='replace')), indent=2))
    except (OSError, ValueError) as exc:
        parser.exit(1, f'Incomplete x17 GPU power receipt: {exc}\n')
