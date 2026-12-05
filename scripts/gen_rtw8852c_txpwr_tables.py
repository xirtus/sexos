#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
"""Generate crates/sex-wifi-rtw/src/txpwr_tables_8852c.rs from Linux rtw89.

The RTL8852C TX power data that `rtw8852c_set_txpwr` reads is Realtek data
published in Linux's drivers/net/wireless/realtek/rtw89/ under
"GPL-2.0 OR BSD-3-Clause":

- rtw8852c_table.c: `rtw89_8852c_txpwr_byrate[]` (the by-rate rows of
  `rtw89_8852c_byr_table`), `rtw89_8852c_tx_shape_lmt` (the v0 TX shape
  table of `rtw89_8852c_dflt_parms`), and the six limit tables
  `rtw89_8852c_txpwr_lmt_{2g,5g,6g}` / `rtw89_8852c_txpwr_lmt_ru_{2g,5g,6g}`;
- regd.c: `rtw89_ww_regd` and `rtw89_regd_map[]` (country -> regulation per
  band, function bitmap);
- core.h: the enum values and array dimensions those use;
- rtw8852c_table.c: `rtw89_8852c_trk_cfg`, the compiled-in TX power
  tracking (thermal delta swing) tables `_txpwr_track_delta_swingidx_*`
  that `_tssi_set_tmeter_tbl` reads when the firmware file carries no
  TXPWR_TRK element. The type indices stay symbolic
  (`RTW89_FW_TXPWR_TRK_TYPE_*` from tssi_dpk_regs.rs, checked against fw.h
  by check_rtw_dm_regs.py).

This script downloads the three files at one pinned Linux commit (the same
commit and rtw8852c_table.c hash as gen_rtw8852c_tables.py), checks their
SHA-256, and writes compact Rust statics. A limit table is sparse in C
(designated initialisers, every other element 0); here it is stored as the
rows that have any initialiser, each row all channels of one
(bw, ntx, rs, bf, regd[, reg6]) index, with the row's flat C index next to
it. Lookups that hit no row read 0, as the zero-filled C array does. Never
hand-edit the output: rerun this script.

Usage:
  scripts/gen_rtw8852c_txpwr_tables.py [--src DIR] [--out FILE]
  scripts/gen_rtw8852c_txpwr_tables.py --check   # regenerate and diff, exit 1 on change
--src DIR reads rtw8852c_table.c, regd.c and core.h from DIR (hash-checked).
Exit status 3 means a source could not be downloaded.
"""
import argparse
import hashlib
import os
import re
import sys
import urllib.request

LINUX_COMMIT = "007722b8211f7b34fdf21b1e6a9c32497633ea29"
SOURCES = {
    "rtw8852c_table.c": "f95717ea2c6d31eae399a270592acb261304a65e0a0bc5ccff5a14877ad76350",
    "regd.c": "01a51df6125d0befba13605a1e410124c148afdc6d68e66b868e4c61cd5d0b80",
    "core.h": "5ea42ea3f645f88e414aa59c0a10fd81e6241e43f74cfdd94f3e786010ad10ad",
}
BASE = ("https://raw.githubusercontent.com/torvalds/linux/" + LINUX_COMMIT
        + "/drivers/net/wireless/realtek/rtw89/")
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEFAULT_OUT = os.path.join(ROOT, "crates", "sex-wifi-rtw", "src", "txpwr_tables_8852c.rs")

