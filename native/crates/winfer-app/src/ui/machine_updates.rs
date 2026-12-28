//! Updating the paired machines from here: their winfer or winferd and their agent CLIs
//! (docs/connect/protocol.md, "Updates"). What each can update is asked for in the background;
//! the updates dialog (updates_ui.rs) lists them all, Settings → WinferConnect and the machine's menu one
//! of them.

use super::machines::MachineView;
use super::settings_kit::{badge, link_row, orow, row_chevron, rows, sect, section_head};
use super::settings_system::{Look, button};
use super::updates_ui::spinning_icon;
use super::*;
use crate::theme::{H_BTN_SM, ICON_XS, SP_2, SP_3, T_SM, T_XS};
use gpui_kit::component::tooltip::Tooltip;
use serde_json::{Value, json};
use std::time::Instant;
use winfer_core::version::Channel;
use winfer_core::os_update;
use winfer_core::remote_updates::{Agent, CAP, Plan, Report, Standing, Step, Winfer};

pub(super) const TOOL: &str = "update_machines";

/// How old a machine's news may get in the background, and while a page shows it.
const FRESH_IDLE: Duration = Duration::from_secs(6 * 3600);
const FRESH_SHOWN: Duration = Duration::from_secs(10 * 60);
/// A machine that didn't answer is asked again after this.
const ASK_AGAIN: Duration = Duration::from_secs(120);
/// How long an agent's update may take (it may wait for another), and winfer's download there.
const AGENT_WAIT: Duration = Duration::from_secs(15 * 60);
const WINFER_WAIT: Duration = Duration::from_secs(35 * 60);
/// How long a machine may take to come back with its new version.
const RESTART_WAIT: Duration = Duration::from_secs(3 * 60);

const DOCKER_PULL: &str = "docker pull ghcr.io/rickydane/winferd";
const DOCKER_NOTE: &str = "It runs in Docker: pull the new image and recreate the container.";

/// Where a machine's WinferOS comes from, if that was chosen when it was ordered: it stays there.
/// One that another winfer ordered stays on the channel of the one it has.
fn os_channel(peer: &str, report: Option<&Report>) -> Option<Channel> {
    let cloud = winfer_core::cloud::get();
    cloud.os_channel(peer).or_else(|| {
        let has = report?.agents.iter().find(|a| a.id == os_update::ID)?.current.as_deref()?;
        cloud.is_linked(peer).then(|| Channel::of_version(has))
    })
}

#[derive(Default)]
struct PeerUpdates {
    report: Option<Report>,
    /// When it was last asked, and when it last answered.
    asked: Option<Instant>,
    answered: Option<Instant>,
    plan: Plan,
    /// The restart waited for: the request that started it.
    restart: Option<String>,
    /// What this run updated, for the toast at its end.
    done: Vec<String>,
}

impl PeerUpdates {
    fn checking(&self) -> bool {
        self.asked.is_some_and(|t| t.elapsed() < ASK_AGAIN && self.answered.is_none_or(|a| a < t))
    }

    /// Whether to ask again, when news may be `max_age` old and the machine runs `version` now.
    fn due(&self, max_age: Duration, version: &str) -> bool {
        if self.asked.is_some_and(|t| t.elapsed() < ASK_AGAIN) {
            return false;
        }
        self.answered.is_none_or(|t| t.elapsed() >= max_age) || self.report.as_ref().is_none_or(|r| r.winfer.version != version)
    }
}

#[derive(Default)]
pub(super) struct MachineUpdates {
    peers: HashMap<String, PeerUpdates>,
    /// Steps asked for and not yet answered: request id → peer.
    requests: HashMap<String, String>,
    /// "Update all" took this machine along: it installs and restarts once the others are through.
    pub(super) then_here: bool,
}

/// "winfer" on a desktop, "winferd" on a server.
fn app_name(server: bool) -> &'static str {
    if server { "winferd" } else { "winfer" }
}

/// "winferd 0.51.0 is out (it runs 0.50.0). Newer: Codex, Claude Code."
fn summary(r: &Report, server: bool) -> Option<String> {
    let mut out = Vec::new();
    if let Some(latest) = &r.winfer.latest {
        out.push(format!("{} {latest} is out (it runs {}).", app_name(server), r.winfer.version));
        out.extend(r.winfer.note.clone());
    }
    if let Some(os) = r.outdated().find(|a| a.id == os_update::ID) {
        out.push(format!("{} {}.", os.name, versions(os)));
    }
    let agents: Vec<&str> = r.outdated().filter(|a| a.id != os_update::ID).map(|a| a.name.as_str()).collect();
    if !agents.is_empty() {
        out.push(format!("Newer agent{}: {}.", if agents.len() == 1 { "" } else { "s" }, agents.join(", ")));
    }
    (!out.is_empty()).then(|| out.join(" "))
}

/// "WinferOS and 2 agents": what of a machine these are.
fn counted<'a>(of: impl Iterator<Item = &'a Agent>) -> String {
    let (os, agents): (Vec<&Agent>, Vec<&Agent>) = of.partition(|a| a.id == os_update::ID);
    let n = agents.len();
    let agents = (n > 0).then(|| format!("{n} agent{}", if n == 1 { "" } else { "s" }));
    os.first().map(|a| a.name.clone()).into_iter().chain(agents).collect::<Vec<_>>().join(" and ")
}

fn versions(a: &Agent) -> String {
    match (&a.current, &a.latest) {
        (Some(c), Some(l)) if a.outdated => format!("{c} → {l}"),
        (Some(c), _) => c.clone(),
        (None, l) => l.clone().unwrap_or_default(),
    }
}

/// The steps `what` (all, winfer, agents) leaves of a machine's.
fn wanted(steps: Vec<Step>, what: &str) -> Vec<Step> {
    steps.into_iter().filter(|s| match what {
        "winfer" => *s == Step::Winfer,
        "agents" => *s != Step::Winfer,
        _ => true,
    }).collect()
}

