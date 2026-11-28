//! RFCOMM sessions and the HFP Audio Gateway, host side:
//!
//! - two of our sessions talk (we start / the headset starts): control channel, PN with
//!   credit-based flow control, the DLC, MSC both ways, data both ways, credits running
//!   out and coming back, close;
//! - golden frames (TS 07.10's SABM/UA on DLCI 0, our PN answer to a headset);
//! - a headset opening a channel we do not serve, or with the wrong direction bit: DM;
//! - hostile frames (bad FCS, lying lengths, random bytes): dropped, never a panic;
//! - HFP: a headset's Service Level Connection (features, codecs, indicators, events),
//!   volume, the desktop's "call" with mSBC agreed by +BCS / AT+BCS, a headset without
//!   codec negotiation (CVSD at once), buttons, unknown and overlong lines;
//! - SDP: a headset's Hands-Free record gives its RFCOMM channel; our AG record.
use sex_bt::hfp::{self, Ag, Button, Event as H};
use sex_bt::rfcomm::{self, frame, ty, Event, Session};
use sex_bt::sdp::{self, Element as E, Record};

/// Deliver every Send between two sessions until both are quiet; the other events.
fn pump(a: &mut Session, b: &mut Session, mut to_b: Vec<Vec<u8>>, allow_a: u8, allow_b: u8) -> (Vec<Event>, Vec<Event>) {
    let (mut ea, mut eb) = (Vec::new(), Vec::new());
    let mut to_a: Vec<Vec<u8>> = Vec::new();
    for _ in 0..200 {
        if to_a.is_empty() && to_b.is_empty() { break; }
        for p in core::mem::take(&mut to_b) {
            for e in b.on_payload(&p, &|c| c == allow_b) { match e { Event::Send(x) => to_a.push(x), e => eb.push(e) } }
        }
        for p in core::mem::take(&mut to_a) {
            for e in a.on_payload(&p, &|c| c == allow_a) { match e { Event::Send(x) => to_b.push(x), e => ea.push(e) } }
        }
    }
    (ea, eb)
}
fn sends(ev: Vec<Event>) -> Vec<Vec<u8>> { ev.into_iter().filter_map(|e| if let Event::Send(x) = e { Some(x) } else { None }).collect() }

#[test]
fn sessions_open_a_channel_and_move_data_with_credits() {
    let mut ag = Session::new(true, 672);
    let mut hs = Session::new(false, 672);
    let mut first = sends(ag.start());
    first.extend(sends(ag.open(3))); // waits for the multiplexer
    assert_eq!(first.len(), 1, "only SABM until UA");
    let (ea, eb) = pump(&mut ag, &mut hs, first, 0, 3);
    assert!(ea.contains(&Event::Open { channel: 3 }), "{ea:?}");
    assert!(eb.contains(&Event::Open { channel: 3 }), "{eb:?}");
    assert!(ag.channel_open(3) && hs.channel_open(3) && ag.is_open() && hs.is_open());

    // AT command and answer.
    let first = sends(ag.send(3, b"\r\nOK\r\n"));

    let (_, eb) = pump(&mut ag, &mut hs, first, 0, 3);
    assert_eq!(eb, vec![Event::Data { channel: 3, data: b"\r\nOK\r\n".to_vec() }]);
    let mut hs_out = sends(hs.send(3, b"AT+BRSF=959\r"));
    assert_eq!(hs_out.len(), 1);
    let mut got = Vec::new();
    for e in ag.on_payload(&hs_out.remove(0), &|_| false) { if let Event::Data { data, .. } = e { got = data; } }
    assert_eq!(got, b"AT+BRSF=959\r");

    // Credits: frames the other side never answers stop after the 7 it gave.
    let mut held = Vec::new();
    for i in 0..20u8 { held.extend(sends(ag.send(3, &[b'A' + i]))); }
    assert!(held.len() <= 8, "sent {} with at most 7 credits", held.len());
    // Delivered, the headset hands credits back and the rest flows.
    let (_, eb) = pump(&mut ag, &mut hs, held, 0, 3);
    let n = eb.iter().filter(|e| matches!(e, Event::Data { .. })).count();
    assert_eq!(n, 20, "{eb:?}");

    // A long message is cut to the frame size.
    let big = vec![b'x'; 2000];
    let first = sends(ag.send(3, &big));

    let (_, eb) = pump(&mut ag, &mut hs, first, 0, 3);
    let total: usize = eb.iter().map(|e| if let Event::Data { data, .. } = e { data.len() } else { 0 }).sum();
    assert_eq!(total, 2000);

    // Close.
    let first = sends(ag.close(3));

    let (ea, eb) = pump(&mut ag, &mut hs, first, 0, 3);
    assert!(ea.contains(&Event::Closed { channel: 3 }) && eb.contains(&Event::Closed { channel: 3 }));
}

