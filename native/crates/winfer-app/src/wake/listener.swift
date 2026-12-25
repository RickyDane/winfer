// The wake listener on macOS: the microphone into SFSpeechRecognizer on the device only (the
// speech language's, see `dictation/speech_lang.swift`). Where it's
// safe, through AVAudioEngine with voice processing (echo cancellation against winfer's own voice);
// otherwise (Bluetooth output, a chosen microphone, mismatched devices) through the input-only
// capture (`dictation/audio_input.swift`). Rust (`wake/macos.rs`) decides per buffer whether the
// recognizer hears it, so it only runs around speech. Built with `dictation/macos.swift` (whose
// `authorize` it shares) by build.rs.
// One listener at a time; every listener ends with exactly one `ended` event.

import AppKit
import AVFoundation
import CoreAudio
import Foundation
import Speech

/// kind: 0 transcript (task: its recognition task; 5 its final one), 1 listening, 2 paused (text: why), 3 error, 4 ended.
public typealias WfWakeEvent = @convention(c) (UnsafeMutableRawPointer?, Int32, UInt64, UnsafePointer<CChar>?) -> Void
/// A buffer's RMS and length in seconds → 0 skip it, 1 recognize it, 2 drop the recognition so far and recognize it.
public typealias WfWakeLevel = @convention(c) (UnsafeMutableRawPointer?, Float, Float) -> Int32

/// Shared with dictation (`dictation/macos.swift`), so their engines never overlap.
private let wakeQueue = audioQueue
/// Development aid: what the listener does, on stderr.
private let tracing = ProcessInfo.processInfo.environment["WINFER_NATIVE_WAKE_LOG"] != nil
private func trace(_ s: @autoclosure () -> String) {
    if tracing { FileHandle.standardError.write(("[wake.swift] " + s() + "\n").data(using: .utf8)!) }
}
private var listener: Listener?
/// winfer itself needs the microphone (live voice, dictation).
private var appPaused = false
/// A recognition task runs at most this long; then the next one takes over.
private let maxTask: TimeInterval = 50

private final class Listener {
    let ctx: UnsafeMutableRawPointer?
    let onEvent: WfWakeEvent
    let onLevel: WfWakeLevel
    let phrase: String
    /// The microphone asked for in the settings; nil: the system's default.
    let device: String?
    /// For a transcript the user started: another app recording (a call) doesn't stop it, and
    /// voice processing, which would duck that app's sound, stays off.
    let recording: Bool
    var recognizers: [SFSpeechRecognizer] = []
    /// The microphone is on through one of these: the engine (voice processing) or the capture.
    var engine: AVAudioEngine?
    var capture: InputCapture?
    var route: RouteWatcher<Route>?
    /// The recognition being fed.
    var request: SpeechStream?
    /// The current one, until its final text.
    var task: SpeechStream?
    /// One that finalized on its own: what came while it did goes to the next.
    var finished: SpeechStream?
    var taskId: UInt64 = 0
    var taskStarted = Date()
    /// The last few skipped buffers, so a recognition starts with the onset of the speech.
    var preroll: [AVAudioPCMBuffer] = []
    var failures = 0
    /// Voice processing (where `processingSafe`), until it proves unstable here (some devices
    /// reconfigure over and over with it).
    var useProcessing = true
    var started = Date()
    /// Starting the microphone failed this many times in a row; a retry is scheduled.
    var startFailures = 0
    var retrying = false
    var levels = 0
    var peak: Float = 0
    var reported = false
    /// The app that is using the microphone besides winfer, if any.
    var otherApp: String?
    var poll: DispatchSourceTimer?
    var observer: NSObjectProtocol?
    var ended = false

    init(ctx: UnsafeMutableRawPointer?, onEvent: @escaping WfWakeEvent, onLevel: @escaping WfWakeLevel, phrase: String, device: String?, recording: Bool) {
        self.ctx = ctx
        self.onEvent = onEvent
        self.onLevel = onLevel
        self.phrase = phrase
        self.device = device
        self.recording = recording
        useProcessing = !recording
    }

