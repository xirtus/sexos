// SPDX-License-Identifier: GPL-3.0-only
//! The bridge's loopback control envelope. Authentication fields end here.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;

#[derive(Deserialize)]
pub struct Envelope<'a> {
    pub method: Option<String>,
    pub caller: Option<String>,
    pub fax_key: Option<String>,
    pub timeout_ms: Option<u64>,
    #[serde(borrow)]
    pub params: Option<&'a RawValue>,
    // Older wave/snapshot callers sent these as top-level fields.
    name: Option<String>,
    role: Option<String>,
    status: Option<String>,
    label: Option<String>,
}

impl<'a> Envelope<'a> {
    pub fn parse(input: &'a str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(input)
    }

    pub fn params_object(&self) -> Option<&'a str> {
        match self.params {
            Some(raw) if raw.get().starts_with('{') => Some(raw.get()),
            Some(_) => None,
            None => Some("{}"),
        }
    }

    pub fn device_event(&self) -> String {
        #[derive(Serialize)]
        struct Event<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            role: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            status: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            label: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            params: Option<&'a RawValue>,
        }
        serde_json::to_string(&Event {
            name: self.name.as_deref(),
            role: self.role.as_deref(),
            status: self.status.as_deref(),
            label: self.label.as_deref(),
            params: self.params,
        })
        .expect("event JSON serialization")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReservationParams {
    pub ttl_ms: u64,
    #[serde(default, deserialize_with = "present_session")]
    pub session: Option<String>,
}

fn present_session<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

pub fn reservation(params: &str) -> Option<ReservationParams> {
    serde_json::from_str(params).ok()
}

pub fn request(
    method: &str,
    caller: &str,
    params: &str,
    key: Option<&str>,
) -> Result<String, String> {
    let params: &RawValue =
        serde_json::from_str(params).map_err(|_| String::from("params must be a JSON object"))?;
    if !params.get().starts_with('{') || params.get().contains(['\r', '\n']) {
        return Err(String::from(
            "params must be one JSON object on a single line",
        ));
    }
    #[derive(Serialize)]
    struct Request<'a> {
        method: &'a str,
        caller: &'a str,
        params: &'a RawValue,
        #[serde(skip_serializing_if = "Option::is_none")]
        fax_key: Option<&'a str>,
    }
    serde_json::to_string(&Request {
        method,
        caller,
        params,
        fax_key: key,
    })
    .map_err(|_| String::from("invalid control request"))
}
