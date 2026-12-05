# Realtek RTL8852CE Wi-Fi, stage R4a: efuse

`crates/sex-wifi-rtw` gains `efuse`, which reads the chip's calibration store
once the firmware is up. Linux rtw89 does the same read in probe, after its
own firmware download (`rtw89_chip_efuse_info_setup`).

- `efuse::Dump`: one physical dump, a bounded step per call, retried from its
  first byte, five attempts in all.
  - DDV (main efuse): opens the efuse power cut (byte write to
    PMC_DBG_CTRL2 bit 2, halfword writes to SYS_ISO_CTRL: EV2EF B14, 1 ms,
    EV2EF B15, EB2CORE clear). Then for each address it writes it to
    EFUSE_CTRL 26:16 with EF_RDY clear and waits up to 1 s for EF_RDY (bit 29).
    The byte is the low 8 bits. Afterwards the cut is closed in reverse
    (EB2CORE, B15, 1 ms, B14, PMC). A failed attempt leaves the cut open and
    the next attempt opens it again, as Linux does.
  - DAV (second efuse behind the analog block, over XTAL SI): for each
    address it writes 0x40 to analog register 0x63 (full mask), the low
    address to 0x62, the high address to 0x63 bits 2:0, and clears the mode
    select (0x63 bits 7:6). Then it reads 0x63 until bit 5 (ready) is set,
    for up to 10 ms, and reads the byte from 0x7a. Each XTAL SI command polls
    WLAN_XTAL_SI_CTRL bit 31 for up to 50 ms. Reads use mode 1, and the data
    comes back in bits 15:8.
