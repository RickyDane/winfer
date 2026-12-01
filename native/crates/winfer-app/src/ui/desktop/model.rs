//! What the bubble and its panel show and offer, as plain functions: the state shown, the turns
//! of Home's chat, when the panel is open, and the menus and global shortcuts.

use crate::code::state::Item;
use crate::desktop::{Hotkey, MenuLine};
use crate::listen::Mode;
use crate::voice::stream::{Origin, VOICE_PREFIX, origin};
use winfer_core::observe::{Level, PauseFor};
use std::time::Duration;

/// The states the bubble shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    #[default]
    Ready,
    Listening,
    Thinking,
    Speaking,
    NeedsYou,
    Muted,
}

impl Look {
    pub fn label(self) -> &'static str {
        match self {
            Look::Ready => "Ready",
            Look::Listening => "Listening…",
            Look::Thinking => "Thinking…",
            Look::Speaking => "Speaking",
            Look::NeedsYou => "Needs you",
            Look::Muted => "Muted",
        }
    }
}

/// What's going on, for [`look`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts {
    pub muted: bool,
    /// A request is being heard (push-to-talk, a follow-up, or after the wake phrase).
    pub listening: bool,
    pub transcribing: bool,
    pub speaking: bool,
    /// Home is working on something.
    pub thinking: bool,
    /// An agent or Home waits for the user.
    pub needs_you: bool,
}

/// One state out of what's going on. What happens right now (hearing, speaking) comes first; a
/// question for the user outranks background work; muted shows when nothing else does (the mute
/// badge shows it throughout).
pub fn look(f: Facts) -> Look {
    if f.listening && !f.muted {
        Look::Listening
    } else if f.speaking {
        Look::Speaking
    } else if f.needs_you {
        Look::NeedsYou
    } else if f.transcribing || f.thinking {
        Look::Thinking
    } else if f.muted {
        Look::Muted
    } else {
        Look::Ready
    }
}

/// One exchange in Home's chat; `you` is `None` for Home answering an app event.
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub you: Option<String>,
    pub jarvis: Option<String>,
}

/// The last `n` turns of Home's chat, oldest first. `answer`: Home's answer in the items from
/// one message up to the next.
pub fn turns(items: &[Item], n: usize, answer: impl Fn(&[Item]) -> Option<String>) -> Vec<Turn> {
    let users: Vec<usize> = items.iter().enumerate().filter(|(_, i)| matches!(i, Item::User { .. })).map(|(at, _)| at).collect();
    let mut out: Vec<Turn> = users
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(k, &at)| {
            let Item::User { text, .. } = &items[at] else { return None };
            let end = users.get(k + 1).copied().unwrap_or(items.len());
            let jarvis = answer(&items[at..end]);
            let you = match origin(text) {
                Origin::Event => None,
                _ => Some(text.trim_start().strip_prefix(VOICE_PREFIX).unwrap_or(text).trim().to_string()),
            };
            (you.is_some() || jarvis.is_some()).then_some(Turn { you, jarvis })
        })
        .take(n)
        .collect();
    out.reverse();
    out
}

/// What the panel's speech part says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Speech {
    pub you: Option<String>,
    pub jarvis: Option<String>,
    /// Something Home or winfer says on its own (a report, an error).
    pub notice: Option<String>,
    /// Who waits for the user.
    pub question: Option<String>,
    /// Something overheard, offered to send; true: the shadow run's.
    pub offer: Option<(String, bool)>,
}

impl Speech {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Whether `now` says something `before` didn't: the panel opens for it again. Something going
/// away (a report that was shown, a question answered) is no news.
pub fn news(before: &Speech, now: &Speech) -> bool {
    let new = |a: &Option<String>, b: &Option<String>| b.is_some() && a != b;
    let offered = now.offer.is_some() && before.offer != now.offer;
    offered || new(&before.you, &now.you) || new(&before.jarvis, &now.jarvis) || new(&before.notice, &now.notice) || new(&before.question, &now.question)
}

/// How long the speech part stays after the conversation is over.
pub const LINGER: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, Default)]
pub struct PanelFacts {
    pub typing: bool,
    pub expanded: bool,
    /// There's something to say.
    pub content: bool,
    /// A conversation is going on, or someone waits for the user.
    pub active: bool,
    /// The user closed it; opens again when what it says changes.
    pub dismissed: bool,
    pub since_change: Duration,
}

