// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_web::webauthn::{
    base64url_encode, rp_id_hash, sha256, validate_rp_id, verify_sign_count,
    AttestedCredentialData, AuthenticatorData, AuthenticatorFlags, AuthenticatorSelectionCriteria,
    ClientDataType, CollectedClientData, CoseAlgorithm, PasskeyVault,
    PublicKeyCredentialCreationOptions, PublicKeyCredentialDescriptor,
    PublicKeyCredentialParameters, PublicKeyCredentialRequestOptions, PublicKeyCredentialRpEntity,
    PublicKeyCredentialUserEntity, ResidentKeyRequirement, UserVerificationRequirement, FLAG_AT,
    FLAG_BE, FLAG_BS, FLAG_ED, FLAG_UP, FLAG_UV,
};
use sex_web::webrtc::{
    default_answer_setup, ice_candidate_priority, ice_pair_priority, negotiate_dtls_role,
    DataChannel, DataChannelConfig, DataChannelFrame, DataChannelPpid, DtlsFingerprint,
    DtlsSetupRole, Fmtp, IceCandidate, IceCandidateType, IceChecklist, IceRole, IceTransport,
    MediaDirection, MediaKind, RtpMap, SdpConnection, SdpMedia, SdpOrigin, SdpSession, SdpTiming,
};

const MAX_INPUT_LEN: usize = 8192;

const ALL_SETUP_ROLES: [DtlsSetupRole; 4] = [
    DtlsSetupRole::Actpass,
    DtlsSetupRole::Active,
    DtlsSetupRole::Passive,
    DtlsSetupRole::Holdconn,
];

const ALL_ICE_TYPES: [IceCandidateType; 4] = [
    IceCandidateType::Host,
    IceCandidateType::Prflx,
    IceCandidateType::Srflx,
    IceCandidateType::Relay,
];

const ALL_ICE_TRANSPORTS: [IceTransport; 2] = [IceTransport::Udp, IceTransport::Tcp];

const ALL_PPIDS: [DataChannelPpid; 5] = [
    DataChannelPpid::Dcep,
    DataChannelPpid::String,
    DataChannelPpid::Binary,
    DataChannelPpid::StringEmpty,
    DataChannelPpid::BinaryEmpty,
];

const ALL_UV_REQS: [UserVerificationRequirement; 3] = [
    UserVerificationRequirement::Required,
    UserVerificationRequirement::Preferred,
    UserVerificationRequirement::Discouraged,
];

const ALL_RK_REQS: [ResidentKeyRequirement; 3] = [
    ResidentKeyRequirement::Discouraged,
    ResidentKeyRequirement::Preferred,
    ResidentKeyRequirement::Required,
];

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> &'a [u8] {
        &self.data[self.pos.min(self.data.len())..]
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        let b0 = self.next_u8();
        let b1 = self.next_u8();
        u16::from_le_bytes([b0, b1])
    }

    fn next_u32(&mut self) -> u32 {
        let mut buf = [0u8; 4];
        for slot in &mut buf {
            *slot = self.next_u8();
        }
        u32::from_le_bytes(buf)
    }

    fn next_u64(&mut self) -> u64 {
        let mut buf = [0u8; 8];
        for slot in &mut buf {
            *slot = self.next_u8();
        }
        u64::from_le_bytes(buf)
    }

    fn next_bytes(&mut self, max_len: usize) -> Vec<u8> {
        let len = (self.next_u8() as usize) % (max_len + 1);
        let avail = self.data.len().saturating_sub(self.pos);
        let take = len.min(avail);
        let slice = &self.data[self.pos..self.pos + take];
        self.pos += take;
        slice.to_vec()
    }

    fn next_ascii_token(&mut self, max_len: usize) -> String {
        let raw = self.next_bytes(max_len);
        raw.into_iter()
            .map(|b| {
                const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789.-_:";
                ALPHABET[(b as usize) % ALPHABET.len()] as char
            })
            .collect()
    }

    fn next_utf8_lossy(&mut self, max_len: usize) -> String {
        let raw = self.next_bytes(max_len);
        String::from_utf8_lossy(&raw).into_owned()
    }
}

