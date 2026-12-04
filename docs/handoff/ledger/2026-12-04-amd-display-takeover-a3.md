# AMD APU display takeover (slice A3, Radeon 8060S / ASUS TUF A14)

Built without the laptop, against simulated DCN 3.5.1 registers. Ships with
`servers/sexdisplay/src/amd.rs` `TAKEOVER = false`: the A14's first boot prints the
receipt and `[boot.display.amd_scanout]`, then a test image turns it on.

- `crates/sex-gpu-amd/src/scanout.rs`: `Placement` puts two frames and a 256x256 cursor
  image inside the APU carve-out, read from `DCN_VM_FB_LOCATION_BASE/TOP/OFFSET`: past GOP's
  framebuffer (floor 144 MiB), below the top 16 MiB (discovery table, PSP TMR). Same pitch
  as firmware, so the takeover changes only surface addresses.
- `crates/sex-gpu-amd/src/takeover.rs`: finds the lit head (one HUBP, or two for ODM
  combine), refuses anything not linear XRGB / wrong size / other pitch / overlapping
  firmware's surface, flips every pipe of the head at vsync, puts firmware's address back
  when the first flip never latches or on fallback. HUBP cursor fetch + DPP CNVC_CUR blend
  (single-pipe heads; ODM draws the pointer in software).
- Kernel (ABI): `boot_memory::amd_scanout` maps only that placement into Display as
  region `0x4212` in slot 31 (`display_frames::AMD_SCANOUT_SLOT`), refusing ranges the
  memory map calls usable RAM. Kernel depends on `sex-gpu-amd` (no default features) for the
  register offsets and placement. +26 kernel lines.
- Display: `AMD` beside `INTEL` in back buffer, present, fallback and cursor hooks.
- Register facts checked against AMD's MIT `dcn_3_5_1_offset.h` / `_sh_mask.h` (cursor,
  CNVC_CUR, OTG, HUBP, VM aperture); DCN 2.1 CNVC_CUR offset from `dcn_2_1_0_offset.h`.

## Tests
`scripts/kms_host_gate.sh` (new `crates/sex-gpu-amd/tests/takeover.rs`: A14 as GOP leaves
it, single and ODM heads, refusals keep firmware showing, latch timeout restores, cursor).
