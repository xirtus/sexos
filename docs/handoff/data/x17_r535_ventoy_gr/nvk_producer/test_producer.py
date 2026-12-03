#!/usr/bin/env python3

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

from decode import MAPPING_SCAN_LIMIT, Mappings, export, join_kernel, read_records, validate
from prepare_mesa import EDITS, HERE, NVK, prepare
sys.path.insert(0, str(HERE.parent))
from test_extract_exec import event, ring_snapshot, snapshot


C_FIXTURE = r'''
#include "nvk_oracle_capture.h"
#include <errno.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char **argv)
{
   if (argc != 2)
      return 1;
   const char *mode = argv[1];
   uint32_t blob[64] = {0x20010000, 0xc797};
   uint64_t id = NVK_ORACLE(BIND, NULL, 0, 7, 1, 0, 0);
   NVK_ORACLE(BIND_OP, NULL, 0, id, 0, 0, 4, 42, 0x400000, 0x4000, 0x1000);
   NVK_ORACLE(BIND_RESULT, NULL, 0, id, 0);
   NVK_ORACLE(CHANNEL, NULL, 0, 7, 24, 0xf);
   NVK_ORACLE(ROOT, blob, 32, 0x401000);
   NVK_ORACLE(PROGRAM, blob, 64, 0x402080, 5, 0x402000);
   NVK_ORACLE(HEADER, blob, 128, 0x402000, 5);
   NVK_ORACLE(QMD, blob, sizeof(blob), 0x400400, 0x402080, 0x401000, 1, 1, 1, 0xc7c0);
   NVK_ORACLE(MME, blob, 12, 8, 12, 0xc797);
   const int graphics = getenv("NVK_ORACLE_WORKLOAD") &&
      strcmp(getenv("NVK_ORACLE_WORKLOAD"), "graphics") == 0;
   uint8_t raw_page[4096] = {0};
   if (graphics) {
      NVK_ORACLE(TARGET_OWNER, NULL, 0, 0x403000, 42, 0x4000,
                 0x10000, 1, 0x1234);
      if (getenv("RAW_MAP_DENIED"))
         NVK_ORACLE(TARGET_RAW_UNAVAILABLE, NULL, 0,
                    0x403000, 0, 42, 0x4000, 0x10000, 13);
      else
         NVK_ORACLE(TARGET_RAW, raw_page, sizeof(raw_page),
                    0x403000, 0, 42, 0x4000, 0x10000);
   }
   NVK_ORACLE(TARGET, NULL, 0, 0x403000, 0, 0xd5, 4, 4, 128, 1, 1);
   id = NVK_ORACLE(EXEC, NULL, 0, 7, 24, 1, 0, 1);
   if (strcmp(mode, "budget") == 0)
      NVK_ORACLE(PUSH, blob, 64 * 1024 * 1024u, id, 0, 0x400000, 8, 0);
   if (strcmp(mode, "hole") == 0)
      NVK_ORACLE(PUSH, NULL, 0, id, 0, 0x400000, 8, 1);
   else
      NVK_ORACLE(PUSH, blob, 8, id, 0, 0x400000, 8, 0);
   errno = ENODEV;
   NVK_ORACLE(EXEC_RESULT, NULL, 0, id, strcmp(mode, "ioctl-fail") == 0 ? 1 : 0);
   if (graphics)
      NVK_ORACLE(TARGET_RAW, raw_page, sizeof(raw_page),
                 0x403000, 1, 42, 0x4000, 0x10000);
   if (errno != ENODEV)
      return 4;
   if (strcmp(mode, "early-exit") == 0)
      _Exit(0);
   return 0;
}
'''


class MappingBoundTests(unittest.TestCase):
    def test_disjoint_binds_stop_before_quadratic_replay(self):
        mappings = Mappings()
        index = 0
        with self.assertRaisesRegex(ValueError, "mapping scan work limit"):
            while index < MAPPING_SCAN_LIMIT:
                mappings.change({"va": index * 4096, "bytes": 4096, "op": 0,
                                 "bo": index + 1, "bo_offset": 0, "flags": 0, "seq": index})
                index += 1
        self.assertLess(index, 1500)


class FixtureTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        source = self.root / "fixture.c"
        source.write_text(C_FIXTURE)
        self.binary = self.root / "fixture"
        subprocess.run([os.environ.get("CC", "cc"), "-std=c11", "-Wall", "-Wextra",
                        "-Werror", "-pthread", "-I", str(HERE), str(source),
                        str(HERE / "nvk_oracle_capture.c"), "-o", str(self.binary)], check=True)

    def test_compute_phase_requires_pinned_stack_before_arming(self):
        output = self.root / "compute"
        env = dict(os.environ, NVK_ORACLE_WORKLOAD="compute",
                   NVK_ORACLE_SHADER_PATH=str(HERE / "workloads" / "compute_add_one.spv"))
        for key in ("NVK_ORACLE_ICD_PATH", "NVK_ORACLE_MANIFEST_PATH",
                    "NVK_ORACLE_MODULE_PATH", "NVK_ORACLE_GSP_PATH"):
            env.pop(key, None)
        run = subprocess.run([str(HERE / "run_phase.sh"), str(output),
                              str(self.binary)], env=env, capture_output=True, text=True)
        self.assertEqual(run.returncode, 2)
        self.assertIn("requires ICD, manifest, Nouveau module and GSP paths", run.stderr)
        self.assertFalse(output.exists())

    def run_fixture(self, mode, opt_in=True):
        capture = self.root / "capture.bin"
        env = os.environ.copy()
        env.pop("NVK_ORACLE_CAPTURE", None)
        if opt_in:
            env["NVK_ORACLE_CAPTURE"] = str(capture)
        result = subprocess.run([str(self.binary), mode], env=env, capture_output=True)
        return capture, result

    def test_exports_raw_blobs_checksums_and_va_to_gem_joins(self):
        capture, result = self.run_fixture("ok")
        self.assertEqual(result.returncode, 0)
        output = self.root / "manifest"
        manifest = export(capture, output)
        self.assertEqual(manifest["drm_fd"], 7)
        rows = {row["kind"]: row for row in manifest["records"]}
        self.assertEqual(rows["push"]["gem"], {"handle": 42, "offset": 0x1000, "bind_flags": 4, "bind_op_seq": 2})
        self.assertEqual(rows["qmd"]["gem"]["offset"], 0x1400)
        self.assertEqual(rows["target"]["gem"]["offset"], 0x4000)
        self.assertEqual(rows["qmd"]["program_va"], rows["program"]["va"])
        self.assertEqual(rows["program"]["entry_va"], rows["header"]["va"])
        self.assertEqual(rows["exec"]["channel"], rows["channel"]["channel"])
        self.assertEqual(rows["push"]["sha256"],
                         hashlib.sha256(bytes.fromhex("0000012097c70000")).hexdigest())
        for line in (output / "SHA256SUMS").read_text().splitlines():
            digest, name = line.split("  ")
            self.assertEqual(digest, hashlib.sha256((output / name).read_bytes()).hexdigest())
        with self.assertRaisesRegex(ValueError, "refusing"):
            export(capture, output)

    @unittest.skipUnless(shutil.which("sha256sum"), "phase runner needs GNU sha256sum")
    def test_phase_runner_freezes_and_joins_all_three_streams(self):
        for name in ("nouveau_r535_exec_arm_v1", "nouveau_r535_gpfifo_arm_v7"):
            (self.root / name).touch()
        rows = [event(1, 41, 1, index=1), event(2, 41, 2, index=1),
                event(3, 41, 3, va=0x400000, length=8),
                event(4, 41, 4, index=3), event(5, 41, 6, index=3),
                event(7, 41, 7, index=3), event(8, 41, 5)]
        (self.root / "nouveau_r535_exec_v1").write_bytes(snapshot(rows))
        (self.root / "nouveau_r535_gpfifo_v7").write_bytes(
            ring_snapshot([(6, 0x400000, 8, 0, 1)]))
        env = dict(os.environ, NVK_ORACLE_DEBUGFS=str(self.root))
        runner = HERE / "run_phase.sh"
        output = self.root / "phase"
        run = subprocess.run([str(runner), str(output), str(self.binary), "ok"],
                             env=env, capture_output=True, text=True)
        self.assertEqual(run.returncode, 0, run.stderr)
        manifest = json.loads((output / "producer-export/manifest.json").read_text())
        self.assertEqual(manifest["kernel_join"][0]["ring_records"], [0])
        self.assertEqual((output / "workload.exit").read_text().strip(), "0")
        self.assertEqual((self.root / "nouveau_r535_exec_arm_v1").read_text().strip(), "0")
        self.assertEqual((self.root / "nouveau_r535_gpfifo_arm_v7").read_text().strip(), "0")
        wrapper = self.root / "fixture_with_readback.py"
        wrapper.write_text("""import os, pathlib, subprocess, sys
out = pathlib.Path(os.environ['X17_ORACLE_OUTPUT'])
out.joinpath('initial.bin').write_bytes(bytes(4096))
out.joinpath('readback.bin').write_bytes(bytes(4096))
out.joinpath('pixels.bin').write_bytes(bytes(63 if os.environ.get('BAD_PIXELS') else 64))
if not os.environ.get('MISS_VA_WITNESS'):
    out.joinpath('readback-witness.bin').write_bytes(bytes(4128))
vertex = pathlib.Path(os.environ['NVK_ORACLE_VERTEX_SHADER']).read_bytes()
if os.environ.get('BAD_SHADER'):
    vertex = vertex[:-1] + bytes([vertex[-1] ^ 1])
out.joinpath('vertex_used.spv').write_bytes(vertex)
out.joinpath('fragment_used.spv').write_bytes(pathlib.Path(os.environ['NVK_ORACLE_FRAGMENT_SHADER']).read_bytes())
subprocess.run([sys.argv[1], 'ok'], check=True)
""")
        shader_dir = HERE / "workloads"
        graphics = self.root / "phase_graphics"
        graphics_env = dict(env,
            NVK_ORACLE_WORKLOAD="graphics",
            NVK_ORACLE_VERTEX_SHADER=str(shader_dir / "offscreen_triangle.vert.spv"),
            NVK_ORACLE_FRAGMENT_SHADER=str(shader_dir / "offscreen_triangle.frag.spv"))
        run = subprocess.run([str(runner), str(graphics), sys.executable,
                              str(wrapper), str(self.binary)], env=graphics_env,
                             capture_output=True, text=True)
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("pixels.bin", (graphics / "workload.sha256").read_text())
        self.assertIn("readback-witness.bin", (graphics / "workload.sha256").read_text())
        self.assertIn("vertex.spv", (graphics / "shader.sha256").read_text())
        self.assertIn("fragment.spv", (graphics / "shader.sha256").read_text())
        self.assertIn("vertex_used.spv", (graphics / "used_shader.sha256").read_text())
        denied = self.root / "phase_graphics_map_denied"
        run = subprocess.run([str(runner), str(denied), sys.executable,
                              str(wrapper), str(self.binary)],
                             env=dict(graphics_env, RAW_MAP_DENIED="1"),
                             capture_output=True, text=True)
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("CPU map unavailable", run.stderr)
        self.assertTrue((denied / "producer.bin").exists())
        self.assertFalse((denied / "producer-export").exists())
        short = self.root / "phase_short_pixels"
        run = subprocess.run([str(runner), str(short), sys.executable,
                              str(wrapper), str(self.binary)],
                             env=dict(graphics_env, BAD_PIXELS="1"),
                             capture_output=True, text=True)
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("not 64 bytes", run.stderr)
        self.assertTrue((short / "producer.bin").exists())
        self.assertFalse((short / "producer-export").exists())
        missing = self.root / "phase_without_address_witness"
        run = subprocess.run([str(runner), str(missing), sys.executable,
                              str(wrapper), str(self.binary)],
                             env=dict(graphics_env, MISS_VA_WITNESS="1"),
                             capture_output=True, text=True)
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("readback VA witness is missing or malformed", run.stderr)
        self.assertTrue((missing / "producer.bin").exists())
        self.assertFalse((missing / "producer-export").exists())
        altered = self.root / "phase_altered_shader"
        run = subprocess.run([str(runner), str(altered), sys.executable,
                              str(wrapper), str(self.binary)],
                             env=dict(graphics_env, BAD_SHADER="1"),
                             capture_output=True, text=True)
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("shader used differs", run.stderr)
        self.assertTrue((altered / "producer.bin").exists())
        self.assertFalse((altered / "producer-export").exists())
        failed = self.root / "phase_failed"
        run = subprocess.run([str(runner), str(failed), str(self.binary), "ioctl-fail"],
                             env=env, capture_output=True, text=True)
        self.assertNotEqual(run.returncode, 0)
        self.assertTrue((failed / "producer.bin").exists())
        self.assertFalse((failed / "producer-export").exists())
        self.assertEqual((self.root / "nouveau_r535_exec_arm_v1").read_text().strip(), "0")
        self.assertEqual((self.root / "nouveau_r535_gpfifo_arm_v7").read_text().strip(), "0")

    def test_join_requires_same_kernel_channel_order_length_and_flags(self):
        capture, result = self.run_fixture("ok")
        self.assertEqual(result.returncode, 0)
        report = {
            "format": "r535-exec-v1", "dropped": 0,
            "jobs": [{"seq": 41, "channel": 24, "push_count": 1,
                      "return": {"status": 0}, "run_end": {"status": 0},
                      "submit": {"status": 0, "index": 1},
                      "pushes": [{"index": 0, "va": 0x400000, "length": 8, "flags": 0}]}],
            "ring_join": {
                "unmatched_ring_records": 2,
                "matches": [{"seq": 41, "push_index": 0, "ring_record": 2,
                             "chid": 24, "runlist": 1, "push_va": 0x400000,
                             "push_bytes": 8, "no_prefetch": False}],
            },
        }
        kernel = self.root / "exec.json"
        kernel.write_text(json.dumps(report))
        output = self.root / "joined"
        manifest = export(capture, output, kernel)
        self.assertEqual(manifest["kernel_join"],
                         [{"channel": 24, "producer_exec": 11, "kernel_exec": 41,
                           "ring_records": [2]}])
        ring = report.pop("ring_join")
        with self.assertRaisesRegex(ValueError, "lacks a GPFIFO ring join"):
            join_kernel(read_records(capture.read_bytes()), report)
        report["ring_join"] = ring
        matches = ring["matches"]
        (match,) = matches
        for bad, reason in [
            ([], "missing a copied EXEC descriptor"),
            ([match, match], "reused a descriptor or record"),
            ([dict(match, push_index=1)], "unexpected GPFIFO ring match"),
            ([dict(match, runlist=0)], "differs from copied EXEC descriptor"),
        ]:
            ring["matches"] = bad
            with self.assertRaisesRegex(ValueError, reason):
                join_kernel(read_records(capture.read_bytes()), report)
        ring["matches"] = matches
        (job,) = report["jobs"]
        job["push_count"] = 2
        with self.assertRaisesRegex(ValueError, "incomplete or duplicate descriptor batches"):
            join_kernel(read_records(capture.read_bytes()), report)
        job["push_count"] = 1
        (descriptor,) = job["pushes"]
        for field, bad in [("va", 0x400004), ("length", 12), ("flags", 1), ("index", 1)]:
            original = descriptor[field]
            descriptor[field] = bad
            with self.assertRaisesRegex(ValueError, "differs from|unexpected|missing"):
                join_kernel(read_records(capture.read_bytes()), report)
            descriptor[field] = original
        report["dropped"] = 1
        with self.assertRaisesRegex(ValueError, "lossless"):
            join_kernel(read_records(capture.read_bytes()), report)

    def test_rejects_indirect_holes_and_failed_ioctls(self):
        for mode, message in (("hole", "missing or malformed push"), ("ioctl-fail", "failed EXEC")):
            capture, result = self.run_fixture(mode)
            self.assertEqual(result.returncode, 0)
            with self.assertRaisesRegex(ValueError, message):
                export(capture, self.root / "manifest")
            self.assertFalse((self.root / "manifest").exists())
            capture.unlink()

    def test_missing_footer_and_budget_overrun_cannot_export(self):
        capture, result = self.run_fixture("early-exit")
        self.assertEqual(result.returncode, 0)
        with self.assertRaisesRegex(ValueError, "footer missing"):
            read_records(capture.read_bytes())
        capture.unlink()
        capture, result = self.run_fixture("budget")
        self.assertEqual(result.returncode, 125)
        self.assertIn(b"budget exceeded", result.stderr)
        with self.assertRaisesRegex(ValueError, "footer missing"):
            read_records(capture.read_bytes())

    def test_is_default_off_and_cannot_clobber_an_existing_capture(self):
        capture, result = self.run_fixture("ok", opt_in=False)
        self.assertEqual(result.returncode, 0)
        self.assertFalse(capture.exists())
        capture.write_bytes(b"preserve")
        _, result = self.run_fixture("ok")
        self.assertEqual(result.returncode, 125)
        self.assertEqual(capture.read_bytes(), b"preserve")

    def test_rejects_gaps_extra_bytes_and_wrong_mapping(self):
        capture, _ = self.run_fixture("ok")
        raw = capture.read_bytes()
        for invalid in (raw[:-1], raw + b"\0", raw[:16] + b"\0" * 8 + raw[24:]):
            with self.assertRaises(ValueError):
                read_records(invalid)
        records = read_records(raw)
        push = next(row for row, _ in records if row["kind"] == "push")
        push["va"] = 0x500000
        with self.assertRaisesRegex(ValueError, "no single active GEM mapping"):
            validate(records)


