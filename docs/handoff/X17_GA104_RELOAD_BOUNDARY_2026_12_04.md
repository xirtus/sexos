# GA104 reload boundary after the 4K60 and HDMI-audio bring-up

## What the x17 has proved

Signed v146 completed an A → B → A `sexgpu-nv` ELF swap on one boot. Each
epoch booted R535 GSP-RM, verified two CE2 VRAM copies and fences, retired
its objects, unloaded GSP, performed qualified FLR and VT-d reattachment,
then admitted the next ELF. The proof is limited to the headless diagnostic
and its fixed BOOT DMA pool. See `X17_GA104_V146_ELF_SWAP_HARDWARE_2026_12_03.md`.

The current HDMI display and persistent Bell audio route were added later.
The v262 A → B → A receipt is an **image flip within one GPU epoch**, not an
ELF replacement. It does not extend v146's reload proof to live display or
audio.

Signed v233 deliberately killed PD53 after two verified copies. The kernel
quarantined its 64 MiB DMA pool and cleared Bus Master on both NVIDIA PCI
functions. After a confirmed ACPI cold cut/wake, WPR2_HI was still `0xe00`.
The old pool stayed mapped and `dma_reusable=0`. See
`X17_GA104_V233_SURVIVOR_2026_12_03.md`. A cold power transition therefore
cannot presently admit a replacement after an ungraceful exit.

## Change in this branch

`reload::unload` now takes a stable, guarded WPR2 LO/HI pair **after**
`close_device_and_unload` and before returning its unload receipt. The
existing helper checks two consecutive bounds reads and `PMC_BOOT_0` against
the expected GA104 identity. A nonzero HI or unstable/unavailable BAR0 read
stops the reload while the old DMA pool remains retained. Its new
`phase=post_unload_wpr2` record includes both bounds, BOOT0, and explicit
`reset_verified=0`. This is corroborating evidence for graceful unload; it
does not perform reset or change crash-survivor admission.

## Next bounded hardware gate

1. On a fresh NVIDIA boot with the known headless diagnostic feature set,
   repeat one A → B → A ELF swap and collect the full serial log, not only
   `hw`'s retained head/tail view. Require per-epoch copy/terminal fences,
   identified RM FREE replies, the new stable post-unload pair with HI=0,
   qualified FLR, VT-d reattachment, new GSP-ready receipt, and zero fault
   counters. Keep every old DMA generation pinned until its reset/admission
   boundary is independently observed.
2. Test display/audio retirement separately. `HDA_ROUTE_CLOSE_OP` can stop
   Bell's persistent stream, but Bell still holds the 01:00.1 PCI capability.
   The current FLR policy rejects a foreign PD owner even when Bus Master is
   off. A live HDMI/audio reload therefore needs a kernel-enforced Bell lease
   handoff or an equivalent frozen/quiesced sibling receipt before FLR. Do not
   infer this from a successful headless A → B → A run.
3. For crash recovery, provision an independent survivor owner for the signed
   SEC2 unload image, VBIOS identity, writable BAR0, and fresh staging DMA.
   The crashed PD's queues and buffers cannot be reused as authority. Until
   a separately qualified unload/reset clears WPR2 and proves engine idle,
   keep the old pool quarantined and reject a new firmware epoch.

Host verification for the change: `cargo check --locked --target
x86_64-unknown-none -p sexgpu-nv --no-default-features --features
diagnostic-copy-gsp-unload` passed; both `wpr2_readback` host tests passed.
No x17 deployment was performed for this branch.
