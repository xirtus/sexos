#!/usr/bin/env python3
"""Extract one complete GSP-to-CPU message payload hexdump from a kernel log."""
import argparse
import hashlib
import pathlib
import re

HEADER = re.compile(r"gsp:msg fn:(\d+) len:0x([0-9a-f]+)/0x([0-9a-f]+) res:0x([0-9a-f]+) resp:0x([0-9a-f]+)")
ROW = re.compile(r"\bmsg: ([0-9a-f]{8}): ((?:[0-9a-f]{2} ?)+)")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("log", type=pathlib.Path)
    ap.add_argument("function", type=int)
    ap.add_argument("output", type=pathlib.Path)
    args = ap.parse_args()
    lines = args.log.read_text().splitlines()
    blocks = []
    header = None
    rows = []
    for line in lines:
        match = HEADER.search(line)
        if match:
            if header is not None:
                blocks.append((header, rows))
            header, rows = tuple(int(x, 16) if i else int(x) for i, x in enumerate(match.groups())), []
            continue
        match = ROW.search(line)
        if match and header is not None:
            rows.append((int(match.group(1), 16), bytes.fromhex(match.group(2))))
    if header is not None:
        blocks.append((header, rows))
    candidates = [(h, r) for h, r in blocks if h[0] == args.function]
    if len(candidates) != 1:
        raise SystemExit(f"expected one fn {args.function} block, found {len(candidates)}")
    (function, message_length, payload_length, result, response), rows = candidates[0]
    data = bytearray()
    for offset, chunk in rows:
        if offset != len(data):
            raise SystemExit(f"noncontiguous hexdump at {offset:#x}, expected {len(data):#x}")
        data.extend(chunk)
    if len(data) != payload_length:
        raise SystemExit(f"incomplete payload: got {len(data)}, expected {payload_length}")
    args.output.write_bytes(data)
    print(f"fn={function} message_length={message_length} payload_length={payload_length} result={result:#x} response={response:#x}")
    print(f"rows={len(rows)} bytes={len(data)} sha256={hashlib.sha256(data).hexdigest()}")


if __name__ == "__main__":
    main()
