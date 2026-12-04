#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
"""Read-only dump and decode of the GA10x HDMI "SF" packet registers.

Two uses, one decoder:

  live     (Linux, root)  map PCI BAR0 read-only through sysfs and read the
           per-head HDMI control, AVI, generic, ACR, GCP and vendor infoframe
           registers. Nothing is written; PROT_READ on an O_RDONLY fd.
  decode   (anywhere)     decode register words copied from a SexOS log line,
           so both systems go through the same decoder.

Register map: NVIDIA open-gpu-doc ga102 dev_display_withoffset.ref.txt
(NV_PDISP_SF_HDMI_CTRL, NV_PDISP_SF_HDMI_*). Packing of an infoframe into
HEADER/SUBPACK words: Linux v6.13 nvkm/engine/disp/hdmi.c pack_hdmi_infoframe.
"""
import argparse, glob, hashlib, json, mmap, os, struct, sys

HEADS = 4
SF_HDMI_CTRL = lambda h: 0x6165C0 + h * 0x800          # ENABLE is bit 30
SF_USER = lambda h: 0x6F0000 + h * 0x400
# name -> (offset in SF_USER, words after CTRL/STATUS/HEADER that carry payload)
PACKETS = {"avi": (0x000, 5), "generic": (0x040, 8), "vsi": (0x100, 8)}
ACR_CTRL, GCP_CTRL, GCP_STATUS, GCP_SUBPACK = 0x080, 0x0C0, 0x0C4, 0x0CC


def bits(v, hi, lo):
    return (v >> lo) & ((1 << (hi - lo + 1)) - 1)


def decode_hdmi_ctrl(v):
    return {"raw": f"{v:#010x}", "enable": bits(v, 30, 30), "audio": bits(v, 24, 24),
            "max_ac_packet": bits(v, 20, 16), "rekey": bits(v, 6, 0),
            "is_reset_value": v == 0x01020038}


def decode_packet_ctrl(v):
    return {"raw": f"{v:#010x}", "enable": bits(v, 0, 0), "other_frame": bits(v, 4, 4),
            "single_frame": bits(v, 8, 8), "hw_checksum": bits(v, 9, 9)}


def unpack_frame(header, words):
    """Inverse of pack_hdmi_infoframe: header + subpack words -> raw octets."""
    raw = [header & 0xFF, (header >> 8) & 0xFF, (header >> 16) & 0xFF]
    for i, w in enumerate(words):
        n = 4 if i % 2 == 0 else 3          # LOW words carry 4 octets, HIGH 3
        raw += [(w >> (8 * k)) & 0xFF for k in range(n)]
    return bytes(raw)


def decode_avi(raw):
    length = raw[2]
    body = raw[: 4 + length]
    pb = lambda n: raw[3 + n]               # pb(0) is the checksum
    return {
        "type": f"{raw[0]:#04x}", "version": raw[1], "length": length,
        "octets": raw[: 4 + length].hex(" "),
        "checksum_ok": sum(body) & 0xFF == 0,
        "colorspace_Y": bits(pb(1), 6, 5), "active_format_present_A": bits(pb(1), 4, 4),
        "bar_B": bits(pb(1), 3, 2), "scan_S": bits(pb(1), 1, 0),
        "scan_text": ["none", "overscan", "underscan", "reserved"][bits(pb(1), 1, 0)],
        "colorimetry_C": bits(pb(2), 7, 6), "picture_aspect_M": bits(pb(2), 5, 4),
        "active_aspect_R": bits(pb(2), 3, 0),
        "it_content_ITC": bits(pb(3), 7, 7), "ext_colorimetry_EC": bits(pb(3), 6, 4),
        "rgb_quant_Q": bits(pb(3), 3, 2),
        "rgb_quant_text": ["default", "limited", "full", "reserved"][bits(pb(3), 3, 2)],
        "scaling_SC": bits(pb(3), 1, 0), "vic": pb(4) & 0x7F,
        "ycc_quant_YQ": bits(pb(5), 7, 6), "content_type_CN": bits(pb(5), 5, 4),
        "pixel_repeat_PR": bits(pb(5), 3, 0),
    }


def decode_head(read, head):
    base = SF_USER(head)
    out = {"head": head, "hdmi_ctrl": decode_hdmi_ctrl(read(SF_HDMI_CTRL(head)))}
    for name, (off, nwords) in PACKETS.items():
        ctrl, status, header = (read(base + off + 4 * i) for i in range(3))
        words = [read(base + off + 0xC + 4 * i) for i in range(nwords)]
        raw = unpack_frame(header, words)
        entry = {"ctrl": decode_packet_ctrl(ctrl), "status_raw": f"{status:#010x}",
                 "sent_done": status & 1, "header_raw": f"{header:#010x}",
                 "words": [f"{w:#010x}" for w in words]}
        if name == "avi" and raw[0] == 0x82:
            entry["avi"] = decode_avi(raw)
        else:
            entry["octets"] = raw[: 4 + min(raw[2], 27)].hex(" ")
        out[name] = entry
    out["acr_ctrl_raw"] = f"{read(base + ACR_CTRL):#010x}"
    gcp_ctrl, gcp_sub = read(base + GCP_CTRL), read(base + GCP_SUBPACK)
    out["gcp"] = {"ctrl": decode_packet_ctrl(gcp_ctrl),
                  "status_raw": f"{read(base + GCP_STATUS):#010x}",
                  "subpack_raw": f"{gcp_sub:#010x}",
                  "avmute": {0x01: "set", 0x10: "clear"}.get(gcp_sub & 0xFF, "other")}
    return out


