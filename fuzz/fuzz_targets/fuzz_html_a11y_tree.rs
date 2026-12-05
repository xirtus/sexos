// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_html::a11y_tree::{
    compute_accessible_description, compute_accessible_name, A11yTree, FocusWalker, LiveRegionDiff,
};
use sex_html::aria_roles::{
    implicit_heading_level, implicit_role, parse_aria_props, parse_explicit_role, resolve_role,
    resolve_role_in_dom, AriaLive, AriaRole, TriState,
};
use sex_html::dom::Dom;
use sex_html::parse::parse;

const MAX_INPUT_LEN: usize = 4096;

const KNOWN_TAGS: &[&str] = &[
    "html", "head", "body", "nav", "main", "header", "footer", "aside", "search", "form",
    "section", "article", "h1", "h2", "h3", "h4", "h5", "h6", "button", "summary", "a", "area",
    "input", "textarea", "select", "option", "optgroup", "fieldset", "legend", "details", "dialog",
    "progress", "meter", "output", "img", "svg", "figure", "figcaption", "table", "thead", "tbody",
    "tfoot", "tr", "td", "th", "caption", "ul", "ol", "menu", "li", "dt", "dd", "blockquote", "hr",
    "p", "code", "strong", "em", "del", "ins", "sub", "sup", "time", "math", "div", "span",
    "label", "script", "style", "template",
];

const KNOWN_ATTRS: &[&str] = &[
    "role",
    "id",
    "for",
    "href",
    "type",
    "alt",
    "title",
    "placeholder",
    "value",
    "min",
    "max",
    "size",
    "scope",
    "tabindex",
    "disabled",
    "required",
    "checked",
    "selected",
    "multiple",
    "list",
    "hidden",
    "aria-label",
    "aria-labelledby",
    "aria-describedby",
    "aria-hidden",
    "aria-expanded",
    "aria-checked",
    "aria-pressed",
    "aria-selected",
    "aria-disabled",
    "aria-required",
    "aria-invalid",
    "aria-modal",
    "aria-live",
    "aria-atomic",
    "aria-level",
    "aria-valuenow",
    "aria-valuemin",
    "aria-valuemax",
    "aria-valuetext",
    "aria-current",
];

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_utf8_lossy(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len + 1);
        let avail = self.data.len().saturating_sub(self.pos);
        let take = len.min(avail);
        let slice = &self.data[self.pos..self.pos + take];
        self.pos += take;
        String::from_utf8_lossy(slice).into_owned()
    }
}

fn exercise_tree(tree: &A11yTree, dom: &Dom, cur: &mut ByteCursor<'_>) {
    let _ = tree.root();
    let _ = tree.landmarks();
    let _ = tree.to_text_summary();
    let _ = tree.to_json();

    let node_limit = tree.nodes.len().min(64);
    for id in 0..node_limit {
        let _ = tree.get(id);
        let _ = tree.subtree_text(id);
    }
    let _ = tree.get(tree.nodes.len().saturating_add(1));

    let dom_limit = dom.nodes.len().min(64);
    for dom_id in 0..dom_limit {
        let _ = tree.find_by_dom_id(dom_id);
        let role = resolve_role_in_dom(dom, dom_id);
        let _ = role.as_str();
        let _ = role.is_landmark();
        let _ = role.is_presentational();
        let _ = role.is_widget();
        let _ = role.implicit_live();
        let _ = role.supports_name_from_content();
        let _ = compute_accessible_name(dom, dom_id);
        let _ = compute_accessible_description(dom, dom_id);
    }
    // Out-of-bounds DOM IDs must not panic.
    let _ = compute_accessible_name(dom, dom.nodes.len().saturating_add(5));
    let _ = compute_accessible_description(dom, dom.nodes.len().saturating_add(5));

    // Exercise FocusWalker.
    let mut walker = FocusWalker::new(tree);
    let _ = walker.order();
    let _ = walker.len();
    let _ = walker.is_empty();
    let _ = walker.current();

    let steps = (cur.next_u8() as usize % 24) + 1;
    for _ in 0..steps {
        match cur.next_u8() % 6 {
            0 => {
                let _ = walker.next();
            }
            1 => {
                let _ = walker.prev();
            }
            2 => {
                let _ = walker.next_wrapping();
            }
            3 => {
                let _ = walker.prev_wrapping();
            }
            4 => {
                let target = cur.next_u8() as usize;
                let _ = walker.focus(target);
            }
            _ => {
                walker.reset();
            }
        }
        let _ = walker.current();
    }
}

