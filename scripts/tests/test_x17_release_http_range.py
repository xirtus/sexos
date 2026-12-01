import functools
import http.client
import http.server
from pathlib import Path
import runpy
import tempfile
import threading
import unittest


ROOT = Path(__file__).resolve().parents[2]
ReleaseHandler = runpy.run_path(str(ROOT / 'tools/x17_release.py'))['ReleaseHandler']


class ReleaseHttpRangeTests(unittest.TestCase):
    def test_resume_returns_exact_remaining_bytes(self):
        data = bytes(range(256)) * 16
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'program').write_bytes(data)
            handler = functools.partial(ReleaseHandler, directory=str(root))
            with http.server.ThreadingHTTPServer(('127.0.0.1', 0), handler) as server:
                worker = threading.Thread(target=server.serve_forever)
                worker.start()
                try:
                    client = http.client.HTTPConnection(*server.server_address, timeout=2)
                    try:
                        client.request('GET', '/program')
                        reply = client.getresponse()
                        self.assertEqual((reply.status, reply.read()), (200, data))

                        offset = 1731
                        client.request('GET', '/program', headers={'Range': f'bytes={offset}-'})
                        reply = client.getresponse()
                        self.assertEqual(reply.status, 206)
                        self.assertEqual(reply.getheader('Content-Range'), f'bytes {offset}-4095/4096')
                        self.assertEqual(int(reply.getheader('Content-Length')), len(data) - offset)
                        self.assertEqual(data[:offset] + reply.read(), data)

                        client.request('GET', '/program', headers={'Range': 'bytes=4096-'})
                        reply = client.getresponse()
                        self.assertEqual(reply.status, 416)
                        self.assertEqual(reply.getheader('Content-Range'), 'bytes */4096')
                        self.assertEqual(reply.read(), b'')
                    finally:
                        client.close()
                finally:
                    server.shutdown()
                    worker.join()
