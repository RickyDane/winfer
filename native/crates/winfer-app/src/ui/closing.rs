//! Threads and panes of a paired machine that were closed here while it was offline. They go from
//! this machine at once and stay away; their machine is asked to close them once it's back, also
//! after a restart here (kept as `home.closing`).

use super::connect_ui::{RemotePane, pane_close_payload};
use super::home::{HomeTask, TaskMode};
use super::thread_sync::CLOSING;
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Instant;
use winfer_core::thread_share::SharedThread;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Closing {
    pub peer: String,
    /// The thread's key there; None: only `pane` closes.
    pub key: Option<String>,
    /// The pane there, or the thread's main one; None when its agents stay.
    pub pane: Option<String>,
    pub keep_agents: bool,
    /// When its machine was asked, on the link that's up now.
    #[serde(skip)]
    sent: Option<Instant>,
}

impl Closing {
    fn is(&self, t: &SharedThread) -> bool {
        self.key.as_ref() == Some(&t.key) || (self.pane.is_some() && self.pane == t.main)
    }

    /// What to ask its machine, which has these threads (None: an older winfer) and panes; None
    /// when it's gone there.
    fn request(&self, threads: Option<&[SharedThread]>, panes: &[RemotePane]) -> Option<Value> {
        if let (Some(key), Some(threads)) = (&self.key, threads) {
            let t = threads.iter().find(|t| t.key == *key).or_else(|| threads.iter().find(|t| self.is(t)))?;
            return Some(json!({"t": "thread.close", "key": t.key, "keepAgents": self.keep_agents, "removeWorktree": false}));
        }
        let pane = self.pane.as_ref()?;
        panes.iter().any(|p| p.id == *pane).then(|| pane_close_payload(pane, false))
    }
}

/// Whether `t` of `peer` was closed here and its machine hasn't done it yet.
pub fn hides_thread(closing: &[Closing], peer: &str, t: &SharedThread) -> bool {
    closing.iter().any(|c| c.peer == peer && c.is(t))
}

/// The same for a pane there.
pub fn hides_pane(closing: &[Closing], peer: &str, pane: &str) -> bool {
    closing.iter().any(|c| c.peer == peer && c.pane.as_deref() == Some(pane))
}

/// What to ask `peer` now that it told its threads and panes. Forgets what's gone there, and what
/// it was asked for a while ago but still has: that shows again.
fn next_requests(closing: &mut Vec<Closing>, peer: &str, threads: Option<&[SharedThread]>, panes: &[RemotePane]) -> Vec<Value> {
    let mut ask = Vec::new();
    closing.retain_mut(|c| {
        if c.peer != peer {
            return true;
        }
        let Some(msg) = c.request(threads, panes) else { return false };
        match c.sent {
            Some(at) => at.elapsed() < CLOSING,
            None => {
                c.sent = Some(Instant::now());
                ask.push(msg);
                true
            }
        }
    });
    ask
}

fn is_up(peer: &str) -> bool {
    crate::connect::get().is_some_and(|c| c.is_up(peer))
}

impl Root {
    /// Remembers to close it on `peer`; false when that machine isn't paired anymore.
    fn close_later(&mut self, closing: Closing) -> bool {
        if crate::connect::get().is_some() && crate::connect::peer_name(&closing.peer).is_none() {
            return false;
        }
        if !self.home.closing.contains(&closing) {
            self.home.closing.push(closing);
        }
        true
    }

    fn toast_close_later(&mut self, peer: &str, cx: &mut Context<Self>) {
        let name = crate::connect::peer_name(peer).unwrap_or_else(|| "The other machine".into());
        self.toast(format!("{name} is offline: closed here, and there once it's back. Worktrees there stay."), cx);
    }

    /// Closes the tiles here of panes on other machines. Only the tiles: whether a pane shows again
    /// is up to its machine's list and `home.closing`.
    fn drop_tiles(&mut self, tiles: Vec<Pane>, cx: &mut Context<Self>) {
        for p in tiles {
            self.close_pane(&p.id, cx);
            if let Some(r) = p.remote {
                self.connect.dismissed.remove(&(r.peer, r.pane));
            }
        }
    }

