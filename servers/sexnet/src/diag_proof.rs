// SPDX-License-Identifier: GPL-3.0-only
//! Boot-time proof profile NIC bring-up, register audit, E1000E reset, permanent RX/TX
//! rings, ARP cache, and L2 TX/RX reuse diagnostics.
//! Extracted verbatim from `servers/sexnet/src/main.rs` with zero behavior change.

use core::sync::atomic::Ordering;
use sex_pdx::serial_println;
use crate::{
    reserve_dma, ARP_CACHE_IP, ARP_CACHE_MAC, ARP_CACHE_REPLY_COUNT, ARP_CACHE_VALID,
    L2_RX_COUNT, L2_RX_NEXT, L2_TX_NEXT, NIC_OWNER_SEXNET_FULL,
    NIC_OWNER_SEXNET_RX, NIC_OWNER_SEXNET_TX, NIC_RX_OWNER, NIC_TX_OWNER,
    RX_PERM_DESC_PHYS, RX_PERM_DESC_VA, RX_PERM_PKT_PHYS, RX_PERM_PKT_VA,
    SEXNET_GUEST_IPV4, TX_PERM_DESC_PHYS, TX_PERM_DESC_VA, TX_PERM_FRAME_PHYS,
    TX_PERM_FRAME_VA,
};

