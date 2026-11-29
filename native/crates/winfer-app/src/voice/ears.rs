//! Jarvis's ears, the decisions in plain Rust: what the recognizer is told to expect, when a
//! spoken request is over, how voice turns are counted while Home works, and when the follow-up
//! window opens. The audio and the recognizers are elsewhere (`dictation`, `wake`, `io`, `stt`).

use std::time::{Duration, Instant};

/// Silence after speech that ends a request, unless Settings → Voice says otherwise: long enough
/// to stop and think mid-sentence.
pub const END_PAUSE: Duration = Duration::from_millis(2500);
/// The shorter silence that ends a request which only says "stop" (and a barge-in without the
/// wake phrase).
pub const STOP_PAUSE: Duration = Duration::from_millis(1200);
/// What "Pause before sending" offers, in seconds.
pub const PAUSE_CHOICES: [f64; 5] = [1.5, 2.0, 2.5, 3.0, 4.0];

/// The pause of the setting `voice.endPause` (seconds).
pub fn end_pause(setting: Option<f64>) -> Duration {
    setting.filter(|s| s.is_finite()).map_or(END_PAUSE, |s| Duration::from_secs_f64(s.clamp(1.0, 10.0)))
}

/// The silence that ends `request`: `pause`, or less when stopping is all it asks for. "Okay" is
/// not: a sentence often starts with it.
pub fn pause_after(request: &str, pause: Duration) -> Duration {
    let opener = request.trim_start().get(..2).is_some_and(|s| s.eq_ignore_ascii_case("ok"));
    if !opener && crate::wake::detect::dismissal(request) { pause.min(STOP_PAUSE) } else { pause }
}
/// A request is cut off this long after it was first heard.
pub const MAX_REQUEST: Duration = Duration::from_secs(60);
/// How long the shortcut or wave button waits for the user to start talking.
pub const WAIT_SPEECH: Duration = Duration::from_secs(20);
/// How long the follow-up window stays open after Jarvis answered.
pub const FOLLOW_UP: Duration = Duration::from_secs(45);

/// Words the recognizer should expect (SFSpeechRecognizer's contextualStrings, OpenAI's prompt):
/// the wake phrase, winfer's and git's terms, agents and models, and the open workspaces. German
/// speech with English tech terms comes out right far more often with them.
pub fn context_terms(phrase: &str, workspaces: &[String]) -> Vec<String> {
    const TERMS: &[&str] = &[
        "Jarvis", "winfer", "Home", "pane", "panes", "merge", "worktree", "branch", "commit", "diff", "push", "pull request", "rebase", "task", "zoom", "focus",
        "Claude", "Claude Code", "Codex", "Haiku", "Sonnet", "Opus", "Gemini", "Gemini Neon", "Gemini Hydrogen", "Luna", "Terra", "Sol", "Fish", "OpenAI", "orchestrator", "agent", "terminal", "browser",
    ];
    let mut out: Vec<String> = Vec::new();
    let mut add = |t: &str| {
        let t = t.trim();
        if !t.is_empty() && t.chars().count() <= 40 && !out.iter().any(|o| o.eq_ignore_ascii_case(t)) {
            out.push(t.to_string());
        }
    };
    add(phrase);
    TERMS.iter().for_each(|t| add(t));
    (1..=10).for_each(|n| add(&format!("Task {n}")));
    workspaces.iter().take(80).for_each(|w| add(w));
    out.truncate(80);
    out
}

/// How a spoken request ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// What was said.
    Said(String),
    /// Nothing was said in time: close quietly, send nothing.
    Quiet,
}

/// Ends a request heard through a recognizer that reports the text so far: once speech was heard,
/// a pause in its updates ends it; with nothing heard, it gives up after `wait`.
#[derive(Debug)]
pub struct TextEndpoint {
    started: Instant,
    wait: Duration,
    pause: Duration,
    text: String,
    first: Option<Instant>,
    last: Option<Instant>,
}

impl TextEndpoint {
    pub fn new(now: Instant, wait: Duration) -> Self {
        Self { started: now, wait, pause: END_PAUSE, text: String::new(), first: None, last: None }
    }

    pub fn with_pause(self, pause: Duration) -> Self {
        Self { pause, ..self }
    }

    /// The recognizer's text so far.
    pub fn text(&mut self, now: Instant, text: &str) {
        let text = text.trim();
        if text != self.text {
            self.text = text.to_string();
            if !text.is_empty() {
                self.first.get_or_insert(now);
                self.last = Some(now);
            }
        }
    }

    pub fn heard(&self) -> &str {
        &self.text
    }

    /// Whether it's over (call it every few hundred ms).
    pub fn tick(&self, now: Instant) -> Option<End> {
        match self.last {
            _ if self.first.is_some_and(|f| now.duration_since(f) >= MAX_REQUEST) => Some(self.finish()),
            Some(last) if now.duration_since(last) >= pause_after(&self.text, self.pause) => Some(self.finish()),
            None if now.duration_since(self.started) >= self.wait => Some(End::Quiet),
            _ => None,
        }
    }

