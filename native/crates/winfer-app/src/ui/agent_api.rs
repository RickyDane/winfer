//! Tool calls from the winfer MCP server (`src-tauri/src/mcp.rs`), scoped to the calling pane's
//! workspace (port of `src/features/mcp/agentApi.ts`, `questions.ts` and `bgNotices.ts`).

use super::*;
use crate::model::Workspace;
use serde_json::json;
use std::time::Instant;
use winfer_backend::mcp;
use crate::voice::HomePane;

/// How long an `ask_user` question waits (the backend's own limit is an hour).
pub(super) const ASK_TIMEOUT: Duration = Duration::from_secs(59 * 60);

#[derive(Clone, Debug)]
pub struct AskOption {
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Ask {
    pub header: Option<String>,
    pub question: String,
    pub options: Vec<AskOption>,
    pub multi: bool,
}

pub struct PendingQuestions {
    pub pane_id: String,
    pub questions: Vec<Ask>,
    pub answers: Vec<String>,
    pub asked_at: Instant,
    pub call: String,
}

/// Whether a Home orchestrator's `ask_user` reaches the user: a task's always (it waits on Home
/// and their phone), the conductor's unless it works for voice.
fn home_may_ask(which: HomePane, conductor_can_ask: bool) -> bool {
    matches!(which, HomePane::Task(_)) || conductor_can_ask
}

pub fn parse_questions(raw: &Value) -> Vec<Ask> {
    let text = |v: &Value| v.as_str().map(str::trim).unwrap_or("").to_string();
    raw.as_array()
        .map(|list| {
            list.iter()
                .filter_map(|q| {
                    let question = text(&q["question"]);
                    if question.is_empty() {
                        return None;
                    }
                    let options = q["options"]
                        .as_array()
                        .map(|o| {
                            o.iter()
                                .filter_map(|o| {
                                    let (label, description) = match o.as_str() {
                                        Some(s) => (s.trim().to_string(), None),
                                        None => (text(&o["label"]), Some(text(&o["description"])).filter(|d| !d.is_empty())),
                                    };
                                    (!label.is_empty()).then_some(AskOption { label, description })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let header = Some(text(&q["header"])).filter(|h| !h.is_empty());
                    Some(Ask { header, question, options, multi: q["multiSelect"] == true })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn answers_text(questions: &[Ask], answers: &[String]) -> String {
    let lines: Vec<String> = questions.iter().zip(answers).map(|(q, a)| format!("\"{}\" → \"{a}\"", q.question)).collect();
    format!("The user answered:\n{}", lines.join("\n"))
}

pub const DISMISSED: &str = "The user dismissed the questions without answering. Don't ask again; go on with your best judgement or ask in plain text.";

/// Lines to put above a call's reply, by call: how a `read_pane` that waited ended.
static NOTES: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// Calls the app itself made, which wait for what an agent would be answered.
static OURS: std::sync::Mutex<Vec<(String, async_channel::Sender<(bool, String)>)>> = std::sync::Mutex::new(Vec::new());

/// A call id for something that answers with [`respond`], and that answer.
pub(super) fn answer_here() -> (String, async_channel::Receiver<(bool, String)>) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = format!("app-{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let (tx, rx) = async_channel::bounded(1);
    OURS.lock().unwrap().push((id.clone(), tx));
    (id, rx)
}

pub(super) fn respond(id: &str, ok: bool, text: String) {
    {
        let mut ours = OURS.lock().unwrap();
        if let Some(i) = ours.iter().position(|(call, _)| call == id) {
            let _ = ours.swap_remove(i).1.try_send((ok, text));
            return;
        }
    }
    let note = {
        let mut notes = NOTES.lock().unwrap();
        notes.iter().position(|(call, _)| call == id).map(|i| notes.swap_remove(i).1)
    };
    let text = note.map_or(text.clone(), |note| format!("{note}\n{text}"));
    if let Ok(reply) = serde_json::from_value(json!({ "ok": ok, "text": text })) {
        mcp::mcp_respond(id.to_string(), reply);
    }
}

/// Tiled panes in layout order, then headless sub-threads, then archived ones (still running, so still reachable).
fn order(ws: &Workspace) -> Vec<&Pane> {
    ws.ordered_panes()
}

/// Whether a `spawn_agent` call from `caller` for `provider` should start as a headless
/// sub-thread instead of tiling into the workspace.
/// True for task orchestrators (`HomePane::Task` or a pane-based remote task orchestrator titled
/// `"Task N · …"`) spawning non-shell agents, unless `"Open sub-agents as panes"` is enabled.
pub(super) fn should_spawn_headless(caller: &Pane, provider: &str, open_sub_threads_as_panes: bool) -> bool {
    if open_sub_threads_as_panes || provider == "shell" {
        return false;
    }
    matches!(crate::voice::home_pane(&caller.id), Some(HomePane::Task(_)))
        || (caller.provider != "shell"
            && (caller.custom_title.as_deref().is_some_and(crate::model::is_task_title)
                || caller.orchestrator_title.as_deref().is_some_and(crate::model::is_task_title)))
}

fn resolve<'a>(ws: &'a Workspace, reference: &Value) -> Result<&'a Pane, String> {
    let panes = order(ws);
    let number = reference.as_u64().or_else(|| reference.as_str().filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).and_then(|s| s.parse().ok()));
    let pane = match number {
        Some(n) => panes.get((n as usize).wrapping_sub(1)).copied(),
        None => panes.iter().find(|p| Some(p.id.as_str()) == reference.as_str()).copied(),
    };
    pane.ok_or_else(|| format!("No pane {} in this workspace. Use list_panes to see them.", reference.as_str().map_or(reference.to_string(), str::to_string)))
}

/// A pane by number or id in `ws`, or anywhere here as "workspace/N".
#[cfg(debug_assertions)]
pub(super) fn resolve_pane_for_check(s: &AppState, ws: &Workspace, reference: &Value) -> Result<Pane, String> {
    resolve_any(s, ws, reference).map(|(_, p)| p)
}

pub(super) fn resolve_any(s: &AppState, ws: &Workspace, reference: &Value) -> Result<(Workspace, Pane), String> {
    if let Some((name, n)) = reference.as_str().and_then(|r| r.rsplit_once('/'))
        && n.trim().parse::<usize>().is_ok()
    {
        let w = s.workspace_named(name).ok_or_else(|| format!("No workspace “{name}” on this machine. list_workspaces lists them."))?;
        return resolve(w, &json!(n.trim())).map(|p| (w.clone(), p.clone()));
    }
    resolve(ws, reference).map(|p| (ws.clone(), p.clone()))
}

fn describe(state: &AppState, ws: &Workspace, pane: &Pane) -> String {
    let index = order(ws).iter().position(|p| p.id == pane.id).unwrap_or(0) + 1;
    format!("pane {index} ({})", state.provider_name(&pane.provider))
}

/// The pane a waiting `read_pane` reads, by its id: here, or on a paired machine.
#[derive(Debug, PartialEq)]
enum ReadTarget {
    Here(String),
    There { peer: String, name: String, id: String },
}

/// The reply a tool gave, or a call that finishes later (`open_url`, `ask_user`).
enum Outcome {
    Done(Result<String, String>),
    Later,
}

impl Root {
    pub(super) fn on_mcp_call(&mut self, payload: Value, window: &mut Window, cx: &mut Context<Self>) {
        let id = payload["id"].as_str().unwrap_or_default().to_string();
        let tool = payload["tool"].as_str().unwrap_or_default().to_string();
        let pane_id = payload["paneId"].as_str().unwrap_or_default().to_string();
        let args = payload["args"].clone();
        // Started by someone else's message: it hands over its draft and reaches nothing else here.
        if self.started_outside(&pane_id, cx) {
            if tool == winfer_core::teams::desk::TOOL {
                return self.tool_teams_draft(&id, &pane_id, &args, cx);
            }
            if tool == super::teams_facts::TOOL {
                return self.tool_teams_facts(&id, &pane_id, cx);
            }
            let result = match tool.as_str() {
                "__plugin_tools" => {
                    let mut tools = [winfer_core::teams::desk::tool(), super::teams_facts::tool()];
                    tools.iter_mut().for_each(mcp::always_load);
                    Ok(json!(tools).to_string())
                }
                _ => Err(format!("Not available here: this thread was started by a Teams message. Use {} to hand over the reply.", winfer_core::teams::desk::TOOL)),
            };
            return respond(&id, result.is_ok(), result.unwrap_or_else(|e| e));
        }
        // Jarvis's browser gate asks before a browser call runs (jarvis_ui.rs).
        if tool == winfer_backend::mcp::BROWSER_GATE_TOOL {
            if let Some(answer) = self.jarvis_browser_gate(&id, &pane_id, &args, window, cx) {
                respond(&id, true, answer);
            }
            return;
        }
        // Overheard, not asked: Home may only answer and read (`listen`).
        if let Some(why) = self.listen_refuses(&pane_id, &tool, &args) {
            return respond(&id, false, why);
        }
        if tool == super::teams_facts::TOOL {
            return self.tool_teams_facts(&id, &pane_id, cx);
        }
        // Home on a quick question from Teams.
        if let Some(result) = self.teams_home_call(&pane_id, &tool, &args, cx) {
            return respond(&id, result.is_ok(), result.unwrap_or_else(|e| e));
        }
        // The caller's own: they need no workspace, and another machine's agent can't reach them.
        let scheduled = match tool.as_str() {
            "remind" => Some(self.tool_remind(&pane_id, &args, cx)),
            "watch" => Some(self.tool_watch(&pane_id, payload["cwd"].as_str(), &args)),
            _ => None,
        };
        if let Some(result) = scheduled {
            let ok = result.is_ok();
            return respond(&id, ok, result.unwrap_or_else(|e| e));
        }
        // Panes added by a call of "Local only" are local-only from their start.
        let local = self.caller_local(&pane_id, cx);
        self.state.update(cx, |s, _| s.adding_local_only = local);
        let outcome = self.run_tool(&id, &tool, &pane_id, &args, window, cx);
        self.state.update(cx, |s, _| s.adding_local_only = false);
        if !matches!(outcome, Outcome::Done(Err(_))) {
            self.mark_written(&pane_id, &tool, &args, cx);
        }
        match outcome {
            Outcome::Done(Ok(text)) => respond(&id, true, text),
            Outcome::Done(Err(text)) => respond(&id, false, text),
            Outcome::Later => {}
        }
    }

    /// Development aid (`WINFER_NATIVE_LAYER=keys:spawn:<provider>:<title>`): the focused pane's
    /// agent calls `spawn_agent`, as through winfer's MCP tools; the answer goes to stderr.
    #[cfg(debug_assertions)]
    pub(super) fn dev_spawn_agent(&mut self, spec: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (provider, title) = spec.split_once(':').unwrap_or((spec, ""));
        let Some(me) = self.state.read(cx).focused_pane_id.clone().filter(|id| self.state.read(cx).pane(id).is_some()) else {
            eprintln!("WINFER_NATIVE_LAYER spawn: focus an agent pane first");
            return;
        };
        let a = serde_json::json!({ "provider": provider, "title": title, "prompt": format!("Work on: {title}"), "worktree": false });
        match self.run_tool("dev", "spawn_agent", &me, &a, window, cx) {
            Outcome::Done(r) => eprintln!("WINFER_NATIVE_LAYER spawn_agent → {r:?}"),
            Outcome::Later => eprintln!("WINFER_NATIVE_LAYER spawn_agent → later"),
        }
    }

    fn run_tool(&mut self, call: &str, tool: &str, pane_id: &str, a: &Value, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let home = crate::voice::home_pane(pane_id);
        if tool == "__plugin_tools" {
            let mut list = self.plugin_agent_tool_list();
            if let Value::Array(tools) = &mut list {
                tools.extend(super::connect_ui::agent_tools());
                tools.extend(super::schedule::agent_tools());
                if winfer_core::teams::get().is_some_and(|t| t.connected()) {
                    tools.push(winfer_core::teams::desk::compose_tool());
                    // For quick questions from there.
                    if pane_id == crate::voice::CONDUCTOR {
                        tools.push(super::teams_facts::tool());
                    }
                }
                // A WinferCode thread splits its user's independent tasks into threads.
                if super::split_threads::offered(self.split_caller(pane_id, cx)) {
                    tools.push(super::split_threads::tool());
                }
                let everyones = tools.len();
                // Home's orchestrators also get Home's task tools and winfer's UI actions.
                if home.is_some() {
                    tools.push(winfer_core::question::tool());
                    tools.extend(self.orchestrator_mcp_tools(pane_id, cx));
                }
                if home == Some(HomePane::Conductor) {
                    tools.extend(super::memory_ui::agent_tools());
                    tools.extend(super::desktop_ui::agent_tools());
                    tools.extend(super::proactive_ui::agent_tools());
                    tools.extend(super::observe_ui::agent_tools());
                    tools.extend(super::transcripts_ui::agent_tools());
                }
                // An orchestrator works with these all the time, and answers by voice: none of
                // them waits behind a tool search.
                tools[everyones..].iter_mut().for_each(mcp::always_load);
                if home == Some(HomePane::Conductor) {
                    // "Local only": the rest isn't offered at all.
                    if crate::local_tier::on() {
                        winfer_core::jarvis_policy::CapabilityProfile::local(false).retain_offered(tools);
                    }
                }
            }
            return Outcome::Done(Ok(list.to_string()));
        }
        // "Local only": what isn't offered isn't run either.
        let narrowed;
        let a = if home == Some(HomePane::Conductor) && crate::local_tier::on() {
            narrowed = match self.local_gate(pane_id, tool, a, cx) {
                Ok(a) => a,
                Err(why) => return Outcome::Done(Err(why)),
            };
            &narrowed
        } else {
            a
        };
        if let Err(why) = self.privacy_gate(pane_id, tool, a, cx) {
            return Outcome::Done(Err(why));
        }
        // Jarvis (desktop mode, and computer control): the app checks the call first (jarvis_ui.rs).
        let gated;
        let a = match self.jarvis_gate(pane_id, tool, a, window, cx) {
            Ok(None) => a,
            Ok(Some(args)) => {
                gated = args;
                &gated
            }
            Err(reply) => return Outcome::Done(reply),
        };
        if tool == "read_pane"
            && let Some(wait) = mcp::PaneWait::of(a)
            && let Some(target) = self.read_target(pane_id, a, cx)
        {
            self.read_later(call, pane_id, a, target, wait, window, cx);
            return Outcome::Later;
        }
        if tool == winfer_core::teams::desk::COMPOSE {
            // Shown in the chat it was asked for in, so that has to be here.
            if home.is_none() && self.state.read(cx).pane(pane_id).is_none_or(|p| p.remote.is_some()) {
                return Outcome::Done(Err("Only for agents on this machine.".into()));
            }
            self.tool_teams_compose(call, pane_id, a, cx);
            return Outcome::Later;
        }
        if super::memory_ui::is_tool(tool) {
            return Outcome::Done(self.memory_tool(pane_id, tool, a, cx));
        }
        if super::observe_ui::is_tool(tool) {
            return Outcome::Done(self.observe_tool(pane_id, a, cx));
        }
        if super::transcripts_ui::is_tool(tool) {
            return Outcome::Done(self.transcripts_tool(pane_id, tool, a, window, cx));
        }
        if super::proactive_ui::is_tool(tool) {
            return self.proactive_tool(call, pane_id, tool, a, cx).map_or(Outcome::Later, Outcome::Done);
        }
        // WinferCode reports its models a few seconds after it starts: answer once they're in.
        if home.is_some() && tool == "list_models" && self.known_models(pane_id, cx).is_empty() {
            self.wait_for_models(call, pane_id);
            return Outcome::Later;
        }
        if super::desktop_ui::is_computer_tool(tool) {
            if home != Some(HomePane::Conductor) {
                return Outcome::Done(Err("Computer control is Home's (Jarvis's) only.".into()));
            }
            return self.computer_tool(call, tool, a, window, cx).map_or(Outcome::Later, Outcome::Done);
        }
        if home == Some(HomePane::Conductor) && super::desktop_ui::is_desktop_tool(tool) {
            return self.desktop_tool(call, tool, a, cx).map_or(Outcome::Later, Outcome::Done);
        }
        if home.is_some()
            && let Some(result) = self.home_task_tool(pane_id, tool, a, cx)
        {
            return Outcome::Done(result);
        }
        if tool == super::split_threads::TOOL {
            return Outcome::Done(self.tool_start_thread(pane_id, a, cx));
        }
        if home.is_some() && tool == super::updates_ui::UPDATE_APP {
            return self.update_app(call, pane_id, a, cx).map_or(Outcome::Later, Outcome::Done);
        }
        // "machine/workspace/N" → "machine:N", the address the other machine resolves.
        let mut a = self.normalize_pane_ref(a);
        // A task's agents run as the agent set for it (Settings → Home, or the user's ask).
        if tool == "spawn_agent"
            && let Some(agent) = self.task_agent(pane_id)
        {
            a["provider"] = json!(agent);
        }
        // ...on the task's model, unless the orchestrator chose one for this agent.
        if tool == "spawn_agent"
            && a["model"].as_str().is_none_or(|m| m.trim().is_empty())
            && let Some((model, effort)) = self.task_model(pane_id)
        {
            a["model"] = json!(model);
            if a["effort"].is_null() {
                a["effort"] = json!(effort);
            }
        }
        let a = &a;
        let (ws, me) = match self.caller(pane_id, a, cx) {
            Ok(found) => found,
            Err(e) => return Outcome::Done(Err(e)),
        };
        let who = match home {
            Some(HomePane::Conductor) => "Home".to_string(),
            Some(HomePane::Task(t)) => self.task(t).map_or_else(|| "Task".to_string(), |t| t.title()),
            None => describe(self.state.read(cx), &ws, &me),
        };
        // spawn_agent into another machine's workspace: Connect's spawn_remote_agent.
        if tool == "spawn_agent"
            && let Some(target) = a["workspace"].as_str().map(str::trim).filter(|w| !w.is_empty())
            && self.state.read(cx).workspace_named(target).is_none()
        {
            match self.find_workspace(target, cx) {
                Ok(super::home::Place::Remote { machine, workspace, .. }) => {
                    let mut args = a.clone();
                    args["machine"] = json!(machine);
                    args["workspace"] = json!(workspace);
                    return match self.connect_tool(call, "spawn_remote_agent", &args, &who, pane_id, window, cx) {
                        Some(super::connect_ui::ToolOutcome::Done(result)) => Outcome::Done(result),
                        Some(super::connect_ui::ToolOutcome::Later) => Outcome::Later,
                        None => Outcome::Done(Err("Winfer Connect isn't running.".into())),
                    };
                }
                Ok(_) => {}
                Err(e) => return Outcome::Done(Err(e)),
            }
        }
        // Winfer Connect: other machines and their panes (`machine:N`).
        match self.connect_tool(call, tool, a, &who, pane_id, window, cx) {
            Some(super::connect_ui::ToolOutcome::Done(result)) => return Outcome::Done(result),
            Some(super::connect_ui::ToolOutcome::Later) => return Outcome::Later,
            None => {}
        }
        if let Some(which) = home {
            match tool {
                "notify_user" => {
                    self.orchestrator_says(pane_id, a["message"].as_str().unwrap_or_default(), cx);
                    return Outcome::Done(Ok("Told the user.".to_string()));
                }
                "ask_user" if !home_may_ask(which, self.home_can_ask()) => {
                    return Outcome::Done(Err("Nobody sees questions asked this way: put the question in your reply.".to_string()));
                }
                "spawn_agent" if which == HomePane::Conductor => {
                    return Outcome::Done(Err("Every coding job is a task: use start_task (it starts the agent and its card on Home). Chores that change no project code aren't tasks and need no new workspace: run them in your own shell here, or on a paired machine with spawn_remote_agent (worktree: false) or send_to_pane.".to_string()));
                }
                t => {
                    match self.orchestrator_action(pane_id, &ws.id, t, a, window, cx) {
                        Some(super::commands::Checked::Done(result)) => return Outcome::Done(result),
                        Some(super::commands::Checked::Later(task)) => {
                            let call = call.to_string();
                            cx.spawn(async move |_, _| {
                                let result = task.await;
                                let ok = result.is_ok();
                                respond(&call, ok, result.unwrap_or_else(|e| e));
                            })
                            .detach();
                            return Outcome::Later;
                        }
                        None => {}
                    }
                }
            }
        }
        match tool {
            "open_url" => {
                let url = a["url"].as_str().unwrap_or_default().to_string();
                if url.is_empty() {
                    return Outcome::Done(Err("url is empty".to_string()));
                }
                if home == Some(HomePane::Conductor) && self.bubble_routes_to_desktop() {
                    let result = self.desktop_open_url(&url, a, cx);
                    if result.is_ok() {
                        self.update_state(cx, |s| s.log_activity(&ws.id, format!("{who} opened {url} on the desktop"), Some(me.provider.clone())));
                    }
                    return Outcome::Done(result);
                }
                self.tool_open_url(call.to_string(), url, a["new_tab"] == true, &ws.id, who, me.provider.clone(), cx);
                Outcome::Later
            }
            "open_file" => {
                let path = winfer_core::terminal::tool_path(a["path"].as_str().unwrap_or_default().trim());
                if path.is_empty() {
                    return Outcome::Done(Err("path is empty".to_string()));
                }
                let line = a["line"].as_u64().map(|l| l as usize);
                let on_screen = { let s = self.state.read(cx); s.view() == View::Overview || (s.view() == View::Workspace && ws.id == s.active_workspace_id) };
                if let Some(machine) = a["machine"].as_str().map(str::trim).filter(|m| !m.is_empty()) {
                    let (peer, name) = match self.online_machine(&serde_json::json!({ "machine": machine })) {
                        Ok(m) => m,
                        Err(e) => return Outcome::Done(Err(e)),
                    };
                    let roots: Vec<String> = winfer_core::connect_files::workspaces_of(&peer)
                        .into_iter()
                        .map(|w| w.root_dir)
                        .filter(|r| !r.is_empty())
                        .collect();
                    let cwd = roots.first().cloned().unwrap_or_else(|| "~".to_string());
                    let call = call.to_string();
                    let ws_id = ws.id.clone();
                    let provider = me.provider.clone();
                    cx.spawn(async move |this, cx| {
                        let resolved = winfer_core::connect_files::call(
                            &peer,
                            "resolve",
                            serde_json::json!({ "cwd": cwd, "path": path, "roots": roots }),
                        )
                        .await;
                        match resolved {
                            Ok(v) => match v["path"].as_str().map(str::to_string) {
                                Some(found) => {
                                    let _ = this.update(cx, |this, cx| {
                                        this.viewer.update(cx, |v, cx| v.open_remote(&peer, found.clone(), line, !on_screen, cx));
                                        this.update_state(cx, |s| s.log_activity(&ws_id, format!("{who} opened {found} on {name}"), Some(provider)));
                                        respond(&call, true, if on_screen { format!("Showing {found} on {name} in the file viewer.") } else { format!("Added {found} on {name} to the file viewer.") });
                                    });
                                }
                                None => respond(&call, false, format!("No file at {path} on {name}.")),
                            },
                            Err(e) => respond(&call, false, e),
                        }
                    })
                    .detach();
                    return Outcome::Later;
                }
                let route_desktop = home == Some(HomePane::Conductor) && self.bubble_routes_to_desktop();
                self.tool_open_file(call.to_string(), path, me.cwd.clone(), line, on_screen, route_desktop, ws.id.clone(), who, me.provider.clone(), cx);
                Outcome::Later
            }
            // Only orchestrators answer for the user, and only here: it may redraw the dialog.
            winfer_core::question::ANSWER_AGENT if home.is_some() => Outcome::Done(resolve_any(self.state.read(cx), &ws, &a["pane"]).and_then(|(_, p)| {
                if home == Some(HomePane::Conductor) {
                    self.conductor_takes_pane(&p.id, cx)?;
                }
                self.answer_pane(&p.id, &a["answers"], &who, window, cx)
            })),
            "ask_user" => {
                let questions = parse_questions(&a["questions"]);
                if questions.is_empty() {
                    return Outcome::Done(Err("questions is empty: give 1-4 questions, each with its options.".to_string()));
                }
                if questions.len() > 4 {
                    return Outcome::Done(Err("Ask at most 4 questions at once.".to_string()));
                }
                let first = questions[0].question.clone();
                status::report(&self.state, pane_id, AgentStatus::NeedsInput, Some(first.clone()), cx);
                let text = format!("{who} asks: {}", first.chars().take(80).collect::<String>());
                self.update_state(cx, |s| s.log_activity(&ws.id, text, Some(me.provider.clone())));
                self.question_serial += 1;
                self.questions.push_back(PendingQuestions { pane_id: pane_id.to_string(), questions, answers: Vec::new(), asked_at: Instant::now(), call: call.to_string() });
                self.reset_question_input(window, cx);
                if crate::voice::is_orchestrator(pane_id) {
                    self.mobile_home_status(cx);
                }
                cx.notify();
                Outcome::Later
            }
            t if self.run_plugin_agent_tool(call, t, a.clone(), &ws, &me, &who) => Outcome::Later,
            _ => Outcome::Done(self.run_sync_tool(tool, &ws, &me, a, &who, cx)),
        }
    }

    /// The calling pane and the workspace its tools work on. Home's orchestrators aren't panes of
    /// any workspace: the conductor works on the workspace it names (`workspace`), else the one
    /// the user is in; a task's orchestrator on its task's workspace.
    /// The pane a call's `pane` argument names, as `send_to_pane` would find it (Jarvis's gate).
    pub(super) fn pane_for(&self, pane_id: &str, a: &Value, cx: &App) -> Option<Pane> {
        let (ws, _) = self.caller(pane_id, a, cx).ok()?;
        resolve_any(self.state.read(cx), &ws, &a["pane"]).ok().map(|(_, p)| p)
    }

    pub(super) fn caller(&self, pane_id: &str, a: &Value, cx: &App) -> Result<(Workspace, Pane), String> {
        let s = self.state.read(cx);
        let stand_in = |ws: &Workspace, cwd: String| Pane { id: pane_id.to_string(), provider: "winfer".into(), cwd, workspace_id: ws.id.clone(), ..Default::default() };
        match crate::voice::home_pane(pane_id) {
            Some(HomePane::Conductor) => {
                let named = a["workspace"].as_str().and_then(|w| s.workspace_named(w));
                let ws = named
                    .or_else(|| s.active().filter(|w| w.is_user_workspace()))
                    .or_else(|| s.workspaces.iter().find(|w| w.is_user_workspace()))
                    .cloned()
                    .ok_or("There's no workspace open.")?;
                let me = stand_in(&ws, super::home::home_dir());
                Ok((ws, me))
            }
            Some(HomePane::Task(t)) => {
                let task = self.task(t).ok_or("Your task is gone.")?;
                let ws = task.workspace_id.as_ref().and_then(|w| s.workspaces.iter().find(|x| x.id == *w)).cloned().ok_or("Your task's workspace isn't open anymore.")?;
                let me = stand_in(&ws, ws.root_dir.clone());
                Ok((ws, me))
            }
            None => s
                .workspaces
                .iter()
                .find(|w| w.panes.iter().any(|p| p.id == pane_id))
                .map(|ws| (ws.clone(), ws.panes.iter().find(|p| p.id == pane_id).cloned().unwrap()))
                .ok_or_else(|| "The calling pane isn't open in winfer anymore.".to_string()),
        }
    }

    /// The pane a `read_pane` call means; None when there's none (the read says why).
    fn read_target(&self, pane_id: &str, a: &Value, cx: &App) -> Option<ReadTarget> {
        let a = self.normalize_pane_ref(a);
        if let Some(remote) = self.remote_ref(&a["pane"]) {
            let (peer, n, name) = remote.ok()?;
            let id = self.remote_order(&peer).get(n.parse::<usize>().ok()?.checked_sub(1)?)?.id.clone();
            return Some(ReadTarget::There { peer, name, id });
        }
        let (ws, _) = self.caller(pane_id, &a, cx).ok()?;
        resolve_any(self.state.read(cx), &ws, &a["pane"]).ok().map(|(_, p)| ReadTarget::Here(p.id))
    }

    /// Where `target` is now (numbers move as panes open and close) and its status; None once
    /// it's closed.
    fn find_target(&self, target: &ReadTarget, cx: &App) -> Option<(String, AgentStatus)> {
        match target {
            ReadTarget::Here(id) => {
                let ws = self.state.read(cx).workspaces.iter().find(|w| w.panes.iter().any(|p| p.id == *id))?;
                let order = order(ws);
                let i = order.iter().position(|p| p.id == *id)?;
                Some((format!("{}/{}", ws.name, i + 1), order[i].status))
            }
            ReadTarget::There { peer, name, id } => {
                let order = self.remote_order(peer);
                let i = order.iter().position(|p| p.id == *id)?;
                Some((format!("{name}:{}", i + 1), order[i].status))
            }
        }
    }

    /// `read_pane` with `wait`: reads once the pane's agent stops working. The status is this
    /// machine's, or what the pane's machine last said (it tells us of every change).
    #[allow(clippy::too_many_arguments)]
    fn read_later(&mut self, call: &str, pane_id: &str, a: &Value, target: ReadTarget, mut wait: mcp::PaneWait, window: &mut Window, cx: &mut Context<Self>) {
        let (call, pane_id, mut a) = (call.to_string(), pane_id.to_string(), a.clone());
        if let Some(a) = a.as_object_mut() {
            a.remove("wait");
        }
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let read = this.update_in(cx, |this, window, cx| {
                    let Some((at, status)) = this.find_target(&target, cx) else {
                        respond(&call, false, "That pane was closed.".to_string());
                        return true;
                    };
                    if !wait.poll(status_name(status)) {
                        return false;
                    }
                    // Its own workspace may share its name with another: the number as given is
                    // used while it still means this pane.
                    if this.read_target(&pane_id, &a, cx).as_ref() != Some(&target) {
                        a["pane"] = json!(at);
                        if this.read_target(&pane_id, &a, cx).as_ref() != Some(&target) {
                            respond(&call, false, "That pane moved while waiting. list_panes shows where it is now.".to_string());
                            return true;
                        }
                    }
                    NOTES.lock().unwrap().push((call.clone(), wait.note(status_name(status))));
                    match this.run_tool(&call, "read_pane", &pane_id, &a, window, cx) {
                        Outcome::Done(result) => respond(&call, result.is_ok(), result.unwrap_or_else(|e| e)),
                        Outcome::Later => {}
                    }
                    true
                });
                if !matches!(read, Ok(false)) {
                    return;
                }
                cx.background_executor().timer(mcp::PANE_POLL).await;
            }
        })
        .detach();
    }

    /// `pane` given as "machine/workspace/N" → "machine:N" in that machine's numbering.
    fn normalize_pane_ref(&self, a: &Value) -> Value {
        let mut a = a.clone();
        let Some(r) = a["pane"].as_str() else { return a };
        let parts: Vec<&str> = r.split('/').map(str::trim).collect();
        let [machine, workspace, n] = parts[..] else { return a };
        let (Ok(n), Ok((peer, name, _))) = (n.parse::<usize>(), self.machine(machine)) else { return a };
        let Some(m) = self.connect.mirrors.get(&peer) else { return a };
        let Some((ws_id, _)) = m.workspaces.iter().find(|(_, w)| w.eq_ignore_ascii_case(workspace)) else { return a };
        let order = self.remote_order(&peer);
        let in_ws: Vec<&super::connect_ui::RemotePane> = order.iter().filter(|p| p.workspace_id == *ws_id).collect();
        if let Some(target) = n.checked_sub(1).and_then(|i| in_ws.get(i))
            && let Some(k) = order.iter().position(|p| p.id == target.id)
        {
            a["pane"] = json!(format!("{name}:{}", k + 1));
        }
        a
    }

    /// A paired machine's agent running a tool here (see `connect_ui::on_tool_call`).
    pub(super) fn run_remote_sync_tool(&mut self, tool: &str, ws: &Workspace, me: &Pane, a: &Value, who: &str, cx: &mut Context<Self>) -> Result<String, String> {
        self.run_sync_tool(tool, ws, me, a, who, cx)
    }

    pub(super) fn run_sync_tool(&mut self, tool: &str, ws: &Workspace, me: &Pane, a: &Value, who: &str, cx: &mut Context<Self>) -> Result<String, String> {
        match tool {
            "list_panes" => {
                let s = self.state.read(cx);
                let home = crate::voice::home_pane(&me.id) == Some(HomePane::Conductor);
                let named = a["workspace"].as_str().map(str::trim).filter(|w| !w.is_empty());
                let local_caller = self.caller_local(&me.id, cx);
                let list = |ws: &Workspace| -> String {
                    let rows: Vec<String> = order(ws)
                        .iter()
                        .enumerate()
                        .map(|(i, p)| {
                            let mut parts = vec![format!("{}. {}", i + 1, s.provider_name(&p.provider)), status_name(p.status).to_string()];
                            parts.extend(self.account_note(&p.id, cx));
                            if p.local_only && !local_caller {
                                parts.push("local only (hidden from cloud agents)".to_string());
                            } else if let Some(t) = &p.worktree {
                                parts.push(format!("branch {}", t.branch));
                            }
                            if p.headless && !p.archived {
                                parts.push("sub-agent".to_string());
                            }
                            if p.archived {
                                parts.push("archived".to_string());
                            }
                            if p.id == me.id {
                                parts.push("(you)".to_string());
                            }
                            parts.join(" · ")
                        })
                        .collect();
                    let rows = if rows.is_empty() { "(no panes)".to_string() } else { rows.join("\n") };
                    format!("Workspace “{}” ({}):\n{rows}", ws.name, ws.root_dir)
                };
                if let Some(name) = named {
                    let w = s.workspace_named(name).ok_or_else(|| format!("No workspace “{name}” on this machine. list_workspaces lists them; list_remote_panes shows another machine's."))?;
                    return Ok(list(w));
                }
                if a["all"] == true || home {
                    let all: Vec<String> = s.workspaces.iter().filter(|w| w.is_user_workspace() || (w.is_no_project() && !w.panes.is_empty())).map(list).collect();
                    let sample = s.workspaces.iter().find(|w| w.is_user_workspace()).map_or("api", |w| w.name.as_str());
                    return Ok(format!("{}\n\nAddress a pane as \"workspace/N\" (e.g. read_pane \"{sample}/1\").", all.join("\n\n")));
                }
                Ok(list(ws))
            }
            "list_workspaces" => Ok(self.workspaces_text(cx)),
            "read_pane" => {
                let (ws, pane) = resolve_any(self.state.read(cx), ws, &a["pane"])?;
                let (ws, pane) = (&ws, &pane);
                self.thread_was_read(&me.id, &pane.id, pane.status);
                let lines = a["lines"].as_f64().unwrap_or(80.0).clamp(1.0, 400.0) as usize;
                // A WinferCode pane is a chat, not a terminal screen: its transcript.
                // Its open question follows, in full: the screen may cut it or not show it at all.
                let asks = self.pane_asks(&pane.id, cx).map_or_else(String::new, |q| format!("\n\n{}", q.describe()));
                if let Some(model) = self.code_models.get(&pane.id) {
                    let md = model.read(cx).state.export_markdown();
                    let all: Vec<&str> = md.lines().collect();
                    let text = all[all.len().saturating_sub(lines)..].join("\n");
                    return Ok(if text.trim().is_empty() { "(no messages yet)".to_string() } else { text } + &asks);
                }
                let session = SESSIONS.get(&pane.id).ok_or_else(|| format!("{} hasn't started yet.", describe(self.state.read(cx), ws, pane)))?;
                let text = session.read_text(lines);
                Ok(if text.is_empty() { "(no output yet)".to_string() } else { text } + &asks)
            }
            "send_to_pane" => {
                let (ws, pane) = resolve_any(self.state.read(cx), ws, &a["pane"])?;
                let ws = &ws;
                if pane.id == me.id {
                    return Err("That's your own pane.".to_string());
                }
                let text = a["text"].as_str().unwrap_or_default();
                if text.is_empty() {
                    return Err("text is empty".to_string());
                }
                // An orchestrator's message wouldn't answer an open question (and in a terminal
                // picker its Enter would pick whatever is highlighted).
                let orchestrator = crate::voice::is_orchestrator(&me.id) || me.id.starts_with("remote:");
                if orchestrator
                    && let Some(q) = self.pane_asks(&pane.id, cx)
                    && (a["submit"] != false || !self.is_code_pane(&pane, cx))
                {
                    return Err(format!("Not sent: it's waiting on a question, which a message doesn't answer. Answer it with answer_agent (then send the rest), or ask the user.\n\n{}", q.describe()));
                }
                if me.id == crate::voice::CONDUCTOR {
                    self.conductor_takes_pane(&pane.id, cx)?;
                }
                let mut sent = self.send_text(&pane.id, text, a["submit"] != false, cx)?;
                if a["submit"] != false && self.thread_was_asked(&me.id, &pane.id, pane.status) {
                    self.save_home(cx);
                    sent = format!("{sent} {}", super::thread_waits::WAITING);
                }
                let target = describe(self.state.read(cx), ws, &pane);
                let line: String = text.lines().next().unwrap_or("").chars().take(80).collect();
                self.update_state(cx, |s| s.log_activity(&ws.id, format!("{who} → {target}: {line}"), Some(me.provider.clone())));
                Ok(sent)
            }
            "spawn_agent" => {
                let wanted = a["provider"].as_str().unwrap_or_default();
                let s = self.state.read(cx);
                let other = a["workspace"].as_str().and_then(|w| s.workspace_named(w)).filter(|w| w.id != ws.id).cloned();
                let ws = other.as_ref().unwrap_or(ws);
                let Some(provider) = s.providers.iter().find(|p| p.id == wanted && p.installed).cloned() else {
                    let available: Vec<&str> = s.providers.iter().filter(|p| p.installed).map(|p| p.id.as_str()).collect();
                    return Err(format!("Unknown or uninstalled provider “{wanted}”. Available: {}.", available.join(", ")));
                };
                // A task orchestrator's agents work on its task: name their worktrees after it.
                let task_goal = match crate::voice::home_pane(&me.id) {
                    Some(HomePane::Task(t)) => self.task_goal(&t),
                    _ => None,
                };
                // Whose the new agent is: a task orchestrator's (or a Home-run thread's agent's)
                // joins that task as its sub-thread; a shell is a plain pane; any other agent
                // starts a thread of the user's own, saved and in the sidebar (start_thread).
                let parent = match crate::voice::home_pane(&me.id) {
                    Some(HomePane::Task(t)) => Some(t.to_string()),
                    _ => super::home_nav::owning_task(&self.home.tasks, &me.id, None).filter(|t| self.task(t).is_some_and(|t| t.managed())).map(str::to_string),
                };
                let sub_thread = parent.is_some() || should_spawn_headless(me, &provider.id, false);
                let headless = sub_thread && provider.id != "shell" && !s.open_sub_threads_as_panes();
                let title = a["title"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
                // Its result comes back to the agent that starts it.
                let waits = provider.id != "shell" && super::thread_waits::spawn_waits(a) && self.can_wait(&me.id, cx);
                let told = match waits {
                    true => format!(" {}", super::thread_waits::WAITING),
                    false if a["wait"] == false => format!(" {}", super::thread_waits::NOT_WAITING),
                    false => String::new(),
                };
                let report = if waits { super::thread_waits::REPORT_NOTE } else { "" };
                let opts = AddPane {
                    task_goal,
                    // The name the spawning agent gives it (its orchestrator's, for a task's agents).
                    orchestrator_title: title.clone(),
                    workspace_id: Some(ws.id.clone()),
                    prompt: a["prompt"].as_str().filter(|s| !s.trim().is_empty()).map(|p| format!("{p}{report}")),
                    worktree: a["worktree"].as_bool(),
                    model: match a["model"].as_str().map(str::trim).filter(|m| !m.is_empty() && *m != "default") {
                        // A model as said ("haiku") becomes the spec or id the agent takes.
                        Some(m) => self.resolve_model_for(&provider.id, None, m, false, cx)?.spec,
                        None => None,
                    },
                    effort: a["effort"].as_str().map(str::trim).filter(|e| !e.is_empty() && *e != "default").map(str::to_string),
                    split_from: (!headless).then(|| me.id.clone()).filter(|id| ws.panes.iter().any(|p| p.id == *id && !p.headless)),
                    headless,
                    ..Default::default()
                };
                if !sub_thread && provider.id != "shell" {
                    let (task, new_id) = self.start_session(&provider.id, opts, cx)?;
                    let mut task = task.ok_or_else(|| "Couldn't start it as a thread.".to_string())?;
                    if let Some(name) = title
                        && let Some(t) = self.task_mut(&task.id)
                    {
                        t.name = name;
                        t.custom_name = true;
                        task = t.clone();
                    }
                    if waits {
                        self.wait_for_thread(&me.id, &new_id, if task.name.is_empty() { &task.goal } else { &task.name });
                    }
                    self.save_home(cx);
                    self.update_state(cx, |s| s.log_activity(&ws.id, format!("{who} started {} as {}", provider.name, task.title()), Some(me.provider.clone())));
                    let s = self.state.read(cx);
                    let fresh = s.workspaces.iter().find(|w| w.id == ws.id).cloned().unwrap_or_default();
                    let index = order(&fresh).iter().position(|p| p.id == new_id).unwrap_or(0) + 1;
                    let name = if task.custom_name { format!("“{}”", task.name) } else { task.title() };
                    return Ok(format!("Started {} as a new thread, {name} (pane {index}): the user sees it in the sidebar and can open its chat.{told}", provider.name));
                }
                let wait_title = title.unwrap_or_else(|| provider.name.clone());
                let new_id = self.state.update(cx, |s, cx| {
                    let id = s.add_pane(&provider.id, opts);
                    s.log_activity(&ws.id, format!("{who} started {}", provider.name), Some(me.provider.clone()));
                    cx.notify();
                    id
                });
                if let Some(t) = parent.filter(|_| provider.id != "shell") {
                    if matches!(crate::voice::home_pane(&me.id), Some(HomePane::Task(_))) {
                        self.home_owns(&me.id, &new_id, cx);
                    }
                    self.mark_sub_start(&me.id, &new_id, cx);
                    self.task_gets_pane(&t, &new_id, cx);
                } else if self.is_users_pane(&me.id) {
                    // What the user's own agents start is theirs too.
                    self.note_direct_pane(&new_id);
                    self.save_home(cx);
                }
                if waits {
                    self.wait_for_thread(&me.id, &new_id, &wait_title);
                    self.save_home(cx);
                }
                let s = self.state.read(cx);
                let fresh = s.workspaces.iter().find(|w| w.id == ws.id).cloned().unwrap_or_default();
                if headless || ws.id != s.active_workspace_id || s.view() != View::Workspace {
                    self.start_detached(&new_id, cx);
                } else {
                    self.start_unless_drawn(&new_id, cx);
                }
                let index = order(&fresh).iter().position(|p| p.id == new_id).unwrap_or(0) + 1;
                let what = if provider.id == "shell" { "pane" } else { "sub-thread, pane" };
                Ok(format!("Started {} as {what} {index}.{told}", provider.name))
            }
            "notify_user" => {
                let message = a["message"].as_str().unwrap_or("An agent needs you").to_string();
                status::report(&self.state, &me.id, AgentStatus::NeedsInput, Some(message), cx);
                Ok("The user has been notified.".to_string())
            }
            // Home's orchestrators look after every account, not their own.
            "usage_status" if crate::voice::is_orchestrator(&me.id) => {
                let rows = self.usage_left_rows(cx);
                Ok(if rows.is_empty() {
                    "No usage known yet for the signed-in accounts.".to_string()
                } else {
                    rows.iter().map(|(label, left)| format!("{label}: {:.0}% left", left.round())).collect::<Vec<_>>().join("\n")
                })
            }
            "usage_status" => Ok(self.tool_usage_status(me, cx)),
            "wait_for_usage_reset" => self.tool_wait(me, a, cx),
            other => Err(format!("Unknown tool {other}")),
        }
    }

    fn tool_open_url(&mut self, call: String, url: String, new_tab: bool, workspace: &str, who: String, provider: String, cx: &mut Context<Self>) {
        let mode = if new_tab { crate::ui::browser::OpenMode::NewTab } else { crate::ui::browser::OpenMode::ReuseSite };
        let opened = self.browser.update(cx, |b, cx| b.open_url(url.clone(), mode, Some(workspace.to_string()), cx));
        let workspace = workspace.to_string();
        cx.spawn(async move |this, cx| {
            let result = opened.await;
            let (text, activity) = match result {
                Ok(Some(previous)) => (
                    format!(
                        "Took over the open tab \"{0}\" ({1}), which already showed this site, and opened {url} in it. To keep working there, select that tab with your browser tools (list the tabs, then select the one now on {url}) instead of opening a new tab.",
                        previous.0, previous.1
                    ),
                    format!("{who} took over {} for {url}", previous.0),
                ),
                Ok(None) => (format!("Opened {url} in a new tab of the browser panel."), format!("{who} opened {url}")),
                Err(err) => {
                    respond(&call, true, format!("Couldn't open {url} in the browser panel: {err}"));
                    return;
                }
            };
            respond(&call, true, text);
            let _ = this.update(cx, |this, cx| this.update_state(cx, |s| s.log_activity(&workspace, activity, Some(provider))));
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn tool_open_file(&mut self, call: String, path: String, cwd: String, line: Option<usize>, on_screen: bool, route_desktop: bool, workspace: String, who: String, provider: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (query, base) = (path.clone(), cwd.clone());
            let found = tauri::async_runtime::spawn(async move { winfer_backend::files::files_resolve(base, vec![query], None).await }).await.ok().and_then(|r| r.into_iter().next().flatten());
            let Some(found) = found else {
                respond(&call, false, format!("No file at {path} (relative paths start from {cwd})."));
                return;
            };
            let desktop_wanted = if route_desktop {
                let path_copy = found.clone();
                tauri::async_runtime::spawn(async move { crate::desktop::cards::wanted_from_file(&path_copy) }).await.ok().flatten()
            } else {
                None
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(wanted) = desktop_wanted {
                    match wanted {
                        Ok(wanted) => {
                            let ws_id = workspace.clone();
                            let found_log = found.clone();
                            this.desktop_show_wanted(wanted, cx, move |this, result, cx| {
                                let ok = result.is_ok();
                                if ok {
                                    this.update_state(cx, |s| s.log_activity(&ws_id, format!("{who} opened {found_log} on the desktop"), Some(provider)));
                                }
                                respond(&call, ok, result.unwrap_or_else(|e| e));
                            });
                            return;
                        }
                        Err(e) => {
                            respond(&call, false, e);
                            return;
                        }
                    }
                }
                this.viewer.update(cx, |v, cx| v.open(found.clone(), line, !on_screen, cx));
                this.update_state(cx, |s| s.log_activity(&workspace, format!("{who} opened {found}"), Some(provider)));
                respond(&call, true, if on_screen { format!("Showing {found} in the file viewer.") } else { format!("Added {found} to the file viewer (the user is in another workspace).") });
            });
        })
        .detach();
    }

    /// A chat handed over its plan for approval: show the plan file in the file viewer (in the
    /// background when the user is elsewhere), like an agent's `open_file`.
    pub(super) fn show_handed_plan(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        let Some(model) = self.code_models.get(pane_id).cloned() else { return };
        let Some(file) = model.update(cx, |m, _| m.state.show_plan.take()) else { return };
        let s = self.state.read(cx);
        let Some(ws) = s.workspaces.iter().find(|w| w.panes.iter().any(|p| p.id == pane_id)) else { return };
        let ws_id = ws.id.clone();
        let pane = ws.panes.iter().find(|p| p.id == pane_id);
        let provider = pane.map(|p| p.provider.clone());
        let remote_peer = pane.and_then(|p| p.remote.as_ref().map(|r| r.peer.clone()));
        let on_screen = s.view() == View::Overview || (s.view() == View::Workspace && ws_id == s.active_workspace_id);
        let name = std::path::Path::new(&file).file_name().map_or_else(|| file.clone(), |n| n.to_string_lossy().into_owned());
        self.viewer.update(cx, |v, cx| match remote_peer {
            Some(peer) => v.open_remote(&peer, file, None, !on_screen, cx),
            None => v.open(file, None, !on_screen, cx),
        });
        self.update_state(cx, |s| s.log_activity(&ws_id, format!("Plan ready for approval: {name}"), provider));
    }

    /// Starts a pane's process without showing it (an agent started in a background workspace).
    pub(super) fn start_detached(&mut self, id: &str, cx: &mut Context<Self>) {
        let s = self.state.read(cx);
        let Some(pane) = s.pane(id).cloned() else { return };
        let settings = terminal::SpawnSettings::of(s, &pane);
        if self.uses_code(&pane.provider, id, cx) {
            self.code_model(id, cx);
            return;
        }
        let session = SESSIONS.get_or_create(id, &self.events);
        session.resize(120, 32);
        self.keep_settled_down(id, &session, cx);
        terminal::spawn(session, pane, settings, self.events.clone());
    }

    /// A new pane that shows starts when it's drawn, at its real size. While winfer's window is
    /// covered or on another Space nothing is drawn: it starts anyway after a moment.
    pub(super) fn start_unless_drawn(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |this, cx| {
                let started = this.code_models.contains_key(&id) || SESSIONS.get(&id).is_some_and(|s| s.spawned.load(std::sync::atomic::Ordering::Relaxed));
                if !started {
                    this.start_detached(&id, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn answer_question(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(pending) = self.questions.front_mut() else { return };
        pending.answers.push(text);
        if pending.answers.len() < pending.questions.len() {
            self.reset_question_input(window, cx);
            self.mobile_home_status(cx);
            return cx.notify();
        }
        let done = self.questions.pop_front().unwrap();
        respond(&done.call, true, answers_text(&done.questions, &done.answers));
        self.finish_question(&done.pane_id, true, window, cx);
    }

    pub(super) fn dismiss_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(done) = self.questions.pop_front() {
            respond(&done.call, true, DISMISSED.to_string());
            self.finish_question(&done.pane_id, true, window, cx);
        }
    }

    /// A question left the queue; `shown`: it was the one the dialog showed.
    pub(super) fn finish_question(&mut self, pane_id: &str, shown: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.read(cx).pane(pane_id).is_some_and(|p| p.status == AgentStatus::NeedsInput) {
            status::report(&self.state, pane_id, AgentStatus::Working, None, cx);
        }
        if shown {
            self.reset_question_input(window, cx);
            self.question_picked.clear();
            self.focused_view = None;
        }
        if crate::voice::is_orchestrator(pane_id) {
            self.mobile_home_status(cx);
        }
        cx.notify();
    }

    /// Questions of panes that closed, and questions nobody answered in time.
    pub(super) fn expire_questions(&mut self, cx: &mut Context<Self>) {
        let (mut keep, mut gone) = (std::collections::VecDeque::new(), Vec::new());
        for q in std::mem::take(&mut self.questions) {
            // Home's orchestrators aren't panes: theirs last while their session does.
            let asker_runs = self.state.read(cx).pane(&q.pane_id).is_some() || self.home_model(&q.pane_id).is_some();
            if asker_runs && q.asked_at.elapsed() < ASK_TIMEOUT {
                keep.push_back(q);
            } else {
                gone.push(q);
            }
        }
        self.questions = keep;
        let home = gone.iter().any(|q| crate::voice::is_orchestrator(&q.pane_id));
        for q in gone {
            respond(&q.call, true, DISMISSED.to_string());
        }
        if home {
            self.mobile_home_status(cx);
        }
    }

    /// Tells the agent in `pane` something: now, or when its turn is over.
    pub(super) fn agent_told(&mut self, pane: String, text: String, cx: &mut Context<Self>) {
        if !self.orchestrator_note(&pane, text.clone(), cx) {
            self.bg_notes.entry(pane).or_default().push(text);
            self.deliver_bg_notes(cx);
        }
    }

    /// Types queued background-task notes into panes whose agent is idle.
    pub(super) fn deliver_bg_notes(&mut self, cx: &mut Context<Self>) {
        if self.bg_notes.is_empty() {
            return;
        }
        let queued = std::mem::take(&mut self.bg_notes);
        for (id, notes) in queued {
            let Some(pane) = self.state.read(cx).pane(&id).cloned() else { continue };
            if matches!(pane.status, AgentStatus::Working | AgentStatus::NeedsInput) {
                self.bg_notes.insert(id, notes);
            } else {
                self.type_into(&id, &notes.join("\n\n"), false, cx);
                if let Some(session) = SESSIONS.get(&id) {
                    session.send("\r");
                }
            }
        }
    }
}

pub(super) fn status_name(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Idle => "idle",
        AgentStatus::Working => "working",
        AgentStatus::NeedsInput => "needs-input",
        AgentStatus::Done => "done",
        AgentStatus::Error => "error",
    }
}

#[cfg(test)]
mod tests {
    use super::{HomePane, answers_text, home_may_ask, parse_questions};
    use serde_json::json;

    #[test]
    fn which_home_orchestrators_may_ask() {
        assert!(home_may_ask(HomePane::Task("t1"), false));
        assert!(home_may_ask(HomePane::Conductor, true));
        assert!(!home_may_ask(HomePane::Conductor, false));
    }

    #[test]
    fn questions_are_cleaned() {
        let raw = json!([
            { "question": " Which? ", "header": "H", "multiSelect": true, "options": ["a", " ", { "label": "b", "description": "d" }] },
            { "question": "  " },
        ]);
        let parsed = parse_questions(&raw);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].question, "Which?");
        assert!(parsed[0].multi);
        assert_eq!(parsed[0].options.len(), 2);
        assert_eq!(parsed[0].options[1].description.as_deref(), Some("d"));
        assert_eq!(answers_text(&parsed, &["a".to_string()]), "The user answered:\n\"Which?\" → \"a\"");
    }
}
