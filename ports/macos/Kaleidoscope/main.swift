import AppKit
import Darwin

signal(SIGPIPE, SIG_IGN)
let application = NSApplication.shared
let delegate = BrowserApp()
application.delegate = delegate
application.setActivationPolicy(.regular)
application.run()
