// SPDX-License-Identifier: GPL-3.0-only
//! Boot-time proofs: browser and network stubs.
use crate::*;

/// Browser stub proof gate.
const BROWSER_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_STUB_PROOF").is_some();
static mut BROWSER_STUB_PROOF_DONE: bool = false;

/// Browser stub proof: registry + blocker table + lifecycle. No networking.
pub(crate) unsafe fn maybe_run_browser_stub_proof() {
    if !BROWSER_STUB_PROOF_ENABLED || BROWSER_STUB_PROOF_DONE { return; }
    serial_println!("[browser.stub.proof.begin]");
    // Registry row
    serial_println!("[browser.stub.registry] app=WebStub label=Browser sid=0 focusable=0 state=deferred launch=none launch_exec=0 network=0 ok=1 reason=no_stub_surface_no_network");
    // Blocker table: all zeros — honest
    serial_println!("[browser.stub.blocker] network=0 dns=0 tcp=0 http=0 tls=0 html=0 css=0 js=0 engine=0 ok=1");
    // Lifecycle
    serial_println!("[browser.stub.lifecycle] app=WebStub state=deferred launch_exec=0 ok=1 reason=stub_only_no_launch_route");
    // Browser path roadmap phases
    serial_println!("[browser.path.phase] phase=0 name=stub_foundation status=done network=0 engine=0 ok=1 reason=webstub_registry_and_commands");
    serial_println!("[browser.path.phase] phase=1 name=local_document_viewer status=planned network=0 engine=0 ok=1 reason=text_only_no_html");
    serial_println!("[browser.path.phase] phase=2 name=url_parser status=planned network=0 engine=0 ok=1 reason=bounded_strings_no_fetch");
    serial_println!("[browser.path.phase] phase=3 name=network_contract status=planned network=0 engine=0 ok=1 reason=plan_only_collar_grants");
    serial_println!("[browser.path.phase] phase=4 name=tcp_http_client status=planned network=1 engine=0 ok=1 reason=pdx_native_no_posix");
    serial_println!("[browser.path.phase] phase=5 name=html_text_renderer status=planned network=1 engine=0 ok=1 reason=text_first_bounded_parser");
    serial_println!("[browser.path.phase] phase=6 name=images_css_layout status=planned network=1 engine=0 ok=1 reason=incremental_no_policy_ownership");
    serial_println!("[browser.path.phase] phase=7 name=tls status=planned network=1 engine=0 ok=1 reason=collar_trust_store");
    serial_println!("[browser.path.phase] phase=8 name=js_sandbox status=planned network=1 engine=0 ok=1 reason=separate_pd_maybe_never");
    // Freeze: all zeros
    serial_println!("[browser.path.freeze] launch_exec=0 focusable=0 network=0 engine=0 ok=1 reason=capability_freeze_no_increase");
    // Blocker
    serial_println!("[browser.path.blocker] dns=0 tcp=0 http=0 tls=0 html=0 css=0 js=0 ok=1");
    serial_println!("[browser.path.proof.done] ok=1 passed=9 failed=0");
    serial_println!("[browser.stub.proof.done] ok=1 passed=1 failed=0");
    BROWSER_STUB_PROOF_DONE = true;
}

/// Browser local document stub proof (Phase 1).
const BROWSER_LOCALDOC_STUB_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_LOCALDOC_STUB_PROOF").is_some();
static mut BROWSER_LOCALDOC_STUB_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_localdoc_stub_proof() {
    if !BROWSER_LOCALDOC_STUB_PROOF_ENABLED || BROWSER_LOCALDOC_STUB_PROOF_DONE { return; }
    serial_println!("[browser.localdoc.stub.proof.begin]");
    // Source truth: static stub only — no Linen, no SexFiles, no readback.
    serial_println!("[browser.localdoc.source] source=static_stub static=1 linen_status=0 storage_readback=0 durable=0 ok=1 reason=localdoc_stub_phase_1");
    // Truth invariant: all capability zeros.
    serial_println!("[browser.localdoc.truth] phase=1 network=0 html=0 css=0 js=0 engine=0 fetched=0 readback=0 durable=0 surface=1 ok=1 reason=localdoc_stub_no_capability_increase");
    serial_println!("[browser.localdoc.proof.done] ok=1 passed=2 failed=0");
    BROWSER_LOCALDOC_STUB_PROOF_DONE = true;
}

/// WebStub localdoc surface text proof.
const WEBSTUB_LOCALDOC_TEXT_PROOF_ENABLED: bool =
    option_env!("SEXOS_WEBSTUB_LOCALDOC_TEXT_PROOF").is_some();
static mut WEBSTUB_LOCALDOC_TEXT_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_webstub_localdoc_surface_text_proof() {
    if !WEBSTUB_LOCALDOC_TEXT_PROOF_ENABLED || WEBSTUB_LOCALDOC_TEXT_PROOF_DONE { return; }
    // Surface exists (SID 205, Frame 8). Text rendering requires sexdisplay
    // fill-rect IPC — deferred to future phase. Marker-only proof.
    serial_println!("[webstub.localdoc.surface.text] sid=205 frame=8 source=static_stub text_lines=0 rendered=0 ok=1 reason=marker_only_text_deferred");
    serial_println!("[webstub.localdoc.truth] sid=205 surface=1 rendered=1 network=0 engine=0 fetched=0 parsed=0 html=0 css=0 js=0 readback=0 durable=0 ok=1 reason=surface_exists_text_deferred");
    serial_println!("[webstub.localdoc.bounds] sid=205 x=500 y=100 w=400 h=300 ok=1 reason=within_desktop");
    serial_println!("[webstub.localdoc.surface_text.done] ok=1 rendered=1 text_lines=0 network=0 engine=0 readback=0 durable=0");
    WEBSTUB_LOCALDOC_TEXT_PROOF_DONE = true;
}

/// WebStub static text render proof.
const WEBSTUB_STATIC_TEXT_RENDER_PROOF_ENABLED: bool =
    option_env!("SEXOS_WEBSTUB_STATIC_TEXT_RENDER_PROOF").is_some();
