//! `winfer code`: winfer's own coding agent, a terminal UI over three interchangeable backends:
//! the ChatGPT account from Settings → AI (winfer's own tools), Claude Code (`claude -p`
//! stream-json) and Codex (`codex app-server`), each with its own tools and login.

pub mod backend;
pub mod bg;
#[cfg(test)]
mod bg_bench;
pub mod checkpoint;
pub mod claude_skills;
pub mod config;
pub mod diff;
pub mod event;
pub mod handoff;
pub mod mcp_client;
pub mod serve;
pub mod session;
pub mod tools;
pub mod tui;

use std::io::Write;
use std::sync::mpsc::channel;

use event::{Cmd, Decision, Ev, Mode, UserMsg};

/// `winfer code`'s arguments as a JSON array, when a pane starts it through cmd.exe (see
/// `pty::console_host`), so cmd.exe can't mangle them.
#[cfg(windows)]
pub const CODE_ARGS_ENV: &str = "WINFER_CODE_ARGS";

/// winfer.exe is a GUI-subsystem program, so Windows gives it no console, even in a terminal
/// pane: the TUI then can't open the console and aborts (exit code 0xC0000409). Attaches to the
/// console of the program that started it (cmd.exe in a pane, or the user's shell) and points
/// missing standard handles at it. Returns the arguments, taken from [`CODE_ARGS_ENV`] if set.
#[cfg(windows)]
pub fn attach_console(args: Vec<String>) -> Vec<String> {
    let passed = std::env::var(CODE_ARGS_ENV).ok().and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok());
    // Not for tools and agents started from here. This runs before other threads.
    unsafe { std::env::remove_var(CODE_ARGS_ENV) };
    let args = if args.is_empty() { passed.unwrap_or(args) } else { args };
    // The web protocol uses inherited pipes, not a console. Attaching a console can
    // replace standard handles; never let it redirect the serve protocol away from them.
    if args.iter().any(|a| a == "--serve") {
        return args;
    }

    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        SetConsoleCP, SetConsoleOutputCP, SetStdHandle,
    };
    const CP_UTF8: u32 = 65001;

    // SAFETY: plain Win32 calls with valid, NUL-terminated names; runs before any other thread.
    unsafe {
        // Fails harmlessly if there's already a console (a debug build) or no parent console.
        AttachConsole(ATTACH_PARENT_PROCESS);
        let open = |name: &str| {
            let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        // Keep handles the parent passed (pipes for `--print`); fill in only missing ones.
        for (std, name) in [(STD_INPUT_HANDLE, "CONIN$"), (STD_OUTPUT_HANDLE, "CONOUT$"), (STD_ERROR_HANDLE, "CONOUT$")] {
            let current = GetStdHandle(std);
            if current.is_null() || current == INVALID_HANDLE_VALUE {
                let handle = open(name);
                if handle != INVALID_HANDLE_VALUE {
                    SetStdHandle(std, handle);
                }
            }
        }
        // The TUI writes UTF-8; under the console's OEM code page (850, 437…) `❯` shows as `ÔØ»`.
        SetConsoleOutputCP(CP_UTF8);
        SetConsoleCP(CP_UTF8);
    }

    args
}

/// Settings shown in the app (Settings → winfer code); history stays out.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    model: String,
    effort: Option<String>,
    mode: Mode,
    trim_at: u8,
    compact_at: u8,
    allowed_commands: Vec<String>,
    mcp_servers: serde_json::Map<String, serde_json::Value>,
    lean_bridges: bool,
    lean_all_skills: bool,
    lean_skills: Vec<String>,
    plan_sidebar: bool,
    #[serde(default = "yes")]
    lean_codex: bool,
    #[serde(default)]
    lean_codex_prompt: bool,
    #[serde(default = "yes")]
    auto_resume: bool,
    #[serde(default)]
    subagents: std::collections::BTreeMap<String, config::SubagentModel>,
    #[serde(default)]
    local: config::LocalLlm,
    #[serde(default)]
    local_apis: Option<Vec<config::LocalLlm>>,
}

fn yes() -> bool {
    true
}

#[tauri::command]
pub fn harness_settings() -> Settings {
    let c = config::Config::load();
    Settings {
        model: c.model,
        effort: c.effort,
        mode: c.mode,
        trim_at: c.trim_at,
        compact_at: c.compact_at,
        allowed_commands: c.allowed_commands,
        mcp_servers: c.mcp_servers,
        lean_bridges: c.lean_bridges,
        lean_all_skills: c.lean_all_skills,
        lean_skills: c.lean_skills,
        plan_sidebar: c.plan_sidebar,
        lean_codex: c.lean_codex,
        lean_codex_prompt: c.lean_codex_prompt,
        auto_resume: c.auto_resume,
        subagents: c.subagents,
        local_apis: Some(c.local_apis),
        local: c.local,
    }
}

