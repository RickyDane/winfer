//! Winfer Connect, the client side: the panes of paired machines (their mobile-protocol mirror,
//! docs/mobile/protocol.md), their sessions as threads, requests to them and notifications.
//! The host side is the mobile bridge itself (`mobile.rs`): peers are devices `connect:<peer>`.

use crate::theme::{R_MD, T_SM};
use super::commands::{Command, PaneRef};
use super::menu::{MenuChoice, MenuItem};
use super::*;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::Instant;
use winfer_connect::pairing::Kind;

/// How long after the user's last input on a machine its own notification covers it.
const ACTIVE_FOR: Duration = Duration::from_secs(120);
const NOTIFY_THROTTLE: Duration = Duration::from_secs(5);
/// Requests that are this instance's to answer (the rest are answers and pushes for us).
/// How long an agent's call on another machine may take.
const TOOL_TIMEOUT: Duration = Duration::from_secs(30);

/// What to do with a paired machine's answer.
pub(super) type PeerAnswer = Box<dyn FnOnce(&mut Root, Result<Value, String>, &mut Context<Root>)>;
const TERM_REQUESTS: [&str; 4] = ["term.attach", "term.in", "term.resize", "term.detach"];
const TOOL_REQUESTS: [&str; 1] = ["tool.call"];
const REQUESTS: [&str; 22] = ["pane.convert", "thread.settle", "thread.archive", "thread.close", "panes.get", "thread.get", "send", "approve", "decline", "interrupt", "choose", "config.get", "models.get", "pane.set", "pane.new", "pane.close", "pane.archive", "usage.get", "pane.setup.cancel", "pane.setup.retry", "bg.stop", "bg.tail"];

#[derive(Clone, Debug, Default)]
pub struct RemotePane {
    pub id: String,
    pub title: String,
    pub workspace: String,
    pub workspace_id: String,
    pub archived: bool,
    pub cwd: String,
    pub provider: String,
    pub status: AgentStatus,
    pub message: Option<String>,
    pub request_kind: Option<String>,
    pub request_text: Option<String>,
    pub reply: Option<String>,
    /// The branch of its worktree there; None in the project folder (or from an older server).
    pub branch: Option<String>,
    /// Its worktree's folder there; None in the project folder (or from an older winfer).
    pub worktree_path: Option<String>,
    /// Local-only there: its content stays from cloud agents here too.
    pub local_only: bool,
    /// The branch checked out in its folder there, when it works without a worktree.
    pub head: Option<String>,
    /// Parent pane id on that machine when spawned as a sub-agent (additive; None on older servers).
    pub parent: Option<String>,
    /// Live worktree/agent setup steps reported by winferd (None on older servers).
    pub setup: Option<winfer_core::setup::ThreadSetup>,
    /// The model spec it runs on there, for its logo (None: unknown, or an older server).
    pub model: Option<String>,
    /// Its running sub-agents and background shells there (as the phones get them: id, kind,
    /// title, label, detail, startedAt); empty from a machine that doesn't say.
    pub background: Vec<Value>,
    /// A forked task's orchestrator there: in no workspace, so never in its numbered pane list.
    pub orchestrator: bool,
    /// It has a private screen there now, which the device panel can show.
    pub screen: bool,
    /// The server its chat wants to order or set up, while that waits for the user.
    pub order: Option<winfer_core::cloud::setup::Setup>,
}

impl Mirror {
    /// The worktree (folder, branch) of a pane there, when that machine can remove it.
    pub fn removable_worktree(&self, pane: &str) -> Option<(String, String)> {
        let p = self.panes.iter().find(|p| p.id == pane).filter(|_| self.closes_worktrees)?;
        Some((p.worktree_path.clone()?, p.branch.clone()?))
    }

    /// Its panes in the order list_remote_panes numbers them.
    pub fn ordered(&self) -> Vec<&RemotePane> {
        self.workspaces.iter().flat_map(|(ws, _)| self.panes.iter().filter(move |p| &p.workspace_id == ws && !p.archived && !p.orchestrator)).collect()
    }
}

impl RemotePane {
    pub(super) fn parse(v: &Value) -> Option<RemotePane> {
        Some(RemotePane {
            id: v["id"].as_str()?.to_string(),
            title: v["title"].as_str().unwrap_or("Agent").to_string(),
            workspace: v["workspace"].as_str().unwrap_or_default().to_string(),
            workspace_id: v["workspaceId"].as_str().unwrap_or_default().to_string(),
            archived: v["archived"].as_bool().unwrap_or(false),
            cwd: v["cwd"].as_str().unwrap_or_default().to_string(),
            provider: v["provider"].as_str().unwrap_or("shell").to_string(),
            status: parse_status(v["status"].as_str().unwrap_or("idle")),
            message: v["message"].as_str().map(str::to_string),
            request_kind: v["request"]["kind"].as_str().map(str::to_string),
            request_text: v["request"]["text"].as_str().map(str::to_string),
            reply: v["reply"].as_str().map(str::to_string),
            branch: v["branch"].as_str().map(str::to_string),
            worktree_path: v["worktreePath"].as_str().map(str::to_string),
            local_only: v["localOnly"] == true,
            head: v["head"].as_str().map(str::to_string),
            parent: v["parent"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
            setup: serde_json::from_value(v["setup"].clone()).ok(),
            model: v["model"].as_str().or_else(|| v["config"]["model"].as_str()).filter(|m| !m.is_empty()).map(str::to_string),
            background: v["background"].as_array().cloned().unwrap_or_default(),
            orchestrator: false,
            screen: v["screen"] == true,
            order: serde_json::from_value(v["request"]["order"].clone()).ok(),
        })
    }
}

pub fn parse_status(s: &str) -> AgentStatus {
    match s {
        "working" => AgentStatus::Working,
        "needs-input" => AgentStatus::NeedsInput,
        "done" => AgentStatus::Done,
        "error" => AgentStatus::Error,
        _ => AgentStatus::Idle,
    }
}

/// Syncs a remote pane's setup progress into the local mirror tile's `AppState::pane_setups`,
/// preserving the local user's UI toggles (`details_open` and manual expand of a finished setup).
pub(super) fn sync_remote_setup(s: &mut AppState, local_id: &str, remote_setup: Option<&winfer_core::setup::ThreadSetup>) {
    let Some(incoming) = remote_setup else { return };
    let mut next = incoming.clone();
    if let Some(prev) = s.pane_setups.get(local_id) {
        next.details_open = prev.details_open;
        if prev.phase == winfer_core::setup::SetupPhase::Done && next.phase == winfer_core::setup::SetupPhase::Done {
            next.collapsed = prev.collapsed;
        }
    }
    s.pane_setups.insert(local_id.to_string(), next);
}

/// A remote tile's `term.snapshot`: its past, replayed from the start. The process is there to
/// attach to, so an earlier `term.exit` no longer holds back input.
fn show_snapshot(session: &std::sync::Arc<terminal::Session>, model: Option<Entity<CodeModel>>, data: &[u8], cx: &mut App) {
    session.exited.store(false, std::sync::atomic::Ordering::Relaxed);
    if let Some(model) = model {
        model.update(cx, |m, cx| m.reset(cx));
    } else {
        session.write_screen(b"\x1b[2J\x1b[3J\x1b[H");
    }
    session.on_output(data);
}

/// A remote tile's `term.exit`; `gone`: its machine no longer has the pane.
fn show_exit(session: &std::sync::Arc<terminal::Session>, model: Option<Entity<CodeModel>>, code: u32, gone: bool, cx: &mut App) {
    session.exited.store(true, std::sync::atomic::Ordering::Relaxed);
    if let Some(model) = model {
        model.update(cx, |m, cx| m.on_exit(code, cx));
    } else {
        let why = if gone { "That session is gone on its machine." } else { "The process exited on its machine." };
        session.write_screen(format!("\r\n\x1b[2m{why}\x1b[0m\r\n").as_bytes());
    }
}

/// A paired machine's sessions as last heard.
#[derive(Clone, Debug, Default)]
pub struct Mirror {
    pub panes: Vec<RemotePane>,
    pub workspaces: Vec<(String, String)>,
    pub workspace_roots: HashMap<String, String>,
    pub providers: Vec<(String, String)>,
    pub default_provider: Option<String>,
    pub loaded: bool,
    /// A winferd's version and the newer release it found.
    pub server: Option<ServerInfo>,
    /// Its threads as it lists them itself; None from an older winfer, which doesn't say.
    pub threads: Option<Vec<winfer_core::thread_share::SharedThread>>,
    /// It shares its threads but is still reading them.
    pub waits_for_threads: bool,
    /// It can remove the worktrees of what it closes (`removeWorktree`); an older winfer ignores
    /// that and keeps them.
    pub closes_worktrees: bool,
    /// It can turn a CLI's session into a WinferCode chat (`pane.convert`).
    pub converts_panes: bool,
}

impl Mirror {
    /// The workspace there whose browser a link of `pane` opens in: the pane's own, else
    /// `fallback`, else the first one.
    pub fn link_workspace(&self, pane: Option<&str>, fallback: Option<&str>) -> Option<String> {
        self.panes
            .iter()
            .find(|p| Some(p.id.as_str()) == pane)
            .map(|p| p.workspace_id.as_str())
            .filter(|w| !w.is_empty())
            .or(fallback)
            .or(self.workspaces.first().map(|w| w.0.as_str()))
            .map(str::to_string)
    }
}

#[derive(Clone, Debug, Default)]
pub struct ServerInfo {
    pub version: String,
    pub update: Option<String>,
    pub docker: bool,
    /// What it can do that older winferds can't (`transcript`: read_pane of a WinferCode chat).
    pub caps: Vec<String>,
    /// Phones paired with it directly: (device id, name, notifications on).
    pub phones: Vec<(String, String, bool)>,
    pub os: String,
    pub arch: String,
    /// How it was doing when it last sent its mirror (a winferd from before `machine.get`).
    pub stats: Option<super::machines::Stats>,
}

impl ServerInfo {
    fn parse(v: &Value) -> Option<ServerInfo> {
        Some(ServerInfo {
            version: v["version"].as_str()?.to_string(),
            update: v["update"].as_str().map(str::to_string),
            docker: v["docker"].as_bool().unwrap_or(false),
            caps: v["caps"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(str::to_string)).collect(),
            phones: v["phones"].as_array().into_iter().flatten().filter_map(|p| Some((p["deviceId"].as_str()?.to_string(), p["name"].as_str().unwrap_or("Phone").to_string(), p["push"] == true))).collect(),
            os: v["os"].as_str().unwrap_or_default().to_string(),
            arch: v["arch"].as_str().unwrap_or_default().to_string(),
            stats: super::machines::Stats::parse(&v["stats"]),
        })
    }
}

#[derive(Default)]
pub(super) struct ConnectClient {
    pub mirrors: HashMap<String, Mirror>,
    /// What each paired machine is and how it's doing (`machine.get`), and its link over time.
    pub machines: super::machines::Machines,
    /// What each can update, and the updates under way there.
    pub updates: super::machine_updates::MachineUpdates,
    /// WinferOS being installed from here.
    pub os: super::os_install::OsInstall,
    /// Sessions there whose thread was closed here (peer, pane): not listed again while they run.
    pub dismissed: HashMap<(String, String), Instant>,
    /// This machine's threads as the others were last told, and when.
    pub shared: Option<Vec<winfer_core::thread_share::SharedThread>>,
    pub shared_at: Option<Instant>,
    /// A later telling is under way.
    pub share_waits: bool,
    /// When a frame (or the timer, when none is drawn) last looked for changes to share.
    pub share_checked: Option<Instant>,
    /// Outputs of what runs for a pane on another machine, as last asked for (`bg.tail`), by
    /// (peer, its pane, task).
    pub bg_tails: HashMap<(String, String, String), super::pane_header::BgTail>,
    /// Workspace removals asked of another machine: request id → what to say once it's done.
    pub removing: HashMap<String, String>,
    pub(super) seq: u64,
    /// Requests waiting for an answer: id → what to say if it fails.
    pending: HashMap<String, String>,
    /// Terminals asked for and not yet answered (request ids): their tile opens here.
    terminal_requests: HashSet<String>,
    /// Direct remote threads asked for via `pane.new`: request id → local `HomeTask.id`.
    pub remote_thread_requests: HashMap<String, String>,
    /// Terminals started on a peer (peer, pane), to open once its pane list has them.
    terminal_opens: Vec<(String, String)>,
    /// When each peer last told us its user was at it.
    active_at: HashMap<String, Instant>,
    last_notified: HashMap<String, Instant>,
    last_presence: Option<Instant>,
    ticks: u32,
    /// Caught up with the links once the app had loaded (events before that went nowhere).
    synced: bool,
    #[cfg(debug_assertions)]
    dev_opened: bool,
    #[cfg(debug_assertions)]
    dev_pushed: bool,
    #[cfg(debug_assertions)]
    dev_folder: bool,
    #[cfg(debug_assertions)]
    dev_screen: bool,
    /// `WINFER_NATIVE_CONNECT_SPAWN`'s workspace request, once sent.
    dev_spawn: Option<String>,
    /// The dev spawn's `pane.new` request, then the pane it made (`WINFER_NATIVE_CONNECT_OPEN=spawned`).
    dev_spawn_pane: Option<String>,
    dev_spawned: Option<String>,
    dev_review: bool,
    dev_usage: bool,
    dev_phone: bool,
    dev_history: bool,
    dev_unpaired: bool,
    dev_browser: bool,
    dev_menu: bool,
    /// Development aid: the server whose History to show once it's open.
    pub dev_history_of: Option<String>,
    /// The `review.diff` request the Changes dialog waits on.
    pub diff_request: Option<String>,
    /// `review.diff` requests for remote worktrees' line counts: request id → stats cache key.
    pub diff_stat_requests: HashMap<String, (String, Instant)>,
    /// The remote tile asking, and since when (`WINFER_NATIVE_CONNECT_APPROVE`).
    dev_asked: Option<(String, Instant)>,
    /// Agents' calls waiting on another machine: our request id → their MCP call id.
    tool_calls: HashMap<String, String>,
    /// Agents' calls waiting on a request's reply (ack, usage): request id → (MCP call, what, machine).
    tool_waits: HashMap<String, (String, &'static str, String)>,
    /// What a phone asked a paired machine for through this one: by machine and request id.
    phone_waits: HashMap<(String, String), PeerAnswer>,
    /// `thread.get` requests waiting for their chat, by request id.
    chat_reads: HashMap<String, ChatRead>,
    /// Sign-ins pushed and not yet answered: request id → (account here, its label, its fingerprint, batch).
    pushes: HashMap<String, (String, String, String, String)>,
    /// Sign-ins sent to a machine together, until the last one is answered.
    push_batches: HashMap<String, PushBatch>,
    /// Git logins here and on the paired machines.
    pub git: super::git_logins::GitLogins,
    /// The "New workspace on ‹machine›" dialog.
    pub folder: Option<super::connect_folder::FolderDialog>,
    /// What agents want linked (`link_machine`).
    pub links: super::link_ui::LinkUi,
}

/// An account's label and its `account.push` (with its id and the sign-in's fingerprint), or why not.
type PushMessage = Result<(String, (Value, String)), String>;

/// Sign-ins sent to one machine together (Settings → Accounts, `push_sign_in`).
struct PushBatch {
    peer: String,
    machine: String,
    left: usize,
    /// Labels of the accounts signed in there.
    signed: Vec<String>,
    /// "‹label›: ‹why›" for the ones that weren't.
    failed: Vec<String>,
    /// The agent's MCP call waiting on it, if an agent sent them.
    call: Option<String>,
}

/// What a Connect agent tool did: answered, or waits for the other machine.
pub(super) enum ToolOutcome {
    Done(Result<String, String>),
    Later,
}

/// The agent tools Connect adds (listed with the plugins' tools, see `agent_api`).
pub(super) fn agent_tools() -> Vec<Value> {
    // This machine's workspaces: with or without Connect.
    let mut tools = vec![
        json!({"name": "add_workspace", "description": "Open a workspace on this machine: an existing folder (path), or a git repository it clones first (git_url, optional branch and parent folder). Only for project work in a folder that isn't open yet; running commands needs no new workspace.", "inputSchema": {"type": "object", "properties": workspace_props(None)}}),
        json!({"name": "list_workspaces", "description": "List every workspace on this machine and on the paired machines: name, folder, its agents (working, needing input, failed). Address panes as \"workspace/N\" here and \"machine/workspace/N\" on another machine in read_pane and send_to_pane; spawn_agent and list_panes take a workspace.", "inputSchema": {"type": "object", "properties": {}}}),
        json!({"name": "remove_workspace", "description": "Remove a workspace from this machine: its panes close; the folder and worktrees stay. Not the one you run in.", "inputSchema": {"type": "object", "properties": {"workspace": {"type": "string", "description": "Workspace name"}}, "required": ["workspace"]}}),
    ];
    if crate::connect::get().is_none_or(|c| !c.status().enabled) {
        return tools;
    }
    let machine = json!({"type": "string", "description": "Machine name from list_machines"});
    let pane = json!({"type": "string", "description": "\"<machine>:<number>\" from list_remote_panes"});
    tools.extend([
        json!({"name": "list_machines", "description": "List the other winfer machines paired with this one (Winfer Connect): name, desktop or server, online or not, their workspaces and agents; also machines nearby that could be paired, and a pairing in progress. Their panes are reachable with list_remote_panes, read_pane, send_to_pane, spawn_remote_agent and remote_pane_action. You run on this machine, not on any listed one: work on another machine only through these tools.", "inputSchema": {"type": "object", "properties": {}}}),
        json!({"name": "list_remote_panes", "description": "List a paired machine's workspaces and panes: number, agent, status, workspace. Address panes as \"<machine>:<number>\" in read_pane, send_to_pane and remote_pane_action.", "inputSchema": {"type": "object", "properties": {"machine": machine}, "required": ["machine"]}}),
        json!({"name": "spawn_remote_agent", "description": "Start an agent pane on a paired machine, optionally with a first prompt, in an existing workspace there, in its own git worktree unless worktree: false. Running commands needs no new workspace. Returns its \"<machine>:<number>\" address. To run more commands on a machine, first look for a pane of yours there (list_remote_panes) and send them to it with send_to_pane; start another only when you need one running alongside.", "inputSchema": {"type": "object", "properties": {
            "machine": machine,
            "provider": {"type": "string", "description": "Agent id, e.g. claude, codex, winfer, or shell (types the prompt as a command; never reports finished)"},
            "prompt": {"type": "string"},
            "model": {"type": "string", "description": "The agent's model (default: its own)"},
            "worktree": {"type": "boolean", "description": "Its own git worktree (default: the workspace's setting); false for commands and chores"},
            "workspace": {"type": "string", "description": "Workspace name on that machine (default: its first)"},
            "wait": {"type": "boolean", "description": "Default true: you're told when it finishes, with its final reply. false: separate work you don't need to hear about"}
        }, "required": ["machine", "provider"]}}),
        json!({"name": "remote_pane_action", "description": "Act on an agent pane on a paired machine: approve or decline what it asks, interrupt it, archive or restore it, or close the pane.", "inputSchema": {"type": "object", "properties": {
            "pane": pane, "action": {"type": "string", "enum": ["approve", "decline", "interrupt", "archive", "restore", "close"]},
            "remove_worktree": {"type": "boolean", "description": "With close: also delete its worktree and branch there (unmerged work is lost). Default: they stay"}
        }, "required": ["pane", "action"]}}),
        json!({"name": "new_remote_workspace", "description": "Open a workspace on a paired machine (server or desktop): an existing folder there (path), or a git repository it clones first (git_url; private ones on a server need its deploy key). Only for project work in a folder that isn't open there yet (or a machine with no workspace); running commands needs no new one. Returns the workspace's name for spawn_remote_agent.", "inputSchema": {"type": "object", "properties": workspace_props(Some(&machine)), "required": ["machine"]}}),
        json!({"name": "remove_remote_workspace", "description": "Remove a workspace from a paired machine: its sessions there close; the folder and worktrees stay.", "inputSchema": {"type": "object", "properties": {"machine": machine, "workspace": {"type": "string", "description": "Workspace name there (list_remote_panes)"}}, "required": ["machine", "workspace"]}}),
        json!({"name": "list_reviews", "description": "List the finished work waiting for review on paired servers (and their merge queues): review id, agent, branch, changes, tests, summary.", "inputSchema": {"type": "object", "properties": {"machine": {"type": "string", "description": "Only this machine's"}}}}),
        json!({"name": "review_action", "description": "Act on a review from list_reviews, on the server it's on: merge it (through its merge queue; tests: run the tests first), run its tests, send it back to its agent with text, discard the work, or dismiss the review.", "inputSchema": {"type": "object", "properties": {
            "review": {"type": "string", "description": "Review id from list_reviews"},
            "action": {"type": "string", "enum": ["merge", "tests", "send", "discard", "dismiss"]},
            "tests": {"type": "boolean"},
            "text": {"type": "string", "description": "For send: what to tell the agent"}
        }, "required": ["review", "action"]}}),
        json!({"name": "machine_usage", "description": "A paired machine's agent usage limits: per agent and account, how much is left of each window and when it resets.", "inputSchema": {"type": "object", "properties": {"machine": machine}, "required": ["machine"]}}),
        super::os_install::tool(),
        super::settings_cloud::tool(),
        super::machine_updates::tool(),
        json!({"name": "update_server", "description": "Update a paired winfer server (winferd) to the newest release; it restarts. list_machines shows which have an update; update_machines updates several, desktops and agent CLIs too.", "inputSchema": {"type": "object", "properties": {"machine": machine}, "required": ["machine"]}}),
        winfer_connect::link_tool(),
        json!({"name": "pair_machine", "description": "Pair another machine with this one. mode \"link\": make a one-time pair link (10 minutes) and the commands that install and pair a server with it (run one on the server; the pairing then completes by itself). \"join\": join a pair link another winfer made. \"nearby\": ask a machine on this network (list_machines shows them) to pair; \"address\": the same by host:port. Nearby and address pairings show a code on both screens that the user confirms.", "inputSchema": {"type": "object", "properties": {
            "mode": {"type": "string", "enum": ["link", "join", "nearby", "address"]},
            "link": {"type": "string", "description": "For join: the winfer-connect: link"},
            "machine": {"type": "string", "description": "For nearby: its name"},
            "address": {"type": "string", "description": "For address: host:port"},
            "name": {"type": "string", "description": "For link: the server's name (default: its host name)"}
        }, "required": ["mode"]}}),
        json!({"name": "list_sign_ins", "description": "List this machine's agent sign-ins (Claude Code, Codex and Antigravity accounts): id, label, signed in or not, and the machines each is pushed to; and the machines that have its git logins.", "inputSchema": {"type": "object", "properties": {}}}),
        json!({"name": "push_sign_in", "description": "Sign a paired machine in with this machine's agent accounts (from list_sign_ins): one, several, or all signed-in ones (every provider, every account). Each copy stays in step with this one when either refreshes; an account already signed in there as the same person is reused, not duplicated. The user approves each call in a dialog.", "inputSchema": {"type": "object", "properties": {
            "account": {"type": "string", "description": "Account id from list_sign_ins (e.g. claude:default), several comma-separated, or \"all\" (the default) for every signed-in account"},
            "machine": machine
        }, "required": ["machine"]}}),
        super::git_logins::tool_schema(machine),
    ]);
    tools
}

impl Root {
    /// `connect://peer`: a paired machine came online or went away.
    pub(super) fn on_connect_peer(&mut self, payload: &Value, cx: &mut Context<Self>) {
        let peer = payload["peer"].as_str().unwrap_or_default().to_string();
        if !crate::connect::is_phone(&peer) {
            self.machine_link_changed(&peer, payload["up"] == true, cx);
            self.machine_updates_link(&peer, payload["up"] == true);
        }
        if payload["up"] == true {
            self.closings_link_up(&peer);
            self.connect_request(&peer, json!({"t": "panes.get"}), None);
            if !crate::connect::is_phone(&peer) {
                self.connect_request(&peer, json!({"t": "machine.get"}), None);
                self.machines_tick(cx);
            }
            self.memory_greet(&peer);
            self.shared_usage_peer_up(&peer);
            self.viewer.update(cx, |v, cx| v.on_peer_up(&peer, cx));
            // Tiles showing its panes attach again (a new link: nothing was replayed).
            for local in crate::connect_term::locals_of_peer(&peer) {
                if let (Some(session), Some((_, pane))) = (SESSIONS.get(&local), crate::connect_term::remote_of(&local)) {
                    let size = *session.size.lock();
                    crate::connect::send(&peer, json!({"t": "term.attach", "paneId": pane, "cols": size.cols, "rows": size.rows}));
                }
            }
            // Tell it whether we're at this machine, for its notifications.
            if let Some(at) = self.connect.last_presence.filter(|t| t.elapsed() < ACTIVE_FOR) {
                let _ = at;
                crate::connect::send(&peer, json!({"t": "connect.presence", "active": true}));
            }
        } else {
            crate::connect::unsubscribe(&peer);
            self.memory_peer_down(&peer);
            self.rebuild_shared_usage();
            for local in crate::connect_term::locals_of_peer(&peer) {
                if let Some(session) = SESSIONS.get(&local) {
                    session.write_screen(&[]);
                }
            }
        }
        cx.notify();
    }