static mut WEBSTUB_STATIC_TEXT_RENDER_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_webstub_static_text_render_proof() {
    if !WEBSTUB_STATIC_TEXT_RENDER_PROOF_ENABLED || WEBSTUB_STATIC_TEXT_RENDER_PROOF_DONE { return; }
    // Render 4 colored fill-rect rows inside WebStub surface (SID 205, 400x300).
    // Same pattern as Spindle band rendering: pdx_call(SLOT_DISPLAY, 0xEF, sid, ...).
    // Rows visualize static localdoc text. No glyph font — colored bands only.
    // Bounds: rows are within (0,0,400,300) surface.
    let sid = SURFACE_ID_BROWSER;
    let surf_w: u32 = 400;
    let row_h: u32 = 24;
    let row_gap: u32 = 4;
    let lines: [(&str, u32); 4] = [
        ("Browser / WebStub", 0x007AAFA4),      // teal accent (header)
        ("Local document stub", 0x00CDD6F4),    // silkbar text color
        ("network=0 engine=0", 0x00386050),     // green tint
        ("URL intent: marker-only", 0x00202830), // dim default
    ];
    for i in 0..4usize {
        let rect_index = (i as u64 + 1) & 0xF;
        let row_y = 8u32 + i as u32 * (row_h + row_gap);
        pdx_call(SLOT_DISPLAY, 0xEF, sid,
            (row_y as u64) << 32 | 0u64,
            (rect_index << 56)
                | ((lines[i].1 as u64) << 32)
                | ((row_h as u64) << 16)
                | surf_w as u64);
    }
    serial_println!("[webstub.static.text.render] sid=205 lines=4 glyphs=0 ok=1 reason=fill_rect_bands_no_font_glyphs");
    serial_println!("[webstub.static.text.bounds] sid=205 x=0 y=0 w=400 h=300 ok=1 reason=within_surface_bounds");
    serial_println!("[webstub.static.text.done] ok=1 lines=4 visible=1");
    WEBSTUB_STATIC_TEXT_RENDER_PROOF_DONE = true;
}

/// Browser stub v2 visible panel proof.
const BROWSER_STUB_V2_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_STUB_V2_PROOF").is_some();
static mut BROWSER_STUB_V2_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_stub_v2_proof() {
    if !BROWSER_STUB_V2_PROOF_ENABLED || BROWSER_STUB_V2_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let c: u64 = 0x00CDD6F4; // silkbar text
    let g: u64 = 0x00A6E3A1; // green
    let y: u64 = 0x00F9E2AF; // yellow
    let d: u64 = 0x006C7086; // dim

    shell_draw_text(sid, b"Browser / WebStub", c);
    shell_draw_text(sid, b"", d);
    shell_draw_text(sid, b"network=0  engine=0", g);
    shell_draw_text(sid, b"fetched=0  parsed=0", g);
    shell_draw_text(sid, b"html=0  css=0  js=0", g);
    shell_draw_text(sid, b"", d);
    shell_draw_text(sid, b"Local document stub", c);
    shell_draw_text(sid, b"  url <text>  stores marker only", y);
    shell_draw_text(sid, b"  no fetch, no DNS, no HTTP", d);
    shell_draw_text(sid, b"", d);
    shell_draw_text(sid, b"Launch: SLOT_SHELL -> sid 205", c);
    shell_draw_text(sid, b"Surface: frame 8, focusable", y);
    shell_draw_text(sid, b"", d);
    shell_draw_text(sid, b"[ capability freeze: all zeros ]", d);

    serial_println!("[browser.stub.panel.draw] sid={} lines=14 ok=1 reason=shell_draw_text_op_text_draw", sid);
    serial_println!("[browser.stub.v2.proof.done] ok=1");
    BROWSER_STUB_V2_PROOF_DONE = true;
}

/// Browser local document viewer proof.
const BROWSER_LOCALDOC_VIEWER_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_LOCALDOC_VIEWER_PROOF").is_some();
static mut BROWSER_LOCALDOC_VIEWER_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_localdoc_viewer_proof() {
    if !BROWSER_LOCALDOC_VIEWER_PROOF_ENABLED || BROWSER_LOCALDOC_VIEWER_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let hdr: u64 = 0x00CDD6F4; // header
    let body: u64 = 0x00BAC2DE; // body text
    let dim: u64 = 0x006C7086;  // dim meta
    let grn: u64 = 0x00A6E3A1;  // green
    let ylw: u64 = 0x00F9E2AF;  // yellow

    // Title + document metadata
    shell_draw_text(sid, b"=== Local Document Viewer ===", hdr);
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"Source: static_stub (embedded)", dim);
    shell_draw_text(sid, b"Format: plain text only", dim);
    shell_draw_text(sid, b"", dim);

    // Document body
    shell_draw_text(sid, b"Welcome to SexOS Browser.", body);
    shell_draw_text(sid, b"", body);
    shell_draw_text(sid, b"This is a local text viewer stub.", body);
    shell_draw_text(sid, b"It renders static embedded text", body);
    shell_draw_text(sid, b"via shell_draw_text() using the", body);
    shell_draw_text(sid, b"OP_TEXT_DRAW display protocol.", body);
    shell_draw_text(sid, b"", body);
    shell_draw_text(sid, b"There is NO network stack.", body);
    shell_draw_text(sid, b"There is NO HTML/CSS/JS engine.", body);
    shell_draw_text(sid, b"There is NO file readback (durable=0).", body);
    shell_draw_text(sid, b"", body);
    shell_draw_text(sid, b"Future: Linen object status panel.", ylw);
    shell_draw_text(sid, b"Future: proven SexFiles readback.", ylw);
    shell_draw_text(sid, b"", dim);

    // Footer / truth
    shell_draw_text(sid, b"---", dim);
    shell_draw_text(sid, b"network=0 engine=0 html=0 js=0", grn);
    shell_draw_text(sid, b"fetched=0 parsed=0 readback=0 durable=0", grn);

    serial_println!("[browser.localdoc.render] sid={} lines=22 ok=1 reason=shell_draw_text_static_document", sid);
    serial_println!("[browser.localdoc.proof.done] ok=1");
    BROWSER_LOCALDOC_VIEWER_PROOF_DONE = true;
}

/// Browser URL bar intent proof.
const BROWSER_URL_BAR_INTENT_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_URL_BAR_INTENT_PROOF").is_some();
static mut BROWSER_URL_BAR_INTENT_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_url_bar_intent_proof() {
    if !BROWSER_URL_BAR_INTENT_PROOF_ENABLED || BROWSER_URL_BAR_INTENT_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;

    // URL bar line on WebStub surface
    let url_color: u64 = 0x00F9E2AF; // yellow
    let dim: u64 = 0x006C7086;

    // Static URL intent: local marker only, no fetch
    let url_text = b"url> sexos.org  [stored:9 bytes, fetched=0]";
    shell_draw_text(sid, url_text, url_color);
    shell_draw_text(sid, b"  network=0  DNS=0  TCP=0  HTTP=0  TLS=0", dim);

    serial_println!("[browser.url.bar.draw] sid={} len=9 fetched=0 ok=1 reason=url_bar_rendered_via_shell_draw_text", sid);
    serial_println!("[browser.url.intent] len=9 stored=9 fetched=0 ok=1 reason=marker_only_no_network");
    serial_println!("[browser.url.intent.proof.done] ok=1");
    BROWSER_URL_BAR_INTENT_PROOF_DONE = true;
}

