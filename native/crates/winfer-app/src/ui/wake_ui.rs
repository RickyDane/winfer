//! The wake phrase in the app: runs the listener (`crate::wake`) while Settings → Voice has it on,
//! hands the request after "Hey Jarvis" to Jarvis (`voice_ui`: Home's conductor hears it), and
//! shows what it's doing in the title bar. Listening continuously uses the same listener
//! (`listen_ui` decides about what it hears).

use crate::theme::T_XS;
use super::*;
use crate::listen::Mode;
use crate::wake::{self, Event, detect};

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

/// What a listener runs with; a change starts another.
#[derive(Clone, PartialEq)]
struct Wanted {
    language: &'static str,
    phrase: String,
    /// The microphone's name (`None`: the system's default).
    input_device: Option<String>,
    /// The quiet that ends a request.
    pause: std::time::Duration,
    continuous: bool,
    /// For a transcript (`transcripts_ui`): it hears everything, whatever the listening mode.
    recording: bool,
}

#[derive(Default)]
pub(super) struct WakeUi {
    state: WakeState,
    /// What the running listener runs with.
    running: Option<Wanted>,
    epoch: u64,
    /// It failed: off until the setting is switched off and on (or the phrase, language or
    /// microphone changes).
    failed: Option<Wanted>,
    /// The phrase was heard and its request is still coming.
    woke: bool,
    /// Continuous listening barged in over playback; waiting for the utterance or `Released`.
    barged: bool,
    heard: String,
}

impl Root {
    pub(super) fn wake_phrase(&self, cx: &App) -> String {
        self.state.read(cx).rest.get("voice").and_then(|v| v["wakeWordText"].as_str()).map(str::trim).filter(|p| !p.is_empty()).unwrap_or(detect::DEFAULT_PHRASE).to_string()
    }

