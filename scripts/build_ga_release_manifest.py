#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Deterministic SexOS 1.0 GA Release Manifest Builder & Verifier.

Computes SHA-256 checksums over the 10 core SexOS 1.0 GA release artifacts,
records live repository assurance counts (budgeted binaries, formal proof
suites, CI fuzz bins, seeded fuzz targets, and tracked wave count), computes
an overall deterministic `manifest_sha256`, and verifies both artifact
integrity and canonical SexOS UI terminology (`graft`, `prune`, `hotswap`,
`Reboot`).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path
from typing import Any

SCHEMA_VERSION = "1.0.0"
DEFAULT_RELEASE_VERSION = "1.0.0"
RELEASE_CHANNEL = "GA"

# The 10 core SexOS 1.0 GA release artifacts hashed into the manifest.
CORE_GA_ARTIFACTS: tuple[dict[str, str], ...] = (
    {
        "path": "x86_64-sex.json",
        "role": "target-spec-x86_64-kernel",
        "category": "target-spec",
    },
    {
        "path": "x86_64-sex-app.json",
        "role": "target-spec-x86_64-userspace",
        "category": "target-spec",
    },
    {
        "path": "aarch64-sex.json",
        "role": "target-spec-aarch64-kernel",
        "category": "target-spec",
    },
    {
        "path": "docs/perf/binary_budgets.json",
        "role": "elf-binary-budgets",
        "category": "performance-manifest",
    },
    {
        "path": "docs/perf/LIVE_ISO_MANIFEST.json",
        "role": "live-iso-uefi-manifest",
        "category": "release-manifest",
    },
    {
        "path": "docs/DESIGN_GUARDRAILS.md",
        "role": "design-guardrails",
        "category": "documentation",
    },
    {
        "path": "docs/SEXOS_1_0_ARCHITECTURE.md",
        "role": "architecture-specification",
        "category": "documentation",
    },
    {
        "path": "docs/KALEIDOSCOPE_WEB_CONQUEST.md",
        "role": "kaleidoscope-web-conquest",
        "category": "documentation",
    },
    {
        "path": "docs/AARCH64_BRINGUP.md",
        "role": "aarch64-bringup-guide",
        "category": "documentation",
    },
    {
        "path": "docs/MIGRATION_GUIDE.md",
        "role": "migration-guide",
        "category": "documentation",
    },
)

REQUIRED_ARTIFACT_PATHS: tuple[str, ...] = tuple(
    item["path"] for item in CORE_GA_ARTIFACTS
)

# Canonical UI naming guardrails matching scripts/tests/test_ui_naming_guardrails.py.
BANNED_UI_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("sudo", re.compile(r"\bsudo\b", re.IGNORECASE)),
    ("uid 0", re.compile(r"\buid\s*0\b", re.IGNORECASE)),
    ("hotwire", re.compile(r"\bhotwir(?:e|ed|ing)\b", re.IGNORECASE)),
    ("inject", re.compile(r"\binject(?:ed|ing|ion|s)?\b", re.IGNORECASE)),
)

CANONICAL_UI_TERMS: tuple[str, ...] = ("graft", "prune", "hotswap", "Reboot")

SHA256_HEX_RE = re.compile(r"^[0-9a-f]{64}$")
FORMAL_SUITE_RE = re.compile(r"\bFormalSuite\s*\(")
ASSURANCE_BIN_RE = re.compile(r"--bin\s+([a-zA-Z0-9_-]+)")
CARGO_BIN_NAME_RE = re.compile(
    r'^\[\[bin\]\]\s*\nname\s*=\s*"([^"]+)"', re.MULTILINE
)


def sha256_file(path: Path) -> tuple[str, int]:
    """Return `(sha256_hex, size_bytes)` for `path`."""
    digest = hashlib.sha256()
    total = 0
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(65536)
            if not chunk:
                break
            digest.update(chunk)
            total += len(chunk)
    return digest.hexdigest(), total


def compute_manifest_sha256(payload: dict[str, Any]) -> str:
    """Compute deterministic SHA-256 over the manifest payload excluding `manifest_sha256`."""
    canonical_copy = {k: v for k, v in payload.items() if k != "manifest_sha256"}
    encoded = json.dumps(
        canonical_copy,
        sort_keys=True,
        separators=(",", ":"),
        ensure_ascii=True,
    ).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()


