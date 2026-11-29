#!/usr/bin/env python3
"""Hot corners (slice S5) on a booted desktop: by default no corner does anything.

The calculator is run from Spindle so the overview would have two windows. The
pointer goes to the middle of the screen, then rests on the top-left pixel: the
Shell logs `[shell.hot_corner] corner=top_left action=none done=0` and no
`[shell.overview.open]` follows. Resting there to click the SilkBar logo used to
open the overview on the x17 (2026-11-29); a three-finger swipe up opens it now, as
on a Mac, and Settings can still give any corner an action (the corner logic is
host-tested in tests/hot_corners.rs). The top-right corner does nothing either."""
import argparse, json, re, shutil, time
from pathlib import Path
from install_program import install
from quil_autosave_gate import boot

ROOT = Path(__file__).resolve().parents[1]


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--iso', required=True, type=Path)
    p.add_argument('--source-disk', required=True, type=Path)
    p.add_argument('--binding', type=Path)
    p.add_argument('--out', required=True, type=Path)
    p.add_argument('--resolution', default='1280x800')
    a = p.parse_args()
    out = a.out.resolve(); out.mkdir(parents=True, exist_ok=True)
    if any(x for x in out.iterdir()): raise RuntimeError('fresh output required')
    W, H = (int(v) for v in a.resolution.split('x'))
    disk = out / 'nvme.img'; shutil.copyfile(a.source_disk, disk)
    with disk.open('r+b') as f: f.truncate(1024 ** 3)
    install(disk, [('abacus', (ROOT / 'iso_root/programs/abacus').read_bytes())])
    g = boot(a.iso, disk, out, 'corner', a.resolution); t = g['text']; q = g['q']; wait = g['wait']
    steps = []

    def step(pattern, start, timeout=30):
        m = wait(pattern, start, timeout); steps.append(m[0]); return m

    def point(x, y):
        q.cmd('input-send-event', {'events': [{'type': 'abs', 'data': {'axis': 'x', 'value': round(x * 32767 / (W - 1))}},
                                              {'type': 'abs', 'data': {'axis': 'y', 'value': round(y * 32767 / (H - 1))}}]})
        time.sleep(.6)
        here[:] = [x, y]

    here = [W // 2, H // 2]

    def glide(x, y):
        """Moves in steps of at most 100 px: the Shell's tablet filter drops a far
        jump into the top-left corner (`corner_poison_after_ready`), as a real
        tablet's glitch to 0,0 would be."""
        fx, fy = here
        n = max(1, -(-max(abs(x - fx), abs(y - fy)) // 100))
        for i in range(1, n + 1):
            point(fx + (x - fx) * i // n, fy + (y - fy) * i // n)

    try:
        wait(r'\[app.private.retired\] target=41 ', 0, 120); time.sleep(2)
        g['focus'](153); time.sleep(.5); s = len(t())
        for k in 'run abacus':
            q.key({' ': 'spc'}.get(k, k)); time.sleep(.08)
        q.key('ret')
        ready = wait(r'\[abacus.ready\] target=(\d+) task=(\d+)', s, 300)
        wait(rf'\[display.app.pixels\] target={ready[1]} ', s, 60); time.sleep(2)

        # Middle of the screen first: the corner arms once the pointer has been away.
        # No corner does anything by default: the SilkBar's logo sits in the top-left
        # corner, and resting there to click it opened the overview (x17, 2026-11-29).
        # A three-finger swipe up opens it, as on a Mac; Settings can give a corner it.
        point(W // 2, H // 2); point(W // 3, H // 3)
        s = len(t()); glide(0, 0)
        step(r'\[shell.hot_corner\] corner=top_left action=none done=0', s)
        time.sleep(1)
        if re.search(r'\[shell.overview.open\]', t()[s:]): raise RuntimeError('the top-left corner opened the overview')
        q.cmd('screendump', {'filename': str(out / 'corner.ppm')})

        # Staying in the corner does nothing more.
        s = len(t()); point(0, 0); time.sleep(1)
        if re.search(r'\[shell.hot_corner\]', t()[s:]): raise RuntimeError('the corner fired again without the pointer leaving')

        # The top-right corner does nothing by default either.
        glide(W // 2, H // 2); s = len(t()); glide(W - 1, 0)
        step(r'\[shell.hot_corner\] corner=top_right action=none done=0', s)
        if re.search(r'\[shell.overview.open\]', t()[s:]): raise RuntimeError('the top-right corner opened the overview')

        text = t()
        for bad in ('KERNEL PANIC', 'panicked', '[abacus.fatal]'):
            if bad in text: raise RuntimeError('guest reported ' + bad)
        result = dict(ok=True, steps=steps,
                      scope=f'QEMU {a.resolution}: with two windows open, resting the pointer in the top-left or top-right '
                            'corner does nothing by default (the SilkBar logo lives in the top-left corner)')
        (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n'); print(json.dumps(result))
    except Exception as e:
        (out / 'result.json').write_text(json.dumps(dict(ok=False, error=str(e), steps=steps)) + '\n'); raise
    finally:
        g['stop']()


if __name__ == '__main__':
    main()
