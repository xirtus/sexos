# Realtek RTL8852CE Wi-Fi, stage R4c2: the start sequence after the MAC init

`crates/sex-wifi-rtw` gains `start`, which runs everything Linux rtw89
`rtw89_core_start` does for the RTL8852CE over PCIe (one MAC, no DBCC)
after the firmware is up, in Linux's order, except the PHY "dm init", which
is a marked gap. It also gains the fixed host commands of that sequence
(`h2c`), and fixes the host-command header (see "Fix to earlier code").

## What it does

`start::Stage` is the order. `Boot` and `Efuse` come first and are inputs:
`Start::new(&boot, Some(&efuse_info), tables, cut, cfg)` returns
`Error::NotReady(Stage::Boot)` until the boot has finished and
`NotReady(Stage::Efuse)` without the parsed efuse. A finished `Boot` hands
its firmware-command channel over with the new `Boot::channel()` (ring
position, layout, bus base). `Start::with_channel` takes the pieces
directly. So the orchestrator starts at "firmware ready, efuse parsed"; it
does not drive `Boot` or the efuse read itself.

`Start::advance(mmio, dma, store, now)` runs one bounded step per call and
returns after every stage change, so the service can log each stage.

| Stage | Work |
|---|---|
| `MacInit` | R4c1 `init::Init`, unchanged. |
| `PostInit` | If LTR is enabled for the device (`Config::ltr_enabled`, PCIe Device Control 2 bit 10, read by the service): `ltr_set`. It reads LTR_CTRL_0, LTR_CTRL_1, LTR_DEC_CTRL, LTR_LATENCY_IDX3, LTR_LATENCY_IDX0 and fails on 0xffffffff or 0xeaeaeaea; then sets LTR_CTRL_0 HW_EN \| WD_NOEMP_CHK_V1, idle timer index 7 (3.2 ms), LTR_CTRL_1 RX0/RX1 thresholds 0x28, LTR_DEC_CTRL \|= HW_DEC_EN with space index 2 (500 us), LATENCY_IDX3 = 0x90039003, LATENCY_IDX0 = 0x880b880b. Then `POST_INIT_DMA`: clear DMA_STOP1 bits 18:8 (ACH0-7, CH8, CH9, CH12), clear DMA_STOP2 bits 1:0 (CH10, CH11), clear DMA_STOP1 STOP_WPDMA \| STOP_PCIEIO. |
| `OfldCfg` | Host command MAC / FW_OFLD (9) / OFLD_CFG (0x14), done ack, payload `09 00 00 00 5e 00 00 00`. It is the first command after the download, so it carries sequence 0. |
| `BbRfReset` | `DISABLE_BB_RF` (clear WLRF_CTRL AFC_AFEDIG, byte-clear SYS_FUNC_EN bits 1:0), then R4c1's `init::ENABLE_BB_RF`. |
| `BbTables`, `RfTables` | R4b `phy::PhyInit`: BB table, BB gain table, BB reset; then radio B and radio A, each followed by its RF-register pages to the firmware, which `Start` now sends itself (OUTSRC / RF_REG_B or _A / page). `bb_postinit` is NULL on the 8852C, so nothing sits between the BB and RF tables. |
| `DmInit` | **NOT YET.** Runs only R4b's `phy::Nctl` (the NCTL table, which Linux runs inside `rtw89_phy_dm_init`). Then `advance` returns `Step::DmInitPending` and does nothing more until the caller calls `skip_dm_init()`. That call is refused with `Error::OutOfOrder` anywhere else. `Report::dm_init_skipped` records it. |
| `MacBands` | `MAC_BANDS`: check CMAC on; PPDU_STAT = 0x2b (RPT_EN, APP_MAC_INFO, APP_PLCP_HDR, RPT_CRC32, whole word); HW_RPT_FWD PPDU status = host (1); AGG_LEN_HT_0 (two 16-bit read-modify-writes): RTS TX time threshold 2, length threshold 255. EDCCA mode and PHY report setup do nothing on an 802.11ax chip. |
| `HciStart` | `HCI_START`: PCIE_HIMR00_V1 (0x30b0) = 0x23000000, HIMR0 (0x1a0) = 0x00600000, HAXI_HIMR00 (0x10b0) = 0x001e0007, HIMR1 (0x1a8) = 0x4, in that order. |
| `FwLog` | Host command MAC / FW_INFO (0) / LOG_CFG (0), no acks, 12 bytes: level LOUD (4), path C2H (bit 1), components 0 (`Config::fw_log` off, Linux's default) or 0x14001806. |
| `BaCam` | Eight host commands MAC / BA_CAM (0xc) / MAC_BA_CAM (0), done ack: word 0 = valid, word 1 = entry index 8+n in 31:28 and uid n in 7:0. |
| `Running` | `advance` returns `Step::Done`. |

Host commands share one sequence counter from 0 (`Start::h2c_seq()` gives
the next one for whatever follows). The receive ack is asked for on every
fourth sequence number. Nothing waits for an ack.

Errors name where the sequence stopped: `MacInit(init::Error)`,
`Step(stage, seq::Error)`, `Check(stage, what, value)`,
`RingStalled(stage)`, `Ring(stage, TxError)`, `OutOfOrder { at, wanted }`.

New register names are in `start_regs` (Linux name without `R_AX_`/`B_AX_`).
45 of them were compared by script with the pinned reg.h / pci.h.
B_AX_TX_STOP1_MASK (a multi-line macro) and the 11 values that are
function-local defines, literals in the Linux function, or PCI standard
(`MAC_AX_*_TH_*`, the LTR literals, PCI_EXP_DEVCTL2) were compared by eye.

`tests/start.rs` has 8 tests on the simulated chip, all from a full
firmware boot: every stage in order with Linux's register values and write
order; the command stream (count, order, sequence numbers, classes); packet
bytes against hand-derived arrays; out-of-order refusals; LTR off; a dead
LTR register; stuck waits naming stage and step (analog block during the
MAC init and during the BB/RF reset, CMAC gone at the PPDU status check); a
firmware that stops taking commands. The simulator needed no change.

## Fix to earlier code (R3/R4b)

`h2c::Header::encode` put "ack on receive" and "ack when done" in header
word 0 bits 14 and 15. Linux (fw.h `H2C_HDR_REC_ACK` BIT(14),
`H2C_HDR_DONE_ACK` BIT(15), used on `hdr1` in `rtw89_h2c_pkt_set_hdr`) has
them in **word 1**, next to the length. In word 0 those bits are part of
the function field (15:8). The download header never sets them, so the boot
was not affected. The R4b RF-register page was: on every fourth sequence
number its function (the page number) would have been sent with 0x40 added.
`encode`/`decode` are fixed, `Header::command` applies the every-fourth
rule, and the two tests that encoded the old layout (`tests/pcie.rs`,
`tests/phy.rs`) are corrected.

## Provenance (Linux rtw89 at 007722b8211f, GPL-2.0 OR BSD-3-Clause)

| Behaviour | Linux |
|---|---|
| Overall order | `rtw89_core_start` (core.c), `rtw89_mac_init` (mac.c) |
| No BA CAM command in the MAC init | `rtw89_mac_feat_init` (only BACAM_V1 / G7) |
| Post-init: LTR, TX DMA on, PCIe I/O release; 8852A/B-only parts skipped | `rtw89_pci_ops_mac_post_init_ax` (pci.c) |
| LTR variant and values; dead-register check; LTR-enabled test | `rtw8852c_pci_info.ltr_set = rtw89_pci_ltr_set_v1` (rtw8852ce.c), `rtw89_pci_ltr_is_err_reg_val` (pci.h), `rtw89_pci_dev_ltr_enabled` |
| TX DMA stop masks | `rtw89_pci_ctrl_txdma_ch_ax`; `rtw8852c_pci_info.dma_stop1 = {R_AX_HAXI_DMA_STOP1, B_AX_TX_STOP1_MASK}`, `.dma_stop2 = {R_AX_HAXI_DMA_STOP2, B_AX_TX_STOP2_ALL}` |
| No early commands on a normal start | `rtw89_fw_send_all_early_h2c` (fw.c); the list is filled only by `rtw89_debug_priv_early_h2c_set` (debug.c, debugfs) |
| Offload config bytes, class, function, acks | `rtw89_fw_h2c_set_ofld_cfg`, H2C_OFLD_CFG_LEN (fw.c), H2C_CL_MAC_FW_OFLD, H2C_FUNC_OFLD_CFG (fw.h) |
| Header layout, every-fourth receive ack, sequence restart at 0 | `rtw89_h2c_pkt_set_hdr`, H2C_HDR_* (fw.h); `fw_info->h2c_seq = 0` at the end of `__rtw89_fw_download` |
| Commands are not waited for | `rtw89_h2c_tx` (core.c) |
| BB/RF reset = disable then enable | `rtw89_chip_reset_bb_rf` (mac.h), `rtw8852c_mac_disable_bb_rf`, `rtw8852c_mac_enable_bb_rf` |
| Nothing between BB and RF tables | `rtw8852c_chip_ops.bb_postinit = NULL` |
| Table order | `rtw89_phy_init_bb_reg`, `rtw89_phy_init_rf_reg` (phy.c); R4b ledger |
| EDCCA mode, PHY report: nothing | `rtw89_mac_gen_ax.set_edcca_mode = NULL`, `.cfg_phy_rpt = NULL` (mac.c) |
| PPDU status | `rtw89_mac_cfg_ppdu_status_ax`, RTW89_PRPT_DEST_HOST |
| RTS threshold | `__rtw89_mac_update_rts_threshold` (`agg_len_ht = R_AX_AGG_LEN_HT_0`), MAC_AX_*_TH_*; default `rts_threshold = (u32)-1` from cfg80211 `wiphy_new_nm` (net/wireless/core.c, same commit) |
| Interrupt variant, masks, write order | `rtw8852c_pci_info.config_intr_mask = rtw89_pci_config_intr_mask_v1`, `.enable_intr = rtw89_pci_enable_intr_v1`; `rtw89_pci_default_intr_mask_v1`; `rtw89_pci_ops_start` -> `rtw89_pci_enable_intr_lock` |
| Nothing for 8852C | `rfk_init_late = NULL`; `rtw89_tas_fw_timer_enable` returns on AX chips (sar.c) |
| Firmware log command | `rtw89_fw_h2c_fw_log`, H2C_LOG_CFG_LEN, SET_LOG_CFG_*, `enum rtw89_fw_log_level/_path/_comp` |
| BA CAM commands | `rtw89_fw_h2c_init_ba_cam` (fw.h), `rtw89_fw_h2c_init_dynamic_ba_cam_v0_ext`, `rtw89_fw_h2c_init_ba_cam_v0_ext`, RTW89_H2C_BA_CAM_W*; `bacam_num = 8`, `bacam_dynamic_num = 8`, `bacam_ver = RTW89_BACAM_V0_EXT` |

## Guesses, skips and deviations

No register offset, bit, value or command byte is guessed. The deviations:

1. **`H2C_RING_WAIT_US` (100 ms) is our own number.** Linux fails a
   command at once when CH12 has no free entry ("no tx fwcmd resource")
   and its callers here ignore the failure. We wait up to 100 ms for the
   ring to drain, then fail the start with `RingStalled(stage)`.
2. **Command failures are fatal here.** Linux ignores the return value of
   the offload config, firmware log and BA CAM commands and only warns
   when an RF page fails.
3. **Sequence numbers have no gaps.** Linux's BT-coex notifications and the
   dm init send commands in between; ours are numbered consecutively.
4. **dm init is skipped** (inventory below). Only NCTL runs, and it runs
   before the rest of dm init exists. In Linux it comes after the DIG/CFO/
   EDCCA/antenna setup and before `rfk_init`.
5. **`rtw8852c_init_txpwr_unit` still not run** between the BB table and
   the BB gain table (R4b's deviation 1, unchanged; plain writes, belongs
   with tx power).
6. **`rtw89_phy_init_bb_afe` not run.** It runs before the firmware
   download and only when the firmware file has an AFE element. Whether
   the 8852C files carry one has not been checked.
7. **BT coex not notified**: `rtw89_btc_ntfy_poweron`, `rtw89_btc_ntfy_init
   (BTC_MODE_NORMAL)`, `rtw89_btc_ntfy_radio_state(BTC_RFCTRL_WL_ON)`.
   coex.c was not read.
8. **RTS threshold is the default only.** `rts_thresholds(Some(n))`
   computes Linux's values for a set threshold, but the step table writes
   the default.
9. **Interrupt masks are written with no handler check.** Linux enables
   NAPI first. The service must have its interrupt path (or polling with
   the line masked at the controller) ready before it lets the sequence
   reach `HciStart`. The low-power and recovery mask sets are not ported.
10. **Error path.** On a failed `rtw89_mac_init` Linux powers the MAC off.
    Here the caller gets the error; there is still no power-off sequence.
11. **LTR runs at the start of `PostInit`** as in Linux, but the
    "LTR enabled" bit comes from the caller, not from config space.
12. **Not started:** the periodic track work and its PS twin, which Linux
    queues after `hci_start`.

## Inventory: `rtw89_phy_dm_init` for the 8852C (not implemented)

Sizes are Linux source lines of the function bodies, callees included
where they were read. "Plain" = register writes only. "Loop" = polls or
iterates on what the chip reports.

| # | Call | 8852C target | Size | Kind |
|---|---|---|---|---|
| 1 | `rtw89_phy_stat_init` | thermal averages, packet stats; `rtw89_phy_stat_thermal_update` reads the thermal meter per path | ~45 | state + RF reads |
| 2 | `rtw89_chip_bb_sethw` | `rtw8852c_bb_sethw`: `bb_gpio_init` (RFM/TRSW pin maps), `bb_macid_ctrl_init`, a few BB writes | ~120 | plain |
| 3 | `rtw89_phy_diag_init` | software state | 7 | none |
| 4 | `rtw89_phy_env_monitor_init` | CCX top setting, IFS-CLM thresholds | ~95 | plain |
| 5 | `rtw89_phy_nhm_setting_init` | NHM setup | ~25 | plain |
| 6 | `rtw89_physts_parsing_init` | PHY status IE bitmaps (read-modify-write per IE page), fail report, header 2 | ~90 | plain |
| 7 | `rtw89_phy_dig_init` | DIG reset, gain parameters from `phy::BbGain` | ~50 | plain + state |
| 8 | `rtw89_phy_cfo_init` | crystal cap from the efuse through XTAL SI, DCFO compensation | ~110 | plain (XTAL SI waits) |
| 9 | `rtw89_phy_bb_wrap_init` | NULL for AX | 0 | none |
| 10 | `rtw89_phy_edcca_init` | EDCCA registers (`rtw8852c` edcca_regs) | ~35 | plain |
| 11 | `rtw89_phy_ch_info_init` | NULL for AX | 0 | none |
| 12 | `rtw89_phy_ul_tb_info_init` | returns (`ul_tb_waveform_ctrl = false`) | 0 | none |
| 13 | `rtw89_phy_antdiv_init`, `_set_ant` | returns unless the board has antenna diversity (`hal->ant_diversity`) | ~65 | plain, usually none |
| 14 | `rtw89_chip_rfe_gpio`, `rtw89_chip_rfk_hw_init` | NULL | 0 | none |
| 15 | `rtw89_phy_init_rf_nctl` | **done** (`phy::Nctl`) | - | - |
| 16 | `rtw89_chip_rfk_init` | `rtw8852c_rfk_init`: `lck_init` (thermal per path), `dpk_init` (state), `rck` (RC calibration: poll per path), `dack` (`_dac_cal`: ADDCK, DRCK, DACK for S0/S1 with polls, backups and reloads, plus `rtw8852c_rfk_table.c` parser tables not yet fetched), `rx_dck` (per path, toggle + poll, re-K check, recover) | ~600 + tables | **calibration loops** |
| 17 | `rtw89_chip_set_txpwr_ctrl` | `rtw8852c_set_txpwr_ref` | ~65 | plain |
| 18 | `rtw89_chip_power_trim` | `rtw8852c_thermal_trim`, `rtw8852c_pa_bias_trim` from the efuse phycap (parsed in R4a) | ~60 | plain (RF writes) |
| 19 | `rtw89_chip_cfg_txrx_path` | `rtw8852c_bb_cfg_txrx_path` / `_cfg_rx_path` (2x2), depends on the current channel's band | ~140 | plain, needs channel state |

Proposed split:

- **R5a, dm init plain part 1:** 2, 4, 5, 6, 10 (BB writes only), plus
  `rtw8852c_init_txpwr_unit` in its Linux place.
- **R5b, dm init plain part 2:** 1, 7, 8, 17, 18 (efuse, XTAL SI, RF reads,
  BB gain state).
- **R5c, RFK init:** 16, one calibration per sub-stage (RCK, DACK, RX DCK),
  with the parser tables generated like the R4b tables. Needs an RF read
  path (`rtw89_phy_read_rf_v1`).
- **R5d:** 19 with the channel setup (`set_channel`), since it reads the
  current channel.

Also not implemented, only listed:

- `rtw89_chip_rfk_init_late`: NULL on the 8852C, nothing to do.
- BT coex: `rtw89_btc_ntfy_poweron`, `rtw89_btc_ntfy_init`,
  `rtw89_btc_ntfy_radio_state`, and `rtw89_btc_ntfy_wl_rfk` /
  `rtw89_btc_phymap` around each calibration.

## Needs the real TUF A14

- Whether the firmware accepts the command stream (done acks arrive as C2H
  on RXQ; nothing reads them yet). Log `Report::h2c_sent`.
- The LTR register values before the setup, and the Device Control 2 bit.
- Interrupt behaviour once the masks are on.

## Next

1. dm init stages R5a-R5d above; then remove `skip_dm_init`.
2. The C2H receive path (acks, firmware log) on RXQ.
3. `add_interface` commands (role maintain, join info, address CAM, CMAC
   table defaults), then channel setup and `hw_scan`.
4. A power-off sequence for the error paths.
