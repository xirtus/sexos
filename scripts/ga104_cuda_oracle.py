#!/usr/bin/env python3
"""Capture and verify the first GA104 CUDA dispatch on the Void 595 oracle."""

import argparse
import ctypes as c
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import re
import struct
import sys
import time


DRIVER = "595.58.03"
PCI_ID = ("0x10de", "0x24dd")
WORDS = 128
SCHEMA = 1


def sha(data):
    return hashlib.sha256(data).hexdigest()


def expected_bytes(launch):
    words = [(0xff000001 + index * 0x00123457) & 0xffffffff for index in range(WORDS)]
    # Include wraparound in the dispatch check.
    words[-1] = 0xffffffff
    return struct.pack(f"<{WORDS}I", *((word + launch) & 0xffffffff for word in words))


class Driver:
    def __init__(self, library):
        self.library = c.CDLL(str(library))
        handle = c.c_void_p
        handle_out = c.POINTER(handle)
        uint = c.c_uint
        integer = c.c_int
        device_ptr = c.c_uint64
        int_out = c.POINTER(integer)
        signatures = {
            "cuInit": [uint],
            "cuDriverGetVersion": [int_out],
            "cuDeviceGetByPCIBusId": [int_out, c.c_char_p],
            "cuDeviceGetAttribute": [int_out, integer, integer],
            "cuCtxCreate_v2": [handle_out, uint, integer],
            "cuCtxDestroy_v2": [handle],
            "cuCtxSynchronize": [],
            "cuStreamCreate": [handle_out, uint],
            "cuEventCreate": [handle_out, uint],
            "cuMemAlloc_v2": [c.POINTER(device_ptr), c.c_size_t],
            "cuMemcpyHtoD_v2": [device_ptr, handle, c.c_size_t],
            "cuMemcpyDtoH_v2": [handle, device_ptr, c.c_size_t],
            "cuModuleLoadData": [handle_out, handle],
            "cuModuleGetFunction": [handle_out, handle, c.c_char_p],
            "cuLaunchKernel": [handle, uint, uint, uint, uint, uint, uint, uint,
                               handle, c.POINTER(handle), c.POINTER(handle)],
            "cuEventRecord": [handle, handle],
            "cuEventSynchronize": [handle],
        }
        for name, params in signatures.items():
            function = getattr(self.library, name)
            function.argtypes = params
            function.restype = integer

    def call(self, name, *args):
        status = getattr(self.library, name)(*args)
        if status:
            raise ValueError(f"{name} returned CUDA status {status}")

    def get(self, name, result_type, *args):
        result = result_type()
        self.call(name, c.byref(result), *args)
        return result


def run_case(driver, device, image, case, mark):
    context = driver.get("cuCtxCreate_v2", c.c_void_p, 0, device)
    try:
        mark("context")
        stream = driver.get("cuStreamCreate", c.c_void_p, 1)
        event = driver.get("cuEventCreate", c.c_void_p, 2)
        if case != "fence":
            contents = c.create_string_buffer(expected_bytes(False))
            length = WORDS * 4
            pointer = driver.get("cuMemAlloc_v2", c.c_uint64, length)
            mark("alloc", gpu_va=hex(pointer.value), size=length)
            driver.call("cuMemcpyHtoD_v2", pointer, contents, length)
            # Pageable HtoD can return after staging. Join it before using a
            # nonblocking stream, which has no default-stream dependency.
            driver.call("cuCtxSynchronize")
            mark("upload")
        if case == "dispatch":
            module = driver.get("cuModuleLoadData", c.c_void_p, image)
            function = driver.get("cuModuleGetFunction", c.c_void_p, module, b"add_one")
            params = (c.c_void_p * 1)(c.cast(c.pointer(pointer), c.c_void_p))
            mark("submit_begin")
            driver.call("cuLaunchKernel", function, 1, 1, 1, WORDS, 1, 1, 0, stream,
                        params, None)
            mark("submit_return")
        mark("fence_begin")
        driver.call("cuEventRecord", event, stream)
        driver.call("cuEventSynchronize", event)
        mark("fence_complete")
        if case != "fence":
            output = c.create_string_buffer(length)
            driver.call("cuMemcpyDtoH_v2", output, pointer, length)
            mark("readback")
            return output.raw
        return None
    finally:
        original_error = sys.exception()
        try:
            driver.call("cuCtxDestroy_v2", context)
            mark("teardown")
        except ValueError as cleanup_error:
            if original_error is None:
                raise
            original_error.add_note(str(cleanup_error))


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")