def find_banned_ui_terms(text: str) -> list[str]:
    """Return any banned UI terms found in `text`."""
    hits: list[str] = []
    for label, pattern in BANNED_UI_PATTERNS:
        if pattern.search(text):
            hits.append(label)
    return hits


def collect_live_counts(repo_root: Path) -> dict[str, Any]:
    """Compute live assurance and release counts directly from `repo_root`."""
    budgets_path = repo_root / "docs" / "perf" / "binary_budgets.json"
    if not budgets_path.is_file():
        raise FileNotFoundError(f"Missing binary budgets file: {budgets_path}")
    budgets_data = json.loads(budgets_path.read_text(encoding="utf-8"))
    budgeted_binaries = len(budgets_data.get("binaries", {}))

    formal_script_path = repo_root / "scripts" / "run_formal_proofs.py"
    if not formal_script_path.is_file():
        raise FileNotFoundError(
            f"Missing formal proof runner: {formal_script_path}"
        )
    formal_src = formal_script_path.read_text(encoding="utf-8")
    formal_proof_suites = len(FORMAL_SUITE_RE.findall(formal_src))

    assurance_path = repo_root / ".github" / "workflows" / "assurance.yml"
    if not assurance_path.is_file():
        raise FileNotFoundError(
            f"Missing CI assurance workflow: {assurance_path}"
        )
    assurance_src = assurance_path.read_text(encoding="utf-8")
    ci_fuzz_bins = len(set(ASSURANCE_BIN_RE.findall(assurance_src)))

    fuzz_cargo_path = repo_root / "fuzz" / "Cargo.toml"
    if not fuzz_cargo_path.is_file():
        raise FileNotFoundError(f"Missing fuzz Cargo.toml: {fuzz_cargo_path}")
    fuzz_cargo_src = fuzz_cargo_path.read_text(encoding="utf-8")
    fuzz_cargo_bins = len(set(CARGO_BIN_NAME_RE.findall(fuzz_cargo_src)))

    seeds_dir = repo_root / "fuzz" / "seeds"
    if not seeds_dir.is_dir():
        raise FileNotFoundError(f"Missing fuzz seeds directory: {seeds_dir}")
    seeded_fuzz_targets = sum(
        1
        for entry in sorted(seeds_dir.iterdir())
        if entry.is_dir() and any(f.is_file() for f in entry.rglob("*"))
    )

    trends_path = repo_root / "docs" / "perf" / "trends.json"
    if not trends_path.is_file():
        raise FileNotFoundError(f"Missing trends manifest: {trends_path}")
    trends_data = json.loads(trends_path.read_text(encoding="utf-8"))
    waves = trends_data.get("waves", [])
    wave_count = len(waves)
    latest_wave_id = waves[-1]["wave_id"] if waves else "none"

    return {
        "budgeted_binaries": budgeted_binaries,
        "formal_proof_suites": formal_proof_suites,
        "ci_fuzz_bins": ci_fuzz_bins,
        "fuzz_cargo_bins": fuzz_cargo_bins,
        "seeded_fuzz_targets": seeded_fuzz_targets,
        "wave_count": wave_count,
        "latest_wave_id": latest_wave_id,
    }


def collect_core_artifacts(repo_root: Path) -> list[dict[str, Any]]:
    """Hash all 10 core SexOS 1.0 GA release artifacts under `repo_root`."""
    records: list[dict[str, Any]] = []
    for spec in CORE_GA_ARTIFACTS:
        rel_path = spec["path"]
        abs_path = repo_root / rel_path
        if not abs_path.is_file():
            raise FileNotFoundError(
                f"Missing core GA release artifact: {rel_path}"
            )
        digest, size_bytes = sha256_file(abs_path)
        records.append(
            {
                "path": rel_path,
                "role": spec["role"],
                "category": spec["category"],
                "size_bytes": size_bytes,
                "sha256": digest,
            }
        )
    return records