    /// Starts or stops the listener to match the settings (cheap; called on every render).
    pub(super) fn sync_wake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.read(cx).hydrated {
            return;
        }
        let muted = self.desktop_prefs(cx).muted;
        crate::voice::mic::set_muted(muted);
        // Its last sentence is still on its way; `Ended` comes next.
        if self.transcripts.stopping() {
            return;
        }
        let recording = self.transcripts.recording();
        let mode = self.listen_mode(cx);
        // Muted always wins; a call or screen sharing holds it back too, unless the user has it
        // transcribed.
        let on = !muted && if recording { wake::can_record() } else { wake::supported() && mode != Mode::Push && self.listen_held().is_none() };
        let input_device = self.state.read(cx).rest.get("voice").and_then(|v| v["inputDevice"].as_str()).map(str::trim).filter(|d| !d.is_empty()).map(str::to_string);
        let wanted = Wanted { phrase: self.wake_phrase(cx), language: self.speech_language(cx), input_device, pause: if recording { super::transcripts_ui::PAUSE } else { self.end_pause(cx) }, continuous: recording || mode == Mode::Continuous, recording };
        if !on || self.wake.failed.as_ref().is_some_and(|f| *f != wanted) {
            self.wake.failed = None;
        }
        let want = (on && self.wake.failed.is_none()).then_some(wanted);
        if want == self.wake.running {
            return;
        }
        // A recording that failed is still writing down what it heard: its `Ended` ends the
        // transcript, and would count as an old listener's after the epoch changes.
        if recording && self.wake.failed.is_some() && self.wake.failed == self.wake.running {
            return;
        }
        self.wake.epoch += 1;
        self.wake.woke = false;
        self.wake.barged = false;
        self.wake.heard.clear();
        match want {
            Some(wanted) => self.start_wake(wanted, window, cx),
            None => {
                wake::stop();
                self.wake.running = None;
                self.wake.state = WakeState::Off;
            }
        }
        cx.notify();
    }

    fn start_wake(&mut self, wanted: Wanted, window: &mut Window, cx: &mut Context<Self>) {
        let epoch = self.wake.epoch;
        let (tx, rx) = async_channel::unbounded();
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_WAKE_LOG").is_some() {
            eprintln!("[wake] listening for {:?} ({}) on {:?}", wanted.phrase, wanted.language, wanted.input_device);
        }
        crate::dictation::set_context(&self.speech_terms(cx));
        self.warm_acks(cx);
        wake::start(&wanted.phrase, wanted.language, wanted.input_device.as_deref(), wanted.pause, wanted.continuous, wanted.recording, tx);
        let recording = wanted.recording;
        self.wake.running = Some(wanted);
        self.wake.state = WakeState::Starting;
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                let ended = ev == Event::Ended;
                if this.update_in(cx, |this, window, cx| this.on_wake(epoch, recording, ev, window, cx)).is_err() {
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

    /// `recording`: the listener was started for a transcript.
    fn on_wake(&mut self, epoch: u64, recording: bool, ev: Event, window: &mut Window, cx: &mut Context<Self>) {
        if epoch != self.wake.epoch {
            // Replaced (muted, another microphone): what it heard last still belongs to the transcript.
            if let Event::Utterance(u) = &ev
                && recording
            {
                self.transcript_add(u, cx);
            }
            return;
        }
        // Development aid: follow the listener in the terminal.
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_WAKE_LOG").is_some() && !matches!(ev, Event::Utterance(_)) {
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
            // Playback stopped; nothing is handed on unless a request follows.
            Event::BargeIn => {
                if self.wake.running.as_ref().is_some_and(|w| w.continuous) || self.voice_active_turn() {
                    self.wake.barged = true;
                } else {
                    self.wake.state = WakeState::Heard;
                }
                self.voice_wake_barge_in();
            }
            Event::Released => {
                self.wake.barged = false;
                if !self.wake.woke {
                    self.wake.state = WakeState::Waiting;
                    self.voice_capture_empty(cx);
                }
            }
            Event::Woke { request, interrupted } => {
                self.wake.state = WakeState::Heard;
                self.wake.woke = true;
                self.wake.barged = false;
                self.voice_woke(&request, interrupted, cx);
                self.wake.heard = request;
            }
            Event::Heard(text) => {
                self.voice_hearing(&text, cx);
                self.wake.heard = text;
            }
            Event::Request(text) => self.wake_request(Some(text), window, cx),
            Event::Utterance(u) => {
                self.wake.barged = false;
                if recording {
                    self.transcript_heard(u, cx);
                } else {
                    self.listen_heard(u, cx);
                }
            }
            Event::Error(text) => {
                self.wake.failed = self.wake.running.clone();
                if recording {
                    self.toast_err("Transcribing stopped", text, cx);
                } else {
                    self.voice_failed("Couldn’t listen", text, cx);
                }
            }
            Event::Ended => {
                // Not stopped by us (that changes the epoch first): it gave up.
                self.wake.failed = self.wake.failed.take().or_else(|| self.wake.running.clone());
                self.wake.running = None;
                self.wake.state = WakeState::Off;
                self.wake.woke = false;
                self.wake.barged = false;
                if recording {
                    self.transcribing_ended(cx);
                }
            }
        }
        cx.notify();
    }

    /// The listener that's running does so for a transcript.
    pub(super) fn wake_recording(&self) -> bool {
        self.wake.running.as_ref().is_some_and(|w| w.recording)
    }

    /// Why the listener hears nothing for now, if it's paused.
    pub(super) fn wake_paused(&self) -> Option<String> {
        match &self.wake.state {
            WakeState::Paused(why) if why.is_empty() => Some("winfer is using the microphone for something else".into()),
            WakeState::Paused(why) => Some(why.clone()),
            _ => None,
        }
    }

    /// "Try again" in the strip: a listener that gave up is started anew.
    pub(super) fn wake_retry(&mut self) {
        self.wake.failed = None;
    }

    /// The request after the phrase is over (`None`: cut short, with what was heard so far): to
    /// Jarvis, which hands it to Home.
    fn wake_request(&mut self, text: Option<String>, _window: &mut Window, cx: &mut Context<Self>) {
        let was_heard = self.wake.state == WakeState::Heard;
        let was_barged = std::mem::take(&mut self.wake.barged);
        if was_heard {
            self.wake.state = WakeState::Waiting;
        }
        let heard = std::mem::take(&mut self.wake.heard);
        // A barge-in without the phrase is never handed on.
        if !std::mem::take(&mut self.wake.woke) {
            if was_heard || was_barged {
                self.voice_capture_empty(cx);
            }
            return;
        }
        let text = text.unwrap_or(heard);
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_WAKE_LOG").is_some() {
            eprintln!("[wake] request: {text:?}");
        }
        self.voice_submit(&text, cx);
    }

    /// The phrase was heard and its request is being heard.
    pub(super) fn wake_hearing(&self) -> bool {
        self.wake.state == WakeState::Heard
    }

    /// The wake or continuous listener is actively capturing a request/barge-in.
    pub(super) fn wake_capturing(&self) -> bool {
        self.wake.state == WakeState::Heard || self.wake.barged
    }

    /// The title bar's badge: what the listener is doing, or that the microphone is muted.
    pub(super) fn render_wake_badge(&self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        if crate::voice::mic::muted() {
            return Some(
                crate::ui::kit::btn(c, "mute-badge", crate::ui::kit::Look::Warn, crate::ui::kit::Size::Md, true)
                    .bg(crate::theme::alpha(c.warning, 0.1))
                    .tooltip(crate::ui::code_view::tip("winfer doesn't open the microphone. Click to unmute."))
                    .on_click(cx.listener(|this, _, window, cx| this.set_mic_muted(false, window, cx)))
                    .child(Icon::new(IconName::MicOff).size(crate::theme::ICON_SM))
                    .child("Muted")
                    .into_any_element(),
            );
        }
        if let Some(why) = self.listen_held() {
            let tip = format!("Not listening on its own: {why}");
            return Some(badge(c, "Paused".into(), tip, c.subtle, c.warning, cx));
        }
        // A transcript has its own badge.
        let running = self.wake.running.as_ref().filter(|w| !w.recording)?;
        let (phrase, continuous) = (running.phrase.clone(), running.continuous);
        let (label, tip, color, dot) = match &self.wake.state {
            WakeState::Off => return None,
            WakeState::Starting => ("Starting…".to_string(), "Starting the wake phrase listener".to_string(), c.subtle, c.subtle),
            WakeState::Waiting if continuous => {
                let (label, tip) = if self.listen_prefs(cx).shadowing(super::home::now_secs()) {
                    ("Shadow run", "Listening continuously, in the shadow: Jarvis only shows when he would have answered")
                } else if self.listen_offer_only() {
                    ("Offers only", "Listening continuously; after several corrections Jarvis only offers what he hears")
                } else {
                    ("Listening", "Listening continuously on this Mac; nothing leaves it unless it's meant for Jarvis")
                };
                (label.to_string(), tip.to_string(), c.subtle, c.success)
            }
            WakeState::Waiting => (format!("“{phrase}”"), format!("Listening for “{phrase}” on this Mac (nothing leaves it until you say it)"), c.subtle, c.success),
            WakeState::Heard => ("Listening…".to_string(), "Heard the wake phrase: say what you need".to_string(), c.accent, c.accent),
            WakeState::Paused(why) if why.is_empty() => ("Paused".to_string(), "Not listening for the wake phrase while winfer uses the microphone".to_string(), c.subtle, c.border_strong),
            WakeState::Paused(why) => ("Paused".to_string(), format!("Not listening for the wake phrase: {why}"), c.subtle, c.warning),
        };
        Some(badge(c, label, tip, color, dot, cx))
    }
}

