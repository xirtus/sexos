// SPDX-License-Identifier: GPL-3.0-only
import AppKit

/// Watch-page navigation. The browser toolbar continues to own the address.
final class WatchBar: NSView {
    let sidebar = NSButton(title: "Up next", target: nil, action: nil)
    let original = NSButton(title: "Watch view", target: nil, action: nil)
    let search = NSSearchField()
    var onNavigate: (String) -> Void = { _ in }

    override init(frame: NSRect) {
        super.init(frame: frame)
        let home = NSButton(title: "YouTube", target: self, action: #selector(openHome))
        home.image = NSImage(systemSymbolName: "play.rectangle.fill", accessibilityDescription: nil)?
            .withSymbolConfiguration(NSImage.SymbolConfiguration(paletteColors: [.white, .systemRed]))
        home.imagePosition = .imageLeading
        home.isBordered = false
        home.font = .systemFont(ofSize: 17, weight: .bold)
        home.toolTip = "YouTube home"
        search.placeholderString = "Search YouTube"
        search.setAccessibilityLabel("Search YouTube")
        search.sendsWholeSearchString = true
        search.sendsSearchStringImmediately = false
        search.target = self
        search.action = #selector(submit)
        search.controlSize = .large
        sidebar.image = NSImage(systemSymbolName: "sidebar.right", accessibilityDescription: nil)
        sidebar.imagePosition = .imageLeading
        for button in [sidebar, original] { button.bezelStyle = .rounded }
        let actions = NSStackView(views: [original, sidebar])
        actions.spacing = 8
        for view in [home, search, actions] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        let center = search.centerXAnchor.constraint(equalTo: centerXAnchor)
        center.priority = .defaultLow
        let width = search.widthAnchor.constraint(equalToConstant: 490)
        width.priority = .defaultHigh
        NSLayoutConstraint.activate([
            home.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 16), home.centerYAnchor.constraint(equalTo: centerYAnchor),
            actions.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -14), actions.centerYAnchor.constraint(equalTo: centerYAnchor),
            search.leadingAnchor.constraint(greaterThanOrEqualTo: home.trailingAnchor, constant: 12),
            search.trailingAnchor.constraint(lessThanOrEqualTo: actions.leadingAnchor, constant: -12),
            search.centerYAnchor.constraint(equalTo: centerYAnchor), center, width
        ])
        original.isHidden = true
    }
    required init?(coder: NSCoder) { nil }
    @objc private func openHome() { onNavigate("https://www.youtube.com/") }
    @objc private func submit() {
        let text = search.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        if let url = URL(string: text), MediaPane.watchURL(url) != nil { onNavigate(url.absoluteString); return }
        var parts = URLComponents(string: "https://www.youtube.com/results")!
        parts.queryItems = [URLQueryItem(name: "search_query", value: text)]
        // URLSearchParams treats a literal '+' as a space.
        parts.percentEncodedQuery = parts.percentEncodedQuery?.replacingOccurrences(of: "+", with: "%2B")
        if let url = parts.url { onNavigate(url.absoluteString) }
    }
}
