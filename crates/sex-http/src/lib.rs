// SPDX-License-Identifier: GPL-3.0-only
//! Bounded pure HTTP framing under immutable BOOT hostname/port data. No route,
//! capability, TLS, allocator or publication authority is provided by parsing.
//! Fixed resources select their own request path and expected MIME; legacy
//! entry points retain the text/plain profile and exact original wire bytes.
//! `h2` is the HTTP/2 client for the open web; it alone uses the allocator.
#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;
mod codec;
pub mod conn_coalesce;
pub mod cookie_jar;
pub mod h2;
pub mod h2_h3_mux;
pub mod h3;
pub mod hpack_dynamic;
pub mod http_cache_compress;
pub mod sse_webtransport;
pub mod tls13_trust_hsts;
pub mod web_security_policy;
pub use codec::*;
pub use h2_h3_mux::*;
