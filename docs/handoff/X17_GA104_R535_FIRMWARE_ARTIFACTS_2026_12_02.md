# GA104 R535.113.01 firmware artifact evidence

## Pack and member identity

**E1 · Observed locally.** The handoff `/private/tmp/sexos-handoff-20261130/nvidia-pinned-fw/NVGSP.PAK` and worktree `target/nvidia-gsp.pack` are byte-identical at 38,203,392 bytes, SHA-256 `1caecc209d85f8b539a424d15391408a75e227f84c62bc542c4a2d0319d66ea2`. The header reads `SEXNVFW1`, entry count 5, reserved field 0. The five 88-byte directory entries carry names, zero flags, offsets, lengths, and SHA-256 digests. A read-only parse using Python `struct` and `hashlib` matched the bytes to the recorded digests and to the loose files in both directories. All four firmware digests agree with the fetch script's linux-firmware pin `69e51bb26f3fa3e118dd770f1962a93bed690dc1`. [Pack writer](../../scripts/make_nvidia_firmware_pack.py) · [Firmware pin](../../scripts/fetch_nvidia_gsp_firmware.sh) · [Pack reader](../../crates/sex-gpu-nv/src/pack.rs)

| Member | Offset (hex) | Bytes (hex) | SHA-256 |
| --- | ---: | ---: | --- |
| `booter_load-535.113.01.bin` | `1000` | `e978` | `3ab46bf4c70d72e8fc89d98e6bdc9b83a61954a586629d26b8b5653a620237e0` |
| `booter_unload-535.113.01.bin` | `10000` | `9a78` | `09240c83595856a0fe70d2ab3ec7325455cd8adfc48ec7b47f6fced1e5431beb` |
| `bootloader-535.113.01.bin` | `1a000` | `506c` | `076d2a0675131ad8a8de215c611ce4271289adcc03e2cf39995f9b29079e2136` |
| `gsp-535.113.01.bin` | `20000` | `244c620` | `e30231ec0d317021770e16c81ae2c0553f728d0344248827582f78132c9447d4` |
| `LICENCE.nvidia` | `246d000` | `1844` | `bc5225a57f49c5249dcf238e4ae6437811677a2a8a7f579c3d839e058653ee44` |

**E2 · Observed layout.** The three boot binaries have NVIDIA container magic `0x10de` and container header version 1. The GSP member is ELF64 little-endian RISC-V (`e_machine=243`), `ET_REL`, with zero entry point, zero program headers, and ten section headers. The outer string table identifies the GA10x LibOS RISC-V firmware binary through its start/end/size symbols. The source parser loads the `.fwimage` section and selects `.fwsignature_ga10x` for GA104. [ELF reader](../../crates/sex-gpu-nv/src/elf.rs) · [Firmware reader](../../crates/sex-gpu-nv/src/fw.rs) · [Chip selector](../../crates/sex-gpu-nv/src/chip.rs)

| ELF section | Offset in member (hex) | Bytes (hex) | Content evidence |
| --- | ---: | ---: | --- |
| `.fwimage` | `40` | `2448000` | SHA-256 `1f1a5a16b56990ff184bf12af176567baa683902b047dfead7a398482e4a2f41` |
| `.fwversion` | `2448040` | `b` | ASCII `535.113.01` followed by NUL |
| `.fwsignature_ga10x` | `244b04b` | `1000` | SHA-256 `f549bfbb3c241180cb3c0107d545c80f5f882a320603d7388645e20dd52259d8` |

A trace can record the complete member (`e30231ec…`, 38,061,600 bytes), the section actually staged (`1f1a5a16…`, 38,043,648 bytes), or the transport's staged representation. Label the byte range before comparing digests.

## Internal ELF candidates and REA coverage

**E3 · Observed headers and bounds.** A scan of the full `.fwimage` found five ELF magic offsets at `0x37000`, `0x58000`, `0x79000`, `0x80000`, and `0x2338000`, relative to the section. Each begins with a RISC-V ELF64 little-endian `ET_EXEC` header and has an in-range program header table and in-range file-backed `PT_LOAD` spans. The first four have section records whose file ranges exceed the payload. The fifth advertises a section header table beyond the payload, and its processor-specific program header range also exceeds the payload.

**Inference.** The outer ELF is already available as a loose file and its useful section layout is resolved. The five starts give candidate mapped ranges for a later address-specific check. A contiguous carve at any start is insufficient to recover a complete standalone ELF from the stated headers. The byte layout alone leaves internal image roles, mapping or reconstruction rules, and runtime address ownership unknown.

**E4 · REA provider result.** `inspect_firmware_regions` on the handoff pack returned `capability_unavailable` from the Binwalk provider, with Linux and a caller-supplied absolute `REA_BINWALK_COMMAND` required. It produced no scan evidence ID. REA's advertised `inspect_binary_layout` profile covers Linux x86-64 ELF, whereas the wrapper and inner candidates are RISC-V. The layout above is local byte evidence. The sweep used the provided files and did not contact the x17.

## Trace trigger for further analysis

First capture requests 72/73, the raw 4098 event, the first MAILBOX0 bit-31 samples and timing, and both 4097 status fields while eliminating inline print delay. If repeated, matched runs with the same staged firmware still differ in that first poll or completion despite agreement at the host wire and MMIO boundaries, use the remaining difference to select one firmware question. A GSP-side PC, loader descriptor or exact event producer would justify tying one mapped candidate to an address and analyzing that bounded region with a RISC-V-aware tool. The present artifacts leave the bit-31 setter, the origin of status `0x59`, and the relationship between the two events unresolved. [Sequencer comparison](X17_R535_SEQUENCER_COMPARISON_2026_12_02.md) · [Trace plan](X17_GA104_R535_DIFFERENTIAL_TRACE_PLAN_2026_12_01.md)
