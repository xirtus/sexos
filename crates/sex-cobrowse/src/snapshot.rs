// SPDX-License-Identifier: GPL-3.0-only
//! A page for a model to read: its text in reading order, with every link, button and
//! form field numbered, `[12 link "Sign in"]`, so a tool can name it. Only what is laid
//! out shows (no `display: none`, no scripts or styles). A password field never shows
//! its value, nor how long it is.
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use sex_html::dom::{Dom, Kind, NodeId};

/// A numbered element: its node and tag, so a later tool can tell whether the number
/// still means the same element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element { pub node: NodeId, pub tag: String, pub kind: Control }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control { Link, Button, Text, Password, Check, Select, File, Other }

#[derive(Debug, Default)]
pub struct Snapshot {
    pub text: String,
    /// `elements[k - 1]` is element number `k`.
    pub elements: Vec<Element>,
    /// The text was cut at the limit.
    pub cut: bool,
}

const SKIP: &[&str] = &["script", "style", "head", "noscript", "template", "title", "meta", "link", "option", "datalist"];
const BLOCK: &[&str] = &["p", "div", "section", "article", "header", "footer", "nav", "main", "aside", "li", "ul", "ol", "table", "tr", "form", "fieldset",
    "hr", "dl", "dt", "dd", "blockquote", "pre", "figure", "figcaption", "h1", "h2", "h3", "h4", "h5", "h6", "dialog", "details", "summary", "body", "address", "caption"];
const LABEL_MAX: usize = 80;
const VALUE_MAX: usize = 200;

/// Text input types (the ones typed into).
pub fn text_type(t: &str) -> bool { matches!(t, "" | "text" | "email" | "search" | "url" | "tel" | "number" | "date" | "time" | "datetime-local" | "month" | "week") }

fn input_type(dom: &Dom, n: NodeId) -> String { dom.attr(n, "type").unwrap_or("text").trim().to_ascii_lowercase() }

/// What kind of control element `n` is, if it is one a tool can use.
pub fn control(dom: &Dom, n: NodeId) -> Option<Control> {
    Some(match dom.tag(n)? {
        "a" if dom.attr(n, "href").is_some() => Control::Link,
        "button" | "summary" => Control::Button,
        "textarea" => Control::Text,
        "select" => Control::Select,
        "input" => match input_type(dom, n).as_str() {
            "hidden" => return None,
            "password" => Control::Password,
            "checkbox" | "radio" => Control::Check,
            "file" => Control::File,
            "submit" | "button" | "reset" | "image" => Control::Button,
            t if text_type(t) => Control::Text,
            _ => Control::Other,
        },
        _ if dom.activatable(n) || dom.attr(n, "role").is_some_and(|r| matches!(r, "button" | "link" | "tab" | "menuitem" | "checkbox" | "option" | "switch")) => Control::Button,
        _ => return None,
    })
}

fn collapse(s: &str, max: usize) -> String {
    let mut out = String::new();
    for w in s.split_whitespace() {
        if !out.is_empty() { out.push(' '); }
        out.push_str(w);
        if out.chars().count() > max { break; }
    }
    if out.chars().count() > max { out = out.chars().take(max).collect(); out.push('…'); }
    out
}

fn quoted(s: &str) -> String { s.replace('"', "'") }

struct Walk<'a> {
    dom: &'a Dom,
    boxes: &'a [Option<[i32; 4]>],
    labels: BTreeMap<String, String>,
    max: usize,
    hidden: &'a [NodeId],
    out: Snapshot,
}

