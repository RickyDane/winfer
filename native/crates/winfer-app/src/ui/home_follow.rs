//! The panes on paired machines the conductor started or messaged (chores there): it hears when
//! they finish, need input or hit an error, as it does for its tasks' agents.

use super::connect_ui::{Mirror, RemotePane};
use super::home::{HomeTask, TaskMode, Watch, pane_event};
use super::*;
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// How long a call may take to be answered, and a started pane to show up in the mirror.
const PATIENCE: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(super) struct Follows {
    /// Tool calls on their way, by MCP call id: what to follow once one worked.
    asked: HashMap<String, (Asked, Instant)>,
    /// Started panes the mirror doesn't show yet.
    starting: Vec<(Starting, Instant)>,
    /// By (peer, pane id).
    panes: HashMap<(String, String), Followed>,
    /// News for the threads' chats that wait for them to be free, by chat: one per sub-agent,
    /// the latest.
    held: HashMap<String, Vec<Told>>,
}

struct Followed {
    watch: Watch,
    /// The thread's chat the news goes to; None: the conductor.
    parent: Option<String>,
}

/// News about a followed pane.
#[derive(Debug, PartialEq)]
pub(super) struct Told {
    pub parent: Option<String>,
    pub peer: String,
    pub pane: String,
    /// "finished", "needs input" or "hit an error".
    pub what: &'static str,
    /// The line to tell.
    pub text: String,
}

/// A pane a thread started on another machine, now in the mirror.
#[derive(Debug, PartialEq)]
pub(super) struct Started {
    pub parent: String,
    pub peer: String,
    pub pane: String,
}

#[derive(Default)]
pub(super) struct Tick {
    pub told: Vec<Told>,
    pub started: Vec<Started>,
}

enum Asked {
    Spawn(Starting),
    Send { peer: String, pane: String, watch: Watch },
}

struct Starting {
    parent: Option<String>,
    peer: String,
    provider: String,
    /// The machine's panes before the call.
    before: HashSet<String>,
    /// The new pane's number there, from the answer.
    number: Option<usize>,
}

impl Starting {
    /// The new pane in the mirror: the one at the answered number, else the only new one of its agent.
    fn find(&self, mirror: &Mirror) -> Option<String> {
        let fits = |p: &RemotePane| !self.before.contains(&p.id) && (p.provider == self.provider || self.provider == "default");
        let order = mirror.ordered();
        if let Some(p) = self.number.and_then(|n| order.get(n.checked_sub(1)?)).filter(|p| fits(p)) {
            return Some(p.id.clone());
        }
        let mut new = order.iter().filter(|p| fits(p));
        new.next().filter(|_| new.next().is_none()).map(|p| p.id.clone())
    }
}

impl Follows {
    /// `call` starts a `provider` pane on `peer`.
    /// `parent`: the thread's chat that asked for it; None: the conductor did.
    pub fn spawning(&mut self, call: &str, peer: &str, provider: &str, mirror: Option<&Mirror>, parent: Option<&str>) {
        let before = mirror.map(|m| m.panes.iter().map(|p| p.id.clone()).collect()).unwrap_or_default();
        let starting = Starting { parent: parent.map(str::to_string), peer: peer.to_string(), provider: provider.to_string(), before, number: None };
        self.asked.insert(call.to_string(), (Asked::Spawn(starting), Instant::now()));
    }

    /// `call` types into `pane` on `peer`.
    pub fn sending(&mut self, call: &str, peer: &str, pane: &RemotePane) {
        let asked = Asked::Send { peer: peer.to_string(), pane: pane.id.clone(), watch: Watch::new(pane.status) };
        self.asked.insert(call.to_string(), (asked, Instant::now()));
    }

