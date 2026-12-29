//! Everything live voice can do, as Realtime API function tools: winfer's UI actions (the tool
//! registry of `tools/registry.ts`, mapped onto the command bus) and the agent tools agents get
//! over MCP (port of `features/voice/live/tools.ts`).

use super::commands::{Command, PaneRef, ViewTarget};
use super::*;
use crate::model::Overlay;
use crate::model::layout::Preset;
use serde_json::{Value, json};

#[cfg(debug_assertions)]
#[path = "voice_check.rs"]
mod voice_check;

pub const END_CONVERSATION: &str = "end_conversation";
pub const ORCHESTRATE: &str = "orchestrate";

/// The pane arguments every pane tool takes.
fn pane_param() -> Value {
    json!({ "type": "string", "description": "Pane number as listed (1, 2, …) or pane id" })
}

/// A target for tools that act on one pane.
fn single_target_param() -> Value {
    json!({ "type": "string", "description": "Pane number (1, 2, …) or id; focused (default) for the focused pane" })
}

/// A target for tools that can act on every pane at once.
fn target_param() -> Value {
    json!({ "type": "string", "description": "Pane number (1, 2, …) or id; focused (default) for the focused pane; all for every pane" })
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    let mut parameters = json!({ "type": "object", "properties": properties });
    if !required.is_empty() {
        parameters["required"] = json!(required);
    }
    json!({ "type": "function", "name": name, "description": description, "parameters": parameters })
}

/// Tools the model must confirm with the user before running.
const DESTRUCTIVE: [&str; 6] = ["close_pane", "close_all_panes", "discard_worktree", "merge_worktree", "interrupt_all", "update_app"];

/// The agent tools, described for voice (no calling pane: "the user's workspace").
pub fn agent_tools() -> Vec<Value> {
    vec![
        tool("list_panes", "List the panes in the current workspace: number, agent, status (working, needs-input, done, idle, error), branch.", json!({}), &[]),
        tool("read_pane", "Read the latest terminal output of a pane, e.g. to tell the user what an agent did, is doing or is asking.", json!({ "pane": pane_param(), "lines": { "type": "integer", "description": "Lines from the end (default 60)" } }), &["pane"]),
        tool("send_to_pane", "Type a message into a pane, e.g. an instruction for an agent or a command in a shell pane. Submits unless submit is false. Write the message as the agent should receive it.", json!({ "pane": pane_param(), "text": { "type": "string" }, "submit": { "type": "boolean" } }), &["pane", "text"]),
        tool("spawn_agent", "Start one new agent pane, optionally with a first prompt and its own git worktree. Providers: the installed agent ids, or shell.", json!({ "provider": { "type": "string" }, "prompt": { "type": "string" }, "worktree": { "type": "boolean" } }), &["provider"]),
        tool("open_url", "Open a URL in winfer's browser panel (reuses a tab already on that site unless new_tab).", json!({ "url": { "type": "string" }, "new_tab": { "type": "boolean" } }), &["url"]),
        tool("open_file", "Show a file in winfer's file viewer (markdown and HTML rendered, images shown, videos played). Relative paths start at the workspace folder.", json!({ "path": { "type": "string" }, "line": { "type": "number" } }), &["path"]),
        tool("usage_status", "How much of an agent's plan usage is left (5-hour and weekly windows, resets): the agent of the pane given, else of the focused pane.", json!({ "pane": pane_param() }), &[]),
    ]
}