pub fn panel_open(f: PanelFacts) -> bool {
    f.typing || f.expanded || (f.content && !f.dismissed && (f.active || f.since_change < LINGER))
}

/// What the menus and global shortcuts do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    MainWindow,
    ToggleMode,
    ToggleMute,
    Settings,
    Quit,
    Type,
    History,
    Stop,
    /// The listening mode.
    Listen(Mode),
    NextMode,
    NotYou,
    EndShadow,
    SendOffer,
    DismissOffer,
    /// Closes the unpinned desktop cards.
    Tidy,
    /// The user draws on the screen (or stops).
    Draw,
    /// Ends drawing, never starts it (Esc, the menu bar item, the bubble).
    StopDrawing,
    /// Stops Jarvis's computer control (Esc, the menu bar item, the bubble).
    StopControl,
    /// Switches "Alles lokal".
    AllLocal,
    /// The level and the latest observations.
    ShowWatching,
    PauseWatching(PauseFor),
    ResumeWatching,
    /// The privacy shortcut: pauses watching until resumed, or resumes it.
    Privacy,
    /// Shows or hides the conversation above the bubble (kept).
    Transcript,
}

const PICKS: [Pick; 28] = [
    Pick::MainWindow, Pick::ToggleMode, Pick::ToggleMute, Pick::Settings, Pick::Quit, Pick::Type, Pick::History, Pick::Stop, Pick::Tidy,
    Pick::Listen(Mode::Push), Pick::Listen(Mode::Wake), Pick::Listen(Mode::Continuous), Pick::NextMode, Pick::NotYou, Pick::EndShadow, Pick::SendOffer, Pick::DismissOffer,
    Pick::Draw, Pick::StopDrawing, Pick::StopControl, Pick::AllLocal,
    Pick::ShowWatching, Pick::PauseWatching(PauseFor::Quarter), Pick::PauseWatching(PauseFor::Hour), Pick::PauseWatching(PauseFor::UntilResumed), Pick::ResumeWatching, Pick::Privacy, Pick::Transcript,
];

/// What the menus show about observing; `None` at level 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Watching {
    pub level: Level,
    pub paused: bool,
}

/// The menus' lines about observing: the level (opens the list), and pausing or resuming.
fn watching_lines(w: Watching) -> Vec<MenuLine> {
    let state = if w.paused { "Watching Paused".to_string() } else { format!("Watching: Level {} ({})", w.level.number(), w.level.name()) };
    let mut lines = vec![MenuLine::Separator, Pick::ShowWatching.line(&state, false)];
    if w.paused {
        lines.push(Pick::ResumeWatching.line("Resume Watching", false));
    } else {
        for (how, title) in [(PauseFor::Quarter, "Pause Watching for 15 Minutes"), (PauseFor::Hour, "Pause Watching for 1 Hour"), (PauseFor::UntilResumed, "Pause Watching Until I Resume")] {
            lines.push(Pick::PauseWatching(how).line(title, false));
        }
    }
    lines
}

/// What the menus show about listening; `None` where nothing listens on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Listening {
    pub mode: Mode,
    pub shadow: bool,
}

impl Pick {
    pub fn id(self) -> u32 {
        PICKS.iter().position(|p| *p == self).map_or(0, |n| n as u32 + 1)
    }

    pub fn of(id: u32) -> Option<Self> {
        PICKS.get((id as usize).checked_sub(1)?).copied()
    }

    fn line(self, title: &str, checked: bool) -> MenuLine {
        MenuLine::Item { id: self.id(), title: title.into(), checked }
    }
}

