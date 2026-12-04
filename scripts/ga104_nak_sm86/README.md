# GA104 Mesa 25.0.3 compute shader fixture

The exact 720-byte `compute_add_one.spv` from the NVK producer workload was
compiled offline on a Linux ARM64 container. The adapter supplies the
workload's Vulkan 1.1 instance version, GA104 SM86/C797/C7C0 classes, empty
enabled device feature set, and the workload's descriptor layout to the
upstream Mesa Vulkan runtime and NVK shader compiler. It runs
`vk_pipeline_shader_stage_to_nir`, `nvk_preprocess_nir`, `nvk_lower_nir`,
and `nvk_compile_nir`. It checks that a second NAK compile with assembly
capture produces the same code bytes as the ordinary compile.

- `fixture/compute_add_one.sm86.bin` holds the complete 192-byte little-endian
  instruction stream.
- `fixture/compute_add_one.nak-header.bin` holds the 128-byte zeroed
  `nak_shader_info.hdr` field. Mesa's `nvk_shader_upload` uploads zero header
  bytes for compute and aligns the first instruction to 128 bytes. The
  final entry VA is the address assigned to that upload.
- `fixture/metadata.json` records the shader info and NVK layout. CBUF 0
  (`NVK_CBUF_TYPE_ROOT_DESC`, type 1) maps the 2048-byte root table. CBUF 1
  (`NVK_CBUF_TYPE_DESC_SET`, type 3) maps the 16-byte set 0 descriptor
  table before QMD CBUF-size alignment. The shader reads the low and high
  address words of set 0 binding 0 directly from CBUF 1. The storage
  buffer read is at offset 0 and the write is at offset 4.
- `fixture/compiler.txt` identifies the toolchain and fingerprints the
  instrumented NVK library and export executable. The base image digest
  is in `build.sh`. The archive and SPIR-V hashes are in `build-linux.sh`.

## Synthetic QMD and descriptor bytes

The same run generates a 256-byte Mesa `nak_fill_qmd` oracle for the compiled
shader and the following synthetic test VAs. It uses the two cbufs and size
alignment from `nvk_cmd_upload_qmd`, the initial root fields for dispatching
one workgroup, and the Mesa `ssbo_desc` helper via `nvk_GetDescriptorEXT` for
the ordinary storage descriptor.

| GPU VA | Contents |
| --- | --- |
| `0x600000` | SM86 instruction stream |
| `0x601000` | 2048-byte `compute_add_one.nvk-root.bin`, bound as CBUF 0 |
| `0x601800` | 64-byte `compute_add_one.nvk-set0.bin`, bound as CBUF 1 |
| `0x604000` | 4096-byte writable storage range referenced by set 0 |

`compute_add_one.nak-qmd.bin` holds the direct-dispatch QMD at those addresses.
The fixture is generated entirely in host memory.

## Rebuild and verify

With Docker pointed at a Linux ARM64-capable engine (Colima on this Mac),
run the following from this directory. The output directory must be new.
The base image and upstream Mesa and Rust crate source hashes are pinned.
Debian trixie package versions can move with the configured repository.
The verification compares the rebuilt shader, metadata, QMD and descriptor
blobs with the committed hashes.

```sh
./verify.sh
./build.sh /tmp/ga104-sm86-output
./verify.sh /tmp/ga104-sm86-output
```
