// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The boot from a powered card to running firmware, against the simulated chip.
mod sim;
use sex_wifi_mt76::boot::{Boot, Error, Stage};
use sex_wifi_mt76::devices::{self, Chip, Family};
use sex_wifi_mt76::dma;
use sex_wifi_mt76::fw;
use sex_wifi_mt76::mcu;
use sex_wifi_mt76::power::IdError;
use sex_wifi_mt76::regs as r;
use sex_wifi_mt76::seq::{Failure, Progress};
use sim::{bytes, make_patch, make_ram, Memory, SimChip, BUS_BASE};

fn chip_of(f: Family) -> Chip {
    match f { Family::Mt7921 => devices::identify(0x14c3, 0x7961).unwrap(), Family::Mt7925 => devices::identify(0x14c3, 0x7925).unwrap() }
}

fn files(f: Family) -> (Vec<u8>, Vec<u8>) {
    let patch = match f {
        Family::Mt7921 => make_patch(&[(0x90_0000, bytes(10_000, 1), 0)]),
        Family::Mt7925 => make_patch(&[(0x90_0000, bytes(9_000, 1), 0x0100_0000), (0xe000_2800, bytes(5_000, 2), 0x0100_0000)]),
    };
    let ram = make_ram(&[(0x90d000, bytes(20_000, 3), 0x21), (0x221_2800, bytes(4096 * 3, 4), 0x01),
                         (0x404000, bytes(77, 5), 0x01), (0, bytes(300, 6), fw::FW_FEATURE_NON_DL)], 0x18);
    (patch, ram)
}

/// Runs a boot on a simulated clock; returns the result and elapsed microseconds.
fn run(boot: &mut Boot, chip: &mut SimChip, mem: &mut Memory) -> (Result<(), Error>, u64) {
    let mut now = 0u64;
    for _ in 0..200_000 {
        match boot.advance(chip, mem, now) {
            Ok(Progress::Done) => return (Ok(()), now),
            Ok(Progress::More { wait_us }) => now += wait_us.max(1) as u64,
            Err(e) => return (Err(e), now),
        }
    }
    panic!("boot never finished; stuck at {:?} {:?}", boot.stage(), boot.current());
}

fn setup(f: Family) -> (SimChip, Memory) {
    let mut chip = SimChip::new(f);
    let mem = Memory::for_family(f);
    chip.attach(mem.clone());
    (chip, mem)
}

fn boot_ok(f: Family, patch: &[u8], ram: &[u8]) -> (SimChip, u64) {
    let (mut chip, mut mem) = setup(f);
    let mut b = Boot::new(chip_of(f), patch, ram, BUS_BASE, dma::region_bytes(f), false).unwrap();
    let (res, us) = run(&mut b, &mut chip, &mut mem);
    res.unwrap_or_else(|e| panic!("{f:?} boot: {e:?} at {:?}; chip errors {:?}", b.stage(), chip.errors));
    assert!(b.ready());
    assert!(chip.errors.is_empty(), "{:?}", chip.errors);
    assert_eq!(b.stats.stray_events, 0);
    assert_eq!(b.stats.scatter_packets, chip.scatter_packets);
    (chip, us)
}

/// Every downloadable piece arrived whole, in order, with the right request.
fn check_downloads(f: Family, chip: &SimChip, patch: &[u8], ram: &[u8]) {
    let p = fw::Patch::parse(patch).unwrap();
    let r = fw::Ram::parse(ram).unwrap();
    let mut want = Vec::new();
    for i in 0..p.sections as usize { want.push(p.section(i).unwrap()); }
    for i in 0..r.regions as usize { if let Some(piece) = r.region(i).unwrap().piece { want.push(piece); } }
    assert_eq!(chip.downloads.len(), want.len());
    for (d, w) in chip.downloads.iter().zip(&want) {
        assert_eq!((d.addr, d.len, d.mode), (w.addr, w.data.len() as u32, w.mode));
        assert!(d.data == w.data, "bytes of the download to {:#x}", d.addr);
        let cid = mcu::Command::init_download(f, w.addr, 0, 0).cid;
        assert_eq!(d.cid, cid);
    }
    assert_eq!(chip.fw_started, Some(r.start()));
}

