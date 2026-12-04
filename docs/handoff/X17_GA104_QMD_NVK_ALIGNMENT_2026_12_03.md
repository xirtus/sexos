# GA104 compute QMD: Mesa NVK 25.0.3 alignment

The shader-enabled SexOS compute draft had values that differed from the
pinned Mesa NVK 25.0.3 `Qmd3_0` encoder. This change corrects the host-side
draft before any shader-enabled x17 publication. The
[R535/NVK oracle plan](data/x17_r535_ventoy_gr/README.md) identifies the
pinned producer; the corresponding source files inspected locally were
`src/nouveau/compiler/nak/qmd.rs` and `src/nouveau/vulkan/nvk_cmd_dispatch.c`.

| Field | Previous SexOS draft | NVK 25.0.3 and corrected draft |
| --- | --- | --- |
| QMD group and cache invalidation bits | group `0x3f`, all invalidations set | group/invalidation bits zero; global caching set |
| Sampler index | via header (`1`) | independently (`0`) |
| SASS version | inferred `0x86` from SM86 | zero; NVK `Qmd3_0::new` does not set it |
| Shared-memory admission | 99 KiB | `NVK_MAX_SHARED_SIZE` 48 KiB |
| Minimum SM configuration | fixed 8 KiB | derived from the requested shared-memory size |
| Maximum SM configuration | 100 KiB branch | derived from 48 KiB (`64 KiB` bucket) |

The code keeps the optional `RELEASE0` fence that the SexOS diagnostic owns.
It does not claim a byte-identical full QMD for the Void Vulkan workload:
shader code/header, register count, local memory, root descriptors, mapped
addresses, and the actual producer→EXEC→GPFIFO join still need the physical
R535/NVK capture requested on PR #1024. In particular, a valid QMD encoder
does not establish an executable shader.

Host verification: `cargo test --locked -q -p sex-satin` passed all suites;
`cargo test --locked -q -p sex-gpu-nv --test compute_probe` passed eight tests
with one pre-existing ignored test; the no-std x86-64 server check with
`diagnostic-compute-gr-fresh-control` passed. No new x17 image was deployed.

The [native x86 CI run](https://github.com/xirtus/sexos/actions/runs/47194234501)
built the pinned combined Mesa ICD, called its exported `nak_fill_qmd` with
the same fixed metadata as `sex-satin/examples/ga104_qmd_oracle.rs`, and
byte-compared both 256-byte outputs. `cmp` passed. Both files have SHA-256
`d1f8423e014a63e2a5732a79b192aee3dc6affcf565a1522d6c0285b2cab100e`.
The bridge asserts Mesa's packed `nv_device_info.cls_compute` offset `0x6a`,
verified against the compiled function's instruction stream; this corrected
an initial standalone C packing mismatch. The gate is a compiled-producer
check without a GPU. Shader mapping, dispatch and completion on x17 remain
unverified.
