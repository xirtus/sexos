#!/usr/bin/env python3
"""Join the two startup C67D owner updates to notifier and FE observations.

Reads only startup/hdmi.bin from a preserved R535 HDMI boot bundle. The raw
EDID and RPC files are outside this extraction. Uninstrumented fields are not
invented; the report names them UNOBSERVED.
"""
import argparse
import hashlib
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "worker"))
from decode_hdmi import decode  # noqa: E402

TARGETS = ((42, 96), (96, 110))


def record(event):
    payload = bytes.fromhex(event["payload_hex"])
    return {"record_offset": event["offset"],
            "monotonic_ns": event["monotonic_ns"], "kind": event["kind"],
            "class": f"0x{event['class']:04x}", "channel": event["channel"],
            "a": f"0x{event['a']:08x}", "b": f"0x{event['b']:08x}",
            "c": f"0x{event['c']:08x}", "d": f"0x{event['d']:08x}",
            "payload_start": event["offset"] + 48,
            "payload_end_exclusive": event["offset"] + 48 + len(payload),
            "payload_sha256": hashlib.sha256(payload).hexdigest(),
            "payload_dwords_le": [f"0x{x:08x}" for x in event["payload_dwords_le"]]
            if event["payload_dwords_le"] is not None else None}


def fe_runs(events):
    runs = []
    for e in events:
        if e["kind"] != "fe" or e["payload_hex"]:
            continue
        value = f"0x{e['a']:08x}"
        if not runs or runs[-1]["raw_status"] != value:
            runs.append({"raw_status": value, "samples": 0,
                         "first_sample_index": e["b"],
                         "first_record_offset": e["offset"],
                         "first_monotonic_ns": e["monotonic_ns"]})
        run = runs[-1]
        run["samples"] += 1
        run["last_sample_index"] = e["b"]
        run["last_record_offset"] = e["offset"]
        run["last_monotonic_ns"] = e["monotonic_ns"]
    return runs


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("bundle", type=Path)
    args = parser.parse_args()
    snapshot = args.bundle / "startup" / "hdmi.bin"
    data = decode(snapshot, False)
    if data["dropped"] or data["truncated"]:
        raise ValueError("startup recorder loss")
    events = data["events"]
    output = {"boot_id": args.bundle.name, "snapshot_sha256": data["snapshot_sha256"],
              "snapshot_bytes": data["snapshot_bytes"], "snapshot_records": data["records"],
              "dropped": 0, "truncated": 0, "joins": [],
              "unobserved": ["GSP-internal display decisions", "full saved RM SOR map",
                             "unsampled FE transitions between poll iterations",
                             "electrical scanout state"]}
    for before, after in TARGETS:
        matches = [(i, e) for i, e in enumerate(events)
                   if e["kind"] == "push" and e["class"] == 0xc67d
                   and (e["a"], e["b"]) == (before, after)]
        if len(matches) != 1:
            raise ValueError(f"expected one C67D {before}->{after} push")
        index, push = matches[0]
        prior = events[:index]
        init = [e for e in prior if e["kind"] == "notifier" and e["b"] == 0 and e["a"] in (2, 3)]
        if len(init) < 2 or [e["a"] for e in init[-2:]] != [2, 3]:
            raise ValueError("missing paired notifier initialization")
        wait_start = next((e for e in events[index + 1:] if e["kind"] == "notifier"
                           and e["a"] == 0 and e["b"] == 0), None)
        wait_end = next((e for e in events[index + 1:] if e["kind"] == "notifier"
                         and e["a"] == 1 and e["b"] == 0), None)
        if wait_start is None or wait_end is None or not (push["offset"] < wait_start["offset"] < wait_end["offset"]):
            raise ValueError("missing ordered notifier wait")
        pub = [e for e in events if push["offset"] < e["offset"] < wait_start["offset"]
               and e["kind"] == "fe" and e["payload_hex"]]
        if len(pub) != 1:
            raise ValueError("missing unique FE publication sample")
        polls = [e for e in events if wait_start["offset"] < e["offset"] < wait_end["offset"]
                 and e["kind"] == "fe" and not e["payload_hex"]]
        if len(polls) != wait_end["c"] or [e["b"] for e in polls] != list(range(len(polls))):
            raise ValueError("poll indexes disagree with notifier wait count")
        prev_window = next((e for e in reversed(prior) if e["kind"] == "push"
                            and e["class"] == 0xc67e), None)
        output["joins"].append({
            "put_dwords": [before, after], "core_push": record(push),
            "notifier_init_before": record(init[-2]),
            "notifier_init_after": record(init[-1]),
            "preceding_window_push": record(prev_window) if prev_window and before == 96 else None,
            "publication_fe": record(pub[0]),
            "notifier_wait_begin": record(wait_start),
            "fe_poll_runs": fe_runs(polls),
            "fe_poll_count": len(polls),
            "fe_bit27_samples": sum(bool(e["a"] & (1 << 27)) for e in polls),
            "notifier_wait_end": record(wait_end),
            "push_to_notifier_end_ns": wait_end["monotonic_ns"] - push["monotonic_ns"],
        })
    print(json.dumps(output, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
