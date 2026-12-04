// SPDX-License-Identifier: GPL-3.0-only
//! RFC 8010/8011 IPP Everywhere & AirPrint binary wire codec and mDNS `_ipp._tcp`
//! TXT-record capability parser.
//!
//! All decoding is strictly bounds-checked with zero panics on untrusted input.
//! Works in `#![no_std]` + `alloc`.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

/// IPP attribute group delimiter tags (RFC 8010 §3.5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum IppAttrGroupTag {
    Operation = 0x01,
    Job = 0x02,
    Printer = 0x04,
    Unsupported = 0x05,
    Subscription = 0x06,
    EventNotification = 0x07,
    Resource = 0x08,
    Document = 0x09,
}

impl IppAttrGroupTag {
    pub const END_OF_ATTRIBUTES: u8 = 0x03;

    pub fn from_byte(b: u8) -> Option<Self> {
        match b {
            0x01 => Some(Self::Operation),
            0x02 => Some(Self::Job),
            0x04 => Some(Self::Printer),
            0x05 => Some(Self::Unsupported),
            0x06 => Some(Self::Subscription),
            0x07 => Some(Self::EventNotification),
            0x08 => Some(Self::Resource),
            0x09 => Some(Self::Document),
            _ => None,
        }
    }

    pub fn as_byte(self) -> u8 {
        self as u8
    }
}

/// IPP Everywhere / AirPrint operation codes (RFC 8011 §4.4.15).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum IppOp {
    PrintJob = 0x0002,
    ValidateJob = 0x0004,
    CreateJob = 0x0005,
    SendDocument = 0x0006,
    CancelJob = 0x0008,
    GetJobAttributes = 0x0009,
    GetPrinterAttributes = 0x000B,
}

impl IppOp {
    pub fn code(self) -> u16 {
        self as u16
    }

    pub fn from_code(code: u16) -> Option<Self> {
        match code {
            0x0002 => Some(Self::PrintJob),
            0x0004 => Some(Self::ValidateJob),
            0x0005 => Some(Self::CreateJob),
            0x0006 => Some(Self::SendDocument),
            0x0008 => Some(Self::CancelJob),
            0x0009 => Some(Self::GetJobAttributes),
            0x000B => Some(Self::GetPrinterAttributes),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::PrintJob => "Print-Job",
            Self::ValidateJob => "Validate-Job",
            Self::CreateJob => "Create-Job",
            Self::SendDocument => "Send-Document",
            Self::CancelJob => "Cancel-Job",
            Self::GetJobAttributes => "Get-Job-Attributes",
            Self::GetPrinterAttributes => "Get-Printer-Attributes",
        }
    }
}

/// IPP status codes (RFC 8011 Appendix B).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IppStatus {
    SuccessfulOk,
    SuccessfulOkIgnoredOrSubstituted,
    SuccessfulOkConflicting,
    ClientErrorBadRequest,
    ClientErrorForbidden,
    ClientErrorNotAuthenticated,
    ClientErrorNotAuthorized,
    ClientErrorNotPossible,
    ClientErrorTimeout,
    ClientErrorNotFound,
    ClientErrorGone,
    ClientErrorDocumentFormatNotSupported,
    ClientErrorAttributesOrValuesNotSupported,
    ClientErrorCharsetNotSupported,
    ServerErrorInternalError,
    ServerErrorOperationNotSupported,
    ServerErrorServiceUnavailable,
    ServerErrorVersionNotSupported,
    ServerErrorDeviceError,
    ServerErrorTemporaryError,
    ServerErrorNotAcceptingJobs,
    ServerErrorBusy,
    ServerErrorJobCanceled,
    Unknown(u16),
}

impl IppStatus {
    pub fn code(self) -> u16 {
        match self {
            Self::SuccessfulOk => 0x0000,
            Self::SuccessfulOkIgnoredOrSubstituted => 0x0001,
            Self::SuccessfulOkConflicting => 0x0002,
            Self::ClientErrorBadRequest => 0x0400,
            Self::ClientErrorForbidden => 0x0401,
            Self::ClientErrorNotAuthenticated => 0x0402,
            Self::ClientErrorNotAuthorized => 0x0403,
            Self::ClientErrorNotPossible => 0x0404,
            Self::ClientErrorTimeout => 0x0405,
            Self::ClientErrorNotFound => 0x0406,
            Self::ClientErrorGone => 0x0407,
            Self::ClientErrorDocumentFormatNotSupported => 0x040A,
            Self::ClientErrorAttributesOrValuesNotSupported => 0x040B,
            Self::ClientErrorCharsetNotSupported => 0x040D,
            Self::ServerErrorInternalError => 0x0500,
            Self::ServerErrorOperationNotSupported => 0x0501,
            Self::ServerErrorServiceUnavailable => 0x0502,
            Self::ServerErrorVersionNotSupported => 0x0503,
            Self::ServerErrorDeviceError => 0x0504,
            Self::ServerErrorTemporaryError => 0x0505,
            Self::ServerErrorNotAcceptingJobs => 0x0506,
            Self::ServerErrorBusy => 0x0507,
            Self::ServerErrorJobCanceled => 0x0508,
            Self::Unknown(c) => c,
        }
    }

