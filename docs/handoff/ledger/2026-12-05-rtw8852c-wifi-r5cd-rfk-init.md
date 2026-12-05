# Realtek RTL8852CE Wi-Fi, stages R5c and R5d: RF calibrations at init, TX/RX path setup

`crates/sex-wifi-rtw` gains `rfk` (what Linux rtw89 `rtw8852c_rfk_init`
runs: RCK, DACK, RX DCK), `rfk_tables_8852c` (the calibration tables,
generated), `rfk_regs` (their registers under their exact Linux names), and
`rtw8852c_bb_cfg_txrx_path` in `dm`. With that `rtw89_phy_dm_init` is
complete for the 8852C. `Start` runs it all in Linux's order and reaches
`Running` by itself: `Step::DmInitPending` and `skip_dm_init()` are gone.

Nothing here has run on the real chip yet (see "Needs the real TUF A14").

## What it does

### R5c: `rtw89_chip_rfk_init` = `rtw8852c_rfk_init` (`rfk::Rfk`)

`dm::Part::RfkInit` is now a part the dm init runs itself (it was a gate).
`Rfk::new(avg_thermal)` does the lines of `rtw8852c_rfk_init` that touch no
register; `Rfk::advance` then runs the three calibrations. None of them
reads the channel.

| Step | Work |
|---|---|
| State reset | `is_tssi_mode` off for both paths. `rtw8852c_lck_init`: `lck_thermal` = the thermal averages stat_init left. `rtw8852c_dpk_init`: DPK enabled, reload off. (`rfk_mcc` is cleared in Linux; nothing here keeps it yet.) |
| `rtw8852c_rck`, path A then B | Read RF 0x05 (whole). RF 0x05 bit 0 = 0. RF 0x00 bits 19:16 = 3 (RX). (Read RF 0x00.) RF 0x1b = 0x00240 (trigger, whole register). Poll RF 0x1c bit 3 every 2 us, 20 us. Read RF 0x1b bits 14:10 (the code) and write it back as the whole register. RF 0x05 = the saved value. (Read RF 0x1b, RF 0x1c.) |
| `rtw8852c_dack`: `_dac_cal` | Read RF 0x00 of A and B. **DRCK**: BB 0xc0c4 bit 6 = 1; poll BB 0xc0c8 bit 3 every 1 us, 10 ms; table `DRCK_DEFS` (0xc0c4 bit 6 = 0, 0xc094 bit 9 = 1, 1 us, 0xc094 bit 9 = 0); read 0xc0c8 bits 19:15; 0xc0c4 bit 9 = 0; 0xc0c4 bits 4:0 = that value. (Read 0xc0c4.) Then RF 0x05 bit 0 = 0 on A and B, RF 0x00 = 0x337e1 on A and B. |
| ... ADDCK, path A (0xc0f4) then B (0xc1f4) | bit 2 = 1 (reset), bit 4 = 1, bit 4 = 0, 1 us, bits 9:8 = 1, poll BB 0xc0fc / 0xc1fc bit 0 every 1 us, 10 ms, bit 2 = 0. Backup: bits 9:8 = 0, read 0xc0fc / 0xc1fc bits 19:10 and 9:0. Reload: 0xc0f8 / 0xc1f8 bits 27:18 = first result, 17:8 = second, 29:28 = 3. Then RF 0x01 = 0 on A and B. |
| ... DACK, path A then B | TX clock forced: BB 0x12a0 / 0x32a0 bit 15 = 0, bits 14:12 = 3 (160M), bit 15 = 1. Table `DACK_DEFS_S0` / `_S1`. Table `DACK_RESET_DEFS_A` / `_B`. Start: 0xc004 / 0xc104 bit 0 = 1. Poll the four done flags (0xc040 bit 31, 0xc064 bit 31, 0xc05c bit 2, 0xc080 bit 2; path B +0x100) every 1 us, 10 ms. Start bit = 0; clock force off (bit 15 = 0). Debug mode on (0x12b8 / 0x32b8 bit 30). 16 times: select entry i in 0xc000 / 0xc100 bits 4:1, read 0xc05c / 0xc15c bits 31:24; select in 0xc020 / 0xc120, read 0xc080 / 0xc180 bits 31:24. Read bias (0xc048, 0xc06c bits 11:2) and DC (0xc060, 0xc084 bits 31:24); path B +0x100. Reload, for I then Q: table `DACK_RELOAD_DEFS`, four MSBK words at 0xc200 + 0x28 * path + 0x14 * index (entries 15..12 first; each followed by a read), then bias << 22 \| DC << 14 at +0x10, then its bit 0 set. Debug mode off. |
| ... end | RF 0x00 = the saved values, RF 0x05 bit 0 = 1, on A and B. `dack.done`, `dack.cnt` + 1. |
| `rtw8852c_rx_dck(PHY 0, false)`, path A then B | Read RF 0x05. RF 0x05 bit 0 = 0, RF 0x00 bits 19:16 = 3, RF 0x00 bit 1 = 0 (`dbcc_en`). `_set_rx_dck`: RF 0x93 bits 3:0 = 0; toggle (RF 0x92 bit 0 = 0, = 1, poll RF 0x93 bit 5 every 2 us, 2 ms, bit 0 = 0); if RF 0x95 bit 3 is set, read RF 0x92 bits 7:5 and, when above 1, RF 0x8f bits 11:9 = it, toggle again, RF 0x8f bits 11:9 = 1. One try (`retry_limit` 1), so the recovery always follows: for the gain pairs (0x0, 0xc) and (0x10, 0x1c), read I and Q (RF 0x92 / 0x93 bits 15:9, entry selected in RF 0x00 bits 14:10) of the base entry, its odd neighbour, the calibrated entry, then the calibrated odd one; an entry too far from its base (I by 10 or more, or Q by more than 10) is rewritten: RF 0xec bit 19 = 1, RF 0xf0 bit 16 = 1, RF 0x92 bit 1 = 1, RF 0x33 bits 7:0 = entry, RF 0x3f = Q/2 << 6 \| I/2 (twice), then the three bits back to 0. `rx_dck_thermal` = the thermal average. RF 0x05 = the saved value. |

