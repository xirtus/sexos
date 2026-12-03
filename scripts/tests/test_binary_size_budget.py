#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for the ELF Binary Size & Bloat Budget Tracker."""
from __future__ import annotations

import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Sequence, Tuple

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = ROOT / "scripts"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import binary_size_budget as bsb


def build_synthetic_elf64(
    sections: Sequence[Tuple[str, int, int, int]],
    *,
    endian: str = "<",
) -> bytes:
    """Build a valid minimal ELF64 binary with custom section headers.

    Each item in `sections` is `(name, sh_type, sh_flags, sh_size)`.
    """
    ei_data = bsb.ELFDATA2LSB if endian == "<" else bsb.ELFDATA2MSB
    # Build .shstrtab with leading NUL
    strtab = bytearray(b"\x00")
    name_offsets = []
    all_sections = list(sections) + [(".shstrtab", 3, 0, 0)]
    for name, _, _, _ in all_sections:
        name_offsets.append(len(strtab))
        strtab.extend(name.encode("utf-8") + b"\x00")

    shstrtab_off = 64
    shstrtab_size = len(strtab)
    # Pad section header table to 8-byte alignment
    pad_len = (8 - ((shstrtab_off + shstrtab_size) % 8)) % 8
    shoff = shstrtab_off + shstrtab_size + pad_len

    # Total section headers = 1 (NULL) + len(all_sections)
    shnum = 1 + len(all_sections)
    shstrndx = shnum - 1

    # ELF64 header (64 bytes)
    e_ident = bytearray(16)
    e_ident[0:4] = bsb.ELF_MAGIC
    e_ident[4] = bsb.ELFCLASS64
    e_ident[5] = ei_data
    e_ident[6] = 1  # EV_CURRENT
    ehdr = bytes(e_ident) + struct.pack(
        f"{endian}HHIQQQIHHHHHH",
        2,       # e_type = ET_EXEC
        62,      # e_machine = EM_X86_64
        1,       # e_version
        0x400000,  # e_entry
        0,       # e_phoff
        shoff,   # e_shoff
        0,       # e_flags
        64,      # e_ehsize
        0,       # e_phentsize
        0,       # e_phnum
        64,      # e_shentsize
        shnum,   # e_shnum
        shstrndx,  # e_shstrndx
    )
    assert len(ehdr) == 64

    sh_fmt = f"{endian}IIQQQQIIQQ"
    sh_table = bytearray()
    # Section 0: SHT_NULL
    sh_table.extend(struct.pack(sh_fmt, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0))
    for idx, (name, sh_type, sh_flags, sh_size) in enumerate(all_sections):
        if name == ".shstrtab":
            off = shstrtab_off
            sz = shstrtab_size
        else:
            off = 0
            sz = sh_size
        sh_table.extend(
            struct.pack(
                sh_fmt,
                name_offsets[idx],
                sh_type,
                sh_flags,
                0x401000 if (sh_flags & bsb.SHF_ALLOC) else 0,
                off,
                sz,
                0,
                0,
                16,
                0,
            )
        )

    return ehdr + bytes(strtab) + (b"\x00" * pad_len) + bytes(sh_table)


