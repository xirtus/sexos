// SPDX-License-Identifier: GPL-3.0-only
import AVFoundation
import Foundation

private struct WatchStreamError: LocalizedError {
    let errorDescription: String?
    init(_ message: String) { errorDescription = message }
}

// Only the active pane owns its resolver and short-lived anonymous playback URLs.
final class WatchStream {
    private enum Source {
        case single(URL)
        case pair(URL, URL)

        var urls: [URL] {
            switch self {
            case .single(let url): return [url]
            case .pair(let video, let audio): return [video, audio]
            }
        }

        @MainActor func item() async throws -> AVPlayerItem {
            switch self {
            case .single(let url):
                return AVPlayerItem(url: url)
            case .pair(let video, let audio):
                let composition = AVMutableComposition()
                for (url, type) in [(video, AVMediaType.video), (audio, AVMediaType.audio)] {
                    try Task.checkCancellation()
                    let asset = AVURLAsset(url: url)
                    guard let source = try await asset.loadTracks(withMediaType: type).first,
                          let destination = composition.addMutableTrack(withMediaType: type, preferredTrackID: kCMPersistentTrackID_Invalid)
                    else { throw WatchStreamError("The public stream is missing its video or audio track.") }
                    let range = try await source.load(.timeRange)
                    guard range.isValid, range.duration.isNumeric, range.duration.seconds > 0 else {
                        throw WatchStreamError("The separate tracks do not have a playable duration.")
                    }
                    try destination.insertTimeRange(range, of: source, at: .zero)
                    if type == .video { destination.preferredTransform = try await source.load(.preferredTransform) }
                }
                return AVPlayerItem(asset: composition)
            }
        }
    }

    private var cache: [URL: (Source, Date)] = [:]
    private var process: Process?
    private var preparation: Task<Void, Never>?
    private var generation = UUID()

    func cancel() {
        generation = UUID()
        preparation?.cancel()
        preparation = nil
        if let process, process.isRunning { process.terminate() }
        process = nil
    }

    private static func expiration(_ url: URL) -> Date? {
        let query = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems
        let path = url.pathComponents
        let part = path.firstIndex(of: "expire").flatMap { path.indices.contains($0 + 1) ? path[$0 + 1] : nil }
        guard let value = query?.first(where: { $0.name == "expire" })?.value ?? part,
              let time = Int64(value), time > 0 else { return nil }
        return Date(timeIntervalSince1970: TimeInterval(time) - 60)
    }

    private static func mediaURL(_ value: Any?) -> URL? {
        guard let text = value as? String, let url = URL(string: text), url.scheme == "https",
              let host = url.host?.lowercased(), url.user == nil, url.password == nil,
              url.port == nil || url.port == 443, host == "googlevideo.com" || host.hasSuffix(".googlevideo.com") else { return nil }
        return url
    }

    private static func source(_ data: Data) -> Source? {
        guard let info = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else { return nil }
        if let formats = info["requested_formats"] as? [[String: Any]],
           let video = formats.first(where: { ($0["vcodec"] as? String ?? "none") != "none" }),
           let audio = formats.first(where: { ($0["acodec"] as? String ?? "none") != "none" }),
           let v = mediaURL(video["url"]), let a = mediaURL(audio["url"]) { return .pair(v, a) }
        if (info["protocol"] as? String)?.hasPrefix("m3u8") == true,
           let url = mediaURL(info["manifest_url"]) { return .single(url) }
        if (info["acodec"] as? String ?? "none") != "none",
           (info["vcodec"] as? String ?? "none") != "none", let url = mediaURL(info["url"]) { return .single(url) }
        return nil
    }

    private static func failure(_ output: Data) -> Error {
        let text = String(decoding: output, as: UTF8.self).lowercased()
        if text.contains("private video") { return WatchStreamError("YouTube reports that this video is private.") }
        if text.contains("not available in your country") || text.contains("not available in your region") {
            return WatchStreamError("YouTube reports this video is unavailable in your region.")
        }
        if text.contains("sign in") || text.contains("age-restricted") || text.contains("members-only") {
            return WatchStreamError("YouTube requires an eligible signed-in account for this request.")
        }
        if text.contains("timed out") || text.contains("unable to download webpage") {
            return WatchStreamError("The public YouTube player could not be reached.")
        }
        return WatchStreamError("YouTube did not provide a public stream URL for native playback.")
    }

