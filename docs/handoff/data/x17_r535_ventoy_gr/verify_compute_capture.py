#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
"""Join the byte-level C7C0 direct dispatch in one isolated R535 phase."""

import argparse
from collections import defaultdict
from hashlib import sha256
from itertools import combinations
import json
from pathlib import Path

from decode_commands import decode_push, decode_qmd
import extract_exec
from decode_gpfifo import CAPACITY as RING_CAPACITY, HEADER as RING_HEADER, RECORD as RING_RECORD
from nvk_producer import decode as producer


AMPERE_COMPUTE_B = 0xC7C0
COMPUTE_SUBCHANNEL = 1
SET_OBJECT = 0x0000
SET_QMD_VIRTUALIZATION_CONTROL = 0x029C
SEND_PCAS_A = 0x02B4
OTHER_PCAS_METHODS = (0x02B8, 0x02BC)
SEND_SIGNALING_PCAS2_B = 0x02C0
INVALIDATE_COPY_SCHEDULE = 3
MESA_SHADER_COMPUTE = 5
GA104_SHADER_MODEL = 86
QUEUE_FIELDS = ("IS_QUEUE", "CTA_LAUNCH_QUEUE", "DEPENDENT_QMD0_ENABLE", "DEPENDENT_QMD1_ENABLE")


def methods(payload):
    decoded = decode_push(payload)
    if not decoded["complete"]:
        raise ValueError(f"undecoded push bytes: {decoded['undecoded']}")
    for packet in decoded["packets"]:
        if packet["mode"] == "NOP":
            continue
        for index, value in enumerate(packet["arguments"]):
            delta = index if packet["mode"] == "INC" else int(packet["mode"] == "ONE_INC" and index > 0)
            offset = packet["offset"] if packet["mode"] == "IMMEDIATE" else packet["offset"] + 4 * (index + 1)
            yield packet["subchannel"], packet["method"] + 4 * delta, value, offset


def capture_bytes(row, payload):
    return {"record": row["seq"], "va": row["va"], "bytes": len(payload),
            "sha256": sha256(payload).hexdigest(), "gem": row["gem"]}


def resolve_dispatch(qmd_va, resources, mappings):
    def require(kind, va):
        capture = resources.get((kind, va))
        if capture is None:
            raise ValueError(f"missing {kind} bytes for VA {va:#x}")
        row, data = capture
        if mappings.resolve(va, len(data)) != row["gem"]:
            raise ValueError(f"{kind} GEM mapping changed before dispatch")
        return row, data

    qmd, data = require("qmd", qmd_va)
    decoded = decode_qmd(data)
    if not decoded["complete"] or qmd["class"] != AMPERE_COMPUTE_B:
        raise ValueError("expected the C7C0 QMD v03.00 bytes")
    fields = decoded["fields"]
    if any(fields[name] != 0 for name in QUEUE_FIELDS):
        raise ValueError("queue or dependent launch bits set in the direct C7C0 QMD")
    program_va = fields["PROGRAM_ADDRESS_LOWER"] | fields["PROGRAM_ADDRESS_UPPER"] << 32
    grid = [fields[f"CTA_RASTER_{dim}"] for dim in ("WIDTH", "HEIGHT", "DEPTH")]
    threads = [fields[f"CTA_THREAD_DIMENSION{i}"] for i in range(3)]
    if program_va != qmd["program_va"]:
        raise ValueError("QMD program address differs from producer metadata")
    if grid != [qmd[f"groups_{axis}"] for axis in "xyz"] or grid != [1, 1, 1] or threads != [1, 1, 1]:
        raise ValueError("expected one 1x1x1 workgroup with one thread")
    program, code = require("program", program_va)
    if program["entry_va"] != program_va or program["stage"] != MESA_SHADER_COMPUTE:
        raise ValueError("QMD program bytes are not the captured compute entry")
    if program["sm"] != GA104_SHADER_MODEL:
        raise ValueError("expected GA104 SM86 program bytes")
    # Mesa 25.0.3 NAK qmd.rs uses these exact register/barrier fields and
    # rounds local memory to 16 bytes and shared memory to 256 bytes.
    scratch = (program["scratch_bytes"] + 15) & ~15
    shared = (qmd["shared_bytes"] + 255) & ~255
    if (fields["REGISTER_COUNT_V"] != program["gprs"]
        or fields["BARRIER_COUNT"] != program["control_barriers"]
        or fields["SHADER_LOCAL_MEMORY_LOW_SIZE"] != scratch
        or fields["SHADER_LOCAL_MEMORY_HIGH_SIZE"] != 0
        or fields["SHARED_MEMORY_SIZE"] != shared
        or program["call_stack_bytes"] != 0):
        raise ValueError("QMD resources differ from NVK shader metadata")

    root, root_data = require("root", qmd["root_va"])
    cbufs = [
        {"index": index,
         "va": slot["CONSTANT_BUFFER_ADDR_LOWER"] | slot["CONSTANT_BUFFER_ADDR_UPPER"] << 32,
         "bytes": slot["CONSTANT_BUFFER_SIZE_SHIFTED4"] << 4}
        for index, slot in enumerate(decoded["constant_buffers"]) if slot["CONSTANT_BUFFER_VALID"]
    ]
    root_slots = [cbuf for cbuf in cbufs if cbuf["va"] == root["va"] and cbuf["bytes"] == len(root_data)]
    if len(root_slots) != 1:
        raise ValueError("QMD lacks a unique constant-buffer binding for the captured root")
    return {"qmd": capture_bytes(qmd, data), "program": capture_bytes(program, code),
            "root": capture_bytes(root, root_data), "root_cbuf": root_slots[0]["index"],
            "grid": grid, "threads": threads, "constant_buffers": cbufs,
            "qmd_fields": fields}


