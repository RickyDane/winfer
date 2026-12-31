//! Several Claude Code / Codex / Antigravity sign-ins (port of `features/accounts`): Settings → Accounts, and
//! failover: a terminal pane whose account runs out of usage restarts on the next account once
//! its agent stops, resumes its session and is told to continue.

use crate::theme::{T_MD, T_SM, T_XS};
use super::commands::Command;
use super::usage::{Account, UsageWindow, Wake, has_usage_left, is_snapshot_unusable, is_window_unverified_reset, left_now, least_window, overall_left, readings_for, start_account, tightest, usage_key, window_pool};
use super::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Instant;
use winfer_backend::accounts as backend_accounts;

pub const ACCOUNT_PROVIDERS: [&str; 3] = backend_accounts::PROVIDERS;

pub const CONTINUE_PROMPT: &str = "The previous request stopped because the account ran out of usage. winfer switched to another account: continue where you left off.";

/// The wake-up of a pane that stopped at a limit while every account was out.
const AFTER_RESET_PROMPT: &str = "The previous request stopped because the account ran out of usage. The usage limit has reset now: continue where you left off.";
/// How long such a pane waits when the reset time isn't known.
const UNKNOWN_RESET_MS: f64 = 30.0 * 60_000.0;

/// What Claude Code and Codex print when the plan's limit is reached.
static LIMIT_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(usage limit reached|you'?ve hit your ([\w-]+ )?limit|you have hit your ([\w-]+ )?limit|5-hour limit reached|weekly limit reached|out of extra usage)").unwrap()
});

/// Whether a terminal agent's last lines say its limit is reached, in that agent's words.
pub fn is_limit_message(provider: &str, text: &str) -> bool {
    if provider == "agy" { winfer_core::quota::is_quota_stop(text) } else { LIMIT_TEXT.is_match(text) }
}

/// The Accounts page's limits of a reading: the plan's (5-hour and weekly), or for Antigravity's
/// separate quotas the one of each that runs out first.
fn page_limits(windows: &[UsageWindow], now: f64) -> Vec<UsageWindow> {
    let plan: Vec<&UsageWindow> = windows.iter().filter(|w| w.kind != "month-credit").collect();
    if !plan.iter().any(|w| window_pool(w).is_some()) {
        return plan.into_iter().take(2).cloned().collect();
    }
    backend_accounts::AGY_POOLS.into_iter().zip(["Gemini", "Other"]).filter_map(|(pool, label)| {
        let w = least_window(plan.iter().copied().filter(|w| window_pool(w) == Some(pool)), now)?;
        Some(UsageWindow { label: label.into(), ..w.clone() })
    }).collect()
}

pub fn default_account(provider: &str) -> String {
    format!("{provider}:default")
}

pub fn is_default(id: &str) -> bool {
    id.ends_with(":default")
}

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

#[derive(Default)]
pub(super) struct Failover {
    /// Panes waiting to move: pane id → when the account resets (if known).
    pub(super) waiting: HashMap<String, Option<f64>>,
    pub(super) moving: HashSet<String>,
    /// When a pane's limit message was last checked: matching output is checked once a minute.
    checked_at: HashMap<String, Instant>,
    /// Accounts already reported out, so panes are queued once per run-out.
    exhausted: HashSet<String>,
    /// Accounts marked out from a reading, once per run-out.
    pub(super) marked: HashSet<String>,
    /// Label editors on the Accounts page.
    labels: HashMap<String, Entity<InputState>>,
    /// The account whose label is being edited on the Accounts page.
    renaming: Option<String>,
    adding: bool,
    seconds: u64,
}

/// A plan limit on the Accounts page: label, a bar of what's used, "34% left" and the time to its reset.
pub(super) fn account_limit(w: &super::usage::UsageWindow, now: f64, c: Colors) -> Div {
    account_limit_with_state(w, false, now, c)
}

pub(super) fn account_limit_with_state(w: &super::usage::UsageWindow, unverified_reset: bool, now: f64, c: Colors) -> Div {
    use crate::theme::{SP_5, T_XS};
    if unverified_reset {
        return div().flex().items_center().gap(SP_5).text_size(T_XS)
            .child(div().w(px(40.0)).flex_shrink_0().truncate().text_color(c.subtle).child(w.label.clone()))
            .child(div().flex_1().min_w_0().h(px(4.0)).rounded_full().bg(c.active))
            .child(div().w(px(60.0)).flex_shrink_0().flex().justify_end().text_color(c.warning).child("—"))
            .child(div().w(px(52.0)).flex_shrink_0().flex().justify_end().text_color(c.warning).child("refresh"));
    }
    let left = left_now(w, now);
    let color = if left <= 10.0 { c.danger } else if left <= 30.0 { c.warning } else { c.muted };
    let used = (100.0 - left) / 100.0;
    let reset = w.resets_at.filter(|r| *r > now).map(|r| super::usage::duration(r - now)).unwrap_or_default();
    div().flex().items_center().gap(SP_5).text_size(T_XS)
        .child(div().w(px(40.0)).flex_shrink_0().truncate().text_color(c.subtle).child(w.label.clone()))
        .child(div().flex_1().min_w_0().h(px(4.0)).rounded_full().bg(c.active).child(div().h_full().w(relative(used as f32)).rounded_full().bg(if left <= 30.0 { color } else { c.subtle })))
        .child(div().w(px(60.0)).flex_shrink_0().flex().justify_end().text_color(color).child(format!("{}% left", left.round())))
        .child(div().w(px(52.0)).flex_shrink_0().flex().justify_end().text_color(c.subtle).child(reset))
}

impl Root {
    pub(super) fn account_label(&self, id: &str) -> String {
        self.usage.accounts.iter().find(|a| a.id == id).map_or_else(|| if is_default(id) { "Default".into() } else { id.to_string() }, |a| a.label.clone())
    }

    /// Whether an agent has more than its default account to fall back on.
    pub(super) fn has_alternatives(&self, provider: &str) -> bool {
        self.usage.accounts.iter().filter(|a| a.provider == provider && a.enabled).count() > 1
    }

    fn pane_account(pane: &Pane) -> String {
        pane.account_id.clone().unwrap_or_else(|| default_account(&pane.provider))
    }

