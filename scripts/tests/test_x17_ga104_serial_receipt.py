# SPDX-License-Identifier: GPL-3.0-only
import contextlib
import hashlib
import io
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import x17_ga104_serial_receipt as receipt


def rows(prefix, data):
    return [f"{prefix}offset={i:#04x} data=[{', '.join(f'{b:02x}' for b in data[i:i+16])}]"
            for i in range(0, len(data), 16)]


def serial(version, status=0, pd1_word=0):
    # These match the staged source's transport representation and frame layout.
    tables, pd1, pd2, root = 0x2300000, 0x2381000, 0x2382000, 0x2383000
    client, vas = 0xc1d00002, 0x90f10000
    start, end = 0x100000000, 0x120000000
    raw = bytearray(208)
    struct.pack_into("<5I", raw, 0, client, vas, 0x90f10106, 0, 184)
    struct.pack_into("<3QI", raw, 32, 0x20000000, start, end - 1, 3)
    for i, level in enumerate(((root, 32, 47), (pd2, 4096, 38), (pd1, 4096, 29))):
        phys, size, shift = level
        struct.pack_into("<QQIB", raw, 64 + 24 * i, phys, size, 1, shift)
    reply = bytearray(raw)
    struct.pack_into("<I", reply, 12, status)
    vtd = "VT-D"
    root_bytes = "[02, " + ", ".join(["00"] * 31) + "]"
    lines = [
        "GSP",
        "CLASS",
        vtd,
        "phase=custody epoch=1 pci=10de:24dd bdf=01:00.0 host=0x2080000+0x1f0860000 selector_base=0x0 table_slot=0",
        vtd,
        "phase=rm_tree client=0xc1d00002 device=0xde1d0000 subdevice=0x5d1d0000 state=Ready reply=Ok(())",
        "phase=rm_tree_receipt root_status=0 device_status=0 subdevice_status=0 correlated=1",
        f"phase=vas_plan client={client:#x} vas={vas:#x} command=0x90f10106 tables={tables:#x}+0x84000 "
        f"reserved={start:#x}..{end:#x} root={root:#x} pd2={pd2:#x} pd1={pd1:#x} pd1_slot=8 slot_phys={pd1 + 64:#x}",
        f"phase=vas_level phys={root:#x} bytes=0x20 aperture=1 shift=47",
        f"phase=vas_level phys={pd2:#x} bytes=0x1000 aperture=1 shift=38",
        f"phase=vas_level phys={pd1:#x} bytes=0x1000 aperture=1 shift=29",
        "phase=vas_alloc status=0 correlated=1",
        f"phase=before_control pages_verified=132 root={root:#x} pd1_slot=8 pd1_word=0x0000000000000000",
        f"phase=before_control_root root={root:#x} root_bytes={root_bytes}",
        "phase=control_raw side=request bytes=208 rows=13 complete=1",
        *rows("phase=control_raw_row side=request ", raw),
        "phase=control_raw side=reply bytes=Some(208) complete=1",
        *rows("phase=control_raw_row side=reply ", reply),
        "phase=vas_stage state=Ready reply=Ok(())",
        "phase=copy_reserved_pdes status=0 correlated=1",
        f"phase=after_control pages_verified=132 root={root:#x} pd1_slot=8 pd1_word={pd1_word:#018x}"
        f" changed={int(pd1_word != 0)} submission=none",
        f"phase=after_control_root root={root:#x} root_bytes={root_bytes}",
        vtd,
    ]
    if version != 179:
        lines[3:3] = [vtd, "phase=golden_zero verified=1 pre_vas=1"]
        schedule = "schedule_rpc=none" if version == 182 else "scheduled=0"
        lines += [
            "phase=golden_vas admitted=1 client=0xc1d00002 vas=0x90f10000 retained=1",
            "phase=golden_channel_reply bytes=392 expected=392 status=Some(0) params=Some(360) changes=2 captured=2",
            "phase=golden_channel_reply_diff offset=0x84 request=0x0 reply=0x1",
            "phase=golden_channel_reply_diff offset=0xf0 request=0x0 reply=0xc9f00000",
            vtd,
            f"phase=golden_channel client=0xc1d00002 handle=0xf1f00000 allocated=1 {schedule} submission=none",
        ]
    if version == 181:
        packet = bytearray(560)
        struct.pack_into("<5I", packet, 0, 1, 0, 0, client, 0xf1f00000)
        struct.pack_into("<I", packet, 40, 9)
        for i, ident in enumerate((0, 4, 2, 3, 5, 6, 9, 10, 11)):
            nonmapped = ident == 10
            init = ident in (0, 2, 9, 10, 11)
            struct.pack_into("<QQQIHBB", packet, 48 + i * 32,
                             0x2400000 + i * 4096 if init else 0,
                             0 if nonmapped else 0x2000000 + i * 4096,
                             4096 if init else 0, 4 if init else 0, ident, init, nonmapped)
        lines += [
            "phase=promotion_request bytes=560 rows=35 control=0x2080012b",
            *rows("phase=promotion_request_row ", packet),
            vtd,
            "phase=golden_promoted client=0xc1d00002 channel=0xf1f00000 entries=9 submission=none",
            vtd,
            "phase=c797_initialized client=0xc1d00002 free=Object { client: 3251634178, object: 4059037697 } submission=none",
        ]
    lines.append(receipt.TERMINALS[version])
    return "".join(
        (receipt.VT_D + "domain=7 drained=0 zero=0 overflow=Some(0)" if line == vtd else
         receipt.PREFLIGHT + "phase=class_list c56f=1 c797=1 count=58" if line == "CLASS" else
         "[nvidia.gsp.ready] chipset=0x174 vram_mib=8192 wpr2_lo=0x1 wpr2_hi=0x2 events=0 ms=1" if line == "GSP" else
         receipt.FRESH + line) + "\n" for line in lines
    )


