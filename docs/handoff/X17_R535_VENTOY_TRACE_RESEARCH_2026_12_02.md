# x17 R535 Ventoy trace: verified export and GSP sequencer event

This note preserves the 2026-12-02 Artix v4 boot evidence for the SexOS driver agent. It is separate from the Void/NVIDIA 595 behavioral baseline. **No R535 allocation, mapping, channel, or copy golden reference exists yet.**

## Boot and export receipt

The standalone Artix Linux `6.13.8-artix1-1` ISO on the Samsung Type-C Ventoy USB loaded Nouveau with `nouveau.config=NvGspRm=1 nouveau.debug=gsp=trace`. The GPU was GA104M `10de:24dd`. The staged GA104 alias of `gsp-535.113.01.bin` has decompressed SHA-256 `e30231ec0d317021770e16c81ae2c0553f728d0344248827582f78132c9447d4`; the boot log records its 38,061,600-byte load, but does not independently hash the running firmware image. The v4 image SHA-256 was `7a6c4d156de2e537af870820a063082fda309981bf2c1362a9230e7597f27229`.

The [original Ventoy files](data/x17_r535_ventoy_v4/) came from `x17-nouveau-535/captures/attempt-20261202T125552Z/`. Their unchanged [original manifest](data/x17_r535_ventoy_v4/SHA256SUMS) verifies `boot.txt`, `capture-command.log`, `result.txt`, `dmesg-last16MiB.log`, and `worker.log` byte for byte after export. Ventoy writeback worked in v4, using a validated mapper-device fallback when Ventoy held the physical exFAT partition. Earlier v3 mount failure does not apply to this successful v4 export. The data partition is identified by PARTUUID `a1f12885-01`, exFAT UUID `4E21-0000`, label `Ventoy`, and USB parent, never by an unstable `/dev/sdX` name. Internal Void and both SexOS partitions were not mounted by the worker.

## Function 4098: direction, framing, and reproduced bytes

In the [raw boot log](data/x17_r535_ventoy_v4/dmesg-last16MiB.log), **line 4853** is `gsp:msg fn:4098 len:0x1870/0x1850 res:0x0 resp:0x0`. The first `msg:` payload row is **line 4855**, offset `0x0000`; the final row is **line 5251**, offset `0x1840`, with 16 bytes. There are 389 contiguous 16-byte rows, totaling **6,224 bytes (`0x1850`)**. The total message length is `0x1870` (6,256 bytes), leaving the **32-byte (`0x20`) RPC header**. The log prints function, lengths, `rpc_result`, and `rpc_result_private`, but it does not hex-dump the header's raw bytes. `res` and `resp` were both zero.

This is a **GSP-to-CPU `GSP_RUN_CPU_SEQUENCER` event**, not a response to an allocation request. Linux v6.13 Nouveau's [message dump and receive path](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/r535.c#L225-L316) takes messages from the GSP message queue and dumps `msg->data` with the `msg:` prefix. Its [sequencer handler](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/r535.c#L1646-L1776) processes GSP-issued I/O commands, and the [notification registration](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/r535.c#L2421) installs that handler. The source's `rpc:` dump is instead for CPU-to-GSP command traffic. The raw v4 `msg:` framing and handler establish this event's direction. The source at the link is upstream v6.13, while the booted kernel is Artix 6.13.8; the observed log establishes the actual function/length values.

The [extractor source](data/x17_r535_ventoy_v4/extract_gsp_msg.py) reassembles the [event payload](data/x17_r535_ventoy_v4/gsp-msg-4098-event-payload.bin) from that original log. It rejects gaps and requires the reconstructed length to equal the logged payload length. Exact reproduction command from the repository root:

```sh
python3 docs/handoff/data/x17_r535_ventoy_v4/extract_gsp_msg.py \
  docs/handoff/data/x17_r535_ventoy_v4/dmesg-last16MiB.log 4098 \
  /tmp/gsp-msg-4098-reextracted.bin
cmp -s docs/handoff/data/x17_r535_ventoy_v4/gsp-msg-4098-event-payload.bin \
  /tmp/gsp-msg-4098-reextracted.bin
sha256sum /tmp/gsp-msg-4098-reextracted.bin
```

The [saved re-extraction transcript](data/x17_r535_ventoy_v4/REEXTRACTION.txt) shows `cmp` exit **0** and both files SHA-256 **`02cd06b2b22c33f366676801430028ff8e5c8822e35f891ee8a3c1506e388aff`**. The source log SHA-256 is `5509e49b62c5fd03d4ebe2ae8357565c0d9081b7064a955b1ad3a99f0f286e80`. The [derived manifest](data/x17_r535_ventoy_v4/DERIVED_SHA256SUMS) records extractor, payload, and transcript hashes.

## Failure before copy and next boot target

The same log shows a GSP sequencer poll of register `0x110040`, mask/expected `0x80000000`, timeout 4,000,000 microseconds at line 5253; the kernel reports `timeout` at line 5277 and warns in `r535_gsp_msg_run_cpu_sequencer` at line 5278. The GSP later sends `GSP_INIT_DONE` function 4097 with result `0x59` at line 5784; Nouveau probe fails `-22` and no render node exists. The poll timeout is a concrete preceding failure, **not proof by itself** of why GSP returned `0x59`. The [upstream sequencer poll path](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/r535.c#L1689-L1702) is the source comparison point. The v4 worker saved `status=FAIL`, `reason=nouveau_render_timeout`; it did not run a copy.

No existing staged ISO offers a materially new R535 test over v4. The Garuda custom images use a newer kernel and potentially different firmware, so they cannot be relabeled as a Linux 6.13/R535 reproduction. Another unchanged v4 boot is unlikely to yield a copy. The next R535 boot should instrument the sequencer poll result and relevant GSP request/receive boundaries with bounded payload capture; first save an early failure receipt, then run **one** 4 KiB copy only if Nouveau binds and a render node appears. Gate success on verified Ventoy export, exact firmware/driver receipt, fence and full-byte copy comparison, and actual allocation/mapping/channel request/reply bytes. Keep function 4098's event payload separate from that missing evidence. A canary write/readback on the identified Ventoy exFAT partition before the test, a bounded VTOYEFI fallback receipt, and final post-boot manifest verification make export failures explicit. No internal NVMe partition should be mounted or modified by the live test.
