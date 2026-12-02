#!/usr/bin/env python3
"""Decode a Nouveau R535 v5 binary boot capture."""
import argparse
import hashlib
import json
import struct
from pathlib import Path

CAPACITY = 64 * 1024
CAPTURE_LIMIT = 8 * 1024
HEADER = struct.Struct("<8sIIII")
RECORD = struct.Struct("<QIIII")
RPC = struct.Struct("<8I")
MAILBOX = struct.Struct("<Qq10I")
TRANSITION = struct.Struct("<QII")
KINDS = {
    1: "request",
    2: "reply",
    3: "event",
    4: "mailbox",
    5: "sec2_begin",
    6: "sec2_end",
}
V4_INIT_DONE_RESULT = 0x59


def decode(raw, v4_event=None):
    if len(raw) < HEADER.size or len(raw) > CAPACITY:
        raise ValueError("bad snapshot length")
    magic, capacity, used, dropped, truncated = HEADER.unpack_from(raw)
    if magic != b"R535V5\0\0" or capacity != CAPACITY - HEADER.size:
        raise ValueError("bad snapshot header")
    if used != len(raw) - HEADER.size:
        raise ValueError("snapshot length differs from recorded usage")

    records = []
    observed_truncations = 0
    offset = HEADER.size
    while offset < len(raw):
        if len(raw) - offset < RECORD.size:
            raise ValueError("short record header")
        ns, kind, function, original, captured = RECORD.unpack_from(raw, offset)
        offset += RECORD.size
        if captured != min(original, CAPTURE_LIMIT) or offset + captured > len(raw):
            raise ValueError("bad record length")
        data = raw[offset:offset + captured]
        offset += captured
        observed_truncations += captured < original
        if kind not in KINDS:
            raise ValueError(f"unknown record kind {kind}")
        record = {
            "kind": KINDS[kind],
            "monotonic_ns": ns,
            "function": function,
            "original_bytes": original,
            "captured_bytes": captured,
        }
        if kind in (1, 2, 3):
            if len(data) < RPC.size:
                raise ValueError("short RPC header")
            version, signature, length, wire_fn, result, private, seq, _ = RPC.unpack_from(data)
            expected_kind = 1 if kind == 1 else (2 if function in (72, 73) else 3)
            if wire_fn != function or function not in (72, 73, 4097, 4098) or kind != expected_kind:
                raise ValueError("record function differs from wire RPC header")
            payload = data[RPC.size:]
            record.update(
                header_version=version, signature=signature, wire_length=length,
                result=result, result_private=private, sequence=seq,
                payload_sha256=hashlib.sha256(payload).hexdigest(),
            )
            if kind == 3 and function == 4097:
                record["matches_v4_init_done_result"] = result == private == V4_INIT_DONE_RESULT
            if kind == 3 and function == 4098 and v4_event is not None:
                record["matches_v4_event_payload"] = (
                    captured == original == length and payload == v4_event
                )
        elif kind == 4:
            if len(data) != MAILBOX.size + 8 * TRANSITION.size or function != 4098:
                raise ValueError("bad mailbox record")
            (elapsed, timer, addr, mask, expected, timeout, initial,
             first, final, reads, changes, reserved) = MAILBOX.unpack_from(data)
            if reserved or addr != 0x110040 or reads < 2 or changes >= reads:
                raise ValueError("invalid mailbox metadata")
            transitions = []
            for i in range(min(changes, 8)):
                since, value, reserved = TRANSITION.unpack_from(
                    data, MAILBOX.size + i * TRANSITION.size
                )
                if reserved or since > elapsed:
                    raise ValueError("invalid mailbox transition")
                transitions.append({"since_start_ns": since, "value": value})
            record.update(
                elapsed_ns=elapsed, ptimer_result_ns=timer, address=addr, mask=mask,
                expected=expected, timeout_us=timeout, pre_read=initial, first=first,
                final=final, reads=reads, changes=changes, transitions=transitions,
                unrecorded_changes=max(changes - 8, 0),
            )
        elif kind in (5, 6):
            if function or len(data) != (8 if kind == 5 else 12):
                raise ValueError("bad SEC2 record")
            record["mailbox0"], record["mailbox1"] = struct.unpack_from("<II", data)
            if kind == 6:
                record["return"] = struct.unpack_from("<i", data, 8)[0]
        records.append(record)

    if observed_truncations != truncated:
        raise ValueError("record truncation count disagrees with header")
    sequencer = next(
        (r for r in records if r["kind"] == "event" and r["function"] == 4098), None
    )
    mailbox = next((r for r in records if r["kind"] == "mailbox"), None)
    return {
        "format": 5,
        "snapshot_sha256": hashlib.sha256(raw).hexdigest(),
        "used_bytes": used,
        "capacity_bytes": capacity,
        "dropped_records": dropped,
        "truncated_records": truncated,
        "first_event_to_mailbox_ns": (
            mailbox["monotonic_ns"] - sequencer["monotonic_ns"]
            if sequencer and mailbox else None
        ),
        "records": records,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshot", type=Path)
    parser.add_argument("--v4-event", type=Path)
    args = parser.parse_args()
    try:
        with args.snapshot.open("rb") as stream:
            raw = stream.read(CAPACITY + 1)
        v4_event = args.v4_event.read_bytes() if args.v4_event else None
        print(json.dumps(decode(raw, v4_event), indent=2))
    except (OSError, ValueError) as exc:
        parser.exit(1, f"{exc}\n")


if __name__ == "__main__":
    main()
