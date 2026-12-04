# AMD Audio Coprocessor core and PDM microphones (crates/sex-acp)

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
- Not yet: the lease (Bell holds the ACP), Bell's mic source, SoundWire. The ASUS
  TUF A14 has no PDM microphones: its mics are on the RT721 over SoundWire.
