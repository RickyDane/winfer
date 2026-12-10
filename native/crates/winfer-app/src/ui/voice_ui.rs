//! Jarvis in the app: the ears and the mouth of Home's orchestrator, which is the only brain.
//! A request (the wake phrase, the shortcut, the title bar's wave button, or the follow-up window
//! after an answer) is heard on the device (or by OpenAI's transcription, if chosen), handed to
//! Home's conductor as the user's message (shown in its chat at once), acknowledged aloud, and
//! Home's reply is spoken in the Fish voice while it's written. The strip on Home's composer (and
//! the title bar pill elsewhere, `voice_strip.rs`) shows what it's doing.

use super::menu::{Badge, MenuItem};
use super::voice_strip::{self, Action, Ear, Facts, Place, Problem, Strip, VoiceOn, quiet_problem};
use super::voice_tools;
use super::*;
use crate::backend;
use crate::listen::Authority;
use crate::voice::ears::{self, End, EnergyEndpoint, FollowUp, TextEndpoint};
use crate::voice::CONDUCTOR;
use crate::voice::stream::{Conversation, Origin};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// What the ears and the conversation are at, for the desktop bubble.
pub(super) struct VoiceFacts {
    pub listening: bool,
    pub transcribing: bool,
    /// A request's answer is still being written.
    pub waiting: bool,
    pub heard: String,
    pub asked: Option<String>,
    pub answered: Option<String>,
}

/// What pressing the voice shortcut, wave button, or bubble does in the current `VoiceUi` state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToggleAction {
    StartListening,
    FinishCapture,
    Ignore,
}

/// macOS's Privacy & Security → Microphone pane.
const MIC_SETTINGS: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";

/// How long after Jarvis speaks a wake reply ("Hmm?" / "Yes, sir?") STT echo of that phrase is stripped.
const WAKE_REPLY_ECHO_WINDOW: Duration = Duration::from_secs(15);

impl VoiceUi {
    /// Decides what `toggle_voice` does: while idle, thinking, working, or speaking it starts
    /// listening (steering if a turn is running); while actively listening (or mid-utterance in
    /// follow-up) it finishes capture and sends; while transcribing it waits.
    fn toggle_action(&self) -> ToggleAction {
        match self.ear {
            Ear::Listening { follow_up: false } => ToggleAction::FinishCapture,
            Ear::Listening { follow_up: true } if !self.heard.trim().is_empty() => ToggleAction::FinishCapture,
            Ear::Transcribing => ToggleAction::Ignore,
            Ear::Off | Ear::Listening { follow_up: true } => ToggleAction::StartListening,
        }
    }

    /// Whether a voice turn is actively running (thinking, working, streaming, or still speaking
    /// before the post-answer follow-up window opens).
    fn active_turn(&self, audible: bool) -> bool {
        self.talk.open() || self.follow.armed() || (self.active && audible)
    }

    /// Whether `voice_start_listening` should silence playback before starting capture: never
    /// cuts off a brief wake reply ("Hmm?" / "Yes, sir?" / "Hm?" / "Ja, Sir?") that just started.
    fn should_silence_on_start_listening(&self, follow_up: bool, wake_reply_active: bool) -> bool {
        !follow_up && !wake_reply_active
    }

    /// Only speak a wake reply when the wake phrase wasn't already followed by a request in the
    /// same breath (otherwise `voice_request` -> `spoken::ack` handles it without double-speaking).
    fn should_play_wake_reply(request: &str) -> bool {
        !request.chars().any(char::is_alphanumeric)
    }

    fn wake_reply_recent(&self, now: Instant, wake_reply_active: bool) -> bool {
        wake_reply_active || self.wake_replied_at.is_some_and(|at| now.duration_since(at) < WAKE_REPLY_ECHO_WINDOW)
    }

    fn filter_wake_echo<'a>(&self, text: &'a str, now: Instant, wake_reply_active: bool) -> std::borrow::Cow<'a, str> {
        if self.wake_reply_recent(now, wake_reply_active) {
            std::borrow::Cow::Owned(crate::spoken::strip_wake_reply_echo(text))
        } else {
            std::borrow::Cow::Borrowed(text)
        }
    }
}
#[derive(Default)]
pub(super) struct VoiceUi {
    ear: Ear,
    /// What's heard of the request so far, and what was last asked and answered.
    heard: String,
    asked: Option<String>,
    answered: Option<String>,
    /// The capture in progress (an older one's late events are ignored).
    epoch: u64,
    endpoint: Option<TextEndpoint>,
    /// The wake listener lets go of the microphone while a capture of ours runs.
    pause: Option<crate::wake::Pause>,
    /// Dictation in auto is over and its final text is awaited.
    settling: bool,
    /// OpenAI capture: set to stop recording early.
    stop_recording: Option<Arc<AtomicBool>>,
    /// The voice requests in Home's chat and the answer being spoken.
    talk: Conversation,
    /// The barge-in mark and speaker session of the voice turn being answered.
    mark: u64,
    session: u64,
    follow: FollowUp,
    /// What went wrong, shown in the strip until acted on, closed or listened over.
    problem: Option<Problem>,
    /// The capture in progress is a follow-up window's.
    capture_follow_up: bool,
    /// A conversation is going on (from the first request until it's all said and the follow-up
    /// window closed): the strip shows, and Home's replies to events are spoken.
    active: bool,
    /// True when the current listening/wake/barge-in capture silenced active speech playback, so
    /// saying nothing (quiet timeout / bare wake / released barge-in) cuts the interrupted reply.
    interrupted_speech: bool,
    /// When Jarvis last spoke a wake-activation reply ("Hmm?" / "Yes, sir?" / "Hm?" / "Ja, Sir?").
    wake_replied_at: Option<Instant>,
}

impl Root {
    pub(super) fn voice_setting(&self, key: &str, cx: &App) -> String {
        self.state.read(cx).rest.get("voice").and_then(|v| v[key].as_str()).unwrap_or_default().trim().to_string()
    }