/// winfer's UI actions as tools.
pub fn registry_tools(providers: &[(String, String)]) -> Vec<Value> {
    let names: Vec<String> = providers.iter().map(|(id, name)| format!("{id} ({name})")).collect();
    let counts: Value = providers.iter().map(|(id, _)| (id.clone(), json!({ "type": "integer", "minimum": 0, "maximum": 9 }))).collect::<serde_json::Map<_, _>>().into();
    let confirmed = json!({ "type": "boolean", "description": "True only after the user said yes to doing this" });
    let mut tools = vec![
        tool("spawn_panes", &format!("Open, start, launch or spin up new agents, terminals or windows, one or several, optionally with a specific model or in their own worktrees. Names may be misheard: cloud means Claude, codecs means Codex. Providers: {}", names.join(", ")),
            json!({ "counts": { "type": "object", "description": "How many new panes of each provider", "properties": counts }, "total": { "type": "integer", "minimum": 0, "maximum": 9, "description": "How many new panes in total when no provider is named" }, "prompt": { "type": "string", "description": "What the new agents should be told to do, if anything" }, "model": { "type": "string", "description": "A model the user named, e.g. opus" }, "worktree": { "type": "boolean", "description": "Start each new agent in its own git worktree and branch" } }), &[]),
        tool("close_pane", "Close a pane and stop its agent.", json!({ "target": target_param() }), &[]),
        tool("close_all_panes", "Close every pane in the workspace.", json!({}), &[]),
        tool("focus_pane", "Focus a pane, or move focus left, right, up or down.", json!({ "target": single_target_param(), "direction": { "type": "string", "enum": ["left", "right", "up", "down"] } }), &[]),
        tool("focus_attention", "Focus the next pane that needs the user (asking, finished or failed).", json!({}), &[]),
        tool("zoom_pane", "Zoom a pane to fill the workspace, or restore it.", json!({ "target": single_target_param() }), &[]),
        tool("archive_pane", "Archive a pane (keep it running, out of the way), or bring it back with restore: true. Archived panes are numbered after the others, as list_panes shows.", json!({ "target": target_param(), "restore": { "type": "boolean" } }), &[]),
        tool("show_archive", "Show the archived panes.", json!({}), &[]),
        tool("show_overview", "Show every workspace's panes at once, or (called again) go back to the workspace.", json!({}), &[]),
        tool("set_layout", "Arrange the panes with a layout preset.", json!({ "preset": { "type": "string", "enum": ["auto", "main-stack", "grid", "columns", "rows"] } }), &["preset"]),
        tool("equalize_panes", "Make all panes the same size.", json!({}), &[]),
        tool("switch_workspace", "Go to another workspace by number or name.", json!({ "workspace": { "type": "string", "description": "Workspace number (1, 2, …) or name" } }), &["workspace"]),
        tool("create_workspace", "Open the Add workspace dialog: the workspace is created only once the user picks a folder or clones a git repository there.", json!({}), &[]),
        tool("change_model", "Switch a pane's agent to another model. A WinferCode pane switches in place and keeps its conversation; a CLI agent switches in place where it can, else restarts on the model and resumes.", json!({ "target": target_param(), "model": { "type": "string", "description": "The model as the user said it (haiku, claude opus, gemini neon, gpt luna) or a spec (claude/haiku); default for a CLI's own default" } }), &["model"]),
        tool("interrupt_agent", "Interrupt (Esc; Ctrl-C in a shell) an agent that is working.", json!({ "target": target_param() }), &[]),
        tool("interrupt_all", "Interrupt every agent in the workspace.", json!({}), &[]),
        tool("approve_agent", "Approve what an agent is asking permission for (only while it is asking).", json!({ "target": target_param() }), &[]),
        tool("broadcast", "Send the same message to every agent pane in the workspace (not shells), or to the panes given. Submits unless submit is false.", json!({ "text": { "type": "string" }, "submit": { "type": "boolean" }, "panes": { "type": "array", "items": { "type": "string" }, "description": "Pane numbers or ids; default every agent pane" } }), &["text"]),
        tool("show_progress", "Open the sessions overview with each agent's progress (stays open if it is).", json!({}), &[]),
        tool("show_history", "Open the history of finished work (stays open if it is).", json!({}), &[]),
        tool("review_work", "Open the review inbox with finished work to look over and merge (stays open if it is).", json!({}), &[]),
        tool("show_changes", "Show an agent's uncommitted changes (diff).", json!({ "target": single_target_param() }), &[]),
        tool("merge_worktree", "Merge a pane's worktree branch into its base now; no dialog, the user's yes to you is the confirmation. Says the merge commit, or why nothing was merged (conflicts are aborted).", json!({ "target": single_target_param(), "commit": { "type": "boolean", "description": "First commit the worktree's uncommitted changes; only after the user said yes to that" } }), &[]),
        tool("discard_worktree", "Throw a pane's worktree and branch away now and close the pane; unmerged work is lost. No dialog: the user's yes to you is the confirmation.", json!({ "target": single_target_param() }), &[]),
        tool("toggle_worktrees", "Set whether new agents in this workspace get their own git worktree (on), or switch it.", json!({ "on": { "type": "boolean", "description": "true: worktrees, false: none; leave out to switch" } }), &[]),
        tool("open_in_editor", "Open a pane's folder (its worktree if it has one) in the user's code editor; with no pane focused, the workspace folder.", json!({ "target": single_target_param() }), &[]),
        tool("toggle_sidebar", "Show or hide the sidebar.", json!({ "show": { "type": "boolean", "description": "true shows, false hides; leave out to switch" } }), &[]),
        tool("toggle_browser", "Show or hide the side panel (browser, files, terminal, device).", json!({ "show": { "type": "boolean", "description": "true shows, false hides; leave out to switch" } }), &[]),
        tool("show_side_panel", "Show a tab of the side panel.", json!({ "panel": { "type": "string", "enum": ["browser", "android", "terminal", "files"] } }), &["panel"]),
        tool("browser_close_tab", "Close the browser's current tab.", json!({}), &[]),
        tool("pick_element", "Turn on pick mode in the browser: the user then clicks an element on the page and it goes to the agent.", json!({}), &[]),
        tool("set_theme", "Change the color theme.", json!({ "theme": { "type": "string", "description": "A theme id" } }), &["theme"]),
        tool("open_settings", "Open the settings, optionally on one page.", json!({ "page": { "type": "string", "enum": super::settings::settings_pages().into_iter().map(|(id, _)| id).collect::<Vec<_>>() } }), &[]),
        tool("show_shortcuts", "Show the keyboard shortcuts (stays open if it is).", json!({}), &[]),
        tool("load_recipe", "Start a saved recipe (a set of agents and a layout).", json!({ "recipe": { "type": "string", "description": "The recipe's id or name" } }), &["recipe"]),
    ];
    for t in &mut tools {
        let name = t["name"].as_str().unwrap_or_default().to_string();
        if DESTRUCTIVE.contains(&name.as_str()) {
            t["parameters"]["properties"]["confirmed"] = confirmed.clone();
            let d = format!("{} Ask the user to confirm first.", t["description"].as_str().unwrap_or_default());
            t["description"] = json!(d);
        }
    }
    tools
}

/// Hands a request to Home's orchestrator (`home.rs`), the agent that works for the user across
/// every workspace and machine.
pub fn orchestrate_tool() -> Value {
    tool(
        ORCHESTRATE,
        "Hand a request to Home's orchestrator, an agent working for the user across every workspace and paired machine, with full access: git, files, shell, tests, panes, tasks, the browser, earlier chats. Use it for anything that needs looking into or several steps: what changed or what an agent did, planning work and giving it to agents as tasks, reviewing and merging their work. It answers later in a [winfer] Orchestrator message.",
        json!({ "request": { "type": "string", "description": "The user's request in their words, with the context that matters" }, "fresh": { "type": "boolean", "description": "Start a new orchestrator conversation first (the user wants to start over)" } }),
        &["request"],
    )
}

pub fn end_tool() -> Value {
    tool(END_CONVERSATION, "End the voice conversation, when the user says goodbye or asks you to stop listening.", json!({}), &[])
}

pub const USE_BROWSER: &str = "use_browser";
pub const BG: &str = "run_in_background";
/// The answer to `end_conversation`, which goes out with any other results of the same turn.
pub const ENDING: &str = "Ending the conversation now. Say nothing more.";

