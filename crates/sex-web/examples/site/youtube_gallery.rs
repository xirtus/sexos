//! Recommendations reported by YouTube's watch-next payload.
use serde_json::{json, Value};

const MAX_WATCH_DATA: usize = 4 * 1024 * 1024;
const MAX_RESULTS: usize = 24;

pub(crate) fn watch_id(url: &str) -> Option<&str> {
    let (origin, route) = url.split_once("/watch?")?;
    if !matches!(
        origin,
        "https://www.youtube.com" | "https://youtube.com" | "https://m.youtube.com"
    ) {
        return None;
    }
    route.split('#').next()?.split('&').find_map(|parameter| {
        let id = parameter.strip_prefix("v=")?;
        video_id(id).then_some(id)
    })
}

/// The public watch document with desktop layout requested. This remains on the
/// page's origin and carries only the validated video ID.
pub(crate) fn desktop_watch_url(url: &str) -> Option<String> {
    let id = watch_id(url)?;
    let (origin, query) = url.split_once("/watch?")?;
    if query
        .split('#')
        .next()?
        .split('&')
        .any(|item| item == "app=desktop")
    {
        return None;
    }
    Some(format!("{origin}/watch?v={id}&app=desktop"))
}

#[derive(Default)]
pub(crate) struct Gallery {
    watch: Option<String>,
    generation: u64,
    live: bool,
    pending: bool,
    request: Option<(u64, std::sync::mpsc::Receiver<Option<WatchReply>>)>,
}

impl Gallery {
    pub fn busy(&self) -> bool {
        self.pending || self.request.is_some()
    }

    pub fn clear(&mut self) {
        self.generation += 1;
        self.watch = None;
        self.pending = false;
        self.live = false;
    }

    pub fn loaded(&mut self, url: &str, live: bool, has_embedded: bool) {
        self.live = live;
        self.watch = watch_url(url);
        self.pending = live && !has_embedded && desktop_watch_url(url).is_some();
    }

    pub fn location_changed(&mut self, url: &str) -> bool {
        let watch = watch_url(url);
        if watch == self.watch {
            return false;
        }
        self.generation += 1;
        self.pending = self.live && watch.is_some();
        self.watch = watch;
        true
    }

    pub fn poll(&mut self) -> Option<WatchReply> {
        use std::sync::mpsc::{self, TryRecvError};
        let mut result = None;
        if let Some((generation, request)) = self.request.take() {
            match request.try_recv() {
                Err(TryRecvError::Empty) => {
                    self.request = Some((generation, request));
                    return None;
                }
                Ok(gallery) if generation == self.generation => result = gallery,
                _ => {}
            }
        }
        // Only one worker may fetch at a time. If the location changes while it
        // runs, the pending request uses the latest location and drops its reply.
        if self.pending {
            self.pending = false;
            if let Some(url) = self.watch.as_deref().and_then(desktop_watch_url) {
                let (sender, receiver) = mpsc::channel();
                self.request = Some((self.generation, receiver));
                std::thread::spawn(move || {
                    let _ = sender.send(fetch_gallery(&url));
                });
            }
        }
        result
    }
}

pub(crate) fn watch_url(url: &str) -> Option<String> {
    let id = watch_id(url)?;
    let (origin, _) = url.split_once("/watch?")?;
    Some(format!("{origin}/watch?v={id}"))
}

fn fetch_gallery(url: &str) -> Option<WatchReply> {
    let (origin, _) = url.split_once("/watch?")?;
    let (status, effective, bytes) =
        super::super::source::viewer_fetch(origin, url, &sex_js::FetchAsk::default());
    if !(200..300).contains(&status) || watch_url(&effective) != watch_url(url) {
        return None;
    }
    let html = std::str::from_utf8(&bytes).ok()?;
    Some(WatchReply {
        details: watch_details(&effective, html),
        gallery: from_html(&effective, html),
    })
}

pub(crate) fn video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) struct WatchReply {
    pub details: Option<WatchDetails>,
    pub gallery: Option<String>,
}

pub(crate) struct WatchDetails {
    pub id: String,
    pub title: String,
    channel: String,
    channel_id: String,
    pub description: String,
    thumbnail: String,
    views: String,
    prefer_embed: bool,
    is_live: bool,
}

impl WatchDetails {
    pub fn packet(&self) -> String {
        json!({
            "id": self.id, "title": self.title, "channel": self.channel, "channelId": self.channel_id,
            "description": self.description, "thumbnail": self.thumbnail, "views": self.views,
            "preferEmbed": if self.prefer_embed { "1" } else { "0" },
            "isLive": if self.is_live { "1" } else { "0" },
        })
        .to_string()
    }

