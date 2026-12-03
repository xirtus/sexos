// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust WebRTC core (`#![no_std]` + `alloc`):
//! - RFC 4566 / RFC 8866 SDP offer/answer parser & serializer
//! - RFC 8445 ICE candidate priority, foundation grouping, candidate pair checklist,
//!   and connectivity state machine
//! - RFC 5763 / RFC 8122 DTLS-SRTP role negotiation (`actpass`/`active`/`passive`)
//! - RFC 8831 / RFC 8832 SCTP DataChannel message framing & ordered/unordered stream state

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write as _;

/// Maximum accepted SDP input size (256 KiB) to guard against malformed inputs.
pub const MAX_SDP_BYTES: usize = 256 * 1024;
/// Maximum number of media sections in a single SDP session.
pub const MAX_SDP_MEDIA: usize = 64;
/// Maximum ICE component ID per RFC 8445 §5.1.2.1.
pub const MAX_ICE_COMPONENT_ID: u16 = 256;
/// Maximum DataChannel payload size per frame (16 MiB).
pub const MAX_DATACHANNEL_PAYLOAD: usize = 16 * 1024 * 1024;
/// Binary header length for [`DataChannelFrame`] (`stream_id:2 | ssn:2 | ppid:4 | flags:1 | reserved:1 | len:4`).
pub const DATACHANNEL_FRAME_HEADER_LEN: usize = 14;

/// Errors returned by SDP parsing or offer/answer generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SdpError {
    InputTooLarge,
    TooManyMedia,
    InvalidLine,
    MissingVersion,
    UnsupportedVersion(u32),
    MissingOrigin,
    InvalidOrigin,
    MissingSessionName,
    InvalidConnection,
    InvalidTiming,
    InvalidMediaLine,
    InvalidAttribute,
    InvalidCandidate,
    InvalidFingerprint,
    InvalidSetupRole,
    InvalidRtpmap,
    DtlsNegotiationFailed(DtlsError),
}

/// Errors returned by ICE checklist operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IceError {
    PairNotFound,
    InvalidStateTransition,
}

/// Errors returned by DTLS-SRTP setup role negotiation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DtlsError {
    IncompatibleRoles,
    AnswerCannotBeActpass,
    HoldconnNotSupported,
}

/// Errors returned by SCTP DataChannel framing or state machine operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataChannelError {
    NotOpen,
    InvalidStateTransition,
    FrameTooShort,
    FrameTruncated,
    PayloadTooLarge,
    InvalidPpid(u32),
    StreamIdMismatch { expected: u16, actual: u16 },
    InvalidDcepMessage,
}

/// SDP `o=` origin line (RFC 4566 §5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdpOrigin {
    pub username: String,
    pub session_id: String,
    pub session_version: u64,
    pub nettype: String,
    pub addrtype: String,
    pub unicast_address: String,
}

impl SdpOrigin {
    pub fn parse(value: &str) -> Result<Self, SdpError> {
        let mut parts = value.split_whitespace();
        let username = parts.next().ok_or(SdpError::InvalidOrigin)?;
        let session_id = parts.next().ok_or(SdpError::InvalidOrigin)?;
        let session_version = parts
            .next()
            .ok_or(SdpError::InvalidOrigin)?
            .parse::<u64>()
            .map_err(|_| SdpError::InvalidOrigin)?;
        let nettype = parts.next().ok_or(SdpError::InvalidOrigin)?;
        let addrtype = parts.next().ok_or(SdpError::InvalidOrigin)?;
        let unicast_address = parts.next().ok_or(SdpError::InvalidOrigin)?;
        if parts.next().is_some() {
            return Err(SdpError::InvalidOrigin);
        }
        Ok(Self {
            username: username.to_string(),
            session_id: session_id.to_string(),
            session_version,
            nettype: nettype.to_string(),
            addrtype: addrtype.to_string(),
            unicast_address: unicast_address.to_string(),
        })
    }

    pub fn serialize(&self) -> String {
        format!(
            "{} {} {} {} {} {}",
            self.username,
            self.session_id,
            self.session_version,
            self.nettype,
            self.addrtype,
            self.unicast_address
        )
    }
}

/// SDP `c=` connection data (RFC 4566 §5.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdpConnection {
    pub nettype: String,
    pub addrtype: String,
    pub address: String,
}

impl SdpConnection {
    pub fn parse(value: &str) -> Result<Self, SdpError> {
        let mut parts = value.split_whitespace();
        let nettype = parts.next().ok_or(SdpError::InvalidConnection)?;
        let addrtype = parts.next().ok_or(SdpError::InvalidConnection)?;
        let address = parts.next().ok_or(SdpError::InvalidConnection)?;
        if parts.next().is_some() {
            return Err(SdpError::InvalidConnection);
        }
        Ok(Self {
            nettype: nettype.to_string(),
            addrtype: addrtype.to_string(),
            address: address.to_string(),
        })
    }

    pub fn serialize(&self) -> String {
        format!("{} {} {}", self.nettype, self.addrtype, self.address)
    }
}

/// SDP `t=` timing line (RFC 4566 §5.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SdpTiming {
    pub start: u64,
    pub stop: u64,
}

impl Default for SdpTiming {
    fn default() -> Self {
        Self { start: 0, stop: 0 }
    }
}

impl SdpTiming {
    pub fn parse(value: &str) -> Result<Self, SdpError> {
        let mut parts = value.split_whitespace();
        let start = parts
            .next()
            .ok_or(SdpError::InvalidTiming)?
            .parse::<u64>()
            .map_err(|_| SdpError::InvalidTiming)?;
        let stop = parts
            .next()
            .ok_or(SdpError::InvalidTiming)?
            .parse::<u64>()
            .map_err(|_| SdpError::InvalidTiming)?;
        if parts.next().is_some() {
            return Err(SdpError::InvalidTiming);
        }
        Ok(Self { start, stop })
    }
}

/// SDP media type from an `m=` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaKind {
    Audio,
    Video,
    Application,
    Other(String),
}

impl MediaKind {
    pub fn parse(s: &str) -> Self {
        match s {
            "audio" => Self::Audio,
            "video" => Self::Video,
            "application" => Self::Application,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Application => "application",
            Self::Other(s) => s.as_str(),
        }
    }
}

/// SDP media direction attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaDirection {
    SendRecv,
    SendOnly,
    RecvOnly,
    Inactive,
}

impl MediaDirection {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sendrecv" => Some(Self::SendRecv),
            "sendonly" => Some(Self::SendOnly),
            "recvonly" => Some(Self::RecvOnly),
            "inactive" => Some(Self::Inactive),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SendRecv => "sendrecv",
            Self::SendOnly => "sendonly",
            Self::RecvOnly => "recvonly",
            Self::Inactive => "inactive",
        }
    }

    /// Returns the matching direction for an SDP answer.
    pub fn answer_direction(self) -> Self {
        match self {
            Self::SendRecv => Self::SendRecv,
            Self::SendOnly => Self::RecvOnly,
            Self::RecvOnly => Self::SendOnly,
            Self::Inactive => Self::Inactive,
        }
    }
}

/// SDP `a=setup:` DTLS setup attribute (RFC 4145 / RFC 5763).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DtlsSetupRole {
    Actpass,
    Active,
    Passive,
    Holdconn,
}

impl DtlsSetupRole {
    pub fn parse(s: &str) -> Result<Self, SdpError> {
        match s {
            "actpass" => Ok(Self::Actpass),
            "active" => Ok(Self::Active),
            "passive" => Ok(Self::Passive),
            "holdconn" => Ok(Self::Holdconn),
            _ => Err(SdpError::InvalidSetupRole),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Actpass => "actpass",
            Self::Active => "active",
            Self::Passive => "passive",
            Self::Holdconn => "holdconn",
        }
    }
}

/// Negotiated DTLS handshake role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DtlsRole {
    Client,
    Server,
}

