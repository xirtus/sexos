// SPDX-License-Identifier: GPL-3.0-only
//! Bounded, read-only data for the native YouTube watch surface.
use alloc::{borrow::ToOwned, collections::BTreeSet, format, string::String, vec::Vec};
use serde_json::Value;

const MAX_WATCH_DATA: usize = 4 * 1024 * 1024;
pub const CHAT_MAX: usize = 1024 * 1024;
pub const CHAT_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15 Kaleidoscope";

pub struct WatchData {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub channel_id: String,
    pub description: String,
    pub thumbnail: String,
    pub views: String,
    pub duration: Option<u64>,
    pub playback_url: Option<String>,
    pub is_live: bool,
    pub recommendations: Vec<Recommendation>,
    pub chat: Option<Chat>,
    pub transcript: Vec<TranscriptLine>,
    pub transcript_url: Option<String>,
}

pub struct Recommendation {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub thumbnail: String,
}

pub struct TranscriptLine {
    pub timestamp: String,
    pub text: String,
}

pub struct ChatMessage {
    pub id: String,
    pub author: String,
    pub text: String,
}

pub struct Chat {
    id: String,
    continuation: Option<String>,
    loaded: bool,
    pub disabled: bool,
    pub rows: Vec<ChatMessage>,
}

pub fn video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn watch_id(url: &str) -> Option<&str> {
    let (origin, query) = url.split_once("/watch?")?;
    if !matches!(
        origin,
        "https://www.youtube.com" | "https://youtube.com" | "https://m.youtube.com"
    ) {
        return None;
    }
    query
        .split('#')
        .next()?
        .split('&')
        .find_map(|part| part.strip_prefix("v=").filter(|id| video_id(id)))
}

pub fn parse(url: &str, html: &str) -> Option<WatchData> {
    let id = watch_id(url)?;
    let player = page_data(html, "ytInitialPlayerResponse")
        .find(|p| p["videoDetails"]["videoId"].as_str() == Some(id))?;
    let details = &player["videoDetails"];
    let micro = &player["microformat"]["playerMicroformatRenderer"];
    let title = text(&details["title"], 512);
    if title.is_empty() {
        return None;
    }
    let channel_id = details["channelId"]
        .as_str()
        .filter(|s| {
            s.strip_prefix("UC").is_some_and(|suffix| {
                suffix.len() == 22
                    && suffix
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            })
        })
        .unwrap_or_default();
    let is_live = details["isLive"] == true || micro["liveBroadcastDetails"]["isLiveNow"] == true;
    let initial = page_data(html, "ytInitialData").find(|data| {
        data.pointer("/currentVideoEndpoint/watchEndpoint/videoId")
            .and_then(Value::as_str)
            .is_none_or(|actual| actual == id)
    });
    let transcript = initial.as_ref().map_or_else(Vec::new, transcript_lines);
    let transcript_url = captions(&player, id);
    let related = initial
        .as_ref()
        .map_or_else(Vec::new, |root| recommendations(root, id));
    Some(WatchData {
        id: String::from(id),
        title,
        channel: text(
            details.get("author").unwrap_or(&micro["ownerChannelName"]),
            256,
        ),
        channel_id: String::from(channel_id),
        description: text(
            details
                .get("shortDescription")
                .unwrap_or(&micro["description"]),
            8192,
        ),
        thumbnail: String::from(
            thumbnail(&details["thumbnail"]["thumbnails"], id, 640)
                .or_else(|| thumbnail(&micro["thumbnail"]["thumbnails"], id, 640))
                .unwrap_or_default(),
        ),
        views: details["viewCount"]
            .as_str()
            .or_else(|| micro["viewCount"].as_str())
            .filter(|v| v.len() <= 20 && v.bytes().all(|b| b.is_ascii_digit()))
            .unwrap_or_default()
            .into(),
        duration: details["lengthSeconds"]
            .as_str()
            .and_then(|s| s.parse().ok()),
        playback_url: player["streamingData"]["formats"]
            .as_array()
            .into_iter()
            .flatten()
            .take(32)
            .filter(|format| {
                format["mimeType"]
                    .as_str()
                    .is_some_and(|mime| mime.starts_with("video/mp4"))
            })
            .filter_map(|format| format["url"].as_str())
            .find(|url| {
                let Some((host, path)) = url
                    .strip_prefix("https://")
                    .and_then(|url| url.split_once('/'))
                else {
                    return false;
                };
                host.ends_with(".googlevideo.com")
                    && host
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
                    && path.starts_with("videoplayback?")
                    && url.len() <= 8192
                    && url.bytes().all(|b| b.is_ascii_graphic() && b != b'\\')
            })
            .map(String::from),
        is_live,
        recommendations: related,
        chat: is_live.then(|| Chat {
            id: String::from(id),
            continuation: None,
            loaded: false,
            disabled: false,
            rows: Vec::new(),
        }),
        transcript,
        transcript_url,
    })
}