    pub fn from_code(code: u16) -> Self {
        match code {
            0x0000 => Self::SuccessfulOk,
            0x0001 => Self::SuccessfulOkIgnoredOrSubstituted,
            0x0002 => Self::SuccessfulOkConflicting,
            0x0400 => Self::ClientErrorBadRequest,
            0x0401 => Self::ClientErrorForbidden,
            0x0402 => Self::ClientErrorNotAuthenticated,
            0x0403 => Self::ClientErrorNotAuthorized,
            0x0404 => Self::ClientErrorNotPossible,
            0x0405 => Self::ClientErrorTimeout,
            0x0406 => Self::ClientErrorNotFound,
            0x0407 => Self::ClientErrorGone,
            0x040A => Self::ClientErrorDocumentFormatNotSupported,
            0x040B => Self::ClientErrorAttributesOrValuesNotSupported,
            0x040D => Self::ClientErrorCharsetNotSupported,
            0x0500 => Self::ServerErrorInternalError,
            0x0501 => Self::ServerErrorOperationNotSupported,
            0x0502 => Self::ServerErrorServiceUnavailable,
            0x0503 => Self::ServerErrorVersionNotSupported,
            0x0504 => Self::ServerErrorDeviceError,
            0x0505 => Self::ServerErrorTemporaryError,
            0x0506 => Self::ServerErrorNotAcceptingJobs,
            0x0507 => Self::ServerErrorBusy,
            0x0508 => Self::ServerErrorJobCanceled,
            other => Self::Unknown(other),
        }
    }

    pub fn is_success(self) -> bool {
        self.code() < 0x0100
    }

    pub fn is_client_error(self) -> bool {
        let c = self.code();
        (0x0400..0x0500).contains(&c)
    }

    pub fn is_server_error(self) -> bool {
        let c = self.code();
        (0x0500..0x0600).contains(&c)
    }

    pub fn is_transient(self) -> bool {
        matches!(
            self,
            Self::ServerErrorBusy
                | Self::ServerErrorTemporaryError
                | Self::ServerErrorServiceUnavailable
                | Self::ServerErrorNotAcceptingJobs
                | Self::ClientErrorTimeout
        )
    }
}

/// IPP attribute value (RFC 8010 §3.5.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IppValue {
    Integer(i32),
    Boolean(bool),
    Enum(i32),
    Keyword(String),
    Text(String),
    Name(String),
    Uri(String),
    NaturalLanguage(String),
    Charset(String),
    MimeMediaType(String),
}

impl IppValue {
    pub const TAG_INTEGER: u8 = 0x21;
    pub const TAG_BOOLEAN: u8 = 0x22;
    pub const TAG_ENUM: u8 = 0x23;
    pub const TAG_TEXT: u8 = 0x41;
    pub const TAG_NAME: u8 = 0x42;
    pub const TAG_KEYWORD: u8 = 0x44;
    pub const TAG_URI: u8 = 0x45;
    pub const TAG_CHARSET: u8 = 0x47;
    pub const TAG_NATURAL_LANGUAGE: u8 = 0x48;
    pub const TAG_MIME_MEDIA_TYPE: u8 = 0x49;

    pub fn tag(&self) -> u8 {
        match self {
            Self::Integer(_) => Self::TAG_INTEGER,
            Self::Boolean(_) => Self::TAG_BOOLEAN,
            Self::Enum(_) => Self::TAG_ENUM,
            Self::Text(_) => Self::TAG_TEXT,
            Self::Name(_) => Self::TAG_NAME,
            Self::Keyword(_) => Self::TAG_KEYWORD,
            Self::Uri(_) => Self::TAG_URI,
            Self::Charset(_) => Self::TAG_CHARSET,
            Self::NaturalLanguage(_) => Self::TAG_NATURAL_LANGUAGE,
            Self::MimeMediaType(_) => Self::TAG_MIME_MEDIA_TYPE,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Keyword(s)
            | Self::Text(s)
            | Self::Name(s)
            | Self::Uri(s)
            | Self::NaturalLanguage(s)
            | Self::Charset(s)
            | Self::MimeMediaType(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Self::Integer(v) | Self::Enum(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Boolean(b) => Some(*b),
            _ => None,
        }
    }
}

/// A named IPP attribute with one or more values (RFC 8010 §3.1.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IppAttr {
    pub name: String,
    pub values: Vec<IppValue>,
}

impl IppAttr {
    pub fn single(name: impl Into<String>, value: IppValue) -> Self {
        Self {
            name: name.into(),
            values: vec![value],
        }
    }

    pub fn multi(name: impl Into<String>, values: Vec<IppValue>) -> Self {
        Self {
            name: name.into(),
            values,
        }
    }
}

/// An IPP attribute group (e.g., Operation Attributes, Job Attributes, Printer Attributes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IppAttrGroup {
    pub tag: IppAttrGroupTag,
    pub attributes: Vec<IppAttr>,
}

impl IppAttrGroup {
    pub fn new(tag: IppAttrGroupTag) -> Self {
        Self {
            tag,
            attributes: Vec::new(),
        }
    }

    pub fn add(&mut self, name: impl Into<String>, value: IppValue) -> &mut Self {
        self.attributes.push(IppAttr::single(name, value));
        self
    }

    pub fn add_many(&mut self, name: impl Into<String>, values: Vec<IppValue>) -> &mut Self {
        self.attributes.push(IppAttr::multi(name, values));
        self
    }

    pub fn get(&self, name: &str) -> Option<&IppAttr> {
        self.attributes.iter().find(|a| a.name == name)
    }

    pub fn get_first(&self, name: &str) -> Option<&IppValue> {
        self.get(name).and_then(|a| a.values.first())
    }
}

/// Errors produced during RFC 8010 IPP wire encoding, decoding, or mDNS TXT parsing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IppError {
    Truncated,
    InvalidVersion(u8, u8),
    InvalidGroupTag(u8),
    MissingEndTag,
    AttributeBeforeGroup,
    OrphanAdditionalValue,
    InvalidValueTag(u8),
    InvalidValueLength {
        tag: u8,
        expected: usize,
        actual: usize,
    },
    InvalidBoolean(u8),
    InvalidUtf8,
    NameTooLong(usize),
    ValueTooLong(usize),
    EmptyAttributeName,
    EmptyAttributeValues,
    InvalidRequestId(i32),
    MalformedTxtRecord,
}

