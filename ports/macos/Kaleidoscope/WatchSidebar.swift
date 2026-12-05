// SPDX-License-Identifier: GPL-3.0-only
import AppKit

final class WatchSidebar: NSView {
    let gallery = WatchGallery(frame: .zero)
    private let chat = WatchChat()
    private let reopen = NSButton(title: "Show live chat", target: nil, action: nil)
    private let empty = NSTextField(wrappingLabelWithString: "")
    private var selectedID: String?
    private var live = false
    private var collapsed = false
    private var hasItems = false
    private var runningChat: String?
    private var chatHeight: NSLayoutConstraint!

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        layer?.masksToBounds = true
        let title = NSTextField(labelWithString: "Up next")
        title.font = .systemFont(ofSize: 17, weight: .bold)
        empty.font = .systemFont(ofSize: 12)
        empty.textColor = .secondaryLabelColor
        reopen.bezelStyle = .rounded
        reopen.target = self
        reopen.action = #selector(showChat)
        let header = NSStackView(views: [title, reopen])
        header.spacing = 14
        for view in [chat, header, gallery, empty] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        chatHeight = chat.heightAnchor.constraint(equalToConstant: 0)
        NSLayoutConstraint.activate([
            chat.topAnchor.constraint(equalTo: topAnchor, constant: 8), chat.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 8),
            chat.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8), chatHeight,
            header.topAnchor.constraint(equalTo: chat.bottomAnchor, constant: 10),
            header.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            header.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -8),
            gallery.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 5), gallery.bottomAnchor.constraint(equalTo: bottomAnchor),
            gallery.leadingAnchor.constraint(equalTo: leadingAnchor), gallery.trailingAnchor.constraint(equalTo: trailingAnchor),
            empty.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            empty.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -8),
            empty.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 16)
        ])
        gallery.onAvailabilityChanged = { [weak self] available in self?.hasItems = available; self?.empty.isHidden = available }
        chat.onDismiss = { [weak self] in self?.collapsed = true; self?.syncChat() }
        syncChat()
    }
    required init?(coder: NSCoder) { nil }

    func select(_ id: String?) {
        guard selectedID != id else { return }
        selectedID = id
        collapsed = false
        live = false
        gallery.update(Data("[]".utf8))
        empty.stringValue = "Loading suggestions…"
        syncChat()
    }
    func setLive(_ flag: Bool) { live = flag; syncChat() }
    func finishLoading() { if !hasItems { empty.stringValue = "No suggestions available." } }
    @objc private func showChat() { collapsed = false; syncChat() }
    func syncChat() {
        let shouldShow = live && !collapsed && !isHidden
        reopen.isHidden = !live || !collapsed
        chat.isHidden = !shouldShow
        let id = shouldShow ? selectedID : nil
        if id != runningChat {
            runningChat = id
            if let id { chat.load(videoID: id) } else { chat.stop() }
        }
        updateHeight()
    }
    private func updateHeight() {
        let height = chat.isHidden ? 0 : min(410, max(100, (bounds.height * 0.49).rounded()))
        if chatHeight.constant != height { chatHeight.constant = height }
    }
    override func layout() { super.layout(); updateHeight() }
}
