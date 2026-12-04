#![cfg(test)]
extern crate alloc;
#[path = "../../../src/native.rs"]
mod native;

use serde_json::json;

fn valid_id(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

const ID: &str = "jNQXAC9IVRw";

#[test]
fn select_compatible_video_for_requested_id_and_quality() {
    let format = |height,host| json!({"height":height,"mimeType":"video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"","url":format!("https://{host}/videoplayback?height={height}")});
    let player = json!({"videoDetails":{"videoId":ID,"title":"Zoo"},"streamingData":{"formats":[format(720,"v.googlevideo.com"),format(480,"v.googlevideo.com.evil.test"),format(360,"v.googlevideo.com")]}});
    let html = format!("<script>var ytInitialPlayerResponse = {player};</script>");
    assert_eq!(native::source(&html,ID,480).unwrap(),("https://v.googlevideo.com/videoplayback?height=360".into(),"Zoo".into()));
    assert!(native::source(&html,ID,240).is_err());
    assert!(native::source(&html,"8zCMEIWls_g",720).is_err());
}

#[test]
fn extract_unique_search_results() {
    let row=json!({"videoRenderer":{"videoId":ID,"title":{"runs":[{"text":"Zoo"}]},"ownerText":{"runs":[{"text":"jawed"}]}}});
    let data=json!({"contents":[row,row]});
    assert_eq!(native::search(&format!("<script>var ytInitialData = {data};</script>")),[(ID.to_owned(),"Zoo".to_owned(),"jawed".to_owned())]);
}
