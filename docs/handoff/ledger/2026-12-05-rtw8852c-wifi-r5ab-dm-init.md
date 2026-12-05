# Realtek RTL8852CE Wi-Fi, stages R5a and R5b: the plain parts of the PHY dm init

`crates/sex-wifi-rtw` gains `dm` (the parts of Linux rtw89
`rtw89_phy_dm_init` that are register writes, a few reads, the crystal
capacitance and the efuse trims), `rf` (reads and masked writes of RF
registers, which the thermal meter and the trims need and the calibrations
will need), and `dm_regs` (their registers, under their exact Linux names).
`rtw8852c_init_txpwr_unit` now runs in its Linux place inside the BB table
stage. The `Start` sequence runs all of it in Linux's order.

The dm init is still not complete: the RF calibrations and the TX/RX path
setup are missing (see "What remains"). `Start` still stops at
`Step::DmInitPending` and still needs `skip_dm_init()`.

## What it does

`dm::Part` is the order of `rtw89_phy_dm_init` for the 8852C. `dm::Dm`
runs it one bounded step per call. Three parts are "gates": `Dm::advance`
returns `DmStep::Gate(part)` there and the caller moves on with
`Dm::pass(part)`.

| # (R4c2 inventory) | `dm::Part` | Work |
|---|---|---|
| 1 | `StatInit` | Thermal meter of path A, then B: RF 0x42 bit 19 written 1, 0, 1; 200 us; RF 0x42 bits 6:1 read. If the efuse has a thermal trim and its bit 4 is set, 8 is added (bit 0 clear) or subtracted (bit 0 set). A non-zero value starts the running average (`ewma_thermal`: 4 fraction bits, weight 1/4). The larger value is `last_thermal_max`. |
| 2 | `BbSethw` | EVM report enables (BB 0x0a10, 0x2a10 bit 0); the 128 per-MACID power limit words 0xd36c..=0xd568 cleared; RFE pin setup per path (BB 0x5868/0x7868: TRSW_A set, TRSW_X and bits 7:5 cleared; 0x5880/84 and 0x7880/84 = 0x77777777); BB 0x0334 = 0xffffffff, 0x0338/0x033c/0x0340 = 0; the eight two-bit TRSW maps per path in bits 31:16 of 0x5868/0x7868 (TRSW_B when TRSW TX and RX are both 0, TRSW otherwise); the RFM bytes per path in 0x5894/0x7894 (PAPE 0, TRSW 4, LNAON 8). Then two reads, kept in `State::rpl_offset_base`: BB 0x4df0 and 0x6df0, bits 7:0. |
| 3 | - | `rtw89_phy_diag_init`: software state only. Not ported. |
| 4 | `EnvMonitor` | BB 0x0c00: CCX enable, trigger option, measurement trigger = 1, EDCCA option = 0. IFS-CLM thresholds of the four regions (low 14:0, high 31:16 of BB 0x0c2c/30/34/38): high = 64, 256, 1024, 4096 us in 32 us units = 2, 8, 32, 128; low = 0, 3, 9, 33. Then collection enable (0x0c28 bit 12) and each region's enable (bit 15). |
| 5 | - | `rtw89_phy_nhm_setting_init`: **does nothing on the 8852C** (`support_noise = false`). The R4c2 inventory had it as ~25 lines of writes. |
| 6 | `PhystsParsing` | BB 0x0738 bits 3 and 2 set (no PHY status on fail or break). Then the 15 IE bitmap pages (BB 0x073c + 4 * slot; page 9 is reserved, pages above it sit one slot lower, page 16 does not exist on 802.11ax), each read and written once: HE MU and VHT MU get IE13; trigger-based PPDU gets IE13 and IE1; CCK loses IE4..7 and gets IE1; legacy OFDM loses IE4..7; HT, VHT, HE lose IE4..7 and get IE20; the other seven pages are rewritten unchanged. |
| 7 | `DigInit` | On the 8852C `support_igi` is false and `support_cckpd` is true, so: BB 0x481c bits 10:6 = 0 and bit 29 = 0 (OFDM packet-detect lower bound and spatial reuse off); BB 0x4b74 bit 30 = 0; BB 0x4b64 bits 31:24 = 0x80 (CCK lower bound -128, see deviation 3); BB 0x4c24, 0x4c28, 0x4ce8, 0x4cec bit 5 = 0. `State::dig` holds the reset values. The gain table reads (`rtw89_phy_dig_update_gain_para`) are 8852A-only; the R4c2 inventory was wrong to mention `phy::BbGain` here. |
| 8 | `CfoInit` | Crystal capacitance = efuse byte & 0x7f, written through XTAL SI to SC_XO (0x05) and SC_XI (0x04), mask 0xff, then both read back; the SC_XI read-back becomes `Cfo::crystal_cap`. Then BB 0x4494 bit 29 = 1, BB 0x4490 bits 27:24 = 8, BB 0x4264 bits 7:0 = 1, MAC 0xd248 bits 2:0 cleared. |
| 9, 11, 12, 13, 14 | - | Nothing on this chip (NULL ops, `ul_tb_waveform_ctrl = false`, antenna diversity only on one-path chips). |
| 10 | `EdccaInit` | BB 0x0c70 bits 25:20 = 0x29. |
| 15 | `Nctl` (gate) | R4b's `phy::Nctl`, run by `Start`. It now runs in its Linux place (after EDCCA), which fixes R4c2's deviation 4. |
| 16 | `RfkInit` (gate) | **NOT IMPLEMENTED.** `Start` sets `Report::rfk_init_missing` and passes the gate. |
| 17 | `TxpwrCtrl` | `rtw8852c_set_txpwr_ref(0)`: MAC 0xd200 bits 27:10 = 0; BB 0x5804, 0x7804 (OFDM) then 0x5808, 0x7808 (CCK), bits 26:0 = 0x02b27000 (TSSI offset code 172, power code 0x138, reference 0). |
| 18 | `PowerTrim` | If the efuse has thermal trims: RF 0x43 bits 19:16 of each path = (trim bit 0) << 3 \| trim bits 3:1. If it has PA bias trims: per path RF 0x60 bits 15:12 = trim low nibble (2.4 GHz), bits 19:16 = high nibble (5 GHz). |
| 19 | `CfgTxrxPath` (gate) | **NOT IMPLEMENTED.** `Start` returns `Step::DmInitPending` here. |

