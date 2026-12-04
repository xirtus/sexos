# x17 GA104 R535 raw oracle inventory

This inventory separates byte-level evidence that can be reconstructed now
from the next physical capture. It does not establish SexOS GPU execution.

## Existing v6 RM lifecycle

The committed [control and copy binaries](data/x17_r535_ventoy_v6/HARDWARE_RESULT_2026_12_02.md)
each contain 202 complete R535 RPC records with zero dropped or truncated
records: 42 `GSP_RM_ALLOC` requests and acknowledged replies, 17 RM control
pairs, and 42 `FREE` pairs. The control and copy windows have the same RM
allocation and retirement shape. A strict
[extractor](data/x17_r535_ventoy_v6/hardware_x17_deec2a70/trace_rm_lifecycle.py)
reconstructs the client, parent, object, class, parameter length, request
offset and reply offset, including nonzero-handle reuse generations. Its
[full output](data/x17_r535_ventoy_v6/hardware_x17_deec2a70/rm-lifecycle.json)
has SHA-256
`caf571e394443598b9dac312c473a4b9db327bebb0ba6fe19f94bf1990377473`.

The ordinary C56F `0xf1f00010` under client `0xc1d00006` is allocated at
`0x3a04`, freed at `0x4a20`, and allocated again at `0x4ab0`; the second
generation is distinct from the first. A simultaneous `0xf1f00018` channel
is allocated at `0x503c`. Both receive a class `0xc7b5` object with handle
`0`: under `0xf1f00010` at `0x4f7c` and under `0xf1f00018` at `0x5508`.
The function-10 FREE records at `0x5d48` and `0x5e68` carry client and
object `0`, but no parent. Both have successful replies. **The raw FREE
bytes do not identify which zero-handle allocation each call retires.** The
extractor keeps both candidate parents and flags the ambiguity, including
the intervening `0xf1f00018` parent FREE at `0x5dd8`. All 42 FREEs are
accounted for by the end of each window, but that is not proof that the GPU
was idle, and no parent attribution is invented for handle zero.

Reproduce from the repository root:

```sh
python3 docs/handoff/data/x17_r535_ventoy_v6/hardware_x17_deec2a70/trace_rm_lifecycle.py \
  docs/handoff/data/x17_r535_ventoy_v6/hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/control.bin \
  docs/handoff/data/x17_r535_ventoy_v6/hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/copy.bin \
  > /tmp/x17-r535-v6-lifecycle.json
shasum -a 256 /tmp/x17-r535-v6-lifecycle.json
python3 -m unittest -q docs/handoff/data/x17_r535_ventoy_v6/hardware_x17_deec2a70/test_trace_rm_lifecycle.py
```

## Still missing for a byte-level command join

The v6 RM records establish successful ordinary C56F/BIND/SCHEDULE/
PROMOTE_CTX/C7C0 and C797 allocations, but contain no raw producer push,
copied EXEC descriptor, publication ring, QMD or shader output. The
[v7r3 physical receipt](data/x17_r535_ventoy_v7/HARDWARE_RESULT_A8966226_2026_12_03.md)
records a CPU-side GPFIFO change for a successful 4 KiB copy, but its
producer and EXEC interposer were not jointly active with that ring capture.
The [v8 receipt](https://github.com/xirtus/sexos/blob/663a3f65f9108e70c6bb87ad58b71dccb27de410/docs/handoff/data/x17_r535_ventoy_v8/HARDWARE_RESULT_933018FB_2026_12_03.md)
proves a complete nine-entry golden promotion and three local-VRAM VAS
controls. Its workloads were no-copy controls. The original v8 `boot.bin`
and phase binaries were saved on Ventoy and in the Void workspace, not in
the Mac Git inventory; the committed v8 receipt specifically says the
startup capture lacks the allocation/FREE chain needed to distinguish two
roots sharing the golden client/VAS handle. The v6 ordinary object graph
cannot supply that missing *v8 same-boot* association.

The existing [C7C0 byte-join verifier](data/x17_r535_ventoy_gr/verify_compute_capture.py)
and [C797 verifier](data/x17_r535_ventoy_gr/verify_graphics_capture.py)
are ready for future producer/EXEC/ring phase bundles. They cannot create
missing physical bytes. The smallest next capture is one pinned R535 boot
with continuous, zero-loss function-103/function-10 records from the
golden client/VAS creation through the workload, plus the same-epoch
producer bytes, copied EXEC descriptors and GPFIFO/USERD publication.
Run one no-dispatch control and one 1×1×1 compute dispatch with identical
firmware, module, Mesa ICD and SPIR-V hashes; retain program, QMD, mapped
BOs, fence and output readback. Graphics clear/draw and powered HDMI remain
separate scoped captures. Preserve the existing v8 raw export before
another Void boot.