impl fmt::Display for IppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => write!(f, "truncated IPP message"),
            Self::InvalidVersion(maj, min) => write!(f, "invalid IPP version {}.{}", maj, min),
            Self::InvalidGroupTag(t) => write!(f, "invalid IPP group delimiter tag 0x{:02x}", t),
            Self::MissingEndTag => write!(f, "missing end-of-attributes tag (0x03)"),
            Self::AttributeBeforeGroup => write!(f, "attribute encountered before any group tag"),
            Self::OrphanAdditionalValue => {
                write!(f, "additional value (empty name) with no preceding attribute")
            }
            Self::InvalidValueTag(t) => write!(f, "unsupported or invalid IPP value tag 0x{:02x}", t),
            Self::InvalidValueLength {
                tag,
                expected,
                actual,
            } => write!(
                f,
                "invalid value length for tag 0x{:02x}: expected {}, got {}",
                tag, expected, actual
            ),
            Self::InvalidBoolean(b) => write!(f, "invalid IPP boolean byte 0x{:02x}", b),
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 in IPP string attribute"),
            Self::NameTooLong(n) => write!(f, "attribute name length {} exceeds u16::MAX", n),
            Self::ValueTooLong(n) => write!(f, "attribute value length {} exceeds u16::MAX", n),
            Self::EmptyAttributeName => write!(f, "attribute name must not be empty"),
            Self::EmptyAttributeValues => write!(f, "attribute must contain at least one value"),
            Self::InvalidRequestId(id) => write!(f, "invalid IPP request-id {}", id),
            Self::MalformedTxtRecord => write!(f, "malformed DNS-SD TXT record wire encoding"),
        }
    }
}

/// Complete RFC 8010 IPP request or response message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IppMessage {
    pub version_major: u8,
    pub version_minor: u8,
    /// Operation ID for requests, or status code for responses.
    pub code: u16,
    pub request_id: i32,
    pub groups: Vec<IppAttrGroup>,
    pub data: Vec<u8>,
}

impl IppMessage {
    /// Construct an IPP/2.0 request message for the given operation.
    pub fn request(op: IppOp, request_id: i32) -> Self {
        Self {
            version_major: 2,
            version_minor: 0,
            code: op.code(),
            request_id,
            groups: Vec::new(),
            data: Vec::new(),
        }
    }

    /// Construct an IPP/2.0 response message for the given status.
    pub fn response(status: IppStatus, request_id: i32) -> Self {
        Self {
            version_major: 2,
            version_minor: 0,
            code: status.code(),
            request_id,
            groups: Vec::new(),
            data: Vec::new(),
        }
    }

    pub fn with_version(mut self, major: u8, minor: u8) -> Self {
        self.version_major = major;
        self.version_minor = minor;
        self
    }

    pub fn with_group(mut self, group: IppAttrGroup) -> Self {
        self.groups.push(group);
        self
    }

    pub fn with_data(mut self, data: Vec<u8>) -> Self {
        self.data = data;
        self
    }

    pub fn operation(&self) -> Option<IppOp> {
        IppOp::from_code(self.code)
    }

    pub fn status(&self) -> IppStatus {
        IppStatus::from_code(self.code)
    }

    pub fn group(&self, tag: IppAttrGroupTag) -> Option<&IppAttrGroup> {
        self.groups.iter().find(|g| g.tag == tag)
    }

    /// Encode this message into RFC 8010 binary wire format.
    pub fn encode(&self) -> Result<Vec<u8>, IppError> {
        if self.version_major == 0 {
            return Err(IppError::InvalidVersion(
                self.version_major,
                self.version_minor,
            ));
        }
        if self.request_id < 1 {
            return Err(IppError::InvalidRequestId(self.request_id));
        }

        let mut out = Vec::with_capacity(64 + self.data.len());
        out.push(self.version_major);
        out.push(self.version_minor);
        out.extend_from_slice(&self.code.to_be_bytes());
        out.extend_from_slice(&self.request_id.to_be_bytes());

        for group in &self.groups {
            out.push(group.tag.as_byte());
            for attr in &group.attributes {
                if attr.name.is_empty() {
                    return Err(IppError::EmptyAttributeName);
                }
                if attr.values.is_empty() {
                    return Err(IppError::EmptyAttributeValues);
                }
                let name_bytes = attr.name.as_bytes();
                let name_len = u16::try_from(name_bytes.len())
                    .map_err(|_| IppError::NameTooLong(name_bytes.len()))?;

                for (idx, val) in attr.values.iter().enumerate() {
                    out.push(val.tag());
                    if idx == 0 {
                        out.extend_from_slice(&name_len.to_be_bytes());
                        out.extend_from_slice(name_bytes);
                    } else {
                        // Additional value for the same attribute: name-length = 0.
                        out.extend_from_slice(&0u16.to_be_bytes());
                    }
                    encode_value(&mut out, val)?;
                }
            }
        }

        out.push(IppAttrGroupTag::END_OF_ATTRIBUTES);
        out.extend_from_slice(&self.data);
        Ok(out)
    }

