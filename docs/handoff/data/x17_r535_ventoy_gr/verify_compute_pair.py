#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
"""Verify one pinned GA104 NVK no-dispatch/dispatch pair and full readback."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re

from verify_compute_capture import bounded_read, verify_phase


WORKLOAD = Path(__file__).resolve().parent / "nvk_producer" / "workloads"
PAGE = 4096
INPUT = 0xa5a55a59
SENTINEL = 0xdecafbad
IDENTITIES = ("workload_binary.sha256", "icd.sha256", "icd_manifest.sha256",
              "module.sha256", "gsp.sha256")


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
