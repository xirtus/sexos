# Realtek RTL8852CE Wi-Fi, stage R4b: BB/RF parameter tables

`crates/sex-wifi-rtw` gains `phy` and `tables_8852c`. Together they choose
the baseband (BB) and RF parameter rows meant for this board and write them
to the chip, as Linux rtw89 does at chip start (`rtw89_core_start` ->
`rtw89_phy_init_bb_reg`, `rtw89_phy_init_rf_reg`, and later
`rtw89_phy_init_rf_nctl` from `rtw89_phy_dm_init`).

## Pinned source

- Linux `torvalds/linux` master at **007722b8211f7b34fdf21b1e6a9c32497633ea29**
  (read with `git ls-remote` on 2026-12-04, because the GitHub API was not
  reachable from the session). Source file
  `drivers/net/wireless/realtek/rtw89/rtw8852c_table.c`, sha256
  `f95717ea2c6d31eae399a270592acb261304a65e0a0bc5ccff5a14877ad76350`,
  "GPL-2.0 OR BSD-3-Clause".
- `scripts/gen_rtw8852c_tables.py` downloads that file at that commit, checks
  the hash and writes `src/tables_8852c.rs`. Each array becomes a
  `pub static [(u32, u32); N]`, with a `_ROWS` count and an FNV-1a checksum.
  The script counts rows two ways and refuses to write if they differ.
  `--check` regenerates and compares (exit 1 if stale, 3 if the download
  fails), and the host gate runs it. The generated file says it is
  generated and names the commit. Do not edit it by hand.
- Sizes: BB 2061 rows, BB gain 662, radio A 17604, radio B 15713, NCTL 1774.
  That is 37 814 rows, about 295 KiB of rodata (726 KiB of source).
- **Firmware carries the same tables.** `rtw8852c_fw-1.bin` and `-2.bin`
  (linux-firmware 69e51bb2, the files the gate fetches) end in elements
  2/3/4/5/8 (BB, BB gain, radio A, radio B, NCTL). Linux prefers those over
  the compiled-in tables. They are row-for-row identical to the generated
  tables, and `tests/phy.rs::real_firmware_tables_equal_the_builtin_ones`
  checks this when the firmware is present. `fw::Container::elements()` and
  `phy::Tables::with_firmware` handle both sources, so the service can use
  the firmware's tables exactly as Linux does.

## What `phy` does (provenance per behaviour)

