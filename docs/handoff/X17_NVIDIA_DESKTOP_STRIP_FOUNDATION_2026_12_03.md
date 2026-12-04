# NVIDIA desktop strip foundation (host only)

The v238 HDMI diagnostic proved a qualified 1920×1080 signal with advancing
scanlines and eight VRAM bars staged, but the ONN monitor showed a solid purple
frame. It has not proved visible bars, a desktop image, live flips, or hotplug
recovery. This patch adds only the BOOT CPU handoff from PD1 Display to PD53
NVIDIA, with a separate reverse-direction acknowledgment page. It does not
enable the handoff in either service or change v238.

The pixel bank is 256 KiB and holds at most 32 rows of 1920 XRGB pixels. PD1 has write rights and PD53 read rights. The 4 KiB acknowledgment page reverses those rights. Both grants exclude `DMA_ADDRESS`. The producer cannot overwrite a strip until its sequence is acknowledged; the consumer acknowledges only after copying a complete, validated strip into caller-owned CPU memory. A stalled consumer therefore stalls mirroring without touching the Intel primary display. No GPU mapping is released on uncertainty.

Next service change: after `preparation.commit()` succeeds in `sexdisplay`, copy a static frame in 32-row strips from the published front buffer, maintaining frame generation and waiting or dropping on backpressure. In `sexgpu-nv`, copy each strip into its own registered VT-d staging and then use a verified CE2 or bounded CPU VRAM update path. Verify the GPU fence and VRAM checksum before a C67D/C67E update/flip. First physical acceptance is one visible static desktop snapshot while Intel remains responsive; only then add damage rows, double buffering, vblank, and hotplug. The opt-in `diagnostic-hdmi-r535-second-stage-parity` must stay opt-in until visible bars, headless CE2 regression, default-profile Intel regression, and reset/rollback are separately proven. Promotion should route the NVIDIA entry through a narrow, disable-on-fault mirror path, leaving the ordinary Intel profile and headless CE2 state unchanged.

## Ordered VRAM staging primitive

`DisplayVram::stage_scanout_desktop_strip` now stages a static 1920×1080
snapshot in 32-row chunks (24 rows in the last chunk) before RAMHT/channel
binding. It consumes only a caller-owned CPU copy, forces opaque alpha for the
R535 C67E A8R8G8B8 format, and rejects missing, reordered, mixed-generation,
or duplicate strips. A clean partial generation can be discarded and restaged
from row zero when PD1 publishes a newer frame. A failed PRAMIN readback leaves
the surface unbindable until GPU-epoch teardown. The completed generation is
exposed separately from the diagnostic bars. No service calls this method yet,
so it changes no x17 behavior.

The remaining service gate is a **coherent snapshot**: PD1 must publish strips
from one successfully published frame generation, and PD53 must collect all 34
strips before binding the image. If PD1 publishes a newer generation before
completion, PD53 must discard and restart the unpublished surface. The
existing 256 KiB handoff cannot hold a full 8 MiB frame at once. After the
first visible snapshot, use the qualified CE2 copy path and double buffering
for speed and tear-free updates; the guarded PRAMIN path is a static bring-up
tool, not the intended steady-state compositor.

## Opt-in static snapshot trial

`sexdisplay` feature `diagnostic-nvidia-desktop-snapshot` copies one 32-row
strip per display loop from the successfully published 1920×1080 front frame.
It never waits for PD53, and a changed generation restarts at row zero.
`sexgpu-nv` feature `diagnostic-hdmi-desktop-snapshot` consumes the CPU bank,
stages only one ordered generation into owned VRAM before RAMHT and channel
binding, and requires a complete image before binding. It gives the producer
five seconds, then discards a clean partial generation and stages the known
opaque bars. A PRAMIN failure retains the allocation and stops. Both services
must be built with these opt-in features in one signed image; neither feature
is present in v240. The first hardware gate is an intact desktop snapshot on
the ONN monitor while Intel stays responsive, followed by a headless CE2
regression and ordinary-profile boot check.

## One-shot desktop diagnostic after v261