class ElfParserTests(unittest.TestCase):
    def test_synthetic_elf64_little_and_big_endian(self):
        secs = [
            (".text", 1, bsb.SHF_ALLOC | 0x4, 12000),
            (".text.hot", 1, bsb.SHF_ALLOC | 0x4, 3000),
            (".rodata", 1, bsb.SHF_ALLOC, 4096),
            (".rodata.str1.1", 1, bsb.SHF_ALLOC, 512),
            (".data", 1, bsb.SHF_ALLOC | 0x1, 2048),
            (".bss", bsb.SHT_NOBITS, bsb.SHF_ALLOC | 0x1, 8192),
            (".eh_frame", 1, bsb.SHF_ALLOC, 256),
            (".comment", 1, 0, 128),
        ]
        with tempfile.TemporaryDirectory(prefix="sexos-elf-") as tmp:
            for label, endian in (("le", "<"), ("be", ">")):
                p = Path(tmp) / f"kernel-{label}"
                blob = build_synthetic_elf64(secs, endian=endian)
                p.write_bytes(blob)

                res = bsb.parse_elf_sections_python(p)
                self.assertEqual(res.backend, "python-elf")
                self.assertEqual(res.text_bytes, 15000)
                self.assertEqual(res.rodata_bytes, 4608)
                self.assertEqual(res.data_bytes, 2048)
                self.assertEqual(res.bss_bytes, 8192)
                self.assertEqual(res.other_alloc_bytes, 256)
                self.assertEqual(res.total_bytes, 15000 + 4608 + 2048)
                self.assertEqual(res.file_bytes, len(blob))

    def test_sectionless_elf64_falls_back_to_file_bytes(self):
        e_ident = bytearray(16)
        e_ident[0:4] = bsb.ELF_MAGIC
        e_ident[4] = bsb.ELFCLASS64
        e_ident[5] = bsb.ELFDATA2LSB
        e_ident[6] = 1
        ehdr = bytes(e_ident) + struct.pack("<HHIQQQIHHHHHH", 2, 62, 1, 0, 0, 0, 0, 64, 0, 0, 0, 0, 0)
        with tempfile.TemporaryDirectory(prefix="sexos-elf-") as tmp:
            p = Path(tmp) / "stripped"
            p.write_bytes(ehdr + b"\x90" * 100)
            res = bsb.parse_elf_sections_python(p)
            self.assertEqual(res.total_bytes, 164)
            self.assertEqual(res.file_bytes, 164)

    def test_invalid_elf_raises(self):
        with tempfile.TemporaryDirectory(prefix="sexos-elf-") as tmp:
            p = Path(tmp) / "not-an-elf"
            p.write_bytes(b"MZ" + b"\x00" * 128)
            with self.assertRaises(bsb.ElfParseError):
                bsb.parse_elf_sections_python(p)

    def test_parse_llvm_size_and_readelf_outputs(self):
        llvm_out = """
/tmp/sex-kernel  :
section              size                   addr
.text              758408   18446744071564165120
.rodata            158632   18446744071564926976
.eh_frame              96   18446744071565085608
.data             1485176   18446744071565086720
.bss              1789088   18446744071566573568
.comment              161                      0
Total             4191561
"""
        readelf_out = """
Section Headers:
  [Nr] Name              Type            Address          Off    Size   ES Flg Lk Inf Al
  [ 0]                   NULL            0000000000000000 000000 000000 00      0   0  0
  [ 1] .text             PROGBITS        ffffffff80100000 001000 0b9288 00  AX  0   0 16
  [ 2] .rodata           PROGBITS        ffffffff801ba000 0ba000 026ba8 00   A  0   0 16
  [ 3] .eh_frame         PROGBITS        ffffffff801e0c00 0e0c00 000060 00   A  0   0  8
  [ 4] .data             PROGBITS        ffffffff801e1000 0e1000 16a978 00  WA  0   0 16
  [ 5] .bss              NOBITS          ffffffff8034c000 24b9b8 1b4ca0 00  WA  0   0 16
  [ 6] .comment          PROGBITS        0000000000000000 24b9b8 0000a1 01  MS  0   0  1
"""
        p = Path("/tmp/sex-kernel")
        a = bsb.parse_size_sysv_output(llvm_out, p, "llvm-size")
        b = bsb.parse_readelf_sections_output(readelf_out, p, "readelf")
        self.assertEqual(a.text_bytes, 758408)
        self.assertEqual(a.rodata_bytes, 158632)
        self.assertEqual(a.data_bytes, 1485176)
        self.assertEqual(a.bss_bytes, 1789088)
        self.assertEqual(a.total_bytes, 2402216)
        self.assertEqual((a.text_bytes, a.rodata_bytes, a.data_bytes, a.bss_bytes, a.total_bytes),
                         (b.text_bytes, b.rodata_bytes, b.data_bytes, b.bss_bytes, b.total_bytes))