    /// Which of its account's quotas a terminal pane uses, when they run out apart.
    fn pane_pool(pane: &Pane) -> Option<&'static str> {
        pane.model.as_deref().filter(|_| pane.provider == "agy").and_then(backend_accounts::agy_pool)
    }

    /// The account a pane's agent starts on: the first with usage left (None: the default sign-in).
    pub(super) fn account_for_pane(&self, pane: &Pane) -> Option<String> {
        if Self::pane_pool(pane).is_none() {
            return self.account_for_start(&pane.provider);
        }
        // Not one that only has the other quota left.
        let now = now_ms();
        let readings = readings_for(&self.usage.snapshots, &pane.provider, pane.model.as_deref());
        let left: Vec<Account> = self.usage.accounts.iter().filter(|a| a.provider == pane.provider && has_usage_left(a, &readings, now)).cloned().collect();
        start_account(&pane.provider, &left, now)
    }

    /// Output from a pane: the newest lines may carry the agent's usage-limit message.
    pub(super) fn check_limit_output(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(pane) = self.state.read(cx).pane(id).cloned() else { return };
        if !ACCOUNT_PROVIDERS.contains(&pane.provider.as_str()) || self.failover.moving.contains(id) || self.failover.waiting.contains_key(id) {
            return;
        }
        if self.failover.checked_at.get(id).is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            return;
        }
        let Some(tail) = SESSIONS.get(id).map(|s| s.read_text(6)) else { return };
        if !is_limit_message(&pane.provider, &tail) {
            return;
        }
        self.failover.checked_at.insert(id.to_string(), Instant::now());
        self.confirm_limit(pane, cx);
    }

    /// The limit message showed: move the pane if its account's limits agree (or can't be read).
    fn confirm_limit(&mut self, pane: Pane, cx: &mut Context<Self>) {
        if !self.has_alternatives(&pane.provider) {
            return;
        }
        let account = Self::pane_account(&pane);
        let key = usage_key(&account);
        self.refresh_one(pane.provider.clone(), (!is_default(&account)).then_some(account.clone()), cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, cx| {
                let now = now_ms();
                let w = tightest(readings_for(&this.usage.snapshots, &pane.provider, pane.model.as_deref()).get(&key), now).cloned();
                if w.as_ref().is_some_and(|w| left_now(w, now) > 1.0) {
                    return;
                }
                this.failover.waiting.insert(pane.id.clone(), w.and_then(|w| w.resets_at));
                this.try_move(&pane.id, cx);
            });
        })
        .detach();
    }

    /// An account's limit was reached (`pool`: only this quota of it): panes working on it move
    /// once they stop.
    pub(super) fn on_account_exhausted(&mut self, key: &str, pool: Option<&str>, reset_at: Option<f64>, cx: &mut Context<Self>) {
        if !self.failover.exhausted.insert(format!("{key}:{}{}", pool.unwrap_or_default(), reset_at.unwrap_or(0.0))) {
            return;
        }
        let panes: Vec<Pane> = self.state.read(cx).all_panes().filter(|p| {
            ACCOUNT_PROVIDERS.contains(&p.provider.as_str()) && usage_key(&Self::pane_account(p)) == key && p.status == AgentStatus::Working
                && (pool.is_none() || Self::pane_pool(p).is_none_or(|own| Some(own) == pool))
        }).cloned().collect();
        for pane in panes {
            if self.has_alternatives(&pane.provider) {
                self.failover.waiting.insert(pane.id.clone(), reset_at);
                self.try_move(&pane.id, cx);
            }
        }
    }

    /// Every second: waiting panes move as soon as their agent stops; the accounts list stays fresh.
    pub(super) fn tick_failover(&mut self, cx: &mut Context<Self>) {
        self.failover.seconds += 1;
        if self.failover.seconds % 2 == 0 {
            let ids: Vec<String> = self.failover.waiting.keys().cloned().collect();
            for id in ids {
                self.try_move(&id, cx);
            }
        }
        if self.failover.seconds.is_multiple_of(10) {
            self.end_waits(cx);
        }
        // The Accounts page picks up a sign-in made in a terminal.
        let open = { let s = self.state.read(cx); s.settings_open && s.settings_page == "accounts" };
        if open && self.failover.seconds % 5 == 0 {
            self.reload_accounts(cx);
        }
        if open {
            self.tick_git_logins_page(self.failover.seconds, cx);
        }
    }

    fn try_move(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(pane) = self.state.read(cx).pane(id).cloned() else {
            self.failover.waiting.remove(id);
            return;
        };
        let settled = SESSIONS.get(id).is_none_or(|s| s.output_age_ms() >= 1500);
        if pane.status == AgentStatus::Working || !settled || self.failover.moving.contains(id) {
            return;
        }
        let reset_at = self.failover.waiting.remove(id).flatten();
        // "Auto-switch agents at a limit" is off: it stays on its account.
        if !backend_accounts::auto_switch() {
            return;
        }
        self.move_pane(pane, reset_at, None, true, cx);
    }

    /// Moves a terminal pane to the account `to` now (Home's `failover_agent`, or a wait that
    /// ended); `limited`: its own account just ran out.
    pub(super) fn move_terminal(&mut self, id: &str, to: String, limited: bool, cx: &mut Context<Self>) {
        let Some(pane) = self.state.read(cx).pane(id).cloned() else { return };
        if self.failover.moving.contains(id) {
            return;
        }
        self.failover.waiting.remove(id);
        let from = Self::pane_account(&pane);
        // A mark with its own reset time stays as it is.
        let mark = limited && self.usage.accounts.iter().any(|a| a.id == from && a.exhausted_until.is_none());
        let now = now_ms();
        let reset_at = tightest(readings_for(&self.usage.snapshots, &pane.provider, pane.model.as_deref()).get(&usage_key(&from)), now).filter(|w| left_now(w, now) <= 1.0).and_then(|w| w.resets_at);
        self.move_pane(pane, reset_at, Some(to), mark, cx);
    }

    /// Every account is out: the pane is woken when its own resets (or earlier, once another
    /// has usage again: see `end_waits`).
    fn wait_for_reset(&mut self, id: &str, reset_at: Option<f64>, cx: &mut Context<Self>) {
        let now = now_ms();
        let at = reset_at.filter(|r| *r > now).map_or(now + UNKNOWN_RESET_MS, |r| r + super::usage::MARGIN_MS);
        self.cancel_wake(id, false, cx);
        self.usage.wakes.push(Wake { pane_id: id.to_string(), at, message: AFTER_RESET_PROMPT.to_string(), reset: true });
        self.save_wakes(cx);
    }

    /// Restarts the pane on `to` (None: the next account with usage left); `mark`: its account
    /// is out until `reset_at`.
    fn move_pane(&mut self, pane: Pane, reset_at: Option<f64>, to: Option<String>, mark: bool, cx: &mut Context<Self>) {
        self.failover.moving.insert(pane.id.clone());
        let from = Self::pane_account(&pane);
        let name = self.state.read(cx).provider_name(&pane.provider);
        let provider = pane.provider.clone();
        let pool = Self::pane_pool(&pane);
        cx.spawn(async move |this, cx| {
            let (f, p) = (from.clone(), provider.clone());
            let next = backend::background(move || {
                if mark {
                    backend_accounts::accounts_mark_exhausted(backend_accounts::pool_key(&f, pool), reset_at.map(|r| r as i64));
                }
                to.or_else(|| backend_accounts::pick_in(&p, pool, &[&f]))
            })
            .await
            .ok()
            .flatten();
            let resets = |this: &Root| reset_at.map(|r| format!(" (\"{}\" resets in {})", this.account_label(&from), super::usage::duration(r - now_ms()))).unwrap_or_default();
            let Ok(Some(next)) = this.update(cx, |this, cx| {
                this.reload_accounts(cx);
                let Some(next) = next else {
                    let text = format!("{name}: every account is out of usage{}", resets(this));
                    this.toast(text, cx);
                    this.failover.moving.remove(&pane.id);
                    this.wait_for_reset(&pane.id, reset_at, cx);
                    return None;
                };
                let id = pane.id.clone();
                let account = (!is_default(&next)).then(|| next.clone());
                this.update_state(cx, |s| {
                    if let Some(p) = s.pane_mut(&id) {
                        p.account_id = account;
                        p.resume = true;
                        p.prompt = None;
                    }
                });
                this.restart_pane(&id, cx);
                let text = format!("{name}: \"{}\" is out of usage — continuing on \"{}\"", this.account_label(&from), this.account_label(&next));
                this.toast(format!("{text}{}", resets(this)), cx);
                this.update_state(cx, |s| s.log_activity(&pane.workspace_id, text, Some(pane.provider.clone())));
                Some(next)
            }) else {
                return;
            };
            let _ = next;
            // Waits until the restarted agent is up: it printed something, then went quiet (at most 30s).
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(30) {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let age = SESSIONS.get(&pane.id).map_or(u64::MAX, |s| s.output_age_ms());
                if age != u64::MAX && age >= 1500 && started.elapsed() > Duration::from_secs(2) {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.type_into(&pane.id, CONTINUE_PROMPT, true, cx);
                this.failover.moving.remove(&pane.id);
            });
        })
        .detach();
    }

    /// A plan ran out (usage key `key`): offers a banked Codex reset, or to carry the work over to
    /// an agent with room.
    pub(super) fn limit_reached(&mut self, key: &str, text: String, resets: i64, cx: &mut Context<Self>) {
        let provider = key.split(':').next().unwrap_or(key);
        if provider == "codex" && resets > 0 {
            return self.toast_action(text, "Use a reset", Command::RedeemReset { key: key.to_string(), credit: None }, cx);
        }
        let target = self.handoff_target(provider, cx);
        let pane = target.as_ref().and_then(|_| self.pane_to_hand_off(provider, cx));
        match (target, pane) {
            (Some(to), Some(pane)) => {
                let name = self.state.read(cx).provider_name(&to);
                self.toast_with_label(text, format!("Continue in {name}"), Command::HandOff { pane, to }, cx);
            }
            _ => self.toast(text, cx),
        }
    }

    /// The installed agent with the most room left (OpenCode has no plan limits, so it's last).
    fn handoff_target(&self, from: &str, cx: &App) -> Option<String> {
        let now = now_ms();
        let s = self.state.read(cx);
        let mut candidates: Vec<(String, f64)> = s.providers.iter().filter(|p| p.installed && p.id != from && p.id != "shell" && p.command.is_some()).filter_map(|p| {
            let key = self.account_for_start(&p.id).map_or_else(|| p.id.clone(), |a| usage_key(&a));
            let left = overall_left(self.usage.snapshots.get(&key), now).unwrap_or(if p.id == "opencode" { 50.0 } else { -1.0 });
            (left >= 10.0).then(|| (p.id.clone(), left))
        }).collect();
        candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
        candidates.into_iter().next().map(|c| c.0)
    }

    /// The pane to hand over: the focused one if it's this agent's, else its most recently busy one.
    fn pane_to_hand_off(&self, provider: &str, cx: &App) -> Option<String> {
        let s = self.state.read(cx);
        let panes: Vec<&Pane> = s.all_panes().filter(|p| p.provider == provider).collect();
        panes.iter().find(|p| s.focused_pane_id.as_deref() == Some(&p.id)).or(panes.iter().find(|p| matches!(p.status, AgentStatus::Working | AgentStatus::NeedsInput))).or(panes.first()).map(|p| p.id.clone())
    }

    /// Opens `to` next to the pane, in the same worktree (or folder), with the task.
    pub(super) fn continue_in(&mut self, id: &str, to: &str, cx: &mut Context<Self>) {
        let Some(pane) = self.state.read(cx).pane(id).cloned() else { return };
        let s = self.state.read(cx);
        let name = s.provider_name(&pane.provider);
        let progress = s.progress_of(id);
        let mut lines = vec![format!("{name} was working on this and hit its usage limit, so you're taking over.")];
        lines.extend(progress.task.as_ref().map(|t| format!("The task: {t}")));
        lines.extend(progress.percent.map(|p| format!("It was about {p}% done{}.", progress.step.as_ref().map_or(String::new(), |s| format!(" (last step: {s})")))));
        lines.push(match &pane.worktree {
            Some(t) => format!("Its work so far is in this folder, on branch {}. Check git status, the diff and recent commits, then continue where it left off.", t.branch),
            None => "Its work so far is in this folder. Check git status and the diff, then continue where it left off.".to_string(),
        });
        let tail = SESSIONS.get(id).map(|s| s.read_text(30)).unwrap_or_default();
        let tail = tail.trim();
        if !tail.is_empty() {
            let chars: Vec<char> = tail.chars().collect();
            lines.push(format!("Its last output:\n{}", chars[chars.len().saturating_sub(3000)..].iter().collect::<String>()));
        }
        let prompt = lines.join("\n\n");
        let to = to.to_string();
        self.update_state(cx, |s| {
            if s.active_workspace_id != pane.workspace_id {
                s.set_active_workspace(&pane.workspace_id);
            }
        });
        let (existing, worktree, cwd) = match pane.worktree.clone() {
            Some(t) => (Some(t), None, None),
            None => (None, Some(false), Some(pane.cwd.clone())),
        };
        // The agent taking over is a thread of its own, beside the one it continues.
        let opts = AddPane { workspace_id: Some(pane.workspace_id.clone()), split_from: Some(pane.id.clone()).filter(|_| !pane.headless), prompt: Some(prompt), existing_worktree: existing, worktree, cwd, outside: pane.outside, mode: pane.outside.then(|| "plan".into()), ..Default::default() };
        if let Err(e) = self.start_session(&to, opts, cx) {
            self.toast(e, cx);
        }
    }

    /// Asks before spending a banked Codex reset of the account behind usage key `key`
    /// (`credit` None: Codex picks which).
    pub(super) fn confirm_reset(&mut self, key: String, credit: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.usage.redeeming.contains(&key) {
            return;
        }
        let now = now_ms();
        let mut detail = if key.contains(':') { format!("Account \"{}\". ", self.account_label(&key)) } else { String::new() };
        detail.push_str("It refills your Codex plan limits right away and can't be undone.");
        if let Some(snapshot) = self.usage.snapshots.get(&key) {
            let left: Vec<String> = snapshot.windows.iter().map(|w| format!("{} {:.0}%", w.label, left_now(w, now))).collect();
            detail.push_str(&format!(" Left now: {}.", left.join(", ")));
        }
        self.confirm("Use a banked reset?", detail, "Use reset", window, cx, move |this, cx| this.redeem_codex_reset(key, credit, cx));
    }

    fn redeem_codex_reset(&mut self, key: String, credit: Option<String>, cx: &mut Context<Self>) {
        if !self.usage.redeeming.insert(key.clone()) {
            return;
        }
        cx.notify();
        let account = key.contains(':').then(|| key.clone());
        cx.spawn(async move |this, cx| {
            let a = account.clone();
            let result = tauri::async_runtime::spawn(winfer_backend::usage::usage_codex_redeem_reset(credit, a)).await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                this.usage.redeeming.remove(&key);
                match result {
                    Ok(outcome) => {
                        if outcome.code == "reset" {
                            // Full again: warn anew next time, and the account can be used again.
                            let prefix = format!("{key}:");
                            this.usage.warned.retain(|id| !id.starts_with(&prefix));
                            this.failover.exhausted.retain(|id| !id.starts_with(&prefix));
                            this.failover.marked.retain(|id| !id.starts_with(&prefix));
                            let id = account.clone().unwrap_or_else(|| default_account("codex"));
                            let _ = backend::background(move || backend_accounts::accounts_clear_exhausted(id));
                            this.reload_accounts(cx);
                        }
                        this.toast(reset_outcome_text(&outcome.code), cx);
                    }
                    Err(e) => this.toast(e, cx),
                }
                this.refresh_one("codex".into(), account, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Claude's banked resets are only offered to its own apps: opens Claude Code's
    /// `/limit-reset` on the account behind usage key `key`.
    pub(super) fn claude_limit_reset(&mut self, key: String, cx: &mut Context<Self>) {
        let account = key.contains(':').then_some(key);
        let title = match &account {
            Some(id) => format!("Limit reset · {}", self.account_label(id)),
            None => "Claude limit reset".into(),
        };
        self.usage.popover = None;
        self.update_state(cx, |s| {
            let pane = s.add_pane("shell", AddPane { prompt: Some("claude /limit-reset".into()), custom_title: Some(title), ..Default::default() });
            if let Some(id) = account
                && let Some(p) = s.pane_mut(&pane)
            {
                p.account_id = Some(id);
            }
            s.settings_open = false;
        });
        cx.notify();
    }

    pub(super) fn reload_accounts(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (parsed, who) = backend::background(|| {
                let list = serde_json::to_value(backend_accounts::accounts_list()).unwrap_or_default();
                let parsed: Vec<Account> = serde_json::from_value(list).unwrap_or_default();
                let who = winfer_core::accounts_sync::who_of(&parsed);
                (parsed, who)
            }).await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.usage.accounts = parsed;
                this.on_own_identities(who);
                cx.notify();
            });
        })
        .detach();
    }

    fn account_call(&mut self, f: impl FnOnce() -> Result<(), String> + Send + 'static, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = backend::background(f).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.toast(e, cx);
                }
                this.reload_accounts(cx);
            });
        })
        .detach();
    }

    /// Opens a terminal that signs the account in (`claude /login`, `codex login`, `agy login`) in its own config dir.
    fn sign_in(&mut self, id: String, label: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let account = id.clone();
            let login = backend::background(move || backend_accounts::accounts_login(account).map(|l| serde_json::to_value(l).unwrap_or_default())).await;
            let _ = this.update(cx, |this, cx| match login.map_err(|e| e.to_string()).and_then(|r| r) {
                Ok(login) => {
                    let command = login["command"].as_str().unwrap_or_default().to_string();
                    let title = format!("Sign in · {label}");
                    this.update_state(cx, |s| {
                        let pane = s.add_pane("shell", AddPane { prompt: Some(command), custom_title: Some(title), ..Default::default() });
                        if !is_default(&id)
                            && let Some(p) = s.pane_mut(&pane)
                        {
                            p.account_id = Some(id.clone());
                        }
                        s.settings_open = false;
                    });
                    this.toast(format!("Sign in to \"{label}\" in the new terminal. Close it when you're done; winfer picks the account up on its own."), cx);
                }
                Err(e) => this.toast(e, cx),
            });
        })
        .detach();
    }

    fn label_input(&mut self, account: &Account, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(input) = self.failover.labels.get(&account.id) {
            return input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).default_value(account.label.clone()));
        let id = account.id.clone();
        cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let label = input.read(cx).value().trim().to_string();
                let current = this.usage.accounts.iter().find(|a| a.id == id).map(|a| a.label.clone());
                if this.failover.renaming.as_deref() == Some(id.as_str()) {
                    this.failover.renaming = None;
                    cx.notify();
                }
                if !label.is_empty() && Some(&label) != current.as_ref() {
                    let id = id.clone();
                    this.account_call(move || backend_accounts::accounts_update(id, Some(label), None), cx);
                }
            }
        })
        .detach();
        self.failover.labels.insert(account.id.clone(), input.clone());
        input
    }

    /// Starts renaming an account in place (the label becomes a field until Enter or a click away).
    fn start_account_rename(&mut self, account: &Account, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.label_input(account, window, cx);
        let label = account.label.clone();
        input.update(cx, |i, cx| {
            i.set_value(label, window, cx);
            i.focus(window, cx);
            i.select_all(window, cx);
        });
        self.failover.renaming = Some(account.id.clone());
        cx.notify();
    }

    pub(super) fn add_account(&mut self, provider: String, cx: &mut Context<Self>) {
        if self.failover.adding {
            return;
        }
        self.failover.adding = true;
        cx.spawn(async move |this, cx| {
            let added = backend::background(move || backend_accounts::accounts_add(provider, String::new()).map(|a| serde_json::to_value(a).unwrap_or_default())).await;
            let _ = this.update(cx, |this, cx| {
                this.failover.adding = false;
                match added.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(a) => {
                        let (id, label) = (a["id"].as_str().unwrap_or_default().to_string(), a["label"].as_str().unwrap_or_default().to_string());
                        this.reload_accounts(cx);
                        this.sign_in(id, label, cx);
                    }
                    Err(e) => this.toast(e, cx),
                }
            });
        })
        .detach();
    }

    /// Settings → Accounts: each agent's sign-ins as a failover chain, used in order as each runs out
    /// (mockups/settings-overhaul/accounts.html).
    pub(super) fn page_accounts(&mut self, c: Colors, window: &mut Window, cx: &mut Context<Self>) -> Div {
        use super::settings_kit::{alpha, badge, badge_icon, mini_switch, page_col, sect};
        use crate::theme::{ICON_SM, ICON_XS, R_SM, SP_1, SP_2, SP_3, SP_4, SP_5, SP_6};
        use super::settings_kit::SECTION_GAP;
        use crate::ui::kit::{Look, button};
        let now = now_ms();
        let mono = crate::fonts::mono(cx);
        let two_note = |icon: IconName, title: &'static str, text: &'static str| div().flex_1().min_w_0().flex().items_start().gap(SP_4).text_size(T_SM)
            .child(div().pt(px(2.0)).text_color(c.subtle).child(Icon::new(icon).size(ICON_SM)))
            .child(div().flex_1().min_w_0().flex().flex_col().child(div().font_weight(FontWeight::MEDIUM).text_color(c.fg).child(title)).child(div().text_color(c.muted).child(text)));
        let mut page = page_col().child(div().mt(SECTION_GAP).flex().gap(px(24.0))
            .child(two_note(IconName::RefreshCw, "Runs out? Next account.", "Agents move down the list and continue their session. WinferCode chats switch right away; terminal panes when the agent stops."))
            .child(two_note(IconName::Users, "Only the sign-in is separate.", "Every account shares sessions, settings and skills with the default sign-in.")));
        let machines: Vec<(String, String)> = crate::connect::get().map(|c| c.status().peers.into_iter().map(|p| (p.peer_id, p.name)).collect()).unwrap_or_default();
        for (pi, provider) in ACCOUNT_PROVIDERS.into_iter().enumerate() {
            let list: Vec<Account> = self.usage.accounts.iter().filter(|a| a.provider == provider).cloned().collect();
            let ids: Vec<String> = list.iter().map(|a| a.id.clone()).collect();
            let name = self.state.read(cx).provider_name(provider);
            let adding = self.failover.adding;
            let live = |a: &Account| a.enabled && a.signed_in && a.exhausted_until.is_none();
            let ready: Vec<String> = list.iter().filter(|a| live(a)).map(|a| a.label.clone()).collect();
            let mut rows = div().flex().flex_col();
            let mut n = 0;
            for (i, account) in list.iter().enumerate() {
                let out = account.exhausted_until.is_some();
                let is_live = live(account);
                if is_live {
                    n += 1;
                }
                // Its place in the order: the one in use filled, the next ones outlined.
                let num = div().size(px(20.0)).flex_shrink_0().flex().items_center().justify_center().rounded_full().font_family(mono.clone()).text_size(T_XS).font_weight(FontWeight::SEMIBOLD)
                    .map(|d| if is_live && n == 1 {
                        d.bg(c.fg).text_color(c.panel)
                    } else if out {
                        d.bg(alpha(c.danger, 0.14)).text_color(c.danger)
                    } else {
                        d.border_1().border_color(c.border_strong).text_color(if is_live { c.muted } else { c.subtle })
                    })
                    .child(if is_live { n.to_string() } else if out { "!".to_string() } else { "–".to_string() });
                // The label, or a field while renaming it.
                let renaming = self.failover.renaming.as_deref() == Some(account.id.as_str());
                let name_line = if renaming {
                    let input = self.label_input(account, window, cx);
                    div().w(px(200.0)).h(px(26.0)).flex().items_center().px(SP_4).rounded(R_SM).border_1().border_color(c.border_strong).child(div().flex_1().min_w_0().child(Input::new(&input).appearance(false).text_size(T_MD)))
                } else {
                    div().truncate().text_size(T_MD).font_weight(FontWeight::MEDIUM).text_color(if account.enabled { c.fg } else { c.muted }).child(account.label.clone())
                };
                let location = if is_default(&account.id) {
                    badge(c.muted, "Default sign-in")
                } else {
                    div().truncate().font_family(mono.clone()).text_size(T_XS).text_color(c.subtle).child(account.dir.split("/accounts/").last().map_or(account.dir.clone(), |d| format!("accounts/{d}")))
                };
                // A copy pushed to another machine that's signed out there.
                let links: Vec<_> = winfer_core::accounts_sync::links().into_iter().filter(|l| l.local == account.id).collect();
                let out_on = signed_out_on(&links, &machines);
                let who = div().w(px(240.0)).flex_shrink_0().min_w_0().flex().flex_col().items_start().gap(SP_1).child(name_line).child(location)
                    .when(!out_on.is_empty(), |d| d.child(div().truncate().text_size(T_XS).text_color(c.warning).child(format!("Signed out on {}", out_on.join(", ")))));

                // What the account can do now: its limits, or why it can't be used.
                let small_btn = |id: String, look: Look| button(c, SharedString::from(id), look).h(px(24.0)).text_size(T_XS);
                let usage = if !account.signed_in {
                    let (sid, slabel) = (account.id.clone(), account.label.clone());
                    div().flex().items_center().gap(SP_4)
                        .child(badge_icon(c.warning, IconName::CircleAlert, "Not signed in"))
                        .when(!is_default(&account.id), |d| d.child(small_btn(format!("signin-{}", account.id), Look::Line).child("Sign in")
                            .on_click(cx.listener(move |this, _, _, cx| this.sign_in(sid.clone(), slabel.clone(), cx)))))
                } else if out {
                    let id = account.id.clone();
                    let resets = account.exhausted_until.filter(|u| *u > 0.0).map_or(String::new(), |u| format!(" · resets in {}", super::usage::duration(u - now)));
                    div().flex().items_center().gap(SP_4)
                        .child(badge(c.danger, format!("Out of usage{resets}")))
                        .child(small_btn(format!("retry-{}", account.id), Look::Ghost).child("Try again now")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let id = id.clone();
                                this.account_call(move || {
                                    backend_accounts::accounts_clear_exhausted(id);
                                    Ok(())
                                }, cx);
                            })))
                } else if let Some(snap) = {
                    let key = usage_key(&account.id);
                    let poll = self.usage.poll.get(&key);
                    self.usage.snapshots.get(&key).filter(|s| !is_snapshot_unusable(s, poll, now) && tightest(Some(s), now).is_some())
                } {
                    let key = usage_key(&account.id);
                    let poll = self.usage.poll.get(&key);
                    let mut windows = page_limits(&snap.windows, now);
                    if windows.is_empty() {
                        windows = tightest(Some(snap), now).into_iter().cloned().collect();
                    }
                    let mut lims = div().flex().flex_col().gap(SP_2);
                    for w in &windows {
                        lims = lims.child(account_limit_with_state(w, is_window_unverified_reset(w, snap, poll, now), now, c));
                    }
                    lims
                } else {
                    let key = usage_key(&account.id);
                    let poll = self.usage.poll.get(&key);
                    let kind = poll.and_then(|p| p.error_kind);
                    let (text, color, tip) = if self.usage.in_flight.contains(&key) {
                        ("Refreshing usage…".to_string(), c.subtle, None)
                    } else if let Some(kind) = kind {
                        let msg = match kind {
                            super::usage::UsageErrorKind::RateLimited => "Rate limited — retrying later",
                            super::usage::UsageErrorKind::AuthExpired => "Sign-in expired — sign in again",
                            super::usage::UsageErrorKind::Transient => "Couldn't refresh usage — retrying",
                        };
                        (msg.to_string(), c.warning, poll.and_then(|p| p.last_error.clone()))
                    } else {
                        ("No usage reported yet".to_string(), c.subtle, None)
                    };
                    let show_sign_in = kind == Some(super::usage::UsageErrorKind::AuthExpired) && !is_default(&account.id);
                    let (sid, slabel) = (account.id.clone(), account.label.clone());
                    div().flex().items_center().gap(SP_4).child(
                        div()
                            .id(SharedString::from(format!("acct-usage-status-{}", account.id)))
                            .text_size(T_SM)
                            .text_color(color)
                            .when_some(tip, |d, tip| d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)))
                            .child(text),
                    ).when(show_sign_in, |d| {
                        d.child(small_btn(format!("reauth-{}", account.id), Look::Line).child("Sign in")
                            .on_click(cx.listener(move |this, _, _, cx| this.sign_in(sid.clone(), slabel.clone(), cx))))
                    })
                };

                // Use earlier, the rest in a menu, and whether it's in the rotation.
                let icon_btn = move |id: String, icon: IconName, tip: &'static str| {
                    div().id(SharedString::from(id)).size(px(24.0)).flex().items_center().justify_center().rounded(R_SM).text_color(c.subtle).cursor_pointer()
                        .hover(move |d| d.bg(c.hover).text_color(c.fg))
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                        .child(Icon::new(icon).size(ICON_SM))
                };
                let up = if i > 0 {
                    let (ids, provider, id) = (ids.clone(), provider.to_string(), account.id.clone());
                    icon_btn(format!("up-{}", account.id), IconName::ArrowUp, "Use earlier")
                        .on_click(cx.listener(move |this, _, _, cx| this.move_account(&provider, &ids, &id, -1, cx)))
                        .into_any_element()
                } else {
                    div().size(px(24.0)).into_any_element()
                };
                let more = {
                    let (acc, ids, provider, machines, linked) = (account.clone(), ids.clone(), provider.to_string(), machines.clone(), links.iter().map(|l| l.peer.clone()).collect::<Vec<_>>());
                    let last = i + 1 >= list.len();
                    icon_btn(format!("more-{}", account.id), IconName::Ellipsis, "More")
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            use super::menu::MenuItem;
                            let mut items = Vec::new();
                            let (a, ids2, p2) = (acc.clone(), ids.clone(), provider.clone());
                            items.push(MenuItem::run("Use later", move |this: &mut Self, _, cx| this.move_account(&p2, &ids2, &a.id, 1, cx)).disabled(last));
                            let a = acc.clone();
                            items.push(MenuItem::run("Rename", move |this: &mut Self, window, cx| this.start_account_rename(&a, window, cx)));
                            if !is_default(&acc.id) {
                                let (sid, slabel) = (acc.id.clone(), acc.label.clone());
                                items.push(MenuItem::run(if acc.signed_in { "Sign in again" } else { "Sign in" }, move |this: &mut Self, _, cx| this.sign_in(sid.clone(), slabel.clone(), cx)));
                            }
                            // Push this sign-in to a paired machine (a server, usually).
                            if acc.signed_in && !machines.is_empty() {
                                items.push(MenuItem::Separator);
                                for (peer, name) in &machines {
                                    let (peer, id) = (peer.clone(), acc.id.clone());
                                    let label = if linked.contains(&peer) { format!("Push to {name} again") } else { format!("Sign in on {name}") };
                                    items.push(MenuItem::run(label, move |this: &mut Self, _, cx| this.push_account(&id, &peer, cx)));
                                }
                            }
                            if !is_default(&acc.id) {
                                let (rid, rlabel) = (acc.id.clone(), acc.label.clone());
                                items.push(MenuItem::Separator);
                                items.push(MenuItem::run("Remove account…", move |this: &mut Self, window, cx| {
                                    let id = rid.clone();
                                    this.confirm("Remove account", format!("Remove \"{rlabel}\"? Its sign-in is deleted; sessions and settings stay."), "Remove", window, cx, move |this, cx| {
                                        this.account_call(move || backend_accounts::accounts_remove(id), cx);
                                    });
                                }).danger());
                            }
                            this.open_menu(e.position, Some(acc.label.clone()), items, cx);
                        }))
                };
                let (tid, enabled) = (account.id.clone(), account.enabled);
                let rotation = div().id(SharedString::from(format!("enable-{}", account.id))).cursor_pointer()
                    .tooltip(move |window, cx| Tooltip::new(if enabled { "In rotation: used when the ones above run out" } else { "Out of rotation: skipped when switching accounts" }).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = tid.clone();
                        this.account_call(move || backend_accounts::accounts_update(id, None, Some(!enabled)), cx);
                    }))
                    .child(mini_switch(c, enabled));
                // Its own memory; labelled, as the switch beside it is about the rotation.
                let memory = account.memory.map(|on| {
                    let id = account.id.clone();
                    div().id(SharedString::from(format!("memory-{}", account.id))).flex_shrink_0().flex().items_center().gap(SP_3).cursor_pointer()
                        .tooltip(move |window, cx| Tooltip::new(if on { "Keeps notes from its sessions and reads them in later ones. Turning it off applies to new sessions; the notes stay." } else { "Neither keeps notes from its sessions nor reads earlier ones. Turning it on applies to new sessions." }).build(window, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let id = id.clone();
                            this.account_call(move || backend_accounts::set_memory(&id, !on), cx);
                        }))
                        .child(div().text_size(T_XS).text_color(c.subtle).child("Memory"))
                        .child(mini_switch(c, on))
                });
                rows = rows.child(
                    div().flex().items_center().gap(SP_6).min_h(px(62.0)).py(SP_4).border_b_1().border_color(c.border)
                        .when(!account.enabled, |d| d.opacity(0.6))
                        .child(num)
                        .child(who)
                        .child(div().flex_1().min_w_0().child(usage))
                        .children(memory)
                        .child(div().flex_shrink_0().flex().items_center().gap(SP_2).pl(SP_4).child(up).child(more).child(div().w(SP_3)).child(rotation)),
                );
            }
            if list.is_empty() {
                rows = rows.child(div().py(SP_5).text_size(T_SM).text_color(c.subtle).child("No accounts yet. Add one to sign in with another login."));
            } else {
                let footer = if ready.is_empty() {
                    div().text_color(c.warning).child("No account has usage left — agents wait for the first reset.")
                } else {
                    let rest = if ready.len() > 1 { format!(", then {}", ready[1..].join(", ")) } else { String::new() };
                    div().flex().gap_1().child("Now using").child(div().font_weight(FontWeight::MEDIUM).text_color(c.muted).child(ready[0].clone())).child(rest)
                };
                rows = rows.child(div().flex().items_center().gap(SP_3).pt(SP_5).text_size(T_XS).text_color(c.subtle)
                    .child(Icon::new(IconName::CornerDownRight).size(ICON_XS))
                    .child(footer));
            }
            if let Some(shared) = self.shared_account_rows(provider, now, c) {
                rows = rows.child(shared);
            }
            let add_provider = provider.to_string();
            let hint = if list.len() == 1 && ready.is_empty() && list.iter().all(|a| !a.signed_in) {
                "1 account · not signed in".to_string()
            } else {
                format!("{} account{} · {} ready", list.len(), if list.len() == 1 { "" } else { "s" }, ready.len())
            };
            let right = div().flex().items_center().gap(SP_3)
                .when(pi == 0, |d| d.child(button(c, "accounts-refresh", Look::Ghost).child(Icon::new(IconName::RefreshCw).size(ICON_XS)).child("Refresh usage").on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_usage_manual(cx);
                }))))
                .child(button(c, SharedString::from(format!("add-{provider}")), Look::Line).when(adding, |d| d.opacity(0.5)).child(Icon::new(IconName::Plus).size(ICON_XS)).child(if adding { "Adding…" } else { "Add account" })
                    .when(!adding, |d| d.on_click(cx.listener(move |this, _, _, cx| this.add_account(add_provider.clone(), cx)))));
            let lead = div().size(px(18.0)).flex().items_center().justify_center().child(crate::ui::code_pickers::mark(c, provider, 15.0, 1.0));
            page = page.child(sect(c, &name).lead(lead).hint(hint).right(right).child(rows));
        }
        // Paired machines: what's signed in where.
        if let Some(machines) = self.machines_section(c, cx) {
            page = page.child(machines);
        }
        if let Some(git) = self.git_section(c, cx) {
            page = page.child(git);
        }
        page
    }

    /// Moves an account `by` places in its provider's order.
    fn move_account(&mut self, provider: &str, ids: &[String], id: &str, by: isize, cx: &mut Context<Self>) {
        let mut next = ids.to_vec();
        let Some(from) = next.iter().position(|x| x == id) else { return };
        let to = from as isize + by;
        if to < 0 || to as usize >= next.len() {
            return;
        }
        next.remove(from);
        next.insert(to as usize, id.to_string());
        let provider = provider.to_string();
        self.account_call(move || backend_accounts::accounts_reorder(provider, next), cx);
    }

    /// Settings → Accounts → Other machines: each paired machine, how many of the sign-ins here
    /// it has (kept in step), and a button that sends it all of them.
    fn machines_section(&mut self, c: Colors, cx: &mut Context<Self>) -> Option<super::settings_kit::Sect> {
        use super::settings_kit::{badge, orow, rows, sect};
        use crate::theme::{ICON_XS, SP_3};
        use crate::ui::kit::{Look, button};
        let connect = crate::connect::get()?;
        // (id, name, server, online)
        let peers: Vec<(String, String, bool, bool)> = connect.peers().into_iter().map(|p| {
            let up = connect.is_up(&p.peer_id);
            (p.peer_id, p.name, p.kind == winfer_connect::pairing::Kind::Server, up)
        }).collect();
        if peers.is_empty() {
            return None;
        }
        let links = winfer_core::accounts_sync::links();
        let signed_in: Vec<&Account> = self.usage.accounts.iter().filter(|a| a.signed_in).collect();
        let mut list = rows(c);
        for (peer_id, peer_name, server, up) in peers {
            let sending = self.push_in_flight(&peer_id);
            let mine: Vec<&winfer_core::accounts_sync::Link> = links.iter().filter(|l| l.peer == peer_id).collect();
            // What can go there: signed in here and not a copy that machine sent us.
            let total = signed_in.iter().filter(|a| !mine.iter().any(|l| l.received && l.local == a.id)).count();
            let synced = signed_in.iter().filter(|a| mine.iter().any(|l| !l.received && !l.out_there && l.local == a.id)).count();
            let out_there = mine.iter().filter(|l| !l.received && l.out_there).count();
            let (status, color, icon) = if !up {
                ("Offline".to_string(), c.subtle, None)
            } else if sending {
                ("Sending sign-ins…".to_string(), c.muted, Some(IconName::Upload))
            } else if out_there > 0 {
                (format!("Signed out of {out_there} there · sync again to fix"), c.warning, Some(IconName::TriangleAlert))
            } else if synced == 0 {
                ("No sign-ins from here yet".to_string(), c.muted, None)
            } else if synced >= total {
                (format!("All {synced} sign-in{} kept in step", if synced == 1 { "" } else { "s" }), c.muted, Some(IconName::CircleCheck))
            } else {
                (format!("{synced} of {total} sign-ins kept in step"), c.muted, Some(IconName::RefreshCw))
            };
            let done = up && synced >= total && total > 0 && out_there == 0;
            let (label, look) = if sending || !up {
                (if sending { "Sending…".to_string() } else { format!("Sync {total} sign-in{}", if total == 1 { "" } else { "s" }) }, Look::Line)
            } else if done {
                ("Sync again".to_string(), Look::Line)
            } else {
                (format!("Sync {total} sign-in{}", if total == 1 { "" } else { "s" }), Look::Primary)
            };
            let enabled = up && !sending && total > 0;
            let pid = peer_id.clone();
            let sync = button(c, SharedString::from(format!("sync-signins-{peer_id}")), look).child(label)
                .when(!enabled, |d| d.opacity(0.45).cursor_default())
                .when(enabled, |d| d.on_click(cx.listener(move |this, _, _, cx| this.push_accounts(None, &pid, None, cx))));
            let sub = div().flex().items_center().gap(SP_3).text_color(color).when_some(icon, |d, i| d.child(Icon::new(i).size(ICON_XS))).child(status);
            // Each agent signed in here: lit when its sign-in is kept in step there.
            let marks = div().flex().items_center().gap(px(6.0)).children(signed_in.iter().filter(|a| !mine.iter().any(|l| l.received && l.local == a.id)).map(|a| {
                let on = mine.iter().any(|l| !l.received && !l.out_there && l.local == a.id);
                let tip = format!("{} · {}", a.label, if on { "kept in step there" } else { "not there yet" });
                div().id(SharedString::from(format!("sync-mark-{peer_id}-{}", a.id))).relative()
                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                    .child(crate::ui::code_pickers::mark(c, &a.provider, 14.0, if on { 1.0 } else { 0.3 }))
                    .when(on, |d| d.child(div().absolute().right(px(-3.0)).bottom(px(-3.0)).size(px(8.0)).rounded_full().border_1().border_color(c.panel).bg(c.success)))
            }));
            let tile = match self.machine_view(&peer_id) {
                Some(m) => super::machines::tile(c, &m, 28.0),
                None => super::machines::device_tile(c, super::machines::machine_icon(None, &peer_name, server), None, 28.0),
            };
            list = list.child(orow(c, Some(tile.into_any_element()), peer_name, None)
                .when(server, |r| r.badge(badge(c.muted, "Server")))
                .sub_el(sub)
                .dim(!up)
                .right(marks)
                .right(sync));
        }
        let foot = div().flex().items_center().gap(SP_3).text_size(T_XS).text_color(c.subtle)
            .child(Icon::new(IconName::Lock).size(ICON_XS))
            .child("Sent end-to-end encrypted. The machine can use these sign-ins, so only sync to machines you trust.");
        Some(sect(c, "Other machines").hint("Sign them in with your accounts here; refreshes flow both ways.").child(list).child(foot))
    }

    pub(super) fn refresh_all_usage(&mut self, cx: &mut Context<Self>) {
        self.refresh_usage_manual(cx);
    }
}

