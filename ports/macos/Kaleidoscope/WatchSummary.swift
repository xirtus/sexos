// SPDX-License-Identifier: GPL-3.0-only
import AppKit

final class WatchSummary: NSView {
    var onChannel: ((String) -> Void)? { didSet { renderChannel() } }
    var onShowPage: (() -> Void)? { didSet { showPageButton.isHidden = onShowPage == nil } }
    var onRequestComments: ((String) -> Void)? { didSet { commentsButton.isHidden = onRequestComments == nil && commentsStack.arrangedSubviews.isEmpty } }

    private let scroll = NSScrollView()
    private let thumbnail = NSImageView()
    private let titleLabel = NSTextField(wrappingLabelWithString: "")
    private let channelLabel = NSTextField(labelWithString: "")
    private let channelButton = NSButton()
    private let viewsLabel = NSTextField(labelWithString: "")
    private let descriptionLabel = NSTextField(wrappingLabelWithString: "")
    private let descriptionButton = NSButton()
    private let descriptionBox = NSBox()
    private let commentsButton = NSButton()
    private let commentsStack = NSStackView()
    private let commentsStatus = NSTextField(wrappingLabelWithString: "")
    private let retryButton = NSButton()
    private let shareButton = NSButton()
    private let copyButton = NSButton()
    private let showPageButton = NSButton()
    private var sharePicker: NSSharingServicePicker?
    private var videoID: String?
    private var channelID: String?
    private var descriptionText = ""
    private var expandedDescription = false
    private var expandedComments = false
    private var commentState = "idle"

    private final class DocumentView: NSView { override var isFlipped: Bool { true } }