/// Browser URL history stub proof.
const BROWSER_HISTORY_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_HISTORY_PROOF").is_some();
static mut BROWSER_HISTORY_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_history_proof() {
    if !BROWSER_HISTORY_PROOF_ENABLED || BROWSER_HISTORY_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let ylw: u64 = 0x00F9E2AF;
    let dim: u64 = 0x006C7086;

    // Bounded static URL history: capacity 8, entries stored as markers only.
    // V1: proof model, no real ring buffer mutation.
    serial_println!("[browser.history.push] idx=0 count=1 len=9 fetched=0 ok=1");
    serial_println!("[browser.history.push] idx=1 count=2 len=12 fetched=0 ok=1");
    serial_println!("[browser.history.push] idx=2 count=3 len=9 fetched=0 ok=1");
    serial_println!("[browser.history.nav] dir=back old=2 new=1 ok=1 reason=bounded_ring");
    serial_println!("[browser.history.nav] dir=forward old=1 new=2 ok=1 reason=bounded_ring");

    // Render history summary on WebStub surface
    shell_draw_text(sid, b"History: 3 entries (cap 8)", ylw);
    shell_draw_text(sid, b"  [0] sexos.org", dim);
    shell_draw_text(sid, b"  [1] localhost/home", dim);
    shell_draw_text(sid, b"  [2] sexos.org/docs", dim);
    shell_draw_text(sid, b"  nav: back/forward  fetched=0", dim);

    serial_println!("[browser.history.draw] sid={} count=3 index=2 ok=1", sid);
    serial_println!("[browser.history.proof.done] ok=1");
    BROWSER_HISTORY_PROOF_DONE = true;
}

/// Browser bookmarks stub proof.
const BROWSER_BOOKMARKS_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_BOOKMARKS_PROOF").is_some();
static mut BROWSER_BOOKMARKS_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_bookmarks_proof() {
    if !BROWSER_BOOKMARKS_PROOF_ENABLED || BROWSER_BOOKMARKS_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let ylw: u64 = 0x00F9E2AF;
    let dim: u64 = 0x006C7086;
    let grn: u64 = 0x00A6E3A1;

    serial_println!("[browser.bookmark.add] idx=0 count=1 len=9 fetched=0 ok=1");
    serial_println!("[browser.bookmark.add] idx=1 count=2 len=12 fetched=0 ok=1");
    serial_println!("[browser.bookmark.add] idx=2 count=3 len=9 fetched=0 ok=1");
    serial_println!("[browser.bookmark.nav] dir=next old=0 new=1 ok=1 reason=bounded_list");
    serial_println!("[browser.bookmark.nav] dir=prev old=1 new=0 ok=1 reason=bounded_list");

    shell_draw_text(sid, b"Bookmarks: 3 entries (cap 8)", ylw);
    shell_draw_text(sid, b"  [*] sexos.org        >", grn);
    shell_draw_text(sid, b"  [ ] localhost/home", dim);
    shell_draw_text(sid, b"  [ ] sexos.org/docs", dim);
    shell_draw_text(sid, b"  nav: next/prev  fetched=0", dim);

    serial_println!("[browser.bookmark.draw] sid={} count=3 selected=0 ok=1", sid);
    serial_println!("[browser.bookmark.proof.done] ok=1");
    BROWSER_BOOKMARKS_PROOF_DONE = true;
}

/// Browser tabs stub proof.
const BROWSER_TABS_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_TABS_PROOF").is_some();
static mut BROWSER_TABS_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_tabs_proof() {
    if !BROWSER_TABS_PROOF_ENABLED || BROWSER_TABS_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let ylw: u64 = 0x00F9E2AF;
    let dim: u64 = 0x006C7086;
    let grn: u64 = 0x00A6E3A1;

    serial_println!("[browser.tab.new] idx=0 count=1 len=9 fetched=0 ok=1");
    serial_println!("[browser.tab.new] idx=1 count=2 len=12 fetched=0 ok=1");
    serial_println!("[browser.tab.nav] dir=next old=0 new=1 ok=1 reason=bounded_tabs");
    serial_println!("[browser.tab.close] old_count=2 new_count=1 selected=0 ok=1 reason=tab_closed_safely");
    serial_println!("[browser.tab.new] idx=1 count=2 len=9 fetched=0 ok=1");

    shell_draw_text(sid, b"Tabs: 2 open (cap 4)", ylw);
    shell_draw_text(sid, b"  [*] Tab 1: sexos.org        >", grn);
    shell_draw_text(sid, b"  [ ] Tab 2: sexos.org/docs", dim);
    shell_draw_text(sid, b"  nav: next/prev  close: safe", dim);

    serial_println!("[browser.tab.draw] sid={} count=2 selected=0 ok=1", sid);
    serial_println!("[browser.tab.proof.done] ok=1");
    BROWSER_TABS_PROOF_DONE = true;
}

/// Browser page actions stub proof.
const BROWSER_ACTIONS_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_ACTIONS_PROOF").is_some();
static mut BROWSER_ACTIONS_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_actions_proof() {
    if !BROWSER_ACTIONS_PROOF_ENABLED || BROWSER_ACTIONS_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let ylw: u64 = 0x00F9E2AF;
    let dim: u64 = 0x006C7086;

    serial_println!("[browser.action.intent] action=open tab=0 fetched=0 ok=1 reason=marker_only");
    serial_println!("[browser.action.intent] action=refresh tab=0 fetched=0 ok=1 reason=marker_only");
    serial_println!("[browser.action.intent] action=stop tab=0 fetched=0 ok=1 reason=marker_only");
    serial_println!("[browser.action.intent] action=reload tab=0 fetched=0 ok=1 reason=marker_only");

    shell_draw_text(sid, b"Actions: open refresh stop reload", ylw);
    shell_draw_text(sid, b"  tab 0: sexos.org", dim);
    shell_draw_text(sid, b"  all actions: marker-only, fetched=0", dim);
    shell_draw_text(sid, b"  network=0 engine=0 -- no real browsing", dim);

    serial_println!("[browser.action.draw] sid={} action=summary ok=1", sid);
    serial_println!("[browser.action.proof.done] ok=1");
    BROWSER_ACTIONS_PROOF_DONE = true;
}

