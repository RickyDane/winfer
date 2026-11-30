//! Observation (docs/plans/jarvis-desktop.md 4.3), the parts without a screen: the levels and
//! what each may take, pausing, how a private browser window is told apart, what is derived
//! locally from what was seen, the log with its retention, and the spoken commands. The desktop
//! helper does the looking; nothing here talks to a model or the network.

pub mod command;
pub mod extract;
pub mod log;
pub mod private;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use command::Command;
pub use extract::Learner;
pub use log::{Entry, ObservationLog};
pub use private::{Privacy, browser_privacy};

/// How long the retention may be chosen, in days.
pub const RETENTION_DAYS: [u32; 3] = [1, 7, 30];
pub const DEFAULT_RETENTION_DAYS: u32 = 7;
/// Retention of Home's chat history in days; 0 keeps it.
pub const CHAT_RETENTION_DAYS: [u32; 4] = [0, 7, 30, 90];
/// Recognized text (and what's counted from it) is never held longer than this.
pub const TEXT_TTL_MS: u64 = 15 * 60_000;

/// The plan's levels (4.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// 0: nothing.
    Off,
    /// 1: winfer's own events (the default).
    #[default]
    Winfer,
    /// 2: plus the active app and window title.
    Apps,
    /// 3: plus the screen's content, as locally recognized text.
    Screen,
}

impl Level {
    pub const ALL: [Level; 4] = [Level::Off, Level::Winfer, Level::Apps, Level::Screen];

    pub fn number(self) -> u8 {
        self as u8
    }

    pub fn of(n: u64) -> Option<Level> {
        Level::ALL.get(n as usize).copied()
    }

    pub fn name(self) -> &'static str {
        match self {
            Level::Off => "Off",
            Level::Winfer => "winfer",
            Level::Apps => "Apps",
            Level::Screen => "Screen",
        }
    }

    pub fn explain(self) -> &'static str {
        match self {
            Level::Off => "Nothing is observed.",
            Level::Winfer => "Only what happens in winfer: the workspace you're in and agents finishing, failing or waiting for you. Nothing outside winfer.",
            Level::Apps => "Also which app is in front and its window title (for browsers the site's domain), every few seconds. Needs Accessibility for the desktop helper.",
            Level::Screen => "Also the text on the front window, recognized on this Mac about once a minute. Pictures never leave the helper and are dropped right after; the text stays in memory only. Needs Screen Recording too.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseFor {
    Quarter,
    Hour,
    UntilResumed,
}

impl PauseFor {
    pub fn label(self) -> &'static str {
        match self {
            PauseFor::Quarter => "15 minutes",
            PauseFor::Hour => "1 hour",
            PauseFor::UntilResumed => "until I resume",
        }
    }

    pub fn millis(self) -> Option<u64> {
        match self {
            PauseFor::Quarter => Some(15 * 60_000),
            PauseFor::Hour => Some(60 * 60_000),
            PauseFor::UntilResumed => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pause {
    #[default]
    No,
    /// Resumes by itself then (Unix milliseconds).
    Until(u64),
    Indefinite,
}

impl Pause {
    pub fn starting(how: PauseFor, now: u64) -> Pause {
        how.millis().map_or(Pause::Indefinite, |ms| Pause::Until(now.saturating_add(ms)))
    }

    pub fn active(self, now: u64) -> bool {
        match self {
            Pause::No => false,
            Pause::Until(t) => now < t,
            Pause::Indefinite => true,
        }
    }
}

/// The user's choices, in the app state's `ui.observe`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub level: Level,
    pub pause: Pause,
    pub retention_days: u32,
    /// Home's chat history; 0 keeps it.
    pub chat_retention_days: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { level: Level::default(), pause: Pause::No, retention_days: DEFAULT_RETENTION_DAYS, chat_retention_days: 0 }
    }
}

