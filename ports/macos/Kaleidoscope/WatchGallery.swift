// SPDX-License-Identifier: GPL-3.0-only
import AppKit
import ImageIO

struct WatchItem: Decodable, Equatable {
    let id: String
    let title: String
    let channel: String
    let thumbnail: String
    let description: String?
    let views: String?
    let published: String?
    let duration: String?
}

private func thumbnailURL(_ raw: String) -> URL? {
    guard let url = URL(string: raw), url.scheme?.lowercased() == "https",
          let host = url.host?.lowercased(), url.user == nil, url.password == nil,
          url.port == nil || url.port == 443,
          ["i.ytimg.com", "i1.ytimg.com", "i2.ytimg.com", "i3.ytimg.com", "i4.ytimg.com", "img.youtube.com"].contains(host)
    else { return nil }
    return url
}

private final class ThumbnailSession: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
                    completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

private final class GalleryDocument: NSView {
    override var isFlipped: Bool { true }
}

private final class WatchRow: NSView {
    let picture = NSImageView()
    let action = NSButton()
    private let select: () -> Void

    init(_ item: WatchItem, search: Bool, select: @escaping () -> Void) {
        self.select = select
        super.init(frame: .zero)
        picture.wantsLayer = true
        picture.layer?.backgroundColor = NSColor.quaternaryLabelColor.cgColor
        picture.layer?.cornerRadius = 5
        picture.layer?.masksToBounds = true
        picture.imageScaling = .scaleProportionallyUpOrDown
        picture.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        picture.setContentCompressionResistancePriority(.defaultLow, for: .vertical)
        picture.setContentHuggingPriority(.defaultLow, for: .horizontal)
        let title = NSTextField(wrappingLabelWithString: item.title)
        title.font = .systemFont(ofSize: search ? 18 : 13, weight: .semibold)
        title.maximumNumberOfLines = 2
        title.lineBreakMode = .byTruncatingTail
        let channel = NSTextField(labelWithString: item.channel)
        channel.font = .systemFont(ofSize: search ? 13 : 11)
        channel.textColor = .secondaryLabelColor
        channel.lineBreakMode = .byTruncatingTail
        var labels = [title]
        if search {
            let facts = [item.views, item.published].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
            if !facts.isEmpty {
                let metadata = NSTextField(labelWithString: facts)
                metadata.font = .systemFont(ofSize: 12)
                metadata.textColor = .secondaryLabelColor
                metadata.lineBreakMode = .byTruncatingTail
                labels.append(metadata)
            }
        }
        if !item.channel.isEmpty { labels.append(channel) }
        if search, let value = item.description, !value.isEmpty {
            let snippet = NSTextField(wrappingLabelWithString: value)
            snippet.font = .systemFont(ofSize: 12)
            snippet.textColor = .secondaryLabelColor
            snippet.maximumNumberOfLines = 2
            snippet.lineBreakMode = .byWordWrapping
            labels.append(snippet)
        }
        let details = NSStackView(views: labels)
        details.orientation = .vertical
        details.alignment = .leading
        details.spacing = 4
        for view in [picture, details, action] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        action.title = ""
        action.isBordered = false
        action.setButtonType(.momentaryChange)
        action.target = self
        action.action = #selector(activate)
        action.toolTip = item.title
        action.setAccessibilityLabel([item.title, item.channel].filter { !$0.isEmpty }.joined(separator: ", "))
        for label in labels {
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            if search { label.widthAnchor.constraint(equalTo: details.widthAnchor).isActive = true }
            else { label.widthAnchor.constraint(lessThanOrEqualTo: details.widthAnchor).isActive = true }
        }
        if search, let duration = item.duration, !duration.isEmpty {
            let badge = NSTextField(labelWithString: " " + duration + " ")
            badge.textColor = .white
            badge.backgroundColor = .black.withAlphaComponent(0.8)
            badge.drawsBackground = true
            badge.font = .monospacedDigitSystemFont(ofSize: 11, weight: .semibold)
            badge.translatesAutoresizingMaskIntoConstraints = false
            addSubview(badge, positioned: .below, relativeTo: action)
            NSLayoutConstraint.activate([badge.trailingAnchor.constraint(equalTo: picture.trailingAnchor, constant: -5),
                                         badge.bottomAnchor.constraint(equalTo: picture.bottomAnchor, constant: -5)])
        }
        if search {
            let preferred = picture.widthAnchor.constraint(equalTo: widthAnchor, multiplier: 0.35)
            preferred.priority = .init(850)
            NSLayoutConstraint.activate([preferred, picture.widthAnchor.constraint(lessThanOrEqualToConstant: 300),
                                        heightAnchor.constraint(greaterThanOrEqualTo: picture.heightAnchor, constant: 12),
                                        heightAnchor.constraint(greaterThanOrEqualTo: details.heightAnchor, constant: 12)])
        } else {
            NSLayoutConstraint.activate([heightAnchor.constraint(equalToConstant: 72),
                                        picture.widthAnchor.constraint(equalTo: widthAnchor, multiplier: 0.39)])
        }
        NSLayoutConstraint.activate([
            picture.leadingAnchor.constraint(equalTo: leadingAnchor),
            picture.centerYAnchor.constraint(equalTo: centerYAnchor),
            picture.heightAnchor.constraint(equalTo: picture.widthAnchor, multiplier: 9.0/16.0),
            details.leadingAnchor.constraint(equalTo: picture.trailingAnchor, constant: 9),
            details.trailingAnchor.constraint(equalTo: trailingAnchor),
            search ? details.topAnchor.constraint(equalTo: topAnchor, constant: 9) : details.centerYAnchor.constraint(equalTo: centerYAnchor),
            action.leadingAnchor.constraint(equalTo: leadingAnchor), action.trailingAnchor.constraint(equalTo: trailingAnchor),
            action.topAnchor.constraint(equalTo: topAnchor), action.bottomAnchor.constraint(equalTo: bottomAnchor)
        ])
    }
    required init?(coder: NSCoder) { nil }
    @objc private func activate() { select() }
}

