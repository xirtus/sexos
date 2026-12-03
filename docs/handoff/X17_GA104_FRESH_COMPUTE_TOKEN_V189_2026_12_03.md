# x17 v189 fresh child no-submit token RPC

The signed bundle is staged at
`/tmp/sexos-handoff-20261130/x17-v189-compute-fresh-token-no-submit`.
Require a successful physical v188 USERD/CHRAM observation first.
v189 repeats the child setup, then attempts one `c36f0108` token control
on the same retained child and parks. The control can change internal
GSP token state. The driver submission path writes no GPFIFO entry,
USERD PUT or doorbell. Physical GA104 behavior remains unverified.
[Current prerequisite order](X17_GA104_FRESH_COMPUTE_LADDER_2026_12_03.md)

## Signed image and source

| Field | Value |
| --- | --- |
| Integration source commit | `4d8846b1201d6728b112300462f7ba6cdabedbda` |
| Signed v189 image SHA-256 | `f20f28f92e0fdc7973873b1a5388318a98910bd8d780f5c3876fa38b50b38867` |
| GPU ELF SHA-256 | `5017d9ffe3424cea880c17ed064ed5a46eecc6855276931d732f651ff0df8a62` |
| Kernel ELF SHA-256 | `1858c9e94457b80b8e0cb1f1b742429e96ddaeb76b7d79b4d5dd23ffceb7e9cd` |
| Signed v162 parent image SHA-256 | `6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778` |

The clean build worktree is `/private/tmp/sexos-ga104-v189-fresh-token-image`.
The 34,603,008-byte image overlays only `servers/sexgpu-nv` and
`sexos-kernel` on signed v162. The full FAT16 boot sector and the other
25 files match the parent. FAT extraction reproduced both built ELFs
byte for byte. The GPU service is x86-64 `ET_DYN`. The kernel entry is
`0xffffffff80200040`, with four upper-half load segments that passed the
page-permission gate. The earlier bundles remain separate.

The explicit GPU feature is `diagnostic-compute-gr-fresh-token`; the
explicit kernel feature is `diagnostic-gpu-elf-swap`. The exact compiler
feature closures, source hashes, verbose logs and release-tool lockfile
are retained alongside `stage-189.sh`. The extracted GPU ELF contains
the prerequisite, token body/result, conflict and conflict-park markers.
It contains no earlier child terminal or control publication/fence marker.

## Host verification

The parent and candidate signatures verified with `keys/release.pub`.
A temporary copy booted through UEFI USB and Limine under q35/TCG to
the Bochs firmware framebuffer, reported `gpu=0`, emitted
four display heartbeats, and recorded zero panics in 45 seconds.
QEMU stopped on the configured timeout, status 124. Signature and all
six manifest hash checks passed afterward.

`cargo test --locked -p sex-gpu-nv -p sex-satin` passed 301 tests
with one ignored. Two host formatter tests verified 158-byte row bounds,
reconstructed the complete request and every reply length from 0 through
28, checked SHA-256, and covered missing or oversized replies. The
fixed-record width gate bounded every decisive token row to 150 bytes
or fewer. Both logs are in the bundle. QEMU verifies the default
framebuffer fallback. No x17 deployment occurred.

Read-only bundle verification from the build worktree:

```sh
bundle=/tmp/sexos-handoff-20261130/x17-v189-compute-fresh-token-no-submit
tools/sexos-release/target/release/sexos-release verify keys/release.pub "$bundle"
(cd "$bundle" && shasum -a 256 -c SHA256SUMS)
```

## Physical receipt

After the verified v188 pass, start a new GPU epoch and preserve the
signed image hash and complete direct serial or a filtered/full-log capture
including `[nvidia.compute.*]`. Ordinary Spindle `hw` echo omits those
tags. Require the same retained client, VAS, channel, C7C0 object and
route with enabled, idle CHRAM and GET=PUT=0 before the RPC.

Reassemble both 28-byte RM bodies from the offset rows and verify the
reported SHA-256 values. Retain the raw token separately from the
runlist/CHID-derived PF candidate. Require the immediate post-RPC
CHRAM/USERD sample, a clean 250 ms RM/VT-d window and the terminal
`backing=retained submission=none`. A valid conflicting nonzero token
has a separate observation and conflict-park marker. Preserve it as a
conflict, with no submission. Malformed or uncertain transport results
park and may leave no returned RM body. The receipt leaves doorbell
notification, installed PDB, GPU execution and retirement unverified.
[Token evidence and serial reconstruction](X17_GA104_FRESH_C7C0_DISPATCH_EVIDENCE_2026_12_03.md)
