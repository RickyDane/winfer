// The desktop companion's macOS side (`desktop/macos.rs`): how its windows float, the screens,
// the menu bar item, popup menus and global shortcuts (Carbon's hot keys, which need no
// permission). Everything is called on the main thread. Changes to windows and menus run right
// after the caller returns, in order: ordering a window calls back into GPUI at once.
//
// Rects are in points with the origin at the top left of the primary screen, y downwards.

import AppKit
import Carbon.HIToolbox

public typealias WfDeskEventCallback = @convention(c) (Int32, UInt32) -> Void
public typealias WfDeskScreenCallback = @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<CChar>, UnsafePointer<Double>, Bool) -> Void

private var deskEvents: WfDeskEventCallback?

private func later(_ work: @escaping () -> Void) {
    DispatchQueue.main.async(execute: work)
}

/// The GPUI `NSView` behind a `NativeWindow`.
private func nsView(of view: UnsafeMutableRawPointer?) -> NSView? {
    guard let view else { return nil }
    return Unmanaged<NSView>.fromOpaque(view).takeUnretainedValue()
}

/// The window of a GPUI view, kept alive for the work queued on it.
private func window(of view: UnsafeMutableRawPointer?) -> NSWindow? {
    nsView(of: view)?.window
}

private var hoverTrackerKey: UInt8 = 0

/// GPUI's `.hover` and `.group_hover` listeners only update on `MouseMoveEvent`, not
/// `MouseExitEvent`, so leaving a floating window leaves `mouse_position` inside the window and
/// keeps hover chrome stuck visible. Forwarding `mouseExited` as an offscreen `mouseMoved` clears
/// every hover and group_hover hitbox in the window.
private final class HoverExitTracker: NSResponder {
    weak var view: NSView?
    private var inside = false
    private var needsClear = false

