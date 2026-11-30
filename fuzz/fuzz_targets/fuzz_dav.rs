// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_dav::dav::{self, Kind};
use sex_dav::sync::{self, Collection, Item};
use sex_dav::xml;
use sex_dav::{DavResponse, DavTransport, Error, FileAccount};

struct FuzzTransport<'a> {
    body: &'a [u8],
    calls: usize,
}

impl<'a> DavTransport for FuzzTransport<'a> {
    fn request(
        &mut self,
        _method: &str,
        _path: &str,
        _content_type: &str,
        _headers: &[(&str, &str)],
        _body: &[u8],
    ) -> Result<DavResponse, Error> {
        self.calls += 1;
        if self.calls > 8 {
            return Err(Error::Status(500));
        }
        Ok(DavResponse {
            status: 207,
            etag: Some(String::from("\"fuzz-etag\"")),
            body: self.body.to_vec(),
        })
    }
}

fn exercise_dav(text: &str, raw: &[u8]) {
    // 1. XML parser + tree queries
    if let Ok(elem) = xml::parse(text) {
        let _ = elem.text();
        let _ = elem.find("DAV:", "multistatus");
        let _ = elem.child("DAV:", "response");
        for child in elem.elements().take(32) {
            let _ = child.text();
        }
    }

    // 2. DAV multistatus & color parsers
    let _ = dav::parse_multistatus(text);
    let _ = dav::parse_color(text);

    // 3. Account, URL, and UID helpers
    let _ = FileAccount::parse(text);
    let _ = sex_dav::split_url(text);
    let _ = sex_dav::resolve("https://dav.example.org/calendars/me/", text);
    let _ = sex_dav::unpercent(text);
    let _ = sex_dav::resource_name(text, ".ics");
    let _ = sync::find_uid(text);

    // 4. Discovery and sync state machine with mock transport returning fuzzed bodies
    let mut t_cal = FuzzTransport { body: raw, calls: 0 };
    let _ = sync::discover(&mut t_cal, "/dav/", Kind::Calendar);

    let mut t_card = FuzzTransport { body: raw, calls: 0 };
    let _ = sync::discover(&mut t_card, "/dav/", Kind::Contacts);

    let mut t_sync = FuzzTransport { body: raw, calls: 0 };
    let mut col = Collection {
        path: String::from("/dav/calendars/me/home/"),
        ctag: String::from("ctag-1"),
        sync_token: String::from("tok-1"),
    };
    let mut items = vec![Item::new("uid-1", String::from("BEGIN:VCALENDAR\r\nUID:uid-1\r\nEND:VCALENDAR\r\n"))];
    let _ = sync::sync(&mut t_sync, Kind::Calendar, &mut col, &mut items);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 65_536 {
        return;
    }
    if let Ok(text) = core::str::from_utf8(data) {
        exercise_dav(text, data);
    } else {
        let lossy = String::from_utf8_lossy(data);
        exercise_dav(&lossy, data);
    }
});
