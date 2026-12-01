// Computer control in the desktop helper (`macos_computer.rs`), so Accessibility and Screen
// Recording are the helper's and not winfer's: the window list, pictures of the screen
// (ScreenCaptureKit from macOS 14, the window server's image below), the accessibility tree and
// its actions, synthetic input, opening apps and text recognition (Vision). What's allowed is
// decided in Rust before anything here runs; this file only does what it's told and reports.
//
// Coordinates are global points from the primary screen's top left, y down (as Accessibility
// and the window list have them). A secure text field's value is never read.

import AppKit
import ApplicationServices
import Carbon.HIToolbox
import CoreGraphics
import Foundation
import ImageIO
@_weakLinked import ScreenCaptureKit
import Vision

public typealias WfJsonCallback = @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<CChar>) -> Void

// MARK: Run loop
//
// The helper's main thread runs NSApplication (accessory: no Dock icon, no menu bar); the IPC
// server's requests come in on background threads. AppKit, NSWorkspace, NSRunningApplication
// and the accessibility API are used on the main thread, ScreenCaptureKit is started there
// (its answers come on its own queues); each wait keeps its timeout, so a busy or stuck main
// thread makes a request fail instead of hanging it.

/// Runs the main run loop; never returns.
@_cdecl("wf_cu_run_main")
public func wfCuRunMain() {
    let app = NSApplication.shared
    _ = app.setActivationPolicy(.accessory)
    app.run()
}

/// `body` on the main thread, waited for at most `timeout` seconds (`nil`: it didn't finish).
func onMain<T>(_ timeout: Double, _ body: @escaping () -> T) -> T? {
    if Thread.isMainThread { return body() }
    let sem = DispatchSemaphore(value: 0)
    let box = Box<T>()
    DispatchQueue.main.async {
        box.value = body()
        sem.signal()
    }
    if sem.wait(timeout: .now() + timeout) == .timedOut { return nil }
    return box.value
}

private final class Box<T>: @unchecked Sendable {
    var value: T?
}

/// Accessibility work on the main thread; a tree walk may take a while (each call has its own
/// 0.5 s messaging timeout).
private let AX_WAIT = 20.0
/// AppKit and NSWorkspace lookups.
private let APPKIT_WAIT = 5.0

private func reply(_ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback, _ obj: Any) {
    let data = (try? JSONSerialization.data(withJSONObject: obj, options: [])) ?? Data("{}".utf8)
    let s = String(data: data, encoding: .utf8) ?? "{}"
    s.withCString { cb(ctx, $0) }
}

private func rectJSON(_ r: CGRect) -> [String: Double] {
    ["x": Double(r.minX), "y": Double(r.minY), "w": Double(r.width), "h": Double(r.height)]
}

private func rectOf(_ any: Any?) -> CGRect? {
    guard let d = any as? [String: Any], let x = d["x"] as? Double, let y = d["y"] as? Double, let w = d["w"] as? Double, let h = d["h"] as? Double else { return nil }
    return CGRect(x: x, y: y, width: w, height: h)
}

private func appInfo(_ pid: pid_t) -> (String?, String?) {
    onMain(APPKIT_WAIT) {
        let app = NSRunningApplication(processIdentifier: pid)
        return (app?.bundleIdentifier, app?.localizedName)
    } ?? (nil, nil)
}

// MARK: Windows

/// The on-screen windows, front to back.
@_cdecl("wf_cu_windows")
public func wfCuWindows(_ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    var apps: [pid_t: (String?, String?)] = [:]
    var out: [[String: Any]] = []
    for w in list {
        let pid = (w[kCGWindowOwnerPID as String] as? NSNumber)?.int32Value ?? 0
        let id = (w[kCGWindowNumber as String] as? NSNumber)?.uint32Value ?? 0
        let layer = (w[kCGWindowLayer as String] as? NSNumber)?.intValue ?? 0
        let alpha = (w[kCGWindowAlpha as String] as? NSNumber)?.doubleValue ?? 1
        guard alpha > 0, let bounds = w[kCGWindowBounds as String] as? NSDictionary, let frame = CGRect(dictionaryRepresentation: bounds) else { continue }
        if apps[pid] == nil { apps[pid] = appInfo(pid) }
        let (bundle, name) = apps[pid] ?? (nil, nil)
        var d: [String: Any] = ["id": id, "pid": pid, "layer": layer, "frame": rectJSON(frame)]
        d["bundle_id"] = bundle ?? NSNull()
        d["app_name"] = name ?? (w[kCGWindowOwnerName as String] as? String) ?? NSNull()
        d["title"] = (w[kCGWindowName as String] as? String) ?? NSNull()
        out.append(d)
    }
    reply(ctx, cb, out)
}

@_cdecl("wf_cu_app_info")
public func wfCuAppInfo(_ pid: Int32, _ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    let (bundle, name) = appInfo(pid)
    reply(ctx, cb, ["bundle_id": bundle ?? NSNull(), "app_name": name ?? NSNull()] as [String: Any])
}

// MARK: Accessibility

@_silgen_name("_AXUIElementGetWindow")
private func axWindowID(_ element: AXUIElement, _ id: UnsafeMutablePointer<CGWindowID>) -> AXError

private func attr(_ el: AXUIElement, _ name: String) -> CFTypeRef? {
    var v: CFTypeRef?
    return AXUIElementCopyAttributeValue(el, name as CFString, &v) == .success ? v : nil
}

private func str(_ el: AXUIElement, _ name: String) -> String? {
    guard let s = attr(el, name) as? String, !s.isEmpty else { return nil }
    return s
}

private func element(_ v: CFTypeRef?) -> AXUIElement? {
    guard let v, CFGetTypeID(v) == AXUIElementGetTypeID() else { return nil }
    return (v as! AXUIElement)
}

