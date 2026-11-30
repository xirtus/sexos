// SPDX-License-Identifier: GPL-3.0-only
//! Request hints supplied by media resolvers. The player owns connection,
//! framing and range headers. Authentication values come only from this source.
use alloc::{string::String, vec::Vec};

const NAMES: &[&str] = &[
    "User-Agent",
    "Referer",
    "Origin",
    "Accept",
    "Accept-Language",
    "Cookie",
    "Authorization",
];
const VALUE_MAX: usize = 2048;

#[derive(Clone, Default)]
pub struct MediaHeaders(Vec<(&'static str, String)>);

impl core::fmt::Debug for MediaHeaders {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|(name, _)| name))
            .finish()
    }
}

impl MediaHeaders {
    pub fn set(&mut self, name: &str, value: &str) {
        let Some(&key) = NAMES.iter().find(|k| name.eq_ignore_ascii_case(k)) else {
            return;
        };
        if value.len() > VALUE_MAX || value.bytes().any(|b| b < 32 || b == 127) {
            return;
        }
        let value = value.trim();
        if value.is_empty() {
            return;
        }
        if let Some((_, old)) = self.0.iter_mut().find(|(k, _)| *k == key) {
            *old = String::from(value);
        } else {
            self.0.push((key, String::from(value)));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.0.iter().map(|(key, value)| (*key, value.as_str()))
    }
    /// Construct one range GET. The encoder takes Cookie and Referer separately
    /// from ordinary headers. The caller clears these hints on a change of origin.
    pub fn range_request<T>(
        &self,
        url: &str,
        range: &str,
        send: impl FnOnce(&crate::Request<'_>, Option<&str>) -> T,
    ) -> T {
        let mut fields = alloc::vec![("Range", range)];
        let mut cookie = None;
        let mut referrer = None;
        for (name, value) in self.iter() {
            match name {
                "Cookie" => cookie = Some(value),
                "Referer" => referrer = Some(value),
                _ => fields.push((name, value)),
            }
        }
        send(
            &crate::Request {
                method: "GET",
                url,
                headers: &fields,
                body: &[],
                trusted_origin: true,
                referrer,
            },
            cookie,
        )
    }

    /// In a request file the bounded header block precedes a blank line. The
    /// remaining bytes belong to the URL, including signed queries and spaces.
    pub fn encode_file(&self, url: &str) -> String {
        let mut text = String::new();
        for (key, value) in self.iter() {
            text.push_str(key);
            text.push(':');
            text.push_str(value);
            text.push('\n');
        }
        text.push('\n');
        text.push_str(url);
        text
    }
    pub fn decode_file(data: &str) -> Option<(Self, &str)> {
        if let Some(url) = data.strip_prefix('\n') {
            return crate::is_http_url(url).then(|| (Self::default(), url));
        }
        let (block, url) = data.split_once("\n\n")?;
        if block.len() > NAMES.len() * (VALUE_MAX + 32) || !crate::is_http_url(url) {
            return None;
        }
        let mut headers = Self::default();
        for line in block.lines() {
            let (name, value) = line.split_once(':')?;
            headers.set(name, value);
        }
        Some((headers, url))
    }
}