pub fn use_browser_tool() -> Value {
    tool(USE_BROWSER, "Load the tools to see and control web pages in winfer's browser (snapshot, click, type, fill forms, console). Call before acting on a page.", json!({}), &[])
}

pub fn bg_tool() -> Value {
    tool(
        BG,
        "Run a long-running command (dev server, watcher, build) in the workspace folder in the background; or list the ones voice started, or stop one by its id.",
        json!({
            "command": { "type": "string", "description": "The shell command to start" },
            "name": { "type": "string", "description": "A 2-5 word name shown to the user, e.g. vite dev server" },
            "action": { "type": "string", "enum": ["start", "list", "stop"], "description": "Default: start when a command is given, else list" },
            "id": { "type": "string", "description": "stop: the task id start returned" },
        }),
        &[],
    )
}

/// `run_in_background`'s arguments as winfer's `bg` tool takes them.
pub fn bg_args(a: &Value) -> Result<Value, String> {
    let text = |k: &str| a[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let command = text("command").or_else(|| text("cmd"));
    match text("action").as_deref().unwrap_or(if command.is_some() { "start" } else { "list" }) {
        "start" => {
            let cmd = command.ok_or("Which command should run?")?;
            let name = text("name").unwrap_or_else(|| cmd.chars().take(40).collect());
            Ok(json!({ "action": "start", "cmd": cmd, "name": name, "description": "Started from live voice" }))
        }
        "stop" => Ok(json!({ "action": "stop", "id": text("id").ok_or("Which task? Give the id start returned (list shows them).")? })),
        "list" => Ok(json!({ "action": "list" })),
        other => Err(format!("Unknown action “{other}”: use start, list or stop.")),
    }
}

/// Every tool live voice gets, cleaned for the model: the agent tools, winfer's UI actions, the
/// browser's tools once loaded (`web`, else `use_browser` to load them), background commands,
/// reminders, Home's orchestrator and ending the conversation.
pub fn voice_tool_list(providers: &[(String, String)], web: Option<&[Value]>) -> Vec<Value> {
    let mut tools = agent_tools();
    tools.extend(registry_tools(providers));
    match web {
        Some(list) => tools.extend(list.iter().cloned()),
        None => tools.push(use_browser_tool()),
    }
    tools.push(bg_tool());
    tools.push(json!({ "type": "function", "name": "remind", "description": super::schedule::REMIND_DESCRIPTION, "parameters": super::schedule::remind_schema() }));
    tools.push(orchestrate_tool());
    tools.push(end_tool());
    // A browser tool can't shadow one of winfer's own.
    let mut seen = std::collections::HashSet::new();
    tools.retain(|t| seen.insert(t["name"].as_str().unwrap_or_default().to_string()));
    tools.iter().map(clean).collect()
}

const MAX_ENUM: usize = 40;
const MAX_DESCRIPTION: usize = 300;

/// Plain JSON schema the realtime model accepts: only type/description/properties/required/items/enum,
/// a single type, short descriptions and enums.
pub fn sanitize_schema(schema: &Value) -> Value {
    let Some(src) = schema.as_object() else { return json!({ "type": "string" }) };
    let mut out = serde_json::Map::new();
    let ty = match &src.get("type") {
        Some(Value::String(t)) => t.clone(),
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).find(|t| *t != "null").unwrap_or("string").to_string(),
        _ if src.contains_key("properties") => "object".into(),
        _ => "string".into(),
    };
    out.insert("type".into(), json!(ty));
    let mut description = src.get("description").and_then(Value::as_str).unwrap_or_default().to_string();
    if let Some(list) = src.get("enum").and_then(Value::as_array) {
        if list.len() <= MAX_ENUM {
            out.insert("enum".into(), Value::Array(list.clone()));
        } else {
            let some: Vec<String> = list.iter().take(MAX_ENUM).map(|v| v.as_str().map_or(v.to_string(), str::to_string)).collect();
            description = format!("{description} One of: {}, …", some.join(", ")).trim().to_string();
        }
    }
    if !description.is_empty() {
        out.insert("description".into(), json!(description.chars().take(MAX_DESCRIPTION).collect::<String>()));
    }
    if ty == "object" {
        let props = src.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
        out.insert("properties".into(), Value::Object(props.iter().map(|(k, v)| (k.clone(), sanitize_schema(v))).collect()));
        let required: Vec<&Value> = src.get("required").and_then(Value::as_array).map(|r| r.iter().filter(|n| n.as_str().is_some_and(|n| props.contains_key(n))).collect()).unwrap_or_default();
        if !required.is_empty() {
            out.insert("required".into(), json!(required));
        }
    }
    if ty == "array" {
        out.insert("items".into(), sanitize_schema(src.get("items").unwrap_or(&json!({ "type": "string" }))));
    }
    Value::Object(out)
}

/// A tool as the model gets it: short description, plain schema.
pub fn clean(tool: &Value) -> Value {
    json!({
        "type": "function",
        "name": tool["name"],
        "description": tool["description"].as_str().unwrap_or_default().chars().take(MAX_DESCRIPTION).collect::<String>(),
        "parameters": sanitize_schema(&tool["parameters"]),
    })
}

/// Whether a tool needs the user's yes first (`update_app` only to install).
pub fn needs_confirmation(name: &str, args: &Value) -> bool {
    DESTRUCTIVE.contains(&name) && args["confirmed"] != true && !(name == "update_app" && args["action"] != "install")
}

/// A pane argument as a command target: a number, an id, or the focused pane.
pub fn pane_ref(v: &Value) -> PaneRef {
    match v {
        Value::Number(n) => n.as_u64().map_or(PaneRef::Focused, |n| PaneRef::Index(n as usize)),
        Value::String(s) if s.is_empty() || s == "focused" => PaneRef::Focused,
        Value::String(s) if s.bytes().all(|b| b.is_ascii_digit()) => PaneRef::Index(s.parse().unwrap_or(1)),
        Value::String(s) => PaneRef::Id(s.clone()),
        _ => PaneRef::Focused,
    }
}