# (C array, Rust name, dimension names in C order; the last is the channel)
LIMITS = [
    ("rtw89_8852c_txpwr_lmt_2g", "TXPWR_LMT_2G",
     ["RTW89_2G_BW_NUM", "RTW89_NTX_NUM", "RTW89_RS_LMT_NUM", "RTW89_BF_NUM", "RTW89_REGD_NUM", "RTW89_2G_CH_NUM"]),
    ("rtw89_8852c_txpwr_lmt_5g", "TXPWR_LMT_5G",
     ["RTW89_5G_BW_NUM", "RTW89_NTX_NUM", "RTW89_RS_LMT_NUM", "RTW89_BF_NUM", "RTW89_REGD_NUM", "RTW89_5G_CH_NUM"]),
    ("rtw89_8852c_txpwr_lmt_6g", "TXPWR_LMT_6G",
     ["RTW89_6G_BW_NUM", "RTW89_NTX_NUM", "RTW89_RS_LMT_NUM", "RTW89_BF_NUM", "RTW89_REGD_NUM",
      "NUM_OF_RTW89_REG_6GHZ_POWER", "RTW89_6G_CH_NUM"]),
    ("rtw89_8852c_txpwr_lmt_ru_2g", "TXPWR_LMT_RU_2G",
     ["RTW89_RU_NUM", "RTW89_NTX_NUM", "RTW89_REGD_NUM", "RTW89_2G_CH_NUM"]),
    ("rtw89_8852c_txpwr_lmt_ru_5g", "TXPWR_LMT_RU_5G",
     ["RTW89_RU_NUM", "RTW89_NTX_NUM", "RTW89_REGD_NUM", "RTW89_5G_CH_NUM"]),
    ("rtw89_8852c_txpwr_lmt_ru_6g", "TXPWR_LMT_RU_6G",
     ["RTW89_RU_NUM", "RTW89_NTX_NUM", "RTW89_REGD_NUM", "NUM_OF_RTW89_REG_6GHZ_POWER", "RTW89_6G_CH_NUM"]),
]
# The enums whose members (values and counts) the tables use.
ENUMS = ["rtw89_band", "rtw89_rate_section", "rtw89_ntx", "rtw89_beamforming_type", "rtw89_regulation_type",
         "rtw89_reg_6ghz_power", "rtw89_ru_bandwidth", "rtw89_bandwidth", "rtw89_nss", "rtw89_ofdma_type",
         "rtw89_rate_offset_indexes", "rtw89_regd_func"]
DIMS = ["RTW89_BAND_NUM", "RTW89_RS_LMT_NUM", "RTW89_RS_TX_SHAPE_NUM", "RTW89_NTX_NUM", "RTW89_BF_NUM",
        "RTW89_REGD_NUM", "NUM_OF_RTW89_REG_6GHZ_POWER", "RTW89_RU_NUM", "RTW89_2G_BW_NUM", "RTW89_5G_BW_NUM",
        "RTW89_6G_BW_NUM", "RTW89_2G_CH_NUM", "RTW89_5G_CH_NUM", "RTW89_6G_CH_NUM", "RTW89_BYR_BW_NUM",
        "RTW89_NSS_NUM", "RTW89_NSS_HEDCM_NUM", "RTW89_OFDMA_NUM", "__RTW89_RATE_OFFSET_NUM", "NUM_OF_RTW89_REGD_FUNC"]


def fetch(name, src_dir):
    if src_dir:
        with open(os.path.join(src_dir, name), "rb") as f:
            data = f.read()
    else:
        try:
            with urllib.request.urlopen(BASE + name, timeout=60) as r:
                data = r.read()
        except OSError as e:
            print("[gen.rtw8852c.txpwr] fetch of %s failed: %s" % (name, e), file=sys.stderr)
            sys.exit(3)  # network, not a stale table
    digest = hashlib.sha256(data).hexdigest()
    if digest != SOURCES[name]:
        sys.exit("%s sha256 %s, expected %s" % (name, digest, SOURCES[name]))
    return data.decode("utf-8")


def c_names(core):
    """Values of the enum members and #defines the tables need (core.h)."""
    names = {}

    def ev(expr):
        expr = re.sub(r"/\*.*?\*/", "", expr).strip()
        expr = re.sub(r"\b[A-Za-z_]\w*\b", lambda m: "(%d)" % names[m.group(0)], expr)
        if not re.fullmatch(r"[\d\s()+\-]+", expr):
            raise ValueError(expr)
        return eval(expr, {"__builtins__": {}})

    for enum in ENUMS:
        m = re.search(r"enum " + enum + r" \{(.*?)\n\};", core, re.S)
        if not m:
            sys.exit("enum %s not found in core.h" % enum)
        nxt = 0
        for line in m.group(1).splitlines():
            line = re.sub(r"/\*.*?\*/|//.*", "", line).strip().rstrip(",")
            if not line:
                continue
            if "=" in line:
                k, v = [x.strip() for x in line.split("=", 1)]
                names[k] = ev(v)
            else:
                k = line
                names[k] = nxt
            nxt = names[k] + 1
    for d in ("RTW89_2G_CH_NUM", "RTW89_5G_CH_NUM", "RTW89_6G_CH_NUM", "RTW89_2G_BW_NUM", "RTW89_5G_BW_NUM",
              "RTW89_6G_BW_NUM", "RTW89_BYR_BW_NUM"):
        m = re.search(r"^#define " + d + r" (.+)$", core, re.M)
        names[d] = ev(m.group(1))
    return names