fn fuzz_aria_roles_direct(data: &[u8]) {
    let raw = String::from_utf8_lossy(data);
    let _ = AriaRole::from_token(&raw);
    let _ = parse_explicit_role(&raw);
    let _ = TriState::parse(&raw);
    let _ = AriaLive::parse(&raw);
    let _ = implicit_heading_level(&raw);

    for tok in raw.split_ascii_whitespace().take(32) {
        if let Some(role) = AriaRole::from_token(tok) {
            let _ = role.as_str();
            let _ = role.is_landmark();
            let _ = role.is_presentational();
            let _ = role.is_widget();
            let _ = role.implicit_live();
            let _ = role.supports_name_from_content();
        }
        if let Some(ts) = TriState::parse(tok) {
            let _ = ts.as_str();
        }
        if let Some(live) = AriaLive::parse(tok) {
            let _ = live.as_str();
            let _ = live.is_live();
        }
    }

    let mut cur = ByteCursor::new(data);
    let iterations = (cur.next_u8() as usize % 16) + 1;
    for _ in 0..iterations {
        let tag = if cur.next_bool() {
            KNOWN_TAGS[(cur.next_u8() as usize) % KNOWN_TAGS.len()].to_string()
        } else {
            cur.next_utf8_lossy(16)
        };
        let attr_count = cur.next_u8() as usize % 12;
        let mut attrs = Vec::with_capacity(attr_count);
        for _ in 0..attr_count {
            let k = if cur.next_bool() {
                KNOWN_ATTRS[(cur.next_u8() as usize) % KNOWN_ATTRS.len()].to_string()
            } else {
                cur.next_utf8_lossy(16)
            };
            let v = cur.next_utf8_lossy(24);
            attrs.push((k, v));
        }
        let _ = implicit_heading_level(&tag);
        let imp = implicit_role(&tag, &attrs);
        let eff = resolve_role(&tag, &attrs);
        let _ = parse_aria_props(&tag, &attrs, imp);
        let _ = parse_aria_props(&tag, &attrs, eff);
    }
}

fn fuzz_raw_html_a11y(data: &[u8]) {
    let html = String::from_utf8_lossy(data);
    let dom = parse(&html);
    let mut cur = ByteCursor::new(data);

    // Without computed styles.
    let tree_unstyled = A11yTree::build_from_nodes(&dom, None);
    exercise_tree(&tree_unstyled, &dom, &mut cur);

    // With computed styles (also covers display:none / visibility:hidden pruning).
    let computed = sex_html::styles(&dom, &[], 1280, 720);
    let tree_styled = A11yTree::build_from_nodes(&dom, Some(&computed));
    exercise_tree(&tree_styled, &dom, &mut cur);

    // Convenience entry point.
    let tree_direct = A11yTree::from_html(&html);
    let _ = tree_direct.to_json();
    let _ = tree_direct.to_text_summary();
}

fn fuzz_live_region_diff(data: &[u8]) {
    let half = data.len() / 2;
    let html_old = String::from_utf8_lossy(&data[..half]);
    let html_new = String::from_utf8_lossy(&data[half..]);

    let old_tree = A11yTree::from_html(&html_old);
    let new_tree = A11yTree::from_html(&html_new);

    let mut diff = LiveRegionDiff::diff(&old_tree, &new_tree);
    let _ = diff.announcements();
    let _ = diff.len();
    let _ = diff.is_empty();
    let _ = diff.pop_next();
    let _ = diff.drain();

    // Also diff a structured live-region mutation driven by fuzz bytes.
    let mut cur = ByteCursor::new(data);
    let polite_old = cur.next_utf8_lossy(24);
    let polite_suffix = cur.next_utf8_lossy(24);
    let alert_new = cur.next_utf8_lossy(24);
    let atomic_attr = if cur.next_bool() { "true" } else { "false" };

    let doc_a = format!(
        "<html><head><title>Live A</title></head><body>\
         <div id=\"s\" role=\"status\" aria-atomic=\"{}\">{}</div>\
         <div id=\"a\" role=\"alert\"></div>\
         </body></html>",
        atomic_attr, polite_old
    );
    let doc_b = format!(
        "<html><head><title>Live B</title></head><body>\
         <div id=\"s\" role=\"status\" aria-atomic=\"{}\">{} {}</div>\
         <div id=\"a\" role=\"alert\">{}</div>\
         </body></html>",
        atomic_attr, polite_old, polite_suffix, alert_new
    );

    let tree_a = A11yTree::from_html(&doc_a);
    let tree_b = A11yTree::from_html(&doc_b);
    let mut structured_diff = LiveRegionDiff::diff(&tree_a, &tree_b);
    while structured_diff.pop_next().is_some() {}
    let _ = structured_diff.is_empty();
}

