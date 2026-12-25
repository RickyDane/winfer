//! When winfer speaks up on its own (docs/plans/jarvis-desktop.md, 2.7): how urgent each kind of
//! message is, when it stays quiet, how often it may speak, and what the user muted. Pure logic;
//! the system's side (microphone, camera, Focus…) comes in through [`Environment`].

pub mod calendar;
pub mod ci;

use std::collections::VecDeque;

use serde_json::{Map, Value, json};

use crate::code::home_event::{self, EventKind};
use crate::reminders;

/// How urgent a proactive message is, least first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Only in the history.
    Still,
    /// The bubble pulses and shows it; never spoken.
    Info,
    /// Spoken, unless it's quiet.
    Wichtig,
    /// Spoken; when it's quiet, a sound cue only.
    Kritisch,
}

impl Level {
    pub const ALL: [Level; 4] = [Level::Kritisch, Level::Wichtig, Level::Info, Level::Still];

    pub fn key(self) -> &'static str {
        match self {
            Level::Still => "still",
            Level::Info => "info",
            Level::Wichtig => "wichtig",
            Level::Kritisch => "kritisch",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.key() == key)
    }
}

/// What a proactive message is about; each has its own level and can be muted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    AgentFinished,
    AgentNeedsYou,
    AgentFailed,
    TaskReady,
    TaskMerged,
    TaskNeedsYou,
    TaskFailed,
    TaskReport,
    Reminder,
    /// A watcher Home started.
    Watcher,
    /// A watcher of an agent's own.
    AgentWatcher,
    CiFailed,
    CiPassed,
    Calendar,
    /// A Microsoft Teams message.
    Teams,
}

impl Source {
    pub const ALL: [Source; 15] = [
        Source::AgentFinished,
        Source::AgentNeedsYou,
        Source::AgentFailed,
        Source::TaskReady,
        Source::TaskMerged,
        Source::TaskNeedsYou,
        Source::TaskFailed,
        Source::TaskReport,
        Source::Reminder,
        Source::Watcher,
        Source::AgentWatcher,
        Source::CiFailed,
        Source::CiPassed,
        Source::Calendar,
        Source::Teams,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Source::AgentFinished => "agentFinished",
            Source::AgentNeedsYou => "agentNeedsYou",
            Source::AgentFailed => "agentFailed",
            Source::TaskReady => "taskReady",
            Source::TaskMerged => "taskMerged",
            Source::TaskNeedsYou => "taskNeedsYou",
            Source::TaskFailed => "taskFailed",
            Source::TaskReport => "taskReport",
            Source::Reminder => "reminder",
            Source::Watcher => "watcher",
            Source::AgentWatcher => "agentWatcher",
            Source::CiFailed => "ciFailed",
            Source::CiPassed => "ciPassed",
            Source::Calendar => "calendar",
            Source::Teams => "teams",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Source::AgentFinished => "Agent finished",
            Source::AgentNeedsYou => "Agent needs you",
            Source::AgentFailed => "Agent failed",
            Source::TaskReady => "Task ready",
            Source::TaskMerged => "Task merged",
            Source::TaskNeedsYou => "Task needs you",
            Source::TaskFailed => "Task failed",
            Source::TaskReport => "Task reports",
            Source::Reminder => "Reminders",
            Source::Watcher => "Watchers Home started",
            Source::AgentWatcher => "Agents' own watchers",
            Source::CiFailed => "CI failed",
            Source::CiPassed => "CI passed",
            Source::Calendar => "Calendar events",
            Source::Teams => "Teams messages",
        }
    }

    pub fn default_level(self) -> Level {
        match self {
            Source::AgentWatcher | Source::CiPassed | Source::Teams => Level::Info,
            _ => Level::Wichtig,
        }
    }
}

/// What the events in a message Home's orchestrator got are about; empty for anything else.
pub fn sources_of_message(text: &str) -> Vec<Source> {
    let events = home_event::parse_message(text.trim_start()).unwrap_or_default();
    events
        .iter()
        .filter_map(|e| {
            if reminders::is_reminder_event(e.raw.lines().next().unwrap_or_default()) {
                return Some(Source::Reminder);
            }
            if let Some(source) = ci::source_of_report(&e.raw) {
                return Some(source);
            }
            match e.kind {
                EventKind::Finished => Some(Source::AgentFinished),
                EventKind::NeedsInput => Some(Source::AgentNeedsYou),
                EventKind::Error | EventKind::Quota => Some(Source::AgentFailed),
                EventKind::Report => Some(Source::TaskReport),
                EventKind::BgExit => Some(Source::Watcher),
                EventKind::Opened | EventKind::Mention | EventKind::ModelMention | EventKind::Info => None,
            }
        })
        .collect()
}

