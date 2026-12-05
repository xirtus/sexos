#![cfg(test)]
extern crate alloc;
#[path = "../../../src/fullscreen_ui.rs"]
mod fullscreen_ui;
#[path = "../../../src/launch.rs"]
mod launch;
#[path = "../../../src/native.rs"]
mod native;

use serde_json::json;

fn valid_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

const ID: &str = "jNQXAC9IVRw";

#[test]
fn fullscreen_controls_hide_after_idle_but_stay_for_paused_or_ended_video() {
    let until = 6_000;
    assert!(fullscreen_ui::controls_visible(true, false, false, 1_000, until));
    assert!(!fullscreen_ui::controls_visible(true, false, false, until, until));
    assert!(fullscreen_ui::controls_visible(true, true, false, until, until));
    assert!(fullscreen_ui::controls_visible(true, false, true, until, until));
    assert!(!fullscreen_ui::controls_visible(false, true, true, 0, u64::MAX));
    assert_eq!(fullscreen_ui::CONTROLS_IDLE_MS, 5_000);
}

#[test]
fn launch_defaults_to_native_and_keeps_arguments() {
    assert_eq!(launch::parse(""), (launch::Backend::DefaultNative, ""));
    assert_eq!(
        launch::parse("animation tutorials"),
        (launch::Backend::DefaultNative, "animation tutorials")
    );
    assert_eq!(
        launch::parse("--native jNQXAC9IVRw"),
        (launch::Backend::Native, "jNQXAC9IVRw")
    );
    assert_eq!(
        launch::parse("--native http://192.168.1.2:8797"),
        (launch::Backend::Native, "http://192.168.1.2:8797")
    );
}

#[test]
fn bridge_requires_explicit_opt_in() {
    assert_eq!(launch::parse("--bridge"), (launch::Backend::Bridge, ""));
    assert_eq!(
        launch::parse("--bridge animation tutorials"),
        (launch::Backend::Bridge, "animation tutorials")
    );
    assert_eq!(
        launch::parse("--bridge --native jNQXAC9IVRw"),
        (launch::Backend::Bridge, "--native jNQXAC9IVRw")
    );
}

#[test]
fn public_player_request_uses_one_consistent_client_identity() {
    let body: serde_json::Value = serde_json::from_str(&native::player_body(ID)).unwrap();
    let client = &body["context"]["client"];
    assert_eq!(body["videoId"], ID);
    assert_eq!(client["clientName"], "IOS_PRODUCER");
    assert_eq!(client["clientVersion"], native::CLIENT_VERSION);
    assert_eq!(native::CLIENT_NAME, "92");
    assert!(native::CLIENT_USER_AGENT.contains(native::CLIENT_VERSION));
}