private func frameOf(_ el: AXUIElement) -> CGRect? {
    guard let p = attr(el, kAXPositionAttribute), let s = attr(el, kAXSizeAttribute), CFGetTypeID(p) == AXValueGetTypeID(), CFGetTypeID(s) == AXValueGetTypeID() else { return nil }
    var point = CGPoint.zero
    var size = CGSize.zero
    guard AXValueGetValue(p as! AXValue, .cgPoint, &point), AXValueGetValue(s as! AXValue, .cgSize, &size) else { return nil }
    return CGRect(origin: point, size: size)
}

private func actions(_ el: AXUIElement) -> [String] {
    var names: CFArray?
    guard AXUIElementCopyActionNames(el, &names) == .success, let list = names as? [String] else { return [] }
    return list
}

private func children(_ el: AXUIElement, max: Int) -> [AXUIElement] {
    var v: CFArray?
    guard AXUIElementCopyAttributeValues(el, kAXChildrenAttribute as CFString, 0, max, &v) == .success, let list = v as? [AXUIElement] else { return [] }
    return list
}

private func isSecure(_ role: String?, _ subrole: String?) -> Bool {
    role == "AXSecureTextField" || subrole == "AXSecureTextField"
}

private func label(_ el: AXUIElement) -> String? {
    str(el, kAXTitleAttribute) ?? str(el, kAXDescriptionAttribute) ?? str(el, kAXPlaceholderValueAttribute) ?? str(el, kAXHelpAttribute)
}

/// The value as text, never of a secure field; long text is cut here already.
private func valueText(_ el: AXUIElement, role: String?, subrole: String?) -> String? {
    if isSecure(role, subrole) { return nil }
    guard let v = attr(el, kAXValueAttribute) else { return nil }
    var s: String?
    if let t = v as? String { s = t } else if let n = v as? NSNumber { s = n.stringValue }
    guard var text = s, !text.isEmpty else { return nil }
    if text.count > 400 { text = String(text.prefix(400)) }
    return text
}

private func url(_ v: CFTypeRef?) -> String? {
    guard let v else { return nil }
    if CFGetTypeID(v) == CFURLGetTypeID() { return (v as! URL).absoluteString }
    if let s = v as? String, !s.isEmpty { return s }
    return nil
}

/// Normalizes text read from a browser's address bar into a URL, or nil if it's empty or looks
/// like a plain search query rather than a web address.
private func normalizeAddressBarURL(_ raw: String) -> String? {
    let s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !s.isEmpty, !s.contains(where: { $0.isWhitespace }) else { return nil }
    let lower = s.lowercased()
    for prefix in ["http://", "https://", "file://", "about:", "chrome://", "edge://", "brave://", "arc://", "favorites://"] {
        if lower.hasPrefix(prefix) { return s }
    }
    let hostPart = s.split(separator: "/", maxSplits: 1, omittingEmptySubsequences: false).first.map(String.init) ?? s
    let hostLower = hostPart.lowercased()
    if hostLower == "localhost" || hostLower.hasPrefix("localhost:") || hostPart.hasPrefix("127.0.0.1") {
        return "http://" + s
    }
    guard hostPart.contains(".") else { return nil }
    let hostOnly = hostPart.split(separator: ":", maxSplits: 1).first.map(String.init) ?? hostPart
    guard !hostOnly.isEmpty, hostOnly.contains("."), !hostOnly.hasPrefix("."), !hostOnly.hasSuffix(".") else { return nil }
    return "https://" + s
}

/// Whether an accessibility element outside `AXWebArea` is a browser's address bar (never a
/// password / secure field).
private func isAddressBar(_ el: AXUIElement, role: String?, subrole: String?) -> Bool {
    guard !isSecure(role, subrole) else { return false }
    guard role == "AXTextField" || role == "AXComboBox" else { return false }
    let hints = [
        str(el, kAXIdentifierAttribute),
        str(el, kAXDescriptionAttribute),
        str(el, kAXTitleAttribute),
        str(el, kAXPlaceholderValueAttribute),
    ].compactMap { $0?.lowercased() }
    return hints.contains { h in
        h.contains("address")
            || h.contains("adresse")
            || h.contains("adressleiste")
            || h.contains("urlbar")
            || h.contains("omnibox")
            || h.contains("location")
            || h.contains("web_browser_address")
            || (h.contains("url") && !h.contains("password") && !h.contains("passwort"))
    }
}

/// The address a browser window shows and the labels of its own chrome controls (never descending
/// into `AXWebArea` and never reading secure text fields).
/// Priority for URL: window document -> `AXWebArea` `AXURL` -> non-secure address bar ->
/// `"about:blank"` when the chrome walk completed without any web area.
private func browserWindowMeta(_ win: AXUIElement) -> (url: String?, controls: [String]) {
    let docURL: String? = {
        if let doc = url(attr(win, kAXDocumentAttribute)), doc.contains(":") { return doc }
        return nil
    }()
    var webAreaURL: String?
    var addressBarURL: String?
    var controls: [String] = []
    if let desc = str(win, kAXDescriptionAttribute), desc.count <= 60 {
        controls.append(desc)
    }
    var queue: [(AXUIElement, Int)] = [(win, 0)]
    var next = 0
    var seen = 0
    var complete = true
    var webArea = false
    let deadline = Date().addingTimeInterval(0.6)
    while next < queue.count {
        if seen >= 400 || Date() > deadline { complete = false; break }
        let (el, depth) = queue[next]
        next += 1
        seen += 1
        let role = str(el, kAXRoleAttribute)
        let subrole = str(el, kAXSubroleAttribute)
        if isSecure(role, subrole) { continue }
        if role == "AXWebArea" {
            if webAreaURL == nil, let u = url(attr(el, kAXURLAttribute)) {
                webAreaURL = u
            }
            webArea = true
            continue
        }
        if depth <= 8 && controls.count < 200 && CONTROL_ROLES.contains(role ?? "") {
            for name in [kAXTitleAttribute, kAXDescriptionAttribute] {
                if let s = str(el, name), s.count <= 60 { controls.append(s) }
            }
            if role == "AXStaticText", let s = str(el, kAXValueAttribute), s.count <= 60 {
                controls.append(s)
            }
        }
        if addressBarURL == nil && isAddressBar(el, role: role, subrole: subrole) {
            if let raw = valueText(el, role: role, subrole: subrole), let candidate = normalizeAddressBarURL(raw) {
                addressBarURL = candidate
            }
        }
        let kids = children(el, max: 41)
        if kids.count > 40 || (depth >= 12 && !kids.isEmpty) { complete = false }
        if depth < 12 { queue.append(contentsOf: kids.prefix(40).map { ($0, depth + 1) }) }
    }
    let resolved = docURL ?? webAreaURL ?? addressBarURL ?? (complete && !webArea ? "about:blank" : nil)
    return (resolved, controls)
}

