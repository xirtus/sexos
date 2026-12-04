#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Capture and compare the five bounded GA104 Vulkan workloads."""
import argparse
from collections import Counter
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import signal
import struct
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
GR = HERE.parent.parent / "docs/handoff/data/x17_r535_ventoy_gr"
PRODUCER = GR / "nvk_producer"
SHADERS = PRODUCER / "workloads"
PHASES = {
    "enumerate": ("enumerate", (), "generic"),
    "transfer": ("transfer", (), "generic"),
    "compute-control": ("compute", ("compute_add_one.spv", "--no-dispatch"), "compute"),
    "compute": ("compute", ("compute_add_one.spv",), "compute"),
    "clear": ("graphics", ("offscreen_triangle.vert.spv", "offscreen_triangle.frag.spv", "--no-draw"), "graphics"),
    "draw": ("graphics", ("offscreen_triangle.vert.spv", "offscreen_triangle.frag.spv"), "graphics"),
    "present": ("present", (), "generic"),
}
LAYER_NAME = "VK_LAYER_LUNARG_gfxreconstruct"
SCHEMA = "ga104-vulkan-oracle-1"


def digest(path):
    checksum = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            checksum.update(block)
    return {"bytes": path.stat().st_size, "sha256": checksum.hexdigest()}


def json_write(path, value):
    with path.open("x") as stream:
        json.dump(value, stream, indent=2, sort_keys=True)
        stream.write("\n")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def record(stage, command, env=None, timeout=60):
    with stage.open("xb") as output, stage.with_suffix(".stderr").open("xb") as errors:
        child = subprocess.Popen(command, stdout=output, stderr=errors, env=env,
                                 start_new_session=True)
        try:
            result = child.wait(timeout=timeout)
        except BaseException:
            if child.poll() is None:
                try:
                    os.killpg(child.pid, signal.SIGTERM)
                    child.wait(timeout=5)
                except ProcessLookupError:
                    pass
                except subprocess.TimeoutExpired:
                    os.killpg(child.pid, signal.SIGKILL)
                    child.wait()
            raise
    require(result == 0, f"{stage.name} exited {result}; see {stage.parent}")


def convert(path, phase, converter):
    api = path / "api.gfxr"
    index = path / "api-join.json"
    calls = []
    with (path / "converter.stderr").open("xb") as errors:
        command = [converter, "--format", "jsonl", "--output", "stdout", str(api)]
        # Bound processing while retaining only raw .gfxr and a small index.
        decoded = subprocess.run(command, stdout=subprocess.PIPE, stderr=errors, timeout=60)
    require(api.stat().st_size > 0 and decoded.returncode == 0, f"{phase}: bad API capture")
    errors = (path / "converter.stderr").read_text(errors="replace")
    require(not re.search(r"(?i)\b(error|fatal|truncated|corrupt)\b", errors),
            f"{phase}: API decoder diagnostics")
    lines = decoded.stdout.splitlines()
    require(lines and "header" in json.loads(lines[0]), f"{phase}: missing API header")
    last = 0
    for line in lines[1:]:
        row = json.loads(line)
        sequence = row["index"]
        require(type(sequence) is int and sequence > last, f"{phase}: API index is not ordered")
        last = sequence
        if "function" in row:
            calls.append((sequence, row["function"]))
    calls = [(sequence, call["name"], call.get("return"), call.get("args", {}))
             for sequence, call in calls]
    operations = Counter(name for _, name, _, _ in calls)
    expected = {
        "enumerate": {"vkEnumeratePhysicalDevices": 2},
        "transfer": {"vkCmdCopyBuffer": 2, "vkQueueSubmit": 1, "vkWaitForFences": 1},
        "compute-control": {"vkCmdDispatch": 0, "vkQueueSubmit": 1, "vkWaitForFences": 1},
        "compute": {"vkCmdDispatch": 1, "vkQueueSubmit": 1, "vkWaitForFences": 1},
        "clear": {"vkCmdDraw": 0, "vkCmdCopyImageToBuffer": 1, "vkQueueSubmit": 1, "vkWaitForFences": 1},
        "draw": {"vkCmdDraw": 1, "vkCmdCopyImageToBuffer": 1, "vkQueueSubmit": 1, "vkWaitForFences": 1},
        "present": {"vkCreateSwapchainKHR": 2, "vkAcquireNextImageKHR": 2,
                    "vkQueueSubmit": 2, "vkQueuePresentKHR": 2, "vkWaitForFences": 2},
    }[phase]
    expected.update(vkCreateInstance=1, vkDestroyInstance=1)
    if phase == "enumerate":
        expected["vkCreateDevice"] = 0
    for name, count in expected.items():
        if name == "vkEnumeratePhysicalDevices":
            require(operations[name] >= count, f"{phase}: missing physical device enumeration")
        else:
            require(operations[name] == count, f"{phase}: expected {count} calls to {name}")
    require(calls[0][1] == "vkCreateInstance" and calls[-1][1] == "vkDestroyInstance",
            f"{phase}: API capture missing lifetime endpoints")
    indexed = []
    for sequence, name, result, args in calls:
        if name not in expected:
            continue
        if name.startswith(("vkCreate", "vkEnumerate", "vkQueue", "vkWait", "vkAcquire")):
            accepted = {"VK_SUCCESS"}
            if name in ("vkAcquireNextImageKHR", "vkQueuePresentKHR"):
                accepted.add("VK_SUBOPTIMAL_KHR")
            require(result in accepted, f"{phase}: {name} returned {result}")
        indexed.append({"block": sequence, "call": name, "result": result, "args": args})
    pending = {}
    for item in indexed:
        args = item["args"]
        if item["call"] == "vkQueueSubmit":
            fence = args.get("fence")
            require(fence and fence not in pending, f"{phase}: missing or reused pending fence")
            pending[fence] = item["block"]
        if item["call"] == "vkWaitForFences":
            fences = args.get("pFences")
            require(fences and all(fence in pending for fence in fences), f"{phase}: fence without submit")
            item["completes_blocks"] = [pending.pop(fence) for fence in fences]
    require(not pending, f"{phase}: submit missing fence wait")
    json_write(index, indexed)