/// Negotiates `(offerer_role, answerer_role)` from SDP `a=setup` values per RFC 5763 §5.
pub fn negotiate_dtls_role(
    offer: DtlsSetupRole,
    answer: DtlsSetupRole,
) -> Result<(DtlsRole, DtlsRole), DtlsError> {
    if offer == DtlsSetupRole::Holdconn || answer == DtlsSetupRole::Holdconn {
        return Err(DtlsError::HoldconnNotSupported);
    }
    if answer == DtlsSetupRole::Actpass {
        return Err(DtlsError::AnswerCannotBeActpass);
    }
    match (offer, answer) {
        (DtlsSetupRole::Actpass, DtlsSetupRole::Active) => Ok((DtlsRole::Server, DtlsRole::Client)),
        (DtlsSetupRole::Actpass, DtlsSetupRole::Passive) => Ok((DtlsRole::Client, DtlsRole::Server)),
        (DtlsSetupRole::Active, DtlsSetupRole::Passive) => Ok((DtlsRole::Client, DtlsRole::Server)),
        (DtlsSetupRole::Passive, DtlsSetupRole::Active) => Ok((DtlsRole::Server, DtlsRole::Client)),
        _ => Err(DtlsError::IncompatibleRoles),
    }
}

/// Selects the default answerer `a=setup` attribute for a given offerer `a=setup`.
pub fn default_answer_setup(offer: DtlsSetupRole) -> Result<DtlsSetupRole, DtlsError> {
    match offer {
        DtlsSetupRole::Actpass | DtlsSetupRole::Passive => Ok(DtlsSetupRole::Active),
        DtlsSetupRole::Active => Ok(DtlsSetupRole::Passive),
        DtlsSetupRole::Holdconn => Err(DtlsError::HoldconnNotSupported),
    }
}

/// SDP `a=fingerprint:` attribute (RFC 8122).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DtlsFingerprint {
    pub hash_func: String,
    pub digest: Vec<u8>,
}

impl DtlsFingerprint {
    pub fn parse(value: &str) -> Result<Self, SdpError> {
        let mut parts = value.split_whitespace();
        let hash_func = parts.next().ok_or(SdpError::InvalidFingerprint)?;
        let hex_str = parts.next().ok_or(SdpError::InvalidFingerprint)?;
        if parts.next().is_some() || hash_func.is_empty() || hex_str.is_empty() {
            return Err(SdpError::InvalidFingerprint);
        }
        let mut digest = Vec::new();
        for seg in hex_str.split(':') {
            if seg.len() != 2 {
                return Err(SdpError::InvalidFingerprint);
            }
            let b = u8::from_str_radix(seg, 16).map_err(|_| SdpError::InvalidFingerprint)?;
            digest.push(b);
        }
        if digest.is_empty() {
            return Err(SdpError::InvalidFingerprint);
        }
        Ok(Self {
            hash_func: hash_func.to_ascii_lowercase(),
            digest,
        })
    }

    pub fn serialize(&self) -> String {
        let mut out = String::with_capacity(self.hash_func.len() + 1 + self.digest.len() * 3);
        out.push_str(&self.hash_func);
        out.push(' ');
        for (i, b) in self.digest.iter().enumerate() {
            if i > 0 {
                out.push(':');
            }
            let _ = write!(&mut out, "{:02X}", b);
        }
        out
    }
}

/// SDP `a=rtpmap:<payload> <encoding>/<clock>[/<params>]` attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtpMap {
    pub payload_type: u8,
    pub encoding_name: String,
    pub clock_rate: u32,
    pub encoding_params: Option<String>,
}

impl RtpMap {
    pub fn parse(value: &str) -> Result<Self, SdpError> {
        let mut parts = value.split_whitespace();
        let pt_str = parts.next().ok_or(SdpError::InvalidRtpmap)?;
        let codec_str = parts.next().ok_or(SdpError::InvalidRtpmap)?;
        if parts.next().is_some() {
            return Err(SdpError::InvalidRtpmap);
        }
        let payload_type = pt_str.parse::<u8>().map_err(|_| SdpError::InvalidRtpmap)?;
        let mut codec_parts = codec_str.split('/');
        let encoding_name = codec_parts.next().ok_or(SdpError::InvalidRtpmap)?;
        if encoding_name.is_empty() {
            return Err(SdpError::InvalidRtpmap);
        }
        let clock_rate = codec_parts
            .next()
            .ok_or(SdpError::InvalidRtpmap)?
            .parse::<u32>()
            .map_err(|_| SdpError::InvalidRtpmap)?;
        let encoding_params = match codec_parts.next() {
            Some(p) if !p.is_empty() => Some(p.to_string()),
            Some(_) => return Err(SdpError::InvalidRtpmap),
            None => None,
        };
        if codec_parts.next().is_some() {
            return Err(SdpError::InvalidRtpmap);
        }
        Ok(Self {
            payload_type,
            encoding_name: encoding_name.to_string(),
            clock_rate,
            encoding_params,
        })
    }

    pub fn serialize(&self) -> String {
        match &self.encoding_params {
            Some(p) => format!(
                "{} {}/{}/{}",
                self.payload_type, self.encoding_name, self.clock_rate, p
            ),
            None => format!(
                "{} {}/{}",
                self.payload_type, self.encoding_name, self.clock_rate
            ),
        }
    }
}

/// SDP `a=fmtp:<payload> <parameters>` attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fmtp {
    pub payload_type: u8,
    pub parameters: String,
}

impl Fmtp {
    pub fn parse(value: &str) -> Result<Self, SdpError> {
        let (pt_str, params) = value.split_once(' ').ok_or(SdpError::InvalidAttribute)?;
        let payload_type = pt_str
            .parse::<u8>()
            .map_err(|_| SdpError::InvalidAttribute)?;
        if params.is_empty() {
            return Err(SdpError::InvalidAttribute);
        }
        Ok(Self {
            payload_type,
            parameters: params.to_string(),
        })
    }

    pub fn serialize(&self) -> String {
        format!("{} {}", self.payload_type, self.parameters)
    }
}

/// ICE candidate type (RFC 8445 §5.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IceCandidateType {
    Host,
    Prflx,
    Srflx,
    Relay,
}

impl IceCandidateType {
    /// Recommended RFC 8445 §5.1.2.2 type preference values (0..=126).
    pub const fn type_preference(self) -> u8 {
        match self {
            Self::Host => 126,
            Self::Prflx => 110,
            Self::Srflx => 100,
            Self::Relay => 0,
        }
    }

    pub fn parse(s: &str) -> Result<Self, SdpError> {
        match s {
            "host" => Ok(Self::Host),
            "srflx" => Ok(Self::Srflx),
            "prflx" => Ok(Self::Prflx),
            "relay" => Ok(Self::Relay),
            _ => Err(SdpError::InvalidCandidate),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Srflx => "srflx",
            Self::Prflx => "prflx",
            Self::Relay => "relay",
        }
    }
}

/// ICE candidate transport protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IceTransport {
    Udp,
    Tcp,
}

impl IceTransport {
    pub fn parse(s: &str) -> Result<Self, SdpError> {
        if s.eq_ignore_ascii_case("udp") {
            Ok(Self::Udp)
        } else if s.eq_ignore_ascii_case("tcp") {
            Ok(Self::Tcp)
        } else {
            Err(SdpError::InvalidCandidate)
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Udp => "udp",
            Self::Tcp => "tcp",
        }
    }
}

/// Calculates RFC 8445 §5.1.2.1 candidate priority:
/// `priority = (2^24) * type_pref + (2^8) * local_pref + (256 - component_id)`.
pub const fn ice_candidate_priority(
    typ: IceCandidateType,
    local_pref: u16,
    component_id: u16,
) -> u32 {
    let type_pref = typ.type_preference() as u32;
    let comp = if component_id == 0 {
        1
    } else if component_id > MAX_ICE_COMPONENT_ID {
        MAX_ICE_COMPONENT_ID
    } else {
        component_id
    };
    (type_pref << 24) | ((local_pref as u32) << 8) | ((256 - comp) as u32)
}