/// The skills Claude Code can load from the user's setup, to pick from for lean mode.
#[tauri::command]
pub fn harness_claude_skills() -> Vec<claude_skills::ClaudeSkill> {
    claude_skills::pickable()
}

#[tauri::command]
pub fn harness_set_settings(settings: Settings) -> Result<(), String> {
    if settings.trim_at > 99 || settings.compact_at > 99 {
        return Err("Percentages go up to 99.".into());
    }
    config::Config::update(|c| {
        c.model = settings.model;
        c.effort = settings.effort.filter(|e| !e.is_empty());
        c.mode = settings.mode;
        c.trim_at = settings.trim_at;
        c.compact_at = settings.compact_at;
        c.allowed_commands = settings.allowed_commands.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        c.mcp_servers = settings.mcp_servers;
        c.lean_bridges = settings.lean_bridges;
        c.lean_all_skills = settings.lean_all_skills;
        c.lean_skills = settings.lean_skills;
        c.plan_sidebar = settings.plan_sidebar;
        c.lean_codex = settings.lean_codex;
        c.lean_codex_prompt = settings.lean_codex_prompt;
        c.auto_resume = settings.auto_resume;
        c.subagents = settings.subagents.into_iter().filter(|(_, s)| !s.model.trim().is_empty()).collect();
        match settings.local_apis {
            Some(mut apis) => {
                config::normalize_local_api_ids(&mut apis);
                c.local_apis = apis;
                c.sync_local_from_apis();
            }
            None => {
                let mut updated = settings.local;
                if c.local_apis.is_empty() {
                    if updated.enabled || updated != config::LocalLlm::default() {
                        if updated.id.trim().is_empty() {
                            updated.id = "default".into();
                        }
                        c.local_apis.push(updated);
                    }
                } else {
                    let target_idx = (!updated.id.trim().is_empty())
                        .then(|| c.local_apis.iter().position(|a| a.id == updated.id))
                        .flatten()
                        .or_else(|| c.local_apis.iter().position(|a| a.enabled))
                        .unwrap_or(0);
                    if updated.id.trim().is_empty() {
                        updated.id = c.local_apis[target_idx].id.clone();
                    }
                    c.local_apis[target_idx] = updated;
                }
                config::normalize_local_api_ids(&mut c.local_apis);
                c.sync_local_from_apis();
            }
        }
    });
    Ok(())
}

#[derive(serde::Serialize)]
pub struct HarnessModel {
    spec: String,
    label: String,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    efforts: Option<Vec<String>>,
}

