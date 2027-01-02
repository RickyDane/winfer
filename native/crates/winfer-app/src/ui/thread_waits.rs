//! Threads an agent waits for: the ones it started with `start_thread` or `spawn_agent` and whose
//! result it needs (`wait`). winfer watches them for it and sends their final reply into its chat
//! once it's free, so it neither polls nor has to be asked to check on them.
//!
//! Agents on paired machines are followed by `home_follow.rs`, a Home orchestrator's own ones by
//! `home.rs`; this is for every other agent on this machine. The waits are kept in `home.waits`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::home::{Activity, Watch, address, pane_event};
use super::*;
use crate::code::home_event::HomeEvent;
use crate::code::state::Item;

/// Ticks (seconds) after winfer starts within which a thread that was working has to go on by
/// itself; after that its turn counts as cut off.
const RESUME_TICKS: u32 = 30;

/// How long an agent started to hear its news gets before it's sent.
const BOOT: std::time::Duration = std::time::Duration::from_secs(15);

/// The most of a final reply (characters) handed over.
const MAX_REPLY: usize = 12_000;

/// What a waiting agent is told in the reply of the call that started the thread.
pub(super) const WAITING: &str = "winfer watches it for you: when it finishes or fails, its final reply comes to you as a message. Don't poll, sleep or set up a watcher for it: do what else there is to do, then end your turn and go on when the message arrives.";
/// The same for one it doesn't wait for.
pub(super) const NOT_WAITING: &str = "You won't hear when it finishes (wait: false).";

/// The end of the first prompt of a thread someone waits for.
pub(super) const REPORT_NOTE: &str = "\n\n(The agent that started this thread waits for it: your final reply is sent to it, so end with your complete result there.)";

/// One agent (`owner`, a pane) waiting for another (`pane`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Wait {
    owner: String,
    pane: String,
    title: String,
    /// Not finished yet. A finished one stays listed: a message from its owner waits for it again.
    open: bool,
    /// It stopped on an error, which its owner knows of, and hasn't gone on since.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    failed: bool,
    /// What the owner still has to be told, once it's free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    news: Option<String>,
    #[serde(skip, default = "Live::resumed")]
    live: Live,
}

#[derive(Clone, Debug)]
struct Live {
    watch: Watch,
    /// It was seen working since its owner last asked something of it.
    worked: bool,
    /// Loaded from disk and not seen working since: for how many ticks.
    resumed: Option<u32>,
}

impl Live {
    fn armed(status: AgentStatus) -> Self {
        Self { watch: Watch::armed(status), worked: status == AgentStatus::Working, resumed: None }
    }

