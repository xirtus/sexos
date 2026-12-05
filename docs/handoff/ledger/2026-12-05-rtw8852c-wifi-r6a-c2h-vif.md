# Realtek RTL8852CE Wi-Fi, stage R6a: receive path, firmware events, capability report, add_interface

`crates/sex-wifi-rtw` gains the host interface above the rings:

- `rx`: the RX descriptor, packets put together from their ring buffers
  (RXQ), TX release reports (RPQ).
- `c2h`: firmware events (C2H): header, receive / done acks, firmware log;
  `c2h::Acks` matches acks against the host commands sent.
- `link`: the two-way channel with the firmware (CH12 out, RXQ in, one
  sequence number, the acks). `Start` now owns one; later stages borrow it.
- `phycap`: the firmware's capability report over the H2C/C2H registers,
  and what Linux makes of it (`hal->tx_nss`, `rx_nss`, `antenna_tx`,
  `antenna_rx`). It feeds `dm::Inputs::rx`; R5d's guess is gone.
- `vif`: what `rtw89_ops_add_interface` does for a station: the port
  registers, the DMAC / CMAC table entries, five host commands.
  `vif::AddInterface` runs it in Linux's order.
- `hostif_regs`: 233 constants under their exact Linux names.

All four goals of the stage are done. Nothing here has run on the real
chip yet (see "Needs the real TUF A14").

## What it does

### 1. Receive path (`rx`)

An RX buffer starts with the 4-byte info word (bytes written 13:0, last
segment bit 14, first segment bit 15, tag 28:16). The first buffer of a
packet continues with the RX descriptor: 16 bytes, or 32 when bit 31 of
its first word is set. Then `drv_info_size` * 8 bytes, then the packet.
Further buffers carry packet bytes right after their info word.

`RxDesc::parse` reads every field `rtw89_core_query_rxdesc` reads on the
8852C (packet size, driver info size, long flag, packet type, MAC info
valid, bandwidth from the 8852C's 3-bit field, rate, GI/LTF, user id, SR,
PPDU count and type, free-run counter, ICV / CRC errors, HW / SW
decryption, A1 match, AMPDU; from the long descriptor: frame type, address
CAM valid and id, security CAM id, MAC id, payload id, security type).
`PktType` names the 15 packet types of `enum rtw89_core_rx_type`.

`RxQueue::poll` follows `rtw89_pci_rxbd_deliver_skbs`: a first segment
opens a packet, the last one hands it to the caller's closure (descriptor
and bytes), then the host index is written back. Linux's error cases are
kept and counted (`RxStats`): a first segment while a packet is open drops
both; a continuation with none open is dropped; data that does not fit the
announced size is cut to it when the packet is one buffer and dropped
otherwise. No allocation: the packet is copied into the caller's buffer,
which must be the same on every call while a packet is open.

`ReleaseQueue::poll` follows `rtw89_pci_release_tx_skbs`: every RPQ buffer
must be a whole packet; after its descriptor come 4-byte reports
(`ReleaseReport`: sequence 30:16, TX status 15:13, queue 12:8, MAC id 7:0,
polluted 31) to the end of what was written. A bad buffer ends the round
and everything pending is handed back, as in Linux. The TX path (which
matches a report with its TX descriptor page) is a later stage.

`link::Link::poll_rx` classifies what RXQ delivers as `rtw89_core_rx` /
`rtw89_core_rx_process_report` do: `Rx::Frame` (802.11 frame, for
`sex-wifi`), `Rx::PpduStatus` (not parsed), `Rx::C2h` (parsed, acks
matched), `Rx::Unhandled` (Linux drops these too).

### 2. Firmware events (`c2h`)

Header: category 1:0, class 7:2, function 15:8 in word 0; total length
13:0 in word 1. `c2h::parse` returns:

