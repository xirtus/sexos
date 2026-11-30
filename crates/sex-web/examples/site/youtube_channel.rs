//! Install the channel-grid fallback only on YouTube's public channel origin.
use sex_js::{Document, Script};

const SCRIPT: &str = include_str!("youtube_channel.js");

pub(super) fn install(script: &mut Script<Document>, url: &str) {
    if is_youtube_channel(url) {
        if let Err(error) = script.eval(SCRIPT, "youtube-channel-compat.js") {
            eprintln!("YouTube channel compatibility: {error:?}");
        }
    }
}

fn is_youtube_channel(url: &str) -> bool {
    let Ok(url) = sex_fetch::Url::parse(url) else { return false };
    if !url.secure || url.port != 443 || !matches!(url.host.as_str(), "www.youtube.com" | "youtube.com" | "m.youtube.com") {
        return false;
    }
    let target = url.target.split('?').next().unwrap_or("").trim_matches('/');
    let mut parts = target.split('/');
    match parts.next() {
        Some("channel" | "user" | "c") => parts.next().is_some_and(|name| !name.is_empty()),
        Some(handle) if handle.starts_with('@') => handle.len() > 1,
        Some(name) => !name.is_empty() && matches!(parts.next(), None | Some("videos"))
            && !matches!(name, "watch" | "results" | "feed" | "shorts" | "live" | "playlist"),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sex_html::{layout, parse, styles};
    use sex_js::Limits;
    use sex_web::Fonts;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_NS: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn page_cards_replace_compatibility_cards() {
        const URL: &str = "https://www.youtube.com/@fixture/videos";
        let dom = parse::parse(r#"
            <ytd-tabbed-page-header id=header>Channel name</ytd-tabbed-page-header>
            <ytd-rich-grid-renderer id=grid style="display:block;width:320px;height:100px"></ytd-rich-grid-renderer>
        "#);
        let computed = styles(&dom, &[], 640, 480);
        let page = layout::layout_in(&dom, &computed, 640, 480, &Fonts::new().unwrap());
        let mut doc = Document::new(dom, URL, (640, 480), || TEST_NS.load(Ordering::Relaxed));
        doc.set_boxes(&page.boxes);
        let mut script = Script::new(doc, Limits::default()).unwrap();
        script.eval(r#"
            const grid = document.getElementById('grid');
            grid.data = {contents:[{richItemRenderer:{content:{lockupViewModel:{
                rendererContext:{commandContext:{onTap:{innertubeCommand:{watchEndpoint:{videoId:'abcdefghijk'}}}}},
                metadata:{lockupMetadataViewModel:{title:{content:'Actual video'}}},
                contentImage:{thumbnailViewModel:{image:{sources:[{url:'https://i.ytimg.com/vi/abcdefghijk/mqdefault.jpg',width:320}]}}}
            }}}}]};
        "#, "channel-data.js").unwrap();
        install(&mut script, URL);
        TEST_NS.store(1_000_000_000, Ordering::Relaxed);
        script.dispatch("tick").unwrap();
        script.eval(r#"
            const section = document.querySelector('.kaleidoscope-channel-videos');
            if (!section || section.querySelector('a').getAttribute('href') !== '/watch?v=abcdefghijk')
                throw Error('Missing compatibility card');
            const native = document.createElement('ytd-rich-item-renderer');
            native.textContent = 'Page-owned card';
            grid.appendChild(native);
        "#, "native-row.js").unwrap();
        TEST_NS.store(2_000_000_000, Ordering::Relaxed);
        script.dispatch("tick").unwrap();
        script.eval(r#"
            if (document.querySelector('.kaleidoscope-channel-videos') ||
                document.querySelector('ytd-rich-item-renderer')?.textContent !== 'Page-owned card' ||
                document.getElementById('header').textContent !== 'Channel name')
                throw Error('Expected only page-owned content');
        "#, "check-native-row.js").unwrap();
    }

    #[test]
    fn installer_limits_the_origin_and_channel_routes() {
        assert!(is_youtube_channel("https://www.youtube.com/@fixture/videos"));
        assert!(is_youtube_channel("https://www.youtube.com/xirtus"));
        assert!(!is_youtube_channel("https://www.youtube.com/watch?v=abcdefghijk"));
        assert!(!is_youtube_channel("https://www.youtube.com.example.org/@fixture/videos"));
        assert!(!is_youtube_channel("https://www.youtube.com:444/@fixture/videos"));
    }
}