impl Settings {
    /// From the group's value. Nothing saved is the default; a level that can't be read is off.
    pub fn read(group: Option<&Value>) -> Self {
        let Some(v) = group else { return Self::default() };
        let d = Self::default();
        let level = match &v["level"] {
            Value::Null => d.level,
            n => n.as_u64().and_then(Level::of).unwrap_or(Level::Off),
        };
        let pause = match &v["pause"] {
            Value::String(s) if s == "indefinite" => Pause::Indefinite,
            n => n.as_u64().map_or(Pause::No, Pause::Until),
        };
        let days = |k: &str, allowed: &[u32], d: u32| v[k].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| allowed.contains(n)).unwrap_or(d);
        Self {
            level,
            pause,
            retention_days: days("retentionDays", &RETENTION_DAYS, d.retention_days),
            chat_retention_days: days("chatRetentionDays", &CHAT_RETENTION_DAYS, d.chat_retention_days),
        }
    }

    pub fn write(&self) -> Value {
        let pause = match self.pause {
            Pause::No => Value::Null,
            Pause::Until(t) => json!(t),
            Pause::Indefinite => json!("indefinite"),
        };
        json!({ "level": self.level.number(), "pause": pause, "retentionDays": self.retention_days, "chatRetentionDays": self.chat_retention_days })
    }

    /// What may be taken right now.
    pub fn capture(&self, now: u64) -> Capture {
        if self.pause.active(now) {
            return Capture::default();
        }
        Capture { winfer: self.level >= Level::Winfer, window: self.level >= Level::Apps, text: self.level >= Level::Screen }
    }

    /// Something outside winfer is being watched now (the eye in the bubble and menu bar).
    pub fn watching(&self, now: u64) -> bool {
        self.capture(now).window
    }

    /// "Watching: level 2 (Apps)", "Watching paused (12 min)".
    pub fn status(&self, now: u64) -> String {
        match self.pause {
            _ if self.level == Level::Off => "Watching is off".into(),
            Pause::Indefinite => "Watching paused".into(),
            Pause::Until(t) if now < t => format!("Watching paused ({} min)", (t - now).div_ceil(60_000)),
            _ => format!("Watching: level {} ({})", self.level.number(), self.level.name()),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capture {
    /// winfer's own events.
    pub winfer: bool,
    /// The front app and window title.
    pub window: bool,
    /// The front window's recognized text.
    pub text: bool,
}

/// Why nothing was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Skip {
    Locked,
    Screensaver,
    SecureInput,
    PasswordField,
    ScreenSharing,
    NeverTouch,
    PrivateWindow,
    /// A browser where "not private" can't be told for sure.
    UnsureBrowser,
    Winfer,
    NoWindow,
    /// What was in front changed while looking: thrown away.
    Changed,
}

impl Skip {
    pub fn describe(self) -> &'static str {
        match self {
            Skip::Locked => "the screen is locked",
            Skip::Screensaver => "the screensaver or a sleeping display",
            Skip::SecureInput => "secure keyboard input is on (a password may be typed)",
            Skip::PasswordField => "the window has a password field",
            Skip::ScreenSharing => "the screen is shared",
            Skip::NeverTouch => "an app or site on the never-touch list is in front",
            Skip::PrivateWindow => "a private browser window is in front",
            Skip::UnsureBrowser => "this browser's private windows can't be told apart for sure",
            Skip::Winfer => "winfer is in front",
            Skip::NoWindow => "no window is in front",
            Skip::Changed => "the front window changed while looking",
        }
    }
}

/// What the helper saw of the front window: derived text and metadata, never a picture.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    pub app: String,
    pub bundle_id: Option<String>,
    pub title: Option<String>,
    /// The window's document, as a file path.
    pub document: Option<String>,
    /// A browser page's host (never the full address).
    pub host: Option<String>,
    /// Level 3 only: the recognized lines. Held in memory only.
    pub lines: Vec<String>,
    /// The interface language (`de-DE`).
    pub language: String,
}

/// The helper's answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    Seen(Seen),
    Skipped { why: Skip },
}
