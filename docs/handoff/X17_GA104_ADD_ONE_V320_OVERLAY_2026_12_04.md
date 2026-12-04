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

## x17 acceptance

For a new image after the Bell v322 gate, use the
[post-v322 procedure](X17_GA104_ADD_ONE_POST_V322.md).

1. Verify the pinned SPIR-V, SM86 program, metadata, root, set-0 and QMD
   hashes with `bash scripts/ga104_nak_sm86/verify.sh`. Build the current
   x86-64 PIE release server with `diagnostic-compute-gr-mesa-add-one`
   only. The v310 control and the Mesa launch each consume the fresh
   channel's single publication attempt.
2. Record the source commit, server ELF hash and latest accepted signed
   base hash. Use `scripts/image66_addone_overlay.py` to compare the
   accepted base byte-for-byte, change only `servers/sexgpu-nv` and
   record the candidate hash. Use a separately authorized one-time
   NVIDIA update and preserve the current accepted fallback slot.
3. Capture serial from a qualified fresh boot. Require verified local
   R535 page-table readback, a correlated C56F/C7C0 child and live
   RM/PF token, and initial GET=PUT=0 with a ready CHRAM. Check the
   staged byte sizes `192/2048/64/256` and scratch size
   `tpcs × 32768`. The fixture's bindings are program `0x600000`,
   root `0x601000`, QMD `0x602000`, set-0 `0x601800`, storage
   `0x604000`, push `0x605000`, fence `0x606000`, ring slot zero
   `0x607000`, and scratch `0x800000`.
4. Require one `phase=published slot=0 put=1 dispatches=1` and a
   `phase=completed` sample with GET=PUT=1, input `0xa5a55a59`,
   output `0xa5a55a5a`, fence `0x00000000`, guard `0x513ba710`,
   and idle, fault-free CHRAM for at least 250 ms within the 1 s
   timeout. Require `rm_fault_delta=0 vtd_delta=0` on the completion
   record. The Mesa QMD disables semaphore
   release. The `0xc7c00001` fence is the v310 control witness.
5. Retain all backing after either outcome through verified retirement
   or reset. Repeat on a second qualified fresh boot before accepting
   the physical shader gate. Preserve both complete serial captures
   and the hashes of the accepted base, candidate and server artifact.

## Triage

| Evidence | Inspect next |
| --- | --- |
| Staged, publication absent | Last VAS/RM/route phase, C56F/C7C0 identities, token reply, zero USERD, exact push and ring validation. |
| Published, GET=0 and PUT=1 | Token/doorbell route, CHRAM and GPFIFO or push mapping and fetch. |
| Published, GET=PUT=1 and sentinel `0xdecafbad` | Direct dispatch packet, QMD cache invalidate and address, CBUF addresses, and SSBO/PTE visibility. |
| `dispatch_readback` error | Exact readback error, immutable input, zero fence, adjacent guard, and storage backing before another attempt. |
| `dispatch_events`, `dispatch_chram` or `dispatch_wait` | First RM fault/event backlog, CHRAM raw word, VT-d pending and overflow state. Retain mappings. |

The source changes after the recorded v320 candidate add strict packet
validation and the adjacent output guard. Use a newly built image for
these acceptance checks.
