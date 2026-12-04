#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
"""Decode captured bytes offline using the checked-in NVIDIA class headers."""
import argparse
import hashlib
import json
import re
import struct
from pathlib import Path

# Bounded diagnostic chunk size, below C56F's 21-bit dword count.
MAX_PUSH_BYTES = 256 * 1024
QMD_BYTES = 256
QMD_HEADER = (
    Path(__file__).resolve().parents[4] / "crates/sex-satin/nvidia-classes/clc7c0qmd.h"
)
MODERN_METHODS = {1: "INC", 3: "NON_INC", 4: "IMMEDIATE", 5: "ONE_INC"}
FIXED_QMD_FIELD = re.compile(
    r"^#define NVC7C0_QMDV03_00_(\w+)\s+MW\((\d+):(\d+)\)$", re.MULTILINE
)
INDEXED_QMD_FIELD = re.compile(
    r"^#define NVC7C0_QMDV03_00_(CONSTANT_BUFFER_\w+)\(i\)\s+"
    r"MW\(\((\d+)\+\(i\)\*(\d+)\):\((\d+)\+\(i\)\*(\d+)\)\)$",
    re.MULTILINE,
)


def decode_push(data):
    """Preserve the whole chunk if an opcode has unknown framing."""
    if not 0 < len(data) <= MAX_PUSH_BYTES or len(data) % 4:
        raise ValueError("push chunk must contain whole dwords within the capture bound")
    packets = []
    offset = 0
    undecoded = None
    while offset < len(data):
        header = struct.unpack_from("<I", data, offset)[0]
        opcode = header >> 29
        packet = {"offset": offset, "header": header}
        if header == 0:  # NVC56F_DMA_NOP
            packets.append(dict(packet, mode="NOP"))
            offset += 4
            continue
        if opcode not in MODERN_METHODS or header & (1 << 12):
            undecoded = {"offset": offset, "reason": "unsupported header"}
            break
        value = (header >> 16) & 0x1fff
        count = 0 if opcode == 4 else value
        end = offset + (count + 1) * 4
        if end > len(data):
            undecoded = {"offset": offset, "reason": "truncated payload"}
            break
        method = (header & 0xfff) << 2
        last_method = method + 4 * (
            max(0, count - 1) if opcode == 1 else int(opcode == 5 and count > 1)
        )
        if last_method > 0x3ffc:
            undecoded = {"offset": offset, "reason": "method range exceeds address field"}
            break
        packet.update(
            mode=MODERN_METHODS[opcode],
            subchannel=(header >> 13) & 7,
            method=method,
            last_method=last_method,
            arguments=[value] if opcode == 4 else list(
                struct.unpack_from(f"<{count}I", data, offset + 4)
            ),
        )
        packets.append(packet)
        offset = end
    return {"complete": undecoded is None, "undecoded": undecoded, "packets": packets}


def decode_qmd(data):
    """Report the raw values of named v03.00 fields, including invalid CB slots."""
    if len(data) != QMD_BYTES:
        raise ValueError("C7C0 QMD must contain exactly 256 bytes")
    qmd = int.from_bytes(data, "little")

    def field(high, low):
        return (qmd >> low) & ((1 << (high - low + 1)) - 1)

    source = QMD_HEADER.read_text(encoding="ascii")
    fields = {
        name: field(int(high), int(low))
        for name, high, low in FIXED_QMD_FIELD.findall(source)
    }
    version = [fields["QMD_MAJOR_VERSION"], fields["QMD_VERSION"]]
    if version != [3, 0]:
        return {"complete": False, "version": version, "fields": {}}
    slots = [{} for _ in range(8)]
    for name, high, high_stride, low, low_stride in INDEXED_QMD_FIELD.findall(source):
        for index, slot in enumerate(slots):
            slot[name] = field(int(high) + index * int(high_stride),
                               int(low) + index * int(low_stride))
    return {"complete": True, "version": version, "fields": fields, "constant_buffers": slots}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kind", choices=("push", "qmd"))
    parser.add_argument("chunk", type=Path)
    args = parser.parse_args()
    limit = MAX_PUSH_BYTES if args.kind == "push" else QMD_BYTES
    try:
        with args.chunk.open("rb") as source:
            data = source.read(limit + 1)
        result = decode_push(data) if args.kind == "push" else decode_qmd(data)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    result.update(sha256=hashlib.sha256(data).hexdigest(), raw_hex=data.hex())
    print(json.dumps(result))
    return 0 if result["complete"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
