// The speech language (Settings → Voice) and the recognition both microphones share: dictation
// (`macos.swift`) and the wake listener (`wake/listener.swift`) feed a `SpeechStream`.
//
// In auto it hears German and English. macOS runs only one on-device recognition per process at a
// time (a second one ends the other with "no speech"), so the two can't listen side by side: one
// hears the audio live, and when it's over the other hears the same audio again (a fraction of the
// time it took to say). The transcript the recognizer is more confident of wins.

import AVFoundation
import Foundation
import Speech

private let german = "de-DE"
private let english = "en-US"
/// The live recognizer is believed without asking the other one from this confidence and this
/// many words on: in the wrong language it stays far below it for anything but a word or two.
private let sureConfidence: Float = 0.85
private let sureWords = 5
/// What hearing the wake phrase counts for when the two transcripts are compared.
private let phraseBonus: Float = 0.15
/// A single word below this confidence, where the other recognizer heard nothing, is noise.
private let strayConfidence: Float = 0.5
/// Auto keeps at most this much audio to hear again; anything longer stays with the live recognizer.
private let maxHistory: Double = 300

/// "auto", "en-US", "de-DE" or "system". Only on `audioQueue`.
private var speechLanguage = "auto"
/// "Alles lokal": only recognizers that work on the device, never Apple's service. Only on `audioQueue`.
var speechRequireLocal = false
/// The language that won last: it hears the next dictation live.
private var lastWinner: String?

@_cdecl("wf_speech_language")
public func wfSpeechLanguage(_ language: UnsafePointer<CChar>?) {
    let l = language.map { String(cString: $0) } ?? ""
    audioQueue.async { speechLanguage = l.isEmpty ? "auto" : l }
}

@_cdecl("wf_speech_require_local")
public func wfSpeechRequireLocal(_ require: Bool) {
    audioQueue.async { speechRequireLocal = require }
}

@_cdecl("wf_system_locale_is_german")
public func wfSystemLocaleIsGerman() -> Bool {
    if let first = Locale.preferredLanguages.first?.lowercased() {
        return first.hasPrefix("de")
    }
    return Locale.current.identifier.lowercased().hasPrefix("de")
}

/// The speech language's recognizers, the one to hear live first: two in auto when this Mac has
/// both languages on the device, else one. For the wake listener (`wake`) they must work on the
/// device; dictation may fall back to Apple's service. Empty when there's none. On `audioQueue`.
func speechRecognizers(wake: Bool) -> [SFSpeechRecognizer] {
    languageRecognizers(wake: wake).filter { !speechRequireLocal || $0.supportsOnDeviceRecognition }
}

private func languageRecognizers(wake: Bool) -> [SFSpeechRecognizer] {
    func make(_ id: String) -> SFSpeechRecognizer? { SFSpeechRecognizer(locale: Locale(identifier: id)) }
    func local(_ r: SFSpeechRecognizer) -> Bool { r.supportsOnDeviceRecognition && (wake || r.isAvailable) }
    if speechLanguage == "auto" {
        // German hears "Hey Jarvis" in either language; English doesn't from a German speaker.
        let preferred = wake ? german : lastWinner ?? (Locale.current.identifier.hasPrefix("de") ? german : english)
        let both = [preferred, preferred == german ? english : german].compactMap(make).filter(local)
        if !both.isEmpty { return both }
    }
    if speechLanguage == german || speechLanguage == english {
        return [make(speechLanguage)].compactMap { $0 }.filter { wake ? local($0) : $0.isAvailable }
    }
    // The Mac's language, on the device; English on the device only when that can't be; else (for
    // dictation) the Mac's language as Apple offers it.
    let mine = SFSpeechRecognizer(locale: Locale.current)
    if let found = [mine, make(english)].compactMap({ $0 }).first(where: local) { return [found] }
    return wake ? [] : [mine ?? SFSpeechRecognizer()].compactMap { $0 }.filter { $0.isAvailable }
}

/// The language the setting asks for, for a message.
func speechLanguageName() -> String {
    switch speechLanguage {
    case german: return "German"
    case english: return "English"
    case "auto": return "German or English"
    default: return Locale.current.identifier
    }
}

/// What one recognizer heard of the audio.
private struct Hearing {
    let language: String
    private(set) var text = ""
    private var transcript = Transcript()
    /// The confidences of the words it has settled, by when they start: a later result for the
    /// same stretch (or an earlier start) replaces them.
    private var settled: [(start: TimeInterval, confidences: [Float])] = []

