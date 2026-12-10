//! What voice mode looks like (mockup `voice-overlay`, direction A): a slim strip on top of
//! Home's composer, and a title bar pill that stands in for it everywhere else. The exchange
//! itself is in Home's chat; the strip only shows what the ears and the mouth are doing.

use crate::assets::AppIcon;
use crate::theme::{H_BTN_SM, R_MD, R_SM, SP_1, SP_2, SP_3, SP_4, SP_5, SP_7, T_SM, T_XS, Colors, alpha};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::rc::Rc;
use std::time::Duration;

#[path = "voice_level.rs"]
pub mod voice_level;
use voice_level::Source;

/// What the ears are doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ear {
    #[default]
    Off,
    /// Hearing a request; `follow_up`: the window after an answer (it closes quietly).
    Listening { follow_up: bool },
    /// OpenAI is transcribing it, or the final text of a dictation is awaited.
    Transcribing,
}

/// Why voice mode isn't doing what was asked of it; stays in the strip until acted on or closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// A request was waited for and nothing was said.
    NoSpeech,
    /// Asked to listen with the microphone muted.
    Muted,
    /// The user refused winfer the microphone.
    MicDenied,
    /// Something else went wrong: a short title and what happened.
    Failed { title: &'static str, text: String },
}

/// What to show when a capture ends with nothing said: only a request the user started is
/// answered with it. A follow-up window closes quietly, and so does an interruption (the user
/// wanted Jarvis quiet, and has that).
pub fn quiet_problem(follow_up: bool, interrupted: bool) -> Option<Problem> {
    (!follow_up && !interrupted).then_some(Problem::NoSpeech)
}

/// Everything the strip's content follows from.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub ear: Ear,
    /// The wake listener is hearing a request.
    pub wake_capturing: bool,
    /// Continuous listening's follow-up window is open.
    pub following: bool,
    /// A conversation is going on.
    pub on: bool,
    pub heard: String,
    /// Jarvis was talked over and is being listened over.
    pub interrupted: bool,
    pub speaking: bool,
    /// The sentence being spoken.
    pub saying: Option<String>,
    pub thinking: bool,
    /// What Home is on, and for how many seconds its turn has run.
    pub step: Option<String>,
    pub secs: Option<u64>,
    pub muted: bool,
    /// What was overheard and may have been meant for Jarvis, and whether it's the shadow run's.
    pub offer: Option<(String, bool)>,
    pub problem: Option<Problem>,
}

/// The mark at the strip's left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lead {
    /// A moving wave: listening or speaking.
    Wave,
    /// A flat one: not hearing anything.
    Flat,
    Spinner,
    Alert,
    MicOff,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dot {
    Live,
    Warn,
}

/// How the caption reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Caption {
    /// Words said (by the user or by Jarvis).
    Said,
    /// What can be done now.
    Hint,
    /// A status.
    #[default]
    Plain,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// The second press: send, interrupt or talk over.
    Toggle,
    Mute,
    Unmute,
    Close,
    /// The state label's menu, at the click.
    ModeMenu(Point<Pixels>),
    SendOffer,
    DismissOffer,
    VoiceSettings,
    Retry,
    SystemSettings,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Button {
    pub label: &'static str,
    pub action: Action,
    /// Outlined; else text only.
    pub line: bool,
    /// Shows the voice shortcut next to it.
    pub keys: bool,
}

/// What the strip (and the pill) shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Strip {
    pub lead: Lead,
    pub dot: Option<Dot>,
    pub label: &'static str,
    /// The label opens the menu of listening modes.
    pub modes: bool,
    pub caption: String,
    pub kind: Caption,
    /// Words are still coming in.
    pub caret: bool,
    /// The caption follows the sentence being spoken.
    pub speaking: bool,
    pub buttons: Vec<Button>,
    /// The mute switch, and whether the microphone is muted. None: not offered.
    pub mute: Option<bool>,
}

const fn button(label: &'static str, action: Action) -> Button {
    Button { label, action, line: false, keys: false }
}

const fn line(label: &'static str, action: Action) -> Button {
    Button { label, action, line: true, keys: false }
}

const fn toggle(label: &'static str) -> Button {
    Button { label, action: Action::Toggle, line: true, keys: true }
}

fn strip(lead: Lead, dot: Option<Dot>, label: &'static str, caption: impl Into<String>, kind: Caption, muted: bool) -> Strip {
    Strip { lead, dot, label, modes: false, caption: caption.into(), kind, caret: false, speaking: false, buttons: Vec::new(), mute: Some(muted) }
}