    // ---- terminals (host) ----

    /// A peer attaching to, typing into, sizing or leaving one of this machine's panes.
    /// Also a phone's (`phone:<device>`), which may open a workspace's side terminal too.
    pub(super) fn on_term_request(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        let pane_id = msg["paneId"].as_str().unwrap_or_default().to_string();
        let side = crate::connect::is_phone(peer).then(|| self.side_terminal_pane(&pane_id, cx)).flatten();
        let pane = self.state.read(cx).pane(&pane_id).cloned().filter(|p| p.remote.is_none()).or(side.clone()).or_else(|| self.task_chat_for_peer(&pane_id, msg["t"] == "term.attach", cx));
        let Some(pane) = pane else {
            if msg["t"] == "term.attach" {
                crate::connect::send(peer, json!({"t": "term.exit", "paneId": pane_id, "code": 0, "gone": true}));
            }
            return;
        };
        let size = |m: &Value| (m["cols"].as_u64().unwrap_or(120).clamp(2, 1000) as usize, m["rows"].as_u64().unwrap_or(32).clamp(2, 500) as usize);
        match msg["t"].as_str().unwrap_or_default() {
            "term.attach" => {
                // A pane that was never drawn here has no process yet.
                if SESSIONS.get(&pane_id).is_none_or(|s| !s.spawned.load(std::sync::atomic::Ordering::Relaxed)) {
                    match side {
                        Some(side) => {
                            let settings = terminal::SpawnSettings::of(self.state.read(cx), &side);
                            let session = SESSIONS.get_or_create(&pane_id, &self.events);
                            terminal::spawn(session, side, settings, self.events.clone());
                        }
                        None => self.start_detached(&pane_id, cx),
                    }
                }
                let chat = SESSIONS.get(&pane_id).is_some_and(|s| s.is_code());
                crate::connect_term::attach(&pane_id, peer, chat, &pane.provider);
                let (cols, rows) = size(msg);
                crate::connect_term::set_sized_by(&pane_id, peer);
                if let Some(session) = SESSIONS.get(&pane_id) {
                    session.force_resize(cols, rows);
                    session.write_screen(&[]);
                }
                let name = if crate::connect::is_phone(peer) { "your phone".into() } else { crate::connect::peer_name(peer).unwrap_or_else(|| "another machine".into()) };
                self.update_state(cx, |s| s.log_activity(&pane.workspace_id, format!("Opened on {name}"), Some(pane.provider.clone())));
            }
            "term.in" => {
                let data = String::from_utf8_lossy(&crate::connect_term::unb64(msg["data"].as_str().unwrap_or_default())).to_string();
                if !data.is_empty() && let Some(session) = SESSIONS.get(&pane_id) {
                    session.write_remote(&data, peer);
                }
            }
            "term.resize" => {
                let (cols, rows) = size(msg);
                crate::connect_term::set_sized_by(&pane_id, peer);
                if let Some(session) = SESSIONS.get(&pane_id) {
                    session.force_resize(cols, rows);
                    session.write_screen(&[]);
                }
            }
            _ => {
                crate::connect_term::detach(&pane_id, peer);
                if let Some(session) = SESSIONS.get(&pane_id) {
                    session.write_screen(&[]);
                }
            }
        }
        cx.notify();
    }

    /// A forked task's orchestrator as a pane, for a peer opening its chat: it's in no workspace.
    /// `open`: starts it (an open task's) when it isn't running.
    fn task_chat_for_peer(&mut self, pane_id: &str, open: bool, cx: &mut Context<Self>) -> Option<Pane> {
        let crate::voice::HomePane::Task(id) = crate::voice::home_pane(pane_id)? else { return None };
        let task = self.task(id).filter(|t| t.stage.open() && t.mode == super::home::TaskMode::Fork).cloned()?;
        if open {
            self.open_fork(id, cx).ok()?;
        }
        Some(Pane { id: pane_id.to_string(), provider: "winfer".into(), title: task.title(), workspace_id: task.workspace_id.unwrap_or_default(), ..Default::default() })
    }

    // ---- terminals (client) ----

    fn on_term_reply(&mut self, peer: &str, msg: &Value, cx: &mut Context<Self>) {
        let pane = msg["paneId"].as_str().unwrap_or_default();
        for local in crate::connect_term::locals_of(peer, pane) {
            let Some(session) = SESSIONS.get(&local) else { continue };
            match msg["t"].as_str().unwrap_or_default() {
                "term.snapshot" => {
                    crate::connect_term::set_reclaimed(&local, false);
                    let data = crate::connect_term::unb64(msg["data"].as_str().unwrap_or_default());
                    show_snapshot(&session, self.code_models.get(&local).cloned(), &data, cx);
                }
                "term.out" => session.on_output(&crate::connect_term::unb64(msg["data"].as_str().unwrap_or_default())),
                "term.reclaim" => {
                    crate::connect_term::set_reclaimed(&local, true);
                    session.write_screen(&[]);
                }
                _ => {
                    let code = msg["code"].as_u64().unwrap_or(0) as u32;
                    show_exit(&session, self.code_models.get(&local).cloned(), code, msg["gone"] == true, cx);
                    let status = if code == 0 { AgentStatus::Done } else { AgentStatus::Error };
                    let focused = status::window_focused();
                    self.state.update(cx, |s, cx| {
                        s.set_pane_status(&local, status, focused);
                        cx.notify();
                    });
                }
            }
        }
        cx.notify();
    }

    /// A remote pane's status, shown on the tiles that show it here.
    pub(super) fn sync_remote_tiles(&mut self, peer: &str, pane: &RemotePane, cx: &mut Context<Self>) {
        if super::server_card::asks_there(peer, &pane.id, pane.order.as_ref()) {
            self.cards_changed(cx);
        }
        let mut locals = crate::connect_term::locals_of(peer, &pane.id);
        for p in self.state.read(cx).all_panes() {
            if p.remote.as_ref().is_some_and(|r| r.peer == peer && r.pane == pane.id) && !locals.contains(&p.id) {
                locals.push(p.id.clone());
            }
        }
        if locals.is_empty() {
            return;
        }
        // Converted there: another program runs in it now, so the tile attaches anew, as its view.
        for local in &locals {
            let other = self.state.read(cx).pane(local).is_some_and(|p| p.provider != pane.provider && p.provider != "shell");
            if other && pane.provider != "shell" {
                self.update_state(cx, |s| {
                    if let Some(p) = s.pane_mut(local) {
                        p.provider = pane.provider.clone();
                        p.current_model = None;
                    }
                });
                self.restart_pane(local, cx);
            }
        }
        let focused = status::window_focused();
        self.state.update(cx, |s, cx| {
            for local in &locals {
                if s.pane(local).is_some_and(|p| p.status != pane.status) {
                    s.set_pane_status(local, pane.status, focused);
                }
                // A finished setup with no row here was cleared with the chat (`/clear`): it stays gone.
                let setup = pane.setup.as_ref().filter(|st| st.phase != winfer_core::setup::SetupPhase::Done || s.pane_setups.contains_key(local));
                sync_remote_setup(s, local, setup);
                if pane.model.is_some()
                    && let Some(p) = s.pane_mut(local).filter(|p| p.current_model != pane.model)
                {
                    p.current_model = pane.model.clone();
                }
            }
            cx.notify();
        });
    }

    pub(super) fn peer_supports_setup(&self, peer: &str) -> bool {
        caps_support_setup(self.connect.mirrors.get(peer).and_then(|m| m.server.as_ref()))
    }

    /// Whether the peer's winferd takes a mode and attachments in `pane.new` / `send`. Desktops
    /// (no `server` info) always do.
    pub(super) fn peer_supports_pane_options(&self, peer: &str) -> bool {
        caps_support_pane_options(self.connect.mirrors.get(peer).and_then(|m| m.server.as_ref()))
    }

    /// Whether the peer's winferd takes a `worktreeBranch` in `pane.new`. Desktops (no `server`
    /// info) always do.
    pub(super) fn peer_supports_worktree_branch(&self, peer: &str) -> bool {
        self.connect.mirrors.get(peer).and_then(|m| m.server.as_ref()).is_none_or(|sv| sv.caps.iter().any(|c| c == "worktree_branch"))
    }

    /// Shows the private screen of the agent in `pane` on `peer` in the device panel.
    pub(super) fn watch_screen(&mut self, peer: String, pane: String, window: &mut Window, cx: &mut Context<Self>) {
        self.android.update(cx, |a, cx| a.watch_screen(peer, pane, cx));
        self.execute(Command::SidePanel { panel: SidePanel::Device, show: true }, window, cx);
    }

    /// Opens a paired machine's session: agent sessions open in Focused Thread view as real
    /// threads (never tiled Workspace view), while shells open as workspace panes.
    pub(super) fn open_remote_pane(&mut self, peer: &str, pane_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.load_home(cx);
        let is_shell = self
            .connect
            .mirrors
            .get(peer)
            .and_then(|m| m.panes.iter().find(|p| p.id == pane_id))
            .is_some_and(|p| p.provider == "shell");
        if !is_shell {
            self.sync_remote_threads(peer, cx);
            if let Some((task_id, pick)) = self.remote_task_target(peer, pane_id, cx) {
                self.home_drill(&task_id, Some(pick), cx);
                return;
            }
        }
        let existing = self.state.read(cx).all_panes().find(|p| p.remote.as_ref().is_some_and(|r| r.peer == peer && r.pane == pane_id)).map(|p| p.id.clone());
        if let Some(id) = existing {
            self.execute(Command::Focus(PaneRef::Id(id)), window, cx);
            return;
        }
        let Some(id) = self.remote_tile_for(peer, pane_id, None, false, false, cx) else { return };
        self.state.update(cx, |s, cx| {
            if s.view() != crate::model::View::Workspace {
                s.view = Some(crate::model::View::Workspace);
            }
            s.focus_pane(&id);
            cx.notify();
        });
    }

    /// Resolves `(task_id, pick)` for a remote pane on `peer`: `pick = None` when it is the
    /// task's Main chat (`remote_pane`), `Some(local_stub_id)` when it is a sub-agent of that task.
    pub(super) fn remote_task_target(&self, peer: &str, remote_pane_id: &str, cx: &App) -> Option<(String, Option<String>)> {
        let s = self.state.read(cx);
        if let Some(task) = self.home.tasks.iter().filter(|t| t.stage.open()).find(|t| {
            t.mode == super::home::TaskMode::Remote
                && t.machine.as_deref() == Some(peer)
                && t.remote_pane.as_deref() == Some(remote_pane_id)
        }) {
            return Some((task.id.clone(), None));
        }
        let stub_id = s
            .all_panes()
            .find(|p| p.remote.as_ref().is_some_and(|r| r.peer == peer && r.pane == remote_pane_id))
            .map(|p| p.id.clone())?;
        let task_id = super::home_nav::owning_task(&self.home.tasks, &stub_id, Some((peer, remote_pane_id)))?;
        let task = self.task(task_id)?;
        if !task.stage.open() {
            return None;
        }
        let pick = (task.remote_pane.as_deref() != Some(remote_pane_id)).then_some(stub_id);
        Some((task.id.clone(), pick))
    }

    /// The tile showing another machine's pane here, added (without leaving the current view)
    /// when there's none yet: headless by default so remote threads never leak into Workspace
    /// view unless explicitly popped out or `open_sub_threads_as_panes()` is enabled.
    pub(super) fn remote_tile(&mut self, peer: &str, pane_id: &str, cx: &mut Context<Self>) -> Option<String> {
        let hidden = !self.state.read(cx).open_sub_threads_as_panes();
        self.remote_tile_for(peer, pane_id, None, hidden, true, cx)
    }

    /// `remote_tile`; with a `parent` (the chat of the thread that started the pane) it's that
    /// thread's sub-agent. `hidden`: not tiled (a thread/sub-thread stub). `quiet`: the open
    /// workspace and focus stay as they are (always for a hidden one).
    pub(super) fn remote_tile_for(&mut self, peer: &str, pane_id: &str, parent: Option<&str>, hidden: bool, quiet: bool, cx: &mut Context<Self>) -> Option<String> {
        let existing = self.state.read(cx).all_panes().find(|p| p.remote.as_ref().is_some_and(|r| r.peer == peer && r.pane == pane_id)).map(|p| p.id.clone());
        if existing.is_some() {
            return existing;
        }
        let remote = self.connect.mirrors.get(peer).and_then(|m| m.panes.iter().find(|p| p.id == pane_id)).cloned()?;
        // Remote shells stay tiled workspace panes (matching local shells).
        let hidden = hidden && remote.provider != "shell";
        let machine = crate::connect::peer_name(peer).unwrap_or_else(|| "another machine".into());
        let reference = crate::model::RemoteRef { peer: peer.to_string(), pane: pane_id.to_string(), machine: machine.clone(), parent: parent.map(str::to_string), told: None };
        let title = format!("{} · {machine}", remote.title);
        Some(self.state.update(cx, |s, cx| {
            let (active, focus) = (s.active_workspace_id.clone(), s.focused_pane_id.clone());
            // In a workspace of that machine's workspace, not the one open here.
            let ws = s.remote_workspace(peer, &remote.workspace_id, &format!("{} · {machine}", remote.workspace));
            if quiet || hidden {
                (s.active_workspace_id, s.focused_pane_id) = (active.clone(), focus.clone());
            }
            let id = s.add_pane(&remote.provider, crate::model::AddPane { workspace_id: Some(ws), worktree: Some(false), custom_title: Some(title), cwd: Some(String::new()), headless: hidden, ..Default::default() });
            if quiet || hidden {
                (s.active_workspace_id, s.focused_pane_id) = (active, focus);
            }
            if let Some(p) = s.workspaces.iter_mut().flat_map(|w| w.panes.iter_mut()).find(|p| p.id == id) {
                p.remote = Some(reference);
                p.local_only = remote.local_only;
                p.status = remote.status;
                p.model = None;
            }
            sync_remote_setup(s, &id, remote.setup.as_ref());
            cx.notify();
            id
        }))
    }

    /// Sends a request to a peer; `failure`: what to toast if it comes back not ok.
    pub(super) fn connect_request(&mut self, peer: &str, mut msg: Value, failure: Option<String>) -> String {
        self.connect.seq += 1;
        let id = format!("c{}", self.connect.seq);
        msg["id"] = json!(id);
        if let Some(f) = failure {
            self.connect.pending.insert(id.clone(), f);
        }
        crate::connect::send(peer, msg);
        id
    }

