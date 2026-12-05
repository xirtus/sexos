# Realtek RTL8852CE Wi-Fi, stage R6e: hardware scan

`crates/sex-wifi-rtw` now runs the firmware-offloaded scan of the 8852C
the way Linux rtw89 runs mac80211's `hw_scan`:

- `rtw89_ops_hw_scan` → `rtw89_hw_scan_start` + `rtw89_hw_scan_offload`;
- the scan events (`rtw89_mac_c2h_scanofld_rsp`);
- `rtw89_hw_scan_complete` / `rtw89_hw_scan_abort`.

It also adds the frames received meanwhile, with the channel and the
signal from the PPDU status, and the default channel list cfg80211 builds
for the world domain "00". Every value is from Linux rtw89 at
007722b8211f (the net/ files at the same pin). Nothing here has run on the
real chip.

New files:

- `src/scan.rs`:
  - the H2C builders: `probe_req`, `pkt_offload_add_packet`,
    `pkt_offload_del_packet`, `chinfo_elem` / `scan_list_packet`,
    `scan_offload_payload` / `scan_offload_packet`;
  - the C2H parse: `parse_ofld` → `Ofld::Scan(ScanNotify)` /
    `Ofld::PktOfld(PktOfldRsp)`, `Reason`, plus encoders for the sim;
  - the list rules: `prep_chan_list`, `next_batch`, `is_psc`;
  - the stepper `HwScan` (`new`, `advance`, `abort`, `channel_restored`,
    `band_before_restore`), with `ChipState`, `ScanFrame`, `Out`,
    `Step`, `Outcome`, `Error` and `Report`.
- `src/ppdu.rs`: the PPDU status parse (`parse`), the frame/report match
  (`matches`, `rate_idx`, `he_gi`, `rate_info_bw`, `waits_for_report`)
  and `Signal::of` (`raw_to_dbm`).
- `src/scan_chan.rs`:
  - rtw89's channel tables;
  - cfg80211's world domain `WORLD`;
  - rtw89's UNII-4 / 6 GHz policy (`Policy`, `Policy::WORLDWIDE`);
  - `channel_flags`, `default_channels` (any rule list, so it can be
    overridden), `split_6ghz`.
- `src/scan_regs.rs`: 146 constants under Linux's names (fw.h, core.h,
  txrx.h, phy.h, reg.h, pci.h). `scripts/check_rtw_dm_regs.py` checks it
  too: 1154 constants match.
- `tests/scan.rs`: 13 tests.

Changed:

- `src/lib.rs`: the four modules.
- `tests/sim/mod.rs`: a scan firmware model (`ScanSim`, `AirFrame`):
  - packet offload add/delete answered with the response event (refusal
    and silence switches);
  - lists recorded;
  - start with `autorun`: enter/leave per list entry, frames "on the air"
    of that channel with their PPDU status, then the end event (its status
    can be set);
  - stop answered with the end event (or silent).
- `scripts/check_rtw_dm_regs.py`: reads `scan_regs.rs`, and strips C
  casts (`(u32)`) from header values.
- `scripts/wifi_rtw_host_gate.sh`: comment and FAIL message.

## What it does

### Order (Linux `rtw89_hw_scan_start` → offload → complete)

1. **Templates** (`rtw89_hw_scan_update_probe_req`): for each band (2.4,
   5, 6 GHz) a wildcard probe request, then for each SSID one per band.
   - Each is `ieee80211_probereq_get`: fc 0x0040, DA/BSSID broadcast, SA
     the scan address, the SSID IE, then the band IEs and common IEs.
   - Each is sent as `H2C_FUNC_PACKET_OFLD` add, and its response event
     is waited for (100 ms).
   - A failed add is deleted and retried once (`rtw89_fw_h2c_add_pkt_offload`).
   - Ids come from a 255-bit map (`ChipState::pkt_offload`).
   - A 6 GHz template with an empty SSID is `wildcard_6ghz`.
2. **Channel list** (`rtw89_hw_scan_prep_chan_list_ax`, `_add_chan_ax`):
   - Period: 45 TU, 6 GHz 30 + 20, P2P client 105, or the request
     duration.
   - NO_IR / radar channels: DFS type (period at least 105, dwell 20,
     pause data).
   - 6 GHz: active only for a PSC channel with a real SSID template.
     Otherwise passive, with the period cut by 10 unless the duration is
     mandatory.
   - While connected, an operating-channel entry is inserted whenever
     the off-channel time would pass 100 TU.
