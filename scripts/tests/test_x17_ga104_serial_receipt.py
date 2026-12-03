# SPDX-License-Identifier: GPL-3.0-only
import re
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


BOOT_SAMPLE = ("[nvidia.gsp.vtd_sample] phase=prelude point=enter boot_us=0 phase_us=0 "
               "did=7 drained=0 zero=0 other=0 overflows=Some(0)")
DRIVER_EPOCH = "[nvidia.driver.epoch] pd=53 epoch=Ok(1)"
DATA = Path(__file__).resolve().parents[2] / "docs/handoff/data"
ARCHIVED_ROUTE = next(line for line in (DATA / "x17_v159_gr_promotion.txt").read_text().splitlines()
                      if line.startswith("[nvidia.gr.preflight] phase=route "))


def rows(prefix, data):
    return [f"{prefix}offset={i:#04x} data=[{', '.join(f'{b:02x}' for b in data[i:i+16])}]"
            for i in range(0, len(data), 16)]


def serial(version, status=0, pd1_word=0, main_size=0x41000):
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
    root_bytes = "[" + ", ".join(f"{byte:02x}" for byte in struct.pack("<4Q", (pd2 >> 4) | 2, 0, 0, 0)) + "]"
    custody = ("phase=custody epoch=1 pci=10de:24dd bdf=01:00.0 "
               "host=0x2080000+0x1f0860000 selector_base=0x0 table_slot=0")
    lines = [
        "GSP",
        "CLASS",
        vtd,
        custody,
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
        before_custody = lines.index(custody)
        lines[before_custody:before_custody] = [vtd, "phase=golden_zero verified=1 pre_vas=1"]
        schedule = "scheduled=0" if version == 181 else "schedule_rpc=none"
        lines += [
            "phase=golden_vas admitted=1 client=0xc1d00002 vas=0x90f10000 retained=1",
            "phase=golden_channel_reply bytes=392 expected=392 status=Some(0) params=Some(360) changes=2 captured=2",
            "phase=golden_channel_reply_diff offset=0x84 request=0x0 reply=0x1",
            "phase=golden_channel_reply_diff offset=0xf0 request=0x0 reply=0xc9f00000",
            vtd,
            f"phase=golden_channel client=0xc1d00002 handle=0xf1f00000 allocated=1 {schedule} submission=none",
        ]
    if version in receipt.GOLDEN_PROMOTION:
        packet = bytearray(560)
        struct.pack_into("<5I", packet, 0, 1, 0, 0, client, 0xf1f00000)
        struct.pack_into("<I", packet, 40, 9)
        mappings, contexts = [], []
        va, phys = 0x2000000, 0x2400000
        for i, ident in enumerate((0, 4, 2, 3, 5, 6, 9, 10, 11)):
            nonmapped = ident == 10
            init = ident in (0, 2, 9, 10, 11)
            source = (0x00, 0x0D, 0x10, 0x11, 0x13, 0x14, 0x17, 0x18, 0x18)[i]
            size = main_size if ident == 0 else 4096
            page_shift = 21 if size >= 1 << 21 else 16 if size >= 1 << 16 else 12
            page = 1 << page_shift
            allocation = (size + page - 1) & -page
            contexts.append(
                f"[nvidia.gr.ctx] source={source} id={ident} bytes={size} page={page_shift} align={page_shift} "
                f"global={int(ident not in (0, 2))} init={int(init)} ro={int(ident in (10, 11))}"
            )
            if not nonmapped:
                access = "ReadOnly" if ident == 11 else "ReadWrite"
                mappings.append(
                    f"phase=mapping id={ident} va={va:#x} phys={phys:#x} bytes={allocation:#x} privileged=1 access={access}"
                )
            struct.pack_into("<QQQIHBB", packet, 48 + i * 32,
                             phys if init else 0, 0 if nonmapped else va,
                             size if init else 0, 4 if init else 0, ident, init, nonmapped)
            if not nonmapped:
                va += allocation
            phys += allocation
        zero = lines.index("phase=golden_zero verified=1 pre_vas=1")
        lines[zero - 1:zero - 1] = contexts
        after_custody = lines.index(custody) + 1
        lines[after_custody:after_custody] = mappings
        lines += [
            "phase=promotion_request bytes=560 rows=35 control=0x2080012b",
            *rows("phase=promotion_request_row ", packet),
            vtd,
            "phase=golden_promoted client=0xc1d00002 channel=0xf1f00000 entries=9 submission=none",
            vtd,
            "phase=c797_initialized client=0xc1d00002 free=Object { client: 3251634178, object: 4059037697 } submission=none",
        ]
    lines.append(receipt.TERMINALS[181 if version in receipt.CHILD_VERSIONS else version])
    if version in receipt.CHILD_VERSIONS:
        lines.insert(3, ARCHIVED_ROUTE)
        lines += child_lines(version)
    return f"{DRIVER_EPOCH}\n{BOOT_SAMPLE}\n" + "".join(
        (receipt.VT_D + "domain=7 drained=0 zero=0 overflow=Some(0)" if line == vtd else
         receipt.PREFLIGHT + "phase=class_list c56f=1 c797=1 count=58" if line == "CLASS" else
         "[nvidia.gsp.ready] chipset=0x174 vram_mib=8192 wpr2_lo=0x1 wpr2_hi=0x2 events=0 ms=1" if line == "GSP" else
         line if line.startswith("[") else receipt.FRESH + line) + "\n" for line in lines
    )


def child_lines(version):
    allocated = "client=0xc1d00003 vas=0x90f10000 channel=0xf1f00020 runlist=0 chid=32"
    lines = [receipt.CHILD + line for line in (
        "phase=private_zero verified=1 main_patch=2",
        "phase=rm_tree client=0xc1d00003 correlated=1",
        "phase=vas_verified client=0xc1d00003 vas=0x90f10000 root=0x2683000 pages=132 reserved_word=0x0000000000000000",
        "phase=c56f_attempt client=0xc1d00003 parent=0xde1d0000 vas=0x90f10000 "
        "channel=0xf1f00020 runlist=0 chid=32 method_bytes=5120",
        "phase=c56f_reply bytes=392 status=Some(0) params=Some(360) changes=2",
        "phase=c56f_reply_word at=0x84 request=0x0 reply=0x1",
        "phase=c56f_reply_word at=0xf0 request=0x0 reply=0xc9f00000",
    )]
    if version == 183:
        lines.append(receipt.CHILD + f"complete {allocated} chram=0x00000002 "
                     "c56f=allocated pdb=unverified c7c0=unallocated quiet_ms=250 backing=retained submission=none")
    else:
        lines.extend(receipt.BIND + line for line in (
            f"phase=c56f_qualified {allocated} chram=0x00000002 quiet_ms=250",
            "phase=bind_reply client=0xc1d00003 channel=0xf1f00020 engine=1 "
            "command=0xa06f0104 status=0 params=4 correlated=1",
        ))
        if version == 184:
            lines.append(receipt.BIND + "complete client=0xc1d00003 channel=0xf1f00020 engine=1 chram=0x00000002 "
                         "c56f=bound schedule_rpc=none child_promotion=none c7c0=unallocated quiet_ms=250 "
                         "backing=retained submission=none")
        else:
            lines.extend(receipt.SCHEDULE + line for line in (
                "phase=schedule_attempt client=0xc1d00003 channel=0xf1f00020 engine=1 runlist=0 chid=32 chram_before=0x00000002",
                "phase=schedule_reply client=0xc1d00003 channel=0xf1f00020 engine=1 "
                "command=0xa06f0103 status=0 params=2 echo=0100 correlated=1",
            ))
            if version == 185:
                lines.append(receipt.SCHEDULE + "complete client=0xc1d00003 channel=0xf1f00020 engine=1 runlist=0 "
                             "chid=32 chram_after=0x00000002 schedule_rpc=acknowledged child_promotion=none "
                             "c7c0=unallocated quiet_ms=250 backing=retained submission=none")
            else:
                lines.extend(receipt.CHILD_PROMOTE + line for line in (
                    "phase=promotion_attempt client=0xc1d00003 subdevice=0x5d1d0000 vas=0x90f10000 "
                    "channel=0xf1f00020 chram_before=0x00000002",
                    "phase=promotion_reply client=0xc1d00003 subdevice=0x5d1d0000 channel=0xf1f00020 "
                    "command=0x2080012b status=0 params=560 entries=8 echo=exact correlated=1",
                ))
                if version == 186:
                    lines.append(receipt.CHILD_PROMOTE + "complete client=0xc1d00003 vas=0x90f10000 "
                                 "channel=0xf1f00020 entries=8 runlist=0 chid=32 chram_after=0x00000002 "
                                 "child_promotion=acknowledged c7c0=unallocated quiet_ms=250 "
                                 "backing=retained submission=none")
                elif version in (190, 192, 197):
                    lines.extend(receipt.C797 + line for line in (
                        "phase=c797_attempt client=0xc1d00003 vas=0x90f10000 channel=0xf1f00020 "
                        "object=0xbeff003d chram_before=0x00000002",
                        "phase=c797_reply client=0xc1d00003 channel=0xf1f00020 object=0xbeff003d "
                        "class=0xc797 status=0 params=0 body=32 echo=exact correlated=1",
                    ))
                    if version == 190:
                        lines.append(receipt.C797 + "complete client=0xc1d00003 vas=0x90f10000 "
                                     "channel=0xf1f00020 object=0xbeff003d runlist=0 chid=32 "
                                     "chram_after=0x00000003 c797=allocated quiet_ms=250 backing=retained submission=none")
                    else:
                        owner = "client=0xc1d00003 vas=0x90f10000 channel=0xf1f00020 object=0xbeff003d runlist=0 chid=32"
                        lines.extend(row.replace(receipt.TOKEN, receipt.GRAPHICS_CONTROL, 1)
                                     for row in token_lines(owner)[:-1])
                        lines.extend(receipt.GRAPHICS_CONTROL + record for record in (
                            "phase=control_attempt channel=0xf1f00020 runlist=0 chid=32 token=0x00000020",
                            "phase=control_published slot=0 entry=0x0000280000605000 push_bytes=40 put=1 shader_dispatches=0",
                            "phase=control_fenced get=1 put=1 fence=0xc7970001 guard=0x513ba710 "
                            f"chram={'0x000000c6' if version == 197 else '0x00000002'} quiet_ms=250",
                            "complete c797=allocated shader_dispatches=0 backing=retained submission=control_fenced",
                        ))
                else:
                    lines.extend(receipt.C7C0 + line for line in (
                        "phase=c7c0_attempt client=0xc1d00003 vas=0x90f10000 channel=0xf1f00020 "
                        "object=0xbeff00c0 chram_before=0x00000002",
                        "phase=c7c0_reply client=0xc1d00003 channel=0xf1f00020 object=0xbeff00c0 "
                        "class=0xc7c0 status=0 params=0 body=32 echo=exact correlated=1",
                    ))
                    owner = "client=0xc1d00003 vas=0x90f10000 channel=0xf1f00020 object=0xbeff00c0 runlist=0 chid=32"
                    if version == 187:
                        lines.append(receipt.C7C0 + f"complete {owner} chram_after=0x00000002 "
                                     "c7c0=allocated quiet_ms=250 backing=retained submission=none")
                    elif version == 188:
                        lines.append(receipt.USERD + f"complete {owner} chram=0x00000002 "
                                     "gp_get=511 gp_put=0 token_rpc=none backing=retained submission=none")
                    else:
                        token = token_lines(owner)
                        lines.extend(token[:-1] if version == 191 else token)
                        if version == 191:
                            lines.extend(receipt.CONTROL + record for record in (
                                "phase=control_attempt channel=0xf1f00020 runlist=0 chid=32 token=0x00000020",
                                "phase=control_published slot=0 entry=0x0000200000605000 push_bytes=32 put=1 shader_dispatches=0",
                                "phase=control_fenced get=1 put=1 fence=0xc7c00001 guard=0x513ba710 chram=0x00000002 quiet_ms=250",
                                "complete c7c0=allocated shader_dispatches=0 backing=retained submission=control_fenced",
                            ))
    return lines


def token_body(side, raw):
    if raw is None:
        return [f"phase=token_body side={side} bytes=None rows=0 complete=0"]
    rows = [raw[i:i + 8] for i in range(0, len(raw), 8)]
    return [f"phase=token_body side={side} bytes={len(raw)} rows={len(rows)} complete=1",
            *(f"phase=token_body_row side={side} at={i * 8} data=[{', '.join(row.hex(' ').split())}]"
              for i, row in enumerate(rows)),
            f"phase=token_body_sha side={side} sha256={hashlib.sha256(raw).hexdigest()}"]


def token_lines(owner, token=0x20):
    request = bytes.fromhex("03 00 d0 c1 20 00 f0 f1 08 01 6f c3 00 00 00 00 04 00 00 00 00 00 00 00 00 00 00 00")
    terminal = "quiet_ms=250 backing=retained submission=none"
    no_reply = token is None
    reply = None if no_reply else request[:24] + struct.pack("<I", token)
    result = "Err(QueueFull)" if no_reply else f"Ok({token:x})"
    if no_reply:
        end = ["stopped phase=token_rpc reason=QueueFull backing=retained submission=none"]
    else:
        pair = f"rm_token={token:#010x} pf_candidate=0x00000020"
        end = ([f"complete {pair} {terminal}"] if token in (0, 0x20) else
               [f"phase=token_conflict {pair}", f"phase=token_conflict_park {terminal}"])
    return [receipt.TOKEN + marker for marker in (
        f"phase=owner {owner}", "phase=before chram=0x00000002 gp_get=0 gp_put=0",
        "phase=token_request function=76 command=0xc36f0108 pf_candidate=0x00000020 layer=rm_body",
        *token_body("request", request), "phase=token_reply layer=rm_body", *token_body("reply", reply),
        f"phase=token_result result={result}", "phase=after chram=0x00000002 gp_get=0 gp_put=0", *end,
    )]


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
        zero = "[" + ", ".join(["00"] * 32) + "]"
        original = after.split("root_bytes=")[1].strip()
        self.stop("inconsistent_receipt", log.replace(original, zero), 181)
        # Both before and after dumps can match each other and still disagree with the plan.
        self.stop("inconsistent_receipt", log.replace(original, original.replace("[02,", "[01,", 1)), 181)

    def test_driver_epoch_receipt_and_boot_vtd(self):
        log = serial(179)
        self.stop("wrong_gpu_epoch", log.replace("epoch=Ok(1)", "epoch=Ok(2)"))
        self.stop("wrong_gpu_epoch", log.replace(DRIVER_EPOCH, DRIVER_EPOCH + "\n" + DRIVER_EPOCH))
        self.stop("incomplete_log", log.replace(DRIVER_EPOCH + "\n", ""))
        self.stop("wrong_gpu_epoch", log.replace(DRIVER_EPOCH + "\n", "") + DRIVER_EPOCH)
        self.stop("incomplete_log", log.replace(BOOT_SAMPLE + "\n", ""))
        self.stop("vtd_unavailable", log.replace(BOOT_SAMPLE, BOOT_SAMPLE.split("did=")[0] + "status=1"))
        self.stop("wrong_gpu_epoch", log.replace("point=enter boot_us=0 phase_us=0 did=7",
                                                   "point=enter boot_us=0 phase_us=0 did=8"))
        for field in ("drained", "zero", "other", "overflows"):
            bad = BOOT_SAMPLE.replace(f"{field}=0", f"{field}=1") if field != "overflows" else (
                BOOT_SAMPLE.replace("Some(0)", "Some(1)")
            )
            with self.subTest(field=field):
                self.stop("vtd_fault", log.replace(BOOT_SAMPLE, bad))
        self.assertEqual(receipt.Receipt(log.replace("point=enter", "point=leave")).verify(179)["gpu_epoch"], 1)

    def test_host_aperture_and_vas_only_marker(self):
        log = serial(179)
        self.stop("inconsistent_receipt", log.replace("host=0x2080000+0x1f0860000", "host=0x0+0x0"))
        self.stop("inconsistent_receipt", log.replace("host=0x2080000+0x1f0860000", "host=0x2300000+0x83000"))
        marker = receipt.FRESH + "phase=golden_zero verified=1 pre_vas=1\n"
        self.stop("inconsistent_receipt", log.replace(receipt.FRESH + "phase=custody", marker + receipt.FRESH + "phase=custody"))

    def test_promotion_backing_and_mapped_address_correlation(self):
        log = serial(181)
        prefix = receipt.FRESH + "phase=promotion_request_row "
        emitted = [line for line in log.splitlines() if line.startswith(prefix)]
        packet = bytearray(receipt.atomic_rows([(i, line.removeprefix(prefix)) for i, line in enumerate(emitted)],
                                               "fixture", 35))
        for offset, bad in ((48, 1), (56, 1 << 40), (56 + 32, 0x02000000), (48, 0x2500000),
                            (64, 0x42000), (48 + 7 * 32, 0x2400000)):
            mutated = bytearray(packet)
            struct.pack_into("<Q", mutated, offset, bad)
            changed = log.replace("\n".join(emitted), "\n".join(rows(prefix, mutated)))
            with self.subTest(offset=offset, bad=bad):
                self.stop("inconsistent_receipt", changed, 181)

    def test_nonmapped_id10_does_not_advance_golden_va(self):
        log = serial(181)
        self.assertIn("phase=mapping id=9 va=0x2055000", log)
        self.assertIn("phase=mapping id=11 va=0x2056000", log)
        self.assertIn("promotion_parameters_sha256", receipt.Receipt(log).verify(181))

        prefix = receipt.FRESH + "phase=promotion_request_row "
        emitted = [line for line in log.splitlines() if line.startswith(prefix)]
        packet = bytearray(receipt.atomic_rows([(i, line.removeprefix(prefix)) for i, line in enumerate(emitted)],
                                               "fixture", 35))
        struct.pack_into("<Q", packet, 48 + 8 * 32 + 8, 0x2057000)
        shifted = log.replace("\n".join(emitted), "\n".join(rows(prefix, packet)))
        shifted = shifted.replace("phase=mapping id=11 va=0x2056000", "phase=mapping id=11 va=0x2057000")
        self.stop("inconsistent_receipt", shifted, 181)

    def test_promotion_main_size_and_physical_exclusions(self):
        log = serial(181)
        for bad in ("0x2400000", "0x2300000"):
            with self.subTest(aliased_range=bad):
                # ID 4 is uninitialized and has phys=0 in the raw packet.
                # Its actual VRAM ownership is visible in the mapping log.
                changed = log.replace("id=4 va=0x2050000 phys=0x2450000",
                                      f"id=4 va=0x2050000 phys={bad}")
                self.stop("inconsistent_receipt", changed, 181)
        for invalid_main in (0x1000, 0x41001, 0x2001000):
            with self.subTest(invalid_main=invalid_main):
                self.stop("inconsistent_receipt", serial(181, main_size=invalid_main), 181)
        self.stop("incomplete_log", "".join(line for line in log.splitlines(keepends=True)
                                          if not line.startswith("[nvidia.gr.ctx] source=0 id=0 ")), 181)

    def test_archived_dma_fault_crash_and_quarantine(self):
        log = serial(179)
        prior = (DATA / "x17_v105_vtd_fault/nvidia.txt").read_text().splitlines()
        clean = next(line for line in prior if line.startswith(receipt.DMA_ONSET) and "drained=0 zero=0" in line)
        self.assertEqual(receipt.Receipt(log + clean.split(" queues=")[0]).verify(179)["gpu_epoch"], 1)
        dma = next(line for line in prior if line.startswith(receipt.DMA_ONSET) and "drained=1 zero=1" in line)
        self.stop("vtd_fault", log + dma.split(" queues=")[0] + "\n")
        for event in (4100, 4101):
            self.stop("gsp_failure", log + dma.replace("event=None", f"event=Some({event})").split(" did=")[0] + "\n")
        records = (DATA / "x17_v106_epoch2/crash.txt").read_text().splitlines()
        for record in records[1:3]:
            self.stop("driver_stopped", log + record + "\n")
        prior = (DATA / "x17_v149_crash_power_cut.txt").read_text().splitlines()
        quarantine = next(line for line in prior if line.startswith("[service.restart.quarantined] "))
        self.stop("driver_stopped", log + quarantine + "\n")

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

    def test_child_allocation_and_bind_exact_markers(self):
        for version in (183, 184):
            with self.subTest(version=version):
                result = receipt.Receipt(serial(version)).verify(version)["child"]
                self.assertEqual(result["allocation_quiet_ms"], 250)
                self.assertEqual(result["bind_quiet_ms"], 250 if version == 184 else None)
                self.assertEqual(result["client"], "0xc1d00003")
                self.assertEqual(result["channel"], "0xf1f00020")
                self.assertEqual(result["runlist"], 0)
                for property_ in ("installed_pdb", "execution", "scheduling"):
                    self.assertEqual(result[property_], "unverified")
        self.stop("inconsistent_receipt", serial(181) + "\n".join(child_lines(183)), 181)
        self.stop("incomplete_log", serial(183), 184)

    def test_child_diagnostics_reject_scope_and_quiet_mismatches(self):
        v184 = serial(184)
        for before, after in (
            ("parent=0xde1d0000", "parent=0x5d1d0000"),
            ("runlist=0 chid=32", "runlist=1 chid=32"),
            ("runlist=0 chid=32", "runlist=0 chid=31"),
            ("channel=0xf1f00020 engine=1", "channel=0xf1f00020 engine=2"),
            ("command=0xa06f0104 status=0 params=4", "command=0xa06f0104 status=0 params=8"),
            ("quiet_ms=250", "quiet_ms=249"),
        ):
            with self.subTest(after=after):
                self.stop("incomplete_log", v184.replace(before, after, 1), 184)
        for before, after in (
            ("root=0x2683000 pages=132", "root=0x2383000 pages=132"),
            ("at=0xf0 request=", "at=0xf4 request="),
            ("method_bytes=5120", "method_bytes=65537"),
            ("chram=0x00000002", "chram=0xffffffff"),
        ):
            with self.subTest(after=after):
                self.stop("inconsistent_receipt", v184.replace(before, after, 1), 184)
        reply = next(line for line in v184.splitlines() if "phase=bind_reply " in line)
        qualified = next(line for line in v184.splitlines() if "phase=c56f_qualified " in line)
        self.stop("inconsistent_receipt", v184.replace(f"{qualified}\n{reply}", f"{reply}\n{qualified}"), 184)
        self.stop("incomplete_log", v184[:v184.rindex(receipt.BIND + "complete ")], 184)

    def test_child_stops_on_faults_and_claims(self):
        v183, v184 = serial(183), serial(184)
        self.stop("rm_status_31", v183.replace("status=Some(0) params=Some(360) changes=2",
                                              "status=Some(31) params=Some(360) changes=2"), 183)
        self.stop("rm_status_31", v184.replace("command=0xa06f0104 status=0", "command=0xa06f0104 status=31"), 184)
        self.stop("wrong_gpu_epoch", v184.replace("epoch=Ok(1)", "epoch=Ok(2)"), 184)
        self.stop("vtd_fault", v184 + receipt.CHILD + "vtd_changed did=7->7 drained=0->1 zero=0->1 pfo=Some(0)->Some(0)\n", 184)
        self.stop("gsp_failure", v184 + receipt.BIND + 'stopped phase=post_bind_quiet reason=Gsp("RM fault or event backlog during GPU diagnostic") backing=retained submission=none\n', 184)
        self.stop("unsupported_scheduling_or_pdb_claim", v184.replace("schedule_rpc=none child_promotion", "schedule_rpc=sent child_promotion"), 184)
        faults = (DATA / "x17_v105_vtd_fault/iommu.txt").read_text().splitlines()
        fault = next(line for line in faults if line.startswith("[iommu.fault.window] device=01:00.0 "))
        self.stop("vtd_fault", v183 + fault + "\n", 183)

    def test_schedule_acknowledgment_requires_exact_owner_wire_and_quiet(self):
        log = serial(185)
        result = receipt.Receipt(log).verify(185)["child"]
        self.assertEqual(result["schedule_rpc"], "acknowledged")
        self.assertEqual(result["schedule_quiet_ms"], 250)
        self.assertEqual(result["scheduling"], "unverified")
        self.assertEqual(result["execution"], "unverified")
        self.assertEqual(result["installed_pdb"], "unverified")
        for before, after in (
            ("command=0xa06f0103 status=0 params=2", "command=0xa06f0103 status=0 params=8"),
            ("echo=0100", "echo=0001"),
            ("phase=schedule_reply client=0xc1d00003", "phase=schedule_reply client=0xc1d00004"),
            ("runlist=0 chid=32 chram_before", "runlist=1 chid=32 chram_before"),
            ("c7c0=unallocated quiet_ms=250", "c7c0=unallocated quiet_ms=249"),
        ):
            with self.subTest(after=after):
                self.stop("incomplete_log", log.replace(before, after, 1), 185)
        self.stop("rm_status_31", log.replace("command=0xa06f0103 status=0", "command=0xa06f0103 status=31"), 185)
        self.stop("inconsistent_receipt", log.replace("chram_before=0x00000002", "chram_before=0xffffffff"), 185)
        schedule_lines = [line for line in log.splitlines() if line.startswith(receipt.SCHEDULE)]
        out_of_order = log.replace("\n".join(schedule_lines), "\n".join([schedule_lines[1], schedule_lines[0], schedule_lines[2]]))
        self.stop("inconsistent_receipt", out_of_order, 185)
        self.stop("inconsistent_receipt", log + "[nvidia.compute.fresh_promote] phase=promotion_attempt\n", 185)
        self.stop("inconsistent_receipt", log + "[nvidia.compute.fresh_c7c0] complete c7c0=allocated submission=none\n", 185)
        self.stop("incomplete_log", log + "[nvidia.compute.fresh_promote]", 185)
        self.stop("incomplete_log", log + "[nvidia.compute.fresh_schedule]  ", 185)
        self.stop("inconsistent_receipt", log + "[nvidia.compute.admission] complete submission=none\n", 185)
        self.stop("incomplete_log", log + "[nvidia.compute.admission]", 185)
        self.stop("gsp_failure", log + receipt.SCHEDULE + 'stopped phase=post_schedule_quiet reason=Gsp("RM fault or event backlog during GPU diagnostic") backing=retained submission=none\n', 185)

    def test_child_requires_post_kgr_vtd_sample_before_zero(self):
        sample = receipt.VT_D + "domain=7 drained=0 zero=0 overflow=Some(0)\n"
        zero = receipt.FRESH + "phase=golden_zero verified=1 pre_vas=1\n"
        for version in receipt.CHILD_VERSIONS:
            with self.subTest(version=version):
                log = serial(version)
                self.assertIn(sample + zero, log)
                moved = log.replace(sample + zero, zero).replace(ARCHIVED_ROUTE, sample + ARCHIVED_ROUTE)
                self.stop("inconsistent_receipt", moved, version)

    def test_monitored_tags_require_a_payload_and_exact_separator(self):
        log = serial(186)
        for tag in ("[nvidia.gsp.failed]", "[nvidia.rm.failed]", "[nvidia.rm.events]",
                    "[nvidia.gsp.vtd_sample]", "[nvidia.gsp.ready]", "[nvidia.driver.epoch]",
                    "[nvidia.gsp.dma_onset]", "[nvidia.iommu]", "[nvidia.gr.preflight]",
                    "[iommu.fault]", "[crash.record]", "[service.restart.quarantined]",
                    "[nvidia.kernel_fresh_epoch]", "[nvidia.compute.fresh_c7c0]"):
            with self.subTest(tag=tag):
                self.stop("incomplete_log", log + tag, 186)
                self.stop("incomplete_log", log + tag + " \t", 186)
        for separator in ("\t", "", "  ", "\u00a0"):
            with self.subTest(separator=separator):
                self.stop("incomplete_log", log + "[nvidia.compute.fresh_c7c0]" + separator
                          + "complete c7c0=allocated submission=none\n", 186)
        self.stop("incomplete_log", log + " [nvidia.gsp.failed] step=boot reason=Timeout\n", 186)
        self.stop("gsp_failure", log + "[nvidia.gsp.failed] step=boot reason=Timeout\n", 186)

    def test_unknown_tags_and_incidental_mentions_are_ignored(self):
        log = serial(186)
        tail = ("[nvidia.gsp.failed_extra]\n"
                "[nvidia.gr.unrelated]\tstatus: 31\n"
                "log summary refers to [nvidia.gsp.failed]\n")
        result = receipt.Receipt(log + tail).verify(186)
        self.assertEqual(result["child"]["promotion_rpc"], "acknowledged")

    def test_child_promotion_requires_ordered_owner_echo_and_park(self):
        log = serial(186)
        result = receipt.Receipt(log).verify(186)["child"]
        self.assertEqual(result["promotion_rpc"], "acknowledged")
        self.assertEqual(result["promotion_entries"], 8)
        self.assertEqual(result["promotion_quiet_ms"], 250)
        self.assertEqual(result["subdevice"], "0x5d1d0000")
        for key in ("scheduling", "execution", "installed_pdb"):
            self.assertEqual(result[key], "unverified")
        attempt, reply, terminal = [line for line in log.splitlines() if line.startswith(receipt.CHILD_PROMOTE)]
        self.stop("inconsistent_receipt", log.replace(f"{attempt}\n{reply}", f"{reply}\n{attempt}"), 186)
        premature = log.replace(attempt + "\n", "").replace(receipt.SCHEDULE + "phase=schedule_reply ",
                                                              attempt + "\n" + receipt.SCHEDULE + "phase=schedule_reply ")
        self.stop("inconsistent_receipt", premature, 186)
        for line, old, bad in (
            (attempt, "vas=0x90f10000", "vas=0x90f10001"),
            (reply, "subdevice=0x5d1d0000", "subdevice=0x5d1d0001"),
            (reply, "client=0xc1d00003", "client=0xc1d00004"),
            (reply, "params=560", "params=288"),
            (reply, "echo=exact", "echo=changed"),
            (terminal, "entries=8", "entries=9"),
            (terminal, "runlist=0", "runlist=1"),
            (terminal, "quiet_ms=250", "quiet_ms=249"),
            (terminal, "c7c0=unallocated", "c7c0=allocated"),
            (terminal, "backing=retained", "backing=released"),
        ):
            with self.subTest(bad=bad):
                self.stop("incomplete_log", log.replace(line, line.replace(old, bad)), 186)
        self.stop("incomplete_log", log[:log.index(terminal)] + receipt.CHILD_PROMOTE.rstrip(), 186)
        self.stop("rm_status_31", log.replace(reply, reply.replace("status=0", "status=31")), 186)
        self.stop("inconsistent_receipt", log.replace(terminal, terminal.replace("chram_after=0x00000002", "chram_after=0xffffffff")), 186)
        self.stop("inconsistent_receipt", log + "[nvidia.compute.fresh_c7c0] complete c7c0=allocated submission=none\n", 186)
        self.stop("gsp_failure", log + receipt.CHILD_PROMOTE
                  + 'stopped phase=post_promotion_quiet reason=Gsp("RM fault or event backlog during GPU diagnostic")\n', 186)
        self.stop("vtd_fault", log + receipt.CHILD_PROMOTE
                  + "vtd_changed did=7->7 drained=0->1 zero=0->1 pfo=Some(0)->Some(0)\n", 186)
        self.stop("inconsistent_receipt", log + terminal + "\n", 186)

    def test_c7c0_requires_ordered_owner_reply_and_retained_no_submission(self):
        log = serial(187)
        result = receipt.Receipt(log).verify(187)["child"]
        self.assertEqual(result["c7c0_rpc"], "allocated")
        self.assertEqual(result["c7c0_object"], "0xbeff00c0")
        self.assertEqual(result["c7c0_quiet_ms"], 250)
        self.assertEqual(result["submission"], "none")
        for field in ("installed_pdb", "scheduling", "execution"):
            self.assertEqual(result[field], "unverified")

        attempt, reply, terminal = [line for line in log.splitlines() if line.startswith(receipt.C7C0)]
        self.stop("inconsistent_receipt", log.replace(f"{attempt}\n{reply}", f"{reply}\n{attempt}"), 187)
        early = log.replace(attempt + "\n", "").replace(receipt.CHILD_PROMOTE + "phase=promotion_reply ",
                                                         attempt + "\n" + receipt.CHILD_PROMOTE + "phase=promotion_reply ")
        self.stop("inconsistent_receipt", early, 187)
        for line, expected, changed in (
            (attempt, "vas=0x90f10000", "vas=0x90f10001"),
            (reply, "client=0xc1d00003", "client=0xc1d00002"),
            (reply, "channel=0xf1f00020", "channel=0xf1f00000"),
            (reply, "object=0xbeff00c0", "object=0xbeff00c1"),
            (reply, "class=0xc7c0", "class=0xc797"),
            (reply, "params=0 body=32", "params=4 body=36"),
            (reply, "echo=exact", "echo=changed"),
            (terminal, "runlist=0", "runlist=1"),
            (terminal, "quiet_ms=250", "quiet_ms=249"),
            (terminal, "backing=retained", "backing=released"),
            (terminal, "submission=none", "submission=gpfifo"),
        ):
            with self.subTest(changed=changed):
                self.stop("incomplete_log", log.replace(line, line.replace(expected, changed)), 187)
        self.stop("rm_status_31", log.replace(reply, reply.replace("status=0", "status=31")), 187)
        self.stop("inconsistent_receipt", log.replace(attempt, attempt.replace("chram_before=0x00000002", "chram_before=0xffffffff")), 187)

    def test_c7c0_terminal_does_not_hide_conflicting_or_truncated_records(self):
        log = serial(187)
        for tail in (receipt.C7C0 + "phase=control_published put=1",
                     "[nvidia.compute.child] phase=control_fenced get=1 put=1",
                     receipt.CHILD_PROMOTE + "complete c7c0=unallocated submission=none"):
            self.stop("inconsistent_receipt", log + tail + "\n", 187)
        self.stop("incomplete_log", log + receipt.C7C0.rstrip(), 187)
        self.stop("incomplete_log", log + "[nvidia.gsp.failed]", 187)
        self.stop("incomplete_log", log + "[nvidia.compute.child]\tphase=control_published", 187)
        self.stop("vtd_fault", log + receipt.C7C0 + "vtd_changed did=7->7 drained=0->1 zero=0->1 pfo=Some(0)->Some(0)\n", 187)

    def test_userd_observation_retains_hardware_uncertainty(self):
        result = receipt.Receipt(serial(188)).verify(188)["child"]
        self.assertEqual(result["userd"], {"gp_get": 511, "gp_put": 0, "token_rpc": "none"})
        self.assertEqual(result["terminal_chram"], "0x00000002")
        self.assertEqual(result["submission"], "none")
        for key in ("scheduling", "installed_pdb", "execution"):
            self.assertEqual(result[key], "unverified")

    def test_userd_rejects_mismatches_and_out_of_range_observations(self):
        log = serial(188)
        terminal = next(line for line in log.splitlines() if line.startswith(receipt.USERD))
        for field, value in (("client", "0xc1d00002"), ("vas", "0x90f10001"), ("channel", "0xf1f00021"),
                             ("object", "0xbeff00c1"), ("runlist", "1"), ("chid", "33"),
                             ("token_rpc", "attempted"), ("backing", "released"), ("submission", "done"),
                             ("gp_get", "-1"), ("gp_put", "42949672960")):
            with self.subTest(field=field, value=value):
                changed = re.sub(rf"{field}=\S+", f"{field}={value}", terminal)
                self.stop("incomplete_log", log.replace(terminal, changed), 188)
        for old, new in (("gp_get=511", "gp_get=512"), ("gp_put=0", "gp_put=4294967295"),
                         ("chram=0x00000002", "chram=0xffffffff")):
            with self.subTest(new=new):
                self.stop("inconsistent_receipt", log.replace(terminal, terminal.replace(old, new)), 188)

    def test_userd_rejects_scope_order_and_trailing_failures(self):
        log = serial(188)
        terminal = next(line for line in log.splitlines() if line.startswith(receipt.USERD))
        reply = next(line for line in log.splitlines() if line.startswith(receipt.C7C0 + "phase=c7c0_reply "))
        prior_terminal = next(line for line in serial(187).splitlines() if line.startswith(receipt.C7C0 + "complete "))
        self.stop("inconsistent_receipt", log.replace(f"{reply}\n{terminal}", f"{terminal}\n{reply}"), 188)
        for version, raw, tail, reason in (
            (188, log, terminal, "inconsistent_receipt"),
            (188, log, prior_terminal, "inconsistent_receipt"),
            (187, serial(187), terminal, "inconsistent_receipt"),
            (188, log, receipt.USERD.rstrip(), "incomplete_log"),
            (188, log, receipt.USERD.rstrip() + "\tcomplete", "incomplete_log"),
            (188, log, receipt.USERD + "stopped phase=observe_userd reason=DriverUnavailable", "driver_stopped"),
            (188, log, receipt.USERD + "vtd_changed did=7->7 drained=0->1 zero=0->1 pfo=Some(0)->Some(0)", "vtd_fault"),
        ):
            with self.subTest(tail=tail):
                self.stop(reason, raw + tail, version)
        self.stop("rm_status_31", log.replace(reply, reply.replace("status=0", "status=31")), 188)

    def test_v189_source_form_success_conflict_and_no_body(self):
        log = serial(189)
        owner = next(line.split("phase=owner ", 1)[1] for line in log.splitlines()
                     if line.startswith(receipt.TOKEN + "phase=owner "))
        prefix = log.split(receipt.TOKEN, 1)[0]
        for token in (0, 0x20):
            raw = prefix + "\n".join(token_lines(owner, token))
            result = receipt.Receipt(raw).verify(189)["child"]
            self.assertEqual(result["token"]["rm_token"], f"{token:#010x}")
            self.assertEqual(result["token"]["doorbell"], "unverified")
            self.assertEqual(result["execution"], "unverified")
        for token, reason in ((0x21, "token_conflict"), (None, "token_transport_uncertain")):
            with self.assertRaises(receipt.Stop) as outcome:
                receipt.Receipt(prefix + "\n".join(token_lines(owner, token))).verify(189)
            self.assertEqual(outcome.exception.reason, reason)
            self.assertEqual(outcome.exception.evidence["backing"], "retained")
            self.assertEqual(outcome.exception.evidence["submission"], "none")

    def test_v189_rejects_status31_in_reassembled_reply(self):
        lines = serial(189).splitlines()
        start = next(i for i, line in enumerate(lines)
                     if line.startswith(receipt.TOKEN + "phase=token_body side=reply "))
        reply = struct.pack("<7I", 0xc1d00003, 0xf1f00020, 0xc36f0108, 31, 4, 0, 0)
        lines[start:start + 6] = [receipt.TOKEN + row for row in token_body("reply", reply)]
        self.stop("rm_status_31", "\n".join(lines), 189)

    def test_v189_distinguishes_hex_debug_status_and_validates_exposed_errors(self):
        log = serial(189)
        owner = next(line.split("phase=owner ", 1)[1] for line in log.splitlines()
                     if line.startswith(receipt.TOKEN + "phase=owner "))
        prefix = log.split(receipt.TOKEN, 1)[0]
        records = token_lines(owner, None)
        body_pos = next(i for i, line in enumerate(records) if "phase=token_body side=reply " in line)

        def error_log(reply, debug, stop):
            body = [receipt.TOKEN + row for row in token_body("reply", reply)]
            changed = records[:body_pos] + body + [
                receipt.TOKEN + f"phase=token_result result=Err({debug})",
                records[-2],
                receipt.TOKEN + f"stopped phase=token_rpc reason={stop} backing=retained submission=none",
            ]
            return prefix + "\n".join(changed)

        reply = struct.pack("<7I", 0xc1d00003, 0xf1f00020, 0xc36f0108, 49, 4, 0, 0)
        self.stop("token_rpc_failed", error_log(reply, "Rm { what: c36f0108, status: 31 }",
                                                f"Rm {{ what: {0xc36f0108}, status: 49 }}"), 189)
        self.stop("inconsistent_receipt", error_log(None, 'Gsp("bogus")', "QueueFull"), 189)
        malformed = 'Gsp("work submit token: unexpected RM_CONTROL reply")'
        self.stop("token_rpc_failed", error_log(b"", malformed, malformed), 189)
        self.stop("inconsistent_receipt", error_log(b"", "QueueFull", "QueueFull"), 189)
        vtd = 'Gsp("Intel VT-d drained fault classification unavailable")'
        with self.assertRaises(receipt.Stop) as outcome:
            receipt.Receipt(error_log(None, vtd, vtd)).verify(189)
        self.assertEqual(outcome.exception.reason, "vtd_fault")
        self.assertEqual(outcome.exception.evidence["stopped_reason"], vtd)
        self.assertEqual(len(outcome.exception.evidence["request_sha256"]), 64)
        for debug, stop in (
            ("Timeout { reg: 120, last: beef }", "Timeout { reg: 288, last: 48879 }"),
            ('FalconFailed { falcon: "sec2-resume", mbox0: a, mbox1: 0 }',
             'FalconFailed { falcon: "sec2-resume", mbox0: 10, mbox1: 0 }'),
        ):
            with self.subTest(stop=stop):
                with self.assertRaises(receipt.Stop) as outcome:
                    receipt.Receipt(error_log(None, debug, stop)).verify(189)
                self.assertEqual(outcome.exception.reason, "token_transport_uncertain")
                self.assertEqual(outcome.exception.evidence["stopped_reason"], stop)
                self.assertEqual(len(outcome.exception.evidence["request_sha256"]), 64)
                self.stop("inconsistent_receipt", error_log(None, "QueueFull", stop), 189)
        self.stop("inconsistent_receipt",
                  error_log(None, "Timeout { reg: 100000000, last: 0 }",
                            "Timeout { reg: 4294967296, last: 0 }"), 189)

    def test_v189_rejects_reset_and_legacy_diagnostic_through_eof(self):
        raw = serial(189)
        for tag, payload, reason in (
            ("[nvidia.kernel_flr.vtd_reattach]",
             "ok=1 pd=53 did=7 unit=0 context_present=1 iotlb_invalidated=1 bus_master=0 pool_reusable=0",
             "wrong_gpu_epoch"),
            ("[nvidia.kernel_fresh_epoch.msi]", "pd=53 vector=64 vectors=1 masked=1 bus_master=0",
             "wrong_gpu_epoch"),
            ("[service.restart.gpu_sibling]",
             "pd=53 epoch=1 gpu_bdf=01:00.0 unavailable=1 reset_verified=0", "wrong_gpu_epoch"),
            ("[service.restart.gpu_dma_custody]",
             "pd=53 epoch=1 unavailable=1 pool_quarantined=1 reset_verified=0", "wrong_gpu_epoch"),
            ("[service.restart.gpu_power_cut]", "pd=53 epoch=1 ready=0 pool_quarantined=1", "wrong_gpu_epoch"),
            ("[service.hotswap.ok]", "pd=53 entry=0x401000 bytes=8192", "wrong_gpu_epoch"),
            ("[service.restarted]", "pd=53 task=91 restarts=1 pages=4 dropped_messages=0 admitted=1",
             "wrong_gpu_epoch"),
            ("[service.restart.callers]", "pd=53 told=1", "wrong_gpu_epoch"),
            ("[service.restart.callers.missed]", "pd=53 missed=1", "wrong_gpu_epoch"),
            ("[service.restart.ipc_v2]", "pd=53 woken=1", "wrong_gpu_epoch"),
            ("[service.hung]", "pd=53 held_ticks=123 queued=1", "driver_stopped"),
            ("[service.stack.overflow]", "pd=53 addr=0x401000 rip=0x402000", "driver_stopped"),
            ("[crash.probe.hang]", "pd=53", "driver_stopped"),
            ("[crash.probe.service]", "pd=53 busy=1 hang=0", "driver_stopped"),
            ("[nvidia.gr.golden]", "phase=vas attached=1 root=0x525ea000", "inconsistent_receipt"),
        ):
            with self.subTest(tag=tag):
                self.stop(reason, raw + f"{tag} {payload}", 189)
                self.stop("incomplete_log", raw + tag, 189)
                self.stop("incomplete_log", raw + f"{tag}\t{payload}", 189)

        self.stop("wrong_gpu_epoch", raw + "[service.restart.gpu_power_cut] pd=53", 189)
        for tail in ("[service.restart.gpu_power_cut] pd=530 epoch=1",
                     "[service.hung] pd=530 held_ticks=123 queued=1",
                     "[service.restart.ipc_v2] pd=530 woken=1",
                     "[service.hotswap.ok] pd=5 entry=0x401000 bytes=8192",
                     "[service.hotswap.err] pd=53 reason=gpu_reset_unverified",
                     "[service.slow] pd=53 held_ticks=123 queued=1 parked=1"):
            with self.subTest(tail=tail):
                self.assertIn("token", receipt.Receipt(raw + tail).verify(189)["child"])

    def test_v189_rejects_malformed_contradictory_and_faulting_evidence(self):
        log = serial(189)
        for old, new, reason in (
            ("function=76 command=0xc36f0108", "function=75 command=0xc36f0108", "incomplete_log"),
            ("phase=before chram=0x00000002", "phase=before chram=0x00000006", "inconsistent_receipt"),
            ("phase=after chram=0x00000002 gp_get=0", "phase=after chram=0x00000002 gp_get=1", "inconsistent_receipt"),
            ("result=Ok(20)", "result=Ok(21)", "inconsistent_receipt"),
            ("at=24 data=[20, 00, 00, 00]", "at=24 data=[21, 00, 00, 00]", "inconsistent_receipt"),
            ("complete rm_token=0x00000020", "complete rm_token=0x00000021", "incomplete_log"),
        ):
            with self.subTest(old=old):
                self.assertIn(old, log)
                self.stop(reason, log.replace(old, new), 189)
        self.stop("incomplete_log", log + receipt.TOKEN.rstrip(), 189)
        self.stop("vtd_fault", log + receipt.TOKEN + "vtd_changed did=7->7 drained=0->1 zero=0->1", 189)
        terminal = log.splitlines()[-1]
        self.stop("inconsistent_receipt", log + terminal, 189)
        self.stop("incomplete_log", log.removesuffix(terminal + "\n"), 189)

    def test_fresh_graphics_publication_conflicts_with_v190_allocation_only(self):
        log = serial(190)
        tag = "[nvidia.graphics.fresh_control]"
        payload = "phase=control_published slot=0 entry=0x0000280000605000 push_bytes=40 put=1 shader_dispatches=0"
        self.stop("inconsistent_receipt", log + tag + " " + payload, 190)
        self.stop("incomplete_log", log + tag, 190)
        self.stop("incomplete_log", log + tag + "\t" + payload, 190)

    def test_preflight_only_terminals_conflict_with_fresh_receipts_through_eof(self):
        tag = receipt.PREFLIGHT.rstrip()
        for version in (179, 189, 190):
            log = serial(version)
            for terminal in ("complete mode=read_only submission=none",
                             'stopped reason=Gsp("diagnostic unavailable") submission=none',
                             "unavailable reason=rm_bringup_failed submission=none"):
                with self.subTest(version=version, terminal=terminal):
                    self.stop("inconsistent_receipt", log + f"{tag} {terminal}", version)
                    self.stop("incomplete_log", log + f"{tag}\t{terminal}", version)
                    self.stop("inconsistent_receipt", log + f"{tag} {terminal.split()[0]}", version)
            self.stop("incomplete_log", log + tag, version)
            shared = receipt.PREFLIGHT + "phase=context_info engine=1 entries=8 total_bytes=4096"
            self.assertIn("terminal_line", receipt.Receipt(log + shared).verify(version))

    def test_v191_source_form_control_completion(self):
        child = receipt.Receipt(serial(191)).verify(191)["child"]
        control = child["control"]
        self.assertEqual(child["submission"], "control_fenced")
        self.assertEqual(control["entry"], "0x0000200000605000")
        self.assertEqual((control["entry_bytes"], control["push_bytes"]), (8, 32))
        self.assertEqual((control["gp_get"], control["gp_put"]), (1, 1))
        self.assertEqual(control["fence"], "0xc7c00001")
        self.assertEqual(control["guard"], "0x513ba710")
        self.assertEqual(control["quiet_ms"], 250)
        self.assertEqual(control["shader_dispatches"], 0)
        self.assertEqual(child["execution"], "unverified")

    def test_v191_control_rejects_mutated_success_and_conflicts(self):
        log = serial(191)
        for old, new, reason in (
            ("token=0x00000020", "token=0x00000021", "incomplete_log"),
            ("entry=0x0000200000605000", "entry=0x0000200000605004", "incomplete_log"),
            ("entry=0x0000200000605000", "entry=0x0000080000605000", "incomplete_log"),
            ("push_bytes=32", "push_bytes=8", "incomplete_log"),
            ("phase=control_fenced get=1", "phase=control_fenced get=0", "incomplete_log"),
            ("get=1 put=1 fence=", "get=1 put=0 fence=", "incomplete_log"),
            ("fence=0xc7c00001", "fence=0xc7970001", "incomplete_log"),
            ("guard=0x513ba710", "guard=0x513ba711", "incomplete_log"),
            ("chram=0x00000002 quiet_ms=250", "chram=0x00000006 quiet_ms=250", "inconsistent_receipt"),
            ("chram=0x00000002 quiet_ms=250", "chram=0x00000002 quiet_ms=249", "incomplete_log"),
            ("submission=control_fenced", "submission=control_published", "incomplete_log"),
        ):
            with self.subTest(old=old, new=new):
                self.assertIn(old, log)
                self.stop(reason, log.replace(old, new), 191)
        attempt, published, fenced, terminal = [line for line in log.splitlines() if line.startswith(receipt.CONTROL)]
        self.stop("inconsistent_receipt", log.replace(f"{published}\n{fenced}", f"{fenced}\n{published}"), 191)
        self.stop("incomplete_log", log.removesuffix(terminal + "\n"), 191)
        self.stop("inconsistent_receipt", log + terminal, 191)
        self.stop("incomplete_log", log + receipt.CONTROL.rstrip(), 191)
        self.stop("inconsistent_receipt", log + receipt.C797 + "phase=c797_attempt client=0xc1d00003", 191)
        self.stop("inconsistent_receipt", log + receipt.TOKEN + "complete rm_token=0x00000020 "
                  "pf_candidate=0x00000020 quiet_ms=250 backing=retained submission=none", 191)
        self.stop("inconsistent_receipt", serial(190) + attempt, 190)

    def test_v191_token_stop_and_guard_park_cannot_be_followed_by_control(self):
        log = serial(191)
        before_token = log.split(receipt.TOKEN, 1)[0]
        control = log[log.index(receipt.CONTROL):]
        owner = next(line.split("phase=owner ", 1)[1] for line in log.splitlines()
                     if line.startswith(receipt.TOKEN + "phase=owner "))
        for token in (None, 0x21):
            with self.subTest(token=token), self.assertRaises(receipt.Stop) as outcome:
                receipt.Receipt(before_token + "\n".join(token_lines(owner, token)) + "\n" + control).verify(191)
            self.assertEqual(outcome.exception.reason, "inconsistent_receipt")
            self.assertEqual(outcome.exception.evidence_key, "control")
            self.assertEqual(outcome.exception.evidence["submission"], "control_published")
        pre_attempt = log.split(receipt.CONTROL, 1)[0]
        nested = receipt.CHILD + 'stopped waiting_for_rm reason=Gsp("Intel VT-d drained fault classification unavailable") pool=retained'
        with self.assertRaises(receipt.Stop) as outcome:
            receipt.Receipt(pre_attempt + nested).verify(191)
        self.assertEqual(outcome.exception.reason, "vtd_fault")
        self.assertEqual(outcome.exception.evidence["submission"], "none")
        self.assertNotIn("quiet_ms", outcome.exception.evidence)
        self.stop("inconsistent_receipt", pre_attempt + nested + "\n" + control, 191)
        self.stop("inconsistent_receipt", log + "[nvidia.graphics.fresh_control] phase=control_published put=1", 191)
        self.stop("incomplete_log", log + "[nvidia.graphics.fresh_control]", 191)

    def test_v191_vtd_change_retains_valid_following_stop(self):
        log = serial(191)
        prefix = log.split(receipt.CONTROL + "phase=control_fenced ", 1)[0]
        change = receipt.CHILD + "vtd_changed did=7->7 drained=0->1 zero=0->1 pfo=Some(0)->Some(0)\n"
        error = 'Gsp("VT-d counters changed during GPU diagnostic")'
        for terminal in (
            receipt.CHILD + f"stopped waiting_for_rm reason={error} pool=retained",
            receipt.CONTROL + f"phase=control_error reason={error}\n" +
            receipt.CONTROL + "stopped phase=control_wait backing=retained submission=control_published",
        ):
            with self.subTest(terminal=terminal):
                with self.assertRaises(receipt.Stop) as outcome:
                    receipt.Receipt(prefix + change + terminal).verify(191)
                self.assertEqual(outcome.exception.reason, "vtd_fault")
                self.assertEqual(outcome.exception.evidence["submission"], "control_published")
                self.assertEqual(outcome.exception.evidence["backing"], "retained")
                self.assertEqual(outcome.exception.evidence["stopped_reason"], error)
                with self.assertRaises(receipt.Stop) as contradiction:
                    receipt.Receipt(prefix + change + terminal + "\n" + log[len(prefix):]).verify(191)
                self.assertEqual(contradiction.exception.reason, "vtd_fault")
                self.assertNotIn("backing", contradiction.exception.evidence)
        self.stop("vtd_fault", prefix + change + log[len(prefix):], 191)

    def test_v191_preserves_uncertain_and_published_failure_custody(self):
        log = serial(191)
        attempt, published, _, _ = [line for line in log.splitlines() if line.startswith(receipt.CONTROL)]
        after_attempt = log.split(attempt)[0] + attempt + "\n"
        after_publication = after_attempt + published + "\n"
        for prefix, tail, reason, submission in (
            (after_attempt, receipt.CONTROL + 'stopped phase=pre_control_events reason=Gsp("RM fault or event backlog during GPU diagnostic") backing=retained submission=none',
             "control_fault", "none"),
            (after_attempt, receipt.CONTROL + 'phase=control_error reason=Gsp("GA104 became unreachable during copy publication")\n' +
             receipt.CONTROL + "stopped phase=publication backing=retained submission=uncertain",
             "control_fault", "uncertain"),
            (after_publication, receipt.CONTROL + 'phase=control_error reason=Gsp("unexpected GR control fence contents")\n' +
             receipt.CONTROL + "stopped phase=control_fence backing=retained submission=control_published",
             "control_fault", "control_published"),
            (after_publication, receipt.CONTROL + 'phase=control_error reason=Gsp("fresh C7C0 control completion timeout")\n' +
             receipt.CONTROL + "stopped phase=control_wait backing=retained submission=control_published",
             "control_timeout", "control_published"),
            (after_publication, receipt.CHILD + 'stopped waiting_for_rm reason=Gsp("Intel VT-d drained fault classification unavailable") pool=retained',
             "vtd_fault", "control_published"),
            (after_publication, receipt.CHILD + "vtd_changed did=7->7 drained=0->1 zero=0->1",
             "vtd_fault", "control_published"),
            (after_publication, "[nvidia.gsp.failed] reason=Timeout", "gsp_failure", "control_published"),
        ):
            with self.subTest(reason=reason, tail=tail):
                with self.assertRaises(receipt.Stop) as outcome:
                    receipt.Receipt(prefix + tail).verify(191)
                error = outcome.exception
                self.assertEqual(error.reason, reason)
                self.assertEqual(error.evidence_key, "control")
                self.assertEqual(error.evidence["submission"], submission)
                if "retained" in tail:
                    self.assertEqual(error.evidence["backing"], "retained")
        wrong_stop = receipt.CONTROL + 'phase=control_error reason=Gsp("fault")\n' + receipt.CONTROL + (
            "stopped phase=publication backing=retained submission=uncertain")
        self.stop("incomplete_log", after_publication + wrong_stop, 191)

    def test_v192_exact_fence_and_failure_custody(self):
        log = serial(192)
        child = receipt.Receipt(log).verify(192)["child"]
        self.assertEqual(child["c797_object"], "0xbeff003d")
        self.assertEqual(child["token"]["rm_token"], "0x00000020")
        control = child["control"]
        self.assertEqual((control["entry_bytes"], control["push_bytes"], control["fence"]), (8, 40, "0xc7970001"))
        self.assertEqual(control["submission"], "control_fenced")
        tag = receipt.GRAPHICS_CONTROL
        publication, fenced, terminal = log.splitlines()[-3:]
        before_publication = log.split(publication, 1)[0]
        after_publication = log.split(fenced, 1)[0]
        nested = receipt.CHILD + 'stopped waiting_for_rm reason=Gsp("VT-d fault during GSP RPC") pool=retained'
        for prefix, tail, expected, reason in (
            (before_publication, tag + 'phase=control_error reason=Gsp("doorbell error")\n'
             + tag + "stopped phase=publication backing=retained submission=uncertain", "uncertain", "control_fault"),
            (after_publication, tag + 'phase=control_error reason=Gsp("fresh GR control completion timeout")\n'
             + tag + "stopped phase=control_wait backing=retained submission=control_published",
             "control_published", "control_timeout"),
            (after_publication, nested, "control_published", "vtd_fault"),
            (after_publication, "", "control_published", "incomplete_log"),
            (log, "[nvidia.rm.events] first_fault=example", "control_published", "gsp_failure"),
        ):
            with self.subTest(tail=tail), self.assertRaises(receipt.Stop) as stopped:
                receipt.Receipt(prefix + tail).verify(192)
            self.assertEqual(stopped.exception.reason, reason)
            self.assertEqual(stopped.exception.evidence_key, "control")
            self.assertEqual(stopped.exception.evidence["submission"], expected)
        self.stop("incomplete_log", log.replace("push_bytes=40", "push_bytes=32"), 192)
        self.stop("incomplete_log", log.replace("fence=0xc7970001", "fence=0xc7c00001"), 192)
        self.stop("inconsistent_receipt", log.replace(f"{fenced}\n{terminal}", f"{terminal}\n{fenced}"), 192)
        self.stop("inconsistent_receipt", log + receipt.CONTROL + "phase=control_attempt foo=1", 192)

    def test_v197_fenced_residency_and_active_fault_rejection(self):
        log = serial(197)
        control = receipt.Receipt(log).verify(197)["child"]["control"]
        self.assertEqual((control["submission"], control["chram"]),
                         ("control_fenced", "0x000000c6"))
        self.stop("inconsistent_receipt", log.replace("chram=0x000000c6", "chram=0x000000c4"), 197)
        for bit in (3, 4, 5, 8, 9, 10, 11, 12):
            with self.subTest(bit=bit):
                word = 0xc6 | (1 << bit)
                self.stop("inconsistent_receipt",
                          log.replace("chram=0x000000c6", f"chram={word:#010x}"), 197)
        # The old v192 rule retains its original strict classification.
        self.stop("inconsistent_receipt", serial(192).replace(
            "chram=0x00000002 quiet_ms=250",
            "chram=0x000000c6 quiet_ms=250"), 192)

    def test_v192_correlated_conflict_and_transport_park(self):
        log = serial(192)
        prefix = log.split(receipt.GRAPHICS_CONTROL, 1)[0]
        owner = "client=0xc1d00003 vas=0x90f10000 channel=0xf1f00020 object=0xbeff003d runlist=0 chid=32"
        tag = receipt.GRAPHICS_CONTROL
        conflict_rows = token_lines(owner, 0x21)[:-2]
        transport_rows = token_lines(owner, None)[:-1]
        for rows, terminal, reason in (
            (conflict_rows, 'stopped phase=token_conflict reason=Gsp("fresh C797 token differs from PF route")',
             "token_conflict"),
            (transport_rows, 'stopped phase=token_transport reason=Gsp("test transport")',
             "token_transport_uncertain"),
        ):
            rows = [row.replace(receipt.TOKEN, tag, 1) for row in rows]
            if reason == "token_transport_uncertain":
                rows = [tag + 'phase=token_result result=Err(Gsp("test transport"))'
                        if "phase=token_result " in row else row for row in rows]
            source = prefix + "\n".join(rows + [tag + terminal + " backing=retained submission=none"])
            with self.subTest(reason=reason), self.assertRaises(receipt.Stop) as stopped:
                receipt.Receipt(source).verify(192)
            self.assertEqual(stopped.exception.reason, reason)
            self.assertEqual(stopped.exception.evidence["submission"], "none")

    def test_v190_exact_allocation_receipt_and_uncertainty(self):
        child = receipt.Receipt(serial(190)).verify(190)["child"]
        self.assertEqual(child["c797_rpc"], "allocated")
        self.assertEqual(child["c797_object"], "0xbeff003d")
        self.assertEqual(child["c797_quiet_ms"], 250)
        self.assertEqual(child["pre_c797_chram"], "0x00000002")
        self.assertEqual(child["terminal_chram"], "0x00000003")
        self.assertEqual(child["backing"], "retained")
        self.assertEqual(child["submission"], "none")
        self.assertNotIn("c7c0_rpc", child)
        for key in ("installed_pdb", "scheduling", "execution"):
            self.assertEqual(child[key], "unverified")

    def test_v190_rejects_wrong_owner_reply_route_and_order(self):
        log = serial(190)
        attempt, reply, terminal = [line for line in log.splitlines() if line.startswith(receipt.C797)]
        for base, old, new in (
            (attempt, "vas=0x90f10000", "vas=0x90f10001"),
            (reply, "client=0xc1d00003", "client=0xc1d00001"),
            (reply, "channel=0xf1f00020", "channel=0xf1f00021"),
            (reply, "object=0xbeff003d", "object=0xbeff003e"),
            (reply, "class=0xc797", "class=0xc7c0"),
            (reply, "body=32", "body=31"),
            (reply, "params=0", "params=4"),
            (reply, "echo=exact", "echo=partial"),
            (reply, "correlated=1", "correlated=0"),
            (terminal, "runlist=0", "runlist=1"),
            (terminal, "chid=32", "chid=33"),
            (terminal, "quiet_ms=250", "quiet_ms=249"),
            (terminal, "backing=retained", "backing=released"),
            (terminal, "submission=none", "submission=published"),
        ):
            with self.subTest(old=old):
                self.stop("incomplete_log", log.replace(base, base.replace(old, new)), 190)
        self.stop("rm_status_31", log.replace(reply, reply.replace("status=0", "status=31")), 190)
        self.stop("inconsistent_receipt", log.replace(f"{attempt}\n{reply}", f"{reply}\n{attempt}"), 190)
        self.stop("inconsistent_receipt", log.replace("chram_after=0x00000003", "chram_after=0xffffffff"), 190)
        self.stop("incomplete_log", log.removesuffix(terminal + "\n"), 190)

    def test_v190_stops_on_compute_siblings_faults_and_eof(self):
        log = serial(190)
        for prefix in (receipt.C7C0, receipt.USERD, receipt.TOKEN, "[nvidia.compute.fresh_control] "):
            with self.subTest(prefix=prefix):
                self.stop("inconsistent_receipt", log + prefix + "phase=control_published put=1", 190)
                self.stop("incomplete_log", log + prefix.rstrip(), 190)
        self.stop("incomplete_log", log + receipt.C797.rstrip() + "\tcomplete", 190)
        self.stop("inconsistent_receipt", log + log.splitlines()[-1], 190)
        self.stop("gsp_failure", log + "[nvidia.gsp.failed] error=Timeout", 190)
        self.stop("vtd_fault", log + receipt.C797 + "vtd_changed did=7->7 drained=0->1 zero=0->1", 190)
        self.stop("driver_stopped", log + "[service.hung] pd=53 held_ticks=123 queued=1", 190)

    def test_c797_allocation_conflicts_with_compute_ladder_receipts(self):
        tag = "[nvidia.graphics.fresh_c797]"
        for version in (186, 187):
            log = serial(version)
            self.stop("inconsistent_receipt", log + tag + " phase=c797_attempt client=0xc1d00003", version)
            self.stop("incomplete_log", log + tag, version)
    def test_v189_rejects_fresh_control_records_after_terminal(self):
        log = serial(189)
        tag = "[nvidia.compute.fresh_control]"
        for record in (
            "phase=control_attempt channel=0xf1f00020 runlist=0 chid=32 token=0x00000020",
            "phase=control_published slot=0 entry=0x0000200000605000 push_bytes=32 put=1 shader_dispatches=0",
            "stopped phase=publication backing=retained submission=uncertain",
        ):
            with self.subTest(record=record):
                self.stop("inconsistent_receipt", log + tag + " " + record, 189)
        self.stop("incomplete_log", log + tag, 189)

    def test_userd_rejects_conflicting_token_diagnostic_through_eof(self):
        log = serial(188)
        tag = "[nvidia.compute.fresh_token]"
        self.stop("inconsistent_receipt", log + tag + " phase=before client=0xc1d00003", 188)
        self.stop("incomplete_log", log + tag, 188)
        self.stop("incomplete_log", log + tag + "\tphase=before client=0xc1d00003", 188)

    def test_child_stops_at_terminal_pd53_token_and_conflicting_copy(self):
        copy_tag = "[nvidia.copy.same_channel]"
        copy_payload = ("phase=verified pass=1 chid=8 packet=1 gp_get=1 gp_put=1 "
                        "copy=0x1 terminal=0x2 seed=0x39 bytes=64 guards=verified")
        for version in receipt.CHILD_VERSIONS:
            log = serial(version)
            with self.subTest(version=version):
                self.stop("driver_stopped", log + "[crash.record] seq=99 kind=1 pd=53", version)
                self.stop("driver_stopped", log + "[service.restart.quarantined] pd=53", version)
                self.stop("driver_stopped", log + "[service.restart.quarantined] pd=53\t", version)
                self.stop("inconsistent_receipt", log + copy_tag + " " + copy_payload, version)
                self.stop("incomplete_log", log + copy_tag, version)
                self.stop("incomplete_log", log + copy_tag + "\t" + copy_payload, version)
                unrelated = ("[crash.record] seq=99 kind=1 pd=530\n"
                             "[service.restart.quarantined] owner_pd=53 pd=54")
                self.assertEqual(receipt.Receipt(log + unrelated).verify(version)["scheduling"], "unverified")

    def test_excluded_copy_fences_and_read_only_preflight(self):
        archive = (DATA / "x17_v124_ce2_msi_long/copy.txt").read_text().splitlines()
        vram = next(line for line in archive if line.startswith("[nvidia.copy.vram] fence "))
        preflight = next(line for line in archive if line.startswith("[nvidia.copy.vram_preflight] "))
        sysmem = "[nvidia.copy.sysmem] fence gp_get=1 gp_put=1 value=0x41 bytes=4096 guards=verified"
        for version in receipt.CHILD_VERSIONS:
            log = serial(version)
            for fence in (vram, sysmem):
                with self.subTest(version=version, fence=fence):
                    tag, payload = fence.split(" ", 1)
                    self.stop("inconsistent_receipt", log + fence, version)
                    self.stop("incomplete_log", log + tag + "\t" + payload, version)
                    self.stop("incomplete_log", log + tag, version)
        self.assertEqual(receipt.Receipt(serial(187) + preflight + "\n[nvidia.copy.unrelated]").verify(187)
                         ["child"]["submission"], "none")

    def test_other_source_known_copy_diagnostic_tags_are_conflicting(self):
        log = serial(187)
        for name in ("kernel_bar0", "kernel_flr", "retire", "sor_observe", "sweep", "unload"):
            with self.subTest(name=name):
                self.stop("inconsistent_receipt", log + f"[nvidia.copy.{name}] receipt=unexpected", 187)

    def test_child_route_geometry_and_preflight_order(self):
        log = serial(184)
        for old, bad in (
            ("base=0xc00000", "base=0x0"), ("base=0xc00000", "base=0xc00001"),
            ("base=0xc00000", "base=0xffffec"), ("chram=0xc20000", "chram=0x0"),
            ("chram=0xc20000", "chram=0xc20001"), ("chram=0xc20000", "chram=0xfff000"),
            ("channels=2048", "channels=32"), ("channels=2048", "channels=2000"),
            ("channels=2048", "channels=8192"),
            ("pbdma=[Some(262144), Some(264192)]", "pbdma=[None, None]"),
            ("Some(264192)", "Some(262144)"), ("Some(264192)", "Some(264193)"),
            ("pbdma=[Some(262144), Some(264192)]", "pbdma=[invalid]"),
        ):
            with self.subTest(bad=bad):
                self.stop("inconsistent_receipt", log.replace(ARCHIVED_ROUTE, ARCHIVED_ROUTE.replace(old, bad)), 184)
        for count in (1, 161):
            self.stop("inconsistent_receipt", log.replace("c797=1 count=58", f"c797=1 count={count}"), 184)
        without_route = log.replace(ARCHIVED_ROUTE + "\n", "")
        for prefix in (receipt.PREFLIGHT + "phase=class_list", receipt.VT_D):
            self.stop("inconsistent_receipt", without_route.replace(prefix, ARCHIVED_ROUTE + "\n" + prefix, 1), 184)
        late_route = without_route.replace(receipt.FRESH + "phase=golden_zero", ARCHIVED_ROUTE + "\n" + receipt.FRESH + "phase=golden_zero", 1)
        self.stop("inconsistent_receipt", late_route, 184)
        self.assertEqual(receipt.Receipt(log.replace("runlist=0", "runlist=128")).verify(184)["child"]["runlist"], 128)

    def test_reject_nonzero_c56f_requests_and_conflicting_tail(self):
        log = serial(184)
        for text in ("offset=0x84", "offset=0xf0", "at=0x84", "at=0xf0"):
            with self.subTest(text=text):
                self.stop("inconsistent_receipt", log.replace(f"{text} request=0x0", f"{text} request=0x2"), 184)
        for line in (
            "[nvidia.compute.child] phase=scheduled channel=0xf1f00020 engine=1",
            "[nvidia.compute.child] complete c7c0=allocated submission=none backing=retained",
            "[nvidia.graphics.child] phase=c797_allocated channel=0xf1f00020 object=0xc7970020 publish=0",
            "[nvidia.compute.fresh_schedule] phase=schedule_attempt client=0xc1d00003 channel=0xf1f00020 engine=1 runlist=0 chid=32",
        ):
            with self.subTest(line=line):
                self.stop("inconsistent_receipt", log + line + "\n", 184)

    def test_machine_readable_cli_and_preserved_inputs(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            paths = {}
            hashes = {}
            for version in receipt.IMAGES:
                log, img = root / f"{version}.log", root / f"{version}.img"
                log.write_text(serial(182 if version == 180 else version))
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
            self.assertEqual(cli(179, 182, 181, 183, 184)[1]["complete_chain"], True)
            self.assertTrue(cli(179, 180, 181)[1]["complete_golden_chain"])
            self.assertEqual(cli(179, 182, 181, 183, 184, 185)[1]["complete_schedule_chain"], True)
            self.assertEqual(cli(179, 182, 181, 183, 184, 185, 186)[1]["complete_promotion_chain"], True)
            self.assertEqual(cli(179, 182, 181, 183, 184, 185, 186, 187)[1]["complete_c7c0_chain"], True)
            self.assertEqual(cli(179, 182, 181, 183, 184, 185, 187)[1]["stages"][-1]["reason"], "prerequisite_missing_or_stopped")
            self.assertEqual(cli(179, 182, 181, 183, 184, 186)[1]["stages"][-1]["reason"], "prerequisite_missing_or_stopped")
            self.assertEqual(cli(179, 182, 181, 183, 185)[1]["stages"][-1]["reason"], "prerequisite_missing_or_stopped")
            self.assertTrue(cli(*(v for v in receipt.IMAGES if v != 180))[1]["complete_userd_chain"])
            self.assertTrue(cli(*(v for v in receipt.IMAGES if v != 180))[1]["complete_token_chain"])
            self.assertTrue(cli(*(v for v in receipt.IMAGES if v != 180))[1]["complete_graphics_c797_chain"])
            status, compute = cli(*receipt.COMPUTE_CHAIN)
            self.assertEqual(status, 0)
            self.assertTrue(compute["complete_chain"])
            self.assertTrue(compute["complete_compute_control_chain"])
            self.assertFalse(compute["complete_graphics_c797_chain"])
            status, missing_control = cli(*receipt.TOKEN_CHAIN[:-1], 191)
            self.assertEqual(status, 1)
            self.assertEqual(missing_control["stages"][-1]["reason"], "prerequisite_missing_or_stopped")
            paths[190][1].write_text("incomplete")
            status, graphics_stop = cli(*(v for v in receipt.IMAGES if v != 180))
            self.assertEqual(status, 1)
            self.assertTrue(graphics_stop["complete_compute_control_chain"])
            paths[190][1].write_text(serial(190))
            status, graphics = cli(*receipt.GRAPHICS_CHAIN)
            self.assertEqual(status, 0)
            self.assertTrue(graphics["complete_chain"])
            self.assertTrue(graphics["complete_graphics_c797_chain"])
            self.assertFalse(graphics["complete_token_chain"])
            status, graphics_control = cli(*receipt.GRAPHICS_CONTROL_CHAIN)
            self.assertEqual(status, 0)
            self.assertTrue(graphics_control["complete_graphics_control_chain"])
            self.assertFalse(graphics_control["complete_compute_control_chain"])
            status, missing_graphics_control = cli(*receipt.GRAPHICS_CHAIN[:-1], 192)
            self.assertEqual(status, 1)
            self.assertEqual(missing_graphics_control["stages"][-1]["reason"], "prerequisite_missing_or_stopped")
            status, missing = cli(*receipt.GRAPHICS_CHAIN[:6], 190)
            self.assertEqual(status, 1)
            self.assertEqual(missing["stages"][-1]["reason"], "prerequisite_missing_or_stopped")
            paths[187][1].write_text("incomplete")
            status, split = cli(*(v for v in receipt.IMAGES if v != 180))
            self.assertEqual(status, 1)
            self.assertFalse(split["complete_chain"])
            self.assertTrue(split["complete_graphics_c797_chain"])
            self.assertFalse(split["complete_token_chain"])
            paths[187][1].write_text(serial(187))
            self.assertEqual(cli(179, 182, 181, 183, 184, 185, 186, 187, 189)[1]["stages"][-1]["reason"],
                             "prerequisite_missing_or_stopped")
            self.assertEqual(cli(179, 182, 181, 183, 184, 185, 186, 188)[1]["stages"][-1]["reason"],
                             "prerequisite_missing_or_stopped")
            self.assertEqual(cli(179, 182, 181)[1]["complete_chain"], True)
            self.assertEqual(cli(179, 182, 181, 183)[1]["complete_chain"], False)
            self.assertEqual(cli(179)[1]["complete_chain"], False)
            self.assertEqual(cli(179, 181)[1]["stages"][-1]["reason"], "prerequisite_missing_or_stopped")
            self.assertEqual(paths[179][1].read_text(), serial(179))
            paths[179][0].write_bytes(b"wrong image")
            status, output = cli(179, 182)
            self.assertEqual(status, 1)
            self.assertEqual(output["stages"][0]["reason"], "wrong_image")


if __name__ == "__main__":
    unittest.main()