    init(language: String) { self.language = language }

    mutating func add(_ result: SFSpeechRecognitionResult) {
        let all = transcript.take(result)
        if !all.isEmpty { text = all }
        let segments = result.bestTranscription.segments
        var done = result.isFinal
        if #available(macOS 11.3, *), result.speechRecognitionMetadata != nil { done = true }
        guard done, let start = segments.first?.timestamp else { return }
        settled.removeAll { $0.start >= start - 0.01 }
        settled.append((start, segments.map { $0.confidence }))
    }

    /// The mean over the settled words (the recognizer gives none before).
    var confidence: Float {
        let all = settled.flatMap { $0.confidences }
        return all.isEmpty ? 0 : all.reduce(0, +) / Float(all.count)
    }

    private var words: Int { settled.reduce(0) { $0 + $1.confidences.count } }

    var sure: Bool { confidence >= sureConfidence && words >= sureWords }

    /// Quiet can sound like a stray word to a recognizer.
    var stray: Bool { words == 1 && confidence < strayConfidence }

    func score(_ phrase: String) -> Float {
        func plain(_ s: String) -> String { " " + s.lowercased().split { !$0.isLetter && !$0.isNumber }.joined(separator: " ") + " " }
        return confidence + (!phrase.isEmpty && plain(text).contains(plain(phrase)) ? phraseBonus : 0)
    }
}

/// One stretch of audio to text with one recognizer, or two in auto. `append` is safe on any
/// thread; everything else, and the handler, is on `audioQueue`.
final class SpeechStream {
    /// The text so far; then either the final one, or an error with what was heard until it.
    typealias Handler = (_ text: String, _ final: Bool, _ error: Error?) -> Void
    typealias MakeRequest = (SFSpeechRecognizer) -> SFSpeechAudioBufferRecognitionRequest

    private var recognizers: [SFSpeechRecognizer] = []
    private var makeRequest: MakeRequest?
    private var handler: Handler?
    private var phrase = ""
    /// The recognizer at work, and what the ones before it heard.
    private var index = 0
    private var current = Hearing(language: "")
    private var heard: [Hearing] = []
    private var errors: [Error] = []
    /// The recognizer at work hears the audio as it comes: its text so far counts.
    private var live = true
    private var task: SFSpeechRecognitionTask?
    /// Which task's results still count.
    private var generation = 0
    private var done = false

    /// Guards what `append` touches.
    private let lock = NSLock()
    private var request: SFSpeechAudioBufferRecognitionRequest?
    private var history: [AVAudioPCMBuffer] = []
    private var seconds: Double = 0
    private var keeping = false
    private var ended = false
    /// The recognizer ended the audio itself, and what came after: for the stream that carries on.
    private var endedItself = false
    private var late: [AVAudioPCMBuffer] = []

    private var dual: Bool { recognizers.count > 1 }

    /// How long after `endAudio` the final text may take.
    var timeLimit: TimeInterval {
        lock.lock()
        defer { lock.unlock() }
        return dual ? 5 + 0.3 * min(seconds, maxHistory) : 3
    }

    /// Before the first buffer. `phrase`: the wake phrase, if that's what is listened for.
    func prepare(_ recognizers: [SFSpeechRecognizer], phrase: String = "", request make: @escaping MakeRequest) {
        guard let first = recognizers.first else { return }
        self.recognizers = recognizers
        self.phrase = phrase
        makeRequest = make
        current = Hearing(language: first.locale.identifier)
        lock.lock()
        defer { lock.unlock() }
        request = make(first)
        keeping = recognizers.count > 1
    }

    func start(_ handler: @escaping Handler) {
        self.handler = handler
        lock.lock()
        let first = request
        lock.unlock()
        if let first { recognize(first) }
    }

    func append(_ buffer: AVAudioPCMBuffer) {
        lock.lock()
        defer { lock.unlock() }
        guard !ended else {
            if endedItself, let kept = copy(buffer) { late.append(kept) }
            return
        }
        request?.append(buffer)
        guard keeping else { return }
        seconds += Double(buffer.frameLength) / buffer.format.sampleRate
        if seconds <= maxHistory, let kept = copy(buffer) {
            history.append(kept)
        } else {
            keeping = false
            history.removeAll()
        }
    }

