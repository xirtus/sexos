#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for the Real ELF64 Baseline Recorder & SharedFontPool Verifier."""
from __future__ import annotations

import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Sequence, Tuple
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = ROOT / "scripts"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import record_elf_baselines as reb


def build_synthetic_sfnt(magic: bytes = b"\x00\x01\x00\x00", num_tables: int = 8, first_tag: bytes = b"cmap") -> bytes:
    """Build a valid OpenType/TrueType SFNT offset table + table directory."""
    assert len(magic) == 4
    assert len(first_tag) == 4
    entry_selector = num_tables.bit_length() - 1
    search_range = (1 << entry_selector) * 16
    range_shift = num_tables * 16 - search_range
    header = magic + struct.pack(">HHHH", num_tables, search_range, entry_selector, range_shift)
    records = bytearray()
    for i in range(num_tables):
        tag = first_tag if i == 0 else f"t{i:03d}".encode("ascii")
        records.extend(tag + struct.pack(">III", 0x12345678, 12 + num_tables * 16, 64))
    return header + bytes(records)


def build_synthetic_elf64(
    sections: Sequence[Tuple[str, int, int, int]],
    *,
    endian: str = "<",
    payload: bytes = b"",
) -> bytes:
    """Build a valid minimal ELF64 binary with custom section headers and optional raw payload."""
    ei_data = reb.ELFDATA2LSB if endian == "<" else reb.ELFDATA2MSB
    strtab = bytearray(b"\x00")
    name_offsets = []
    all_sections = list(sections) + [(".shstrtab", 3, 0, 0)]
    for name, _, _, _ in all_sections:
        name_offsets.append(len(strtab))
        strtab.extend(name.encode("utf-8") + b"\x00")

    payload_off = 64
    shstrtab_off = payload_off + len(payload)
    shstrtab_size = len(strtab)
    pad_len = (8 - ((shstrtab_off + shstrtab_size) % 8)) % 8
    shoff = shstrtab_off + shstrtab_size + pad_len

    shnum = 1 + len(all_sections)
    shstrndx = shnum - 1

    e_ident = bytearray(16)
    e_ident[0:4] = reb.ELF_MAGIC
    e_ident[4] = reb.ELFCLASS64
    e_ident[5] = ei_data
    e_ident[6] = 1
    ehdr = bytes(e_ident) + struct.pack(
        f"{endian}HHIQQQIHHHHHH",
        2,         # ET_EXEC
        62,        # EM_X86_64
        1,         # EV_CURRENT
        0x400000,  # e_entry
        0,         # e_phoff
        shoff,     # e_shoff
        0,         # e_flags
        64,        # e_ehsize
        0,         # e_phentsize
        0,         # e_phnum
        64,        # e_shentsize
        shnum,     # e_shnum
        shstrndx,  # e_shstrndx
    )
    assert len(ehdr) == 64

    sh_fmt = f"{endian}IIQQQQIIQQ"
    sh_table = bytearray()
    sh_table.extend(struct.pack(sh_fmt, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0))
    for idx, (name, sh_type, sh_flags, sh_size) in enumerate(all_sections):
        if name == ".shstrtab":
            off = shstrtab_off
            sz = shstrtab_size
        else:
            off = payload_off if payload else 0
            sz = sh_size
        sh_table.extend(
            struct.pack(
                sh_fmt,
                name_offsets[idx],
                sh_type,
                sh_flags,
                0x401000 if (sh_flags & reb.SHF_ALLOC) else 0,
                off,
                sz,
                0,
                0,
                16,
                0,
            )
        )

    return ehdr + payload + bytes(strtab) + (b"\x00" * pad_len) + bytes(sh_table)


