#!/usr/bin/env python3
"""Exercise the native renderer protocol over a local HTTP fixture, without opening a window."""
import argparse
import http.server
import json
import os
from pathlib import Path
import queue
import struct
import subprocess
import tempfile
import threading
import time


class Fixture(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/start":
            self.send_response(302)
            self.send_header("Location", "/a")
            self.end_headers()
            return
        self.send_response(200)
        self.end_headers()
        if self.path == "/a":
            self.wfile.write(b"""<title>Alpha</title><body>
                <a style="position:absolute;left:0;top:0;width:80px;height:60px" href="/b">Next</a>
                <script>
                window.addEventListener("keydown", e => document.title = e.code);
                window.addEventListener("resize", () => document.title = "width " + window.innerWidth);
                </script></body>""")
        elif self.path == "/retina":
            self.wfile.write(b"""<title>Retina</title><style>
                body { margin:0; background:white; }
                #probe { position:absolute;left:10px;top:10px;width:20px;height:20px;
                         background:#d03020; }
                @media (min-width:1200px) { #probe { background:#20b040; } }
                a { position:absolute;left:200px;top:48px;width:250px;height:48px;
                    color:black;font-size:21px;text-decoration:none; }
                </style><div id="probe"></div><a href="/untitled">Native pixels</a>
                <script>
                const title = () => document.title = "viewport " + innerWidth + " x" + devicePixelRatio;
                title();
                window.addEventListener("resize", title);
                </script>""")
        elif self.path == "/untitled":
            self.wfile.write(b"<p>Untitled document</p>")
        else:
            self.wfile.write(b"<title>Beta</title><p>Second page</p>")

    def log_message(self, *_args):
        pass


def check(binary, base, retina=False, snapshot=None):
    watch = "https://www.youtube.com/watch?v=fixture0001"
    address = watch if snapshot else base + ("/retina" if retina else "/start")
    args = [binary, "--mac-render", "1264", "700", address]
    env = {**os.environ, "SITE_MAC_BACKING_SCALE": "2" if retina else ""}
    if snapshot:
        args.append(str(snapshot))
        env.update(SITE_NATIVE_WATCH="1", SITE_GOOGLE_WEBKIT="1")
    child = subprocess.Popen(
        args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env,
    )
    packets = queue.Queue()

    def read_packets():
        while header := child.stdout.read(5):
            kind, size = struct.unpack("<cI", header)
            payload = child.stdout.read(size)
            packets.put((kind, payload))
        packets.put((None, b""))

    threading.Thread(target=read_packets, daemon=True).start()
    width = height = 0

    def send(command):
        child.stdin.write((command + "\n").encode())
        child.stdin.flush()

    def expect(kind, value=None):
        nonlocal width, height
        deadline = time.monotonic() + 15
        while True:
            packet, data = packets.get(timeout=max(0, deadline - time.monotonic()))
            if packet is None:
                raise RuntimeError(f"Renderer exited before {kind!r}, {value!r}")
            if packet == b"D":
                assert len(data) == (16 if retina else 8)
                width, height = struct.unpack_from("<II", data)
            if packet == b"F":
                assert width > 0 and height > 0 and len(data) == width * height * 4
            if packet == kind and (value is None or value == data):
                return data

    def frame(css_width, css_height, scale, color):
        expect(b"D", struct.pack("<IIII", css_width * scale, css_height * scale,
                                 css_width, css_height))
        pixels = expect(b"F")

        def pixel(x, y):
            offset = (y * width + x) * 4
            return pixels[offset:offset + 3]

        assert pixel(15 * scale, 15 * scale) == color
        ink = {(x, y) for x in range(200 * scale, 450 * scale)
               for y in range(48 * scale, 95 * scale) if pixel(x, y) != b"\xff" * 3}
        assert ink
        extent = tuple((max(axis) - min(axis) + 1) / scale for axis in zip(*ink))
        return pixels, extent

    try:
        if snapshot:
            assert json.loads(expect(b"I"))["title"] == "Native watch fixture"
            expect(b"S", b"ready")
            send("watch-webpage\tfixture0001")
            expect(b"T", b"Original script ran")
            expect(b"F")
            google = "https://www.google.com/"
            images = "https://images.google.com/"
            send("navigate\t" + google)
            expect(b"U", google.encode())
            expect(b"S", b"ready")
            send("host-location\t" + images)
            send("navigate\t" + base + "/b")
            expect(b"T", b"Beta")
            send("back")
            expect(b"U", images.encode())
            expect(b"H", b"11")
            expect(b"S", b"ready")
            send("quit")
            child.stdin.close()
            assert child.wait(timeout=5) == 0
            return
        if retina:
            expect(b"U", (base + "/retina").encode())
            expect(b"T", b"viewport 1264 x2")
            high, high_extent = frame(1264, 700, 2, b"\x40\xb0\x20")
            expect(b"S", b"ready")
            send("resize\t1264\t700\t1")
            expect(b"T", b"viewport 1264 x1")
            _, low_extent = frame(1264, 700, 1, b"\x40\xb0\x20")
            assert all(abs(a - b) <= 2 for a, b in zip(high_extent, low_extent)), (high_extent, low_extent)
            # Native glyph coverage includes variation within a single logical pixel.
            ink_blocks = ((y * 2528 + x) * 4 for y in range(96, 190, 2)
                          for x in range(400, 900, 2))
            assert any(high[i:i + 3] != high[i + 4:i + 7] for i in ink_blocks)
            # This viewport still fits at 1x, but doubling its width exceeds 8192px.
            send("resize\t4097\t700\t2")
            expect(b"T", b"viewport 4097 x1")
            frame(4097, 700, 1, b"\x40\xb0\x20")
            send("resize\t1100\t680\t2")
            expect(b"T", b"viewport 1100 x2")
            frame(1100, 680, 2, b"\x20\x30\xd0")
            send("mouse\tdown\t205\t60\t0\t1\t0")
            send("mouse\tup\t205\t60\t0\t0\t0")
            expect(b"U", (base + "/untitled").encode())
            expect(b"T", b"")
            send("quit")
            child.stdin.close()
            assert child.wait(timeout=5) == 0
            return
        expect(b"U", (base + "/a").encode())
        expect(b"T", b"Alpha")
        expect(b"D", struct.pack("<II", 1264, 700))
        expect(b"F")
        expect(b"S", b"ready")
        send("key\tkeydown\tw\tKeyW\t0\t0\t0")
        expect(b"T", b"KeyW")
        send("resize\t1100\t680")
        expect(b"T", b"width 1100")
        expect(b"D", struct.pack("<II", 1100, 680))
        expect(b"F")
        send("mouse\tdown\t16\t15\t0\t1\t0")
        send("mouse\tup\t16\t15\t0\t0\t0")
        expect(b"U", (base + "/b").encode())
        expect(b"T", b"Beta")
        send("back")
        expect(b"H", b"01")
        expect(b"T", b"Alpha")
        send("forward")
        expect(b"H", b"10")
        expect(b"T", b"Beta")
        send("reload")
        expect(b"T", b"Beta")
        send("navigate\t" + base + "/a")
        expect(b"T", b"Alpha")
        send("quit")
        child.stdin.close()
        assert child.wait(timeout=5) == 0
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("renderer", help="path to the built kaleidoscope-render executable")
    args = parser.parse_args()
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            base = f"http://127.0.0.1:{server.server_port}"
            check(args.renderer, base)
            check(args.renderer, base, retina=True)
            with tempfile.TemporaryDirectory() as directory:
                site = Path(directory) / "www.youtube.com"
                site.mkdir()
                (site / "watch").write_text(
                    '<title>Before scripts</title><script>var ytInitialPlayerResponse='
                    '{"videoDetails":{"videoId":"fixture0001","title":"Native watch fixture"}};</script>'
                    '<script>document.title = "Original script ran"</script>'
                )
                check(args.renderer, base, snapshot=directory)
        finally:
            server.shutdown()
    print("Kaleidoscope renderer protocol passed")


if __name__ == "__main__":
    main()