/// Calculates RFC 8445 §6.1.2.3 candidate pair priority:
/// `pair_priority = 2^32 * min(G, D) + 2 * max(G, D) + (if G > D { 1 } else { 0 })`.
pub const fn ice_pair_priority(controlling_prio: u32, controlled_prio: u32) -> u64 {
    let g = controlling_prio as u64;
    let d = controlled_prio as u64;
    let (min_v, max_v, tie) = if g > d {
        (d, g, 1u64)
    } else {
        (g, d, 0u64)
    };
    (min_v << 32) + (max_v << 1) + tie
}

/// SDP `a=candidate:` attribute (RFC 8839 §5.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceCandidate {
    pub foundation: String,
    pub component: u16,
    pub transport: IceTransport,
    pub priority: u32,
    pub address: String,
    pub port: u16,
    pub typ: IceCandidateType,
    pub related_address: Option<String>,
    pub related_port: Option<u16>,
}

impl IceCandidate {
    pub fn new(
        foundation: impl Into<String>,
        component: u16,
        transport: IceTransport,
        local_pref: u16,
        address: impl Into<String>,
        port: u16,
        typ: IceCandidateType,
    ) -> Self {
        Self {
            foundation: foundation.into(),
            component,
            transport,
            priority: ice_candidate_priority(typ, local_pref, component),
            address: address.into(),
            port,
            typ,
            related_address: None,
            related_port: None,
        }
    }

    pub fn parse(value: &str) -> Result<Self, SdpError> {
        let mut parts = value.split_whitespace();
        let foundation = parts.next().ok_or(SdpError::InvalidCandidate)?;
        if foundation.is_empty() || foundation.len() > 32 {
            return Err(SdpError::InvalidCandidate);
        }
        let component = parts
            .next()
            .ok_or(SdpError::InvalidCandidate)?
            .parse::<u16>()
            .map_err(|_| SdpError::InvalidCandidate)?;
        if component == 0 || component > MAX_ICE_COMPONENT_ID {
            return Err(SdpError::InvalidCandidate);
        }
        let transport = IceTransport::parse(parts.next().ok_or(SdpError::InvalidCandidate)?)?;
        let priority = parts
            .next()
            .ok_or(SdpError::InvalidCandidate)?
            .parse::<u32>()
            .map_err(|_| SdpError::InvalidCandidate)?;
        let address = parts.next().ok_or(SdpError::InvalidCandidate)?;
        if address.is_empty() {
            return Err(SdpError::InvalidCandidate);
        }
        let port = parts
            .next()
            .ok_or(SdpError::InvalidCandidate)?
            .parse::<u16>()
            .map_err(|_| SdpError::InvalidCandidate)?;
        let typ_kw = parts.next().ok_or(SdpError::InvalidCandidate)?;
        if typ_kw != "typ" {
            return Err(SdpError::InvalidCandidate);
        }
        let typ = IceCandidateType::parse(parts.next().ok_or(SdpError::InvalidCandidate)?)?;

        let mut related_address = None;
        let mut related_port = None;
        while let Some(key) = parts.next() {
            let val = parts.next().ok_or(SdpError::InvalidCandidate)?;
            match key {
                "raddr" => related_address = Some(val.to_string()),
                "rport" => {
                    related_port =
                        Some(val.parse::<u16>().map_err(|_| SdpError::InvalidCandidate)?);
                }
                _ => {}
            }
        }

        Ok(Self {
            foundation: foundation.to_string(),
            component,
            transport,
            priority,
            address: address.to_string(),
            port,
            typ,
            related_address,
            related_port,
        })
    }

    pub fn serialize(&self) -> String {
        let mut out = format!(
            "{} {} {} {} {} {} typ {}",
            self.foundation,
            self.component,
            self.transport.as_str(),
            self.priority,
            self.address,
            self.port,
            self.typ.as_str()
        );
        if let Some(ref raddr) = self.related_address {
            let _ = write!(&mut out, " raddr {}", raddr);
        }
        if let Some(rport) = self.related_port {
            let _ = write!(&mut out, " rport {}", rport);
        }
        out
    }
}

/// SDP media description (`m=` section).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdpMedia {
    pub kind: MediaKind,
    pub port: u16,
    pub proto: String,
    pub fmts: Vec<String>,
    pub connection: Option<SdpConnection>,
    pub mid: Option<String>,
    pub direction: Option<MediaDirection>,
    pub ice_ufrag: Option<String>,
    pub ice_pwd: Option<String>,
    pub fingerprint: Option<DtlsFingerprint>,
    pub setup: Option<DtlsSetupRole>,
    pub rtpmaps: Vec<RtpMap>,
    pub fmtps: Vec<Fmtp>,
    pub candidates: Vec<IceCandidate>,
    pub extra_attributes: Vec<(String, Option<String>)>,
}

impl SdpMedia {
    pub fn parse_m_line(value: &str) -> Result<Self, SdpError> {
        let mut parts = value.split_whitespace();
        let kind = MediaKind::parse(parts.next().ok_or(SdpError::InvalidMediaLine)?);
        let port = parts
            .next()
            .ok_or(SdpError::InvalidMediaLine)?
            .parse::<u16>()
            .map_err(|_| SdpError::InvalidMediaLine)?;
        let proto = parts.next().ok_or(SdpError::InvalidMediaLine)?;
        let fmts: Vec<String> = parts.map(|s| s.to_string()).collect();
        if proto.is_empty() || fmts.is_empty() {
            return Err(SdpError::InvalidMediaLine);
        }
        Ok(Self {
            kind,
            port,
            proto: proto.to_string(),
            fmts,
            connection: None,
            mid: None,
            direction: None,
            ice_ufrag: None,
            ice_pwd: None,
            fingerprint: None,
            setup: None,
            rtpmaps: Vec::new(),
            fmtps: Vec::new(),
            candidates: Vec::new(),
            extra_attributes: Vec::new(),
        })
    }

    fn apply_attribute(&mut self, attr: &str) -> Result<(), SdpError> {
        if let Some(dir) = MediaDirection::parse(attr) {
            self.direction = Some(dir);
            return Ok(());
        }
        if let Some((key, val)) = attr.split_once(':') {
            match key {
                "mid" => self.mid = Some(val.to_string()),
                "ice-ufrag" => {
                    if val.is_empty() {
                        return Err(SdpError::InvalidAttribute);
                    }
                    self.ice_ufrag = Some(val.to_string());
                }
                "ice-pwd" => {
                    if val.is_empty() {
                        return Err(SdpError::InvalidAttribute);
                    }
                    self.ice_pwd = Some(val.to_string());
                }
                "fingerprint" => self.fingerprint = Some(DtlsFingerprint::parse(val)?),
                "setup" => self.setup = Some(DtlsSetupRole::parse(val)?),
                "rtpmap" => self.rtpmaps.push(RtpMap::parse(val)?),
                "fmtp" => self.fmtps.push(Fmtp::parse(val)?),
                "candidate" => self.candidates.push(IceCandidate::parse(val)?),
                _ => self
                    .extra_attributes
                    .push((key.to_string(), Some(val.to_string()))),
            }
        } else {
            if attr.is_empty() {
                return Err(SdpError::InvalidAttribute);
            }
            self.extra_attributes.push((attr.to_string(), None));
        }
        Ok(())
    }

