// SPDX-License-Identifier: GPL-3.0-only
//! The Model Context Protocol over Streamable HTTP, server side: each POST carries one
//! JSON-RPC message; a request gets one `application/json` answer, a notification or
//! a response gets `202 Accepted`. The browser tools are listed and parsed here; the
//! browser runs them.
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde_json::{json, Value};

/// The protocol this server speaks first; older ones a client asks for are answered too.
pub const PROTOCOL: &str = "2025-06-18";
const KNOWN: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// The most characters a snapshot answers by default.
pub const SNAPSHOT_CHARS: usize = 12_000;

/// A browser tool call, its arguments checked.
#[derive(Debug, Clone, PartialEq)]
pub enum Tool {
    Open { url: String },
    Snapshot { max_chars: usize },
    Click { element: usize },
    Type { element: usize, text: String, submit: bool },
    Select { element: usize, option: String },
    Scroll { down: bool, pages: u32 },
    Back,
    Screenshot,
    Handoff { reason: String },
    Tabs,
}

impl Tool {
    /// Tools that only look may run while the person's handoff is not open; none run
    /// during it.
    pub fn name(&self) -> &'static str {
        match self {
            Tool::Open { .. } => "browser_open", Tool::Snapshot { .. } => "browser_snapshot", Tool::Click { .. } => "browser_click",
            Tool::Type { .. } => "browser_type", Tool::Select { .. } => "browser_select", Tool::Scroll { .. } => "browser_scroll",
            Tool::Back => "browser_back", Tool::Screenshot => "browser_screenshot", Tool::Handoff { .. } => "browser_handoff", Tool::Tabs => "browser_tabs",
        }
    }
}

/// What one POSTed message asks for.
#[derive(Debug, PartialEq)]
pub enum Rpc {
    /// Answer this JSON (status 200).
    Reply(Vec<u8>),
    /// `initialize`: answer this JSON and start a session.
    Initialize(Vec<u8>),
    /// A notification or a response: `202 Accepted`, no body.
    Accepted,
    /// A tool for the browser to run; answer with [`text`], [`failed`] or [`image`].
    Call { id: Value, tool: Tool },
}

fn reply(id: &Value, result: Value) -> Vec<u8> { json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string().into_bytes() }
fn error(id: &Value, code: i64, message: &str) -> Vec<u8> { json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string().into_bytes() }

/// A tool's answer as text.
pub fn text(id: &Value, text: &str) -> Vec<u8> { reply(id, json!({"content": [{"type": "text", "text": text}], "isError": false})) }
/// A tool that could not do what was asked, and why (the model reads this).
pub fn failed(id: &Value, why: &str) -> Vec<u8> { reply(id, json!({"content": [{"type": "text", "text": why}], "isError": true})) }
/// A PNG picture (base64) with a line about it.
pub fn image(id: &Value, png_base64: &str, caption: &str) -> Vec<u8> {
    reply(id, json!({"content": [{"type": "image", "data": png_base64, "mimeType": "image/png"}, {"type": "text", "text": caption}], "isError": false}))
}

/// Reads one POSTed body.
pub fn handle(body: &[u8]) -> Rpc {
    let Ok(msg) = serde_json::from_slice::<Value>(body) else { return Rpc::Reply(error(&Value::Null, -32700, "Parse error")) };
    if msg.is_array() { return Rpc::Reply(error(&Value::Null, -32600, "Batches are not supported (protocol 2025-06-18)")); }
    let Some(method) = msg.get("method").and_then(Value::as_str) else {
        // A response to something we asked (we ask nothing) or junk.
        return if msg.get("result").is_some() || msg.get("error").is_some() { Rpc::Accepted } else { Rpc::Reply(error(&Value::Null, -32600, "Invalid Request")) };
    };
    let Some(id) = msg.get("id").cloned() else { return Rpc::Accepted };
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL);
            let version = KNOWN.iter().copied().find(|v| *v == asked).unwrap_or(PROTOCOL);
            Rpc::Initialize(reply(&id, json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "kaleidoscope", "title": "Kaleidoscope", "version": "0.1.0"},
                "instructions": "You drive one Kaleidoscope tab that the person watches. Take browser_snapshot to read the page and get element numbers; numbers go stale when the page changes. Passwords, one-time codes and CAPTCHAs are the person's: call browser_handoff with a short reason and wait. You never see what they type.",
            })))
        }
        "ping" => Rpc::Reply(reply(&id, json!({}))),
        "tools/list" => Rpc::Reply(reply(&id, json!({"tools": tools()}))),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            match parse_tool(name, &args) {
                Ok(tool) => Rpc::Call { id, tool },
                Err(Bad::Unknown) => Rpc::Reply(error(&id, -32602, &alloc::format!("Unknown tool: {name}"))),
                Err(Bad::Args(why)) => Rpc::Reply(failed(&id, why)),
            }
        }
        "resources/list" => Rpc::Reply(reply(&id, json!({"resources": []}))),
        "prompts/list" => Rpc::Reply(reply(&id, json!({"prompts": []}))),
        _ => Rpc::Reply(error(&id, -32601, "Method not found")),
    }
}

