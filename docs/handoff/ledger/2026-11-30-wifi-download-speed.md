# 2026-11-30 Wi-Fi download speed (x17)

Symptom: `zebra pull` of 1.9 GB from the Mac ran at a steady 0.76 MiB/s over Wi-Fi
(test 59). `wifi` during the pull: ~480 frames/s in, one TX (ACK) per frame,
overflow=0, `ba_gave_up=1` (block-ack reordering off), and 3% of frames dropped as
`Replay`. Link: Midnight1 on channel 10 (2.4 GHz, -63 dBm); the same SSID was heard
on channel 36 (5 GHz, -76 dBm).

Cause: with reordering off, frames retried inside an aggregate arrive after later
ones. The replay check took only PNs above the last one, so every late frame was
lost; TCP read the 3% loss as congestion (Mathis: ~1 MB/s at these RTTs).

Changes:
- sex-wifi `link::replay_take`: pairwise key keeps a 64-PN window per TID; a PN behind
  the highest is taken once (per A-MSDU subframe) if not seen, dropped if seen or
  64+ behind. Group keys stay strict. Tests `crates/sex-wifi/tests/replay.rs`.
- sex-wifi `RX_BUFFERS` 64 -> 256 receive pages (1 MiB of the 4 MiB pool; x17 layout
  goes from 2.3 MB to ~3.1 MB).
- sexnet: Wi-Fi queue 32 -> 256 frames; the stack takes a burst of up to 32 frames per
  turn (`WIFI_BURST`, engine burst capacity), so smoltcp sends one ACK per burst, and
  every frame the stack has to send goes out the same turn (a frame the TX ring
  refuses is kept, not lost).
- sexnet: a saved network's 5 GHz access point is preferred (+15 dB when >= -80 dBm)
  for the first 2 tries; `wifi join N` picks the best AP of that SSID the same way.
- sex-net `OPEN_RX_BYTES` 64 KiB -> 256 KiB (window shift 3).
- sex-app `receive` takes up to the 64 KiB region per call; sex-std `recv` reads
  straight into the caller's buffer.

Still open: why block-ack reordering gives up on the x17 (16 old-SN drops in a row);
Wi-Fi interrupts (sexnet polls every 2 ticks without one).