/// The address a window shows: its document, else its web area's URL or non-secure address bar.
private func windowURL(_ win: AXUIElement) -> String? {
    browserWindowMeta(win).url
}

private func isFileDialog(_ win: AXUIElement?) -> Bool {
    guard let win else { return false }
    let id = (str(win, kAXIdentifierAttribute) ?? "").lowercased()
    if id.contains("panel") && (id.contains("open") || id.contains("save")) { return true }
    let title = (str(win, kAXTitleAttribute) ?? "").lowercased()
    return ["open", "save", "save as", "öffnen", "sichern", "speichern", "speichern unter", "export", "exportieren"].contains(title) && str(win, kAXSubroleAttribute) != "AXStandardWindow" || str(win, kAXRoleAttribute) == "AXSheet" && !title.isEmpty && ["save", "sichern", "speichern"].contains(where: { title.contains($0) })
}

private func ownWindow(_ el: AXUIElement) -> AXUIElement? {
    if str(el, kAXRoleAttribute) == "AXWindow" { return el }
    return element(attr(el, kAXWindowAttribute))
}

private func info(_ el: AXUIElement?) -> [String: Any] {
    guard let el, let role = str(el, kAXRoleAttribute) else { return ["exists": false] }
    var pid: pid_t = 0
    AXUIElementGetPid(el, &pid)
    let subrole = str(el, kAXSubroleAttribute)
    var d: [String: Any] = ["exists": true, "pid": pid, "role": role, "actions": actions(el)]
    d["subrole"] = subrole ?? NSNull()
    d["label"] = label(el) ?? (role == "AXStaticText" ? valueText(el, role: role, subrole: subrole) : nil) ?? NSNull()
    d["identifier"] = str(el, kAXIdentifierAttribute) ?? NSNull()
    if let f = frameOf(el) { d["frame"] = rectJSON(f) }
    var settable: DarwinBoolean = false
    AXUIElementIsAttributeSettable(el, kAXValueAttribute as CFString, &settable)
    d["value_settable"] = settable.boolValue
    let win = ownWindow(el)
    if let win {
        d["window_title"] = str(win, kAXTitleAttribute) ?? NSNull()
        d["url"] = windowURL(win) ?? NSNull()
    }
    d["file_dialog"] = isFileDialog(win)
    return d
}

private let storeLock = NSLock()
/// The elements of the last tree, by id (`generation.index`).
private var store: [String: AXUIElement] = [:]
private var generation = 0

private func stored(_ id: String) -> AXUIElement? {
    storeLock.lock()
    defer { storeLock.unlock() }
    return store[id]
}

private func appElement(_ pid: pid_t) -> AXUIElement {
    let app = AXUIElementCreateApplication(pid)
    AXUIElementSetMessagingTimeout(app, 0.5)
    return app
}

/// The windows of an app: id, title, frame, whether it has the focus; when `isBrowser` is true,
/// also its address and chrome control labels (for private/incognito detection).
@_cdecl("wf_cu_app_windows")
public func wfCuAppWindows(_ pid: Int32, _ isBrowser: Bool, _ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    let out: Any = onMain(AX_WAIT) { () -> Any in
        let app = appElement(pid)
        let focused = element(attr(app, kAXFocusedWindowAttribute))
        var out: [[String: Any]] = []
        for win in (attr(app, kAXWindowsAttribute) as? [AXUIElement]) ?? [] {
            var id: CGWindowID = 0
            var d: [String: Any] = [:]
            if axWindowID(win, &id) == .success { d["id"] = id }
            d["title"] = str(win, kAXTitleAttribute) ?? NSNull()
            if let f = frameOf(win) { d["frame"] = rectJSON(f) }
            if isBrowser {
                let meta = browserWindowMeta(win)
                d["url"] = meta.url ?? NSNull()
                d["controls"] = meta.controls
            }
            d["focused"] = focused.map { CFEqual($0, win) } ?? false
            out.append(d)
        }
        return out
    } ?? [Any]()
    reply(ctx, cb, out)
}

