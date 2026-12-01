//! Listening (plan 2.6): the three modes and their spoken commands, the settings, and what
//! becomes of an utterance heard while listening continuously (answer it, only offer it in the
//! bubble, show it in the shadow run, or forget it), including the "not you" correction. Pure:
//! the microphone is `crate::wake`, the app side `ui/listen_ui.rs`.
//!
//! Privacy: only [`Heard::Answer`] (or the user's click on an offer) hands text on. Everything
//! else stays in memory briefly or is dropped, and corrections keep signal values only.

pub mod addressee;
pub mod calls;
pub mod gate;

use crate::voice::ears;
use crate::wake::Utterance;
use crate::wake::detect::{dismissal, words};
use addressee::{Moment, OFFER, Signals};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The settings group's name in the app state.
pub const GROUP: &str = "listen";
pub const SHADOW_DAYS: u32 = 3;
pub const SHADOW_CHOICES: [u32; 5] = [0, 1, 3, 7, 14];
/// This many corrections within [`CORRECTION_WINDOW`] and Jarvis only offers for the session.
const SESSION_CORRECTIONS: usize = 3;
const CORRECTION_WINDOW: Duration = Duration::from_secs(10 * 60);
/// Each correction of the last two weeks raises the threshold a little, up to a limit.
const NUDGE: f32 = 0.02;
const MAX_NUDGE: f32 = 0.10;
const NUDGE_SECS: u64 = 14 * 24 * 3600;
const KEPT_CORRECTIONS: usize = 50;
/// A nudged threshold never passes this: addressing him by name still answers.
const MAX_THRESHOLD: f32 = 0.95;
/// How long an offer waits for a click.
pub const OFFER_FOR: Duration = Duration::from_secs(30);
/// How long after an exchange it can still be taken back.
pub const CORRECT_FOR: Duration = Duration::from_secs(60);
/// A shorter quiet between utterances is people taking turns.
const QUICK_GAP: f32 = 1.5;
const RECENT: Duration = Duration::from_secs(45);
const RECENT_MANY: usize = 3;
/// Below this share of the user's usual level, a voice is far away.
const QUIET_SHARE: f32 = 0.35;
const QUIET_FLOOR: f32 = 0.008;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Only the shortcut, the wave button and the bubble.
    #[default]
    Push,
    Wake,
    Continuous,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Push, Mode::Wake, Mode::Continuous];

    pub fn id(self) -> &'static str {
        match self {
            Mode::Push => "push",
            Mode::Wake => "wake",
            Mode::Continuous => "continuous",
        }
    }

    pub fn of(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Push => "Push to talk",
            Mode::Wake => "Wake phrase",
            Mode::Continuous => "Continuous",
        }
    }

    /// The next one, for the shortcut.
    pub fn next(self) -> Self {
        match self {
            Mode::Push => Mode::Wake,
            Mode::Wake => Mode::Continuous,
            Mode::Continuous => Mode::Push,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sensitivity {
    Careful,
    #[default]
    Normal,
    Open,
}

impl Sensitivity {
    pub const ALL: [Sensitivity; 3] = [Sensitivity::Careful, Sensitivity::Normal, Sensitivity::Open];

    pub fn id(self) -> &'static str {
        match self {
            Sensitivity::Careful => "careful",
            Sensitivity::Normal => "normal",
            Sensitivity::Open => "open",
        }
    }

    pub fn of(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Sensitivity::Careful => "Reserved (0.92)",
            Sensitivity::Normal => "Normal (0.85)",
            Sensitivity::Open => "Open (0.75)",
        }
    }

    pub fn threshold(self) -> f32 {
        match self {
            Sensitivity::Careful => 0.92,
            Sensitivity::Normal => 0.85,
            Sensitivity::Open => 0.75,
        }
    }
}

/// A "not you": when, the score and what it was made of. Never the words.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Correction {
    pub at: u64,
    pub score: f32,
    pub signals: Signals,
}

/// The persisted settings, in the app state's `ui.listen`.
#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    /// `None`: never chosen (the old wake phrase switch decides).
    pub mode: Option<Mode>,
    pub sensitivity: Sensitivity,
    pub shadow_days: u32,
    /// Until when (unix seconds) continuous listening runs in the shadow; `None`: never enabled.
    pub shadow_until: Option<u64>,
    pub corrections: Vec<Correction>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self { mode: None, sensitivity: Sensitivity::Normal, shadow_days: SHADOW_DAYS, shadow_until: None, corrections: Vec::new() }
    }
}