class Elf64ParserTests(unittest.TestCase):
    def test_parse_elf64_little_and_big_endian(self):
        secs = [
            (".text", 1, reb.SHF_ALLOC | 0x4, 16384),
            (".text.startup", 1, reb.SHF_ALLOC | 0x4, 1024),
            (".rodata", 1, reb.SHF_ALLOC, 4096),
            (".rodata.str1.1", 1, reb.SHF_ALLOC, 256),
            (".data", 1, reb.SHF_ALLOC | 0x1, 2048),
            (".sdata", 1, reb.SHF_ALLOC | 0x1, 512),
            (".bss", reb.SHT_NOBITS, reb.SHF_ALLOC | 0x1, 8192),
            (".eh_frame", 1, reb.SHF_ALLOC, 384),
            (".comment", 1, 0, 96),
        ]
        with tempfile.TemporaryDirectory(prefix="sexos-w29-elf-") as tmp:
            for label, endian in (("le", "<"), ("be", ">")):
                p = Path(tmp) / f"server-{label}"
                blob = build_synthetic_elf64(secs, endian=endian)
                p.write_bytes(blob)

                res = reb.parse_elf64_sections(p)
                self.assertEqual(res.text, 17408)
                self.assertEqual(res.rodata, 4352)
                self.assertEqual(res.data, 2560)
                self.assertEqual(res.bss, 8192)
                self.assertEqual(res.other_alloc, 384)
                self.assertEqual(res.total_loaded, 17408 + 4352 + 2560)
                self.assertEqual(res.file_size, len(blob))
                self.assertFalse(res.has_embedded_ttf_magic)
                self.assertEqual(res.embedded_ttf_matches, [])

    def test_parse_sectionless_elf64(self):
        e_ident = bytearray(16)
        e_ident[0:4] = reb.ELF_MAGIC
        e_ident[4] = reb.ELFCLASS64
        e_ident[5] = reb.ELFDATA2LSB
        e_ident[6] = 1
        ehdr = bytes(e_ident) + struct.pack("<HHIQQQIHHHHHH", 2, 62, 1, 0, 0, 0, 0, 64, 0, 0, 0, 0, 0)
        with tempfile.TemporaryDirectory(prefix="sexos-w29-elf-") as tmp:
            p = Path(tmp) / "stripped"
            p.write_bytes(ehdr + b"\x90" * 128)
            res = reb.parse_elf64_sections(p)
            self.assertEqual(res.text, 0)
            self.assertEqual(res.rodata, 0)
            self.assertEqual(res.data, 0)
            self.assertEqual(res.bss, 0)
            self.assertEqual(res.file_size, 192)
            self.assertFalse(res.has_embedded_ttf_magic)

    def test_invalid_inputs_raise(self):
        with tempfile.TemporaryDirectory(prefix="sexos-w29-elf-") as tmp:
            missing = Path(tmp) / "missing"
            with self.assertRaises(FileNotFoundError):
                reb.parse_elf64_sections(missing)

            bad_magic = Path(tmp) / "bad-magic"
            bad_magic.write_bytes(b"NOT_ELF" + b"\x00" * 100)
            with self.assertRaises(reb.Elf64ParseError):
                reb.parse_elf64_sections(bad_magic)

            elf32 = Path(tmp) / "elf32"
            e_ident = bytearray(64)
            e_ident[0:4] = reb.ELF_MAGIC
            e_ident[4] = 1  # ELFCLASS32
            e_ident[5] = reb.ELFDATA2LSB
            elf32.write_bytes(bytes(e_ident))
            with self.assertRaises(reb.Elf64ParseError):
                reb.parse_elf64_sections(elf32)


class EmbeddedTtfDetectorTests(unittest.TestCase):
    def test_detects_truetype_and_opentype_sfnt(self):
        ttf_blob = build_synthetic_sfnt(b"\x00\x01\x00\x00", num_tables=12, first_tag=b"OS/2")
        otf_blob = build_synthetic_sfnt(b"OTTO", num_tables=10, first_tag=b"CFF ")

        with tempfile.TemporaryDirectory(prefix="sexos-w29-ttf-") as tmp:
            p_ttf = Path(tmp) / "with-ttf"
            p_ttf.write_bytes(
                build_synthetic_elf64(
                    [(".text", 1, reb.SHF_ALLOC | 0x4, 1024), (".rodata", 1, reb.SHF_ALLOC, len(ttf_blob))],
                    payload=b"\xaa\xbb" + ttf_blob + b"\xcc",
                )
            )
            res_ttf = reb.parse_elf64_sections(p_ttf)
            self.assertTrue(res_ttf.has_embedded_ttf_magic)
            self.assertEqual(len(res_ttf.embedded_ttf_matches), 1)
            self.assertEqual(res_ttf.embedded_ttf_matches[0]["magic"], "0x00010000")
            self.assertEqual(res_ttf.embedded_ttf_matches[0]["num_tables"], 12)
            self.assertEqual(res_ttf.embedded_ttf_matches[0]["first_tag"], "OS/2")

            p_otf = Path(tmp) / "with-otf"
            p_otf.write_bytes(
                build_synthetic_elf64(
                    [(".text", 1, reb.SHF_ALLOC | 0x4, 1024), (".rodata", 1, reb.SHF_ALLOC, len(otf_blob))],
                    payload=otf_blob,
                )
            )
            res_otf = reb.parse_elf64_sections(p_otf)
            self.assertTrue(res_otf.has_embedded_ttf_magic)
            self.assertEqual(len(res_otf.embedded_ttf_matches), 1)
            self.assertEqual(res_otf.embedded_ttf_matches[0]["magic"], "OTTO")
            self.assertEqual(res_otf.embedded_ttf_matches[0]["first_tag"], "CFF ")

    def test_ignores_random_false_positive_magic_bytes(self):
        # Raw magic followed by invalid SFNT searchRange/entrySelector/rangeShift must not trigger.
        bogus = (
            b"\x00\x01\x00\x00" + struct.pack(">HHHH", 12, 999, 99, 999) + b"head" + b"\x00" * 256
            + b"OTTO" + struct.pack(">HHHH", 2, 32, 1, 0) + b"CFF " + b"\x00" * 128
        )
        self.assertEqual(reb.detect_embedded_ttf_magic(bogus), [])


