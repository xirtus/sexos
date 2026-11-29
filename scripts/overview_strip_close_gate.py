#!/usr/bin/env python3
"""The Desktop 1-5 strip always goes away, and Display really stops drawing it.

x17, 2026-11-28..29: the strip came up at boot and after every close, and nothing
took it down. The Shell's hide message (`OverviewSpacesState::EMPTY.wire()`) had the
active bit set, so Display showed an empty strip each time it was told to hide one.

On a booted desktop at 1280x800 the overview is opened with Super+W and a click on the
Desktop 2 tile goes to the empty desktop 2. There Super+W opens the empty strip
(`[shell.overview.open] windows=0`), and each of these closes it: Esc, a click below
the strip, a click on a desktop tile, and Super alone. After every close the screen
below the strip must match the desktop as it was before the strip opened (no dim
left behind). An open strip stays up while the Shell is idle (it keeps Display's
lease), and closes by itself after 10 s untouched. A three-finger swipe down can't be
sent from QEMU; it takes the same `close_mission_only` path as Esc."""
import argparse
import json
import os
import pathlib
import re
import shutil
import subprocess
import time
from desktop_close_gate import QMP

W, H = 1280, 800
# MissionControlLayout at 1280x800, scale 1, SilkBar 28 px: cards 144 px wide, 12 px apart,
# from x=256; the tile row runs y=38..137.
TILE_Y = 88
def tile_x(i): return 256 + i * 156 + 72


def ppm(path):
    data = path.read_bytes()
    parts = data.split(maxsplit=4)
    w, h = int(parts[1]), int(parts[2])
    return w, h, parts[4][-w * h * 3:]


