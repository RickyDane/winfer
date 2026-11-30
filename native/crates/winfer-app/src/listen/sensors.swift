// What macOS can tell about a video call or screen sharing (`listen/calls.rs`): other apps
// recording (the wake listener's own check), the input device and cameras running, and the
// screen being shared. Reading properties only: nothing is opened and no permission is asked.

import CoreAudio
import CoreGraphics
import CoreMediaIO
import Foundation

/// Whether the system's default input runs for any process.
private func inputRunning() -> Bool {
    guard let input = AudioDevices.defaultInput() else { return false }
    var address = AudioObjectPropertyAddress(mSelector: kAudioDevicePropertyDeviceIsRunningSomewhere, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    var running: UInt32 = 0
    var size = UInt32(MemoryLayout<UInt32>.size)
    return AudioObjectGetPropertyData(input, &address, 0, nil, &size, &running) == noErr && running != 0
}

private func cameraRunning() -> Bool {
    // Element 0 is the main one (its name changed in macOS 12).
    var address = CMIOObjectPropertyAddress(mSelector: CMIOObjectPropertySelector(kCMIOHardwarePropertyDevices), mScope: CMIOObjectPropertyScope(kCMIOObjectPropertyScopeGlobal), mElement: 0)
    let system = CMIOObjectID(kCMIOObjectSystemObject)
    var size: UInt32 = 0
    guard CMIOObjectGetPropertyDataSize(system, &address, 0, nil, &size) == 0, size > 0 else { return false }
    var devices = [CMIOObjectID](repeating: 0, count: Int(size) / MemoryLayout<CMIOObjectID>.size)
    var used: UInt32 = 0
    guard CMIOObjectGetPropertyData(system, &address, 0, nil, size, &used, &devices) == 0 else { return false }
    address.mSelector = CMIOObjectPropertySelector(kCMIODevicePropertyDeviceIsRunningSomewhere)
    return devices.contains { device in
        var running: UInt32 = 0
        var used: UInt32 = 0
        return CMIOObjectGetPropertyData(device, &address, 0, nil, UInt32(MemoryLayout<UInt32>.size), &used, &running) == 0 && running != 0
    }
}

/// macOS's screen sharing (and remote management) marks the login session.
private func screenShared() -> Bool {
    guard let session = CGSessionCopyCurrentDictionary() as? [String: Any] else { return false }
    return (session["CGSSessionScreenIsShared"] as? NSNumber)?.boolValue ?? false
}

/// Bits: 1 another app records (its name in `name`), 2 apps can be listed, 4 the input runs,
/// 8 a camera runs, 16 the screen is shared. Not on the main thread.
@_cdecl("wf_calls_state")
public func wfCallsState(_ name: UnsafeMutablePointer<CChar>?, _ len: Int32) -> Int32 {
    var flags: Int32 = 0
    var other = ""
    if #available(macOS 14.2, *) {
        flags |= 2
        if let app = otherAppRecording() {
            flags |= 1
            other = app
        }
    }
    if let name, len > 0 {
        other.withCString { _ = strlcpy(name, $0, Int(len)) }
    }
    if inputRunning() { flags |= 4 }
    if cameraRunning() { flags |= 8 }
    if screenShared() { flags |= 16 }
    return flags
}