pub(super) fn tool() -> Value {
    json!({"name": TOOL, "description": "Update the paired machines (desktops and servers) from here: their winfer or winferd, WinferOS on machines that run it, and their agent CLIs (Claude Code, Codex, …). check: what each can update, and how updates under way stand. install: starts them and returns at once (check shows how they went); a machine whose winfer is updated restarts it, which stops the agents there, so ask the user first. Not this machine: that's update_app.", "inputSchema": {"type": "object", "properties": {
        "action": {"type": "string", "enum": ["check", "install"]},
        "machine": {"type": "string", "description": "Machine name from list_machines (default: every one online)"},
        "what": {"type": "string", "enum": ["all", "winfer", "agents"], "description": "Default all. agents: WinferOS, too, which leaves running agents alone"},
        "confirmed": {"type": "boolean", "description": "install: true only after the user said yes to stopping the agents that work there"},
    }, "required": ["action"]}})
}

impl Root {
    // ---- asking ----

    fn runs_version(&self, peer: &str) -> String {
        let server = self.connect.mirrors.get(peer).and_then(|m| m.server.as_ref());
        self.connect.machines.peers.get(peer).and_then(|l| l.info.as_ref()).map(|i| i.version.clone()).or_else(|| server.map(|s| s.version.clone())).unwrap_or_default()
    }

    /// Whether the machine says what can be updated on it (an older winfer doesn't).
    fn tells_updates(&self, peer: &str) -> bool {
        self.connect.machines.peers.get(peer).and_then(|l| l.info.as_ref()).is_some_and(|i| i.caps.iter().any(|c| c == CAP))
    }

    /// Asks the machines whose news is older than `max_age` (all of them again with `fresh`).
    fn ask_updates(&mut self, max_age: Duration, fresh: bool) {
        self.ask_updates_of(None, max_age, fresh);
    }

    fn ask_updates_of(&mut self, only: Option<&str>, max_age: Duration, fresh: bool) {
        let channel = self.updates.channel().id();
        let Some(connect) = crate::connect::get() else { return };
        for p in connect.status().peers.iter().filter(|p| p.link.via.is_some() && only.is_none_or(|o| o == p.peer_id)) {
            if !self.tells_updates(&p.peer_id) {
                continue;
            }
            let version = self.runs_version(&p.peer_id);
            let u = self.connect.updates.peers.entry(p.peer_id.clone()).or_default();
            if if fresh { u.checking() } else { !u.due(max_age, &version) } {
                continue;
            }
            u.asked = Some(Instant::now());
            let os = os_channel(&p.peer_id, u.report.as_ref());
            self.connect_request(&p.peer_id, json!({"t": "updates.get", "fresh": fresh, "channel": channel, "osChannel": os.map(|c| c.id())}), None);
        }
    }

    /// Every few seconds, from the machines' own tick.
    pub(super) fn machine_updates_tick(&mut self, cx: &mut Context<Self>) {
        self.ask_updates(FRESH_IDLE, false);
        // (A machine that went offline with steps left says nothing more.)
        self.update_here_when_through(cx);
    }

    /// `updates`: what a machine can update.
    pub(super) fn on_machine_updates(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        let Some(report) = Report::parse(msg) else { return };
        // From before the channel was switched: it's been asked again.
        if report.winfer.channel.as_deref().is_some_and(|c| c != self.updates.channel().id()) {
            return;
        }
        let u = self.connect.updates.peers.entry(peer.to_string()).or_default();
        u.answered = Some(Instant::now());
        let was = u.plan.running().cloned();
        u.plan.reported(&report);
        let settled = was.filter(|_| u.plan.running().is_none());
        if let Some(step) = &settled
            && u.plan.standing(step) == Standing::Idle
        {
            u.done.push(done_text(&report, step));
        }
        u.report = Some(report);
        if settled.is_some() {
            // Its answer got lost, or came with the restart.
            self.connect.updates.requests.retain(|_, p| p != peer);
        }
        self.run_updates(peer, cx);
        cx.notify();
    }

    /// Another release channel: what was on offer for winfer no longer counts, everyone's asked again.
    pub(super) fn machines_channel_changed(&mut self) {
        self.connect.updates.then_here = false;
        for u in self.connect.updates.peers.values_mut() {
            (u.asked, u.answered) = (None, None);
            if let Some(r) = u.report.as_mut() {
                (r.winfer.latest, r.winfer.note) = (None, None);
            }
        }
        self.ask_updates(Duration::ZERO, false);
    }

    /// A machine said which version it runs: that may be the one it was restarting into.
    pub(super) fn machine_runs(&mut self, peer: &str, version: &str, cx: &mut Context<Self>) {
        let Some(u) = self.connect.updates.peers.get_mut(peer) else { return };
        if u.plan.runs(version) {
            u.done.push(format!("winfer {version}"));
            self.run_updates(peer, cx);
            cx.notify();
        }
    }

    pub(super) fn machine_updates_link(&mut self, peer: &str, up: bool) {
        let Some(u) = self.connect.updates.peers.get_mut(peer) else { return };
        if up {
            // It may have been updated meanwhile: asked again once it says what it is.
            (u.asked, u.answered) = (None, None);
        } else {
            u.plan.link_down();
        }
    }

    // ---- updating ----

    /// What a paired machine can update, as last heard; a winferd from before `updates.get` only
    /// says so of itself. None: it doesn't say (yet).
    pub(super) fn updates_of(&self, peer: &str) -> Option<Report> {
        let server = self.connect.mirrors.get(peer).and_then(|m| m.server.as_ref());
        let version = self.runs_version(peer);
        match self.connect.updates.peers.get(peer).and_then(|u| u.report.clone()) {
            Some(mut r) => {
                if !version.is_empty() && r.winfer.version != version {
                    // Updated since.
                    r.winfer = Winfer { version, latest: None, ..r.winfer };
                }
                Some(r)
            }
            None => server.map(|s| Report {
                winfer: Winfer { version: s.version.clone(), channel: None, latest: s.update.as_ref().map(|v| v.trim_start_matches('v').to_string()), can_update: !s.docker, note: s.docker.then(|| DOCKER_NOTE.to_string()) },
                agents: Vec::new(),
            }),
        }
    }

