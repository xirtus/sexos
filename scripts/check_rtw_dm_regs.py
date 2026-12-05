#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
"""Compare crates/sex-wifi-rtw/src/dm_regs.rs, rfk_regs.rs, hostif_regs.rs,
channel_regs.rs, txpwr_regs.rs, tssi_dpk_regs.rs and scan_regs.rs
with the Linux rtw89 headers.

Every `pub const NAME: T = value;` in those files carries the exact Linux
name. This script finds `#define NAME ...` (or the enum member `NAME = ...`)
in reg.h, mac.h, phy.h, core.h, fw.h, txrx.h, pci.h and cam.h of one pinned
Linux commit, evaluates it
(numbers, BIT, GENMASK, references to other defines) and compares.

Usage:
  scripts/check_rtw_dm_regs.py [--src DIR]   # DIR holds the eight headers
Without --src the headers are downloaded. Exit status 1: a constant differs
or is not in the headers. Exit status 3: the headers could not be downloaded.
"""
import argparse
import os
import re
import sys
import urllib.request

LINUX_COMMIT = "007722b8211f7b34fdf21b1e6a9c32497633ea29"
BASE = ("https://raw.githubusercontent.com/torvalds/linux/" + LINUX_COMMIT
        + "/drivers/net/wireless/realtek/rtw89/")
HEADERS = ["reg.h", "mac.h", "phy.h", "core.h", "fw.h", "txrx.h", "pci.h", "cam.h"]
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RUST = [os.path.join(ROOT, "crates", "sex-wifi-rtw", "src", name)
        for name in ("dm_regs.rs", "rfk_regs.rs", "hostif_regs.rs", "channel_regs.rs", "txpwr_regs.rs",
                     "tssi_dpk_regs.rs", "scan_regs.rs")]

CONST = re.compile(r"^pub const (\w+): (\w+) = (.+);$")
DEFINE = re.compile(r"^\s*#define\s+(\w+)\s+(.+?)\s*$")
ENUM = re.compile(r"^\s*(\w+)\s*=\s*([^,/]+),")


def genmask(h, l):
    return ((1 << (h + 1)) - 1) & ~((1 << l) - 1)


def load(src):
    text = ""
    for name in HEADERS:
        if src:
            with open(os.path.join(src, name), encoding="utf-8", errors="replace") as f:
                text += f.read() + "\n"
            continue
        try:
            with urllib.request.urlopen(BASE + name, timeout=60) as r:
                text += r.read().decode("utf-8", "replace") + "\n"
        except OSError as e:
            print("[check.rtw.dm_regs] fetch failed: %s" % e, file=sys.stderr)
            sys.exit(3)
    return text


def table(text):
    defs = {}
    for line in text.splitlines():
        m = DEFINE.match(line) or ENUM.match(line)
        if m and m.group(1) not in defs:
            defs[m.group(1)] = m.group(2).strip()
    return defs


def value(expr, defs, depth=0):
    """Evaluate a C constant expression made of numbers, BIT, GENMASK, names."""
    if depth > 8:
        raise ValueError("too deep: " + expr)
    expr = re.sub(r"/\*.*?\*/", "", expr).strip()
    expr = re.sub(r"\(u32\)", "", expr)
    expr = re.sub(r"\b(0x[0-9A-Fa-f]+|\d+)[uUlL]+\b", r"\1", expr)

    def name(m):
        n = m.group(0)
        if n in ("BIT", "GENMASK") or re.fullmatch(r"0x[0-9A-Fa-f]+|\d+", n):
            return n
        if n not in defs:
            raise ValueError("unknown name " + n)
        return "(%d)" % value(defs[n], defs, depth + 1)

    expr = re.sub(r"\b\w+\b", name, expr)
    if not re.fullmatch(r"[\w\s()+\-*|&<>~,]+", expr):
        raise ValueError("not a constant: " + expr)
    return eval(expr, {"__builtins__": {}}, {"BIT": lambda n: 1 << n, "GENMASK": genmask})


def rust_value(expr, ty):
    expr = expr.replace("genmask", "GENMASK").replace("bit(", "BIT(")
    v = eval(expr, {"__builtins__": {}}, {"BIT": lambda n: 1 << n, "GENMASK": genmask})
    return v, ty


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--src")
    args = ap.parse_args()
    defs = table(load(args.src))
    bad = 0
    checked = 0
    lines = []
    for path in RUST:
        with open(path, encoding="utf-8") as f:
            lines += f.readlines()
    for line in lines:
        m = CONST.match(line.strip())
        if not m:
            continue
        name, ty, expr = m.groups()
        ours, _ = rust_value(expr, ty)
        if name not in defs:
            print("[check.rtw.dm_regs] %s: not in the Linux headers" % name, file=sys.stderr)
            bad += 1
            continue
        try:
            theirs = value(defs[name], defs)
        except ValueError as e:
            print("[check.rtw.dm_regs] %s: %s" % (name, e), file=sys.stderr)
            bad += 1
            continue
        if ty.startswith("i"):
            ok = ours == theirs
        else:
            ok = ours == theirs & 0xFFFFFFFF
        if not ok:
            print("[check.rtw.dm_regs] %s: ours %#x, Linux %#x (%s)" % (name, ours, theirs, defs[name]),
                  file=sys.stderr)
            bad += 1
        checked += 1
    if bad:
        sys.exit(1)
    print("[check.rtw.dm_regs] %d constants match Linux %s" % (checked, LINUX_COMMIT[:12]))


if __name__ == "__main__":
    main()