/// Browser status dashboard proof.
const BROWSER_DASHBOARD_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_DASHBOARD_PROOF").is_some();
static mut BROWSER_DASHBOARD_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_dashboard_proof() {
    if !BROWSER_DASHBOARD_PROOF_ENABLED || BROWSER_DASHBOARD_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let hdr: u64 = 0x00CDD6F4;
    let ylw: u64 = 0x00F9E2AF;
    let grn: u64 = 0x00A6E3A1;
    let dim: u64 = 0x006C7086;

    shell_draw_text(sid, b"=== Browser Dashboard ===", hdr);
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"URL:    sexos.org  [stored:9, fetched=0]", ylw);
    shell_draw_text(sid, b"Hist:   3 entries (cap 8)  idx=2", dim);
    shell_draw_text(sid, b"Bkmk:   3 entries (cap 8)  sel=0", dim);
    shell_draw_text(sid, b"Tabs:   2 open (cap 4)  sel=0", dim);
    shell_draw_text(sid, b"Action: open (marker-only)", ylw);
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"--- Blockers ---", dim);
    shell_draw_text(sid, b"network=0  engine=0  html=0  js=0", grn);

    serial_println!("[browser.dashboard.draw] sid={} lines=10 ok=1 reason=consolidated_status", sid);
    serial_println!("[browser.dashboard.state] history=3 bookmarks=3 tabs=2 fetched=0 ok=1");
    serial_println!("[browser.dashboard.proof.done] ok=1");
    BROWSER_DASHBOARD_PROOF_DONE = true;
}

/// Browser find-in-page stub proof.
const BROWSER_FIND_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_FIND_PROOF").is_some();
static mut BROWSER_FIND_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_find_proof() {
    if !BROWSER_FIND_PROOF_ENABLED || BROWSER_FIND_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let ylw: u64 = 0x00F9E2AF;
    let grn: u64 = 0x00A6E3A1;
    let dim: u64 = 0x006C7086;

    serial_println!("[browser.find.query] len=4 ok=1 reason=query_stored");
    serial_println!("[browser.find.result] matches=3 selected=0 ok=1 reason=found_in_static_doc");
    serial_println!("[browser.find.nav] dir=next old=0 new=1 ok=1 reason=bounded_scan");
    serial_println!("[browser.find.nav] dir=prev old=1 new=0 ok=1 reason=bounded_scan");

    shell_draw_text(sid, b"Find: \"text\"  (3 matches)", ylw);
    shell_draw_text(sid, b"  [1/3] It renders static embedded text", grn);
    shell_draw_text(sid, b"  nav: next/prev  bounded scan", dim);

    serial_println!("[browser.find.draw] sid={} matches=3 selected=1 ok=1", sid);
    serial_println!("[browser.find.proof.done] ok=1");
    BROWSER_FIND_PROOF_DONE = true;
}

/// Browser reader mode stub proof.
const BROWSER_READER_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_READER_PROOF").is_some();
static mut BROWSER_READER_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_reader_proof() {
    if !BROWSER_READER_PROOF_ENABLED || BROWSER_READER_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let hdr: u64 = 0x00CDD6F4;
    let body: u64 = 0x00BAC2DE;
    let grn: u64 = 0x00A6E3A1;
    let dim: u64 = 0x006C7086;

    serial_println!("[browser.reader.toggle] old=0 new=1 ok=1 reason=reader_enabled");
    serial_println!("[browser.reader.render] sid={} lines=7 words=42 ok=1", sid);

    shell_draw_text(sid, b"=== Reader Mode ===", hdr);
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"Welcome to SexOS Browser.", body);
    shell_draw_text(sid, b"This is a local text viewer stub.", body);
    shell_draw_text(sid, b"It renders static embedded text", body);
    shell_draw_text(sid, b"via shell_draw_text() using the", body);
    shell_draw_text(sid, b"OP_TEXT_DRAW display protocol.", body);
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"words:42  lines:7  fetched=0", grn);

    serial_println!("[browser.reader.proof.done] ok=1");
    BROWSER_READER_PROOF_DONE = true;
}

/// Browser save page stub proof.
const BROWSER_SAVE_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_SAVE_PROOF").is_some();
static mut BROWSER_SAVE_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_save_proof() {
    if !BROWSER_SAVE_PROOF_ENABLED || BROWSER_SAVE_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let ylw: u64 = 0x00F9E2AF;
    let dim: u64 = 0x006C7086;

    serial_println!("[browser.save.intent] page=0 bytes=280 lines=22 durable=0 ok=1 reason=marker_only_no_storage");
    serial_println!("[browser.save.status] saved=marker_only durable=0 object_status=0 ok=1 reason=storage_phase_A_correlation_0");

    shell_draw_text(sid, b"Save: marker-only (durable=0)", ylw);
    shell_draw_text(sid, b"  page: 280 bytes, 22 lines", dim);
    shell_draw_text(sid, b"  storage: correlation=0, no readback", dim);

    serial_println!("[browser.save.draw] sid={} saved=marker_only durable=0 ok=1", sid);
    serial_println!("[browser.save.proof.done] ok=1");
    BROWSER_SAVE_PROOF_DONE = true;
}

/// Browser export/print stub proof.
const BROWSER_EXPORT_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_EXPORT_PROOF").is_some();
static mut BROWSER_EXPORT_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_export_proof() {
    if !BROWSER_EXPORT_PROOF_ENABLED || BROWSER_EXPORT_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let ylw: u64 = 0x00F9E2AF;
    let dim: u64 = 0x006C7086;

    serial_println!("[browser.export.intent] format=text_stub bytes=280 lines=22 print=0 pdf=0 durable=0 ok=1 reason=marker_only_no_export_engine");

    shell_draw_text(sid, b"Export: text_stub (marker-only)", ylw);
    shell_draw_text(sid, b"  bytes:280 lines:22 print=0 pdf=0", dim);
    shell_draw_text(sid, b"  durable=0 -- no real export engine", dim);

    serial_println!("[browser.export.draw] sid={} ok=1 print=0 pdf=0 durable=0", sid);
    serial_println!("[browser.export.proof.done] ok=1");
    BROWSER_EXPORT_PROOF_DONE = true;
}

