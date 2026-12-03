// Input-only microphone capture on macOS: a CoreAudio AUHAL unit with its output disabled, bound
// to one device. Unlike AVAudioEngine's input node it never pairs the microphone with the default
// output in a `CADefaultDeviceAggregate`, so Bluetooth headphones playing something are left alone.
// Used by dictation (`dictation/macos.swift`) and the wake listener (`wake/listener.swift`).
// Everything here but the render callback and the property listener runs on `audioQueue`.

import AudioToolbox
import AVFoundation
import CoreAudio
import Foundation

let systemAudioObject = AudioObjectID(kAudioObjectSystemObject)

/// What CoreAudio says about the devices.
enum AudioDevices {
    private static func address(_ selector: AudioObjectPropertySelector, _ scope: AudioObjectPropertyScope = kAudioObjectPropertyScopeGlobal) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress(mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain)
    }

    private static func value<T>(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector, _ initial: T, scope: AudioObjectPropertyScope = kAudioObjectPropertyScopeGlobal) -> T? {
        var address = address(selector, scope)
        var value = initial
        var size = UInt32(MemoryLayout<T>.size)
        let status = withUnsafeMutableBytes(of: &value) { AudioObjectGetPropertyData(object, &address, 0, nil, &size, $0.baseAddress!) }
        return status == noErr ? value : nil
    }

    static func all() -> [AudioDeviceID] {
        var address = address(kAudioHardwarePropertyDevices)
        var size: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(systemAudioObject, &address, 0, nil, &size) == noErr, size > 0 else { return [] }
        var ids = [AudioDeviceID](repeating: 0, count: Int(size) / MemoryLayout<AudioDeviceID>.size)
        guard AudioObjectGetPropertyData(systemAudioObject, &address, 0, nil, &size, &ids) == noErr else { return [] }
        return Array(ids.prefix(Int(size) / MemoryLayout<AudioDeviceID>.size))
    }

    static func inputChannels(_ device: AudioDeviceID) -> Int {
        var address = address(kAudioDevicePropertyStreamConfiguration, kAudioDevicePropertyScopeInput)
        var size: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(device, &address, 0, nil, &size) == noErr, size > 0 else { return 0 }
        let raw = UnsafeMutableRawPointer.allocate(byteCount: Int(size), alignment: MemoryLayout<AudioBufferList>.alignment)
        defer { raw.deallocate() }
        guard AudioObjectGetPropertyData(device, &address, 0, nil, &size, raw) == noErr else { return 0 }
        return UnsafeMutableAudioBufferListPointer(raw.assumingMemoryBound(to: AudioBufferList.self)).reduce(0) { $0 + Int($1.mNumberChannels) }
    }

    static func name(_ device: AudioDeviceID) -> String? {
        let name: Unmanaged<CFString>?? = value(device, kAudioObjectPropertyName, nil)
        return (name ?? nil)?.takeRetainedValue() as String?
    }

    static func isAlive(_ device: AudioDeviceID) -> Bool {
        (value(device, kAudioDevicePropertyDeviceIsAlive, UInt32(0)) ?? 0) != 0
    }

    static func sampleRate(_ device: AudioDeviceID) -> Double {
        value(device, kAudioDevicePropertyNominalSampleRate, Double(0)) ?? 0
    }

    private static func transport(_ device: AudioDeviceID) -> UInt32 {
        value(device, kAudioDevicePropertyTransportType, UInt32(0)) ?? 0
    }

    static func isBluetooth(_ device: AudioDeviceID) -> Bool {
        [kAudioDeviceTransportTypeBluetooth, kAudioDeviceTransportTypeBluetoothLE].contains(transport(device))
    }

    static func isBuiltIn(_ device: AudioDeviceID) -> Bool {
        transport(device) == kAudioDeviceTransportTypeBuiltIn
    }

    private static func systemDevice(_ selector: AudioObjectPropertySelector) -> AudioDeviceID? {
        value(systemAudioObject, selector, AudioDeviceID(kAudioObjectUnknown)).flatMap { $0 == kAudioObjectUnknown ? nil : $0 }
    }

    static func defaultInput() -> AudioDeviceID? { systemDevice(kAudioHardwarePropertyDefaultInputDevice) }
    static func defaultOutput() -> AudioDeviceID? { systemDevice(kAudioHardwarePropertyDefaultOutputDevice) }

    /// Steady-state output pipeline latency (device + safety offset + buffer + stream) in ms.
    static func outputLatencyMs(_ device: AudioDeviceID) -> UInt32 {
        let rate = sampleRate(device)
        guard rate > 0 else { return 0 }
        let devLat = value(device, kAudioDevicePropertyLatency, UInt32(0), scope: kAudioDevicePropertyScopeOutput) ?? 0
        let safety = value(device, kAudioDevicePropertySafetyOffset, UInt32(0), scope: kAudioDevicePropertyScopeOutput) ?? 0
        let buf = value(device, kAudioDevicePropertyBufferFrameSize, UInt32(0), scope: kAudioDevicePropertyScopeOutput) ?? 0
        var streamLat: UInt32 = 0
        var sAddr = address(kAudioDevicePropertyStreams, kAudioDevicePropertyScopeOutput)
        var sSize: UInt32 = 0
        if AudioObjectGetPropertyDataSize(device, &sAddr, 0, nil, &sSize) == noErr, sSize > 0 {
            var streams = [AudioStreamID](repeating: 0, count: Int(sSize) / MemoryLayout<AudioStreamID>.size)
            if AudioObjectGetPropertyData(device, &sAddr, 0, nil, &sSize, &streams) == noErr, let first = streams.first {
                streamLat = value(first, kAudioStreamPropertyLatency, UInt32(0)) ?? 0
            }
        }
        let frames = Double(devLat) + Double(safety) + Double(buf) + Double(streamLat)
        return UInt32((frames / rate * 1000.0).rounded(.up))
    }

    /// Cold-start lead-in (ms) needed when opening a fresh output stream so Bluetooth/HDMI/USB
    /// outputs wake and unmute before short clips ("Hm?", "Hmm?", "Yes, sir?") begin.
    static func outputColdStartMs(_ device: AudioDeviceID) -> UInt32 {
        let lat = outputLatencyMs(device)
        switch transport(device) {
        case kAudioDeviceTransportTypeBluetooth, kAudioDeviceTransportTypeBluetoothLE, kAudioDeviceTransportTypeAirPlay:
            return max(lat + 400, 600)
        case kAudioDeviceTransportTypeHDMI, kAudioDeviceTransportTypeDisplayPort, kAudioDeviceTransportTypeThunderbolt:
            return max(lat + 250, 350)
        case kAudioDeviceTransportTypeBuiltIn:
            return max(lat + 20, 40)
        default:
            return max(lat + 80, 120)
        }
    }

    /// The input device called `name` (as Settings → Voice lists them), or the system's default
    /// input when none is asked for or it isn't connected.
    static func resolveInput(_ name: String?) -> AudioDeviceID? {
        if let name, !name.isEmpty {
            let inputs = all().filter { isAlive($0) && inputChannels($0) > 0 }
            // The setting is stored trimmed; some devices' names end in a space.
            if let found = inputs.first(where: { self.name($0) == name }) ?? inputs.first(where: { self.name($0)?.trimmingCharacters(in: .whitespacesAndNewlines) == name }) {
                return found
            }
        }
        return defaultInput().flatMap { inputChannels($0) > 0 ? $0 : nil }
    }
}

