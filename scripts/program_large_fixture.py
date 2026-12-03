#!/usr/bin/env python3
"""Serve the 72 MiB padded Fortune used by the program loader gate."""
import argparse
import http.server
import re
import uuid
from pathlib import Path

PROGRAM_BYTES = 72 * 1024 * 1024


def fixture_server(fortune, bind, port):
    elf = fortune.read_bytes()
    if not elf.startswith(b"\x7fELF") or len(elf) > PROGRAM_BYTES:
        raise ValueError(f"expected a Fortune ELF of at most {PROGRAM_BYTES} bytes")
    program = memoryview(elf.ljust(PROGRAM_BYTES, b"\0"))

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path != "/roomy":
                self.send_error(404)
                return
            start = 0
            requested = self.headers.get("Range")
            if requested is not None:
                match = re.fullmatch(r"bytes=([0-9]{1,12})-", requested)
                if match is None or int(match[1]) >= len(program):
                    self.send_response(416)
                    self.send_header("Content-Range", f"bytes */{len(program)}")
                    self.end_headers()
                    return
                start = int(match[1])
            self.send_response(206 if requested else 200)
            if requested:
                self.send_header("Content-Range", f"bytes {start}-{len(program)-1}/{len(program)}")
            self.send_header("Content-Length", str(len(program) - start))
            self.end_headers()
            self.wfile.write(program[start:])

    return http.server.ThreadingHTTPServer((bind, port), Handler)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fortune", required=True, type=Path, help="Fortune from the tested image build")
    parser.add_argument("--bind", required=True, help="host IPv4 address reachable over the tether LAN")
    parser.add_argument("--port", type=int, default=0)
    args = parser.parse_args()
    with fixture_server(args.fortune, args.bind, args.port) as server:
        name = f"p971-{uuid.uuid4().hex[:10]}"
        host, port = server.server_address
        print(f"fetch http://{host}:{port}/roomy /{name}", flush=True)
        print(f"After 'Saved {PROGRAM_BYTES} bytes', run /{name}", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass
