# x17 powered HDMI inventory, signed v194

The powered monitor can now be probed on the physical x17 HDMI port. This
image enables only the existing read-only HDMI RM inventory, the GA104 GSP
flush page, and boot VT-d samples. It overlays `servers/sexgpu-nv` on the
verified v192 boot image. It does not allocate display channels, publish a
scanout update, or submit graphics work. No x17 run has been performed.

| Pin | Value |
| --- | --- |
| Source commit | `91abecdd4ceb784509a727af16929c2cb1bc420e` |
| Parent v192 image SHA-256 | `7858f540ba04fae68c246b7a2563d43d313397b06806ea16da030ae34774ccc4` |
| Signed v194 image SHA-256 | `e66528ed8f44a0a51223e90746f5c06d89f586152fedb19806f2ad8349665e66` |
| GPU ELF SHA-256 | `8bf5441291a8c47f8b77fa3aaff0078794b9a3ba6d7b99885c76e63e7783c1c3` |
| Local release folder | `/tmp/sexos-handoff-20261130/x17-v194-hdmi-powered-inventory` |

The source retains the first complete `GET_EDID_V2` byte vector after two
byte-identical reads and a final connected-state check. Under the HDMI
inventory feature, it emits contiguous 16-byte `hdmi_edid_raw` rows for
byte-level comparison with the Void/Linux oracle. The normal summary still
reports the EDID byte count, FNV fingerprint, parsed sink identity, DFP
capabilities, and selected mode. Raw EDID can contain a monitor serial;
keep the unredacted x17 capture in private evidence storage.

## Host verification

`cargo test --locked -p sex-gpu-nv --test boot --test hdmi` passed 58 boot
tests and 3 HDMI tests. The release GPU ELF is x86-64 `ET_DYN`. The overlay
receipt reports exactly one replaced boot file and 26 unchanged files;
FAT extraction reproduced the built GPU ELF. The release signature and all
seven SHA-256 manifest entries verified. A 35-second QEMU UEFI/TCG run
reached three display heartbeats with the firmware display fallback and no
panic. QEMU has no GA104 or HDMI sink, so this is not HDMI validation.

## x17 read-only gate

1. Confirm the signed v194 identity and a fresh NVIDIA boot epoch. Capture
   the original serial stream through the 5-second idle checkpoint, RM
   events, and VT-d counters.
2. Correlate the previously observed VBIOS HDMI path 3, connector 2, HPD
   pin 27, and RM display `0x1000`. Require asserted raw HPD and a connected
   RM route for the same path. A missing or ambiguous route is a stop.
3. Require `hdmi_edid stable=1`, a complete multiple-of-128 byte count,
   contiguous `hdmi_edid_raw` rows from offset zero through the last byte,
   HDMI-capable and allowed DFP flags, and a sink-advertised selected mode.
   The source compared two complete replies byte for byte and rechecked
   connection before admitting the sink. Preserve the raw byte vector and
   compare it with the working Linux EDID.
4. Retain RM active and saved SOR routes, head modes, native SOR assembly and
   armed words, and zero GPU/VT-d fault evidence. The invalid armed-owner
   bits observed in earlier headless boots remain unresolved; do not infer
   that scanout is ready from a connected EDID.

The detached [v110 receipt](X17_GA104_V110_HDMI_DETACHED_2026_12_01.md)
is the control case. [HDMI readiness](X17_GA104_HDMI_READINESS_2026_12_03.md)
records the later scanout prerequisites.