| Behaviour | Linux (phy.c unless noted) |
|---|---|
| Headline section = leading rows with bits 31:28 == 0xf; target = bits 27:0; compare = rfe<<16 \| cv; four preference cases (exact; cv don't-care; rfe match max cv; rfe don't-care max cv; `>=` so ties go to later rows; cv_max carried from case 3 into 4) | `rtw89_phy_sel_headline`, `get_phy_*` / `PHY_*` macros (phy.h) |
| No headline: whole table applies; cfg target read from row 0 | `rtw89_phy_init_reg` (headline_size 0, headline_idx 0) |
| No headline matches: table skipped ("invalid PHY package") | `rtw89_phy_init_reg` |
| IF/ELIF set target; CHECK opens branch if no earlier branch matched and target == package; ELSE closes; ELSE with nothing matched aborts the rest of the table; END reopens; no nesting; any other code (incl. 0xf in body) is a row | `rtw89_phy_init_reg` switch |
| cv = SYS_CFG1 chip version (not ACV) for 8852C; rfe = efuse rfe_type | `rtw89_read_chip_ver` (core.c), `by_acv` only for RTL8922D |
| BB write = MMIO write32 at 0x10000 + addr (raw I/O on PCIe; pack/unpack no-ops) | `rtw89_phy_config_bb_reg`, `rtw89_raw_phy_write32` (phy.h), `rtw89_phy_gen_ax.cr_base`, `rtw89_raw_io` (fw.c) |
| BB pseudo-rows 0xfe/fd/fc = 50/5/1 ms, 0xfb/fa/f9 = 50/5/1 µs; data 0xbabecafe skipped | `rtw89_phy_config_bb_reg`, `BYPASS_CR_DATA` (core.h) |
| RF table uses the v1 write: only 0xfe is a delay (50 ms). Other 0xf9..0xfd rows are written as RF registers. Rows < 0x100 are not sent to firmware. | `rtw89_phy_config_rf_reg_v1` (set as `.config` in rtw8852c_table.c) |
| RF write: bit 16 set -> direct, BB-window RMW of bits 19:0 at rf_base[path] + (addr & 0xff) * 4 (bases 0xe000/0xf000), then 1 µs. Otherwise SWSI: poll 0x174c bits 24/25 (1 µs steps, 30 µs), then write 0x370 = path<<28 \| addr<<20 \| data (full mask, so no bit-mask register). A SWSI timeout drops the write and goes on. | `rtw89_phy_write_rf_v1`, `rtw89_phy_write_rf`, `rtw89_phy_write_rf_a`, `rtw89_phy_check_swsi_busy`; `R_SWSI_*_V1` (reg.h); `rf_base_addr`, `.write_rf` (rtw8852c.c) |
| Firmware copy of RF rows: (addr << 20) \| data, 3 pages x 500 words, overflow dropped. Sent per path after the path's table: H2C cat OUTSRC (2), class RF_REG_A/B (8/9), func = page, rec-ack on seq % 4 == 0 | `rtw89_phy_cofig_rf_reg_store`, `rtw89_phy_config_rf_reg_fw`, `rtw89_fw_h2c_rf_reg`, `rtw89_h2c_pkt_set_hdr` (fw.c), `RTW89_H2C_RF_PAGE_*`, `H2C_CL_OUTSRC_RF_REG_*` (fw.h) |
| RF path order: rf_table[0] = radio B table (writes path B), rf_table[1] = radio A. In the firmware, radio A carries idx 1 and radio B idx 0. | `rtw8852c_chip_info.rf_table`; `rtw89_build_phy_tbl_from_elm` (fw.c) |
| BB gain table: no register writes. Each row fills `BbGain` (LNA/TIA gain, bypass, op1dB, TIA+LNA op1dB, RPL offsets 20/40/80/160 per subchannel start). Band >= 8 or path >= 2 skipped. 0xf9..0xfe, unknown types and cfg >= 5 warned and ignored; cfg 4 ignored silently below RFE 50. | `rtw89_phy_config_bb_gain_ax`, `rtw89_phy_cfg_bb_gain_error/_rpl_ofst/_gain_bypass/_gain_op1db`, `union rtw89_phy_bb_gain_arg`, `struct rtw89_phy_bb_gain_info` (core.h) |
| Order: BB table, [init_txpwr_unit], BB gain, BB reset, then for each RF path: table, then H2C pages | `rtw89_phy_init_bb_reg`, `rtw89_phy_init_rf_reg`, `rtw89_core_start` (core.c) |
| BB reset (8852C, PHY 0): S0/S1 HW_SI_DIS 30:28 = 7, 1 µs, RSTB_ASYNC bit 1 set, clear, HW_SI_DIS = 0, RSTB set | `rtw8852c_bb_reset_all` (rtw8852c.c), regs `R_S0/S1_HW_SI_DIS`, `R_RSTB_ASYNC` (reg.h) |
| NCTL: set 0x0c60 \|= 3, 0x0c6c \|= 1, 0x58ac/0x78ac \|= bit 27, 0x8000 = 8. Poll: write 0x8080 = 4, 1 µs, read == 4, every 10 µs up to 1 ms; a timeout is only logged. Then the table as BB rows; no post table on 8852C. | `rtw89_phy_preinit_rf_nctl_ax`, `rtw89_phy_nctl_poll`, `rtw89_phy_init_rf_nctl` |
| Firmware elements: after the last image, aligned to 16; stop when header + 32 >= file or offset + size >= file; first element of each kind wins; aid != 0 and != chip aid skipped (8852C aid stays 0); rows = size / 8 after an 8-byte prefix | `rtw89_fw_recognize_elements`, `__rtw89_fw_recognize_elements`, `rtw89_mfw_get_size`, `rtw89_build_phy_tbl_from_elm`, `struct rtw89_fw_element_hdr` (fw.h) |

The steppers (`Apply`, `PhyInit`, `Nctl`) work one bounded step at a time,
like `boot`. Each call configures at most 256 rows. Delay rows, the 1 µs
after each direct RF write, SWSI busy waits and the NCTL poll interval come
back as `More { wait_us }`. `PhyInit` stops at `SendRfH2c { path }` until
the caller has sent `Store::rf_pages` (built with `rf_reg_h2c_packet`) and
calls `rf_h2c_sent`. `Store` (about 7 KiB) is caller-owned.

## Guesses and deliberate deviations

1. **`init_txpwr_unit` not run.** Linux calls `rtw8852c_init_txpwr_unit`
   (MAC tx-power registers, the UL TB offset and the TSSI control) between
   the BB table and the BB gain table. `PhyInit` goes straight on. This
   belongs to the tx-power slice. Until then the BB reset runs without it.