- `efuse::decode_logical`: unpacks a physical map into the logical one. It
  skips the 4 security-control bytes and stops at a header with either byte
  0xff. The block index is (hdr1 & 0x0f) << 4 | hdr2 >> 4. hdr2's low nibble
  holds the word enables, where a set bit means the word is absent. Each
  word goes to block * 8 + word * 2. A word that would start beyond
  physical size - 4 - 2, or end beyond the logical map, is an error
  (Linux's -EINVAL). The logical map is filled with 0xff first.
- `efuse::parse_logical` (PCIe): the MAC address at logical 0x400, rfe_type
  0x2ca, xtal_k 0x2b9, country code 0x2cb, thermal A/B 0x2d0/0x2d1, and the
  TSSI offsets: path A at 0x210 and path B at 0x23a, each with 6 CCK groups,
  5 2.4 GHz BW40 groups, 7 spare bytes and 14 5 GHz groups. The 6 GHz offsets
  are at 0x300 and 0x32a (32 groups each). RX gain bytes for 2.4/5 GHz are at
  0x2d4..0x2dc, every other byte, and for 6 GHz at 0x3a8..0x3b6. Each gain
  byte holds path A in the high nibble and path B in the low one, both signed
  4-bit. A byte counts as programmed unless it is 0xff, and one programmed
  byte makes the whole set valid.
- `efuse::parse_phycap`: a raw DDV dump of 0x60 bytes from 0x590. TSSI trims
  run down 8 entries from 0x5d6 (A) and 0x5ab (B); 6 GHz trims run down 16
  entries from 0x5ce and 0x5a3. They are all zeroed unless at least one was
  programmed. Thermal trims are at 0x5df/0x5dc and PA bias trims at
  0x5de/0x5db, each with its own "programmed" flag.
- `efuse::Reader` runs the stages in Linux's order: autoload check
  (SYS_WL_EFUSE_CTRL 0x000a bit 5, read as 16 bits; a missing autoload is
  reported, not fatal), the main map (1216 bytes), the DAV map (96 bytes),
  unpacking both (into 2048 and 16 bytes), the parse, then phycap. The caller
  owns the buffers (`efuse::Maps`, about 3.4 KiB).
- `efuse::efuse_version`: the high nibble of efuse byte 0x5ea (15 means
  none). On the 8852C, Linux does not call this, so it is provided but
  unused.
- The simulated chip now has both efuses. The main one answers only while
  the power cut is open, and both can be made slow, flaky or dead. The test
  image is packed like the real format (headers plus word-enable blocks) and
  carries a MAC, rfe type, crystal value, country, TSSI, gains, a DAV map and
  phycap trims. `tests/efuse.rs` (18 tests) covers:
  - the full dump-unpack-parse path;
  - the exact power-cut write order and widths;
  - the DAV XTAL SI command sequence;
  - DDV, DAV and XTAL SI timeouts, and retries that succeed;
  - stage-named failures;
  - termination at an invalid header, both bounds errors (including the
    last legal word), and a corrupt map failing the read;
  - edge cases of the gain decode and the trim "programmed" rules;
  - a test that rebuilds the logical-map layout from rtw8852c.h's field
    sizes.

## Provenance (Linux rtw89, GPL-2.0 OR BSD-3-Clause)

| Behaviour | Linux |
|---|---|
| Sizes 4/1216/2048/96/16, phycap 0x590 + 0x60 | `rtw8852c_chip_info` (rtw8852c.c) |
| Power cut on/off, bits, widths, 1 ms sleeps | `rtw89_enable/disable_efuse_pwr_cut_ddv` (efuse.c) |
| DDV address/ready, 1 s timeout | `rtw89_dump_physical_efuse_map_ddv`; R_AX_EFUSE_CTRL, B_AX_EF_RDY, B_AX_EF_ADDR_MASK (reg.h) |
| DAV sequence, 0x40, 10 ms ready poll | `rtw89_dump_physical_efuse_map_dav`; XTAL_SI_LOW_ADDR/CTRL/READ_VAL and masks (mac.h) |
| XTAL SI read/write words, 50 ms poll | `rtw89_mac_write_xtal_si_ax` / `rtw89_mac_read_xtal_si_ax` (mac.c); XTAL_SI_NORMAL_READ (reg.h) |
| Five attempts, restart from the first byte | `rtw89_dump_physical_efuse_map` |
| Autoload check | `rtw89_parse_efuse_map_ax`; R_AX_SYS_WL_EFUSE_CTRL, B_AX_AUTOLOAD_SUS |
| Header/block/word-enable decode, bounds, 0xff fill | `rtw89_dump_logical_efuse_map`, `rtw89_parse_efuse_map_ax` |
| Logical layout, PCIe MAC in the `e` union arm | `struct rtw8852c_efuse` (rtw8852c.h), `rtw8852c_read_efuse` |
| TSSI copy, group counts | `rtw8852c_efuse_parsing_tssi`; TSSI_*_CH_GROUP_NUM (core.h) |
| Gain decode and validity | `_decode_efuse_gain` (FIELD_GET_SIGNED), `rtw8852c_efuse_parsing_gain_offset`; enum order RTW89_GAIN_OFFSET_* (core.h) |
| Phycap trims, addresses, zeroing | `rtw8852c_phycap_parsing_tssi/_thermal_trim/_pa_bias_trim`, `rtw89_parse_phycap_map_ax` |
| Efuse version | `rtw89_read_efuse_ver`, EF_FV_OFSET, EF_CV_MASK, EF_CV_INV (efuse.h) |
| Read after the firmware is up | `rtw89_chip_efuse_info_setup` (core.c) |

## Remaining guesses and deliberate deviations

1. **DAV unpack bounds (deviation).** Linux checks the DAV map against the
   main map's sizes (1216/2048), but its DAV buffers are only 96 and 16
   bytes. A DAV block index of 2 or more would make Linux write past the end
   of its allocation. We bound the DAV map by its own sizes, so such a map
   is an error here and never corrupts memory. The main map's bounds are
   exactly Linux's.
2. **Poll cadence.** Linux busy-polls EFUSE_CTRL every 1 µs and the DAV
   ready bit every 1 µs. We return `More { wait_us: 1 }` and read up to 64
   bytes per call. The timeouts are the same, but the real spacing depends
   on the service's scheduler. Our deadlines start when a request is
   issued, which is close to Linux's but not identical.
3. **XTAL SI readback check.** Linux warns when the address or data read
   back after an XTAL SI command does not match. We do not check (it is only
   a warning in Linux).
4. **Simulator only, not driver:**
   - the main efuse answering only with EV2EF B14+B15 set and EB2CORE clear;
   - a DAV read starting when 0x63's mode select drops from 1 to 0;
   - writing 0x40 clearing the DAV ready bit;
   - the latencies;
   - test images using 0x3 in hdr1's upper nibble, which Linux ignores; the
     real value is unknown.

## Not done here (later slices)

- The efuse is not yet wired into the service or `boot`: the caller runs
  `Reader` after `Boot` reaches `Ready`.
- Applying the trims (thermal trim and PA bias writes to RF registers,
  `rtw8852c_power_trim`), `rtw89_mac_setup_phycap` and
  `rtw89_core_setup_phycap`.
- The secure-boot efuse bytes. Linux's `rtw89_efuse_read_fw_secure_ax` reads
  DDV 0x5ec..0x5ed at the first power-on, and `Dump` can read them, but
  `fw::SecureBoot` is still filled by no one.

## Needs the real TUF A14

- The actual efuse contents: the MAC address, rfe_type (which picks the
  BB/RF tables), xtal_k, country code, whether any TSSI/gain/trim bytes are
  programmed, and whether the DAV map holds anything.
- Real DDV and DAV timing (bytes per call, retries ever needed), and whether
  the autoload bit is set on a warm boot after UEFI.
