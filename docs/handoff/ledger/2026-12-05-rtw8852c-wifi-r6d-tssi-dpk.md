# Realtek RTL8852CE Wi-Fi, stage R6d: TSSI and DPK

`crates/sex-wifi-rtw` now runs the last two channel calibrations of
Linux's `rtw8852c_rfk_channel`: TSSI (`rtw8852c_tssi`) and DPK
(`rtw8852c_dpk`), and the band-changed hook (`rtw8852c_rfk_band_changed`
→ `rtw8852c_tssi_scan`). Every value is from Linux rtw89 at
007722b8211f. Nothing here has run on the real chip.

New files:

- `src/tssi.rs`: the TSSI register lists (`push_disable`, `push_path`,
  `push_enable`), the TX power tracking tables (`TrkCfg`: firmware element
  18 or the compiled-in `rtw89_8852c_trk_cfg`), the thermal-meter table
  (`Tmeter`, `tmeter_words`) and `TssiState` (base thermal).
- `src/dpk.rs`: DPK as a bounded stepper (`Dpk::new`, `advance`), its
  state (`DpkState`, `Bp`), the one-shot command format and the Linux
  helpers (`order_convert`, `abs12`, `pas_result`, `gl_step`).
- `src/tssi_dpk_regs.rs`: the new register constants under Linux's names
  (reg.h, core.h, fw.h). `scripts/check_rtw_dm_regs.py` checks it too:
  1008 constants match.
- `tests/tssi_dpk.rs`: 13 tests (one reads the real firmware when
  `SEXOS_RTW_FIRMWARE_DIR` is set, as the host gate does).

Changed:

- `src/channel.rs`: stages `Tssi` and `Dpk` (after `Iqk`, before
  `Notify`) and `TssiScan` (after `Exit`); `ChannelState` gains `tssi` and
  `dpk`; `Report` gains `tssi_done`, `dpk_done`, `dpk_rx_dck`,
  `tssi_scan`; `SetChannel::tmeter()`; the TSSI efuse DE is written after
  `_tssi_enable` (`_tssi_set_efuse_to_de`) and `is_tssi_mode` is set as in
  Linux. The DPK soft timeouts are folded into `Report::timeouts` and
  `last_timeout`.
- `src/txpwr.rs`: `Rfe` gains `trk` and `trk_error`.
- `src/txpwr_tables_8852c.rs` + `scripts/gen_rtw8852c_txpwr_tables.py`:
  the generator now also emits `rtw89_8852c_trk_cfg` (the 16
  `delta_swingidx` tables, FNV 0x7718b1f9). Still generated, still pinned
  and SHA-checked; `--check` is up to date.
- `src/iqk.rs`: `push_txck_force`, `push_rxck_force`, `push_disable_rxagc`
  are now free functions so DPK can share them (no behaviour change).
- `src/prog.rs`: `Act::BbKept(reg, mask, slot)` (write a kept value).
- `tests/channel.rs`: the calibration order now includes TSSI and DPK; the
  "IQK never answers" test now also counts the DPK one-shot timeouts.
- `tests/sim/mod.rs`: a DPK model (`DpkSim`): NCTL report byte, sync
  report (R_RPT_COM by selector), gain-loss index, PAS values, k-set in
  R_RPT_PER, sync-error bit per IDL shot; `nctl_never` for dead commands.
- `scripts/wifi_rtw_host_gate.sh`: comment and FAIL message.

## What it does

### Order in a channel switch

