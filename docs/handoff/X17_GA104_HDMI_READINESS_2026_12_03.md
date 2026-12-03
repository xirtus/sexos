# x17 GA104 HDMI readiness

HDMI is ready for a powered-sink inventory run. Native SexOS HDMI scanout
remains unverified. Source reviewed at `f5e5d0a9c` on the GA104 integration
branch. The monitor run remains deferred.

## Physical evidence

| Receipt | What it establishes |
| --- | --- |
| [v110 detached HDMI](X17_GA104_V110_HDMI_DETACHED_2026_12_01.md) | On x17 GA104M `10de:24dd`, R535 initialized with clean sampled VT-d counters. VBIOS path 3, connector 2 and HPD pin 27 correlated with RM display `0x1000`, TMDS link A. HPD register `0x2126c` read `0x00005000`, deasserted. RM reported disconnected and skipped EDID. |
| [v130 SOR timing](X17_GA104_V130_SOR_TIMING_2026_12_02.md) | All four assembly and armed words were unchanged between pre-GSP and post-init samples. All four armed low bytes contained bits outside the head mask `0xf`. PRIVRING was zero at the sampled points. The values existed before GSP init and their interpretation under GSP-RM remains open. |
| [v131–v132 headless display RM and unload](X17_GA104_V132_COPY_GSP_UNLOAD_2026_12_02.md) | RM returned no active routes, four zero saved display masks and a panel-reserved mask of `0x2`. v132 verified all heads asleep and completed graceful unload after copy with backing retained using the opt-in zero-map path. The default armed-bank gate stayed fail-closed. |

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

In a fresh SexOS GPU epoch, use the existing default-off
`diagnostic-hdmi-rm-inventory` build and capture a powered connected case
and a plug/unplug or replug transition. Require the same unambiguous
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
