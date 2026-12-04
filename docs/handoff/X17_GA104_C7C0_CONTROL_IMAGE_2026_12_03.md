# x17 v172 C7C0 no-dispatch control image

This untested image is superseded by the revised signed
[v173 control image](X17_GA104_C7C0_CONTROL_V173_2026_12_03.md).

The signed diagnostic is staged in
`/tmp/sexos-handoff-20261130/x17-v172-c7c0-no-dispatch-control`.
The physical x17 remains in Void for the R535 oracle. Physical validation
of the SexOS control is pending.

## Image identity

| Field | Value |
| --- | --- |
| Integration source commit | `f6a85086638b6d2e56180fd6cc99227c159ab059` |
| Signed v172 image SHA-256 | `2d6c5d6c3c1a0ffe8aab258a19fa41ae49c105046c8e78875c3626747f864faa` |
| GPU ELF SHA-256 | `a0fa718e6c3a975943bd5432e68541827041b6d7d2f61699bcbaeaaabda9e7ad` |
| Kernel ELF SHA-256 | `d7bf97fadf4c7424bc5ff0fd72b70b482cc538ae82fd804c7f19f6e9e913a3d1` |
| Signed v162 parent SHA-256 | `6e7fbc8e1f8e4b3bb952d385f439bf682e3448f4311d2086027a03bd9066e778` |

The 34,603,008-byte FAT16 image replaces `servers/sexgpu-nv` and
`sexos-kernel` on the signed v162 parent. The other 25 files and the entire
boot sector match the parent. The kernel was rebuilt from the current source
pin and matches the kernel hash from v169–v171. The x86-64 kernel entry is
`0xffffffff80200040`, and all four load segments passed the upper-half and
page-permission gate. The embedded GPU service passed the x86-64 `ET_DYN`
gate. FAT-extracted kernel and GPU files matched the build outputs byte for
byte. Ed25519 signing used the existing release key, and verification against
`keys/release.pub` passed for both the v162 parent and the v172 candidate.

## Build and verification

The clean isolated build used `/tmp/ga104-x17-v172-f6a8508` at the
integration source commit above. The checked-in feature remains default-off.
The v172 service build explicitly enables only `diagnostic-compute-gr-control`
plus its transitive Cargo feature dependencies, as recorded in the verbose
build log. Compiled serial strings cover attempt, publication with
`shader_dispatches=0`, and fence completion.

```sh
build=/tmp/ga104-x17-v172-build
mkdir -p "$build"
RUSTFLAGS='-C link-arg=-Tkernel/linker.ld -C relocation-model=static' \
  cargo build --locked --release --verbose -p sex-kernel \
  --target x86_64-unknown-none --no-default-features --features diagnostic-gpu-elf-swap \
  >"$build/kernel.log" 2>&1
cp target/x86_64-unknown-none/release/sex-kernel "$build/sexos-kernel.elf"
RUSTFLAGS='-C relocation-model=pic -C link-arg=-pie' \
  cargo build --locked --release --verbose -p sexgpu-nv \
  --target x86_64-unknown-none --no-default-features --features diagnostic-compute-gr-control \
  >"$build/gpu-172.log" 2>&1
cp target/x86_64-unknown-none/release/sexgpu-nv "$build/sexgpu-nv-172.elf"
cargo build --release --manifest-path tools/sexos-release/Cargo.toml \
  >"$build/release.log" 2>&1
```

The bundle contains `stage.sh` with the exact overlay, signing, and bounded
QEMU commands. Verify the staged bundle from the worktree with these
read-only commands.

```sh
bundle=/tmp/sexos-handoff-20261130/x17-v172-c7c0-no-dispatch-control
tools/sexos-release/target/release/sexos-release verify keys/release.pub "$bundle"
(cd "$bundle" && shasum -a256 -c SHA256SUMS)
```

## Local boot and host tests

A 45-second q35/TCG run booted a temporary copy of the signed image through
UEFI USB and Limine to kernel entry. QEMU used the Bochs firmware framebuffer,
emitted 4 display heartbeats, and reported `gpu=0` in the device
manager manifest. The run recorded zero panics and exited at the configured
timeout, status 124. Ed25519 and all six recorded SHA-256 checks passed again
after QEMU. The logs are in the bundle.

The `sex-gpu-nv` and `sex-satin` host suites passed 288 tests, including the
exact single-entry control payload, enabled-idle CHRAM gating, and the
fence and guard checks. Physical C7C0 results remain pending.

## Physical prerequisites and pass receipt

Use a qualified GA104 epoch after the Void R535 oracle is preserved and
physical testing is authorized. Capture successful golden C797
initialization and the child C56F allocation, bind, schedule, promotion,
and C7C0 allocation in the same raw serial recording. Before publication,
the driver requires a correlated RM work-submit token matching
`(runlist_id << 16) | chid`, CHRAM enabled and idle, zero GP_GET and GP_PUT,
and a zero private fence.

The control emits one eight-dword C7C0 setup and semaphore packet through
one GPFIFO entry. **The control performs zero shader dispatches.** Require
`GET=PUT=1`, fence `0xc7c00001`, an unchanged adjacent guard, an idle GR
channel across the 250 ms quiet window, and clean RM event, CHRAM fault, and
VT-d receipts. The fence wait is bounded to 1,000 ms. Every outcome parks
the driver with the channel reservation, DMA, VAS, and GR context mappings
retained. Shader dispatch has separate source and hardware evidence
requirements documented in [the compute packet gate](X17_GA104_R535_COMPUTE_PACKET_GATE_2026_12_03.md).
