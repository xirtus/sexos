// SPDX-License-Identifier: GPL-3.0-only
//! W23-L3: Standalone Storage, Network & X9 Fabric Microbenchmark Suite.
//!
//! Host-runnable with:
//! `rustc -O --edition=2021 --test -D warnings tests/bench_storage_and_net.rs -o /tmp/bench_st_net && /tmp/bench_st_net --nocapture`

#[allow(dead_code)]
#[path = "../servers/sexfiles/src/io_pipeline.rs"]
mod io_pipeline;

#[allow(dead_code)]
#[path = "../servers/sexnet/src/net_pipeline.rs"]
mod net_pipeline;

#[allow(dead_code)]
#[path = "../apps/tether/src/fabric_session.rs"]
mod fabric_session;

use std::hint::black_box;
use std::time::Instant;

use fabric_session::{
    FabricCapabilities, FabricEvent, FabricSessionConfig, SessionState, X9FabricSession,
};
use io_pipeline::quota_guard::QuotaLimits;
use io_pipeline::{SexFilesIoPipeline, DEFAULT_BLOCK_SIZE};
use net_pipeline::qos_shaper::{PacketMeta, DSCP_BE, DSCP_EF, PROTO_TCP, PROTO_UDP};
use net_pipeline::wireguard_fast::{
    AllowedIp, SessionKeypair, WgEndpoint, WgIpAddr, WgPeer, WG_KEY_LEN,
};
use net_pipeline::{EgressFrame, SexNetPipeline};

// ============================================================================
// Benchmark 1: SexFiles LZ4-lite + ChaCha20-Poly1305 AEAD + ExtentBTree Pipeline
// ============================================================================

fn build_structured_extent(seed: usize) -> Vec<u8> {
    let mut buf = Vec::with_capacity(DEFAULT_BLOCK_SIZE);
    let tag_lo = (seed & 0xFF) as u8;
    let tag_hi = ((seed >> 8) & 0xFF) as u8;
    // Realistic structured log/JSON-like repeating records with per-extent variation.
    let template = b"{\"svc\":\"sexfiles\",\"op\":\"extent_io\",\"status\":\"ok\",\"ver\":23,\"pad\":\"AAAA\"}";
    let mut idx = 0usize;
    while buf.len() < DEFAULT_BLOCK_SIZE {
        let remaining = DEFAULT_BLOCK_SIZE - buf.len();
        let take = remaining.min(template.len());
        buf.extend_from_slice(&template[..take]);
        if idx % 4 == 0 && buf.len() >= 4 {
            let len = buf.len();
            buf[len - 2] = tag_lo.wrapping_add(idx as u8);
            buf[len - 1] = tag_hi.wrapping_add((idx >> 2) as u8);
        }
        idx += 1;
    }
    buf
}