fn recommendations(root: &Value, current: &str) -> Vec<Recommendation> {
    let watch = &root["contents"]["twoColumnWatchNextResults"]["secondaryResults"];
    let Some(entries) = watch
        .pointer("/secondaryResults/results")
        .or_else(|| watch.get("results"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    entries
        .iter()
        .take(128)
        .flat_map(|entry| {
            entry
                .pointer("/itemSectionRenderer/contents")
                .and_then(Value::as_array)
                .map_or(core::slice::from_ref(entry), Vec::as_slice)
                .iter()
                .take(128)
        })
        .filter_map(recommendation)
        .filter(|(id, _, _, _)| *id != current && seen.insert(*id))
        .take(24)
        .map(|(id, title, channel, thumbnail)| Recommendation {
            id: id.into(),
            title,
            channel,
            thumbnail: thumbnail.into(),
        })
        .collect()
}

fn captions(player: &Value, id: &str) -> Option<String> {
    let tracks = player
        .pointer("/captions/playerCaptionsTracklistRenderer/captionTracks")?
        .as_array()?;
    tracks
        .iter()
        .take(64)
        .filter_map(|track| {
            let url = track["baseUrl"].as_str()?;
            let route = url.strip_prefix("https://www.youtube.com/api/timedtext?")?;
            let same = route
                .split('&')
                .any(|part| part.strip_prefix("v=") == Some(id));
            (same && url.len() <= 4096 && !url.bytes().any(|b| b.is_ascii_control() || b == b'\\'))
                .then_some((track["kind"] == "asr", String::from(url)))
        })
        .min_by_key(|(auto, _)| *auto)
        .map(|(_, url)| url)
}

fn transcript_lines(root: &Value) -> Vec<TranscriptLine> {
    let Some(panels) = root["engagementPanels"].as_array() else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for panel in panels.iter().take(24) {
        let panel = &panel["engagementPanelSectionListRenderer"];
        if panel["targetId"] != "engagement-panel-searchable-transcript" {
            continue;
        }
        let mut stack = alloc::vec![(&panel["content"], 0)];
        for _ in 0..4096 {
            let Some((value, depth)) = stack.pop() else {
                break;
            };
            if let Some(segment) = value.get("transcriptSegmentRenderer") {
                let line = text(&segment["snippet"], 512);
                if !line.is_empty() {
                    result.push(TranscriptLine {
                        timestamp: text(&segment["startTimeText"], 24),
                        text: line,
                    });
                    if result.len() == 120 {
                        return result;
                    }
                }
            } else if depth < 10 {
                if let Some(list) = value.as_array() {
                    stack.extend(list.iter().take(512).rev().map(|item| (item, depth + 1)));
                } else if let Some(object) = value.as_object() {
                    stack.extend(object.values().take(24).map(|item| (item, depth + 1)));
                }
            }
        }
    }
    result
}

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
fn recommendation(entry: &Value) -> Option<(&str, String, String, &str)> {
    let (id, title, channel, images) = if let Some(item) = entry.get("compactVideoRenderer") {
        let byline = item
            .get("shortBylineText")
            .or_else(|| item.get("longBylineText"))
            .unwrap_or(&Value::Null);
        (
            item["videoId"].as_str()?,
            &item["title"],
            byline,
            item.pointer("/thumbnail/thumbnails")?,
        )
    } else {
        let item = entry.get("lockupViewModel")?;
        if item["contentType"] != "LOCKUP_CONTENT_TYPE_VIDEO" {
            return None;
        }
        let id = item["contentId"].as_str()?;
        if item
            .pointer("/rendererContext/commandContext/onTap/innertubeCommand/watchEndpoint/videoId")
            .and_then(Value::as_str)
            .is_some_and(|target| target != id)
        {
            return None;
        }
        let metadata = item.pointer("/metadata/lockupMetadataViewModel")?;
        let byline = metadata
            .pointer("/metadata/contentMetadataViewModel/metadataRows/0/metadataParts/0/text")
            .unwrap_or(&Value::Null);
        (
            id,
            &metadata["title"],
            byline,
            item.pointer("/contentImage/thumbnailViewModel/image/sources")?,
        )
    };
    if !video_id(id) {
        return None;
    }
    let title = text(title, 300);
    if title.is_empty() {
        return None;
    }
    let thumbnail = thumbnail(images, id, 320)?;
    Some((id, title, text(channel, 160), thumbnail))
}

fn thumbnail<'a>(images: &'a Value, id: &str, target_width: u64) -> Option<&'a str> {
    images
        .as_array()?
        .iter()
        .take(16)
        .filter_map(|source| {
            let url = source["url"].as_str()?;
            let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
            let (family, path) = path.split_once('/')?;
            let (image_id, filename) = path.split_once('/')?;
            let filename = filename.split('?').next()?;
            if filename.is_empty()
                || filename == "."
                || filename == ".."
                || !filename
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            {
                return None;
            }
            if host != "i.ytimg.com"
                || !matches!(family, "vi" | "vi_webp")
                || image_id != id
                || url.len() > 1024
                || url.bytes().any(|b| b.is_ascii_control() || b == b'\\')
            {
                return None;
            }
            Some((
                source["width"]
                    .as_u64()
                    .unwrap_or_default()
                    .abs_diff(target_width),
                url,
            ))
        })
        .min_by_key(|&(distance, _)| distance)
        .map(|(_, url)| url)
}

