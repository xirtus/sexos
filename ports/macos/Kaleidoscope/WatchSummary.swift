// SPDX-License-Identifier: GPL-3.0-only
import AppKit

/// Interim details for the selected video while the watch webpage loads.
final class WatchSummary: NSView {
    var onShowPage: (() -> Void)? {
        didSet { showPageButton.isHidden = onShowPage == nil }
    }

    private let scroll = NSScrollView()
    private let thumbnail = NSImageView()
    private let titleLabel = NSTextField(wrappingLabelWithString: "")
    private let channelLabel = NSTextField(labelWithString: "")
    private let viewsLabel = NSTextField(labelWithString: "")
    private let descriptionLabel = NSTextField(wrappingLabelWithString: "")
    private let showPageButton = NSButton(title: "Show webpage", target: nil, action: nil)
    private var videoID: String?

    private final class DocumentView: NSView {
        override var isFlipped: Bool { true }
    }

    override init(frame: NSRect = .zero) {
        super.init(frame: frame)
        setAccessibilityIdentifier("WatchSummary")
        wantsLayer = true

        thumbnail.translatesAutoresizingMaskIntoConstraints = false
        thumbnail.imageScaling = .scaleProportionallyUpOrDown
        thumbnail.imageAlignment = .alignTop
        thumbnail.setAccessibilityElement(false)
        thumbnail.isHidden = true

        titleLabel.font = .systemFont(ofSize: 20, weight: .semibold)
        titleLabel.maximumNumberOfLines = 0
        channelLabel.font = .systemFont(ofSize: 13, weight: .medium)
        viewsLabel.font = .systemFont(ofSize: 12)
        viewsLabel.textColor = .secondaryLabelColor
        descriptionLabel.font = .systemFont(ofSize: 13)
        descriptionLabel.maximumNumberOfLines = 0
        descriptionLabel.textColor = .secondaryLabelColor
        descriptionLabel.isSelectable = true
        for label in [titleLabel, channelLabel, viewsLabel, descriptionLabel] {
            label.isHidden = true
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        }

        showPageButton.bezelStyle = .rounded
        showPageButton.controlSize = .small
        showPageButton.target = self
        showPageButton.action = #selector(showPage)
        showPageButton.isHidden = true

        let details = NSStackView(views: [titleLabel, channelLabel, viewsLabel, descriptionLabel, showPageButton])
        details.orientation = .vertical
        details.alignment = .leading
        details.distribution = .fill
        details.spacing = 5
        details.setCustomSpacing(11, after: viewsLabel)
        details.setCustomSpacing(10, after: descriptionLabel)

        let row = NSStackView(views: [thumbnail, details])
        row.translatesAutoresizingMaskIntoConstraints = false
        row.orientation = .horizontal
        row.alignment = .top
        row.distribution = .fill
        row.spacing = 16

        scroll.translatesAutoresizingMaskIntoConstraints = false
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        addSubview(scroll)

        let document = DocumentView()
        document.translatesAutoresizingMaskIntoConstraints = false
        scroll.documentView = document
        document.addSubview(row)
        let clip = scroll.contentView
        NSLayoutConstraint.activate([
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: trailingAnchor),
            scroll.topAnchor.constraint(equalTo: topAnchor),
            scroll.bottomAnchor.constraint(equalTo: bottomAnchor),
            document.leadingAnchor.constraint(equalTo: clip.leadingAnchor),
            document.topAnchor.constraint(equalTo: clip.topAnchor),
            document.widthAnchor.constraint(equalTo: clip.widthAnchor),
            row.leadingAnchor.constraint(equalTo: document.leadingAnchor, constant: 18),
            row.trailingAnchor.constraint(equalTo: document.trailingAnchor, constant: -18),
            row.topAnchor.constraint(equalTo: document.topAnchor, constant: 14),
            row.bottomAnchor.constraint(equalTo: document.bottomAnchor, constant: -16),
            titleLabel.widthAnchor.constraint(lessThanOrEqualTo: details.widthAnchor),
            channelLabel.widthAnchor.constraint(lessThanOrEqualTo: details.widthAnchor),
            viewsLabel.widthAnchor.constraint(lessThanOrEqualTo: details.widthAnchor),
            descriptionLabel.widthAnchor.constraint(lessThanOrEqualTo: details.widthAnchor),
        ])
        // Hidden arranged views collapse. Non-required image sizing leaves
        // the summary usable in a narrow split view.
        for constraint in [
            thumbnail.widthAnchor.constraint(equalToConstant: 168),
            thumbnail.heightAnchor.constraint(equalToConstant: 95),
        ] {
            constraint.priority = NSLayoutConstraint.Priority(900)
            constraint.isActive = true
        }
    }

    required init?(coder: NSCoder) {
        fatalError("WatchSummary is created programmatically")
    }

    override var wantsUpdateLayer: Bool { true }

    override func updateLayer() {
        effectiveAppearance.performAsCurrentDrawingAppearance {
            layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
        }
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        needsDisplay = true
    }

    func update(id: String, title: String, channel: String, description: String, views: String, image: NSImage?) {
        let changed = videoID != id
        videoID = id
        update(titleLabel, title, reset: changed)
        update(channelLabel, channel, reset: changed)
        update(descriptionLabel, description, reset: changed)
        update(viewsLabel, views, reset: changed)
        if changed || image != nil {
            thumbnail.image = image
            thumbnail.isHidden = image == nil
        }
        if changed {
            scroll.contentView.scroll(to: .zero)
            scroll.reflectScrolledClipView(scroll.contentView)
        }
    }

    private func update(_ label: NSTextField, _ value: String, reset: Bool) {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard reset || !trimmed.isEmpty else { return }
        label.stringValue = trimmed
        label.isHidden = trimmed.isEmpty
    }

    @objc private func showPage() {
        onShowPage?()
    }
}
