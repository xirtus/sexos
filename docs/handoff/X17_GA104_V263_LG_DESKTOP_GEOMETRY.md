# v263 LG desktop crop

The user changed the LG HDMI input from its 16:9 setting to Just Scan while v263 displayed the same Whorl/Spindle snapshot. The full desktop then fit. That observation isolates the reported edge loss to the TV's overscan for this input and source mode. The source can keep its existing 1080p geometry. LG documents Just Scan as the mode that displays the full input picture. [LG support](https://www.lg.com/us/support/help-library/how-to-fix-a-zoomedin-picture-or-cutoff-text-on-your-lg-tv-CT10000018-20155399003922)

## Desktop and scanout

The v263 native serial SHA-256 is `a8797fbe10b94c41c1038129b629a0bb486edb8a0845e9c74157fd5bab585754`. Lines 1285 and 3463 report a 1920×1080 desktop at UI scale 1. SexDisplay copies a complete published front with matching dimensions, then sends consecutive strips. At lines 5965 and 5967, both ends report generation 12, all 1,080 rows, and hash `5849890bdbd89b3d`. Line 6111 records the staged VRAM surface at 0x2200000 with width 1920 and pitch 7680. [Snapshot producer](https://github.com/xirtus/sexos/blob/70175a17b/servers/sexdisplay/src/nvidia_snapshot.rs#L43-L68) · [Private v263 receipt](https://github.com/xirtus/sexosdotfiles/blob/b16db78/sexos/evidence/x17-ga104/2026-12-03-v263-hdmi-desktop-snapshot/manifest.json)

The serial packet rows reconstruct the complete 456-byte C67D stream (SHA-256 `4885c42503254dd1fc4de51de9064f0829f069575511c313bdea30cc39c26fb7`) and 148-byte C67E stream (`2d18b33a9c6125b38c5ddb6f5fdf3aac3ebf755f617a471bad7a8a2414ba27f9`). Both match their recorded digests. The Linux comparison uses the visible LG v4 first-modeset C67E payload [508,624) and C67D payload [852,1024) in that phase's hdmi.bin. [LG capture map](https://github.com/xirtus/sexos/blob/6dde26482/docs/handoff/data/x17_r535_ventoy_hdmi/HDMI_DISPLAY_MAP_V4_2026_12_04.md)

| Field | v263 SexOS | Visible Linux LG 1080p |
| --- | --- | --- |
| Pixel clock and refresh | 148.5 MHz, 60 Hz | Same |
| Horizontal active/front porch/sync/back porch | 1920/88/44/148, total 2200 | Same |
| Vertical active/front porch/sync/back porch | 1080/4/5/36, total 1125 | Same |
| Head viewport in/out, methods 0x204c and 0x2058 | Both 1920×1080 | Same |
| Window source origin, surface size, size in/out | (0,0), all 1920×1080 | Same |
| Window pitch | 120 units of 64 bytes | Same |
| Head output resource at 0x2004 | 0xfc000040, positive H/V sync | 0xfc00004c, negative H/V sync |

The LG probe exposed its preferred 3840×2160 mode and both 1080p60 variants, entries 20 and 21. Linux selected the negative-sync variant matching DMT 0x52. SexOS uses CTA VIC 16. The user saw the complete desktop with the existing positive-sync mode after changing the TV setting. [LG mode list and selection](https://github.com/xirtus/sexos/blob/6dde26482/docs/handoff/data/x17_r535_ventoy_hdmi/analysis/v4_probe.txt#L9-L51) · [Linux DMT timing](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/drm_edid.c#L541-L544) · [Linux CTA timing](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/drm_edid.c#L832-L837)

## HDMI AVI

SexOS line 6106 reads the active head's SF0 control as 0x201, header 0x000d0282, and payload words 0x002812e5, 0x00004010, 0, 0. The reconstructed 17-byte AVI checksum is valid. It specifies RGB, scan indication 2 (underscan), 16:9 picture aspect, active aspect equal to picture, VIC 16, default RGB quantization, and zero bar coordinates and pixel repetition. NVIDIA R535 defines the output-packet control in its display-common ABI. [OpenRM 535.113.01 output packet](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/ctrl/ctrl0073/ctrl0073specific.h#L719-L747)

Nouveau 6.13.8 also specifies underscan. Its CEA match checks mode flags, so the captured negative-sync DMT timing implies AVI VIC 0 and full RGB quantization in the public code path. The v4 recorder did not capture the AVI send buffer or SF0 registers. Both published 0x730288 RPC body hashes reproduce exactly with R535's 10-byte type-0x03 General Control packets (disable and enable). The R535 AVI implementation writes the GV100 head-indexed SF registers separately. This distinguishes the Linux source inference from the recorded SexOS AVI bytes. [Mode match](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/drm_edid.c#L4341-L4375) · [AVI and quantization](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/drm_edid.c#L7268-L7334) · [Nouveau HDMI enable](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/nouveau/dispnv50/disp.c#L817-L831) · [R535 General Control packets](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/nouveau/nvkm/engine/disp/r535.c#L510-L540) · [GV100 AVI registers](https://github.com/gregkh/linux/blob/v6.13.8/drivers/gpu/drm/nouveau/nvkm/engine/disp/gv100.c#L119-L143)
