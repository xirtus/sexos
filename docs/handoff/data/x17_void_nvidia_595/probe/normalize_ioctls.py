#!/usr/bin/env python3
"""Normalize strace ioctl lines to device path, full request, return, in order."""

from pathlib import Path
import re
import sys


def main() -> None:
    if len(sys.argv) != 3:
        raise SystemExit("usage: normalize_ioctls.py INPUT.log OUTPUT.txt")
    normalized = []
    for line in Path(sys.argv[1]).read_text(errors="replace").splitlines():
        if "ioctl(" not in line:
            continue
        device = re.search(r"</dev/([^<]+)", line)
        request = re.search(r"_IOC\([^)]*\)|DRM_IOCTL_[A-Z0-9_]+", line)
        result = re.search(r"\) = (-?\d+)$", line)
        if not device or not request or not result:
            raise ValueError(f"unparsed ioctl line: {line}")
        normalized.append(
            f"{device.group(1)}|{request.group(0)}|{result.group(1)}"
        )
    Path(sys.argv[2]).write_text("\n".join(normalized) + "\n")
    print(f"normalized_ioctls={len(normalized)}")


if __name__ == "__main__":
    main()
