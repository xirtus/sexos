// SPDX-License-Identifier: GPL-3.0-only
import AppKit
import AVKit

/// Presents publicly available streams in the tab while the Rust renderer owns the document.
final class MediaPane: NSView {
    private let video = AVPlayerView()
    private let message = NSTextField(labelWithString: "")
    private let close = NSButton()
    private let watchStream = WatchStream()
    private var embed: WatchEmbed?
    private var embedFailure: String?
    private var observation: NSKeyValueObservation?
    private var pictureObservation: NSKeyValueObservation?
    private var request = UUID()
    private var currentStart = 0
    private var current: URL?
    var didResize: () -> Void = {}
    private var size: NSLayoutConstraint!
    private var collapsed: NSLayoutConstraint!

    override init(frame: NSRect) {
        super.init(frame: frame)
        for view in [video, message, close] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        video.controlsStyle = .inline
        video.showsFullScreenToggleButton = true
        message.alignment = .center
        message.lineBreakMode = .byWordWrapping
        message.maximumNumberOfLines = 3
        message.textColor = .white
        close.image = NSImage(systemSymbolName: "xmark.circle.fill", accessibilityDescription: "Close video")
        close.bezelStyle = .circular
        close.target = self
        close.action = #selector(dismiss)
        wantsLayer = true
        layer?.backgroundColor = NSColor.black.cgColor
        NSLayoutConstraint.activate([
            video.leadingAnchor.constraint(equalTo: leadingAnchor), video.trailingAnchor.constraint(equalTo: trailingAnchor),
            video.topAnchor.constraint(equalTo: topAnchor), video.bottomAnchor.constraint(equalTo: bottomAnchor),
            message.centerXAnchor.constraint(equalTo: video.centerXAnchor), message.centerYAnchor.constraint(equalTo: centerYAnchor),
            message.widthAnchor.constraint(lessThanOrEqualTo: video.widthAnchor, multiplier: 0.85),
            close.trailingAnchor.constraint(equalTo: video.trailingAnchor, constant: -8), close.topAnchor.constraint(equalTo: topAnchor, constant: 6)
        ])
        isHidden = true
    }
    required init?(coder: NSCoder) { nil }