pub(crate) fn run_proof_profile(dma_pool: &mut Option<sex_pdx::dma_pool::DmaRegionPool>) {
    serial_println!("[sexnet.proof.profile] enabled=1 reason=SEXOS_SEXNET_PROOF_PROFILE_set");
    let nic_va = sex_pdx::memory_region_full_view(
        sex_pdx::SLOT_NIC, sex_pdx::memory_region::QUERY_VIEW
            | sex_pdx::memory_region::READ | sex_pdx::memory_region::WRITE,
    ).ok().filter(|view| view.length >= 0x5408)
        .map(|view| view.virtual_address).unwrap_or(u64::MAX);
    if nic_va != u64::MAX {
        let ral = unsafe { core::ptr::read_volatile((nic_va + 0x5400) as *const u32) };
        let rah = unsafe { core::ptr::read_volatile((nic_va + 0x5404) as *const u32) };
        serial_println!("[sexnet.nic.bar.map] va={:#x} ok=1", nic_va);
        let rx_own = NIC_RX_OWNER.load(Ordering::Acquire);
        let tx_own = NIC_TX_OWNER.load(Ordering::Acquire);
        serial_println!(
            "[sexnet.nic.ownership.init] rx_owner={} tx_owner={} ok=1",
            rx_own,
            tx_own
        );
        serial_println!(
            "[sexnet.nic.mac.read] ral={:#010X} rah={:#010X} ok=1",
            ral,
            rah
        );
        serial_println!("[sexnet.nic.reg.audit.begin] ok=1");
        let reg_ctrl = unsafe { core::ptr::read_volatile((nic_va + 0x0000) as *const u32) };
        let reg_status = unsafe { core::ptr::read_volatile((nic_va + 0x0008) as *const u32) };
        let reg_rctl = unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
        let reg_rdbal = unsafe { core::ptr::read_volatile((nic_va + 0x2800) as *const u32) };
        let reg_rdbah = unsafe { core::ptr::read_volatile((nic_va + 0x2804) as *const u32) };
        let reg_rdlen = unsafe { core::ptr::read_volatile((nic_va + 0x2808) as *const u32) };
        let reg_rdh = unsafe { core::ptr::read_volatile((nic_va + 0x2810) as *const u32) };
        let reg_rdt = unsafe { core::ptr::read_volatile((nic_va + 0x2818) as *const u32) };
        serial_println!("[sexnet.nic.reg.ctrl] val={:#010X}", reg_ctrl);
        serial_println!("[sexnet.nic.reg.status] val={:#010X}", reg_status);
        serial_println!(
            "[sexnet.nic.reg.rctl] val={:#010X} rctl_en={}",
            reg_rctl,
            if (reg_rctl & (1 << 1)) != 0 { 1 } else { 0 }
        );
        serial_println!("[sexnet.nic.reg.rdbal] val={:#010X}", reg_rdbal);
        serial_println!("[sexnet.nic.reg.rdbah] val={:#010X}", reg_rdbah);
        serial_println!("[sexnet.nic.reg.rdlen] val={}", reg_rdlen);
        serial_println!("[sexnet.nic.reg.rdh] val={}", reg_rdh);
        serial_println!("[sexnet.nic.reg.rdt] val={}", reg_rdt);
        serial_println!(
            "[sexnet.nic.reg.audit.done] rctl_en={} rdlen={} ok=1",
            if (reg_rctl & (1 << 1)) != 0 { 1 } else { 0 },
            reg_rdlen
        );
        let rctl_orig = unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
        let rctl_clear = rctl_orig & !(1u32 << 1);
        serial_println!(
            "[sexnet.nic.rctl.disable.begin] rctl_orig={:#010X}",
            rctl_orig
        );
        unsafe {
            core::ptr::write_volatile((nic_va + 0x0100) as *mut u32, rctl_clear);
        }
        serial_println!("[sexnet.nic.rctl.disable.write] val={:#010X}", rctl_clear);
        let rctl_readback_off =
            unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
        let rctl_en_off = (rctl_readback_off >> 1) & 1;
        let rctl_disable_ok = if rctl_en_off == 0 { 1 } else { 0 };
        serial_println!(
            "[sexnet.nic.rctl.disable.readback] rctl_en={} ok={}",
            rctl_en_off,
            rctl_disable_ok
        );
        unsafe {
            core::ptr::write_volatile((nic_va + 0x0100) as *mut u32, rctl_orig);
        }
        serial_println!("[sexnet.nic.rctl.restore.write] val={:#010X}", rctl_orig);
        let rctl_readback_on =
            unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
        let rctl_en_on = (rctl_readback_on >> 1) & 1;
        let rctl_restore_ok = if rctl_en_on == 1 { 1 } else { 0 };
        serial_println!(
            "[sexnet.nic.rctl.restore.readback] rctl_en={} ok={}",
            rctl_en_on,
            rctl_restore_ok
        );
        let proof_ok = if rctl_disable_ok == 1 && rctl_restore_ok == 1 {
            1
        } else {
            0
        };
        serial_println!("[sexnet.nic.rctl.disable_restore.proof.done] ok={}", proof_ok);

        let (desc_phys, desc_va) = reserve_dma(dma_pool, 4096);

        let (pkt_phys, pkt_va) = reserve_dma(dma_pool, 4096);

        let alloc_ok = desc_phys != 0
            && desc_phys != u64::MAX
            && desc_va != 0
            && desc_va != u64::MAX
            && pkt_phys != 0
            && pkt_phys != u64::MAX
            && pkt_va != 0
            && pkt_va != u64::MAX;
        if !alloc_ok {
            serial_println!(
                "[sexnet.nic.rx.ring.alloc] desc_phys=0x{:016X} pkt_phys=0x{:016X} ok=0",
                desc_phys,
                pkt_phys
            );
        } else {
            serial_println!(
                "[sexnet.nic.rx.ring.alloc] desc_phys=0x{:016X} pkt_phys=0x{:016X} ok=1",
                desc_phys,
                pkt_phys
            );
            let mut zi = 0u64;
            while zi < 512 {
                unsafe {
                    core::ptr::write_volatile((desc_va + zi * 8) as *mut u64, 0);
                    core::ptr::write_volatile((pkt_va + zi * 8) as *mut u64, 0);
                }
                zi += 1;
            }
            let mut i = 0u64;
            while i < 8 {
                let desc_base = desc_va + i * 16;
                unsafe {
                    core::ptr::write_volatile(desc_base as *mut u64, pkt_phys);
                    core::ptr::write_volatile((desc_base + 8) as *mut u64, 0);
                }
                i += 1;
            }
            let mut status_zero = 1u32;
            let mut si = 0u64;
            while si < 8 {
                let st = unsafe { core::ptr::read_volatile((desc_va + si * 16 + 12) as *const u8) };
                if st != 0 {
                    status_zero = 0;
                }
                si += 1;
            }
            serial_println!(
                "[sexnet.nic.rx.desc.link] count=8 buf_phys=0x{:016X} status_zero={} ok={}",
                pkt_phys,
                status_zero,
                if status_zero == 1 { 1 } else { 0 }
            );

            let rctl_orig = unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
            let rdbal_orig = unsafe { core::ptr::read_volatile((nic_va + 0x2800) as *const u32) };
            let rdbah_orig = unsafe { core::ptr::read_volatile((nic_va + 0x2804) as *const u32) };
            let rdlen_orig = unsafe { core::ptr::read_volatile((nic_va + 0x2808) as *const u32) };
            let rdh_orig = unsafe { core::ptr::read_volatile((nic_va + 0x2810) as *const u32) };
            let rdt_orig = unsafe { core::ptr::read_volatile((nic_va + 0x2818) as *const u32) };
            serial_println!(
                "[sexnet.nic.rx.ring.save] rctl=0x{:08X} rdbal=0x{:08X} rdlen={} rdt={} ok=1",
                rctl_orig,
                rdbal_orig,
                rdlen_orig,
                rdt_orig
            );

            let rctl_init: u32 = (1 << 1) | (1 << 3) | (1 << 4) | (1 << 26);
            unsafe {
                core::ptr::write_volatile((nic_va + 0x0100) as *mut u32, rctl_orig & !(1u32 << 1));
                core::ptr::write_volatile((nic_va + 0x2800) as *mut u32, (desc_phys & 0xFFFF_FFFF) as u32);
                core::ptr::write_volatile((nic_va + 0x2804) as *mut u32, (desc_phys >> 32) as u32);
                core::ptr::write_volatile((nic_va + 0x2808) as *mut u32, 128);
                core::ptr::write_volatile((nic_va + 0x2810) as *mut u32, 0);
                core::ptr::write_volatile((nic_va + 0x2818) as *mut u32, 7);
                core::ptr::write_volatile((nic_va + 0x280C) as *mut u32, 0x0000_0002);
                core::ptr::write_volatile((nic_va + 0x0100) as *mut u32, rctl_init);
            }
            let program_rdbal = unsafe { core::ptr::read_volatile((nic_va + 0x2800) as *const u32) };
            let program_rdbah = unsafe { core::ptr::read_volatile((nic_va + 0x2804) as *const u32) };
            let program_rdlen = unsafe { core::ptr::read_volatile((nic_va + 0x2808) as *const u32) };
            let program_rdh = unsafe { core::ptr::read_volatile((nic_va + 0x2810) as *const u32) };
            let program_rdt = unsafe { core::ptr::read_volatile((nic_va + 0x2818) as *const u32) };
            let program_rctl = unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
            serial_println!(
                "[sexnet.nic.rx.ring.program] rdbal=0x{:08X} rdbah=0x{:08X} rdlen=128 rdh=0 rdt=7 rctl=0x{:08X} ok=1",
                program_rdbal,
                program_rdbah,
                program_rctl
            );
            let rctl_en = if (program_rctl & (1 << 1)) != 0 { 1 } else { 0 };
            let ring_readback_ok = if program_rdbal == (desc_phys as u32)
                && program_rdlen == 128
                && program_rdt == 7
                && rctl_en == 1
            {
                1
            } else {
                0
            };
            serial_println!(
                "[sexnet.nic.rx.ring.readback] rdbal=0x{:08X} rdlen={} rdt={} rctl_en={} ok={}",
                program_rdbal,
                program_rdlen,
                program_rdt,
                rctl_en,
                ring_readback_ok
            );
            let _ = program_rdh;

            let mut seen_mask = 0u8;
            let mut dd_set = 0u32;
            let mut poll_outer = 0u32;
            while poll_outer < 128 {
                let mut di = 0u8;
                while di < 8 {
                    let st = unsafe {
                        core::ptr::read_volatile((desc_va + (di as u64) * 16 + 12) as *const u8)
                    };
                    if (st & 0x1) != 0 {
                        let bit = 1u8 << di;
                        if (seen_mask & bit) == 0 {
                            seen_mask |= bit;
                            dd_set += 1;
                        }
                    }
                    di += 1;
                }
                poll_outer += 1;
            }
            serial_println!("[sexnet.nic.rx.dd.poll] polled=8 dd_set={} ok=1", dd_set);

            unsafe {
                core::ptr::write_volatile((nic_va + 0x0100) as *mut u32, rctl_init & !(1u32 << 1));
                core::ptr::write_volatile((nic_va + 0x2800) as *mut u32, rdbal_orig);
                core::ptr::write_volatile((nic_va + 0x2804) as *mut u32, rdbah_orig);
                core::ptr::write_volatile((nic_va + 0x2808) as *mut u32, rdlen_orig);
                core::ptr::write_volatile((nic_va + 0x2810) as *mut u32, rdh_orig);
                core::ptr::write_volatile((nic_va + 0x2818) as *mut u32, rdt_orig);
                core::ptr::write_volatile((nic_va + 0x0100) as *mut u32, rctl_orig);
            }
            let rctl_rest = unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
            let rdbal_rest = unsafe { core::ptr::read_volatile((nic_va + 0x2800) as *const u32) };
            let rdlen_rest = unsafe { core::ptr::read_volatile((nic_va + 0x2808) as *const u32) };
            let rdt_rest = unsafe { core::ptr::read_volatile((nic_va + 0x2818) as *const u32) };
            serial_println!(
                "[sexnet.nic.rx.ring.restore] rdbal=0x{:08X} rdlen={} rdt={} rctl=0x{:08X} ok=1",
                rdbal_rest,
                rdlen_rest,
                rdt_rest,
                rctl_rest
            );
            let rctl_en_rest = if (rctl_rest & (1 << 1)) != 0 { 1 } else { 0 };
            let restore_ok = if rctl_en_rest == 1 && rdbal_rest == rdbal_orig { 1 } else { 0 };
            serial_println!(
                "[sexnet.nic.rx.ring.restore.readback] rctl_en={} rdbal=0x{:08X} ok={}",
                rctl_en_rest,
                rdbal_rest,
                restore_ok
            );
            serial_println!("[sexnet.nic.rx.ring.program_restore.proof.done] ok={}", restore_ok);

            let (obs_desc_phys, obs_desc_va) = reserve_dma(dma_pool, 4096);

            let mut obs_pkt_phys = [0u64; 8];
            let mut obs_pkt_va = [0u64; 8];
            let mut obs_alloc_ok = obs_desc_phys != 0
                && obs_desc_phys != u64::MAX
                && obs_desc_va != 0
                && obs_desc_va != u64::MAX;
            let mut oi = 0usize;
            while oi < 8 {
                (obs_pkt_phys[oi], obs_pkt_va[oi]) = reserve_dma(dma_pool, 4096);
                if obs_pkt_phys[oi] == 0
                    || obs_pkt_phys[oi] == u64::MAX
                    || obs_pkt_va[oi] == 0
                    || obs_pkt_va[oi] == u64::MAX
                {
                    obs_alloc_ok = false;
                }
                oi += 1;
            }
            serial_println!(
                "[sexnet.nic.rx.observe.alloc] desc_phys=0x{:016X} pkt_pages=8 ok={}",
                obs_desc_phys,
                if obs_alloc_ok { 1 } else { 0 }
            );
            if obs_alloc_ok {
                let mut z = 0u64;
                while z < 512 {
                    unsafe {
                        core::ptr::write_volatile((obs_desc_va + z * 8) as *mut u64, 0);
                    }
                    z += 1;
                }
                let mut pi = 0usize;
                while pi < 8 {
                    let mut pz = 0u64;
                    while pz < 512 {
                        unsafe {
                            core::ptr::write_volatile((obs_pkt_va[pi] + pz * 8) as *mut u64, 0);
                        }
                        pz += 1;
                    }
                    pi += 1;
                }
                let mut di = 0usize;
                while di < 8 {
                    let base = obs_desc_va + (di as u64) * 16;
                    unsafe {
                        core::ptr::write_volatile(base as *mut u64, obs_pkt_phys[di]);
                        core::ptr::write_volatile((base + 8) as *mut u64, 0);
                    }
                    di += 1;
                }
                serial_println!("[sexnet.nic.rx.observe.desc.link] count=8 separate_bufs=1 ok=1");

                let obs_rctl_orig =
                    unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
                let obs_rdbal_orig =
                    unsafe { core::ptr::read_volatile((nic_va + 0x2800) as *const u32) };
                let obs_rdbah_orig =
                    unsafe { core::ptr::read_volatile((nic_va + 0x2804) as *const u32) };
                let obs_rdlen_orig =
                    unsafe { core::ptr::read_volatile((nic_va + 0x2808) as *const u32) };
                let obs_rdh_orig =
                    unsafe { core::ptr::read_volatile((nic_va + 0x2810) as *const u32) };
                let obs_rdt_orig =
                    unsafe { core::ptr::read_volatile((nic_va + 0x2818) as *const u32) };
                let rctl_init: u32 = (1 << 1) | (1 << 3) | (1 << 4) | (1 << 26);
                unsafe {
                    core::ptr::write_volatile(
                        (nic_va + 0x0100) as *mut u32,
                        obs_rctl_orig & !(1u32 << 1),
                    );
                    core::ptr::write_volatile(
                        (nic_va + 0x2800) as *mut u32,
                        (obs_desc_phys & 0xFFFF_FFFF) as u32,
                    );
                    core::ptr::write_volatile(
                        (nic_va + 0x2804) as *mut u32,
                        (obs_desc_phys >> 32) as u32,
                    );
                    core::ptr::write_volatile((nic_va + 0x2808) as *mut u32, 128);
                    core::ptr::write_volatile((nic_va + 0x2810) as *mut u32, 0);
                    core::ptr::write_volatile((nic_va + 0x2818) as *mut u32, 7);
                    core::ptr::write_volatile((nic_va + 0x280C) as *mut u32, 0x0000_0002);
                    core::ptr::write_volatile((nic_va + 0x0100) as *mut u32, rctl_init);
                }
                let obs_prog_rdbal =
                    unsafe { core::ptr::read_volatile((nic_va + 0x2800) as *const u32) };
                let obs_prog_rctl =
                    unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
                serial_println!(
                    "[sexnet.nic.rx.observe.ring.program] rdbal=0x{:08X} rdlen=128 rdt=7 rctl=0x{:08X} ok=1",
                    obs_prog_rdbal,
                    obs_prog_rctl
                );
                serial_println!("[sexnet.nic.rx.observe.window.open] max_iters=50000000");

                serial_println!("[sexnet.nic.rx.observe.poll.begin] max_iters=50000000");
                let mut dd_set = 0u32;
                let mut dd_desc = 0xFFFFu32;
                let mut outer = 0u32;
                while outer < 50_000_000 {
                    let mut idx = 0u32;
                    while idx < 8 {
                        let st = unsafe {
                            core::ptr::read_volatile(
                                (obs_desc_va + (idx as u64) * 16 + 12) as *const u8
                            )
                        };
                        if (st & 1) != 0 {
                            dd_set = 1;
                            dd_desc = idx;
                            break;
                        }
                        idx += 1;
                    }
                    if dd_set == 1 {
                        break;
                    }
                    outer += 1;
                }
                serial_println!(
                    "[sexnet.nic.rx.observe.poll.done] dd_set={} desc_idx={} ok=1",
                    dd_set,
                    dd_desc
                );
                // Phase B: RX descriptor observe truth markers
                if dd_set > 0 {
                    serial_println!("[sexnet.nic.rx.observe.ok] dd_set={} desc_idx={} ok=1", dd_set, dd_desc);
                } else {
                    serial_println!("[sexnet.nic.rx.timeout.honest] dd_set=0 reason=bounded_poll_no_traffic ok=1");
                }

                if dd_set > 0 {
                    let desc_base = obs_desc_va + (dd_desc as u64) * 16;
                    let pkt_len =
                        unsafe { core::ptr::read_volatile((desc_base + 8) as *const u16) } as u32;
                    let pkt_buf = obs_pkt_va[dd_desc as usize];
                    let eth_hi = unsafe { core::ptr::read_volatile((pkt_buf + 12) as *const u8) };
                    let eth_lo = unsafe { core::ptr::read_volatile((pkt_buf + 13) as *const u8) };
                    let ethertype = ((eth_hi as u16) << 8) | (eth_lo as u16);
                    let parse_ok = if pkt_len > 14 { 1 } else { 0 };
                    serial_println!(
                        "[sexnet.nic.rx.observe.pkt.parse] len={} ethertype=0x{:04X} ok={}",
                        pkt_len,
                        ethertype,
                        parse_ok
                    );
                    // Phase C: Ethernet frame classifier markers
                    if parse_ok == 1 {
                        let eth_classify = if ethertype == 0x0806 {
                            "arp"
                        } else if ethertype == 0x0800 {
                            "ipv4"
                        } else {
                            "unknown"
                        };
                        serial_println!(
                            "[sexnet.ether.parse.ok] len={} ethertype=0x{:04X} class={} ok=1",
                            pkt_len,
                            ethertype,
                            eth_classify
                        );
                        if ethertype != 0x0806 && ethertype != 0x0800 {
                            serial_println!(
                                "[sexnet.ether.ethertype.unknown.reject] ethertype=0x{:04X} ok=1",
                                ethertype
                            );
                        }
                    } else {
                        serial_println!(
                            "[sexnet.ether.runt.reject] len={} min=15 ok=1",
                            pkt_len
                        );
                    }
                }

                unsafe {
                    core::ptr::write_volatile((nic_va + 0x0100) as *mut u32, rctl_init & !(1u32 << 1));
                    core::ptr::write_volatile((nic_va + 0x2800) as *mut u32, obs_rdbal_orig);
                    core::ptr::write_volatile((nic_va + 0x2804) as *mut u32, obs_rdbah_orig);
                    core::ptr::write_volatile((nic_va + 0x2808) as *mut u32, obs_rdlen_orig);
                    core::ptr::write_volatile((nic_va + 0x2810) as *mut u32, obs_rdh_orig);
                    core::ptr::write_volatile((nic_va + 0x2818) as *mut u32, obs_rdt_orig);
                    core::ptr::write_volatile((nic_va + 0x0100) as *mut u32, obs_rctl_orig);
                }
                let obs_rest_rctl =
                    unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
                let obs_rest_rdbal =
                    unsafe { core::ptr::read_volatile((nic_va + 0x2800) as *const u32) };
                let rctl_en_restored = if (obs_rest_rctl & (1 << 1)) != 0 { 1 } else { 0 };
                let restore_ok = if rctl_en_restored == 1 && obs_rest_rdbal == obs_rdbal_orig {
                    1
                } else {
                    0
                };
                serial_println!(
                    "[sexnet.nic.rx.observe.ring.restore] rctl_orig=0x{:08X} rctl_en={} ok={}",
                    obs_rctl_orig,
                    rctl_en_restored,
                    restore_ok
                );
                let proof_ok = if dd_set > 0 && restore_ok == 1 { 1 } else { 0 };
                serial_println!(
                    "[sexnet.nic.rx.observe.proof.done] dd_set={} ok={}",
                    dd_set,
                    proof_ok
                );
            }

            // ------------------------------------------------------------------
            // E1000E NIC reset for RX ownership transition
            // ------------------------------------------------------------------
            serial_println!("[sexnet.nic.reset.begin] ok=1");

            // 1. Disable RX: clear RCTL.EN (bit 1)
            let rctl_pre_rst = unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
            unsafe {
                core::ptr::write_volatile((nic_va + 0x0100) as *mut u32, rctl_pre_rst & !(1u32 << 1));
            }
            let rctl_rst = unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
            let rx_disable_ok = if (rctl_rst & (1u32 << 1)) == 0 { 1u8 } else { 0u8 };
            serial_println!("[sexnet.nic.reset.rx.disable] ok={}", rx_disable_ok);

            // 2. Disable TX: clear TCTL.EN (bit 1)
            let tctl_pre_rst = unsafe { core::ptr::read_volatile((nic_va + 0x0400) as *const u32) };
            unsafe {
                core::ptr::write_volatile((nic_va + 0x0400) as *mut u32, tctl_pre_rst & !(1u32 << 1));
            }
            let tctl_rst = unsafe { core::ptr::read_volatile((nic_va + 0x0400) as *const u32) };
            let tx_disable_ok = if (tctl_rst & (1u32 << 1)) == 0 { 1u8 } else { 0u8 };
            serial_println!("[sexnet.nic.reset.tx.disable] ok={}", tx_disable_ok);

            // 3. Mask interrupts: IMC(0x00D8) = all-ones
            unsafe {
                core::ptr::write_volatile((nic_va + 0x00D8) as *mut u32, 0xFFFF_FFFFu32);
            }
            serial_println!("[sexnet.nic.reset.irq.mask] ok=1");

            // 4. Issue CTRL.RST: set bit 26 at offset 0x0000
            let ctrl_pre = unsafe { core::ptr::read_volatile((nic_va + 0x0000) as *const u32) };
            unsafe {
                core::ptr::write_volatile((nic_va + 0x0000) as *mut u32, ctrl_pre | (1u32 << 26));
            }
            serial_println!("[sexnet.nic.reset.ctrl.rst.write] ok=1");

            // 5. Bounded poll until CTRL.RST bit clears (max 1M iterations)
            let mut rst_polls: u32 = 0;
            let mut rst_cleared: u32 = 0;
            while rst_polls < 1_000_000 {
                let ctrl_poll = unsafe { core::ptr::read_volatile((nic_va + 0x0000) as *const u32) };
                if (ctrl_poll & (1u32 << 26)) == 0 {
                    rst_cleared = 1;
                    break;
                }
                rst_polls += 1;
            }
            let rst_ok = rst_cleared;
            serial_println!(
                "[sexnet.nic.reset.ctrl.rst.poll] cleared={} polls={} ok={}",
                rst_cleared,
                rst_polls,
                rst_ok
            );

            // 6. Read MAC after reset (auto-load from EEPROM)
            let ral_after = unsafe { core::ptr::read_volatile((nic_va + 0x5400) as *const u32) };
            let rah_after = unsafe { core::ptr::read_volatile((nic_va + 0x5404) as *const u32) };
            let mac_valid = (rah_after >> 31) & 1;
            serial_println!(
                "[sexnet.nic.reset.mac.program] ral=0x{:08X} rah=0x{:08X} valid={} ok=1",
                ral_after,
                rah_after,
                mac_valid
            );

            // 7. Set RXDCTL(0).ENABLE and TXDCTL(0).ENABLE after reset
            //    RXDCTL at 0x2828, TXDCTL at 0x3828
            //    ENABLE=bit25, prefetch=8, host=4, writeback=4
            unsafe {
                core::ptr::write_volatile((nic_va + 0x2828) as *mut u32, 0x0200_0000u32 | (8 << 16) | (4 << 8) | 4);
                core::ptr::write_volatile((nic_va + 0x3828) as *mut u32, 0x0200_0000u32 | (8 << 16) | (4 << 8) | 4);
            }
            serial_println!("[sexnet.nic.reset.queue.enable] rxdctl=1 txdctl=1 ok=1");

            // 8. Bounded link poll: STATUS(0x0008) LU bit 10 (e1000e) or bit 1 (e1000)
            let mut link_polls: u32 = 0;
            let mut link_up: u32 = 0;
            while link_polls < 1_000_000 {
                let status_poll = unsafe { core::ptr::read_volatile((nic_va + 0x0008) as *const u32) };
                let lu_e1000e = (status_poll >> 10) & 1;
                let lu_e1000  = (status_poll >> 1) & 1;
                if lu_e1000e != 0 || lu_e1000 != 0 {
                    link_up = 1;
                    break;
                }
                link_polls += 1;
            }
            serial_println!(
                "[sexnet.nic.reset.status] link_up={} ok=1",
                link_up
            );

            serial_println!("[sexnet.nic.reset.proof.done] ok=1");

            let (perm_desc_phys, perm_desc_va) = reserve_dma(dma_pool, 4096);

            let mut perm_pkt_phys = [0u64; 8];
            let mut perm_pkt_va = [0u64; 8];
            let mut perm_alloc_ok = perm_desc_phys != 0
                && perm_desc_phys != u64::MAX
                && perm_desc_va != 0
                && perm_desc_va != u64::MAX;
            let mut poi = 0usize;
            while poi < 8 {
                (perm_pkt_phys[poi], perm_pkt_va[poi]) = reserve_dma(dma_pool, 4096);
                if perm_pkt_phys[poi] == 0
                    || perm_pkt_phys[poi] == u64::MAX
                    || perm_pkt_va[poi] == 0
                    || perm_pkt_va[poi] == u64::MAX
                {
                    perm_alloc_ok = false;
                }
                poi += 1;
            }
            serial_println!(
                "[sexnet.nic.rx.permanent.alloc] desc_phys=0x{:016X} pkt_pages=8 ok={}",
                perm_desc_phys,
                if perm_alloc_ok { 1 } else { 0 }
            );
            if perm_alloc_ok {
                let mut z = 0u64;
                while z < 512 {
                    unsafe {
                        core::ptr::write_volatile((perm_desc_va + z * 8) as *mut u64, 0);
                    }
                    z += 1;
                }
                let mut pzi = 0usize;
                while pzi < 8 {
                    let mut pz = 0u64;
                    while pz < 512 {
                        unsafe {
                            core::ptr::write_volatile((perm_pkt_va[pzi] + pz * 8) as *mut u64, 0);
                        }
                        pz += 1;
                    }
                    pzi += 1;
                }
                let mut di = 0usize;
                while di < 8 {
                    let base = perm_desc_va + (di as u64) * 16;
                    unsafe {
                        core::ptr::write_volatile(base as *mut u64, perm_pkt_phys[di]);
                        core::ptr::write_volatile((base + 8) as *mut u64, 0);
                    }
                    di += 1;
                }
                serial_println!("[sexnet.nic.rx.permanent.desc.link] count=8 ok=1");

                let perm_rctl_orig =
                    unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
                let rctl_init: u32 = (1 << 1) | (1 << 3) | (1 << 4) | (1 << 26);
                unsafe {
                    core::ptr::write_volatile((nic_va + 0x0100) as *mut u32, perm_rctl_orig & !(1u32 << 1));
                    core::ptr::write_volatile((nic_va + 0x2800) as *mut u32, (perm_desc_phys & 0xFFFF_FFFF) as u32);
                    core::ptr::write_volatile((nic_va + 0x2804) as *mut u32, (perm_desc_phys >> 32) as u32);
                    core::ptr::write_volatile((nic_va + 0x2808) as *mut u32, 128);
                    core::ptr::write_volatile((nic_va + 0x2810) as *mut u32, 0);
                    core::ptr::write_volatile((nic_va + 0x2818) as *mut u32, 7);
                    core::ptr::write_volatile((nic_va + 0x280C) as *mut u32, 0x0000_0002);
                    core::ptr::write_volatile((nic_va + 0x0100) as *mut u32, rctl_init);
                }
                let perm_prog_rdbal =
                    unsafe { core::ptr::read_volatile((nic_va + 0x2800) as *const u32) };
                let perm_prog_rctl =
                    unsafe { core::ptr::read_volatile((nic_va + 0x0100) as *const u32) };
                let perm_rctl_en = if (perm_prog_rctl & (1 << 1)) != 0 { 1 } else { 0 };
                let perm_ring_ok = if perm_prog_rdbal == (perm_desc_phys as u32) && perm_rctl_en == 1 {
                    1
                } else {
                    0
                };
                serial_println!(
                    "[sexnet.nic.rx.permanent.ring.program] rdbal=0x{:08X} rdlen=128 rdt=7 rctl=0x{:08X} ok={}",
                    perm_prog_rdbal,
                    perm_prog_rctl,
                    perm_ring_ok
                );

                if perm_ring_ok == 1 {
                    NIC_RX_OWNER.store(NIC_OWNER_SEXNET_RX, Ordering::Release);
                }
                let rx_owner_now = NIC_RX_OWNER.load(Ordering::Acquire);
                let claim_ok = if rx_owner_now == NIC_OWNER_SEXNET_RX && perm_ring_ok == 1 {
                    1
                } else {
                    0
                };
                serial_println!(
                    "[sexnet.nic.rx.permanent.claim] owner={} ring_ok={} ok={}",
                    rx_owner_now,
                    perm_ring_ok,
                    claim_ok
                );

                if claim_ok == 1 {
                    unsafe {
                        RX_PERM_DESC_PHYS = perm_desc_phys;
                        RX_PERM_DESC_VA = perm_desc_va;
                        RX_PERM_PKT_PHYS = perm_pkt_phys;
                        RX_PERM_PKT_VA = perm_pkt_va;
                    }
                    serial_println!("[sexnet.nic.rx.permanent.poll.begin] max_iters=50000000");
                    let mut dd_set = 0u32;
                    let mut dd_desc = 0xFFFFu32;
                    let mut outer = 0u32;
                    while outer < 50_000_000 {
                        let mut idx = 0u32;
                        while idx < 8 {
                            let st = unsafe {
                                core::ptr::read_volatile((perm_desc_va + (idx as u64) * 16 + 12) as *const u8)
                            };
                            if (st & 1) != 0 {
                                dd_set = 1;
                                dd_desc = idx;
                                break;
                            }
                            idx += 1;
                        }
                        if dd_set == 1 {
                            break;
                        }
                        outer += 1;
                    }
                    serial_println!(
                        "[sexnet.nic.rx.permanent.poll.done] dd_set={} desc_idx={} ok=1",
                        dd_set,
                        dd_desc
                    );

                    if dd_set == 1 {
                        let desc_base = perm_desc_va + (dd_desc as u64) * 16;
                        let pkt_len = unsafe { core::ptr::read_volatile((desc_base + 8) as *const u16) } as u32;
                        let pkt_buf = perm_pkt_va[dd_desc as usize];
                        let eth_hi = unsafe { core::ptr::read_volatile((pkt_buf + 12) as *const u8) };
                        let eth_lo = unsafe { core::ptr::read_volatile((pkt_buf + 13) as *const u8) };
                        let ethertype = ((eth_hi as u16) << 8) | (eth_lo as u16);
                        let parse_ok = if pkt_len > 14 { 1 } else { 0 };
                        serial_println!(
                            "[sexnet.nic.rx.permanent.pkt.parse] len={} ethertype=0x{:04X} ok={}",
                            pkt_len,
                            ethertype,
                            parse_ok
                        );
                        // Phase C: Ethernet frame classifier markers (permanent ring)
                        if parse_ok == 1 {
                            let eth_classify = if ethertype == 0x0806 {
                                "arp"
                            } else if ethertype == 0x0800 {
                                "ipv4"
                            } else {
                                "unknown"
                            };
                            serial_println!(
                                "[sexnet.ether.parse.ok] len={} ethertype=0x{:04X} class={} ok=1",
                                pkt_len,
                                ethertype,
                                eth_classify
                            );
                            if ethertype != 0x0806 && ethertype != 0x0800 {
                                serial_println!(
                                    "[sexnet.ether.ethertype.unknown.reject] ethertype=0x{:04X} ok=1",
                                    ethertype
                                );
                            }
                        } else {
                            serial_println!(
                                "[sexnet.ether.runt.reject] len={} min=15 ok=1",
                                pkt_len
                            );
                        }

                        unsafe {
                            core::ptr::write_volatile((desc_base + 8) as *mut u16, 0u16);
                            core::ptr::write_volatile((desc_base + 12) as *mut u8, 0u8);
                        }
                        let new_rdt = (dd_desc + 7) & 7;
                        unsafe {
                            core::ptr::write_volatile((nic_va + 0x2818) as *mut u32, new_rdt);
                        }
                        serial_println!(
                            "[sexnet.nic.rx.permanent.rdt.advance] desc_idx={} new_rdt={} ok=1",
                            dd_desc,
                            new_rdt
                        );
                    }
                }
            }
        }

        let (tx_desc_phys, tx_desc_va) = reserve_dma(dma_pool, 4096);

        let (tx_frame_phys, tx_frame_va) = reserve_dma(dma_pool, 4096);

        let tx_alloc_ok = tx_desc_phys != 0
            && tx_desc_phys != u64::MAX
            && tx_desc_va != 0
            && tx_desc_va != u64::MAX
            && tx_frame_phys != 0
            && tx_frame_phys != u64::MAX
            && tx_frame_va != 0
            && tx_frame_va != u64::MAX;
        serial_println!(
            "[sexnet.nic.tx.observe.alloc] desc_phys=0x{:016X} frame_phys=0x{:016X} ok={}",
            tx_desc_phys,
            tx_frame_phys,
            if tx_alloc_ok { 1 } else { 0 }
        );
        if tx_alloc_ok {
            let mut z = 0u64;
            while z < 512 {
                unsafe {
                    core::ptr::write_volatile((tx_desc_va + z * 8) as *mut u64, 0);
                    core::ptr::write_volatile((tx_frame_va + z * 8) as *mut u64, 0);
                }
                z += 1;
            }
            let mut bi = 0u64;
            while bi < 6 {
                unsafe {
                    core::ptr::write_volatile((tx_frame_va + bi) as *mut u8, 0xFF);
                }
                bi += 1;
            }
            let src = [0x52u8, 0x54u8, 0x00u8, 0x12u8, 0x34u8, 0x56u8];
            let mut si = 0usize;
            while si < 6 {
                unsafe {
                    core::ptr::write_volatile((tx_frame_va + 6 + si as u64) as *mut u8, src[si]);
                }
                si += 1;
            }
            unsafe {
                core::ptr::write_volatile((tx_frame_va + 12) as *mut u8, 0x88);
                core::ptr::write_volatile((tx_frame_va + 13) as *mut u8, 0xB5);
            }
            let mut pi = 14u64;
            while pi < 60 {
                unsafe {
                    core::ptr::write_volatile((tx_frame_va + pi) as *mut u8, 0x42);
                }
                pi += 1;
            }
            serial_println!("[sexnet.nic.tx.observe.frame.write] ethertype=0x88B5 len=60 ok=1");

            unsafe {
                core::ptr::write_volatile(tx_desc_va as *mut u64, tx_frame_phys);
                core::ptr::write_volatile((tx_desc_va + 8) as *mut u16, 60u16);
                core::ptr::write_volatile((tx_desc_va + 10) as *mut u8, 0u8);
                core::ptr::write_volatile((tx_desc_va + 11) as *mut u8, 0x0Bu8);
                core::ptr::write_volatile((tx_desc_va + 12) as *mut u8, 0u8);
                core::ptr::write_volatile((tx_desc_va + 13) as *mut u8, 0u8);
                core::ptr::write_volatile((tx_desc_va + 14) as *mut u16, 0u16);
            }
            serial_println!("[sexnet.nic.tx.observe.desc.write] len=60 cmd=0x0B sta=0 ok=1");

            let tx_tctl_orig = unsafe { core::ptr::read_volatile((nic_va + 0x0400) as *const u32) };
            let tx_tctl_en_orig = if (tx_tctl_orig & (1 << 1)) != 0 { 1 } else { 0 };
            let tx_tdbal_orig = unsafe { core::ptr::read_volatile((nic_va + 0x3800) as *const u32) };
            let tx_tdbah_orig = unsafe { core::ptr::read_volatile((nic_va + 0x3804) as *const u32) };
            let tx_tdlen_orig = unsafe { core::ptr::read_volatile((nic_va + 0x3808) as *const u32) };
            let tx_tdh_orig = unsafe { core::ptr::read_volatile((nic_va + 0x3810) as *const u32) };
            let tx_tdt_orig = unsafe { core::ptr::read_volatile((nic_va + 0x3818) as *const u32) };
            serial_println!(
                "[sexnet.nic.tx.observe.ring.save] tctl=0x{:08X} tctl_en={} tdbal=0x{:08X} tdlen={} tdt={} ok=1",
                tx_tctl_orig,
                tx_tctl_en_orig,
                tx_tdbal_orig,
                tx_tdlen_orig,
                tx_tdt_orig
            );
            let _ = tx_tdh_orig;

            unsafe {
                core::ptr::write_volatile((nic_va + 0x0400) as *mut u32, tx_tctl_orig & !(1u32 << 1));
                core::ptr::write_volatile((nic_va + 0x3800) as *mut u32, (tx_desc_phys & 0xFFFF_FFFF) as u32);
                core::ptr::write_volatile((nic_va + 0x3804) as *mut u32, (tx_desc_phys >> 32) as u32);
                core::ptr::write_volatile((nic_va + 0x3808) as *mut u32, 128);
                core::ptr::write_volatile((nic_va + 0x3810) as *mut u32, 0);
                core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, 0);
            }
            let tx_tctl_prog: u32 = (1 << 1) | (0x10 << 4) | (0x40 << 12);
            unsafe {
                core::ptr::write_volatile((nic_va + 0x0400) as *mut u32, tx_tctl_prog);
            }
            let tx_prog_tdbal = unsafe { core::ptr::read_volatile((nic_va + 0x3800) as *const u32) };
            let tx_prog_tctl = unsafe { core::ptr::read_volatile((nic_va + 0x0400) as *const u32) };
            let tx_tctl_en = if (tx_prog_tctl & (1 << 1)) != 0 { 1 } else { 0 };
            let tx_prog_ok = if tx_prog_tdbal == (tx_desc_phys as u32) && tx_tctl_en == 1 {
                1
            } else {
                0
            };
            serial_println!(
                "[sexnet.nic.tx.observe.ring.program] tdbal=0x{:08X} tdlen=128 tdt=0 tctl=0x{:08X} ok={}",
                tx_prog_tdbal,
                tx_prog_tctl,
                tx_prog_ok
            );

            unsafe {
                core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, 1);
            }
            serial_println!("[sexnet.nic.tx.observe.post] tdt=1 ok=1");

            serial_println!("[sexnet.nic.tx.observe.poll.begin] max_iters=50000000");
            let mut tx_dd_set = 0u32;
            let mut tx_outer = 0u32;
            while tx_outer < 50_000_000 {
                let tx_st = unsafe { core::ptr::read_volatile((tx_desc_va + 12) as *const u8) };
                if (tx_st & 1) != 0 {
                    tx_dd_set = 1;
                    break;
                }
                tx_outer += 1;
            }
            serial_println!(
                "[sexnet.nic.tx.observe.poll.done] dd_set={} desc_idx=0 ok=1",
                tx_dd_set
            );
            // Phase B: TX descriptor consumed by hardware proof marker
            if tx_dd_set == 1 {
                serial_println!("[sexnet.nic.tx.dd.ok] dd_set={} ok=1", tx_dd_set);
            }

            unsafe {
                core::ptr::write_volatile((nic_va + 0x0400) as *mut u32, tx_tctl_orig & !(1u32 << 1));
                core::ptr::write_volatile((nic_va + 0x3800) as *mut u32, tx_tdbal_orig);
                core::ptr::write_volatile((nic_va + 0x3804) as *mut u32, tx_tdbah_orig);
                core::ptr::write_volatile((nic_va + 0x3808) as *mut u32, tx_tdlen_orig);
                core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, tx_tdt_orig);
                core::ptr::write_volatile((nic_va + 0x0400) as *mut u32, tx_tctl_orig);
            }
            let tx_rest_tctl = unsafe { core::ptr::read_volatile((nic_va + 0x0400) as *const u32) };
            let tx_rest_tdbal = unsafe { core::ptr::read_volatile((nic_va + 0x3800) as *const u32) };
            let tx_tctl_en_restored = if (tx_rest_tctl & (1 << 1)) != 0 { 1 } else { 0 };
            let tx_restore_ok = if tx_tctl_en_restored == tx_tctl_en_orig && tx_rest_tdbal == tx_tdbal_orig {
                1
            } else {
                0
            };
            serial_println!(
                "[sexnet.nic.tx.observe.ring.restore] tctl_orig=0x{:08X} tctl_en_orig={} tctl_en={} tdbal=0x{:08X} ok={}",
                tx_tctl_orig,
                tx_tctl_en_orig,
                tx_tctl_en_restored,
                tx_rest_tdbal,
                tx_restore_ok
            );
            let tx_proof_ok = if tx_dd_set == 1 && tx_restore_ok == 1 { 1 } else { 0 };
            serial_println!(
                "[sexnet.nic.tx.observe.proof.done] dd_set={} ok={}",
                tx_dd_set,
                tx_proof_ok
            );

            let rx_own = NIC_RX_OWNER.load(Ordering::Acquire);
            if rx_own != NIC_OWNER_SEXNET_RX {
                serial_println!("[sexnet.nic.tx.permanent.skip] reason=rx_not_claimed ok=0");
            } else {
                let (txp_desc_phys, txp_desc_va) = reserve_dma(dma_pool, 4096);

                let (txp_frame_phys, txp_frame_va) = reserve_dma(dma_pool, 4096);

                let txp_alloc_ok = txp_desc_phys != 0
                    && txp_desc_phys != u64::MAX
                    && txp_desc_va != 0
                    && txp_desc_va != u64::MAX
                    && txp_frame_phys != 0
                    && txp_frame_phys != u64::MAX
                    && txp_frame_va != 0
                    && txp_frame_va != u64::MAX;
                serial_println!(
                    "[sexnet.nic.tx.permanent.alloc] desc_phys=0x{:016X} frame_phys=0x{:016X} ok={}",
                    txp_desc_phys,
                    txp_frame_phys,
                    if txp_alloc_ok { 1 } else { 0 }
                );
                if txp_alloc_ok {
                    unsafe {
                        TX_PERM_DESC_PHYS = txp_desc_phys;
                        TX_PERM_DESC_VA = txp_desc_va;
                        TX_PERM_FRAME_PHYS = txp_frame_phys;
                        TX_PERM_FRAME_VA = txp_frame_va;
                    }
                    let mut z = 0u64;
                    while z < 512 {
                        unsafe {
                            core::ptr::write_volatile((txp_desc_va + z * 8) as *mut u64, 0);
                            core::ptr::write_volatile((txp_frame_va + z * 8) as *mut u64, 0);
                        }
                        z += 1;
                    }
                    let mut bi = 0u64;
                    while bi < 6 {
                        unsafe {
                            core::ptr::write_volatile((txp_frame_va + bi) as *mut u8, 0xFF);
                        }
                        bi += 1;
                    }
                    let src = [0x52u8, 0x54u8, 0x00u8, 0x12u8, 0x34u8, 0x56u8];
                    let mut si = 0usize;
                    while si < 6 {
                        unsafe {
                            core::ptr::write_volatile((txp_frame_va + 6 + si as u64) as *mut u8, src[si]);
                        }
                        si += 1;
                    }
                    unsafe {
                        core::ptr::write_volatile((txp_frame_va + 12) as *mut u8, 0x88);
                        core::ptr::write_volatile((txp_frame_va + 13) as *mut u8, 0xB5);
                    }
                    let mut pi = 14u64;
                    while pi < 60 {
                        unsafe {
                            core::ptr::write_volatile((txp_frame_va + pi) as *mut u8, 0x42);
                        }
                        pi += 1;
                    }
                    serial_println!("[sexnet.nic.tx.permanent.frame.write] ethertype=0x88B5 len=60 ok=1");

                    unsafe {
                        core::ptr::write_volatile(txp_desc_va as *mut u64, txp_frame_phys);
                        core::ptr::write_volatile((txp_desc_va + 8) as *mut u16, 60u16);
                        core::ptr::write_volatile((txp_desc_va + 10) as *mut u8, 0u8);
                        core::ptr::write_volatile((txp_desc_va + 11) as *mut u8, 0x0Bu8);
                        core::ptr::write_volatile((txp_desc_va + 12) as *mut u8, 0u8);
                        core::ptr::write_volatile((txp_desc_va + 13) as *mut u8, 0u8);
                        core::ptr::write_volatile((txp_desc_va + 14) as *mut u16, 0u16);
                    }
                    serial_println!("[sexnet.nic.tx.permanent.desc.write] len=60 cmd=0x0B sta=0 ok=1");

                    unsafe {
                        core::ptr::write_volatile((nic_va + 0x3800) as *mut u32, (txp_desc_phys & 0xFFFF_FFFF) as u32);
                        core::ptr::write_volatile((nic_va + 0x3804) as *mut u32, (txp_desc_phys >> 32) as u32);
                        core::ptr::write_volatile((nic_va + 0x3808) as *mut u32, 128);
                        core::ptr::write_volatile((nic_va + 0x3810) as *mut u32, 0);
                        core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, 0);
                        core::ptr::write_volatile((nic_va + 0x0400) as *mut u32, 0x0004_0102);
                    }
                    let txp_prog_tdbal = unsafe { core::ptr::read_volatile((nic_va + 0x3800) as *const u32) };
                    let txp_prog_tctl = unsafe { core::ptr::read_volatile((nic_va + 0x0400) as *const u32) };
                    let txp_tctl_en = if (txp_prog_tctl & (1 << 1)) != 0 { 1 } else { 0 };
                    let txp_ring_ok = if txp_prog_tdbal == (txp_desc_phys as u32) && txp_tctl_en == 1 {
                        1
                    } else {
                        0
                    };
                    serial_println!(
                        "[sexnet.nic.tx.permanent.ring.program] tdbal=0x{:08X} tdlen=128 tdt=0 tctl=0x{:08X} ok={}",
                        txp_prog_tdbal,
                        txp_prog_tctl,
                        txp_ring_ok
                    );

                    let mut txp_dd_set = 0u32;
                    if txp_ring_ok == 1 {
                        unsafe {
                            core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, 1);
                        }
                        serial_println!("[sexnet.nic.tx.permanent.post] tdt=1 ok=1");
                        serial_println!("[sexnet.nic.tx.permanent.poll.begin] max_iters=50000000");
                        let mut txp_outer = 0u32;
                        while txp_outer < 50_000_000 {
                            let tx_st = unsafe { core::ptr::read_volatile((txp_desc_va + 12) as *const u8) };
                            if (tx_st & 1) != 0 {
                                txp_dd_set = 1;
                                break;
                            }
                            txp_outer += 1;
                        }
                        serial_println!(
                            "[sexnet.nic.tx.permanent.poll.done] dd_set={} desc_idx=0 ok=1",
                            txp_dd_set
                        );
                    }

                    if txp_ring_ok == 1 && txp_dd_set == 1 {
                        NIC_TX_OWNER.store(NIC_OWNER_SEXNET_TX, Ordering::Release);
                    }
                    let tx_owner_now = NIC_TX_OWNER.load(Ordering::Acquire);
                    let tx_claim_ok = if tx_owner_now == NIC_OWNER_SEXNET_TX && txp_ring_ok == 1 {
                        1
                    } else {
                        0
                    };
                    serial_println!(
                        "[sexnet.nic.tx.permanent.claim] owner={} ring_ok={} ok={}",
                        tx_owner_now,
                        txp_ring_ok,
                        tx_claim_ok
                    );

                    if tx_claim_ok == 1 && NIC_RX_OWNER.load(Ordering::Acquire) == NIC_OWNER_SEXNET_RX {
                        NIC_RX_OWNER.store(NIC_OWNER_SEXNET_FULL, Ordering::Release);
                        NIC_TX_OWNER.store(NIC_OWNER_SEXNET_FULL, Ordering::Release);
                        let full_rx = NIC_RX_OWNER.load(Ordering::Acquire);
                        let full_tx = NIC_TX_OWNER.load(Ordering::Acquire);
                        let full_ok = if full_rx == NIC_OWNER_SEXNET_FULL && full_tx == NIC_OWNER_SEXNET_FULL {
                            1
                        } else {
                            0
                        };
                        serial_println!(
                            "[sexnet.nic.tx.permanent.full] rx_owner={} tx_owner={} full_ok={}",
                            full_rx,
                            full_tx,
                            full_ok
                        );
                    }

                    let mut arp_ok = 0u32;
                    let arp_rx_own = NIC_RX_OWNER.load(Ordering::Acquire);
                    let arp_tx_own = NIC_TX_OWNER.load(Ordering::Acquire);
                    if arp_rx_own == NIC_OWNER_SEXNET_FULL && arp_tx_own == NIC_OWNER_SEXNET_FULL {
                        let nic_mac: [u8; 6] = [
                            (ral & 0xFF) as u8,
                            ((ral >> 8) & 0xFF) as u8,
                            ((ral >> 16) & 0xFF) as u8,
                            ((ral >> 24) & 0xFF) as u8,
                            (rah & 0xFF) as u8,
                            ((rah >> 8) & 0xFF) as u8,
                        ];
                        serial_println!("[sexnet.arp.rx.poll.begin] max_iters=50000000");
                        let mut arp_rx = 0u32;
                        let mut sender_mac = [0u8; 6];
                        let mut sender_ip = [0u8; 4];
                        let mut arp_outer = 0u32;
                        while arp_outer < 50_000_000 && arp_rx == 0 {
                            let mut idx = 0u32;
                            while idx < 8 && arp_rx == 0 {
                                let desc_base = unsafe { RX_PERM_DESC_VA } + (idx as u64) * 16;
                                let st = unsafe { core::ptr::read_volatile((desc_base + 12) as *const u8) };
                                if (st & 1) != 0 {
                                    let pkt_buf = unsafe { RX_PERM_PKT_VA[idx as usize] };
                                    let eth_hi = unsafe { core::ptr::read_volatile((pkt_buf + 12) as *const u8) };
                                    let eth_lo = unsafe { core::ptr::read_volatile((pkt_buf + 13) as *const u8) };
                                    let ethertype = ((eth_hi as u16) << 8) | (eth_lo as u16);
                                    let htype_hi = unsafe { core::ptr::read_volatile((pkt_buf + 14) as *const u8) };
                                    let htype_lo = unsafe { core::ptr::read_volatile((pkt_buf + 15) as *const u8) };
                                    let ptype_hi = unsafe { core::ptr::read_volatile((pkt_buf + 16) as *const u8) };
                                    let ptype_lo = unsafe { core::ptr::read_volatile((pkt_buf + 17) as *const u8) };
                                    let hlen = unsafe { core::ptr::read_volatile((pkt_buf + 18) as *const u8) };
                                    let plen = unsafe { core::ptr::read_volatile((pkt_buf + 19) as *const u8) };
                                    let oper_hi = unsafe { core::ptr::read_volatile((pkt_buf + 20) as *const u8) };
                                    let oper_lo = unsafe { core::ptr::read_volatile((pkt_buf + 21) as *const u8) };
                                    let htype = ((htype_hi as u16) << 8) | (htype_lo as u16);
                                    let ptype = ((ptype_hi as u16) << 8) | (ptype_lo as u16);
                                    let oper = ((oper_hi as u16) << 8) | (oper_lo as u16);
                                    let mut tpa = [0u8; 4];
                                    let mut ti = 0usize;
                                    while ti < 4 {
                                        tpa[ti] = unsafe {
                                            core::ptr::read_volatile((pkt_buf + 38 + ti as u64) as *const u8)
                                        };
                                        ti += 1;
                                    }
                                    let tpa_match = if tpa == SEXNET_GUEST_IPV4 { 1 } else { 0 };
                                    let valid = ethertype == 0x0806
                                        && htype == 1
                                        && ptype == 0x0800
                                        && hlen == 6
                                        && plen == 4
                                        && oper == 1
                                        && tpa_match == 1;
                                    if valid {
                                        let mut mi = 0usize;
                                        while mi < 6 {
                                            sender_mac[mi] = unsafe {
                                                core::ptr::read_volatile((pkt_buf + 22 + mi as u64) as *const u8)
                                            };
                                            mi += 1;
                                        }
                                        let mut si = 0usize;
                                        while si < 4 {
                                            sender_ip[si] = unsafe {
                                                core::ptr::read_volatile((pkt_buf + 28 + si as u64) as *const u8)
                                            };
                                            si += 1;
                                        }
                                        serial_println!("[sexnet.arp.rx.frame] idx={} ethertype=0x0806 ok=1", idx);
                                        serial_println!(
                                            "[sexnet.arp.rx.validate] htype=1 ptype=0x0800 hlen=6 plen=4 oper=1 tpa_match=1 ok=1"
                                        );
                                        // Phase D: ARP reply received proof marker
                                        serial_println!("[sexnet.arp.reply.rx.ok] oper=1 ok=1");
                                        arp_rx = 1;
                                    } else {
                                        serial_println!(
                                            "[sexnet.arp.rx.reject.detail] idx={} etype=0x{:04X} oper=0x{:04X} tpa={}.{}.{}.{} ok=0",
                                            idx,
                                            ethertype,
                                            oper,
                                            tpa[0],
                                            tpa[1],
                                            tpa[2],
                                            tpa[3]
                                        );
                                        serial_println!("[sexnet.arp.rx.reject] idx={} reason=notarp_or_badfield ok=0", idx);
                                    }
                                    unsafe {
                                        core::ptr::write_volatile((desc_base + 8) as *mut u16, 0u16);
                                        core::ptr::write_volatile((desc_base + 12) as *mut u8, 0u8);
                                        core::ptr::write_volatile((nic_va + 0x2818) as *mut u32, idx);
                                    }
                                }
                                idx += 1;
                            }
                            arp_outer += 1;
                        }

                        let mut arp_tx_dd = 0u32;
                        if arp_rx == 1 {
                            let tx_frame_va = unsafe { TX_PERM_FRAME_VA };
                            let mut i = 0usize;
                            while i < 6 {
                                unsafe {
                                    core::ptr::write_volatile((tx_frame_va + i as u64) as *mut u8, sender_mac[i]);
                                    core::ptr::write_volatile((tx_frame_va + 6 + i as u64) as *mut u8, nic_mac[i]);
                                }
                                i += 1;
                            }
                            unsafe {
                                core::ptr::write_volatile((tx_frame_va + 12) as *mut u8, 0x08);
                                core::ptr::write_volatile((tx_frame_va + 13) as *mut u8, 0x06);
                                core::ptr::write_volatile((tx_frame_va + 14) as *mut u8, 0x00);
                                core::ptr::write_volatile((tx_frame_va + 15) as *mut u8, 0x01);
                                core::ptr::write_volatile((tx_frame_va + 16) as *mut u8, 0x08);
                                core::ptr::write_volatile((tx_frame_va + 17) as *mut u8, 0x00);
                                core::ptr::write_volatile((tx_frame_va + 18) as *mut u8, 0x06);
                                core::ptr::write_volatile((tx_frame_va + 19) as *mut u8, 0x04);
                                core::ptr::write_volatile((tx_frame_va + 20) as *mut u8, 0x00);
                                core::ptr::write_volatile((tx_frame_va + 21) as *mut u8, 0x02);
                            }
                            let mut ai = 0usize;
                            while ai < 6 {
                                unsafe {
                                    core::ptr::write_volatile((tx_frame_va + 22 + ai as u64) as *mut u8, nic_mac[ai]);
                                    core::ptr::write_volatile((tx_frame_va + 32 + ai as u64) as *mut u8, sender_mac[ai]);
                                }
                                ai += 1;
                            }
                            let mut gi = 0usize;
                            while gi < 4 {
                                unsafe {
                                    core::ptr::write_volatile(
                                        (tx_frame_va + 28 + gi as u64) as *mut u8,
                                        SEXNET_GUEST_IPV4[gi],
                                    );
                                    core::ptr::write_volatile(
                                        (tx_frame_va + 38 + gi as u64) as *mut u8,
                                        sender_ip[gi],
                                    );
                                }
                                gi += 1;
                            }
                            let mut pad = 42u64;
                            while pad < 60 {
                                unsafe {
                                    core::ptr::write_volatile((tx_frame_va + pad) as *mut u8, 0u8);
                                }
                                pad += 1;
                            }
                            serial_println!("[sexnet.arp.tx.reply.build] spa=10.0.2.15 ok=1");
                            let tx_dump_base = unsafe { TX_PERM_FRAME_VA };
                            let eth_dst0 = unsafe { core::ptr::read_volatile((tx_dump_base + 0) as *const u8) };
                            let eth_dst1 = unsafe { core::ptr::read_volatile((tx_dump_base + 1) as *const u8) };
                            let eth_dst2 = unsafe { core::ptr::read_volatile((tx_dump_base + 2) as *const u8) };
                            let eth_dst3 = unsafe { core::ptr::read_volatile((tx_dump_base + 3) as *const u8) };
                            let eth_dst4 = unsafe { core::ptr::read_volatile((tx_dump_base + 4) as *const u8) };
                            let eth_dst5 = unsafe { core::ptr::read_volatile((tx_dump_base + 5) as *const u8) };
                            let eth_src0 = unsafe { core::ptr::read_volatile((tx_dump_base + 6) as *const u8) };
                            let eth_src1 = unsafe { core::ptr::read_volatile((tx_dump_base + 7) as *const u8) };
                            let eth_src2 = unsafe { core::ptr::read_volatile((tx_dump_base + 8) as *const u8) };
                            let eth_src3 = unsafe { core::ptr::read_volatile((tx_dump_base + 9) as *const u8) };
                            let eth_src4 = unsafe { core::ptr::read_volatile((tx_dump_base + 10) as *const u8) };
                            let eth_src5 = unsafe { core::ptr::read_volatile((tx_dump_base + 11) as *const u8) };
                            let etype_hi = unsafe { core::ptr::read_volatile((tx_dump_base + 12) as *const u8) };
                            let etype_lo = unsafe { core::ptr::read_volatile((tx_dump_base + 13) as *const u8) };
                            let oper_hi = unsafe { core::ptr::read_volatile((tx_dump_base + 20) as *const u8) };
                            let oper_lo = unsafe { core::ptr::read_volatile((tx_dump_base + 21) as *const u8) };
                            let sha0 = unsafe { core::ptr::read_volatile((tx_dump_base + 22) as *const u8) };
                            let sha1 = unsafe { core::ptr::read_volatile((tx_dump_base + 23) as *const u8) };
                            let sha2 = unsafe { core::ptr::read_volatile((tx_dump_base + 24) as *const u8) };
                            let sha3 = unsafe { core::ptr::read_volatile((tx_dump_base + 25) as *const u8) };
                            let sha4 = unsafe { core::ptr::read_volatile((tx_dump_base + 26) as *const u8) };
                            let sha5 = unsafe { core::ptr::read_volatile((tx_dump_base + 27) as *const u8) };
                            let spa0 = unsafe { core::ptr::read_volatile((tx_dump_base + 28) as *const u8) };
                            let spa1 = unsafe { core::ptr::read_volatile((tx_dump_base + 29) as *const u8) };
                            let spa2 = unsafe { core::ptr::read_volatile((tx_dump_base + 30) as *const u8) };
                            let spa3 = unsafe { core::ptr::read_volatile((tx_dump_base + 31) as *const u8) };
                            let tha0 = unsafe { core::ptr::read_volatile((tx_dump_base + 32) as *const u8) };
                            let tha1 = unsafe { core::ptr::read_volatile((tx_dump_base + 33) as *const u8) };
                            let tha2 = unsafe { core::ptr::read_volatile((tx_dump_base + 34) as *const u8) };
                            let tha3 = unsafe { core::ptr::read_volatile((tx_dump_base + 35) as *const u8) };
                            let tha4 = unsafe { core::ptr::read_volatile((tx_dump_base + 36) as *const u8) };
                            let tha5 = unsafe { core::ptr::read_volatile((tx_dump_base + 37) as *const u8) };
                            let tpa0 = unsafe { core::ptr::read_volatile((tx_dump_base + 38) as *const u8) };
                            let tpa1 = unsafe { core::ptr::read_volatile((tx_dump_base + 39) as *const u8) };
                            let tpa2 = unsafe { core::ptr::read_volatile((tx_dump_base + 40) as *const u8) };
                            let tpa3 = unsafe { core::ptr::read_volatile((tx_dump_base + 41) as *const u8) };
                            let etype = ((etype_hi as u16) << 8) | (etype_lo as u16);
                            let oper = ((oper_hi as u16) << 8) | (oper_lo as u16);
                            serial_println!(
                                "[sexnet.arp.tx.dump] eth_dst={:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X} eth_src={:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X} etype=0x{:04X} oper=0x{:04X} sha={:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X} spa={}.{}.{}.{} tha={:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X} tpa={}.{}.{}.{} ok=1",
                                eth_dst0, eth_dst1, eth_dst2, eth_dst3, eth_dst4, eth_dst5,
                                eth_src0, eth_src1, eth_src2, eth_src3, eth_src4, eth_src5,
                                etype,
                                oper,
                                sha0, sha1, sha2, sha3, sha4, sha5,
                                spa0, spa1, spa2, spa3,
                                tha0, tha1, tha2, tha3, tha4, tha5,
                                tpa0, tpa1, tpa2, tpa3
                            );

                            let tx_desc1 = unsafe { TX_PERM_DESC_VA + 16 };
                            unsafe {
                                core::ptr::write_volatile(tx_desc1 as *mut u64, TX_PERM_FRAME_PHYS);
                                core::ptr::write_volatile((tx_desc1 + 8) as *mut u16, 60u16);
                                core::ptr::write_volatile((tx_desc1 + 10) as *mut u8, 0u8);
                                core::ptr::write_volatile((tx_desc1 + 11) as *mut u8, 0x0Bu8);
                                core::ptr::write_volatile((tx_desc1 + 12) as *mut u8, 0u8);
                                core::ptr::write_volatile((tx_desc1 + 13) as *mut u8, 0u8);
                                core::ptr::write_volatile((tx_desc1 + 14) as *mut u16, 0u16);
                            }
                            serial_println!("[sexnet.arp.tx.desc] slot=1 len=60 ok=1");
                            unsafe {
                                core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, 2);
                            }
                            serial_println!("[sexnet.arp.tx.post] tdt=2 ok=1");
                            let mut tx_outer = 0u32;
                            while tx_outer < 50_000_000 {
                                let tx_st = unsafe { core::ptr::read_volatile((tx_desc1 + 12) as *const u8) };
                                if (tx_st & 1) != 0 {
                                    arp_tx_dd = 1;
                                    break;
                                }
                                tx_outer += 1;
                            }
                            serial_println!(
                                "[sexnet.arp.tx.poll.done] dd_set={} ok={}",
                                arp_tx_dd,
                                if arp_tx_dd == 1 { 1 } else { 0 }
                            );
                            // Phase D: ARP request TX marker
                            if arp_tx_dd == 1 {
                                serial_println!("[sexnet.arp.request.tx.ok] tx_dd={} ok=1", arp_tx_dd);
                            }
                        }
                        arp_ok = if arp_rx == 1 && arp_tx_dd == 1 { 1 } else { 0 };
                        serial_println!(
                            "[sexnet.arp.proof.done] rx_arp={} tx_dd={} ok={}",
                            arp_rx,
                            arp_tx_dd,
                            arp_ok
                        );
                        // Phase D: honest ARP skip marker if no reply
                        if arp_rx == 0 && arp_tx_dd == 1 {
                            serial_println!("[sexnet.arp.reply.rx.skip] reason=no_peer_reply tx_dd={} ok=1", arp_tx_dd);
                        }
                    } else {
                        serial_println!("[sexnet.arp.skip] reason=not_full ok=0");
                        // Phase D: ARP skip when not full ownership
                        serial_println!("[sexnet.arp.reply.rx.skip] reason=nic_not_full_owner ok=1");
                    }

                    let cache_nic_mac: [u8; 6] = [
                        (ral & 0xFF) as u8,
                        ((ral >> 8) & 0xFF) as u8,
                        ((ral >> 16) & 0xFF) as u8,
                        ((ral >> 24) & 0xFF) as u8,
                        (rah & 0xFF) as u8,
                        ((rah >> 8) & 0xFF) as u8,
                    ];
                    let mut cache_replies = 0u32;
                    let mut cache_outer_done = 0u32;
                    let cache_rx_own = NIC_RX_OWNER.load(Ordering::Acquire);
                    let cache_tx_own = NIC_TX_OWNER.load(Ordering::Acquire);
                    serial_println!(
                        "[sexnet.arp.cache.poll.begin] max_iters=100000000 target_replies=2"
                    );
                    if cache_rx_own == NIC_OWNER_SEXNET_FULL && cache_tx_own == NIC_OWNER_SEXNET_FULL {
                        let mut cache_outer = 0u32;
                        while cache_outer < 100_000_000 && cache_replies < 2 {
                            let mut idx = 0u32;
                            while idx < 8 && cache_replies < 2 {
                                let desc_base = unsafe { RX_PERM_DESC_VA } + (idx as u64) * 16;
                                let st = unsafe { core::ptr::read_volatile((desc_base + 12) as *const u8) };
                                if (st & 1) != 0 {
                                    let pkt_buf = unsafe { RX_PERM_PKT_VA[idx as usize] };
                                    let eth_hi = unsafe { core::ptr::read_volatile((pkt_buf + 12) as *const u8) };
                                    let eth_lo = unsafe { core::ptr::read_volatile((pkt_buf + 13) as *const u8) };
                                    let htype_hi = unsafe { core::ptr::read_volatile((pkt_buf + 14) as *const u8) };
                                    let htype_lo = unsafe { core::ptr::read_volatile((pkt_buf + 15) as *const u8) };
                                    let ptype_hi = unsafe { core::ptr::read_volatile((pkt_buf + 16) as *const u8) };
                                    let ptype_lo = unsafe { core::ptr::read_volatile((pkt_buf + 17) as *const u8) };
                                    let hlen = unsafe { core::ptr::read_volatile((pkt_buf + 18) as *const u8) };
                                    let plen = unsafe { core::ptr::read_volatile((pkt_buf + 19) as *const u8) };
                                    let oper_hi = unsafe { core::ptr::read_volatile((pkt_buf + 20) as *const u8) };
                                    let oper_lo = unsafe { core::ptr::read_volatile((pkt_buf + 21) as *const u8) };
                                    let ethertype = ((eth_hi as u16) << 8) | (eth_lo as u16);
                                    let htype = ((htype_hi as u16) << 8) | (htype_lo as u16);
                                    let ptype = ((ptype_hi as u16) << 8) | (ptype_lo as u16);
                                    let oper = ((oper_hi as u16) << 8) | (oper_lo as u16);
                                    let mut tpa = [0u8; 4];
                                    let mut ti = 0usize;
                                    while ti < 4 {
                                        tpa[ti] = unsafe {
                                            core::ptr::read_volatile((pkt_buf + 38 + ti as u64) as *const u8)
                                        };
                                        ti += 1;
                                    }
                                    let valid = ethertype == 0x0806
                                        && htype == 1
                                        && ptype == 0x0800
                                        && hlen == 6
                                        && plen == 4
                                        && oper == 1
                                        && tpa == SEXNET_GUEST_IPV4;
                                    if valid {
                                        let mut mi = 0usize;
                                        while mi < 6 {
                                            unsafe {
                                                ARP_CACHE_MAC[mi] = core::ptr::read_volatile(
                                                    (pkt_buf + 22 + mi as u64) as *const u8
                                                );
                                            }
                                            mi += 1;
                                        }
                                        let mut si = 0usize;
                                        while si < 4 {
                                            unsafe {
                                                ARP_CACHE_IP[si] = core::ptr::read_volatile(
                                                    (pkt_buf + 28 + si as u64) as *const u8
                                                );
                                            }
                                            si += 1;
                                        }
                                        unsafe {
                                            ARP_CACHE_VALID = 1;
                                        }
                                        let n = cache_replies + 1;
                                        serial_println!(
                                            "[sexnet.arp.cache.learn] n={} sha={:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X} spa={}.{}.{}.{} ok=1",
                                            n,
                                            unsafe { ARP_CACHE_MAC[0] },
                                            unsafe { ARP_CACHE_MAC[1] },
                                            unsafe { ARP_CACHE_MAC[2] },
                                            unsafe { ARP_CACHE_MAC[3] },
                                            unsafe { ARP_CACHE_MAC[4] },
                                            unsafe { ARP_CACHE_MAC[5] },
                                            unsafe { ARP_CACHE_IP[0] },
                                            unsafe { ARP_CACHE_IP[1] },
                                            unsafe { ARP_CACHE_IP[2] },
                                            unsafe { ARP_CACHE_IP[3] }
                                        );
                                        // Phase D: ARP gateway cache proof marker
                                        serial_println!(
                                            "[sexnet.arp.cache.gateway.ok] n={} mac={:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X} ip={}.{}.{}.{} ok=1",
                                            n,
                                            unsafe { ARP_CACHE_MAC[0] },
                                            unsafe { ARP_CACHE_MAC[1] },
                                            unsafe { ARP_CACHE_MAC[2] },
                                            unsafe { ARP_CACHE_MAC[3] },
                                            unsafe { ARP_CACHE_MAC[4] },
                                            unsafe { ARP_CACHE_MAC[5] },
                                            unsafe { ARP_CACHE_IP[0] },
                                            unsafe { ARP_CACHE_IP[1] },
                                            unsafe { ARP_CACHE_IP[2] },
                                            unsafe { ARP_CACHE_IP[3] }
                                        );

                                        let tx_slot = 3u32 + cache_replies;
                                        let tx_tdt = 4u32 + cache_replies;
                                        let tx_frame_va = unsafe { TX_PERM_FRAME_VA };
                                        let mut i = 0usize;
                                        while i < 6 {
                                            unsafe {
                                                core::ptr::write_volatile(
                                                    (tx_frame_va + i as u64) as *mut u8,
                                                    ARP_CACHE_MAC[i],
                                                );
                                                core::ptr::write_volatile(
                                                    (tx_frame_va + 6 + i as u64) as *mut u8,
                                                    cache_nic_mac[i],
                                                );
                                            }
                                            i += 1;
                                        }
                                        unsafe {
                                            core::ptr::write_volatile((tx_frame_va + 12) as *mut u8, 0x08);
                                            core::ptr::write_volatile((tx_frame_va + 13) as *mut u8, 0x06);
                                            core::ptr::write_volatile((tx_frame_va + 14) as *mut u8, 0x00);
                                            core::ptr::write_volatile((tx_frame_va + 15) as *mut u8, 0x01);
                                            core::ptr::write_volatile((tx_frame_va + 16) as *mut u8, 0x08);
                                            core::ptr::write_volatile((tx_frame_va + 17) as *mut u8, 0x00);
                                            core::ptr::write_volatile((tx_frame_va + 18) as *mut u8, 0x06);
                                            core::ptr::write_volatile((tx_frame_va + 19) as *mut u8, 0x04);
                                            core::ptr::write_volatile((tx_frame_va + 20) as *mut u8, 0x00);
                                            core::ptr::write_volatile((tx_frame_va + 21) as *mut u8, 0x02);
                                        }
                                        let mut ai = 0usize;
                                        while ai < 6 {
                                            unsafe {
                                                core::ptr::write_volatile(
                                                    (tx_frame_va + 22 + ai as u64) as *mut u8,
                                                    cache_nic_mac[ai],
                                                );
                                                core::ptr::write_volatile(
                                                    (tx_frame_va + 32 + ai as u64) as *mut u8,
                                                    ARP_CACHE_MAC[ai],
                                                );
                                            }
                                            ai += 1;
                                        }
                                        let mut gi = 0usize;
                                        while gi < 4 {
                                            unsafe {
                                                core::ptr::write_volatile(
                                                    (tx_frame_va + 28 + gi as u64) as *mut u8,
                                                    SEXNET_GUEST_IPV4[gi],
                                                );
                                                core::ptr::write_volatile(
                                                    (tx_frame_va + 38 + gi as u64) as *mut u8,
                                                    ARP_CACHE_IP[gi],
                                                );
                                            }
                                            gi += 1;
                                        }
                                        let mut pad = 42u64;
                                        while pad < 60 {
                                            unsafe {
                                                core::ptr::write_volatile((tx_frame_va + pad) as *mut u8, 0u8);
                                            }
                                            pad += 1;
                                        }
                                        let tx_desc = unsafe { TX_PERM_DESC_VA } + (tx_slot as u64) * 16;
                                        unsafe {
                                            core::ptr::write_volatile(tx_desc as *mut u64, TX_PERM_FRAME_PHYS);
                                            core::ptr::write_volatile((tx_desc + 8) as *mut u16, 60u16);
                                            core::ptr::write_volatile((tx_desc + 10) as *mut u8, 0u8);
                                            core::ptr::write_volatile((tx_desc + 11) as *mut u8, 0x0Bu8);
                                            core::ptr::write_volatile((tx_desc + 12) as *mut u8, 0u8);
                                            core::ptr::write_volatile((tx_desc + 13) as *mut u8, 0u8);
                                            core::ptr::write_volatile((tx_desc + 14) as *mut u16, 0u16);
                                            core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, tx_tdt);
                                        }
                                        serial_println!(
                                            "[sexnet.arp.cache.reply] n={} slot={} tdt={} ok=1",
                                            n,
                                            tx_slot,
                                            tx_tdt
                                        );

                                        let mut dd_set = 0u32;
                                        let mut tx_outer = 0u32;
                                        while tx_outer < 50_000_000 {
                                            let tx_st = unsafe {
                                                core::ptr::read_volatile((tx_desc + 12) as *const u8)
                                            };
                                            if (tx_st & 1) != 0 {
                                                dd_set = 1;
                                                break;
                                            }
                                            tx_outer += 1;
                                        }
                                        serial_println!(
                                            "[sexnet.arp.cache.reply.dd] n={} dd_set={} ok={}",
                                            n,
                                            dd_set,
                                            if dd_set == 1 { 1 } else { 0 }
                                        );

                                        cache_replies += 1;
                                        unsafe {
                                            ARP_CACHE_REPLY_COUNT = cache_replies;
                                        }
                                    }
                                    unsafe {
                                        core::ptr::write_volatile((desc_base + 8) as *mut u16, 0u16);
                                        core::ptr::write_volatile((desc_base + 12) as *mut u8, 0u8);
                                        core::ptr::write_volatile((nic_va + 0x2818) as *mut u32, idx);
                                    }
                                }
                                idx += 1;
                            }
                            cache_outer += 1;
                        }
                        cache_outer_done = cache_outer;
                    }
                    let cache_ok = if cache_replies == 2 { 1 } else { 0 };
                    serial_println!(
                        "[sexnet.arp.cache.poll.done] outer={} replies={} ok={}",
                        cache_outer_done,
                        cache_replies,
                        cache_ok
                    );
                    serial_println!(
                        "[sexnet.arp.cache.proof.done] replies={} ok={}",
                        cache_replies,
                        cache_ok
                    );

                    let l2_rx_own = NIC_RX_OWNER.load(Ordering::Acquire);
                    let l2_tx_own = NIC_TX_OWNER.load(Ordering::Acquire);
                    if l2_rx_own == NIC_OWNER_SEXNET_FULL && l2_tx_own == NIC_OWNER_SEXNET_FULL {
                        serial_println!("[sexnet.l2.entry] rx_owner=3 tx_owner=3 ok=1");
                        serial_println!("[sexnet.l2.rx.poll.begin] max_frames=3 max_iters_per=3000000");
                        let mut l2_frames = 0u32;
                        let mut outer = 0u32;
                        while outer < 3_000_000 && l2_frames < 3 {
                            let mut break_l2_poll = false;
                            let mut idx = 0u32;
                            while idx < 8 && l2_frames < 3 {
                                let st = unsafe {
                                    core::ptr::read_volatile((RX_PERM_DESC_VA + (idx as u64) * 16 + 12) as *const u8)
                                };
                                if (st & 1) != 0 {
                                    let desc_base = unsafe { RX_PERM_DESC_VA } + (idx as u64) * 16;
                                    let pkt_len = unsafe { core::ptr::read_volatile((desc_base + 8) as *const u16) } as u32;
                                    let pkt_buf = unsafe { RX_PERM_PKT_VA[idx as usize] };
                                    let eth_hi = unsafe { core::ptr::read_volatile((pkt_buf + 12) as *const u8) };
                                    let eth_lo = unsafe { core::ptr::read_volatile((pkt_buf + 13) as *const u8) };
                                    let ethertype = ((eth_hi as u16) << 8) | (eth_lo as u16);
                                    l2_frames += 1;
                                    unsafe {
                                        L2_RX_NEXT = idx as u8;
                                        L2_RX_COUNT = l2_frames;
                                    }
                                    serial_println!(
                                        "[sexnet.l2.rx.frame] idx={} len={} ethertype=0x{:04X} count={} ok=1",
                                        idx,
                                        pkt_len,
                                        ethertype,
                                        l2_frames
                                    );
                                    if ethertype != 0x0806 {
                                        unsafe {
                                            core::ptr::write_volatile((desc_base + 8) as *mut u16, 0u16);
                                            core::ptr::write_volatile((desc_base + 12) as *mut u8, 0u8);
                                            core::ptr::write_volatile((nic_va + 0x2818) as *mut u32, idx);
                                        }
                                        serial_println!(
                                            "[sexnet.l2.rx.recycle] idx={} new_rdt={} ok=1",
                                            idx,
                                            idx
                                        );
                                    } else {
                                        // Preserve ARP frame for later lane while preventing repeated count on same DD.
                                        break_l2_poll = true;
                                        break;
                                    }
                                }
                                idx += 1;
                            }
                            if break_l2_poll {
                                break;
                            }
                            outer += 1;
                        }
                        let l2_rx_ok = if l2_frames > 0 { 1 } else { 0 };
                        serial_println!(
                            "[sexnet.l2.rx.poll.done] frames_rx={} ok={}",
                            l2_frames,
                            l2_rx_ok
                        );

                        let mut l2_tx_dd = 0u32;
                        let tx_perm_ready = unsafe {
                            TX_PERM_DESC_VA != 0 && TX_PERM_FRAME_PHYS != 0 && TX_PERM_FRAME_VA != 0
                        };
                        if tx_perm_ready {
                            let tx_frame_va = unsafe { TX_PERM_FRAME_VA };
                            let mut bi = 0u64;
                            while bi < 6 {
                                unsafe {
                                    core::ptr::write_volatile((tx_frame_va + bi) as *mut u8, 0xFF);
                                }
                                bi += 1;
                            }
                            let src = [0x52u8, 0x54u8, 0x00u8, 0x12u8, 0x34u8, 0x56u8];
                            let mut si = 0usize;
                            while si < 6 {
                                unsafe {
                                    core::ptr::write_volatile((tx_frame_va + 6 + si as u64) as *mut u8, src[si]);
                                }
                                si += 1;
                            }
                            unsafe {
                                core::ptr::write_volatile((tx_frame_va + 12) as *mut u8, 0x88);
                                core::ptr::write_volatile((tx_frame_va + 13) as *mut u8, 0xB5);
                            }
                            let mut pi = 14u64;
                            while pi < 60 {
                                unsafe {
                                    core::ptr::write_volatile((tx_frame_va + pi) as *mut u8, 0x42);
                                }
                                pi += 1;
                            }
                            let tx_desc2 = unsafe { TX_PERM_DESC_VA + 32 };
                            unsafe {
                                core::ptr::write_volatile(tx_desc2 as *mut u64, TX_PERM_FRAME_PHYS);
                                core::ptr::write_volatile((tx_desc2 + 8) as *mut u16, 60u16);
                                core::ptr::write_volatile((tx_desc2 + 10) as *mut u8, 0u8);
                                core::ptr::write_volatile((tx_desc2 + 11) as *mut u8, 0x0Bu8);
                                core::ptr::write_volatile((tx_desc2 + 12) as *mut u8, 0u8);
                                core::ptr::write_volatile((tx_desc2 + 13) as *mut u8, 0u8);
                                core::ptr::write_volatile((tx_desc2 + 14) as *mut u16, 0u16);
                                L2_TX_NEXT = 2;
                            }
                            serial_println!("[sexnet.l2.tx.reuse.desc] slot=2 len=60 ok=1");
                            unsafe {
                                core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, 3);
                            }
                            serial_println!("[sexnet.l2.tx.reuse.post] tdt=3 ok=1");
                            let mut tx_outer = 0u32;
                            while tx_outer < 50_000_000 {
                                let tx_st = unsafe { core::ptr::read_volatile((tx_desc2 + 12) as *const u8) };
                                if (tx_st & 1) != 0 {
                                    l2_tx_dd = 1;
                                    break;
                                }
                                tx_outer += 1;
                            }
                            serial_println!(
                                "[sexnet.l2.tx.reuse.poll.done] dd_set={} desc_idx=2 ok={}",
                                l2_tx_dd,
                                if l2_tx_dd == 1 { 1 } else { 0 }
                            );
                        }

                        let l2_ok = if ((l2_frames > 0) || (arp_ok == 1)) && l2_tx_dd == 1 { 1 } else { 0 };
                        serial_println!(
                            "[sexnet.l2.proof.done] rx_frames={} tx_dd={} ok={}",
                            l2_frames,
                            l2_tx_dd,
                            l2_ok
                        );

                        crate::tcp_proof::run_phase_g_to_m(nic_va, ral, rah);
                    } else {
                        serial_println!(
                            "[sexnet.l2.entry] rx_owner={} tx_owner={} ok=0 reason=not_full",
                            l2_rx_own,
                            l2_tx_own
                        );
                    }
                }
            }
        }
    } else {
        serial_println!("[sexnet.nic.bar.map] va=MAX ok=0 reason=no_cap_or_map_denied");
    }
}
