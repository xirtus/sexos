#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Check pinned x17 GA104 compute and graphics serial receipts."""

import argparse
import hashlib
import json
import re
import struct
from pathlib import Path

IMAGES = {
    179: "0379e327d103a127fb0ffffdbd99fa1933760117b13b14e3f31c69789d6d8966",
    # The v182 C56F-only image was also signed as v180 so the OTA ladder can
    # run it before v181 without violating SexOS's monotonic version check.
    180: "ef7b1a4a3bb1be3853be83159fcf54feef9bd95bca2dc214d4a3091723bf20ef",
    182: "ef7b1a4a3bb1be3853be83159fcf54feef9bd95bca2dc214d4a3091723bf20ef",
    181: "b37ea2217c255a4a1b14a46c3276276ab64a443356dbdbdb1f1fcaab8946cf5d",
    183: "95c2893cd5d643371ca21745c99d613c3aa8397f690b47e40d3a45bf3199ac53",
    184: "b0db77aa1b9e7a7559cd4eb2cc9b1e343b5785bd5f1206bb7891cea354d9b320",
    185: "f832c469a227662d94fede7a564bf00b796f948cecef439a2cda655712ec8f27",
    186: "b67204fd6a8380b0dedf8bd2471ac11279fc268947f7bcdfd1cd9e872bc54bcf",
    187: "12bde252fcb9953c4d3a68e0d7784d5952339b0d6c76b9d6f410e5b1283f75ca",
    188: "3de80d87406e09bc6091c877d88d6edd0b5826f6775852fda329a4b2252907fd",
    189: "f20f28f92e0fdc7973873b1a5388318a98910bd8d780f5c3876fa38b50b38867",
    190: "e16bb587884f316b29b2786555527a31c2657b0cd96eff4f05c5b7617bf0ae73",
    191: "71647fdc75129713ad468667db6215e1a7c5ea49443e3b3ac5298497dae30d1a",
    192: "7858f540ba04fae68c246b7a2563d43d313397b06806ea16da030ae34774ccc4",
    197: "6611b2957e03c36060d76e2a748b493362f070075e9ce77d1e84981bdaa8fc09",
}
SOURCES = {
    179: "0c67dae6fe74f00bdbb6387c77a378ff917e4d29",
    180: "1bf6e4c77a7bd733ef9507e051e5084863c7808a",
    182: "1bf6e4c77a7bd733ef9507e051e5084863c7808a",
    181: "89c8f5e70a49316e93d0e1b4cbdf4c5b19018829",
    183: "99b6c7c42dc1f4a96a9443ca060dcb07a2febe29",
    184: "99b6c7c42dc1f4a96a9443ca060dcb07a2febe29",
    185: "1784cfd557a517a8eed18a43e36a11267711ff80",
    186: "a0fd2938ded675cba76c0ebb4fba4221b111e110",
    187: "b855bea462fac61e6cc16da2e5dbd95bfe289587",
    188: "9a31f3d6e638e43646f4217f12465b98799fc7e3",
    189: "4d8846b1201d6728b112300462f7ba6cdabedbda",
    190: "5095ddc23715872506b098540334cee05bad218c",
    191: "0ff32888ce50a4277740b248fe0ec125343b2cf6",
    192: "da2be0c78d3a521bf9dbc88d6a306dee6ca4f384",
    197: "a2de9081b",
}
CLIENT, DEVICE, SUBDEVICE = 0xC1D00002, 0xDE1D0000, 0x5D1D0000
VAS, CHANNEL, OBJECT = 0x90F10000, 0xF1F00000, 0xF1F00001
CHILD_CLIENT, CHILD_CHID = 0xC1D00003, 32
CHILD_CHANNEL = CHANNEL | CHILD_CHID
C797_OBJECT = 0xBEFF003D
C7C0_OBJECT = 0xBEFF00C0
COMMAND, PROMOTE = 0x90F10106, 0x2080012B
FRESH = "[nvidia.gr.fresh_vas] "
CHILD = "[nvidia.compute.fresh_c56f] "
BIND = "[nvidia.compute.fresh_bind] "
SCHEDULE = "[nvidia.compute.fresh_schedule] "
CHILD_PROMOTE = "[nvidia.compute.fresh_promote] "
C7C0 = "[nvidia.compute.fresh_c7c0] "
USERD = "[nvidia.compute.fresh_userd] "
TOKEN = "[nvidia.compute.fresh_token] "
C797 = "[nvidia.graphics.fresh_c797] "
CONTROL = "[nvidia.compute.fresh_control] "
GRAPHICS_CONTROL = "[nvidia.graphics.fresh_control] "
GUARD_PARK = "stopped waiting_for_rm "
# compute_child::COMMAND_VA + compute_owned::PUSH_OFFSET, encoded by
# sex_satin::push::try_gp_entry for one eight-dword push.
CONTROL_ENTRY = "0x0000200000605000"
CONTROL_ATTEMPT = "phase=control_attempt "
CONTROL_PUBLICATION = "phase=control_published "
CONTROL_STAGES = {
    191: (CONTROL, CONTROL_ENTRY, 32, "c7c0", "0xc7c00001"),
    192: (GRAPHICS_CONTROL, "0x0000280000605000", 40, "c797", "0xc7970001"),
    197: (GRAPHICS_CONTROL, "0x0000280000605000", 40, "c797", "0xc7970001"),
}


def publication_fields(entry, push_bytes):
    return f"slot=0 entry={entry} push_bytes={push_bytes} put=1 shader_dispatches=0"


GRAPHICS_CONTROL_PHASES = (
    CONTROL_ATTEMPT, CONTROL_PUBLICATION, "phase=control_fenced ", "phase=control_error ",
    "stopped phase=publication ", "stopped phase=control_", "complete ",
)
READY_CHRAM_MASK = 0x1ffe
CONFLICTING_DIAGNOSTICS = (
    "[nvidia.compute.child] ", "[nvidia.compute.admission] ", "[nvidia.graphics.child] ",
    # vram_preflight is a read-only RM inventory marker present in all staged ELFs.
    "[nvidia.copy.kernel_bar0] ", "[nvidia.copy.kernel_flr] ", "[nvidia.copy.retire] ",
    "[nvidia.copy.same_channel] ", "[nvidia.copy.sor_observe] ", "[nvidia.copy.sweep] ",
    "[nvidia.copy.sysmem] ", "[nvidia.copy.unload] ", "[nvidia.copy.vram] ",
)
RECEIPT_PREFIXES = (FRESH, CHILD, BIND, SCHEDULE, CHILD_PROMOTE, C7C0, USERD, TOKEN, C797, CONTROL, GRAPHICS_CONTROL)
PREFLIGHT = "[nvidia.gr.preflight] "
VT_D = PREFLIGHT + "phase=vtd "
BOOT_VT_D = "[nvidia.gsp.vtd_sample] "
DRIVER_EPOCH = "[nvidia.driver.epoch] "
DMA_ONSET = "[nvidia.gsp.dma_onset] "
GSP_READY = "[nvidia.gsp.ready] "
KGR = "[nvidia.gr.ctx] "
IOMMU = "[nvidia.iommu] "
IOMMU_FAULT = ("[iommu.fault] ", "[iommu.fault.window] ", "[iommu.fault.unit_mismatch] ")
IOMMU_OVERFLOW = "[iommu.fault.overflow] "
PD53 = re.compile(r"(?:^|\s)pd=53(?=\s|$)")
SERVICE_FAILURE = (
    "[crash.record] ", "[crash.probe.hang] ", "[crash.probe.service] ",
    "[service.hung] ", "[service.stack.overflow] ", "[service.restart.quarantined] ",
)
RM_EVENTS = "[nvidia.rm.events] "
GSP_FAILURE = ("[nvidia.gsp.failed] ", "[nvidia.rm.failed] ")
LEGACY_GOLDEN = "[nvidia.gr.golden] "
EPOCH_CHANGE = (
    "[nvidia.kernel_fresh_epoch] ", "[nvidia.kernel_fresh_epoch.msi] ", "[nvidia.swap.image] ", "[service.hotswap.gpu] ",
    "[service.restart.gpu_containment] ", "[nvidia.kernel_flr.begin] ",
    "[nvidia.kernel_flr.pci_after] ", "[nvidia.kernel_flr.restore] ",
    "[nvidia.kernel_flr.bar0_postflight] ", "[nvidia.kernel_flr.vtd_detach] ",
    "[nvidia.kernel_flr.vtd_reattach] ",
)
SERVICE_EPOCH_CHANGE = (
    "[service.hotswap.ok] ", "[service.restarted] ",
    "[service.restart.callers] ", "[service.restart.callers.missed] ", "[service.restart.ipc_v2] ",
    "[service.restart.gpu_sibling] ", "[service.restart.gpu_dma_custody] ",
    "[service.restart.gpu_power_cut] ",
)
MONITORED_TAGS = frozenset(prefix.rstrip() for prefix in (
    *RECEIPT_PREFIXES, *CONFLICTING_DIAGNOSTICS, PREFLIGHT, BOOT_VT_D, DRIVER_EPOCH, DMA_ONSET,
    GSP_READY, KGR, IOMMU, *IOMMU_FAULT, IOMMU_OVERFLOW, *SERVICE_FAILURE,
    RM_EVENTS, *GSP_FAILURE, LEGACY_GOLDEN, *EPOCH_CHANGE, *SERVICE_EPOCH_CHANGE,
))
BOOT_VT_D_SAMPLE = re.compile(
    r"phase=\w+ point=(?:enter|leave|wait|return) boot_us=\d+ phase_us=\d+ "
    r"(?:did=(\d+) drained=(\d+) zero=(\d+) other=(\d+) overflows=(None|Some\(\d+\))|status=(\d+))"
)
HEX = r"0x([0-9a-f]+)"
ROW = r"\[([0-9a-f]{2}(?:, [0-9a-f]{2})*)\]"

