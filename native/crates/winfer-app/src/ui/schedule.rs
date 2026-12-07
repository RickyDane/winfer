//! The `remind` and `watch` tools: the clock, and handing reminders and watcher reports to
//! their pane or to Home (the logic is in `winfer_core::reminders` and `winfer_core::watchers`).

use super::*;

use serde_json::json;

use winfer_core::proactive::{Level, Source, ci};
use winfer_core::reminders::{self, Book, Delivery, Request, local_offset, now_ms};
use winfer_core::watchers::{self, Spec};

use crate::voice::{CONDUCTOR, home_pane};

/// How long an agent that's just starting gets before something is typed into it.
const BOOT_MS: i64 = 15_000;
/// The title bar's chip for watchers whose owner is gone, in place of a pane id.
pub(super) const ORPHANS: &str = "watch-orphans";

/// The reminders and where they're kept; None until the app's state is loaded.
pub(super) type Schedule = Option<(std::path::PathBuf, Book)>;

pub(super) fn remind_schema() -> Value {
    json!({ "type": "object", "properties": {
        "action": { "type": "string", "enum": ["set", "list", "cancel"] },
        "message": { "type": "string", "description": "set: what to remind about, understandable on its own" },
        "at": { "type": "string", "description": "set: local time, \"HH:MM\" (today, or tomorrow once passed) or ISO 8601 (2026-03-01T17:00)" },
        "in_minutes": { "type": "number", "description": "set: instead of at" },
        "every_minutes": { "type": "number", "description": "set: repeat this often (first after this long when there's no at or in_minutes)" },
        "daily": { "type": "boolean", "description": "set: repeat every day at the same time" },
        "to": { "type": "string", "enum": ["me", "home"], "description": "set: who gets it: you (default) or Home" },
        "id": { "type": "string", "description": "cancel: the reminder's id" }
    }, "required": ["action"] })
}

pub(super) const REMIND_DESCRIPTION: &str = "Reminders by the clock (set, list, cancel), kept by winfer across restarts. Use for \"remind me…\", \"at 5 tell me…\", \"every hour check…\" instead of sleep loops or wait_for_usage_reset. set returns at once: end your turn or keep working; when it's due, \"[winfer] Reminder: <message>\" is typed to you (or to Home) and the user gets a notification.";

/// The native app's own tools for agents. Watchers are a `watch` tool rather than a flag on
/// `bg`: `bg`'s schema is shared with the Tauri app and winfer code's own server, which can't
/// keep one. `bg` run by this app still lists, reads and stops them (`bg::set_external`).
pub(super) fn agent_tools() -> Vec<Value> {
    vec![
        json!({ "name": "remind", "description": REMIND_DESCRIPTION, "inputSchema": remind_schema() }),
        json!({ "name": "watch", "description": "Persistent watchers: a command winfer owns, which keeps running when your session or pane ends and is started again when winfer restarts. Use for \"tell me when X finishes/appears\" instead of sleep loops, wait_for_usage_reset or a bg task that dies with you. It ends when it exits or prints its until text; you (or Home, if your pane is gone) then get a \"[winfer] Watcher …\" message and the user a notification. Because it can be started again, give a command that is safe to re-run and checks the current state (e.g. `gh run watch 123`, or a loop until a file exists). For servers and work you follow yourself, use bg.", "inputSchema": { "type": "object", "properties": {
            "action": { "type": "string", "enum": ["start", "list", "stop"] },
            "cmd": { "type": "string", "description": "start: the shell command" },
            "name": { "type": "string", "description": "start: always give one: a 2-5 word name shown to the user" },
            "description": { "type": "string", "description": "start: always give one: what it waits for, in a sentence" },
            "until": { "type": "string", "description": "start: end and report once the output has this text; a|b for either (default: when it exits)" },
            "cwd": { "type": "string", "description": "start: folder to run in (default: yours)" },
            "to": { "type": "string", "enum": ["me", "home"], "description": "start: who hears the result: you (default) or Home" },
            "id": { "type": "string", "description": "stop: the watcher's id (w1)" }
        }, "required": ["action"] } }),
    ]
}

fn owner_for(caller: &str, a: &Value) -> Result<String, String> {
    match a["to"].as_str().unwrap_or("me") {
        "me" => Ok(caller.to_string()),
        "home" => Ok(CONDUCTOR.to_string()),
        other => Err(format!("Unknown to \"{other}\": use me or home.")),
    }
}

pub(super) fn desktop_notify(pane_id: &str, title: &str, body: &str) {
    // Without the text, which may be private.
    winfer_backend::diagnostics::info("notify", &format!("desktop notification \"{title}\" for {pane_id}"));
    let body: String = body.chars().take(240).collect();
    let notification = json!({ "paneId": pane_id, "title": title, "body": body, "kind": "info" });
    backend::background(move || {
        if let Ok(n) = serde_json::from_value(notification) {
            let _ = winfer_backend::notify::notify_action(backend::app().clone(), n);
        }
    });
}

