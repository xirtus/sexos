// SPDX-License-Identifier: GPL-3.0-only
import AppKit
import WebKit

/// First-party Google pages use their real origins and normal WebKit controls.
final class GooglePage: NSView, WKNavigationDelegate, WKUIDelegate {
    var onLocation: ((URL, String) -> Void)?
    var onExternal: ((URL) -> Void)?
    var onHistory: ((Bool, Bool) -> Void)?
    var onStatus: ((String) -> Void)?

    private static let routeHosts: Set<String> = [
        "google.com", "www.google.com", "images.google.com", "gemini.google.com",
        "accounts.google.com", "consent.google.com", "sorry.google.com",
    ]
    private static let embeddedHosts: Set<String> = [
        "apis.google.com", "ogs.google.com", "recaptcha.google.com",
        "recaptcha.net", "www.recaptcha.net", "www.gstatic.com",
        "www.googletagmanager.com", "feedback.googleusercontent.com",
    ]
    private static let session = WKWebsiteDataStore.nonPersistent()

    private let webView: WKWebView
    private var observations: [NSKeyValueObservation] = []
    private var lastLocation: (URL, String)?
    private var lastHistory: (Bool, Bool)?

    static func accepts(_ url: URL) -> Bool {
        guard let host = secureHost(url) else { return false }
        return routeHosts.contains(host)
    }

    private static func secureHost(_ url: URL) -> String? {
        guard url.scheme?.lowercased() == "https", url.port == nil || url.port == 443,
              url.user == nil, url.password == nil else { return nil }
        return url.host?.lowercased()
    }

    override init(frame: NSRect = .zero) {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = Self.session
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        webView = WKWebView(frame: .zero, configuration: config)
        super.init(frame: frame)
        setAccessibilityIdentifier("GooglePage")
        webView.translatesAutoresizingMaskIntoConstraints = false
        webView.navigationDelegate = self
        webView.uiDelegate = self
        addSubview(webView)
        NSLayoutConstraint.activate([
            webView.leadingAnchor.constraint(equalTo: leadingAnchor),
            webView.trailingAnchor.constraint(equalTo: trailingAnchor),
            webView.topAnchor.constraint(equalTo: topAnchor),
            webView.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
        observations = [
            webView.observe(\.url, options: [.new]) { [weak self] _, _ in self?.publishLocation() },
            webView.observe(\.title, options: [.new]) { [weak self] _, _ in self?.publishLocation() },
            webView.observe(\.canGoBack, options: [.new]) { [weak self] _, _ in self?.publishHistory() },
            webView.observe(\.canGoForward, options: [.new]) { [weak self] _, _ in self?.publishHistory() },
        ]
    }

    required init?(coder: NSCoder) {
        fatalError("GooglePage is created programmatically")
    }

    func load(_ url: URL) {
        guard Self.accepts(url) else {
            routeOutside(url)
            return
        }
        webView.load(URLRequest(url: url))
    }

    func stop() { webView.stopLoading() }
    func reload() { webView.reload() }

    @discardableResult
    func goBack() -> Bool { webView.goBack() != nil }

    @discardableResult
    func goForward() -> Bool { webView.goForward() != nil }

    private func publishLocation() {
        guard let url = webView.url, Self.accepts(url) else { return }
        let title = webView.title ?? ""
        if lastLocation?.0 != url || lastLocation?.1 != title {
            lastLocation = (url, title)
            onLocation?(url, title)
        }
    }

    private func publishHistory() {
        let back = webView.canGoBack, forward = webView.canGoForward
        if lastHistory?.0 != back || lastHistory?.1 != forward {
            lastHistory = (back, forward)
            onHistory?(back, forward)
        }
    }

    private func routeOutside(_ url: URL) {
        if let scheme = url.scheme?.lowercased(), scheme == "https" || scheme == "http",
           url.user == nil, url.password == nil {
            onExternal?(url)
        }
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard let url = action.request.url else { decisionHandler(.cancel); return }
        if action.targetFrame?.isMainFrame == false {
            let allow = url.absoluteString == "about:blank" || Self.accepts(url) ||
                Self.secureHost(url).map { Self.embeddedHosts.contains($0) } == true
            decisionHandler(allow ? .allow : .cancel)
            return
        }
        if Self.accepts(url) {
            decisionHandler(.allow)
        } else {
            decisionHandler(.cancel)
            routeOutside(url)
        }
    }

    func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
                 for action: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
        if action.targetFrame == nil, let url = action.request.url {
            if Self.accepts(url) { webView.load(action.request) }
            else { routeOutside(url) }
        }
        return nil
    }

    func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
        onStatus?("Loading…")
    }

    func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) {
        publishLocation()
        publishHistory()
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        publishLocation()
        publishHistory()
        onStatus?("")
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        report(error)
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        report(error)
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        onStatus?("Google’s web view closed. Reload to try again.")
    }

    private func report(_ error: Error) {
        guard (error as NSError).code != NSURLErrorCancelled else { return }
        onStatus?("Could not load the Google page.")
    }
}
