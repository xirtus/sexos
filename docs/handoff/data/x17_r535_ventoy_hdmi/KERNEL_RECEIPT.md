# Pinned Nouveau R535 powered-HDMI kernel capture build

This is the initial module receipt for the first two HDMI ISOs. The later v3 source raises the notifier-wait sample ceiling; see [v3 receipt](V3_BUILD_RECEIPT_2026_12_04.md) for its patch, source, module and ISO hashes. The recorder binary layout remains the same.

The isolated source is a Btrfs reflink copy of the accepted v8 Artix
6.13.8 source. The original v5-v8 inputs were not edited.

## Module

- Build: `env PATH="$PWD/work/v7-agent/tools/usr/bin:$PATH" LD_LIBRARY_PATH="$PWD/work/v7-agent/tools/usr/lib" make -C work/hdmi-agent/linux-6.13.8 M=drivers/gpu/drm/nouveau -j8 modules`
- Install/sign/compress: same environment with `INSTALL_MOD_PATH="$PWD/work/hdmi-agent/module-root" modules_install`.
- Signed compressed module: `work/hdmi-agent/module-root/lib/modules/6.13.8-artix1-1-x17-r535-v5/updates/nouveau.ko.zst`, SHA-256 `a0e3b93f4ac5da9f43e854ecc8958497ea109c0955dbdcd78d82a857bc27b542`.
- `modinfo -F vermagic`: `6.13.8-artix1-1-x17-r535-v5 SMP preempt mod_unload`; `modinfo -F sig_id`: `PKCS#7`.
- `module-build-final.log` has no compiler error; the sole warning is the known GCC 14.2.1 build-date difference. `modules-install.log` has depmod warnings because this isolated module-root omits unrelated built-in and dependency modules. The packed livefs/initramfs must contain the full accepted module set.

## Recorder ABI

`nouveau.r535_hdmi_capture=1` creates `/sys/kernel/debug/nouveau_r535_hdmi_v1` and `/sys/kernel/debug/nouveau_r535_hdmi_arm_v1`. Capture starts armed at module initialization to retain early display setup. Writing `1\n` to arm resets the bounded buffer, increments epoch, and arms the next phase; `0\n` disarms without clearing. A read of the data path takes an immutable snapshot. The first 32 bytes are `<8sIIIIII`: magic `R535HDM1`, capacity=1,048,576, used, dropped, truncated, epoch, records. Each record is `<QIIIIIIIIII` (48 bytes): monotonic ns, kind, epoch, RM class, channel/handle, a, b, c, d, payload length, reserved, followed by at most 4,096 raw payload bytes. The source increments dropped on buffer exhaustion, allocation failure or unhandled push wrap, and truncated if a source payload exceeds 4,096 bytes. The decoder rejects wrong magic, size, epoch, kind, count, reserved bits, missing payload, and returns nonzero for dropped/truncated: `work/hdmi-agent/decode_hdmi.py`, SHA-256 `87e06881133078c726a4bce9c6627ad153c92ebfe23e4bd35be9edb0d9483b26`. Its synthetic fixture parsed successfully.

Kinds: 1 raw display push BO slice (a old PUT, b new PUT, c GET before, d GET after); 2 FE (a before status or per-wait status, b after status or sample index, c exception, d error, payload ARG where present); 3 notifier (four sync dwords, a stage); 4 RM setup/controls (raw params where available, a command, b stage); 5 SOR (a assembly/arm stage, b source address, c raw value, d low-byte head); 6 RAMHT (a slot, b handle, c context, d table size, payload table address and two GPU-visible readback dwords); 7 DMAOBJ (a flags, b/c start/limit low words, payload descriptor address and five GPU-visible descriptor dwords). Full event interpretation depends on source call site; this is an evidence recorder, not a display-status oracle by itself.

The existing `nouveau_r535_boot_v5` RPC recorder and `nouveau_r535_copy_arm_v6` arm remain. This HDMI source copy increases its total bound to 512 KiB, retaining the 8 KiB per-record bound. The always-on selected function-76 controls now include WRITE_INST_MEM, CHANNEL_PUSHBUFFER, GET_STATIC_INFO, SET_HDMI_ENABLE, SET_HDMI_SINK_CAPS, DFP_ASSIGN_SOR, SYSTEM_GET_ACTIVE, GET_CONNECTOR_DATA, GET_CONNECT_STATE, GET_EDID_V2, OR_GET_INFO and DFP_GET_INFO, alongside the existing promotion/VAS controls. Phase arming retains raw request/reply for all functions until disarm.

## Source files and SHA-256

```text
7f4db017d4602aae96d78b5df2ad5889ef69d8a36d814059092786dab551af35  hdmi_capture.c
dca04004648522703711a5e04acf599d687562d3ebce70142f7f76e0f71f58b5  hdmi_capture.h
45429f05b127ca1727c2279304cdaf8a02ebe534fcfa3b2bd96c62c05e8fc5c0  Kbuild
9f9b42647f644614582eb9efa0d453fb613caa44384247fa754bd4805c929b46  nouveau_drm.c
8a998d63bb96ad1f6958676fff50d15f4bfa404c8aa084f23270129e06ed7113  dispnv50/disp.c
c4b8c499ccbf812812c4542e3e8daa815a1e34033ac3e25bacfac441ce7494a9  dispnv50/corec37d.c
cfc2291d55d988be4c13a08e6ff18899383342c18800b184c5e088b2d5d58556  nvkm/core/ramht.c
4c207fe0b7a8c47365bac08c5e45f9c0121d064fbdca2cc303d2531b57d7fa8f  nvkm/engine/dma/usergv100.c
06a6100b467f8f982920ca1063147939bc6f971d37b47855d0776f22ff5a3448  nvkm/engine/disp/r535.c
98b415439258873dc2c361bb7d3fb8a5ded6c6a643a6211d4957b4f3096e75f4  nvkm/engine/disp/gv100.c
af3316b20226f530a0c0cda47f9e37b15f824a89e559fc7fbabba18b3771b626  nvkm/subdev/gsp/r535.c
```

## Limits requiring an explicit UNOBSERVED field

The module build and QEMU cannot prove GA104 physical display behavior. FE bit 27 and notifier FINISHED are observations only if the hardware records show them. The producer hooks do not cover every head/pad register or the full RM saved SOR map; those remain UNOBSERVED unless a separate bounded source site or readback supplies them. The source `gv100_sor_state` reads assembly `0x680300 + 0x20*sor` and arm `0x688300 + 0x20*sor`; raw words and the source's low-8 head/proto bits are preserved without treating high bits as an owner mask. A successful GET or DRM fence cannot establish physical visible pixels. The worker should keep raw EDID private and report only digest, byte count and mode publicly.
