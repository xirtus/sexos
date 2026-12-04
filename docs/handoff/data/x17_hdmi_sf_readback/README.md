# LG "Just Scan: Auto" crops SexOS: read-only infoframe comparison

Host analysis and a read-only tool (2026-12-04). Nothing here changes the
driver, the TV, a boot image or the x17.

## Lead to check first, from logs that already exist

SexOS stages a correct AVI infoframe, but the two hardware indicators that
it is actually on the wire were both negative the last time they were
reported (v239/v240 in `X17_GA104_V208_HDMI_SCANOUT_2026_12_03.md`):

| Register | Logged value | Decode |
|---|---|---|
| `NV_PDISP_SF_HDMI_CTRL(0)` `0x6165c0` | `0x01020038` | exactly the reset value: `REKEY=0x38`, `MAX_AC_PACKET=2`, `AUDIO=EN`, **`ENABLE(bit 30)=NO`** |
| `NV_PDISP_SF_HDMI_AVI_INFOFRAME_CTRL(0)` `0x6f0000` | `0x201` | `ENABLE=1`, `CHKSUM_HW=1` |
| `NV_PDISP_SF_HDMI_AVI_INFOFRAME_STATUS(0)` `0x6f0004` | bit 0 clear | `SENT=WAITING`, never `DONE` |

`NV_PDISP_SF_HDMI_CTRL_ENABLE` is the only HDMI-mode enable in the GA102
display manual. If it is still clear in v263, the SOR is sending DVI-style
TMDS with no data islands, so the TV receives **no infoframes at all**: no
scan information, no VIC, no quantisation range, and no audio. A TV in
"Auto" then falls back to its default for a 1080p video timing, which is
overscan. That would also explain why changing fields inside the AVI would
make no difference.

The v263 note quotes SF0 control, header and payload from serial line 6106
but leaves out the two fields that decide this. They are on the same and
the previous log line:

    phase=post_health_hdmi head=0 avi_status=… avi_sent_done=…
    phase=post_health_avi_sf0 … hdmi_ctrl=…

Decode them with the tool (words in log order):

    python3 sf_hdmi_dump.py decode <ctrl> <status> <header> <p0> <p1> <p2> <p3> <hdmi_ctrl>

Limit of this lead: that Linux under R535 shows `ENABLE=1` on this register
is **UNOBSERVED**. Non-RM Nouveau sets it itself (`gv100_sor_hdmi_ctrl`
writes `0x40000000 | max_ac_packet << 16 | rekey`, which is `0x40060038`
for this mode). Under R535 Nouveau only sends
`NV0073_CTRL_CMD_SPECIFIC_SET_HDMI_ENABLE` and RM is expected to set the
bit. The live capture below settles it.

## Independent decode of the SexOS AVI

`82 02 0d e5 | 12 28 00 10 40 00 …`, checksum valid.

| Field | SexOS v263 | Linux on this LG (source inference) |
|---|---|---|
| Scan information S | 2, underscan | 2, underscan |
| Colour space Y | RGB | RGB |
| Picture aspect M | 16:9 | none |
| Active aspect R | 8, same as picture | 8 |
| IT content ITC / CN | 0 / 0 | 0 / 0 |
| RGB range Q | 0, default | 2, full |
| VIC | 16 | 0 |
| YQ | 1 | 1 |

The Linux column follows from the probe log: it selected mode entry 20,
`flags=0xa` (negative H and V sync). `drm_match_cea_mode` compares flags,
so that mode is not VIC 16 and `drm_hdmi_avi_infoframe_from_display_mode`
sends VIC 0 with no aspect; Nouveau requests full range, which is the
default for a non-CTA mode. The Linux bytes themselves were never
captured: R535 Nouveau writes the AVI straight to the SF registers
(`gv100_sor_hdmi_infoframe_avi`), not through an RPC.

So if the AVI *is* on the wire, the smallest differences are VIC 16 versus
0, then Q, then M. Both sides already say underscan, so S cannot be the
cause. Whether this LG's Auto keys on VIC is **UNOBSERVED**.

## Read-only capture for the next working Linux R535 HDMI boot

Run as root on the Linux side while the picture is visible on the LG, once
per mode of interest (the 4K desktop, then the 1080p modeset):

    python3 sf_hdmi_dump.py live --bdf 0000:01:00.0 --out sf-<phase>.json

What it records, for heads 0 to 3:

- `SF_HDMI_CTRL` (enable, rekey, max AC packet).
- AVI, generic and vendor infoframe control, status (`SENT`), header and
  payload words, decoded octets and AVI fields with checksum check.
- ACR control, GCP control, status and AVMute sub-packet.
- Kernel, command line and bound driver.
- Per HDMI connector: status and three EDID-derived booleans (QS, HDMI
  VSDB, HF-VSDB) plus the EDID SHA-256. Raw EDID is not copied.
- `/sys/kernel/debug/dri/*/state` verbatim, which names the active mode
  and its sync flags (`UNOBSERVED` if debugfs is not mounted).

Safety: the tool opens `resource0` `O_RDONLY` and maps it `PROT_READ`; it
cannot write a register. All registers it reads are plain RW or R status
registers with no read side effects in the manual. It needs the sysfs
resource file to be mappable, which a locked-down (Secure Boot) kernel
refuses; in that case it fails without touching the GPU and the gap is the
whole SF block.

Gaps it cannot close: what the sink does with the packets, the LG Auto
policy, and anything RM decides inside the firmware.

## Sources

- NVIDIA open-gpu-doc `ampere/ga102/dev_display_withoffset.ref.txt`:
  `NV_PDISP_SF_HDMI_CTRL`, `NV_PDISP_SF_HDMI_AVI_INFOFRAME_*`,
  `NV_PDISP_SF_HDMI_GCP_*`, `NV_PDISP_SF_HDMI_VSI_*`.
- Linux v6.13 `nvkm/engine/disp/gv100.c` (`gv100_sor_hdmi_ctrl`,
  `gv100_sor_hdmi_infoframe_avi`), `nvkm/engine/disp/r535.c`
  (`r535_sor_hdmi_ctrl`, `r535_sor_hdmi`), `nvkm/engine/disp/hdmi.c`
  (`pack_hdmi_infoframe`), `dispnv50/disp.c` (`nv50_hdmi_enable`),
  `drm_edid.c` (`drm_match_cea_mode`,
  `drm_hdmi_avi_infoframe_from_display_mode`,
  `drm_hdmi_avi_infoframe_quant_range`).
- LG probe log `x17_r535_ventoy_hdmi/analysis/v4_probe.txt`.
