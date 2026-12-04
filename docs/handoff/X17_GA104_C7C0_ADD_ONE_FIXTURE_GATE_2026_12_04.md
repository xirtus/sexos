# GA104 C7C0 add-one: unpublished source fixture gate

The repeated x17 v310 result proves a fresh C7C0 channel can consume one
shader-free push and release `0xc7c00001`, with `GP_GET=GP_PUT=1`. It does
not supply an SM 8.6 program or dispatch metadata. This change therefore does
not publish a shader packet and does not create an x17 image.

`ComputePages::stage_unpublished` is the new fail-closed boundary. It accepts
at most 4 KiB of 16-byte-aligned program data and stages it only beside a QMD
and push produced by the checked `sex-satin` encoders for the exact owned
program, root, QMD and push VAs. It cannot write the GPFIFO page, USERD or a
doorbell. Host tests prove the exact program/QMD/push placement, encoded
GPFIFO address and word length, zero push tail and ring page, input/output
witness, and retained DMA identity. Oversize, unaligned, wrong-VA and repeated
staging fail before publication.

The fixture follows Mesa 25.0.3 `src/nouveau/compiler/nak/qmd.rs`,
`src/nouveau/vulkan/nvk_cmd_dispatch.c`, `nvk_queue.c`, and `nvk_device.c`,
plus NVIDIA 535.113.01 `clc7c0.h` and the checked-in QMD header. The pinned
Mesa archive hash remains
`5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b`.
The existing compiled Mesa-versus-Satin QMD receipt remains
`d1f8423e014a63e2a5732a79b192aee3dc6affcf565a1522d6c0285b2cab100e`.

## Evidence still required before publication

1. Run the checked-in 720-byte SPIR-V add-one workload through pinned Mesa
   25.0.3 NIR/NAK for GA104 and preserve the exact program bytes, entry VA,
   register count, barriers, shared/local/call-stack sizes and compiler build
   identity. The repository currently has SPIR-V, but no resulting GA104
   machine program or metadata receipt.
2. Preserve the exact 256-byte QMD and root table produced for that program,
   and byte-compare their decoded fields and VAs with the SexOS fixture.
3. **Host ownership closed by the follow-up slice:** `ScratchPages` owns a
   distinct retained allocation of exactly `TPC count × 32 KiB`, checks every
   bus/VA multiplication and end address, and applies a 16 MiB diagnostic
   budget. Shader staging requires the draft's complete scratch range to equal
   that owner's range. Hardware mapping and TPC-count discovery remain part of
   the eventual diagnostic admission; the command-page scratch placeholder is
   no longer accepted for shader staging.
4. Provide the source-derived C7C0 push and its producer-to-EXEC-to-GPFIFO
   join, or an equivalent direct source fixture whose complete referenced
   mappings are owned by SexOS. No proprietary packet field may be inferred.
5. On a separately authorized diagnostic image, require a fresh channel,
   zero initial GET/PUT/fence, bounded completion, `GET=PUT=1`, exact output
   `0xa5a55a5a`, an untouched zero fence, unchanged adjacent guard, no RM/VT-d
   fault delta, and retained mappings on every timeout or mismatch. The
   [x17 acceptance runbook](X17_GA104_ADD_ONE_V320_OVERLAY_2026_12_04.md#x17-acceptance)
   gives the exact evidence to capture on two fresh boots.

Until all five items are satisfied, the correct hardware status is
**blocked before publication**, not a failed shader execution.

## Pinned NAK build result on the development host

The public Mesa 25.0.3 compiler source is present and its release archive is
pinned, but this macOS ARM64 host cannot currently produce the requested
artifact reproducibly. A clean Meson setup with only the Nouveau Vulkan
driver reaches the Rust compiler and then fails because the required
`bindgen` executable is absent. `libdrm_nouveau` is also absent from
`pkg-config`; NAK's Meson target declares both generated bindgen output and
`dep_libdrm` through `src/nouveau/compiler/meson.build`. There is no existing
Mesa build directory, `libnak`, NVK ICD, `bindgen`, `glslc`, or `spirv2nir`
binary on this host. Installing one missing command would therefore not make
the Darwin build equivalent to the pinned Linux producer.

The exact setup stopped at:

```text
Program bindgen found: NO
meson.build:815:20: ERROR: Program 'bindgen' not found or not executable
```

Consequently no machine bytes, header, register count, or scratch metadata
are committed by this slice. The reproducible go gate remains the existing
pinned Linux Mesa build/producer path: compile the checked 720-byte SPIR-V
through Mesa 25.0.3 NIR/NAK for `sm=86`, export `code_ptr/code_size`, header,
`num_gprs`, control barriers, SLM, CRS and shared-memory metadata, and hash the
compiler, input and every output. Until that receipt exists, the staged test
program is deliberately synthetic and publication remains unreachable.