impl Walk<'_> {
    fn shown(&self, n: NodeId) -> bool {
        if self.dom.attr(n, "hidden").is_some() || self.dom.attr(n, "aria-hidden") == Some("true") { return false; }
        // Before any layout (or a page laid out without boxes) everything counts.
        self.boxes.is_empty() || self.boxes.get(n).is_some_and(|b| b.is_some())
    }
    fn full(&mut self) -> bool {
        if self.out.text.len() >= self.max { self.out.cut = true; }
        self.out.cut
    }
    fn words(&mut self, s: &str) {
        let starts = s.starts_with(char::is_whitespace);
        let mut first = true;
        for w in s.split_whitespace() {
            if self.full() { return; }
            let last = self.out.text.chars().last();
            if last.is_some_and(|c| c != '\n' && c != ' ') && (!first || starts) { self.out.text.push(' '); }
            self.out.text.push_str(w);
            first = false;
        }
        if s.ends_with(char::is_whitespace) && !first && !self.out.text.ends_with('\n') { self.out.text.push(' '); }
    }
    fn line(&mut self) {
        while self.out.text.ends_with(' ') { self.out.text.pop(); }
        if !self.out.text.is_empty() && !self.out.text.ends_with('\n') { self.out.text.push('\n'); }
    }
    fn label(&self, n: NodeId, kind: Control) -> String {
        let d = self.dom;
        let attr = |k: &str| d.attr(n, k).map(|v| collapse(v, LABEL_MAX)).filter(|v| !v.is_empty());
        let own = match kind {
            Control::Text | Control::Password | Control::Select | Control::Check | Control::File | Control::Other => None,
            _ if d.tag(n) == Some("input") => attr("value").or_else(|| attr("alt")),
            _ => Some(collapse(&d.text_content(n), LABEL_MAX)).filter(|v| !v.is_empty()),
        };
        let wrapped = || { let mut p = d.nodes[n].parent; while let Some(q) = p { if d.tag(q) == Some("label") { return Some(collapse(&d.text_content(q), LABEL_MAX)).filter(|v| !v.is_empty()); } p = d.nodes[q].parent; } None };
        let image = || d.descendants(n).into_iter().find(|&c| d.tag(c) == Some("img")).and_then(|i| d.attr(i, "alt")).map(|a| collapse(a, LABEL_MAX)).filter(|v| !v.is_empty());
        own.or_else(|| attr("aria-label"))
            .or_else(|| d.attr(n, "id").and_then(|id| self.labels.get(id).cloned()))
            .or_else(wrapped)
            .or_else(|| attr("placeholder"))
            .or_else(|| attr("title"))
            .or_else(image)
            .or_else(|| attr("name"))
            .unwrap_or_default()
    }
    fn element(&mut self, n: NodeId, kind: Control) {
        let d = self.dom;
        self.out.elements.push(Element { node: n, tag: String::from(d.tag(n).unwrap_or("")), kind });
        let k = self.out.elements.len();
        let label = quoted(&self.label(n, kind));
        let ty = input_type(d, n);
        let mark = match kind {
            Control::Link => alloc::format!("[{k} link \"{label}\"]"),
            Control::Button => alloc::format!("[{k} button \"{label}\"]"),
            Control::Password => alloc::format!("[{k} password field \"{label}\"]"),
            Control::Text => {
                let what = if d.tag(n) == Some("textarea") { "textarea" } else { "input" };
                let ty = if what == "input" && ty != "text" { alloc::format!(" type={ty}") } else { String::new() };
                if self.hidden.contains(&n) { return self.mark(alloc::format!("[{k} {what}{ty} \"{label}\" value hidden: the person typed it]")); }
                alloc::format!("[{k} {what}{ty} \"{label}\" value=\"{}\"]", quoted(&collapse(&d.control_value(n), VALUE_MAX)))
            }
            Control::Check => alloc::format!("[{k} {ty} \"{label}\" {}]", if d.attr(n, "checked").is_some() { "checked" } else { "unchecked" }),
            Control::Select => {
                let options: Vec<NodeId> = d.descendants(n).into_iter().filter(|&o| d.tag(o) == Some("option")).collect();
                let chosen = options.iter().copied().find(|&o| d.attr(o, "selected").is_some()).or(options.first().copied());
                let text = |o: NodeId| quoted(&collapse(&d.text_content(o), 40));
                let mut list: Vec<String> = options.iter().take(12).map(|&o| text(o)).collect();
                if options.len() > 12 { list.push(alloc::format!("… {} more", options.len() - 12)); }
                alloc::format!("[{k} select \"{label}\" value=\"{}\" options: {}]", chosen.map(text).unwrap_or_default(), list.join(" | "))
            }
            Control::File => alloc::format!("[{k} file picker \"{label}\" (the person's to use)]"),
            Control::Other => alloc::format!("[{k} input type={ty} \"{label}\"]"),
        };
        self.mark(mark);
    }
    fn mark(&mut self, mark: String) {
        let last = self.out.text.chars().last();
        if last.is_some_and(|c| c != '\n' && c != ' ') { self.out.text.push(' '); }
        self.out.text.push_str(&mark);
    }
    fn walk(&mut self, n: NodeId) {
        if self.full() { return; }
        let d = self.dom;
        match &d.nodes[n].kind {
            Kind::Text(t) => { let t = t.clone(); self.words(&t) }
            Kind::Document => for c in d.nodes[n].children.clone() { self.walk(c) },
            Kind::Element { tag, .. } => {
                let tag = tag.as_str();
                if tag == "br" { return self.line(); }
                if SKIP.contains(&tag) || !self.shown(n) { return; }
                if tag == "iframe" { return self.words(" [frame] "); }
                if tag == "img" {
                    if let Some(alt) = d.attr(n, "alt").map(|a| collapse(a, LABEL_MAX)).filter(|a| !a.is_empty()) { self.words(&alloc::format!(" [image \"{}\"] ", quoted(&alt))); }
                    return;
                }
                let block = BLOCK.contains(&tag);
                if block { self.line(); }
                if let Some(h) = tag.strip_prefix('h').and_then(|l| l.parse::<usize>().ok()).filter(|l| (1..=6).contains(l)) {
                    for _ in 0..h { self.out.text.push('#'); }
                    self.out.text.push(' ');
                }
                if let Some(kind) = control(d, n) {
                    self.element(n, kind);
                    // A big clickable box (a card, a row) still has its text read.
                    let inner = matches!(kind, Control::Button) && d.tag(n) != Some("button") && d.text_content(n).len() > 200;
                    if !inner { if block { self.line(); } return; }
                }
                for c in d.nodes[n].children.clone() { self.walk(c); }
                if block { self.line(); }
            }
        }
    }
}