    init(view: NSView) {
        self.view = view
        super.init()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func mouseEntered(with event: NSEvent) {
        inside = true
        needsClear = true
    }

    override func mouseExited(with event: NSEvent) {
        inside = false
        needsClear = true
        let flags = event.modifierFlags
        let timestamp = event.timestamp
        later { [weak self] in
            guard let self, !self.inside, NSEvent.pressedMouseButtons == 0 else { return }
            self.sendOffscreenMove(modifierFlags: flags, timestamp: timestamp)
        }
    }

    func noteIfInside() {
        guard let window = view?.window else { return }
        if window.frame.contains(NSEvent.mouseLocation) {
            inside = true
            needsClear = true
        }
    }

    func clearIfOutside() {
        guard needsClear, NSEvent.pressedMouseButtons == 0, let window = view?.window else { return }
        if !window.frame.contains(NSEvent.mouseLocation) {
            inside = false
            sendOffscreenMove(modifierFlags: NSEvent.modifierFlags, timestamp: ProcessInfo.processInfo.systemUptime)
        }
    }

    func clearNow() {
        inside = false
        guard needsClear else { return }
        sendOffscreenMove(modifierFlags: NSEvent.modifierFlags, timestamp: ProcessInfo.processInfo.systemUptime)
    }

    private func sendOffscreenMove(modifierFlags: NSEvent.ModifierFlags, timestamp: TimeInterval) {
        guard let view, let window = view.window else { return }
        needsClear = false
        guard let synthetic = NSEvent.mouseEvent(
            with: .mouseMoved,
            location: NSPoint(x: -10000, y: -10000),
            modifierFlags: modifierFlags,
            timestamp: timestamp,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 0,
            clickCount: 0,
            pressure: 0
        ) else { return }
        view.mouseMoved(with: synthetic)
    }
}

private func hoverTracker(of view: NSView) -> HoverExitTracker? {
    objc_getAssociatedObject(view, &hoverTrackerKey) as? HoverExitTracker
}

private func installHoverExitTracker(on view: NSView) {
    if hoverTracker(of: view) != nil { return }
    let tracker = HoverExitTracker(view: view)
    objc_setAssociatedObject(view, &hoverTrackerKey, tracker, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
    let options: NSTrackingArea.Options = [.mouseEnteredAndExited, .activeAlways, .inVisibleRect]
    let area = NSTrackingArea(rect: .zero, options: options, owner: tracker, userInfo: nil)
    view.addTrackingArea(area)
}

/// AppKit's y grows upwards from the primary screen's bottom left; flipping is its own inverse.
private func flipped(_ r: NSRect) -> NSRect {
    let top = NSScreen.screens.first?.frame.maxY ?? 0
    return NSRect(x: r.origin.x, y: top - r.maxY, width: r.width, height: r.height)
}

@_cdecl("wf_desk_listen")
public func wfDeskListen(_ cb: WfDeskEventCallback) {
    deskEvents = cb
}

@_cdecl("wf_desk_screens")
public func wfDeskScreens(_ ctx: UnsafeMutableRawPointer?, _ cb: WfDeskScreenCallback) {
    for (index, screen) in NSScreen.screens.enumerated() {
        let number = (screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.uint32Value ?? 0
        // The display's UUID outlives restarts; its number doesn't have to.
        var id = String(number)
        if let uuid = CGDisplayCreateUUIDFromDisplayID(number)?.takeRetainedValue(), let text = CFUUIDCreateString(nil, uuid) {
            id = text as String
        }
        let frame = flipped(screen.frame)
        let visible = flipped(screen.visibleFrame)
        var rects: [Double] = [frame, visible].flatMap { [Double($0.origin.x), Double($0.origin.y), Double($0.width), Double($0.height)] }
        rects.append(Double(screen.backingScaleFactor))
        id.withCString { name in
            rects.withUnsafeBufferPointer { cb(ctx, name, $0.baseAddress!, index == 0) }
        }
    }
}

@_cdecl("wf_desk_pointer")
public func wfDeskPointer(_ out: UnsafeMutablePointer<Double>) {
    let at = flipped(NSRect(origin: NSEvent.mouseLocation, size: .zero))
    out[0] = Double(at.origin.x)
    out[1] = Double(at.origin.y)
}

/// kind 0: the companion's windows; 1: a desktop card; 2: a drawing overlay (a whole screen,
/// click-through until told otherwise). From the bottom: cards, the overlay (over the menu bar and
/// the Dock, so it can point at them), the bubble and its panel (clickable while the overlay is).
@_cdecl("wf_desk_float")
public func wfDeskFloat(_ rawView: UnsafeMutableRawPointer?, _ kind: Int32) {
    guard let view = nsView(of: rawView), let window = view.window else { return }
    later {
        let card = kind == 1
        let overlay = kind == 2
        let responder = window.firstResponder
        // Borderless: no frame, corners or shadow of its own around what GPUI paints.
        window.styleMask = [.borderless, .nonactivatingPanel]
        window.makeFirstResponder(responder)
        window.isOpaque = false
        window.backgroundColor = .clear
        window.hasShadow = false
        window.level = card ? .floating : overlay ? .statusBar : NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue + 1)
        window.collectionBehavior = card
            ? [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
            : [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
        window.hidesOnDeactivate = false
        window.canHide = false
        window.isExcludedFromWindowsMenu = true
        if overlay {
            window.ignoresMouseEvents = true
            overlays.add(window)
        } else {
            installHoverExitTracker(on: view)
        }
        if let panel = window as? NSPanel {
            // A click on it leaves the keyboard where it is.
            panel.becomesKeyOnlyIfNeeded = true
        }
    }
}

/// The overlay windows there are.
private let overlays = NSHashTable<NSWindow>.weakObjects()

/// Confirms (event kind 2) once the main thread gets here, after everything queued before; with
/// `force` (the watchdog) every overlay lets clicks through and goes first. Any thread.
@_cdecl("wf_desk_release_overlays")
public func wfDeskReleaseOverlays(_ force: Bool) {
    later {
        if force {
            for window in overlays.allObjects {
                window.ignoresMouseEvents = true
                window.orderOut(nil)
            }
        }
        deskEvents?(2, 0)
    }
}

@_cdecl("wf_desk_click_through")
public func wfDeskClickThrough(_ rawView: UnsafeMutableRawPointer?, _ through: Bool) {
    guard let view = nsView(of: rawView), let window = view.window else { return }
    later {
        window.ignoresMouseEvents = through
        if through {
            hoverTracker(of: view)?.clearNow()
        }
        // Overlays only. Taking the mouse, it goes under the menu bar: the menu bar item (and
        // its "Stop Drawing") stays clickable. Cards stay at `.floating`.
        if overlays.contains(window) {
            window.level = through ? .statusBar : NSWindow.Level(rawValue: NSWindow.Level.mainMenu.rawValue - 1)
        }
    }
}

@_cdecl("wf_desk_frame")
public func wfDeskFrame(_ view: UnsafeMutableRawPointer?, _ out: UnsafeMutablePointer<Double>) -> Bool {
    guard let window = window(of: view) else { return false }
    let r = flipped(window.frame)
    out[0] = Double(r.origin.x)
    out[1] = Double(r.origin.y)
    out[2] = Double(r.width)
    out[3] = Double(r.height)
    return true
}

@_cdecl("wf_desk_set_frame")
public func wfDeskSetFrame(_ view: UnsafeMutableRawPointer?, _ x: Double, _ y: Double, _ w: Double, _ h: Double) {
    guard let window = window(of: view) else { return }
    later { window.setFrame(flipped(NSRect(x: x, y: y, width: w, height: h)), display: true) }
}

@_cdecl("wf_desk_order")
public func wfDeskOrder(_ rawView: UnsafeMutableRawPointer?, _ how: Int32) {
    guard let view = nsView(of: rawView), let window = view.window else { return }
    later {
        switch how {
        case 0:
            hoverTracker(of: view)?.clearNow()
            window.orderOut(nil)
        case 1:
            window.orderFrontRegardless()
            if !window.ignoresMouseEvents {
                hoverTracker(of: view)?.noteIfInside()
            }
        default:
            window.makeKeyAndOrderFront(nil)
            if !window.ignoresMouseEvents {
                hoverTracker(of: view)?.noteIfInside()
            }
        }
    }
}

@_cdecl("wf_desk_clear_hover")
public func wfDeskClearHover(_ rawView: UnsafeMutableRawPointer?) {
    guard let view = nsView(of: rawView) else { return }
    later {
        hoverTracker(of: view)?.clearIfOutside()
    }
}

private final class MenuTarget: NSObject {
    @objc func picked(_ item: NSMenuItem) {
        deskEvents?(0, UInt32(item.tag))
    }
}

private let menuTarget = MenuTarget()
private var statusItem: NSStatusItem?

private func menu(_ ids: UnsafePointer<UInt32>, _ flags: UnsafePointer<UInt8>, _ count: Int, _ titles: UnsafePointer<CChar>) -> NSMenu {
    let titles = String(cString: titles).components(separatedBy: "\n")
    let menu = NSMenu()
    menu.autoenablesItems = false
    for i in 0..<count {
        if flags[i] & 2 != 0 {
            menu.addItem(.separator())
            continue
        }
        let item = NSMenuItem(title: i < titles.count ? titles[i] : "", action: #selector(MenuTarget.picked(_:)), keyEquivalent: "")
        item.target = menuTarget
        item.tag = Int(ids[i])
        item.state = flags[i] & 1 != 0 ? .on : .off
        menu.addItem(item)
    }
    return menu
}

@_cdecl("wf_desk_tray")
public func wfDeskTray(_ ids: UnsafePointer<UInt32>, _ flags: UnsafePointer<UInt8>, _ count: Int, _ titles: UnsafePointer<CChar>, _ mark: Int32) {
    let built = menu(ids, flags, count, titles)
    later {
        if statusItem == nil {
            let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
            statusItem = item
        }
        // "Jarvis steuert" while Jarvis controls the computer, "✎" while an overlay takes the mouse.
        if mark == 2 {
            statusItem?.button?.image = nil
            statusItem?.button?.title = "◉ Jarvis steuert"
        } else if mark == 1 {
            statusItem?.button?.image = nil
            statusItem?.button?.title = "✎"
        } else if mark == 3, #available(macOS 11, *), let image = NSImage(systemSymbolName: "eye", accessibilityDescription: "winfer is watching") {
            image.isTemplate = true
            statusItem?.button?.title = ""
            statusItem?.button?.image = image
        } else if mark == 3 {
            statusItem?.button?.image = nil
            statusItem?.button?.title = "👁"
        } else if #available(macOS 11, *), let image = NSImage(systemSymbolName: "waveform.circle", accessibilityDescription: "winfer") {
            image.isTemplate = true
            statusItem?.button?.title = ""
            statusItem?.button?.image = image
        } else {
            statusItem?.button?.title = "winfer"
        }
        statusItem?.button?.toolTip = mark == 2 ? "Jarvis controls the computer (Esc stops)" : mark == 1 ? "winfer: drawing on the screen (Esc stops)" : mark == 3 ? "winfer is watching (click to see or pause)" : "winfer"
        statusItem?.menu = built
    }
}

@_cdecl("wf_desk_tray_remove")
public func wfDeskTrayRemove() {
    later {
        if let item = statusItem { NSStatusBar.system.removeStatusItem(item) }
        statusItem = nil
    }
}

@_cdecl("wf_desk_popup")
public func wfDeskPopup(_ ids: UnsafePointer<UInt32>, _ flags: UnsafePointer<UInt8>, _ count: Int, _ titles: UnsafePointer<CChar>) {
    let built = menu(ids, flags, count, titles)
    // On the run loop, not the main queue: the menu tracks in a loop of its own, during which
    // the queue (GPUI's tasks) must go on.
    RunLoop.main.perform { _ = built.popUp(positioning: nil, at: NSEvent.mouseLocation, in: nil) }
}

private var hotKeys: [EventHotKeyRef] = []
private var hotKeyHandler: EventHandlerRef?
/// "wnfr"
private let hotKeySignature: OSType = 0x776e_6672

private func installHotKeyHandler() {
    guard hotKeyHandler == nil else { return }
    var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
    InstallEventHandler(GetApplicationEventTarget(), { _, event, _ in
        var id = EventHotKeyID()
        let status = GetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID), nil, MemoryLayout<EventHotKeyID>.size, nil, &id)
        guard status == noErr, id.signature == hotKeySignature else { return OSStatus(eventNotHandledErr) }
        deskEvents?(1, id.id)
        return noErr
    }, 1, &spec, nil, &hotKeyHandler)
}

@_cdecl("wf_desk_hotkeys_clear")
public func wfDeskHotkeysClear() {
    for key in hotKeys { UnregisterEventHotKey(key) }
    hotKeys.removeAll()
}

/// modifiers: 1 control, 2 option, 4 command, 8 shift.
@_cdecl("wf_desk_hotkey")
public func wfDeskHotkey(_ id: UInt32, _ key: UInt32, _ modifiers: UInt8) -> Bool {
    installHotKeyHandler()
    var carbon = 0
    if modifiers & 1 != 0 { carbon |= controlKey }
    if modifiers & 2 != 0 { carbon |= optionKey }
    if modifiers & 4 != 0 { carbon |= cmdKey }
    if modifiers & 8 != 0 { carbon |= shiftKey }
    var ref: EventHotKeyRef?
    let status = RegisterEventHotKey(key, UInt32(carbon), EventHotKeyID(signature: hotKeySignature, id: id), GetApplicationEventTarget(), 0, &ref)
    guard status == noErr, let ref else { return false }
    hotKeys.append(ref)
    return true
}

private var escapeKey: EventHotKeyRef?

/// Esc as a global shortcut sending `id`, apart from the others; 0 lets go of it.
@_cdecl("wf_desk_escape")
public func wfDeskEscape(_ id: UInt32) -> Bool {
    if let key = escapeKey { UnregisterEventHotKey(key) }
    escapeKey = nil
    guard id != 0 else { return true }
    installHotKeyHandler()
    return RegisterEventHotKey(UInt32(kVK_Escape), 0, EventHotKeyID(signature: hotKeySignature, id: id), GetApplicationEventTarget(), 0, &escapeKey) == noErr
}

/// Seconds since the last real mouse or keyboard input (the hardware's, not posted events').
@_cdecl("wf_desk_input_idle")
public func wfDeskInputIdle() -> Double {
    let any = CGEventType(rawValue: ~0)!
    return CGEventSource.secondsSinceLastEventType(.hidSystemState, eventType: any)
}

/// The front app's bundle id (empty if none).
@_cdecl("wf_desk_front_app")
public func wfDeskFrontApp(_ out: UnsafeMutablePointer<CChar>, _ size: Int) {
    let id = NSWorkspace.shared.frontmostApplication?.bundleIdentifier ?? ""
    _ = id.withCString { strncpy(out, $0, size - 1) }
    out[size - 1] = 0
}
