#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Check one or more consecutive x17 v179, v182, v181 serial receipts."""

import argparse
import hashlib
import json
import re
import struct
from pathlib import Path

IMAGES = {
    179: "0379e327d103a127fb0ffffdbd99fa1933760117b13b14e3f31c69789d6d8966",
    182: "ef7b1a4a3bb1be3853be83159fcf54feef9bd95bca2dc214d4a3091723bf20ef",
    181: "b37ea2217c255a4a1b14a46c3276276ab64a443356dbdbdb1f1fcaab8946cf5d",
}
CLIENT, DEVICE, SUBDEVICE = 0xC1D00002, 0xDE1D0000, 0x5D1D0000
VAS, CHANNEL, OBJECT = 0x90F10000, 0xF1F00000, 0xF1F00001
COMMAND, PROMOTE = 0x90F10106, 0x2080012B
FRESH = "[nvidia.gr.fresh_vas] "
PREFLIGHT = "[nvidia.gr.preflight] "
VT_D = PREFLIGHT + "phase=vtd "
HEX = r"0x([0-9a-f]+)"
ROW = r"\[([0-9a-f]{2}(?:, [0-9a-f]{2})*)\]"

TERMINALS = {
    179: "complete capture=verified backing=retained submission=none",
    182: "complete channel=0xf1f00000 c56f=allocated pdb=unverified context=unpromoted c797=unallocated backing=retained submission=none",
    181: "complete context=promoted c797=initialized backing=retained submission=none",
}
CHANNEL_SCHEDULE = {182: "schedule_rpc=none", 181: "scheduled=0"}
PROMOTION_ENTRIES = ((0, 1), (4, 0), (2, 1), (3, 0), (5, 0), (6, 0), (9, 1), (10, 1), (11, 1))


class Stop(Exception):
    def __init__(self, reason, detail):
        self.reason, self.detail = reason, detail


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


