# HDMI connection check after stable EDID

The x17 v110 baseline had no powered HDMI sink: VBIOS path 3, connector 2,
HPD pin 27, RM display ID `0x1000`, raw HPD deasserted, RM disconnected, and
no EDID. The existing inventory correlates that route to RM, queries
`GET_CONNECT_STATE`, then accepts only two identical complete `GET_EDID_V2`
replies. A sink could disconnect after those EDID reads while RM still returns
cached bytes. This change samples `GET_CONNECT_STATE` once more before the
inventory admits the monitor or prepares a mode. A disconnected reply
returns `None`; the caller stops with its existing disconnected-during-EDID
error. No SOR assignment, display-channel allocation, scanout update, or HDMI
transmission is involved.

NVIDIA R535 defines `NV0073_CTRL_CMD_SYSTEM_GET_CONNECT_STATE` (`0x730122`)
as a presence query returning the connected subset of the requested display
mask. The new query uses SexOS's existing correlated control codec and its
default detection flags. The simulator now disconnects after the second EDID
reply and verifies that the inventory rejects the stale sink. This narrows
the race at admission; it cannot prove the sink remains connected later.

The existing display code already covers DCB/RM route correlation, read-only
active display and SOR inventory, dual EDID equality, mode selection, and
offline C67D/C67E method staging. The unresolved x17 evidence remains the
powered monitor's HPD transition, raw EDID and DFP capabilities, a trustworthy
SOR ownership snapshot under GSP-RM, exclusive scanout VRAM, completed
display-channel update and visible pixels. The v110/v130 armed SOR words have
invalid owner bits; this change does not reinterpret or bypass that gate.

Hardware gate: with a powered monitor on the physical x17 HDMI port, capture
HPD, RM route/connection before and after EDID, both raw EDID replies, DFP
capabilities, selected mode, active head/SOR map and zero fault counters in
one GPU epoch. Compare the raw EDID and mode with working R535 Nouveau.
Keep scanout disabled until SOR ownership and VRAM custody are verified.

Sources: [NVIDIA 535 GET_CONNECT_STATE ABI](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/ctrl/ctrl0073/ctrl0073system.h),
[Nouveau R535 display path](https://github.com/torvalds/linux/blob/v6.13/drivers/gpu/drm/nouveau/nvkm/engine/disp/r535.c),
[x17 v110 detached receipt](X17_GA104_V110_HDMI_DETACHED_2026_12_01.md),
[x17 v130 SOR timing](X17_GA104_V130_SOR_TIMING_2026_12_02.md).