    /// The machine answered `call` (one of ours or not).
    pub fn answered(&mut self, call: &str, ok: bool, text: &str) {
        let Some((asked, _)) = self.asked.remove(call).filter(|_| ok) else { return };
        match asked {
            Asked::Spawn(mut s) => {
                // "Started claude as mac:3"
                s.number = text.rsplit_once(':').and_then(|(_, n)| n.trim().parse().ok());
                self.starting.push((s, Instant::now()));
            }
            Asked::Send { peer, pane, watch } => {
                self.panes.entry((peer, pane)).or_insert(Followed { watch, parent: None });
            }
        }
    }

    /// A thread's remote sub-agent that was there before (saved): followed again, and told only
    /// what wasn't told yet. `told`: the last news given about it.
    pub fn resume(&mut self, peer: &str, pane: &str, parent: &str, status: AgentStatus, told: Option<&str>) {
        let news = match status {
            AgentStatus::Done => Some("finished"),
            AgentStatus::NeedsInput => Some("needs input"),
            AgentStatus::Error => Some("hit an error"),
            _ => None,
        };
        // News it has (and that wasn't told) is told; else what it is now is the baseline.
        let watch = if news.is_some() && news != told { Watch::started(status) } else { Watch::new(status) };
        self.panes.entry((peer.to_string(), pane.to_string())).or_insert(Followed { watch, parent: Some(parent.to_string()) });
    }

    /// News for `parent`'s chat, once it's free; replaces the sub-agent's older news.
    pub fn hold(&mut self, parent: &str, news: Told) {
        let queue = self.held.entry(parent.to_string()).or_default();
        queue.retain(|t| !(t.peer == news.peer && t.pane == news.pane));
        queue.push(news);
    }

    /// The chats with news waiting.
    pub fn waiting(&self) -> Vec<String> {
        self.held.iter().filter(|(_, q)| !q.is_empty()).map(|(p, _)| p.clone()).collect()
    }

    /// Takes the news waiting for `parent`'s chat.
    pub fn release(&mut self, parent: &str) -> Vec<Told> {
        self.held.remove(parent).unwrap_or_default()
    }

    pub fn follows(&self, peer: &str, pane: &str) -> bool {
        self.panes.contains_key(&(peer.to_string(), pane.to_string()))
    }

    /// One tick: what to tell the conductor and the threads. `machine` names a peer.
    pub fn tick(&mut self, mirrors: &HashMap<String, Mirror>, tasks: &[HomeTask], machine: impl Fn(&str) -> String) -> Tick {
        self.asked.retain(|_, (_, at)| at.elapsed() < PATIENCE);
        let panes = &mut self.panes;
        let mut started = Vec::new();
        self.starting.retain(|(s, at)| {
            let Some(mirror) = mirrors.get(&s.peer).filter(|m| m.loaded) else { return at.elapsed() < PATIENCE };
            let Some(id) = s.find(mirror) else { return at.elapsed() < PATIENCE };
            let status = mirror.panes.iter().find(|p| p.id == id).map_or(AgentStatus::Idle, |p| p.status);
            if let Some(parent) = &s.parent {
                started.push(Started { parent: parent.clone(), peer: s.peer.clone(), pane: id.clone() });
            }
            panes.entry((s.peer.clone(), id)).or_insert_with(|| Followed { watch: Watch::started(status), parent: s.parent.clone() });
            false
        });
        let mut told = Vec::new();
        panes.retain(|(peer, id), Followed { watch, parent }| {
            // Nothing heard from the machine (yet): wait.
            let Some(mirror) = mirrors.get(peer).filter(|m| m.loaded) else { return true };
            let Some(pane) = mirror.panes.iter().find(|p| p.id == *id) else { return false };
            // A remote task's orchestrator: its task reports it already.
            let orchestrates = |t: &HomeTask| {
                t.mode == TaskMode::Remote && t.stage.open() && t.machine.as_ref() == Some(peer) && t.orchestrated_by(pane)
            };
            if parent.is_none() && tasks.iter().any(orchestrates) {
                return false;
            }
            let Some(what) = watch.tick(pane.status) else { return true };
            let name = machine(peer);
            let place = match mirror.ordered().iter().position(|p| p.id == *id) {
                Some(i) => format!("{name}:{}", i + 1),
                None => format!("An archived pane on {name}"),
            };
            let agent = mirror.providers.iter().find(|p| p.0 == pane.provider).map_or(pane.provider.as_str(), |p| p.1.as_str());
            let message = match what {
                "finished" => pane.reply.as_ref().or(pane.message.as_ref()),
                "needs input" => pane.request_text.as_ref().or(pane.message.as_ref()),
                _ => pane.message.as_ref(),
            };
            let text = pane_event(None, &place, agent, pane.branch.as_deref(), what, message.map(String::as_str));
            told.push(Told { parent: parent.clone(), peer: peer.clone(), pane: id.clone(), what, text });
            true
        });
        Tick { told, started }
    }
}