enum Bad { Unknown, Args(&'static str) }

fn parse_tool(name: &str, a: &Value) -> Result<Tool, Bad> {
    let element = || a.get("element").and_then(Value::as_u64).filter(|n| *n > 0).map(|n| n as usize).ok_or(Bad::Args("`element` must be an element number from browser_snapshot."));
    let string = |k: &str, why: &'static str| a.get(k).and_then(Value::as_str).map(String::from).ok_or(Bad::Args(why));
    Ok(match name {
        "browser_open" => {
            let url = string("url", "`url` is required.")?;
            if url.trim().is_empty() { return Err(Bad::Args("`url` is required.")); }
            Tool::Open { url }
        }
        "browser_snapshot" => Tool::Snapshot { max_chars: a.get("max_chars").and_then(Value::as_u64).map_or(SNAPSHOT_CHARS, |n| (n as usize).clamp(200, 200_000)) },
        "browser_click" => Tool::Click { element: element()? },
        "browser_type" => Tool::Type { element: element()?, text: string("text", "`text` is required.")?, submit: a.get("submit").and_then(Value::as_bool).unwrap_or(false) },
        "browser_select" => Tool::Select { element: element()?, option: string("option", "`option` is required: an option's text or value.")? },
        "browser_scroll" => {
            let down = match a.get("direction").and_then(Value::as_str) { Some("up") => false, Some("down") | None => true, _ => return Err(Bad::Args("`direction` is up or down.")) };
            Tool::Scroll { down, pages: a.get("pages").and_then(Value::as_u64).map_or(1, |p| p.clamp(1, 20) as u32) }
        }
        "browser_back" => Tool::Back,
        "browser_screenshot" => Tool::Screenshot,
        "browser_handoff" => {
            let reason = string("reason", "`reason` is required: one line telling the person what to do.")?;
            Tool::Handoff { reason: reason.chars().take(160).collect() }
        }
        "browser_tabs" => Tool::Tabs,
        _ => return Err(Bad::Unknown),
    })
}

/// The tools, as `tools/list` answers them.
pub fn tools() -> Value {
    let element = json!({"type": "integer", "minimum": 1, "description": "An element number from the latest browser_snapshot."});
    let none = json!({"type": "object", "properties": {}});
    let tool = |name: &str, title: &str, description: &str, schema: Value, read_only: bool| json!({
        "name": name, "title": title, "description": description, "inputSchema": schema,
        "annotations": {"title": title, "readOnlyHint": read_only, "destructiveHint": false, "openWorldHint": true},
    });
    json!([
        tool("browser_open", "Open a page", "Opens an address (or a search) in the shared Kaleidoscope tab. Answers the page title and final address.",
            json!({"type": "object", "properties": {"url": {"type": "string", "description": "An address, or words to search for."}}, "required": ["url"]}), false),
        tool("browser_snapshot", "Read the page", "The page as text in reading order. Links, buttons and form fields are numbered like [12 link \"Sign in\"]; use the number with the other tools. Password fields never show a value.",
            json!({"type": "object", "properties": {"max_chars": {"type": "integer", "minimum": 200, "description": "Cut the text after this many characters (default 12000)."}}}), true),
        tool("browser_click", "Click", "Clicks a numbered element, as the person would. Answers the page after the click.",
            json!({"type": "object", "properties": {"element": element}, "required": ["element"]}), false),
        tool("browser_type", "Type into a field", "Replaces a text field's value. Not for password fields: hand those to the person with browser_handoff.",
            json!({"type": "object", "properties": {"element": element, "text": {"type": "string"}, "submit": {"type": "boolean", "description": "Press Enter afterwards (submits its form)."}}, "required": ["element", "text"]}), false),
        tool("browser_select", "Pick an option", "Chooses an option of a numbered list box, by its text or value.",
            json!({"type": "object", "properties": {"element": element, "option": {"type": "string"}}, "required": ["element", "option"]}), false),
        tool("browser_scroll", "Scroll", "Scrolls the tab by screens, so the person sees the part you are working on.",
            json!({"type": "object", "properties": {"direction": {"type": "string", "enum": ["up", "down"]}, "pages": {"type": "integer", "minimum": 1, "maximum": 20}}}), true),
        tool("browser_back", "Go back", "Goes back one page. Answers the title and address.", none.clone(), false),
        tool("browser_screenshot", "Look at the tab", "A PNG picture of the window as the person sees it.", none.clone(), true),
        tool("browser_handoff", "Hand the tab to the person", "For a login, password, one-time code, CAPTCHA or anything that needs the person. They get the tab and a Give Back button; this waits (up to 10 minutes) and answers `returned` or `timed out`. You never see what they typed; take a new snapshot afterwards.",
            json!({"type": "object", "properties": {"reason": {"type": "string", "description": "One line shown to the person, like \"Please sign in to your bank\"."}}, "required": ["reason"]}), false),
        tool("browser_tabs", "Which tab", "The shared tab's address and title, and whether the person has it.", none, true),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    fn call(name: &str, args: Value) -> Rpc {
        handle(json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": name, "arguments": args}}).to_string().as_bytes())
    }
    fn body(r: Rpc) -> Value { match r { Rpc::Reply(b) | Rpc::Initialize(b) => serde_json::from_slice(&b).unwrap(), other => panic!("{other:?}") } }

    #[test]
    fn initializes_with_the_version_asked() {
        let v = body(handle(br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"vegavis","version":"1"}}}"#));
        assert_eq!(v["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(v["result"]["serverInfo"]["name"], "kaleidoscope");
        let v = body(handle(br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2099-01-01"}}"#));
        assert_eq!(v["result"]["protocolVersion"], PROTOCOL);
    }
    #[test]
    fn notifications_are_accepted() {
        assert_eq!(handle(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#), Rpc::Accepted);
        assert_eq!(handle(br#"{"jsonrpc":"2.0","id":3,"result":{}}"#), Rpc::Accepted);
    }
    #[test]
    fn lists_ten_tools_with_hints() {
        let v = body(handle(br#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#));
        let tools = v["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 10);
        let ro: Vec<&str> = tools.iter().filter(|t| t["annotations"]["readOnlyHint"] == true).map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(ro, ["browser_snapshot", "browser_scroll", "browser_screenshot", "browser_tabs"]);
    }
    #[test]
    fn parses_calls() {
        assert_eq!(call("browser_type", json!({"element": 3, "text": "hi", "submit": true})), Rpc::Call { id: json!(7), tool: Tool::Type { element: 3, text: "hi".into(), submit: true } });
        assert_eq!(call("browser_scroll", json!({"direction": "up", "pages": 99})), Rpc::Call { id: json!(7), tool: Tool::Scroll { down: false, pages: 20 } });
        assert_eq!(call("browser_snapshot", Value::Null), Rpc::Call { id: json!(7), tool: Tool::Snapshot { max_chars: SNAPSHOT_CHARS } });
        let v = body(call("browser_click", json!({"element": 0})));
        assert_eq!(v["result"]["isError"], true);
        let v = body(call("browser_fly", json!({})));
        assert_eq!(v["error"]["code"], -32602);
    }
    #[test]
    fn bad_json_and_batches() {
        assert_eq!(body(handle(b"{")) ["error"]["code"], -32700);
        assert_eq!(body(handle(b"[]"))["error"]["code"], -32600);
        assert_eq!(body(handle(br#"{"jsonrpc":"2.0","id":1,"method":"nope"}"#))["error"]["code"], -32601);
    }
    #[test]
    fn answers() {
        let v: Value = serde_json::from_slice(&image(&json!(1), "AAAA", "800x600")).unwrap();
        assert_eq!(v["result"]["content"][0]["mimeType"], "image/png");
        let v: Value = serde_json::from_slice(&failed(&json!("a"), "no")).unwrap();
        assert_eq!((v["id"].as_str(), v["result"]["isError"].as_bool()), (Some("a"), Some(true)));
    }
}