// The C listener API with a token as its context: removing a Swift closure from the block API
// silently does nothing (each bridging makes a new block), and a token can't dangle.
private var routeChecks: [Int: () -> Void] = [:]
private var lastRouteToken = 0
private let routeListener: AudioObjectPropertyListenerProc = { _, _, _, context in
    let token = Int(bitPattern: context)
    audioQueue.async { routeChecks[token]?() }
    return noErr
}

/// Watches CoreAudio properties and calls `changed`, once, when `current()` no longer is what it
/// was. Comparing keeps notifications that change nothing here (say, the private aggregate device
/// voice processing makes) from restarting a capture.
final class RouteWatcher<State: Equatable> {
    private let token: Int
    private var listening: [(AudioObjectID, AudioObjectPropertyAddress)] = []
    private var scheduled = false
    private var stopped = false

    init(initial: State, listen: [(AudioObjectID?, AudioObjectPropertySelector)], current: @escaping () -> State, changed: @escaping (State) -> Void) {
        lastRouteToken += 1
        token = lastRouteToken
        routeChecks[token] = { [weak self] in
            guard let self, !self.scheduled else { return }
            self.scheduled = true
            // They come in bursts, with the devices still settling.
            audioQueue.asyncAfter(deadline: .now() + 0.3) { [weak self] in
                guard let self, !self.stopped else { return }
                self.scheduled = false
                let now = current()
                guard now != initial else { return }
                self.stop()
                changed(now)
            }
        }
        for (object, selector) in listen {
            guard let object else { continue }
            var address = AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
            if AudioObjectAddPropertyListener(object, &address, routeListener, UnsafeMutableRawPointer(bitPattern: token)) == noErr {
                listening.append((object, address))
            }
        }
        // Whatever changed while the capture was starting.
        routeChecks[token]?()
    }