/// The tree of an app's focused window (or the app's, with no window), within the limits.
@_cdecl("wf_cu_tree")
public func wfCuTree(_ pid: Int32, _ maxDepth: Int32, _ maxNodes: Int32, _ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    let out: Any = onMain(AX_WAIT) { () -> Any in
        let app = appElement(pid)
        let root = element(attr(app, kAXFocusedWindowAttribute)) ?? element(attr(app, kAXMainWindowAttribute)) ?? app
        storeLock.lock()
        generation += 1
        let gen = generation
        store = [:]
        storeLock.unlock()
        var count = 0
        var elements: [String: AXUIElement] = [:]
        func walk(_ el: AXUIElement, _ depth: Int) -> [String: Any] {
            count += 1
            let id = "\(gen).\(count)"
            elements[id] = el
            let role = str(el, kAXRoleAttribute)
            let subrole = str(el, kAXSubroleAttribute)
            var d: [String: Any] = ["id": id, "actions": actions(el)]
            d["role"] = role ?? NSNull()
            d["subrole"] = subrole ?? NSNull()
            d["title"] = str(el, kAXTitleAttribute) ?? NSNull()
            d["description"] = str(el, kAXDescriptionAttribute) ?? NSNull()
            d["placeholder"] = str(el, kAXPlaceholderValueAttribute) ?? NSNull()
            d["help"] = str(el, kAXHelpAttribute) ?? NSNull()
            d["identifier"] = str(el, kAXIdentifierAttribute) ?? NSNull()
            d["value"] = valueText(el, role: role, subrole: subrole) ?? NSNull()
            if let f = frameOf(el) { d["frame"] = rectJSON(f) }
            if let e = attr(el, kAXEnabledAttribute) as? Bool { d["enabled"] = e }
            if let f = attr(el, kAXFocusedAttribute) as? Bool { d["focused"] = f }
            var kids: [[String: Any]] = []
            // Not into web pages' depths beyond the limits, and never past the node budget.
            if depth + 1 < Int(maxDepth) {
                for c in children(el, max: 150) {
                    if count >= Int(maxNodes) { break }
                    kids.append(walk(c, depth + 1))
                }
            }
            d["children"] = kids
            return d
        }
        let tree = walk(root, 0)
        storeLock.lock()
        if generation == gen { store = elements }
        storeLock.unlock()
        return tree
    } ?? ["error": "the app didn't answer in time"]
    reply(ctx, cb, out)
}

@_cdecl("wf_cu_element")
public func wfCuElement(_ id: UnsafePointer<CChar>, _ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    let out: Any = onMain(AX_WAIT) { () -> Any in
        return info(stored(String(cString: id)))
    } ?? [String: Any]()
    reply(ctx, cb, out)
}

@_cdecl("wf_cu_element_at")
public func wfCuElementAt(_ x: Double, _ y: Double, _ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    let out: Any = onMain(AX_WAIT) { () -> Any in
        let system = AXUIElementCreateSystemWide()
        AXUIElementSetMessagingTimeout(system, 0.5)
        var el: AXUIElement?
        _ = AXUIElementCopyElementAtPosition(system, Float(x), Float(y), &el)
        return info(el)
    } ?? [String: Any]()
    reply(ctx, cb, out)
}

@_cdecl("wf_cu_focused")
public func wfCuFocused(_ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    let out: Any = onMain(AX_WAIT) { () -> Any in
        let system = AXUIElementCreateSystemWide()
        AXUIElementSetMessagingTimeout(system, 0.5)
        return info(element(attr(system, kAXFocusedUIElementAttribute)))
    } ?? [String: Any]()
    reply(ctx, cb, out)
}

/// The front app as Accessibility knows it (0 without access).
@_cdecl("wf_cu_focused_pid")
public func wfCuFocusedPid() -> Int32 {
    onMain(AX_WAIT) { () -> Int32 in
        let system = AXUIElementCreateSystemWide()
        AXUIElementSetMessagingTimeout(system, 0.5)
        guard let app = element(attr(system, kAXFocusedApplicationAttribute)) else { return 0 }
        var pid: pid_t = 0
        AXUIElementGetPid(app, &pid)
        return pid
    } ?? 0
}

/// An accessibility action on a stored element. AXError's raw value; -1: no such element.
@_cdecl("wf_cu_ax_action")
public func wfCuAxAction(_ id: UnsafePointer<CChar>, _ action: UnsafePointer<CChar>) -> Int32 {
    onMain(AX_WAIT) { () -> Int32 in
        guard let el = stored(String(cString: id)) else { return -1 }
        return AXUIElementPerformAction(el, String(cString: action) as CFString).rawValue
    } ?? -25204
}

@_cdecl("wf_cu_ax_set_value")
public func wfCuAxSetValue(_ id: UnsafePointer<CChar>, _ text: UnsafePointer<CChar>) -> Int32 {
    onMain(AX_WAIT) { () -> Int32 in
        guard let el = stored(String(cString: id)) else { return -1 }
        return AXUIElementSetAttributeValue(el, kAXValueAttribute as CFString, String(cString: text) as CFString).rawValue
    } ?? -25204
}

/// Gives a stored element the keyboard focus (and raises its window).
@_cdecl("wf_cu_ax_focus")
public func wfCuAxFocus(_ id: UnsafePointer<CChar>) -> Int32 {
    onMain(AX_WAIT) { () -> Int32 in
        guard let el = stored(String(cString: id)) else { return -1 }
        if let win = ownWindow(el) { _ = AXUIElementPerformAction(win, kAXRaiseAction as CFString) }
        return AXUIElementSetAttributeValue(el, kAXFocusedAttribute as CFString, kCFBooleanTrue).rawValue
    } ?? -25204
}

// MARK: Input

private let source = CGEventSource(stateID: .combinedSessionState)

private func post(_ e: CGEvent?) -> Bool {
    guard let e else { return false }
    e.post(tap: .cghidEventTap)
    return true
}

@_cdecl("wf_cu_move")
public func wfCuMove(_ x: Double, _ y: Double) -> Bool {
    post(CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: CGPoint(x: x, y: y), mouseButton: .left))
}

/// A click at a point: `button` 0 left, 1 right; `count` 2 for a double click.
@_cdecl("wf_cu_click")
public func wfCuClick(_ x: Double, _ y: Double, _ button: Int32, _ count: Int32) -> Bool {
    let p = CGPoint(x: x, y: y)
    let (down, up, b): (CGEventType, CGEventType, CGMouseButton) = button == 1 ? (.rightMouseDown, .rightMouseUp, .right) : (.leftMouseDown, .leftMouseUp, .left)
    guard wfCuMove(x, y) else { return false }
    usleep(30_000)
    for i in 1...max(1, Int(count)) {
        let d = CGEvent(mouseEventSource: source, mouseType: down, mouseCursorPosition: p, mouseButton: b)
        let u = CGEvent(mouseEventSource: source, mouseType: up, mouseCursorPosition: p, mouseButton: b)
        d?.setIntegerValueField(.mouseEventClickState, value: Int64(i))
        u?.setIntegerValueField(.mouseEventClickState, value: Int64(i))
        guard post(d) else { return false }
        usleep(15_000)
        guard post(u) else { return false }
        usleep(40_000)
    }
    return true
}

