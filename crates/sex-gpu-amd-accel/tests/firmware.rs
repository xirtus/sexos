// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The Strix Halo (GC 11.5.1 + SDMA 6.1.1) firmware load list, built from files
//! whose headers carry the field values of the real linux-firmware files
//! (`amdgpu/gc_11_5_1_*.bin`, `sdma_6_1_1.bin`, read 2026-12-04; payloads are
//! filler), then loaded through the simulated PSP and powered up through the
//! simulated PMFW and RLC.
mod sim;
use sex_gpu_amd_accel::firmware::{self, Files, Ucode};
use sex_gpu_amd_accel::psp::{fw, Psp};
use sex_gpu_amd_accel::smu::{self, Smu};
use sex_gpu_amd_accel::{gfx, Error, GpuMem};
use sim::*;

/// A firmware file: common header, then the header-specific words, payload
/// bytes set to `(offset / 64) as u8` so every slice has its own content.
fn file(total: u32, hdr: u32, major: u16, minor: u16, ip: (u16, u16), ver: u32, ucode: u32, words: &[u32]) -> Vec<u8> {
    let mut f: Vec<u8> = (0..total).map(|i| (i / 64) as u8).collect();
    let mut w = |o: usize, v: &[u8]| f[o..o + v.len()].copy_from_slice(v);
    w(0, &total.to_le_bytes());
    w(4, &hdr.to_le_bytes());
    w(8, &major.to_le_bytes());
    w(10, &minor.to_le_bytes());
    w(12, &ip.0.to_le_bytes());
    w(14, &ip.1.to_le_bytes());
    w(16, &ver.to_le_bytes());
    w(20, &ucode.to_le_bytes());
    w(24, &256u32.to_le_bytes());
    w(28, &0u32.to_le_bytes());
    for (i, v) in words.iter().enumerate() { w(32 + i * 4, &v.to_le_bytes()); }
    for b in &mut f[32 + words.len() * 4..256] { *b = 0; }
    f
}

struct Set { pfp: Vec<u8>, me: Vec<u8>, mec: Vec<u8>, rlc: Vec<u8>, mes: Vec<u8>, mes1: Vec<u8>, imu: Vec<u8>, sdma: Vec<u8> }

fn strix_halo() -> Set {
    let mes_addrs = [0xf000_5000, 0xffff_ffff, 0xf010_0000, 0xffff_ffff];
    Set {
        pfp: file(263424, 44, 1, 0, (11, 0), 0x35, 263168, &[0x23, 0x10000, 0x80]),
        me: file(263424, 44, 1, 0, (11, 0), 0x21, 263168, &[0x23, 0x10000, 0x80]),
        mec: file(268160, 44, 1, 0, (11, 0), 0x24, 267904, &[0x23, 0x104c0, 0xe0]),
        rlc: file(161040, 204, 2, 3, (11, 0), 0x1153_0506, 25088, &[
            0x1, 0, 0, 0, 0, 0, 0x13a, 0x13b, 0, 0x17b, 0, 0x6300, 0, 0x6300, 0, 0, 0, 0,
            0, 0, 0, 0, 0x6300, 0, 0, 0xa00, 0x6300, 0, 0, 0x6210, 0x6d00,
            0x10200, 0xcf10, 0x8200, 0x1d110,
            0x1153_0506, 0x1, 0x2200, 0x25310, 0, 0, 0, 0,
        ]),
        mes: file(267232, 72, 1, 0, (11, 0), 0, 266976, &[0, 0x212e0, 0x100, 0, 0x20000, 0x213e0, mes_addrs[0], mes_addrs[1], mes_addrs[2], mes_addrs[3]]),
        mes1: file(238720, 72, 1, 0, (11, 0), 0, 238464, &[0, 0x1a380, 0x100, 0, 0x20000, 0x1a480, mes_addrs[0], mes_addrs[1], mes_addrs[2], mes_addrs[3]]),
        imu: file(132352, 48, 1, 0, (11, 0), 0x0b35_2000, 132096, &[0x10200, 0, 0x10200, 0x10200]),
        sdma: file(34560, 64, 2, 0, (6, 0), 0x12, 34304, &[0x3c, 0x4400, 0x1000, 0x80, 0x4500, 0x4200, 0x1000, 0]),
    }
}

