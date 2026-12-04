# x17 GA104 fresh C797 no-op control v192

Signed and verified on the host. A physical v190 C797 allocation pass
is required before deploying v192. No v192 physical receipt exists.

| Item | Pin |
| --- | --- |
| Source | `da2be0c78d3a521bf9dbc88d6a306dee6ca4f384` |
| Image SHA-256 | `7858f540ba04fae68c246b7a2563d43d313397b06806ea16da030ae34774ccc4` |
| GPU ELF SHA-256 | `111de6880c790785a6fbad4302ca416b904f76337bdcf7d71454ad73d2e3cace` |
| Kernel ELF SHA-256 | `1858c9e94457b80b8e0cb1f1b742429e96ddaeb76b7d79b4d5dd23ffceb7e9cd` |
| Signed v162 parent SHA-256 | `6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778` |
| Physical v190 prerequisite source and image SHA-256 | `5095ddc23715872506b098540334cee05bad218c`, `e16bb587884f316b29b2786555527a31c2657b0cd96eff4f05c5b7617bf0ae73` |

Local bundle at
`/tmp/sexos-handoff-20261130/x17-v192-graphics-fresh-c797-noop`.
The signature, source and feature closure, build and test logs, FAT
overlay receipt, ELF headers, QEMU serial and checksum manifest are
in the bundle. The default-off GPU feature is
`diagnostic-graphics-gr-fresh-control`; the kernel feature is
`diagnostic-gpu-elf-swap`.

## Physical gate and receipt

Require the full separate fresh-boot sequence
v179 → v182 → v181 → v183 → v184 → v185 → v186 → v190 before v192.
Use direct serial from boot through the observation cutoff, or an
explicitly filtered capture that preserves the full ordered records.
Spindle's ordinary `hw` serial echo omits the GPU diagnostic tags.
Provide each pinned image and its own serial file to the
[receipt checker](../../scripts/x17_ga104_serial_receipt.py) with
`--vNNN IMAGE SERIAL`. Require `complete_graphics_c797_chain=true`
before deployment and `complete_graphics_control_chain=true` for a
physical v192 pass.

The checker correlates C797 ALLOC to the retained client `0xc1d00003`,
VAS `0x90f10000`, C56F `0xf1f00020`, and C797 `0xbeff003d`.
It reconstructs the 28-byte token request and reply from offset rows
and SHA-256 digests, verifies the reply and route candidate, and
requires ready CHRAM and empty USERD before and after the RPC. A
conflicting nonzero token parks before attempted publication. The
token RPC can change internal GSP state and the GSP sequencer can
write BAR0.

A pass requires the exact ordered graphics control markers:

```text
[nvidia.graphics.fresh_control] phase=control_attempt channel=0xf1f00020 runlist=0 chid=32 token=0x00000020
[nvidia.graphics.fresh_control] phase=control_published slot=0 entry=0x0000280000605000 push_bytes=40 put=1 shader_dispatches=0
[nvidia.graphics.fresh_control] phase=control_fenced get=1 put=1 fence=0xc7970001 guard=0x513ba710 chram=0x00000002 quiet_ms=250
[nvidia.graphics.fresh_control] complete c797=allocated shader_dispatches=0 backing=retained submission=control_fenced
```

The route and readable, enabled and idle CHRAM values come from the
receipt. The example shows GR0 runlist 0. Publication uses one
8-byte GPFIFO entry and one 40-byte push containing SET_OBJECT,
NO_OPERATION and a flushed one-word REPORT_SEMAPHORE. This is a
shader-free no-op fence. The polling deadline is 1 second with an
uninterrupted 250 ms qualifying window. Synchronous event draining
can extend wall time.

Preserve all backing at the park. Before publication attempt, a
qualified token error has `submission=none`. An attempt followed by
a publication error or incomplete capture leaves `submission=uncertain`.
An exact publication marker establishes `submission=control_published`
when later fence or fault evidence disqualifies the receipt. GuardClock
can park directly under `[nvidia.compute.fresh_c56f] stopped waiting_for_rm`
with `pool=retained`; the preceding attempt and publication markers
carry custody. A later RM/VT-d fault, driver failure, wrong epoch,
or contradictory diagnostic through EOF invalidates the pass.
Keep the raw serial alongside the checker JSON.

## Host verification

- The GPU and kernel release builds used the source pin and verified compiler feature sets.
- The signed overlay changed only the kernel and GPU service. All 25 other FAT files and the boot sector matched the signed v162 parent. The extracted kernel and x86-64 ET_DYN GPU ELFs matched their build outputs.
- The GPU/Satin host suite passed 304 tests with one ignored. The formatter harness passed five tests, including bounded token body, owner/state and publication-attempt rows. The receipt suite passed 54 tests using source-form serial fixtures.
- QEMU q35/TCG booted through firmware VGA with four display heartbeats, `gpu=0`, and no panic. The image signature and SHA-256 were verified again after the fallback run. This establishes fallback boot only.
