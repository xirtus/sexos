// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_sdp::attr::{Candidate, Extmap, Fmtp, Rid, RtcpFb, Rtpmap, Simulcast, SsrcGroup};
use sex_sdp::{Attributes, Session};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = core::str::from_utf8(data) else {
        return;
    };

    // 1. Full SDP session parser + typed attribute accessors + serializer roundtrip.
    if let Ok(sess) = Session::parse(text) {
        let _ = sess.groups();
        let _ = sess.bundle();
        let _ = sess.ice_lite();
        for m in &sess.media {
            let _ = m.mid();
            let _ = m.payload_types();
            let _ = m.codecs();
            let _ = sess.ice_credentials(m);
            let _ = sess.fingerprint(m);
            let _ = sess.setup(m);
            let _: Vec<Candidate> = m.all();
            let _: Vec<Rtpmap> = m.all();
            let _: Vec<Fmtp> = m.all();
            let _: Vec<RtcpFb> = m.all();
            let _: Vec<Extmap> = m.all();
            let _: Vec<SsrcGroup> = m.all();
            let _: Vec<Simulcast> = m.all();
            let _: Vec<Rid> = m.all();
        }
        let serialized = sess.to_string();
        let _ = Session::parse(&serialized);
    }

    // 2. Direct candidate line parsing (trickle ICE).
    for line in text.lines().take(32) {
        if let Some(cand) = Candidate::parse_line(line) {
            let _ = cand.to_line();
        }
    }
});
