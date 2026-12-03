#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Median-of-N aggregation for repeated SexOS and Linux benchmark runs.

Backward-compatible with kernel study Phase 0 CI usage:
  python3 scripts/bench_median.py <root_dir>

Each run directory under <root_dir> is named `<config>-<n>` and holds a
`bench.json` written by `program_bench_gate.py` or `tools/bench/linux/run.sh`.
Prints `[bench.kvm.median] <config> <json>` for each config and writes
`<root_dir>/medians.json`.
"""
from __future__ import annotations

import argparse
import json
import statistics
import sys
from pathlib import Path
from typing import Any, Dict, List, Mapping, Optional, Sequence, Union

Number = Union[int, float]


def _is_numeric(val: Any) -> bool:
    return isinstance(val, (int, float)) and not isinstance(val, bool)


def aggregate_samples(values: Sequence[Number]) -> Dict[str, Any]:
    """Compute median, min, max, and sample count for a non-empty numeric sequence."""
    if not values:
        raise ValueError("aggregate_samples requires at least one numeric value")
    all_int = all(isinstance(v, int) and not isinstance(v, bool) for v in values)
    med = statistics.median(values)
    lo = min(values)
    hi = max(values)
    if all_int:
        return {
            "runs": len(values),
            "median": int(med),
            "min": int(lo),
            "max": int(hi),
        }
    return {
        "runs": len(values),
        "median": round(float(med), 3),
        "min": round(float(lo), 3),
        "max": round(float(hi), 3),
    }


def compute_median_summary(runs: Sequence[Mapping[str, Any]]) -> Dict[str, Any]:
    """Aggregate a list of per-run metric dicts into a median + spread summary."""
    if not runs:
        return {"runs": 0, "spread": {}}
    # Preserve key order from the first run, plus any numeric keys present in all runs.
    first_keys = [k for k, v in runs[0].items() if _is_numeric(v)]
    common_keys = [k for k in first_keys if all(_is_numeric(r.get(k)) for r in runs)]
    row: Dict[str, Any] = {"runs": len(runs)}
    spread: Dict[str, List[Number]] = {}
    for k in common_keys:
        vals = [r[k] for r in runs]
        agg = aggregate_samples(vals)
        row[k] = agg["median"]
        spread[k] = [agg["min"], agg["max"]]
    row["spread"] = spread
    return row


def medians(root: Union[Path, str]) -> Dict[str, Dict[str, Any]]:
    """Group `<config>-<n>/bench.json` files under `root` and compute medians."""
    groups: Dict[str, List[Dict[str, Any]]] = {}
    for f in sorted(Path(root).glob("*/bench.json")):
        config_name = f.parent.name.rsplit("-", 1)[0]
        groups.setdefault(config_name, []).append(json.loads(f.read_text()))
    return {name: compute_median_summary(runs) for name, runs in groups.items()}


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="Compute median-of-N across bench.json run directories")
    parser.add_argument("root", type=Path, help="Directory containing <config>-<n>/bench.json runs")
    parser.add_argument("--out", type=Path, default=None, help="Output JSON path (default: <root>/medians.json)")
    args = parser.parse_args(argv)

    result = medians(args.root)
    for name, row in result.items():
        print(f"[bench.kvm.median] {name} " + json.dumps(row))
    out_path = args.out if args.out is not None else (args.root / "medians.json")
    out_path.write_text(json.dumps(result, indent=1) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