def file_hash(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def check_cubin(image):
    # The ELF flags low byte records the physical SM. ET_EXEC is ptxas cubin.
    if (len(image) < 64 or image[:6] != b"\x7fELF\x02\x01"
            or struct.unpack_from("<HH", image, 16) != (2, 190)
            or image[48] != 86):
        raise ValueError("expected an offline sm_86 CUDA cubin")


def run(args):
    version = Path("/sys/module/nvidia/version").read_text().strip()
    if version != DRIVER:
        raise ValueError(f"expected NVIDIA {DRIVER}, found {version}")
    bdf = args.bdf.lower()
    if re.fullmatch(r"[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]", bdf) is None:
        raise ValueError("expected a full PCI BDF")
    pci = Path("/sys/bus/pci/devices") / bdf
    if tuple((pci / key).read_text().strip() for key in ("vendor", "device")) != PCI_ID:
        raise ValueError("expected GA104 PCI 10de:24dd")
    if (pci / "driver").resolve().name != "nvidia":
        raise ValueError("expected nvidia PCI binding")
    library = args.libcuda.resolve(strict=True)
    if library.name != f"libcuda.so.{DRIVER}":
        raise ValueError(f"expected versioned libcuda.so.{DRIVER}")
    image = args.cubin.read_bytes()
    check_cubin(image)
    args.out.mkdir()
    capsule = {
        "schema": SCHEMA,
        "driver": DRIVER,
        "boot_id": Path("/proc/sys/kernel/random/boot_id").read_text().strip(),
        "pci_bdf": bdf,
        "pci_id": "10de:24dd",
        "kernel": Path("/proc/sys/kernel/osrelease").read_text().strip(),
        "libcuda_sha256": file_hash(library),
        "cubin_sha256": sha(image),
        "runner_sha256": file_hash(Path(__file__)),
        "mode": args.mode,
        "warmups": args.warmups,
        "repeats": args.repeats,
    }
    write_json(args.out / "manifest.json", capsule)
    (args.out / "kernel.cubin").write_bytes(image)
    capture_batch(args, bdf, library, image)


def capture_batch(args, bdf, library, image):
    cases = schedule(args.mode, args.warmups, args.repeats)
    with ExitStack() as stack:
        events = stack.enter_context((args.out / "events.jsonl").open("x", buffering=1))
        marker_path = getattr(args, "trace_marker", None)
        marker = stack.enter_context(marker_path.open("w", buffering=1)) if marker_path else None

        def mark(phase, **fields):
            row = {"phase": phase, "monotonic_ns": time.monotonic_ns(), **fields}
            events.write(json.dumps(row, sort_keys=True) + "\n")
            if marker:
                index = fields.get("index", "-")
                marker.write(f"ga104_cuda {index} {phase} {row['monotonic_ns']}\n")

        mark("driver_begin")
        driver = Driver(library)
        driver.call("cuInit", 0)
        device = driver.get("cuDeviceGetByPCIBusId", c.c_int, bdf.encode())
        version = driver.get("cuDriverGetVersion", c.c_int)
        capability = [driver.get("cuDeviceGetAttribute", c.c_int, attribute, device).value
                      for attribute in (75, 76)]
        if capability != [8, 6]:
            raise ValueError(f"expected SM 8.6, found {capability}")
        mark("driver_ready", cuda_api=version.value, compute_capability=capability)
        for index, (case, cohort) in enumerate(cases):
            def case_mark(phase, **fields):
                mark(phase, index=index, case=case, cohort=cohort, **fields)

            case_mark("case_begin")
            output = run_case(driver, device, c.create_string_buffer(image), case, case_mark)
            if output is not None:
                (args.out / f"output-{index:04d}.bin").write_bytes(output)
                expected = expected_bytes(case == "dispatch")
                case_mark("output", actual_sha256=sha(output), expected_sha256=sha(expected))
                if output != expected:
                    raise ValueError(f"output mismatch in {case} case {index}")
            case_mark("case_end")
        mark("batch_end")
    write_json(args.out / "hashes.json", {path.name: file_hash(path)
                                         for path in sorted(args.out.iterdir())})


def schedule(mode, warmups, repeats):
    if mode == "cold":
        return [("dispatch", "cold"), ("fence", "control"), ("copy", "control")]
    result = [("fence", "control"), ("copy", "control")]
    result += [("dispatch", "warmup")] * warmups
    result += [("dispatch", "sample")] * repeats
    return result


def verify(directory):
    """Validate inputs, expected stage transitions and exact retained results."""
    manifest_path = directory / "manifest.json"
    manifest = json.loads(manifest_path.read_text())
    hashes = json.loads((directory / "hashes.json").read_text())
    if (manifest["schema"], manifest["driver"], manifest["pci_id"]) != (SCHEMA, DRIVER, "10de:24dd"):
        raise ValueError("unexpected schema or GPU/driver provenance")
    check_counts(manifest["mode"], manifest["warmups"], manifest["repeats"])
    cases = schedule(manifest["mode"], manifest["warmups"], manifest["repeats"])
    required = {"manifest.json", "events.jsonl", "kernel.cubin"}
    required.update(f"output-{index:04d}.bin" for index, (case, _) in enumerate(cases)
                    if case != "fence")
    if set(hashes) != required or {path.name for path in directory.iterdir()} != required | {"hashes.json"}:
        raise ValueError("capsule file set mismatch")
    for name, digest in hashes.items():
        if file_hash(directory / name) != digest:
            raise ValueError(f"digest mismatch: {name}")
    check_cubin((directory / "kernel.cubin").read_bytes())
    if hashes["kernel.cubin"] != manifest["cubin_sha256"]:
        raise ValueError("cubin digest mismatch")

    events = [json.loads(line) for line in (directory / "events.jsonl").read_text().splitlines()]
    expected_rows = [("driver_begin", None), ("driver_ready", None)]
    for index, (case, cohort) in enumerate(cases):
        phases = ["case_begin", "context"]
        if case != "fence":
            phases += ["alloc", "upload"]
        if case == "dispatch":
            phases += ["submit_begin", "submit_return"]
        phases += ["fence_begin", "fence_complete"]
        if case != "fence":
            phases += ["readback"]
        phases += ["teardown"]
        if case != "fence":
            phases += ["output"]
        phases += ["case_end"]
        expected_rows.extend((phase, (index, case, cohort)) for phase in phases)
    expected_rows.append(("batch_end", None))
    if len(events) != len(expected_rows):
        raise ValueError("incomplete or unexpected stage sequence")
    previous = -1
    for event, (phase, case_info) in zip(events, expected_rows):
        identity = tuple(event.get(key) for key in ("index", "case", "cohort"))
        if (event["phase"] != phase or identity != (case_info or (None, None, None))
                or type(event["monotonic_ns"]) is not int or event["monotonic_ns"] < previous):
            raise ValueError(f"invalid stage sequence at {phase}")
        previous = event["monotonic_ns"]
        if phase == "alloc" and (int(event["gpu_va"], 16) <= 0 or event["size"] != WORDS * 4):
            raise ValueError("invalid allocation evidence")
        if phase == "driver_ready" and (
            event["compute_capability"] != [8, 6] or event["cuda_api"] <= 0
        ):
            raise ValueError("invalid CUDA device query")
        if phase == "output":
            index, case, _ = case_info
            name = f"output-{index:04d}.bin"
            expected = expected_bytes(case == "dispatch")
            if ((directory / name).read_bytes() != expected or event["expected_sha256"] != sha(expected)
                    or event["actual_sha256"] != hashes[name]):
                raise ValueError(f"incorrect output in {case} case {index}")
    return len(cases)


def check_counts(mode, warmups, repeats):
    if mode == "cold" and (warmups or repeats):
        raise ValueError("cold requires zero warmups and repeats")
    if mode == "warm" and not (1 <= warmups <= 100 and 1 <= repeats <= 100):
        raise ValueError("warm requires 1–100 warmups and repeats")
    if mode not in ("warm", "cold"):
        raise ValueError("unknown mode")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    command = parser.add_subparsers(dest="command", required=True)
    capture = command.add_parser("run")
    capture.add_argument("--bdf", required=True)
    capture.add_argument("--libcuda", type=Path, required=True)
    capture.add_argument("--cubin", type=Path, required=True)
    capture.add_argument("--out", type=Path, required=True)
    capture.add_argument("--trace-marker", type=Path)
    capture.add_argument("--mode", choices=("cold", "warm"), required=True)
    capture.add_argument("--warmups", type=int, default=0)
    capture.add_argument("--repeats", type=int, default=0)
    validate = command.add_parser("verify")
    validate.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        if args.command == "run":
            check_counts(args.mode, args.warmups, args.repeats)
            run(args)
        else:
            print(f"Verified {verify(args.directory)} CUDA API cases and exact retained output bytes")
    except (OSError, ValueError, AttributeError, TypeError, KeyError) as error:
        print(f"ga104_cuda_oracle: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