    /// Closes the copied thread `id` (`key` on `peer`) while its machine is offline. Its agents on
    /// this machine close now, with their worktrees when `remove_worktrees`; worktrees on its own
    /// machine stay, as they may have new work by the time it's back.
    pub(super) fn close_copy_offline(&mut self, id: &str, peer: &str, key: String, keep_agents: bool, remove_worktrees: bool, cx: &mut Context<Self>) {
        let Some(task) = self.task(id).cloned() else { return };
        let pane = task.remote_pane.clone().filter(|_| !keep_agents);
        let paired = self.close_later(Closing { peer: peer.to_string(), key: Some(key), pane, keep_agents, sent: None });
        // The main chat's tile isn't among the thread's panes.
        let main = |p: &Pane| p.remote.as_ref().is_some_and(|r| r.peer == peer && task.remote_pane.as_ref() == Some(&r.pane));
        let (away, here): (Vec<Pane>, Vec<Pane>) = self.state.read(cx).all_panes().filter(|p| task.panes.contains(&p.id) || main(p)).cloned().partition(|p| p.remote.is_some());
        self.drop_tiles(away, cx);
        if !keep_agents {
            let (trees, plain): (Vec<Pane>, Vec<Pane>) = here.into_iter().partition(|p| remove_worktrees && p.worktree.is_some());
            for p in plain {
                self.close_pane(&p.id, cx);
            }
            self.discard_all(trees, cx).detach();
        }
        self.drop_thread(id);
        self.save_home(cx);
        self.reconcile_orphan_headless(cx);
        if paired {
            self.toast_close_later(peer, cx);
        }
        cx.notify();
    }

    /// Closes a pane on an offline machine: its tile here goes now, with the thread it's the main
    /// chat of.
    pub(super) fn close_pane_offline(&mut self, peer: &str, pane: &str, cx: &mut Context<Self>) {
        self.load_home(cx);
        let paired = self.close_pane_later(peer, pane);
        let tiles: Vec<Pane> = self.state.read(cx).all_panes().filter(|p| p.remote.as_ref().is_some_and(|r| r.peer == peer && r.pane == pane)).cloned().collect();
        self.drop_tiles(tiles, cx);
        let its = |t: &&HomeTask| t.mode == TaskMode::Remote && !t.managed() && t.machine.as_deref() == Some(peer) && t.remote_pane.as_deref() == Some(pane);
        if let Some(task) = self.home.tasks.iter().find(its).cloned() {
            let rest: Vec<Pane> = {
                let s = self.state.read(cx);
                task.panes.iter().filter_map(|p| s.pane(p)).filter(|p| p.remote.is_some()).cloned().collect()
            };
            self.drop_tiles(rest, cx);
            self.drop_thread(&task.id);
        }
        self.save_home(cx);
        self.reconcile_orphan_headless(cx);
        if paired {
            self.toast_close_later(peer, cx);
        }
        cx.notify();
    }

    /// Only remembers to close a pane on `peer`, whose tile the caller closes.
    pub(super) fn close_pane_later(&mut self, peer: &str, pane: &str) -> bool {
        self.close_later(Closing { peer: peer.to_string(), pane: Some(pane.to_string()), ..Default::default() })
    }

    /// Takes a thread off the list here.
    fn drop_thread(&mut self, id: &str) {
        if self.home.thread.as_deref() == Some(id) {
            self.home.thread = None;
        }
        self.home.remote_watch.remove(id);
        self.home.tasks.retain(|t| t.id != id);
    }

    /// A new link to `peer`: what the last one was asked may never have arrived.
    pub(super) fn closings_link_up(&mut self, peer: &str) {
        for c in self.home.closing.iter_mut().filter(|c| c.peer == peer) {
            c.sent = None;
        }
    }