fn badge(c: Colors, label: String, tip: String, color: Hsla, dot: Hsla, cx: &mut Context<Root>) -> AnyElement {
    div().id("wake-badge").flex().items_center().gap_1p5().rounded_md().px_1p5().py_1().text_size(T_XS).text_color(color).cursor_pointer()
        .hover(move |d| d.bg(c.hover).text_color(c.fg))
        .tooltip(crate::ui::code_view::tip(tip))
        .on_click(cx.listener(|this, _, window, cx| this.execute(Command::Settings(Some("voice".into())), window, cx)))
        .child(div().size_1p5().rounded_full().bg(dot))
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use crate::wake::detect::{Action, DEFAULT_PHRASE, Detector};

    #[test]
    fn bare_wake_activation_ignores_wake_reply_echo_and_accepts_following_request() {
        let mut detector = Detector::new(DEFAULT_PHRASE);
        // Bare wake activation emits empty request -> triggers spoken::wake_reply.
        assert_eq!(detector.text(1, "Hey Jarvis", false), Some(Action::Woke(String::new())));
        // Jarvis replies "Hmm?" / "Yes, sir?" / "Hm?" / "Ja, Sir?": mic echo is filtered out.
        assert_eq!(detector.text(1, "Hey Jarvis Hmm?", false), None);
        assert_eq!(detector.text(1, "Hey Jarvis Yes, sir?", false), None);
        assert_eq!(detector.text(1, "Hey Jarvis Ja, Sir?", false), None);
        // User's real command after the wake reply is captured cleanly.
        assert_eq!(detector.text(1, "Hey Jarvis Yes, sir? check my calendar", false), Some(Action::Heard("check my calendar".into())));
    }
}
