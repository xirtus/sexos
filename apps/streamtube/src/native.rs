// SPDX-License-Identifier: GPL-3.0-only
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use serde_json::Value;

pub const MAX_WATCH_DATA: usize = 4 * 1024 * 1024;

fn page_data<'a>(html: &'a str, variable: &'a str) -> impl Iterator<Item = Value> + 'a {
    let assignments = [
        format!("var {variable}"),
        format!("window[\"{variable}\"]"),
        format!("window['{variable}']"),
    ];
    let json_id = match variable {
        "ytInitialData" => "yt-initial-data",
        "ytInitialPlayerResponse" => "yt-initial-player-response",
        _ => "",
    };
    let ids = [format!("id=\"{json_id}\""), format!("id='{json_id}'")];
    html.match_indices("<script")
        .filter_map(move |(offset, prefix)| {
            let script = &html[offset + prefix.len()..];
            if !script.starts_with(|c: char| c == '>' || c.is_ascii_whitespace()) {
                return None;
            }
            let (attrs, body) = script.split_once('>')?;
            let (body, _) = body.split_once("</script>")?;
            let mut attributes = attrs.split_ascii_whitespace();
            let typed_json = attributes
                .clone()
                .any(|attr| ids.iter().any(|id| id == attr))
                && attributes.any(|attr| {
                    matches!(
                        attr,
                        "type=\"application/json\"" | "type='application/json'"
                    )
                });
            let data = if typed_json {
                body
            } else {
                assignments.iter().find_map(|name| {
                    body.trim_start()
                        .strip_prefix(name.as_str())?
                        .trim_start()
                        .strip_prefix('=')
                })?
            };
            let end = data.floor_char_boundary(data.len().min(MAX_WATCH_DATA));
            serde_json::Deserializer::from_str(&data[..end])
                .into_iter::<Value>()
                .next()?
                .ok()
        })
}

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

pub fn search(html: &str) -> Vec<(String, String, String)> {
    let mut rows = Vec::new();
    if let Some(data) = page_data(html, "ytInitialData").next() {
        fn visit(node: &Value, rows: &mut Vec<(String, String, String)>) {
            if rows.len() >= 48 {
                return;
            }
            if let Some(video) = node.get("videoRenderer") {
                if let (Some(id), Some(title)) = (
                    video["videoId"].as_str(),
                    video.pointer("/title/runs/0/text").and_then(Value::as_str),
                ) && super::valid_id(id)
                    && !rows.iter().any(|row| row.0 == id)
                {
                    let channel = video
                        .pointer("/ownerText/runs/0/text")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    rows.push((id.into(), title.into(), channel.into()));
                }
            } else if let Some(object) = node.as_object() {
                for value in object.values() {
                    visit(value, rows);
                }
            } else if let Some(array) = node.as_array() {
                for value in array {
                    visit(value, rows);
                }
            }
        }
        visit(&data, &mut rows);
    }
    rows
}