| Event | Linux | Content |
|---|---|---|
| `RecAck` | MAC / INFO / 0, `rtw89_mac_c2h_rec_ack` | the command's category 1:0, class 7:2, function 15:8, sequence 23:16 |
| `DoneAck` | MAC / INFO / 1, `rtw89_mac_c2h_done_ack` | category, class, function, return code 23:16, sequence 31:24 |
| `Log` | MAC / INFO / 2, `rtw89_mac_c2h_log` | the bytes after the header, bounded by the stated length |
| `Other` | everything else | header and body |
| `Malformed` | | too short for its header or ack word |

`c2h::Acks` remembers each host command that asked for an ack (up to 64
at once) and matches acks by category, class, function, sequence and kind.
It counts acks wanted and seen, acks naming nothing pending (`unmatched`),
commands pushed out unanswered (`lost`), and done acks with a non-zero
return code (`rejected`, with `last_rejected` naming the command).

**No ack is fatal and nothing waits for one**, as in Linux: its two
handlers log every ack and only complete waits for scan offload, IPS and
TRX protect commands. `Start` reaches `Running` whatever the acks say; the
service should log `Start::acks()`.

**What the start sequence waits for: nothing.** `rtw89_fw_c2h_cmd_handle`
returns at once while `RTW89_FLAG_RUNNING` is clear, and
`rtw89_core_start` sets it only after `rtw89_hci_start`. So Linux drops
every C2H of the start except those answering the firmware log switch and
the BA CAM entries, and uses none of them.

`Start::poll_rx(m, dma, buf, budget, on)` reads RXQ at any stage. The
caller must call it (or `Link::poll_rx`) regularly: RXQ has 255 usable
buffers, and the firmware's acks stay in it until read.

### 3. Capability report (`phycap`)

The mechanism at the pinned commit, for 802.11ax chips:
`rtw89_chip_efuse_info_setup` (probe; firmware running, efuse just
parsed) -> `rtw89_mac_setup_phycap` -> `rtw89_mac_setup_phycap_part0` ->
`rtw89_mac_read_phycap(part 0)` -> `rtw89_fw_msg_reg`. It is a register
message, not a ring packet. Part 1 is only read on 802.11be chips.

| Step | Work |
|---|---|
| `rtw89_fw_write_h2c_reg` | Poll the byte at 0x7160 (R_AX_H2CREG_CTRL_V1) until 0: every 1 ms, 5 ms. Write 0x7140..0x714c: word 0 = function 3 (GET_FEATURE) in 6:0, length 1 word in 11:8, part number in 23:16 = 0x00000103; the others 0. Counter + 1 into the low nibble of the byte at 0x01f5 (R_AX_UDM1 + 1). Write 1 to the byte at 0x7160. |
| `rtw89_fw_read_c2h_reg` | Poll the byte at 0x7164 (R_AX_C2HREG_CTRL_V1) until non-zero: every 1 us, 1 s, counted like `read_poll_timeout_atomic` (`rfk::poll_tries`). Read 0x7150..0x715c. Write 0 to the byte at 0x7164. Counter + 1 into the high nibble of the byte at 0x01f5. |
| Check | Message id (word 0 bits 6:0) must be 3 (PHY_CAP). |

`Hal::from_report` is `rtw89_mac_setup_phycap_part0` for the 8852C
(`tx_nss` 2, `rx_nss` 2, two RF paths): TX streams word 1 7:0, RX streams
word 0 23:16, TX antennas word 3 15:8, RX antennas word 3 23:16, protocol
word 1 15:8. Streams: 0 means the chip's, otherwise capped at the chip's.
One TX antenna: `antenna_tx` = RF_B. One RX antenna: `antenna_rx` = RF_B.
One TX stream on two TX and two RX antennas: `antenna_tx` = RF_B and
`tx_path_diversity`. `no_eht` when the protocol is below 11be. The
`RTW89_QUIRK_1ANT` override is a parameter (false for this machine).

There is **no 8852C-specific override**: `rtw89_core_setup_phycap` only
sets `support_cckpd` / `support_igi` (8852A / 8852B conditions) and the
thermal protection threshold; the single-path branch of part 0 needs
`rf_path_num == 1`.

