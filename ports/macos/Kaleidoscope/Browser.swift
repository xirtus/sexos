import AppKit

let trainURL = "https://metaspace.xirtus.com/index.html?sector=transit&to=alpine&toSpawn=from-plane&line=Snow+Mountain+Express&secs=90&q=low&dpr=1"

final class BrowserWindow: NSWindowController, NSWindowDelegate, NSToolbarDelegate, NSTextFieldDelegate {
    let page = PageView()
    private let media = MediaPane(frame: .zero)
    private let summary = WatchSummary()
    private var summaryID: String?
    private var pendingWatchAddress: String?
    private var showingOriginal = false
    private var recentDetails: [[String:String]] = []
    let address = NSTextField()
    private let status = NSTextField(labelWithString: "")
    private let progress = NSProgressIndicator()
    private var backItem: NSToolbarItem?
    private var forwardItem: NSToolbarItem?
    private var renderer: Renderer?
    private(set) var currentURL: String
    private let snapshot: URL?
    private var resize: DispatchWorkItem?
    private var lastSize = CGSize.zero
    private var lastBackingScale = 1
    var onClose: () -> Void = {}
    init(url: String, snapshot: URL?) {
        self.currentURL = url; self.snapshot = snapshot
        let screen = NSScreen.main?.visibleFrame ?? NSRect(x: 0,y: 0,width: 1360,height: 900)
        let rect = NSRect(x: 0,y: 0,width: min(1440,screen.width*0.92),height: min(960,screen.height*0.87))
        let win = NSWindow(contentRect:rect, styleMask:[.titled,.closable,.miniaturizable,.resizable], backing:.buffered, defer:false)
        super.init(window:win)
        win.title = "Kaleidoscope"; win.minSize = NSSize(width:540,height:340); win.center()
        win.tabbingIdentifier = "KaleidoscopeBrowser"; win.tabbingMode = .preferred; win.delegate = self
        win.collectionBehavior.insert(.fullScreenPrimary)
        win.toolbarStyle = .unified
        let bar = NSToolbar(identifier:"BrowserToolbar"); bar.displayMode = .iconOnly; bar.delegate = self
        win.toolbar = bar
        let body=NSView(frame:rect)
        summary.onShowPage = { [weak self] in self?.showOriginalPage() }
        media.onSelect = { [weak self] url in self?.navigate(url) }
        media.didResize = { [weak self] in
            guard let self else { return }
            if self.media.isHidden { self.showOriginalPage() }
            self.renderer?.send("video-pane\t" + (self.media.isHidden ? "0" : "1"))
            self.scheduleViewportUpdate()
        }
        page.translatesAutoresizingMaskIntoConstraints=false
        status.font = .systemFont(ofSize:11); status.textColor = .secondaryLabelColor
        progress.style = .spinning; progress.controlSize = .small; progress.isDisplayedWhenStopped = false
        let strip=NSStackView(views:[progress,status]); strip.spacing=6; strip.translatesAutoresizingMaskIntoConstraints=false
        page.wantsLayer = true
        page.layer?.masksToBounds = true
        body.addSubview(page); body.addSubview(strip)
        summary.isHidden = true
        summary.translatesAutoresizingMaskIntoConstraints = false
        body.addSubview(summary)
        media.attach(to: body)
        NSLayoutConstraint.activate([
            summary.topAnchor.constraint(equalTo:page.topAnchor),summary.bottomAnchor.constraint(equalTo:page.bottomAnchor),
            summary.leadingAnchor.constraint(equalTo:page.leadingAnchor),summary.trailingAnchor.constraint(equalTo:page.trailingAnchor),
            page.leadingAnchor.constraint(equalTo:body.leadingAnchor),page.trailingAnchor.constraint(equalTo:body.trailingAnchor),
            page.topAnchor.constraint(equalTo:media.bottomAnchor),page.bottomAnchor.constraint(equalTo:body.bottomAnchor,constant:-22),
            strip.leadingAnchor.constraint(equalTo:body.leadingAnchor,constant:10),strip.bottomAnchor.constraint(equalTo:body.bottomAnchor,constant:-3),
            strip.trailingAnchor.constraint(lessThanOrEqualTo:body.trailingAnchor,constant:-8)])
        win.contentView=body
        address.delegate=self; address.placeholderString="Enter a web address"; address.stringValue=url
        address.font = .systemFont(ofSize:14); address.bezelStyle = .roundedBezel; address.alignment = .left
        address.target=self; address.action = #selector(go); address.setAccessibilityLabel("Address")
        page.send = { [weak self] in self?.renderer?.send($0) }
    }
    required init?(coder:NSCoder) { fatalError("Unsupported initializer") }

