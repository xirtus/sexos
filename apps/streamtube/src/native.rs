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
    /// ISO time from a channel feed; empty elsewhere.
    pub published: String,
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
        published: String::new(),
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
    serde_json::from_str::<Value>(json).map_or_else(|_| SearchPage::default(), |data| search_value(&data))
}

fn search_value(data: &Value) -> SearchPage {
    let mut page = SearchPage::default();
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
    visit(data, &mut page);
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

pub const NEXT_URL: &str = "https://www.youtube.com/youtubei/v1/next?prettyPrint=false";
pub const MAX_NEXT_DATA: usize = 3 * 1024 * 1024;

/// A watch page's companion data, or a further page of it, through the WEB client.
pub fn next_body(id: &str, continuation: Option<&str>) -> String {
    let context = serde_json::json!({"client":{"clientName":"WEB","clientVersion":WEB_CLIENT_VERSION,"hl":"en","gl":"US"}});
    match continuation {
        Some(token) => serde_json::json!({"context":context,"continuation":token}),
        None => serde_json::json!({"context":context,"videoId":id}),
    }
    .to_string()
}

/// Tabs and newlines would break the line-and-tab rows the app reads.
fn field(text: &str, limit: usize) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if out.len() + c.len_utf8() > limit {
            break;
        }
        out.push(if c == '\t' || c == '\r' { ' ' } else { c });
    }
    out
}

fn one_line(text: &str, limit: usize) -> String {
    field(text, limit).replace('\n', " ")
}

fn digits(text: &str) -> Option<u64> {
    let d: String = text.chars().filter(char::is_ascii_digit).collect();
    d.parse().ok()
}

#[derive(Debug, Default)]
pub struct WatchNext {
    /// `key\tvalue` rows as the details view reads them.
    pub details: String,
    pub related: Vec<Found>,
    pub comments_top: Option<String>,
    pub comments_new: Option<String>,
}

fn find<'a>(node: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    if let Some(value) = node.get(key) {
        out.push(value);
    }
    if let Some(object) = node.as_object() {
        for value in object.values() {
            find(value, key, out);
        }
    } else if let Some(array) = node.as_array() {
        for value in array {
            find(value, key, out);
        }
    }
}

fn first<'a>(node: &'a Value, key: &str) -> Option<&'a Value> {
    let mut out = Vec::new();
    find(node, key, &mut out);
    out.into_iter().next()
}