/// Brings the app `pid` to the front with its focused window raised and main, so the keys sent
/// to it reach that window (and not, say, a floating panel of winfer's that holds the keyboard).
/// Whether it is the front app afterwards.
@_cdecl("wf_cu_activate")
public func wfCuActivate(_ pid: Int32) -> Bool {
    let asked = onMain(AX_WAIT) { () -> Bool in
        let app = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(app, 0.5)
        _ = AXUIElementSetAttributeValue(app, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
        if let win = element(attr(app, kAXFocusedWindowAttribute as String)) ?? element(attr(app, kAXMainWindowAttribute as String)) {
            _ = AXUIElementPerformAction(win, kAXRaiseAction as CFString)
            _ = AXUIElementSetAttributeValue(win, kAXMainAttribute as CFString, kCFBooleanTrue)
        }
        NSRunningApplication(processIdentifier: pid)?.activate(options: [])
        return true
    } ?? false
    guard asked else { return false }
    // Activation is asynchronous: wait a little for it.
    for _ in 0..<20 {
        if NSWorkspace.shared.frontmostApplication?.processIdentifier == pid { return true }
        usleep(25_000)
    }
    return NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
}

/// Posts a keyboard event to the process `pid` (0: to whatever has the keyboard).
private func postKey(_ e: CGEvent?, _ pid: Int32) -> Bool {
    guard let e else { return false }
    if pid > 0 { e.postToPid(pid) } else { e.post(tap: .cghidEventTap) }
    return true
}

private func key(_ code: CGKeyCode, _ flags: CGEventFlags, _ text: String?, _ pid: Int32) -> Bool {
    let d = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: true)
    let u = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: false)
    for e in [d, u] {
        e?.flags = flags
        if let text {
            let units = Array(text.utf16)
            e?.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units)
        }
    }
    guard postKey(d, pid) else { return false }
    usleep(8_000)
    return postKey(u, pid)
}

/// A key with modifiers (CGEventFlags) for the app `pid` (0: whatever has the keyboard). `ch`
/// non-zero: the character the key types (set on the event, so the layout doesn't change what it
/// means).
@_cdecl("wf_cu_key")
public func wfCuKey(_ code: UInt16, _ ch: UInt32, _ flags: UInt64, _ pid: Int32) -> Bool {
    let text = ch == 0 ? nil : Unicode.Scalar(ch).map { String(Character($0)) }
    return key(CGKeyCode(code), CGEventFlags(rawValue: flags), text, pid)
}

/// Types text at the keyboard focus of the app `pid` (0: whatever has the keyboard), as key
/// events carrying the characters.
@_cdecl("wf_cu_type")
public func wfCuType(_ text: UnsafePointer<CChar>, _ pid: Int32) -> Bool {
    var chunk = ""
    func flush() -> Bool {
        defer { chunk = "" }
        return chunk.isEmpty || key(0, [], chunk, pid)
    }
    for ch in String(cString: text) {
        switch ch {
        case "\n", "\r", "\r\n":
            guard flush(), key(36, [], nil, pid) else { return false }
        case "\t":
            guard flush(), key(48, [], nil, pid) else { return false }
        default:
            chunk.append(ch)
            if chunk.utf16.count >= 16 { guard flush() else { return false } }
        }
        usleep(4_000)
    }
    return flush()
}

/// Scrolls by lines at a point (`x` < 0: where the pointer is); positive `dy` down, `dx` right.
@_cdecl("wf_cu_scroll")
public func wfCuScroll(_ x: Double, _ y: Double, _ dx: Int32, _ dy: Int32) -> Bool {
    if x >= 0 { guard wfCuMove(x, y) else { return false }; usleep(30_000) }
    return post(CGEvent(scrollWheelEvent2Source: source, units: .line, wheelCount: 2, wheel1: -dy, wheel2: -dx, wheel3: 0))
}

// MARK: Apps

@_cdecl("wf_cu_find_app")
public func wfCuFindApp(_ name: UnsafePointer<CChar>, _ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    let out: Any = onMain(APPKIT_WAIT) { () -> Any in
        let wanted = String(cString: name).trimmingCharacters(in: .whitespaces)
        let fold = { (s: String) in s.folding(options: [.caseInsensitive, .diacriticInsensitive], locale: nil) }
        if let app = NSWorkspace.shared.runningApplications.first(where: { $0.localizedName.map(fold) == fold(wanted) }), let b = app.bundleIdentifier {
            return ["bundle_id": b, "app_name": app.localizedName ?? wanted]
        }
        let dirs = ["/Applications", "/System/Applications", "/System/Applications/Utilities", "/Applications/Utilities", NSHomeDirectory() + "/Applications"]
        for dir in dirs {
            guard let items = try? FileManager.default.contentsOfDirectory(atPath: dir) else { continue }
            if let hit = items.first(where: { fold($0) == fold(wanted + ".app") }), let bundle = Bundle(path: dir + "/" + hit), let b = bundle.bundleIdentifier {
                let shown = (bundle.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String) ?? (bundle.object(forInfoDictionaryKey: "CFBundleName") as? String) ?? wanted
                return ["bundle_id": b, "app_name": shown]
            }
        }
        return [String: Any]()
    } ?? [String: Any]()
    reply(ctx, cb, out)
}

