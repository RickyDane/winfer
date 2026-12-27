//! Updating paired machines from here (docs/connect/protocol.md, "Updates"): what a machine says
//! can be updated on it (`updates.get`), updating one of its agent CLIs (`provider.update`), and,
//! on the asking side, the order things are updated in on one machine.

use crate::os_update;
use crate::version::Channel;
use parking_lot::{Mutex, MutexGuard};
use serde_json::{Value, json};
use std::collections::VecDeque;
use winfer_backend::{provider_updates, providers};

/// The ability a machine names in its `machine.get` answer: it answers `updates.get`,
/// `provider.update` and (a desktop too) `server.update`.
pub const CAP: &str = "updates";

/// One update at a time on a machine: package managers don't like company, and a restart in the
/// middle of one would leave half an install.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Waits for the update under way, then keeps others out. Blocking.
pub fn exclusive() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock()
}

// ---- the machine that's updated ----

fn agent_json(status: &provider_updates::VersionStatus) -> Value {
    let name = providers::find(&status.id).map_or_else(|| status.id.clone(), |p| p.name);
    json!({ "id": status.id, "name": name, "current": status.current, "latest": status.latest, "outdated": status.outdated, "updatable": status.updatable })
}

/// The answer to `updates.get`: `winfer` is this machine's own (see [`Winfer::json`]), the agent
/// CLIs are asked here. `asked`: the message, whose `osChannel` says where WinferOS is to come from if not
/// from winfer's channel. Blocking: runs each CLI and asks for its newest version.
pub fn report(winfer: &Winfer, asked: &Value) -> Value {
    // (WinferCode comes with winfer: nothing of its own to update.)
    let channel = asked["osChannel"].as_str().or(winfer.channel.as_deref()).and_then(Channel::parse);
    // WinferOS, on a machine that runs it, goes along as one of them.
    let os = std::thread::spawn(move || os_update::here(channel));
    let mut agents: Vec<Value> = tauri::async_runtime::block_on(provider_updates::providers_versions()).iter().filter(|s| s.id != "winfer").map(agent_json).collect();
    agents.extend(os.join().ok().flatten().map(|os| os.json()));
    json!({ "t": "updates", "winfer": winfer.json(), "agents": agents })
}

/// Updates the agent CLI a `provider.update` names; the answer to it. Blocking, up to 10 minutes.
pub fn update_agent(msg: &Value) -> Value {
    let _one = exclusive();
    let id = msg["provider"].as_str().unwrap_or_default().to_string();
    if id == os_update::ID {
        return match os_update::update(msg["channel"].as_str().and_then(Channel::parse)) {
            Ok(os) => json!({ "t": "ack", "ok": true, "agent": os.json() }),
            Err(e) => json!({ "t": "ack", "ok": false, "error": e }),
        };
    }
    match tauri::async_runtime::block_on(provider_updates::providers_update(id)) {
        Ok(status) => json!({ "t": "ack", "ok": true, "agent": agent_json(&status) }),
        Err(e) => json!({ "t": "ack", "ok": false, "error": if e.trim().is_empty() { "The update command failed.".to_string() } else { e } }),
    }
}

// ---- what can be updated ----

/// A machine's own winfer (or winferd).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Winfer {
    pub version: String,
    /// The release channel `latest` is from ("stable", "nebula").
    pub channel: Option<String>,
    /// The newer version on that channel.
    pub latest: Option<String>,
    pub can_update: bool,
    /// Why it can't be updated from here, or what to know before.
    pub note: Option<String>,
}

impl Winfer {
    pub fn json(&self) -> Value {
        json!({ "version": self.version, "channel": self.channel, "latest": self.latest, "canUpdate": self.can_update, "note": self.note })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub current: Option<String>,
    pub latest: Option<String>,
    pub outdated: bool,
    pub updatable: bool,
}

impl Agent {
    pub fn json(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "current": self.current, "latest": self.latest, "outdated": self.outdated, "updatable": self.updatable })
    }

    pub fn parse(v: &Value) -> Option<Agent> {
        let text = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        let id = text("id")?;
        Some(Agent { name: text("name").unwrap_or_else(|| id.clone()), id, current: text("current"), latest: text("latest"), outdated: v["outdated"] == true, updatable: v["updatable"] == true })
    }
}

/// What a machine last said can be updated on it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub winfer: Winfer,
    pub agents: Vec<Agent>,
}