    fn serialize_into(&self, out: &mut String) {
        let _ = write!(out, "m={} {} {}", self.kind.as_str(), self.port, self.proto);
        for fmt in &self.fmts {
            out.push(' ');
            out.push_str(fmt);
        }
        out.push_str("\r\n");

        if let Some(ref c) = self.connection {
            let _ = write!(out, "c={}\r\n", c.serialize());
        }
        if let Some(ref ufrag) = self.ice_ufrag {
            let _ = write!(out, "a=ice-ufrag:{}\r\n", ufrag);
        }
        if let Some(ref pwd) = self.ice_pwd {
            let _ = write!(out, "a=ice-pwd:{}\r\n", pwd);
        }
        if let Some(ref fp) = self.fingerprint {
            let _ = write!(out, "a=fingerprint:{}\r\n", fp.serialize());
        }
        if let Some(setup) = self.setup {
            let _ = write!(out, "a=setup:{}\r\n", setup.as_str());
        }
        if let Some(ref mid) = self.mid {
            let _ = write!(out, "a=mid:{}\r\n", mid);
        }
        if let Some(dir) = self.direction {
            let _ = write!(out, "a={}\r\n", dir.as_str());
        }
        for rtpmap in &self.rtpmaps {
            let _ = write!(out, "a=rtpmap:{}\r\n", rtpmap.serialize());
        }
        for fmtp in &self.fmtps {
            let _ = write!(out, "a=fmtp:{}\r\n", fmtp.serialize());
        }
        for cand in &self.candidates {
            let _ = write!(out, "a=candidate:{}\r\n", cand.serialize());
        }
        for (k, v) in &self.extra_attributes {
            match v {
                Some(val) => {
                    let _ = write!(out, "a={}:{}\r\n", k, val);
                }
                None => {
                    let _ = write!(out, "a={}\r\n", k);
                }
            }
        }
    }
}

/// Complete RFC 4566 / RFC 8866 SDP session description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdpSession {
    pub version: u32,
    pub origin: SdpOrigin,
    pub session_name: String,
    pub connection: Option<SdpConnection>,
    pub timing: SdpTiming,
    pub ice_ufrag: Option<String>,
    pub ice_pwd: Option<String>,
    pub fingerprint: Option<DtlsFingerprint>,
    pub setup: Option<DtlsSetupRole>,
    pub extra_attributes: Vec<(String, Option<String>)>,
    pub media: Vec<SdpMedia>,
}

impl SdpSession {
    /// Parses an SDP offer or answer string (supporting `\r\n` or `\n` line endings).
    pub fn parse(input: &str) -> Result<Self, SdpError> {
        if input.len() > MAX_SDP_BYTES {
            return Err(SdpError::InputTooLarge);
        }

        let mut version: Option<u32> = None;
        let mut origin: Option<SdpOrigin> = None;
        let mut session_name: Option<String> = None;
        let mut connection: Option<SdpConnection> = None;
        let mut timing: SdpTiming = SdpTiming::default();
        let mut ice_ufrag: Option<String> = None;
        let mut ice_pwd: Option<String> = None;
        let mut fingerprint: Option<DtlsFingerprint> = None;
        let mut setup: Option<DtlsSetupRole> = None;
        let mut extra_attributes: Vec<(String, Option<String>)> = Vec::new();
        let mut media: Vec<SdpMedia> = Vec::new();

        for raw_line in input.lines() {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if line.is_empty() {
                continue;
            }
            let bytes = line.as_bytes();
            if bytes.len() < 2 || bytes[1] != b'=' {
                return Err(SdpError::InvalidLine);
            }
            let field = bytes[0] as char;
            let value = &line[2..];

            if let Some(current_media) = media.last_mut() {
                match field {
                    'm' => {
                        if media.len() >= MAX_SDP_MEDIA {
                            return Err(SdpError::TooManyMedia);
                        }
                        media.push(SdpMedia::parse_m_line(value)?);
                    }
                    'c' => current_media.connection = Some(SdpConnection::parse(value)?),
                    'a' => current_media.apply_attribute(value)?,
                    'b' | 'i' | 'k' => {}
                    _ => return Err(SdpError::InvalidLine),
                }
            } else {
                match field {
                    'v' => {
                        let v = value.parse::<u32>().map_err(|_| SdpError::InvalidLine)?;
                        if v != 0 {
                            return Err(SdpError::UnsupportedVersion(v));
                        }
                        version = Some(v);
                    }
                    'o' => origin = Some(SdpOrigin::parse(value)?),
                    's' => session_name = Some(value.to_string()),
                    'c' => connection = Some(SdpConnection::parse(value)?),
                    't' => timing = SdpTiming::parse(value)?,
                    'm' => {
                        if media.len() >= MAX_SDP_MEDIA {
                            return Err(SdpError::TooManyMedia);
                        }
                        media.push(SdpMedia::parse_m_line(value)?);
                    }
                    'a' => {
                        if let Some((key, val)) = value.split_once(':') {
                            match key {
                                "ice-ufrag" => {
                                    if val.is_empty() {
                                        return Err(SdpError::InvalidAttribute);
                                    }
                                    ice_ufrag = Some(val.to_string());
                                }
                                "ice-pwd" => {
                                    if val.is_empty() {
                                        return Err(SdpError::InvalidAttribute);
                                    }
                                    ice_pwd = Some(val.to_string());
                                }
                                "fingerprint" => fingerprint = Some(DtlsFingerprint::parse(val)?),
                                "setup" => setup = Some(DtlsSetupRole::parse(val)?),
                                _ => extra_attributes.push((key.to_string(), Some(val.to_string()))),
                            }
                        } else {
                            if value.is_empty() {
                                return Err(SdpError::InvalidAttribute);
                            }
                            extra_attributes.push((value.to_string(), None));
                        }
                    }
                    'i' | 'u' | 'e' | 'p' | 'b' | 'z' | 'k' | 'r' => {}
                    _ => return Err(SdpError::InvalidLine),
                }
            }
        }

        let version = version.ok_or(SdpError::MissingVersion)?;
        let origin = origin.ok_or(SdpError::MissingOrigin)?;
        let session_name = session_name.ok_or(SdpError::MissingSessionName)?;

        Ok(Self {
            version,
            origin,
            session_name,
            connection,
            timing,
            ice_ufrag,
            ice_pwd,
            fingerprint,
            setup,
            extra_attributes,
            media,
        })
    }

    /// Serializes this SDP session into canonical CRLF (`\r\n`) wire format.
    pub fn serialize(&self) -> String {
        let mut out = String::new();
        let _ = write!(out, "v={}\r\n", self.version);
        let _ = write!(out, "o={}\r\n", self.origin.serialize());
        let _ = write!(out, "s={}\r\n", self.session_name);
        if let Some(ref c) = self.connection {
            let _ = write!(out, "c={}\r\n", c.serialize());
        }
        let _ = write!(out, "t={} {}\r\n", self.timing.start, self.timing.stop);
        if let Some(ref ufrag) = self.ice_ufrag {
            let _ = write!(out, "a=ice-ufrag:{}\r\n", ufrag);
        }
        if let Some(ref pwd) = self.ice_pwd {
            let _ = write!(out, "a=ice-pwd:{}\r\n", pwd);
        }
        if let Some(ref fp) = self.fingerprint {
            let _ = write!(out, "a=fingerprint:{}\r\n", fp.serialize());
        }
        if let Some(setup) = self.setup {
            let _ = write!(out, "a=setup:{}\r\n", setup.as_str());
        }
        for (k, v) in &self.extra_attributes {
            match v {
                Some(val) => {
                    let _ = write!(out, "a={}:{}\r\n", k, val);
                }
                None => {
                    let _ = write!(out, "a={}\r\n", k);
                }
            }
        }
        for m in &self.media {
            m.serialize_into(&mut out);
        }
        out
    }