/// Launches the app, or brings it to the front.
/// Opens the web address `url` in the app with bundle id `bundle` (empty: the default browser),
/// bringing it to the front.
@_cdecl("wf_cu_open_url")
public func wfCuOpenUrl(_ url: UnsafePointer<CChar>, _ bundle: UnsafePointer<CChar>, _ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    let (address, id) = (String(cString: url), String(cString: bundle))
    let sem = DispatchSemaphore(value: 0)
    let box = Box<[String: Any]>()
    DispatchQueue.main.async {
        guard let target = URL(string: address), ["http", "https"].contains(target.scheme?.lowercased() ?? "") else {
            box.value = ["ok": false, "error": "not a web address: \(address)"]
            sem.signal()
            return
        }
        let app = id.isEmpty ? NSWorkspace.shared.urlForApplication(toOpen: target) : NSWorkspace.shared.urlForApplication(withBundleIdentifier: id)
        guard let app else {
            box.value = ["ok": false, "error": id.isEmpty ? "no browser is set up for web addresses" : "no app with the bundle id \(id) is installed"]
            sem.signal()
            return
        }
        let config = NSWorkspace.OpenConfiguration()
        config.activates = true
        NSWorkspace.shared.open([target], withApplicationAt: app, configuration: config) { opened, err in
            if let err { box.value = ["ok": false, "error": err.localizedDescription] } else { box.value = ["ok": true, "app_name": opened?.localizedName ?? app.deletingPathExtension().lastPathComponent] }
            sem.signal()
        }
    }
    _ = sem.wait(timeout: .now() + 10)
    reply(ctx, cb, box.value ?? ["ok": false, "error": "macOS didn't answer in time"])
}

@_cdecl("wf_cu_open_app")
public func wfCuOpenApp(_ bundle: UnsafePointer<CChar>, _ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    let id = String(cString: bundle)
    let sem = DispatchSemaphore(value: 0)
    let box = Box<[String: Any]>()
    // Started on the main thread; NSWorkspace answers on a queue of its own.
    DispatchQueue.main.async {
        guard let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: id) else {
            box.value = ["ok": false, "error": "no app with the bundle id \(id) is installed"]
            sem.signal()
            return
        }
        let config = NSWorkspace.OpenConfiguration()
        config.activates = true
        NSWorkspace.shared.openApplication(at: url, configuration: config) { app, err in
            if let err { box.value = ["ok": false, "error": err.localizedDescription] } else { box.value = ["ok": true, "pid": app?.processIdentifier ?? 0, "app_name": app?.localizedName ?? id] }
            sem.signal()
        }
    }
    _ = sem.wait(timeout: .now() + 10)
    reply(ctx, cb, box.value ?? ["ok": false, "error": "macOS didn't answer in time"])
}

// MARK: Pictures and text

/// How far apart the darkest and the brightest of 32×32 samples are (0…255): about 0 for a
/// blank picture (all black without Screen Recording, or one color).
private func contrast(_ img: CGImage) -> Int {
    let n = 32
    var px = [UInt8](repeating: 0, count: n * n * 4)
    let ok = px.withUnsafeMutableBytes { buf -> Bool in
        guard let ctx = CGContext(data: buf.baseAddress, width: n, height: n, bitsPerComponent: 8, bytesPerRow: n * 4, space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return false }
        ctx.interpolationQuality = .low
        ctx.draw(img, in: CGRect(x: 0, y: 0, width: n, height: n))
        return true
    }
    guard ok else { return 0 }
    var lo = 255, hi = 0
    for i in stride(from: 0, to: px.count, by: 4) {
        let l = (Int(px[i]) * 3 + Int(px[i + 1]) * 6 + Int(px[i + 2])) / 10
        lo = min(lo, l)
        hi = max(hi, l)
    }
    return max(0, hi - lo)
}

/// The front app (AppKit's view): bundle id, name, pid.
@_cdecl("wf_cu_frontmost")
public func wfCuFrontmost(_ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    let out: [String: Any] = onMain(APPKIT_WAIT) { () -> [String: Any] in
        guard let app = NSWorkspace.shared.frontmostApplication else { return [:] }
        return ["bundle_id": app.bundleIdentifier ?? NSNull(), "app_name": app.localizedName ?? NSNull(), "pid": app.processIdentifier]
    } ?? [:]
    reply(ctx, cb, out)
}

private func scaled(_ img: CGImage, maxEdge: Int) -> CGImage {
    let longest = max(img.width, img.height)
    guard longest > maxEdge, maxEdge > 0 else { return img }
    let f = Double(maxEdge) / Double(longest)
    let (w, h) = (max(1, Int(Double(img.width) * f)), max(1, Int(Double(img.height) * f)))
    guard let c = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else { return img }
    c.interpolationQuality = .high
    c.draw(img, in: CGRect(x: 0, y: 0, width: w, height: h))
    return c.makeImage() ?? img
}

private func encode(_ img: CGImage, png: Bool) -> Data? {
    let data = NSMutableData()
    guard let dest = CGImageDestinationCreateWithData(data, (png ? "public.png" : "public.jpeg") as CFString, 1, nil) else { return nil }
    let opts: [CFString: Any] = png ? [:] : [kCGImageDestinationLossyCompressionQuality: 0.75]
    CGImageDestinationAddImage(dest, img, opts as CFDictionary)
    return CGImageDestinationFinalize(dest) ? data as Data : nil
}

private func recognize(_ img: CGImage, frame: CGRect) -> [[String: Any]] {
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = true
    if #available(macOS 13.0, *) { req.automaticallyDetectsLanguage = true } else { req.recognitionLanguages = ["de-DE", "en-US"] }
    do { try VNImageRequestHandler(cgImage: img, options: [:]).perform([req]) } catch { return [] }
    return (req.results ?? []).compactMap { obs in
        guard let best = obs.topCandidates(1).first else { return nil }
        let b = obs.boundingBox
        let r = CGRect(x: frame.minX + b.minX * frame.width, y: frame.minY + (1 - b.maxY) * frame.height, width: b.width * frame.width, height: b.height * frame.height)
        return ["text": best.string, "confidence": Double(best.confidence), "frame": rectJSON(r)]
    }
}