    /// Hears what arrived at `old` too late for it to recognize.
    func takeOver(from old: SpeechStream) {
        old.lock.lock()
        let missed = old.late
        old.late = []
        old.endedItself = false
        old.lock.unlock()
        for buffer in missed { append(buffer) }
    }

    /// No more audio: the final text follows.
    func endAudio() { close(itself: false) }

    private func close(itself: Bool) {
        lock.lock()
        let live = ended ? nil : request
        if !ended { endedItself = itself }
        // The caller's end: nothing after it counts.
        if !itself { endedItself = false }
        ended = true
        lock.unlock()
        guard let live else { return }
        live.endAudio()
        if dual {
            // A recognizer that never answers: go with what there is.
            audioQueue.asyncAfter(deadline: .now() + timeLimit - 0.5) { [weak self] in self?.decide() }
        }
    }

    /// Drops it: the handler hears nothing more.
    func cancel() {
        done = true
        stop()
    }

    private func stop() {
        generation += 1
        task?.cancel()
        task = nil
        lock.lock()
        defer { lock.unlock() }
        ended = true
        request = nil
        history.removeAll()
    }

    private func recognize(_ request: SFSpeechAudioBufferRecognitionRequest) {
        generation += 1
        let mine = generation
        task = recognizers[index].recognitionTask(with: request) { [weak self] result, error in
            audioQueue.async {
                guard let self, !self.done, mine == self.generation else { return }
                self.received(result, error)
            }
        }
    }

    private func received(_ result: SFSpeechRecognitionResult?, _ error: Error?) {
        if let result { current.add(result) }
        let final = result?.isFinal ?? false
        guard dual else {
            if final || error != nil { done = true }
            handler?(current.text, final && error == nil, error)
            return
        }
        lock.lock()
        let over = ended
        lock.unlock()
        guard final || error != nil else {
            // A second hearing is only compared at the end.
            if result != nil && live { handler?(current.text, false, nil) }
            return
        }
        if let error { errors.append(error) }
        // The live recognizer gave up while the audio goes on: the other takes over.
        let failedLive = error != nil && !over
        if !failedLive { close(itself: true) }
        let enough = heard.isEmpty && error == nil && current.sure
        if enough || index + 1 >= recognizers.count { return decide() }
        next(live: failedLive)
    }

    /// Gives the next recognizer all the audio so far; `live`: more is coming.
    private func next(live: Bool) {
        index += 1
        let recognizer = recognizers[index]
        lock.lock()
        guard keeping, let make = makeRequest else {
            lock.unlock()
            return decide()
        }
        let again = make(recognizer)
        for buffer in history { again.append(buffer) }
        if live { request = again }
        lock.unlock()
        heard.append(current)
        self.live = live
        current = Hearing(language: recognizer.locale.identifier)
        if !live { again.endAudio() }
        recognize(again)
    }

    private func decide() {
        guard !done else { return }
        done = true
        stop()
        let all = heard + [current]
        var candidates = all.filter { !$0.text.isEmpty }
        if all.count > 1 && candidates.count == 1 && candidates[0].stray { candidates = [] }
        // On a tie the first, which heard it live.
        if let best = candidates.reversed().max(by: { $0.score(phrase) < $1.score(phrase) }) {
            lastWinner = best.language
            handler?(best.text, true, nil)
        } else {
            // "No speech detected" says the least.
            let error = errors.first { !isNoSpeech($0) } ?? errors.first
            handler?("", error == nil, error)
        }
    }
}

func isNoSpeech(_ error: Error) -> Bool {
    let ns = error as NSError
    return ns.domain == "kAFAssistantErrorDomain" && ns.code == 1110
}

/// The tap may reuse its buffer: what's kept is a copy.
private func copy(_ buffer: AVAudioPCMBuffer) -> AVAudioPCMBuffer? {
    guard let out = AVAudioPCMBuffer(pcmFormat: buffer.format, frameCapacity: buffer.frameLength) else { return nil }
    out.frameLength = buffer.frameLength
    let from = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: buffer.audioBufferList))
    let to = UnsafeMutableAudioBufferListPointer(out.mutableAudioBufferList)
    for (source, target) in zip(from, to) {
        guard let s = source.mData, let t = target.mData else { return nil }
        memcpy(t, s, Int(min(source.mDataByteSize, target.mDataByteSize)))
    }
    return out
}
