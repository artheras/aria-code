import AppKit
import ApplicationServices
import AriaMacOSCore
import CoreGraphics
import Foundation

func printJSON(_ value: Any) {
    if let data = try? JSONSerialization.data(withJSONObject: value, options: [.sortedKeys]),
       let str = String(data: data, encoding: .utf8) {
        print(str)
        fflush(stdout)
    }
}

func failJSON(_ message: String, code: Int32 = 1) -> Never {
    printJSON(["ok": false, "error": message])
    exit(code)
}

func parseFlag(_ name: String, in args: [String]) -> String? {
    guard let idx = args.firstIndex(of: name), idx + 1 < args.count else {
        return nil
    }
    return args[idx + 1]
}

func cmdPermissions() {
    let axTrusted = AXIsProcessTrusted()
    let screenTrusted = CGPreflightScreenCaptureAccess()
    printJSON([
        "ok": true,
        "platform": "darwin",
        "accessibility_trusted": axTrusted,
        "screen_recording_trusted": screenTrusted,
    ])
}

func cmdWindows() {
    let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
    guard let raw = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else {
        failJSON("Failed to query CGWindowListCopyWindowInfo")
    }
    var items: [[String: Any]] = []
    for win in raw {
        let layer = (win[kCGWindowLayer as String] as? Int) ?? 0
        if layer != 0 { continue }
        let owner = (win[kCGWindowOwnerName as String] as? String) ?? ""
        let title = (win[kCGWindowName as String] as? String) ?? ""
        let pid = (win[kCGWindowOwnerPID as String] as? Int) ?? 0
        let wid = (win[kCGWindowNumber as String] as? Int) ?? 0
        let boundsDict = (win[kCGWindowBounds as String] as? [String: Any]) ?? [:]
        let x = (boundsDict["X"] as? Double) ?? 0
        let y = (boundsDict["Y"] as? Double) ?? 0
        let w = (boundsDict["Width"] as? Double) ?? 0
        let h = (boundsDict["Height"] as? Double) ?? 0
        if w < 20 || h < 20 { continue }
        items.append([
            "window_id": wid,
            "pid": pid,
            "owner_name": owner,
            "title": title,
            "bounds_points": ["x": x, "y": y, "width": w, "height": h],
        ])
    }
    printJSON(["ok": true, "windows": items])
}

func axString(_ element: AXUIElement, _ attr: String) -> String {
    var value: CFTypeRef?
    let err = AXUIElementCopyAttributeValue(element, attr as CFString, &value)
    guard err == .success, let str = value as? String else { return "" }
    return str
}

func axFrame(_ element: AXUIElement) -> [String: Double]? {
    var posRef: CFTypeRef?
    var sizeRef: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element, kAXPositionAttribute as CFString, &posRef) == .success,
          AXUIElementCopyAttributeValue(element, kAXSizeAttribute as CFString, &sizeRef) == .success,
          let posVal = posRef, let sizeVal = sizeRef,
          CFGetTypeID(posVal) == AXValueGetTypeID(),
          CFGetTypeID(sizeVal) == AXValueGetTypeID() else {
        return nil
    }
    var point = CGPoint.zero
    var size = CGSize.zero
    AXValueGetValue(posVal as! AXValue, .cgPoint, &point)
    AXValueGetValue(sizeVal as! AXValue, .cgSize, &size)
    return ["x": point.x, "y": point.y, "width": size.width, "height": size.height]
}

func collectAXNodes(_ element: AXUIElement, depth: Int, maxDepth: Int, maxNodes: Int, out: inout [[String: Any]]) {
    if depth > maxDepth || out.count >= maxNodes { return }
    let role = axString(element, kAXRoleAttribute as String)
    let title = axString(element, kAXTitleAttribute as String)
    let label = axString(element, kAXDescriptionAttribute as String)
    let frame = axFrame(element)
    if !role.isEmpty && (!title.isEmpty || !label.isEmpty || frame != nil) {
        var entry: [String: Any] = ["role": role, "depth": depth]
        if !title.isEmpty { entry["title"] = title }
        if !label.isEmpty { entry["description"] = label }
        if let f = frame { entry["frame_points"] = f }
        out.append(entry)
    }
    var childrenRef: CFTypeRef?
    if AXUIElementCopyAttributeValue(element, kAXChildrenAttribute as CFString, &childrenRef) == .success,
       let children = childrenRef as? [AXUIElement] {
        for child in children {
            if out.count >= maxNodes { break }
            collectAXNodes(child, depth: depth + 1, maxDepth: maxDepth, maxNodes: maxNodes, out: &out)
        }
    }
}