/// The strip for `f`; None: voice mode is off and there's nothing to say about it.
pub fn content(f: &Facts) -> Option<Strip> {
    let listening = matches!(f.ear, Ear::Listening { .. }) || (f.ear == Ear::Off && f.wake_capturing);
    if f.ear == Ear::Off && !f.wake_capturing && !f.speaking && !f.thinking
        && let Some(problem) = f.problem.as_ref().filter(|p| **p != Problem::Muted)
    {
        return Some(problem_strip(problem));
    }
    if listening {
        let follow_up = f.ear == Ear::Listening { follow_up: true };
        let heard = f.heard.trim();
        let mut s = if !heard.is_empty() {
            let mut s = strip(Lead::Wave, Some(Dot::Live), if follow_up { "Follow-up" } else { "Listening" }, heard, Caption::Said, f.muted);
            s.caret = true;
            // The wake listener ends its own request.
            if f.ear != Ear::Off {
                s.buttons.push(toggle("Send"));
            }
            s
        } else if follow_up {
            strip(Lead::Wave, Some(Dot::Live), "Follow-up", "Ask more, or stay quiet to end", Caption::Hint, f.muted)
        } else if f.interrupted {
            return Some(strip(Lead::Wave, Some(Dot::Live), "Interrupted", "Go ahead. The full answer stays in the chat.", Caption::Hint, f.muted));
        } else {
            strip(Lead::Wave, Some(Dot::Live), "Listening", "Say something…", Caption::Hint, f.muted)
        };
        s.modes = true;
        return Some(s);
    }
    if f.ear == Ear::Transcribing {
        return Some(strip(Lead::Spinner, None, "Finishing…", f.heard.trim(), Caption::Said, f.muted));
    }
    if let Some((text, shadow)) = &f.offer {
        let mut s = strip(Lead::Flat, Some(Dot::Warn), if *shadow { "Shadow run" } else { "For Jarvis?" }, format!("“{}”", text.trim()), Caption::Said, f.muted);
        s.buttons = vec![button("Not for me", Action::DismissOffer), line("Send to Jarvis", Action::SendOffer)];
        s.mute = None;
        return Some(s);
    }
    if f.speaking {
        let mut s = strip(Lead::Wave, Some(Dot::Live), "Speaking", f.saying.clone().unwrap_or_default(), Caption::Said, f.muted);
        s.speaking = true;
        s.buttons.push(toggle("Interrupt"));
        return Some(s);
    }
    if f.thinking {
        let step = capitalized(f.step.as_deref().unwrap_or("thinking"));
        let caption = f.secs.map_or_else(|| step.clone(), |n| format!("{step} · {}", seconds(n)));
        let mut s = strip(Lead::Spinner, None, "Thinking", caption, Caption::Plain, f.muted);
        s.buttons.push(toggle("Talk over"));
        return Some(s);
    }
    if f.muted && (f.on || f.problem == Some(Problem::Muted)) {
        return Some(strip(Lead::Flat, Some(Dot::Warn), "Muted", "Unmute to talk to Jarvis.", Caption::Plain, true));
    }
    if f.following {
        let mut s = strip(Lead::Wave, Some(Dot::Live), "Follow-up", "Ask more, or stay quiet to end", Caption::Hint, f.muted);
        s.modes = true;
        return Some(s);
    }
    f.on.then(|| strip(Lead::Flat, None, "Jarvis", "", Caption::Plain, f.muted))
}

fn problem_strip(problem: &Problem) -> Strip {
    let (lead, label, caption, buttons) = match problem {
        Problem::NoSpeech => (Lead::Flat, "Didn’t hear anything", "Check the input device, or try again.".to_string(), vec![button("Voice settings", Action::VoiceSettings), line("Try again", Action::Retry)]),
        Problem::Failed { title, text } => (Lead::Alert, *title, text.clone(), vec![button("Voice settings", Action::VoiceSettings), line("Try again", Action::Retry)]),
        Problem::MicDenied => (Lead::MicOff, "Microphone is off", "Allow winfer under Privacy & Security.".to_string(), vec![line("Open System Settings", Action::SystemSettings)]),
        Problem::Muted => unreachable!("muted is a state of the strip, not a message"),
    };
    Strip { lead, dot: None, label, modes: false, caption, kind: Caption::Plain, caret: false, speaking: false, buttons, mute: None }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

fn seconds(n: u64) -> String {
    if n < 60 { format!("{n}s") } else { format!("{}m {}s", n / 60, n % 60) }
}

/// Whether the strip or pill is up: composers hold dictation back meanwhile.
pub struct VoiceOn(pub bool);

impl Global for VoiceOn {}

/// Where voice mode shows: on Home's own chat the strip, anywhere else the title bar pill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Strip,
    Pill,
}

