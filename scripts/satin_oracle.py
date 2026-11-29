#!/usr/bin/env python3
"""Disassembles Bobbin's machine code with NVIDIA's nvdisasm and compares it with
Bobbin's own listing, line by line.

Usage: satin_oracle.py NVDISASM DIR
DIR holds NAME.bin (raw sm_86 code) and NAME.sass (what Bobbin says it emitted).
nvdisasm is NVIDIA's tool from the `nvidia-cuda-nvdisasm` wheel; it is only run here
as a test oracle and is never shipped or linked.
"""
import pathlib
import re
import subprocess
import sys


def normalise(line: str) -> str:
    line = re.sub(r"/\*.*?\*/", "", line)  # addresses and hex comments
    line = line.split(";")[0]
    line = re.sub(r"\s+", " ", line).strip()
    line = re.sub(r"\s*,\s*", ", ", line)
    return line


def disassemble(tool: str, path: pathlib.Path) -> list[str] | None:
    out = subprocess.run([tool, "--binary", "SM86", str(path)], capture_output=True, text=True)
    if out.returncode != 0:
        print(f"[satin.oracle] {path.stem}: nvdisasm refused the code:\n{out.stderr}")
        return None
    lines = []
    for raw in out.stdout.splitlines():
        if "/*" not in raw or not re.search(r"/\*[0-9a-f]{4,}\*/", raw):
            continue
        text = normalise(raw)
        if text:
            lines.append(text)
    return lines


def main() -> int:
    tool, d = sys.argv[1], pathlib.Path(sys.argv[2])
    bins = sorted(d.glob("*.bin"))
    if not bins:
        print("[satin.oracle] no kernels to check")
        return 1
    bad = 0
    for b in bins:
        ours = [normalise(l) for l in b.with_suffix(".sass").read_text().splitlines() if l.strip()]
        theirs = disassemble(tool, b)
        if theirs is None:
            bad += 1
            continue
        if ours == theirs:
            print(f"[satin.oracle] {b.stem}: {len(ours)} instructions match nvdisasm")
            continue
        bad += 1
        print(f"[satin.oracle] {b.stem}: MISMATCH (bobbin | nvdisasm)")
        for n in range(max(len(ours), len(theirs))):
            o = ours[n] if n < len(ours) else "-"
            t = theirs[n] if n < len(theirs) else "-"
            mark = "  " if o == t else "!!"
            word = b.read_bytes()[n * 16:(n + 1) * 16]
            hexw = word[::-1].hex() if word else ""
            print(f"  {mark} {n * 16:04x}  {o:<48} | {t:<48} {hexw}")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
