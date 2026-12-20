//! Settings → Voice → Speak: who speaks (Fish Audio or the voice on this computer), and the local
//! voices: download, size, licence, test and delete.

use crate::theme::T_XS;
use super::settings_kit::{badge_icon, meter, panel};
use super::settings_more::{Btn, btn, card_row, card_row_marked, result_badge};
use super::*;
use crate::local_voice::{self, voices};
use serde_json::json;
use std::time::Duration;

#[derive(Default)]
pub(super) struct LocalVoiceUi {
    /// A download is being followed (to redraw its progress).
    watching: bool,
    /// The voice whose full licence text is open.
    licence: Option<&'static str>,
    testing: bool,
    /// What the last test or delete did, per voice.
    result: Option<(&'static str, Result<String, String>)>,
}

fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1_000_000))
}

impl Root {
    pub(super) fn voice_local(&mut self, c: Colors, cx: &mut Context<Self>) -> super::settings_kit::Panel {
        let chosen = self.voice_setting("tts", cx) == "local";
        let engine = self.seg_control("voice-tts", vec![(false, "Fish Audio"), (true, "On this computer")], chosen, c, cx, |this, local, cx| {
            this.set_rest("voice", "tts", json!(if local { "local" } else { "fish" }), cx);
            this.warm_acks(cx);
        });
        let hint = if chosen {
            "Jarvis speaks with the voices below, and nothing it says is sent anywhere to be spoken. Without a language's voice it stays silent in that language."
        } else {
            "Fish Audio needs a key and the internet. A downloaded voice below speaks instead when it can't be reached."
        };
        let mut card = panel(c).overflow_hidden().child(card_row_marked(c, "Voice engine", self.reset_mark("voice.tts", c, cx), Some(hint.into()), engine));
        for voice in voices::VOICES {
            card = card.child(self.local_voice_row(c, voice, cx).border_t_1().border_color(c.border));
        }
        self.watch_voice_downloads(cx);
        card
    }

    fn local_voice_row(&mut self, c: Colors, voice: &'static voices::Voice, cx: &mut Context<Self>) -> Div {
        let root = voices::root();
        let installed = voices::installed(&root, voice);
        let on_disk = voices::disk_size(&root, voice);
        let state = voices::state(voice);
        let size = if installed { format!("{} on disk", megabytes(on_disk)) } else { format!("{} to download", megabytes(voice.download_size())) };
        let testing = self.more.local_voice.testing;
        let id = |what: &str| SharedString::from(format!("local-voice-{what}-{}", voice.lang));

        let mut control = div().flex().items_center().gap_2();
        if let Some((_, r)) = self.more.local_voice.result.as_ref().filter(|(v, _)| *v == voice.id) {
            control = control.child(result_badge(c, r));
        }
        match &state {
            Some(voices::State::Downloading { done, total }) => {
                let share = *done as f32 / (*total).max(1) as f32;
                control = control
                    .child(div().w(px(140.0)).child(meter(c, share, c.accent, 6.0)))
                    .child(div().text_size(px(11.5)).text_color(c.subtle).child(if share >= 1.0 { "Checking…".to_string() } else { format!("{:.0} %", share * 100.0) }));
            }
            _ if installed => {
                control = control
                    .child(badge_icon(c.success, IconName::CircleCheck, "Downloaded"))
                    .child(btn(c, id("test"), Some(IconName::Volume2), "Test", Btn::Plain, !testing).on_click(cx.listener(move |this, _, _, cx| {
                        if !testing {
                            this.test_local_voice(voice, cx);
                        }
                    })));
            }
            _ => {
                if let Some(voices::State::Failed(e)) = &state {
                    control = control.child(div().max_w(px(220.0)).text_size(px(11.5)).text_color(c.danger).child(e.chars().take(120).collect::<String>()));
                }
                let label = if on_disk > 0 { "Resume download" } else { "Download" };
                control = control.child(btn(c, id("download"), None, label, Btn::Primary, true).on_click(cx.listener(move |this, _, _, cx| {
                    this.more.local_voice.result = None;
                    voices::start_download(voice);
                    cx.notify();
                })));
            }
        }
        if !matches!(state, Some(voices::State::Downloading { .. })) && on_disk > 0 {
            control = control.child(btn(c, id("delete"), None, "Delete", Btn::Ghost, !testing).on_click(cx.listener(move |this, _, _, cx| {
                if !testing {
                    this.delete_local_voice(voice, cx);
                }
            })));
        }
        let open = self.more.local_voice.licence == Some(voice.id);
        control = control.child(btn(c, id("licence"), None, if open { "Hide licence" } else { "Licence" }, Btn::Ghost, true).on_click(cx.listener(move |this, _, _, cx| {
            this.more.local_voice.licence = (!open).then_some(voice.id);
            cx.notify();
        })));
        let row = card_row(c, voice.name, Some(format!("{size} · {}", voice.licence)), control);
        div().flex().flex_col().child(row).when(open, |d| d.child(div().pb(px(11.0)).text_size(T_XS).text_color(c.subtle).child(voice.attribution)))
    }

    /// Redraws while a voice downloads.
    fn watch_voice_downloads(&mut self, cx: &mut Context<Self>) {
        let downloading = || voices::VOICES.iter().any(|v| matches!(voices::state(v), Some(voices::State::Downloading { .. })));
        if self.more.local_voice.watching || !downloading() {
            return;
        }
        self.more.local_voice.watching = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(300)).await;
                let more = downloading();
                let alive = this.update(cx, |this, cx| {
                    this.more.local_voice.watching = more;
                    if !more {
                        this.warm_acks(cx);
                    }
                    cx.notify();
                });
                if !more || alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn test_local_voice(&mut self, voice: &'static voices::Voice, cx: &mut Context<Self>) {
        self.more.local_voice.testing = true;
        self.more.local_voice.result = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = backend::background(move || crate::spoken::speak_local_test(voice.lang)).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.more.local_voice.testing = false;
                this.more.local_voice.result = Some((voice.id, result.map(|()| "Played".to_string()).map_err(|e| e.chars().take(120).collect())));
                cx.notify();
            });
        })
        .detach();
    }

    fn delete_local_voice(&mut self, voice: &'static voices::Voice, cx: &mut Context<Self>) {
        self.more.local_voice.result = None;
        cx.spawn(async move |this, cx| {
            // Off the UI thread: it waits for a sentence being made with the voice.
            let result = backend::background(move || {
                local_voice::forget(voice.lang);
                voices::delete(&voices::root(), voice)
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.more.local_voice.result = result.err().map(|e| (voice.id, Err(e)));
                cx.notify();
            });
        })
        .detach();
    }
}
