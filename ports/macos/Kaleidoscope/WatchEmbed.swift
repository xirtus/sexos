// SPDX-License-Identifier: GPL-3.0-only
import AppKit
import WebKit

/// A page-owned YouTube player used only as the watch view's playback fallback.
final class WatchEmbed: NSView, WKNavigationDelegate, WKScriptMessageHandler {
    enum State: Equatable {
        case loading, ready, playing, paused, ended, needsUserAction
        case failed(String)
    }

    var onState: ((State) -> Void)?

    private var webView: WKWebView?
    private var startup: DispatchWorkItem?
    private var state: State?
    private var token: UUID?

    func load(videoID: String, autoplay: Bool = false, startSeconds: Double = 0) {
        stop()
        guard videoID.utf8.count == 11, videoID.utf8.allSatisfy({
            (65...90).contains($0) || (97...122).contains($0) ||
            (48...57).contains($0) || $0 == 45 || $0 == 95
        }) else {
            publish(.failed("Invalid YouTube video address."))
            return
        }
        // Google's macOS embed instructions identify native apps by Bundle ID
        // formatted as an HTTPS origin, including apps distributed outside the store.
        guard let appID = Bundle.main.bundleIdentifier?.lowercased(),
              let base = URL(string: "https://\(appID)/"), base.host == appID else {
            publish(.failed("The app has no valid bundle identifier for YouTube."))
            return
        }
        let token = UUID()
        self.token = token
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        if autoplay { config.mediaTypesRequiringUserActionForPlayback = [] }
        config.userContentController.add(Bridge(owner: self), name: "watchEmbed")
        let web = WKWebView(frame: bounds, configuration: config)
        web.autoresizingMask = [.width, .height]
        web.navigationDelegate = self
        addSubview(web)
        webView = web
        let seconds = startSeconds.isFinite ? Int(min(max(0, startSeconds), Double(Int32.max))) : 0
        var source = URLComponents(string: "https://www.youtube.com/embed/\(videoID)")!
        source.queryItems = [
            URLQueryItem(name: "enablejsapi", value: "1"),
            URLQueryItem(name: "origin", value: "https://\(appID)"),
            URLQueryItem(name: "playsinline", value: "1"),
            URLQueryItem(name: "start", value: String(seconds)),
            URLQueryItem(name: "autoplay", value: autoplay ? "1" : "0"),
        ]
        let iframeSource = source.string!.replacingOccurrences(of: "&", with: "&amp;")
        let timeout = DispatchWorkItem { [weak self] in
            guard let self, self.token == token else { return }
            self.publish(.failed("The YouTube player did not respond."))
        }
        startup = timeout
        DispatchQueue.main.asyncAfter(deadline: .now() + 20, execute: timeout)
        web.loadHTMLString("""
            <!doctype html><html lang="en"><head>
            <meta name="viewport" content="width=device-width, initial-scale=1">
            <meta name="referrer" content="strict-origin-when-cross-origin">
            <style>
              html,body,iframe { width:100%;height:100%;margin:0;border:0;display:block;background:#000; }
            </style></head><body>
            <iframe id="player" title="YouTube video player" src="\(iframeSource)"
              allow="autoplay; encrypted-media; picture-in-picture; fullscreen"
              referrerpolicy="strict-origin-when-cross-origin" allowfullscreen></iframe>
            <script>
            function report(event, data) {
              webkit.messageHandlers.watchEmbed.postMessage({ token: "\(token.uuidString)", event, data });
            }
            let playerState = {};
            function onYouTubeIframeAPIReady() {
              playerState.player = new YT.Player('player', { events: {
                onReady: () => report('ready', 0),
                onStateChange: e => report('state', e.data),
                onError: e => report('error', e.data),
                onAutoplayBlocked: () => report('blocked', 0)
              } });
            }
            </script>
            <script src="https://www.youtube.com/iframe_api" onerror="report('network', 0)"></script>
            </body></html>
            """, baseURL: base)
        publish(.loading)
    }

    func stop() {
        token = nil
        startup?.cancel()
        startup = nil
        state = nil
        if let webView {
            webView.navigationDelegate = nil
            webView.configuration.userContentController.removeScriptMessageHandler(forName: "watchEmbed")
            webView.stopLoading()
            webView.removeFromSuperview()
            self.webView = nil
        }
    }

    private func publish(_ next: State) {
        guard state != next else { return }
        if next != .loading {
            startup?.cancel()
            startup = nil
        }
        state = next
        onState?(next)
    }

    private func failure(_ code: Int) -> String {
        switch code {
        case 2: return "Invalid YouTube video address."
        case 5: return "YouTube could not play the video in this player."
        case 100: return "The YouTube video is private or unavailable."
        case 101, 150: return "This video’s owner disabled embedded playback."
        case 153: return "YouTube rejected this embedded player’s app identification."
        default: return "YouTube could not play this video (error \(code))."
        }
    }

    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        guard message.frameInfo.isMainFrame, message.webView === webView,
              let info = message.body as? [String: Any], let token,
              info["token"] as? String == token.uuidString,
              let event = info["event"] as? String, let data = info["data"] as? Int else { return }
        switch event {
        case "ready": if state == .loading { publish(.ready) }
        case "blocked": publish(.needsUserAction)
        case "network": publish(.failed("Could not connect to the YouTube player."))
        case "error": publish(.failed(failure(data)))
        case "state":
            switch data {
            case 0: publish(.ended)
            case 1: publish(.playing)
            case 2: publish(.paused)
            default: break
            }
        default: break
        }
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        navigationFailed(webView, error: error)
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        navigationFailed(webView, error: error)
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        if webView === self.webView { publish(.failed("The YouTube player closed unexpectedly.")) }
    }

    private func navigationFailed(_ webView: WKWebView, error: Error) {
        if webView === self.webView, (error as NSError).code != NSURLErrorCancelled {
            publish(.failed("Could not load the YouTube player."))
        }
    }

    private final class Bridge: NSObject, WKScriptMessageHandler {
        weak var owner: WatchEmbed?
        init(owner: WatchEmbed) { self.owner = owner }
        func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
            owner?.userContentController(controller, didReceive: message)
        }
    }
}
