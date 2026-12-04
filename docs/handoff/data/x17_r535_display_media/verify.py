#!/usr/bin/env python3
"""Verify private receipts and decode every captured C67D/C67E packet."""
import argparse
import collections
import json
import re
import sys

from pathlib import Path

from capture import BDF, digest

PUT = re.compile(
    r"X17_PUT id=(\d+) class=(c67[de]) chan=(\d+) from=(\d+) to=(\d+) end=(\d+) get=(\d+)$"
)
WORDS = re.compile(r"X17_WORDS id=(\d+) pos=(\d+) n=(\d+) ((?:[0-9a-f]{8} ?){8})$")
FHD, UHD = (1080 << 16) | 1920, (2160 << 16) | 3840
LOSS = ("overrun", "commit overrun", "dropped events")


def need(check, message):
    if not check:
        raise ValueError(message)


def verify_manifest(root):
    manifest = {}
    for line in (root / "SHA256SUMS").read_text().splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  ([A-Za-z0-9_.#-]+)", line)
        need(match is not None, "invalid manifest entry")
        sha, name = match.groups()
        need(name not in manifest and name not in (".", "..", "SHA256SUMS"), "duplicate manifest name")
        path = root / name
        need(path.is_file() and not path.is_symlink() and digest(path) == sha, f"hash mismatch: {name}")
        manifest[name] = sha
    need(set(manifest) == {p.name for p in root.iterdir() if p.name != "SHA256SUMS"},
         "manifest file set differs from receipt")
    return manifest


def verify_loss(root):
    snapshots = {}
    for when in ("before", "after"):
        snapshots[when] = {}
        for stat in sorted(root.glob(when + ".cpu*.stats")):
            values = dict(re.findall(r"^([a-z ]+):\s+(\d+)\s*$", stat.read_text(), re.M))
            need(all(key in values for key in LOSS), f"{stat.name} missing loss counters")
            snapshots[when][stat.name.split(".")[1]] = {key: int(values[key]) for key in LOSS}
    before, after = snapshots["before"], snapshots["after"]
    need(before and before.keys() == after.keys(), "per-CPU trace stats missing")
    need(all(value == 0 for snapshot in (before, after) for cpu in snapshot.values()
             for value in cpu.values()), "trace counters show prior loss or overwrite")
    return snapshots


def decode(words, start, wrap):
    methods = []
    pos = 0
    while pos < len(words):
        header = words[pos]
        op = header >> 29
        if not header or op == 3:
            pos += 1
            continue
        if op == 1:
            need(wrap and pos == len(words) - 1 and header == 0x20000000, "unexpected ring jump")
            pos += 1
            continue
        count = (header >> 18) & 0x3ff
        need(op in (0, 2) and count and pos + count < len(words), "invalid/truncated DMA method")
        address = header & 0x3ffc
        for step in range(count):
            methods.append({
                "dword": start + pos + step + 1,
                "method": address + (step * 4 if op == 0 else 0),
                "value": words[pos + step + 1],
            })
        pos += count + 1
    if wrap:
        need(words[-1] == 0x20000000, "ring wrap without final JMP")
    return methods


def parse_trace(trace, boot_id):
    puts = {}
    markers = set()
    words = collections.defaultdict(dict)
    events = []
    phase = "probe"
    for line in trace.splitlines():
        if "X17_" not in line:
            continue
        raw = line[line.index("X17_"):]
        item = PUT.fullmatch(raw)
        chunk = WORDS.fullmatch(raw)
        if item:
            seq, klass, chan, start, end, linear_end, get = item.groups()
            seq, chan, start, end, linear_end, get = map(int, (seq, chan, start, end, linear_end, get))
            need(seq not in puts and 0 <= start < linear_end <= 1024 and
                 (end == linear_end or end == 0) and get < 1024,
                 f"invalid or duplicate PUT {seq}")
            puts[seq] = {"phase": phase, "class": klass, "channel": chan,
                         "from": start, "to": end, "end": linear_end, "get_before": get}
        elif chunk:
            seq, pos, n = map(int, chunk.groups()[:3])
            need(0 < n <= 8, "invalid chunk length")
            padded = [int(word, 16) for word in chunk[4].split()]
            need(len(padded) == 8 and not any(padded[n:]), "invalid padded trace chunk")
            for index, word in enumerate(padded[:n], pos):
                need(index not in words[seq], "duplicated trace word")
                words[seq][index] = word
        elif raw.startswith("X17_PHASE "):
            prefix, boot, marker = raw.split()
            need(boot == boot_id, "stale phase marker")
            need(marker not in markers, f"repeated phase marker {marker}")
            markers.add(marker)
            phase = marker
            events.append({"phase": phase, "raw": raw})
        elif raw.startswith(("X17_NTFY ", "X17_HPD ", "X17_AUDIO ", "X17_RESET ", "X17_FLR ")):
            events.append({"phase": phase, "raw": raw})
        else:
            raise ValueError("truncated or foreign trace event: " + raw)
    need(puts.keys() == words.keys(), "PUT and payload fragment sets differ")
    # The probe prelude is part of the capture and must start at producer ID 1.
    need(sorted(puts) == list(range(1, len(puts) + 1)), "missing producer sequence IDs")
    for seq, put in sorted(puts.items()):
        indexes = list(range(put["from"], put["end"]))
        need(sorted(words[seq]) == indexes, f"missing or unexpected dwords for PUT {seq}")
        put["sequence"] = seq
        put["raw_dwords"] = [words[seq][i] for i in indexes]
        put["methods"] = decode(put["raw_dwords"], put["from"], put["to"] == 0)
    return list(puts.values()), events


def method_map(packets):
    methods = collections.defaultdict(list)
    for pkt in packets:
        for item in pkt["methods"]:
            methods[item["method"]].append(item["value"])
    return methods


def crc_values(root, phase):
    path = root / (phase + ".crc.log")
    if not path.exists():
        return None
    rows = [line.split() for line in path.read_text().splitlines()]
    if len(rows) != 3 or any(len(row) < 2 or any(
        not re.fullmatch(r"(?:0x)?[0-9a-fA-F]+", item) for item in row[1:]
    ) for row in rows):
        return None
    values = {tuple(int(item, 16) for item in row[1:]) for row in rows}
    return next(iter(values)) if len(values) == 1 else None


def matches(events, phase, regex):
    return [result for e in events if e["phase"] == phase and (result := re.fullmatch(regex, e["raw"]))]


def display_findings(root, packets, events, manifest):
    fixture = (root / "scale.log").read_text()
    observed = json.loads((root / "visible.json").read_text())
    flip_tags = re.findall(r"^FLIP_EVENT sequence=(\d+) timestamp=\d+\.\d+$", fixture, re.M)
    flip_order = len(flip_tags) == 2 and 0 < ((int(flip_tags[1]) - int(flip_tags[0])) % 2**32) < 2**31
    fixture_ok = ((root / "scale.exit").read_text().strip() == "0" and
                  flip_order and all(mark in fixture.splitlines() for mark in ("FIRST", "SECOND", "DISABLED")))
    geometry = []
    for chan in {p["channel"] for p in packets if p["class"] == "c67e"}:
        first = method_map(p for p in packets
                           if p["phase"] == "first" and (p["class"], p["channel"]) == ("c67e", chan))
        later = method_map(p for p in packets
                           if p["phase"] == "flip2" and (p["class"], p["channel"]) == ("c67e", chan))
        if not (first[0x224] == [FHD] and first[0x298] == [FHD] and first[0x2a4] == [UHD] and
                len(first[0x22c]) == 1 and first[0x22c][0] & 0xff == 0xcf and
                len(first[0x230]) == 1 and first[0x230][0] & 0x1fff >= 120 and
                len(first[0x260]) == len(later[0x260]) == 1 and
                first[0x260] != later[0x260] and first[0x200] and later[0x200]):
            continue
        geometry.append({"channel": chan, "first_origin_units_256B": first[0x260][0],
                         "second_origin_units_256B": later[0x260][0],
                         "first_pitch_units_64B": first[0x230][0] & 0x1fff,
                         "first_scaler_writes": first[0x2a8], "flip2_scaler_writes": later[0x2a8]})
    c67d_first = method_map(p for p in packets if p["phase"] == "first" and p["class"] == "c67d")
    c67d_owner = method_map(p for p in packets if p["phase"] in ("probe", "first") and p["class"] == "c67d")
    head = [index for index in range(4) if (UHD in c67d_first[0x204c + 0x400 * index] and
                                            UHD in c67d_first[0x2058 + 0x400 * index])]
    for row in geometry:
        row["owner_candidates"] = c67d_owner[0x1000 + 0x80 * row["channel"]]
        earlier = method_map(p for p in packets if p["phase"] == "probe" and
                             (p["class"], p["channel"]) == ("c67e", row["channel"]))
        row["probe_scaler_writes"] = earlier[0x2a8]
    crcs = [crc_values(root, phase) for phase in ("first", "flip2")]
    notifier = {phase: [m[0] for m in matches(
        events, phase, r"X17_NTFY state=(DONE|BEGUN) offset=\d+ rc=0 words=(?:[a-f0-9]{8},){3}[a-f0-9]{8}"
    )] for phase in ("probe", "first", "flip2")}
    color = observed.get("first") == "orange-2160p60" and observed.get("flip2") == "blue"
    selected = len(geometry) == len(head) == 1 and (
        (geometry[0]["owner_candidates"] or [15])[-1] & 15
    ) == head[0]
    edid = manifest.get("idle.edid.private")
    expected_arg = json.loads((root / "identity.json").read_text())["argv"]
    edid_ok = "--edid-sha256" in expected_arg and edid == expected_arg[
        expected_arg.index("--edid-sha256") + 1
    ]

    def status(name):
        path = root / (name + ".status")
        return path.read_text().strip() if path.exists() else None
    hpd = matches(events, "hotplug", r"X17_HPD plug=([0-9a-f]{8}) unplug=([0-9a-f]{8})")
    unplug = {int(e[2], 16) for e in hpd if int(e[2], 16)}
    plug = {int(e[1], 16) for e in hpd if int(e[1], 16)}
    hotplug = (status("unplug") == "disconnected" and status("replug") == "connected"
               and edid and edid == manifest.get("replug.edid.private")
               and any(a & b for a in unplug for b in plug))
    eld_valid = any(re.search(r"^monitor_present\s+1\s*$", p.read_text(), re.M) and
                    re.search(r"^eld_valid\s+1\s*$", p.read_text(), re.M)
                    for p in root.glob("playing-after.eld#*"))
    return {
        "geometry": geometry, "heads_with_uhd_viewport": head,
        "visible_two_frames": color, "drm_flip_events": flip_tags,
        "source_crc_observed_changed": bool(all(crcs) and crcs[0] != crcs[1]),
        "crc": crcs, "notifier_driver_waits_ok": notifier, "sink_edid_sha256": edid,
        "scaled_visible_oracle": bool(fixture_ok and color and selected and edid_ok),
        "source_crc_changed_and_successful_notifier_wait_samples_present": bool(
            all(crcs) and crcs[0] != crcs[1] and notifier["first"] and notifier["flip2"]
        ),
        "audio_audible_and_eld_present": bool(eld_valid and observed.get("audio") == "audible"),
        "r535_rpc_loss": {
            p.name: json.loads(text) if (text := p.read_text()).startswith("{") else text.strip()
            for p in sorted(root.glob("*.r535-rpc.counters"))
        },
        "hpd_disconnect_and_same_edid_reconnect": bool(hotplug),
        "hotplug_blue_returned": bool(hotplug and observed.get("replug") == "blue"),
    }


def reset_findings(events):
    lines = [e["raw"] for e in events if e["phase"] == "reset_begin" and
             e["raw"].startswith(("X17_RESET ", "X17_FLR "))]
    expected = (
        r"X17_RESET stage=rpc suspend=0 rc=0",
        r"X17_RESET stage=mailbox rc=0",
        r"X17_RESET stage=fwsec_sb rc=0",
        r"X17_RESET stage=wpr_before (?!value=00000000)value=[0-9a-f]{8}",
        r"X17_RESET stage=wpr_after value=00000000",
        r"X17_RESET stage=booter rc=0",
    )
    bracket = [e["phase"] for e in events if e["raw"].startswith("X17_PHASE ")]
    unload = bracket == ["reset_begin", "reset_end"] and len(lines) >= len(expected) and all(
        re.fullmatch(exp, actual) for exp, actual in zip(expected, lines)
    )
    escaped = re.escape(BDF)
    flr = unload and len(lines) == 8 and re.fullmatch(
        rf"X17_FLR bdf={escaped} pending_clear=1 initiate_rc=0", lines[6]
    ) and re.fullmatch(rf"X17_FLR bdf={escaped} ready_rc=0 immediate=[01]", lines[7])
    return {"graceful_wpr_clear_observed": bool(unload), "following_native_flr_observed": bool(flr),
            "retirement_and_fresh_epoch_qualified": False, "transitions": lines}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("receipt", type=Path)
    args = parser.parse_args()
    root = args.receipt
    try:
        inventory = verify_manifest(root)
        identity = json.loads((root / "identity.json").read_text())
        need(identity["schema"] == 1 and identity["bdf"] == BDF, "wrong capture identity")
        report = {"capture": identity, "files_hashed": len(inventory),
                  "collection_status": (root / "status").read_text().strip()}
        if identity["profile"] in ("display", "observe-reset"):
            report["trace_loss"] = verify_loss(root)
            packets, events = parse_trace((root / "ftrace.txt").read_text(), identity["boot_id"])
            report["packets"] = packets
            report["trace_events"] = events
            report["findings"] = (display_findings(root, packets, events, inventory)
                                  if identity["profile"] == "display" else reset_findings(events))
        elif identity["profile"] in ("media-nouveau", "media-proprietary"):
            report["media_status"] = (root / "media-status").read_text().strip()
        else:
            raise ValueError("unknown profile")
        print(json.dumps(report, indent=2))
    except (OSError, ValueError, KeyError, IndexError) as error:
        print(f"invalid/incomplete receipt: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