#[test]
fn mt7921_boots_to_firmware_ready() {
    let f = Family::Mt7921;
    let (patch, ram) = files(f);
    let (chip, us) = boot_ok(f, &patch, &ram);
    check_downloads(f, &chip, &patch, &ram);
    let cids: Vec<u8> = chip.commands.iter().map(|c| c.cid).collect();
    assert_eq!(cids, [mcu::CMD_NIC_POWER_CTRL, mcu::CMD_PATCH_SEM_CONTROL, mcu::CMD_PATCH_START_REQ, mcu::CMD_PATCH_FINISH_REQ,
        mcu::CMD_PATCH_SEM_CONTROL, mcu::CMD_TARGET_ADDRESS_LEN_REQ, mcu::CMD_TARGET_ADDRESS_LEN_REQ, mcu::CMD_TARGET_ADDRESS_LEN_REQ,
        mcu::CMD_FW_START_REQ]);
    assert_eq!(chip.commands[1].payload, 1u32.to_le_bytes(), "semaphore get");
    assert_eq!(chip.commands[4].payload, 0u32.to_le_bytes(), "semaphore release");
    assert!(!chip.sem_held);
    assert!(us >= 50_000, "the 50 ms WF reset hold is honoured");
    // Probe: WF reset at 0x18000140 through the L1 window, interrupts as Linux sets them.
    let wf = chip.written(r::WFSYS_SW_RST_B_7921);
    assert_eq!(wf.len(), 2);
    assert_eq!(wf[0] & r::WFSYS_SW_RST_B, 0);
    assert_eq!(wf[1] & r::WFSYS_SW_RST_B, r::WFSYS_SW_RST_B);
    assert_eq!(chip.written(r::PCIE_MAC_INT_ENABLE), [0xff]);
    assert_eq!(chip.written(r::WFDMA0_HOST_INT_ENA), [0, dma::IRQ_7921]);
    // MCU init: normal mode, driver own through WF top, L0s off.
    assert_eq!(chip.written(r::SWDEF_MODE), [0]);
    assert_eq!(chip.written(r::TOP_LPCR_HOST_BAND0), [r::TOP_LPCR_HOST_DRV_OWN]);
    assert_ne!(chip.chip_reg(r::PCIE_MAC_PM) & r::PCIE_MAC_PM_L0S_DIS, 0);
    // WFDMA configured and on, scheduler bypassed, prefetch as Linux's general table.
    let glo = chip.chip_reg(r::WFDMA0_GLO_CFG);
    assert_eq!(glo & (r::GLO_CFG_TX_DMA_EN | r::GLO_CFG_RX_DMA_EN), r::GLO_CFG_TX_DMA_EN | r::GLO_CFG_RX_DMA_EN);
    assert_eq!(glo & r::GLO_CFG_DMA_SIZE, 3 << 4);
    assert_ne!(chip.chip_reg(r::DMASHDL_SW_CONTROL) & r::DMASHDL_BYPASS, 0);
    assert_ne!(chip.chip_reg(r::WFDMA_DUMMY_CR) & r::WFDMA_NEED_REINIT, 0);
    assert_eq!(chip.chip_reg(r::WFDMA0_TX_RING0_EXT_CTRL), 0x140 << 16 | 4, "prefetch replaces the depth-4 write");
    assert_eq!(chip.written(r::WFDMA0_TX_RING0_EXT_CTRL), [4, 0x140 << 16 | 4]);
    assert_eq!(chip.chip_reg(r::WFDMA0_TX_RING0_EXT_CTRL + 4 * 17), 0x380 << 16 | 4);
    assert_eq!(chip.written(r::WFDMA0_RST_DRX_PTR), Vec::<u32>::new(), "MT7921 resets only TX pointers");
    // The data RX ring got buffers; ring sizes as Linux's.
    assert_eq!(chip.raw(0xd4524), 1536);
    assert_eq!(chip.raw(0xd4528), 1535);
    assert_eq!(chip.raw(0xd4544), 512, "MCU WA ring");
}