    func stop() {
        guard !stopped else { return }
        stopped = true
        for (object, address) in listening {
            var address = address
            AudioObjectRemovePropertyListener(object, &address, routeListener, UnsafeMutableRawPointer(bitPattern: token))
        }
        listening.removeAll()
        routeChecks[token] = nil
    }
}

struct CaptureError: Error {
    let message: String
}

/// Collects the render callback's slices into buffers of one length. Only on `audioQueue`.
private final class Chunker {
    let format: AVAudioFormat
    let size: Int
    var pending: [Float] = []
    var closed = false
    let deliver: (AVAudioPCMBuffer) -> Void

    init(format: AVAudioFormat, size: Int, deliver: @escaping (AVAudioPCMBuffer) -> Void) {
        self.format = format
        self.size = size
        self.deliver = deliver
    }

    func add(_ samples: [Float]) {
        guard !closed else { return }
        pending += samples
        while !closed && pending.count >= size { emit(size) }
    }

    func emit(_ count: Int) {
        guard count > 0, let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(count)), let out = buffer.floatChannelData?[0] else { return }
        pending.withUnsafeBufferPointer { out.update(from: $0.baseAddress!, count: count) }
        buffer.frameLength = AVAudioFrameCount(count)
        pending.removeFirst(count)
        deliver(buffer)
    }
}

/// Where each render slice goes for the level meter (Rust's `voice::mic`); nothing is kept.
typealias MicLevelSink = @convention(c) (UnsafePointer<Float>?, Int32, Double) -> Void
private var micLevelSink: MicLevelSink?

@_cdecl("wf_mic_set_level_sink")
public func wfMicSetLevelSink(_ sink: @convention(c) (UnsafePointer<Float>?, Int32, Double) -> Void) {
    micLevelSink = sink
}

/// What the render callback works with, allocated up front.
private final class RenderContext {
    let unit: AudioUnit
    let chunker: Chunker
    let capacity: Int
    let channels: Int
    let sampleRate: Double
    let samples: UnsafeMutablePointer<Float>
    let list: UnsafeMutableAudioBufferListPointer

    init(unit: AudioUnit, chunker: Chunker, capacity: Int, channels: Int, sampleRate: Double) {
        self.sampleRate = sampleRate
        self.unit = unit
        self.chunker = chunker
        self.capacity = capacity
        self.channels = channels
        samples = UnsafeMutablePointer<Float>.allocate(capacity: capacity * channels)
        samples.initialize(repeating: 0, count: capacity * channels)
        list = AudioBufferList.allocate(maximumBuffers: channels)
    }

