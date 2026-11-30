//! Read the first page of public top-level comments for the active watch only.
use super::youtube_gallery::{desktop_watch_url, page_data, text, watch_id, watch_url};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, TryRecvError};

const NEXT: &str = "/youtubei/v1/next";
const LIMIT: usize = 20;
const MAX_RESPONSE: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Comments {
    watch: Option<String>,
    live: bool,
    generation: u64,
    seed: Option<Initial>,
    pending: bool,
    result: Option<String>,
    worker: Option<(u64, Receiver<Reply>)>,
}

struct Seed {
    origin: String,
    context: Value,
    token: String,
}

enum Initial {
    Continuation(Seed),
    Disabled,
}

enum Reply {
    Ready(Vec<Value>),
    Empty,
    Disabled,
    Unavailable,
}

impl Reply {
    fn packet(self, id: &str) -> String {
        match self {
            Self::Ready(items) => packet(id, "ready", items),
            Self::Empty => packet(id, "empty", Vec::new()),
            Self::Disabled => packet(id, "disabled", Vec::new()),
            Self::Unavailable => packet(id, "unavailable", Vec::new()),
        }
    }
}

impl Comments {
    pub fn busy(&self) -> bool {
        self.pending || self.worker.is_some()
    }

    pub fn clear(&mut self) {
        self.generation += 1;
        self.watch = None;
        self.seed = None;
        self.live = false;
        self.pending = false;
        self.result = None;
    }

    pub fn loaded(&mut self, url: &str, live: bool, html: &str) {
        self.live = live;
        self.watch = watch_url(url);
        if live {
            self.seed = initial(url, html);
        }
    }

    pub fn location_changed(&mut self, url: &str) {
        let watch = watch_url(url);
        if watch != self.watch {
            self.generation += 1;
            self.watch = watch;
            self.seed = None;
            self.pending = false;
            self.result = None;
        }
    }

    pub fn open(&mut self, requested: &str) -> Option<String> {
        let id = watch_id(self.watch.as_deref()?)?;
        if id != requested {
            return None;
        }
        if let Some(packet) = &self.result {
            return Some(packet.clone());
        }
        if matches!(self.seed, Some(Initial::Disabled)) {
            return Some(Reply::Disabled.packet(id));
        }
        if !self.live {
            return Some(Reply::Unavailable.packet(id));
        }
        if self
            .worker
            .as_ref()
            .is_none_or(|(generation, _)| *generation != self.generation)
        {
            self.pending = true;
        }
        Some(packet(id, "loading", Vec::new()))
    }

    pub fn poll(&mut self) -> Option<String> {
        let mut ready = None;
        if let Some((generation, receiver)) = self.worker.take() {
            match receiver.try_recv() {
                Ok(reply) if generation == self.generation => {
                    let id = watch_id(self.watch.as_deref()?)?;
                    let cache = !matches!(reply, Reply::Unavailable);
                    let packet = reply.packet(id);
                    if cache {
                        self.result = Some(packet.clone());
                    }
                    ready = Some(packet);
                }
                Err(TryRecvError::Empty) => {
                    self.worker = Some((generation, receiver));
                    return None;
                }
                Err(TryRecvError::Disconnected) if generation == self.generation => {
                    let id = watch_id(self.watch.as_deref()?)?;
                    ready = Some(Reply::Unavailable.packet(id));
                }
                _ => {}
            }
        }
        if self.pending {
            self.pending = false;
            let watch = self.watch.clone()?;
            let seed = self.seed.take();
            let (send, receive) = mpsc::channel();
            self.worker = Some((self.generation, receive));
            std::thread::spawn(move || {
                let _ = send.send(fetch(&watch, seed));
            });
        }
        ready
    }
}

fn comments_target(target: &Value) -> bool {
    matches!(
        target.as_str(),
        Some("engagement-panel-comments-section" | "comments-section" | "comment-item-section")
    )
}