func cmdObserve(_ args: [String]) {
    guard AXIsProcessTrusted() else {
        failJSON("Accessibility permission not granted (enable in System Settings -> Privacy & Security -> Accessibility)")
    }
    let pid: pid_t
    if let pidStr = parseFlag("--pid", in: args), let parsed = Int32(pidStr) {
        pid = parsed
    } else if let front = NSWorkspace.shared.frontmostApplication {
        pid = front.processIdentifier
    } else {
        failJSON("No frontmost application found")
    }
    let appEl = AXUIElementCreateApplication(pid)
    var nodes: [[String: Any]] = []
    collectAXNodes(appEl, depth: 0, maxDepth: 4, maxNodes: 80, out: &nodes)
    let screen = NSScreen.main?.frame ?? CGRect(x: 0, y: 0, width: 1440, height: 900)
    printJSON([
        "ok": true,
        "pid": pid,
        "screen_points": ["x": screen.origin.x, "y": screen.origin.y, "width": screen.width, "height": screen.height],
        "elements": nodes,
    ])
}

func cmdActivate(_ args: [String]) {
    guard let bundleId = parseFlag("--bundle-id", in: args), !bundleId.isEmpty else {
        failJSON("--bundle-id is required")
    }
    let apps = NSRunningApplication.runningApplications(withBundleIdentifier: bundleId)
    guard let app = apps.first else {
        failJSON("Application not running: \(bundleId)")
    }
    let ok = app.activate(options: [.activateIgnoringOtherApps])
    printJSON(["ok": ok, "bundle_id": bundleId, "pid": app.processIdentifier])
}

func cmdClick(_ args: [String]) {
    guard AXIsProcessTrusted() else {
        failJSON("Accessibility permission not granted")
    }
    guard let xs = parseFlag("--x", in: args), let x = Double(xs),
          let ys = parseFlag("--y", in: args), let y = Double(ys) else {
        failJSON("--x and --y are required")
    }
    let right = parseFlag("--button", in: args)?.lowercased() == "right"
    let pt = CGPoint(x: x, y: y)
    let downType: CGEventType = right ? .rightMouseDown : .leftMouseDown
    let upType: CGEventType = right ? .rightMouseUp : .leftMouseUp
    let btn: CGMouseButton = right ? .right : .left
    guard let down = CGEvent(mouseEventSource: nil, mouseType: downType, mouseCursorPosition: pt, mouseButton: btn),
          let up = CGEvent(mouseEventSource: nil, mouseType: upType, mouseCursorPosition: pt, mouseButton: btn) else {
        failJSON("Failed to create CGEvent mouse event")
    }
    down.post(tap: .cghidEventTap)
    up.post(tap: .cghidEventTap)
    printJSON(["ok": true, "x": x, "y": y, "button": right ? "right" : "left"])
}

func cmdType(_ args: [String]) {
    guard AXIsProcessTrusted() else {
        failJSON("Accessibility permission not granted")
    }
    guard let text = parseFlag("--text", in: args) else {
        failJSON("--text is required")
    }
    let utf16 = Array(text.utf16)
    guard let down = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true),
          let up = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: false) else {
        failJSON("Failed to create keyboard CGEvent")
    }
    down.keyboardSetUnicodeString(stringLength: utf16.count, unicodeString: utf16)
    up.keyboardSetUnicodeString(stringLength: utf16.count, unicodeString: utf16)
    down.post(tap: .cghidEventTap)
    up.post(tap: .cghidEventTap)
    printJSON(["ok": true, "typed_chars": text.count])
}