    /// The speech language (see `dictation::language`).
    pub(super) fn speech_language(&self, cx: &App) -> &'static str {
        crate::dictation::language(&self.voice_setting("language", cx))
    }

    fn fish_voices(&self, cx: &App) -> crate::spoken::Voices {
        crate::spoken::Voices::from_settings(self.state.read(cx).rest.get("voice"))
    }

    /// Who speaks (Settings → Voice), told to the speaker before it's asked to.
    pub(super) fn apply_voice_engine(&self, cx: &App) {
        crate::local_voice::apply_settings(self.state.read(cx).rest.get("voice"));
    }

    pub(super) fn warm_acks(&self, cx: &App) {
        self.apply_voice_engine(cx);
        let voices = self.fish_voices(cx);
        crate::spoken::warm_acks_for(voices.for_language("en"), voices.for_language("de"), &self.voice_setting("fishModel", cx));
    }

    pub(super) fn wake_reply_language(&self, cx: &App) -> &'static str {
        crate::spoken::resolve_wake_language(
            &self.voice_setting("language", cx),
            self.voice.asked.as_deref(),
            self.voice.answered.as_deref(),
            &self.wake_phrase(cx),
        )
    }

    pub(super) fn voice_wake_reply_recent(&self) -> bool {
        self.voice.wake_reply_recent(Instant::now(), crate::spoken::wake_reply_active())
    }

    fn voice_play_wake_reply(&mut self, cx: &App) -> bool {
        let lang = self.wake_reply_language(cx);
        self.apply_voice_engine(cx);
        let played = crate::spoken::wake_reply(lang, self.fish_voices(cx).for_language(lang), &self.voice_setting("fishModel", cx));
        if std::env::var_os("WINFER_NATIVE_WAKE_LOG").is_some() {
            eprintln!("[voice] wake_reply (lang={lang}, played={played}, fallback_cue={})", !played);
        }
        if played {
            self.voice.wake_replied_at = Some(Instant::now());
        } else {
            crate::wake::cue();
        }
        played
    }

    pub(super) fn voice_context(&self, cx: &App) -> voice_tools::Context {
        let s = self.state.read(cx);
        voice_tools::Context {
            providers: s.providers.iter().filter(|p| p.installed).map(|p| (p.id.clone(), p.name.clone())).collect(),
            panes: s.active().map(|w| w.ordered_panes().into_iter().filter(|p| !p.archived).map(|p| p.id.clone()).collect()).unwrap_or_default(),
            workspaces: s.workspaces.iter().filter(|w| !w.is_no_project()).map(|w| (w.id.clone(), w.name.clone())).collect(),
            remote_workspaces: s.workspaces.iter().filter(|w| w.remote.is_some()).map(|w| w.id.clone()).collect(),
            archived: s.active().map(|w| w.panes.iter().filter(|p| p.archived).map(|p| p.id.clone()).collect()).unwrap_or_default(),
            themes: theme::THEMES.iter().map(|t| t.id.clone()).collect(),
            recipes: self.recipe_names(cx),
        }
    }

    /// The quiet after speech that ends a spoken request (Settings → Voice).
    pub(super) fn end_pause(&self, cx: &App) -> Duration {
        ears::end_pause(self.state.read(cx).rest.get("voice").and_then(|v| v["endPause"].as_f64()))
    }

    /// The words the recognizers are told to expect.
    pub(super) fn speech_terms(&self, cx: &App) -> Vec<String> {
        let names: Vec<String> = self.state.read(cx).workspaces.iter().filter(|w| w.is_user_workspace()).map(|w| w.name.clone()).collect();
        ears::context_terms(&self.wake_phrase(cx), &names)
    }

    pub(super) fn voice_facts(&self) -> VoiceFacts {
        let v = &self.voice;
        VoiceFacts {
            listening: matches!(v.ear, Ear::Listening { .. }),
            transcribing: v.ear == Ear::Transcribing,
            waiting: v.talk.open() || self.home.voice_turn,
            heard: v.heard.clone(),
            asked: v.asked.clone(),
            answered: v.answered.clone(),
        }
    }

    /// A message typed next to the bubble: to Home's conductor like a spoken one, but its answer
    /// is only shown, and what Home asks reaches the user.
    pub(super) fn voice_typed(&mut self, text: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let spoken_waiting = self.voice.talk.open();
        if !spoken_waiting {
            // Whatever was spoken before is over: this one's answer isn't read aloud.
            self.voice.talk.cut();
        }
        if let Some(on) = crate::local_tier::command(text) {
            self.set_all_local(on, cx);
            return Ok(());
        }
        if let Some(command) = winfer_core::observe::command::command(text) {
            self.observe_command(command, cx);
            return Ok(());
        }
        self.listen_addressed();
        // Typed to Jarvis is addressed: a yes or no answers his open question (jarvis_ui.rs).
        let handed = self.jarvis_heard(text.trim(), true, cx);
        self.orchestrate(&handed, false, Authority::Full, cx)?;
        self.home.voice_turn = spoken_waiting;
        self.voice.problem = None;
        self.voice.heard.clear();
        self.voice.asked = Some(text.trim().to_string());
        self.voice.answered = None;
        Ok(())
    }

    /// The microphone was muted: a request still being heard (or transcribed) is dropped, and no
    /// follow-up window opens.
    pub(super) fn voice_mute(&mut self, cx: &mut Context<Self>) {
        self.voice.follow.disarm();
        if self.voice_on() {
            // The strip stays, to unmute from.
            self.voice.problem = Some(Problem::Muted);
        }
        if self.voice.ear != Ear::Off {
            self.voice.epoch += 1;
            self.voice_end_capture();
            self.voice.ear = Ear::Off;
            self.voice_capture_empty(cx);
        }
        // Also what the wake listener had heard of one.
        self.voice.heard.clear();
        cx.notify();
    }

    /// A conversation is going on (the title bar's wave button lights up).
    /// Whether a voice request's answer is still being written or spoken, or anything else Jarvis
    /// has to say.
    pub(super) fn voice_speaking(&self) -> bool {
        self.voice.talk.open() || crate::spoken::live_active() || crate::playback::is_playing()
    }

    pub(super) fn voice_on(&self) -> bool {
        self.voice.active || self.voice.ear != Ear::Off
    }

    /// Whether a voice turn is actively running or speaking (for continuous/wake mid-turn
    /// steering, when the turn was addressed to Jarvis).
    pub(super) fn voice_active_turn(&self) -> bool {
        let audible = (crate::spoken::live_active() || crate::playback::is_playing()) && !crate::spoken::wake_reply_active();
        self.voice.active_turn(audible)
    }

    /// Tells the wake listener whether an addressed voice turn is actively running so Wake mode
    /// can hear mid-turn steers without repeating the wake phrase.
    pub(super) fn sync_wake_active_turn(&self) {
        let active = !self.listen_is_overheard() && self.voice_active_turn();
        crate::wake::set_active_turn(active);
    }

    /// The shortcut, wave button, and bubble: starts listening (steering while Jarvis is busy or
    /// speaking); while listening, finishes capture and sends what was heard.
    pub(super) fn toggle_voice(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        match self.voice.toggle_action() {
            ToggleAction::FinishCapture => self.voice_finish_capture(cx),
            ToggleAction::Ignore => {}
            ToggleAction::StartListening => self.voice_start_listening(false, cx),
        }
    }

    /// Starts hearing a request.
    fn voice_start_listening(&mut self, follow_up: bool, cx: &mut Context<Self>) {
        let wake_reply = crate::spoken::wake_reply_active();
        let was_speaking = !follow_up && !wake_reply && (crate::spoken::live_active() || crate::playback::is_playing());
        let muted = crate::voice::mic::muted();
        // Refused in the system's settings: a capture would only hear silence.
        if muted || crate::dictation::mic_denied() {
            if was_speaking {
                self.voice_barge_in();
            }
            if !follow_up {
                self.voice.problem = Some(if muted { Problem::Muted } else { Problem::MicDenied });
                cx.notify();
            }
            return;
        }
        self.voice.problem = None;
        self.voice.capture_follow_up = follow_up;
        if self.voice.should_silence_on_start_listening(follow_up, wake_reply) {
            // Talking while Jarvis works or speaks: quiet playback so the mic doesn't hear him,
            // without cutting the ongoing turn if the user steers.
            self.voice_silence_for_listening(was_speaking);
        } else if !follow_up {
            // A wake reply ("Hmm?" / "Yes, sir?") is playing: hold any ongoing turn without
            // stopping our own wake reply.
            self.voice.talk.hold();
        }
        self.voice_end_capture();
        self.voice.epoch += 1;
        self.voice.heard.clear();
        self.voice.active = true;
        self.voice.follow.disarm();
        self.voice.ear = Ear::Listening { follow_up };
        self.warm_acks(cx);
        let wait = if follow_up { ears::FOLLOW_UP } else { ears::WAIT_SPEECH };
        let terms = self.speech_terms(cx);
        if self.voice_setting("stt", cx) == "openai" && !crate::local_tier::on() {
            self.voice_record(wait, terms, cx);
        } else {
            self.voice_dictate(wait, terms, cx);
        }
        if self.voice.ear == Ear::Off {
            self.voice_capture_empty(cx);
        }
        cx.notify();
    }

    /// On the device (SFSpeechRecognizer, Windows.Media.SpeechRecognition).
    fn voice_dictate(&mut self, wait: Duration, terms: Vec<String>, cx: &mut Context<Self>) {
        // Windows' recognizer may use Microsoft's service.
        if crate::local_tier::on() && !cfg!(target_os = "macos") {
            self.voice.ear = Ear::Off;
            self.voice_failed("Couldn’t listen", "“Local only” has no on-device speech recognition on this system yet.".into(), cx);
            return;
        }
        if !crate::dictation::supported() {
            self.voice.ear = Ear::Off;
            self.voice_failed("Couldn’t listen", "Speech recognition isn't available on this system.".into(), cx);
            return;
        }
        let epoch = self.voice.epoch;
        self.voice.pause = Some(crate::wake::pause());
        self.voice.endpoint = Some(TextEndpoint::new(Instant::now(), wait).with_pause(self.end_pause(cx)));
        crate::dictation::set_context(&terms);
        let (tx, rx) = async_channel::unbounded();
        let device = Some(self.voice_setting("inputDevice", cx)).filter(|d| !d.is_empty());
        crate::dictation::start(self.speech_language(cx), device.as_deref(), tx);
        // Its events, and a look at the clock every 150 ms (a pause ends the request).
        let (tick_tx, tick_rx) = async_channel::unbounded::<Option<crate::dictation::Event>>();
        let events = tick_tx.clone();
        cx.background_executor()
            .spawn(async move {
                while let Ok(ev) = rx.recv().await {
                    if events.send(Some(ev)).await.is_err() {
                        break;
                    }
                }
                let _ = events.send(Some(crate::dictation::Event::Ended)).await;
            })
            .detach();
        let timer = cx.background_executor().clone();
        cx.background_executor()
            .spawn(async move {
                loop {
                    timer.timer(Duration::from_millis(150)).await;
                    if tick_tx.send(None).await.is_err() {
                        break;
                    }
                }
            })
            .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = tick_rx.recv().await {
                if !this.update(cx, |this, cx| this.on_dictation_heard(epoch, ev, cx)).unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// A dictation event (or `None`: time passed). Whether to keep following it.
    fn on_dictation_heard(&mut self, epoch: u64, ev: Option<crate::dictation::Event>, cx: &mut Context<Self>) -> bool {
        if epoch != self.voice.epoch || !(matches!(self.voice.ear, Ear::Listening { .. }) || self.voice.settling) {
            return false;
        }
        let now = Instant::now();
        let ended = match ev {
            Some(crate::dictation::Event::Text { text, .. }) => {
                let text = self.voice.filter_wake_echo(&text, now, crate::spoken::wake_reply_active());
                if let Some(e) = self.voice.endpoint.as_mut() {
                    e.text(now, &text);
                    self.voice.heard = e.heard().to_string();
                }
                cx.notify();
                None
            }
            Some(crate::dictation::Event::Error(e)) => {
                self.voice_failed("Couldn’t listen", e, cx);
                Some(End::Quiet)
            }
            Some(crate::dictation::Event::MicDenied(_)) => {
                self.voice.problem = Some(Problem::MicDenied);
                Some(End::Quiet)
            }
            Some(crate::dictation::Event::Ended) => Some(self.voice.endpoint.as_ref().map_or(End::Quiet, TextEndpoint::finish)),
            None => None,
        };
        let due = || self.voice.endpoint.as_ref().filter(|_| !self.voice.settling).and_then(|e| e.tick(now));
        let ended = match (ended, due()) {
            // In auto the text so far may be in the wrong language, or missing: the final one decides.
            (None, Some(end)) if self.speech_language(cx) == crate::dictation::AUTO => {
                self.voice_settle(matches!(end, End::Said(_)), cx);
                None
            }
            (ended, due) => ended.or(due),
        };
        match ended {
            Some(end) => {
                self.voice_heard(end, cx);
                false
            }
            None => true,
        }
    }

    /// Stops dictating and waits for the final text, which comes with `Ended`.
    fn voice_settle(&mut self, said: bool, cx: &mut Context<Self>) {
        self.voice.settling = true;
        if said {
            self.voice.ear = Ear::Transcribing;
        }
        crate::dictation::stop();
        cx.notify();
    }

    /// With OpenAI's transcription: the microphone, until a pause after speech.
    fn voice_record(&mut self, wait: Duration, terms: Vec<String>, cx: &mut Context<Self>) {
        let Some(key) = winfer_backend::realtime::stored_api_key() else {
            self.voice.ear = Ear::Off;
            self.voice_failed("Couldn’t listen", "OpenAI transcription needs an OpenAI API key.".into(), cx);
            return;
        };
        let epoch = self.voice.epoch;
        let stop = Arc::new(AtomicBool::new(false));
        self.voice.stop_recording = Some(stop.clone());
        self.voice.pause = Some(crate::wake::pause());
        let device = Some(self.voice_setting("inputDevice", cx)).filter(|d| !d.is_empty());
        let language = crate::voice::stt::language_code(self.speech_language(cx));
        let pause = self.end_pause(cx);
        let recorded = backend::background(move || -> Result<Option<Vec<f32>>, String> {
            crate::wake::settle();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<f32>>();
            let audio = crate::voice::io::start(device, tx)?;
            let mut endpoint = EnergyEndpoint::new(wait).with_pause(pause);
            let mut samples = Vec::new();
            let rate = crate::voice::io::RATE as f32;
            while !stop.load(Ordering::SeqCst) {
                // Muted: nothing of it is kept or sent.
                if crate::voice::mic::muted() {
                    return Ok(None);
                }
                let chunk = match rx.try_recv() {
                    Ok(c) => c,
                    Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                        std::thread::sleep(Duration::from_millis(20));
                        continue;
                    }
                    Err(_) => break,
                };
                let level = crate::voice::resample::rms(&chunk);
                samples.extend_from_slice(&chunk);
                // The long wait before speech isn't sent along.
                if !endpoint.spoke() {
                    samples.drain(..samples.len().saturating_sub(2 * crate::voice::io::RATE as usize));
                }
                match endpoint.level(level, chunk.len() as f32 / rate) {
                    Some(End::Quiet) => return Ok(None),
                    Some(End::Said(_)) => break,
                    None => {}
                }
            }
            drop(audio);
            Ok(endpoint.spoke().then_some(samples))
        });
        cx.spawn(async move |this, cx| {
            let recorded = recorded.await.map_err(|e| e.to_string()).and_then(|r| r);
            let samples = match recorded {
                Ok(Some(s)) => s,
                other => {
                    let _ = this.update(cx, |this, cx| {
                        if this.voice.epoch == epoch {
                            if let Err(e) = other {
                                this.voice_failed("Couldn’t listen", e, cx);
                            }
                            this.voice_heard(End::Quiet, cx);
                        }
                    });
                    return;
                }
            };
            let current = this.update(cx, |this, cx| {
                let current = this.voice.epoch == epoch;
                if current {
                    this.voice.ear = Ear::Transcribing;
                    this.voice.pause = None;
                    cx.notify();
                }
                current
            });
            // Cancelled or muted meanwhile: the recording stays here.
            if !current.unwrap_or(false) {
                return;
            }
            let text = backend::background(move || crate::voice::stt::transcribe(&key, &samples, crate::voice::io::RATE, &terms, language)).await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                if this.voice.epoch != epoch {
                    return;
                }
                match text {
                    Ok(t) if !t.trim().is_empty() => this.voice_heard(End::Said(t), cx),
                    Ok(_) => this.voice_heard(End::Quiet, cx),
                    Err(e) => {
                        this.voice_failed("Couldn’t transcribe that", e, cx);
                        this.voice_heard(End::Quiet, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Ends the request early (the shortcut pressed again): what was heard is sent.
    fn voice_finish_capture(&mut self, cx: &mut Context<Self>) {
        if let Some(stop) = &self.voice.stop_recording {
            stop.store(true, Ordering::SeqCst);
            return;
        }
        if self.voice.endpoint.is_some() && self.speech_language(cx) == crate::dictation::AUTO {
            return self.voice_settle(true, cx);
        }
        let end = self.voice.endpoint.as_ref().map_or(End::Quiet, TextEndpoint::finish);
        self.voice_heard(end, cx);
    }

    fn voice_end_capture(&mut self) {
        if let Some(stop) = self.voice.stop_recording.take() {
            stop.store(true, Ordering::SeqCst);
        }
        if self.voice.endpoint.take().is_some() {
            crate::dictation::cancel();
        }
        self.voice.settling = false;
        self.voice.pause = None;
    }

    /// The capture is over.
    fn voice_heard(&mut self, end: End, cx: &mut Context<Self>) {
        self.voice.epoch += 1;
        self.voice_end_capture();
        self.voice.ear = Ear::Off;
        match end {
            End::Said(text) => self.voice_submit(&text, cx),
            // Nothing said (quiet timeout or follow-up ended): cut if active speech was
            // interrupted, else resume any held turn.
            End::Quiet => {
                // What already went wrong says more than "nothing heard".
                if self.voice.problem.is_none() {
                    self.voice.problem = quiet_problem(self.voice.capture_follow_up, self.voice.interrupted_speech);
                }
                self.voice.heard.clear();
                self.voice_capture_empty(cx);
            }
        }
        cx.notify();
    }

    /// Something went wrong: told in the strip.
    pub(super) fn voice_failed(&mut self, title: &'static str, text: String, cx: &mut Context<Self>) {
        self.voice.problem = Some(if crate::dictation::mic_denied() { Problem::MicDenied } else { Problem::Failed { title, text } });
        cx.notify();
    }

    /// The wake phrase was heard: the strip shows what follows it. Playback is silenced without
    /// cutting an ongoing turn so the request can steer it. For a bare wake phrase, Jarvis replies
    /// aloud ("Hmm?" / "Yes, sir?" in EN; "Hm?" / "Ja, Sir?" in DE) after silencing any prior speech.
    pub(super) fn voice_woke(&mut self, request: &str, interrupted: bool, cx: &mut Context<Self>) {
        self.voice_end_capture();
        self.voice.epoch += 1;
        self.voice.ear = Ear::Off;
        self.voice.active = true;
        self.voice.problem = None;
        self.voice.follow.disarm();
        self.voice_silence_for_listening(interrupted);
        self.voice.heard = request.to_string();
        self.warm_acks(cx);
        if VoiceUi::should_play_wake_reply(request) {
            self.voice_play_wake_reply(cx);
        }
        cx.notify();
    }

    /// The user talked loudly over active playback (wake or continuous barge-in): hold the
    /// ongoing reply stream until we see whether they steer, dismiss, or say nothing.
    pub(super) fn voice_wake_barge_in(&mut self) {
        self.voice_silence_for_listening(true);
    }

    /// Continuous listening heard just Jarvis's name ("Jarvis"): quiet any prior playback, hold
    /// the ongoing reply stream, and answer aloud ("Hmm?" / "Yes, sir?" or German equivalent).
    pub(super) fn voice_attention(&mut self, cx: &mut Context<Self>) {
        let was_speaking = (crate::spoken::live_active() || crate::playback::is_playing()) && !crate::spoken::wake_reply_active();
        self.voice_silence_for_listening(was_speaking);
        self.warm_acks(cx);
        self.voice_play_wake_reply(cx);
    }

    pub(super) fn voice_hearing(&mut self, text: &str, cx: &mut Context<Self>) {
        let filtered = self.voice.filter_wake_echo(text, Instant::now(), crate::spoken::wake_reply_active());
        self.voice.heard = filtered.into_owned();
        cx.notify();
    }

    /// A request, heard: to Home's conductor, as the user's message (in Home's chat at once; while
    /// Home works it's passed on the way a typed message is), acknowledged aloud unless Home is
    /// already on a voice request.
    pub(super) fn voice_submit(&mut self, text: &str, cx: &mut Context<Self>) {
        let filtered = self.voice.filter_wake_echo(text, Instant::now(), crate::spoken::wake_reply_active()).into_owned();
        let text = filtered.as_str();
        if !text.trim().is_empty() {
            self.voice.wake_replied_at = None;
        }
        if let Some(on) = crate::local_tier::command(text) {
            self.voice.heard.clear();
            self.set_all_local(on, cx);
            crate::wake::cue();
            return;
        }
        // About watching: done here too, so it works whatever Home is doing.
        if let Some(command) = winfer_core::observe::command::command(text) {
            self.voice.heard.clear();
            self.voice_capture_empty(cx);
            self.observe_command(command, cx);
            crate::wake::cue();
            return;
        }
        // About listening itself: done here, never sent on.
        match crate::listen::command(text, &self.wake_phrase(cx)) {
            Some(crate::listen::Command::Switch(mode)) => {
                self.voice.heard.clear();
                self.voice_capture_empty(cx);
                self.set_listen_mode(mode, cx);
                crate::wake::cue();
                return;
            }
            // Never from `listen::command`: handled above as an observing command.
            Some(crate::listen::Command::Unwatch(how)) => {
                self.voice_capture_empty(cx);
                return self.pause_watching(how, cx);
            }
            Some(crate::listen::Command::NotYou) => {
                self.voice.heard.clear();
                return if self.listen_correctable() { self.listen_not_you(cx) } else { self.stop_voice(cx) };
            }
            None => {}
        }
        self.listen_addressed();
        self.voice_request(text, Authority::Full, cx);
    }

    /// [`Self::voice_submit`] with what the turn may do; whether it reached Home.
    pub(super) fn voice_request(&mut self, text: &str, authority: Authority, cx: &mut Context<Self>) -> bool {
        let text = text.trim().to_string();
        self.voice.heard.clear();
        if text.is_empty() {
            self.voice_capture_empty(cx);
            cx.notify();
            return false;
        }
        // "Hey Jarvis, stop": stop playback and cut the reply; nothing goes to Home.
        if crate::wake::detect::dismissal(&text) {
            self.voice_barge_in();
            cx.notify();
            return false;
        }
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_WAKE_LOG").is_some() {
            eprintln!("[voice] to Home: {text:?}");
        }
        // A yes or no to Jarvis's open question counts only when he was addressed (or in the
        // follow-up window); the app checks it (jarvis_ui.rs). Overheard speech never confirms.
        let handed = if authority == Authority::Full { self.jarvis_heard(&text, false, cx) } else { text.clone() };
        if let Err(e) = self.orchestrate(&handed, false, authority, cx) {
            self.voice_capture_empty(cx);
            self.voice_failed("Couldn’t reach Home", e, cx);
            return false;
        }
        self.voice.interrupted_speech = false;
        self.voice.active = true;
        self.voice.problem = None;
        self.voice.asked = Some(text.clone());
        self.voice.answered = None;
        let stopped = crate::playback::stopped_since(self.voice.mark);
        let asked = match self.home_model(CONDUCTOR) {
            Some(model) => self.voice.talk.asked(&model.read(cx).state.items, stopped),
            None => return false,
        };
        self.home.voice_turn = true;
        if asked.fresh {
            // Fresh request, or playback was silenced while listening: answer under a new mark.
            self.voice.mark = crate::playback::stops();
            self.voice.session = crate::spoken::live_session();
            crate::spoken::live_hold_for(self.voice.session, true);
        }
        if !asked.pieces.is_empty() {
            self.voice_say(asked.pieces, self.voice.mark, cx);
        }
        // Once while Home is on voice requests, never again for one sent meanwhile.
        if asked.ack {
            let lang = crate::spoken::language([text.as_str()]);
            self.apply_voice_engine(cx);
            if !crate::spoken::ack(lang, self.fish_voices(cx).for_language(lang), &self.voice_setting("fishModel", cx)) {
                crate::wake::cue();
            }
        }
        self.sync_wake_active_turn();
        cx.notify();
        true
    }

    /// Silences active playback and holds the ongoing reply stream while listening for a new
    /// voice input, so the microphone never hears Jarvis's own voice — without cutting the
    /// ongoing turn's work or dropping its reply if the user steers.
    fn voice_silence_for_listening(&mut self, interrupted: bool) {
        self.voice.interrupted_speech |= interrupted;
        if interrupted || crate::spoken::live_active() || crate::playback::is_playing() {
            crate::playback::stop_all();
            crate::spoken::live_cut();
            // Keep spoken updates held back while the user is speaking.
            self.voice.session = crate::spoken::live_session();
            crate::spoken::live_hold_for(self.voice.session, true);
        }
        self.voice.talk.hold();
    }

    /// Listening ended with nothing sent to Home (quiet timeout, bare wake phrase, barge-in
    /// without a request, or mic muted): if active speech was interrupted, cut the reply;
    /// otherwise resume any held turn cleanly. Ignored while push-to-talk capture is open.
    pub(super) fn voice_capture_empty(&mut self, cx: &mut Context<Self>) {
        if self.voice.ear != Ear::Off {
            return;
        }
        if std::mem::take(&mut self.voice.interrupted_speech) {
            self.voice_barge_in();
        } else {
            self.voice_resume_hold(cx);
        }
    }

    /// Ends a listening hold without cutting the ongoing turn: speaks any pieces buffered while
    /// listening and finishes the speaker hold / follow-up arming if the turn already ended.
    fn voice_resume_hold(&mut self, cx: &mut Context<Self>) {
        self.voice.interrupted_speech = false;
        let was_holding = self.voice.talk.holding();
        let pieces = self.voice.talk.resume();
        if !was_holding && pieces.is_empty() {
            return;
        }
        if crate::playback::stopped_since(self.voice.mark) || !pieces.is_empty() {
            self.voice.mark = crate::playback::stops();
            self.voice.session = crate::spoken::live_session();
            crate::spoken::live_hold_for(self.voice.session, self.voice.talk.open());
        } else if !self.voice.talk.open() {
            crate::spoken::live_hold_for(self.voice.session, false);
        }
        if !pieces.is_empty() {
            self.voice_say(pieces, self.voice.mark, cx);
            if !self.voice.talk.open() && self.voice.active {
                self.voice.follow.arm();
            }
        }
    }

    /// Whether the app is currently capturing or expecting a spoken request.
    fn voice_capturing(&self) -> bool {
        self.voice.ear != Ear::Off || self.wake_capturing() || self.listen_following()
    }

    /// Stops Jarvis's voice and whatever of its reply is still to come.
    fn voice_barge_in(&mut self) {
        self.voice.interrupted_speech = false;
        crate::playback::stop_all();
        crate::spoken::live_cut();
        self.voice.talk.cut();
        crate::wake::set_active_turn(false);
    }

    /// Speaks `pieces` of a reply in their language's voice (dropped once the user talks over
    /// them).
    fn voice_say(&mut self, pieces: Vec<String>, mark: u64, cx: &App) {
        if pieces.is_empty() {
            return;
        }
        let lang = crate::spoken::language_of(&pieces.join(" "), self.voice.asked.as_deref());
        let (voices, model) = (self.fish_voices(cx), self.voice_setting("fishModel", cx));
        let voice = voices.for_language(lang);
        self.apply_voice_engine(cx);
        for p in pieces {
            crate::spoken::live_say(&p, lang, mark, voice, &model);
        }
    }

    /// Home's conductor changed (a delta of its reply): speak what's new of the answers to voice
    /// requests.
    pub(super) fn voice_reply_changed(&mut self, cx: &mut Context<Self>) {
        let Some(model) = self.home_model(CONDUCTOR) else { return };
        let stopped = crate::playback::stopped_since(self.voice.mark);
        let pieces = self.voice.talk.changed(&model.read(cx).state.items, stopped);
        self.voice_say(pieces, self.voice.mark, cx);
    }

    /// A conductor turn ended with `answer` (None: silent): who the message it answered is from. A
    /// voice request's answer was spoken here, and the follow-up window opens once it's been
    /// heard and no other voice request waits.
    pub(super) fn voice_turn_ended(&mut self, answer: Option<&str>, cx: &mut Context<Self>) -> Option<Origin> {
        let model = self.home_model(CONDUCTOR)?;
        let stopped = crate::playback::stopped_since(self.voice.mark);
        let end = self.voice.talk.turn_ended(&model.read(cx).state.items, stopped);
        self.voice_say(end.pieces, self.voice.mark, cx);
        self.home.voice_turn = end.waiting;
        if end.origin == Some(Origin::Voice) {
            self.voice.answered = answer.map(str::to_string);
            if !end.waiting && !end.holding {
                crate::spoken::live_hold_for(self.voice.session, false);
                if !end.cut && self.voice.active {
                    self.voice.follow.arm();
                }
            }
        }
        self.sync_wake_active_turn();
        cx.notify();
        end.origin
    }

    /// Home answered an event (a task's report, a reminder, a watcher): spoken as Home said it
    /// (no second rewrite), while a conversation goes on or spoken updates are on. Whether it was.
    pub(super) fn voice_event_reply(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if ears::narration(true, self.voice.active, self.rest_bool("voice", "spokenUpdates", false, cx)) != ears::Narration::HomeReply {
            return false;
        }
        self.voice_say(whole(text), crate::playback::stops(), cx);
        true
    }

    /// Every 400 ms: opens the follow-up window once Home is done and Jarvis has finished
    /// talking, and ends the conversation once all is quiet.
    pub(super) fn tick_voice(&mut self, cx: &mut Context<Self>) {
        let audible = crate::spoken::live_active() || crate::playback::is_playing();
        let busy = self.orchestrator_step(cx).is_some();
        self.tick_listen(cx);
        if self.voice.talk.holding() && !self.voice_capturing() {
            self.voice_capture_empty(cx);
        }
        if self.voice.follow.due(busy, audible) {
            // A call or screen sharing: winfer doesn't open the microphone on its own. Listening
            // continuously, it's open already and what begins now counts as a follow-up.
            if self.listen_mode(cx) == crate::listen::Mode::Continuous {
                self.listen_follow();
            } else if self.listen_held().is_none() {
                self.voice_start_listening(true, cx);
            }
        } else if self.voice.active && self.voice.ear == Ear::Off && !self.wake_capturing() && !self.voice.talk.open() && !audible && !busy && !self.voice.follow.armed() {
            self.voice.active = false;
            cx.notify();
        } else if self.voice.active {
            cx.notify();
        }
        self.sync_wake_active_turn();
    }

    /// Home's `end_voice_mode`: the user said goodbye. What Home still says is heard, then the
    /// conversation closes (`tick_voice`) without a follow-up window. The wake listener goes on.
    pub(super) fn end_voice_mode(&mut self, cx: &mut Context<Self>) -> String {
        if !self.voice_on() {
            return "Voice mode isn't on.".into();
        }
        self.voice.follow.close();
        crate::wake::set_active_turn(false);
        if self.voice.ear != Ear::Off {
            self.voice.epoch += 1;
            self.voice_end_capture();
            self.voice.ear = Ear::Off;
            self.voice.heard.clear();
        }
        cx.notify();
        "Voice mode closes once your reply has been spoken: say a short goodbye and nothing else.".into()
    }

    /// Cancels: stops listening and speaking (Home still finishes the request, quietly).
    pub(super) fn stop_voice(&mut self, cx: &mut Context<Self>) {
        self.voice.epoch += 1;
        self.voice_end_capture();
        self.voice_barge_in();
        self.voice.ear = Ear::Off;
        self.voice.follow.disarm();
        self.voice.talk.clear();
        self.voice.problem = None;
        self.home.voice_turn = false;
        self.voice.active = false;
        cx.notify();
    }

    /// Escape: cancels while Jarvis listens or speaks.
    pub(super) fn voice_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.listen_escape(cx) {
            return true;
        }
        if !self.voice_on() {
            // A message left in Home's strip.
            let shown = self.state.read(cx).view() == View::Home && self.voice.problem.take().is_some();
            cx.notify();
            return shown;
        }
        self.stop_voice(cx);
        true
    }

    /// What the strip and the pill show now.
    pub(super) fn voice_strip(&self, cx: &App) -> Option<Strip> {
        #[cfg(debug_assertions)]
        if let Some(facts) = voice_strip::demo() {
            return voice_strip::content(&facts);
        }
        let v = &self.voice;
        let speaking = crate::spoken::live_active();
        let thinking = v.ear == Ear::Off && v.talk.open() && !speaking;
        let started = thinking.then(|| self.orchestrator_since(cx)).flatten();
        voice_strip::content(&Facts {
            ear: v.ear,
            wake_capturing: self.wake_capturing(),
            following: v.active && self.listen_following(),
            on: self.voice_on(),
            heard: v.heard.clone(),
            interrupted: v.interrupted_speech,
            speaking,
            saying: crate::spoken::saying(),
            thinking,
            step: thinking.then(|| self.orchestrator_step(cx)).flatten(),
            secs: started.map(|t| crate::code::state::now_ms().saturating_sub(t) / 1000),
            muted: crate::voice::mic::muted(),
            offer: self.listen_offer(),
            problem: v.problem.clone(),
        })
    }

    pub(super) fn voice_place(&self, cx: &App) -> Place {
        voice_strip::place(self.state.read(cx).view() == View::Home, self.home.thread.is_some())
    }

    /// Hands Home's chat its strip (none while it isn't what's shown), and tells every composer
    /// whether voice mode is up.
    pub(super) fn sync_voice_strip(&mut self, cx: &mut Context<Self>) {
        let strip = self.voice_strip(cx);
        cx.set_global(VoiceOn(strip.is_some()));
        let Some(view) = self.home.views.get(CONDUCTOR).cloned() else { return };
        let here = self.voice_place(cx) == Place::Strip;
        let keys = super::commands::keys_for(&Command::LiveVoice, self.state.read(cx));
        view.update(cx, |v, cx| v.set_voice(strip.filter(|_| here).map(|s| (s, keys)), cx));
    }

    /// A click in the strip or the pill.
    pub(super) fn voice_strip_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Action::Toggle => self.toggle_voice(window, cx),
            Action::Mute => self.set_mic_muted(true, window, cx),
            Action::Unmute => {
                self.set_mic_muted(false, window, cx);
                self.voice.problem = None;
                if !self.voice_speaking() {
                    self.voice_start_listening(false, cx);
                }
            }
            Action::Close => {
                self.listen_drop_offer();
                self.stop_voice(cx);
            }
            Action::ModeMenu(at) => self.voice_mode_menu(at, cx),
            Action::SendOffer => self.listen_send_offer(cx),
            Action::DismissOffer => self.listen_dismiss_offer(cx),
            Action::VoiceSettings => {
                self.voice.problem = None;
                self.execute(Command::Settings(Some("voice".into())), window, cx);
            }
            Action::Retry => {
                self.voice.problem = None;
                self.wake_retry();
                self.voice_start_listening(false, cx);
            }
            Action::SystemSettings => cx.open_url(MIC_SETTINGS),
        }
        cx.notify();
    }

    /// Development aid: `WINFER_NATIVE_VOICE=modemenu` opens the label's menu once, for screenshots.
    #[cfg(debug_assertions)]
    pub(super) fn voice_demo_menu(&mut self, window: &Window, cx: &mut Context<Self>) {
        static OPENED: AtomicBool = AtomicBool::new(false);
        if self.state.read(cx).hydrated && std::env::var("WINFER_NATIVE_VOICE").as_deref() == Ok("modemenu") && !OPENED.swap(true, Ordering::SeqCst) {
            let size = window.viewport_size();
            self.voice_mode_menu(point(size.width * 0.34, size.height - px(250.0)), cx);
        }
    }

    fn voice_mode_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        use crate::listen::Mode;
        let now = self.listen_mode(cx);
        let icon = |name: IconName| Badge::Icon(Icon::new(name));
        let mut items: Vec<MenuItem> = [(Mode::Push, "Push to talk", IconName::Mic), (Mode::Wake, "Wake phrase", IconName::Ear), (Mode::Continuous, "Continuously", IconName::Radio)]
            .into_iter()
            .map(|(mode, label, name)| MenuItem::run(label, move |this, _, cx| this.set_listen_mode(mode, cx)).badge(icon(name)).checked(mode == now))
            .collect();
        items.push(MenuItem::Separator);
        items.push(MenuItem::command("Voice settings…", Command::Settings(Some("voice".into()))).badge(Badge::Icon(Icon::new(crate::assets::AppIcon::Gear))));
        self.open_menu(at, None, items, cx);
    }
}

/// A whole reply, in pieces to speak.
fn whole(text: &str) -> Vec<String> {
    let mut s = crate::spoken::Sentences::default();
    let mut pieces = s.push(text);
    pieces.extend(s.finish());
    pieces
}

#[cfg(test)]
mod tests {
    use super::{Ear, Origin, ToggleAction, VoiceUi};
    use crate::code::protocol::{Cmd, Ev};
    use crate::code::state::{CodeState, Item};
    use crate::voice::stream::VOICE_PREFIX;

    #[test]
    fn toggle_voice_starts_listening_to_steer_while_busy_or_speaking() {
        let mut state = CodeState::default();
        let mut voice = VoiceUi::default();

        // Idle -> starts listening.
        assert_eq!(voice.toggle_action(), ToggleAction::StartListening);

        // Busy / thinking (active = true, talk.open() = true, ear = Off) -> starts listening to steer (never cancels!).
        state.submit(&format!("{VOICE_PREFIX} show me a black hole"), &[], None);
        voice.talk.asked(&state.items, false);
        voice.active = true;
        assert!(voice.active_turn(false));
        assert_eq!(voice.toggle_action(), ToggleAction::StartListening);

        // Actively speaking after TurnDone (follow armed / audible) -> starts listening to steer.
        state.apply(Ev::TurnStart);
        state.apply(Ev::Text { id: "t1".into(), text: "Simulation is ready.".into() });
        state.apply(Ev::TurnDone { ms: None });
        voice.talk.turn_ended(&state.items, false);
        voice.follow.arm();
        assert!(voice.active_turn(true));
        assert_eq!(voice.toggle_action(), ToggleAction::StartListening);

        // While actively listening (push-to-talk) -> finishes capture and sends the steer.
        voice.ear = Ear::Listening { follow_up: false };
        assert_eq!(voice.toggle_action(), ToggleAction::FinishCapture);

        // While in follow-up window: empty restarts explicit capture; with heard text finishes and sends.
        voice.ear = Ear::Listening { follow_up: true };
        assert_eq!(voice.toggle_action(), ToggleAction::StartListening);
        voice.heard = "and check my calendar".into();
        assert_eq!(voice.toggle_action(), ToggleAction::FinishCapture);

        // While transcribing -> waits.
        voice.ear = Ear::Transcribing;
        assert_eq!(voice.toggle_action(), ToggleAction::Ignore);
    }

    #[test]
    fn voice_steer_while_busy_sends_steer_and_speaks_full_reply() {
        let mut state = CodeState::default();
        let mut voice = VoiceUi::default();
        let mut said = Vec::new();

        // 1. First voice request starts a turn.
        state.submit(&format!("{VOICE_PREFIX} show me a simulation of a black hole"), &[], None);
        assert!(matches!(state.outbox.last(), Some(Cmd::Send { steer: false, .. })));
        let asked1 = voice.talk.asked(&state.items, false);
        assert!(asked1.ack && asked1.fresh && asked1.pieces.is_empty());

        // Conductor starts working and streams an initial sentence.
        state.apply(Ev::TurnStart);
        assert!(state.busy);
        state.apply(Ev::TextDelta { id: "t1".into(), text: "Building the simulation now. Opening".into() });
        said.extend(voice.talk.changed(&state.items, false));
        assert_eq!(said, ["Building the simulation now."]);

        // 2. User triggers listening again while Jarvis is busy & speaking: playback stops, talk holds.
        voice.interrupted_speech = true;
        voice.talk.hold();

        // Conductor finishes t1 while the user is mid-sentence: buffered, not spoken into mic.
        state.apply(Ev::Text { id: "t1".into(), text: "Building the simulation now. Opening the black hole view.".into() });
        assert!(voice.talk.changed(&state.items, true).is_empty());

        // 3. User finishes the steering input: submitted as steer: true (never Cmd::Interrupt).
        let steer_text = "Oh, and could you tell me what's next on my calendar?";
        assert!(!crate::wake::detect::dismissal(steer_text));
        state.submit(&format!("{VOICE_PREFIX} {steer_text}"), &[], None);
        assert!(matches!(state.outbox.last(), Some(Cmd::Send { steer: true, .. })));
        assert!(!state.outbox.iter().any(|c| matches!(c, Cmd::Interrupt)));

        let asked2 = voice.talk.asked(&state.items, true);
        assert!(!asked2.ack && asked2.fresh);
        voice.interrupted_speech = false;
        said.extend(asked2.pieces);
        assert_eq!(said, ["Building the simulation now.", "Opening the black hole view."]);

        // 4. Steered turn finishes with the calendar answer.
        state.apply(Ev::TextDelta { id: "t2".into(), text: "Next on your calendar is Standup at 3.".into() });
        said.extend(voice.talk.changed(&state.items, false));
        state.apply(Ev::TurnDone { ms: None });
        let end = voice.talk.turn_ended(&state.items, false);
        said.extend(end.pieces);
        assert_eq!(end.origin, Some(Origin::Voice));
        assert!(!end.waiting && !end.cut && !end.holding);
        assert_eq!(said, ["Building the simulation now.", "Opening the black hole view.", "Next on your calendar is Standup at 3."]);
    }

    #[test]
    fn a_spoken_exchange_is_in_the_chat_once() {
        let mut state = CodeState::default();
        let mut voice = VoiceUi::default();
        state.submit(&format!("{VOICE_PREFIX} what hardware is this"), &[], None);
        voice.talk.asked(&state.items, false);
        state.apply(Ev::TurnStart);
        state.apply(Ev::TextDelta { id: "t1".into(), text: "A **MacBook Pro**. With 36".into() });
        voice.talk.changed(&state.items, false);
        state.apply(Ev::Text { id: "t1".into(), text: "A **MacBook Pro**. With 36 GB.".into() });
        state.apply(Ev::TurnDone { ms: None });
        voice.talk.turn_ended(&state.items, false);
        let said: Vec<&str> = state.items.iter().filter_map(|i| match i {
            Item::User { text, .. } | Item::Text { text, .. } => Some(text.as_str()),
            _ => None,
        }).collect();
        // The request as heard and the answer as written (markdown and all), each once.
        assert_eq!(said, [format!("{VOICE_PREFIX} what hardware is this").as_str(), "A **MacBook Pro**. With 36 GB."]);
    }

    #[test]
    fn explicit_dismissal_cuts_playback_and_sends_nothing() {
        let mut state = CodeState::default();
        let mut voice = VoiceUi::default();

        state.submit(&format!("{VOICE_PREFIX} summarize my day"), &[], None);
        voice.talk.asked(&state.items, false);
        state.apply(Ev::TurnStart);
        state.apply(Ev::TextDelta { id: "t1".into(), text: "Task 1 is finished. Second".into() });
        assert_eq!(voice.talk.changed(&state.items, false), ["Task 1 is finished."]);

        // User triggers listening, holds talk, and says "stopp".
        voice.talk.hold();
        let before = state.outbox.len();
        assert!(crate::wake::detect::dismissal("stopp"));
        voice.talk.cut();
        assert_eq!(state.outbox.len(), before, "dismissal must not send a conductor message");

        state.apply(Ev::TextDelta { id: "t1".into(), text: " item and third item.".into() });
        assert!(voice.talk.changed(&state.items, false).is_empty());
        state.apply(Ev::TurnDone { ms: None });
        let end = voice.talk.turn_ended(&state.items, false);
        assert!(end.cut && end.pieces.is_empty());
    }

    #[test]
    fn wake_reply_is_not_cut_off_by_voice_start_listening_and_echo_is_filtered() {
        let mut voice = VoiceUi::default();

        // Bare wake phrase (including punctuation-only tails) triggers a wake reply; an inline request skips it (no double-speaking with ack).
        assert!(VoiceUi::should_play_wake_reply(""));
        assert!(VoiceUi::should_play_wake_reply("   "));
        assert!(VoiceUi::should_play_wake_reply("."));
        assert!(VoiceUi::should_play_wake_reply("? "));
        assert!(!VoiceUi::should_play_wake_reply("check my calendar"));

        // `voice_start_listening` stops prior speech normally, but must NOT stop a playing wake reply.
        assert!(voice.should_silence_on_start_listening(false, false));
        assert!(!voice.should_silence_on_start_listening(false, true));
        assert!(!voice.should_silence_on_start_listening(true, false));
        assert!(!voice.should_silence_on_start_listening(true, true));

        // While a wake reply is playing or recently played, echo filtering strips it cleanly.
        let now = std::time::Instant::now();
        voice.wake_replied_at = Some(now);
        assert!(voice.wake_reply_recent(now, false));
        assert_eq!(voice.filter_wake_echo("Yes, sir?", now, false), "");
        assert_eq!(voice.filter_wake_echo("Ja, Sir?", now, false), "");
        assert_eq!(voice.filter_wake_echo("Hmm?", now, false), "");
        assert_eq!(voice.filter_wake_echo("Hm?", now, false), "");
        assert_eq!(voice.filter_wake_echo("Yes, sir? open the browser", now, false), "open the browser");
        assert_eq!(voice.filter_wake_echo("Ja, Sir? Öffne den Browser", now, false), "Öffne den Browser");
        assert_eq!(voice.filter_wake_echo("Yes", now, false), "Yes");

        // Once the echo window has elapsed and no wake reply is active, text passes through untouched.
        let later = now + super::WAKE_REPLY_ECHO_WINDOW + std::time::Duration::from_secs(1);
        assert!(!voice.wake_reply_recent(later, false));
        assert_eq!(voice.filter_wake_echo("Hmm? interesting", later, false), "Hmm? interesting");
        assert!(voice.wake_reply_recent(later, true));
    }
}
