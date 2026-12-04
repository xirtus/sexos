# Native Wild safe relink proof — 2026-11-30

The native `x86_64-sex-std` Wild linker scans executable ELF `PT_LOAD` bytes
after each link. A refused WRPKRU, XRSTOR, or XRSTORS byte triple triggers an
in-process relink with deterministic section shuffle seeds 1–256. A failed or
exhausted search removes the output and fails the link.

## Reproduction

```sh
bash scripts/selfbuild/build_wild_sexos.sh
rustc --edition=2024 --test scripts/selfbuild/wild_safe_elf.rs -o /tmp/wild-safe-elf-tests
/tmp/wild-safe-elf-tests
truncate -s 1G /tmp/wild-safe-source.img
python3 scripts/wild_sexos_gate.py --retry-probe \
  --iso /path/to/sexos-v1.0.0.iso \
  --source-disk /tmp/wild-safe-source.img \
  --wild target/wild/sexos/wild --out /tmp/wild-safe-retry-gate
```

The gate assembles `scripts/selfbuild/fixtures/wild_retry_probe.s` and first
confirms with host Wild that seed 0 yields `0f c7 18` at `0x1211` and seed 1
is clean. It fetches the input object into Wild's private folder on the guest,
links with native Wild, extracts the guest output from SexFS, and checks it
with `scripts/key_bytes.py`.

## Local result

- Source commit: `3ecd1f452` (B5 merged master), with this follow-up applied.
- Runtime ISO commit: `111eb661b`; ISO SHA-256:
  `0a636ebb00ef20709c392f0f0600af37f71a88b0b369c712caa7ab3cb054ebe0`.
- Native Wild: 7,137,544 bytes; `scripts/key_bytes.py` clean; QEMU
  `wild --version` exited 0.
- Native retry QEMU log: `wild: refused executable bytes at 0x1211; retrying
  (seed=0)`, then `wild: safe executable layout at seed=1`; exit status 0.
- Extracted ELF: 1,626,184 bytes, SHA-256
  `5553887d2fca26aadc047f0b2c7714a5e8a5e5864a44ba2c233844f88c221b6c`;
  `scripts/key_bytes.py` clean.
- Scanner tests: 2 passed (all three forbidden patterns, benign register
  forms, 64 KiB read boundary, non-executable segment, ET_REL, malformed
  segment).

The fixture proves one actual retry on a current image. It does not prove that
every large output has a safe layout among 256 seeds; that bounded failure is
reported to Cargo as a link error.