def edid_facts(path):
    """Booleans only; raw EDID and its serial stay on the machine."""
    data = open(path, "rb").read()
    facts = {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest(),
             "rgb_quant_selectable_QS": None, "hdmi_vsdb": False, "hf_vsdb": False}
    for blk in range(1, len(data) // 128):
        ext = data[blk * 128: blk * 128 + 128]
        if len(ext) < 4 or ext[0] != 0x02:
            continue
        i, end = 4, ext[2]
        while i < end:
            tag, n = ext[i] >> 5, ext[i] & 0x1F
            body = ext[i + 1: i + 1 + n]
            if tag == 3 and body[:3] == b"\x03\x0c\x00":
                facts["hdmi_vsdb"] = True
            if tag == 3 and body[:3] == b"\xd8\x5d\xc4":
                facts["hf_vsdb"] = True
            if tag == 7 and n >= 2 and body[0] == 0x00:      # video capability
                facts["rgb_quant_selectable_QS"] = bool(body[1] & 0x40)
            i += 1 + n
    return facts


def text_file(path):
    try:
        return open(path, errors="replace").read()
    except OSError as exc:
        return f"UNOBSERVED: {exc}"


def live(args):
    res = f"/sys/bus/pci/devices/{args.bdf}/resource0"
    fd = os.open(res, os.O_RDONLY)
    try:
        bar = mmap.mmap(fd, 0x700000, mmap.MAP_SHARED, mmap.PROT_READ)
    finally:
        os.close(fd)
    read = lambda reg: struct.unpack_from("<I", bar, reg)[0]
    report = {"source": "linux-live", "bdf": args.bdf,
              "driver": os.path.basename(os.path.realpath(
                  f"/sys/bus/pci/devices/{args.bdf}/driver")),
              "uname": " ".join(os.uname()),
              "cmdline": text_file("/proc/cmdline").strip(),
              "heads": [decode_head(read, h) for h in range(HEADS)], "connectors": {}}
    for conn in sorted(glob.glob("/sys/class/drm/card*-HDMI-A-*")):
        entry = {"status": text_file(conn + "/status").strip()}
        if entry["status"] == "connected":
            entry["edid"] = edid_facts(conn + "/edid")
        report["connectors"][os.path.basename(conn)] = entry
    # Atomic state names the active mode with its sync flags (needs debugfs).
    states = sorted(glob.glob("/sys/kernel/debug/dri/*/state"))
    report["drm_state"] = {p: text_file(p) for p in states} or "UNOBSERVED: no debugfs state"
    return report


def decode(args):
    w = [int(x, 16) for x in args.words]
    if len(w) != 8:
        sys.exit("need 8 words: avi_ctrl avi_status header p0 p1 p2 p3 hdmi_ctrl")
    table = {SF_USER(0) + 4 * i: v for i, v in enumerate(w[:7])}
    table[SF_HDMI_CTRL(0)] = w[7]
    head = decode_head(lambda reg: table.get(reg, 0), 0)
    for key in ("generic", "vsi", "gcp", "acr_ctrl_raw"):
        head[key] = "UNOBSERVED"
    return {"source": "words", "heads": [head]}


def verdict(report):
    lines = []
    for head in report["heads"]:
        ctrl, avi = head["hdmi_ctrl"], head["avi"]
        if ctrl == "UNOBSERVED" or not avi["ctrl"]["enable"]:
            continue
        on_wire = ctrl["enable"] and avi["sent_done"]
        lines.append(f"head {head['head']}: SF_HDMI_CTRL.ENABLE={ctrl['enable']} "
                     f"AVI.ENABLE=1 AVI.SENT={avi['sent_done']} -> "
                     + ("AVI is being transmitted" if on_wire else
                        "AVI is staged but NOT proven on the wire (sink may see DVI-style video)"))
    return lines


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    a = sub.add_parser("live", help="read registers on Linux (root, read-only)")
    a.add_argument("--bdf", default="0000:01:00.0")
    a.set_defaults(fn=live)
    b = sub.add_parser("decode", help="decode 8 hex words from a SexOS log")
    b.add_argument("words", nargs="+")
    b.set_defaults(fn=decode)
    for p in (a, b):
        p.add_argument("--out", help="also write JSON here")
    args = ap.parse_args()
    report = args.fn(args)
    report["verdict"] = verdict(report)
    text = json.dumps(report, indent=1)
    if args.out:
        with open(args.out, "w") as f:
            f.write(text + "\n")
    print(text)


if __name__ == "__main__":
    main()
