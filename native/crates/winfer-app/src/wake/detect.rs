//! The wake listener's decisions in plain Rust, fed by the platform's audio levels and transcripts:
//! an energy gate (the recognizer only gets audio around speech), the wake phrase in a transcript,
//! when the request after it has ended, and when the user talks over winfer's own voice.
//! Time is counted in the seconds of audio seen, so it's all deterministic.
//!
//! Privacy: only the phrase in a transcript ([`Action::Woke`]) lets a request out of the machine.
//! Talking over winfer without it ([`Action::BargeIn`]) stops the playback and listens locally for
//! the phrase; if it doesn't come, that ends in [`Action::Released`] and nothing goes anywhere.

use crate::voice::ears;
use std::time::Duration;

pub const DEFAULT_PHRASE: &str = "Hey Jarvis";
/// Below this RMS nothing counts as speech, however quiet the room.
const MIN_SPEECH: f32 = 0.006;
/// The gate stays open this long after the last loud buffer.
const HANGOVER: f32 = 1.5;
/// A request ends after a pause (`ears::END_PAUSE` or the setting) once something was said, or at
/// the latest after `MAX_REQUEST`.
/// How long to wait for a request after a bare wake phrase.
const WAIT_REQUEST: f32 = 15.0;
/// Once it's over, how long the recognizer gets to catch up with its final transcript.
const FINISH_WAIT: f32 = 2.0;
/// The same when a second recognizer hears the request again (the speech language "auto").
const FINISH_WAIT_TWICE: f32 = 6.0;
/// Talking over winfer: louder than twice the speakers' recent peak in the mic (and at least
/// `MIN_BARGE`) for `BARGE_FOR`, once playback has gone on for `BARGE_WARMUP`.
const MIN_BARGE: f32 = 0.02;
const BARGE_FOR: f32 = 0.3;
const BARGE_WARMUP: f32 = 0.6;

/// A transcript's words: lowercased without punctuation, with their byte range in it.
pub(crate) fn words(text: &str) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, ch) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
        let part = ch.is_alphanumeric() || ch == '\'' || ch == '’';
        match (part, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                let w: String = text[s..i].chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
                if !w.is_empty() {
                    out.push((w, s, i));
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != cb)).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// Whether a heard word passes for the wanted one: the same, a near-homophone the recognizer
/// tends to write, or (for longer words) one letter off.
pub(crate) fn sounds_like(heard: &str, want: &str) -> bool {
    const ALIASES: &[(&str, &[&str])] = &[("hey", &["hay", "hei", "hej", "heh"]), ("jarvis", &["jervis", "jarvys", "jarviss", "javis", "jarvas", "jarves", "garvis"])];
    heard == want || ALIASES.iter().any(|(w, alts)| *w == want && alts.contains(&heard)) || (want.chars().count() >= 5 && edit_distance(heard, want) <= 1)
}

/// The wake phrase, as words.
#[derive(Clone, Debug, PartialEq)]
pub struct Phrase(Vec<String>);

impl Phrase {
    /// `text`'s words, or the default phrase's when it has none.
    pub fn new(text: &str) -> Self {
        let w: Vec<String> = words(text).into_iter().map(|(w, ..)| w).collect();
        Self(if w.is_empty() { words(DEFAULT_PHRASE).into_iter().map(|(w, ..)| w).collect() } else { w })
    }

    /// Where the phrase is in `transcript` (all its words in a row): the number of words up to
    /// and including it.
    fn find(&self, transcript: &str) -> Option<usize> {
        let heard = words(transcript);
        let n = self.0.len();
        (0..=heard.len().checked_sub(n)?).find(|&i| heard[i..i + n].iter().zip(&self.0).all(|((h, ..), w)| sounds_like(h, w))).map(|i| i + n)
    }

    /// What was said after the phrase, if `transcript` has it.
    pub fn after(&self, transcript: &str) -> Option<String> {
        self.find(transcript).map(|skip| after_words(transcript, skip))
    }
}

/// `text` without its first `skip` words (and the punctuation after them).
fn after_words(text: &str, skip: usize) -> String {
    if skip == 0 {
        return text.trim().to_string();
    }
    match words(text).get(skip - 1) {
        Some(&(_, _, end)) => text[end..].trim_start_matches(|c: char| !c.is_alphanumeric()).trim_end().to_string(),
        None => String::new(),
    }
}