    /// Asks a paired machine; `then` gets its answer, or why there's none.
    pub(super) fn ask_peer(&mut self, peer: &str, msg: Value, wait: Duration, then: PeerAnswer, cx: &mut Context<Self>) {
        let key = (peer.to_string(), self.connect_request(peer, msg, None));
        self.connect.phone_waits.insert(key.clone(), then);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(then) = this.connect.phone_waits.remove(&key) {
                    then(this, Err("The server didn't answer in time.".into()), cx);
                }
            });
        })
        .detach();
    }

    /// `connect://message`.
    pub(super) fn on_connect_message(&mut self, payload: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let peer = payload["peer"].as_str().unwrap_or_default().to_string();
        let msg = &payload["msg"];
        let kind = msg["t"].as_str().unwrap_or_default();
        if matches!(kind, "ack" | "error" | "fs" | "server.key" | "mobile.pairing")
            && let Some(then) = self.connect.phone_waits.remove(&(peer.clone(), msg["id"].as_str().unwrap_or_default().to_string()))
        {
            return then(self, Ok(msg.clone()), cx);
        }
        if matches!(kind, "ack" | "error" | "usage") {
            self.tool_reply(msg);
        }
        if matches!(kind, "thread" | "ack" | "error") {
            self.chat_read_reply(msg);
        }
        if matches!(kind, "ack" | "error") && self.on_update_reply(msg, cx) {
            return;
        }
        if TOOL_REQUESTS.contains(&kind) {
            return self.on_tool_call(&peer, msg, window, cx);
        }
        if TERM_REQUESTS.contains(&kind) {
            return self.on_term_request(&peer, msg, cx);
        }
        if REQUESTS.contains(&kind) {
            if kind == "panes.get" {
                crate::connect::subscribe(&peer);
            }
            let request = json!({"device": crate::connect::device(&peer), "msg": msg});
            self.on_mobile_request(&request, window, cx);
            return;
        }
        if matches!(kind, "fs" | "ack" | "server.key") && self.on_folder_reply(Some(&peer), msg, window, cx) {
            return;
        }
        // Another machine's "New workspace on ‹this machine›" (as a server answers it).
        let answer = |mut a: Value| {
            a["id"] = msg["id"].clone();
            crate::connect::send(&peer, a);
        };
        match kind {
            "machine.get" => self.answer_machine_get(&peer, msg, cx),
            "machine" => self.on_machine_info(&peer, msg, cx),
            "updates" => self.on_machine_updates(&peer, msg, cx),
            "updates.get" if !crate::connect::is_phone(&peer) => self.answer_updates_get(&peer, msg, cx),
            "provider.update" if !crate::connect::is_phone(&peer) => self.answer_provider_update(&peer, msg, cx),
            "server.update" if !crate::connect::is_phone(&peer) => self.answer_server_update(&peer, msg, cx),
            "hello" | "mem.hello" | "mem.delta" | "mem.ack" => self.on_memory_message(&peer, msg, cx),
            "workspace.remove" => {
                let key = msg["workspaceId"].as_str().or(msg["name"].as_str()).unwrap_or_default().to_string();
                answer(match self.workspace_remove_here(&key, cx) {
                    Ok(_) => json!({"t": "ack", "ok": true}),
                    Err(e) => json!({"t": "ack", "ok": false, "error": e}),
                });
            }
            "fs.list" if !msg["id"].is_null() => {
                let path = msg["path"].as_str().unwrap_or("~").to_string();
                let (peer, id) = (peer.clone(), msg["id"].clone());
                cx.background_executor().spawn(async move {
                    let mut a = winfer_core::folders::list(&path);
                    a["id"] = id;
                    crate::connect::send(&peer, a);
                }).detach();
            }
            "workspace.new" if !msg["id"].is_null() => {
                let dir = winfer_core::folders::expand(msg["path"].as_str().unwrap_or("~"));
                if !dir.is_dir() {
                    return answer(json!({"t": "ack", "ok": false, "error": "That folder doesn't exist on this machine."}));
                }
                let (id, name) = self.workspace_for_dir(&dir, msg["name"].as_str(), cx);
                answer(json!({"t": "ack", "ok": true, "workspaceId": id, "name": name}));
            }
            "git.clone" if !msg["id"].is_null() => {
                let (url, branch, parent) = (msg["url"].as_str().unwrap_or_default().to_string(), msg["branch"].as_str().map(str::to_string), msg["parent"].as_str().unwrap_or("~").to_string());
                let (peer, id) = (peer.clone(), msg["id"].clone());
                cx.spawn(async move |this, cx| {
                    let cloned = cx.background_executor().spawn(async move { winfer_core::folders::clone(&url, branch.as_deref(), &parent) }).await;
                    let mut a = match cloned {
                        Ok(dest) => {
                            let made = this.update(cx, |this, cx| this.workspace_for_dir(&dest, None, cx)).ok();
                            made.map_or(json!({"t": "ack", "ok": false, "error": "winfer closed"}), |(ws, name)| json!({"t": "ack", "ok": true, "workspaceId": ws, "name": name, "path": winfer_core::folders::display(&dest)}))
                        }
                        Err(e) => json!({"t": "ack", "ok": false, "error": e}),
                    };
                    a["id"] = id;
                    crate::connect::send(&peer, a);
                }).detach();
            }
            "server.key" if !msg["id"].is_null() => {
                let me = crate::connect::get().map(|c| c.status().name).unwrap_or_default();
                answer(match winfer_core::folders::deploy_key(&me) {
                    Ok(key) => json!({"t": "server.key", "key": key}),
                    Err(e) => json!({"t": "ack", "ok": false, "error": format!("Couldn't make a deploy key: {e}")}),
                });
            }
            "account.push" => {
                let mut answer = winfer_core::accounts_sync::on_push(&peer, msg);
                answer["id"] = msg["id"].clone();
                if answer["ok"] == true {
                    let name = crate::connect::peer_name(&peer).unwrap_or_else(|| "another machine".into());
                    self.toast(format!("{name} shared its {} sign-in with this machine", msg["provider"].as_str().unwrap_or("agent")), cx);
                    self.reload_accounts(cx);
                }
                crate::connect::send(&peer, answer);
            }
            "git.login" => self.on_git_login(&peer, msg, cx),
            "account.sync" => {
                let peer = peer.clone();
                let msg = msg.clone();
                cx.spawn(async move |this, cx| {
                    let updated = crate::backend::background(move || winfer_core::accounts_sync::on_sync(&peer, &msg))
                        .await
                        .ok()
                        .flatten();
                    if let Some(account_id) = updated {
                        let _ = this.update(cx, |this, cx| this.on_account_credentials_synced(&account_id, cx));
                    }
                })
                .detach();
            }
            "account.state" => {
                winfer_core::accounts_sync::on_state(&peer, msg);
                cx.notify();
            }
            "connect.presence" => {
                if msg["active"] == true {
                    self.connect.active_at.insert(peer, Instant::now());
                }
            }
            "reviews" => self.on_remote_reviews(&peer, msg, cx),
            // Another machine asking for one of this machine's worktree panes (a request carries no `diff`).
            "review.diff" if is_diff_request(msg) => self.answer_pane_diff(&peer, msg, cx),
            "review.diff" => {
                self.on_remote_diff_stats(&peer, msg, cx);
                self.on_remote_diff(&peer, msg, cx);
            }
            "review.screenshot" => self.on_remote_screenshot(&peer, msg, cx),
            "review.history" => self.on_remote_history(&peer, msg, cx),
            "usage" if self.on_shared_usage(&peer, msg, cx) => {}
            // Not an agent's `machine_usage` answer, which has no `raw`.
            "usage" if msg["raw"].is_object() => self.on_remote_usage(&peer, msg, cx),
            "mobile.pairing" => self.on_server_pairing(&peer, msg, cx),
            "panes" => {
                let mut workspace_roots = HashMap::new();
                let mut meta = Vec::new();
                let workspaces: Vec<(String, String)> = msg["workspaces"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|w| {
                        let id = w["id"].as_str().unwrap_or_default().to_string();
                        let name = w["name"].as_str().unwrap_or_default().to_string();
                        let root_dir = w["rootDir"].as_str().unwrap_or_default().to_string();
                        if !root_dir.is_empty() {
                            workspace_roots.insert(id.clone(), root_dir.clone());
                        }
                        meta.push(winfer_core::connect_files::RemoteWorkspaceMeta { id: id.clone(), name: name.clone(), root_dir });
                        (id, name)
                    })
                    .collect();
                winfer_core::connect_files::set_workspaces(&peer, meta);
                self.state.update(cx, |s, cx| {
                    if s.follow_remote_workspace_names(&peer, &workspaces) {
                        cx.notify();
                    }
                });
                let mut mirror = Mirror {
                    panes: msg["panes"].as_array().into_iter().flatten().filter_map(RemotePane::parse).collect(),
                    workspaces,
                    workspace_roots,
                    providers: msg["providers"].as_array().into_iter().flatten().map(|p| (p["id"].as_str().unwrap_or_default().to_string(), p["name"].as_str().unwrap_or_default().to_string())).collect(),
                    default_provider: msg["defaultProvider"].as_str().map(str::to_string),
                    loaded: true,
                    server: ServerInfo::parse(&msg["server"]),
                    threads: winfer_core::thread_share::SharedThread::parse_all(&msg["threads"]),
                    waits_for_threads: msg.get("threads").is_some_and(Value::is_null),
                    closes_worktrees: msg["closesWorktrees"] == true,
                    converts_panes: msg["convertsPanes"] == true,
                };
                super::thread_sync::add_orchestrators(&mut mirror);
                let panes_snapshot = mirror.panes.clone();
                let version = mirror.server.as_ref().map(|s| s.version.clone());
                super::server_card::panes_there(&peer, &panes_snapshot.iter().map(|p| p.id.as_str()).collect::<Vec<_>>());
                self.connect.mirrors.insert(peer.clone(), mirror);
                if let Some(v) = version {
                    self.machine_runs(&peer, &v, cx);
                }
                for rp in &panes_snapshot {
                    self.sync_remote_tiles(&peer, rp, cx);
                }
                self.send_closings(&peer, cx);
                self.sync_remote_threads(&peer, cx);
                self.open_new_terminals(&peer, window, cx);
                cx.notify();
            }
            "threads" => self.on_remote_threads(&peer, msg, cx),
            "file.open" => {
                let path = msg["path"].as_str().unwrap_or_default().trim().to_string();
                if !path.is_empty() {
                    let line = msg["line"].as_u64().map(|l| l as usize);
                    let remote_ws = msg["workspaceId"].as_str();
                    let on_screen = {
                        let s = self.state.read(cx);
                        s.view() == View::Workspace
                            && s.active().is_some_and(|w| {
                                w.remote.as_ref().is_some_and(|r| r.peer == peer && remote_ws.is_none_or(|id| r.workspace == id))
                            })
                    };
                    self.viewer.update(cx, |v, cx| v.open_remote(&peer, path, line, !on_screen, cx));
                }
            }
            "status" => {
                let Some(pane) = RemotePane::parse(&msg["pane"]) else { return };
                let mirror = self.connect.mirrors.entry(peer.clone()).or_default();
                let before = mirror.panes.iter().find(|p| p.id == pane.id).map(|p| (p.status, p.archived));
                let new = before.is_none();
                match mirror.panes.iter_mut().find(|p| p.id == pane.id) {
                    Some(p) => *p = pane.clone(),
                    None => mirror.panes.push(pane.clone()),
                }
                if msg["silent"] != true && before.map(|(s, _)| s) != Some(pane.status) {
                    self.connect_notify(&peer, &pane, cx);
                }
                self.sync_remote_tiles(&peer, &pane, cx);
                if new || before.is_some_and(|(_, was)| was != pane.archived) {
                    self.sync_remote_threads(&peer, cx);
                }
                self.open_new_terminals(&peer, window, cx);
                cx.notify();
            }
            "term.snapshot" | "term.out" | "term.exit" | "term.reclaim" => self.on_term_reply(&peer, msg, cx),
            "tool.result" => {
                let id = msg["id"].as_str().unwrap_or_default();
                if let Some(call) = self.connect.tool_calls.remove(id) {
                    self.home.follows.answered(&call, msg["ok"] == true, msg["text"].as_str().unwrap_or_default());
                    super::agent_api::respond(&call, msg["ok"] == true, msg["text"].as_str().unwrap_or_default().to_string());
                } else {
                    self.home_tool_result(id, msg["ok"] == true, msg["text"].as_str().unwrap_or_default(), cx);
                }
            }
            "ack" | "error" => {
                let id = msg["id"].as_str().unwrap_or_default();
                self.usage_request_failed(id);
                if msg["ok"] != true {
                    self.remote_diff_stats_failed(id);
                }
                if self.connect.diff_request.as_deref() == Some(id) && msg["ok"] != true {
                    self.connect.diff_request = None;
                    self.on_remote_diff(&peer, msg, cx);
                }
                #[cfg(debug_assertions)]
                if self.connect.dev_spawn.as_deref() == Some(id)
                    && let Some(ws) = msg["workspaceId"].as_str()
                    && let Ok(what) = std::env::var("WINFER_NATIVE_CONNECT_SPAWN")
                {
                    let mut parts = what.split('|').skip(1);
                    let (provider, prompt) = (parts.next().unwrap_or("default"), parts.next().unwrap_or(""));
                    // `winfer@local/model`: a provider with its model.
                    let (provider, model) = provider.split_once('@').unwrap_or((provider, ""));
                    self.connect.dev_spawn_pane = Some(self.connect_request(&peer, json!({"t": "pane.new", "workspaceId": ws, "provider": provider, "model": model, "text": prompt, "worktree": true}), Some("Dev spawn: agent".into())));
                }
                #[cfg(debug_assertions)]
                if self.connect.dev_spawn_pane.as_deref() == Some(id) {
                    self.connect.dev_spawned = msg["paneId"].as_str().map(str::to_string);
                }
                if let Some((local, label, fp, batch)) = self.connect.pushes.remove(id) {
                    let outcome = if msg["ok"] == true && msg["t"] != "error" {
                        winfer_core::accounts_sync::pushed(&peer, &local, msg["accountId"].as_str().unwrap_or_default(), &fp);
                        Ok(msg["label"].as_str().unwrap_or(&label).to_string())
                    } else {
                        Err(format!("{label}: {}", msg["error"].as_str().unwrap_or("it didn't work")))
                    };
                    self.push_answered(&batch, outcome, cx);
                }
                self.on_git_reply(&peer, id, msg, cx);
                if let Some(done) = self.connect.removing.remove(id)
                    && msg["ok"] == true
                {
                    self.toast(done, cx);
                }
                if let Some(task_id) = self.connect.remote_thread_requests.remove(id) {
                    if msg["ok"] == true
                        && let Some(rpane) = msg["paneId"].as_str()
                    {
                        // The answer often comes before the machine's pane list has the new
                        // session: it stays starting until it shows there (`tick_remote_tasks`),
                        // or syncing would take it for gone and close the thread just opened.
                        if self.connect.mirrors.get(&peer).is_some_and(|m| m.panes.iter().any(|p| p.id == rpane)) {
                            self.home.pending_remote.remove(&task_id);
                        }
                        if let Some(t) = self.task_mut(&task_id) {
                            t.remote_pane = Some(rpane.to_string());
                            t.updated = super::home::now_secs();
                        }
                        self.save_home(cx);
                        let hidden = !self.state.read(cx).open_sub_threads_as_panes();
                        self.remote_tile_for(&peer, rpane, None, hidden, true, cx);
                        self.sync_remote_threads(&peer, cx);
                    } else if msg["ok"] != true {
                        self.home.pending_remote.remove(&task_id);
                        let why = msg["error"].as_str().unwrap_or("Couldn't start remote thread.");
                        self.set_task(&task_id, Some(super::home::Stage::Failed), Some(why), cx);
                    }
                    cx.notify();
                }
                if self.connect.terminal_requests.remove(id)
                    && msg["ok"] == true
                    && let Some(pane) = msg["paneId"].as_str()
                {
                    self.connect.terminal_opens.push((peer.clone(), pane.to_string()));
                    self.open_new_terminals(&peer, window, cx);
                }
                if let Some(failure) = self.connect.pending.remove(id)
                    && msg["ok"] != true
                {
                    let why = msg["error"].as_str().unwrap_or("it didn't work");
                    self.toast(format!("{failure}: {why}"), cx);
                }
            }
            _ => {}
        }
    }

    /// Settings → Accounts → Push to ‹machine›: sends this account's sign-in there.
    pub(super) fn push_account(&mut self, account: &str, peer: &str, cx: &mut Context<Self>) {
        self.push_accounts(Some(vec![account.to_string()]), peer, None, cx);
    }

    /// Sends sign-ins to `peer`: these accounts, or all of this machine's that are signed in
    /// (`None`). Each is linked there and kept in step; the user (or the agent's `call`) hears
    /// once all are answered.
    pub(super) fn push_accounts(&mut self, accounts: Option<Vec<String>>, peer: &str, call: Option<String>, cx: &mut Context<Self>) {
        let name = crate::connect::peer_name(peer).unwrap_or_else(|| "the other machine".into());
        if call.is_none() {
            let what = if accounts.as_ref().is_some_and(|a| a.len() == 1) { "the sign-in" } else { "sign-ins" };
            self.toast(format!("Sending {what} to {name}…"), cx);
        }
        // In flight from now on (the button says so), though reading them takes a moment.
        self.connect.seq += 1;
        let batch = format!("b{}", self.connect.seq);
        self.connect.push_batches.insert(batch.clone(), PushBatch { peer: peer.to_string(), machine: name, left: 0, signed: Vec::new(), failed: Vec::new(), call });
        cx.notify();
        let peer = peer.to_string();
        cx.spawn(async move |this, cx| {
            // Reading the sign-ins can touch the Keychain: off the UI thread.
            let lookup = peer.clone();
            let msgs = cx.background_executor().spawn(async move {
                let ids = accounts.unwrap_or_else(|| winfer_core::accounts_sync::shareable(&lookup));
                ids.into_iter().map(|id| (winfer_backend::accounts::label(&id), winfer_core::accounts_sync::push_message(&id).map(|m| (id, m)))).collect::<Vec<_>>()
            }).await;
            let _ = this.update(cx, |this, cx| this.send_push_batch(&batch, &peer, msgs, cx));
        })
        .detach();
    }

    fn send_push_batch(&mut self, batch: &str, peer: &str, msgs: Vec<(String, PushMessage)>, cx: &mut Context<Self>) {
        let Some(mut entry) = self.connect.push_batches.remove(batch) else { return };
        let (batch, machine) = (batch.to_string(), entry.machine.clone());
        for (label, msg) in msgs {
            match msg {
                Ok((account, (msg, fp))) => {
                    let id = self.connect_request(peer, msg, None);
                    self.connect.pushes.insert(id, (account, label, fp, batch.clone()));
                    entry.left += 1;
                }
                Err(e) => entry.failed.push(format!("{label}: {e}")),
            }
        }
        let waiting = entry.left > 0;
        self.connect.push_batches.insert(batch.clone(), entry);
        if !waiting {
            return self.finish_push_batch(&batch, cx);
        }
        // A machine that never answers (or doesn't know sign-ins): give up on what's left.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOOL_TIMEOUT * 2).await;
            let _ = this.update(cx, |this, cx| {
                let left: Vec<String> = this.connect.pushes.iter().filter(|(_, p)| p.3 == batch).map(|(id, _)| id.clone()).collect();
                for id in left {
                    if let Some((_, label, _, _)) = this.connect.pushes.remove(&id) {
                        this.push_answered(&batch, Err(format!("{label}: {machine} didn't answer in time")), cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Sign-ins on their way to `peer` (Settings → Accounts shows it).
    pub(super) fn push_in_flight(&self, peer: &str) -> bool {
        self.connect.push_batches.values().any(|b| b.peer == peer)
    }

    fn push_answered(&mut self, batch: &str, outcome: Result<String, String>, cx: &mut Context<Self>) {
        let Some(b) = self.connect.push_batches.get_mut(batch) else { return };
        match outcome {
            Ok(label) => b.signed.push(label),
            Err(e) => b.failed.push(e),
        }
        b.left = b.left.saturating_sub(1);
        if b.left == 0 {
            self.finish_push_batch(batch, cx);
        }
    }

    fn finish_push_batch(&mut self, batch: &str, cx: &mut Context<Self>) {
        let Some(b) = self.connect.push_batches.remove(batch) else { return };
        cx.notify();
        let text = push_summary(&b);
        match &b.call {
            Some(call) => super::agent_api::respond(call, !b.signed.is_empty() || b.failed.is_empty(), text),
            None => self.toast(text, cx),
        }
        self.reload_accounts(cx);
    }

    /// Native notification for a remote pane that finished, asks or failed.
    fn connect_notify(&mut self, peer: &str, pane: &RemotePane, cx: &mut Context<Self>) {
        if !matches!(pane.status, AgentStatus::Done | AgentStatus::NeedsInput | AgentStatus::Error) || pane.provider == "shell" {
            return;
        }
        let Some(connect) = crate::connect::get() else { return };
        let Some(info) = connect.peers().into_iter().find(|p| p.peer_id == peer) else { return };
        if !info.notify {
            return;
        }
        // The user is at that machine: its own notification covers it.
        if self.connect.active_at.get(peer).is_some_and(|t| t.elapsed() < ACTIVE_FOR) {
            return;
        }
        let key = format!("{peer}/{}", pane.id);
        if self.connect.last_notified.get(&key).is_some_and(|t| t.elapsed() < NOTIFY_THROTTLE) {
            return;
        }
        self.connect.last_notified.insert(key.clone(), Instant::now());
        let verb = match pane.status {
            AgentStatus::NeedsInput => "needs input",
            AgentStatus::Done => "finished",
            _ => "error",
        };
        let title = format!("{} · {verb} on {}", pane.title, info.name);
        let body = match pane.status {
            AgentStatus::NeedsInput => pane.request_text.clone().or(pane.message.clone()).unwrap_or_else(|| "Needs your input".into()),
            AgentStatus::Done => pane.reply.clone().or(pane.message.clone()).unwrap_or_else(|| "Finished".into()),
            _ => pane.message.clone().unwrap_or_else(|| "Stopped with an error".into()),
        };
        let body: String = body.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(240).collect();
        if status::window_focused() {
            let open = Command::OpenRemotePane { peer: peer.to_string(), pane: pane.id.clone() };
            self.push_toast(super::commands::Toast::from_text(&title).opens(open), cx);
            return;
        }
        // A server is ordered on its card, not from a notification that may be old.
        let kind = if pane.order.is_some() { "info" } else if pane.status == AgentStatus::NeedsInput && pane.request_kind.as_deref() == Some("approval") { "approval" } else if pane.status == AgentStatus::NeedsInput { "question" } else { "info" };
        let notification = json!({ "paneId": format!("connect:{key}"), "title": title, "body": body, "kind": kind });
        backend::background(move || {
            if let Ok(n) = serde_json::from_value(notification) {
                let _ = winfer_backend::notify::notify_action(backend::app().clone(), n);
            }
        });
    }

    /// A click on a remote pane's notification (`connect:<peer>/<pane>`); false when it isn't one.
    pub(super) fn on_remote_notification(&mut self, payload: &Value, cx: &mut Context<Self>) -> bool {
        let Some((peer, pane)) = payload["paneId"].as_str().and_then(|id| id.strip_prefix("connect:")).and_then(|r| r.split_once('/')) else { return false };
        let (peer, pane) = (peer.to_string(), pane.to_string());
        let text = payload["text"].as_str().filter(|t| !t.is_empty()).map(str::to_string);
        match (payload["action"].as_str().unwrap_or_default(), text) {
            ("approve", _) => self.remote_action(&peer, &pane, "approve", None, cx),
            ("decline", _) => self.remote_action(&peer, &pane, "decline", None, cx),
            ("reply", Some(text)) => self.remote_action(&peer, &pane, "send", Some(text), cx),
            _ => {
                // Its thread in Focused Thread view (or Workspace view for a remote shell).
                self.load_home(cx);
                self.sync_remote_threads(&peer, cx);
                if let Some((task_id, pick)) = self.remote_task_target(&peer, &pane, cx) {
                    self.home_drill(&task_id, Some(pick), cx);
                } else {
                    let stub = self.state.read(cx).all_panes().find(|p| p.remote.as_ref().is_some_and(|r| r.peer == peer && r.pane == pane)).map(|p| p.id.clone());
                    if let Some(id) = stub {
                        self.update_state(cx, |s| {
                            s.view = Some(crate::model::View::Workspace);
                            s.focus_pane(&id);
                        });
                    }
                }
            }
        }
        true
    }

    /// approve / decline / interrupt / send on a remote pane.
    pub(super) fn remote_action(&mut self, peer: &str, pane: &str, kind: &str, text: Option<String>, cx: &mut Context<Self>) {
        let mut msg = json!({"t": kind, "paneId": pane});
        if let Some(text) = text {
            msg["text"] = json!(text);
        }
        let name = crate::connect::peer_name(peer).unwrap_or_else(|| "the other machine".into());
        self.connect_request(peer, msg, Some(format!("Couldn't reach {name}")));
        cx.notify();
    }

    /// Closes a pane on its machine, with its worktree and branch there when `remove_worktree`.
    /// While that machine is offline it goes here, and there once it's back.
    pub(super) fn remote_close(&mut self, peer: &str, pane: &str, remove_worktree: bool, cx: &mut Context<Self>) {
        if !crate::connect::get().is_some_and(|c| c.is_up(peer)) {
            return self.close_pane_offline(peer, pane, cx);
        }
        let name = crate::connect::peer_name(peer).unwrap_or_else(|| "the other machine".into());
        self.connect_request(peer, pane_close_payload(pane, remove_worktree), Some(format!("Couldn't close it on {name}")));
        cx.notify();
    }

    /// The worktree (folder, branch) of a pane on a paired machine that can be removed from here:
    /// None when it has none, or its machine is offline or too old to remove it.
    pub(super) fn remote_worktree(&self, peer: &str, pane: &str) -> Option<(String, String)> {
        let mirror = self.connect.mirrors.get(peer).filter(|_| crate::connect::get().is_some_and(|c| c.is_up(peer)))?;
        mirror.removable_worktree(pane)
    }

    /// Archives or restores a remote pane (`pane.archive`), updating the local mirror optimistically
    /// and closing any open local tile when archiving.
    pub(super) fn remote_archive(&mut self, peer: &str, pane: &str, restore: bool, cx: &mut Context<Self>) {
        if self.archive_copy(peer, pane, restore, cx) {
            return;
        }
        let msg = pane_archive_payload(pane, restore);
        let name = crate::connect::peer_name(peer).unwrap_or_else(|| "the other machine".into());
        self.connect_request(peer, msg, Some(format!("Couldn't {} on {name}", if restore { "restore" } else { "archive" })));
        if let Some(mirror) = self.connect.mirrors.get_mut(peer) {
            set_mirror_archived(mirror, pane, !restore);
        }
        if restore {
            self.connect.dismissed.remove(&(peer.to_string(), pane.to_string()));
        }
        self.sync_remote_threads(peer, cx);
        cx.notify();
    }

    /// Every live non-shell session on a paired machine becomes a real `HomeTask` thread
    /// (`TaskMode::Remote`, `managed_by_home: Some(false)`) with a headless stub pane; child
    /// panes (`parent`) attach as hidden sub-agents of their parent's thread; remote shells stay
    /// standalone workspace panes. Archived/gone status stays in sync while online and is
    /// preserved while offline.
    pub(super) fn sync_remote_threads(&mut self, peer: &str, cx: &mut Context<Self>) {
        self.load_home(cx);
        let Some(mirror) = self.connect.mirrors.get(peer).filter(|m| m.loaded).cloned() else { return };
        if mirror.waits_for_threads {
            return;
        }
        if mirror.threads.is_some() {
            return self.sync_copies(peer, cx);
        }
        let up = crate::connect::get().is_some_and(|c| c.is_up(peer));
        let machine = crate::connect::peer_name(peer).unwrap_or_else(|| "another machine".into());
        let open_as_panes = self.state.read(cx).open_sub_threads_as_panes();
        let stubs: Vec<(String, String, bool)> = self
            .state
            .read(cx)
            .all_panes()
            .filter_map(|p| p.remote.as_ref().filter(|r| r.peer == peer).map(|r| (p.id.clone(), r.pane.clone(), p.archived)))
            .collect();
        let closing = self.home.closing.iter().filter(|c| c.peer == peer).filter_map(|c| c.pane.clone());
        let dismissed: HashSet<String> = self.connect.dismissed.keys().filter(|(p, _)| p == peer).map(|(_, id)| id.clone()).chain(closing).collect();
        let pending: HashSet<String> = self.home.pending_remote.keys().cloned().collect();
        let plan = plan_remote_sessions(peer, &stubs, &self.home.tasks, &mirror.panes, up, &dismissed, &pending);

        // 1. Clean up tasks whose remote main pane disappeared while online.
        for tid in &plan.close_tasks {
            let sub_panes = self.task(tid).map(|t| t.panes.clone()).unwrap_or_default();
            if self.home.thread.as_deref() == Some(tid.as_str()) {
                self.home.thread = None;
            }
            self.close_task(tid, super::home::Stage::Cancelled, cx);
            for pid in sub_panes {
                if self.state.read(cx).pane(&pid).is_some() {
                    self.close_pane(&pid, cx);
                }
            }
        }

        // 2. Clean up stubs whose remote pane disappeared while online.
        for local in &plan.close_stubs {
            if self.state.read(cx).pane(local).is_some() {
                self.close_pane(local, cx);
            }
        }

        // 3. Archive / restore / sync stub titles & migrate pre-existing non-headless agent stubs.
        self.update_state(cx, |s| {
            for local in &plan.archive_stubs {
                s.archive_pane(local);
            }
            for local in &plan.restore_stubs {
                s.unarchive_pane(local);
            }
        });
        self.follow_remote_tiles(peer, &mirror, cx);
        self.connect.dismissed.retain(|(p, id), _| p != peer || mirror.panes.iter().any(|m| m.id == *id));

        // 4. Sync existing open TaskMode::Remote tasks with their live mirror pane.
        let mut tasks_changed = false;
        for t in &mut self.home.tasks {
            if t.mode != super::home::TaskMode::Remote || !t.stage.open() || t.machine.as_deref() != Some(peer) {
                continue;
            }
            let Some(rp) = mirror.panes.iter().find(|p| t.orchestrated_by(p)) else { continue };
            if t.remote_pane.is_none() {
                t.remote_pane = Some(rp.id.clone());
                tasks_changed = true;
            }
            let ws_label = format!("{machine}/{}", rp.workspace);
            if t.workspace != ws_label {
                t.workspace = ws_label;
                tasks_changed = true;
            }
            if t.agent.as_deref() != Some(rp.provider.as_str()) {
                t.agent = Some(rp.provider.clone());
                tasks_changed = true;
            }
            if !t.custom_name && !t.managed() && t.name != rp.title {
                t.name = rp.title.clone();
                tasks_changed = true;
            }
            if !rp.archived && !t.managed() {
                let next_stage = super::home::stage_from_remote_status(rp.status, Some(t.stage));
                if t.stage != next_stage {
                    t.stage = next_stage;
                    t.updated = super::home::now_secs();
                    tasks_changed = true;
                }
            }
        }

        // 5. Adopt new top-level non-shell remote sessions as real HomeTasks + headless stubs.
        let hidden = !open_as_panes;
        for rid in &plan.adopt_tasks {
            let Some(rp) = mirror.panes.iter().find(|p| p.id == *rid) else { continue };
            let number = super::home::free_number(&self.home.tasks);
            let now = super::home::now_secs();
            let task = super::home::HomeTask {
                id: super::home::new_task_id(number),
                number,
                goal: String::new(),
                name: rp.title.clone(),
                workspace: format!("{machine}/{}", rp.workspace),
                workspace_id: None,
                machine: Some(peer.to_string()),
                mode: super::home::TaskMode::Remote,
                stage: super::home::stage_from_remote_status(rp.status, None),
                remote_pane: Some(rp.id.clone()),
                agent: Some(rp.provider.clone()),
                created: now,
                updated: now,
                managed_by_home: Some(false),
                ..Default::default()
            };
            self.home.tasks.push(task);
            tasks_changed = true;
            self.remote_tile_for(peer, rid, None, hidden, true, cx);
        }

        // 6. Ensure existing open remote tasks have their local mirror stub.
        for rid in &plan.ensure_task_stubs {
            self.remote_tile_for(peer, rid, None, hidden, true, cx);
        }

        // 7. Adopt remote child panes (`parent`) as hidden sub-agents of their parent's task.
        for (child_rid, parent_rid) in &plan.adopt_sub_agents {
            let parent_task_id = self
                .home
                .tasks
                .iter()
                .filter(|t| t.stage.open())
                .find(|t| {
                    (t.machine.as_deref() == Some(peer) && t.remote_pane.as_deref() == Some(parent_rid.as_str()))
                        || t.panes.iter().any(|pid| {
                            self.state
                                .read(cx)
                                .pane(pid)
                                .and_then(|p| p.remote.as_ref())
                                .is_some_and(|r| r.peer == peer && r.pane == *parent_rid)
                        })
                })
                .map(|t| t.id.clone());
            if let Some(tid) = parent_task_id {
                let parent_local = self
                    .state
                    .read(cx)
                    .all_panes()
                    .find(|p| p.remote.as_ref().is_some_and(|r| r.peer == peer && r.pane == *parent_rid))
                    .map(|p| p.id.clone());
                if let Some(local_id) = self.remote_tile_for(peer, child_rid, parent_local.as_deref(), hidden, true, cx)
                    && let Some(t) = self.task_mut(&tid)
                    && !t.panes.contains(&local_id)
                {
                    t.panes.push(local_id);
                    t.updated = super::home::now_secs();
                    tasks_changed = true;
                }
            }
        }

        // 8. Standalone remote shells stay tiled workspace panes.
        for rid in &plan.create_shells {
            self.remote_tile_for(peer, rid, None, false, true, cx);
        }

        if tasks_changed {
            self.save_home(cx);
        }
    }

    /// Titles of `peer`'s tiles follow their panes there; legacy tiled agents become thread stubs.
    pub(super) fn follow_remote_tiles(&mut self, peer: &str, mirror: &Mirror, cx: &mut Context<Self>) {
        let machine = crate::connect::peer_name(peer).unwrap_or_else(|| "another machine".into());
        let suffix = format!(" · {machine}");
        let open_as_panes = self.state.read(cx).open_sub_threads_as_panes();
        let stubs: Vec<(String, String)> = self.state.read(cx).all_panes().filter_map(|p| p.remote.as_ref().filter(|r| r.peer == peer).map(|r| (p.id.clone(), r.pane.clone()))).collect();
        self.update_state(cx, |s| {
            for (local, remote) in &stubs {
                let Some(rp) = mirror.panes.iter().find(|p| p.id == *remote) else { continue };
                let title = format!("{}{suffix}", rp.title);
                if let Some(p) = s.pane_mut(local).filter(|p| p.custom_title.as_deref().is_some_and(|t| t.ends_with(&suffix) && *t != title)) {
                    p.custom_title = Some(title);
                }
                // Migrate legacy non-headless remote agent stubs into headless thread stubs
                // unless the user explicitly popped them out or prefers tiled sub-threads.
                if rp.provider != "shell"
                    && !open_as_panes
                    && !s.popped_out_panes.contains(local)
                    && s.pane(local).is_some_and(|p| !p.headless && !p.archived)
                {
                    s.fold_back(local);
                }
            }
        });
    }

    /// Whether a remote tile's pane is currently archived in its machine's mirror.
    pub(super) fn remote_pane_archived(&self, remote: &crate::model::RemoteRef) -> Option<bool> {
        self.connect.mirrors.get(&remote.peer)?.panes.iter().find(|p| p.id == remote.pane).map(|p| p.archived)
    }

    /// Starts a session on a paired machine, in its first (or given) workspace.
    /// Non-shell sessions start as real `TaskMode::Remote` threads and open in Focused Thread view;
    /// plain terminals (`shell`) open as workspace tiles.
    pub(super) fn remote_new_pane(&mut self, peer: &str, workspace: Option<String>, provider: Option<String>, cx: &mut Context<Self>) {
        let Some(mirror) = self.connect.mirrors.get(peer).cloned() else { return };
        let Some((ws_id, _)) = workspace
            .and_then(|id| mirror.workspaces.iter().find(|(w, _)| *w == id).cloned())
            .or_else(|| mirror.workspaces.first().cloned())
        else {
            self.toast("That machine has no workspace yet.", cx);
            return;
        };
        let terminal = provider.as_deref() == Some("shell");
        if terminal {
            let msg = json!({"t": "pane.new", "workspaceId": ws_id, "provider": "shell"});
            let name = crate::connect::peer_name(peer).unwrap_or_else(|| "the other machine".into());
            let id = self.connect_request(peer, msg, Some(format!("Couldn't start a session on {name}")));
            self.connect.terminal_requests.insert(id);
            return;
        }
        let chosen_provider = provider
            .filter(|p| !p.is_empty() && p != "default")
            .or_else(|| mirror.default_provider.clone())
            .unwrap_or_else(|| "winfer".to_string());
        let machine = crate::connect::peer_name(peer).unwrap_or_else(|| "the other machine".into());
        match self.start_direct_remote_task(peer, &machine, &ws_id, &chosen_provider, "", None, None, None, super::home::FirstMessage::default(), cx) {
            Ok(task) => {
                // Thread-first: the new thread shows on the Overview, focused.
                self.show_new_remote_thread(&task.id, cx);
            }
            Err(err) => self.toast(err, cx),
        }
    }

    /// Opens the terminals asked for on `peer` that its pane list now has.
    fn open_new_terminals(&mut self, peer: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mirror) = self.connect.mirrors.get(peer) else { return };
        let (ready, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.connect.terminal_opens)
            .into_iter()
            .partition(|(p, pane)| p == peer && mirror.panes.iter().any(|m| &m.id == pane));
        self.connect.terminal_opens = waiting;
        for (peer, pane) in ready {
            self.open_remote_pane(&peer, &pane, window, cx);
        }
    }

    /// Links that came up before the app was listening: ask for their panes, and hand them ours
    /// as if they had asked (their request may have come too early).
    fn connect_resync(&mut self, cx: &mut Context<Self>) {
        let Some(connect) = crate::connect::get() else { return };
        for p in connect.peers() {
            if connect.is_up(&p.peer_id) {
                self.connect_request(&p.peer_id, json!({"t": "panes.get"}), None);
                crate::connect::subscribe(&p.peer_id);
                self.memory_greet(&p.peer_id);
                let mut all = self.mobile_mirror(cx);
                all["t"] = json!("panes");
                crate::connect::send(&p.peer_id, all);
            }
        }
        cx.notify();
    }

    // ---- agents across machines ----

    /// A paired machine by name (or id): exact, then case-insensitive, then a unique prefix.
    pub(super) fn machine(&self, name: &str) -> Result<(String, String, bool), String> {
        let connect = crate::connect::get().ok_or("Winfer Connect isn't running.")?;
        let peers = connect.peers();
        // Any case and any whitespace: macOS names often have a no-break space ("Mac\u{a0}Studio").
        let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        let lower = norm(name);
        let found = peers.iter().find(|p| p.name == name || p.peer_id == name)
            .or_else(|| peers.iter().find(|p| norm(&p.name) == lower))
            .or_else(|| {
                let mut hits = peers.iter().filter(|p| norm(&p.name).starts_with(&lower));
                let first = hits.next();
                if hits.next().is_some() { None } else { first }
            });
        let p = found.ok_or_else(|| format!("No paired machine called “{name}”. Paired: {}.", peers.iter().map(|p| p.name.clone()).collect::<Vec<_>>().join(", ")))?;
        Ok((p.peer_id.clone(), p.name.clone(), connect.is_up(&p.peer_id)))
    }

    /// A paired machine's panes in the order list_remote_panes numbers them.
    pub(super) fn remote_order(&self, peer: &str) -> Vec<RemotePane> {
        self.connect.mirrors.get(peer).map(|m| m.ordered().into_iter().cloned().collect()).unwrap_or_default()
    }

    /// `machine:N` → (peer, N, machine name); None when `reference` isn't one. The machine
    /// resolves N itself (its order, as its list_panes_all shows), so it's never stale here.
    pub(super) fn remote_ref(&self, reference: &Value) -> Option<Result<(String, String, String), String>> {
        let text = reference.as_str()?;
        let (machine, n) = text.rsplit_once(':')?;
        let n: usize = n.trim().parse().ok()?;
        Some(self.machine(machine).and_then(|(peer, name, up)| if up { Ok((peer, n.to_string(), name)) } else { Err(format!("{name} is offline.")) }))
    }

    /// Runs `tool` on a peer; answers the MCP call when the result comes back (or times out).
    #[allow(clippy::too_many_arguments)]
    /// The workspace for a folder on this machine (made, not switched to, when there's none):
    /// `(id, name)`.
    pub(super) fn workspace_for_dir(&mut self, dir: &std::path::Path, name: Option<&str>, cx: &mut Context<Self>) -> (String, String) {
        let root = dir.display().to_string();
        let name = name.map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| dir.file_name().map_or(root.clone(), |n| n.to_string_lossy().to_string()));
        let mut made = (String::new(), String::new());
        self.update_state(cx, |s| {
            // The same folder under another spelling (trailing slash, symlink, ~) counts too.
            let there = s.workspaces.iter().find(|w| w.is_user_workspace() && super::new_thread::same_folder(&w.root_dir, &root)).map(|w| w.id.clone());
            let id = there.unwrap_or_else(|| s.workspace_for_folder(&root, &name));
            made =(id.clone(), s.workspaces.iter().find(|w| w.id == id).map(|w| w.name.clone()).unwrap_or_default());
        });
        made
    }

    /// An agent's add_workspace (here or from another machine): a folder, or a repository
    /// cloned first; `done` gets the answer.
    pub(super) fn workspace_add_here(&mut self, a: &Value, cx: &mut Context<Self>, done: impl FnOnce(Result<String, String>) + 'static) {
        let me = crate::connect::get().map(|c| c.status().name).unwrap_or_else(|| "this machine".into());
        let name = a["name"].as_str().map(str::to_string);
        if let Some(url) = a["git_url"].as_str().filter(|u| !u.trim().is_empty()) {
            let (url, branch, parent) = (url.to_string(), a["branch"].as_str().map(str::to_string), a["parent"].as_str().unwrap_or("~").to_string());
            cx.spawn(async move |this, cx| {
                let cloned = cx.background_executor().spawn(async move { winfer_core::folders::clone(&url, branch.as_deref(), &parent) }).await;
                done(cloned.and_then(|dest| {
                    let (_, ws) = this.update(cx, |this, cx| this.workspace_for_dir(&dest, name.as_deref(), cx)).map_err(|_| "winfer closed".to_string())?;
                    Ok(format!("Cloned into {} on {me}; it's workspace “{ws}” there.", winfer_core::folders::display(&dest)))
                }));
            })
            .detach();
            return;
        }
        let Some(path) = a["path"].as_str().filter(|p| !p.trim().is_empty()) else {
            return done(Err("Give a folder path or a git_url to clone.".into()));
        };
        let dir = winfer_core::folders::expand(path);
        if !dir.is_dir() {
            return done(Err(format!("There's no folder {path} on {me}.")));
        }
        let (_, ws) = self.workspace_for_dir(&dir, name.as_deref(), cx);
        done(Ok(format!("Workspace “{ws}” ({}) is open on {me}.", winfer_core::folders::display(&dir))));
    }

    /// Removes a workspace here (by id or name): its panes close, the folder and worktrees stay.
    pub(super) fn workspace_remove_here(&mut self, key: &str, cx: &mut Context<Self>) -> Result<String, String> {
        let me = crate::connect::get().map(|c| c.status().name).unwrap_or_else(|| "this machine".into());
        let s = self.state.read(cx);
        let Some((id, name, n)) = s.workspace_named(key).map(|w| (w.id.clone(), w.name.clone(), w.panes.iter().filter(|p| !p.archived).count())) else {
            let names = s.workspaces.iter().filter(|w| w.is_user_workspace()).map(|w| w.name.clone()).collect::<Vec<_>>().join(", ");
            return Err(format!("No workspace “{key}” on {me}. There: {names}."));
        };
        self.close_all_of(&id, cx);
        self.close_side_terminal(&id, cx);
        self.update_state(cx, |s| s.remove_workspace(&id));
        Ok(format!("Removed workspace “{name}” from {me}{}; its folder stays.", if n == 0 { String::new() } else { format!(" and closed its {n} pane{}", if n == 1 { "" } else { "s" }) }))
    }

    fn remote_tool(&mut self, call: &str, peer: &str, name: &str, tool: &str, args: Value, caller: &str, cx: &mut Context<Self>) -> ToolOutcome {
        self.remote_tool_for(call, peer, name, tool, args, caller, TOOL_TIMEOUT, cx)
    }

    /// `remote_tool`, waiting up to `wait` (clones take longer).
    #[allow(clippy::too_many_arguments)]
    fn remote_tool_for(&mut self, call: &str, peer: &str, name: &str, tool: &str, args: Value, caller: &str, wait: Duration, cx: &mut Context<Self>) -> ToolOutcome {
        let id = self.connect_request(peer, json!({"t": "tool.call", "name": tool, "args": args, "caller": caller}), None);
        self.connect.tool_calls.insert(id.clone(), call.to_string());
        let machine = name.to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, _| {
                if let Some(call) = this.connect.tool_calls.remove(&id) {
                    super::agent_api::respond(&call, false, format!("{machine} didn't answer in time."));
                }
            });
        })
        .detach();
        ToolOutcome::Later
    }

    /// Connect's agent tools, and read_pane/send_to_pane on `machine:N`; None when it isn't one.
    pub(super) fn connect_tool(&mut self, call: &str, tool: &str, a: &Value, who: &str, pane: &str, window: &mut Window, cx: &mut Context<Self>) -> Option<ToolOutcome> {
        let me = crate::connect::get().map(|c| c.status().name).unwrap_or_default();
        let caller = format!("{who} on {me}");
        match tool {
            "list_machines" => {
                let connect = crate::connect::get()?;
                let status = connect.status();
                let here = self.state.read(cx).workspaces.iter().filter(|w| w.is_user_workspace()).map(|w| w.name.clone()).collect::<Vec<_>>().join(", ");
                let mut rows = vec![format!("You're on {} (desktop, this machine; workspaces: {here}). Its files and commands are yours directly; the machines below only through these tools:", status.name)];
                rows.extend(status.peers.iter().map(|p| {
                    let kind = if p.kind == Kind::Server { "server" } else { "desktop" };
                    let state = match p.link.via { Some(v) => format!("online ({v})"), None => "offline".into() };
                    let m = self.connect.mirrors.get(&p.peer_id);
                    let agents = m.map_or(0, |m| m.panes.iter().filter(|x| !x.archived).count());
                    let workspaces = m.map(|m| m.workspaces.iter().map(|w| w.1.clone()).collect::<Vec<_>>().join(", ")).filter(|w| !w.is_empty()).map_or(String::new(), |w| format!(" · workspaces: {w}"));
                    let app = if p.kind == Kind::Server { "winferd" } else { "winfer" };
                    let server = self.updates_of(&p.peer_id).map_or(String::new(), |r| {
                        let agents: Vec<&str> = r.outdated().map(|a| a.name.as_str()).collect();
                        let update = r.winfer.latest.as_ref().map_or(String::new(), |u| format!(" (update to {u} available)"));
                        format!(" · {app} {}{update}{}", r.winfer.version, if agents.is_empty() { String::new() } else { format!(" · newer agents: {}", agents.join(", ")) })
                    });
                    format!("{} · {kind} · {state} · {agents} pane{}{workspaces}{server}", p.name, if agents == 1 { "" } else { "s" })
                }));
                if rows.len() == 1 {
                    rows.push("No paired machines (pair_machine pairs one).".into());
                }
                rows.extend(winfer_connect::linkable_line(&status.linkable));
                if !status.nearby.is_empty() {
                    rows.push(format!("Nearby, not paired: {}", status.nearby.iter().map(|n| n.name.clone()).collect::<Vec<_>>().join(", ")));
                }
                if let Some(p) = &status.pairing {
                    rows.push(format!("Pairing: {}", pairing_text(p)));
                }
                Some(ToolOutcome::Done(Ok(rows.join("\n"))))
            }
            "list_remote_panes" => {
                let (peer, name, up) = match self.machine(a["machine"].as_str().unwrap_or_default()) {
                    Ok(m) => m,
                    Err(e) => return Some(ToolOutcome::Done(Err(e))),
                };
                if up {
                    return Some(self.remote_tool(call, &peer, &name, "list_panes_all", json!({}), &caller, cx));
                }
                let m = self.connect.mirrors.get(&peer).cloned().unwrap_or_default();
                let rows: Vec<String> = self.remote_order(&peer).iter().enumerate().map(|(i, p)| {
                    let ws = m.workspaces.iter().find(|w| w.0 == p.workspace_id).map_or("", |w| w.1.as_str());
                    format!("{name}:{} · {} · {} · workspace {ws} · {}", i + 1, p.provider, super::agent_api::status_name(p.status), if p.local_only { "local only" } else { &p.title })
                }).collect();
                let spaces = m.workspaces.iter().map(|w| w.1.clone()).collect::<Vec<_>>().join(", ");
                let head = format!("{name} ({}) · workspaces: {}:", if up { "online" } else { "offline, last known" }, if spaces.is_empty() { "none" } else { &spaces });
                Some(ToolOutcome::Done(Ok(if rows.is_empty() { format!("{head}\n(no panes)") } else { format!("{head}\n{}", rows.join("\n")) })))
            }
            "spawn_remote_agent" => {
                let (peer, name, up) = match self.machine(a["machine"].as_str().unwrap_or_default()) {
                    Ok(m) => m,
                    Err(e) => return Some(ToolOutcome::Done(Err(e))),
                };
                if !up {
                    return Some(ToolOutcome::Done(Err(format!("{name} is offline."))));
                }
                let mut args = json!({"provider": a["provider"], "prompt": a["prompt"], "worktree": a["worktree"], "model": a["model"], "effort": a["effort"]});
                if let Some(ws) = a["workspace"].as_str() {
                    args["workspace"] = json!(ws);
                }
                // The conductor hears about it (it has no thread); a thread's chat gets it as a
                // sub-agent, unless it said it doesn't wait for it. Anyone else's agents are not followed.
                let parent = if pane == crate::voice::CONDUCTOR {
                    Some(None)
                } else if crate::voice::is_orchestrator(pane) || (a["wait"] != false && self.state.read(cx).pane(pane).is_some()) {
                    Some(Some(pane))
                } else {
                    None
                };
                if let Some(parent) = parent {
                    self.home.follows.spawning(call, &peer, a["provider"].as_str().unwrap_or_default(), self.connect.mirrors.get(&peer), parent);
                }
                Some(self.remote_tool(call, &peer, &name, "spawn_agent", args, &caller, cx))
            }
            "read_pane" | "send_to_pane" | "answer_agent" => {
                let (peer, number, name) = match self.remote_ref(&a["pane"])? {
                    Ok(r) => r,
                    Err(e) => return Some(ToolOutcome::Done(Err(e))),
                };
                if tool == "answer_agent" && !crate::voice::is_orchestrator(pane) {
                    return Some(ToolOutcome::Done(Err("Only winfer's orchestrators answer another agent's questions.".into())));
                }
                let mut args = a.clone();
                args["pane"] = json!(number);
                // The conductor hears back from a pane it messages: sent by its id, which stays.
                if matches!(tool, "send_to_pane" | "answer_agent")
                    && pane == crate::voice::CONDUCTOR
                    && let Some(target) = number.parse::<usize>().ok().and_then(|n| self.remote_order(&peer).into_iter().nth(n.checked_sub(1)?))
                    // Refused there, so nothing of it is followed either.
                    && !target.local_only
                {
                    if let Err(e) = self.conductor_takes_remote(&peer, &target, cx) {
                        return Some(ToolOutcome::Done(Err(e)));
                    }
                    args["pane"] = json!(target.id);
                    self.home.follows.sending(call, &peer, &target);
                }
                // An older winferd shows a WinferCode chat as a blank terminal: the chat is read off
                // its thread (`thread.get`) instead.
                if tool == "read_pane"
                    && let Some(target) = number.parse::<usize>().ok().and_then(|n| self.remote_order(&peer).into_iter().nth(n.checked_sub(1)?))
                    && !reads_chats(self.connect.mirrors.get(&peer), &target)
                {
                    let lines = a["lines"].as_f64().unwrap_or(80.0).clamp(1.0, 400.0) as usize;
                    return Some(self.read_chat_thread(ChatFor::Call(call.to_string()), &peer, &name, &target.id, lines, cx));
                }
                Some(self.remote_tool(call, &peer, &name, tool, args, &caller, cx))
            }
            "remote_pane_action" => {
                let r = self.remote_ref(&a["pane"]).unwrap_or_else(|| Err("Give the pane as \"<machine>:<number>\" (list_remote_panes).".into()));
                let (peer, pane, name) = match r {
                    Ok(r) => r,
                    Err(e) => return Some(ToolOutcome::Done(Err(e))),
                };
                if !matches!(a["action"].as_str(), Some("approve" | "decline" | "interrupt" | "archive" | "restore" | "close")) {
                    return Some(ToolOutcome::Done(Err("action is approve, decline, interrupt, archive, restore or close.".into())));
                }
                let remove = a["action"] == "close" && a["remove_worktree"] == true;
                // Checked here: an older winfer would close it and keep the worktree without a word.
                if remove && self.remote_worktree(&peer, &pane).is_none() {
                    return Some(ToolOutcome::Done(Err(format!("Not closed: it has no worktree of its own that {name} can remove from here (or {name} is offline or needs a winfer update). Close it without remove_worktree."))));
                }
                Some(self.remote_tool(call, &peer, &name, "pane_action", json!({"pane": pane, "action": a["action"], "remove_worktree": remove}), &caller, cx))
            }
            "add_workspace" => {
                let call = call.to_string();
                self.workspace_add_here(a, cx, move |r| match r {
                    Ok(t) => super::agent_api::respond(&call, true, t),
                    Err(t) => super::agent_api::respond(&call, false, t),
                });
                Some(ToolOutcome::Later)
            }
            "remove_workspace" => {
                let key = a["workspace"].as_str().unwrap_or_default();
                let s = self.state.read(cx);
                let mine = s.pane(pane).map(|p| p.workspace_id.clone());
                if mine.is_some() && s.workspace_named(key).map(|w| w.id.clone()) == mine {
                    return Some(ToolOutcome::Done(Err("That's the workspace you're running in: it can't be removed from inside it.".into())));
                }
                Some(ToolOutcome::Done(self.workspace_remove_here(key, cx)))
            }
            "new_remote_workspace" => {
                let (peer, name) = match self.online_machine(a) {
                    Ok(m) => m,
                    Err(e) => return Some(ToolOutcome::Done(Err(e))),
                };
                let args = json!({"path": a["path"], "git_url": a["git_url"], "branch": a["branch"], "parent": a["parent"], "name": a["name"]});
                Some(self.remote_tool_for(call, &peer, &name, "add_workspace", args, &caller, Duration::from_secs(600), cx))
            }
            "remove_remote_workspace" => {
                let (peer, name) = match self.online_machine(a) {
                    Ok(m) => m,
                    Err(e) => return Some(ToolOutcome::Done(Err(e))),
                };
                Some(self.remote_tool(call, &peer, &name, "remove_workspace", json!({"workspace": a["workspace"]}), &caller, cx))
            }
            "list_reviews" => {
                let only = match a["machine"].as_str().filter(|m| !m.is_empty()) {
                    Some(m) => match self.machine(m) {
                        Ok((peer, _, _)) => Some(peer),
                        Err(e) => return Some(ToolOutcome::Done(Err(e))),
                    },
                    None => None,
                };
                Some(ToolOutcome::Done(Ok(self.reviews_text(only.as_deref()))))
            }
            "review_action" => {
                let wanted = a["review"].as_str().unwrap_or_default().trim();
                let found = self.review.reviews.iter().find(|r| r.remote.as_ref().is_some_and(|(_, rid)| rid == wanted) || r.id == wanted).and_then(|r| r.remote.clone());
                let Some((peer, rid)) = found else {
                    return Some(ToolOutcome::Done(Err(format!("No review “{wanted}” on a paired server. list_reviews shows them."))));
                };
                let action = a["action"].as_str().unwrap_or_default();
                let msg = match action {
                    "merge" => json!({"t": "review.merge", "tests": a["tests"] == true}),
                    "tests" => json!({"t": "review.tests"}),
                    "send" => json!({"t": "review.send", "text": a["text"].as_str().unwrap_or_default()}),
                    "discard" => json!({"t": "review.discard"}),
                    "dismiss" => json!({"t": "review.dismiss"}),
                    other => return Some(ToolOutcome::Done(Err(format!("Unknown action “{other}”: merge, tests, send, discard or dismiss.")))),
                };
                let mut msg = msg;
                msg["reviewId"] = json!(rid);
                let name = crate::connect::peer_name(&peer).unwrap_or_else(|| "the server".into());
                let what = match action {
                    "merge" => "review-merge",
                    "tests" => "review-tests",
                    _ => "review",
                };
                Some(self.await_reply(call, &peer, &name, msg, what, cx))
            }
            "machine_usage" => {
                let (peer, name, up) = match self.machine(a["machine"].as_str().unwrap_or_default()) {
                    Ok(m) => m,
                    Err(e) => return Some(ToolOutcome::Done(Err(e))),
                };
                if !up {
                    return Some(ToolOutcome::Done(Err(format!("{name} is offline."))));
                }
                Some(self.await_reply(call, &peer, &name, json!({"t": "usage.get"}), "usage", cx))
            }
            "update_server" => {
                let (peer, name) = match self.online_server(a) {
                    Ok(m) => m,
                    Err(e) => return Some(ToolOutcome::Done(Err(e))),
                };
                Some(self.await_reply(call, &peer, &name, json!({"t": "server.update", "channel": self.updates.channel().id()}), "update", cx))
            }
            super::machine_updates::TOOL => Some(ToolOutcome::Done(self.update_machines_tool(a, cx))),
            super::git_logins::TOOL => Some(self.git_login_tool(call, a, who, window, cx)),
            super::os_install::TOOL => Some(ToolOutcome::Done(self.install_os_tool(a, pane, cx))),
            super::settings_cloud::TOOL => Some(self.cloud_tool(call, a, who, pane, window, cx)),
            winfer_connect::LINK_TOOL => Some(self.link_tool(call, a, pane, who, cx)),
            "pair_machine" => Some(ToolOutcome::Done(self.pair_tool(a))),
            "list_sign_ins" => {
                let call = call.to_string();
                let names: HashMap<String, String> = crate::connect::get().map(|c| c.peers().into_iter().map(|p| (p.peer_id, p.name)).collect()).unwrap_or_default();
                let repos = self.git_repos(cx);
                crate::backend::background(move || {
                    let links = winfer_core::accounts_sync::links();
                    let mut rows: Vec<String> = serde_json::to_value(winfer_backend::accounts::accounts_list()).unwrap_or_default().as_array().cloned().unwrap_or_default().iter().map(|e| {
                        let field = |k: &str| e[k].as_str().or_else(|| e["account"][k].as_str()).unwrap_or_default().to_string();
                        let id = field("id");
                        let pushed: Vec<String> = links.iter().filter(|l| l.local == id && !l.received).filter_map(|l| names.get(&l.peer).map(|n| if l.out_there { format!("{n} (signed out there)") } else { n.clone() })).collect();
                        let state = if e["signedIn"] == true { "signed in" } else { "signed out" };
                        let on = if pushed.is_empty() { String::new() } else { format!(" · pushed to {}", pushed.join(", ")) };
                        format!("{id} · “{}” · {state}{on}", field("label"))
                    }).collect();
                    rows.extend(super::git_logins::tool_rows(&repos, &names));
                    super::agent_api::respond(&call, true, if rows.is_empty() { "No agent accounts.".into() } else { rows.join("\n") });
                });
                Some(ToolOutcome::Later)
            }
            "push_sign_in" => {
                let (peer, name, up) = match self.machine(a["machine"].as_str().unwrap_or_default()) {
                    Ok(m) => m,
                    Err(e) => return Some(ToolOutcome::Done(Err(e))),
                };
                if !up {
                    return Some(ToolOutcome::Done(Err(format!("{name} is offline."))));
                }
                // One account, several (comma-separated or a list), or all of them.
                let accounts: Vec<String> = match &a["account"] {
                    Value::Array(v) => v.iter().filter_map(|x| x.as_str()).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
                    v => v.as_str().unwrap_or_default().split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
                };
                let all = accounts.is_empty() || accounts.iter().any(|x| x == "all");
                // Credentials leave this machine: the user says yes first, every time.
                let list = winfer_backend::accounts::accounts_list();
                let named: Vec<String> = list.iter().filter(|e| if all { e.signed_in } else { accounts.contains(&e.account.id) }).map(|e| format!("• {} ({})", e.account.label, self.state.read(cx).provider_name(&e.account.provider))).collect();
                if !all && let Some(bad) = accounts.iter().find(|x| !list.iter().any(|e| e.account.id == **x)) {
                    return Some(ToolOutcome::Done(Err(format!("No account {bad} here (list_sign_ins lists them)."))));
                }
                if named.is_empty() {
                    return Some(ToolOutcome::Done(Err("No signed-in accounts here to send.".into())));
                }
                let detail = format!("{who} wants to sign {name} in with:\n{}\n\nThese sign-ins are copied there and kept in step with this machine. Only allow this for a machine you trust.", named.join("\n"));
                let answer = window.prompt(PromptLevel::Warning, &format!("Send sign-ins to {name}?"), Some(&detail), &[PromptButton::Ok("Send".into()), PromptButton::Cancel("Don't send".into())], cx);
                let call = call.to_string();
                cx.spawn(async move |this, cx| {
                    if answer.await != Ok(0) {
                        return super::agent_api::respond(&call, false, "The user didn't allow sending the sign-ins.".into());
                    }
                    let _ = this.update(cx, |this, cx| this.push_accounts((!all).then_some(accounts), &peer, Some(call), cx));
                })
                .detach();
                Some(ToolOutcome::Later)
            }
            _ => None,
        }
    }

    /// A paired machine named in `a["machine"]`, online.
    pub(super) fn online_machine(&self, a: &Value) -> Result<(String, String), String> {
        let (peer, name, up) = self.machine(a["machine"].as_str().unwrap_or_default())?;
        if !up {
            return Err(format!("{name} is offline."));
        }
        Ok((peer, name))
    }

    fn online_server(&self, a: &Value) -> Result<(String, String), String> {
        let (peer, name, up) = self.machine(a["machine"].as_str().unwrap_or_default())?;
        if !up {
            return Err(format!("{name} is offline."));
        }
        let server = crate::connect::get().and_then(|c| c.peers().into_iter().find(|p| p.peer_id == peer)).is_some_and(|p| p.kind == Kind::Server);
        if !server {
            return Err(format!("{name} is a desktop; update_machines updates those."));
        }
        Ok((peer, name))
    }

    /// Sends `msg` to `peer` and answers the MCP call with its reply (or a timeout).
    fn await_reply(&mut self, call: &str, peer: &str, name: &str, msg: Value, what: &'static str, cx: &mut Context<Self>) -> ToolOutcome {
        let id = self.connect_request(peer, msg, None);
        self.wait_for(call, id, name, what, cx)
    }

    fn wait_for(&mut self, call: &str, id: String, name: &str, what: &'static str, cx: &mut Context<Self>) -> ToolOutcome {
        self.connect.tool_waits.insert(id.clone(), (call.to_string(), what, name.to_string()));
        // Clones and updates download: they get longer.
        let wait = if matches!(what, "workspace" | "update") { Duration::from_secs(600) } else { TOOL_TIMEOUT };
        let machine = name.to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, _| {
                if let Some((call, _, _)) = this.connect.tool_waits.remove(&id) {
                    super::agent_api::respond(&call, false, format!("{machine} didn't answer in time."));
                }
            });
        })
        .detach();
        ToolOutcome::Later
    }

    /// Reads a chat off `peer`'s thread (`thread.get`), for an older winferd that can't give
    /// its transcript; the answer comes back to `chat_read_reply` (or times out).
    fn read_chat_thread(&mut self, what: ChatFor, peer: &str, name: &str, pane: &str, lines: usize, cx: &mut Context<Self>) -> ToolOutcome {
        let limit = lines.clamp(20, 200);
        let id = self.connect_request(peer, json!({"t": "thread.get", "paneId": pane, "limit": limit}), None);
        self.connect.chat_reads.insert(id.clone(), ChatRead { what, machine: name.to_string(), lines });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOOL_TIMEOUT).await;
            let _ = this.update(cx, |this, _| this.chat_read_done(&id, Err("it didn't answer in time".into())));
        })
        .detach();
        ToolOutcome::Later
    }

    /// The final reply of a finished sub-agent's chat, read for its parent's news.
    pub(super) fn read_final_reply(&mut self, peer: &str, pane: &str, cx: &mut Context<Self>) {
        let name = crate::connect::peer_name(peer).unwrap_or_else(|| "the other machine".into());
        self.read_chat_thread(ChatFor::Result(peer.to_string(), pane.to_string()), peer, &name, pane, 50, cx);
    }

    /// A `thread` (or its failure) for a read of ours.
    fn chat_read_reply(&mut self, msg: &Value) {
        let Some(id) = msg["id"].as_str() else { return };
        if !self.connect.chat_reads.contains_key(id) {
            return;
        }
        let result = if msg["t"] == "thread" {
            Ok(msg["messages"].as_array().cloned().unwrap_or_default())
        } else if msg["ok"] == false || msg["t"] == "error" {
            Err(msg["error"].as_str().unwrap_or("it refused").to_string())
        } else {
            return;
        };
        self.chat_read_done(id, result);
    }

    fn chat_read_done(&mut self, id: &str, result: Result<Vec<Value>, String>) {
        let Some(read) = self.connect.chat_reads.remove(id) else { return };
        match read.what {
            ChatFor::Call(call) => match result {
                Ok(rows) => super::agent_api::respond(&call, true, winfer_core::code::chat_text::transcript(&rows, read.lines)),
                Err(why) => super::agent_api::respond(&call, false, format!("{} runs an older winferd that can't give a WinferCode chat's text, and its thread couldn't be read either: {}. Update it from the machine's menu, or send_to_pane and wait for its report.", read.machine, why.trim_end_matches('.'))),
            },
            ChatFor::Result(peer, pane) => self.home.follows.fetched(&peer, &pane, result.map(|rows| winfer_core::code::chat_text::final_reply(&rows))),
        }
    }

    /// A reply to a request an agent's tool call waits on.
    fn tool_reply(&mut self, msg: &Value) {
        let Some(id) = msg["id"].as_str() else { return };
        let Some((call, what, machine)) = self.connect.tool_waits.remove(id) else { return };
        let ok = msg["ok"] != false && msg["t"] != "error";
        let text = if !ok {
            msg["error"].as_str().unwrap_or("That didn't work.").to_string()
        } else {
            match what {
                "usage" => usage_text(&machine, msg),
                "workspace" => {
                    let ws = msg["workspaceId"].as_str().unwrap_or_default();
                    let name = msg["name"].as_str().map(str::to_string).or_else(|| self.connect.mirrors.values().flat_map(|m| m.workspaces.iter()).find(|w| w.0 == ws).map(|w| w.1.clone()));
                    match (name, msg["path"].as_str()) {
                        (Some(n), _) => format!("Workspace “{n}” is open on {machine}."),
                        (None, Some(p)) => format!("Cloned into {p} on {machine}; it's a workspace there now (list_remote_panes names it)."),
                        (None, None) => format!("The workspace is open on {machine} (list_remote_panes names it)."),
                    }
                }
                "update" => format!("{machine} is updating to {} and restarts; it's back in a few seconds.", msg["version"].as_str().unwrap_or("the newest release")),
                "review-merge" => format!("Queued for merging on {machine}; list_reviews shows the merge queue."),
                "review-tests" => format!("Running its tests on {machine}; list_reviews shows the result."),
                _ => "Done.".to_string(),
            }
        };
        super::agent_api::respond(&call, ok, text);
    }

    /// Open reviews on paired machines (and their merge queues), for agents.
    fn reviews_text(&self, only: Option<&str>) -> String {
        use super::review::Load;
        let mut rows = Vec::new();
        for r in &self.review.reviews {
            let Some((peer, rid)) = &r.remote else { continue };
            if only.is_some_and(|o| o != peer) {
                continue;
            }
            let machine = crate::connect::peer_name(peer).unwrap_or_default();
            let changes = r.stats.as_ref().map_or(String::new(), |s| format!(" · {} file{} +{} −{}", s.files.len(), if s.files.len() == 1 { "" } else { "s" }, s.adds, s.dels));
            let tests = match &r.tests {
                Load::Done(Some(t)) => format!(" · tests {} ({})", if t.ok { "passed" } else { "failed" }, t.command),
                Load::Loading => " · tests running".into(),
                Load::Error(e) => format!(" · tests error: {e}"),
                _ => String::new(),
            };
            let summary = match &r.summary { Load::Done(t) => format!("\n  {}", t.replace('\n', " ")), _ => String::new() };
            let conflict = if r.conflict.is_some() { " · conflicts with its base" } else { "" };
            rows.push(format!("review {rid} · {machine} · {} · {}{changes}{tests}{conflict}{summary}", r.provider, r.branch.clone().unwrap_or_else(|| "no worktree".into())));
        }
        let queue: Vec<String> = self.review.queue.iter().filter(|q| q.peer.as_deref().is_some_and(|p| only.is_none_or(|o| o == p))).map(|q| {
            let machine = q.peer.as_deref().and_then(crate::connect::peer_name).unwrap_or_default();
            format!("{} → {} on {machine}: {:?}{}", q.branch, q.base, q.state, q.detail.as_ref().map_or(String::new(), |d| format!(" ({d})")))
        }).collect();
        if rows.is_empty() {
            rows.push("No open reviews on paired servers.".into());
        }
        if !queue.is_empty() {
            rows.push(format!("Merge queue:\n{}", queue.join("\n")));
        }
        rows.join("\n")
    }

    /// `pair_machine`.
    fn pair_tool(&mut self, a: &Value) -> Result<String, String> {
        let connect = crate::connect::get().ok_or("Winfer Connect isn't running.")?;
        if !connect.status().enabled {
            return Err("Winfer Connect is off (Settings → WinferConnect).".into());
        }
        match a["mode"].as_str().unwrap_or_default() {
            "link" => {
                // The agent hands the link on itself: its key proves the other side, so no code to compare.
                let link = connect.pair_create_link_with(true);
                let named = |cmd: String| match a["name"].as_str().filter(|n| !n.trim().is_empty()) {
                    Some(n) => cmd.replace("--pair", &format!("--name '{}' --pair", n.replace('\'', ""))).replace("WINFERD_NAME=\"$(hostname)\"", &format!("WINFERD_NAME='{}'", n.replace('\'', ""))),
                    None => cmd,
                };
                Ok(format!(
                    "Pair link (one-time, 10 minutes):\n{link}\n\nTo add a server, run on it either\n  {}\nor with Docker\n  {}\nAnother winfer desktop joins with pair_machine mode \"join\" or Settings → WinferConnect. list_machines shows it once paired.",
                    named(super::settings_connect::server_command(&link, false)),
                    named(super::settings_connect::server_command(&link, true)),
                ))
            }
            "join" => {
                let link = a["link"].as_str().unwrap_or_default();
                connect.pair_join_link(link, true)?;
                Ok("Joining; list_machines shows the machine once paired (a few seconds).".into())
            }
            "nearby" => {
                let wanted = a["machine"].as_str().unwrap_or_default();
                let nearby = connect.status().nearby;
                let n = nearby.iter().find(|n| n.name.eq_ignore_ascii_case(wanted.trim()) || n.id == wanted).ok_or_else(|| format!("No unpaired machine called “{wanted}” on this network. Nearby: {}.", if nearby.is_empty() { "none".into() } else { nearby.iter().map(|n| n.name.clone()).collect::<Vec<_>>().join(", ") }))?;
                connect.pair_nearby(&n.id)?;
                Ok(format!("Asked {} to pair. Both screens now show a code: the user compares and confirms them in Settings → WinferConnect (agents can't confirm a nearby pairing).", n.name))
            }
            "address" => {
                connect.pair_address(a["address"].as_str().unwrap_or_default())?;
                Ok("Asked it to pair. Both screens show a code that the user compares and confirms in Settings → WinferConnect.".into())
            }
            other => Err(format!("Unknown mode “{other}”: link, join, nearby or address.")),
        }
    }

    /// A paired machine's agent calls a tool here (full trust: as if it were one of ours).
    fn on_tool_call(&mut self, peer: &str, msg: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let id = msg["id"].clone();
        let tool = msg["name"].as_str().unwrap_or_default().to_string();
        let mut a = msg["args"].clone();
        let caller = msg["caller"].as_str().unwrap_or("An agent on another machine").to_string();
        let answer = |ok: bool, text: String| crate::connect::send(peer, json!({"t": "tool.result", "id": id, "ok": ok, "text": text}));
        // A pane by number: this machine's order (all workspaces), as list_panes_all shows it.
        let n = a["pane"].as_u64().or_else(|| a["pane"].as_str().and_then(|t| t.trim().parse().ok()));
        if let Some(n) = n {
            let s = self.state.read(cx);
            let found = s.workspaces.iter().flat_map(super::mobile::ordered).filter(|p| !p.archived).nth((n as usize).wrapping_sub(1)).map(|p| p.id.clone());
            match found {
                Some(pane) => a["pane"] = json!(pane),
                None => return answer(false, format!("No pane {n} here. list_remote_panes shows them.")),
            }
        }
        // Another machine's agents may run on any model: local-only panes stay closed to them.
        if let Some(target) = a["pane"].as_str().and_then(|p| self.state.read(cx).pane(p))
            && let Err(why) = crate::local_tier::pane_visible(&tool, false, target.local_only)
        {
            return answer(false, why);
        }
        if tool == "list_panes_all" {
            let s = self.state.read(cx);
            let me = crate::connect::get().map(|c| c.status().name).unwrap_or_default();
            let spaces = s.workspaces.iter().filter(|w| w.is_user_workspace()).map(|w| w.name.clone()).collect::<Vec<_>>().join(", ");
            let rows: Vec<String> = s.workspaces.iter().flat_map(|w| super::mobile::ordered(w).into_iter().filter(|p| !p.archived).map(move |p| (w, p))).enumerate()
                .map(|(i, (w, p))| format!("{me}:{} · {} · {} · workspace {} · {}", i + 1, p.provider, super::agent_api::status_name(p.status), w.name, s.cloud_label(p)))
                .collect();
            return answer(true, format!("{me} (online) · workspaces: {spaces}:\n{}", if rows.is_empty() { "(no panes)".into() } else { rows.join("\n") }));
        }
        if tool == "add_workspace" {
            let (peer, id) = (peer.to_string(), id.clone());
            self.workspace_add_here(&a, cx, move |r| {
                let (ok, text) = match r {
                    Ok(t) => (true, t),
                    Err(t) => (false, t),
                };
                crate::connect::send(&peer, json!({"t": "tool.result", "id": id, "ok": ok, "text": text}));
            });
            return;
        }
        if tool == "remove_workspace" {
            return match self.workspace_remove_here(a["workspace"].as_str().unwrap_or_default(), cx) {
                Ok(t) => answer(true, t),
                Err(t) => answer(false, t),
            };
        }
        if tool == "pane_action" && a["action"] == "close" && a["remove_worktree"] == true {
            let Some(pane) = self.state.read(cx).pane(a["pane"].as_str().unwrap_or_default()).filter(|p| p.worktree.is_some()).cloned() else {
                return answer(false, "Not closed: that pane has no worktree of its own. Close it without remove_worktree.".into());
            };
            let (peer, id, removed) = (peer.to_string(), id.clone(), self.run_discard(pane, cx));
            cx.spawn(async move |_, _| {
                let (ok, text) = match removed.await {
                    Ok(t) => (true, t),
                    Err(t) => (false, t),
                };
                crate::connect::send(&peer, json!({"t": "tool.result", "id": id, "ok": ok, "text": text}));
            })
            .detach();
            return;
        }
        if tool == "pane_action" {
            if a["action"] == "approve" && self.order_waits(a["pane"].as_str().unwrap_or_default(), cx).is_some() {
                return answer(false, "Not approved: it wants to order or set up a server, which only the user can agree to.".into());
            }
            let (kind, restore) = match a["action"].as_str().unwrap_or_default() {
                "approve" => ("approve", None),
                "decline" => ("decline", None),
                "interrupt" => ("interrupt", None),
                "archive" => ("pane.archive", Some(false)),
                "restore" => ("pane.archive", Some(true)),
                "close" => ("pane.close", None),
                other => return answer(false, format!("Unknown action “{other}”.")),
            };
            let mut msg = json!({"t": kind, "paneId": a["pane"], "id": format!("tool-{}", id.as_str().unwrap_or_default())});
            if let Some(restore) = restore {
                msg["restore"] = json!(restore);
            }
            let request = json!({"device": crate::connect::device(peer), "msg": msg});
            self.on_mobile_request(&request, window, cx);
            return answer(true, "Done.".into());
        }
        if tool == "answer_agent" {
            return match self.answer_pane(a["pane"].as_str().unwrap_or_default(), &a["answers"], &caller, window, cx) {
                Ok(t) => answer(true, t),
                Err(t) => answer(false, t),
            };
        }
        let s = self.state.read(cx);
        // The workspace: the target pane's, the one named, or the first.
        let ws = match (&tool[..], a["pane"].as_str()) {
            (_, Some(pane)) => s.workspaces.iter().find(|w| w.panes.iter().any(|p| p.id == pane)),
            ("spawn_agent", None) => spawn_workspace(s, a["workspace"].as_str()),
            _ => s.workspaces.iter().find(|w| w.id == s.active_workspace_id).or(s.workspaces.first()),
        }
        .cloned();
        let result = match ws {
            None if tool == "spawn_agent" => Err(no_spawn_workspace(s, a["workspace"].as_str())),
            None => Err("No such pane or workspace on this machine.".to_string()),
            Some(_) if !matches!(&tool[..], "read_pane" | "send_to_pane" | "spawn_agent") => Err(format!("{tool} can't be called from another machine.")),
            Some(ws) => {
                let me = crate::model::Pane { id: format!("remote:{peer}"), provider: "winfer".into(), cwd: ws.root_dir.clone(), workspace_id: ws.id.clone(), ..Default::default() };
                let all = |s: &crate::model::AppState| s.workspaces.iter().flat_map(super::mobile::ordered).filter(|p| !p.archived).map(|p| p.id.clone()).collect::<Vec<_>>();
                let before = all(self.state.read(cx));
                let view = KeptView::of(self.state.read(cx), &ws.id);
                let result = self.run_remote_sync_tool(&tool, &ws, &me, &a, &caller, cx);
                if tool == "spawn_agent" && result.is_ok() {
                    // Another machine asked: the user here stays where they were.
                    let hidden = view.hides_new_panes();
                    self.update_state(cx, |s| view.restore(s));
                    // Nothing draws it then, which would start it.
                    if hidden && let Some(new) = all(self.state.read(cx)).into_iter().find(|id| !before.contains(id)) {
                        self.start_detached(&new, cx);
                    }
                }
                // Its address in this machine's order, as the caller writes it (machine:N).
                if tool == "spawn_agent" && result.is_ok() {
                    let me_name = crate::connect::get().map(|c| c.status().name).unwrap_or_default();
                    let after = all(self.state.read(cx));
                    match after.iter().position(|id| !before.contains(id)) {
                        Some(i) => Ok(format!("Started {} as {me_name}:{}", a["provider"].as_str().unwrap_or("the agent"), i + 1)),
                        None => Ok(format!("Started it (on {me_name}; see list_remote_panes for its address)")),
                    }
                } else {
                    result
                }
            }
        };
        let (ok, text) = match result {
            Ok(t) => (true, t),
            Err(t) => (false, t),
        };
        crate::connect::send(peer, json!({"t": "tool.result", "id": id, "ok": ok, "text": text}));
    }

    /// Called with the user's input here: peers hold back their notifications while we're active.
    pub(super) fn connect_note_activity(&mut self) {
        if self.connect.last_presence.is_some_and(|t| t.elapsed() < Duration::from_secs(20)) {
            return;
        }
        self.connect.last_presence = Some(Instant::now());
        if let Some(connect) = crate::connect::get() {
            for p in connect.peers() {
                connect.send(&p.peer_id, json!({"t": "connect.presence", "active": true}));
            }
        }
    }

    /// Every second: refresh mirrors now and then (pushes keep them current in between).
    pub(super) fn tick_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Linked sign-ins that refreshed here go to the other machine (every 30 s, off this thread).
        if self.connect.ticks % 30 == 7 && !winfer_core::accounts_sync::links().is_empty() {
            crate::backend::background(|| {
                winfer_core::accounts_sync::tick(|peer, msg| {
                    let up = crate::connect::get().is_some_and(|c| c.is_up(peer));
                    if up {
                        crate::connect::send(peer, msg);
                    }
                    up
                })
            });
        }
        self.tick_git_logins(self.connect.ticks, cx);
        #[cfg(debug_assertions)]
        self.dev_link_answer(cx);
        // Development aid: open "New workspace on ‹server›" (`WINFER_NATIVE_CONNECT_FOLDER=1`, or a
        // git URL to clone it into the home folder).
        #[cfg(debug_assertions)]
        if let Ok(what) = std::env::var("WINFER_NATIVE_CONNECT_FOLDER")
            && !self.connect.dev_folder
            && let Some(server) = crate::connect::get().and_then(|c| c.status().peers.into_iter().find(|p| p.kind == Kind::Server && p.link.via.is_some()))
            && self.connect.mirrors.get(&server.peer_id).is_some_and(|m| m.loaded)
        {
            self.connect.dev_folder = true;
            // From the New thread dialog when that's open (`WINFER_NATIVE_LAYER=new-thread`).
            let opened_for = if self.sidebar.new_thread.is_some() { super::connect_folder::FolderFor::NewThread } else { super::connect_folder::FolderFor::Workspace };
            self.open_remote_folder(&server.peer_id, opened_for, window, cx);
            if what.contains("://") || what.starts_with("git@") {
                self.folder_clone_dev(&what, window, cx);
            }
        }
        // Development aid: open a folder on the first server as a workspace and start an agent there
        // in a worktree (`WINFER_NATIVE_CONNECT_SPAWN=path|provider[@model]|prompt`).
        #[cfg(debug_assertions)]
        if let Ok(what) = std::env::var("WINFER_NATIVE_CONNECT_SPAWN")
            && self.connect.dev_spawn.is_none()
            && let Some(server) = crate::connect::get().and_then(|c| c.status().peers.into_iter().find(|p| (p.kind == Kind::Server || std::env::var_os("WINFER_NATIVE_CLOUD_ANSWER").is_some()) && p.link.via.is_some()))
            && self.connect.mirrors.get(&server.peer_id).is_some_and(|m| m.loaded && !m.providers.is_empty())
        {
            let path = what.split('|').next().unwrap_or("~").to_string();
            self.connect.dev_spawn = Some(self.connect_request(&server.peer_id, json!({"t": "workspace.new", "path": path}), Some("Dev spawn: workspace".into())));
        }
        // Development aid: the first server's browser, as its menu's "Show its browser" does
        // (`WINFER_NATIVE_CONNECT_BROWSER=1`).
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_CONNECT_BROWSER").is_some()
            && !self.connect.dev_browser
            && let Some((peer, ws)) = self.connect.mirrors.iter().find_map(|(p, m)| m.loaded.then(|| (p.clone(), m.workspaces.first().map(|w| w.0.clone()))))
        {
            self.connect.dev_browser = true;
            if self.browser.update(cx, |b, cx| b.show_server(&peer, ws.as_deref(), cx)) {
                self.reveal_browser(cx);
            }
        }
        // Development aid: unpair the first server's first phone, as its Unpair button does
        // (`WINFER_NATIVE_CONNECT_UNPAIR=1`).
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_CONNECT_UNPAIR").is_some()
            && !self.connect.dev_unpaired
            && let Some((peer, device)) = self.connect.mirrors.iter().find_map(|(p, m)| Some((p.clone(), m.server.as_ref()?.phones.first()?.0.clone())))
        {
            self.connect.dev_unpaired = true;
            self.connect_request(&peer, json!({"t": "mobile.revoke", "deviceId": device}), Some("Dev unpair".into()));
        }
        // Development aid: History with the first server's merges (`WINFER_NATIVE_CONNECT_HISTORY=1`).
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_CONNECT_HISTORY").is_some()
            && !self.connect.dev_history
            && let Some(server) = crate::connect::get().and_then(|c| c.status().peers.into_iter().find(|p| p.kind == Kind::Server && p.link.via.is_some()))
            && self.connect.mirrors.get(&server.peer_id).is_some_and(|m| m.loaded)
        {
            self.connect.dev_history = true;
            self.update_state(cx, |s| s.overlay = crate::model::Overlay::History);
            self.connect.dev_history_of = Some(server.peer_id.clone());
        }
        // Development aid: History showing that server's merges, once History is open.
        #[cfg(debug_assertions)]
        if let Some(peer) = self.connect.dev_history_of.clone()
            && self.dev_show_history_of(&peer, cx)
        {
            self.connect.dev_history_of = None;
        }
        // Development aid: open Review once a server's review arrives; with `merge` queue it there
        // with tests, `changes` shows its diff, `history` that server's History
        // (`WINFER_NATIVE_CONNECT_REVIEW=open|merge|changes|history`).
        #[cfg(debug_assertions)]
        if let Ok(what) = std::env::var("WINFER_NATIVE_CONNECT_REVIEW")
            && !self.connect.dev_review
            && let Some(first) = self.review.reviews.iter().find(|r| r.remote.is_some() && matches!(r.summary, super::review::Load::Done(_) | super::review::Load::Off | super::review::Load::Error(_))).map(|r| r.id.clone())
        {
            self.connect.dev_review = true;
            self.review.selected = Some(first.clone());
            self.update_state(cx, |s| s.overlay = crate::model::Overlay::Review);
            if what == "merge" {
                self.review.queue_tests = true;
                self.dev_enqueue(first, cx);
            } else if what == "changes" {
                let id = format!("review:{first}");
                self.update_state(cx, |s| {
                    s.overlay = crate::model::Overlay::None;
                    s.diff_pane_id = Some(id);
                });
            } else if what == "history" {
                let peer = first.split('|').next().unwrap_or_default().to_string();
                self.update_state(cx, |s| s.overlay = crate::model::Overlay::History);
                self.connect.dev_history_of = Some(peer);
            }
        }
        // Development aid: Settings → Usage showing the first server's (`WINFER_NATIVE_CONNECT_USAGE=limits|spend`).
        #[cfg(debug_assertions)]
        if let Ok(tab) = std::env::var("WINFER_NATIVE_CONNECT_USAGE")
            && !self.connect.dev_usage
            && let Some(server) = crate::connect::get().and_then(|c| c.status().peers.into_iter().find(|p| p.kind == Kind::Server && p.link.via.is_some()))
            && self.connect.mirrors.get(&server.peer_id).is_some_and(|m| m.loaded)
        {
            self.connect.dev_usage = true;
            self.execute(Command::Settings(Some("usage".into())), window, cx);
            if let Some(s) = self.settings.as_mut() {
                s.page_tabs.insert("usage", if tab == "spend" { "spend" } else { "limits" });
            }
            self.dev_usage_tab(if tab == "spend" { "spend" } else { "limits" }, cx);
            self.show_usage_of(Some(server.peer_id.clone()), cx);
        }
        // Development aid: Settings → Mobile with a pairing from the first server (`WINFER_NATIVE_CONNECT_PHONE=1`).
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_CONNECT_PHONE").is_some()
            && !self.connect.dev_phone
            && let Some(server) = crate::connect::get().and_then(|c| c.status().peers.into_iter().find(|p| p.kind == Kind::Server && p.link.via.is_some()))
            && self.connect.mirrors.get(&server.peer_id).is_some_and(|m| m.loaded)
        {
            self.connect.dev_phone = true;
            self.execute(Command::Settings(Some("mobile".into())), window, cx);
            self.dev_pair_phone_with(&server.peer_id, cx);
        }
        // Development aid: push this account's sign-in to the first server that's up
        // (`WINFER_NATIVE_CONNECT_PUSH=codex:default`).
        #[cfg(debug_assertions)]
        if let Ok(account) = std::env::var("WINFER_NATIVE_CONNECT_PUSH")
            && !self.connect.dev_pushed
            && let Some(server) = crate::connect::get().and_then(|c| c.status().peers.into_iter().find(|p| p.kind == Kind::Server && p.link.via.is_some()))
        {
            self.connect.dev_pushed = true;
            self.push_account(&account, &server.peer_id, cx);
        }
        // Development aid: open a server workspace's menu (`WINFER_NATIVE_CONNECT_MENU=<name>`), or
        // remove it without asking (`WINFER_NATIVE_CONNECT_REMOVE=<name>`).
        #[cfg(debug_assertions)]
        if !self.connect.dev_menu {
            for (var, remove) in [("WINFER_NATIVE_CONNECT_MENU", false), ("WINFER_NATIVE_CONNECT_REMOVE", true)] {
                let Ok(want) = std::env::var(var) else { continue };
                let found = self.connect.mirrors.iter().filter(|(_, m)| m.loaded).find_map(|(peer, m)| m.workspaces.iter().find(|w| w.1 == want).map(|w| (peer.clone(), w.0.clone())));
                if let Some((peer, ws)) = found {
                    self.connect.dev_menu = true;
                    if remove {
                        self.do_remove_remote_workspace(&peer, &ws, cx);
                    } else {
                        let items = self.remote_workspace_menu(&peer, &ws);
                        self.open_menu(point(px(150.0), px(380.0)), Some(want.into()), items, cx);
                    }
                }
            }
        }
        // Development aid: watch the first remote agent's screen, as its header's button does
        // (`WINFER_NATIVE_CONNECT_SCREEN=1`).
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_CONNECT_SCREEN").is_some() && !self.connect.dev_screen {
            let first = self.connect.mirrors.iter().find_map(|(peer, m)| m.panes.iter().find(|p| p.screen).map(|p| (peer.clone(), p.id.clone())));
            if let Some((peer, pane)) = first {
                self.connect.dev_screen = true;
                self.watch_screen(peer, pane, window, cx);
            }
        }
        // Development aid: open the first remote pane as a tile once it's known ("1", or its
        // provider, id or title).
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_CONNECT_OPEN").is_some() && !self.connect.dev_opened {
            let want = std::env::var("WINFER_NATIVE_CONNECT_OPEN").unwrap_or_default();
            let first = self.connect.mirrors.iter().find_map(|(peer, m)| m.panes.iter().find(|p| want == "1" || p.provider == want || p.id == want || p.title == want || (want == "spawned" && self.connect.dev_spawned.as_ref() == Some(&p.id))).map(|p| (peer.clone(), p.id.clone())));
            if let Some((peer, pane)) = first {
                self.connect.dev_opened = true;
                self.open_remote_pane(&peer, &pane, window, cx);
                // …shown in the overview (`WINFER_NATIVE_CONNECT_OVERVIEW`)
                if std::env::var_os("WINFER_NATIVE_CONNECT_OVERVIEW").is_some() {
                    self.update_state(cx, |s| s.view = Some(crate::model::View::Overview));
                }
                // …and type into it (`WINFER_NATIVE_CONNECT_TYPE`, `\n` for Enter).
                if let Ok(text) = std::env::var("WINFER_NATIVE_CONNECT_TYPE") {
                    cx.spawn(async move |_, cx| {
                        cx.background_executor().timer(Duration::from_secs(3)).await;
                        let local = crate::connect_term::locals_of(&peer, &pane).into_iter().next();
                        if let Some(session) = local.and_then(|l| SESSIONS.get(&l)) {
                            session.send(&text.replace("\\n", "\r"));
                        }
                    })
                    .detach();
                }
            }
        }
        // Development aid: approve what a remote tile asks, as its sidebar button does, once it has
        // asked for a few seconds (`WINFER_NATIVE_CONNECT_APPROVE=1`).
        #[cfg(debug_assertions)]
        if std::env::var_os("WINFER_NATIVE_CONNECT_APPROVE").is_some() {
            let asking = self.state.read(cx).all_panes().find(|p| p.remote.is_some() && p.status == AgentStatus::NeedsInput).map(|p| p.id.clone());
            match asking {
                Some(id) if self.connect.dev_asked.as_ref().is_some_and(|(p, at)| *p == id && at.elapsed() > Duration::from_secs(4)) => {
                    self.connect.dev_asked = None;
                    self.execute(Command::Approve(PaneRef::Id(id)), window, cx);
                }
                Some(id) if self.connect.dev_asked.as_ref().is_none_or(|(p, _)| *p != id) => self.connect.dev_asked = Some((id, Instant::now())),
                _ => {}
            }
        }
        if !self.connect.synced && self.state.read(cx).hydrated {
            self.connect.synced = true;
            self.connect_resync(cx);
        }
        self.connect.ticks += 1;
        if !self.connect.ticks.is_multiple_of(60) {
            return;
        }
        let Some(connect) = crate::connect::get() else { return };
        for p in connect.peers() {
            if connect.is_up(&p.peer_id) {
                self.connect_request(&p.peer_id, json!({"t": "panes.get"}), None);
            }
        }
        let _ = cx;
    }

    /// The paired machines, for the thread filter: each with whether its link is up.
    pub(super) fn machine_statuses(&self) -> Vec<super::threads::MachineStatus> {
        let Some(connect) = crate::connect::get() else { return Vec::new() };
        connect.status().peers.iter().map(|p| super::threads::MachineStatus { name: p.name.clone(), up: p.link.via.is_some() }).collect()
    }

    /// A paired machine by its name: its peer id, whether it's up and how it's linked, in words.
    pub(super) fn machine_named(&self, name: &str) -> Option<(String, bool, String)> {
        let connect = crate::connect::get()?;
        let status = connect.status();
        let peer = status.peers.iter().find(|p| p.name == name)?;
        let (label, up) = super::settings_connect::link_label(peer, now_ms());
        Some((peer.peer_id.clone(), up, label))
    }

    /// While the sidebar shows one machine's threads: the machine, its link and how it's doing,
    /// with its card on hover and its menu (new session, workspace, browser, files, update) on click.
    pub(super) fn render_machine_strip(&mut self, filter: Option<&str>, c: Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        use super::machines as mx;
        let name = filter?.strip_prefix("machine:")?.to_string();
        let m = self.machine_view_named(&name)?;
        self.watch_machines(cx);
        let peer = m.peer.clone();
        let ready = m.up() && self.connect.mirrors.get(&peer).is_some_and(|mi| mi.loaded);
        let card = self.machine_card_view(&m, c, cx);
        let mini = |label: &'static str, pct: f32| div().flex_1().min_w_0().flex().flex_col().gap(px(3.0))
            .child(div().flex().justify_between().text_size(px(10.0)).text_color(c.subtle).child(label).child(div().text_color(c.muted).child(format!("{pct:.0}%"))))
            .child(mx::meter(c, pct, mx::level_color(pct, c), 3.0));
        let stats = m.stats().filter(|_| m.up()).cloned();
        Some(
            div().id("machine-strip").flex().flex_col().gap(px(7.0)).mx_1().mb_1().px_2().py(px(7.0)).rounded(R_MD).border_1().border_color(c.edge).bg(super::sidebar::card_bg(c))
                .text_size(T_SM).text_color(if m.up() { c.fg } else { c.muted })
                .cursor_pointer().hover(move |d| d.bg(c.hover))
                .hoverable_tooltip(move |_, cx| card.open(cx))
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    let items = super::menu::with_icons(this.machine_menu(&peer, None));
                    if ready && !items.is_empty() {
                        this.open_menu(e.position(), None, items, cx);
                    } else {
                        this.open_machine(&peer, window, cx);
                    }
                }))
                .child(div().flex().items_center().gap_2()
                    .child(mx::tile(c, &m, 22.0))
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(name.clone()))
                    .child(div().flex_shrink_0().text_size(px(10.5)).text_color(c.subtle).child(m.link_short()))
                    .when(ready, |d| d.child(Icon::new(IconName::Ellipsis).size(px(13.0)).text_color(c.subtle))))
                .when_some(stats, |d, s| d.child(div().flex().gap(px(10.0)).px(px(1.0))
                    .children(s.cpu_pct().map(|p| mini("CPU", p)))
                    .children(s.mem_pct().map(|p| mini("Mem", p)))
                    .children(s.disk_pct().map(|p| mini("Disk", p)))))
                .into_any_element(),
        )
    }

    /// What right-clicking a paired machine (or its workspace in the sidebar) offers: that
    /// workspace's sessions, browser and files, then the machine's own.
    pub(super) fn machine_menu(&self, peer: &str, workspace: Option<&str>) -> Vec<MenuItem> {
        match workspace {
            Some(ws) => {
                let mut items = self.remote_workspace_menu(peer, ws);
                items.push(MenuItem::Separator);
                let p = peer.to_string();
                items.push(MenuItem::run("New workspace (folder or git clone)…", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.open_remote_folder(&p, super::connect_folder::FolderFor::Workspace, window, cx)));
                items
            }
            None => self.remote_machine_menu(peer),
        }
    }

    /// A machine's menu (right-click on it): with one workspace, that workspace's menu; then its
    /// browser and a new workspace.
    fn remote_machine_menu(&self, peer: &str) -> Vec<MenuItem> {
        let Some(mirror) = self.connect.mirrors.get(peer) else { return Vec::new() };
        let mut items = Vec::new();
        let first = mirror.workspaces.iter().find(|w| w.0 != crate::model::NO_PROJECT_WORKSPACE_ID).map(|w| w.0.clone());
        items.push(MenuItem::run("New thread there…", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.open_new_thread(first.clone(), window, cx)));
        items.push(MenuItem::Separator);
        if let [(ws, _)] = mirror.workspaces.as_slice() {
            items = self.remote_workspace_menu(peer, ws);
            items.push(MenuItem::Separator);
        } else {
            let (p, first) = (peer.to_string(), mirror.workspaces.first().map(|w| w.0.clone()));
            items.push(MenuItem::run("Show its browser", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.show_remote_browser(&p, first.as_deref(), cx)));
            let p = peer.to_string();
            items.push(MenuItem::run("Browse files…", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.browse_remote_files(&p, None, window, cx)));
        }
        let p = peer.to_string();
        items.push(MenuItem::run("New workspace (folder or git clone)…", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.open_remote_folder(&p, super::connect_folder::FolderFor::Workspace, window, cx)));
        // Something newer for it: update it from here.
        if let Some(item) = self.update_menu_item(peer) {
            items.push(MenuItem::Separator);
            items.push(item);
        }
        items.push(MenuItem::Separator);
        let notify = crate::connect::get().and_then(|c| c.status().peers.into_iter().find(|p| p.peer_id == peer)).is_some_and(|p| p.notify);
        let p = peer.to_string();
        items.push(MenuItem::run("Notifications", move |_: &mut Root, _: &mut Window, cx: &mut Context<Root>| {
            if let Some(connect) = crate::connect::get() {
                connect.set_notify(&p, !notify);
            }
            cx.notify();
        }).checked(notify));
        let p = peer.to_string();
        items.push(MenuItem::run("Machine details…", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.open_machine(&p, window, cx)));
        items
    }

    /// A workspace's menu on a paired machine (right-click on it): a session with each agent
    /// installed there, a plain terminal, its browser, files, and removing it.
    fn remote_workspace_menu(&self, peer: &str, ws: &str) -> Vec<MenuItem> {
        let Some(mirror) = self.connect.mirrors.get(peer) else { return Vec::new() };
        let mut items = Vec::new();
        for (id, name) in &mirror.providers {
            let (peer, ws, provider) = (peer.to_string(), ws.to_string(), id.clone());
            let label = if mirror.default_provider.as_deref() == Some(id.as_str()) { format!("{name} (default)") } else { name.clone() };
            items.push(MenuItem::run(label, move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.remote_new_pane(&peer, Some(ws.clone()), Some(provider.clone()), cx)));
        }
        items.push(MenuItem::Separator);
        let (p, w) = (peer.to_string(), ws.to_string());
        items.push(MenuItem::run("Open terminal", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.remote_new_pane(&p, Some(w.clone()), Some("shell".into()), cx)));
        let (p, w) = (peer.to_string(), ws.to_string());
        items.push(MenuItem::run("Show its browser", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.show_remote_browser(&p, Some(&w), cx)));
        let (p, w) = (peer.to_string(), ws.to_string());
        items.push(MenuItem::run("Browse files…", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.browse_remote_files(&p, Some(&w), window, cx)));
        let (p, w) = (peer.to_string(), ws.to_string());
        items.push(MenuItem::run("Remove workspace…", move |this: &mut Root, window: &mut Window, cx: &mut Context<Root>| this.remove_remote_workspace(&p, &w, window, cx)).danger());
        items
    }

    pub(super) fn browse_remote_files(&mut self, peer: &str, ws: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let start = ws.and_then(|id| self.connect.mirrors.get(peer)?.workspace_roots.get(id).cloned());
        self.reveal_panel(crate::model::SidePanel::Viewer, cx);
        let peer = peer.to_string();
        self.viewer.update(cx, |v, cx| v.browse_remote(Some(peer), start, window, cx));
    }

    pub(super) fn show_remote_browser(&mut self, peer: &str, ws: Option<&str>, cx: &mut Context<Self>) {
        let shown = self.browser.update(cx, |b, cx| b.show_server(peer, ws, cx));
        if shown {
            self.reveal_browser(cx);
        } else {
            self.toast("That machine has no workspace yet.", cx);
        }
    }

    /// Asks, then removes a workspace on a paired machine (`workspace.remove`): its sessions
    /// there close; the folder stays.
    fn remove_remote_workspace(&mut self, peer: &str, ws: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mirror) = self.connect.mirrors.get(peer) else { return };
        let name = mirror.workspaces.iter().find(|w| w.0 == ws).map_or_else(String::new, |w| w.1.clone());
        let machine = crate::connect::peer_name(peer).unwrap_or_else(|| "that machine".into());
        let panes = match mirror.panes.iter().filter(|p| p.workspace_id == ws && !p.archived).count() {
            0 => String::new(),
            1 => " Its 1 session there will be closed.".to_string(),
            n => format!(" Its {n} sessions there will be closed."),
        };
        let detail = format!("Remove workspace “{name}” from {machine}?{panes} Files and worktrees stay on disk.");
        let (peer, ws) = (peer.to_string(), ws.to_string());
        self.confirm("Remove workspace", detail, "Remove", window, cx, move |this, cx| this.do_remove_remote_workspace(&peer, &ws, cx));
    }

    fn do_remove_remote_workspace(&mut self, peer: &str, ws: &str, cx: &mut Context<Self>) {
        let Some(mirror) = self.connect.mirrors.get(peer) else { return };
        let name = mirror.workspaces.iter().find(|w| w.0 == ws).map_or_else(String::new, |w| w.1.clone());
        let machine = crate::connect::peer_name(peer).unwrap_or_else(|| "that machine".into());
        let (peer, ws) = (peer.to_string(), ws.to_string());
        {
            let this = self;
            let id = this.connect_request(&peer, json!({"t": "workspace.remove", "workspaceId": ws}), Some(format!("Couldn't remove “{name}” from {machine}")));
            this.connect.removing.insert(id.clone(), format!("Removed “{name}” from {machine}"));
            // An older winfer there doesn't know the request and never answers.
            let (failed, id) = (format!("{machine} didn't answer: it may need a winfer update to remove workspaces."), id);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(15)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.connect.removing.remove(&id).is_some() {
                        this.connect.pending.remove(&id);
                        this.toast(failed, cx);
                    }
                });
            })
            .detach();
            // Its tiles here go with it.
            let local = this.state.read(cx).workspaces.iter().find(|w| w.remote.as_ref().is_some_and(|r| r.peer == peer && r.workspace == ws)).map(|w| w.id.clone());
            if let Some(local) = local {
                this.close_all_of(&local, cx);
                this.update_state(cx, |s| s.remove_workspace(&local));
            }
        }
    }

}

