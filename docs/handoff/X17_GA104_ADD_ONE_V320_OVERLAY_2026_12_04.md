# GA104 add-one overlay prepared on accepted v320

Source branch: `codex/image66-ga104-addone` at `81a0c047b`. This is a
**diagnostic candidate**, not a completed Vulkan or CUDA driver and not an x17
shader result. It carries the pinned Mesa 25.0.3 SM86 192-byte scalar program,
its root/descriptor/QMD fixture, owned scratch, bounded C7C0 submission, and
exact output/fence/quiet fault checks. The fixture files passed their checked-in
SHA-256 manifest.

The earlier x17 v310 and repeat receipts stopped before shader dispatch:
the shader-free C7C0 control push reached `GET=PUT=1`, wrote fence
`0xc7c00001`, kept guard `0x513ba710`, and held the channel quiet for 250 ms.
That proves the fresh channel fetch path, not the Mesa program or output mapping.

The x86-64 PIE `sexgpu-nv` release ELF was built with
`diagnostic-compute-gr-mesa-add-one` and
`RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie'`. Its SHA-256 is
`ffbd57499f51e4da3eaa3e38414b8a732f2be3a9cb539824e7ed9838f87ca9ff`.

`scripts/image66_addone_overlay.py` compared the exact accepted v320 image
SHA-256 `d198943d75a9caa7611e9b23aa130f73e6f1bc333f44ee3058b6992b6f1cbf05`
against the supplied base pin, replaced only `servers/sexgpu-nv`, and compared
the full FAT inventory before/after. Unsigned candidate image SHA-256:
`ea87fe76a117c4ba37f5853cb3ef04dbf55b2180842eebbec6108e0bf8c952f7`.
The candidate remains outside Git at
`/tmp/sexos-handoff-20261130/x17-v320-ga104-addone-unsigned.img`.

The candidate reached `[boot.firstpaint.shell_ready] ok=1`,
`[sexinput.shell.ready.accept]`, three Silkbar clock ticks, and
`[shell.boot.windows] reference_layout=1` in QEMU. QEMU cannot execute the
GA104 shader. A wrong base hash was rejected before writing an output image.

Before an x17 run, compare and overlay the latest **accepted** signed base,
sign a fresh one-time NVIDIA update, and preserve the current accepted slot as
fallback. The first GPU result must report the fresh epoch, class admission,
GET/PUT, exact add-one output `0xa5a55a5a`, fence `0xc7c00001`, guard words,
CHRAM, RM/VT-d fault delta, and the required quiet interval. Retain mappings
on any timeout or mismatch. Repeat on a second fresh boot before claiming the
shader path works.