TERMINALS = {
    179: "complete capture=verified backing=retained submission=none",
    180: "complete channel=0xf1f00000 c56f=allocated pdb=unverified context=unpromoted c797=unallocated backing=retained submission=none",
    182: "complete channel=0xf1f00000 c56f=allocated pdb=unverified context=unpromoted c797=unallocated backing=retained submission=none",
    181: "complete context=promoted c797=initialized backing=retained submission=none",
}
TOKEN_CHAIN = (179, 182, 181, 183, 184, 185, 186, 187, 188, 189)
COMPUTE_CHAIN = (*TOKEN_CHAIN, 191)
GRAPHICS_CHAIN = (*COMPUTE_CHAIN[:7], 190)
GRAPHICS_CONTROL_CHAIN = (*GRAPHICS_CHAIN, 192)
GRAPHICS_CONTROL_V197_CHAIN = (*GRAPHICS_CHAIN, 197)
CHILD_VERSIONS = (*COMPUTE_CHAIN[3:], 190, 192, 197)
CHANNEL_SCHEDULE = dict.fromkeys((180, 182, *CHILD_VERSIONS), "schedule_rpc=none") | {181: "scheduled=0"}
GOLDEN_PROMOTION = (181, *CHILD_VERSIONS)
PROMOTION_ENTRIES = ((0, 1), (4, 0), (2, 1), (3, 0), (5, 0), (6, 0), (9, 1), (10, 1), (11, 1))
KGR_SOURCES = (0x00, 0x0D, 0x10, 0x11, 0x13, 0x14, 0x17, 0x18, 0x18)
PAGE_BYTES = 4096
MAX_MAPPED_SPAN = 8192 * PAGE_BYTES
BAR0_END = 0x1000000
PBDMA = r"(None|Some\(\d+\))"


class Stop(Exception):
    def __init__(self, reason, detail, evidence=None, *, evidence_key="token"):
        self.reason, self.detail = reason, detail
        self.evidence = evidence
        self.evidence_key = evidence_key


def require(condition, reason, detail):
    if not condition:
        raise Stop(reason, detail)


def atomic_rows(records, label, count):
    require(len(records) == count, "incomplete_log", f"{label}: expected {count} rows")
    data = bytearray()
    for i, (line, record) in enumerate(records):
        match = re.fullmatch(r"offset=0x([0-9a-f]+) data=" + ROW, record)
        require(match, "incomplete_log", f"{label}: malformed row at line {line}")
        require(int(match[1], 16) == i * 16, "inconsistent_receipt",
                f"{label}: wrong order or duplicate offset at line {line}")
        row = bytes.fromhex(match[2].replace(", ", " "))
        require(len(row) == 16, "incomplete_log", f"{label}: short row at line {line}")
        data.extend(row)
    return bytes(data)


def reserved_pde_frame(start, end, levels):
    header = struct.pack("<8I3Q2I", CLIENT, VAS, COMMAND, 0, 184, 0, 0, 0,
                         0x20000000, start, end - 1, 3, 0)
    levels = b"".join(struct.pack("<QQIB3x", p, n, 1, shift) for p, n, shift in levels)
    return header + levels + bytes(72)


def overlaps(start, end, ranges):
    return any(start < prior_end and prior_start < end for prior_start, prior_end in ranges)