/// Settings of proactive messages, as kept in the app's state (`proactive`).
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// The user's own levels, by source.
    pub levels: Vec<(Source, Level)>,
    pub muted: Vec<Source>,
    pub quiet_hours: bool,
    /// Minutes after local midnight.
    pub quiet_from: u32,
    pub quiet_to: u32,
    /// Quiet while the system's Do Not Disturb or a Focus is on.
    pub quiet_dnd: bool,
    /// Quiet in video calls, screen sharing and presentations.
    pub quiet_meetings: bool,
    /// Spoken messages per hour; 0: no limit.
    pub per_hour: u32,
    pub calendar_reminders: bool,
    /// Minutes before an event.
    pub calendar_lead: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            levels: Vec::new(),
            muted: Vec::new(),
            quiet_hours: false,
            quiet_from: 22 * 60,
            quiet_to: 7 * 60,
            quiet_dnd: true,
            quiet_meetings: true,
            per_hour: 12,
            calendar_reminders: true,
            calendar_lead: 10,
        }
    }
}

/// "22:30" → minutes after midnight.
pub fn parse_clock(text: &str) -> Option<u32> {
    let (h, m) = text.split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

pub fn clock_words(minute: u32) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

impl Settings {
    /// Anything missing or unreadable keeps its default.
    pub fn read(value: Option<&Value>) -> Self {
        let d = Self::default();
        let Some(v) = value else { return d };
        let flag = |key: &str, d: bool| v[key].as_bool().unwrap_or(d);
        let time = |key: &str, d: u32| v[key].as_str().and_then(parse_clock).unwrap_or(d);
        let number = |key: &str, d: u32| v[key].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(d);
        Self {
            levels: Source::ALL.into_iter().filter_map(|s| Some((s, Level::parse(v["levels"][s.key()].as_str()?)?))).collect(),
            muted: v["muted"].as_array().into_iter().flatten().filter_map(|m| Source::parse(m.as_str()?)).collect(),
            quiet_hours: flag("quietHours", d.quiet_hours),
            quiet_from: time("quietFrom", d.quiet_from),
            quiet_to: time("quietTo", d.quiet_to),
            quiet_dnd: flag("quietDnd", d.quiet_dnd),
            quiet_meetings: flag("quietMeetings", d.quiet_meetings),
            per_hour: number("perHour", d.per_hour),
            calendar_reminders: flag("calendarReminders", d.calendar_reminders),
            calendar_lead: number("calendarLead", d.calendar_lead).clamp(1, 24 * 60),
        }
    }

    /// The level a source has, muting aside.
    pub fn chosen_level(&self, source: Source) -> Level {
        self.levels.iter().find(|(s, _)| *s == source).map_or_else(|| source.default_level(), |(_, l)| *l)
    }

    /// The level its messages get: a muted source only reaches the history.
    pub fn level(&self, source: Source) -> Level {
        if self.muted.contains(&source) { Level::Still } else { self.chosen_level(source) }
    }

    /// The most urgent of a message's sources, and which one that is. A message about nothing
    /// known counts as important.
    pub fn most_urgent(&self, sources: &[Source]) -> (Level, Option<Source>) {
        let mut best: Option<(Level, Source)> = None;
        for &s in sources {
            let level = self.level(s);
            if best.is_none_or(|(l, _)| level > l) {
                best = Some((level, s));
            }
        }
        best.map_or((Level::Wichtig, None), |(l, s)| (l, Some(s)))
    }

    pub fn set_muted(&mut self, source: Source, muted: bool) {
        self.muted.retain(|s| *s != source);
        if muted {
            self.muted.push(source);
        }
    }

    pub fn set_level(&mut self, source: Source, level: Level) {
        self.levels.retain(|(s, _)| *s != source);
        if level != source.default_level() {
            self.levels.push((source, level));
        }
    }

    pub fn muted_value(&self) -> Value {
        json!(self.muted.iter().map(|s| s.key()).collect::<Vec<_>>())
    }

    pub fn levels_value(&self) -> Value {
        Value::Object(self.levels.iter().map(|(s, l)| (s.key().to_string(), json!(l.key()))).collect::<Map<_, _>>())
    }
}

/// What the system says about the user being busy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Signals {
    /// Do Not Disturb or a Focus.
    pub do_not_disturb: bool,
    /// Another app uses the microphone.
    pub microphone: bool,
    pub camera: bool,
    pub screen_shared: bool,
    pub presenting: bool,
}

