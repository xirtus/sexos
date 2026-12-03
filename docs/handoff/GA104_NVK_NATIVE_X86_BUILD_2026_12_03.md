# Combined GA104 NVK capture: native x86-64 build

The [GitHub Actions run](https://github.com/xirtus/sexos/actions/runs/47128398925)
for [PR #1029](https://github.com/xirtus/sexos/pull/1029) completed successfully
on 2026-12-03 (4m11s, exit 0). The runner was native x86-64 Ubuntu 24.04,
building inside a Void x86-64 rootfs. The PR was based on integration commit
`e2ebc02e52dd4d2a0ada7e03687356cb674a369b`; workflow head was
`91c723105253d58443d102d62df2da587e82efed`. GitHub checked out its
synthetic PR merge commit `e2b5c9a9a9bad9bc2cd4d7d78883d58ed34def30`.

| Input or result | SHA-256 |
| --- | --- |
| Official Void 2025-02-02 x86-64 ROOTFS | `3f48e6673ac5907a897d913c97eb96edbfb230162731b4016562c51b3b8f1876` |
| Mesa 25.0.3 archive | `5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b` |
| Linked `libvulkan_nouveau.so` | `9d9b9ff67d57342878d8a737ace1850b7ef787a43c72056c48f5d5841ab11e8a` |
| Uploaded `summary.txt` | `d8f4e5a5b4273e094c0a48c250ebdcdf6a0cadf83974a6660c6112f61addb79f` |
| Uploaded `build.log.gz` | `53a7c2456cbbedac2677311ca95a02ecbc11edc733b1da953c6732a25ff6af2b` |

The script verified both downloads, ran `prepare_mesa.py --check` and apply
against the **combined 18-path patch**, and completed Ninja **860/860**.
The bounded artifact shows `nvk_oracle_target.c.o` compiling at step 836 and
the final ICD link at step 860. `file` identified the output as an x86-64 ELF
shared object; `ldd` ran successfully. The uploaded artifact contains only a
summary and a gzip of the last 2,000 build-log lines (about 17 KiB total),
with no archives or build tree.

This establishes a native x86-64 **compile and link**, including the compute
witness and graphics target hook. It does not establish Vulkan loader success,
NVK enumeration, GPU execution, output pixels, or x17 hardware behavior.

## Bounded Void transfer artifact

A second [native x86-64 run](https://github.com/xirtus/sexos/actions/runs/47129516022)
at PR head `da1824c8742326dde7aebb139e68abcc845b8975` also passed (3m58s,
exit 0). GitHub checked out synthetic merge commit
`8248c1dae8d8c685260994b3ead64d492f40329d`. Its unstripped ICD hash
matched the first run exactly. The workflow stripped unneeded symbols from a
copy and uploaded the 19,241,408-byte (`18.35 MiB`) x86-64 ELF as
`libvulkan_nouveau.stripped.so` in the `ga104-nvk-native-x86-build` artifact.
The artifact has **three-day retention** and a 64 MiB per-file cap.

| Second-run artifact | SHA-256 |
| --- | --- |
| Stripped ICD | `25a90c8006ceed1ea2a3db6fc850fc8eac0b9ae1e2312408736856f397939282` |
| `summary.txt` | `e68d84901e1827c70d8ac462f917ac8b5b86aa28adf335879e4e9d53bde00dc4` |
| `build.log.gz` | `c1f9b41f70e9e43239c528301f44e0da0fd4872ee8d2f3e7e4ff97e3fa43c2a9` |

The stripped file is a **candidate for read-only loader checks on x17 Void**,
not a proven x17 driver. Before use, verify its SHA-256 and run `ldd` there:
the CI rootfs uses current Void glibc, libdrm, and Vulkan packages, which may
not match x17's installed versions. Do not infer successful NVK enumeration
or GPU execution from this build artifact.

## Combined ICD loader smoke

The [native x86-64 smoke run](https://github.com/xirtus/sexos/actions/runs/47133497294)
for [PR #1030](https://github.com/xirtus/sexos/pull/1030) passed in 3m34s
at PR head `bc9f0f0b746e6e3eae68b810254c54bd46352b94`. GitHub checked out
synthetic merge commit `01b60d382a649cb59ce3fc548ee8689c35fb76d4`.
The C smoke source SHA-256 was
`aec2d1f2a262010b1219bd0e344f43f86116fc993204d5aad82bd05c00a648ab`.
The runner's `/dev/dri` contained `card0`, but the combined NVK ICD
enumerated **zero** physical devices.

```text
ICD RTLD_NOW=PASS interface=7
ICD vkCreateInstance=0
ICD vkEnumeratePhysicalDevices=0 count=0
loader vkCreateInstance=0
loader vkEnumeratePhysicalDevices=-3 count=0
```

The ICD was selected through an absolute-path `VK_DRIVER_FILES` manifest.
The direct ICD and Vulkan loader paths were checked separately; the loader's
`-3` is `VK_ERROR_INITIALIZATION_FAILED` with no usable physical device.
The smoke had a 30-second timeout with a 5-second kill grace and a strict
nonzero exit on any unexpected result. The linked and stripped ICD hashes
matched the earlier successful runs.

| Smoke-run artifact | SHA-256 |
| --- | --- |
| `icd-smoke.txt` (100-line cap) | `8efee9f8c4fed1cb71d49b139d5b142634068bba8a4e8213cfab582e4f749415` |
| `summary.txt` | `41ed0ca0c934e2692cd218a8618e006390707b237d7a17623351430e11d17f28` |
| `build.log.gz` | `3c78f185c7b518f9ae52957b616c37a17d6b588fe5f4903e10049cbdb039a720` |

This proves loader and ICD behavior only on the CI runner. It does not prove
x17 ABI compatibility, GA104 enumeration, command execution, or output.
