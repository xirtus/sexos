# x17 GA104 HDMI readiness

The powered-sink inventory ran in v194 and v196. Native SexOS HDMI scanout
remains unverified. This document retains the earlier detached and source
baseline, then records the powered result and next display gate.

## Physical evidence

| Receipt | What it establishes |
| --- | --- |
| [v110 detached HDMI](X17_GA104_V110_HDMI_DETACHED_2026_12_01.md) | On x17 GA104M `10de:24dd`, R535 initialized with clean sampled VT-d counters. VBIOS path 3, connector 2 and HPD pin 27 correlated with RM display `0x1000`, TMDS link A. HPD register `0x2126c` read `0x00005000`, deasserted. RM reported disconnected and skipped EDID. |
| [v130 SOR timing](X17_GA104_V130_SOR_TIMING_2026_12_02.md) | All four assembly and armed words were unchanged between pre-GSP and post-init samples. All four armed low bytes contained bits outside the head mask `0xf`. PRIVRING was zero at the sampled points. The values existed before GSP init and their interpretation under GSP-RM remains open. |
| [v131–v132 headless display RM and unload](X17_GA104_V132_COPY_GSP_UNLOAD_2026_12_02.md) | RM returned no active routes, four zero saved display masks and a panel-reserved mask of `0x2`. v132 verified all heads asleep and completed graceful unload after copy with backing retained using the opt-in zero-map path. The default armed-bank gate stayed fail-closed. |
| [v194 and v196 powered HDMI](X17_GA104_FRESH_LADDER_PHYSICAL_V179_V201_2026_12_03.md) | HPD and RM connection were asserted for path 3, connector 2, pin 27, display `0x1000`. Two stable 384-byte replies contained a valid 256-byte EDID and zero padding. v196 parsed 21 modes, preferred 3840×2160 and selected 1080p60. No display channel or scanout was submitted. |

## Linux 7.4 relevance