#[test]
fn mt7925_boots_to_firmware_ready() {
    let f = Family::Mt7925;
    let (patch, ram) = files(f);
    let (chip, _) = boot_ok(f, &patch, &ram);
    check_downloads(f, &chip, &patch, &ram);
    assert_eq!(chip.downloads[1].cid, mcu::CMD_PATCH_START_REQ, "0xe0002800 is a patch area on the MT7925");
    assert_ne!(chip.chip_reg(r::HW_EMI_CTL) & r::HW_EMI_CTL_SLPPROT_EN, 0);
    assert_eq!(chip.written(r::WFSYS_SW_RST_B_7925).len(), 2);
    assert_eq!(chip.written(r::WFDMA0_RST_DRX_PTR), [!0]);
    assert_eq!(chip.written(r::WFDMA0_HOST_INT_ENA), [0, dma::IRQ_7925]);
    assert_ne!(chip.chip_reg(r::UWFDMA0_GLO_CFG_EXT1) & 1 << 28, 0);
    assert_eq!(chip.chip_reg(r::WFDMA0_INT_TX_PRI) & 0x7f00, 0x7f00);
    assert_eq!(chip.chip_reg(r::WFDMA0_TX_RING0_EXT_CTRL + 4 * 15), 0x500 << 16 | 4);
    assert_ne!(chip.chip_reg(r::PCIE_MAC_PM_7925) & r::PCIE_MAC_PM_L0S_DIS, 0);
    assert!(chip.written(r::SWDEF_MODE).is_empty(), "MT7925 leaves the mode word alone");
    // Ownership handshake twice: probe and MCU init.
    let own = chip.written(r::CONN_ON_LPCTL);
    assert_eq!(own, [r::LPCR_HOST_SET_OWN, r::LPCR_HOST_CLR_OWN, r::LPCR_HOST_SET_OWN, r::LPCR_HOST_CLR_OWN]);
    assert_eq!(chip.raw(0xd4504), 512, "MT7925 MCU event ring");
}

#[test]
fn warm_chip_with_patch_in_skips_the_patch() {
    let f = Family::Mt7921;
    let (patch, ram) = files(f);
    let (mut chip, mut mem) = setup(f);
    chip.patch_in = true;
    let mut b = Boot::new(chip_of(f), &patch, &ram, BUS_BASE, dma::region_bytes(f), false).unwrap();
    run(&mut b, &mut chip, &mut mem).0.unwrap();
    assert!(b.stats.patch_was_in);
    assert_eq!(chip.downloads.len(), 3, "RAM regions only");
    assert!(!chip.commands.iter().any(|c| c.cid == mcu::CMD_PATCH_FINISH_REQ));
}

#[test]
fn failures_name_what_went_wrong() {
    let f = Family::Mt7921;
    let (patch, ram) = files(f);
    let new = || Boot::new(chip_of(f), &patch, &ram, BUS_BASE, dma::region_bytes(f), false).unwrap();

    let (mut chip, mut mem) = setup(f);
    chip.sem_reply = Some(mcu::PATCH_NOT_DL_SEM_FAIL);
    assert_eq!(run(&mut new(), &mut chip, &mut mem).0, Err(Error::PatchSemaphore(0)));

    let (mut chip, mut mem) = setup(f);
    chip.ignore_cid = Some(mcu::CMD_FW_START_REQ);
    let (res, us) = run(&mut new(), &mut chip, &mut mem);
    assert_eq!(res, Err(Error::NoReply(mcu::CMD_FW_START_REQ)));
    assert!(us >= 3_000_000, "waited the full 3 s, {us}");

    let (mut chip, mut mem) = setup(f);
    chip.own_reads = None;
    let mut b = new();
    let (res, us) = run(&mut b, &mut chip, &mut mem);
    let Err(Error::Step(e)) = res else { panic!("{res:?}") };
    assert_eq!((e.name, e.failure), ("firmware own", Failure::Timeout));
    assert!(us >= 500_000, "ten tries of 50 ms, {us}");
    assert_eq!(chip.written(r::CONN_ON_LPCTL).len(), 10);

    let (mut chip, mut mem) = setup(f);
    chip.wf_dead = true;
    let Err(Error::Step(e)) = run(&mut new(), &mut chip, &mut mem).0 else { panic!() };
    assert_eq!(e.name, "wf init done");

    let (mut chip, mut mem) = setup(f);
    chip.dma_stuck = true;
    chip.regs.insert(r::WFDMA0_GLO_CFG, r::GLO_CFG_TX_DMA_BUSY);
    let Err(Error::Step(e)) = run(&mut new(), &mut chip, &mut mem).0 else { panic!() };
    assert_eq!(e.name, "wfdma idle");

    let (mut chip, mut mem) = setup(f);
    chip.set_chip(r::HW_CHIPID, 0xffff);
    assert_eq!(run(&mut new(), &mut chip, &mut mem).0, Err(Error::Id(IdError::Mismatch(0xffff))));

    let (mut chip, mut mem) = setup(f);
    chip.fwdl_stuck = true;
    assert_eq!(run(&mut new(), &mut chip, &mut mem).0, Err(Error::RingStuck("tx fwdl")));
}