class BudgetEvaluationAndReportTests(unittest.TestCase):
    def _sample_budgets(self):
        return {
            "schema_version": 1,
            "categories": {
                "server": {"default_max_total_bytes": 2_000_000},
                "app": {"default_max_total_bytes": 4_000_000},
            },
            "binaries": {
                "sexbell": {
                    "category": "server",
                    "paths": ["target/x86_64-sex/release/sexbell"],
                    "max_total_bytes": 1_000_000,
                    "notes": "Notification daemon",
                },
                "tether": {
                    "category": "app",
                    "paths": ["target/x86_64-sex-app/release/tether"],
                    "max_rodata_bytes": 500_000,
                    "max_total_bytes": 2_000_000,
                    "notes": "SharedFontPool client",
                },
                "unbuilt": {
                    "category": "app",
                    "paths": ["target/x86_64-sex-app/release/unbuilt"],
                    "max_total_bytes": 1_000_000,
                    "notes": "Not built in test",
                },
            },
        }

    def test_pass_fail_and_margin_calculations(self):
        budgets = self._sample_budgets()
        measured = {
            "sexbell": reb.Elf64SectionReport(
                name="sexbell",
                path="/repo/target/x86_64-sex/release/sexbell",
                text=100_000,
                rodata=50_000,
                data=10_000,
                bss=4_000,
                other_alloc=1_000,
                total_loaded=160_000,
                file_size=250_000,
                has_embedded_ttf_magic=False,
                embedded_ttf_matches=[],
                section_count=12,
            ),
            "tether": reb.Elf64SectionReport(
                name="tether",
                path="/repo/target/x86_64-sex-app/release/tether",
                text=800_000,
                rodata=600_000,  # exceeds max_rodata_bytes (500,000)
                data=50_000,
                bss=16_000,
                other_alloc=2_000,
                total_loaded=1_450_000,
                file_size=2_500_000,  # exceeds max_total_bytes (2,000,000)
                has_embedded_ttf_magic=True,
                embedded_ttf_matches=[{"offset": 128, "magic": "OTTO", "num_tables": 8, "first_tag": "CFF "}],
                section_count=15,
            ),
        }

        report = reb.evaluate_baselines(budgets, measured, root=Path("/repo"))
        self.assertFalse(report["summary"]["all_passed"])
        self.assertFalse(report["summary"]["all_font_pool_clean"])
        self.assertEqual(report["summary"]["pass_count"], 1)
        self.assertEqual(report["summary"]["fail_count"], 1)
        self.assertEqual(report["summary"]["embedded_ttf_count"], 1)
        self.assertEqual(report["unmeasured_budgeted_binaries"], ["unbuilt"])

        bell = report["binaries"]["sexbell"]
        self.assertEqual(bell["status"], "PASS")
        self.assertEqual(bell["margin_bytes"], 750_000)
        self.assertAlmostEqual(bell["margin_pct"], 75.0)
        self.assertTrue(bell["shared_font_pool_clean"])
        self.assertEqual(bell["target"], "x86_64-sex.json")

        tether = report["binaries"]["tether"]
        self.assertEqual(tether["status"], "FAIL")
        self.assertEqual(tether["margin_bytes"], -500_000)
        self.assertAlmostEqual(tether["margin_pct"], -25.0)
        self.assertFalse(tether["shared_font_pool_clean"])
        self.assertEqual(tether["target"], "x86_64-sex-app.json")
        self.assertEqual(len(tether["violations"]), 3)

        md = reb.render_markdown_report(report)
        self.assertIn("# SexOS Real ELF64 Binary Baselines (Wave 29)", md)
        self.assertIn("**FAIL**", md)
        self.assertIn("`sexbell`", md)
        self.assertIn("`tether`", md)
        self.assertIn("FOUND", md)
        self.assertIn("## Violations", md)
        self.assertIn("`unbuilt`", md)

    def test_cli_scan_dir_and_outputs(self):
        with tempfile.TemporaryDirectory(prefix="sexos-w29-cli-") as tmp:
            root = Path(tmp)
            scan_dir = root / "target/x86_64-sex/release"
            scan_dir.mkdir(parents=True)
            (scan_dir / "sexbell").write_bytes(
                build_synthetic_elf64(
                    [
                        (".text", 1, reb.SHF_ALLOC | 0x4, 32768),
                        (".rodata", 1, reb.SHF_ALLOC, 8192),
                        (".data", 1, reb.SHF_ALLOC | 0x1, 4096),
                        (".bss", reb.SHT_NOBITS, reb.SHF_ALLOC | 0x1, 2048),
                    ]
                )
            )
            budgets_path = root / "budgets.json"
            budgets_path.write_text(json.dumps(self._sample_budgets()))
            json_out = root / "out/baselines.json"
            md_out = root / "out/BASELINES.md"

            rc = reb.main(
                [
                    "--root", str(root),
                    "--scan-dir", str(scan_dir),
                    "--budgets", str(budgets_path),
                    "--json-out", str(json_out),
                    "--markdown-out", str(md_out),
                    "--fail-on-budget",
                ]
            )
            self.assertEqual(rc, 0)
            doc = json.loads(json_out.read_text())
            self.assertTrue(doc["summary"]["all_passed"])
            self.assertTrue(doc["summary"]["all_font_pool_clean"])
            self.assertEqual(doc["binaries"]["sexbell"]["text_bytes"], 32768)
            self.assertEqual(doc["binaries"]["sexbell"]["bss_bytes"], 2048)

            md_text = md_out.read_text()
            self.assertIn("VERIFIED CLEAN", md_text)
            self.assertIn("**PASS**", md_text)

            # Now write a binary with embedded TTF magic and assert --fail-on-budget returns 1.
            (scan_dir / "sexbell").write_bytes(
                build_synthetic_elf64(
                    [(".text", 1, reb.SHF_ALLOC | 0x4, 4096)],
                    payload=build_synthetic_sfnt(b"\x00\x01\x00\x00", num_tables=6, first_tag=b"head"),
                )
            )
            rc_fail = reb.main(
                [
                    "--root", str(root),
                    "--scan-dir", str(scan_dir),
                    "--budgets", str(budgets_path),
                    "--json-out", str(json_out),
                    "--markdown-out", str(md_out),
                    "--fail-on-budget",
                ]
            )
            self.assertEqual(rc_fail, 1)

    def test_authorized_font_pool_host_passes_with_sfnt(self):
        budgets = {
            "schema_version": 1,
            "categories": {"server": {"default_max_total_bytes": 10_485_760}},
            "binaries": {
                "sexdisplay": {
                    "category": "server",
                    "paths": ["target/x86_64-sex/release/sexdisplay"],
                    "max_total_bytes": 10_485_760,
                    "notes": "Compositor server",
                }
            },
        }
        measured = {
            "sexdisplay": reb.Elf64SectionReport(
                name="sexdisplay",
                path="/repo/target/x86_64-sex/release/sexdisplay",
                text=800_000,
                rodata=6_500_000,
                data=1_900_000,
                bss=6_000_000,
                other_alloc=60_000,
                total_loaded=9_200_000,
                file_size=9_500_000,
                has_embedded_ttf_magic=True,
                embedded_ttf_matches=[{"offset": 100, "magic": "0x00010000", "num_tables": 18, "first_tag": "GDEF"}],
                section_count=20,
            )
        }
        report = reb.evaluate_baselines(budgets, measured, root=Path("/repo"))
        self.assertTrue(report["summary"]["all_passed"])
        self.assertTrue(report["summary"]["all_font_pool_clean"])
        self.assertEqual(report["summary"]["font_pool_host_count"], 1)
        self.assertEqual(report["binaries"]["sexdisplay"]["font_pool_role"], "host")
        self.assertEqual(report["binaries"]["sexdisplay"]["status"], "PASS")
        md = reb.render_markdown_report(report)
        self.assertIn("host (1 SFNT)", md)

    def test_live_w29_baselines_artifact_contract(self):
        json_path = ROOT / "docs/perf/elf_baselines_w29.json"
        md_path = ROOT / "docs/perf/ELF_BASELINES_W29.md"
        self.assertTrue(json_path.is_file(), "docs/perf/elf_baselines_w29.json must exist")
        self.assertTrue(md_path.is_file(), "docs/perf/ELF_BASELINES_W29.md must exist")
        doc = json.loads(json_path.read_text())
        self.assertEqual(doc["schema_version"], 1)
        self.assertEqual(doc["wave"], "W29-L1")
        self.assertGreaterEqual(doc["summary"]["measured_count"], 4)
        self.assertTrue(doc["summary"]["all_passed"])
        self.assertTrue(doc["summary"]["all_font_pool_clean"])
        self.assertEqual(doc["summary"]["embedded_ttf_count"], 0)
        for name, row in doc["binaries"].items():
            self.assertGreater(row["text_bytes"], 0, f"{name}: expected non-zero .text")
            self.assertGreater(row["file_size_bytes"], 0, f"{name}: expected non-zero file_size")
            self.assertEqual(row["status"], "PASS", f"{name}: expected PASS")