#[test]
fn bench_sexfiles_lz4_chacha20_pipeline() {
    const EXTENT_COUNT: usize = 2_000;
    const TOTAL_LOGICAL_BYTES: usize = EXTENT_COUNT * DEFAULT_BLOCK_SIZE; // 8,192,000 bytes (~8 MiB)

    let key = [
        0x42, 0x19, 0xa7, 0x5c, 0x8e, 0x31, 0xd4, 0x0f,
        0x77, 0xb2, 0x63, 0xe8, 0x11, 0x9a, 0x4d, 0xc0,
        0x55, 0x28, 0xf1, 0x83, 0x0a, 0x6e, 0xbc, 0x37,
        0xd9, 0x44, 0x71, 0x2f, 0x95, 0x08, 0xe3, 0x6b,
    ];

    let mut pipe = SexFilesIoPipeline::with_default_config(key);
    let limits = QuotaLimits {
        soft_bytes: 64 * 1024 * 1024,
        hard_bytes: 128 * 1024 * 1024,
        max_inodes: 1024,
        max_iops_burst: 10_000,
    };
    pipe.register_principal(1, limits, 0)
        .expect("register benchmark principal");

    // Pre-build a pool of 64 distinct 4 KiB extents outside the timed section.
    let pool: Vec<Vec<u8>> = (0..64).map(build_structured_extent).collect();

    // --- Full Write Path: Quota reserve -> LZ4-lite compress -> ChaCha20-Poly1305 seal -> B+Tree insert -> Quota commit ---
    let mut total_stored_bytes: u64 = 0;
    let write_start = Instant::now();
    for i in 0..EXTENT_COUNT {
        let plaintext = &pool[i & 63];
        let outcome = pipe
            .write_extent(1, 100, i as u64, plaintext, (i as u64) / 4)
            .expect("write_extent");
        total_stored_bytes += outcome.stored_bytes as u64;
        black_box(outcome.physical_block);
    }
    let write_elapsed = write_start.elapsed();

    // --- Full Read Path: B+Tree lookup -> ChaCha20-Poly1305 AEAD open -> LZ4-lite decompress -> Readahead update ---
    let mut checksum: u64 = 0;
    let read_start = Instant::now();
    for i in 0..EXTENT_COUNT {
        let outcome = pipe.read_extent(100, i as u64).expect("read_extent");
        debug_assert_eq!(outcome.data.len(), DEFAULT_BLOCK_SIZE);
        checksum = checksum.wrapping_add(outcome.data[0] as u64);
        checksum = checksum.wrapping_add(outcome.data[DEFAULT_BLOCK_SIZE - 1] as u64);
        black_box(&outcome.data);
    }
    let read_elapsed = read_start.elapsed();
    black_box(checksum);

    // Spot-check bit-exact integrity on boundary extents.
    assert_eq!(pipe.read_extent(100, 0).unwrap().data, pool[0]);
    assert_eq!(
        pipe.read_extent(100, (EXTENT_COUNT - 1) as u64).unwrap().data,
        pool[(EXTENT_COUNT - 1) & 63]
    );

    let stats = pipe.stats();
    assert_eq!(stats.writes, EXTENT_COUNT as u64);
    assert_eq!(stats.aead_verified, (EXTENT_COUNT + 2) as u64);
    assert_eq!(stats.aead_failures, 0);
    assert_eq!(stats.quota_denials, 0);

    let total_mb = (TOTAL_LOGICAL_BYTES as f64) / 1_000_000.0;
    let total_mib = (TOTAL_LOGICAL_BYTES as f64) / (1024.0 * 1024.0);
    let write_secs = write_elapsed.as_secs_f64();
    let read_secs = read_elapsed.as_secs_f64();
    let write_mb_s = total_mb / write_secs;
    let read_mb_s = total_mb / read_secs;
    let write_mib_s = total_mib / write_secs;
    let read_mib_s = total_mib / read_secs;
    let comp_ratio = (TOTAL_LOGICAL_BYTES as f64) / (total_stored_bytes as f64);

    println!(
        "\n[BENCH 1] SexFilesIoPipeline (2,000 x 4 KiB = {} bytes / {:.2} MiB):",
        TOTAL_LOGICAL_BYTES, total_mib
    );
    println!(
        "  Write (LZ4 + ChaCha20-Poly1305 + B+Tree): {:.2} MB/s ({:.2} MiB/s) in {:.3} ms",
        write_mb_s,
        write_mib_s,
        write_secs * 1_000.0
    );
    println!(
        "  Read  (B+Tree + AEAD open + LZ4 decomp):  {:.2} MB/s ({:.2} MiB/s) in {:.3} ms",
        read_mb_s,
        read_mib_s,
        read_secs * 1_000.0
    );
    println!(
        "  Compression ratio: {:.2}x ({} logical -> {} stored bytes, saved {} bytes)",
        comp_ratio, TOTAL_LOGICAL_BYTES, total_stored_bytes, stats.compressed_bytes_saved
    );
}

// ============================================================================
// Benchmark 2: SexNet QoS Classify/Shape + WireGuard AllowedIPs LPM + ReplayWindow
// ============================================================================

fn sample_wg_key(seed: u8) -> [u8; WG_KEY_LEN] {
    let mut k = [0u8; WG_KEY_LEN];
    for (i, b) in k.iter_mut().enumerate() {
        *b = seed.wrapping_add(i as u8);
    }
    k
}

fn add_bench_peer(
    pipe: &mut SexNetPipeline,
    peer_id: u32,
    cidr_ip: WgIpAddr,
    prefix_len: u8,
    index: u32,
) {
    let ep = WgEndpoint {
        addr: WgIpAddr::v4(198, 51, 100, (10 + peer_id) as u8),
        port: 51820,
    };
    let mut peer = WgPeer::new(peer_id, sample_wg_key(peer_id as u8), Some(ep), 25_000);
    peer.add_allowed_ip(AllowedIp::new(cidr_ip, prefix_len).expect("allowed ip"))
        .expect("add allowed ip");
    // Use identical local_index and remote_index so egress Type-4 packets loop
    // directly into ingress ReplayWindow + reverse-path AllowedIPs validation.
    peer.keys.install_initiator(SessionKeypair::new(
        index,
        index,
        sample_wg_key(10 + peer_id as u8),
        sample_wg_key(20 + peer_id as u8),
        0,
        true,
    ));
    pipe.add_wg_peer(peer).expect("add wg peer");
}

