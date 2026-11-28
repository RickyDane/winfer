//! Spoken updates' side in the app: finds the important events (settled pane statuses, Home task
//! stages and reports, reminders) and hands them to `crate::spoken`, which coalesces, rewrites
//! and speaks them. Off while live voice runs: it tells the user itself.

use super::home::{HomeTask, Stage, Watch, numbered};
use super::*;
use crate::code::home_event::SILENT;
use crate::spoken::{self, Config, Event, Kind};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

#[derive(Default)]
pub(super) struct SpokenUi {
    on: bool,
    /// Every agent pane's settled status.
    panes: HashMap<String, Watch>,
    /// Each Home task's last stage.
    stages: HashMap<String, Stage>,
    /// Reminders already handed on (hashes of their text).
    reminders: HashSet<u64>,
}

impl Root {
    fn spoken_on(&self, cx: &App) -> bool {
        self.rest_bool("voice", "spokenUpdates", false, cx) && !self.live_voice_on()
    }

    fn spoken_config(&self, cx: &App) -> Config {
        let s = self.state.read(cx);
        let voice = s.rest.get("voice");
        // The user's own words decide the language: recent task goals and agent prompts.
        let goals = self.home.tasks.iter().rev().take(5).map(|t| t.goal.as_str());
        let prompts = s.all_panes().filter_map(|p| p.prompt.as_deref()).take(10);
        Config {
            voice: voice.and_then(|v| v["fishVoice"].as_str()).unwrap_or_default().trim().to_string(),
            llm: self.llm_provider(cx).map(|p| p.0),
            llm_off: voice.and_then(|v| v["writer"].as_str()) == Some("off"),
            lang: spoken::language(goals.chain(prompts)),
        }
    }

    fn speak_events(&self, events: Vec<Event>, cx: &App) {
        if events.is_empty() {
            return;
        }
        let config = self.spoken_config(cx);
        for e in events {
            spoken::push(e, config.clone());
        }
    }

    /// Once a second: what changed and matters.
    pub(super) fn tick_spoken(&mut self, cx: &mut Context<Self>) {
        let on = self.spoken_on(cx);
        spoken::set_enabled(on);
        if !on {
            if self.spoken.on {
                self.spoken = SpokenUi::default();
            }
            return;
        }
        self.spoken.on = true;
        // Home's orchestrators follow these and report through their task instead.
        let followed = self.orchestrated_panes();
        let s = self.state.read(cx);
        let mut events = Vec::new();
        self.spoken.panes.retain(|id, _| s.pane(id).is_some());
        for ws in &s.workspaces {
            let order = numbered(ws);
            for p in ws.panes.iter().filter(|p| p.provider != "shell" && !p.archived) {
                let watch = self.spoken.panes.entry(p.id.clone()).or_insert_with(|| Watch::new(p.status));
                let Some(kind) = watch.tick(p.status).and_then(Kind::of_pane) else { continue };
                if followed.contains(&p.id) {
                    continue;
                }
                events.push(Event {
                    kind,
                    source: p.id.clone(),
                    agent: Some(s.provider_name(&p.provider)),
                    pane: order.iter().position(|id| *id == p.id).map(|n| n + 1),
                    task: None,
                    detail: s.status_messages.get(&p.id).cloned().or_else(|| p.prompt.clone()),
                });
            }
        }
        self.spoken.stages.retain(|id, _| self.home.tasks.iter().any(|t| t.id == *id));
        for t in &self.home.tasks {
            let before = self.spoken.stages.insert(t.id.clone(), t.stage);
            if before.is_none_or(|b| b == t.stage) {
                continue;
            }
            let kind = match t.stage {
                Stage::Ready => Kind::TaskReady,
                Stage::Merged => Kind::TaskMerged,
                Stage::NeedsYou => Kind::TaskNeedsYou,
                Stage::Failed => Kind::TaskFailed,
                _ => continue,
            };
            events.push(task_event(t, kind, Some(if t.summary.is_empty() { t.goal.clone() } else { t.summary.clone() })));
        }
        self.speak_events(events, cx);
    }

    /// A forked task's orchestrator reported a result.
    pub(super) fn spoken_task_report(&mut self, task: &HomeTask, text: &str, cx: &App) {
        let text = text.trim();
        if !self.spoken.on || text.is_empty() || text.trim_end_matches('.').eq_ignore_ascii_case(SILENT) {
            return;
        }
        self.speak_events(vec![task_event(task, Kind::TaskReport, Some(text.to_string()))], cx);
    }

    /// An event delivered to Home's orchestrators: reminders are said (once each).
    pub(super) fn spoken_home_event(&mut self, text: &str, cx: &App) {
        let Some(kind) = Kind::of_home_event(text) else { return };
        if !self.spoken.on {
            return;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.trim().hash(&mut h);
        let hash = h.finish();
        if self.spoken.reminders.len() > 500 {
            self.spoken.reminders.clear();
        }
        if !self.spoken.reminders.insert(hash) {
            return;
        }
        let about = text.trim_start().trim_start_matches(spoken::REMINDER_PREFIX).trim().trim_start_matches('…').trim();
        let event = Event { kind, source: format!("reminder-{hash:x}"), agent: None, pane: None, task: None, detail: Some(about.to_string()) };
        self.speak_events(vec![event], cx);
    }
}

fn task_event(t: &HomeTask, kind: Kind, detail: Option<String>) -> Event {
    let source = if kind == Kind::TaskReport { format!("{}#report", t.id) } else { t.id.clone() };
    Event { kind, source, agent: None, pane: None, task: Some(t.title()), detail }
}