`rtw8852c_init_txpwr_unit` (`dm::INIT_TXPWR_UNIT`, 59 writes) is the new
`phy::Stage::TxpwrUnit` between the BB table and the BB gain table: MAC
0xd248 = 0x07763333, 0xd220 = 0x01ebf000, 0xd240 = 0x0002f8ff; UL
trigger-based offsets (0xd28c bytes = 0, 0xd290 bytes = 0xf4, written byte
by byte, alternating); TSSI control block 0xd908..=0xd95c cleared, six
init words, the flat band-edge setting (15 fields = 0, index = 0, 4 fast
mode fields = 0). This fixes R4b's deviation 1 / R4c2's deviation 5.

`rf::RfIo` runs one RF read or masked write per `RfOp`. An address with
bit 16 set uses the path's direct window (BB 0xe000/0xf000 + 4 * address;
1 us after a write). Any other address uses SWSI: wait for write-busy and
read-busy (BB 0x174c bits 24, 25) clear, polling every 1 us for up to
30 us. A write puts the mask into BB 0x0374 and sets bit 31 of the data
word when the mask is not the full 20 bits; the data word (BB 0x0370) is
value 19:0 (shifted to the field), address 27:20, path 30:28. A read
writes path 10:8 and address 7:0 into BB 0x0378, waits 2 us, polls BB
0x174c bit 26 every 1 us for up to 30 us, then takes the field from the
low 20 bits of BB 0x174c.