    /// Generates an SDP answer from an offer, negotiating DTLS setup roles and media directions.
    pub fn create_answer(
        &self,
        answer_origin: SdpOrigin,
        local_ufrag: &str,
        local_pwd: &str,
        local_fingerprint: DtlsFingerprint,
    ) -> Result<Self, SdpError> {
        let session_setup = match self.setup {
            Some(s) => Some(default_answer_setup(s).map_err(SdpError::DtlsNegotiationFailed)?),
            None => None,
        };

        let mut answer_media = Vec::with_capacity(self.media.len());
        for offer_m in &self.media {
            let effective_offer_setup = offer_m.setup.or(self.setup).unwrap_or(DtlsSetupRole::Actpass);
            let answer_setup =
                default_answer_setup(effective_offer_setup).map_err(SdpError::DtlsNegotiationFailed)?;
            answer_media.push(SdpMedia {
                kind: offer_m.kind.clone(),
                port: offer_m.port,
                proto: offer_m.proto.clone(),
                fmts: offer_m.fmts.clone(),
                connection: offer_m.connection.clone(),
                mid: offer_m.mid.clone(),
                direction: offer_m.direction.map(MediaDirection::answer_direction),
                ice_ufrag: Some(local_ufrag.to_string()),
                ice_pwd: Some(local_pwd.to_string()),
                fingerprint: Some(local_fingerprint.clone()),
                setup: Some(answer_setup),
                rtpmaps: offer_m.rtpmaps.clone(),
                fmtps: offer_m.fmtps.clone(),
                candidates: Vec::new(),
                extra_attributes: Vec::new(),
            });
        }

        Ok(Self {
            version: 0,
            origin: answer_origin,
            session_name: self.session_name.clone(),
            connection: self.connection.clone(),
            timing: self.timing,
            ice_ufrag: None,
            ice_pwd: None,
            fingerprint: None,
            setup: session_setup,
            extra_attributes: self.extra_attributes.clone(),
            media: answer_media,
        })
    }
}

/// ICE agent role (RFC 8445 §6.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IceRole {
    Controlling,
    Controlled,
}

/// RFC 8445 §6.1.2.6 candidate pair state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IcePairState {
    Frozen,
    Waiting,
    InProgress,
    Succeeded,
    Failed,
}

/// An ICE candidate pair in a checklist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceCandidatePair {
    pub local: IceCandidate,
    pub remote: IceCandidate,
    pub priority: u64,
    pub foundation_key: (String, String),
    pub state: IcePairState,
    pub nominated: bool,
}

/// RFC 8445 ICE candidate pair checklist & connectivity state machine.
#[derive(Debug, Clone)]
pub struct IceChecklist {
    pub role: IceRole,
    pub pairs: Vec<IceCandidatePair>,
}

impl IceChecklist {
    pub fn new(role: IceRole) -> Self {
        Self {
            role,
            pairs: Vec::new(),
        }
    }

    /// Forms, prioritizes, deduplicates, and foundation-initializes candidate pairs.
    pub fn form_pairs(&mut self, locals: &[IceCandidate], remotes: &[IceCandidate]) {
        self.pairs.clear();
        for local in locals {
            for remote in remotes {
                if local.component != remote.component || local.transport != remote.transport {
                    continue;
                }
                let priority = match self.role {
                    IceRole::Controlling => ice_pair_priority(local.priority, remote.priority),
                    IceRole::Controlled => ice_pair_priority(remote.priority, local.priority),
                };
                self.pairs.push(IceCandidatePair {
                    local: local.clone(),
                    remote: remote.clone(),
                    priority,
                    foundation_key: (local.foundation.clone(), remote.foundation.clone()),
                    state: IcePairState::Frozen,
                    nominated: false,
                });
            }
        }

        // Sort descending by pair priority (RFC 8445 §6.1.2.3).
        self.pairs.sort_by(|a, b| b.priority.cmp(&a.priority));

        // Prune duplicate (local endpoint, remote endpoint) pairs, keeping highest priority.
        let mut deduped: Vec<IceCandidatePair> = Vec::with_capacity(self.pairs.len());
        for pair in self.pairs.drain(..) {
            let dup = deduped.iter().any(|existing| {
                existing.local.address == pair.local.address
                    && existing.local.port == pair.local.port
                    && existing.remote.address == pair.remote.address
                    && existing.remote.port == pair.remote.port
                    && existing.local.component == pair.local.component
            });
            if !dup {
                deduped.push(pair);
            }
        }
        self.pairs = deduped;

        // Per RFC 8445 §6.1.2.6: for each unique foundation group, set the highest-priority
        // (first) pair to Waiting; all subsequent pairs in that foundation remain Frozen.
        let mut seen_foundations: Vec<(String, String)> = Vec::new();
        for pair in &mut self.pairs {
            if !seen_foundations.iter().any(|f| f == &pair.foundation_key) {
                seen_foundations.push(pair.foundation_key.clone());
                pair.state = IcePairState::Waiting;
            }
        }
    }

    /// Returns candidate pair indices grouped by `(local.foundation, remote.foundation)`.
    pub fn foundation_groups(&self) -> Vec<((String, String), Vec<usize>)> {
        let mut groups: Vec<((String, String), Vec<usize>)> = Vec::new();
        for (idx, pair) in self.pairs.iter().enumerate() {
            if let Some((_, indices)) = groups.iter_mut().find(|(k, _)| k == &pair.foundation_key) {
                indices.push(idx);
            } else {
                groups.push((pair.foundation_key.clone(), alloc::vec![idx]));
            }
        }
        groups
    }

    /// Selects the next candidate pair to check (highest-priority `Waiting`, else `Frozen`)
    /// and transitions it to `InProgress`.
    pub fn next_check(&mut self) -> Option<usize> {
        if let Some(idx) = self
            .pairs
            .iter()
            .position(|p| p.state == IcePairState::Waiting)
        {
            self.pairs[idx].state = IcePairState::InProgress;
            return Some(idx);
        }
        if let Some(idx) = self
            .pairs
            .iter()
            .position(|p| p.state == IcePairState::Frozen)
        {
            self.pairs[idx].state = IcePairState::InProgress;
            return Some(idx);
        }
        None
    }

    /// Marks an `InProgress` pair as `Succeeded` and unfreezes sibling `Frozen` pairs
    /// sharing the same foundation key to `Waiting`.
    pub fn mark_succeeded(&mut self, index: usize, nominate: bool) -> Result<(), IceError> {
        let pair = self.pairs.get_mut(index).ok_or(IceError::PairNotFound)?;
        if pair.state != IcePairState::InProgress {
            return Err(IceError::InvalidStateTransition);
        }
        pair.state = IcePairState::Succeeded;
        if nominate {
            pair.nominated = true;
        }
        let foundation = pair.foundation_key.clone();
        for other in &mut self.pairs {
            if other.foundation_key == foundation && other.state == IcePairState::Frozen {
                other.state = IcePairState::Waiting;
            }
        }
        Ok(())
    }

    /// Marks an `InProgress` pair as `Failed`.
    pub fn mark_failed(&mut self, index: usize) -> Result<(), IceError> {
        let pair = self.pairs.get_mut(index).ok_or(IceError::PairNotFound)?;
        if pair.state != IcePairState::InProgress {
            return Err(IceError::InvalidStateTransition);
        }
        pair.state = IcePairState::Failed;
        Ok(())
    }

    /// Returns the selected pair: highest-priority nominated `Succeeded` pair,
    /// falling back to highest-priority `Succeeded` pair.
    pub fn selected_pair(&self) -> Option<&IceCandidatePair> {
        self.pairs
            .iter()
            .find(|p| p.state == IcePairState::Succeeded && p.nominated)
            .or_else(|| self.pairs.iter().find(|p| p.state == IcePairState::Succeeded))
    }

    /// Returns `true` if all pairs have reached a terminal state (`Succeeded` or `Failed`).
    pub fn is_complete(&self) -> bool {
        !self.pairs.is_empty()
            && self
                .pairs
                .iter()
                .all(|p| matches!(p.state, IcePairState::Succeeded | IcePairState::Failed))
    }

    /// Returns `true` if all pairs failed and no pair succeeded.
    pub fn is_failed(&self) -> bool {
        self.is_complete() && self.selected_pair().is_none()
    }
}

/// SCTP Payload Protocol Identifiers for WebRTC DataChannels (RFC 8831 §8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DataChannelPpid {
    Dcep = 50,
    String = 51,
    Binary = 53,
    StringEmpty = 56,
    BinaryEmpty = 57,
}

