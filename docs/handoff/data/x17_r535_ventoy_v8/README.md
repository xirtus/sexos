# x17 R535 golden GR promotion oracle, v8 draft

## Existing bytes first

The committed v6 capture already contains **three complete, successful** `GPU_PROMOTE_CTX` (`0x2080012b`) request/reply pairs in both its no-copy and copy windows. `control.bin` has 202 records, zero dropped/truncated. `extract_promotion.py` reads the original binary, validates the framing, pairs replies, and emits each complete 560-byte parameter block plus a field view. `extract_vas.py` separately finds six successful `COPY_SERVER_RESERVED_PDES` (`0x90f10106`) pairs: every Linux root and child directory in those controls has aperture `1` (local VRAM). These are child/other VAS examples, not yet the golden VAS. Run both before another x17 boot:

```sh
python3 docs/handoff/data/x17_r535_ventoy_v8/extract_promotion.py \
  docs/handoff/data/x17_r535_ventoy_v6/hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/control.bin \
  > /tmp/x17-v6-promote-control.json
python3 docs/handoff/data/x17_r535_ventoy_v8/extract_vas.py \
  docs/handoff/data/x17_r535_ventoy_v6/hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/control.bin \
  > /tmp/x17-v6-vas-control.json
```

The three v6 control requests occur at raw record offsets `7012`, `16272`, and `21960` (replies `7652`, `16912`, `22600`). They are **ordinary child contexts** with `entryCount=8`, not Nouveau's nine-entry golden context. Each reply has status zero. Their entry IDs on the wire are `[0,4,2,3,5,6,9,10]`; this differs from the current SexOS golden staging order and must be compared against the exact patched Artix source before attributing v159 status 31 to order. The trace proves the 32-byte entry wire layout and a working child promotion on this exact GA104/R535 stack. It does not show the early golden exchange or establish a GPU PTE privilege bit.

The host-side extractor also requires each successful reply to echo the entire
560-byte request and follow it in monotonic time. All three accepted v6 child
pairs meet that check. This validation was added after the v8 ISO was staged;
the staged ISO and its hash remain unchanged. Re-run this host extractor on
the immutable physical `boot.bin`/`rpc.bin` after export before treating an
on-device derived `golden_pairs` count as accepted evidence.

The later SexOS v160 diagnostic logged all 35 rows of its 560-byte golden request. `compare_sexos_log.py` reconstructs those rows and compares them to any successful v6 pair. Against v6 control pair 0, the first 48 header bytes differ only at `hChanClient` (+`0x0c`), channel object (+`0x10`), and entry count (+`0x28`), as expected for a different client and golden rather than child context. The v160 golden request orders IDs `[0,2,3,4,5,6,9,10,11]`; its ID 9/10 initialization differs from the child request as Nouveau's golden path suggests. Its VAs are near `0x0200_0000`, while the working Linux child VAs are near `0x8020_0000_00`; physical extents also differ. This is a byte-level layout check, **not** evidence that the VA range, PTE privilege, order, or nine-entry semantics are accepted by R535.

```sh
python3 docs/handoff/data/x17_r535_ventoy_v8/compare_sexos_log.py \
  /path/to/session-20261203-020538.log \
  docs/handoff/data/x17_r535_ventoy_v6/hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/control.bin \
  > /tmp/x17-v160-v6-promotion-comparison.json
```

## Why a new boot hook is scoped

v7r3 arms its 64 KiB GSP RPC recorder **after** the v5 startup export, when the test application starts. Nouveau's golden GR context may be promoted during driver initialization, before that arm. Re-running unchanged v7r3 could repeat only the already captured child exchanges. `patch_gsp_promotion.py` adds an unarmed filter for exactly GSP RM control function 76, commands `0x2080012b` and `0x90f10106`, to the pinned v5+v6 Nouveau GSP capture implementation. It retains its 8 KiB per-record and 64 KiB total bounds, records requests and replies before any worker reset, and changes no RPC contents. `patch_v5_decoder.py` extends the startup decoder's function allowlist. `auto-v8-promotion.sh` preserves the v7r3 Ventoy identity/export/manifest loop, runs only a baseline and a push-dump/GPFIFO no-copy phase, and extracts both control types. It reports `CAPTURE_INCOMPLETE` if either pair is missing or lossy. Even with both pairs present it reports `golden_vas_correlation_pending_review` until a human links the exact golden VAS object tree to its promotion; an unrelated successful startup VAS control is insufficient. The original binary remains in each exported manifest.