    /// Stopped by hand: what was said, if anything.
    pub fn finish(&self) -> End {
        if self.text.is_empty() { End::Quiet } else { End::Said(self.text.clone()) }
    }
}

/// Ends a request recorded as audio (for OpenAI's transcription), by the microphone's level: a
/// pause after speech, or nothing within `wait`. Time is the audio's own.
#[derive(Debug)]
pub struct EnergyEndpoint {
    gate: crate::wake::detect::Gate,
    wait: f32,
    pause: f32,
    elapsed: f32,
    /// Since speech was first heard.
    talking: f32,
    speech: f32,
    quiet: f32,
}

/// Speech shorter than this (a cough, a click) doesn't count.
const MIN_SPEECH_SECS: f32 = 0.25;

impl EnergyEndpoint {
    pub fn new(wait: Duration) -> Self {
        Self { gate: Default::default(), wait: wait.as_secs_f32(), pause: END_PAUSE.as_secs_f32(), elapsed: 0.0, talking: 0.0, speech: 0.0, quiet: 0.0 }
    }

    pub fn with_pause(self, pause: Duration) -> Self {
        Self { pause: pause.as_secs_f32(), ..self }
    }

    /// A chunk of `secs` audio at level `rms`: whether it's over.
    pub fn level(&mut self, rms: f32, secs: f32) -> Option<End> {
        self.elapsed += secs;
        let loud = rms > self.gate.threshold();
        self.gate.level(rms, secs);
        if loud {
            self.speech += secs;
            self.quiet = 0.0;
        } else {
            self.quiet += secs;
            // Scattered clicks over a long wait don't add up to speech.
            if !self.spoke() && self.quiet >= 1.0 {
                self.speech = 0.0;
            }
        }
        let spoke = self.spoke();
        if spoke {
            self.talking += secs;
        }
        if self.talking >= MAX_REQUEST.as_secs_f32() || (spoke && self.quiet >= self.pause) {
            return Some(if spoke { End::Said(String::new()) } else { End::Quiet });
        }
        (!spoke && self.elapsed >= self.wait).then_some(End::Quiet)
    }

    pub fn spoke(&self) -> bool {
        self.speech >= MIN_SPEECH_SECS
    }
}

/// The follow-up window: armed when Home answered a voice request, opened once Home is done and
/// nothing is playing any more.
#[derive(Debug, Default)]
pub struct FollowUp {
    armed: bool,
    /// The user asked to end voice mode: no window for this conversation.
    closed: bool,
}

impl FollowUp {
    pub fn arm(&mut self) {
        self.armed = !self.closed;
    }

    /// Something new starts (or all is cancelled).
    pub fn disarm(&mut self) {
        *self = Self::default();
    }

    /// No window, whatever is answered from here until [`Self::disarm`].
    pub fn close(&mut self) {
        *self = Self { armed: false, closed: true };
    }

    pub fn armed(&self) -> bool {
        self.armed
    }

    /// Whether to open it now (it opens once).
    pub fn due(&mut self, home_busy: bool, audible: bool) -> bool {
        let due = self.armed && !home_busy && !audible;
        if due {
            self.armed = false;
        }
        due
    }
}

/// Who says an event aloud (a task's report, a reminder, a watcher), so it's said once: Home's
/// own reply when its conductor answers it (spoken as written, while the user listens: a
/// conversation is on or spoken updates are), else spoken updates' own sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Narration {
    HomeReply,
    Rewrite,
    Nobody,
}