private struct Shot {
    var image: CGImage?
    var frame = CGRect.zero
    var method = ""
    var error: String?
}

@available(macOS 14.0, *)
private func sckShot(rect: CGRect?, window: CGWindowID?, exclude: Set<pid_t>, except: Set<CGWindowID>) -> Shot {
    var shot = Shot(method: "screencapturekit")
    let sem = DispatchSemaphore(value: 0)
    var content: SCShareableContent?
    DispatchQueue.main.async {
        SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: true) { c, e in
            content = c
            if let e { shot.error = e.localizedDescription }
            sem.signal()
        }
    }
    if sem.wait(timeout: .now() + 5) == .timedOut { shot.error = "macOS didn't list the screen's windows in time"; return shot }
    guard let content else { shot.error = shot.error ?? "no screen content"; return shot }
    let config = SCStreamConfiguration()
    config.showsCursor = false
    let filter: SCContentFilter
    if let window {
        guard let w = content.windows.first(where: { $0.windowID == window }) else { shot.error = "the window isn't on screen"; return shot }
        filter = SCContentFilter(desktopIndependentWindow: w)
        shot.frame = w.frame
    } else {
        let r = rect ?? CGDisplayBounds(CGMainDisplayID())
        let mid = CGPoint(x: r.midX, y: r.midY)
        guard let d = content.displays.first(where: { CGDisplayBounds($0.displayID).contains(mid) }) ?? content.displays.first else { shot.error = "no display"; return shot }
        let bounds = CGDisplayBounds(d.displayID)
        filter = SCContentFilter(display: d, excludingApplications: content.applications.filter { exclude.contains($0.processID) }, exceptingWindows: content.windows.filter { except.contains($0.windowID) })
        shot.frame = r.intersection(bounds)
        if shot.frame.isNull || shot.frame.isEmpty { shot.error = "the area isn't on a screen"; return shot }
        config.sourceRect = CGRect(x: shot.frame.minX - bounds.minX, y: shot.frame.minY - bounds.minY, width: shot.frame.width, height: shot.frame.height)
    }
    let scale = CGFloat(filter.pointPixelScale)
    config.width = max(1, Int(shot.frame.width * scale))
    config.height = max(1, Int(shot.frame.height * scale))
    DispatchQueue.main.async {
        SCScreenshotManager.captureImage(contentFilter: filter, configuration: config) { img, e in
            shot.image = img
            if let e { shot.error = e.localizedDescription }
            sem.signal()
        }
    }
    if sem.wait(timeout: .now() + 5) == .timedOut { shot.error = "the picture took too long" }
    return shot
}

/// Before macOS 14: the window server's picture of exactly the windows that may show.
private func cgShot(rect: CGRect?, window: CGWindowID?, exclude: Set<pid_t>, except: Set<CGWindowID>) -> Shot {
    var shot = Shot(method: "windowlist")
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    if let window {
        guard let w = list.first(where: { ($0[kCGWindowNumber as String] as? NSNumber)?.uint32Value == window }), let b = w[kCGWindowBounds as String] as? NSDictionary, let f = CGRect(dictionaryRepresentation: b) else {
            shot.error = "the window isn't on screen"
            return shot
        }
        shot.frame = f
        var one: [UnsafeRawPointer?] = [UnsafeRawPointer(bitPattern: UInt(window))]
        guard let array = CFArrayCreate(nil, &one, 1, nil) else { shot.error = "no window"; return shot }
        shot.image = CGImage(windowListFromArrayScreenBounds: f, windowArray: array, imageOption: [.boundsIgnoreFraming, .bestResolution])
    } else {
        shot.frame = rect ?? CGDisplayBounds(CGMainDisplayID())
        var ids: [UnsafeRawPointer?] = []
        for w in list {
            let pid = (w[kCGWindowOwnerPID as String] as? NSNumber)?.int32Value ?? 0
            let id = (w[kCGWindowNumber as String] as? NSNumber)?.uint32Value ?? 0
            if id != 0 && (!exclude.contains(pid) || except.contains(id)) { ids.append(UnsafeRawPointer(bitPattern: UInt(id))) }
        }
        guard let array = CFArrayCreate(nil, &ids, ids.count, nil) else { shot.error = "no windows"; return shot }
        shot.image = CGImage(windowListFromArrayScreenBounds: shot.frame, windowArray: array, imageOption: .bestResolution)
    }
    if shot.image == nil { shot.error = shot.error ?? "macOS gave no picture" }
    return shot
}

/// A picture of an area (`rect`) or a window (`window_id`), leaving out the processes in
/// `exclude_pids` except their `except_windows`; scaled to `max_edge`, with the text in it
/// (`ocr`) and/or the image (`image`, JPEG unless `png`).
@_cdecl("wf_cu_capture")
public func wfCuCapture(_ request: UnsafePointer<CChar>, _ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    guard let req = (try? JSONSerialization.jsonObject(with: Data(String(cString: request).utf8))) as? [String: Any] else {
        return reply(ctx, cb, ["ok": false, "error": "bad request"])
    }
    let rect = rectOf(req["rect"])
    let window = (req["window_id"] as? NSNumber)?.uint32Value
    let exclude = Set(((req["exclude_pids"] as? [NSNumber]) ?? []).map { $0.int32Value })
    let except = Set(((req["except_windows"] as? [NSNumber]) ?? []).map { $0.uint32Value })
    let maxEdge = (req["max_edge"] as? NSNumber)?.intValue ?? 1568
    let png = (req["png"] as? Bool) ?? false
    var shot: Shot
    if #available(macOS 14.0, *) { shot = sckShot(rect: rect, window: window, exclude: exclude, except: except) } else { shot = cgShot(rect: rect, window: window, exclude: exclude, except: except) }
    guard let full = shot.image else { return reply(ctx, cb, ["ok": false, "error": shot.error ?? "no picture"]) }
    var out: [String: Any] = ["ok": true, "frame": rectJSON(shot.frame), "method": shot.method, "pixel_width": full.width, "pixel_height": full.height]
    if (req["stats"] as? Bool) ?? false { out["contrast"] = contrast(full) }
    if (req["ocr"] as? Bool) ?? false { out["lines"] = recognize(full, frame: shot.frame) }
    if (req["image"] as? Bool) ?? true {
        let small = scaled(full, maxEdge: maxEdge)
        guard let data = encode(small, png: png) else { return reply(ctx, cb, ["ok": false, "error": "couldn't encode the picture"]) }
        out["image"] = data.base64EncodedString()
        out["mime"] = png ? "image/png" : "image/jpeg"
        out["width"] = small.width
        out["height"] = small.height
    }
    reply(ctx, cb, out)
}

