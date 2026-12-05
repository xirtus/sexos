// SPDX-License-Identifier: GPL-3.0-only
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use serde_json::Value;

pub const MAX_WATCH_DATA: usize = 4 * 1024 * 1024;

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
    })
}

pub const SEARCH_URL: &str = "https://www.youtube.com/youtubei/v1/search?prettyPrint=false";
// The public WEB client answers search with compact JSON (about a fifth of the
// results page once compressed) and pages further with continuation tokens.
pub const WEB_CLIENT_NAME: &str = "1";
pub const WEB_CLIENT_VERSION: &str = "2.20261203.03.00";
pub const MAX_SEARCH_DATA: usize = 2 * 1024 * 1024;
pub const MAX_RESULTS: usize = 400;
pub const MAX_THUMBNAIL: usize = 96 * 1024;

pub fn search_body(query: &str, continuation: Option<&str>) -> String {
    let context = serde_json::json!({"client":{"clientName":"WEB","clientVersion":WEB_CLIENT_VERSION,"hl":"en","gl":"US"}});
    match continuation {
        Some(token) => serde_json::json!({"context":context,"continuation":token}),
        None => serde_json::json!({"context":context,"query":query}),
    }
    .to_string()
}

#[derive(Debug, Default, PartialEq)]
pub struct Found {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub channel_id: String,
    pub seconds: u32,
    pub live: bool,
    pub short: bool,
}

#[derive(Debug, Default)]
pub struct SearchPage {
    pub rows: Vec<Found>,
    pub more: Option<String>,
}

fn text(node: &Value) -> Option<&str> {
    node["simpleText"]
        .as_str()
        .or_else(|| node.pointer("/runs/0/text").and_then(Value::as_str))
        .or_else(|| node["content"].as_str())
}

/// "1:02:03" -> 3723 seconds.
pub fn clock_seconds(clock: &str) -> u32 {
    let mut total = 0u32;
    for part in clock.trim().split(':') {
        let Ok(value) = part.parse::<u32>() else {
            return 0;
        };
        total = total.saturating_mul(60).saturating_add(value);
    }
    total
}