    /// `peer` just told its threads or panes: asks it to close what was closed here meanwhile.
    pub(super) fn send_closings(&mut self, peer: &str, cx: &mut Context<Self>) {
        self.load_home(cx);
        if !is_up(peer) || !self.home.closing.iter().any(|c| c.peer == peer) {
            return;
        }
        let Some(mirror) = self.connect.mirrors.get(peer).filter(|m| m.loaded && !m.waits_for_threads) else { return };
        let before = self.home.closing.len();
        let ask = next_requests(&mut self.home.closing, peer, mirror.threads.as_deref(), &mirror.panes);
        if self.home.closing.len() != before {
            self.save_home(cx);
        }
        if ask.is_empty() {
            return;
        }
        let name = crate::connect::peer_name(peer).unwrap_or_else(|| "the other machine".into());
        for msg in ask {
            self.connect_request(peer, msg, Some(format!("Couldn't close it on {name}")));
        }
        // Its list then says whether they're gone; what isn't shows again.
        let peer = peer.to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CLOSING + Duration::from_secs(1)).await;
            let _ = this.update(cx, |this, _| {
                if is_up(&peer) {
                    this.connect_request(&peer, json!({"t": "panes.get"}), None);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{CLOSING, Closing, RemotePane, SharedThread, hides_pane, hides_thread, next_requests};
    use serde_json::json;
    use std::time::Instant;

    fn thread(key: &str, main: &str) -> SharedThread {
        SharedThread { key: key.into(), main: Some(main.into()), ..Default::default() }
    }

    fn pane(id: &str) -> RemotePane {
        RemotePane { id: id.into(), ..Default::default() }
    }

    fn closed(key: Option<&str>, pane: Option<&str>) -> Closing {
        Closing { peer: "a".into(), key: key.map(Into::into), pane: pane.map(Into::into), keep_agents: pane.is_none(), sent: None }
    }

    #[test]
    fn a_thread_closed_offline_is_asked_for_once_and_forgotten_when_gone() {
        let threads = [thread("task:x", "p1"), thread("pane:p3", "p3")];
        let mut closing = vec![closed(Some("task:x"), Some("p1"))];
        assert!(hides_thread(&closing, "a", &threads[0]));
        assert!(!hides_thread(&closing, "a", &threads[1]));
        assert!(!hides_thread(&closing, "b", &threads[0]), "another machine's");
        // Another machine's list changes nothing.
        assert!(next_requests(&mut closing, "b", Some(&[]), &[]).is_empty());
        assert_eq!(closing.len(), 1);
        let ask = next_requests(&mut closing, "a", Some(&threads), &[]);
        assert_eq!(ask, [json!({"t": "thread.close", "key": "task:x", "keepAgents": false, "removeWorktree": false})]);
        // Asked, not done yet: stays away, isn't asked again.
        assert!(next_requests(&mut closing, "a", Some(&threads), &[]).is_empty());
        assert!(hides_thread(&closing, "a", &threads[0]));
        assert!(next_requests(&mut closing, "a", Some(&threads[1..]), &[]).is_empty());
        assert!(closing.is_empty());
    }

    #[test]
    fn a_thread_its_machine_doesnt_close_shows_again() {
        let Some(long_ago) = Instant::now().checked_sub(CLOSING) else { return };
        let mut closing = vec![Closing { sent: Some(long_ago), ..closed(Some("task:x"), Some("p1")) }];
        assert!(next_requests(&mut closing, "a", Some(&[thread("task:x", "p1")]), &[]).is_empty());
        assert!(closing.is_empty());
    }

    #[test]
    fn a_thread_is_found_by_its_main_pane_unless_its_agents_stay() {
        // It became a task there meanwhile.
        let threads = [thread("task:new", "p1")];
        let ask = next_requests(&mut vec![closed(Some("pane:p1"), Some("p1"))], "a", Some(&threads), &[]);
        assert_eq!(ask[0]["key"], "task:new");
        let mut kept = vec![closed(Some("task:x"), None)];
        assert!(!hides_thread(&kept, "a", &thread("pane:p1", "p1")), "its agent is a thread of its own now");
        assert_eq!(next_requests(&mut kept, "a", Some(&[thread("task:x", "p1")]), &[])[0]["keepAgents"], true);
    }

    #[test]
    fn a_pane_closed_offline_closes_there_if_it_still_runs() {
        let mut closing = vec![closed(None, Some("p1")), closed(None, Some("p2"))];
        assert!(hides_pane(&closing, "a", "p1") && !hides_pane(&closing, "a", "p3"));
        let ask = next_requests(&mut closing, "a", Some(&[]), &[pane("p1")]);
        assert_eq!(ask, [json!({"t": "pane.close", "paneId": "p1", "removeWorktree": false})]);
        assert_eq!(closing.len(), 1, "p2 was gone already");
    }

    #[test]
    fn what_was_asked_is_asked_again_after_a_restart() {
        let asked = Closing { sent: Some(Instant::now()), ..closed(Some("task:x"), Some("p1")) };
        let read: Closing = serde_json::from_value(serde_json::to_value(&asked).unwrap()).unwrap();
        assert_eq!(read, closed(Some("task:x"), Some("p1")));
    }
}