`Start::new` now takes the whole `efuse::Efuse` (it needs the phycap
trims as well as the RFE type). `Start::with_channel` takes a
`dm::Inputs`. `Start::dm()` gives the state the dm init left
(`dm::State`: thermal values and averages, RPL bias bases, `Dig`, `Cfo`)
and its counters (`dm::Report`).

## Checks

- `scripts/check_rtw_dm_regs.py` compares all 128 constants of
  `dm_regs.rs` with reg.h, mac.h, phy.h and core.h of the pinned commit.
  The gate runs it (skipped with a note when the headers cannot be
  fetched). A changed value fails it (tried by hand).
- Compared by eye, because they are literals inside Linux functions or
  enum members with implicit values: the per-path bases 0x5800/0x7800 and
  their offsets 0x68, 0x80, 0x84, 0x94, 0x4, 0x8; the TSSI tables
  (`rtw89_tssi_bandedge_regs_flat`, `rtw89_tssi_fastmode_regs_flat`,
  `ctrl_ini`, `rtw89_8852c_tssi_dbw_table` flat row); the three unit
  words; `GENMASK(27, 10)` and `0x7FFFFFF` of the TX power reference;
  `base_cw_0db`, `tssi_16dbm_cw`; `enum rtw89_phy_status_bitmap` and the
  IE numbers; `RTW89_CCX_32_US`, `RTW89_CCX_EDCCA_BW20_0`,
  `RTW89_TSSI_BANDEDGE_FLAT`; the DIG constants (`rssi_nolink`,
  `pd_low_th_offset`, `dynamic_igi_min`, `igi_max_performance_mode`,
  `fa_th_nolink`, `igi_rssi_th`); the thermal trim masks; the 200 us
  thermal wait; the SWSI poll times.
- Tests: `tests/dm.rs` (8), plus the changed `tests/start.rs` and
  `tests/phy.rs`, and 3 unit tests in `dm`, 1 in `rf`. 108 tests in the
  crate. They cover: parts and gates in Linux's order; every register
  value above, against presets so the masks show; the RF operation log
  (order, masks, values, the 200 us wait); efuse maps through
  `parse_logical` / `parse_phycap` into the trims and the crystal value; a
  blank efuse (no trim writes); a capacitance that reads back differently;
  the SWSI word layout, direct window, busy waits and the 30 us give-up; a
  stuck SWSI and a silent analog block (counted, not fatal); the TX power
  unit writes and their order; the dm init order inside `Start`.
- The simulator gained RF registers per path (masked and full SWSI
  writes, SWSI reads with a "done" delay) and a log of SWSI operations.

## Provenance (Linux rtw89 at 007722b8211f, GPL-2.0 OR BSD-3-Clause)