fn continuation(endpoint: &Value) -> Option<&str> {
    if endpoint
        .pointer("/commandMetadata/webCommandMetadata/apiUrl")?
        .as_str()?
        != NEXT
        || endpoint["continuationCommand"]["request"] != "CONTINUATION_REQUEST_TYPE_WATCH_NEXT"
    {
        return None;
    }
    let token = endpoint["continuationCommand"]["token"].as_str()?;
    (!token.is_empty() && token.len() <= 4096 && !token.bytes().any(|b| b.is_ascii_control()))
        .then_some(token)
}

fn initial(url: &str, html: &str) -> Option<Initial> {
    let id = watch_id(url)?;
    let (origin, _) = url.split_once("/watch?")?;
    page_data(html, "ytInitialData").find_map(|data| {
        if data
            .pointer("/currentVideoEndpoint/watchEndpoint/videoId")
            .and_then(Value::as_str)
            != Some(id)
        {
            return None;
        }
        if explicitly_disabled(&data) {
            return Some(Initial::Disabled);
        }
        let mut items = data["engagementPanels"]
            .as_array()?
            .iter()
            .take(64)
            .filter_map(|panel| panel.get("engagementPanelSectionListRenderer"))
            .filter(|panel| {
                comments_target(&panel["targetId"]) || comments_target(&panel["panelIdentifier"])
            })
            .filter_map(|panel| {
                panel
                    .pointer("/content/sectionListRenderer/contents")?
                    .as_array()
            })
            .flat_map(|sections| sections.iter().take(16))
            .filter_map(|section| section.pointer("/itemSectionRenderer/contents")?.as_array())
            .flat_map(|items| items.iter().take(32));
        let token = items.find_map(|item| {
            continuation(item.pointer("/continuationItemRenderer/continuationEndpoint")?)
        })?;
        Some(Initial::Continuation(Seed {
            origin: origin.to_owned(),
            context: page_context(html)?,
            token: token.to_owned(),
        }))
    })
}