/// Whether a request is only "stop" (after "Hey Jarvis, stop", over winfer's voice): stopping was
/// all it asked for, so nothing goes on to live voice or Home.
pub fn dismissal(request: &str) -> bool {
    const ONLY: &[&str] = &["stop", "stopp", "halt", "quiet", "be quiet", "shut up", "silence", "enough", "cancel", "never mind", "nevermind", "thanks", "thank you", "ok", "okay", "pause", "ruhe", "sei still", "still", "genug", "abbrechen", "schon gut", "danke", "egal"];
    let said: Vec<String> = words(request).into_iter().map(|(w, ..)| w).collect();
    let said = said.join(" ");
    let said = said.strip_prefix("please ").or_else(|| said.strip_prefix("bitte ")).unwrap_or(&said);
    let said = said.strip_suffix(" please").or_else(|| said.strip_suffix(" bitte")).unwrap_or(said);
    ONLY.contains(&said) || ONLY.iter().any(|w| said.split(' ').all(|part| part == *w))
}

/// Opens on sound clearly above the room's noise floor and closes after `HANGOVER` of quiet.
#[derive(Debug, Default)]
pub struct Gate {
    floor: Option<f32>,
    open: bool,
    quiet: f32,
}

impl Gate {
    pub fn threshold(&self) -> f32 {
        (self.floor.unwrap_or(0.0) * 2.5).max(MIN_SPEECH)
    }

    /// One buffer's level; whether the recognizer should hear it.
    pub fn level(&mut self, rms: f32, secs: f32) -> bool {
        let f = *self.floor.get_or_insert(rms.min(MIN_SPEECH));
        let loud = rms > self.threshold();
        if loud {
            self.open = true;
            self.quiet = 0.0;
        } else {
            self.quiet += secs;
            if self.quiet >= HANGOVER {
                self.open = false;
            }
        }
        // The floor follows quiet quickly down and noise slowly up; speech only creeps it up, so a
        // steady fan that starts later doesn't hold the gate open for long.
        let k = if rms < f { 0.3 } else if loud { 0.02 } else { 0.05 } * secs / 0.1;
        self.floor = Some(f + (rms - f) * k.min(1.0));
        self.open
    }
}

/// Whether the user is talking over what winfer plays (it's in the mic too: echo cancellation
/// takes most of it out, this takes care of the rest).
#[derive(Debug, Default)]
pub struct Barge {
    peak: f32,
    played: f32,
    over: f32,
}

impl Barge {
    pub fn level(&mut self, rms: f32, secs: f32, playing: bool) -> bool {
        if !playing {
            *self = Self::default();
            return false;
        }
        self.played += secs;
        let loud = self.played >= BARGE_WARMUP && rms > (self.peak * 2.0).max(MIN_BARGE);
        if loud {
            self.over += secs;
        } else {
            self.over = 0.0;
            self.peak = rms.max(self.peak * 0.98f32.powf(secs / 0.1));
        }
        self.over >= BARGE_FOR
    }
}

/// A request being heard after a wake (or a barge-in): what it says so far and when it's over.
#[derive(Debug, Default)]
struct Capture {
    /// The phrase was heard. A barge-in's capture isn't, until the phrase shows up in it.
    woken: bool,
    /// Woken with no request yet: Jarvis may speak a short wake reply ("Hmm?" / "Yes, sir?"),
    /// so any leading wake-reply echo in the mic transcript is stripped before the user speaks.
    bare_wake: bool,
    /// The recognition task the wake came in, and how many of its words were the phrase.
    task: Option<u64>,
    skip: usize,
    /// Text from earlier recognition tasks of this request.
    prior: String,
    text: String,
    elapsed: f32,
    quiet: f32,
    /// Over: how long it has waited for the final transcript.
    finishing: Option<f32>,
    /// The phrase came with a recognition's final transcript and nothing was said or heard since:
    /// no other final one is to come.
    settled: bool,
}

