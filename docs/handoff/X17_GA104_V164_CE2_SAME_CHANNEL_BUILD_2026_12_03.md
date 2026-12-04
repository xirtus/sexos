# x17 v164 CE2 same-channel candidate: build receipt

This opt-in candidate tests a second C7B5 VRAM round trip on the same scheduled
C56F channel after the first packet is fully verified. It remains **staged only**.
Run and record the separate signed v163 read-only GR preflight before considering
this active CE candidate. No x17 or Void command was sent during this build.

Source is PR #1020 head `a663ce186`. `diagnostic-ce2-same-channel` includes
`diagnostic-vram-roundtrip-long`, the established GA104 flush page, VT-d
sampling, and the `diagnostic-sysmem-copy` boot path. The two passes retain the
proven 64-byte and 3968-byte payload sizes. Each fresh channel gets a second
packet in GPFIFO slot 1, a new source seed and fence tokens offset by `0x100`.
The first packet must have `GP_GET=GP_PUT=1`, both fences, exact bytes/guards,
and no GSP fault before the shared DMA pages are rewritten. The second must
reach `GP_GET=GP_PUT=2`, its distinct fences and exact bytes/guards before
STOP, idle confirmation and RM object FREE. On any ambiguous publication or
timeout, the BOOT DMA pool and VRAM registration remain reserved. The feature
excludes the CE2 IRQ source experiment.

Host gate: `cargo test -p sex-gpu-nv --lib` passed 69 tests; `cargo check -p
sexgpu-nv --features diagnostic-ce2-same-channel --target
x86_64-unknown-none` passed. The PIC/PIE release build used
`RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' cargo build --locked
--release -p sexgpu-nv --features diagnostic-ce2-same-channel --target
x86_64-unknown-none`. Its ET_DYN GPU ELF SHA-256 is
`bd781277e90c7c3593dba67b82307e861ff23986eae61b70c5130cf42a2de163`.

`scripts/x17_boot_overlay.py` replaced only `servers/sexgpu-nv` on the
accepted v162 parent image SHA-256
`6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778`.
The inventory recorded 26 unchanged files. The signed v164 bundle is
`/tmp/sexos-handoff-20261130/x17-v164-ce2-same-channel/`; image SHA-256 is
`95fbff31deb2d8174d5515fc94e09cfd019e580820268cd615e0de4d4ce25c3a`
(34,603,008 bytes). `sexos-release verify keys/release.pub` returned
`good: version 164 (34603008 bytes)`.

A bounded 40-second QEMU q35 UEFI boot of a **copy** of this image reached
three `[display.heartbeat]` records with zero `PANIC:` lines. Serial log
SHA-256 is `f633ebe68741fcc493ea911a63cace68c474830b5b3b486ca241ffe60e7613da`.
QEMU proves bootability only; it does not emulate the x17 GA104 or prove CE
reuse. The Void v7r3 capture proves a separate 4 KiB R535/NVK copy with
zero trace loss, but lacks a direct EXEC descriptor-to-producer join and does
not identify its physical CE instance. It does not validate this new channel
reuse path.

The hardware gate is a fresh NVIDIA profile boot after v163 is recorded:
observe both passes' `phase=published` and `phase=verified` on the same CHID,
GP_GET/GP_PUT 1→2 per channel, distinct fences, exact bytes/guards, clean
STOP/idle/FREE receipts, and zero sampled RTX VT-d faults. Keep DMA and VRAM
backing pinned regardless of the outcome until a separately verified reset or
retirement permits reuse.
