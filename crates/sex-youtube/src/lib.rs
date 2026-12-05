// SPDX-License-Identifier: GPL-3.0-only
//! YouTube's public player answers, read on SexOS: the signed H.264/AAC sources of an
//! on-demand video, its English caption track, and a live video's HLS playlists.
//! Stream Tube and Kaleidoscope both play YouTube through this, with no helper machine.
#![no_std]
extern crate alloc;
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use serde_json::Value;

pub const MAX_WATCH_DATA: usize = 4 * 1024 * 1024;

pub fn valid_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

/// The headers that go with [`player_body`].
pub const PLAYER_HEADERS: [(&str, &str); 4] = [
    ("Content-Type", "application/json"),
    ("User-Agent", CLIENT_USER_AGENT),
    ("X-Youtube-Client-Name", CLIENT_NAME),
    ("X-Youtube-Client-Version", CLIENT_VERSION),
];

pub const PLAYER_URL: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
// The Android public player URLs currently stop serving large GVS ranges
// without a Proof of Origin token. IOS_PRODUCER returns ordinary signed MP4
// ranges for public videos; keep its request identity together so a future
// upstream change is visible at the first player response.
pub const CLIENT_NAME: &str = "92";
pub const CLIENT_VERSION: &str = "0.147.945";
pub const CLIENT_USER_AGENT: &str = "com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";

pub fn player_body(id: &str) -> String {
    serde_json::json!({"context":{"client":{"clientName":"IOS_PRODUCER","clientVersion":CLIENT_VERSION,"deviceMake":"Apple","deviceModel":"iPhone16,2","osName":"iPhone","osVersion":"18.3.2.22D82"}},"videoId":id}).to_string()
}

pub struct Media {
    pub video: String,
    pub audio: Option<String>,
    pub title: String,
    pub captions: Option<String>,
}

fn media_url(entry: &Value) -> Option<&str> {
    let url = entry["url"].as_str()?;
    let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
    (host.ends_with(".googlevideo.com")
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        && path.starts_with("videoplayback?")
        && !url.bytes().any(|b| b <= 32 || b == 127))
    .then_some(url)
}

pub fn source(json: &str, id: &str, limit: u16, audio_only: bool) -> Result<Media, &'static str> {
    let p: Value = serde_json::from_str(json).map_err(|_| "Invalid YouTube player response.")?;
    if p["playabilityStatus"]["status"] != "OK" || p["videoDetails"]["videoId"] != id {
        return Err("YouTube did not return a playable public video.");
    }
    let data = &p["streamingData"];
    let formats = |name: &str| data[name].as_array().into_iter().flatten();
    let video = |name: &str, muxed: bool| {
        formats(name)
            .filter_map(|entry| {
                let mime = entry["mimeType"].as_str()?;
                let h = entry["height"].as_u64()?;
                (h > 0
                    && h <= u64::from(limit)
                    && mime.starts_with("video/mp4;")
                    && mime.contains("avc1.")
                    && (!muxed || mime.contains("mp4a.")))
                .then_some((h, media_url(entry)?))
            })
            .max_by_key(|(h, _)| *h)
    };
    let audio = formats("adaptiveFormats")
        .filter_map(|entry| {
            let mime = entry["mimeType"].as_str()?;
            (mime.starts_with("audio/mp4;") && mime.contains("mp4a."))
                .then_some((entry["bitrate"].as_u64().unwrap_or(0), media_url(entry)?))
        })
        .max_by_key(|(rate, _)| *rate)
        .map(|(_, url)| url);
    let (video, audio) = if audio_only {
        (audio.ok_or("No direct AAC track.")?, None)
    } else {
        let muxed = video("formats", true);
        match (video("adaptiveFormats", false), audio) {
            (Some((h, url)), Some(sound)) if muxed.is_none_or(|(mh, _)| h > mh) => {
                (url, Some(sound))
            }
            _ => (
                muxed
                    .ok_or("No compatible signed H.264/AAC sources within the quality limit.")?
                    .1,
                None,
            ),
        }
    };
    Ok(Media {
        video: video.into(),
        audio: audio.map(String::from),
        title: p["videoDetails"]["title"].as_str().unwrap_or(id).into(),
        captions: caption_url(&p),
    })
}

