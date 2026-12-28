//! The threads of a machine as it tells its paired machines (Winfer Connect, `threads`). Each
//! machine decides on its own threads alone: what belongs together, which are ready, working,
//! settled or archived. The others show that list as it is, so every machine counts the same.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{AgentStatus, AppState, Pane};
use crate::settle::{Candidate, Marks, Settled, pane_key};

/// Where a live or settled thread is listed. Archived ones are out of all three.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Bucket {
    Ready,
    #[default]
    Working,
    Settled,
}

/// A thread of the machine that sent it. Pane ids are that machine's own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SharedThread {
    /// Its key there, `task:‹id›` or `pane:‹id›` (see `settle`).
    pub key: String,
    pub title: String,
    /// The pane of its main chat; None when there's none to open anymore.
    pub main: Option<String>,
    /// Its other panes there (sub-threads).
    pub panes: Vec<String>,
    /// Its agents on other machines: (machine id, pane there). They're no threads of their own.
    pub away: Vec<(String, String)>,
    pub bucket: Bucket,
    /// Settled by the user or by itself; None for one that is done (merged, cancelled) or live.
    pub settled: Option<Settled>,
    pub archived: bool,
    /// Its Home task's stage there (`merged`, `running`, …); None for a plain session.
    pub stage: Option<String>,
    /// `needs-you`, `working`, `ready`, `failed` or `idle`.
    pub status: String,
    pub provider: String,
    pub model: Option<String>,
    pub workspace: String,
    pub workspace_id: String,
    /// When it last changed, in seconds since the epoch (0: not known).
    pub updated: u64,
    /// The server its orchestrator (`main`, which isn't in the pane list) wants to order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<crate::cloud::setup::Setup>,
}

impl SharedThread {
    /// The `threads` of a message: None when the sender doesn't share them (an older winfer).
    pub fn parse_all(v: &Value) -> Option<Vec<SharedThread>> {
        Some(v.as_array()?.iter().filter_map(|t| serde_json::from_value::<SharedThread>(t.clone()).ok()).filter(|t| !t.key.is_empty()).collect())
    }
}

/// The topmost agent `pane` was started by (itself when none is there).
fn root_of<'a>(s: &'a AppState, pane: &'a Pane) -> &'a Pane {
    let mut at = pane;
    // A handful of levels; the bound only guards against a loop in saved data.
    for _ in 0..16 {
        match at.parent_pane.as_deref().filter(|p| *p != at.id).and_then(|p| s.pane(p)).filter(|p| p.provider != "shell") {
            Some(up) => at = up,
            None => break,
        }
    }
    at
}

fn pane_status(panes: &[&Pane]) -> &'static str {
    let any = |st| panes.iter().any(|p| p.status == st);
    if any(AgentStatus::NeedsInput) {
        "needs-you"
    } else if any(AgentStatus::Working) {
        "working"
    } else {
        match panes.first().map(|p| p.status) {
            Some(AgentStatus::Error) => "failed",
            Some(AgentStatus::Done) => "ready",
            _ => "idle",
        }
    }
}

/// The threads of a machine without Home tasks (a server): its top-level agents, each with the
/// agents it started. Terminals are panes, not threads.
pub fn pane_threads(s: &AppState) -> Vec<SharedThread> {
    let agents: Vec<(&str, &Pane)> = s.workspaces.iter().flat_map(|w| w.ordered_panes().into_iter().map(|p| (w.name.as_str(), p))).filter(|(_, p)| p.remote.is_none() && p.provider != "shell").collect();
    agents
        .iter()
        .filter(|(_, p)| root_of(s, p).id == p.id)
        .map(|(ws, main)| {
            let subs: Vec<&Pane> = agents.iter().map(|(_, p)| *p).filter(|p| p.id != main.id && root_of(s, p).id == main.id).collect();
            let all: Vec<&Pane> = std::iter::once(*main).chain(subs.iter().copied()).collect();
            let status = pane_status(&all);
            let key = pane_key(&main.id);
            let settled = s.thread_marks.settled(&key).filter(|_| !matches!(status, "needs-you" | "working"));
            SharedThread {
                title: s.pane_label(main),
                main: Some(main.id.clone()),
                panes: subs.iter().map(|p| p.id.clone()).collect(),
                bucket: match (settled, status) {
                    (Some(_), _) => Bucket::Settled,
                    (None, "ready") => Bucket::Ready,
                    _ => Bucket::Working,
                },
                settled,
                archived: main.archived,
                status: status.into(),
                provider: main.provider.clone(),
                model: main.current_model.clone().or_else(|| main.model.clone()),
                workspace: ws.to_string(),
                workspace_id: main.workspace_id.clone(),
                key,
                ..Default::default()
            }
        })
        .collect()
}