/// What `sync_remote_threads` changes (legacy helper kept for tests).
/// A `review.diff` another machine asks for (an id, no `diff` yet), not an answer to one of ours.
fn is_diff_request(msg: &Value) -> bool {
    msg["t"] == "review.diff" && msg.get("diff").is_none() && !msg["id"].is_null()
}

#[cfg(test)]
#[derive(Debug, Default, PartialEq, Eq)]
struct ThreadPlan {
    /// Stubs (local ids) of sessions that are gone.
    close: Vec<String>,
    archive: Vec<String>,
    restore: Vec<String>,
    /// Sessions (ids there) without a thread yet.
    create: Vec<String>,
}

/// `stubs`: (local id, pane there, archived here). `up`: only a machine that answers can say a
/// session is gone. `dismissed`: sessions whose thread was closed here.
#[cfg(test)]
fn plan_remote_threads(stubs: &[(String, String, bool)], panes: &[RemotePane], up: bool, dismissed: &HashSet<String>) -> ThreadPlan {
    let mut plan = ThreadPlan::default();
    for (local, remote, archived) in stubs {
        match panes.iter().find(|p| p.id == *remote) {
            None if up => plan.close.push(local.clone()),
            Some(p) if p.archived && !archived => plan.archive.push(local.clone()),
            Some(p) if !p.archived && *archived => plan.restore.push(local.clone()),
            _ => {}
        }
    }
    plan.create = panes.iter().filter(|p| !p.archived && !dismissed.contains(&p.id) && !stubs.iter().any(|(_, r, _)| *r == p.id)).map(|p| p.id.clone()).collect();
    plan
}

