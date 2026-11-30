// SPDX-License-Identifier: GPL-3.0-only
//! One bounded anonymous watch-data exchange at a time, advanced alongside media.
use crate::{
    net,
    watch_data::{self, Chat},
    Browser,
};
use alloc::{format, string::String};
use core::{fmt::Write, str};

const CHAT_REFRESH_MS: u64 = 12_000;
const BRIDGE_REFRESH_MS: u64 = 4_000;
const REQUEST_TIMEOUT_MS: u64 = 8_000;
const BRIDGE_CHAT_MAX: usize = 64 * 1024;
const CAPTION_MAX: usize = 1024 * 1024;

enum Resource {
    Chat,
    Transcript,
}

struct Flight {
    kind: Resource,
    deadline: u64,
    exchange: net::Exchange,
}

pub struct WatchRuntime {
    owner: u64,
    chat: Option<Chat>,
    transcript_url: Option<String>,
    bridge: Option<String>,
    flight: Option<Flight>,
    next_chat: u64,
    chat_failures: u8,
}

impl WatchRuntime {
    pub fn new(
        owner: u64,
        chat: Option<Chat>,
        transcript_url: Option<String>,
        bridge: Option<String>,
    ) -> Option<Self> {
        (chat.is_some() || transcript_url.is_some()).then_some(Self {
            owner,
            chat,
            transcript_url,
            bridge,
            flight: None,
            next_chat: sex_pdx::get_ticks().saturating_add(500),
            chat_failures: 0,
        })
    }

    fn cancel(&mut self, browser: &mut Browser) {
        if let Some(mut flight) = self.flight.take() {
            flight.exchange.cancel(&mut browser.window);
        }
    }

    fn tick(&mut self, browser: &mut Browser) -> Option<u64> {
        let now = sex_pdx::get_ticks();
        if let Some(mut flight) = self.flight.take() {
            if now >= flight.deadline {
                flight.exchange.cancel(&mut browser.window);
                self.failed(browser, flight.kind, now);
            } else {
                match flight.exchange.poll(&mut browser.window) {
                    Ok(false) => {
                        self.flight = Some(flight);
                        return Some(10);
                    }
                    Ok(true) => match flight.exchange.finish() {
                        Ok(response) if response.head.status == 200 => {
                            self.apply(browser, flight.kind, &response.body, now);
                        }
                        _ => self.failed(browser, flight.kind, now),
                    },
                    Err(_) => self.failed(browser, flight.kind, now),
                }
            }
        }
        let chat_url = self
            .chat
            .as_ref()
            .filter(|_| now >= self.next_chat)
            .and_then(|chat| {
                if let Some(origin) = &self.bridge {
                    Some((
                        format!("{origin}/chat/{}?mode=top", chat.video_id()),
                        BRIDGE_CHAT_MAX,
                    ))
                } else {
                    chat.request_url().map(|url| (url, watch_data::CHAT_MAX))
                }
            });
        let request = chat_url
            .map(|(url, max)| (Resource::Chat, url, max))
            .or_else(|| {
                self.transcript_url.as_ref().map(|url| {
                    (
                        Resource::Transcript,
                        format!("{url}&fmt=json3"),
                        CAPTION_MAX,
                    )
                })
            });
        let Some((kind, url, max)) = request else {
            return self
                .chat
                .as_ref()
                .filter(|chat| {
                    !chat.disabled && (self.bridge.is_some() || chat.request_url().is_some())
                })
                .map(|_| self.next_chat.saturating_sub(now).max(1));
        };
        if browser.blocked_now(&url, Some(sex_shields::Kind::Xhr)) {
            self.failed(browser, kind, now);
            return Some(1000);
        }
        let headers = [
            ("User-Agent", watch_data::CHAT_USER_AGENT),
            ("Sec-GPC", "1"),
        ];
        let request = sex_fetch::Request {
            method: "GET",
            url: &url,
            headers: &headers,
            body: &[],
            trusted_origin: false,
            referrer: None,
        };
        match net::Exchange::start(&mut browser.window, &request, None, max) {
            Ok(exchange) => {
                self.flight = Some(Flight {
                    kind,
                    exchange,
                    deadline: now + REQUEST_TIMEOUT_MS,
                });
                Some(10)
            }
            Err(net::Error::Busy) => Some(150),
            Err(_) => {
                self.failed(browser, kind, now);
                Some(1000)
            }
        }
    }

