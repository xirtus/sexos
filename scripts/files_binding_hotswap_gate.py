#!/usr/bin/env python3
"""Edit a granted file in one Jot task across a live replacement of Files in QEMU."""
import argparse
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time

from install_program import fnv, install
from quil_autosave_gate import boot

HOST = Path(__file__).with_name('tether_host.py')


def run(args):
    args.out.mkdir(parents=True, exist_ok=True)
    disk = args.out / 'bindings.img'
    with disk.open('xb') as stream:
        stream.truncate(2 * 1024**3)
    install(disk, [('jot', args.jot.read_bytes())])
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    os.environ['SEXOS_GATE_NIC'] = f'-netdev user,id=n0,hostfwd=tcp:127.0.0.1:{port}-:7177 -device e1000e,netdev=n0'
    with tempfile.TemporaryDirectory() as logs, (args.out / 'tether.log').open('w') as output:
        host = [sys.executable, str(HOST), '--dir', logs]
        guest = boot(args.iso, disk, args.out, 'bindings', '1280x800')
        try:
            check(guest, host, port, output, args.sexfiles, args.enable_recorder)
        finally:
            guest['stop']()


def check(g, host, port, output, image, enable_recorder):
    q = g['q']
    wait = g['wait']

    def command(line):
        g['focus'](153)
        time.sleep(.5)
        start = g['size']()
        for ch in line:
            if ch == '@':
                key = '2'
                q.cmd('send-key', {'keys': [{'type': 'qcode', 'data': k} for k in ('shift', key)],
                                   'hold-time': 80})
            else:
                q.key({' ': 'spc', '/': 'slash', '.': 'dot'}.get(ch, ch))
            time.sleep(.06)
        q.key('ret')
        return start

    wait(r'\[app.private.retired\] target=41 ', 0, 120)
    if enable_recorder:
        # Leave the recorder's reserved row occupied by an ordinary run from the old build.
        first = command('run jot')
        wait(r'\[shell.program.launch\] target=42 ', first, 90)
        wait(r'\[jot.ready\]', first, 90)
    wait(r'\[spindle.fs.result\] kind=8 status=0', command('write note.txt before'), 90)
    start = command('run jot @note.txt')
    run = wait(r'\[shell.program.launch\] target=(\d+) task=(\d+) surface=(\d+)', start, 90)
    target, task, surface = run.groups()
    wait(rf'\[files.program.bound\] target={target} task={task} root=/data/jot\b', start, 90)
    wait(r'\[jot.loaded\] bytes=7\b', start, 90)
    wait(r'\[jot.ready\]', start, 90)
    start = command('tether listen')
    wait(r'\[spindle.tether.listening\]', start, 120)
    client = subprocess.Popen(host + ['connect', '127.0.0.1', '--port', str(port),
                                      '--retry', '30', '--quiet', '--auto', ''],
                              stdout=output, stderr=subprocess.STDOUT)
    try:
        wait(r'\[spindle.tether.up\]', start, 120)
        start = g['size']()
        result = subprocess.run(host + ['push-server', 'sexfiles', str(image), '--wait', '120'],
                                capture_output=True, text=True, timeout=150)
        if result.returncode or 'hotswap: ok sexfiles' not in result.stdout:
            raise AssertionError((result.returncode, result.stdout[-1000:], result.stderr[-400:]))
    finally:
        client.terminate()
        client.wait()
    wait(r'\[service.hotswap.ok\] pd=11\b', start, 60)
    wait(rf'\[files.program.recovered\] target={target} task={task}\b', start, 60)
    if enable_recorder:
        wait(r'\[record.image.journal\]', start, 60)
        if target == '42' or '[files.program.recovered] target=42 ' in g['since'](start):
            raise AssertionError('ordinary binding recovered into the recorder row')
    g['focus'](int(surface))
    time.sleep(.5)
    q.key('end')
    q.key('x')
    time.sleep(.5)
    expected = b'before\nx'
    g['chord']('ctrl', 's', rf'\[jot.saved\] bytes={len(expected)} fnv={fnv(expected):016x}\b')
    read = command('cat note.txt')
    before = wait(r'\[spindle.fs.cat\] before\b', read, 90)
    wait(r'\[spindle.fs.cat\] x\b', read + before.end(), 90)
    if '[shell.program.launch]' in g['since'](start):
        raise AssertionError('the program was relaunched during the swap')
    print(f'PASS Files hot-swap, Jot target={target} task={task}, granted file={len(expected)} bytes')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('iso', 'sexfiles', 'jot', 'out'):
        parser.add_argument('--' + name, required=True, type=Path)
    parser.add_argument('--enable-recorder', action='store_true',
                        help='swap a recorder-disabled boot image to a recorder-enabled Files image')
    run(parser.parse_args())