/// The page under `dom`, laid out in `boxes` (`Page::boxes`), cut after about
/// `max_chars` characters.
pub fn snapshot(dom: &Dom, boxes: &[Option<[i32; 4]>], max_chars: usize) -> Snapshot { snapshot_hiding(dom, boxes, max_chars, &[]) }

/// [`snapshot`], with the values of the text fields `hidden` left out (what the person
/// typed during a handoff).
pub fn snapshot_hiding(dom: &Dom, boxes: &[Option<[i32; 4]>], max_chars: usize, hidden: &[NodeId]) -> Snapshot {
    let mut labels = BTreeMap::new();
    for n in dom.descendants(Dom::ROOT) {
        if dom.tag(n) == Some("label") {
            if let Some(f) = dom.attr(n, "for") { labels.insert(String::from(f), collapse(&dom.text_content(n), LABEL_MAX)); }
        }
    }
    let mut w = Walk { dom, boxes, labels, max: max_chars, hidden, out: Snapshot::default() };
    w.walk(Dom::ROOT);
    while w.out.text.ends_with(['\n', ' ']) { w.out.text.pop(); }
    w.out
}

/// Whether element number `k` of an earlier snapshot still names the same element:
/// it exists, has the same tag and is still laid out.
pub fn still(dom: &Dom, boxes: &[Option<[i32; 4]>], e: &Element) -> bool {
    e.node < dom.nodes.len() && dom.tag(e.node) == Some(e.tag.as_str()) && (boxes.is_empty() || boxes.get(e.node).is_some_and(|b| b.is_some()))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn snap(html: &str) -> Snapshot { snapshot(&sex_html::parse::parse(html), &[], 10_000) }

    #[test]
    fn numbers_controls_in_reading_order() {
        let s = snap(r#"<html><head><title>T</title><script>var x</script></head><body>
            <h1>Welcome</h1><p>Hello <b>there</b>, friend.</p>
            <a href="/in">Sign in</a>
            <form><label for="e">Email</label><input id="e" type="email" value="a@b.c">
            <input type="password" name="pw" value="hunter2" placeholder="Password">
            <input type="hidden" name="csrf" value="zzz">
            <label><input type="checkbox" checked> Remember me</label>
            <select name="lang"><option>English</option><option selected>Deutsch</option></select>
            <button>Next</button></form></body></html>"#);
        assert_eq!(s.elements.len(), 6, "{}", s.text);
        assert!(s.text.starts_with("# Welcome\nHello there, friend.\n[1 link \"Sign in\"]"), "{}", s.text);
        assert!(s.text.contains("[2 input type=email \"Email\" value=\"a@b.c\"]"), "{}", s.text);
        assert!(s.text.contains("[3 password field \"Password\"]"), "{}", s.text);
        assert!(s.text.contains("[4 checkbox \"Remember me\" checked]"), "{}", s.text);
        assert!(s.text.contains("[5 select \"lang\" value=\"Deutsch\" options: English | Deutsch]"), "{}", s.text);
        assert!(s.text.contains("[6 button \"Next\"]"), "{}", s.text);
        assert!(!s.text.contains("hunter2") && !s.text.contains("zzz") && !s.text.contains("var x"));
        assert_eq!(s.elements[2].kind, Control::Password);
    }
    #[test]
    fn hidden_and_unlaid_elements_are_left_out() {
        let dom = sex_html::parse::parse("<body><p>seen</p><p hidden>not</p><div>gone</div></body>");
        // Lay out only the first paragraph's ancestors and text.
        let mut boxes = alloc::vec![Some([0, 0, 10, 10]); dom.nodes.len()];
        let gone = dom.descendants(Dom::ROOT).into_iter().find(|&n| dom.tag(n) == Some("div")).unwrap();
        boxes[gone] = None;
        let s = snapshot(&dom, &boxes, 1000);
        assert_eq!(s.text, "seen");
    }
    #[test]
    fn hides_what_the_person_typed() {
        let mut dom = sex_html::parse::parse(r#"<input id=c aria-label="Code"><input id=n aria-label="Name" value="Ann">"#);
        let code = dom.by_id(Dom::ROOT, "c").unwrap();
        dom.values.insert(code, String::from("482913"));
        let s = snapshot_hiding(&dom, &[], 1000, &[code]);
        assert!(s.text.contains("[1 input \"Code\" value hidden: the person typed it]") && !s.text.contains("482913"), "{}", s.text);
        assert!(s.text.contains("value=\"Ann\""));
    }
    #[test]
    fn cuts_long_pages() {
        let body: String = (0..500).map(|i| alloc::format!("<p>line {i}</p>")).collect();
        let s = snapshot(&sex_html::parse::parse(&body), &[], 300);
        assert!(s.cut && s.text.len() < 320);
    }
    #[test]
    fn stale_numbers_are_caught() {
        let dom = sex_html::parse::parse("<a href=x>a</a>");
        let s = snapshot(&dom, &[], 100);
        assert!(still(&dom, &[], &s.elements[0]));
        let other = sex_html::parse::parse("<p>x</p><button>b</button>");
        assert!(!still(&other, &[], &s.elements[0]));
    }
    #[test]
    fn images_and_icon_buttons_get_names() {
        let s = snap(r#"<button aria-label="Close"><svg></svg></button><a href="/"><img alt="Home"></a><img alt="A cat">"#);
        assert!(s.text.contains("[1 button \"Close\"]") && s.text.contains("[2 link \"Home\"]") && s.text.contains("[image \"A cat\"]"), "{}", s.text);
    }
}
