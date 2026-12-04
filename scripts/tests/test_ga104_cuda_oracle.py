"""Host-only checks. Simulated CUDA calls exercise the capture path and verifier."""
import ctypes as c
import hashlib
import json
from pathlib import Path
import struct
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ga104_cuda_oracle as oracle


class FakeDriver:
    def __init__(self, library):
        self.calls = []
        self.signaled = False

    def get(self, api, result, *args):
        self.calls.append(api)
        if api == "cuCtxCreate_v2":
            self.signaled = False
        if api == "cuDriverGetVersion":
            return result(13000)
        if api == "cuDeviceGetAttribute":
            return result({75: 8, 76: 6}[args[0]])
        return result(0x500)

    def call(self, api, *args):
        self.calls.append(api)
        if api == "cuMemcpyHtoD_v2":
            self.words = struct.unpack(f"<{oracle.WORDS}I", args[1].raw[:args[2]])
        elif api == "cuLaunchKernel":
            assert "cuCtxSynchronize" in self.calls
            assert args[1:8] == (1, 1, 1, 128, 1, 1, 0)
            assert c.cast(args[9][0], c.POINTER(c.c_uint64))[0] == 0x500
            self.words = [(word + 1) & 0xffffffff for word in self.words]
        elif api == "cuEventSynchronize":
            assert self.calls[-2] == "cuEventRecord"
            self.signaled = True
        elif api == "cuMemcpyDtoH_v2":
            assert self.signaled, "readback before fence"
            c.memmove(args[0], struct.pack(f"<{oracle.WORDS}I", *self.words), args[2])


class OracleTest(unittest.TestCase):
    def capture(self, out, mode, warmups, repeats):
        image = bytearray(64)
        image[:6] = b"\x7fELF\x02\x01"
        struct.pack_into("<HH", image, 16, 2, 190)
        image[48] = 86
        image = bytes(image)
        (out / "kernel.cubin").write_bytes(image)
        oracle.write_json(out / "manifest.json", {
            "schema": oracle.SCHEMA, "driver": oracle.DRIVER, "pci_id": "10de:24dd",
            "cubin_sha256": oracle.sha(image), "mode": mode, "warmups": warmups,
            "repeats": repeats,
        })
        args = SimpleNamespace(out=out, mode=mode, warmups=warmups, repeats=repeats)
        with patch.object(oracle, "Driver", FakeDriver):
            oracle.capture_batch(args, "0000:01:00.0", None, image)

    def rehash(self, out, name):
        path = out / "hashes.json"
        hashes = json.loads(path.read_text())
        hashes[name] = oracle.file_hash(out / name)
        oracle.write_json(path, hashes)

    def test_cold_dispatch_precedes_controls(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            self.capture(out, "cold", 0, 0)
            self.assertEqual(oracle.verify(out), 3)
            actual = (out / "output-0000.bin").read_bytes()
            self.assertEqual(actual[-4:], b"\0" * 4)
            self.assertEqual(hashlib.sha256(actual).hexdigest(), oracle.sha(oracle.expected_bytes(True)))

    def test_warm_batch_rejects_rehashed_wrong_output(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            self.capture(out, "warm", 2, 3)
            self.assertEqual(oracle.verify(out), 7)
            name = "output-0002.bin"
            (out / name).write_bytes(oracle.expected_bytes(False))
            with self.assertRaisesRegex(ValueError, "digest mismatch"):
                oracle.verify(out)
            self.rehash(out, name)
            with self.assertRaisesRegex(ValueError, "incorrect output"):
                oracle.verify(out)

    def test_rehashed_missing_fence_is_an_incomplete_sequence(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            self.capture(out, "cold", 0, 0)
            name = "events.jsonl"
            path = out / name
            path.write_text("\n".join(line for line in path.read_text().splitlines()
                                      if '"fence_complete"' not in line) + "\n")
            self.rehash(out, name)
            with self.assertRaisesRegex(ValueError, "incomplete"):
                oracle.verify(out)


if __name__ == "__main__":
    unittest.main()