impl Report {
    pub fn parse(msg: &Value) -> Option<Report> {
        let w = &msg["winfer"];
        Some(Report {
            winfer: Winfer {
                version: w["version"].as_str()?.to_string(),
                channel: w["channel"].as_str().map(str::to_string),
                latest: w["latest"].as_str().map(|v| v.trim_start_matches('v').to_string()),
                can_update: w["canUpdate"] == true,
                note: w["note"].as_str().map(str::to_string),
            },
            agents: msg["agents"].as_array().into_iter().flatten().filter_map(Agent::parse).collect(),
        })
    }

    /// The agents with a newer version that can be put on from here.
    pub fn outdated(&self) -> impl Iterator<Item = &Agent> {
        self.agents.iter().filter(|a| a.outdated && a.updatable)
    }

    /// Everything that can be updated, in the order it should be.
    pub fn steps(&self) -> Vec<Step> {
        let mut steps: Vec<Step> = self.outdated().map(|a| Step::Agent(a.id.clone())).collect();
        if self.winfer.latest.is_some() && self.winfer.can_update {
            steps.push(Step::Winfer);
        }
        steps
    }

    /// "Codex", "winfer".
    pub fn name_of(&self, step: &Step) -> String {
        match step {
            Step::Winfer => "winfer".into(),
            Step::Agent(id) => self.agents.iter().find(|a| a.id == *id).map_or_else(|| id.clone(), |a| a.name.clone()),
        }
    }
}

// ---- the machine that asks ----

/// One thing to update on a machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// An agent CLI, by its provider id.
    Agent(String),
    /// winfer or winferd itself: it restarts.
    Winfer,
}

/// How a step stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    Idle,
    Waiting,
    Running,
    Restarting,
    Failed(String),
}

const LINK_DROPPED: &str = "The link dropped during the update.";

/// The updates under way on one machine: one at a time, winfer itself last (its restart ends
/// whatever still runs).
#[derive(Clone, Debug, Default)]
pub struct Plan {
    waiting: VecDeque<Step>,
    running: Option<Step>,
    /// winfer is installed there and restarts: the version it comes back with.
    restarting: Option<String>,
    /// The link went away while a step ran: its answer won't come.
    lost: bool,
    failed: Vec<(Step, String)>,
}

impl Plan {
    /// Adds `steps`, without the ones already waiting or running.
    pub fn add(&mut self, steps: impl IntoIterator<Item = Step>) {
        for step in steps {
            self.failed.retain(|(s, _)| *s != step);
            if self.running.as_ref() == Some(&step) || self.waiting.contains(&step) {
                continue;
            }
            match self.waiting.back() {
                Some(Step::Winfer) => self.waiting.insert(self.waiting.len() - 1, step),
                _ => self.waiting.push_back(step),
            }
        }
    }

    /// The next step to ask for, which then runs; None while one runs or when nothing waits.
    pub fn start_next(&mut self) -> Option<Step> {
        if self.running.is_some() {
            return None;
        }
        self.running = self.waiting.pop_front();
        self.running.clone()
    }

    /// The running step's answer; winfer's own (with its new version) still has to come back.
    pub fn answered(&mut self, result: Result<Option<String>, String>) {
        let Some(step) = self.running.clone() else { return };
        self.lost = false;
        match (step, result) {
            (Step::Winfer, Ok(version)) => self.restarting = Some(version.unwrap_or_default()),
            (_, Ok(_)) => self.running = None,
            (step, Err(e)) => {
                self.running = None;
                self.restarting = None;
                self.failed.push((step, e));
            }
        }
    }

    /// The link to the machine went away.
    pub fn link_down(&mut self) {
        self.lost = self.running.is_some() && self.restarting.is_none();
    }

    /// The machine says it runs `version`: whether that ends its restart.
    pub fn runs(&mut self, version: &str) -> bool {
        let back = self.restarting.as_deref().is_some_and(|v| !v.is_empty() && v.trim_start_matches('v') == version.trim_start_matches('v'));
        if back {
            self.running = None;
            self.restarting = None;
        }
        back
    }

    /// The machine's news of what can be updated: settles a restart, and a step whose answer got lost.
    pub fn reported(&mut self, report: &Report) {
        let open = report.steps();
        self.runs(&report.winfer.version);
        if self.restarting.is_some() && report.winfer.latest.is_none() {
            self.running = None;
            self.restarting = None;
        }
        if std::mem::take(&mut self.lost)
            && let Some(step) = self.running.take()
            && open.contains(&step)
        {
            self.failed.push((step, LINK_DROPPED.into()));
        }
        self.failed.retain(|(s, _)| open.contains(s));
    }

    pub fn is_busy(&self) -> bool {
        self.running.is_some() || !self.waiting.is_empty()
    }