impl Root {
    pub(super) fn tick_follows(&mut self, cx: &mut Context<Self>) {
        self.resume_remote_subs(cx);
        let name = |peer: &str| crate::connect::peer_name(peer).unwrap_or_else(|| "the other machine".into());
        let tick = self.home.follows.tick(&self.connect.mirrors, &self.home.tasks, name);
        for started in tick.started {
            self.adopt_remote_sub(started, cx);
        }
        let mut conductor = Vec::new();
        for news in tick.told {
            match news.parent.clone() {
                None => conductor.push(news.text),
                Some(parent) => self.home.follows.hold(&parent, news),
            }
        }
        if !conductor.is_empty() {
            self.queue_for(crate::voice::CONDUCTOR, conductor.join("\n"), cx);
        }
        self.deliver_remote_news(cx);
    }

    /// A pane a thread started on another machine shows up: it's that thread's sub-agent, a
    /// hidden stub pane listed in its task (a thread with no task shows it as a thread of its own).
    fn adopt_remote_sub(&mut self, started: Started, cx: &mut Context<Self>) {
        let Started { parent, peer, pane } = started;
        let task = match crate::voice::home_pane(&parent) {
            Some(crate::voice::HomePane::Task(t)) => Some(t.to_string()),
            Some(crate::voice::HomePane::Conductor) => None,
            None => super::home_nav::owning_task(&self.home.tasks, &parent, None).map(str::to_string),
        };
        let Some(stub) = self.remote_tile_for(&peer, &pane, Some(&parent), task.is_some(), true, cx) else { return };
        // A tile of it that was open already learns whose it is.
        self.update_state(cx, |s| {
            if let Some(r) = s.pane_mut(&stub).and_then(|p| p.remote.as_mut()) {
                r.parent.get_or_insert(parent);
            }
        });
        if let Some(t) = task.and_then(|id| self.task_mut(&id)).filter(|t| !t.panes.contains(&stub)) {
            t.panes.push(stub);
            self.save_home(cx);
        }
        cx.notify();
    }

    /// Sub-agents saved with a thread (after a restart) are followed again, told only what wasn't.
    fn resume_remote_subs(&mut self, cx: &mut Context<Self>) {
        let subs: Vec<(String, crate::model::RemoteRef)> =
            self.state.read(cx).all_panes().filter_map(|p| p.remote.clone().filter(|r| r.parent.is_some()).map(|r| (p.id.clone(), r))).collect();
        for (id, r) in subs {
            let Some(parent) = r.parent.as_deref() else { continue };
            let Some(pane) = self.connect.mirrors.get(&r.peer).filter(|m| m.loaded).and_then(|m| m.panes.iter().find(|p| p.id == r.pane)) else { continue };
            let status = pane.status;
            if r.told.is_some() && status == AgentStatus::Working {
                self.update_state(cx, |s| {
                    if let Some(r) = s.pane_mut(&id).and_then(|p| p.remote.as_mut()) {
                        r.told = None;
                    }
                });
            }
            if !self.home.follows.follows(&r.peer, &r.pane) {
                self.home.follows.resume(&r.peer, &r.pane, parent, status, r.told.as_deref());
            }
        }
    }

