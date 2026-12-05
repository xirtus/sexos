// SPDX-License-Identifier: GPL-3.0-only
import AppKit

final class WatchSearch: NSView {
    var onSelect: (String) -> Void = { _ in }
    var onShowPage: (() -> Void)? { didSet { showPage.isHidden = onShowPage == nil } }

    private let gallery = WatchGallery(frame: .zero, search: true)
    private let showPage = NSButton(title: "Show webpage", target: nil, action: nil)

    override init(frame: NSRect = .zero) {
        super.init(frame: frame)
        setAccessibilityIdentifier("WatchSearch")
        wantsLayer = true
        gallery.onSelect = { [weak self] url in self?.onSelect(url) }
        showPage.bezelStyle = .rounded
        showPage.image = NSImage(systemSymbolName: "safari", accessibilityDescription: nil)
        showPage.imagePosition = .imageLeading
        showPage.target = self
        showPage.action = #selector(original)
        showPage.isHidden = true
        for view in [gallery, showPage] { view.translatesAutoresizingMaskIntoConstraints = false; addSubview(view) }
        NSLayoutConstraint.activate([
            showPage.topAnchor.constraint(equalTo: topAnchor, constant: 6),
            showPage.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -16),
            gallery.leadingAnchor.constraint(equalTo: leadingAnchor), gallery.trailingAnchor.constraint(equalTo: trailingAnchor),
            gallery.topAnchor.constraint(equalTo: showPage.bottomAnchor, constant: 3), gallery.bottomAnchor.constraint(equalTo: bottomAnchor)
        ])
    }
    required init?(coder: NSCoder) { nil }
    override var wantsUpdateLayer: Bool { true }
    override func updateLayer() { layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor }
    override func viewDidChangeEffectiveAppearance() { super.viewDidChangeEffectiveAppearance(); needsDisplay = true }
    @objc private func original() { onShowPage?() }

    func preview(for id: String) -> (title: String, channel: String, image: NSImage?)? { gallery.preview(for: id) }

    @discardableResult func update(_ data: Data) -> Bool {
        struct Packet: Decodable { let url: String; let items: [WatchItem] }
        guard data.count <= 384 * 1024, let packet = try? JSONDecoder().decode(Packet.self, from: data),
              let parts = URLComponents(string: packet.url), parts.scheme == "https", parts.user == nil, parts.password == nil,
              parts.port == nil, ["www.youtube.com", "m.youtube.com", "youtube.com"].contains(parts.host ?? ""),
              parts.percentEncodedPath == "/results", parts.queryItems?.contains(where: { $0.name == "search_query" && !($0.value ?? "").isEmpty }) == true else {
            gallery.update(items: [])
            return false
        }
        return gallery.update(items: packet.items)
    }
}
