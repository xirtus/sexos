# Realtek RTL8852CE Wi-Fi, stage R6b: channel switching (set_channel, RX DCK, IQK)

`crates/sex-wifi-rtw` can now put the chip on a channel. It follows Linux's
`rtw89_set_channel` without DBCC, at 20/40/80/160 MHz on 2.4, 5 and
6 GHz. Then it can run the calibrations of `rtw89_chip_rfk_channel`, as
far as RX DCK and IQK. New modules:

- `chan`: `Chan`, Linux's `struct rtw89_chan`, built as
  `rtw89_chan_create` builds it. It holds the center and primary channel,
  the frequency (cfg80211's `ieee80211_channel_to_freq_khz`), the subband,
  the TX compensation band, `pri_ch_idx`, `pri_sb_idx` and the RFSI band.
  It also has the channel arithmetic the setup uses: `txsc`
  (`rtw89_phy_get_txsc`), `encode_chan_idx` (`rtw89_encode_chan_idx`), and
  the subband to gain-band maps.
- `channel`: `SetChannel`, a bounded stepper. It runs, in this order:
  1. help enter;
  2. `rtw8852c_set_channel`: MAC, BB and RF;
  3. help exit;
  4. optionally (`calibrate`), `rtw89_core_rfk_record`, then
     `rtw8852c_rfk_channel` as far as RX DCK and IQK, then the
     `rtw89_fw_h2c_rf_ntfy_mcc` host command.

  `ChannelState` carries what Linux keeps in `rtwdev` from one switch to
  the next: the RFK state, the IQK state, the `rfk_mcc` table, and the
  last band.
- `iqk`: `Iqk`, `rtw8852c_iqk` for PHY 0 without DBCC (path A, then
  path B), as a bounded stepper.
- `prog`: the small register-program engine that `channel` and `iqk` run
  their lists on. It covers BB, MAC and RF writes, reads that keep their
  value, Linux's read-modify-write forms, CMAC-guarded writes, polls with
  named soft timeouts, and the RFK table rows.
- `channel_regs`: 311 constants under their exact Linux names. Names an
  earlier stage already defines are re-exported with `pub use`.
- `rfk`: `Rfk::rx_dck(avg_thermal, state)`, which runs only the RX DCK
  part of the init calibrations. On a path in TSSI mode, Linux's TSSI
  tracking-off/on writes (`R_P0_TSSI_TRK`) now wrap it, as in
  `_rx_dck`. TSSI mode is always off for now.

Of the four goals, three are done in full: 1 (`Chan`), 4 (`SetChannel`)
and the add_interface wiring in the tests. Goal 2, `set_channel`, is done
except for TX power, which is skipped (see guesses and skips, item 1).
Goal 3, `rfk_channel`, is done for RX DCK and IQK; TSSI and DPK are not
done. Nothing here has run on the real chip.

## What it does

### `SetChannel` (Linux `__rtw89_set_channel` with `rtw8852c_set_channel_help`)

1. **Help enter.** The TX scheduler is stopped
   (`rtw89_mac_stop_sch_tx_v1`, ALL): `R_AX_CTN_DRV_TXEN` is read and
   kept, then the 18 enables are cleared if CMAC is on. Then, in order:
   - PPDU status reports off;
   - DFS off (`R_UPD_P0`);
   - TSSI continuous mode off on A, then B;
   - ADC FIFO reset (`R_ADC_FIFO` 0xf);
   - a 40 us wait;
   - `rtw8852c_bb_reset_en(false)`.
2. **MAC** (`rtw8852c_set_channel_mac`):
   - the RF mode byte;
   - the TX subcarrier word (txsc 20/40/80);
   - the CCK band mode or the CCK-check and RTS-OFDM6 bits.
3. **BB** (`rtw8852c_set_channel_bb`), in five lists:
   - `ctrl_sco_cck` (2.4 GHz), then `ctrl_ch`: gain error and gain offset
     per path, band select, fc0, sco, the CCK coefficients on 2.4 GHz,
     and the channel index;
   - `ctrl_bw`, with `bw_setting` and `edcca_per20_bitmap_sifs`, then the
     CCK enables;
   - spur elimination: CSI tone, NBI or the 160 MHz notch, PD boost, BTG
     BT RX, and the 5 MHz mask;
   - the P80 bits (160 MHz, not CAV), the CDD EVM check, the TXPW resets,
     MUIC, and `ctrl_tx_path_tmac`: MAC select, the 128 MAC-id antenna
     words cleared, and the 12 path registers for the TX path;
   - `bb_reset_all`.
4. **RF** (`rtw8852c_ctrl_bw_ch`):
   - `_ctrl_ch`: RF 0x18 and its 0x10018 shadow per path, each followed
     by 100 us. Linux skips channel numbers it does not tune, and so does
     this code.
   - `_ctrl_bw`: RF 0x18/0x10018 bandwidth and the BB CFCH bandwidth
     copy, plus the CAV path-B fix.
   - `_rxbb_bw`: RX BB and TIA bandwidth.
5. TX power: `rtw89_chip_set_txpwr` belongs here. It is **not done** (see
   guesses and skips, item 1).
6. **Help exit**, in order:
   - PPDU status on (`PPDU_STAT_ON` word, forwarded to the host);
   - ADC on;
   - DFS on;
   - TSSI continuous mode on, with `_tssi_set_efuse_to_de` for both paths
     each time (as Linux does);
   - `bb_reset_en(true)`;
   - the TX scheduler enables written back.
7. `rtw89_chip_rfk_band_changed` is `rtw8852c_tssi_scan`. It returns at
   once while TSSI mode is off on path A or B, which is always the case
   here, so nothing is written.
8. With `calibrate` (Linux runs this at `rtw89_core_sta_link_add`, not at
   `set_channel`):
   - `rtw8852c_mcc_get_ch_info`, then the RFK record reads (RR_CFGCH,
     RR_VCO, RR_SYNFB per path);
   - RX DCK (`rtw8852c_rx_dck(phy, false)`);
   - IQK;
   - `rtw89_fw_h2c_rf_ntfy_mcc` in the v0 layout. Every 8852C firmware has
     RFK_NTFY_MCC_V0. The command asks for no ack.

`SetChannel::report` gives:

- the saved TX enables;
- the guarded writes skipped with CMAC off;
- the poll timeouts and the last one's name;
- the RF busy timeouts;
- the TX path;
- the done flags and the command count.

### `Iqk` (Linux `rtw8852c_iqk` → `_iqk`)

The order is:

1. Stop the scheduler.
2. Wait for RX mode on both paths: RF 0x00 bits 19:16 not 2, polled every
   2 us for up to 5 ms.
3. `_iqk_init`.
4. Per path, `_doiqk`:
   - the channel info registers;
   - the 8 BB and 7 RF registers saved;
   - `_iqk_macbb_setting`, `_iqk_preset`, `_iqk_txk_setting`;
   - `_iqk_lok`: coarse, VBUF, fine, VBUF, then the two check reads;
   - `_txk_group_sel` (3 groups);
   - `_iqk_rxk_setting` and `_rxk_group_sel` (4 groups);
   - `_iqk_info_iqk`;
   - `_iqk_restore`, `_iqk_afebb_restore`;
   - the saved registers restored.
5. Resume the scheduler.

Each `_iqk_one_shot`:

1. writes the RFC control bit;
2. writes the NCTL command;
3. waits 15 us;
4. polls BB 0xbff8 byte 0 for 0x55 (1 us, 8.2 ms);
5. clears the R_NCTL_N1 byte;
6. reads R_NCTL_RPT;
7. clears the RFC bit.

Linux's `_iqk_check_cal` returns false whatever the poll saw. So the
wideband results are always taken (`0x40000000`), and the narrow-band
paths of `_iqk_by_path` never run. A poll that times out is counted and
named, and the calibration goes on, as in Linux.

## Checks

- `scripts/check_rtw_dm_regs.py` now also reads `channel_regs.rs`:
  834 constants match the pinned headers. The two new `rfk_regs`
  constants are among them. The gate fetched the headers and passed.
- Compared by eye, because Linux keeps them in .c files or enums:
  - the 8852C tables in rtw8852c.c: SCO barker/CCK thresholds, CCK
    coefficients, BB gain LNA/TIA/bypass/op1dB registers and masks, the
    NBI, TSSI TRK/EN and TSSI DE registers;
  - the `rtw89_ch_base_table`;
  - the IQK constants in rtw8852c_rfk.c: the RXK/TXK gain tables, the
    backup register lists, the one-shot command words, the ADC/DAC clock
    enums, the RXCK table, IQK_VER 0x2a, NCTL_VER 0xd;
  - the `enum rtw89_sc_offset`, `rtw89_subband`, `rtw89_tx_comp_band` and
    `rtw89_rf_path_bit` values;
  - the H2C ids of `rtw89_fw_h2c_rf_ntfy_mcc`;
  - the delays: 40 us, 100 us, 1 us, 15 us, 200 us, 10 us.
- Tests: `tests/channel.rs` (10 tests) and 2 unit tests (`channel`,
  `iqk`). The crate has 144 tests; it had 132 before. The expected values
  are worked out by hand from Linux, not computed with the crate's
  helpers. They cover:
  - `Chan::new` for each band and width, including 4.9 GHz and 6 GHz
    channel 2, every subband boundary, our refusals, and txsc /
    channel-index values;
  - the switch after start + `AddInterface` on the same link. For 2.4 GHz
    ch 1/20, 5 GHz ch 36/80 (center 42) and 6 GHz ch 37/160 (center 47),
    it checks the end values of:
    - the MAC RF mode, the subcarrier word and the rate check;
    - SCO thresholds, band select, fc0, sco, the CCK coefficients, the
      channel index, BW set and the primary index;
    - CCK on/off, CSI/NBI, BT share, the 5 MHz mask, P80, CDD, MUIC;
    - the TX path registers;
    - RF 0x18 and 0x10018 per path, RX BB/TIA, the BB CFCH bandwidth;
    - the help exit values;
  - the TX enables saved and written back;
  - the first help-enter writes in order;
  - the TSSI DE values, including a negative one;
  - CMAC off, where the four guarded parts are skipped and counted;
  - the calibration order: record → RX DCK on both paths → IQK → notice.
    The test checks the exact NCTL command sequence (24 commands at
    80 MHz), the IQK channel registers and results, the saved registers
    being back, and the H2C header and payload bytes;
  - the RFK table lookup: an idle entry is replaced, an existing entry is
    reused, and table 1 reaches IQK's preset;
  - an NCTL engine that never answers: 24 named soft timeouts of 8.2 ms
    each, the calibration still completes, and the notice is sent.
- The simulator gained an IQK engine. With `nctl_ok`, set by
  `rfk_ready`, BB 0xbff8 reads 0x55. NCTL commands are logged.

## Provenance (Linux rtw89 at 007722b8211f, GPL-2.0 OR BSD-3-Clause)

| Behaviour | Linux |
|---|---|
| Channel description | `rtw89_chan_create`, `rtw89_get_subband_type`, `rtw89_get_tx_comp_band`, `rtw89_get_primary_chan_idx`, `rtw89_get_primary_sb_idx` (chan.c); `ieee80211_channel_to_freq_khz` (net/wireless/util.c) |
| Default channel | `rtw89_config_default_chandef` (core.c) |
| txsc, channel index | `rtw89_phy_get_txsc`, `rtw89_encode_chan_idx`, `rtw89_ch_base_table` (phy.c) |
| Order of a switch | `__rtw89_set_channel`, `rtw89_set_channel_help` (core.c) |
| Help enter / exit | `rtw8852c_set_channel_help`, `rtw8852c_dfs_en`, `rtw8852c_adc_en`, `rtw8852c_bb_reset_en` (rtw8852c.c); `rtw89_mac_stop_sch_tx_v1`, `rtw89_mac_resume_sch_tx_v1`, `rtw89_set_hw_sch_tx_en_v1`, `rtw89_mac_cfg_ppdu_status_ax`, `rtw89_mac_check_mac_en_ax` (mac.c) |
| TSSI continuous mode, DE | `rtw8852c_tssi_cont_en_phyidx`, `rtw8852c_tssi_cont_en`, `_tssi_set_efuse_to_de`, `_tssi_get_cck_group`, `_tssi_get_ofdm_group`, `_tssi_get_6g_ofdm_group`, `_tssi_get_trim_group`, `_tssi_get_6g_trim_group`, `_tssi_get_ofdm_de`, `_tssi_get_ofdm_trim_de` (rtw8852c_rfk.c) |
| MAC part | `rtw8852c_set_channel_mac` (rtw8852c.c) |
| BB part | `rtw8852c_set_channel_bb`, `rtw8852c_ctrl_sco_cck`, `rtw8852c_ctrl_ch`, `rtw8852c_set_gain_error`, `rtw8852c_set_gain_offset`, `rtw8852c_ctrl_bw`, `rtw8852c_bw_setting`, `rtw8852c_edcca_per20_bitmap_sifs`, `rtw8852c_spur_elimination`, `rtw8852c_spur_freq`, `rtw8852c_set_csi_tone_idx`, `rtw8852c_set_nbi_tone_idx`, `rtw8852c_spur_notch`, `rtw8852c_ctrl_btg_bt_rx`, `rtw8852c_5m_mask`, `rtw8852c_ctrl_tx_path_tmac`, `rtw8852c_bb_reset_all` (rtw8852c.c); `rtw89_subband_to_bb_gain_band`, `rtw89_subband_to_gain_offset_band_of_ofdm` (core.h, phy.c) |
| RF part | `rtw8852c_set_channel_rf`, `rtw8852c_ctrl_bw_ch`, `_ctrl_ch`, `_ch_setting`, `_ctrl_bw`, `_bw_setting`, `_rxbb_bw`, `_set_rxbb_bw`, `_set_tia_bw`, `_kpath` (rtw8852c_rfk.c) |
| Band changed | `rtw89_chip_rfk_band_changed`, `rtw8852c_rfk_band_changed`, `rtw8852c_tssi_scan` |
| Calibration order | `rtw89_chip_rfk_channel`, `rtw89_core_rfk_record` (core.c), `rtw8852c_rfk_channel` (rtw8852c.c); called from `rtw89_core_sta_link_add` |
| RFK channel table | `rtw8852c_mcc_get_ch_info` (rtw8852c_rfk.c), `rtw89_rfk_chan_lookup`, `rfk_chan_is_equivalent` (phy.c); cleared in `rtw8852c_rfk_init` |
| RX DCK | `rtw8852c_rx_dck`, `_rx_dck` (rtw8852c_rfk.c), as at init (R5c/d) plus the TSSI tracking wrap |
| IQK | `rtw8852c_iqk`, `_iqk`, `_iqk_init`, `_iqk_get_ch_info`, `_doiqk`, `_wait_rx_mode`, `_rfk_backup_*`/`_rfk_restore_*`, `_iqk_macbb_setting`, `_iqk_preset`, `_iqk_by_path`, `_iqk_txk_setting`, `_iqk_lok`, `_lok_finetune_check`, `_txk_group_sel`, `_iqk_rxk_setting`, `_rxk_group_sel`, `_iqk_info_iqk`, `_iqk_restore`, `_iqk_afebb_restore`, `_iqk_one_shot`, `_iqk_check_cal`, `rtw8852c_txck_force`, `rtw8852c_rxck_force`, `rtw8852c_disable_rxagc` (rtw8852c_rfk.c, rtw8852c.c); `rtw8852c_iqk_rxk_cfg_defs`, `rtw8852c_iqk_afebb_restore_defs_*` (rtw8852c_rfk_table.c) |
| Notice to the firmware | `rtw89_fw_h2c_rf_ntfy_mcc`, `struct rtw89_fw_h2c_rf_get_mccch` (fw.c, fw.h); `RFK_NTFY_MCC_V0` in `fw_feat_tbl` |
| Poll counting | `poll_timeout_us_atomic` (include/linux/iopoll.h) |

## Guesses, skips and deviations

No register offset, bit, value, delay, retry count, table or ordering is
guessed.

Skips (what is missing from the goal):

1. **TX power (`rtw89_chip_set_txpwr` → `rtw8852c_set_txpwr`) is not
   done.** It needs:
   - the TX power by-rate, limit and limit-RU tables (several thousand
     entries in rtw8852c_table.c);
   - regulatory domain selection (`rtw89_regd_*`, the country code from
     the efuse, the 6 GHz power type);
   - SAR and TAS.

   The switch stops cleanly before it: help exit follows the RF part
   directly, and a comment marks the place. Until it is done, the TX
   power registers keep what the start's "TX power reference" wrote,
   which is not a usable TX power.
2. **TSSI (`rtw8852c_tssi`) is not done.** It needs:
   - the thermal tracking tables `rtw89_8852c_trk_cfg` (delta-swing
     tables per band and subband);
   - the TSSI DE writes per rate (done here only for the help exit);
   - the alignment tables;
   - `_tssi_alimentk`.

   `is_tssi_mode` therefore stays false. As in Linux, that turns
   `tssi_scan` and RX DCK's TSSI wrap into no-ops.
3. **DPK (`rtw8852c_dpk`) is not done.** It is about 1000 lines of
   Linux with heavy decision logic (gain loss, PA scan, sync, the reload
   path). It should be its own stage.
4. **BT coex is not told** (`rtw89_btc_ntfy_conn_rfk`,
   `rtw89_btc_ntfy_preserve_bt_time`, `rtw89_btc_ntfy_wl_rfk` inside
   IQK/RX DCK, and `rtw89_btc_ntfy_switch_band` after a band change).
   There is no coex module yet. Linux would hold BT off the air during
   the calibrations; here nothing is told.

Deviations:

5. **`calibrate` is a flag on `SetChannel`.** Linux runs
   `rtw89_chip_rfk_channel` from `rtw89_core_sta_link_add` (and on MLO
   link changes), not from `set_channel`. `SetChannel` composes the two
   in Linux's order for the caller. The service should pass
   `calibrate = true` when it adds the station link (association), and
   `false` for a scan or a bare channel change.
6. **`Chan::new` checks the caller's numbers** (`ChanError`): a channel
   with no frequency, or a primary channel outside the bandwidth, is
   refused. Linux trusts mac80211's chandef.
7. **The RFK record reads are done** (Linux makes them for its debug
   record). They are kept in the order and with the masks Linux uses, and
   the values are dropped.
8. **The 128 `R_AX_MACID_ANT_TABLE` words are cleared in one act**
   (`Act::MacFill`), still one write per word in Linux's order, inside one
   bounded call.
9. **The RFK channel lookup assumes one channel context.** Linux iterates
   the active channel contexts; with one, the only active channel is the
   one being set, and the result is the same (tested).
10. **IQK's narrow-band paths are not written.** They are unreachable,
    because `_iqk_check_cal` always returns false.
11. **`Act::RfKept` writes a value read earlier in the same list.** This
    replaces Linux's local variables (`rf_reg18`, `bkrf0`, the CHTR
    reads). Read and write are in Linux's order.
