# 2026-11-28 Bluetooth headset mic, stage 2: the audio link

- sex-bt host: Hands-Free search after A2DP, RFCOMM to the headset (or theirs to our
  channel 13), HFP SLC, `start_voice`/`stop_voice`, eSCO S3 with SCO HV3 fallback,
  `mic()`/`speak()`, headset-initiated links only after the SLC. New `Note::Voice*`.
- sex_pdx::bt_hci: packet type SCO (0x03); words for the wanted and selected
  isochronous alternate setting.
- SexUSB: `sco.rs` (interface parse, stream reassembly) and `bt_sco.rs` (endpoint
  reconfigure, SET_INTERFACE, IN/OUT isochronous transfers).
- Cufflinks: `voice.rs` follows the notes, switches the USB setting, logs mic level;
  a 3 s mic receipt on the first SLC per run.
- Tests: a2dp_peers.rs Hands-Free headset; sexusb_isoch.rs SCO parsing.
  Details: CUFFLINKS_BLUETOOTH §24.