/// Full reconciliation plan for `sync_remote_threads`: adopts live non-shell sessions as real
/// `TaskMode::Remote` `HomeTask`s, attaches `parent` children as hidden sub-agents, keeps remote
/// shells as standalone workspace panes, and cleans up gone sessions only while online.
#[derive(Debug, Default, PartialEq, Eq)]
struct RemoteSessionPlan {
    close_stubs: Vec<String>,
    close_tasks: Vec<String>,
    archive_stubs: Vec<String>,
    restore_stubs: Vec<String>,
    create_shells: Vec<String>,
    adopt_tasks: Vec<String>,
    adopt_sub_agents: Vec<(String, String)>,
    ensure_task_stubs: Vec<String>,
}

fn plan_remote_sessions(
    peer: &str,
    stubs: &[(String, String, bool)],
    tasks: &[super::home::HomeTask],
    panes: &[RemotePane],
    up: bool,
    dismissed: &HashSet<String>,
    pending_remote: &HashSet<String>,
) -> RemoteSessionPlan {
    let mut plan = RemoteSessionPlan::default();

    for (local, remote, archived) in stubs {
        match panes.iter().find(|p| p.id == *remote) {
            None if up => plan.close_stubs.push(local.clone()),
            Some(p) if p.archived && !archived => plan.archive_stubs.push(local.clone()),
            Some(p) if !p.archived && *archived => plan.restore_stubs.push(local.clone()),
            _ => {}
        }
    }

    let stub_by_remote = |rid: &str| stubs.iter().any(|(_, r, _)| r == rid);
    let mut owned_remote: HashSet<String> = HashSet::new();
    // A thread asked for there that doesn't know its session yet: a new session in the list may
    // be it (the list can come before the answer naming it), so none is adopted as a thread of
    // its own until it's known.
    let mut awaiting = false;

    for t in tasks.iter().filter(|t| t.stage.open()) {
        // Any sub-agent stub already listed in an open task's panes is owned.
        for pid in &t.panes {
            if let Some((_, remote_id, _)) = stubs.iter().find(|(local, _, _)| local == pid) {
                owned_remote.insert(remote_id.clone());
            }
        }
        if t.mode != super::home::TaskMode::Remote || t.machine.as_deref() != Some(peer) {
            continue;
        }
        if let Some(rid) = t.remote_pane.as_deref() {
            match panes.iter().find(|p| p.id == rid) {
                None if up && !pending_remote.contains(&t.id) => {
                    plan.close_tasks.push(t.id.clone());
                }
                Some(rp) => {
                    owned_remote.insert(rp.id.clone());
                    if !rp.archived && !stub_by_remote(&rp.id) {
                        plan.ensure_task_stubs.push(rp.id.clone());
                    }
                }
                None => {
                    // Offline or pending: keep ownership so nothing duplicates.
                    owned_remote.insert(rid.to_string());
                }
            }
        } else if let Some(rp) = panes.iter().find(|p| t.orchestrated_by(p)) {
            owned_remote.insert(rp.id.clone());
            if !rp.archived && !stub_by_remote(&rp.id) {
                plan.ensure_task_stubs.push(rp.id.clone());
            }
        } else if pending_remote.contains(&t.id) {
            awaiting = true;
        }
    }

    // Pass 1: shells -> standalone panes; top-level non-shell sessions -> HomeTask threads.
    let mut deferred_children: Vec<(String, String)> = Vec::new();
    for rp in panes.iter().filter(|p| !p.archived && !dismissed.contains(&p.id)) {
        if rp.provider == "shell" {
            if !stub_by_remote(&rp.id) {
                plan.create_shells.push(rp.id.clone());
            }
            continue;
        }
        if owned_remote.contains(&rp.id) {
            continue;
        }
        if let Some(parent_id) = rp.parent.as_deref().filter(|pid| *pid != rp.id.as_str()) {
            let parent_is_agent = owned_remote.contains(parent_id)
                || panes
                    .iter()
                    .any(|p| p.id == parent_id && !p.archived && p.provider != "shell" && !dismissed.contains(&p.id));
            if parent_is_agent {
                deferred_children.push((rp.id.clone(), parent_id.to_string()));
                continue;
            }
        }
        if awaiting {
            continue;
        }
        owned_remote.insert(rp.id.clone());
        plan.adopt_tasks.push(rp.id.clone());
    }

    // Pass 2: attach children whose parent is owned (or just adopted in Pass 1); promote orphans.
    for (child_id, parent_id) in deferred_children {
        if owned_remote.contains(&parent_id) {
            owned_remote.insert(child_id.clone());
            plan.adopt_sub_agents.push((child_id, parent_id));
        } else if !awaiting {
            owned_remote.insert(child_id.clone());
            plan.adopt_tasks.push(child_id);
        }
    }

    plan
}