pub fn place(on_home: bool, thread_open: bool) -> Place {
    if on_home && !thread_open { Place::Strip } else { Place::Pill }
}

/// Development aid: `WINFER_NATIVE_VOICE=<state>` shows that state of the strip and pill with
/// made-up content, without a microphone or a voice. The states: listening, partial, transcribing,
/// thinking, speaking, followup, interrupted, muted, offer, nospeech, error, denied, modemenu.
#[cfg(debug_assertions)]
pub fn demo() -> Option<Facts> {
    let state = std::env::var("WINFER_NATIVE_VOICE").ok()?;
    let on = Facts { on: true, ..Default::default() };
    let listening = Facts { ear: Ear::Listening { follow_up: false }, ..on.clone() };
    let problem = |p| Facts { problem: Some(p), ..Default::default() };
    Some(match state.as_str() {
        "listening" | "modemenu" => listening,
        "partial" => Facts { heard: "…und wie viel Speicher ist da noch frei".into(), ..listening },
        "transcribing" => Facts { ear: Ear::Transcribing, heard: "Was für Hardware hat mein Mac?".into(), ..on },
        "thinking" => Facts { thinking: true, step: Some("Reading system info".into()), secs: Some(3), ..on },
        "speaking" => Facts { speaking: true, saying: Some("Dein Mac ist ein MacBook Pro mit 14 Zoll und M3 Pro.".into()), ..on },
        "followup" => Facts { ear: Ear::Listening { follow_up: true }, ..on },
        "interrupted" => Facts { interrupted: true, ..listening },
        "muted" => Facts { muted: true, ..on },
        "offer" => Facts { offer: Some(("Kannst du das morgen noch mal prüfen?".into(), false)), ..Default::default() },
        "nospeech" => problem(Problem::NoSpeech),
        "error" => problem(Problem::Failed { title: "Couldn’t listen", text: "Speech recognition keeps failing.".into() }),
        "denied" => problem(Problem::MicDenied),
        _ => return None,
    })
}

/// What a click in the strip or pill does.
pub type OnAction = Rc<dyn Fn(Action, &mut Window, &mut App)>;

fn click(action: Action, on: &OnAction) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let on = on.clone();
    move |e, window, cx| {
        cx.stop_propagation();
        let action = match action {
            Action::ModeMenu(_) => Action::ModeMenu(e.position()),
            other => other,
        };
        on(action, window, cx)
    }
}

/// Which level the strip's wave follows; None: it doesn't move, and asks for no frames.
pub fn level_source(s: &Strip) -> Option<Source> {
    (s.lead == Lead::Wave).then_some(if s.speaking { Source::Voice } else { Source::Mic })
}

/// The wave's box and its bars' height range.
const WAVE_W: f32 = 28.0;
const WAVE_H: f32 = 18.0;
const BAR_MIN: f32 = 3.0;

/// Seven bars: following the microphone or the voice, else flat.
fn wave(c: Colors, source: Option<Source>, id: &'static str) -> AnyElement {
    let row = || div().w(px(WAVE_W)).h(px(WAVE_H)).flex_shrink_0().flex().items_center().justify_center().gap(SP_1);
    let bar = move |h: f32| div().w(px(2.0)).h(px(BAR_MIN + h * (WAVE_H - BAR_MIN))).rounded(px(1.0));
    let Some(source) = source else {
        return row().children((0..voice_level::BARS).map(|_| bar(0.0).bg(c.subtle))).into_any_element();
    };
    // Repeats only to be drawn again each frame: the bars read the level, not the clock.
    row().with_animation(id, Animation::new(Duration::from_secs(1)).repeat().with_max_fps(60.0), move |d, _| {
        d.children(voice_level::now(source).map(|h| bar(h).bg(c.muted)))
    })
    .into_any_element()
}