`Hal::rx_config` gives `dm::RxConfig` the way `rtw8852c_bb_cfg_txrx_path`
reads `hal`: RF_A or RF_B is that path alone, anything else both.
`Start::new` takes `Option<&phycap::Hal>`; with `None` the RX setting
falls back to `RxConfig::CHIP_DEFAULT` (both antennas, two streams) and
`Report::rx_from_phycap` is false. The fallback is only right for a card
whose firmware reports two RX antennas.

Order for the service: `Boot` -> efuse -> `Phycap` -> `Start::new(..,
phycap.hal().as_ref(), ..)`.

### 4. add_interface (`vif`)

`rtw89_ops_add_interface` -> `__rtw89_ops_add_iface_link` ->
`rtw89_mac_add_vif` -> `rtw89_mac_vif_init`, for the first station
interface (`Vif::station`: MAC id 0, port 0, MAC 0, wifi role STATION,
self role CLIENT, net type NO_LINK, address CAM entry 0, BSSID CAM
entry 0, BSSID all zero).

| Step | Work |
|---|---|
| `rtw89_mac_port_cfg_func_sw` | Read 0xc400. Only when bit 2 (port function) is set: wait 1 ms (`msleep(beacon_int + 1)`), clear bits 2 and 16, set bit 5 (TSF reset), 0xc434 = 0. |
| `rtw89_mac_port_update`, rest | 0xc400: clear bit 1, clear bit 0, bits 11:10 = 0, clear bits 13 and 16, clear bit 4, clear bit 3, clear bit 12. 0xc414 bits 15:0 = 100. Byte 0xc590 = 0. Byte 0xca08: set bits 1:0. 0xc426 (16-bit) bits 15:8 = 0. 0xc63c: clear bits 16 and 0. 0xc404 bits 7:0 = 2, bits 27:16 = 200. 0xc408 bits 27:16 = 0. 0xc40e (16-bit) bits 11:0 = 5. 0xc412 (16-bit) bits 15:8 = 1. 0xc6a0 bits 5:0 = 0. 0xc568: clear bits 23:1. 0xc400: set bit 2. Wait 20 us. 0xc40c bits 11:0 = 160. 0xce84 bits 10:0 = 0. |
| `rtw89_mac_dmac_tbl_init` | Four times: 0x0c04 = 0x18800000 + MAC id * 16 + 4 * i, 0x40000 = 0. Skipped on a secure-boot firmware. |
| `rtw89_mac_cmac_tbl_init` | 0x0c04 = 0x18840000 + MAC id * 32; 0x40000.. = 0x4, 0x400a0004, 0, 0, 0, 0x0e43000b, 0, 0x000b8109. Skipped on a secure-boot firmware. |
| `rtw89_mac_set_macid_pause(false)` | 0xc000 must have bit 30 and not read 0xeaeaeaea / 0xdeadbeef. H2C MAC / 0x9 / 0x8, receive ack, 32 bytes: bit of the MAC id in `mask_grp` (word 4 + id / 32). |
| `rtw89_fw_h2c_role_maintain(CREATE)` | H2C MAC / 0x8 / 0x4, done ack, 4 bytes: MAC id 7:0, self role 9:8, update mode 12:10, wifi role 16:13, band 18:17, port 21:19. Here 00 20 00 00. |
| `rtw89_fw_h2c_join_info(dis_conn)` | H2C MAC / 0x8 / 0x0, done ack, 4 bytes: MAC id 7:0, OP 8, band 9, WMM 11:10, trigger 12, port 23:21, net type 25:24, wifi role 29:26, self role 31:30. Here 00 01 00 04. |
| `rtw89_cam_init` + `rtw89_fw_h2c_cam` | H2C MAC / 0x6 / 0x0, done ack, 60 bytes (15 words, `rtw89_h2c_addr_cam_v0`): address CAM entry (index, offset 0, length 0x20), valid, net type, address hashes (XOR of the six bytes), BSSID CAM index, own address, peer address (the BSSID), MAC id / port, security mode NORMAL (2), BSSID CAM entry (index, offset 0, length 8, valid, match all six bytes, colour, BSSID). |
| `rtw89_fw_h2c_default_cmac_tbl` | H2C MAC / 0x5 / 0xa (CCTLINFO_UD_V1), done ack, 68 bytes: word 0 = MAC id \| bit 7; mask bits of the three fields it sets to 0: word 9 bit 21, word 15 bits 19:18 and 27:24. |
| `rtw89_chip_h2c_default_dmac_tbl` | Nothing: the 8852C has no such command (`h2c_default_dmac_tbl = NULL`). |

