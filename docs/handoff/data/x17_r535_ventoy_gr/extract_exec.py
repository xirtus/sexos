#!/usr/bin/env python3
"""Decode a frozen Nouveau EXEC snapshot and optionally join the v7 FIFO receipt."""
import argparse
import hashlib
import json
import struct
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "x17_r535_ventoy_v7"))
from decode_gpfifo import decode as decode_ring

HEADER = struct.Struct("<8s6I2Q")
RECORD = struct.Struct("<QQQ5Ii")
CAPACITY = 1024
KINDS = {1: "request", 2: "copied", 3: "push", 4: "submit", 5: "return",
         6: "run_begin", 7: "run_end"}


def decode(raw: bytes) -> dict:
    if len(raw) < HEADER.size:
        raise ValueError("truncated EXEC header")
    magic, version, epoch, count, size, armed, reserved, attempted, dropped = HEADER.unpack_from(raw)
    if magic != b"R535EXEC" or version != 1 or not epoch or size != RECORD.size or reserved:
        raise ValueError("unrecognized EXEC snapshot ABI")
    if armed != 0:
        raise ValueError("freeze EXEC capture before exporting a snapshot")
    if count > CAPACITY or len(raw) != HEADER.size + count * size or attempted != count + dropped:
        raise ValueError("invalid EXEC length or loss counters")
    if dropped:
        raise ValueError(f"lossy EXEC capture: attempted={attempted} retained={count} dropped={dropped}")

    jobs = {}
    last_time = 0
    for ns, seq, va, kind, chid, index, length, flags, status in RECORD.iter_unpack(raw[HEADER.size:]):
        stage = KINDS.get(kind)
        if stage is None or not seq or ns < last_time or status > 0:
            raise ValueError("invalid EXEC record metadata")
        last_time = ns
        if stage != "push" and (va or length or flags):
            raise ValueError("nonzero descriptor fields on EXEC event")
        if stage in ("request", "copied", "push", "run_begin") and status:
            raise ValueError("unexpected EXEC event status")
        if stage == "request":
            if jobs and seq != next(reversed(jobs)) + 1:
                raise ValueError("nonconsecutive EXEC request sequence")
            jobs[seq] = {"seq": seq, "channel": chid, "push_count": index,
                         "time_ns": ns, "pushes": []}
            continue
        job = jobs.get(seq)
        if job is None or job["channel"] != chid or stage in job:
            raise ValueError("unpaired, duplicate or mismatched EXEC event")
        if stage == "push":
            if "copied" not in job or "submit" in job or "return" in job:
                raise ValueError("EXEC descriptor outside its copied-array window")
            if index != len(job["pushes"]) or index >= job["push_count"]:
                raise ValueError("missing or out-of-order EXEC descriptor")
            job["pushes"].append({"index": index, "time_ns": ns, "va": va,
                                  "length": length, "flags": flags})
            continue
        if stage == "copied" and (index != job["push_count"] or "return" in job):
            raise ValueError("copied EXEC count differs from request")
        if stage == "submit" and ("copied" not in job or "return" in job
                                  or len(job["pushes"]) != job["push_count"]):
            raise ValueError("EXEC submit lacks its copied descriptor array")
        if stage in ("run_begin", "run_end"):
            submit = job.get("submit")
            if submit is None or submit["status"] or index != submit["index"]:
                raise ValueError("EXEC run lacks its successful submit")
            if stage == "run_begin" and "run_end" in job:
                raise ValueError("EXEC run began after ending")
            if stage == "run_end" and not status and "run_begin" not in job:
                raise ValueError("successful EXEC run lacks its begin marker")
        job[stage] = {"time_ns": ns, "status": status, "index": index}

    for job in jobs.values():
        result = job.get("return")
        if result is None:
            raise ValueError("EXEC ioctl return pending at snapshot")
        if "copied" in job and len(job["pushes"]) != job["push_count"]:
            raise ValueError("incomplete copied EXEC array")
        if not result["status"]:
            if not job.get("submit") or job["submit"]["status"]:
                raise ValueError("successful EXEC ioctl lacks successful submit")
            if "run_end" not in job:
                raise ValueError("submitted EXEC job still pending at snapshot")
        elif "run_end" in job or "run_begin" in job:
            raise ValueError("failed EXEC ioctl unexpectedly has run markers")

    return {"format": "r535-exec-v1", "epoch": epoch, "attempted": attempted,
            "retained": count, "dropped": dropped,
            "sha256": hashlib.sha256(raw).hexdigest(), "jobs": list(jobs.values())}


def join_ring(exec_report: dict, raw_ring: bytes) -> dict:
    ring = decode_ring(raw_ring)
    if not ring["complete"]:
        raise ValueError("lossy v7 FIFO capture")
    matches = []
    used = set()
    for job in exec_report["jobs"]:
        if job["return"]["status"]:
            continue
        if job["run_end"]["status"]:
            raise ValueError(f"EXEC job {job['seq']} failed during run")
        begin = job["run_begin"]["time_ns"]
        end = job["run_end"]["time_ns"]
        runlist = job["submit"]["index"]
        keys = [(p["va"], p["length"], p["flags"]) for p in job["pushes"]]
        if any(flags & ~1 for _, _, flags in keys):
            raise ValueError("EXEC flags cannot be correlated to the v7 FIFO ABI")
        key_set = set(keys)
        candidates = [(i, r) for i, r in enumerate(ring["records"])
                      if r["chid"] == job["channel"] and r["runlist"] == runlist
                      and begin <= r["time_ns"] <= end
                      and (r["push_va"], r["push_bytes"], int(r["no_prefetch"])) in key_set]
        if ([(r["push_va"], r["push_bytes"], int(r["no_prefetch"])) for _, r in candidates] != keys
                or any(i in used for i, _ in candidates)):
            raise ValueError(f"missing or ambiguous v7 FIFO join for EXEC sequence {job['seq']}")
        used.update(i for i, _ in candidates)
        matches.extend({"seq": job["seq"], "push_index": index, "ring_record": i, **r}
                       for index, (i, r) in enumerate(candidates))
    return {"ring_epoch": ring["epoch"], "ring_sha256": hashlib.sha256(raw_ring).hexdigest(),
            "matches": matches, "unmatched_ring_records": ring["count"] - len(used)}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exec_snapshot", type=Path)
    parser.add_argument("--ring", type=Path, help="same-phase Nouveau v7 ring snapshot")
    args = parser.parse_args()
    try:
        report = decode(args.exec_snapshot.read_bytes())
        if args.ring is not None:
            report["ring_join"] = join_ring(report, args.ring.read_bytes())
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
