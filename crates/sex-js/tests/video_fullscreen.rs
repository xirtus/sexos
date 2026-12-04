// SPDX-License-Identifier: GPL-3.0-only

use sex_js::{Document, Limits, Script};

#[test]
fn video_fullscreen_tracks_host_confirmation_and_rejection() {
    let dom = sex_html::parse::parse("<video id='v'></video>");
    let doc = Document::new(dom, "https://media.example/", (640, 480), || 0);
    let mut script = Script::new(doc, Limits::default()).expect("engine");
    script
        .eval(
            "window.v = document.getElementById('v'); console.log(document.fullscreenEnabled);",
            "test.js",
        )
        .unwrap();
    assert_eq!(script.page_mut().log.pop().unwrap().1, "false");
    script.dispatch("video-fullscreen-support").unwrap();
    script
        .eval(
            "document.addEventListener('fullscreenchange', () => console.log(document.fullscreenElement === v));              v.requestFullscreen().then(() => console.log('entered'));",
            "test.js",
        )
        .unwrap();
    let (node, verb, id) = script.page_mut().media.pop().unwrap();
    assert_eq!(verb, "fullscreen-enter");
    assert!(script.page_mut().log.is_empty());
    script
        .dispatch(&format!("video-fullscreen\t{id}\t{node}\t1"))
        .unwrap();
    let logs: Vec<_> = script.page_mut().log.drain(..).map(|(_, message)| message).collect();
    assert_eq!(logs, ["true", "entered"]);
    script
        .eval(
            "document.exitFullscreen().then(() => console.log('exited'));",
            "test.js",
        )
        .unwrap();
    let (_, verb, id) = script.page_mut().media.pop().unwrap();
    assert_eq!(verb, "fullscreen-exit");
    script.dispatch(&format!("video-fullscreen\t{id}\t\t1")).unwrap();
    let logs: Vec<_> = script.page_mut().log.drain(..).map(|(_, message)| message).collect();
    assert_eq!(logs, ["false", "exited"]);
    script
        .eval("v.requestFullscreen().catch(e => console.log(e.name));", "test.js")
        .unwrap();
    let (_, _, id) = script.page_mut().media.pop().unwrap();
    script.dispatch(&format!("video-fullscreen\t{id}\t\t0")).unwrap();
    assert_eq!(script.page_mut().log.pop().unwrap().1, "NotAllowedError");
}
