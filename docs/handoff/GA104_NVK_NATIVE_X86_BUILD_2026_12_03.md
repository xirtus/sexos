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
