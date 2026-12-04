// SPDX-License-Identifier: GPL-3.0-only
use alloc::{format, string::String, vec::Vec};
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

pub fn source(html: &str, id: &str, limit: u16) -> Result<(String, String), &'static str> {
    let player = page_data(html, "ytInitialPlayerResponse")
        .find(|p| p["videoDetails"]["videoId"].as_str() == Some(id))
        .ok_or("YouTube did not return the requested player.")?;
    let formats = player["streamingData"]["formats"]
        .as_array()
        .ok_or("YouTube did not offer a direct muxed stream.")?;
    let (_, url) = formats
        .iter()
        .filter_map(|entry| {
            let mime = entry["mimeType"].as_str()?;
            let height = entry["height"].as_u64()?;
            let url = entry["url"].as_str()?;
            let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
            (height > 0
                && height <= u64::from(limit)
                && mime.starts_with("video/mp4;")
                && mime.contains("avc1.")
                && mime.contains("mp4a.")
                && host.ends_with(".googlevideo.com")
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
                && path.starts_with("videoplayback?")
                && !url.bytes().any(|b| b <= 32 || b == 127))
            .then_some((height, url))
        })
        .max_by_key(|(height, _)| *height)
        .ok_or("No direct H.264/AAC stream within the quality limit.")?;
    Ok((
        url.into(),
        player["videoDetails"]["title"]
            .as_str()
            .unwrap_or(id)
            .into(),
    ))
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