class ReceiptTests(unittest.TestCase):
    def stop(self, reason, text, version=179):
        with self.assertRaises(receipt.Stop) as outcome:
            receipt.Receipt(text).verify(version)
        self.assertEqual(outcome.exception.reason, reason)

    def test_three_good_stages(self):
        for version in (179, 182, 181):
            with self.subTest(version=version):
                parsed = receipt.Receipt(serial(version)).verify(version)
                self.assertEqual(parsed["gpu_epoch"], 1)
                self.assertEqual(parsed["installed_pdb"], "unverified")
                self.assertEqual(parsed["scheduling"], "unverified")
                self.assertEqual(parsed["pd1_word"], "0x0000000000000000")
        self.assertEqual(receipt.Receipt(serial(179, pd1_word=0x42)).verify(179)["pd1_word"],
                         "0x0000000000000042")

    def test_v181_pinned_schedule_and_identified_free(self):
        log = serial(181)
        self.assertIn("allocated=1 scheduled=0 submission=none\n", log)
        self.assertIn("promotion_parameters_sha256", receipt.Receipt(log).verify(181))
        self.stop("incomplete_log", log.replace("scheduled=0", "schedule_rpc=none"), 181)
        for bad in ("HeaderOnly", "Object { client: 3251634178, object: 4059037696 }"):
            with self.subTest(bad=bad):
                self.stop("inconsistent_receipt",
                          log.replace("Object { client: 3251634178, object: 4059037697 }", bad), 181)

    def test_frame_matches_archived_r535_bytes(self):
        fixtures = Path(__file__).resolve().parents[2] / "crates/sex-gpu-nv/tests/fixtures"
        request = (fixtures / "r535_reserved_pdes_v6_child_request.bin").read_bytes()
        reply = (fixtures / "r535_reserved_pdes_v6_child_reply.bin").read_bytes()
        levels = [(0x1f28c5000, 0x20, 47), (0x1f28b1000, 0x1000, 38), (0x1f28b4000, 0x1000, 29)]
        self.assertEqual(receipt.reserved_pde_frame(0x100000000, 0x120000000, levels), request)
        self.assertEqual(reply, request)

    def test_root_bytes_and_pre_zero_vtd_order(self):
        log = serial(181)
        sample = receipt.VT_D + "domain=7 drained=0 zero=0 overflow=Some(0)\n"
        self.stop("incomplete_log", log.replace(sample, "", 1), 181)
        after = next(line for line in log.splitlines(keepends=True) if "phase=after_control_root " in line)
        self.stop("inconsistent_receipt", log.replace(after, after.replace("[02,", "[01,", 1)), 181)
        self.stop("incomplete_log", log.replace(after, after[:-8] + "...]\n"), 181)

    def test_missing_duplicate_and_truncated_rows(self):
        good = serial(179)
        row = next(line for line in good.splitlines(keepends=True) if "side=reply offset=0x40" in line)
        self.stop("incomplete_log", good.replace(row, ""))
        other = next(line for line in good.splitlines(keepends=True) if "side=reply offset=0x50" in line)
        self.stop("inconsistent_receipt", good.replace(other, row))
        self.stop("incomplete_log", good.replace(row, row[:95] + "...\n"))
        self.stop("incomplete_log", good.replace("bytes=Some(208) complete=1", "bytes=None complete=0"))

    def test_wrong_epoch_and_reboot(self):
        good = serial(179)
        self.stop("wrong_gpu_epoch", good.replace("epoch=1", "epoch=2"))
        self.stop("wrong_gpu_epoch", good.replace("chipset=0x174", "chipset=0x176"))
        self.stop("wrong_gpu_epoch", good + "[nvidia.kernel_fresh_epoch] pd=53 epoch=2 did=8\n")
        self.stop("wrong_gpu_epoch", receipt.FRESH + "stopped phase=lease reason=x17_gpu_epoch_one_required submission=none\n")
        self.stop("wrong_gpu_epoch", good + good)

    def test_status31_and_archived_actual_receipt(self):
        self.stop("rm_status_31", serial(179, status=31))
        old = (Path(__file__).resolve().parents[2] / "docs/handoff/data/x17_v159_gr_promotion.txt").read_text()
        self.stop("rm_status_31", old)

    def test_faults_and_missing_clean_sample(self):
        good = serial(179)
        self.stop("vtd_fault", good.replace("drained=0", "drained=5", 1))
        self.stop("vtd_unavailable", good.replace("overflow=Some(0)", "overflow=None", 1))
        self.stop("vtd_fault", good + "[iommu.fault.window] device=01:00.0 pd=53 unit=0x1000\n")
        self.stop("gsp_failure", good + "[nvidia.rm.events] first_fault=Some(1)\n")
        self.stop("incomplete_log", "".join(line for line in good.splitlines(keepends=True)
                                            if not line.startswith(receipt.VT_D)))

    def test_claims_and_unexpected_backing_diff(self):
        self.stop("unsupported_scheduling_or_pdb_claim", serial(182).replace("pdb=unverified", "pdb=verified"), 182)
        self.stop("unsupported_scheduling_or_pdb_claim", serial(181).replace("scheduled=0", "scheduled=1"), 181)
        self.stop("inconsistent_receipt", serial(182).replace("offset=0xf0 request=", "offset=0xf4 request="), 182)

    def test_machine_readable_cli_and_preserved_inputs(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            paths = {}
            hashes = {}
            for version in receipt.IMAGES:
                log, img = root / f"{version}.log", root / f"{version}.img"
                log.write_text(serial(version))
                img.write_bytes(f"synthetic fixture {version}".encode())
                paths[version] = (img, log)
                hashes[version] = hashlib.sha256(img.read_bytes()).hexdigest()
            def cli(*versions):
                arguments = ["receipt"]
                for version in versions:
                    arguments += [f"--v{version}", *map(str, paths[version])]
                sink = io.StringIO()
                with patch.object(sys, "argv", arguments), patch.object(receipt, "IMAGES", hashes), contextlib.redirect_stdout(sink):
                    status = receipt.main()
                return status, json.loads(sink.getvalue())
            self.assertEqual(cli(179, 182, 181)[1]["complete_chain"], True)
            self.assertEqual(cli(179)[1]["complete_chain"], False)
            self.assertEqual(cli(179, 181)[1]["stages"][-1]["reason"], "prerequisite_missing_or_stopped")
            self.assertEqual(paths[179][1].read_text(), serial(179))
            paths[179][0].write_bytes(b"wrong image")
            status, output = cli(179, 182)
            self.assertEqual(status, 1)
            self.assertEqual(output["stages"][0]["reason"], "wrong_image")


if __name__ == "__main__":
    unittest.main()