def verify_backing(records, captures, label):
    """Reject byte aliases in the observed GEM objects during this phase."""
    def span(row, size):
        mapping = row["gem"]
        offset = mapping["offset"]
        return mapping["handle"], offset, offset + size

    def overlaps(left, right):
        a, start_a, end_a = left
        b, start_b, end_b = right
        return a == b and start_a < end_b and start_b < end_a

    selected = [(capture["record"], span(capture, capture["bytes"])) for capture in captures]
    if any(overlaps(a, b) for (_, a), (_, b) in combinations(selected, 2)):
        raise ValueError(f"selected {label} GEM ranges overlap")
    # Captured pushes record CPU-observed bytes. QMD/root/program/header/data
    # records cover producer uploads. Each GEM handle is scoped to one render
    # fd, and the recorder cannot prove that a reused handle is a new object.
    for row, payload in records:
        if payload and "gem" in row:
            observed = span(row, len(payload))
            if any(row["seq"] > seq and overlaps(backing, observed) for seq, backing in selected):
                raise ValueError(f"later captured bytes overlap selected {label} GEM backing")


def verify(records, joins, expected_count):
    joined = {row["producer_exec"]: row for row in joins}
    bindings = {}
    pending = {}
    resources = {}
    bindings_seen = []
    dispatches = []
    mapping_requests = defaultdict(list)
    mappings = producer.Mappings()

    for row, payload in records:
        kind = row["kind"]
        if kind == "bind_op":
            mapping_requests[row["batch"]].append(row)
        elif kind == "bind_result":
            for op in mapping_requests.pop(row["batch"], []):
                mappings.change(op)
        elif kind in ("qmd", "root", "program"):
            resources[kind, row["va"]] = (row, payload)
        elif kind == "push":
            match = joined[row["batch"]]
            channel = match["channel"]
            for subc, method, value, offset in methods(payload):
                key = channel, subc
                loc = {"producer_push": row["seq"], "push_va": row["va"], "byte_offset": offset,
                       "kernel_exec": match["kernel_exec"], "ring_record": match["ring_records"][row["index"]]}
                if method == SET_OBJECT:
                    if key in pending:
                        raise ValueError("C7C0 class rebound between PCAS and scheduling")
                    bindings[key] = value
                    if value == AMPERE_COMPUTE_B:
                        if subc != COMPUTE_SUBCHANNEL:
                            raise ValueError("C7C0 object bound outside the NVK compute subchannel")
                        bindings_seen.append(dict(loc, channel=channel, subchannel=subc))
                elif bindings.get(key) == AMPERE_COMPUTE_B:
                    if method == SET_QMD_VIRTUALIZATION_CONTROL or 0x3800 <= method <= 0x3ffc:
                        raise ValueError("unsupported C7C0 QMD virtualization or MME method")
                    if method == SEND_PCAS_A:
                        if key in pending or value == 0:
                            raise ValueError("C7C0 PCAS address is zero or was replaced before scheduling")
                        pending[key] = (value << 8, loc)
                    elif method == SEND_SIGNALING_PCAS2_B:
                        if value != INVALIDATE_COPY_SCHEDULE or key not in pending:
                            raise ValueError("unsupported C7C0 scheduling sequence")
                        if len(dispatches) == expected_count:
                            raise ValueError("capture exceeds the exact dispatch count")
                        qmd_va, pcas = pending.pop(key)
                        if pcas["producer_push"] != loc["producer_push"]:
                            raise ValueError("C7C0 PCAS address and schedule must share the NVK push")
                        dispatch = resolve_dispatch(qmd_va, resources, mappings)
                        verify_backing(records, (dispatch[name] for name in ("qmd", "root", "program")),
                                       "C7C0 QMD, root and program")
                        dispatches.append(dict(dispatch, channel=channel, subchannel=subc,
                                               pcas=pcas, schedule=loc))
                    elif method in OTHER_PCAS_METHODS or key in pending:
                        raise ValueError("unexpected C7C0 method during direct scheduling")
                elif subc == COMPUTE_SUBCHANNEL and method in (
                    SEND_PCAS_A, SEND_SIGNALING_PCAS2_B, *OTHER_PCAS_METHODS,
                ):
                    raise ValueError("PCAS on the compute subchannel lacks a C7C0 SET_OBJECT")
    if pending or not bindings_seen or len(dispatches) != expected_count:
        raise ValueError("capture lacks a complete C7C0 control or exact dispatch count")
    return {"c7c0_bindings": bindings_seen, "dispatches": dispatches}