Firmware feature flags checked against the table in fw.c for the three
firmwares the gate fetches (0.27.56.14, 0.27.122.0, 0.27.138.1): the only
flag these commands test is `MACID_PAUSE_SLEEP`, which no 8852C firmware
has, so the short `rtw89_fw_macid_pause_grp` layout is used. The address
CAM command uses the v0 layout on every 802.11ax chip; the join info is
the one-word layout on 802.11ax.

`AddInterface::advance(m, dma, link, now)` sends through `Start::link()`,
so the sequence numbers run on from the start's and the acks land in the
same `Acks`.

### `Start`

`Start` holds a `link::Link` instead of its own ring fields. New:
`Start::link()`, `Start::acks()`, `Start::poll_rx()`,
`Report::rx_from_phycap`; `Start::new` has a new parameter (`hal`).
`Start::ring()`, `h2c_seq()` and `start::H2C_RING_WAIT_US` are unchanged.

## Checks

- `scripts/check_rtw_dm_regs.py` now reads `hostif_regs.rs` and four more
  headers (fw.h, txrx.h, pci.h, cam.h): 521 constants (288 + 233) match
  the pinned commit. A changed value fails it (tried by hand with
  `B_AX_TBTT_HOLD_MASK`).
- Compared by eye, because Linux numbers them implicitly or keeps them in
  a .c file: C2H category MAC = 1; INFO functions REC_ACK 0, DONE_ACK 1,
  C2H_LOG 2; H2CREG GET_FEATURE = 3, C2HREG PHY_CAP = 3; RF_A / RF_B;
  wifi role STATION = 1, self role CLIENT = 0, update mode CREATE = 0;
  the mac.c beacon defaults (100, 160, 2, 200, 0, 5, 1, 20 us);
  `H2C_CMC_TBL_LEN` 68; the CMAC table init words; the poll times
  (1 ms / 5 ms, 1 us / 1 s); the descriptor sizes 16 / 32; the CMAC table
  field positions of `SET_CMC_TBL_MGQ_RPT_EN`, `_DOPPLER_CTRL`,
  `_TXPWR_TOLERENCE`.
- Tests: `tests/hostif.rs` (13) and one more in `tests/start.rs` (9), with
  additions to `refuses_out_of_order_use`. 132 tests in the crate (118
  before). They cover: the info word and both descriptor forms from
  hand-built words, all packet type names; packets in one buffer and in
  three, with driver info, across polls with a budget; each RX error case;
  release reports and a bad RPQ buffer; C2H header, both acks and the log
  byte for byte, other and malformed events; ack matching (both kinds,
  duplicates, wrong sequence / function / kind, a rejected command, table
  overflow); the capability report's eight `hal` outcomes and the
  resulting `RxConfig`; the register exchange write for write; its three
  failures (busy 5 ms, no answer after `poll_tries(1, 1000000)` reads,
  wrong id); each interface command against bytes typed by hand from the
  Linux structs, and with every field set; `AddInterface`'s 39 register
  writes in order from an all-zero port and its end values from an
  all-ones port that was running (function switch first), the five
  commands in order with their headers, the secure-boot skip, CMAC off,
  a stalled ring; `Start` end to end with a firmware that acks (every ack
  matched, a rejected offload config counted and named, the log surfaced)
  followed by `AddInterface` on the same link; `Start::new` with and
  without a capability report.
