//! "Local only" in the app: switching the tier, what the local conductor may call, the badge,
//! and Settings → Voice's section (the rules are `crate::local_tier`).

use crate::theme::{T_SM, T_XS};
use super::settings_kit::{badge, banner, panel};
use super::settings_more::card_row_marked;
use super::*;
use crate::voice::CONDUCTOR;
use gpui_kit::component::input::Input;
use serde_json::{Value, json};

impl Root {
    /// Switches the tier: remembered, the network locked or opened, and Home's orchestrators
    /// closed. Each tier keeps its own chat, which the next request resumes.
    pub(super) fn set_all_local(&mut self, on: bool, cx: &mut Context<Self>) {
        if on == crate::local_tier::on() {
            return;
        }
        // Nothing of the old tier is still heard, said or sent.
        self.stop_voice(cx);
        self.set_rest("voice", "allesLokal", json!(on), cx);
        self.apply_voice_engine(cx);
        self.park_orchestrators(cx);
        if on {
            let model = crate::local_tier::conductor_model_now(&self.voice_setting("localModel", cx));
            match model {
                Err(why) => self.toast(why, cx),
                Ok(_) => {
                    self.toast("“Local only” is on: speech, voice and Jarvis's model stay on your machines.", cx);
                    self.check_local_server(cx);
                }
            }
        } else {
            self.toast("“Local only” is off.", cx);
        }
        cx.notify();
    }

