#!/usr/bin/env python3
"""Unit tests for scripts/qemu_boot_matrix.py."""

from __future__ import annotations

import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest

SCRIPTS_DIR = Path(__file__).resolve().parent.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import qemu_boot_matrix as qbm  # noqa: E402


class TestQemuBootMatrix(unittest.TestCase):
    def test_list_profiles_has_four_canonical_profiles(self) -> None:
        profiles = qbm.list_profiles()
        names = [p.name for p in profiles]
        self.assertEqual(
            names,
            [
                "x86_64-uefi-live",
                "x86_64-uefi-ab-hotswap",
                "x86_64-virtio-gpu-240hz",
                "aarch64-virt-uefi",
            ],
        )
        for profile in profiles:
            self.assertIsInstance(profile, qbm.BootProfile)

    def test_argv_x86_64_uefi_live(self) -> None:
        argv1 = qbm.build_qemu_argv(
            "x86_64-uefi-live",
            accel="tcg",
            image="dist/live.img",
            firmware_path="/fw/OVMF_CODE.fd",
        )
        argv2 = qbm.build_qemu_argv(
            "x86_64-uefi-live",
            accel="tcg",
            image="dist/live.img",
            firmware_path="/fw/OVMF_CODE.fd",
        )
        self.assertEqual(argv1, argv2)
        self.assertEqual(argv1[0], "qemu-system-x86_64")
        self.assertIn("q35", argv1)
        self.assertIn("if=pflash,format=raw,readonly=on,file=/fw/OVMF_CODE.fd", argv1)
        self.assertIn("virtio-gpu-pci", argv1)
        self.assertIn("virtio-net-pci,netdev=net0", argv1)
        self.assertIn("if=none,id=liveusb,file=dist/live.img,format=raw,readonly=on", argv1)
        self.assertIn("virtio-blk-pci,drive=liveusb,serial=sexos-live-usb,bootindex=1", argv1)
        self.assertIn("-serial", argv1)
        self.assertEqual(argv1[argv1.index("-serial") + 1], "stdio")
        self.assertIn("-no-reboot", argv1)

    def test_argv_x86_64_uefi_ab_hotswap(self) -> None:
        argv = qbm.build_qemu_argv(
            "x86_64-uefi-ab-hotswap",
            accel="tcg",
            image="dist/slot-a.img",
            secondary_image="dist/slot-b.img",
            firmware_path="/fw/OVMF_CODE.fd",
        )
        self.assertEqual(argv[0], "qemu-system-x86_64")
        self.assertIn("q35", argv)
        self.assertIn("if=none,id=slot_a,file=dist/slot-a.img,format=raw", argv)
        self.assertIn("virtio-blk-pci,drive=slot_a,serial=sexos-slot-a,bootindex=1", argv)
        self.assertIn("if=none,id=slot_b,file=dist/slot-b.img,format=raw", argv)
        self.assertIn("virtio-blk-pci,drive=slot_b,serial=sexos-slot-b,bootindex=2", argv)
        self.assertIn("i6300esb,id=wd0", argv)
        self.assertIn("-watchdog-action", argv)
        self.assertEqual(argv[argv.index("-watchdog-action") + 1], "reset")

    def test_argv_x86_64_virtio_gpu_240hz(self) -> None:
        argv = qbm.build_qemu_argv(
            "x86_64-virtio-gpu-240hz",
            accel="tcg",
            firmware_path="/fw/OVMF_CODE.fd",
        )
        self.assertEqual(argv[0], "qemu-system-x86_64")
        self.assertEqual(argv[argv.index("-smp") + 1], "4")
        self.assertEqual(argv[argv.index("-m") + 1], "4096M")
        self.assertTrue(any(arg.startswith("virtio-gpu-gl-pci") for arg in argv))
        self.assertIn("virtio-sound-pci,audiodev=snd0", argv)
        self.assertIn("-audiodev", argv)
        self.assertIn("-no-reboot", argv)

    def test_argv_aarch64_virt_uefi(self) -> None:
        argv = qbm.build_qemu_argv(
            "aarch64-virt-uefi",
            accel="tcg",
            firmware_path="/fw/AAVMF_CODE.fd",
        )
        self.assertEqual(argv[0], "qemu-system-aarch64")
        self.assertEqual(argv[argv.index("-M") + 1], "virt,gic-version=3")
        self.assertEqual(argv[argv.index("-cpu") + 1], "cortex-a72")
        self.assertIn("if=pflash,format=raw,readonly=on,file=/fw/AAVMF_CODE.fd", argv)
        self.assertIn("virtio-gpu-pci", argv)
        self.assertIn("virtio-net-pci,netdev=net0", argv)
        self.assertIn("virtio-blk-pci,drive=rootdisk,serial=sexos-root,bootindex=1", argv)
        self.assertIn("qemu-xhci,id=xhci", argv)

    def test_accelerator_selection_hvf_kvm_tcg(self) -> None:
        # Auto selection on Apple Silicon macOS: native aarch64 -> hvf, cross x86_64 -> tcg
        self.assertEqual(
            qbm.select_accelerator(
                "aarch64", "auto", host_os="darwin", host_arch="arm64", hvf_available=True
            ),
            "hvf",
        )
        self.assertEqual(
            qbm.select_accelerator(
                "x86_64", "auto", host_os="darwin", host_arch="arm64", hvf_available=True
            ),
            "tcg",
        )
        # Auto selection on Linux x86_64: kvm when /dev/kvm usable, tcg otherwise
        self.assertEqual(
            qbm.select_accelerator(
                "x86_64", "auto", host_os="linux", host_arch="x86_64", kvm_available=True
            ),
            "kvm",
        )
        self.assertEqual(
            qbm.select_accelerator(
                "x86_64", "auto", host_os="linux", host_arch="x86_64", kvm_available=False
            ),
            "tcg",
        )
        # Explicit overrides and CPU flag mapping
        kvm_argv = qbm.build_qemu_argv("x86_64-uefi-live", accel="kvm", firmware_path="/fw/OVMF.fd")
        self.assertEqual(kvm_argv[kvm_argv.index("-accel") + 1], "kvm")
        self.assertEqual(kvm_argv[kvm_argv.index("-cpu") + 1], "host")

        hvf_argv = qbm.build_qemu_argv("aarch64-virt-uefi", accel="hvf", firmware_path="/fw/AAVMF.fd")
        self.assertEqual(hvf_argv[hvf_argv.index("-accel") + 1], "hvf")
        self.assertEqual(hvf_argv[hvf_argv.index("-cpu") + 1], "host")

        tcg_argv = qbm.build_qemu_argv("x86_64-uefi-live", accel="tcg", firmware_path="/fw/OVMF.fd")
        self.assertEqual(tcg_argv[tcg_argv.index("-accel") + 1], "tcg,thread=multi")
        self.assertEqual(tcg_argv[tcg_argv.index("-cpu") + 1], "max,+pku,+rdseed")

        with self.assertRaises(ValueError):
            qbm.select_accelerator("x86_64", "whpx")

    def test_firmware_discovery_env_and_search_paths(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ovmf = root / "OVMF_CODE.fd"
            aavmf = root / "AAVMF_CODE.fd"
            env_fw = root / "custom-ovmf.fd"
            ovmf.write_bytes(b"ovmf")
            aavmf.write_bytes(b"aavmf")
            env_fw.write_bytes(b"custom")

            found_ovmf = qbm.discover_firmware("x86_64", search_paths=[ovmf], env={})
            self.assertEqual(found_ovmf, ovmf)

            found_aavmf = qbm.discover_firmware("aarch64", search_paths=[aavmf], env={})
            self.assertEqual(found_aavmf, aavmf)

            found_env = qbm.discover_firmware(
                "x86_64", search_paths=[ovmf], env={"SEXOS_OVMF_CODE": str(env_fw)}
            )
            self.assertEqual(found_env, env_fw)

            missing = qbm.discover_firmware("x86_64", search_paths=[root / "missing.fd"], env={})
            self.assertIsNone(missing)

            # Fallback to canonical filename when absent on host
            fallback_argv = qbm.build_qemu_argv(
                "aarch64-virt-uefi",
                accel="tcg",
                firmware_search_paths=[root / "missing.fd"],
                env={},
            )
            self.assertIn("if=pflash,format=raw,readonly=on,file=AAVMF_CODE.fd", fallback_argv)

    def test_serial_log_verify_pass(self) -> None:
        good_log = "\n".join(
            [
                "[boot.kernel_entry] tsc=12345",
                "[smp.online] cores=4",
                "[boot.self_wait.sealed] pins=12",
                "[sexdisplay.ready] 1280x800",
                "silk-shell ready",
            ]
        )
        res = qbm.verify_serial_log_text(good_log)
        self.assertTrue(res.passed)
        self.assertFalse(res.timed_out)
        self.assertEqual(res.missing_markers, ())
        self.assertEqual(res.fatal_matches, ())
        self.assertEqual(len(res.found_markers), 2)
        self.assertIn("PASS", res.summary)

        # Also accepts bracketed [silk-shell.ready] variant used in SexOS boot gates
        bracketed_log = "[boot.self_wait.sealed]\n[silk-shell.ready] frame=1\n"
        res2 = qbm.verify_serial_log_text(bracketed_log)
        self.assertTrue(res2.passed)

    def test_serial_log_verify_panic_and_fault_fail(self) -> None:
        for fault_token in ("KERNEL PANIC", "DOUBLE FAULT", "TRIPLE FAULT"):
            log = f"[boot.self_wait.sealed]\nsilk-shell ready\n{fault_token}: fatal halt\n"
            res = qbm.verify_serial_log_text(log)
            self.assertFalse(res.passed, f"Expected FAIL for {fault_token}")
            self.assertIn(fault_token, res.fatal_matches)
            self.assertIn("FAIL", res.summary)

    def test_serial_log_verify_timeout_and_missing_marker_fail(self) -> None:
        # Missing silk-shell ready -> timed_out & FAIL
        partial_log = "[boot.kernel_entry] tsc=100\n[boot.self_wait.sealed]\n"
        res_partial = qbm.verify_serial_log_text(partial_log)
        self.assertFalse(res_partial.passed)
        self.assertTrue(res_partial.timed_out)
        self.assertIn("silk-shell ready", res_partial.missing_markers)

        # Explicit timeout marker even if markers appeared -> FAIL
        timeout_log = "[boot.self_wait.sealed]\nsilk-shell ready\n[qemu.timeout] 120s exceeded\n"
        res_timeout = qbm.verify_serial_log_text(timeout_log)
        self.assertFalse(res_timeout.passed)
        self.assertTrue(res_timeout.timed_out)

        # Empty log -> FAIL + timed_out
        res_empty = qbm.verify_serial_log_text("")
        self.assertFalse(res_empty.passed)
        self.assertTrue(res_empty.timed_out)

    def test_cli_list_and_json(self) -> None:
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            rc = qbm.main(["--list"])
        self.assertEqual(rc, 0)
        out = buf.getvalue()
        for name in (
            "x86_64-uefi-live",
            "x86_64-uefi-ab-hotswap",
            "x86_64-virtio-gpu-240hz",
            "aarch64-virt-uefi",
        ):
            self.assertIn(name, out)

        buf_json = io.StringIO()
        with contextlib.redirect_stdout(buf_json):
            rc_json = qbm.main(["--list", "--json"])
        self.assertEqual(rc_json, 0)
        parsed = json.loads(buf_json.getvalue())
        self.assertEqual(len(parsed), 4)

    def test_cli_print_cmd_and_verify_serial_log(self) -> None:
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            rc = qbm.main(
                [
                    "--profile",
                    "aarch64-virt-uefi",
                    "--print-cmd",
                    "--accel",
                    "tcg",
                    "--firmware",
                    "/fw/AAVMF_CODE.fd",
                ]
            )
        self.assertEqual(rc, 0)
        cmd_line = buf.getvalue().strip()
        self.assertIn("qemu-system-aarch64", cmd_line)
        self.assertIn("virt,gic-version=3", cmd_line)
        self.assertIn("cortex-a72", cmd_line)
        self.assertIn("/fw/AAVMF_CODE.fd", cmd_line)

        with tempfile.TemporaryDirectory() as tmp:
            pass_log = Path(tmp) / "pass.log"
            pass_log.write_text("[boot.self_wait.sealed]\nsilk-shell ready\n", encoding="utf-8")
            fail_log = Path(tmp) / "fail.log"
            fail_log.write_text("[boot.self_wait.sealed]\nKERNEL PANIC: oops\n", encoding="utf-8")

            buf_pass = io.StringIO()
            with contextlib.redirect_stdout(buf_pass):
                rc_pass = qbm.main(["--verify-serial-log", str(pass_log)])
            self.assertEqual(rc_pass, 0)
            self.assertIn("PASS", buf_pass.getvalue())

            buf_fail = io.StringIO()
            with contextlib.redirect_stdout(buf_fail):
                rc_fail = qbm.main(["--verify-serial-log", str(fail_log)])
            self.assertEqual(rc_fail, 1)
            self.assertIn("FAIL", buf_fail.getvalue())


if __name__ == "__main__":
    unittest.main()