/// Every model `winfer code` can use (asks Codex and the ChatGPT account: a few seconds).
#[tauri::command]
pub async fn harness_models() -> Vec<HarnessModel> {
    tauri::async_runtime::spawn_blocking(|| {
        backend::all_models()
            .into_iter()
            .map(|m| HarnessModel { spec: m.spec, label: m.label, detail: m.detail, efforts: m.efforts })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// `--full-prompt` for this process (the TUI reads lean mode from the saved config otherwise).
pub static LEAN_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

const HELP: &str = "winfer code — a coding agent for ChatGPT, Claude, Codex, Muse and local models

Usage: winfer code [options] [prompt]

Options:
  -m, --model <backend/model>  chatgpt/<model>, claude/<opus|sonnet|haiku|fable>, codex/<model>, muse/<muse-wonder-1.0|muse-spark-1.3>,
                               local/<model> (a local server, Settings → winfer code)
  -r, --resume <id>            Resume a saved session
  -c, --continue               Resume the latest session in this directory
  -p, --print                  Run the prompt without the UI and print the answer
      --json                   With --print: one JSON event per line
      --mode <ask|auto-edit|plan|yolo-plan|yolo>
                               Permission mode for this chat (a resumed one keeps its own,
                               which a stricter mode here narrows for this launch)
      --yolo                   Same as --mode yolo
      --effort <level>         Reasoning effort for this chat (a resumed one keeps its own)
      --append-system-prompt <text>
      --list-models            Print available models (id<TAB>label)
      --no-mouse               Don't capture the mouse (keeps terminal text selection)
      --full-prompt            Claude Code with its full default prompt and tools
  -h, --help";

pub fn run(args: &[String]) {
    crate::env::use_process_env();
    let mut launch = tui::app::Launch { model: String::new(), resume: None, cont: false, prompt: None, mode: None, system: None, effort: None };
    let mut print = false;
    let mut json = false;
    let mut serve = false;
    let mut mouse = true;
    let mut full_prompt = false;
    let mut words = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-m" | "--model" => launch.model = it.next().cloned().unwrap_or_default(),
            "-r" | "--resume" => launch.resume = it.next().cloned(),
            "-c" | "--continue" => launch.cont = true,
            "-p" | "--print" => print = true,
            "--json" => json = true,
            "--serve" => serve = true,
            "--yolo" => launch.mode = Some(Mode::Yolo),
            "--mode" => launch.mode = it.next().and_then(|m| serde_json::from_value(serde_json::json!(m)).ok()),
            "--effort" => launch.effort = it.next().cloned(),
            "--append-system-prompt" | "--system" => launch.system = it.next().cloned(),
            "--no-mouse" => mouse = false,
            "--full-prompt" => {
                full_prompt = true;
                LEAN_OFF.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            "--list-models" => {
                for m in backend::all_models() {
                    println!("{}\t{}", m.spec, m.label);
                }
                return;
            }
            "-h" | "--help" => {
                println!("{HELP}");
                return;
            }
            "-V" | "--version" => {
                println!("winfer code {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            _ => words.push(a.clone()),
        }
    }
    if !words.is_empty() {
        launch.prompt = Some(words.join(" "));
    }
    if serve {
        let code = serve::run(launch);
        bg::stop_all();
        std::process::exit(code);
    }
    if print {
        let code = headless(launch, json, full_prompt);
        bg::stop_all();
        std::process::exit(code);
    }
    let result = tui::run(launch, mouse);
    bg::stop_all();
    if let Err(e) = result {
        eprintln!("winfer code: {e}");
        std::process::exit(1);
    }
}

/// `--print`: one turn without the UI. Tool approvals are declined unless the mode allows them.
fn headless(launch: tui::app::Launch, json: bool, full_prompt: bool) -> i32 {
    let mut prompt = launch.prompt.unwrap_or_default();
    if prompt.is_empty() || prompt == "-" {
        let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut prompt);
    }
    if prompt.trim().is_empty() {
        eprintln!("winfer code: no prompt");
        return 2;
    }
    let cfg = config::Config::load();
    let spec = if launch.model.is_empty() { cfg.model.clone() } else { launch.model };
    let (kind, model) = backend::parse_spec(&spec);
    let cwd = std::env::current_dir().unwrap_or_default();
    let mode = launch.mode.unwrap_or(Mode::Ask);
    let (tx, rx) = channel();
    let handle = backend::start(
        kind,
        backend::Opts {
            cwd,
            model,
            effort: session::effort_level(&session::pick_effort(None, launch.effort.as_deref(), cfg.effort.as_deref())),
            ultracode: cfg.ultracode,
            mode,
            resume: None,
            account: backend::account_for(kind, None),
            system: launch.system,
            mcp: config::mcp_servers(&cfg),
            allowed_commands: cfg.allowed_commands.clone(),
            trim_at: cfg.trim_at,
            compact_at: cfg.compact_at,
            lean: cfg.lean_bridges && !full_prompt,
            skills: cfg.lean_skills(),
            bg_owner: String::new(),
            sub_model: cfg.subagent_for(kind.id()).0,
            sub_effort: cfg.subagent_for(kind.id()).1,
        },
        tx,
    );
    handle.send(Cmd::Send(UserMsg { text: prompt, images: Vec::new(), skill: None }));
    let mut out = std::io::stdout();
    let mut code = 0;
    let mut wrote = false;
    // Background subagents still running, and whether the turn is over: the run ends once both
    // are done, and after a last report the backend may start a turn on it.
    let mut running: std::collections::HashSet<String> = Default::default();
    let mut printed_tools: std::collections::HashSet<String> = Default::default();
    let mut pending_tools: std::collections::HashMap<String, String> = Default::default();
    let mut idle = false;
    loop {
        let ev = if idle && running.is_empty() {
            match rx.recv_timeout(std::time::Duration::from_secs(3)) {
                Ok(ev) => ev,
                Err(_) => break,
            }
        } else {
            match rx.recv() {
                Ok(ev) => ev,
                Err(_) => break,
            }
        };
        if json {
            let _ = writeln!(out, "{}", event_json(&ev));
        }
        match ev {
            Ev::TextDelta { text, .. } if !json => {
                wrote = true;
                let _ = write!(out, "{text}");
                let _ = out.flush();
            }
            Ev::Text { text, .. } if !json && !wrote => {
                let _ = write!(out, "{text}");
            }
            Ev::Text { .. } if !json => {
                let _ = writeln!(out);
                wrote = false;
            }
            Ev::ToolStart { id, name, title, .. } if !json => {
                if !printed_tools.contains(&id) {
                    if !title.is_empty() {
                        printed_tools.insert(id.clone());
                        pending_tools.remove(&id);
                        eprintln!("\x1b[2m● {name} {title}\x1b[0m");
                    } else {
                        pending_tools.insert(id, name);
                    }
                }
            }
            Ev::ToolEnd { id, .. } if !json => {
                if let Some(name) = pending_tools.remove(&id) {
                    if printed_tools.insert(id) {
                        eprintln!("\x1b[2m● {name}\x1b[0m");
                    }
                }
            }
            Ev::Approval(a) => {
                if !json {
                    eprintln!("\x1b[33m✗ declined {}: {} (use --mode auto-edit or --yolo)\x1b[0m", a.tool, a.title);
                }
                handle.send(Cmd::Approve(a.id, Decision::Deny));
            }
            Ev::Error(e) if !json => {
                eprintln!("\x1b[31m{e}\x1b[0m");
                code = 1;
            }
            Ev::Exited(e) => {
                if !json {
                    eprintln!("\x1b[31m{e}\x1b[0m");
                }
                return 1;
            }
            Ev::TurnStart => idle = false,
            Ev::Task(t) => match t.status.as_deref() {
                Some("running" | "pending") => {
                    running.insert(t.id);
                }
                Some(_) => {
                    running.remove(&t.id);
                }
                None => {}
            },
            Ev::TurnDone if running.is_empty() => break,
            Ev::TurnDone => idle = true,
            _ => {}
        }
    }
    if !json {
        let _ = writeln!(out);
    }
    handle.send(Cmd::Shutdown);
    code
}

pub(crate) fn event_json(ev: &Ev) -> serde_json::Value {
    use serde_json::json;
    match ev {
        Ev::Session(s) => json!({ "type": "session", "id": s }),
        Ev::Model(m) => json!({ "type": "model", "model": m }),
        Ev::Mode(m) => json!({ "type": "mode", "mode": m }),
        Ev::TextDelta { id, text } => json!({ "type": "text_delta", "id": id, "text": text }),
        Ev::Text { id, text } => json!({ "type": "text", "id": id, "text": text }),
        Ev::ReasoningDelta { id, text } => json!({ "type": "reasoning_delta", "id": id, "text": text }),
        Ev::ReasoningEnd { id } => json!({ "type": "reasoning_end", "id": id }),
        Ev::ToolStart { id, name, title, input } => json!({ "type": "tool_start", "id": id, "name": name, "title": title, "input": input }),
        Ev::ToolOutput { id, chunk } => json!({ "type": "tool_output", "id": id, "chunk": chunk }),
        Ev::ToolEnd { id, ok, output, diff } => json!({ "type": "tool_end", "id": id, "ok": ok, "output": output, "diff": diff }),
        Ev::Approval(a) => json!({
            "type": "approval", "id": a.id, "tool": a.tool, "title": a.title, "detail": a.detail, "diff": a.diff, "plan_file": a.plan_file, "input": a.input,
            "questions": a.questions.iter().map(|q| json!({
                "header": q.header, "question": q.question, "multi": q.multi,
                "options": q.options.iter().map(|(label, description)| json!({ "label": label, "description": description })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        }),
        Ev::Task(t) => json!({ "type": "task", "id": t.id, "tool_id": t.tool_id, "title": t.title, "description": t.description, "agent": t.agent, "tools": t.tools, "last": t.last, "status": t.status, "output_file": t.output_file, "exit_code": t.exit_code, "model": t.model }),
        Ev::Todos(t) => json!({ "type": "todos", "todos": t }),
        Ev::Skills(s) => json!({ "type": "skills", "skills": s.iter().map(|k| &k.name).collect::<Vec<_>>() }),
        Ev::Usage(u) => json!({ "type": "usage", "context": u.context, "window": u.window, "input": u.input, "cached": u.cached, "output": u.output, "cost": u.cost, "turn": u.turn, "turn_input": u.turn_input, "turn_cached": u.turn_cached, "turn_streamed": u.turn_streamed, "turn_active_ms": u.turn_active_ms }),
        Ev::Notice(n) => json!({ "type": "notice", "text": n }),
        Ev::Error(e) => json!({ "type": "error", "text": e }),
        Ev::TurnStart => json!({ "type": "turn_start" }),
        Ev::TurnDone => json!({ "type": "turn_done" }),
        Ev::Exited(e) => json!({ "type": "exited", "text": e }),
        Ev::Undone(r) => json!({ "type": "undone", "files": r.as_ref().ok(), "error": r.as_ref().err() }),
        Ev::BgNote(n) => json!({ "type": "bg_note", "text": n }),
        Ev::Account { id, from } => json!({ "type": "account", "id": id, "label": crate::accounts::label(id), "from": from.as_deref().map(crate::accounts::label) }),
        Ev::LimitWait { until, queued } => json!({ "type": "limit_wait", "until": until, "queued": queued }),
    }
}