def build_manifest(
    repo_root: Path,
    release_version: str = DEFAULT_RELEASE_VERSION,
) -> dict[str, Any]:
    """Build the deterministic SexOS 1.0 GA Release Manifest."""
    artifacts = collect_core_artifacts(repo_root)
    live_counts = collect_live_counts(repo_root)

    manifest: dict[str, Any] = {
        "schema_version": SCHEMA_VERSION,
        "release_version": release_version,
        "release_channel": RELEASE_CHANNEL,
        "deterministic": True,
        "reproducible_policy": {
            "timestamps": "omitted-for-bit-reproducibility",
            "checksum_algorithm": "SHA-256",
            "manifest_hash_algorithm": "SHA-256(canonical-json-sorted-keys)",
        },
        "canonical_ui_lifecycle": {
            "install_verb": "graft",
            "remove_verb": "prune",
            "upgrade_verb": "hotswap",
            "power_cycle_verb": "Reboot",
            "summary": (
                "SexOS 1.0 GA release artifacts support Collar-scoped graft "
                "installation, deterministic prune removal, atomic A/B "
                "hotswap upgrades, and clean Reboot transitions."
            ),
        },
        "live_counts": live_counts,
        "artifact_count": len(artifacts),
        "artifacts": artifacts,
    }
    manifest["manifest_sha256"] = compute_manifest_sha256(manifest)
    return manifest


