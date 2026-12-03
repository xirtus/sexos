#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
"""Verify one pinned GA104 NVK no-dispatch/dispatch pair and full readback."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import struct

from nvk_producer.decode import Mappings
from verify_compute_capture import bounded_read, read_phase, verify_phase


WORKLOAD = Path(__file__).resolve().parent / "nvk_producer" / "workloads"
PAGE = 4096
INPUT = 0xa5a55a59
SENTINEL = 0xdecafbad
IDENTITIES = ("workload_binary.sha256", "icd.sha256", "icd_manifest.sha256",
              "module.sha256", "gsp.sha256")
SSBO = struct.Struct("<QII")


def output_witness(directory, launch, readback):
    """Join a root SSBO to the final copy source and the mapped CPU output.

    The pinned workload records two PAGE-sized copies around its optional
    dispatch. NVK's read-only hooks preserve descriptor, bind, copy and
    mapped-memory bytes; VM_BIND supplies the contemporaneous GEM owner.
    """
    records, _, _ = read_phase(directory)
    maps, pending = Mappings(), {}
    ssbos, copies, binds, roots, readbacks = [], [], [], [], []
    exec_results = []
    for row, payload in records:
        kind = row["kind"]
        if kind == "bind":
            pending[row["seq"]] = []
        elif kind == "bind_op":
            pending[row["batch"]].append(row)
        elif kind == "bind_result":
            for op in pending.pop(row["batch"]):
                maps.change(op)
        elif kind == "ssbo":
            if len(payload) != SSBO.size or SSBO.unpack(payload) != (
                    row["target_va"], row["size"], 0):
                raise ValueError("SSBO bytes differ from captured target VA and range")
            if (row["binding"], row["elem"], row["size"]) != (0, 0, PAGE):
                raise ValueError("unexpected storage-buffer descriptor shape")
            if not row["set_va"] <= row["desc_va"] or row["desc_va"] - row["set_va"] > PAGE:
                raise ValueError("SSBO descriptor offset escapes the bounded set")
            ssbos.append(dict(row, descriptor_gem=maps.resolve(row["desc_va"], len(payload)),
                              target_gem=maps.resolve(row["target_va"], PAGE)))
        elif kind == "buffer_copy" and row["bytes"] == PAGE:
            copies.append(dict(row, src_gem=maps.resolve(row["src_va"], PAGE),
                               dst_gem=maps.resolve(row["dst_va"], PAGE)))
        elif kind == "memory_bind":
            binds.append(row)
        elif kind == "root":
            off = row["set0_offset"]
            if off > len(payload) - 16 or (off & 7):
                raise ValueError("root set-0 offset is outside captured bytes")
            if struct.unpack_from("<QII", payload, off) != (row["set0_va"], row["set0_size"], 0):
                raise ValueError("root set-0 bytes differ from captured metadata")
            roots.append(row)
        elif kind == "exec_result":
            exec_results.append(row)
        elif kind == "mapped_readback":
            if len(payload) != PAGE:
                raise ValueError("incomplete mapped readback")
            readbacks.append((row, bytes(payload)))
    if pending or len(ssbos) != 1 or len(copies) != 2 or len(readbacks) != 1:
        raise ValueError("compute capture lacks a unique SSBO, copy pair or mapped readback")
    ssbo, first, last = ssbos[0], *copies
    if (first["src_buffer"] != last["dst_buffer"] or
            first["dst_buffer"] != last["src_buffer"] or
            not first["command"] or first["command"] != last["command"] or
            first["src_va"] != last["dst_va"] or
            first["dst_va"] != last["src_va"] or
            first["src_va"] == first["dst_va"] or
            first["src_offset"] or first["dst_offset"] or
            last["src_offset"] or last["dst_offset"] or
            ssbo["buffer"] != first["dst_buffer"] or
            ssbo["target_va"] != first["dst_va"] or
            ssbo["target_gem"] != first["dst_gem"]):
        raise ValueError("storage descriptor is not the copied/readback target")
    if (first["src_gem"] != last["dst_gem"] or
            first["dst_gem"] != last["src_gem"]):
        raise ValueError("compute copy GEM backing changed between commands")
    selected = [row for row in binds if row["buffer"] in
                (first["src_buffer"], first["dst_buffer"])]
    if len(selected) != 2 or len({row["buffer"] for row in selected}) != 2:
        raise ValueError("compute buffers lack unique successful memory binds")
    by_buffer = {row["buffer"]: row for row in selected}
    for copy, name in ((first, "src"), (last, "src")):
        bound = by_buffer[copy[f"{name}_buffer"]]
        if bound["va"] != copy[f"{name}_va"] or bound["offset"] or bound["bytes"] < PAGE:
            raise ValueError("copy VA differs from its bound Vulkan memory")
    recorded, cpu_bytes = readbacks[0]
    if (recorded["memory"] != by_buffer[first["src_buffer"]]["memory"] or
            cpu_bytes != readback or not exec_results or
            not first["seq"] < last["seq"] < exec_results[-1]["seq"] < recorded["seq"]):
        raise ValueError("mapped staging bytes do not follow the fenced copy output")
    if launch:
        if len(roots) != 1 or roots[0]["set0_va"] != ssbo["set_va"] or roots[0]["set0_size"] < SSBO.size:
            raise ValueError("C7C0 root does not name the captured SSBO descriptor set")
        if not first["seq"] < roots[0]["seq"] < last["seq"]:
            raise ValueError("C7C0 root is not bracketed by the two copy commands")
    elif roots:
        raise ValueError("no-dispatch control unexpectedly has a root upload")
    return {"target_va": ssbo["target_va"], "target_gem": ssbo["target_gem"],
            "descriptor_va": ssbo["desc_va"], "descriptor_gem": ssbo["descriptor_gem"],
            "staging_gem": first["src_gem"], "readback_sha256": sha256(cpu_bytes).hexdigest(),
            "root_seq": roots[0]["seq"] if roots else None}


def digest_line(directory, name):
    raw = bounded_read(directory / name, 512)
    match = re.fullmatch(rb"([0-9a-f]{64})  ([^\r\n]+)\n", raw)
    if match is None:
        raise ValueError(f"malformed {name}")
    return match.group(1).decode("ascii")


def phase_output(directory, dispatch):
    raw = {name: bounded_read(directory / name, PAGE) for name in ("initial.bin", "readback.bin")}
    if any(len(data) != PAGE for data in raw.values()):
        raise ValueError("compute workload lacks a complete 4 KiB readback")
    manifest = "".join(f"{sha256(data).hexdigest()}  {name}\n" for name, data in raw.items()).encode()
    if bounded_read(directory / "workload.sha256", 512) != manifest:
        raise ValueError("compute workload readback differs from its phase manifest")
    if bounded_read(directory / "workload.exit", 16) != b"0\n":
        raise ValueError("compute workload did not exit successfully")
    initial = bytearray((0x5a ^ (i * 131)) & 0xff for i in range(PAGE))
    initial[:4] = INPUT.to_bytes(4, "little")
    initial[4:8] = SENTINEL.to_bytes(4, "little")
    expected = bytearray(initial)
    if dispatch:
        expected[4:8] = ((INPUT + 1) & 0xffffffff).to_bytes(4, "little")
    if raw["initial.bin"] != initial or raw["readback.bin"] != expected:
        raise ValueError("compute full-page input or output differs from the pinned workload")
    return {name: sha256(data).hexdigest() for name, data in raw.items()}


def verify(control, dispatch):
    result = {}
    for name, directory, launch in (("control", control, False), ("dispatch", dispatch, True)):
        phase = verify_phase(directory, int(launch))
        phase["workload_sha256"] = phase_output(directory, launch)
        phase["output_witness"] = output_witness(
            directory, launch, bounded_read(directory / "readback.bin", PAGE))
        phase["identities"] = {item: digest_line(directory, item) for item in IDENTITIES}
        icd_manifest = bounded_read(directory / "icd_manifest.json", 1 << 20)
        if sha256(icd_manifest).hexdigest() != phase["identities"]["icd_manifest.sha256"]:
            raise ValueError(f"{name} ICD manifest bytes differ from their digest")
        phase["shader_sha256"] = digest_line(directory, "shader.sha256")
        if digest_line(directory, "used_shader.sha256") != phase["shader_sha256"]:
            raise ValueError(f"{name} used a different shader than the pinned input")
        shader = bounded_read(directory / "shader.spv", 1 << 20)
        used = bounded_read(directory / "shader_used.spv", 1 << 20)
        if shader != used or sha256(shader).hexdigest() != phase["shader_sha256"]:
            raise ValueError(f"{name} shader bytes differ from its manifest")
        if shader != WORKLOAD.joinpath("compute_add_one.spv").read_bytes():
            raise ValueError(f"{name} shader differs from the committed workload")
        phase["uname"] = bounded_read(directory / "uname.txt", 512)
        command = bounded_read(directory / "command.argv", 1024).decode("utf-8").splitlines()
        if len(command) != (3 if not launch else 2) or (not launch and command[-1] != "--no-dispatch"):
            raise ValueError(f"{name} command does not match the pinned workload shape")
        phase["command"] = command[:2]
        result[name] = phase
    if (result["control"]["identities"] != result["dispatch"]["identities"]
            or result["control"]["uname"] != result["dispatch"]["uname"]
            or result["control"]["command"] != result["dispatch"]["command"]
            or result["control"]["shader_sha256"] != result["dispatch"]["shader_sha256"]):
        raise ValueError("compute phases disagree on supplied file hashes or uname")
    return {"control": {k: v for k, v in result["control"].items() if k not in ("uname", "command")},
            "dispatch": {k: v for k, v in result["dispatch"].items() if k not in ("uname", "command")},
            "matching_supplied_files_and_uname": True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("dispatch", type=Path)
    args = parser.parse_args()
    try:
        result = verify(args.control, args.dispatch)
    except (KeyError, OSError, ValueError, UnicodeError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
