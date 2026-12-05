// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
mod sim;
use sex_wifi_rtw::power::{Failure, PowerOn, Progress, RTL8852C_PCIE};
use sex_wifi_rtw::regs::{self as r, xtal};
use sex_wifi_rtw::devices;
use sim::SimChip;

/// Runs power-on on a simulated clock; returns the result and elapsed microseconds.
fn run(chip: &mut SimChip) -> (Result<(), sex_wifi_rtw::power::Error>, u64) {
    let mut p = PowerOn::new(RTL8852C_PCIE);
    let mut now = 0u64;
    for _ in 0..100_000 {
        match p.advance(chip, now) {
            Ok(Progress::Done) => return (Ok(()), now),
            Ok(Progress::More { wait_us }) => now += wait_us.max(1) as u64,
            Err(e) => return (Err(e), now),
        }
    }
    panic!("power-on never finished; stuck at {:?}", p.current());
}

#[test]
fn identifies_the_tuf_a14_card_only() {
    let c = devices::identify(0x10ec, 0xc852).expect("RTL8852CE");
    assert_eq!(c.id, devices::ChipId::Rtl8852c);
    assert_eq!(c.firmware[0], "rtw89/rtw8852c_fw-2.bin");
    assert!(devices::identify(0x14c3, 0x7925).is_none(), "MT7925 is another driver");
    assert!(devices::identify(0x8086, 0xc852).is_none());
    assert!(devices::identify(0x10ec, 0x8852).is_none());
    assert_eq!(devices::chip_cut(0x0000_1000), 1);
}

#[test]
fn powers_on_mac_dmac_and_cmac0() {
    let mut chip = SimChip::new();
    let (res, us) = run(&mut chip);
    res.expect("power-on");
    assert!(chip.mac_on());
    assert!(us >= 1000, "the 1 ms settle is honoured, took {us} us");
    let pw = chip.reg(r::SYS_PW_CTRL);
    assert_eq!(pw & (r::AFSM_WLSUS_EN | r::AFSM_PCIE_SUS_EN | r::APDM_HPDN | r::APFM_SWLPS | r::APFN_ONMAC), 0);
    assert_eq!(pw & (r::EN_WLON | r::DIS_WLBT_PDNSUSEN_SOPC), r::EN_WLON | r::DIS_WLBT_PDNSUSEN_SOPC);
    assert_eq!(chip.reg(r::DMAC_FUNC_EN), 0x7fff_c000);
    assert_eq!(chip.reg(r::CMAC_FUNC_EN), 0x7000_803f);
    assert_eq!(chip.reg(r::PLATFORM_ENABLE) & 1, 1);
    assert_eq!(chip.reg(r::SYS_ISO_CTRL), r::ISO_EB2CORE, "both EV2EF bits cleared, EB2CORE set");
    assert_eq!(chip.reg(r::SYS_ISO_CTRL_EXTEND), r::R_SYM_ISO_CMAC12PP);
    assert_eq!(chip.reg(r::AFE_CTRL1), 0);
    assert_eq!(chip.reg(r::SPS_DIG_ON_CTRL0) & r::OCP_L1_MASK, r::OCP_L1_MASK);
    assert_eq!((chip.reg(r::LED1_FUNC_SEL) >> 24) & 0xf, 1);
    assert_eq!(chip.reg(r::PMC_DBG_CTRL2) & r::SYSON_DIS_PMCR_WRMSK, 0);
    assert_eq!(chip.reg(0xac) >> 24, 0x81, "BT coexistence told Wi-Fi is on");
    // Analog block: shutdowns released, power-on enables set, RF paths routed.
    assert_eq!(chip.xtal[xtal::ANAPAR_WL as usize], 0x6f);
    assert_eq!(chip.xtal[xtal::XMD_2 as usize], 0x10);
    assert_eq!(chip.xtal[xtal::XMD_4 as usize], 0x00);
    // Platform enable toggled by byte: on, off, on, off, on.
    let toggles: Vec<u32> = chip.writes.iter().filter(|w| w.0 == r::PLATFORM_ENABLE && w.2 == 1).map(|w| w.1 & 1).collect();
    assert_eq!(toggles, [1, 0, 1, 0, 1]);
    // No PCIe+USB strap here, so the combo regulator is left alone.
    assert_eq!(chip.reg(r::LDO_AON_CTRL0), 0);
}

#[test]
fn order_dmac_after_isolation_released() {
    let mut chip = SimChip::new();
    run(&mut chip).0.unwrap();
    let pos = |off: u32| chip.writes.iter().position(|w| w.0 == off).unwrap();
    assert!(pos(r::WLAN_XTAL_SI_CTRL) < pos(r::SYS_ISO_CTRL));
    assert!(pos(r::SYS_ISO_CTRL) < pos(r::DMAC_FUNC_EN));
    assert!(pos(r::DMAC_FUNC_EN) < pos(r::CMAC_FUNC_EN));
}

#[test]
fn combo_strap_powers_down_low_regulator() {
    let mut chip = SimChip::new();
    chip.regs.insert(r::SYS_STATUS1, r::HCI_SEL_PCIE_USB << r::PAD_HCI_SEL_SHIFT);
    run(&mut chip).0.unwrap();
    assert_eq!(chip.reg(r::LDO_AON_CTRL0), r::PD_REGU_L);
}

#[test]
fn refuses_a_mac_already_on() {
    let mut chip = SimChip::new();
    chip.regs.insert(r::IC_PWR_STATE, r::MAC_PWR_ON << r::WLMAC_PWR_STE_SHIFT);
    let e = run(&mut chip).0.unwrap_err();
    assert_eq!((e.step, e.name, e.failure), (0, "mac already on", Failure::AlreadyOn));
    assert!(chip.writes.is_empty(), "nothing written to a live MAC");
}

#[test]
fn dead_rail_times_out_at_its_step() {
    let mut chip = SimChip::new();
    chip.rail_ok = false;
    let (res, us) = run(&mut chip);
    let e = res.unwrap_err();
    assert_eq!((e.name, e.failure), ("wait system power", Failure::Timeout));
    assert!((20_000..22_000).contains(&us), "gave up after ~20 ms, not {us} us");
}

#[test]
fn silent_analog_block_times_out() {
    let mut chip = SimChip::new();
    chip.xtal_reads = None;
    let (res, us) = run(&mut chip);
    let e = res.unwrap_err();
    assert_eq!((e.name, e.failure), ("xtal gnd shdn", Failure::Timeout));
    assert!(us >= 50_000);
}

#[test]
fn slow_analog_block_is_waited_for() {
    let mut chip = SimChip::new();
    chip.xtal_reads = Some(7);
    chip.onmac_reads = 9;
    run(&mut chip).0.unwrap();
    assert_eq!(chip.xtal[xtal::ANAPAR_WL as usize], 0x6f);
}