impl Capture {
    fn request(&self) -> String {
        [self.prior.as_str(), self.text.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// The wake phrase, with what came after it so far.
    Woke(String),
    /// The user talked over winfer (no phrase yet): stop it and listen, locally.
    BargeIn,
    /// The request so far.
    Heard(String),
    /// The request is over.
    Request(String),
    /// A barge-in ended without the phrase: nothing was asked.
    Released,
    /// Continuous listening ([`super::segment`]): something was said. It stays on this machine
    /// unless `crate::listen` takes it as meant for Jarvis.
    Utterance(super::segment::Utterance),
}

/// What the recognizer should do with the buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feed {
    Skip,
    Hear,
    /// Drop the current recognition (its transcript is used up), then hear this.
    Fresh,
}

#[derive(Debug)]
pub struct Detector {
    phrase: Phrase,
    gate: Gate,
    barge: Barge,
    capture: Option<Capture>,
    /// The recognition task the last transcript came from, and whether it woke us already.
    task: u64,
    fired: bool,
    finish_wait: f32,
    /// The quiet that ends a request.
    pause: Duration,
}

impl Detector {
    pub fn new(phrase: &str) -> Self {
        Self { phrase: Phrase::new(phrase), gate: Gate::default(), barge: Barge::default(), capture: None, task: 0, fired: false, finish_wait: FINISH_WAIT, pause: ears::END_PAUSE }
    }

    pub fn with_pause(self, pause: Duration) -> Self {
        Self { pause, ..self }
    }

    /// With two recognizers, one after the other, the final transcript gets longer to arrive.
    pub fn hearing_twice(mut self, twice: bool) -> Self {
        self.finish_wait = if twice { FINISH_WAIT_TWICE } else { FINISH_WAIT };
        self
    }

    /// Hearing a request after a wake.
    pub fn capturing(&self) -> bool {
        self.capture.is_some()
    }

    /// One buffer of `secs` at `rms`, `playing` while winfer is audible.
    pub fn level(&mut self, rms: f32, secs: f32, playing: bool) -> (Feed, Option<Action>) {
        let open = self.gate.level(rms, secs);
        let loud = rms > self.gate.threshold();
        let barge = self.barge.level(rms, secs, playing);
        let Some(c) = self.capture.as_mut() else {
            if barge {
                // The current recognition goes on: the phrase may be in what it's hearing.
                self.capture = Some(Capture::default());
                return (Feed::Hear, Some(Action::BargeIn));
            }
            return (if open { Feed::Hear } else { Feed::Skip }, None);
        };
        if let Some(waited) = c.finishing.as_mut() {
            *waited += secs;
            if *waited >= self.finish_wait {
                return (Feed::Fresh, Some(self.finish()));
            }
            return (Feed::Skip, None);
        }
        c.elapsed += secs;
        c.quiet = if loud { 0.0 } else { c.quiet + secs };
        c.settled &= !loud;
        // A barge-in: the user was talking, so their pause ends it.
        let said = !c.woken || !c.request().is_empty();
        // Without the phrase there's no request to wait for.
        let pause = if c.woken { ears::pause_after(&c.request(), self.pause) } else { ears::STOP_PAUSE };
        let over = c.elapsed >= ears::MAX_REQUEST.as_secs_f32() || (c.quiet >= pause.as_secs_f32() && (said || c.elapsed >= WAIT_REQUEST));
        if over {
            if c.settled {
                return (Feed::Fresh, Some(self.finish()));
            }
            // The recognizer lags the audio: stop feeding it and wait for its final transcript.
            c.finishing = Some(0.0);
            return (Feed::Skip, None);
        }
        (Feed::Hear, None)
    }

    fn finish(&mut self) -> Action {
        let capture = self.capture.take().unwrap_or_default();
        self.barge = Barge::default();
        if capture.woken { Action::Request(capture.request()) } else { Action::Released }
    }