/// What the registry needs to know about the app to turn a request into commands.
pub struct Context {
    /// (id, name) of installed providers.
    pub providers: Vec<(String, String)>,
    /// Pane ids in layout order.
    pub panes: Vec<String>,
    /// (id, name) of workspaces.
    pub workspaces: Vec<(String, String)>,
    /// Ids of the workspaces mirrored from other machines (not numbered, like the shortcuts).
    pub remote_workspaces: Vec<String>,
    /// Archived pane ids of the current workspace.
    pub archived: Vec<String>,
    pub themes: Vec<String>,
    /// (id, name) of saved recipes.
    pub recipes: Vec<(String, String)>,
}

fn preset(name: &str) -> Option<Preset> {
    Some(match name {
        "auto" => Preset::Auto,
        "main-stack" => Preset::MainStack,
        "grid" => Preset::Grid,
        "columns" => Preset::Columns,
        "rows" => Preset::Rows,
        _ => return None,
    })
}

/// The commands a registry tool stands for.
pub fn registry_commands(name: &str, a: &Value, ctx: &Context) -> Result<Vec<Command>, String> {
    use Command as C;
    let target = pane_ref(&a["target"]);
    let all = a["target"] == "all";
    if all && ctx.panes.is_empty() && !(name == "archive_pane" && a["restore"] == true) {
        return Err("There are no panes in this workspace.".into());
    }
    let per_pane = |make: &dyn Fn(PaneRef) -> C| -> Vec<C> {
        if all { ctx.panes.iter().map(|id| make(PaneRef::Id(id.clone()))).collect() } else { vec![make(target.clone())] }
    };
    let text = |k: &str| a[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    Ok(match name {
        "spawn_panes" => {
            let prompt = text("prompt");
            let model = text("model").filter(|m| m != "default");
            let worktree = a["worktree"].as_bool();
            let mut out = Vec::new();
            if let Some(counts) = a["counts"].as_object() {
                for (id, n) in counts {
                    let n = n.as_u64().unwrap_or(0).min(9) as usize;
                    if n == 0 {
                        continue;
                    }
                    if !ctx.providers.iter().any(|(p, _)| p == id) {
                        let installed: Vec<&str> = ctx.providers.iter().map(|(p, _)| p.as_str()).collect();
                        return Err(format!("Unknown or uninstalled agent “{id}”. Installed: {}.", installed.join(", ")));
                    }
                    out.push(C::Spawn { provider: Some(id.clone()), count: n, prompt: prompt.clone(), worktree, model: model.clone() });
                }
            }
            if out.is_empty() {
                let total = a["total"].as_u64().unwrap_or(1).clamp(1, 9) as usize;
                out.push(C::Spawn { provider: None, count: total, prompt, worktree, model });
            }
            out
        }
        "close_pane" => per_pane(&|t| C::Close(t)),
        "close_all_panes" => vec![C::CloseAll],
        "focus_pane" => match text("direction").as_deref() {
            Some("left") => vec![C::FocusDir(super::commands::Direction::Left)],
            Some("right") => vec![C::FocusDir(super::commands::Direction::Right)],
            Some("up") => vec![C::FocusDir(super::commands::Direction::Up)],
            Some("down") => vec![C::FocusDir(super::commands::Direction::Down)],
            _ => vec![C::Focus(target)],
        },
        "focus_attention" => vec![C::NextAttention],
        "zoom_pane" => vec![C::Zoom(target)],
        "archive_pane" if all && a["restore"] == true => {
            if ctx.archived.is_empty() {
                return Err("No pane in this workspace is archived.".into());
            }
            ctx.archived.iter().map(|id| C::Archive { target: PaneRef::Id(id.clone()), restore: true }).collect()
        }
        "archive_pane" => per_pane(&|t| C::Archive { target: t, restore: a["restore"] == true }),
        "show_archive" => vec![C::View(ViewTarget::Set(View::Archive))],
        "show_overview" => vec![C::View(ViewTarget::Toggle)],
        "set_layout" => vec![C::LayoutPreset(Some(preset(&text("preset").unwrap_or_default()).ok_or("Unknown layout; use auto, main-stack, grid, columns or rows.")?))],
        "equalize_panes" => vec![C::LayoutEqualize],
        "switch_workspace" => {
            let w = text("workspace").ok_or("Which workspace?")?;
            let local: Vec<&(String, String)> = ctx.workspaces.iter().filter(|(id, _)| !ctx.remote_workspaces.contains(id)).collect();
            match w.parse::<usize>() {
                Ok(n) => match local.get(n.wrapping_sub(1)) {
                    Some((id, _)) => vec![C::WorkspaceSwitch(id.clone())],
                    None => return Err(format!("There's no workspace {n}: {}.", local.iter().enumerate().map(|(i, (_, name))| format!("{} {name}", i + 1)).collect::<Vec<_>>().join(", "))),
                },
                _ => {
                    let lower = w.to_lowercase();
                    let found = ctx.workspaces.iter().find(|(id, name)| *id == w || name.to_lowercase() == lower).or_else(|| ctx.workspaces.iter().find(|(_, name)| name.to_lowercase().contains(&lower)));
                    vec![C::WorkspaceSwitch(found.ok_or_else(|| format!("No workspace “{w}”."))?.0.clone())]
                }
            }
        }
        "create_workspace" => vec![C::WorkspaceCreate],
        "change_model" => {
            let model = text("model").ok_or("Which model?")?;
            per_pane(&|t| C::SetModel { target: t, model: Some(model.clone()) })
        }
        "interrupt_agent" => per_pane(&|t| C::Interrupt(t)),
        "interrupt_all" => vec![C::InterruptAll],
        "approve_agent" => per_pane(&|t| C::Approve(t)),
        "broadcast" => {
            let pane_ids = match a["panes"].as_array().filter(|l| !l.is_empty()) {
                None => None,
                Some(list) => Some(
                    list.iter()
                        .map(|v| match pane_ref(v) {
                            PaneRef::Index(n) => ctx.panes.get(n.wrapping_sub(1)).cloned().ok_or_else(|| format!("There's no pane {n}: the workspace has {} panes.", ctx.panes.len())),
                            PaneRef::Id(id) if ctx.panes.contains(&id) => Ok(id),
                            PaneRef::Id(id) => Err(format!("No pane “{id}” in this workspace.")),
                            PaneRef::Focused => Err("Name the panes by number.".to_string()),
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                ),
            };
            vec![C::Broadcast { text: text("text").ok_or("What should I send?")?, submit: a["submit"] != false, pane_ids }]
        }
        "show_progress" => vec![C::Overlay { overlay: Overlay::Progress, provider: None }],
        "show_history" => vec![C::Overlay { overlay: Overlay::History, provider: None }],
        "review_work" => vec![C::Overlay { overlay: Overlay::Review, provider: None }],
        "show_changes" => vec![C::ShowChanges(target)],
        "merge_worktree" => vec![C::MergeNow { target, commit: a["commit"] == true }],
        "discard_worktree" => vec![C::DiscardNow(target)],
        "toggle_worktrees" => vec![a["on"].as_bool().map_or(C::ToggleWorktrees, C::SetWorktrees)],
        "open_in_editor" => vec![C::EditorOpen { target: Some(target), editor: None }],
        "toggle_sidebar" => vec![a["show"].as_bool().map_or(C::ToggleSidebar, C::SetSidebar)],
        "toggle_browser" => vec![a["show"].as_bool().map_or(C::ToggleBrowser, C::SetBrowser)],
        "show_side_panel" => vec![C::SidePanel {
            panel: match text("panel").as_deref() {
                Some("browser") => SidePanel::Browser,
                Some("android") | Some("device") => SidePanel::Device,
                Some("terminal") => SidePanel::Terminal,
                Some("files") | Some("viewer") => SidePanel::Viewer,
                _ => return Err("Unknown panel; use browser, android, terminal or files.".into()),
            },
            show: true,
        }],
        "browser_close_tab" => vec![C::BrowserCloseTab],
        "pick_element" => vec![C::BrowserPick],
        "set_theme" => {
            let t = text("theme").ok_or("Which theme?")?;
            let id = ctx.themes.iter().find(|id| id.eq_ignore_ascii_case(&t)).ok_or_else(|| format!("Unknown theme “{t}”. Themes: {}.", ctx.themes.join(", ")))?;
            vec![C::Theme(id.clone())]
        }
        "open_settings" => vec![C::Settings(match text("page") {
            None => None,
            Some(p) => {
                let pages = super::settings::settings_pages();
                let key = p.to_lowercase().replace(' ', "-");
                let found = pages.iter().find(|(id, label)| *id == key || label.eq_ignore_ascii_case(&p)).or_else(|| pages.iter().find(|(id, label)| id.contains(&key) || label.to_lowercase().contains(&p.to_lowercase())));
                Some(found.ok_or_else(|| format!("No settings page “{p}”. Pages: {}.", pages.iter().map(|(id, _)| *id).collect::<Vec<_>>().join(", ")))?.0.to_string())
            }
        })],
        "show_shortcuts" => vec![C::CheatSheet],
        "load_recipe" => {
            let r = text("recipe").ok_or("Which recipe?")?;
            let lower = r.to_lowercase();
            let found = ctx.recipes.iter().find(|(id, name)| *id == r || name.to_lowercase() == lower).or_else(|| ctx.recipes.iter().find(|(_, name)| name.to_lowercase().contains(&lower)));
            vec![C::RecipeLoad(found.ok_or_else(|| format!("No recipe “{r}”."))?.0.clone())]
        }
        _ => return Err(format!("Unknown tool {name}")),
    })
}

/// Whether `name` is one of the registry's tools.
pub fn is_registry_tool(name: &str) -> bool {
    registry_tools(&[]).iter().any(|t| t["name"] == name)
}

/// The live state of winfer as part of the instructions (see `stateSummary` in instructions.ts).
pub struct Summary {
    pub workspace: String,
    pub root: String,
    /// (number, provider name, id, status, extras)
    pub panes: Vec<(usize, String, String, String, String)>,
    pub other_workspaces: Vec<String>,
    pub agents: Vec<String>,
    pub browser_tabs: Vec<String>,
}

pub fn state_summary(s: &Summary) -> String {
    let panes: Vec<String> = s.panes.iter().map(|(n, name, id, status, extra)| format!("  {n}. {name} (id {id}), {status}{}", if extra.is_empty() { String::new() } else { format!(", {extra}") })).collect();
    let list = |v: &[String]| if v.is_empty() { "none".to_string() } else { v.join(", ") };
    [
        format!("Current workspace: {} ({})", s.workspace, s.root),
        format!("Panes:\n{}", if panes.is_empty() { "  none".to_string() } else { panes.join("\n") }),
        format!("Other workspaces: {}", list(&s.other_workspaces)),
        format!("Installed agents: {}", list(&s.agents)),
        format!("Browser tabs: {}", list(&s.browser_tabs)),
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::{Command, Context, PaneRef, Summary, agent_tools, bg_args, clean, is_registry_tool, needs_confirmation, pane_ref, registry_commands, registry_tools, sanitize_schema, state_summary, voice_tool_list, BG, END_CONVERSATION, ORCHESTRATE, USE_BROWSER};
    use serde_json::{Value, json};
    use std::collections::HashSet;

    fn ctx() -> Context {
        Context {
            providers: vec![("claude".into(), "Claude Code".into()), ("codex".into(), "Codex".into())],
            panes: vec!["p-a".into(), "p-b".into()],
            workspaces: vec![("w1".into(), "api".into()), ("wr".into(), "server api".into()), ("w2".into(), "web app".into())],
            remote_workspaces: vec!["wr".into()],
            archived: vec!["p-z".into()],
            themes: vec!["dark".into(), "nord".into()],
            recipes: vec![("r1".into(), "Full stack".into())],
        }
    }

    fn empty() -> Context {
        Context { panes: Vec::new(), archived: Vec::new(), ..ctx() }
    }

    #[test]
    fn spawns_per_provider_or_in_total() {
        let c = registry_commands("spawn_panes", &json!({ "counts": { "claude": 2, "codex": 0 }, "prompt": "fix it", "worktree": true }), &ctx()).unwrap();
        assert_eq!(c, [Command::Spawn { provider: Some("claude".into()), count: 2, prompt: Some("fix it".into()), worktree: Some(true), model: None }]);
        let c = registry_commands("spawn_panes", &json!({ "total": 3, "model": "default" }), &ctx()).unwrap();
        assert_eq!(c, [Command::Spawn { provider: None, count: 3, prompt: None, worktree: None, model: None }]);
        // An agent that isn't installed is said, not swapped for the default one.
        let e = registry_commands("spawn_panes", &json!({ "counts": { "claude": 1, "nope": 3 } }), &ctx()).unwrap_err();
        assert!(e.contains("nope") && e.contains("claude, codex"), "{e}");
    }

    #[test]
    fn targets_resolve_to_panes() {
        assert_eq!(pane_ref(&json!("2")), PaneRef::Index(2));
        assert_eq!(pane_ref(&json!(3)), PaneRef::Index(3));
        assert_eq!(pane_ref(&json!("p-a")), PaneRef::Id("p-a".into()));
        assert_eq!(pane_ref(&json!("focused")), PaneRef::Focused);
        assert_eq!(pane_ref(&Value::Null), PaneRef::Focused);
        let c = registry_commands("interrupt_agent", &json!({ "target": "all" }), &ctx()).unwrap();
        assert_eq!(c, [Command::Interrupt(PaneRef::Id("p-a".into())), Command::Interrupt(PaneRef::Id("p-b".into()))]);
        assert_eq!(registry_commands("zoom_pane", &json!({}), &ctx()).unwrap(), [Command::Zoom(PaneRef::Focused)]);
        assert!(registry_commands("close_pane", &json!({ "target": "all" }), &empty()).unwrap_err().contains("no panes"));
    }

    #[test]
    fn only_multi_pane_tools_offer_all() {
        let c = registry_commands("change_model", &json!({ "target": "all", "model": "haiku" }), &ctx()).unwrap();
        assert_eq!(c, ["p-a", "p-b"].map(|id| Command::SetModel { target: PaneRef::Id(id.into()), model: Some("haiku".into()) }));
        let all = |name: &str| registry_tools(&[]).iter().find(|t| t["name"] == name).unwrap()["parameters"]["properties"]["target"]["description"].as_str().unwrap().contains("all for every pane");
        for name in ["close_pane", "archive_pane", "change_model", "interrupt_agent", "approve_agent"] {
            assert!(all(name), "{name} acts on every pane with all");
        }
        for name in ["focus_pane", "zoom_pane", "show_changes", "merge_worktree", "discard_worktree", "open_in_editor"] {
            assert!(!all(name), "{name} acts on one pane only");
        }
    }

    #[test]
    fn workspaces_by_number_or_name() {
        // Numbers count this machine's workspaces, as ⌘⌃1–9 do; names find any.
        assert_eq!(registry_commands("switch_workspace", &json!({ "workspace": "2" }), &ctx()).unwrap(), [Command::WorkspaceSwitch("w2".into())]);
        assert_eq!(registry_commands("switch_workspace", &json!({ "workspace": "WEB" }), &ctx()).unwrap(), [Command::WorkspaceSwitch("w2".into())]);
        assert_eq!(registry_commands("switch_workspace", &json!({ "workspace": "server" }), &ctx()).unwrap(), [Command::WorkspaceSwitch("wr".into())]);
        assert!(registry_commands("switch_workspace", &json!({ "workspace": "zzz" }), &ctx()).is_err());
        let e = registry_commands("switch_workspace", &json!({ "workspace": "3" }), &ctx()).unwrap_err();
        assert!(e.contains("1 api, 2 web app"), "{e}");
    }

    #[test]
    fn archive_restores_archived_panes() {
        assert_eq!(registry_commands("archive_pane", &json!({ "target": "all", "restore": true }), &ctx()).unwrap(), [Command::Archive { target: PaneRef::Id("p-z".into()), restore: true }]);
        assert!(registry_commands("archive_pane", &json!({ "target": "all", "restore": true }), &empty()).unwrap_err().contains("archived"));
        assert_eq!(registry_commands("archive_pane", &json!({ "target": "3", "restore": true }), &ctx()).unwrap(), [Command::Archive { target: PaneRef::Index(3), restore: true }]);
    }

    #[test]
    fn toggles_can_set_a_state() {
        assert_eq!(registry_commands("toggle_sidebar", &json!({}), &ctx()).unwrap(), [Command::ToggleSidebar]);
        assert_eq!(registry_commands("toggle_sidebar", &json!({ "show": true }), &ctx()).unwrap(), [Command::SetSidebar(true)]);
        assert_eq!(registry_commands("toggle_browser", &json!({ "show": false }), &ctx()).unwrap(), [Command::SetBrowser(false)]);
        assert_eq!(registry_commands("toggle_worktrees", &json!({ "on": true }), &ctx()).unwrap(), [Command::SetWorktrees(true)]);
    }

    #[test]
    fn broadcast_goes_to_the_named_panes() {
        assert_eq!(registry_commands("broadcast", &json!({ "text": "hi" }), &ctx()).unwrap(), [Command::Broadcast { text: "hi".into(), submit: true, pane_ids: None }]);
        assert_eq!(registry_commands("broadcast", &json!({ "text": "hi", "panes": ["2"], "submit": false }), &ctx()).unwrap(), [Command::Broadcast { text: "hi".into(), submit: false, pane_ids: Some(vec!["p-b".into()]) }]);
        assert!(registry_commands("broadcast", &json!({ "text": "hi", "panes": ["7"] }), &ctx()).unwrap_err().contains("no pane 7"));
    }

    #[test]
    fn themes_layouts_settings_and_recipes_are_checked() {
        assert_eq!(registry_commands("set_theme", &json!({ "theme": "Nord" }), &ctx()).unwrap(), [Command::Theme("nord".into())]);
        assert!(registry_commands("set_theme", &json!({ "theme": "neon" }), &ctx()).unwrap_err().contains("dark, nord"));
        assert!(registry_commands("set_layout", &json!({ "preset": "spiral" }), &ctx()).is_err());
        assert_eq!(registry_commands("load_recipe", &json!({ "recipe": "full" }), &ctx()).unwrap(), [Command::RecipeLoad("r1".into())]);
        assert_eq!(registry_commands("open_settings", &json!({ "page": "Appearance" }), &ctx()).unwrap(), [Command::Settings(Some("theme".into()))]);
        assert_eq!(registry_commands("open_settings", &json!({ "page": "voice" }), &ctx()).unwrap(), [Command::Settings(Some("voice".into()))]);
        assert!(registry_commands("open_settings", &json!({ "page": "bogus" }), &ctx()).unwrap_err().contains("accounts"));
        assert!(registry_commands("no_such_tool", &json!({}), &ctx()).is_err());
    }

    /// Every registry tool with good arguments, bad ones and an empty workspace: it maps to
    /// commands or says what's wrong, never nothing.
    #[test]
    fn every_registry_tool_answers_every_case() {
        let c = ctx();
        let good = |name: &str| match name {
            "set_layout" => json!({ "preset": "grid" }),
            "switch_workspace" => json!({ "workspace": "1" }),
            "change_model" => json!({ "model": "opus" }),
            "broadcast" => json!({ "text": "hi" }),
            "show_side_panel" => json!({ "panel": "browser" }),
            "set_theme" => json!({ "theme": "dark" }),
            "load_recipe" => json!({ "recipe": "r1" }),
            _ => json!({}),
        };
        let bad: &[(&str, Value)] = &[
            ("set_layout", json!({ "preset": "spiral" })),
            ("set_layout", json!({})),
            ("switch_workspace", json!({})),
            ("switch_workspace", json!({ "workspace": "9" })),
            ("change_model", json!({})),
            ("change_model", json!({ "model": "  " })),
            ("broadcast", json!({})),
            ("broadcast", json!({ "text": "hi", "panes": ["p-nope"] })),
            ("show_side_panel", json!({ "panel": "fridge" })),
            ("set_theme", json!({})),
            ("load_recipe", json!({ "recipe": "nope" })),
            ("open_settings", json!({ "page": "nope" })),
            ("spawn_panes", json!({ "counts": { "gemini": 1 } })),
        ];
        let tools = registry_tools(&c.providers);
        assert_eq!(tools.len(), 35);
        for t in &tools {
            let name = t["name"].as_str().unwrap();
            let commands = registry_commands(name, &good(name), &c).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(!commands.is_empty(), "{name} maps to nothing");
            // Pane tools over every pane: one command each, or an error when there are none.
            if t["parameters"]["properties"]["target"]["description"].as_str().is_some_and(|d| d.contains("all for every pane")) {
                let mut a = good(name);
                a["target"] = json!("all");
                match registry_commands(name, &a, &empty()) {
                    Ok(list) => assert!(!list.is_empty(), "{name} for all panes of an empty workspace maps to nothing"),
                    Err(e) => assert!(!e.is_empty(), "{name}"),
                }
            }
        }
        for (name, args) in bad {
            assert!(tools.iter().any(|t| t["name"] == *name), "{name} isn't a tool");
            let e = registry_commands(name, args, &c).expect_err(&format!("{name} {args} should fail"));
            assert!(e.len() > 8, "{name}: unhelpful error “{e}”");
        }
        assert!(is_registry_tool("zoom_pane") && !is_registry_tool("list_panes"));
    }

    #[test]
    fn destructive_tools_ask_first() {
        assert!(needs_confirmation("close_pane", &json!({})));
        assert!(!needs_confirmation("close_pane", &json!({ "confirmed": true })));
        assert!(!needs_confirmation("zoom_pane", &json!({})));
        let tools = registry_tools(&[]);
        let close = tools.iter().find(|t| t["name"] == "close_pane").unwrap();
        assert!(close["description"].as_str().unwrap().ends_with("Ask the user to confirm first."));
        assert!(close["parameters"]["properties"]["confirmed"].is_object());
    }

    #[test]
    fn worktrees_land_only_after_a_yes() {
        for name in ["merge_worktree", "discard_worktree"] {
            for args in [json!({}), json!({ "confirmed": false }), json!({ "confirmed": "true" }), json!({ "commit": true })] {
                assert!(needs_confirmation(name, &args), "{name} {args}");
            }
            assert!(!needs_confirmation(name, &json!({ "confirmed": true })));
        }
        // Confirmed, the tools never go the way of the buttons, which opens a dialog.
        let run = |name: &str, args: Value| registry_commands(name, &args, &ctx()).unwrap();
        assert_eq!(run("merge_worktree", json!({ "target": "2", "confirmed": true })), [Command::MergeNow { target: PaneRef::Index(2), commit: false }]);
        assert_eq!(run("merge_worktree", json!({ "confirmed": true, "commit": true })), [Command::MergeNow { target: PaneRef::Focused, commit: true }]);
        assert_eq!(run("discard_worktree", json!({ "confirmed": true })), [Command::DiscardNow(PaneRef::Focused)]);
    }

    fn names(tools: &[Value]) -> Vec<String> {
        tools.iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn every_voice_tool_is_unique_clean_and_handled() {
        let providers = ctx().providers;
        let web = vec![json!({ "type": "function", "name": "web_snapshot", "description": "x", "parameters": { "type": "object", "properties": {} } }), json!({ "type": "function", "name": "zoom_pane", "description": "shadow", "parameters": {} })];
        for list in [voice_tool_list(&providers, None), voice_tool_list(&providers, Some(&web))] {
            let all = names(&list);
            let unique: HashSet<&String> = all.iter().collect();
            assert_eq!(unique.len(), all.len(), "duplicate tool names: {all:?}");
            assert!(all.contains(&END_CONVERSATION.to_string()) && all.contains(&ORCHESTRATE.to_string()) && all.contains(&BG.to_string()) && all.contains(&"remind".to_string()));
            let agent = names(&agent_tools());
            assert_eq!(agent.len(), 7);
            for t in &list {
                let name = t["name"].as_str().unwrap();
                assert_eq!(t["type"], "function", "{name}");
                let d = t["description"].as_str().unwrap();
                assert!(!d.is_empty() && d.chars().count() <= 300, "{name}: description");
                let p = &t["parameters"];
                assert_eq!(p["type"], "object", "{name}");
                let props = p["properties"].as_object().unwrap_or_else(|| panic!("{name}: no properties"));
                for (k, v) in props {
                    assert!(v["type"].is_string(), "{name}.{k}: one type");
                    if v["type"] == "array" {
                        assert!(v["items"].is_object(), "{name}.{k}: items");
                    }
                }
                for r in p["required"].as_array().into_iter().flatten() {
                    assert!(props.contains_key(r.as_str().unwrap()), "{name}: requires missing {r}");
                }
                // Voice answers every tool it lists (see `voice_sync_call` / `voice_async_call`).
                let handled = agent.iter().any(|a| a == name) || is_registry_tool(name) || [USE_BROWSER, BG, "remind", ORCHESTRATE, END_CONVERSATION].contains(&name) || name.starts_with("web_");
                assert!(handled, "{name} has no handler");
            }
            assert_eq!(list.iter().find(|t| t["name"] == "zoom_pane").unwrap()["description"].as_str().unwrap().contains("shadow"), false, "a browser tool can't replace winfer's");
        }
        assert!(names(&voice_tool_list(&providers, None)).contains(&USE_BROWSER.to_string()));
        assert!(!names(&voice_tool_list(&providers, Some(&web))).contains(&USE_BROWSER.to_string()));
    }

    #[test]
    fn background_commands_become_bg_calls() {
        assert_eq!(bg_args(&json!({ "command": "npm run dev" })).unwrap(), json!({ "action": "start", "cmd": "npm run dev", "name": "npm run dev", "description": "Started from live voice" }));
        assert_eq!(bg_args(&json!({ "command": "vite", "name": "dev server" })).unwrap()["name"], "dev server");
        assert_eq!(bg_args(&json!({})).unwrap(), json!({ "action": "list" }));
        assert_eq!(bg_args(&json!({ "action": "stop", "id": "bg-1" })).unwrap(), json!({ "action": "stop", "id": "bg-1" }));
        assert!(bg_args(&json!({ "action": "stop" })).is_err());
        assert!(bg_args(&json!({ "action": "start" })).is_err());
        assert!(bg_args(&json!({ "action": "dance" })).is_err());
    }

    #[test]
    fn descriptions_match_what_tools_do() {
        let tools = registry_tools(&ctx().providers);
        let d = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap()["description"].as_str().unwrap().to_string();
        assert!(!d("change_model").starts_with("Restart") && d("change_model").contains("in place"));
        assert!(tools.iter().find(|t| t["name"] == "broadcast").unwrap()["parameters"]["properties"]["panes"].is_object());
        for n in ["merge_worktree", "discard_worktree"] {
            assert!(d(n).contains("No dialog") || d(n).contains("no dialog"), "{n}");
            assert!(d(n).ends_with("Ask the user to confirm first.") && d(n).chars().count() <= 300, "{n}: {}", d(n).chars().count());
        }
        assert!(d("create_workspace").contains("only once the user picks"));
    }

    #[test]
    fn schemas_are_cleaned_for_the_model() {
        let dirty = json!({
            "$schema": "x", "type": ["string", "null"], "additionalProperties": false,
            "properties": { "a": { "type": "object", "properties": { "b": { "type": ["null", "integer"], "enum": (0..50).collect::<Vec<_>>() } }, "required": ["b", "zzz"] } },
        });
        let s = sanitize_schema(&dirty);
        assert_eq!(s["type"], "string");
        assert!(s.get("$schema").is_none() && s.get("additionalProperties").is_none());
        let b = &sanitize_schema(&json!({ "type": "object", "properties": { "a": dirty["properties"]["a"].clone() } }))["properties"]["a"];
        assert_eq!(b["required"], json!(["b"]));
        assert_eq!(b["properties"]["b"]["type"], "integer");
        assert!(b["properties"]["b"].get("enum").is_none());
        assert!(b["properties"]["b"]["description"].as_str().unwrap().contains("One of:"));
        let long = clean(&json!({ "name": "t", "description": "x".repeat(500), "parameters": { "type": "object" } }));
        assert_eq!(long["description"].as_str().unwrap().len(), 300);
    }

    #[test]
    fn the_state_summary_lists_panes() {
        let s = state_summary(&Summary {
            workspace: "api".into(), root: "/x".into(),
            panes: vec![(1, "Claude Code".into(), "p1".into(), "working".into(), "branch fix, focused".into())],
            other_workspaces: vec![], agents: vec!["Claude Code (claude)".into()], browser_tabs: vec![],
        });
        assert!(s.contains("1. Claude Code (id p1), working, branch fix, focused"));
        assert!(s.contains("Other workspaces: none") && s.contains("Browser tabs: none"));
    }
}
