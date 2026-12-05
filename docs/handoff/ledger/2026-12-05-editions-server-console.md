# Editions: Server v1 is a console server that boots in CI (2026-12-05)

## What changed

- `spec/editions.toml`: `server` is bootable. It keeps the desktop's boot services
  (programs are started through the Shell today), ships only server tools (ssh, tether,
  zebra, drag, rg, fd, bat, python, lua, stdnet, swatch), no firmware packs, and drops
  only the NVIDIA menu entry.
- `scripts/compose_edition.py`: comment lines right above a menu entry go with that
  entry, so a dropped entry takes its description with it.
- CI `editions` job: also composes the Server ISO and boots it with 1 GiB; artifact
  renamed `sexos-editions`.
- `docs/EDITIONS.md`: Server v1 (console) and v2 (headless, after `sexpod` starts
  programs).

## Not changed

The build, the default image and the kernel.
