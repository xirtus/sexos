// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_rtp::bwe::BandwidthEstimator;
use sex_rtp::codec::{annexb_nals, vp8_descriptor, vp9_descriptor, Depacketizer, H264, Opus, Vp8, Vp9};
use sex_rtp::jitter::{JitterBuffer, JitterConfig};
use sex_rtp::packet::{abs_send_time_us, twcc_seq, Packet};
use sex_rtp::rtcp::Rtcp;

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    let _ = sex_rtp::is_rtp_or_rtcp(data[0]);
    let _ = sex_rtp::is_rtcp(data);
    let _ = abs_send_time_us(data);
    let _ = twcc_seq(data);

    // 1. RTP packet parsing + write roundtrip + jitter buffer ingestion.
    if let Ok(pkt) = Packet::parse(data) {
        let _ = pkt.write();
        let mut jb = JitterBuffer::new(JitterConfig::video());
        jb.push(pkt, 1000);
        let _ = jb.pop(1050);
        let _ = jb.nacks(1050);
    }

    // 2. Compound RTCP parsing + BWE feedback handling.
    if let Ok(packets) = Rtcp::parse_compound(data) {
        let _ = Rtcp::compound(&packets);
        let mut bwe = BandwidthEstimator::new(500_000, 100_000, 5_000_000);
        for pkt in &packets {
            if let Rtcp::TransportCc(fb) = pkt {
                bwe.on_feedback(fb, 1_000_000);
            }
        }
    }

    // 3. Codec payload descriptors and depacketizers.
    let _ = vp8_descriptor(data);
    let _ = vp9_descriptor(data);
    let _ = annexb_nals(data);

    let mut opus = Opus;
    let mut vp8 = Vp8::default();
    let mut vp9 = Vp9::default();
    let mut h264 = H264::default();

    for (i, chunk) in data.split(|&b| b == 0x7E).take(16).enumerate() {
        if !chunk.is_empty() {
            let marker = (i & 1) == 1;
            let _ = opus.push(chunk, marker);
            let _ = vp8.push(chunk, marker);
            let _ = vp9.push(chunk, marker);
            let _ = h264.push(chunk, marker);
        }
    }
});