/// The menu bar item's menu while the user draws: stopping comes first.
pub fn marking_menu(rest: Vec<MenuLine>) -> Vec<MenuLine> {
    let mut menu = vec![Pick::StopDrawing.line("Stop Drawing", false), MenuLine::Separator];
    menu.extend(rest);
    menu
}

/// The menu bar item's menu while Jarvis controls the computer: stopping comes first.
pub fn control_menu(rest: Vec<MenuLine>) -> Vec<MenuLine> {
    let mut menu = vec![Pick::StopControl.line("Stop Jarvis (Esc)", false), MenuLine::Separator];
    menu.extend(rest);
    menu
}

/// The menu bar item's menu: main window, mode, mute, listening, settings, quit.
pub fn tray_menu(on: bool, muted: bool, listening: Option<Listening>, watching: Option<Watching>) -> Vec<MenuLine> {
    let mut menu = vec![Pick::MainWindow.line("Open Main Window", false), Pick::ToggleMode.line("Desktop Mode", on), Pick::ToggleMute.line("Mute Microphone", muted), Pick::AllLocal.line("Alles lokal", crate::local_tier::on())];
    menu.extend(watching.map(watching_lines).unwrap_or_default());
    if let Some(l) = listening {
        menu.push(MenuLine::Separator);
        for (mode, title) in [(Mode::Push, "Listen: Push to Talk"), (Mode::Wake, "Listen: Wake Phrase"), (Mode::Continuous, "Listen: Continuously")] {
            menu.push(Pick::Listen(mode).line(title, l.mode == mode));
        }
        if l.shadow && l.mode == Mode::Continuous {
            menu.push(Pick::EndShadow.line("End Shadow Run", false));
        }
        menu.push(MenuLine::Separator);
    } else if watching.is_some() {
        menu.push(MenuLine::Separator);
    }
    menu.extend([Pick::Settings.line("Settings…", false), MenuLine::Separator, Pick::Quit.line("Quit winfer", false)]);
    menu
}

/// The bubble's right-click menu; `drawing`: the user draws on the screen.
#[allow(clippy::too_many_arguments)]
pub fn bubble_menu(on: bool, muted: bool, expanded: bool, talking: bool, correctable: bool, drawing: bool, listening: Option<Listening>, watching: Option<Watching>, transcript: bool) -> Vec<MenuLine> {
    let mut menu = vec![Pick::Type.line("Type to Jarvis…", false), Pick::Transcript.line("Show Conversation", transcript), Pick::History.line("Recent Turns", expanded), Pick::Draw.line("Draw on Screen", drawing)];
    if talking {
        menu.push(Pick::Stop.line("Stop", false));
    }
    if correctable {
        menu.push(Pick::NotYou.line("Not You", false));
    }
    menu.push(Pick::Tidy.line("Tidy up cards", false));
    menu.push(MenuLine::Separator);
    menu.extend(tray_menu(on, muted, listening, watching));
    menu
}

/// A global shortcut: what it does, its macOS key code and how it's written. All are ⌃⌥⌘.
pub const SHORTCUTS: [(Pick, u32, &str); 6] = [(Pick::ToggleMode, 38, "⌃⌥⌘J"), (Pick::ToggleMute, 46, "⌃⌥⌘M"), (Pick::Type, 40, "⌃⌥⌘K"), (Pick::NextMode, 37, "⌃⌥⌘L"), (Pick::Draw, 2, "⌃⌥⌘D"), (Pick::Privacy, 35, "⌃⌥⌘P")];

pub fn shortcut(pick: Pick) -> &'static str {
    SHORTCUTS.iter().find(|s| s.0 == pick).map_or("", |s| s.2)
}