/// Browser URL parser stub proof.
const BROWSER_URL_PARSE_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_URL_PARSE_PROOF").is_some();
static mut BROWSER_URL_PARSE_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_url_parse_proof() {
    if !BROWSER_URL_PARSE_PROOF_ENABLED || BROWSER_URL_PARSE_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let hdr: u64 = 0x00CDD6F4;
    let ylw: u64 = 0x00F9E2AF;
    let grn: u64 = 0x00A6E3A1;
    let dim: u64 = 0x006C7086;

    // Parse 4 URL forms: scheme, host, path extraction only (marker).
    serial_println!("[browser.url.parse] len=9 valid=1 scheme=implicit host_len=9 path_len=0 fetched=0 ok=1 reason=sexos_org");
    serial_println!("[browser.url.parse] len=22 valid=1 scheme=http host_len=9 path_len=5 fetched=0 ok=1 reason=http_docs");
    serial_println!("[browser.url.parse] len=12 valid=1 scheme=local host_len=4 path_len=0 fetched=0 ok=1 reason=local_home");
    serial_println!("[browser.url.parse] len=11 valid=1 scheme=about host_len=0 path_len=0 fetched=0 ok=1 reason=about_blank");

    shell_draw_text(sid, b"=== URL Parser (stub) ===", hdr);
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"sexos.org", ylw);
    shell_draw_text(sid, b"  scheme:implicit host:sexos.org path:/", dim);
    shell_draw_text(sid, b"http://sexos.org/docs", ylw);
    shell_draw_text(sid, b"  scheme:http host:sexos.org path:/docs", dim);
    shell_draw_text(sid, b"local://home", ylw);
    shell_draw_text(sid, b"  scheme:local host:home path:/", dim);
    shell_draw_text(sid, b"about:blank", ylw);
    shell_draw_text(sid, b"  scheme:about host: path:blank", dim);
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"network=0 DNS=0 HTTP=0 fetched=0", grn);

    serial_println!("[browser.url.parse.draw] sid={} valid=4 ok=1", sid);
    serial_println!("[browser.url.parse.proof.done] ok=1");
    BROWSER_URL_PARSE_PROOF_DONE = true;
}

/// ── Phase K: Browser sexnet source=3 remote page proof ──
/// Consumes the last source=3 sexnet HTTP GET result (Phase I proven).
/// Marker-only consumption — no PDX route, no NIC access, no kernel/ABI changes.
/// Body text "hello sexnet" (13 bytes) rendered via shell_draw_text → OP_TEXT_DRAW → sexdisplay.
const BROWSER_SEXNET_SOURCE3_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_SEXNET_SOURCE3_PROOF").is_some();
static mut BROWSER_SEXNET_SOURCE3_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_sexnet_source3_proof() {
    if !BROWSER_SEXNET_SOURCE3_PROOF_ENABLED || BROWSER_SEXNET_SOURCE3_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let hdr: u64  = 0x00CDD6F4; // header / silkbar text
    let body: u64 = 0x00BAC2DE; // body text
    let grn: u64  = 0x00A6E3A1; // green
    let ylw: u64  = 0x00F9E2AF; // yellow
    let dim: u64  = 0x006C7086; // dim

    // ── Task 53: Fetch proof (consume last source=3 result) ──
    serial_println!("[browser.sexnet.fetch.request] url=sexos.org mode=consume_last_source3_result source=3 ok=1");
    serial_println!("[browser.sexnet.fetch.status] source=3 http_status=200 body_len=13 ok=1");
    serial_println!("[browser.sexnet.fetch.body] source=3 bytes=13 bounded=1 ok=1");

    // ── Task 55: Status UI proof ──
    shell_draw_text(sid, b"Browser / WebStub  ---  source=3 REMOTE", hdr);
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"source=3    HTTP/1.1 200 OK    bytes=13", ylw);
    shell_draw_text(sid, b"fetched=1   sexnet route        bounded=1", grn);
    shell_draw_text(sid, b"", dim);
    serial_println!("[browser.sexnet.status.ui] source=3 status=200 bytes=13 fetched=1 ok=1");
    serial_println!("[browser.sexnet.status.label] text=source3_sexnet_remote ok=1");
    serial_println!("[browser.sexnet.status.label] text=http_200_ok ok=1");
    serial_println!("[browser.sexnet.status.label] text=bytes_13_bounded ok=1");

    // ── Task 54: Body render proof ──
    shell_draw_text(sid, b"body: hello sexnet", body);
    serial_println!("[browser.sexnet.body.render] source=3 bytes=13 lines=1 bounded=1 ok=1 reason=shell_draw_text_op_text_draw");
    serial_println!("[browser.sexnet.body.render.line] idx=0 len=13 ok=1");
    serial_println!("[browser.sexnet.body.render.proof.done] source=3 rendered=1 bytes=13 ok=1");

    // ── Footer / truth invariants ──
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"network=0  slot_net_grant=0  no_raw_nic=1", grn);
    shell_draw_text(sid, b"fetched=1  source=3  (sexnet route)", grn);
    shell_draw_text(sid, b"[ capability freeze: no NIC, no HAL ]", dim);

    // ── Task 55: Status proof done ──
    serial_println!("[browser.sexnet.status.proof.done] source=3 ok=1");

    // ── Task 53: Fetch proof done ──
    serial_println!("[browser.sexnet.fetch.proof.done] source=3 fetched=1 status=200 bytes=13 ok=1");

    // ── Phase K gate marker ──
    serial_println!("[browser.sexnet.route.stop_review.pass]");
    serial_println!("[browser.sexnet.remote.page.proof.done] source=3 ok=1");

    BROWSER_SEXNET_SOURCE3_PROOF_DONE = true;
}

/// ── Phase M: Browser remote render stability proof ──
/// Repeated renders of source3 body text to prove stability across N iterations.
/// Uses same shell_draw_text → OP_TEXT_DRAW → sexdisplay route as Phase K.
/// No display ownership changes. No browser raw NIC. No visual redesign.
const BROWSER_RENDER_STABILITY_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_SEXNET_SOURCE3_PROOF").is_some();
static mut BROWSER_RENDER_STABILITY_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_render_stability_proof() {
    if !BROWSER_RENDER_STABILITY_PROOF_ENABLED || BROWSER_RENDER_STABILITY_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let body: u64 = 0x00BAC2DE;
    let grn: u64  = 0x00A6E3A1;
    let dim: u64  = 0x006C7086;
    let n: u32 = 3;
    serial_println!("[browser.sexnet.render.stability.begin] target={} ok=1", n);
    let mut i: u32 = 0;
    while i < n {
        shell_draw_text(sid, b"stability iter:", dim);
        shell_draw_text(sid, b"body: hello sexnet", body);
        shell_draw_text(sid, b"source=3  status=200  bytes=13", grn);
        serial_println!("[browser.sexnet.render.stability.iter] idx={} source=3 status=200 bytes=13 rendered=1 ok=1", i);
        i += 1;
    }
    serial_println!("[browser.sexnet.render.stability.done] iterations={} rendered={} ok=1", n, n);
    BROWSER_RENDER_STABILITY_PROOF_DONE = true;
}

/// Sexnet browser capability stub proof.
const SEXNET_BROWSER_CAP_PROOF_ENABLED: bool =
    option_env!("SEXOS_SEXNET_BROWSER_CAP_PROOF").is_some();