def fnv1a(data, h=0x811C9DC5):
    for b in data:
        h ^= b
        h = (h * 0x01000193) & 0xFFFFFFFF
    return h


def limit_table(text, names, cname, dims):
    m = re.search(r"const s8 " + cname + r"((?:\s*\[\w+\])+)\s*= \{(.*?)\n\};", text, re.S)
    if not m:
        sys.exit("array %s not found" % cname)
    declared = re.findall(r"\[(\w+)\]", m.group(1))
    if declared != dims:
        sys.exit("%s: dimensions %s, expected %s" % (cname, declared, dims))
    sizes = [names[d] for d in dims]
    body = m.group(2)
    ents = re.findall(r"^\s*((?:\[\w+\])+)\s*=\s*(-?\d+),\s*$", body, re.M)
    lines = [l for l in body.splitlines() if l.strip()]
    if len(lines) != len(ents):
        sys.exit("%s: %d initialisers parsed but %d lines" % (cname, len(ents), len(lines)))
    rows = {}
    for idx, v in ents:
        ii = [names[x] if not x.isdigit() else int(x) for x in re.findall(r"\[(\w+)\]", idx)]
        if len(ii) != len(sizes) or any(not 0 <= a < s for a, s in zip(ii, sizes)):
            sys.exit("%s: index %s out of %s" % (cname, idx, sizes))
        flat = 0
        for a, s in zip(ii[:-1], sizes[:-1]):
            flat = flat * s + a
        row = rows.setdefault(flat, [0] * sizes[-1])
        v = int(v)
        if not -128 <= v <= 127:
            sys.exit("%s: value %d" % (cname, v))
        row[ii[-1]] = v
    return sizes, len(ents), sorted(rows.items())


def byrate(text):
    m = re.search(r"rtw89_txpwr_byrate_cfg rtw89_8852c_txpwr_byrate\[\] = \{(.*?)\n\};", text, re.S)
    body = m.group(1)
    rows = re.findall(r"\{\s*(\d+),\s*(\d+),\s*(\d+),\s*(\d+),\s*(\d+),\s*(0x[0-9a-fA-F]+),\s*\}", body)
    if len(rows) != body.count("{"):
        sys.exit("byrate: %d rows parsed of %d" % (len(rows), body.count("{")))
    return [tuple(int(x, 0) for x in r) for r in rows]


def tx_shape(text, names):
    m = re.search(r"const u8 rtw89_8852c_tx_shape_lmt\[RTW89_BAND_NUM\]\[RTW89_RS_TX_SHAPE_NUM\]\s*"
                  r"\[RTW89_REGD_NUM\] = \{(.*?)\n\};", text, re.S)
    t = [[[0] * names["RTW89_REGD_NUM"] for _ in range(names["RTW89_RS_TX_SHAPE_NUM"])]
         for _ in range(names["RTW89_BAND_NUM"])]
    ents = re.findall(r"\[(\d+)\]\[(\d+)\]\[(\w+)\] = (\d+),", m.group(1))
    if len(ents) != m.group(1).count("="):
        sys.exit("tx shape: parse mismatch")
    for b, rs, regd, v in ents:
        t[int(b)][int(rs)][names[regd]] = int(v)
    return len(ents), t


def regd_map(regd, names):
    pat = re.compile(r'COUNTRY_REGD\("(\w\w)", (RTW89_\w+), (RTW89_\w+), (RTW89_\w+), (0x[0-9a-fA-F]+)\)')
    ww = re.search(r"rtw89_ww_regd =\s*" + pat.pattern, regd)
    m = re.search(r"rtw89_regd_map\[\] = \{(.*?)\n\};", regd, re.S)
    rows = pat.findall(m.group(1))
    if len(rows) != m.group(1).count("COUNTRY_REGD("):
        sys.exit("regd map: parse mismatch")

    def ent(r):
        return (r[0], [names[r[1]], names[r[2]], names[r[3]]], int(r[4], 16))
    return ent(ww.groups()), [ent(r) for r in rows]