v261 displayed the two bar patterns on the LG twice. Its native trace shows a committed 1920×1080 PD1 front with 7680-byte pitch. The signed image still contains the older 2,722,088-byte kernel, SHA-256 `1858c9e94457b80b8e0cb1f1b742429e96ddaeb76b7d79b4d5dd23ffceb7e9cd`. Its ELF lacks the desktop-strip BOOT initializer markers. The native trace records screen-share grants followed by other services’ grants and contains zero records for `0x440a` or `0x440b`. A service-only overlay cannot open these two grants. [v261 display receipt](X17_GA104_V208_HDMI_SCANOUT_2026_12_03.md#v261-owned-identity-luts-colored-hdmi-bars-repeated)

The desktop trial uses three components:

| Component | Configuration and behavior |
| --- | --- |
| Kernel | Build the kernel with `diagnostic-nvidia-desktop-snapshot` and the x17 GPU profile. When PD1 and PD53 exist, BOOT grants PD1 write/PD53 read on region `0x440a` and the reverse rights on ack region `0x440b`. Both grants are CPU-only. BOOT also grants only PD1 a private frame in slot 1018, region `0x440c`. |
| `sexdisplay` | Enable `diagnostic-nvidia-desktop-snapshot`. When PD53 requests a snapshot, PD1 copies one successfully published packed front into its private BOOT frame (8,294,400 bytes). It sends 34 acknowledged strips from that copy as the ordinary compositor continues repainting. |
| `sexgpu-nv` | Enable `diagnostic-hdmi-desktop-snapshot`. It includes the v261 identity LUT path. A private 245,760-byte BSS strip fits independently of the 64 KiB service heap. Every page passes PRAMIN readback before the single surface is bound. A missing grant, timeout, invalid stream or failed VRAM readback stops the trial. After commit, the driver holds that desktop image, its LUTs and channel allocations. |

The primary display records `[display.nvidia.snapshot] generation=… rows=1080 argb_fnv64=…`. PD53 independently hashes the opaque ARGB pixels it staged, logs the generation and hash, and emits `phase=desktop_committed` with the image address and sampled pipeline CRC. Matching generation/hash, live CRC records and the LG displaying that real desktop are the hardware acceptance evidence. A copied candidate frame is static. Subsequent Intel activity remains local to the primary display.

Host checks transferred the entire desktop while the original front was overwritten between strips. They also exercised grant permissions, backpressure, generation order, opaque pixel conversion and PRAMIN readback. Both opt-in services built as x86-64 static PIE and the kernel built with `diagnostic-gpu-elf-swap,diagnostic-nvidia-desktop-snapshot`. PD1 already used 2,040 of its 2,048 supervised writable ELF pages in the v243 reference. Keeping the extra frame outside the ELF preserves the restart limit. Desktop hardware results are pending.

An x86-64 QEMU boot exercised the rebuilt kernel and both services. The scratch configuration selected the NVIDIA entry and omitted its external `NVGSP.PAK` because the VM had no NVIDIA hardware. BOOT logged all four strip/ack grants and the extra PD1-only frame (`slot=1018 region=17420 bytes=8294400 rights=7 peer=0`). PD1 registered 2,040 writable restart pages, PD53 registered 385, and the producer opened its CPU handoff. The primary display emitted heartbeats at ticks 6,002 and 12,008. Frame transfer and VRAM staging were exercised in host tests. The VM provided no physical HDMI or NVIDIA pixel evidence.

## Bounded desktop refresh after v263

The refresh feature requests a second real image after A reaches the active HDMI head. PD53 owns two disjoint 1920×1080 VRAM allocations. It accepts 34 acknowledged strips into A at `0x2200000`, submits A, and writes B at `0x4200000` only while B has never been submitted. Both extents remain pinned through completion or failure. Every staged page is read back. B's completed state rejects subsequent writes.

Keep the v263 kernel, BOOT grants, and `sexdisplay/diagnostic-nvidia-desktop-snapshot`. Rebuild both services with `sexgpu-nv/diagnostic-hdmi-desktop-refresh`. The feature implies the original snapshot and identity LUT features. The v265 hardware build omitted the optional `diagnostic-hdmi-r535-owner-exact-cursor` packing comparator, matching the previously visible v263 packet lengths. The single-refresh request uses reverse-bank word 1 transitions 0→1→2. Existing one-shot consumers only request 1.

PD1 samples its published front and the last successfully shown Intel cursor plane together in its display loop. A software cursor already lives in the primary pixels. A visible hardware cursor adds its opaque sprite to the private frozen copy, clipped to the output. A plane move can produce fresh pixels at the same desktop generation. The producer waits for new damage or a changed plane pose, checks the final pixel hash against A, then sends the frozen B while the primary continues. The PD1 receipt gives the staged hash and optional Intel plane position/scale. Each side independently hashes the opaque pixels. PD53 waits at most 5,000 ticks without progress.

After B is staged, PD53 arms the finite CRC notifier and captures A, checks HPD, EDID and window FE state, then appends the v262 C67E non-tearing window UPDATE at PUT 37→62 with notifier 0x70. It requires a newer record with a different SOR output CRC, accepted window notification, and a clean FE/context before recording `phase=desktop_refresh`. B then remains static. Starting CRC after staging preserves the bounded 128-entry sampling window. Window GET/BEGUN does not authorize writing A again. Repeated flips require an old-buffer retirement fence, command-page wrap/free-space accounting, and a CRC context termination/rearm policy when CRC diagnostics remain enabled. [R535 C67E class](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/class/clc67e.h#L281-L288), [Nouveau window presentation](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/nouveau/dispnv50/wndwc37e.c#L160-L174), [Nouveau CRC context handling](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/nouveau/dispnv50/crc.c)

A shared extended desktop needs independent output rectangles and render fronts under one global Shell pointer, focus and drag owner. SexDisplay currently owns one `FRAME_OUTPUT` store. Silk Shell's `clamp_position`, `send_cursor_checked` and relative pointer motion clamp against one desktop. Introduce output placement and global-to-output clipping at scene render, hit-test and cursor presentation. A straddling window needs both outputs to receive damage from the same scene. The present strip bank carries output-local pixels, so the GA104 side can accept the HDMI-specific front once PD1 renders one. LG Just Scan fixed the v263 edge crop.

Host validation passed 149 NVIDIA library tests with identity LUT support, all 62 default boot simulations, five producer/protocol tests and four grant/protocol tests, plus the display frame-output gate. Running the boot simulations with the 1080p diagnostic forced reproduces two fixture failures on the unmodified v263 parent and this branch. Both fixtures request 720p/head1, outside that diagnostic's admitted 1080p/head0. The unsigned QEMU boot loaded the v263 kernel and rebuilt services, granted the banks and private frame, and reported 2,040 PD1 and 385 PD53 restart pages. QEMU exercises startup and CPU grants. Actual B scanout, latency, sustained pointer tracking and cross-display interaction remain UNOBSERVED.