    /// Strictly bounds-checked RFC 8010 binary wire decoder. Never panics on any input.
    pub fn decode(bytes: &[u8]) -> Result<Self, IppError> {
        let header = bytes.get(0..8).ok_or(IppError::Truncated)?;
        let version_major = header[0];
        let version_minor = header[1];
        if version_major == 0 || version_major > 3 {
            return Err(IppError::InvalidVersion(version_major, version_minor));
        }
        let code = u16::from_be_bytes([header[2], header[3]]);
        let request_id = i32::from_be_bytes([header[4], header[5], header[6], header[7]]);
        if request_id < 1 {
            return Err(IppError::InvalidRequestId(request_id));
        }

        let mut pos: usize = 8;
        let mut groups: Vec<IppAttrGroup> = Vec::new();
        let mut found_end = false;

        while let Some(&tag_byte) = bytes.get(pos) {
            pos = pos.checked_add(1).ok_or(IppError::Truncated)?;

            if tag_byte == IppAttrGroupTag::END_OF_ATTRIBUTES {
                found_end = true;
                break;
            }

            // Delimiter tags are in 0x00..=0x0F (RFC 8010 §3.5.1).
            if tag_byte <= 0x0F {
                let group_tag = IppAttrGroupTag::from_byte(tag_byte)
                    .ok_or(IppError::InvalidGroupTag(tag_byte))?;
                groups.push(IppAttrGroup::new(group_tag));
                continue;
            }

            // Value tag: must belong to an active group.
            let current_group = groups.last_mut().ok_or(IppError::AttributeBeforeGroup)?;

            let name_len_bytes = bytes
                .get(pos..pos.checked_add(2).ok_or(IppError::Truncated)?)
                .ok_or(IppError::Truncated)?;
            pos += 2;
            let name_len = u16::from_be_bytes([name_len_bytes[0], name_len_bytes[1]]) as usize;

            let name_end = pos.checked_add(name_len).ok_or(IppError::Truncated)?;
            let name_slice = bytes.get(pos..name_end).ok_or(IppError::Truncated)?;
            pos = name_end;

            let val_len_bytes = bytes
                .get(pos..pos.checked_add(2).ok_or(IppError::Truncated)?)
                .ok_or(IppError::Truncated)?;
            pos += 2;
            let val_len = u16::from_be_bytes([val_len_bytes[0], val_len_bytes[1]]) as usize;

            let val_end = pos.checked_add(val_len).ok_or(IppError::Truncated)?;
            let val_slice = bytes.get(pos..val_end).ok_or(IppError::Truncated)?;
            pos = val_end;

            let value = decode_value(tag_byte, val_slice)?;

            if name_len == 0 {
                let prev = current_group
                    .attributes
                    .last_mut()
                    .ok_or(IppError::OrphanAdditionalValue)?;
                prev.values.push(value);
            } else {
                let name = core::str::from_utf8(name_slice)
                    .map_err(|_| IppError::InvalidUtf8)?
                    .to_string();
                current_group.attributes.push(IppAttr::single(name, value));
            }
        }

        if !found_end {
            return Err(IppError::MissingEndTag);
        }

        let data = bytes.get(pos..).unwrap_or(&[]).to_vec();

        Ok(Self {
            version_major,
            version_minor,
            code,
            request_id,
            groups,
            data,
        })
    }
}

fn encode_value(out: &mut Vec<u8>, value: &IppValue) -> Result<(), IppError> {
    match value {
        IppValue::Integer(v) | IppValue::Enum(v) => {
            out.extend_from_slice(&4u16.to_be_bytes());
            out.extend_from_slice(&v.to_be_bytes());
        }
        IppValue::Boolean(b) => {
            out.extend_from_slice(&1u16.to_be_bytes());
            out.push(if *b { 0x01 } else { 0x00 });
        }
        IppValue::Keyword(s)
        | IppValue::Text(s)
        | IppValue::Name(s)
        | IppValue::Uri(s)
        | IppValue::NaturalLanguage(s)
        | IppValue::Charset(s)
        | IppValue::MimeMediaType(s) => {
            let bytes = s.as_bytes();
            let len =
                u16::try_from(bytes.len()).map_err(|_| IppError::ValueTooLong(bytes.len()))?;
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(bytes);
        }
    }
    Ok(())
}

fn decode_value(tag: u8, bytes: &[u8]) -> Result<IppValue, IppError> {
    match tag {
        IppValue::TAG_INTEGER => {
            if bytes.len() != 4 {
                return Err(IppError::InvalidValueLength {
                    tag,
                    expected: 4,
                    actual: bytes.len(),
                });
            }
            let v = i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            Ok(IppValue::Integer(v))
        }
        IppValue::TAG_ENUM => {
            if bytes.len() != 4 {
                return Err(IppError::InvalidValueLength {
                    tag,
                    expected: 4,
                    actual: bytes.len(),
                });
            }
            let v = i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            Ok(IppValue::Enum(v))
        }
        IppValue::TAG_BOOLEAN => {
            if bytes.len() != 1 {
                return Err(IppError::InvalidValueLength {
                    tag,
                    expected: 1,
                    actual: bytes.len(),
                });
            }
            match bytes[0] {
                0x00 => Ok(IppValue::Boolean(false)),
                0x01 => Ok(IppValue::Boolean(true)),
                other => Err(IppError::InvalidBoolean(other)),
            }
        }
        IppValue::TAG_TEXT => Ok(IppValue::Text(decode_utf8(bytes)?)),
        IppValue::TAG_NAME => Ok(IppValue::Name(decode_utf8(bytes)?)),
        IppValue::TAG_KEYWORD => Ok(IppValue::Keyword(decode_utf8(bytes)?)),
        IppValue::TAG_URI => Ok(IppValue::Uri(decode_utf8(bytes)?)),
        IppValue::TAG_CHARSET => Ok(IppValue::Charset(decode_utf8(bytes)?)),
        IppValue::TAG_NATURAL_LANGUAGE => Ok(IppValue::NaturalLanguage(decode_utf8(bytes)?)),
        IppValue::TAG_MIME_MEDIA_TYPE => Ok(IppValue::MimeMediaType(decode_utf8(bytes)?)),
        other => Err(IppError::InvalidValueTag(other)),
    }
}

