# x17 Nouveau R535 v8 physical result — 2026-12-03

## Provenance and integrity

Boot ID `933018fb-1924-498f-bb9e-e4f45f841cc4` came from the x17 physical Ventoy boot of `x17-nouveau-r535-v8-AUTO-golden-promotion-6.13.8.iso` (ISO SHA-256 `0e2d3c41110ab995a8416ef4ea521023d92d3741444f6f0d4a1a90f40e247f46`). The exporter identified the external USB Ventoy partition by PARTUUID `a1f12885-01`, UUID `4E21-0000`, label `Ventoy`; this boot used `/dev/sda1` through `/dev/mapper/sda1`. Both internal SexOS partitions stayed unmounted. The raw Ventoy bundles were copied byte for byte to the Void workspace; both copies pass `sha256sum -c SHA256SUMS`. Ventoy was unmounted after readback.

Paths on Ventoy:

- `x17-nouveau-535/captures/v8-933018fb-1924-498f-bb9e-e4f45f841cc4/` — manifest SHA-256 `3a57970fb1fcf6d79695acaf93c4598d8c8b4155c32bc123821aa837b84b486e`, 46/46 files verify.
- `x17-nouveau-535/captures/v5-933018fb-1924-498f-bb9e-e4f45f841cc4/` — startup manifest SHA-256 `db22f51402124619d1bde38cffde4c51473861c9409620986a285edf6c1195d2`, 10/10 files verify. `boot.bin` is 16,970 bytes, SHA-256 `3697d734bdc9cdf456b119efbba991b758a290be916334515c8dc0a92ec8bdec`.

Kernel `6.13.8-artix1-1-x17-r535-v5` bound Nouveau to PCI `0000:01:00.0` (`10de:24dd`, GA104 RTX 3070 Laptop GPU). The worker independently read back signed compressed `nouveau.ko.zst` SHA-256 `37d16b485895ab6d045f669ba0ef423949eb41c740f3b63239dcfa48a734b297`, matching the v8 build receipt. Its pinned GSP 535.113.01 compressed firmware SHA-256 is `7f399b28387c6d02a1e5b56a02f0cbc01f5c39939bc61a4b79f97799dc0631c4`. `dmesg.txt` shows Nouveau initialization, 8,192 MiB VRAM, and a render node for the GPU.

## Bounded experiments

The baseline and push/GPFIFO phases were **no-copy controls**, each exiting 0. Both used NVK on the GA104 with queue family 0, flags `0xf` (graphics, compute, transfer), a host-visible staging/readback heap and a device-local VRAM heap. Their `fence_result=0` and `full_byte_match=yes` confirm only the no-copy control. Each RPC trace has 202 records (101 requests, 101 replies), with `dropped=0`, `truncated=0`, and stream loss 0. The push/GPFIFO trace has 14 complete records, dropped 0. This v8 boot did not run a new 4 KiB copy; the accepted v7r3 physical copy result remains separate.

The startup promotion extractor found exactly **one complete nine-entry golden request/reply** at `boot.bin` record offsets 8,550 and 9,190, monotonic timestamps 3,921,108,562 and 3,928,902,636 ns. The request and reply each preserve the full 560-byte parameters, SHA-256 `c8ab14a1fd831acf6fb951da981b6d70ae28a7188ddd878498c1299330b3da3d`; reply outer/private/control statuses are all 0. Client `0xc1d00001`, subdevice `0x5d1d0000`, channel client `0xc1d00001`, channel `0xf1f00000`, engine 1. Entry IDs in actual order: **`[0, 4, 2, 3, 5, 6, 9, 10, 11]`**. The complete flags, sizes, physical addresses and VAs are in `startup-promotion.json` and raw `boot.bin` (JSON SHA-256 `fec32514c41d9bf66293ed9e68e141ff1149cb3a504d8537dcb04efde5fc8a7e`). The startup capture reports dropped 0 and truncated 0.

The startup VAS extractor found three complete successful `COPY_SERVER_RESERVED_PDES` request/reply pairs, all statuses 0, dropped 0, truncated 0, with local-VRAM aperture 1 on all three root levels. Their request offsets, client and level-0 root physical addresses are:

| Request/reply offsets | Client | VAS handle | Level-0 root physical | Relation to golden request |
| --- | --- | --- | --- | --- |
| 7,494 / 7,758 | `0xc1d00000` | `0x90f10000` | `0x1f28d1000` | Before; different client |
| 8,022 / 8,286 | `0xc1d00001` | `0x90f10000` | `0x1f28b5000` | Before; same client |
| 9,830 / 10,094 | `0xc1d00001` | `0x90f10000` | `0x1f28c6000` | After; same client |

The v8 worker correctly recorded `CAPTURE_INCOMPLETE`, reason `vas_golden_client_and_timing_correlation_pending_review`. Client matching and temporal order identify a strong candidate, but the same client and VAS handle appear in two successful controls with different roots. This capture does **not** contain the function-103 allocation chain to prove which VAS object and root were attached to the promoted golden channel. The v6 R535 RPC sequence for selected allocations was 0; sequence alone is not a valid join. Nor do these PDE controls reveal actual PTE content or privilege bits. Do not call a unique golden root or complete allocation map proven.

The nine-entry byte hash differs from SexOS v162's reported `21d85f4c21108ddb295ecd70fd09f2c0890ce992f977e442005c197aba6acce5`. The captured order includes ID 4 before IDs 2 and 3, consistent with the independent source-ID/order audit on PR #1020. A field-by-field comparison against SexOS v162's exact request and response is still required before attributing its status 31 to a particular field. The optional class-filtered function-103 branch (`codex/ga104-r535-alloc-capture` at `49b7e78db`) is the next bounded hardware experiment after its own module/ISO/QEMU validation; KGR size, compute dispatch, graphics draw and HDMI require separate scoped experiments.

## Reproduction

From either copied bundle directory, run `sha256sum -c SHA256SUMS`. The v8 worker's exact commands are in each phase's `command.txt`; stdout, raw RPC, decoded JSON, trace status, raw GPFIFO and decoder output are kept alongside. To re-extract, use the pinned PR #1024 `extract_promotion.py` and `extract_vas.py` against the unmodified v5 `boot.bin`, then compare JSON SHA-256 values above. No physical v8 rerun is needed to inspect these records.