def bounded_read(path, maximum):
    with path.open("rb") as stream:
        data = stream.read(maximum + 1)
    if len(data) > maximum:
        raise ValueError(f"{path.name} exceeds capture bound")
    return data


def read_phase(directory):
    raw = {
        "producer": bounded_read(directory / "producer.bin", producer.LIMIT),
        "exec": bounded_read(directory / "exec.bin",
                             extract_exec.HEADER.size + extract_exec.CAPACITY * extract_exec.RECORD.size),
        "ring": bounded_read(directory / "ring.bin", RING_HEADER.size + RING_CAPACITY * RING_RECORD.size),
    }
    hashes = {key: sha256(data).hexdigest() for key, data in raw.items()}
    manifest = bounded_read(directory / "raw.sha256", 512)
    expected = "".join(f"{digest}  {key}.bin\n" for key, digest in hashes.items()).encode("ascii")
    if manifest != expected:
        raise ValueError("raw capture hashes differ from the phase runner manifest")
    records = producer.read_records(raw["producer"])
    producer.validate(records)
    exec_report = extract_exec.decode(raw["exec"])
    exec_report["ring_join"] = extract_exec.join_ring(exec_report, raw["ring"])
    joins = producer.join_kernel(records, exec_report)
    return records, joins, hashes


def verify_phase(directory, expected_count):
    records, joins, hashes = read_phase(directory)
    return dict(verify(records, joins, expected_count), input_sha256=hashes)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", type=Path, help="phase with producer.bin, exec.bin and ring.bin")
    parser.add_argument("--expect", choices=("control", "dispatch"), required=True)
    args = parser.parse_args()
    try:
        result = verify_phase(args.phase, int(args.expect == "dispatch"))
    except (KeyError, OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