#[test]
fn select_compatible_video_for_requested_id_and_quality() {
    let muxed = |height, host| json!({"height":height,"mimeType":"video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"","url":format!("https://{host}/videoplayback?height={height}")});
    let video = |height, host| json!({"height":height,"mimeType":"video/mp4; codecs=\"avc1.64001F\"","url":format!("https://{host}/videoplayback?height={height}")});
    let audio = |bitrate, host| json!({"bitrate":bitrate,"mimeType":"audio/mp4; codecs=\"mp4a.40.2\"","url":format!("https://{host}/videoplayback?bitrate={bitrate}")});
    let player = json!({"playabilityStatus":{"status":"OK"},"videoDetails":{"videoId":ID,"title":"Zoo"},"streamingData":{"formats":[muxed(360,"v.googlevideo.com"),muxed(480,"v.googlevideo.com.evil.test")],"adaptiveFormats":[video(720,"v.googlevideo.com"),video(480,"v.googlevideo.com"),audio(128000,"a.googlevideo.com")]}});
    let body = player.to_string();
    let media = native::source(&body, ID, 480, false).unwrap();
    assert_eq!(
        media.video,
        "https://v.googlevideo.com/videoplayback?height=480"
    );
    assert_eq!(
        media.audio.as_deref(),
        Some("https://a.googlevideo.com/videoplayback?bitrate=128000")
    );
    assert_eq!(media.title, "Zoo");
    assert!(native::source(&body, ID, 240, false).is_err());
    assert!(native::source(&body, "8zCMEIWls_g", 720, false).is_err());
}

#[test]
fn select_audio_only_and_muxed_fallback() {
    let player = json!({"playabilityStatus":{"status":"OK"},"videoDetails":{"videoId":ID},"streamingData":{"formats":[{"height":360,"mimeType":"video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"","url":"https://v.googlevideo.com/videoplayback?muxed=1"}],"adaptiveFormats":[{"bitrate":128000,"mimeType":"audio/mp4; codecs=\"mp4a.40.2\"","url":"https://a.googlevideo.com/videoplayback?audio=1"}]}});
    let body = player.to_string();
    let audio = native::source(&body, ID, 360, true).unwrap();
    assert_eq!(
        audio.video,
        "https://a.googlevideo.com/videoplayback?audio=1"
    );
    assert!(audio.audio.is_none());
    let muxed = native::source(&body, ID, 360, false).unwrap();
    assert_eq!(
        muxed.video,
        "https://v.googlevideo.com/videoplayback?muxed=1"
    );
    assert!(muxed.audio.is_none());
}

#[test]
fn extract_unique_search_results() {
    let row = json!({"videoRenderer":{"videoId":ID,"title":{"runs":[{"text":"Zoo"}]},
        "ownerText":{"runs":[{"text":"jawed","navigationEndpoint":{"browseEndpoint":{"browseId":"UC4QobU6STFB0P71PMvOGN5A"}}}]},
        "lengthText":{"simpleText":"0:19"}}});
    let short = json!({"shortsLockupViewModel":{"onTap":{"innertubeCommand":{"reelWatchEndpoint":{"videoId":"H6ML7P19ySw"}}},
        "overlayMetadata":{"primaryText":{"content":"Tiny"}}}});
    let more = json!({"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"NEXT"}}}});
    let data = json!({"contents":[row,row,short,more]});
    let page = native::search_page(&data.to_string());
    assert_eq!(page.more.as_deref(), Some("NEXT"));
    assert_eq!(page.rows.len(), 2);
    assert_eq!(page.rows[0].id, ID);
    assert_eq!(page.rows[0].title, "Zoo");
    assert_eq!(page.rows[0].channel, "jawed");
    assert_eq!(page.rows[0].channel_id, "UC4QobU6STFB0P71PMvOGN5A");
    assert_eq!(page.rows[0].seconds, 19);
    assert!(page.rows[1].short);
    assert_eq!(page.rows[1].title, "Tiny");
}

#[test]
fn clock_and_suggestions() {
    assert_eq!(native::clock_seconds("1:02:03"), 3723);
    assert_eq!(native::clock_seconds("LIVE"), 0);
    assert_eq!(
        native::suggestions(r#"window.google.ac.h(["ecco",[["ecco the dolphin",0,[512]],["ecco 2",0]],{"k":1}])"#),
        ["ecco the dolphin", "ecco 2"]
    );
    assert_eq!(native::suggestions(r#"["ecco",["a","b"]]"#), ["a", "b"]);
    assert!(native::search_body("x", Some("T")).contains("\"continuation\":\"T\""));
}

#[test]
#[ignore = "requires a fresh public YouTube youtubei search capture"]
fn public_search_capture() {
    let json =
        std::fs::read_to_string(std::env::var("STREAMTUBE_SEARCH_CAPTURE").unwrap()).unwrap();
    let page = native::search_page(&json);
    assert!(!page.rows.is_empty());
    for row in &page.rows {
        println!("{} {:>5}s live={} short={} {} | {}", row.id, row.seconds, row.live, row.short, row.title, row.channel);
    }
    println!("{} results; more={}", page.rows.len(), page.more.is_some());
}

#[test]
fn counts_feeds_votes_and_transcripts() {
    assert_eq!(native::count_text("4.3K"), 4300);
    assert_eq!(native::count_text("416"), 416);
    assert_eq!(native::votes(r#"{"likes":1234,"dislikes":56,"viewCount":1234567}"#),
        "likes\t1,234\ndislikes\t56\nviews\t1,234,567\n");
    let xml = "<feed><title>Chan &amp; Co</title><entry><yt:videoId>jNQXAC9IVRw</yt:videoId><title>Me at the zoo</title><published>2005-04-24T03:31:52+00:00</published></entry></feed>";
    let rows = native::channel_feed(xml, "UC4QobU6STFB0P71PMvOGN5A");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].channel, "Chan & Co");
    assert_eq!(rows[0].published, "2005-04-24T03:31:52+00:00");
    let vtt = "WEBVTT\nKind: captions\nLanguage: en\n\n00:00:01.000 --> 00:00:02.000\nhello <c>there</c>\n\n00:00:02.000 --> 00:00:03.000\nhello there\nworld &amp; more\n";
    assert_eq!(native::transcript(vtt), "hello there\nworld & more");
    let player = json!({"captions":{"playerCaptionsTracklistRenderer":{"captionTracks":[
        {"languageCode":"en","kind":"asr","baseUrl":"https://www.youtube.com/api/timedtext?v=a&kind=asr"},
        {"languageCode":"en","baseUrl":"https://www.youtube.com/api/timedtext?v=a"}]}}});
    assert_eq!(native::caption_url(&player).as_deref(), Some("https://www.youtube.com/api/timedtext?v=a&fmt=vtt"));
}

#[test]
#[ignore = "requires fresh youtubei next captures"]
fn public_watch_capture() {
    let next = std::fs::read_to_string(std::env::var("STREAMTUBE_NEXT_CAPTURE").unwrap()).unwrap();
    let watch = native::watch_next(&next);
    println!("{}", watch.details.chars().take(600).collect::<String>());
    println!("related {} top={} new={}", watch.related.len(), watch.comments_top.is_some(), watch.comments_new.is_some());
    assert!(watch.details.contains("title\t"));
    assert!(!watch.related.is_empty());
    if let Ok(path) = std::env::var("STREAMTUBE_COMMENTS_CAPTURE") {
        let rows = native::comments(&std::fs::read_to_string(path).unwrap(), 20);
        print!("{rows}");
        assert!(rows.lines().count() >= 5);
    }
}

#[test]
fn sponsorblock_dearrow_chat_and_hls() {
    assert_eq!(native::hash_prefix(ID), "6745");
    let sb = json!([{"videoID":ID,"segments":[
        {"segment":[10.5,20.0],"category":"sponsor","actionType":"skip"},
        {"segment":[30.0,31.0],"category":"music_offtopic","actionType":"skip"}]},
        {"videoID":"other","segments":[{"segment":[1.0,2.0],"category":"sponsor"}]}]);
    assert_eq!(native::segments(&sb.to_string(), ID), [(10_500, 20_000)]);
    let brand = json!({ID:{"titles":[{"title":"Orig","original":true,"votes":5},{"title":"Better >title","votes":0}]}});
    assert_eq!(native::branding_title(&brand.to_string(), ID).as_deref(), Some("Better title"));
    let chat = json!({"continuationContents":{"liveChatContinuation":{
        "continuations":[{"invalidationContinuationData":{"continuation":"NEXT"}}],
        "actions":[{"addChatItemAction":{"item":{"liveChatTextMessageRenderer":{
            "authorName":{"simpleText":"ann"},"message":{"runs":[{"text":"hi "},{"emoji":{"shortcuts":[":wave:"]}}]}}}}}]}}});
    let (rows, next) = native::chat_page(&chat.to_string());
    assert_eq!(rows, [("ann".to_owned(), "hi :wave:".to_owned())]);
    assert_eq!(next.as_deref(), Some("NEXT"));
    let next_answer = json!({"contents":{"twoColumnWatchNextResults":{"conversationBar":{"liveChatRenderer":{
        "continuations":[{"reloadContinuationData":{"continuation":"RELOAD"}}],
        "header":{"liveChatHeaderRenderer":{"viewSelector":{"sortFilterSubMenuRenderer":{"subMenuItems":[
            {"title":"Top chat","selected":true,"continuation":{"reloadContinuationData":{"continuation":"TOP"}}},
            {"title":"Live chat","selected":false,"continuation":{"reloadContinuationData":{"continuation":"ALL"}}}]}}}}}}}}});
    assert_eq!(native::chat_tokens(&next_answer.to_string()), (Some("TOP".into()), Some("ALL".into())));
    let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=900000,CODECS=\"avc1.4d401f,mp4a.40.2\",RESOLUTION=640x360\nhttps://m.example/360/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2900000,CODECS=\"avc1.4d401f,mp4a.40.2\",RESOLUTION=1280x720\n720/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=5900000,CODECS=\"avc1.640028,mp4a.40.2\",RESOLUTION=1920x1080\n/x/1080.m3u8\n";
    assert_eq!(native::hls_variant(master, "https://m.example/api/master.m3u8?a=1", 720).as_deref(), Some("https://m.example/api/720/index.m3u8"));
    assert_eq!(native::hls_variant(master, "https://m.example/api/master.m3u8", 240).as_deref(), Some("https://m.example/360/index.m3u8"));
    let media = "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:5.0,\nseg100.ts\n#EXTINF:5.0,\nhttps://s.example/seg101.ts\n";
    let list = native::hls_media(media, "https://s.example/live/index.m3u8");
    assert_eq!(list.sequence, 100);
    assert_eq!(list.target_ms, 5000);
    assert_eq!(list.segments, ["https://s.example/live/seg100.ts", "https://s.example/seg101.ts"]);
    assert!(!list.ended);
}

#[path = "../../../src/redirect.rs"]
mod redirect;
