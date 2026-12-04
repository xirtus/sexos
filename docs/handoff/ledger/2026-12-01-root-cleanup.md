# 2026-12-01 Root cleanup

- Removed three accidental root directories containing generated prompt text.
- Moved nine one-off root shell wrappers to `attic/root-wrappers/`. Their legacy implementations remain in `scripts/legacy/`, and the archived wrappers still resolve the repository root when run directly.
- Updated `scripts/legacy/bx.sh` to invoke its sibling QEMU script directly and removed the moved wrappers from the root allowlist.
- Proof: `scripts/dev/check_root_allowlist.sh --strict`, `bash -n` on the moved wrappers and `scripts/legacy/bx.sh`, and a search of `Makefile`, `scripts/`, and `.github/` for callers of the root wrappers.