3. **Chip prepared:**
   - port RX sync off;
   - `rtw89_core_scan_start`:
     - `rtw8852c_rfk_scan(true)`: TSSI default TX AGC kept, then the
       TSSI offsets written;
     - `R_AX_INT_MIT_RX_V1` = 0;
     - EDCCA levels kept, then set to `EDCCA_MAX`;
     - address CAM with the scan address;
   - the RX filter without `B_AX_A_BCN_CHK_EN | B_AX_A_BC | B_AX_A_A1_MATCH`;
   - DIG suspended.
4. **Offload:**
   - `ADD_SCANOFLD_CH` with up to 69 entries, then its done ack
     (return code & 0x3f);
   - `SCANOFLD` start, then its done ack.
   - The start's receive ack bumps `scan_seq`; queued events of an
     earlier start are dropped (`rtw89_fw_c2h_purge_obsoleted_scan_events`).
5. **Running:**
   - `ENTER_CH` / `ENTER_OP` set the channel frames are tagged with
     (`rtw89_scan_chan_get`; the 8852C has `rx_freq_from_ie` false).
   - `END_SCAN` starts the next batch, or completes the scan.
6. **Complete** (`rtw89_chanctx_proceed` → `rtw89_set_channel`, then
   `rtw89_hw_scan_complete_cb`):
   - `Step::SetChannel(op)`: the caller runs `channel::SetChannel` with
     `ChannelState::band` = the last band the scan assigned, as Linux's
     band-changed check sees it;
   - the RX filter;
   - the address CAM with the interface address;
   - `rtw8852c_rfk_scan(false)`: TSSI offsets back;
   - EDCCA restored;
   - port RX sync on;
   - DIG resumed;
   - the templates deleted, per band the wildcard, then the list items.
7. **Abort** (`rtw89_hw_scan_abort`): `SCANOFLD` with enable 0, waited
   by its `END_SCAN` (cond STOP, 100 ms; a timeout goes on, as Linux
   does), then the same completion with `Outcome::Aborted`.
   - A failed list or start command also aborts (Linux:
     `rtw89_hw_scan_abort` from the error path).
   - Failed templates end in `Outcome::Failed` after deleting what was
     added.

### Frames and signal

- Frames come through the same RX poll.
- A frame that waits for a report (long descriptor, mgmt or data) is held
  until the next PPDU status with the same `ppdu_cnt`, rate index, HE GI
  and bandwidth.
- Signal = (max(RSSI A, B) >> 1) - 110.
- A report that does not parse gives RSSI 0, so -110 dBm, as in Linux.
- A held frame goes up with `signal: None` when the next report does not
  match it (`rtw89_core_rx_pending_skb` delivers every queued frame), or
  when the next PPDU counter starts (`rtw89_core_flush_ppdu_rx_queue`).

### Default channel list

- The scan uses `default_channels(&WORLD, Policy::WORLDWIDE)`:
  - 2.4 GHz 1-11 active, 12-14 NO_IR;
  - 5 GHz 36-48 NO_IR, 52-144 NO_IR + radar, 149-165 NO_IR;
  - no UNII-4, no 6 GHz.
- Any rule list and policy can replace it, and `split_6ghz` gives
  cfg80211's second request (SPLIT_SCAN_6GHZ).

## Provenance

