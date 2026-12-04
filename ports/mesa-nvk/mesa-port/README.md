# Mesa 25.0.3 native NVK build pilot

The pilot links ordinary C and Rust programs for the SexOS x86-64 runtime, then links Mesa’s NVK instance and Vulkan enumeration path into a direct-linked SexOS discovery probe. The C program uses constructors, allocation, and compiler-generated 128-bit division. The Rust program uses the upstream NAK bit-extraction library. Both produced static PIEs with a nonzero entry and no ELF interpreter. Verification covered compilation and linkage on the build host.

## Replay offline

Run from the repository root. Supply the original tarball, an SDK output from `scripts/selfbuild/build_llvm_sexos.sh` containing `include-c` and `libcxx/include/c++/v1`, and a new output directory. The script verifies SHA-256 `5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b`, uses Cargo offline with the pinned toolchain and patched SexOS standard library, and disables Meson wrap downloads. Supply the five release wrap archives (paste, proc-macro2, quote, syn and unicode-ident) through `MESA_WRAP_CACHE`; Mesa verifies their hashes. The existing `scripts/ga104_nak_sm86/build.sh` shows the upstream URLs and filenames. Cache the repository's SexOS Rust dependencies and the pinned nightly's rust-src beforehand. All generated sources, objects, the resolved Cargo lock, runtime and logs go under the output directory. [Mesa release archive](https://archive.mesa3d.org/mesa-25.0.3.tar.xz) · [Mesa Meson build guide](https://docs.mesa3d.org/meson.html) · [Meson cross-file reference](https://mesonbuild.com/Cross-compilation.html)

```sh
MESA_WRAP_CACHE=/cache/mesa-wraps ports/mesa-nvk/mesa-port/pilot.sh /cache/mesa-25.0.3.tar.xz /cache/sexos-llvm-out /tmp/nvk-pilot
```

Observed host setup was Apple arm64, Homebrew Clang/LLVM/LLD 23.1.5, Meson 1.12.1, Ninja 1.13.2, pkgconf 3.0.10, Python 3.13.14, Mako 1.3.10, packaging 25.0, MarkupSafe 3.0.3, PyYAML 6.0.3 bindgen-cli 0.72.1 and cbindgen 0.28.0. Rust was nightly-2026-07-22 (1.99.0-nightly, 0e29c21d9). The existing LLVM SDK recipe pins LLVM source revision `52ed14fcd56afc30f9cccd8ca8ce237c2eef7e04` and defaults to musl 1.2.5 C headers. C/C++ use the x86-64 freestanding ELF triple; Rust uses the repository's `x86_64-sex-std.json` and `sex-std`. Use the following host-tool preparation before disconnecting if these tools are missing.

```sh
python3.13 -m venv /tmp/nvk-python
/tmp/nvk-python/bin/pip install Mako==1.3.10 packaging==25.0 MarkupSafe==3.0.3 PyYAML==6.0.3
cargo +stable install --locked --version 0.72.1 --root /tmp/nvk-tools bindgen-cli
cargo +stable install --locked --version 0.28.0 --root /tmp/nvk-tools cbindgen
export PATH="/tmp/nvk-python/bin:/tmp/nvk-tools/bin:/opt/homebrew/opt/llvm/bin:$PATH"
```

## Native C executable link

The compiler profile in `cc.py` adds the native runtime only for executable links. The generated static library contains the existing `sex-std` startup, `sex-libc`, the configured standard library and compiler builtins. At process entry `_start` initializes TLS and obtains argv/environment, then calls std's `runtime_entry`. LLD wraps the subsequent call to `main` with `crt.rs`, which runs the ordinary C program through `sex_libc::posix::run` to initialize libc, run constructors, and handle exit. Rust executables retain their own entry path. No standalone Linux libc or alternate kernel syscall ABI is linked.

The previously failing Mesa 25.0.3 atomic expression and 64-bit atomic check both pass at link time, as does `clock_gettime`. In the linked `crt-smoke`, `llvm-nm` resolved `_start`, `runtime_entry`, `__wrap_main`, `main`, `calloc` and `__udivti3`. Its undefined-symbol table was empty. An intentionally missing external symbol failed the link. Neither smoke program has been executed on x17.

Mesa next looked for `dlopen` and required `-ldl`. The release's `src/util/u_dl.c` already supports platforms without dynamic loading. The one target-specific Meson change skips the libdl probe for the direct-linked SexOS program. It leaves dynamic loading unavailable and preserves all other platforms' checks.

## Target runtime adaptations

Meson generates the Vulkan runtime and compiler build graph. Ninja produced Mesa compiler C objects, generated NIR headers, and Rust bindings. For libclang, the pilot supplies the x86-64 freestanding triple and target headers through `BINDGEN_EXTRA_CLANG_ARGS`. Meson's automatically forwarded Rust target is a JSON filename, which libclang cannot parse as a triple. The SDK's C headers use POSIX.1-2008 feature visibility for declarations such as `nanosleep` and `clock_gettime`.

The port supplies the variadic `asprintf` entry through SexOS `vasprintf` and enables BSD prototype visibility in the SDK headers. The host test checks formatting, empty output and a formatter failure. The target executable links both symbols and the target `anon_file.c` object compiles. Shared-file semantics for Mesa consumers remain a separate runtime dependency.

The time patch selects SexOS only inside Mesa’s `os_time.c`. Its monotonic reads use `clock_gettime(CLOCK_MONOTONIC)`, relative sleeps use `nanosleep`, and polling loops use `sched_yield`. The pilot links the actual Mesa object with a C smoke program against the target CRT. The resulting static PIE has no undefined symbols. Runtime timing on x17 remains untested.

Mesa’s `os_misc.c` uses the target’s `sysconf`. SexOS implements `_SC_PAGE_SIZE` as 4096. It returns -1 and sets `EINVAL` for `_SC_PHYS_PAGES`, so Mesa returns false for total physical memory and leaves the output untouched. The generic available-memory path also returns false. The PDX overview reports free program pages and kernel statistics report free frames. Neither represents installed physical memory or the memory budget of a consuming GPU context. In NVK 25.0.3, `nvk_get_sysmem_heap_size` and `nvk_get_sysmem_heap_available` consequently report zero. The target link smoke encodes all three query results for subsequent on-device verification.

The SexOS C runtime supplies neither GNU invocation-name global. Its startup also initializes `argv[0]` to the literal `program`. The pilot skips Mesa’s header-only GNU name probe for SexOS so `util_get_process_name` honors an explicit `MESA_PROCESS_NAME` or returns Mesa’s empty default. Automatic per-application matching is unavailable. The C++ profile places libc++ wrappers before musl’s C headers and enables the GNU declarations required by this SDK’s libc++ locale headers. The C profile retains its existing BSD/POSIX visibility.

Fresh offline Ninja produced x86-64 objects for both `u_process.c` and `u_qsort.cpp`. The no-loader patch also includes standard `<stddef.h>` in `u_dl.c`. The resulting target object has no undefined symbols. A host build of the same fallback returned null from library open and symbol lookup, accepted a null close and returned the upstream error string.

NAK’s production bindgen input is `nak_private.h`, the compiler header included by upstream `nak_bindings.h`. Only the Rust hardware runner uses the latter’s additional DRM and Nouveau winsys declarations. With `-Dbuild-tests=true`, the recipe retains the original input and dependencies. With tests disabled, the generated bindings contain `nak_compiler` and `nak_compile_shader` and omit the runner’s `drmIoctl`, `DRM_RS_IOCTL_NOUVEAU_EXEC` and winsys declarations.

## Native NAK compiler archive

The pilot builds `src/nouveau/compiler/libnak_rs.a` before the discovery probe and records the compiler build in `nak.log`. Meson’s native file pins the absolute Rust compiler path used by the cross file. Proc macros execute on the build machine and must carry metadata from the same rustc revision as their consuming crates. With an unpinned native executable, Meson detected the repository nightly during configuration, but Ninja’s external working directory selected the system’s Rust 1.96.0 through rustup. The resulting error reported an unrecognized `.dylib` filename. Rebuilding with native and target rustc at `0e29c21d9` preserves the standard macOS proc-macro filenames and produces the SexOS target archive.

The archive contains x86-64 ELF compiler objects exporting `nak_compiler_create` and `nak_compile_shader`. The archive and generated bindings live under the pilot output directory. The shader compiler has not been executed on SexOS.

## Headless WSI and the Nouveau winsys

Mesa’s FourCC header uses two unsigned types, 32-bit and 64-bit, to define format codes and modifiers. On SexOS the header obtains those types from `<stdint.h>`. The original Mesa macros produce `DRM_FORMAT_XRGB8888 == 0x34325258`, `DRM_FORMAT_MOD_LINEAR == 0` and `DRM_FORMAT_MOD_INVALID == 0x00ffffffffffffff`. Headless WSI now compiles as an x86-64 object. Its swapchain creation still requests `WSI_IMAGE_TYPE_DRM`, whose implementation in `wsi_common.c` requires `HAVE_LIBDRM`. Headless presentation remains unavailable. The discovery-only SexOS target omits this WSI interface.

In the full GPU-enabled upstream build, Ninja enters `src/nouveau/winsys`, where `nouveau_bo.c:3` and `nouveau_context.c:5` include `nouveau_drm.h`. That header includes `drm.h` at line 30. Compilation stops at `drm.h:47` on the missing `sys/ioccom.h`. `nouveau_bo.c` uses GEM allocation and VM binding. `nouveau_context.c` uses NVIF, channel allocation and push-buffer submission. Mesa’s `src/nouveau/vulkan/meson.build` selects both this winsys and its NVKMD backend. A native ICD needs the SexOS NVKMD backend selected there, with owner-scoped memory, VA, context and submit operations.

## Native instance and zero-device enumeration

The SexOS target `src/nouveau/vulkan/nvk_sexos_probe` links upstream `nvk_CreateInstance`, `vk_common_EnumeratePhysicalDevices` and the PD53 dispatcher into a static PIE. It omits the Nouveau winsys, device entrypoints, DRI config files and WSI registration. Diagnostic logging uses stderr. The linker emits a GNU SHA-1 build ID, and the instance verifies the type, name and minimum 20-byte descriptor length before copying the digest from the image’s mapped note.

A dedicated launcher supplies two decimal arguments, the trusted owner task ID and the granted GPU endpoint slot. In an existing program the owner thread binds its persistent dispatcher and ordinary message pump using `nvk_sexos_set_inbox` before enumeration. The pump must retain or handle unrelated traffic, avoid re-entering the same Vulkan instance, and clear the binding before releasing its storage. Only the dedicated probe treats an unexpected non-GPU message as a terminal error. Empty polls yield the task. A bounded poll or interrupted query leaves the pending route in the dispatcher for a subsequent retry by its owner.

Mesa calls the native enumeration callback under its instance enumeration lock. A completed, epoch-bracketed query with a valid NVIDIA identity and all five capability values zero returns `VK_SUCCESS` with an empty device list. This is the current service response. An incomplete positive announcement returns an initialization error so Mesa can retry. Mesa caches successful enumeration per instance. Missing transport, service loss, mixed epochs or query failure returns `VK_ERROR_INITIALIZATION_FAILED`. Eligibility requires an NVIDIA identity, matching nonzero epoch, copy/graphics/compute engines, timeline synchronization, nonzero VRAM and GART sizes, and at least 4 GiB of VA. An eligible snapshot returns that same initialization error until native NVKMD physical-device creation is available. No physical device is allocated in this profile.

Host dispatcher tests cover zero capabilities, an eligible snapshot, owner rejection, an interrupted query and epoch invalidation. The probe exits zero only when instance creation and enumeration succeed and the count is zero. The next runtime check is running it in a domain with a real owner and endpoint grant. The native constructor currently stops at device admission.

## Native NVKMD physical-device admission

`nvkmd_sexos_try_create_pdev` clears its output before reading the task-owned dispatcher. After authenticating the service sender and matching both epoch reads, the candidate holds the actual `nv_device_info` chipset, PCI device ID, bus/device/function and VRAM bytes. It retains epoch, engine mask, GART/VA sizes and sync bits separately. Its zero-initialized class and topology members carry no hardware claim. A zero-capability response returns `VK_ERROR_INCOMPATIBLE_DRIVER` internally, which the native enumerator maps to the successful empty list. Missing identity, malformed replies, partial nonzero capabilities and eligible v1 responses return `VK_ERROR_INITIALIZATION_FAILED` without installing physical-device or queue operations.

The userspace v2 codec defines an epoch-bound query for these fields. Native enumeration continues to use v1 while service facts and NVKMD operations are incomplete. [Device-info v2 contract](../DEVICE_INFO_V2.md)

| Mesa consumer | Missing authoritative input |
| --- | --- |
| `nv_device_info` identity | PCI segment and revision, GPU type; v1 already provides vendor, device ID, chipset and bus/device/function. |
| Engine class selection | Hardware copy, graphics and compute class IDs, and 2D/M2MF class IDs when those engines are supported. The v1 engine bitmask supplies no class numbers. |
| Compiler topology | Shader model, GPC count, total TPC count, SMs per TPC and maximum warps per SM. |
| Memory and VA | CPU-visible BAR size, supported bind alignment for the common channel VA space and usable heap/VA limits. Current v1 fields can carry VRAM/GART/VA bytes but the service reports zero. |
| Sync and execution | A timeline capability plus working native `vk_sync_type` methods, resource lifetime/epoch rules and NVKMD device/context/submit operations. Those implementations are a separate prerequisite from wire data. |

The host constructor test uses Mesa’s actual structures and checks the private candidate mapping, explicit missing fields and null output on every current return path. The dispatcher suite separately exercises sender validation, epoch changes and pending replies. The next blocker is the authenticated extended device-info and the corresponding NVKMD operations. Compiling the skeleton leaves the service capability gate closed.

Replay the focused checks in the output directory:

```sh
llvm-nm crt-smoke | rg ' (_start|runtime_entry|__wrap_main|main|calloc|asprintf|vasprintf|__udivti3)$'
llvm-nm -u crt-smoke time-smoke memory-info-smoke
rg '64bit atomics|atomic builtins required|clock_gettime|Build targets in project' configure.log
llvm-nm --defined-only mesa-build/src/nouveau/compiler/libnak_rs.a | rg ' T nak_(compiler_create|compile_shader)$'
llvm-readelf -n mesa-build/src/nouveau/vulkan/nvk_sexos_probe
llvm-nm mesa-build/src/nouveau/vulkan/nvk_sexos_probe | rg ' [tT] (nvk_CreateInstance|vk_common_EnumeratePhysicalDevices|nvk_sexos_enumerate)$'
```

The linked probe has not run on x17. Device creation and headless presentation remain unverified.
