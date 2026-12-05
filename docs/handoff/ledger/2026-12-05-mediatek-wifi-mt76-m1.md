# MediaTek MT7921/MT7922/MT7925 Wi-Fi, stage M1: crate, firmware, boot to firmware ready

Mega wave lane L09. The MT7921/MT7922 (AMD RZ608/RZ616) and MT7925 (RZ717,
Wi-Fi 7) sit in many recent AMD and some Intel laptops. No MediaTek card has
been in a SexOS machine yet, so this stage is host-proven only (proof class P0).

- New crate `crates/sex-wifi-mt76` (`GPL-2.0-or-later OR MIT`, `no_std`, no
  alloc). Behaviour follows Linux mt76 (ISC / BSD-3-Clause-Clear); this is a
  Rust re-implementation, not a translation.
- `devices`: PCI ids `14c3:7961/0608/7922/0616/7920/7925/0717` and `0b48:7922`,
  ROM patch + RAM code names; MT7902/MT7927/MT7928 listed as later (other DMA
  and reset paths). An MT7961 strapped as MT7920 switches to the MT7920 files.
- `remap` + generated `remap_tables`: the chip bus behind the 1 MiB / 2 MiB
  BAR (fixed windows, the L1 window, the MT7925's L2 window and its
  restore-before-next-access habit).
- `fw`: ROM patch (big-endian header, sections, AES/scramble modes) and RAM
  code (regions before a trailer, non-download regions, override entry point).
- `power`: firmware/driver ownership handshake (10 tries of 50 ms), chip id,
  WF subsystem reset, interrupt enables, in probe order.
- `dma`: WFDMA rings (Linux ring numbers and sizes), reset/push/kick/cleanup,
  RX fill/take, WFDMA disable/enable with each family's prefetch table. The
  chip has 32-bit DMA: the region must sit below 4 GiB (checked).
- `mcu`: 64-byte command headers (connac2 and connac3 TXD), sequences 1..15,
  events (36/44-byte headers), the boot commands.
- `boot`: probe -> rings -> MCU own -> NIC restart -> patch under semaphore ->
  RAM regions -> FW_START -> ready bits; one bounded step per call.
- `tests/sim`: a simulated chip with the address windows and a boot ROM that
  checks every header and every downloaded byte; the real linux-firmware
  images for MT7921, MT7922 and MT7925 boot it to "firmware ready".
- `scripts/gen_mt76_tables.py`: writes the remap tables from pinned Linux
  (`007722b8`) and compares all 126 transcribed register values with the Linux
  headers. Firmware: `scripts/fetch_mt76_firmware.sh` (linux-firmware
  `69e51bb2`, SHA-256 pinned). Gate: `scripts/wifi_mt76_host_gate.sh` (CI step
  after the Realtek gate).
- sex-hwdb names the cards (Net, in progress) with advice to use Ethernet for now.

Next: M2 the firmware's post-boot commands (NIC capability, CLC, EEPROM, MAC
init), the device lease + service glue in sexnet, then scan, auth/assoc via
sex-wifi, data path. No ABI change.