def join_submits(path, phase, wire):
    if phase == "enumerate":
        return []
    stdout = (path / "workload.stdout").read_text(errors="replace")
    lines = re.findall(r"^submit_seq=(\d+) (before_submit_ns|after_fence_ns)=(\d+)$", stdout, re.M)
    api = json.loads((path / "api-join.json").read_text())
    waits = [item for item in api if item["call"] == "vkWaitForFences"]
    require(len(lines) == 2 * len(waits) and waits, f"{phase}: missing application fence bracket")
    if wire:
        producer = json.loads((path / "producer-export/manifest.json").read_text())
        kernel = json.loads((path / "kernel-exec.json").read_text())
        jobs = {job["seq"]: job for job in kernel["jobs"]}
    joined = []
    last_end = 0
    for sequence, wait in enumerate(waits, start=1):
        before, after = lines[2 * sequence - 2: 2 * sequence]
        begin, end = int(before[2]), int(after[2])
        require(before[:2] == (str(sequence), "before_submit_ns") and
                after[:2] == (str(sequence), "after_fence_ns") and last_end <= begin < end,
                f"{phase}: invalid submit/fence bracket")
        last_end = end
        entry = {"submit_seq": sequence, "api_submit_blocks": wait["completes_blocks"],
                 "api_wait_block": wait["block"], "begin_ns": begin, "fence_ns": end}
        if wire:
            chains = []
            for link in producer["kernel_join"]:
                job = jobs[link["kernel_exec"]]
                if begin <= job["time_ns"] and job["run_end"]["time_ns"] <= end:
                    chains.append(link)
            require(chains, f"{phase}: no joined producer/EXEC/GPFIFO in fenced submit {sequence}")
            entry["bounded_wire_chains"] = chains
        joined.append(entry)
    return joined


