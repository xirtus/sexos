# x17 GA104 fresh ladder: physical results through v201

The x17 ran signed, monotonic SexOS builds in separate fresh GPU epochs on
December 3, 2026. The RTX 3070 Mobile (`10de:24dd`) uses R535 GSP-RM. Raw
Tether sessions, hashes, and receipt outputs are archived in the **private**
`xirtus/sexosdotfiles` repository at commit `e2ca042`, directory
`sexos/evidence/x17-ga104/2026-12-03-fresh-ladder/`. Keep raw logs private:
they contain local network and monitor identification data.

| Build | Physical result |
| --- | --- |
| v179–v181 | Fresh VAS reserved-PDE exchange, C56F allocation, and C797 context promotion passed. v180 is the v182 C56F image re-signed as version 180 to keep OTA monotonic. |
| v183–v190 | Ordinary C56F allocation, BIND, SCHEDULE, context promotion, C7C0 allocation, USERD observation, token control, and C797 allocation passed as separate gated probes. These runs submitted no command stream. |
| v191–v192 | C7C0 32-byte control and C797 40-byte no-op were published, but the old strict CHRAM idle predicate timed out. DMA backing was retained. |
| v193 | Read-only timeout telemetry showed `GP_GET=GP_PUT=1`, the exact C7C0 fence `0xc7c00001`, unchanged guard `0x513ba710`, and CHRAM `0x000000c6`. PBDMA reported no interrupt or fault. The GPU had fetched and completed the control packet; the software completion predicate misread residency bits as active work. |
| v195 | With the post-fence predicate corrected, C7C0 control completed physically: `get=put=1`, exact fence and guard, CHRAM `0xc6`, 250 ms clean observation, terminal `submission=control_fenced`. This is shader-free compute channel execution, not a shader dispatch. |
| v194, v196 | With a powered HDMI sink, HPD and RM connection were asserted on path 3, connector 2, pin 27, display `0x1000`. Two stable 384-byte R535 EDID replies contained a valid 256-byte EDID plus zero padding. v196 parsed 21 modes, preferred 3840×2160 and selected 1080p60. No display channel or scanout was submitted. SOR owner readback still needs a reliable decode. |
| v197 | C797 40-byte shader-free no-op physically completed: `get=put=1`, fence `0xc7970001`, unchanged guard `0x513ba710`, CHRAM `0xc6`, and 250 ms clean observation. The signed image SHA-256 is `6611b2957e03c36060d76e2a748b493362f070075e9ce77d1e84981bdaa8fc09`. No shader or scanout was submitted. |
| v198 | The same C797 control completed, then R535 `STOP_CHANNEL` (`0xa06f0112`, `bImmediate=0`) returned correlated status zero. CHRAM changed from `0xc6` to `0x0`; GET/PUT remained 1, the exact fence and guard held, and the 250 ms post-stop window was clean. Object, channel, and DMA backing were retained. Signed image SHA-256: `ea56889ef8fc68a3b9ca5876e8ed063e26d392c614ca8f9b575654cc981e5bed`. |
| v199 | Repeated the exact C797 fence and STOP, then `RM_FREE` returned identified acknowledgments for both C797 object `0xbeff003d` and C56F channel `0xf1f00020` under fresh client `0xc1d00003`. CHRAM stayed `0x0`; GET/PUT, fence and guard were unchanged after the post-close quiet window. VAS, client and DMA backing stayed pinned. Signed image SHA-256: `48d9d3a6574a19de3d31db5341a9d1e0ecc2c49bbfe46f78e4bc979e6785a870`. |
| v200 | With both child frees identified and CHRAM zero, `RM_FREE` identified VAS `0x90f10000` under client `0xc1d00003`. CHRAM, GET/PUT, fence and guard remained unchanged through the clean post-free window. The RM client root and DMA backing remain retained. Signed image SHA-256: `2a2433b8e9cb6120fcd914ed181012083f4682fc9fcd32d8c93c7259c034d3e0`. |
| v201 | After the same qualified sequence, `RM_FREE` identified the fresh client root `0xc1d00003`. CHRAM stayed zero and GET/PUT, fence and guard remained intact. The shared 64 MiB DMA pool remains IOMMU mapped and pinned. Signed image SHA-256: `1f6cbdf58866b4d7e5170e635027ea091775afe3711899ca12042a6255500af5`. |

The pinned serial verifier passes the full v179, v180, v181, v183–v186,
v190, v197 graphics chain on the original x17 logs. Its v197 terminal rule
accepts resident CHRAM `0xc6` only with the exact fence and GET/PUT evidence;
it still rejects disabled, active, and faulted CHRAM states. The older v192
rule remains strict, preserving the original failed-run classification.

The GA100 R535 `dev_runlist.h` defines CHRAM bit 1 as ENABLE, bit 2 as NEXT,
and bits 6–7 as ON_PBDMA/ON_ENG. Those residency bits can remain set after a
fenced packet. The post-fence check therefore requires ENABLE, the exact
fence and GPFIFO indices, no fault or active execution bits, and a quiet
window. It is **not** a channel teardown or DMA unmap proof. Preserve
in-flight backing until a separate stop/reset retirement barrier is proven.
The v198 STOP reply and identified frees of C797/C56F (v199), VAS (v200),
and client root (v201) complete the RM object ladder. They still do not prove
the shared DMA pool can be unmapped: GSP-RM and the retained golden client
remain active. Keep the IOMMU mapping until a broader GPU quiescence or reset
barrier is verified.

Next physical gates: obtain a joined Linux shader/QMD/EXEC/ring/output oracle
before a first C7C0 shader dispatch; and decode SOR ownership before writing
HDMI scanout state. The powered HDMI probe established detection only.