    override init(frame: NSRect = .zero) {
        super.init(frame: frame)
        setAccessibilityIdentifier("WatchSummary")
        wantsLayer = true

        func configure(_ button: NSButton, _ title: String, _ symbol: String, _ action: Selector) {
            button.title = title
            button.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
            button.imagePosition = .imageLeading
            button.bezelStyle = .rounded
            button.controlSize = .large
            button.font = .systemFont(ofSize: 12, weight: .medium)
            button.heightAnchor.constraint(greaterThanOrEqualToConstant: 34).isActive = true
            button.target = self
            button.action = action
            button.setAccessibilityLabel(title)
        }
        configure(shareButton, "Share", "square.and.arrow.up", #selector(share))
        configure(copyButton, "Copy link", "link", #selector(copyLink))
        configure(showPageButton, "Show webpage", "safari", #selector(showPage))
        configure(descriptionButton, "Show more", "chevron.down", #selector(toggleDescription))
        configure(commentsButton, "Comments", "bubble.left.and.bubble.right", #selector(toggleComments))
        configure(retryButton, "Retry comments", "arrow.clockwise", #selector(requestComments))
        for button in [descriptionButton, commentsButton] { button.bezelStyle = .accessoryBarAction }
        showPageButton.isHidden = true
        commentsButton.isHidden = true
        retryButton.isHidden = true

        titleLabel.font = .systemFont(ofSize: 22, weight: .bold)
        channelLabel.font = .systemFont(ofSize: 15, weight: .semibold)
        channelLabel.lineBreakMode = .byTruncatingTail
        channelButton.isBordered = false
        channelButton.alignment = .left
        channelButton.font = channelLabel.font
        channelButton.contentTintColor = .linkColor
        (channelButton.cell as? NSButtonCell)?.lineBreakMode = .byTruncatingTail
        channelButton.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        channelButton.target = self
        channelButton.action = #selector(openChannel)
        channelButton.isHidden = true
        viewsLabel.font = .systemFont(ofSize: 12, weight: .medium)
        descriptionLabel.font = .systemFont(ofSize: 13)
        descriptionLabel.isSelectable = true
        commentsStatus.font = .systemFont(ofSize: 13)
        commentsStatus.textColor = .secondaryLabelColor
        commentsStatus.isHidden = true
        for label in [titleLabel, channelLabel, viewsLabel, descriptionLabel, commentsStatus] {
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        }
        thumbnail.imageScaling = .scaleProportionallyUpOrDown
        thumbnail.setAccessibilityElement(false)
        thumbnail.wantsLayer = true
        thumbnail.layer?.cornerRadius = 7
        thumbnail.layer?.masksToBounds = true
        thumbnail.isHidden = true

        func vertical(_ views: [NSView], _ spacing: CGFloat) -> NSStackView {
            let stack = NSStackView(views: views)
            stack.orientation = .vertical
            stack.alignment = .leading
            stack.spacing = spacing
            return stack
        }
        let heading = vertical([titleLabel, channelLabel, channelButton], 6)
        let header = NSStackView(views: [heading, thumbnail])
        header.alignment = .top
        header.spacing = 14
        let actions = NSStackView(views: [shareButton, copyButton, showPageButton])
        actions.spacing = 7
        let description = vertical([viewsLabel, descriptionLabel, descriptionButton], 6)
        descriptionBox.boxType = .custom
        descriptionBox.titlePosition = .noTitle
        descriptionBox.borderWidth = 0
        descriptionBox.cornerRadius = 10
        descriptionBox.contentViewMargins = .zero
        let panel = NSView()
        descriptionBox.contentView = panel
        panel.addSubview(description)
        description.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            description.leadingAnchor.constraint(equalTo: panel.leadingAnchor, constant: 12),
            description.trailingAnchor.constraint(equalTo: panel.trailingAnchor, constant: -12),
            description.topAnchor.constraint(equalTo: panel.topAnchor, constant: 10),
            description.bottomAnchor.constraint(equalTo: panel.bottomAnchor, constant: -10),
            descriptionLabel.widthAnchor.constraint(equalTo: description.widthAnchor),
            viewsLabel.widthAnchor.constraint(lessThanOrEqualTo: description.widthAnchor)
        ])

        commentsStack.orientation = .vertical
        commentsStack.alignment = .leading
        commentsStack.spacing = 14
        commentsStack.isHidden = true
        let body = vertical([header, actions, descriptionBox, commentsButton, commentsStatus, commentsStack, retryButton], 10)
        let document = DocumentView()
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.documentView = document
        addSubview(scroll)
        document.addSubview(body)
        for view in [scroll, document, body] { view.translatesAutoresizingMaskIntoConstraints = false }
        let wide = [header, descriptionBox, commentsStack, commentsStatus].map { $0.widthAnchor.constraint(equalTo: body.widthAnchor) }
        NSLayoutConstraint.activate(wide + [
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor), scroll.trailingAnchor.constraint(equalTo: trailingAnchor),
            scroll.topAnchor.constraint(equalTo: topAnchor), scroll.bottomAnchor.constraint(equalTo: bottomAnchor),
            document.leadingAnchor.constraint(equalTo: scroll.contentView.leadingAnchor),
            document.topAnchor.constraint(equalTo: scroll.contentView.topAnchor),
            document.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor),
            body.leadingAnchor.constraint(equalTo: document.leadingAnchor, constant: 18),
            body.trailingAnchor.constraint(equalTo: document.trailingAnchor, constant: -18),
            body.topAnchor.constraint(equalTo: document.topAnchor, constant: 14),
            body.bottomAnchor.constraint(equalTo: document.bottomAnchor, constant: -18),
            titleLabel.widthAnchor.constraint(equalTo: heading.widthAnchor),
            channelLabel.widthAnchor.constraint(lessThanOrEqualTo: heading.widthAnchor),
            channelButton.widthAnchor.constraint(lessThanOrEqualTo: heading.widthAnchor)
        ])
        for constraint in [thumbnail.widthAnchor.constraint(equalToConstant: 112), thumbnail.heightAnchor.constraint(equalToConstant: 63)] {
            constraint.priority = .init(900)
            constraint.isActive = true
        }
        renderDescription()
    }
    required init?(coder: NSCoder) { nil }
    override var wantsUpdateLayer: Bool { true }

    override func updateLayer() {
        effectiveAppearance.performAsCurrentDrawingAppearance {
            layer?.backgroundColor = NSColor.controlBackgroundColor.cgColor
            descriptionBox.fillColor = NSColor.labelColor.withAlphaComponent(0.055)
        }
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        needsDisplay = true
    }

    func update(id: String, title: String, channel: String, description: String, views: String, image: NSImage?) {
        let changed = videoID != id
        videoID = id
        if changed {
            channelID = nil
            expandedDescription = false
            expandedComments = false
            commentState = "idle"
            clearComments()
            commentsStatus.stringValue = ""
            copyButton.title = "Copy link"
            sharePicker = nil
        }
        for (label, value) in [(titleLabel, title), (channelLabel, channel), (viewsLabel, views)] {
            let value = value.trimmingCharacters(in: .whitespacesAndNewlines)
            if changed || !value.isEmpty {
                label.stringValue = value
                label.isHidden = value.isEmpty
            }
        }
        if changed || !description.isEmpty { descriptionText = description.trimmingCharacters(in: .whitespacesAndNewlines) }
        if changed || image != nil { thumbnail.image = image; thumbnail.isHidden = image == nil }
        renderChannel()
        renderDescription()
        renderComments()
        if changed { scroll.contentView.scroll(to: .zero); scroll.reflectScrolledClipView(scroll.contentView) }
    }

    func setChannelID(id: String, channelID: String?) {
        guard id == videoID else { return }
        if let channelID, channelID.utf8.count == 24,
           channelID.range(of: "^UC[A-Za-z0-9_-]{22}$", options: .regularExpression) != nil {
            self.channelID = channelID
        } else {
            self.channelID = nil
        }
        renderChannel()
    }

    private func renderChannel() {
        let name = channelLabel.stringValue
        let linked = channelID != nil && onChannel != nil && !name.isEmpty
        channelLabel.isHidden = linked || name.isEmpty
        channelButton.isHidden = !linked
        channelButton.title = name
        channelButton.setAccessibilityLabel("Open \(name) channel")
    }

    @objc private func openChannel() {
        if let channelID { onChannel?(channelID) }
    }

    private var watchURL: URL? {
        guard let id = videoID, id.utf8.count == 11, id.range(of: "^[A-Za-z0-9_-]{11}$", options: .regularExpression) != nil else { return nil }
        return URL(string: "https://www.youtube.com/watch?v=" + id)
    }
    @objc private func share() {
        guard let url = watchURL else { return }
        let picker = NSSharingServicePicker(items: [url])
        sharePicker = picker
        picker.show(relativeTo: shareButton.bounds, of: shareButton, preferredEdge: .minY)
    }
    @objc private func copyLink() {
        guard let url = watchURL else { return }
        let board = NSPasteboard.general
        board.clearContents()
        if board.setString(url.absoluteString, forType: .string) { copyButton.title = "Copied" }
    }
    @objc private func showPage() { onShowPage?() }
    @objc private func toggleDescription() { expandedDescription.toggle(); renderDescription() }

    private func renderDescription() {
        let lines = descriptionText.split(whereSeparator: \.isNewline)
        let preview = lines.prefix(2).joined(separator: " ")
        let long = lines.count > 2 || preview.count > 150
        let prefix = preview.prefix(150)
        let shortened: String
        if preview.count > prefix.count, let space = prefix.lastIndex(where: \.isWhitespace) {
            shortened = String(prefix[..<space])
        } else { shortened = String(prefix) }
        descriptionLabel.stringValue = expandedDescription || !long ? descriptionText : shortened + "…"
        descriptionLabel.isHidden = descriptionText.isEmpty
        descriptionBox.isHidden = descriptionText.isEmpty && viewsLabel.stringValue.isEmpty
        descriptionButton.isHidden = !long
        descriptionButton.title = expandedDescription ? "Show less" : "Show more"
        descriptionButton.setAccessibilityLabel(descriptionButton.title)
        descriptionButton.image = NSImage(systemSymbolName: expandedDescription ? "chevron.up" : "chevron.down", accessibilityDescription: nil)
    }

    private func clearComments() {
        for row in commentsStack.arrangedSubviews { commentsStack.removeArrangedSubview(row); row.removeFromSuperview() }
    }
    @objc private func toggleComments() {
        expandedComments.toggle()
        if expandedComments && commentState == "idle" { requestComments() } else { renderComments() }
    }
    @objc private func requestComments() {
        guard let id = videoID, let request = onRequestComments else { return }
        commentState = "loading"
        renderComments()
        request(id)
    }
    private func renderComments() {
        commentsButton.isHidden = onRequestComments == nil && commentsStack.arrangedSubviews.isEmpty
        commentsButton.setAccessibilityLabel(expandedComments ? "Hide comments" : "Show comments")
        commentsButton.image = NSImage(systemSymbolName: expandedComments ? "chevron.up" : "bubble.left.and.bubble.right", accessibilityDescription: nil)
        commentsStack.isHidden = !expandedComments || commentsStack.arrangedSubviews.isEmpty
        let message: String
        switch commentState {
        case "loading": message = "Loading comments…"
        case "disabled": message = "Comments are turned off for this video."
        case "empty": message = "No comments to show."
        case "error", "unavailable": message = "Comments could not be loaded."
        default: message = ""
        }
        commentsStatus.stringValue = message
        commentsStatus.isHidden = !expandedComments || message.isEmpty
        retryButton.isHidden = !expandedComments || onRequestComments == nil || !["error", "unavailable"].contains(commentState)
    }

    func updateComments(id: String, status: String, items: [(author: String, text: String)]) {
        guard id == videoID else { return }
        clearComments()
        for item in items.prefix(100) where !item.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            let row = NSStackView()
            row.orientation = .vertical
            row.alignment = .leading
            row.spacing = 3
            if !item.author.isEmpty {
                let author = NSTextField(wrappingLabelWithString: item.author)
                author.font = .systemFont(ofSize: 12, weight: .semibold)
                row.addArrangedSubview(author)
                author.widthAnchor.constraint(equalTo: row.widthAnchor).isActive = true
            }
            let text = NSTextField(wrappingLabelWithString: item.text)
            text.isSelectable = true
            text.font = .systemFont(ofSize: 13)
            row.addArrangedSubview(text)
            commentsStack.addArrangedSubview(row)
            row.widthAnchor.constraint(equalTo: commentsStack.widthAnchor).isActive = true
            text.widthAnchor.constraint(equalTo: row.widthAnchor).isActive = true
        }
        if commentsStack.arrangedSubviews.isEmpty {
            switch status.lowercased() {
            case "ready", "ok", "empty": commentState = "empty"
            case "loading", "disabled", "unavailable": commentState = status.lowercased()
            default: commentState = "error"
            }
        } else { commentState = "ready" }
        renderComments()
    }
}