@unittest.skipUnless(os.environ.get("MESA_25_0_3_SOURCE"), "pinned source not supplied")
class PatcherTests(unittest.TestCase):
    def test_pinned_sources_apply_once_and_hook_before_ioctl(self):
        source = Path(os.environ["MESA_25_0_3_SOURCE"])
        with tempfile.TemporaryDirectory() as tmp:
            tree = Path(tmp)
            for name in EDITS:
                out = tree / NVK / name
                out.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(source / NVK / name, out)
            self.assertEqual(len(prepare(tree, check_only=True)), len(EDITS) + 3)
            sentinel = tree / NVK / "nvk_queue.c"
            text = sentinel.read_text()
            sentinel.write_text(text + "\n")
            with self.assertRaisesRegex(ValueError, "hash mismatch"):
                prepare(tree)
            self.assertFalse((tree / NVK / "nvk_oracle_capture.c").exists())
            sentinel.write_text(text)
            prepare(tree)
            ctx = (tree / NVK / "nvkmd/nouveau/nvkmd_nouveau_ctx.c").read_text()
            for expression in [
                r"NVK_ORACLE\(PUSH[^;]+;[\s\S]+?DRM_NOUVEAU_EXEC,[\s\S]+?NVK_ORACLE\(EXEC_RESULT",
                r"NVK_ORACLE\(BIND_OP[^;]+;[\s\S]+?DRM_NOUVEAU_VM_BIND,[\s\S]+?NVK_ORACLE\(BIND_RESULT",
            ]:
                self.assertTrue(re.search(expression, ctx))
            with self.assertRaisesRegex(ValueError, "hash mismatch"):
                prepare(tree)


if __name__ == "__main__":
    unittest.main()
