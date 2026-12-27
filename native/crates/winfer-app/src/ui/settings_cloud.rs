//! Settings → Integrations → Hetzner and Vultr, and the `cloud_servers` tool: servers for agents,
//! which `winfer_core::cloud` orders, sets up and deletes. Agents order them; the page connects the
//! account and shows what there is. They cost money and get the user's sign-ins and git logins, so
//! an order asks the user first, naming both, and so does a deletion.

use super::commands::{Toast, ToastKind};
use super::connect_ui::ToolOutcome;
use super::settings_integrations::Health;
use super::settings_kit::{badge, banner, empty_state, field, loading, note, orow, page_col, rows, sect, srow};
use super::settings_system::{Look, button};
use super::*;
use crate::theme::{SP_3, SP_4, T_SM};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use winfer_core::cloud::api::{Offers, Provider};
use winfer_core::cloud::{self, MOST, Order, Server};
use winfer_core::git_logins::{self, Login};
use winfer_core::winfer_os::Installed;

pub(super) const TOOL: &str = "cloud_servers";
/// Older than this, a page that's opened asks the provider again.
const FRESH: Duration = Duration::from_secs(60);

/// What one provider's page shows.
#[derive(Default)]
struct Shop {
    servers: Option<Result<Vec<Server>, String>>,
    /// Secrets of the user's that look like this provider's key.
    secrets: Vec<String>,
    asked: Option<Instant>,
    loading: bool,
    connecting: bool,
    /// Why connecting or disconnecting failed.
    problem: Option<String>,
}

#[derive(Default)]
pub(super) struct CloudUi {
    hetzner: Shop,
    vultr: Shop,
    /// The servers being made: name, what's being done, since when.
    now: Vec<(String, String, Instant)>,
    /// How it went with those made before, by name.
    last: Vec<(String, Result<String, String>)>,
    deleting: Vec<String>,
    /// The user is being asked about one; the next question waits for that.
    asking: bool,
}

impl CloudUi {
    fn shop(&mut self, p: Provider) -> &mut Shop {
        match p {
            Provider::Hetzner => &mut self.hetzner,
            Provider::Vultr => &mut self.vultr,
        }
    }

    fn status(&self) -> String {
        let mut lines: Vec<String> = self.now.iter().map(|(name, step, since)| format!("Making {name}: {step} ({} s so far).", since.elapsed().as_secs())).collect();
        lines.extend(self.last.iter().filter(|(name, _)| !self.making(name)).map(|(name, result)| match result {
            Ok(done) => done.clone(),
            Err(e) => format!("{name} failed: {e}"),
        }));
        if lines.is_empty() {
            return "Nothing was made since winfer started; action list shows the servers there are.".into();
        }
        lines.join("\n")
    }

    fn making(&self, name: &str) -> bool {
        self.now.iter().any(|n| n.0 == name)
    }
}

/// Each server has its own toast.
fn toast_key(name: &str) -> String {
    format!("cloud-server-{name}")
}

/// The pages' key fields, by provider.
pub(super) struct Inputs {
    keys: [Entity<InputState>; 2],
}

impl Inputs {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Root>) -> Self {
        let keys = Provider::ALL.map(|_| cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("API key")));
        for input in &keys {
            cx.subscribe(input, |_, _, _: &InputEvent, cx| cx.notify()).detach();
        }
        Self { keys }
    }
}

fn index(p: Provider) -> usize {
    Provider::ALL.iter().position(|x| *x == p).unwrap_or(0)
}

pub(super) fn health(p: Provider) -> Health {
    if cloud::get().connected(p) { Health::Connected } else { Health::New }
}

pub(super) fn tool() -> Value {
    json!({"name": TOOL, "description": "Servers for agents at the user's Hetzner or Vultr account (Settings → Integrations connects it): Debian 13 with WinferOS, paired with this winfer and signed in with the user's Claude, Codex and git logins, so agents can work there at once. They cost money from the order until they're deleted. list: the servers winfer made, with prices. options: a provider's sizes, locations and prices. create: orders one, sets it up, pairs it and sends the logins; the user is shown the price and the logins and has to agree, there's a limit to how many there may be, it takes two to four minutes, several can be made at the same time, and you're told here when each is ready. set_up: finishes one whose setup failed, or updates one and sends the logins again (the user has to agree). delete: deletes one with everything on it (the user has to agree). status: how far the ones being made are. Only order one when the user wants a server, and offer to delete it when it's no longer needed.", "inputSchema": {"type": "object", "properties": {
        "action": {"type": "string", "enum": ["list", "options", "create", "set_up", "delete", "status"]},
        "provider": {"type": "string", "enum": ["hetzner", "vultr"], "description": "Needed for options, create, set_up and delete, unless only one is connected"},
        "name": {"type": "string", "description": "For create, set_up and delete: the server's name (letters, digits, dashes)"},
        "size": {"type": "string", "description": "For create: a size from options (default: the cheapest with 4 GB of memory)"},
        "place": {"type": "string", "description": "For create: a location from options (default: the cheapest)"},
    }, "required": ["action"]}})
}