func cmdPress(_ args: [String]) {
    guard AXIsProcessTrusted() else {
        failJSON("Accessibility permission not granted")
    }
    guard let key = parseFlag("--key", in: args), let code = macVirtualKeyCode(for: key) else {
        failJSON("Unsupported or missing --key")
    }
    var flags: CGEventFlags = []
    if let mods = parseFlag("--modifiers", in: args) {
        for mod in mods.split(separator: ",").map({ $0.trimmingCharacters(in: .whitespaces).lowercased() }) {
            switch mod {
            case "cmd", "command", "meta": flags.insert(.maskCommand)
            case "shift": flags.insert(.maskShift)
            case "alt", "option": flags.insert(.maskAlternate)
            case "ctrl", "control": flags.insert(.maskControl)
            default: break
            }
        }
    }
    guard let down = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true),
          let up = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false) else {
        failJSON("Failed to create key CGEvent")
    }
    down.flags = flags
    up.flags = flags
    down.post(tap: .cghidEventTap)
    up.post(tap: .cghidEventTap)
    printJSON(["ok": true, "key": key])
}

func cmdScroll(_ args: [String]) {
    guard AXIsProcessTrusted() else {
        failJSON("Accessibility permission not granted")
    }
    let dx = Int32(parseFlag("--dx", in: args).flatMap(Int.init) ?? 0)
    let dy = Int32(parseFlag("--dy", in: args).flatMap(Int.init) ?? 0)
    if let xs = parseFlag("--x", in: args), let x = Double(xs),
       let ys = parseFlag("--y", in: args), let y = Double(ys) {
        let move = CGEvent(
            mouseEventSource: nil,
            mouseType: .mouseMoved,
            mouseCursorPosition: CGPoint(x: x, y: y),
            mouseButton: .left
        )
        move?.post(tap: .cghidEventTap)
    }
    guard let ev = CGEvent(
        scrollWheelEvent2Source: nil,
        units: .pixel,
        wheelCount: 2,
        wheel1: dy,
        wheel2: dx,
        wheel3: 0
    ) else {
        failJSON("Failed to create scroll CGEvent")
    }
    ev.post(tap: .cghidEventTap)
    printJSON(["ok": true, "dx": dx, "dy": dy])
}

func cmdDrag(_ args: [String]) {
    guard AXIsProcessTrusted() else {
        failJSON("Accessibility permission not granted")
    }
    guard let fx = parseFlag("--from-x", in: args).flatMap(Double.init),
          let fy = parseFlag("--from-y", in: args).flatMap(Double.init),
          let tx = parseFlag("--to-x", in: args).flatMap(Double.init),
          let ty = parseFlag("--to-y", in: args).flatMap(Double.init) else {
        failJSON("--from-x, --from-y, --to-x, and --to-y are required")
    }
    let steps = parseFlag("--steps", in: args).flatMap(Int.init) ?? 8
    let start = CGPoint(x: fx, y: fy)
    let end = CGPoint(x: tx, y: ty)
    guard let down = CGEvent(
        mouseEventSource: nil,
        mouseType: .leftMouseDown,
        mouseCursorPosition: start,
        mouseButton: .left
    ) else {
        failJSON("Failed to create drag start CGEvent")
    }
    down.post(tap: .cghidEventTap)
    for pt in interpolateDragPoints(from: Point2D(x: fx, y: fy), to: Point2D(x: tx, y: ty), steps: steps) {
        let drag = CGEvent(
            mouseEventSource: nil,
            mouseType: .leftMouseDragged,
            mouseCursorPosition: CGPoint(x: pt.x, y: pt.y),
            mouseButton: .left
        )
        drag?.post(tap: .cghidEventTap)
        usleep(10_000)
    }
    let up = CGEvent(
        mouseEventSource: nil,
        mouseType: .leftMouseUp,
        mouseCursorPosition: end,
        mouseButton: .left
    )
    up?.post(tap: .cghidEventTap)
    printJSON(["ok": true, "from": ["x": fx, "y": fy], "to": ["x": tx, "y": ty]])
}