/// The shortcuts to hold in this mode: the mode, the mute switch, the listening mode and drawing
/// on the screen always, typing to Jarvis only while the bubble is there.
pub fn hotkeys(on: bool) -> Vec<Hotkey> {
    SHORTCUTS
        .iter()
        .filter(|(pick, ..)| on || *pick != Pick::Type)
        .map(|&(pick, key, _)| Hotkey { id: pick.id(), key, control: true, option: true, command: true, shift: false })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_bubble_shows_what_matters_most() {
        let f = Facts::default();
        assert_eq!(look(f), Look::Ready);
        assert_eq!(look(Facts { muted: true, ..f }), Look::Muted);
        assert_eq!(look(Facts { thinking: true, muted: true, ..f }), Look::Thinking);
        assert_eq!(look(Facts { transcribing: true, ..f }), Look::Thinking);
        assert_eq!(look(Facts { thinking: true, needs_you: true, ..f }), Look::NeedsYou);
        assert_eq!(look(Facts { speaking: true, thinking: true, needs_you: true, ..f }), Look::Speaking);
        assert_eq!(look(Facts { listening: true, speaking: true, ..f }), Look::Listening);
        assert_eq!(look(Facts { listening: true, muted: true, ..f }), Look::Muted, "muted never says it listens");
    }

    fn user(text: &str) -> Item {
        Item::User { key: text.into(), text: text.into(), at: 0, images: Vec::new() }
    }

    fn said(text: &str) -> Item {
        Item::Text { key: text.into(), text: text.into(), streaming: false }
    }

    #[test]
    fn the_recent_turns_are_what_was_asked_and_answered() {
        let items = [user("typed"), said("one"), user("User (via voice): spoken"), said("two"), user("[winfer] Task done"), said("three"), user("[winfer] quiet"), user("waiting")];
        let last = |i: &[Item]| i.iter().rev().find_map(|i| if let Item::Text { text, .. } = i { Some(text.clone()) } else { None });
        let turn = |you: Option<&str>, jarvis: Option<&str>| Turn { you: you.map(str::to_string), jarvis: jarvis.map(str::to_string) };
        assert_eq!(turns(&items, 10, last), [turn(Some("typed"), Some("one")), turn(Some("spoken"), Some("two")), turn(None, Some("three")), turn(Some("waiting"), None)]);
        assert_eq!(turns(&items, 2, last), [turn(None, Some("three")), turn(Some("waiting"), None)]);
        assert!(turns(&[], 3, last).is_empty());
    }

    #[test]
    fn the_panel_opens_for_something_new_and_goes_away() {
        let f = PanelFacts { content: true, ..Default::default() };
        assert!(panel_open(f));
        assert!(!panel_open(PanelFacts { since_change: LINGER, ..f }));
        assert!(panel_open(PanelFacts { since_change: LINGER, active: true, ..f }));
        assert!(!panel_open(PanelFacts { dismissed: true, active: true, ..f }));
        assert!(!panel_open(PanelFacts::default()), "nothing to say");
        assert!(panel_open(PanelFacts { typing: true, dismissed: true, ..Default::default() }));
        assert!(panel_open(PanelFacts { expanded: true, ..Default::default() }));
    }

    #[test]
    fn only_something_new_reopens_the_panel() {
        let said = Speech { you: Some("a".into()), notice: Some("report".into()), ..Default::default() };
        assert!(news(&Speech::default(), &said));
        assert!(!news(&said, &said));
        assert!(!news(&said, &Speech { notice: None, ..said.clone() }), "a report taken away");
        assert!(news(&said, &Speech { jarvis: Some("b".into()), ..said.clone() }));
    }

    #[test]
    fn menus_offer_what_the_plan_names_and_ids_come_back() {
        for p in PICKS {
            assert_eq!(Pick::of(p.id()), Some(p));
        }
        assert_eq!((Pick::of(0), Pick::of(99)), (None, None));
        let picks = |menu: Vec<MenuLine>| menu.iter().filter_map(|l| if let MenuLine::Item { id, .. } = l { Pick::of(*id) } else { None }).collect::<Vec<_>>();
        assert_eq!(picks(tray_menu(true, false, None, None)), [Pick::MainWindow, Pick::ToggleMode, Pick::ToggleMute, Pick::AllLocal, Pick::Settings, Pick::Quit]);
        let shadow = Some(Listening { mode: Mode::Continuous, shadow: true });
        let menu = tray_menu(true, false, shadow, None);
        for p in [Pick::Listen(Mode::Push), Pick::Listen(Mode::Wake), Pick::Listen(Mode::Continuous), Pick::EndShadow] {
            assert!(picks(menu.clone()).contains(&p), "{p:?}");
        }
        assert!(menu.iter().any(|l| matches!(l, MenuLine::Item { id, checked: true, .. } if *id == Pick::Listen(Mode::Continuous).id())));
        assert!(picks(bubble_menu(true, false, false, true, true, false, None, None, true)).contains(&Pick::Stop));
        assert!(picks(bubble_menu(true, false, false, true, true, false, None, None, true)).contains(&Pick::NotYou));
        assert!(picks(bubble_menu(true, false, false, false, false, false, None, None, true)).contains(&Pick::Tidy));
        assert!(!picks(bubble_menu(true, false, false, false, false, false, None, None, true)).contains(&Pick::Stop));
        assert!(picks(bubble_menu(true, false, false, false, false, false, None, None, true)).contains(&Pick::Draw));
        assert!(bubble_menu(true, false, false, false, false, true, None, None, true).iter().any(|l| matches!(l, MenuLine::Item { id, checked: true, .. } if *id == Pick::Draw.id())));
        let marking = marking_menu(tray_menu(true, false, None, None));
        assert_eq!(picks(marking)[..2], [Pick::StopDrawing, Pick::MainWindow]);
        assert!(!picks(tray_menu(true, false, None, None)).contains(&Pick::StopDrawing));
        assert!(tray_menu(true, true, None, None).iter().any(|l| matches!(l, MenuLine::Item { id, checked: true, .. } if *id == Pick::ToggleMute.id())));
    }

    #[test]
    fn menus_show_the_level_and_offer_to_pause_or_resume() {
        let picks = |w: Option<Watching>| tray_menu(true, false, None, w).iter().filter_map(|l| if let MenuLine::Item { id, .. } = l { Pick::of(*id) } else { None }).collect::<Vec<_>>();
        let on = picks(Some(Watching { level: Level::Screen, paused: false }));
        for p in [Pick::ShowWatching, Pick::PauseWatching(PauseFor::Quarter), Pick::PauseWatching(PauseFor::Hour), Pick::PauseWatching(PauseFor::UntilResumed)] {
            assert!(on.contains(&p), "{p:?}");
        }
        assert!(!on.contains(&Pick::ResumeWatching));
        let paused = picks(Some(Watching { level: Level::Screen, paused: true }));
        assert!(paused.contains(&Pick::ResumeWatching) && !paused.contains(&Pick::PauseWatching(PauseFor::Hour)));
        assert!(!picks(None).contains(&Pick::ShowWatching));
        assert!(bubble_menu(true, false, false, false, false, false, None, Some(Watching { level: Level::Apps, paused: false }), true).iter().any(|l| matches!(l, MenuLine::Item { title, .. } if title == "Watching: Level 2 (Apps)")));
    }

    #[test]
    fn typing_has_a_shortcut_only_in_desktop_mode() {
        let ids = |on| hotkeys(on).iter().map(|k| Pick::of(k.id).unwrap()).collect::<Vec<_>>();
        assert_eq!(ids(false), [Pick::ToggleMode, Pick::ToggleMute, Pick::NextMode, Pick::Draw, Pick::Privacy]);
        assert_eq!(ids(true), [Pick::ToggleMode, Pick::ToggleMute, Pick::Type, Pick::NextMode, Pick::Draw, Pick::Privacy]);
    }

    #[test]
    fn global_shortcuts_are_all_different() {
        let keys: HashSet<u32> = SHORTCUTS.iter().map(|s| s.1).collect();
        assert_eq!(keys.len(), SHORTCUTS.len());
        assert_eq!(shortcut(Pick::Draw), "⌃⌥⌘D");
    }
}
