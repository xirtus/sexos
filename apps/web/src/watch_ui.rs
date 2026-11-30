// SPDX-License-Identifier: GPL-3.0-only
//! The lightweight watch page uses the browser's normal links and media controls.
use crate::watch_data::{Chat, TranscriptLine, WatchData};
use alloc::string::String;
use core::fmt::Write;

const CSS: &str = r#"
* { box-sizing: border-box }
body { margin: 0; color: #f3f5fb; background: #10131a; font: 16px sans-serif }
a { color: #e9f3ff; text-decoration: none }
a:hover { color: #aad2ff }
.watch-bar { padding: 12px 20px; background: #181d28; border-bottom: 1px solid #333c50 }
.watch-brand { color: #ff8279; font-size: 18px; font-weight: 700 }
.watch-layout { max-width: 1440px; margin: 0 auto; padding: 16px 20px 32px; display: grid; grid-template-columns: 2fr 1fr; column-gap: 20px }
.watch-primary, .watch-side { min-width: 0 }
#video, .watch-poster { width: 100%; height: clamp(150px, calc(37.5vw - 22px), 520px); display: block; border-radius: 10px; background: #080a0f; object-fit: contain }
.watch-title { margin: 14px 0 8px; font-size: 25px; line-height: 1.25 }
.watch-channel { font-weight: 700; margin: 0 0 12px }
.watch-stat { color: #bac6d9; font-size: 14px; margin: 0 0 7px }
.watch-description { white-space: pre-wrap; overflow-wrap: break-word; margin: 0; line-height: 1.4 }
.watch-note { color: #bac6d9; margin: 10px 0 }
.watch-box { background: #1b2130; border-radius: 8px; padding: 12px 14px; margin: 12px 0 }
.watch-heading { font-size: 18px; margin: 0 0 10px }
.watch-card { display: grid; grid-template-columns: 132px 1fr; column-gap: 9px; margin: 0 0 10px; padding: 6px; border-radius: 8px; background: #1b2130 }
.watch-card:hover { background: #29334a }
.watch-card img { width: 132px; height: 74px; object-fit: cover; border-radius: 5px; background: #252d3e; display: block }
.watch-card-title { line-height: 1.25; font-size: 15px; font-weight: 700; margin: 0 0 4px; overflow-wrap: break-word }
.watch-card-channel { color: #bac6d9; font-size: 13px; margin: 0 }
.watch-lines { line-height: 1.45; white-space: pre-wrap; overflow-wrap: break-word }
.watch-live { color: #ff8279; font-weight: 700; margin-left: 8px }
@media (max-width: 760px) {
  .watch-layout { display: block; padding: 12px }
  .watch-bar { padding: 10px 12px }
  #video, .watch-poster { height: max(140px, calc(56.25vw - 14px)) }
  .watch-side { margin-top: 16px }
}
"#;

pub(crate) fn watch_id(url: &str) -> Option<&str> {
    let (origin, query) = url.split_once("/watch?")?;
    if !matches!(
        origin,
        "https://www.youtube.com" | "https://youtube.com" | "https://m.youtube.com"
    ) {
        return None;
    }
    query.split('#').next()?.split('&').find_map(|part| {
        let id = part.strip_prefix("v=")?;
        (id.len() == 11
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'))
        .then_some(id)
    })
}

pub(crate) fn document(data: &WatchData, source: Option<&str>, bridge: Option<&str>) -> String {
    let mut html = String::from("<!doctype html><meta charset=\"utf-8\"><title>");
    escape(&mut html, &data.title);
    html.push_str("</title><style>");
    html.push_str(CSS);
    html.push_str("</style><body><div class=\"watch-bar\"><a class=\"watch-brand\" href=\"https://www.youtube.com/\">YouTube</a>");
    if data.is_live {
        html.push_str("<span class=\"watch-live\">Live</span>");
    }
    html.push_str(
        "</div><main class=\"watch-layout\"><section id=\"watch-primary\" class=\"watch-primary\">",
    );
    if let Some(source) = source {
        html.push_str("<video id=\"video\" width=\"640\" height=\"360\" controls autoplay src=\"");
        escape(&mut html, source);
        html.push_str("\"></video>");
    } else {
        if !data.thumbnail.is_empty() {
            html.push_str("<img class=\"watch-poster\" width=\"640\" height=\"360\" src=\"");
            thumbnail(&mut html, &data.thumbnail, &data.id, bridge);
            html.push_str("\" alt=\"\">");
        }
        html.push_str("<p class=\"watch-note\">Playback unavailable</p>");
    }
    html.push_str("<h1 class=\"watch-title\">");
    escape(&mut html, &data.title);
    html.push_str("</h1>");
    if !data.channel.is_empty() {
        html.push_str("<p class=\"watch-channel\">");
        if data.channel_id.is_empty() {
            escape(&mut html, &data.channel);
        } else {
            html.push_str("<a href=\"https://www.youtube.com/channel/");
            escape(&mut html, &data.channel_id);
            html.push_str("\">");
            escape(&mut html, &data.channel);
            html.push_str("</a>");
        }
        html.push_str("</p>");
    }
    if !data.views.is_empty() || !data.description.is_empty() {
        html.push_str("<section class=\"watch-box\">");
        if !data.views.is_empty() {
            html.push_str("<p class=\"watch-stat\">");
            escape(&mut html, &data.views);
            html.push_str(" views</p>");
        }
        if !data.description.is_empty() {
            html.push_str("<p class=\"watch-description\">");
            escape(&mut html, &data.description);
            html.push_str("</p>");
        }
        html.push_str("</section>");
    }
    if !data.transcript.is_empty() || data.transcript_url.is_some() {
        html.push_str("<section class=\"watch-box\" id=\"watch-transcript\"><h2 class=\"watch-heading\">Transcript</h2><div class=\"watch-lines\" id=\"watch-transcript-content\">");
        if data.transcript.is_empty() {
            html.push_str("Loading transcript…");
        } else {
            escape(&mut html, &transcript_text(&data.transcript));
        }
        html.push_str("</div></section>");
    }
    html.push_str("</section><aside id=\"watch-side\" class=\"watch-side\">");
    if let Some(chat) = &data.chat {
        html.push_str("<section class=\"watch-box\" id=\"watch-chat\"><h2 class=\"watch-heading\">Live chat</h2><div class=\"watch-lines\" id=\"watch-chat-content\">");
        escape(&mut html, &chat_text(chat));
        html.push_str("</div></section>");
    }
    if !data.recommendations.is_empty() {
        html.push_str("<h2 class=\"watch-heading\">Related videos</h2>");
        for item in &data.recommendations {
            html.push_str("<a class=\"watch-card\" href=\"https://www.youtube.com/watch?v=");
            escape(&mut html, &item.id);
            html.push_str("\">");
            if !item.thumbnail.is_empty() {
                html.push_str("<img loading=\"lazy\" width=\"132\" height=\"74\" src=\"");
                thumbnail(&mut html, &item.thumbnail, &item.id, bridge);
                html.push_str("\" alt=\"\">");
            }
            html.push_str("<div><p class=\"watch-card-title\">");
            escape(&mut html, &item.title);
            html.push_str("</p>");
            if !item.channel.is_empty() {
                html.push_str("<p class=\"watch-card-channel\">");
                escape(&mut html, &item.channel);
                html.push_str("</p>");
            }
            html.push_str("</div></a>");
        }
    }
    html.push_str("</aside></main></body>");
    html
}

fn chat_text(chat: &Chat) -> String {
    let mut text = String::new();
    for row in chat.rows.iter().rev().take(3).rev() {
        if !text.is_empty() {
            text.push('\n');
        }
        let _ = write!(text, "{}  {}", row.author, row.text);
    }
    if text.is_empty() {
        text.push_str(if chat.disabled {
            "Live chat is unavailable."
        } else {
            "Waiting for public live chat messages…"
        });
    }
    text
}

fn transcript_text(lines: &[TranscriptLine]) -> String {
    let mut text = String::new();
    for line in lines.iter().take(120) {
        if !text.is_empty() {
            text.push('\n');
        }
        if !line.timestamp.is_empty() {
            let _ = write!(text, "{}  ", line.timestamp);
        }
        text.push_str(&line.text);
    }
    text
}

fn thumbnail(html: &mut String, original: &str, id: &str, bridge: Option<&str>) {
    if let Some(origin) = bridge.filter(|_| crate::watch_data::video_id(id)) {
        escape(html, origin);
        html.push_str("/thumb/");
        escape(html, id);
    } else {
        escape(html, original);
    }
}

fn escape(html: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            '"' => html.push_str("&quot;"),
            '\'' => html.push_str("&#39;"),
            c => {
                let _ = html.write_char(c);
            }
        }
    }
}

/// Once a native recommendation is close enough to scroll into view, it can
/// join the existing bounded image queue. A missing layout box stays pending.
pub fn thumbnail_near_view(bounds: Option<[i32; 4]>, scroll: i32, view: (i32, i32)) -> bool {
    const OVERSCAN: i32 = 72;
    let Some([x, y, width, height]) = bounds else {
        return false;
    };
    width > 0
        && height > 0
        && view.0 > 0
        && view.1 > 0
        && x < view.0
        && x.saturating_add(width) > 0
        && y < scroll.saturating_add(view.1).saturating_add(OVERSCAN)
        && y.saturating_add(height) > scroll.saturating_sub(OVERSCAN)
}