def trk_cfg(text):
    """rtw89_8852c_trk_cfg: [(type name, array name, rows)] in initialiser order."""
    m = re.search(r"const struct rtw89_fw_txpwr_track_cfg rtw89_8852c_trk_cfg = \{(.*?)\n\};", text, re.S)
    if not m:
        sys.exit("rtw89_8852c_trk_cfg not found")
    ents = re.findall(r"\.delta\[(RTW89_FW_TXPWR_TRK_TYPE_\w+)\] = &?(_txpwr_track_delta_swingidx_\w+),", m.group(1))
    if len(ents) != m.group(1).count(".delta["):
        sys.exit("trk cfg: parse mismatch")
    out = []
    for ty, arr in ents:
        a = re.search(r"static const s8 " + arr + r"(\[\])(\[DELTA_SWINGIDX_SIZE\])? = \{(.*?)\n\};", text, re.S)
        if not a:
            sys.exit("array %s not found" % arr)
        body = a.group(3)
        if a.group(2):
            rows = [[int(v) for v in re.findall(r"-?\d+", r)] for r in re.findall(r"\{([^{}]*)\}", body)]
        else:
            rows = [[int(v) for v in re.findall(r"-?\d+", body)]]
        for r in rows:
            if len(r) != 30 or any(not -128 <= v <= 127 for v in r):
                sys.exit("%s: bad row %s" % (arr, r))
        out.append((ty, arr, rows))
    return out


