// SPDX-License-Identifier: GPL-3.0-only
//! Stand-in for `curl-sys` in the native SexOS cargo: no libcurl is linked.
#![allow(non_camel_case_types)]
pub type CURLcode = u32;
pub const CURLE_HTTP2_STREAM: CURLcode = 92;

pub fn rust_crate_version() -> &'static str {
    "none"
}
