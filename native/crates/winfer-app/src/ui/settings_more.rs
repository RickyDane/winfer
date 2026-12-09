//! Settings → Voice (one page, in the order a request travels: Listen, Think, Speak, Speak up on
//! its own) and AI (mockups/settings-overhaul/ai.html), plus the buttons and cards those pages and
//! Accounts share.

use crate::theme::{T_MD, T_SM, T_XS};
use crate::listen::{Mode, Sensitivity};
use super::settings_kit::{alpha, badge, icon_tile, panel, radio, section};
use super::*;
use crate::audio;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use winfer_backend::{chatgpt, llm, realtime};

/// The providers the AI can run on, in the order the automatic choice tries them.
const LLM_PROVIDERS: [(&str, &str); 3] = [("chatgpt", "ChatGPT"), ("codex", "Codex"), ("claude", "Claude Code")];
/// The input-level history the microphone test draws (one bar per sample).
const LEVEL_BARS: usize = 36;

fn title_case(v: &str) -> String {
    let mut chars = v.chars();
    chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

/// What a live conversation would use with the current choice.
/// The speech to text in use: "openai" when chosen, else the device's.
pub fn speech_to_text(setting: &str) -> &'static str {
    if setting == "openai" { "openai" } else { "device" }
}

/// The assistant's name on the Voice page, from the wake phrase: its last word ("Hey Jarvis" →
/// "Jarvis", "OK Alfred" → "Alfred"); "Jarvis" without one.
pub(super) fn assistant_name(phrase: &str) -> String {
    phrase
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .rfind(|w| !w.is_empty())
        .map_or_else(|| "Jarvis".to_string(), title_case)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Btn {
    Plain,
    Primary,
    Ghost,
}

/// A button: bordered, filled with the accent, or quiet; with an optional icon.
pub(super) fn btn(c: Colors, id: impl Into<ElementId>, icon: Option<IconName>, label: impl Into<SharedString>, kind: Btn, enabled: bool) -> Stateful<Div> {
    let d = div().id(id).flex_shrink_0().h(px(26.0)).flex().items_center().gap_1p5().px_2p5().rounded_md().text_size(T_SM);
    let d = match kind {
        Btn::Plain => d.border_1().border_color(c.edge).bg(c.raised).text_color(c.fg).when(enabled, |d| d.hover(move |d| d.bg(c.hover))),
        Btn::Primary => d.bg(c.accent).text_color(c.on_accent).font_weight(FontWeight::MEDIUM).when(enabled, |d| d.hover(|d| d.opacity(0.9))),
        Btn::Ghost => d.text_color(c.muted).when(enabled, |d| d.hover(move |d| d.bg(c.hover).text_color(c.fg))),
    };
    d.when(enabled, |d| d.cursor_pointer()).when(!enabled, |d| d.opacity(0.45)).when_some(icon, |d, i| d.child(Icon::new(i).size(px(13.0)))).child(label.into())
}

/// A short note with an icon and a bold first line.
pub(super) fn note_tile(c: Colors, icon: IconName, title: &str, text: &str) -> super::settings_kit::Panel {
    panel(c).flex_1().min_w_0().flex_row().items_start().gap_2p5().px_3().py_2p5()
        .child(div().pt(px(1.0)).text_color(c.accent).child(Icon::new(icon).size(px(15.0))))
        .child(div().flex_1().min_w_0().flex().flex_col().gap_0p5().text_size(T_SM).line_height(px(17.0))
            .child(div().font_weight(FontWeight::MEDIUM).text_color(c.fg).child(title.to_string()))
            .child(div().text_color(c.muted).child(text.to_string())))
}

/// A result as a badge in place (green when it worked, red with the error otherwise).
pub(super) fn result_badge(c: Colors, r: &Result<String, String>) -> AnyElement {
    match r {
        Ok(t) => badge(c.success, t.clone()).child(Icon::new(IconName::Check).size(px(11.0))).into_any_element(),
        Err(t) => div().min_w_0().text_size(px(11.5)).text_color(c.danger).child(t.clone()).into_any_element(),
    }
}

/// A row inside a card: label and hint on the left, the control on the right.
pub(super) fn card_row(c: Colors, label: &str, hint: Option<String>, control: impl IntoElement) -> Div {
    card_row_marked(c, label, None, hint, control)
}

/// [`card_row`] with a reset mark after the label.
pub(super) fn card_row_marked(c: Colors, label: &str, mark: Option<AnyElement>, hint: Option<String>, control: impl IntoElement) -> Div {
    div().flex().items_center().gap(px(16.0)).min_h(px(52.0)).px(crate::theme::SP_7).py(crate::theme::SP_4)
        .child(div().flex_1().min_w_0().flex().flex_col().gap_0p5()
            .child(div().flex().items_center().gap_2().text_size(T_MD).text_color(c.fg).child(label.to_string()).children(mark))
            .when_some(hint, |d, h| d.child(div().text_size(T_SM).text_color(c.subtle).child(h))))
        .child(div().flex_shrink_0().flex().items_center().gap_2().child(control))
}

/// A group of one agent: its mark and name above the card (the mockup's `.glabel.prov`), then the
/// card opening with a line about it.
fn agent_group(c: Colors, provider: &str, title: &str, sub: &str, rows: Vec<AnyElement>) -> Div {
    div().flex().flex_col().gap(px(6.0))
        .child(div().flex().items_center().gap_2().mx(px(2.0)).text_size(T_SM).font_weight(FontWeight::SEMIBOLD).text_color(c.fg)
            .child(crate::ui::code_pickers::mark(c, provider, 15.0, 1.0)).child(title.to_string()))
        .child(panel(c).overflow_hidden().child(div().px(crate::theme::SP_7).pt(crate::theme::SP_5).pb(crate::theme::SP_2).text_size(T_SM).text_color(c.subtle).child(sub.to_string())).children(rows))
}

/// An agent's brand mark on a tile.
pub(super) fn agent_mark(c: Colors, provider: &str, size: f32) -> Div {
    div().size(px(size)).flex_shrink_0().flex().items_center().justify_center().rounded(px(size * 0.27)).bg(c.hover).child(crate::ui::code_pickers::mark(c, provider, size * 0.55, 1.0))
}

struct Inputs {
    api_key: Entity<InputState>,
    writer_model: Entity<InputState>,
    /// Spoken updates' (and live voice's) Fish Audio voice (reference_id), and API key.
    fish_voice: Entity<InputState>,
    /// The voices for English and German (empty: `fish_voice`).
    fish_voice_en: Entity<InputState>,
    fish_voice_de: Entity<InputState>,
    local_model: Entity<InputState>,
    fish_key: Entity<InputState>,
    fish_model: Entity<InputState>,
    /// Settings → Home: the conductor's and the task orchestrators' winfer code models.
    conductor_model: Entity<InputState>,
    task_model: Entity<InputState>,
    /// Settings → Voice → Input: the wake phrase.
    wake_phrase: Entity<InputState>,
}

#[derive(Default)]
pub(super) struct MoreSettings {
    inputs: Option<Inputs>,
    pub(super) local_voice: super::local_voice_ui::LocalVoiceUi,
    has_key: Option<bool>,
    voice_result: Option<Result<String, String>>,
    /// A Fish Audio API key is saved; what saving it or the Test did; the Test is running.
    has_fish_key: Option<bool>,
    fish_result: Option<Result<String, String>>,
    fish_test: Option<Result<String, String>>,
    fish_testing: bool,
    devices: Vec<String>,
    level: Arc<AtomicU32>,
    /// The input levels of the running (or last) microphone test, oldest first.
    levels: Vec<f32>,
    testing: bool,
    mic_result: Option<Result<String, String>>,
    signed_in: Option<(bool, Option<String>)>,
    models: Vec<String>,
    busy: Option<&'static str>,
    ai_result: Option<Result<String, String>>,
    /// The provider changed: empty the model field on the next render.
    writer_reset: bool,
}

impl Root {
    fn voice_str(&self, key: &str, cx: &App) -> Option<String> {
        self.state.read(cx).rest.get("voice").and_then(|v| v[key].as_str()).map(str::to_string)
    }

    fn more_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.more.inputs.is_some() {
            return;
        }
        let writer_value = self.voice_str("writerModel", cx).unwrap_or_default();
        let api_key = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("sk-…"));
        let writer_model = cx.new(|cx| InputState::new(window, cx).placeholder("CLI default").default_value(writer_value));
        let fish_voice_value = self.voice_str("fishVoice", cx).unwrap_or_default();
        let fish_voice = cx.new(|cx| InputState::new(window, cx).placeholder(crate::spoken::DEFAULT_VOICE).default_value(fish_voice_value));
        let fish_key = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Fish Audio API key"));
        let fish_model_value = self.voice_str("fishModel", cx).unwrap_or_default();
        let fish_model = cx.new(|cx| InputState::new(window, cx).placeholder(crate::spoken::FISH_MODEL).default_value(fish_model_value));
        cx.subscribe(&fish_model, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                let model = input.read(cx).value().trim().to_string();
                this.set_rest("voice", "fishModel", if model.is_empty() || model == crate::spoken::FISH_MODEL { Value::Null } else { json!(model) }, cx);
                this.warm_acks(cx);
            }
        })
        .detach();
        cx.subscribe(&fish_key, |_, _, _: &InputEvent, cx| cx.notify()).detach();
        cx.subscribe(&fish_voice, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                let id = input.read(cx).value().trim().to_string();
                this.set_rest("voice", "fishVoice", if id.is_empty() || id == crate::spoken::DEFAULT_VOICE { Value::Null } else { json!(id) }, cx);
                this.warm_acks(cx);
            }
        })
        .detach();
        let [fish_voice_en, fish_voice_de] = ["fishVoiceEn", "fishVoiceDe"].map(|key| {
            let value = self.voice_str(key, cx).unwrap_or_default();
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Same as Voice").default_value(value));
            cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let id = input.read(cx).value().trim().to_string();
                    this.set_rest("voice", key, if id.is_empty() { Value::Null } else { json!(id) }, cx);
                    this.warm_acks(cx);
                }
            })
            .detach();
            input
        });
        let home = super::home::home_settings(self.state.read(cx));
        let conductor_model = cx.new(|cx| InputState::new(window, cx).placeholder("winfer code default").default_value(home.conductor_model.unwrap_or_default()));
        let task_model = cx.new(|cx| InputState::new(window, cx).placeholder("winfer code default").default_value(home.task_model.unwrap_or_default()));
        for (input, key) in [(&conductor_model, "conductorModel"), (&task_model, "taskModel")] {
            cx.subscribe(input, move |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.set_rest("home", key, json!(input.read(cx).value().trim()), cx);
                }
            })
            .detach();
        }
        let wake_value = self.voice_str("wakeWordText", cx).unwrap_or_default();
        let wake_phrase = cx.new(|cx| InputState::new(window, cx).placeholder(crate::wake::detect::DEFAULT_PHRASE).default_value(wake_value));
        cx.subscribe(&wake_phrase, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                let text = input.read(cx).value().trim().to_string();
                this.set_rest("voice", "wakeWordText", if text.is_empty() { Value::Null } else { json!(text) }, cx);
            }
        })
        .detach();
        cx.subscribe(&api_key, |_, _, _: &InputEvent, cx| cx.notify()).detach();
        cx.subscribe(&writer_model, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                this.set_rest("voice", "writerModel", json!(input.read(cx).value().trim()), cx);
            }
        })
        .detach();
        let local_value = self.voice_str("localModel", cx).unwrap_or_default();
        let local_model = cx.new(|cx| InputState::new(window, cx).placeholder("The server's first model").default_value(local_value));
        cx.subscribe(&local_model, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                let model = input.read(cx).value().trim().to_string();
                this.set_rest("voice", "localModel", if model.is_empty() { Value::Null } else { json!(model) }, cx);
            }
        })
        .detach();
        self.more.inputs = Some(Inputs { local_model, api_key, writer_model, fish_voice, fish_voice_en, fish_voice_de, fish_key, fish_model, conductor_model, task_model, wake_phrase });
        self.refresh_more(cx);
    }

    fn refresh_more(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (key, status, devices, fish) = backend::background(|| {
                let status = serde_json::to_value(chatgpt::chatgpt_status()).unwrap_or_default();
                (realtime::realtime_has_api_key(), status, audio::input_devices(), crate::spoken::has_api_key())
            })
            .await
            .unwrap_or((false, Value::Null, Vec::new(), false));
            let signed = status["signedIn"] == true;
            let models = if signed { tauri::async_runtime::spawn(chatgpt::chatgpt_models()).await.ok().and_then(Result::ok).unwrap_or_default() } else { Vec::new() };
            let _ = this.update(cx, |this, cx| {
                this.more.has_key = Some(key);
                this.more.has_fish_key = Some(fish);
                this.more.signed_in = Some((signed, status["email"].as_str().map(str::to_string)));
                this.more.models = models;
                this.more.devices = devices;
                cx.notify();
            });
        })
        .detach();
    }

    fn save_api_key(&mut self, key: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let saved = key.is_some();
        let result = realtime::realtime_set_api_key(key);
        self.more.voice_result = Some(match result {
            Ok(()) => {
                self.more.has_key = Some(saved);
                if let Some(i) = &self.more.inputs {
                    i.api_key.update(cx, |s, cx| s.set_value("", window, cx));
                }
                Ok(if saved { "Saved".into() } else { "Removed".into() })
            }
            Err(e) => Err(e),
        });
        cx.notify();
    }

    fn save_fish_key(&mut self, key: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let saved = key.is_some();
        self.more.fish_result = Some(match crate::spoken::set_api_key(key) {
            Ok(()) => {
                self.more.has_fish_key = Some(saved);
                if let Some(i) = &self.more.inputs {
                    i.fish_key.update(cx, |s, cx| s.set_value("", window, cx));
                }
                if saved {
                    self.warm_acks(cx);
                }
                Ok(if saved { "Saved".into() } else { "Removed".into() })
            }
            Err(e) => Err(e),
        });
        cx.notify();
    }

    /// Speaks a sample in `lang`'s ("en" or "de") chosen voice, with the key typed in (else the
    /// saved one).
    fn test_fish(&mut self, lang: &'static str, cx: &mut Context<Self>) {
        let Some(inputs) = &self.more.inputs else { return };
        let typed = Some(inputs.fish_key.read(cx).value().trim().to_string()).filter(|k| !k.is_empty());
        let typed_voice = |input: &Entity<InputState>| json!(input.read(cx).value().trim());
        let voices = json!({ "fishVoice": typed_voice(&inputs.fish_voice), "fishVoiceEn": typed_voice(&inputs.fish_voice_en), "fishVoiceDe": typed_voice(&inputs.fish_voice_de) });
        let voice = crate::spoken::Voices::from_settings(Some(&voices)).for_language(lang).to_string();
        let model = inputs.fish_model.read(cx).value().trim().to_string();
        self.more.fish_testing = true;
        self.more.fish_test = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = backend::background(move || crate::spoken::speak_test(typed, &voice, &model, lang)).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.more.fish_testing = false;
                this.more.fish_test = Some(result.map(|()| "Played".to_string()).map_err(|e| e.lines().next().unwrap_or_default().chars().take(120).collect()));
                cx.notify();
            });
        })
        .detach();
    }

    fn test_mic(&mut self, cx: &mut Context<Self>) {
        self.more.testing = true;
        self.more.mic_result = None;
        self.more.levels.clear();
        let device = self.voice_str("inputDevice", cx);
        let level = self.more.level.clone();
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(80)).await;
                let alive = this.update(cx, |this, cx| {
                    let now = f32::from_bits(this.more.level.load(Ordering::Relaxed));
                    this.more.levels.push(now);
                    if this.more.levels.len() > LEVEL_BARS {
                        this.more.levels.remove(0);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = backend::background(move || audio::test_microphone(device, level)).await.unwrap_or_else(|e| Err(e.to_string()));
            drop(poll);
            let _ = this.update(cx, |this, cx| {
                this.more.testing = false;
                this.more.mic_result = Some(match result {
                    Ok((name, peak)) if peak < 0.005 => Err(format!("Very quiet on “{name}”. Speak up or pick another microphone.")),
                    Ok((name, _)) => Ok(format!("Heard you on “{name}”")),
                    Err(e) => Err(e),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// A card to pick one of a few options: icon, title, a line on what it means and badges.
    #[allow(clippy::too_many_arguments)]
    fn choice_card(&self, c: Colors, id: String, on: bool, enabled: bool, lead: impl IntoElement, title: &str, text: &str, badges: Vec<AnyElement>, cx: &mut Context<Self>, pick: impl Fn(&mut Self, &mut Context<Self>) + 'static) -> Stateful<Div> {
        div().id(SharedString::from(id)).flex_1().min_w_0().flex().flex_col().gap_2().p_3().rounded(px(10.0)).bg(c.panel)
            .border_1().border_color(if on { c.accent } else { c.edge })
            .when(on, |d| d.bg(alpha(c.accent, 0.06)))
            .when(enabled && !on, |d| d.cursor_pointer().hover(move |d| d.bg(c.hover)))
            .when(!enabled, |d| d.opacity(0.55))
            .when(enabled, |d| d.on_click(cx.listener(move |this, _, _, cx| pick(this, cx))))
            .child(div().flex().items_center().gap_2()
                .child(lead)
                .child(div().flex_1().min_w_0().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(title.to_string())))
            .child(div().flex_1().text_size(px(11.5)).line_height(px(16.0)).text_color(c.subtle).child(text.to_string()))
            .child(div().flex().items_end().gap_1().child(div().flex_1().min_w_0().flex().flex_wrap().gap_1().children(badges)).child(radio(c, on)))
    }

    // ───────────────────────── Voice ─────────────────────────

    /// Jarvis can hear a request (the device's recognizer, or OpenAI's with a key saved). None until
    /// the keychain has been asked.
    fn voice_ready(&self, cx: &App) -> Option<bool> {
        match speech_to_text(&self.voice_str("stt", cx).unwrap_or_default()) {
            "openai" => self.more.has_key,
            _ => Some(crate::dictation::supported()),
        }
    }

    /// Settings → Voice: one page, in the order a request travels.
    pub(super) fn page_voice(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.more_inputs(window, cx);
        self.apply_voice_engine(cx);
        div().flex().flex_col().gap_4().pt(px(20.0))
            .child(self.voice_hero(c, cx))
            .child(section(c, "Local only", Some("everything on your own machines".into())))
            .child(self.voice_tier(c, cx))
            .child(section(c, "Listen", Some("your microphone, the wake phrase, the shortcut".into())))
            .child(self.voice_listen(c, cx))
            .child(section(c, "Desktop companion", Some("Jarvis in a bubble on your desktop".into())))
            .child(self.voice_desktop(c, cx))
            .child(self.voice_think(c, cx))
            .child(section(c, "Speak", Some("Fish Audio, or a voice on this computer".into())))
            .when(crate::local_voice::SUPPORTED, |d| d.child(self.voice_local(c, cx)))
            .child(self.voice_speak(c, cx))
            .child(section(c, "Speak up on its own", None))
            .child(self.voice_updates(c, cx))
            .child(self.voice_proactive(c, cx))
    }

    /// The wake phrase in use, and whether listening for it is on.
    fn wake_phrase_on(&self, cx: &App) -> (String, bool) {
        let phrase = self.voice_str("wakeWordText", cx).map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).unwrap_or_else(|| crate::wake::detect::DEFAULT_PHRASE.to_string());
        (phrase, self.listen_mode(cx) == crate::listen::Mode::Wake)
    }

    fn voice_hero(&mut self, c: Colors, cx: &mut Context<Self>) -> super::settings_kit::Panel {
        let mono = crate::fonts::mono(cx);
        // Unknown until the keychain and Codex have been asked.
        let ready = self.voice_ready(cx);
        let text_only = self.voiceless();
        let (phrase, wake) = self.wake_phrase_on(cx);
        let keys = commands::keys_for(&Command::LiveVoice, self.state.read(cx));
        let (dot, state) = match ready {
            Some(true) if text_only => (c.warning, "ready · text only, no voice (see Speak below)"),
            Some(true) => (c.success, "ready"),
            Some(false) => (c.warning, "not set up yet"),
            None => (c.muted, "checking…"),
        };
        panel(c).flex_row().items_center().gap_3p5().px_4().py_3p5()
            .child(icon_tile(c.accent, IconName::AudioWaveform, 38.0))
            .child(div().flex_1().min_w_0().flex().flex_col().gap_0p5()
                .child(div().flex().items_center().gap_2().text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD).text_color(c.fg)
                    .child(assistant_name(&phrase))
                    .children(self.local_badge(c))
                    .child(div().size(px(7.0)).rounded_full().bg(dot))
                    .child(div().text_size(px(11.5)).font_weight(FontWeight::NORMAL).text_color(dot).child(state)))
                .child(div().text_size(T_SM).text_color(c.subtle).child("Hears you, answers aloud and operates winfer."))
                .child(div().flex().flex_wrap().items_center().gap_1().text_size(T_SM).text_color(c.subtle)
                    .child("Start it with")
                    .when(wake, |d| d.child(div().text_color(c.fg).child(format!("“{phrase}”"))).child(","))
                    .child("the wave button in the title bar")
                    .when_some(keys, |d, k| d.child("or").child(super::settings_kit::kbd(c, &mono, &k)))))
    }

    pub(super) fn local_model_input(&self) -> Option<Entity<InputState>> {
        self.more.inputs.as_ref().map(|i| i.local_model.clone())
    }

    /// Nothing to speak with, in either language (once the keychain has been asked).
    fn voiceless(&self) -> bool {
        self.more.has_fish_key.is_some_and(|key| ["de", "en"].iter().all(|lang| crate::local_voice::plan_for(lang, key) == crate::local_voice::Plan::Silent))
    }

    /// Listen: the microphone, the wake phrase and the shortcut.
    fn voice_listen(&mut self, c: Colors, cx: &mut Context<Self>) -> super::settings_kit::Panel {
        let mono = crate::fonts::mono(cx);
        let selected = self.voice_str("inputDevice", cx).unwrap_or_default();
        let mut options = vec![(String::new(), "System default".to_string())];
        options.extend(self.more.devices.iter().map(|d| (d.clone(), d.clone())));
        let missing = !selected.is_empty() && !self.more.devices.contains(&selected);
        if missing {
            options.push((selected.clone(), format!("{selected} — not connected")));
        }
        let current = options.iter().find(|o| o.0 == selected).map_or_else(|| "System default".to_string(), |o| o.1.clone());
        let mic_select = self.select_button_flex("input-device", current, options, 300.0, false, c, cx, |this, v, cx| {
            this.more.mic_result = None;
            this.set_rest("voice", "inputDevice", if v.is_empty() { Value::Null } else { json!(v) }, cx);
        });
        let testing = self.more.testing;
        let mut bars = div().flex_1().flex().items_end().gap(px(2.0)).h(px(24.0));
        let levels = &self.more.levels;
        for i in 0..LEVEL_BARS {
            let v = levels.len().checked_sub(LEVEL_BARS - i).and_then(|j| levels.get(j)).copied();
            let h = v.map_or(2.0, |v| (v * 12.0).clamp(0.0, 1.0) * 20.0 + 2.0);
            bars = bars.child(div().flex_1().h(px(h)).rounded_full().bg(if v.is_some() { c.success } else { c.border_strong }));
        }
        let mic = div().flex().flex_col().gap_2().px_4().py(px(11.0))
            .child(div().flex().items_center().gap_3()
                .child(div().flex_1().min_w_0().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child("Microphone"))
                .child(div().w(px(260.0)).child(mic_select))
                .child(btn(c, "mic-test", Some(IconName::AudioWaveform), if testing { "Listening…" } else { "Test" }, Btn::Plain, !testing).on_click(cx.listener(move |this, _, _, cx| {
                    if !testing {
                        this.test_mic(cx);
                    }
                }))))
            .child(div().flex().items_center().gap_3()
                .child(div().w(px(70.0)).text_size(T_XS).text_color(c.subtle).child(if testing { "speak now" } else { "input level" }))
                .child(bars)
                .when_some(self.more.mic_result.as_ref(), |d, r| d.child(result_badge(c, r))))
            .when(missing, |d| d.child(div().text_size(px(11.5)).text_color(c.subtle).child("Not plugged in: the system default is used until it's back.")));

        let supported = crate::wake::supported();
        let listen = self.listen_prefs(cx);
        let mode = self.listen_mode(cx);
        let modes: Vec<(String, String)> = Mode::ALL.iter().filter(|m| supported || **m == Mode::Push).map(|m| (m.id().to_string(), m.label().to_string())).collect();
        let mode_select = self.select_button_flex("listen-mode", mode.label().to_string(), modes, 170.0, false, c, cx, |this, v, cx| {
            if let Some(m) = Mode::of(&v) {
                this.set_listen_mode(m, cx);
            }
        });
        let phrase = self.more.inputs.as_ref().unwrap().wake_phrase.clone();
        let mode_hint = match mode {
            _ if !supported => "Listening on its own is only on macOS for now.".to_string(),
            Mode::Push => format!("The wave button, the shortcut or the bubble. {} switches modes from any app.", super::desktop_ui::shortcut(super::desktop_ui::Pick::NextMode)),
            Mode::Wake => "Say it, then what you need. Recognized on this Mac; nothing is sent anywhere until you say it. Saying it, or talking, while winfer speaks stops it.".to_string(),
            Mode::Continuous => "The microphone stays open. Recognized on this Mac, and only what Jarvis takes as meant for him is sent. Without his name or a follow-up he only answers; “not you” takes it back. Paused during calls and screen sharing.".to_string(),
        };
        let continuous = (mode == Mode::Continuous).then(|| {
            let sensitivities: Vec<(String, String)> = Sensitivity::ALL.iter().map(|s| (s.id().to_string(), s.label().to_string())).collect();
            let sensitivity = self.select_button_flex("listen-sensitivity", listen.sensitivity.label().to_string(), sensitivities, 170.0, false, c, cx, |this, v, cx| {
                if let Some(s) = Sensitivity::of(&v) {
                    this.set_listen_sensitivity(s, cx);
                }
            });
            let now = super::home::now_secs();
            let days = |d: u32| if d == 0 { "None".to_string() } else if d == 1 { "1 day".to_string() } else { format!("{d} days") };
            let choices: Vec<(String, String)> = crate::listen::SHADOW_CHOICES.iter().map(|&d| (d.to_string(), days(d))).collect();
            let shadow = self.select_button_flex("listen-shadow", days(listen.shadow_days), choices, 110.0, false, c, cx, |this, v, cx| {
                if let Ok(d) = v.parse() {
                    this.set_shadow_days(d, cx);
                }
            });
            let running = listen.shadowing(now);
            let shadow_hint = if running {
                format!("Running for {} more day(s): Jarvis only shows when he would have answered.", listen.shadow_until.unwrap_or(now).saturating_sub(now).div_ceil(24 * 3600))
            } else {
                "At first, Jarvis only shows when he would have answered.".to_string()
            };
            let answers = format!("Answers from {:.2} (raised by recent corrections), offers silently from {:.2}.", listen.threshold(now), crate::listen::addressee::OFFER);
            div()
                .child(card_row(c, "How readily Jarvis answers", Some(answers), div().w(px(170.0)).child(sensitivity)).border_t_1().border_color(c.border))
                .child(card_row(c, "Shadow run", Some(shadow_hint), div().flex().items_center().gap_2()
                    .when(running, |d| d.child(btn(c, "listen-end-shadow", None, "End now", Btn::Plain, true).on_click(cx.listener(|this, _, _, cx| this.end_shadow(cx)))))
                    .child(div().w(px(110.0)).child(shadow))).border_t_1().border_color(c.border))
        });
        let keys = commands::keys_for(&Command::LiveVoice, self.state.read(cx));
        let pauses = crate::voice::ears::PAUSE_CHOICES.map(|s| (s.to_string(), format!("{s} s")));
        let pause = format!("{} s", self.end_pause(cx).as_secs_f64());
        let pause_select = self.select_button_flex("end-pause", pause, pauses.to_vec(), 110.0, false, c, cx, |this, v, cx| {
            this.set_rest("voice", "endPause", v.parse::<f64>().map_or(Value::Null, |s| json!(s)), cx);
        });
        panel(c).overflow_hidden()
            .child(mic)
            .child(card_row_marked(c, "Listening", self.reset_mark("voice.listening", c, cx), Some(mode_hint), div().w(px(170.0)).child(mode_select)).border_t_1().border_color(c.border))
            .when(mode != Mode::Push, |d| d.child(card_row(c, "Wake phrase", Some("Two words or more work best. Listening continuously, its last word is Jarvis's name.".into()), div().w(px(190.0)).child(Input::new(&phrase))).border_t_1().border_color(c.border)))
            .children(continuous)
            .child(card_row_marked(c, "Pause before sending", self.reset_mark("voice.endPause", c, cx), Some("How long you can stop to think before a spoken request is sent.".into()), div().w(px(110.0)).child(pause_select)).border_t_1().border_color(c.border))
            .child(card_row(c, "Shortcut", Some("Starts or stops a conversation from anywhere in winfer.".into()), match keys {
                Some(k) => super::settings_kit::kbd(c, &mono, &k).into_any_element(),
                None => div().text_size(T_SM).text_color(c.subtle).child("none").into_any_element(),
            }).border_t_1().border_color(c.border))
    }

    /// Desktop mode, the mute switch and their global shortcuts.
    fn voice_desktop(&mut self, c: Colors, cx: &mut Context<Self>) -> super::settings_kit::Panel {
        use super::desktop_ui::{Pick, shortcut};
        let supported = crate::desktop::platform().supported();
        let prefs = self.desktop_prefs(cx);
        let on = supported && prefs.on;
        let mode = self.toggle("desktop-mode", on, c, cx, move |this, cx| this.set_desktop_mode(!on, cx));
        let muted = prefs.muted;
        let mute = self.toggle("mic-mute", muted, c, cx, move |this, cx| this.mute_from_settings(!muted, cx));
        let mode_hint = if supported {
            format!("Only a bubble on your desktop and a menu bar item, also at launch; the main window opens from their menus. {} switches from any app; {} types to Jarvis.", shortcut(Pick::ToggleMode), shortcut(Pick::Type))
        } else {
            "Not available on this system yet (macOS only).".to_string()
        };
        let mut mute_hint = "While muted, winfer doesn't open the microphone: no wake phrase, no dictation.".to_string();
        if supported {
            mute_hint = format!("{mute_hint} {} from any app.", shortcut(Pick::ToggleMute));
        }
        panel(c).overflow_hidden()
            .child(card_row(c, "Desktop mode", Some(mode_hint), mode))
            .child(card_row(c, "Mute microphone", Some(mute_hint), mute).border_t_1().border_color(c.border))
    }

    /// Think: Home's orchestrator is the brain; speech to text turns what's said into its message.
    fn voice_think(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let api_key = self.more.inputs.as_ref().unwrap().api_key.clone();
        let has_key = self.more.has_key.unwrap_or(false);
        let stt = speech_to_text(&self.voice_str("stt", cx).unwrap_or_default());
        let model = super::home::home_settings(self.state.read(cx)).conductor_model.unwrap_or_else(|| "its default model".into());
        let brain = panel(c).overflow_hidden().child(card_row(
            c,
            "Brain: Home's orchestrator",
            Some(format!("Everything you say goes to Home's chat as your message; Home answers, runs winfer's tools and works across workspaces. Model: {model}.")),
            btn(c, "voice-home-settings", Some(IconName::LayoutDashboard), "Home settings", Btn::Plain, true).on_click(cx.listener(|this, _, window, cx| {
                this.execute(super::commands::Command::Settings(Some("home".into())), window, cx);
            })),
        ));
        let set_stt = |v: &'static str| move |this: &mut Self, cx: &mut Context<Self>| this.set_rest("voice", "stt", if v == "device" { Value::Null } else { json!(v) }, cx);
        let device_note = if crate::dictation::supported() { "Recognized on this computer, in the speech language below; private and free." } else { "Not available on this system." };
        let cards = div().flex().gap_3()
            .child(self.choice_card(c, "stt-device".into(), stt == "device", true, icon_tile(c.accent, IconName::Laptop, 26.0), "On this device", device_note, vec![badge(c.success, "Default").into_any_element(), badge(c.muted, "No audio leaves the machine").into_any_element()], cx, set_stt("device")))
            .child(self.choice_card(c, "stt-openai".into(), stt == "openai", true, icon_tile(c.muted, IconName::KeyRound, 26.0), "OpenAI transcription", "Your recording goes to OpenAI (gpt-4o-mini-transcribe); better with mixed languages and noise.", vec![badge(c.muted, "Needs an OpenAI API key").into_any_element(), badge(c.muted, "Billed to the API account").into_any_element()], cx, set_stt("openai")));
        let mut page = div().flex().flex_col().gap_4()
            .child(section(c, "Think", Some("understands you and runs winfer's tools".into())))
            .child(brain)
            .child(section(c, "Speech to text", None).children(self.reset_mark("voice.stt", c, cx)))
            .child(cards)
            .child(self.speech_language_row(c, cx));
        if stt == "openai" {
            let can_save = !api_key.read(cx).value().trim().is_empty();
            let key_input = api_key.clone();
            let key_control = div().flex().items_center().gap_2()
                .when_some(self.more.voice_result.as_ref(), |d, r| d.child(result_badge(c, r)))
                .when(has_key && self.more.voice_result.is_none(), |d| d.child(badge(c.success, "Saved in the keychain")))
                .child(div().w(px(170.0)).child(Input::new(&api_key)))
                .child(btn(c, "key-save", None, if has_key { "Replace" } else { "Save" }, Btn::Plain, can_save).on_click(cx.listener(move |this, _, window, cx| {
                    let value = key_input.read(cx).value().trim().to_string();
                    if !value.is_empty() {
                        this.save_api_key(Some(value), window, cx);
                    }
                })))
                .when(has_key, |d| d.child(btn(c, "key-remove", None, "Remove", Btn::Ghost, true).on_click(cx.listener(|this, _, window, cx| this.save_api_key(None, window, cx)))));
            page = page.child(panel(c).overflow_hidden().child(card_row(c, "OpenAI API key", Some("Create one at platform.openai.com → API keys. Stored in the keychain.".into()), key_control)));
        }
        page
    }

    /// The language speech is recognized in, on the device and by OpenAI.
    fn speech_language_row(&mut self, c: Colors, cx: &mut Context<Self>) -> super::settings_kit::Panel {
        let options: Vec<(String, String)> = [(crate::dictation::AUTO, "Auto (Deutsch / English)"), ("en-US", "English"), ("de-DE", "Deutsch"), ("system", "System default")]
            .map(|(value, label)| (value.to_string(), label.to_string()))
            .to_vec();
        let selected = self.speech_language(cx);
        let current = options.iter().find(|o| o.0 == selected).map_or_else(String::new, |o| o.1.clone());
        let select = self.select_button_flex("speech-language", current, options, 240.0, false, c, cx, |this, v, cx| {
            this.set_rest("voice", "language", if v == crate::dictation::AUTO { Value::Null } else { json!(v) }, cx);
        });
        let hint = if cfg!(target_os = "macos") {
            "Auto switches between German and English with what you say; the wake phrase listens in it too."
        } else {
            "For OpenAI transcription. Recognition on this computer uses the system's language."
        };
        panel(c).overflow_hidden().child(card_row_marked(c, "Speech language", self.reset_mark("voice.language", c, cx), Some(hint.into()), div().w(px(240.0)).child(select)))
    }

    /// Speak: Fish Audio's key, voice and model, and a test.
    fn voice_speak(&mut self, c: Colors, cx: &mut Context<Self>) -> super::settings_kit::Panel {
        let (fish_key, fish_voice, fish_voice_en, fish_voice_de, fish_model) = {
            let i = self.more.inputs.as_ref().unwrap();
            (i.fish_key.clone(), i.fish_voice.clone(), i.fish_voice_en.clone(), i.fish_voice_de.clone(), i.fish_model.clone())
        };
        let has_fish = self.more.has_fish_key.unwrap_or(false);
        let typed = !fish_key.read(cx).value().trim().is_empty();
        let testing = self.more.fish_testing;
        let save_input = fish_key.clone();
        let key_control = div().flex().items_center().gap_2()
            .when_some(self.more.fish_result.as_ref(), |d, r| d.child(result_badge(c, r)))
            .when(has_fish && self.more.fish_result.is_none(), |d| d.child(badge(c.success, "Saved in the keychain")))
            .child(div().w(px(170.0)).child(Input::new(&fish_key)))
            .child(btn(c, "fish-key-save", None, if has_fish { "Replace" } else { "Save" }, Btn::Plain, typed).on_click(cx.listener(move |this, _, window, cx| {
                let value = save_input.read(cx).value().trim().to_string();
                if !value.is_empty() {
                    this.save_fish_key(Some(value), window, cx);
                }
            })))
            .when(has_fish, |d| d.child(btn(c, "fish-key-remove", None, "Remove", Btn::Ghost, true).on_click(cx.listener(|this, _, window, cx| this.save_fish_key(None, window, cx)))));
        let test = div().flex().items_center().gap_2()
            .when_some(self.more.fish_test.as_ref(), |d, r| d.child(result_badge(c, r)))
            .when(testing, |d| d.child(div().text_size(px(11.5)).text_color(c.subtle).child("Speaking…")))
            .children([("fish-test-en", "Test English", "en"), ("fish-test-de", "Test German", "de")].map(|(id, label, lang)| {
                btn(c, id, Some(IconName::Volume2), label, Btn::Plain, !testing && (typed || has_fish)).on_click(cx.listener(move |this, _, _, cx| {
                    if !testing {
                        this.test_fish(lang, cx);
                    }
                }))
            }));
        panel(c).overflow_hidden()
            .child(card_row(c, "Fish Audio API key", Some("Create one at fish.audio → API keys. Stored in the keychain. Live voice and spoken updates use it.".into()), key_control))
            .child(card_row_marked(c, "Voice", self.reset_mark("voice.fishVoice", c, cx), Some("A Fish Audio reference id. Empty uses winfer's voice.".into()), div().w(px(280.0)).child(Input::new(&fish_voice))).border_t_1().border_color(c.border))
            .child(card_row_marked(c, "English voice", self.reset_mark("voice.fishVoiceEn", c, cx), Some("A reference id for what's said in English. Empty uses Voice.".into()), div().w(px(280.0)).child(Input::new(&fish_voice_en))).border_t_1().border_color(c.border))
            .child(card_row_marked(c, "German voice", self.reset_mark("voice.fishVoiceDe", c, cx), Some("A reference id for what's said in German. Empty uses Voice.".into()), div().w(px(280.0)).child(Input::new(&fish_voice_de))).border_t_1().border_color(c.border))
            .child(card_row_marked(c, "Model", self.reset_mark("voice.fishModel", c, cx), Some(format!("Empty uses {}.", crate::spoken::FISH_MODEL)), div().w(px(190.0)).child(Input::new(&fish_model))).border_t_1().border_color(c.border))
            .child(card_row(c, "Test", Some("Says a sentence in that language with its voice, and the key and model above.".into()), test).border_t_1().border_color(c.border))
    }

    /// Speak up on its own: spoken updates.
    fn voice_updates(&mut self, c: Colors, cx: &mut Context<Self>) -> super::settings_kit::Panel {
        let on = self.rest_bool("voice", "spokenUpdates", false, cx);
        let toggle = self.toggle("spoken-updates", on, c, cx, move |this, cx| this.set_rest("voice", "spokenUpdates", json!(!on), cx));
        panel(c).overflow_hidden()
            .child(card_row_marked(c, "Spoken updates", self.reset_mark("voice.spokenUpdates", c, cx), Some("A short sentence when a task is done, needs you or failed, and for reminders, CI results and events. What counts and when it stays quiet is set below.".into()), toggle))
            .when(on && self.voiceless(), |d| d.child(div().flex().items_center().gap_2().px_4().pb(px(11.0))
                .child(badge(c.warning, "No voice"))
                .child(div().text_size(px(11.5)).text_color(c.subtle).child("Save a Fish Audio API key or download a local voice in Speak above to hear them."))))
    }

    /// Settings → Home → Task agent: the agent tasks' agents run as, or the orchestrators pick.
    fn home_task_agent(&mut self, c: Colors, cx: &mut Context<Self>) -> Div {
        let s = self.state.read(cx).clone();
        let chosen = super::home::home_settings(&s).task_agent;
        let mut grid = div().grid().grid_cols(5).gap_2();
        let options = std::iter::once((None, "Orchestrator picks".to_string(), "per task".to_string(), true))
            .chain(s.providers.iter().filter(|p| p.id != "shell").map(|p| (Some(p.id.clone()), p.name.clone(), if p.installed { "installed" } else { "not installed" }.to_string(), p.installed)));
        for (id, name, status, installed) in options {
            let on = id == chosen;
            let key = id.clone().unwrap_or_else(|| "auto".into());
            let lead = match &id {
                Some(p) => super::settings_agents::mark_tile(c, p, 30.0),
                None => div().size(px(30.0)).flex().items_center().justify_center().rounded(px(7.0)).bg(c.hover).text_color(c.accent).child(Icon::new(IconName::Sparkles).size(px(16.0))),
            };
            let tile = div().id(SharedString::from(format!("task-agent-{key}"))).flex().flex_col().items_center().gap_1p5().pt_3().pb_2p5().px_1p5().rounded(px(10.0)).bg(c.panel)
                .border_1().when(on, |d| d.border_color(c.accent).bg(c.accent_soft))
                .when(!on, |d| d.border_color(c.edge))
                .when(installed && !on, |d| d.cursor_pointer().hover(move |d| d.bg(c.hover)))
                .when(!installed, |d| d.opacity(0.5))
                .when(installed, |d| d.on_click(cx.listener(move |this, _, _, cx| this.set_rest("home", "taskAgent", json!(key.clone()), cx))))
                .child(lead)
                .child(div().max_w_full().truncate().text_size(T_SM).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(name))
                .child(div().text_size(px(10.5)).text_color(if on { c.accent } else { c.subtle }).child(status));
            grid = grid.child(tile);
        }
        let note = match &chosen {
            Some(p) => format!("Tasks start {} agents, also on paired machines. Ask Home for another agent in a request (\"use Codex for this\") to override it once.", s.provider_name(p)),
            None => "Home's orchestrators choose an agent for each task.".to_string(),
        };
        div().flex().flex_col().gap_2().child(grid).child(div().text_size(px(11.5)).text_color(c.subtle).child(note))
    }

    /// Settings → Home: the orchestrator above every workspace.
    pub(super) fn page_home(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.more_inputs(window, cx);
        let inputs = self.more.inputs.as_ref().unwrap();
        let (conductor_model, task_model) = (inputs.conductor_model.clone(), inputs.task_model.clone());
        let home = super::home::home_settings(self.state.read(cx));
        let running = self.has_orchestrator(cx);
        let (launch, brief) = (home.open_on_launch, home.brief);
        let launch_toggle = self.toggle("home-launch", launch, c, cx, move |this, cx| this.set_rest("home", "openOnLaunch", json!(!launch), cx));
        let brief_toggle = self.toggle("home-brief", brief, c, cx, move |this, cx| this.set_rest("home", "brief", json!(!brief), cx));
        div().flex().flex_col().gap_4()
            .child(section(c, "Orchestrators", Some("winfer code sessions with full access".into())))
            .child(panel(c).overflow_hidden()
                .child(card_row(c, "What they do", Some("Home's orchestrator answers questions about every workspace and machine and turns coding work into tasks. Small tasks get one agent it follows itself; bigger ones get their own task orchestrator, which plans, runs and checks the work. They act without asking, except to merge, discard or close.".into()), div()))
                .child(card_row(c, "Home's model", Some("A winfer code model (e.g. claude/opus). Empty uses winfer code's default. Applies to the next conversation.".into()), div().w(px(190.0)).child(Input::new(&conductor_model))).border_t_1().border_color(c.border))
                .child(card_row(c, "Task orchestrators' model", Some("For tasks with their own orchestrator, here and on paired machines. Empty uses winfer code's default.".into()), div().w(px(190.0)).child(Input::new(&task_model))).border_t_1().border_color(c.border))
                .child(card_row(c, "Conversation", Some(if running { "Running; it remembers what you asked, also after a restart.".into() } else { "Starts when you open Home.".into() }), btn(c, "home-fresh", Some(IconName::RotateCcw), "New chat", Btn::Plain, running).on_click(cx.listener(|this, _, _, cx| {
                    this.stop_conductor(cx);
                }))).border_t_1().border_color(c.border)))
            .child(section(c, "Task agent", Some("what tasks start".into())))
            .child(self.home_task_agent(c, cx))
            .child(section(c, "Memory", Some("what Jarvis remembers".into())))
            .child(panel(c).overflow_hidden()
                .child(card_row(c, "Memory files", Some("Plain Markdown you can edit; your edits win. Say \"forget that\" to delete. Which machines it syncs with is set in Settings → Connect.".into()), btn(c, "home-memory", Some(IconName::FileText), "Open memory", Btn::Plain, true).on_click(cx.listener(|this, _, _, cx| this.open_memory(cx))))))
            .child(section(c, "Home", None))
            .child(panel(c).overflow_hidden()
                .child(card_row(c, "Open on Home", Some("Start winfer on Home instead of the welcome screen.".into()), launch_toggle))
                .child(card_row(c, "Brief when I'm back", Some("When you open Home after a while away and something happened, the orchestrator sums it up (uses a little of its model's usage).".into()), brief_toggle).border_t_1().border_color(c.border)))
    }

    // ───────────────────────── AI ─────────────────────────

    fn ai_action(&mut self, name: &'static str, cx: &mut Context<Self>) {
        self.more.busy = Some(name);
        self.more.ai_result = None;
        cx.spawn(async move |this, cx| {
            let started = std::time::Instant::now();
            let result: Result<String, String> = match name {
                "signin" => tauri::async_runtime::spawn(chatgpt::chatgpt_sign_in(backend::app().clone())).await.map_err(|e| e.to_string()).and_then(|r| r).map(|_| "Signed in".to_string()),
                "signout" => backend::background(chatgpt::chatgpt_sign_out).await.unwrap_or_else(|e| Err(e.to_string())).map(|_| "Signed out".to_string()),
                _ => tauri::async_runtime::spawn(async {
                    let req = serde_json::from_value(json!({ "provider": "chatgpt", "model": "", "system": "Reply with OK.", "user": "ping" })).map_err(|e: serde_json::Error| e.to_string())?;
                    llm::llm_compose(req).await
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r)
                .map(|_| format!("Connected in {} ms", started.elapsed().as_millis())),
            };
            let _ = this.update(cx, |this, cx| {
                this.more.busy = None;
                this.more.ai_result = Some(result);
                this.refresh_more(cx);
            });
        })
        .detach();
    }

    pub(super) fn page_ai(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.more_inputs(window, cx);
        let writer_input = self.more.inputs.as_ref().unwrap().writer_model.clone();
        if std::mem::take(&mut self.more.writer_reset) {
            writer_input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        let (signed_in, email) = self.more.signed_in.clone().unwrap_or((false, None));
        let busy = self.more.busy;
        let effective = self.llm_provider(cx).map(|p| p.0);
        let choice = self.voice_str("writer", cx).filter(|v| !v.is_empty());
        // The card that's picked: the explicit choice, else what the automatic order lands on.
        let picked = choice.clone().or_else(|| effective.clone()).unwrap_or_else(|| "off".into());
        let installed = |id: &str| self.state.read(cx).providers.iter().any(|p| p.id == id && p.installed);
        let (codex_ok, claude_ok) = (installed("codex"), installed("claude"));

        let uses = [
            (IconName::Loader, "Progress estimates", "How far each working agent is, on its pane"),
            (IconName::ListChecks, "Review summaries", "What an agent changed, on its review card"),
            (IconName::Type, "Titles & short texts", "Pane and chat titles, and the like"),
        ];
        let mut writes = div().flex().gap_3();
        for (icon, title, text) in uses {
            writes = writes.child(panel(c).flex_1().min_w_0().flex_row().items_start().gap_2p5().px_3().py_2p5()
                .child(icon_tile(c.accent, icon, 26.0))
                .child(div().flex_1().min_w_0().flex().flex_col().gap_0p5()
                    .child(div().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(title))
                    .child(div().text_size(px(11.5)).text_color(c.subtle).child(text))));
        }

        let pick = |v: &'static str| {
            move |this: &mut Self, cx: &mut Context<Self>| {
                this.set_rest("voice", "writer", json!(v), cx);
                this.set_rest("voice", "writerModel", json!(""), cx);
                this.more.writer_reset = true;
            }
        };
        let state_badge = |ok: bool, yes: &str, no: &str| if ok { badge(c.success, yes.to_string()).into_any_element() } else { badge(c.warning, no.to_string()).into_any_element() };
        let chatgpt_lead = agent_mark(c, "chatgpt", 26.0);
        let cards = div().flex().gap_2p5()
            .child(self.choice_card(c, "llm-chatgpt".into(), picked == "chatgpt", true, chatgpt_lead, "ChatGPT", "Your Plus or Pro plan. No API key.", vec![state_badge(signed_in, "Signed in", "Sign in below")], cx, pick("chatgpt")))
            .child(self.choice_card(c, "llm-codex".into(), picked == "codex", codex_ok, agent_mark(c, "codex", 26.0), "Codex", "Headless, with your Codex login.", vec![state_badge(codex_ok, "Installed", "Not installed")], cx, pick("codex")))
            .child(self.choice_card(c, "llm-claude".into(), picked == "claude", claude_ok, agent_mark(c, "claude", 26.0), "Claude Code", "Headless, with your Claude login.", vec![state_badge(claude_ok, "Installed", "Not installed")], cx, pick("claude")))
            .child(self.choice_card(c, "llm-off".into(), picked == "off", true, icon_tile(c.muted, IconName::CircleOff, 26.0), "Off", "No progress estimates or review summaries.", vec![badge(c.muted, "Nothing runs").into_any_element()], cx, pick("off")));
        let order = if choice.is_none() {
            format!("Automatic: {}", effective.as_deref().and_then(|e| LLM_PROVIDERS.iter().find(|p| p.0 == e)).map_or("nothing available", |p| p.1))
        } else {
            "Automatic order: ChatGPT → Codex → Claude Code".to_string()
        };

        let detail = match picked.as_str() {
            "chatgpt" => {
                let account = if signed_in {
                    let initial = email.as_deref().and_then(|e| e.chars().next()).map_or("C".to_string(), |ch| ch.to_uppercase().to_string());
                    div().flex().items_center().gap_2p5().px_4().py_2p5().border_t_1().border_color(c.border)
                        .child(div().size(px(28.0)).flex_shrink_0().flex().items_center().justify_center().rounded_full().bg(alpha(c.success, 0.9)).text_size(T_SM).font_weight(FontWeight::SEMIBOLD).text_color(c.on_accent).child(initial))
                        .child(div().flex_1().min_w_0().flex().flex_col().gap_0p5()
                            .child(div().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child(email.clone().unwrap_or_else(|| "ChatGPT account".into())))
                            .child(div().text_size(px(11.5)).text_color(c.subtle).child("signed in")))
                        .when_some(self.more.ai_result.as_ref(), |d, r| d.child(result_badge(c, r)))
                        .child(btn(c, "ai-test", Some(IconName::Activity), if busy == Some("test") { "Testing…" } else { "Test connection" }, Btn::Plain, busy.is_none()).on_click(cx.listener(move |this, _, _, cx| if busy.is_none() { this.ai_action("test", cx) })))
                        .child(btn(c, "ai-signout", None, "Sign out", Btn::Ghost, busy.is_none()).on_click(cx.listener(move |this, _, _, cx| if busy.is_none() { this.ai_action("signout", cx) })))
                } else {
                    let waiting = busy == Some("signin");
                    let fallback = effective.as_deref().filter(|e| *e != "chatgpt").and_then(|e| LLM_PROVIDERS.iter().find(|p| p.0 == e)).map(|p| p.1);
                    let sub = if waiting { "Finish signing in in your browser…".to_string() } else if let Some(f) = fallback { format!("Until you sign in, {f} writes them.") } else { "Until you sign in, nothing writes them.".to_string() };
                    div().flex().items_center().gap_2p5().px_4().py_2p5().border_t_1().border_color(c.border)
                        .child(div().flex_1().min_w_0().flex().flex_col().gap_0p5()
                            .child(div().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(c.fg).child("Not signed in"))
                            .child(div().text_size(px(11.5)).text_color(c.subtle).child(sub)))
                        .when_some(self.more.ai_result.as_ref(), |d, r| d.child(result_badge(c, r)))
                        .when(waiting, |d| d.child(btn(c, "ai-cancel", None, "Cancel", Btn::Ghost, true).on_click(cx.listener(|_, _, _, _| chatgpt::chatgpt_cancel_sign_in()))))
                        .child(btn(c, "ai-signin", None, "Continue with ChatGPT", Btn::Primary, busy.is_none()).on_click(cx.listener(move |this, _, _, cx| if busy.is_none() { this.ai_action("signin", cx) })))
                };
                let mut rows = vec![account.into_any_element()];
                if signed_in && !self.more.models.is_empty() {
                    let chosen = self.voice_str("writerModel", cx).filter(|m| !m.is_empty()).unwrap_or_else(|| "gpt-6-luna".into());
                    let mut models = vec![("gpt-6-luna".to_string(), "gpt-6-luna (default)".to_string())];
                    models.extend(self.more.models.iter().filter(|m| *m != "gpt-6-luna").map(|m| (m.clone(), m.clone())));
                    let label = models.iter().find(|m| m.0 == chosen).map_or(chosen.clone(), |m| m.1.clone());
                    let model_select = self.select_button("llm-model", label, models, c, cx, |this, v, cx| this.set_rest("voice", "writerModel", json!(v), cx));
                    rows.push(card_row(c, "Model", Some("From your plan's models.".into()), model_select).border_t_1().border_color(c.border).into_any_element());
                }
                agent_group(c, "chatgpt", "ChatGPT account", "Runs on your ChatGPT plan's usage. Set a weekly limit or disconnect winfer in ChatGPT's settings.", rows)
            }
            id @ ("codex" | "claude") => {
                let (title, sub) = if id == "claude" {
                    ("Claude Code", "Runs Claude Code headless with your Claude login, without tools, MCP servers or your settings.")
                } else {
                    ("Codex CLI", "Runs Codex headless with your Codex login, read-only and without your Codex config.")
                };
                agent_group(c, id, title, sub, vec![card_row(c, "Model", Some("Empty uses the CLI's default model.".into()), div().w(px(224.0)).child(Input::new(&writer_input))).border_t_1().border_color(c.border).into_any_element()])
            }
            _ => panel(c).flex_row().items_center().gap_2p5().px_3().py_2p5().text_size(T_SM).text_color(c.muted)
                .child(Icon::new(IconName::Info).size(px(15.0)).text_color(c.accent))
                .child(div().flex_1().min_w_0().child("Panes show no progress estimates and review cards no summaries until you pick a model above.")).into_element(),
        };

        div().flex().flex_col().gap_4().pt_2()
            .child(section(c, "What it writes", None))
            .child(writes)
            .child(section(c, "Runs on", Some(order)))
            .child(cards)
            .child(detail)
    }
}

#[cfg(test)]
mod tests {
    use super::{assistant_name, speech_to_text};

    #[test]
    fn speech_to_text_is_the_device_s_unless_openai_is_chosen() {
        assert_eq!(speech_to_text(""), "device");
        assert_eq!(speech_to_text("device"), "device");
        assert_eq!(speech_to_text("openai"), "openai");
        assert_eq!(speech_to_text("chatgpt"), "device");
    }

    #[test]
    fn the_assistant_is_named_after_the_wake_phrase() {
        assert_eq!(assistant_name("Hey Jarvis"), "Jarvis");
        assert_eq!(assistant_name("OK Alfred"), "Alfred");
        assert_eq!(assistant_name("hey, friday!"), "Friday");
        assert_eq!(assistant_name("Jarvis"), "Jarvis");
        assert_eq!(assistant_name("  "), "Jarvis");
        assert_eq!(assistant_name("hey !!"), "Hey");
    }
}
