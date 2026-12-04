# NVK 25.0.3 bounded producer capture

v7r3 captured NVK's decoded copy text and a copy-specific GPFIFO length
change on GA104. A separate producer hook supplies the raw bytes at the
same EXEC call as each descriptor. It uses NVK's native Nouveau backend.
It needs neither the v7r2 `LD_PRELOAD` interposer nor a loader change.

## Apply and test

Use a disposable Mesa 25.0.3 source tree. The patcher checks SHA-256
preimages and unique anchors for every touched file before writing. The
release archive tested here has SHA-256
`5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b`.
Run the checks from this directory.

```sh
python3 prepare_mesa.py --check /path/to/mesa-25.0.3
MESA_25_0_3_SOURCE=/path/to/mesa-25.0.3 python3 -m unittest -v test_producer
python3 prepare_mesa.py /path/to/copied/mesa-25.0.3
```

Apply after unpacking and before the pinned NVK package's Meson build.
Preserve archive, patcher, built ICD and module digests alongside the
per-phase capture. The host fixture compiles the actual capture backend
with C11, pthreads, and warnings-as-errors. It exercises packet payload
and hashes, GEM joins, kernel joins, missing or indirect data, malformed
streams, oversize rejection, and the default-off path.

The complete headless ICD built on Debian 13 ARM64 with GCC 14.2.0,
Rust 1.85.1, Meson 1.7.0, bindgen 0.71.1, and libdrm 2.4.124.
Ninja compiled and linked all 858 steps with the patched sources. The
result was an AArch64 ELF shared library. It loaded with `RTLD_NOW`
and negotiated ICD interface version 5. GA104 enumeration and the
x86-64 capture-image build remain physical or target-specific gates.

```sh
meson setup build --buildtype=debug \
  -Dvulkan-drivers=nouveau -Dgallium-drivers=[] -Dplatforms=[] \
  -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dllvm=disabled \
  -Dlibunwind=disabled -Dvalgrind=disabled
ninja -C build src/nouveau/vulkan/libvulkan_nouveau.so
```

## Producer records

Opt in with `NVK_ORACLE_CAPTURE=/absolute/path/producer.bin` for the
single fresh workload process. The file must be new and is created with
mode 0600. Without that variable the recorder writes no files. The
recording has a 64 MiB and 65,536-record limit including its footer.
Write errors or budget exhaustion exit 125 without a complete receipt.
All header integers and raw GPU words are little-endian. The export checks
record numbering, lengths, complete request/response pairs, and the footer,
then hashes every blob and the complete stream.

- **EXEC** records the actual channel, descriptor count, ordered VA, byte
  length and flags, and the ioctl result. Direct command-buffer chunks,
  queue-init chunks, and upload queue pushes carry their original
  CPU-mapped bytes. The descriptor and bytes are written before
  `drmCommandWriteRead(..., DRM_NOUVEAU_EXEC, ...)`. A GPU-generated push
  without a CPU mapping is recorded as a missing payload and fails export.
- **Resources** retain QMD and root-descriptor bytes, shader instruction
  bytes and entry VA, graphics headers, shader data, and register, barrier,
  shared and scratch sizes where supplied by NVK. The tested compute path
  should use direct dispatch so the recorded QMD is not rewritten by an MME.
  MME uploads retain each raw macro with its ID and instruction RAM offset.
  Target records identify the selected linear or tiled shadow, color
  format, extent, pitch, layers, and compression flag.
- **VM_BIND** records synchronous and batched map/unmap requests, ioctl
  results, and accepted VA-to-GEM handle, offset, and kind. The manifest
  includes the bind-operation sequence used to resolve each resource.
  An accepted asynchronous bind is not proof of completion or a GPU PTE
  readback. Physical bus addresses and GEM lifetime beyond the observed
  bind/unbind stream need independent evidence.