class Receipt:
    def __init__(self, text):
        lines = text.splitlines()
        self.records = [(i, line[len(FRESH):]) for i, line in enumerate(lines, 1)
                        if line.startswith(FRESH)]
        self.classes = [(i, line) for i, line in enumerate(lines, 1)
                        if line.startswith(PREFLIGHT + "phase=class_list ")]
        self.gsp_ready = [(i, line) for i, line in enumerate(lines, 1)
                          if line.startswith("[nvidia.gsp.ready] ")]
        self.vtd = [(i, line[len(VT_D):]) for i, line in enumerate(lines, 1)
                    if line.startswith(VT_D)]
        self.cursor = 0
        self.check_stops(lines)

    def check_stops(self, lines):
        for i, line in enumerate(lines, 1):
            where = f"line {i}"
            if line.startswith(("[nvidia.gr.", "[nvidia.rm.failed]")) and (
                re.search(r"\bstatus:\s*31\b|\bstatus=Some\(31\)", line)
            ):
                raise Stop("rm_status_31", where)
            if line.startswith("[iommu.fault.overflow] ") or (
                line.startswith(("[iommu.fault] ", "[iommu.fault.window] ",
                                 "[iommu.fault.unit_mismatch] "))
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
            if line.startswith("[nvidia.iommu] ") and re.search(
                r"\b(?:drained_faults|page_zero_reads|other_faults)=[1-9]\d*\b|"
                r"\bunit_overflows=Some\([1-9]\d*\)", line
            ):
                raise Stop("vtd_fault", where)
            if line.startswith(("[nvidia.gsp.failed] ", "[nvidia.rm.failed] ",
                                "[nvidia.rm.events] first_fault=", "[nvidia.rm.events] stopped")):
                raise Stop("gsp_failure", where)
            if line.startswith(FRESH + "stopped "):
                if "x17_gpu_epoch_one_required" in line:
                    raise Stop("wrong_gpu_epoch", where)
                if re.search(r"\bVT-d\b|phase=\S*vtd\b", line):
                    raise Stop("vtd_failure", where)
                if re.search(r"GSP fault|event drain|saturated events|Timeout", line):
                    raise Stop("gsp_failure", where)
                raise Stop("driver_stopped", where)
            if line.startswith(("[nvidia.kernel_fresh_epoch] ", "[nvidia.swap.image] ",
                                "[service.hotswap.gpu] ", "[service.restart.gpu_containment] ",
                                "[nvidia.kernel_flr.begin] ")):
                raise Stop("wrong_gpu_epoch", where)
            if line.startswith(FRESH) and re.search(
                r"\b(?:scheduled=(?!0(?:\s|$))\S+|schedule_rpc=(?!none(?:\s|$))\S+|"
                r"pdb=(?!unverified(?:\s|$))\S+|pdb_verified=1)\b", line
            ):
                raise Stop("unsupported_scheduling_or_pdb_claim", where)

        domains = {int(record.split()[0].split("=")[1]) for _, record in self.vtd}
        require(len(domains) <= 1, "wrong_gpu_epoch", "VT-d domain changed within capture")
        boots = sum(line.startswith("X86Hal: Initializing foundation (BSP)") for line in lines)
        require(boots <= 1 and len(self.gsp_ready) <= 1,
                "wrong_gpu_epoch", "multiple kernel boots or GSP ready records in capture")

    def take(self, prefix, pattern):
        records = [(i, record) for i, record in self.records if record.startswith(prefix)]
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

    def vas(self, zero_line):
        epoch = self.take("phase=custody ",
                          r"epoch=(\d+) pci=([0-9a-f]{4}:[0-9a-f]{4}) bdf=([0-9a-f:.]+) "
                          r"host=0x[0-9a-f]+\+0x[0-9a-f]+ selector_base=0x[0-9a-f]+ table_slot=\d+")
        require(epoch.groups() == ("1", "10de:24dd", "01:00.0"), "wrong_gpu_epoch",
                "expected x17 GA104 and first GPU epoch")
        require(len(self.classes) == 1, "incomplete_log", "expected one C56F/C797 class preflight record")
        line, classes = self.classes[0]
        require(self.gsp_ready, "incomplete_log", "missing native GA104 GSP ready record")
        ready_line, ready = self.gsp_ready[0]
        require(ready_line < line and ready.startswith("[nvidia.gsp.ready] chipset=0x174 "),
                "wrong_gpu_epoch", "unexpected GSP identity or ready order")
        require(re.fullmatch(re.escape(PREFLIGHT) + r"phase=class_list c56f=1 c797=1 count=[1-9]\d*", classes),
                "inconsistent_receipt", "C56F/C797 class preflight did not qualify")
        if zero_line is None:
            self.clean_between(line)
        else:
            require(sum(line < sample < zero_line for sample, _ in self.vtd) >= 2,
                    "incomplete_log", "expected preflight and pre-zero VT-d samples before golden_zero")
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
            and 0 < tables < (1 << 37) - size and tables % 4096 == 0,
            "inconsistent_receipt", "unexpected VAS table plan",
        )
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
        before = self.root("phase=before_control_root ", root)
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
        require(self.root("phase=after_control_root ", root) == before, "inconsistent_receipt",
                "logged root bytes changed outside the PD1 slot")
        return {"gpu_epoch": 1, "pd1_word": f"0x{raw[1]}",
                "control_request_sha256": hashlib.sha256(request).hexdigest(),
                "control_reply_sha256": hashlib.sha256(reply).hexdigest()}

    def root(self, phase, root):
        match = self.take(phase, f"root={root:#x} root_bytes=" + ROW)
        data = bytes.fromhex(match[1].replace(", ", " "))
        require(len(data) == 32, "incomplete_log", "expected a 32-byte root record")
        return data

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
                    and request != echoed and max(request, echoed) < 1 << 32,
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
        for (phys, va, size, attr, ident, init, nonmapped), expected in zip(entries, PROMOTION_ENTRIES):
            require((ident, init) == expected
                    and nonmapped == (ident == 10) and (va == 0 if nonmapped else va > 0 and va % 4096 == 0)
                    and (phys > 0 and size > 0 and attr == 4 if init else phys == size == attr == 0),
                    "inconsistent_receipt", "invalid promotion parameter entry")
        sent = self.cursor
        self.take("phase=golden_promoted ", f"client={CLIENT:#x} channel={CHANNEL:#x} entries=9 submission=none")
        self.clean_between(sent)
        promoted = self.cursor
        reply = self.take("phase=c797_initialized ", rf"client={CLIENT:#x} free=(.+) submission=none")
        require(reply[1] == f"Object {{ client: {CLIENT}, object: {OBJECT} }}",
                "inconsistent_receipt", "C797 initialization requires the identified RM_FREE object")
        self.clean_between(promoted)
        return hashlib.sha256(packet).hexdigest()

    def verify(self, version):
        zero_line = None
        if version != 179:
            self.take("phase=golden_zero ", r"verified=1 pre_vas=1")
            zero_line = self.cursor
        evidence = self.vas(zero_line)
        post_vas = self.cursor
        if version == 179:
            self.take("complete ", re.escape(TERMINALS[179].removeprefix("complete ")))
            self.clean_between(post_vas)
        else:
            self.c56f(version, post_vas)
            if version == 181:
                evidence["promotion_parameters_sha256"] = self.promotion()
            self.take("complete ", re.escape(TERMINALS[version].removeprefix("complete ")))
        forbidden = ("phase=golden_vas ", "phase=golden_channel") if version == 179 else ()
        if version != 181:
            forbidden += ("phase=promotion_request", "phase=golden_promoted ", "phase=c797_initialized ")
        require(not any(i > self.cursor or record.startswith(forbidden) for i, record in self.records),
                "inconsistent_receipt", "unexpected stage or records after terminal marker")
        return dict(evidence, terminal_line=self.cursor, scheduling="unverified", installed_pdb="unverified")


def check(version, image, log, prior_logs):
    result = {"version": version, "image": str(image), "serial": str(log), "status": "stop"}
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
    except (OSError, ValueError, struct.error) as exc:
        result.update(reason="input_error", detail=str(exc))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for version in IMAGES:
        parser.add_argument(f"--v{version}", nargs=2, type=Path, metavar=("IMAGE", "SERIAL"))
    args = parser.parse_args()
    results, prior_logs = [], set()
    missing = False
    for version in IMAGES:
        pair = getattr(args, f"v{version}")
        if pair is None:
            missing = True
            continue
        if missing or any(item["status"] == "stop" for item in results):
            results.append({"version": version, "image": str(pair[0]), "serial": str(pair[1]),
                            "status": "stop", "reason": "prerequisite_missing_or_stopped"})
            continue
        results.append(check(version, *pair, prior_logs))
    passed = bool(results) and all(item["status"] == "pass" for item in results)
    report = {"status": "pass" if passed else "stop", "complete_chain": passed and len(results) == len(IMAGES),
              "stages": results}
    if not results:
        report["reason"] = "no_receipts"
    print(json.dumps(report, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