fn list_text(servers: &[Server], limit: u32) -> String {
    if servers.is_empty() {
        return format!("No servers. Up to {limit} are allowed.");
    }
    let mut out = format!("{} of {limit} allowed servers:", servers.len());
    for s in servers {
        let state = match (s.ready, s.running) {
            (false, _) => "setup not finished",
            (true, true) => "running",
            (true, false) => "not running (still costs money)",
        };
        out.push_str(&format!("\n- {} at {}: {state}, {}, {} in {}{}", s.name, s.provider.name(), s.ip.as_deref().unwrap_or("no address yet"), s.size, s.place, if s.price.is_empty() { String::new() } else { format!(", {}", s.price) }));
    }
    out
}

fn options_text(p: Provider, o: &Offers) -> String {
    let mut out = format!("{}, prices per month in {}{}:", p.name(), o.currency, if o.taxed { " with tax" } else { " plus tax" });
    for s in &o.sizes {
        // Places mostly cost the same: name them together.
        let mut by_price: Vec<(String, Vec<&str>)> = Vec::new();
        for price in &s.prices {
            let text = o.money(price.monthly, 2);
            match by_price.iter_mut().find(|(t, _)| *t == text) {
                Some((_, places)) => places.push(&price.place),
                None => by_price.push((text, vec![&price.place])),
            }
        }
        let prices = by_price.iter().map(|(t, l)| format!("{t} in {}", l.join(", "))).collect::<Vec<_>>().join("; ");
        out.push_str(&format!("\n- {} ({}): {prices}", s.id, s.label()));
    }
    out.push_str("\nLocations: ");
    out.push_str(&o.places.iter().map(|l| format!("{} = {}", l.id, l.label)).collect::<Vec<_>>().join("; "));
    out
}

/// What the agent that asked is told at the end.
fn made_text(done: &Installed, sent: &Result<String, String>) -> String {
    let mut out = done.summary();
    if done.paired.is_err() {
        return out;
    }
    match sent {
        Ok(text) if text.is_empty() => {}
        Ok(text) => out.push_str(&format!(" {text}")),
        Err(e) => out.push_str(&format!(" Not everything arrived: {e} Action set_up sends the logins again.")),
    }
    out.push_str(" new_remote_workspace opens a project there, spawn_remote_agent starts an agent in it.");
    out
}

/// The provider an agent means.
fn provider(a: &Value, connected: &[Provider]) -> Result<Provider, String> {
    match (a["provider"].as_str().filter(|p| !p.is_empty()), connected) {
        (Some(id), _) => Provider::from_id(id).ok_or(format!("There's no provider “{id}”: hetzner or vultr.")),
        (None, [one]) => Ok(*one),
        (None, []) => Err("Neither Hetzner nor Vultr is connected. The user can do that in Settings → Integrations.".into()),
        (None, _) => Err("Say which provider: hetzner or vultr.".into()),
    }
}

/// Who wants something, and hears how it went.
#[derive(Clone)]
enum By {
    User,
    Agent { call: String, who: String, pane: String },
}

impl By {
    fn answer(&self, ok: bool, text: String) {
        if let By::Agent { call, .. } = self {
            super::agent_api::respond(call, ok, text);
        }
    }

    fn title(&self, user: &str, agent: &str) -> String {
        match self {
            By::User => user.to_string(),
            By::Agent { who, .. } => format!("{who} wants to {agent}"),
        }
    }
}

/// What a server gets so that agents can work there: copies of the sign-ins here, kept in step.
#[derive(Default)]
struct Logins {
    /// Account, its name as the user knows it, and its agent.
    accounts: Vec<(String, String, String)>,
    git: Vec<Login>,
}

impl Logins {
    /// The agents WinferOS comes with.
    const AGENTS: [(&str, &str); 2] = [("claude", "Claude"), ("codex", "Codex")];

    /// Slow: asks git and the GitHub CLI.
    fn find(repos: &[String]) -> Self {
        let accounts = winfer_backend::accounts::accounts_list().into_iter().filter(|e| e.signed_in)
            .filter_map(|e| Some((e.account.id, e.account.label, Self::AGENTS.iter().find(|a| a.0 == e.account.provider)?.0.to_string()))).collect();
        Self { accounts, git: git_logins::find(repos) }
    }