#[test]
fn bench_sexnet_wg_qos_pipeline() {
    const TOTAL_PACKETS: usize = 100_000;
    const BATCH_SIZE: usize = 4;

    let mut pipe = SexNetPipeline::new(0, 0, 0);
    // Overlapping prefixes to exercise longest-prefix match (LPM) across 4 peers:
    //   Peer 1: 10.0.0.0/8
    //   Peer 2: 10.42.0.0/16
    //   Peer 3: 10.42.7.0/24
    //   Peer 4: 172.16.0.0/12
    add_bench_peer(&mut pipe, 1, WgIpAddr::v4(10, 0, 0, 0), 8, 1001);
    add_bench_peer(&mut pipe, 2, WgIpAddr::v4(10, 42, 0, 0), 16, 1002);
    add_bench_peer(&mut pipe, 3, WgIpAddr::v4(10, 42, 7, 0), 24, 1003);
    add_bench_peer(&mut pipe, 4, WgIpAddr::v4(172, 16, 0, 0), 12, 1004);

    let dsts = [
        WgIpAddr::v4(10, 42, 7, 5),   // LPM -> Peer 3 (/24)
        WgIpAddr::v4(10, 42, 9, 12),  // LPM -> Peer 2 (/16)
        WgIpAddr::v4(10, 1, 2, 3),    // LPM -> Peer 1 (/8)
        WgIpAddr::v4(172, 20, 4, 8),  // LPM -> Peer 4 (/12)
    ];

    let metas = [
        PacketMeta {
            dscp: DSCP_EF,
            protocol: PROTO_UDP,
            src_port: 50000,
            dst_port: 16384,
            len: 64,
            is_x9: false,
        },
        PacketMeta {
            dscp: DSCP_BE,
            protocol: PROTO_TCP,
            src_port: 50001,
            dst_port: 22,
            len: 64,
            is_x9: true,
        },
        PacketMeta {
            dscp: DSCP_BE,
            protocol: PROTO_TCP,
            src_port: 50002,
            dst_port: 443,
            len: 64,
            is_x9: false,
        },
        PacketMeta {
            dscp: DSCP_BE,
            protocol: PROTO_UDP,
            src_port: 50003,
            dst_port: 443,
            len: 64,
            is_x9: false,
        },
    ];

    let payload = [0x5Au8; 64];
    let ingress_ep = WgEndpoint {
        addr: WgIpAddr::v4(203, 0, 113, 44),
        port: 51820,
    };

    let batches = TOTAL_PACKETS / BATCH_SIZE;
    let mut accepted: u64 = 0;

    let start = Instant::now();
    for b in 0..batches {
        let base_us = 1_000_000 + (b as u64) * 10;
        let now_ms = base_us / 1_000;

        // Enqueue 4 mixed-priority packets (Realtime, Interactive X9, Bulk, Bulk).
        for j in 0..BATCH_SIZE {
            let cls = pipe
                .enqueue_egress(dsts[j], &metas[j], &payload, base_us + j as u64)
                .expect("enqueue_egress");
            black_box(cls);
        }

        // Dequeue through QoS shaper -> WireGuard LPM encap -> ReplayWindow ingress validation.
        for j in 0..BATCH_SIZE {
            let frame = pipe
                .dequeue_egress(base_us + 4 + j as u64)
                .expect("dequeue_egress")
                .expect("expected shaped frame");

            match frame {
                EgressFrame::WireGuardTunnel {
                    dst_ip,
                    wire_packet,
                    ..
                } => {
                    let disp = pipe
                        .process_wg_ingress(
                            &wire_packet,
                            now_ms,
                            Some(ingress_ep),
                            Some(dst_ip),
                            Some(&metas[j]),
                        )
                        .expect("process_wg_ingress");
                    accepted += 1;
                    black_box(disp.header.counter);
                }
                EgressFrame::Direct { .. } => {
                    panic!("all benchmark destinations must match WireGuard AllowedIPs");
                }
            }
        }
    }
    let elapsed = start.elapsed();

    let stats = pipe.stats();
    assert_eq!(accepted, TOTAL_PACKETS as u64);
    assert_eq!(stats.egress_shaped, TOTAL_PACKETS as u64);
    assert_eq!(stats.wg_encapped, TOTAL_PACKETS as u64);
    assert_eq!(stats.wg_ingress_accepted, TOTAL_PACKETS as u64);
    assert_eq!(stats.wg_replays_dropped, 0);
    assert_eq!(stats.wg_ingress_errors, 0);

    let secs = elapsed.as_secs_f64();
    let m_pkts_s = (TOTAL_PACKETS as f64) / (secs * 1_000_000.0);
    let ns_per_pkt = (secs * 1_000_000_000.0) / (TOTAL_PACKETS as f64);

    println!(
        "\n[BENCH 2] SexNetPipeline ({} full egress QoS+WG LPM+encap + ingress ReplayWindow packets):",
        TOTAL_PACKETS
    );
    println!(
        "  Throughput: {:.3} M pkts/s ({:.1} ns/pkt) in {:.3} ms",
        m_pkts_s,
        ns_per_pkt,
        secs * 1_000.0
    );
    println!(
        "  Counters: shaped={}, wg_encapped={}, wg_ingress_accepted={}, replays_dropped={}",
        stats.egress_shaped,
        stats.wg_encapped,
        stats.wg_ingress_accepted,
        stats.wg_replays_dropped
    );
}

