#!/usr/bin/env python3
"""Verify and export one bounded NVK producer capture."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import struct
import tempfile


MAGIC = b"NVKORA1\0"
LIMIT = 64 * 1024 * 1024
MAPPING_SCAN_LIMIT = 1_000_000
HEADER = struct.Struct("<11Q")
KINDS = (
    "", "exec", "push", "exec_result", "bind", "bind_op", "bind_result",
    "qmd", "root", "program", "header", "shader_data", "target", "mme",
    "end", "channel", "ssbo", "buffer_copy", "memory_bind", "mapped_readback",
    "target_owner", "target_raw", "target_raw_unavailable",
)
FIELDS = {
    "exec": "fd channel count waits signals",
    "push": "batch index va bytes flags",
    "exec_result": "batch status",
    "bind": "fd count waits signals flags",
    "bind_op": "batch index op flags bo va bytes bo_offset",
    "bind_result": "batch status",
    "qmd": "va program_va root_va groups_x groups_y groups_z class shared_bytes",
    "root": "va set0_va set0_size set0_offset",
    "program": "va stage entry_va sm gprs control_barriers scratch_bytes call_stack_bytes",
    "header": "va stage",
    "shader_data": "va stage",
    "target": "va slot format width height pitch layers layout_flags",
    "mme": "macro instruction_ram_dword class",
    "end": "records bytes",
    "channel": "fd channel engines graphics_class compute_class",
    "ssbo": "set_va desc_va target_va size buffer binding elem",
    "buffer_copy": "src_va dst_va bytes src_buffer dst_buffer src_offset dst_offset command",
    "memory_bind": "buffer memory va offset bytes",
    "mapped_readback": "memory bytes",
    "target_owner": "va bo offset allocation_bytes flags map_handle",
    "target_raw": "va phase bo offset allocation_bytes",
    "target_raw_unavailable": "va phase bo offset allocation_bytes reason",
}
RESOURCES = ("qmd", "root", "program", "header", "shader_data", "target")
BLOBS = (*RESOURCES[:-1], "mme", "push", "ssbo", "mapped_readback", "target_raw")


def read_records(raw):
    if not raw.startswith(MAGIC) or len(raw) > LIMIT:
        raise ValueError("invalid NVK capture magic or size")
    pos = len(MAGIC)
    records = []
    while pos < len(raw):
        start = pos
        if len(raw) - pos < HEADER.size:
            raise ValueError("truncated record header")
        kind, seq, size, *values = HEADER.unpack_from(raw, pos)
        pos += HEADER.size
        if not 0 < kind < len(KINDS) or seq != len(records) + 1 or seq > 65536:
            raise ValueError("invalid record type or sequence")
        name = KINDS[kind]
        fields = FIELDS[name].split()
        if any(values[len(fields):]) or size > len(raw) - pos:
            raise ValueError("truncated payload or invalid record fields")
        row = dict(kind=name, seq=seq, **dict(zip(fields, values)))
        payload = memoryview(raw)[pos:pos + size]
        pos += size
        if name == "end":
            if size or row["records"] != len(records) or row["bytes"] != start or pos != len(raw):
                raise ValueError("invalid or misplaced capture footer")
            return records
        if name in BLOBS:
            if not size or (name in ("push", "qmd", "mme") and size % 4):
                raise ValueError(f"missing or malformed {name} payload at record {seq}")
            if name == "ssbo" and (size != 16 or row["binding"] or row["elem"]
                                   or not row["target_va"] or not row["set_va"]):
                raise ValueError("invalid bounded SSBO descriptor witness")
            if name == "mapped_readback" and (size != 4096 or row["bytes"] < size):
                raise ValueError("invalid mapped readback witness")
            if name == "push" and (size != row["bytes"] or row["va"] % 4):
                raise ValueError("push payload differs from EXEC descriptor")
            if name == "qmd" and (size != 256 or row["va"] % 256):
                raise ValueError("invalid 256-byte QMD")
            if name == "target_raw" and (size != 4096 or row["phase"] not in (0, 1)
                                         or row["offset"] + size > row["allocation_bytes"]):
                raise ValueError("invalid raw target snapshot")
        elif name in ("buffer_copy", "memory_bind") and size:
            raise ValueError(f"unexpected payload on {name} witness")
        elif size:
            raise ValueError(f"unexpected {name} payload")
        if name == "target_raw_unavailable" and row["phase"] not in (0, 1):
            raise ValueError("invalid raw target availability phase")
        records.append((row, payload))
    raise ValueError("capture is incomplete (footer missing)")


class Mappings:
    def __init__(self):
        self.ranges = []
        self.scan_work = 0

    def change(self, op):
        start = op["va"]
        end = start + op["bytes"]
        if not op["bytes"] or end > (1 << 64) or op["op"] not in (0, 1):
            raise ValueError("invalid VM_BIND operation")
        self.scan_work += len(self.ranges)
        if self.scan_work > MAPPING_SCAN_LIMIT:
            raise ValueError("VM_BIND replay exceeds mapping scan work limit")
        ranges = []
        for lo, hi, gem, off, flags, seq in self.ranges:
            if hi <= start or lo >= end:
                ranges.append((lo, hi, gem, off, flags, seq))
            else:
                if lo < start:
                    ranges.append((lo, start, gem, off, flags, seq))
                if hi > end:
                    ranges.append((end, hi, gem, off + end - lo, flags, seq))
        if op["op"] == 0 and op["bo"]:
            ranges.append((start, end, op["bo"], op["bo_offset"], op["flags"], op["seq"]))
        self.ranges = ranges

    def resolve(self, va, size):
        for lo, hi, gem, off, flags, seq in self.ranges:
            if lo <= va and va + size <= hi:
                return {"handle": gem, "offset": off + va - lo, "bind_flags": flags,
                        "bind_op_seq": seq}
        raise ValueError(f"VA {va:#x}+{size:#x} has no single active GEM mapping")


def validate(records):
    maps = Mappings()
    fd = None
    pending = {}
    channels = set()
    for row, payload in records:
        kind = row["kind"]
        if "fd" in row:
            if fd is None:
                fd = row["fd"]
            if fd != row["fd"]:
                raise ValueError("capture must use one render fd")
        if kind == "channel":
            channels.add(row["channel"])
        elif kind in ("exec", "bind"):
            if kind == "exec" and row["channel"] not in channels:
                raise ValueError("EXEC on an unobserved channel")
            pending[row["seq"]] = (row, [])
        elif kind in ("push", "bind_op", "exec_result", "bind_result"):
            state = pending.get(row["batch"])
            if state is None:
                raise ValueError("record refers to a missing or closed batch")
            batch, ops = state
            if kind == ("push" if batch["kind"] == "exec" else "bind_op"):
                if row["index"] != len(ops) or len(ops) >= batch["count"]:
                    raise ValueError("batch is missing or reordering descriptors")
                ops.append(row)
                if kind == "push":
                    row["gem"] = maps.resolve(row["va"], row["bytes"])
            elif kind == batch["kind"] + "_result":
                if len(ops) != batch["count"] or row["status"] != 0:
                    raise ValueError("incomplete or failed EXEC / VM_BIND batch")
                if kind == "bind_result":
                    for op in ops:
                        maps.change(op)
                del pending[row["batch"]]
            else:
                raise ValueError("record is incompatible with its parent batch")
        elif kind in RESOURCES:
            size = len(payload)
            if kind == "target":
                # For tiled targets, only attest the VA belongs to an object.
                size = row["pitch"] * row["height"] if row["layout_flags"] & 1 else 1
                if not size or not row["width"] or not row["layers"]:
                    raise ValueError("empty render target")
            row["gem"] = maps.resolve(row["va"], size)
    if pending or not any(row["kind"] == "push" for row, _ in records):
        raise ValueError("capture has open batches or no EXEC push")
    return fd


def require_target_raw(records):
    owners = [row for row, _ in records if row["kind"] == "target_owner"]
    snapshots = [row for row, _ in records if row["kind"] == "target_raw"]
    unavailable = [row for row, _ in records
                   if row["kind"] == "target_raw_unavailable"]
    if len(owners) != 1 or len(snapshots) != 2 or unavailable:
        raise ValueError("graphics target CPU map unavailable or ambiguous")
    owner = owners[0]
    if ([row["phase"] for row in snapshots] != [0, 1]
            or not owner["seq"] < snapshots[0]["seq"] < snapshots[1]["seq"]
            or any(row[field] != owner[field] for row in snapshots
                   for field in ("va", "bo", "offset", "allocation_bytes"))):
        raise ValueError("graphics target raw snapshots lack one owned before/after page")


def match_ring(jobs, report):
    ring = report.get("ring_join")
    if not isinstance(ring, dict) or not isinstance(ring.get("matches"), list):
        raise ValueError("kernel EXEC report lacks a GPFIFO ring join")
    expected = {
        (job["seq"], push["index"]): (job, push)
        for job in jobs for push in job["pushes"]
    }
    matched = {}
    used_records = set()
    for match in ring["matches"]:
        key = match["seq"], match["push_index"]
        index = match["ring_record"]
        if key in matched or index in used_records:
            raise ValueError("GPFIFO ring match reused a descriptor or record")
        if key not in expected or type(index) is not int or index < 0:
            raise ValueError("unexpected GPFIFO ring match")
        job, push = expected[key]
        if (
            match["chid"] != job["channel"]
            or match["runlist"] != job["submit"]["index"]
            or match["push_va"] != push["va"]
            or match["push_bytes"] != push["length"]
            or push["flags"] & ~1
            or match["no_prefetch"] is not bool(push["flags"] & 1)
        ):
            raise ValueError("GPFIFO ring match differs from copied EXEC descriptor")
        matched[key] = index
        used_records.add(index)
    if matched.keys() != expected.keys():
        raise ValueError("GPFIFO ring join is missing a copied EXEC descriptor")
    return matched


def join_kernel(records, report):
    """Join ordered producer, copied EXEC, and published GPFIFO descriptors."""
    if report.get("format") != "r535-exec-v1" or report.get("dropped") != 0:
        raise ValueError("expected an independently decoded, lossless kernel EXEC report")
    producer = {}
    for row, _ in records:
        if row["kind"] == "exec" and row["count"]:
            producer[row["seq"]] = (row["channel"], [])
        if row["kind"] == "push":
            producer[row["batch"]][1].append(row)

    def by_channel(rows):
        grouped = {}
        for sequence, (channel, pushes) in rows:
            grouped.setdefault(channel, []).append((sequence, pushes))
        return grouped

    pchannels = by_channel(producer.items())
    jobs = [job for job in report["jobs"] if job["push_count"]]
    if (any(job["push_count"] != len(job["pushes"]) for job in jobs)
        or len({job["seq"] for job in jobs}) != len(jobs)):
        raise ValueError("kernel EXEC report has incomplete or duplicate descriptor batches")
    if any(job["return"]["status"] or job["submit"]["status"] or job["run_end"]["status"]
           for job in jobs):
        raise ValueError("kernel EXEC reported unsuccessful work")
    copies = match_ring(jobs, report)
    kchannels = by_channel((job["seq"], (job["channel"], job["pushes"])) for job in jobs)
    if pchannels.keys() != kchannels.keys():
        raise ValueError("producer and kernel EXEC channels differ")
    joined = []
    for channel, submissions in pchannels.items():
        kernel = kchannels[channel]
        if len(submissions) != len(kernel):
            raise ValueError(f"producer and kernel EXEC batch counts differ on channel {channel}")
        for (submit, pushes), (sequence, descriptors) in zip(submissions, kernel):
            signature = [(p["index"], p["va"], p["bytes"], p["flags"]) for p in pushes]
            if signature != [(p["index"], p["va"], p["length"], p["flags"]) for p in descriptors]:
                raise ValueError(f"producer EXEC {submit} differs from kernel EXEC {sequence}")
            joined.append({"channel": channel, "producer_exec": submit, "kernel_exec": sequence,
                           "ring_records": [copies[sequence, d["index"]] for d in descriptors]})
    return joined


def export(capture: Path, output: Path, kernel_report: Path | None = None,
           require_raw_target=False, index_only=False):
    if output.exists():
        raise ValueError(f"refusing to replace {output}")
    with capture.open("rb") as stream:
        raw = stream.read(LIMIT + 1)
    records = read_records(raw)
    fd = validate(records)
    if require_raw_target:
        require_target_raw(records)
    joined = None
    if kernel_report is not None:
        kernel_json = kernel_report.read_bytes()
        joined = join_kernel(records, json.loads(kernel_json))
    with tempfile.TemporaryDirectory(prefix=".nvk-oracle-", dir=output.parent) as tmp:
        result = Path(tmp) / "result"
        result.mkdir()
        if not index_only:
            (result / "producer.bin").write_bytes(raw)
        offset = len(MAGIC)
        for row, payload in records:
            offset += HEADER.size
            if payload:
                filename = f"{row['seq']:05}-{row['kind']}.bin"
                row["sha256"] = sha256(payload).hexdigest()
                if index_only:
                    row.update(payload_offset=offset, payload_bytes=len(payload))
                else:
                    (result / filename).write_bytes(payload)
                    row["blob"] = filename
            offset += len(payload)
        manifest = {"schema": 1, "producer_sha256": sha256(raw).hexdigest(),
                    "drm_fd": fd, "records": [row for row, _ in records]}
        if joined is not None:
            if not index_only:
                (result / "kernel-exec.json").write_bytes(kernel_json)
            manifest["kernel_join"] = joined
        (result / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
        sums = [f"{sha256(path.read_bytes()).hexdigest()}  {path.name}\n"
                for path in sorted(result.iterdir())]
        (result / "SHA256SUMS").write_text("".join(sums))
        result.rename(output)
    return manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("output", type=Path, help="new output directory")
    parser.add_argument("--kernel-exec-json", type=Path, help="same-phase extract_exec.py output")
    parser.add_argument("--require-target-raw", action="store_true",
                        help="reject a graphics phase without one mapped raw target page pair")
    parser.add_argument("--index-only", action="store_true",
                        help="reference byte ranges in the original producer rather than copying payloads")
    args = parser.parse_args()
    try:
        manifest = export(args.capture, args.output, args.kernel_exec_json,
                          args.require_target_raw, args.index_only)
    except (OSError, ValueError, TypeError, KeyError) as error:
        parser.exit(1, f"{error}\n")
    print(f"Verified {len(manifest['records'])} producer records")


if __name__ == "__main__":
    main()