#[test]
fn a_headset_starts_the_session_and_opens_our_channel() {
    let mut hs = Session::new(true, 672);
    let mut ag = Session::new(false, 672);
    // The headset is initiator: it opens our server channel 13.
    let mut first = sends(hs.start());
    first.extend(sends(hs.open(13)));
    let (_, eag) = pump(&mut hs, &mut ag, first, 0, 13);
    assert!(eag.contains(&Event::Open { channel: 13 }), "{eag:?}");
    assert!(!ag.initiator);
    // A channel we do not serve: DM, Closed on the headset's side.
    let first = sends(hs.open(5));

    let (ehs, _) = pump(&mut hs, &mut ag, first, 0, 13);
    assert!(ehs.contains(&Event::Closed { channel: 5 }), "{ehs:?}");
}

#[test]
fn golden_frames() {
    let mut ag = Session::new(false, 672);
    // TS 07.10: SABM on DLCI 0 from the initiator, and our UA.
    let out = ag.on_payload(&[0x03, 0x3F, 0x01, 0x1C], &|_| true);
    assert_eq!(out, vec![Event::Send(vec![0x03, 0x73, 0x01, 0xD7])]);
    // The headset's PN for DLCI 26 (channel 13 on us) asking for credit-based flow control.
    let pn = rfcomm::mcc_message(rfcomm::mcc::PN, true, &rfcomm::pn_values(26, 0xF0, 127, 7));
    let out = ag.on_payload(&frame(0, true, ty::UIH, None, &pn), &|_| true);
    let want = frame(0, false, ty::UIH, None, &rfcomm::mcc_message(rfcomm::mcc::PN, false, &rfcomm::pn_values(26, 0xE0, 127, 7)));
    assert_eq!(out, vec![Event::Send(want)]);
    // SABM on DLCI 26 with the right direction bit: UA (a response from the responder
    // carries C/R=1), our MSC, Open.
    let out = ag.on_payload(&frame(26, true, ty::SABM | 0x10, None, &[]), &|c| c == 13);
    assert_eq!(out[0], Event::Send(frame(26, true, ty::UA | 0x10, None, &[])));
    assert!(out.contains(&Event::Open { channel: 13 }));
    // DLCI 27 (channel 13 on the headset's side) is not ours to accept: DM.
    let out = ag.on_payload(&frame(27, true, ty::SABM | 0x10, None, &[]), &|_| true);
    assert_eq!(out, vec![Event::Send(frame(27, true, ty::DM | 0x10, None, &[]))]);
    // An unknown multiplexer command gets NSC.
    let out = ag.on_payload(&frame(0, true, ty::UIH, None, &rfcomm::mcc_message(0x3F, true, &[])), &|_| true);
    assert_eq!(out, vec![Event::Send(frame(0, false, ty::UIH, None, &rfcomm::mcc_message(rfcomm::mcc::NSC, false, &[0x3F << 2 | 3])))]);
}

#[test]
fn hostile_frames_are_dropped() {
    let mut ag = Session::new(false, 672);
    assert!(ag.on_payload(&[0x03, 0x3F, 0x01, 0x1D], &|_| true).is_empty(), "bad FCS");
    assert!(ag.on_payload(&[0x03, 0x3F, 0x09, 0x1C], &|_| true).is_empty(), "length past the end");
    assert!(ag.on_payload(&[0x03], &|_| true).is_empty());
    let mut x: u32 = 0x1234_5678;
    for _ in 0..20_000 {
        let mut p = vec![0u8; (x % 40) as usize];
        for b in p.iter_mut() { x ^= x << 13; x ^= x >> 17; x ^= x << 5; *b = x as u8; }
        let _ = ag.on_payload(&p, &|_| true);
        // Valid framing around random MCC bytes too.
        let _ = ag.on_payload(&frame(0, true, ty::UIH, None, &p), &|_| true);
        x = x.wrapping_add(7);
    }
}

