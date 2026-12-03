# x17 v134 read-only pre-FLR function and DMA custody

Signed v134 (`21c38d2e3a2248ee13b07bafefab6711c0ffb81f85df18f94b948566371fa715`) was accepted in slot A. The one-time NVIDIA boot repeated two CE2 copies, identified RM retirement, graceful GSP unload, GPU Bus Master clear, and the kernel BAR0 post-unload read from v133. The x17 returned to the healthy normal v134 profile.

The kernel then captured three additional read-only receipts while the old DMA pool remained owned:

| Function or resource | Physical result |
| --- | --- |
| GA104 `01:00.0` | Command `0x0402` (Memory decode on, Bus Master off); Transactions Pending 0; stable BARs `0x83000000`, `0x6000000000`, `0x6200000000`; containment check true. |
| GA104 HDA sibling `01:00.1` | `10de:228b`, Command `0x0000`; PM capability `0x60`, PMCSR `0x0008`, D0; Transactions Pending false; stable BAR0 `0x84080000`. |
| VT-d domain 7 | One RTX requester; identity-mapped pool `0x50000000+0x04000000` intact; zero loans, stuck pages, faults, page-zero reads, overflows and pending faults. |

This confirms the observed **pre-FLR** state for the x17 on one graceful-unload run. The kernel has not yet checked sibling lease ownership in this diagnostic path, issued an FLR, restored BARs, invalidated a requester, or verified post-reset BAR0. The flush pointer remains `0x00525660`. All DMA and VRAM backing stay reserved; no new GPU epoch is allowed. A kernel-owned FLR path must bind these readbacks to the existing `gpu_flr_policy` and fail closed on any mismatch before mutation.

Filtered physical receipts and local-session hashes: `data/x17_v134_preflr/`.