    private func prepare(_ source: Source, for watch: URL, generation token: UUID,
                         completion: @escaping (Result<AVPlayerItem, Error>) -> Void) {
        preparation = Task { @MainActor [weak self] in
            do {
                let item = try await source.item()
                guard self?.generation == token else { return }
                completion(.success(item))
            } catch {
                guard self?.generation == token else { return }
                self?.cache.removeValue(forKey: watch)
                completion(.failure(error))
            }
        }
    }

    func resolve(_ watch: URL, refresh: Bool, completion: @escaping (Result<AVPlayerItem, Error>) -> Void) {
        cancel()
        let token = generation
        guard let canonical = MediaPane.watchURL(watch), canonical == watch else {
            completion(.failure(WatchStreamError("This is not a supported YouTube watch URL."))); return
        }
        let now = Date()
        cache = cache.filter { $0.value.1 > now }
        if refresh { cache.removeValue(forKey: watch) }
        if let (source, _) = cache[watch] { prepare(source, for: watch, generation: token, completion: completion); return }
        let tools = [Bundle.main.url(forAuxiliaryExecutable: "yt-dlp"), URL(fileURLWithPath: "/opt/homebrew/bin/yt-dlp"), URL(fileURLWithPath: "/usr/local/bin/yt-dlp")]
        guard let tool = tools.compactMap({ $0 }).first(where: { FileManager.default.isExecutableFile(atPath: $0.path) }) else {
            completion(.failure(WatchStreamError("The YouTube stream resolver is missing."))); return
        }
        let child = Process(), output = Pipe(), errors = Pipe()
        child.executableURL = tool
        child.arguments = ["--ignore-config", "--no-plugin-dirs", "--no-js-runtimes", "--no-playlist",
            "--quiet", "--no-warnings", "--socket-timeout", "8", "--retries", "1", "--skip-download",
            "-f", "bestvideo[protocol^=m3u8][vcodec^=avc1][height<=1080]/best[protocol=https][ext=mp4][acodec!=none][vcodec!=none]/bestvideo[protocol=https][ext=mp4][vcodec^=avc1][height<=1080]+bestaudio[protocol=https][ext=m4a]",
            "--print", "%(.{protocol,manifest_url,url,vcodec,acodec,requested_formats})j", "--", watch.absoluteString]
        child.standardInput = FileHandle.nullDevice
        child.standardOutput = output
        child.standardError = errors
        do { try child.run() } catch { completion(.failure(WatchStreamError("Could not start the YouTube stream resolver."))); return }
        process = child
        // Drain both pipes concurrently; a slow or failed resolver cannot fill stderr and stall stdout.
        let diagnostic = Task.detached { errors.fileHandleForReading.readDataToEndOfFile() }
        let response = Task.detached {
            let data = output.fileHandleForReading.readDataToEndOfFile()
            child.waitUntilExit()
            return (data, child.terminationStatus)
        }
        Task { @MainActor [weak self] in
            let (data, status) = await response.value
            let message = await diagnostic.value
            guard let self, self.generation == token else { return }
            let selected = status == 0 ? Self.source(data) : nil
            self.process = nil
            guard let selected else { completion(.failure(Self.failure(message))); return }
            let expires = selected.urls.compactMap(Self.expiration)
            if expires.count == selected.urls.count, let earliest = expires.min(), earliest > Date() {
                if self.cache.count >= 16, let oldest = self.cache.min(by: { $0.value.1 < $1.value.1 })?.key {
                    self.cache.removeValue(forKey: oldest)
                }
                self.cache[watch] = (selected, min(earliest, Date().addingTimeInterval(600)))
            }
            self.prepare(selected, for: watch, generation: token, completion: completion)
        }
    }
}
