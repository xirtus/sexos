#!/usr/bin/env python3
"""Recompute the two XRGB8888 checker FNV64 values from a probe receipt."""
import argparse
import json
from pathlib import Path


def fields(path: Path):
    result = {}
    for token in path.read_text().replace("\n", " ").split():
        if "=" in token:
            key, value = token.split("=", 1)
            result[key] = value
    return result


def pattern_fnv(width: int, height: int, pitch: int, which: int):
    if width <= 0 or height <= 0 or pitch != width * 4:
        raise ValueError("unsupported dimensions or non-tight pitch")
    value = 0xCBF29CE484222325
    for y in range(height):
        row = bytearray()
        for x in range(0, width, 120):
            tile = ((x // 120) + (y // 120)) & 1
            pixel = ((0x00FFFF00 if tile else 0x0000FF00) if which
                     else (0x000000FF if tile else 0x00FF0000))
            row += pixel.to_bytes(4, "little") * min(120, width - x)
        for byte in row:
            value = ((value ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return f"{value:016x}"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("probe", type=Path)
    args = parser.parse_args()
    f = fields(args.probe)
    width, height = int(f["width"]), int(f["height"])
    patterns = {}
    good = True
    for which, label in ((0, "a"), (1, "b")):
        pitch = int(f[f"pitch_{label}"])
        actual = pattern_fnv(width, height, pitch, which)
        recorded = f[f"pattern_{label}_fnv64"]
        byte_count = int(f[f"pattern_bytes_{label}"])
        match = actual == recorded and byte_count == pitch * height
        good &= match
        patterns[label] = {"width": width, "height": height, "pitch": pitch,
                           "bytes": byte_count, "fnv64_recomputed": actual,
                           "fnv64_recorded": recorded, "match": match}
    print(json.dumps({"probe": args.probe.name, "both_match": good,
                      "patterns": patterns}, indent=2, sort_keys=True))
    return 0 if good else 1


if __name__ == "__main__":
    raise SystemExit(main())
