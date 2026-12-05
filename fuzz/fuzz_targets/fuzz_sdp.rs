// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_sdp::attr::{
    Candidate, CandidateType, Direction, Extmap, Fingerprint, Fmtp, Group, IceOptions, Msid,
    MsidSemantic, Rid, Rtcp, RtcpFb, Rtpmap, Setup, Simulcast, Ssrc, SsrcGroup,
};
use sex_sdp::{Attributes, Session};

fn exercise_sdp_text(text: &str) {
    if let Ok(session) = Session::parse(text) {
        let _ = session.groups();
        let _ = session.bundle();
        let _ = session.ice_lite();
        let _: Option<IceOptions> = session.get();
        let _: Option<MsidSemantic> = session.get();
        let _: Option<Fingerprint> = session.get();
        let _: Option<Setup> = session.get();
        let _: Vec<Group> = session.all();

        for m in &session.media {
            let _ = m.mid();
            let _ = m.rejected();
            let _ = m.payload_types();
            let _ = m.codecs();
            let _ = session.ice_credentials(m);
            let _ = session.fingerprint(m);
            let _ = session.setup(m);

            let _: Vec<Rtpmap> = m.all();
            let _: Vec<Fmtp> = m.all();
            let _: Vec<RtcpFb> = m.all();
            let _: Vec<Extmap> = m.all();
            let _: Vec<Ssrc> = m.all();
            let _: Vec<SsrcGroup> = m.all();
            let _: Vec<Msid> = m.all();
            let _: Option<Simulcast> = m.get();
            let _: Vec<Rid> = m.all();
            let _: Option<Rtcp> = m.get();
            let _: Vec<Candidate> = m.all();
        }

        // Round-trip serialization and re-parse
        let rendered = session.to_string();
        let _ = Session::parse(&rendered);
    }

    // Exercise standalone line/token parsers on every line
    for line in text.lines().take(64) {
        if let Some(c) = Candidate::parse_line(line) {
            let _ = c.to_line();
        }
        let _ = Direction::from_name(line);
        let _ = CandidateType::from_str(line);
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 65_536 {
        return;
    }
    if let Ok(text) = core::str::from_utf8(data) {
        exercise_sdp_text(text);
    } else {
        let lossy = String::from_utf8_lossy(data);
        exercise_sdp_text(&lossy);
    }
});
