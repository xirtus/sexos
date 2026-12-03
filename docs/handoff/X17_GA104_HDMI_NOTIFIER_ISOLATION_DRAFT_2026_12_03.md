# GA104 isolated C67D notifier trial (host draft)

Build `sexgpu-nv` on a fresh x17 NVIDIA GPU epoch with the opt-in
`diagnostic-hdmi-notifier-isolation` feature. Do not combine it with
`diagnostic-hdmi-scanout`. This draft has not run on hardware.

The existing HDMI preparation gate checks the original BOOT lease, GA104/R535
firmware, sleeping heads, a live sink, and disjoint VRAM. It allocates and pins
the display instance, image, sync page, and two coherent DMA pages. This trial
opens only the C67D core channel. It does not acquire or configure a SOR, open
C67E, submit a window packet, or program scanout.

The sole core packet is six single-method pairs: `SET_CONTEXT_DMA_NOTIFIER`
with handle `0x123`, `SET_NOTIFIER_CONTROL=0x1000`, zero cursor/window
interlocks, `UPDATE=1`, and `SET_NOTIFIER_CONTROL=0`. Its 12-dword PUT is
16-byte aligned. On completion or timeout, the service logs core PUT/GET, FE
channel status, exception triplet, BB block status, supervisor state, display
error event, and the four VRAM notifier words. If GET drained and the FE is
idle, it also reads the pinned instance's RAMHT slot `0x123` (offset `0x918`)
and sync descriptor (offset `0x2020`) through PRAMIN. No error path frees or
reuses the owner or DMA mappings; the service parks.

## Hardware decision gate

- Pass: notifier word 0 reaches `STATUS_FINISHED` (`bits 31:30 == 2`),
  PUT=GET=12, no FE exception, and zero VT-d faults. This proves the isolated
  C67D notifier/UPDATE path, not HDMI scanout.
- If PUT advances but GET does not, inspect FE stage and pushbuffer backing.
- If PUT=GET=12, FE idle, and notifier remains zero, compare the raw RAMHT
  entry and descriptor against expected handle `0x123`, flags `0x45`, and
  `start/limit = sync VRAM offset >> 8`. A correct binding would leave the
  downstream UPDATE/notifier behavior unresolved; capture the supervisor and
  display error bits before changing route or head methods.
- On any timeout or fault, retain all GPU-visible backing until confirmed
  teardown/reset. Do not replay the packet in that GPU epoch.

Primary references: [NVIDIA R535 `clc67d.h`](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/class/clc67d.h#L70-L125)
defines the notifier and UPDATE methods; [Nouveau v6.13
`corec37d_update`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/dispnv50/corec37d.c#L48-L73)
emits the same notified zero-interlock UPDATE, and
[`r535_dmac_bind`](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/disp/r535.c#L146-L152)
encodes the channel's RAMHT context.

## Split-arm follow-up after v219

Opt in with `diagnostic-hdmi-notifier-split-arm`. This implies the isolated
core-only trial. The first PUT is four dwords: context handle and notifier
arm. After waiting for GET=4, it records the core user-aperture context and
notifier-control registers (`0x680208`, `0x68020c`), FE state, exception
triplet, and four sync words. This readback is also retained if GET times out;
in that case the remaining methods are not submitted. If GET=4, the second
PUT is 12 dwords with zero interlocks, UPDATE, and disarm. Existing final
readbacks and retention rules apply. A first block readback showing GET=4 and
the expected FE state distinguishes pushbuffer fetch from a later
UPDATE/notifier failure. The `0x680208/0x68020c` user-aperture reads are **not**
documented method-state readbacks; their zero values in v220 do not prove
that context or notifier arm methods were ignored. NVIDIA's GA102 display
register guide documents PUT/GET at `0x680000/0x680004`, while the `0x208/0x20c`
offsets in `clc67d.h` are C67D pushbuffer method IDs.

The follow-up feature `diagnostic-hdmi-notifier-core-init` uses the same
25-method core initialization as the full HDMI path: notifier context and all
eight windows' format/usage bounds. It sends that block with PUT=52, waits
for GET=52, and records FE, exception, and sync words even if GET stalls.
Only after GET=52 does it publish the separate zero-interlock notified UPDATE
and disarm with PUT=64. It does not submit owner, route, SOR, window-channel,
or scanout methods. It retains the owner, instance, sync, and coherent pages
on timeout. This isolates the core initialization that Nouveau performs
before its first notified UPDATE from the later HDMI ownership sequence.

The v221 GET=52 snapshot showed FE `0xa20c0005`: stage 1 was
`CTX_DMA_LOOKUP` and channel state was `BUSY` even though GET had drained.
The opt-in `diagnostic-hdmi-notifier-core-idle` trial waits up to two seconds
for stage 1/2 idle, channel state idle, and no method FIFO/read/notifier
pending bits after GET=52. It records a second FE/exception/GET/notifier
snapshot and sends PUT=64 only if that gate passes. A timeout retains the
backing and leaves the UPDATE unsubmitted. The GA102 FE specification also
defines `WAIT_FOR_UPD` as a stage-1 state; if that is the stable post-init
state, an idle timeout establishes that this gate was too strict, not that
the channel failed. See [NVIDIA GA102 FE channel status](https://github.com/NVIDIA/open-gpu-doc/blob/master/manuals/ampere/ga102/dev_display_withoffset.ref.txt#L421-L470).

After v222 showed the FE did reach idle before the still-unfinished notifier
UPDATE, `diagnostic-hdmi-notifier-fe-trace` adds a bounded read-only sampler.
It takes 256 immediate FE samples after PUT=64, then one sample per notifier
poll for up to two seconds. Its fixed-size summary records first/last FE,
transition count, observed stage-1/stage-2/channel-state masks, and whether
bit 27 (`STATUS_NOTIF_WRITE_PENDING`) appeared. It also records final GET,
exception/argument/error, and display error event. A pending-notifier sighting
would direct attention to VRAM writeback; its absence would call for checking
UPDATE acceptance and display state. This sampler does not alter the packet,
ownership, or timeout retention rules.

The separate `diagnostic-hdmi-owner-fe-trace` feature enables the same FE
sampler for the full HDMI path's **first owner UPDATE**. The existing core
init, route/head setup, all-window owner packet, notifier wait, and
window/core completion gate remain unchanged. Its first FE sample is taken
immediately after the owner PUT; the summary is retained and logged even if
the owner notifier times out. This compares the first real modeset with the
isolated notifier-only trial without publishing window or final core work
after an unconfirmed owner UPDATE.
