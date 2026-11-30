#!/usr/bin/env python3
"""Yardstick: Bobbin's sm_86 code against NVIDIA's ptxas on the same kernels.

Usage: satin_ptxas_compare.py PTXAS NVDISASM CLANG BOBBIN_OUT_DIR BENCH_DIR
BOBBIN_OUT_DIR holds zebra_X.bin (raw sm_86 code from Bobbin); BENCH_DIR holds X.cu, the
CUDA-C ports of Zebra's GLSL kernels. Each X.cu is built with clang (CUDA to PTX, no CUDA
SDK) and ptxas (PTX to cubin). Both machine-code streams are then read back through
nvdisasm and measured the same way: instruction count, registers, size of the hot loop,
and two cycle estimates from the scheduling control bits. It is a report, not a gate:
exit 0 unless a tool crashes. nvdisasm, ptxas and clang are only run here, never shipped.

sm_86 control bits are the top 23 bits of the 128-bit instruction: stall 105..108,
yield 109, write barrier 110..112, read barrier 113..115, wait mask 116..121, reuse
122..125.
"""
import pathlib
import re
import subprocess
import sys
import tempfile

LAT = {"LDG": 400, "LDS": 30, "SHFL": 30, "MUFU": 20, "S2R": 20}
READ_BARRIER_LAT = 10
DEFAULT_LAT = 20


def run(cmd):
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode != 0:
        raise RuntimeError(f"{' '.join(map(str, cmd))} failed:\n{r.stdout}{r.stderr}")
    return r


class Insn:
    def __init__(self, addr, text, word):
        self.addr = addr
        self.text = text
        self.word = word
        self.op = re.sub(r"^@!?U?P\w+\s+", "", text).split()[0].split(".")[0]
        self.stall = (word >> 105) & 0xF
        self.wbar = (word >> 110) & 0x7
        self.rbar = (word >> 113) & 0x7
        self.wait = (word >> 116) & 0x3F
        self.target = None


def parse(nvdisasm_text):
    """Instructions of the .text section (nvdisasm -hex output), labels resolved."""
    insns, labels, pending = [], {}, []
    lines = nvdisasm_text.splitlines()
    i = 0
    while i < len(lines):
        ln = lines[i]
        m = re.match(r"\s*\.L_\w+:", ln)
        if m:
            pending.append(ln.strip().rstrip(":"))
        m = re.match(r"\s*/\*([0-9a-f]{4,})\*/\s+(.*?)\s*;\s*/\*\s*0x([0-9a-f]{16})\s*\*/", ln)
        if m and i + 1 < len(lines):
            hi = re.search(r"/\*\s*0x([0-9a-f]{16})\s*\*/", lines[i + 1])
            if hi:
                for p in pending:
                    labels[p] = int(m.group(1), 16)
                pending = []
                text = re.sub(r"\s+", " ", m.group(2)).strip()
                insns.append(Insn(int(m.group(1), 16), text, int(m.group(3), 16) | (int(hi.group(1), 16) << 64)))
                i += 1
        i += 1
    by_addr = {x.addr: n for n, x in enumerate(insns)}
    for x in insns:
        if x.op == "BRA":
            m = re.search(r"`\((\.L_\w+)\)", x.text)
            if m:
                x.target = by_addr.get(labels.get(m.group(1)))
            else:
                m = re.search(r"\b0x([0-9a-f]+)\b", x.text)
                if m:
                    x.target = by_addr.get(int(m.group(1), 16))
    return insns


def strip_padding(insns):
    """Drop trailing NOPs and BRA-to-self (what the assembler pads the section with)."""
    n = len(insns)
    while n and (insns[n - 1].op == "NOP" or (insns[n - 1].op == "BRA" and insns[n - 1].target == n - 1)):
        n -= 1
    return insns[:n]


def used_registers(insns):
    """Highest Rn + 1, ignoring RZ. Counts the upper half of a 64-bit address or WIDE result."""
    top = -1
    for x in insns:
        body = re.sub(r"^@!?U?P\w+\s+", "", x.text)
        for m in re.finditer(r"\bR(\d+)\b", body):
            top = max(top, int(m.group(1)))
        if x.op in ("LDG", "STG", "LD", "ST", "ATOMG", "RED"):
            for m in re.finditer(r"\[R(\d+)", body):
                top = max(top, int(m.group(1)) + 1)
        if "WIDE" in body.split()[0]:
            m = re.search(r"\bR(\d+)\b", body)
            if m:
                top = max(top, int(m.group(1)) + 1)
    return top + 1


def hot_loop(insns):
    """(start, end) of the biggest innermost loop (backward-branch target..branch), or None."""
    loops = [(x.target, n) for n, x in enumerate(insns) if x.op == "BRA" and x.target is not None and x.target < n]
    inner = [(s, e) for s, e in loops if not any((s2, e2) != (s, e) and s <= s2 and e2 <= e for s2, e2 in loops)]
    return max(inner, key=lambda se: se[1] - se[0]) if inner else None