fn text(value: &Value, max: usize) -> String {
    if let Some(text) = value
        .as_str()
        .or_else(|| value["content"].as_str())
        .or_else(|| value["simpleText"].as_str())
    {
        return text.trim().chars().take(max).collect();
    }
    value["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|run| run["text"].as_str())
        .flat_map(str::chars)
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

impl Chat {
    pub fn video_id(&self) -> &str {
        &self.id
    }

    pub fn request_url(&self) -> Option<String> {
        if self.disabled {
            return None;
        }
        let mut url = format!("https://www.youtube.com/live_chat?v={}", self.id);
        if let Some(cursor) = &self.continuation {
            url.push_str("&continuation=");
            for b in cursor.bytes() {
                if b.is_ascii_alphanumeric() || b"-_".contains(&b) {
                    url.push(b as char);
                } else {
                    url.push_str(&format!("%{b:02X}"));
                }
            }
        } else if self.loaded {
            return None;
        }
        Some(url)
    }

    pub fn apply_body(&mut self, body: &str) -> bool {
        let data = page_data(body, "ytInitialData").next();
        let Some(root) = data.as_ref() else {
            return false;
        };
        let Some(chat) = root
            .pointer("/contents/liveChatRenderer")
            .or_else(|| root.pointer("/continuationContents/liveChatContinuation"))
        else {
            if root.get("contents").is_some() {
                self.disabled = true;
                self.rows.clear();
                return true;
            }
            return false;
        };
        self.loaded = true;
        self.continuation = chat["continuations"]
            .as_array()
            .into_iter()
            .flatten()
            .take(8)
            .find_map(|entry| {
                [
                    "timedContinuationData",
                    "invalidationContinuationData",
                    "reloadContinuationData",
                ]
                .iter()
                .find_map(|name| entry[*name]["continuation"].as_str())
            })
            .filter(|s| !s.is_empty() && s.len() <= 2048 && s.bytes().all(|b| b.is_ascii_graphic()))
            .map(String::from);
        for action in chat["actions"].as_array().into_iter().flatten().take(512) {
            self.apply_action(action);
        }
        true
    }

    fn apply_action(&mut self, action: &Value) {
        for name in [
            "removeChatItemAction",
            "markChatItemAsDeletedAction",
            "replaceChatItemAction",
        ] {
            if let Some(id) = action[name]["targetItemId"].as_str() {
                self.rows.retain(|row| row.id != id);
            }
        }
        let item = action
            .pointer("/addChatItemAction/item")
            .or_else(|| action.pointer("/replaceChatItemAction/replacementItem"));
        let Some(item) = item else {
            return;
        };
        let message = [
            "liveChatTextMessageRenderer",
            "liveChatPaidMessageRenderer",
            "liveChatMembershipItemRenderer",
        ]
        .into_iter()
        .find_map(|name| item.get(name));
        let Some(message) = message else {
            return;
        };
        let Some(id) = message["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 128)
        else {
            return;
        };
        let body = text(&message["message"], 400);
        if body.is_empty() || self.rows.iter().any(|row| row.id == id) {
            return;
        }
        self.rows.push(ChatMessage {
            id: id.into(),
            author: text(&message["authorName"], 80),
            text: body,
        });
        if self.rows.len() > 48 {
            self.rows.remove(0);
        }
    }

    pub fn apply_bridge(&mut self, response: &str) -> bool {
        if response.len() > 64 * 1024 {
            return false;
        }
        // The companion schedules its next public snapshot in the background.
        // A temporarily empty response must not erase previously loaded chat.
        if response.is_empty() && !self.rows.is_empty() {
            return true;
        }
        self.rows = response
            .lines()
            .take(64)
            .filter_map(|line| {
                let (author, content) = line.split_once('\t')?;
                let body: String = content.chars().take(400).collect();
                if body.trim().is_empty() {
                    return None;
                }
                Some(ChatMessage {
                    id: line.chars().take(128).collect(),
                    author: author.chars().take(80).collect(),
                    text: body,
                })
            })
            .collect();
        true
    }
}

/// The public caption endpoint returns timed JSON3 fragments for one already-verified track.
pub fn caption_rows(bytes: &[u8]) -> Vec<TranscriptLine> {
    let Ok(data) = serde_json::from_slice::<Value>(bytes) else {
        return Vec::new();
    };
    data["events"]
        .as_array()
        .into_iter()
        .flatten()
        .take(1024)
        .filter_map(|event| {
            let seconds = event["tStartMs"].as_u64()? / 1000;
            let text: String = event["segs"]
                .as_array()?
                .iter()
                .filter_map(|segment| segment["utf8"].as_str())
                .flat_map(str::chars)
                .take(512)
                .collect();
            let text = text.trim();
            (!text.is_empty()).then(|| TranscriptLine {
                timestamp: format!("{}:{:02}", seconds / 60, seconds % 60),
                text: text.into(),
            })
        })
        .take(120)
        .collect()
}
