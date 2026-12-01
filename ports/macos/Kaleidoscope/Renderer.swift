import AppKit

/// The Rust process owns a tab's document, JavaScript VM, layout, history and rasterizer.
final class Renderer {
    private let process = Process()
    private let writer = Pipe()
    private let writes = DispatchQueue(label: "Kaleidoscope.renderer.input")
    private let reads = DispatchQueue(label: "Kaleidoscope.renderer.output")
    private var stopping = false
    private let didReceive: (UInt8, Data) -> Void
    private let didExit: (Int32) -> Void

    init(binary: URL, size: CGSize, backingScale: Int, url: String, snapshot: URL?,
         didReceive: @escaping (UInt8, Data) -> Void, didExit: @escaping (Int32) -> Void) throws {
        self.didReceive = didReceive
        self.didExit = didExit
        process.executableURL = binary
        process.arguments = ["--mac-render", String(Int(size.width)), String(Int(size.height)), url]
            + (snapshot.map { [$0.path] } ?? [])
        var env = ProcessInfo.processInfo.environment
        env["SITE_LIVE"] = "1"
        env["SITE_NATIVE_WATCH"] = "1"
        env["SITE_GOOGLE_WEBKIT"] = "1"
        env["SITE_MAC_BACKING_SCALE"] = String(backingScale)
        process.environment = env
        let output = Pipe()
        process.standardInput = writer
        process.standardOutput = output
        process.standardError = FileHandle.standardError
        process.terminationHandler = { [weak self] child in
            DispatchQueue.main.async { [weak self] in
                guard let self = self, !self.stopping else { return }
                self.didExit(child.terminationStatus)
            }
        }
        try process.run()
        reads.async { [weak self] in
            let reader = output.fileHandleForReading
            func take(_ length: Int) -> Data? {
                var data = Data()
                while data.count < length {
                    guard let chunk = try? reader.read(upToCount: length - data.count), !chunk.isEmpty else { return nil }
                    data.append(chunk)
                }
                return data
            }
            while let header = take(5) {
                let size = Int(header[1]) | Int(header[2]) << 8 | Int(header[3]) << 16 | Int(header[4]) << 24
                guard size <= 128 * 1024 * 1024, let payload = take(size) else { break }
                // Backpressure keeps full-frame buffers bounded and presentation ordered.
                DispatchQueue.main.sync { [weak self] in self?.didReceive(header[0], payload) }
            }
        }
    }
    func send(_ line: String) {
        guard !stopping, process.isRunning else { return }
        let message = Data((line + "\n").utf8), handle = writer.fileHandleForWriting
        writes.async { try? handle.write(contentsOf: message) }
    }
    func stop() {
        stopping = true
        if process.isRunning { process.terminate() }
        let handle = writer.fileHandleForWriting
        writes.async { try? handle.close() }
    }
}

final class PageView: NSView {
    var send: (String) -> Void = { _ in }
    private var image: CGImage?
    private var area: NSTrackingArea?
    private var pixelSize = CGSize.zero
    private var pointSize = CGSize.zero
    private var imageSize = CGSize.zero
    func setFrameSize(pixels: CGSize, points: CGSize) {
        pixelSize = pixels
        pointSize = points
    }
    override var acceptsFirstResponder: Bool { true }
    override var isFlipped: Bool { true }
    override var isOpaque: Bool { true }
    func show(_ data: Data) {
        let w = Int(pixelSize.width), h = Int(pixelSize.height)
        guard w > 0, h > 0, w <= 8192, h <= 8192, data.count == w*h*4,
              let provider = CGDataProvider(data: data as CFData) else { return }
        image = CGImage(width: w, height: h, bitsPerComponent: 8, bitsPerPixel: 32,
                        bytesPerRow: w*4, space: CGColorSpaceCreateDeviceRGB(),
                        bitmapInfo: [.byteOrder32Little, CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipFirst.rawValue)],
                        provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent)
        imageSize = pointSize
        needsDisplay = true
    }
    override func draw(_ dirtyRect: NSRect) {
        NSColor.white.setFill(); dirtyRect.fill()
        guard let image = image, let context = NSGraphicsContext.current?.cgContext else { return }
        context.saveGState()
        context.translateBy(x: 0, y: bounds.height); context.scaleBy(x: 1, y: -1)
        context.interpolationQuality = .none
        context.draw(image, in: CGRect(x: 0, y: bounds.height - imageSize.height, width: imageSize.width, height: imageSize.height))
        context.restoreGState()
    }
    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let old = area { removeTrackingArea(old) }
        area = NSTrackingArea(rect: .zero, options: [.mouseMoved,.mouseEnteredAndExited,.activeInKeyWindow,.inVisibleRect], owner: self)
        addTrackingArea(area!)
    }
    private func mouse(_ e: NSEvent, _ kind: String, step: Int = 0) {
        let p = convert(e.locationInWindow, from: nil)
        let b = e.buttonNumber == 1 ? 2 : e.buttonNumber == 2 ? 1 : Int(e.buttonNumber)
        send("mouse\t\(kind)\t\(Int(p.x))\t\(Int(p.y))\t\(b)\t\(NSEvent.pressedMouseButtons)\t\(step)")
    }
    override func mouseDown(with e: NSEvent) { window?.makeFirstResponder(self); mouse(e,"down") }
    override func mouseUp(with e: NSEvent) { mouse(e,"up") }
    override func rightMouseDown(with e: NSEvent) { mouse(e,"down") }
    override func rightMouseUp(with e: NSEvent) { mouse(e,"up") }
    override func otherMouseDown(with e: NSEvent) { mouse(e,"down") }
    override func otherMouseUp(with e: NSEvent) { mouse(e,"up") }
    override func mouseMoved(with e: NSEvent) { mouse(e,"move") }
    override func mouseDragged(with e: NSEvent) { mouse(e,"move") }
    override func rightMouseDragged(with e: NSEvent) { mouse(e,"move") }
    override func mouseExited(with e: NSEvent) { mouse(e,"leave") }
    override func scrollWheel(with e: NSEvent) {
        if e.scrollingDeltaY != 0 { mouse(e,"wheel",step:e.scrollingDeltaY > 0 ? 1 : -1) }
    }
    private static let special: [UInt16:(String,String)] = [
        36:("Enter","Enter"),48:("Tab","Tab"),49:(" ","Space"),51:("Backspace","Backspace"),
        53:("Escape","Escape"),123:("ArrowLeft","ArrowLeft"),124:("ArrowRight","ArrowRight"),
        125:("ArrowDown","ArrowDown"),126:("ArrowUp","ArrowUp"),117:("Delete","Delete"),
        115:("Home","Home"),119:("End","End"),116:("PageUp","PageUp"),121:("PageDown","PageDown")]
    private func key(_ e: NSEvent,_ action: String) {
        let base = e.charactersIgnoringModifiers ?? ""
        let code = Self.special[e.keyCode]?.1 ?? (base.count == 1 && base.first!.isLetter ? "Key" + base.uppercased() : base.first?.isNumber == true ? "Digit" + base : base)
        let key = Self.special[e.keyCode]?.0 ?? e.characters ?? base
        guard !key.isEmpty, !key.contains("\t"), !key.contains("\n") else { return }
        let m=e.modifierFlags
        send("key\t\(action)\t\(key)\t\(code)\t\(m.contains(.control) ? 1:0)\t\(m.contains(.shift) ? 1:0)\t\(m.contains(.option) ? 1:0)")
    }
    override func keyDown(with e:NSEvent) { key(e,"keydown") }
    override func keyUp(with e:NSEvent) { key(e,"keyup") }
}