fn fuzz_sdp_and_dtls(data: &[u8]) {
    // 1. Direct raw SDP parsing on arbitrary bytes.
    let raw_str = String::from_utf8_lossy(data);
    if let Ok(session) = SdpSession::parse(&raw_str) {
        let serialized = session.serialize();
        let _ = SdpSession::parse(&serialized);

        let answer_origin = SdpOrigin {
            username: "-".to_string(),
            session_id: "987654321".to_string(),
            session_version: session.origin.session_version.wrapping_add(1),
            nettype: "IN".to_string(),
            addrtype: "IP4".to_string(),
            unicast_address: "127.0.0.1".to_string(),
        };
        let local_fp = DtlsFingerprint {
            hash_func: "sha-256".to_string(),
            digest: vec![0xAA; 16],
        };
        if let Ok(answer) = session.create_answer(answer_origin, "ansUfrag", "ansPwd1234567890", local_fp) {
            let ans_wire = answer.serialize();
            let _ = SdpSession::parse(&ans_wire);
        }
    }

    // 2. Direct sub-parser fuzzing on lines/chunks.
    for line in raw_str.lines().take(32) {
        let _ = SdpOrigin::parse(line);
        let _ = SdpConnection::parse(line);
        let _ = SdpTiming::parse(line);
        let _ = DtlsFingerprint::parse(line);
        let _ = RtpMap::parse(line);
        let _ = Fmtp::parse(line);
        let _ = IceCandidate::parse(line);
        let _ = SdpMedia::parse_m_line(line);
        let _ = DtlsSetupRole::parse(line);
        let _ = MediaDirection::parse(line);
        let mk = MediaKind::parse(line);
        let _ = mk.as_str();
    }

    // 3. Structured SDP construction + roundtrip + create_answer.
    let mut cur = ByteCursor::new(data);
    let sess_ver = cur.next_u64();
    let t_start = cur.next_u64();
    let t_stop = cur.next_u64();
    let setup_idx = (cur.next_u8() as usize) % ALL_SETUP_ROLES.len();
    let sess_setup = ALL_SETUP_ROLES[setup_idx];
    let dir_strs = ["sendrecv", "sendonly", "recvonly", "inactive"];
    let dir_str = dir_strs[(cur.next_u8() as usize) % dir_strs.len()];
    let pt = cur.next_u8();
    let port = cur.next_u16();
    let mut sdp = format!(
        "v=0\r\no=- 12345 {} IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 0.0.0.0\r\nt={} {}\r\na=setup:{}\r\n",
        sess_ver,
        t_start,
        t_stop,
        sess_setup.as_str()
    );
    let media_count = (cur.next_u8() % 4) + 1;
    for i in 0..media_count {
        let kind = match cur.next_u8() % 3 {
            0 => "audio",
            1 => "video",
            _ => "application",
        };
        let m_setup = ALL_SETUP_ROLES[(cur.next_u8() as usize) % ALL_SETUP_ROLES.len()];
        sdp.push_str(&format!(
            "m={} {} UDP/TLS/RTP/SAVPF {}\r\na=mid:{}\r\na={}\r\na=setup:{}\r\na=ice-ufrag:uf{}\r\na=ice-pwd:pw0123456789abcdef{}\r\na=fingerprint:sha-256 01:23:45:67:89:AB:CD:EF\r\na=rtpmap:{} opus/48000/2\r\na=fmtp:{} minptime=10\r\n",
            kind,
            port.wrapping_add(i as u16),
            pt,
            i,
            dir_str,
            m_setup.as_str(),
            i,
            i,
            pt,
            pt
        ));
    }
    if let Ok(parsed) = SdpSession::parse(&sdp) {
        let re_ser = parsed.serialize();
        let _ = SdpSession::parse(&re_ser);
        let ans_origin = SdpOrigin {
            username: "-".to_string(),
            session_id: "54321".to_string(),
            session_version: 1,
            nettype: "IN".to_string(),
            addrtype: "IP4".to_string(),
            unicast_address: "127.0.0.1".to_string(),
        };
        let fp = DtlsFingerprint {
            hash_func: "sha-256".to_string(),
            digest: vec![0x11, 0x22, 0x33, 0x44],
        };
        if let Ok(ans) = parsed.create_answer(ans_origin, "localUf", "localPwd12345678", fp) {
            let _ = ans.serialize();
        }
    }

    // 4. Exhaustive DTLS role negotiation checks.
    for &offer in &ALL_SETUP_ROLES {
        let _ = default_answer_setup(offer);
        for &answer in &ALL_SETUP_ROLES {
            let _ = negotiate_dtls_role(offer, answer);
        }
    }
}