def render(text, regd, core):
    names = c_names(core)
    out = [
        "// SPDX-License-Identifier: GPL-2.0-or-later OR MIT",
        "// @generated by scripts/gen_rtw8852c_txpwr_tables.py from Linux " + LINUX_COMMIT,
        "// drivers/net/wireless/realtek/rtw89/{rtw8852c_table.c, regd.c, core.h}",
        "// (sha256 " + ", ".join("%s %s" % (k, v[:16]) for k, v in SOURCES.items())
        + "; \"GPL-2.0 OR BSD-3-Clause\"). Do not edit.",
        "//! RTL8852C TX power data: the by-rate rows, the TX shape table, the",
        "//! limit and RU-limit tables of `rtw89_8852c_dflt_parms`, and the",
        "//! country map of regd.c, and the TX power tracking tables of",
        "//! `rtw89_8852c_trk_cfg`. `txpwr` and `tssi` read them as Linux does.",
        "//!",
        "//! A limit table keeps only the rows Linux initialises: `*_ROWS[i]` is",
        "//! the flat C index of row `i` over every dimension but the channel",
        "//! (row-major, Linux's order), `*[i]` its values per channel index.",
        "//! A row not listed is all 0, as in the zero-filled C array.",
        "",
        "/// The Linux commit these tables were generated from.",
        "pub const LINUX_COMMIT: &str = \"" + LINUX_COMMIT + "\";",
        "",
        "// ---- core.h: enum values and dimensions ----",
    ]
    for enum in ("rtw89_regulation_type", "rtw89_reg_6ghz_power"):
        m = re.search(r"enum " + enum + r" \{(.*?)\n\};", core, re.S)
        out.append("// enum %s" % enum)
        for k in re.findall(r"^\s*(RTW89_\w+)", m.group(1), re.M):
            if k.endswith("_NUM"):
                continue
            out.append("pub const %s: u8 = %d;" % (k, names[k]))
    for d in DIMS:
        out.append("pub const %s: usize = %d;" % (d, names[d]))
    out.append("")

    rows = byrate(text)
    out.append("/// Linux `rtw89_8852c_txpwr_byrate[]`: (band, nss, rs, shf, len, data),")
    out.append("/// `struct rtw89_txpwr_byrate_cfg`, in order.")
    out.append("pub static TXPWR_BYRATE: [(u8, u8, u8, u8, u8, u32); %d] = [" % len(rows))
    for r in rows:
        out.append("    (%d, %d, %d, %d, %d, 0x%08x)," % r)
    out.append("];")
    out.append("")

    n, t = tx_shape(text, names)
    out.append("/// Linux `rtw89_8852c_tx_shape_lmt[band][rs][regd]` (%d initialisers)." % n)
    out.append("pub static TX_SHAPE_LMT: [[[u8; RTW89_REGD_NUM]; RTW89_RS_TX_SHAPE_NUM]; RTW89_BAND_NUM] = [")
    for b in t:
        out.append("    [")
        for rs in b:
            out.append("        [" + ", ".join(str(x) for x in rs) + "],")
        out.append("    ],")
    out.append("];")
    out.append("")

    for cname, rname, dims in LIMITS:
        sizes, n, items = limit_table(text, names, cname, dims)
        ch = dims[-1]
        data = b""
        for k, row in items:
            data += k.to_bytes(2, "little") + bytes(v & 0xFF for v in row)
        nonzero = sum(1 for _, row in items for v in row if v)
        out.append("/// Linux `%s%s`: %d initialisers, %d of them non-zero, in %d rows." % (
            cname, "".join("[%s]" % d for d in dims), n, nonzero, len(items)))
        out.append("pub const %s_ENTRIES: usize = %d;" % (rname, n))
        out.append("pub const %s_NONZERO: usize = %d;" % (rname, nonzero))
        out.append("/// FNV-1a over each row's index (u16 LE) and values, in row order.")
        out.append("pub const %s_FNV: u32 = 0x%08x;" % (rname, fnv1a(data)))
        out.append("pub static %s_ROWS: [u16; %d] = [" % (rname, len(items)))
        keys = [k for k, _ in items]
        for i in range(0, len(keys), 16):
            out.append("    " + " ".join("%d," % k for k in keys[i:i + 16]))
        out.append("];")
        out.append("pub static %s: [[i8; %s]; %d] = [" % (rname, ch, len(items)))
        for _, row in items:
            out.append("    [" + ", ".join(str(v) for v in row) + "],")
        out.append("];")
        out.append("")

    trk = trk_cfg(text)
    data = b""
    for _, _, rows in trk:
        for r in rows:
            data += bytes(v & 0xFF for v in r)
    out.append("/// Linux `rtw89_8852c_trk_cfg` (rtw8852c_table.c): the compiled-in TX power")
    out.append("/// tracking tables, `delta[type]` -> rows of DELTA_SWINGIDX_SIZE (30) values;")
    out.append("/// a 1-D C array is one row. FNV-1a over every row's bytes in this order.")
    out.append("pub const TXPWR_TRK_FNV: u32 = 0x%08x;" % fnv1a(data))
    for ty, arr, rows in trk:
        out.append("pub static %s: [[i8; 30]; %d] = [" % (arr.upper().lstrip("_"), len(rows)))
        for r in rows:
            out.append("    [" + ", ".join(str(v) for v in r) + "],")
        out.append("];")
    out.append("pub static RTW89_8852C_TRK_CFG: [(usize, &[[i8; 30]]); %d] = [" % len(trk))
    for ty, arr, rows in trk:
        out.append("    (crate::tssi_dpk_regs::%s, &%s)," % (ty, arr.upper().lstrip("_")))
    out.append("];")
    out.append("")

    ww, rows = regd_map(regd, names)
    out.append("/// Linux `rtw89_ww_regd`: (alpha2, txpwr_regd per band 2/5/6 GHz, func_bitmap).")
    out.append("pub static RTW89_WW_REGD: ([u8; 2], [u8; 3], u8) = (*b\"%s\", [%d, %d, %d], 0x%x);" % (
        ww[0], ww[1][0], ww[1][1], ww[1][2], ww[2]))
    out.append("/// Linux `rtw89_regd_map[]`, in order (the first match wins).")
    out.append("pub static RTW89_REGD_MAP: [([u8; 2], [u8; 3], u8); %d] = [" % len(rows))
    for a, r, f in rows:
        out.append("    (*b\"%s\", [%d, %d, %d], 0x%x)," % (a, r[0], r[1], r[2], f))
    out.append("];")
    out.append("")
    return "\n".join(out)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--src", help="directory with rtw8852c_table.c, regd.c, core.h (hash-checked)")
    ap.add_argument("--out", default=DEFAULT_OUT)
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()
    text = render(fetch("rtw8852c_table.c", args.src), fetch("regd.c", args.src), fetch("core.h", args.src))
    if args.check:
        with open(args.out, "r", encoding="utf-8") as f:
            if f.read() != text:
                sys.exit("%s is stale: rerun scripts/gen_rtw8852c_txpwr_tables.py" % args.out)
        print("[gen.rtw8852c.txpwr] up to date")
        return
    with open(args.out, "w", encoding="utf-8") as f:
        f.write(text)
    print("[gen.rtw8852c.txpwr] wrote %s" % args.out)


if __name__ == "__main__":
    main()
