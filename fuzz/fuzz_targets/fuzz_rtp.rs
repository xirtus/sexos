// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_rtp::bwe::BandwidthEstimator;
use sex_rtp::codec::{annexb_nals, vp8_descriptor, vp9_descriptor, Depacketizer, H264, Opus, Vp8, Vp9};
use sex_rtp::jitter::{JitterBuffer, JitterConfig};
use sex_rtp::packet::{abs_send_time_us, twcc_seq, Packet, SeqUnwrapper};
use sex_rtp::rtcp::{nack_pairs, nack_seqs, Rtcp};

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 65_536 {
        return;
    }

    let _ = sex_rtp::is_rtp_or_rtcp(data[0]);
    let _ = sex_rtp::is_rtcp(data);

    // 1. RTP packet parser + header extension helpers + round-trip write
    if let Ok(pkt) = Packet::parse(data) {
        for id in 1..=14u8 {
            if let Some(ext) = pkt.extension(id) {
                let _ = abs_send_time_us(ext);
                let _ = twcc_seq(ext);
            }
        }
        let written = pkt.write();
        let _ = Packet::parse(&written);

        // Feed into jitter buffer
        let mut jb = JitterBuffer::new(JitterConfig::video());
        jb.push(pkt.clone(), 1_000);
        let _ = jb.nacks(1_050);
        let _ = jb.pop(1_100);
    }

    // 2. RTCP compound packet parser + BWE feedback
    if let Ok(rtcps) = Rtcp::parse_compound(data) {
        let mut bwe = BandwidthEstimator::new(500_000, 100_000, 5_000_000);
        let mut out = Vec::new();
        for (i, r) in rtcps.iter().enumerate() {
            r.write(&mut out);
            match r {
                Rtcp::Nack { pairs, .. } => {
                    let seqs = nack_seqs(pairs);
                    let _ = nack_pairs(&seqs);
                }
                Rtcp::TransportCc(fb) => {
                    let _ = fb.arrivals();
                    bwe.on_sent(i as u16, 1200, (i as i64) * 10_000);
                    bwe.on_feedback(fb, 100_000 + (i as i64) * 10_000);
                    let _ = bwe.target_bps();
                    let _ = bwe.acked_bps();
                }
                _ => {}
            }
        }
        let _ = Rtcp::parse_compound(&out);
    }

    // 3. Payload descriptors and codec depacketizers
    let _ = vp8_descriptor(data);
    let _ = vp9_descriptor(data);
    let _ = annexb_nals(data);

    let mut opus = Opus;
    let mut vp8 = Vp8::default();
    let mut vp9 = Vp9::default();
    let mut h264 = H264::default();
    let _ = opus.push(data, true);
    let _ = vp8.push(data, true);
    let _ = vp9.push(data, true);
    let _ = h264.push(data, true);

    // 4. Multi-packet sequence (length-prefixed) for jitter buffer & depacketizers
    let mut jb = JitterBuffer::new(JitterConfig::video());
    let mut unwrapper = SeqUnwrapper::default();
    let mut rest = data;
    let mut now = 1_000u64;
    let mut count = 0usize;
    while rest.len() >= 2 && count < 32 {
        let len = u16::from_be_bytes([rest[0], rest[1]]) as usize;
        rest = &rest[2..];
        if len == 0 || len > rest.len() {
            break;
        }
        let slice = &rest[..len];
        rest = &rest[len..];
        let marker = (count & 1) == 1;
        let _ = vp8.push(slice, marker);
        let _ = vp9.push(slice, marker);
        let _ = h264.push(slice, marker);
        if let Ok(pkt) = Packet::parse(slice) {
            let _ = unwrapper.unwrap(pkt.seq);
            jb.push(pkt, now);
            let _ = jb.nacks(now);
            let _ = jb.pop(now);
        }
        now += 20;
        count += 1;
    }
});