/// The system's side of "is the user busy" (the app's detectors; a fake in tests).
pub trait Environment {
    fn signals(&self) -> Signals;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quiet {
    Hours,
    DoNotDisturb,
    Microphone,
    Camera,
    ScreenShare,
    Presentation,
}

impl Quiet {
    pub fn words(self) -> &'static str {
        match self {
            Quiet::Hours => "quiet hours",
            Quiet::DoNotDisturb => "Do Not Disturb",
            Quiet::Microphone => "another app is using the microphone",
            Quiet::Camera => "the camera is in use",
            Quiet::ScreenShare => "the screen is being shared",
            Quiet::Presentation => "a presentation is running",
        }
    }
}

/// Whether `minute` (after local midnight) is in the window from `from` up to `to`, which may
/// cross midnight. An empty window (`from == to`) holds nothing.
pub fn in_window(minute: u32, from: u32, to: u32) -> bool {
    if from <= to { (from..to).contains(&minute) } else { minute >= from || minute < to }
}

/// Why it's quiet now, if it is.
pub fn quiet(settings: &Settings, signals: Signals, minute: u32) -> Option<Quiet> {
    let meetings = settings.quiet_meetings;
    [
        (settings.quiet_hours && in_window(minute, settings.quiet_from, settings.quiet_to), Quiet::Hours),
        (settings.quiet_dnd && signals.do_not_disturb, Quiet::DoNotDisturb),
        (meetings && signals.screen_shared, Quiet::ScreenShare),
        (meetings && signals.presenting, Quiet::Presentation),
        (meetings && signals.camera, Quiet::Camera),
        (meetings && signals.microphone, Quiet::Microphone),
    ]
    .into_iter()
    .find_map(|(on, why)| on.then_some(why))
}

/// Local minutes after midnight at a Unix time in milliseconds.
pub fn minute_of_day(now_ms: i64, zone: reminders::Zone) -> u32 {
    let secs = now_ms.div_euclid(1000);
    ((secs + zone(secs)).rem_euclid(86_400) / 60) as u32
}

const HOUR_MS: i64 = 3_600_000;

/// Spoken messages of the last hour.
#[derive(Debug, Default)]
pub struct HourLimit {
    spoken: VecDeque<i64>,
}

impl HourLimit {
    /// Whether one more may be spoken (`limit` 0: always); counts it if so.
    pub fn take(&mut self, now: i64, limit: u32) -> bool {
        // A clock set back doesn't keep old entries forever.
        self.spoken.retain(|at| (0..HOUR_MS).contains(&(now - at)));
        let ok = limit == 0 || self.spoken.len() < limit as usize;
        if ok {
            self.spoken.push_back(now);
        }
        ok
    }
}

/// What to do aloud with a batch of messages said together.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// The indices of those to speak.
    pub speak: Vec<usize>,
    /// Play the sound cue (something critical while it's quiet).
    pub cue: bool,
    pub quiet: Option<Quiet>,
}

/// Decides what's heard. Everything from [`Level::Info`] up is shown regardless.
#[derive(Debug, Default)]
pub struct Gate {
    limit: HourLimit,
}

