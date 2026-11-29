//! The wake phrase in the app: runs the listener (`crate::wake`) while Settings → Voice has it on,
//! hands the request after "Hey Jarvis" to live voice (or, without live voice, to Home's
//! conductor, as if dictated and sent), ends the live conversations it started once they go
//! quiet, and shows what it's doing in the title bar.

use super::commands::ViewTarget;
use super::*;
use crate::wake::{self, Event, detect};
use std::time::Instant;

/// A live conversation the wake phrase started ends after this long without anything said.
const IDLE_AFTER: Duration = Duration::from_secs(25);

#[derive(Clone, Default, PartialEq)]
pub(super) enum WakeState {
    #[default]
    Off,
    Starting,
    Waiting,
    /// Heard the phrase; hearing the request.
    Heard,
    /// Not listening for now, and why ("" when winfer has the microphone itself).
    Paused(String),
}

/// Where the request after the phrase goes.
#[derive(Clone, Copy, PartialEq)]
enum Target {
    Live,
    Conductor,
}

#[derive(Default)]
pub(super) struct WakeUi {
    state: WakeState,
    /// The phrase the running listener listens for.
    running: Option<String>,
    epoch: u64,
    /// It failed: off until the setting is switched off and on (or the phrase changes).
    failed: Option<String>,
    target: Option<Target>,
    /// The wake started live voice (rather than finding it on and muted).
    started_live: bool,
    heard: String,
    /// Held while live voice has the microphone (on and not muted).
    live_pause: Option<wake::Pause>,
    /// The live conversation the wake started, to end once idle.
    idle: Option<detect::Idle>,
}

impl Root {
    fn wake_phrase(&self, cx: &App) -> String {
        self.state.read(cx).rest.get("voice").and_then(|v| v["wakeWordText"].as_str()).map(str::trim).filter(|p| !p.is_empty()).unwrap_or(detect::DEFAULT_PHRASE).to_string()
    }