| Behaviour | Linux |
|---|---|
| Order of the parts, and which calls do nothing | `rtw89_phy_dm_init` (phy.c); `rtw8852c_chip_info` (`support_noise`, `ul_tb_waveform_ctrl`, `cfo_hw_comp`, `xtal_info`, `dig_table`), `rtw8852c_chip_ops`, `rtw89_phy_gen_ax` |
| Plain MMIO for all of it on PCIe | `rtw89_fw_cmd_ofld_alloc_and_get_io_ops` (fw.c: raw I/O unless USB) |
| Thermal meter, trim correction | `rtw89_phy_stat_init`, `rtw89_phy_stat_thermal_update` (phy.c), `rtw8852c_get_thermal`; `DECLARE_EWMA(thermal, 4, 4)` (core.h) |
| bb_sethw | `rtw8852c_bb_sethw`, `rtw8852c_bb_macid_ctrl_init`, `rtw8852c_bb_gpio_init`, `rtw8852c_bb_gpio_trsw`, `rtw8852c_bb_gpio_rfm` |
| TX power registers are valid for one MAC | `rtw89_mac_get_txpwr_cr_ax` (mac.c), `rtw89_mac_txpwr_write32` (mac.h) |
| CCX and IFS-CLM | `rtw89_phy_env_monitor_init`, `rtw89_phy_ccx_top_setting_init`, `rtw89_phy_ifs_clm_setting_init`, `rtw89_phy_ifs_clm_th_update_check`, `rtw89_phy_ifs_clm_set_th_reg`, `rtw89_phy_ccx_us_to_idx`, `rtw89_ccx_regs_ax` |
| PHY status bitmaps | `rtw89_physts_parsing_init`, `rtw89_physts_enable_fail_report`, `rtw89_physts_ie_page_valid`, `rtw89_phy_get_ie_bitmap_addr`, `rtw89_physts_regs_ax` |
| DIG | `rtw89_phy_dig_init`, `rtw89_phy_dig_reset`, `rtw89_phy_dig_para_reset`, `rtw89_phy_dig_dyn_pd_th`, `__rtw89_phy_dig_dyn_pd_th`, `rtw89_phy_dig_cal_under_region`, `rtw89_phy_dig_sdagc_follow_pagc_config`, `rtw89_phy_dig_update_para`; `rtw8852c_dig_regs`; `support_igi` / `support_cckpd` from `rtw89_core_setup_phycap` (core.c) |
| Default channel (2.4 GHz channel 1, 20 MHz) | `rtw89_entity_init` -> `rtw89_config_default_chandef` (chan.c), `rtw89_get_default_chandef` (core.c) |
| CFO | `rtw89_phy_cfo_init`, `rtw89_phy_cfo_set_crystal_cap`, `rtw89_dcfo_comp_init`, `rtw89_cfo_regs_ax`; `rtw89_mac_write_xtal_si_ax`, `rtw89_mac_read_xtal_si_ax` (mac.c) |
| EDCCA | `rtw89_phy_edcca_init`, `rtw8852c_edcca_regs` |
| TX power reference | `rtw8852c_set_txpwr_ctrl`, `rtw8852c_set_txpwr_ref`, `rtw8852c_bb_cal_txpwr_ref` |
| Trims | `rtw8852c_power_trim`, `rtw8852c_thermal_trim`, `rtw8852c_pa_bias_trim` |
| TX power unit and its place | `rtw89_phy_init_bb_reg` (phy.c), `rtw8852c_init_txpwr_unit`, `rtw8852c_set_txpwr_ul_tb_offset`, `rtw8852c_init_tssi_ctrl`, `rtw89_phy_tssi_ctrl_set_bandedge_cfg`, `rtw89_phy_tssi_ctrl_set_fast_mode_cfg`; `rtw89_8852c_tssi_dbw_table` (rtw8852c_table.c) |
| RF read and write | `rtw89_phy_read_rf_v1`, `rtw89_phy_read_rf_a`, `rtw89_phy_read_rf`, `rtw89_phy_write_rf_v1`, `rtw89_phy_write_rf_a`, `rtw89_phy_write_rf`, `rtw89_phy_check_swsi_busy` |
| A masked write reads the register once, then writes | `rtw89_raw_write32_mask` (core.h) |

## Guesses, skips and deviations

No register offset, bit, value or ordering is guessed. The deviations:

1. **The RF calibrations are stepped over, and the two calls after them
   run anyway.** Linux runs `rtw89_chip_rfk_init` between NCTL and the TX
   power reference. Here the TX power reference and the efuse trims run
   without it. The registers they write (BB 0x5804/0x5808/0x7804/0x7808,
   MAC 0xd200, RF 0x43, RF 0x60) are not named in rtw8852c_rfk.c;
   rtw8852c_rfk_table.c (the calibration tables) has not been read, so
   R5c must check that its tables do not expect another order.