impl DataChannelPpid {
    pub const fn from_u32(v: u32) -> Result<Self, DataChannelError> {
        match v {
            50 => Ok(Self::Dcep),
            51 => Ok(Self::String),
            53 => Ok(Self::Binary),
            56 => Ok(Self::StringEmpty),
            57 => Ok(Self::BinaryEmpty),
            other => Err(DataChannelError::InvalidPpid(other)),
        }
    }
}

/// Configuration for an SCTP WebRTC DataChannel (RFC 8831 / RFC 8832).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataChannelConfig {
    pub stream_id: u16,
    pub label: String,
    pub protocol: String,
    pub ordered: bool,
    pub max_packet_life_time_ms: Option<u16>,
    pub max_retransmits: Option<u16>,
    pub negotiated: bool,
}

impl DataChannelConfig {
    pub fn reliable_ordered(stream_id: u16, label: impl Into<String>) -> Self {
        Self {
            stream_id,
            label: label.into(),
            protocol: String::new(),
            ordered: true,
            max_packet_life_time_ms: None,
            max_retransmits: None,
            negotiated: false,
        }
    }

    /// Encodes a DCEP `DATA_CHANNEL_OPEN` control payload (RFC 8832 §5.1).
    pub fn encode_dcep_open(&self) -> Vec<u8> {
        let channel_type: u8 = match (
            self.ordered,
            self.max_retransmits.is_some(),
            self.max_packet_life_time_ms.is_some(),
        ) {
            (true, false, false) => 0x00,  // DATA_CHANNEL_RELIABLE
            (false, false, false) => 0x80, // DATA_CHANNEL_RELIABLE_UNORDERED
            (true, true, _) => 0x01,       // DATA_CHANNEL_PARTIAL_RELIABLE_REXMIT
            (false, true, _) => 0x81,      // DATA_CHANNEL_PARTIAL_RELIABLE_REXMIT_UNORDERED
            (true, false, true) => 0x02,   // DATA_CHANNEL_PARTIAL_RELIABLE_TIMED
            (false, false, true) => 0x82,  // DATA_CHANNEL_PARTIAL_RELIABLE_TIMED_UNORDERED
        };
        let reliability_param: u32 = self
            .max_retransmits
            .or(self.max_packet_life_time_ms)
            .unwrap_or(0) as u32;
        let label_bytes = self.label.as_bytes();
        let proto_bytes = self.protocol.as_bytes();

        let mut out = Vec::with_capacity(12 + label_bytes.len() + proto_bytes.len());
        out.push(0x03); // Message Type: DATA_CHANNEL_OPEN
        out.push(channel_type);
        out.extend_from_slice(&0u16.to_be_bytes()); // Priority
        out.extend_from_slice(&reliability_param.to_be_bytes());
        out.extend_from_slice(&(label_bytes.len() as u16).to_be_bytes());
        out.extend_from_slice(&(proto_bytes.len() as u16).to_be_bytes());
        out.extend_from_slice(label_bytes);
        out.extend_from_slice(proto_bytes);
        out
    }

    /// Decodes a DCEP `DATA_CHANNEL_OPEN` control payload (RFC 8832 §5.1).
    pub fn decode_dcep_open(stream_id: u16, bytes: &[u8]) -> Result<Self, DataChannelError> {
        if bytes.len() < 12 || bytes[0] != 0x03 {
            return Err(DataChannelError::InvalidDcepMessage);
        }
        let channel_type = bytes[1];
        let reliability_param = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let label_len = u16::from_be_bytes([bytes[8], bytes[9]]) as usize;
        let proto_len = u16::from_be_bytes([bytes[10], bytes[11]]) as usize;
        if bytes.len() != 12 + label_len + proto_len {
            return Err(DataChannelError::InvalidDcepMessage);
        }
        let label = core::str::from_utf8(&bytes[12..12 + label_len])
            .map_err(|_| DataChannelError::InvalidDcepMessage)?
            .to_string();
        let protocol = core::str::from_utf8(&bytes[12 + label_len..])
            .map_err(|_| DataChannelError::InvalidDcepMessage)?
            .to_string();

        let (ordered, max_retransmits, max_packet_life_time_ms) = match channel_type {
            0x00 => (true, None, None),
            0x80 => (false, None, None),
            0x01 => (true, Some(reliability_param as u16), None),
            0x81 => (false, Some(reliability_param as u16), None),
            0x02 => (true, None, Some(reliability_param as u16)),
            0x82 => (false, None, Some(reliability_param as u16)),
            _ => return Err(DataChannelError::InvalidDcepMessage),
        };

        Ok(Self {
            stream_id,
            label,
            protocol,
            ordered,
            max_packet_life_time_ms,
            max_retransmits,
            negotiated: false,
        })
    }
}

/// Lifecycle state of an SCTP DataChannel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataChannelState {
    Connecting,
    Open,
    Closing,
    Closed,
}

/// Framed SCTP DataChannel user message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataChannelFrame {
    pub stream_id: u16,
    pub ssn: u16,
    pub ppid: DataChannelPpid,
    pub unordered: bool,
    pub payload: Vec<u8>,
}

impl DataChannelFrame {
    const FLAG_UNORDERED: u8 = 0x01;

    /// Encodes the frame into a big-endian binary buffer.
    pub fn encode(&self) -> Result<Vec<u8>, DataChannelError> {
        if self.payload.len() > MAX_DATACHANNEL_PAYLOAD {
            return Err(DataChannelError::PayloadTooLarge);
        }
        let mut out = Vec::with_capacity(DATACHANNEL_FRAME_HEADER_LEN + self.payload.len());
        out.extend_from_slice(&self.stream_id.to_be_bytes());
        out.extend_from_slice(&self.ssn.to_be_bytes());
        out.extend_from_slice(&(self.ppid as u32).to_be_bytes());
        out.push(if self.unordered {
            Self::FLAG_UNORDERED
        } else {
            0
        });
        out.push(0); // reserved
        out.extend_from_slice(&(self.payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.payload);
        Ok(out)
    }

    /// Decodes a framed SCTP DataChannel message from bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DataChannelError> {
        if bytes.len() < DATACHANNEL_FRAME_HEADER_LEN {
            return Err(DataChannelError::FrameTooShort);
        }
        let stream_id = u16::from_be_bytes([bytes[0], bytes[1]]);
        let ssn = u16::from_be_bytes([bytes[2], bytes[3]]);
        let ppid_raw = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let ppid = DataChannelPpid::from_u32(ppid_raw)?;
        let flags = bytes[8];
        let unordered = (flags & Self::FLAG_UNORDERED) != 0;
        let len = u32::from_be_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
        if len > MAX_DATACHANNEL_PAYLOAD {
            return Err(DataChannelError::PayloadTooLarge);
        }
        if bytes.len() < DATACHANNEL_FRAME_HEADER_LEN + len {
            return Err(DataChannelError::FrameTruncated);
        }
        let payload = bytes[DATACHANNEL_FRAME_HEADER_LEN..DATACHANNEL_FRAME_HEADER_LEN + len].to_vec();
        Ok(Self {
            stream_id,
            ssn,
            ppid,
            unordered,
            payload,
        })
    }
}

/// SCTP DataChannel stream state machine supporting ordered and unordered delivery.
#[derive(Debug, Clone)]
pub struct DataChannel {
    pub config: DataChannelConfig,
    pub state: DataChannelState,
    next_tx_ssn: u16,
    expected_rx_ssn: u16,
    reorder_buffer: Vec<DataChannelFrame>,
}

impl DataChannel {
    pub fn new(config: DataChannelConfig) -> Self {
        Self {
            config,
            state: DataChannelState::Connecting,
            next_tx_ssn: 0,
            expected_rx_ssn: 0,
            reorder_buffer: Vec::new(),
        }
    }

    pub fn open(&mut self) -> Result<(), DataChannelError> {
        if self.state != DataChannelState::Connecting {
            return Err(DataChannelError::InvalidStateTransition);
        }
        self.state = DataChannelState::Open;
        Ok(())
    }

