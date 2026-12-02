#!/usr/bin/env python3
"""Drain a probe's text output while retaining a bounded prefix and count."""
import argparse
import hashlib
import json
import os
import sys


def capture(src, destination, limit):
    total = 0
    saved = 0
    digest = hashlib.sha256()
    with open(destination, "wb", buffering=0) as out:
        os.chmod(destination, 0o600)
        while True:
            block = src.read(65536)
            if not block:
                break
            total += len(block)
            keep = block[: max(0, limit - saved)]
            if keep:
                out.write(keep)
                digest.update(keep)
                saved += len(keep)
    return {
        "total_bytes": total,
        "retained_bytes": saved,
        "dropped_bytes": total - saved,
        "truncated": total != saved,
        "retained_sha256": digest.hexdigest(),
    }


def main():
    p = argparse.ArgumentParser()
    p.add_argument("destination")
    p.add_argument("receipt")
    p.add_argument("--limit", type=int, default=512 * 1024)
    args = p.parse_args()
    if args.limit < 1 or args.limit > 1024 * 1024:
        p.error("limit must be 1..1048576")
    result = capture(sys.stdin.buffer, args.destination, args.limit)
    with open(args.receipt, "w", encoding="utf-8") as out:
        json.dump(result, out, sort_keys=True)
        out.write("\n")


if __name__ == "__main__":
    main()
