//! Agents moving to another account instead of waiting for theirs to reset: WinferCode sessions
//! (code panes and Home's orchestrators; their harness switches by itself on a limit), pending
//! waits for a reset, and Home's `failover_agent` tool. Terminal panes move in `accounts`.

use super::accounts::{ACCOUNT_PROVIDERS, default_account};
use super::home::{Activity, TaskMode, address, chat_stop_text, find_task};
use super::usage::{Account, OUT_LEFT, Snapshot, UsageWindow, failover_target, has_usage_left, left_now, model_provider, readings_for, tightest, usage_key, window_pool};
use super::*;
use crate::code::protocol::Cmd;
use crate::voice::{HomePane, home_pane, task_pane};
use serde_json::json;
use std::collections::HashMap;
use winfer_backend::accounts as backend_accounts;
use winfer_core::quota::{is_quota_stop, quota_stop, vendor, wait_text};

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// What `failover_agent` is asked to move.
#[derive(Debug, PartialEq)]
pub(super) enum Target {
    Task(String),
    /// A pane's number, "workspace/N" or id.
    Pane(Value),
}

pub(super) fn parse_target(raw: &Value) -> Option<Target> {
    if raw.is_u64() {
        return Some(Target::Pane(raw.clone()));
    }
    let text = raw.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    // "task 3", "Task 3", "task:3"; not a workspace called "tasks" ("tasks/2").
    match lower.strip_prefix("task").filter(|rest| rest.starts_with([' ', ':', '#']) && !rest.contains('/')) {
        Some(rest) => Some(Target::Task(rest.trim_start_matches([' ', ':', '#']).to_string())),
        None => Some(Target::Pane(json!(text))),
    }
}

/// Why an agent can't be moved.
#[derive(Debug, PartialEq)]
pub(super) enum Blocked {
    Unsupported,
    NotRunning,
    Working,
    /// No other account of this agent (its name) has usage left.
    NoAccount(String),
}

impl Blocked {
    pub fn text(&self) -> String {
        match self {
            Self::Unsupported => "unsupported agent: only Claude Code, Codex and Antigravity (also as WinferCode's model) on this machine have accounts to switch between".into(),
            Self::NotRunning => "it isn't running (a message to it starts it on an account with usage left)".into(),
            Self::Working => "it's working".into(),
            Self::NoAccount(name) => format!("no other {name} account has usage left: wait for the reset (usage_status shows each account)"),
        }
    }
}

/// The account an agent on `account` (provider, id; None: it has no accounts) moves to.
pub(super) fn choose<'a>(account: Option<(&str, &str)>, name: &str, working: bool, accounts: &'a [Account], snapshots: &HashMap<String, Snapshot>, now: f64) -> Result<&'a Account, Blocked> {
    let (provider, current) = account.ok_or(Blocked::Unsupported)?;
    if working {
        return Err(Blocked::Working);
    }
    failover_target(provider, current, accounts, snapshots, now).ok_or_else(|| Blocked::NoAccount(name.to_string()))
}

/// The account that ends a pending wait for a reset: one with usage left, and more of it than
/// the agent's own. None: keep waiting.
pub(super) fn ends_wait<'a>(provider: &str, current: &str, accounts: &'a [Account], snapshots: &HashMap<String, Snapshot>, now: f64) -> Option<&'a Account> {
    let left = |a: &Account| {
        if !has_usage_left(a, snapshots, now) {
            return 0.0;
        }
        tightest(snapshots.get(&usage_key(&a.id)), now).map_or(100.0, |w| left_now(w, now))
    };
    let own = accounts.iter().find(|a| a.id == current).map_or(0.0, left);
    failover_target(provider, current, accounts, snapshots, now).filter(|to| left(to) > own)
}

/// Until when a reading puts its whole account out of usage: a session or weekly limit at 0
/// (not one model group's).
pub(super) fn out_until(windows: &[UsageWindow], now: f64) -> Option<f64> {
    windows.iter().filter(|w| matches!(w.kind.as_str(), "session" | "week") && left_now(w, now) <= 0.0).filter_map(|w| w.resets_at.filter(|r| *r > now)).reduce(f64::max)
}

/// The same for one of an Antigravity account's quotas: its 5-hour or weekly limit at 0.
fn pool_out_until(windows: &[UsageWindow], pool: &str, now: f64) -> Option<f64> {
    windows.iter().filter(|w| window_pool(w) == Some(pool) && left_now(w, now) <= 0.0).filter_map(|w| w.resets_at.filter(|r| *r > now)).reduce(f64::max)
}