pub fn watch_next(json: &str) -> WatchNext {
    let mut next = WatchNext::default();
    let Ok(data) = serde_json::from_str::<Value>(json) else {
        return next;
    };
    let mut rows: Vec<(&str, String)> = Vec::new();
    let primary = first(&data, "videoPrimaryInfoRenderer");
    let secondary = first(&data, "videoSecondaryInfoRenderer");
    if let Some(title) = primary.and_then(|p| text(&p["title"])) {
        rows.push(("title", one_line(title, 200)));
    }
    let owner = secondary.and_then(|s| s.pointer("/owner/videoOwnerRenderer"));
    if let Some(name) = owner.and_then(|o| text(&o["title"])) {
        rows.push(("channel", one_line(name, 100)));
    }
    if let Some(id) = owner
        .and_then(|o| o.pointer("/navigationEndpoint/browseEndpoint/browseId"))
        .and_then(Value::as_str)
    {
        rows.push(("channel_id", one_line(id, 40)));
    }
    if let Some(description) = secondary
        .and_then(|s| s.pointer("/attributedDescription/content"))
        .and_then(Value::as_str)
    {
        let words: Vec<&str> = description.split_whitespace().collect();
        rows.push(("description", field(&words.join(" "), 600)));
    }
    let views = primary
        .and_then(|p| p.pointer("/viewCount/videoViewCountRenderer"))
        .and_then(|v| text(&v["viewCount"]).or_else(|| v["originalViewCount"].as_str()));
    let live = primary
        .and_then(|p| p.pointer("/viewCount/videoViewCountRenderer/isLive"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if let Some(views) = views.and_then(digits) {
        rows.push(("view_count", format!("{views}")));
    }
    let mut likes = Vec::new();
    if let Some(p) = primary {
        find(p, "likeButtonViewModel", &mut likes);
    }
    if let Some(count) = likes.into_iter().find_map(|l| {
        let mut labels = Vec::new();
        find(l, "accessibilityText", &mut labels);
        labels
            .into_iter()
            .filter_map(Value::as_str)
            .find(|a| a.contains("other people") || a.contains("likes"))
            .and_then(digits)
    }) {
        rows.push(("like_count", format!("{count}")));
    }
    rows.push(("live_status", if live { "is_live".into() } else { "not_live".into() }));
    let mut details = String::new();
    for (key, value) in rows {
        details.push_str(key);
        details.push('\t');
        details.push_str(&value);
        details.push('\n');
    }
    next.details = details;
    if let Some(results) = data.pointer("/contents/twoColumnWatchNextResults/secondaryResults") {
        next.related = search_value(results).rows;
    }
    let mut menus = Vec::new();
    find(&data, "sortFilterSubMenuRenderer", &mut menus);
    for menu in menus {
        for item in menu["subMenuItems"].as_array().into_iter().flatten() {
            let token = item
                .pointer("/serviceEndpoint/continuationCommand/token")
                .and_then(Value::as_str)
                .map(String::from);
            match item["title"].as_str() {
                Some("Top") | Some("Top comments") => next.comments_top = next.comments_top.take().or(token),
                Some("Newest") | Some("Newest first") => next.comments_new = next.comments_new.take().or(token),
                _ => {}
            }
        }
    }
    if next.comments_top.is_none() {
        // Without the sort menu, the comments section's own first page.
        let mut sections = Vec::new();
        find(&data, "itemSectionRenderer", &mut sections);
        next.comments_top = sections.into_iter().find_map(|s| {
            s.pointer("/contents/0/continuationItemRenderer/continuationEndpoint/continuationCommand/token")
                .and_then(Value::as_str)
                .map(String::from)
        });
    }
    next
}

/// `comment\tid\tparent\tauthor\tlikes\ttext` rows from a comments page.
pub fn comments(json: &str, limit: usize) -> String {
    let mut out = String::new();
    let Ok(data) = serde_json::from_str::<Value>(json) else {
        return out;
    };
    // Threads list the comments in page order; their bodies sit in the entity store.
    let mut order = Vec::new();
    find(&data, "commentViewModel", &mut order);
    let order: Vec<&str> = order
        .into_iter()
        .filter_map(|c| c["commentId"].as_str())
        .collect();
    let mut payloads = Vec::new();
    find(&data, "commentEntityPayload", &mut payloads);
    let by_id = |id: &str| {
        payloads
            .iter()
            .find(|p| p.pointer("/properties/commentId").and_then(Value::as_str) == Some(id))
            .copied()
    };
    let ids: Vec<&str> = if order.is_empty() {
        payloads
            .iter()
            .filter_map(|p| p.pointer("/properties/commentId").and_then(Value::as_str))
            .collect()
    } else {
        order
    };
    let mut count = 0;
    for id in ids {
        if count >= limit {
            break;
        }
        let Some(p) = by_id(id) else { continue };
        let body = p.pointer("/properties/content/content").and_then(Value::as_str).unwrap_or("");
        if body.is_empty() {
            continue;
        }
        let author = p.pointer("/author/displayName").and_then(Value::as_str).unwrap_or("");
        let likes = p
            .pointer("/toolbar/likeCountNotliked")
            .and_then(Value::as_str)
            .map_or(0, |l| count_text(l));
        let reply = p.pointer("/properties/replyLevel").and_then(Value::as_u64).unwrap_or(0) > 0;
        out.push_str(&format!(
            "comment\t{}\t{}\t{}\t{}\t{}\n",
            one_line(id, 80),
            if reply { "reply" } else { "" },
            one_line(author, 80),
            likes,
            one_line(body, 160)
        ));
        count += 1;
    }
    out
}

/// "416", "4.3K" or "1.2M" as a number.
pub fn count_text(text: &str) -> u64 {
    let text = text.trim();
    let (number, scale) = match text.chars().last() {
        Some('K') => (&text[..text.len() - 1], 1_000.0),
        Some('M') => (&text[..text.len() - 1], 1_000_000.0),
        Some('B') => (&text[..text.len() - 1], 1_000_000_000.0),
        _ => (text, 1.0),
    };
    let number: String = number.chars().filter(|c| c.is_ascii_digit() || *c == '.').collect();
    number.parse::<f64>().map_or(0, |n| (n * scale) as u64)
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

/// Plain text from a WebVTT track: cue text only, tags removed, repeats dropped.
pub fn transcript(vtt: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in vtt.lines() {
        let line = line.trim();
        if line.is_empty()
            || line.contains("-->")
            || line.starts_with("WEBVTT")
            || line.starts_with("Kind:")
            || line.starts_with("Language:")
            || line.bytes().all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let mut clean = String::new();
        let mut tag = false;
        for c in line.chars() {
            match c {
                '<' => tag = true,
                '>' if tag => tag = false,
                _ if !tag => clean.push(c),
                _ => {}
            }
        }
        let clean = clean
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&#39;", "'")
            .replace("&quot;", "\"")
            .replace("&nbsp;", " ");
        let clean = clean.trim();
        if !clean.is_empty() && lines.last().is_none_or(|last| last != clean) {
            lines.push(clean.into());
        }
    }
    lines.join("\n")
}

/// A channel's recent uploads from its public Atom feed.
pub fn channel_feed_url(channel_id: &str) -> Option<String> {
    (channel_id.len() == 24
        && channel_id.starts_with("UC")
        && channel_id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)))
    .then(|| format!("https://www.youtube.com/feeds/videos.xml?channel_id={channel_id}"))
}

fn xml_text(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(&text[start..end])
}

pub fn channel_feed(xml: &str, channel_id: &str) -> Vec<Found> {
    let channel = between(xml, "<title>", "</title>").map(xml_text).unwrap_or_default();
    xml.split("<entry>")
        .skip(1)
        .filter_map(|entry| {
            let id = between(entry, "<yt:videoId>", "</yt:videoId>")?;
            let title = between(entry, "<title>", "</title>")?;
            let short = entry.contains("/shorts/");
            let published = between(entry, "<published>", "</published>").unwrap_or("");
            super::valid_id(id).then(|| Found {
                id: id.into(),
                title: one_line(&xml_text(title), 200),
                channel: one_line(&channel, 100),
                channel_id: channel_id.into(),
                short,
                published: published.into(),
                ..Found::default()
            })
        })
        .take(30)
        .collect()
}

/// Return YouTube Dislike's public vote estimate as the metadata rows.
pub fn votes_url(id: &str) -> String {
    format!("https://returnyoutubedislikeapi.com/votes?videoId={id}")
}

pub fn votes(json: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(json) else {
        return String::new();
    };
    let mut out = String::new();
    for (key, name) in [("likes", "likes"), ("dislikes", "dislikes"), ("viewCount", "views")] {
        if let Some(n) = v[key].as_u64() {
            out.push_str(&format!("{name}\t{}\n", group(n)));
        }
    }
    out
}

fn group(n: u64) -> String {
    let digits = format!("{n}");
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The first four hex digits of the video ID's SHA-256: SponsorBlock and DeArrow
/// answer for every video sharing them, so the services never learn which one plays.
pub fn hash_prefix(id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(id.as_bytes());
    format!("{:02x}{:02x}", digest[0], digest[1])
}

pub const SKIP_CATEGORIES: &str = "%5B%22sponsor%22%2C%22selfpromo%22%2C%22interaction%22%5D";

pub fn segments_url(id: &str) -> String {
    format!(
        "https://sponsor.ajay.app/api/skipSegments/{}?categories={SKIP_CATEGORIES}&actionType=skip",
        hash_prefix(id)
    )
}

/// Skip intervals in milliseconds for exactly this video, sorted.
pub fn segments(json: &str, id: &str) -> Vec<(u64, u64)> {
    let Ok(data) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let mut out: Vec<(u64, u64)> = data
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["videoID"].as_str() == Some(id))
        .flat_map(|m| m["segments"].as_array().into_iter().flatten().take(128))
        .filter(|row| row["actionType"].as_str().is_none_or(|a| a == "skip"))
        .filter(|row| {
            matches!(row["category"].as_str(), Some("sponsor" | "selfpromo" | "interaction"))
        })
        .filter_map(|row| {
            let start = row.pointer("/segment/0")?.as_f64()?;
            let end = row.pointer("/segment/1")?.as_f64()?;
            (start.is_finite() && end.is_finite() && 0.0 <= start && start < end && end <= 86_400.0)
                .then(|| ((start * 1000.0) as u64, (end * 1000.0) as u64))
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

pub fn branding_url(id: &str) -> String {
    format!("https://sponsor.ajay.app/api/branding/{}", hash_prefix(id))
}

/// DeArrow's community title for this video, when one is trusted.
pub fn branding_title(json: &str, id: &str) -> Option<String> {
    let data: Value = serde_json::from_str(json).ok()?;
    data[id]["titles"]
        .as_array()?
        .iter()
        .filter(|row| {
            row["original"].as_bool() != Some(true)
                && (row["locked"].as_bool() == Some(true)
                    || row["votes"].as_i64().is_some_and(|v| v >= 0))
        })
        .filter_map(|row| row["title"].as_str())
        .map(|title| one_line(&title.replace('>', ""), 200))
        .find(|title| !title.trim().is_empty())
}

pub const LIVE_CHAT_URL: &str =
    "https://www.youtube.com/youtubei/v1/live_chat/get_live_chat?prettyPrint=false";

/// Top chat and all-messages tokens from a live video's watch-next answer.
pub fn chat_tokens(json: &str) -> (Option<String>, Option<String>) {
    let Ok(data) = serde_json::from_str::<Value>(json) else {
        return (None, None);
    };
    let Some(chat) = first(&data, "liveChatRenderer") else {
        return (None, None);
    };
    let mut top = None;
    let mut all = None;
    let mut items = Vec::new();
    find(chat, "subMenuItems", &mut items);
    for item in items.into_iter().filter_map(Value::as_array).flatten() {
        let token = item
            .pointer("/continuation/reloadContinuationData/continuation")
            .and_then(Value::as_str)
            .map(String::from);
        if item["selected"].as_bool() == Some(true) || top.is_none() && all.is_none() {
            top = top.or(token);
        } else {
            all = all.or(token);
        }
    }
    let reload = chat
        .pointer("/continuations/0/reloadContinuationData/continuation")
        .and_then(Value::as_str)
        .map(String::from);
    (top.or(reload), all)
}

pub fn chat_body(token: &str) -> String {
    serde_json::json!({"context":{"client":{"clientName":"WEB","clientVersion":WEB_CLIENT_VERSION,"hl":"en","gl":"US"}},"continuation":token}).to_string()
}

fn runs_text(node: &Value) -> String {
    if let Some(text) = node["simpleText"].as_str() {
        return text.into();
    }
    let mut out = String::new();
    for run in node["runs"].as_array().into_iter().flatten() {
        if let Some(text) = run["text"].as_str() {
            out.push_str(text);
        } else if let Some(emoji) = run.pointer("/emoji/shortcuts/0").and_then(Value::as_str) {
            out.push_str(emoji);
        } else if let Some(emoji) = run.pointer("/emoji/emojiId").and_then(Value::as_str) {
            out.push_str(emoji);
        }
    }
    out
}

/// New chat messages as (author, message) and the token for the next poll.
pub fn chat_page(json: &str) -> (Vec<(String, String)>, Option<String>) {
    let Ok(data) = serde_json::from_str::<Value>(json) else {
        return (Vec::new(), None);
    };
    let live = &data["continuationContents"]["liveChatContinuation"];
    let next = live["continuations"].as_array().into_iter().flatten().find_map(|c| {
        ["invalidationContinuationData", "timedContinuationData", "reloadContinuationData"]
            .iter()
            .find_map(|k| c[*k]["continuation"].as_str())
            .map(String::from)
    });
    let mut renderers = Vec::new();
    for action in live["actions"].as_array().into_iter().flatten() {
        find(action, "liveChatTextMessageRenderer", &mut renderers);
        find(action, "liveChatPaidMessageRenderer", &mut renderers);
    }
    let rows = renderers
        .into_iter()
        .filter_map(|r| {
            let author = runs_text(&r["authorName"]);
            let message = runs_text(&r["message"]);
            let paid = r["purchaseAmountText"]["simpleText"].as_str();
            let message = match paid {
                Some(amount) if message.is_empty() => amount.into(),
                Some(amount) => format!("{amount} · {message}"),
                None => message,
            };
            (!message.is_empty()).then(|| (one_line(&author, 60), one_line(&message, 200)))
        })
        .collect();
    (rows, next)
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