- The simulator gained: the running firmware's acks (C2H packets on RXQ
  for each host command that asks, with a per-command return code), log
  and arbitrary packet delivery behind a short RX descriptor, and the
  H2C/C2H register message with the capability report.

## Provenance (Linux rtw89 at 007722b8211f, GPL-2.0 OR BSD-3-Clause)

| Behaviour | Linux |
|---|---|
| RX info word | `struct rtw89_pci_rxbd_info`, `RTW89_PCI_RXBD_*` (pci.h); `rtw89_pci_rxbd_info_update` (pci.c) |
| Packets from segments, error cases, host index | `rtw89_pci_rxbd_deliver_skbs`, `rtw89_skb_put_rx_data`, `rtw89_pci_rxbd_deliver`, `rtw89_pci_rxbd_recalc` (pci.c) |
| No tag check, plain ring arithmetic, FS from the info word | `rtw8852ce.c`: `check_rx_tag`, `rx_ring_eq_is_full`, `no_rxbd_fs` all false |
| RX descriptor | `rtw89_core_query_rxdesc` (core.c), `AX_RXD_*` (txrx.h) |
| Packet types and what is done with each | `enum rtw89_core_rx_type` (core.h), `rtw89_core_rx`, `rtw89_core_rx_process_report` (core.c) |
| Release reports | `rtw89_pci_release_tx_skbs`, `rtw89_pci_release_tx`, `rtw89_pci_parse_rpp`, `struct rtw89_pci_rpp_fmt` (pci.c, pci.h; `rpp_fmt_size`, `parse_rpp` in rtw8852ce.c) |
| C2H header | `struct rtw89_c2h_hdr`, `RTW89_C2H_HDR_*` (fw.h), `rtw89_fw_c2h_parse_attr` (fw.c) |
| C2H dispatch | `rtw89_fw_c2h_irqsafe`, `rtw89_fw_c2h_cmd_handle` (fw.c), `rtw89_mac_c2h_handle`, `rtw89_mac_c2h_info_handler` (mac.c) |
| Acks | `rtw89_mac_c2h_rec_ack`, `rtw89_mac_c2h_done_ack` (mac.c), `struct rtw89_c2h_rev_ack`, `rtw89_c2h_done_ack` (fw.h) |
| Log | `rtw89_mac_c2h_log`, `rtw89_fw_log_dump` (fw.c) |
| C2H ignored before RUNNING | `rtw89_fw_c2h_cmd_handle`; `rtw89_core_start` (core.c) |
| Which commands ask for which ack | `rtw89_h2c_pkt_set_hdr` and each command's call of it (fw.c) |
| Capability report: when, which part | `rtw89_chip_efuse_info_setup` (core.c), `rtw89_mac_setup_phycap`, `rtw89_mac_read_phycap` (mac.c) |
| Register message | `rtw89_fw_msg_reg`, `rtw89_fw_write_h2c_reg`, `rtw89_fw_read_c2h_reg` (fw.c); `rtw8852c_h2c_regs`, `_c2h_regs`, `h2c_ctrl_reg`, `c2h_ctrl_reg`, `h2c_counter_reg`, `c2h_counter_reg` (rtw8852c.c) |
| Counters start at 0 | `__rtw89_fw_download` resets `h2c_counter`, `c2h_counter` (fw.c) |
| Poll counting | `poll_timeout_us`, `poll_timeout_us_atomic` (include/linux/iopoll.h) |
| `hal` from the report | `rtw89_mac_setup_phycap_part0`, `struct rtw89_c2hreg_phycap`, `RTW89_C2HREG_PHYCAP_*`; `rtw8852c_chip_info` |
| No chip override | `rtw89_core_setup_phycap` (core.c) |
| How the RX setup reads `hal` | `rtw8852c_bb_cfg_txrx_path` (rtw8852c.c) |
| Interface order | `rtw89_ops_add_interface`, `__rtw89_ops_add_iface_link` (mac80211.c), `rtw89_mac_add_vif`, `rtw89_mac_vif_init` (mac.c) |
| Roles of a station | `rtw89_vif_type_mapping(.., false)` (core.c); MAC id / port: first free (`rtw89_acquire_mac_id`, `rtw89_core_acquire_bit_map`); `rtw89_init_vif` |
| Port registers | `rtw89_mac_port_update` and every `rtw89_mac_port_cfg_*` it calls, `rtw89_port_base_ax`, `rtw89_mac_reg_by_port` (mac.c, mac.h) |
| Table entries | `rtw89_mac_dmac_tbl_init`, `rtw89_mac_cmac_tbl_init` (mac.c) |
| MAC id unpause | `rtw89_mac_set_macid_pause`, `rtw89_mac_check_mac_en_ax` (mac.c), `rtw89_fw_h2c_macid_pause`, `struct rtw89_fw_macid_pause_grp` (fw.c, fw.h) |
| Role maintain, join info | `rtw89_fw_h2c_role_maintain`, `rtw89_fw_h2c_join_info`, `RTW89_H2C_ROLE_MAINTAIN_W0_*`, `RTW89_H2C_JOININFO_W0_*` |
| Address CAM | `rtw89_cam_init`, `rtw89_cam_init_addr_cam`, `rtw89_cam_init_bssid_cam`, `rtw89_get_addr_cam_entry_size`, `rtw89_cam_fill_addr_cam_info`, `rtw89_cam_fill_bssid_cam_info`, `rtw89_cam_addr_hash` (cam.c), `struct rtw89_h2c_addr_cam_v0`, `ADDR_CAM_W*` (cam.h), `rtw89_fw_h2c_cam` (fw.c); `addrcam_ver = 0` |
| CMAC table defaults | `rtw89_fw_h2c_default_cmac_tbl`, `SET_CTRL_INFO_*`, `SET_CMC_TBL_*` (fw.c, fw.h); `h2c_cctl_func_id = H2C_FUNC_MAC_CCTLINFO_UD_V1` |
| Command buffers are zeroed | `rtw89_fw_h2c_alloc_skb` (fw.c) |
| Firmware features | `fw_feat_tbl`, `rtw89_fw_iterate_feature_cfg` (fw.c) |

