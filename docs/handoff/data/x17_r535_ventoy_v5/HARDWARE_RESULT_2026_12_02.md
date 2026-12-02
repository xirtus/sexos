# x17 R535 v5 automatic hardware result — 2026-12-02

**Startup capture succeeded on the x17 GA104M.** The automatic Artix ISO exported a verified receipt to the external Ventoy exFAT partition and rebooted. Nouveau bound PCI `10de:24dd` (GeForce RTX 3070 Mobile / Max-Q), created device-owned `/dev/dri/renderD128`, and initialized DRM with 8,192 MiB VRAM. This is a successful **driver startup** reference. The v5 image did not submit a GPU copy, so it is not an allocation, mapping, channel, fence, or copy golden reference.

## Exact boot and receipt

- Boot ID: `ea4e4b72-c111-423f-a8da-0bf203b03b0e`. Final automatic ISO SHA-256: `9c6be9edcf8c043d80199bc7a7e857442f4386061800f237ce5ab91e5534d9a2`.
- Kernel: `6.13.8-artix1-1-x17-r535-v5`; boot arguments include `nouveau.config=NvGspRm=1 nouveau.r535_boot_capture=1 x17.r535.auto=1`. [Complete command line](hardware_x17_2026_12_02/cmdline.txt).
- [PCI receipt](hardware_x17_2026_12_02/lspci.txt) says `Kernel driver in use: nouveau`. [Boot receipt](hardware_x17_2026_12_02/boot.txt) records `renderD128`, capture parameter `Y`, physical `/dev/sda1` and Ventoy mapper `/dev/mapper/sda1`. The data partition had PARTUUID `a1f12885-01`, UUID `4E21-0000`, label `Ventoy`; the exporter checked USB transport. This hardware run exercises the mapper fallback that the QEMU rehearsal could not.
- [Build provenance](hardware_x17_2026_12_02/build-provenance.txt) pins the staged `gsp-535.113.01.bin.zst` SHA-256 `7f399b28387c6d02a1e5b56a02f0cbc01f5c39939bc61a4b79f97799dc0631c4` and decompressed SHA-256 `e30231ec0d317021770e16c81ae2c0553f728d0344248827582f78132c9447d4`. The live [driver receipt](hardware_x17_2026_12_02/driver.txt) reports Nouveau vermagic matching the kernel, the `r535_boot_capture` parameter, and module file SHA-256 `e90ab167a2540eb6ca2815093dfa6bbaef8d59df31a2fac5bf27df5ee42c666e`. The staged firmware hash is a build identity; the boot did not independently hash firmware after loading.
- The exact exported [11-file manifest](hardware_x17_2026_12_02/SHA256SUMS) passed `sha256sum -c SHA256SUMS` from a read-only Void mount and again after copying to the Void workspace. The copied bundle is `outputs/x17_r535_v5_hardware_2026_12_02/` there. `boot.bin` is 14,106 bytes, SHA-256 `f9477590eeeb1775aa0ac4daf74ec31b5827d04d2772ccc8b926ffa24988c837`; the manifest file SHA-256 is `b6de3b833308b061aba2d63814a7afed63aad16f174c46de9ea73b5a04dbc630`. The decoded payload is [boot.json](hardware_x17_2026_12_02/boot.json). The Ventoy stick was unmounted before the user ejected it. The receipt's mount list contains no internal Void or SexOS NVMe partition.

## Bounded trace result

The debugfs snapshot uses 14,082 of 65,512 available record bytes. It has **12 records, zero dropped records, and zero truncated records**. RPC entries include their raw 32-byte headers. Function 4098 is recorded as a **GSP-to-host event**, not as an allocation reply; function 4097 is also recorded as an event. The [raw snapshot](hardware_x17_2026_12_02/boot.bin) is the reference for their wire bytes.

| Boundary | First startup | Second observed startup |
| --- | --- | --- |
| Host requests | fn72: 696 bytes total, 664 payload; fn73: 114 total, 82 payload | Not recorded again |
| SEC2 booter | Return `0` | Return `0` |
| GSP-to-host fn4098 event | 6,256 bytes total, 6,224 payload; both result fields `0` | Same framing and result fields; payload differs |
| MAILBOX0 poll at `0x110040`, mask/expected `0x80000000` | Initial/first `0`; final `0x80000000`; one transition, 117 reads, elapsed **439,942 ns** | Initial/first `0`; final `0x80000000`; one transition, 116 reads, elapsed **428,403 ns** |
| GSP-to-host fn4097 event | Both result fields `0` | Both result fields `0` |

The first fn4098 payload SHA-256 is `02cd06b2b22c33f366676801430028ff8e5c8822e35f891ee8a3c1506e388aff`. Using [the extraction script](hardware_x17_2026_12_02/extract_v5_4098.py), its exact source is `boot.bin` byte range **[1006, 7230)**. Its 6,224 bytes compare byte for byte (`cmp` exit 0) with the [v4 payload copy](hardware_x17_2026_12_02/v4-4098-payload.bin) from the [published v4 extraction](https://github.com/xirtus/sexos/blob/d46074dcdc8b7fac4bf2274bb7667f9950edcf33/docs/handoff/data/x17_r535_ventoy_v4/gsp-msg-4098-event-payload.bin), independently extracted from the v4 raw log. The second fn4098 payload is `boot.bin` **[7618, 13842)**, SHA-256 `6cd682d0329385f909cacc1a09501ee5134849eee295f4d312ba2ea52e5a3e45`. The capture shows two startup sequences but does not by itself establish why a second sequence occurred.

Reproduce the first payload comparison from the repository root:

```sh
python3 docs/handoff/data/x17_r535_ventoy_v5/hardware_x17_2026_12_02/extract_v5_4098.py \
  docs/handoff/data/x17_r535_ventoy_v5/hardware_x17_2026_12_02/boot.bin \
  /tmp/x17-v5-4098-first.bin
cmp -s /tmp/x17-v5-4098-first.bin \
  docs/handoff/data/x17_r535_ventoy_v5/hardware_x17_2026_12_02/v4-4098-payload.bin
sha256sum /tmp/x17-v5-4098-first.bin
```

The v4 boot received that same first sequencer payload but logged about 862 ms between payload receipt and the first poll, then timed out at 4 seconds and received fn4097 result `0x59`. This v5 boot's first poll reached bit 31 in about 0.44 ms and fn4097 returned `0`; [dmesg](hardware_x17_2026_12_02/dmesg.txt) shows Nouveau DRM initialization at 3.485 seconds. Removing inline trace logging is a plausible timing explanation, **not established causation**. The v5 patch also changed capture behavior, and the second startup payload differs. The dmesg includes `gsp: intr 00008000` at 55.061 seconds; the receipt does not identify its effect.

## Next evidence gate

Run one separately bounded 4 KiB device-local copy on this exact kernel, firmware, and GA104. Preserve the allocation, mapping, and channel request/reply bytes, chosen queue/engine, submitted pushbuffer/GPFIFO, fence result, and full-byte comparison. A successful bind and Nouveau's `MM: using COPY for buffer copies` log are **not** evidence that the requested copy completed or that CE2 was used. Keep display and monitor-attached scanout work separate.