class BudgetEvaluationAndMarkdownTests(unittest.TestCase):
    def _sample_budget(self):
        return {
            "schema_version": 1,
            "default_regression_threshold_pct": 5.0,
            "categories": {
                "kernel": {"default_max_total_bytes": 4000000},
                "server": {"default_max_total_bytes": 1000000},
                "app": {"default_max_total_bytes": 500000},
            },
            "binaries": {
                "sex-kernel": {
                    "category": "kernel",
                    "max_text_bytes": 100000,
                    "max_total_bytes": 200000,
                    "baseline_total_bytes": 100000,
                },
                "sexdisplay": {
                    "category": "server",
                    "max_total_bytes": 500000,
                    "baseline_total_bytes": 200000,
                },
                "term": {
                    "category": "app",
                    "max_total_bytes": 100000,
                    "baseline_total_bytes": 80000,
                },
                "missing-app": {
                    "category": "app",
                    "max_total_bytes": 100000,
                },
            },
        }

    def test_pass_improved_regression_and_over_budget(self):
        budget = self._sample_budget()
        measured = {
            # OK: +3% within +5% threshold and under 200k cap
            "sex-kernel": bsb.BinarySizes("sex-kernel", "/k", "python-elf", 60000, 20000, 23000, 0, 0, 103000, 110000),
            # REGRESSION: +10% over baseline 200k, though under 500k cap
            "sexdisplay": bsb.BinarySizes("sexdisplay", "/d", "python-elf", 150000, 40000, 30000, 0, 0, 220000, 230000),
            # OVER_BUDGET: 120k > 100k cap
            "term": bsb.BinarySizes("term", "/t", "python-elf", 90000, 20000, 10000, 0, 0, 120000, 125000),
        }
        report = bsb.evaluate_budgets(budget, measured, threshold_pct=5.0)
        self.assertFalse(report["passed"])
        self.assertEqual(report["binaries"]["sex-kernel"]["status"], "OK")
        self.assertAlmostEqual(report["binaries"]["sex-kernel"]["delta_pct"], 3.0)
        self.assertEqual(report["binaries"]["sexdisplay"]["status"], "REGRESSION")
        self.assertAlmostEqual(report["binaries"]["sexdisplay"]["delta_pct"], 10.0)
        self.assertEqual(report["binaries"]["term"]["status"], "OVER_BUDGET")
        self.assertEqual(report["binaries"]["missing-app"]["status"], "MISSING")

        md = bsb.render_markdown(report)
        self.assertIn("SexOS ELF Binary Size & Bloat Budget Report", md)
        self.assertIn("Overall Gate:** **FAIL**", md)
        self.assertIn("`sex-kernel`", md)
        self.assertIn("**REGRESSION**", md)
        self.assertIn("**OVER BUDGET**", md)
        self.assertIn("*not built*", md)
        self.assertIn("## Violations", md)

    def test_improved_and_strict_missing(self):
        budget = self._sample_budget()
        measured = {
            "sex-kernel": bsb.BinarySizes("sex-kernel", "/k", "python-elf", 50000, 15000, 15000, 0, 0, 80000, 85000),
            "sexdisplay": bsb.BinarySizes("sexdisplay", "/d", "python-elf", 120000, 40000, 40000, 0, 0, 200000, 210000),
            "term": bsb.BinarySizes("term", "/t", "python-elf", 50000, 20000, 10000, 0, 0, 80000, 82000),
        }
        report = bsb.evaluate_budgets(budget, measured, threshold_pct=5.0, strict_missing=False)
        self.assertTrue(report["passed"])
        self.assertEqual(report["binaries"]["sex-kernel"]["status"], "IMPROVED")
        self.assertAlmostEqual(report["binaries"]["sex-kernel"]["delta_pct"], -20.0)

        strict = bsb.evaluate_budgets(budget, measured, threshold_pct=5.0, strict_missing=True)
        self.assertFalse(strict["passed"])

    def test_cli_end_to_end_and_compare_baseline(self):
        with tempfile.TemporaryDirectory(prefix="sexos-bsb-") as tmp:
            root = Path(tmp)
            bin_dir = root / "bin"
            bin_dir.mkdir()
            (bin_dir / "sex-kernel").write_bytes(
                build_synthetic_elf64([
                    (".text", 1, bsb.SHF_ALLOC | 0x4, 50000),
                    (".rodata", 1, bsb.SHF_ALLOC, 10000),
                    (".data", 1, bsb.SHF_ALLOC | 0x1, 5000),
                ])
            )
            budget_path = root / "budgets.json"
            budget_path.write_text(json.dumps({
                "schema_version": 1,
                "default_regression_threshold_pct": 5.0,
                "binaries": {
                    "sex-kernel": {
                        "category": "kernel",
                        "paths": ["bin/sex-kernel"],
                        "max_total_bytes": 100000,
                    }
                },
            }))

            base_json = root / "base.json"
            md_out = root / "report.md"
            rc = bsb.main([
                "--budget", str(budget_path),
                "--root", str(root),
                "--backend", "python",
                "--json-out", str(base_json),
                "--markdown-out", str(md_out),
                "--fail-on-regression",
            ])
            self.assertEqual(rc, 0)
            base_doc = json.loads(base_json.read_text())
            self.assertEqual(base_doc["binaries"]["sex-kernel"]["total_bytes"], 65000)
            self.assertIn("PASS", md_out.read_text())

            # Grow .text by +10% (50000 -> 57000, total 65000 -> 72000 = +10.77%)
            (bin_dir / "sex-kernel").write_bytes(
                build_synthetic_elf64([
                    (".text", 1, bsb.SHF_ALLOC | 0x4, 57000),
                    (".rodata", 1, bsb.SHF_ALLOC, 10000),
                    (".data", 1, bsb.SHF_ALLOC | 0x1, 5000),
                ])
            )
            rc_fail = bsb.main([
                "--budget", str(budget_path),
                "--root", str(root),
                "--backend", "python",
                "--compare-baseline", str(base_json),
                "--threshold-pct", "5.0",
                "--fail-on-regression",
            ])
            self.assertEqual(rc_fail, 1)

    def test_repo_budget_json_contract(self):
        cfg = json.loads((ROOT / "docs/perf/binary_budgets.json").read_text())
        self.assertEqual(cfg["schema_version"], 1)
        self.assertEqual(cfg["default_regression_threshold_pct"], 5.0)
        self.assertIn("sex-kernel", cfg["binaries"])
        self.assertIn("sexdisplay", cfg["binaries"])
        self.assertIn("term", cfg["binaries"])
        self.assertIn("pdf", cfg["binaries"])

    def test_expanded_manifest_covers_flagship_apps_and_core_servers(self):
        cfg = json.loads((ROOT / "docs/perf/binary_budgets.json").read_text())
        self.assertEqual(cfg["schema_version"], 1)
        binaries = cfg["binaries"]
        valid_categories = set(cfg["categories"].keys())
        self.assertEqual(valid_categories, {"kernel", "server", "app"})

        # Validate every entry adheres to schema v1 constraints.
        for name, spec in binaries.items():
            self.assertIn(spec["category"], valid_categories, f"{name}: invalid category")
            self.assertIsInstance(spec.get("paths"), list, f"{name}: paths must be a list")
            self.assertGreater(len(spec["paths"]), 0, f"{name}: paths must be non-empty")
            self.assertIsInstance(spec.get("max_total_bytes"), int, f"{name}: max_total_bytes must be int")
            self.assertGreater(spec["max_total_bytes"], 0, f"{name}: max_total_bytes must be > 0")
            self.assertTrue(spec.get("notes", "").strip(), f"{name}: notes must be non-empty")

        required_core_servers = {
            "sexdisplay",
            "sexfiles",
            "sexnet",
            "sexinput",
            "sexbell",
            "sext",
            "collar",
            "silk-shell",
            "silkbar",
            "linen",
            "sexdrive",
            "sexacpi",
            "sexusb",
            "sexstore",
        }
        for srv in required_core_servers:
            self.assertIn(srv, binaries, f"missing core server budget: {srv}")
            self.assertEqual(binaries[srv]["category"], "server")

        required_flagship_apps = {
            "kaleidoscope",
            "splicy",
            "polyamour",
            "moan",
            "play",
            "brootlite",
            "tether",
            "store",
            "term",
            "jot",
            "files",
            "settings",
            "pdf",
            "spreadeagle",
        }
        for app in required_flagship_apps:
            self.assertIn(app, binaries, f"missing flagship app budget: {app}")
            self.assertEqual(binaries[app]["category"], "app")

        # Post-Wave-19 font-dedup flagship apps must cap .rodata well below the
        # legacy ~8.75 MiB (9,172,552 B) static sex-font bundle size.
        static_font_bundle_bytes = 9_172_552
        for app in ("kaleidoscope", "splicy", "polyamour", "moan", "play", "brootlite", "tether", "store"):
            rodata_cap = binaries[app].get("max_rodata_bytes")
            self.assertIsInstance(rodata_cap, int, f"{app}: expected max_rodata_bytes cap")
            self.assertGreater(rodata_cap, 0)
            self.assertLess(rodata_cap, static_font_bundle_bytes)
            self.assertLessEqual(rodata_cap, binaries[app]["max_total_bytes"])

        # Smoke-check evaluate_budgets against the live manifest (empty measured set).
        report = bsb.evaluate_budgets(cfg, {}, strict_missing=False)
        self.assertTrue(report["passed"])
        self.assertEqual(report["summary"]["missing"], len(binaries))


if __name__ == "__main__":
    unittest.main()