#[test]
fn mt7920_strap_and_aspm_wait() {
    let f = Family::Mt7921;
    let (patch, ram) = files(f);
    let (mut chip, mut mem) = setup(f);
    chip.set_chip(r::HW_BOUND, 1 << 7);
    let mut b = Boot::new(chip_of(f), &patch, &ram, BUS_BASE, dma::region_bytes(f), true).unwrap();
    let mut now = 0;
    // Stop right after the first driver-own request: ASPM links wait 2 ms first.
    loop {
        match b.advance(&mut chip, &mut mem, now).unwrap() {
            Progress::More { wait_us } => { if b.current() == Some("driver own") && wait_us == 2_000 { break; } now += wait_us as u64; }
            Progress::Done => panic!("no ASPM wait"),
        }
    }
    run(&mut b, &mut chip, &mut mem).0.unwrap();
    let id = b.identity.unwrap();
    assert_eq!((id.chip_id, id.revision), (0x7920, 0x7920_0000));
    assert_eq!(b.chip.ram, devices::MT7920_RAM);
}

#[test]
fn real_linux_firmware_boots_the_simulated_chips() {
    let Ok(dir) = std::env::var("SEXOS_MT76_FIRMWARE_DIR") else {
        eprintln!("SEXOS_MT76_FIRMWARE_DIR not set: real firmware test skipped");
        return;
    };
    for (pci, chip_byte) in [(0x7961u16, 0x0du8), (0x7922, 0x10), (0x7925, 0x18)] {
        let c = devices::identify(0x14c3, pci).unwrap();
        let patch = std::fs::read(format!("{dir}/{}", c.patch)).expect("patch file");
        let ram = std::fs::read(format!("{dir}/{}", c.ram)).expect("ram file");
        let p = fw::Patch::parse(&patch).expect("real patch parses");
        let r = fw::Ram::parse(&ram).expect("real ram parses");
        assert_eq!(&p.platform, b"ALPS");
        assert_eq!(r.chip_id, chip_byte, "{}", c.name);
        let (start, opt) = r.start();
        assert_ne!(start, 0, "real images name an entry point");
        assert_eq!(opt, fw::FW_START_OVERRIDE);
        let mut sim = SimChip::new(c.family);
        if pci == 0x7922 { sim.set_chip(r::HW_CHIPID, 0x7922); }
        let mem = Memory::for_family(c.family);
        sim.attach(mem.clone());
        let mut mem = mem;
        let mut b = Boot::new(c, &patch, &ram, BUS_BASE, dma::region_bytes(c.family), false).unwrap();
        run(&mut b, &mut sim, &mut mem).0.unwrap_or_else(|e| panic!("{}: {e:?} {:?}", c.name, sim.errors));
        assert!(sim.errors.is_empty(), "{:?}", sim.errors);
        check_downloads(c.family, &sim, &patch, &ram);
        eprintln!("[wifi.mt76] {}: patch {} sections, ram {} regions, {} bytes in {} pieces, entry {start:#x}",
            c.name, p.sections, r.regions, b.stats.scatter_bytes, b.stats.scatter_packets);
    }
}

#[test]
fn boot_stages_only_move_forward() {
    let f = Family::Mt7925;
    let (patch, ram) = files(f);
    let (mut chip, mut mem) = setup(f);
    let mut b = Boot::new(chip_of(f), &patch, &ram, BUS_BASE, dma::region_bytes(f), false).unwrap();
    let rank = |s: Stage| match s {
        Stage::Own => 0, Stage::Identify => 1, Stage::Reset => 2, Stage::DmaOff => 3, Stage::Rings => 4, Stage::DmaOn => 5,
        Stage::McuOwn => 6, Stage::Restart => 7, Stage::FwState => 8, Stage::PatchSem => 9, Stage::PatchInit(_) | Stage::PatchData(..) => 10,
        Stage::PatchFinish => 11, Stage::PatchRelease => 12, Stage::RamInit(_) | Stage::RamData(..) => 13,
        Stage::FwStart => 14, Stage::FwReady => 15, Stage::Ready => 16,
    };
    let (mut last, mut now, mut waits) = (0, 0u64, 0);
    while !b.ready() {
        if let Progress::More { wait_us } = b.advance(&mut chip, &mut mem, now).unwrap() { now += wait_us.max(1) as u64; waits += 1; }
        let r = rank(b.stage());
        assert!(r >= last, "went back to {:?}", b.stage());
        last = r;
    }
    assert!(waits > 3, "the boot waits instead of spinning");
}