fn explicitly_disabled(data: &Value) -> bool {
    data.pointer("/contents/twoColumnWatchNextResults/results/results/contents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(128)
        .filter_map(|entry| entry.get("itemSectionRenderer"))
        .filter(|section| section["sectionIdentifier"] == "comment-item-section")
        .filter_map(|section| section["contents"].as_array())
        .flat_map(|items| items.iter().take(16))
        .filter_map(|item| item.pointer("/messageRenderer/text"))
        .any(|message| {
            let first_run = message.pointer("/runs/0/text");
            let prefix = text(first_run.unwrap_or(message), 160);
            matches!(
                prefix.as_str(),
                "Comments are turned off." | "Comments are disabled for this video."
            )
        })
}

fn page_context(html: &str) -> Option<Value> {
    html.match_indices("ytcfg.set(")
        .take(32)
        .find_map(|(offset, prefix)| {
            let data = &html[offset + prefix.len()..];
            let end = data.floor_char_boundary(data.len().min(MAX_RESPONSE));
            let config = serde_json::Deserializer::from_str(&data[..end])
                .into_iter::<Value>()
                .next()?
                .ok()?;
            let client = config.pointer("/INNERTUBE_CONTEXT/client")?;
            // Public client version and locale suffice. No visitor ID, cookies, API key,
            // authorization, user context or extra request headers are copied.
            let mut public = serde_json::Map::new();
            for key in ["clientName", "clientVersion", "hl", "gl"] {
                if let Some(value) = client[key].as_str().filter(|value| {
                    !value.is_empty()
                        && value.len() <= 64
                        && value
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
                }) {
                    public.insert(key.to_owned(), json!(value));
                }
            }
            (public.contains_key("clientName") && public.contains_key("clientVersion"))
                .then(|| json!({"client": public}))
        })
}

fn fetch(watch: &str, existing_seed: Option<Initial>) -> Reply {
    let (origin, _) = watch.split_once("/watch?").expect("canonical watch");
    let seed = existing_seed.or_else(|| {
        let url = desktop_watch_url(watch)?;
        let (status, effective, bytes) =
            super::super::source::viewer_fetch(origin, &url, &sex_js::FetchAsk::default());
        if !(200..300).contains(&status) || watch_url(&effective).as_deref() != Some(watch) {
            return None;
        }
        initial(&effective, std::str::from_utf8(&bytes).ok()?)
    });
    let seed = match seed {
        Some(Initial::Continuation(seed)) => seed,
        Some(Initial::Disabled) => return Reply::Disabled,
        None => return Reply::Unavailable,
    };
    if seed.origin != origin {
        return Reply::Unavailable;
    }
    let endpoint = format!("{origin}{NEXT}");
    let ask = sex_js::FetchAsk {
        method: String::from("POST"),
        headers: String::from("Content-Type: application/json"),
        body: json!({ "context": seed.context, "continuation": seed.token })
            .to_string()
            .into_bytes(),
        ..Default::default()
    };
    let (status, effective, body) = super::super::source::viewer_fetch(origin, &endpoint, &ask);
    if !(200..300).contains(&status) || effective != endpoint || body.len() > MAX_RESPONSE {
        return Reply::Unavailable;
    }
    let bytes = body.strip_prefix(b")]}'\n").unwrap_or(&body);
    let Some(items) = serde_json::from_slice::<Value>(bytes)
        .ok()
        .and_then(|data| decode(&data))
    else {
        return Reply::Unavailable;
    };
    if items.is_empty() {
        Reply::Empty
    } else {
        Reply::Ready(items)
    }
}

fn packet(id: &str, status: &str, items: Vec<Value>) -> String {
    json!({"id": id, "status": status, "items": items}).to_string()
}

fn decode(data: &Value) -> Option<Vec<Value>> {
    let entities: HashMap<_, _> = data
        .pointer("/frameworkUpdates/entityBatchUpdate/mutations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(2048)
        .filter_map(|mutation| {
            let key = mutation["entityKey"].as_str()?;
            let entity = mutation.pointer("/payload/commentEntityPayload")?;
            if entity["key"].as_str().is_some_and(|id| id != key) {
                return None;
            }
            Some((key, entity))
        })
        .collect();
    let mut recognized = false;
    let mut unsupported = false;
    let mut seen = HashSet::new();
    let mut output = Vec::new();
    let commands = [
        "onResponseReceivedEndpoints",
        "onResponseReceivedActions",
        "onResponseReceivedCommands",
    ]
    .into_iter()
    .filter_map(|key| data[key].as_array())
    .flatten()
    .take(128);
    for command in commands {
        let Some(section) = command
            .get("reloadContinuationItemsCommand")
            .or_else(|| command.get("appendContinuationItemsAction"))
        else {
            continue;
        };
        if !comments_target(&section["targetId"])
            || section["slot"] == "RELOAD_CONTINUATION_SLOT_HEADER"
        {
            continue;
        }
        let Some(items) = section["continuationItems"].as_array() else {
            continue;
        };
        recognized = true;
        for item in items.iter().take(128) {
            if item.get("continuationItemRenderer").is_some() {
                continue;
            }
            let Some((id, author, text)) = item
                .get("commentThreadRenderer")
                .and_then(|thread| comment(thread, &entities))
            else {
                unsupported = true;
                continue;
            };
            if seen.insert(id) {
                output.push(json!({"author":author,"text":text}));
                if output.len() == LIMIT {
                    return Some(output);
                }
            }
        }
    }
    // A malformed or unsupported thread list is unavailable, not an empty conversation.
    (recognized && (!unsupported || !output.is_empty())).then_some(output)
}

fn comment<'a>(
    thread: &'a Value,
    entities: &HashMap<&str, &'a Value>,
) -> Option<(&'a str, String, String)> {
    let (id, author, content) = if let Some(legacy) = thread.pointer("/comment/commentRenderer") {
        (
            legacy["commentId"].as_str()?,
            &legacy["authorText"],
            &legacy["contentText"],
        )
    } else {
        let model = thread.pointer("/commentViewModel/commentViewModel")?;
        let id = model["commentId"].as_str()?;
        let entity = *entities.get(model["commentKey"].as_str()?)?;
        if entity.pointer("/properties/commentId")?.as_str()? != id {
            return None;
        }
        (
            id,
            entity.pointer("/author/displayName")?,
            entity.pointer("/properties/content")?,
        )
    };
    let author = text(author, 160);
    let content = text(content, 2048);
    (!id.is_empty() && id.len() <= 160 && !author.is_empty() && !content.is_empty())
        .then_some((id, author, content))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(url: &str, html: &str) -> Option<Seed> {
        match initial(url, html)? {
            Initial::Continuation(seed) => Some(seed),
            Initial::Disabled => None,
        }
    }

    const URL: &str = "https://www.youtube.com/watch?v=abcdefghijk";
    const SEED: &str = r#"
<script>ytcfg.set({"INNERTUBE_CONTEXT":{"client":{"clientName":"WEB","clientVersion":"2.0","hl":"en","gl":"US","visitorData":"private"},"user":{"session":"private"}},"INNERTUBE_API_KEY":"private"});</script>
<script>var ytInitialData = {"currentVideoEndpoint":{"watchEndpoint":{"videoId":"abcdefghijk"}},"engagementPanels":[
{"engagementPanelSectionListRenderer":{"targetId":"ads","content":{"sectionListRenderer":{"contents":[{"itemSectionRenderer":{"contents":[{"continuationItemRenderer":{"continuationEndpoint":{"commandMetadata":{"webCommandMetadata":{"apiUrl":"/youtubei/v1/next"}},"continuationCommand":{"request":"CONTINUATION_REQUEST_TYPE_WATCH_NEXT","token":"unrelated"}}}}]}}]}}}},
{"engagementPanelSectionListRenderer":{"targetId":"engagement-panel-comments-section","content":{"sectionListRenderer":{"contents":[{"itemSectionRenderer":{"contents":[{"continuationItemRenderer":{"continuationEndpoint":{"commandMetadata":{"webCommandMetadata":{"apiUrl":"/youtubei/v1/next"}},"continuationCommand":{"request":"CONTINUATION_REQUEST_TYPE_WATCH_NEXT","token":"real comments"}}}}]}}]}}}}
]};</script>"#;

    #[test]
    fn seeds_only_the_matching_anonymous_comment_continuation() {
        let request = seed(URL, SEED).unwrap();
        assert_eq!(request.origin, "https://www.youtube.com");
        assert_eq!(request.token, "real comments");
        assert_eq!(
            request.context,
            json!({"client":{"clientName":"WEB","clientVersion":"2.0","hl":"en","gl":"US"}})
        );
        assert!(seed("https://www.youtube.com/watch?v=bcdefghijkl", SEED).is_none());
        let json_script = SEED.replace(
            "<script>var ytInitialData = ",
            r#"<script type="application/json" id="yt-initial-data">"#,
        );
        assert_eq!(seed(URL, &json_script).unwrap().token, "real comments");

        let changed_endpoint = SEED.replace("/youtubei/v1/next", "/youtubei/v1/player");
        assert!(seed(URL, &changed_endpoint).is_none());
        let large_config = SEED.replace(
            r#"ytcfg.set({"#,
            &format!(r#"ytcfg.set({{"experimentData":"{}","#, "x".repeat(800_000)),
        );
        assert!(seed(URL, &large_config).is_some());
    }

    #[test]
    fn joins_ordered_threads_to_matching_entities_and_skips_unrelated_payloads() {
        let modern = json!({"commentThreadRenderer":{"commentViewModel":{"commentViewModel":{
            "commentId":"actual-id","commentKey":"actual-key"
        }}}});
        let legacy = json!({"commentThreadRenderer":{"comment":{"commentRenderer":{
            "commentId":"legacy-id","authorText":{"simpleText":"Legacy author"},
            "contentText":{"runs":[{"text":"Actual "},{"text":"legacy comment"}]}
        }}}});
        let fixture = json!({
          "onResponseReceivedEndpoints": [
            {"reloadContinuationItemsCommand":{"targetId":"gallery","continuationItems":[legacy.clone()]}},
            {"reloadContinuationItemsCommand":{"targetId":"engagement-panel-comments-section",
              "slot":"RELOAD_CONTINUATION_SLOT_BODY","continuationItems":[modern.clone(),modern,legacy]}}
          ],
          "frameworkUpdates":{"entityBatchUpdate":{"mutations":[
            {"entityKey":"unrelated-key","payload":{"commentEntityPayload":{"key":"unrelated-key","author":{"displayName":"Extra"},"properties":{"commentId":"unrelated-id","content":{"content":"Ignore"}}}}},
            {"entityKey":"actual-key","payload":{"commentEntityPayload":{"key":"actual-key","author":{"displayName":"Actual author"},"properties":{"commentId":"actual-id","content":{"content":"Actual modern comment"}}}}}
          ]}}
        });
        assert_eq!(
            decode(&fixture).unwrap(),
            vec![
                json!({"author":"Actual author","text":"Actual modern comment"}),
                json!({"author":"Legacy author","text":"Actual legacy comment"}),
            ]
        );
        assert!(decode(&json!({"error":{"code":403}})).is_none());
        assert!(decode(&json!({"onResponseReceivedEndpoints":[{"reloadContinuationItemsCommand":
            {"targetId":"engagement-panel-comments-section","slot":"RELOAD_CONTINUATION_SLOT_BODY","continuationItems":[]}}]}))
            .unwrap().is_empty());
    }

    #[test]
    fn treats_only_explicit_watch_evidence_as_disabled() {
        let watch_data = json!({
            "currentVideoEndpoint": {"watchEndpoint": {"videoId": "abcdefghijk"}},
            "contents": {"twoColumnWatchNextResults": {"results": {"results": {"contents": [
                {"itemSectionRenderer": {"sectionIdentifier": "comment-item-section", "contents": [
                    {"messageRenderer": {"text": {"runs": [{"text": "Comments are turned off. "}, {"text": "Learn more"}]}}}
                ]}}
            ]}}}}
        });
        let html = format!("<script>var ytInitialData = {watch_data};</script>");
        let mut state = Comments::default();
        state.loaded(URL, true, &html);
        assert!(state.open("abcdefghijk").unwrap().contains("disabled"));
        let unrelated = html.replace("comment-item-section", "related-section");
        assert!(initial(URL, &unrelated).is_none());
    }

    #[test]
    fn retries_unavailable_and_caches_conclusive_responses() {
        let mut state = Comments::default();
        state.loaded(URL, true, SEED);
        assert!(state.open("abcdefghijk").unwrap().contains("loading"));
        assert!(state.pending);
        state.pending = false;
        let (sender, receiver) = mpsc::channel();
        state.worker = Some((state.generation, receiver));
        assert!(sender.send(Reply::Unavailable).is_ok());
        assert!(state.poll().unwrap().contains("unavailable"));
        assert!(state.result.is_none());
        assert!(state.open("abcdefghijk").unwrap().contains("loading"));
        assert!(state.pending);
        state.pending = false;
        let (sender, receiver) = mpsc::channel();
        state.worker = Some((state.generation, receiver));
        assert!(sender.send(Reply::Empty).is_ok());
        assert!(state.poll().unwrap().contains("empty"));
        assert!(state.open("abcdefghijk").unwrap().contains("empty"));
        assert!(!state.pending);
    }

    #[test]
    fn rejects_late_response_after_navigation() {
        let mut state = Comments::default();
        state.loaded(URL, true, SEED);
        assert!(state.open("bcdefghijkl").is_none());
        assert!(state.open("abcdefghijk").unwrap().contains("loading"));
        let (sender, receiver) = mpsc::channel();
        state.worker = Some((state.generation, receiver));
        state.location_changed("https://www.youtube.com/watch?v=bcdefghijkl");
        assert!(sender.send(Reply::Empty).is_ok());
        assert!(state.poll().is_none());
        assert!(state.open("abcdefghijk").is_none());
    }
}