Results are in `rfk::State` (`Dm::rfk().state`): `rck` codes, `Dack`
(`addck_d`, `msbk_d`, `biask_d`, `dadck_d`, `done`, `cnt`), the two thermal
snapshots, and a flag for every poll that never saw "done".

**A calibration that never reports done is not fatal**, as in Linux: the
poll runs as long as Linux's, the flag is set (`rck_timeout`,
`dack.drck_timeout`, `dack.addck_timeout`, `dack.msbk_timeout`,
`rx_dck_timeout`), and the sequence goes on with whatever the registers
hold. The service should log the flags.

Polls count like Linux's `read_poll_timeout_atomic`
(`poll_timeout_us_atomic`): no clock is read; each failed round takes its
delay plus 1 ns off the timeout, and the round that starts with nothing
left is the last (`rfk::poll_tries`: 11 reads for 2 us / 20 us, 9992 for
1 us / 10 ms, 1001 for 2 us / 2 ms). So a slow caller cannot shorten a
poll.

Design: a phase is a short list of register operations with no decision
in it (`Act`: masked BB write, plain write, set, read, RF write / read
through `rf::RfIo`, sleep, table, poll). When the list is through, what it
read decides the next phase. `advance` returns at every wait and at every
phase end. No allocation; the queue holds 32 operations (the longest list
has 27).

### The tables (`rfk_tables_8852c.rs`, generated)

`scripts/gen_rtw8852c_rfk_tables.py` downloads `rtw8852c_rfk_table.c` at
the pinned commit, checks its SHA-256
(781a707d3e2a688f781739bf2ec124dc57030ec43626569b436138da013d3f46) and
writes all 56 tables (496 rows) as `rfk::Def` rows: `Wrf` (RF write),
`Wm` (masked BB write), `Ws` (set), `Wc` (clear), `Delay`. The source only
has `Wm` (491), `Wrf` (4) and `Delay` (1). The init calibrations use six
tables (22 rows); the other 50 are for the channel calibrations (IQK, DPK,
TSSI) and are generated now so that stage does not need the script
changed. `--check` regenerates and compares; the gate runs it.

### Do the TX power reference and the trims depend on rfk init?