    pub fn metadata_visible(
        &self,
        dom: &sex_web::sex_html::dom::Dom,
        page: &sex_web::sex_html::layout::Page,
        (width, height): (i32, i32),
        scroll: i32,
    ) -> bool {
        use sex_web::sex_html::layout::Item;

        let Some(metadata) = dom.find("ytd-watch-metadata") else {
            return false;
        };
        let regions: Vec<_> = dom
            .descendants(metadata)
            .into_iter()
            .filter_map(|node| {
                let field = match dom.attr(node, "id")? {
                    "title" => 0,
                    "description" | "description-inline-expander" => 1,
                    _ => return None,
                };
                let bounds = page.boxes.get(node).copied().flatten()?;
                Some((field, bounds))
            })
            .collect();
        if regions.is_empty() {
            return false;
        }

        let mut visible = [String::new(), String::new()];
        for (index, item) in page.items.iter().enumerate() {
            let Item::Text {
                x,
                baseline,
                font,
                color,
                text,
                ..
            } = item
            else {
                continue;
            };
            let y = baseline.saturating_add(page.sticky_shift(index, scroll));
            if *x < 0
                || *x >= width
                || y.saturating_sub(font.size) < scroll
                || y >= scroll.saturating_add(height)
                || font.size <= 0
                || color >> 24 == 0
            {
                continue;
            }
            if let Some([left, top, w, h]) = page.clip_of(index) {
                if *x < left
                    || *x >= left.saturating_add(w)
                    || y < top
                    || y >= top.saturating_add(h)
                {
                    continue;
                }
            }
            if let Some((field, _)) = regions.iter().find(|(_, [left, top, w, h])| {
                *x >= *left
                    && *x < left.saturating_add(*w)
                    && y >= *top
                    && y <= top.saturating_add(*h)
            }) {
                visible[*field].push_str(text);
                visible[*field].push(' ');
            }
        }
        let title = self.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let description = self
            .description
            .split_whitespace()
            .take(5)
            .collect::<Vec<_>>()
            .join(" ");
        visible[0]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains(&title)
            && (description.is_empty()
                || visible[1]
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .contains(&description))
    }
}

pub(crate) fn watch_details(url: &str, html: &str) -> Option<WatchDetails> {
    let id = watch_id(url)?;
    page_data(html, "ytInitialPlayerResponse").find_map(|player| {
        let details = player.get("videoDetails")?;
        if details["videoId"].as_str()? != id {
            return None;
        }
        let micro = &player["microformat"]["playerMicroformatRenderer"];
        let title: String = details["title"]
            .as_str()?
            .trim()
            .chars()
            .take(512)
            .collect();
        if title.is_empty() {
            return None;
        }
        let channel = details["author"]
            .as_str()
            .or_else(|| micro["ownerChannelName"].as_str())
            .unwrap_or_default()
            .chars()
            .take(256)
            .collect();
        let channel_id = details["channelId"]
            .as_str()
            .filter(|value| {
                value.strip_prefix("UC").is_some_and(|rest| {
                    rest.len() == 22
                        && rest
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                })
            })
            .unwrap_or_default()
            .to_owned();
        let description = details["shortDescription"]
            .as_str()
            .map(|text| text.chars().take(16_384).collect())
            .unwrap_or_else(|| text(&micro["description"], 16_384));
        let thumbnail = thumbnail(&details["thumbnail"]["thumbnails"], id, 640)
            .or_else(|| thumbnail(&micro["thumbnail"]["thumbnails"], id, 640))
            .unwrap_or_default()
            .to_owned();
        let views = details["viewCount"]
            .as_str()
            .or_else(|| micro["viewCount"].as_str())
            .filter(|value| {
                !value.is_empty() && value.len() <= 20 && value.bytes().all(|b| b.is_ascii_digit())
            })
            .unwrap_or_default()
            .to_owned();
        Some(WatchDetails {
            id: id.to_owned(),
            title,
            channel,
            channel_id,
            description,
            thumbnail,
            views,
            prefer_embed: prefer_embed(&player),
            is_live: details["isLive"].as_bool() == Some(true)
                || micro["liveBroadcastDetails"]["isLiveNow"].as_bool() == Some(true),
        })
    })
}

pub(crate) fn from_html(url: &str, html: &str) -> Option<String> {
    let current = watch_id(url)?;
    page_data(html, "ytInitialData").find_map(|root| collect(&root, current))
}

fn prefer_embed(player: &Value) -> bool {
    let playability = &player["playabilityStatus"];
    let streaming = &player["streamingData"];
    let present = |value: &Value| value.as_str().is_some_and(|text| !text.trim().is_empty());
    playability["status"] == "OK"
        && playability["playableInEmbed"].as_bool() == Some(true)
        && present(&streaming["serverAbrStreamingUrl"])
        && !present(&streaming["hlsManifestUrl"])
        && ["formats", "adaptiveFormats"]
            .into_iter()
            .filter_map(|key| streaming[key].as_array())
            .flatten()
            .all(|format| {
                ["url", "signatureCipher", "cipher"]
                    .into_iter()
                    .all(|key| !present(&format[key]))
            })
}