    /// Starts or stops the listener to match the settings (cheap; called on every render).
    pub(super) fn sync_wake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.read(cx).hydrated {
            return;
        }
        let on = wake::supported() && self.rest_bool("voice", "wakeWord", false, cx);
        let phrase = self.wake_phrase(cx);
        if !on || self.wake.failed.as_ref().is_some_and(|p| *p != phrase) {
            self.wake.failed = None;
        }
        let want = (on && self.wake.failed.is_none()).then_some(phrase);
        if want == self.wake.running {
            return;
        }
        self.wake.epoch += 1;
        self.wake.target = None;
        self.wake.heard.clear();
        match want {
            Some(phrase) => self.start_wake(phrase, window, cx),
            None => {
                wake::stop();
                self.wake.running = None;
                self.wake.state = WakeState::Off;
            }
        }
        cx.notify();
    }

    fn start_wake(&mut self, phrase: String, window: &mut Window, cx: &mut Context<Self>) {
        let epoch = self.wake.epoch;
        let (tx, rx) = async_channel::unbounded();
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_WAKE_LOG").is_some() {
            eprintln!("[wake] listening for {phrase:?}");
        }
        wake::start(&phrase, tx);
        self.wake.running = Some(phrase);
        self.wake.state = WakeState::Starting;
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                let ended = ev == Event::Ended;
                if this.update_in(cx, |this, window, cx| this.on_wake(epoch, ev, window, cx)).is_err() {
                    wake::stop();
                    break;
                }
                if ended {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_wake(&mut self, epoch: u64, ev: Event, window: &mut Window, cx: &mut Context<Self>) {
        if epoch != self.wake.epoch {
            return;
        }
        // Development aid: follow the listener in the terminal.
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_WAKE_LOG").is_some() {
            eprintln!("[wake] {ev:?}");
        }
        match ev {
            Event::Waiting => {
                // Back from a pause in the middle of a request: what was heard of it counts.
                self.wake_request(None, window, cx);
                self.wake.state = WakeState::Waiting;
            }
            Event::Paused(why) => {
                self.wake_request(None, window, cx);
                self.wake.state = WakeState::Paused(why);
            }
            // Playback stopped; nothing is handed on unless the phrase follows (then `Woke`).
            Event::BargeIn => self.wake.state = WakeState::Heard,
            Event::Released => {
                if self.wake.target.is_none() {
                    self.wake.state = WakeState::Waiting;
                }
            }
            Event::Woke { request } => {
                self.wake.state = WakeState::Heard;
                self.wake.heard = request;
                let was_on = self.live_voice_on();
                self.wake.target = Some(if self.voice_for_wake_ok(window, cx) { Target::Live } else { Target::Conductor });
                self.wake.started_live = !was_on && self.wake.target == Some(Target::Live);
                if self.wake.started_live {
                    self.wake.idle = Some(detect::Idle::new(Instant::now(), IDLE_AFTER));
                }
            }
            Event::Heard(text) => self.wake.heard = text,
            Event::Request(text) => self.wake_request(Some(text), window, cx),
            Event::Error(text) => {
                self.wake.failed = self.wake.running.clone();
                self.toast_action(format!("Wake phrase: {text}"), "Open settings", Command::Settings(Some("voice".into())), cx);
            }
            Event::Ended => {
                // Not stopped by us (that changes the epoch first): it gave up.
                self.wake.failed = self.wake.failed.take().or_else(|| self.wake.running.clone());
                self.wake.running = None;
                self.wake.state = WakeState::Off;
                self.wake.target = None;
            }
        }
        self.sync_wake_pause();
        cx.notify();
    }

    /// Live voice when it can start without asking for anything.
    fn voice_for_wake_ok(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        (self.live_voice_on() || self.voice_can_start(cx)) && self.voice_for_wake(window, cx)
    }

    /// The request after the phrase is over (`None`: cut short, with what was heard so far).
    fn wake_request(&mut self, text: Option<String>, _window: &mut Window, cx: &mut Context<Self>) {
        if self.wake.state == WakeState::Heard {
            self.wake.state = WakeState::Waiting;
        }
        let heard = std::mem::take(&mut self.wake.heard);
        // No target: a barge-in without the phrase, or the user took over live voice by hand.
        let Some(target) = self.wake.target.take() else { return };
        let text = text.unwrap_or(heard);
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_WAKE_LOG").is_some() {
            let to = if detect::dismissal(&text) { "nobody (a dismissal)" } else if target == Target::Live && self.live_voice_on() { "live voice" } else { "Home" };
            eprintln!("[wake] request for {to}: {text:?}");
        }
        // "Hey Jarvis, stop": the playback stopped on the wake already; that was all.
        if detect::dismissal(&text) {
            if target == Target::Live && self.live_voice_on() {
                if self.wake.started_live {
                    self.stop_voice(cx);
                } else {
                    self.voice_unhear(cx);
                }
            }
            return;
        }
        if target == Target::Live && self.live_voice_on() {
            self.voice_heard(text, cx);
            return;
        }
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        // As if dictated into Home's chat and sent.
        match self.conductor(cx) {
            Ok(model) => {
                model.update(cx, |m, cx| m.submit(&text, None, cx));
                if self.state.read(cx).view() != View::Home {
                    let short: String = text.chars().take(80).collect();
                    self.toast_action(format!("Sent to Home: “{short}”"), "Open Home", Command::View(ViewTarget::Set(View::Home)), cx);
                }
            }
            Err(e) => self.toast(format!("Couldn't hand that to Home: {e}"), cx),
        }
    }

    /// The listener lets go of the microphone while live voice uses it.
    pub(super) fn sync_wake_pause(&mut self) {
        let want = self.live_voice_on() && !self.voice_muted();
        if want != self.wake.live_pause.is_some() {
            self.wake.live_pause = want.then(wake::pause);
        }
    }

    /// Live voice stopped: whatever the wake started is over.
    pub(super) fn wake_forget_idle(&mut self) {
        self.wake.idle = None;
    }

    /// The user took live voice off mute by hand while a request was being heard: it's theirs.
    pub(super) fn wake_abandon(&mut self) {
        if self.wake.target == Some(Target::Live) {
            self.wake.target = None;
        }
    }

    /// Live voice did something: the conversation isn't idle.
    pub(super) fn wake_touch(&mut self) {
        if let Some(idle) = self.wake.idle.as_mut() {
            idle.touch(Instant::now());
        }
    }

    /// Once a second: ends the live conversation the wake started once it has gone quiet.
    pub(super) fn tick_wake(&mut self, cx: &mut Context<Self>) {
        if self.wake.idle.is_none() {
            return;
        }
        if !self.live_voice_on() {
            self.wake.idle = None;
            return;
        }
        // An answer can go on playing long after the model finished it.
        let busy = self.voice_busy() || crate::playback::is_playing() || crate::spoken::live_active() || self.wake.target.is_some() || self.orchestrator_step(cx).is_some();
        if self.wake.idle.as_mut().is_some_and(|i| i.expired(Instant::now(), busy)) {
            self.wake.idle = None;
            self.stop_voice(cx);
        }
    }

    /// The title bar's badge: what the listener is doing.
    pub(super) fn render_wake_badge(&self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let phrase = self.wake.running.clone()?;
        let (label, tip, color, dot) = match &self.wake.state {
            WakeState::Off => return None,
            WakeState::Starting => ("Starting…".to_string(), "Starting the wake phrase listener".to_string(), c.subtle, c.subtle),
            WakeState::Waiting => (format!("“{phrase}”"), format!("Listening for “{phrase}” on this Mac (nothing leaves it until you say it)"), c.subtle, c.success),
            WakeState::Heard => ("Listening…".to_string(), "Heard the wake phrase: say what you need".to_string(), c.accent, c.accent),
            WakeState::Paused(why) if why.is_empty() => ("Paused".to_string(), "Not listening for the wake phrase while winfer uses the microphone".to_string(), c.subtle, c.border_strong),
            WakeState::Paused(why) => ("Paused".to_string(), format!("Not listening for the wake phrase: {why}"), c.subtle, c.warning),
        };
        if self.live_voice_on() && !self.voice_muted() {
            return None;
        }
        Some(
            div().id("wake-badge").flex().items_center().gap_1p5().rounded_md().px_1p5().py_1().text_size(px(11.0)).text_color(color).cursor_pointer()
                .hover(move |d| d.bg(c.hover).text_color(c.fg))
                .tooltip(crate::ui::code_view::tip(tip))
                .on_click(cx.listener(|this, _, window, cx| this.execute(Command::Settings(Some("voice".into())), window, cx)))
                .child(div().size_1p5().rounded_full().bg(dot))
                .child(label)
                .into_any_element(),
        )
    }

    /// While a request for Home is being heard: what's heard so far, above the bottom edge.
    pub(super) fn render_wake_hud(&self, c: &Colors, _cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.wake.state != WakeState::Heard || self.wake.target != Some(Target::Conductor) {
            return None;
        }
        let c = *c;
        let heard = if self.wake.heard.is_empty() { "Listening…".to_string() } else { self.wake.heard.clone() };
        Some(
            div().absolute().bottom(px(16.0)).left_0().right_0().flex().justify_center()
                .child(
                    div().id("wake-hud").max_w(px(460.0)).flex().items_center().gap_2().rounded_xl().border_1().border_color(c.edge).bg(c.raised).shadow_lg().px_3().py_2().occlude()
                        .child(Icon::new(IconName::Mic).size(px(15.0)).text_color(c.accent))
                        .child(div().flex_1().min_w_0().text_size(px(12.5)).text_color(c.fg).whitespace_normal().child(heard))
                        .child(div().text_size(px(11.0)).text_color(c.subtle).child("for Home")),
                )
                .into_any_element(),
        )
    }
}
