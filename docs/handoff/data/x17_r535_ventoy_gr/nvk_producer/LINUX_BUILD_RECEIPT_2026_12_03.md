# NVK producer hook Linux compile receipt — 2026-12-03

This is a **host compile and load check**, not an x17 GPU result. The patched
Mesa 25.0.3 headless Nouveau Vulkan ICD built inside a disposable Debian 13
ARM64 guest. The guest and its download caches were removed after the run.

| Input or result | Identity |
| --- | --- |
| Mesa release archive | `mesa-25.0.3.tar.xz`, SHA-256 `5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b` |
| Capture source | `nvk_producer/` at SexOS integration `bbdf79d0d`; `prepare_mesa.py` pinned all 10 touched preimages and added two backend files |
| Guest toolchain | Debian 13 ARM64; GCC 14.2.0, Rust 1.85.1, Meson 1.7.0, Ninja 1.12.1, libdrm 2.4.124, cbindgen 0.27.0 |
| Meson selection | `vulkan-drivers=nouveau`, `gallium-drivers=[]`, `platforms=[]`, `llvm=disabled`, `egl=disabled`, `gbm=disabled`, `glx=disabled`, `libunwind=disabled`, `valgrind=disabled`, `buildtype=debug` |
| Build | Ninja 858/858, ending with `src/nouveau/vulkan/libvulkan_nouveau.so`; all seven patched NVK C translation units compiled |
| Linked ELF | ARM64, SHA-256 `7936d9cd5e2ff507f4a1aa2e78f2547790898fd7596e49df1349f2438d83d75a` |
| Load check | `RTLD_NOW` load succeeded; Vulkan ICD interface negotiation returned version 5 |
| Fixture check | All seven `test_producer.py` tests passed in the Linux guest |

The first configuration attempt stopped because `cbindgen` was absent. After
installing it, configuration and compilation completed without capture-hook
compiler errors. The original console transcripts are retained below in
gzip form in `build_evidence/`. Their uncompressed SHA-256 values are:

| Transcript | SHA-256 |
| --- | --- |
| `build-first.log` | `82a95e8d324595fcba9c853c0e5cbe83736c116fdb6fae5250d664378115b203` |
| `build-retry.log` | `f104909ee7f154485f78d8099ef19a75a79152e7c53ca52e70c405abf568ac4e` |
| `fixtures.log` | `0239f3fbc9da19645e9d9c06d0769958cdca2c08f3665fc17237e580692622f3` |
| `elf.log` | `b3fbf90c87120f10c6cb419d943b67971e3db395ef9c4c1eb9d4e29b14d739a3` |

The next build gate is the pinned **x86-64 Void/Artix** capture image with its
own source, module, ICD and ISO hashes. This ARM64 build does not establish
GA104 enumeration, kernel capture compatibility, complete producer-to-EXEC-
GPFIFO joins on hardware, shader execution, pixel output, IRQ state or safe
retirement.