pub(crate) fn page_data<'a>(html: &'a str, variable: &'a str) -> impl Iterator<Item = Value> + 'a {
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

fn collect(root: &Value, current: &str) -> Option<String> {
    // Only the related list qualifies. Search, player overlays, shelves and menus
    // can contain other video renderers or URLs that are unrelated to this list.
    let watch = root.pointer("/contents/twoColumnWatchNextResults")?;
    if root
        .pointer("/currentVideoEndpoint/watchEndpoint/videoId")
        .and_then(Value::as_str)
        .is_some_and(|id| id != current)
    {
        return None;
    }
    let secondary = &watch["secondaryResults"];
    let entries = secondary
        .pointer("/secondaryResults/results")
        .or_else(|| secondary.get("results"))?
        .as_array()?;
    let mut seen = std::collections::HashSet::new();
    let mut output = Vec::new();
    for entry in entries.iter().take(128).flat_map(|entry| {
        let items = entry
            .pointer("/itemSectionRenderer/contents")
            .and_then(Value::as_array);
        items
            .map_or(std::slice::from_ref(entry), Vec::as_slice)
            .iter()
            .take(128)
    }) {
        if let Some((id, title, channel, thumbnail)) = recommendation(entry) {
            if id != current && seen.insert(id) {
                output.push(
                    json!({ "id": id, "title": title, "channel": channel, "thumbnail": thumbnail }),
                );
                if output.len() == MAX_RESULTS {
                    break;
                }
            }
        }
    }
    (!output.is_empty()).then(|| Value::Array(output).to_string())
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

pub(crate) fn thumbnail<'a>(images: &'a Value, id: &str, target_width: u64) -> Option<&'a str> {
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

pub(crate) fn text(value: &Value, max: usize) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    const WATCH: &str = "https://www.youtube.com/watch?v=current0001";

    fn compact(id: &str, title: &str, thumbnail_id: &str) -> Value {
        json!({"compactVideoRenderer": {
            "videoId": id,
            "title": {"runs": [{"text": title}, {"text": "!"}]},
            "shortBylineText": {"simpleText": "Example channel"},
            "thumbnail": {"thumbnails": [
                {"url": format!("https://i.ytimg.com/vi/{thumbnail_id}/mqdefault.jpg"), "width": 320}
            ]}
        }})
    }

    #[test]
    fn reports_only_current_live_broadcasts() {
        let mut player = json!({
            "videoDetails": {"videoId": "current0001", "title": "Watch title", "isLiveContent": true}
        });
        let read = |player: &Value| {
            let html = format!("<script>var ytInitialPlayerResponse = {player};</script>");
            let details = watch_details(WATCH, &html).unwrap();
            serde_json::from_str::<Value>(&details.packet()).unwrap()
        };
        assert_eq!(read(&player)["isLive"], "0");
        player["videoDetails"]["isLive"] = json!(true);
        assert_eq!(read(&player)["isLive"], "1");
        player["videoDetails"]["isLive"] = json!(false);
        player["microformat"] = json!({"playerMicroformatRenderer": {
            "liveBroadcastDetails": {"isLiveNow": true}
        }});
        assert_eq!(read(&player)["isLive"], "1");
    }

    #[test]
    fn prefers_embed_only_for_matching_sabr_only_details() {
        let mut player = json!({
            "videoDetails": {"videoId": "current0001", "title": "The actual title", "viewCount": "1200"},
            "playabilityStatus": {"status": "OK", "playableInEmbed": true},
            "streamingData": {"serverAbrStreamingUrl": "https://example.test/sabr",
                              "adaptiveFormats": [{"itag": 123}]}
        });
        let read = |player: &Value| {
            let html = format!("<script>var ytInitialPlayerResponse = {player};</script>");
            watch_details(WATCH, &html)
                .map(|details| serde_json::from_str::<Value>(&details.packet()).unwrap())
        };
        assert_eq!(read(&player).unwrap()["preferEmbed"], "1");
        assert_eq!(read(&player).unwrap()["channelId"], "");
        player["videoDetails"]["channelId"] = json!("UCabcdefghijklmnopqrstuv");
        assert_eq!(
            read(&player).unwrap()["channelId"],
            "UCabcdefghijklmnopqrstuv"
        );
        for invalid in [
            "UUabcdefghijklmnopqrstuv",
            "UCabcdefghijklmnopqrstu",
            "UCabcdefghijklmnopqrstu/",
        ] {
            player["videoDetails"]["channelId"] = json!(invalid);
            assert_eq!(read(&player).unwrap()["channelId"], "");
        }

        for key in ["url", "cipher", "signatureCipher"] {
            player["streamingData"]["adaptiveFormats"][0][key] = json!("direct");
            assert_eq!(read(&player).unwrap()["preferEmbed"], "0");
            player["streamingData"]["adaptiveFormats"][0]
                .as_object_mut()
                .unwrap()
                .remove(key);
        }
        player["streamingData"]["hlsManifestUrl"] = json!("https://example.test/manifest");
        assert_eq!(read(&player).unwrap()["preferEmbed"], "0");
        player["streamingData"]
            .as_object_mut()
            .unwrap()
            .remove("hlsManifestUrl");
        player["playabilityStatus"]["playableInEmbed"] = json!(false);
        assert_eq!(read(&player).unwrap()["preferEmbed"], "0");
        player["videoDetails"]["videoId"] = json!("wrong000001");
        assert!(read(&player).is_none());
    }

    #[test]
    fn extracts_only_actual_watch_next_videos() {
        let current = "current0001";
        let compact_id = "compact0001";
        let modern_id = "modern00001";
        let shorts = compact("shorts00001", "Short", "shorts00001");
        let modern = json!({"lockupViewModel": {
            "contentId": modern_id,
            "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
            "metadata": {"lockupMetadataViewModel": {
                "title": {"content": "Modern title"},
                "metadata": {"contentMetadataViewModel": {"metadataRows": [
                    {"metadataParts": [{"text": {"content": "Modern channel"}}]}
                ]}}
            }},
            "contentImage": {"thumbnailViewModel": {"image": {"sources": [
                {"url": format!("https://i.ytimg.com/vi_webp/{modern_id}/hqdefault.webp"), "width": 336}
            ]}}}
        }});
        let root = json!({
            "currentVideoEndpoint": {"watchEndpoint": {"videoId": current}},
            "contents": {
                "unrelatedSearch": [compact("outside0001", "Unrelated search", "outside0001")],
                "twoColumnWatchNextResults": {
                    "results": [compact("outside0002", "Main page result", "outside0002")],
                    "secondaryResults": {"secondaryResults": {"results": [
                        compact(current, "Current video", current),
                        compact(compact_id, "Compact title", compact_id),
                        {"itemSectionRenderer": {"contents": [
                            compact(compact_id, "Duplicate", compact_id),
                            compact("mismatch001", "Bad thumbnail", "outside0001"),
                            {"reelShelfRenderer": {"items": [shorts]}},
                            modern
                        ]}}
                    ]}}
                }
            }
        });
        let html = format!(
            r#"<script>unrelated("var ytInitialData = ");</script><script>var ytInitialData = {root};</script>"#
        );
        let data: Value = serde_json::from_str(&from_html(WATCH, &html).unwrap()).unwrap();
        assert_eq!(data.as_array().unwrap().len(), 2);
        assert_eq!(data[0]["id"], compact_id);
        assert_eq!(data[0]["title"], "Compact title!");
        assert_eq!(data[0]["channel"], "Example channel");
        assert_eq!(data[1]["id"], modern_id);
        assert_eq!(data[1]["channel"], "Modern channel");
        assert!(from_html("https://other.example/watch?v=current0001", &html).is_none());
        assert!(from_html("https://www.youtube.com/watch?v=wrong000001", &html).is_none());
    }

    #[test]
    fn ignores_late_packets_from_a_previous_watch() {
        let mut gallery = Gallery::default();
        gallery.loaded(WATCH, false, true);
        let (sender, receiver) = std::sync::mpsc::channel();
        gallery.request = Some((gallery.generation, receiver));
        assert!(!gallery.location_changed(&format!("{WATCH}&t=5")));
        assert!(gallery.location_changed("https://www.youtube.com/watch?v=another0001"));
        sender
            .send(Some(WatchReply {
                details: None,
                gallery: Some(String::from("old gallery")),
            }))
            .unwrap();
        assert!(gallery.poll().is_none());
        assert!(gallery.location_changed("https://www.youtube.com/feed/subscriptions"));
        assert!(!gallery.location_changed("https://www.youtube.com/results?search_query=test"));
    }

    #[test]
    fn caps_gallery_size() {
        let entries: Vec<_> = (0..50)
            .map(|n| {
                let id = format!("video{n:06}");
                compact(&id, "Video", &id)
            })
            .collect();
        let root = json!({"contents": {"twoColumnWatchNextResults": {
            "secondaryResults": {"secondaryResults": {"results": entries}}
        }}});
        let data: Value = serde_json::from_str(&collect(&root, "current0001").unwrap()).unwrap();
        assert_eq!(data.as_array().unwrap().len(), MAX_RESULTS);
    }
}
