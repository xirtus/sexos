# x17 GA104 C7C0 output address witness draft

The original paired compute capture verified separate raw command streams
and deterministic 4 KiB readbacks, but did not join the QMD root's storage
descriptor to the buffer copied back to the CPU. This source patch adds
read-only NVK records; it does not change `compute_add_one`, submit a shader
on SexOS, or prove any new x17 result.

The [pinned Mesa patcher](data/x17_r535_ventoy_gr/nvk_producer/prepare_mesa.py)
now instruments Mesa 25.0.3 `nvk_descriptor_set.c` where a storage-buffer
descriptor is written, `nvk_cmd_dispatch.c` where the root is uploaded,
`nvk_cmd_copy.c` for the two `vkCmdCopyBuffer` endpoints,
`nvk_buffer.c` after successful `vkBindBufferMemory`, and
`nvk_device_memory.c` before staging memory is unmapped. Source SHA-256
pins for all added files are in `mesa-sha256.json`. The existing bounded
producer recorder captures the 16-byte descriptor and 4 KiB mapped page.

The [paired verifier](data/x17_r535_ventoy_gr/verify_compute_pair.py)
requires one storage descriptor whose raw `base_addr` and `size` match the
recorded GPU VA, a root set-0 address pointing to its descriptor set, two
reversed 4 KiB copies on one command buffer, contemporaneous VM_BIND GEM
owners, successful buffer-memory bindings, and an after-EXEC staging
unmap with the same 4 KiB bytes as `readback.bin`. It rejects ambiguous
or mismatched links. The no-dispatch control exercises the copies and
descriptor without a root upload; the dispatch phase requires one root.

This is a **capture requirement**, not a hardware receipt. It needs a
fresh x86-64 Mesa build and the paired Void run; old phase bundles lack
these records. The local pin/anchor check and synthetic mutation tests
exercise the proposed record format. They cannot prove the patched ICD
builds or that the x17 executed these hooks. The original v8 Ventoy export
must remain preserved. Once the new trace exists, compare its exact
program/QMD/root/push/GPFIFO bytes and full output to a separate SexOS
candidate with retained mappings and a verified fence.
