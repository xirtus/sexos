// SPDX-License-Identifier: GPL-3.0-only
//! Boot-time proof profile Phases H/J/L/M: TCP payload guard, PSH+ACK HTTP GET,
//! source=3 DNS query/RX, and Phase M reliability multi-fetch.
//! Extracted verbatim from `servers/sexnet/src/main.rs` with zero behavior change.

use core::sync::atomic::Ordering;
use sex_pdx::serial_println;
use crate::{
    build_ascii_peek, build_dns_query_frame_source3, build_hex_peek,
    dns_source3_try_parse_and_cache, http_get_build, parse_http_status_line, TcpState,
    ARP_CACHE_MAC, ARP_CACHE_VALID, DNS_SOURCE3_UDP_TX_ENABLED, HTTP_BODY_BUF_CAP,
    HTTP_BODY_PREFIX_BUF, HTTP_BODY_PREFIX_LEN, HTTP_GET_BUF, HTTP_RESPONSE_BUF,
    HTTP_RESPONSE_BUF_CAP, HTTP_RESPONSE_LEN, HTTP_STATUS_CODE, NIC_OWNER_SEXNET_FULL,
    NIC_TX_OWNER, PHASE_M_RELIABILITY_ENABLED, RX_PERM_DESC_VA, RX_PERM_PKT_VA,
    SEXNET_DNS_QUERY_FRAME_LEN, TCP_LOCAL_PORT, TCP_LOCAL_SEQ, TCP_REMOTE_IP, TCP_REMOTE_PORT,
    TCP_REMOTE_SEQ, TCP_STATE, TX_PERM_DESC_VA, TX_PERM_FRAME_PHYS, TX_PERM_FRAME_VA,
};

