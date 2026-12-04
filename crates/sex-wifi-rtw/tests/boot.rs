// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
mod sim;
use sex_wifi_rtw::boot::{Boot, Error, Stage, ATTEMPTS};
use sex_wifi_rtw::fw::{Container, FwType, Image};
use sex_wifi_rtw::pcie::{self, Layout};
use sex_wifi_rtw::regs as r;
use sex_wifi_rtw::seq::{Failure, Progress};
use sim::{Memory, SimChip, BUS_BASE};

const REGION: u64 = 8 << 20;

fn image_bytes() -> Vec<u8> {
    let mut v = vec![0u8; 32];
    v[4..8].copy_from_slice(&[0, 27, 138, 1]);
    v[24..28].copy_from_slice(&(3u32 << 8).to_le_bytes());
    for (t, len, ck) in [(2u32, 70_000u32, false), (1, 9_000, true), (9, 960, false)] {
        v.extend_from_slice(&0x0010_0000u32.to_le_bytes());
        v.extend_from_slice(&(len | t << 24 | if ck { 1 << 28 } else { 0 }).to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
    }
    for (i, len) in [70_000usize, 9_008, 960].iter().enumerate() { v.extend((0..*len).map(|b| (b * 13 + i * 7) as u8)); }
    v
}

struct Run { chip: SimChip, us: u64, calls: u32 }

fn boot(img: &Image<'_>, setup: impl FnOnce(&mut SimChip)) -> (Result<(), Error>, Run, u8, u32) {
    boot_with(img, Layout::standard(REGION).unwrap(), setup)
}

fn boot_with(img: &Image<'_>, l: Layout, setup: impl FnOnce(&mut SimChip)) -> (Result<(), Error>, Run, u8, u32) {
    let mut chip = SimChip::new();
    chip.rom_strict = true;
    chip.regs.insert(r::SYS_CFG1, 1 << 12); // B-cut
    setup(&mut chip);
    let mut mem = Memory::new(REGION as usize);
    chip.attach(mem.clone());
    pcie::post_rx_buffers(&mut mem, &l, BUS_BASE);
    let mut b = Boot::new(img, 2020, l, BUS_BASE, 1);
    let mut now = 0u64;
    let mut calls = 0;
    let res = loop {
        calls += 1;
        assert!(calls < 1_000_000, "boot never finished at {:?}", b.stage);
        match b.advance(&mut chip, &mut mem, now) {
            Ok(Progress::Done) => break Ok(()),
            Ok(Progress::More { wait_us }) => now += wait_us.max(1) as u64,
            Err(e) => break Err(e),
        }
    };
    let (attempt, sent) = (b.attempt, b.packets_sent);
    (res, Run { chip, us: now, calls }, attempt, sent)
}

fn sections(img: &Image<'_>) -> Vec<u8> { img.sections().iter().filter(|s| !s.ignore).flat_map(|s| s.body.to_vec()).collect() }

#[test]
fn boots_to_firmware_ready() {
    let raw = image_bytes();
    let img = Image::parse(&raw, None).unwrap();
    let (res, run, attempt, sent) = boot(&img, |_| {});
    res.unwrap();
    let c = &run.chip;
    assert_eq!(attempt, 0);
    assert_eq!(c.rom.starts, 1);
    assert_eq!(c.rom.got, sections(&img), "every section byte reached the boot ROM in order");
    assert_eq!(c.rom.header, raw[..32 + 3 * 16].iter().enumerate()
        .map(|(i, &b)| if (28..30).contains(&i) { 2020u16.to_le_bytes()[i - 28] } else { b }).collect::<Vec<_>>());
    assert_eq!(sent as usize, 1 + 35 + 5 + 1);
    assert_eq!(c.rom.dropped, 0);
    let st = (c.reg(r::WCPU_FW_CTRL) & r::FWDL_STS_MASK) >> r::FWDL_STS_SHIFT;
    assert_eq!(st, r::fwdl::WCPU_FW_INIT_RDY);
    // Download-mode memory and flow control as set.
    assert_eq!(c.reg(r::PLE_QTA_CFG + 12), 256 | 256 << 16);
    assert_eq!(c.reg(r::WDE_QTA_CFG + 4), 60);
    assert_eq!(c.reg(r::PLE_PKTBUF_CFG) & r::PKTBUF_CFG_MASK, 2544 << 16 | 16 << 8 | 1);
    assert_eq!(c.reg(r::CH_PAGE_CTRL), 40 << 16);
    assert_eq!(c.reg(r::HCI_FC_CTRL) & (r::HCI_FC_EN | r::HCI_FC_CH12_EN), r::HCI_FC_CH12_EN);
    assert_eq!(c.cpu_mem.get(&(r::CPU_LOCAL + 0x40)), Some(&0), "CPU watchdog off");
    assert!(run.us >= 6_000, "1 ms power settle + 5 ms ROM settle honoured ({} us)", run.us);
    println!("[gate.wifi.rtw.boot] synthetic ok calls={} us={}", run.calls, run.us);
}

#[test]
fn rejected_image_is_retried_then_accepted() {
    let raw = image_bytes();
    let img = Image::parse(&raw, None).unwrap();
    let (res, run, attempt, _) = boot(&img, |c| c.rom.reject = Some((2, r::fwdl::CHECKSUM_FAIL)));
    res.unwrap();
    assert_eq!(attempt, 2, "two checksum failures, third attempt good");
    assert_eq!(run.chip.rom.starts, 3);
}

#[test]
fn gives_up_after_five_attempts() {
    let raw = image_bytes();
    let img = Image::parse(&raw, None).unwrap();
    let (res, run, attempt, _) = boot(&img, |c| c.rom.reject = Some((99, r::fwdl::SECURITY_FAIL)));
    assert_eq!(res.unwrap_err(), Error::Rejected(r::fwdl::SECURITY_FAIL));
    assert_eq!(attempt, ATTEMPTS);
    assert_eq!(run.chip.rom.starts, ATTEMPTS as u32);
}

#[test]
fn silent_cpu_times_out_on_its_path() {
    let raw = image_bytes();
    let img = Image::parse(&raw, None).unwrap();
    let (res, run, _, _) = boot(&img, |c| c.rom.mute = true);
    assert_eq!(res.unwrap_err(), Error::PathTimeout(Stage::WaitH2cPath));
    assert!(run.us >= 5 * 400_000, "five 400 ms waits");
}

#[test]
fn powered_mac_is_refused() {
    let raw = image_bytes();
    let img = Image::parse(&raw, None).unwrap();
    let (res, _, _, _) = boot(&img, |c| { c.regs.insert(r::IC_PWR_STATE, 1 << 8); });
    match res.unwrap_err() {
        Error::Step(Stage::Power, e) => assert_eq!(e.failure, Failure::AlreadyOn),
        e => panic!("{e:?}"),
    }
}

/// The real B-cut firmware boots on the simulated chip byte for byte.
#[test]
fn real_firmware_boots_on_the_sim() {
    let Ok(dir) = std::env::var("SEXOS_RTW_FIRMWARE_DIR") else { eprintln!("[gate.wifi.rtw] real firmware not fetched; skipped"); return };
    let data = std::fs::read(format!("{dir}/rtw8852c_fw-2.bin")).unwrap();
    let raw = Container::parse(&data).unwrap().select(FwType::Normal, 1).unwrap();
    let img = Image::parse(raw, None).unwrap();
    let (res, run, _, sent) = boot(&img, |_| {});
    res.unwrap();
    assert_eq!(run.chip.rom.got, sections(&img));
    println!("[gate.wifi.rtw.boot] rtw8852c_fw-2 cut=1 packets={sent} bytes={} calls={}", run.chip.rom.got.len(), run.calls);
}

/// CH12 stops taking packets mid-download: the boot gives up after its retries
/// instead of waiting for ring space forever.
#[test]
fn stalled_command_ring_times_out() {
    let raw = image_bytes();
    let img = Image::parse(&raw, None).unwrap();
    let l = Layout::plan(4, 256, 256, 11_498, REGION).unwrap();
    let (res, _run, attempt, _) = boot_with(&img, l, |c| c.ch12_budget = Some(1 + 10));
    assert_eq!(res.unwrap_err(), Error::RingStalled);
    assert_eq!(attempt, ATTEMPTS);
}