## Void build handoff

Use a **copy** of the accepted v7r3 Artix 6.13.8 build tree and ISO staging area. Preserve the pinned R535 firmware, Mesa 25.0.3 NVK package and v7r3 probe. Do not overwrite the accepted v5/v6/v7r3 images. On Void:

1. Check the accepted v7r3 ISO and module hashes against [its hardware receipt](../x17_r535_ventoy_v7/HARDWARE_RESULT_A8966226_2026_12_03.md). Verify the source tree already contains the v5 capture and v6 arm, then run `patch_gsp_promotion.py --check PATH/TO/nvkm/subdev/gsp/r535.c` and apply it to the copied source. It rejects missing or repeated anchors.
2. Rebuild the complete Nouveau module with the pinned Artix toolchain and matching vermagic. Replace it in both live overlay and early initramfs as v7r3 did. Write the module's SHA-256 (one hex digest) to `/opt/x17/v8/module.sha256` in the new ISO staging tree.
3. Copy `extract_promotion.py`, `extract_vas.py`, and `auto-v8-promotion.sh` to `/opt/x17/v8/`; set the worker executable. Copy the accepted v7r3 provenance to `/opt/x17/v8/build-provenance.txt` and append the v8 source/module/worker hashes and exact module build command. Patch **only the copied** `/opt/x17/v5/decode.py` with `patch_v5_decoder.py`; retain its startup validation.
4. Use a distinct v8 boot entry that runs `/opt/x17/v8/auto-v8-promotion.sh` and enables `nouveau.r535_boot_capture=1` and `nouveau.r535_gpfifo_capture=1`. Build a uniquely named ISO preserving v7r3 hybrid GRUB/EFI metadata. Rehearse the no-GA104 `SKIP` path, export, SHA256SUMS verification and auto-reboot in UEFI QEMU with only a disposable Ventoy-shaped USB image. The VM cannot prove golden capture.
5. Stage only on the **external** Ventoy USB identified by PARTUUID `a1f12885-01`, UUID `4E21-0000`, label `Ventoy`, exFAT and USB parent. Hash the staged ISO after writing and after read-only remount. Keep the internal SexOS partitions unmounted. Report the exact ISO path/SHA-256, module SHA-256/vermagic, QEMU receipt and GRUB entry before the physical run.

After the x17 boot, verify both manifests from a read-only Ventoy mount and run `extract_promotion.py` and `extract_vas.py` against the exported startup `boot.bin` and phase `rpc.bin`. Compare the successful golden request/reply bytes and normalized entry order with the SexOS v162 request dump, whose 560-byte parameters still hash to `21d85f4c21108ddb295ecd70fd09f2c0890ce992f977e442005c197aba6acce5`. Correlate the golden VAS root control by client and timing, then compare its root/directories' apertures against SexOS's coherent root. A missing golden pair or startup VAS root, nonzero loss, nonzero RM status, unmatched module/firmware identity, or an unproven golden/VAS client-and-timing join leaves the oracle incomplete; it does not justify changing SexOS's promotion fields.

For a captured golden pair, run `compare_sexos_log.py SEXOS_V160_LOG LINUX_BOOT_BIN --golden`. It selects the first nine-entry reply with zero control and RPC status, reports matching buffer IDs with per-field differences, and fails if no successful golden pair exists. Physical addresses and GPU VAs are expected to differ between operating systems; compare their ranges and mapping rules separately before treating an address difference as a defect.

No ISO was built or staged and no x17 command was sent by this branch.
