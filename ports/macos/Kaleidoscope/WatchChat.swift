// SPDX-License-Identifier: GPL-3.0-only
import AppKit
import WebKit

/// Anonymous, read-only YouTube live chat for the selected stream.
final class WatchChat: NSView, WKNavigationDelegate {
    enum State: Equatable {
        case loading, ready, unavailable(String)
    }

    var onDismiss: (() -> Void)?
    var onState: ((State) -> Void)?

    private let notice = NSTextField(wrappingLabelWithString: "")
    private let dismissButton = NSButton(title: "Hide chat", target: nil, action: nil)
    private let content = NSView()
    private let scroll = NSScrollView()
    private let document = TranscriptDocument()
    private let transcript = NSStackView()
    private var messages: [Message] = []

    private struct Message: Equatable {
        let id: String
        let author: String
        let text: String
    }

    private final class TranscriptDocument: NSView {
        override var isFlipped: Bool { true }
    }

    private var webView: WKWebView?
    private var responseTimer: DispatchWorkItem?
    private var videoID: String?
    private var state: State?

    override init(frame: NSRect = .zero) {
        super.init(frame: frame)
        setAccessibilityIdentifier("WatchChat")
        let title = NSTextField(labelWithString: "Live chat")
        title.font = .systemFont(ofSize: 14, weight: .semibold)
        dismissButton.controlSize = .small
        dismissButton.target = self
        dismissButton.action = #selector(dismiss)
        let header = NSStackView(views: [title, NSView(), dismissButton])
        header.orientation = .horizontal
        header.alignment = .centerY
        header.translatesAutoresizingMaskIntoConstraints = false
        content.translatesAutoresizingMaskIntoConstraints = false
        notice.translatesAutoresizingMaskIntoConstraints = false
        notice.textColor = .secondaryLabelColor
        notice.font = .systemFont(ofSize: 13)
        addSubview(header)
        addSubview(content)
        scroll.translatesAutoresizingMaskIntoConstraints = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        scroll.setAccessibilityLabel("YouTube live chat messages")
        scroll.isHidden = true
        document.translatesAutoresizingMaskIntoConstraints = false
        scroll.documentView = document
        transcript.orientation = .vertical
        transcript.alignment = .leading
        transcript.spacing = 7
        transcript.translatesAutoresizingMaskIntoConstraints = false
        document.addSubview(transcript)
        content.addSubview(scroll)
        content.addSubview(notice)
        let clip = scroll.contentView
        NSLayoutConstraint.activate([
            header.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            header.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            header.topAnchor.constraint(equalTo: topAnchor, constant: 7),
            header.heightAnchor.constraint(equalToConstant: 24),
            content.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 7),
            content.leadingAnchor.constraint(equalTo: leadingAnchor),
            content.trailingAnchor.constraint(equalTo: trailingAnchor),
            content.bottomAnchor.constraint(equalTo: bottomAnchor),
            scroll.topAnchor.constraint(equalTo: content.topAnchor),
            scroll.leadingAnchor.constraint(equalTo: content.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: content.trailingAnchor),
            scroll.bottomAnchor.constraint(equalTo: content.bottomAnchor),
            document.topAnchor.constraint(equalTo: clip.topAnchor),
            document.leadingAnchor.constraint(equalTo: clip.leadingAnchor),
            document.widthAnchor.constraint(equalTo: clip.widthAnchor),
            transcript.topAnchor.constraint(equalTo: document.topAnchor, constant: 8),
            transcript.leadingAnchor.constraint(equalTo: document.leadingAnchor, constant: 12),
            transcript.trailingAnchor.constraint(equalTo: document.trailingAnchor, constant: -12),
            transcript.bottomAnchor.constraint(equalTo: document.bottomAnchor, constant: -8),
            notice.topAnchor.constraint(equalTo: content.topAnchor, constant: 12),
            notice.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 12),
            notice.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -12),
        ])
    }

    required init?(coder: NSCoder) {
        fatalError("WatchChat is created programmatically")
    }

    func load(videoID: String) {
        if self.videoID == videoID, state == .ready || state == .loading { return }
        stop()
        guard videoID.utf8.count == 11, videoID.utf8.allSatisfy({
            (65...90).contains($0) || (97...122).contains($0) ||
            (48...57).contains($0) || $0 == 45 || $0 == 95
        }) else {
            publish(.unavailable("This video has no valid live chat address."))
            return
        }
        guard let identifier = Bundle.main.bundleIdentifier?.lowercased(),
              let base = URL(string: "https://\(identifier)/"), base.host == identifier else {
            publish(.unavailable("Live chat could not identify this app."))
            return
        }
        self.videoID = videoID
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        // WKWebView's default product list lacks browser compatibility tokens.
        // Retain its actual system WebKit agent and identify Kaleidoscope alongside them.
        let os = ProcessInfo.processInfo.operatingSystemVersion.majorVersion
        let safariMajor = os >= 26 ? os : os + 3
        config.applicationNameForUserAgent = "Version/\(safariMajor).0 Safari/605.1.15 Kaleidoscope"
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        let controller = config.userContentController
        controller.add(Bridge(owner: self), contentWorld: .defaultClient, name: "watchChat")
        controller.addUserScript(WKUserScript(source: Self.readOnlyScript, injectionTime: .atDocumentStart,
                                              forMainFrameOnly: false, in: .defaultClient))
        let web = WKWebView(frame: content.bounds, configuration: config)
        web.autoresizingMask = [.width, .height]
        web.navigationDelegate = self
        // WebKit continues to receive YouTube's public chat. AppKit is the
        // visible transcript and owns all focus, scrolling and accessibility.
        web.alphaValue = 0
        web.setAccessibilityHidden(true)
        content.addSubview(web, positioned: .below, relativeTo: scroll)
        webView = web
        let timeout = DispatchWorkItem { [weak self, weak web] in
            guard let self, self.webView === web, self.state == .loading else { return }
            self.publish(.unavailable("Live chat did not respond."))
        }
        responseTimer = timeout
        DispatchQueue.main.asyncAfter(deadline: .now() + 20, execute: timeout)
        publish(.loading)
        web.loadHTMLString("""
            <!doctype html><html lang="en"><head>
            <meta name="viewport" content="width=device-width, initial-scale=1">
            <meta name="referrer" content="strict-origin-when-cross-origin">
            <style>
              html,body,iframe { width:100%;height:100%;margin:0;border:0;display:block }
              html { color-scheme:light dark }
            </style></head><body>
            <iframe title="YouTube live chat" referrerpolicy="strict-origin-when-cross-origin"
              src="https://www.youtube.com/live_chat?v=\(videoID)&amp;embed_domain=\(identifier)"></iframe>
            </body></html>
            """, baseURL: base)
    }

    func stop() {
        videoID = nil
        responseTimer?.cancel()
        responseTimer = nil
        state = nil
        if let webView {
            webView.navigationDelegate = nil
            webView.configuration.userContentController.removeScriptMessageHandler(forName: "watchChat", contentWorld: .defaultClient)
            webView.stopLoading()
            webView.removeFromSuperview()
            self.webView = nil
        }
        clearTranscript()
        notice.stringValue = ""
        scroll.isHidden = true
    }

    @objc private func dismiss() {
        stop()
        onDismiss?()
    }

    private func publish(_ next: State) {
        guard state != next else { return }
        if next != .loading {
            responseTimer?.cancel()
            responseTimer = nil
        }
        state = next
        scroll.isHidden = next != .ready || messages.isEmpty
        notice.isHidden = next == .ready && !messages.isEmpty
        switch next {
        case .loading: notice.stringValue = "Loading live chat…"
        case .ready: notice.stringValue = messages.isEmpty ? "Waiting for live chat messages…" : ""
        case .unavailable(let reason): notice.stringValue = reason
        }
        onState?(next)
    }

    private func receive(_ message: WKScriptMessage) {
        guard message.webView === webView, message.frameInfo.securityOrigin.host == "www.youtube.com",
              let fields = message.body as? [String: Any], fields["id"] as? String == videoID else { return }
        switch fields["state"] as? String {
        case "ready":
            let rows = (fields["items"] as? [[String: String]] ?? []).suffix(64)
            var ids = Set<String>()
            let next = rows.compactMap { row -> Message? in
                guard let rawID = row["id"], let rawText = row["text"], !rawText.isEmpty else { return nil }
                let id = String(rawID.prefix(128))
                guard ids.insert(id).inserted else { return nil }
                return Message(id: id, author: String((row["author"] ?? "").prefix(96)),
                               text: String(rawText.prefix(512)))
            }
            updateTranscript(next)
            publish(.ready)
        case "disabled": publish(.unavailable("Live chat is disabled or has ended."))
        case "offline": publish(.unavailable("Live chat disconnected."))
        case "blocked": publish(.unavailable("YouTube could not load anonymous live chat."))
        default: break
        }
    }

    private func clearTranscript() {
        messages = []
        for row in transcript.arrangedSubviews { transcript.removeArrangedSubview(row); row.removeFromSuperview() }
    }

    private func updateTranscript(_ next: [Message]) {
        guard next != messages else { return }
        let clip = scroll.contentView
        let position = clip.bounds.minY
        let follow = scroll.isHidden || position + clip.bounds.height >= document.bounds.height - 24
        let oldRows = transcript.arrangedSubviews
        let reading = zip(messages, oldRows).compactMap { message, row -> (String, CGFloat)? in
            let frame = row.convert(row.bounds, to: document)
            guard frame.maxY > position else { return nil }
            return (message.id, frame.minY - position)
        }
        clearTranscript()
        messages = next
        for message in next {
            let label = NSTextField(wrappingLabelWithString: "")
            label.font = .systemFont(ofSize: 12)
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            let text = NSMutableAttributedString()
            if !message.author.isEmpty {
                text.append(NSAttributedString(string: message.author + "  ", attributes: [
                    .font: NSFont.systemFont(ofSize: 12, weight: .semibold),
                    .foregroundColor: NSColor.secondaryLabelColor
                ]))
            }
            text.append(NSAttributedString(string: message.text, attributes: [
                .font: NSFont.systemFont(ofSize: 12), .foregroundColor: NSColor.labelColor
            ]))
            label.attributedStringValue = text
            label.setAccessibilityLabel(message.author.isEmpty ? message.text : message.author + ", " + message.text)
            transcript.addArrangedSubview(label)
            label.widthAnchor.constraint(equalTo: transcript.widthAnchor).isActive = true
        }
        scroll.isHidden = next.isEmpty
        notice.isHidden = !next.isEmpty
        notice.stringValue = next.isEmpty ? "Waiting for live chat messages…" : ""
        layoutSubtreeIfNeeded()
        let bottom = max(0, document.bounds.height - clip.bounds.height)
        let anchor = reading.lazy.compactMap { [self] id, offset -> CGFloat? in
            guard let index = next.firstIndex(where: { $0.id == id }) else { return nil }
            let row = transcript.arrangedSubviews[index]
            return row.convert(row.bounds, to: document).minY - offset
        }.first
        clip.scroll(to: NSPoint(x: 0, y: follow ? bottom : min(bottom, max(0, anchor ?? position))))
        scroll.reflectScrolledClipView(clip)
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard let frame = action.targetFrame, action.navigationType != .linkActivated, let url = action.request.url else {
            decisionHandler(.cancel)
            return
        }
        if frame.isMainFrame {
            let ownHost = Bundle.main.bundleIdentifier?.lowercased()
            decisionHandler((url.scheme == "about" || (url.scheme == "https" && url.host == ownHost)) ? .allow : .cancel)
        } else {
            decisionHandler((url.scheme == "about" ||
                (url.scheme == "https" && url.host == "www.youtube.com" && url.path == "/live_chat")) ? .allow : .cancel)
        }
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        if (error as NSError).code != NSURLErrorCancelled { publish(.unavailable("Could not connect to live chat.")) }
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        publish(.unavailable("Live chat closed unexpectedly."))
    }

    private final class Bridge: NSObject, WKScriptMessageHandler {
        weak var owner: WatchChat?
        init(owner: WatchChat) { self.owner = owner }
        func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
            owner?.receive(message)
        }
    }

    private static let readOnlyScript = """
        (() => {
          if (location.origin !== 'https://www.youtube.com' || location.pathname !== '/live_chat') return;
          const id = new URLSearchParams(location.search).get('v');
          let last, observer, scheduled, sequence = 0;
          const keys = new WeakMap();
          function report(state, items) {
            const payload = JSON.stringify({state, items});
            if (last === payload) return;
            last = payload;
            webkit.messageHandlers.watchChat.postMessage({id, state, items});
          }
          const messages = 'yt-live-chat-text-message-renderer, yt-live-chat-paid-message-renderer, yt-live-chat-membership-item-renderer';
          function readRows(list) {
            return Array.from(list.querySelectorAll(messages)).slice(-64).flatMap(row => {
              const body = row.querySelector('#message');
              const text = body ? Array.from(body.childNodes, node => node.nodeName === 'IMG'
                ? (node.getAttribute('alt') || '') : (node.textContent || '')).join('').trim().slice(0,512) : '';
              if (!text) return [];
              let key = row.id || keys.get(row);
              if (!key) { key = 'row-' + ++sequence; keys.set(row, key); }
              return [{id: key.slice(0,128), text, author: (row.querySelector('#author-name')?.textContent || '').trim().slice(0,96)}];
            });
          }
          const input = 'yt-live-chat-message-input-renderer, yt-live-chat-viewer-engagement-message-renderer, form, textarea, [contenteditable]';
          function inspect() {
            for (const node of document.querySelectorAll(input)) node.inert = true;
            if (!navigator.onLine) { report('offline'); return; }
            const list = document.querySelector('yt-live-chat-item-list-renderer');
            if (list) { report('ready', readRows(list)); return; }
            const text = document.body?.innerText || '';
            if (document.querySelector('#content-container h1') && /older version|browser|sign in/i.test(text)) report('blocked');
            else if (/chat is disabled|chat is turned off|chat has ended|live chat is unavailable|video is unavailable/i.test(text)) report('disabled');
          }
          for (const event of ['submit', 'auxclick']) {
            document.addEventListener(event, e => { e.preventDefault(); e.stopImmediatePropagation(); }, true);
          }
          document.addEventListener('click', e => {
            if (e.target.closest?.(input + ', a[href]')) { e.preventDefault(); e.stopImmediatePropagation(); }
          }, true);
          function schedule() {
            if (scheduled) return;
            scheduled = setTimeout(() => { scheduled = null; inspect(); }, 350);
          }
          addEventListener('offline', inspect);
          addEventListener('online', inspect);
          addEventListener('DOMContentLoaded', () => {
            observer = new MutationObserver(schedule);
            observer.observe(document.body, {childList:true, characterData:true, subtree:true});
            inspect();
          });
        })();
        """
}
