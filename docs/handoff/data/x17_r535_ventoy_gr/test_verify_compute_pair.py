# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
import hashlib
from pathlib import Path
import struct
import tempfile
import unittest

from nvk_producer.decode import FIELDS, HEADER, KINDS, MAGIC
from test_verify_compute_capture import test_capture
from verify_compute_pair import IDENTITIES, INPUT, PAGE, SENTINEL, WORKLOAD, verify


def populate(directory, dispatch):
    initial = bytearray((0x5a ^ (i * 131)) & 0xff for i in range(PAGE))
    initial[:4] = INPUT.to_bytes(4, "little")
    initial[4:8] = SENTINEL.to_bytes(4, "little")
    readback = bytearray(initial)
    if dispatch:
        readback[4:8] = (INPUT + 1).to_bytes(4, "little")
    test_capture(directory, dispatch=dispatch, witness_readback=readback)
    for name, data in (("initial.bin", initial), ("readback.bin", readback)):
        (directory / name).write_bytes(data)
    (directory / "workload.sha256").write_text("".join(
        f"{hashlib.sha256((directory / name).read_bytes()).hexdigest()}  {name}\n"
        for name in ("initial.bin", "readback.bin")))
    (directory / "workload.exit").write_text("0\n")
    (directory / "icd_manifest.json").write_text('{"ICD": {"library_path": "libvulkan_nouveau.so"}}\n')
    for name in IDENTITIES:
        if name == "icd_manifest.sha256":
            digest = hashlib.sha256((directory / "icd_manifest.json").read_bytes()).hexdigest()
            (directory / name).write_text(f"{digest}  icd_manifest.json\n")
            continue
        (directory / name).write_text(f"{'a' * 64}  {name}.bin\n")
    shader = (WORKLOAD / "compute_add_one.spv").read_bytes()
    for name in ("shader.spv", "shader_used.spv"):
        (directory / name).write_bytes(shader)
    for name in ("shader.sha256", "used_shader.sha256"):
        (directory / name).write_text(f"{hashlib.sha256(shader).hexdigest()}  shader.spv\n")
    (directory / "uname.txt").write_text("Linux x17 6.13.8 #1\n")
    (directory / "command.argv").write_text(
        "/tmp/compute_add_one\n/tmp/compute_add_one.spv\n" + ("" if dispatch else "--no-dispatch\n"))


class ComputePairTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.control = Path(self.tmp.name) / "control"
        self.dispatch = Path(self.tmp.name) / "dispatch"
        self.control.mkdir()
        self.dispatch.mkdir()
        populate(self.control, False)
        populate(self.dispatch, True)

    def test_accepts_exact_pair_with_full_page_readback_and_join(self):
        result = verify(self.control, self.dispatch)
        self.assertTrue(result["matching_supplied_files_and_uname"])
        self.assertEqual(len(result["control"]["dispatches"]), 0)
        self.assertEqual(len(result["dispatch"]["dispatches"]), 1)
        self.assertEqual(result["dispatch"]["output_witness"]["target_gem"]["handle"], 51)

    def change_producer(self, kind, field=None, value=None, payload=None, occurrence=1):
        path = self.dispatch / "producer.bin"
        raw = bytearray(path.read_bytes())
        at = len(MAGIC)
        while at < len(raw):
            record_kind, _, size, *_ = HEADER.unpack_from(raw, at)
            if KINDS[record_kind] == kind:
                occurrence -= 1
            if KINDS[record_kind] == kind and occurrence == 0:
                if field is not None:
                    index = FIELDS[kind].split().index(field)
                    struct.pack_into("<Q", raw, at + (3 + index) * 8, value)
                if payload is not None:
                    raw[at + HEADER.size:at + HEADER.size + len(payload)] = payload
                break
            at += HEADER.size + size
        else:
            self.fail(f"fixture lacks {kind}")
        path.write_bytes(raw)
        (self.dispatch / "raw.sha256").write_text("".join(
            f"{hashlib.sha256((self.dispatch / name).read_bytes()).hexdigest()}  {name}\n"
            for name in ("producer.bin", "exec.bin", "ring.bin")))

    def test_rejects_descriptor_target_even_with_matching_forged_payload(self):
        self.change_producer("ssbo", "target_va", 0x420000,
                             payload=struct.pack("<QII", 0x420000, PAGE, 0))
        with self.assertRaisesRegex(ValueError, "copied/readback target"):
            verify(self.control, self.dispatch)

    def test_rejects_root_set_address_inconsistent_with_raw_bytes(self):
        self.change_producer("root", "set0_va", 0x440000)
        with self.assertRaisesRegex(ValueError, "root set-0 bytes"):
            verify(self.control, self.dispatch)

    def test_rejects_copy_endpoint_memory_and_mapped_bytes(self):
        self.change_producer("memory_bind", "memory", 0xabc, occurrence=2)
        with self.assertRaisesRegex(ValueError, "mapped staging bytes"):
            verify(self.control, self.dispatch)

    def test_rejects_two_copy_commands_from_different_command_buffers(self):
        self.change_producer("buffer_copy", "command", 0x444, occurrence=2)
        with self.assertRaisesRegex(ValueError, "copied/readback target"):
            verify(self.control, self.dispatch)
        populate(self.dispatch, True)
        self.change_producer("mapped_readback", payload=bytes(PAGE))
        with self.assertRaisesRegex(ValueError, "mapped staging bytes"):
            verify(self.control, self.dispatch)

    def test_rejects_output_and_stack_mismatch(self):
        readback = self.dispatch / "readback.bin"
        damaged = bytearray(readback.read_bytes())
        damaged[PAGE - 1] ^= 1
        readback.write_bytes(damaged)
        (self.dispatch / "workload.sha256").write_text("".join(
            f"{hashlib.sha256((self.dispatch / name).read_bytes()).hexdigest()}  {name}\n"
            for name in ("initial.bin", "readback.bin")))
        with self.assertRaisesRegex(ValueError, "full-page"):
            verify(self.control, self.dispatch)
        readback.write_bytes((self.control / "readback.bin").read_bytes())
        (self.dispatch / "workload.sha256").write_text("".join(
            f"{hashlib.sha256((self.dispatch / name).read_bytes()).hexdigest()}  {name}\n"
            for name in ("initial.bin", "readback.bin")))
        with self.assertRaisesRegex(ValueError, "full-page"):
            verify(self.control, self.dispatch)

    def test_rejects_changed_module_and_unpinned_shader(self):
        (self.dispatch / "module.sha256").write_text(f"{'b' * 64}  module.ko\n")
        with self.assertRaisesRegex(ValueError, "supplied file hashes or uname"):
            verify(self.control, self.dispatch)
        (self.dispatch / "module.sha256").write_text(f"{'a' * 64}  module.ko\n")
        (self.dispatch / "uname.txt").write_text("Linux x17 different-build\n")
        with self.assertRaisesRegex(ValueError, "supplied file hashes or uname"):
            verify(self.control, self.dispatch)
        (self.dispatch / "uname.txt").write_text("Linux x17 6.13.8 #1\n")
        (self.dispatch / "shader_used.spv").write_bytes(b"bad shader")
        with self.assertRaisesRegex(ValueError, "shader bytes"):
            verify(self.control, self.dispatch)


if __name__ == "__main__":
    unittest.main()