/// The limits of a reading that are at 0: the first one's reset, by quota where an account has
/// several (None: the whole account's).
pub(super) fn run_out(windows: &[UsageWindow], now: f64) -> Vec<(Option<&'static str>, Option<f64>)> {
    let mut out: Vec<(Option<&'static str>, Option<f64>)> = Vec::new();
    for w in windows.iter().filter(|w| left_now(w, now) <= 0.0) {
        // Claude's per-model limits ("Weekly (Opus)") aren't quotas of their own.
        let pool = window_pool(w).filter(|_| windows.iter().any(|w| window_pool(w) == Some("gemini")));
        if !out.iter().any(|(p, _)| *p == pool) {
            out.push((pool, w.resets_at));
        }
    }
    out
}

impl Root {
    /// The model a pane here or a Home orchestrator runs, as far as it's known.
    pub(super) fn agent_model(&self, pane_id: &str, cx: &App) -> Option<String> {
        match self.code_models.get(pane_id).cloned().or_else(|| self.home_model(pane_id)) {
            Some(model) => Some(model.read(cx).state.model.clone()),
            None => self.state.read(cx).pane(pane_id)?.model.clone(),
        }
    }

    /// The Claude Code / Codex / Antigravity account an agent runs on: (provider, account id). `pane_id`: a
    /// pane here or a Home orchestrator.
    pub(super) fn agent_account(&self, pane_id: &str, cx: &App) -> Option<(&'static str, String)> {
        if let Some(model) = self.code_models.get(pane_id).cloned().or_else(|| self.home_model(pane_id)) {
            let st = &model.read(cx).state;
            let provider = model_provider(&st.model)?;
            let account = st.account.clone().filter(|a| a.split(':').next() == Some(provider));
            return Some((provider, account.unwrap_or_else(|| default_account(provider))));
        }
        let pane = self.state.read(cx).pane(pane_id).filter(|p| p.remote.is_none())?;
        let provider = ACCOUNT_PROVIDERS.into_iter().find(|p| *p == pane.provider)?;
        Some((provider, pane.account_id.clone().unwrap_or_else(|| default_account(provider))))
    }

    /// "account Work", for the agent lists, when there's more than one to be on.
    pub(super) fn account_note(&self, pane_id: &str, cx: &App) -> Option<String> {
        let (provider, id) = self.agent_account(pane_id, cx)?;
        self.has_alternatives(provider).then(|| format!("account {}", self.account_label(&id)))
    }

    /// The accounts as they are now: agents mark them out from their own processes.
    fn read_accounts(&mut self) {
        let list = serde_json::to_value(backend_accounts::accounts_list()).unwrap_or_default();
        if let Ok(list) = serde_json::from_value(list) {
            self.usage.accounts = list;
        }
    }

    /// Moves an agent to `to` and has it carry on there; its wait for a reset is over.
    /// `limited`: it stopped at its account's limit.
    fn move_agent(&mut self, pane_id: &str, to: &Account, limited: bool, cx: &mut Context<Self>) {
        if let Some(model) = self.code_models.get(pane_id).cloned().or_else(|| self.home_model(pane_id)) {
            // Its harness reports the switch (see `on_code_switched`).
            let id = to.id.clone();
            model.update(cx, |m, cx| m.send(Cmd::Failover(id), cx));
        } else {
            self.move_terminal(pane_id, to.id.clone(), limited, cx);
        }
        self.cancel_wake(pane_id, false, cx);
    }

    /// Drops an agent's pending wake-up (`resets_only`: only a wait for a reset).
    pub(super) fn cancel_wake(&mut self, pane_id: &str, resets_only: bool, cx: &mut Context<Self>) {
        let before = self.usage.wakes.len();
        self.usage.wakes.retain(|w| w.pane_id != pane_id || resets_only && !w.reset);
        if self.usage.wakes.len() != before {
            self.save_wakes(cx);
        }
    }

    /// Agents waiting for a reset move on as soon as another account has usage left.
    pub(super) fn end_waits(&mut self, cx: &mut Context<Self>) {
        let waiting: Vec<String> = self.usage.wakes.iter().filter(|w| w.reset).map(|w| w.pane_id.clone()).collect();
        if waiting.is_empty() || !backend_accounts::auto_switch() {
            return;
        }
        self.read_accounts();
        for id in waiting {
            // Not while it works (it just asked to wait), nor before it runs again.
            if self.unit_activity(&id, cx).is_none_or(|a| a == Activity::Working) {
                continue;
            }
            let Some((provider, current)) = self.agent_account(&id, cx) else { continue };
            let model = self.agent_model(&id, cx);
            let to = ends_wait(provider, &current, &self.usage.accounts, &readings_for(&self.usage.snapshots, provider, model.as_deref()), now_ms()).cloned();
            if let Some(to) = to {
                self.move_agent(&id, &to, false, cx);
            }
        }
    }

    /// A reading that leaves an account nothing marks it out, so new agents start on another.
    pub(super) fn mark_out(&mut self, key: &str, windows: &[UsageWindow], cx: &mut Context<Self>) {
        let provider = key.split(':').next().unwrap_or(key);
        let now = now_ms();
        let mut out: Vec<(Option<&str>, f64)> = out_until(windows, now).map(|until| (None, until)).into_iter().collect();
        if provider == "agy" {
            out.extend(backend_accounts::AGY_POOLS.into_iter().filter_map(|p| Some((Some(p), pool_out_until(windows, p, now)?))));
        }
        if !self.has_alternatives(provider) {
            return;
        }
        let id = if key.contains(':') { key.to_string() } else { default_account(key) };
        let marks: Vec<(String, f64)> = out.into_iter().map(|(pool, until)| (backend_accounts::pool_key(&id, pool), until))
            .filter(|(mark, until)| self.failover.marked.insert(format!("{key}:{mark}:{until}"))).collect();
        if marks.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let _ = backend::background(move || {
                for (mark, until) in marks {
                    backend_accounts::accounts_mark_exhausted(mark, Some(until as i64));
                }
            }).await;
            let _ = this.update(cx, |this, cx| this.reload_accounts(cx));
        })
        .detach();
    }

    /// A WinferCode session left an account that ran out and continues on another.
    pub(super) fn on_code_switched(&mut self, pane_id: &str, from: &str, to: &str, cx: &mut Context<Self>) {
        let provider = self.agent_account(pane_id, cx).map_or("winfer", |(p, _)| p);
        let s = self.state.read(cx);
        let name = s.provider_name(provider);
        let task = match home_pane(pane_id) {
            Some(HomePane::Task(t)) => self.task(t).and_then(|t| t.workspace_id.clone()),
            _ => None,
        };
        let workspace = s.pane(pane_id).map(|p| p.workspace_id.clone()).or(task).unwrap_or_else(|| s.active_workspace_id.clone());
        let text = format!("{name}: \"{from}\" is out of usage — continuing on \"{to}\"");
        self.cancel_wake(pane_id, true, cx);
        self.toast(text.clone(), cx);
        self.update_state(cx, |s| s.log_activity(&workspace, text, Some(provider.to_string())));
        self.reload_accounts(cx);
    }

    /// `failover_agent`: an orchestrator moves a stopped agent (or a task's) to the next account.
    pub(super) fn tool_failover(&mut self, orch: &str, a: &Value, cx: &mut Context<Self>) -> Result<String, String> {
        let target = parse_target(&a["target"]).ok_or("target is empty: a pane (\"workspace/N\") or a task (\"task 3\").")?;
        self.read_accounts();
        match target {
            Target::Pane(reference) => {
                let (id, name) = match reference.as_str().filter(|r| home_pane(r).is_some()) {
                    Some(id) => (id.to_string(), "the orchestrator".to_string()),
                    None => {
                        let (ws, _) = self.caller(orch, a, cx)?;
                        let s = self.state.read(cx);
                        let (ws, pane) = super::agent_api::resolve_any(s, &ws, &reference)?;
                        (pane.id.clone(), format!("pane {}", address(&ws, &pane.id)))
                    }
                };
                self.fail_over(&id, &name, cx).map_err(|why| format!("Couldn't move {name}: {}.", why.text()))
            }
            Target::Task(key) => {
                let task = match home_pane(orch) {
                    Some(HomePane::Task(t)) => self.task(t).filter(|t| find_task(std::slice::from_ref(*t), &json!(key)).is_some()).ok_or("You can only move your own task's agents.")?,
                    _ => find_task(&self.home.tasks, &json!(key)).ok_or_else(|| format!("No task {key}. list_tasks shows them."))?,
                }
                .clone();
                if task.mode == TaskMode::Remote {
                    return Err(format!("{} runs on another machine: tell its orchestrator there (task_say) to use failover_agent.", task.title()));
                }
                let mut units: Vec<(String, String)> = Vec::new();
                if task.mode == TaskMode::Fork {
                    units.push((task_pane(&task.id), "the orchestrator".into()));
                }
                let s = self.state.read(cx);
                units.extend(task.panes.iter().filter_map(|p| {
                    let ws = s.pane(p).and_then(|x| s.workspaces.iter().find(|w| w.id == x.workspace_id))?;
                    Some((p.clone(), format!("pane {}", address(ws, p))))
                }));
                units.retain(|(id, _)| self.unit_activity(id, cx) == Some(Activity::Limited));
                if units.is_empty() {
                    return Err(format!("Nothing of {} is stopped at a usage limit.", task.title()));
                }
                let (mut lines, mut moved) = (Vec::new(), false);
                for (id, name) in units {
                    match self.fail_over(&id, &name, cx) {
                        Ok(line) => {
                            moved = true;
                            lines.push(line);
                        }
                        Err(why) => lines.push(format!("Couldn't move {name}: {}.", why.text())),
                    }
                }
                let text = lines.join("\n");
                if moved { Ok(text) } else { Err(text) }
            }
        }
    }

    /// A terminal pane on its way to another account.
    pub(super) fn moving_off(&self, id: &str) -> bool {
        self.failover.moving.contains(id) || self.failover.waiting.contains_key(id)
    }

    /// What to tell an orchestrator about an agent (a pane, or a Home orchestrator) stopped at
    /// its provider's usage limit or quota; None when it isn't, or is moving off it.
    pub(super) fn quota_stop_of(&self, id: &str, cx: &App) -> Option<String> {
        if self.moving_off(id) || self.unit_activity(id, cx) != Some(Activity::Limited) {
            return None;
        }
        let now = now_ms();
        let pane = self.state.read(cx).pane(id);
        let (text, model, paused) = match self.code_models.get(id).cloned().or_else(|| self.home_model(id)) {
            Some(chat) => {
                let st = &chat.read(cx).state;
                (chat_stop_text(st)?, st.model.clone(), st.paused_until)
            }
            None => {
                let pane = pane?;
                let tail = SESSIONS.get(id)?.read_text(12);
                let model = pane.model.as_ref().map_or_else(|| pane.provider.clone(), |m| format!("{}/{m}", pane.provider));
                (is_quota_stop(&tail).then_some(tail)?, model, None)
            }
        };
        let account = self.agent_account(id, cx);
        let readings = readings_for(&self.usage.snapshots, account.as_ref().map_or("", |a| a.0), Some(&model));
        // When the text doesn't say: the session's own wait, else the account's reading.
        let reset = quota_stop(&text, now, minute_of_day(now))
            .and_then(|q| q.reset_in_ms)
            .or_else(|| paused.map(|at| at as f64 - now))
            .or_else(|| {
                let (_, current) = account.as_ref()?;
                let w = tightest(readings.get(&usage_key(current)), now).filter(|w| left_now(w, now) <= OUT_LEFT)?;
                w.resets_at.map(|r| r - now)
            })
            .filter(|ms| *ms > 0.0);
        let next = account.as_ref().map(|(provider, current)| (self.state.read(cx).provider_name(provider), failover_target(provider, current, &self.usage.accounts, &readings, now).map(|a| a.label.clone())));
        Some(stop_text(&model, reset, next.as_ref().map(|(name, to)| (name.as_str(), to.as_deref()))))
    }

    fn fail_over(&mut self, id: &str, name: &str, cx: &mut Context<Self>) -> Result<String, Blocked> {
        // A WinferCode session (or orchestrator) takes the order only while its process runs.
        let model = self.code_models.get(id).cloned().or_else(|| self.home_model(id));
        let pane = self.state.read(cx).pane(id).filter(|p| p.remote.is_none());
        let chat = home_pane(id).is_some() || pane.is_some_and(|p| self.is_code_pane(p, cx));
        if chat && model.as_ref().is_none_or(|m| m.read(cx).state.exited.is_some()) {
            return Err(Blocked::NotRunning);
        }
        let account = self.agent_account(id, cx);
        let agent = account.as_ref().map_or_else(String::new, |(p, _)| self.state.read(cx).provider_name(p));
        let activity = self.unit_activity(id, cx);
        let model = self.agent_model(id, cx);
        let readings = readings_for(&self.usage.snapshots, account.as_ref().map_or("", |a| a.0), model.as_deref());
        let to = choose(account.as_ref().map(|(p, a)| (*p, a.as_str())), &agent, activity == Some(Activity::Working), &self.usage.accounts, &readings, now_ms())?.clone();
        if activity.is_none() {
            return Err(Blocked::NotRunning);
        }
        let from = account.map(|(_, a)| self.account_label(&a)).unwrap_or_default();
        self.move_agent(id, &to, activity == Some(Activity::Limited), cx);
        Ok(format!("Moved {name} from \"{from}\" to \"{}\"; it's told to continue.", to.label))
    }
}