impl Prefs {
    pub fn read(group: Option<&Value>) -> Self {
        let Some(v) = group else { return Self::default() };
        Self {
            mode: v["mode"].as_str().and_then(Mode::of),
            sensitivity: v["sensitivity"].as_str().and_then(Sensitivity::of).unwrap_or_default(),
            shadow_days: v["shadowDays"].as_u64().map_or(SHADOW_DAYS, |d| d.min(60) as u32),
            shadow_until: v["shadowUntil"].as_u64(),
            corrections: v["corrections"].as_array().map(|l| l.iter().filter_map(|c| serde_json::from_value(c.clone()).ok()).collect()).unwrap_or_default(),
        }
    }

    pub fn write(&self) -> Value {
        serde_json::json!({
            "mode": self.mode.map(Mode::id),
            "sensitivity": self.sensitivity.id(),
            "shadowDays": self.shadow_days,
            "shadowUntil": self.shadow_until,
            "corrections": self.corrections,
        })
    }

    /// The mode in effect. `wake_switch`: Settings' older "listen for the wake phrase";
    /// `supported`: whether this system can listen on its own at all.
    pub fn mode(&self, wake_switch: bool, supported: bool) -> Mode {
        if !supported {
            return Mode::Push;
        }
        self.mode.unwrap_or(if wake_switch { Mode::Wake } else { Mode::Push })
    }

    /// Chooses `mode`; the first time it's continuous, the shadow run starts.
    pub fn choose(&mut self, mode: Mode, now: u64) {
        self.mode = Some(mode);
        if mode == Mode::Continuous && self.shadow_until.is_none() {
            self.shadow_until = Some(now + u64::from(self.shadow_days) * 24 * 3600);
        }
    }

    pub fn shadowing(&self, now: u64) -> bool {
        self.shadow_until.is_some_and(|until| now < until)
    }

    /// What it takes to answer: the setting, raised by recent corrections.
    pub fn threshold(&self, now: u64) -> f32 {
        let recent = self.corrections.iter().filter(|c| now.saturating_sub(c.at) < NUDGE_SECS).count();
        let base = self.sensitivity.threshold();
        (base + (recent as f32 * NUDGE).min(MAX_NUDGE)).min(MAX_THRESHOLD.max(base))
    }

    pub fn correct(&mut self, c: Correction) {
        self.corrections.push(c);
        let over = self.corrections.len().saturating_sub(KEPT_CORRECTIONS);
        self.corrections.drain(..over);
    }
}

/// A spoken command about listening itself; handled here, never sent to Home.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Switch(Mode),
    NotYou,
    /// "Schau nicht hin": taken from anyone heard, as pausing only ever shows less.
    Unwatch(winfer_core::observe::PauseFor),
}

/// `text` as a command, if that's all it says (the name and a "please" around it don't count).
pub fn command(text: &str, phrase: &str) -> Option<Command> {
    const CONTINUOUS: &[&str] = &["hör dauerhaft zu", "höre dauerhaft zu", "hör mir dauerhaft zu", "hör ab jetzt dauerhaft zu", "hör immer zu", "dauerhaft zuhören", "listen continuously", "start listening continuously", "keep listening", "listen all the time", "always listen"];
    const WAKE: &[&str] = &["nur noch auf zuruf", "nur auf zuruf", "hör nur noch auf zuruf", "hör nur auf zuruf", "hör nicht mehr dauerhaft zu", "only when i call you", "only listen when i call you", "only listen for the wake word", "only listen for the wake phrase", "wake word only", "stop listening continuously"];
    const PUSH: &[&str] = &["nur noch auf knopfdruck", "hör nur noch auf knopfdruck", "push to talk only", "only push to talk", "switch to push to talk"];
    const NOT_YOU: &[&str] = &["nicht du", "nein nicht du", "dich nicht", "ich hab nicht dich gemeint", "ich habe nicht dich gemeint", "ich meinte nicht dich", "dich hab ich nicht gemeint", "dich habe ich nicht gemeint", "ich rede nicht mit dir", "ich hab nicht mit dir geredet", "not you", "no not you", "i wasn't talking to you", "i was not talking to you", "i'm not talking to you", "i didn't mean you", "not talking to you"];
    let norm = |s: &str| words(s).into_iter().map(|w| w.0).collect::<Vec<_>>().join(" ");
    let name = addressee::name_of(phrase);
    let said = norm(text);
    let said: Vec<&str> = said.split(' ').filter(|w| !crate::wake::detect::sounds_like(w, &name) && !["bitte", "please", "hey", "okay", "ok"].contains(w)).collect();
    let said = said.join(" ");
    let one = |list: &[&str]| list.iter().any(|c| norm(c) == said);
    [(CONTINUOUS, Command::Switch(Mode::Continuous)), (WAKE, Command::Switch(Mode::Wake)), (PUSH, Command::Switch(Mode::Push)), (NOT_YOU, Command::NotYou)].into_iter().find(|(list, _)| one(list)).map(|(_, c)| c)
}