impl Set {
    fn files(&self, with_imu: bool) -> Files<'_> {
        Files { pfp: &self.pfp, me: &self.me, mec: &self.mec, rlc: &self.rlc, mes: &self.mes, mes1: &self.mes1, imu: with_imu.then_some(&self.imu[..]), sdma: &self.sdma }
    }
    /// Which file and where in it a slice comes from.
    fn locate(&self, b: &[u8]) -> (&'static str, usize, usize) {
        for (name, f) in [("pfp", &self.pfp), ("me", &self.me), ("mec", &self.mec), ("rlc", &self.rlc), ("mes", &self.mes), ("mes1", &self.mes1), ("imu", &self.imu), ("sdma", &self.sdma)] {
            let (s, e) = (f.as_ptr() as usize, f.as_ptr() as usize + f.len());
            let p = b.as_ptr() as usize;
            if p >= s && p + b.len() <= e { return (name, p - s, b.len()); }
        }
        panic!("slice from no file");
    }
}

#[test]
fn strix_halo_load_list() {
    let set = strix_halo();
    let list = firmware::gfx11_apu(&set.files(true)).unwrap();
    let got: Vec<(Ucode, u32, &str, usize, usize)> = list.iter().map(|p| {
        let (f, o, l) = set.locate(p.bytes.unwrap());
        (p.id, p.fw_type, f, o, l)
    }).collect();
    assert_eq!(got, vec![
        (Ucode::SdmaTh0, fw::SDMA_UCODE_TH0, "sdma", 0x100, 0x4400),
        (Ucode::SdmaTh1, fw::SDMA_UCODE_TH1, "sdma", 0x4500, 0x4200),
        (Ucode::CpPfp, fw::CP_PFP, "pfp", 0x100, 0x40400),
        (Ucode::CpMe, fw::CP_ME, "me", 0x100, 0x40400),
        (Ucode::CpMec1, fw::CP_MEC, "mec", 0x100, 0x41300),
        (Ucode::CpMec1Jt, fw::CP_MEC_ME1, "mec", 0x41400, 0x380),
        (Ucode::CpMes, fw::CP_MES, "mes", 0x100, 0x212e0),
        (Ucode::CpMesData, fw::MES_STACK, "mes", 0x213e0, 0x20000),
        (Ucode::CpMes1, fw::CP_MES_KIQ, "mes1", 0x100, 0x1a380),
        (Ucode::CpMes1Data, fw::MES_KIQ_STACK, "mes1", 0x1a480, 0x20000),
        (Ucode::ImuI, fw::IMU_I, "imu", 0x100, 0x10200),
        (Ucode::ImuD, fw::IMU_D, "imu", 0x10300, 0x10200),
        (Ucode::RlcRestoreListGpm, fw::RLC_RESTORE_LIST_GPM_MEM, "rlc", 0x6300, 0xa00),
        (Ucode::RlcRestoreListSrm, fw::RLC_RESTORE_LIST_SRM_MEM, "rlc", 0x6d00, 0x6210),
        (Ucode::RlcIram, fw::RLC_IRAM, "rlc", 0xcf10, 0x10200),
        (Ucode::RlcDram, fw::RLC_DRAM_BOOT, "rlc", 0x1d110, 0x8200),
        (Ucode::RlcP, fw::RLC_P, "rlc", 0x25310, 0x2200),
        (Ucode::RlcG, fw::RLC_G, "rlc", 0x100, 0x6200),
    ]);
    assert_eq!(list.largest(), 0x41300);

    let m = firmware::mes(&set.mes).unwrap();
    assert_eq!((m.code_start, m.data_start), (0xffff_ffff_f000_5000, 0xffff_ffff_f010_0000));
    let r = firmware::rlc(&set.rlc).unwrap();
    assert_eq!((r.version, r.minor, r.v.len(), r.restore_cntl.len()), (0x1153_0506, 3, 0, 0));
    let c = firmware::cp(&set.mec).unwrap();
    assert_eq!((c.version, c.feature), (0x24, 0x23));

    // Without the IMU file, PSP is told to use the platform's copy.
    let list = firmware::gfx11_apu(&set.files(false)).unwrap();
    let imu: Vec<_> = list.iter().filter(|p| p.bytes.is_none()).map(|p| (p.id, p.size())).collect();
    assert_eq!(imu, vec![(Ucode::ImuI, firmware::IMU_IFWI_SIZE), (Ucode::ImuD, firmware::IMU_IFWI_SIZE)]);
}