/// A `thread.get` sent for a chat's text: for an agent's `read_pane` call, or the final reply
/// of a finished sub-agent.
struct ChatRead {
    what: ChatFor,
    machine: String,
    /// The lines `read_pane` asked for.
    lines: usize,
}

enum ChatFor {
    /// The MCP call to answer.
    Call(String),
    /// A finished sub-agent's (peer, pane) final reply.
    Result(String, String),
}

/// Whether a paired machine takes `pane.setup.cancel` / `pane.setup.retry`: a winferd says so with
/// the `setup` cap; a desktop (no server info) that sends a setup at all does.
pub(super) fn caps_support_setup(server: Option<&ServerInfo>) -> bool {
    server.is_none_or(|s| s.caps.iter().any(|c| c == "setup"))
}

/// Whether a paired machine takes a mode and attachments in `pane.new` / `send`: a winferd says
/// so with the `pane_options` cap; a desktop (no server info) always does.
pub(super) fn caps_support_pane_options(server: Option<&ServerInfo>) -> bool {
    server.is_none_or(|sv| sv.caps.iter().any(|c| c == "pane_options"))
}

/// Whether `read_pane` on `pane` of this machine can return its text: not for a WinferCode chat on
/// a winferd that doesn't list `transcript` among its caps (desktops answer from the chat itself).
fn reads_chats(mirror: Option<&Mirror>, pane: &RemotePane) -> bool {
    pane.provider != "winfer" || mirror.and_then(|m| m.server.as_ref()).is_none_or(|sv| sv.caps.iter().any(|c| c == "transcript"))
}