fn decode_utf8(bytes: &[u8]) -> Result<String, IppError> {
    core::str::from_utf8(bytes)
        .map(|s| s.to_string())
        .map_err(|_| IppError::InvalidUtf8)
}

/// Build the mandatory RFC 8011 operation-attributes group prefix:
/// `attributes-charset`, `attributes-natural-language`, `printer-uri`.
pub fn standard_operation_group(printer_uri: &str) -> IppAttrGroup {
    let mut g = IppAttrGroup::new(IppAttrGroupTag::Operation);
    g.add("attributes-charset", IppValue::Charset("utf-8".into()))
        .add(
            "attributes-natural-language",
            IppValue::NaturalLanguage("en".into()),
        )
        .add("printer-uri", IppValue::Uri(printer_uri.into()));
    g
}

/// Build a `Get-Printer-Attributes` (0x000B) request.
pub fn build_get_printer_attributes(
    request_id: i32,
    printer_uri: &str,
    requested_attributes: &[&str],
) -> IppMessage {
    let mut op = standard_operation_group(printer_uri);
    if !requested_attributes.is_empty() {
        let vals = requested_attributes
            .iter()
            .map(|a| IppValue::Keyword((*a).into()))
            .collect();
        op.add_many("requested-attributes", vals);
    }
    IppMessage::request(IppOp::GetPrinterAttributes, request_id).with_group(op)
}

/// Build a `Print-Job` (0x0002) request.
pub fn build_print_job(
    request_id: i32,
    printer_uri: &str,
    job_name: &str,
    document_format: &str,
    document_data: Vec<u8>,
) -> IppMessage {
    let mut op = standard_operation_group(printer_uri);
    op.add("job-name", IppValue::Name(job_name.into()))
        .add(
            "document-format",
            IppValue::MimeMediaType(document_format.into()),
        );
    IppMessage::request(IppOp::PrintJob, request_id)
        .with_group(op)
        .with_data(document_data)
}

/// Build a `Validate-Job` (0x0004) request.
pub fn build_validate_job(
    request_id: i32,
    printer_uri: &str,
    job_name: &str,
    document_format: &str,
) -> IppMessage {
    let mut op = standard_operation_group(printer_uri);
    op.add("job-name", IppValue::Name(job_name.into()))
        .add(
            "document-format",
            IppValue::MimeMediaType(document_format.into()),
        );
    IppMessage::request(IppOp::ValidateJob, request_id).with_group(op)
}

/// Build a `Create-Job` (0x0005) request.
pub fn build_create_job(
    request_id: i32,
    printer_uri: &str,
    job_name: &str,
    job_group: Option<IppAttrGroup>,
) -> IppMessage {
    let mut op = standard_operation_group(printer_uri);
    op.add("job-name", IppValue::Name(job_name.into()));
    let mut msg = IppMessage::request(IppOp::CreateJob, request_id).with_group(op);
    if let Some(jg) = job_group {
        msg.groups.push(jg);
    }
    msg
}

/// Build a `Send-Document` (0x0006) request.
pub fn build_send_document(
    request_id: i32,
    printer_uri: &str,
    job_id: i32,
    document_format: &str,
    last_document: bool,
    document_data: Vec<u8>,
) -> IppMessage {
    let mut op = standard_operation_group(printer_uri);
    op.add("job-id", IppValue::Integer(job_id))
        .add(
            "document-format",
            IppValue::MimeMediaType(document_format.into()),
        )
        .add("last-document", IppValue::Boolean(last_document));
    IppMessage::request(IppOp::SendDocument, request_id)
        .with_group(op)
        .with_data(document_data)
}

/// Build a `Get-Job-Attributes` (0x0009) request.
pub fn build_get_job_attributes(request_id: i32, printer_uri: &str, job_id: i32) -> IppMessage {
    let mut op = standard_operation_group(printer_uri);
    op.add("job-id", IppValue::Integer(job_id));
    IppMessage::request(IppOp::GetJobAttributes, request_id).with_group(op)
}

/// Build a `Cancel-Job` (0x0008) request.
pub fn build_cancel_job(request_id: i32, printer_uri: &str, job_id: i32) -> IppMessage {
    let mut op = standard_operation_group(printer_uri);
    op.add("job-id", IppValue::Integer(job_id));
    IppMessage::request(IppOp::CancelJob, request_id).with_group(op)
}

// ---------------------------------------------------------------------------
// mDNS `_ipp._tcp` TXT-record capability parser (RFC 6763 / Bonjour / AirPrint)
// ---------------------------------------------------------------------------

/// Standard paper sizes advertised via IPP Everywhere / Bonjour TXT records.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PaperSize {
    Letter,
    Legal,
    A4,
    A3,
    Tabloid,
    A5,
    B5,
    Env10,
    Custom(String),
}

impl PaperSize {
    pub fn pwg_name(&self) -> &str {
        match self {
            Self::Letter => "na_letter_8.5x11in",
            Self::Legal => "na_legal_8.5x14in",
            Self::A4 => "iso_a4_210x297mm",
            Self::A3 => "iso_a3_297x420mm",
            Self::Tabloid => "na_ledger_11x17in",
            Self::A5 => "iso_a5_148x210mm",
            Self::B5 => "jis_b5_182x257mm",
            Self::Env10 => "na_number-10_4.125x9.5in",
            Self::Custom(s) => s.as_str(),
        }
    }

