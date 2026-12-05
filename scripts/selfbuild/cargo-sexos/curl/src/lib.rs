// SPDX-License-Identifier: GPL-3.0-only
//! Stand-in for `curl` in the native SexOS cargo (no libcurl, no C code). Handles accept
//! their options and every transfer reports that libcurl is absent. Cargo's network
//! client on SexOS is `util/network/http_async_sexos.rs`, not this crate.
use std::fmt;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(u32);

impl Error {
    pub fn new(code: u32) -> Error {
        Error(code)
    }
    pub fn code(&self) -> u32 {
        self.0
    }
    pub fn description(&self) -> &str {
        "libcurl is not part of the native SexOS cargo"
    }
    pub fn extra_description(&self) -> Option<&str> {
        None
    }
}

macro_rules! never_this_kind {
    ($($name:ident)*) => { impl Error { $(pub fn $name(&self) -> bool { false })* } };
}
never_this_kind!(is_couldnt_connect is_couldnt_resolve_proxy is_couldnt_resolve_host is_operation_timedout
    is_recv_error is_send_error is_http2_error is_http2_stream_error is_ssl_connect_error is_partial_file
    is_read_error is_write_error is_aborted_by_callback is_got_nothing is_peer_failed_verification);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.description())
    }
}

impl std::error::Error for Error {}

impl From<Error> for std::io::Error {
    fn from(error: Error) -> std::io::Error {
        std::io::Error::other(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiError(u32);

impl fmt::Display for MultiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("libcurl is not part of the native SexOS cargo")
    }
}

impl std::error::Error for MultiError {}

#[derive(Debug)]
pub struct Version;

impl Version {
    pub fn get() -> Version {
        Version
    }
    pub fn version(&self) -> &str {
        "none"
    }
    pub fn vendored(&self) -> bool {
        false
    }
    pub fn ssl_version(&self) -> Option<&str> {
        None
    }
    pub fn feature_http2(&self) -> bool {
        false
    }
}

pub mod easy {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum HttpVersion {
        Any,
        V10,
        V11,
        V2,
        V2TLS,
        V3,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[non_exhaustive]
    pub enum InfoType {
        Text,
        HeaderIn,
        HeaderOut,
        DataIn,
        DataOut,
        SslDataIn,
        SslDataOut,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SslVersion {
        Default,
        Tlsv1,
        Sslv2,
        Sslv3,
        Tlsv10,
        Tlsv11,
        Tlsv12,
        Tlsv13,
    }

    #[derive(Debug, Clone, Default)]
    pub struct SslOpt;

    impl SslOpt {
        pub fn new() -> SslOpt {
            SslOpt
        }
        pub fn no_revoke(&mut self, _on: bool) -> &mut SslOpt {
            self
        }
    }

    #[derive(Debug, Default)]
    pub struct List;

    impl List {
        pub fn new() -> List {
            List
        }
        pub fn append(&mut self, _line: &str) -> Result<(), Error> {
            Ok(())
        }
    }

    macro_rules! options {
        ($($name:ident($($arg:ident: $ty:ty),*);)*) => {
            $(pub fn $name(&mut self, $($arg: $ty),*) -> Result<(), Error> { $(let _ = $arg;)* Ok(()) })*
        };
    }

    macro_rules! handle_options {
        () => {
            options! {
                proxy(url: &str);
                proxy_cainfo(path: &str);
                ssl_options(bits: &SslOpt);
                useragent(text: &str);
                accept_encoding(text: &str);
                ssl_version(version: SslVersion);
                ssl_min_max_version(min: SslVersion, max: SslVersion);
                verbose(on: bool);
                http_version(version: HttpVersion);
                pipewait(on: bool);
                connect_timeout(timeout: Duration);
                low_speed_time(time: Duration);
                low_speed_limit(limit: u32);
                url(url: &str);
                get(on: bool);
                post(on: bool);
                put(on: bool);
                upload(on: bool);
                custom_request(method: &str);
                http_headers(list: List);
                follow_location(on: bool);
                fetch_filetime(on: bool);
                progress(on: bool);
                in_filesize(size: u64);
                post_field_size(size: u64);
            }
            pub fn cainfo<P: AsRef<Path>>(&mut self, _path: P) -> Result<(), Error> {
                Ok(())
            }
            pub fn perform(&self) -> Result<(), Error> {
                Err(Error(0))
            }
            pub fn response_code(&self) -> Result<u32, Error> {
                Ok(0)
            }
            pub fn primary_ip(&self) -> Result<Option<&str>, Error> {
                Ok(None)
            }
            pub fn effective_url(&self) -> Result<Option<&str>, Error> {
                Ok(None)
            }
            pub fn reset(&mut self) {}
        };
    }

    #[derive(Debug, Default)]
    pub struct Easy;

    impl Easy {
        pub fn new() -> Easy {
            Easy
        }
        handle_options!();
        pub fn debug_function<F>(&mut self, _f: F) -> Result<(), Error>
        where
            F: FnMut(InfoType, &[u8]) + Send + 'static,
        {
            Ok(())
        }
    }

    #[derive(Debug)]
    pub struct Easy2<H>(H);

    impl<H> Easy2<H> {
        pub fn new(handler: H) -> Easy2<H> {
            Easy2(handler)
        }
        pub fn get_ref(&self) -> &H {
            &self.0
        }
        pub fn get_mut(&mut self) -> &mut H {
            &mut self.0
        }
        handle_options!();
    }
}