/// `worktree`: the branch of its worktree there, when closing it can remove that too.
pub(super) fn remote_pane_menu(peer: &str, pane: &str, status: AgentStatus, archived: bool, worktree: Option<&str>) -> Vec<MenuItem> {
    let mut items = Vec::new();
    let action = |label: &str, kind: &'static str| {
        let (peer, pane) = (peer.to_string(), pane.to_string());
        MenuItem::run(label, move |this: &mut Root, _window: &mut Window, cx: &mut Context<Root>| this.remote_action(&peer, &pane, kind, None, cx))
    };
    let (arch_peer, arch_pane) = (peer.to_string(), pane.to_string());
    items.push(MenuItem::run(
        if archived { "Restore from archive" } else { "Archive" },
        move |this: &mut Root, _window: &mut Window, cx: &mut Context<Root>| this.remote_archive(&arch_peer, &arch_pane, archived, cx),
    ));
    items.push(MenuItem::Separator);
    if status == AgentStatus::NeedsInput {
        items.push(action("Approve", "approve"));
        items.push(action("Decline", "decline"));
    }
    items.push(action("Interrupt", "interrupt"));
    items.push(match worktree {
        Some(branch) => {
            let close = |label: &str, remove: bool| {
                let (peer, pane) = (peer.to_string(), pane.to_string());
                MenuChoice::new(label, move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.remote_close(&peer, &pane, remove, cx))
            };
            MenuItem::choice("Close on that machine", vec![
                close("Remove worktree", true).danger().tip(format!("Close it and delete its worktree and the branch {branch} there (unmerged work is lost)")),
                close("Keep worktree", false).tip("Close it; the worktree stays on that machine"),
            ]).danger()
        }
        None => {
            let (peer, pane) = (peer.to_string(), pane.to_string());
            MenuItem::run("Close on that machine", move |this: &mut Root, _: &mut Window, cx: &mut Context<Root>| this.remote_close(&peer, &pane, false, cx))
        }
    });
    items
}

pub(super) fn pane_close_payload(pane: &str, remove_worktree: bool) -> Value {
    json!({"t": "pane.close", "paneId": pane, "removeWorktree": remove_worktree})
}

fn pane_archive_payload(pane: &str, restore: bool) -> Value {
    json!({"t": "pane.archive", "paneId": pane, "restore": restore})
}

fn set_mirror_archived(mirror: &mut Mirror, pane: &str, archived: bool) -> bool {
    if let Some(p) = mirror.panes.iter_mut().find(|p| p.id == pane) {
        p.archived = archived;
        true
    } else {
        false
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// What came of sending sign-ins to a machine, in a sentence or two.
fn push_summary(b: &PushBatch) -> String {
    let quoted = |v: &[String]| v.iter().map(|l| format!("“{l}”")).collect::<Vec<_>>().join(", ");
    let mut text = match b.signed.len() {
        0 if b.failed.is_empty() => "No signed-in accounts here to send.".to_string(),
        0 => format!("Couldn't sign in on {}", b.machine),
        1 => format!("Signed in on {} as {}. The two stay in step when either refreshes.", b.machine, quoted(&b.signed)),
        n => format!("Signed in on {} with {n} accounts: {}. They stay in step when either side refreshes.", b.machine, quoted(&b.signed)),
    };
    if !b.failed.is_empty() {
        text += &format!("{}{}", if b.signed.is_empty() { ": " } else { " Not sent: " }, b.failed.join("; "));
    }
    text
}

/// The workspace another machine's spawn_agent starts in: the one named, else this machine's
/// first. Never a new one.
fn spawn_workspace<'a>(s: &'a AppState, name: Option<&str>) -> Option<&'a crate::model::Workspace> {
    let mut here = s.workspaces.iter().filter(|w| w.is_user_workspace());
    match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => here.find(|w| w.name.eq_ignore_ascii_case(n)),
        None => here.next(),
    }
}

/// Why `spawn_workspace` found none.
fn no_spawn_workspace(s: &AppState, name: Option<&str>) -> String {
    let names = s.workspaces.iter().filter(|w| w.is_user_workspace()).map(|w| w.name.as_str()).collect::<Vec<_>>().join(", ");
    match name {
        _ if names.is_empty() => "No workspace is open on this machine: open one with new_remote_workspace.".to_string(),
        Some(n) => format!("No workspace “{n}” here. Workspaces: {names}."),
        None => "No workspace on this machine.".to_string(),
    }
}

/// What the user is looking at, which a pane added to workspace `ws` would change.
struct KeptView {
    ws: String,
    view: Option<View>,
    focused: Option<String>,
    zoomed: Option<String>,
    overview_zoomed: Option<String>,
}

impl KeptView {
    fn of(s: &AppState, ws: &str) -> Self {
        let zoomed = s.workspaces.iter().find(|w| w.id == ws).and_then(|w| w.zoomed_pane_id.clone());
        Self { ws: ws.to_string(), view: s.view.clone(), focused: s.focused_pane_id.clone(), zoomed, overview_zoomed: s.overview.zoomed_pane_id.clone() }
    }

    /// Behind a zoomed pane or the archive, which `add_pane` leaves for the workspace.
    fn hides_new_panes(&self) -> bool {
        self.zoomed.is_some() || self.view == Some(View::Archive)
    }

