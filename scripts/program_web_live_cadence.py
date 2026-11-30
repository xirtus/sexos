#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Sample the packaged browser's real YouTube watch page and QEMU sound device.

Run with --iso IMAGE --source-disk DISK --out NEW_DIRECTORY. A second run
can take --reference FIRST_DIRECTORY/report.json to check that the guest and
adaptive stream match before comparing. Content and network conditions vary.
"""
import argparse
import array
import hashlib
import json
import os
import subprocess
import time
from pathlib import Path

from moan_gate_geometry import spindle
from program_gate_geometry import maximize
from quil_autosave_gate import boot

WATCH = 'https://www.youtube.com/watch?v=aqz-KE-bpKQ'
WIDTH, HEIGHT = 1280, 800
SECONDS, INTERVAL = 24, .15


def capture(g, out, wav):
    ppm = out / 'screen.ppm'
    samples = []
    start = time.monotonic()
    while time.monotonic() - start < SECONDS:
        g['q'].cmd('screendump', {'filename': str(ppm)})
        header, data = ppm.read_bytes().split(b'\n255\n', 1)
        assert header.split() == [b'P6', b'1280', b'800'] and len(data) == WIDTH * HEIGHT * 3
        crop = hashlib.sha256()
        for y in range(267, 533):
            crop.update(data[(y * WIDTH + 320) * 3:(y * WIDTH + 960) * 3])
        frame = max(0, wav.stat().st_size - 44) // 4
        samples.append([round(time.monotonic() - start, 5), frame, crop.hexdigest()])
        time.sleep(INTERVAL)
    return samples


def measurements(samples, wav):
    first, last = samples[0], samples[-1]
    changes = [b[0] for a, b in zip(samples, samples[1:]) if a[2] != b[2]]
    times = [first[0], *changes, last[0]]
    # A killed QEMU may leave zero RIFF length fields. Bound this PCM window by
    # the file offsets sampled alongside the screen, independent of its header.
    with wav.open('rb') as f:
        f.seek(44 + first[1] * 4)
        pcm = array.array('h', f.read((last[1] - first[1]) * 4))
    bins = [max(map(abs, pcm[i:i + 9600])) for i in range(0, len(pcm), 9600)]
    return dict(elapsed_s=last[0] - first[0], samples=len(samples), changes=len(changes),
                longest_hold_s=max(b - a for a, b in zip(times, times[1:])),
                pcm_seconds=len(pcm) / 96000, active_100ms_bins=sum(bool(v) for v in bins),
                pcm_bins=len(bins), pcm_peak=max(bins, default=0))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for flag in ('iso', 'source-disk', 'out'):
        p.add_argument('--' + flag, required=True, type=Path)
    p.add_argument('--reference', type=Path)
    args = p.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    disk, wav = out / 'nvme.img', out / 'audio.wav'
    subprocess.run(['qemu-img', 'convert', '-O', 'raw', str(args.source_disk), str(disk)], check=True)
    os.environ.setdefault('SEXOS_GATE_MEMORY', '2G')
    os.environ['SEXOS_GATE_NIC'] = '-netdev user,id=n0 -device e1000e,netdev=n0'
    os.environ['SEXOS_GATE_DEVICES'] = (f'-audiodev wav,id=snd0,path={wav},out.frequency=48000,out.channels=2 '
                                         '-device virtio-sound-pci,audiodev=snd0')
    g = boot(args.iso.resolve(), disk, out, 'watch', '1280x800')
    try:
        g['wait'](r'\[app.private.retired\] target=41 ', 0, 120)
        start = spindle(g, 'run +net kaleidoscope ' + WATCH)
        launch = g['wait'](r'\[shell.program.launch\] target=\d+ task=\d+ surface=(\d+)', start, 120)
        tile, _ = maximize(g, int(launch[1]))
        opened = g['wait'](r'\[web.media.opened\] node=\d+ format=\S+ video=(\S+) audio=(\S+) w=(\d+) h=(\d+)', start, 360)
        g['wait'](r'\[web.media.first_frame\] ', start, 120)
        samples = capture(g, out, wav)
    finally:
        g['stop']()
    conditions = dict(url=WATCH, tile=tile, codec_and_dimensions=list(opened.groups()), seconds=SECONDS,
                      sample_interval_s=INTERVAL, crop=[320,267,960,533], memory=os.environ['SEXOS_GATE_MEMORY'],
                      cores=os.environ.get('SEXOS_GATE_CORES','1'), accel=os.environ.get('SEXOS_GATE_ACCEL','tcg'))
    # QEMU may be stopped before it finalizes the RIFF lengths.
    size = wav.stat().st_size
    if size >= 44:
        with wav.open('r+b') as f:
            header = f.read(44)
            assert header[:4] == b'RIFF' and header[8:16] == b'WAVEfmt ' and header[36:40] == b'data'
            f.seek(4)
            f.write((size - 8).to_bytes(4, 'little'))
            f.seek(40)
            f.write((size - 44).to_bytes(4, 'little'))
    result = measurements(samples, wav)
    (out / 'samples.json').write_text(json.dumps(samples) + '\n')
    inputs = {}
    for name, path in [('iso', args.iso), ('disk', args.source_disk)]:
        with path.open('rb') as f:
            inputs[name + '_sha256'] = hashlib.file_digest(f, 'sha256').hexdigest()
    report = dict(conditions=conditions, inputs=inputs, measurements=result)
    (out / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report, indent=2))
    if args.reference:
        reference = json.loads(args.reference.read_text())
        if reference['conditions'] != conditions:
            raise SystemExit('Comparison requires matching guest geometry, media stream and sampling conditions.')
        print('Reference measurements', reference['measurements'])
    if result['changes'] < 2 or not result['pcm_peak']:
        raise SystemExit('Capture did not demonstrate both changing screen content and nonzero guest PCM.')


if __name__ == '__main__':
    main()
