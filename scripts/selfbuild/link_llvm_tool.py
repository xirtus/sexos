#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Relink accidental displacement hits by moving their functions in lld's input order."""
import argparse
from bisect import bisect_right
from collections import Counter
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import key_bytes


def function_order(raw, nm, hits):
    """Find an orderable symbol for each function and the functions containing hits."""
    table = subprocess.check_output(
        [nm, "--defined-only", "--numeric-sort", "--print-size", "--format=posix", raw],
        text=True,
    )
    rows = []
    names = Counter()
    for line in table.splitlines():
        fields = line.rsplit(maxsplit=3)
        if len(fields) != 4:
            continue
        name, kind, address, size = fields
        names[name] += 1
        if kind in {"t", "T", "W", "w"} and int(size, 16):
            rows.append((int(address, 16), name, int(size, 16)))

    # A name appearing in multiple input sections would also reorder unrelated
    # functions. Use the widest unique alias at a shared address so even a hit
    # beyond a shorter alias is attributed to its containing function.
    groups = {}
    for address, name, size in rows:
        if names[name] == 1 and (address not in groups or size > groups[address][1]):
            groups[address] = (name, size)
    starts = sorted(groups)
    order = [groups[address][0] for address in starts]
    affected = set()
    for _, hit in hits:
        index = bisect_right(starts, hit) - 1
        if index >= 0 and hit < starts[index] + groups[starts[index]][1]:
            affected.add(index)
    return order, sorted(affected)


def neighbor_order(order, affected, distance):
    """Rotate a short span at each hit. Other ordered symbols keep their positions."""
    candidate = order.copy()
    for i in affected:
        j = i + distance
        if 0 <= j < len(candidate):
            candidate.insert(j, candidate.pop(candidate.index(order[i])))
    return candidate


def link_tool(raw, output, nm, strip, build, order_file):
    # The first ordered link establishes a baseline. Local and anonymous symbols
    # without unique names need not keep their position in lld's default layout.
    order = None
    best = None
    candidates = iter(())
    for attempt in range(17):
        if order is not None:
            order_file.write_text("\n".join(order) + "\n")
        build(order_file if order is not None else None)
        subprocess.run([strip, "--strip-all", "-o", output, raw], check=True)
        hits = key_bytes.scan(output)
        if not hits:
            print(f"[llvm-sexos] {output}: key_bytes=clean (link {attempt + 1})", flush=True)
            return
        addresses = ", ".join(hex(addr) for _, addr in hits)
        print(f"[llvm-sexos] {output}: {len(hits)} refused hits at {addresses}", flush=True)
        if order is None:
            order, _ = function_order(raw, nm, hits)
            continue
        if best is None or len(hits) < best:
            best = len(hits)
            best_order, affected = function_order(raw, nm, hits)
            candidates = (
                neighbor_order(best_order, affected, distance)
                for distance in (1, -1, 2, -2, 4, -4, 8, -8)
            )
        order = next((candidate for candidate in candidates if candidate != best_order), None)
        if order is None:
            break
    raise SystemExit(f"{output}: unable to find a clean function layout")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--nm", required=True)
    parser.add_argument("--strip", required=True)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if not args.command or args.command[0] != "--" or len(args.command) < 2:
        parser.error("expected -- followed by a cargo build command")
    def build(order_file):
        env = os.environ.copy()
        env.pop("SEXOS_LLVM_SYMBOL_ORDER", None)
        if order_file is not None:
            env["SEXOS_LLVM_SYMBOL_ORDER"] = str(order_file)
        subprocess.run(args.command[1:], env=env, check=True)

    with TemporaryDirectory() as tmp:
        link_tool(args.raw, args.output, args.nm, args.strip, build, Path(tmp) / "order.txt")


if __name__ == "__main__":
    main()
