// Push-to-talk dictation on macOS: the microphone (`audio_input.swift`) into SFSpeechRecognizer
// (the speech language's, see `speech_lang.swift`), on the device when the language supports it.
// Built into a static library by build.rs and driven
// from `dictation/macos.rs`. One session at a time; every session ends with exactly one `ended`.

import AVFoundation
import Foundation
import Speech

/// kind: 0 text so far, 1 final text, 2 error message, 3 ended (the context can be freed).
public typealias WfDictationCallback = @convention(c) (UnsafeMutableRawPointer?, Int32, UnsafePointer<CChar>?) -> Void

/// Dictation's and the wake listener's (`wake/listener.swift`) serial queue: one's microphone is
/// off before the other's starts (the app pauses the listener before it starts dictating).
let audioQueue = DispatchQueue(label: "dev.winfer.audio")
private let queue = audioQueue

/// Words the recognizers should expect (Jarvis, winfer's and git's terms, workspaces): set from
/// Rust, used by dictation's and the wake listener's recognition requests. Only on `audioQueue`.
var speechContext: [String] = []

@_cdecl("wf_speech_context")
public func wfSpeechContext(_ terms: UnsafePointer<CChar>?) {
    let list = terms.map { String(cString: $0) }?.split(separator: "\n").map(String.init) ?? []
    audioQueue.async { speechContext = list }
}
private var current: Session?

/// One recognition task's text. On the device, the recognizer may start its text over after a
/// pause: an utterance it closed (it comes with metadata) is kept unless the next text repeats it.
struct Transcript {
    private var kept = ""
    private var closed: String?

    mutating func take(_ result: SFSpeechRecognitionResult) -> String {
        let text = result.bestTranscription.formattedString
        if let last = closed {
            let old = words(last), new = words(text)
            if !new.isEmpty && !(new.first == old.first && new.count * 2 >= old.count) { kept = joined(kept, last) }
            if !new.isEmpty { closed = nil }
        }
        let all = joined(kept, text.isEmpty ? closed ?? "" : text)
        if #available(macOS 11.3, *), result.speechRecognitionMetadata != nil, !text.isEmpty { closed = text }
        return all
    }

    private func words(_ s: String) -> [String] {
        s.lowercased().components(separatedBy: CharacterSet.alphanumerics.inverted).filter { !$0.isEmpty }
    }
}

func joined(_ a: String, _ b: String) -> String {
    [a, b].filter { !$0.isEmpty }.joined(separator: " ")
}

private final class Session {
    let ctx: UnsafeMutableRawPointer?
    let cb: WfDictationCallback
    /// The microphone asked for in the settings; nil: the system's default.
    let device: String?
    var capture: InputCapture?
    var route: RouteWatcher<Route>?
    /// The first capture's format: what the request gets, whatever microphone takes over.
    var format: AVAudioFormat?
    var converter: AVAudioConverter?
    /// Starting the microphone again after a change failed this many times in a row.
    var restartFailures = 0
    var request = SpeechStream()
    /// `request` once it's recognizing.
    var task: SpeechStream?
    /// Everything heard; `earlier`: from the recognitions before the current one.
    var text = ""
    var earlier = ""
    /// Recognitions in a row that ended at once without anything new.
    var emptyTasks = 0
    var taskStarted = Date()
    var stopping = false
    var ended = false

    init(ctx: UnsafeMutableRawPointer?, cb: @escaping WfDictationCallback, device: String?) {
        self.ctx = ctx
        self.cb = cb
        self.device = device
    }

    func emit(_ kind: Int32, _ s: String) {
        s.withCString { cb(ctx, kind, $0) }
    }

    /// Runs on `queue`.
    func begin() {
        if stopping { return finish() }
        let recognizers = speechRecognizers(wake: false)
        guard !recognizers.isEmpty else {
            let why = speechRequireLocal ? " on this Mac, and “Local only” doesn't use Apple's servers. Add the language under System Settings → Keyboard → Dictation" : " right now"
            emit(2, "Speech recognition isn't available for \(speechLanguageName())\(why).")
            return finish()
        }
        prepareRequest(recognizers)
        if let problem = startCapture() {
            emit(2, problem)
            return finish()
        }
        recognize()
    }

