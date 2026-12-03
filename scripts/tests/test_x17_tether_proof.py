#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for scripts/x17_tether_proof.py using realistic x17 tether logs."""

import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import x17_tether_proof as proof  # noqa: E402


PASSING_X17_TETHER_LOG = """\
[hw.census] devices=24 supported=22
[iommu.enabled] dmar=1 domains=16
[kernel.vmd.done] bus=0xe0
[display.intel] panel=1920x1080 refresh=165
[display.chrome.metrics] width=1920 height=1080
[sexdrive.nvme.drive] model="SK hynix PC711" namespaces=1
[sexdrive.nvme.namespace] nsid=1 lba_bytes=512 blocks=1000215216
[sexdrive.nvme.irq] mode=msix vectors=4
[wifi.alive] chip=AX210 fw=72.daa05125.0
[wifi.ready] iface=wlan0 mac=aa:bb:cc:dd:ee:ff
[wifi.link.up] ssid="LabNet" rssi=-52
[wifi.link.ip] addr=192.168.1.44
[sexinput.touchpad.found] bus=i2c addr=0x2c
[sexinput.touchpad.ready] mode=ptp fingers=5
[bell.hda.codec] vendor=0x10ec0295 name="ALC295"
[bell.hda.route] out=speaker nid=0x14
[bell.hda.ready] streams=2
[bell.hda.pin.in] nid=0x12 kind=dmic
[bell.hda.mic] ready=1 rate=48000
[spindle.autoconf.tether] host=192.168.1.20 port=7177
remote> hw
[spindle.status.panel] uptime=18s
[files.media.mounted] path=/media/NVME fs=exfat
[files.app.home.unlocked] user=andreas
[files.app.list] path=/home/andreas entries=12
"""


class TestX17TetherProof(unittest.TestCase):
    def test_full_passing_session_emits_pass_receipt(self):
        receipt = proof.evaluate_log(
            PASSING_X17_TETHER_LOG,
            source="tether-logs/session-2026-12-02.log",
            machine="x17r1",
            ota_version="2026.12.02-ota1",
            generated_at="2026-12-02T21:00:00Z",
        )
        self.assertEqual(receipt["overall"], "pass")
        self.assertEqual(receipt["summary"], {"pass": 9, "fail": 0, "unknown": 0})
        self.assertEqual(proof.exit_code_for(receipt), 0)
        self.assertEqual(receipt["remote_command_echoes"], 1)

        md = proof.render_markdown(receipt)
        self.assertIn("# x17 Bare-Metal Proof Receipt (x17r1)", md)
        self.assertIn("**Overall**: `PASS`", md)
        self.assertIn("`2026.12.02-ota1`", md)
        for cid in ("boot", "wifi", "trackpad", "audio_out", "mic", "nvme", "spindle", "loom", "no_crashes"):
            self.assertIn(f"(`{cid}`)", md)

    def test_wifi_and_mic_failure_marks_fail(self):
        broken_log = PASSING_X17_TETHER_LOG + "\n[wifi.failed] reason=firmware_timeout\n[bell.hda.mic.failed] nid=0x12\n"
        receipt = proof.evaluate_log(broken_log, source="broken.log")
        self.assertEqual(receipt["overall"], "fail")
        by_id = {c["id"]: c for c in receipt["checks"]}
        self.assertEqual(by_id["wifi"]["status"], "fail")
        self.assertEqual(by_id["mic"]["status"], "fail")
        self.assertEqual(by_id["nvme"]["status"], "pass")
        self.assertEqual(proof.exit_code_for(receipt), 1)
        self.assertEqual(proof.exit_code_for(receipt, allow_unknown=True), 1)

    def test_panic_fails_no_crashes_even_when_subsystems_pass(self):
        crash_log = PASSING_X17_TETHER_LOG + "\n[panic_handler] cpu=0 msg=\"page fault in ring0\"\n"
        receipt = proof.evaluate_log(crash_log, source="crash.log")
        self.assertEqual(receipt["overall"], "fail")
        by_id = {c["id"]: c for c in receipt["checks"]}
        self.assertEqual(by_id["no_crashes"]["status"], "fail")
        self.assertIn("page fault", by_id["no_crashes"]["evidence"][0])
        self.assertEqual(proof.exit_code_for(receipt), 1)

    def test_incomplete_log_returns_incomplete_unless_allow_unknown(self):
        partial_log = "\n".join([
            "[hw.census] devices=24 supported=22",
            "[wifi.ready] iface=wlan0",
            "remote> status",
        ])
        receipt = proof.evaluate_log(partial_log, source="partial.log")
        self.assertEqual(receipt["overall"], "incomplete")
        by_id = {c["id"]: c for c in receipt["checks"]}
        self.assertEqual(by_id["boot"]["status"], "pass")
        self.assertEqual(by_id["wifi"]["status"], "pass")
        self.assertEqual(by_id["spindle"]["status"], "pass")
        self.assertEqual(by_id["trackpad"]["status"], "unknown")
        self.assertEqual(by_id["loom"]["status"], "unknown")
        self.assertEqual(by_id["no_crashes"]["status"], "pass")
        self.assertEqual(proof.exit_code_for(receipt), 1)
        self.assertEqual(proof.exit_code_for(receipt, allow_unknown=True), 0)

    def test_cli_writes_json_and_markdown_receipts_from_tether_dir(self):
        with tempfile.TemporaryDirectory() as tmp:
            tether_dir = Path(tmp) / "tether-logs"
            out_dir = Path(tmp) / "receipts"
            tether_dir.mkdir()
            (tether_dir / "current.log").write_text(PASSING_X17_TETHER_LOG, encoding="utf-8")

            rc = proof.main([
                "--tether-dir", str(tether_dir),
                "--out-dir", str(out_dir),
                "--ota-version", "ota-test-99",
                "--format", "json",
            ])
            self.assertEqual(rc, 0)

            json_file = out_dir / "x17-proof-receipt.json"
            md_file = out_dir / "x17-proof-receipt.md"
            self.assertTrue(json_file.is_file())
            self.assertTrue(md_file.is_file())

            data = json.loads(json_file.read_text(encoding="utf-8"))
            self.assertEqual(data["overall"], "pass")
            self.assertEqual(data["ota_version"], "ota-test-99")
            self.assertIn("x17 Bare-Metal Proof Receipt", md_file.read_text(encoding="utf-8"))

    def test_cli_missing_log_exits_2(self):
        with tempfile.TemporaryDirectory() as tmp:
            rc = proof.main([os.path.join(tmp, "nonexistent.log")])
            self.assertEqual(rc, 2)


if __name__ == "__main__":
    unittest.main()