/// What a request may do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Authority {
    /// The user addressed Jarvis.
    #[default]
    Full,
    /// Taken as meant for him without his name and outside the follow-up window: answer and read
    /// only ([`gate`]).
    AnswerOnly,
}

impl Authority {
    pub fn of(s: &Signals) -> Self {
        if s.named || s.follow_up { Authority::Full } else { Authority::AnswerOnly }
    }
}

/// Something heard that's only shown: a click sends it.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub text: String,
    pub score: f32,
    pub signals: Signals,
    /// The shadow run: it would have been answered.
    pub shadow: bool,
    pub at: Instant,
}

/// What to do about an utterance.
#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    /// Not for Jarvis: gone.
    Nothing,
    Command(Command),
    /// "Jarvis, stopp" / "danke": stop speaking; nothing to send.
    Stop,
    /// Only his name: he listens for what follows.
    Attention,
    /// To Home.
    Answer { text: String, score: f32, signals: Signals },
    /// Kept in [`Session::offer`].
    Offered,
}

/// The surroundings of an utterance, from the app.
pub struct Context<'a> {
    pub now: Instant,
    /// Unix seconds.
    pub clock: u64,
    pub phrase: &'a str,
    pub terms: &'a [String],
    pub said_by_jarvis: &'a str,
    /// An addressed (`Authority::Full`) voice turn is actively running (thinking, running tools,
    /// or speaking its answer): the user can steer mid-turn without repeating the wake phrase.
    /// Never true for an overheard (`Authority::AnswerOnly`) turn.
    pub active_turn: bool,
}

/// What the running app remembers while listening; nothing of it is saved.
#[derive(Debug, Default)]
pub struct Session {
    follow: Option<(Instant, Instant)>,
    /// When utterances that weren't for Jarvis ended.
    others: VecDeque<Instant>,
    /// The level of the user's voice when he addresses Jarvis.
    voice: Option<f32>,
    corrected: Vec<Instant>,
    /// Too many corrections: only offers, until winfer restarts.
    pub offer_only: bool,
    pub offer: Option<Offer>,
}

impl Session {
    /// The follow-up window opens: Jarvis answered, asked, or was called.
    pub fn follow(&mut self, now: Instant) {
        self.follow = Some((now, now + ears::FOLLOW_UP));
    }

    pub fn end_follow(&mut self) {
        self.follow = None;
    }

    pub fn following(&self, at: Instant) -> bool {
        self.follow.is_some_and(|(from, until)| at >= from && at < until)
    }

