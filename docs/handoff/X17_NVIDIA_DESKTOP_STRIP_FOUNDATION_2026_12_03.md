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