2. **A stuck SWSI or analog block is not fatal.** This is Linux's
   behaviour (it logs, drops the write, takes 0xffffffff for a read, and
   leaves an unanswered XTAL SI read at 0), kept on purpose. The counts
   are in `dm::Report::rf_busy_timeouts` and `xtal_timeouts`; the service
   should log them. Earlier stages made XTAL SI timeouts fatal because
   Linux returns the error there.
3. **DIG starts as on a fresh Linux boot.** The CCK lower bound depends on
   `dig->igi_rssi` and on the channel width. Both are taken as Linux has
   them on the first start: `igi_rssi` 0 (zeroed device struct) and the
   default channel (20 MHz). With `igi_rssi` 0 the result is -128 for any
   width. Linux on a second start without reloading the module keeps the
   last `igi_rssi` and would write another value.
4. **SWSI idle is one read.** Linux reads the status word twice per poll
   (once for each busy bit). We read it once and test both bits.
5. **XTAL SI echo not checked.** Linux warns when the offset or data it
   reads back in the control word differs from what it wrote. We do not.
6. **Monitor mode is not handled** in the PHY status bitmaps (Linux adds
   IE9 and IE10 there).
7. **Not ported, because nothing reads it yet:** `rtw89_phy_diag_init`;
   in stat_init the packet statistics, beacon RSSI average, path
   difference and `thermal_prot_lv`; in the env monitor `ccx_manual_ctrl`,
   `ccx_ongoing`, `ccx_rac_lv`, `ccx_period`, `ifs_clm_app`,
   `ifs_clm_mntr_time` (the unit index and thresholds are constants in
   `dm`); in DIG `bypass_dig`, the gain codes, `dyn_pd_max_cnt`,
   `is_linked_pre` and the gain table pointers; in CFO `is_adjust`,
   `divergence_lock_en`, `lock_cnt`, the multi-station mode,
   `apply_compensation`, `residual_cfo_acc`, the timer fields, the
   tracking state and the UL OFDMA mode; `edcca_bak`.
8. **API change:** `Start::new` takes `Option<&efuse::Efuse>` instead of
   `Option<&efuse::Info>`; `Start::with_channel` has a new `dm::Inputs`
   argument.

Unchanged from R4c2: deviations 1-3 and 6-12 there.

## What remains

Of `rtw89_phy_dm_init`, exactly two calls:

- **R5c: `rtw89_chip_rfk_init`** = `rtw8852c_rfk_init`: `lck_init`,
  `dpk_init`, `rck`, `dack`, `rx_dck`, with the `rtw8852c_rfk_table.c`
  parser tables. It goes into the `Part::RfkInit` gate and can use
  `rf::RfIo`. Then `Report::rfk_init_missing` goes away.
- **R5d: `rtw89_chip_cfg_txrx_path`** = `rtw8852c_bb_cfg_txrx_path`, with
  the channel setup (`set_channel`). It goes into the `Part::CfgTxrxPath`
  gate. Then `skip_dm_init` and `Step::DmInitPending` go away.

After that, as before:

1. The C2H receive path (acks, firmware log) on RXQ.
2. `add_interface` commands (role maintain, join info, address CAM, CMAC
   table defaults), then channel setup and `hw_scan`.
3. BT coex notifications; a power-off sequence for the error paths; the
   periodic track work (DIG, CFO, thermal), which will use `dm::State`.

## Needs the real TUF A14

- The thermal meter values (`dm::State::thermal`): plausible, non-zero,
  not 0xff.
- `dm::Report`: `rf_busy_timeouts` and `xtal_timeouts` should be 0;
  `sc_xo` / `sc_xi` should equal the efuse capacitance & 0x7f.
- `State::rpl_offset_base` (what the BB table left in 0x4df0 / 0x6df0).
- Whether the efuse has thermal and PA bias trims (`trim_writes`: 2 for
  the thermal trims plus 4 for the PA bias trims).
