// SPDX-License-Identifier: GPL-3.0-only
use sex_html::{css, parse};

#[test]
fn youtube_chapter_margins_and_endscreen_cards_count_element_siblings() {
    let dom = parse::parse("<div><i></i>text<span id=a class=chapter></span>\
        <span id=b></span><span id=c class=chapter></span> text <b id=d></b></div>");
    let ids = |selector| {
        let selectors = css::parse_selector_list(selector);
        dom.query(0, &selectors, true).into_iter()
            .map(|node| dom.attr(node, "id").unwrap()).collect::<Vec<_>>()
    };
    assert_eq!(ids(".chapter:first-of-type"), ["a"]);
    assert_eq!(ids(".chapter:last-of-type"), ["c"]);
    assert_eq!(ids(".chapter:not(:last-of-type)"), ["a"]);
    assert_eq!(ids("div > :nth-last-child(-n+2)"), ["c", "d"]);
    assert_eq!(ids("span:nth-last-child(2n)"), ["a", "c"]);
    assert!(ids("span:nth-child(-2147483648n-2147483648)").is_empty());
}
