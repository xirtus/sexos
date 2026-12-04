# x17 GA104 display, media, and reset oracle

This capture bundle targets the x17 RTX 3070 Laptop GPU at
`0000:01:00.0` (10de:24dd), HDMI HDA sibling `0000:01:00.1`
(10de:228b), and the same powered LG input used by the SexOS 4K60 trial.
It includes a DRM atomic fixture, a host-side trace patch for Linux 6.13.8
with R535 GSP 535.113.01, a receipt collector, and a verifier. No image was
staged and no x17 boot or device change was performed.

## Evidence already available

| Gate | Physical evidence and remaining question |
| --- | --- |
| 4K link | v297 put 3840×2160 bars on the LG. v298 cleared SCDC before returning to the 1080p desktop. v299 measured about 17 ms per raster wrap with SCDC 0x20/21/40 = 03/01/4f after one second. The first native-size 4K Nouveau LG packet is already known. The open question is a 1920×1080 surface scaled by C67E and then flipped at 4K60. [Media and link receipts](../../X17_GA104_MEDIA_AND_HDMI_AUDIO_2026_12_04.md) · [Scaler gate](../../X17_GA104_4K60_DESKTOP_SCALER_GATE_2026_12_04.md) |
| Audio and hotplug | v292 was audibly confirmed. v293 routed actual app PCM through Bell's isolated RTX HDA pool and DID. Disconnect/reconnect with that route, audio retirement, and live reload have separate gates. [Media receipts](../../X17_GA104_MEDIA_AND_HDMI_AUDIO_2026_12_04.md) · [HDA custody](../../X17_GA104_LIVE_HDA_RELOAD_CUSTODY_2026_12_04.md) |
| Compute and graphics | v301 proved successful fresh golden C56F allocation. v302 proved accepted golden context promotion and C797 allocation. v303 proved separate child C56F allocation and a quiet CHRAM guard. These receipts stop before child BIND/SCHEDULE and GPU execution. The display and codec capture is independent of that work. [v301](../../X17_GA104_V301_FRESH_GR_CHANNEL_2026_12_04.md) · [v302](../../X17_GA104_V302_GOLDEN_PROMOTION_2026_12_04.md) · [v303](../../X17_GA104_V303_CHILD_CHANNEL_2026_12_04.md) |
| Reset | v134 sampled retained headless pre-FLR backing and both PCI functions. v146 proved headless A → B → A GPU ELF replacement with orderly unload, FLR, VT-d reattachment and per-epoch CE2 fences. v233 found WPR2_HI still armed after a crash followed by a confirmed cold transition. Live Bell retains the foreign HDA capability even after PCM close. [v134](../../X17_GA104_V134_PREFLR_CUSTODY_2026_12_02.md) · [v146](../../X17_GA104_V146_ELF_SWAP_HARDWARE_2026_12_03.md) · [Reload boundary](../../X17_GA104_RELOAD_BOUNDARY_2026_12_04.md) |

## Profile selection

| Profile | Inputs | Output and stop condition |
| --- | --- | --- |
| `display` | New instrumented Nouveau boot, exclusive DRM card from a text/remote console, powered LG on its selected input. Optional known HDMI PCM and controlled cable disconnect/reconnect. | Connected idle, one scaled atomic modeset, one A→B flip, optional CRC and audio/HPD observations, then atomic disable. A rejected TEST_ONLY or missing powered EDID is an incomplete run. |
| `media-nouveau` | Pinned Nouveau boot and GA104's DRM render node. Can follow display in the same boot. | FFmpeg compilation inventory and hardware-specific VA-API profile/entrypoint query. The pinned route has no validated GA104 codec workload. Capture the query outcome as interface evidence. |
| `media-proprietary` | Separate boot with matching NVIDIA kernel driver and userspace 535.113.01 on this card, including CUDA/CUVID/NVENC libraries, the SDK capability fixture, and codec-enabled FFmpeg. | Forced H.264 NVENC for eight known frames, then forced CUVID/NVDEC of the resulting bitstream. Retain exact commands, logs, YUV, stream and eight frame hashes. Success establishes this tuple of backend, format and geometry. |
| `observe-reset` | Separate headless instrumented Nouveau boot with HDA sibling unbound, no display/media client, external console, and an independently qualified reset owner. | Bracket one externally controlled graceful retirement and optional native PCIe FLR. Save pre/post GPU/HDA config, WPR2 and reset trace. The collector does not issue unload, PCI writes, FLR, rebind or recovery. |

