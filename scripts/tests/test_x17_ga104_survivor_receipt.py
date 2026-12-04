# SPDX-License-Identifier: GPL-3.0-only
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from x17_ga104_survivor_receipt import inspect_capture

ARMED = """[boot.kernel_entry] tsc=29858189499
[nvidia.driver.epoch] pd=53 epoch=Ok(1)
[nvidia.wpr2.preboot] boot0=0xb74000a1 wpr2_lo=0x00000000 wpr2_hi=0x00000000 reset_verified=0 pool=retained
[nvidia.copy.vram] pass_complete pass=0 chid=0 seed=0xb7 bytes=64
[nvidia.copy.vram] pass_complete pass=1 chid=8 seed=0x48 bytes=3968
[nvidia.crash_probe] phase=after_copy passes=2 reset_verified=0 pool=retained
[task.finish] pd=53 task=53 reason=253 terminal=1
[service.restart.gpu_containment] pd=53 epoch=1 bdf=01:00.0 command=0x0402 pending=0 contained=1 bar0=0x83000000 bar1=0x6000000000 bar3=0x6200000000 reset_verified=0
[service.restart.gpu_sibling] pd=53 epoch=1 gpu_bdf=01:00.0 bdf=01:00.1 id=0x228b10de command=0x0000 mem=0 bm=0 pm=Present { cap: 96, pmcsr: 8, d_state: 0 } pcie_cap=Some(120) pending=Some(false) bar0=0x84080000 reset_verified=0
[service.restart.gpu_dma_custody] pd=53 epoch=1 did=7 requesters=1 pool=0x50000000+0x4000000 intact=1 loans=0 stuck=0 faults=0 page_zero=0 overflows=0 pending=0 pool_quarantined=1 reset_verified=0
[service.restart.gpu_power_cut] pd=53 epoch=1 ready=1 pool_quarantined=1
[gpu.power.custody] at=01:00.0 status=0x0 cold=1 generation=1 group_gone=1 functions=2
[gpu.recovery.bar0] boot0=0xb74000a1 wpr2_lo=0x00000000 wpr2_hi=0x00000e00 riscv_cpuctl=0x00000010 flush_low=0x00000000 flush_high=0x00000000 reset_verified=0 quarantine_changed=0
[gpu.recovery.survivor] result=wpr2_still_armed cold_generation=1 did=7 pool=0x50000000+0x4000000 intact=1 faults=0 pending=0 sibling_quiet=1 reset_verified=0 dma_reusable=0
"""


class SurvivorReceiptTest(unittest.TestCase):
    def test_armed_pair_keeps_pool_quarantined(self):
        result = inspect_capture(ARMED)
        self.assertEqual(result["pre_gsp_wpr2"], ["0x00000000", "0x00000000"])
        self.assertEqual(result["post_wake_wpr2"], ["0x00000000", "0x00000e00"])
        self.assertEqual(result["result"], "wpr2_still_armed")
        self.assertFalse(result["dma_reusable"])

    def test_clear_pair_still_does_not_prove_reset(self):
        clear = ARMED.replace("wpr2_hi=0x00000e00", "wpr2_hi=0x00000000")
        clear = clear.replace("wpr2_still_armed", "observed_clear_reset_unproven")
        result = inspect_capture(clear)
        self.assertEqual(result["result"], "observed_clear_reset_unproven")
        self.assertFalse(result["reset_verified"])
        self.assertFalse(result["dma_reusable"])

    def test_rejects_missing_baseline_and_mismatched_receipts(self):
        for changed in (
            "\n".join(line for line in ARMED.splitlines() if "[nvidia.wpr2.preboot]" not in line),
            ARMED.replace("reason=253", "reason=0"),
            ARMED.replace("cold_generation=1", "cold_generation=2"),
            ARMED.replace("cold_generation=1 did=7", "cold_generation=1 did=8"),
            ARMED.replace("command=0x0402", "command=0x0406"),
            ARMED.replace("faults=0", "faults=1"),
            ARMED.replace("result=wpr2_still_armed", "result=observed_clear_reset_unproven"),
            ARMED.replace("pool_quarantined=1", "pool_quarantined=0"),
        ):
            with self.subTest(changed=changed):
                with self.assertRaises(ValueError):
                    inspect_capture(changed)

    def test_rejects_fault_or_another_boot_or_reset(self):
        for tail in ("[iommu.fault] device=01:00.0", "[boot.kernel_entry] tsc=2",
                     "[nvidia.kernel_flr.begin] test=1", "[nvidia.kernel_fresh_epoch] epoch=2"):
            with self.subTest(tail=tail), self.assertRaises(ValueError):
                inspect_capture(ARMED + tail)

    def test_tether_hw_replay_does_not_duplicate_original_gpu_records(self):
        wrapped = ARMED.replace(
            "riscv_cpuctl=0x00000010 flush_low=0x00000000",
            "riscv_cpuctl=0x00000010\n  flush_low=0x00000000",
        ).replace(
            "pool=0x50000000+0x4000000 intact=1 faults=0",
            "pool=0x50000000+0x4000000\n  intact=1 faults=0",
        )
        replay = "spindle> hw nvidia\n" + "\n".join(
            row for row in ARMED.splitlines() if row.startswith("[nvidia.")
        ) + "\n[tether.app] [console] hw nvidia\n"
        at = wrapped.index("[gpu.power.custody]")
        result = inspect_capture(wrapped[:at] + replay + wrapped[at:])
        self.assertEqual(result["result"], "wpr2_still_armed")
        with self.assertRaises(ValueError):
            inspect_capture(wrapped[:at] + replay.rsplit("[tether.app]", 1)[0])


if __name__ == "__main__":
    unittest.main()
