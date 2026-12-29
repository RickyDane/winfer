//! The server's side of Winfer Connect: winfer-core's state, sessions and status with no window,
//! answering paired machines the way the desktop's mobile bridge and Connect host do
//! (docs/connect/protocol.md). A desktop shows these panes in its sidebar and opens them as tiles.

use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::sync::atomic::Ordering;
use tauri::Manager;
use winfer_backend::{mcp, providers, pty, store};
use winfer_core::code::protocol::{Cmd, Mode};
use winfer_core::code::state::{Attachment, attachments_from_json, pack_attachments};
use winfer_core::model::{AddPane, AgentProvider, AgentStatus, AppState, Pane, Workspace, WorktreeInfo, clean_agent_title, is_task_title};
use winfer_core::standby::{self, Action, PaneFacts};
use winfer_core::terminal::{self, CodeHooks, Event, SESSIONS, SpawnSettings};
use winfer_core::thread_share::{self, SharedThread};
use winfer_core::version::Channel;
use winfer_core::{backend, connect, connect_term, settle, status};
use winfer_core::question::{self, Asked, PICKER_UNSUPPORTED, Picker};

const MAX_REPLY: usize = 4000;

/// A chat pane's queued first message (text and/or attachments), sent once its process is up.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FirstChatMessage {
    text: String,
    attachments: Vec<Attachment>,
}

pub struct Host {
    state: Mutex<AppState>,
    events: async_channel::Sender<Event>,
    /// What the paired machines last got for each pane, to push only changes.
    sent: Mutex<HashMap<String, Value>>,
    /// Panes and workspaces as last pushed (a change sends the whole mirror).
    shape: Mutex<String>,
    last_saved: Mutex<String>,
    /// A chat pane's first message, sent once its process is up.
    first_messages: Mutex<HashMap<String, FirstChatMessage>>,
    ticks: std::sync::atomic::AtomicU64,
    /// When quiet threads were last looked for (ms since the epoch).
    settle_checked: Mutex<Option<u64>>,
    /// Settled threads whose agents can't stand by for now, and since when.
    kept_up: Mutex<HashMap<String, std::time::Instant>>,
    /// The threads as last pushed.
    threads: Mutex<Option<Vec<SharedThread>>>,
}

static HOST: OnceLock<Arc<Host>> = OnceLock::new();

/// The role of a task orchestrator a desktop's Home starts here (shared with the desktop's own).
const TASK_ROLE: &str = include_str!("../../winfer-app/assets/task-role.txt");
/// How it picks and switches its agents' models (the desktop's orchestrators get the same).
const ROUTING: &str = include_str!("../../winfer-app/assets/model-routing.md");

/// What a pane's agent asks, when it waits on a question (not on a permission).
enum PaneAsk {
    Chat(Vec<Asked>),
    Picker(Picker),
    Unsupported,
}

/// The abilities winferd tells its clients about in the mirror's `server.caps`.
/// `transcript`: `read_pane` returns a WinferCode pane's chat.
/// `setup`: reports per-pane worktree/agent setup steps and accepts `pane.setup.cancel` / `pane.setup.retry`.
/// `worktree_branch`: `pane.new` accepts `worktreeBranch`, the name for the new worktree's branch.
/// `pane_options`: `pane.new` accepts `mode` and `attachments`, `pane.set`/`send` accept `mode` and `attachments`, and `models.get` reports `defaultMode`.
pub const SERVER_CAPS: [&str; 4] = ["transcript", "setup", "pane_options", "worktree_branch"];

impl PaneAsk {
    fn describe(&self) -> String {
        match self {
            PaneAsk::Chat(asked) => question::describe(asked),
            PaneAsk::Picker(p) => question::describe(std::slice::from_ref(&p.asked)),
            PaneAsk::Unsupported => PICKER_UNSUPPORTED.to_string(),
        }
    }
}

fn pane_asks(pane: &Pane) -> Option<PaneAsk> {
    if let Some(asked) = crate::chats::questions(&pane.id) {
        return Some(PaneAsk::Chat(asked));
    }
    if pane.provider != "claude" {
        return None;
    }
    let screen = SESSIONS.get(&pane.id).filter(|s| !s.exited.load(Ordering::Relaxed))?.read_text(40);
    Some(match question::claude_picker(&screen)? {
        Ok(p) => PaneAsk::Picker(p),
        Err(_) => PaneAsk::Unsupported,
    })
}

/// This server's agents' calls waiting on another machine: request id → MCP call id.
static TOOL_WAITS: std::sync::LazyLock<Mutex<HashMap<String, String>>> = std::sync::LazyLock::new(Default::default);

