// SPDX-License-Identifier: GPL-3.0-only
import AppKit
import ImageIO

private struct WatchItem: Decodable, Equatable {
    let id: String
    let title: String
    let channel: String
    let thumbnail: String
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

    init(_ item: WatchItem, select: @escaping () -> Void) {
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
        title.font = .systemFont(ofSize: 13, weight: .semibold)
        title.maximumNumberOfLines = 2
        title.lineBreakMode = .byTruncatingTail
        let channel = NSTextField(labelWithString: item.channel)
        channel.font = .systemFont(ofSize: 11)
        channel.textColor = .secondaryLabelColor
        channel.lineBreakMode = .byTruncatingTail
        let details = NSStackView(views: [title, channel])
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
        for label in [title, channel] {
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            label.widthAnchor.constraint(lessThanOrEqualTo: details.widthAnchor).isActive = true
        }
        NSLayoutConstraint.activate([
            heightAnchor.constraint(equalToConstant: 72),
            picture.leadingAnchor.constraint(equalTo: leadingAnchor),
            picture.centerYAnchor.constraint(equalTo: centerYAnchor),
            picture.widthAnchor.constraint(equalTo: widthAnchor, multiplier: 0.39),
            picture.heightAnchor.constraint(equalTo: picture.widthAnchor, multiplier: 9.0/16.0),
            details.leadingAnchor.constraint(equalTo: picture.trailingAnchor, constant: 9),
            details.trailingAnchor.constraint(equalTo: trailingAnchor),
            details.centerYAnchor.constraint(equalTo: centerYAnchor),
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

    override init(frame: NSRect) {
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
        rows.spacing = 7
        for view in [scroll, document, rows] { view.translatesAutoresizingMaskIntoConstraints = false }
        addSubview(scroll)
        scroll.documentView = document
        document.addSubview(rows)
        NSLayoutConstraint.activate([
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor), scroll.trailingAnchor.constraint(equalTo: trailingAnchor),
            scroll.topAnchor.constraint(equalTo: topAnchor), scroll.bottomAnchor.constraint(equalTo: bottomAnchor),
            document.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor),
            document.leadingAnchor.constraint(equalTo: scroll.contentView.leadingAnchor),
            document.topAnchor.constraint(equalTo: scroll.contentView.topAnchor),
            rows.leadingAnchor.constraint(equalTo: document.leadingAnchor, constant: 10),
            rows.trailingAnchor.constraint(equalTo: document.trailingAnchor, constant: -10),
            rows.topAnchor.constraint(equalTo: document.topAnchor, constant: 8),
            rows.bottomAnchor.constraint(equalTo: document.bottomAnchor, constant: -8)
        ])
    }
    required init?(coder: NSCoder) { nil }
    deinit { session.invalidateAndCancel() }

    func preview(for id: String) -> (title: String, channel: String, image: NSImage?)? {
        guard let item = items.first(where: { $0.id == id }) else { return nil }
        let image = thumbnailURL(item.thumbnail).flatMap { cache.object(forKey: $0 as NSURL) }
        return (item.title, item.channel, image)
    }

    func update(_ data: Data) {
        let decoded = data.count <= 256 * 1024 ? (try? JSONDecoder().decode([WatchItem].self, from: data)) : nil
        var seen = Set<String>()
        let next = Array((decoded ?? []).filter {
            $0.id.utf8.count == 11 && $0.id.range(of: "^[A-Za-z0-9_-]{11}$", options: .regularExpression) != nil
                && !$0.title.isEmpty && seen.insert($0.id).inserted
        }.prefix(32))
        guard next != items else { return }
        generation += 1
        let wasEmpty = items.isEmpty
        items = next
        active.values.forEach { $0.cancel() }
        active.removeAll()
        pending.removeAll()
        pictures.removeAll()
        for view in rows.arrangedSubviews { rows.removeArrangedSubview(view); view.removeFromSuperview() }
        for item in next {
            let row = WatchRow(item) { [weak self] in self?.onSelect("https://www.youtube.com/watch?v=" + item.id) }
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