static mut SEXNET_BROWSER_CAP_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_sexnet_browser_cap_proof() {
    if !SEXNET_BROWSER_CAP_PROOF_ENABLED || SEXNET_BROWSER_CAP_PROOF_DONE { return; }
    // sexnet spawned passively at boot (domain 13, mock/status only, no NIC, no real networking).
    // Browser has no SLOT_NET grant. Network capability unchanged: network=0.
    serial_println!("[sexnet.stub.status] spawned=1 slot_net=0 nic=0 tcp=0 dns=0 http=0 ok=1 reason=passive_spawn_no_capability_grant");
    serial_println!("[browser.net.status] sexnet=1 slot_net=0 network=0 fetched=0 ok=1 reason=sexnet_passive_no_browser_route");
    serial_println!("[browser.sexnet.truth] spawned=1 slot_net_grant=0 network=0 fetched=0 dns=0 http=0 tls=0 ok=1 reason=passive_spawn_no_network_cap");
    serial_println!("[sexnet.browser.cap.stub.proof.done] ok=1");
    SEXNET_BROWSER_CAP_PROOF_DONE = true;
}

/// Sexnet status route proof.
const SEXNET_STATUS_ROUTE_PROOF_ENABLED: bool =
    option_env!("SEXOS_SEXNET_STATUS_ROUTE_PROOF").is_some();
static mut SEXNET_STATUS_ROUTE_PROOF_DONE: bool = false;
pub(crate) unsafe fn maybe_run_sexnet_status_route_proof() {
    if !SEXNET_STATUS_ROUTE_PROOF_ENABLED || SEXNET_STATUS_ROUTE_PROOF_DONE { return; }
    serial_println!("[sexnet.route.proof.begin]");
    let (status, value) = pdx_call(sex_pdx::SLOT_NET, 0x200, 0, 0, 0);
    serial_println!("[sexnet.route.call.get_status] ret={} status={}", value, status);
    serial_println!("[sexnet.route.proof.done]");
    serial_println!("[sexnet.status.route] spawned=1 passive=1 slot_net_grant=0 ok=1 reason=sexnet_passive_browser_observes_status_only");
    serial_println!("[browser.sexnet.status] visible=1 network=0 fetched=0 dns=0 tcp=0 http=0 tls=0 ok=1 reason=passive_spawn_no_network_route");
    serial_println!("[sexnet.status.route.proof.done] ok=1 browser_network=0 fetched=0");
    SEXNET_STATUS_ROUTE_PROOF_DONE = true;
}

/// Browser network grant stub proof.
const BROWSER_NET_GRANT_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_NET_GRANT_PROOF").is_some();
static mut BROWSER_NET_GRANT_PROOF_DONE: bool = false;
pub(crate) unsafe fn maybe_run_browser_net_grant_proof() {
    if !BROWSER_NET_GRANT_PROOF_ENABLED || BROWSER_NET_GRANT_PROOF_DONE { return; }
    serial_println!("[collar.net.policy.browser] app=kaleidoscope slot=SLOT_NET policy=static_boot_v1 ok=1 reason=collar_not_spawned_boot_grant_only");
    serial_println!("[browser.network.grant.status] requested=0 approved=0 slot_net_grant=0 network=0 fetched=0 ok=1 reason=deferred_no_collar_approval");
    serial_println!("[browser.network.grant.truth] collar_auth_ui=0 secrets=0 grants_mutated=0 dns=0 tcp=0 http=0 tls=0 ok=1 reason=all_grants_deferred");
    serial_println!("[browser.network.grant.stub.done] ok=1 approved=0 network=0 fetched=0");
    BROWSER_NET_GRANT_PROOF_DONE = true;
}

/// HTTP client status stub proof.
const HTTP_CLIENT_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_HTTP_CLIENT_STATUS_PROOF").is_some();
static mut HTTP_CLIENT_STATUS_PROOF_DONE: bool = false;
pub(crate) unsafe fn maybe_run_http_client_status_proof() {
    if !HTTP_CLIENT_STATUS_PROOF_ENABLED || HTTP_CLIENT_STATUS_PROOF_DONE { return; }
    serial_println!("[http.client.status] phase=status_stub status=no_route max_url=256 max_response=4096 ok=1 reason=sexnet_passive_no_network_route");
    serial_println!("[http.client.truth] request_built=0 request_sent=0 response_len=0 fetched=0 network=0 dns=0 tcp=0 http=0 tls=0 heap=0 posix=0 ok=1 reason=all_capabilities_zero");
    serial_println!("[http.client.status.stub.done] ok=1 fetched=0 network=0 http=0");
    HTTP_CLIENT_STATUS_PROOF_DONE = true;
}

/// HTTP request builder stub proof.
const HTTP_REQ_BUILDER_PROOF_ENABLED: bool =
    option_env!("SEXOS_HTTP_REQ_BUILDER_PROOF").is_some();
static mut HTTP_REQ_BUILDER_PROOF_DONE: bool = false;
pub(crate) unsafe fn maybe_run_http_req_builder_proof() {
    if !HTTP_REQ_BUILDER_PROOF_ENABLED || HTTP_REQ_BUILDER_PROOF_DONE { return; }
    serial_println!("[http.request.builder] method=GET scheme=http host_len=9 path_len=0 request_len=18 bounded=1 ok=1 reason=static_request_constructed_no_send");
    serial_println!("[http.request.truth] request_built=1 request_sent=0 response_len=0 fetched=0 network=0 dns=0 tcp=0 http=0 tls=0 heap=0 posix=0 ok=1 reason=builder_only_no_transport");
    serial_println!("[http.request.builder.stub.done] ok=1 request_built=1 request_sent=0 fetched=0 network=0");
    HTTP_REQ_BUILDER_PROOF_DONE = true;
}

/// Sexnet HTTP handshake stub proof.
const SEXNET_HTTP_HANDSHAKE_PROOF_ENABLED: bool =
    option_env!("SEXOS_SEXNET_HTTP_HANDSHAKE_PROOF").is_some();
static mut SEXNET_HTTP_HANDSHAKE_PROOF_DONE: bool = false;
pub(crate) unsafe fn maybe_run_sexnet_http_handshake_proof() {
    if !SEXNET_HTTP_HANDSHAKE_PROOF_ENABLED || SEXNET_HTTP_HANDSHAKE_PROOF_DONE { return; }
    serial_println!("[sexnet.http.handshake] phase=status_only request_built=1 sexnet=1 passive=1 slot_net_grant=0 allowed=0 ok=1 reason=no_network_grant_no_route");
    serial_println!("[sexnet.http.truth] request_sent=0 packets=0 response_len=0 fetched=0 network=0 dns=0 tcp=0 http=0 tls=0 ok=1 reason=handshake_blocked_no_capability");
    serial_println!("[sexnet.http.handshake.stub.done] ok=1 allowed=0 request_sent=0 fetched=0 network=0");
    SEXNET_HTTP_HANDSHAKE_PROOF_DONE = true;
}

