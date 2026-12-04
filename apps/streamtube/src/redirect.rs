// SPDX-License-Identifier: GPL-3.0-only
use alloc::string::String;
use sex_fetch::{Head, Url, join};

pub const LIMIT: u8 = 5;

/// Follow HTTP redirects without sending a secure request over plaintext.
pub fn target(base: &str, head: &Head, hops: u8) -> Result<Option<String>, &'static str> {
    if !head.is_redirect() {
        return Ok(None);
    }
    if hops >= LIMIT {
        return Err("Too many redirects.");
    }
    let location = head.get("location").unwrap();
    let next = join(base, location).ok_or("Invalid redirect address.")?;
    let from = Url::parse(base).map_err(|_| "Invalid request address.")?;
    let to = Url::parse(&next).map_err(|_| "Invalid redirect address.")?;
    if from.secure && !to.secure {
        return Err("The site redirected to an insecure connection.");
    }
    Ok(Some(next))
}

/// A redirected POST becomes GET for 301, 302 and 303.
pub fn keeps_post(status: u16) -> bool {
    matches!(status, 307 | 308)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, location: &str) -> Head {
        let raw = alloc::format!("HTTP/1.1 {status} Test\r\nLocation: {location}\r\n\r\n");
        sex_fetch::parse_head(raw.as_bytes()).unwrap().unwrap().0
    }

    #[test]
    fn follows_relative_and_cross_host_media_locations() {
        let from = "https://origin.googlevideo.com/videoplayback?old=1";
        let next = reply(302, "//cache.googlevideo.com/videoplayback?range=0-262143");
        assert_eq!(
            target(from, &next, 0).unwrap().as_deref(),
            Some("https://cache.googlevideo.com/videoplayback?range=0-262143")
        );
        assert_eq!(
            target(from, &reply(307, "?new=1"), 1).unwrap().as_deref(),
            Some("https://origin.googlevideo.com/videoplayback?new=1")
        );
    }

    #[test]
    fn rejects_redirect_loops_and_insecure_or_invalid_targets() {
        let from = "https://www.youtube.com/youtubei/v1/player";
        assert!(target(from, &reply(302, "/loop"), LIMIT).is_err());
        assert!(target(from, &reply(302, "http://www.youtube.com/"), 0).is_err());
        assert!(target(from, &reply(302, "file:///dev/null"), 0).is_err());
        assert_eq!(target(from, &reply(206, "/ignored"), 0), Ok(None));
    }

    #[test]
    fn preserves_post_only_for_method_preserving_redirects() {
        for status in [301, 302, 303] {
            assert!(!keeps_post(status));
        }
        for status in [307, 308] {
            assert!(keeps_post(status));
        }
    }
}