    fn resumed() -> Self {
        Self { resumed: Some(0), ..Self::armed(AgentStatus::Idle) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Finished,
    Failed,
    /// winfer was closed while it worked.
    CutOff,
    /// Its pane was closed before it finished.
    Closed,
}

impl Wait {
    fn new(owner: &str, pane: &str, title: &str) -> Self {
        Self { owner: owner.into(), pane: pane.into(), title: title.into(), open: true, failed: false, news: None, live: Live::armed(AgentStatus::Idle) }
    }

    /// Whether its owner still has something to come from it: a result being worked on, or news
    /// on the way.
    fn pending(&self) -> bool {
        self.news.is_some() || (self.open && !self.failed)
    }

    /// One tick with its thread at `status` (None: it's gone).
    fn tick(&mut self, status: Option<AgentStatus>) -> Option<Event> {
        let Some(status) = status else {
            return std::mem::take(&mut self.open).then_some(Event::Closed);
        };
        if status == AgentStatus::Working {
            self.live.worked = true;
            self.live.resumed = None;
            self.failed = false;
            // Untold news of a thread that goes on is out of date.
            self.open |= self.news.take().is_some();
        } else if let Some(ticks) = &mut self.live.resumed
            && self.open
            && status != AgentStatus::NeedsInput
        {
            *ticks += 1;
            if *ticks >= RESUME_TICKS {
                self.live.resumed = None;
                self.open = false;
                return (!self.failed).then_some(Event::CutOff);
            }
        }
        if !self.open {
            return None;
        }
        match self.live.watch.tick(status)? {
            "finished" => {
                self.open = false;
                Some(Event::Finished)
            }
            // It may be retried or told to go on: still waited for.
            "hit an error" => {
                self.failed = true;
                Some(Event::Failed)
            }
            // The user answers it, in its own chat. It may end without going on (they stop it).
            _ => {
                self.live.watch = Watch::armed(status);
                None
            }
        }
    }

    /// Its chat answered between two ticks, too fast to be seen working: this turn's end counts.
    fn answered_unseen(&mut self) {
        if self.open && !self.live.worked && self.live.resumed.is_none() {
            self.live = Live::armed(AgentStatus::Working);
        }
    }

    /// Its owner read its chat itself, with the thread at `status`: nothing left to tell.
    fn was_read(&mut self, status: AgentStatus) {
        if self.news.take().is_none() && self.live.worked && status == AgentStatus::Done {
            self.open = false;
        }
    }

    /// Its owner sent it a message: waited for (again).
    fn asked_again(&mut self, status: AgentStatus) {
        (self.open, self.failed, self.news, self.live) = (true, false, None, Live::armed(status));
    }
}

/// Whether a `spawn_agent` call waits for its agent: unless it says otherwise, when it gave it
/// something to do.
pub(super) fn spawn_waits(a: &Value) -> bool {
    a["wait"].as_bool().unwrap_or(true) && a["prompt"].as_str().is_some_and(|p| !p.trim().is_empty())
}

/// The news of `event` as the waiting agent reads it. `line`: the event itself; `detail`: the
/// final reply; `place`: how `read_pane` and `send_to_pane` address the thread.
fn news(event: Event, line: &str, title: &str, place: &str, detail: Option<&str>) -> String {
    match event {
        Event::Finished => match detail {
            Some(reply) => format!("{line}\nThat's “{title}”, which you were waiting for. Its final reply:\n{}", cut(reply, place)),
            None => format!("{line}\nThat's “{title}”, which you were waiting for. read_pane \"{place}\" shows what it did."),
        },
        Event::Failed => format!("{line}\nThat's “{title}”, which you were waiting for. read_pane \"{place}\" shows more, send_to_pane can have it go on."),
        Event::CutOff => format!("[winfer] winfer was closed while “{title}” ({place}), which you were waiting for, was working: its turn may have been cut off. read_pane \"{place}\" shows how far it got, send_to_pane can have it go on."),
        Event::Closed => format!("[winfer] “{title}”, which you were waiting for, was closed before it finished."),
    }
}

/// A final reply short enough to hand over, and where the rest is.
fn cut(reply: &str, place: &str) -> String {
    if reply.chars().count() <= MAX_REPLY {
        return reply.to_string();
    }
    format!("{}…\n(Cut here: read_pane \"{place}\" with more lines shows all of it.)", reply.chars().take(MAX_REPLY).collect::<String>())
}

/// The message with all of `owner`'s news, and what it still waits for.
fn message(waits: &[Wait], owner: &str) -> Option<String> {
    let mine = || waits.iter().filter(|w| w.owner == owner);
    let told: Vec<&str> = mine().filter_map(|w| w.news.as_deref()).collect();
    if told.is_empty() {
        return None;
    }
    let left: Vec<String> = mine().filter(|w| w.open && w.news.is_none()).map(|w| format!("“{}”", w.title)).collect();
    let left = if left.is_empty() { String::new() } else { format!("\n\n(Still running: {}. You'll hear from them the same way; if you need them first, end your turn.)", left.join(", ")) };
    Some(format!("{}{left}", told.join("\n\n")))
}

/// What the chat did for its last message.
fn last_turn(items: &[Item]) -> &[Item] {
    items.iter().rposition(|i| matches!(i, Item::User { .. })).map_or(&[], |n| &items[n + 1..])
}

/// The error the last turn ended with: a chat's status is "done" then as well.
fn turn_error(items: &[Item]) -> Option<&str> {
    last_turn(items)
        .iter()
        .rev()
        .find_map(|i| match i {
            Item::Notice { text, error: true, .. } => Some(Some(text.trim())),
            Item::Text { text, .. } if !text.trim().is_empty() => Some(None),
            _ => None,
        })
        .flatten()
}

/// The last thing an agent said in the turn that just ended.
fn last_reply(items: &[Item]) -> Option<String> {
    last_turn(items).iter().rev().find_map(|i| match i {
        Item::Text { text, .. } if !text.trim().is_empty() => Some(text.trim().to_string()),
        _ => None,
    })
}

impl Root {
    /// Whether `pane_id` can wait for threads this way: an agent on this machine that isn't one
    /// of Home's orchestrators (they hear of their agents anyway).
    pub(super) fn can_wait(&self, pane_id: &str, cx: &App) -> bool {
        self.state.read(cx).pane(pane_id).is_some_and(|p| p.remote.is_none() && p.provider != "shell")
    }

    /// Whether `owner` waits for a thread: it goes on once that one is done.
    pub(super) fn awaits_thread(&self, owner: &str) -> bool {
        self.home.waits.iter().any(|w| w.owner == owner && w.pending())
    }

    /// `owner` waits for the just started `pane`. The caller saves Home.
    pub(super) fn wait_for_thread(&mut self, owner: &str, pane: &str, title: &str) {
        self.home.waits.push(Wait::new(owner, pane, title));
    }

    /// `owner` read `pane`'s chat itself.
    pub(super) fn thread_was_read(&mut self, owner: &str, pane: &str, status: AgentStatus) {
        if let Some(w) = self.home.waits.iter_mut().find(|w| w.owner == owner && w.pane == pane) {
            w.was_read(status);
        }
    }

    /// `owner` sent `pane` a message: one it waited for before is waited for again.
    pub(super) fn thread_was_asked(&mut self, owner: &str, pane: &str, status: AgentStatus) -> bool {
        let wait = self.home.waits.iter_mut().find(|w| w.owner == owner && w.pane == pane);
        wait.map(|w| w.asked_again(status)).is_some()
    }

    /// Every second: what became of the threads waited for, told to those waiting once they're free.
    pub(super) fn tick_waits(&mut self, cx: &mut Context<Self>) {
        if self.home.waits.is_empty() {
            return;
        }
        let mut waits = std::mem::take(&mut self.home.waits);
        // Agents that wait themselves go on once they hear: not finished yet.
        let waiting: std::collections::HashSet<String> = waits.iter().filter(|w| w.open || w.news.is_some()).map(|w| w.owner.clone()).collect();
        let mut changed = false;
        for w in &mut waits {
            let mut status = self.state.read(cx).pane(&w.pane).map(|p| p.status);
            // One moving to another account goes on there.
            let goes_on = self.moving_off(&w.pane) || (waiting.contains(&w.pane) && matches!(status, Some(AgentStatus::Done | AgentStatus::Idle)));
            if goes_on && status.is_some() && w.live.worked {
                status = Some(AgentStatus::Working);
            }
            let chat = self.code_models.get(&w.pane).map(|m| &m.read(cx).state);
            if chat.is_some_and(|c| !c.busy && !last_turn(&c.items).is_empty()) {
                w.answered_unseen();
            }
            if let Some(mut event) = w.tick(status) {
                if event == Event::Finished && self.unit_activity(&w.pane, cx) == Some(Activity::Failed) {
                    (event, w.open, w.failed) = (Event::Failed, true, true);
                }
                w.news = Some(self.wait_news(w, event, cx));
                // Stopped at a usage limit, not finished.
                if event == Event::Finished && self.quota_stop_of(&w.pane, cx).is_some() {
                    (w.open, w.failed) = (true, true);
                }
                changed = true;
            }
        }
        // Finished ones stay for as long as their thread does.
        let s = self.state.read(cx);
        waits.retain(|w| w.news.is_some() || s.pane(&w.pane).is_some());
        self.home.waits = waits;
        changed |= self.deliver_waits(cx);
        if changed {
            self.save_home(cx);
        }
    }

    fn wait_news(&self, w: &Wait, event: Event, cx: &App) -> String {
        let s = self.state.read(cx);
        let found = s.pane(&w.pane).and_then(|p| Some((p, s.workspaces.iter().find(|ws| ws.id == p.workspace_id)?)));
        let Some((pane, ws)) = found else { return news(Event::Closed, "", &w.title, "", None) };
        let place = address(ws, &pane.id);
        if matches!(event, Event::Finished | Event::Failed)
            && let Some(stop) = self.quota_stop_of(&pane.id, cx)
        {
            return news(Event::Failed, &HomeEvent::quota(None, &place, &stop).raw, &w.title, &place, None);
        }
        let failed = event == Event::Failed;
        let chat = self.code_models.get(&pane.id).map(|m| &m.read(cx).state);
        let error = chat.and_then(|c| turn_error(&c.items).or(c.exited.as_deref())).or_else(|| s.status_messages.get(&pane.id).map(String::as_str));
        let line = pane_event(
            None,
            &place,
            &s.provider_name(&pane.provider),
            pane.worktree.as_ref().map(|t| t.branch.as_str()),
            if failed { "hit an error" } else { "finished" },
            error.filter(|_| failed),
        );
        let reply = match chat {
            Some(c) => last_reply(&c.items),
            None => s.replies.get(&pane.id).map(|r| r.trim().to_string()).filter(|r| !r.is_empty()),
        };
        news(event, &line, &w.title, &place, reply.as_deref())
    }

    /// Whether something can be sent to `owner`: an agent that isn't running (after a restart, or
    /// put to rest) is started first and gets a moment to come up (a chat to load its history,
    /// which the message would end up above).
    fn takes_text(&mut self, owner: &str, cx: &mut Context<Self>) -> bool {
        if let Some(at) = self.home.wait_boots.get(owner) {
            if at.elapsed() < BOOT {
                return false;
            }
            self.home.wait_boots.remove(owner);
        }
        let running = self.code_models.contains_key(owner) || SESSIONS.get(owner).is_some_and(|s| s.spawned.load(std::sync::atomic::Ordering::Relaxed) && !s.exited.load(std::sync::atomic::Ordering::Relaxed));
        if !running {
            self.home.wait_boots.insert(owner.to_string(), std::time::Instant::now());
            self.start_detached(owner, cx);
        }
        running
    }

    /// Whether anything was told (or dropped, its reader being gone).
    fn deliver_waits(&mut self, cx: &mut Context<Self>) -> bool {
        let mut owners: Vec<String> = self.home.waits.iter().filter(|w| w.news.is_some()).map(|w| w.owner.clone()).collect();
        owners.sort();
        owners.dedup();
        let mut changed = false;
        for owner in owners {
            match self.pane_free(&owner, cx) {
                None => {
                    self.home.waits.retain(|w| w.owner != owner);
                    changed = true;
                }
                // One out of usage, or moving to another account, couldn't take it now.
                Some(true) if !self.moving_off(&owner) && !self.usage.wakes.iter().any(|w| w.pane_id == owner) => {
                    if !self.takes_text(&owner, cx) {
                        continue;
                    }
                    let Some(text) = message(&self.home.waits, &owner) else { continue };
                    if self.send_text(&owner, &text, true, cx).is_ok() {
                        self.home.waits.iter_mut().filter(|w| w.owner == owner).for_each(|w| w.news = None);
                        changed = true;
                    }
                }
                Some(_) => {}
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentStatus, Event, Item, MAX_REPLY, RESUME_TICKS, Wait, last_reply, message, news, spawn_waits, turn_error};
    use serde_json::json;

    fn ticks(w: &mut Wait, status: AgentStatus, n: usize) -> Vec<Event> {
        (0..n).filter_map(|_| w.tick(Some(status))).collect()
    }

    #[test]
    fn a_finished_thread_is_told_once() {
        let mut w = Wait::new("me", "p", "Docs");
        assert!(ticks(&mut w, AgentStatus::Idle, 60).is_empty(), "still starting");
        assert!(ticks(&mut w, AgentStatus::Working, 5).is_empty());
        assert_eq!(ticks(&mut w, AgentStatus::Done, 5), [Event::Finished]);
        assert!(!w.open);
        // The user goes on in it: not the waiting agent's business anymore.
        assert!(ticks(&mut w, AgentStatus::Working, 2).is_empty() && ticks(&mut w, AgentStatus::Done, 5).is_empty());
        // Its owner asks more: waited for again, and the old "done" doesn't count.
        w.asked_again(AgentStatus::Done);
        assert!(ticks(&mut w, AgentStatus::Done, 5).is_empty());
        ticks(&mut w, AgentStatus::Working, 1);
        assert_eq!(ticks(&mut w, AgentStatus::Done, 5), [Event::Finished]);
    }

    #[test]
    fn a_turn_shorter_than_a_tick_counts() {
        let mut w = Wait::new("me", "p", "Docs");
        assert_eq!(ticks(&mut w, AgentStatus::Done, 3), [Event::Finished]);
    }

    #[test]
    fn a_follow_up_answered_between_ticks_counts() {
        let mut w = Wait::new("me", "p", "Docs");
        w.asked_again(AgentStatus::Done);
        ticks(&mut w, AgentStatus::Done, 3);
        w.answered_unseen();
        assert_eq!(ticks(&mut w, AgentStatus::Done, 3), [Event::Finished]);
        w.answered_unseen();
        assert!(ticks(&mut w, AgentStatus::Done, 3).is_empty(), "told already");
    }

    #[test]
    fn a_turn_that_ended_in_an_error_is_no_answer() {
        let user = || Item::User { key: "u".into(), text: "go".into(), at: 0, images: Vec::new() };
        let text = || Item::Text { key: "t".into(), text: "Looking".into(), streaming: false };
        let note = |error| Item::Notice { key: "n".into(), text: "No such model".into(), error };
        assert_eq!(turn_error(&[user(), text(), note(true)]), Some("No such model"));
        assert_eq!(turn_error(&[user(), note(true), text()]), None, "it recovered");
        assert_eq!(turn_error(&[user(), text(), note(false)]), None);
        assert_eq!(turn_error(&[user(), note(true), user()]), None);
    }

    #[test]
    fn an_owner_is_waiting_until_it_has_heard() {
        let mut w = Wait::new("a", "b", "B");
        assert!(w.pending(), "started, not yet working");
        ticks(&mut w, AgentStatus::Working, 1);
        ticks(&mut w, AgentStatus::NeedsInput, 5);
        assert!(w.pending(), "its question is still to be answered");
        ticks(&mut w, AgentStatus::Error, 5);
        assert!(!w.pending(), "nothing comes from a failed one");
        ticks(&mut w, AgentStatus::Working, 1);
        ticks(&mut w, AgentStatus::Done, 5);
        assert!(!w.pending(), "finished, and no news left");
    }

    #[test]
    fn questions_are_the_users_and_errors_keep_it_waiting() {
        let mut w = Wait::new("me", "p", "Docs");
        ticks(&mut w, AgentStatus::Working, 1);
        assert!(ticks(&mut w, AgentStatus::NeedsInput, 5).is_empty() && w.open);
        assert_eq!(ticks(&mut w.clone(), AgentStatus::Done, 5), [Event::Finished], "stopped at the question");
        ticks(&mut w, AgentStatus::Working, 1);
        assert_eq!(ticks(&mut w, AgentStatus::Error, 5), [Event::Failed]);
        assert!(w.open);
        ticks(&mut w, AgentStatus::Working, 1);
        assert_eq!(ticks(&mut w, AgentStatus::Done, 5), [Event::Finished]);
    }

    #[test]
    fn untold_news_is_dropped_when_the_thread_goes_on_or_was_read() {
        let mut w = Wait::new("me", "p", "Docs");
        ticks(&mut w, AgentStatus::Working, 1);
        ticks(&mut w, AgentStatus::Done, 2);
        w.news = Some("done".into());
        ticks(&mut w, AgentStatus::Working, 1);
        assert!(w.open && w.news.is_none());
        assert_eq!(ticks(&mut w, AgentStatus::Done, 2), [Event::Finished]);
        w.news = Some("done".into());
        w.was_read(AgentStatus::Done);
        assert!(!w.open && w.news.is_none());
        // Read before the end has settled: not told a second time.
        w.asked_again(AgentStatus::Done);
        w.was_read(AgentStatus::Done);
        assert!(w.open, "it hasn't started on the message yet");
        ticks(&mut w, AgentStatus::Working, 1);
        w.was_read(AgentStatus::Working);
        assert!(w.open);
        w.was_read(AgentStatus::Done);
        assert!(ticks(&mut w, AgentStatus::Done, 5).is_empty());
    }

    #[test]
    fn closed_and_cut_off_threads_are_told() {
        let mut w = Wait::new("me", "p", "Docs");
        assert_eq!(w.tick(None), Some(Event::Closed));
        assert_eq!(w.tick(None), None);
        // After a restart: one that goes on is waited for, one that doesn't was cut off.
        let saved = serde_json::to_value(Wait::new("me", "p", "Docs")).unwrap();
        let mut on: Wait = serde_json::from_value(saved.clone()).unwrap();
        ticks(&mut on, AgentStatus::Idle, 5);
        ticks(&mut on, AgentStatus::Working, 1);
        assert_eq!(ticks(&mut on, AgentStatus::Done, 60), [Event::Finished]);
        let mut off: Wait = serde_json::from_value(saved).unwrap();
        assert_eq!(ticks(&mut off, AgentStatus::Idle, RESUME_TICKS as usize + 5), [Event::CutOff]);
        // One that had failed before is no news.
        let mut w = Wait::new("me", "p", "Docs");
        ticks(&mut w, AgentStatus::Working, 1);
        assert_eq!(ticks(&mut w, AgentStatus::Error, 5), [Event::Failed]);
        let mut failed: Wait = serde_json::from_value(serde_json::to_value(&w).unwrap()).unwrap();
        assert!(ticks(&mut failed, AgentStatus::Idle, RESUME_TICKS as usize + 5).is_empty() && !failed.open);
    }

    #[test]
    fn one_message_holds_all_news_and_what_is_left() {
        let mut waits = vec![Wait::new("me", "a", "Docs"), Wait::new("me", "b", "Tests"), Wait::new("me", "c", "API"), Wait::new("you", "d", "Other")];
        assert_eq!(message(&waits, "me"), None);
        for (w, title) in waits.iter_mut().zip(["Docs", "Tests"]) {
            w.open = false;
            w.news = Some(news(Event::Finished, "[winfer] api/2 (WinferCode) finished.", title, "api/2", Some("All good.")));
        }
        let text = message(&waits, "me").unwrap();
        assert!(text.contains("“Docs”") && text.contains("“Tests”") && text.contains("Its final reply:\nAll good."));
        assert!(text.contains("Still running: “API”.") && !text.contains("Other"));
        assert_eq!(crate::code::home_event::parse_message(&text).unwrap().len(), 2);
    }

    #[test]
    fn spawned_agents_with_a_task_are_waited_for_unless_told_not_to() {
        assert!(spawn_waits(&json!({ "prompt": "look" })) && spawn_waits(&json!({ "prompt": "look", "wait": true })));
        assert!(!spawn_waits(&json!({ "prompt": "look", "wait": false })));
        assert!(!spawn_waits(&json!({})) && !spawn_waits(&json!({ "prompt": " ", "wait": true })));
    }

    #[test]
    fn a_long_reply_says_where_the_rest_is() {
        let text = news(Event::Finished, "[winfer] api/2 (c) finished.", "Docs", "api/2", Some(&"a".repeat(MAX_REPLY + 1)));
        assert!(text.ends_with("…\n(Cut here: read_pane \"api/2\" with more lines shows all of it.)"));
    }

    #[test]
    fn the_reply_is_the_last_turns() {
        let text = |t: &str| Item::Text { key: "t".into(), text: t.into(), streaming: false };
        let user = || Item::User { key: "u".into(), text: "go".into(), at: 0, images: Vec::new() };
        assert_eq!(last_reply(&[user(), text("Looking"), text(" Found it. ")]).as_deref(), Some("Found it."));
        assert_eq!(last_reply(&[user(), text("Old"), user()]), None);
    }
}