    fn plan_of(&self, peer: &str) -> Option<&Plan> {
        self.connect.updates.peers.get(peer).map(|u| &u.plan)
    }

    /// The machines online with something to update that isn't under way, and what.
    pub(super) fn machines_to_update(&self) -> Vec<(MachineView, Vec<Step>)> {
        self.machine_views().into_iter().filter(|m| m.up()).filter_map(|m| {
            let plan = self.plan_of(&m.peer);
            let steps: Vec<Step> = self.updates_of(&m.peer)?.steps().into_iter().filter(|s| plan.is_none_or(|p| matches!(p.standing(s), Standing::Idle | Standing::Failed(_)))).collect();
            (!steps.is_empty()).then_some((m, steps))
        }).collect()
    }

    /// The agents at work on machines whose winfer these steps restart: "2 on studio".
    fn stopped_by(&self, plan: &[(MachineView, Vec<Step>)]) -> Vec<String> {
        plan.iter().filter(|(_, steps)| steps.contains(&Step::Winfer)).filter_map(|(m, _)| {
            let (working, input, _, _) = self.machine_sessions(&m.peer);
            (working + input > 0).then(|| format!("{} on {}", working + input, m.name))
        }).collect()
    }

    /// Updates these machines; asks first when that stops agents at work there.
    pub(super) fn update_machines(&mut self, plan: Vec<(MachineView, Vec<Step>)>, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_machine_updates(plan, false, window, cx);
    }

    /// Whether this machine installs once the paired ones are through.
    pub(super) fn updates_here_next(&self) -> bool {
        self.connect.updates.then_here
    }