    /// The recognizer's transcript so far for recognition task `task` (`last`: its final one).
    pub fn text(&mut self, task: u64, text: &str, last: bool) -> Option<Action> {
        if task != self.task {
            self.task = task;
            self.fired = false;
            if let Some(c) = self.capture.as_mut().filter(|c| !c.text.is_empty()) {
                c.prior = c.request();
                c.text.clear();
                c.skip = 0;
            }
        }
        match self.capture.as_mut() {
            None => {
                if self.fired {
                    return None;
                }
                let skip = self.phrase.find(text)?;
                self.fired = true;
                let rest = after_words(text, skip);
                self.capture = Some(Capture { woken: true, bare_wake: rest.is_empty(), task: Some(task), skip, text: rest.clone(), settled: last, ..Default::default() });
                Some(Action::Woke(rest))
            }
            // A barge-in: only the phrase turns it into a request (even while it's finishing).
            Some(c) if !c.woken => {
                let skip = self.phrase.find(text)?;
                self.fired = true;
                let rest = after_words(text, skip);
                *c = Capture { woken: true, bare_wake: rest.is_empty(), task: Some(task), skip, text: rest.clone(), quiet: 0.0, finishing: c.finishing, elapsed: c.elapsed, prior: String::new(), settled: last };
                Some(Action::Woke(rest))
            }
            Some(c) => {
                // The recognizer may respell the phrase as it goes: skip as many words as it had.
                let raw = if c.task == Some(task) { self.phrase.after(text).unwrap_or_else(|| after_words(text, c.skip)) } else { self.phrase.after(text).unwrap_or_else(|| text.trim().to_string()) };
                let rest = if c.bare_wake && c.prior.is_empty() { crate::spoken::strip_wake_reply_echo(&raw) } else { raw };
                c.task.get_or_insert(task);
                c.settled = false;
                let changed = rest != c.text;
                if changed {
                    c.text = rest;
                    c.quiet = 0.0;
                }
                if c.finishing.is_some() {
                    return last.then(|| self.finish());
                }
                changed.then(|| Action::Heard(c.request()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_phrase_wakes_in_any_case_and_punctuation() {
        let p = Phrase::new(DEFAULT_PHRASE);
        assert_eq!(p.after("Hey Jarvis, which agents are running?").as_deref(), Some("which agents are running?"));
        assert_eq!(p.after("hey, jarvis").as_deref(), Some(""));
        assert_eq!(p.after("Hey Jarvis.").as_deref(), Some(""));
        assert_eq!(p.after("Hey, Jarvis?").as_deref(), Some(""));
        assert_eq!(p.after("Hey Jarvis!").as_deref(), Some(""));
        assert_eq!(p.after("Hey Jarvis...").as_deref(), Some(""));
        assert_eq!(p.after("HEY JARVIS. Stop").as_deref(), Some("Stop"));
        assert_eq!(p.after("okay so hey-jarvis open the browser").as_deref(), Some("open the browser"));
        for bare in ["Hey Jarvis", "Hey Jarvis.", "Hey, Jarvis?", "Hey Jarvis!"] {
            let mut d = Detector::new(DEFAULT_PHRASE);
            assert_eq!(d.text(1, bare, false), Some(Action::Woke(String::new())), "{bare:?}");
        }
    }

    #[test]
    fn jarvis_alone_doesnt_fire() {
        let p = Phrase::new(DEFAULT_PHRASE);
        assert_eq!(p.after("Jarvis"), None);
        assert_eq!(p.after("Jarvis, which agents are running?"), None);
        assert_eq!(p.after("I watched Jarvis in that film"), None);
        assert_eq!(p.after("hey there Jarvis"), None);
        assert_eq!(p.after("hey"), None);
        let mut d = Detector::new(DEFAULT_PHRASE);
        assert_eq!(d.text(1, "Jarvis stop", false), None);
        assert!(!d.capturing());
    }

    #[test]
    fn stop_alone_is_a_dismissal() {
        for said in ["stop", "Stop.", "stopp!", "please stop", "Be quiet", "sei still", "never mind", "stop stop"] {
            assert!(dismissal(said), "{said}");
        }
        for said in ["", "stop the build", "which agents are running?", "don't stop"] {
            assert!(!dismissal(said), "{said}");
        }
    }

    #[test]
    fn near_homophones_pass_for_each_word() {
        let p = Phrase::new(DEFAULT_PHRASE);
        for heard in ["Hay Jarvis", "hey Jervis", "Hey Javis", "hei jarvas"] {
            assert!(p.after(heard).is_some(), "{heard}");
        }
        for heard in ["Hey Travis", "hey service", "they jarvis"] {
            assert!(p.after(heard).is_none(), "{heard}");
        }
    }

    #[test]
    fn the_phrase_is_configurable() {
        assert_eq!(Phrase::new("  "), Phrase::new(DEFAULT_PHRASE));
        let p = Phrase::new("Computer!");
        assert_eq!(p.after("computer, lights").as_deref(), Some("lights"));
        assert_eq!(p.after("Hey Jarvis"), None);
    }

    #[test]
    fn the_gate_opens_on_speech_and_closes_after_quiet() {
        let mut g = Gate::default();
        for _ in 0..20 {
            assert!(!g.level(0.002, 0.1));
        }
        assert!(g.level(0.05, 0.1));
        assert!(g.level(0.001, 0.1));
        for _ in 0..15 {
            g.level(0.002, 0.1);
        }
        assert!(!g.level(0.002, 0.1));
        // A steady fan raises the floor instead of holding the gate open.
        let mut g = Gate::default();
        assert_eq!((0..200).filter(|_| g.level(0.01, 0.1)).count(), 0);
        let mut g = Gate::default();
        (0..20).for_each(|_| _ = g.level(0.002, 0.1));
        let opened = (0..200).filter(|_| g.level(0.01, 0.1)).count();
        assert!(opened < 60, "{opened}");
    }

    #[test]
    fn talking_over_playback_needs_to_be_clearly_louder() {
        let mut b = Barge::default();
        // The speakers in the mic, then the user louder for a moment: too short.
        for _ in 0..10 {
            assert!(!b.level(0.03, 0.1, true));
        }
        assert!(!b.level(0.2, 0.1, true));
        assert!(!b.level(0.03, 0.1, true));
        // Speech twice their level for 0.3 s fires.
        let fired: Vec<bool> = (0..3).map(|_| b.level(0.2, 0.1, true)).collect();
        assert_eq!(fired, [false, false, true]);
        // Nothing fires while nothing plays.
        let mut b = Barge::default();
        assert!((0..10).all(|_| !b.level(0.5, 0.1, false)));
        // Not before the warmup (the speakers' level isn't known yet).
        assert!((0..5).all(|_| !b.level(0.5, 0.1, true)));
    }

    /// Feeds `n` buffers at `rms`, returning the actions.
    fn run(d: &mut Detector, n: usize, rms: f32, playing: bool) -> Vec<Action> {
        (0..n).filter_map(|_| d.level(rms, 0.1, playing).1).collect()
    }

    #[test]
    fn a_request_after_the_wake_ends_on_silence() {
        let mut d = Detector::new(DEFAULT_PHRASE);
        run(&mut d, 10, 0.002, false);
        assert_eq!(d.level(0.05, 0.1, false).0, Feed::Hear);
        assert_eq!(d.text(1, "Hey", false), None);
        assert_eq!(d.text(1, "Hey Jarvis which", false), Some(Action::Woke("which".into())));
        assert_eq!(d.text(1, "Hey Jarvis which agents are running", false), Some(Action::Heard("which agents are running".into())));
        run(&mut d, 5, 0.05, false);
        // The recognizer respells the phrase: still only what came after it.
        assert_eq!(d.text(1, "Hay Jarvis, which agents are running?", false), Some(Action::Heard("which agents are running?".into())));
        assert!(run(&mut d, 25, 0.002, false).is_empty());
        // Over: the recognizer stops getting audio and its final transcript is the request.
        assert_eq!(d.level(0.002, 0.1, false).0, Feed::Skip);
        assert_eq!(d.text(1, "Hey Jarvis, which agents are running?", true), Some(Action::Request("which agents are running?".into())));
        assert!(!d.capturing());
        // The same transcript doesn't wake again.
        assert_eq!(d.text(1, "Hay Jarvis, which agents are running? Hey Jarvis", false), None);
        assert_eq!(d.text(2, "hey jarvis stop", false).map(|a| matches!(a, Action::Woke(_))), Some(true));
    }

    #[test]
    fn a_bare_wake_waits_for_the_request() {
        let mut d = Detector::new(DEFAULT_PHRASE);
        assert_eq!(d.text(1, "Hey Jarvis", false), Some(Action::Woke(String::new())));
        // Quiet: it waits a few seconds before giving up with nothing.
        assert!(run(&mut d, 140, 0.002, false).is_empty());
        let end = run(&mut d, 40, 0.002, false);
        assert_eq!(end, [Action::Request(String::new())]);
    }

    #[test]
    fn requests_are_cut_off_at_a_minute() {
        let mut d = Detector::new(DEFAULT_PHRASE);
        d.text(1, "hey jarvis tell me", false);
        let actions = run(&mut d, 630, 0.1, false);
        assert_eq!(actions, [Action::Request("tell me".into())]);
    }

    #[test]
    fn without_a_final_transcript_the_request_ends_after_a_wait() {
        let mut d = Detector::new(DEFAULT_PHRASE);
        d.text(1, "hey jarvis open the", false);
        assert!(run(&mut d, 26, 0.002, false).is_empty());
        // The recognizer still catches up meanwhile.
        assert_eq!(d.text(1, "hey jarvis open the browser", false), None);
        assert!(run(&mut d, 19, 0.002, false).is_empty());
        assert_eq!(d.level(0.002, 0.1, false), (Feed::Fresh, Some(Action::Request("open the browser".into()))));
    }

    /// The recognizer finalizes in the middle of a pause: what follows is the same request.
    #[test]
    fn words_after_a_pause_and_an_early_final_join_the_request() {
        let mut d = Detector::new(DEFAULT_PHRASE);
        d.text(1, "hey jarvis add such an extra", false);
        assert_eq!(d.text(1, "hey jarvis add such an extra", true), None);
        assert!(run(&mut d, 22, 0.002, false).is_empty(), "still thinking");
        run(&mut d, 5, 0.05, false);
        assert_eq!(d.text(2, "setting", false), Some(Action::Heard("add such an extra setting".into())));
        assert!(run(&mut d, 25, 0.002, false).is_empty());
        assert_eq!(d.text(2, "setting", true), None);
        assert_eq!(d.level(0.002, 0.1, false).0, Feed::Skip);
        assert_eq!(d.text(2, "setting please", true), Some(Action::Request("add such an extra setting please".into())));
    }

    #[test]
    fn stop_ends_sooner_and_the_pause_is_configurable() {
        let mut d = Detector::new(DEFAULT_PHRASE);
        d.text(1, "hey jarvis stop", false);
        assert!(run(&mut d, 13, 0.002, false).is_empty());
        assert_eq!(d.level(0.002, 0.1, false).0, Feed::Skip);
        let mut d = Detector::new(DEFAULT_PHRASE).with_pause(Duration::from_secs(4));
        d.text(1, "hey jarvis open the", false);
        assert!(run(&mut d, 39, 0.002, false).is_empty());
        run(&mut d, 2, 0.002, false);
        assert_eq!(d.level(0.002, 0.1, false).0, Feed::Skip);
    }

    #[test]
    fn a_request_can_span_recognition_tasks() {
        let mut d = Detector::new(DEFAULT_PHRASE);
        d.text(1, "hey jarvis open", false);
        d.text(2, "the browser", false);
        assert_eq!(d.text(2, "the browser please", false), Some(Action::Heard("open the browser please".into())));
    }

    /// Privacy: talking over winfer stops it, but without the phrase nothing is ever handed on.
    #[test]
    fn talking_over_playback_without_the_phrase_stays_local() {
        let mut d = Detector::new(DEFAULT_PHRASE);
        run(&mut d, 10, 0.03, true);
        let actions = run(&mut d, 3, 0.3, true);
        assert_eq!(actions, [Action::BargeIn]);
        assert!(d.capturing());
        assert_eq!(d.text(5, "wait, not that one", false), None);
        assert_eq!(d.text(5, "wait, not that one, Jarvis", true), None);
        let mut all = run(&mut d, 20, 0.3, false);
        all.extend(run(&mut d, 60, 0.002, false));
        assert_eq!(all, [Action::Released]);
        assert!(!d.capturing());
        // Listening for the phrase as before.
        assert_eq!(d.text(6, "hey jarvis what's up", false), Some(Action::Woke("what's up".into())));
    }

    #[test]
    fn the_phrase_over_playback_turns_the_barge_in_into_a_request() {
        let mut d = Detector::new(DEFAULT_PHRASE);
        run(&mut d, 10, 0.03, true);
        assert_eq!(run(&mut d, 3, 0.3, true), [Action::BargeIn]);
        assert_eq!(d.text(5, "Hey", false), None);
        assert_eq!(d.text(5, "Hey Jarvis, stop", false), Some(Action::Woke("stop".into())));
        run(&mut d, 5, 0.3, false);
        assert!(run(&mut d, 12, 0.002, false).is_empty());
        assert_eq!(d.text(5, "Hey Jarvis, stop", true), Some(Action::Request("stop".into())));
    }

    #[test]
    fn the_phrase_can_arrive_while_a_barge_in_finishes() {
        let mut d = Detector::new(DEFAULT_PHRASE);
        run(&mut d, 10, 0.03, true);
        assert_eq!(run(&mut d, 3, 0.3, true), [Action::BargeIn]);
        assert!(run(&mut d, 13, 0.002, false).is_empty());
        // The recognizer catches up after the user stopped talking.
        assert_eq!(d.text(5, "hey jarvis open the browser", false), Some(Action::Woke("open the browser".into())));
        assert_eq!(d.text(5, "hey jarvis open the browser", true), Some(Action::Request("open the browser".into())));
    }


    #[test]
    fn a_second_hearing_corrects_the_request() {
        let mut d = Detector::new(DEFAULT_PHRASE).hearing_twice(true);
        assert_eq!(d.text(1, "Hey Jarvis please Check the Billard", false), Some(Action::Woke("please Check the Billard".into())));
        run(&mut d, 5, 0.1, false);
        // The pause ends it; the other recognizer's final transcript takes longer than one alone.
        assert!(run(&mut d, 60, 0.0, false).is_empty());
        assert_eq!(d.text(1, "Hey Jarvis, please check the build.", true), Some(Action::Request("please check the build.".into())));
    }

    #[test]
    fn a_phrase_only_the_final_transcript_has_still_ends_the_request() {
        let mut d = Detector::new(DEFAULT_PHRASE);
        assert_eq!(d.text(1, "Hey Jarvis, open settings", true), Some(Action::Woke("open settings".into())));
        // Quiet ends it, without waiting for another final transcript.
        assert_eq!(run(&mut d, 26, 0.0, false), vec![Action::Request("open settings".into())]);
    }

    #[test]
    fn bare_wake_strips_jarvis_wake_reply_echo_without_cutting_capture_short() {
        let mut d = Detector::new(DEFAULT_PHRASE);
        assert_eq!(d.text(1, "Hey Jarvis", false), Some(Action::Woke(String::new())));
        // Mic picks up Jarvis's own "Yes, sir?" / "Ja, Sir?" / "Hmm?" right after the bare wake:
        // ignored (no Heard emitted) and capture does not treat it as user speech or end after 2s.
        assert_eq!(d.text(1, "Hey Jarvis Yes, sir?", false), None);
        assert!(run(&mut d, 30, 0.0, false).is_empty(), "echo alone must not end capture after short pause");
        // Same if it arrives on the next recognition task in German.
        assert_eq!(d.text(2, "Ja, Sir?", false), None);
        // When the user speaks after the echo, the leading echo is stripped cleanly.
        assert_eq!(d.text(2, "Ja, Sir? Öffne den Browser", false), Some(Action::Heard("Öffne den Browser".into())));
        assert_eq!(run(&mut d, 26, 0.0, false), vec![]);
        assert_eq!(d.text(2, "Ja, Sir? Öffne den Browser", true), Some(Action::Request("Öffne den Browser".into())));

        // A real "yes" (without "sir") after bare wake is preserved.
        let mut d2 = Detector::new(DEFAULT_PHRASE);
        assert_eq!(d2.text(1, "Hey Jarvis", false), Some(Action::Woke(String::new())));
        assert_eq!(d2.text(1, "Hey Jarvis yes", false), Some(Action::Heard("yes".into())));
    }
}
