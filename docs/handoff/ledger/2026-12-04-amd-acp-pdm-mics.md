# AMD Audio Coprocessor core, PDM microphones and SoundWire managers (crates/sex-acp)

Stage S5 groundwork for AMD laptops, written before the ASUS TUF A14 arrives.

- New `no_std` crate `crates/sex-acp` ("GPL-2.0-or-later OR MIT"): the ACP of Ryzen
  laptop chips (ACP 6.3 Phoenix/Hawk Point, ACP 7.0/7.1 Strix and Strix Halo, PCI
  `1022:15e2`). It powers the block's tiles on, takes host control, soft-resets it,
  decodes firmware's pin configuration (PDM microphones and/or SoundWire), turns on
  and takes host interrupts, and records the digital microphones: page table in ACP
  SRAM for the address translator, the WOV ring, start/stop, the 64-bit byte counter,
  the period interrupt, 32-bit to 16-bit samples.
- Gate: `scripts/acp_host_gate.sh` (register model: tile power-up, reset
  acknowledgement, a DMA whose running bit follows its enable, a moving counter,
  a dead block, a stuck reset, bad rings). In CI next to the SOF gate.
- SoundWire managers (`sex_acp::sdw`): start a link (pads, 24 MHz manager clock
  divider, frame shape from firmware's clock/frame rate/rows, bus reset, interrupts),
  immediate commands to a peripheral (read/write, ACK/NAK/ignored, SoundWire address
  paging for 32-bit SDCA control addresses), ping, and numbering peripherals that
  attach as device 0 after reading their 48-bit id. Model test: the A14's RT721
  (`_ADR 0x000130025D072101`) found on link 1 and numbered 1.
- Streams (`sex_acp::stream`, ACP 7.x): one manager data port to one peripheral
  data port, placed in the frame (sample interval, block offset, columns) in the
  inactive bank, broadcast bank switch, port prepare, channels on. RT721 ports:
  1 headphones, 2 headset mic, 3 speakers, 6 built-in mics.
- SoundWire DMA (`sex_acp::dma`, ACP 7.x): a ring per manager port through ATU
  group 2 (page tables in ACP SRAM after the PDM one), FIFO and DMA sizes,
  watermark interrupt, start/stop through the port enable and its status.
- SDCA (`sex_acp::sdca`): control addresses, 16-bit (MBQ) writes high byte first,
  function status and init tables from the machine's ACPI DisCo.
- From a line-by-line study of Linux's SoundWire core: a numbered peripheral now
  gets the bus core's setup (`Manager::initialize`: SCP clock base/scale for both
  banks mapped like `sdw_slave_get_scale_index`, AMD's clear-initial-clash/parity
  quirks, SCP and DP0 interrupt masks); port prepare honours the simplified
  channel-prepare state machine (RT721 ports never get PREPARECTRL) and full
  ports wait for PREPARESTATUS "not finished" bits to read 0 (was inverted).
- RT721 driver: `crates/sex-rt721` ("GPL-2.0-only", no dependencies, bus behind a
  trait). Every value, sequence, delay and decision comes from Linux's
  `rt721-sdca*.{c,h}` + `rt-sdw-common.c` (Realtek, GPL-2.0-only), regmap-sdw-mbq,
  the SoundWire machine code and the UCM profile `ucm2/codecs/rt721/init.conf`:
  S/U variant from JD_PRODUCT_NUM, software reset, mic/amp/jack presets gated on
  NEEDS_INITIALIZATION (with both calibration loops), Linux's register cache
  reproduced (some read-modify-writes hit unreadable registers), UCM boot mixer,
  DAPM-ordered power up/down per path, rates, Linux's gain formulas, jack and
  button detection incl. RT721-S impedance sensing, suspend/resume masks.
  Licence boundary with GPL-3.0-only Bell awaits Andreas's choice (separate
  program recommended). Still unknown until the A14 boots: S or U part, the
  firmware's SoundWire clock (12 MHz assumed), DP0 properties.
- Not yet: the lease (Bell holds the ACP), Bell's mic source, SoundWire. The ASUS
  TUF A14 has no PDM microphones: its mics are on the RT721 over SoundWire.
