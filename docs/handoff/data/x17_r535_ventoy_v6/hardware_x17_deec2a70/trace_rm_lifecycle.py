#!/usr/bin/env python3
"""Reconstruct the bounded R535 RM object lifetime in a v6 RPC snapshot.

This proves only the recorded control window. It cannot join v8's golden
promotion, a producer push, EXEC, or the GPU's actual GPFIFO fetch.
"""

import argparse
import hashlib
import json
import struct
from pathlib import Path


HEAD = struct.Struct("<8sIIII")
RECORD = struct.Struct("<QIIII")
RPC = struct.Struct("<8I")
LIMIT = 65512 + HEAD.size
ALLOC = 103
FREE = 10


def records(raw):
    if len(raw) < HEAD.size or len(raw) > LIMIT:
        raise ValueError("snapshot size outside the v6 recorder bound")
    magic, capacity, used, dropped, truncated = HEAD.unpack_from(raw)
    if (magic, capacity, used, dropped, truncated) != (
        b"R535V5\0\0", 65512, len(raw) - HEAD.size, 0, 0
    ):
        raise ValueError("snapshot header, size, or loss counter mismatch")
    offset = HEAD.size
    previous_ns = 0
    while offset < len(raw):
        if len(raw) - offset < RECORD.size:
            raise ValueError(f"partial record at {offset:#x}")
        ns, kind, function, original, captured = RECORD.unpack_from(raw, offset)
        end = offset + RECORD.size + captured
        if (kind not in (1, 2) or original != captured or original > 8192
                or captured < RPC.size or end > len(raw) or ns < previous_ns):
            raise ValueError(f"invalid or truncated record at {offset:#x}")
        body = raw[offset + RECORD.size:end]
        version, signature, length, wire_fn, result, private, _, _ = RPC.unpack_from(body)
        if (version != 0x03000000 or signature != 0x43505256
                or length != original or wire_fn != function):
            raise ValueError(f"RPC header mismatch at {offset:#x}")
        yield {"offset": offset, "ns": ns, "kind": kind, "function": function,
               "result": result, "private": private, "payload": body[RPC.size:]}
        offset = end
        previous_ns = ns


def lifecycle(path):
    raw = Path(path).read_bytes()
    recs = list(records(raw))
    if len(recs) % 2:
        raise ValueError("unpaired RPC record")
    live = {}
    zero_candidates = {}
    zero_frees = {}
    generations = {}
    events = []
    for request, reply in zip(recs[::2], recs[1::2]):
        fn = request["function"]
        if (request["kind"] != 1 or reply["kind"] != 2
                or reply["function"] != fn or reply["ns"] < request["ns"]
                or reply["result"] != 0 or reply["private"] != 0):
            raise ValueError(f"uncorrelated or failed RPC at {request['offset']:#x}")
        if fn == ALLOC:
            req, ack = request["payload"], reply["payload"]
            if len(req) < 32 or len(ack) < 32 or len(req) != len(ack):
                raise ValueError(f"invalid ALLOC body at {request['offset']:#x}")
            client, parent, obj, class_id, status = struct.unpack_from("<5I", req)
            if (status != 0 or ack[:16] != req[:16]
                    or struct.unpack_from("<I", ack, 16)[0] != 0):
                raise ValueError(f"unmatched ALLOC reply at {reply['offset']:#x}")
            key = (client, obj)
            if (obj != 0 and key in live) or (obj != client and (client, parent) not in live):
                raise ValueError(f"duplicate handle or unowned parent at {request['offset']:#x}")
            generation = generations.get(key, 0) + 1
            generations[key] = generation
            owner = {"parent": parent, "class": class_id, "generation": generation,
                     "allocation_offset": f"{request['offset']:#x}"}
            if obj == 0:
                zero_candidates.setdefault(client, []).append(owner)
            else:
                live[key] = owner
            event = {"action": "alloc", "client": f"{client:#010x}",
                     "parent": f"{parent:#010x}", "object": f"{obj:#010x}",
                     "class": f"{class_id:#06x}", "generation": generation,
                     "parameters": len(req) - 32}
        elif fn == FREE:
            req, ack = request["payload"], reply["payload"]
            if len(req) != 16 or len(ack) != 16 or ack[:12] != req[:12]:
                raise ValueError(f"invalid FREE body/reply at {request['offset']:#x}")
            client, _, obj, status = struct.unpack_from("<4I", req)
            if status != 0 or struct.unpack_from("<I", ack, 12)[0] != 0:
                raise ValueError(f"failed FREE at {reply['offset']:#x}")
            key = (client, obj)
            if obj == 0:
                candidates = zero_candidates.get(client, [])
                freed = zero_frees.get(client, 0)
                if not candidates or freed >= len(candidates):
                    raise ValueError(f"FREE of untracked handle zero at {request['offset']:#x}")
                # The R535 FREE body carries no parent. When two zero handles
                # coexist, the wire does not identify which object retired.
                event = {"action": "free", "client": f"{client:#010x}",
                         "object": "0x00000000", "candidate_allocations": [
                             dict(parent=f"{candidate['parent']:#010x}",
                                  class_id=f"{candidate['class']:#06x}",
                                  generation=candidate["generation"],
                                  request_offset=candidate["allocation_offset"])
                             for candidate in candidates],
                         "identity_ambiguous": len(candidates) > 1}
                zero_frees[client] = freed + 1
                if zero_frees[client] == len(candidates):
                    del zero_candidates[client]
                    del zero_frees[client]
            else:
                owner = live.get(key)
                if owner is None:
                    raise ValueError(f"FREE of untracked object at {request['offset']:#x}")
                if any(k[0] == client and k != key and v["parent"] == obj for k, v in live.items()):
                    raise ValueError(f"FREE before identified child at {request['offset']:#x}")
                live.pop(key)
                event = {"action": "free", "client": f"{client:#010x}",
                         "parent": f"{owner['parent']:#010x}", "object": f"{obj:#010x}",
                         "class": f"{owner['class']:#06x}", "generation": owner["generation"],
                         "zero_child_parent_unresolved": any(
                             candidate["parent"] == obj
                             for candidate in zero_candidates.get(client, []))}
        else:
            continue
        event.update(request_offset=f"{request['offset']:#x}",
                     reply_offset=f"{reply['offset']:#x}")
        events.append(event)
    if live or zero_candidates:
        raise ValueError("RM handles remained live or ambiguous at snapshot end")
    if sum(e["action"] == "alloc" for e in events) != 42 or len(events) != 84:
        raise ValueError("unexpected v6 ALLOC/FREE population")
    return {"source": str(path), "sha256": hashlib.sha256(raw).hexdigest(),
            "bytes": len(raw), "records": len(recs), "dropped": 0, "truncated": 0,
            "allocs": 42, "frees": 42, "live_at_end": 0, "events": events}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("copy", type=Path)
    args = parser.parse_args()
    result = {"control": lifecycle(args.control), "copy": lifecycle(args.copy)}
    first, second = (result[k]["events"] for k in ("control", "copy"))
    result["same_lifecycle_shape"] = [
        {k: v for k, v in event.items() if k not in ("request_offset", "reply_offset")}
        for event in first
    ] == [
        {k: v for k, v in event.items() if k not in ("request_offset", "reply_offset")}
        for event in second
    ]
    if not result["same_lifecycle_shape"]:
        raise ValueError("control/copy RM lifecycles differ")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
