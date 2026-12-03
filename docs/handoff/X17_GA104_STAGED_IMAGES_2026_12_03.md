# x17 GA104 staged diagnostic images — 2026-12-03

The current fresh compute images and physical prerequisite order are in the
[fresh compute ladder](X17_GA104_FRESH_COMPUTE_LADDER_2026_12_03.md).
The images below are historical.

v166, v167 and v168 are retained for provenance. The rebuilt signed v169,
v170 and v171 images superseded them; see
[integration images](X17_GA104_INTEGRATION_IMAGES_2026_12_03.md).

These signed images are staged locally and have **not** run on the x17. QEMU
proved the default firmware-framebuffer fallback, signature and ELF gates; it
cannot validate the GA104 diagnostic paths. The x17 remains in Void for the
R535 v8 raw export and same-boot function 103 allocation and function 10 FREE
capture. Do not infer a golden VAS root from matching client or handle values
across boots.

| Image | Source commit | SHA-256 | Physical gate |
| --- | --- | --- | --- |
| v166 fresh golden VAS | `7f6ebed86dd96696a355eb9463f245345ba5879c` | `a169fc1346767e0cb3cf8d938ed4289b184205cb9e54730c66d7f1eda3f46994` | Confirm 132 owned VRAM pages before/after `COPY_SERVER_RESERVED_PDES`, correlated RM replies, raw PD1 slot and clean VT-d. No channel or doorbell. |
| v167 CE2 same-channel | `6a7743688a3e7b4aeba47db6fc64d3afcb9bdb3d` | `81b7300f3aaa402a0a290ee8b443d49db23cd0819c9ca4b7164a7817ec3e58d0` | Two packets on each CE2 channel, distinct fences, raw ring entries, `GP_GET=GP_PUT`, guard bytes and clean retirement. |
| v168 crash-survivor bracket | `c208f542f875e004d9ec46ad684cfdbc2874efc4` | `7c22e5dadb48684d8129089f57e4cb133a4137ccd4b8b0cba577580f579ac02a` | Read-only HDA/DMA custody before and after post-wake BAR0; retain old DMA regardless of result. This image keeps the signed v152 GPU service. |

Local signed bundles and detailed QEMU receipts are under
`/tmp/sexos-handoff-20261130/x17-v166-gr-golden-fresh-vas/`,
`x17-v167-ce2-same-channel/` and `x17-v168-crash-survivor-bracket/` in the
same parent directory. Recheck each image SHA and signature before a physical
install. v165 and v164 are superseded for plain serial/hardware receipts:
their long records could hide decisive fields in Spindle's display path.

The first evidence gate remains the unmodified v8 `boot.bin` from PR #1024,
then a separate capture that contains the allocation chain, FREE boundaries,
reserved-PDE control and golden promotion in **one raw recording**. The offline
correlator is on `codex/ga104-r535-alloc-correlator` at `670e920e6` and
returns `ambiguous` if two roots remain in one live VAS generation or the
lifecycle evidence is insufficient. After the x17 returns to
SexOS, run each diagnostic on its own qualified GPU epoch and preserve full
raw serial, signed-image identity and VT-d fault counters. None of these
receipts alone proves compute, graphics, HDMI or crash recovery.
