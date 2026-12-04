#!/usr/bin/env python3
"""Host-only timing gate for the x17 360 Hz render-offload path."""

import argparse
import json


def budget(width: int, height: int, hz: float, bytes_per_pixel: int, copies: int = 1):
    frame_bytes = width * height * bytes_per_pixel
    frame_us = 1_000_000.0 / hz
    return {
        "width": width,
        "height": height,
        "hz": hz,
        "frame_bytes": frame_bytes,
        "frame_us": frame_us,
        "copies": copies,
        "minimum_copy_bytes_per_second": frame_bytes * hz * copies,
        "minimum_copy_gib_per_second": frame_bytes * hz * copies / (1024.0 ** 3),
    }


def assess(values, observed_copy_us=None):
    out = dict(values)
    out["observed_copy_us"] = observed_copy_us
    out["copy_fits_one_frame"] = (
        observed_copy_us is not None and observed_copy_us <= values["frame_us"]
    )
    out["headroom_us"] = (
        None if observed_copy_us is None else values["frame_us"] - observed_copy_us
    )
    # A copy benchmark is necessary but cannot prove scanout or input-to-photon time.
    out["qualification"] = "timing_candidate" if out["copy_fits_one_frame"] else "unqualified"
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--width", type=int, default=1920)
    parser.add_argument("--height", type=int, default=1080)
    parser.add_argument("--hz", type=float, default=360.0)
    parser.add_argument("--bytes-per-pixel", type=int, default=4)
    parser.add_argument("--copies", type=int, default=1)
    parser.add_argument("--observed-copy-us", type=float)
    args = parser.parse_args()
    if min(args.width, args.height, args.hz, args.bytes_per_pixel, args.copies) <= 0:
        parser.error("dimensions, rate, pixel size, and copy count must be positive")
    print(json.dumps(assess(budget(args.width, args.height, args.hz,
                                  args.bytes_per_pixel, args.copies),
                            args.observed_copy_us), sort_keys=True, indent=2))


if __name__ == "__main__":
    main()