class AllBudgetedModeTests(unittest.TestCase):
    def test_resolve_all_31_budgeted_targets_and_ordering(self):
        budgets = json.loads((ROOT / "docs/perf/binary_budgets.json").read_text())
        specs = reb.resolve_budgeted_build_targets(budgets)
        self.assertEqual(len(specs), len(budgets["binaries"]))
        self.assertEqual(len(specs), 31)
        self.assertEqual({s.name for s in specs}, set(budgets["binaries"].keys()))

        # Kernel must be first, followed by x86_64-sex.json, x86_64-sex-app.json, x86_64-sex-std.json.
        self.assertEqual(specs[0].name, "sex-kernel")
        self.assertTrue(specs[0].is_kernel)
        ranks = [reb._target_sort_key(s)[0] for s in specs]
        self.assertEqual(ranks, sorted(ranks))

        by_name = {s.name: s for s in specs}
        self.assertEqual(by_name["collar"].features, ("ring3",))
        self.assertTrue(by_name["collar"].pass_target_dir)
        self.assertFalse(by_name["collar"].use_locked)
        self.assertEqual(by_name["play"].artifact_relpath, "target/x86_64-sex-app/release/qupid")
        self.assertEqual(by_name["kaleidoscope"].target_json, "x86_64-sex.json")
        self.assertEqual(by_name["pdf"].target_json, "x86_64-sex-std.json")
        self.assertEqual(by_name["spreadeagle"].profile, "lean")
        self.assertEqual(by_name["polyamour"].profile, "lean-fast")

    def test_resolve_synthesizes_fallback_for_unknown_budgeted_binaries(self):
        synthetic_budgets = {
            "binaries": {
                "custom-srv": {
                    "category": "server",
                    "paths": ["target/x86_64-sex/release/custom-srv"],
                },
                "custom-app": {
                    "category": "app",
                    "paths": ["target/x86_64-sex-app/release/custom-app"],
                },
                "custom-std": {
                    "category": "app",
                    "paths": ["target/x86_64-sex-std/release/custom-std"],
                },
            }
        }
        specs = {s.name: s for s in reb.resolve_budgeted_build_targets(synthetic_budgets)}
        self.assertEqual(specs["custom-srv"].target_json, "x86_64-sex.json")
        self.assertEqual(specs["custom-srv"].manifest_path, "servers/custom-srv/Cargo.toml")
        self.assertEqual(specs["custom-app"].target_json, "x86_64-sex-app.json")
        self.assertEqual(specs["custom-app"].manifest_path, "apps/custom-app/Cargo.toml")
        self.assertEqual(specs["custom-std"].target_json, "x86_64-sex-std.json")
        self.assertEqual(specs["custom-std"].build_std, "std,panic_abort")

    def test_cli_all_budgeted_non_fatal_summary_and_wave_report(self):
        budgets = {
            "schema_version": 1,
            "categories": {
                "server": {"default_max_total_bytes": 2_000_000},
                "app": {"default_max_total_bytes": 4_000_000},
            },
            "binaries": {
                "sexbell": {
                    "category": "server",
                    "paths": ["target/x86_64-sex/release/sexbell"],
                    "max_total_bytes": 1_000_000,
                },
                "sexfiles": {
                    "category": "server",
                    "paths": ["target/x86_64-sex/release/sexfiles"],
                    "max_total_bytes": 4_000_000,
                },
                "spreadeagle": {
                    "category": "app",
                    "paths": ["target/x86_64-sex-std/lean/spreadeagle"],
                    "max_total_bytes": 16_000_000,
                },
            },
        }
        with tempfile.TemporaryDirectory(prefix="sexos-w37-all-") as tmp:
            root = Path(tmp)
            budgets_path = root / "budgets.json"
            budgets_path.write_text(json.dumps(budgets))
            json_out = root / "out/w37.json"
            md_out = root / "out/W37.md"

            def fake_build(spec, repo_root, *, timeout_sec=None):
                if spec.name == "sexbell":
                    out = repo_root / spec.artifact_relpath
                    out.parent.mkdir(parents=True, exist_ok=True)
                    out.write_bytes(
                        build_synthetic_elf64(
                            [
                                (".text", 1, reb.SHF_ALLOC | 0x4, 16384),
                                (".rodata", 1, reb.SHF_ALLOC, 4096),
                                (".data", 1, reb.SHF_ALLOC | 0x1, 1024),
                            ]
                        )
                    )
                    return out, 1.25
                if spec.name == "sexfiles":
                    raise RuntimeError("cargo build failed for sexfiles (rc=101):\ncompile error")
                raise reb.BuildTimeoutError("cargo build timed out for spreadeagle after 30.00s")

            with mock.patch.object(reb, "build_release_target", side_effect=fake_build):
                rc = reb.main(
                    [
                        "--all-budgeted",
                        "--timeout", "30",
                        "--wave", "W37-L1",
                        "--root", str(root),
                        "--budgets", str(budgets_path),
                        "--json-out", str(json_out),
                        "--markdown-out", str(md_out),
                        "--fail-on-budget",
                    ]
                )

            self.assertEqual(rc, 0)
            doc = json.loads(json_out.read_text())
            self.assertEqual(doc["wave"], "W37-L1")
            self.assertEqual(doc["summary"]["measured_count"], 1)
            self.assertEqual(doc["summary"]["budgeted_total_count"], 3)
            self.assertEqual(doc["build_summary"]["attempted_count"], 3)
            self.assertEqual(doc["build_summary"]["built_count"], 1)
            self.assertEqual(doc["build_summary"]["failed_count"], 1)
            self.assertEqual(doc["build_summary"]["timeout_count"], 1)
            self.assertEqual(doc["build_attempts"]["sexbell"]["status"], "built")
            self.assertEqual(doc["build_attempts"]["sexfiles"]["status"], "failed")
            self.assertEqual(doc["build_attempts"]["spreadeagle"]["status"], "timeout")

            md_text = md_out.read_text()
            self.assertIn("# SexOS Real ELF64 Binary Baselines (Wave 37)", md_text)
            self.assertIn("## Build Status Summary", md_text)
            self.assertIn("`sexfiles`", md_text)
            self.assertIn("`spreadeagle`", md_text)

    def test_live_w37_baselines_artifact_contract(self):
        json_path = ROOT / "docs/perf/elf_baselines_w37.json"
        md_path = ROOT / "docs/perf/ELF_BASELINES_W37.md"
        self.assertTrue(json_path.is_file(), "docs/perf/elf_baselines_w37.json must exist")
        self.assertTrue(md_path.is_file(), "docs/perf/ELF_BASELINES_W37.md must exist")
        doc = json.loads(json_path.read_text())
        self.assertEqual(doc["schema_version"], 1)
        self.assertEqual(doc["wave"], "W37-L1")
        self.assertEqual(doc["summary"]["budgeted_total_count"], 31)
        self.assertGreaterEqual(doc["summary"]["measured_count"], 20)
        self.assertEqual(doc["build_summary"]["attempted_count"], 31)
        self.assertIn("sex-kernel", doc["binaries"])
        self.assertEqual(doc["binaries"]["sex-kernel"]["status"], "PASS")
        for name, row in doc["binaries"].items():
            self.assertGreater(row["text_bytes"], 0, f"{name}: expected non-zero .text")
            self.assertGreater(row["file_size_bytes"], 0, f"{name}: expected non-zero file_size")


if __name__ == "__main__":
    unittest.main()