    func emit(_ kind: Int32, _ task: UInt64 = 0, _ s: String = "") {
        s.withCString { onEvent(ctx, kind, task, $0) }
    }

    /// Runs on `wakeQueue`, once permissions are there.
    func begin() {
        // Only on the device: the wake listener never sends audio anywhere.
        recognizers = speechRecognizers(wake: true)
        guard !recognizers.isEmpty else {
            emit(3, 0, "On-device speech recognition isn't available for \(speechLanguageName()), so winfer can't listen for the wake phrase (it never sends audio to a server for that). Add the language under System Settings → Keyboard → Dictation.")
            return finish()
        }
        let timer = DispatchSource.makeTimerSource(queue: wakeQueue)
        timer.schedule(deadline: .now() + 2, repeating: 2)
        timer.setEventHandler { [weak self] in self?.checkOtherApps() }
        timer.resume()
        poll = timer
        otherApp = otherAppRecording()
        if shouldRun { update() } else { emit(2, 0, otherApp.map { "\($0) is using the microphone" } ?? "") }
    }

    var shouldRun: Bool { !ended && !appPaused && (recording || otherApp == nil) }
    var running: Bool { engine != nil || capture != nil }

    /// Starts or stops the microphone to match `shouldRun`.
    func update() {
        guard !recognizers.isEmpty, !ended else { return }
        if shouldRun && !running && !retrying {
            if let problem = startAudio() {
                // Often brief (a device switching, a format of 0 Hz mid-change): try again a few
                // times, waiting longer each time, before giving up.
                startFailures += 1
                trace("start failed (\(startFailures)): \(problem)")
                guard startFailures <= 5 else {
                    emit(3, 0, problem)
                    return finish()
                }
                retrying = true
                emit(2, 0, "waiting for the microphone")
                wakeQueue.asyncAfter(deadline: .now() + 0.5 * pow(2, Double(startFailures - 1))) { [weak self] in
                    guard let self else { return }
                    self.retrying = false
                    self.update()
                }
                return
            }
            startFailures = 0
            emit(1)
        } else if !shouldRun && running {
            stopAudio()
            emit(2, 0, otherApp.map { "\($0) is using the microphone" } ?? "")
        }
    }

    /// What the microphone's setup depends on.
    struct Route: Equatable {
        let input: AudioDeviceID?
        let outputBluetooth: Bool
        let processingSafe: Bool
        /// The capture's device: nil and 0 with voice processing, which reports its own changes.
        let alive: Bool?
        let rate: Double
    }

    private func currentRoute(capturing: AudioDeviceID?) -> Route {
        let input = AudioDevices.resolveInput(device)
        return Route(
            input: input,
            outputBluetooth: AudioDevices.defaultOutput().map(AudioDevices.isBluetooth) ?? false,
            processingSafe: useProcessing && input.map(processingSafe) == true,
            alive: capturing.map(AudioDevices.isAlive),
            rate: capturing.map(AudioDevices.sampleRate) ?? 0)
    }

    /// Starts the microphone; why not, when it can't.
    func startAudio() -> String? {
        guard let input = AudioDevices.resolveInput(device) else { return "No microphone found." }
        // AVAudioEngine is not even touched unless it's safe: its input node alone pairs the
        // default devices into an aggregate, which disturbs a Bluetooth output.
        if useProcessing && processingSafe(input) {
            if let problem = startEngine() {
                // Some devices can't do voice processing: listen without it (from now on).
                trace("voice processing failed: \(problem)")
                useProcessing = false
            } else {
                watchRoute(input, rate: nil)
                return nil
            }
        }
        do {
            let capture = try InputCapture(device: input, chunk: 0.15) { [weak self] in self?.heard($0) }
            self.capture = capture
            started = Date()
            trace("capture started: device \(input) (\(AudioDevices.name(input) ?? "?")), \(capture.sampleRate) Hz × \(capture.channels)")
            watchRoute(input, rate: capture.nominalRate)
            return nil
        } catch {
            return (error as? CaptureError)?.message ?? error.localizedDescription
        }
    }