def transfer_backing(path, fenced):
    # Reuse the strict raw phase reader and active VM_BIND mapping model.
    sys.path.insert(0, str(GR))
    from verify_compute_capture import read_phase
    from decode import Mappings

    records, _, _ = read_phase(path)
    maps = Mappings()
    pending, binds, readbacks, copies = {}, {}, {}, []
    exec_ids = {chain["producer_exec"] for chain in fenced[0]["bounded_wire_chains"]}
    results = [row["seq"] for row, _ in records
               if row["kind"] == "exec_result" and row["batch"] in exec_ids]
    for row, data in records:
        kind = row["kind"]
        if kind == "bind":
            pending[row["seq"]] = []
        elif kind == "bind_op":
            pending[row["batch"]].append(row)
        elif kind == "bind_result":
            for op in pending.pop(row["batch"]):
                maps.change(op)
        elif kind == "memory_bind":
            binds.setdefault(row["buffer"], []).append(row)
        elif kind == "buffer_copy" and row["bytes"] == 4096:
            copies.append((row, maps.resolve(row["src_va"], 4096),
                           maps.resolve(row["dst_va"], 4096)))
        elif kind == "mapped_readback":
            readbacks.setdefault(row["memory"], []).append((row["seq"], bytes(data)))
    require(len(copies) == 2 and results, "transfer: missing two captured copies and fenced EXEC")
    (upload, source, target), (download, again, output) = copies
    require(source != target and source != output and target != output and target == again and
            upload["dst_buffer"] == download["src_buffer"] and upload["dst_va"] == download["src_va"] and
            upload["command"] and upload["command"] == download["command"] and
            upload["seq"] < download["seq"] < min(exec_ids), "transfer: unexpected copy chain")
    backing = {}
    for role, copy, edge, gem in (("source", upload, "src", source),
                                  ("device_local", upload, "dst", target),
                                  ("readback", download, "dst", output)):
        bound = binds[copy[f"{edge}_buffer"]]
        require(len(bound) == 1 and bound[0]["seq"] < copy["seq"] and
                bound[0]["bytes"] >= 4096 and bound[0]["va"] == copy[f"{edge}_va"] and
                not bound[0]["offset"] and not copy[f"{edge}_offset"],
                f"transfer: {role} lacks its unique bound BO range")
        backing[role] = {"bind": bound[0], "gem": gem, "copy": copy["seq"]}
    observed = readbacks[backing["readback"]["bind"]["memory"]]
    require(len(observed) == 1 and observed[0][0] > max(results) and
            observed[0][1] == (path / "readback.bin").read_bytes(),
            "transfer: fenced output differs from NVK mapped bytes")
    return {"roles": backing, "readback_record": observed[0][0]}