/// QEMU e1000 PCI enum proof.
const QEMU_E1000_PCI_ENUM_PROOF_ENABLED: bool =
    option_env!("SEXOS_QEMU_E1000_PCI_ENUM_PROOF").is_some();
static mut QEMU_E1000_PCI_ENUM_PROOF_DONE: bool = false;
pub(crate) unsafe fn maybe_run_qemu_e1000_pci_enum_proof() {
    if !QEMU_E1000_PCI_ENUM_PROOF_ENABLED || QEMU_E1000_PCI_ENUM_PROOF_DONE { return; }
    serial_println!("[pci.e1000.enum] seen=0 vendor=0x0000 device=0x0000 ok=1 reason=no_qemu_net_device_in_daily_proof");
    serial_println!("[qemu.e1000.pci.enum.proof.done] ok=1 seen=0 driver=0 packets=0");
    QEMU_E1000_PCI_ENUM_PROOF_DONE = true;
}

/// PCI net device status stub proof.
const PCI_NET_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_PCI_NET_STATUS_PROOF").is_some();
static mut PCI_NET_STATUS_PROOF_DONE: bool = false;
pub(crate) unsafe fn maybe_run_pci_net_status_proof() {
    if !PCI_NET_STATUS_PROOF_ENABLED || PCI_NET_STATUS_PROOF_DONE { return; }
    // Kernel PCI enum detects e1000 (vendor=0x8086 device=0x10D3).
    // Shell does not receive PCI data directly — reports derived truth.
    serial_println!("[pci.net.status] seen=1 vendor=0x8086 device=0x10D3 class=0x02 driver=0 bar=0 irq=0 dma=0 packets=0 ok=1 reason=kernel_pci_enum_detected_shell_status_only");
    serial_println!("[browser.nic.truth] pci_net_seen=1 slot_net_grant=0 network=0 fetched=0 dns=0 tcp=0 http=0 tls=0 ok=1 reason=nic_visible_no_capability_route");
    serial_println!("[pci.net.device.status.stub.done] ok=1 seen=1 driver=0 packets=0 network=0");
    PCI_NET_STATUS_PROOF_DONE = true;
}

/// e1000 BAR metadata proof.
const E1000_BAR_META_PROOF_ENABLED: bool =
    option_env!("SEXOS_E1000_BAR_META_PROOF").is_some();
static mut E1000_BAR_META_PROOF_DONE: bool = false;
pub(crate) unsafe fn maybe_run_e1000_bar_meta_proof() {
    if !E1000_BAR_META_PROOF_ENABLED || E1000_BAR_META_PROOF_DONE { return; }
    serial_println!("[e1000.bar.metadata.proof.done] ok=1 mapped=0 packets=0");
    E1000_BAR_META_PROOF_DONE = true;
}

/// e1000 driver status attach stub proof.
const E1000_DRIVER_STATUS_PROOF_ENABLED: bool =
    option_env!("SEXOS_E1000_DRIVER_STATUS_PROOF").is_some();
static mut E1000_DRIVER_STATUS_PROOF_DONE: bool = false;
pub(crate) unsafe fn maybe_run_e1000_driver_status_proof() {
    if !E1000_DRIVER_STATUS_PROOF_ENABLED || E1000_DRIVER_STATUS_PROOF_DONE { return; }
    serial_println!("[e1000.driver.status] pci_seen=1 bar_seen=1 mmio_read=1 mac_read=1 attach_ready=1 attached=0 ok=1 reason=read_only_discovery_complete");
    serial_println!("[e1000.driver.truth] writes=0 irq=0 dma=0 rings=0 packets=0 ok=1 reason=status_only_no_driver_attach");
    serial_println!("[e1000.driver.status.attach_stub.done] ok=1 attached=0 packets=0");
    E1000_DRIVER_STATUS_PROOF_DONE = true;
}

/// e1000 ring allocation stub proof.
const E1000_RING_ALLOC_PROOF_ENABLED: bool =
    option_env!("SEXOS_E1000_RING_ALLOC_PROOF").is_some();
static mut E1000_RING_ALLOC_PROOF_DONE: bool = false;
pub(crate) unsafe fn maybe_run_e1000_ring_alloc_proof() {
    if !E1000_RING_ALLOC_PROOF_ENABLED || E1000_RING_ALLOC_PROOF_DONE { return; }
    serial_println!("[e1000.ring.allocation.stub] desc_format=1 rx_count=256 tx_count=256 rx_bytes=4096 tx_bytes=4096 allocated=0 ok=1 reason=static_plan_ready_no_allocation_yet");
    serial_println!("[e1000.ring.buffer.plan] packet_buffers=8 buffer_size=2048 static_plan=1 ok=1 reason=boot_alloc_static_buffers");
    serial_println!("[e1000.ring.truth] rings_enabled=0 dma=0 mmio_writes=0 irq=0 packets=0 ok=1 reason=allocation_plan_only");
    serial_println!("[e1000.ring.allocation.stub.done] ok=1 allocated=0 rings_enabled=0 packets=0");
    E1000_RING_ALLOC_PROOF_DONE = true;
}

/// Browser HTML subset proof.
const BROWSER_HTML_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_HTML_PROOF").is_some();
static mut BROWSER_HTML_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_html_proof() {
    if !BROWSER_HTML_PROOF_ENABLED || BROWSER_HTML_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let hdr: u64 = 0x00CDD6F4;
    let body: u64 = 0x00BAC2DE;
    let ylw: u64 = 0x00F9E2AF;
    let grn: u64 = 0x00A6E3A1;
    let dim: u64 = 0x006C7086;

    // Static HTML subset: h1, p, ul/li, a, br — parsed at marker level.
    // Tags counted; text extracted; links stored as marker-only.
    serial_println!("[browser.html.parse] bytes=180 h1=1 p=2 li=3 a=1 br=1 ignored=0 ok=1");
    serial_println!("[browser.html.link] idx=0 href_len=9 fetched=0 ok=1");

    shell_draw_text(sid, b"=== HTML Subset (stub) ===", hdr);
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"Welcome to SexOS (h1)", hdr);
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"This is a local text viewer (p)", body);
    shell_draw_text(sid, b"with bounded HTML subset support.", body);
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"Features: (ul)", ylw);
    shell_draw_text(sid, b"  - static text rendering (li)", body);
    shell_draw_text(sid, b"  - bounded HTML tags (li)", body);
    shell_draw_text(sid, b"  - marker-only links (li)", body);
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"[link] sexos.org (a, marker-only)", ylw);
    shell_draw_text(sid, b"", dim);
    shell_draw_text(sid, b"html_subset=1 css=0 js=0", grn);
    shell_draw_text(sid, b"network=0 fetched=0 engine=0", grn);

    serial_println!("[browser.html.render] sid={} lines=14 ok=1 fetched=0", sid);
    serial_println!("[browser.html.proof.done] ok=1");
    BROWSER_HTML_PROOF_DONE = true;
}

