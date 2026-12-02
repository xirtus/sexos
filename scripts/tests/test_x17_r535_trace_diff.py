import hashlib
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "x17_r535_trace_diff.py"
sys.path.insert(0, str(SCRIPT.parent))
import x17_r535_trace_diff as trace_diff


def rpc(function, result, response, body):
    return struct.pack("<8I", 0x03000000, 0x43505256, 32 + len(body), function,
                       result, response, 0, 0) + body


def capture(driver, handle, address):
    roles = [
        {"offset": 32, "width": 4, "kind": "handle", "domain": "rm", "role": "copy-engine", "alignment": 1},
        {"offset": 36, "width": 8, "kind": "address", "domain": "gpu-va", "role": "source", "alignment": 4096},
    ]
    records = []
    for ordinal, phase in enumerate(trace_diff.PHASES):
        raw = b"\x12\x34"
        record = {"ordinal": ordinal, "phase": phase, "time_ns": ordinal + int(driver == "sexos"),
                  "kind": phase, "offset": ordinal * 16}
        if phase == "allocate":
            raw = rpc(103, 0xffffffff, 0xffffffff, struct.pack("<IQB", handle, address, 0x19))
            record.update(kind="rpc", direction="h2g", roles=roles)
        if phase == "retire":
            raw = rpc(10, 0, 0, struct.pack("<IQB", handle, address, 0x50))
            record.update(kind="rpc", direction="g2h", roles=roles)
        record.update(raw_hex=raw.hex(), size=len(raw))
        records.append(record)
    return {"schema": "x17-r535-copy-v1", "identity": {
        "driver": driver, "gpu": "10de:24dd", "gsp": "535.113.01", "abi": "R535-RPC-v3",
        "boot_id": driver, "workload": "copy-ce2-64b", "probe": "synthetic",
        "firmware_sha256": "0" * 64, "vbios_sha256": "a" * 64,
    }, "coverage": {"terminal": "complete", "count": len(records), "dropped": 0, "truncated": 0},
        "records": records}


class TraceDiffTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name)
        self.linux = capture("linux", 7, 0x8000)
        self.sexos = capture("sexos", 91, 0x12000)

    def write(self, name, capture_data):
        path = self.path / name
        path.write_text(json.dumps(capture_data))
        return path

    def compare(self):
        linux_path = self.write("linux.json", self.linux)
        sexos_path = self.write("sexos.json", self.sexos)
        return subprocess.run([sys.executable, str(SCRIPT), "compare", str(linux_path), str(sexos_path)],
                              capture_output=True, text=True, check=False)

    def test_equivalent_roles_keep_original_records_and_source_digest(self):
        result = self.compare()
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads(result.stdout)
        self.assertIsNone(report["first_divergence"])
        self.assertEqual(report["linux"]["capture"], self.linux)
        self.assertEqual(report["sexos"]["capture"], self.sexos)
        self.assertEqual(report["linux"]["sha256"], hashlib.sha256((self.path / "linux.json").read_bytes()).hexdigest())

    def test_first_divergence_retains_rpc_statuses_unknown_bytes_and_fields(self):
        record = self.sexos["records"][0]
        old_body = bytes.fromhex(record["raw_hex"])[32:]
        record["raw_hex"] = rpc(104, 0x59, 3, old_body[:-1] + b"\x18").hex()
        record.update(offset=1, private_marker=None)
        self.sexos["records"][-1]["private_marker"] = ["a", 7]
        result = self.compare()
        self.assertEqual(result.returncode, 1, result.stderr)
        report = json.loads(result.stdout)
        difference = report["first_divergence"]
        self.assertEqual(difference["ordinal"], 0)
        changes = difference["changes"]
        self.assertEqual(changes["rpc_header"]["sexos"], {"function": 104, "result": 89, "response": 3})
        self.assertIn(44, changes["normalized_hex"]["byte_offsets"])
        self.assertEqual(changes["offset"]["sexos"], 1)
        self.assertEqual(changes["private_marker"]["present"], [False, True])
        self.assertEqual([item["ordinal"] for item in report["differences"]], [0, 5])

    def test_invalid_captures_fail_closed(self):
        cases = {
            "ordinal": lambda c: c["records"][1].update(ordinal=9),
            "phase gap": lambda c: c["records"][1].update(phase="enable"),
            "size mismatch": lambda c: c["records"][0].update(size=32),
            "truncated records": lambda c: c["coverage"].update(truncated=1),
            "dropped records": lambda c: c["coverage"].update(dropped=2),
            "terminal marker": lambda c: c["coverage"].update(terminal="timeout"),
            "record count mismatch": lambda c: c["records"].pop(),
            "moved backwards": lambda c: c["records"][1].update(time_ns=0),
            "incompatible capture identity: abi": lambda c: c["identity"].update(abi="other"),
            "outside captured bytes": lambda c: c["records"][0]["roles"][0].update(offset=45),
            "overlapping role fields": lambda c: c["records"][0]["roles"][0].update(offset=36),
            "invalid role offset": lambda c: c["records"][0]["roles"][0].update(offset=16),
            "changed value": lambda c: c["records"][0].update(raw_hex=rpc(103, 0, 0, struct.pack("<IQB", 999, 0x12000, 0x19)).hex()),
        }
        for error, alter in cases.items():
            with self.subTest(error=error):
                self.sexos = capture("sexos", 91, 0x12000)
                alter(self.sexos)
                result = self.compare()
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(error, result.stderr)
                self.assertEqual(result.stdout, "")

    def test_ventoy_v4_is_startup_only_and_rejects_incomplete_rows(self):
        payload = bytes(index % 256 for index in range(6224))
        rows = [f"msg: {offset:08x}: {payload[offset:offset + 16].hex(' ')}  ................"
                for offset in range(0, len(payload), 16)]
        start = "gsp:msg fn:4098 len:0x1870/0x1850 res:0x0 resp:0x0"
        end = "gsp:msg fn:4097 len:0x20/0x0 res:0x59 resp:0x59"
        log = self.path / "legacy.log"
        log.write_text("\n".join([start, *rows, end]))
        report = trace_diff.inspect_ventoy_v4(log)
        self.assertEqual(report["scope"], "startup-only")
        self.assertEqual(report["messages"][0]["payload_hex"], payload.hex())
        self.assertEqual(report["messages"][1]["result"], 0x59)
        self.sexos = report
        self.assertEqual(self.compare().returncode, 2)
        for incomplete, error in ((rows[:-1], "incomplete"), (rows[:3] + rows[4:], "offset gap")):
            log.write_text("\n".join([start, *incomplete, end]))
            with self.assertRaisesRegex(trace_diff.InvalidTrace, error):
                trace_diff.inspect_ventoy_v4(log)


if __name__ == "__main__":
    unittest.main()