#[test]
fn broken_files_are_refused() {
    let set = strix_halo();
    let mut f = set.files(true);
    let cut = &set.rlc[..0x25000];
    f.rlc = cut;
    assert!(firmware::gfx11_apu(&f).is_err(), "RLC_P runs past the end of a cut file");
    let mut sdma_v3 = set.sdma.clone();
    sdma_v3[8] = 3;
    let mut f = set.files(true);
    f.sdma = &sdma_v3;
    assert!(firmware::gfx11_apu(&f).is_err(), "an RS64 SDMA (v3) file is not a two-thread one");
    let mut jt = set.mec.clone();
    jt[36..40].copy_from_slice(&0x2000_0000u32.to_le_bytes());
    assert!(firmware::cp(&jt).is_err());
    assert!(firmware::mes(&set.mes[..200]).is_err());
}

#[test]
fn strix_halo_gfx_power_up() {
    let set = strix_halo();
    let list = firmware::gfx11_apu(&set.files(true)).unwrap();
    let mut chip = Chip::alive();
    let mut d = NoDelay;
    let mut p = Psp::new(MP0, MEM).unwrap();
    let mut s = Smu::new(MP1);
    const STAGING: u64 = 0x0400_0000;
    let placed = run(&mut chip, |m, mem| {
        p.ring_create(m, mem, &mut d).unwrap();
        mem.write(TOC_AT, &0x100u32.to_le_bytes());
        let tmr = p.load_toc(m, mem, &mut d, TOC_AT, 0x100).unwrap();
        p.setup_tmr(m, mem, &mut d, 0x0080_0000, tmr, 0x8_0080_0000).unwrap();
        assert_eq!(gfx::load_firmware(&mut p, m, mem, &mut d, STAGING, 0x1000, &list), Err(Error::BadArgument), "staging too small");
        gfx::power_up(&mut p, &mut s, m, mem, &mut d, GC, STAGING, 0x4_2000, &list).unwrap()
    });
    let want: Vec<u64> = list.iter().map(|p| fnv(p.bytes.unwrap())).collect();
    assert_eq!(chip.sums, want, "each image went to PSP whole and in order");
    assert_eq!(chip.loaded.last().unwrap().0, fw::RLC_G);
    assert_eq!(placed[0], 0x80_0000);
    assert!(placed[..list.len()].windows(2).all(|w| w[1] > w[0]));
    assert_eq!(chip.smu_log, vec![(smu::Msg::EnableGfxImu as u32, smu::IMU_GFXOFF_ENABLE)]);
}

#[test]
fn gfx_that_never_boots_times_out() {
    let set = strix_halo();
    let list = firmware::gfx11_apu(&set.files(false)).unwrap();
    let mut chip = Chip::alive();
    chip.gfx_dead = true;
    let mut d = NoDelay;
    let mut p = Psp::new(MP0, MEM).unwrap();
    let mut s = Smu::new(MP1);
    let r = run(&mut chip, |m, mem| {
        p.ring_create(m, mem, &mut d).unwrap();
        p.setup_tmr(m, mem, &mut d, 0x0080_0000, 0x60_0000, 0x8_0080_0000).unwrap();
        gfx::power_up(&mut p, &mut s, m, mem, &mut d, GC, 0x0400_0000, 0x4_2000, &list)
    });
    assert_eq!(r, Err(Error::Timeout(gc_at(gfx::reg::RLC_BOOTLOAD_STATUS))));
    // The IMU images went as "use the platform's copy" (address 0).
    let imu: Vec<_> = chip.loaded.iter().filter(|l| l.0 == fw::IMU_I || l.0 == fw::IMU_D).map(|l| (l.1, l.2)).collect();
    assert_eq!(imu, vec![(0, firmware::IMU_IFWI_SIZE), (0, firmware::IMU_IFWI_SIZE)]);
}