fn fuzz_structured_accname_and_focus(data: &[u8]) {
    let mut cur = ByteCursor::new(data);
    let title = cur.next_utf8_lossy(20);
    let label_txt = cur.next_utf8_lossy(20);
    let btn_txt = cur.next_utf8_lossy(20);
    let tab1 = (cur.next_u8() as i8) as i32;
    let tab2 = (cur.next_u8() as i8) as i32;
    let role_override = cur.next_utf8_lossy(20);
    let val_now = cur.next_utf8_lossy(12);

    // Exercise cycles in aria-labelledby, native labels, fieldset/legend, figure/figcaption,
    // table/caption, hidden/aria-hidden, presentational roles, and tabindex ordering.
    let html = format!(
        "<!doctype html><html><head><title>{title}</title>\
         <style>.hide{{display:none}}.invis{{visibility:hidden}}</style></head><body>\
         <header><nav aria-label=\"Main\"><a href=\"#home\" tabindex=\"{tab1}\">Home</a></nav></header>\
         <main>\
           <article><header><h1>Heading</h1></header>\
             <div id=\"c1\" aria-labelledby=\"c2\">A</div>\
             <div id=\"c2\" aria-labelledby=\"c1\">B</div>\
             <label for=\"inp1\">{label_txt}</label>\
             <input id=\"inp1\" type=\"text\" placeholder=\"ph\" aria-describedby=\"c1\" tabindex=\"{tab2}\">\
             <label>Wrap <input type=\"checkbox\" checked></label>\
             <button role=\"{role_override}\" aria-expanded=\"true\" aria-pressed=\"mixed\">{btn_txt}</button>\
             <div role=\"slider\" aria-valuenow=\"{val_now}\" aria-valuemin=\"0\" aria-valuemax=\"100\" tabindex=\"0\"></div>\
             <fieldset><legend>Group</legend><input type=\"submit\" value=\"Go\"></fieldset>\
             <figure><img src=\"x.png\" alt=\"\"><figcaption>Fig</figcaption></figure>\
             <table><caption>Data</caption><tr><th scope=\"row\">R</th><td>1</td></tr></table>\
             <div role=\"presentation\"><button disabled>Disabled</button></div>\
             <div class=\"hide\"><button>HiddenCSS</button></div>\
             <div aria-hidden=\"true\"><button>HiddenAria</button></div>\
           </article>\
         </main>\
         <footer><p>Foot</p></footer></body></html>"
    );

    let dom = parse(&html);
    let computed = sex_html::styles(&dom, &[], 1280, 720);
    let tree = A11yTree::build_from_nodes(&dom, Some(&computed));
    exercise_tree(&tree, &dom, &mut cur);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }
    let capped = if data.len() > MAX_INPUT_LEN {
        &data[..MAX_INPUT_LEN]
    } else {
        data
    };
    let mode = capped[0] % 5;
    let body = &capped[1..];

    match mode {
        0 => fuzz_aria_roles_direct(body),
        1 => fuzz_raw_html_a11y(body),
        2 => fuzz_live_region_diff(body),
        3 => fuzz_structured_accname_and_focus(body),
        _ => {
            fuzz_aria_roles_direct(body);
            fuzz_raw_html_a11y(body);
            fuzz_live_region_diff(body);
            fuzz_structured_accname_and_focus(body);
        }
    }
});