References: [Mesa 25.0.3 release archive](https://archive.mesa3d.org/mesa-25.0.3.tar.xz),
[NVK Nouveau EXEC backend](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvkmd/nouveau/nvkmd_nouveau_ctx.c),
[NVK direct QMD upload](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_cmd_dispatch.c),
[NVK shader upload](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.3/src/nouveau/vulkan/nvk_shader.c).

## Same-phase join and hardware gate

Start a clean process with one render fd for each independently armed
phase. Arm the [Nouveau EXEC and GPFIFO recorders](../README.md) before
starting it so setup and workload both fit in the same capture window.
Wait for its fence, full readback and exit before freezing the kernel
recorders. Save the process exit status, workload input/output, and all raw
binary evidence under one phase identity.

On the Void/Artix capture boot, the root-only `run_phase.sh` can arm, run,
freeze, save and validate one already-built workload. It requires an absolute
new output directory, both mounted debugfs recorder files, and the patched
NVK ICD selected by the workload. The workload itself must wait for its GPU
fence and save its full readback before exit. The runner preserves raw files
when validation fails, never reboots, and never replaces an existing output.

```sh
NVK_ORACLE_ICD_PATH=/absolute/path/to/libvulkan_nouveau.so \
  ./run_phase.sh /absolute/new/phase-dir /absolute/path/to/workload arg1
```

`workloads/compute_add_one.c` is a concrete 1×1×1 direct-dispatch workload
with a `--no-dispatch` control. Run the control and dispatch in separate
fresh phase directories using the same pinned module, ICD, executable and
SPIR-V, and preserve both receipts.
It requires the physical Vulkan device `10de:24dd`, fills a 4 KiB host page
with an input and canaries, copies it to a `DEVICE_LOCAL` storage buffer,
optionally dispatches `workloads/compute_add_one.spv`, copies the entire
page back, waits for a fence, and checks every byte. The dispatch expects
`0xa5a55a5a`; the control expects the original output sentinel. It writes
`initial.bin` and `readback.bin` inside the phase
directory. The runner hashes both if either exists and rejects a missing
mate. The committed SPIR-V is 720 bytes, SHA-256
`a97621c8ce2a2e49bf431b96d21c4a3b1ae2b699e5823cb36af43d5b3cea98a2`;
the GLSL source SHA-256 is
`f78d5e6a9d34d758023a97239a41fa5ac785b11272d34380486e8724279f5f63`.
It was generated by `glslc` shaderc v2026.4 targeting Vulkan 1.1.
The probe saves `shader_used.spv` from the bytes passed to Vulkan. The runner
requires those bytes to match its pinned shader copy and hashes them.
Build the C probe with the Void/Artix Vulkan headers and loader, then record
the x86-64 executable and ICD hashes before the physical run:

```sh
cc -std=c11 -O2 -Wall -Wextra -Werror workloads/compute_add_one.c \
  $(pkg-config --cflags --libs vulkan) -o compute_add_one
sha256sum compute_add_one workloads/compute_add_one.spv
VK_DRIVER_FILES=/absolute/path/to/nouveau_icd.json \
  NVK_ORACLE_MODULE_PATH=/absolute/path/to/nouveau.ko \
  NVK_ORACLE_GSP_PATH=/absolute/path/to/gsp-535.113.01.bin \
  NVK_ORACLE_WORKLOAD=compute \
  NVK_ORACLE_MANIFEST_PATH=/absolute/path/to/nouveau_icd.json \
  NVK_ORACLE_ICD_PATH=/absolute/path/to/libvulkan_nouveau.so \
  NVK_ORACLE_SHADER_PATH=/absolute/path/to/compute_add_one.spv \
  ./run_phase.sh /absolute/new/compute-phase ./compute_add_one \
    /absolute/path/to/compute_add_one.spv
# Repeat in a distinct directory with the final --no-dispatch argument.
```

For the compute pair, the runner requires an explicit executable path and a
single `VK_DRIVER_FILES` manifest. Set its `ICD.library_path` to the absolute
path of the same library as `NVK_ORACLE_ICD_PATH`. Capture the loaded module
and firmware identity separately with the boot receipt.

`VK_DRIVER_FILES` selects a Vulkan driver manifest as documented by the
[Khronos loader](https://github.com/KhronosGroup/Vulkan-Loader/blob/main/docs/LoaderDriverInterface.md#overriding-the-default-driver-discovery).

The Mac host built the C probe and compiled the SPIR-V but has no GA104 and
did not execute the workload. A full-page match on Linux plus a complete
three-stream join would establish an R535 command reference; it would not
prove SexOS dispatch, GPU interrupt routing, or reset safety.

`workloads/offscreen_triangle.c` supplies the paired 4×4 graphics phases.
Both create the same `R8G8B8A8_UNORM` **optimal-tiled** device-local image,
graphics pipeline and render pass, explicitly clear it to blue, copy 64
pixel bytes to a host-visible 4 KiB readback page, fence, and check the full
page including guard bytes. `--no-draw` leaves all 16 pixels blue
(`00 00 ff ff`); the draw phase emits one fullscreen triangle from
`gl_VertexIndex` and expects every pixel red (`ff 00 00 ff`). The probe
saves `pixels.bin` (exactly 64 bytes), `initial.bin`, `readback.bin`
and `readback-witness.bin`. The Vulkan 1.1 workload enables
`VK_KHR_buffer_device_address` and queries the exact readback buffer's VA.
The witness contains the 8-byte magic `NVKRDB1\0`, the little-endian
64-bit buffer VA, memory offset and byte count, followed by the one
4,096-byte CPU snapshot used to write the other readback files. The
runner hashes all four files and rejects missing graphics evidence.
For graphics phases, the instrumented Mesa also records the exact 4×4
image's BO handle, VA and memory offset at image bind. It attempts a
read-only CPU map of that same BO both before rendering and when the
allocation is freed after the workload's fence/readback. The runner
requires both 4 KiB snapshots. The paired verifier matches their BO to
the target's VM_BIND, checks the tiled color rows, and requires bytes
after the 512-byte GOB to match the pre-render page. A denied map is
recorded as unavailable and the graphics phase fails closed. This
does not change the Vulkan memory type, Nouveau BO flags or GPU
commands, but the CPU map may affect BAR mapping state and timing.
Keep a separate unmapped command capture as a control. Retain raw
pre-render device-local pages locally with checksums rather than publishing them.
The paired verifier requires the witness VA and offset to match the copy
destination's unchanged producer-time GEM binding. The probe
also saves `vertex_used.spv` and `fragment_used.spv` from the bytes passed
to Vulkan; the runner requires both to match its pinned copies. The
source-pinned shader identities are:

| Asset | SHA-256 |
| --- | --- |
| `offscreen_triangle.vert` | `7d620c60afae17485fc8bd5f2de100a6d68945812696bb10bffbfa78fc97f236` |
| `offscreen_triangle.vert.spv` | `aff2506c1969cdc1b55fee3cf8586a4f0d0f3a6d5477212858686740264f71bd` |
| `offscreen_triangle.frag` | `5021e0ed21733aab1a2cc25d5eb1b51d23db7d2517a6e3337cd5492f51fd1b46` |
| `offscreen_triangle.frag.spv` | `0ababc0cdd2b06f569f4849219dde8e52f27cbba46373e89f6dc04ac2abad9b6` |

Compile the probe on x86-64 Void/Artix with the Vulkan headers and loader.
Use the same executable, ICD, shaders and module for two distinct phase
directories, adding `--no-draw` only for the control:

```sh
cc -std=c11 -O2 -Wall -Wextra -Werror workloads/offscreen_triangle.c \
  $(pkg-config --cflags --libs vulkan) -o offscreen_triangle
VK_DRIVER_FILES=/absolute/path/to/nouveau_icd.json \
  NVK_ORACLE_WORKLOAD=graphics \
  NVK_ORACLE_MANIFEST_PATH=/absolute/path/to/nouveau_icd.json \
  NVK_ORACLE_ICD_PATH=/absolute/path/to/libvulkan_nouveau.so \
  NVK_ORACLE_VERTEX_SHADER=/absolute/path/to/offscreen_triangle.vert.spv \
  NVK_ORACLE_FRAGMENT_SHADER=/absolute/path/to/offscreen_triangle.frag.spv \
  ./run_phase.sh /absolute/new/draw-phase ./offscreen_triangle \
    /absolute/path/to/offscreen_triangle.vert.spv \
    /absolute/path/to/offscreen_triangle.frag.spv
# Repeat in a distinct directory with the final --no-draw argument.
```

The Mac host compiled the C probe and both shaders but did not run them on
GA104. The new target-map hook passed source-pin and host fixture checks,
but has not been built in the x17 Linux environment or proven to map
non-host-visible local memory. The allocation requests VRAM or GART;
the owner record does not prove which domain Nouveau selected. The
optimal-tiled Linux target is a command-stream oracle; compare
its layout metadata before applying its color-target methods to SexOS's
separate linear clear reference. The converted 64-byte pixel readback
does not prove the raw target page.

```sh
python3 ../extract_exec.py exec.bin --ring ring.bin > kernel-exec.json
python3 decode.py producer.bin producer-export --kernel-exec-json kernel-exec.json --require-target-raw
(cd producer-export && sha256sum -c SHA256SUMS)
```

The join requires matching per-channel nonempty EXEC order and identical
descriptor indices, GPU VAs, byte lengths and flags. It rejects dropped
kernel EXEC records, foreign nonempty submissions, mismatched order and
counts, and unsuccessful EXEC or job execution. Require one GPFIFO match
per copied descriptor, with no duplicate descriptor or ring record.
Unmatched kernel-generated fence entries may remain in the ring snapshot.
Empty EXEC synchronization requests are retained as evidence but do not participate in the descriptor
join. Producer sequence numbers and kernel ioctl sequences are independent.
The kernel extractor independently resolves eligible GPFIFO insertions
within each job's run bracket. Host timestamps and channel creation order
alone cannot establish those matches. Allow no other GPU clients in the
window. If setup exhausts either recorder, the attempt is incomplete.

Use a no-dispatch control and one direct 1×1×1 compute dispatch with a
known nonzero input and exact output/fence. For C797, keep an explicit
4×4 clear control and a separate equivalent clear plus one deterministic
triangle. Verify the observed target really uses the intended mapping
and layout. Export SPIR-V, input buffers and readback bytes from the
workload, and decode the raw push and captured MME before attributing
the result to C7C0 or C797. The recorder does not collect application
SPIR-V, arbitrary CBUF contents, physical PTEs, RM object allocation,
or hardware fault/IRQ/engine evidence. Preserve those independently
alongside the fixture receipt.

## Reproduce the source-derived graphics MME fixture

With a host C compiler, Python with Mako, and the unmodified Mesa 25.0.3
release tree, run:

```sh
python3 generate_graphics_mme.py /path/to/mesa-25.0.3 --check
```

The generator compiles the pinned NVK CLEAR and DRAW macro builders and
upstream TU104 MME simulator into a temporary host executable. Without
`--check` it prints the instruction words, call arguments and effective
method writes for the fixed 4×4 case. The paired graphics verifier uses
the tracked instruction words to compare the macro uploads with the
pinned compiler output. See the [offscreen graphics proof handoff](../../../X17_GA104_FIRST_OFFSCREEN_DRAW_ORACLE_2026_12_03.md)
for the native evidence still required.
