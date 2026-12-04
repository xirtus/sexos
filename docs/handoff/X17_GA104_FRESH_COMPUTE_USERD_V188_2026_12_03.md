# x17 v188 fresh child USERD/CHRAM observation

The signed bundle is staged at
`/tmp/sexos-handoff-20261130/x17-v188-compute-fresh-userd-observe`.
Require a physical v187 C7C0 ALLOC-only pass first. v188 repeats that
sequence in a fresh GPU epoch and samples USERD GET/PUT and raw CHRAM
after the existing 250 ms quiet window, then parks. No x17 deployment
occurred for this image.
[Current physical prerequisite order](X17_GA104_FRESH_COMPUTE_LADDER_2026_12_03.md)

## Signed image and build

| Field | Value |
| --- | --- |
| Integration source commit | `9a31f3d6e638e43646f4217f12465b98799fc7e3` |
| Signed v188 image SHA-256 | `3de80d87406e09bc6091c877d88d6edd0b5826f6775852fda329a4b2252907fd` |
| GPU ELF SHA-256 | `2510c7be84a6dd48052620d2293286ec6e81bad6d54d6272ecd74447989667d6` |
| Kernel ELF SHA-256 | `1858c9e94457b80b8e0cb1f1b742429e96ddaeb76b7d79b4d5dd23ffceb7e9cd` |
| Signed v162 parent image SHA-256 | `6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778` |

The clean source worktree is
`/private/tmp/sexos-ga104-v188-fresh-userd-image`. The 34,603,008-byte
image overlays only `servers/sexgpu-nv` and `sexos-kernel` on signed
v162. The full FAT16 boot sector and 25 other files match the parent.
FAT extraction reproduced both built ELFs byte for byte. The GPU ELF
is x86-64 `ET_DYN`. The kernel entry is `0xffffffff80200040` and its
four upper-half load segments passed the page-permission gate.

The explicit GPU feature is `diagnostic-compute-gr-fresh-userd` and the
explicit kernel feature is `diagnostic-gpu-elf-swap`. The compiler feature
lists match the expected sets recorded in the bundle. The extracted GPU
service has the lifecycle and C7C0 exact reply markers and the
`[nvidia.compute.fresh_userd]` terminal with `gp_get`, `gp_put`, and
`token_rpc=none`. The v187 allocation-only terminal, legacy token RPC
diagnostic and publication/fence markers are absent. The source hashes,
verbose logs, release-tool lockfile and `stage-188.sh` are in the bundle.

## Host verification

The v162 parent and v188 bundle verified with `keys/release.pub`. A
temporary copy booted in q35/TCG through UEFI USB and Limine to the Bochs
firmware framebuffer, reported `gpu=0`, emitted four display
heartbeats, and recorded zero panics during the 45-second run. QEMU exited
on the configured timeout, status 124. Signature and manifest checks
passed again afterward. The host GPU suite
`cargo test --locked -p sex-gpu-nv -p sex-satin` passed 300 tests, with
one ignored. These checks establish the fallback boot and host behavior.
Physical GA104 observation remains pending.

Read-only verification from the clean source worktree:

```sh
bundle=/tmp/sexos-handoff-20261130/x17-v188-compute-fresh-userd-observe
tools/sexos-release/target/release/sexos-release verify keys/release.pub "$bundle"
(cd "$bundle" && shasum -a 256 -c SHA256SUMS)
```

## Physical receipt

Require a verified physical v187 pass before v188. Preserve the signed
image hash and full raw serial. In a fresh GPU epoch require the repeated
promotion and exact C7C0 ALLOC reply under client `0xc1d00003`, VAS
`0x90f10000`, channel `0xf1f00020` and object `0xbeff00c0`, then the
clean 250 ms RM/VT-d window. Keep the
`[nvidia.compute.fresh_userd] complete` line with client, VAS, channel,
object, runlist, CHID 32, raw `chram`, raw `gp_get` and `gp_put`, and
`token_rpc=none backing=retained submission=none`. The driver reports
observed values, including a nonempty USERD or disabled CHRAM. Separate
GET, PUT and CHRAM reads leave atomicity, installed PDB and sustained
idleness unproven.

The v188 observation adds no RM RPC, BAR0 write, USERD write, GPFIFO
publication or notification. A future submit-token RPC needs a separately
qualified capture because the GSP path generates internal token state.
[Observation and token ABI evidence](X17_GA104_FRESH_C7C0_DISPATCH_EVIDENCE_2026_12_03.md)