    /// Restarts when the devices change in a way that matters; `rate`: the capture's.
    private func watchRoute(_ input: AudioDeviceID, rate: Double?) {
        let capturing = rate == nil ? nil : input
        let output = AudioDevices.defaultOutput()
        let defaults = [AudioDevices.defaultInput(), output]
        let initial = Route(
            input: input,
            outputBluetooth: output.map(AudioDevices.isBluetooth) ?? false,
            processingSafe: rate == nil,
            alive: capturing.map { _ in true },
            rate: rate ?? 0)
        route = RouteWatcher(
            initial: initial,
            listen: [
                (systemAudioObject, kAudioHardwarePropertyDevices), (systemAudioObject, kAudioHardwarePropertyDefaultInputDevice), (systemAudioObject, kAudioHardwarePropertyDefaultOutputDevice),
                (input, kAudioDevicePropertyDeviceIsAlive), (input, kAudioDevicePropertyNominalSampleRate), (output, kAudioDevicePropertyNominalSampleRate),
            ],
            current: { [weak self] in self?.currentRoute(capturing: capturing) ?? initial },
            changed: { [weak self] now in
                guard let self, !self.ended else { return }
                trace("route changed: \(now)")
                // Voice processing itself made the same devices unsafe right after starting.
                if rate == nil && !now.processingSafe && Date().timeIntervalSince(self.started) < 5 && defaults == [AudioDevices.defaultInput(), AudioDevices.defaultOutput()] {
                    self.useProcessing = false
                }
                self.stopAudio()
                self.update()
            })
    }