def expected_files(phase):
    if phase == "enumerate":
        return {}
    if phase == "transfer":
        initial = bytes((0x3b ^ (i * 67 + i // 256)) & 255 for i in range(4096))
        return {"initial.bin": initial, "readback.bin": initial}
    if phase.startswith("compute"):
        initial = struct.pack("<II", 0xA5A55A59, 0xDECAFBAD)
        initial += bytes((0x5a ^ (i * 131)) & 255 for i in range(8, 4096))
        result = initial if phase == "compute-control" else initial[:4] + struct.pack("<I", 0xA5A55A5A) + initial[8:]
        shader = (SHADERS / "compute_add_one.spv").read_bytes()
        return {"initial.bin": initial, "readback.bin": result, "shader_used.spv": shader}
    if phase in ("clear", "draw"):
        initial = bytes((0xa7 ^ (i * 73)) & 255 for i in range(4096))
        pixels = bytes.fromhex("0000ffff" if phase == "clear" else "ff0000ff") * 16
        return {"initial.bin": initial, "readback.bin": pixels + initial[64:],
                "pixels.bin": pixels,
                "vertex_used.spv": (SHADERS / "offscreen_triangle.vert.spv").read_bytes(),
                "fragment_used.spv": (SHADERS / "offscreen_triangle.frag.spv").read_bytes()}
    return {"frame-1.rgba": bytes.fromhex("ff0000ff"), "frame-2.rgba": bytes.fromhex("00ff00ff")}


def check_outputs(path, phase):
    return {name: check_bytes(path / name, expected) for name, expected in expected_files(phase).items()}


def check_bytes(path, expected):
    observed = path.read_bytes()
    require(observed == expected, f"{path}: expected byte comparison failed")
    return {"bytes": len(expected), "sha256": hashlib.sha256(expected).hexdigest()}


def library_matches(manifest, key, library, layer_name=None):
    section = json.loads(manifest.read_text())[key]
    path = Path(section["library_path"])
    require(path.is_absolute() and path.resolve(strict=True) == library,
            f"{manifest}: select pinned library using an absolute path")
    if layer_name:
        require(section["name"] == layer_name, "wrong Vulkan capture layer")


def phase_capture(args, root, phase, env):
    exe, words, workload = PHASES[phase]
    arguments = [str(SHADERS / word) if word.endswith(".spv") else word for word in words]
    if phase == "enumerate" and args.lane == "nvidia":
        arguments.append("--nvidia-reference")
    command = [str(args.build / exe), *arguments]
    path = root / phase
    capture = dict(env, NVK_ORACLE_RPC="1", NVK_ORACLE_INDEX_ONLY="1", GFXRECON_CAPTURE_FILE=str(path / "api.gfxr"),
                   X17_ORACLE_OUTPUT=str(path), NVK_ORACLE_WORKLOAD=workload)
    if workload == "compute":
        capture["NVK_ORACLE_SHADER_PATH"] = arguments[0]
    elif workload == "graphics":
        capture["NVK_ORACLE_VERTEX_SHADER"], capture["NVK_ORACLE_FRAGMENT_SHADER"] = arguments[:2]
    if args.lane == "nvk" and phase != "enumerate":
        record(root / f"{phase}.runner", ["sh", str(PRODUCER / "run_phase.sh"), str(path), *command],
               capture, timeout=90)
    else:
        path.mkdir()
        record(path / "workload.stdout", command, capture, timeout=60)
    output = check_outputs(path, phase)
    convert(path, phase, str(args.converter))
    if args.lane == "nvk" and phase != "enumerate":
        report = json.loads((path / "producer-export" / "manifest.json").read_text())
        require(report.get("kernel_join"), f"{phase}: producer has no kernel/GPFIFO join")
        rpc = decode_rpc(path / "rpc.bin")
        json_write(path / "rpc-index.json", rpc)
    fenced = join_submits(path, phase, args.lane == "nvk")
    receipt = {"phase": phase, "argv": command, "expected": output, "fenced_submits": fenced}
    if phase == "transfer" and args.lane == "nvk":
        receipt["backing"] = transfer_backing(path, fenced)
    return receipt


def decode_rpc(path):
    source = GR.parent / "x17_r535_ventoy_v6/source/decode.py"
    spec = importlib.util.spec_from_file_location("r535_rpc_decode", source)
    decoder = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(decoder)
    report = decoder.decode(path.read_bytes())
    require(not report["dropped_records"] and not report["truncated_records"],
            f"{path}: lossy R535 RPC capture")
    pending = Counter()
    for row in report["records"]:
        if row["kind"] not in ("request", "reply"):
            continue
        key = row["function"], row["sequence"]
        if row["kind"] == "request":
            pending[key] += 1
        else:
            require(pending[key] > 0, f"{path}: R535 RPC reply lacks an observed request")
            pending[key] -= 1
    require(not any(pending.values()), f"{path}: R535 RPC capture lacks replies")
    return report


def inventory(root):
    return {str(path.relative_to(root)): digest(path) for path in sorted(root.rglob("*"))
            if path.is_file() and path != root / "SHA256.json"}


def capture(args):
    paths = ("build", "manifest", "icd", "layer_manifest", "layer", "loader",
             "module", "gsp", "vbios", "converter")
    for key in paths:
        setattr(args, key, getattr(args, key).resolve(strict=True))
    library_matches(args.manifest, "ICD", args.icd)
    library_matches(args.layer_manifest, "layer", args.layer, LAYER_NAME)
    require(list(args.layer_manifest.parent.glob("*.json")) == [args.layer_manifest],
            "put the selected layer manifest alone in its directory")
    root = args.output.resolve()
    require(sys.platform == "linux", "capture requires Linux")
    pci = Path("/sys/bus/pci/devices") / args.bdf
    require(re.fullmatch(r"[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]", args.bdf) and
            (pci / "vendor").read_text().strip() == "0x10de" and
            (pci / "device").read_text().strip() == "0x24dd", "wrong GA104 PCI device")
    driver = "nouveau" if args.lane == "nvk" else "nvidia"
    require((pci / "driver").resolve(strict=True).name == driver, "PCI driver does not match lane")
    if args.lane == "nvidia":
        require(re.fullmatch(r"595(?:\.\d+)+", args.release) and
                Path("/sys/module/nvidia/version").read_text().strip() == args.release,
                "running NVIDIA kernel module is not the selected 595 release")
    else:
        require(args.release == "535.113.01" and os.geteuid() == 0,
                "NVK lane requires R535.113.01 and debugfs recorder access")
    require(not (args.build / "build-dirty.txt").read_text().strip(), "workloads must come from a clean build")
    require(shutil.which("modinfo") and shutil.which("lspci"), "modinfo and lspci are required")
    module_name = subprocess.check_output(["modinfo", "-F", "name", str(args.module)], text=True).strip()
    require(module_name == driver, "module file has the wrong driver name")
    srcversion = subprocess.check_output(["modinfo", "-F", "srcversion", str(args.module)], text=True).strip()
    loaded_srcversion = Path("/sys/module") / driver / "srcversion"
    if args.lane == "nvk" or (srcversion and loaded_srcversion.exists()):
        require(srcversion and loaded_srcversion.read_text().strip() == srcversion,
                "module source version differs from the loaded module")
    if args.lane == "nvidia":
        installed = subprocess.check_output(["modinfo", "-F", "version", str(args.module)], text=True).strip()
        require(installed == args.release, "module file has the wrong NVIDIA release")
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("NVK_", "NOUVEAU_", "VK_", "GFXRECON_", "__NV_",
                                  "MESA_", "DRI_PRIME", "LD_"))}
    env.update(VK_DRIVER_FILES=str(args.manifest), VK_LAYER_PATH=str(args.layer_manifest.parent),
               VK_INSTANCE_LAYERS=LAYER_NAME, GFXRECON_CAPTURE_FILE_TIMESTAMP="false",
               GFXRECON_CAPTURE_FILE_FLUSH="true", GFXRECON_CAPTURE_COMPRESSION_TYPE="NONE",
               GFXRECON_LOG_LEVEL="warning", SDL_VULKAN_LIBRARY=str(args.loader),
               NVK_ORACLE_ICD_PATH=str(args.icd), NVK_ORACLE_MODULE_PATH=str(args.module),
               NVK_ORACLE_GSP_PATH=str(args.gsp), NVK_ORACLE_MANIFEST_PATH=str(args.manifest))
    artifacts = {key: {"path": str(getattr(args, key)), **digest(getattr(args, key))}
                 for key in paths if key != "build"}
    artifacts.update({name: {"path": str(args.build / name), **digest(args.build / name)}
                      for name in sorted({definition[0] for definition in PHASES.values()})})
    input_files = {"transfer": HERE / "transfer.c", "present": HERE / "present.c", "common": HERE / "common.h",
                   "enumerate": HERE.parent / "ga104_nvk_device_probe.c",
                   "compute": SHADERS / "compute_add_one.c", "graphics": SHADERS / "offscreen_triangle.c"}
    for exe in sorted({definition[0] for definition in PHASES.values()}):
        dependencies = subprocess.check_output(["ldd", str(args.build / exe)], env=env, text=True)
        match = re.search(r"libvulkan\.so(?:\.\d+)*\s+=>\s+(\S+)", dependencies)
        require(match and Path(match[1]).resolve(strict=True) == args.loader,
                f"{exe}: dynamic loader does not resolve to the pinned Vulkan loader")
    inputs = {name: digest(path) for name, path in input_files.items()}
    inputs.update({path.name: digest(path) for path in SHADERS.glob("*.spv")})
    os.umask(0o077)
    root.mkdir()
    boot_id = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    for filename in ("compiler-version.txt", "dependency-versions.txt", "build-commit.txt"):
        shutil.copyfile(args.build / filename, root / filename)
    for filename, original in (("icd-manifest.json", args.manifest), ("layer-manifest.json", args.layer_manifest)):
        shutil.copyfile(original, root / filename)
    record(root / "uname.txt", ["uname", "-a"])
    record(root / "pci.txt", ["lspci", "-nnk", "-s", args.bdf])
    record(root / "converter-version.txt", [str(args.converter), "--version"])
    for filename in ("/etc/os-release", "/proc/cmdline"):
        shutil.copyfile(filename, root / Path(filename).name)
    keys = ("DISPLAY", "WAYLAND_DISPLAY", "XDG_SESSION_TYPE", "SDL_VIDEODRIVER", "SDL_VULKAN_LIBRARY",
            "VK_DRIVER_FILES", "VK_LAYER_PATH", "VK_INSTANCE_LAYERS", "GFXRECON_LOG_LEVEL",
            "GFXRECON_CAPTURE_FILE_FLUSH", "GFXRECON_CAPTURE_COMPRESSION_TYPE")
    json_write(root / "environment.json", {"schema": SCHEMA, "boot_id": boot_id, "bdf": args.bdf,
               "lane": args.lane, "release": args.release, "module_srcversion": srcversion,
               "monotonic_start_ns": time.monotonic_ns(), "artifacts": artifacts, "input_identity": inputs,
               "environment": {key: env[key] for key in keys if key in env}})
    if args.lane == "nvk":
        rpc_snapshot = Path("/sys/kernel/debug/nouveau_r535_boot_v5")
        arm = Path("/sys/kernel/debug/nouveau_r535_copy_arm_v6")
        require(rpc_snapshot.is_file() and os.access(arm, os.W_OK), "missing R535 RPC recorder")
        with rpc_snapshot.open("rb") as startup:
            (root / "startup-rpc.bin").write_bytes(startup.read(65537))
        json_write(root / "startup-rpc-index.json", decode_rpc(root / "startup-rpc.bin"))
    failures = {}
    for phase in PHASES:
        try:
            receipt = phase_capture(args, root, phase, env)
            json_write(root / phase / "phase.json", receipt)
        except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
            failures[phase] = str(error)
            print(f"{phase}: {error}", file=sys.stderr)
    if args.lane == "nvk":
        for verifier, left, right in (("compute-pair", "compute-control", "compute"),
                                      ("graphics-pair", "clear", "draw")):
            if left in failures or right in failures:
                continue
            script = GR / ("verify_compute_pair.py" if verifier == "compute-pair" else "verify_graphics_capture.py")
            try:
                record(root / f"{verifier}.json", [sys.executable, str(script), str(root / left), str(root / right)])
            except (OSError, ValueError, subprocess.SubprocessError) as error:
                failures[verifier] = str(error)
    if failures:
        json_write(root / "incomplete.json", failures)
    json_write(root / "SHA256.json", inventory(root))
    require(not failures, f"{root}: incomplete lane, see incomplete.json")


def verify(root):
    receipt = json.loads((root / "SHA256.json").read_text())
    require(receipt == inventory(root), f"{root}: manifest mismatch")
    meta = json.loads((root / "environment.json").read_text())
    require(meta["schema"] == SCHEMA, f"{root}: wrong schema")
    require(not (root / "incomplete.json").exists(), f"{root}: incomplete lane")
    for phase in PHASES:
        found = check_outputs(root / phase, phase)
        phase_receipt = json.loads((root / phase / "phase.json").read_text())
        require(phase_receipt["phase"] == phase and phase_receipt["expected"] == found and
                phase_receipt["fenced_submits"] == join_submits(root / phase, phase, meta["lane"] == "nvk"),
                f"{root}: wrong phase receipt")
    return meta


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    verbs = parser.add_subparsers(dest="verb", required=True)
    run = verbs.add_parser("capture")
    run.add_argument("lane", choices=["nvidia", "nvk"])
    run.add_argument("output", type=Path)
    run.add_argument("--release", required=True)
    run.add_argument("--bdf", default="0000:01:00.0")
    for option in ("build", "manifest", "icd", "layer-manifest", "layer", "loader", "module",
                   "gsp", "vbios", "converter"):
        run.add_argument("--" + option, type=Path, required=True)
    verify_cmd = verbs.add_parser("verify")
    verify_cmd.add_argument("bundle", type=Path)
    pair = verbs.add_parser("compare")
    pair.add_argument("nvidia", type=Path)
    pair.add_argument("nvk", type=Path)
    args = parser.parse_args()
    if args.verb == "capture":
        capture(args)
    elif args.verb == "verify":
        print(json.dumps(verify(args.bundle), indent=2))
    else:
        nvidia, nvk = verify(args.nvidia), verify(args.nvk)
        require(nvidia["lane"] == "nvidia" and nvk["lane"] == "nvk", "invalid lane order")
        require(nvidia["boot_id"] != nvk["boot_id"], "lanes must be recorded on separate boots")
        require(nvidia["bdf"] == nvk["bdf"] and
                nvidia["artifacts"]["vbios"]["sha256"] == nvk["artifacts"]["vbios"]["sha256"],
                "PCI identity or VBIOS differs")
        require(nvidia["input_identity"] == nvk["input_identity"], "workload source or shader differs")
        print(json.dumps({"deterministic_output_equivalent":
                          ["transfer", "compute", "clear/draw", "present/resize"],
                          "identity_inventory": [str(args.nvidia / "enumerate/workload.stdout"),
                                                 str(args.nvk / "enumerate/workload.stdout")],
                          "wire_evidence": str(args.nvk)}, indent=2))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