The existing proprietary Void 595 boot can exercise the physical display
and proprietary codec APIs, but its receipt is a different driver
reference. Preserve it and the working Ventoy ISOs. Building a new
instrumented boot, changing module binding/signature policy, testing FLR
or provoking a crash requires its own controlled profile. Never run
reset concurrently with Bell-style HDA ownership, active KMS, GPU console
or media clients. A cold platform transition is a separate experiment.

## Build and start the pinned profile

1. Clone the accepted Void/Ventoy build profile under a new image name.
   Use Linux 6.13.8, the already qualified v5 RPC recorder and GSP firmware
   package, then add `trace-v6.13.8.patch`. Enable tracefs/tracing and debugfs
   in the kernel. Build the instrumented kernel as well as Nouveau for
   the PCI witness. Preserve build command, kernel config, Linux source
   commit, package/firmware hashes and loaded module signature/vermagic
   in the normal [follow-on build manifest](../x17_r535_follow_on_harness/README.md).
   The accepted baseline predates these probes. [Known working v7r3 identity](../x17_r535_ventoy_v7/HARDWARE_RESULT_A8966226_2026_12_03.md)
2. Set `trace_clock=mono trace_buf_size=512K` on the diagnostic kernel
   command line and enable `nouveau.r535_boot_capture=1`. Keep the trace
   ring active from before Nouveau probe. Disable other ftrace workloads
   and avoid boot splash or compositor modesets on the RTX. Save the
   startup trace without clearing it. The existing v5 ring has 64 KiB
   total and exports its own dropped/truncated counts. If it saturates,
   preserve the result. A later bounded phase-specific capture can
   collect missing RPCs without conflating display and reset steps.
3. On Linux, compile the fixture from this directory. Resolve the DRM
   connector, CRTC and unused primary plane IDs from `modetest -M nouveau
   -c -p` on the x17. Resolve the LG PCM from `aplay -l` and the matching
   ELD. Record the LG EDID SHA-256 from the private powered-idle baseline.
   Mark the display source visibly if the LG UI reports only fps rather
   than active resolution. The parser then leaves 4K60 physical
   confirmation open.

```sh
cc -std=c11 -O2 -Wall -Wextra -Werror scaled_flip.c -o scaled_flip \
   $(pkg-config --cflags --libs libdrm)
```

Create unique private out directories. The displayed variable names are
operator-supplied because the DRM object numbers and ALSA indexes belong
to the current boot. Omit `--pcm`, `--crc` or `--hotplug` when the
corresponding observation is unavailable. Use the actual installed
GA104 firmware filename, which can be a symlink to the shared GA102 image.

```sh
python3 capture.py --out "$private_display_receipt" display \
  --firmware "$ga104_firmware" --fixture ./scaled_flip --card "$drm_card" \
  --connector "$hdmi_name" --connector-id "$hdmi_id" \
  --crtc "$crtc_id" --plane "$plane_id" --edid-sha256 "$lg_edid_sha256" \
  --pcm "$lg_hw_pcm" --crc --hotplug
python3 verify.py "$private_display_receipt" > "$private_display_report"

python3 capture.py --out "$private_nouveau_media_receipt" media-nouveau \
  --firmware "$ga104_firmware" --render "$ga104_render_node"
cc -std=c11 -O2 -Wall -Wextra -Werror codec_caps.c -o codec_caps \
   $(pkg-config --cflags ffnvcodec) -ldl
python3 capture.py --out "$private_proprietary_media_receipt" media-proprietary --caps ./codec_caps
python3 capture.py --out "$private_headless_receipt" observe-reset \
  --firmware "$ga104_firmware"
```

