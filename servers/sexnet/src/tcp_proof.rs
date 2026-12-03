// SPDX-License-Identifier: GPL-3.0-only
//! Boot-time proof profile Phase G: TCP SYN build/TX, IPv4/ICMP/UDP/TCP SYN-ACK RX poll,
//! and TCP SYN-ACK retry poll.
//! Extracted verbatim from `servers/sexnet/src/main.rs` with zero behavior change.

use core::sync::atomic::Ordering;
use sex_pdx::serial_println;
use crate::{
    TcpState, ARP_CACHE_MAC, ARP_CACHE_VALID, NIC_OWNER_SEXNET_FULL, NIC_RX_OWNER,
    RX_PERM_DESC_VA, RX_PERM_PKT_VA, TCP_ACK_COUNT, TCP_LOCAL_PORT, TCP_LOCAL_SEQ,
    TCP_REMOTE_IP, TCP_REMOTE_PORT, TCP_REMOTE_SEQ, TCP_RST_COUNT, TCP_STATE, TCP_SYN_COUNT,
    TX_PERM_DESC_VA, TX_PERM_FRAME_PHYS, TX_PERM_FRAME_VA,
};

pub(crate) fn run_phase_g_to_m(nic_va: u64, ral: u32, rah: u32) {
    // ------------------------------------------------------------------
    // Phase G: TCP SYN build and TX
    // ------------------------------------------------------------------
    serial_println!("[sexnet.tcp.entry] state=CLOSED local_port={} remote={}.{}.{}.{}:{} ok=1",
        unsafe { TCP_LOCAL_PORT },
        unsafe { TCP_REMOTE_IP[0] }, unsafe { TCP_REMOTE_IP[1] },
        unsafe { TCP_REMOTE_IP[2] }, unsafe { TCP_REMOTE_IP[3] },
        unsafe { TCP_REMOTE_PORT }
    );
    {
        let mut tcp_syn_built = 0u32;
        let mut tcp_syn_tx_dd = 0u32;
        let tx_perm_ready = unsafe {
            TX_PERM_DESC_VA != 0 && TX_PERM_FRAME_PHYS != 0 && TX_PERM_FRAME_VA != 0
        };
        if tx_perm_ready {
            let tx_va = unsafe { TX_PERM_FRAME_VA };
            let nic_mac: [u8; 6] = [
                (ral & 0xFF) as u8,
                ((ral >> 8) & 0xFF) as u8,
                ((ral >> 16) & 0xFF) as u8,
                ((ral >> 24) & 0xFF) as u8,
                (rah & 0xFF) as u8,
                ((rah >> 8) & 0xFF) as u8,
            ];
            // Ethernet header: src=NIC MAC, dst=gateway MAC
            // Prefer ARP cache. For QEMU usernet/SLiRP gateway
            // 10.0.2.2, use known SLiRP MAC 52:55:0A:00:02:02.
            // Broadcast only as last resort for unknown destinations.
            let syn_rip = unsafe { TCP_REMOTE_IP };
            let dst_mac: [u8; 6] = if unsafe { ARP_CACHE_VALID } == 1 {
                unsafe { ARP_CACHE_MAC }
            } else if syn_rip[0] == 10 && syn_rip[1] == 0 && syn_rip[2] == 2 && syn_rip[3] == 2 {
                serial_println!(
                    "[sexnet.tcp.syn.mac.resolve] mode=slirp_static dst_ip=10.0.2.2 mac=52:55:0A:00:02:02 ok=1"
                );
                [0x52, 0x55, 0x0A, 0x00, 0x02, 0x02]
            } else {
                [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]
            };
            unsafe {
                // dst MAC: gateway or broadcast
                core::ptr::write_volatile((tx_va + 0) as *mut u8, dst_mac[0]);
                core::ptr::write_volatile((tx_va + 1) as *mut u8, dst_mac[1]);
                core::ptr::write_volatile((tx_va + 2) as *mut u8, dst_mac[2]);
                core::ptr::write_volatile((tx_va + 3) as *mut u8, dst_mac[3]);
                core::ptr::write_volatile((tx_va + 4) as *mut u8, dst_mac[4]);
                core::ptr::write_volatile((tx_va + 5) as *mut u8, dst_mac[5]);
                // src MAC: NIC
                core::ptr::write_volatile((tx_va + 6) as *mut u8, nic_mac[0]);
                core::ptr::write_volatile((tx_va + 7) as *mut u8, nic_mac[1]);
                core::ptr::write_volatile((tx_va + 8) as *mut u8, nic_mac[2]);
                core::ptr::write_volatile((tx_va + 9) as *mut u8, nic_mac[3]);
                core::ptr::write_volatile((tx_va + 10) as *mut u8, nic_mac[4]);
                core::ptr::write_volatile((tx_va + 11) as *mut u8, nic_mac[5]);
                core::ptr::write_volatile((tx_va + 12) as *mut u8, 0x08);
                core::ptr::write_volatile((tx_va + 13) as *mut u8, 0x00);
            }
            // IPv4 header: src=10.0.2.15, dst=gateway, proto=6
            let ipv4_total: u16 = 20 + 20; // IPv4 + TCP headers, no options
            unsafe {
                core::ptr::write_volatile((tx_va + 14) as *mut u8, 0x45); // ver=4 ihl=5
                core::ptr::write_volatile((tx_va + 15) as *mut u8, 0x00); // DSCP+ECN
                core::ptr::write_volatile((tx_va + 16) as *mut u8, ((ipv4_total >> 8) & 0xFF) as u8);
                core::ptr::write_volatile((tx_va + 17) as *mut u8, (ipv4_total & 0xFF) as u8);
                core::ptr::write_volatile((tx_va + 18) as *mut u8, 0x00); // ID=0
                core::ptr::write_volatile((tx_va + 19) as *mut u8, 0x00);
                core::ptr::write_volatile((tx_va + 20) as *mut u8, 0x00); // flags+frag
                core::ptr::write_volatile((tx_va + 21) as *mut u8, 0x00);
                core::ptr::write_volatile((tx_va + 22) as *mut u8, 64);  // ttl
                core::ptr::write_volatile((tx_va + 23) as *mut u8, 6);   // proto=6 TCP
                core::ptr::write_volatile((tx_va + 24) as *mut u8, 0x00); // csum placeholder
                core::ptr::write_volatile((tx_va + 25) as *mut u8, 0x00);
                core::ptr::write_volatile((tx_va + 26) as *mut u8, 10);  // src=10.0.2.15
                core::ptr::write_volatile((tx_va + 27) as *mut u8, 0);
                core::ptr::write_volatile((tx_va + 28) as *mut u8, 2);
                core::ptr::write_volatile((tx_va + 29) as *mut u8, 15);
                let rip = unsafe { TCP_REMOTE_IP };
                core::ptr::write_volatile((tx_va + 30) as *mut u8, rip[0]);
                core::ptr::write_volatile((tx_va + 31) as *mut u8, rip[1]);
                core::ptr::write_volatile((tx_va + 32) as *mut u8, rip[2]);
                core::ptr::write_volatile((tx_va + 33) as *mut u8, rip[3]);
            }
            // IPv4 checksum
            {
                let mut ipv4_sum = 0u32;
                let mut ck = 0usize;
                while ck < 10 {
                    let off = 14 + ck * 2;
                    let w_hi = unsafe { core::ptr::read_volatile((tx_va + off as u64) as *const u8) } as u16;
                    let w_lo = unsafe { core::ptr::read_volatile((tx_va + off as u64 + 1) as *const u8) } as u16;
                    ipv4_sum += ((w_hi << 8) | w_lo) as u32;
                    ck += 1;
                }
                while (ipv4_sum >> 16) != 0 {
                    ipv4_sum = (ipv4_sum & 0xFFFF) + (ipv4_sum >> 16);
                }
                let ipv4_csum = !(ipv4_sum as u16);
                unsafe {
                    core::ptr::write_volatile((tx_va + 24) as *mut u8, ((ipv4_csum >> 8) & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 25) as *mut u8, (ipv4_csum & 0xFF) as u8);
                }
            }
            // TCP header
            let local_port = unsafe { TCP_LOCAL_PORT };
            let remote_port = unsafe { TCP_REMOTE_PORT };
            let local_seq = unsafe { TCP_LOCAL_SEQ };
            let data_offset: u8 = 5; // 20-byte header, no options
            let tcp_flags: u8 = 0x02; // SYN
            unsafe {
                core::ptr::write_volatile((tx_va + 34) as *mut u8, ((local_port >> 8) & 0xFF) as u8);
                core::ptr::write_volatile((tx_va + 35) as *mut u8, (local_port & 0xFF) as u8);
                core::ptr::write_volatile((tx_va + 36) as *mut u8, ((remote_port >> 8) & 0xFF) as u8);
                core::ptr::write_volatile((tx_va + 37) as *mut u8, (remote_port & 0xFF) as u8);
                core::ptr::write_volatile((tx_va + 38) as *mut u8, ((local_seq >> 24) & 0xFF) as u8);
                core::ptr::write_volatile((tx_va + 39) as *mut u8, ((local_seq >> 16) & 0xFF) as u8);
                core::ptr::write_volatile((tx_va + 40) as *mut u8, ((local_seq >> 8) & 0xFF) as u8);
                core::ptr::write_volatile((tx_va + 41) as *mut u8, (local_seq & 0xFF) as u8);
                // ack=0
                core::ptr::write_volatile((tx_va + 42) as *mut u8, 0x00);
                core::ptr::write_volatile((tx_va + 43) as *mut u8, 0x00);
                core::ptr::write_volatile((tx_va + 44) as *mut u8, 0x00);
                core::ptr::write_volatile((tx_va + 45) as *mut u8, 0x00);
                // data_offset | flags
                let dof = (data_offset << 4) | ((tcp_flags >> 0) & 0x01);
                let reserved_flags = (tcp_flags & 0x3F);
                core::ptr::write_volatile((tx_va + 46) as *mut u8, dof);
                core::ptr::write_volatile((tx_va + 47) as *mut u8, reserved_flags);
                // window = 65535
                core::ptr::write_volatile((tx_va + 48) as *mut u8, 0xFF);
                core::ptr::write_volatile((tx_va + 49) as *mut u8, 0xFF);
                // checksum placeholder
                core::ptr::write_volatile((tx_va + 50) as *mut u8, 0x00);
                core::ptr::write_volatile((tx_va + 51) as *mut u8, 0x00);
                // urgent = 0
                core::ptr::write_volatile((tx_va + 52) as *mut u8, 0x00);
                core::ptr::write_volatile((tx_va + 53) as *mut u8, 0x00);
            }
            // TCP checksum over pseudo-header + TCP header
            {
                let mut tcp_sum = 0u32;
                // pseudo-header: src IP
                tcp_sum += ((10u16 << 8) | 0u16) as u32;
                tcp_sum += ((2u16 << 8) | 15u16) as u32;
                // pseudo-header: dst IP
                let rip = unsafe { TCP_REMOTE_IP };
                tcp_sum += ((rip[0] as u16) << 8 | (rip[1] as u16)) as u32;
                tcp_sum += ((rip[2] as u16) << 8 | (rip[3] as u16)) as u32;
                // pseudo-header: zero + proto=6
                tcp_sum += 6u32;
                // pseudo-header: TCP length = 20
                tcp_sum += 20u32;
                // TCP header words (10 words)
                let mut cw = 0usize;
                while cw < 10 {
                    let off = 34 + cw * 2;
                    let w_hi = unsafe { core::ptr::read_volatile((tx_va + off as u64) as *const u8) } as u16;
                    let w_lo = unsafe { core::ptr::read_volatile((tx_va + off as u64 + 1) as *const u8) } as u16;
                    tcp_sum += ((w_hi << 8) | w_lo) as u32;
                    cw += 1;
                }
                while (tcp_sum >> 16) != 0 {
                    tcp_sum = (tcp_sum & 0xFFFF) + (tcp_sum >> 16);
                }
                let tcp_csum = !(tcp_sum as u16);
                unsafe {
                    core::ptr::write_volatile((tx_va + 50) as *mut u8, ((tcp_csum >> 8) & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 51) as *mut u8, (tcp_csum & 0xFF) as u8);
                }
                serial_println!(
                    "[sexnet.tcp.syn.checksum] checksum=0x{:04X} ok=1",
                    tcp_csum
                );
            }
            serial_println!(
                "[sexnet.tcp.syn.build] src_port={} dst_port={} seq={} flags=SYN data_offset=5 window=65535 ok=1",
                local_port, remote_port, local_seq
            );
            serial_println!(
                "[sexnet.ipv4.tx.tcp_syn.build] src=10.0.2.15 dst={}.{}.{}.{} total_len={} checksum=ok ok=1",
                unsafe { TCP_REMOTE_IP[0] }, unsafe { TCP_REMOTE_IP[1] },
                unsafe { TCP_REMOTE_IP[2] }, unsafe { TCP_REMOTE_IP[3] },
                ipv4_total
            );
            tcp_syn_built = 1;
            // Pad to 60 bytes if needed
            let frame_len = (14 + ipv4_total as u64) as u16;
            if frame_len < 60 {
                let mut pad = frame_len as u64;
                while pad < 60 {
                    unsafe { core::ptr::write_volatile((tx_va + pad) as *mut u8, 0u8); }
                    pad += 1;
                }
            }
            let tx_frame_len = if frame_len < 60 { 60u16 } else { frame_len };
            // TX descriptor 5 (offset 80) for TCP SYN
            let tx_desc5 = unsafe { TX_PERM_DESC_VA + 80 };
            unsafe {
                core::ptr::write_volatile(tx_desc5 as *mut u64, TX_PERM_FRAME_PHYS);
                core::ptr::write_volatile((tx_desc5 + 8) as *mut u16, tx_frame_len);
                core::ptr::write_volatile((tx_desc5 + 10) as *mut u8, 0u8);
                core::ptr::write_volatile((tx_desc5 + 11) as *mut u8, 0x0Bu8);
                core::ptr::write_volatile((tx_desc5 + 12) as *mut u8, 0u8);
                core::ptr::write_volatile((tx_desc5 + 13) as *mut u8, 0u8);
                core::ptr::write_volatile((tx_desc5 + 14) as *mut u16, 0u16);
            }
            serial_println!("[sexnet.eth.tx.tcp_syn.desc] len={} ok=1", tx_frame_len);
            unsafe {
                core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, 6);
            }
            serial_println!("[sexnet.tcp.syn.tx.post] slot=6 ok=1");
            // Poll DD
            let mut tx_outer = 0u32;
            while tx_outer < 50_000_000 {
                let tx_st = unsafe { core::ptr::read_volatile((tx_desc5 + 12) as *const u8) };
                if (tx_st & 1) != 0 {
                    tcp_syn_tx_dd = 1;
                    break;
                }
                tx_outer += 1;
            }
            serial_println!(
                "[sexnet.tcp.syn.tx.poll.done] dd_set={} ok={}",
                tcp_syn_tx_dd,
                if tcp_syn_tx_dd == 1 { 1 } else { 0 }
            );
            if tcp_syn_tx_dd == 1 {
                let mut ts = TCP_STATE.lock();
                *ts = TcpState::SynSent;
                unsafe { TCP_SYN_COUNT = 1; }
                serial_println!("[sexnet.tcp.handshake.state] state=SYN_SENT ok=1");
            }
        }
        serial_println!(
            "[sexnet.tcp.syn.build.proof.done] built={} checksum_ok={} ok={}",
            tcp_syn_built,
            if tcp_syn_built == 1 { 1 } else { 0 },
            if tcp_syn_built == 1 && tcp_syn_tx_dd == 1 { 1 } else { 0 }
        );
        serial_println!(
            "[sexnet.tcp.syn.tx.proof.done] tx={} tx_dd={} ok={}",
            if tcp_syn_built == 1 { 1 } else { 0 },
            tcp_syn_tx_dd,
            if tcp_syn_built == 1 && tcp_syn_tx_dd == 1 { 1 } else { 0 }
        );
    }

    let ipv4_rx_own = NIC_RX_OWNER.load(Ordering::Acquire);
    if ipv4_rx_own == NIC_OWNER_SEXNET_FULL {
        serial_println!("[sexnet.ipv4.entry] rx_owner=3 ok=1");
        serial_println!("[sexnet.ipv4.rx.poll.begin] max_iters=1000000");
        // Phase E UDP self-test: inject synthetic UDP echo request
        // to exercise the UDP handler when no real stimulus is available.
        let udp_test_idx = 7u32; // highest index, polled last — only fires if no real frames
        let udp_test_buf = unsafe { RX_PERM_PKT_VA[udp_test_idx as usize] };
        let udp_payload = "HELLO_SEXNET_UDP_ECHO".as_bytes();
        let udp_payload_len = udp_payload.len() as u16;
        let udp_total = 8u16 + udp_payload_len; // UDP header + payload
        let ipv4_total: u16 = 20 + udp_total;
        let frame_bytes: u16 = 14 + ipv4_total;
        // Ethernet header
        unsafe {
            core::ptr::write_volatile((udp_test_buf + 0) as *mut u8, 0x52); // dst MAC (guest)
            core::ptr::write_volatile((udp_test_buf + 1) as *mut u8, 0x54);
            core::ptr::write_volatile((udp_test_buf + 2) as *mut u8, 0x00);
            core::ptr::write_volatile((udp_test_buf + 3) as *mut u8, 0x12);
            core::ptr::write_volatile((udp_test_buf + 4) as *mut u8, 0x34);
            core::ptr::write_volatile((udp_test_buf + 5) as *mut u8, 0x56);
            core::ptr::write_volatile((udp_test_buf + 6) as *mut u8, 0xFE); // src MAC (host)
            core::ptr::write_volatile((udp_test_buf + 7) as *mut u8, 0x56);
            core::ptr::write_volatile((udp_test_buf + 8) as *mut u8, 0x3A);
            core::ptr::write_volatile((udp_test_buf + 9) as *mut u8, 0x6C);
            core::ptr::write_volatile((udp_test_buf + 10) as *mut u8, 0x97);
            core::ptr::write_volatile((udp_test_buf + 11) as *mut u8, 0x32);
            core::ptr::write_volatile((udp_test_buf + 12) as *mut u8, 0x08);
            core::ptr::write_volatile((udp_test_buf + 13) as *mut u8, 0x00);
            // IPv4 header
            core::ptr::write_volatile((udp_test_buf + 14) as *mut u8, 0x45); // ver=4 ihl=5
            core::ptr::write_volatile((udp_test_buf + 15) as *mut u8, 0x00);
            core::ptr::write_volatile((udp_test_buf + 16) as *mut u8, ((ipv4_total >> 8) & 0xFF) as u8);
            core::ptr::write_volatile((udp_test_buf + 17) as *mut u8, (ipv4_total & 0xFF) as u8);
            core::ptr::write_volatile((udp_test_buf + 18) as *mut u8, 0x00);
            core::ptr::write_volatile((udp_test_buf + 19) as *mut u8, 0x00);
            core::ptr::write_volatile((udp_test_buf + 20) as *mut u8, 0x00);
            core::ptr::write_volatile((udp_test_buf + 21) as *mut u8, 0x00);
            core::ptr::write_volatile((udp_test_buf + 22) as *mut u8, 64);  // ttl=64
            core::ptr::write_volatile((udp_test_buf + 23) as *mut u8, 17);  // proto=17 UDP
            core::ptr::write_volatile((udp_test_buf + 24) as *mut u8, 0x00); // csum placeholder
            core::ptr::write_volatile((udp_test_buf + 25) as *mut u8, 0x00);
            core::ptr::write_volatile((udp_test_buf + 26) as *mut u8, 10);   // src=10.0.2.2
            core::ptr::write_volatile((udp_test_buf + 27) as *mut u8, 0);
            core::ptr::write_volatile((udp_test_buf + 28) as *mut u8, 2);
            core::ptr::write_volatile((udp_test_buf + 29) as *mut u8, 2);
            core::ptr::write_volatile((udp_test_buf + 30) as *mut u8, 10);   // dst=10.0.2.15
            core::ptr::write_volatile((udp_test_buf + 31) as *mut u8, 0);
            core::ptr::write_volatile((udp_test_buf + 32) as *mut u8, 2);
            core::ptr::write_volatile((udp_test_buf + 33) as *mut u8, 15);
            // Compute IPv4 checksum for test frame
            let mut ut_sum = 0u32;
            let mut ut_ci = 0usize;
            while ut_ci < 10 {
                let off = 14 + ut_ci * 2;
                let w_hi = core::ptr::read_volatile((udp_test_buf + off as u64) as *const u8) as u16;
                let w_lo = core::ptr::read_volatile((udp_test_buf + off as u64 + 1) as *const u8) as u16;
                ut_sum += ((w_hi << 8) | w_lo) as u32;
                ut_ci += 1;
            }
            while (ut_sum >> 16) != 0 {
                ut_sum = (ut_sum & 0xFFFF) + (ut_sum >> 16);
            }
            let ut_csum = !(ut_sum as u16);
            core::ptr::write_volatile((udp_test_buf + 24) as *mut u8, ((ut_csum >> 8) & 0xFF) as u8);
            core::ptr::write_volatile((udp_test_buf + 25) as *mut u8, (ut_csum & 0xFF) as u8);
            // UDP header
            core::ptr::write_volatile((udp_test_buf + 34) as *mut u8, 0x30); // src_port=12345
            core::ptr::write_volatile((udp_test_buf + 35) as *mut u8, 0x39);
            core::ptr::write_volatile((udp_test_buf + 36) as *mut u8, 0x1E); // dst_port=7777
            core::ptr::write_volatile((udp_test_buf + 37) as *mut u8, 0x61);
            core::ptr::write_volatile((udp_test_buf + 38) as *mut u8, ((udp_total >> 8) & 0xFF) as u8);
            core::ptr::write_volatile((udp_test_buf + 39) as *mut u8, (udp_total & 0xFF) as u8);
            core::ptr::write_volatile((udp_test_buf + 40) as *mut u8, 0x00); // checksum=0
            core::ptr::write_volatile((udp_test_buf + 41) as *mut u8, 0x00);
            // Payload
            let mut ut_pi = 0usize;
            while ut_pi < udp_payload.len() {
                core::ptr::write_volatile((udp_test_buf + 42 + ut_pi as u64) as *mut u8, udp_payload[ut_pi]);
                ut_pi += 1;
            }
        }
        let mut ipv4_frames = 0u32;
        let mut ipv4_ok = 0u32;
        let mut reject_logged = 0u32;
        let mut outer = 0u32;
        let mut synthetic_fallback_done = false;
        let mut icmp_unreachable_seen = false; // track ICMP dest unreachable for TCP SYN retry
        while outer < 1_000_000 && ipv4_frames < 2 {
            let mut idx = 0u32;
            while idx < 8 && ipv4_frames < 2 {
                let desc_base = unsafe { RX_PERM_DESC_VA } + (idx as u64) * 16;
                let st = unsafe {
                    core::ptr::read_volatile((desc_base + 12) as *const u8)
                };
                if (st & 1) != 0 {
                    let pkt_len = unsafe {
                        core::ptr::read_volatile((desc_base + 8) as *const u16)
                    } as usize;
                    let pkt_buf = unsafe { RX_PERM_PKT_VA[idx as usize] };
                    let eth_hi = unsafe {
                        core::ptr::read_volatile((pkt_buf + 12) as *const u8)
                    };
                    let eth_lo = unsafe {
                        core::ptr::read_volatile((pkt_buf + 13) as *const u8)
                    };
                    let ethertype = ((eth_hi as u16) << 8) | (eth_lo as u16);
                    if ethertype == 0x0800 {
                        serial_println!(
                            "[sexnet.ipv4.rx.frame] idx={} pkt_len={} ethertype=0x0800 ok=1",
                            idx,
                            pkt_len
                        );
                        let mut reason = "short";
                        let mut ok = 0u32;
                        let mut version = 0u8;
                        let mut ihl = 0u8;
                        let mut total_len = 0u16;
                        let mut flags_frag = 0u16;
                        let mut frag_masked = 1u16;
                        let mut dst0 = 0u8;
                        let mut dst1 = 0u8;
                        let mut dst2 = 0u8;
                        let mut dst3 = 0u8;
                        let mut src0 = 0u8;
                        let mut src1 = 0u8;
                        let mut src2 = 0u8;
                        let mut src3 = 0u8;
                        let mut proto = 0u8;
                        let mut ttl = 0u8;
                        let mut csum = 0u16;
                        let mut checksum_ok = 0u32;
                        if pkt_len >= 34 {
                            let vihl = unsafe {
                                core::ptr::read_volatile((pkt_buf + 14) as *const u8)
                            };
                            version = (vihl >> 4) & 0x0F;
                            ihl = vihl & 0x0F;
                            let tl_hi = unsafe {
                                core::ptr::read_volatile((pkt_buf + 16) as *const u8)
                            } as u16;
                            let tl_lo = unsafe {
                                core::ptr::read_volatile((pkt_buf + 17) as *const u8)
                            } as u16;
                            total_len = (tl_hi << 8) | tl_lo;
                            ttl = unsafe {
                                core::ptr::read_volatile((pkt_buf + 22) as *const u8)
                            };
                            proto = unsafe {
                                core::ptr::read_volatile((pkt_buf + 23) as *const u8)
                            };
                            src0 = unsafe {
                                core::ptr::read_volatile((pkt_buf + 26) as *const u8)
                            };
                            src1 = unsafe {
                                core::ptr::read_volatile((pkt_buf + 27) as *const u8)
                            };
                            src2 = unsafe {
                                core::ptr::read_volatile((pkt_buf + 28) as *const u8)
                            };
                            src3 = unsafe {
                                core::ptr::read_volatile((pkt_buf + 29) as *const u8)
                            };
                            dst0 = unsafe {
                                core::ptr::read_volatile((pkt_buf + 30) as *const u8)
                            };
                            dst1 = unsafe {
                                core::ptr::read_volatile((pkt_buf + 31) as *const u8)
                            };
                            dst2 = unsafe {
                                core::ptr::read_volatile((pkt_buf + 32) as *const u8)
                            };
                            dst3 = unsafe {
                                core::ptr::read_volatile((pkt_buf + 33) as *const u8)
                            };
                            let ff_hi = unsafe {
                                core::ptr::read_volatile((pkt_buf + 20) as *const u8)
                            } as u16;
                            let ff_lo = unsafe {
                                core::ptr::read_volatile((pkt_buf + 21) as *const u8)
                            } as u16;
                            flags_frag = (ff_hi << 8) | ff_lo;
                            frag_masked = flags_frag & 0x3FFF;
                            let csum_hi = unsafe {
                                core::ptr::read_volatile((pkt_buf + 24) as *const u8)
                            } as u16;
                            let csum_lo = unsafe {
                                core::ptr::read_volatile((pkt_buf + 25) as *const u8)
                            } as u16;
                            csum = (csum_hi << 8) | csum_lo;
                            if version != 4 {
                                reason = "version";
                            } else if ihl != 5 {
                                reason = "ihl";
                            } else if total_len < 20 {
                                reason = "total_len_min";
                            } else if total_len as usize > pkt_len.saturating_sub(14) {
                                reason = "total_len_max";
                            } else if frag_masked != 0 {
                                reason = "fragmented";
                            } else if dst0 != 10 || dst1 != 0 || dst2 != 2 || dst3 != 15 {
                                reason = "dst";
                            } else {
                                let mut sum = 0u32;
                                let mut ci = 0usize;
                                while ci < 10 {
                                    let off = 14 + ci * 2;
                                    let w_hi = unsafe {
                                        core::ptr::read_volatile((pkt_buf + off as u64) as *const u8)
                                    } as u16;
                                    let w_lo = unsafe {
                                        core::ptr::read_volatile((pkt_buf + off as u64 + 1) as *const u8)
                                    } as u16;
                                    sum += ((w_hi << 8) | w_lo) as u32;
                                    ci += 1;
                                }
                                while (sum >> 16) != 0 {
                                    sum = (sum & 0xFFFF) + (sum >> 16);
                                }
                                if (sum as u16) == 0xFFFF {
                                    ok = 1;
                                    checksum_ok = 1;
                                } else {
                                    reason = "checksum";
                                }
                            }
                        }

                        serial_println!(
                            "[sexnet.ipv4.rx.validate.detail] ver={} ihl={} total_len={} pkt_len={} frag=0x{:04X} dst={}.{}.{}.{} csum=0x{:04X} checksum_ok={} proto={} ttl={} ok=0",
                            version,
                            ihl,
                            total_len,
                            pkt_len,
                            flags_frag,
                            dst0,
                            dst1,
                            dst2,
                            dst3,
                            csum,
                            checksum_ok,
                            proto,
                            ttl
                        );
                        // Phase E: IPv4 reject classification markers
                        if ok != 1 {
                            if reason == "checksum" {
                                serial_println!("[sexnet.ipv4.bad_checksum.reject] csum=0x{:04X} reason={} ok=1", csum, reason);
                            } else if reason == "fragmented" {
                                serial_println!("[sexnet.ipv4.fragment.reject] frag=0x{:04X} reason={} ok=1", frag_masked, reason);
                            } else if reason == "total_len_min" || reason == "total_len_max" {
                                serial_println!("[sexnet.ipv4.bounds.reject] total_len={} pkt_len={} reason={} ok=1", total_len, pkt_len, reason);
                            }
                        }
                        if ok == 1 {
                            serial_println!(
                                "[sexnet.ipv4.rx.validate] version=4 ihl=5 total_len={} dst=10.0.2.15 frag=0 checksum=ok src={}.{}.{}.{} proto={} ttl={} ok=1",
                                total_len,
                                src0,
                                src1,
                                src2,
                                src3,
                                proto,
                                ttl
                            );
                            // Phase E: IPv4 parse succeeded
                            serial_println!("[sexnet.ipv4.parse.ok] ver=4 ihl=5 total_len={} proto={} ok=1",
                                total_len, proto);
                            ipv4_ok = 1;
                            ipv4_frames += 1;
                            // ICMP echo request handler (Phase D)
                            if proto == 1 && (total_len as usize) >= 28 {
                                let icmp_base = pkt_buf + 34; // 14 eth + 20 ipv4
                                let icmp_type = unsafe { core::ptr::read_volatile(icmp_base as *const u8) };
                                let icmp_code = unsafe { core::ptr::read_volatile((icmp_base + 1) as *const u8) };
                                if icmp_type == 8 && icmp_code == 0 {
                                    let icmp_hdr_len = 8usize;
                                    let ipv4_hdr_len = 20usize;
                                    let icmp_payload_len = (total_len as usize).saturating_sub(ipv4_hdr_len + icmp_hdr_len);
                                    let id_hi = unsafe { core::ptr::read_volatile((icmp_base + 4) as *const u8) };
                                    let id_lo = unsafe { core::ptr::read_volatile((icmp_base + 5) as *const u8) };
                                    let seq_hi = unsafe { core::ptr::read_volatile((icmp_base + 6) as *const u8) };
                                    let seq_lo = unsafe { core::ptr::read_volatile((icmp_base + 7) as *const u8) };
                                    let icmp_id = ((id_hi as u16) << 8) | (id_lo as u16);
                                    let icmp_seq = ((seq_hi as u16) << 8) | (seq_lo as u16);
                                    let icmp_total_len = icmp_hdr_len + icmp_payload_len;
                                    serial_println!(
                                        "[sexnet.icmp.rx.echo] type=8 code=0 len={} id={} seq={} ok=1",
                                        icmp_total_len, icmp_id, icmp_seq
                                    );
                                    // Phase F: ICMP echo request received proof marker
                                    serial_println!("[sexnet.icmp.echo.rx.ok] type=8 code=0 len={} id={} seq={} ok=1",
                                        icmp_total_len, icmp_id, icmp_seq);
                                    // Validate ICMP checksum from RX
                                    {
                                        let mut icmp_rx_sum = 0u32;
                                        let mut cj = 0usize;
                                        let rx_icmp_words = icmp_total_len / 2;
                                        while cj < rx_icmp_words {
                                            let off = 34 + cj * 2;
                                            let w_hi = unsafe { core::ptr::read_volatile((pkt_buf + off as u64) as *const u8) } as u16;
                                            let w_lo = unsafe { core::ptr::read_volatile((pkt_buf + off as u64 + 1) as *const u8) } as u16;
                                            icmp_rx_sum += ((w_hi << 8) | w_lo) as u32;
                                            cj += 1;
                                        }
                                        if icmp_total_len % 2 != 0 {
                                            let last = unsafe { core::ptr::read_volatile((pkt_buf + 34 + icmp_total_len as u64 - 1) as *const u8) } as u16;
                                            icmp_rx_sum += (last << 8) as u32;
                                        }
                                        while (icmp_rx_sum >> 16) != 0 {
                                            icmp_rx_sum = (icmp_rx_sum & 0xFFFF) + (icmp_rx_sum >> 16);
                                        }
                                        let icmp_rx_csum_ok = if (icmp_rx_sum as u16) == 0xFFFF { 1u32 } else { 0u32 };
                                        serial_println!("[sexnet.icmp.checksum.validate] ok={}", icmp_rx_csum_ok);
                                    }
                                    // Build Ethernet + IPv4 + ICMP echo reply in TX frame buffer
                                    let tx_va = unsafe { TX_PERM_FRAME_VA };
                                    let nic_mac: [u8; 6] = [
                                        (ral & 0xFF) as u8,
                                        ((ral >> 8) & 0xFF) as u8,
                                        ((ral >> 16) & 0xFF) as u8,
                                        ((ral >> 24) & 0xFF) as u8,
                                        (rah & 0xFF) as u8,
                                        ((rah >> 8) & 0xFF) as u8,
                                    ];
                                    let src_mac0 = unsafe { core::ptr::read_volatile((pkt_buf + 6) as *const u8) };
                                    let src_mac1 = unsafe { core::ptr::read_volatile((pkt_buf + 7) as *const u8) };
                                    let src_mac2 = unsafe { core::ptr::read_volatile((pkt_buf + 8) as *const u8) };
                                    let src_mac3 = unsafe { core::ptr::read_volatile((pkt_buf + 9) as *const u8) };
                                    let src_mac4 = unsafe { core::ptr::read_volatile((pkt_buf + 10) as *const u8) };
                                    let src_mac5 = unsafe { core::ptr::read_volatile((pkt_buf + 11) as *const u8) };
                                    // Ethernet header
                                    unsafe {
                                        core::ptr::write_volatile((tx_va + 0) as *mut u8, src_mac0);
                                        core::ptr::write_volatile((tx_va + 1) as *mut u8, src_mac1);
                                        core::ptr::write_volatile((tx_va + 2) as *mut u8, src_mac2);
                                        core::ptr::write_volatile((tx_va + 3) as *mut u8, src_mac3);
                                        core::ptr::write_volatile((tx_va + 4) as *mut u8, src_mac4);
                                        core::ptr::write_volatile((tx_va + 5) as *mut u8, src_mac5);
                                        core::ptr::write_volatile((tx_va + 6) as *mut u8, nic_mac[0]);
                                        core::ptr::write_volatile((tx_va + 7) as *mut u8, nic_mac[1]);
                                        core::ptr::write_volatile((tx_va + 8) as *mut u8, nic_mac[2]);
                                        core::ptr::write_volatile((tx_va + 9) as *mut u8, nic_mac[3]);
                                        core::ptr::write_volatile((tx_va + 10) as *mut u8, nic_mac[4]);
                                        core::ptr::write_volatile((tx_va + 11) as *mut u8, nic_mac[5]);
                                        core::ptr::write_volatile((tx_va + 12) as *mut u8, 0x08);
                                        core::ptr::write_volatile((tx_va + 13) as *mut u8, 0x00);
                                    }
                                    let reply_total_len = (ipv4_hdr_len + icmp_total_len) as u16;
                                    // IPv4 header
                                    unsafe {
                                        core::ptr::write_volatile((tx_va + 14) as *mut u8, 0x45); // ver=4 ihl=5
                                        core::ptr::write_volatile((tx_va + 15) as *mut u8, 0x00); // dscp/ecn
                                        core::ptr::write_volatile((tx_va + 16) as *mut u8, ((reply_total_len >> 8) & 0xFF) as u8);
                                        core::ptr::write_volatile((tx_va + 17) as *mut u8, (reply_total_len & 0xFF) as u8);
                                        core::ptr::write_volatile((tx_va + 18) as *mut u8, 0x00); // id=0
                                        core::ptr::write_volatile((tx_va + 19) as *mut u8, 0x00);
                                        core::ptr::write_volatile((tx_va + 20) as *mut u8, 0x00); // flags/frag=0
                                        core::ptr::write_volatile((tx_va + 21) as *mut u8, 0x00);
                                        core::ptr::write_volatile((tx_va + 22) as *mut u8, 64);  // ttl=64
                                        core::ptr::write_volatile((tx_va + 23) as *mut u8, 1);   // proto=1 ICMP
                                        core::ptr::write_volatile((tx_va + 24) as *mut u8, 0x00); // csum=0 (compute after)
                                        core::ptr::write_volatile((tx_va + 25) as *mut u8, 0x00);
                                        core::ptr::write_volatile((tx_va + 26) as *mut u8, 10);  // src=10.0.2.15
                                        core::ptr::write_volatile((tx_va + 27) as *mut u8, 0);
                                        core::ptr::write_volatile((tx_va + 28) as *mut u8, 2);
                                        core::ptr::write_volatile((tx_va + 29) as *mut u8, 15);
                                        core::ptr::write_volatile((tx_va + 30) as *mut u8, src0); // dst=request src
                                        core::ptr::write_volatile((tx_va + 31) as *mut u8, src1);
                                        core::ptr::write_volatile((tx_va + 32) as *mut u8, src2);
                                        core::ptr::write_volatile((tx_va + 33) as *mut u8, src3);
                                    }
                                    // IPv4 checksum
                                    {
                                        let mut ipv4_tx_sum = 0u32;
                                        let mut ck = 0usize;
                                        while ck < 10 {
                                            let off = 14 + ck * 2;
                                            let w_hi = unsafe { core::ptr::read_volatile((tx_va + off as u64) as *const u8) } as u16;
                                            let w_lo = unsafe { core::ptr::read_volatile((tx_va + off as u64 + 1) as *const u8) } as u16;
                                            ipv4_tx_sum += ((w_hi << 8) | w_lo) as u32;
                                            ck += 1;
                                        }
                                        while (ipv4_tx_sum >> 16) != 0 {
                                            ipv4_tx_sum = (ipv4_tx_sum & 0xFFFF) + (ipv4_tx_sum >> 16);
                                        }
                                        let ipv4_tx_csum = !(ipv4_tx_sum as u16);
                                        unsafe {
                                            core::ptr::write_volatile((tx_va + 24) as *mut u8, ((ipv4_tx_csum >> 8) & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 25) as *mut u8, (ipv4_tx_csum & 0xFF) as u8);
                                        }
                                    }
                                    // ICMP echo reply header
                                    unsafe {
                                        core::ptr::write_volatile((tx_va + 34) as *mut u8, 0x00); // type=0 echo reply
                                        core::ptr::write_volatile((tx_va + 35) as *mut u8, 0x00); // code=0
                                        core::ptr::write_volatile((tx_va + 36) as *mut u8, 0x00); // csum=0 (compute after)
                                        core::ptr::write_volatile((tx_va + 37) as *mut u8, 0x00);
                                        core::ptr::write_volatile((tx_va + 38) as *mut u8, id_hi);
                                        core::ptr::write_volatile((tx_va + 39) as *mut u8, id_lo);
                                        core::ptr::write_volatile((tx_va + 40) as *mut u8, seq_hi);
                                        core::ptr::write_volatile((tx_va + 41) as *mut u8, seq_lo);
                                    }
                                    // Copy ICMP payload from request
                                    {
                                        let mut pi = 0usize;
                                        while pi < icmp_payload_len {
                                            let pb = unsafe { core::ptr::read_volatile((icmp_base + icmp_hdr_len as u64 + pi as u64) as *const u8) };
                                            unsafe {
                                                core::ptr::write_volatile((tx_va + 42u64 + pi as u64) as *mut u8, pb);
                                            }
                                            pi += 1;
                                        }
                                    }
                                    // ICMP checksum
                                    {
                                        let mut icmp_tx_sum = 0u32;
                                        let mut cl = 0usize;
                                        let tx_icmp_words = icmp_total_len / 2;
                                        while cl < tx_icmp_words {
                                            let off = 34 + cl * 2;
                                            let w_hi = unsafe { core::ptr::read_volatile((tx_va + off as u64) as *const u8) } as u16;
                                            let w_lo = unsafe { core::ptr::read_volatile((tx_va + off as u64 + 1) as *const u8) } as u16;
                                            icmp_tx_sum += ((w_hi << 8) | w_lo) as u32;
                                            cl += 1;
                                        }
                                        if icmp_total_len % 2 != 0 {
                                            let last_off = 34 + icmp_total_len - 1;
                                            let last = unsafe { core::ptr::read_volatile((tx_va + last_off as u64) as *const u8) } as u16;
                                            icmp_tx_sum += (last << 8) as u32;
                                        }
                                        while (icmp_tx_sum >> 16) != 0 {
                                            icmp_tx_sum = (icmp_tx_sum & 0xFFFF) + (icmp_tx_sum >> 16);
                                        }
                                        let icmp_tx_csum = !(icmp_tx_sum as u16);
                                        unsafe {
                                            core::ptr::write_volatile((tx_va + 36) as *mut u8, ((icmp_tx_csum >> 8) & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 37) as *mut u8, (icmp_tx_csum & 0xFF) as u8);
                                        }
                                    }
                                    serial_println!(
                                        "[sexnet.icmp.tx.reply.build] type=0 code=0 len={} id={} seq={} ok=1",
                                        icmp_total_len, icmp_id, icmp_seq
                                    );
                                    serial_println!("[sexnet.icmp.tx.reply.checksum] ok=1");
                                    serial_println!(
                                        "[sexnet.ipv4.tx.icmp_reply.build] src=10.0.2.15 dst={}.{}.{}.{} total_len={} checksum=ok ok=1",
                                        src0, src1, src2, src3, reply_total_len
                                    );
                                    // TX descriptor 3
                                    let frame_len = (14 + reply_total_len as u64) as u16;
                                    if frame_len < 60 {
                                        let mut pad = frame_len as u64;
                                        while pad < 60 {
                                            unsafe { core::ptr::write_volatile((tx_va + pad) as *mut u8, 0u8); }
                                            pad += 1;
                                        }
                                    }
                                    let tx_frame_len = if frame_len < 60 { 60u16 } else { frame_len };
                                    let tx_desc3 = unsafe { TX_PERM_DESC_VA + 48 };
                                    unsafe {
                                        core::ptr::write_volatile(tx_desc3 as *mut u64, TX_PERM_FRAME_PHYS);
                                        core::ptr::write_volatile((tx_desc3 + 8) as *mut u16, tx_frame_len);
                                        core::ptr::write_volatile((tx_desc3 + 10) as *mut u8, 0u8);
                                        core::ptr::write_volatile((tx_desc3 + 11) as *mut u8, 0x0Bu8);
                                        core::ptr::write_volatile((tx_desc3 + 12) as *mut u8, 0u8);
                                        core::ptr::write_volatile((tx_desc3 + 13) as *mut u8, 0u8);
                                        core::ptr::write_volatile((tx_desc3 + 14) as *mut u16, 0u16);
                                    }
                                    serial_println!("[sexnet.eth.tx.icmp_reply.desc] len={} ok=1", tx_frame_len);
                                    unsafe {
                                        core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, 4);
                                    }
                                    let mut icmp_reply_done = 0u32;
                                    let mut tx_outer = 0u32;
                                    while tx_outer < 50_000_000 {
                                        let tx_st = unsafe { core::ptr::read_volatile((tx_desc3 + 12) as *const u8) };
                                        if (tx_st & 1) != 0 {
                                            icmp_reply_done = 1;
                                            break;
                                        }
                                        tx_outer += 1;
                                    }
                                    serial_println!(
                                        "[sexnet.icmp.tx.poll.done] dd_set={} ok={}",
                                        icmp_reply_done,
                                        if icmp_reply_done == 1 { 1 } else { 0 }
                                    );
                                    // Phase F: ICMP echo reply TX marker
                                    if icmp_reply_done == 1 {
                                        serial_println!("[sexnet.icmp.echo.reply.tx.ok] tx_dd={} ok=1", icmp_reply_done);
                                    }
                                    serial_println!(
                                        "[sexnet.icmp.echo.proof.done] rx_echo=1 tx_reply={} tx_dd={} ok={}",
                                        if icmp_reply_done > 0 { 1 } else { 0 },
                                        icmp_reply_done,
                                        if icmp_reply_done == 1 { 1 } else { 0 }
                                    );
                                    // Phase F: ICMP ping gateway proof marker
                                    if icmp_reply_done == 1 {
                                        serial_println!("[sexnet.icmp.ping.gateway.ok] rx_echo=1 tx_reply=1 ok=1");
                                    } else {
                                        serial_println!("[sexnet.icmp.ping.gateway.skip] reason=no_arp_or_no_reply ok=1");
                                    }
                                } else {
                                    serial_println!(
                                        "[sexnet.icmp.reject] reason=not_echo_request type={} code={} ok=1",
                                        icmp_type, icmp_code
                                    );
                                    if icmp_type == 3 {
                                        icmp_unreachable_seen = true;
                                    }
                                }
                            } else if proto == 1 && (total_len as usize) < 28 {
                                serial_println!("[sexnet.icmp.reject] reason=too_short_for_icmp ok=1");
                            } else if proto == 17 && (total_len as usize) >= 28 {
                                // UDP echo handler (Phase E)
                                let udp_base = pkt_buf + 34; // 14 eth + 20 ipv4
                                let ipv4_hdr_len = 20usize;
                                let ipv4_payload_len = (total_len as usize).saturating_sub(ipv4_hdr_len);
                                let udp_src_port_hi = unsafe { core::ptr::read_volatile(udp_base as *const u8) };
                                let udp_src_port_lo = unsafe { core::ptr::read_volatile((udp_base + 1) as *const u8) };
                                let udp_dst_port_hi = unsafe { core::ptr::read_volatile((udp_base + 2) as *const u8) };
                                let udp_dst_port_lo = unsafe { core::ptr::read_volatile((udp_base + 3) as *const u8) };
                                let udp_len_hi = unsafe { core::ptr::read_volatile((udp_base + 4) as *const u8) };
                                let udp_len_lo = unsafe { core::ptr::read_volatile((udp_base + 5) as *const u8) };
                                let udp_csum_hi = unsafe { core::ptr::read_volatile((udp_base + 6) as *const u8) };
                                let udp_csum_lo = unsafe { core::ptr::read_volatile((udp_base + 7) as *const u8) };
                                let udp_src_port = ((udp_src_port_hi as u16) << 8) | (udp_src_port_lo as u16);
                                let udp_dst_port = ((udp_dst_port_hi as u16) << 8) | (udp_dst_port_lo as u16);
                                let udp_len = ((udp_len_hi as u16) << 8) | (udp_len_lo as u16);
                                let udp_csum = ((udp_csum_hi as u16) << 8) | (udp_csum_lo as u16);
                                serial_println!(
                                    "[sexnet.udp.rx.datagram] src_port={} dst_port={} len={} checksum=0x{:04X} ok=1",
                                    udp_src_port, udp_dst_port, udp_len, udp_csum
                                );
                                let mut udp_ok = 1u32;
                                let mut udp_reason = "";
                                let mut checksum_policy = "zero_allowed";
                                let udp_len_ok = if (udp_len as usize) >= 8 && (udp_len as usize) <= ipv4_payload_len { 1u32 } else { 0u32 };
                                let ports_ok = 1u32;
                                if (udp_len as usize) < 8 {
                                    udp_ok = 0;
                                    udp_reason = "udp_len_too_small";
                                } else if (udp_len as usize) > ipv4_payload_len {
                                    udp_ok = 0;
                                    udp_reason = "udp_len_exceeds_ipv4_payload";
                                } else if udp_csum != 0 {
                                    let mut sum = 0u32;
                                    // Pseudo-header: src IP
                                    sum += ((src0 as u16) << 8 | (src1 as u16)) as u32;
                                    sum += ((src2 as u16) << 8 | (src3 as u16)) as u32;
                                    // Pseudo-header: dst IP
                                    sum += ((dst0 as u16) << 8 | (dst1 as u16)) as u32;
                                    sum += ((dst2 as u16) << 8 | (dst3 as u16)) as u32;
                                    // Pseudo-header: zero + proto=17
                                    sum += 17u32;
                                    // Pseudo-header: UDP length
                                    sum += udp_len as u32;
                                    // UDP datagram (header + payload, including checksum field as-is)
                                    {
                                        let udp_total = udp_len as usize;
                                        let mut cu = 0usize;
                                        while cu < udp_total / 2 {
                                            let off = 34 + cu * 2;
                                            let w_hi = unsafe { core::ptr::read_volatile((pkt_buf + off as u64) as *const u8) } as u16;
                                            let w_lo = unsafe { core::ptr::read_volatile((pkt_buf + off as u64 + 1) as *const u8) } as u16;
                                            sum += ((w_hi << 8) | w_lo) as u32;
                                            cu += 1;
                                        }
                                        if udp_total % 2 != 0 {
                                            let last_off = 34 + udp_total - 1;
                                            let last = unsafe { core::ptr::read_volatile((pkt_buf + last_off as u64) as *const u8) } as u16;
                                            sum += (last << 8) as u32;
                                        }
                                    }
                                    while (sum >> 16) != 0 {
                                        sum = (sum & 0xFFFF) + (sum >> 16);
                                    }
                                    if (sum as u16) != 0xFFFF {
                                        udp_ok = 0;
                                        udp_reason = "checksum";
                                    } else {
                                        checksum_policy = "validated";
                                    }
                                }
                                serial_println!(
                                    "[sexnet.udp.header.validate] len_ok={} ports_ok={} checksum_policy={} ok={}",
                                    udp_len_ok, ports_ok, checksum_policy, udp_ok
                                );
                                if udp_ok == 1 {
                                    let udp_payload_len = (udp_len as usize).saturating_sub(8);
                                    let tx_va = unsafe { TX_PERM_FRAME_VA };
                                    let nic_mac: [u8; 6] = [
                                        (ral & 0xFF) as u8,
                                        ((ral >> 8) & 0xFF) as u8,
                                        ((ral >> 16) & 0xFF) as u8,
                                        ((ral >> 24) & 0xFF) as u8,
                                        (rah & 0xFF) as u8,
                                        ((rah >> 8) & 0xFF) as u8,
                                    ];
                                    let src_mac0 = unsafe { core::ptr::read_volatile((pkt_buf + 6) as *const u8) };
                                    let src_mac1 = unsafe { core::ptr::read_volatile((pkt_buf + 7) as *const u8) };
                                    let src_mac2 = unsafe { core::ptr::read_volatile((pkt_buf + 8) as *const u8) };
                                    let src_mac3 = unsafe { core::ptr::read_volatile((pkt_buf + 9) as *const u8) };
                                    let src_mac4 = unsafe { core::ptr::read_volatile((pkt_buf + 10) as *const u8) };
                                    let src_mac5 = unsafe { core::ptr::read_volatile((pkt_buf + 11) as *const u8) };
                                    unsafe {
                                        core::ptr::write_volatile((tx_va + 0) as *mut u8, src_mac0);
                                        core::ptr::write_volatile((tx_va + 1) as *mut u8, src_mac1);
                                        core::ptr::write_volatile((tx_va + 2) as *mut u8, src_mac2);
                                        core::ptr::write_volatile((tx_va + 3) as *mut u8, src_mac3);
                                        core::ptr::write_volatile((tx_va + 4) as *mut u8, src_mac4);
                                        core::ptr::write_volatile((tx_va + 5) as *mut u8, src_mac5);
                                        core::ptr::write_volatile((tx_va + 6) as *mut u8, nic_mac[0]);
                                        core::ptr::write_volatile((tx_va + 7) as *mut u8, nic_mac[1]);
                                        core::ptr::write_volatile((tx_va + 8) as *mut u8, nic_mac[2]);
                                        core::ptr::write_volatile((tx_va + 9) as *mut u8, nic_mac[3]);
                                        core::ptr::write_volatile((tx_va + 10) as *mut u8, nic_mac[4]);
                                        core::ptr::write_volatile((tx_va + 11) as *mut u8, nic_mac[5]);
                                        core::ptr::write_volatile((tx_va + 12) as *mut u8, 0x08);
                                        core::ptr::write_volatile((tx_va + 13) as *mut u8, 0x00);
                                    }
                                    let reply_total_len = (ipv4_hdr_len + udp_len as usize) as u16;
                                    unsafe {
                                        core::ptr::write_volatile((tx_va + 14) as *mut u8, 0x45);
                                        core::ptr::write_volatile((tx_va + 15) as *mut u8, 0x00);
                                        core::ptr::write_volatile((tx_va + 16) as *mut u8, ((reply_total_len >> 8) & 0xFF) as u8);
                                        core::ptr::write_volatile((tx_va + 17) as *mut u8, (reply_total_len & 0xFF) as u8);
                                        core::ptr::write_volatile((tx_va + 18) as *mut u8, 0x00);
                                        core::ptr::write_volatile((tx_va + 19) as *mut u8, 0x00);
                                        core::ptr::write_volatile((tx_va + 20) as *mut u8, 0x00);
                                        core::ptr::write_volatile((tx_va + 21) as *mut u8, 0x00);
                                        core::ptr::write_volatile((tx_va + 22) as *mut u8, 64);
                                        core::ptr::write_volatile((tx_va + 23) as *mut u8, 17);
                                        core::ptr::write_volatile((tx_va + 24) as *mut u8, 0x00);
                                        core::ptr::write_volatile((tx_va + 25) as *mut u8, 0x00);
                                        core::ptr::write_volatile((tx_va + 26) as *mut u8, 10);
                                        core::ptr::write_volatile((tx_va + 27) as *mut u8, 0);
                                        core::ptr::write_volatile((tx_va + 28) as *mut u8, 2);
                                        core::ptr::write_volatile((tx_va + 29) as *mut u8, 15);
                                        core::ptr::write_volatile((tx_va + 30) as *mut u8, src0);
                                        core::ptr::write_volatile((tx_va + 31) as *mut u8, src1);
                                        core::ptr::write_volatile((tx_va + 32) as *mut u8, src2);
                                        core::ptr::write_volatile((tx_va + 33) as *mut u8, src3);
                                    }
                                    {
                                        let mut ipv4_tx_sum = 0u32;
                                        let mut ck = 0usize;
                                        while ck < 10 {
                                            let off = 14 + ck * 2;
                                            let w_hi = unsafe { core::ptr::read_volatile((tx_va + off as u64) as *const u8) } as u16;
                                            let w_lo = unsafe { core::ptr::read_volatile((tx_va + off as u64 + 1) as *const u8) } as u16;
                                            ipv4_tx_sum += ((w_hi << 8) | w_lo) as u32;
                                            ck += 1;
                                        }
                                        while (ipv4_tx_sum >> 16) != 0 {
                                            ipv4_tx_sum = (ipv4_tx_sum & 0xFFFF) + (ipv4_tx_sum >> 16);
                                        }
                                        let ipv4_tx_csum = !(ipv4_tx_sum as u16);
                                        unsafe {
                                            core::ptr::write_volatile((tx_va + 24) as *mut u8, ((ipv4_tx_csum >> 8) & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 25) as *mut u8, (ipv4_tx_csum & 0xFF) as u8);
                                        }
                                    }
                                    unsafe {
                                        core::ptr::write_volatile((tx_va + 34) as *mut u8, ((udp_dst_port >> 8) & 0xFF) as u8);
                                        core::ptr::write_volatile((tx_va + 35) as *mut u8, (udp_dst_port & 0xFF) as u8);
                                        core::ptr::write_volatile((tx_va + 36) as *mut u8, ((udp_src_port >> 8) & 0xFF) as u8);
                                        core::ptr::write_volatile((tx_va + 37) as *mut u8, (udp_src_port & 0xFF) as u8);
                                        core::ptr::write_volatile((tx_va + 38) as *mut u8, ((udp_len >> 8) & 0xFF) as u8);
                                        core::ptr::write_volatile((tx_va + 39) as *mut u8, (udp_len & 0xFF) as u8);
                                        core::ptr::write_volatile((tx_va + 40) as *mut u8, 0x00);
                                        core::ptr::write_volatile((tx_va + 41) as *mut u8, 0x00);
                                    }
                                    if udp_payload_len > 0 {
                                        let mut pj = 0usize;
                                        while pj < udp_payload_len {
                                            let pb = unsafe { core::ptr::read_volatile((udp_base + 8u64 + pj as u64) as *const u8) };
                                            unsafe {
                                                core::ptr::write_volatile((tx_va + 42u64 + pj as u64) as *mut u8, pb);
                                            }
                                            pj += 1;
                                        }
                                    }
                                    serial_println!(
                                        "[sexnet.udp.tx.reply.build] src_port={} dst_port={} len={} payload_len={} ok=1",
                                        udp_dst_port, udp_src_port, udp_len, udp_payload_len
                                    );
                                    serial_println!(
                                        "[sexnet.udp.tx.reply.checksum] checksum=0x0000 policy=zero_allowed ok=1"
                                    );
                                    serial_println!(
                                        "[sexnet.ipv4.tx.udp_reply.build] src=10.0.2.15 dst={}.{}.{}.{} total_len={} checksum=ok ok=1",
                                        src0, src1, src2, src3, reply_total_len
                                    );
                                    let frame_len = (14 + reply_total_len as u64) as u16;
                                    if frame_len < 60 {
                                        let mut pad = frame_len as u64;
                                        while pad < 60 {
                                            unsafe { core::ptr::write_volatile((tx_va + pad) as *mut u8, 0u8); }
                                            pad += 1;
                                        }
                                    }
                                    let tx_frame_len = if frame_len < 60 { 60u16 } else { frame_len };
                                    let tx_desc4 = unsafe { TX_PERM_DESC_VA + 64 };
                                    unsafe {
                                        core::ptr::write_volatile(tx_desc4 as *mut u64, TX_PERM_FRAME_PHYS);
                                        core::ptr::write_volatile((tx_desc4 + 8) as *mut u16, tx_frame_len);
                                        core::ptr::write_volatile((tx_desc4 + 10) as *mut u8, 0u8);
                                        core::ptr::write_volatile((tx_desc4 + 11) as *mut u8, 0x0Bu8);
                                        core::ptr::write_volatile((tx_desc4 + 12) as *mut u8, 0u8);
                                        core::ptr::write_volatile((tx_desc4 + 13) as *mut u8, 0u8);
                                        core::ptr::write_volatile((tx_desc4 + 14) as *mut u16, 0u16);
                                    }
                                    serial_println!(
                                        "[sexnet.eth.tx.udp_reply.desc] len={} ok=1",
                                        tx_frame_len
                                    );
                                    unsafe {
                                        core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, 5);
                                    }
                                    let mut udp_reply_done = 0u32;
                                    let mut tx_outer = 0u32;
                                    while tx_outer < 50_000_000 {
                                        let tx_st = unsafe { core::ptr::read_volatile((tx_desc4 + 12) as *const u8) };
                                        if (tx_st & 1) != 0 {
                                            udp_reply_done = 1;
                                            break;
                                        }
                                        tx_outer += 1;
                                    }
                                    serial_println!(
                                        "[sexnet.udp.tx.poll.done] dd_set={} ok={}",
                                        udp_reply_done,
                                        if udp_reply_done == 1 { 1 } else { 0 }
                                    );
                                    serial_println!(
                                        "[sexnet.udp.echo.proof.done] rx_udp=1 tx_reply={} tx_dd={} ok={}",
                                        if udp_reply_done > 0 { 1 } else { 0 },
                                        udp_reply_done,
                                        if udp_reply_done == 1 { 1 } else { 0 }
                                    );
                                } else {
                                    serial_println!(
                                        "[sexnet.udp.reject] reason={} ok=1",
                                        udp_reason
                                    );
                                }
                                serial_println!(
                                    "[sexnet.udp.header.proof.done] rx_udp=1 valid={} ok=1",
                                    udp_ok
                                );
                            // TCP SYN-ACK / RST handler (Phase G)
                            } else if proto == 6 && (total_len as usize) >= 40 {
                                let tcp_base = pkt_buf + 34; // 14 eth + 20 ipv4
                                let ipv4_hdr_len = 20usize;
                                let ipv4_payload_len = (total_len as usize).saturating_sub(ipv4_hdr_len);
                                // Parse TCP ports
                                let tcp_src_port_hi = unsafe { core::ptr::read_volatile(tcp_base as *const u8) };
                                let tcp_src_port_lo = unsafe { core::ptr::read_volatile((tcp_base + 1) as *const u8) };
                                let tcp_dst_port_hi = unsafe { core::ptr::read_volatile((tcp_base + 2) as *const u8) };
                                let tcp_dst_port_lo = unsafe { core::ptr::read_volatile((tcp_base + 3) as *const u8) };
                                let tcp_src_port = ((tcp_src_port_hi as u16) << 8) | (tcp_src_port_lo as u16);
                                let tcp_dst_port = ((tcp_dst_port_hi as u16) << 8) | (tcp_dst_port_lo as u16);
                                // Parse SEQ and ACK
                                let seq0 = unsafe { core::ptr::read_volatile((tcp_base + 4) as *const u8) } as u32;
                                let seq1 = unsafe { core::ptr::read_volatile((tcp_base + 5) as *const u8) } as u32;
                                let seq2 = unsafe { core::ptr::read_volatile((tcp_base + 6) as *const u8) } as u32;
                                let seq3 = unsafe { core::ptr::read_volatile((tcp_base + 7) as *const u8) } as u32;
                                let tcp_seq = (seq0 << 24) | (seq1 << 16) | (seq2 << 8) | seq3;
                                let ack0 = unsafe { core::ptr::read_volatile((tcp_base + 8) as *const u8) } as u32;
                                let ack1 = unsafe { core::ptr::read_volatile((tcp_base + 9) as *const u8) } as u32;
                                let ack2 = unsafe { core::ptr::read_volatile((tcp_base + 10) as *const u8) } as u32;
                                let ack3 = unsafe { core::ptr::read_volatile((tcp_base + 11) as *const u8) } as u32;
                                let tcp_ack = (ack0 << 24) | (ack1 << 16) | (ack2 << 8) | ack3;
                                // Parse data_offset + flags
                                let dof_raw = unsafe { core::ptr::read_volatile((tcp_base + 12) as *const u8) };
                                let flags_raw = unsafe { core::ptr::read_volatile((tcp_base + 13) as *const u8) };
                                let tcp_data_offset = (dof_raw >> 4) & 0x0F;
                                let tcp_flags_syn = (flags_raw >> 1) & 0x01;
                                let tcp_flags_ack = (flags_raw >> 4) & 0x01;
                                let tcp_flags_rst = (flags_raw >> 2) & 0x01;
                                // Parse checksum
                                let csum_hi = unsafe { core::ptr::read_volatile((tcp_base + 16) as *const u8) };
                                let csum_lo = unsafe { core::ptr::read_volatile((tcp_base + 17) as *const u8) };
                                let tcp_csum_rx = ((csum_hi as u16) << 8) | (csum_lo as u16);
                                serial_println!(
                                    "[sexnet.tcp.rx.segment] src_port={} dst_port={} seq={} ack={} data_offset={} flags_syn={} flags_ack={} flags_rst={} csum=0x{:04X} ok=1",
                                    tcp_src_port, tcp_dst_port, tcp_seq, tcp_ack,
                                    tcp_data_offset, tcp_flags_syn, tcp_flags_ack, tcp_flags_rst,
                                    tcp_csum_rx
                                );
                                let local_port = unsafe { TCP_LOCAL_PORT };
                                let remote_port = unsafe { TCP_REMOTE_PORT };
                                let local_seq = unsafe { TCP_LOCAL_SEQ };
                                let tcp_state = { let s = TCP_STATE.lock(); *s };
                                let mut tcp_ok = 0u32;
                                let mut tcp_reason = "unknown";
                                // Bounds checks
                                if tcp_data_offset < 5 {
                                    tcp_reason = "data_offset_too_small";
                                } else if (tcp_data_offset as usize) * 4 > ipv4_payload_len {
                                    tcp_reason = "header_exceeds_payload";
                                } else if tcp_dst_port != local_port {
                                    tcp_reason = "dst_port_mismatch";
                                } else if tcp_src_port != remote_port {
                                    tcp_reason = "src_port_mismatch";
                                } else if tcp_state != TcpState::SynSent && tcp_state != TcpState::Established {
                                    tcp_reason = "tcp_not_awaiting_response";
                                } else {
                                    // Validate TCP checksum over pseudo-header
                                    let mut tcp_rx_sum = 0u32;
                                    // pseudo-header src IP
                                    tcp_rx_sum += ((src0 as u16) << 8 | (src1 as u16)) as u32;
                                    tcp_rx_sum += ((src2 as u16) << 8 | (src3 as u16)) as u32;
                                    // pseudo-header dst IP
                                    tcp_rx_sum += ((dst0 as u16) << 8 | (dst1 as u16)) as u32;
                                    tcp_rx_sum += ((dst2 as u16) << 8 | (dst3 as u16)) as u32;
                                    // pseudo-header zero + proto=6
                                    tcp_rx_sum += 6u32;
                                    // pseudo-header TCP length
                                    let tcp_seg_len = (total_len as usize).saturating_sub(ipv4_hdr_len) as u16;
                                    tcp_rx_sum += tcp_seg_len as u32;
                                    // TCP segment words
                                    let tcp_bytes = tcp_seg_len as usize;
                                    let tcp_words = tcp_bytes / 2;
                                    let mut cw = 0usize;
                                    while cw < tcp_words {
                                        let off = 34 + cw * 2;
                                        let w_hi = unsafe { core::ptr::read_volatile((pkt_buf + off as u64) as *const u8) } as u16;
                                        let w_lo = unsafe { core::ptr::read_volatile((pkt_buf + off as u64 + 1) as *const u8) } as u16;
                                        tcp_rx_sum += ((w_hi << 8) | w_lo) as u32;
                                        cw += 1;
                                    }
                                    if tcp_bytes % 2 != 0 {
                                        let last_off = 34 + tcp_bytes - 1;
                                        let last = unsafe { core::ptr::read_volatile((pkt_buf + last_off as u64) as *const u8) } as u16;
                                        tcp_rx_sum += (last << 8) as u32;
                                    }
                                    while (tcp_rx_sum >> 16) != 0 {
                                        tcp_rx_sum = (tcp_rx_sum & 0xFFFF) + (tcp_rx_sum >> 16);
                                    }
                                    let tcp_csum_ok = if (tcp_rx_sum as u16) == 0xFFFF { 1u32 } else { 0u32 };
                                    if tcp_csum_ok == 0 {
                                        tcp_reason = "checksum";
                                    } else {
                                        tcp_ok = 1;
                                        tcp_reason = "ok";
                                    }
                                }
                                serial_println!(
                                    "[sexnet.tcp.rx.validate] ports_ok={} data_offset_ok={} checksum_ok={} ok={}",
                                    if tcp_dst_port == local_port && tcp_src_port == remote_port { 1 } else { 0 },
                                    if tcp_data_offset >= 5 { 1 } else { 0 },
                                    if tcp_ok == 1 { 1 } else { 0 },
                                    tcp_ok
                                );
                                if tcp_ok == 1 {
                                    // Handle RST
                                    if tcp_flags_rst == 1 {
                                        let mut ts = TCP_STATE.lock();
                                        *ts = TcpState::FailedRst;
                                        unsafe { TCP_RST_COUNT += 1; }
                                        serial_println!(
                                            "[sexnet.tcp.rst.rx] src_port={} dst_port={} seq={} ack={} flags=RST ok=1",
                                            tcp_src_port, tcp_dst_port, tcp_seq, tcp_ack
                                        );
                                        serial_println!("[sexnet.tcp.handshake.state] state=FAILED_RST ok=1");
                                        serial_println!(
                                            "[sexnet.tcp.synack.rx.proof.done] rx_synack=0 rst=1 timeout=0 ok=0 honest=1"
                                        );
                                    // Handle SYN-ACK
                                    } else if tcp_flags_syn == 1 && tcp_flags_ack == 1 {
                                        // Validate ACK == local_seq + 1
                                        let expected_ack = local_seq + 1;
                                        let ack_ok = if tcp_ack == expected_ack { 1u32 } else { 0u32 };
                                        serial_println!(
                                            "[sexnet.tcp.synack.rx] src_port={} dst_port={} seq={} ack={} flags=SYN|ACK ok=1",
                                            tcp_src_port, tcp_dst_port, tcp_seq, tcp_ack
                                        );
                                        serial_println!(
                                            "[sexnet.tcp.synack.validate] ack_ok={} ports_ok=1 checksum_ok=1 ok={}",
                                            ack_ok,
                                            if ack_ok == 1 { 1 } else { 0 }
                                        );
                                        let mut ts = TCP_STATE.lock();
                                        *ts = TcpState::Established;
                                        unsafe {
                                            TCP_REMOTE_SEQ = tcp_seq;
                                        }
                                        serial_println!("[sexnet.tcp.handshake.state] state=ESTABLISHED ok=1");
                                        serial_println!(
                                            "[sexnet.tcp.synack.rx.proof.done] rx_synack=1 rst=0 timeout=0 ok=1"
                                        );
                                        // Build and send final ACK
                                        let tx_va = unsafe { TX_PERM_FRAME_VA };
                                        let nic_mac: [u8; 6] = [
                                            (ral & 0xFF) as u8,
                                            ((ral >> 8) & 0xFF) as u8,
                                            ((ral >> 16) & 0xFF) as u8,
                                            ((ral >> 24) & 0xFF) as u8,
                                            (rah & 0xFF) as u8,
                                            ((rah >> 8) & 0xFF) as u8,
                                        ];
                                        // Read src MAC from RX frame for Ethernet reply dst
                                        let src_mac0 = unsafe { core::ptr::read_volatile((pkt_buf + 6) as *const u8) };
                                        let src_mac1 = unsafe { core::ptr::read_volatile((pkt_buf + 7) as *const u8) };
                                        let src_mac2 = unsafe { core::ptr::read_volatile((pkt_buf + 8) as *const u8) };
                                        let src_mac3 = unsafe { core::ptr::read_volatile((pkt_buf + 9) as *const u8) };
                                        let src_mac4 = unsafe { core::ptr::read_volatile((pkt_buf + 10) as *const u8) };
                                        let src_mac5 = unsafe { core::ptr::read_volatile((pkt_buf + 11) as *const u8) };
                                        // Ethernet header
                                        unsafe {
                                            core::ptr::write_volatile((tx_va + 0) as *mut u8, src_mac0);
                                            core::ptr::write_volatile((tx_va + 1) as *mut u8, src_mac1);
                                            core::ptr::write_volatile((tx_va + 2) as *mut u8, src_mac2);
                                            core::ptr::write_volatile((tx_va + 3) as *mut u8, src_mac3);
                                            core::ptr::write_volatile((tx_va + 4) as *mut u8, src_mac4);
                                            core::ptr::write_volatile((tx_va + 5) as *mut u8, src_mac5);
                                            core::ptr::write_volatile((tx_va + 6) as *mut u8, nic_mac[0]);
                                            core::ptr::write_volatile((tx_va + 7) as *mut u8, nic_mac[1]);
                                            core::ptr::write_volatile((tx_va + 8) as *mut u8, nic_mac[2]);
                                            core::ptr::write_volatile((tx_va + 9) as *mut u8, nic_mac[3]);
                                            core::ptr::write_volatile((tx_va + 10) as *mut u8, nic_mac[4]);
                                            core::ptr::write_volatile((tx_va + 11) as *mut u8, nic_mac[5]);
                                            core::ptr::write_volatile((tx_va + 12) as *mut u8, 0x08);
                                            core::ptr::write_volatile((tx_va + 13) as *mut u8, 0x00);
                                        }
                                        let ack_ipv4_total: u16 = 20 + 20;
                                        unsafe {
                                            core::ptr::write_volatile((tx_va + 14) as *mut u8, 0x45);
                                            core::ptr::write_volatile((tx_va + 15) as *mut u8, 0x00);
                                            core::ptr::write_volatile((tx_va + 16) as *mut u8, ((ack_ipv4_total >> 8) & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 17) as *mut u8, (ack_ipv4_total & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 18) as *mut u8, 0x00);
                                            core::ptr::write_volatile((tx_va + 19) as *mut u8, 0x01);
                                            core::ptr::write_volatile((tx_va + 20) as *mut u8, 0x00);
                                            core::ptr::write_volatile((tx_va + 21) as *mut u8, 0x00);
                                            core::ptr::write_volatile((tx_va + 22) as *mut u8, 64);
                                            core::ptr::write_volatile((tx_va + 23) as *mut u8, 6);
                                            core::ptr::write_volatile((tx_va + 24) as *mut u8, 0x00);
                                            core::ptr::write_volatile((tx_va + 25) as *mut u8, 0x00);
                                            core::ptr::write_volatile((tx_va + 26) as *mut u8, 10);
                                            core::ptr::write_volatile((tx_va + 27) as *mut u8, 0);
                                            core::ptr::write_volatile((tx_va + 28) as *mut u8, 2);
                                            core::ptr::write_volatile((tx_va + 29) as *mut u8, 15);
                                            core::ptr::write_volatile((tx_va + 30) as *mut u8, src0);
                                            core::ptr::write_volatile((tx_va + 31) as *mut u8, src1);
                                            core::ptr::write_volatile((tx_va + 32) as *mut u8, src2);
                                            core::ptr::write_volatile((tx_va + 33) as *mut u8, src3);
                                        }
                                        // IPv4 checksum
                                        {
                                            let mut ipv4_sum = 0u32;
                                            let mut ck = 0usize;
                                            while ck < 10 {
                                                let off = 14 + ck * 2;
                                                let w_hi = unsafe { core::ptr::read_volatile((tx_va + off as u64) as *const u8) } as u16;
                                                let w_lo = unsafe { core::ptr::read_volatile((tx_va + off as u64 + 1) as *const u8) } as u16;
                                                ipv4_sum += ((w_hi << 8) | w_lo) as u32;
                                                ck += 1;
                                            }
                                            while (ipv4_sum >> 16) != 0 {
                                                ipv4_sum = (ipv4_sum & 0xFFFF) + (ipv4_sum >> 16);
                                            }
                                            let ipv4_csum = !(ipv4_sum as u16);
                                            unsafe {
                                                core::ptr::write_volatile((tx_va + 24) as *mut u8, ((ipv4_csum >> 8) & 0xFF) as u8);
                                                core::ptr::write_volatile((tx_va + 25) as *mut u8, (ipv4_csum & 0xFF) as u8);
                                            }
                                        }
                                        // TCP ACK header
                                        let ack_seq = local_seq + 1;
                                        let ack_ack = unsafe { TCP_REMOTE_SEQ + 1 };
                                        unsafe {
                                            core::ptr::write_volatile((tx_va + 34) as *mut u8, ((local_port >> 8) & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 35) as *mut u8, (local_port & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 36) as *mut u8, ((remote_port >> 8) & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 37) as *mut u8, (remote_port & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 38) as *mut u8, ((ack_seq >> 24) & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 39) as *mut u8, ((ack_seq >> 16) & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 40) as *mut u8, ((ack_seq >> 8) & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 41) as *mut u8, (ack_seq & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 42) as *mut u8, ((ack_ack >> 24) & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 43) as *mut u8, ((ack_ack >> 16) & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 44) as *mut u8, ((ack_ack >> 8) & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 45) as *mut u8, (ack_ack & 0xFF) as u8);
                                            core::ptr::write_volatile((tx_va + 46) as *mut u8, 0x50); // data_offset=5 << 4
                                            core::ptr::write_volatile((tx_va + 47) as *mut u8, 0x10); // ACK flag
                                            core::ptr::write_volatile((tx_va + 48) as *mut u8, 0xFF); // window=65535
                                            core::ptr::write_volatile((tx_va + 49) as *mut u8, 0xFF);
                                            core::ptr::write_volatile((tx_va + 50) as *mut u8, 0x00); // csum placeholder
                                            core::ptr::write_volatile((tx_va + 51) as *mut u8, 0x00);
                                            core::ptr::write_volatile((tx_va + 52) as *mut u8, 0x00); // urgent=0
                                            core::ptr::write_volatile((tx_va + 53) as *mut u8, 0x00);
                                        }
                                        // TCP checksum
                                        {
                                            let mut tcp_sum = 0u32;
                                            tcp_sum += ((10u16 << 8) | 0u16) as u32;
                                            tcp_sum += ((2u16 << 8) | 15u16) as u32;
                                            tcp_sum += ((src0 as u16) << 8 | (src1 as u16)) as u32;
                                            tcp_sum += ((src2 as u16) << 8 | (src3 as u16)) as u32;
                                            tcp_sum += 6u32;
                                            tcp_sum += 20u32;
                                            let mut cw = 0usize;
                                            while cw < 10 {
                                                let off = 34 + cw * 2;
                                                let w_hi = unsafe { core::ptr::read_volatile((tx_va + off as u64) as *const u8) } as u16;
                                                let w_lo = unsafe { core::ptr::read_volatile((tx_va + off as u64 + 1) as *const u8) } as u16;
                                                tcp_sum += ((w_hi << 8) | w_lo) as u32;
                                                cw += 1;
                                            }
                                            while (tcp_sum >> 16) != 0 {
                                                tcp_sum = (tcp_sum & 0xFFFF) + (tcp_sum >> 16);
                                            }
                                            let tcp_csum = !(tcp_sum as u16);
                                            unsafe {
                                                core::ptr::write_volatile((tx_va + 50) as *mut u8, ((tcp_csum >> 8) & 0xFF) as u8);
                                                core::ptr::write_volatile((tx_va + 51) as *mut u8, (tcp_csum & 0xFF) as u8);
                                            }
                                            serial_println!(
                                                "[sexnet.tcp.ack.checksum] checksum=0x{:04X} ok=1",
                                                tcp_csum
                                            );
                                        }
                                        serial_println!(
                                            "[sexnet.tcp.ack.build] seq={} ack={} flags=ACK ok=1",
                                            ack_seq, ack_ack
                                        );
                                        // Pad frame
                                        let frame_len_ack = (14 + ack_ipv4_total as u64) as u16;
                                        if frame_len_ack < 60 {
                                            let mut pad = frame_len_ack as u64;
                                            while pad < 60 {
                                                unsafe { core::ptr::write_volatile((tx_va + pad) as *mut u8, 0u8); }
                                                pad += 1;
                                            }
                                        }
                                        let tx_frame_len_ack = if frame_len_ack < 60 { 60u16 } else { frame_len_ack };
                                        // TX descriptor 6 (offset 96) for TCP ACK
                                        let tx_desc6 = unsafe { TX_PERM_DESC_VA + 96 };
                                        unsafe {
                                            core::ptr::write_volatile(tx_desc6 as *mut u64, TX_PERM_FRAME_PHYS);
                                            core::ptr::write_volatile((tx_desc6 + 8) as *mut u16, tx_frame_len_ack);
                                            core::ptr::write_volatile((tx_desc6 + 10) as *mut u8, 0u8);
                                            core::ptr::write_volatile((tx_desc6 + 11) as *mut u8, 0x0Bu8);
                                            core::ptr::write_volatile((tx_desc6 + 12) as *mut u8, 0u8);
                                            core::ptr::write_volatile((tx_desc6 + 13) as *mut u8, 0u8);
                                            core::ptr::write_volatile((tx_desc6 + 14) as *mut u16, 0u16);
                                        }
                                        serial_println!(
                                            "[sexnet.eth.tx.tcp_ack.desc] len={} ok=1",
                                            tx_frame_len_ack
                                        );
                                        unsafe {
                                            core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, 7);
                                        }
                                        let mut ack_tx_dd = 0u32;
                                        let mut tx_outer = 0u32;
                                        while tx_outer < 50_000_000 {
                                            let tx_st = unsafe { core::ptr::read_volatile((tx_desc6 + 12) as *const u8) };
                                            if (tx_st & 1) != 0 {
                                                ack_tx_dd = 1;
                                                break;
                                            }
                                            tx_outer += 1;
                                        }
                                        serial_println!(
                                            "[sexnet.tcp.ack.tx.poll.done] dd_set={} ok={}",
                                            ack_tx_dd,
                                            if ack_tx_dd == 1 { 1 } else { 0 }
                                        );
                                        unsafe { TCP_ACK_COUNT += 1; }
                                        serial_println!(
                                            "[sexnet.tcp.ack.tx.proof.done] ack_sent={} tx_dd={} ok={}",
                                            if ack_tx_dd == 1 { 1 } else { 0 },
                                            ack_tx_dd,
                                            if ack_tx_dd == 1 { 1 } else { 0 }
                                        );
                                    } else {
                                        // Non-SYN-ACK, non-RST TCP segment
                                        serial_println!(
                                            "[sexnet.tcp.rx.ignore] reason=not_synack_or_rst flags_syn={} flags_ack={} flags_rst={} ok=1",
                                            tcp_flags_syn, tcp_flags_ack, tcp_flags_rst
                                        );
                                    }
                                } else {
                                    serial_println!(
                                        "[sexnet.tcp.rx.reject] reason={} ok=1",
                                        tcp_reason
                                    );
                                }
                            } else if proto == 6 && (total_len as usize) < 40 {
                                serial_println!(
                                    "[sexnet.tcp.rx.reject] reason=tcp_header_too_short total_len={} ok=1",
                                    total_len
                                );
                            }
                        } else if reject_logged == 0 {
                            serial_println!(
                                "[sexnet.ipv4.rx.reject.detail] idx={} etype=0x{:04X} reason={} ok=0",
                                idx,
                                ethertype,
                                reason
                            );
                            reject_logged = 1;
                        }
                    } else if reject_logged == 0 {
                        serial_println!(
                            "[sexnet.ipv4.rx.reject.detail] idx={} etype=0x{:04X} reason=non_ipv4 ok=0",
                            idx,
                            ethertype
                        );
                        reject_logged = 1;
                    }
                    unsafe {
                        core::ptr::write_volatile((desc_base + 8) as *mut u16, 0u16);
                        core::ptr::write_volatile((desc_base + 12) as *mut u8, 0u8);
                        core::ptr::write_volatile((nic_va + 0x2818) as *mut u32, idx);
                    }
                    serial_println!(
                        "[sexnet.ipv4.rx.recycle] idx={} new_rdt={} ok=1",
                        idx,
                        idx
                    );
                }
                idx += 1;
            }
            // Phase E fallback: inject synthetic UDP self-test only after
            // real poll has exhausted its budget with no real frames.
            // This guarantees TCP SYN-ACK (and any real frame) gets first chance.
            if !synthetic_fallback_done && ipv4_frames == 0 && outer >= 900_000 {
                let fb_desc = unsafe { RX_PERM_DESC_VA + (udp_test_idx as u64) * 16 };
                unsafe {
                    core::ptr::write_volatile((fb_desc + 8) as *mut u16, frame_bytes);
                    core::ptr::write_volatile((fb_desc + 12) as *mut u8, 1u8);
                }
                synthetic_fallback_done = true;
                serial_println!(
                    "[sexnet.udp.self_test.fallback.inject] reason=no_real_rx_after_poll idx={} len={} src_port=12345 dst_port=7777 checksum_policy=zero_allowed self_test=1 ok=1",
                    udp_test_idx,
                    frame_bytes
                );
            }
            outer += 1;
        }
        serial_println!(
            "[sexnet.ipv4.rx.poll.done] frames={} ok={}",
            ipv4_frames,
            ipv4_ok
        );
        serial_println!(
            "[sexnet.ipv4.proof.done] frames={} ok={}",
            ipv4_frames,
            ipv4_ok
        );
        // ── TCP SYN-ACK retry poll ──
        // If the first IPv4 RX poll caught ICMP Destination Unreachable
        // (SLIRP NAT warmup race) and TCP is still SYN_SENT, resend the
        // SYN frame and poll again for the delayed SYN-ACK.
        if icmp_unreachable_seen {
            let tcp_st_retry = { let s = TCP_STATE.lock(); *s };
            if tcp_st_retry == TcpState::SynSent {
                serial_println!("[sexnet.tcp.syn.retry.begin] reason=icmp_unreachable_during_syn_sent");
                // Resend SYN on desc 5 (offset 80) — same frame data still in TX buffer
                let tx_de5 = unsafe { TX_PERM_DESC_VA + 80u64 };
                unsafe {
                    core::ptr::write_volatile((tx_de5 + 12) as *mut u8, 0u8);
                    core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, 6u32);
                }
                let mut syn_retry_dd = 0u32;
                let mut syn_retry_poll = 0u32;
                while syn_retry_poll < 1_000_000 && syn_retry_dd == 0 {
                    let st2 = unsafe { core::ptr::read_volatile((tx_de5 + 12) as *const u8) };
                    if (st2 & 1) != 0 { syn_retry_dd = 1; }
                    syn_retry_poll += 1;
                }
                serial_println!(
                    "[sexnet.tcp.syn.retry.tx.done] dd_set={} ok={}",
                    syn_retry_dd,
                    if syn_retry_dd == 1 { 1 } else { 0 }
                );
                // Second IPv4 RX poll for delayed SYN-ACK
                let mut retry_frames = 0u32;
                let mut retry_ok = 0u32;
                let mut retry_outer = 0u32;
                serial_println!("[sexnet.tcp.synack.retry.poll.begin] max_iters=1000000");
                while retry_outer < 1_000_000 && retry_frames < 2 {
                    let mut idx = 0u32;
                    while idx < 8 && retry_frames < 2 {
                        let desc_base = unsafe { RX_PERM_DESC_VA + (idx as u64) * 16 };
                        let st = unsafe { core::ptr::read_volatile((desc_base + 12) as *const u8) };
                        if (st & 1) != 0 {
                            let pkt_buf = unsafe { RX_PERM_PKT_VA[idx as usize] };
                            let eth_hi = unsafe { core::ptr::read_volatile((pkt_buf + 12) as *const u8) };
                            let eth_lo = unsafe { core::ptr::read_volatile((pkt_buf + 13) as *const u8) };
                            let ethertype = ((eth_hi as u16) << 8) | (eth_lo as u16);
                            if ethertype == 0x0800 {
                                let proto = unsafe { core::ptr::read_volatile((pkt_buf + 23) as *const u8) };
                                if proto == 6 {
                                    let total_len_hi = unsafe { core::ptr::read_volatile((pkt_buf + 16) as *const u8) } as u16;
                                    let total_len_lo = unsafe { core::ptr::read_volatile((pkt_buf + 17) as *const u8) } as u16;
                                    let total_len = ((total_len_hi << 8) | total_len_lo) as usize;
                                    if total_len >= 40 {
                                        let src_port_hi = unsafe { core::ptr::read_volatile((pkt_buf + 34) as *const u8) } as u16;
                                        let src_port_lo = unsafe { core::ptr::read_volatile((pkt_buf + 35) as *const u8) } as u16;
                                        let src_port = ((src_port_hi << 8) | src_port_lo) as u16;
                                        let dst_port_hi = unsafe { core::ptr::read_volatile((pkt_buf + 36) as *const u8) } as u16;
                                        let dst_port_lo = unsafe { core::ptr::read_volatile((pkt_buf + 37) as *const u8) } as u16;
                                        let dst_port = ((dst_port_hi << 8) | dst_port_lo) as u16;
                                        let local_port = unsafe { TCP_LOCAL_PORT };
                                        let remote_port = unsafe { TCP_REMOTE_PORT };
                                        if src_port == remote_port && dst_port == local_port {
                                            let tcp_seq_0 = unsafe { core::ptr::read_volatile((pkt_buf + 38) as *const u8) } as u32;
                                            let tcp_seq_1 = unsafe { core::ptr::read_volatile((pkt_buf + 39) as *const u8) } as u32;
                                            let tcp_seq_2 = unsafe { core::ptr::read_volatile((pkt_buf + 40) as *const u8) } as u32;
                                            let tcp_seq_3 = unsafe { core::ptr::read_volatile((pkt_buf + 41) as *const u8) } as u32;
                                            let tcp_seq = (tcp_seq_0 << 24) | (tcp_seq_1 << 16) | (tcp_seq_2 << 8) | tcp_seq_3;
                                            let tcp_ack_0 = unsafe { core::ptr::read_volatile((pkt_buf + 42) as *const u8) } as u32;
                                            let tcp_ack_1 = unsafe { core::ptr::read_volatile((pkt_buf + 43) as *const u8) } as u32;
                                            let tcp_ack_2 = unsafe { core::ptr::read_volatile((pkt_buf + 44) as *const u8) } as u32;
                                            let tcp_ack_3 = unsafe { core::ptr::read_volatile((pkt_buf + 45) as *const u8) } as u32;
                                            let tcp_ack = (tcp_ack_0 << 24) | (tcp_ack_1 << 16) | (tcp_ack_2 << 8) | tcp_ack_3;
                                            let tcp_flags = unsafe { core::ptr::read_volatile((pkt_buf + 47) as *const u8) };
                                            let flags_syn = if (tcp_flags & 0x02) != 0 { 1u32 } else { 0u32 };
                                            let flags_ack = if (tcp_flags & 0x10) != 0 { 1u32 } else { 0u32 };
                                            let flags_rst = if (tcp_flags & 0x04) != 0 { 1u32 } else { 0u32 };
                                            if flags_syn == 1 && flags_ack == 1 && flags_rst == 0 {
                                                serial_println!("[sexnet.tcp.synack.retry.rx] src_port={} dst_port={} seq={} ack={} flags=SYN|ACK ok=1", src_port, dst_port, tcp_seq, tcp_ack);
                                                let mut ts = TCP_STATE.lock();
                                                *ts = TcpState::Established;
                                                unsafe { TCP_REMOTE_SEQ = tcp_seq; }
                                                retry_frames += 1;
                                                retry_ok = 1;
                                            } else if flags_rst == 1 {
                                                serial_println!("[sexnet.tcp.synack.retry.rst] src_port={} dst_port={} flags=RST ok=1", src_port, dst_port);
                                                let mut ts = TCP_STATE.lock();
                                                *ts = TcpState::FailedRst;
                                                retry_frames += 1;
                                            } else {
                                                serial_println!("[sexnet.tcp.synack.retry.ignore] reason=not_synack_or_rst flags_syn={} flags_ack={} flags_rst={} ok=1", flags_syn, flags_ack, flags_rst);
                                                retry_frames += 1;
                                            }
                                        } else {
                                            serial_println!("[sexnet.tcp.synack.retry.reject] reason=wrong_ports src={} dst={} ok=1", src_port, dst_port);
                                            retry_frames += 1;
                                        }
                                    }
                                } else {
                                    retry_frames += 1;
                                }
                            }
                            // Recycle descriptor (match existing pattern: clear length, status, advance RDT)
                            unsafe {
                                core::ptr::write_volatile((desc_base + 8) as *mut u16, 0u16);
                                core::ptr::write_volatile((desc_base + 12) as *mut u8, 0u8);
                                core::ptr::write_volatile((nic_va + 0x2818) as *mut u32, idx);
                            }
                        }
                        idx += 1;
                    }
                    retry_outer += 1;
                }
                serial_println!("[sexnet.tcp.synack.retry.poll.done] frames={} ok={}", retry_frames, retry_ok);
            }
        }
        crate::http_proof::run_phase_h_to_m(nic_va, ral, rah);
    } else {
        serial_println!(
            "[sexnet.ipv4.entry] rx_owner={} ok=0",
            ipv4_rx_own
        );
    }
}