    /// AVAudioEngine with voice processing; only when `processingSafe`.
    private func startEngine() -> String? {
        let engine = AVAudioEngine()
        let input = engine.inputNode
        // Voice processing cancels what the Mac plays from the microphone's signal; it also ducks
        // other apps' audio unless told not to. Without it, Rust's barge-in gate does the work.
        // The output joins the engine for it, which needs it.
        _ = engine.outputNode
        do { try input.setVoiceProcessingEnabled(true) } catch {
            return "Couldn't start voice processing: \(error.localizedDescription)"
        }
        if #available(macOS 14, *) {
            input.voiceProcessingOtherAudioDuckingConfiguration = AVAudioVoiceProcessingOtherAudioDuckingConfiguration(enableAdvancedDucking: false, duckingLevel: .min)
        }
        let format = input.outputFormat(forBus: 0)
        guard format.sampleRate > 0, format.channelCount > 0, let mono = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: format.sampleRate, channels: 1, interleaved: false) else {
            try? input.setVoiceProcessingEnabled(false)
            return "No microphone found."
        }
        // macOS 27 raises (an Objective-C exception, which ends the process) for buffers outside
        // 100–400 ms: ask for 150 ms, clear of the edge. A nil format taps the bus as it is.
        let frames = AVAudioFrameCount((format.sampleRate * 0.15).rounded(.up))
        input.installTap(onBus: 0, bufferSize: frames, format: nil) { [weak self] buffer, _ in
            guard let m = firstChannel(buffer, mono) else { return }
            wakeQueue.async { self?.heard(m) }
        }
        engine.prepare()
        do { try engine.start() } catch {
            input.removeTap(onBus: 0)
            try? input.setVoiceProcessingEnabled(false)
            return "Couldn't start the microphone: \(error.localizedDescription)"
        }
        self.engine = engine
        OpenMics.add(1)
        started = Date()
        trace("engine started: \(format.sampleRate) Hz × \(format.channelCount), voice processing")
        observer = NotificationCenter.default.addObserver(forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil) { [weak self] _ in
            // A different device or format: start over on the new one.
            wakeQueue.async {
                guard let self, self.engine === engine else { return }
                trace("configuration change; running \(engine.isRunning)")
                // Right after starting: voice processing is what keeps changing it.
                if Date().timeIntervalSince(self.started) < 5 {
                    self.useProcessing = false
                }
                self.stopAudio()
                self.update()
            }
        }
        return nil
    }

    func stopAudio() {
        route?.stop()
        route = nil
        if let observer { NotificationCenter.default.removeObserver(observer) }
        observer = nil
        cancelTask()
        preroll.removeAll()
        capture?.stop()
        capture = nil
        guard let engine else { return }
        self.engine = nil
        engine.inputNode.removeTap(onBus: 0)
        if engine.isRunning { engine.stop() }
        try? engine.inputNode.setVoiceProcessingEnabled(false)
        OpenMics.add(-1)
    }

    #if WINFER_DEBUG
    /// Development aid: a recording put at $WINFER_NATIVE_WAKE_FILE is heard instead of the
    /// microphone, in real time (to test without a speaker the microphone can hear).
    var injecting = false

    func pollInjection(_ mono: AVAudioFormat) {
        guard !injecting, let path = ProcessInfo.processInfo.environment["WINFER_NATIVE_WAKE_FILE"], let file = try? AVAudioFile(forReading: URL(fileURLWithPath: path)) else { return }
        try? FileManager.default.removeItem(atPath: path)
        guard let all = AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: AVAudioFrameCount(file.length)), (try? file.read(into: all)) != nil, let converter = AVAudioConverter(from: file.processingFormat, to: mono) else { return }
        let out = AVAudioPCMBuffer(pcmFormat: mono, frameCapacity: AVAudioFrameCount(Double(all.frameLength) * mono.sampleRate / file.processingFormat.sampleRate) + 4096)!
        var done = false
        _ = converter.convert(to: out, error: nil) { _, status in
            if done { status.pointee = .endOfStream; return nil }
            done = true
            status.pointee = .haveData
            return all
        }
        let step = Int(mono.sampleRate * 0.1)
        // Quiet after it, longer than any pause setting, so the request can end.
        let total = Int(out.frameLength) + Int(mono.sampleRate * 5)
        trace("injecting \(path): \(out.frameLength) frames")
        injecting = true
        for (i, start) in stride(from: 0, to: total, by: step).enumerated() {
            wakeQueue.asyncAfter(deadline: .now() + .milliseconds(100 * i)) { [weak self] in
                guard let self, let b = AVAudioPCMBuffer(pcmFormat: mono, frameCapacity: AVAudioFrameCount(step)) else { return }
                b.frameLength = AVAudioFrameCount(step)
                for j in 0..<step { b.floatChannelData![0][j] = start + j < Int(out.frameLength) ? out.floatChannelData![0][start + j] : 0 }
                self.feed(b)
                if start + step >= total { self.injecting = false }
            }
        }
    }
    #endif

    /// Runs on `wakeQueue` for each microphone buffer.
    func heard(_ buffer: AVAudioPCMBuffer) {
        #if WINFER_DEBUG
        if levels % 10 == 0 { pollInjection(buffer.format) }
        if injecting { levels += 1; return }
        #endif
        feed(buffer)
    }

    func feed(_ buffer: AVAudioPCMBuffer) {
        guard running, !ended, let data = buffer.floatChannelData?[0] else { return }
        let n = Int(buffer.frameLength)
        var sum: Float = 0
        for i in 0..<n { sum += data[i] * data[i] }
        let rms = n > 0 ? (sum / Float(n)).squareRoot() : 0
        let feed = onLevel(ctx, rms, Float(n) / Float(buffer.format.sampleRate))
        levels += 1
        peak = max(peak, rms)
        if levels % 30 == 0 {
            trace("peak rms \(peak) over 3 s, feed \(feed), task \(request != nil)")
            peak = 0
        }
        if feed == 2 { cancelTask() }
        if feed == 0 {
            endTask()
            preroll.append(buffer)
            if preroll.count > 3 { preroll.removeFirst() }
            return
        }
        if request == nil || Date().timeIntervalSince(taskStarted) > maxTask {
            endTask()
            startTask()
        }
        request?.append(buffer)
    }

    func startTask() {
        guard !recognizers.isEmpty else { return }
        // One recognition runs at a time: an earlier one still at work is dropped.
        task?.cancel()
        taskId += 1
        let id = taskId
        let stream = SpeechStream()
        let context = speechContext.contains(phrase) ? speechContext : [phrase] + speechContext
        stream.prepare(recognizers, phrase: phrase) { _ in
            let req = SFSpeechAudioBufferRecognitionRequest()
            req.shouldReportPartialResults = true
            req.requiresOnDeviceRecognition = true
            req.contextualStrings = context
            return req
        }
        request = stream
        task = stream
        taskStarted = Date()
        for b in preroll { stream.append(b) }
        preroll.removeAll()
        if let finished { stream.takeOver(from: finished) }
        finished = nil
        stream.start { [weak self] text, final, error in
            // Only the current recognition counts: a dropped one's late results would wake again.
            guard let self, !self.ended, id == self.taskId else { return }
            if let error { trace("task \(id) error \(error)") }
            if !text.isEmpty {
                trace("task \(id): \(text)")
                self.failures = 0
                self.emit(final ? 5 : 0, id, text)
            }
            if final, error == nil {
                self.finished = self.task
                self.task = nil
                self.request = nil
            }
            if let error, self.task != nil {
                self.task = nil
                self.request = nil
                // Cancelled or nothing said is normal; something else over and over isn't.
                let ns = error as NSError
                let normal = (ns.domain == "kAFAssistantErrorDomain" && [203, 216, 301, 1110].contains(ns.code)) || ns.code == NSUserCancelledError
                if !normal { self.failures += 1 }
                if self.failures >= 5 && !self.reported {
                    self.reported = true
                    self.emit(3, 0, "Speech recognition keeps failing: \(error.localizedDescription)")
                }
            }
        }
    }

    /// Lets the current recognition finish with what it heard.
    func endTask() {
        guard let req = request else { return }
        req.endAudio()
        request = nil
    }

    func cancelTask() {
        finished = nil
        task?.cancel()
        task = nil
        request = nil
        taskId += 1
    }

    /// Notes another app recording (macOS 14.2+ can tell; older systems just keep listening).
    func checkOtherApps() {
        guard !ended else { return }
        let other = otherAppRecording()
        guard other != otherApp else { return }
        otherApp = other
        update()
    }

    func finish() {
        guard !ended else { return }
        ended = true
        poll?.cancel()
        poll = nil
        stopAudio()
        if listener === self { listener = nil }
        emit(4)
    }
}

