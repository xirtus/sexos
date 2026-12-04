#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Compare the pre-GSP and post-wake WPR2 pairs in one x17 serial capture."""

import argparse
import hashlib
import json
import re
from pathlib import Path

POOL = "0x50000000+0x4000000"
GA104 = "0xb74000a1"
HEX = r"0x[0-9a-f]{8}"
PAIR = rf"boot0=(?P<boot0>{HEX}) wpr2_lo=(?P<lo>{HEX}) wpr2_hi=(?P<hi>{HEX})"
EPOCH = r"pd=53 epoch=1"
BLOCKED = (
    "[iommu.fault]", "[iommu.fault.window]", "[iommu.fault.overflow]",
    "[iommu.fault.unit_mismatch]", "[nvidia.kernel_flr.",
    "[nvidia.kernel_fresh_epoch", "[service.hotswap.gpu]",
)


def inspect_capture(serial):
    records = []
    replay_nvidia = False
    for line in serial.splitlines():
        # Tether may pad frames with NULs. Its console echoes carry an outer tag.
        line = line.strip("\x00\r")
        if line == "spindle> hw nvidia":
            replay_nvidia = True
            continue
        if replay_nvidia:
            if line == "[tether.app] [console] hw nvidia":
                replay_nvidia = False
            continue
        if line.startswith("  ") and records:
            # `hw` filters can wrap one serial record across console rows.
            # Join only indented continuations; never invent a missing row.
            tag, payload = records[-1]
            records[-1] = (tag, payload + " " + line.strip())
            continue
        tag, _, payload = line.partition(" ")
        if line.startswith("["):
            records.append((tag, payload))
    if replay_nvidia:
        raise ValueError("incomplete Tether hw nvidia replay")

    def one(tag, pattern):
        matches = [(i, re.fullmatch(pattern, payload))
                   for i, (name, payload) in enumerate(records) if name == tag]
        if len(matches) != 1 or matches[0][1] is None:
            raise ValueError(f"expected one qualifying {tag} record")
        return matches[0]

    boot, _ = one("[boot.kernel_entry]", r"tsc=\d+")
    epoch, _ = one("[nvidia.driver.epoch]", r"pd=53 epoch=Ok\(1\)")
    pre, baseline = one("[nvidia.wpr2.preboot]", PAIR + " reset_verified=0 pool=retained")
    copies = [(i, payload) for i, (tag, payload) in enumerate(records)
              if tag == "[nvidia.copy.vram]" and payload.startswith("pass_complete")]
    if [payload for _, payload in copies] != [
        "pass_complete pass=0 chid=0 seed=0xb7 bytes=64",
        "pass_complete pass=1 chid=8 seed=0x48 bytes=3968",
    ]:
        raise ValueError("expected two verified CE2 copy passes")
    crash, _ = one("[nvidia.crash_probe]", "phase=after_copy passes=2 reset_verified=0 pool=retained")
    finish = [i for i, (tag, payload) in enumerate(records)
              if tag == "[task.finish]" and re.fullmatch(r"pd=53 task=\d+ reason=253 terminal=1", payload)]
    if len(finish) != 1:
        raise ValueError("expected the deliberate PD53 terminal exit")
    containment, config = one("[service.restart.gpu_containment]", EPOCH +
        r" bdf=01:00\.0 command=(0x[0-9a-f]{4}) pending=0 contained=1"
        r" bar0=0x[0-9a-f]+ bar1=0x[0-9a-f]+ bar3=0x[0-9a-f]+ reset_verified=0")
    sibling, audio = one("[service.restart.gpu_sibling]", EPOCH +
        r" gpu_bdf=01:00\.0 bdf=01:00\.1 id=0x228b10de command=(0x[0-9a-f]{4})"
        r" mem=[01] bm=0 pm=.+ pcie_cap=Some\(\d+\) pending=Some\(false\)"
        r" bar0=0x[0-9a-f]+ reset_verified=0")
    if int(config[1], 16) & 4 or int(audio[1], 16) & 4:
        raise ValueError("a PCI function retained bus mastering")
    dma, mapping = one("[service.restart.gpu_dma_custody]", EPOCH +
        rf" did=(\d+) requesters=1 pool={re.escape(POOL)} intact=1 loans=0 stuck=0"
        r" faults=0 page_zero=0 overflows=0 pending=0 pool_quarantined=1 reset_verified=0")
    if int(mapping[1]) == 0:
        raise ValueError("old VT-d domain ID is zero")
    ready, _ = one("[service.restart.gpu_power_cut]", EPOCH + " ready=1 pool_quarantined=1")
    cut_prefix = "at=01:00.0 status=0x0 cold=1 generation="
    cuts = [(i, payload) for i, (tag, payload) in enumerate(records)
            if tag == "[gpu.power.custody]" and payload.startswith(cut_prefix)]
    first_cut = cut_prefix + "1 group_gone=1 functions=2"
    if not cuts or cuts[0][1] != first_cut:
        raise ValueError("missing first confirmed cold cut of both PCI functions")
    post, observed = one("[gpu.recovery.bar0]", PAIR +
        rf" riscv_cpuctl=(?P<cpu>{HEX}) flush_low=(?P<low>{HEX}) flush_high=(?P<high>{HEX})"
        " reset_verified=0 quarantine_changed=0")
    end, survivor = one("[gpu.recovery.survivor]",
        rf"result=(\w+) cold_generation=1 did={mapping[1]} pool={re.escape(POOL)}"
        " intact=1 faults=0 pending=0 sibling_quiet=1 reset_verified=0 dma_reusable=0")
    sequence = [boot, epoch, pre, copies[0][0], copies[1][0], crash, finish[0],
                containment, sibling, dma, ready, cuts[0][0], post, end]
    if sequence != sorted(sequence) or any(i <= end for i, _ in cuts[1:]):
        raise ValueError("records are out of order or mix cold generations")
    if any(tag.startswith(BLOCKED) for tag, _ in records[boot:]):
        raise ValueError("fault, reset, or replacement epoch in the capture")
    if baseline["boot0"] != GA104 or baseline["hi"] != "0x00000000" or observed["boot0"] != GA104:
        raise ValueError("GA104 identity or clear pre-GSP baseline missing")

    if int(observed["hi"], 16):
        result = "wpr2_still_armed"
    elif int(observed["cpu"], 16) & (1 << 7):
        result = "gsp_riscv_active"
    elif int(observed["low"], 16) or int(observed["high"], 16):
        result = "flush_state_not_clear"
    else:
        result = "observed_clear_reset_unproven"
    if result != survivor[1]:
        raise ValueError("BAR0 words disagree with kernel classification")
    return {
        "result": result,
        "pre_gsp_wpr2": [baseline["lo"], baseline["hi"]],
        "post_wake_wpr2": [observed["lo"], observed["hi"]],
        "cold_generation": 1,
        "old_did": int(mapping[1]),
        "old_dma_pool": POOL,
        "reset_verified": False,
        "dma_reusable": False,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("serial", type=Path, help="complete raw serial capture from one survivor boot")
    args = parser.parse_args()
    try:
        data = args.serial.read_bytes()
        result = inspect_capture(data.decode("utf-8", errors="replace"))
    except (OSError, ValueError) as error:
        parser.exit(1, f"{error}\n")
    print(json.dumps({"serial_sha256": hashlib.sha256(data).hexdigest(), **result}, indent=2))


if __name__ == "__main__":
    main()