class Receipt:
    def __init__(self, text):
        lines = self.lines = text.splitlines()
        self.records = [(i, line[len(FRESH):]) for i, line in enumerate(lines, 1)
                        if line.startswith(FRESH)]
        self.child_records = [(i, line[len(CHILD):]) for i, line in enumerate(lines, 1)
                              if line.startswith(CHILD)]
        self.bind_records = [(i, line[len(BIND):]) for i, line in enumerate(lines, 1)
                             if line.startswith(BIND)]
        self.schedule_records = [(i, line[len(SCHEDULE):]) for i, line in enumerate(lines, 1)
                                 if line.startswith(SCHEDULE)]
        self.promotion_records = [(i, line[len(CHILD_PROMOTE):]) for i, line in enumerate(lines, 1)
                                  if line.startswith(CHILD_PROMOTE)]
        self.c7c0_records = [(i, line[len(C7C0):]) for i, line in enumerate(lines, 1)
                             if line.startswith(C7C0)]
        self.c797_records = [(i, line[len(C797):]) for i, line in enumerate(lines, 1)
                              if line.startswith(C797)]
        self.control_records = [(i, line[len(CONTROL):]) for i, line in enumerate(lines, 1)
                                if line.startswith(CONTROL)]
        self.graphics_records = [(i, line[len(GRAPHICS_CONTROL):]) for i, line in enumerate(lines, 1)
                                 if line.startswith(GRAPHICS_CONTROL)]
        self.guard_parks = [(i, record) for i, record in self.child_records if record.startswith(GUARD_PARK)]
        self.token_records = [(i, line[len(TOKEN):]) for i, line in enumerate(lines, 1)
                              if line.startswith(TOKEN)]
        self.userd_records = [(i, line[len(USERD):]) for i, line in enumerate(lines, 1)
                              if line.startswith(USERD)]
        route_prefix = PREFLIGHT + "phase=route "
        self.routes = [(i, line[len(route_prefix):]) for i, line in enumerate(lines, 1)
                       if line.startswith(route_prefix)]
        self.classes = [(i, line) for i, line in enumerate(lines, 1)
                        if line.startswith(PREFLIGHT + "phase=class_list ")]
        self.gsp_ready = [(i, line) for i, line in enumerate(lines, 1)
                          if line.startswith(GSP_READY)]
        self.driver_epoch = [(i, line) for i, line in enumerate(lines, 1)
                             if line.startswith(DRIVER_EPOCH)]
        self.kgr = [(i, line[len(KGR):]) for i, line in enumerate(lines, 1) if line.startswith(KGR)]
        self.boot_samples = []
        self.vtd = [(i, line[len(VT_D):]) for i, line in enumerate(lines, 1)
                    if line.startswith(VT_D)]
        self.cursor = 0
        self.control_observed = {}
        self.control_vtd_changes = []

    def check_stops(self, version):
        lines = self.lines
        domains = set()
        legacy_golden = None
        control_label, entry, push_bytes, _, _ = CONTROL_STAGES.get(version, (None,) * 5)
        # Observe custody independently so a fault row between attempt and acknowledgment
        # cannot hide a later exact publication marker. Qualification still checks the full trace.
        for i, line in enumerate(lines, 1):
            if control_label:
                if line.startswith(control_label + CONTROL_ATTEMPT):
                    self.control_observed.setdefault("attempt_line", i)
                if ("attempt_line" in self.control_observed and
                    line == control_label + CONTROL_PUBLICATION + publication_fields(entry, push_bytes)):
                    self.control_observed.setdefault("publication_line", i)
        for i, line in enumerate(lines, 1):
            where = f"line {i}"
            before, closing, tail = line.lstrip().partition("]")
            tag = before + closing
            if tag in MONITORED_TAGS:
                require(line.startswith(tag + " ") and len(tail) > 1 and not tail[1].isspace(),
                        "incomplete_log", f"missing payload or invalid separator for {tag} at {where}")
            if line.startswith((CONTROL, GRAPHICS_CONTROL)) and tag + " " != control_label:
                raise Stop("inconsistent_receipt", f"conflicting control diagnostic at {where}")
            if line.startswith(LEGACY_GOLDEN):
                legacy_golden = where
            # Rust's lower-hex Debug result is correlated with the raw RM reply below.
            if not line.startswith((TOKEN, GRAPHICS_CONTROL + "phase=token_result ")) and line.startswith((LEGACY_GOLDEN, *GSP_FAILURE, *RECEIPT_PREFIXES)) and (
                re.search(r"\bstatus:\s*31\b|\bstatus=(?:Some\(31\)|31\b)", line)
            ):
                raise Stop("rm_status_31", where)
            if line.startswith(CONFLICTING_DIAGNOSTICS) or (
                line.startswith(PREFLIGHT) and re.match(r"(?:complete|stopped|unavailable)(?=\s|$)", tail[1:])
            ):
                raise Stop("inconsistent_receipt", f"conflicting GPU diagnostic at {where}")
            if line.startswith(IOMMU_OVERFLOW) or (
                line.startswith(IOMMU_FAULT)
                and re.search(r"\b(?:device=01:00\.0|(?:owner_)?pd=53)\b", line)
            ):
                raise Stop("vtd_fault", where)
            if line.startswith(VT_D):
                match = re.fullmatch(r"domain=(\d+) drained=(\d+) zero=(\d+) overflow=(None|Some\(\d+\))",
                                     line[len(VT_D):])
                require(match, "incomplete_log", f"malformed VT-d sample at {where}")
                require(match[4] != "None" and int(match[1]) > 0,
                        "vtd_unavailable", where)
                require(int(match[2]) == int(match[3]) == 0 and match[4] == "Some(0)",
                        "vtd_fault", where)
                domains.add(int(match[1]))
            if line.startswith(BOOT_VT_D):
                boot = BOOT_VT_D_SAMPLE.fullmatch(line[len(BOOT_VT_D):])
                require(boot, "incomplete_log", f"malformed boot VT-d sample at {where}")
                require(boot[6] is None and boot[5] != "None" and int(boot[1]) > 0,
                        "vtd_unavailable", where)
                require(int(boot[2]) == int(boot[3]) == int(boot[4]) == 0 and boot[5] == "Some(0)",
                        "vtd_fault", where)
                domains.add(int(boot[1]))
                self.boot_samples.append(i)
            if line.startswith(DMA_ONSET):
                require(not re.search(r"\bevent=Some\((?:4100|4101)\)", line), "gsp_failure", where)
                dma = re.search(r"\bdid=(\d+) drained=(\d+) zero=(\d+)(?=\s|$)", line)
                require(dma, "incomplete_log", f"missing DMA-onset counters at {where}")
                require(int(dma[2]) == int(dma[3]) == 0, "vtd_fault", where)
                require(int(dma[1]) > 0, "vtd_unavailable", where)
                domains.add(int(dma[1]))
            if line.startswith(SERVICE_FAILURE) and PD53.search(line):
                raise Stop("driver_stopped", f"PD53 service failure at {where}")
            if line.startswith(IOMMU) and re.search(
                r"\b(?:drained_faults|page_zero_reads|other_faults)=[1-9]\d*\b|"
                r"\bunit_overflows=Some\([1-9]\d*\)", line
            ):
                raise Stop("vtd_fault", where)
            if line.startswith(IOMMU) and (did := re.search(r"\bdid=(\d+)\b", line)):
                require(int(did[1]) > 0, "vtd_unavailable", where)
                domains.add(int(did[1]))
            if line.startswith((*GSP_FAILURE, RM_EVENTS + "first_fault=", RM_EVENTS + "stopped")):
                raise Stop("gsp_failure", where)
            if version in CONTROL_STAGES and line.startswith(CHILD + "vtd_changed "):
                # A later retained stop can corroborate custody. This marker
                # independently disqualifies the stage through EOF.
                self.control_vtd_changes.append(i)
            elif line.startswith(tuple(prefix + marker for prefix in RECEIPT_PREFIXES[1:]
                                       for marker in ("vtd ", "vtd_changed "))):
                raise Stop("vtd_fault", where)
            stopped = tuple(prefix + "stopped " for prefix in RECEIPT_PREFIXES)
            scoped_park = control_label and line.startswith((control_label + "stopped ", CHILD + GUARD_PARK))
            if line.startswith(stopped) and not scoped_park and not line.startswith(TOKEN + "stopped phase=token_rpc "):
                if "x17_gpu_epoch_one_required" in line:
                    raise Stop("wrong_gpu_epoch", where)
                if re.search(r"\bVT-d\b|phase=\S*vtd\b", line):
                    raise Stop("vtd_failure", where)
                if re.search(r"(?:GSP|RM) fault|event (?:drain|backlog)|saturated events|Timeout", line):
                    raise Stop("gsp_failure", where)
                raise Stop("driver_stopped", where)
            if line.startswith(EPOCH_CHANGE) or (
                line.startswith(SERVICE_EPOCH_CHANGE) and PD53.search(line)
            ):
                raise Stop("wrong_gpu_epoch", where)
            schedule_allowed = "acknowledged" if line.startswith(SCHEDULE + "complete ") else "none"
            if line.startswith(RECEIPT_PREFIXES) and re.search(
                rf"\b(?:scheduled=(?!0(?:\s|$))\S+|schedule_rpc=(?!{schedule_allowed}(?:\s|$))\S+|"
                r"pdb=(?!unverified(?:\s|$))\S+|pdb_verified=1)\b", line
            ):
                raise Stop("unsupported_scheduling_or_pdb_claim", where)

        require(legacy_golden is None, "inconsistent_receipt", f"legacy golden diagnostic at {legacy_golden}")
        require(len(domains) <= 1, "wrong_gpu_epoch", "VT-d domain changed within capture")
        boots = sum(line.startswith("X86Hal: Initializing foundation (BSP)") for line in lines)
        require(boots <= 1 and len(self.gsp_ready) <= 1,
                "wrong_gpu_epoch", "multiple kernel boots or GSP ready records in capture")

    def take(self, prefix, pattern, *, records=None):
        records = self.records if records is None else records
        records = [(i, record) for i, record in records if record.startswith(prefix)]
        require(records, "incomplete_log", f"missing {prefix}")
        reason = "wrong_gpu_epoch" if prefix == "phase=custody " else "inconsistent_receipt"
        require(len(records) == 1 and records[0][0] > self.cursor, reason,
                f"duplicate or out-of-order {prefix}")
        self.cursor, record = records[0]
        result = re.fullmatch(pattern, record[len(prefix):])
        require(result, "incomplete_log", f"unexpected or truncated {prefix} at line {self.cursor}")
        return result

    def rows(self, prefix, count):
        records = [(i, body[len(prefix):]) for i, body in self.records if body.startswith(prefix)]
        result = atomic_rows(records, prefix, count)
        require(records[0][0] > self.cursor, "inconsistent_receipt", f"out-of-order {prefix}")
        self.cursor = records[-1][0]
        return result

    def clean_between(self, before):
        require(any(before < i < self.cursor for i, _ in self.vtd), "incomplete_log",
                f"missing clean VT-d sample between lines {before} and {self.cursor}")

    def vas(self, version, zero_line):
        epoch = self.take("phase=custody ",
                          rf"epoch=(\d+) pci=([0-9a-f]{{4}}:[0-9a-f]{{4}}) bdf=([0-9a-f:.]+) "
                          rf"host={HEX}\+{HEX} selector_base=0x[0-9a-f]+ table_slot=\d+")
        require(epoch.groups()[:3] == ("1", "10de:24dd", "01:00.0"), "wrong_gpu_epoch",
                "expected x17 GA104 and first GPU epoch")
        host, host_size = (int(value, 16) for value in epoch.groups()[3:])
        host_end = host + host_size
        require(0 < host < host_end <= 1 << 37, "inconsistent_receipt", "invalid host VRAM aperture")
        self.host_aperture = (host, host_end)
        require(len(self.classes) == 1, "incomplete_log", "expected one C56F/C797 class preflight record")
        line, classes = self.classes[0]
        require(self.gsp_ready, "incomplete_log", "missing native GA104 GSP ready record")
        ready_line, ready = self.gsp_ready[0]
        require(self.driver_epoch, "incomplete_log", "missing driver epoch record")
        require(len(self.driver_epoch) == 1 and self.driver_epoch[0][0] < ready_line
                and self.driver_epoch[0][1] == DRIVER_EPOCH + "pd=53 epoch=Ok(1)",
                "wrong_gpu_epoch", "expected one PD53 epoch-one receipt before GSP ready")
        require(self.boot_samples, "incomplete_log", "missing boot VT-d samples")
        require(self.driver_epoch[0][0] < self.boot_samples[0] <= self.boot_samples[-1] < ready_line,
                "wrong_gpu_epoch", "boot VT-d samples outside the first GSP boot")
        require(ready_line < line and ready.startswith(GSP_READY + "chipset=0x174 "),
                "wrong_gpu_epoch", "unexpected GSP identity or ready order")
        class_match = re.fullmatch(re.escape(PREFLIGHT) + r"phase=class_list c56f=1 c797=1 count=(\d+)", classes)
        require(class_match and 2 <= int(class_match[1]) <= 160,
                "inconsistent_receipt", "C56F/C797 class preflight did not qualify")
        if zero_line is None:
            self.clean_between(line)
        else:
            require(sum(line < sample < zero_line for sample, _ in self.vtd) >= 2,
                    "incomplete_log", "expected preflight and pre-zero VT-d samples before golden_zero")
        if version in GOLDEN_PROMOTION:
            self.contexts = self.read_context_sizes(line, zero_line)
            self.mappings = self.read_mappings(host, host_end)
        custody = self.cursor
        tree = self.take("phase=rm_tree ", rf"client={HEX} device={HEX} subdevice={HEX} state=Ready reply=Ok\(\(\)\)")
        require(tuple(int(word, 16) for word in tree.groups()) == (CLIENT, DEVICE, SUBDEVICE),
                "inconsistent_receipt", "wrong RM tree identity")
        self.clean_between(custody)
        self.take("phase=rm_tree_receipt ", r"root_status=0 device_status=0 subdevice_status=0 correlated=1")
        plan = self.take(
            "phase=vas_plan ", rf"client={HEX} vas={HEX} command={HEX} tables={HEX}\+{HEX} "
            rf"reserved={HEX}\.\.{HEX} root={HEX} pd2={HEX} pd1={HEX} pd1_slot=(8) slot_phys={HEX}",
        )
        client, vas, command, tables, size, start, end, root, pd2, pd1, _, slot = (
            int(word, 16) for word in plan.groups()
        )
        require(
            (client, vas, command, size, start, end, root, pd2, pd1, slot)
            == (CLIENT, VAS, COMMAND, 132 * 4096, 0x100000000, 0x120000000,
                tables + 131 * 4096, tables + 130 * 4096, tables + 129 * 4096,
                tables + 129 * 4096 + 64)
            and host <= tables < tables + size <= host_end and tables % 4096 == 0,
            "inconsistent_receipt", "unexpected VAS table plan",
        )
        if version in GOLDEN_PROMOTION:
            self.table_range = (tables, tables + size)
            require(not any(overlaps(phys, phys + length, [self.table_range])
                            for _, phys, length in self.mappings.values()),
                    "inconsistent_receipt", "golden mapping overlaps the local page tables")
        levels = [(i, body.removeprefix("phase=vas_level ")) for i, body in self.records
                  if body.startswith("phase=vas_level ")]
        expected = [(root, 0x20, 47), (pd2, 0x1000, 38), (pd1, 0x1000, 29)]
        require(len(levels) == 3, "incomplete_log", "expected three VAS level records")
        for (i, record), (address, length, shift) in zip(levels, expected):
            require(i > self.cursor and record == f"phys={address:#x} bytes={length:#x} aperture=1 shift={shift}",
                    "inconsistent_receipt", f"VAS level differs from plan at line {i}")
            self.cursor = i
        self.take("phase=vas_alloc ", r"status=0 correlated=1")
        prefix = f"pages_verified=132 root={root:#x} pd1_slot=8 pd1_word="
        self.take("phase=before_control ", prefix + "0x0000000000000000")
        expected_root = struct.pack("<4Q", (pd2 >> 4) | 2, 0, 0, 0)
        require(self.root("phase=before_control_root ", root) == expected_root,
                "inconsistent_receipt", "before-control root does not match the planned PD2 pointer")
        self.take("phase=control_raw side=request ", r"bytes=208 rows=13 complete=1")
        request = self.rows("phase=control_raw_row side=request ", 13)
        self.take("phase=control_raw side=reply ", r"bytes=Some\(208\) complete=1")
        reply = self.rows("phase=control_raw_row side=reply ", 13)
        expected_frame = reserved_pde_frame(start, end, expected)
        require(request == expected_frame, "inconsistent_receipt", "raw reserved-PDE request differs from VAS plan")
        status = struct.unpack_from("<I", reply, 12)[0]
        require(status != 31, "rm_status_31", "raw reserved-PDE reply status")
        require(reply == request, "inconsistent_receipt", "raw reserved-PDE reply status or echo mismatch")
        self.take("phase=vas_stage ", r"state=Ready reply=Ok\(\(\)\)")
        self.take("phase=copy_reserved_pdes ", r"status=0 correlated=1")
        raw = self.take("phase=after_control ", prefix + r"0x([0-9a-f]{16}) changed=([01]) submission=none")
        require(int(raw[2]) == int(int(raw[1], 16) != 0), "inconsistent_receipt",
                "PD1 changed flag disagrees with raw slot")
        require(self.root("phase=after_control_root ", root) == expected_root,
                "inconsistent_receipt", "after-control root does not match the planned PD2 pointer")
        return {"gpu_epoch": 1, "pd1_word": f"0x{raw[1]}",
                "control_request_sha256": hashlib.sha256(request).hexdigest(),
                "control_reply_sha256": hashlib.sha256(reply).hexdigest()}

    def root(self, phase, root):
        match = self.take(phase, f"root={root:#x} root_bytes=" + ROW)
        data = bytes.fromhex(match[1].replace(", ", " "))
        require(len(data) == 32, "incomplete_log", "expected a 32-byte root record")
        return data

    def read_context_sizes(self, preflight_line, zero_line):
        require(len(self.kgr) == len(PROMOTION_ENTRIES), "incomplete_log", "expected nine KGR context records")
        contexts = {}
        previous = preflight_line
        for (ident, init), source, (line, record) in zip(PROMOTION_ENTRIES, KGR_SOURCES, self.kgr):
            shared, read_only = int(ident not in (0, 2)), int(ident in (10, 11))
            match = re.fullmatch(rf"source={source} id={ident} bytes=(\d+) page=(\d+) align=(\d+) "
                                 rf"global={shared} init={init} ro={read_only}", record)
            require(match and previous < line < zero_line,
                    "inconsistent_receipt", f"incorrect KGR context at line {line}")
            size, page_shift, align_shift = map(int, match.groups())
            expected_page = 21 if size >= 1 << 21 else 16 if size >= 1 << 16 else 12
            expected_align = (size - 1).bit_length() if ident == 5 else expected_page
            require(0 < size <= 1 << 30 and page_shift == expected_page and align_shift == expected_align
                    and align_shift >= page_shift
                    and (ident != 0 or (size >= 0x41000 and size % PAGE_BYTES == 0)),
                    "inconsistent_receipt", f"invalid KGR size or alignment for ID {ident}")
            page = 1 << page_shift
            allocation = (size + page - 1) & -page
            contexts[ident] = (size, allocation, 1 << align_shift)
            previous = line
        require(contexts[10] == contexts[11], "inconsistent_receipt", "KGR privilege-map sizes differ")
        return contexts

    def read_mappings(self, host, host_end):
        ids = [ident for ident, _ in PROMOTION_ENTRIES if ident != 10]
        records = [(i, body.removeprefix("phase=mapping ")) for i, body in self.records
                   if body.startswith("phase=mapping ")]
        require(len(records) == len(ids), "incomplete_log", "expected eight golden mapping records")
        mappings = {}
        previous_end, physical_ranges = 0x02000000, []
        for ident, (i, record) in zip(ids, records):
            access = "ReadOnly" if ident == 11 else "ReadWrite"
            match = re.fullmatch(rf"id={ident} va={HEX} phys={HEX} bytes={HEX} privileged=1 access={access}",
                                 record)
            require(match and i > self.cursor, "inconsistent_receipt", f"incorrect golden mapping at line {i}")
            va, phys, length = (int(word, 16) for word in match.groups())
            _, allocation, alignment = self.contexts[ident]
            expected_va = (previous_end + alignment - 1) & -alignment
            require(va == expected_va, "inconsistent_receipt",
                    f"golden mapping VA differs from the allocation plan at line {i}")
            require(va < va + length <= 1 << 28
                    and host <= phys < phys + length <= host_end
                    and length == allocation <= MAX_MAPPED_SPAN
                    and phys & (alignment - 1) == 0
                    and not overlaps(phys, phys + length, physical_ranges),
                    "inconsistent_receipt", f"misaligned, overlapping or out-of-range mapping at line {i}")
            physical_ranges.append((phys, phys + length))
            previous_end, self.cursor = va + length, i
            mappings[ident] = (va, phys, length)
        return mappings

    def c56f(self, version, post_vas):
        self.take("phase=golden_vas ", f"admitted=1 client={CLIENT:#x} vas={VAS:#x} retained=1")
        self.clean_between(post_vas)
        reply = self.take("phase=golden_channel_reply ",
                          r"bytes=392 expected=392 status=Some\(0\) params=Some\(360\) changes=(\d+) captured=(\d+)")
        changes, captured = map(int, reply.groups())
        require(changes == captured <= 12, "incomplete_log", "allocation changed-word evidence incomplete")
        records = [(i, body.removeprefix("phase=golden_channel_reply_diff ")) for i, body in self.records
                   if body.startswith("phase=golden_channel_reply_diff ")]
        require(len(records) == captured, "incomplete_log", "allocation changed-word count mismatch")
        previous_offset = -1
        for i, record in records:
            match = re.fullmatch(rf"offset={HEX} request={HEX} reply={HEX}", record)
            require(match, "incomplete_log", f"malformed allocation diff at line {i}")
            offset, request, echoed = (int(word, 16) for word in match.groups())
            require(i > self.cursor and previous_offset < offset and offset in (0x84, 0xf0)
                    and request == 0 and 0 < echoed < 1 << 32,
                    "inconsistent_receipt", f"bad allocation diff at line {i}")
            self.cursor, previous_offset = i, offset
        allocation = self.cursor
        # v181 was signed before 1bf6e4c77 renamed this field.
        schedule = CHANNEL_SCHEDULE[version]
        self.take("phase=golden_channel ", f"client={CLIENT:#x} handle={CHANNEL:#x} allocated=1 {schedule} submission=none")
        self.clean_between(allocation)

    def promotion(self):
        self.take("phase=promotion_request ", f"bytes=560 rows=35 control={PROMOTE:#x}")
        packet = self.rows("phase=promotion_request_row ", 35)
        expected_header = struct.pack("<12I", 1, 0, 0, CLIENT, CHANNEL, 0, 0, 0, 0, 0, 9, 0)
        require(packet[:48] == expected_header and packet[48 + 9 * 32:] == bytes(7 * 32),
                "inconsistent_receipt", "promotion parameter identity, entry count, or padding mismatch")
        entries = struct.iter_unpack("<QQQIHBB", packet[48:48 + 9 * 32])
        host, host_end = self.host_aperture
        for (phys, va, size, attr, ident, init, nonmapped), expected in zip(entries, PROMOTION_ENTRIES):
            require((ident, init) == expected
                    and nonmapped == (ident == 10)
                    and (host <= phys < phys + size <= host_end and phys % 4096 == 0 and attr == 4
                         if init else phys == size == attr == 0),
                    "inconsistent_receipt", "invalid promotion parameter entry")
            context_size, allocation, alignment = self.contexts[ident]
            require(not init or size == context_size, "inconsistent_receipt",
                    f"promotion initialization size for ID {ident} differs from KGR")
            if nonmapped:
                mapped_ranges = [(start, start + length) for _, start, length in self.mappings.values()]
                require(va == 0 and phys % alignment == 0 and phys + allocation <= host_end
                        and not overlaps(phys, phys + allocation, [self.table_range, *mapped_ranges]),
                        "inconsistent_receipt", "invalid or overlapping nonmapped promotion backing")
                self.nonmapped_range = (phys, phys + allocation)
            else:
                mapped_va, mapped_phys, mapped_size = self.mappings[ident]
                require(va == mapped_va and (not init or (phys == mapped_phys and size <= mapped_size)),
                        "inconsistent_receipt", "promotion entry disagrees with golden mapping")
        sent = self.cursor
        self.take("phase=golden_promoted ", f"client={CLIENT:#x} channel={CHANNEL:#x} entries=9 submission=none")
        self.clean_between(sent)
        promoted = self.cursor
        reply = self.take("phase=c797_initialized ", rf"client={CLIENT:#x} free=(.+) submission=none")
        require(reply[1] == f"Object {{ client: {CLIENT}, object: {OBJECT} }}",
                "inconsistent_receipt", "C797 initialization requires the identified RM_FREE object")
        self.clean_between(promoted)
        return hashlib.sha256(packet).hexdigest()

    def child_runlist(self):
        require(len(self.routes) == 1, "incomplete_log", "expected one GR0 route preflight record")
        route_line, route = self.routes[0]
        class_line = self.classes[0][0]
        require(any(class_line < sample < route_line for sample, _ in self.vtd)
                and self.gsp_ready[0][0] < class_line < route_line < self.kgr[0][0]
                and any(self.kgr[-1][0] < sample < self.records[0][0] for sample, _ in self.vtd),
                "inconsistent_receipt", "GR0 route is out of class, VT-d or custody order")
        geometry = re.fullmatch(
            rf"index=0 descriptor={HEX} runlist=(\d+) base={HEX} channels=(\d+) chram={HEX} "
            rf"pbdma=\[{PBDMA}, {PBDMA}\]", route
        )
        require(geometry, "inconsistent_receipt", "malformed GR0 route geometry")
        descriptor, base, chram_base = (int(geometry[i], 16) for i in (1, 3, 5))
        runlist, channels = (int(geometry[i]) for i in (2, 4))
        pbdma = [int(geometry[i][5:-1]) for i in (6, 7) if geometry[i] != "None"]
        require(descriptor < 1 << 32 and runlist < 1 << 32 and 64 <= channels <= 4096
                and channels & (channels - 1) == 0 and 0 < base <= BAR0_END - 0x18 and base % 4 == 0
                and 0 < chram_base <= BAR0_END - 4 * channels and chram_base % 16 == 0
                and pbdma and len(set(pbdma)) == len(pbdma)
                and all(0x40000 <= address < BAR0_END and address % 0x800 == 0 for address in pbdma),
                "inconsistent_receipt", "invalid GR0 runlist or CHID geometry")
        return runlist

    def child(self, version):
        runlist = self.child_runlist()
        chram = r"0x([0-9a-f]{8})"
        self.take("phase=private_zero ", r"verified=1 main_patch=2", records=self.child_records)
        self.take("phase=rm_tree ", f"client={CHILD_CLIENT:#x} correlated=1", records=self.child_records)
        owner = f"client={CHILD_CLIENT:#x} vas={VAS:#x}"
        allocated = f"{owner} channel={CHILD_CHANNEL:#x} runlist={runlist} chid={CHILD_CHID}"
        vas = self.take("phase=vas_verified ", rf"{owner} root={HEX} pages=132 reserved_word=0x([0-9a-f]{{16}})",
                        records=self.child_records)
        root = int(vas[1], 16)
        tables = root - 131 * PAGE_BYTES
        ranges = [(phys, phys + length) for _, phys, length in self.mappings.values()]
        host, host_end = self.host_aperture
        require(host <= tables < root + PAGE_BYTES <= host_end and root % PAGE_BYTES == 0
                and not overlaps(tables, root + PAGE_BYTES, [self.table_range, self.nonmapped_range, *ranges]),
                "inconsistent_receipt", "child table extent disagrees with retained golden custody")
        attempt = self.take(
            "phase=c56f_attempt ",
            rf"client={CHILD_CLIENT:#x} parent={DEVICE:#x} vas={VAS:#x} channel={CHILD_CHANNEL:#x} "
            rf"runlist={runlist} chid={CHILD_CHID} method_bytes=(\d+)",
            records=self.child_records,
        )
        require(0 < int(attempt[1]) <= 65536, "inconsistent_receipt", "invalid child method buffer size")
        reply = self.take("phase=c56f_reply ",
                          r"bytes=392 status=Some\(0\) params=Some\(360\) changes=(\d+)",
                          records=self.child_records)
        changes = int(reply[1])
        words = [(line, record) for line, record in self.child_records if record.startswith("phase=c56f_reply_word ")]
        require(len(words) == changes <= 2, "incomplete_log", "expected complete child allocation differences")
        previous_offset = -1
        for line, record in words:
            match = re.fullmatch(rf"phase=c56f_reply_word at={HEX} request={HEX} reply={HEX}", record)
            require(match, "incomplete_log", f"malformed child allocation difference at line {line}")
            offset, request, echoed = (int(word, 16) for word in match.groups())
            require(line > self.cursor and previous_offset < offset and offset in (0x84, 0xf0)
                    and request == 0 and 0 < echoed < 1 << 32,
                    "inconsistent_receipt", f"invalid child allocation difference at line {line}")
            self.cursor, previous_offset = line, offset

        if version == 183:
            final = self.take(
                "complete ", rf"{allocated} chram={chram} c56f=allocated pdb=unverified "
                r"c7c0=unallocated quiet_ms=250 backing=retained submission=none",
                records=self.child_records,
            )
            require(not self.bind_records, "inconsistent_receipt", "BIND records in the allocation-only image")
            qualified = final
        else:
            qualified = self.take("phase=c56f_qualified ", rf"{allocated} chram={chram} quiet_ms=250",
                                  records=self.bind_records)
            bound = f"client={CHILD_CLIENT:#x} channel={CHILD_CHANNEL:#x} engine=1"
            self.take("phase=bind_reply ", f"{bound} command=0xa06f0104 status=0 params=4 correlated=1",
                      records=self.bind_records)
            if version == 184:
                final = self.take(
                    "complete ", rf"{bound} chram={chram} c56f=bound schedule_rpc=none child_promotion=none "
                    r"c7c0=unallocated quiet_ms=250 backing=retained submission=none",
                    records=self.bind_records,
                )
            else:
                before_schedule = self.schedule(bound, runlist, chram)
                if version == 185:
                    slot = f"{bound} runlist={runlist} chid={CHILD_CHID}"
                    final = self.take(
                        "complete ", rf"{slot} chram_after={chram} schedule_rpc=acknowledged child_promotion=none "
                        r"c7c0=unallocated quiet_ms=250 backing=retained submission=none",
                        records=self.schedule_records,
                    )
                else:
                    before_promotion = self.child_promotion(chram)
                    if version == 186:
                        final = self.take(
                            "complete ", rf"{owner} channel={CHILD_CHANNEL:#x} entries=8 runlist={runlist} "
                            rf"chid={CHILD_CHID} chram_after={chram} child_promotion=acknowledged "
                            r"c7c0=unallocated quiet_ms=250 backing=retained submission=none",
                            records=self.promotion_records,
                        )
                    elif version in (190, 192, 197):
                        final, before_c797 = self.c797(version, runlist, chram)
                    else:
                        final, before_c7c0 = self.c7c0(version, runlist, chram)
        guard_records = len(self.guard_parks) + len(self.control_vtd_changes) if version in CONTROL_STAGES else 0
        require(len(self.child_records) == 5 + changes + (version == 183) + guard_records
                and len(self.bind_records) == {183: 0, 184: 3, 185: 2, 186: 2, 187: 2, 188: 2, 189: 2, 190: 2, 191: 2, 192: 2, 197: 2}[version]
                and len(self.schedule_records) == {183: 0, 184: 0, 185: 3, 186: 2, 187: 2, 188: 2, 189: 2, 190: 2, 191: 2, 192: 2, 197: 2}[version]
                and len(self.promotion_records) == {183: 0, 184: 0, 185: 0, 186: 3, 187: 2, 188: 2, 189: 2, 190: 2, 191: 2, 192: 2, 197: 2}[version]
                and len(self.c7c0_records) == {187: 3, 188: 2, 189: 2, 191: 2}.get(version, 0)
                and len(self.userd_records) == (version == 188)
                and len(self.c797_records) == {190: 3, 192: 2, 197: 2}.get(version, 0),
                "inconsistent_receipt", "unexpected child lifecycle records")
        require(int(qualified[1], 16) != 0xffffffff and (final is None or int(final[1], 16) != 0xffffffff),
                "inconsistent_receipt", "child CHRAM observation is unreadable")
        evidence = {"client": f"{CHILD_CLIENT:#x}", "parent": f"{DEVICE:#x}", "vas": f"{VAS:#x}",
                "channel": f"{CHILD_CHANNEL:#x}", "chid": CHILD_CHID, "runlist": runlist,
                "root": f"{root:#x}", "reserved_pd1_word": f"0x{vas[2]}",
                "allocation_chram": f"0x{qualified[1]}", "terminal_chram": f"0x{final[1]}" if final is not None else None,
                "allocation_quiet_ms": 250, "bind_quiet_ms": 250 if version != 183 else None,
                "quiet_evidence": "driver_reported", "installed_pdb": "unverified",
                "scheduling": "unverified", "execution": "unverified"}
        if version >= 185:
            evidence.update(schedule_rpc="acknowledged", schedule_quiet_ms=250,
                            pre_schedule_chram=f"0x{before_schedule}")
        if version >= 186:
            evidence.update(subdevice=f"{SUBDEVICE:#x}", promotion_rpc="acknowledged",
                            promotion_quiet_ms=250, promotion_entries=8,
                            pre_promotion_chram=f"0x{before_promotion}")
        if version in (187, 188, 189, 191):
            evidence.update(c7c0_rpc="allocated", c7c0_object=f"{C7C0_OBJECT:#x}", c7c0_quiet_ms=250,
                            pre_c7c0_chram=f"0x{before_c7c0}", submission="none")
        if version == 188:
            gp_get, gp_put = int(final[2]), int(final[3])
            require(max(gp_get, gp_put) < 512, "inconsistent_receipt", "USERD indices exceed the pinned ring size")
            evidence["userd"] = {"gp_get": gp_get, "gp_put": gp_put, "token_rpc": "none"}
        if version in (190, 192, 197):
            evidence.update(c797_rpc="allocated", c797_object=f"{C797_OBJECT:#x}", c797_quiet_ms=250,
                            pre_c797_chram=f"0x{before_c797}", backing="retained", submission="none")
        if version in (192, 197):
            self.token_records = [row for row in self.graphics_records if not row[1].startswith(GRAPHICS_CONTROL_PHASES)]
            self.control_records = [row for row in self.graphics_records if row[1].startswith(GRAPHICS_CONTROL_PHASES)]
        if version in (189, *CONTROL_STAGES):
            evidence["token"], evidence["terminal_chram"] = self.token(version, runlist, chram)
        if version in CONTROL_STAGES:
            control = self.control(version, runlist, chram)
            evidence.update(control=control, terminal_chram=control["chram"], submission=control["submission"])
        return evidence

    def schedule(self, owner, runlist, chram):
        slot = f"{owner} runlist={runlist} chid={CHILD_CHID}"
        before = self.take("phase=schedule_attempt ", rf"{slot} chram_before={chram}",
                           records=self.schedule_records)
        self.take("phase=schedule_reply ", f"{owner} command=0xa06f0103 status=0 params=2 echo=0100 correlated=1",
                  records=self.schedule_records)
        require(int(before[1], 16) != 0xffffffff, "inconsistent_receipt", "pre-SCHEDULE CHRAM observation is unreadable")
        return before[1]

    def child_promotion(self, chram):
        owner = f"client={CHILD_CLIENT:#x} subdevice={SUBDEVICE:#x}"
        before = self.take("phase=promotion_attempt ",
                           rf"{owner} vas={VAS:#x} channel={CHILD_CHANNEL:#x} chram_before={chram}",
                           records=self.promotion_records)
        self.take("phase=promotion_reply ",
                  f"{owner} channel={CHILD_CHANNEL:#x} command={PROMOTE:#x} status=0 params=560 entries=8 echo=exact correlated=1",
                  records=self.promotion_records)
        require(int(before[1], 16) != 0xffffffff, "inconsistent_receipt", "pre-promotion CHRAM observation is unreadable")
        return before[1]

    def c797(self, version, runlist, chram):
        client = f"client={CHILD_CLIENT:#x}"
        object_handle = f"channel={CHILD_CHANNEL:#x} object={C797_OBJECT:#x}"
        owner = f"{client} vas={VAS:#x} {object_handle}"
        before = self.take("phase=c797_attempt ", rf"{owner} chram_before={chram}", records=self.c797_records)
        self.take("phase=c797_reply ",
                  f"{client} {object_handle} class=0xc797 status=0 params=0 body=32 echo=exact correlated=1",
                  records=self.c797_records)
        terminal = None
        if version == 190:
            terminal = self.take(
                "complete ", rf"{owner} runlist={runlist} chid={CHILD_CHID} chram_after={chram} "
                r"c797=allocated quiet_ms=250 backing=retained submission=none",
                records=self.c797_records,
            )
        require(int(before[1], 16) != 0xffffffff, "inconsistent_receipt", "pre-C797 CHRAM observation is unreadable")
        return terminal, before[1]

    def c7c0(self, version, runlist, chram):
        client = f"client={CHILD_CLIENT:#x}"
        object_handle = f"channel={CHILD_CHANNEL:#x} object={C7C0_OBJECT:#x}"
        owner = f"{client} vas={VAS:#x} {object_handle}"
        before = self.take("phase=c7c0_attempt ", rf"{owner} chram_before={chram}", records=self.c7c0_records)
        self.take("phase=c7c0_reply ",
                  f"{client} {object_handle} class=0xc7c0 status=0 params=0 body=32 echo=exact correlated=1",
                  records=self.c7c0_records)
        slot = f"{owner} runlist={runlist} chid={CHILD_CHID}"
        if version == 187:
            terminal = self.take(
                "complete ", rf"{slot} chram_after={chram} "
                r"c7c0=allocated quiet_ms=250 backing=retained submission=none",
                records=self.c7c0_records,
            )
        elif version == 188:
            terminal = self.take(
                "complete ", rf"{slot} chram={chram} gp_get=([0-9]{{1,10}}) gp_put=([0-9]{{1,10}}) "
                r"token_rpc=none backing=retained submission=none",
                records=self.userd_records,
            )
        else:
            terminal = None
        require(int(before[1], 16) != 0xffffffff, "inconsistent_receipt", "pre-C7C0 CHRAM observation is unreadable")
        return terminal, before[1]

    def token_body(self, side):
        def take(prefix, pattern):
            return self.take(prefix, pattern, records=self.token_records)

        record = take(f"phase=token_body side={side} ",
                      r"bytes=(0|[1-9][0-9]?|None|Some\([0-9]{1,20}\)) rows=([0-4]) complete=([01])")
        size, rows, complete = record.groups()
        if complete == "0":
            require(side == "reply" and rows == "0" and
                    (size == "None" or (size.startswith("Some(") and 28 < int(size[5:-1]) < 2**64)),
                    "inconsistent_receipt", "invalid unavailable token body")
            return None, None, 1, None if size == "None" else int(size[5:-1])
        require(size.isdecimal() and int(size) <= 28, "inconsistent_receipt", "invalid token body length")
        size = int(size)
        count = (size + 7) // 8
        require(int(rows) == count, "inconsistent_receipt", "invalid token body row count")
        body = bytearray()
        for offset in range(0, size, 8):
            width = min(8, size - offset)
            words = ", ".join([r"[0-9a-f]{2}"] * width)
            row = take(f"phase=token_body_row side={side} at={offset} ", rf"data=\[({words})\]")
            body.extend(bytes.fromhex(row[1].replace(",", "")))
        digest = take(f"phase=token_body_sha side={side} ", r"sha256=([0-9a-f]{64})")[1]
        require(hashlib.sha256(body).hexdigest() == digest, "inconsistent_receipt", "token body digest mismatch")
        return bytes(body), digest, count + 2, size

    def token(self, version, runlist, chram):
        def take(prefix, pattern):
            return self.take(prefix, pattern, records=self.token_records)

        graphics = version in (192, 197)
        object_handle = C797_OBJECT if graphics else C7C0_OBJECT
        if graphics and self.guard_parks and not self.control_records and (
            not self.token_records or self.token_records[-1][0] < self.guard_parks[0][0]
            and not any(record.startswith("phase=token_reply ") for _, record in self.token_records)
        ):
            error = self.guard_park()
            raise Stop("vtd_fault", "nested GuardClock parked before token reply",
                       {"submission": "none", "backing": "retained", "stopped_reason": error})
        if graphics and len(self.token_records) == 1:
            stopped = take("stopped phase=", r'(pre_token_events|pre_token_userd) reason=(.+) backing=retained submission=none')
            require(not self.control_records and not self.guard_parks, "inconsistent_receipt",
                    "records follow an early token stop")
            raise Stop("token_precondition", f"driver parked at {stopped[1]}",
                       {"submission": "none", "backing": "retained", "stopped_reason": stopped[2]})
        owner = (f"client={CHILD_CLIENT:#x} vas={VAS:#x} channel={CHILD_CHANNEL:#x} "
                 f"object={object_handle:#x} runlist={runlist} chid={CHILD_CHID}")
        take("phase=owner ", owner)
        if graphics and len(self.token_records) == 3:
            take("phase=before ", rf"chram={chram} gp_get=[0-9]{{1,10}} gp_put=[0-9]{{1,10}}")
            stopped = take("stopped phase=", r"(pre_token_chram|pre_token_state) reason=(.+) backing=retained submission=none")
            require(not self.control_records and not self.guard_parks, "inconsistent_receipt",
                    "records follow an early token stop")
            raise Stop("token_precondition", f"driver parked at {stopped[1]}",
                       {"submission": "none", "backing": "retained", "stopped_reason": stopped[2]})
        before = take("phase=before ", rf"chram={chram} gp_get=0 gp_put=0")
        # Pinned fifo::gr_channel_ready requires ENABLE and clears FAULT and BUSY.
        require(runlist < 128 and int(before[1], 16) & READY_CHRAM_MASK == 2,
                "inconsistent_receipt", "token pre-state is not enabled and idle")
        candidate = (runlist << 16) | CHILD_CHID
        take("phase=token_request ", f"function=76 command=0xc36f0108 pf_candidate={candidate:#010x} layer=rm_body")
        request, request_sha, request_records, _ = self.token_body("request")
        expected_request = struct.pack("<7I", CHILD_CLIENT, CHILD_CHANNEL, 0xc36f0108, 0, 4, 0, 0)
        require(request == expected_request, "inconsistent_receipt", "wrong token RM_CONTROL request")
        take("phase=token_reply ", r"layer=rm_body")
        reply, reply_sha, reply_records, reply_bytes = self.token_body("reply")
        result = take("phase=token_result ", r"result=(Ok\([0-9a-f]{1,8}\)|Err\(.+\))")[1]
        userd = r"gp_get=([0-9]{1,10}) gp_put=([0-9]{1,10})"
        if graphics:
            userd = rf"(?:{userd}|userd=unavailable)"
        after = take("phase=after ", rf"chram={chram} {userd}")
        get_after, put_after = (None, None) if after[2] is None else (int(after[2]), int(after[3]))
        require(get_after is None or max(get_after, put_after) < 2**32,
                "inconsistent_receipt", "invalid raw USERD index")
        evidence = {"request_sha256": request_sha, "reply_sha256": reply_sha, "reply_bytes": reply_bytes,
                    "pf_candidate": f"{candidate:#010x}", "chram_before": f"0x{before[1]}",
                    "chram_after": f"0x{after[1]}", "gp_get_after": get_after, "gp_put_after": put_after,
                    "submission": "none", "doorbell": "unverified", "backing": "retained"}
        count = 6 + request_records + reply_records
        status = struct.unpack_from("<I", reply, 12)[0] if reply and reply[:12] == request[:12] and len(reply) >= 16 else None
        valid = (status == 0 and len(reply) == 28 and struct.unpack_from("<I", reply, 16)[0] == 4)
        if status == 31:
            raise Stop("rm_status_31", "token RM_CONTROL body reported status 31")
        if graphics and self.guard_parks and not self.control_records:
            require(len(self.token_records) == count, "inconsistent_receipt", "records contradict nested token park")
            error = self.guard_park()
            raise Stop("vtd_fault", "nested GuardClock parked after token RPC",
                       dict(evidence, stopped_reason=error))
        if graphics and len(self.token_records) == count + 1 and self.token_records[-1][1].startswith("stopped phase=post_token_quiet "):
            stopped = take("stopped phase=post_token_quiet ", r"reason=(.+) backing=retained submission=none")
            require(not self.control_records, "inconsistent_receipt", "publication contradicts token quiet stop")
            raise Stop("token_quiet_failed", "driver parked while checking post-token faults",
                       dict(evidence, stopped_reason=stopped[1]))
        if result.startswith("Err("):
            require(not valid, "inconsistent_receipt", "token error contradicts successful reply")
            phase = "token_transport" if graphics and reply_bytes is None else "token_rpc"
            terminal = take(f"stopped phase={phase} ", r"reason=(.+) backing=retained submission=none")
            reason = "token_transport_uncertain" if reply_bytes is None else "token_rpc_failed"
            stopped_error = terminal[1]
            if status is not None and status != 0:
                expected_debug = f"Rm {{ what: c36f0108, status: {status:x} }}"
                expected_stop = f"Rm {{ what: {0xc36f0108}, status: {status} }}"
            elif reply is not None:
                description = ("unexpected RM_CONTROL reply" if reply[:12] != request[:12]
                               else "bad parameter length")
                expected_debug = expected_stop = f'Gsp("work submit token: {description}")'
            elif reply_bytes is None:
                rpc = re.fullmatch(r"Rpc \{ function: 76, status: ([1-9][0-9]{0,9}) \}", stopped_error)
                timeout = re.fullmatch(r"Timeout \{ reg: (0|[1-9][0-9]{0,9}), last: (0|[1-9][0-9]{0,9}) \}",
                                       stopped_error)
                falcon = re.fullmatch(r'FalconFailed \{ falcon: "sec2-resume", mbox0: ([1-9][0-9]{0,9}), mbox1: 0 \}',
                                      stopped_error)
                if timeout:
                    reg, last = map(int, timeout.groups())
                    require(max(reg, last) < 2**32, "inconsistent_receipt", "invalid sequencer timeout word")
                    expected_debug = f"Timeout {{ reg: {reg:x}, last: {last:x} }}"
                elif falcon:
                    mbox0 = int(falcon[1])
                    require(mbox0 < 2**32, "inconsistent_receipt", "invalid SEC2 resume mailbox word")
                    expected_debug = f'FalconFailed {{ falcon: "sec2-resume", mbox0: {mbox0:x}, mbox1: 0 }}'
                elif rpc:
                    outer_status = int(rpc[1])
                    require(outer_status < 2**32, "inconsistent_receipt", "invalid outer RPC status")
                    expected_debug = f"Rpc {{ function: 4c, status: {outer_status:x} }}"
                else:
                    require(stopped_error == "QueueFull" or re.fullmatch(r'Gsp\(".+"\)', stopped_error),
                            "inconsistent_receipt", "unexpected absent-body token error")
                    expected_debug = stopped_error
                expected_stop = stopped_error
                if stopped_error == 'Gsp("Intel VT-d drained fault classification unavailable")':
                    reason = "vtd_fault"
            else:
                rm = re.fullmatch(rf"Rm \{{ what: {0xc36f0108}, status: ([1-9][0-9]{{0,9}}) \}}", stopped_error)
                if rm:
                    observed_status = int(rm[1])
                    require(observed_status < 2**32, "inconsistent_receipt", "invalid oversized RM status")
                    expected_debug = f"Rm {{ what: c36f0108, status: {observed_status:x} }}"
                else:
                    require(stopped_error in ('Gsp("work submit token: unexpected RM_CONTROL reply")',
                                              'Gsp("work submit token: bad parameter length")'),
                            "inconsistent_receipt", "unexpected oversized-body token error")
                    expected_debug = stopped_error
                expected_stop = stopped_error
            require(stopped_error == expected_stop and result == f"Err({expected_debug})",
                    "inconsistent_receipt", "token result and stopped reason contradict the trace")
            require(len(self.token_records) == count + 1, "inconsistent_receipt", "unexpected token records")
            require(not self.control_records and not self.guard_parks, "inconsistent_receipt",
                    "control or GuardClock records contradict terminal token error")
            raise Stop(reason, "driver parked after token RPC error",
                       dict(evidence, result=result, stopped_reason=stopped_error))
        require(valid, "inconsistent_receipt", "missing or uncorrelated successful token reply")
        token = struct.unpack_from("<I", reply, 24)[0]
        require(result == f"Ok({token:x})", "inconsistent_receipt", "result does not match raw RM token")
        evidence.update(rm_token=f"{token:#010x}")
        terminals = "quiet_ms=250 backing=retained submission=none"
        conflict = token not in (0, candidate)
        if graphics and len(self.token_records) == count + 1:
            after_chram = int(after[1], 16)
            if conflict:
                phase = "token_conflict"
                error = re.escape('Gsp("fresh C797 token differs from PF route")')
            elif get_after is None:
                phase, error = "post_token_userd", ".+"
            elif (get_after, put_after) == (0, 0) and after_chram == 0xffffffff:
                phase, error = "post_token_chram", ".+"
            else:
                require((get_after, put_after) != (0, 0) or after_chram & READY_CHRAM_MASK != 2,
                        "inconsistent_receipt", "post-token state stop contradicts captured state")
                phase = "post_token_state"
                error = re.escape('Gsp("fresh C797 state changed after token query")')
            stopped = take(f"stopped phase={phase} ", rf"reason=({error}) backing=retained submission=none")
            require(not self.control_records and not self.guard_parks, "inconsistent_receipt",
                    "publication contradicts retained token stop")
            raise Stop("token_conflict" if conflict else "token_postcondition", f"driver parked at {phase}",
                       dict(evidence, quiet_ms=250, stopped_reason=stopped[1]))
        if conflict:
            require(not graphics, "inconsistent_receipt", "conflicting nonzero token cannot authorize graphics control")
            take("phase=token_conflict ", f"rm_token={token:#010x} pf_candidate={candidate:#010x}")
        if version == 191 and self.guard_parks and (
            not self.control_records or self.guard_parks[0][0] < self.control_records[0][0]
        ):
            require(not self.control_records and len(self.token_records) == count + conflict,
                    "inconsistent_receipt", "records contradict pre-attempt GuardClock park")
            error = self.guard_park()
            raise Stop("vtd_fault", "nested GuardClock parked before control attempt",
                       dict(evidence, stopped_reason=error))
        evidence["quiet_ms"] = 250
        if conflict:
            take("phase=token_conflict_park ", terminals)
            require(len(self.token_records) == count + 2, "inconsistent_receipt", "unexpected token records")
            require(not self.control_records and not self.guard_parks, "inconsistent_receipt",
                    "control or GuardClock records contradict terminal token conflict")
            raise Stop("token_conflict", "conflicting nonzero RM token, retained park", evidence)
        if version == 189:
            take("complete ", f"rm_token={token:#010x} pf_candidate={candidate:#010x} {terminals}")
        require(len(self.token_records) == count + (version == 189)
                and (get_after, put_after) == (0, 0) and int(after[1], 16) & READY_CHRAM_MASK == 2,
                "inconsistent_receipt", "token post-state is not enabled and idle or unexpected token records")
        return evidence, f"0x{after[1]}"

    def guard_park(self):
        return self.take(GUARD_PARK, r'reason=(Gsp\("[^"]*VT-d[^"]*"\)) pool=retained',
                         records=self.guard_parks)[1]

    def control(self, version, runlist, chram):
        _, entry, push_bytes, object_name, fence = CONTROL_STAGES[version]
        def take(prefix, pattern):
            return self.take(prefix, pattern, records=self.control_records)

        candidate = (runlist << 16) | CHILD_CHID
        take(CONTROL_ATTEMPT, f"channel={CHILD_CHANNEL:#x} runlist={runlist} chid={CHILD_CHID} token={candidate:#010x}")
        has_publication = any(record.startswith(CONTROL_PUBLICATION) for _, record in self.control_records)
        evidence = {"submission": "uncertain"}
        if has_publication:
            take(CONTROL_PUBLICATION, publication_fields(entry, push_bytes))
            evidence.update(submission="control_published", entry=entry, entry_bytes=8, push_bytes=push_bytes)
        if self.guard_parks:
            error = self.guard_park()
            require(len(self.control_records) == 1 + has_publication, "inconsistent_receipt",
                    "nested GuardClock park has conflicting control records")
            raise Stop("vtd_fault", "nested GuardClock parked while waiting for RM",
                       dict(evidence, backing="retained", stopped_reason=error), evidence_key="control")

        if any(record.startswith("stopped ") for _, record in self.control_records):
            if any(record.startswith("stopped phase=pre_control_events ") for _, record in self.control_records):
                stopped = take("stopped phase=pre_control_events ", r"reason=(.+) backing=retained submission=none")
                require(len(self.control_records) == 2, "inconsistent_receipt", "unexpected pre-control stop records")
                raise Stop("control_fault", "pre-control event check failed",
                           dict(evidence, submission="none", backing="retained", stopped_reason=stopped[1]),
                           evidence_key="control")
            error = take("phase=control_error ", r"reason=(.+)")[1]
            phases = "control_events|control_fence|control_chram|control_wait" if has_publication else "publication"
            stopped = take("stopped ", rf"phase=({phases}) backing=retained submission={evidence['submission']}")
            require(len(self.control_records) == 3 + has_publication, "inconsistent_receipt",
                    "unexpected records at retained control stop")
            reason = ("control_timeout" if stopped[1] == "control_wait" and
                      error == ('Gsp("fresh GR control completion timeout")' if version in (192, 197)
                                else 'Gsp("fresh C7C0 control completion timeout")') else "control_fault")
            raise Stop(reason, f"control stopped at {stopped[1]}",
                       dict(evidence, backing="retained", stopped_reason=error), evidence_key="control")

        require(has_publication, "incomplete_log", "missing control publication")
        fenced = take("phase=control_fenced ",
                      rf"get=1 put=1 fence={fence} guard=0x513ba710 chram={chram} quiet_ms=250")
        state = int(fenced[1], 16)
        if version == 197:
            # GA100 CHRAM NEXT/ON_PBDMA/ON_ENG are residency, not activity.
            # An exact fence and GET=PUT=1 precede this check.
            require(state & 0x2 and not state & ((1 << 3) | (0xf << 8) | (1 << 4) | (1 << 5) | (1 << 12)),
                    "inconsistent_receipt", "terminal control CHRAM is disabled, active or faulted")
        else:
            require(state & READY_CHRAM_MASK == 2,
                    "inconsistent_receipt", "terminal control CHRAM is not enabled and idle")
        take("complete ", f"{object_name}=allocated shader_dispatches=0 backing=retained submission=control_fenced")
        require(len(self.control_records) == 4, "inconsistent_receipt", "unexpected control lifecycle records")
        return dict(evidence, submission="control_fenced", backing="retained", shader_dispatches=0,
                    gp_get=1, gp_put=1, fence=fence, guard="0x513ba710", chram=f"0x{fenced[1]}",
                    quiet_ms=250)

    def verify(self, version):
        try:
            self.check_stops(version)
            evidence = self.verify_sequence(version)
            require(not self.control_vtd_changes, "vtd_fault", "GuardClock reported changed VT-d counters")
            return evidence
        except Stop as exc:
            if version in CONTROL_STAGES and self.control_vtd_changes and exc.reason in (
                "vtd_fault", "control_fault", "control_timeout", "incomplete_log", "inconsistent_receipt"
            ):
                line = self.control_vtd_changes[-1]
                if exc.evidence is not None and self.cursor <= line:
                    exc.evidence = None
                exc.reason = "vtd_fault"
                exc.detail = f"GuardClock reported changed VT-d counters at line {line}: {exc.detail}"
            if version in CONTROL_STAGES and self.control_observed and (exc.evidence is None or exc.evidence_key != "control"):
                # A global fault or truncated log may precede sequence checking.
                # Report only the observed serial custody markers in that case.
                published = "publication_line" in self.control_observed
                exc.evidence = dict(self.control_observed, submission="control_published" if published else "uncertain",
                                    evidence="serial_markers")
                exc.evidence_key = "control"
            raise

    def verify_sequence(self, version):
        require(version in (190, 192, 197) or not self.c797_records, "inconsistent_receipt", "conflicting C797 diagnostic")
        require(version in (189, 191) or not self.token_records, "inconsistent_receipt", "conflicting token diagnostic")
        zero_line = None
        if version != 179:
            self.take("phase=golden_zero ", r"verified=1 pre_vas=1")
            zero_line = self.cursor
        evidence = self.vas(version, zero_line)
        post_vas = self.cursor
        if version == 179:
            self.take("complete ", re.escape(TERMINALS[179].removeprefix("complete ")))
            self.clean_between(post_vas)
        else:
            self.c56f(version, post_vas)
            if version in GOLDEN_PROMOTION:
                evidence["promotion_parameters_sha256"] = self.promotion()
            terminal = TERMINALS[181 if version in CHILD_VERSIONS else version]
            self.take("complete ", re.escape(terminal.removeprefix("complete ")))
        forbidden = ("phase=golden_zero ", "phase=golden_vas ", "phase=golden_channel") if version == 179 else ()
        if version not in GOLDEN_PROMOTION:
            forbidden += ("phase=promotion_request", "phase=golden_promoted ", "phase=c797_initialized ")
        require(not any(i > self.cursor or record.startswith(forbidden) for i, record in self.records),
                "inconsistent_receipt", "unexpected stage or records after terminal marker")
        if version in CHILD_VERSIONS:
            evidence["child"] = self.child(version)
        else:
            require(not self.child_records and not self.bind_records and not self.schedule_records
                    and not self.promotion_records and not self.c7c0_records and not self.userd_records,
                    "inconsistent_receipt", "child records before the child diagnostic stage")
        return dict(evidence, terminal_line=self.cursor, scheduling="unverified", installed_pdb="unverified")