final class WatchGallery: NSView {
    var onSelect: (String) -> Void = { _ in }
    var onAvailabilityChanged: (Bool) -> Void = { _ in }

    private let rows = NSStackView()
    private let scroll = NSScrollView()
    private let cache = NSCache<NSURL, NSImage>()
    private let session: URLSession
    private var items: [WatchItem] = []
    private var pending: [URL] = []
    private var pictures: [URL: [NSImageView]] = [:]
    private var active: [URL: URLSessionDownloadTask] = [:]
    private var generation = 0

    private let search: Bool
    override convenience init(frame: NSRect) { self.init(frame: frame, search: false) }

    init(frame: NSRect, search: Bool) {
        self.search = search
        let config = URLSessionConfiguration.ephemeral
        config.httpShouldSetCookies = false
        config.httpCookieStorage = nil
        config.urlCredentialStorage = nil
        config.urlCache = nil
        config.timeoutIntervalForRequest = 8
        config.timeoutIntervalForResource = 15
        config.httpMaximumConnectionsPerHost = 3
        session = URLSession(configuration: config, delegate: ThumbnailSession(), delegateQueue: nil)
        super.init(frame: frame)
        cache.totalCostLimit = 8 * 1024 * 1024
        cache.countLimit = 64
        wantsLayer = true
        layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        let document = GalleryDocument()
        rows.orientation = .vertical
        rows.alignment = .leading
        rows.spacing = search ? 10 : 7
        for view in [scroll, document, rows] { view.translatesAutoresizingMaskIntoConstraints = false }
        addSubview(scroll)
        scroll.documentView = document
        document.addSubview(rows)
        if search {
            let fill = rows.widthAnchor.constraint(equalTo: document.widthAnchor, constant: -36)
            fill.priority = .init(900)
            NSLayoutConstraint.activate([fill, rows.widthAnchor.constraint(lessThanOrEqualToConstant: 1024),
                                        rows.centerXAnchor.constraint(equalTo: document.centerXAnchor)])
        } else {
            NSLayoutConstraint.activate([rows.leadingAnchor.constraint(equalTo: document.leadingAnchor, constant: 10),
                                        rows.trailingAnchor.constraint(equalTo: document.trailingAnchor, constant: -10)])
        }
        NSLayoutConstraint.activate([
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor), scroll.trailingAnchor.constraint(equalTo: trailingAnchor),
            scroll.topAnchor.constraint(equalTo: topAnchor), scroll.bottomAnchor.constraint(equalTo: bottomAnchor),
            document.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor),
            document.leadingAnchor.constraint(equalTo: scroll.contentView.leadingAnchor),
            document.topAnchor.constraint(equalTo: scroll.contentView.topAnchor),
            rows.topAnchor.constraint(equalTo: document.topAnchor, constant: 8),
            rows.bottomAnchor.constraint(equalTo: document.bottomAnchor, constant: -8)
        ])
    }
    required init?(coder: NSCoder) { nil }
    deinit { session.invalidateAndCancel() }
    override var wantsUpdateLayer: Bool { true }
    override func updateLayer() { layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor }
    override func viewDidChangeEffectiveAppearance() { super.viewDidChangeEffectiveAppearance(); needsDisplay = true }

    func preview(for id: String) -> (title: String, channel: String, image: NSImage?)? {
        guard let item = items.first(where: { $0.id == id }) else { return nil }
        let image = thumbnailURL(item.thumbnail).flatMap { cache.object(forKey: $0 as NSURL) }
        return (item.title, item.channel, image)
    }

    func update(_ data: Data) {
        let decoded = data.count <= 256 * 1024 ? (try? JSONDecoder().decode([WatchItem].self, from: data)) : nil
        update(items: decoded ?? [])
    }

    @discardableResult func update(items decoded: [WatchItem]) -> Bool {
        var seen = Set<String>()
        let next = Array(decoded.filter {
            $0.id.utf8.count == 11 && $0.id.range(of: "^[A-Za-z0-9_-]{11}$", options: .regularExpression) != nil
                && !$0.title.isEmpty && seen.insert($0.id).inserted
        }.prefix(32))
        guard next != items else { return !next.isEmpty }
        generation += 1
        let wasEmpty = items.isEmpty
        items = next
        active.values.forEach { $0.cancel() }
        active.removeAll()
        pending.removeAll()
        pictures.removeAll()
        for view in rows.arrangedSubviews { rows.removeArrangedSubview(view); view.removeFromSuperview() }
        for item in next {
            let row = WatchRow(item, search: search) { [weak self] in self?.onSelect("https://www.youtube.com/watch?v=" + item.id) }
            rows.addArrangedSubview(row)
            row.widthAnchor.constraint(equalTo: rows.widthAnchor).isActive = true
            guard let url = thumbnailURL(item.thumbnail) else { continue }
            if let image = cache.object(forKey: url as NSURL) { row.picture.image = image; continue }
            if pictures[url] == nil { pending.append(url) }
            pictures[url, default: []].append(row.picture)
        }
        scroll.contentView.scroll(to: .zero)
        if wasEmpty != next.isEmpty { onAvailabilityChanged(!next.isEmpty) }
        loadNext()
        return !next.isEmpty
    }

    private func loadNext() {
        while active.count < 3 && !pending.isEmpty {
            let url = pending.removeFirst(), token = generation
            let task = session.downloadTask(with: url) { [weak self] file, response, error in
                var bitmap: CGImage?
                if error == nil, let file, let http = response as? HTTPURLResponse, http.statusCode == 200,
                   http.mimeType?.hasPrefix("image/") == true,
                   let length = try? file.resourceValues(forKeys: [.fileSizeKey]).fileSize, length <= 2 * 1024 * 1024,
                   let source = CGImageSourceCreateWithURL(file as CFURL, nil) {
                    bitmap = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                        kCGImageSourceCreateThumbnailFromImageAlways: true,
                        kCGImageSourceCreateThumbnailWithTransform: true,
                        kCGImageSourceThumbnailMaxPixelSize: 320
                    ] as CFDictionary)
                }
                let result = bitmap
                DispatchQueue.main.async {
                    guard let self, self.generation == token else { return }
                    self.active.removeValue(forKey: url)
                    if let result {
                        let image = NSImage(cgImage: result, size: .zero)
                        self.cache.setObject(image, forKey: url as NSURL, cost: result.bytesPerRow * result.height)
                        self.pictures[url]?.forEach { $0.image = image }
                    }
                    self.loadNext()
                }
            }
            active[url] = task
            task.resume()
        }
    }
}