fn video_renderer(video: &Value) -> Option<Found> {
    let id = video["videoId"].as_str()?;
    let title = text(&video["title"])?;
    let owner = video["ownerText"]
        .pointer("/runs/0")
        .or_else(|| video["longBylineText"].pointer("/runs/0"));
    let overlays = video["thumbnailOverlays"].as_array().into_iter().flatten();
    let live = video["badges"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|b| b.pointer("/metadataBadgeRenderer/style").and_then(Value::as_str) == Some("BADGE_STYLE_TYPE_LIVE_NOW"))
        || overlays.clone().any(|o| {
            o.pointer("/thumbnailOverlayTimeStatusRenderer/style").and_then(Value::as_str) == Some("LIVE")
        });
    let short = overlays.clone().any(|o| {
        o.pointer("/thumbnailOverlayTimeStatusRenderer/style").and_then(Value::as_str) == Some("SHORTS")
    }) || video
        .pointer("/navigationEndpoint/reelWatchEndpoint")
        .is_some();
    Some(Found {
        id: id.into(),
        title: title.into(),
        channel: owner
            .and_then(|o| o["text"].as_str())
            .unwrap_or("")
            .into(),
        channel_id: owner
            .and_then(|o| o.pointer("/navigationEndpoint/browseEndpoint/browseId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
        seconds: text(&video["lengthText"]).map_or(0, clock_seconds),
        live,
        short,
    })
}

fn shorts_lockup(item: &Value) -> Option<Found> {
    let id = item
        .pointer("/onTap/innertubeCommand/reelWatchEndpoint/videoId")
        .and_then(Value::as_str)?;
    let title = item
        .pointer("/overlayMetadata/primaryText/content")
        .and_then(Value::as_str)
        .or_else(|| {
            item["accessibilityText"]
                .as_str()
                .map(|a| a.rsplit_once(", ").map_or(a, |(t, _)| t))
        })?;
    Some(Found { id: id.into(), title: title.into(), short: true, ..Found::default() })
}

fn reel_item(item: &Value) -> Option<Found> {
    Some(Found {
        id: item["videoId"].as_str()?.into(),
        title: text(&item["headline"])?.into(),
        short: true,
        ..Found::default()
    })
}

fn video_lockup(item: &Value) -> Option<Found> {
    if item["contentType"].as_str()? != "LOCKUP_CONTENT_TYPE_VIDEO" {
        return None;
    }
    let meta = item.pointer("/metadata/lockupMetadataViewModel")?;
    let rows = meta
        .pointer("/metadata/contentMetadataViewModel/metadataRows")
        .and_then(Value::as_array);
    let channel = rows
        .and_then(|rows| rows.first())
        .and_then(|row| row.pointer("/metadataParts/0/text/content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let badge = item
        .pointer("/contentImage/thumbnailViewModel/overlays")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|o| o.pointer("/thumbnailBottomOverlayViewModel/badges/0/thumbnailBadgeViewModel")
            .or_else(|| o.pointer("/thumbnailOverlayBadgeViewModel/thumbnailBadges/0/thumbnailBadgeViewModel")))
        .next();
    let badge_text = badge.and_then(|b| b["text"].as_str()).unwrap_or("");
    Some(Found {
        id: item["contentId"].as_str()?.into(),
        title: meta.pointer("/title/content").and_then(Value::as_str)?.into(),
        channel: channel.into(),
        seconds: clock_seconds(badge_text),
        live: badge
            .and_then(|b| b["badgeStyle"].as_str())
            .is_some_and(|s| s.contains("LIVE")),
        ..Found::default()
    })
}

/// Videos and Shorts from a youtubei search answer, first page or continuation,
/// and the token for the next page.
pub fn search_page(json: &str) -> SearchPage {
    let mut page = SearchPage::default();
    let Ok(data) = serde_json::from_str::<Value>(json) else {
        return page;
    };
    fn visit(node: &Value, page: &mut SearchPage) {
        let found = if let Some(v) = node.get("videoRenderer") {
            video_renderer(v)
        } else if let Some(v) = node.get("shortsLockupViewModel") {
            shorts_lockup(v)
        } else if let Some(v) = node.get("reelItemRenderer") {
            reel_item(v)
        } else if let Some(v) = node.get("lockupViewModel") {
            video_lockup(v)
        } else {
            if let Some(token) = node
                .pointer("/continuationItemRenderer/continuationEndpoint/continuationCommand/token")
                .and_then(Value::as_str)
            {
                page.more = Some(token.into());
            }
            if let Some(object) = node.as_object() {
                for value in object.values() {
                    visit(value, page);
                }
            } else if let Some(array) = node.as_array() {
                for value in array {
                    visit(value, page);
                }
            }
            return;
        };
        if let Some(found) = found
            && super::valid_id(&found.id)
            && !page.rows.iter().any(|row| row.id == found.id)
        {
            page.rows.push(found);
        }
    }
    visit(&data, &mut page);
    page
}

/// Search suggestions from YouTube's public completion service. It answers either
/// plain JSON (`["q",["a","b"]]`) or the same array wrapped in a JavaScript call.
pub const SUGGEST_URL: &str = "https://suggestqueries-clients6.youtube.com/complete/search?client=youtube&ds=yt&hl=en&q=";

pub fn suggestions(body: &str) -> Vec<String> {
    let start = body.find('[').unwrap_or(0);
    let end = body.rfind(']').map_or(body.len(), |e| e + 1);
    let Ok(data) = serde_json::from_str::<Value>(body.get(start..end).unwrap_or("")) else {
        return Vec::new();
    };
    data[1]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row.as_str().or_else(|| row[0].as_str()))
        .filter(|s| !s.is_empty())
        .take(5)
        .map(String::from)
        .collect()
}

pub fn thumbnail_url(id: &str) -> String {
    format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg")
}
