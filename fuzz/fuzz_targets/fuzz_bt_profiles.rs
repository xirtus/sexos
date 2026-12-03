// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_bt::a2dp;
use sex_bt::avdtp::{self, SbcInfo, Source};
use sex_bt::avrcp;
use sex_bt::bonds::Bonds;
use sex_bt::hfp::Ag;
use sex_bt::hidp;
use sex_bt::rfcomm::{self, Session as RfcommSession};
use sex_bt::sdp::{self, Element, Record};

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    // 1. A2DP RTP/media header & AVDTP signaling / capability parsers.
    let _ = a2dp::parse(data);
    let _ = avdtp::parse_seps(data);
    let _ = avdtp::parse_capabilities(data);
    if let Some(info) = SbcInfo::from_codec(data) {
        let _ = info.choose();
        let _ = info.config();
    }
    let mut avdtp_src = Source::new(672);
    let _ = avdtp_src.start();
    for chunk in data.split(|&b| b == 0x7E).take(16) {
        if !chunk.is_empty() {
            let _ = avdtp_src.on_packet(chunk);
        }
    }

    // 2. AVRCP / AVCTP remote control framing and vendor-dependent PDUs.
    if let Some(pkt) = avrcp::parse(data) {
        let _ = avrcp::parse_vendor(pkt.msg);
    }
    let _ = avrcp::parse_vendor(data);

    // 3. SDP Data Element decoding & service record queries.
    if let Some((elem, _)) = Element::decode(data) {
        let _ = elem.to_bytes();
        let _ = elem.as_uuid16();
        let _ = elem.as_uint();
        let rec = Record(vec![(0x0004, elem)]);
        let _ = sdp::a2dp_sink(&[rec]);
    }

    // 4. RFCOMM multiplexer framing & session state machine.
    let _ = rfcomm::parse(data, &|_| true);
    let mut rfcomm_sess = RfcommSession::new(data[0] & 1 == 0, 127);
    let _ = rfcomm_sess.start();
    let _ = rfcomm_sess.on_payload(data, &|_| true);

    // 5. HFP Audio Gateway AT command parser.
    let mut ag = Ag::new(true);
    let _ = ag.on_data(data);

    // 6. HIDP input/control & persisted bond store decoder.
    let _ = hidp::input(data);
    let _ = hidp::control(data);
    let _ = Bonds::decode(data);
});