    /// Says so when the model server doesn't answer (there is no cloud fallback).
    fn check_local_server(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let found = backend::background(|| {
                let servers = crate::local_tier::local_only_servers();
                let Some(server) = servers.first() else {
                    return Err(crate::local_tier::SETUP.to_string());
                };
                let mut last_err = None;
                for s in &servers {
                    match winfer_backend::local_llm::list(s) {
                        Ok(models) if !models.is_empty() => return Ok(models),
                        Ok(_) => last_err = Some(format!("The local model server at {} lists no models.", winfer_backend::local_llm::base_url(s))),
                        Err(e) => last_err = Some(e),
                    }
                }
                Err(last_err.unwrap_or_else(|| format!("The local model server at {} lists no models.", winfer_backend::local_llm::base_url(server))))
            })
            .await;
            let why = match found {
                Ok(Ok(_)) => return,
                Ok(Err(e)) => e,
                Err(e) => e.to_string(),
            };
            let _ = this.update(cx, |this, cx| this.toast(format!("{why} Start the server; Jarvis won't use a cloud model instead."), cx));
        })
        .detach();
    }

    /// Whether the caller of a tool is "Local only": the local conductor, or a local-only agent.
    pub(super) fn caller_local(&self, pane_id: &str, cx: &App) -> bool {
        pane_id == CONDUCTOR && crate::local_tier::on() || self.state.read(cx).pane(pane_id).is_some_and(|p| p.local_only)
    }

    /// Local-only panes: closed to cloud callers, and a local-only agent stays among them.
    pub(super) fn privacy_gate(&self, pane_id: &str, tool: &str, a: &Value, cx: &App) -> Result<(), String> {
        let local = self.caller_local(pane_id, cx);
        let target = (!a["pane"].is_null()).then(|| self.pane_for(pane_id, a, cx)).flatten().map(|p| p.local_only);
        crate::local_tier::pane_visible(tool, local, target == Some(true))?;
        if local && pane_id != CONDUCTOR {
            crate::local_tier::local_agent_admits(tool, a, target)?;
        }
        Ok(())
    }

    /// What the local conductor writes to is local-only from then on.
    pub(super) fn mark_written(&mut self, pane_id: &str, tool: &str, a: &Value, cx: &mut Context<Self>) {
        if matches!(tool, "send_to_pane" | "answer_agent")
            && self.caller_local(pane_id, cx)
            && let Some(target) = self.pane_for(pane_id, a, cx).map(|p| p.id)
        {
            self.update_state(cx, |s| {
                if let Some(p) = s.pane_mut(&target) {
                    p.local_only = true;
                }
            });
            self.mark_local_chats(cx);
        }
    }

    /// The saved chats of local-only panes are kept from `list_chats` and cloud models.
    pub(super) fn mark_local_chats(&mut self, cx: &mut Context<Self>) {
        let chats: Vec<String> = self.state.read(cx).all_panes().filter(|p| p.local_only && p.provider == "winfer" && p.remote.is_none()).filter_map(|p| p.session_id.clone()).collect();
        for id in chats {
            winfer_backend::harness::session::mark_local(&id);
        }
    }

    /// The local conductor's call, checked against the tier: `Ok` with the arguments to run it with.
    pub(super) fn local_gate(&self, pane_id: &str, tool: &str, a: &Value, cx: &App) -> Result<Value, String> {
        let mut a = a.clone();
        // An agent without a model of its own runs on the conductor's.
        if tool == "spawn_agent" && a["provider"].as_str().unwrap_or_default().is_empty() {
            a["provider"] = json!("winfer");
        }
        if matches!(tool, "spawn_agent" | "spawn_panes")
            && a["model"].as_str().unwrap_or_default().is_empty()
            && let Ok(model) = crate::local_tier::conductor_model_now(&self.voice_setting("localModel", cx))
            && model.starts_with("local/")
        {
            a["model"] = json!(model);
        }
        let panes: Vec<bool> = if tool == "send_to_pane" {
            self.pane_for(pane_id, &a, cx)
                // WinferCode on the configured server: `local` or `local/<model>`.
                .map(|p| p.remote.is_none() && p.provider == "winfer" && p.model.is_some_and(|m| m == "local" || m.starts_with("local/")))
                .into_iter()
                .collect()
        } else {
            Vec::new()
        };
        crate::local_tier::admits(tool, &a, &panes)?;
        Ok(a)
    }

    /// The local conductor's chat failed (the server is gone, say): said once, not retried
    /// elsewhere.
    pub(super) fn local_conductor_failed(&mut self, text: &str, cx: &mut Context<Self>) {
        let said = format!("The local model isn't answering. {}", text.lines().next().unwrap_or_default());
        self.toast(said.clone(), cx);
        self.orchestrator_says(CONDUCTOR, &said, cx);
    }

    /// The "lokal" mark Home and the settings show while the tier is on.
    pub(super) fn local_badge(&self, c: Colors) -> Option<Div> {
        crate::local_tier::on().then(|| badge(c.success, "lokal"))
    }

    /// Settings → Voice: the switch, the model, and what the network lock refused.
    pub(super) fn voice_tier(&mut self, c: Colors, cx: &mut Context<Self>) -> super::settings_kit::Panel {
        let on = crate::local_tier::on();
        let switch = self.seg_control("voice-all-local", vec![(false, "Off"), (true, "On")], on, c, cx, |this, on, cx| this.set_all_local(on, cx));
        let hint = "Speech recognition and Jarvis's voice on this computer, Jarvis on a local model with fewer tools, its own chat history, and winfer refuses requests to the internet. Agents you already started keep running as they are.";
        let mut card = panel(c).overflow_hidden().child(card_row_marked(c, "Local only", None, Some(hint.into()), switch));
        if let Some(input) = self.local_model_input() {
            card = card.child(card_row_marked(c, "Local model", None, Some("A model id as the server lists it. Empty: its first.".into()), super::settings_kit::field(c, 280.0).font_family(crate::fonts::mono(cx)).child(Input::new(&input).appearance(false).text_size(T_SM))));
        }
        let chosen = self.voice_setting("localModel", cx);
        match crate::local_tier::conductor_model_now(&chosen) {
            Ok(model) => {
                let servers = crate::local_tier::local_only_servers();
                let server = if servers.is_empty() {
                    winfer_backend::local_llm::address()
                } else {
                    servers.iter().map(winfer_backend::local_llm::base_url).collect::<Vec<_>>().join(", ")
                };
                let shown = if model == "local" || model.ends_with('/') { "the server's first model".to_string() } else { model };
                card = card.child(div().py(crate::theme::SP_4).text_size(T_SM).text_color(c.muted).child(format!("Jarvis's model: {shown} at {server}. Change the server under Settings → WinferCode → Custom APIs.")));
            }
            Err(why) => card = card.child(banner(c.warning, IconName::TriangleAlert, why)),
        }
        let refused = winfer_backend::net_lock::refused();
        if on && !refused.is_empty() {
            let last: Vec<String> = refused.iter().rev().take(4).cloned().collect();
            card = card.child(div().py(crate::theme::SP_4).text_size(T_XS).text_color(c.subtle).child(format!("Refused: {}", last.join("; "))));
        }
        card
    }
}