pub fn narration(home_answers: bool, conversation: bool, spoken_updates: bool) -> Narration {
    match (home_answers, conversation || spoken_updates) {
        (_, false) => Narration::Nobody,
        (true, true) => Narration::HomeReply,
        (false, true) if spoken_updates => Narration::Rewrite,
        (false, true) => Narration::Nobody,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recognizer_expects_winfer_s_words() {
        let terms = context_terms("Hey Jarvis", &["winfer".into(), "Kundenportal".into(), " ".into()]);
        for t in ["Hey Jarvis", "Jarvis", "worktree", "Task 1", "Task 10", "Gemini Neon", "Kundenportal", "Codex"] {
            assert!(terms.iter().any(|x| x == t), "{t}");
        }
        assert_eq!(terms.iter().filter(|t| t.eq_ignore_ascii_case("winfer")).count(), 1, "no duplicates");
        assert!(terms.len() <= 80 && terms.len() >= 40);
        let many: Vec<String> = (0..200).map(|n| format!("ws{n}")).collect();
        assert_eq!(context_terms("", &many).len(), 80);
    }

    #[test]
    fn a_pause_after_speech_ends_the_request() {
        let t0 = Instant::now();
        let mut e = TextEndpoint::new(t0, WAIT_SPEECH);
        assert_eq!(e.tick(t0 + Duration::from_secs(3)), None, "still waiting for speech");
        e.text(t0 + Duration::from_secs(3), "welche Agenten");
        e.text(t0 + Duration::from_millis(3800), "welche Agenten laufen gerade");
        assert_eq!(e.tick(t0 + Duration::from_millis(6200)), None, "a pause to think");
        assert_eq!(e.tick(t0 + Duration::from_millis(6400)), Some(End::Said("welche Agenten laufen gerade".into())));
    }

    #[test]
    fn the_pause_is_set_and_shorter_for_stop() {
        assert_eq!(end_pause(None), END_PAUSE);
        assert_eq!(end_pause(Some(4.0)), Duration::from_secs(4));
        assert_eq!(end_pause(Some(-1.0)), Duration::from_secs(1));
        assert_eq!(pause_after("stop", END_PAUSE), STOP_PAUSE);
        for said in ["stop the build", "okay", "ok"] {
            assert_eq!(pause_after(said, END_PAUSE), END_PAUSE, "{said}");
        }
        let t0 = Instant::now();
        let mut e = TextEndpoint::new(t0, WAIT_SPEECH).with_pause(Duration::from_secs(4));
        e.text(t0, "ergänze in winfer");
        assert_eq!(e.tick(t0 + Duration::from_millis(3900)), None);
        assert!(e.tick(t0 + Duration::from_secs(4)).is_some());
        let mut e = TextEndpoint::new(t0, WAIT_SPEECH);
        e.text(t0, "Stopp!");
        assert!(e.tick(t0 + STOP_PAUSE).is_some());
    }

    #[test]
    fn nothing_said_closes_quietly() {
        let t0 = Instant::now();
        let e = TextEndpoint::new(t0, FOLLOW_UP);
        assert_eq!(e.tick(t0 + Duration::from_secs(44)), None, "the follow-up window stays open");
        assert_eq!(e.tick(t0 + FOLLOW_UP), Some(End::Quiet));
        assert_eq!(e.finish(), End::Quiet);
        // A long request is cut off.
        let mut e = TextEndpoint::new(t0, WAIT_SPEECH);
        for s in 5..70 {
            e.text(t0 + Duration::from_secs(s), &"word ".repeat(s as usize + 1));
        }
        assert!(matches!(e.tick(t0 + Duration::from_secs(5) + MAX_REQUEST), Some(End::Said(_))));
    }

    #[test]
    fn audio_ends_on_a_pause_or_stays_quiet() {
        let mut e = EnergyEndpoint::new(WAIT_SPEECH);
        let run = |e: &mut EnergyEndpoint, n: usize, rms: f32| (0..n).find_map(|_| e.level(rms, 0.1));
        assert_eq!(run(&mut e, 10, 0.002), None);
        assert_eq!(run(&mut e, 10, 0.1), None);
        assert!(e.spoke());
        assert_eq!(run(&mut e, 20, 0.002), None, "a pause to think");
        assert_eq!(run(&mut e, 10, 0.002), Some(End::Said(String::new())));
        let mut e = EnergyEndpoint::new(FOLLOW_UP);
        assert_eq!(run(&mut e, 440, 0.002), None);
        assert_eq!(run(&mut e, 20, 0.002), Some(End::Quiet));
        // Clicks far apart stay clicks.
        let mut e = EnergyEndpoint::new(FOLLOW_UP);
        for _ in 0..5 {
            assert_eq!(e.level(0.2, 0.1), None);
            assert_eq!(run(&mut e, 20, 0.002), None);
        }
        assert!(!e.spoke());
        // A click isn't speech.
        let mut e = EnergyEndpoint::new(Duration::from_secs(3));
        run(&mut e, 10, 0.002);
        assert_eq!(e.level(0.2, 0.1), None);
        assert_eq!(run(&mut e, 40, 0.002), Some(End::Quiet));
    }

    #[test]
    fn an_event_is_narrated_once() {
        // Home answers it: its reply is said, never a rewrite on top.
        assert_eq!(narration(true, false, true), Narration::HomeReply);
        assert_eq!(narration(true, true, false), Narration::HomeReply);
        // Nobody answers it: spoken updates say it themselves.
        assert_eq!(narration(false, false, true), Narration::Rewrite);
        // Nobody listens.
        assert_eq!(narration(true, false, false), Narration::Nobody);
        assert_eq!(narration(false, true, false), Narration::Nobody);
    }

    #[test]
    fn no_follow_up_once_the_user_ended_voice_mode() {
        let mut f = FollowUp::default();
        f.arm();
        f.close();
        assert!(!f.due(false, false));
        // The goodbye's turn ends after the tool call.
        f.arm();
        assert!(!f.armed() && !f.due(false, false));
        // The next conversation has its window again.
        f.disarm();
        f.arm();
        assert!(f.due(false, false));
    }

    #[test]
    fn the_follow_up_opens_once_home_and_the_voice_are_done() {
        let mut f = FollowUp::default();
        assert!(!f.due(false, false));
        f.arm();
        assert!(!f.due(true, false), "Home still thinks");
        assert!(!f.due(false, true), "Jarvis still speaks");
        assert!(f.due(false, false));
        assert!(!f.due(false, false), "once");
        f.arm();
        f.disarm();
        assert!(!f.due(false, false));
    }
}