    /// Hands each thread's chat the news of its remote sub-agents once it's free: no turn
    /// running, nothing waiting on the user.
    fn deliver_remote_news(&mut self, cx: &mut Context<Self>) {
        for parent in self.home.follows.waiting() {
            let orchestrator = crate::voice::home_pane(&parent);
            let free = match orchestrator {
                // The conductor's news never waits here; a task's chat needs its fork running.
                Some(crate::voice::HomePane::Task(t)) if self.task(t).is_none() => None,
                Some(_) => Some(self.home_model(&parent).is_some()),
                None => self.pane_free(&parent, cx),
            };
            let Some(free) = free else {
                self.home.follows.release(&parent);
                continue;
            };
            if !free {
                continue;
            }
            let news = self.home.follows.release(&parent);
            let text = news.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("\n");
            if orchestrator.is_some() {
                self.queue_for(&parent, text, cx);
            } else if self.send_text(&parent, &text, true, cx).is_err() {
                // It didn't take it: tried again next tick.
                for n in news {
                    self.home.follows.hold(&parent, n);
                }
                continue;
            }
            self.update_state(cx, |s| {
                for n in &news {
                    let stub = s.all_panes().find(|p| p.remote.as_ref().is_some_and(|r| r.peer == n.peer && r.pane == n.pane)).map(|p| p.id.clone());
                    if let Some(r) = stub.and_then(|id| s.pane_mut(&id)).and_then(|p| p.remote.as_mut()) {
                        r.told = Some(n.what.to_string());
                    }
                }
            });
        }
    }