impl Host {
    /// The host, once started.
    pub fn get() -> &'static Host {
        HOST.get().expect("host started")
    }

    /// Loads the saved state and starts handling events. Panes start when a machine opens them.
    pub fn start() -> Arc<Host> {
        let (tx, rx) = async_channel::unbounded();
        // First of all: paired machines ask as soon as their link is up (handled once loaded).
        let forward = tx.clone();
        backend::app().listen_any(move |event, payload| {
            if matches!(event, "pty://exit" | "agent://status" | "connect://message" | "connect://peer" | "mcp://call" | "usage://report" | "mobile://request" | "bg://task") {
                let _ = forward.try_send(Event::Backend(event.to_string(), payload.clone()));
            }
        });
        let mut state = AppState::new();
        let snapshot = store::state_load(backend::app().state()).ok().and_then(|s| serde_json::to_value(s).ok()).unwrap_or(Value::Null);
        state.hydrate(snapshot);
        let host = Arc::new(Host {
            state: Mutex::new(state),
            events: tx,
            sent: Mutex::default(),
            shape: Mutex::default(),
            last_saved: Mutex::default(),
            first_messages: Mutex::default(),
            ticks: Default::default(),
            settle_checked: Default::default(),
            kept_up: Default::default(),
            threads: Default::default(),
        });
        let _ = HOST.set(host.clone());
        let h = host.clone();
        std::thread::Builder::new()
            .name("winferd-events".into())
            .spawn(move || {
                while let Ok(event) = rx.recv_blocking() {
                    h.on_event(event);
                }
            })
            .expect("event thread");
        // Which agents are installed takes a few seconds (it runs each CLI); again every few
        // minutes, for agents installed since (in a shell tile, say).
        let h = host.clone();
        std::thread::spawn(move || loop {
            let found = tauri::async_runtime::block_on(providers::providers_list());
            h.state.lock().set_providers(found.into_iter().map(|p| AgentProvider { info: p.provider, installed: p.installed }).collect());
            std::thread::sleep(std::time::Duration::from_secs(120));
        });
        host
    }

    // ---- events ----

    fn on_event(&self, event: Event) {
        match event {
            Event::Title(id, raw) => {
                let mut s = self.state.lock();
                let Some(pane) = s.pane(&id) else { return };
                let provider = s.providers.iter().find(|p| p.id == pane.provider);
                let name = provider.map_or(String::new(), |p| p.name.clone());
                let command = provider.and_then(|p| p.command.clone()).unwrap_or_default();
                if let Some(title) = clean_agent_title(&raw, &[&name, &command, &pane.provider])
                    && let Some(pane) = s.pane_mut(&id)
                {
                    pane.agent_title = Some(title);
                }
            }
            Event::Notice(id, message) => status::notice(&mut *self.state.lock(), &id, message),
            Event::Output(id) => status::output(&mut *self.state.lock(), &id),
            // A dev server an agent started: its review gets a screenshot of it.
            Event::DevUrl(id, url) => {
                if std::env::var_os("WINFER_CONNECT_TRACE").is_some() {
                    eprintln!("[review] {id} serves {url}");
                }
                if let Some(pane) = self.state.lock().pane_mut(&id) {
                    pane.dev_url = Some(url);
                }
            }
            Event::FirstOutput(id) => {
                self.state.lock().starting.remove(&id);
                if let Some(first) = self.first_messages.lock().remove(&id) {
                    send_chat_message(&id, &first.text, &first.attachments);
                }
            }
            Event::StartingProcess(id) => {
                self.state.lock().starting.insert(id, "process");
            }
            Event::Worktree { pane_id, info } => {
                let mut s = self.state.lock();
                if let Some(p) = s.pane_mut(&pane_id) {
                    p.wants_worktree = false;
                    if let Some(info) = info {
                        p.cwd = info.path.clone();
                        p.worktree = Some(info);
                    }
                }
            }
            Event::Setup { pane_id, setup } => {
                let mut s = self.state.lock();
                if setup.phase == winfer_core::setup::SetupPhase::Running {
                    s.starting.insert(pane_id.clone(), "worktree");
                } else {
                    s.starting.remove(&pane_id);
                }
                s.pane_setups.insert(pane_id, setup);
                drop(s);
                self.save();
            }
            Event::SetupClearedWorktree { pane_id, cwd } => {
                let mut s = self.state.lock();
                if let Some(p) = s.pane_mut(&pane_id) {
                    p.worktree = None;
                    p.cwd = cwd;
                }
                drop(s);
                self.save();
            }
            Event::Spawned { pane_id, busy, task } => {
                if busy {
                    status::starts_with_prompt(&pane_id);
                }
                let mut s = self.state.lock();
                if s.pane(&pane_id).is_some_and(|p| p.status == AgentStatus::Idle) {
                    s.set_pane_status(&pane_id, if busy { AgentStatus::Working } else { AgentStatus::Idle }, false);
                }
                if let Some(task) = task {
                    status::set_task(&mut *s, &pane_id, &task);
                }
            }
            Event::SpawnFailed(id) => {
                let mut s = self.state.lock();
                s.starting.remove(&id);
                s.set_pane_status(&id, AgentStatus::Error, false);
            }
            Event::Standby(id) => {
                self.state.lock().starting.remove(&id);
            }
            Event::Wake(id) => self.on_standby_input(&id),
            Event::Backend(name, payload) => self.on_backend(&name, &payload),
            _ => {}
        }
    }

    fn on_backend(&self, name: &str, payload: &Value) {
        match name {
            "agent://status" => {
                if status::hook(&mut *self.state.lock(), payload) {
                    crate::review::finished(payload["paneId"].as_str().unwrap_or_default());
                }
            }
            "pty://exit" => {
                let id = payload["paneId"].as_str().unwrap_or_default().to_string();
                let code = payload["code"].as_u64().unwrap_or(0) as u32;
                let pid = payload["pid"].as_u64().map(|p| p as u32);
                // Put on standby: not over, and the machines showing it keep following it.
                if terminal::stood_down(&id, pid) {
                    return;
                }
                connect_term::exited(&id, code);
                if terminal::on_exit(&id, code, pid) {
                    let next = if code == 0 { AgentStatus::Done } else { AgentStatus::Error };
                    if status::report(&mut *self.state.lock(), &id, next, Some(format!("exited with code {code}"))) {
                        crate::review::finished(&id);
                    }
                }
            }
            "connect://message" => {
                let peer = payload["peer"].as_str().unwrap_or_default().to_string();
                self.on_message(&peer, &payload["msg"]);
            }
            "mcp://call" => self.on_mcp_call(payload),
            // A phone paired with this server asks what a paired machine would.
            "mobile://request" => {
                let device = payload["device"].as_str().unwrap_or_default();
                self.on_message(&format!("phone:{device}"), &payload["msg"]);
            }
            "usage://report" => crate::limits::report(self, payload),
            "bg://task" => standby::note_background(payload),
            _ => {}
        }
    }

    /// Once a second: quiet agents go idle, changes go out, the state is saved.
    pub fn tick(&self) {
        let n = self.ticks.fetch_add(1, Ordering::Relaxed);
        if n % 30 == 7 {
            // Linked sign-ins that refreshed here go to the machine they came from.
            winfer_core::accounts_sync::tick(|peer, msg| {
                let up = connect::get().is_some_and(|c| c.is_up(peer));
                if up {
                    connect::send(peer, msg);
                }
                up
            });
        }
        let finished = status::tick(&mut *self.state.lock());
        for id in &finished {
            crate::review::finished(id);
        }
        self.settle_threads(n);
        self.standby_threads();
        self.push_changes();
        if let Some(host) = HOST.get() {
            crate::review::tick(host);
        }
        self.save();
    }

    /// Threads at work are touched; now and then the quiet ones settle.
    fn settle_threads(&self, tick: u64) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let mut s = self.state.lock();
        let threads = thread_share::pane_threads(&s);
        thread_share::touch_active(&mut s.thread_marks, &threads, now);
        if tick % (settle::CHECK_EVERY_MS / 1000) != 20 {
            return;
        }
        let ago = self.settle_checked.lock().replace(now).map(|at| now.saturating_sub(at));
        let (enabled, hours) = (s.auto_settle, s.auto_settle_hours);
        s.thread_marks.sweep(&thread_share::candidates(&threads), now, hours, enabled, ago);
    }

    // ---- standing by (see `winfer_core::standby`) ----

    /// Ends the agents of settled threads and starts those of threads moved back.
    fn standby_threads(&self) {
        let threads = {
            let s = self.state.lock();
            standby_facts(&s, |pane| self.standby_fact(&s, pane))
        };
        let mut kept = self.kept_up.lock();
        kept.retain(|key, at| at.elapsed() < std::time::Duration::from_secs(60) && threads.iter().any(|t| t.1 && t.0 == *key));
        for (key, settled, facts) in threads {
            match standby::decide(settled, &facts) {
                Action::Wake(panes) => panes.iter().for_each(|p| self.wake_pane(p)),
                // Whether the conversations are on disk is only looked up now: it reads files.
                Action::StandBy(panes) if !kept.contains_key(&key) => {
                    let (all, providers) = {
                        let s = self.state.lock();
                        (panes.iter().filter_map(|p| s.pane(p).cloned()).collect::<Vec<_>>(), s.providers.clone())
                    };
                    let lost: Vec<&str> = all.iter().filter(|p| !standby::resumable(p, &providers)).map(|p| p.id.as_str()).collect();
                    // As things are by now.
                    let s = self.state.lock();
                    let Some((_, true, mut facts)) = standby_facts(&s, |pane| self.standby_fact(&s, pane)).into_iter().find(|t| t.0 == key) else { continue };
                    drop(s);
                    facts.iter_mut().for_each(|f| f.resumable = !lost.contains(&f.id.as_str()));
                    match standby::decide(true, &facts) {
                        Action::StandBy(panes) => panes.iter().for_each(|p| {
                            terminal::stand_by(p);
                        }),
                        _ => {
                            kept.insert(key, std::time::Instant::now());
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn standby_fact(&self, s: &AppState, pane: &Pane) -> PaneFacts {
        let session = SESSIONS.get(&pane.id);
        let has = |f: &dyn Fn(&terminal::Session) -> bool| session.as_ref().is_some_and(|s| f(s));
        PaneFacts {
            id: pane.id.clone(),
            running: has(&|s| s.running()),
            standby: has(&|s| s.is_standby()),
            busy: matches!(pane.status, AgentStatus::Working | AgentStatus::NeedsInput)
                || has(&|s| s.is_waking() || s.has_unsent())
                || s.starting.contains_key(&pane.id)
                || self.first_messages.lock().contains_key(&pane.id)
                || standby::has_background(&pane.id)
                || crate::chats::busy(&pane.id),
            resumable: true,
        }
    }

    /// Marks the pane's thread as used now; it is no longer settled.
    fn touch_thread_of(&self, pane: &str) {
        let now = winfer_core::usage::now_ms() as u64;
        let mut s = self.state.lock();
        let key = thread_key_of(&s, pane);
        if let Some(key) = key {
            s.thread_marks.touch(&key, now);
        }
    }

    /// Someone wrote to a pane that stands by: its thread is in use again.
    fn on_standby_input(&self, id: &str) {
        self.touch_thread_of(id);
        self.standby_threads();
        // Archived: this one alone.
        self.wake_pane(id);
        self.push_changes();
    }

    fn is_settled(&self, pane: &str) -> bool {
        let s = self.state.lock();
        thread_key_of(&s, pane).is_some_and(|key| s.thread_marks.settled(&key).is_some())
    }

    fn wake_pane(&self, id: &str) {
        if !terminal::is_standby(id) {
            return;
        }
        let Some((mut pane, settings)) = self.pane_to_start(id) else { return };
        // The account it ran on has its conversation.
        pane.account_id = pane.account_id.or_else(|| SESSIONS.get(id).and_then(|s| s.launched()).and_then(|(p, _)| p.account_id));
        if terminal::wake(id, pane, settings, self.events.clone()) {
            self.state.lock().starting.insert(id.to_string(), "process");
        }
    }

    /// Settles, archives or closes one of this server's threads for a paired machine. Returns the
    /// closed agents' worktrees still to remove (`removeWorktree`).
    fn thread_action(&self, kind: &str, msg: &Value, via: &str) -> Result<Vec<WorktreeInfo>, String> {
        let key = msg["key"].as_str().unwrap_or_default();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let (mut trees, mut closed) = (Vec::new(), Vec::new());
        {
            let mut s = self.state.lock();
            // A phone lists agents another agent started by themselves: settling one settles their thread.
            let whole = key.strip_prefix("pane:").filter(|_| kind == "thread.settle").and_then(|p| thread_key_of(&s, p));
            let key = whole.as_deref().unwrap_or(key);
            let thread = thread_share::pane_threads(&s).into_iter().find(|t| t.key == key).ok_or("That thread is gone.")?;
            let panes: Vec<String> = thread.main.into_iter().chain(thread.panes).collect();
            match kind {
                "thread.settle" if msg["settled"] == false => {
                    s.thread_marks.touch(key, now);
                }
                "thread.settle" => s.thread_marks.settle(key, now, false),
                "thread.archive" => {
                    let restore = msg["restore"] == true;
                    for p in &panes {
                        apply_archive(&mut s, p, restore);
                    }
                }
                _ => {
                    if removes_worktree(msg) {
                        trees = worktrees_of(&s, &panes);
                    }
                    for p in &panes {
                        terminal::close(p);
                        crate::chats::forget(p);
                        s.remove_pane(p);
                    }
                    closed = panes;
                }
            }
        }
        if !trees.is_empty() {
            closed.iter().for_each(|p| crate::review::drop_for_pane(p));
        }
        eprintln!("{kind} {key} from {via}");
        if kind == "thread.settle" {
            self.standby_threads();
        }
        self.save();
        // Told even if nothing changed: the one who asked already shows it done.
        *self.threads.lock() = None;
        self.push_changes();
        Ok(trees)
    }

    /// Installs `tag` (default: the channel's newest release) over this binary and saves the state;
    /// the caller restarts. Returns the version installed.
    pub fn update(&self, tag: Option<&str>, channel: Channel) -> Result<String, String> {
        let tag = match tag {
            Some(t) => t.to_string(),
            None => crate::update::available(channel).map(Ok).unwrap_or_else(|| {
                let latest = crate::update::check(channel)?;
                crate::update::available(channel).ok_or(format!("Already up to date ({latest})."))
            })?,
        };
        let exe = crate::update::exe()?;
        eprintln!("updating to {tag}…");
        let version = crate::update::install(&tag, &exe)?;
        self.save();
        eprintln!("updated to {version}, restarting");
        Ok(version)
    }

    fn save(&self) {
        let snapshot = self.state.lock().snapshot();
        let text = snapshot.to_string();
        let mut last = self.last_saved.lock();
        if *last == text {
            return;
        }
        *last = text;
        if let Ok(snapshot) = serde_json::from_value(snapshot) {
            let _ = store::state_save(backend::app().state(), snapshot);
        }
    }

    // ---- the mirror ----

    fn pane_json(s: &AppState, pane: &Pane) -> Value {
        let mut status_text = status_name(pane.status).to_string();
        let mut message = s.status_messages.get(&pane.id).cloned();
        let request = (pane.status == AgentStatus::NeedsInput).then(|| {
            // A chat says exactly what it waits on.
            if let Some(r) = crate::chats::request(&pane.id) {
                return r;
            }
            let screen = SESSIONS.get(&pane.id).map(|x| x.read_text(40)).unwrap_or_default();
            winfer_core::request::describe_request(&screen, message.as_deref())
        });
        if pane.status == AgentStatus::NeedsInput && message.is_none() {
            message = request.as_ref().and_then(|r| r.text.lines().find(|l| !l.is_empty()).map(str::to_string));
        }
        if s.starting.contains_key(&pane.id) && pane.status == AgentStatus::Idle {
            status_text = "idle".into();
        }
        // As on the desktop: a thread that works or asks is live again.
        let settled = !matches!(pane.status, AgentStatus::Working | AgentStatus::NeedsInput) && thread_key_of(s, &pane.id).is_some_and(|key| s.thread_marks.settled(&key).is_some());
        let reply = if pane.status == AgentStatus::Done { s.replies.get(&pane.id).map(|t| cut(t, MAX_REPLY)) } else { None };
        json!({
            "id": pane.id, "title": s.pane_label(pane),
            "workspace": s.workspaces.iter().find(|w| w.id == pane.workspace_id).map_or("", |w| w.name.as_str()),
            "workspaceId": pane.workspace_id, "archived": pane.archived, "settled": settled, "cwd": pane.cwd,
            "provider": if pane.provider == "shell" { None } else { Some(pane.provider.clone()) },
            "status": status_text, "message": message, "request": request, "reply": reply,
            "config": crate::chats::config(&pane.id).map(|(c, _)| c),
            // What it runs on now, for its logo.
            "model": crate::chats::running_model(&pane.id).or_else(|| pane.current_model.clone()).or_else(|| pane.model.clone()),
            // Its own worktree's branch (none: it works in the project folder).
            "branch": pane.worktree.as_ref().map(|w| w.branch.clone()),
            "worktreePath": pane.worktree.as_ref().map(|w| w.path.clone()),
            "head": pane.worktree.is_none().then(|| winfer_core::folders::head_branch(&pane.cwd)).flatten(),
            "parent": pane.parent_pane,
            "setup": s.pane_setups.get(&pane.id),
            "screen": winfer_core::screens::runs(&pane.id),
        })
    }

    fn mirror(&self) -> Value {
        let s = self.state.lock();
        let panes: Vec<Value> = s.workspaces.iter().flat_map(ordered).map(|p| Self::pane_json(&s, p)).collect();
        let workspaces: Vec<Value> = s.workspaces.iter().filter(|w| w.is_user_workspace()).map(|w| json!({ "id": w.id, "name": w.name, "rootDir": winfer_core::folders::expand(&w.root_dir).to_string_lossy(), "active": w.id == s.active_workspace_id })).collect();
        let providers: Vec<Value> = s.providers.iter().filter(|p| p.installed && p.id != "shell").map(|p| json!({ "id": p.id, "name": p.name })).collect();
        let server = json!({
            "version": crate::update::VERSION, "latest": crate::update::latest_known(crate::update::own_channel()), "update": crate::update::available(crate::update::own_channel()),
            "docker": crate::update::in_docker(), "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
            "stats": crate::machine::stats(), "phones": crate::phone::paired(),
            // What this winferd can do that older ones can't (clients fall back without it).
            "caps": SERVER_CAPS,
        });
        json!({ "panes": panes, "workspaces": workspaces, "providers": providers, "defaultProvider": s.default_provider_id(), "server": server, "closesWorktrees": true, "convertsPanes": true, "threads": thread_share::pane_threads(&s) })
    }

    fn shape_of(s: &AppState) -> String {
        let ws: Vec<String> = s.workspaces.iter().map(|w| format!("{}={}:{}", w.id, w.name, ordered(w).iter().map(|p| p.id.as_str()).collect::<Vec<_>>().join(","))).collect();
        let agents: Vec<&str> = s.providers.iter().filter(|p| p.installed).map(|p| p.id.as_str()).collect();
        let phones: Vec<String> = crate::phone::paired().iter().map(|p| format!("{}{}", p["deviceId"], p["push"])).collect();
        format!("{}|{}|{:?}|{}", ws.join(";"), agents.join(","), crate::update::available(crate::update::own_channel()), phones.join(","))
    }

    /// Sends what changed since the last push: the whole mirror when panes came, went or moved,
    /// else a `status` per changed pane (silent unless its status, message or question changed).
    fn push_changes(&self) {
        let (shape, threads, panes) = {
            let s = self.state.lock();
            (Self::shape_of(&s), thread_share::pane_threads(&s), s.workspaces.iter().flat_map(ordered).map(|p| (p.id.clone(), Self::pane_json(&s, p))).collect::<Vec<_>>())
        };
        let mut sent = self.sent.lock();
        let reshaped = *self.shape.lock() != shape;
        if reshaped {
            *self.shape.lock() = shape;
            let mut all = self.mirror();
            all["t"] = json!("panes");
            broadcast(all);
        }
        for (id, pane) in &panes {
            let before = sent.get(id);
            if before == Some(pane) {
                continue;
            }
            if !reshaped {
                let loud = before.is_none_or(|b| b["status"] != pane["status"] || b["message"] != pane["message"] || b["request"] != pane["request"]);
                broadcast(json!({"t": "status", "pane": pane, "silent": !loud}));
            }
            sent.insert(id.clone(), pane.clone());
        }
        sent.retain(|id, _| panes.iter().any(|(p, _)| p == id));
        // After its panes, so the threads' panes are known.
        let mut last = self.threads.lock();
        if last.as_ref() != Some(&threads) {
            broadcast(json!({"t": "threads", "threads": threads}));
            *last = Some(threads);
        }
    }

    // ---- requests from paired machines ----

    fn on_message(&self, peer: &str, msg: &Value) {
        let kind = msg["t"].as_str().unwrap_or_default();
        let reply = |mut v: Value| {
            if !msg["id"].is_null() {
                v["id"] = msg["id"].clone();
            }
            send_to(peer, v);
        };
        let ok = || json!({"t": "ack", "ok": true});
        let no = |e: &str| json!({"t": "ack", "ok": false, "error": e});
        match kind {
            // How this server is doing, for its card on the paired desktops (off this thread: the
            // first reading samples the CPU).
            "machine.get" => {
                let (peer, id) = (peer.to_string(), msg["id"].clone());
                std::thread::spawn(move || {
                    let mut info = winfer_core::machine::info(crate::update::VERSION);
                    info["id"] = id;
                    send_to(&peer, info);
                });
            }
            // The phone's list of the machines paired with this server.
            "machines.get" if peer.starts_with("phone:") => {
                let status = connect::get().map(|c| c.status());
                reply(json!({"t": "machines", "on": status.as_ref().is_some_and(|s| s.enabled), "items": status.map_or_else(Vec::new, |s| s.peers.iter().map(connect::phone_row).collect())}));
            }
            "panes.get" => {
                if !peer.starts_with("phone:") {
                    connect::subscribe(peer);
                }
                let mut all = self.mirror();
                all["t"] = json!("panes");
                reply(all);
                if !peer.starts_with("phone:") {
                    connect::send(peer, crate::review::message());
                }
            }
            kind if kind.starts_with("review.") => {
                let Some(host) = HOST.get() else { return };
                // Discards and tests touch git: off the event thread.
                let (msg, peer) = (msg.clone(), peer.to_string());
                std::thread::spawn(move || {
                    let mut answer = crate::review::on_request(host, &msg);
                    answer["id"] = msg["id"].clone();
                    send_to(&peer, answer);
                });
            }
            "term.attach" | "term.in" | "term.resize" | "term.detach" => self.on_term(peer, msg),
            // A phone's attached file, a chunk at a time (machines send theirs with `file.call`).
            "upload" => {
                let (msg, peer) = (msg.clone(), peer.to_string());
                std::thread::spawn(move || {
                    let mut answer = upload_answer(&msg);
                    answer["id"] = msg["id"].clone();
                    send_to(&peer, answer);
                });
            }
            // A picture in the chat's text: one the user attached, or a file a message names.
            "media" if winfer_core::code::mobile::asks_picture(msg) => {
                let Some(pane) = msg["paneId"].as_str().and_then(|id| self.state.lock().pane(id).cloned()) else { return reply(no("That agent is gone.")) };
                let (peer, msg) = (peer.to_string(), msg.clone());
                std::thread::spawn(move || {
                    let mut answer = picture_answer(&pane, &msg).unwrap_or_else(|e| json!({"t": "ack", "ok": false, "error": e}));
                    answer["id"] = msg["id"].clone();
                    send_to(&peer, answer);
                });
            }
            // The picture or page of a `show_image` / `show_html` row (`toolId` is the row's id).
            "media" => {
                let pane = msg["paneId"].as_str().unwrap_or_default();
                let Some(item) = crate::chats::tool_item(pane, msg["toolId"].as_str().unwrap_or_default()) else { return reply(no("That message is gone.")) };
                let (vars, dark) = winfer_core::code::mobile::theme_of(&msg["vars"], msg["dark"].as_bool().unwrap_or(true));
                let (peer, id) = (peer.to_string(), msg["id"].clone());
                std::thread::spawn(move || {
                    let mut answer = winfer_core::code::mobile::media(&item, &vars, dark).unwrap_or_else(|e| json!({"t": "ack", "ok": false, "error": e}));
                    answer["id"] = id;
                    send_to(&peer, answer);
                });
            }
            "tool.call" if msg["name"] == "add_workspace" => {
                // A clone takes a while: answered from its own thread.
                let (peer, msg) = (peer.to_string(), msg.clone());
                std::thread::spawn(move || {
                    let Some(host) = HOST.get() else { return };
                    let (ok, text) = match host.workspace_add(&msg["args"]) {
                        Ok(t) => (true, t),
                        Err(t) => (false, t),
                    };
                    send_to(&peer, json!({"t": "tool.result", "id": msg["id"], "ok": ok, "text": text}));
                });
            }
            "tool.call" if msg["name"] == "pane_action" && msg["args"]["remove_worktree"] == true => {
                // Deleting a worktree takes git a while: answered from its own thread.
                let (peer, msg) = (peer.to_string(), msg.clone());
                std::thread::spawn(move || {
                    let Some(host) = HOST.get() else { return };
                    let (ok, text) = match host.remote_tool(&peer, "pane_action", &msg["args"]) {
                        Ok(t) => (true, t),
                        Err(t) => (false, t),
                    };
                    send_to(&peer, json!({"t": "tool.result", "id": msg["id"], "ok": ok, "text": text}));
                });
            }
            "tool.call" => {
                let result = self.remote_tool(peer, msg["name"].as_str().unwrap_or_default(), &msg["args"]);
                let (ok, text) = match result {
                    Ok(t) => (true, t),
                    Err(t) => (false, t),
                };
                send_to(peer, json!({"t": "tool.result", "id": msg["id"], "ok": ok, "text": text}));
            }
            "tool.result" => {
                // A call this server's agent made on another machine.
                if let Some(call) = TOOL_WAITS.lock().remove(msg["id"].as_str().unwrap_or_default()) {
                    mcp_reply(&call, msg["ok"] == true, msg["text"].as_str().unwrap_or_default());
                }
            }
            "pane.new" => reply(self.new_pane(msg, peer)),
            "fs.list" => reply(crate::machine::list(msg["path"].as_str().unwrap_or("~"))),
            "workspace.new" => {
                let path = crate::machine::expand(msg["path"].as_str().unwrap_or("~"));
                if !path.is_dir() {
                    return reply(no("That folder doesn't exist on this server."));
                }
                let id = self.add_workspace(&path, msg["name"].as_str());
                let name = self.with_state(|s| s.workspaces.iter().find(|w| w.id == id).map(|w| w.name.clone()));
                reply(json!({"t": "ack", "ok": true, "workspaceId": id, "name": name}));
            }
            "workspace.remove" => {
                let key = msg["workspaceId"].as_str().or(msg["name"].as_str()).unwrap_or_default();
                match self.workspace_remove(key, &client_name(peer)) {
                    Ok(_) => reply(ok()),
                    Err(e) => reply(no(&e)),
                }
            }
            "server.key" if !peer.starts_with("phone:") => {
                let name = connect::get().map(|c| c.status().name).unwrap_or_default();
                match crate::machine::deploy_key(&name) {
                    Ok(key) => reply(json!({"t": "server.key", "key": key})),
                    Err(e) => reply(no(&format!("Couldn't make a deploy key: {e}"))),
                }
            }
            "git.clone" => {
                // A clone takes a while: answered from its own thread.
                let (peer, msg) = (peer.to_string(), msg.clone());
                std::thread::spawn(move || {
                    let Some(host) = HOST.get() else { return };
                    let url = msg["url"].as_str().unwrap_or_default();
                    let mut answer = match crate::machine::clone(url, msg["branch"].as_str(), msg["parent"].as_str().unwrap_or("~")) {
                        Ok(dest) => {
                            let id = host.add_workspace(&dest, None);
                            let name = host.with_state(|s| s.workspaces.iter().find(|w| w.id == id).map(|w| w.name.clone()));
                            json!({"t": "ack", "ok": true, "workspaceId": id, "name": name, "path": crate::machine::display(&dest)})
                        }
                        Err(e) => json!({"t": "ack", "ok": false, "error": e}),
                    };
                    answer["id"] = msg["id"].clone();
                    send_to(&peer, answer);
                });
            }
            "account.push" => {
                let answer = winfer_core::accounts_sync::on_push(peer, msg);
                if answer["ok"] == true {
                    eprintln!("signed in to {} as {} (pushed from {})", msg["provider"].as_str().unwrap_or_default(), answer["accountId"].as_str().unwrap_or_default(), client_name(peer));
                }
                reply(answer);
            }
            "git.login" => {
                let answer = winfer_core::git_logins::on_login(peer, msg);
                eprintln!("git logins from {}: {}", client_name(peer), answer["error"].as_str().map_or_else(|| answer["urls"].to_string(), str::to_string));
                if !msg["id"].is_null() {
                    reply(answer);
                }
            }
            "account.sync" => {
                if let Some(id) = winfer_core::accounts_sync::on_sync(peer, msg) {
                    crate::limits::on_credentials_synced(&id);
                }
            }
            "account.state" => winfer_core::accounts_sync::on_state(peer, msg),
            "server.update" => {
                // Takes a while (download): answered from its own thread, then the restart.
                let (peer, id, channel) = (peer.to_string(), msg["id"].clone(), asked_channel(msg));
                std::thread::spawn(move || {
                    let Some(host) = HOST.get() else { return };
                    // Not in the middle of an agent's update; kept until the restart.
                    let _one = winfer_core::remote_updates::exclusive();
                    let result = host.update(None, channel);
                    let mut answer = match &result {
                        Ok(v) => json!({"t": "ack", "ok": true, "version": v}),
                        Err(e) => json!({"t": "ack", "ok": false, "error": e}),
                    };
                    answer["id"] = id;
                    send_to(&peer, answer);
                    if result.is_ok() {
                        std::thread::sleep(std::time::Duration::from_secs(1));
                        crate::update::restart(&crate::update::exe().unwrap_or_default());
                    }
                });
            }
            // What can be updated here: this winferd and the agent CLIs (asks for the newest versions).
            "updates.get" if !peer.starts_with("phone:") => {
                let (peer, msg, channel) = (peer.to_string(), msg.clone(), asked_channel(msg));
                std::thread::spawn(move || {
                    let mut answer = winfer_core::remote_updates::report(&crate::update::told(channel), &msg);
                    answer["id"] = msg["id"].clone();
                    send_to(&peer, answer);
                });
            }
            "provider.update" if !peer.starts_with("phone:") => {
                eprintln!("updating {} for {}", msg["provider"].as_str().unwrap_or_default(), client_name(peer));
                let (peer, msg) = (peer.to_string(), msg.clone());
                std::thread::spawn(move || {
                    let mut answer = winfer_core::remote_updates::update_agent(&msg);
                    answer["id"] = msg["id"].clone();
                    send_to(&peer, answer);
                });
            }
            "usage.get" => {
                // Polling and reading the logs take a moment: answered from its own thread.
                let (peer, msg) = (peer.to_string(), msg.clone());
                std::thread::spawn(move || {
                    let Some(host) = HOST.get() else { return };
                    let mut answer = crate::limits::answer(host, &msg);
                    answer["id"] = msg["id"].clone();
                    send_to(&peer, answer);
                });
            }
            "mobile.pair" if !peer.starts_with("phone:") => {
                let mut answer = match crate::phone::start_pairing() {
                    Ok(p) => p,
                    Err(e) => json!({"error": e}),
                };
                answer["t"] = json!("mobile.pairing");
                reply(answer);
            }
            "mobile.revoke" if !peer.starts_with("phone:") => {
                let answer = crate::phone::revoke(msg["deviceId"].as_str().unwrap_or_default());
                if answer["ok"] == true {
                    // The mirror's next push lists the phones without it.
                    reply(ok());
                } else {
                    reply(no(answer["error"].as_str().unwrap_or("Couldn't unpair it.")));
                }
            }
            "connect.presence" => {}
            "pane.setup.cancel" => {
                let id = msg["paneId"].as_str().unwrap_or_default().to_string();
                let setup = self.state.lock().pane_setups.get(&id).cloned();
                match setup {
                    Some(s) => {
                        terminal::cancel_and_cleanup_setup(id, s, self.events.clone());
                        reply(ok());
                    }
                    None => reply(no("No setup in progress for that pane.")),
                }
            }
            "pane.setup.retry" => {
                let id = msg["paneId"].as_str().unwrap_or_default().to_string();
                let start_anyway = msg["startAnyway"] == true;
                let info = {
                    let s = self.state.lock();
                    let pane = s.pane(&id).cloned();
                    let setup = s.pane_setups.get(&id).cloned();
                    match (pane, setup) {
                        (Some(pane), Some(setup)) => Some((pane.clone(), SpawnSettings::of(&s, &pane), setup)),
                        _ => None,
                    }
                };
                match info {
                    Some((pane, mut settings, setup)) => {
                        if start_anyway && setup.can_start_anyway().is_none() {
                            return reply(no("Can't start anyway from this failed step."));
                        }
                        if pane.provider == "winfer" && pane.custom_title.as_deref().is_some_and(is_task_title) {
                            settings.auto_approve = true;
                            settings.system_prompt = [TASK_ROLE.trim(), ROUTING.trim(), settings.system_prompt.trim()]
                                .into_iter()
                                .filter(|p| !p.is_empty())
                                .collect::<Vec<_>>()
                                .join("\n\n");
                        }
                        let session = SESSIONS.get_or_create(&id, &self.events);
                        terminal::retry_setup(session, pane, settings, setup, start_anyway, self.events.clone());
                        reply(ok());
                    }
                    None => reply(no("No setup record for that pane.")),
                }
            }
            "thread.get" => {
                let Some(pane) = msg["paneId"].as_str().and_then(|id| self.state.lock().pane(id).cloned()) else {
                    return reply(json!({"t": "error", "error": "That agent is gone."}));
                };
                // A chat that isn't running starts, and replays its history into the thread.
                if pane.provider == "winfer" && SESSIONS.get(&pane.id).is_none_or(|s| !s.spawned.load(Ordering::Relaxed)) {
                    self.start_pane(&pane.id);
                }
                // Its changes go to the reader live (also the history a chat just started replays).
                if pane.provider == "winfer" {
                    crate::chats::watch(&pane.id, peer);
                }
                // A chat's thread from its events.
                if let Some(messages) = crate::chats::thread(&pane.id, msg["limit"].as_u64().unwrap_or(200).clamp(1, 500) as usize) {
                    return reply(json!({"t": "thread", "paneId": pane.id, "messages": messages, "source": "winfer"}));
                }
                // A terminal agent's transcript, read off the thread that waits on nothing.
                if pane.provider != "shell" {
                    let (client, id, limit) = (peer.to_string(), msg["id"].clone(), msg["limit"].as_u64().unwrap_or(200).clamp(1, 500) as usize);
                    std::thread::spawn(move || {
                        let found = crate::limits::transcript(&pane).and_then(|(provider, source)| {
                            let list = tauri::async_runtime::block_on(winfer_backend::mobile::mobile_thread(provider.clone(), source, Some(limit)))?;
                            (!list.is_empty()).then(|| (provider, serde_json::to_value(list).unwrap_or_default()))
                        });
                        let mut answer = match found {
                            Some((provider, messages)) => json!({"t": "thread", "paneId": pane.id, "messages": messages, "source": provider}),
                            None => screen_thread(&pane.id),
                        };
                        answer["id"] = id;
                        send_to(&client, answer);
                    });
                    return;
                }
                reply(screen_thread(&pane.id));
            }
            "config.get" => {
                let pane = msg["paneId"].as_str().unwrap_or_default();
                match crate::chats::config(pane) {
                    Some((_, models)) => reply(json!({"t": "config", "paneId": pane, "models": models})),
                    None => reply(json!({"t": "config", "paneId": pane, "models": []})),
                }
            }
            "models.get" => {
                let provider = msg["provider"].as_str().filter(|p| !p.is_empty() && *p != "default").map_or_else(|| self.state.lock().default_provider_id(), str::to_string);
                let (client, id) = (peer.to_string(), msg["id"].clone());
                std::thread::spawn(move || {
                    let mut answer = crate::chats::models(&provider);
                    answer["id"] = id;
                    send_to(&client, answer);
                });
            }
            "pane.set" => {
                let Some(pane) = msg["paneId"].as_str().and_then(|id| self.state.lock().pane(id).cloned()) else { return reply(no("That agent is gone.")) };
                let title = msg.get("title").and_then(Value::as_str);
                let (model, effort) = (msg["model"].as_str().filter(|m| !m.is_empty()), msg["effort"].as_str().filter(|e| !e.is_empty()));
                let mode = match msg["mode"].as_str().map(str::trim).filter(|m| !m.is_empty()) {
                    Some(raw) => match Mode::parse(raw) {
                        Some(m) => Some(m),
                        None => return reply(no("Unknown mode.")),
                    },
                    None => None,
                };
                if let Some(title) = title {
                    self.state.lock().rename_pane(&pane.id, title);
                    self.log(&pane, format!("Renamed from {}", client_name(peer)));
                    self.save();
                    self.push_changes();
                    if model.is_none() && effort.is_none() && mode.is_none() {
                        return reply(ok());
                    }
                }
                match crate::chats::set(&pane.id, model, effort, mode) {
                    Ok(()) => {
                        let what: Vec<String> = [
                            model.map(|m| winfer_core::code::names::model_name(m, None)),
                            effort.map(|e| format!("{e} effort")),
                            mode.map(|m| format!("{} mode", m.label())),
                        ]
                        .into_iter()
                        .flatten()
                        .collect();
                        self.log(&pane, format!("Set {} from {}", what.join(" · "), client_name(peer)));
                        reply(ok());
                    }
                    Err(e) => reply(no(&e)),
                }
            }
            "choose" => {
                let Some(pane) = msg["paneId"].as_str().and_then(|id| self.state.lock().pane(id).cloned()) else { return reply(no("That agent is gone.")) };
                if !crate::chats::asks_question(&pane.id) {
                    return reply(no("A winfer server can only answer a chat's questions so far."));
                }
                match crate::chats::answer(&pane.id, msg["option"].as_u64().unwrap_or(0).max(1) as usize, msg["text"].as_str().unwrap_or_default()) {
                    Ok(answer) => {
                        self.log(&pane, format!("Chose \"{}\" from {}", cut(&answer, 60), client_name(peer)));
                        reply(ok());
                    }
                    Err(e) => reply(no(&e)),
                }
            }
            "thread.settle" | "thread.archive" | "thread.close" => reply(match self.thread_action(kind, msg, &client_name(peer)) {
                Ok(trees) if !trees.is_empty() => return remove_worktrees(trees, peer, msg["id"].clone()),
                Ok(_) => ok(),
                Err(e) => no(&e),
            }),
            // A CLI's session becomes a WinferCode chat. Reads its log and waits for it to end: off
            // the event thread, which has to hear of that end.
            "pane.convert" => {
                let Some(host) = HOST.get() else { return };
                let (peer, id, pane) = (peer.to_string(), msg["id"].clone(), msg["paneId"].as_str().unwrap_or_default().to_string());
                std::thread::spawn(move || {
                    let done = host.convert_pane(&pane, &client_name(&peer));
                    let mut msg = match done {
                        Ok(()) => json!({"t": "ack", "ok": true}),
                        Err(e) => json!({"t": "ack", "ok": false, "error": e}),
                    };
                    msg["id"] = id;
                    send_to(&peer, msg);
                });
            }
            "send" | "approve" | "decline" | "interrupt" | "pane.close" | "pane.archive" => {
                let pane = msg["paneId"].as_str().or_else(|| msg["pane"].as_str()).and_then(|id| self.state.lock().pane(id).cloned());
                let Some(pane) = pane else { return reply(no("That agent is gone.")) };
                let via = client_name(peer);
                match kind {
                    "send" => {
                        let text = msg["text"].as_str().map(str::trim).unwrap_or_default();
                        // Files the phone uploaded first go with the text as `@"path"` mentions.
                        let text = match winfer_backend::uploads::mention_files(text, &msg["files"]) {
                            Ok(text) => text,
                            Err(e) => return reply(no(&e)),
                        };
                        let attachments = if pane.provider == "winfer" { attachments_from_json(&msg["attachments"]) } else { Vec::new() };
                        let mode = (pane.provider == "winfer")
                            .then(|| msg["mode"].as_str().map(str::trim).and_then(Mode::parse))
                            .flatten();
                        let text = text.as_str();
                        if text.is_empty() && attachments.is_empty() {
                            return reply(no("Nothing to send."));
                        }
                        if let Some(m) = mode {
                            let running_code = SESSIONS.get(&pane.id).is_some_and(|s| s.spawned.load(Ordering::Relaxed) && !s.exited.load(Ordering::Relaxed) && s.is_code());
                            if running_code {
                                write_chat(&pane.id, &Cmd::SetMode(m));
                            } else if let Some(p) = self.state.lock().pane_mut(&pane.id) {
                                p.mode = Some(m.id().to_string());
                            }
                        }
                        // A chat's question takes the text as its answer.
                        if !text.is_empty() && attachments.is_empty() && crate::chats::asks_question(&pane.id) {
                            if let Err(e) = crate::chats::answer(&pane.id, 0, text) {
                                return reply(no(&e));
                            }
                        } else if pane.provider == "winfer" && !attachments.is_empty() {
                            self.type_into_chat(&pane, text, attachments);
                        } else {
                            self.type_into(&pane, text);
                        }
                        let summary = if text.is_empty() { "attachment" } else { text };
                        self.log(&pane, format!("Answered from {via}: {}", cut(summary, 80)));
                    }
                    "approve" if crate::chats::decide(&pane.id, true) => self.log(&pane, format!("Approved from {via}")),
                    "decline" if crate::chats::decide(&pane.id, false) => self.log(&pane, format!("Declined from {via}")),
                    "approve" => {
                        let input = self.state.lock().providers.iter().find(|p| p.id == pane.provider).and_then(|p| p.approve_input.clone()).unwrap_or_else(|| "\r".into());
                        if let Some(session) = SESSIONS.get(&pane.id) {
                            session.send(&input);
                        }
                        self.log(&pane, format!("Approved from {via}"));
                    }
                    "decline" | "interrupt" => {
                        if let Some(session) = SESSIONS.get(&pane.id) {
                            if session.is_code() {
                                write_chat(&pane.id, &Cmd::Interrupt);
                            } else {
                                session.send(if pane.provider == "shell" { "\x03" } else { "\x1b" });
                            }
                        }
                        self.log(&pane, format!("{} from {via}", if kind == "decline" { "Declined" } else { "Interrupted" }));
                    }
                    "pane.archive" => {
                        let restore = msg["restore"] == true;
                        let changed = apply_archive(&mut self.state.lock(), &pane.id, restore);
                        if changed {
                            self.log(&pane, format!("{} from {via}", if restore { "Restored from archive" } else { "Archived" }));
                            self.save();
                            self.push_changes();
                        }
                    }
                    _ => match pane.worktree.clone().filter(|_| removes_worktree(msg)) {
                        Some(tree) => {
                            self.close_discarding(&pane, &tree.branch, &via);
                            return remove_worktrees(vec![tree], peer, msg["id"].clone());
                        }
                        None => self.close_pane(&pane.id),
                    },
                }
                reply(ok());
            }
            // Requests carry an id; the rest (the desktop's own mirror, acks) isn't for a server.
            other if !msg["id"].is_null() => reply(json!({"t": "error", "error": format!("unknown request {other}")})),
            _ => {}
        }
    }

    /// Turns the CLI session in a pane into a WinferCode chat in the same pane. Blocks.
    fn convert_pane(&self, id: &str, via: &str) -> Result<(), String> {
        let job = self.with_state(|s| winfer_core::convert::Job::of(s, id))?;
        let ready = job.run()?;
        self.with_state(|s| ready.apply(s))?;
        terminal::replaced(id);
        crate::chats::forget(id);
        crate::limits::forget(id);
        if let Some(pane) = self.with_state(|s| s.pane(id).cloned()) {
            self.log(&pane, format!("Converted to WinferCode from {via}"));
        }
        self.save();
        self.push_changes();
        self.start_pane(id);
        Ok(())
    }

    fn close_pane(&self, id: &str) {
        terminal::close(id);
        crate::chats::forget(id);
        self.state.lock().remove_pane(id);
    }

    /// Closes a pane whose worktree on `branch` is about to be removed.
    fn close_discarding(&self, pane: &Pane, branch: &str, via: &str) {
        self.log(pane, format!("Closed and discarded {branch} from {via}"));
        self.close_pane(&pane.id);
        crate::review::drop_for_pane(&pane.id);
    }

    /// A workspace for a folder on this server (the one already there, if any).
    fn add_workspace(&self, path: &std::path::Path, name: Option<&str>) -> String {
        let root = crate::machine::display(path);
        let mut s = self.state.lock();
        if let Some(ws) = s.workspaces.iter().find(|w| w.root_dir == root) {
            return ws.id.clone();
        }
        let name = name.map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| path.file_name().map_or(root.clone(), |n| n.to_string_lossy().to_string()));
        s.workspace_for_folder(&root, &name)
    }

    /// An agent's add_workspace (here or from another machine): a folder on this server, or a
    /// repository cloned first. Blocks while cloning.
    fn workspace_add(&self, a: &Value) -> Result<String, String> {
        let me = connect::get().map(|c| c.status().name).unwrap_or_else(|| "this server".into());
        let name = a["name"].as_str();
        let named = |id: &str| self.with_state(|s| s.workspaces.iter().find(|w| w.id == id).map(|w| w.name.clone())).unwrap_or_default();
        if let Some(url) = a["git_url"].as_str().filter(|u| !u.trim().is_empty()) {
            let dest = crate::machine::clone(url, a["branch"].as_str(), a["parent"].as_str().unwrap_or("~"))?;
            let id = self.add_workspace(&dest, name);
            return Ok(format!("Cloned into {} on {me}; it's workspace “{}” there.", crate::machine::display(&dest), named(&id)));
        }
        let path = a["path"].as_str().filter(|p| !p.trim().is_empty()).ok_or("Give a folder path or a git_url to clone.")?;
        let dir = crate::machine::expand(path);
        if !dir.is_dir() {
            return Err(format!("There's no folder {path} on {me}."));
        }
        let id = self.add_workspace(&dir, name);
        Ok(format!("Workspace “{}” ({}) is open on {me}.", named(&id), crate::machine::display(&dir)))
    }

    /// Removes a workspace (by id or name): its sessions close, the folder and worktrees stay.
    fn workspace_remove(&self, key: &str, by: &str) -> Result<String, String> {
        let me = connect::get().map(|c| c.status().name).unwrap_or_else(|| "this server".into());
        let Some((id, name, panes)) = self.with_state(|s| s.workspace_named(key).map(|w| (w.id.clone(), w.name.clone(), w.panes.iter().map(|p| p.id.clone()).collect::<Vec<_>>()))) else {
            let names = self.with_state(|s| s.workspaces.iter().filter(|w| w.is_user_workspace()).map(|w| w.name.clone()).collect::<Vec<_>>().join(", "));
            return Err(format!("No workspace “{key}” on {me}. There: {names}."));
        };
        for pane in &panes {
            terminal::close(pane);
            crate::chats::forget(pane);
        }
        self.with_state(|s| s.remove_workspace(&id));
        let n = panes.len();
        eprintln!("removed workspace {name} ({n} session{}), asked by {by}", if n == 1 { "" } else { "s" });
        Ok(format!("Removed workspace “{name}” from {me}{}; its folder stays.", if n == 0 { String::new() } else { format!(" and closed its {n} session{}", if n == 1 { "" } else { "s" }) }))
    }

    pub(crate) fn with_state<R>(&self, f: impl FnOnce(&mut AppState) -> R) -> R {
        f(&mut self.state.lock())
    }

    pub(crate) fn log(&self, pane: &Pane, text: String) {
        self.state.lock().log_activity(&pane.workspace_id, text, Some(pane.provider.clone()));
    }

    /// `answer_agent`: a chat's open questions, or Claude Code's single-choice picker.
    fn answer_pane(&self, pane: &Pane, answers: &Value, who: &str) -> Result<String, String> {
        let ask = pane_asks(pane).ok_or("Not answered: it isn't waiting on a question winfer can answer. Permission requests: remote_pane_action.")?;
        let asked = match &ask {
            PaneAsk::Chat(asked) => asked.clone(),
            PaneAsk::Picker(p) => vec![p.asked.clone()],
            PaneAsk::Unsupported => return Err(format!("Not answered: {PICKER_UNSUPPORTED}")),
        };
        let resolved = question::resolve(&asked, answers)?;
        let said = question::answered(&asked, &resolved);
        match ask {
            PaneAsk::Chat(_) => {
                for answer in &resolved {
                    crate::chats::answer(&pane.id, 0, answer)?;
                }
            }
            PaneAsk::Picker(picker) => {
                let (digit, typed) = picker.keys(&resolved[0])?;
                let session = SESSIONS.get(&pane.id).ok_or("It isn't running.")?;
                session.send(&digit);
                // "Type something" opens a text field: type the answer into it.
                if let Some(typed) = typed {
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        session.send(&typed);
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        session.send("\r");
                    });
                }
            }
            PaneAsk::Unsupported => {}
        }
        self.log(pane, cut(&format!("{who} answered: {said}"), 160).to_string());
        Ok(format!("Answered: {said}"))
    }

    pub(crate) fn type_into(&self, pane: &Pane, text: &str) {
        let running = SESSIONS.get(&pane.id).is_some_and(|s| s.spawned.load(Ordering::Relaxed) && !s.exited.load(Ordering::Relaxed));
        if !running {
            // Not started since the daemon started (or ended): start it, and the text goes in once
            // it's up (a chat takes it as its first message; a terminal agent once it has drawn).
            self.touch_thread_of(&pane.id);
            status::starts_with_prompt(&pane.id);
            if pane.provider == "winfer" {
                self.first_messages.lock().insert(pane.id.clone(), FirstChatMessage { text: text.to_string(), attachments: Vec::new() });
                self.start_pane(&pane.id);
            } else {
                self.start_pane(&pane.id);
                let (pane, text) = (pane.clone(), text.to_string());
                std::thread::spawn(move || {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                    while std::time::Instant::now() < deadline && SESSIONS.get(&pane.id).is_none_or(|s| s.read_text(5).trim().is_empty()) {
                        std::thread::sleep(std::time::Duration::from_millis(300));
                    }
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    // Once: an agent that didn't come up (not installed, signed out) isn't
                    // started again and again.
                    let up = SESSIONS.get(&pane.id).is_some_and(|s| s.spawned.load(Ordering::Relaxed) && !s.exited.load(Ordering::Relaxed));
                    if up && let (Some(host), Some(session)) = (HOST.get(), SESSIONS.get(&pane.id)) {
                        type_text(&session, &text);
                        // Enter only once the text is in its input: an agent still loading a long
                        // chat reads both at once, as a paste, and the message is never sent.
                        let shown = std::time::Instant::now() + std::time::Duration::from_secs(10);
                        while std::time::Instant::now() < shown && !shows(&session.read_text(60), &text) {
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        session.send("\r");
                        status::submitted(&mut *host.state.lock(), &pane.id, &text);
                    }
                });
            }
            status::submitted(&mut *self.state.lock(), &pane.id, text);
            return;
        }
        if pane.provider == "winfer" && SESSIONS.get(&pane.id).is_some_and(|s| s.is_code()) {
            send_chat_text(&pane.id, text);
        } else if let Some(session) = SESSIONS.get(&pane.id) {
            type_text(&session, text);
            session.send("\r");
        } else {
            return;
        }
        status::submitted(&mut *self.state.lock(), &pane.id, text);
    }

    fn type_into_chat(&self, pane: &Pane, text: &str, attachments: Vec<Attachment>) {
        let running = SESSIONS.get(&pane.id).is_some_and(|s| s.spawned.load(Ordering::Relaxed) && !s.exited.load(Ordering::Relaxed));
        if !running {
            self.touch_thread_of(&pane.id);
            status::starts_with_prompt(&pane.id);
            self.first_messages.lock().insert(pane.id.clone(), FirstChatMessage { text: text.to_string(), attachments });
            self.start_pane(&pane.id);
        } else if SESSIONS.get(&pane.id).is_some_and(|s| s.is_code()) {
            send_chat_message(&pane.id, text, &attachments);
        } else {
            return;
        }
        let summary = if text.trim().is_empty() { "Sent attachment" } else { text };
        status::submitted(&mut *self.state.lock(), &pane.id, summary);
    }

    fn new_pane(&self, req: &Value, peer: &str) -> Value {
        let (id, name, ws) = {
            let mut s = self.state.lock();
            // A workspace asked for by id is that one or none; without one, the first.
            let ws = match req["workspaceId"].as_str().filter(|id| !id.is_empty()) {
                Some(id) => s.workspaces.iter().find(|w| w.id == id),
                None => s.workspaces.first(),
            }
            .map(|w| w.id.clone());
            let Some(ws) = ws else { return json!({"t": "ack", "ok": false, "error": "That workspace is gone."}) };
            let wanted = req["provider"].as_str().filter(|p| !p.is_empty() && *p != "default").map_or_else(|| s.default_provider_id(), str::to_string);
            let Some(name) = s.providers.iter().find(|p| p.id == wanted && p.installed).map(|p| p.name.clone()) else {
                return json!({"t": "ack", "ok": false, "error": format!("{wanted} isn't installed on this server.")});
            };
            let req = match winfer_core::code::mobile::with_uploads(req, wanted == "winfer") {
                Ok(req) => req,
                Err(e) => return json!({"t": "ack", "ok": false, "error": e}),
            };
            let (add, first) = parse_new_pane_add(&req, ws.clone(), &wanted);
            let id = s.add_pane(&wanted, add);
            if let Some(first) = first {
                self.first_messages.lock().insert(id.clone(), first);
            }
            (id, name, ws)
        };
        let via = client_name(peer);
        self.state.lock().log_activity(&ws, format!("Started {name} from {via}"), None);
        self.start_pane(&id);
        json!({"t": "ack", "ok": true, "paneId": id})
    }

    fn is_task_orchestrator(&self, pane: &str) -> bool {
        self.state.lock().pane(pane).is_some_and(|p| p.provider == "winfer" && p.custom_title.as_deref().is_some_and(is_task_title))
    }

    /// The pane and what its process starts with; None while its setup waits for an answer.
    fn pane_to_start(&self, id: &str) -> Option<(Pane, SpawnSettings)> {
        let s = self.state.lock();
        if s.pane_setups.get(id).is_some_and(|st| st.blocks_auto_spawn()) {
            return None;
        }
        let pane = s.pane(id)?.clone();
        let mut settings = SpawnSettings::of(&s, &pane);
        // A task orchestrator for a desktop's Home: autonomous, with its role.
        if pane.provider == "winfer" && pane.custom_title.as_deref().is_some_and(is_task_title) {
            settings.auto_approve = true;
            settings.system_prompt = [TASK_ROLE.trim(), ROUTING.trim(), settings.system_prompt.trim()].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
        }
        Some((pane, settings))
    }

    /// Starts a pane's process (no window here: panes start when asked for). One of a settled
    /// thread only shows its history, until the thread is used again.
    fn start_pane(&self, id: &str) {
        let Some((pane, settings)) = self.pane_to_start(id) else { return };
        let session = SESSIONS.get_or_create(id, &self.events);
        if session.spawned.load(Ordering::Relaxed) {
            return;
        }
        if pane.provider == "winfer" {
            // `winferd code --serve`: JSON lines the desktop's chat view reads; typed text is a send.
            let pane_id = id.to_string();
            session.attach_code(CodeHooks {
                tap: Box::new({
                    let pane_id = pane_id.clone();
                    move |bytes| crate::chats::tap(&pane_id, bytes)
                }),
                input: Box::new(move |text| {
                    let text = text.trim_end_matches(['\r', '\n']);
                    if !text.trim().is_empty() {
                        send_chat_text(&pane_id, text);
                    }
                }),
            });
        }
        session.resize(120, 32);
        if pane.provider == "claude" {
            self.trust_workspace(&pane);
        }
        if pane.provider != "shell" && pane.resume && self.is_settled(id) {
            session.keep_down();
        }
        terminal::spawn(session, pane, settings, self.events.clone());
    }

    /// Claude Code asks before its first start in a project whether to trust it, and waits. The user
    /// chose the project when it was opened here, and nobody sits at a server to answer.
    fn trust_workspace(&self, pane: &Pane) {
        use winfer_backend::accounts;
        let root = self.with_state(|s| s.workspaces.iter().find(|w| w.id == pane.workspace_id).filter(|w| w.is_user_workspace()).map(|w| w.root_dir.clone()));
        let account = pane.account_id.clone().unwrap_or_else(|| accounts::default_id("claude"));
        let Some(root) = root else { return };
        if let Err(e) = accounts::trust_project(&account, &crate::machine::expand(&root)) {
            eprintln!("trusting {root} for Claude Code: {e}");
        }
    }

    // ---- terminals ----

    fn on_term(&self, peer: &str, msg: &Value) {
        let pane_id = msg["paneId"].as_str().unwrap_or_default().to_string();
        let Some(pane) = self.state.lock().pane(&pane_id).cloned() else {
            if msg["t"] == "term.attach" {
                connect::send(peer, json!({"t": "term.exit", "paneId": pane_id, "code": 0, "gone": true}));
            }
            return;
        };
        let size = |m: &Value| (m["cols"].as_u64().unwrap_or(120).clamp(2, 1000) as usize, m["rows"].as_u64().unwrap_or(32).clamp(2, 500) as usize);
        match msg["t"].as_str().unwrap_or_default() {
            "term.attach" => {
                if SESSIONS.get(&pane_id).is_none_or(|s| !s.spawned.load(Ordering::Relaxed)) {
                    self.start_pane(&pane_id);
                }
                let chat = SESSIONS.get(&pane_id).is_some_and(|s| s.is_code());
                connect_term::attach(&pane_id, peer, chat, &pane.provider);
                let (cols, rows) = size(msg);
                connect_term::set_sized_by(&pane_id, peer);
                if let Some(session) = SESSIONS.get(&pane_id) {
                    session.force_resize(cols, rows);
                }
            }
            "term.in" => {
                let data = String::from_utf8_lossy(&connect_term::unb64(msg["data"].as_str().unwrap_or_default())).to_string();
                if !data.is_empty() && let Some(session) = SESSIONS.get(&pane_id) {
                    session.write_remote(&data, peer);
                }
            }
            "term.resize" => {
                let (cols, rows) = size(msg);
                connect_term::set_sized_by(&pane_id, peer);
                if let Some(session) = SESSIONS.get(&pane_id) {
                    session.force_resize(cols, rows);
                }
            }
            _ => connect_term::detach(&pane_id, peer),
        }
    }

    // ---- agent tools ----

    /// Another machine's agent calling into this one (`tool.call`).
    fn remote_tool(&self, peer: &str, tool: &str, a: &Value) -> Result<String, String> {
        // A pane by number: this machine's order (all workspaces), as list_panes_all shows it.
        let mut a = a.clone();
        if let Some(n) = a["pane"].as_u64().or_else(|| a["pane"].as_str().and_then(|t| t.trim().parse().ok())) {
            let s = self.state.lock();
            let id = s.workspaces.iter().flat_map(ordered).filter(|p| !p.archived).nth((n as usize).wrapping_sub(1)).map(|p| p.id.clone());
            a["pane"] = json!(id.ok_or_else(|| format!("No pane {n} here. list_remote_panes shows them."))?);
        }
        let a = &a;
        match tool {
            "remove_workspace" => self.workspace_remove(a["workspace"].as_str().unwrap_or_default(), &client_name(peer)),
            "list_panes_all" => {
                let s = self.state.lock();
                let me = connect::get().map(|c| c.status().name).unwrap_or_default();
                let spaces = s.workspaces.iter().map(|w| w.name.clone()).collect::<Vec<_>>().join(", ");
                let rows: Vec<String> = s
                    .workspaces
                    .iter()
                    .flat_map(|w| ordered(w).into_iter().filter(|p| !p.archived).map(move |p| (w, p)))
                    .enumerate()
                    .map(|(i, (w, p))| format!("{me}:{} · {} · {} · workspace {} · {}", i + 1, p.provider, status_name(p.status), w.name, s.pane_label(p)))
                    .collect();
                Ok(format!("{me} (online) · workspaces: {spaces}:\n{}", if rows.is_empty() { "(no panes)".into() } else { rows.join("\n") }))
            }
            "pane_action" if a["action"] == "close" && a["remove_worktree"] == true => {
                let pane = self.state.lock().pane(a["pane"].as_str().unwrap_or_default()).cloned().ok_or("No such pane on this machine.")?;
                let tree = pane.worktree.clone().ok_or("Not closed: that pane has no worktree of its own. Close it without remove_worktree.")?;
                let branch = tree.branch.clone();
                self.close_discarding(&pane, &branch, &client_name(peer));
                winfer_core::worktree_cleanup::discard(&[tree]).map_err(|e| format!("Closed the pane, but couldn't remove its worktree: {e}"))?;
                Ok(format!("Closed the pane and deleted its worktree and the branch {branch}."))
            }
            "pane_action" => {
                let (kind, restore) = match a["action"].as_str().unwrap_or_default() {
                    "approve" => ("approve", None),
                    "decline" => ("decline", None),
                    "interrupt" => ("interrupt", None),
                    "archive" => ("pane.archive", Some(false)),
                    "restore" => ("pane.archive", Some(true)),
                    "close" => ("pane.close", None),
                    other => return Err(format!("Unknown action “{other}”.")),
                };
                let mut msg = json!({"t": kind, "paneId": a["pane"], "id": "tool-action"});
                if let Some(restore) = restore {
                    msg["restore"] = json!(restore);
                }
                self.on_message(peer, &msg);
                Ok("Done.".into())
            }
            "read_pane" => {
                let id = a["pane"].as_str().unwrap_or_default();
                self.state.lock().pane(id).ok_or("No such pane on this machine.")?;
                let lines = a["lines"].as_f64().unwrap_or(80.0).clamp(1.0, 400.0) as usize;
                let pane = self.state.lock().pane(id).cloned();
                let asks = pane.and_then(|p| pane_asks(&p)).map_or_else(String::new, |q| format!("\n\n{}", q.describe()));
                // A WinferCode pane is a chat, not a terminal screen: its transcript.
                if let Some(text) = crate::chats::transcript(id, lines) {
                    return Ok(text + &asks);
                }
                let session = SESSIONS.get(id).ok_or("That pane hasn't started yet.")?;
                let text = session.read_text(lines);
                Ok(if text.is_empty() { "(no output yet)".to_string() } else { text } + &asks)
            }
            "answer_agent" => {
                let pane = self.state.lock().pane(a["pane"].as_str().unwrap_or_default()).cloned().ok_or("No such pane on this machine.")?;
                let who = if peer.is_empty() { "Its task orchestrator".to_string() } else { client_name(peer) };
                self.answer_pane(&pane, &a["answers"], &who)
            }
            "send_to_pane" => {
                let id = a["pane"].as_str().unwrap_or_default();
                let pane = self.state.lock().pane(id).cloned().ok_or("No such pane on this machine.")?;
                let text = a["text"].as_str().unwrap_or_default();
                if text.is_empty() {
                    return Err("Nothing to send.".into());
                }
                // A message wouldn't answer an open question (and in a terminal picker its Enter
                // would pick whatever is highlighted).
                if let Some(q) = pane_asks(&pane) {
                    return Err(format!("Not sent: it's waiting on a question, which a message doesn't answer. Answer it with answer_agent (then send the rest), or ask the user.\n\n{}", q.describe()));
                }
                // A pane that isn't running starts, and gets the text once it's up (type_into).
                let running = SESSIONS.get(id).is_some_and(|s| s.spawned.load(Ordering::Relaxed) && !s.exited.load(Ordering::Relaxed));
                self.type_into(&pane, text);
                Ok(if running { "Sent.".into() } else { "Starting it; the text goes in once it's up (a few seconds).".into() })
            }
            "spawn_agent" => {
                let ws = spawn_workspace(&self.state.lock(), a["workspace"].as_str())?;
                let req = json!({"workspaceId": ws, "provider": a["provider"], "text": a["prompt"], "worktree": a["worktree"], "model": a["model"], "effort": a["effort"], "role": a["role"], "title": a["title"], "parent": a["parent"]});
                let r = self.new_pane(&req, "");
                if r["ok"] != true {
                    return Err(r["error"].as_str().unwrap_or("Couldn't start it.").to_string());
                }
                let name = connect::get().map(|c| c.status().name).unwrap_or_default();
                // Its address in this machine's order, as list_panes_all numbers it.
                let id = r["paneId"].as_str().unwrap_or_default();
                let n = self.with_state(|s| s.workspaces.iter().flat_map(ordered).filter(|p| !p.archived).position(|p| p.id == id));
                let what = a["provider"].as_str().unwrap_or("the agent");
                Ok(match n {
                    Some(i) => format!("Started {what} as {name}:{}", i + 1),
                    None => format!("Started {what} (on {name}; see list_remote_panes for its address)"),
                })
            }
            _ => Err(format!("{tool} can't be called from another machine.")),
        }
    }

    /// Connect's tools for this server's agents. None: not one of them; Some(None): answered later.
    fn connect_tool(&self, call: &str, tool: &str, me: &str, a: &Value) -> Option<Option<Result<String, String>>> {
        let connect = connect::get()?;
        let pane_ref = a["pane"].as_str().and_then(|t| t.rsplit_once(':')).filter(|(_, n)| n.trim().parse::<u32>().is_ok());
        let caller = || {
            let s = self.state.lock();
            let who = s.pane(me).map_or("An agent".to_string(), |p| s.provider_name(&p.provider));
            format!("{who} on {}", connect.status().name)
        };
        let result = match tool {
            "__plugin_tools" => {
                let mut tools = server_tools();
                if self.is_task_orchestrator(me) {
                    tools.push(question::tool());
                }
                Ok(Value::Array(tools).to_string())
            }
            "list_machines" => {
                let rows: Vec<String> = connect
                    .status()
                    .peers
                    .iter()
                    .map(|p| {
                        let kind = if p.kind == winfer_connect::pairing::Kind::Server { "server" } else { "desktop" };
                        format!("{} · {kind} · {}", p.name, p.link.via.map_or("offline".to_string(), |v| format!("online ({v})")))
                    })
                    .collect();
                let here = self.with_state(|s| s.workspaces.iter().filter(|w| w.is_user_workspace()).map(|w| w.name.clone()).collect::<Vec<_>>().join(", "));
                let me = format!("You're on {} (server, this machine; workspaces: {here}). Its files and commands are yours directly; the machines below only through these tools:", connect.status().name);
                let mut out = if rows.is_empty() { format!("{me}\nNo paired machines.") } else { format!("{me}\n{}", rows.join("\n")) };
                if let Some(more) = winfer_connect::linkable_line(&connect.linkable()) {
                    out = format!("{out}\n{more}");
                }
                Ok(out)
            }
            winfer_connect::LINK_TOOL => {
                let (agent, thread) = {
                    let s = self.state.lock();
                    s.pane(me).map_or(("An agent".to_string(), String::new()), |p| (s.provider_name(&p.provider), s.pane_label(p)))
                };
                // An untitled pane is labelled by its agent.
                let thread = if thread == agent { String::new() } else { thread };
                let by = winfer_connect::LinkBy { agent, thread, reason: a["reason"].as_str().unwrap_or_default().into() };
                let call = call.to_string();
                let done = move |r: Result<String, String>| mcp_reply(&call, r.is_ok(), &r.unwrap_or_else(|e| e));
                return match connect.request_link(a["machine"].as_str().unwrap_or_default(), by, Box::new(done)) {
                    Ok(()) => Some(None),
                    Err(e) => Some(Some(Err(e))),
                };
            }
            "list_remote_panes" => return Some(self.forward(call, a["machine"].as_str().unwrap_or_default(), "list_panes_all", json!({}), &caller())),
            "add_workspace" => {
                let (call, a) = (call.to_string(), a.clone());
                std::thread::spawn(move || {
                    let Some(host) = HOST.get() else { return };
                    match host.workspace_add(&a) {
                        Ok(t) => mcp_reply(&call, true, &t),
                        Err(t) => mcp_reply(&call, false, &t),
                    }
                });
                return Some(None);
            }
            "remove_workspace" => {
                let key = a["workspace"].as_str().unwrap_or_default();
                let mine = self.with_state(|s| s.pane(me).map(|p| p.workspace_id.clone()));
                if mine.is_some() && self.with_state(|s| s.workspace_named(key).map(|w| w.id.clone())) == mine {
                    return Some(Some(Err("That's the workspace you're running in: it can't be removed from inside it.".into())));
                }
                self.workspace_remove(key, &caller())
            }
            "new_remote_workspace" => {
                let args = json!({"path": a["path"], "git_url": a["git_url"], "branch": a["branch"], "parent": a["parent"], "name": a["name"]});
                return Some(self.forward_for(call, a["machine"].as_str().unwrap_or_default(), "add_workspace", args, &caller(), 600));
            }
            "remove_remote_workspace" => {
                return Some(self.forward(call, a["machine"].as_str().unwrap_or_default(), "remove_workspace", json!({"workspace": a["workspace"]}), &caller()));
            }
            "spawn_remote_agent" => {
                let args = json!({"provider": a["provider"], "prompt": a["prompt"], "worktree": a["worktree"], "workspace": a["workspace"], "model": a["model"], "effort": a["effort"]});
                return Some(self.forward(call, a["machine"].as_str().unwrap_or_default(), "spawn_agent", args, &caller()));
            }
            "answer_agent" if !self.is_task_orchestrator(me) => Err("Only winfer's orchestrators answer another agent's questions.".into()),
            "read_pane" | "send_to_pane" | "answer_agent" if pane_ref.is_some() => {
                let (machine, n) = pane_ref?;
                let mut args = a.clone();
                args["pane"] = json!(n.trim());
                return Some(self.forward(call, machine, tool, args, &caller()));
            }
            "remote_pane_action" => {
                let Some((machine, n)) = pane_ref else { return Some(Some(Err("Give the pane as \"<machine>:<number>\" (list_remote_panes).".into()))) };
                return Some(self.forward(call, machine, "pane_action", json!({"pane": n.trim(), "action": a["action"], "remove_worktree": a["remove_worktree"] == true}), &caller()));
            }
            "list_reviews" => {
                let msg = crate::review::message();
                let mut rows: Vec<String> = msg["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|r| {
                        let stats = &r["stats"];
                        let changes = stats["files"].as_array().map_or(String::new(), |f| format!(" · {} files +{} −{}", f.len(), stats["adds"], stats["dels"]));
                        let tests = match r["tests"]["run"]["ok"].as_bool() {
                            Some(ok) => format!(" · tests {}", if ok { "passed" } else { "failed" }),
                            None => String::new(),
                        };
                        let summary = r["summary"]["text"].as_str().map_or(String::new(), |t| format!("\n  {}", t.replace('\n', " ")));
                        format!("review {} · {} · {}{changes}{tests}{summary}", r["id"].as_str().unwrap_or_default(), r["provider"].as_str().unwrap_or_default(), r["branch"].as_str().unwrap_or("no worktree"))
                    })
                    .collect();
                if rows.is_empty() {
                    rows.push("No open reviews on this server.".into());
                }
                let queue: Vec<String> = msg["queue"].as_array().into_iter().flatten().map(|q| format!("{} → {}: {}", q["branch"].as_str().unwrap_or_default(), q["base"].as_str().unwrap_or_default(), q["state"].as_str().unwrap_or_default())).collect();
                if !queue.is_empty() {
                    rows.push(format!("Merge queue:\n{}", queue.join("\n")));
                }
                Ok(rows.join("\n"))
            }
            "review_action" => {
                let kind = match a["action"].as_str().unwrap_or_default() {
                    "merge" => "review.merge",
                    "tests" => "review.tests",
                    "send" => "review.send",
                    "discard" => "review.discard",
                    "dismiss" => "review.dismiss",
                    other => return Some(Some(Err(format!("Unknown action “{other}”: merge, tests, send, discard or dismiss.")))),
                };
                let host = HOST.get()?;
                let (call, msg) = (call.to_string(), json!({"t": kind, "reviewId": a["review"], "tests": a["tests"] == true, "text": a["text"]}));
                // Tests and merges take a while: off the event thread.
                std::thread::spawn(move || {
                    let answer = crate::review::on_request(host, &msg);
                    let ok = answer["ok"] != false;
                    let done = match msg["t"].as_str() {
                        Some("review.merge") => "Queued for merging; list_reviews shows the merge queue.",
                        Some("review.tests") => "Running its tests; list_reviews shows the result.",
                        _ => "Done.",
                    };
                    mcp_reply(&call, ok, answer["error"].as_str().unwrap_or(if ok { done } else { "That didn't work." }));
                });
                return Some(None);
            }
            _ => return None,
        };
        Some(Some(result))
    }

    /// Runs `tool` on a paired machine; the MCP call is answered when it replies (or in 30 s).
    fn forward(&self, call: &str, machine: &str, tool: &str, args: Value, caller: &str) -> Option<Result<String, String>> {
        self.forward_for(call, machine, tool, args, caller, 30)
    }

    /// `forward`, waiting up to `secs` (clones take longer).
    fn forward_for(&self, call: &str, machine: &str, tool: &str, args: Value, caller: &str, secs: u64) -> Option<Result<String, String>> {
        let connect = connect::get()?;
        let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        let peers = connect.peers();
        let Some(peer) = peers.iter().find(|p| p.peer_id == machine || norm(&p.name) == norm(machine)) else {
            return Some(Err(format!("No paired machine called “{machine}”. Paired: {}.", peers.iter().map(|p| p.name.clone()).collect::<Vec<_>>().join(", "))));
        };
        if !connect.is_up(&peer.peer_id) {
            return Some(Err(format!("{} is offline.", peer.name)));
        }
        let id = format!("st-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        TOOL_WAITS.lock().insert(id.clone(), call.to_string());
        connect::send(&peer.peer_id, json!({"t": "tool.call", "id": id, "name": tool, "args": args, "caller": caller}));
        let name = peer.name.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            if let Some(call) = TOOL_WAITS.lock().remove(&id) {
                mcp_reply(&call, false, &format!("{name} didn't answer in time."));
            }
        });
        None
    }

    /// An agent on this server calling winfer's tools (`winferd mcp-stdio`).
    fn on_mcp_call(&self, payload: &Value) {
        let call = payload["id"].as_str().unwrap_or_default().to_string();
        let tool = payload["tool"].as_str().unwrap_or_default();
        let me = payload["paneId"].as_str().unwrap_or_default();
        let a = &payload["args"];
        // Winfer Connect: other machines, their panes (`machine:N`), this server's reviews.
        match self.connect_tool(&call, tool, me, a) {
            Some(Some(result)) => {
                let (ok, text) = match result {
                    Ok(t) => (true, t),
                    Err(t) => (false, t),
                };
                return mcp_reply(&call, ok, &text);
            }
            Some(None) => return,
            None => {}
        }
        let result = match tool {
            "list_panes" => {
                let s = self.state.lock();
                let ws = s.pane(me).and_then(|p| s.workspaces.iter().find(|w| w.id == p.workspace_id)).or(s.workspaces.first());
                match ws {
                    Some(ws) => Ok(format!(
                        "Workspace “{}” ({}):\n{}",
                        ws.name,
                        ws.root_dir,
                        ordered(ws).iter().enumerate().map(|(i, p)| format!("{}. {} · {}{}", i + 1, s.provider_name(&p.provider), status_name(p.status), if p.id == me { " · (you)" } else { "" })).collect::<Vec<_>>().join("\n")
                    )),
                    None => Err("No workspace.".into()),
                }
            }
            "answer_agent" if !self.is_task_orchestrator(me) => Err("Only winfer's orchestrators answer another agent's questions.".into()),
            "read_pane" | "send_to_pane" | "answer_agent" => {
                // Numbers are this workspace's order, as list_panes shows them.
                let id = {
                    let s = self.state.lock();
                    let ws = s.pane(me).and_then(|p| s.workspaces.iter().find(|w| w.id == p.workspace_id)).or(s.workspaces.first());
                    let n = a["pane"].as_u64().or_else(|| a["pane"].as_str().and_then(|t| t.parse().ok()));
                    ws.and_then(|w| n.and_then(|n| ordered(w).get((n as usize).wrapping_sub(1)).map(|p| p.id.clone())))
                };
                match id {
                    Some(id) => {
                        let args = json!({"pane": id, "lines": a["lines"], "text": a["text"], "answers": a["answers"]});
                        if tool == "read_pane"
                            && let Some(wait) = mcp::PaneWait::of(a)
                        {
                            return read_later(call, id, args, wait);
                        }
                        self.remote_tool("", tool, &args)
                    }
                    None => Err("No such pane. list_panes shows them.".into()),
                }
            }
            "spawn_agent" => {
                let mut with_parent = a.clone();
                if !me.is_empty() && with_parent.get("parent").is_none_or(Value::is_null) {
                    with_parent["parent"] = json!(me);
                }
                self.remote_tool("", tool, &with_parent)
            }
            // Models: what WinferCode agents here can run, and switching one mid-run.
            "list_models" => {
                let models = crate::chats::config(me).map(|(_, m)| m).unwrap_or_default();
                if models.is_empty() {
                    Ok("No models known yet (only WinferCode agents list them).".into())
                } else {
                    Ok(models.iter().map(|m| format!("- {} · {} · effort: {}", m["id"].as_str().unwrap_or_default(), m["name"].as_str().unwrap_or_default(), m["efforts"].as_array().map(|e| e.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("/")).unwrap_or_default())).collect::<Vec<_>>().join("\n"))
                }
            }
            "set_model" => {
                let id = {
                    let s = self.state.lock();
                    let ws = s.pane(me).and_then(|p| s.workspaces.iter().find(|w| w.id == p.workspace_id)).or(s.workspaces.first());
                    let n = a["pane"].as_u64().or_else(|| a["pane"].as_str().and_then(|t| t.rsplit('/').next()?.trim().parse().ok()));
                    ws.and_then(|w| n.and_then(|n| ordered(w).get((n as usize).wrapping_sub(1)).map(|p| p.id.clone())))
                };
                let text = |k: &str| a[k].as_str().map(str::trim).filter(|v| !v.is_empty());
                match id {
                    Some(id) if id == me => Err("That's you: switch your agents, not yourself.".into()),
                    Some(id) => crate::chats::set(&id, text("model"), text("effort"), None).map(|()| "Switches from its next turn; WinferCode hands its conversation over.".to_string()),
                    None => Err("No such pane. list_panes shows them.".into()),
                }
            }
            "open_file" => {
                let path = winfer_core::terminal::tool_path(a["path"].as_str().unwrap_or_default().trim());
                if path.is_empty() {
                    Err("path is empty".into())
                } else {
                    let (cwd, ws_id, roots) = {
                        let s = self.state.lock();
                        let pane = s.pane(me);
                        let ws = pane.and_then(|p| s.workspaces.iter().find(|w| w.id == p.workspace_id)).or(s.workspaces.first());
                        let cwd = pane.map(|p| p.cwd.clone()).filter(|c| !c.is_empty()).or_else(|| ws.map(|w| w.root_dir.clone())).unwrap_or_else(|| "~".into());
                        let roots = ws.map(|w| vec![w.root_dir.clone()]);
                        (cwd, ws.map(|w| w.id.clone()), roots)
                    };
                    let found = tauri::async_runtime::block_on(winfer_backend::files::files_resolve(cwd.clone(), vec![path.clone()], roots))
                        .into_iter()
                        .next()
                        .flatten();
                    match found {
                        Some(found) => {
                            let line = a["line"].as_u64();
                            connect::broadcast(&json!({ "t": "file.open", "path": found, "line": line, "workspaceId": ws_id }));
                            Ok(format!("Sent {found} to connected winfer desktops to show in the file viewer."))
                        }
                        None => Err(format!("No file at {path} (relative paths start from {cwd}).")),
                    }
                }
            }
            "notify_user" => Ok("Noted (a winfer server shows it on the machines it's paired with as the pane's status).".into()),
            _ => Err(format!("{tool} isn't available on a winfer server yet.")),
        };
        let (ok, text) = match result {
            Ok(t) => (true, t),
            Err(t) => (false, t),
        };
        if let Ok(reply) = serde_json::from_value(json!({ "ok": ok, "text": text })) {
            mcp::mcp_respond(call, reply);
        }
    }
}

/// A command to a chat pane's `winferd code --serve` process.
/// Sends to whoever asked: a paired machine (its peer id) or a phone paired with this server
/// (`phone:<device>`).
pub(crate) fn send_to(client: &str, msg: Value) {
    match client.strip_prefix("phone:") {
        Some(device) => {
            let _ = winfer_backend::mobile::mobile_send(Some(device.to_string()), msg);
        }
        None => connect::send(client, msg),
    }
}

/// To every paired machine and phone (a `status` that isn't silent also pushes to phones).
fn broadcast(msg: Value) {
    connect::broadcast(&msg);
    let _ = winfer_backend::mobile::mobile_send(None, msg);
}

/// The release channel a client wants winferd's update from: the one it names, else this build's.
fn asked_channel(msg: &Value) -> Channel {
    msg["channel"].as_str().and_then(Channel::parse).unwrap_or_else(crate::update::own_channel)
}

/// "your phone", or the paired machine's name.
fn client_name(client: &str) -> String {
    if client.starts_with("phone:") { "your phone".into() } else { connect::peer_name(client).unwrap_or_else(|| "another machine".into()) }
}

/// Parses a `pane.new` request into `AddPane` plus an optional queued first chat message
/// (for WinferCode panes, which take their first message over the JSON command stream once up).
fn parse_new_pane_add(req: &Value, ws: String, wanted: &str) -> (AddPane, Option<FirstChatMessage>) {
    let prompt = req["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
    let model = req["model"].as_str().map(str::trim).filter(|m| !m.is_empty()).map(str::to_string);
    let effort = req["effort"].as_str().map(str::trim).filter(|e| !e.is_empty() && *e != "default").map(str::to_string);
    let mode = (wanted == "winfer")
        .then(|| req["mode"].as_str().map(str::trim).and_then(Mode::parse).map(|m| m.id().to_string()))
        .flatten();
    let attachments = if wanted == "winfer" { attachments_from_json(&req["attachments"]) } else { Vec::new() };
    let worktree = req["worktree"].as_bool();
    let worktree_branch = req["worktreeBranch"].as_str().map(str::trim).filter(|b| !b.is_empty()).map(str::to_string);
    // A desktop's Home started a task orchestrator here: named "Task N · goal" (how Home
    // finds it again, and how it's known as one after a restart).
    let custom_title = req["title"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(|t| t.chars().take(120).collect::<String>());
    let custom_title = match (req["role"].as_str(), custom_title) {
        (Some("task"), Some(t)) if is_task_title(&t) => Some(t),
        (Some("task"), Some(t)) => Some(format!("Task · {t}")),
        (_, t) => t,
    };
    let parent_pane = req["parent"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    if wanted == "winfer" && (prompt.is_some() || !attachments.is_empty()) {
        // A chat takes its first message as a command once it's up.
        let add = AddPane { workspace_id: Some(ws), model, effort, mode, worktree, worktree_branch, custom_title, parent_pane, ..Default::default() };
        let first = FirstChatMessage { text: prompt.unwrap_or_default(), attachments };
        (add, Some(first))
    } else {
        (AddPane { workspace_id: Some(ws), prompt, model, effort, mode, worktree, worktree_branch, custom_title, parent_pane, ..Default::default() }, None)
    }
}

/// Builds a `Cmd::Send` for a chat message with attachments.
fn chat_send_cmd(text: &str, attachments: &[Attachment]) -> Cmd {
    let (images, files) = pack_attachments(attachments);
    Cmd::Send { text: text.trim().to_string(), images, files, skill: None, steer: false }
}

/// Sends a message (with optional attachments) to a WinferCode chat pane.
fn send_chat_message(pane_id: &str, text: &str, attachments: &[Attachment]) {
    if attachments.is_empty() {
        send_chat_text(pane_id, text);
        return;
    }
    let cmd = chat_send_cmd(text, attachments);
    let echo = connect_term::chat_echo(&cmd.line());
    if !echo.is_empty() {
        crate::chats::tap(pane_id, echo.as_bytes());
    }
    write_chat(pane_id, &cmd);
}

/// A message to a chat. One line goes in as typed text, which the chat shows as your message to
/// everyone following it; text it would take for an approval answer (`y`, `n`, `1`, `3`) and
/// several lines go as a command, noted in the server's copy of the chat.
fn send_chat_text(pane_id: &str, text: &str) {
    let text = text.trim();
    if text.contains('\n') || matches!(text, "y" | "n" | "1" | "3") {
        crate::chats::note_user(pane_id, text);
        write_chat(pane_id, &Cmd::Send { text: text.to_string(), images: vec![], files: vec![], skill: None, steer: false });
    } else {
        let line = format!("{text}\n");
        // Standing by: it goes in once the agent is up again.
        if SESSIONS.get(pane_id).is_some_and(|s| s.hold(&line)) {
            return;
        }
        let id = pane_id.to_string();
        backend::background(move || {
            let _ = pty::pty_write(backend::app().state(), id, line);
        });
    }
}

/// The thread a pane belongs to, by its key.
fn thread_key_of(s: &AppState, pane: &str) -> Option<String> {
    thread_share::pane_threads(s).into_iter().find(|t| t.main.as_deref() == Some(pane) || t.panes.iter().any(|p| p == pane)).map(|t| t.key)
}

/// Threads with something to decide (settled, or with agents standing by): their key, whether
/// they're settled, and their agents. An archived agent that stands by stays down.
fn standby_facts(s: &AppState, fact: impl Fn(&Pane) -> PaneFacts) -> Vec<(String, bool, Vec<PaneFacts>)> {
    thread_share::pane_threads(s)
        .into_iter()
        .filter_map(|t| {
            let settled = s.thread_marks.settled(&t.key).is_some();
            let facts: Vec<PaneFacts> = t.main.iter().chain(&t.panes).filter_map(|p| s.pane(p)).map(|p| (p.archived, fact(p))).filter(|(archived, f)| !(*archived && f.standby)).map(|(_, f)| f).collect();
            (settled || facts.iter().any(|f| f.standby)).then_some((t.key, settled, facts))
        })
        .collect()
}

/// A thread of what the agent's terminal shows (no transcript to read).
fn screen_thread(pane_id: &str) -> Value {
    let screen = SESSIONS.get(pane_id).map(|s| s.read_text(120)).unwrap_or_default();
    let screen = screen.trim_end();
    let messages = if screen.is_empty() { json!([]) } else { json!([{"id": "screen", "role": "assistant", "text": format!("```\n{screen}\n```"), "ts": winfer_core::usage::now_ms()}]) };
    json!({"t": "thread", "paneId": pane_id, "messages": messages, "source": "screen"})
}

/// The picture of the pane's thread a phone's `media` asks for (feature `pictures`).
fn picture_answer(pane: &Pane, msg: &Value) -> Result<Value, String> {
    use winfer_core::code::mobile::{NOT_NAMED, names_picture, picture};
    let source = match crate::chats::asked_picture(&pane.id, msg) {
        Some(found) => found?,
        // A terminal agent: a file its transcript names.
        None => {
            let path = msg["path"].as_str().ok_or("That chat isn't open.")?;
            let (provider, from) = crate::limits::transcript(pane).ok_or(NOT_NAMED)?;
            let list = tauri::async_runtime::block_on(winfer_backend::mobile::mobile_thread(provider, from, Some(500))).unwrap_or_default();
            list.iter().any(|m| names_picture(&m.text, path)).then(|| path.to_string()).ok_or(NOT_NAMED)?
        }
    };
    picture(&source, pane.worktree.as_ref().map_or(&pane.cwd, |w| &w.path))
}

/// The answer to a phone's `upload` chunk.
fn upload_answer(msg: &Value) -> Value {
    match winfer_backend::uploads::handle(msg) {
        Ok(v) => json!({"t": "ack", "ok": true, "received": v["received"]}),
        Err(e) => json!({"t": "ack", "ok": false, "error": e}),
    }
}

pub(crate) fn write_chat(pane_id: &str, cmd: &Cmd) {
    let line = format!("{}\n", cmd.json());
    // Standing by: taken (and shown on the machines following it) to go in once it's up again.
    if SESSIONS.get(pane_id).is_some_and(|s| s.hold(&line)) {
        return;
    }
    let echo = connect_term::chat_echo(&line);
    if !echo.is_empty() {
        connect_term::tap(pane_id, echo.as_bytes(), true);
    }
    let id = pane_id.to_string();
    backend::background(move || {
        let _ = pty::pty_write(backend::app().state(), id, line);
    });
}

/// The workspace another machine's spawn_agent starts in (its id): the one named, else the
/// first. Never a new one.
fn spawn_workspace(s: &AppState, name: Option<&str>) -> Result<String, String> {
    let mut user = s.workspaces.iter().filter(|w| w.is_user_workspace());
    let found = match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => user.find(|w| w.name.eq_ignore_ascii_case(n)),
        None => user.next(),
    };
    found.map(|w| w.id.clone()).ok_or_else(|| {
        let names: Vec<&str> = s.workspaces.iter().filter(|w| w.is_user_workspace()).map(|w| w.name.as_str()).collect();
        match name {
            _ if names.is_empty() => "No workspace is open on this server: open one with new_remote_workspace.".to_string(),
            n => format!("No workspace “{}” here. Workspaces: {}.", n.unwrap_or_default(), names.join(", ")),
        }
    })
}

/// Tiled panes in layout order, then headless sub-threads, then archived; never other machines' (remote tiles).
fn ordered(ws: &Workspace) -> Vec<&Pane> {
    ws.ordered_panes().into_iter().filter(|p| p.remote.is_none()).collect()
}

fn status_name(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Idle => "idle",
        AgentStatus::Working => "working",
        AgentStatus::NeedsInput => "needs-input",
        AgentStatus::Done => "done",
        AgentStatus::Error => "error",
    }
}

fn cut(text: &str, n: usize) -> String {
    if text.chars().count() > n { format!("{}…", text.chars().take(n).collect::<String>()) } else { text.to_string() }
}

/// `read_pane` with `wait`: answers once the pane's agent stops working.
fn read_later(call: String, id: String, args: Value, mut wait: mcp::PaneWait) {
    std::thread::spawn(move || {
        let Some(host) = HOST.get() else { return };
        loop {
            let status = host.state.lock().pane(&id).map(|p| status_name(p.status));
            let Some(status) = status else { return mcp_reply(&call, false, "That pane was closed.") };
            if wait.poll(status) {
                return match host.remote_tool("", "read_pane", &args) {
                    Ok(text) => mcp_reply(&call, true, &format!("{}\n{text}", wait.note(status))),
                    Err(why) => mcp_reply(&call, false, &why),
                };
            }
            std::thread::sleep(mcp::PANE_POLL);
        }
    });
}

fn mcp_reply(call: &str, ok: bool, text: &str) {
    if let Ok(reply) = serde_json::from_value(json!({ "ok": ok, "text": text })) {
        mcp::mcp_respond(call.to_string(), reply);
    }
}

/// The Connect tools this server's agents get (with winfer's own).
/// add_workspace's and new_remote_workspace's arguments.
pub(crate) fn workspace_props(machine: Option<&Value>) -> Value {
    let mut props = json!({
        "path": {"type": "string", "description": "An existing folder, e.g. ~/code/app"},
        "git_url": {"type": "string", "description": "Repository to clone (into ~ unless parent is given)"},
        "branch": {"type": "string"}, "parent": {"type": "string", "description": "Folder to clone into (default ~)"},
        "name": {"type": "string", "description": "Workspace name (default: the folder's)"},
    });
    if let Some(m) = machine {
        props["machine"] = m.clone();
    }
    props
}

fn server_tools() -> Vec<Value> {
    let machine = json!({"type": "string", "description": "Machine name from list_machines"});
    let pane = json!({"type": "string", "description": "\"<machine>:<number>\" from list_remote_panes"});
    vec![
        json!({"name": "list_machines", "description": "List the winfer machines paired with this server (Winfer Connect): name, desktop or server, online or not. Their panes are reachable with list_remote_panes, read_pane and send_to_pane (pane \"<machine>:<number>\"), spawn_remote_agent and remote_pane_action. You run on this machine, not on any listed one: work on another machine only through these tools.", "inputSchema": {"type": "object", "properties": {}}}),
        winfer_connect::link_tool(),
        json!({"name": "list_remote_panes", "description": "List a paired machine's workspaces and panes. Address panes as \"<machine>:<number>\" in read_pane, send_to_pane and remote_pane_action.", "inputSchema": {"type": "object", "properties": {"machine": machine}, "required": ["machine"]}}),
        json!({"name": "spawn_remote_agent", "description": "Start an agent pane on a paired machine, optionally with a first prompt, in an existing workspace there, in its own git worktree unless worktree: false. Running commands needs no new workspace. To run more commands on a machine, first look for a pane of yours there (list_remote_panes) and send them to it with send_to_pane; start another only when you need one running alongside.", "inputSchema": {"type": "object", "properties": {
            "machine": machine, "provider": {"type": "string", "description": "Agent id, e.g. claude, codex, winfer, or shell (types the prompt as a command; never reports finished)"},
            "prompt": {"type": "string"}, "model": {"type": "string", "description": "The agent's model (default: its own)"},
            "worktree": {"type": "boolean", "description": "Its own git worktree (default: the workspace's setting); false for commands and chores"},
            "workspace": {"type": "string", "description": "Workspace name on that machine (default: its first)"}
        }, "required": ["machine", "provider"]}}),
        json!({"name": "remote_pane_action", "description": "Act on an agent pane on a paired machine: approve or decline what it asks, interrupt it, archive or restore it, or close the pane.", "inputSchema": {"type": "object", "properties": {
            "pane": pane, "action": {"type": "string", "enum": ["approve", "decline", "interrupt", "archive", "restore", "close"]},
            "remove_worktree": {"type": "boolean", "description": "With close: also delete its worktree and branch there (unmerged work is lost). Default: they stay"}
        }, "required": ["pane", "action"]}}),
        json!({"name": "add_workspace", "description": "Open a workspace on this machine: an existing folder (path), or a git repository it clones first (git_url, optional branch and parent folder). Only for project work in a folder that isn't open yet; running commands needs no new workspace.", "inputSchema": {"type": "object", "properties": workspace_props(None)}}),
        json!({"name": "remove_workspace", "description": "Remove a workspace from this machine: its sessions close; the folder and worktrees stay. Not the one you run in.", "inputSchema": {"type": "object", "properties": {"workspace": {"type": "string", "description": "Workspace name"}}, "required": ["workspace"]}}),
        json!({"name": "new_remote_workspace", "description": "Open a workspace on a paired machine: an existing folder there (path), or a git repository it clones first (git_url). Only for project work in a folder that isn't open there yet (or a machine with no workspace); running commands needs no new one. Returns the workspace's name for spawn_remote_agent.", "inputSchema": {"type": "object", "properties": workspace_props(Some(&machine)), "required": ["machine"]}}),
        json!({"name": "remove_remote_workspace", "description": "Remove a workspace from a paired machine: its sessions there close; the folder and worktrees stay.", "inputSchema": {"type": "object", "properties": {"machine": machine, "workspace": {"type": "string", "description": "Workspace name there (list_remote_panes)"}}, "required": ["machine", "workspace"]}}),
        json!({"name": "list_models", "description": "List the models WinferCode agents on this server can run (Claude, Codex/GPT, Gemini, …): spec, name, effort levels.", "inputSchema": {"type": "object", "properties": {}}}),
        json!({"name": "set_model", "description": "Switch a WinferCode agent here to another model and/or effort mid-run: from its next turn, its conversation is handed over to the new model.", "inputSchema": {"type": "object", "properties": {
            "pane": {"type": ["integer", "string"], "description": "Its number in list_panes"},
            "model": {"type": "string", "description": "A spec from list_models"},
            "effort": {"type": "string"}
        }, "required": ["pane"]}}),
        json!({"name": "list_reviews", "description": "List the finished work waiting for review on this server, and its merge queue: review id, agent, branch, changes, tests, summary.", "inputSchema": {"type": "object", "properties": {}}}),
        json!({"name": "review_action", "description": "Act on a review from list_reviews: merge it (through the merge queue; tests: run the tests first), run its tests, send it back to its agent with text, discard the work, or dismiss the review.", "inputSchema": {"type": "object", "properties": {
            "review": {"type": "string"}, "action": {"type": "string", "enum": ["merge", "tests", "send", "discard", "dismiss"]},
            "tests": {"type": "boolean"}, "text": {"type": "string"}
        }, "required": ["review", "action"]}}),
    ]
}

/// Types `text` into an agent's input, without sending it.
fn type_text(session: &winfer_core::terminal::Session, text: &str) {
    if text.contains('\n') {
        session.send(&format!("\x1b[200~{}\x1b[201~", text.replace("\r\n", "\r").replace('\n', "\r")));
    } else {
        session.send(text);
    }
}

/// Whether an agent's `screen` has the start of the `text` typed into it, or stands for it as a paste.
fn shows(screen: &str, text: &str) -> bool {
    let start: String = text.split_whitespace().next().unwrap_or_default().chars().take(24).collect();
    let input = screen.rfind(['❯', '›', '>']).map_or(screen, |i| &screen[i..]);
    input.contains(&start) || input.contains("[Pasted")
}

#[cfg(test)]
mod tests {
    use super::{Action, AddPane, AppState, FirstChatMessage, PaneFacts, chat_send_cmd, is_task_title, parse_new_pane_add, spawn_workspace, standby, standby_facts, thread_key_of};
    use serde_json::json;
    use winfer_core::code::protocol::Cmd;
    use winfer_core::code::state::Attachment;

    #[test]
    fn enter_waits_for_the_text_in_the_input() {
        use super::shows;
        // What was asked before is still on the screen; the input below is empty.
        assert!(!shows("❯ fix the test\n● Done.\n────\n❯\n────\n  auto mode on", "fix it again"));
        assert!(!shows("", "fix it"));
        assert!(shows("● Done.\n────\n❯ fix it again\n────", "fix it again"));
        assert!(shows("❯ [Pasted text #1 +4 lines]", "several\nlines"));
        assert!(shows("an agent without a prompt mark: hello", "hello there"));
    }

    #[test]
    fn a_remote_spawn_uses_a_workspace_there_without_making_one() {
        let mut s = AppState::default();
        assert!(spawn_workspace(&s, None).unwrap_err().contains("new_remote_workspace"));
        let (api, web) = (s.workspace_for_folder("/srv/api", "api"), s.workspace_for_folder("/srv/web", "web"));
        assert_eq!(spawn_workspace(&s, None), Ok(api.clone()));
        assert_eq!(spawn_workspace(&s, Some(" ")), Ok(api));
        assert_eq!(spawn_workspace(&s, Some("WEB")), Ok(web.clone()));
        assert_eq!(spawn_workspace(&s, Some("nope")).unwrap_err(), "No workspace “nope” here. Workspaces: api, web.");
        let pane = s.add_pane("claude", AddPane { workspace_id: Some(web), worktree: Some(false), ..Default::default() });
        assert!(!s.pane(&pane).unwrap().wants_worktree);
        assert_eq!(s.workspaces.len(), 2);
    }

    #[test]
    fn an_agent_and_those_it_started_stand_by_and_wake_together() {
        let mut s = AppState::default();
        let ws = s.workspace_for_folder("/srv/api", "api");
        let add = |parent: Option<String>| AddPane { workspace_id: Some(ws.clone()), worktree: Some(false), parent_pane: parent, ..Default::default() };
        let main = s.add_pane("winfer", add(None));
        let sub = s.add_pane("claude", add(Some(main.clone())));
        let shell = s.add_pane("shell", add(None));
        let other = s.add_pane("claude", add(None));
        let key = thread_key_of(&s, &sub).unwrap();
        assert_eq!(Some(&key), thread_key_of(&s, &main).as_ref());
        assert_eq!(thread_key_of(&s, &shell), None);
        let up = |id: &str| PaneFacts { id: id.into(), running: true, resumable: true, ..Default::default() };
        assert!(standby_facts(&s, |p| up(&p.id)).is_empty(), "nothing is settled: {other}");
        assert_eq!(super::Host::pane_json(&s, s.pane(&main).unwrap())["settled"], false);
        s.thread_marks.settle(&key, 1, false);
        for id in [&main, &sub] {
            assert_eq!(super::Host::pane_json(&s, s.pane(id).unwrap())["settled"], true);
        }
        let threads = standby_facts(&s, |p| up(&p.id));
        assert_eq!(threads.len(), 1);
        assert_eq!(standby::decide(threads[0].1, &threads[0].2), Action::StandBy(vec![main.clone(), sub.clone()]));
        s.thread_marks.touch(&key, 2);
        let down = |id: &str| PaneFacts { running: false, standby: true, ..up(id) };
        let threads = standby_facts(&s, |p| if p.id == other { up(&p.id) } else { down(&p.id) });
        assert_eq!(standby::decide(threads[0].1, &threads[0].2), Action::Wake(vec![main.clone(), sub.clone()]));
        s.pane_mut(&main).unwrap().archived = true;
        s.pane_mut(&sub).unwrap().archived = true;
        assert!(standby_facts(&s, |p| if p.id == other { up(&p.id) } else { down(&p.id) }).is_empty(), "archived: stays down");
    }

    #[test]
    fn a_chat_pane_takes_mode_effort_model_and_files_with_its_first_message() {
        let req = json!({
            "t": "pane.new", "provider": "winfer", "text": " look at this ", "model": "claude/opus", "effort": "high", "mode": "plan",
            "attachments": [{"name": "a.png", "mime": "image/png", "data": "QUJD"}, {"name": "n.txt", "mime": "text/plain", "path": "/srv/up/n.txt"}, {"name": "empty"}],
        });
        let (add, first) = parse_new_pane_add(&req, "ws".into(), "winfer");
        assert_eq!((add.model.as_deref(), add.effort.as_deref(), add.mode.as_deref()), (Some("claude/opus"), Some("high"), Some("plan")));
        assert!(add.prompt.is_none(), "a chat takes its text as a command once it's up");
        let first = first.expect("queued first message");
        assert_eq!(first.text, "look at this");
        assert_eq!(first.attachments.len(), 2, "an entry without data or path is dropped");
        assert_eq!(first.attachments[1].path.as_deref(), Some("/srv/up/n.txt"));
    }

    #[test]
    fn a_named_worktree_branch_reaches_the_new_pane() {
        let (add, _) = parse_new_pane_add(&json!({"provider": "claude", "worktree": true, "worktreeBranch": " feature/x "}), "ws".into(), "claude");
        assert_eq!(add.worktree_branch.as_deref(), Some("feature/x"));
        let (add, _) = parse_new_pane_add(&json!({"provider": "winfer", "text": "hi", "worktreeBranch": "feature/y"}), "ws".into(), "winfer");
        assert_eq!(add.worktree_branch.as_deref(), Some("feature/y"));
        let (add, _) = parse_new_pane_add(&json!({"provider": "claude", "worktreeBranch": "  "}), "ws".into(), "claude");
        assert_eq!(add.worktree_branch, None);
    }

    #[test]
    fn files_alone_start_a_chat_and_other_agents_ignore_mode_and_files() {
        let files = json!({"provider": "winfer", "attachments": [{"name": "a.png", "mime": "image/png", "data": "QUJD"}]});
        let (_, first) = parse_new_pane_add(&files, "ws".into(), "winfer");
        assert_eq!(first, Some(FirstChatMessage { text: String::new(), attachments: vec![Attachment { name: "a.png".into(), mime: "image/png".into(), data: "QUJD".into(), path: None }] }));

        let req = json!({"provider": "claude", "text": "hi", "mode": "yolo", "attachments": [{"name": "a", "data": "QQ=="}]});
        let (add, first) = parse_new_pane_add(&req, "ws".into(), "claude");
        assert!(first.is_none());
        assert_eq!((add.prompt.as_deref(), add.mode), (Some("hi"), None));
        assert!(add.attachments.is_empty());

        // An unknown mode is ignored; "default" effort is no effort.
        let (add, _) = parse_new_pane_add(&json!({"text": "x", "mode": "nope", "effort": "default"}), "ws".into(), "winfer");
        assert_eq!((add.mode, add.effort), (None, None));
    }

    #[test]
    fn a_chat_message_with_files_goes_as_a_send_command() {
        let atts = vec![
            Attachment { name: "a.png".into(), mime: "image/png".into(), data: "QUJD".into(), path: None },
            Attachment { name: "n.txt".into(), mime: "text/plain".into(), data: String::new(), path: Some("/srv/up/n.txt".into()) },
        ];
        let Cmd::Send { text, images, files, .. } = chat_send_cmd(" hi ", &atts) else { panic!("not a send") };
        assert_eq!(text, "hi");
        assert_eq!(images.len(), 1);
        assert_eq!((files.len(), files[0].path.as_deref(), files[0].data.as_deref()), (1, Some("/srv/up/n.txt"), None));
    }

    #[test]
    fn task_orchestrators_are_known_by_their_title() {
        assert!(is_task_title("Task 3 · Fix the flaky relay test"));
        assert!(is_task_title("Task · something"));
        assert!(!is_task_title("Task list cleanup"));
        assert!(!is_task_title("Claude Code"));
    }

    #[test]
    fn pane_archive_and_restore_toggle_archived_state_and_mirror_json() {
        use super::{Host, apply_archive};

        let mut s = AppState::default();
        let ws = s.workspace_for_folder("/srv/api", "api");
        let pane_id = s.add_pane("claude", AddPane { workspace_id: Some(ws), worktree: Some(false), ..Default::default() });
        assert!(!s.pane(&pane_id).unwrap().archived);
        assert_eq!(Host::pane_json(&s, s.pane(&pane_id).unwrap())["archived"], false);

        // Restoring an active pane is a no-op.
        assert!(!apply_archive(&mut s, &pane_id, true));
        // Archiving flips archived to true and updates the mirror JSON.
        assert!(apply_archive(&mut s, &pane_id, false));
        assert!(s.pane(&pane_id).unwrap().archived);
        assert_eq!(Host::pane_json(&s, s.pane(&pane_id).unwrap())["archived"], true);
        // Archiving again is a no-op.
        assert!(!apply_archive(&mut s, &pane_id, false));

        // Restoring flips archived back to false and updates the mirror JSON.
        assert!(apply_archive(&mut s, &pane_id, true));
        assert!(!s.pane(&pane_id).unwrap().archived);
        assert_eq!(Host::pane_json(&s, s.pane(&pane_id).unwrap())["archived"], false);
        assert!(!apply_archive(&mut s, "missing-pane", false));
    }

    #[test]
    fn spawn_workspace_ignores_hidden_no_project_workspace() {
        let mut s = AppState::default();
        s.ensure_no_project_workspace();
        assert!(spawn_workspace(&s, None).is_err());
        assert!(spawn_workspace(&s, Some(winfer_core::model::NO_PROJECT_LABEL)).is_err());

        let api = s.workspace_for_folder("/srv/api", "api");
        assert_eq!(spawn_workspace(&s, None).as_deref(), Ok(api.as_str()));
        assert_eq!(spawn_workspace(&s, Some("api")).as_deref(), Ok(api.as_str()));
        assert!(spawn_workspace(&s, Some(winfer_core::model::NO_PROJECT_LABEL)).is_err());
    }

    #[test]
    fn closing_removes_worktrees_only_when_asked_and_the_agents_go() {
        assert!(super::removes_worktree(&json!({"t": "pane.close", "removeWorktree": true})));
        assert!(!super::removes_worktree(&json!({"t": "pane.close"})));
        assert!(!super::removes_worktree(&json!({"t": "thread.close", "keepAgents": true, "removeWorktree": true})));

        let mut s = AppState::default();
        let ws = s.workspace_for_folder("/srv/api", "api");
        let folder = s.add_pane("claude", AddPane { workspace_id: Some(ws.clone()), worktree: Some(false), ..Default::default() });
        let tree = winfer_core::model::WorktreeInfo { repo: "/srv/api".into(), path: "/srv/trees/x".into(), branch: "agent/x".into(), base: "main".into() };
        let own = s.add_pane("claude", AddPane { workspace_id: Some(ws), existing_worktree: Some(tree.clone()), ..Default::default() });
        assert_eq!(super::worktrees_of(&s, &[folder.clone(), own.clone()]), vec![tree]);
        assert_eq!(super::Host::pane_json(&s, s.pane(&own).unwrap())["worktreePath"], "/srv/trees/x");
        assert!(super::Host::pane_json(&s, s.pane(&folder).unwrap())["worktreePath"].is_null());
    }

    #[test]
    fn pane_json_includes_parent_pane_and_roundtrips_through_snapshot() {
        let mut s = AppState::default();
        let ws = s.workspace_for_folder("/srv/api", "api");
        let parent = s.add_pane("winfer", AddPane { workspace_id: Some(ws.clone()), worktree: Some(false), ..Default::default() });
        let child = s.add_pane(
            "claude",
            AddPane { workspace_id: Some(ws), worktree: Some(false), parent_pane: Some(parent.clone()), ..Default::default() },
        );
        assert!(super::Host::pane_json(&s, s.pane(&parent).unwrap())["parent"].is_null());
        assert_eq!(super::Host::pane_json(&s, s.pane(&child).unwrap())["parent"], parent);

        let snap = s.snapshot();
        let mut restored = AppState::default();
        restored.hydrate(snap);
        assert_eq!(restored.pane(&child).unwrap().parent_pane.as_deref(), Some(parent.as_str()));
    }
}

/// Whether a `pane.close` or `thread.close` also deletes the agents' worktrees and branches. Never
/// when the agents stay.
fn removes_worktree(msg: &Value) -> bool {
    msg["removeWorktree"] == true && msg["keepAgents"] != true
}

fn worktrees_of(s: &AppState, panes: &[String]) -> Vec<WorktreeInfo> {
    panes.iter().filter_map(|p| s.pane(p)?.worktree.clone()).collect()
}

/// Deletes the worktrees of agents just closed, off the event thread (git takes a while), then
/// answers the request.
fn remove_worktrees(trees: Vec<WorktreeInfo>, peer: &str, id: Value) {
    let peer = peer.to_string();
    std::thread::spawn(move || {
        let mut answer = match winfer_core::worktree_cleanup::discard(&trees) {
            Ok(()) => json!({"t": "ack", "ok": true}),
            Err(e) => json!({"t": "ack", "ok": false, "error": format!("closed, but couldn't remove its worktree: {e}")}),
        };
        if !id.is_null() {
            answer["id"] = id;
            send_to(&peer, answer);
        }
    });
}

fn apply_archive(s: &mut AppState, pane_id: &str, restore: bool) -> bool {
    let current = s.pane(pane_id).map(|p| p.archived);
    if current != Some(restore) {
        return false;
    }
    if restore {
        s.unarchive_pane(pane_id);
    } else {
        s.archive_pane(pane_id);
    }
    true
}