/// The English caption track's address from a player response, as WebVTT:
/// uploaded English first, then English speech recognition.
pub fn caption_url(p: &Value) -> Option<String> {
    let tracks = p
        .pointer("/captions/playerCaptionsTracklistRenderer/captionTracks")?
        .as_array()?;
    let english = |t: &&Value| {
        t["languageCode"]
            .as_str()
            .is_some_and(|l| l == "en" || l.starts_with("en-"))
    };
    let track = tracks
        .iter()
        .filter(english)
        .find(|t| t["kind"].as_str() != Some("asr"))
        .or_else(|| tracks.iter().find(english))?;
    let base = track["baseUrl"].as_str()?;
    let base = if base.starts_with('/') {
        format!("https://www.youtube.com{base}")
    } else {
        base.into()
    };
    (base.starts_with("https://www.youtube.com/api/timedtext?")
        && !base.bytes().any(|b| b <= 32 || b == 127))
    .then(|| format!("{base}&fmt=vtt"))
}

/// The HLS address a live (or post-live) video plays from.
pub fn hls_url(json: &str, id: &str) -> Result<(String, String), &'static str> {
    let p: Value = serde_json::from_str(json).map_err(|_| "Invalid YouTube player response.")?;
    if p["playabilityStatus"]["status"] != "OK" || p["videoDetails"]["videoId"] != id {
        return Err("YouTube did not return a playable live video.");
    }
    let url = p["streamingData"]["hlsManifestUrl"]
        .as_str()
        .filter(|u| u.starts_with("https://") && !u.bytes().any(|b| b <= 32 || b == 127))
        .ok_or("YouTube returned no live stream for this video.")?;
    Ok((url.into(), p["videoDetails"]["title"].as_str().unwrap_or(id).into()))
}

/// Resolve `reference` against the playlist at `base`.
pub fn join_url(base: &str, reference: &str) -> String {
    if reference.starts_with("https://") || reference.starts_with("http://") {
        return reference.into();
    }
    let scheme_end = base.find("://").map_or(0, |i| i + 3);
    if reference.starts_with('/') {
        let host_end = base[scheme_end..].find('/').map_or(base.len(), |i| i + scheme_end);
        return format!("{}{reference}", &base[..host_end]);
    }
    let path = base.split(['?', '#']).next().unwrap_or(base);
    let dir = path.rfind('/').filter(|&i| i >= scheme_end).map_or(path, |i| &path[..=i]);
    format!("{dir}{reference}")
}

/// The best H.264 variant of an HLS master playlist within `limit` lines of height.
pub fn hls_variant(master: &str, base: &str, limit: u16) -> Option<String> {
    let mut best: Option<(u64, u64, String)> = None;
    let mut fallback: Option<(u64, String)> = None;
    let mut lines = master.lines().map(str::trim);
    while let Some(line) = lines.next() {
        let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") else {
            continue;
        };
        let Some(uri) = lines.by_ref().find(|l| !l.is_empty() && !l.starts_with('#')) else {
            break;
        };
        let attr = |name: &str| {
            attrs.split(',').find_map(|kv| kv.trim().strip_prefix(name)?.strip_prefix('='))
        };
        let height = attr("RESOLUTION")
            .and_then(|r| r.split_once('x'))
            .and_then(|(_, h)| h.parse::<u64>().ok())
            .unwrap_or(0);
        let bandwidth = attr("BANDWIDTH").and_then(|b| b.parse().ok()).unwrap_or(0);
        let avc = !attrs.contains("CODECS") || attrs.contains("avc1");
        let url = join_url(base, uri);
        if !avc {
            continue;
        }
        if height <= u64::from(limit) {
            if best.as_ref().is_none_or(|(h, b, _)| (height, bandwidth) > (*h, *b)) {
                best = Some((height, bandwidth, url));
            }
        } else if fallback.as_ref().is_none_or(|(h, _)| height < *h) {
            fallback = Some((height, url));
        }
    }
    best.map(|(_, _, u)| u).or(fallback.map(|(_, u)| u))
}

#[derive(Debug, Default, PartialEq)]
pub struct MediaPlaylist {
    pub sequence: u64,
    pub target_ms: u64,
    pub ended: bool,
    pub segments: Vec<String>,
}

pub fn hls_media(text: &str, base: &str) -> MediaPlaylist {
    let mut list = MediaPlaylist { target_ms: 5000, ..MediaPlaylist::default() };
    for line in text.lines().map(str::trim) {
        if let Some(n) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            list.sequence = n.trim().parse().unwrap_or(0);
        } else if let Some(n) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            list.target_ms = n.trim().parse::<u64>().unwrap_or(5).clamp(1, 30) * 1000;
        } else if line.starts_with("#EXT-X-ENDLIST") {
            list.ended = true;
        } else if !line.is_empty() && !line.starts_with('#') {
            list.segments.push(join_url(base, line));
        }
    }
    list
}