fn text(ev: &[H]) -> String {
    ev.iter().filter_map(|e| if let H::Send(b) = e { Some(String::from_utf8_lossy(b).into_owned()) } else { None }).collect()
}

#[test]
fn hfp_service_level_connection_and_a_wide_band_call() {
    let mut ag = Ag::new(true);
    let f = 959u32; // EC/NR, 3-way, CLI, VR, volume, status, control, codec negotiation
    let e = ag.on_data(format!("AT+BRSF={f}\r").as_bytes());
    assert_eq!(text(&e), format!("\r\n+BRSF: {}\r\n\r\nOK\r\n", Ag::features_for(true)));
    // Split across packets.
    let mut e = ag.on_data(b"AT+BA");
    e.extend(ag.on_data(b"C=1,2\r"));
    assert_eq!(text(&e), "\r\nOK\r\n");
    let e = ag.on_data(b"AT+CIND=?\r");
    assert!(text(&e).starts_with("\r\n+CIND: (\"service\",(0,1)),(\"call\",(0,1))"));
    assert_eq!(text(&ag.on_data(b"AT+CIND?\r")), "\r\n+CIND: 1,0,0,0,5,0,5\r\n\r\nOK\r\n");
    assert!(!ag.connected());
    let e = ag.on_data(b"AT+CMER=3,0,0,1\r");
    assert!(e.contains(&H::Connected { hf_features: f, msbc: true }));
    assert!(ag.connected());
    // After the SLC.
    let e = ag.on_data(b"AT+VGS=11\rAT+VGM=9\r");
    assert!(e.contains(&H::SpeakerGain(11)) && e.contains(&H::MicGain(9)));
    assert_eq!(text(&ag.on_data(b"AT+VGS=16\r")), "\r\nERROR\r\n");
    assert_eq!(text(&ag.on_data(b"AT+CLIP=1\rAT+NREC=0\rAT+CMEE=1\r")), "\r\nOK\r\n\r\nOK\r\n\r\nOK\r\n");
    assert_eq!(text(&ag.on_data(b"AT+COPS?\r")), "\r\n+COPS: 0,0,\"SexOS\"\r\n\r\nOK\r\n");
    // The desktop listens: call indicator, then mSBC proposed and confirmed.
    let e = ag.start_call();
    assert_eq!(text(&e), "\r\n+CIEV: 2,1\r\n\r\n+BCS: 2\r\n");
    let e = ag.on_data(b"AT+BCS=2\r");
    assert!(e.contains(&H::CodecReady(hfp::MSBC)));
    assert_eq!(ag.codec, Some(hfp::MSBC));
    // Buttons.
    assert!(ag.on_data(b"AT+CHUP\r").contains(&H::Button(Button::HangUp)));
    assert!(ag.on_data(b"AT+BVRA=1\r").contains(&H::Button(Button::Voice(true))));
    let e = ag.on_data(b"ATD123;\r");
    assert!(text(&e).contains("ERROR") && e.contains(&H::Button(Button::Dial)));
    // Our volume to the headset.
    assert_eq!(text(&ag.set_speaker_gain(20)), "\r\n+VGS: 15\r\n");
    assert_eq!(text(&ag.end_call()), "\r\n+CIEV: 2,0\r\n");
    assert!(ag.end_call().is_empty(), "once");
    // Unknown and overlong lines.
    assert_eq!(text(&ag.on_data(b"AT+FOO\r")), "\r\nERROR\r\n");
    let mut long = vec![b'A'; 500];
    long.push(b'\r');
    assert!(ag.on_data(&long).is_empty(), "overlong: dropped");
    assert_eq!(text(&ag.on_data(b"AT+CLCC\r")), "\r\nOK\r\n", "next line fine");
}