def verify_manifest(
    manifest: dict[str, Any],
    repo_root: Path,
    verify_files: bool = True,
    verify_counts: bool = True,
) -> list[str]:
    """Verify manifest structure, checksums, live counts, and canonical UI terms.

    Returns a list of error strings (empty list indicates PASS).
    """
    errors: list[str] = []

    required_top_keys = (
        "schema_version",
        "release_version",
        "release_channel",
        "deterministic",
        "canonical_ui_lifecycle",
        "live_counts",
        "artifact_count",
        "artifacts",
        "manifest_sha256",
    )
    for key in required_top_keys:
        if key not in manifest:
            errors.append(f"Missing top-level manifest key: {key}")

    if errors:
        return errors

    if manifest.get("deterministic") is not True:
        errors.append("Manifest field `deterministic` must be true")

    # 1. Verify overall manifest_sha256 integrity.
    recorded_manifest_sha = manifest.get("manifest_sha256")
    if not isinstance(recorded_manifest_sha, str) or not SHA256_HEX_RE.match(
        recorded_manifest_sha
    ):
        errors.append("Invalid or malformed `manifest_sha256`")
    else:
        expected_manifest_sha = compute_manifest_sha256(manifest)
        if recorded_manifest_sha != expected_manifest_sha:
            errors.append(
                f"manifest_sha256 mismatch: recorded={recorded_manifest_sha} "
                f"computed={expected_manifest_sha}"
            )

    # 2. Verify canonical UI terminology and absence of banned terms.
    serialized = json.dumps(manifest, sort_keys=True)
    banned = find_banned_ui_terms(serialized)
    if banned:
        errors.append(f"Banned UI terms found in manifest: {banned}")
    for term in CANONICAL_UI_TERMS:
        if term not in serialized:
            errors.append(f"Missing canonical UI term in manifest: {term}")

    # 3. Verify artifacts list and on-disk SHA-256 / size integrity.
    artifacts = manifest.get("artifacts")
    if not isinstance(artifacts, list):
        errors.append("Manifest field `artifacts` must be a list")
        return errors

    if manifest.get("artifact_count") != len(artifacts):
        errors.append(
            f"artifact_count mismatch: recorded={manifest.get('artifact_count')} "
            f"actual={len(artifacts)}"
        )

    seen_paths: set[str] = set()
    for entry in artifacts:
        if not isinstance(entry, dict):
            errors.append("Artifact entry must be a JSON object")
            continue
        rel_path = entry.get("path")
        sha_hex = entry.get("sha256")
        size_bytes = entry.get("size_bytes")
        if not isinstance(rel_path, str) or not rel_path:
            errors.append("Artifact entry missing valid `path`")
            continue
        if rel_path in seen_paths:
            errors.append(f"Duplicate artifact entry: {rel_path}")
        seen_paths.add(rel_path)

        if not isinstance(sha_hex, str) or not SHA256_HEX_RE.match(sha_hex):
            errors.append(f"Malformed sha256 for artifact {rel_path}: {sha_hex}")
        if not isinstance(size_bytes, int) or size_bytes < 0:
            errors.append(
                f"Invalid size_bytes for artifact {rel_path}: {size_bytes}"
            )

        if verify_files:
            abs_path = repo_root / rel_path
            if not abs_path.is_file():
                errors.append(f"Missing artifact on disk: {rel_path}")
            else:
                actual_sha, actual_size = sha256_file(abs_path)
                if actual_sha != sha_hex:
                    errors.append(
                        f"SHA-256 tampering detected for {rel_path}: "
                        f"manifest={sha_hex} disk={actual_sha}"
                    )
                if actual_size != size_bytes:
                    errors.append(
                        f"Size mismatch for {rel_path}: "
                        f"manifest={size_bytes} disk={actual_size}"
                    )

    for req_path in REQUIRED_ARTIFACT_PATHS:
        if req_path not in seen_paths:
            errors.append(f"Required core GA artifact missing from manifest: {req_path}")

    # 4. Verify live counts schema and optionally compare against repo_root.
    live_counts = manifest.get("live_counts")
    if not isinstance(live_counts, dict):
        errors.append("Manifest field `live_counts` must be a JSON object")
    else:
        required_int_counts = (
            "budgeted_binaries",
            "formal_proof_suites",
            "ci_fuzz_bins",
            "fuzz_cargo_bins",
            "seeded_fuzz_targets",
            "wave_count",
        )
        for field in required_int_counts:
            val = live_counts.get(field)
            if not isinstance(val, int) or val <= 0:
                errors.append(
                    f"live_counts.{field} must be a positive integer, got {val!r}"
                )
        if verify_counts:
            try:
                actual_counts = collect_live_counts(repo_root)
            except FileNotFoundError as exc:
                errors.append(f"Live count source missing: {exc}")
            else:
                for field, expected_val in actual_counts.items():
                    if live_counts.get(field) != expected_val:
                        errors.append(
                            f"live_counts.{field} mismatch: "
                            f"manifest={live_counts.get(field)!r} "
                            f"repo={expected_val!r}"
                        )

    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Build and verify the deterministic SexOS 1.0 GA Release Manifest."
        )
    )
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
        help="Repository root directory.",
    )
    parser.add_argument(
        "--release-version",
        default=DEFAULT_RELEASE_VERSION,
        help=f"Release version string (default: {DEFAULT_RELEASE_VERSION}).",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        help="Output path for the generated JSON manifest.",
    )
    parser.add_argument(
        "--verify",
        action="store_true",
        help="Verify the manifest against on-disk artifacts and live counts.",
    )
    parser.add_argument(
        "--verify-only",
        type=Path,
        help="Verify an existing manifest JSON file without regenerating.",
    )

    args = parser.parse_args(argv)
    repo_root = args.repo_root.resolve()

    if args.verify_only is not None:
        if not args.verify_only.is_file():
            print(
                f"VERIFY FAIL: manifest file not found: {args.verify_only}",
                file=sys.stderr,
            )
            return 1
        manifest = json.loads(args.verify_only.read_text(encoding="utf-8"))
        errors = verify_manifest(
            manifest, repo_root=repo_root, verify_files=True, verify_counts=True
        )
        if errors:
            for err in errors:
                print(f"VERIFY FAIL: {err}", file=sys.stderr)
            return 1
        print(
            f"VERIFY PASS: {args.verify_only} "
            f"({manifest['artifact_count']} artifacts, "
            f"manifest_sha256={manifest['manifest_sha256']})"
        )
        return 0

    try:
        manifest = build_manifest(
            repo_root=repo_root, release_version=args.release_version
        )
    except FileNotFoundError as exc:
        print(f"BUILD FAIL: {exc}", file=sys.stderr)
        return 1

    rendered = json.dumps(manifest, indent=2, sort_keys=False) + "\n"

    if args.json_out is not None:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(rendered, encoding="utf-8")

    if args.verify:
        to_verify = (
            json.loads(args.json_out.read_text(encoding="utf-8"))
            if args.json_out is not None
            else manifest
        )
        errors = verify_manifest(
            to_verify, repo_root=repo_root, verify_files=True, verify_counts=True
        )
        if errors:
            for err in errors:
                print(f"VERIFY FAIL: {err}", file=sys.stderr)
            return 1
        counts = to_verify["live_counts"]
        print(
            f"VERIFY PASS: SexOS {to_verify['release_version']} "
            f"{to_verify['release_channel']} "
            f"({to_verify['artifact_count']} artifacts, "
            f"binaries={counts['budgeted_binaries']}, "
            f"formal_suites={counts['formal_proof_suites']}, "
            f"ci_fuzz_bins={counts['ci_fuzz_bins']}, "
            f"seeded_fuzz={counts['seeded_fuzz_targets']}, "
            f"waves={counts['wave_count']}, "
            f"manifest_sha256={to_verify['manifest_sha256']})"
        )
    elif args.json_out is None:
        sys.stdout.write(rendered)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
