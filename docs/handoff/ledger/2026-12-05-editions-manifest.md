# Editions: one manifest, composed from one build (2026-12-05)

Stage E1 of the editions plan (docs/EDITIONS.md).

## What changed

- `spec/editions.toml`: three editions (`flagship`, `ultralight`, `server`) with their boot
  services, programs, firmware, menu entries left out, update channel and size budget.
- `scripts/compose_edition.py`: cuts an edition's `iso_root` out of a finished build,
  rewrites `limine.cfg`, checks budgets and that every kept file is the build's own;
  optional `--boot-img` and `--iso`; `--report` prints every edition's size.
- `scripts/tests/test_editions.py`: flagship is the build unchanged, every edition keeps
  the same kernel, Ultralight keeps the desktop without the big apps, Server has no
  desktop, a bootable edition cannot drop a boot service its menu starts, budgets.
- `docs/EDITIONS.md`.

## What did not change

The build, the default image, the kernel and every gate. Nothing composes in CI yet
(stage E2 adds the `editions` job).