// MARK: Observation
//
// What Rust needs to decide whether the front window may be looked at at all (observe.rs); the
// text itself comes from `wf_cu_capture` of that one window, without an image.

/// Zoom runs this helper only while it shares the screen.
private let SHARING_PROCESSES = ["CptHost"]

/// Locked, screensaver or sleeping display, secure keyboard input, screen sharing, the interface
/// language and the front app.
@_cdecl("wf_ob_state")
public func wfObState(_ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    let session = CGSessionCopyCurrentDictionary() as? [String: Any]
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    let shared = session?["CGSSessionScreenIsShared"] as? Bool == true
        || list.contains { SHARING_PROCESSES.contains($0[kCGWindowOwnerName as String] as? String ?? "") }
    var out: [String: Any]? = onMain(APPKIT_WAIT) { () -> [String: Any] in
        let front = NSWorkspace.shared.frontmostApplication
        let saver = NSWorkspace.shared.runningApplications.contains { $0.bundleIdentifier == "com.apple.ScreenSaver.Engine" }
        return [
            "screensaver": saver || CGDisplayIsAsleep(CGMainDisplayID()) != 0,
            "front_pid": front?.processIdentifier ?? 0,
            "front_bundle": front?.bundleIdentifier ?? NSNull(),
            "front_app": front?.localizedName ?? NSNull(),
        ]
    }
    // Without an answer, or without a login session to ask, it counts as locked.
    let locked = out == nil || session == nil
        || session?["CGSSessionScreenIsLocked"] as? Bool == true
        || session?["kCGSSessionOnConsoleKey"] as? Bool == false
        || out?["front_bundle"] as? String == "com.apple.loginwindow"
    out = out ?? [:]
    out?["locked"] = locked
    out?["shared"] = shared
    out?["secure_input"] = IsSecureEventInputEnabled()
    out?["language"] = Locale.preferredLanguages.first ?? ""
    reply(ctx, cb, out ?? [:])
}

/// Roles whose labels are a browser's own controls (not tab titles).
private let CONTROL_ROLES: Set<String> = ["AXButton", "AXStaticText", "AXPopUpButton", "AXMenuButton", "AXGroup", "AXImage", "AXToolbar"]

/// The focused window of an app: id, frame, title, address, the labels of its controls (not of a
/// web page) and whether it has a password field. `maxNodes`: how far it is searched for one.
@_cdecl("wf_ob_front")
public func wfObFront(_ pid: Int32, _ maxNodes: Int32, _ ctx: UnsafeMutableRawPointer?, _ cb: WfJsonCallback) {
    let out: Any = onMain(AX_WAIT) { () -> Any in
        let app = appElement(pid)
        guard let win = element(attr(app, kAXFocusedWindowAttribute)) ?? element(attr(app, kAXMainWindowAttribute)) else { return [String: Any]() }
        var d: [String: Any] = [:]
        var id: CGWindowID = 0
        if axWindowID(win, &id) == .success { d["window_id"] = id }
        if let f = frameOf(win) { d["frame"] = rectJSON(f) }
        d["title"] = str(win, kAXTitleAttribute) ?? NSNull()
        d["url"] = windowURL(win) ?? NSNull()
        var password = false
        if let focused = element(attr(app, kAXFocusedUIElementAttribute)) {
            password = isSecure(str(focused, kAXRoleAttribute), str(focused, kAXSubroleAttribute))
        }
        var controls: [String] = []
        var seen = 0
        var cut = false
        let deadline = Date().addingTimeInterval(2.0)
        // Breadth first, so the controls near the top are read even in a huge window.
        var queue: [(AXUIElement, Int, Bool)] = [(win, 0, false)]
        var next = 0
        while next < queue.count && !password {
            if seen >= Int(maxNodes) || Date() > deadline { cut = true; break }
            let (el, depth, inPage) = queue[next]
            next += 1
            seen += 1
            let role = str(el, kAXRoleAttribute)
            if isSecure(role, str(el, kAXSubroleAttribute)) { password = true; break }
            let page = inPage || role == "AXWebArea"
            if !page && depth <= 8 && controls.count < 200 && CONTROL_ROLES.contains(role ?? "") {
                for name in [kAXTitleAttribute, kAXDescriptionAttribute] {
                    if let s = str(el, name), s.count <= 60 { controls.append(s) }
                }
                if role == "AXStaticText", let s = str(el, kAXValueAttribute), s.count <= 60 { controls.append(s) }
            }
            if depth >= 40 { cut = true; continue }
            let kids = children(el, max: 150)
            if kids.count == 150 { cut = true }
            queue.append(contentsOf: kids.map { ($0, depth + 1, page) })
        }
        d["controls"] = controls
        d["password_field"] = password
        d["unsearched"] = cut
        return d
    } ?? [String: Any]()
    reply(ctx, cb, out)
}
