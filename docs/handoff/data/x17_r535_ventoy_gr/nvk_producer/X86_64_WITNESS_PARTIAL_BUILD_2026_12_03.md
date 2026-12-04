# NVK output witness: partial x86-64 build receipt

This receipt covers **only the compute output-address witness subset** on
`codex/ga104-compute-va-witness` at `c3a1719d37a37944e75840b0f874b1473abc0087`.
It is **not** a build of the combined integration head `14cf646c6`: that
revision has 18 patched Mesa paths, including injected
`nvk_oracle_target.c`, whereas this branch patches 16 paths. The graphics
raw-target C unit was **not compiled** in this run. This receipt does not
establish a linked Vulkan ICD or a GA104 hardware result.

| Input | SHA-256 |
| --- | --- |
| Official Void x86-64 ROOTFS, 2025-02-02 | `3f48e6673ac5907a897d913c97eb96edbfb230162731b4016562c51b3b8f1876` |
| Mesa 25.0.3 release archive | `5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b` |
| `prepare_mesa.py` | `dbaa6994638328189ddfb417234219cf88e106ee62fc4c231e73b88c6913f41f` |
| Injected `nvk_oracle_capture.c` | `26e9f1d6cd8c6907c950facbcd0e05130c25c0fe4b2ccb8cf4fcb052040db87c` |

The existing `sexos-ci` Colima ARM64 VM ran the Void x86-64 rootfs through
QEMU linux-user/binfmt. The prior x86 build environment had been cleaned, so
the pinned rootfs was restored and its build dependencies installed. The
patcher printed `Checked 16 Mesa paths` and `Patched 16 Mesa paths` against
the clean archive. Meson configured the headless Nouveau Vulkan selection:

```sh
meson setup build --buildtype=debug \
  -Dvulkan-drivers=nouveau -Dgallium-drivers=[] -Dplatforms=[] \
  -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dllvm=disabled \
  -Dlibunwind=disabled -Dvalgrind=disabled
```

The six **compute-witness subset** C objects below **compiled successfully for x86-64**
with Ninja in the Void rootfs (the first five in one command, the injected
recorder in a second command):

```text
src/nouveau/vulkan/libnvk.a.p/nvk_buffer.c.o
src/nouveau/vulkan/libnvk.a.p/nvk_cmd_copy.c.o
src/nouveau/vulkan/libnvk.a.p/nvk_cmd_dispatch.c.o
src/nouveau/vulkan/libnvk.a.p/nvk_descriptor_set.c.o
src/nouveau/vulkan/libnvk.a.p/nvk_device_memory.c.o
src/nouveau/vulkan/libnvk.a.p/nvk_oracle_capture.c.o
```

The **full subset** `ninja -C build src/nouveau/vulkan/libvulkan_nouveau.so`
did not link. Four bounded attempts, at `-j6`, `-j2`, `-j1`, and `-j4`,
stopped in four different **unmodified** Mesa objects:

| Attempt | Failed source/object | Failure |
| --- | --- | --- |
| `-j6` | generated `nv_push_cla140.c.o` | GCC `cc1` internal compiler error: segmentation fault |
| `-j2` | generated `nv_push_clb197.c.o` | compiler process exit 139 |
| `-j1` | generated `nv_push_clc797.c.o` | GCC `cc1` internal compiler error: segmentation fault |
| `-j4` | `nir_lower_clip.c.o` | GCC `cc1` internal compiler error: segmentation fault |

The changing failure site, including a serial build, is consistent with
unstable compiler execution under x86 emulation; it is **not** proof of a
source defect or a successful full build. The VM filesystem was 4.3 GiB
used with 15 GiB free after the last attempt. No ICD load or x17 test was
claimed.

For a native Void x86-64 retry, use a disposable unpack of the verified Mesa
archive with this repository's `nvk_producer` directory available as
`$PRODUCER`:

```sh
python3 "$PRODUCER/prepare_mesa.py" --check "$MESA_TREE"
python3 "$PRODUCER/prepare_mesa.py" "$MESA_TREE"
cd "$MESA_TREE"
meson setup build --buildtype=debug \
  -Dvulkan-drivers=nouveau -Dgallium-drivers=[] -Dplatforms=[] \
  -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dllvm=disabled \
  -Dlibunwind=disabled -Dvalgrind=disabled
ninja -j2 -C build src/nouveau/vulkan/libvulkan_nouveau.so
file build/src/nouveau/vulkan/libvulkan_nouveau.so
sha256sum build/src/nouveau/vulkan/libvulkan_nouveau.so
```

This native build command is a proposed validation step for this 16-path
subset, not a result of this receipt. For the combined 18-path integration
head, re-extract Mesa and run its own patcher, then compile
`nvk_oracle_target.c.o` and link the ICD; neither occurred here. The previous
full x86-64 ICD receipt in
[`../X86_64_BUILD_RECEIPT_2026_12_03.md`](../X86_64_BUILD_RECEIPT_2026_12_03.md)
applies to the earlier recorder revision, not this witness revision.
