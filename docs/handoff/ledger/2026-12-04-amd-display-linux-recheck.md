# AMD display A3-A5b re-checked against the Linux driver

Andreas's driver rule (2026-12-04): every value proven from the Linux code, guesses
only as a last resort. The earlier slices were read again against amdgpu DC:

- Pixel clock (`dce_clock_source.c`): PHASE = pixel Hz, MODULO = DPREFCLK Hz is
  confirmed ("agreement with VBIOS"). Fixed: with ODM combine the DTO runs at one
  segment's rate, and amdgpu's boot-timing check multiplies by the segment count
  (`dc.c`, `optc2_get_optc_source` on DCN 3.x). `refresh::odm_segments` and
  `stream_pixel_khz` do the same. DCN 3.5's DPREFCLK is ~600 MHz, so a 165 Hz
  2560x1600 panel can only run as ODM 2:1; the old single-segment read would have
  refused the clock.
- Refresh (`optc1/optc31/optc35_set_drr`, `optc3_tg_init`): replaced the master
  update lock + V_TOTAL write with amdgpu's DRR sequence: DRR timing double-buffered
  to the start of a frame, V_TOTAL_MIN = MAX = total - 1, MIN_SEL/MAX_SEL on,
  lock-on-event and the min mask off (2.x: MIN_MASK_EN off), V_COUNT_STOP at max on
  DCN 3.5, then wait for DRR_TIMING_DBUF_UPDATE_PENDING to clear. V_TOTAL stays
  firmware's; release restores the saved control/min/max/stop/dbuf state exactly.
- Cursor (`hubp2_cursor_set_attributes`): lines per chunk and mode confirmed; added
  the CURSOR_SETTINGS write (CHUNK_HDL_ADJUST 3) amdgpu does (0x065B/0x065C/0x065E).
- VFCT (`amdgpu_acpi_vfct_bios`): an empty image entry is now stepped over.
- AtomBIOS interpreter: nesting limit 32 as amdgpu; workspaces come from a caller
  pool so the crate still needs no heap (the kernel and display build it without).
- Carve-out (`gmc_v11_0`): FB_OFFSET is amdgpu's vram_base_offset (MMHUB FB offset
  << 24), the physical base, as SexOS assumed.

## Tests
`scripts/kms_host_gate.sh`: refresh (ODM segments, DRR sequence and restore on 3.5,
3.1, 2.1), takeover (CURSOR_SETTINGS), wiring (empty VFCT entry), atom (pool).

## Open question for the first A14 boot
amdgpu sends the encoder/transmitter/pixel-clock tables to DMUB on DCN 3.5
(`dmub_command_table = true` in dcn35/dcn351_resource.c) and keeps the CPU
`amdgpu_atom_execute_table` path only as the fallback. Whether Strix Halo's ROM still
carries full bytecode for them is unknown until the board is read, so the receipt now
lists each modeset table (`[display.amd.vbios.table]` index, revision, size).

## Review fixes (Codex review on #1063)
- ODM flips: both halves are now armed under the OTG master update lock, as amdgpu's
  `optc1_lock`/`optc1_unlock` hold a stream's planes (GLOBAL_CONTROL0 lock select,
  0x1B8E/0x1B8F/0x1B90), so they latch on the same vupdate.
- Display checks firmware's surface against both frames and the cursor image
  (`takeover::precheck`) before writing anything into the carve-out.
