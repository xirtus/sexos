# SexOS editions

SexOS ships as editions cut from **one build and one kernel**. An edition is a list in
[`spec/editions.toml`](../spec/editions.toml): which boot services start, which programs go in the
program store, which firmware packs ship, which update channel the machine follows, and
a size budget. `scripts/compose_edition.py` copies the build's own files into each
edition's `iso_root`, byte for byte, and rewrites `limine.cfg` to match.

| Id | Shown as | What it is |
|---|---|---|
| `flagship` | Deluxe (name pending) | The full desktop with every app |
| `ultralight` | Ultralight (name pending) | The same desktop with a small app set, for old and low-memory machines |
| `server` | Server (name pending) | Storage, network, remote admin, VMs, model serving, X9 services. v1 boots to a Spindle console; v2 is headless |

Ids never change; names do (Andreas picks them).

## Why not build profiles

`sexos_build_spec.toml` forbids `SEXOS_BUILD_PROFILE` and `CARGO_FEATURE_*` so a build
always means one thing, and per-edition kernel features would mean three kernels to prove
on hardware. Composing after the build keeps one kernel and costs seconds, not a rebuild.

## Use

```sh
scripts/compose_edition.py --report                      # sizes of every edition
scripts/compose_edition.py ultralight --out out/ultralight --iso
```

`--boot-img` remakes `boot.img` for the edition, `--iso` also packs
`out/<edition>/sexos-<edition>.iso`. A bootable edition may not drop a boot service its
menu entries start.

## Server v1 and v2

Programs are started and tracked through the Shell today (program records, windows,
close routes), so a machine without the Shell could run boot services but no programs.
**Server v1** therefore keeps the desktop's boot services, ships no desktop apps or
firmware packs, and comes up in Spindle; CI boots it with 1 GiB. **Server v2** leaves
out the display, Shell and sound services once the pod supervisor (`sexpod`) starts and
tracks programs, which is the kernel-half plan's program-lifecycle stage; BOOT's rows
then become data with an all-or-nothing desktop group.

## Stages

E1 manifest and composer · E2 Ultralight image + CI `editions` job · E4 Server v1
console image · E3 BOOT without desktop modules (Server v2) · E5 sshd and remote admin over X9 · E6 update
channels per edition · E7 Patchwork collections move a machine between editions · E8
tuning and benchmarks. Plan with sizes, server design and the Rust server app order:
https://claude.ai/artifact/TDReyK94C4JqEWxHeCqspX