    /// For the question to the user.
    fn text(&self) -> String {
        let agent = |id: &str| Self::AGENTS.iter().find(|a| a.0 == id).map_or("", |a| a.1);
        let mut lines: Vec<String> = self.accounts.iter().map(|(_, label, provider)| format!("• {}: {label}", agent(provider))).collect();
        lines.extend(self.git.iter().map(|l| format!("• Git: {}", l.label())));
        if lines.is_empty() {
            return "There are no Claude, Codex or git logins here to send along.".into();
        }
        format!("It gets these logins, kept in step with this machine until it's deleted or unpaired:\n{}", lines.join("\n"))
    }
}

/// What's asked for, before the user agreed.
enum Want {
    New { name: String, size: Option<String>, place: Option<String> },
    Again(String),
}

enum Job {
    Create(Order),
    SetUp(Provider, String),
}

impl Job {
    fn name(&self) -> &str {
        match self {
            Job::Create(o) => &o.name,
            Job::SetUp(_, name) => name,
        }
    }
}

impl Root {
    pub(super) fn cloud_tool(&mut self, call: &str, a: &Value, who: &str, pane: &str, window: &mut Window, cx: &mut Context<Self>) -> ToolOutcome {
        let action = a["action"].as_str().unwrap_or_default();
        if action == "status" {
            return ToolOutcome::Done(Ok(self.cloud.status()));
        }
        let by = By::Agent { call: call.to_string(), who: who.to_string(), pane: pane.to_string() };
        if action == "list" {
            crate::backend::background(move || match cloud::get().all_servers() {
                Ok(s) => by.answer(true, list_text(&s, cloud::get().limit())),
                Err(e) => by.answer(false, e),
            });
            return ToolOutcome::Later;
        }
        if !matches!(action, "options" | "create" | "set_up" | "delete") {
            return ToolOutcome::Done(Err(format!("Unknown action “{action}”: list, options, create, set_up, delete or status.")));
        }
        let connected: Vec<Provider> = Provider::ALL.into_iter().filter(|p| cloud::get().connected(*p)).collect();
        let p = match provider(a, &connected) {
            Ok(p) => p,
            Err(e) => return ToolOutcome::Done(Err(e)),
        };
        let text = |key: &str| a[key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        if action == "options" {
            crate::backend::background(move || match cloud::get().offers(p) {
                Ok(o) => by.answer(true, options_text(p, &o)),
                Err(e) => by.answer(false, e),
            });
            return ToolOutcome::Later;
        }
        let Some(name) = text("name") else {
            return ToolOutcome::Done(Err("Say the server's name.".into()));
        };
        if action == "delete" {
            self.ask_delete_server(p, name, by, window, cx);
            return ToolOutcome::Later;
        }
        // Pairing would turn it on, which is up to the user.
        let want = if action == "set_up" { Want::Again(name) } else { Want::New { name, size: text("size"), place: text("place") } };
        if !winfer_core::connect::get().is_some_and(|c| c.status().enabled) {
            return ToolOutcome::Done(Err("Winfer Connect is off, and winfer reaches its servers through it. Ask the user to turn it on (Settings → WinferConnect).".into()));
        }
        self.ask_server(p, want, by, window, cx);
        ToolOutcome::Later
    }

    /// Shows what the server costs and which logins it gets, and orders it or sets it up (again)
    /// once the user has agreed. Others may be in the making; only the questions come one by one.
    fn ask_server(&mut self, p: Provider, want: Want, by: By, window: &mut Window, cx: &mut Context<Self>) {
        let repos = self.git_repos(cx);
        cx.spawn_in(window, async move |this, cx| {
            loop {
                match this.update(cx, |this, _| std::mem::replace(&mut this.cloud.asking, true)) {
                    Ok(false) => break,
                    Ok(true) => cx.background_executor().timer(Duration::from_millis(300)).await,
                    Err(_) => return,
                }
            }
            let quote = crate::backend::background(move || {
                let (job, about) = match want {
                    Want::New { name, size, place } => {
                        let (order, about) = cloud::get().quote(p, &name, size.as_deref(), place.as_deref())?;
                        (Job::Create(order), format!("{about}\n\nIt's billed to your {} account.", p.name()))
                    }
                    Want::Again(name) if cloud::get().servers(p)?.iter().any(|s| s.name == name) => {
                        let about = format!("{name} gets the newest WinferOS; work there stays.");
                        (Job::SetUp(p, name), about)
                    }
                    Want::Again(name) => return Err(format!("There's no server named {name} at {} that winfer made.", p.name())),
                };
                Ok((job, about, Logins::find(&repos)))
            })
            .await
            .unwrap_or_else(|_| Err("winfer couldn't look that up.".into()));
            let (job, about, logins) = match quote {
                Ok(q) => q,
                Err(e) => {
                    by.answer(false, e.clone());
                    let _ = this.update(cx, |this, cx| {
                        this.cloud.asking = false;
                        if matches!(by, By::User) {
                            this.toast_err("Can't set that server up", e, cx);
                        }
                        cx.notify();
                    });
                    return;
                }
            };
            let (title, ok) = match &job {
                Job::Create(_) => (by.title("Order this server?", "order a server"), "Order"),
                Job::SetUp(_, name) => (by.title(&format!("Set {name} up again?"), &format!("set {name} up again")), "Set up"),
            };
            let detail = format!("{about} winfer puts WinferOS on it and pairs it with this machine, which turns on Winfer Connect if it's off. Agents there can do anything on it.\n\n{}", logins.text());
            let asked = cx.update(|window, cx| window.prompt(PromptLevel::Warning, &title, Some(&detail), &[PromptButton::Ok(ok.into()), PromptButton::Cancel("Cancel".into())], cx));
            let yes = match asked {
                Ok(answer) => answer.await == Ok(0),
                Err(_) => false,
            };
            let _ = this.update(cx, |this, cx| {
                this.cloud.asking = false;
                cx.notify();
                if !yes {
                    return by.answer(false, "The user didn't agree. Nothing was ordered or changed.".into());
                }
                let pane = match &by {
                    By::User => None,
                    By::Agent { pane, .. } => Some(pane.clone()),
                };
                match this.make_server(job, logins, pane, cx) {
                    Ok(()) => by.answer(true, format!("The user agreed. {about} It's being set up now, which takes two to four minutes; you'll be told here when it's ready. The logins are sent as part of it. Until then, go on with other work.")),
                    Err(e) => {
                        by.answer(false, e.clone());
                        if matches!(by, By::User) {
                            this.toast_err("Can't set that server up now", e, cx);
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// In the background, with everything agents need there; `pane`'s agent is told how it went.
    fn make_server(&mut self, job: Job, logins: Logins, pane: Option<String>, cx: &mut Context<Self>) -> Result<(), String> {
        if self.cloud.making(job.name()) {
            return Err(format!("{} is being set up already.", job.name()));
        }
        enum News {
            Step(String),
            Over(Result<Installed, String>),
        }
        let name = job.name().to_string();
        self.server_step(&name, "Starting".into(), cx);
        let (tx, news) = async_channel::unbounded();
        crate::backend::background(move || {
            let mut step = |s: &str| {
                let _ = tx.try_send(News::Step(s.to_string()));
            };
            let result = match &job {
                Job::Create(order) => cloud::get().create(order, &mut step),
                Job::SetUp(p, name) => cloud::get().set_up(*p, name, &mut step),
            };
            let _ = tx.try_send(News::Over(result));
        });
        cx.spawn(async move |this, cx| {
            let mut result = Err("Its setup stopped without a word.".to_string());
            while let Ok(n) = news.recv().await {
                match n {
                    News::Step(step) => {
                        let _ = this.update(cx, |this, cx| this.server_step(&name, step, cx));
                    }
                    News::Over(r) => result = r,
                }
            }
            let mut sent = Ok(String::new());
            if let Ok(done) = &mut result
                && done.paired.is_ok()
            {
                let _ = this.update(cx, |this, cx| this.server_step(&name, "Sending your logins".into(), cx));
                let agents: Vec<String> = logins.accounts.iter().map(|a| a.2.clone()).collect();
                sent = Self::give_logins(&this, &name, logins, cx).await;
                // What didn't arrive is said once, by `sent`.
                done.signed_out.retain(|a| !agents.contains(a));
            }
            let _ = this.update(cx, |this, cx| this.server_made(&name, result, sent, pane, cx));
        })
        .detach();
        Ok(())
    }

    /// Sends the logins the user agreed to; what came of it. A new machine may still be busy, so
    /// what fails is tried a second time.
    async fn give_logins(this: &WeakEntity<Self>, name: &str, logins: Logins, cx: &mut AsyncApp) -> Result<String, String> {
        let unreachable = || format!("{name} couldn't be reached to send your logins.");
        let mut peer = None;
        for _ in 0..90 {
            peer = winfer_core::connect::get().and_then(|c| c.peers().into_iter().find(|p| p.name == name && c.is_up(&p.peer_id))).map(|p| p.peer_id);
            if peer.is_some() {
                break;
            }
            cx.background_executor().timer(Duration::from_secs(1)).await;
        }
        let peer = peer.ok_or_else(unreachable)?;
        // One at a time, so each says for itself whether it arrived; None: the git logins.
        let mut parts: Vec<Option<String>> = logins.accounts.into_iter().map(|a| Some(a.0)).collect();
        if !logins.git.is_empty() {
            parts.push(None);
        }
        let (mut good, mut bad) = (Vec::new(), Vec::new());
        for part in parts {
            let mut last = (false, unreachable());
            for _ in 0..2 {
                let (call, answer) = super::agent_api::answer_here();
                let (to, part, git) = (peer.clone(), part.clone(), logins.git.clone());
                let asked = this.update(cx, |this, cx| match part {
                    Some(account) => this.push_accounts(Some(vec![account]), &to, Some(call), cx),
                    None => this.send_git_logins(&to, Some(git), false, Some(call), cx),
                });
                if asked.is_err() {
                    return Err(unreachable());
                }
                last = answer.recv().await.unwrap_or_else(|_| (false, unreachable()));
                if last.0 {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
            let text = format!("{}.", last.1.trim_end_matches('.'));
            if last.0 { good.push(text) } else { bad.push(text) }
        }
        if bad.is_empty() { Ok(good.join(" ")) } else { Err(bad.join(" ")) }
    }

    fn server_step(&mut self, name: &str, step: String, cx: &mut Context<Self>) {
        self.toast_progress(toast_key(name), format!("Server {name}: {step}"), cx);
        // It's in the provider's list from here on.
        if step.starts_with("Waiting") {
            self.reload_clouds(cx);
        }
        match self.cloud.now.iter_mut().find(|n| n.0 == name) {
            Some(n) => n.1 = step,
            None => self.cloud.now.push((name.to_string(), step, Instant::now())),
        }
    }

    /// `sent`: how it went with the logins.
    fn server_made(&mut self, name: &str, result: Result<Installed, String>, sent: Result<String, String>, pane: Option<String>, cx: &mut Context<Self>) {
        self.cloud.now.retain(|n| n.0 != name);
        match &result {
            Ok(done) => {
                let toast = Toast::new(ToastKind::Success, format!("The server {name} is ready")).keyed(toast_key(name));
                let toast = match (&done.paired, &sent) {
                    (Err(e), _) => toast.detail(format!("Not paired yet: {e}")),
                    (_, Err(e)) => toast.detail(format!("{e} “Set up again” sends them once more.")),
                    _ => toast,
                };
                self.push_toast(toast.action("Show machines", Command::Settings(Some("connect".into()))), cx);
            }
            Err(e) => self.toast_update(toast_key(name), ToastKind::Error, format!("The server {name} isn't ready"), Some(e.clone()), cx),
        }
        let result = result.map(|done| made_text(&done, &sent));
        if let Some(pane) = pane {
            let text = match &result {
                Ok(text) => format!("[winfer] {text}"),
                Err(e) => format!("[winfer] The server {name} isn't ready: {e}"),
            };
            self.agent_told(pane, text, cx);
        }
        self.cloud.last.retain(|l| l.0 != name);
        self.cloud.last.push((name.to_string(), result));
        self.reload_clouds(cx);
    }

    fn ask_delete_server(&mut self, p: Provider, name: String, by: By, window: &mut Window, cx: &mut Context<Self>) {
        let title = by.title(&format!("Delete the server {name}?"), &format!("delete the server {name}"));
        let detail = format!("{} deletes it with everything on it, and it stops costing money. Work there that wasn't pushed is lost. This can't be undone.", p.name());
        let answer = window.prompt(PromptLevel::Warning, &title, Some(&detail), &[PromptButton::Ok("Delete".into()), PromptButton::Cancel("Keep".into())], cx);
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return by.answer(false, "The user didn't agree. The server is still there.".into());
            }
            let _ = this.update(cx, |this, cx| {
                this.cloud.deleting.push(name.clone());
                this.toast_progress(toast_key(&name), format!("Deleting the server {name}"), cx);
            });
            let gone = name.clone();
            let result = crate::backend::background(move || cloud::get().delete(p, &gone)).await.unwrap_or_else(|_| Err("winfer couldn't delete it.".into()));
            match &result {
                Ok(()) => by.answer(true, format!("{name} is deleted.")),
                Err(e) => by.answer(false, e.clone()),
            }
            let _ = this.update(cx, |this, cx| {
                this.cloud.deleting.retain(|d| *d != name);
                match result {
                    Ok(()) => {
                        this.cloud.last.retain(|l| l.0 != name);
                        this.toast_update(toast_key(&name), ToastKind::Success, format!("The server {name} is deleted"), None, cx);
                    }
                    Err(e) => this.toast_update(toast_key(&name), ToastKind::Error, format!("Couldn't delete {name}: it may still cost money"), Some(e), cx),
                }
                this.reload_clouds(cx);
            });
        })
        .detach();
    }

    fn reload_clouds(&mut self, cx: &mut Context<Self>) {
        for p in Provider::ALL {
            // Pages that were never opened ask when they are.
            if self.cloud.shop(p).asked.is_some() {
                self.load_cloud(p, cx);
            }
        }
    }

    fn load_cloud(&mut self, p: Provider, cx: &mut Context<Self>) {
        let shop = self.cloud.shop(p);
        if shop.loading {
            // Asked before what changed: what comes back is old, so it's asked again on the next look.
            shop.asked = None;
            return;
        }
        shop.loading = true;
        let started = Instant::now();
        shop.asked = Some(started);
        cx.spawn(async move |this, cx| {
            let got = crate::backend::background(move || {
                if cloud::get().connected(p) {
                    (Some(cloud::get().servers(p)), Vec::new())
                } else {
                    let secrets = winfer_backend::vault::vault_list("secrets".into()).unwrap_or_default();
                    (None, secrets.into_iter().map(|s| s.key).filter(|k| k.to_lowercase().contains(p.id())).collect())
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                let shop = this.cloud.shop(p);
                shop.loading = false;
                if let Ok((servers, secrets)) = got {
                    (shop.servers, shop.secrets) = (servers, secrets);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// With the key typed in, or the user's secret of that name.
    fn connect_cloud(&mut self, p: Provider, secret: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.settings.as_ref().map(|s| s.cloud.keys[index(p)].clone()) else { return };
        let typed = input.read(cx).value().to_string();
        let shop = self.cloud.shop(p);
        if shop.connecting {
            return;
        }
        shop.connecting = true;
        shop.problem = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = crate::backend::background(move || {
                let key = match secret {
                    Some(name) => winfer_backend::vault::value("secrets", &name)?,
                    None => typed,
                };
                cloud::get().connect(p, &key)
            })
            .await
            .unwrap_or_else(|_| Err("winfer couldn't try the key.".into()));
            let _ = this.update_in(cx, |this, window, cx| {
                if result.is_ok() {
                    input.update(cx, |s, cx| s.set_value("", window, cx));
                }
                let shop = this.cloud.shop(p);
                shop.connecting = false;
                shop.problem = result.err();
                this.load_cloud(p, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn disconnect_cloud(&mut self, p: Provider, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = crate::backend::background(move || cloud::get().disconnect(p)).await.unwrap_or(Ok(()));
            let _ = this.update(cx, |this, cx| {
                this.cloud.shop(p).problem = result.err();
                this.load_cloud(p, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn page_cloud(&mut self, p: Provider, c: Colors, cx: &mut Context<Self>) -> Div {
        if self.cloud.shop(p).asked.is_none_or(|t| t.elapsed() > FRESH) && !self.cloud.shop(p).loading {
            self.load_cloud(p, cx);
        }
        let problem = self.cloud.shop(p).problem.clone().map(|e| div().mt(SP_4).child(banner(c.danger, IconName::CircleX, e)));
        let page = page_col().children(problem);
        if cloud::get().connected(p) { self.cloud_shop(page, p, c, cx) } else { self.cloud_key(page, p, c, cx) }
    }

    fn cloud_key(&mut self, page: Div, p: Provider, c: Colors, cx: &mut Context<Self>) -> Div {
        let Some(input) = self.settings.as_ref().map(|s| s.cloud.keys[index(p)].clone()) else { return page };
        let shop = self.cloud.shop(p);
        let (connecting, secrets) = (shop.connecting, shop.secrets.clone());
        let ready = !connecting && !input.read(cx).value().trim().is_empty();
        let connect = button(c, "cloud-connect", None, if connecting { "Connecting…" } else { "Connect" }, Look::Primary, ready)
            .when(ready, |d| d.on_click(cx.listener(move |this, _, window, cx| this.connect_cloud(p, None, window, cx))));
        let how = match p {
            Provider::Hetzner => "Make one in Hetzner's console: your project → Security → API tokens, with permission to read and write. A project of its own keeps agents' servers apart from your others.",
            Provider::Vultr => "Make one on Vultr's website: Account → API. It only works from the addresses allowed there, so allow yours or any.",
        };
        let open = button(c, "cloud-console", Some(IconName::ExternalLink), format!("Open {}", p.name()), Look::Ghost, true).on_click(move |_, _, cx| cx.open_url(p.console()));
        let mut list = rows(c).child(srow(c, "API key").icon(IconName::KeyRound).desc(how)
            .control(div().flex().items_center().gap(SP_3).child(field(c, 200.0).child(Input::new(&input).appearance(false).text_size(T_SM))).child(connect)));
        for name in secrets {
            let label = format!("Use {name}");
            let secret = name.clone();
            let using = button(c, SharedString::from(format!("cloud-secret-{name}")), None, "Use it", Look::Plain, !connecting)
                .when(!connecting, |d| d.on_click(cx.listener(move |this, _, window, cx| this.connect_cloud(p, Some(secret.clone()), window, cx))));
            list = list.child(srow(c, label).icon(IconName::KeyRound).desc("From your secrets in winfer").control(using));
        }
        page.child(sect(c, &format!("Connect {}", p.name())).hint("Lets agents order servers through winfer, which sets them up with WinferOS, pairs them and signs them in.").right(open).child(list))
            .child(div().mt(SP_4).child(note(c, IconName::Info, "The key stays in this machine's keychain; agents never see it. Every order and every deletion asks you first, with the price, whoever wants it. winfer only touches servers it made.")))
    }

    fn cloud_shop(&mut self, page: Div, p: Provider, c: Colors, cx: &mut Context<Self>) -> Div {
        let busy = !self.cloud.now.is_empty() || self.cloud.asking || !self.cloud.deleting.is_empty();
        let refreshing = self.cloud.shop(p).loading;
        let refresh = button(c, "cloud-refresh", Some(IconName::RefreshCw), "Refresh", Look::Ghost, !refreshing)
            .when(!refreshing, |d| d.on_click(cx.listener(move |this, _, _, cx| this.load_cloud(p, cx))));
        let servers = match self.cloud.shop(p).servers.clone() {
            None => loading(c, "Asking for your servers…").into_any_element(),
            Some(Err(e)) => banner(c.danger, IconName::CircleX, e).into_any_element(),
            Some(Ok(s)) if s.is_empty() => empty_state(c, IconName::Server, format!("No servers yet. Ask an agent for one: “Order a server at {}”. You see the price and agree first.", p.name())).into_any_element(),
            Some(Ok(all)) => all.into_iter().fold(rows(c), |list, s| list.child(self.cloud_row(s, c, cx))).into_any_element(),
        };
        let page = page.child(sect(c, &format!("{} servers", p.name())).hint("Only the ones winfer made. They cost money until they're deleted, also when they're off.").right(refresh).child(servers));
        let limit = cloud::get().limit();
        let set = |n: u32| move |this: &mut Self, cx: &mut Context<Self>| {
            if let Err(e) = cloud::get().set_limit(n) {
                this.toast_err("Couldn't save that", e, cx);
            }
        };
        let limit = self.stepper("cloud-limit", limit.to_string(), c, cx, (limit > 1).then(|| set(limit - 1)), (limit < MOST).then(|| set(limit + 1)));
        let leave = button(c, "cloud-disconnect", None, "Disconnect", Look::Danger, !busy)
            .when(!busy, |d| d.on_click(cx.listener(move |this, _, _, cx| this.disconnect_cloud(p, cx))));
        page.child(sect(c, "Account").child(rows(c)
                .child(srow(c, "Servers allowed").icon(IconName::Server).desc("Over all providers. Nobody can order more, agents included.").control(limit))
                .child(srow(c, "API key").icon(IconName::KeyRound).desc("In this machine's keychain. Disconnecting removes it, once there are no servers left.").control(leave))))
    }

    fn cloud_row(&mut self, s: Server, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let making = self.cloud.now.iter().find(|n| n.0 == s.name).map(|n| n.1.clone());
        let deleting = self.cloud.deleting.contains(&s.name);
        let facts: Vec<String> = [s.ip.clone(), Some(s.size.clone()), Some(s.place.clone()), Some(s.price.clone())].into_iter().flatten().filter(|t| !t.is_empty()).collect();
        let state = match (&making, deleting) {
            (_, true) => Some(badge(c.muted, "Deleting…")),
            (Some(step), _) => Some(badge(c.accent, step.clone())),
            _ if !s.ready => Some(badge(c.warning, "Setup not finished")),
            _ if !s.running => Some(badge(c.muted, "Off")),
            _ => None,
        };
        let mut row = orow(c, Some(Icon::new(IconName::Server).into_any_element()), s.name.clone(), Some(facts.join(" · ").into()));
        if let Some(state) = state {
            row = row.badge(state);
        }
        let (p, idle) = (s.provider, making.is_none() && !deleting);
        if let Some(ip) = s.ip.clone().filter(|_| s.ready) {
            row = row.right(button(c, SharedString::from(format!("cloud-ssh-{}", s.id)), Some(IconName::Copy), "SSH command", Look::Ghost, true).on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(cloud::get().ssh_command(&ip)));
                this.toast("SSH command copied", cx);
            })));
        }
        if making.is_none() {
            let (name, look) = (s.name.clone(), if s.ready { Look::Ghost } else { Look::Primary });
            row = row.right(button(c, SharedString::from(format!("cloud-again-{}", s.id)), None, "Set up again", look, idle)
                .when(idle, |d| d.on_click(cx.listener(move |this, _, window, cx| this.ask_server(p, Want::Again(name.clone()), By::User, window, cx)))));
        }
        let name = s.name.clone();
        row.right(button(c, SharedString::from(format!("cloud-delete-{}", s.id)), None, "Delete", Look::Danger, idle)
            .when(idle, |d| d.on_click(cx.listener(move |this, _, window, cx| this.ask_delete_server(p, name.clone(), By::User, window, cx)))))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Installed, Login, Logins, Offers, Provider, Server, list_text, made_text, options_text, provider};
    use serde_json::json;
    use winfer_core::cloud::api::{Place, Price, Size};

    fn offers() -> Offers {
        let price = |place: &str, monthly: f64| Price { place: place.into(), monthly, hourly: monthly / 730.0 };
        let size = |id: &str, memory_gb: u64, prices: Vec<Price>| Size { id: id.into(), cores: 2, memory_gb, disk_gb: 40, arm: false, prices };
        Offers {
            places: vec![Place { id: "a".into(), label: "Aachen".into() }, Place { id: "b".into(), label: "Bonn".into() }, Place { id: "z".into(), label: "Zwickau".into() }],
            sizes: vec![size("s", 2, vec![price("a", 3.0), price("z", 3.0)]), size("m", 4, vec![price("a", 6.0), price("b", 6.0)]), size("l", 8, vec![price("a", 12.0), price("b", 14.0)])],
            currency: "EUR".into(),
            taxed: true,
        }
    }

    #[test]
    fn the_question_names_the_logins_but_no_secret() {
        assert!(Logins::default().text().contains("no Claude, Codex or git logins"));
        let git = Login { url: "https://github.com".into(), user: "ann".into(), secret: "hush".into(), gh: true };
        let text = Logins { accounts: vec![("codex".into(), "Work".into(), "codex".into())], git: vec![git] }.text();
        assert!(text.contains("• Codex: Work\n• Git: github.com as ann") && !text.contains("hush"), "{text}");
    }

    #[test]
    fn the_agent_hears_whether_the_logins_arrived() {
        let done = |paired| Installed { name: "box".into(), ssh: String::new(), seconds: 21, paired, signed_out: vec![] };
        let text = made_text(&done(Ok(())), &Ok("Signed in.".into()));
        assert!(text.contains("paired with this winfer") && text.contains(" Signed in. new_remote_workspace"), "{text}");
        assert!(made_text(&done(Ok(())), &Err("No answer.".into())).contains("Not everything arrived: No answer. Action set_up"));
        assert!(!made_text(&done(Err("Off.".into())), &Ok(String::new())).contains("new_remote_workspace"));
    }

    #[test]
    fn agents_read_what_there_is_and_what_it_costs() {
        let text = options_text(Provider::Hetzner, &offers());
        assert!(text.contains("- m (2 cores · 4 GB · 40 GB disk): €6.00 in a, b") && text.contains("€12.00 in a; €14.00 in b") && text.contains("b = Bonn"), "{text}");
        let server = |ready, running| Server { provider: Provider::Vultr, id: "1".into(), name: "box".into(), ip: Some("1.2.3.4".into()), running, size: "m".into(), place: "a".into(), price: "$6.00 a month".into(), ready };
        assert!(list_text(&[], 3).contains("Up to 3"));
        assert!(list_text(&[server(false, true)], 3).contains("box at Vultr: setup not finished, 1.2.3.4"));
        assert!(list_text(&[server(true, false)], 3).contains("still costs money"));
    }

    #[test]
    fn the_provider_goes_without_saying_when_there_is_one() {
        use Provider::{Hetzner, Vultr};
        assert_eq!(provider(&json!({}), &[Vultr]), Ok(Vultr));
        assert_eq!(provider(&json!({ "provider": "Hetzner" }), &[Vultr]), Ok(Hetzner));
        assert!(provider(&json!({}), &[]).is_err() && provider(&json!({}), &[Hetzner, Vultr]).is_err() && provider(&json!({ "provider": "aws" }), &[Vultr]).is_err());
    }
}
