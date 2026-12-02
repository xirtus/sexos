# v7 bounded capture focused Linux compile — 2026-12-02

**Both changed Nouveau C objects compile as x86-64 ELF.** This is a compile check of the v7 capture patch, not a linked module, ISO, Linux runtime capture, or x17 hardware result.

The disposable builder used the cached `sexos-ci-runner:latest` image (image ID `0318777eb8fe`) under Colima's `sexos-ci` QEMU amd64 emulation. The official Linux 6.13.8 tarball was 148,581,924 bytes and passed SHA-256 `259afa59d73d676bec2ae89beacd949e08d54d3f70a7f8b0a742315095751abb`. The published v5 startup patch and v7 patch were applied in that order. The v6 patch modifies only `nvkm/subdev/gsp/r535.c`, so it was not needed to compile the two v7-modified translation units. The v7 patch SHA-256 is `7f9431a7bee669a033d4fbb83e2deb30a8dbd7aca92928d401ffb5eaba751297`.

The image's GCC is 13.3.0. The temporary `.config` came from x86-64 `defconfig`, with PCI, DRM, debugfs and `CONFIG_DRM_NOUVEAU=m` selected, followed by `olddefconfig`; its SHA-256 was `a01f048fbc9889476b244749b7bbb38e3f15c693ca3c2e7eda0dabf128278865`. `make -j1 prepare` completed, then `make -j1 drivers/gpu/drm/nouveau/nouveau_dma.o drivers/gpu/drm/nouveau/nouveau_drm.o` completed. The first preparation attempt required flex/bison, libelf development headers and `bc`, which were installed only in the disposable container. A concurrent emulated GCC run suffered one transient `cc1` segmentation fault; the sequential retry completed.

| Compiled object | SHA-256 |
| --- | --- |
| `nouveau_dma.o` | `b8d70544549246360f92d5e73c7867f80a7618c5b6b150466769ef687fe39f74` |
| `nouveau_drm.o` | `cad1688a130469ca96a6c668243245887579f61060b3a2fc172c36feb457b403` |

The user-space `exec_capture.c` also compiled on Linux with `-Wall -Wextra -Werror` into an x86-64 ELF shared object, SHA-256 `3051c6cd660ad71530532dd0cf8b81dc517e605940bef67d89be3091c41f3fdb`. A mock dynamically linked `drmCommandWriteRead` call under `LD_PRELOAD` produced one EXEC, one push descriptor, and a zero-loss terminal line. This validates Linux symbol interposition and the recorded ABI fields in the mock; it does not establish that the pinned NVK package routes its live call through the preloaded symbol. Four parser tests and shell syntax also passed locally.

Before any v7 hardware boot, rebuild and link the full Nouveau module from the **exact pinned Artix config/toolchain** and v5+v6+v7 patch stack; confirm module vermagic, signature, debugfs parameters and firmware. Bake the v7 worker and capture tools into a distinct ISO, then rehearse boot and export to a disposable USB image in QEMU. Preserve the v6 known-good ISO and v5 fallback. The v7 patch has not been run on the x17.