pub fn reset_outcome_text(code: &str) -> String {
    match code {
        "reset" => "Codex limits reset — full again.".into(),
        "nothing_to_reset" => "Nothing to reset: Codex's limits aren't used. The reset was kept.".into(),
        "no_credit" => "No Codex reset available.".into(),
        "already_redeemed" => "That reset was already used.".into(),
        other => format!("Codex answered “{other}”."),
    }
}

/// Names of the machines where a pushed copy of this sign-in is signed out.
fn signed_out_on(links: &[winfer_core::accounts_sync::Link], machines: &[(String, String)]) -> Vec<String> {
    links.iter().filter(|l| l.out_there).filter_map(|l| machines.iter().find(|(p, _)| *p == l.peer).map(|(_, n)| n.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::{UsageWindow, is_limit_message, page_limits};

    #[test]
    fn limit_messages_from_each_cli() {
        assert!(is_limit_message("claude", "⎿ You've hit your limit · resets 5pm"));
        assert!(is_limit_message("claude", "You've hit your 5-hour limit · resets 1:30am (Europe/Berlin)"));
        assert!(is_limit_message("claude", "You've hit your weekly limit"));
        assert!(is_limit_message("codex", "■ Usage limit reached. Try again later."));
        assert!(is_limit_message("claude", "Weekly limit reached"));
        assert!(!is_limit_message("claude", "Checking the rate limiter code"));
        assert!(is_limit_message("agy", "Individual quota reached. Resets in 73h57m49s."));
        assert!(!is_limit_message("agy", "Checking the quota code") && !is_limit_message("claude", "Third-party quota reached"));
    }

    #[test]
    fn the_page_shows_antigravitys_quotas_apart() {
        let w = |kind: &str, label: &str, used: f64| UsageWindow { kind: kind.into(), label: label.into(), used_percent: used, resets_at: None };
        let shown = |ws: &[UsageWindow]| page_limits(ws, 0.0).into_iter().map(|w| (w.label, w.used_percent)).collect::<Vec<_>>();
        let agy = [w("week-0", "Weekly (Gemini Models)", 20.0), w("session-0", "5-hour (Gemini Models)", 60.0), w("week-1", "Weekly (Claude and GPT Models)", 90.0), w("session-1", "5-hour (Claude and GPT Models)", 5.0)];
        assert_eq!(shown(&agy), [("Gemini".to_string(), 60.0), ("Other".to_string(), 90.0)]);
        assert_eq!(shown(&[w("session", "5-hour", 1.0), w("week", "Weekly", 2.0), w("month-credit", "Credits", 3.0)]), [("5-hour".to_string(), 1.0), ("Weekly".to_string(), 2.0)]);
    }
}