// ============================================================================
// Benchmark 3: X9FabricSession 16x16 Tile Delta-XOR+RLE + IMA-ADPCM 4:1 Audio
// ============================================================================

fn paint_rect(buf: &mut [u8], width: usize, x: usize, y: usize, rw: usize, rh: usize, rgba: [u8; 4]) {
    for row in y..(y + rh) {
        let row_off = row * width * 4;
        for col in x..(x + rw) {
            let off = row_off + col * 4;
            buf[off..off + 4].copy_from_slice(&rgba);
        }
    }
}

fn make_stereo_pcm(pairs: usize) -> Vec<i16> {
    let mut pcm = Vec::with_capacity(pairs * 2);
    for i in 0..pairs {
        let phase = (i % 48) as i32;
        let tri = if phase < 24 {
            (phase - 12) * 1400
        } else {
            (36 - phase) * 1400
        };
        pcm.push(tri as i16);
        pcm.push((-tri / 2) as i16);
    }
    pcm
}

#[test]
fn bench_x9_fabric_tile_and_adpcm() {
    const FRAME_COUNT: usize = 500;
    const WIDTH: u16 = 640;
    const HEIGHT: u16 = 360;
    // 48 kHz / 60 fps = 800 stereo sample pairs per frame (1,600 i16 samples = 3,200 raw bytes).
    const AUDIO_PAIRS_PER_FRAME: usize = 800;

    let cfg = FabricSessionConfig::new(0x5839_BE4C_0001, WIDTH, HEIGHT);
    let mut server = X9FabricSession::new(cfg).expect("server session");
    let mut client = X9FabricSession::new(cfg).expect("client session");

    // Complete SXFC handshake so both sessions are Established.
    client.initiate_handshake(1_000);
    let hello = client.poll_tx_frame().expect("hello");
    assert_eq!(
        server.receive_sxp_frame(&hello, 1_001).expect("rx hello"),
        FabricEvent::HandshakeComplete {
            session_id: cfg.session_id,
            negotiated_caps: FabricCapabilities::ALL,
        }
    );
    let ack = server.poll_tx_frame().expect("hello ack");
    assert_eq!(
        client.receive_sxp_frame(&ack, 1_002).expect("rx hello ack"),
        FabricEvent::HandshakeComplete {
            session_id: cfg.session_id,
            negotiated_caps: FabricCapabilities::ALL,
        }
    );
    assert_eq!(server.state(), SessionState::Established);
    assert_eq!(client.state(), SessionState::Established);

    // Prepare desktop-like RGBA8888 framebuffer (640x360 = 921,600 bytes raw/frame)
    // and stereo PCM16 audio buffer (3,200 bytes raw/frame).
    let w = WIDTH as usize;
    let h = HEIGHT as usize;
    let mut fb = vec![0u8; w * h * 4];
    paint_rect(&mut fb, w, 0, 0, w, h, [0x18, 0x1C, 0x24, 0xFF]);
    paint_rect(&mut fb, w, 0, 0, w, 28, [0x24, 0x2B, 0x38, 0xFF]); // top bar
    paint_rect(&mut fb, w, 40, 48, 320, 220, [0xF0, 0xF2, 0xF5, 0xFF]); // window
    let pcm = make_stereo_pcm(AUDIO_PAIRS_PER_FRAME);

    let raw_display_bytes_per_frame = fb.len() as u64;
    let raw_audio_bytes_per_frame = (pcm.len() * 2) as u64;
    let total_raw_display_bytes = raw_display_bytes_per_frame * (FRAME_COUNT as u64);
    let total_raw_audio_bytes = raw_audio_bytes_per_frame * (FRAME_COUNT as u64);
    let total_raw_bytes = total_raw_display_bytes + total_raw_audio_bytes;

    let mut total_wire_display_bytes: u64 = 0;
    let mut total_wire_audio_bytes: u64 = 0;
    let mut prev_x: usize = 64;
    let mut prev_y: usize = 80;

    let start = Instant::now();
    for frame_idx in 0..FRAME_COUNT {
        // Animate a 64x48 active region (simulating cursor/UI widget/video tile damage).
        paint_rect(&mut fb, w, prev_x, prev_y, 64, 48, [0xF0, 0xF2, 0xF5, 0xFF]);
        let next_x = 48 + ((frame_idx * 7) % 240);
        let next_y = 64 + ((frame_idx * 3) % 144);
        let accent = [
            0x30u8.wrapping_add((frame_idx & 0x7F) as u8),
            0x80,
            0xE8u8.wrapping_sub((frame_idx & 0x3F) as u8),
            0xFF,
        ];
        paint_rect(&mut fb, w, next_x, next_y, 64, 48, accent);
        prev_x = next_x;
        prev_y = next_y;

        // 1. 16x16 tile delta-XOR + RLE display frame encoding + SXP9 wire framing.
        let _fseq = server
            .send_display_framebuffer(&fb)
            .expect("send_display_framebuffer");
        // 2. 4:1 IMA-ADPCM stereo audio encoding + RTP-lite + SXP9 wire framing.
        let ts_samples = (frame_idx as u32).wrapping_mul(AUDIO_PAIRS_PER_FRAME as u32);
        let _rtp_seq = server
            .send_audio_pcm(&pcm, ts_samples)
            .expect("send_audio_pcm");

        // Strict priority dequeue: Audio (Tier 1) comes out before Display (Tier 2).
        let audio_wire = server.poll_tx_frame().expect("audio wire frame");
        let display_wire = server.poll_tx_frame().expect("display wire frame");

        total_wire_audio_bytes += audio_wire.len() as u64;
        total_wire_display_bytes += display_wire.len() as u64;

        black_box(&audio_wire);
        black_box(&display_wire);
    }
    let elapsed = start.elapsed();

    let stats = server.stats();
    assert_eq!(stats.sent_for(fabric_session::FabricChannel::Display), FRAME_COUNT as u64);
    assert_eq!(stats.sent_for(fabric_session::FabricChannel::Audio), FRAME_COUNT as u64);

    let total_wire_bytes = total_wire_display_bytes + total_wire_audio_bytes;
    let secs = elapsed.as_secs_f64();
    let us_per_frame = (secs * 1_000_000.0) / (FRAME_COUNT as f64);
    let total_ratio = (total_raw_bytes as f64) / (total_wire_bytes as f64);
    let display_ratio = (total_raw_display_bytes as f64) / (total_wire_display_bytes as f64);
    let audio_ratio = (total_raw_audio_bytes as f64) / (total_wire_audio_bytes as f64);

    println!(
        "\n[BENCH 3] X9FabricSession ({} frames, {}x{} 16x16 delta-XOR+RLE + 48kHz stereo IMA-ADPCM):",
        FRAME_COUNT, WIDTH, HEIGHT
    );
    println!(
        "  Latency: {:.2} us/frame ({:.1} fps equivalent) in {:.3} ms",
        us_per_frame,
        1_000_000.0 / us_per_frame,
        secs * 1_000.0
    );
    println!(
        "  Combined bandwidth compression: {:.2}x ({} raw -> {} wire bytes)",
        total_ratio, total_raw_bytes, total_wire_bytes
    );
    println!(
        "  Breakdown: Display {:.2}x ({} -> {} bytes) | Audio {:.2}x ({} -> {} bytes)",
        display_ratio,
        total_raw_display_bytes,
        total_wire_display_bytes,
        audio_ratio,
        total_raw_audio_bytes,
        total_wire_audio_bytes
    );
}