`SetChannel` stages: Enter, Mac, Bb, Rf, Txpwr, Exit, [TssiScan], RxDck,
Iqk, Tssi, Dpk, Notify, Done. That is Linux's `__rtw89_set_channel`
(band-changed hook after help exit when the band changed or there was no
active entity) followed by `rtw8852c_rfk_channel` (rx_dck, iqk, tssi, dpk,
`rtw89_rf_ntfy_mcc`). `TssiScan` runs only when the band changed and both
paths are in TSSI mode (`rtw8852c_tssi_scan`'s own check). The first
switch (no band yet) counts as "changed", as Linux's `!entity_active`.

### TSSI

`rtw8852c_tssi` for PHY 0, no DBCC: disable tables (A, B), TSSI mode off;
per path `_tssi_set_sys` (common table, ADC clock 1 for 80 MHz / 2 for
160 MHz, 2.4 or 5 GHz table), `_tssi_ini_txpwr_ctrl_bb(_he_tb)`,
`_tssi_set_dck`, `_tssi_set_bbgain_split`, `_tssi_set_tmeter_tbl`,
`_tssi_slope_cal_org`, `_tssi_set_aligk_default` (2.4/5/6 GHz),
`_tssi_set_slope`, `_tssi_run_slope`; `_tssi_enable` (track, moving
average, enable tables per path; `base_thermal` = thermal average; TSSI
mode on); `_tssi_set_efuse_to_de`. `rtw8852c_tssi_scan` does only
set_sys, set_dck, tmeter, slope_cal_org, aligk.

The thermal table: `thm_ofst[0..32]` = −down[0..29], then down[29]
twice negated; `[63..32]` = up[1..29], then up[29]; packed little-endian
into 16 words per path at R_P0/P1_TSSI_BASE. Efuse thermal 0xff gives
thermal 32 and an all-zero table, as Linux.

### Tracking tables from firmware (element 18)

`TrkCfg::from_firmware` reads `RTW89_FW_ELEMENT_ID_TXPWR_TRK` as
`rtw89_build_txpwr_trk_tbl_from_elm`: bitmap word, reserved word, rows of
30 s8; types 0–3 (6 GHz) take 4 rows, 4–7 (5 GHz) 3, 8–15 (2.4 GHz) 1;
the bitmap must hold all 16 types (0xffff) and the body must be the exact
size. The last element wins. Linux ignores the aid here; so do we.

Real images: `rtw8852c_fw-1.bin` and `rtw8852c_fw-2.bin` each carry one
TXPWR_TRK element, and all 64 rows equal the compiled-in tables
(`real_firmware_tracking_tables` prints this). `rtw8852c_fw.bin` has none,
so the builtin is used.

### DPK

`rtw8852c_dpk` as a stepper: stop TX scheduler, `_wait_rx_mode`, `_dpk`
(bypass check → `_dpk_force_bypass`, else `_dpk_cal_select` with
`_dpk_main` per path: RF setup, `_set_rx_dck`, KIP preset, TX AGC 15 dBm,
test pattern, `_dpk_agc` ≤ 6 rounds and the 200 loop limit,
`_dpk_idl_mpa` with ≤ 5 re-runs on sync error, `_dpk_para_query`,
`_dpk_on`), the restores, KIP clock off, then `rtw8852c_rx_dck` again if
RF 0x95 bit 3 of path A is 1, then TX scheduler resumed. One-shot: command
`id << 8 | (0x19 + path * 0x12)` to R_NCTL_CFG, poll 0xbff8 for 0x55 every
10 us up to 20 ms, 10 us, clear R_NCTL_N1 byte 0.

Note: the 8852C radio table writes RF 0x95 = 0x8, so on this chip the
post-DPK RX DCK runs unless something clears bit 3 (the tests cover both).

## Provenance

| Item | Linux source (007722b8211f) |
|---|---|
| Calibration order, band-changed hook | rtw8852c.c `rtw8852c_rfk_channel`, `rtw8852c_rfk_band_changed`; core.c `__rtw89_set_channel` |
| TSSI lists and tables | rtw8852c_rfk.c `rtw8852c_tssi`, `rtw8852c_tssi_scan`, `_tssi_*`; rtw8852c_rfk_table.c (already generated in R5cd) |
| Thermal table packing | rtw8852c_rfk.c `_tssi_set_tmeter_tbl` |
| trk_cfg fallback | rtw8852c_table.c `rtw89_8852c_trk_cfg`, `_txpwr_track_delta_swingidx_*` |
| Element 18 parse | fw.c `rtw89_build_txpwr_trk_tbl_from_elm`; fw.h `rtw89_fw_txpwr_trk_type` |
| Efuse DE | rtw8852c_rfk.c `_tssi_set_efuse_to_de`, `_tssi_get_ofdm_de`, `_tssi_get_cck_de` (R6b wrote DE at help exit; unchanged) |
| DPK flow, constants, KIP regs, par regs | rtw8852c_rfk.c `_dpk*`, `rtw8852c_dpk`, `dpk_par_regs` |
| DPK register names | reg.h, core.h |
| is_dpk_enable / reload_en | rtw8852c_rfk.c `rtw8852c_dpk_init` (reload off) |

## Deviations, guesses, skips

- **k-set out of range (deviation).** `cur_k_set` = R_RPT_PER bits 31:29
  minus 1 as u8. Linux indexes `dpk_par_regs[kidx][k_set]` with it; a
  read of 0 or ≥ 5 would read past the 4-entry array. We skip that
  register read/write and count `DpkState::kset_invalid`.
- **One-shot and sync results.** Linux ignores the return of
  `_dpk_one_shot` (and of the `_rx_dck_toggle` poll). We go on the same
  way, but each timed-out poll is a named soft timeout in
  `Report::timeouts` / `last_timeout` ("dpk: one-shot D_…", "dpk: wait rx
  mode", "dpk: rx dck toggle").
- **TRK element errors.** Linux fails the probe when element 18 is
  malformed. We keep the builtin tables and record `Rfe::trk_error`; the
  caller can refuse to go on.
- **tmeter band default.** Linux's switch sends `default` to the 2.4 GHz
  rows; the only subband without a case is `RTW89_CH_5G_BAND_2`, which
  Linux never produces and our `Subband` cannot hold, so `TrkCfg::select`
  is an exhaustive match with no default.
- **6 GHz set_sys/dck/slope_cal_org use the 5 GHz tables**, as Linux
  does (only aligk has a 6 GHz table).
- **External PA bypass.** Linux checks `fem.epa_*`, which the 8852C never
  sets; so only the CAV-cut-off-2.4 GHz bypass can trigger.
- **Debug reads** Linux makes only for log lines are `BbPeek`/`RfPeek`
  (read, value unused). `_dpk_read_rxsram` is compiled out
  (RXSRAM_DBG 0) and skipped.
- **TSSI values precomputed.** The thermal table is computed in
  `SetChannel::new` from `Rfe::trk` and the efuse thermal, not at the
  moment of the write; nothing in between changes them.
- **BT coex** notifications (`rtw89_btc_ntfy_wl_rfk`, btc preserve) are
  skipped, as in R6b.
- **Sim model guesses.** The simulated DPK report values (correlation,
  DC, gain loss, PAS, k-set) are chosen to steer the Linux branches; they
  are not chip measurements.

## What remains

- `rtw8852c_rfk_scan` (`rtw8852c_wifi_scan_notify` →
  `_tssi_default_txagc` / hw-scan TSSI save and restore): listed, not done.
- Tracking: `rtw8852c_rfk_track` (`_dpk_track`, `_lck_track`,
  `rx_dck_track`), TSSI tracking, thermal, DIG, CFO watchdogs.
- DPK reload across channels (`is_dpk_reload_en` is false in Linux).
- hw_scan, the TX path, IPS/LPS, BT coex, and the sexnet integration.
- Everything here is host-tested only; no radio.
