#!/usr/bin/env python3
"""Reconstruct and inspect one SexOS fresh golden C56F ALLOC wire pair.

The v301 diagnostic logs the 32-byte R535 ALLOC header plus all 360
NV_CHANNEL_ALLOC_PARAMS bytes in 16-byte rows. This tool refuses missing,
reordered, repeated, or truncated rows. It never silently normalizes handles
or physical addresses when comparing with another capture.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import struct
from pathlib import Path

FRAME_BYTES = 392
HEADER_BYTES = 32
PARAM_BYTES = 360
FRESH_CLIENT = 0xC1D00002
DEVICE = 0xDE1D0000
GOLDEN_CHANNEL = 0xF1F00000
C56F_CLASS = 0xC56F
ALLOWED_REPLY_OUTPUTS = {0x84, 0xF0}  # R535 cid and internal group handle
META = re.compile(r"phase=golden_channel_raw side=(request|reply) bytes=(\d+) .*complete=(\d)")
ROW = re.compile(
    r"phase=golden_channel_raw_row side=(request|reply) offset=0x([0-9a-fA-F]+) data=\[([^]]+)\]"
)


class CaptureError(ValueError):
    pass


def _word(frame: bytes, at: int) -> int:
    return struct.unpack_from("<I", frame, at)[0]


def extract(text: str) -> dict[str, bytes]:
    metadata: dict[str, tuple[int, bool]] = {}
    rows: dict[str, bytearray] = {"request": bytearray(), "reply": bytearray()}
    for line in text.splitlines():
        if "[nvidia.gr.fresh_vas]" not in line:
            continue
        if match := META.search(line):
            side, length, complete = match.groups()
            if side in metadata:
                raise CaptureError(f"multiple {side} captures; supply one boot log")
            metadata[side] = (int(length), complete == "1")
        if match := ROW.search(line):
            side, at, data = match.groups()
            if side not in metadata:
                raise CaptureError(f"{side} row before capture metadata")
            offset = int(at, 16)
            if offset != len(rows[side]):
                raise CaptureError(f"{side} row gap/reorder at 0x{offset:x}, expected 0x{len(rows[side]):x}")
            words = data.split(",")
            if not 1 <= len(words) <= 16:
                raise CaptureError(f"{side} malformed row width at 0x{offset:x}")
            try:
                octets = [int(word.strip(), 16) for word in words]
            except ValueError as error:
                raise CaptureError(f"{side} malformed hex at 0x{offset:x}") from error
            if any(not 0 <= octet <= 0xFF for octet in octets):
                raise CaptureError(f"{side} out-of-range byte at 0x{offset:x}")
            rows[side].extend(octets)
    result = {}
    for side in ("request", "reply"):
        if side not in metadata:
            raise CaptureError(f"missing {side} capture")
        length, complete = metadata[side]
        if not complete or length != FRAME_BYTES or len(rows[side]) != length:
            raise CaptureError(
                f"{side} incomplete: wire={length}, rows={len(rows[side])}, complete={int(complete)}"
            )
        result[side] = bytes(rows[side])
    return result


def fields(frame: bytes) -> dict[str, int | str]:
    if len(frame) != FRAME_BYTES:
        raise CaptureError(f"expected {FRAME_BYTES} bytes, got {len(frame)}")
    params = frame[HEADER_BYTES:]
    result: dict[str, int | str] = {
        "sha256": hashlib.sha256(frame).hexdigest(),
        "client": _word(frame, 0), "parent": _word(frame, 4),
        "object": _word(frame, 8), "class": _word(frame, 12),
        "status": _word(frame, 16), "param_bytes": _word(frame, 20),
        "gpfifo_entries": _word(params, 16), "flags": _word(params, 20),
        "vas": _word(params, 28), "cid": _word(params, 0x84),
        "engine_type": _word(params, 128),
        "instance_phys": struct.unpack_from("<Q", params, 144)[0],
        "userd_phys": struct.unpack_from("<Q", params, 168)[0],
        "ramfc_phys": struct.unpack_from("<Q", params, 192)[0],
        "method_phys": struct.unpack_from("<Q", params, 216)[0],
        "internal_group": _word(params, 0xF0),
    }
    return result


def word_differences(left: bytes, right: bytes) -> list[dict[str, int | bool]]:
    if len(left) != FRAME_BYTES or len(right) != FRAME_BYTES:
        raise CaptureError("cannot compare incomplete ALLOC frames")
    return [
        {"offset": offset, "left": _word(left, offset), "right": _word(right, offset),
         "rm_output_field": offset >= HEADER_BYTES and offset - HEADER_BYTES in ALLOWED_REPLY_OUTPUTS}
        for offset in range(0, FRAME_BYTES, 4)
        if left[offset:offset + 4] != right[offset:offset + 4]
    ]


def inspect(text: str, reference: bytes | None = None) -> dict:
    pair = extract(text)
    request, reply = pair["request"], pair["reply"]
    differences = word_differences(request, reply)
    correlated = request[:16] == reply[:16]
    request_fields, reply_fields = fields(request), fields(reply)
    accepted = (
        correlated and request_fields["client"] == FRESH_CLIENT
        and request_fields["parent"] == DEVICE
        and request_fields["object"] == GOLDEN_CHANNEL
        and request_fields["class"] == C56F_CLASS
        and request_fields["status"] == 0
        and request_fields["param_bytes"] == PARAM_BYTES
        and request_fields["gpfifo_entries"] == 512
        and request_fields["flags"] == ((1 << 5) | (1 << 21))
        and request_fields["engine_type"] == 1
        and reply_fields["status"] == 0
        and reply_fields["param_bytes"] == PARAM_BYTES
        and all(change["rm_output_field"] for change in differences if change["offset"] >= HEADER_BYTES)
    )
    result = {"request": request_fields, "reply": reply_fields,
              "request_reply_word_differences": differences,
              "correlated": correlated, "accepted_backing": accepted}
    if reference is not None:
        result["reference_request_word_differences"] = word_differences(reference, request)
        result["reference_sha256"] = hashlib.sha256(reference).hexdigest()
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("serial", type=Path, help="one raw x17 serial/Tether log")
    parser.add_argument("--reference", type=Path,
                        help="optional 392-byte R535 reference request (no automatic normalization)")
    parser.add_argument("--out-dir", type=Path,
                        help="write the validated request.bin, reply.bin and report.json")
    parser.add_argument("--require-accepted", action="store_true")
    args = parser.parse_args()
    try:
        reference = args.reference.read_bytes() if args.reference else None
        serial = args.serial.read_text(errors="replace")
        result = inspect(serial, reference)
        if args.out_dir:
            frames = extract(serial)
            args.out_dir.mkdir(parents=True, exist_ok=True)
            for side, frame in frames.items():
                (args.out_dir / f"{side}.bin").write_bytes(frame)
            (args.out_dir / "report.json").write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    except (CaptureError, OSError) as error:
        parser.exit(2, f"capture error: {error}\n")
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if result["accepted_backing"] or not args.require_accepted else 1


if __name__ == "__main__":
    raise SystemExit(main())