    /// `update_machines`, and with `here` this machine's update after theirs.
    fn confirm_machine_updates(&mut self, plan: Vec<(MachineView, Vec<Step>)>, here: bool, window: &mut Window, cx: &mut Context<Self>) {
        let stopped = self.stopped_by(&plan);
        if stopped.is_empty() {
            return self.start_updates_of(plan, here, cx);
        }
        let count = plan.len() + usize::from(here);
        let title = if let ([(m, _)], false) = (plan.as_slice(), here) { format!("Update {}?", m.name) } else { format!("Update {count} machines?") };
        let mut detail = format!("Updating winfer restarts it, which stops agents that are working or waiting for you: {}.", stopped.join(", "));
        if here {
            detail.push_str(" This machine restarts last, which stops the agents in its panes.");
        }
        let answer = window.prompt(PromptLevel::Warning, &title, Some(&detail), &[PromptButton::Ok("Update".into()), PromptButton::Cancel("Cancel".into())], cx);
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.start_updates_of(plan, here, cx));
            }
        })
        .detach();
    }

    fn start_updates_of(&mut self, plan: Vec<(MachineView, Vec<Step>)>, here: bool, cx: &mut Context<Self>) {
        self.start_machine_updates(plan, cx);
        if here {
            self.connect.updates.then_here = true;
            self.update_here_when_through(cx);
        }
    }

    /// This machine's turn in "Update all": restarting earlier would drop the others' steps.
    fn update_here_when_through(&mut self, cx: &mut Context<Self>) {
        if !self.connect.updates.then_here {
            return;
        }
        let connect = crate::connect::get();
        let going = self.connect.updates.peers.iter().any(|(peer, u)| u.plan.running().is_some() || (u.plan.is_busy() && connect.as_ref().is_some_and(|c| c.is_up(peer))));
        if !going {
            self.connect.updates.then_here = false;
            self.install_update(cx);
        }
    }

    /// Updates everything there is to update on one machine.
    pub(super) fn update_machine(&mut self, peer: &str, window: &mut Window, cx: &mut Context<Self>) {
        let plan: Vec<_> = self.machines_to_update().into_iter().filter(|(m, _)| m.peer == peer).collect();
        if !plan.is_empty() {
            self.update_machines(plan, window, cx);
        }
    }

    /// Brings a machine up to date for a cloud server's "Update", telling `step` what it's doing. What's
    /// left for the user to do there by hand, if anything.
    pub(super) async fn bring_up_to_date(this: &WeakEntity<Self>, peer: &str, name: &str, step: impl Fn(&mut Self, String, &mut Context<Self>), cx: &mut AsyncApp) -> Result<Option<String>, String> {
        let stopped = |_| "winfer stopped before it was done.".to_string();
        let up = || crate::connect::get().is_some_and(|c| c.is_up(peer));
        let second = Duration::from_secs(1);
        this.update(cx, |this, cx| step(this, "Waiting for the server".into(), cx)).map_err(stopped)?;
        let began = Instant::now();
        // (It says what it can once it's connected.)
        while !up() || !this.update(cx, |this, _| this.connect.machines.peers.get(peer).is_some_and(|l| l.info.is_some())).map_err(stopped)? {
            if began.elapsed() > Duration::from_secs(60) {
                return Err(format!("{name} isn't connected right now."));
            }
            cx.background_executor().timer(second).await;
        }
        this.update(cx, |this, cx| step(this, "Updating: looking for new versions".into(), cx)).map_err(stopped)?;
        // Twice if only the first answer said which channel its WinferOS is from.
        for _ in 0..2 {
            let asked = this.update(cx, |this, _| {
                if !this.tells_updates(peer) {
                    return None;
                }
                let u = this.connect.updates.peers.entry(peer.to_string()).or_default();
                (u.asked, u.answered) = (None, None);
                let channel = os_channel(peer, u.report.as_ref());
                this.ask_updates_of(Some(peer), Duration::ZERO, true);
                Some(channel)
            }).map_err(stopped)?;
            let Some(channel) = asked else { break };
            let began = Instant::now();
            while this.update(cx, |this, _| this.connect.updates.peers.get(peer).is_none_or(|u| u.answered.is_none())).map_err(stopped)? {
                if began.elapsed() > ASK_AGAIN {
                    return Err(format!("{name} didn't say what can be updated there."));
                }
                cx.background_executor().timer(second).await;
            }
            if this.update(cx, |this, _| os_channel(peer, this.connect.updates.peers.get(peer).and_then(|u| u.report.as_ref()))).map_err(stopped)? == channel {
                break;
            }
        }
        let (steps, by_hand) = this.update(cx, |this, cx| {
            let Some(report) = this.updates_of(peer) else { return (Vec::new(), None) };
            let steps = report.steps();
            let by_hand = report.agents.iter().any(|a| a.id == os_update::ID && a.outdated && !a.updatable)
                .then(|| os_update::by_hand(os_channel(peer, Some(&report)).unwrap_or(this.updates.channel()), &report.winfer.version));
            this.connect.updates.peers.entry(peer.to_string()).or_default().plan.add(steps.clone());
            this.run_updates(peer, cx);
            (steps, by_hand)
        }).map_err(stopped)?;
        let (mut said, mut last_up) = (String::new(), Instant::now());
        loop {
            let busy = this.update(cx, |this, cx| {
                let u = this.connect.updates.peers.get(peer)?;
                if !u.plan.is_busy() {
                    return None;
                }
                let what = match (u.plan.running(), &u.report) {
                    _ if u.plan.is_restarting() => "Updating winfer: it restarts".to_string(),
                    (Some(s), Some(r)) => format!("Updating {}", r.name_of(s)),
                    _ => "Updating winfer".into(),
                };
                if what != said {
                    said = what.clone();
                    step(this, what, cx);
                }
                Some(())
            }).map_err(stopped)?;
            if busy.is_none() {
                break;
            }
            if up() {
                last_up = Instant::now();
            } else if last_up.elapsed() > RESTART_WAIT {
                return Err(format!("{name} went offline during the update."));
            }
            cx.background_executor().timer(second).await;
        }
        let failed = this.update(cx, |this, _| {
            let u = this.connect.updates.peers.get(peer)?;
            steps.iter().find_map(|s| match u.plan.standing(s) {
                Standing::Failed(e) => Some(format!("{} couldn't be updated: {e}", u.report.as_ref().map_or_else(|| "winfer".to_string(), |r| r.name_of(s)))),
                _ => None,
            })
        }).map_err(stopped)?;
        failed.map_or(Ok(by_hand), Err)
    }

    fn start_machine_updates(&mut self, plan: Vec<(MachineView, Vec<Step>)>, cx: &mut Context<Self>) {
        for (m, steps) in plan {
            self.connect.updates.peers.entry(m.peer.clone()).or_default().plan.add(steps);
            self.run_updates(&m.peer, cx);
        }
        cx.notify();
    }

    /// Asks for the machine's next step, if none runs; says how it went when that was the last.
    fn run_updates(&mut self, peer: &str, cx: &mut Context<Self>) {
        let Some(u) = self.connect.updates.peers.get_mut(peer) else { return };
        if !u.plan.is_busy() {
            let done = std::mem::take(&mut u.done);
            if !done.is_empty() {
                let name = crate::connect::peer_name(peer).unwrap_or_else(|| "The machine".into());
                self.toast_ok(format!("Updated {name}: {}", done.join(", ")), cx);
            }
            self.update_here_when_through(cx);
            return;
        }
        if !crate::connect::get().is_some_and(|c| c.is_up(peer)) {
            return;
        }
        let Some(step) = u.plan.start_next() else { return };
        let (msg, wait) = match &step {
            Step::Agent(id) => {
                let channel = os_channel(peer, u.report.as_ref()).filter(|_| id == os_update::ID).unwrap_or(self.updates.channel());
                (json!({"t": "provider.update", "provider": id, "channel": channel.id()}), AGENT_WAIT)
            }
            Step::Winfer => (json!({"t": "server.update", "channel": self.updates.channel().id()}), WINFER_WAIT),
        };
        let id = self.connect_request(peer, msg, None);
        self.connect.updates.requests.insert(id.clone(), peer.to_string());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(peer) = this.connect.updates.requests.remove(&id) {
                    this.step_answered(&peer, &id, Err("It didn't answer in time.".into()), cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// An `ack` or `error`: whether it answers a step.
    pub(super) fn on_update_reply(&mut self, msg: &Value, cx: &mut Context<Self>) -> bool {
        let Some(id) = msg["id"].as_str() else { return false };
        let Some(peer) = self.connect.updates.requests.remove(id) else { return false };
        let result = if msg["t"] == "ack" && msg["ok"] == true { Ok(msg.clone()) } else { Err(msg["error"].as_str().unwrap_or("It refused.").to_string()) };
        self.step_answered(&peer, id, result, cx);
        true
    }

    fn step_answered(&mut self, peer: &str, id: &str, result: Result<Value, String>, cx: &mut Context<Self>) {
        let Some(u) = self.connect.updates.peers.get_mut(peer) else { return };
        let Some(step) = u.plan.running().cloned() else { return };
        let what = u.report.as_ref().map_or_else(|| "winfer".to_string(), |r| r.name_of(&step));
        match result {
            Ok(msg) => {
                let version = msg["version"].as_str().map(str::to_string);
                u.plan.answered(Ok(version.clone()));
                if let (Some(agent), Some(report)) = (Agent::parse(&msg["agent"]), u.report.as_mut()) {
                    u.done.push(format!("{}{}", agent.name, agent.current.as_ref().map_or(String::new(), |v| format!(" {v}"))));
                    if let Some(a) = report.agents.iter_mut().find(|a| a.id == agent.id) {
                        *a = agent;
                    }
                }
                if step == Step::Winfer {
                    u.restart = Some(id.to_string());
                    self.wait_for_restart(peer, id, version.unwrap_or_default(), cx);
                }
            }
            Err(e) => {
                u.plan.answered(Err(e.clone()));
                let name = crate::connect::peer_name(peer).unwrap_or_else(|| "the machine".into());
                self.toast_err(format!("Couldn't update {what} on {name}"), e, cx);
            }
        }
        self.run_updates(peer, cx);
        cx.notify();
    }

    fn wait_for_restart(&mut self, peer: &str, id: &str, version: String, cx: &mut Context<Self>) {
        let (peer, id) = (peer.to_string(), id.to_string());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESTART_WAIT).await;
            let _ = this.update(cx, |this, cx| {
                let waits = this.connect.updates.peers.get(&peer).is_some_and(|u| u.plan.is_restarting() && u.restart.as_deref() == Some(id.as_str()));
                if waits {
                    this.step_answered(&peer, &id, Err(format!("winfer {version} is installed there, but it hasn't come back. Start it on that machine.")), cx);
                }
            });
        })
        .detach();
    }

    // ---- this machine, asked by another ----

    /// `provider.update`: updates one of this machine's agent CLIs.
    pub(super) fn answer_provider_update(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        let (peer, msg) = (peer.to_string(), msg.clone());
        cx.spawn(async move |this, cx| {
            let ask = msg.clone();
            let mut answer = crate::backend::background(move || winfer_core::remote_updates::update_agent(&ask)).await.unwrap_or_else(|e| json!({"t": "ack", "ok": false, "error": e.to_string()}));
            answer["id"] = msg["id"].clone();
            let agent = Agent::parse(&answer["agent"]);
            crate::connect::send(&peer, answer);
            let Some(agent) = agent else { return };
            let _ = this.update(cx, |this, cx| {
                let by = crate::connect::peer_name(&peer).unwrap_or_else(|| "Another machine".into());
                this.toast(format!("{by} updated {} on this machine{}", agent.name, agent.current.map_or(String::new(), |v| format!(" to {v}"))), cx);
                // Settings → Agents shows its versions.
                this.check_versions(cx);
            });
        })
        .detach();
    }

    // ---- agents ----

    /// The `update_machines` tool.
    pub(super) fn update_machines_tool(&mut self, a: &Value, cx: &mut Context<Self>) -> Result<String, String> {
        let only = match a["machine"].as_str().filter(|m| !m.is_empty() && *m != "all") {
            Some(_) => Some(self.online_machine(a)?.0),
            None => None,
        };
        let picked = |peer: &str| only.as_deref().is_none_or(|o| o == peer);
        match a["action"].as_str() {
            Some("check") => {
                self.ask_updates(FRESH_SHOWN, false);
                let rows: Vec<String> = self.machine_views().iter().filter(|m| picked(&m.peer)).map(|m| self.updates_line(m)).collect();
                Ok(if rows.is_empty() { "No paired machines.".into() } else { rows.join("\n") })
            }
            Some("install") => {
                let what = a["what"].as_str().unwrap_or("all");
                let plan: Vec<_> = self.machines_to_update().into_iter().filter(|(m, _)| picked(&m.peer)).map(|(m, s)| (m, wanted(s, what))).filter(|(_, s)| !s.is_empty()).collect();
                if plan.is_empty() {
                    return Ok("Nothing to update there (or it's under way already); action check shows how each machine stands.".into());
                }
                let stopped = self.stopped_by(&plan);
                if !stopped.is_empty() && a["confirmed"] != true {
                    return Ok(format!("Not done: updating winfer restarts it, which stops agents that are working or waiting for input: {}. Tell the user that, ask, and call again with confirmed: true once they said yes (or what: agents to leave winfer as it is).", stopped.join(", ")));
                }
                let started: Vec<String> = plan.iter().map(|(m, steps)| {
                    let names: Vec<String> = steps.iter().map(|s| self.updates_of(&m.peer).map_or_else(String::new, |r| r.name_of(s))).collect();
                    format!("{}: {}", m.name, names.join(", "))
                }).collect();
                self.start_machine_updates(plan, cx);
                Ok(format!("Started, one after the other on each machine:\n{}\nAction check shows how they went.", started.join("\n")))
            }
            _ => Err("action must be check or install.".into()),
        }
    }

    fn updates_line(&self, m: &MachineView) -> String {
        if !m.up() {
            return format!("{}: offline", m.name);
        }
        let Some(r) = self.updates_of(&m.peer) else {
            return format!("{}: {}", m.name, if self.tells_updates(&m.peer) { "still checking" } else { "its winfer is too old to be updated from here; update it there once" });
        };
        let standing = |s: &Step| match self.plan_of(&m.peer).map_or(Standing::Idle, |p| p.standing(s)) {
            Standing::Idle => String::new(),
            Standing::Waiting => " (waiting)".into(),
            Standing::Running => " (updating now)".into(),
            Standing::Restarting => " (restarting)".into(),
            Standing::Failed(e) => format!(" (failed: {e})"),
        };
        let mut parts = vec![format!("{} {}{}{}", app_name(m.server), r.winfer.version, r.winfer.latest.as_ref().map_or(String::new(), |l| format!(" → {l}")), standing(&Step::Winfer))];
        if r.winfer.latest.is_some() {
            parts.extend(r.winfer.note.clone());
        }
        parts.extend(r.agents.iter().map(|a| format!("{} {}{}", a.name, versions(a), standing(&Step::Agent(a.id.clone())))));
        format!("{}: {}", m.name, parts.join(" · "))
    }

    // ---- drawing ----

    fn copy_docker_pull(&mut self, name: &str, cx: &mut Context<Self>) {
        let tag = if self.updates.channel() == Channel::Nebula { ":nebula" } else { "" };
        cx.write_to_clipboard(ClipboardItem::new_string(format!("{DOCKER_PULL}{tag}")));
        self.toast(format!("Copied: run it on {name}, then recreate the container"), cx);
    }

    /// The machine menu's item, when there's something to update there.
    pub(super) fn update_menu_item(&self, peer: &str) -> Option<super::menu::MenuItem> {
        use super::menu::MenuItem;
        let m = self.machine_view(peer).filter(|m| m.up())?;
        let r = self.updates_of(peer)?;
        if self.plan_of(peer).is_some_and(Plan::is_busy) {
            return None;
        }
        let steps = r.steps();
        let (p, name) = (peer.to_string(), m.name.clone());
        if steps.is_empty() {
            r.winfer.latest.as_ref().filter(|_| m.docker)?;
            return Some(MenuItem::run("Copy docker pull command", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.copy_docker_pull(&name, cx)));
        }
        let agents = counted(r.outdated());
        let label = match (steps.contains(&Step::Winfer), agents.as_str()) {
            (true, "") => format!("Update {} {} → {} and restart it", app_name(m.server), r.winfer.version, r.winfer.latest.clone().unwrap_or_default()),
            (true, more) => format!("Update {}, {}", app_name(m.server), more.replace(" and ", ", ")),
            (false, all) => format!("Update {all}"),
        };
        Some(MenuItem::run(label, move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.update_machine(&p, window, cx)))
    }

    /// What can be done about a machine's updates: how they stand, or the button that starts them.
    fn updates_action(&self, m: &MachineView, r: &Report, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let peer = m.peer.clone();
        let plan = self.plan_of(&peer);
        if let Some(plan) = plan.filter(|p| p.is_busy()) {
            let text = match plan.running() {
                _ if plan.is_restarting() => "Restarting…".to_string(),
                Some(Step::Winfer) => format!("Updating {}…", app_name(m.server)),
                Some(step) => format!("Updating {}…", r.name_of(step)),
                None => "Waiting for it…".to_string(),
            };
            return Some(div().flex().items_center().gap(SP_3).text_size(T_SM).text_color(c.accent)
                .child(spinning_icon(IconName::LoaderCircle, 12.0, None, SharedString::from(format!("mu-spin-{peer}"))))
                .child(text).into_any_element());
        }
        if !m.up() {
            return None;
        }
        if r.steps().is_empty() {
            let name = m.name.clone();
            r.winfer.latest.as_ref().filter(|_| m.docker)?;
            return Some(button(c, SharedString::from(format!("mu-docker-{peer}")), None, "Copy docker pull", Look::Plain, true).h(H_BTN_SM)
                .on_click(cx.listener(move |this, _, _, cx| this.copy_docker_pull(&name, cx))).into_any_element());
        }
        let retry = plan.is_some_and(Plan::has_failed);
        Some(button(c, SharedString::from(format!("mu-update-{peer}")), None, if retry { "Try again" } else { "Update" }, Look::Plain, true).h(H_BTN_SM)
            .on_click(cx.listener(move |this, _, window, cx| this.update_machine(&peer, window, cx))).into_any_element())
    }

    /// Settings → WinferConnect: a machine's updates in a line, with the button; None when it's up to date.
    pub(super) fn updates_banner(&mut self, m: &MachineView, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.ask_updates(FRESH_SHOWN, false);
        let r = self.updates_of(&m.peer).filter(|_| m.up())?;
        let busy = self.plan_of(&m.peer).is_some_and(Plan::is_busy);
        let text = summary(&r, m.server).or_else(|| busy.then(|| format!("Updating {}.", m.name)))?;
        Some(super::settings_kit::banner(c.accent, IconName::CircleArrowUp, text).items_center().children(self.updates_action(m, &r, c, cx)).into_any_element())
    }

    /// An agent CLI there with a newer version: its versions, and a click updates just it.
    fn agent_chip(&self, m: &MachineView, a: &Agent, standing: Standing, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let step = Step::Agent(a.id.clone());
        let clickable = m.up() && a.outdated && a.updatable && matches!(standing, Standing::Idle | Standing::Failed(_));
        // Its agents can't become root there, so somebody has to do it: a click copies the command.
        let by_hand = (a.id == os_update::ID && a.outdated && !a.updatable).then(|| self.updates_of(&m.peer).map(|r| os_update::by_hand(os_channel(&m.peer, Some(&r)).unwrap_or(self.updates.channel()), &r.winfer.version))).flatten();
        let (color, tip) = match &standing {
            Standing::Failed(e) => (c.danger, format!("Couldn't update {}: {e}", a.name)),
            Standing::Running => (c.accent, format!("Updating {}…", a.name)),
            Standing::Waiting => (c.muted, format!("{} is next", a.name)),
            _ if clickable => (c.accent, format!("Update {} on {}", a.name, m.name)),
            _ if by_hand.is_some() => (c.accent, format!("Agents can't become root on {}, so this one is yours: click to copy the command to run there", m.name)),
            _ => (c.muted, format!("winfer doesn't know how to update {} there", a.name)),
        };
        let m = m.clone();
        div().id(SharedString::from(format!("mu-agent-{}-{}", m.peer, a.id))).h(px(20.0)).flex().items_center().gap(SP_2).text_size(T_XS).text_color(color)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(crate::ui::code_pickers::mark(c, &a.id, 12.0, 1.0))
            .child(format!("{} {}", a.name, versions(a)))
            .when(standing == Standing::Running, |d| d.child(spinning_icon(IconName::LoaderCircle, 10.0, None, SharedString::from(format!("mu-spin-{}-{}", m.peer, a.id)))))
            .when(clickable, |d| d.cursor_pointer().hover(move |d| d.text_color(c.fg))
                .on_click(cx.listener({
                    let m = m.clone();
                    move |this, _, window, cx| this.update_machines(vec![(m.clone(), vec![step.clone()])], window, cx)
                })))
            .when_some(by_hand, |d, cmd| d.cursor_pointer().hover(move |d| d.text_color(c.fg))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                    this.toast(format!("Copied: run it on {}", m.name), cx);
                })))
            .into_any_element()
    }

    /// Settings → Updates, "Winfer Connect": how the paired machines stand, and the way to the
    /// updates dialog. None without paired machines.
    pub(super) fn machines_updates_entry(&mut self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let views = self.shown_machines(cx);
        if views.is_empty() {
            return None;
        }
        let busy: Vec<String> = views.iter().filter(|m| self.plan_of(&m.peer).is_some_and(Plan::is_busy)).map(|m| m.name.clone()).collect();
        let waiting: Vec<String> = self.machines_to_update().into_iter().map(|(m, _)| m.name).collect();
        let icon: AnyElement = if busy.is_empty() {
            Icon::new(IconName::Monitor).size(px(18.0)).into_any_element()
        } else {
            spinning_icon(IconName::LoaderCircle, 16.0, Some(c.accent), "mu-entry-spin").into_any_element()
        };
        let news = !busy.is_empty() || !waiting.is_empty();
        let line = div().when(news, |d| d.text_color(c.accent)).child(entry_line(&busy, &waiting, self.checking_machines()));
        let row = orow(c, Some(icon), format!("{} paired machine{}", views.len(), if views.len() == 1 { "" } else { "s" }), None).sub_el(line)
            .right(row_chevron(c));
        let row = link_row(c, "mu-open", row).on_click(cx.listener(|this, _, _, cx| this.open_updates(cx)));
        Some(sect(c, "Winfer Connect").hint("winfer and the coding agents on your paired machines.").child(rows(c).child(row)).into_any_element())
    }

    /// The updates dialog's paired machines: what each can update.
    pub(super) fn machines_updates_list(&mut self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let views = self.shown_machines(cx);
        if views.is_empty() {
            return None;
        }
        let mut list = rows(c);
        for m in &views {
            list = list.child(self.machine_updates_row(m, c, cx));
        }
        Some(div().flex().flex_col().gap(SP_3)
            .child(section_head(c, "Winfer Connect", Some("Updating winfer restarts it there."), Vec::new(), None))
            .child(list).into_any_element())
    }

    /// The updates dialog's "Update all" for its footer, when several machines, this one included,
    /// have something newer.
    pub(super) fn update_all_button(&self, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::ui::kit::{Look, Size, btn};
        let waiting = self.machines_to_update();
        let here = self.updates.available.is_some() && !self.updates.is_installing() && !self.updates_here_next();
        let n = waiting.len() + usize::from(here);
        (n > 1).then(|| btn(c, "mu-all", Look::Primary, Size::Md, true)
            .on_click(cx.listener(move |this, _, window, cx| this.confirm_machine_updates(waiting.clone(), here, window, cx)))
            .child(Icon::new(IconName::Download).size(crate::theme::ICON_XS))
            .child(format!("Update all {n}")).into_any_element())
    }

    /// The paired machines, for something that shows their updates now: keeps those fresh.
    fn shown_machines(&mut self, cx: &mut Context<Self>) -> Vec<MachineView> {
        let views = self.machine_views();
        if !views.is_empty() {
            self.watch_machines(cx);
            self.ask_updates(FRESH_SHOWN, false);
        }
        views
    }

    fn checking(&self, peer: &str) -> bool {
        self.connect.updates.peers.get(peer).is_some_and(PeerUpdates::checking)
    }

    pub(super) fn checking_machines(&self) -> bool {
        self.connect.updates.peers.values().any(PeerUpdates::checking)
    }

    pub(super) fn updating_machines(&self) -> bool {
        self.connect.updates.peers.values().any(|p| p.plan.is_busy())
    }

    /// Asks every paired machine again what it can update.
    pub(super) fn check_machines(&mut self, cx: &mut Context<Self>) {
        self.ask_updates(Duration::ZERO, true);
        cx.notify();
    }

    fn machine_updates_row(&self, m: &MachineView, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let report = self.updates_of(&m.peer);
        let plan = self.plan_of(&m.peer);
        let tells = self.tells_updates(&m.peer);
        let mut row = orow(c, Some(m.icon().size(px(18.0)).into_any_element()), m.name.clone(), None).dim(!m.up());
        if m.server {
            row = row.badge(badge(c.muted, "Server"));
        }
        let app = app_name(m.server);
        let Some(r) = report.filter(|_| m.up() || plan.is_some_and(Plan::is_busy)) else {
            let text = if !m.up() {
                m.link_text(super::machines::now_ms())
            } else if tells || self.runs_version(&m.peer).is_empty() {
                "Checking…".into()
            } else {
                format!("{app} {} can't be updated from here yet: update it there once.", self.runs_version(&m.peer))
            };
            return row.sub_el(text).into_any_element();
        };
        row = row.sub_el(version_line(c, app, &r.winfer.version, r.winfer.latest.as_deref(), tells && r.winfer.note.is_none() && !self.checking(&m.peer)));
        let standing = |s: &Step| plan.map_or(Standing::Idle, |p| p.standing(s));
        let (news, rest): (Vec<&Agent>, Vec<&Agent>) = r.agents.iter().partition(|a| a.outdated || standing(&Step::Agent(a.id.clone())) != Standing::Idle);
        if !r.agents.is_empty() {
            row = row.extra(div().flex().flex_wrap().items_center().gap(SP_3)
                .children(news.iter().map(|a| self.agent_chip(m, a, standing(&Step::Agent(a.id.clone())), c, cx)))
                .when(!rest.is_empty(), |d| {
                    // (One whose newest version isn't known isn't called up to date.)
                    let tip = rest.iter().map(|a| format!("{} {}{}", a.name, versions(a), if a.latest.is_none() { " (newest version unknown)" } else { "" })).collect::<Vec<_>>().join("\n");
                    let text = if news.is_empty() { format!("{}, nothing newer", counted(rest.iter().copied())) } else { format!("{} more, nothing newer", rest.len()) };
                    d.child(div().id(SharedString::from(format!("mu-rest-{}", m.peer))).text_size(T_XS).text_color(c.subtle).tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)).child(text))
                }));
        } else if m.server && !tells {
            row = row.extra(div().text_size(T_XS).text_color(c.subtle).child("Its agents and Nebula builds can be installed from here once winferd is newer."));
        }
        if let Some(note) = r.winfer.note.clone().filter(|_| r.winfer.latest.is_some() || !r.winfer.can_update) {
            row = row.extra(div().flex().items_center().gap(SP_2).text_size(T_XS).text_color(c.subtle).child(Icon::new(IconName::Info).size(ICON_XS)).child(div().min_w_0().child(note)));
        }
        if let Standing::Failed(e) = standing(&Step::Winfer) {
            row = row.extra(div().text_size(T_XS).text_color(c.danger).child(format!("Couldn't update {app}: {e}")));
        }
        if let Some(action) = self.updates_action(m, &r, c, cx) {
            row = row.right(action);
        }
        row.into_any_element()
    }
}