    pub fn close(&mut self) -> Result<(), DataChannelError> {
        match self.state {
            DataChannelState::Connecting | DataChannelState::Open => {
                self.state = DataChannelState::Closing;
                Ok(())
            }
            DataChannelState::Closing | DataChannelState::Closed => {
                Err(DataChannelError::InvalidStateTransition)
            }
        }
    }

    pub fn mark_closed(&mut self) {
        self.state = DataChannelState::Closed;
        self.reorder_buffer.clear();
    }

    /// Produces a framed UTF-8 text message on this DataChannel.
    pub fn send_text(&mut self, text: &str) -> Result<DataChannelFrame, DataChannelError> {
        let (ppid, payload) = if text.is_empty() {
            (DataChannelPpid::StringEmpty, Vec::new())
        } else {
            (DataChannelPpid::String, text.as_bytes().to_vec())
        };
        self.build_tx_frame(ppid, payload)
    }

    /// Produces a framed binary message on this DataChannel.
    pub fn send_binary(&mut self, data: &[u8]) -> Result<DataChannelFrame, DataChannelError> {
        let (ppid, payload) = if data.is_empty() {
            (DataChannelPpid::BinaryEmpty, Vec::new())
        } else {
            (DataChannelPpid::Binary, data.to_vec())
        };
        self.build_tx_frame(ppid, payload)
    }

    fn build_tx_frame(
        &mut self,
        ppid: DataChannelPpid,
        payload: Vec<u8>,
    ) -> Result<DataChannelFrame, DataChannelError> {
        if self.state != DataChannelState::Open {
            return Err(DataChannelError::NotOpen);
        }
        if payload.len() > MAX_DATACHANNEL_PAYLOAD {
            return Err(DataChannelError::PayloadTooLarge);
        }
        let (ssn, unordered) = if self.config.ordered {
            let s = self.next_tx_ssn;
            self.next_tx_ssn = self.next_tx_ssn.wrapping_add(1);
            (s, false)
        } else {
            (0, true)
        };
        Ok(DataChannelFrame {
            stream_id: self.config.stream_id,
            ssn,
            ppid,
            unordered,
            payload,
        })
    }

    /// Ingests a received SCTP DataChannel frame and returns all frames now ready for
    /// application delivery (immediately for unordered channels, or in-order by `ssn`
    /// for ordered channels).
    pub fn receive_frame(
        &mut self,
        frame: DataChannelFrame,
    ) -> Result<Vec<DataChannelFrame>, DataChannelError> {
        if self.state != DataChannelState::Open {
            return Err(DataChannelError::NotOpen);
        }
        if frame.stream_id != self.config.stream_id {
            return Err(DataChannelError::StreamIdMismatch {
                expected: self.config.stream_id,
                actual: frame.stream_id,
            });
        }
        if !self.config.ordered || frame.unordered {
            return Ok(alloc::vec![frame]);
        }

        // Ordered delivery with reorder buffer.
        if frame.ssn == self.expected_rx_ssn {
            let mut ready = alloc::vec![frame];
            self.expected_rx_ssn = self.expected_rx_ssn.wrapping_add(1);
            while let Some(pos) = self
                .reorder_buffer
                .iter()
                .position(|f| f.ssn == self.expected_rx_ssn)
            {
                let next = self.reorder_buffer.swap_remove(pos);
                ready.push(next);
                self.expected_rx_ssn = self.expected_rx_ssn.wrapping_add(1);
            }
            Ok(ready)
        } else {
            // Buffer future frame (ignore duplicates already buffered).
            if !self.reorder_buffer.iter().any(|f| f.ssn == frame.ssn) {
                self.reorder_buffer.push(frame);
            }
            Ok(Vec::new())
        }
    }