/// What the settling check needs to know of `threads` (nothing is viewed on a server).
pub fn candidates(threads: &[SharedThread]) -> Vec<Candidate> {
    threads.iter().map(|t| Candidate { key: t.key.clone(), exempt: t.archived, active: is_active(t), viewed: false }).collect()
}

fn is_active(t: &SharedThread) -> bool {
    matches!(t.status.as_str(), "needs-you" | "working")
}

/// Threads at work are being touched, and no longer settled.
pub fn touch_active(marks: &mut Marks, threads: &[SharedThread], now: u64) {
    for t in threads.iter().filter(|t| is_active(t)) {
        if marks.stale(&t.key, now) {
            marks.touch(&t.key, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AddPane;

    fn add(s: &mut AppState, provider: &str, parent: Option<&str>, status: AgentStatus) -> String {
        let ws = s.workspaces[0].id.clone();
        let id = s.add_pane(provider, AddPane { workspace_id: Some(ws), ..Default::default() });
        let p = s.pane_mut(&id).unwrap();
        p.status = status;
        p.parent_pane = parent.map(str::to_string);
        id
    }

    fn state() -> AppState {
        let mut s = AppState::default();
        if s.workspaces.is_empty() {
            s.remote_workspace("x", "w", "web");
            s.workspaces[0].remote = None;
        }
        s
    }

    #[test]
    fn a_servers_agents_are_threads_with_the_ones_they_started() {
        let mut s = state();
        let main = add(&mut s, "claude", None, AgentStatus::Done);
        let sub = add(&mut s, "codex", Some(&main), AgentStatus::Idle);
        let below = add(&mut s, "codex", Some(&sub), AgentStatus::Idle);
        add(&mut s, "shell", None, AgentStatus::Idle);
        let list = pane_threads(&s);
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].main.as_ref(), list[0].bucket), (Some(&main), Bucket::Ready));
        assert!(list[0].panes.contains(&sub) && list[0].panes.contains(&below));
        // One of them at work: the thread works.
        s.pane_mut(&below).unwrap().status = AgentStatus::Working;
        assert_eq!(pane_threads(&s)[0].bucket, Bucket::Working);
    }

    #[test]
    fn settling_is_the_servers_and_work_ends_it() {
        let mut s = state();
        let main = add(&mut s, "claude", None, AgentStatus::Done);
        s.thread_marks.settle(&pane_key(&main), 5, false);
        let list = pane_threads(&s);
        assert_eq!((list[0].bucket, list[0].settled), (Bucket::Settled, Some(Settled { auto: false })));
        s.pane_mut(&main).unwrap().status = AgentStatus::Working;
        let list = pane_threads(&s);
        assert_eq!((list[0].bucket, list[0].settled), (Bucket::Working, None));
        touch_active(&mut s.thread_marks, &list, 10);
        s.pane_mut(&main).unwrap().status = AgentStatus::Done;
        assert_eq!(pane_threads(&s)[0].bucket, Bucket::Ready, "its mark is gone, not just hidden");
    }

    #[test]
    fn the_list_round_trips_and_an_older_machine_has_none() {
        let t = SharedThread { key: "task:a".into(), away: vec![("m".into(), "p".into())], bucket: Bucket::Settled, stage: Some("merged".into()), ..Default::default() };
        let v = serde_json::json!({ "threads": [t, {"title": "no key"}] });
        assert_eq!(SharedThread::parse_all(&v["threads"]), Some(vec![t]));
        assert_eq!(SharedThread::parse_all(&v["nothing"]), None);
    }
}