    fn apply(&mut self, browser: &mut Browser, kind: Resource, body: &[u8], now: u64) {
        match kind {
            Resource::Chat => {
                let Some(chat) = &mut self.chat else { return };
                let good = str::from_utf8(body).is_ok_and(|body| {
                    if self.bridge.is_some() {
                        chat.apply_bridge(body)
                    } else {
                        chat.apply_body(body)
                    }
                });
                if !good {
                    self.failed(browser, kind, now);
                    return;
                }
                self.chat_failures = 0;
                self.next_chat = now
                    + if self.bridge.is_some() {
                        BRIDGE_REFRESH_MS
                    } else {
                        CHAT_REFRESH_MS
                    };
                let mut view = String::new();
                for row in chat.rows.iter().rev().take(3).rev() {
                    if !view.is_empty() {
                        view.push('\n');
                    }
                    if !row.author.is_empty() {
                        let _ = write!(view, "{}  ", row.author);
                    }
                    view.push_str(&row.text);
                }
                if view.is_empty() {
                    view.push_str(if chat.disabled {
                        "Live chat is unavailable."
                    } else {
                        "Waiting for public live chat messages…"
                    });
                }
                if update(browser, "watch-chat-content", &view) {
                    sex_pdx::serial_record!(
                        "[web.watch.chat] rows={} bridge={}",
                        chat.rows.len(),
                        self.bridge.is_some() as u8
                    );
                }
            }
            Resource::Transcript => {
                self.transcript_url = None;
                let lines = watch_data::caption_rows(body);
                let mut view = String::new();
                for line in &lines {
                    if !view.is_empty() {
                        view.push('\n');
                    }
                    let _ = write!(view, "{}  {}", line.timestamp, line.text);
                }
                if view.is_empty() {
                    view.push_str("Transcript is unavailable for this video.");
                }
                if update(browser, "watch-transcript-content", &view) {
                    sex_pdx::serial_record!("[web.watch.transcript] rows={}", lines.len());
                }
            }
        }
    }

    fn failed(&mut self, browser: &mut Browser, kind: Resource, now: u64) {
        match kind {
            Resource::Chat => {
                self.chat_failures = self.chat_failures.saturating_add(1);
                self.next_chat = now + u64::from(self.chat_failures.min(5)) * CHAT_REFRESH_MS;
                if self.chat.as_ref().is_none_or(|chat| chat.rows.is_empty()) {
                    update(
                        browser,
                        "watch-chat-content",
                        "Could not refresh public live chat. Retrying…",
                    );
                }
            }
            Resource::Transcript => {
                self.transcript_url = None;
                update(
                    browser,
                    "watch-transcript-content",
                    "Transcript could not be loaded.",
                );
            }
        }
    }
}

fn update(browser: &mut Browser, target: &str, text: &str) -> bool {
    let dom = &mut browser.doc.get().dom;
    let Some(element) = dom
        .descendants(0)
        .into_iter()
        .find(|&node| dom.attr(node, "id") == Some(target))
    else {
        return false;
    };
    if dom.text_content(element) == text {
        return false;
    }
    let child = dom.nodes[element]
        .children
        .first()
        .copied()
        .filter(|&node| matches!(dom.nodes[node].kind, crate::sex_html::dom::Kind::Text(_)));
    dom.set_text(child.unwrap_or(element), text);
    browser.relayout();
    browser.draw();
    true
}

impl Browser {
    pub(super) fn cancel_watch_network(&mut self) {
        if let Some(mut runtime) = self.watch_runtime.take() {
            runtime.cancel(self);
        }
    }

    pub(super) fn watch_network_tick(&mut self) -> Option<u64> {
        if self.in_frame.is_some() {
            return None;
        }
        let mut runtime = self.watch_runtime.take()?;
        if runtime.owner != self.doc.get().owner() {
            runtime.cancel(self);
            return None;
        }
        let next = runtime.tick(self);
        self.watch_runtime = Some(runtime);
        next
    }
}