    fn restore(&self, s: &mut AppState) {
        s.view = self.view.clone();
        s.focused_pane_id = self.focused.clone();
        s.overview.zoomed_pane_id = self.overview_zoomed.clone();
        if let Some(w) = s.workspaces.iter_mut().find(|w| w.id == self.ws) {
            w.zoomed_pane_id = self.zoomed.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentStatus, Duration, Instant, KeptView, REQUESTS, RemotePane, SESSIONS, TERM_REQUESTS, TOOL_REQUESTS, ThreadPlan, Value, View, is_diff_request, no_spawn_workspace, parse_status, plan_remote_threads, show_exit, show_snapshot, spawn_workspace, terminal};
    use crate::model::{AddPane, AppState};
    use gpui_kit::gpui;

    /// An agent on a paired machine could otherwise order and delete the user's servers without a question.
    #[test]
    fn what_only_phones_may_ask_isnt_taken_from_machines() {
        for kind in ["cloud.call", "machines.get", "transcripts.call"] {
            assert!(!REQUESTS.contains(&kind) && !TERM_REQUESTS.contains(&kind) && !TOOL_REQUESTS.contains(&kind), "{kind}");
        }
    }

    #[test]
    fn a_machines_diff_request_is_answered_and_its_answer_is_not() {
        use serde_json::json;
        // The ask from another machine's Changes dialog or header counts: this desktop answers it.
        assert!(is_diff_request(&json!({"t": "review.diff", "paneId": "p1", "id": "c4"})));
        assert!(is_diff_request(&json!({"t": "review.diff", "reviewId": "r1", "id": "c5"})));
        // The answer (server or desktop) carries the diff and echoes the id: shown, never answered again.
        assert!(!is_diff_request(&json!({"t": "review.diff", "paneId": "p1", "id": "c4", "diff": "", "untracked": []})));
        // A pushed diff without an id isn't a request either.
        assert!(!is_diff_request(&json!({"t": "review.diff", "paneId": "p1"})));
        assert!(!is_diff_request(&json!({"t": "ack", "ok": false, "id": "c4"})));
    }

    #[test]
    fn a_remote_spawn_uses_a_workspace_here_without_making_or_showing_one() {
        let mut s = AppState::default();
        assert!(no_spawn_workspace(&s, None).contains("new_remote_workspace"));
        s.remote_workspace("peer", "w", "theirs");
        let (api, web) = (s.workspace_for_folder("/code/api", "api"), s.workspace_for_folder("/code/web", "web"));
        // Their tiles are on screen; the first workspace of this machine's own takes it.
        assert_eq!(spawn_workspace(&s, None).map(|w| w.id.clone()), Some(api.clone()));
        assert_eq!(spawn_workspace(&s, Some("WEB")).map(|w| w.id.clone()), Some(web));
        assert!(spawn_workspace(&s, Some("theirs")).is_none());
        assert_eq!(no_spawn_workspace(&s, Some("nope")), "No workspace “nope” here. Workspaces: api, web.");

        s.set_active_workspace(&api);
        let opts = || AddPane { workspace_id: Some(api.clone()), worktree: Some(false), ..Default::default() };
        let mine = s.add_pane("shell", opts());
        s.view = Some(View::Archive);
        s.workspaces.iter_mut().find(|w| w.id == api).unwrap().zoomed_pane_id = Some(mine.clone());
        let kept = KeptView::of(&s, &api);
        let theirs = s.add_pane("claude", opts());
        kept.restore(&mut s);
        assert_eq!((s.view.clone(), s.focused_pane_id.as_deref()), (Some(View::Archive), Some(mine.as_str())));
        assert_eq!(s.active().and_then(|w| w.zoomed_pane_id.as_deref()), Some(mine.as_str()));
        assert!(!s.pane(&theirs).unwrap().wants_worktree);
        assert_eq!(s.workspaces.len(), 3);
    }

    #[gpui::test]
    fn a_snapshot_after_an_exit_lets_input_through_again(cx: &mut gpui_kit::TestAppContext) {
        use std::sync::atomic::Ordering;
        let local = "p-reattach-test";
        let events = async_channel::unbounded().0;
        let session = SESSIONS.get_or_create(local, &events);
        let mut state = AppState::default();
        let ws = state.workspace_for_folder("/code/api", "api");
        let id = state.add_pane("shell", AddPane { workspace_id: Some(ws), worktree: Some(false), ..Default::default() });
        let mut pane = state.pane(&id).unwrap().clone();
        pane.id = local.to_string();
        pane.remote = Some(crate::model::RemoteRef { peer: "peer".into(), pane: "p1".into(), machine: "server".into(), parent: None, told: None });
        let settings = terminal::SpawnSettings { auto_approve: false, system_prompt: String::new(), hidden_tools: Vec::new(), setup_script: None };
        terminal::spawn(session.clone(), pane, settings, events);

        cx.update(|cx| show_exit(&session, None, 0, false, cx));
        assert!(session.exited.load(Ordering::Relaxed));
        assert!(!session.write_process("a"));

        cx.update(|cx| show_snapshot(&session, None, b"back", cx));
        assert!(!session.exited.load(Ordering::Relaxed));
        assert!(session.write_process("b"));
        // Sending a remote tile's input takes its size back: shows `send` reached the writer.
        crate::connect_term::set_reclaimed(local, true);
        session.send("c");
        let started = Instant::now();
        while crate::connect_term::is_reclaimed(local) && started.elapsed() < Duration::from_secs(5) {
            std::thread::yield_now();
        }
        assert!(!crate::connect_term::is_reclaimed(local));
        terminal::close(local);
    }

    #[test]
    fn links_open_in_the_workspace_of_their_pane() {
        let pane = |id: &str, ws: &str| RemotePane { id: id.into(), workspace_id: ws.into(), ..Default::default() };
        let m = super::Mirror { panes: vec![pane("p1", "w2"), pane("p2", "")], workspaces: vec![("w1".into(), "web".into()), ("w2".into(), "api".into())], ..Default::default() };
        assert_eq!(m.link_workspace(Some("p1"), Some("w1")).as_deref(), Some("w2"));
        assert_eq!(m.link_workspace(Some("p2"), Some("w2")).as_deref(), Some("w2"));
        assert_eq!(m.link_workspace(Some("gone"), None).as_deref(), Some("w1"));
        assert_eq!(super::Mirror::default().link_workspace(Some("p1"), None), None);
    }

    #[test]
    fn remote_panes_parse_from_the_mobile_protocol() {
        let v: Value = serde_json::from_str(r#"{"id": "p1", "title": "fix bug", "workspace": "web", "workspaceId": "w1", "archived": false, "provider": "claude",
            "status": "needs-input", "message": "Allow Bash?", "request": {"kind": "approval", "text": "Run tests"}, "reply": null}"#).unwrap();
        let p = RemotePane::parse(&v).unwrap();
        assert_eq!(p.status, AgentStatus::NeedsInput);
        assert_eq!(p.request_kind.as_deref(), Some("approval"));
        assert_eq!(p.provider, "claude");
        assert!(RemotePane::parse(&serde_json::from_str(r#"{"title": "no id"}"#).unwrap()).is_none());
        assert_eq!(parse_status("bogus"), AgentStatus::Idle);
        assert!(p.background.is_empty());
        let shells = RemotePane::parse(&serde_json::json!({"id": "p2", "background": [{"id": "bg1", "kind": "shell", "title": "dev server", "label": "shell"}]})).unwrap();
        assert_eq!(shells.background.len(), 1);
        assert_eq!(shells.background[0]["title"], "dev server");
    }

    #[test]
    fn a_worktree_is_removable_only_where_its_machine_can() {
        let pane = |v: serde_json::Value| RemotePane::parse(&v).unwrap();
        let mut mirror = super::Mirror {
            panes: vec![
                pane(serde_json::json!({"id": "tree", "branch": "agent/x", "worktreePath": "/srv/trees/x"})),
                pane(serde_json::json!({"id": "folder", "head": "main", "worktreePath": null})),
                // An older winfer says the branch alone.
                pane(serde_json::json!({"id": "old", "branch": "agent/y"})),
            ],
            closes_worktrees: true,
            ..Default::default()
        };
        assert_eq!(mirror.removable_worktree("tree"), Some(("/srv/trees/x".into(), "agent/x".into())));
        assert_eq!(mirror.removable_worktree("folder"), None);
        assert_eq!(mirror.removable_worktree("old"), None);
        assert_eq!(mirror.removable_worktree("gone"), None);
        mirror.closes_worktrees = false;
        assert_eq!(mirror.removable_worktree("tree"), None);
    }

    #[test]
    fn remote_archive_menu_payload_and_mirror_update() {
        use super::{MenuItem, Mirror, REQUESTS, pane_archive_payload, remote_pane_menu, set_mirror_archived};

        assert!(REQUESTS.contains(&"pane.archive"));
        assert_eq!(pane_archive_payload("p1", false), serde_json::json!({"t": "pane.archive", "paneId": "p1", "restore": false}));
        assert_eq!(pane_archive_payload("p1", true), serde_json::json!({"t": "pane.archive", "paneId": "p1", "restore": true}));

        let labels = |items: Vec<MenuItem>| -> Vec<&'static str> {
            items.into_iter().map(|item| match item {
                MenuItem::Item { label, .. } => Box::leak(label.into_boxed_str()) as &'static str,
                MenuItem::Choice { label, .. } => Box::leak(label.into_boxed_str()) as &'static str,
                MenuItem::Separator => "---",
            }).collect()
        };
        assert_eq!(
            labels(remote_pane_menu("peer-1", "p1", AgentStatus::Idle, false, None)),
            vec!["Archive", "---", "Interrupt", "Close on that machine"]
        );
        assert_eq!(
            labels(remote_pane_menu("peer-1", "p1", AgentStatus::NeedsInput, true, None)),
            vec!["Restore from archive", "---", "Approve", "Decline", "Interrupt", "Close on that machine"]
        );

        // In a worktree its machine can remove: closing asks what to do with it.
        let items = remote_pane_menu("peer-1", "p1", AgentStatus::Idle, false, Some("agent/x"));
        let Some(MenuItem::Choice { label, choices, .. }) = items.last() else { panic!("no choice") };
        assert_eq!(label, "Close on that machine");
        assert_eq!(choices.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Remove worktree", "Keep worktree"]);
        assert_eq!(super::pane_close_payload("p1", true), serde_json::json!({"t": "pane.close", "paneId": "p1", "removeWorktree": true}));

        let pane = RemotePane::parse(&serde_json::json!({
            "id": "p1", "title": "chat", "workspace": "web", "workspaceId": "w1",
            "archived": false, "provider": "claude", "status": "idle"
        })).unwrap();
        let mut mirror = Mirror {
            workspaces: vec![("w1".into(), "web".into())],
            panes: vec![pane],
            loaded: true,
            ..Default::default()
        };
        assert_eq!(mirror.ordered().len(), 1);
        assert!(set_mirror_archived(&mut mirror, "p1", true));
        assert!(mirror.panes[0].archived);
        assert!(mirror.ordered().is_empty());
        assert!(set_mirror_archived(&mut mirror, "p1", false));
        assert!(!mirror.panes[0].archived);
        assert_eq!(mirror.ordered().len(), 1);
        assert!(!set_mirror_archived(&mut mirror, "missing", true));
    }

    fn there(id: &str, archived: bool) -> RemotePane {
        RemotePane::parse(&serde_json::json!({"id": id, "title": "web", "workspaceId": "w", "workspace": "web", "provider": "winfer", "status": "idle", "archived": archived})).expect("a pane")
    }

    #[test]
    fn every_live_session_of_a_machine_is_a_thread_and_archiving_follows_it() {
        let none = std::collections::HashSet::new();
        let stubs = vec![("l1".to_string(), "p1".to_string(), false), ("l2".to_string(), "p2".to_string(), false), ("l3".to_string(), "p3".to_string(), true)];
        let panes = [there("p1", false), there("p2", true), there("p3", false), there("p4", false), there("p5", true)];
        let plan = plan_remote_threads(&stubs, &panes, true, &none);
        // p4 is new; the archived p5 gets no thread; p2 was archived there, p3 restored.
        assert_eq!(plan, ThreadPlan { close: vec![], archive: vec!["l2".into()], restore: vec!["l3".into()], create: vec!["p4".into()] });
    }

    #[test]
    fn a_gone_session_closes_its_thread_only_when_its_machine_answers() {
        let none = std::collections::HashSet::new();
        let stubs = vec![("l1".to_string(), "p1".to_string(), false)];
        assert_eq!(plan_remote_threads(&stubs, &[], true, &none).close, ["l1"]);
        // Offline: what was last known stays.
        assert!(plan_remote_threads(&stubs, &[], false, &none).close.is_empty());
    }

    #[test]
    fn a_thread_closed_here_is_not_listed_again() {
        let dismissed = std::collections::HashSet::from(["p1".to_string()]);
        let plan = plan_remote_threads(&[], &[there("p1", false), there("p2", false)], true, &dismissed);
        assert_eq!(plan.create, ["p2"]);
    }

    #[test]
    fn an_older_winferd_cant_read_a_winferd_chat_but_everything_else_reads() {
        use super::{Mirror, ServerInfo, reads_chats};
        let chat = there("p1", false);
        let mut shell = there("p2", false);
        shell.provider = "claude".into();
        let server = |caps: &[&str]| Mirror { server: Some(ServerInfo { version: "1".into(), caps: caps.iter().map(|c| c.to_string()).collect(), ..Default::default() }), ..Default::default() };
        assert!(!reads_chats(Some(&server(&[])), &chat), "no cap: an older server");
        assert!(reads_chats(Some(&server(&["transcript"])), &chat));
        assert!(reads_chats(Some(&server(&[])), &shell), "a terminal agent reads as before");
        // A desktop has no server info: it answers from the chat itself.
        assert!(reads_chats(Some(&Mirror::default()), &chat));
        let parsed = ServerInfo::parse(&serde_json::json!({"version": "1.2", "caps": ["transcript"]})).unwrap();
        assert_eq!(parsed.caps, ["transcript"]);
    }

    #[test]
    fn only_a_server_that_lists_pane_options_takes_a_mode_and_files() {
        use super::{ServerInfo, caps_support_pane_options, caps_support_setup};
        let server = |caps: &[&str]| ServerInfo { version: "1".into(), caps: caps.iter().map(|c| c.to_string()).collect(), ..Default::default() };
        assert!(!caps_support_pane_options(Some(&server(&["transcript", "setup"]))), "an older winferd ignores them");
        assert!(caps_support_pane_options(Some(&server(&["transcript", "pane_options"]))));
        // A desktop reports no server info and takes them.
        assert!(caps_support_pane_options(None));
        // Nor a missing cap for the setup actions: a desktop that sends a setup takes them.
        assert!(caps_support_setup(None));
        assert!(caps_support_setup(Some(&server(&["setup"]))));
        assert!(!caps_support_setup(Some(&server(&["transcript"]))));
    }

    #[test]
    fn remote_pane_setup_parses_gracefully_and_preserves_local_toggles() {
        use super::{RemotePane, sync_remote_setup};
        use crate::model::AppState;
        use winfer_core::setup::{SetupPhase, SetupStepId, ThreadSetup};

        // Older winferd: no `setup` field -> parses cleanly with `setup: None`.
        let old = RemotePane::parse(&serde_json::json!({
            "id": "p1", "title": "web", "workspaceId": "w", "workspace": "web", "provider": "winfer", "status": "idle"
        })).unwrap();
        assert!(old.setup.is_none());

        // Newer winferd: sends `setup` -> parsed and synced while preserving local UI expand/details toggles.
        let mut setup = ThreadSetup::new_worktree("/srv/web", 100);
        setup.skip_step(SetupStepId::FetchBase, "skipped", None);
        setup.complete_step(SetupStepId::CheckoutFiles, 350, None);
        setup.skip_step(SetupStepId::InitSubmodules, "none", None);
        setup.skip_step(SetupStepId::RunSetupScript, "skipped", None);
        setup.start_step(SetupStepId::StartAgent, 350);
        setup.complete_step(SetupStepId::StartAgent, 450, None);

        let new = RemotePane::parse(&serde_json::json!({
            "id": "p1", "title": "web", "workspaceId": "w", "workspace": "web", "provider": "winfer", "status": "idle",
            "setup": setup,
        })).unwrap();
        assert_eq!(new.setup.as_ref().unwrap().phase, SetupPhase::Done);

        let mut app = AppState::new();
        sync_remote_setup(&mut app, "local-1", new.setup.as_ref());
        app.pane_setups.get_mut("local-1").unwrap().collapsed = false;
        app.pane_setups.get_mut("local-1").unwrap().details_open = true;

        sync_remote_setup(&mut app, "local-1", new.setup.as_ref());
        let after = app.pane_setups.get("local-1").unwrap();
        assert!(!after.collapsed);
        assert!(after.details_open);
    }

    #[test]
    fn remote_sessions_adopt_agents_as_tasks_sub_agents_under_parent_and_keep_shells_as_panes() {
        use super::{RemotePane, RemoteSessionPlan, plan_remote_sessions};
        use super::super::home::{HomeTask, Stage, TaskMode};
        use std::collections::HashSet;

        let mk = |id: &str, provider: &str, archived: bool, parent: Option<&str>| {
            RemotePane::parse(&serde_json::json!({
                "id": id,
                "title": format!("Title {id}"),
                "workspaceId": "w1",
                "workspace": "home",
                "provider": provider,
                "status": "idle",
                "archived": archived,
                "parent": parent,
            }))
            .unwrap()
        };

        // Child appears BEFORE parent in mirror.panes: still attaches under parent, shell stays pane.
        let panes = vec![
            mk("sub-1", "claude", false, Some("main-1")),
            mk("main-1", "winfer", false, None),
            mk("sh-1", "shell", false, None),
            mk("arch-1", "winfer", true, None),
            mk("orphan-sub", "codex", false, Some("gone-parent")),
        ];
        let none = HashSet::new();
        let plan = plan_remote_sessions("peer-1", &[], &[], &panes, true, &none, &none);
        assert_eq!(plan.adopt_tasks, vec!["main-1", "orphan-sub"]);
        assert_eq!(plan.adopt_sub_agents, vec![("sub-1".to_string(), "main-1".to_string())]);
        assert_eq!(plan.create_shells, vec!["sh-1"]);
        assert!(plan.close_tasks.is_empty());
        assert!(plan.close_stubs.is_empty());

        // Resync / restart idempotency: already-adopted HomeTask + stubs produce no duplicates.
        let existing_task = HomeTask {
            id: "t1".into(),
            number: 1,
            mode: TaskMode::Remote,
            stage: Stage::Running,
            machine: Some("peer-1".into()),
            remote_pane: Some("main-1".into()),
            panes: vec!["local-sub-1".into()],
            managed_by_home: Some(false),
            ..Default::default()
        };
        let stubs = vec![
            ("local-main-1".into(), "main-1".into(), false),
            ("local-sub-1".into(), "sub-1".into(), false),
            ("local-sh-1".into(), "sh-1".into(), false),
        ];
        let resync = plan_remote_sessions(
            "peer-1",
            &stubs,
            &[existing_task.clone()],
            &[panes[0].clone(), panes[1].clone(), panes[2].clone()],
            true,
            &none,
            &none,
        );
        assert_eq!(resync, RemoteSessionPlan::default());

        // Offline preservation: empty mirror while offline closes NOTHING.
        let offline = plan_remote_sessions("peer-1", &stubs, &[existing_task.clone()], &[], false, &none, &none);
        assert!(offline.close_tasks.is_empty());
        assert!(offline.close_stubs.is_empty());

        // Online removal: empty mirror while online closes both the adopted task and gone stubs.
        let online_gone = plan_remote_sessions("peer-1", &stubs, &[existing_task], &[], true, &none, &none);
        assert_eq!(online_gone.close_tasks, vec!["t1"]);
        assert_eq!(online_gone.close_stubs, vec!["local-main-1", "local-sub-1", "local-sh-1"]);
    }

    /// A thread the user starts on another machine opens at once; the machine's answer and its
    /// pane list can come in either order, and neither may close it or adopt its session twice.
    #[test]
    fn a_thread_started_on_another_machine_survives_either_order_of_answer_and_pane_list() {
        use super::{RemotePane, plan_remote_sessions};
        use super::super::home::{HomeTask, Stage, TaskMode};
        use std::collections::HashSet;

        let new_session = RemotePane::parse(&serde_json::json!({
            "id": "p9", "title": "winfer code", "workspaceId": "w1", "workspace": "home", "provider": "winfer", "status": "idle",
        }))
        .unwrap();
        let task = |remote_pane: Option<&str>| HomeTask {
            id: "t1".into(),
            number: 1,
            mode: TaskMode::Remote,
            stage: Stage::Running,
            machine: Some("peer-1".into()),
            remote_pane: remote_pane.map(str::to_string),
            managed_by_home: Some(false),
            ..Default::default()
        };
        let pending: HashSet<String> = ["t1".to_string()].into();
        let none = HashSet::new();

        // The answer first: the thread knows its session, the list doesn't have it yet.
        let early = plan_remote_sessions("peer-1", &[], &[task(Some("p9"))], &[], true, &none, &pending);
        assert!(early.close_tasks.is_empty(), "a starting thread isn't gone");

        // The list first: its new session isn't adopted as another thread.
        let listed = plan_remote_sessions("peer-1", &[], &[task(None)], std::slice::from_ref(&new_session), true, &none, &pending);
        assert!(listed.adopt_tasks.is_empty());

        // Then the answer: the thread owns it and gets its stub.
        let answered = plan_remote_sessions("peer-1", &[], &[task(Some("p9"))], std::slice::from_ref(&new_session), true, &none, &pending);
        assert!(answered.adopt_tasks.is_empty());
        assert_eq!(answered.ensure_task_stubs, vec!["p9"]);
    }
}

/// add_workspace's and new_remote_workspace's arguments.
fn workspace_props(machine: Option<&Value>) -> Value {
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

/// A pairing in progress, for agents.
fn pairing_text(p: &winfer_connect::PairStatus) -> String {
    use winfer_connect::PairStatus;
    match p {
        PairStatus::Waiting { side: "host", .. } => "waiting for the other machine to use the pair link".into(),
        PairStatus::Waiting { .. } => "joining".into(),
        PairStatus::Code { code, peer_name, confirmed, .. } => format!("with {peer_name}, code {code}{}", if *confirmed { " (confirmed here, waiting for the other side)" } else { ": waiting for the user to confirm in Settings → WinferConnect" }),
        PairStatus::Done { peer_name } => format!("paired with {peer_name}"),
        PairStatus::Failed { error } => format!("failed: {error}"),
    }
}

/// A machine's `usage` reply, for agents: each agent and account, what's left of each window.
fn usage_text(machine: &str, msg: &Value) -> String {
    let now = msg["now"].as_f64().unwrap_or(0.0);
    let window = |w: &Value| {
        let left = w["left"].as_f64().map_or("?".to_string(), |l| format!("{l:.0}% left"));
        let reset = w["resetsAt"].as_f64().filter(|r| *r > now).map_or(String::new(), |r| {
            let mins = ((r - now) / 60_000.0).round() as i64;
            if mins >= 120 { format!(", resets in {} h", mins / 60) } else { format!(", resets in {mins} min") }
        });
        format!("{} {left}{reset}", w["label"].as_str().unwrap_or("window"))
    };
    let mut rows = vec![format!("Usage on {machine}:")];
    for p in msg["providers"].as_array().into_iter().flatten() {
        let name = p["name"].as_str().unwrap_or_default();
        for acc in p["accounts"].as_array().into_iter().flatten() {
            let windows: Vec<String> = acc["windows"].as_array().into_iter().flatten().map(window).collect();
            if !windows.is_empty() {
                rows.push(format!("{name} · {}: {}", acc["label"].as_str().unwrap_or("account"), windows.join("; ")));
            }
        }
    }
    if rows.len() == 1 {
        rows.push("No usage reported yet.".into());
    }
    rows.join("\n")
}