/// The local time of day now, in minutes.
fn minute_of_day(now: f64) -> Option<u32> {
    let local = super::usage::local_time(now);
    let (hour, minute) = local.rsplit_once(' ')?.1.split_once(':')?;
    Some(hour.parse::<u32>().ok()? * 60 + minute.parse::<u32>().ok()?)
}

/// The body of a quota event. `accounts`: the provider's name and the account failover would
/// move to (None: no other has usage); None for providers without accounts.
fn stop_text(model: &str, reset_in: Option<f64>, accounts: Option<(&str, Option<&str>)>) -> String {
    let reset = reset_in.map_or_else(|| "reset time unknown".to_string(), |ms| format!("resets in {}", wait_text(ms)));
    let next = match accounts {
        Some((_, Some(to))) => format!("Account failover possible: failover_agent moves it to “{to}”."),
        Some((name, None)) => format!("No account failover: no other {name} account has usage left."),
        None => "No account failover: this provider has no other account.".to_string(),
    };
    format!("{} quota reached ({reset}). Model {model}. {next}", vendor(model))
}

#[cfg(test)]
mod tests {
    // Named, not `*`: gpui's `test` macro would shadow `#[test]`.
    use super::{Account, Activity, Blocked, HashMap, Snapshot, Target, UsageWindow, Value, chat_stop_text, choose, ends_wait, json, out_until, parse_target, pool_out_until, run_out, stop_text};
    use super::super::home::ended_activity;
    use crate::code::home_event::{self, HomeEvent};
    use crate::code::state::{CodeState, Item};