fn lead(c: Colors, s: &Strip, id: &'static str) -> AnyElement {
    let boxed = |child: AnyElement| div().w(px(28.0)).h(px(18.0)).flex_shrink_0().flex().items_center().justify_center().child(child);
    match s.lead {
        Lead::Wave | Lead::Flat => wave(c, level_source(s), id),
        Lead::Spinner => boxed(crate::ui::code_view::spinner(c.muted, 12.0, id).into_any_element()).into_any_element(),
        Lead::Alert => boxed(Icon::new(IconName::TriangleAlert).size(px(14.0)).text_color(c.danger).into_any_element()).into_any_element(),
        Lead::MicOff => boxed(Icon::new(IconName::MicOff).size(px(14.0)).text_color(c.warning).into_any_element()).into_any_element(),
    }
}

fn state_label(c: Colors, s: &Strip, on: Option<&OnAction>, id: &'static str) -> Div {
    let name: AnyElement = match on.filter(|_| s.modes) {
        Some(on) => div().id(id).flex().items_center().gap(px(3.0)).px(SP_2).py(SP_1).mx(-SP_2).rounded(R_SM).cursor_pointer().hover(move |d| d.bg(c.hover))
            .tooltip(crate::ui::code_view::tip("How Jarvis listens"))
            .on_click(click(Action::ModeMenu(Point::default()), on))
            .child(s.label)
            .child(Icon::new(IconName::ChevronDown).size(px(12.0)).text_color(c.subtle))
            .into_any_element(),
        None => s.label.into_any_element(),
    };
    div().flex().flex_shrink_0().items_center().gap(SP_3).text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.fg).whitespace_nowrap()
        .when_some(s.dot, |d, dot| d.child(div().size(px(6.0)).flex_shrink_0().rounded_full().bg(if dot == Dot::Live { c.accent } else { c.warning })))
        .child(name)
}

fn caption(c: Colors, s: &Strip, id: &'static str) -> Stateful<Div> {
    let text = s.speaking.then(crate::spoken::saying).flatten().unwrap_or_else(|| s.caption.clone());
    // One line: words still coming in keep their end in sight.
    let color = match s.kind {
        Caption::Said => c.fg,
        Caption::Hint => c.subtle,
        Caption::Plain => c.muted,
    };
    let shown = if s.caret { tail(&text) } else { text.clone() };
    div().id(id).flex_1().min_w_0().flex().items_center().text_size(T_SM).text_color(color)
        .when(!text.is_empty(), |d| d.tooltip(crate::ui::code_view::tip(text)))
        .child(div().min_w_0().truncate().child(SharedString::from(shown)))
        .when(s.caret, |d| d.child(div().ml(SP_1).w(px(1.5)).h(px(12.0)).flex_shrink_0().bg(c.accent)))
}

/// The end of what's being said, so the newest words show.
fn tail(text: &str) -> String {
    const KEEP: usize = 90;
    let n = text.chars().count();
    if n <= KEEP { text.to_string() } else { format!("…{}", text.chars().skip(n - KEEP).collect::<String>()) }
}

fn icon_button(c: Colors, id: &'static str, icon: IconName, tip: &str) -> Stateful<Div> {
    crate::ui::kit::icon_button(c, id, true).tooltip(crate::ui::code_view::tip(tip.to_string())).child(Icon::new(icon).size(px(14.0)))
}

/// The strip, the top row of Home's composer card.
pub fn render_strip(c: Colors, s: &Strip, keys: Option<String>, on: OnAction) -> Div {
    let buttons = s.buttons.iter().enumerate().map(|(i, b)| {
        // Either settings is the cog alone; its name is the tooltip.
        if matches!(b.action, Action::VoiceSettings | Action::SystemSettings) {
            return crate::ui::kit::icon_button(c, ("voice-act", i), true)
                .when(b.line, |d| d.text_color(c.fg).border_1().border_color(c.border_strong))
                .tooltip(crate::ui::code_view::tip(b.label))
                .child(Icon::new(AppIcon::Gear).size(px(14.0)))
                .on_click(click(b.action, &on));
        }
        let look = if b.line { crate::ui::kit::Look::Line } else { crate::ui::kit::Look::Ghost };
        crate::ui::kit::button(c, ("voice-act", i), look)
            .h(H_BTN_SM)
            .px(px(9.0))
            .on_click(click(b.action, &on))
            .child(b.label)
            .when_some(keys.clone().filter(|_| b.keys), |d, k| {
                d.child(div().px(px(5.0)).py(SP_1).rounded(px(4.0)).bg(c.hover).border_1().border_color(c.border).text_size(px(10.0)).line_height(px(12.0)).text_color(c.subtle).child(k))
            })
    });
    let mute = s.mute.map(|muted| {
        icon_button(c, "voice-mute", if muted { IconName::MicOff } else { IconName::Mic }, if muted { "Unmute microphone" } else { "Mute microphone" })
            .when(muted, |d| d.text_color(c.warning).bg(alpha(c.warning, 0.14)))
            .on_click(click(if muted { Action::Unmute } else { Action::Mute }, &on))
    });
    div().w_full().h(px(42.0)).flex_shrink_0().flex().items_center().gap(SP_5).pl(SP_7).pr(SP_4).border_b_1().border_color(c.border)
        .debug_selector(|| "voice-strip".to_string())
        .child(lead(c, s, "voice-strip-lead"))
        .child(state_label(c, s, Some(&on), "voice-modes"))
        .child(caption(c, s, "voice-caption"))
        .child(div().flex().flex_shrink_0().items_center().gap(SP_1)
            .children(buttons)
            .children(mute)
            .child(icon_button(c, "voice-close", IconName::X, "End voice (Esc)").on_click(click(Action::Close, &on))))
}