    pub fn from_token(token: &str) -> Self {
        let lower = token.trim().to_ascii_lowercase();
        match lower.as_str() {
            "letter" | "na_letter_8.5x11in" | "na-letter" => Self::Letter,
            "legal" | "na_legal_8.5x14in" | "na-legal" => Self::Legal,
            "a4" | "iso_a4_210x297mm" | "iso-a4" => Self::A4,
            "a3" | "iso_a3_297x420mm" | "iso-a3" => Self::A3,
            "tabloid" | "ledger" | "na_ledger_11x17in" | "na-ledger" => Self::Tabloid,
            "a5" | "iso_a5_148x210mm" | "iso-a5" => Self::A5,
            "b5" | "jis_b5_182x257mm" | "iso_b5_176x250mm" => Self::B5,
            "env10" | "na_number-10_4.125x9.5in" => Self::Env10,
            _ => Self::Custom(token.trim().to_string()),
        }
    }
}

/// Capabilities extracted from an mDNS `_ipp._tcp` / `_ipps._tcp` TXT record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrinterCapabilities {
    pub duplex: bool,
    pub color: bool,
    pub pdf_supported: bool,
    pub pwg_raster_supported: bool,
    pub urf_supported: bool,
    pub pdl_formats: Vec<String>,
    pub paper_sizes: Vec<PaperSize>,
    pub resource_path: Option<String>,
    pub product: Option<String>,
    pub uuid: Option<String>,
    pub admin_url: Option<String>,
    pub airprint_urf: Vec<String>,
    pub priority: u16,
}

impl Default for PrinterCapabilities {
    fn default() -> Self {
        Self {
            duplex: false,
            color: false,
            pdf_supported: false,
            pwg_raster_supported: false,
            urf_supported: false,
            pdl_formats: Vec::new(),
            paper_sizes: Vec::new(),
            resource_path: None,
            product: None,
            uuid: None,
            admin_url: None,
            airprint_urf: Vec::new(),
            priority: 50,
        }
    }
}

impl PrinterCapabilities {
    /// Parse mDNS `_ipp._tcp` TXT-record entries supplied as `key=value` strings.
    pub fn from_mdns_txt_records<S: AsRef<str>>(records: &[S]) -> Self {
        let mut caps = Self::default();
        let mut explicit_duplex = false;
        let mut explicit_color = false;

        for entry in records {
            let s = entry.as_ref();
            let Some((raw_key, raw_val)) = s.split_once('=') else {
                continue;
            };
            let key = raw_key.trim().to_ascii_lowercase();
            let val = raw_val.trim();

            match key.as_str() {
                "duplex" => {
                    explicit_duplex = true;
                    caps.duplex = parse_txt_bool(val);
                }
                "color" => {
                    explicit_color = true;
                    caps.color = parse_txt_bool(val);
                }
                "pdl" => {
                    for fmt in val.split(',').map(str::trim).filter(|f| !f.is_empty()) {
                        let lower = fmt.to_ascii_lowercase();
                        if lower == "application/pdf" {
                            caps.pdf_supported = true;
                        } else if lower == "image/pwg-raster" {
                            caps.pwg_raster_supported = true;
                        } else if lower == "image/urf" {
                            caps.urf_supported = true;
                        }
                        if !caps.pdl_formats.iter().any(|p| p.eq_ignore_ascii_case(fmt)) {
                            caps.pdl_formats.push(fmt.to_string());
                        }
                    }
                }
                "urf" => {
                    if !val.is_empty() {
                        caps.urf_supported = true;
                        for tok in val.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                            caps.airprint_urf.push(tok.to_string());
                            let upper = tok.to_ascii_uppercase();
                            if !explicit_duplex && matches!(upper.as_str(), "DM1" | "DM2" | "DM3") {
                                caps.duplex = true;
                            }
                            if !explicit_color && upper.starts_with("SRGB") {
                                caps.color = true;
                            }
                        }
                    }
                }
                "papermax" => {
                    // Bonjour Printing Spec §9.2: e.g. "legal-A4", "tabloid-A3", "letter-A4", "isoC-A2"
                    parse_paper_max(val, &mut caps.paper_sizes);
                }
                "media" | "media-supported" => {
                    for tok in val.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                        push_unique_paper(&mut caps.paper_sizes, PaperSize::from_token(tok));
                    }
                }
                "rp" => {
                    if !val.is_empty() {
                        caps.resource_path = Some(val.to_string());
                    }
                }
                "product" => {
                    if !val.is_empty() {
                        let cleaned = val.trim_start_matches('(').trim_end_matches(')');
                        caps.product = Some(cleaned.to_string());
                    }
                }
                "ty" => {
                    if caps.product.is_none() && !val.is_empty() {
                        caps.product = Some(val.to_string());
                    }
                }
                "uuid" => {
                    if !val.is_empty() {
                        caps.uuid = Some(val.to_string());
                    }
                }
                "adminurl" => {
                    if !val.is_empty() {
                        caps.admin_url = Some(val.to_string());
                    }
                }
                "priority" => {
                    if let Ok(p) = val.parse::<u16>() {
                        caps.priority = p;
                    }
                }
                _ => {}
            }
        }

        caps
    }

    /// Parse DNS-SD RFC 6763 length-prefixed binary TXT RDATA wire bytes.
    ///
    /// Strictly bounds-checked; never panics on truncated or malformed records.
    pub fn from_mdns_txt_wire(rdata: &[u8]) -> Result<Self, IppError> {
        let mut entries: Vec<String> = Vec::new();
        let mut pos: usize = 0;

        while let Some(&len_byte) = rdata.get(pos) {
            pos = pos.checked_add(1).ok_or(IppError::MalformedTxtRecord)?;
            let len = len_byte as usize;
            let end = pos.checked_add(len).ok_or(IppError::MalformedTxtRecord)?;
            let slice = rdata.get(pos..end).ok_or(IppError::MalformedTxtRecord)?;
            pos = end;

            if !slice.is_empty() {
                let text = core::str::from_utf8(slice).map_err(|_| IppError::InvalidUtf8)?;
                entries.push(text.to_string());
            }
        }

        Ok(Self::from_mdns_txt_records(&entries))
    }

    /// True if the printer advertises IPP Everywhere required formats (PWG Raster or PDF).
    pub fn supports_ipp_everywhere(&self) -> bool {
        self.pwg_raster_supported || self.pdf_supported
    }

    /// True if the printer advertises Apple AirPrint support (URF or PDF).
    pub fn supports_airprint(&self) -> bool {
        self.urf_supported || self.pdf_supported
    }
}

