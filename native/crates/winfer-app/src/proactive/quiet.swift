// Whether the user is busy, for proactive messages (`proactive/macos.rs`): who uses the
// microphone, the camera, screen sharing and presentations. All best effort, none of it asks
// for a permission, and everything may be called from any thread.

import AppKit
import CoreAudio
import CoreMediaIO

public typealias WfMicUserCallback = @convention(c) (UnsafeMutableRawPointer?, Int32, UnsafePointer<CChar>) -> Void

private func audioAddress(_ selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: 0)
}

private func audioList(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector) -> [AudioObjectID]? {
    var address = audioAddress(selector)
    var size: UInt32 = 0
    guard AudioObjectGetPropertyDataSize(object, &address, 0, nil, &size) == noErr else { return nil }
    var ids = [AudioObjectID](repeating: 0, count: Int(size) / MemoryLayout<AudioObjectID>.size)
    if ids.isEmpty { return [] }
    guard AudioObjectGetPropertyData(object, &address, 0, nil, &size, &ids) == noErr else { return nil }
    return Array(ids.prefix(Int(size) / MemoryLayout<AudioObjectID>.size))
}

private func audioNumber(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector) -> UInt32? {
    var address = audioAddress(selector)
    var value: UInt32 = 0
    var size = UInt32(MemoryLayout<UInt32>.size)
    return AudioObjectGetPropertyData(object, &address, 0, nil, &size, &value) == noErr ? value : nil
}

/// Calls back once per process with open audio input. False where the system can't tell (before
/// macOS 14.2).
@_cdecl("wf_pro_mic_users")
public func wfProMicUsers(_ ctx: UnsafeMutableRawPointer?, _ cb: WfMicUserCallback) -> Bool {
    // 'prs#', 'piri', 'ppid', 'pbid': spelled out so older SDKs build too.
    guard let processes = audioList(AudioObjectID(kAudioObjectSystemObject), 0x7072_7323) else { return false }
    for process in processes where audioNumber(process, 0x7069_7269) == 1 {
        guard let pid = audioNumber(process, 0x7070_6964) else { continue }
        var address = audioAddress(0x7062_6964)
        var bundle: Unmanaged<CFString>?
        var size = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
        let status = AudioObjectGetPropertyData(process, &address, 0, nil, &size, &bundle)
        let name = status == noErr ? (bundle?.takeRetainedValue() as String? ?? "") : ""
        name.withCString { cb(ctx, Int32(bitPattern: pid), $0) }
    }
    return true
}

/// Whether any input device runs, for whichever process.
@_cdecl("wf_pro_mic_running")
public func wfProMicRunning() -> Bool {
    let devices = audioList(AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyDevices) ?? []
    return devices.contains { device in
        var streams = AudioObjectPropertyAddress(mSelector: kAudioDevicePropertyStreams, mScope: kAudioDevicePropertyScopeInput, mElement: 0)
        var size: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(device, &streams, 0, nil, &size) == noErr, size > 0 else { return false }
        // A device that also plays "runs" while it only plays.
        var output = AudioObjectPropertyAddress(mSelector: kAudioDevicePropertyStreams, mScope: kAudioDevicePropertyScopeOutput, mElement: 0)
        var outputSize: UInt32 = 0
        if AudioObjectGetPropertyDataSize(device, &output, 0, nil, &outputSize) == noErr, outputSize > 0 { return false }
        return audioNumber(device, kAudioDevicePropertyDeviceIsRunningSomewhere) == 1
    }
}

private func cameraRunning() -> Bool {
    var address = CMIOObjectPropertyAddress(
        mSelector: CMIOObjectPropertySelector(kCMIOHardwarePropertyDevices),
        mScope: CMIOObjectPropertyScope(kCMIOObjectPropertyScopeGlobal), mElement: 0)
    let system = CMIOObjectID(kCMIOObjectSystemObject)
    var size: UInt32 = 0
    guard CMIOObjectGetPropertyDataSize(system, &address, 0, nil, &size) == noErr, size > 0 else { return false }
    var devices = [CMIOObjectID](repeating: 0, count: Int(size) / MemoryLayout<CMIOObjectID>.size)
    var used: UInt32 = 0
    guard CMIOObjectGetPropertyData(system, &address, 0, nil, size, &used, &devices) == noErr else { return false }
    return devices.contains { device in
        var running = CMIOObjectPropertyAddress(
            mSelector: CMIOObjectPropertySelector(kCMIODevicePropertyDeviceIsRunningSomewhere),
            mScope: CMIOObjectPropertyScope(kCMIOObjectPropertyScopeWildcard),
            mElement: CMIOObjectPropertyElement(kCMIOObjectPropertyElementWildcard))
        var value: UInt32 = 0
        var got: UInt32 = 0
        let status = CMIOObjectGetPropertyData(device, &running, 0, nil, UInt32(MemoryLayout<UInt32>.size), &got, &value)
        return status == noErr && value != 0
    }
}

private func windows() -> [[String: Any]] {
    CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
}

private func displays() -> [CGDirectDisplayID] {
    var ids = [CGDirectDisplayID](repeating: 0, count: 16)
    var count: UInt32 = 0
    guard CGGetActiveDisplayList(16, &ids, &count) == .success else { return [] }
    return Array(ids.prefix(Int(count)))
}

private func screenShared() -> Bool {
    // Apple's Screen Sharing / remote management.
    if let session = CGSessionCopyCurrentDictionary() as? [String: Any], session["CGSSessionScreenIsShared"] as? Bool == true {
        return true
    }
    // Zoom runs this helper only while it shares the screen.
    return windows().contains { $0[kCGWindowOwnerName as String] as? String == "CptHost" }
}

private let presenters: Set<String> = [
    "com.apple.iWork.Keynote", "com.apple.Keynote", "com.microsoft.Powerpoint", "org.libreoffice.script",
]

/// Mirrored displays (a projector), or a slide show: a presentation app in front with a window
/// over a whole screen, above the ordinary ones.
private func presenting() -> Bool {
    let screens = displays()
    if screens.contains(where: { CGDisplayIsInMirrorSet($0) != 0 }) { return true }
    guard let front = NSWorkspace.shared.frontmostApplication, let bundle = front.bundleIdentifier, presenters.contains(bundle) else { return false }
    let bounds = screens.map { CGDisplayBounds($0) }
    return windows().contains { window in
        guard window[kCGWindowOwnerPID as String] as? pid_t == front.processIdentifier,
              (window[kCGWindowLayer as String] as? Int ?? 0) > 0,
              let rect = window[kCGWindowBounds as String] as? NSDictionary,
              let frame = CGRect(dictionaryRepresentation: rect) else { return false }
        return bounds.contains { frame.contains($0) }
    }
}

/// Bits: 1 camera, 2 screen shared, 4 presenting.
@_cdecl("wf_pro_signals")
public func wfProSignals() -> UInt32 {
    (cameraRunning() ? 1 : 0) | (screenShared() ? 2 : 0) | (presenting() ? 4 : 0)
}

@_cdecl("wf_pro_cue")
public func wfProCue() {
    DispatchQueue.main.async { NSSound(named: "Glass")?.play() }
}
