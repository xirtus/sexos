// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_dav::dav::{parse_color, parse_multistatus};
use sex_dav::sync::find_uid;
use sex_dav::xml;
use sex_dav::{resolve, resource_name, split_url, unpercent, FileAccount};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = core::str::from_utf8(data) else {
        return;
    };

    // 1. XML parser (must reject doctypes, unbounded depth, malformed tags safely).
    if let Ok(el) = xml::parse(text) {
        let _ = el.text();
        let _ = el.find("DAV:", "response");
        for _ in el.elements().take(32) {}
    }

    // 2. WebDAV/CalDAV/CardDAV multistatus response & color parser.
    let _ = parse_multistatus(text);
    let _ = parse_color(text);

    // 3. iCalendar/vCard UID extraction, account config, and URL/path helpers.
    let _ = find_uid(text);
    let _ = FileAccount::parse(text);
    let _ = split_url(text);
    let _ = resolve("https://dav.example.com/calendars/user/", text);
    let _ = unpercent(text);
    let _ = resource_name(text, ".ics");
});