    pub fn hear(&mut self, u: &Utterance, prefs: &Prefs, c: &Context) -> Heard {
        if let Some(cmd) = command(&u.text, c.phrase) {
            return Heard::Command(cmd);
        }
        // Not over playback: it could be Jarvis's own voice.
        if !u.playback
            && let Some(winfer_core::observe::Command::Pause(how)) = winfer_core::observe::command::command(&addressee::without_name(&u.text, c.phrase))
        {
            return Heard::Command(Command::Unwatch(how));
        }
        let began = c.now.checked_sub(Duration::from_secs_f32(u.elapsed.clamp(0.0, 120.0))).unwrap_or(c.now);
        let follow_up = self.following(began) || c.active_turn;
        while self.others.front().is_some_and(|t| c.now.duration_since(*t) > RECENT) {
            self.others.pop_front();
        }
        let quiet = u.rms < self.voice.map_or(QUIET_FLOOR, |v| (v * QUIET_SHARE).max(QUIET_FLOOR));
        let quick = u.gap.is_some_and(|g| g < QUICK_GAP) && !self.others.is_empty();
        let moment = Moment { follow_up, playback: u.playback, quiet, turn_taking: quick || self.others.len() >= RECENT_MANY, said_by_jarvis: c.said_by_jarvis, phrase: c.phrase, terms: c.terms };
        let signals = addressee::signals(&u.text, &moment);
        let score = addressee::score_of(&signals);
        let rest = addressee::without_name(&u.text, c.phrase);
        // Stopping needs no score: nothing leaves the machine for it. Over playback it takes the
        // name or a clearly louder voice (then `playback` is false), not just any "stop".
        if !signals.echo && (signals.named || (follow_up && !u.playback)) && !rest.is_empty() && dismissal(&rest) {
            self.end_follow();
            return Heard::Stop;
        }
        let threshold = prefs.threshold(c.clock);
        let exact_wake_phrase = crate::wake::detect::Phrase::new(c.phrase).after(&u.text).is_some();
        if signals.named && rest.is_empty() && !signals.echo && (!u.playback || exact_wake_phrase) {
            self.follow(c.now);
            return Heard::Attention;
        }
        let shadow = !c.active_turn && prefs.shadowing(c.clock);
        let would = score >= threshold;
        if would && !shadow && !self.offer_only {
            if signals.named {
                self.voice = Some(self.voice.map_or(u.rms, |v| v * 0.7 + u.rms * 0.3));
            }
            self.offer = None;
            self.end_follow();
            return Heard::Answer { text: u.text.clone(), score, signals };
        }
        // Jarvis's own voice (echo/playback) isn't other people talking in the room.
        if score < OFFER && !signals.echo && !u.playback {
            self.others.push_back(c.now);
        }
        // The shadow run shows only what it would have answered.
        if if shadow { would } else { score >= OFFER } {
            self.offer = Some(Offer { text: u.text.clone(), score, signals, shadow: shadow && would, at: c.now });
            return Heard::Offered;
        }
        Heard::Nothing
    }

    /// Drops an offer nobody clicked; whether there was one.
    pub fn expire(&mut self, now: Instant) -> bool {
        let old = self.offer.as_ref().is_some_and(|o| now.duration_since(o.at) >= OFFER_FOR);
        if old {
            self.offer = None;
        }
        old
    }

