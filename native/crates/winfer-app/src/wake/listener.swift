// The wake listener on macOS: the microphone through AVAudioEngine (with voice processing, for
// echo cancellation against winfer's own voice) into SFSpeechRecognizer on the device only. Rust
// (`wake/macos.rs`) decides per buffer whether the recognizer hears it, so it only runs around
// speech. Built with `dictation/macos.swift` (whose `authorize` it shares) by build.rs.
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
    var recognizer: SFSpeechRecognizer?
    var engine: AVAudioEngine?
    var request: SFSpeechAudioBufferRecognitionRequest?
    var task: SFSpeechRecognitionTask?
    var taskId: UInt64 = 0
    var taskStarted = Date()
    /// The last few skipped buffers, so a recognition starts with the onset of the speech.
    var preroll: [AVAudioPCMBuffer] = []
    var failures = 0
    /// Voice processing, until it proves unstable here (some devices, e.g. Bluetooth headsets,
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

    init(ctx: UnsafeMutableRawPointer?, onEvent: @escaping WfWakeEvent, onLevel: @escaping WfWakeLevel, phrase: String) {
        self.ctx = ctx
        self.onEvent = onEvent
        self.onLevel = onLevel
        self.phrase = phrase
    }

    func emit(_ kind: Int32, _ task: UInt64 = 0, _ s: String = "") {
        s.withCString { onEvent(ctx, kind, task, $0) }
    }

    /// Runs on `wakeQueue`, once permissions are there.
    func begin() {
        // Only on the device: the wake listener never sends audio anywhere.
        let candidates = [SFSpeechRecognizer(locale: Locale.current), SFSpeechRecognizer(locale: Locale(identifier: "en-US"))]
        guard let rec = candidates.compactMap({ $0 }).first(where: { $0.supportsOnDeviceRecognition }) else {
            emit(3, 0, "On-device speech recognition isn't available for \(Locale.current.identifier), so winfer can't listen for the wake phrase (it never sends audio to a server for that). Add the language under System Settings → Keyboard → Dictation.")
            return finish()
        }
        recognizer = rec
        let timer = DispatchSource.makeTimerSource(queue: wakeQueue)
        timer.schedule(deadline: .now() + 2, repeating: 2)
        timer.setEventHandler { [weak self] in self?.checkOtherApps() }
        timer.resume()
        poll = timer
        otherApp = otherAppRecording()
        if shouldRun { update() } else { emit(2, 0, otherApp.map { "\($0) is using the microphone" } ?? "") }
    }

    var shouldRun: Bool { !ended && !appPaused && otherApp == nil }

    /// Starts or stops the microphone to match `shouldRun`.
    func update() {
        guard recognizer != nil, !ended else { return }
        if shouldRun && engine == nil && !retrying {
            if let problem = startEngine() {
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
        } else if !shouldRun && engine != nil {
            stopEngine()
            emit(2, 0, otherApp.map { "\($0) is using the microphone" } ?? "")
        }
    }

    func startEngine() -> String? {
        let problem = startEngine(processing: useProcessing)
        guard problem != nil, useProcessing else { return problem }
        // Some devices can't do voice processing: listen without it (from now on).
        useProcessing = false
        return startEngine(processing: false)
    }

    private func startEngine(processing: Bool) -> String? {
        let engine = AVAudioEngine()
        let input = engine.inputNode
        // Voice processing cancels what the Mac plays from the microphone's signal; it also ducks
        // other apps' audio unless told not to. Without it, Rust's barge-in gate does the work.
        // The output joins the engine only for voice processing, which needs it.
        if processing { _ = engine.outputNode }
        var processed = processing && (try? input.setVoiceProcessingEnabled(true)) != nil
        if processed, #available(macOS 14, *) {
            input.voiceProcessingOtherAudioDuckingConfiguration = AVAudioVoiceProcessingOtherAudioDuckingConfiguration(enableAdvancedDucking: false, duckingLevel: .min)
        }
        var format = input.outputFormat(forBus: 0)
        if processed && (format.sampleRate <= 0 || format.channelCount == 0) {
            try? input.setVoiceProcessingEnabled(false)
            processed = false
            format = input.outputFormat(forBus: 0)
        }
        guard format.sampleRate > 0, format.channelCount > 0, let mono = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: format.sampleRate, channels: 1, interleaved: false) else {
            if processed { try? input.setVoiceProcessingEnabled(false) }
            return "No microphone found."
        }
        // macOS 27 raises (an Objective-C exception, which ends the process) for buffers outside
        // 100–400 ms: ask for 150 ms, clear of the edge. A nil format taps the bus as it is.
        let frames = AVAudioFrameCount((format.sampleRate * 0.15).rounded(.up))
        let firstOnly = processed
        input.installTap(onBus: 0, bufferSize: frames, format: nil) { [weak self] buffer, _ in
            guard let m = monoCopy(buffer, mono, firstOnly) else { return }
            wakeQueue.async { self?.heard(m) }
        }
        engine.prepare()
        do { try engine.start() } catch {
            input.removeTap(onBus: 0)
            if processed { try? input.setVoiceProcessingEnabled(false) }
            return "Couldn't start the microphone: \(error.localizedDescription)"
        }
        self.engine = engine
        started = Date()
        trace("engine started: \(format.sampleRate) Hz × \(format.channelCount), voice processing \(processed)")
        observer = NotificationCenter.default.addObserver(forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil) { [weak self] _ in
            // A different input device or format: start over on the new one.
            wakeQueue.async {
                guard let self, self.engine === engine else { return }
                trace("configuration change; running \(engine.isRunning)")
                // Right after starting with voice processing: it's what keeps changing it.
                if processed && Date().timeIntervalSince(self.started) < 5 {
                    self.useProcessing = false
                }
                self.stopEngine()
                self.update()
            }
        }
        return nil
    }

    func stopEngine() {
        if let observer { NotificationCenter.default.removeObserver(observer) }
        observer = nil
        cancelTask()
        preroll.removeAll()
        guard let engine else { return }
        self.engine = nil
        engine.inputNode.removeTap(onBus: 0)
        if engine.isRunning { engine.stop() }
        try? engine.inputNode.setVoiceProcessingEnabled(false)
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
        // A second of quiet after it, so the request can end.
        let total = Int(out.frameLength) + Int(mono.sampleRate * 2)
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
        guard engine != nil, !ended, let data = buffer.floatChannelData?[0] else { return }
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
        guard let rec = recognizer else { return }
        taskId += 1
        let id = taskId
        let req = SFSpeechAudioBufferRecognitionRequest()
        req.shouldReportPartialResults = true
        req.requiresOnDeviceRecognition = true
        req.contextualStrings = speechContext.contains(phrase) ? speechContext : [phrase] + speechContext
        request = req
        taskStarted = Date()
        for b in preroll { req.append(b) }
        preroll.removeAll()
        task = rec.recognitionTask(with: req) { [weak self] result, error in
            let text = result?.bestTranscription.formattedString
            let final = result?.isFinal ?? false
            wakeQueue.async {
                // Only the current recognition counts: a dropped one's late results would wake again.
                guard let self, !self.ended, id == self.taskId else { return }
                if let error { trace("task \(id) error \(error)") }
                if let text, !text.isEmpty {
                    trace("task \(id): \(text)")
                    self.failures = 0
                    self.emit(final ? 5 : 0, id, text)
                }
                if final, error == nil {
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
    }

    /// Lets the current recognition finish with what it heard.
    func endTask() {
        guard let req = request else { return }
        req.endAudio()
        request = nil
    }

    func cancelTask() {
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
        stopEngine()
        if listener === self { listener = nil }
        emit(4)
    }
}

/// Channel 0 (voice processing puts the processed voice there) or the channels' mean, as mono.
/// Nil for a buffer that doesn't fit `mono` (the format changed: a restart is on its way).
private func monoCopy(_ buffer: AVAudioPCMBuffer, _ mono: AVAudioFormat, _ firstOnly: Bool) -> AVAudioPCMBuffer? {
    let all = Int(buffer.format.channelCount)
    guard all > 0, buffer.format.sampleRate == mono.sampleRate, let src = buffer.floatChannelData, buffer.frameLength > 0, let out = AVAudioPCMBuffer(pcmFormat: mono, frameCapacity: buffer.frameLength), let dst = out.floatChannelData?[0] else { return nil }
    let n = Int(buffer.frameLength)
    let channels = firstOnly ? 1 : all
    if buffer.format.isInterleaved {
        for i in 0..<n {
            var s: Float = 0
            for c in 0..<channels { s += src[0][i * all + c] }
            dst[i] = s / Float(channels)
        }
    } else {
        for i in 0..<n {
            var s: Float = 0
            for c in 0..<channels { s += src[c][i] }
            dst[i] = s / Float(channels)
        }
    }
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
public func wfWakeStart(_ ctx: UnsafeMutableRawPointer?, _ onEvent: WfWakeEvent, _ onLevel: WfWakeLevel, _ phrase: UnsafePointer<CChar>?) {
    let phrase = phrase.map { String(cString: $0) } ?? ""
    trace("start asked")
    wakeQueue.async {
        trace("start on the queue")
        listener?.finish()
        let l = Listener(ctx: ctx, onEvent: onEvent, onLevel: onLevel, phrase: phrase)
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