| Item | Linux source (007722b8211f) |
|---|---|
| Probe request bytes | net/mac80211/util.c `ieee80211_probereq_get`; fw.c `rtw89_append_probe_req_ie`, `rtw89_hw_scan_update_probe_req` |
| Packet offload H2C | fw.c `rtw89_fw_h2c_add_pkt_offload`, `_del_pkt_offload`; fw.h `RTW89_PKT_OFLD_*`, `H2C_FUNC_PACKET_OFLD`, `H2C_LEN_PKT_OFLD` |
| Packet offload response | mac.c `rtw89_mac_c2h_pkt_ofld_rsp`; fw.h `RTW89_GET_MAC_C2H_PKTOFLD_*` |
| Channel element / list | fw.c `rtw89_fw_h2c_scan_list_offload_ax`; fw.h `RTW89_H2C_CHINFO_*`, `struct rtw89_h2c_chinfo_elem` |
| Start / stop | fw.c `rtw89_fw_h2c_scan_offload_ax`; fw.h `RTW89_H2C_SCANOFLD_*`, `struct rtw89_h2c_scanofld` |
| Scan notify | mac.c `rtw89_mac_c2h_scanofld_rsp`, `_atomic`; fw.h `RTW89_C2H_SCANOFLD_*`, `enum rtw89_scan_report_reason` |
| Channel list rules | fw.c `rtw89_hw_scan_add_chan_ax`, `_prep_chan_list_ax`, `_add_op_types_ax`, `_add_chan_list_ax`; fw.h `RTW89_CHANNEL_TIME*`, `RTW89_DWELL_TIME*`, `RTW89_OFF_CHAN_TIME`, `RTW89_SCAN_LIST_LIMIT_AX` |
| PSC | net/wireless/util.c `cfg80211_channel_is_psc` |
| Order / waits | fw.c `rtw89_hw_scan_start`, `_offload`, `_complete`, `_complete_cb`, `_abort`, `rtw89_fw_h2c_scan_offload` (wait cond), `RTW89_WAIT_FOR_COND_TIMEOUT` |
| Chip prepare / restore | core.c `rtw89_core_scan_start`, `_complete`; mac.c `rtw89_mac_port_cfg_rx_sync`; phy.c `rtw89_phy_dig_suspend`, `_resume`, EDCCA backup; rtw8852c.c `rtw8852c_rfk_scan` → rtw8852c_rfk.c `rtw8852c_wifi_scan_notify`; pci.c `rtw89_pci_recalc_int_mit` |
| Restore channel | chan.c `rtw89_chanctx_proceed`; core.c `rtw89_set_channel` |
| PPDU status / signal | core.c `rtw89_core_rx_process_phy_ppdu`, `_ppdu_match`, `_pending_skb`, `rtw89_core_flush_ppdu_rx_queue`, `rtw89_core_rx`, `rtw89_core_update_rx_status`; txrx.h `RTW89_PHY_STS_*`, `RTW89_RXINFO_*` |
| Channel tables, UNII-4 / 6 GHz policy | core.c `rtw89_channels_*`; regd.c `rtw89_regd_apply_policy_unii4`, `_6ghz` |
| World domain | net/wireless/reg.c `world_regdom`, `handle_channel`, `freq_reg_info` |
| Default request / 6 GHz split | net/wireless/nl80211.c `nl80211_trigger_scan`; scan.c `cfg80211_scan_6ghz`; rtw89 `WIPHY_FLAG_SPLIT_SCAN_6GHZ` |
| Firmware features | fw.c `fw_feat_tbl` (8852C: SCAN_OFFLOAD from 0.27.36; no EXTRA_OP / BE) |

## Deviations, guesses, skips

### Deviations

- **One held frame.** Linux queues every frame that waits for a report.
  We hold one (up to 4096 bytes). A second one, or a longer one, pushes
  the held frame up without signal (`Report::held_overflow`).
- **Event order.** Linux handles scan events in its C2H work queue and
  frames in NAPI, so a frame can be tagged before its `ENTER_CH` is
  handled. We handle both in RX ring order. Events that arrive while the
  start command is waited for are queued, and replayed as soon as the
  start's done ack is read, in the same RX poll.
- **Restoring the channel** is yielded to the caller (`Step::SetChannel`)
  instead of being called inline.
- **Link stall.** A host command that cannot be sent (the ring stays
  full) is `Error::Link`. Linux would fail that one command and go on.
- **An abort before the scan runs** is deferred until the start
  returned. Linux's wiphy lock gives the same order.
- **Port 0 / MAC 0 only** (`Error::Unsupported` otherwise).

### Guesses

- **Short C2H word 5.** A scan notify shorter than Linux's struct reads
  the missing word as 0.
- **UNII-4 without ACPI.** For a non-worldwide country without ACPI, we
  assume `RTW89_ACPI_CONF_UNII4_US`, so only "US" is allowed. That is
  what Linux's default gives when the DSM cannot be evaluated, but it has
  not been checked on the TUF A14's ACPI.
- **Sim answers.** The sim answers a template delete with the stored
  length, and a start with the events listed above. That is a model, not
  captured firmware behaviour.

### Skips

- **delay / TSF** start (always 0 for `hw_scan`).
- **RNR / 6 GHz scan parameters** (`support_rnr` false on the 8852C).
- **NHM** on leave.
- **TAS** (`rtw89_tas_scan`).
- **BT coex** scan notify.
- **LPS/IPS** leave.
- **Nullfunc on completion when connected** (no TX path yet).
- **Beacon hints** (cfg80211 lifting NO_IR after a beacon) are not
  modelled.

## What remains

- Association and the TX path (auth/assoc frames, nullfunc, keys).
- Tracking: TSSI / DPK / LCK / RX DCK tracking, thermal, the DIG and CFO
  watchdogs.
- IPS/LPS.
- BT coex.
- sexnet integration: turning `ScanFrame`s into BSS entries, and
  scheduling the scan.

Everything here is host-tested only; there is no radio. It needs
checking on real hardware:

- the firmware's real event timing and order;
- the template delete answers;
- the PPDU status layout on real frames;
- the EDCCA / TSSI values the scan writes.