No. Checked in `rtw8852c_rfk.c` and `rtw8852c_rfk_table.c`: rfk init
writes BB 0x030c, 0x032c, 0x12a0, 0x12b8, 0x32a0, 0x32b8, 0xc000..0xc24c
and RF 0x00, 0x01, 0x05, 0x1b, 0x33, 0x3f, 0x8f, 0x92, 0x93, 0xec, 0xf0.
`rtw8852c_set_txpwr_ref` writes MAC 0xd200 and BB 0x5804, 0x5808, 0x7804,
0x7808; `rtw8852c_power_trim` writes RF 0x43 and 0x60. No register is
shared and neither reads anything rfk init leaves. The order is now
exactly Linux's anyway: NCTL, rfk init, TX power reference, trims,
cfg_txrx_path (R5a/b's deviation 1 is closed).

### R5d: `rtw89_chip_cfg_txrx_path` = `rtw8852c_bb_cfg_txrx_path`

`dm::Part::CfgTxrxPath` is the last part (it was a gate). It is a table of
masked BB writes picked by `dm::Inputs::rx` (`RxConfig`: `hal->antenna_rx`
and `hal->rx_nss`), without DBCC (`dbcc_en` is false on 802.11ax chips):

- `rtw8852c_bb_cfg_rx_path`: BB 0x4978 bits 3:0, BB 0x4974 bits 17:14 and
  21:18 = 1 (path A), 2 (path B) or 3 (both); BB 0x0d18 bits 9:8 and
  22:21, BB 0x0d80 bits 16:14 and 25:23 = 0 (one path) or 1 (both). With
  both paths: `rtw8852c_ctrl_btg_bt_rx(band is 2.4 GHz)`, 11 writes with
  "on" on the default channel (0x4738 bit 19 = 1, bit 22 = 0; 0x476c bits
  31:24 = 0x20; 0x4778 bits 7:0 = 0x30; 0x4aa4 bit 19 = 1, bit 22 = 1;
  0x0980 bits 20:17 = 0; 0x4978 bit 14 = 1; 0x4974 bits 25:22 = 2; 0x441c
  bit 31 = 1; 0x0c6c bit 21 = 1). Then the TX power reset pulse of each
  path in use: BB 0x58dc / 0x78dc bits 31:30 = 1, then 3. Then BB 0x0d80
  bits 13:6 = 8 (HE users).
- Its own tail: the four stream limits again, 0 when one path receives or
  `rx_nss` is 1, else 1.

14 writes on one path, 27 on both. It does not touch the TX path:
`rtw8852c_ctrl_tx_path_tmac` (the "ntx path") and the BB reset are called
from `rtw8852c_set_channel_bb`, which is the channel stage.

### `Start`

`Stage::DmInit` runs the whole dm init and goes on to `MacBands`. Removed:
`Step::DmInitPending`, `Start::skip_dm_init`, `Report::rfk_init_missing`,
`Report::dm_init_skipped`. The only gate left inside the dm init is the
NCTL table (it needs the caller's table scratch).

## Checks

- `scripts/check_rtw_dm_regs.py` now reads `rfk_regs.rs` too: 288
  constants (128 + 160) match reg.h / core.h of the pinned commit. A
  changed value fails it (tried by hand with `RR_DCK_TIA`).
- `scripts/gen_rtw8852c_rfk_tables.py --check` in the gate; the test
  recomputes the generator's checksum over the Rust rows and compares the
  six tables in use row by row with values typed from the source.
- Compared by eye, because they are literals inside Linux functions: the
  RCK trigger 0x00240 and RF 0x1c bit 3; BB 0xc0c8 bit 3, 0xc0fc / 0xc1fc
  bit 0; the poll times (2/20, 1/10000, 2/2000 us); 0x337e1; `DAC_160M`
  = 3; the reload addresses 0xc200 / +0x14 / +0x28 / 0xc210 and shifts 22
  and 14; `_dck_addr_bs` {0x0, 0x10}, `_dck_addr` {0xc, 0x1c}; the RX DCK
  threshold 10 and its uneven test; `path << 13` for the clock register;
  every value `rtw8852c_ctrl_btg_bt_rx` and `rtw8852c_bb_cfg_rx_path`
  write.
- Tests: `tests/rfk.rs` (8), one more in `tests/dm.rs` (9), one unit test
  in `rfk`; `tests/start.rs` and `tests/dm.rs` changed. 118 tests in the
  crate (108 before). They cover: the three calibrations run in Linux's
  order and complete; RCK's RF operations exactly, per path; DACK's RF
  operations and every BB write in order (158 writes against a list built
  from the Linux functions), the DRCK code, ADDCK results and reload
  words, the forced clock, MSBK / bias / DC read-back and the reload
  words' byte order; RX DCK's RF operations exactly for a path with one
  toggle and a path with the second toggle, with entries that pass, sit on
  the threshold and get rewritten; each poll timing out (RCK: 11 reads;
  DACK: five polls of 9991 waits, and one flag of four clear holding one
  path; RX DCK: 1001 reads), flagged, and passed; the saved RF registers
  restored; a stuck SWSI counted for all 118 calibration operations;
  cfg_txrx_path end values against zero and all-ones presets and its write
  order for all four antenna settings; `Start` reaching `Running` with no
  skip, the dm init order inside it (thermal .. EDCCA, NCTL, RCK, DACK,
  RX DCK, TX power reference, trims, cfg_txrx_path last).
- The simulator gained: the RC calibration (code and "done" after the
  trigger word), the RX DCK "done" bit following its trigger, RX DCK table
  values per gain entry, DACK MSBK read-back per selected entry, and
  `rfk_ready()` (a chip whose calibrations answer).

## Provenance (Linux rtw89 at 007722b8211f, GPL-2.0 OR BSD-3-Clause)

| Behaviour | Linux |
|---|---|
| Order inside the dm init | `rtw89_phy_dm_init` (phy.c) |
| What rfk init runs, and its state reset | `rtw8852c_rfk_init` (rtw8852c.c); `rtw8852c_lck_init`, `_lck_keep_thermal`, `rtw8852c_dpk_init` (rtw8852c_rfk.c) |
| RCK | `rtw8852c_rck`, `_rck` |
| DACK order, RF save / restore | `rtw8852c_dack`, `_dac_cal` |
| DRCK | `_drck`, `rtw8852c_drck_defs` |
| ADC DC calibration, backup, reload | `_addck`, `_addck_backup`, `_addck_reload` |
| DAC calibration per path | `_dack`, `_dack_s0`, `_dack_s1`, `rtw8852c_txck_force`, `_dack_reset`, `_check_dack_done`; `rtw8852c_dack_defs_s0/_s1`, `rtw8852c_dack_reset_defs_a/_b` |
| Read-back and reload | `_dack_backup_s0`, `_dack_backup_s1`, `_dack_reload`, `_dack_reload_by_path`, `rtw8852c_dack_reload_defs`; `struct rtw89_dack_info` (core.h) |
| RX DCK | `rtw8852c_rx_dck`, `_rx_dck` (retry limit 1), `_kpath` (both paths without DBCC), `_set_rx_dck`, `_rx_dck_toggle`, `_rx_dck_recover`, `_rx_dck_fix_if_need`, `_rx_dck_value_rewrite`; `_dck_addr_bs`, `_dck_addr` |
| Table rows and what each kind does | `struct rtw89_reg5_def` (core.h), `enum rtw89_rfk_flag`, `RTW89_DECL_RFK_*` (phy.h), `rtw89_rfk_parser`, `_rfk_handler` (phy.c) |
| Poll counting | `read_poll_timeout_atomic`, `poll_timeout_us_atomic` (include/linux/iopoll.h, same commit) |
| The reads made only for a debug line still happen | `rtw89_debug` is a function (or an empty inline) in debug.h, so its arguments are evaluated |
| A dropped RF read is 0xffffffff, a dropped write is skipped | `rtw89_phy_read_rf_v1`, `rtw89_phy_write_rf_v1` (phy.c) |
| TX/RX path setup | `rtw8852c_bb_cfg_txrx_path`, `rtw8852c_bb_cfg_rx_path`, `rtw8852c_ctrl_btg_bt_rx` (rtw8852c.c) |
| `hal->antenna_rx`, `hal->rx_nss` | `rtw89_mac_setup_phycap_part0` (mac.c); `rtw8852c_chip_info` (`rx_nss` 2, `rf_path_num` 2) |
| No DBCC | `rtw89_core_init` (core.c: `dbcc_en` true only for 802.11be chips) |
| Default channel (2.4 GHz channel 1) | `rtw89_entity_init` -> `rtw89_config_default_chandef` (chan.c) |

## Guesses, skips and deviations

No register offset, bit, value, delay, retry count or ordering is guessed.
One input is assumed:

1. **GUESS: the RX antenna setting is the chip default.** Linux fills
   `hal->antenna_rx` and `hal->rx_nss` at probe from the firmware's
   capability report (`rtw89_mac_setup_phycap`, a C2H register exchange),
   which this driver does not read yet. `dm::Inputs::from_efuse` puts
   `RxConfig::CHIP_DEFAULT`: no antenna limit, 2 streams. That is what
   Linux ends with when the firmware reports 2 RX antennas and 0 or 2
   streams, which a 2x2 RTL8852CE should. All four settings are
   implemented and tested; a caller that reads the report can pass the real
   one in `dm::Inputs::rx`.

Deviations:

2. **BT coexistence is not told about the DACK.** Linux brackets
   `_dac_cal` with `rtw89_btc_ntfy_wl_rfk` (START, two ONESHOT pairs,
   STOP). START and STOP set / clear the "WLAN is calibrating" scoreboard
   bit and run the coex state machine; START may wait up to 100 ms for
   Bluetooth. BT coex does not exist here yet (nor do
   `rtw89_btc_ntfy_poweron` / `_init` before the dm init). With Bluetooth
   active during start, the DACK could be disturbed.
3. **The BT-shared RX setting assumes the default channel.**
   `rtw8852c_bb_cfg_rx_path` reads the current channel's band. On a first
   start that is 2.4 GHz channel 1, so "on" is written. Linux on a second
   start without reloading the module has the last channel and writes
   "off" for 5 / 6 GHz. Same assumption as R5a/b's deviation 3. The
   channel setup rewrites these registers anyway.
4. **Timeout flags per path.** Linux sets `addck_timeout[0]` and
   `msbk_timeout[0]` whichever path timed out (and never sets
   `dadck_timeout`). `rfk::Dack` keeps one flag per path, and adds
   `drck_timeout`, `rck_timeout`, `rx_dck_timeout` for polls Linux only
   logs.
5. **The RC code is kept** in `State::rck` (Linux writes it back and
   forgets it).
6. **Order of two debug reads.** At the end of `_rck` Linux reads RF 0x1b
   and RF 0x1c as arguments of one debug call; C leaves their order open.
   Here 0x1b comes first.
7. **Not ported:** `_dack_dump` (log lines); the `rfk_mcc` table (nothing
   uses it before the channel stage); `rtw8852c_rxck_force` (not reached
   with `is_afe` false).
8. **Not exercised:** the `Ws`, `Wc` and `Wrf` rows of the table walker
   (the six tables in use have only `Wm` and `Delay`).
9. **API changes:** `Step::DmInitPending`, `Start::skip_dm_init`,
   `Report::rfk_init_missing` and `Report::dm_init_skipped` are removed;
   `Part::RfkInit` and `Part::CfgTxrxPath` are no longer gates;
   `dm::Inputs` has a new field `rx`.

Unchanged: R5a/b's deviations 2 to 8, R4c2's 1-3 and 6-12.

Observation on earlier code, not changed: `rf::RfIo` bounds its SWSI
waits by wall clock (30 us from the first poll). Linux's poll there is
also `read_poll_timeout_atomic(.., 1, 30, ..)`, which counts its own
delays: 31 reads. With a caller that comes back later than asked (say
1 ms), `RfIo` gives up after two reads where Linux would make 31.
Harmless if SWSI is idle by the second read, which it should be; worth
changing to `rfk::poll_tries`-style counting if `rf_busy_timeouts` is ever
non-zero on hardware.

## What remains

`rtw89_phy_dm_init` is complete. After it, in `rtw89_core_start` and
beyond:

1. The C2H receive path on RXQ (acks, firmware log), and with it the
   firmware capability report for `dm::Inputs::rx`.
2. `add_interface` host commands (role maintain, join info, address CAM,
   CMAC table defaults).
3. `set_channel` (BB and RF channel setup, with
   `rtw8852c_ctrl_tx_path_tmac` and the BB reset) and the channel
   calibrations of `rtw8852c_rfk_channel`: RX DCK again, IQK, TSSI, DPK,
   with LCK / DPK / RX DCK / TSSI tracking later. Their tables are already
   generated. They use `rfk::State` (`is_tssi_mode`, `dpk_enable`, the
   thermal snapshots, `dack`).
4. `hw_scan`.
5. The power-off path for the error paths.
6. BT coex (the notifications of deviation 2 included), and the periodic
   track work (DIG, CFO, thermal).

## Needs the real TUF A14

- Every flag in `rfk::State` false: `rck_timeout`, `dack.drck_timeout`,
  `dack.addck_timeout`, `dack.msbk_timeout`, `rx_dck_timeout`; and
  `rf_busy_timeouts` 0.
- `rck` codes plausible (5 bits, not 0 and not 0x1f on both paths).
- `dack.addck_d`, `msbk_d`, `biask_d`, `dadck_d`: not all 0 and not all
  ones; the two paths similar.
- `rx_dck_rewrites`: small (0 to a few of the 8 entries).
- How long the dm init takes (the simulator answers at once; DACK's polls
  alone may take up to 50 ms on a chip that is slow or silent).
- RF 0x05 and RF 0x00 of both paths after the start equal to what the RF
  table left (saved and restored three times).