func cmdClipboard(_ args: [String]) {
    let action = (parseFlag("--action", in: args) ?? "read").lowercased()
    let pb = NSPasteboard.general
    switch action {
    case "read":
        let text = pb.string(forType: .string) ?? ""
        printJSON(["ok": true, "action": "read", "text": text])
    case "write":
        guard let text = parseFlag("--text", in: args) else {
            failJSON("--text is required for clipboard write")
        }
        pb.clearContents()
        let ok = pb.setString(text, forType: .string)
        printJSON(["ok": ok, "action": "write", "chars": text.count])
    default:
        failJSON("Unsupported clipboard action: \(action)")
    }
}

final class NotchHudController: NSObject {
    private let panel: NSPanel
    private let titleLabel: NSTextField
    private let detailLabel: NSTextField
    private let killButton: NSButton
    private let allowButton: NSButton
    private let denyButton: NSButton
    private var pendingConfirmId: String?

    override init() {
        let screen = NSScreen.main
        let frame = screen?.frame ?? CGRect(x: 0, y: 0, width: 1440, height: 900)
        let safeTop = Double(screen?.safeAreaInsets.top ?? 0)
        let rect = notchCapsuleRect(
            screenFrame: RectPoints(x: frame.origin.x, y: frame.origin.y, width: frame.width, height: frame.height),
            safeTopInset: safeTop
        )
        panel = NSPanel(
            contentRect: NSRect(x: rect.x, y: rect.y, width: rect.width, height: rect.height),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        panel.level = .statusBar
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]

        let bg = NSVisualEffectView(frame: NSRect(x: 0, y: 0, width: rect.width, height: rect.height))
        bg.material = .hudWindow
        bg.state = .active
        bg.wantsLayer = true
        bg.layer?.cornerRadius = 18
        bg.layer?.masksToBounds = true
        panel.contentView = bg

        titleLabel = NSTextField(labelWithString: "Aria Computer Use")
        titleLabel.font = NSFont.systemFont(ofSize: 12, weight: .semibold)
        titleLabel.textColor = .white
        titleLabel.frame = NSRect(x: 14, y: 22, width: 210, height: 16)

        detailLabel = NSTextField(labelWithString: "Ready")
        detailLabel.font = NSFont.systemFont(ofSize: 11, weight: .regular)
        detailLabel.textColor = NSColor(white: 0.82, alpha: 1.0)
        detailLabel.frame = NSRect(x: 14, y: 6, width: 210, height: 14)

        killButton = NSButton(title: "Stop", target: nil, action: nil)
        killButton.bezelStyle = .rounded
        killButton.frame = NSRect(x: 248, y: 9, width: 58, height: 24)

        allowButton = NSButton(title: "Allow", target: nil, action: nil)
        allowButton.bezelStyle = .rounded
        allowButton.frame = NSRect(x: 186, y: 9, width: 58, height: 24)
        allowButton.isHidden = true

        denyButton = NSButton(title: "Deny", target: nil, action: nil)
        denyButton.bezelStyle = .rounded
        denyButton.frame = NSRect(x: 248, y: 9, width: 58, height: 24)
        denyButton.isHidden = true

        super.init()

        killButton.target = self
        killButton.action = #selector(onKill)
        allowButton.target = self
        allowButton.action = #selector(onAllow)
        denyButton.target = self
        denyButton.action = #selector(onDeny)

        bg.addSubview(titleLabel)
        bg.addSubview(detailLabel)
        bg.addSubview(killButton)
        bg.addSubview(allowButton)
        bg.addSubview(denyButton)
    }

