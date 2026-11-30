#!/usr/bin/env python3
"""Exercise Qupid fullscreen at pause and EOF, inspect scanout, and restore its tile."""
import argparse
import http.server
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import threading
import time

from quil_autosave_gate import boot


def make_clip(path):
    subprocess.run([
        'ffmpeg', '-loglevel', 'error', '-y', '-f', 'lavfi', '-i',
        'color=c=0x20b646:size=320x200:rate=12:duration=8',
        '-c:v', 'libx264', '-pix_fmt', 'yuv420p', '-movflags', '+faststart', str(path)
    ], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ['iso', 'source-disk', 'qupid', 'out']:
        parser.add_argument('--' + name, required=True, type=Path)
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    clip = out / 'green.mp4'
    make_clip(clip)
    files = {'/green.mp4': clip.read_bytes(), '/qupid': args.qupid.read_bytes()}

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            data = files.get(self.path)
            if data is None:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *args):
            pass

    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    disk = out / 'guest.img'
    if sys.platform != 'darwin' or subprocess.run(['cp', '-c', str(args.source_disk), str(disk)]).returncode:
        shutil.copyfile(args.source_disk, disk)
    os.environ['SEXOS_GATE_NIC'] = '-netdev user,id=n0 -device e1000e,netdev=n0'
    os.environ.setdefault('SEXOS_GATE_BOUND', '900')
    os.environ.setdefault('SEXOS_GATE_MEMORY', '1G')
    g = boot(args.iso, disk, out, 'fullscreen', '1280x800')
    q, text, wait = g['q'], g['text'], g['wait']
    base = f'http://10.0.2.2:{server.server_port}'

    def command(line):
        g['focus'](153)
        time.sleep(.35)
        for char in line:
            if char in ':@':
                codes = ['shift', 'semicolon' if char == ':' else '2']
                q.cmd('send-key', {'keys': [{'type': 'qcode', 'data': code} for code in codes], 'hold-time': 50})
            else:
                q.key({' ': 'spc', '.': 'dot', '/': 'slash'}.get(char, char))
            time.sleep(.055)
        q.key('ret')

    def pointer(x, y):
        q.cmd('input-send-event', {'events': [
            {'type': 'abs', 'data': {'axis': axis, 'value': round(value * 32767 / maximum)}}
            for axis, value, maximum in [('x', x, 1279), ('y', y, 799)]
        ]})
        time.sleep(.15)

    def click(x, y):
        pointer(x, y)
        for down in [True, False]:
            q.cmd('input-send-event', {'events': [{'type': 'btn', 'data': {'down': down, 'button': 'left'}}]})
            time.sleep(.15)

    def green(rgb):
        r, g, b = rgb
        return g > 130 and g > 2 * r and g > 1.6 * b

    def screenshot(name, fullscreen, eof=False):
        # A tile keeps desktop pixels outside its bounds. The 16:10 fixture
        # reaches every display edge in exclusive mode on this 16:10 screen.
        until = time.monotonic() + 20
        while time.monotonic() < until:
            path = out / (name + '.ppm')
            q.cmd('screendump', {'filename': str(path)})
            with path.open('rb') as image:
                assert image.readline().strip() == b'P6'
                assert image.readline().split() == [b'1280', b'800']
                assert image.readline().strip() == b'255'
                pixels = image.read()
            points = [(4, 4), (1275, 4), (640, 4), (1275, 400)]
            if eof:
                points += [(4, 795), (1275, 795)]
            offsets = [3 * (y * 1280 + x) for x, y in points]
            colors = [pixels[i:i + 3] for i in offsets]
            if all(map(green, colors)) == fullscreen:
                return
            time.sleep(.2)
        raise AssertionError(f'{name}: unexpected display-edge colors {colors}')

    try:
        for name, dest in [('qupid', '/bin/qupid'), ('green.mp4', 'green.mp4')]:
            start = len(text())
            command(f'fetch {base}/{name} {dest}')
            wait(r'\[spindle.fetch.line\] Saved \d+ bytes', start, 400)
        start = len(text())
        command('run qupid @green.mp4')
        launch = wait(r'\[shell.program.launch\] target=(\d+) task=\d+ surface=(\d+)', start, 120)
        target, sid = launch[1], int(launch[2])
        wait(r'\[play.frame\] n=1 ', start, 120)
        g['focus'](sid)
        start = len(text())
        q.key('spc')
        wait(r'\[play.paused\] 1', start, 30)
        tiles = re.findall(rf'\[shell.tile.apply\] sid={sid} x=(-?\d+) y=(-?\d+) w=(\d+) h=(\d+)', text())
        x, y, w, h = map(int, tiles[-1])
        cw, ch = w - 16, h - 44
        pad = min(30, max(4, cw // 40))
        bw = min(31 if cw < 380 else 42, (cw - 2 * pad) // 6)
        # Far-right fullscreen toggle, centred in the bottom control row.
        row_bottom = ch - max(2, min(10, ch // 65))
        top = ch - min(ch, max(54, min(94, ch // 5)))
        row_h = min(40, max(0, row_bottom - top - 20))
        start = len(text())
        click(x + 8 + cw - pad - bw // 2, y + 36 + row_bottom - row_h // 2)
        wait(rf'\[app.fullscreen\] target={target} active=1', start, 30)
        screenshot('paused-fullscreen', True)
        start = len(text())
        q.key('esc')
        wait(rf'\[app.fullscreen\] target={target} active=0', start, 30)
        screenshot('paused-restored', False)
        start = len(text())
        q.key('spc')
        wait(r'\[play.done\] frames=96 ', start, 120)
        start = len(text())
        q.key('f')
        wait(rf'\[app.fullscreen\] target={target} active=1', start, 30)
        pointer(640, 400)
        time.sleep(4)
        screenshot('ended-fullscreen', True, eof=True)
        start = len(text())
        q.key('f')
        wait(rf'\[app.fullscreen\] target={target} active=0', start, 30)
        screenshot('ended-restored', False)
        final_tile = re.findall(rf'\[shell.tile.apply\] sid={sid} x=(-?\d+) y=(-?\d+) w=(\d+) h=(\d+)', text())[-1]
        assert tuple(map(int, final_tile)) == (x,y,w,h), final_tile
        print('PASS: paused pointer fullscreen, Escape restore, EOF F toggle/restore, full scanout and original tile')
    finally:
        g['stop']()
        server.shutdown()
        server.server_close()


if __name__ == '__main__':
    main()