/// Whether voice processing can run on `input` without disturbing anything: the system's default
/// microphone, an output that isn't Bluetooth, and both one device or the Mac's own at one rate
/// (else CoreAudio makes a resampling aggregate of them).
private func processingSafe(_ input: AudioDeviceID) -> Bool {
    guard input == AudioDevices.defaultInput(), let output = AudioDevices.defaultOutput(), !AudioDevices.isBluetooth(output) else { return false }
    if input == output { return true }
    return AudioDevices.isBuiltIn(input) && AudioDevices.isBuiltIn(output) && AudioDevices.sampleRate(input) == AudioDevices.sampleRate(output)
}

/// Channel 0, where voice processing puts the processed voice, as mono. Nil for a buffer that
/// doesn't fit `mono` (the format changed: a restart is on its way).
private func firstChannel(_ buffer: AVAudioPCMBuffer, _ mono: AVAudioFormat) -> AVAudioPCMBuffer? {
    let stride = buffer.stride
    guard buffer.format.sampleRate == mono.sampleRate, let src = buffer.floatChannelData, buffer.frameLength > 0, let out = AVAudioPCMBuffer(pcmFormat: mono, frameCapacity: buffer.frameLength), let dst = out.floatChannelData?[0] else { return nil }
    for i in 0..<Int(buffer.frameLength) { dst[i] = src[0][i * stride] }
    out.frameLength = buffer.frameLength
    return out
}