## Guesses, skips and deviations

No register offset, bit, struct layout, command byte, delay or ordering
is guessed. Inputs that do not come from the rtw89 sources:

1. **ASSUMED: mac80211's BSS configuration is still zero when the
   interface is added** (beacon interval 0, DTIM period 0, BSS colour 0,
   not a non-transmitted BSSID, no AID). The driver reads these from
   `bss_conf` / `vif->cfg`; for a new station interface mac80211 fills
   them at association. They give: 1 ms wait in the function switch,
   beacon interval register 100, DTIM 0, colour 0, BSSID match "all".
2. **ASSUMED: `hci.tx_rpt_enabled` is false on PCIe.** Nothing in the
   PCIe files sets it; it puts 0 in the CMAC table's "management queue
   report" field.
3. **ASSUMED: `wmm`, `lsig_txop`, `tgt_ind`, `frm_tgt_ind`, the WoWLAN
   bits and `bcn_hit_cond` / `hit_rule` are 0.** Nothing assigns the first
   four in the files read (mac80211.c, core.c, mac.c, cam.c, fw.c); the
   last two are set to 0 by `__rtw89_ops_add_iface_link`.

Deviations:

4. **C2H events are read from the start, not only once running.** Linux
   drops them until `RTW89_FLAG_RUNNING`. Reading them only adds counts.
5. **`c2h::Acks` is ours.** Linux keeps no list of pending commands. It
   never fails anything.
6. **Room for a packet is exactly what its descriptor announces.** Linux
   tests against the tailroom of an skb allocated for that size, which can
   be a little larger. A packet whose segments carry more than announced
   is dropped here where Linux might keep it.
7. **A buffer shorter than its descriptor, or than the packet offset, is
   dropped and counted.** Linux would compute a negative length, fail the
   tailroom test and take its single-buffer branch.
