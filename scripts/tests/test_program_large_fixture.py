import http.client
import tempfile
import threading
import unittest
from pathlib import Path

from scripts.program_large_fixture import PROGRAM_BYTES, fixture_server


class ProgramLargeFixture(unittest.TestCase):
    def test_program_and_resume(self):
        original = b"\x7fELFfixture"
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "fortune"
            source.write_bytes(original)
            with fixture_server(source, "127.0.0.1", 0) as server:
                worker = threading.Thread(target=server.serve_forever)
                worker.start()
                try:
                    client = http.client.HTTPConnection(*server.server_address, timeout=5)
                    client.request("GET", "/roomy")
                    reply = client.getresponse()
                    self.assertEqual(reply.status, 200)
                    self.assertEqual(int(reply.getheader("Content-Length")), PROGRAM_BYTES)
                    self.assertEqual(reply.read(len(original)), original)
                    remaining = PROGRAM_BYTES - len(original)
                    while remaining:
                        chunk = reply.read(min(1 << 20, remaining))
                        self.assertTrue(chunk)
                        self.assertEqual(chunk.count(0), len(chunk))
                        remaining -= len(chunk)
                    start = PROGRAM_BYTES - 17
                    client.request("GET", "/roomy", headers={"Range": f"bytes={start}-"})
                    reply = client.getresponse()
                    self.assertEqual(reply.status, 206)
                    self.assertEqual(reply.getheader("Content-Range"), f"bytes {start}-{PROGRAM_BYTES-1}/{PROGRAM_BYTES}")
                    self.assertEqual(reply.read(), bytes(17))
                    client.request("GET", "/roomy", headers={"Range": f"bytes={PROGRAM_BYTES}-"})
                    self.assertEqual(client.getresponse().status, 416)
                    client.close()
                finally:
                    server.shutdown()
                    worker.join()
