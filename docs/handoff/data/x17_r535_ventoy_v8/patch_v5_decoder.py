#!/usr/bin/env python3
"""Allow R535 FREE 10, control 76 and allocation 103 in the v5 startup JSON decoder.

The raw v5 snapshot already stores and bounds the whole RPC. This extends
only the decoder's allowlist; the original startup/event checks remain intact.
"""
import argparse
from pathlib import Path

OLD = '''expected_kind = 1 if kind == 1 else (2 if function in (72, 73) else 3)
            if wire_fn != function or function not in (72, 73, 4097, 4098) or kind != expected_kind:'''
NEW = '''expected_kind = 1 if kind == 1 else (2 if function in (10, 72, 73, 76, 103) else 3)
            if wire_fn != function or function not in (10, 72, 73, 76, 103, 4097, 4098) or kind != expected_kind:'''


def apply(source: str) -> str:
    if NEW in source:
        raise ValueError("v5 decoder already patched")
    if source.count(OLD) != 1:
        raise ValueError("expected one pinned v5 decoder anchor")
    return source.replace(OLD, NEW, 1)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("decoder", type=Path, help="Void ISO copy of /opt/x17/v5/decode.py")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    updated = apply(args.decoder.read_text())
    if not args.check:
        args.decoder.write_text(updated)


if __name__ == "__main__":
    main()