impl Gate {
    /// One batch (one utterance) of messages at these levels. Quiet: nothing is spoken, and a
    /// critical one gets the cue. Past the hour's limit only critical ones are spoken.
    pub fn admit(&mut self, settings: &Settings, env: &dyn Environment, levels: &[Level], now: i64, minute: u32) -> Plan {
        let loud: Vec<usize> = (0..levels.len()).filter(|&i| levels[i] >= Level::Wichtig).collect();
        if loud.is_empty() {
            return Plan::default();
        }
        let critical = loud.iter().any(|&i| levels[i] == Level::Kritisch);
        if let Some(why) = quiet(settings, env.signals(), minute) {
            return Plan { speak: Vec::new(), cue: critical, quiet: Some(why) };
        }
        // Critical ones are spoken past the limit (and count toward it while there's room).
        let allowed = self.limit.take(now, settings.per_hour);
        let speak = loud.into_iter().filter(|&i| allowed || levels[i] == Level::Kritisch).collect();
        Plan { speak, cue: false, quiet: None }
    }
}

/// One proactive message, for the history and "stop telling me that".
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub at: i64,
    pub source: Source,
    pub level: Level,
    pub text: String,
}

const HISTORY: usize = 100;

#[derive(Debug, Default)]
pub struct History {
    entries: VecDeque<Entry>,
}