    deinit {
        samples.deallocate()
        free(list.unsafeMutablePointer)
    }

    /// On CoreAudio's real-time thread: never waits for `audioQueue`.
    func render(_ flags: UnsafeMutablePointer<AudioUnitRenderActionFlags>, _ time: UnsafePointer<AudioTimeStamp>, _ bus: UInt32, _ frames: UInt32) -> OSStatus {
        let n = Int(frames)
        guard n > 0, n <= capacity else { return kAudioUnitErr_TooManyFramesToProcess }
        for c in 0..<channels {
            list[c] = AudioBuffer(mNumberChannels: 1, mDataByteSize: frames * UInt32(MemoryLayout<Float>.size), mData: UnsafeMutableRawPointer(samples + c * capacity))
        }
        let status = AudioUnitRender(unit, flags, time, bus, frames, list.unsafeMutablePointer)
        guard status == noErr else { return status }
        // The channels' mean.
        let mono = [Float](unsafeUninitializedCapacity: n) { out, count in
            for i in 0..<n {
                var sum: Float = 0
                for c in 0..<channels { sum += samples[c * capacity + i] }
                out[i] = sum / Float(channels)
            }
            count = n
        }
        let chunker = self.chunker
        mono.withUnsafeBufferPointer { micLevelSink?($0.baseAddress, Int32(n), sampleRate) }
        audioQueue.async { chunker.add(mono) }
        return noErr
    }
}

private let renderInput: AURenderCallback = { context, flags, time, bus, frames, _ in
    Unmanaged<RenderContext>.fromOpaque(context).takeUnretainedValue().render(flags, time, bus, frames)
}

/// How many microphones are open right now (this file's captures and the wake listener's engine):
/// what the mic indicator shows.
final class OpenMics {
    private static let lock = NSLock()
    private static var count: Int32 = 0

    static func add(_ n: Int32) {
        lock.lock()
        defer { lock.unlock() }
        count += n
    }

    static var now: Int32 {
        lock.lock()
        defer { lock.unlock() }
        return count
    }
}

@_cdecl("wf_mic_open_count")
public func wfMicOpenCount() -> Int32 {
    OpenMics.now
}

@_cdecl("wf_output_cold_start_ms")
public func wfOutputColdStartMs() -> UInt32 {
    AudioDevices.defaultOutput().map(AudioDevices.outputColdStartMs) ?? 120
}

@_cdecl("wf_output_latency_ms")
public func wfOutputLatencyMs() -> UInt32 {
    AudioDevices.defaultOutput().map(AudioDevices.outputLatencyMs) ?? 0
}

/// A running capture from one device: mono Float32 at the device's own rate.
final class InputCapture {
    /// The device's nominal rate from before the start: a change from it calls for a new capture.
    let nominalRate: Double
    let sampleRate: Double
    let channels: Int
    private var unit: AudioUnit?
    private let context: Unmanaged<RenderContext>
    private let chunker: Chunker