    /// A "not you" counted; true when it was the one that makes Jarvis only offer from now on.
    pub fn corrected(&mut self, now: Instant) -> bool {
        self.end_follow();
        self.corrected.retain(|t| now.duration_since(*t) < CORRECTION_WINDOW);
        self.corrected.push(now);
        let enough = !self.offer_only && self.corrected.len() >= SESSION_CORRECTIONS;
        self.offer_only |= enough;
        enough
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 3600;

    fn heard(s: &mut Session, prefs: &Prefs, now: Instant, text: &str) -> Heard {
        let u = Utterance { text: text.into(), elapsed: 2.0, rms: 0.05, playback: false, gap: Some(10.0) };
        let terms = ears::context_terms("Hey Jarvis", &[]);
        s.hear(&u, prefs, &Context { now, clock: 1000 * DAY, phrase: "Hey Jarvis", terms: &terms, said_by_jarvis: "", active_turn: false })
    }

    fn live() -> Prefs {
        Prefs { mode: Some(Mode::Continuous), shadow_until: Some(0), ..Default::default() }
    }

    #[test]
    fn the_mode_is_kept_and_older_settings_still_count() {
        assert_eq!(Prefs::read(None).mode(false, true), Mode::Push);
        assert_eq!(Prefs::read(None).mode(true, true), Mode::Wake);
        let mut p = Prefs::default();
        p.choose(Mode::Continuous, 500);
        p.sensitivity = Sensitivity::Open;
        p.correct(Correction { at: 500, score: 0.9, signals: Signals { request: true, ..Default::default() } });
        let back = Prefs::read(Some(&p.write()));
        assert_eq!(back, p);
        assert_eq!(back.mode(true, true), Mode::Continuous);
        assert_eq!(back.mode(true, false), Mode::Push, "nothing listens where it can't");
        assert_eq!(Prefs::read(Some(&serde_json::json!("nonsense"))), Prefs::default());
        assert_eq!(Mode::Continuous.next().next().next(), Mode::Continuous);
    }

    #[test]
    fn the_shadow_run_starts_once() {
        let mut p = Prefs::default();
        p.choose(Mode::Continuous, 100);
        assert_eq!(p.shadow_until, Some(100 + 3 * DAY));
        assert!(p.shadowing(100 + 3 * DAY - 1) && !p.shadowing(100 + 3 * DAY));
        p.choose(Mode::Wake, 200);
        p.choose(Mode::Continuous, 10 * DAY);
        assert_eq!(p.shadow_until, Some(100 + 3 * DAY), "switching back doesn't start another");
        let mut none = Prefs { shadow_days: 0, ..Default::default() };
        none.choose(Mode::Continuous, 100);
        assert!(!none.shadowing(100));
    }

    #[test]
    fn the_threshold_follows_the_setting_and_the_corrections() {
        let mut p = Prefs::default();
        let c = |at| Correction { at, score: 0.9, signals: Signals::default() };
        assert_eq!(p.threshold(0), 0.85);
        p.correct(c(0));
        assert!((p.threshold(1) - 0.87).abs() < 1e-6);
        assert_eq!(p.threshold(20 * DAY), 0.85, "old ones fade");
        (0..80).for_each(|_| p.correct(c(0)));
        assert_eq!(p.corrections.len(), KEPT_CORRECTIONS);
        assert!((p.threshold(1) - 0.95).abs() < 1e-6);
        p.sensitivity = Sensitivity::Careful;
        assert!(p.threshold(1) <= 0.951);
        let saved = p.write().to_string();
        assert!(!saved.contains("text"), "signal values only");
    }

    #[test]
    fn commands_are_whole_utterances_in_both_languages() {
        let c = |t| command(t, "Hey Jarvis");
        for t in ["hör dauerhaft zu", "Jarvis, hör dauerhaft zu.", "listen continuously please"] {
            assert_eq!(c(t), Some(Command::Switch(Mode::Continuous)), "{t}");
        }
        for t in ["Nur noch auf Zuruf!", "Hey Jarvis nur noch auf zuruf", "only when I call you"] {
            assert_eq!(c(t), Some(Command::Switch(Mode::Wake)), "{t}");
        }
        assert_eq!(c("push to talk only"), Some(Command::Switch(Mode::Push)));
        for t in ["nicht du", "Ich hab nicht dich gemeint.", "not you", "I wasn't talking to you, Jarvis"] {
            assert_eq!(c(t), Some(Command::NotYou), "{t}");
        }
        for t in ["nicht du schon wieder", "ich glaube er soll dauerhaft zu bleiben", "is that not you in the photo", "", "Jarvis"] {
            assert_eq!(c(t), None, "{t}");
        }
    }

    #[test]
    fn only_what_is_meant_for_jarvis_is_answered() {
        let now = Instant::now();
        let (mut s, p) = (Session::default(), live());
        let named = heard(&mut s, &p, now, "Jarvis, welche Agents laufen?");
        assert!(matches!(&named, Heard::Answer { signals, .. } if Authority::of(signals) == Authority::Full), "{named:?}");
        assert_eq!(heard(&mut s, &p, now, "Er hat gesagt, er kommt morgen."), Heard::Nothing);
        assert!(s.offer.is_none());
        assert_eq!(heard(&mut s, &p, now, "Zeig mir den Diff"), Heard::Offered);
        assert!(!s.offer.as_ref().unwrap().shadow);
        assert!(!s.expire(now + OFFER_FOR - Duration::from_secs(1)));
        assert!(s.expire(now + OFFER_FOR) && s.offer.is_none());
    }

    #[test]
    fn without_name_or_follow_up_it_may_only_answer() {
        let now = Instant::now();
        let (mut s, p) = (Session::default(), live());
        let a = heard(&mut s, &p, now, "Kannst du mir sagen, ob die Tests der Agents durchlaufen?");
        assert!(matches!(&a, Heard::Answer { signals, .. } if Authority::of(signals) == Authority::AnswerOnly), "{a:?}");
        s.follow(now - Duration::from_secs(10));
        let a = heard(&mut s, &p, now, "ja mach das");
        assert!(matches!(&a, Heard::Answer { signals, .. } if Authority::of(signals) == Authority::Full), "{a:?}");
        // The window is used up, and it closes by itself.
        assert!(!s.following(now));
        s.follow(now);
        assert!(!s.following(now + ears::FOLLOW_UP));
    }

    #[test]
    fn name_alone_listens_and_stop_stops() {
        let now = Instant::now();
        let (mut s, p) = (Session::default(), live());
        assert_eq!(heard(&mut s, &p, now, "Jarvis?"), Heard::Attention);
        assert!(s.following(now + Duration::from_secs(1)));
        assert_eq!(heard(&mut s, &p, now + Duration::from_secs(5), "stopp"), Heard::Stop);
        assert_eq!(heard(&mut s, &p, now, "Jarvis, stop"), Heard::Stop);
        assert_eq!(heard(&mut s, &p, now, "stop"), Heard::Nothing);
    }

    #[test]
    fn bare_wake_phrase_variations_reliably_return_attention() {
        let now = Instant::now();
        let p = live();
        let terms = ears::context_terms("Hey Jarvis", &[]);
        for phrase in ["Hey Jarvis", "Hey, Jarvis.", "Hey Jarvis?", "Hey Jarvis!", "Heh Jarvis", "Ey Jarvis", "Moin Jarvis", "Servus Jarvis", "Jarvis", "Jarvis."] {
            let mut s = Session::default();
            assert_eq!(heard(&mut s, &p, now, phrase), Heard::Attention, "{phrase:?}");
            assert!(s.following(now + Duration::from_secs(1)), "{phrase:?}");
        }
        // Custom multi-word wake phrase strips its own prefix words too.
        let mut s = Session::default();
        let u = Utterance { text: "Good morning, Jarvis!".into(), elapsed: 1.0, rms: 0.05, playback: false, gap: Some(5.0) };
        let ctx = Context { now, clock: 1000 * DAY, phrase: "Good morning Jarvis", terms: &terms, said_by_jarvis: "", active_turn: false };
        assert_eq!(s.hear(&u, &p, &ctx), Heard::Attention);

        // Full wake phrase ("Hey Jarvis") over playback still wakes attention, while bare "Jarvis"
        // alone over playback stays gated.
        let mut s = Session::default();
        let over_full = Utterance { text: "Hey Jarvis.".into(), elapsed: 0.7, rms: 0.03, playback: true, gap: Some(2.0) };
        let ctx = Context { now, clock: 1000 * DAY, phrase: "Hey Jarvis", terms: &terms, said_by_jarvis: "", active_turn: false };
        assert_eq!(s.hear(&over_full, &p, &ctx), Heard::Attention);
        let over_bare = Utterance { text: "Jarvis".into(), elapsed: 0.5, rms: 0.03, playback: true, gap: Some(2.0) };
        assert_ne!(s.hear(&over_bare, &p, &ctx), Heard::Attention);
    }

    #[test]
    fn the_shadow_run_only_shows_what_it_would_have_answered() {
        let now = Instant::now();
        let mut s = Session::default();
        let mut p = Prefs::default();
        p.choose(Mode::Continuous, 1000 * DAY);
        assert_eq!(heard(&mut s, &p, now, "Jarvis, welche Agents laufen?"), Heard::Offered);
        assert!(s.offer.take().unwrap().shadow);
        assert_eq!(heard(&mut s, &p, now, "Zeig mir den Diff"), Heard::Nothing);
        assert!(s.offer.is_none());
    }

    #[test]
    fn three_corrections_in_ten_minutes_make_it_only_offer() {
        let t0 = Instant::now();
        let mut s = Session::default();
        let min = |m: u64| t0 + Duration::from_secs(60 * m);
        assert!(!s.corrected(min(0)));
        assert!(!s.corrected(min(11)));
        assert!(!s.corrected(min(15)));
        assert!(s.corrected(min(20)), "three within ten minutes");
        assert!(s.offer_only && !s.corrected(min(21)), "the hint comes once");
        assert_eq!(heard(&mut s, &live(), min(22), "Jarvis, welche Agents laufen?"), Heard::Offered);
    }

    #[test]
    fn a_quiet_far_voice_and_quick_turns_count_against() {
        let now = Instant::now();
        let (mut s, p) = (Session::default(), live());
        heard(&mut s, &p, now, "Jarvis, welche Agents laufen?");
        let u = Utterance { text: "Jarvis, öffne den Browser".into(), elapsed: 1.0, rms: 0.01, playback: false, gap: Some(10.0) };
        let ctx = Context { now, clock: 1000 * DAY, phrase: "Hey Jarvis", terms: &[], said_by_jarvis: "", active_turn: false };
        assert_eq!(s.hear(&u, &p, &ctx), Heard::Offered);
        heard(&mut s, &p, now, "Wie war dein Wochenende?");
        let u = Utterance { text: "Zeig mir den Diff".into(), elapsed: 1.0, rms: 0.05, playback: false, gap: Some(0.4) };
        assert_eq!(s.hear(&u, &p, &ctx), Heard::Nothing);
    }

    #[test]
    fn mid_turn_continuous_steer_without_repeating_wake_phrase() {
        let now = Instant::now();
        let (mut s, p) = (Session::default(), live());
        let terms = ears::context_terms("Hey Jarvis", &[]);
        // 1. User initiates an addressed turn.
        let first = heard(&mut s, &p, now, "Hey Jarvis, show me a simulation of a black hole");
        assert!(matches!(&first, Heard::Answer { signals, .. } if Authority::of(signals) == Authority::Full), "{first:?}");
        // Session's own follow-up window is closed after Answer, but the addressed turn is actively running.
        assert!(!s.following(now));

        // 2. Mid-turn steer without repeating "Hey Jarvis" succeeds with Full authority.
        let active_ctx = Context {
            now: now + Duration::from_secs(3),
            clock: 1000 * DAY,
            phrase: "Hey Jarvis",
            terms: &terms,
            said_by_jarvis: "Your black hole simulation is loading right now.",
            active_turn: true,
        };
        let steer1 = Utterance { text: "Oh, and could you tell me what's next on my calendar?".into(), elapsed: 2.0, rms: 0.05, playback: false, gap: Some(3.0) };
        let h1 = s.hear(&steer1, &p, &active_ctx);
        assert!(matches!(&h1, Heard::Answer { signals, .. } if Authority::of(signals) == Authority::Full), "{h1:?}");

        // 3. Even without "could you" or "?", "Oh, and tell me..." is recognized as a full-authority steer (even at Careful sensitivity).
        let careful = Prefs { sensitivity: Sensitivity::Careful, ..live() };
        let steer2 = Utterance { text: "Oh, and tell me what's next on my calendar".into(), elapsed: 2.0, rms: 0.05, playback: false, gap: Some(2.0) };
        let h2 = s.hear(&steer2, &careful, &active_ctx);
        assert!(matches!(&h2, Heard::Answer { signals, .. } if Authority::of(signals) == Authority::Full), "{h2:?}");

        // 4. Jarvis's own voice coming back during the active turn is still filtered out as echo.
        let echo = Utterance { text: "Your black hole simulation is loading right now".into(), elapsed: 2.0, rms: 0.05, playback: false, gap: Some(1.0) };
        assert_eq!(s.hear(&echo, &p, &active_ctx), Heard::Nothing);

        // 5. Dismissal mid-turn stops when not soft playback; soft playback "okay" does not falsely stop.
        let stop = Utterance { text: "stopp".into(), elapsed: 0.6, rms: 0.05, playback: false, gap: Some(1.0) };
        assert_eq!(s.hear(&stop, &p, &active_ctx), Heard::Stop);
        let soft_ok = Utterance { text: "okay".into(), elapsed: 0.5, rms: 0.03, playback: true, gap: Some(1.0) };
        assert_ne!(s.hear(&soft_ok, &p, &active_ctx), Heard::Stop);

        // 6. Without active_turn (e.g. an overheard AnswerOnly turn or idle), the same phrase does NOT gain Full authority.
        let idle_ctx = Context { active_turn: false, ..active_ctx };
        assert!(!matches!(s.hear(&steer1, &p, &idle_ctx), Heard::Answer { signals, .. } if Authority::of(&signals) == Authority::Full));

        // 7. Even during a continuous shadow run, an already-active addressed turn accepts mid-turn steers.
        let mut shadow_prefs = Prefs::default();
        shadow_prefs.choose(Mode::Continuous, 1000 * DAY);
        assert!(shadow_prefs.shadowing(1000 * DAY));
        let hs = s.hear(&steer1, &shadow_prefs, &active_ctx);
        assert!(matches!(&hs, Heard::Answer { signals, .. } if Authority::of(signals) == Authority::Full), "{hs:?}");
    }
}