def cycles(body):
    """(issue cycles, single-warp latency) of the instructions walked once in order."""
    issue = sum(x.stall for x in body)
    ready = [0] * 6
    t = 0       # earliest issue time of the next instruction
    end = 0
    for x in body:
        at = t
        for k in range(6):
            if x.wait >> k & 1:
                at = max(at, ready[k])
        lat = LAT.get(x.op, DEFAULT_LAT)
        if x.wbar < 6:
            ready[x.wbar] = at + lat
        if x.rbar < 6:
            ready[x.rbar] = max(ready[x.rbar], at + READ_BARRIER_LAT)
        t = at + x.stall
        end = max(end, t)
    return issue, max(end, max(ready))


def measure(insns):
    insns = strip_padding(insns)
    loop = hot_loop(insns)
    body = insns[loop[0]:loop[1] + 1] if loop else insns
    issue, lat = cycles(body)
    return {"instrs": len(insns), "loop": len(body) if loop else 0, "issue": issue, "latency": lat,
            "whole": loop is None, "regs": used_registers(insns)}


def ratio(a, b):
    return f"{a / b:.2f}x" if b else "n/a"


def main():
    if len(sys.argv) != 6:
        print(__doc__)
        return 2
    ptxas, nvdisasm, clang, out_dir, bench = sys.argv[1:]
    out_dir, bench = pathlib.Path(out_dir), pathlib.Path(bench)
    rows = []
    with tempfile.TemporaryDirectory(prefix="satin-ptxas.") as tmp:
        tmp = pathlib.Path(tmp)
        for b in sorted(out_dir.glob("zebra_*.bin")):
            name = b.stem[len("zebra_"):]
            src = bench / f"{name}.cu"
            if not src.exists():
                continue
            ours = measure(parse(run([nvdisasm, "--binary", "SM86", "-hex", str(b)]).stdout))
            # Twice: with clang's loop unrolling off, so the loops have Bobbin's shape and
            # the numbers compare code quality; and at full -O3 for what ptxas reaches.
            builds = {}
            for tag, extra in (("same", ["-fno-unroll-loops"]), ("o3", [])):
                ptx, cubin = tmp / f"{name}.{tag}.ptx", tmp / f"{name}.{tag}.cubin"
                run([clang, "-x", "cuda", "--cuda-device-only", "-nocudainc", "-nocudalib", "--cuda-gpu-arch=sm_86",
                     "-Xclang", "-target-feature", "-Xclang", "+ptx80", "-I", str(bench), "-O3", *extra,
                     "-S", str(src), "-o", str(ptx)])
                v = run([ptxas, "-arch=sm_86", "-O3", "-v", str(ptx), "-o", str(cubin)])
                m = re.search(r"Used (\d+) registers", v.stderr + v.stdout)
                builds[tag] = (measure(parse(run([nvdisasm, "-hex", str(cubin)]).stdout)), int(m.group(1)) if m else 0)
            rows.append((name, ours, builds))
    if not rows:
        print("[satin.ptxas] no kernels in both Bobbin's output and the bench directory")
        return 0
    for name, o, builds in rows:
        t, treg = builds["same"]
        u, _ = builds["o3"]
        whole = " (no loop: whole kernel)" if o["whole"] or t["whole"] else ""
        print(f"[satin.ptxas] {name}: instrs {o['instrs']} vs {t['instrs']} ({ratio(o['instrs'], t['instrs'])}), "
              f"regs {o['regs']} vs {treg} ({ratio(o['regs'], treg)}), "
              f"loop {o['loop']} vs {t['loop']} ({ratio(o['loop'], t['loop'])}), "
              f"issue cyc {o['issue']} vs {t['issue']} ({ratio(o['issue'], t['issue'])}), "
              f"latency cyc {o['latency']} vs {t['latency']} ({ratio(o['latency'], t['latency'])}){whole}"
              f" | unrolled -O3: instrs {u['instrs']} ({ratio(o['instrs'], u['instrs'])}), loop {u['loop']} "
              f"({ratio(o['loop'], u['loop'])}), issue {u['issue']} ({ratio(o['issue'], u['issue'])}), "
              f"latency {u['latency']} ({ratio(o['latency'], u['latency'])})")
    print("[satin.ptxas] columns are ours vs ptxas with loop unrolling off (same loop shape); loop = innermost "
          "loop's instruction count; cycles are per hot-loop iteration (single warp, sum of stalls / scoreboard "
          "walk); the unrolled -O3 build shows what unrolling adds (Bobbin unrolls loops of 8 trips or fewer since V3.1, so "
          "compare unrolled kernels such as matvec against that column)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