/// System helpers that keep the microphone open on their own, not apps the user talks to.
private let quietBundles = ["com.apple.corespeech", "com.apple.siri", "com.apple.assistant", "com.apple.SpeechRecognitionCore", "com.apple.audio", "com.apple.coreaudio", "com.apple.controlcenter"]

private func property<T>(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector, _ value: inout T) -> Bool {
    var address = AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    var size = UInt32(MemoryLayout<T>.size)
    return AudioObjectGetPropertyData(object, &address, 0, nil, &size, &value) == noErr
}

/// The name of another app that is recording, if any.
private func otherAppRecording() -> String? {
    guard #available(macOS 14.2, *) else { return nil }
    var address = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyProcessObjectList, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    var size: UInt32 = 0
    let system = AudioObjectID(kAudioObjectSystemObject)
    guard AudioObjectGetPropertyDataSize(system, &address, 0, nil, &size) == noErr, size > 0 else { return nil }
    var ids = [AudioObjectID](repeating: 0, count: Int(size) / MemoryLayout<AudioObjectID>.size)
    guard AudioObjectGetPropertyData(system, &address, 0, nil, &size, &ids) == noErr else { return nil }
    let me = getpid()
    for id in ids {
        var running: UInt32 = 0
        var pid: pid_t = 0
        guard property(id, kAudioProcessPropertyIsRunningInput, &running), running != 0, property(id, kAudioProcessPropertyPID, &pid), pid != me else { continue }
        var bundle: Unmanaged<CFString>?
        _ = property(id, kAudioProcessPropertyBundleID, &bundle)
        let b = (bundle?.takeRetainedValue() as String?) ?? ""
        if b.isEmpty || quietBundles.contains(where: { b.hasPrefix($0) }) { continue }
        return NSRunningApplication(processIdentifier: pid)?.localizedName ?? b
    }
    return nil
}

@_cdecl("wf_wake_start")
public func wfWakeStart(_ ctx: UnsafeMutableRawPointer?, _ onEvent: WfWakeEvent, _ onLevel: WfWakeLevel, _ phrase: UnsafePointer<CChar>?, _ device: UnsafePointer<CChar>?, _ recording: Bool) {
    let phrase = phrase.map { String(cString: $0) } ?? ""
    let device = device.map { String(cString: $0) }
    trace("start asked")
    wakeQueue.async {
        trace("start on the queue")
        listener?.finish()
        let l = Listener(ctx: ctx, onEvent: onEvent, onLevel: onLevel, phrase: phrase, device: device, recording: recording)
        listener = l
        authorize { problem in
            trace("authorized: \(problem ?? "ok")")
            wakeQueue.async {
                guard !l.ended else { return }
                if let problem {
                    l.emit(3, 0, problem)
                    return l.finish()
                }
                l.begin()
            }
        }
    }
}

@_cdecl("wf_wake_stop")
public func wfWakeStop() {
    wakeQueue.async { listener?.finish() }
}

@_cdecl("wf_wake_pause")
public func wfWakePause(_ paused: Bool) {
    wakeQueue.async {
        appPaused = paused
        listener?.update()
    }
}

/// Returns once what was asked of the listener so far (a pause) is done. Not on `audioQueue`.
@_cdecl("wf_wake_settle")
public func wfWakeSettle() {
    wakeQueue.sync {}
}

/// A short sound: winfer heard the wake phrase.
@_cdecl("wf_wake_cue")
public func wfWakeCue() {
    DispatchQueue.main.async { NSSound(named: "Tink")?.play() }
}