def changed_fraction(a, b):
    """Share of sampled pixels below the strip that differ clearly between two shots."""
    w, h, pa = ppm(a); _, _, pb = ppm(b)
    n = d = 0
    for y in range(220, h - 20, 12):
        for x in range(8, w - 8, 12):
            i = (y * w + x) * 3
            n += 1
            if max(abs(pa[i + k] - pb[i + k]) for k in range(3)) > 40: d += 1
    return d / max(n, 1)


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--iso', type=pathlib.Path, required=True)
    p.add_argument('--source-disk', type=pathlib.Path, required=True)
    p.add_argument('--out', type=pathlib.Path, required=True)
    a = p.parse_args()
    iso = a.iso.resolve(strict=True); out = a.out.resolve(); out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()): raise RuntimeError('fresh output required')
    disk = out / 'nvme.img'; shutil.copyfile(a.source_disk, disk)
    log = out / 'serial.log'; sock = pathlib.Path('/tmp') / f'sex-strip-{os.getpid()}.sock'
    cmd = ['qemu-system-x86_64', '-M', 'q35', '-cpu', 'max,+pku', '-m', '512M', '-vga', 'none',
           '-device', f'VGA,xres={W},yres={H}', '-device', 'nec-usb-xhci,id=xhci', '-device', 'usb-tablet,bus=xhci.0',
           '-cdrom', str(iso), '-drive', f'if=none,id=nvm,file={disk},format=raw', '-device', 'nvme,serial=sexos01,drive=nvm',
           '-serial', f'file:{log}', '-qmp', f'unix:{sock},server=on,wait=off', '-display', 'none', '-no-reboot', '-no-shutdown']
    firmware = os.environ.get('SEXOS_GATE_FIRMWARE')
    if firmware: cmd += ['-bios', firmware]
    proc = subprocess.Popen(cmd, stdout=(out / 'qemu.log').open('w'), stderr=subprocess.STDOUT)
    steps = []

    def text(): return log.read_text(errors='replace') if log.exists() else ''

    def wait(pattern, start=0, timeout=60):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            if proc.poll() is not None: raise RuntimeError('guest exited')
            value = text(); m = re.search(pattern, value[start:])
            if m: steps.append(m[0]); return m
            if re.search(r'KERNEL PANIC|KERNEL PAGE FAULT|DOUBLE FAULT|GP FAULT|panicked at', value): raise RuntimeError('guest fault')
            time.sleep(.05)
        raise RuntimeError('timeout: ' + pattern)

    try:
        end = time.monotonic() + 15
        while not sock.exists():
            if time.monotonic() > end: raise RuntimeError('QMP unavailable')
            time.sleep(.05)
        q = QMP(sock)

        def keys(*events):
            q.cmd('input-send-event', {'events': [{'type': 'key', 'data': {'down': down, 'key': {'type': 'qcode', 'data': code}}} for code, down in events]})

        def super_w():
            keys(('meta_l', True), ('w', True), ('w', False), ('meta_l', False))

        def click(x, y):
            q.cmd('input-send-event', {'events': [{'type': 'abs', 'data': {'axis': 'x', 'value': round(x * 32767 / (W - 1))}},
                                                  {'type': 'abs', 'data': {'axis': 'y', 'value': round(y * 32767 / (H - 1))}}]})
            time.sleep(.5)
            q.cmd('input-send-event', {'events': [{'type': 'btn', 'data': {'down': True, 'button': 'left'}}]}); time.sleep(.15)
            q.cmd('input-send-event', {'events': [{'type': 'btn', 'data': {'down': False, 'button': 'left'}}]})

        def shot(name):
            path = out / f'{name}.ppm'; q.cmd('screendump', {'filename': str(path)}); return path

        def open_strip(tag):
            s = len(text()); super_w()
            wait(r'\[shell.overview.open\] windows=0', s)
            time.sleep(1.2)
            if changed_fraction(base, shot(f'{tag}-open')) < .3:
                raise RuntimeError(f'{tag}: the strip opened but the desktop is not dimmed under it')

        def closed(tag, s, then=None):
            wait(r'\[shell.overview.close\] keep=0 ', s, 10)
            if then: then()
            time.sleep(1.0)  # well inside Display's 2.5 s lease: a strip shown now was re-shown
            f = changed_fraction(base, shot(f'{tag}-closed'))
            if f > .1: raise RuntimeError(f'{tag}: the Shell closed the strip but Display still draws it ({f:.0%} of the desktop differs)')

        wait(r'\[shell.app.registered.reply\] target=15 .*committed=1', 0, 180)
        time.sleep(20)  # past the Shell's 15 s start: nothing may have opened the strip by itself
        if re.search(r'\[shell.overview.open\]', text()): raise RuntimeError('the overview opened by itself at start')

        # To the empty desktop 2 through the overview's tile row.
        s = len(text()); super_w(); wait(r'\[shell.overview.open\] windows=\d+', s); time.sleep(1)
        s = len(text()); click(tile_x(1), TILE_Y)
        wait(r'\[shell.overview.close\]', s, 10)
        time.sleep(2)
        base = shot('desktop2')

        open_strip('esc')
        s = len(text()); keys(('esc', True), ('esc', False)); closed('esc', s)

        open_strip('below')
        s = len(text()); click(W // 2, 600); closed('below', s)

        open_strip('tile')
        s = len(text()); click(tile_x(1), TILE_Y); closed('tile', s)

        open_strip('super')
        s = len(text()); keys(('meta_l', True), ('meta_l', False))
        # Super also opens the launcher: Esc closes that before the desktop is compared.
        closed('super', s, then=lambda: (time.sleep(.8), keys(('esc', True), ('esc', False))))
        time.sleep(1.5)

        # Left alone, the strip stays up (the idle Shell keeps Display's lease) and then
        # closes by itself after 10 s.
        open_strip('idle')
        s = len(text()); time.sleep(5)
        if changed_fraction(base, shot('idle-5s')) < .3: raise RuntimeError('an untouched strip went away before its 10 s')
        wait(r'\[shell.overview.idle_close\] after_ms=10000', s, 15)
        closed('idle', s)

        result = dict(ok=True, steps=steps,
                      scope=f'QEMU {W}x{H}: the empty Desktop strip closes on Esc, a click below it, a desktop tile, '
                            'Super, and after 10 s untouched; Display stops drawing it each time')
        (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n'); print(json.dumps(result))
    except Exception as e:
        (out / 'result.json').write_text(json.dumps(dict(ok=False, error=str(e), steps=steps)) + '\n'); raise
    finally:
        proc.kill(); proc.wait()
        try: sock.unlink()
        except FileNotFoundError: pass


if __name__ == '__main__':
    main()