    private var size: CGSize {
        let width = max(1, min(8192, Int(page.bounds.width)))
        let height = max(1, min(8192, 16_777_216 / width, Int(page.bounds.height)))
        return CGSize(width: width, height: height)
    }
    private var backingScale: Int {
        (window?.backingScaleFactor ?? 1) >= 2 ? 2 : 1
    }
    func start() {
        window?.contentView?.layoutSubtreeIfNeeded()
        guard let binary=Bundle.main.url(forAuxiliaryExecutable:"kaleidoscope-render") else { status.stringValue="Renderer executable missing";return }
        lastSize = size; lastBackingScale = backingScale
        progress.startAnimation(nil);status.stringValue="Loading \(URL(string:currentURL)?.host ?? currentURL)…"
        do { renderer = try Renderer(binary:binary,size:lastSize,backingScale:lastBackingScale,url:currentURL,snapshot:snapshot,didReceive:{ [weak self] tag,data in
            self?.receive(tag,data)
        },didExit:{[weak self] code in
            self?.progress.stopAnimation(nil);self?.status.stringValue="Renderer exited (\(code)). Reload to try again.";self?.renderer=nil
        }) } catch { progress.stopAnimation(nil);status.stringValue=error.localizedDescription }
        selectWatch(currentURL)
        window?.makeFirstResponder(page)
    }
    private func showOriginalPage() {
        showingOriginal = true
        summary.isHidden = true
    }
    private func selectWatch(_ value: String) {
        let id = URL(string: value).flatMap(MediaPane.watchURL).flatMap {
            URLComponents(url: $0, resolvingAgainstBaseURL: false)?.queryItems?.first { $0.name == "v" }?.value
        }
        if summaryID != id {
            summaryID = id
            summary.isHidden = true
            showingOriginal = false
            if let id {
                let cached = media.preview(for: id)
                let details = recentDetails.last { $0["id"] == id }
                if let title = details?["title"] ?? cached?.title {
                    window?.title = title
                    summary.update(id: id, title: title, channel: details?["channel"] ?? cached?.channel ?? "", description: details?["description"] ?? "", views: formattedViews(details?["views"]), image: cached?.image)
                    summary.isHidden = false
                }
            }
        }
        media.navigate(to: value)
    }
    private func formattedViews(_ raw: String?) -> String {
        guard let raw, let count = UInt64(raw) else { return "" }
        return count.formatted() + (count == 1 ? " view" : " views")
    }
    private func receive(_ tag:UInt8,_ data:Data) {
        // A navigation command can cross the previous document's final IPC messages.
        // History acknowledges the requested URL before the network fetch or redirects.
        if tag != 68, let address = pendingWatchAddress {
            guard tag == 85, String(decoding: data, as: UTF8.self) == address else { return }
            pendingWatchAddress = nil
        }
        if tag == 73 {
            guard data.count <= 128 * 1024,
                  let info = try? JSONDecoder().decode([String:String].self, from: data),
                  let id = info["id"], id == summaryID, let title = info["title"], !title.isEmpty else { return }
            if info["preferEmbed"] == "1" { media.preferOfficialPlayer(for: id) }
            window?.title = title
            recentDetails.removeAll { $0["id"] == id }
            recentDetails.append(info)
            if recentDetails.count > 12 { recentDetails.removeFirst() }
            guard !showingOriginal else { return }
            summary.update(id: id, title: title, channel: info["channel"] ?? "", description: info["description"] ?? "", views: formattedViews(info["views"]), image: nil)
            summary.isHidden = false
            return
        }
        if tag == 74 {
            if String(decoding: data, as: UTF8.self) == summaryID { showOriginalPage() }
            return
        }
        if tag == 71 { media.updateGallery(data);return }
        if tag == 70 { page.show(data);return }
        if tag == 68 && (data.count == 8 || data.count == 16) {
            func word(_ i:Int)->Int { Int(data[i]) | Int(data[i+1])<<8 | Int(data[i+2])<<16 | Int(data[i+3])<<24 }
            let pixels = CGSize(width:word(0),height:word(4))
            let points = data.count == 16 ? CGSize(width:word(8),height:word(12)) : pixels
            page.setFrameSize(pixels:pixels, points:points)
            return
        }
        let value=String(decoding:data,as:UTF8.self)
        switch tag {
        case 85: selectWatch(value); currentURL=value; if address.currentEditor()==nil { address.stringValue=value }
        case 84: window?.title=value.isEmpty ? "Kaleidoscope" : value
        case 83:
            if value=="loading" { progress.startAnimation(nil);status.stringValue="Loading \(URL(string:currentURL)?.host ?? currentURL)…" }
            else { progress.stopAnimation(nil);status.stringValue = value=="ready" ? "" : value }
        case 72: backItem?.isEnabled=value.first=="1";forwardItem?.isEnabled=value.last=="1"
        default: break
        }
    }
    private func button(_ id:NSToolbarItem.Identifier,_ title:String,_ symbol:String,_ action:Selector)->NSToolbarItem {
        let item=NSToolbarItem(itemIdentifier:id);item.label=title;item.toolTip=title;item.image=NSImage(systemSymbolName:symbol,accessibilityDescription:title)
        item.target=self;item.action=action;item.autovalidates=false
        return item
    }
    private let ids=["Back","Forward","Reload","Address","NewTab"].map { NSToolbarItem.Identifier($0) }
    func toolbarDefaultItemIdentifiers(_ toolbar:NSToolbar)->[NSToolbarItem.Identifier] { ids }
    func toolbarAllowedItemIdentifiers(_ toolbar:NSToolbar)->[NSToolbarItem.Identifier] { ids }
    func toolbar(_ toolbar:NSToolbar,itemForItemIdentifier id:NSToolbarItem.Identifier,willBeInsertedIntoToolbar flag:Bool)->NSToolbarItem? {
        switch id.rawValue {
        case "Back": let item=button(id,"Back","chevron.left",#selector(back));backItem=item;item.isEnabled=false;return item
        case "Forward": let item=button(id,"Forward","chevron.right",#selector(forward));forwardItem=item;item.isEnabled=false;return item
        case "Reload": return button(id,"Reload","arrow.clockwise",#selector(reload))
        case "Address":
            let item=NSToolbarItem(itemIdentifier:id);item.label="Address";item.view=address
            item.minSize=NSSize(width:170,height:25);item.maxSize=NSSize(width:2000,height:28)
            address.frame=NSRect(x:0,y:0,width:620,height:25)
            return item
        case "NewTab": return button(id,"New Tab","plus",#selector(newTab))
        default:return nil
        }
    }
    @objc func newTab(){ (NSApp.delegate as? BrowserApp)?.newTab(nil) }
    @objc func focusAddress(){ window?.makeFirstResponder(address);address.selectText(nil) }
    @objc func go(){
        var value=address.stringValue.trimmingCharacters(in:.whitespacesAndNewlines)
        guard !value.isEmpty,!value.contains(where:{$0=="\n" || $0=="\t" || $0=="\r"}) else {return}
        if !value.contains("://") && !value.hasPrefix("about:") { value="https://"+value }
        navigate(value)
    }
    func navigate(_ value:String){
        pendingWatchAddress = URL(string: value).flatMap(MediaPane.watchURL) == nil ? nil : value
        selectWatch(value)
        address.stringValue=value;window?.makeFirstResponder(page)
        if renderer == nil {currentURL=value;start()} else {renderer?.send("navigate\t"+value)}
    }
    @objc func back(){pendingWatchAddress=nil;renderer?.send("back")}
    @objc func forward(){pendingWatchAddress=nil;renderer?.send("forward")}
    @objc func reload(){ media.navigate(to:currentURL,reload:true); if renderer == nil {start()} else {renderer?.send("reload")} }
    func windowDidResize(_ notification:Notification) { scheduleViewportUpdate() }
    func windowDidChangeBackingProperties(_ notification:Notification) { scheduleViewportUpdate() }
    private func scheduleViewportUpdate() {
        resize?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self = self else { return }
            let size = self.size, scale = self.backingScale
            guard size != self.lastSize || scale != self.lastBackingScale else { return }
            self.lastSize = size
            self.lastBackingScale = scale
            self.renderer?.send("resize\t\(Int(size.width))\t\(Int(size.height))\t\(scale)")
        }
        resize = work
        DispatchQueue.main.asyncAfter(deadline:.now()+0.12,execute:work)
    }
    func windowWillClose(_ notification:Notification){resize?.cancel();media.stop();renderer?.stop();renderer=nil;onClose()}
}

final class BrowserApp:NSObject,NSApplicationDelegate {
    var windows:[BrowserWindow]=[]
    var active:BrowserWindow? { windows.first { $0.window === NSApp.keyWindow } }
    func applicationDidFinishLaunching(_ notice:Notification){
        let main=NSMenu()
        func menu(_ title:String)->NSMenu { let i=NSMenuItem();main.addItem(i);let m=NSMenu(title:title);i.submenu=m;return m }
        func item(_ m:NSMenu,_ label:String,_ sel:Selector,_ key:String="",_ target:AnyObject?=nil) {
            let i=m.addItem(withTitle:label,action:sel,keyEquivalent:key);i.target=target
        }
        let app=menu("Kaleidoscope");item(app,"About Kaleidoscope",#selector(NSApplication.orderFrontStandardAboutPanel(_:)))
        app.addItem(.separator());item(app,"Quit Kaleidoscope",#selector(NSApplication.terminate(_:)),"q")
        let file=menu("File");item(file,"New Window",#selector(newWindow(_:)),"n",self);item(file,"New Tab",#selector(newTab(_:)),"t",self)
        item(file,"Open Location…",#selector(location(_:)),"l",self);item(file,"Close",#selector(NSWindow.performClose(_:)),"w")
        let edit=menu("Edit");item(edit,"Undo",Selector(("undo:")),"z");item(edit,"Cut",#selector(NSText.cut(_:)),"x")
        item(edit,"Copy",#selector(NSText.copy(_:)),"c");item(edit,"Paste",#selector(NSText.paste(_:)),"v");item(edit,"Select All",#selector(NSText.selectAll(_:)),"a")
        let nav=menu("Go");item(nav,"Back",#selector(back(_:)),"[",self);item(nav,"Forward",#selector(forward(_:)),"]",self)
        item(nav,"Reload Page",#selector(reload(_:)),"r",self);nav.addItem(.separator());item(nav,"Xirtus",#selector(home(_:)),"",self)
        item(nav,"Three.js Water Pro",#selector(water(_:)),"",self)
        if Bundle.main.url(forResource:"Train",withExtension:nil) != nil { item(nav,"Open Local Snow Mountain Express Test",#selector(train(_:)),"",self) }
        let window=menu("Window");item(window,"Minimize",#selector(NSWindow.performMiniaturize(_:)),"m")
        item(window,"Zoom",#selector(NSWindow.performZoom(_:)));item(window,"Enter Full Screen",#selector(NSWindow.toggleFullScreen(_:)))
        NSApp.windowsMenu=window;NSApp.mainMenu=main
        let arg=CommandLine.arguments.dropFirst().first(where:{$0.hasPrefix("https://") || $0.hasPrefix("http://")})
        if windows.isEmpty { open(arg ?? "https://xirtus.com/") }
        NSApp.activate(ignoringOtherApps:true)
    }
    func open(_ url:String, asTab:Bool=false, snapshot:URL?=nil){
        let previous=active?.window, controller=BrowserWindow(url:url,snapshot:snapshot)
        windows.append(controller)
        controller.onClose = { [weak self, weak controller] in self?.windows.removeAll { $0 === controller } }
        if asTab,let previous=previous,let new=controller.window{previous.addTabbedWindow(new,ordered:.above)}
        controller.showWindow(nil);controller.window?.makeKeyAndOrderFront(nil);controller.start()
    }
    @objc func newWindow(_ sender:Any?){open("https://xirtus.com/")}
    @objc func newTab(_ sender:Any?){open("https://xirtus.com/",asTab:true)}
    @objc func location(_ sender:Any?){active?.focusAddress()}
    @objc func reload(_ sender:Any?){active?.reload()}
    @objc func back(_ sender:Any?){active?.back()}
    @objc func forward(_ sender:Any?){active?.forward()}
    @objc func home(_ sender:Any?){active?.navigate("https://xirtus.com/")}
    @objc func water(_ sender:Any?){active?.navigate("https://www.threejswaterpro.com/")}
    @objc func train(_ sender:Any?){open(trainURL,asTab:true,snapshot:Bundle.main.url(forResource:"Train",withExtension:nil))}
    func applicationShouldHandleReopen(_ sender:NSApplication,hasVisibleWindows flag:Bool)->Bool {if !flag{newWindow(nil)};return true}
    func application(_ app:NSApplication, open urls:[URL]){ for url in urls where ["http","https"].contains(url.scheme?.lowercased() ?? "") {open(url.absoluteString)} }
}
