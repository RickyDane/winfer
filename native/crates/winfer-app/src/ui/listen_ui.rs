//! Listening in the app (`crate::listen`): the mode and its switches, what's done with the
//! utterances of continuous listening, offers in the bubble, "not you", auto-mute during calls,
//! and holding a turn Jarvis took up unasked to answering and reading.

use super::*;
use crate::code::protocol::{Cmd, Mode as Permission};
use crate::code::state::Item;
use crate::listen::calls::AutoMute;
use crate::listen::{self, Authority, CORRECT_FOR, Command as Spoken, Correction, Heard, Mode, Offer, Prefs, Session, addressee::Signals, gate};
use crate::voice::{CONDUCTOR, mic};
use serde_json::Value;
use std::time::Instant;

/// Said to Home after taking back a message that joined a turn already running.
const DISREGARD: &str = "[winfer] The user's last spoken message wasn't meant for you. Disregard it and reply exactly [silent].";
/// The harness takes an undo only once the interrupted turn has wound down.
const UNDO_AFTER: Duration = Duration::from_millis(400);

/// A turn that may only answer and read.
struct Restricted {
    /// The message in Home's chat it started with.
    key: Option<String>,
    /// The session's permission mode before.
    before: Permission,
}

/// The last request taken from continuous listening, while "not you" can still take it back.
struct Exchange {
    at: Instant,
    score: f32,
    signals: Signals,
    /// Its message in Home's chat.
    key: String,
    /// It started Home's turn (else it joined one).
    own_turn: bool,
}

#[derive(Default)]
pub(super) struct ListenUi {
    session: Session,
    mute: AutoMute,
    reading: bool,
    restricted: Option<Restricted>,
    exchange: Option<Exchange>,
    /// The message whose turn is being interrupted, to be undone once it's over.
    dropping: Option<String>,
    /// An undo of ours is on its way: its notice stays out of the chat.
    undoing: bool,
    /// The answer just given was to something overheard.
    overheard: bool,
}

impl Root {
    pub(super) fn listen_prefs(&self, cx: &App) -> Prefs {
        Prefs::read(self.state.read(cx).rest.get(listen::GROUP))
    }

    fn save_listen_prefs(&mut self, prefs: &Prefs, cx: &mut Context<Self>) {
        let value = prefs.write();
        self.update_state(cx, |s| {
            s.rest.insert(listen::GROUP.into(), value);
        });
    }

    /// The mode in effect (cheap: asked every frame).
    pub(super) fn listen_mode(&self, cx: &App) -> Mode {
        let chosen = self.state.read(cx).rest.get(listen::GROUP).and_then(|g| g["mode"].as_str()).and_then(Mode::of);
        Prefs { mode: chosen, ..Default::default() }.mode(self.rest_bool("voice", "wakeWord", false, cx), crate::wake::supported())
    }

