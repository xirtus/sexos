// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_bt::avdtp::{self, SbcInfo};
use sex_bt::avrcp;
use sex_bt::hci;
use sex_bt::hfp;
use sex_bt::hid;
use sex_bt::hidp;
use sex_bt::l2cap::{self, Channels, Reassembly};
use sex_bt::rfcomm;
use sex_bt::sbc;
use sex_bt::sdp::{self, Element};

fn exercise_hci_and_l2cap(data: &[u8]) {
    // 1. HCI command, event, and ACL framing parsers
    let _ = hci::parse_command(data);
    let _ = hci::parse_event(data);
    if let Some((_handle, pb, acl_payload)) = hci::parse_acl(data) {
        let mut reasm = Reassembly::default();
        if let Some(frame) = reasm.push(pb, acl_payload) {
            if let Some((cid, payload)) = l2cap::parse_frame(&frame) {
                let _ = l2cap::signal(cid, payload);
            }
        }
    }

    // 2. Direct L2CAP frame, signaling, and channel state machine
    if let Some((cid, payload)) = l2cap::parse_frame(data) {
        let _ = l2cap::signal(cid, payload);
        let mut chans = Channels::default();
        let _ = chans.connect(0x0001);
        for (code, id, body) in l2cap::commands(payload).into_iter().take(16) {
            let _ = chans.on_command(code, id, body, &|_psm| Ok(()));
        }
    }

    let _ = l2cap::signal(0x0001, data);
    let _ = l2cap::signal(0x0005, data);
    let mut chans = Channels::default();
    let _ = chans.connect(0x0019);
    for (code, id, body) in l2cap::commands(data).into_iter().take(16) {
        let _ = chans.on_command(code, id, body, &|_psm| Ok(()));
    }

    // 3. Multi-fragment L2CAP reassembly over length-prefixed ACL segments
    let mut reasm = Reassembly::default();
    let mut rest = data;
    let mut count = 0usize;
    while rest.len() >= 3 && count < 16 {
        let pb = rest[0] & 0x03;
        let len = u16::from_be_bytes([rest[1], rest[2]]) as usize;
        rest = &rest[3..];
        if len == 0 || len > rest.len() {
            break;
        }
        if let Some(frame) = reasm.push(pb, &rest[..len]) {
            if let Some((cid, payload)) = l2cap::parse_frame(&frame) {
                let _ = l2cap::signal(cid, payload);
            }
        }
        rest = &rest[len..];
        count += 1;
    }
}

fn exercise_l2cap_profiles(data: &[u8]) {
    // SDP element decoder, PDU parser, client & server
    if let Some((elem, _)) = Element::decode(data) {
        let _ = elem.to_bytes();
    }
    let _ = sdp::parse(data);
    let records = [
        sdp::a2dp_source_record(),
        sdp::avrcp_target_record(),
        sdp::avrcp_controller_record(),
        sdp::handsfree_ag_record(0x003F),
    ];
    let _ = sdp::serve(data, &records);
    let mut sdp_client = sdp::Client::a2dp_sink();
    let _ = sdp_client.start();
    let _ = sdp_client.on_pdu(data);

    // RFCOMM framing and multiplexer session
    let _ = rfcomm::parse(data, &|_| true);
    let _ = rfcomm::parse(data, &|_| false);
    let mut rf = rfcomm::Session::new(true, 127);
    let _ = rf.start();
    let _ = rf.open(1);
    let _ = rf.on_payload(data, &|_| true);

    // AVDTP reassembly, capability/SEP parsing, and source state machine
    let mut av_reasm = avdtp::Reassembly::default();
    let _ = av_reasm.push(data);
    let _ = avdtp::parse_seps(data);
    let _ = avdtp::parse_capabilities(data);
    if let Some(info) = SbcInfo::from_codec(data) {
        let _ = info.choose();
        let _ = info.config();
    }
    let mut av_src = avdtp::Source::new(672);
    let _ = av_src.start();
    let _ = av_src.on_packet(data);

    // AVRCP / AVCTP
    let _ = avrcp::parse(data);
    let _ = avrcp::parse_vendor(data);
    let mut remote = avrcp::Remote::new();
    let _ = remote.start();
    let _ = remote.on_packet(data);

    // HFP AT-command parser
    let mut ag = hfp::Ag::new(true);
    let _ = ag.on_data(data);

    // Bluetooth HID / HIDP and SBC
    let _ = hid::boot_keyboard(data);
    let _ = hid::boot_mouse(data);
    let map = hid::ReportMap::parse(data);
    if data.len() > 1 {
        let _ = map.decode(data[0], &data[1..]);
    }
    let _ = hidp::input(data);
    let _ = hidp::control(data);
    let _ = sbc::parse_header(data);
    let _ = sbc::check_crc(data);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 65_536 {
        return;
    }
    exercise_hci_and_l2cap(data);
    exercise_l2cap_profiles(data);
});