#[test]
fn hfp_without_codec_negotiation_uses_cvsd_at_once() {
    let mut ag = Ag::new(true);
    ag.on_data(b"AT+BRSF=16\rAT+CIND=?\rAT+CIND?\r");
    assert!(ag.start_call().is_empty(), "no call before the SLC");
    assert!(ag.on_data(b"AT+CMER=3,0,0,1\r").iter().any(|e| matches!(e, H::Connected { msbc: false, .. })));
    let e = ag.start_call();
    assert!(e.contains(&H::CodecReady(hfp::CVSD)));
    assert_eq!(text(&e), "\r\n+CIEV: 2,1\r\n");
    // A headset refusing our mSBC proposal: CVSD instead.
    let mut ag = Ag::new(true);
    ag.on_data(b"AT+BRSF=128\rAT+BAC=1,2\rAT+CIND?\rAT+CMER=3,0,0,1\r");
    ag.start_call();
    let e = ag.on_data(b"AT+BCS=1\r");
    assert_eq!(text(&e), "\r\nERROR\r\n\r\n+BCS: 1\r\n");
    assert!(ag.on_data(b"AT+BCS=1\r").contains(&H::CodecReady(hfp::CVSD)));
    // A side without mSBC never proposes it.
    let mut ag = Ag::new(false);
    ag.on_data(b"AT+BRSF=128\rAT+BAC=1,2\rAT+CIND?\rAT+CMER=3,0,0,1\r");
    assert_eq!(text(&ag.start_call()), "\r\n+CIEV: 2,1\r\n\r\n+BCS: 1\r\n");
    // AT+BAC without CVSD is wrong.
    assert_eq!(text(&ag.on_data(b"AT+BAC=2\r")), "\r\nERROR\r\n");
}

#[test]
fn sdp_finds_the_headsets_channel_and_lists_ours() {
    let hf = Record(vec![
        (sdp::attr::SERVICE_RECORD_HANDLE, E::u32(0x10001)),
        (sdp::attr::SERVICE_CLASS_ID_LIST, E::Seq(vec![E::uuid(sdp::uuid::HANDSFREE), E::uuid(sdp::uuid::GENERIC_AUDIO)])),
        (sdp::attr::PROTOCOL_DESCRIPTOR_LIST, E::Seq(vec![
            E::Seq(vec![E::uuid(sdp::uuid::L2CAP)]),
            E::Seq(vec![E::uuid(sdp::uuid::RFCOMM), E::Uint(3, 1)]),
        ])),
        (sdp::attr::PROFILE_DESCRIPTOR_LIST, E::Seq(vec![E::Seq(vec![E::uuid(sdp::uuid::HANDSFREE), E::u16(0x0107)])])),
        (sdp::attr::SUPPORTED_FEATURES, E::u16(0x003F)),
    ]);
    assert_eq!(sdp::handsfree(&[hf.clone()]), Some(sdp::Handsfree { channel: 3, version: 0x0107, features: 0x3F }));
    let mut bad = hf;
    bad.0[2] = (sdp::attr::PROTOCOL_DESCRIPTOR_LIST, E::Seq(vec![E::Seq(vec![E::uuid(sdp::uuid::RFCOMM), E::Uint(31, 1)])]));
    assert_eq!(sdp::handsfree(&[bad]), None, "no such channel");
    // Our AG record, served: a search for the AG class finds it with channel 13.
    let ours = sdp::handsfree_ag_record(0x0020);
    let mut c = sdp::Client::new(sdp::uuid::HANDSFREE_AG, &[sdp::attr::PROTOCOL_DESCRIPTOR_LIST, sdp::attr::SUPPORTED_FEATURES], 600);
    let rsp = sdp::serve(&c.start(), &[ours]);
    match c.on_pdu(&rsp) {
        sdp::Progress::Done(r) => {
            assert_eq!(r[0].protocol(sdp::uuid::RFCOMM).map(|p| p.1), Some(sdp::AG_CHANNEL as u16));
            assert_eq!(r[0].get(sdp::attr::SUPPORTED_FEATURES).and_then(|e| e.as_uint()), Some(0x20));
        }
        p => panic!("{p:?}"),
    }
}