fn fuzz_ice_checklist(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // Priority math with arbitrary inputs.
    for _ in 0..8 {
        let typ = ALL_ICE_TYPES[(cur.next_u8() as usize) % ALL_ICE_TYPES.len()];
        let local_pref = cur.next_u16();
        let comp = cur.next_u16();
        let p1 = ice_candidate_priority(typ, local_pref, comp);
        let p2 = cur.next_u32();
        let _ = ice_pair_priority(p1, p2);
        let _ = ice_pair_priority(p2, p1);
    }

    let role = if cur.next_bool() {
        IceRole::Controlling
    } else {
        IceRole::Controlled
    };
    let mut checklist = IceChecklist::new(role);

    let local_count = (cur.next_u8() as usize % 8) + 1;
    let remote_count = (cur.next_u8() as usize % 8) + 1;
    let mut locals = Vec::with_capacity(local_count);
    let mut remotes = Vec::with_capacity(remote_count);

    for _ in 0..local_count {
        let foundation = format!("f{}", cur.next_u8() % 4);
        let component = (cur.next_u8() % 3) as u16; // includes 0, 1, 2
        let transport = ALL_ICE_TRANSPORTS[(cur.next_u8() as usize) % ALL_ICE_TRANSPORTS.len()];
        let local_pref = cur.next_u16();
        let addr = format!("192.168.{}.{}", cur.next_u8() % 4, cur.next_u8() % 8);
        let port = cur.next_u16();
        let typ = ALL_ICE_TYPES[(cur.next_u8() as usize) % ALL_ICE_TYPES.len()];
        let cand = IceCandidate::new(foundation, component, transport, local_pref, addr, port, typ);
        let wire = cand.serialize();
        let _ = IceCandidate::parse(&wire);
        locals.push(cand);
    }

    for _ in 0..remote_count {
        let foundation = format!("r{}", cur.next_u8() % 4);
        let component = (cur.next_u8() % 3) as u16;
        let transport = ALL_ICE_TRANSPORTS[(cur.next_u8() as usize) % ALL_ICE_TRANSPORTS.len()];
        let local_pref = cur.next_u16();
        let addr = format!("203.0.113.{}", cur.next_u8() % 8);
        let port = cur.next_u16();
        let typ = ALL_ICE_TYPES[(cur.next_u8() as usize) % ALL_ICE_TYPES.len()];
        let mut cand =
            IceCandidate::new(foundation, component, transport, local_pref, addr, port, typ);
        if cur.next_bool() {
            cand.related_address = Some("10.0.0.1".to_string());
            cand.related_port = Some(cur.next_u16());
        }
        let wire = cand.serialize();
        let _ = IceCandidate::parse(&wire);
        remotes.push(cand);
    }

    checklist.form_pairs(&locals, &remotes);
    let _ = checklist.foundation_groups();

    // Drive state transitions.
    let steps = (cur.next_u8() as usize % 32) + 1;
    for _ in 0..steps {
        match cur.next_u8() % 5 {
            0 => {
                if let Some(idx) = checklist.next_check() {
                    if cur.next_bool() {
                        let _ = checklist.mark_succeeded(idx, cur.next_bool());
                    } else {
                        let _ = checklist.mark_failed(idx);
                    }
                }
            }
            1 => {
                let _ = checklist.next_check();
            }
            2 => {
                let idx = cur.next_u8() as usize;
                let _ = checklist.mark_succeeded(idx, cur.next_bool());
            }
            3 => {
                let idx = cur.next_u8() as usize;
                let _ = checklist.mark_failed(idx);
            }
            _ => {
                let _ = checklist.selected_pair();
                let _ = checklist.is_complete();
                let _ = checklist.is_failed();
            }
        }
    }
    let _ = checklist.selected_pair();
    let _ = checklist.is_complete();
    let _ = checklist.is_failed();
}