impl History {
    pub fn add(&mut self, entry: Entry) {
        if self.entries.len() == HISTORY {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    /// Newest first.
    pub fn newest(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().rev()
    }

    /// The latest message the user could have noticed: what "that" means.
    pub fn last_noticed(&self) -> Option<&Entry> {
        self.newest().find(|e| e.level >= Level::Info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(Signals);
    impl Environment for Fake {
        fn signals(&self) -> Signals {
            self.0
        }
    }
    const FREE: Fake = Fake(Signals { do_not_disturb: false, microphone: false, camera: false, screen_shared: false, presenting: false });

    #[test]
    fn defaults_and_the_user_s_levels() {
        let d = Settings::default();
        assert_eq!(d.level(Source::CiFailed), Level::Wichtig);
        assert_eq!(d.level(Source::CiPassed), Level::Info);
        assert_eq!(d.level(Source::AgentWatcher), Level::Info);
        assert_eq!(d.level(Source::Reminder), Level::Wichtig);
        let mut s = Settings::read(Some(&json!({ "levels": { "ciFailed": "kritisch", "reminder": "nonsense" }, "muted": ["agentFinished", "gone"], "quietFrom": "23:30", "perHour": 3 })));
        assert_eq!((s.level(Source::CiFailed), s.level(Source::Reminder), s.level(Source::AgentFinished)), (Level::Kritisch, Level::Wichtig, Level::Still));
        assert_eq!((s.quiet_from, s.quiet_to, s.per_hour), (23 * 60 + 30, 7 * 60, 3));
        s.set_muted(Source::AgentFinished, false);
        s.set_level(Source::CiFailed, Level::Wichtig);
        assert_eq!((s.muted_value(), s.levels_value()), (json!([]), json!({})));
        s.set_level(Source::Calendar, Level::Info);
        s.set_muted(Source::Calendar, true);
        let back = Settings::read(Some(&json!({ "levels": s.levels_value(), "muted": s.muted_value() })));
        assert_eq!((back.level(Source::Calendar), back.chosen_level(Source::Calendar)), (Level::Still, Level::Info));
    }

    #[test]
    fn quiet_hours_cross_midnight() {
        assert!(in_window(23 * 60, 22 * 60, 7 * 60) && in_window(0, 22 * 60, 7 * 60) && in_window(22 * 60, 22 * 60, 7 * 60));
        assert!(!in_window(7 * 60, 22 * 60, 7 * 60) && !in_window(12 * 60, 22 * 60, 7 * 60));
        assert!(in_window(13 * 60, 12 * 60, 14 * 60) && !in_window(14 * 60, 12 * 60, 14 * 60));
        assert!(!in_window(5, 60, 60));
        assert_eq!(minute_of_day(23 * 3_600_000, &|_| 7200), 60);
    }

    #[test]
    fn what_makes_it_quiet() {
        let mut s = Settings::default();
        let call = Signals { microphone: true, ..Default::default() };
        assert_eq!(quiet(&s, call, 0), Some(Quiet::Microphone));
        assert_eq!(quiet(&s, Signals { do_not_disturb: true, ..Default::default() }, 0), Some(Quiet::DoNotDisturb));
        assert_eq!(quiet(&s, Signals::default(), 23 * 60), None, "quiet hours are off until chosen");
        s.quiet_hours = true;
        assert_eq!(quiet(&s, Signals::default(), 23 * 60), Some(Quiet::Hours));
        s.quiet_meetings = false;
        s.quiet_dnd = false;
        let all = Signals { do_not_disturb: true, microphone: true, camera: true, screen_shared: true, presenting: true };
        assert_eq!(quiet(&s, all, 12 * 60), None);
    }

    #[test]
    fn levels_decide_what_s_heard() {
        let s = Settings::default();
        let mut gate = Gate::default();
        let levels = [Level::Info, Level::Wichtig, Level::Kritisch, Level::Still];
        assert_eq!(gate.admit(&s, &FREE, &levels, 0, 0), Plan { speak: vec![1, 2], cue: false, quiet: None });
        let busy = Fake(Signals { camera: true, ..Default::default() });
        assert_eq!(gate.admit(&s, &busy, &levels, 0, 0), Plan { speak: vec![], cue: true, quiet: Some(Quiet::Camera) });
        assert_eq!(gate.admit(&s, &busy, &[Level::Wichtig], 0, 0), Plan { speak: vec![], cue: false, quiet: Some(Quiet::Camera) });
        assert_eq!(gate.admit(&s, &FREE, &[Level::Info], 0, 0), Plan::default());
    }

    #[test]
    fn the_hourly_limit_spares_only_critical_ones() {
        let s = Settings { per_hour: 2, ..Default::default() };
        let mut gate = Gate::default();
        let mut say = |level: Level, now: i64| !gate.admit(&s, &FREE, &[level], now, 0).speak.is_empty();
        assert!(say(Level::Wichtig, 0) && say(Level::Wichtig, 1000));
        assert!(!say(Level::Wichtig, 2000));
        assert!(say(Level::Kritisch, 3000));
        assert!(!say(Level::Wichtig, HOUR_MS - 1));
        assert!(say(Level::Wichtig, HOUR_MS), "the first one is an hour old");
        let mut unlimited = HourLimit::default();
        assert!((0..100).all(|n| unlimited.take(n, 0)));
    }

    #[test]
    fn quiet_messages_don_t_use_up_the_limit() {
        let s = Settings { per_hour: 1, ..Default::default() };
        let mut gate = Gate::default();
        let busy = Fake(Signals { presenting: true, ..Default::default() });
        gate.admit(&s, &busy, &[Level::Wichtig], 0, 0);
        assert_eq!(gate.admit(&s, &FREE, &[Level::Wichtig], 1, 0).speak, [0]);
    }

    #[test]
    fn home_s_messages_are_classified() {
        let text = "[winfer] Reminder: tea\n[winfer] Task 1 · a/1 (c) needs input: Go?\n[winfer] Watcher [CI failed] w1 (`gh run watch 1`) exited with code 1 after 3s. Last output:\nX\n[winfer] Watcher w2 (`make`) saw \"done\" after 3s.";
        assert_eq!(sources_of_message(text), [Source::Reminder, Source::AgentNeedsYou, Source::CiFailed, Source::Watcher]);
        assert_eq!(sources_of_message("[winfer] Task 2 (api): done"), [Source::TaskReport]);
        assert_eq!(sources_of_message("[winfer] api/1 (c) finished."), [Source::AgentFinished]);
        assert!(sources_of_message("what's up?").is_empty());
        assert!(sources_of_message("[winfer] The user opened Home.").is_empty());
        let mut s = Settings::default();
        s.set_level(Source::AgentFinished, Level::Info);
        s.set_muted(Source::Reminder, true);
        assert_eq!(s.most_urgent(&[Source::Reminder, Source::AgentFinished]), (Level::Info, Some(Source::AgentFinished)));
        assert_eq!(s.most_urgent(&[Source::Reminder]), (Level::Still, Some(Source::Reminder)));
        assert_eq!(s.most_urgent(&[]), (Level::Wichtig, None));
    }

    #[test]
    fn that_is_the_last_thing_noticed() {
        let mut h = History::default();
        let entry = |source, level, at| Entry { at, source, level, text: String::new() };
        h.add(entry(Source::CiPassed, Level::Info, 1));
        h.add(entry(Source::Reminder, Level::Still, 2));
        assert_eq!(h.last_noticed().map(|e| e.source), Some(Source::CiPassed));
        (0..200).for_each(|n| h.add(entry(Source::Watcher, Level::Still, n)));
        assert_eq!(h.newest().count(), HISTORY);
    }
}