    const NOW: f64 = 1_800_000_000_000.0;
    const HOUR: f64 = 3_600_000.0;

    fn account(id: &str, exhausted_until: Option<f64>) -> Account {
        Account { id: id.into(), provider: "claude".into(), label: id.into(), enabled: true, signed_in: true, email: None, exhausted_until, dir: String::new(), memory: None }
    }

    fn window(kind: &str, used: f64) -> UsageWindow {
        UsageWindow { kind: kind.into(), label: kind.into(), used_percent: used, resets_at: Some(NOW + HOUR) }
    }

    fn reading(key: &str, used: f64) -> (String, Snapshot) {
        (key.into(), Snapshot { provider: key.into(), windows: vec![window("session", used)], at: NOW, reset_credits: None, resets: Vec::new() })
    }

    #[test]
    fn a_quota_event_names_the_model_reset_and_failover() {
        let what = stop_text("agy/gemini-4-neon", Some(73.0 * HOUR + 57.0 * 60_000.0 + 49_000.0), None);
        assert_eq!(what, "Gemini quota reached (resets in 73h 58m). Model agy/gemini-4-neon. No account failover: this provider has no other account.");
        let event = HomeEvent::quota(Some("Task 3"), "winfer/9", &what);
        assert!(event.raw.starts_with("[winfer] Task 3 · winfer/9 stopped: Gemini quota reached (resets in 73h 58m)"));
        assert_eq!(home_event::parse(&event.raw), Some(event));
        assert!(stop_text("claude/opus", None, Some(("Claude Code", Some("Work")))).ends_with("(reset time unknown). Model claude/opus. Account failover possible: failover_agent moves it to “Work”."));
        assert!(stop_text("codex/gpt-6", None, Some(("Codex", None))).contains("no other Codex account has usage left"));
    }