/// Voice mode seen from another view: its state, what's being said, and ×. A click goes Home.
pub fn render_pill(c: Colors, s: &Strip, go_home: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static, on: OnAction) -> Stateful<Div> {
    div().id("voice-pill").h(px(28.0)).max_w(px(320.0)).flex_shrink_0().flex().items_center().gap(SP_4).pl(SP_4).pr(SP_1).rounded(R_MD)
        .border_1().border_color(c.border_strong).bg(c.panel).cursor_pointer()
        // The title bar drags the window.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(go_home)
        .child(lead(c, s, "voice-pill-lead"))
        .child(state_label(c, s, None, "voice-pill-state"))
        .child(div().flex().min_w_0().max_w(px(170.0)).text_size(T_XS).child(caption(c, s, "voice-pill-caption")))
        .child(icon_button(c, "voice-pill-close", IconName::X, "End voice (Esc)").on_click(click(Action::Close, &on)))
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's `test` would stand in for the built-in one.
    use super::{Action, Ear, Facts, Lead, Place, Problem, Source, content, level_source, place, quiet_problem};

    fn facts() -> Facts {
        Facts { on: true, ..Default::default() }
    }

    fn shown(f: Facts) -> (&'static str, String, Vec<&'static str>) {
        let s = content(&f).expect("a strip");
        (s.label, s.caption, s.buttons.iter().map(|b| b.label).collect())
    }

    #[test]
    fn each_state_has_its_label_caption_and_action() {
        assert_eq!(content(&Facts::default()), None);
        let listening = Facts { ear: Ear::Listening { follow_up: false }, ..facts() };
        assert_eq!(shown(listening.clone()), ("Listening", "Say something…".into(), vec![]));
        assert!(content(&listening).unwrap().modes);
        assert_eq!(shown(Facts { heard: "and the memory".into(), ..listening.clone() }), ("Listening", "and the memory".into(), vec!["Send"]));
        // The wake listener's request ends by itself.
        assert_eq!(shown(Facts { wake_capturing: true, heard: "open it".into(), ..facts() }), ("Listening", "open it".into(), vec![]));
        assert_eq!(shown(Facts { ear: Ear::Listening { follow_up: true }, ..facts() }), ("Follow-up", "Ask more, or stay quiet to end".into(), vec![]));
        assert_eq!(shown(Facts { following: true, ..facts() }).0, "Follow-up");
        assert_eq!(shown(Facts { interrupted: true, ..listening }), ("Interrupted", "Go ahead. The full answer stays in the chat.".into(), vec![]));
        assert_eq!(shown(Facts { ear: Ear::Transcribing, heard: "what's up".into(), ..facts() }), ("Finishing…", "what's up".into(), vec![]));
        assert_eq!(shown(Facts { thinking: true, step: Some("reading system info".into()), secs: Some(3), ..facts() }), ("Thinking", "Reading system info · 3s".into(), vec!["Talk over"]));
        assert_eq!(shown(Facts { speaking: true, thinking: true, saying: Some("It has 36 GB.".into()), ..facts() }), ("Speaking", "It has 36 GB.".into(), vec!["Interrupt"]));
        let muted = Facts { muted: true, ..facts() };
        assert_eq!(shown(muted.clone()), ("Muted", "Unmute to talk to Jarvis.".into(), vec![]));
        assert_eq!(content(&muted).unwrap().mute, Some(true));
        // Pressed the button while muted, no conversation going on.
        assert_eq!(shown(Facts { muted: true, problem: Some(Problem::Muted), ..Default::default() }).0, "Muted");
        assert_eq!(content(&Facts { problem: Some(Problem::Muted), ..Default::default() }), None, "unmuted since");
        let offer = Facts { offer: Some(("check it tomorrow".into(), false)), ..Default::default() };
        assert_eq!(shown(offer), ("For Jarvis?", "“check it tomorrow”".into(), vec!["Not for me", "Send to Jarvis"]));
    }

    #[test]
    fn problems_carry_their_own_actions() {
        let of = |problem| shown(Facts { problem: Some(problem), ..Default::default() });
        assert_eq!(of(Problem::NoSpeech), ("Didn’t hear anything", "Check the input device, or try again.".into(), vec!["Voice settings", "Try again"]));
        assert_eq!(of(Problem::Failed { title: "Couldn’t listen", text: "Speech recognition keeps failing.".into() }), ("Couldn’t listen", "Speech recognition keeps failing.".into(), vec!["Voice settings", "Try again"]));
        let denied = Facts { problem: Some(Problem::MicDenied), ..Default::default() };
        assert_eq!(shown(denied.clone()), ("Microphone is off", "Allow winfer under Privacy & Security.".into(), vec!["Open System Settings"]));
        let s = content(&denied).unwrap();
        assert_eq!((s.lead, s.buttons[0].action), (Lead::MicOff, Action::SystemSettings));
        // A new capture replaces the message.
        assert_eq!(shown(Facts { ear: Ear::Listening { follow_up: false }, ..denied }).0, "Listening");
    }

    #[test]
    fn silence_is_reported_only_for_a_request_the_user_started() {
        assert_eq!(quiet_problem(false, false), Some(Problem::NoSpeech));
        assert_eq!(quiet_problem(true, false), None, "a quiet follow-up window just closes");
        assert_eq!(quiet_problem(false, true), None);
    }

    #[test]
    fn speaking_caption_follows_the_sentence() {
        let of = |saying: &str| shown(Facts { speaking: true, saying: Some(saying.into()), ..facts() }).1;
        assert_eq!(of("Your Mac is a MacBook Pro."), "Your Mac is a MacBook Pro.");
        assert_eq!(of("It has 36 GB."), "It has 36 GB.");
        assert!(content(&Facts { speaking: true, ..facts() }).unwrap().speaking, "the view reads the sentence as it's said");
    }

    #[test]
    fn the_wave_follows_a_level_only_while_listening_or_speaking() {
        let source = |f: Facts| content(&f).and_then(|s| level_source(&s));
        let listening = Facts { ear: Ear::Listening { follow_up: false }, ..facts() };
        assert_eq!(source(listening.clone()), Some(Source::Mic));
        assert_eq!(source(Facts { heard: "open it".into(), ..listening.clone() }), Some(Source::Mic));
        assert_eq!(source(Facts { interrupted: true, ..listening }), Some(Source::Mic));
        assert_eq!(source(Facts { ear: Ear::Listening { follow_up: true }, ..facts() }), Some(Source::Mic));
        assert_eq!(source(Facts { following: true, ..facts() }), Some(Source::Mic));
        assert_eq!(source(Facts { wake_capturing: true, ..facts() }), Some(Source::Mic));
        assert_eq!(source(Facts { speaking: true, ..facts() }), Some(Source::Voice));
        // Everything else stands still and asks for no frames.
        assert_eq!(source(facts()), None, "idle");
        assert_eq!(source(Facts { thinking: true, ..facts() }), None, "thinking keeps its spinner");
        assert_eq!(source(Facts { ear: Ear::Transcribing, ..facts() }), None);
        assert_eq!(source(Facts { muted: true, ..facts() }), None);
        assert_eq!(source(Facts { offer: Some(("later".into(), false)), ..Default::default() }), None);
        assert_eq!(source(Facts { problem: Some(Problem::NoSpeech), ..Default::default() }), None);
    }

    #[test]
    fn strip_on_home_pill_elsewhere() {
        assert_eq!(place(true, false), Place::Strip);
        assert_eq!(place(true, true), Place::Pill, "a task's chat has no strip");
        assert_eq!(place(false, false), Place::Pill);
    }
}
