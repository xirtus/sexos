#!/usr/bin/env python3
"""Ruffle, the shared context menu, on a booted desktop.

On an empty workspace a right click on the desktop opens the desktop's Ruffle
menu, which Display draws (rounded glass panel, rows); the arrow keys light rows
and Esc closes it; the Menu key opens it again from the keyboard with its first
row lit; Shift+F10 closes it as the Menu key does; a right click again and a click
on "Open Loom" chooses that row (Loom starts). Every step waits for the Shell's
`[shell.ruffle]` receipts and Display's `[display.ruffle]` ones; row places come
from Display's own panel receipt and the shared row heights in sex_pdx::ruffle.
Screenshots of the open menu are kept next to result.json."""
import argparse, json, re, shutil, time
from pathlib import Path
from quil_autosave_gate import boot

# sex_pdx::ruffle: PAD 5, ROW 26 (logical pixels; scale 1 at this resolution).
PAD, ROW = 5, 26


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--iso', required=True, type=Path)
    p.add_argument('--source-disk', required=True, type=Path)
    p.add_argument('--out', required=True, type=Path)
    p.add_argument('--resolution', default='1280x800')
    a = p.parse_args()
    out = a.out.resolve(); out.mkdir(parents=True, exist_ok=True)
    if any(x for x in out.iterdir()): raise RuntimeError('fresh output required')
    disk = out / 'nvme.img'; shutil.copyfile(a.source_disk, disk)
    rw, rh = map(int, a.resolution.split('x'))
    g = boot(a.iso, disk, out, 'ruffle', a.resolution); t = g['text']; q = g['q']; wait = g['wait']
    steps = []

    def move(x, y):
        q.cmd('input-send-event', {'events': [{'type': 'abs', 'data': {'axis': 'x', 'value': round(x * 32767 / (rw - 1))}},
                                              {'type': 'abs', 'data': {'axis': 'y', 'value': round(y * 32767 / (rh - 1))}}]})
        time.sleep(.3)

    def button(name, down):
        q.cmd('input-send-event', {'events': [{'type': 'btn', 'data': {'down': down, 'button': name}}]})

    def click(x, y, name='left'):
        move(x, y)
        button(name, True); time.sleep(.15); button(name, False); time.sleep(.3)

    def keys(*seq):
        q.cmd('input-send-event', {'events': [{'type': 'key', 'data': {'down': d, 'key': {'type': 'qcode', 'data': k}}} for k, d in seq]})
        time.sleep(.3)

    def step(pattern, start, timeout=30):
        m = wait(pattern, start, timeout); steps.append(m[0]); return m

    try:
        wait(r'\[app.private.retired\] target=41 ', 0, 120); time.sleep(2)
        # An empty workspace: nothing under the pointer but the desktop.
        keys(('meta_l', True), ('2', True), ('2', False), ('meta_l', False)); time.sleep(2)
        # Clear of every window the Shell has framed (the boot windows stay on every
        # workspace, and where they sit varies): a spot with room for the menu
        # right of and below it.
        frames = {}
        for sid, x, y, w, h in re.findall(r'\[shell.frame.chrome.bounds\] sid=(\d+) x=(-?\d+) y=(-?\d+) w=(\d+) h=(\d+)', t()):
            frames[sid] = (int(x), int(y), int(w), int(h))
        def clear(px, py):
            box = (px, py, px + 240, py + 12 * ROW + 2 * PAD)
            return box[2] < rw and box[3] < rh and not any(box[0] < x + w and x < box[2] and box[1] < y + h and y < box[3] for x, y, w, h in frames.values())
        spots = [(px, py) for py in range(40, rh, 20) for px in range(16, rw, 20) if clear(px, py)]
        if not spots:
            raise RuntimeError(f'no free desktop spot: {frames}')
        cx, cy = spots[0]

        # Right click: the desktop's menu, drawn by Display.
        s = len(t()); click(cx, cy, 'right')
        step(r'\[shell.ruffle\] open=1 owner=desktop rows=(\d+) token=0 x=(-?\d+) y=(-?\d+) keyboard=0 sent=1', s)
        step(r'\[display.ruffle\] shown=1 rows=\d+ token=0 ', s)
        d = step(r'\[display.ruffle.draw\] depth=1 lit=-?\d+ panel=(\d+)x(\d+)\+(-?\d+)\+(-?\d+)', s)
        mw, mh, mx, my = map(int, d.groups())
        if not (mx >= cx and my >= cy and mw >= 190 and mh > 10 * ROW):
            raise RuntimeError(f'menu panel {mw}x{mh}+{mx}+{my} not right of and below the click at {cx},{cy}')
        time.sleep(1); q.cmd('screendump', {'filename': str(out / 'desktop-menu.ppm')})

        # Hover lights a row; Down moves it; Esc closes with nothing chosen.
        s = len(t()); move(mx + 40, my + PAD + ROW // 2)
        step(r'\[display.ruffle.draw\] depth=1 lit=0 ', s)
        s = len(t()); keys(('down', True), ('down', False))
        step(r'\[display.ruffle.draw\] depth=1 lit=1 ', s)
        time.sleep(.5); q.cmd('screendump', {'filename': str(out / 'desktop-menu-lit.ppm')})
        s = len(t()); keys(('esc', True), ('esc', False))
        step(r'\[shell.ruffle\] open=0 owner=desktop reason=dismissed chose=-1', s)
        step(r'\[display.ruffle\] shown=0', s)

        # The Menu key opens it from the keyboard, first row lit; Shift+F10 closes it.
        move(cx, cy)
        s = len(t()); keys(('compose', True), ('compose', False))
        step(r'\[shell.ruffle\] open=1 owner=desktop rows=\d+ token=0 x=-?\d+ y=-?\d+ keyboard=1 sent=1', s)
        step(r'\[display.ruffle.draw\] depth=1 lit=0 ', s)
        s = len(t()); keys(('shift', True), ('f10', True), ('f10', False), ('shift', False))
        step(r'\[shell.ruffle\] open=0 owner=desktop reason=menu_key chose=-1', s)

        # Right click again and choose row 1, Open Loom.
        s = len(t()); click(cx, cy, 'right')
        d = step(r'\[display.ruffle.draw\] depth=1 lit=-?\d+ panel=(\d+)x(\d+)\+(-?\d+)\+(-?\d+)', s)
        mw, mh, mx, my = map(int, d.groups())
        s = len(t()); click(mx + 40, my + PAD + ROW + ROW // 2)
        step(r'\[shell.ruffle\] open=0 owner=desktop reason=chose chose=2', s)
        step(r'\[display.ruffle\] shown=0', s)

        text = t()
        for bad in ('KERNEL PANIC', 'panicked', '[display.ruffle] bad_piece=1'):
            if bad in text: raise RuntimeError('guest reported ' + bad)
        result = dict(ok=True, menu=[mx, my, mw, mh], steps=steps,
                      scope=f'QEMU {a.resolution}: desktop right-click opens the Ruffle menu drawn by Display; hover, Down and Esc; Menu key and Shift+F10; a row click chooses')
        (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n'); print(json.dumps(result))
    except Exception as e:
        (out / 'result.json').write_text(json.dumps(dict(ok=False, error=str(e), steps=steps)) + '\n'); raise
    finally:
        g['stop']()


if __name__ == '__main__':
    main()