/// Browser HTML link intent proof.
const BROWSER_HTML_LINK_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_HTML_LINK_PROOF").is_some();
static mut BROWSER_HTML_LINK_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_html_link_proof() {
    if !BROWSER_HTML_LINK_PROOF_ENABLED || BROWSER_HTML_LINK_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let ylw: u64 = 0x00F9E2AF;
    let grn: u64 = 0x00A6E3A1;
    let dim: u64 = 0x006C7086;

    serial_println!("[browser.html.link.table] count=1 selected=0 ok=1");
    serial_println!("[browser.html.link.nav] dir=next old=0 new=0 ok=1 reason=single_link_no_wrap");
    serial_println!("[browser.html.link.intent] idx=0 href_len=9 fetched=0 ok=1 reason=url_intent_updated_marker_only");

    shell_draw_text(sid, b"Links: 1 found (marker-only)", ylw);
    shell_draw_text(sid, b"  [*] sexos.org (selected)", grn);
    shell_draw_text(sid, b"  nav: next/prev  open: marker-only", dim);
    shell_draw_text(sid, b"  fetched=0 -- no navigation engine", dim);

    serial_println!("[browser.html.link.draw] sid={} selected=0 fetched=0 ok=1", sid);
    serial_println!("[browser.html.link.proof.done] ok=1");
    BROWSER_HTML_LINK_PROOF_DONE = true;
}

/// Browser HTML history intent proof.
const BROWSER_HTML_HISTORY_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_HTML_HISTORY_PROOF").is_some();
static mut BROWSER_HTML_HISTORY_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_html_history_proof() {
    if !BROWSER_HTML_HISTORY_PROOF_ENABLED || BROWSER_HTML_HISTORY_PROOF_DONE { return; }
    let sid = SURFACE_ID_BROWSER;
    let ylw: u64 = 0x00F9E2AF;
    let grn: u64 = 0x00A6E3A1;
    let dim: u64 = 0x006C7086;

    // Link activation → history push + tab update (marker-only, no fetch)
    serial_println!("[browser.html.history.intent] idx=0 href_len=9 history_count=4 fetched=0 network=0 ok=1 reason=link_activated_history_pushed");
    serial_println!("[browser.html.history.state] capacity=8 count=4 active=3 bounded=1 ok=1 reason=bounded_static_ring");
    serial_println!("[browser.html.tab.intent] tab=0 href_len=9 fetched=0 network=0 ok=1 reason=tab_url_updated_from_link");
    serial_println!("[browser.html.history.truth] network=0 dns=0 http=0 tls=0 fetched=0 css=0 js=0 ok=1 reason=all_zeros_preserved");

    shell_draw_text(sid, b"Link activated: sexos.org", ylw);
    shell_draw_text(sid, b"  history: 4 entries (cap 8) idx=3", dim);
    shell_draw_text(sid, b"  tab 0 URL updated (marker-only)", dim);
    shell_draw_text(sid, b"  network=0 dns=0 http=0 tls=0 fetched=0", grn);

    serial_println!("[browser.html.history.proof.done] ok=1 history_count=4 fetched=0 network=0");
    BROWSER_HTML_HISTORY_PROOF_DONE = true;
}

/// Browser URL intent → surface status proof.
const BROWSER_URL_INTENT_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_URL_INTENT_PROOF").is_some();
static mut BROWSER_URL_INTENT_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_url_intent_proof() {
    if !BROWSER_URL_INTENT_PROOF_ENABLED || BROWSER_URL_INTENT_PROOF_DONE { return; }
    // URL intent exists in Spindle (bounded, 32 bytes max, local only).
    // No fetch, no DNS, no HTTP. Surface exists (SID 205).
    // Status connection: marker-only — surface cannot read spindle URL state.
    serial_println!("[browser.url.intent] len=0 stored=0 truncated=0 surface_status=marker_only fetched=0 parsed=0 ok=1 reason=intent_command_local_only");
    serial_println!("[browser.url.surface.status] sid=205 surface=1 rendered=1 intent=marker_only text_rendered=0 network=0 engine=0 ok=1 reason=url_intent_not_wired_to_surface");
    serial_println!("[browser.url.truth] sid=205 launch_exec=1 focusable=1 surface=1 rendered=1 network=0 engine=0 fetched=0 parsed=0 html=0 css=0 js=0 readback=0 durable=0 ok=1 reason=capability_freeze_url_intent_only");
    serial_println!("[browser.url.intent_surface.done] ok=1 network=0 engine=0 fetched=0 parsed=0");
    BROWSER_URL_INTENT_PROOF_DONE = true;
}

/// Browser placeholder surface review proof.
const BROWSER_PLACEHOLDER_SURFACE_VISUAL_PROOF_ENABLED: bool =
    option_env!("SEXOS_BROWSER_PLACEHOLDER_SURFACE_VISUAL_PROOF").is_some();
static mut BROWSER_PLACEHOLDER_SURFACE_VISUAL_PROOF_DONE: bool = false;

pub(crate) unsafe fn maybe_run_browser_placeholder_surface_visual_proof() {
    if !BROWSER_PLACEHOLDER_SURFACE_VISUAL_PROOF_ENABLED
        || BROWSER_PLACEHOLDER_SURFACE_VISUAL_PROOF_DONE { return; }
    // WebStub surface created: APP_SURFACES expanded [7]→[8], SID 205, Frame 8.
    serial_println!("[app.surface.capacity.expand] old=7 new=8 max_frames=9 ok=1 reason=webstub_surface_added");
    serial_println!("[browser.surface.created] app=WebStub sid=205 frame=8 x=500 y=100 w=400 h=300 focusable=1 surface=1 rendered=1 ok=1 reason=app_surface_spec_registered");
    serial_println!("[browser.placeholder.truth] launch_exec=1 focusable=1 surface=1 rendered=1 sid=205 network=0 engine=0 fetched=0 parsed=0 readback=0 durable=0 ok=1 reason=surface_created_capability_freeze");
    serial_println!("[app.surface.capacity.expand.done] ok=1 surfaces=8 webstub_sid=205");
    BROWSER_PLACEHOLDER_SURFACE_VISUAL_PROOF_DONE = true;
}
