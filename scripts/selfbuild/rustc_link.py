#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Link a SexOS rustc with a deterministic executable-byte layout search.

The kernel rejects WRPKRU/XRSTOR/XRSTORS byte triples anywhere in executable
pages, including bytes inside a harmless RIP displacement. LLD's section
shuffle changes those displacements without changing code semantics. This
wrapper tries seeds in order and accepts only a kernel-safe ELF.
"""

import os
from pathlib import Path
import hashlib
import json
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from key_bytes import ranges, refused, scan  # noqa: E402


def output_path(args: list[str]) -> Path:
    for index, arg in enumerate(args):
        if arg == "-o" and index + 1 < len(args):
            return Path(args[index + 1])
        if arg.startswith("-o") and len(arg) > 2:
            return Path(arg[2:])
    raise SystemExit("SexOS rustc linker: missing -o output")


def fast_scan(path: Path) -> list[tuple[str, int]]:
    """Use the shared scanner's ELF ranges and rule with a C-level byte search."""
    data = path.read_bytes()
    found = []
    for segment, offset, size, address in ranges(str(path)):
        code = data[offset:offset + size]
        start = 0
        while (at := code.find(b"\x0f", start)) >= 0:
            if at + 2 < len(code) and refused(code[at + 1], code[at + 2]):
                found.append((segment, address + at if address else at))
            start = at + 1
    return found


def main() -> int:
    if len(sys.argv) == 3 and sys.argv[1] == "--check":
        bad = scan(sys.argv[2])
        for segment, address in bad:
            print(f"{sys.argv[2]}: {segment} {address:#x}")
        return 1 if bad else 0

    lld = os.environ.get("SEXOS_RUSTC_LLD")
    if not lld:
        raise SystemExit("SexOS rustc linker: SEXOS_RUSTC_LLD is unset")
    args = sys.argv[1:]
    output = output_path(args)
    for seed in range(1, 257):
        shuffle = [f"--shuffle-sections=.rodata*={seed}", f"--shuffle-sections=.text*={seed}"]
        result = subprocess.run([lld, *args, *shuffle], capture_output=True)
        if result.returncode:
            sys.stdout.buffer.write(result.stdout)
            sys.stderr.buffer.write(result.stderr)
            return result.returncode
        bad = fast_scan(output)
        if not bad:
            # The common repository gate is the final authority before Cargo
            # accepts this output; the fast path only speeds up seed search.
            if scan(str(output)):
                raise SystemExit("SexOS rustc linker: scanner disagreement")
            proof = os.environ.get("SEXOS_RUSTC_LINK_PROOF")
            if proof and output.name.startswith("rustc_main-"):
                Path(proof).write_text(json.dumps({
                    "seed": seed,
                    "output": str(output),
                    "sha256": hashlib.sha256(output.read_bytes()).hexdigest(),
                }, indent=2) + "\n")
            print(f"SexOS rustc linker: safe section shuffle seed={seed}", file=sys.stderr)
            return 0
        if seed == 1 or seed % 16 == 0:
            print(f"SexOS rustc linker: seed={seed} refused-byte hits={len(bad)}", file=sys.stderr)
    print("SexOS rustc linker: no safe section layout among 256 seeds", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
