# Realtek RTL8852CE Wi-Fi, stage R4c1: MAC init after firmware ready

`crates/sex-wifi-rtw` gains `init`, which picks up where `boot` stops, at
"firmware init ready". It does what Linux rtw89 `rtw89_mac_init` does next
for the RTL8852CE over PCIe:

1. `rtw89_chip_enable_bb_rf`, which on this chip is `rtw8852c_mac_enable_bb_rf`;
2. `mac->sys_init`, which is `sys_init_ax`;
3. `mac->trx_init`, which is `trx_init_ax`, for one MAC in the normal (`RTW89_QTA_SCC`) quota mode.

The register names live in the new `init_regs` module. Each name is the
Linux name without its `R_AX_`/`B_AX_` prefix.

- `init::PARTS` lists the work in Linux's order. Each part is either a
  `seq` step table or, where Linux branches on a value it reads, a small
  function:
  - `ENABLE_BB_RF`:
    - set SYS_FUNC_EN (byte 0x0002) bits 0 and 1;
    - set, clear, then set again WLRF_CTRL AFC_AFEDIG (bit 17);
    - AFE_OFF_CTRL1 S0/S1 LDO_VSEL_F = 1;
    - XTAL SI full-mask writes: 0x00 = 0x07, 0x90 = 0x6c, 0x80 = 0xc7, 0x81 = 0xc7, 0x03 = 0x0d.
  - `SYS_INIT`:
    - DMAC_FUNC_EN = 0xfb7d4000. This is the 8852C set, H_AXIDMA_EN included, and the write turns the DLE off until the DLE init.
    - DMAC_CLK_EN = 0x0b1f0000.
    - Set CK_EN 0x4000003f, then set CMAC_FUNC_EN 0xf000003f. This is CMAC0; `chip_func_en_ax` does nothing on the 8852C.
  - `DLE_INIT` (`rtw89_mac_dle_init(SCC)`), in order:
    1. check that the DMAC is on;
    2. DLE off, DLE clocks on;
    3. WDE: 3328 linked + 0 unlinked pages of 64 B (wde_size19);
    4. PLE: 1904 + 16 pages of 128 B (ple_size19), start bound 26 x 8 KiB;
    5. WDE quotas from wde_qt18 (min = max): HIF 3228, WCPU 60, packet-in 0, CPU IO 40;
    6. PLE quotas 0..11, min from ple_qt46, max from ple_qt47;
    7. DLE on, then wait up to 2 ms each for WDE and PLE ready (bits 1:0).

    A build-time assert checks that the plan fills the 448 KiB FIFO
    (Linux's `dle_used_size` check). The 8852C has no SCC reserve.
  - `PRELOAD_INIT` (`preload_init_set_ax`, MAC 0): USEMAXSZ = 10 x 52 = 520,
    PRELD_FEN, NXT_TXENDWIN = 1, NXT_RSVMINSZ = 52.
  - HFC (`rtw89_mac_hfc_init(reset, en, h2c_en)` with
    `rtw8852c_hfc_param_ini_pcie[SCC]`), in order:
    1. flow control off;
    2. channels ACH0..B1HI: min 13, max 1614. ACH4-7, B1MG and B1HI are in group 1;
    3. public pages: group 0 1614, group 1 1614, max 3228; WP threshold 0;
    4. pre-cost CH0-11 2, H2C 40; WP pre-costs 0;
    5. HCI_FC_CTRL: mode POH (0), WD full condition 1, other full conditions 0;
    6. FC_EN | CH12_EN, then 10 us.

    Before each channel write and before the public-page write, a step
    checks that the DMAC is on, as Linux does. The Linux config checks
    (min >= pre-cost, max <= public max, group 0 + group 1 = public max)
    are build-time asserts.
  - `hfc_pub_check`: with flow control on, group 0 used + group 1 used +
    public available must equal PUB_PAGE_CTRL2. If it does not, the init
    fails with `Error::Check("hfc public pages", sum)`. This is Linux's
    `hfc_pub_info_chk`, which returns -EFAULT.
  - `STA_SCH_INIT`: byte-set SS_EN, then wait up to 2 ms for SS_INIT_DONE_1.
    Then WARM_INIT_FLG on, NONEMPTY_SS2FINFO_EN off, and SS2FINFO_PATH
    destination = WLCPU (0x0a).
  - `MPDU_PROC_INIT`: ACTION_FWD0 0x02a95a95, TF_FWD 0xaa55, set MPDU_PROC
    APPEND_FCS | A_ICV_ERR, CUT_AMSDU_CTRL 0x010e05f0.
  - `SEC_ENG_INIT`: set SEC_ENG_CTRL 0x71f. That is three clocks, TX
    encrypt, RX decrypt, MC/BC decrypt, plus UC_MGNT_DEC on the 8852C. TX
    partial mode is left as the chip has it, because it is cleared only
    for 8852A/B/1B and for the 8852C over USB. Also set SEC_MPDU_PROC
    APPEND_ICV | APPEND_MIC, and SEC_DEBUG1 TX_TIMEOUT_SEL = 2.
  - `SCHEDULER_INIT` + `prebkf`: SIFS_MACTXEN_T1 = 0x41 and BTCCA off. On
    the 8852C the 24 us pre-backoff is written only if SEC_ENG_CTRL
    TX_PARTIAL_MODE reads 0.
  - `CMAC_INIT`, CMAC0, in Linux's order. Each block first checks that the CMAC is on (NAV control has no check in Linux):
    - address CAM: range 0x7f, CLR | EN, then wait up to 2 ms for CLR to clear;
    - RX filter: MGNT/CTRL/DATA = to host (0x55555555), RX_FLTR_OPT = DEFAULT_AX_RX_FLTR (0x030044be), PLCP_HDR_FLTR = 0x7f (16-bit write);
    - CCA: CCA_CONTROL as one read-modify-write. Then `_patch_dis_resp_chk`, whose default branch covers the 8852C: set the RSP_CHK_SIG NAV checks and the TRXPTCL_RESP_0 CCA checks;
    - NAV: PLCP/TF updates on, upper limit on, upper = 25 ms (0xc4);
    - spatial reuse: byte-clear SR_EN, byte-set PLCP_SRC_EN;
    - TMAC: loopback off, TCR underflow threshold 6, TXD FIFO thresholds 7/7;
    - TRX protocol: SIFS CCK 0x0a / OFDM 0x11, RX trigger FCS check, RRSR ref rate 0, RSC 2;
    - RMAC:
      - BA CAM reset with S_AX_BACAM_RST_ALL. If it has not finished after 1 ms the init only counts it (`soft_timeouts`), because Linux only warns;
      - byte-set SSN_SEL;
      - DLK_PROTECT_CTL (16-bit): data timeout 15, CCA timeout 32;
      - RCR CH_EN = 1 (byte);
      - RX MPDU max length 23. That is min(min(178, 127) x 128, 11966) / 512, computed at build time from the quota table;
      - byte-clear VHT_SU_SIGB_CRC_CHK;
    - CMAC common: TX sub-carrier 20/40/80 = 0;
    - protocol, PCIe: HW CTS2SELF on with thresholds 1K/256B, TX arbiter timeout 2 ms (mode bit off), CMAC TX mode 0|1, trigger SS bits off, special report path to WLCPU.

    `cmac_dma_init_ax` returns at once on the 8852C.
  - `DMAC_IMR` and `CMAC_IMR` (`enable_imr_ax` with `rtw8852c_imr_info`):
    one DMAC/CMAC-on check, then for each block a clear followed by a set,
    with the 8852C `_V1` masks. That covers WDRLS, WSEC, MPDU TX (plus the
    8852C extra clear) and RX, station scheduler, TXPKTCTL B0/B1, WDE, PLE,
    packet in, the three dispatchers, CPUIO, BB report, LA, scheduler,
    PTCL, CMAC DMA RX and TX (the 8852C has the second register), PHY
    interface, RMAC and TMAC.
  - `TRX_TAIL`: `err_imr_ctrl_ax(true)` writes DMAC_ERR_IMR and CMAC_ERR_IMR
    as all ones. CMAC1's mask is left alone because there is no CMAC1 RX
    quota. `set_host_rpr_ax` (PCIe): WDRLS mode POH, RLSRPT0 filter map
    all, aggregation 30, timeout 255. Last comes the 8852C clear of
    RSP_CHK_SIG RSP_STATIC_RTS_CHK_SERV_BW_EN (bit 30).
- `init::Init` runs the parts one bounded step at a time. A wait returns
  `More` and nothing blocks. A failure is
  `Error::Step(part, seq::Error { step, name, failure })` or
  `Error::Check(part, value)`.
- `seq` gains `Op::Write16`, `Op::Field8`, `Op::Field16`, so Linux's byte
  and halfword accesses keep their width. It also gains
  `Op::WaitClearSoft`, a bounded wait whose timeout is counted, not fatal.
- The simulated chip now reports SS_INIT_DONE_1 once SS_EN is set, and its
  address-CAM clear and BA CAM reset finish at once. Its flow-control
  accounting adds up, and can be made to come up short (`hfc_lost_pages`).
- `tests/init.rs` has 10 tests:
  - the init on a fresh sim, and after a full firmware boot. That second run moves the DLE from the download plan to the normal plan;
  - end values checked against Linux's numbers: DMAC/CMAC enables, XTAL bytes, DLE pages and all 16 quotas, preload, HFC registers, the DMAC/CMAC/CMAC0 settings, all 27 IMR values, release reports, the RSP_CHK_SIG bit cleared from a preset 1;
  - the prebackoff branch;
  - Linux order (first write of each block), clear before set, byte/halfword widths;
  - stuck waits that name their step: station scheduler, PLE ready, address CAM;
  - a dead DMAC (0xeaeaeaea) refused;
  - an HFC accounting mismatch;
  - the BA CAM soft timeout.

  All 331 `init_regs` constants were checked by script against the pinned
  reg.h/mac.h/core.h/rtw8852c.c values. Composites were evaluated from
  their member bits.

## Provenance (Linux rtw89 at 007722b8211f, GPL-2.0 OR BSD-3-Clause)

| Behaviour | Linux |
|---|---|
| Order: enable_bb_rf, sys_init, trx_init (after partial init = our `boot`) | `rtw89_mac_init` (mac.c) |
| BB/RF enable writes, XTAL SI values | `rtw8852c_mac_enable_bb_rf` (rtw8852c.c); XTAL0/XTAL3/XTAL_SI_* (mac.h) |
| DMAC function/clock values (8852C) | `dmac_func_en_ax` (mac.c) |
| CMAC0 clock then function enable | `cmac_func_en_ax(rtwdev, 0, true)` |
| Nothing for 8852C | `chip_func_en_ax`, `cmac_dma_init_ax` |
| Quota mode SCC, no DBCC | `rtw89_core_init` (`qta_mode = RTW89_QTA_SCC`), `rtw89_mac_is_qta_dbcc` |
| DLE plan and quotas | `rtw8852c_dle_mem_pcie[RTW89_QTA_SCC]`; `rtw89_mac_size` wde_size19, ple_size19, wde_qt18, ple_qt46, ple_qt47 |
| DLE sequence, bound, 2 ms ready | `rtw89_mac_dle_init`, `dle_mix_cfg_ax`, `wde/ple_quota_cfg_ax` (tx_rpt quota 11 on 8852C), `chk_dle_rdy_ax` |
| Preload | `rtw89_mac_preload_init`, `preload_init_set_ax`; PRELD_* (reg.h) |
| HFC values | `rtw8852c_hfc_chcfg_pcie`, `rtw8852c_hfc_pubcfg_pcie`, `rtw89_mac_size.hfc_preccfg_pcie`, RTW89_HCIFC_POH (core.h) |
| HFC sequence and checks | `rtw89_mac_hfc_init`, `hfc_reset_param`, `hfc_ch_cfg_chk`, `hfc_ch_ctrl`, `hfc_pub_cfg_chk`, `hfc_pub_ctrl`, `hfc_mix_cfg_ax`, `hfc_func_en_ax`, `hfc_upd_mix_info`, `hfc_pub_info_chk`; `rtw8852c_page_regs` (`_V1` registers), `dma_ch_mask = 0` |
| DMAC blocks | `sta_sch_init_ax` (+ `_patch_ss2f_path`), `mpdu_proc_init_ax`, `sec_eng_init_ax` |
| CMAC0 blocks | `scheduler_init_ax`, `addr_cam_init_ax`, `rx_fltr_init_ax` (+ `rtw89_mac_typ_fltr_opt_ax`, DEFAULT_AX_RX_FLTR via `default_rx_fltr`), `cca_ctrl_init_ax`, `_patch_dis_resp_chk`, `nav_ctrl_init_ax`, `spatial_reuse_init_ax`, `tmac_init_ax`, `trxptcl_init_ax` (`rtw8852c_rrsr_cfgs`), `rst_bacam`, `rmac_init_ax`, `cmac_com_init_ax`, `ptcl_init_ax` |
| Check DMAC/CMAC on | `rtw89_mac_check_mac_en_ax` |
| IMR | `enable_imr_ax` and the `rtw89_*_imr_enable` helpers; `rtw8852c_imr_info` |
| Error masks, release reports, RSP_CHK_SIG | `err_imr_ctrl_ax`, `set_host_rpr_ax`, end of `trx_init_ax` |
| Plain MMIO on PCIe (io_pack is a no-op) | `rtw89_fw_cmd_ofld_alloc_and_get_io_ops` (fw.c: raw I/O unless USB) |

## Guesses, skips and deviations

There are no guessed values: every offset, bit, value and order above comes
from the pinned sources. Where we deviate from Linux:

1. **Bookkeeping reads skipped.** `hfc_upd_ch_info` reads the 12 channel
   page-info registers, and `hfc_get_mix_info_ax` reads public info 3, WP
   info and the control registers back into `rtwdev->mac.hfc_param`. Both
   happen after flow control is on. Only the public-page sum is checked,
   so we read just what that check needs (PUB_PAGE_INFO1/2, HCI_FC_CTRL,
   PUB_PAGE_CTRL2). The per-channel DMAC-on checks inside `hfc_upd_ch_info`
   are skipped too.
2. **Address-CAM wait reads 32 bits.** Linux polls this wait with
   `rtw89_read16`; the bit is 8, inside the low half.
3. **Dead-register check.** `Op::RequireSet` rejects 0xffffffff and
   0xeaeaeaea. Linux's `check_mac_en` rejects RTW89_R32_EA (0xeaeaeaea) and
   RTW89_R32_DEAD (0xdeadbeef). Against 0xdeadbeef the DMAC check fails
   anyway, since bit 29 is clear, but the CMAC check (bit 30) would pass.
4. **Polling cadence.** Linux polls every 1 us; we return a 1 ms wait,
   which is the crate's `seq` cadence. The bounds are Linux's: DLE 2 ms,
   station scheduler and address CAM 2 ms (TRXCFG_WAIT_CNT), BA CAM 1 ms.
5. **Error path.** On failure Linux's `rtw89_mac_init` powers the MAC off.
   Here the caller gets the error and does the power-off. There is no
   power-off sequence in the crate yet.
6. **Skipped, as planned:** DBCC/CMAC1 (`dbcc_enable_ax`, `band1_enable_ax`,
   the CMAC1 IMR and error mask). The plan has no CMAC1 quota, so Linux
   skips them too.
7. **Simulator only:** the scheduler's init-done bit, the instant CAM resets
   and the HFC accounting are modelled; the timings are not.

## Needs the real TUF A14

- Whether SS_INIT_DONE_1, the address-CAM clear and the BA CAM reset finish
  within their bounds. The service should log `Init::soft_timeouts`.
- The HFC public-page accounting right after flow control comes on.
- What TX_PARTIAL_MODE the 8852C resets to, which decides whether the
  pre-backoff is written. Log SEC_ENG_CTRL.

## Ordering note for the service

Linux `rtw89_core_start` runs `rtw89_mac_init`, and with it this stage,
**before** `rtw89_chip_reset_bb_rf` and the BB/RF tables (`phy`, R4b). The
tables need the BB/RF enable from here. So the order is `boot`, then
`efuse` (Linux reads it in probe after its own download), then `init`,
then the BB/RF reset, then the `phy` tables.

## Next (rest of `rtw89_mac_init`, then `rtw89_core_start`)

1. `rtw89_mac_feat_init`: on the 8852C (`bacam_ver = RTW89_BACAM_V0_EXT`)
   it returns without sending anything, so no BA CAM users H2C is needed
   here. The later `h2c_init_ba_cam` in core_start still applies.
2. `hci.ops->mac_post_init` = `rtw89_pci_ops_mac_post_init_ax`: LTR set
   (`ltr_set`), TX DMA on for every channel (`rtw89_pci_ctrl_txdma_ch_ax`),
   and clearing STOP_WPDMA | STOP_PCIEIO in DMA_STOP1. This is register
   work and the next register slice.
3. `rtw89_fw_send_all_early_h2c` and `rtw89_fw_h2c_set_ofld_cfg`. The
   early list starts empty (`rtw89_core_init`), and neither core.c nor
   fw.c adds to it. It is probably filled from debugfs, which has not been
   checked here.
   So on a plain start it probably sends nothing.
4. `rtw89_btc_ntfy_poweron`, `rtw89_chip_reset_bb_rf` (disable then enable
   BB/RF), then the R4b tables, `bb_postinit`, the RF tables, and
   `rtw89_btc_ntfy_init`.
5. `rtw89_phy_dm_init`; the EDCCA, PPDU status, PHY report and RTS
   threshold band setup.
6. `rtw89_hci_start` (PCIe interrupts), `h2c_fw_log`, `h2c_init_ba_cam`.
7. `add_interface` H2Cs (role, join info, CAM), then `hw_scan`.