For the proprietary fixture, a pinned FFmpeg build with
nv-codec-headers `n12.1.14.0` is a compatible starting point for this
driver generation. Record the exact FFmpeg binary and configuration,
the NVIDIA library package hashes, and the checked driver version. The
FFmpeg listing alone advertises compiled codecs. The explicit
`h264_nvenc`/ `h264_cuvid` pair can only pass if both hardware operations
produce the eight captured frames. The pinned `codec_caps` companion records supported decode chroma/depth,
NVDEC engine count, resolution/format bounds, and available NVENC codec
GUIDs, resolution bounds and 10-bit capability. It uses `cuvidGetDecoderCaps`,
`NvEncGetEncodeGUIDs`, and `NvEncGetEncodeCaps` on the same GPU.
[NVIDIA FFmpeg guide](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/ffmpeg-with-nvidia-gpu/index.html) ·
[FFmpeg codec header pin](https://github.com/FFmpeg/nv-codec-headers/tree/n12.1.14.0)

## Read the result

**Display.** `scaled_flip` allocates two distinct 1920×1080 linear
XRGB8888 buffers and selects the EDID-advertised 3840×2160p60 mode at
594 MHz. It test-commits source and destination rectangles, submits the
orange framebuffer, waits for its DRM page-flip event, and switches only
`FB_ID` to the blue buffer. It records the exact KMS IDs, mode timing,
pitches, and both flip events. The first visible response requires
the orange image and a sink-reported 3840×2160 at 60 Hz. The second requires
the blue image. The optional DRM CRTC CRC fixture samples three stable
frames per pattern after the page-flip event. That CRC is an on-GPU
observation. An LG photo or video and the monitor's timing readout remain
the physical record.

The trace preserves C67D/C67E channel class and instance, monotonically
numbered publications, exact pre-PUT dwords (including ring wrap/JMP), PUT
target, and GET sampled before publication. Kernel wait probes record the
four raw notifier words and the success/timeout result at C67D
`FINISHED` and window `BEGUN` waits. They don't sample FE exceptions or
prove a window FINISHED state. The verifier compares the first C67D
viewport and C67E owner, format geometry, pitch, fresh image offset on
the second update, and any `0x2a8` writes. A successful first/second
fixture with no scaler method in the captured probe and commits is
evidence for this driver using the hardware's existing scaler state.
The active tap count, coefficient RAM and default programming source
remain open. Test-only acceptance, GET advance, notifier status, CRC and
visible pixels are distinct observations. [Pinned C67E producer](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/nouveau/dispnv50/wndwc67e.c) ·
[R535 C67E fields](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/class/clc67e.h)

**Audio and HPD.** Use only the numeric `hw:CARD,DEV` bound to the x17
HDA sibling. The receipt includes the deterministic 1.5 s 48 kHz stereo
tone, explicit ALSA command and negotiated parameters, ELD capture,
observed audible result, and Nouveau HDMI enable/mute call observations.
A successful playback exit and present/valid ELD are separate from the
human audio check. The optional connector test performs one
disconnect/reconnect after playback, retaining DRM status, private EDID
and ELD snapshots, and raw GSP HPD masks. Matching masks plus renewed
EDID qualify HPD recovery. Blue resuming is a separately recorded
physical result. Because the fixture keeps the same DRM state and makes
no third modeset, absent automatic image resume only describes that run.
The saved v5 RPC ring can be decoded with the
[existing RPC decoder](../x17_r535_ventoy_v5/decode.py).
Correlate its monotonic timestamps, exact output/head, raw RM commands
and replies with the phase trace. Require zero dropped/truncated RPC
records before using payload absence as evidence.
[Pinned R535 HDMI/HDA/HPD producer](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/nouveau/nvkm/engine/disp/r535.c)

**Reset.** The observer does not prepare a machine for reset. Before
starting the trace, the operator must separate GPU device ownership from
display/HDA clients and arrange independently reviewed custody and
fallback. Run only the already qualified headless retirement procedure
in a second console. The observer stores its external command receipt ID
and independent pre/post PCI observations. Preserve the external exact
command/exit and before-FLR ownership, D0, Bus Master, stable BAR and
IOMMU/VT-d records with the capture. If there is no safe owner or no native
FLR method, stop after passive unload observation. A genuine Linux
`pcie_flr()` trace records whether pending transactions cleared,
the trigger write's result, and readiness return. The verifier requires
successful `UNLOADING_GUEST_DRIVER`, the existing mailbox poll and
FWSEC_SB, nonzero pre-unload WPR2_HI turning zero, and successful
booter return before attributing a following native FLR to that unload.
Linux’s `r535_gsp_fini()` warns on some lower-layer errors and can
return zero anyway. A same-boot FLR witness is distinct from BAR restore,
IOMMU detach/reattach, new GSP-ready epoch and readback fence qualification.
[Pinned GSP fini](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/nouveau/nvkm/subdev/gsp/r535.c) ·
[Pinned PCI FLR implementation](https://github.com/gregkh/linux/blob/v6.13.8/drivers/pci/pci.c)

## Raw artifacts and verification

The collector hashes the fixture, scripts/patch identity, in-use module
file, installed firmware candidates and all files in the receipt.
Raw evidence shares one Linux boot ID, monotonic phase markers and
channel instance. Per-CPU trace drop, overrun and commit-overrun
counters must stay zero from boot through the frozen export. The parser
requires complete sequence/dword spans and checks manifest membership as
well as hashes. A kernel module file and staged firmware hash are build
provenance. They do not independently identify the bytes resident in a
running Falcon. Inspect `dmesg.log` for GSP/DRM/DMAR errors, the boot
configuration, and module loading/signature corroboration.

Export via the existing Ventoy identity checks (physical PARTUUID
`a1f12885-01`, UUID `4E21-0000`, label `Ventoy`, type exFAT and USB
parent). Use a unique receipt directory, copy the raw capture and
verify `sha256sum -c SHA256SUMS` both on the receiving medium and after
local retrieval. Keep raw EDID/ELD, RPC bodies and unique GPU identifiers
private. Public summaries can use digests, counts and selected decoded
fields. [Accepted Ventoy checks and receipt](../x17_r535_ventoy_v7/auto-v7r3.sh)

Host verification uses `python3 -m unittest -v` from this directory.
The pinned patch dry-applies to pristine Linux 6.13.8 and after the
existing v5 RPC patch. Both x86_64 Linux fixtures built with
`-std=c11 -O2 -Wall -Wextra -Werror` against libdrm and reached its
argument check without GPU access. Patch build/run on the target kernel,
physical KMS, HDA, HPD, hardware codecs and reset are x17 validation.

## Remaining opaque GSP internals

- Display owner/RAMHT selection and private per-head/channel state,
  C67E scaler tap defaults or coefficient selection when the stream
  leaves 0x2a8 untouched, FE internal transitions and precise notifier
  timing outside the sampled host waits.
- HDMI link training, SCDC state-machine sequencing and retry choices,
  selected SOR/PHY state outside exported inputs/readbacks, GSP's internal
  ELD-to-audio packet routing, mute timing and HPD debounce/retrain policy.
- NVDEC/NVENC scheduler and engine context creation, firmware commands,
  video memory/privileged mappings, and precise engine completion/recovery.
  API caps and an eight-frame fixture only expose the driver boundary.
- The GSP/RM internal drain during `UNLOADING_GUEST_DRIVER`, exact per-engine
  outstanding work and DMA stop order, FWSEC/SEC2 private WPR execution,
  reset-domain effects, and recovery when the former GSP owner has died.
  WPR2 zero and PCI result do not qualify SexOS DMA-pool reuse. That remains
  tied to the kernel-owned PCI/HDA/VT-d custody and fresh-epoch gates.