    pub(super) fn set_listen_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if mode != Mode::Push && !crate::wake::supported() {
            return self.toast("Listening on its own is only available on macOS for now.", cx);
        }
        let mut prefs = self.listen_prefs(cx);
        let now = super::home::now_secs();
        prefs.choose(mode, now);
        self.save_listen_prefs(&prefs, cx);
        // The older switch follows, for what still reads it.
        self.set_rest("voice", "wakeWord", Value::Bool(mode == Mode::Wake), cx);
        if mode != Mode::Continuous {
            self.listen.session.offer = None;
            self.listen.session.end_follow();
        }
        let phrase = self.wake_phrase(cx);
        let text = match mode {
            Mode::Push => "Jarvis only listens when you press the button or the shortcut.".to_string(),
            Mode::Wake => format!("Jarvis listens for “{phrase}”."),
            Mode::Continuous if prefs.shadowing(now) => format!("Jarvis listens continuously, in the shadow for {} more day(s): he only shows when he would have answered.", prefs.shadow_until.unwrap_or(now).saturating_sub(now).div_ceil(24 * 3600)),
            Mode::Continuous => "Jarvis listens continuously and answers when he takes it he's meant.".to_string(),
        };
        self.toast(text, cx);
        cx.notify();
    }

    pub(super) fn end_shadow(&mut self, cx: &mut Context<Self>) {
        let mut prefs = self.listen_prefs(cx);
        prefs.shadow_until = Some(super::home::now_secs());
        self.save_listen_prefs(&prefs, cx);
        self.listen.session.offer = None;
        self.toast("The shadow run is over: Jarvis answers when he takes it he's meant.", cx);
        cx.notify();
    }

    pub(super) fn set_listen_sensitivity(&mut self, sensitivity: listen::Sensitivity, cx: &mut Context<Self>) {
        let mut prefs = self.listen_prefs(cx);
        prefs.sensitivity = sensitivity;
        self.save_listen_prefs(&prefs, cx);
    }

    /// How long a first shadow run lasts; changing it restarts one that's running.
    pub(super) fn set_shadow_days(&mut self, days: u32, cx: &mut Context<Self>) {
        let mut prefs = self.listen_prefs(cx);
        let now = super::home::now_secs();
        prefs.shadow_days = days;
        if prefs.shadowing(now) {
            prefs.shadow_until = Some(now + u64::from(days) * 24 * 3600);
        }
        self.save_listen_prefs(&prefs, cx);
    }

    /// Why winfer holds back from listening on its own (a call, screen sharing).
    pub(super) fn listen_held(&self) -> Option<&str> {
        self.listen.mute.why()
    }

    pub(super) fn listen_offer_only(&self) -> bool {
        self.listen.session.offer_only
    }

    /// Once a second: watches for calls and screen sharing, and lets offers lapse.
    pub(super) fn tick_listen(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.listen.session.expire(now) {
            cx.notify();
        }
        if self.listen.exchange.as_ref().is_some_and(|e| !self.voice_on() && now.duration_since(e.at) >= CORRECT_FOR) {
            self.listen.exchange = None;
        }
        if self.listen_mode(cx) == Mode::Push || mic::muted() {
            if self.listen.mute.why().is_some() {
                cx.notify();
            }
            self.listen.mute.reset();
            return;
        }
        if std::mem::replace(&mut self.listen.reading, true) {
            return;
        }
        let read = crate::backend::background(crate::proactive::signals);
        cx.spawn(async move |this, cx| {
            let signals = read.await;
            let _ = this.update(cx, |this, cx| {
                this.listen.reading = false;
                let Ok(signals) = signals else { return };
                if this.listen.mute.update(Instant::now(), &signals) {
                    if this.listen.mute.why().is_some() {
                        this.listen.session.end_follow();
                        this.listen.session.offer = None;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The follow-up window of continuous listening: no capture of its own, the utterances that
    /// begin now count as follow-ups.
    /// None after an answer to something overheard: whoever speaks next hasn't addressed him,
    /// and a follow-up would let it act.
    pub(super) fn listen_follow(&mut self) {
        if !std::mem::take(&mut self.listen.overheard) {
            self.listen.session.follow(Instant::now());
        }
    }

    pub(super) fn listen_following(&self) -> bool {
        self.listen.session.following(Instant::now())
    }

    /// True while the current or just-finished turn is an overheard (`Authority::AnswerOnly`) one.
    pub(super) fn listen_is_overheard(&self) -> bool {
        self.listen.overheard || self.listen.restricted.is_some()
    }

    /// Continuous listening (or Wake mode during an active addressed turn) heard something.
    pub(super) fn listen_heard(&mut self, u: crate::wake::Utterance, cx: &mut Context<Self>) {
        let mode = self.listen_mode(cx);
        let active_turn = !self.listen.overheard && self.listen.restricted.is_none() && self.voice_active_turn();
        let mid_turn_wake = mode == Mode::Wake && active_turn;
        if (mode != Mode::Continuous && !mid_turn_wake) || mic::muted() || self.listen_held().is_some() {
            return;
        }
        let wake_reply_recent = self.voice_wake_reply_recent();
        let Some(u) = sanitize_listen_utterance(u, wake_reply_recent) else {
            return;
        };
        let prefs = self.listen_prefs(cx);
        let (phrase, terms) = (self.wake_phrase(cx), self.speech_terms(cx));
        // What Jarvis said last and what he's writing (and saying) now: his own voice coming back.
        let writing = self.home_model(CONDUCTOR).and_then(|m| {
            let items = &m.read(cx).state.items;
            super::home::answer_of(items).or_else(|| super::home::ended_answer(items).1)
        });
        let answered = self.voice_facts().answered;
        let said = build_said_by_jarvis(answered.as_deref(), writing.as_deref(), wake_reply_recent);
        let context = listen::Context { now: Instant::now(), clock: super::home::now_secs(), phrase: &phrase, terms: &terms, said_by_jarvis: &said, active_turn };
        let heard = self.listen.session.hear(&u, &prefs, &context);
        // Development aid: the decision and its latency, never the words.
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_WAKE_LOG").is_some() {
            let what = match &heard {
                Heard::Nothing => "nothing".to_string(),
                Heard::Command(c) => format!("{c:?}"),
                Heard::Stop => "stop".into(),
                Heard::Attention => "attention".into(),
                Heard::Answer { score, signals, .. } => format!("answer {score} {signals:?}"),
                Heard::Offered => format!("offer {:?}", self.listen.session.offer.as_ref().map(|o| (o.score, o.shadow, o.signals))),
            };
            eprintln!("[listen] {:.1} s of speech → {what} (threshold {})", u.elapsed, prefs.threshold(context.clock));
        }
        match heard {
            Heard::Nothing => self.voice_capture_empty(cx),
            Heard::Command(Spoken::Switch(mode)) => {
                self.voice_capture_empty(cx);
                if mode != Mode::Continuous {
                    self.set_listen_mode(mode, cx);
                    crate::wake::cue();
                }
            }
            Heard::Command(Spoken::Unwatch(how)) => {
                self.voice_capture_empty(cx);
                self.pause_watching(how, cx);
                crate::wake::cue();
            }
            Heard::Command(Spoken::NotYou) => {
                if self.listen_correctable() || self.listen.session.offer.is_some() {
                    self.listen_not_you(cx);
                } else {
                    self.voice_capture_empty(cx);
                }
            }
            Heard::Stop => {
                if self.voice_on() || crate::playback::is_playing() {
                    self.stop_voice(cx);
                }
            }
            Heard::Attention => {
                self.voice_attention(cx);
            }
            Heard::Answer { text, score, signals } => {
                let authority = Authority::of(&signals);
                // Resuming and forgetting only when addressed; done here, never sent on.
                if authority == Authority::Full
                    && let Some(command) = winfer_core::observe::command::command(&text)
                {
                    self.voice_capture_empty(cx);
                    self.observe_command(command, cx);
                    crate::wake::cue();
                    return cx.notify();
                }
                // Something overheard never joins (or narrows) work already running: offered.
                if authority == Authority::AnswerOnly && (self.orchestrator_step(cx).is_some() || self.voice_facts().waiting) {
                    self.voice_capture_empty(cx);
                    self.listen.session.offer = Some(Offer { text, score, signals, shadow: false, at: Instant::now() });
                } else {
                    self.listen_submit(&text, score, signals, authority, cx);
                }
            }
            Heard::Offered => {
                if mid_turn_wake {
                    self.listen.session.offer = None;
                }
                self.voice_capture_empty(cx);
            }
        }
        cx.notify();
    }

    fn listen_submit(&mut self, text: &str, score: f32, signals: Signals, authority: Authority, cx: &mut Context<Self>) {
        let busy = self.orchestrator_step(cx).is_some();
        self.listen.overheard = false;
        if !self.voice_request(text, authority, cx) {
            return;
        }
        let key = self.last_message(cx);
        self.listen.exchange = key.map(|key| Exchange { at: Instant::now(), score, signals, key, own_turn: !busy });
    }

    /// The key of the latest message in Home's chat.
    fn last_message(&self, cx: &App) -> Option<String> {
        let model = self.home_model(CONDUCTOR)?;
        model.read(cx).state.items.iter().rev().find_map(|i| matches!(i, Item::User { .. }).then(|| i.key().to_string()))
    }

    /// The offer in the bubble: its text, and whether it's the shadow run's.
    pub(super) fn listen_offer(&self) -> Option<(String, bool)> {
        self.listen.session.offer.as_ref().map(|o| (o.text.clone(), o.shadow))
    }

    /// The user clicked the offer: it was meant for Jarvis after all.
    pub(super) fn listen_send_offer(&mut self, cx: &mut Context<Self>) {
        let Some(offer) = self.listen.session.offer.take() else { return };
        self.listen_submit(&offer.text, offer.score, offer.signals, Authority::Full, cx);
        cx.notify();
    }

    /// The offer's ✕. In the shadow run it says "that wasn't for you", which counts for the
    /// threshold.
    pub(super) fn listen_dismiss_offer(&mut self, cx: &mut Context<Self>) {
        let Some(offer) = self.listen.session.offer.take() else { return };
        if offer.shadow {
            let mut prefs = self.listen_prefs(cx);
            prefs.correct(Correction { at: super::home::now_secs(), score: offer.score, signals: offer.signals });
            self.save_listen_prefs(&prefs, cx);
        }
        cx.notify();
    }

    /// Whether "not you" has something to take back.
    pub(super) fn listen_correctable(&self) -> bool {
        self.listen.exchange.as_ref().is_some_and(|e| self.voice_on() || e.at.elapsed() < CORRECT_FOR)
    }

    /// Escape while Jarvis is on something he overheard (or offers it): that's a "not you".
    pub(super) fn listen_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.listen.exchange.is_some() && (self.voice_on() || self.voice_speaking()) {
            self.listen_not_you(cx);
            return true;
        }
        let offered = self.listen.session.offer.is_some();
        self.listen_dismiss_offer(cx);
        offered
    }

    /// "Nicht du": quiet at once, the turn aborted, the exchange gone from Home's chat. Only the
    /// signal values are kept.
    pub(super) fn listen_not_you(&mut self, cx: &mut Context<Self>) {
        let Some(exchange) = self.listen.exchange.take() else { return self.listen_dismiss_offer(cx) };
        let mut prefs = self.listen_prefs(cx);
        prefs.correct(Correction { at: super::home::now_secs(), score: exchange.score, signals: exchange.signals });
        self.save_listen_prefs(&prefs, cx);
        self.stop_voice(cx);
        if self.listen.session.corrected(Instant::now()) {
            let hint = "Three corrections in ten minutes: until winfer restarts, Jarvis only offers what he hears in the bubble. Settings → Voice can make him more reserved.";
            self.desktop_notice(hint, cx);
            self.toast(hint, cx);
        }
        self.listen_drop(exchange, cx);
        cx.notify();
    }

    fn listen_drop(&mut self, exchange: Exchange, cx: &mut Context<Self>) {
        let Some(model) = self.home_model(CONDUCTOR) else { return };
        let (at, later, busy, unanswered) = {
            let st = &model.read(cx).state;
            let Some(at) = st.items.iter().position(|i| i.key() == exchange.key) else { return };
            (at, st.items[at + 1..].iter().any(|i| matches!(i, Item::User { .. })), st.busy, at + 1 == st.items.len())
        };
        if exchange.own_turn && !later {
            // Nothing after it yet: its turn is about to start.
            if busy || unanswered {
                self.listen.dropping = Some(exchange.key);
                model.update(cx, |m, cx| m.send(Cmd::Interrupt, cx));
            } else {
                self.listen_unrestrict(cx);
                self.listen.undoing = true;
                model.update(cx, |m, cx| m.send(Cmd::Undo { files: false }, cx));
            }
            return;
        }
        // Others' messages follow, or it joined a turn: only hidden here.
        model.update(cx, |m, cx| {
            let end = if busy { at + 1 } else { m.state.items[at + 1..].iter().position(|i| matches!(i, Item::User { .. })).map_or(m.state.items.len(), |n| at + 1 + n) };
            m.state.items.drain(at..end);
            cx.notify();
        });
        if busy {
            self.queue_for(CONDUCTOR, DISREGARD.to_string(), cx);
        }
    }

    /// A request in the user's own right (spoken to Jarvis, typed): nothing overheard is pending.
    pub(super) fn listen_addressed(&mut self) {
        self.listen.exchange = None;
        self.listen.overheard = false;
    }

    /// Before a message that may only answer goes into the conductor's idle session: it asks
    /// before it runs anything of its own, and the app answers (`listen_decides`).
    pub(super) fn listen_restrict(&mut self, model: &Entity<CodeModel>, cx: &mut Context<Self>) {
        let st = &model.read(cx).state;
        // The conductor starts with auto-approve; before it reports, its mode isn't known.
        let now = if st.session.is_some() { st.mode } else { Permission::Yolo };
        let before = self.listen.restricted.take().map_or(now, |r| r.before);
        self.listen.restricted = Some(Restricted { key: None, before });
        model.update(cx, |m, cx| m.send(Cmd::SetModeOnce(Permission::Ask), cx));
    }

    /// The restricted message went in.
    pub(super) fn listen_restricted_sent(&mut self, cx: &App) {
        let key = self.last_message(cx);
        if let Some(r) = self.listen.restricted.as_mut() {
            r.key = key;
        }
    }

    pub(super) fn listen_unrestrict(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.listen.restricted.take() else { return };
        if let Some(model) = self.home_model(CONDUCTOR) {
            model.update(cx, |m, cx| m.send(Cmd::SetModeOnce(r.before), cx));
        }
    }

    /// The conductor is gone, and its turn with it.
    pub(super) fn listen_forget(&mut self) {
        self.listen.restricted = None;
        self.listen.exchange = None;
        self.listen.dropping = None;
        self.listen.undoing = false;
    }

    /// Why the conductor may not call `tool` now, if it may not.
    pub(super) fn listen_refuses(&self, pane_id: &str, tool: &str, args: &Value) -> Option<String> {
        (pane_id == CONDUCTOR && self.listen.restricted.is_some() && !gate::allows(tool, args)).then(|| gate::refusal(tool))
    }

    /// Whether what the conductor's session asks permission for may run (`None`: not restricted,
    /// the usual answer).
    pub(super) fn listen_decides(&self, pane_id: &str, asked: &str) -> Option<bool> {
        (pane_id == CONDUCTOR && self.listen.restricted.is_some()).then(|| gate::approves(asked))
    }

    /// A conductor turn ended. True when it was taken back: nothing of it is said or shown.
    pub(super) fn listen_turn_ended(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(model) = self.home_model(CONDUCTOR) else { return false };
        if let Some(key) = self.listen.dropping.take() {
            self.listen_unrestrict(cx);
            self.listen.undoing = true;
            let timer = cx.background_executor().clone();
            cx.spawn(async move |_, cx| {
                timer.timer(UNDO_AFTER).await;
                model.update(cx, |m, cx| {
                    // Still the last message: the undo takes exactly this exchange.
                    let last = m.state.items.iter().rev().find(|i| matches!(i, Item::User { .. }));
                    if last.is_some_and(|i| i.key() == key) {
                        m.send(Cmd::Undo { files: false }, cx);
                    }
                });
            })
            .detach();
            return true;
        }
        let answered = self.listen.restricted.as_ref().is_some_and(|r| {
            let items = &model.read(cx).state.items;
            // Not before the turn that holds the restricted message is the one that ended.
            match r.key.as_ref().and_then(|k| items.iter().position(|i| i.key() == k)) {
                Some(at) => crate::voice::stream::ended_turn(items).is_some_and(|(user, _)| user >= at),
                None => true,
            }
        });
        if answered {
            self.listen_unrestrict(cx);
            self.listen.overheard = true;
        }
        if let Some(e) = self.listen.exchange.as_mut() {
            e.at = Instant::now();
        }
        false
    }

    /// Home's chat changed: the notice of our own undo doesn't belong in it.
    pub(super) fn listen_tidy(&mut self, cx: &mut Context<Self>) {
        if !self.listen.undoing {
            return;
        }
        let Some(model) = self.home_model(CONDUCTOR) else { return };
        let ours = |i: Option<&Item>| matches!(i, Some(Item::Notice { text, error: false, .. }) if text.starts_with("Undid last turn"));
        if ours(model.read(cx).state.items.last()) {
            self.listen.undoing = false;
            model.update(cx, |m, cx| {
                m.state.items.pop();
                cx.notify();
            });
        }
    }

    /// The offer in the main window (without the bubble).
    pub(super) fn render_listen_offer(&mut self, c: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (text, shadow) = self.listen_offer()?;
        let c = *c;
        let button = |id: &'static str, label: &'static str| div().id(id).px_2().py_1().rounded_md().cursor_pointer().text_size(px(12.0)).hover(move |d| d.bg(c.hover)).child(label);
        Some(
            div().absolute().bottom(px(if self.voice_on() { 140.0 } else { 16.0 })).left_0().right_0().flex().justify_center()
                .child(
                    div().id("listen-offer").w(px(400.0)).flex().flex_col().gap_1().rounded_xl().border_1().border_color(c.edge).bg(c.raised).shadow_lg().px_3().py_2().occlude()
                        .child(div().text_size(px(11.0)).text_color(c.subtle).child(offer_title(shadow)))
                        .child(div().text_size(px(12.5)).text_color(c.fg).whitespace_normal().child(text.chars().take(280).collect::<String>()))
                        .child(div().flex().justify_end().gap_1()
                            .child(button("listen-offer-no", "Not for you").text_color(c.muted).on_click(cx.listener(|this, _, _, cx| this.listen_dismiss_offer(cx))))
                            .child(button("listen-offer-send", "Send to Jarvis").text_color(c.accent).on_click(cx.listener(|this, _, _, cx| this.listen_send_offer(cx))))),
                )
                .into_any_element(),
        )
    }
}

/// What an offer is headed with, here and in the bubble's panel.
pub(super) fn offer_title(shadow: bool) -> &'static str {
    if shadow { "Shadow run: Jarvis would have answered" } else { "Was that for Jarvis?" }
}

/// Drops an utterance that is purely Jarvis's own wake-reply echo ("Hmm?", "Yes, sir?", "Hm?",
/// "Ja, Sir?") and strips a leading wake-reply echo when the user started talking right over it.
fn sanitize_listen_utterance(mut u: crate::wake::Utterance, wake_reply_recent: bool) -> Option<crate::wake::Utterance> {
    if crate::spoken::is_wake_reply_echo(&u.text) {
        return None;
    }
    if wake_reply_recent {
        let stripped = crate::spoken::strip_wake_reply_echo(&u.text);
        if stripped.is_empty() {
            return None;
        }
        u.text = stripped;
    }
    Some(u)
}

/// What Jarvis said recently (including wake-reply phrases when a wake reply just played) for
/// addressee echo filtering.
fn build_said_by_jarvis(answered: Option<&str>, writing: Option<&str>, wake_reply_recent: bool) -> String {
    let mut parts: Vec<&str> = [answered, writing].into_iter().flatten().filter(|s| !s.is_empty()).collect();
    if wake_reply_recent {
        parts.extend(crate::spoken::all_wake_reply_phrases().iter().copied());
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::{build_said_by_jarvis, sanitize_listen_utterance};
    use crate::listen::{Context, Heard, Prefs, Session};
    use crate::wake::Utterance;
    use std::time::{Duration, Instant};

    fn utt(text: &str) -> Utterance {
        Utterance { text: text.into(), elapsed: 0.6, rms: 0.08, playback: false, gap: Some(1.0) }
    }

    #[test]
    fn listen_ui_ignores_wake_reply_echo_and_preserves_follow_up() {
        let mut session = Session::default();
        let prefs = Prefs::default();
        let now = Instant::now();
        let clock = 1000 * 24 * 3600;
        let terms: Vec<String> = Vec::new();

        // 1. User calls Jarvis by name -> Heard::Attention opens follow-up window (and plays wake_reply).
        let ctx = Context { now, clock, phrase: "Hey Jarvis", terms: &terms, said_by_jarvis: "", active_turn: false };
        assert_eq!(session.hear(&utt("Jarvis"), &prefs, &ctx), Heard::Attention);
        assert!(session.following(now));

        // 2. Jarvis's own wake reply echoes back: dropped by sanitize_listen_utterance AND flagged as echo by Session::hear.
        let said = build_said_by_jarvis(None, None, true);
        assert!(said.contains("Hmm?") && said.contains("Yes, sir?") && said.contains("Hm?") && said.contains("Ja, Sir?"));
        for reply in ["Hmm?", "Yes, sir?", "Hm?", "Ja, Sir?"] {
            assert!(sanitize_listen_utterance(utt(reply), true).is_none(), "{reply:?}");
            let echo_ctx = Context { now: now + Duration::from_secs(1), clock, phrase: "Hey Jarvis", terms: &terms, said_by_jarvis: &said, active_turn: false };
            assert_eq!(session.hear(&utt(reply), &prefs, &echo_ctx), Heard::Nothing, "{reply:?}");
        }
        // Follow-up window stayed open through the echo!
        assert!(session.following(now + Duration::from_secs(2)));

        // 3. User starts speaking right over Jarvis's wake reply -> leading echo is stripped and command is answered.
        let cleaned = sanitize_listen_utterance(utt("Yes, sir? open the browser"), true).unwrap();
        assert_eq!(cleaned.text, "open the browser");
        let cmd_ctx = Context { now: now + Duration::from_secs(2), clock, phrase: "Hey Jarvis", terms: &terms, said_by_jarvis: &said, active_turn: false };
        assert!(matches!(session.hear(&cleaned, &prefs, &cmd_ctx), Heard::Answer { ref text, .. } if text == "open the browser"));
    }
}
