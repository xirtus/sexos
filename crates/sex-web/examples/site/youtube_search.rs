//! Native desktop presentation of videos in the public search results column.
use super::browser::youtube_gallery::{page_data, text, thumbnail, video_id};
use serde_json::json;

pub(super) fn results(url: &str, html: &str) -> Option<String> {
    let (origin, query) = url.split_once("/results?")?;
    if !matches!(
        origin,
        "https://www.youtube.com" | "https://youtube.com" | "https://m.youtube.com"
    ) || !query.split('#').next()?.split('&').any(|p| {
        p.strip_prefix("search_query=")
            .is_some_and(|q| !q.is_empty())
    }) {
        return None;
    }
    page_data(html, "ytInitialData").find_map(|data| {
        let sections = data.pointer("/contents/twoColumnSearchResultsRenderer/primaryContents/sectionListRenderer/contents")
            .or_else(|| data.pointer("/contents/sectionListRenderer/contents"))?.as_array()?;
        let mut items = Vec::new();
        for section in sections {
            for entry in section.pointer("/itemSectionRenderer/contents").and_then(|v| v.as_array()).into_iter().flatten() {
                let Some(video) = entry.get("videoRenderer") else { continue };
                let Some(id) = video["videoId"].as_str().filter(|v| video_id(v)) else { continue };
                if video.pointer("/navigationEndpoint/watchEndpoint/videoId").and_then(|v| v.as_str()).is_some_and(|endpoint| endpoint != id) { continue }
                let title = text(&video["title"], 512);
                if title.is_empty() { continue }
                let channel = ["ownerText", "longBylineText", "shortBylineText"].iter()
                    .map(|key| text(&video[*key], 256)).find(|s| !s.is_empty()).unwrap_or_default();
                let description = video.pointer("/detailedMetadataSnippets/0/snippetText")
                    .or_else(|| video.get("descriptionSnippet")).map(|v| text(v, 800)).unwrap_or_default();
                items.push(json!({
                    "id":id, "title":title, "channel":channel,
                    "thumbnail":thumbnail(&video["thumbnail"]["thumbnails"], id, 480).unwrap_or_default(),
                    "description":description, "views":text(&video["viewCountText"], 100),
                    "published":text(&video["publishedTimeText"], 100), "duration":text(&video["lengthText"], 24)
                }));
                if items.len() == 32 { break }
            }
            if items.len() == 32 { break }
        }
        if items.is_empty() { return None }
        Some(json!({"url":url, "items":items}).to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extracts_only_top_level_video_results_in_order() {
        let renderer = |id: &str| json!({"videoRenderer":{"videoId":id,"title":{"simpleText":id}}});
        let contents = json!({"contents":{"twoColumnSearchResultsRenderer":{"primaryContents":{"sectionListRenderer":{"contents":[
            {"itemSectionRenderer":{"contents":[renderer("aaaaaaaaaaa"), {"shelfRenderer":{"contents":[renderer("bbbbbbbbbbb")]}}]}},
            {"itemSectionRenderer":{"contents":[renderer("ccccccccccc")]}}
        ]}}}}});
        let html = format!("<script>var ytInitialData = {contents};</script>");
        let url = "https://www.youtube.com/results?search_query=rust+programming";
        let data: serde_json::Value = serde_json::from_str(&results(url, &html).unwrap()).unwrap();
        assert_eq!(data["items"].as_array().unwrap().len(), 2);
        assert_eq!(data["items"][0]["id"], "aaaaaaaaaaa");
        assert_eq!(data["items"][1]["id"], "ccccccccccc");
        assert!(results("https://example.org/results?search_query=rust", &html).is_none());
        assert!(results("https://www.youtube.com/results?sp=x", &html).is_none());
    }
}