8. **IPS is not modelled.** `rtw89_ops_add_interface` first calls
   `rtw89_leave_ips_by_hwflags` and `rtw89_leave_ps_mode` (ps.c, not read
   for this stage). Here the chip is simply started and never put to
   sleep.
9. **Not done after `rtw89_mac_add_vif`:** `rtw89_btc_ntfy_role_info`
   (BT coex), `rtw89_recalc_lps` (power save), TX queue setup, the vif's
   work items.
10. **`AddInterface` takes only `Vif::station`** (first interface, port 0,
    MAC id 0). The command builders take any `Vif`; the port register
    table is written for port 0 of MAC 0 and "no link".
11. **The capability report's poll hands the wait to the caller** (1 us
    per failed read, up to 999,002 reads). A caller with a coarse timer
    takes longer than Linux's 1 s to give up; the read count is Linux's.
12. **Not ported:** `rtw89_fw_log_dump`'s formatted log (it needs the
    firmware's format file; `Event::Log` gives the raw bytes); PPDU status
    parsing; the release report's queue-to-channel mapping and the TX
    completion it drives; `desc_info->bb_sel` (the 802.11ax descriptor
    reader never fills it).
13. **API changes:** `Start::new` has a new parameter `hal`;
    `pcie::RxRing::drain` now gives the bytes after the info word without
    4 trailing bytes (see below); `h2c::packet` is crate-visible.

Unchanged: R5c/d's deviations 2 to 8, R5a/b's 2 to 8, R4c2's 1-3 and 6-12.
R5c/d's guess 1 (the RX antenna setting) is closed for callers that pass
the capability report.

**Bug found in earlier code (the PCIe ring stage), fixed:** the RX info word's length
counts the 4-byte info word itself (`rtw89_pci_rxbd_deliver_skbs` copies
`len - offset` from the buffer start). `pcie::RxRing::drain` read `len`
bytes after the info word, 4 too many, and the simulator wrote the length
without the info word. Both now follow Linux. Nothing but a test used
`drain`.

## What remains

1. `set_channel`: BB and RF channel setup (with
   `rtw8852c_ctrl_tx_path_tmac` and the BB reset), and the channel
   calibrations of `rtw8852c_rfk_channel` (RX DCK again, IQK, TSSI, DPK;
   tables already generated), then the tracking work (LCK, DPK, RX DCK,
   TSSI, DIG, CFO, thermal). `phycap::Hal::antenna_tx` and
   `tx_path_diversity` are inputs of the TX path setup.
2. `hw_scan` (scan offload commands and their C2H events).
3. The TX path: TX descriptors and rings ACH0-7 / CH8, release reports
   matched to them (`rx::ReleaseQueue` delivers the reports).
4. Association: `rtw89_vif_type_mapping(.., true)`, port update for an
   associated station, join info / address CAM with the BSSID, the peer's
   CMAC table, rate adaptation, security CAM.
5. PPDU status parsing (signal strength, rate) for received frames.
6. The power-off path for the error paths, `remove_interface`, IPS.
7. BT coex (role notifications included).
8. Service integration in sexnet: lease, interrupts, the polling loop
   (`Start::advance`, `poll_rx`), frames to and from `sex-wifi`.

## Needs the real TUF A14

- The capability report: id 3, antenna and stream counts (expected 2 / 2 /
  2 / 2, protocol 3), and how many polls it takes.
- `Start::acks()` after the start: `rec_acks` = `rec_wanted`, `done_acks`
  = `done_wanted`, `rejected` 0, `unmatched` 0, `lost` 0. If the real
  firmware does not send a receive ack for every fourth command, `lost`
  or a non-zero `outstanding()` will show it (harmless).
- Whether any C2H arrives before the interrupts are enabled, and what
  `Rx::C2h(Event::Other(..))` events the firmware sends unasked.
- `RxStats`: `out_of_order` and `bad_length` 0.
- After `AddInterface`: all four done acks with return code 0, and
  0xc400 reading back with bit 2 set.