    /// What the agents say reaches the card as a usage-limit stop, not an error.
    #[test]
    fn quota_errors_are_limit_stops() {
        let agy = "Antigravity stopped: error: Individual quota reached. Resets in 73h57m49s.\nAGY_ERROR: {\"short_error\":\"RESOURCE_EXHAUSTED (code 429)\"}";
        let error = Item::Notice { key: "2".into(), text: agy.into(), error: true };
        assert_eq!(ended_activity(&[error]), Activity::Limited);
        let mut st = CodeState::default();
        st.exited = Some(agy.into());
        assert_eq!(chat_stop_text(&st).as_deref(), Some(agy));
        st.exited = Some("Claude Code stopped: exited (1)".into());
        assert_eq!(chat_stop_text(&st), None);
    }

    #[test]
    fn targets_are_panes_or_tasks() {
        assert_eq!(parse_target(&json!("task 3")), Some(Target::Task("3".into())));
        assert_eq!(parse_target(&json!("Task #12")), Some(Target::Task("12".into())));
        assert_eq!(parse_target(&json!(2)), Some(Target::Pane(json!(2))));
        for pane in ["api/2", "tasks/1", "task runner/1", "p-1a2b", "home-task-t1-ab"] {
            assert_eq!(parse_target(&json!(pane)), Some(Target::Pane(json!(pane))), "{pane}");
        }
        assert_eq!(parse_target(&json!(" ")), None);
        assert_eq!(parse_target(&Value::Null), None);
    }