    func attach(to parent: NSView, below bar: NSView) {
        translatesAutoresizingMaskIntoConstraints = false
        parent.addSubview(self)
        size = heightAnchor.constraint(equalToConstant: 0)
        collapsed = heightAnchor.constraint(equalToConstant: 0)
        NSLayoutConstraint.activate([topAnchor.constraint(equalTo: bar.bottomAnchor), collapsed])
        layer?.cornerRadius = 9
        layer?.masksToBounds = true
    }
    func updateHeight(contentHeight: CGFloat, columnWidth: CGFloat) {
        let next = max(0, min(columnWidth * 9 / 16, contentHeight * 0.64))
        if size.constant != next { size.constant = next }
    }
    var displayHeight: CGFloat { isHidden ? 0 : size.constant }
    private func visible(_ show: Bool) {
        size.isActive = false
        collapsed.isActive = false
        (show ? size : collapsed).isActive = true
        isHidden = !show
        superview?.layoutSubtreeIfNeeded()
        didResize()
    }
    @objc private func dismiss() {
        stop()
        visible(false)
    }
    func stop() {
        request = UUID()
        watchStream.cancel()
        embed?.stop()
        embed?.removeFromSuperview()
        embed = nil
        embedFailure = nil
        observation = nil
        pictureObservation = nil
        video.player?.pause()
        video.player = nil
    }
    // Restrict the external resolver to a canonical, public watch URL. Discard
    // account, playlist, and tracking parameters before starting a process.
    static func watchURL(_ url: URL) -> URL? {
        guard ["https", "http"].contains(url.scheme?.lowercased() ?? ""),
              let host = url.host?.lowercased(), url.user == nil, url.password == nil else { return nil }
        let id: String?
        let path = url.pathComponents
        if host == "youtu.be" && path.count == 2 {
            id = path.last
        } else if ["youtube.com","www.youtube.com","m.youtube.com"].contains(host) {
            if url.path == "/watch" { id = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems?.first { $0.name == "v" }?.value }
            else if path.count == 3 && ["shorts","live"].contains(path[1]) { id = path.last }
            else { return nil }
        } else { return nil }
        guard let id, id.utf8.count == 11, id.range(of: "^[A-Za-z0-9_-]{11}$", options: .regularExpression) != nil else { return nil }
        return URL(string: "https://www.youtube.com/watch?v=" + id)
    }
    static func startSeconds(_ url: URL) -> Int {
        let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
        let value = items.first { $0.name == "t" || $0.name == "start" }?.value ?? ""
        if let seconds = Int(value) { return (0...604800).contains(seconds) ? seconds : 0 }
        guard !value.isEmpty, value.count < 16 else { return 0 }
        var total = 0, number = 0, hasNumber = false
        for byte in value.utf8 {
            if (48...57).contains(byte) {
                hasNumber = true
                number = number * 10 + Int(byte - 48)
                if number > 604800 { return 0 }
            } else {
                guard hasNumber, let unit = [UInt8(104): 3600, 109: 60, 115: 1][byte] else { return 0 }
                total += number * unit
                hasNumber = false
                number = 0
            }
        }
        return !hasNumber && total <= 604800 ? total : 0
    }
    func navigate(to address: String, reload: Bool = false) {
        let url = URL(string: address)
        let watch = url.flatMap(Self.watchURL)
        let direct = url.flatMap { candidate -> URL? in
            guard ["http","https"].contains(candidate.scheme?.lowercased() ?? ""),
                  ["m3u8","mp4","m4v","mov","mp3","m4a"].contains(candidate.pathExtension.lowercased()) else { return nil }
            return candidate
        }
        let target = watch ?? direct
        let start = watch == nil ? 0 : (url.map(Self.startSeconds) ?? 0)
        guard target != current || start != currentStart || reload else { return }
        currentStart = start
        current = target
        stop()
        visible(target != nil)
        guard let target else { return }
        message.stringValue = "Loading video…"
        message.isHidden = false
        if let watch {
            resolve(watch, refresh: false)
        } else {
            present(AVPlayerItem(url: target), audioOnly: ["mp3", "m4a"].contains(target.pathExtension.lowercased()))
        }
    }
    func preferOfficialPlayer(for id: String) {
        guard let watch = current, watch == URL(string:"https://www.youtube.com/watch?v=" + id),
              !isHidden, embed == nil, embedFailure == nil, video.player == nil else { return }
        watchStream.cancel()
        showEmbed(watch, tryNativeOnError: true)
    }
    private func resolve(_ watch: URL, refresh: Bool) {
        let generation = request
        watchStream.resolve(watch, refresh: refresh) { [weak self] result in
            guard let self, self.request == generation else { return }
            switch result {
            case .success(let item): self.present(item, retry: refresh ? nil : watch)
            case .failure(let error):
                if let reason = self.embedFailure {
                    self.message.stringValue = reason + " " + error.localizedDescription
                    self.message.isHidden = false
                } else { self.showEmbed(watch) }
            }
        }
    }
    private func showEmbed(_ watch: URL, tryNativeOnError: Bool = false) {
        guard let id = URLComponents(url: watch, resolvingAgainstBaseURL: false)?.queryItems?.first(where: { $0.name == "v" })?.value else { return }
        observation = nil
        pictureObservation = nil
        video.player?.pause()
        video.player = nil
        let player = WatchEmbed()
        embed = player
        player.translatesAutoresizingMaskIntoConstraints = false
        addSubview(player, positioned: .above, relativeTo: video)
        NSLayoutConstraint.activate([player.topAnchor.constraint(equalTo: video.topAnchor), player.bottomAnchor.constraint(equalTo: video.bottomAnchor),
                                     player.leadingAnchor.constraint(equalTo: video.leadingAnchor), player.trailingAnchor.constraint(equalTo: video.trailingAnchor)])
        message.isHidden = true
        player.onState = { [weak self, weak player] state in
            guard let self, player === self.embed else { return }
            if case .failed(let reason) = state {
                self.embedFailure = reason
                if tryNativeOnError {
                    self.embed = nil
                    player?.stop()
                    player?.removeFromSuperview()
                    self.message.stringValue = "Checking native playback…"
                    self.message.isHidden = false
                    self.resolve(watch, refresh: false)
                    return
                }
                self.message.stringValue = reason
                self.message.isHidden = false
            } else { self.message.isHidden = true }
        }
        player.load(videoID: id, autoplay: true, startSeconds: Double(currentStart))
    }
    private func present(_ item: AVPlayerItem, audioOnly: Bool = false, retry: URL? = nil) {
        item.preferredMaximumResolution = CGSize(width: 1920, height: 1080)
        let player = AVPlayer(playerItem: item)
        video.player = player
        let generation = request
        let start = currentStart
        pictureObservation = video.observe(\.isReadyForDisplay, options: [.initial, .new]) { [weak self] view, _ in
            DispatchQueue.main.async {
                guard let self, self.request == generation, view.isReadyForDisplay else { return }
                self.message.isHidden = true
            }
        }
        observation = item.observe(\.status, options: [.initial, .new]) { [weak self] item, _ in
            DispatchQueue.main.async {
                guard let self, self.request == generation, self.video.player?.currentItem === item else { return }
                if item.status == .failed {
                    if let retry {
                        self.observation = nil
                        self.resolve(retry, refresh: true)
                        return
                    }
                    if self.embedFailure == nil, let watch = self.current.flatMap(Self.watchURL) {
                        self.showEmbed(watch)
                        return
                    }
                    self.message.stringValue = item.error?.localizedDescription ?? "Couldn’t play this video."
                    self.message.isHidden = false
                } else if item.status == .readyToPlay {
                    self.message.stringValue = "Waiting for the first video frame…"
                    self.message.isHidden = audioOnly || self.video.isReadyForDisplay
                    if start > 0 { player.seek(to: CMTime(seconds: Double(start), preferredTimescale: 600)) }
                    player.play()
                }
            }
        }
    }
}