    func handle(_ cmd: HudCommand) {
        switch cmd {
        case let .status(title, detail, _):
            pendingConfirmId = nil
            titleLabel.stringValue = title
            detailLabel.stringValue = detail
            killButton.isHidden = false
            allowButton.isHidden = true
            denyButton.isHidden = true
            panel.orderFrontRegardless()
        case let .confirm(id, prompt):
            pendingConfirmId = id
            titleLabel.stringValue = "Confirm Action"
            detailLabel.stringValue = prompt
            killButton.isHidden = true
            allowButton.isHidden = false
            denyButton.isHidden = false
            panel.orderFrontRegardless()
        case .hide:
            panel.orderOut(nil)
        case .quit:
            NSApp.terminate(nil)
        }
    }

    @objc private func onKill() {
        printJSON(["event": "kill_switch"])
    }

    @objc private func onAllow() {
        if let id = pendingConfirmId {
            printJSON(["event": "confirm_decision", "id": id, "approved": true])
        }
        pendingConfirmId = nil
        allowButton.isHidden = true
        denyButton.isHidden = true
        killButton.isHidden = false
    }

    @objc private func onDeny() {
        if let id = pendingConfirmId {
            printJSON(["event": "confirm_decision", "id": id, "approved": false])
        }
        pendingConfirmId = nil
        allowButton.isHidden = true
        denyButton.isHidden = true
        killButton.isHidden = false
    }
}

func cmdScreenshot(_ args: [String]) {
    guard CGPreflightScreenCaptureAccess() else {
        failJSON("Screen Recording permission not granted (enable in System Settings -> Privacy & Security -> Screen & System Audio Recording)")
    }
    let tmpUrl = FileManager.default.temporaryDirectory
        .appendingPathComponent("aria-macos-shot-\(UUID().uuidString).png")
    defer { try? FileManager.default.removeItem(at: tmpUrl) }

    var captureArgs = ["-x", "-t", "png"]
    if let widStr = parseFlag("--window-id", in: args), let wid = Int(widStr), wid > 0 {
        captureArgs.append(contentsOf: ["-o", "-l", String(wid)])
    }
    captureArgs.append(tmpUrl.path)

    let proc = Process()
    proc.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    proc.arguments = captureArgs
    do {
        try proc.run()
        proc.waitUntilExit()
    } catch {
        failJSON("Failed to invoke screencapture: \(error.localizedDescription)")
    }
    guard proc.terminationStatus == 0, let data = try? Data(contentsOf: tmpUrl), !data.isEmpty else {
        failJSON("screencapture exited with status \(proc.terminationStatus)")
    }
    let screen = NSScreen.main
    let frame = screen?.frame ?? CGRect(x: 0, y: 0, width: 1440, height: 900)
    let scale = Double(screen?.backingScaleFactor ?? 2.0)
    printJSON([
        "ok": true,
        "image_base64": data.base64EncodedString(),
        "width_points": frame.width,
        "height_points": frame.height,
        "scale": scale,
    ])
}

func cmdHud() {
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    let controller = NotchHudController()
    DispatchQueue.global(qos: .userInitiated).async {
        while let line = readLine() {
            if let cmd = HudCommand.parse(jsonLine: line) {
                DispatchQueue.main.async { controller.handle(cmd) }
            }
        }
        DispatchQueue.main.async { NSApp.terminate(nil) }
    }
    app.run()
}

let args = Array(CommandLine.arguments.dropFirst())
guard let sub = args.first else {
    failJSON("Usage: aria-macos-bridge <permissions|windows|observe|screenshot|activate|click|type|press|scroll|drag|clipboard|hud>", code: 2)
}

switch sub {
case "permissions": cmdPermissions()
case "windows": cmdWindows()
case "observe": cmdObserve(Array(args.dropFirst()))
case "screenshot": cmdScreenshot(Array(args.dropFirst()))
case "activate": cmdActivate(Array(args.dropFirst()))
case "click": cmdClick(Array(args.dropFirst()))
case "type": cmdType(Array(args.dropFirst()))
case "press": cmdPress(Array(args.dropFirst()))
case "scroll": cmdScroll(Array(args.dropFirst()))
case "drag": cmdDrag(Array(args.dropFirst()))
case "clipboard": cmdClipboard(Array(args.dropFirst()))
case "hud": cmdHud()
default:
    failJSON("Unknown command: \(sub)", code: 2)
}