fn parse_txt_bool(val: &str) -> bool {
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "t" | "true" | "1" | "yes"
    )
}

fn push_unique_paper(list: &mut Vec<PaperSize>, size: PaperSize) {
    if !list.contains(&size) {
        list.push(size);
    }
}

fn parse_paper_max(val: &str, out: &mut Vec<PaperSize>) {
    let lower = val.trim().to_ascii_lowercase();
    match lower.as_str() {
        "letter-a4" => {
            push_unique_paper(out, PaperSize::Letter);
            push_unique_paper(out, PaperSize::A4);
        }
        "legal-a4" => {
            push_unique_paper(out, PaperSize::Letter);
            push_unique_paper(out, PaperSize::Legal);
            push_unique_paper(out, PaperSize::A4);
        }
        "tabloid-a3" => {
            push_unique_paper(out, PaperSize::Letter);
            push_unique_paper(out, PaperSize::Legal);
            push_unique_paper(out, PaperSize::Tabloid);
            push_unique_paper(out, PaperSize::A4);
            push_unique_paper(out, PaperSize::A3);
        }
        _ => {
            for part in val.split(['-', ',']).map(str::trim).filter(|p| !p.is_empty()) {
                push_unique_paper(out, PaperSize::from_token(part));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipp_binary_round_trip_all_value_types() {
        let mut op = standard_operation_group("ipp://printer.local:631/ipp/print");
        op.add("job-name", IppValue::Name("Quarterly Report".into()))
            .add("job-id", IppValue::Integer(42))
            .add("last-document", IppValue::Boolean(true))
            .add("job-state", IppValue::Enum(5))
            .add("document-format", IppValue::MimeMediaType("application/pdf".into()))
            .add("status-message", IppValue::Text("ready".into()))
            .add_many(
                "requested-attributes",
                vec![
                    IppValue::Keyword("printer-state".into()),
                    IppValue::Keyword("media-supported".into()),
                    IppValue::Keyword("sides-supported".into()),
                ],
            );

        let mut job = IppAttrGroup::new(IppAttrGroupTag::Job);
        job.add("copies", IppValue::Integer(2))
            .add("sides", IppValue::Keyword("two-sided-long-edge".into()));

        let payload = b"%PDF-1.7\n%%EOF\n".to_vec();
        let msg = IppMessage::request(IppOp::PrintJob, 7)
            .with_group(op)
            .with_group(job)
            .with_data(payload.clone());

        let wire = msg.encode().expect("encode should succeed");
        let decoded = IppMessage::decode(&wire).expect("decode should succeed");

        assert_eq!(decoded, msg);
        assert_eq!(decoded.operation(), Some(IppOp::PrintJob));
        assert_eq!(decoded.data, payload);

        let decoded_op = decoded.group(IppAttrGroupTag::Operation).unwrap();
        assert_eq!(
            decoded_op.get("requested-attributes").unwrap().values.len(),
            3
        );
    }

    #[test]
    fn ipp_response_status_and_operations_round_trip() {
        let ops = [
            IppOp::PrintJob,
            IppOp::ValidateJob,
            IppOp::CreateJob,
            IppOp::SendDocument,
            IppOp::GetPrinterAttributes,
            IppOp::GetJobAttributes,
            IppOp::CancelJob,
        ];
        for (i, op) in ops.iter().enumerate() {
            let msg = IppMessage::request(*op, (i + 1) as i32)
                .with_group(standard_operation_group("ipp://localhost/ipp/print"));
            let wire = msg.encode().unwrap();
            let back = IppMessage::decode(&wire).unwrap();
            assert_eq!(back.operation(), Some(*op));
        }

        let resp = IppMessage::response(IppStatus::ServerErrorBusy, 99).with_group({
            let mut g = IppAttrGroup::new(IppAttrGroupTag::Operation);
            g.add("attributes-charset", IppValue::Charset("utf-8".into()))
                .add(
                    "attributes-natural-language",
                    IppValue::NaturalLanguage("en".into()),
                )
                .add("status-message", IppValue::Text("printer busy".into()));
            g
        });
        let wire = resp.encode().unwrap();
        let back = IppMessage::decode(&wire).unwrap();
        assert_eq!(back.status(), IppStatus::ServerErrorBusy);
        assert!(back.status().is_server_error());
        assert!(back.status().is_transient());
        assert!(!back.status().is_success());
    }

    #[test]
    fn truncated_and_malformed_ipp_rejected_without_panic() {
        // Every prefix of a valid encoded message must fail cleanly.
        let valid = build_send_document(
            12,
            "ipp://printer.local/ipp/print",
            101,
            "application/pdf",
            true,
            b"DOC".to_vec(),
        )
        .encode()
        .unwrap();

        // Excluding the trailing document bytes, every prefix before the 0x03 end tag fails.
        let end_tag_pos = valid.len() - 4; // 3 payload bytes + 1 end tag
        for cut in 0..=end_tag_pos {
            let res = IppMessage::decode(&valid[..cut]);
            assert!(res.is_err(), "prefix of len {} should fail", cut);
        }

        // Invalid version 0.0
        assert_eq!(
            IppMessage::decode(&[0, 0, 0, 2, 0, 0, 0, 1, 0x03]),
            Err(IppError::InvalidVersion(0, 0))
        );

        // Invalid request-id (0)
        assert_eq!(
            IppMessage::decode(&[2, 0, 0, 2, 0, 0, 0, 0, 0x03]),
            Err(IppError::InvalidRequestId(0))
        );

        // Missing end-of-attributes tag
        assert_eq!(
            IppMessage::decode(&[2, 0, 0, 2, 0, 0, 0, 1, 0x01]),
            Err(IppError::MissingEndTag)
        );

        // Attribute before any group delimiter
        assert_eq!(
            IppMessage::decode(&[2, 0, 0, 2, 0, 0, 0, 1, 0x21, 0, 1, b'a', 0, 4, 0, 0, 0, 1, 0x03]),
            Err(IppError::AttributeBeforeGroup)
        );

        // Orphan additional value (name_len == 0 with no previous attribute)
        assert_eq!(
            IppMessage::decode(&[2, 0, 0, 2, 0, 0, 0, 1, 0x01, 0x21, 0, 0, 0, 4, 0, 0, 0, 1, 0x03]),
            Err(IppError::OrphanAdditionalValue)
        );

        // Invalid integer length (2 instead of 4)
        assert_eq!(
            IppMessage::decode(&[2, 0, 0, 2, 0, 0, 0, 1, 0x01, 0x21, 0, 1, b'x', 0, 2, 0, 1, 0x03]),
            Err(IppError::InvalidValueLength {
                tag: 0x21,
                expected: 4,
                actual: 2
            })
        );

        // Invalid boolean value byte (0x02)
        assert_eq!(
            IppMessage::decode(&[2, 0, 0, 2, 0, 0, 0, 1, 0x01, 0x22, 0, 1, b'b', 0, 1, 0x02, 0x03]),
            Err(IppError::InvalidBoolean(0x02))
        );

        // Invalid UTF-8 in keyword
        assert_eq!(
            IppMessage::decode(&[
                2, 0, 0, 2, 0, 0, 0, 1, 0x01, 0x44, 0, 1, b'k', 0, 2, 0xFF, 0xFE, 0x03
            ]),
            Err(IppError::InvalidUtf8)
        );

        // Invalid group delimiter tag 0x0F
        assert_eq!(
            IppMessage::decode(&[2, 0, 0, 2, 0, 0, 0, 1, 0x0F, 0x03]),
            Err(IppError::InvalidGroupTag(0x0F))
        );
    }

    #[test]
    fn mdns_txt_capabilities_parse_airprint_and_ipp_everywhere() {
        let txt = [
            "txtvers=1",
            "rp=ipp/print",
            "product=(Brother HL-L2350DW)",
            "pdl=application/pdf,image/pwg-raster,image/urf,image/jpeg",
            "Color=T",
            "Duplex=T",
            "PaperMax=legal-A4",
            "URF=W8,SRGB24,CP1,RS600,DM1",
            "UUID=5452532d-1234-5678-9abc-def012345678",
            "adminurl=http://printer.local./net/net/airprint.html",
            "priority=25",
        ];

        let caps = PrinterCapabilities::from_mdns_txt_records(&txt);
        assert!(caps.duplex);
        assert!(caps.color);
        assert!(caps.pdf_supported);
        assert!(caps.pwg_raster_supported);
        assert!(caps.urf_supported);
        assert!(caps.supports_ipp_everywhere());
        assert!(caps.supports_airprint());
        assert_eq!(caps.resource_path.as_deref(), Some("ipp/print"));
        assert_eq!(caps.product.as_deref(), Some("Brother HL-L2350DW"));
        assert_eq!(caps.priority, 25);
        assert!(caps.paper_sizes.contains(&PaperSize::Letter));
        assert!(caps.paper_sizes.contains(&PaperSize::Legal));
        assert!(caps.paper_sizes.contains(&PaperSize::A4));
        assert_eq!(caps.pdl_formats.len(), 4);
    }

    #[test]
    fn mdns_txt_wire_parsing_and_truncation_rejection() {
        let mut rdata = Vec::new();
        for entry in [
            "Duplex=F",
            "Color=F",
            "pdl=image/pwg-raster",
            "PaperMax=tabloid-A3",
            "media=iso_a5_148x210mm",
        ] {
            rdata.push(entry.len() as u8);
            rdata.extend_from_slice(entry.as_bytes());
        }

        let caps = PrinterCapabilities::from_mdns_txt_wire(&rdata).expect("valid TXT wire");
        assert!(!caps.duplex);
        assert!(!caps.color);
        assert!(!caps.pdf_supported);
        assert!(caps.pwg_raster_supported);
        assert!(caps.supports_ipp_everywhere());
        assert!(caps.paper_sizes.contains(&PaperSize::Tabloid));
        assert!(caps.paper_sizes.contains(&PaperSize::A3));
        assert!(caps.paper_sizes.contains(&PaperSize::A5));

        // Truncated length-prefixed entry must fail cleanly.
        let bad = [10u8, b'a', b'=', b'b'];
        assert_eq!(
            PrinterCapabilities::from_mdns_txt_wire(&bad),
            Err(IppError::MalformedTxtRecord)
        );
    }
}