fn fuzz_datachannel(data: &[u8]) {
    // 1. Direct binary decode of DataChannelFrame and DCEP open.
    if let Ok(frame) = DataChannelFrame::decode(data) {
        if let Ok(enc) = frame.encode() {
            let _ = DataChannelFrame::decode(&enc);
        }
    }
    if let Ok(cfg) = DataChannelConfig::decode_dcep_open(1, data) {
        let enc = cfg.encode_dcep_open();
        let _ = DataChannelConfig::decode_dcep_open(1, &enc);
    }

    let mut cur = ByteCursor::new(data);
    let _ = DataChannelPpid::from_u32(cur.next_u32());

    let stream_id = cur.next_u16();
    let ordered = cur.next_bool();
    let mut cfg = DataChannelConfig::reliable_ordered(stream_id, cur.next_ascii_token(16));
    cfg.ordered = ordered;
    cfg.protocol = cur.next_ascii_token(12);
    if cur.next_bool() {
        cfg.max_retransmits = Some(cur.next_u16());
    } else if cur.next_bool() {
        cfg.max_packet_life_time_ms = Some(cur.next_u16());
    }
    cfg.negotiated = cur.next_bool();

    let dcep_bytes = cfg.encode_dcep_open();
    let _ = DataChannelConfig::decode_dcep_open(stream_id, &dcep_bytes);

    let mut dc = DataChannel::new(cfg);
    let ops = (cur.next_u8() as usize % 24) + 1;
    for _ in 0..ops {
        match cur.next_u8() % 7 {
            0 => {
                let _ = dc.open();
            }
            1 => {
                let text = cur.next_utf8_lossy(32);
                if let Ok(frame) = dc.send_text(&text) {
                    if let Ok(wire) = frame.encode() {
                        if let Ok(decoded) = DataChannelFrame::decode(&wire) {
                            let _ = dc.receive_frame(decoded);
                        }
                    }
                }
            }
            2 => {
                let payload = cur.next_bytes(32);
                if let Ok(frame) = dc.send_binary(&payload) {
                    if let Ok(wire) = frame.encode() {
                        let _ = DataChannelFrame::decode(&wire);
                    }
                }
            }
            3 => {
                // Synthetic received frame (potentially out-of-order, duplicate, or wrong stream_id).
                let sid = if cur.next_bool() {
                    stream_id
                } else {
                    cur.next_u16()
                };
                let ssn = cur.next_u8() as u16;
                let ppid = ALL_PPIDS[(cur.next_u8() as usize) % ALL_PPIDS.len()];
                let unordered = cur.next_bool();
                let payload = cur.next_bytes(24);
                let frame = DataChannelFrame {
                    stream_id: sid,
                    ssn,
                    ppid,
                    unordered,
                    payload,
                };
                let _ = dc.receive_frame(frame);
            }
            4 => {
                let _ = dc.buffered_rx_count();
            }
            5 => {
                let _ = dc.close();
            }
            _ => {
                dc.mark_closed();
            }
        }
    }
}

fn fuzz_webauthn_parsing(data: &[u8]) {
    // 1. Direct AuthenticatorData binary parse -> encode -> re-parse.
    if let Ok(auth_data) = AuthenticatorData::parse(data) {
        let _ = auth_data.flags.validate();
        let _ = auth_data.flags.up();
        let _ = auth_data.flags.uv();
        let _ = auth_data.flags.be();
        let _ = auth_data.flags.bs();
        let _ = auth_data.flags.at();
        let _ = auth_data.flags.ed();
        if let Ok(encoded) = auth_data.encode() {
            let _ = AuthenticatorData::parse(&encoded);
        }
    }

    // 2. Hashing and Base64URL encoding.
    let _ = sha256(data);
    let _ = base64url_encode(data);

    let mut cur = ByteCursor::new(data);

    // 3. RP ID / Origin validation with raw and structured strings.
    let raw_origin = cur.next_utf8_lossy(48);
    let raw_rp = cur.next_utf8_lossy(32);
    let _ = validate_rp_id(&raw_origin, None);
    let _ = validate_rp_id(&raw_origin, Some(&raw_rp));
    let _ = rp_id_hash(&raw_rp);

    let schemes = ["https", "http", "ftp", "javascript", ""];
    let hosts = [
        "example.com",
        "login.example.com",
        "sub.app.co.uk",
        "localhost",
        "dev.localhost",
        "127.0.0.1",
        "[::1]",
        "user.github.io",
        "badexample.com",
    ];
    let rps = [
        None,
        Some("example.com"),
        Some("co.uk"),
        Some("com"),
        Some("localhost"),
        Some("github.io"),
        Some("Example.COM"),
        Some(""),
    ];
    let scheme = schemes[(cur.next_u8() as usize) % schemes.len()];
    let host = hosts[(cur.next_u8() as usize) % hosts.len()];
    let origin = if cur.next_bool() {
        format!("{}://{}:{}", scheme, host, cur.next_u16())
    } else {
        format!("{}://{}", scheme, host)
    };
    let rp = rps[(cur.next_u8() as usize) % rps.len()];
    let _ = validate_rp_id(&origin, rp);

    // 4. CollectedClientData JSON & SHA-256.
    let typ = if cur.next_bool() {
        ClientDataType::Create
    } else {
        ClientDataType::Get
    };
    let challenge = cur.next_bytes(32);
    let cd = CollectedClientData::new(typ, challenge, raw_origin, cur.next_bool());
    let _ = cd.to_json();
    let _ = cd.sha256_hash();

    // 5. Structured AuthenticatorData encode/parse with arbitrary flags & CBOR slices.
    let mut flags_byte = cur.next_u8();
    let with_at = (flags_byte & FLAG_AT) != 0;
    let with_ed = (flags_byte & FLAG_ED) != 0;
    let attested = if with_at {
        let cred_id = cur.next_bytes(32);
        let pk_cbor = if cur.next_bool() {
            vec![0xA2, 0x01, 0x02, 0x03, 0x26]
        } else {
            cur.next_bytes(32)
        };
        Some(AttestedCredentialData {
            aaguid: [cur.next_u8(); 16],
            credential_id: cred_id,
            credential_public_key_cbor: pk_cbor,
        })
    } else {
        None
    };
    let ext_cbor = if with_ed {
        if cur.next_bool() {
            Some(vec![0xA1, 0x01, 0xF5])
        } else {
            Some(cur.next_bytes(24))
        }
    } else {
        None
    };
    if cur.next_bool() {
        flags_byte |= FLAG_UP | FLAG_BE | FLAG_BS | FLAG_UV;
    }
    let ad = AuthenticatorData {
        rp_id_hash: rp_id_hash("example.com"),
        flags: AuthenticatorFlags::new(flags_byte),
        sign_count: cur.next_u32(),
        attested_credential_data: attested,
        extensions_cbor: ext_cbor,
    };
    if let Ok(enc) = ad.encode() {
        let _ = AuthenticatorData::parse(&enc);
    }

    // 6. Direct signCount rollback checks.
    for _ in 0..8 {
        let stored = cur.next_u32();
        let received = cur.next_u32();
        let _ = verify_sign_count(stored, received);
    }
    let _ = verify_sign_count(0, 0);
    let _ = verify_sign_count(u32::MAX, u32::MAX);
}