def check(version, image, log, prior_logs):
    result = {"version": version, "source_commit": SOURCES[version], "image": str(image),
              "serial": str(log), "status": "stop"}
    try:
        raw = log.read_bytes()
        result["serial_sha256"] = sha = hashlib.sha256(raw).hexdigest()
        with image.open("rb") as stream:
            result["image_sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
        require(result["image_sha256"] == IMAGES[version], "wrong_image",
                f"expected signed bundle SHA-256 {IMAGES[version]}")
        require(sha not in prior_logs, "wrong_gpu_epoch", "same serial log supplied for two stages")
        evidence = Receipt(raw.decode("utf-8", errors="replace")).verify(version)
        prior_logs.add(sha)
        result.update(evidence, status="pass")
    except Stop as exc:
        result.update(reason=exc.reason, detail=exc.detail)
        if exc.evidence is not None:
            result[exc.evidence_key] = exc.evidence
    except (OSError, ValueError, struct.error) as exc:
        result.update(reason="input_error", detail=str(exc))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for version in IMAGES:
        parser.add_argument(f"--v{version}", nargs=2, type=Path, metavar=("IMAGE", "SERIAL"))
    args = parser.parse_args()
    if args.v180 is not None and args.v182 is not None:
        parser.error("--v180 and --v182 are the same C56F image; supply one physical run")
    results, prior_logs, passed_versions = [], set(), set()
    for version in IMAGES:
        pair = getattr(args, f"v{version}")
        if pair is None:
            continue
        chain = (GRAPHICS_CONTROL_V197_CHAIN if version == 197 else
                 GRAPHICS_CONTROL_CHAIN if version in (190, 192) else COMPUTE_CHAIN)
        canonical_version = 182 if version == 180 else version
        if not passed_versions.issuperset(chain[:chain.index(canonical_version)]):
            results.append({"version": version, "image": str(pair[0]), "serial": str(pair[1]),
                            "status": "stop", "reason": "prerequisite_missing_or_stopped"})
            continue
        result = check(version, *pair, prior_logs)
        results.append(result)
        if result["status"] == "pass":
            passed_versions.add(canonical_version)
    passed = bool(results) and all(item["status"] == "pass" for item in results)
    golden_chain = passed_versions.issuperset(COMPUTE_CHAIN[:3])
    child_chain = passed_versions.issuperset(COMPUTE_CHAIN[:5])
    schedule_chain = passed_versions.issuperset(COMPUTE_CHAIN[:6])
    promotion_chain = passed_versions.issuperset(COMPUTE_CHAIN[:7])
    c7c0_chain = passed_versions.issuperset(COMPUTE_CHAIN[:8])
    userd_chain = passed_versions.issuperset(COMPUTE_CHAIN[:9])
    token_chain = passed_versions.issuperset(TOKEN_CHAIN)
    control_chain = passed_versions.issuperset(COMPUTE_CHAIN)
    graphics_chain = passed_versions.issuperset(GRAPHICS_CHAIN)
    graphics_control_chain = (passed_versions.issuperset(GRAPHICS_CONTROL_CHAIN) or
                              passed_versions.issuperset(GRAPHICS_CONTROL_V197_CHAIN))
    extended = args.v183 is not None or args.v184 is not None
    compute_complete = (
        control_chain if args.v191 is not None else token_chain if args.v189 is not None else
        userd_chain if args.v188 is not None else
        c7c0_chain if args.v187 is not None else promotion_chain if args.v186 is not None else
        schedule_chain if args.v185 is not None else child_chain if extended else golden_chain
    )
    report = {"status": "pass" if passed else "stop",
              "complete_chain": compute_complete and (args.v190 is None or graphics_chain)
              and ((args.v192 is None and args.v197 is None) or graphics_control_chain),
              "complete_golden_chain": golden_chain, "complete_child_chain": child_chain,
              "complete_schedule_chain": schedule_chain, "complete_promotion_chain": promotion_chain,
              "complete_c7c0_chain": c7c0_chain, "complete_userd_chain": userd_chain,
              "complete_token_chain": token_chain, "complete_compute_control_chain": control_chain,
              "complete_graphics_c797_chain": graphics_chain,
              "complete_graphics_control_chain": graphics_control_chain,
              "stages": results}
    if not results:
        report["reason"] = "no_receipts"
    print(json.dumps(report, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