fn reminder_notifications(fired: &[Delivery]) {
    // Muted or "history only": the message still reaches its pane.
    if crate::proactive::level(Source::Reminder) == Level::Still {
        return;
    }
    for d in fired {
        desktop_notify(&d.owner, "winfer reminder", d.text.strip_prefix(reminders::PREFIX).unwrap_or(&d.text).trim());
    }
}

impl Root {
    /// Once the state is loaded: fires what was missed, restarts the watchers and starts the clock.
    pub(super) fn start_schedule(&mut self, cx: &mut Context<Self>) {
        // Muted messages stay muted for what was missed, too.
        crate::proactive::set_settings(self.proactive_settings(cx));
        let dir = winfer_core::backend::data_dir();
        let path = dir.join("reminders.json");
        let mut book: Book = reminders::read_json(&path);
        let fired = book.take_due(now_ms(), true, &local_offset);
        // Agents are only now starting.
        book.pending.iter_mut().for_each(|d| d.not_before = now_ms() + BOOT_MS);
        self.schedule = Some((path, book));
        self.save_schedule(cx);
        reminder_notifications(&fired);

        let (tx, rx) = async_channel::unbounded::<watchers::Event>();
        watchers::init(&dir, move |event| {
            let _ = tx.try_send(event);
        });
        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this.update(cx, |this, cx| this.on_watch_event(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |this, cx| this.tick_schedule(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn save_schedule(&mut self, cx: &mut Context<Self>) {
        let Some((path, book)) = &self.schedule else { return };
        if let Err(e) = reminders::write_json(path, book) {
            self.toast(format!("Couldn't save reminders: {e}"), cx);
        }
    }

    fn tick_schedule(&mut self, cx: &mut Context<Self>) {
        let Some((_, book)) = &mut self.schedule else { return };
        let fired = book.take_due(now_ms(), false, &local_offset);
        if !fired.is_empty() {
            self.save_schedule(cx);
            reminder_notifications(&fired);
        }
        self.deliver_pending(cx);
    }

    fn on_watch_event(&mut self, event: watchers::Event, cx: &mut Context<Self>) {
        if let Some((label, text)) = event.report {
            let source = ci::source_of_report(&text).unwrap_or(Source::Watcher);
            // Home answers its own watchers (and that is said); an agent's is announced here.
            let source = if event.owner != CONDUCTOR && source == Source::Watcher { Source::AgentWatcher } else { source };
            if crate::proactive::level(source) != Level::Still {
                desktop_notify(&event.owner, &format!("Watcher: {label}"), text.lines().next().unwrap_or_default().trim_start_matches("[winfer] "));
            }
            if event.owner != CONDUCTOR {
                self.announce_watcher(source, &event.owner, &label, cx);
            }
            if let Some((_, book)) = &mut self.schedule {
                book.pending.push(Delivery { owner: event.owner.clone(), text, wait_idle: true, not_before: 0 });
                self.save_schedule(cx);
                self.deliver_pending(cx);
            }
        }
        self.mobile_bg_changed(&event.owner, cx);
        cx.notify();
    }

    /// Hands over what waits; what can't go yet stays (and stays on disk).
    fn deliver_pending(&mut self, cx: &mut Context<Self>) {
        let Some((_, book)) = &mut self.schedule else { return };
        if book.pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut book.pending);
        let count = pending.len();
        let mut left = Vec::new();
        for mut d in pending {
            if now_ms() < d.not_before || !self.deliver(&mut d, cx) {
                left.push(d);
            }
        }
        let delivered = left.len() != count;
        if let Some((_, book)) = &mut self.schedule {
            left.append(&mut book.pending);
            book.pending = left;
        }
        if delivered {
            self.save_schedule(cx);
        }
    }

    /// One message to its pane, live voice or a Home orchestrator; false to try again later.
    fn deliver(&mut self, d: &mut Delivery, cx: &mut Context<Self>) -> bool {
        if let Some(pane) = self.state.read(cx).pane(&d.owner).cloned() {
            if SESSIONS.get(&pane.id).is_none() {
                self.start_detached(&pane.id, cx);
                d.not_before = now_ms() + BOOT_MS;
                return false;
            }
            // Enter would answer a question or permission prompt.
            let busy = pane.status == AgentStatus::NeedsInput || (d.wait_idle && pane.status == AgentStatus::Working);
            if busy || self.state.read(cx).starting.contains_key(&pane.id) {
                return false;
            }
            self.type_into(&pane.id, &d.text, false, cx);
            if let Some(session) = SESSIONS.get(&pane.id) {
                session.send("\r");
            }
            return true;
        }
        // A closed pane of the user's own thread: the user hears it, Home doesn't.
        self.load_home(cx);
        if self.is_users_pane(&d.owner) {
            self.spoken_home_event(&d.text, cx);
            return true;
        }
        // Home: the owning task's orchestrator while it runs, else the conductor.
        let orchestrator = if home_pane(&d.owner).is_some() && self.home_model(&d.owner).is_some() { d.owner.clone() } else { CONDUCTOR.to_string() };
        if orchestrator == CONDUCTOR && self.conductor(cx).is_err() {
            d.not_before = now_ms() + BOOT_MS;
            return false;
        }
        self.queue_for(&orchestrator, d.text.clone(), cx);
        true
    }

    // ---- the tools ----

    pub(super) fn tool_remind(&mut self, caller: &str, a: &Value, cx: &mut Context<Self>) -> Result<String, String> {
        let now = now_ms();
        let owner = owner_for(caller, a)?;
        let Some((_, book)) = &mut self.schedule else { return Err("winfer is still starting; try again in a moment.".into()) };
        let result = match a["action"].as_str().unwrap_or("set") {
            "set" => {
                let r = book.add(&owner, Request::from_args(a, now, &local_offset)?, now);
                let repeats = r.repeat.as_ref().map_or(String::new(), |rep| format!(", repeating {}", rep.words()));
                let to = if owner == caller { "you" } else { "Home" };
                format!("Reminder {} set for {}{repeats}. It goes to {to}.", r.id, reminders::words(r.due, now, &local_offset))
            }
            "list" => {
                let mut all: Vec<_> = book.reminders.iter().collect();
                all.sort_by_key(|r| r.due);
                if all.is_empty() {
                    return Ok("No reminders.".into());
                }
                let lines: Vec<String> = all
                    .iter()
                    .map(|r| {
                        let repeats = r.repeat.as_ref().map_or(String::new(), |rep| format!(" · {}", rep.words()));
                        let mine = if r.owner == caller { " · yours" } else { "" };
                        format!("{} · {}{repeats}{mine} · {}", r.id, reminders::words(r.due, now, &local_offset), r.message)
                    })
                    .collect();
                return Ok(lines.join("\n"));
            }
            "cancel" => {
                let id = a["id"].as_str().unwrap_or_default();
                let r = book.cancel(id).ok_or_else(|| format!("No reminder {id}; remind list shows them."))?;
                format!("Cancelled {}: {}", r.id, r.message)
            }
            other => return Err(format!("Unknown action {other}; use set, list or cancel.")),
        };
        self.save_schedule(cx);
        Ok(result)
    }

    /// `cwd`: the agent's working directory.
    pub(super) fn tool_watch(&mut self, caller: &str, cwd: Option<&str>, a: &Value) -> Result<String, String> {
        let supervisor = watchers::get().ok_or("winfer is still starting; try again in a moment.")?;
        let text = |key: &str| a[key].as_str().unwrap_or_default().trim().to_string();
        match a["action"].as_str().unwrap_or("start") {
            "start" => {
                // `gh run watch` ends with the run's result.
                let cmd = ci::watch_command(&text("cmd"));
                if cmd.is_empty() {
                    return Err("cmd is required".into());
                }
                let base = std::path::PathBuf::from(cwd.filter(|c| !c.is_empty()).map_or_else(super::home::home_dir, str::to_string));
                let cwd = base.join(text("cwd"));
                let spec = Spec { cmd, cwd: cwd.to_string_lossy().into_owned(), name: text("name"), description: text("description"), until: text("until"), owner: owner_for(caller, a)?, ..Default::default() };
                let spec = supervisor.start(spec)?;
                let ends = if spec.until.is_empty() { "it exits".to_string() } else { format!("it prints \"{}\" or exits", spec.until) };
                Ok(format!("Started {} (log {}). You'll be told when {ends}; it survives your pane and winfer restarts. Don't wait for it.", spec.id, supervisor.log_path(&spec.id).display()))
            }
            "list" => {
                let lines: Vec<String> = supervisor.list().iter().map(|w| format!("{}{}", watchers::line(w), if w.owner == caller { " · yours" } else { "" })).collect();
                Ok(if lines.is_empty() { "No persistent watchers.".into() } else { lines.join("\n") })
            }
            "stop" => {
                let id = text("id");
                let spec = supervisor.stop(&id).ok_or_else(|| format!("No watcher {id}; watch list shows them."))?;
                Ok(format!("Stopped {id} ({}).", spec.label()))
            }
            other => Err(format!("Unknown action {other}; use start, list or stop.")),
        }
    }

    // ---- what the UI shows ----

    /// Whether a watcher of `owner` shows up somewhere of its own (its pane's header or Home's).
    fn has_a_place(&self, owner: &str, cx: &App) -> bool {
        owner == CONDUCTOR || self.state.read(cx).pane(owner).is_some() || (home_pane(owner).is_some() && self.home_model(owner).is_some())
    }

    /// The watchers listed under `pane_id` ([`ORPHANS`]: those shown nowhere else).
    pub(super) fn watchers_of(&self, pane_id: &str, cx: &App) -> Vec<Spec> {
        let Some(supervisor) = watchers::get() else { return Vec::new() };
        let mut all = supervisor.list();
        all.retain(|w| if pane_id == ORPHANS { !self.has_a_place(&w.owner, cx) } else { w.owner == pane_id });
        all
    }
}