    func prepareRequest(_ recognizers: [SFSpeechRecognizer]) {
        let context = speechContext
        request.prepare(recognizers) { rec in
            let request = SFSpeechAudioBufferRecognitionRequest()
            request.shouldReportPartialResults = true
            if speechRequireLocal || rec.supportsOnDeviceRecognition { request.requiresOnDeviceRecognition = true }
            if #available(macOS 13, *) { request.addsPunctuation = true }
            request.contextualStrings = context
            return request
        }
    }

    func recognize() {
        let stream = request
        taskStarted = Date()
        task = stream
        stream.start { [weak self] text, final, error in
            // An earlier recognition's late results don't count.
            guard let self, !self.ended, stream === self.request else { return }
            if !text.isEmpty { self.text = joined(self.earlier, text) }
            guard let error else {
                self.emit(0, self.text)
                if final {
                    if self.carryOn() { return }
                    self.emit(1, self.text)
                    self.finish()
                }
                return
            }
            // "No speech detected" (1110) after a release isn't worth an error; the rest is.
            let noSpeech = isNoSpeech(error)
            // Quiet, before or after something was said: the user may still be thinking.
            // Whoever listens decides when it has waited long enough.
            if noSpeech && self.carryOn() { return }
            if self.text.isEmpty && !(self.stopping && noSpeech) {
                self.emit(2, error.localizedDescription)
            }
            self.emit(1, self.text)
            self.finish()
        }
    }

    /// The recognizer ended on its own while still listening: another one takes over, and its words
    /// follow what was heard. Not when it keeps ending at once with nothing new.
    func carryOn() -> Bool {
        guard !stopping else { return false }
        let recognizers = speechRecognizers(wake: false)
        guard !recognizers.isEmpty else { return false }
        emptyTasks = text == earlier && Date().timeIntervalSince(taskStarted) < 1 ? emptyTasks + 1 : 0
        guard emptyTasks < 3 else { return false }
        earlier = text
        let old = request
        request = SpeechStream()
        prepareRequest(recognizers)
        request.takeOver(from: old)
        recognize()
        return true
    }

    /// What a capture depends on: the microphone to use, and the one in use.
    struct Route: Equatable {
        let wanted: AudioDeviceID?
        let alive: Bool
        let rate: Double
    }

    /// Starts the microphone; why not, when it can't.
    func startCapture() -> String? {
        guard let id = AudioDevices.resolveInput(device) else { return "No microphone found." }
        let capture: InputCapture
        do {
            capture = try InputCapture(device: id, chunk: 0.1) { [weak self] in self?.append($0) }
        } catch {
            return (error as? CaptureError)?.message ?? error.localizedDescription
        }
        self.capture = capture
        let device = self.device
        route = RouteWatcher(
            initial: Route(wanted: id, alive: true, rate: capture.nominalRate),
            listen: [(systemAudioObject, kAudioHardwarePropertyDevices), (systemAudioObject, kAudioHardwarePropertyDefaultInputDevice), (id, kAudioDevicePropertyDeviceIsAlive), (id, kAudioDevicePropertyNominalSampleRate)],
            current: { Route(wanted: AudioDevices.resolveInput(device), alive: AudioDevices.isAlive(id), rate: AudioDevices.sampleRate(id)) },
            changed: { [weak self] _ in self?.restartCapture() })
        return nil
    }

    /// The microphone changed or went away: carry on with the one to use now.
    func restartCapture() {
        guard !stopping, !ended else { return }
        stopAudio(flush: true)
        guard let problem = startCapture() else {
            restartFailures = 0
            return
        }
        restartFailures += 1
        guard restartFailures <= 4 else {
            emit(2, problem)
            return stop()
        }
        // Often brief (a device switching, a format of 0 Hz mid-change).
        queue.asyncAfter(deadline: .now() + 0.25 * Double(restartFailures)) { [weak self] in self?.restartCapture() }
    }