    /// Whether a thread's chat can take a message now; None: the thread is gone.
    fn pane_free(&self, id: &str, cx: &App) -> Option<bool> {
        let pane = self.state.read(cx).pane(id)?;
        if pane.archived {
            return None;
        }
        Some(match self.code_models.get(id) {
            Some(m) => {
                let st = &m.read(cx).state;
                !st.busy && st.approvals.is_empty()
            }
            None if self.is_code_pane(pane, cx) => true,
            None => !matches!(pane.status, AgentStatus::Working | AgentStatus::NeedsInput),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentStatus, Follows, HomeTask, Mirror, RemotePane, TaskMode, Told};
    use std::collections::HashMap;

    fn pane(id: &str, provider: &str, status: AgentStatus) -> RemotePane {
        RemotePane { id: id.into(), title: "web".into(), workspace: "web".into(), workspace_id: "w".into(), archived: false, cwd: String::new(), provider: provider.into(), status, message: None, request_kind: None, request_text: None, reply: None, branch: None, local_only: false, head: None }
    }

    fn mirrors(panes: Vec<RemotePane>) -> HashMap<String, Mirror> {
        let mirror = Mirror { panes, workspaces: vec![("w".into(), "web".into())], providers: vec![("winfer".into(), "WinferCode".into())], loaded: true, ..Default::default() };
        HashMap::from([("peer".to_string(), mirror)])
    }

    fn ticks(f: &mut Follows, m: &HashMap<String, Mirror>, tasks: &[HomeTask]) -> Vec<String> {
        (0..4).flat_map(|_| f.tick(m, tasks, |_| "mac".into()).told).map(|t| t.text).collect()
    }

    fn told(f: &mut Follows, m: &HashMap<String, Mirror>) -> Vec<Told> {
        (0..4).flat_map(|_| f.tick(m, &[], |_| "mac".into()).told).collect()
    }

    #[test]
    fn a_started_pane_reports_once_it_finishes() {
        let mut f = Follows::default();
        let old = mirrors(vec![pane("p1", "winfer", AgentStatus::Idle)]);
        f.spawning("c", "peer", "winfer", old.get("peer"), None);
        f.answered("c", true, "Started winfer as mac:2");
        // Not in the mirror yet.
        assert!(ticks(&mut f, &old, &[]).is_empty());
        let working = mirrors(vec![pane("p1", "winfer", AgentStatus::Idle), pane("p2", "winfer", AgentStatus::Working)]);
        assert!(ticks(&mut f, &working, &[]).is_empty());
        // A pane before it closed: it's followed by id, and named by its number now.
        let mut done = pane("p2", "winfer", AgentStatus::Done);
        done.reply = Some("Updated the app".into());
        assert_eq!(ticks(&mut f, &mirrors(vec![done]), &[]), ["[winfer] mac:1 (WinferCode) finished: Updated the app."]);
    }

    #[test]
    fn a_pane_already_done_when_first_seen_still_reports() {
        let mut f = Follows::default();
        f.spawning("c", "peer", "winfer", None, None);
        f.answered("c", true, "Started it (on mac; see list_remote_panes for its address)");
        let m = mirrors(vec![pane("p1", "winfer", AgentStatus::Done)]);
        assert_eq!(ticks(&mut f, &m, &[]), ["[winfer] mac:1 (WinferCode) finished."]);
    }

    #[test]
    fn a_messaged_pane_reports_questions_and_errors_and_goes_with_its_pane() {
        let mut f = Follows::default();
        f.sending("c", "peer", &pane("p1", "claude", AgentStatus::Done));
        f.answered("c", true, "Sent.");
        assert!(ticks(&mut f, &mirrors(vec![pane("p1", "claude", AgentStatus::Done)]), &[]).is_empty());
        let mut asks = pane("p1", "claude", AgentStatus::NeedsInput);
        asks.request_text = Some("Run apt upgrade?".into());
        assert_eq!(ticks(&mut f, &mirrors(vec![asks]), &[]), ["[winfer] mac:1 (claude) needs input: Run apt upgrade?"]);
        assert_eq!(ticks(&mut f, &mirrors(vec![pane("p1", "claude", AgentStatus::Error)]), &[]), ["[winfer] mac:1 (claude) hit an error."]);
        // An unheard-from machine keeps the watch; a closed pane drops it.
        ticks(&mut f, &HashMap::new(), &[]);
        assert_eq!(f.panes.len(), 1);
        ticks(&mut f, &mirrors(Vec::new()), &[]);
        assert!(f.panes.is_empty());
    }

    #[test]
    fn failed_calls_and_task_orchestrators_are_not_followed() {
        let mut f = Follows::default();
        f.sending("c", "peer", &pane("p1", "winfer", AgentStatus::Working));
        f.answered("c", false, "No such pane.");
        assert!(f.panes.is_empty());
        f.sending("d", "peer", &pane("p1", "winfer", AgentStatus::Working));
        f.answered("d", true, "Sent.");
        let task = HomeTask { mode: TaskMode::Remote, machine: Some("peer".into()), remote_pane: Some("p1".into()), ..Default::default() };
        assert!(ticks(&mut f, &mirrors(vec![pane("p1", "winfer", AgentStatus::Done)]), &[task]).is_empty());
        assert!(f.panes.is_empty());
    }

    #[test]
    fn a_threads_agent_is_adopted_once_it_shows_up_and_reports_to_that_thread() {
        let mut f = Follows::default();
        let old = mirrors(vec![pane("p1", "winfer", AgentStatus::Idle)]);
        f.spawning("c", "peer", "winfer", old.get("peer"), Some("chat-1"));
        f.answered("c", true, "Started winfer as mac:2");
        assert!(f.tick(&old, &[], |_| "mac".into()).started.is_empty());
        let working = mirrors(vec![pane("p1", "winfer", AgentStatus::Idle), pane("p2", "winfer", AgentStatus::Working)]);
        let tick = f.tick(&working, &[], |_| "mac".into());
        assert_eq!(tick.started.len(), 1);
        assert_eq!((tick.started[0].parent.as_str(), tick.started[0].pane.as_str()), ("chat-1", "p2"));
        // Adopted once only.
        assert!(f.tick(&working, &[], |_| "mac".into()).started.is_empty());
        let mut done = pane("p2", "winfer", AgentStatus::Done);
        done.reply = Some("All green".into());
        let news = told(&mut f, &mirrors(vec![done]));
        assert_eq!(news.len(), 1);
        assert_eq!((news[0].parent.as_deref(), news[0].what), (Some("chat-1"), "finished"));
        assert!(news[0].text.ends_with("finished: All green."));
    }

    #[test]
    fn a_threads_agent_is_told_even_if_a_task_lists_it_as_orchestrator() {
        let mut f = Follows::default();
        f.resume("peer", "p1", "chat-1", AgentStatus::Working, None);
        let task = HomeTask { mode: TaskMode::Remote, machine: Some("peer".into()), remote_pane: Some("p1".into()), ..Default::default() };
        let m = mirrors(vec![pane("p1", "winfer", AgentStatus::Done)]);
        let news: Vec<Told> = (0..4).flat_map(|_| f.tick(&m, std::slice::from_ref(&task), |_| "mac".into()).told).collect();
        assert_eq!(news.len(), 1);
    }

    #[test]
    fn a_resumed_sub_agent_is_told_what_wasnt_told_yet_and_nothing_twice() {
        let done = mirrors(vec![pane("p1", "winfer", AgentStatus::Done)]);
        // Finished while winfer was closed, never told: told now.
        let mut f = Follows::default();
        f.resume("peer", "p1", "chat-1", AgentStatus::Done, None);
        assert_eq!(told(&mut f, &done).len(), 1);
        // Told before the restart: not again.
        let mut f = Follows::default();
        f.resume("peer", "p1", "chat-1", AgentStatus::Done, Some("finished"));
        assert!(told(&mut f, &done).is_empty());
        // Told it finished, now it asks something: that is news.
        let mut f = Follows::default();
        f.resume("peer", "p1", "chat-1", AgentStatus::NeedsInput, Some("finished"));
        assert_eq!(told(&mut f, &mirrors(vec![pane("p1", "winfer", AgentStatus::NeedsInput)]))[0].what, "needs input");
        // Still working: told when it ends.
        let mut f = Follows::default();
        f.resume("peer", "p1", "chat-1", AgentStatus::Working, None);
        assert!(told(&mut f, &mirrors(vec![pane("p1", "winfer", AgentStatus::Working)])).is_empty());
        assert_eq!(told(&mut f, &done).len(), 1);
    }

    #[test]
    fn an_offline_machine_tells_nothing_and_keeps_the_sub_agent() {
        let mut f = Follows::default();
        f.resume("peer", "p1", "chat-1", AgentStatus::Working, None);
        // No (loaded) mirror: no verdict, but still followed.
        assert!(told(&mut f, &HashMap::new()).is_empty());
        assert!(f.follows("peer", "p1"));
        assert_eq!(told(&mut f, &mirrors(vec![pane("p1", "winfer", AgentStatus::Done)])).len(), 1);
    }

    #[test]
    fn held_news_keeps_the_latest_per_sub_agent() {
        let mut f = Follows::default();
        let news = |pane: &str, what: &'static str, text: &str| Told { parent: Some("chat-1".into()), peer: "peer".into(), pane: pane.into(), what, text: text.into() };
        f.hold("chat-1", news("p1", "needs input", "asks"));
        f.hold("chat-1", news("p2", "finished", "two"));
        f.hold("chat-1", news("p1", "finished", "one"));
        assert_eq!(f.waiting(), ["chat-1"]);
        let got: Vec<String> = f.release("chat-1").into_iter().map(|t| t.text).collect();
        assert_eq!(got, ["two", "one"]);
        assert!(f.waiting().is_empty());
    }
}