    pub fn running(&self) -> Option<&Step> {
        self.running.as_ref()
    }

    pub fn is_restarting(&self) -> bool {
        self.restarting.is_some()
    }

    pub fn has_failed(&self) -> bool {
        !self.failed.is_empty()
    }

    pub fn standing(&self, step: &Step) -> Standing {
        if self.running.as_ref() == Some(step) {
            return if self.restarting.is_some() { Standing::Restarting } else { Standing::Running };
        }
        if self.waiting.contains(step) {
            return Standing::Waiting;
        }
        self.failed.iter().find(|(s, _)| s == step).map_or(Standing::Idle, |(_, e)| Standing::Failed(e.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str) -> Step {
        Step::Agent(id.into())
    }

    fn report(version: &str, latest: Option<&str>, outdated: &[&str]) -> Report {
        Report {
            winfer: Winfer { version: version.into(), channel: None, latest: latest.map(str::to_string), can_update: true, note: None },
            agents: ["claude", "codex"].iter().map(|id| Agent { id: id.to_string(), name: id.to_string(), outdated: outdated.contains(id), updatable: true, ..Default::default() }).collect(),
        }
    }

    #[test]
    fn reads_what_it_writes() {
        let winfer = Winfer { version: "0.50.0".into(), channel: Some("nebula".into()), latest: Some("v0.51.0".into()), can_update: true, note: None };
        let msg = json!({ "t": "updates", "winfer": winfer.json(), "agents": [
            { "id": "codex", "name": "Codex", "current": "0.162.1", "latest": "0.163.0", "outdated": true, "updatable": true },
            { "id": "cursor", "current": "1", "latest": "2", "outdated": true, "updatable": false },
            { "name": "no id" },
        ] });
        let r = Report::parse(&msg).unwrap();
        assert_eq!((r.winfer.latest.as_deref(), r.winfer.channel.as_deref()), (Some("0.51.0"), Some("nebula")));
        assert_eq!(r.agents.len(), 2);
        assert_eq!(r.agents[1].name, "cursor");
        assert_eq!(r.steps(), [agent("codex"), Step::Winfer]);
        assert_eq!(r.name_of(&agent("codex")), "Codex");
        assert!(Report::parse(&json!({ "t": "updates" })).is_none());
    }

    #[test]
    fn a_winfer_that_cannot_update_is_no_step() {
        let mut r = report("1.0.0", Some("1.1.0"), &[]);
        r.winfer.can_update = false;
        assert!(r.steps().is_empty());
    }

    #[test]
    fn winfer_goes_last_and_nothing_twice() {
        let mut p = Plan::default();
        p.add([Step::Winfer]);
        p.add([agent("codex"), Step::Winfer, agent("codex")]);
        assert_eq!(p.start_next(), Some(agent("codex")));
        assert_eq!(p.start_next(), None);
        p.add([agent("codex"), agent("claude")]);
        p.answered(Ok(None));
        assert_eq!(p.start_next(), Some(agent("claude")));
        p.answered(Err("no".into()));
        assert_eq!(p.standing(&agent("claude")), Standing::Failed("no".into()));
        assert_eq!(p.start_next(), Some(Step::Winfer));
        assert_eq!(p.standing(&Step::Winfer), Standing::Running);
    }

    #[test]
    fn a_restart_ends_when_the_new_version_is_back() {
        let mut p = Plan::default();
        p.add([Step::Winfer]);
        p.start_next();
        p.answered(Ok(Some("1.1.0".into())));
        assert_eq!(p.standing(&Step::Winfer), Standing::Restarting);
        // Still the old one, about to restart.
        p.reported(&report("1.0.0", Some("1.1.0"), &[]));
        assert!(p.is_busy());
        p.link_down();
        assert!(p.runs("1.1.0"));
        assert!(!p.is_busy() && !p.has_failed());
    }

    #[test]
    fn a_lost_answer_is_settled_by_the_next_report() {
        let mut p = Plan::default();
        p.add([agent("codex"), agent("claude")]);
        p.start_next();
        p.link_down();
        p.reported(&report("1.0.0", None, &["claude"]));
        assert_eq!(p.standing(&agent("codex")), Standing::Idle);
        assert_eq!(p.start_next(), Some(agent("claude")));
        p.link_down();
        p.reported(&report("1.0.0", None, &["claude"]));
        assert_eq!(p.standing(&agent("claude")), Standing::Failed(LINK_DROPPED.into()));
        // Updated after all.
        p.reported(&report("1.0.0", None, &[]));
        assert!(!p.has_failed());
    }
}