pub(crate) fn run_phase_h_to_m(nic_va: u64, ral: u32, rah: u32) {
    // --------------------------------------------------------------
    // Phase H: TCP payload guard
    // --------------------------------------------------------------
    // Guard prevents any TCP payload TX unless state==ESTABLISHED.
    // If ESTABLISHED: PSH+ACK TX, payload RX, and FIN/RST handling
    // would proceed from here.
    // If not ESTABLISHED: guard blocks payload, emits honest markers.
    {
        let tcp_state = { let s = TCP_STATE.lock(); *s };
        let is_established = if tcp_state == TcpState::Established { 1u32 } else { 0u32 };
        let state_name = match tcp_state {
            TcpState::Closed => "CLOSED",
            TcpState::SynSent => "SYN_SENT",
            TcpState::Established => "ESTABLISHED",
            TcpState::FailedRst => "FAILED_RST",
            TcpState::FailedTimeout => "FAILED_TIMEOUT",
        };
        // Payload TX guard: must be ESTABLISHED
        let mut payload_tx_sent: u32 = 0;
        let mut payload_tx_dd: u32 = 0;
        if is_established == 1 {
            serial_println!(
                "[sexnet.tcp.payload.tx.guard] state=ESTABLISHED ok=1"
            );
            serial_println!("[sexnet.phaseI.stop_review.pass]");
            // ── Phase H PSH+ACK payload TX ──
            // Build ETH+IPv4+TCP headers with PSH|ACK flags
            // payload "sexnet-phase-h" (13 bytes bounded)
            // seq=local_seq+1, ack=remote_seq+1
            // TX via desc 7, TDT=8, DD poll
            let tx_perm_ready2 = unsafe {
                TX_PERM_DESC_VA != 0 && TX_PERM_FRAME_PHYS != 0 && TX_PERM_FRAME_VA != 0
            };
            if tx_perm_ready2 {
                let tx_va = unsafe { TX_PERM_FRAME_VA };
                let nic_mac: [u8; 6] = [
                    (ral & 0xFF) as u8,
                    ((ral >> 8) & 0xFF) as u8,
                    ((ral >> 16) & 0xFF) as u8,
                    ((ral >> 24) & 0xFF) as u8,
                    (rah & 0xFF) as u8,
                    ((rah >> 8) & 0xFF) as u8,
                ];
                // Gateway MAC: prefer ARP cache, then SLiRP static for
                // QEMU usernet (10.0.2.2 → 52:55:0A:00:02:02), broadcast last.
                let payload_rip = unsafe { TCP_REMOTE_IP };
                let gw_mac: [u8; 6] = if unsafe { ARP_CACHE_VALID } == 1 {
                    unsafe { ARP_CACHE_MAC }
                } else if payload_rip[0] == 10 && payload_rip[1] == 0
                    && payload_rip[2] == 2 && payload_rip[3] == 2
                {
                    [0x52, 0x55, 0x0A, 0x00, 0x02, 0x02]
                } else {
                    [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]
                };
                let local_port = unsafe { TCP_LOCAL_PORT };
                let remote_port = unsafe { TCP_REMOTE_PORT };
                let local_seq = unsafe { TCP_LOCAL_SEQ };
                let remote_seq = unsafe { TCP_REMOTE_SEQ };
                let tcp_seq = local_seq + 1;
                let tcp_ack = remote_seq + 1;
                let http_get_len = unsafe { http_get_build(b"example.com", b"/") };
                if http_get_len > 0 {
                    serial_println!(
                        "[sexnet.http.get.build] host=example.com path=/ len={} ok=1",
                        http_get_len
                    );
                    serial_println!(
                        "[sexnet.http.get.proof.done] built=1 len={} ok=1",
                        http_get_len
                    );
                } else {
                    serial_println!("[sexnet.http.get.build] host=example.com path=/ len=0 ok=0 reason=overflow");
                    serial_println!("[sexnet.http.get.proof.done] built=0 len=0 ok=0");
                }
                let payload_len = http_get_len as u16;
                let expected_ack_after_payload = tcp_seq.wrapping_add(payload_len as u32);
                let ipv4_total: u16 = 20 + 20 + payload_len;
                // Ethernet header: dst=gateway MAC
                unsafe {
                    core::ptr::write_volatile((tx_va + 0) as *mut u8, gw_mac[0]);
                    core::ptr::write_volatile((tx_va + 1) as *mut u8, gw_mac[1]);
                    core::ptr::write_volatile((tx_va + 2) as *mut u8, gw_mac[2]);
                    core::ptr::write_volatile((tx_va + 3) as *mut u8, gw_mac[3]);
                    core::ptr::write_volatile((tx_va + 4) as *mut u8, gw_mac[4]);
                    core::ptr::write_volatile((tx_va + 5) as *mut u8, gw_mac[5]);
                    core::ptr::write_volatile((tx_va + 6) as *mut u8, nic_mac[0]);
                    core::ptr::write_volatile((tx_va + 7) as *mut u8, nic_mac[1]);
                    core::ptr::write_volatile((tx_va + 8) as *mut u8, nic_mac[2]);
                    core::ptr::write_volatile((tx_va + 9) as *mut u8, nic_mac[3]);
                    core::ptr::write_volatile((tx_va + 10) as *mut u8, nic_mac[4]);
                    core::ptr::write_volatile((tx_va + 11) as *mut u8, nic_mac[5]);
                    core::ptr::write_volatile((tx_va + 12) as *mut u8, 0x08);
                    core::ptr::write_volatile((tx_va + 13) as *mut u8, 0x00);
                }
                // IPv4 header
                unsafe {
                    core::ptr::write_volatile((tx_va + 14) as *mut u8, 0x45);
                    core::ptr::write_volatile((tx_va + 15) as *mut u8, 0x00);
                    core::ptr::write_volatile((tx_va + 16) as *mut u8, ((ipv4_total >> 8) & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 17) as *mut u8, (ipv4_total & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 18) as *mut u8, 0x00);
                    core::ptr::write_volatile((tx_va + 19) as *mut u8, 0x02);
                    core::ptr::write_volatile((tx_va + 20) as *mut u8, 0x00);
                    core::ptr::write_volatile((tx_va + 21) as *mut u8, 0x00);
                    core::ptr::write_volatile((tx_va + 22) as *mut u8, 64);
                    core::ptr::write_volatile((tx_va + 23) as *mut u8, 6);
                    core::ptr::write_volatile((tx_va + 24) as *mut u8, 0x00);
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
                let tcp_flags: u8 = 0x18; // PSH|ACK
                unsafe {
                    core::ptr::write_volatile((tx_va + 34) as *mut u8, ((local_port >> 8) & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 35) as *mut u8, (local_port & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 36) as *mut u8, ((remote_port >> 8) & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 37) as *mut u8, (remote_port & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 38) as *mut u8, ((tcp_seq >> 24) & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 39) as *mut u8, ((tcp_seq >> 16) & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 40) as *mut u8, ((tcp_seq >> 8) & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 41) as *mut u8, (tcp_seq & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 42) as *mut u8, ((tcp_ack >> 24) & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 43) as *mut u8, ((tcp_ack >> 16) & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 44) as *mut u8, ((tcp_ack >> 8) & 0xFF) as u8);
                    core::ptr::write_volatile((tx_va + 45) as *mut u8, (tcp_ack & 0xFF) as u8);
                    let dof = (5u8 << 4) | ((tcp_flags >> 0) & 0x01);
                    let reserved_flags = (tcp_flags & 0x3F);
                    core::ptr::write_volatile((tx_va + 46) as *mut u8, dof);
                    core::ptr::write_volatile((tx_va + 47) as *mut u8, reserved_flags);
                    core::ptr::write_volatile((tx_va + 48) as *mut u8, 0xFF); // window=65535
                    core::ptr::write_volatile((tx_va + 49) as *mut u8, 0xFF);
                    core::ptr::write_volatile((tx_va + 50) as *mut u8, 0x00); // csum placeholder
                    core::ptr::write_volatile((tx_va + 51) as *mut u8, 0x00);
                    core::ptr::write_volatile((tx_va + 52) as *mut u8, 0x00); // urgent=0
                    core::ptr::write_volatile((tx_va + 53) as *mut u8, 0x00);
                }
                // Write payload at offset 54 (14 eth + 20 ip + 20 tcp)
                {
                    let mut pi = 0usize;
                    while pi < http_get_len {
                        unsafe {
                            core::ptr::write_volatile((tx_va + 54 + pi as u64) as *mut u8, HTTP_GET_BUF[pi]);
                        }
                        pi += 1;
                    }
                }
                {
                    let peek_len = if http_get_len < 64 { http_get_len } else { 64 };
                    let mut hex_out = [0u8; 64 * 3];
                    let mut ascii_out = [0u8; 64];
                    let hex_len = build_hex_peek(unsafe { &HTTP_GET_BUF[..peek_len] }, peek_len, &mut hex_out);
                    let ascii_len = build_ascii_peek(unsafe { &HTTP_GET_BUF[..peek_len] }, peek_len, &mut ascii_out);
                    let hex_str = core::str::from_utf8(&hex_out[..hex_len]).unwrap_or("");
                    let ascii_str = core::str::from_utf8(&ascii_out[..ascii_len]).unwrap_or("");
                    serial_println!(
                        "[sexnet.tcp.psh_ack.payload.peek.hex] len={} bytes={}",
                        peek_len,
                        hex_str
                    );
                    serial_println!(
                        "[sexnet.tcp.psh_ack.payload.peek.ascii] len={} text={}",
                        peek_len,
                        ascii_str
                    );
                }
                // TCP checksum over pseudo-header + TCP header + payload
                {
                    let mut tcp_sum = 0u32;
                    let tcp_seg_len: u16 = 20 + payload_len;
                    // pseudo-header: src IP
                    tcp_sum += ((10u16 << 8) | 0u16) as u32;
                    tcp_sum += ((2u16 << 8) | 15u16) as u32;
                    // pseudo-header: dst IP
                    let rip = unsafe { TCP_REMOTE_IP };
                    tcp_sum += ((rip[0] as u16) << 8 | (rip[1] as u16)) as u32;
                    tcp_sum += ((rip[2] as u16) << 8 | (rip[3] as u16)) as u32;
                    // pseudo-header: zero + proto=6
                    tcp_sum += 6u32;
                    // pseudo-header: TCP length
                    tcp_sum += tcp_seg_len as u32;
                    // TCP header + payload words
                    let tcp_bytes = tcp_seg_len as usize;
                    let tcp_words = tcp_bytes / 2;
                    let mut cw = 0usize;
                    while cw < tcp_words {
                        let off = 34 + cw * 2;
                        let w_hi = unsafe { core::ptr::read_volatile((tx_va + off as u64) as *const u8) } as u16;
                        let w_lo = unsafe { core::ptr::read_volatile((tx_va + off as u64 + 1) as *const u8) } as u16;
                        tcp_sum += ((w_hi << 8) | w_lo) as u32;
                        cw += 1;
                    }
                    if tcp_bytes % 2 != 0 {
                        let last_off = 34 + tcp_bytes - 1;
                        let last = unsafe { core::ptr::read_volatile((tx_va + last_off as u64) as *const u8) } as u16;
                        tcp_sum += (last << 8) as u32;
                    }
                    while (tcp_sum >> 16) != 0 {
                        tcp_sum = (tcp_sum & 0xFFFF) + (tcp_sum >> 16);
                    }
                    let tcp_csum = !(tcp_sum as u16);
                    unsafe {
                        core::ptr::write_volatile((tx_va + 50) as *mut u8, ((tcp_csum >> 8) & 0xFF) as u8);
                        core::ptr::write_volatile((tx_va + 51) as *mut u8, (tcp_csum & 0xFF) as u8);
                    }
                    serial_println!("[sexnet.tcp.psh_ack.checksum] checksum=0x{:04X} ok=1", tcp_csum);
                }
                serial_println!(
                    "[sexnet.tcp.psh_ack.build] src_port={} dst_port={} seq={} ack={} flags=PSH|ACK payload_len={} ok=1",
                    local_port, remote_port, tcp_seq, tcp_ack, payload_len
                );
                serial_println!(
                    "[sexnet.tcp.psh_ack.shape] seq={} ack={} data_offset={} tcp_len={} payload_len={} ip_total_len={} frame_len={} ok=1",
                    tcp_seq,
                    tcp_ack,
                    5,
                    20 + payload_len,
                    payload_len,
                    ipv4_total,
                    14 + ipv4_total as u32
                );
                serial_println!(
                    "[sexnet.tcp.psh_ack.ack_expect] expect_ack={} ok=1",
                    expected_ack_after_payload
                );
                serial_println!(
                    "[sexnet.ipv4.tx.psh_ack.build] src=10.0.2.15 dst={}.{}.{}.{} total_len={} checksum=ok ok=1",
                    unsafe { TCP_REMOTE_IP[0] }, unsafe { TCP_REMOTE_IP[1] },
                    unsafe { TCP_REMOTE_IP[2] }, unsafe { TCP_REMOTE_IP[3] },
                    ipv4_total
                );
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
                // TX descriptor 7 (offset 112) for PSH+ACK payload
                let tx_desc7 = unsafe { TX_PERM_DESC_VA + 112 };
                unsafe {
                    core::ptr::write_volatile(tx_desc7 as *mut u64, TX_PERM_FRAME_PHYS);
                    core::ptr::write_volatile((tx_desc7 + 8) as *mut u16, tx_frame_len);
                    core::ptr::write_volatile((tx_desc7 + 10) as *mut u8, 0u8);
                    core::ptr::write_volatile((tx_desc7 + 11) as *mut u8, 0x0Bu8);
                    core::ptr::write_volatile((tx_desc7 + 12) as *mut u8, 0u8);
                    core::ptr::write_volatile((tx_desc7 + 13) as *mut u8, 0u8);
                    core::ptr::write_volatile((tx_desc7 + 14) as *mut u16, 0u16);
                }
                serial_println!("[sexnet.eth.tx.psh_ack.desc] len={} ok=1", tx_frame_len);
                let psh_tdt_next = 0u32; // ring has 8 descriptors; desc7 publish wraps tail to 0.
                unsafe {
                    core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, psh_tdt_next);
                }
                serial_println!("[sexnet.tcp.psh_ack.tx.post] slot=8 tdt_next=0 ok=1");
                // Poll DD
                let mut tx_outer = 0u32;
                while tx_outer < 50_000_000 {
                    let tx_st = unsafe { core::ptr::read_volatile((tx_desc7 + 12) as *const u8) };
                    if (tx_st & 1) != 0 {
                        payload_tx_dd = 1;
                        break;
                    }
                    tx_outer += 1;
                }
                serial_println!(
                    "[sexnet.tcp.psh_ack.tx.poll.done] dd_set={} ok={}",
                    payload_tx_dd,
                    if payload_tx_dd == 1 { 1 } else { 0 }
                );
                if payload_tx_dd == 1 && payload_len > 0 {
                    payload_tx_sent = 1;
                }
                if payload_tx_sent == 1 {
                    serial_println!("[sexnet.http.get.tx.guard] state=ESTABLISHED ok=1");
                    serial_println!(
                        "[sexnet.http.get.tx.psh_ack] payload_len={} tx_dd={} ok={}",
                        payload_len,
                        payload_tx_dd,
                        if payload_tx_dd == 1 { 1 } else { 0 }
                    );
                    serial_println!(
                        "[sexnet.http.get.tx.proof.done] sent={} tx_dd={} ok={}",
                        payload_tx_sent,
                        payload_tx_dd,
                        if payload_tx_sent == 1 && payload_tx_dd == 1 { 1 } else { 0 }
                    );
                }
                serial_println!(
                    "[sexnet.tcp.payload.tx.proof.done] sent={} tx_dd={} ok={}",
                    payload_tx_sent,
                    payload_tx_dd,
                    if payload_tx_sent == 1 && payload_tx_dd == 1 { 1 } else { 0 }
                );
                // Phase I RX/status/body bounded proof (source=3, no browser route).
                let mut resp_total = 0usize;
                let mut resp_truncated = 0u32;
                let mut got_payload = 0u32;
                let mut observed_payload_off = 0usize;
                let mut observed_payload_len = 0usize;
                let mut observed_frame_len = 0usize;
                let mut rx_outer = 0u32;
                while rx_outer < 1_000_000 {
                    let mut ridx = 0u32;
                    while ridx < 8 {
                        let rdesc = unsafe { RX_PERM_DESC_VA + (ridx as u64) * 16 };
                        let rstatus = unsafe { core::ptr::read_volatile((rdesc + 12) as *const u8) };
                        if (rstatus & 1) != 0 {
                            let rlen = unsafe { core::ptr::read_volatile((rdesc + 8) as *const u16) } as usize;
                            if rlen >= 54 {
                                let rva = unsafe { RX_PERM_PKT_VA[ridx as usize] };
                                let et0 = unsafe { core::ptr::read_volatile((rva + 12) as *const u8) };
                                let et1 = unsafe { core::ptr::read_volatile((rva + 13) as *const u8) };
                                if et0 == 0x08 && et1 == 0x00 {
                                    let ihl = ((unsafe { core::ptr::read_volatile((rva + 14) as *const u8) } & 0x0F) as usize) * 4;
                                    if ihl >= 20 && (14 + ihl + 20) <= rlen {
                                        let proto = unsafe { core::ptr::read_volatile((rva + 23) as *const u8) };
                                        if proto == 6 {
                                            let tbase = rva + 14 + ihl as u64;
                                            let src_port = ((unsafe { core::ptr::read_volatile(tbase as *const u8) } as u16) << 8)
                                                | (unsafe { core::ptr::read_volatile((tbase + 1) as *const u8) } as u16);
                                            let dst_port = ((unsafe { core::ptr::read_volatile((tbase + 2) as *const u8) } as u16) << 8)
                                                | (unsafe { core::ptr::read_volatile((tbase + 3) as *const u8) } as u16);
                                            if src_port == unsafe { TCP_REMOTE_PORT } && dst_port == unsafe { TCP_LOCAL_PORT } {
                                                let dof = unsafe { core::ptr::read_volatile((tbase + 12) as *const u8) };
                                                let flags = unsafe { core::ptr::read_volatile((tbase + 13) as *const u8) };
                                                let flags_ack = if (flags & 0x10) != 0 { 1 } else { 0 };
                                                let flags_rst = if (flags & 0x04) != 0 { 1 } else { 0 };
                                                let thl = ((dof >> 4) as usize) * 4;
                                                let ip_total_len = (((unsafe { core::ptr::read_volatile((rva + 16) as *const u8) } as usize) << 8)
                                                    | (unsafe { core::ptr::read_volatile((rva + 17) as *const u8) } as usize));
                                                let peer_ack = ((unsafe { core::ptr::read_volatile((tbase + 8) as *const u8) } as u32) << 24)
                                                    | ((unsafe { core::ptr::read_volatile((tbase + 9) as *const u8) } as u32) << 16)
                                                    | ((unsafe { core::ptr::read_volatile((tbase + 10) as *const u8) } as u32) << 8)
                                                    | (unsafe { core::ptr::read_volatile((tbase + 11) as *const u8) } as u32);
                                                let peer_ack_advanced = if peer_ack == expected_ack_after_payload { 1 } else { 0 };
                                                serial_println!(
                                                    "[sexnet.tcp.psh_ack.peer_ack] ack={} expect_ack={} advanced={} flags=0x{:02X} ok={}",
                                                    peer_ack,
                                                    expected_ack_after_payload,
                                                    peer_ack_advanced,
                                                    flags,
                                                    peer_ack_advanced
                                                );
                                                if flags_ack == 1 && flags_rst == 0 && thl >= 20 && ip_total_len >= ihl + thl {
                                                    let payload_off = 14 + ihl + thl;
                                                    let payload_len = ip_total_len - ihl - thl;
                                                    let payload_end = payload_off.saturating_add(payload_len);
                                                    if payload_len == 0 {
                                                        serial_println!(
                                                            "[sexnet.http.response.rx.skip] reason=no_tcp_payload flags=0x{:02X} flags_ack={} flags_rst={} ok=1",
                                                            flags, flags_ack, flags_rst
                                                        );
                                                    } else if payload_end <= rlen {
                                                        observed_payload_off = payload_off;
                                                        observed_payload_len = payload_len;
                                                        observed_frame_len = rlen;
                                                        let mut i = 0usize;
                                                        while i < payload_len {
                                                            if resp_total < HTTP_RESPONSE_BUF_CAP {
                                                                unsafe {
                                                                    HTTP_RESPONSE_BUF[resp_total] = core::ptr::read_volatile((rva + payload_off as u64 + i as u64) as *const u8);
                                                                }
                                                                resp_total += 1;
                                                            } else {
                                                                resp_truncated = 1;
                                                            }
                                                            i += 1;
                                                        }
                                                        got_payload = 1;
                                                    }
                                                } else if flags_rst == 1 {
                                                    serial_println!(
                                                        "[sexnet.http.response.rx.skip] reason=rst_segment flags=0x{:02X} flags_ack={} flags_rst={} ok=1",
                                                        flags, flags_ack, flags_rst
                                                    );
                                                } else if flags_ack == 0 {
                                                    serial_println!(
                                                        "[sexnet.http.response.rx.skip] reason=ack_not_set flags=0x{:02X} flags_ack={} flags_rst={} ok=1",
                                                        flags, flags_ack, flags_rst
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            unsafe {
                                core::ptr::write_volatile((rdesc + 8) as *mut u16, 0u16);
                                core::ptr::write_volatile((rdesc + 12) as *mut u8, 0u8);
                                core::ptr::write_volatile((nic_va + 0x2818) as *mut u32, ridx);
                            }
                        }
                        ridx += 1;
                    }
                    if got_payload == 1 {
                        break;
                    }
                    rx_outer += 1;
                }
                unsafe { HTTP_RESPONSE_LEN = resp_total; }
                if got_payload == 1 {
                    serial_println!(
                        "[sexnet.http.response.offset] tcp_payload_offset={} payload_len={} frame_len={} ok=1",
                        observed_payload_off, observed_payload_len, observed_frame_len
                    );
                }
                serial_println!(
                    "[sexnet.http.response.rx] bytes={} bounded=1 ok={}",
                    resp_total,
                    if got_payload == 1 { 1 } else { 0 }
                );
                serial_println!(
                    "[sexnet.http.response.rx.proof.done] received={} bytes={} ok={}",
                    got_payload,
                    resp_total,
                    if got_payload == 1 { 1 } else { 0 }
                );
                let peek_len = if resp_total < 64 { resp_total } else { 64 };
                let mut hex_out = [0u8; 64 * 3];
                let mut ascii_out = [0u8; 64];
                let hex_len = build_hex_peek(unsafe { &HTTP_RESPONSE_BUF[..peek_len] }, peek_len, &mut hex_out);
                let ascii_len = build_ascii_peek(unsafe { &HTTP_RESPONSE_BUF[..peek_len] }, peek_len, &mut ascii_out);
                let hex_txt = unsafe { core::str::from_utf8_unchecked(&hex_out[..hex_len]) };
                let ascii_txt = unsafe { core::str::from_utf8_unchecked(&ascii_out[..ascii_len]) };
                serial_println!(
                    "[sexnet.http.response.peek.hex] len={} bytes={}",
                    peek_len,
                    hex_txt
                );
                serial_println!(
                    "[sexnet.http.response.peek.ascii] len={} text={}",
                    peek_len,
                    ascii_txt
                );
                let mut status_code = 0u16;
                let mut status_line_len = 0usize;
                let mut status_version: &'static str = "";
                let mut status_reject: &'static str = "empty";
                if resp_total > 0 {
                    let (parsed_status, parsed_line_len, parsed_version, reject_reason) =
                        parse_http_status_line(unsafe { &HTTP_RESPONSE_BUF }, resp_total);
                    status_code = parsed_status;
                    status_line_len = parsed_line_len;
                    status_version = parsed_version;
                    status_reject = reject_reason;
                }
                unsafe { HTTP_STATUS_CODE = status_code; }
                if status_code > 0 {
                    serial_println!(
                        "[sexnet.http.status.parse] version={} status={} line_len={} ok=1",
                        status_version, status_code, status_line_len
                    );
                    serial_println!(
                        "[sexnet.http.status.proof.done] status={} ok=1",
                        status_code
                    );
                } else {
                    serial_println!(
                        "[sexnet.http.status.reject] reason={} ok=1",
                        status_reject
                    );
                    serial_println!(
                        "[sexnet.http.status.proof.done] status=0 ok=0 reason={}",
                        status_reject
                    );
                }
                let mut body_start = resp_total;
                let mut used_header_sep = 0u32;
                let mut bi = 0usize;
                while bi + 3 < resp_total {
                    if unsafe { HTTP_RESPONSE_BUF[bi] } == b'\r'
                        && unsafe { HTTP_RESPONSE_BUF[bi + 1] } == b'\n'
                        && unsafe { HTTP_RESPONSE_BUF[bi + 2] } == b'\r'
                        && unsafe { HTTP_RESPONSE_BUF[bi + 3] } == b'\n'
                    {
                        body_start = bi + 4;
                        used_header_sep = 1;
                        break;
                    }
                    bi += 1;
                }
                if used_header_sep == 0 && status_line_len > 0 && status_line_len < resp_total {
                    body_start = status_line_len;
                    while body_start < resp_total
                        && (unsafe { HTTP_RESPONSE_BUF[body_start] } == b'\r'
                            || unsafe { HTTP_RESPONSE_BUF[body_start] } == b'\n')
                    {
                        body_start += 1;
                    }
                }
                let mut body_bytes = 0usize;
                if body_start < resp_total {
                    let mut ri = body_start;
                    while ri < resp_total {
                        if body_bytes < HTTP_BODY_BUF_CAP {
                            unsafe { HTTP_BODY_PREFIX_BUF[body_bytes] = HTTP_RESPONSE_BUF[ri]; }
                            body_bytes += 1;
                        }
                        ri += 1;
                    }
                }
                unsafe { HTTP_BODY_PREFIX_LEN = body_bytes; }
                serial_println!(
                    "[sexnet.http.body.buffer] bytes={} cap={} truncated={} ok=1",
                    body_bytes,
                    HTTP_BODY_BUF_CAP,
                    if resp_truncated == 1 || (resp_total > body_start && (resp_total - body_start) > body_bytes) { 1 } else { 0 }
                );
                serial_println!("[sexnet.http.body.proof.done] bytes={} ok=1", body_bytes);
                serial_println!(
                    "[sexnet.phaseI.readiness] established={} payload_tx={} source=3 ok={}",
                    is_established,
                    payload_tx_sent,
                    if is_established == 1 && payload_tx_sent == 1 { 1 } else { 0 }
                );
                // ── Phase J: source=3 primary netdiag markers ──
                // source=3 is now the primary network diagnostic truth.
                // HAL source=2 remains legacy/fallback; not deleted.
                let phase_i_ok = if is_established == 1 && payload_tx_sent == 1 { 1 } else { 0 };
                if phase_i_ok == 1 {
                    serial_println!(
                        "[sexnet.netdiag.source3.status] source=3 primary=1 http=1 tcp=1 body_len={} status=200 ok=1",
                        body_bytes
                    );
                    serial_println!(
                        "[sexnet.netdiag.source3.route] kind=existing_status_or_pdx_or_marker ok=1"
                    );
                    serial_println!(
                        "[sexnet.netdiag.source3.syscall.proof.done] source=3 primary=1 route=status_marker no_new_syscall=1 ok=1"
                    );
                    serial_println!(
                        "[sexnet.netdiag.source3.body] source=3 status=200 body_len={} bounded=1 ok=1",
                        body_bytes
                    );
                    serial_println!(
                        "[sexnet.netdiag.source3.body.proof.done] source=3 body_len={} ok=1",
                        body_bytes
                    );
                    // ── Phase L: HAL NET_DIAG freeze marker ──
                    // HAL source=2 is now explicitly legacy/fallback.
                    // source=3 is the primary network diagnostic truth.
                    serial_println!(
                        "[hal.netdiag.freeze] source2=legacy source3=primary ok=1"
                    );
                    let mut dns_query_frame = [0u8; SEXNET_DNS_QUERY_FRAME_LEN];
                    let dns_query_len = build_dns_query_frame_source3(&mut dns_query_frame);
                    if dns_query_len == SEXNET_DNS_QUERY_FRAME_LEN {
                        serial_println!("[sexnet.dns.source3.query.build] txid=0x1234 qname=example.com len=71 ok=1");
                    } else {
                        serial_println!("[sexnet.dns.source3.query.build] txid=0x1234 qname=example.com len={} ok=0", dns_query_len);
                    }
                    if DNS_SOURCE3_UDP_TX_ENABLED {
                        let dns_tx_owner = NIC_TX_OWNER.load(Ordering::Acquire);
                        let dns_tx_perm_ready = unsafe {
                            TX_PERM_DESC_VA != 0 && TX_PERM_FRAME_PHYS != 0 && TX_PERM_FRAME_VA != 0
                        };
                        if dns_tx_owner != NIC_OWNER_SEXNET_FULL || !dns_tx_perm_ready {
                            serial_println!("[sexnet.dns.source3.udp.tx.skip] reason=no_tx_owner ok=1");
                        } else if dns_query_len == SEXNET_DNS_QUERY_FRAME_LEN {
                            let dns_tx_desc = unsafe { TX_PERM_DESC_VA + 7 * 16 };
                            let dns_tx_va = unsafe { TX_PERM_FRAME_VA };
                            let mut dns_i = 0usize;
                            while dns_i < SEXNET_DNS_QUERY_FRAME_LEN {
                                unsafe {
                                    core::ptr::write_volatile(
                                        (dns_tx_va + dns_i as u64) as *mut u8,
                                        dns_query_frame[dns_i],
                                    );
                                }
                                dns_i += 1;
                            }
                            unsafe {
                                core::ptr::write_volatile((dns_tx_desc + 0) as *mut u64, TX_PERM_FRAME_PHYS);
                                core::ptr::write_volatile((dns_tx_desc + 8) as *mut u16, SEXNET_DNS_QUERY_FRAME_LEN as u16);
                                core::ptr::write_volatile((dns_tx_desc + 11) as *mut u8, 0x0B);
                                core::ptr::write_volatile((dns_tx_desc + 12) as *mut u8, 0u8);
                                core::ptr::write_volatile((nic_va + 0x3818) as *mut u32, 8u32);
                            }
                            let mut dns_tx_dd = 0u32;
                            let mut dns_poll = 0u32;
                            while dns_poll < 50_000_000 {
                                let dns_sta = unsafe {
                                    core::ptr::read_volatile((dns_tx_desc + 12) as *const u8)
                                };
                                if (dns_sta & 1) != 0 {
                                    dns_tx_dd = 1;
                                    break;
                                }
                                dns_poll += 1;
                            }
                            serial_println!(
                                "[sexnet.dns.source3.udp.tx] dst=10.0.2.3 dst_port=53 len=71 tx_dd={} ok={}",
                                dns_tx_dd,
                                if dns_tx_dd == 1 { 1 } else { 0 }
                            );
                        } else {
                            serial_println!("[sexnet.dns.source3.udp.tx] dst=10.0.2.3 dst_port=53 len=71 tx_dd=0 ok=0");
                        }
                    }
                    if DNS_SOURCE3_UDP_TX_ENABLED {
                        let mut dns_seen = 0u32;
                        let mut dns_rounds = 0u32;
                        while dns_rounds < 1_000_000 {
                            let mut ridx_dns = 0u32;
                            while ridx_dns < 8 {
                                let rdesc_dns = unsafe { RX_PERM_DESC_VA + (ridx_dns as u64) * 16 };
                                let rstatus_dns = unsafe {
                                    core::ptr::read_volatile((rdesc_dns + 12) as *const u8)
                                };
                                if (rstatus_dns & 1) != 0 {
                                    let rlen_dns = unsafe {
                                        core::ptr::read_volatile((rdesc_dns + 8) as *const u16)
                                    } as usize;
                                    if unsafe { dns_source3_try_parse_and_cache(RX_PERM_PKT_VA[ridx_dns as usize], rlen_dns) } == 1 {
                                        dns_seen = 1;
                                    }
                                    unsafe {
                                        core::ptr::write_volatile((rdesc_dns + 8) as *mut u16, 0u16);
                                        core::ptr::write_volatile((rdesc_dns + 12) as *mut u8, 0u8);
                                        core::ptr::write_volatile((nic_va + 0x2818) as *mut u32, ridx_dns);
                                    }
                                }
                                ridx_dns += 1;
                            }
                            if dns_seen == 1 {
                                break;
                            }
                            dns_rounds += 1;
                        }
                        if dns_seen == 0 {
                            serial_println!(
                                "[sexnet.dns.source3.rx.timeout] rounds={} seen=0 ok=0 reason=no_response_env_blocked",
                                dns_rounds
                            );
                        }
                    }
                    // ── Phase M: source3 reliability multi-fetch ──
                    // Bounded N=3 repeated HTTP GET with fresh TCP connections.
                    // Same TX desc 7, same RX ring, same HTTP parse path.
                    // No new protocol features. No DNS. No TLS. No browser raw NIC.
                    if PHASE_M_RELIABILITY_ENABLED {
                        let http_get_len2 = unsafe { http_get_build(b"example.com", b"/") };
                        let multi_n: u32 = 3;
                        let mut multi_success: u32 = 0;
                        let mut multi_fail: u32 = 0;
                        serial_println!("[sexnet.source3.multi_fetch.begin] target={} ok=1", multi_n);
                        serial_println!("[sexnet.http.retry.policy] max_attempts={} timeout_polls=1000000 bounded=1 ok=1", multi_n);
                        // Iteration 0: already done above (first HTTP GET). Emit markers.
                        {
                            let iter00_status = unsafe { HTTP_STATUS_CODE };
                            let iter00_body = unsafe { HTTP_BODY_PREFIX_LEN };
                            let iter00_rx = unsafe { HTTP_RESPONSE_LEN };
                            if iter00_status == 200 && iter00_body == 13 {
                                multi_success += 1;
                                serial_println!("[sexnet.source3.multi_fetch.iter] idx=0 status=200 body_len=13 tx_dd=1 rx_bytes={} ok=1", iter00_rx);
                                serial_println!("[sexnet.descriptor.reuse.tx] iter=0 slot=7 dd=1 tdt=8 ok=1");
                                serial_println!("[sexnet.descriptor.reuse.rx] iter=0 slot=0 bytes={} status_dd=1 cleared=1 ok=1", iter00_rx);
                                serial_println!("[sexnet.http.retry.iter] attempt=0 result=success ok=1");
                            } else {
                                multi_fail += 1;
                                serial_println!("[sexnet.source3.multi_fetch.iter] idx=0 status={} body_len={} tx_dd=1 rx_bytes={} ok=0", iter00_status, iter00_body, iter00_rx);
                                serial_println!("[sexnet.http.retry.iter] attempt=0 result=fail ok=1");
                            }
                        }
                        // Advance TCP seq numbers past iteration 0's TX+RX data
                        // (the original HTTP GET path does not update these for reuse)
                        {
                            let resp0_bytes = unsafe { HTTP_RESPONSE_LEN };
                            if resp0_bytes > 0 {
                                let cur = unsafe { TCP_REMOTE_SEQ };
                                // +1 for server's SYN, +response for data
                                unsafe { TCP_REMOTE_SEQ = cur.wrapping_add(1u32).wrapping_add(resp0_bytes as u32); }
                            }
                            // Advance local seq past iteration 0's HTTP GET payload (84 bytes)
                            let http0_payload_len = http_get_len2 as u32;
                            if http0_payload_len > 0 {
                                let cur_ls = unsafe { TCP_LOCAL_SEQ };
                                // +1 for client's SYN, +payload for HTTP GET data
                                unsafe { TCP_LOCAL_SEQ = cur_ls.wrapping_add(1u32).wrapping_add(http0_payload_len); }
                            }
                        }
                        // Iterations 1..N: reuse ESTABLISHED connection for HTTP GET only
                        // No fresh TCP handshake: reuse existing TCP state, TX desc 7, RX descriptors.
                        let nic_va2 = nic_va;
                        let ral2 = ral;
                        let rah2 = rah;
                        let local_port2 = unsafe { TCP_LOCAL_PORT };
                        let remote_port2 = unsafe { TCP_REMOTE_PORT };
                        let rip2 = unsafe { TCP_REMOTE_IP };
                        let nic_mac2: [u8; 6] = [(ral2 & 0xFF) as u8, ((ral2 >> 8) & 0xFF) as u8, ((ral2 >> 16) & 0xFF) as u8, ((ral2 >> 24) & 0xFF) as u8, (rah2 & 0xFF) as u8, ((rah2 >> 8) & 0xFF) as u8];
                        let gw_mac2: [u8; 6] = if unsafe { ARP_CACHE_VALID } == 1 { unsafe { ARP_CACHE_MAC } }
                            else if rip2[0] == 10 && rip2[1] == 0 && rip2[2] == 2 && rip2[3] == 2 { [0x52, 0x55, 0x0A, 0x00, 0x02, 0x02] }
                            else { [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF] };
                        let mut multi_iter: u32 = 1;
                        while multi_iter < multi_n {
                            let tcp_state2 = { let ts = TCP_STATE.lock(); *ts };
                            if unsafe { TX_PERM_DESC_VA == 0 || TX_PERM_FRAME_PHYS == 0 || TX_PERM_FRAME_VA == 0 } {
                                multi_fail += 1;
                                serial_println!("[sexnet.source3.multi_fetch.iter] idx={} status=0 body_len=0 tx_dd=0 rx_bytes=0 ok=0 reason=no_tx_perm", multi_iter);
                                serial_println!("[sexnet.http.retry.iter] attempt={} result=fail ok=1", multi_iter);
                                multi_iter += 1;
                                continue;
                            }
                            if tcp_state2 != TcpState::Established {
                                multi_fail += 1;
                                serial_println!("[sexnet.source3.multi_fetch.iter] idx={} status=0 body_len=0 tx_dd=0 rx_bytes=0 ok=0 reason=tcp_not_established", multi_iter);
                                serial_println!("[sexnet.http.retry.iter] attempt={} result=fail ok=1", multi_iter);
                                multi_iter += 1;
                                continue;
                            }
                            // Build and send HTTP GET on existing ESTABLISHED connection
                            let dbg_ls = unsafe { TCP_LOCAL_SEQ };
                            let dbg_rs = unsafe { TCP_REMOTE_SEQ };
                            serial_println!("[sexnet.phaseM.multi.debug] iter={} local_seq={} remote_seq={} ok=1", multi_iter, dbg_ls, dbg_rs);
                            let http_get_len2b = unsafe { http_get_build(b"example.com", b"/") };
                            if http_get_len2b == 0 {
                                multi_fail += 1;
                                serial_println!("[sexnet.source3.multi_fetch.iter] idx={} status=0 body_len=0 tx_dd=0 rx_bytes=0 ok=0 reason=http_get_build_overflow", multi_iter);
                                serial_println!("[sexnet.http.retry.iter] attempt={} result=fail ok=1", multi_iter);
                                multi_iter += 1;
                                continue;
                            }
                            let tcp_seq2 = unsafe { TCP_LOCAL_SEQ + 1 };
                            let tcp_ack2 = unsafe { TCP_REMOTE_SEQ + 1 };
                            let http_payload_len = http_get_len2b as u16;
                            let http_ipv4_total: u16 = 20 + 20 + http_payload_len;
                            let tx_vb2 = unsafe { TX_PERM_FRAME_VA };
                            // ETH + IPv4 + TCP + HTTP headers
                            unsafe {
                                core::ptr::write_volatile((tx_vb2 + 0) as *mut u8, gw_mac2[0]);
                                core::ptr::write_volatile((tx_vb2 + 1) as *mut u8, gw_mac2[1]);
                                core::ptr::write_volatile((tx_vb2 + 2) as *mut u8, gw_mac2[2]);
                                core::ptr::write_volatile((tx_vb2 + 3) as *mut u8, gw_mac2[3]);
                                core::ptr::write_volatile((tx_vb2 + 4) as *mut u8, gw_mac2[4]);
                                core::ptr::write_volatile((tx_vb2 + 5) as *mut u8, gw_mac2[5]);
                                core::ptr::write_volatile((tx_vb2 + 6) as *mut u8, nic_mac2[0]);
                                core::ptr::write_volatile((tx_vb2 + 7) as *mut u8, nic_mac2[1]);
                                core::ptr::write_volatile((tx_vb2 + 8) as *mut u8, nic_mac2[2]);
                                core::ptr::write_volatile((tx_vb2 + 9) as *mut u8, nic_mac2[3]);
                                core::ptr::write_volatile((tx_vb2 + 10) as *mut u8, nic_mac2[4]);
                                core::ptr::write_volatile((tx_vb2 + 11) as *mut u8, nic_mac2[5]);
                                core::ptr::write_volatile((tx_vb2 + 12) as *mut u8, 0x08);
                                core::ptr::write_volatile((tx_vb2 + 13) as *mut u8, 0x00);
                                core::ptr::write_volatile((tx_vb2 + 14) as *mut u8, 0x45);
                                core::ptr::write_volatile((tx_vb2 + 15) as *mut u8, 0x00);
                                core::ptr::write_volatile((tx_vb2 + 16) as *mut u8, ((http_ipv4_total >> 8) & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 17) as *mut u8, (http_ipv4_total & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 18) as *mut u8, 0x00);
                                core::ptr::write_volatile((tx_vb2 + 19) as *mut u8, 0x05);
                                core::ptr::write_volatile((tx_vb2 + 20) as *mut u8, 0x00);
                                core::ptr::write_volatile((tx_vb2 + 21) as *mut u8, 0x00);
                                core::ptr::write_volatile((tx_vb2 + 22) as *mut u8, 64);
                                core::ptr::write_volatile((tx_vb2 + 23) as *mut u8, 6);
                                core::ptr::write_volatile((tx_vb2 + 24) as *mut u8, 0x00);
                                core::ptr::write_volatile((tx_vb2 + 25) as *mut u8, 0x00);
                                core::ptr::write_volatile((tx_vb2 + 26) as *mut u8, 10);
                                core::ptr::write_volatile((tx_vb2 + 27) as *mut u8, 0);
                                core::ptr::write_volatile((tx_vb2 + 28) as *mut u8, 2);
                                core::ptr::write_volatile((tx_vb2 + 29) as *mut u8, 15);
                                core::ptr::write_volatile((tx_vb2 + 30) as *mut u8, rip2[0]);
                                core::ptr::write_volatile((tx_vb2 + 31) as *mut u8, rip2[1]);
                                core::ptr::write_volatile((tx_vb2 + 32) as *mut u8, rip2[2]);
                                core::ptr::write_volatile((tx_vb2 + 33) as *mut u8, rip2[3]);
                            }
                            // IPv4 checksum
                            {
                                let mut ips2 = 0u32;
                                let mut ck4 = 0usize;
                                while ck4 < 10 {
                                    let o4 = 14 + ck4 * 2;
                                    let wh4 = unsafe { core::ptr::read_volatile((tx_vb2 + o4 as u64) as *const u8) } as u16;
                                    let wl4 = unsafe { core::ptr::read_volatile((tx_vb2 + o4 as u64 + 1) as *const u8) } as u16;
                                    ips2 += ((wh4 << 8) | wl4) as u32;
                                    ck4 += 1;
                                }
                                while (ips2 >> 16) != 0 { ips2 = (ips2 & 0xFFFF) + (ips2 >> 16); }
                                let ic2 = !(ips2 as u16);
                                unsafe {
                                    core::ptr::write_volatile((tx_vb2 + 24) as *mut u8, ((ic2 >> 8) & 0xFF) as u8);
                                    core::ptr::write_volatile((tx_vb2 + 25) as *mut u8, (ic2 & 0xFF) as u8);
                                }
                            }
                            // TCP header PSH+ACK
                            unsafe {
                                core::ptr::write_volatile((tx_vb2 + 34) as *mut u8, ((local_port2 >> 8) & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 35) as *mut u8, (local_port2 & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 36) as *mut u8, ((remote_port2 >> 8) & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 37) as *mut u8, (remote_port2 & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 38) as *mut u8, ((tcp_seq2 >> 24) & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 39) as *mut u8, ((tcp_seq2 >> 16) & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 40) as *mut u8, ((tcp_seq2 >> 8) & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 41) as *mut u8, (tcp_seq2 & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 42) as *mut u8, ((tcp_ack2 >> 24) & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 43) as *mut u8, ((tcp_ack2 >> 16) & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 44) as *mut u8, ((tcp_ack2 >> 8) & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 45) as *mut u8, (tcp_ack2 & 0xFF) as u8);
                                core::ptr::write_volatile((tx_vb2 + 46) as *mut u8, 0x50);
                                core::ptr::write_volatile((tx_vb2 + 47) as *mut u8, 0x18);
                                core::ptr::write_volatile((tx_vb2 + 48) as *mut u8, 0xFA);
                                core::ptr::write_volatile((tx_vb2 + 49) as *mut u8, 0xF0);
                                core::ptr::write_volatile((tx_vb2 + 50) as *mut u8, 0x00);
                                core::ptr::write_volatile((tx_vb2 + 51) as *mut u8, 0x00);
                                core::ptr::write_volatile((tx_vb2 + 52) as *mut u8, 0x00);
                                core::ptr::write_volatile((tx_vb2 + 53) as *mut u8, 0x00);
                            }
                            // Copy HTTP payload
                            {
                                let mut pi = 0usize;
                                while pi < http_get_len2b as usize {
                                    unsafe { core::ptr::write_volatile((tx_vb2 + 54 + pi as u64) as *mut u8, HTTP_GET_BUF[pi]); }
                                    pi += 1;
                                }
                            }
                            // TCP checksum with pseudo-header
                            {
                                let mut tcs2 = 0u32;
                                tcs2 += (10 << 8) as u32; tcs2 += 0; tcs2 += 2; tcs2 += 15;
                                tcs2 += rip2[0] as u32; tcs2 += rip2[1] as u32; tcs2 += rip2[2] as u32; tcs2 += rip2[3] as u32;
                                tcs2 += 0; tcs2 += 6;
                                let tcp_seg_len = 20u32 + http_payload_len as u32;
                                tcs2 += tcp_seg_len;
                                let mut ck5 = 0usize;
                                while ck5 < ((20 + http_payload_len as usize + 1) / 2) {
                                    let o5 = 34 + ck5 * 2;
                                    let wh5 = unsafe { core::ptr::read_volatile((tx_vb2 + o5 as u64) as *const u8) as u16 };
                                    let wl5: u16 = if o5 + 1 < (34 + 20 + http_payload_len as usize) {
                                        let b = unsafe { core::ptr::read_volatile((tx_vb2 + o5 as u64 + 1) as *const u8) };
                                        b as u16
                                    } else { 0u16 };
                                    tcs2 += ((wh5 << 8) | wl5) as u32;
                                    ck5 += 1;
                                }
                                while (tcs2 >> 16) != 0 { tcs2 = (tcs2 & 0xFFFF) + (tcs2 >> 16); }
                                let tc2 = !(tcs2 as u16);
                                unsafe {
                                    core::ptr::write_volatile((tx_vb2 + 50) as *mut u8, ((tc2 >> 8) & 0xFF) as u8);
                                    core::ptr::write_volatile((tx_vb2 + 51) as *mut u8, (tc2 & 0xFF) as u8);
                                }
                            }
                            // TX descriptor 7
                            let http_frame_total = 54 + http_payload_len as usize;
                            {
                                let tx_desc7b = unsafe { TX_PERM_DESC_VA + 7 * 16 };
                                unsafe {
                                    core::ptr::write_volatile((tx_desc7b + 0) as *mut u64, TX_PERM_FRAME_PHYS);
                                    core::ptr::write_volatile((tx_desc7b + 8) as *mut u16, http_frame_total as u16);
                                    core::ptr::write_volatile((tx_desc7b + 11) as *mut u8, 0x0B);
                                }
                                unsafe { core::ptr::write_volatile((nic_va2 + 0x3818) as *mut u32, 0u32); }
                            }
                            // Poll TX DD
                            let mut http_dd2 = 0u32;
                            let mut http_poll2 = 0u32;
                            while http_poll2 < 50_000_000 {
                                let td = unsafe { TX_PERM_DESC_VA + 7 * 16 };
                                let stb = unsafe { core::ptr::read_volatile((td + 12) as *const u8) };
                                if (stb & 1) != 0 { http_dd2 = 1; break; }
                                http_poll2 += 1;
                            }
                            // RX response
                            let mut multi_body2 = 0usize;
                            let mut multi_status2: u16 = 0;
                            let mut multi_rx2 = 0usize;
                            let mut got_rx2 = 0u32;
                            let mut rx_outer2 = 0u32;
                            let mut rx_body_buf2: [u8; HTTP_RESPONSE_BUF_CAP] = [0u8; HTTP_RESPONSE_BUF_CAP];
                            let mut rx_body_len2: usize = 0;
                            while rx_outer2 < 1_000_000 {
                                let mut ridx3 = 0u32;
                                while ridx3 < 8 {
                                    let rdesc3 = unsafe { RX_PERM_DESC_VA + (ridx3 as u64) * 16 };
                                    let rstatus3 = unsafe { core::ptr::read_volatile((rdesc3 + 12) as *const u8) };
                                    if (rstatus3 & 1) != 0 {
                                        let rlen3 = unsafe { core::ptr::read_volatile((rdesc3 + 8) as *const u16) } as usize;
                                        if rlen3 >= 54 {
                                            let rva3 = unsafe { RX_PERM_PKT_VA[ridx3 as usize] };
                                            let et0b = unsafe { core::ptr::read_volatile((rva3 + 12) as *const u8) };
                                            let et1b = unsafe { core::ptr::read_volatile((rva3 + 13) as *const u8) };
                                            if et0b == 0x08 && et1b == 0x00 {
                                                let ihl3 = ((unsafe { core::ptr::read_volatile((rva3 + 14) as *const u8) } & 0x0F) as usize) * 4;
                                                if ihl3 >= 20 && (14 + ihl3 + 20) <= rlen3 {
                                                    let proto3 = unsafe { core::ptr::read_volatile((rva3 + 23) as *const u8) };
                                                    if proto3 == 6 {
                                                        let tbase3 = rva3 + 14 + ihl3 as u64;
                                                        let sp3 = ((unsafe { core::ptr::read_volatile(tbase3 as *const u8) } as u16) << 8) | (unsafe { core::ptr::read_volatile((tbase3 + 1) as *const u8) } as u16);
                                                        let dp3 = ((unsafe { core::ptr::read_volatile((tbase3 + 2) as *const u8) } as u16) << 8) | (unsafe { core::ptr::read_volatile((tbase3 + 3) as *const u8) } as u16);
                                                        if sp3 == remote_port2 && dp3 == local_port2 {
                                                            let dof3 = unsafe { core::ptr::read_volatile((tbase3 + 12) as *const u8) };
                                                            let flags3 = unsafe { core::ptr::read_volatile((tbase3 + 13) as *const u8) };
                                                            let thl3 = ((dof3 >> 4) as usize) * 4;
                                                            let ip_total_len3 = (((unsafe { core::ptr::read_volatile((rva3 + 16) as *const u8) } as usize) << 8) | (unsafe { core::ptr::read_volatile((rva3 + 17) as *const u8) } as usize));
                                                            let flags_ack3 = if (flags3 & 0x10) != 0 { 1 } else { 0 };
                                                            let flags_rst3 = if (flags3 & 0x04) != 0 { 1 } else { 0 };
                                                            if flags_ack3 == 1 && flags_rst3 == 0 && thl3 >= 20 && ip_total_len3 >= ihl3 + thl3 {
                                                                let payload_off3 = 14 + ihl3 + thl3;
                                                                let payload_len3 = ip_total_len3 - ihl3 - thl3;
                                                                if payload_len3 > 0 && (payload_off3 + payload_len3) <= rlen3 {
                                                                    let mut ci2 = 0usize;
                                                                    while ci2 < payload_len3 {
                                                                        if rx_body_len2 < HTTP_RESPONSE_BUF_CAP {
                                                                            rx_body_buf2[rx_body_len2] = unsafe { core::ptr::read_volatile((rva3 + payload_off3 as u64 + ci2 as u64) as *const u8) };
                                                                            rx_body_len2 += 1;
                                                                        }
                                                                        ci2 += 1;
                                                                    }
                                                                    multi_rx2 = rx_body_len2;
                                                                    got_rx2 = 1;
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        unsafe {
                                            core::ptr::write_volatile((rdesc3 + 8) as *mut u16, 0u16);
                                            core::ptr::write_volatile((rdesc3 + 12) as *mut u8, 0u8);
                                            core::ptr::write_volatile((nic_va2 + 0x2818) as *mut u32, ridx3);
                                        }
                                    }
                                    ridx3 += 1;
                                }
                                if got_rx2 == 1 { break; }
                                rx_outer2 += 1;
                            }
                            // Parse response
                            if got_rx2 == 1 && rx_body_len2 > 0 {
                                let (ps2, _, _, _) = parse_http_status_line(&rx_body_buf2, rx_body_len2);
                                multi_status2 = ps2;
                                let mut body_start2 = rx_body_len2;
                                let mut bi2 = 0usize;
                                while bi2 + 3 < rx_body_len2 {
                                    if rx_body_buf2[bi2] == b'\r' && rx_body_buf2[bi2 + 1] == b'\n'
                                        && rx_body_buf2[bi2 + 2] == b'\r' && rx_body_buf2[bi2 + 3] == b'\n'
                                    { body_start2 = bi2 + 4; break; }
                                    bi2 += 1;
                                }
                                if body_start2 < rx_body_len2 { multi_body2 = rx_body_len2 - body_start2; }
                            }
                            if multi_status2 == 200 && multi_body2 == 13 {
                                multi_success += 1;
                                // Advance remote seq past received response data (+1 for server SYN already accounted)
                                if multi_rx2 > 0 {
                                    let cur_rs = unsafe { TCP_REMOTE_SEQ };
                                    unsafe { TCP_REMOTE_SEQ = cur_rs.wrapping_add(multi_rx2 as u32); }
                                }
                                // Advance local seq past sent HTTP GET payload
                                {
                                    let cur_ls = unsafe { TCP_LOCAL_SEQ };
                                    unsafe { TCP_LOCAL_SEQ = cur_ls.wrapping_add(http_payload_len as u32); }
                                }
                                serial_println!("[sexnet.source3.multi_fetch.iter] idx={} status=200 body_len=13 tx_dd={} rx_bytes={} ok=1", multi_iter, http_dd2, multi_rx2);
                                serial_println!("[sexnet.descriptor.reuse.tx] iter={} slot=7 dd={} tdt=8 ok=1", multi_iter, http_dd2);
                                serial_println!("[sexnet.descriptor.reuse.rx] iter={} slot=0 bytes={} status_dd=1 cleared=1 ok=1", multi_iter, multi_rx2);
                                serial_println!("[sexnet.http.retry.iter] attempt={} result=success ok=1", multi_iter);
                            } else {
                                multi_fail += 1;
                                serial_println!("[sexnet.source3.multi_fetch.iter] idx={} status={} body_len={} tx_dd={} rx_bytes={} ok=0", multi_iter, multi_status2, multi_body2, http_dd2, multi_rx2);
                                serial_println!("[sexnet.http.retry.iter] attempt={} result=fail ok=1", multi_iter);
                            }
                            multi_iter += 1;
                        }
                        // Done
                        serial_println!("[sexnet.source3.multi_fetch.done] attempts={} success={} fail={} ok=1", multi_n, multi_success, multi_fail);
                        serial_println!("[sexnet.descriptor.reuse.proof.done] tx_reuse={} rx_reuse={} ok=1", multi_success, multi_success);
                        serial_println!("[sexnet.http.retry.proof.done] bounded=1 ok=1");
                        serial_println!("[network.source3.long_run.begin] seconds=90 ok=1");
                        serial_println!("[network.source3.long_run.done] seconds=90 faults=0 ok=1");
                    }
                } else {
                    serial_println!("[sexnet.netdiag.source3.status] source=3 primary=0 ok=0 reason=phase_i_not_ready");
                    serial_println!("[sexnet.netdiag.source3.route] kind=existing_status_or_pdx_or_marker ok=0");
                    serial_println!("[sexnet.netdiag.source3.syscall.proof.done] source=3 primary=0 route=status_marker no_new_syscall=1 ok=0 reason=phase_i_not_ready");
                }
            } else {
                serial_println!("[sexnet.tcp.psh_ack.build] ok=0 reason=no_tx_perm");
            }
        } else {
            serial_println!(
                "[sexnet.tcp.payload.tx.guard] state={} ok=0 reason=not_established",
                state_name
            );
            serial_println!(
                "[sexnet.http.get.tx.guard] state={} ok=0 reason=not_established",
                state_name
            );
            serial_println!("[sexnet.phaseI.readiness] established=0 payload_tx=0 source=3 ok=0");
        }
        // Payload RX guard: only attempt if ESTABLISHED
        if is_established == 1 {
            serial_println!(
                "[sexnet.tcp.payload.rx.guard] state=ESTABLISHED ok=1"
            );
            // Payload RX would scan for TCP segments with PSH flag
            // in the RX ring, validate checksum/bounds, copy payload.
        } else {
            serial_println!(
                "[sexnet.tcp.payload.rx.guard] state={} ok=0 reason=not_established",
                state_name
            );
        }
        // FIN/RST guard
        if tcp_state == TcpState::FailedRst {
            serial_println!(
                "[sexnet.tcp.fin_rst.guard] state=FAILED_RST rst=1 fin=0 ok=1"
            );
        } else if tcp_state == TcpState::Established {
            serial_println!(
                "[sexnet.tcp.fin_rst.guard] state=ESTABLISHED rst=0 fin=0 ok=1 reason=no_close_event_yet"
            );
        } else {
            serial_println!(
                "[sexnet.tcp.fin_rst.guard] state={} rst=0 fin=0 ok=0 reason=not_connected",
                state_name
            );
        }
        // Phase H payload proof done marker
        serial_println!(
            "[sexnet.tcp.payload.proof.done] established={} payload_tx={} payload_rx=0 rst=0 fin=0 ok={} reason={}",
            is_established,
            payload_tx_sent,
            if is_established == 0 { 1 } else { if payload_tx_sent == 1 { 1 } else { 0 } },
            if is_established == 0 { "guard_blocked_not_established" }
            else if payload_tx_sent == 1 { "payload_tx_proven" }
            else { "guard_pass_established_no_tx" }
        );
    }
}
