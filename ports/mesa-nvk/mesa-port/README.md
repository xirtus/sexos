# Mesa 25.0.3 native NVK build pilot

The pilot builds upstream NAK's `bitview` dependency and links a program that calls its bit extraction code to the SexOS startup/runtime. It then configures the full upstream NVK ICD for Meson's `sexos/x86_64` host. The verified build produced an x86-64 static PIE with a nonzero entry and no ELF interpreter. The program was inspected on the build machine; it has not been run on SexOS. The ICD configure attempt stopped during a C executable link check.

## Replay offline

Run from the repository root. Supply the original tarball, an SDK output from `scripts/selfbuild/build_llvm_sexos.sh` containing `include-c` and `libcxx/include/c++/v1`, and a new output directory. The script verifies SHA-256 `5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b`, uses Cargo offline with the pinned toolchain and patched SexOS standard library, and disables Meson wrap downloads. Cache the repository's SexOS Rust dependencies and the pinned nightly's rust-src beforehand. All generated sources, objects, the resolved Cargo lock, runtime and logs go under the output directory. [Mesa release archive](https://archive.mesa3d.org/mesa-25.0.3.tar.xz) · [Mesa Meson build guide](https://docs.mesa3d.org/meson.html) · [Meson cross-file reference](https://mesonbuild.com/Cross-compilation.html)

```sh
ports/mesa-nvk/mesa-port/pilot.sh /cache/mesa-25.0.3.tar.xz /cache/sexos-llvm-out /tmp/nvk-pilot
```

Observed host setup was Apple arm64, Homebrew Clang/LLVM/LLD 23.1.5, Meson 1.12.1, Ninja 1.13.2, pkgconf 3.0.10, Python 3.13.14, Mako 1.3.10, packaging 25.0, MarkupSafe 3.0.3, PyYAML 6.0.3 and bindgen-cli 0.72.1. Rust was nightly-2026-07-22 (1.99.0-nightly, 0e29c21d9). The existing LLVM SDK recipe pins LLVM source revision `52ed14fcd56afc30f9cccd8ca8ce237c2eef7e04` and defaults to musl 1.2.5 C headers. C/C++ use the x86-64 freestanding ELF triple; Rust uses the repository's `x86_64-sex-std.json` and `sex-std`. Use the following host-tool preparation before disconnecting if these tools are missing.

```sh
python3.13 -m venv /tmp/nvk-python
/tmp/nvk-python/bin/pip install Mako==1.3.10 packaging==25.0 MarkupSafe==3.0.3 PyYAML==6.0.3
cargo +stable install --locked --version 0.72.1 --root /tmp/nvk-tools bindgen-cli
export PATH="/tmp/nvk-python/bin:/tmp/nvk-tools/bin:/opt/homebrew/opt/llvm/bin:$PATH"
```

## First blocking diagnostic

At `meson.build:1312`, Meson reports `C shared or static library 'atomic' not found`. Inspect `mesa-build/meson-logs/meson-log.txt` for the preceding `GCC atomic builtins required -latomic` probe. The 64-bit atomic expression **compiled**; its executable link failed on missing `crt0.o`, `libclang_rt.builtins.a` for the target, and `-lc`. Looking for libatomic is Mesa's fallback after that failure. The SDK supplies headers and libc++ archives, while ordinary SexOS programs get their startup, standard library and C ABI through a Cargo-linked application. The pilot preserves this failure and exits nonzero. A target link treating an absent entry or unresolved symbols as success would invalidate further configure results.

Package a C/C++ link driver or SDK profile that wraps ordinary `main` using the actual SexOS program entry, `sex-libc` and compiler builtins. Verify that a trivial C program links with a real entry, then replay the atomic probe. The linked `rust-build/x86_64-sex-std/release/bitview-smoke` provides a working Rust runtime comparison.

Beyond configure, `src/nouveau/vulkan/meson.build` explicitly includes the Nouveau DRM NVKMD files and links `idep_nouveau_ws` and `dep_libdrm`. `nvk_physical_device.c` calls `nvkmd_try_create_pdev_for_drm`. A native port needs a SexOS discovery/device-ops path using PD53, plus native linkage of the ICD entry points. The profile disables desktop WSI and selects only the nouveau Vulkan driver. No upstream source patch or capability change is required to reproduce the present diagnostic. The existing adapter and GPU service remain separate from this build pilot.