    #[test]
    fn the_tool_says_why_it_cannot_move_an_agent() {
        let list = [account("claude:default", None), account("claude:two", Some(NOW + HOUR))];
        let none = HashMap::new();
        let run = |account, working, snapshots| choose(account, "Claude Code", working, &list, snapshots, NOW).map(|a| a.id.clone());
        let two = Some(("claude", "claude:two"));
        assert_eq!(run(two, false, &none), Ok("claude:default".into()));
        assert_eq!(run(None, false, &none), Err(Blocked::Unsupported));
        assert_eq!(run(two, true, &none), Err(Blocked::Working));
        // The only other account is the one that's out.
        assert_eq!(run(Some(("claude", "claude:default")), false, &none), Err(Blocked::NoAccount("Claude Code".into())));
        let out = HashMap::from([reading("claude", 100.0)]);
        assert_eq!(run(two, false, &out), Err(Blocked::NoAccount("Claude Code".into())));
        assert!(Blocked::NoAccount("Codex".into()).text().contains("no other Codex account has usage left"));
        assert!(Blocked::Working.text().contains("working"));
        assert!(Blocked::Unsupported.text().contains("unsupported"));
    }

    #[test]
    fn a_pending_wait_ends_once_another_account_has_usage() {
        let to = |list: &[Account], snapshots: &HashMap<String, Snapshot>| ends_wait("claude", "claude:two", list, snapshots, NOW).map(|a| a.id.clone());
        let mut list = [account("claude:default", Some(NOW + HOUR)), account("claude:two", Some(NOW + 2.0 * HOUR))];
        // All out: it waits.
        assert_eq!(to(&list, &HashMap::new()), None);
        // The other one reset long before this one does.
        list[0].exhausted_until = Some(NOW - 1.0);
        assert_eq!(to(&list, &HashMap::from([reading("claude", 65.0)])), Some("claude:default".into()));
        // A voluntary pause with some left doesn't move to an account with even less.
        list[1].exhausted_until = None;
        let snapshots = HashMap::from([reading("claude", 95.0), reading("claude:two", 85.0)]);
        assert_eq!(to(&list, &snapshots), None);
    }

    #[test]
    fn only_a_whole_limit_puts_an_account_out() {
        assert_eq!(out_until(&[window("session", 100.0), window("week", 40.0)], NOW), Some(NOW + HOUR));
        assert_eq!(out_until(&[window("session", 90.0), window("week-opus", 100.0)], NOW), None);
        assert_eq!(out_until(&[window("week", 100.0)], NOW + 2.0 * HOUR), None);
    }

    #[test]
    fn antigravitys_quotas_go_out_one_by_one() {
        let group = |kind: &str, group: &str, used: f64| UsageWindow { label: format!("Weekly ({group})"), ..window(kind, used) };
        let windows = [group("week-0", "Gemini Models", 40.0), group("week-1", "Claude and GPT Models", 100.0)];
        assert_eq!(out_until(&windows, NOW), None, "the account still has Gemini");
        assert_eq!((pool_out_until(&windows, "gemini", NOW), pool_out_until(&windows, "other", NOW)), (None, Some(NOW + HOUR)));
        assert_eq!(run_out(&windows, NOW), [(Some("other"), Some(NOW + HOUR))]);
        // Claude Code's per-model limit is one of the account's.
        assert_eq!(run_out(&[window("session", 10.0), group("week-opus", "Opus", 100.0)], NOW), [(None, Some(NOW + HOUR))]);
        assert!(run_out(&[window("session", 10.0)], NOW).is_empty());
    }
}