    /// Starts capturing; `onBuffer` gets buffers of `chunk` seconds on `audioQueue`.
    init(device: AudioDeviceID, chunk: Double, onBuffer: @escaping (AVAudioPCMBuffer) -> Void) throws {
        func check(_ status: OSStatus) throws {
            if status != noErr { throw CaptureError(message: "Couldn't start the microphone (CoreAudio error \(status)).") }
        }
        func set<T>(_ unit: AudioUnit, _ property: AudioUnitPropertyID, _ scope: AudioUnitScope, _ element: AudioUnitElement, _ value: T) -> OSStatus {
            var value = value
            return withUnsafeBytes(of: &value) { AudioUnitSetProperty(unit, property, scope, element, $0.baseAddress, UInt32(MemoryLayout<T>.size)) }
        }

        let nominalRate = AudioDevices.sampleRate(device)

        var description = AudioComponentDescription(componentType: kAudioUnitType_Output, componentSubType: kAudioUnitSubType_HALOutput, componentManufacturer: kAudioUnitManufacturer_Apple, componentFlags: 0, componentFlagsMask: 0)
        guard let component = AudioComponentFindNext(nil, &description) else { throw CaptureError(message: "Couldn't start the microphone: no audio input unit.") }
        var made: AudioUnit?
        try check(AudioComponentInstanceNew(component, &made))
        guard let unit = made else { throw CaptureError(message: "Couldn't start the microphone: no audio input unit.") }
        var retained: Unmanaged<RenderContext>?
        var started = false
        defer { if !started { InputCapture.close(unit, retained) } }

        // Input (element 1) on, output (element 0) off; only then can the device be set.
        try check(set(unit, kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Input, 1, UInt32(1)))
        try check(set(unit, kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Output, 0, UInt32(0)))
        try check(set(unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0, device))

        var native = AudioStreamBasicDescription()
        var size = UInt32(MemoryLayout<AudioStreamBasicDescription>.size)
        try check(AudioUnitGetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 1, &native, &size))
        let rate = native.mSampleRate
        let channels = Int(native.mChannelsPerFrame)
        guard rate > 0, channels > 0, let mono = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: rate, channels: 1, interleaved: false) else {
            throw CaptureError(message: "No microphone found.")
        }
        // Float32 at the device's own rate and channels: the unit converts neither.
        let bytes = UInt32(MemoryLayout<Float>.size)
        let client = AudioStreamBasicDescription(mSampleRate: rate, mFormatID: kAudioFormatLinearPCM, mFormatFlags: kAudioFormatFlagsNativeFloatPacked | kAudioFormatFlagIsNonInterleaved, mBytesPerPacket: bytes, mFramesPerPacket: 1, mBytesPerFrame: bytes, mChannelsPerFrame: native.mChannelsPerFrame, mBitsPerChannel: bytes * 8, mReserved: 0)
        try check(set(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 1, client))

        // Room for large device buffers (another app may ask the device for them).
        _ = set(unit, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, UInt32(8192))
        var maxFrames: UInt32 = 0
        size = UInt32(MemoryLayout<UInt32>.size)
        try check(AudioUnitGetProperty(unit, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &maxFrames, &size))

        let chunker = Chunker(format: mono, size: Int((rate * chunk).rounded(.up)), deliver: onBuffer)
        let context = Unmanaged.passRetained(RenderContext(unit: unit, chunker: chunker, capacity: max(Int(maxFrames), 8192), channels: channels, sampleRate: rate))
        retained = context
        try check(set(unit, kAudioOutputUnitProperty_SetInputCallback, kAudioUnitScope_Global, 0, AURenderCallbackStruct(inputProc: renderInput, inputProcRefCon: context.toOpaque())))
        try check(AudioUnitInitialize(unit))
        try check(AudioOutputUnitStart(unit))

        self.nominalRate = nominalRate
        self.sampleRate = rate
        self.channels = channels
        self.unit = unit
        self.context = context
        self.chunker = chunker
        started = true
        OpenMics.add(1)
    }

    /// The context is released last: until the unit is gone the real-time thread may still use it.
    private static func close(_ unit: AudioUnit, _ context: Unmanaged<RenderContext>?) {
        AudioOutputUnitStop(unit)
        AudioUnitUninitialize(unit)
        AudioComponentInstanceDispose(unit)
        context?.release()
    }

    /// Nothing is delivered after this; `flush` delivers what was collected first.
    func stop(flush: Bool = false) {
        guard let unit else { return }
        self.unit = nil
        InputCapture.close(unit, context)
        micLevelSink?(nil, 0, 0)
        OpenMics.add(-1)
        if flush { chunker.emit(chunker.pending.count) }
        chunker.closed = true
    }

    deinit { stop() }
}