12. **Poll results and kept values are positional in each list.** This
    is an implementation detail. The `iqk`/`channel` code reads them by
    index after a list ends.

Unchanged: R6a's deviations 4-13, R5c/d's 2-8, R5a/b's 2-8, R4c2's 1-3
and 6-12.

**Earlier code:** no bug found. One cosmetic fix: `prog.rs` kept a
duplicate assert. That code is new to this stage.

## What remains

1. Of this stage's goal: TX power (skip 1), TSSI (skip 2) and DPK
   (skip 3), each with its tables.
2. Tracking work: `rtw8852c_rfk_track` (DPK track, LCK track, RX DCK
   track), TSSI thermal tracking, DIG, CFO, and the thermal meter
   (`dm::ThermalAvg` is there).
3. `hw_scan`: scan offload commands, their C2H events, and the channel
   list. `rtw8852c_rfk_scan` (`wifi_scan_notify`) goes with it.
4. The TX path: TX descriptors and rings ACH0-7 / CH8, with release
   reports matched to them.
5. Association: port update for an associated station, join info and
   address CAM with the BSSID, the peer's CMAC table, rate adaptation,
   security CAM, then `rtw89_chip_rfk_channel` (`calibrate = true`).
6. Power off for the error paths, `remove_interface`, IPS/LPS.
7. BT coex, including the RFK notifications in skip 4.
8. Service integration in sexnet: lease, interrupts, the polling loop
   (`Start`, `AddInterface`, `SetChannel`, `poll_rx`), frames to and from
   `sex-wifi`.

## Needs the real TUF A14

- After a switch:
  - `report.timeouts` is 0;
  - `report.rf_busy_timeouts` is 0;
  - `report.cmac_off` is 0.
- `R_AX_CTN_DRV_TXEN` reads back the same before and after.
- RF 0x18 on both paths reads back the channel, band and bandwidth that
  were set.
- IQK:
  - NCTL answers 0x55 within 8.2 ms for every one-shot;
  - how long each one-shot takes;
  - the LOK check reads (`IqkState::lok_fail`) on a real channel;
  - `bp_txkresult` / `bp_rxkresult` (R_TXIQC / R_RXIQC) after IQK.
- RX DCK on a channel: `rfk::State::rx_dck_timeout` stays false.
- The firmware takes `rf_ntfy_mcc` without complaint; no C2H rejection
  arrives.
- Received frames on a 5 GHz 80 MHz channel once the RX path is wired.
  This is the first end-to-end proof that the channel is right.