fn fuzz_passkey_vault(data: &[u8]) {
    let mut cur = ByteCursor::new(data);
    let mut vault = PasskeyVault::new();

    let origins = [
        "https://example.com",
        "https://auth.example.com",
        "http://localhost:3000",
        "http://insecure.example.com",
    ];
    let rp_ids = [Some("example.com"), Some("localhost"), Some("com"), None];
    let mut known_creds: Vec<(String, Vec<u8>)> = Vec::new();

    let ops = (cur.next_u8() as usize % 20) + 1;
    for step in 0..ops {
        let origin = origins[(cur.next_u8() as usize) % origins.len()];
        let rp_opt = rp_ids[(cur.next_u8() as usize) % rp_ids.len()];
        let uv_req = ALL_UV_REQS[(cur.next_u8() as usize) % ALL_UV_REQS.len()];
        let rk_req = ALL_RK_REQS[(cur.next_u8() as usize) % ALL_RK_REQS.len()];

        match cur.next_u8() % 5 {
            0 => {
                // Register
                let challenge_len = if cur.next_bool() { 24 } else { cur.next_u8() as usize % 20 };
                let challenge = vec![cur.next_u8(); challenge_len];
                let cred_id = {
                    let b = cur.next_bytes(16);
                    if b.is_empty() {
                        vec![(step as u8).wrapping_add(1)]
                    } else {
                        b
                    }
                };
                let pk_cbor = if cur.next_bool() {
                    vec![0xA2, 0x01, 0x02, 0x03, 0x26]
                } else {
                    cur.next_bytes(16)
                };
                let mut exclude = Vec::new();
                if cur.next_bool() {
                    if let Some((_, existing_id)) = known_creds.first() {
                        exclude.push(PublicKeyCredentialDescriptor {
                            id: existing_id.clone(),
                            transports: vec!["internal".to_string()],
                        });
                    }
                }
                let alg = CoseAlgorithm::from_i32(match cur.next_u8() % 4 {
                    0 => -7,
                    1 => -8,
                    2 => -257,
                    _ => cur.next_u8() as i32,
                });
                let _ = alg.to_i32();
                let opts = PublicKeyCredentialCreationOptions {
                    rp: PublicKeyCredentialRpEntity {
                        id: rp_opt.map(|s| s.to_string()),
                        name: "Example RP".to_string(),
                    },
                    user: PublicKeyCredentialUserEntity {
                        id: vec![cur.next_u8() % 4],
                        name: format!("user{}@example.com", cur.next_u8() % 4),
                        display_name: "Test User".to_string(),
                    },
                    challenge,
                    pub_key_cred_params: vec![PublicKeyCredentialParameters { alg }],
                    timeout_ms: Some(30_000),
                    exclude_credentials: exclude,
                    authenticator_selection: AuthenticatorSelectionCriteria {
                        resident_key: rk_req,
                        user_verification: uv_req,
                    },
                };
                let aaguid = [cur.next_u8(); 16];
                if let Ok((cd, ad)) = vault.register(
                    origin,
                    &opts,
                    cred_id.clone(),
                    pk_cbor,
                    aaguid,
                    cur.next_bool(),
                    cur.next_u64(),
                ) {
                    let _ = cd.sha256_hash();
                    if let Ok(enc) = ad.encode() {
                        let _ = AuthenticatorData::parse(&enc);
                    }
                    if let Ok(canon_rp) = validate_rp_id(origin, rp_opt) {
                        if known_creds.len() < 8 {
                            known_creds.push((canon_rp, cred_id));
                        }
                    }
                }
            }
            1 => {
                // Authenticate
                let challenge = vec![0x42u8; if cur.next_bool() { 16 } else { 8 }];
                let allow = if cur.next_bool() && !known_creds.is_empty() {
                    let idx = (cur.next_u8() as usize) % known_creds.len();
                    vec![PublicKeyCredentialDescriptor {
                        id: known_creds[idx].1.clone(),
                        transports: Vec::new(),
                    }]
                } else {
                    Vec::new()
                };
                let opts = PublicKeyCredentialRequestOptions {
                    challenge,
                    timeout_ms: Some(30_000),
                    rp_id: rp_opt.map(|s| s.to_string()),
                    allow_credentials: allow,
                    user_verification: uv_req,
                };
                if let Ok((cid, cd, ad)) =
                    vault.authenticate(origin, &opts, None, cur.next_bool(), cur.next_u64())
                {
                    let _ = cd.to_json();
                    if let Ok(enc) = ad.encode() {
                        let _ = AuthenticatorData::parse(&enc);
                    }
                    if let Ok(canon_rp) = validate_rp_id(origin, rp_opt) {
                        let _ = vault.get(&canon_rp, &cid);
                    }
                }
            }
            2 => {
                // Verify assertion auth_data (including rollback & flag attacks).
                if !known_creds.is_empty() {
                    let idx = (cur.next_u8() as usize) % known_creds.len();
                    let (ref rp_id, ref cid) = known_creds[idx];
                    let flags = if cur.next_bool() {
                        FLAG_UP | FLAG_UV | FLAG_BE | FLAG_BS
                    } else {
                        cur.next_u8()
                    };
                    let hash = if cur.next_bool() {
                        rp_id_hash(rp_id)
                    } else {
                        [cur.next_u8(); 32]
                    };
                    let ad = AuthenticatorData {
                        rp_id_hash: hash,
                        flags: AuthenticatorFlags::new(flags),
                        sign_count: cur.next_u32(),
                        attested_credential_data: None,
                        extensions_cbor: None,
                    };
                    let _ = vault.verify_assertion_auth_data(rp_id, cid, &ad);
                }
            }
            3 => {
                // Discover & query.
                let rp = rp_opt.unwrap_or("example.com");
                let _ = vault.discover_for_rp(rp);
                let _ = vault.len();
                let _ = vault.is_empty();
            }
            _ => {
                // Remove.
                if !known_creds.is_empty() {
                    let idx = (cur.next_u8() as usize) % known_creds.len();
                    let (ref rp_id, ref cid) = known_creds[idx];
                    let _ = vault.remove(rp_id, cid);
                }
            }
        }
    }
    let _ = cur.remaining();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }
    let capped = if data.len() > MAX_INPUT_LEN {
        &data[..MAX_INPUT_LEN]
    } else {
        data
    };
    let mode = capped[0] % 6;
    let body = &capped[1..];

    match mode {
        0 => fuzz_sdp_and_dtls(body),
        1 => fuzz_ice_checklist(body),
        2 => fuzz_datachannel(body),
        3 => fuzz_webauthn_parsing(body),
        4 => fuzz_passkey_vault(body),
        _ => {
            let half = body.len() / 2;
            fuzz_sdp_and_dtls(&body[..half]);
            fuzz_ice_checklist(body);
            fuzz_datachannel(&body[half..]);
            fuzz_webauthn_parsing(&body[..half]);
            fuzz_passkey_vault(&body[half..]);
        }
    }
});
