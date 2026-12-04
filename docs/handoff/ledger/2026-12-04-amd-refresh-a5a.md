# AMD panel refresh without a modeset (slice A5a, ASUS TUF A14)

- `crates/sex-gpu-amd/src/refresh.rs`: the exact pixel clock read back from DCCG's DP DTO
  (OTGn_PIXEL_RATE_CNTL, DP_DTOn_PHASE/MODULO, DCN segment 1); `plan` turns a target rate
  into a longer vertical total at the same clock and line length (only at or below the
  boot rate, inside the EDID range descriptor); `apply` writes V_TOTAL and both
  variable-refresh limits as one update under OTG_MASTER_UPDATE_LOCK.
- Display: `[display.amd.clock]` per lit head, `[display.amd.edid.range]`, and after a
  takeover `[display.amd.refresh.boot]`, the eDP sink set to ignore MSA timing when it
  can, `Amd::set_refresh` measuring the new rate and restoring the boot total if it is
  more than 3 % off. Release restores the boot total.
- Not here: raising the pixel clock, external outputs and the HDMI/DP audio endpoint.
  DCN 3.5's PHY bring-up goes through VBIOS command tables (run by DMUB in Linux), so the
  full modeset needs an AtomBIOS command-table interpreter or DMUB firmware first.

## Tests
`scripts/kms_host_gate.sh` (new `crates/sex-gpu-amd/tests/refresh.rs`: header offsets,
DTO readout, 165 to 48 Hz plans, locked update incl. a wedged OTG, EDID range).