/// "winfer 0.50.0 → 0.51.0", or "· up to date" once that's `known`.
pub(super) fn version_line(c: Colors, app: &str, version: &str, latest: Option<&str>, known: bool) -> Div {
    div().flex().items_center().gap(SP_2).min_w_0()
        .child(format!("{app} {version}"))
        .map(|d| match latest {
            Some(l) => d.child(div().text_color(c.accent).child(format!("→ {l}"))),
            None if known => d.child(div().text_color(c.subtle).child("· up to date")),
            None => d,
        })
}

/// How the paired machines stand, in a line: those updating, else those with something newer.
fn entry_line(busy: &[String], waiting: &[String], checking: bool) -> String {
    let who = |names: &[String]| match names {
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        _ => format!("{} machines", names.len()),
    };
    if !busy.is_empty() {
        format!("Updating {}…", who(busy))
    } else if !waiting.is_empty() {
        format!("Updates for {}", who(waiting))
    } else if checking {
        "Checking…".into()
    } else {
        "Nothing newer found".into()
    }
}

/// "Codex 0.163.0", "winfer 0.51.0".
fn done_text(report: &Report, step: &Step) -> String {
    let version = match step {
        Step::Winfer => Some(report.winfer.version.clone()),
        Step::Agent(id) => report.agents.iter().find(|a| a.id == *id).and_then(|a| a.current.clone()),
    };
    [Some(report.name_of(step)), version].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::{Agent, Duration, FRESH_IDLE, Instant, PeerUpdates, Report, Step, Winfer, counted, done_text, entry_line, summary, wanted};

    fn report() -> Report {
        let agent = |id: &str, name: &str, outdated: bool| Agent { id: id.into(), name: name.into(), current: Some("1.0".into()), latest: Some("1.1".into()), outdated, updatable: true };
        Report { winfer: Winfer { version: "0.50.0".into(), channel: None, latest: Some("0.51.0".into()), can_update: true, note: None }, agents: vec![agent("claude", "Claude Code", false), agent("codex", "Codex", true)] }
    }

    #[test]
    fn says_what_is_newer() {
        let mut r = report();
        assert_eq!(summary(&r, true).as_deref(), Some("winferd 0.51.0 is out (it runs 0.50.0). Newer agent: Codex."));
        r.winfer.latest = None;
        assert_eq!(summary(&r, false).as_deref(), Some("Newer agent: Codex."));
        r.agents.clear();
        assert_eq!(summary(&r, false), None);
    }

    #[test]
    fn winfer_os_is_named_and_counted_apart_from_the_agents() {
        let mut r = report();
        r.agents.push(Agent { id: "winfer-os".into(), name: "WinferOS".into(), current: Some("2.1-3".into()), latest: Some("2.1-4".into()), outdated: true, updatable: true });
        assert_eq!(summary(&r, true).as_deref(), Some("winferd 0.51.0 is out (it runs 0.50.0). WinferOS 2.1-3 → 2.1-4. Newer agent: Codex."));
        assert_eq!((counted(r.agents.iter()), counted(r.agents[..1].iter()), counted(r.agents[2..].iter())), ("WinferOS and 2 agents".into(), "1 agent".into(), "WinferOS".into()));
        // Before winferd, whose restart would cut it off.
        assert_eq!(r.steps(), [Step::Agent("codex".into()), Step::Agent("winfer-os".into()), Step::Winfer]);
    }

    #[test]
    fn picks_the_steps_asked_for() {
        let steps = report().steps();
        assert_eq!(wanted(steps.clone(), "winfer"), [Step::Winfer]);
        assert_eq!(wanted(steps.clone(), "agents"), [Step::Agent("codex".into())]);
        assert_eq!(wanted(steps.clone(), "all"), steps);
    }

    #[test]
    fn asks_when_old_or_updated_since() {
        let mut u = PeerUpdates::default();
        assert!(u.due(FRESH_IDLE, "0.50.0"));
        u.asked = Some(Instant::now());
        assert!(u.checking() && !u.due(FRESH_IDLE, "0.50.0"));
        u.report = Some(report());
        u.answered = Some(Instant::now());
        assert!(!u.checking() && !u.due(FRESH_IDLE, "0.50.0"));
        // Once the last ask is a while back, another version is a reason to ask again.
        u.asked = None;
        assert!(!u.due(FRESH_IDLE, "0.50.0"));
        assert!(u.due(FRESH_IDLE, "0.51.0"));
        assert!(u.due(Duration::ZERO, "0.50.0"));
    }

    #[test]
    fn says_how_the_machines_stand() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(entry_line(&names(&["srv"]), &names(&["studio"]), true), "Updating srv…");
        assert_eq!(entry_line(&[], &names(&["srv", "studio"]), true), "Updates for srv and studio");
        assert_eq!(entry_line(&[], &names(&["a", "b", "c"]), false), "Updates for 3 machines");
        assert_eq!(entry_line(&[], &[], true), "Checking…");
        assert_eq!(entry_line(&[], &[], false), "Nothing newer found");
    }

    #[test]
    fn names_what_was_updated() {
        assert_eq!(done_text(&report(), &Step::Agent("codex".into())), "Codex 1.0");
        assert_eq!(done_text(&report(), &Step::Winfer), "winfer 0.50.0");
    }
}