    /// Number of out-of-order frames currently queued awaiting earlier SSNs.
    pub fn buffered_rx_count(&self) -> usize {
        self.reorder_buffer.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_OFFER: &str = "\
v=0\r\n\
o=- 4611731400430051336 2 IN IP4 127.0.0.1\r\n\
s=-\r\n\
t=0 0\r\n\
a=group:BUNDLE 0 1\r\n\
m=audio 9 UDP/TLS/RTP/SAVPF 111\r\n\
c=IN IP4 0.0.0.0\r\n\
a=ice-ufrag:ufragOffer1\r\n\
a=ice-pwd:pwdOffer1234567890123456\r\n\
a=fingerprint:sha-256 AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99\r\n\
a=setup:actpass\r\n\
a=mid:0\r\n\
a=sendonly\r\n\
a=rtpmap:111 opus/48000/2\r\n\
a=fmtp:111 minptime=10;useinbandfec=1\r\n\
a=candidate:1 1 udp 2122260223 192.168.1.10 54321 typ host\r\n\
a=candidate:2 1 udp 1686052607 203.0.113.5 60000 typ srflx raddr 192.168.1.10 rport 54321\r\n\
m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n\
c=IN IP4 0.0.0.0\r\n\
a=ice-ufrag:ufragOffer1\r\n\
a=ice-pwd:pwdOffer1234567890123456\r\n\
a=fingerprint:sha-256 AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99\r\n\
a=setup:actpass\r\n\
a=mid:1\r\n";

    #[test]
    fn sdp_offer_roundtrip_and_answer_generation() {
        let parsed = SdpSession::parse(SAMPLE_OFFER).expect("parse valid offer");
        assert_eq!(parsed.version, 0);
        assert_eq!(parsed.origin.session_version, 2);
        assert_eq!(parsed.media.len(), 2);

        let audio = &parsed.media[0];
        assert_eq!(audio.kind, MediaKind::Audio);
        assert_eq!(audio.ice_ufrag.as_deref(), Some("ufragOffer1"));
        assert_eq!(audio.setup, Some(DtlsSetupRole::Actpass));
        assert_eq!(audio.rtpmaps.len(), 1);
        assert_eq!(audio.rtpmaps[0].encoding_name, "opus");
        assert_eq!(audio.rtpmaps[0].clock_rate, 48000);
        assert_eq!(audio.rtpmaps[0].encoding_params.as_deref(), Some("2"));
        assert_eq!(audio.fmtps.len(), 1);
        assert_eq!(audio.fmtps[0].parameters, "minptime=10;useinbandfec=1");
        assert_eq!(audio.candidates.len(), 2);
        assert_eq!(audio.candidates[1].typ, IceCandidateType::Srflx);
        assert_eq!(
            audio.candidates[1].related_address.as_deref(),
            Some("192.168.1.10")
        );
        assert_eq!(audio.candidates[1].related_port, Some(54321));

        // Round-trip serialize -> parse must be identical.
        let serialized = parsed.serialize();
        let reparsed = SdpSession::parse(&serialized).expect("reparse serialized SDP");
        assert_eq!(parsed, reparsed);

        // Create answer and verify DTLS role + direction negotiation.
        let answer_origin = SdpOrigin {
            username: "-".into(),
            session_id: "99999".into(),
            session_version: 1,
            nettype: "IN".into(),
            addrtype: "IP4".into(),
            unicast_address: "127.0.0.1".into(),
        };
        let answer_fp = DtlsFingerprint {
            hash_func: "sha-256".into(),
            digest: alloc::vec![0x11; 16],
        };
        let answer = parsed
            .create_answer(answer_origin, "ufragAns", "pwdAnswer12345678901234", answer_fp)
            .expect("create answer");
        assert_eq!(answer.media[0].setup, Some(DtlsSetupRole::Active));
        assert_eq!(answer.media[0].direction, Some(MediaDirection::RecvOnly));
        assert_eq!(answer.media[0].ice_ufrag.as_deref(), Some("ufragAns"));
    }

    #[test]
    fn ice_priority_and_checklist_state_machine() {
        let p_host = ice_candidate_priority(IceCandidateType::Host, 65535, 1);
        let p_prflx = ice_candidate_priority(IceCandidateType::Prflx, 65535, 1);
        let p_srflx = ice_candidate_priority(IceCandidateType::Srflx, 65535, 1);
        let p_relay = ice_candidate_priority(IceCandidateType::Relay, 65535, 1);
        assert!(p_host > p_prflx && p_prflx > p_srflx && p_srflx > p_relay);
        // RFC 8445 formula check: (126 << 24) + (65535 << 8) + (256 - 1) = 2130706431
        assert_eq!(p_host, 2_130_706_431);

        let locals = alloc::vec![
            IceCandidate::new("f1", 1, IceTransport::Udp, 65535, "192.168.1.2", 5000, IceCandidateType::Host),
            IceCandidate::new("f1", 1, IceTransport::Udp, 65534, "192.168.1.3", 5001, IceCandidateType::Host),
            IceCandidate::new("f2", 1, IceTransport::Udp, 65535, "198.51.100.2", 6000, IceCandidateType::Relay),
        ];
        let remotes = alloc::vec![
            IceCandidate::new("rf1", 1, IceTransport::Udp, 65535, "10.0.0.2", 7000, IceCandidateType::Host),
        ];

        let mut checklist = IceChecklist::new(IceRole::Controlling);
        checklist.form_pairs(&locals, &remotes);
        assert_eq!(checklist.pairs.len(), 3);
        // Descending priority order.
        assert!(checklist.pairs[0].priority > checklist.pairs[1].priority);
        assert!(checklist.pairs[1].priority > checklist.pairs[2].priority);

        // Foundation grouping: ("f1","rf1") has 2 pairs -> first Waiting, second Frozen.
        // ("f2","rf1") has 1 pair -> Waiting.
        assert_eq!(checklist.pairs[0].state, IcePairState::Waiting);
        assert_eq!(checklist.pairs[1].state, IcePairState::Frozen);
        assert_eq!(checklist.pairs[2].state, IcePairState::Waiting);
        assert_eq!(checklist.foundation_groups().len(), 2);

        // Check pair 0 -> InProgress -> Succeeded (nominated) unfreezes pair 1 to Waiting!
        assert_eq!(checklist.next_check(), Some(0));
        assert_eq!(checklist.pairs[0].state, IcePairState::InProgress);
        checklist.mark_succeeded(0, true).expect("mark pair 0 succeeded");
        assert_eq!(checklist.pairs[0].state, IcePairState::Succeeded);
        assert_eq!(checklist.pairs[1].state, IcePairState::Waiting);

        // Next check picks highest-priority Waiting pair (pair 1), fail it.
        assert_eq!(checklist.next_check(), Some(1));
        checklist.mark_failed(1).expect("mark pair 1 failed");
        assert_eq!(checklist.pairs[1].state, IcePairState::Failed);

        // Selected pair is pair 0.
        assert_eq!(checklist.selected_pair().unwrap().local.port, 5000);
        assert!(!checklist.is_failed());
    }

    #[test]
    fn dtls_role_negotiation_matrix() {
        assert_eq!(
            negotiate_dtls_role(DtlsSetupRole::Actpass, DtlsSetupRole::Active),
            Ok((DtlsRole::Server, DtlsRole::Client))
        );
        assert_eq!(
            negotiate_dtls_role(DtlsSetupRole::Actpass, DtlsSetupRole::Passive),
            Ok((DtlsRole::Client, DtlsRole::Server))
        );
        assert_eq!(
            negotiate_dtls_role(DtlsSetupRole::Active, DtlsSetupRole::Passive),
            Ok((DtlsRole::Client, DtlsRole::Server))
        );
        assert_eq!(
            negotiate_dtls_role(DtlsSetupRole::Passive, DtlsSetupRole::Active),
            Ok((DtlsRole::Server, DtlsRole::Client))
        );
        assert_eq!(
            negotiate_dtls_role(DtlsSetupRole::Actpass, DtlsSetupRole::Actpass),
            Err(DtlsError::AnswerCannotBeActpass)
        );
        assert_eq!(
            negotiate_dtls_role(DtlsSetupRole::Active, DtlsSetupRole::Active),
            Err(DtlsError::IncompatibleRoles)
        );
        assert_eq!(
            negotiate_dtls_role(DtlsSetupRole::Holdconn, DtlsSetupRole::Active),
            Err(DtlsError::HoldconnNotSupported)
        );
    }

    #[test]
    fn datachannel_ordered_unordered_and_dcep_framing() {
        let cfg = DataChannelConfig {
            stream_id: 3,
            label: "chat".into(),
            protocol: "json".into(),
            ordered: true,
            max_packet_life_time_ms: None,
            max_retransmits: Some(5),
            negotiated: false,
        };
        let dcep = cfg.encode_dcep_open();
        let decoded_cfg = DataChannelConfig::decode_dcep_open(3, &dcep).expect("decode DCEP");
        assert_eq!(cfg, decoded_cfg);

        let mut tx = DataChannel::new(DataChannelConfig::reliable_ordered(3, "chat"));
        assert_eq!(tx.send_text("nope"), Err(DataChannelError::NotOpen));
        tx.open().unwrap();

        let f0 = tx.send_text("hello").unwrap();
        let f1 = tx.send_text("world").unwrap();
        let f2 = tx.send_binary(&[1, 2, 3]).unwrap();
        assert_eq!((f0.ssn, f1.ssn, f2.ssn), (0, 1, 2));

        // Wire round-trip.
        let bytes1 = f1.encode().unwrap();
        let f1_dec = DataChannelFrame::decode(&bytes1).unwrap();
        assert_eq!(f1, f1_dec);

        // Out-of-order receive on ordered channel buffers until gap closes.
        let mut rx = DataChannel::new(DataChannelConfig::reliable_ordered(3, "chat"));
        rx.open().unwrap();
        assert!(rx.receive_frame(f1_dec).unwrap().is_empty());
        assert_eq!(rx.buffered_rx_count(), 1);
        assert!(rx.receive_frame(f2).unwrap().is_empty());
        assert_eq!(rx.buffered_rx_count(), 2);

        let delivered = rx.receive_frame(f0).unwrap();
        assert_eq!(delivered.len(), 3);
        assert_eq!(delivered[0].payload, b"hello");
        assert_eq!(delivered[1].payload, b"world");
        assert_eq!(delivered[2].payload, &[1, 2, 3]);
        assert_eq!(rx.buffered_rx_count(), 0);

        // Unordered channel delivers immediately without waiting for SSN 0.
        let mut ucfg = DataChannelConfig::reliable_ordered(7, "telemetry");
        ucfg.ordered = false;
        let mut urx = DataChannel::new(ucfg.clone());
        let mut utx = DataChannel::new(ucfg);
        utx.open().unwrap();
        urx.open().unwrap();
        let uf = utx.send_binary(&[9, 8]).unwrap();
        assert!(uf.unordered);
        assert_eq!(urx.receive_frame(uf).unwrap().len(), 1);
    }

    #[test]
    fn malformed_sdp_and_datachannel_inputs_rejected() {
        assert_eq!(SdpSession::parse(""), Err(SdpError::MissingVersion));
        assert_eq!(
            SdpSession::parse("v=1\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\n"),
            Err(SdpError::UnsupportedVersion(1))
        );
        assert_eq!(SdpSession::parse("garbage_line"), Err(SdpError::InvalidLine));
        assert_eq!(
            DtlsFingerprint::parse("sha-256 ZZ:11"),
            Err(SdpError::InvalidFingerprint)
        );
        assert_eq!(
            IceCandidate::parse("1 0 udp 100 127.0.0.1 9 typ host"),
            Err(SdpError::InvalidCandidate)
        );
        assert_eq!(
            DataChannelFrame::decode(&[0u8; 4]),
            Err(DataChannelError::FrameTooShort)
        );
        // Header claiming 100 bytes payload with 0 bytes present.
        let mut truncated = [0u8; DATACHANNEL_FRAME_HEADER_LEN];
        truncated[4..8].copy_from_slice(&51u32.to_be_bytes());
        truncated[10..14].copy_from_slice(&100u32.to_be_bytes());
        assert_eq!(
            DataChannelFrame::decode(&truncated),
            Err(DataChannelError::FrameTruncated)
        );
    }
}