2. **No DBCC / PHY 1.** Linux applies the BB table a second time with the
   PHY 1 offset when dual-band concurrency is on, and it is off by default.
   We never do this.
3. **Waits are minimums, returned to the caller.** Linux busy-waits 1 µs
   after every direct RF write (392 per path for RFE 1) and polls SWSI every
   1 µs. We return a wait each time, so a slow scheduler only stretches the
   timing. With RFE 1 the full init is about 5.5 k writes, and the direct RF
   writes alone account for about 800 calls.
4. **SWSI busy read once per poll.** Linux reads 0x174c twice (once per
   bit). We read it once and test both bits.
5. **Error handling matches Linux's log-and-continue.** A missing package,
   an ELSE abort, a SWSI timeout and an NCTL poll timeout are recorded
   (`Outcome`, `swsi_timeouts`, `poll_timeout`). They are not errors.
   The service should log them.
6. **Element walk stops at a truncated element.** Where Linux would read
   past the file, we stop.
7. **Simulator only:** SWSI busy for N status reads after a write; the NCTL
   register echoing what was written.

## Needs the real TUF A14

- **The RFE type from the efuse decides the rows.** BB: RFE 51..54 get their
  own branch (eFEM boards), and every other RFE gets the "any" package. RF:
  the headlines list RFE 1, 2, 3, 4, 5, 7, 0x15, 0x16, 0x32..0x36, 0x3f and
  0x40 by cut (0 = A-cut, 1 = B-cut and later). The radio tables have no
  "any RFE" headline. An unlisted RFE type gets the highest cut listed for
  that RFE, and if the RFE is not listed at all the radio table is skipped
  (Linux logs "invalid PHY package" and the radio stays unconfigured). The
  BB table always has its "any" package. On the A14 we need the efuse
  `rfe_type` and the cut (SYS_CFG1), and the log of which package each
  table picked (`Walker::package`).
- Whether SWSI ever reports busy, how long the NCTL poll takes, and whether
  the firmware accepts the RF H2C pages (no C2H ack is checked yet).

## Prerequisites not yet in the crate (Linux runs them before the tables)

After the firmware download: `rtw89_mac_init` remainder: `enable_bb_rf`
(SYS_FUNC_EN BBRSTB/BB_GLB_RSTN, WLRF_CTRL AFC_AFEDIG toggle, AFE LDO, XTAL
SI writes), `sys_init`, `trx_init`, `feat_init`, the PCIe `mac_post_init`, and the
early/offload-config H2Cs. Then `rtw89_btc_ntfy_poweron`, and
`rtw89_chip_reset_bb_rf` (disable then enable BB/RF). Without
`enable_bb_rf` the BB window does not respond on real hardware.

## What Linux runs after the tables, before a scan can happen

1. `rtw89_btc_ntfy_init(BTC_MODE_NORMAL)` (coex init, `rtw8852c_btc_init_cfg`)
2. `rtw89_phy_dm_init`: `phy_stat_init`, `rtw8852c_bb_sethw`,
   `diag_init`, `env_monitor_init`, `nhm_setting_init`,
   `physts_parsing_init`, `dig_init`, `cfo_init`, `bb_wrap_init`,
   `edcca_init`, `ch_info_init`, `ul_tb_info_init`, `antdiv_init`,
   `antdiv_set_ant`, then **`init_rf_nctl`** (`phy::Nctl`, done here),
   `rtw8852c_rfk_init`, `set_txpwr_ctrl`, `rtw8852c_power_trim` (efuse
   trims), `rtw8852c_bb_cfg_txrx_path`
3. `rtw89_mac_set_edcca_mode_bands`, `cfg_ppdu_status_bands`,
   `cfg_phy_rpt_bands`, `update_rts_threshold`
4. `rtw89_hci_start` (PCIe interrupts on), track work, RUNNING
5. `rtw89_btc_ntfy_radio_state(WL_ON)`, `h2c_fw_log`, `h2c_init_ba_cam`
6. The interface, from mac80211 `add_interface`: port/role setup, the
   firmware role and join-info H2Cs, CAM
7. The scan itself: hardware scan offload (`rtw89_hw_scan_start`: probe
   request offload and the channel list H2C). Each channel goes through
   `rtw8852c_set_channel` plus `rfk_channel` (IQK/DPK/TSSI). Those are
   later slices.