Linux 7.4's shared EDID parsing for HDMI 2.1 ALLM/VRR and SCDC state
reporting can inform later SexOS sink capability and link diagnostics. Its
AMDGPU FRL, FreeSync, VRR and ALLM enablement is AMD display hardware code,
not a GA104 R535 modeset recipe. The immediate reference remains Nouveau's
R535 `DFP_ASSIGN_SOR`, HDMI enable, and display channel sequence. The first
SexOS target is a visible 1080p60 test pattern on the powered monitor, with
observed mode and vblank; advanced link features follow a working scanout.
[Linux 7.4 DRM pull](https://lkml.rescloud.iu.edu/2610.2/14993.html)
· [Nouveau R535 display source](https://github.com/torvalds/linux/blob/v7.4-rc4/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/rm/r535/disp.c).

The shared SexOS EDID parser now records HDMI Forum SCDC and scrambling,
the raw FRL rate code, ALLM, and the advertised VRR range with Linux's
malformed-range check. The NVIDIA service prints these as sink-only capabilities
with `source_link=unverified`. This is passive inventory, not FRL training,
VRR timing control, ALLM InfoFrame transmission, or visible output.
[Linux 7.4 HDMI Forum parser](https://github.com/torvalds/linux/blob/v7.4-rc4/drivers/gpu/drm/drm_edid.c)
· [SexOS parser](../../crates/sex-kms/src/edid.rs).

The [GSP SOR authority audit](X17_GA104_GSP_HDMI_SOR_AUTHORITY_2026_12_03.md)
records why the native `0x688300` armed-bank readback is not a route gate
for the GA104 R535 path, and the source-aligned offline correction.

## Source and receipt limits

- Nouveau 6.13.8 with R535.113.01 uses `SYSTEM_GET_CONNECT_STATE` and
  `DFP_GET_INFO` for detection and the TMDS `SPECIFIC_GET_EDID_V2` path for
  EDID. Inherited routes join `SYSTEM_GET_ACTIVE` per head to
  `SPECIFIC_OR_GET_INFO`. SOR acquisition is a separate `DFP_ASSIGN_SOR`
  operation. In NVIDIA's ABI a zero display-ID input queries the saved
  crossbar map. Use that map alongside active routes and head state. A
  saved assignment alone supplies no SOR or VRAM authority.
  [Pinned Nouveau display source](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/nouveau/nvkm/engine/disp/r535.c)
  · [NVIDIA R535 SOR ABI](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/ctrl/ctrl0073/ctrl0073dfp.h#L522-L601).
- The [stable EDID handoff](X17_GA104_HDMI_STABLE_EDID_2026_12_02.md) describes
  the initial two-read gate. The [later connection check](X17_GA104_HDMI_POST_EDID_CONNECTION_2026_12_03.md)
  adds a correlated post-EDID connect query before admission. The stock
  service still exports the length and FNV-1a fingerprint, parsed mode and
  DFP fields, with no raw reply dumps or separate successful post-EDID
  status marker. Its `stable=1` line attests the driver's checks. A raw
  byte-for-byte receipt requires a bounded capture in addition to stock
  serial. [HDMI inventory](../../crates/sex-gpu-nv/src/hdmi_diagnostic.rs)
  · [Service logging](../../servers/sexgpu-nv/src/main.rs).
- The v110 handoff's host-only qualification applies to its new inventory
  build. The later v131–v132 receipts establish physical headless RM
  observations. Powered active SOR routing is still pending. The staged
  C67D/C67E display helpers are library code, while the current service
  calls the inventory path. The R535/NVK copy and headless graphics
  captures supply separate evidence. [Display RM inventory](../../crates/sex-gpu-nv/src/display.rs)
  · [Display staging helpers](../../crates/sex-gpu-nv/src/hdmi_diagnostic.rs).

## Smallest next hardware gate

Use the same powered monitor, cable and x17 port for the Linux reference
and SexOS inventory. Let pinned Nouveau perform its normal modeset.
Record the connector, raw EDID and digest, mode and pixel clock, visible
output, RM active head → display ID → SOR/protocol, saved map, head modes,
and raw SOR banks in detached and active windows. The active window is
the positive control for the SOR armed-bank interpretation.
[Exact register and RM capture map](X17_GA104_V130_SOR_TIMING_2026_12_02.md#read-only-linux-capture-request).

The v194/v196 fresh SexOS GPU epochs captured a powered connected case.
For the remaining replug transition require the same unambiguous
DCB/RM route, asserted HPD and RM connection, matching complete EDID
reads, connected state after EDID, DFP HDMI capability and allowance,
and a sink-advertised selected mode. Retain the active/saved route and
head inventory, timestamped raw SOR words, and clean RM/VT-d samples.
For a byte-level comparison keep both raw EDID replies and the connect
control statuses from a bounded capture. Record the signed image and
boot identity. Stop at inventory with display submission disabled.

The next display stage needs positive SOR and head ownership, exclusive
scanout VRAM and an acknowledged update. Show the intended test pattern
on the physical monitor with the observed mode and vblank, then verify
retirement and repeat after replug. These are separate from sink
detection and from the v132 headless unload result.

An opt-in `diagnostic-hdmi-prepare` server path checks the original GPU
and service epoch, BOOT PCI lease, complete boot framebuffer disjointness,
sleeping heads, R535 firmware partition, local PRAMIN aperture, stable powered
sink, selected mode, two BOOT-mapped DMA pages, and quiet RM/VT-d counters.
The fresh service has made no host VRAM allocations before this path; it
establishes one retained host VRAM owner and supplies an empty inherited list
under that narrow condition. It then registers display instance memory,
stages color bars in private scanout VRAM and reserves C67D/C67E pushbuffer
pages. It retains owner and channel state through service park. This path
does not acquire a SOR, open display DMA channels, or publish an update. Signed
v207 passed this path on x17 with 1080p60 color bars staged in VRAM and both
coherent pages retained; the powered monitor remained blank. The next opt-in
`diagnostic-hdmi-scanout` path attempts SOR assignment, C67D/C67E opening,
notified commit, and RM source qualification in one fresh GPU epoch.
[v207 hardware receipt](X17_GA104_V207_HDMI_PREPARE_BUILD_2026_12_03.md)
· [Opt-in preparation](../../servers/sexgpu-nv/src/hdmi_prepare.rs).
