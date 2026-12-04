#!/usr/bin/env python3
"""Compare complete recorded HDMI pushes across two bounded sink captures.

Reads only startup/hdmi.bin and first-modeset/hdmi.bin; never reads EDID/RPC.
The second capture may stop before flip2. Method parsing uses the pinned
NV06C push-header format via export_display_map.py.
"""
import argparse
import hashlib
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "worker"))
from decode_hdmi import decode  # noqa: E402
from export_display_map import methods  # noqa: E402

PHASES = ("startup", "first-modeset")


def pushes(bundle, phase):
    data = decode(bundle / phase / "hdmi.bin", False)
    if data["dropped"] or data["truncated"]:
        raise ValueError(f"loss in {bundle.name}/{phase}")
    result = []
    for e in data["events"]:
        if e["kind"] != "push":
            continue
        payload = bytes.fromhex(e["payload_hex"])
        result.append({"record_offset": e["offset"],
                       "payload_start": e["offset"] + 48,
                       "payload_end_exclusive": e["offset"] + 48 + len(payload),
                       "class": f"0x{e['class']:04x}",
                       "put_before": e["a"], "put_after": e["b"],
                       "get_before": e["c"], "get_after": e["d"],
                       "payload_sha256": hashlib.sha256(payload).hexdigest(),
                       "payload_hex": payload.hex(),
                       "payload_dwords_le": [f"0x{x:08x}" for x in e["payload_dwords_le"]],
                       "ordered_methods": methods(e["payload_dwords_le"])})
    return {"snapshot_sha256": data["snapshot_sha256"],
            "snapshot_bytes": data["snapshot_bytes"],
            "records": data["records"], "kinds": data["kinds"],
            "dropped": 0, "truncated": 0, "pushes": result}


def writes(push):
    return [(g["subchannel"], item["method"], item["data"])
            for g in push["ordered_methods"] for item in g["writes"]]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("reference", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    out = {"reference_boot": args.reference.name,
           "candidate_boot": args.candidate.name, "phases": []}
    for phase in PHASES:
        a = pushes(args.reference, phase)
        b = pushes(args.candidate, phase)
        pairs = []
        for klass in ("0xc67d", "0xc67e"):
            left = [p for p in a["pushes"] if p["class"] == klass]
            right = [p for p in b["pushes"] if p["class"] == klass]
            for index, (x, y) in enumerate(zip(left, right)):
                lw, rw = writes(x), writes(y)
                changed = []
                for i in range(max(len(lw), len(rw))):
                    l = lw[i] if i < len(lw) else None
                    r = rw[i] if i < len(rw) else None
                    if l != r:
                        changed.append({"write_index": i, "reference": l, "candidate": r})
                pairs.append({"class": klass, "class_ordinal": index,
                              "reference_put": [x["put_before"], x["put_after"]],
                              "candidate_put": [y["put_before"], y["put_after"]],
                              "reference_sha256": x["payload_sha256"],
                              "candidate_sha256": y["payload_sha256"],
                              "payload_byte_equal": x["payload_hex"] == y["payload_hex"],
                              "changed_ordered_writes": changed})
        out["phases"].append({"phase": phase, "reference": a, "candidate": b,
                              "push_pairs": pairs})
    print(json.dumps(out, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