    /// A microphone buffer, converted if another microphone with another rate took over.
    func append(_ buffer: AVAudioPCMBuffer) {
        guard !ended else { return }
        let target = format ?? buffer.format
        format = target
        if buffer.format.sampleRate == target.sampleRate { return request.append(buffer) }
        if converter?.inputFormat.sampleRate != buffer.format.sampleRate {
            converter = AVAudioConverter(from: buffer.format, to: target)
        }
        let capacity = AVAudioFrameCount(Double(buffer.frameLength) * target.sampleRate / buffer.format.sampleRate) + 32
        guard let converter, let out = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: capacity) else { return }
        var given = false
        _ = converter.convert(to: out, error: nil) { _, status in
            if given { status.pointee = .noDataNow; return nil }
            given = true
            status.pointee = .haveData
            return buffer
        }
        if out.frameLength > 0 { request.append(out) }
    }

    /// Runs on `queue`: stops listening and lets the recognizer deliver its final text.
    func stop() {
        guard !stopping else { return }
        stopping = true
        guard task != nil else { return finish() }
        stopAudio(flush: true)
        request.endAudio()
        // If the recognizer never answers, end with what it heard so far.
        queue.asyncAfter(deadline: .now() + request.timeLimit) { [weak self] in
            guard let self, !self.ended else { return }
            self.emit(1, self.text)
            self.finish()
        }
    }

    func cancel() {
        stopping = true
        task?.cancel()
        finish()
    }

    func stopAudio(flush: Bool = false) {
        route?.stop()
        route = nil
        capture?.stop(flush: flush)
        capture = nil
    }

    func finish() {
        guard !ended else { return }
        ended = true
        stopAudio()
        task = nil
        if current === self { current = nil }
        emit(3, "")
    }
}

/// Why asking macOS for permission now could get the process killed, or nil when it's safe.
/// macOS ends a process whose request it attributes to an app without the usage texts, and it
/// attributes requests from anything started by another app (Terminal, an editor, a winfer pane
/// running a dev build) to that app. So only ask when winfer was opened as an app by macOS itself
/// (a .app whose parent is launchd) and its own Info.plist has the texts.
func cantAsk() -> String? {
    let opened = Bundle.main.bundleURL.pathExtension == "app" && getppid() == 1
    guard opened else {
        return "macOS only asks for speech recognition and microphone access when winfer is opened as an app. Open it from Finder or the Dock; for a dev build run native/scripts/dev-app-macos.sh."
    }
    let info = Bundle.main.infoDictionary ?? [:]
    if ["NSSpeechRecognitionUsageDescription", "NSMicrophoneUsageDescription"].allSatisfy({ info[$0] != nil }) { return nil }
    return "This build of winfer can't ask for speech recognition: its Info.plist has no usage text for it. Install a newer build."
}

let speechDenied = "Allow winfer under System Settings → Privacy & Security → Speech Recognition."
let micDenied = "Allow winfer under System Settings → Privacy & Security → Microphone."

/// Checks the permissions, asking only for those not decided yet (and only where that's safe).
/// Also the wake listener's (`wake/listener.swift`, built into the same library).
func authorize(_ done: @escaping (String?) -> Void) {
    let speech = SFSpeechRecognizer.authorizationStatus()
    let mic = AVCaptureDevice.authorizationStatus(for: .audio)
    switch speech {
    case .denied: return done(speechDenied)
    case .restricted: return done("Speech recognition is restricted on this Mac.")
    default: break
    }
    if mic == .denied || mic == .restricted { return done(micDenied) }
    if speech == .authorized && mic == .authorized { return done(nil) }
    if let problem = cantAsk() { return done(problem) }
    SFSpeechRecognizer.requestAuthorization { status in
        guard status == .authorized else {
            return done(status == .restricted ? "Speech recognition is restricted on this Mac." : speechDenied)
        }
        AVCaptureDevice.requestAccess(for: .audio) { granted in done(granted ? nil : micDenied) }
    }
}

/// The microphone was refused (captures of ours that don't go through `authorize` only hear silence).
@_cdecl("wf_mic_denied")
public func wfMicDenied() -> Bool {
    let mic = AVCaptureDevice.authorizationStatus(for: .audio)
    return mic == .denied || mic == .restricted
}

@_cdecl("wf_dictation_start")
public func wfDictationStart(_ ctx: UnsafeMutableRawPointer?, _ cb: WfDictationCallback, _ device: UnsafePointer<CChar>?) {
    let device = device.map { String(cString: $0) }
    queue.async {
        current?.cancel()
        let session = Session(ctx: ctx, cb: cb, device: device)
        current = session
        authorize { problem in
            queue.async {
                guard !session.ended else { return }
                if let problem {
                    // The refused microphone is its own event: winfer offers the settings pane.
                    session.emit(problem == micDenied ? 4 : 2, problem)
                    return session.finish()
                }
                session.begin()
            }
        }
    }
}

@_cdecl("wf_dictation_stop")
public func wfDictationStop() {
    queue.async { current?.stop() }
}

@_cdecl("wf_dictation_cancel")
public func wfDictationCancel() {
    queue.async { current?.cancel() }
}
