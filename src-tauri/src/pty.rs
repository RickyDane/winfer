//! Pseudo-terminal sessions, one per pane.
//!
//! Output is streamed to the webview as raw bytes over a `tauri::ipc::Channel` and also kept
//! in a per-pane ring buffer, so a reloaded webview (or a pane re-attached after a layout
//! change) can replay scrollback while the agent keeps running.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Duration;

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Manager, State};

use crate::env::{login_env, user_shell};
use crate::providers;
use crate::{browser, hooks, mcp};

const SCROLLBACK_BYTES: usize = 2 * 1024 * 1024;
const READ_BUF_BYTES: usize = 64 * 1024;

/// Shortest gap between two messages to the webview while a program keeps printing. Every
/// message is a script evaluation on the app's UI thread (on Windows also an IPC round trip
/// when it's big), and ConPTY hands over output in many small pieces: a TUI repainting on every
/// mouse move or resize sent hundreds per second and froze the window. Output that arrives
/// during the gap goes out together after it; the first bytes after a quiet spell go at once.
const FLUSH_GAP: Duration = Duration::from_millis(8);

struct Output {
    scrollback: VecDeque<u8>,
    channel: Option<Channel>,
    /// Bytes not yet sent to the channel.
    pending: Vec<u8>,
    /// The program's output ended: the sender flushes what's left and stops.
    closed: bool,
}

impl Output {
    fn push(&mut self, bytes: &[u8]) {
        self.scrollback.extend(bytes);
        let overflow = self.scrollback.len().saturating_sub(SCROLLBACK_BYTES);
        self.scrollback.drain(..overflow);
        if self.channel.is_some() {
            self.pending.extend_from_slice(bytes);
        }
    }

    /// Sends what's pending. Called with the lock held, so messages never overtake each other.
    fn flush(&mut self) {
        let bytes = std::mem::take(&mut self.pending);
        if let (false, Some(channel)) = (bytes.is_empty(), &self.channel) {
            // Fails only if the webview went away; scrollback still has the data.
            let _ = channel.send(InvokeResponseBody::Raw(bytes));
        }
    }
}

/// A pane's output, shared by its reader thread, its sender thread and re-attaches.
struct OutputStream {
    state: Mutex<Output>,
    /// Signalled when output is pending or the stream closed.
    ready: Condvar,
}

impl OutputStream {
    fn push(&self, bytes: &[u8]) {
        self.state.lock().unwrap().push(bytes);
        self.ready.notify_one();
    }

    fn close(&self) {
        self.state.lock().unwrap().closed = true;
        self.ready.notify_one();
    }

    /// Sends pending output to the webview, at most one message per `FLUSH_GAP`, until closed.
    fn send_loop(&self) {
        loop {
            let mut state = self.state.lock().unwrap();
            while state.pending.is_empty() && !state.closed {
                state = self.ready.wait(state).unwrap();
            }
            state.flush();
            if state.closed {
                return;
            }
            drop(state);
            std::thread::sleep(FLUSH_GAP);
        }
    }
}

struct Session {
    master: Option<Box<dyn MasterPty + Send>>,
    /// Input for the pane's writer thread. Writing to a pty blocks while the program isn't
    /// reading (a big paste into a busy agent; on Windows the ConPTY pipe is small), so it
    /// never happens on the thread that handles the command.
    input: mpsc::Sender<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    pid: Option<u32>,
    output: Arc<OutputStream>,
}

/// A pane whose process is being started.
#[derive(Default)]
struct Starting {
    /// Held while starting, so a pane never gets two processes.
    lock: Mutex<()>,
    /// Set when the pane is killed while starting: its process is ended instead of kept.
    killed: AtomicBool,
}

#[derive(Default)]
pub struct PtyManager {
    sessions: Mutex<HashMap<String, Session>>,
    starting: Mutex<HashMap<String, Arc<Starting>>>,
}

impl PtyManager {
    /// Live sessions, for the diagnostics memory timeline.
    pub fn session_count(&self) -> usize {
        self.sessions.lock().map_or(0, |s| s.len())
    }

    /// Bytes held in every session's replay scrollback (capped per pane at
    /// `SCROLLBACK_BYTES`; the total is what a many-pane window costs).
    pub fn scrollback_bytes(&self) -> usize {
        let Ok(sessions) = self.sessions.lock() else { return 0 };
        sessions
            .values()
            .map(|s| s.output.state.lock().map_or(0, |o| o.scrollback.len() + o.pending.len()))
            .sum()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnRequest {
    pane_id: String,
    provider_id: String,
    cwd: Option<String>,
    workspace_id: Option<String>,
    /// Append the provider's resume arguments (used when restoring panes after a restart).
    #[serde(default)]
    resume: bool,
    /// The agent session to resume (captured from its hooks); without one, resuming picks the
    /// most recent session in the folder.
    #[serde(default)]
    session: Option<String>,
    /// Initial prompt for a fresh agent (race mode, voice "open claude and tell it to …").
    #[serde(default)]
    prompt: Option<String>,
    /// Model to launch with (the provider's `modelArg`); `None` uses the CLI's default.
    #[serde(default)]
    model: Option<String>,
    /// Reasoning effort level to launch with; `None` or `"default"` uses the model's default.
    #[serde(default)]
    effort: Option<String>,
    /// winfer code's permission mode for a fresh chat (`ask`, `auto-edit`, `plan`, `yolo-plan`,
    /// `yolo`), passed as `--mode` so it's in effect before the first prompt runs.
    #[serde(default)]
    mode: Option<String>,
    /// Skip the agent's permission prompts (its `autoApproveArgs`), from settings.
    #[serde(default)]
    auto_approve: bool,
    /// Added to the agent's system prompt (from settings); empty or `None` adds nothing.
    #[serde(default)]
    system_prompt: Option<String>,
    /// A/B test baseline: start the agent without winfer's MCP tools, the browser, or the
    /// user's own MCP servers and skills (see [`plain_args`]). Status hooks stay on.
    #[serde(default)]
    plain: bool,
    /// Codex CLI panes: start Codex lean and with its output cap (see [`lean_codex_args`]), from
    /// settings (off by default; winfer code's Codex has its own switch).
    #[serde(default)]
    lean: bool,
    /// MCP tools to leave out of the agent's tool list (Settings → Agent tools).
    #[serde(default)]
    hidden_tools: Vec<String>,
    /// winfer code panes shown as the web UI: run `winfer code --serve` (JSON lines) instead of the TUI.
    #[serde(default)]
    serve: bool,
    /// The Claude Code / Codex account to run on (see accounts.rs); None = the default sign-in.
    #[serde(default)]
    account: Option<String>,
    cols: u16,
    rows: u16,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnResult {
    /// True if the pane already had a running session and was re-attached.
    attached: bool,
    pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExitEvent {
    pane_id: String,
    code: u32,
    /// Lets the UI ignore a killed process's exit once the pane has been respawned.
    pid: Option<u32>,
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows: rows.max(2),
        cols: cols.max(2),
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Expands `~` and falls back to the home directory if the path doesn't exist.
pub fn resolve_cwd(cwd: Option<&str>) -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let path = match cwd {
        Some("~") => home.clone(),
        Some(p) if p.starts_with("~/") => home.join(&p[2..]),
        Some(p) => PathBuf::from(p),
        None => home.clone(),
    };
    if path.is_dir() { path } else { home }
}

/// Orders an agent's CLI arguments. MCP args come first: Claude's `--mcp-config` is variadic and
/// would swallow a following positional prompt, and the single-value `--settings` after it ends
/// the list. Codex's `-c` overrides must precede subcommands like `resume`.
fn agent_args(
    provider: &providers::Provider,
    mcp_args: Vec<String>,
    hook_args: Vec<String>,
    model: Option<&str>,
    resume: bool,
    session: Option<&str>,
    prompt: Option<&str>,
) -> Vec<String> {
    let mut args = mcp_args;
    args.extend(hook_args);
    args.extend(provider.args.iter().cloned());
    // Global option, so it goes before subcommands like Codex's `resume`.
    if let (Some(flag), Some(model)) = (&provider.model_arg, model.filter(|m| !m.is_empty())) {
        args.extend([flag.clone(), model.to_string()]);
    }
    let session = session.filter(|s| !s.is_empty() && !provider.resume_session_args.is_empty());
    if let (true, Some(session)) = (resume, session) {
        args.extend(provider.resume_session_args.iter().map(|a| a.replace("{session}", session)));
    } else if resume {
        args.extend(provider.resume_args.iter().cloned());
    } else if let Some(prompt) = prompt {
        if let Some(flag) = &provider.prompt_flag {
            args.extend([flag.clone(), prompt.to_string()]);
        } else if provider.prompt_arg {
            args.push(prompt.to_string());
        }
    }
    args
}

/// Appended to the system prompt on Windows: agents otherwise write bash-isms into PowerShell
/// (`Get-Content f | head`, `&&`, `2>/dev/null`) and those commands fail.
const WINDOWS_SHELL_HINT: &str = "The shell is PowerShell, not bash: read files with your file-read tool (offset/limit), not Get-Content. If you must use Get-Content, use `Get-Content -LiteralPath '<path>' -TotalCount N` (or `| Select-Object -Skip A -First N`); no `head`/`tail`/`sed`, `&&` or `2>/dev/null`.";

/// Built-in guidance appended to every agent's system prompt after the user's own. It isn't part of
/// the settings (`AppState::system_prompt`), so it can't be edited or reset there.
pub const BUILTIN_PROMPT: &str = "winfer can render reports natively in the chat with its `visualize` tool: KPI tiles, bar/line/area/pie charts, tables and progress meters. Use it, instead of a markdown table or a list of numbers, when the point of your answer is a comparison, ranking, trend or proportion across numeric values (usage, cost or token figures, benchmarks, test or build results, file sizes, timelines, before/after numbers), or a few headline figures worth showing as tiles. Call it before you write the final answer, put all blocks in a single call, keep each chart to a few series, and add a sentence on what the data means instead of repeating the numbers. Use a plain markdown table for small or text-heavy tables, and skip the tool for single values, short answers and code. To show an image (a screenshot you took, a rendered diagram, a design), call `show_image` with its path or URL instead of opening it with open_file or describing it; for a custom visual that charts can't express (a diagram, timeline, flow or mockup), write self-contained HTML and call `show_html`.";

/// The user's system prompt (if any) followed by [`BUILTIN_PROMPT`].
/// A known winfer code permission mode id, for `--mode`.
fn winfer_mode_arg(mode: Option<&str>) -> Option<&str> {
    mode.filter(|m| matches!(*m, "ask" | "auto-edit" | "plan" | "yolo-plan" | "yolo"))
}

fn full_system_prompt(user: Option<String>) -> String {
    match user.filter(|s| !s.trim().is_empty()) {
        Some(user) => format!("{user}\n\n{BUILTIN_PROMPT}"),
        None => BUILTIN_PROMPT.to_string(),
    }
}

/// Added to a terminal agent's system prompt when [`asks_through_winfer`], naming the tool as
/// the agent knows it.
fn ask_user_prompt(provider_id: &str) -> String {
    let tool = if provider_id == "claude" { "the `mcp__winfer__ask_user` tool (if it isn't there yet, wait for the winfer MCP server with WaitForMcpServers first)" } else { "the `ask_user` tool of the winfer MCP server" };
    format!("Whenever you ask the user a question or need a decision, call {tool} (load it first if it's deferred): never ask in plain text or with your own question dialog. Permission prompts stay as they are.")
}

/// Whether this agent asks the user through `ask_user`: those it works for (checked against the
/// CLIs: MCP tool exposed, long waits allowed, [`ask_user_args`] spares a permission prompt),
/// unless the tool is switched off. winfer code has its own picker.
fn asks_through_winfer(req: &SpawnRequest) -> bool {
    !req.plain && matches!(req.provider_id.as_str(), "claude" | "codex" | "agy") && !req.hidden_tools.iter().any(|t| t == crate::harness::tools::ASK_USER)
}

/// Launch flags that allow `ask_user` for this session without a permission prompt (asking the
/// user needs no permission to ask); the user's config files stay untouched. Claude Code also
/// loses its own dialog: it defers MCP tools, so it would take that one despite the instruction.
fn ask_user_args(provider_id: &str) -> Vec<String> {
    match provider_id {
        // One argument each: these flags take lists, and would swallow the prompt after them.
        "claude" => vec!["--allowedTools=mcp__winfer__ask_user".into(), "--disallowedTools=AskUserQuestion".into()],
        "codex" => vec!["-c".into(), "mcp_servers.winfer.tools.ask_user.approval_mode=\"approve\"".into()],
        "agy" => vec!["--settings".into(), crate::harness::backend::agy::allow_settings("mcp(winfer/ask_user)")],
        _ => Vec::new(),
    }
}

/// Moves the system prompt into the start prompt for agents with no system prompt flag (only for
/// a fresh session, which is the only one that gets a start prompt). Plain A/B runs get none.
fn with_system_prompt(mut req: SpawnRequest) -> SpawnRequest {
    let user = req.system_prompt.take();
    if req.plain {
        return req;
    }
    let mut system = full_system_prompt(user);
    if mcp::prefers_ask_user() && asks_through_winfer(&req) {
        system = format!("{system}\n\n{}", ask_user_prompt(&req.provider_id));
    }
    let system = if cfg!(windows) { format!("{system} {WINDOWS_SHELL_HINT}") } else { system };
    match providers::find(&req.provider_id) {
        Some(p) if p.command.is_some() && !p.system_prompt_args.is_empty() => req.system_prompt = Some(system),
        Some(p) if p.command.is_some() && !req.resume => {
            req.prompt = Some(match req.prompt.take().filter(|p| !p.trim().is_empty()) {
                Some(prompt) => format!("{system}\n\n{prompt}"),
                None => system,
            });
        }
        _ => {}
    }
    req
}

/// The provider's `system_prompt_args` with the text filled in.
fn system_prompt_args(provider: &providers::Provider, prompt: &str) -> Vec<String> {
    let toml = serde_json::to_string(prompt).unwrap_or_default();
    provider
        .system_prompt_args
        .iter()
        .map(|a| a.replace("{prompt_toml}", &toml).replace("{prompt}", prompt))
        .collect()
}

/// Arguments that keep an agent from loading the user's own MCP servers and skills, for a
/// plain A/B test run. Simple flags, so they're safe in the MCP position of [`agent_args`].
fn plain_args(provider_id: &str) -> Vec<String> {
    match provider_id {
        "claude" => vec!["--strict-mcp-config".into(), "--disable-slash-commands".into()],
        "codex" => vec!["-c".into(), "mcp_servers={}".into()],
        "pi" => vec!["--no-mcp".into(), "--no-skills".into()],
        _ => Vec::new(),
    }
}

/// Arguments that turn off an agent's bundled extras winfer's panes don't need, so its tool list
/// and skill catalog stay small. Codex: ChatGPT apps (`mcp__codex_apps__*`), plugins and their
/// skills, the bundled system skills, image generation, computer use, its own browser (winfer's
/// stays), goals, plugin-install suggestions and the sleep tool. `code_mode_host` stays on:
/// without it Codex's `exec` tool fails closed.
fn lean_args(provider_id: &str) -> Vec<String> {
    const CODEX: &[&str] = &[
        "features.apps=false",
        "features.plugins=false",
        "features.remote_plugin=false",
        "features.image_generation=false",
        "features.computer_use=false",
        "features.browser_use=false",
        "features.goals=false",
        "features.tool_suggest=false",
        "features.sleep_tool=false",
        "skills.bundled.enabled=false",
    ];
    match provider_id {
        "codex" => CODEX.iter().flat_map(|o| ["-c".to_string(), o.to_string()]).collect(),
        _ => Vec::new(),
    }
}

/// Claude Code's limits on a single tool result, lowered from its defaults (30k characters of
/// shell output, 25k tokens per file read or MCP result): tool output is most of an agent's
/// context, and the biggest results are a few percent of calls but almost a third of the tokens.
/// Over the limit, shell output is cut and an oversized read fails asking for an offset and
/// limit. `winfer code` passes them on to the Claude Code it runs.
const OUTPUT_CAPS: [(&str, &str); 3] = [
    ("BASH_MAX_OUTPUT_LENGTH", "15000"),
    ("CLAUDE_CODE_FILE_READ_MAX_OUTPUT_TOKENS", "12000"),
    ("MAX_MCP_OUTPUT_TOKENS", "15000"),
];

/// Codex's limit on a single tool result, in tokens: about the shell cap Claude Code gets (its
/// own default for Codex models is 10k).
const CODEX_OUTPUT_TOKENS: u32 = 4000;

/// Codex's output cap as config overrides, unless the user's Codex config sets one itself (an
/// override would win over it). For `winfer code`'s Codex backend, and Codex CLI panes with Lean
/// Codex on.
pub(crate) fn codex_output_cap() -> Vec<String> {
    let home = std::env::var_os("CODEX_HOME").map(PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(".codex")));
    let config = home.and_then(|h| std::fs::read_to_string(h.join("config.toml")).ok()).unwrap_or_default();
    if sets_output_limit(&config) {
        return Vec::new();
    }
    vec!["-c".into(), format!("tool_output_token_limit={CODEX_OUTPUT_TOKENS}")]
}

/// Whether a Codex config sets `tool_output_token_limit` (at the top level or in a profile).
fn sets_output_limit(config: &str) -> bool {
    config.lines().any(|l| l.trim_start().strip_prefix("tool_output_token_limit").is_some_and(|rest| rest.trim_start().starts_with('=')))
}

/// The [`OUTPUT_CAPS`] a provider gets: those the user hasn't set themselves (compared without
/// case, as Windows does).
fn output_caps(provider_id: &str, env: &HashMap<String, String>) -> Vec<(String, String)> {
    if !matches!(provider_id, "claude" | "winfer") {
        return Vec::new();
    }
    OUTPUT_CAPS
        .iter()
        .filter(|(key, _)| !env.keys().any(|k| k.eq_ignore_ascii_case(key)))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Instructions Codex adds to every request that winfer's panes don't need: its permissions
/// (approvals come from winfer's settings), ChatGPT apps and collaboration modes.
const CODEX_LEAN_INSTRUCTIONS: &[&str] = &[
    "include_permissions_instructions=false",
    "include_apps_instructions=false",
    "include_collaboration_mode_instructions=false",
];

/// Everything Lean Codex turns off, as config overrides: the bundled extras ([`lean_args`]), the
/// instructions above and the skills not picked (Settings → winfer code → Skills); with
/// `short_prompt`, Codex's built-in system prompt is swapped for a short one too. In the bench
/// (12 tasks, same pass rate): 37% fewer input tokens, 52% with the short prompt.
pub(crate) fn lean_codex_args(short_prompt: bool) -> Vec<String> {
    let mut args = lean_args("codex");
    args.extend(CODEX_LEAN_INSTRUCTIONS.iter().flat_map(|o| ["-c".to_string(), o.to_string()]));
    args.extend(crate::harness::claude_skills::codex_args(&crate::harness::config::Config::load().lean_skills()));
    if let Some(file) = short_prompt.then(codex_prompt_file).flatten() {
        // A JSON string is a valid TOML string, backslashes of Windows paths included.
        args.extend(["-c".into(), format!("model_instructions_file={}", serde_json::to_string(&file.to_string_lossy()).unwrap_or_default())]);
    }
    args
}

/// The short prompt for Lean Codex as a file (Codex reads its system prompt from one), written
/// when missing or out of date.
fn codex_prompt_file() -> Option<PathBuf> {
    let dir = crate::harness::config::dir();
    std::fs::create_dir_all(&dir).ok()?;
    let file = dir.join("codex-lean-prompt.md");
    if std::fs::read_to_string(&file).ok().as_deref() != Some(crate::harness::backend::CODEX_LEAN_PROMPT) {
        std::fs::write(&file, crate::harness::backend::CODEX_LEAN_PROMPT).ok()?;
    }
    Some(file)
}

/// `winfer code` runs this GUI-subsystem binary, which Windows doesn't attach to the pane's
/// pseudoconsole (its TUI aborted with exit code 0xC0000409). cmd.exe, a console program, holds
/// the console and waits for it (`start /b /wait`, which also passes on its exit code); winfer
/// code attaches to cmd.exe's console (`harness::attach_console`). The arguments after `code`
/// travel as JSON in the returned environment value, out of cmd.exe's reach.
#[cfg(windows)]
fn console_host(cmd: &CommandBuilder) -> (CommandBuilder, String) {
    let argv = cmd.get_argv();
    let args: Vec<String> = argv.iter().skip(2).map(|a| a.to_string_lossy().into_owned()).collect();
    let shell = login_env()
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("ComSpec"))
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| "cmd.exe".into());
    let mut host = CommandBuilder::new(shell);
    host.args(["/d", "/c", "start", "", "/b", "/wait"]);
    host.args(&argv[..2.min(argv.len())]);
    (host, serde_json::to_string(&args).unwrap_or_default())
}

/// Home's conductor.
const CONDUCTOR_PANE: &str = "home-orch";

/// How a winfer code pane is narrowed while "Alles lokal" is on: Home's conductor, and the
/// agents it starts on a local model. `None`: not at all (the user's own cloud agents go on).
fn local_pane(provider_id: &str, pane_id: &str, model: Option<&str>) -> Result<Option<&'static [&'static str]>, String> {
    if provider_id != "winfer" || !crate::net_lock::locked() {
        return Ok(None);
    }
    let local = model.is_some_and(|m| m == "local" || m.starts_with("local/"));
    if pane_id == CONDUCTOR_PANE {
        if !local {
            return Err("“Alles lokal” is on: Home only runs on a local model.".into());
        }
        return Ok(Some(&[crate::net_lock::LOCAL_ENV, crate::net_lock::CONDUCTOR_ENV]));
    }
    Ok(local.then_some(&[crate::net_lock::LOCAL_ENV]))
}

/// The command for a pane, and whether its start prompt has to be typed in rather than passed
/// as an argument.
fn build_command(req: &SpawnRequest, cdp_url: Option<&str>) -> Result<(CommandBuilder, bool), String> {
    let mut provider = providers::find(&req.provider_id)
        .ok_or_else(|| format!("unknown provider: {}", req.provider_id))?;

    let local = local_pane(&req.provider_id, &req.pane_id, req.model.as_deref())?;
    let mut type_prompt = false;
    // Set after the login environment, which they'd otherwise be overwritten by.
    let mut agent_env = Vec::new();
    let mut cmd = match &provider.command {
        Some(command) => {
            let servers: Vec<_> = if req.plain {
                Vec::new()
            } else {
                // In a project indexed with codegraph, its own server replaces the kb_* tools it covers.
                let codegraph = mcp::codegraph_server(&resolve_cwd(req.cwd.as_deref())).filter(|_| local.is_none());
                let mut hidden = req.hidden_tools.clone();
                if codegraph.is_some() {
                    hidden.extend(mcp::CODEGRAPH_COVERS.map(String::from));
                }
                // winfer code asks with its picker; Claude Code with its own AskUserQuestion,
                // unless it's told to ask through winfer.
                if provider.id == "winfer" || (provider.id == "claude" && !mcp::prefers_ask_user()) {
                    hidden.push(crate::harness::tools::ASK_USER.into());
                }
                mcp::winfer_server(&req.pane_id, &hidden)
                    .into_iter()
                    .chain(codegraph)
                    .chain(cdp_url.filter(|_| local.is_none()).map(|url| mcp::browser_server(browser::playwright_server(url), &req.hidden_tools, &req.pane_id)))
                    .collect()
            };
            let launcher = crate::env::launcher(command)
                .ok_or_else(|| format!("{} isn't installed (no `{command}` on PATH)", provider.name))?;
            let mut cmd = CommandBuilder::new(&launcher.program);
            cmd.args(&launcher.args);
            let opencode_v2 = provider.id == "opencode" && providers::opencode_v2(&launcher);
            // OpenCode 1 has no `--auto`; its config allows everything instead (see agent_env).
            let config_approve = req.auto_approve && provider.id == "opencode" && !opencode_v2;
            if req.serve && provider.id == "winfer" {
                provider.args.push("--serve".into());
                if let Some(mode) = winfer_mode_arg(req.mode.as_deref()).filter(|_| !req.resume) {
                    provider.args.extend(["--mode".into(), mode.to_string()]);
                }
            }
            if req.auto_approve && !config_approve {
                let extra = std::mem::take(&mut provider.auto_approve_args);
                provider.args.extend(extra);
            }
            // Multi-line text doesn't survive cmd.exe, so batch launchers go without.
            if let (Some(system), false) = (&req.system_prompt, launcher.batch) {
                let extra = system_prompt_args(&provider, system);
                provider.args.extend(extra);
            }
            // Only OpenCode 2 plugins have the API ours uses (and OpenCode 1 reads `plugin`).
            let plugin = hooks::server().filter(|_| opencode_v2).map(|s| s.opencode_plugin.to_string_lossy().into_owned());
            // Environment variables don't pass through cmd.exe, so these work even for a batch file.
            agent_env = mcp::agent_env(
                &provider.id,
                &servers,
                plugin.as_deref(),
                config_approve,
                login_env().get("OPENCODE_CONFIG_CONTENT").map(String::as_str),
            );
            if !req.plain {
                agent_env.extend(output_caps(&provider.id, login_env()));
            }
            // OpenCode 2 runs sessions in a shared background server that never sees this
            // process's environment (so our MCP servers and plugin); its own private server does.
            if opencode_v2 && !agent_env.is_empty() {
                cmd.arg("--standalone");
            }
            let effort = req.effort.as_deref().map(str::trim).filter(|e| !e.is_empty() && *e != "default");
            let mut launch_model = req.model.clone();
            if let Some(e) = effort {
                match provider.id.as_str() {
                    "winfer" | "claude" => provider.args.extend(["--effort".into(), e.to_string()]),
                    "muse" => provider.args.extend(["--reasoning-effort".into(), e.to_string()]),
                    "pi" => provider.args.extend(["--thinking".into(), e.to_string()]),
                    "agy" => {
                        if let Some(m) = launch_model.as_deref().filter(|m| !m.is_empty()) {
                            let suffix = format!("-{e}");
                            if !m.ends_with(&suffix) {
                                launch_model = Some(format!("{m}{suffix}"));
                            }
                        }
                    }
                    _ => {}
                }
            }
            // A batch file we couldn't unwrap passes arguments through cmd.exe: only simple ones
            // survive, so JSON configs are left out and the prompt is typed in instead.
            type_prompt = launcher.batch;
            let (mcp, hooks) = if launcher.batch {
                (Vec::new(), Vec::new())
            } else if req.plain {
                (plain_args(&provider.id), hooks::provider_args(&provider.id))
            } else {
                let mut mcp = mcp::agent_args(&provider.id, &servers);
                if mcp::prefers_ask_user() && asks_through_winfer(req) && servers.iter().any(|s| s.name == "winfer") {
                    mcp.extend(ask_user_args(&provider.id));
                }
                if req.lean && provider.id == "codex" {
                    mcp.extend(codex_output_cap());
                    mcp.extend(lean_codex_args(false));
                }
                if provider.id == "codex" {
                    if let Some(e) = effort {
                        mcp.extend(["-c".into(), format!("model_reasoning_effort={}", serde_json::to_string(e).unwrap_or_default())]);
                    }
                }
                (mcp, hooks::provider_args(&provider.id))
            };
            cmd.args(agent_args(
                &provider,
                mcp,
                hooks,
                launch_model.as_deref(),
                req.resume,
                req.session.as_deref(),
                req.prompt.as_deref().filter(|_| !launcher.batch),
            ));
            // Only terminal sessions need a console host. `start` must not sit between
            // the web protocol and its inherited pipes (or consume its stdin).
            #[cfg(windows)]
            if provider.id == "winfer" && !req.serve {
                let (host, args) = console_host(&cmd);
                agent_env.push((crate::harness::CODE_ARGS_ENV.to_string(), args));
                cmd = host;
            }
            cmd
        }
        None => {
            let mut cmd = CommandBuilder::new(user_shell());
            #[cfg(unix)]
            cmd.arg("-l");
            // pwsh's "new version available" banner pads its box to the console width and
            // crashes the shell (PadRight(-1)) when the pane is narrower than the box.
            #[cfg(windows)]
            agent_env.push(("POWERSHELL_UPDATECHECK".to_string(), "Off".to_string()));
            cmd
        }
    };

    for (key, value) in login_env() {
        cmd.env(key, value);
    }
    for (key, value) in agent_env {
        cmd.env(key, value);
    }
    // Never inherited, only set for the panes they're meant for.
    for key in [crate::net_lock::LOCAL_ENV, crate::net_lock::CONDUCTOR_ENV] {
        cmd.env_remove(key);
    }
    for key in local.unwrap_or_default() {
        cmd.env(key, "1");
    }
    for (key, value) in crate::accounts::env_for(req.account.as_deref()) {
        cmd.env(key, value);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "winfer");
    // xterm.js renders OSC 8 hyperlinks, but CLIs only emit them for terminals they know: this makes
    // Claude Code link the files it reads and edits, and OpenCode its markdown links (opened in the viewer).
    cmd.env("FORCE_HYPERLINK", "1");
    cmd.env("WINFER_PANE_ID", &req.pane_id);
    if let Some(server) = hooks::server() {
        cmd.env("WINFER_HOOK", &server.addr);
        cmd.env("WINFER_TOKEN", &server.token);
    }
    if let Some(url) = cdp_url {
        cmd.env("WINFER_CDP_URL", url);
    }
    if let Some(workspace) = &req.workspace_id {
        cmd.env("WINFER_WORKSPACE", workspace);
    }
    cmd.cwd(resolve_cwd(req.cwd.as_deref()));
    Ok((cmd, type_prompt))
}

/// Starts (or re-attaches to) a pane's process. On a blocking thread: starting an agent can take
/// seconds (the workspace browser launches on demand, Windows process start-up), which on the
/// main thread would freeze the whole window.
#[tauri::command]
pub async fn pty_spawn(app: AppHandle, req: SpawnRequest, on_data: Channel) -> Result<SpawnResult, String> {
    tauri::async_runtime::spawn_blocking(move || spawn_session(&app, req, on_data))
        .await
        .map_err(|e| e.to_string())?
}

/// Re-attaches a running pane to a new channel: replays scrollback, then routes live output there.
fn reattach(session: &Session, req: &SpawnRequest, on_data: Channel) -> SpawnResult {
    // Holding the output lock keeps replay and live bytes in order. The replay already has
    // what was still pending for the old channel.
    let mut output = session.output.state.lock().unwrap();
    let replay: Vec<u8> = output.scrollback.iter().copied().collect();
    if !replay.is_empty() {
        let _ = on_data.send(InvokeResponseBody::Raw(replay));
    }
    output.pending.clear();
    output.channel = Some(on_data);
    if let Some(master) = &session.master {
        let _ = master.resize(size(req.cols, req.rows));
    }
    SpawnResult { attached: true, pid: session.pid }
}

struct ProcessIo {
    master: Option<Box<dyn MasterPty + Send>>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
}

fn spawn_io(cmd: CommandBuilder, serve: bool, size: PtySize) -> Result<ProcessIo, String> {
    if serve {
        // JSON is not terminal output. ConPTY renders it to a screen, inserting cursor
        // escapes and wrapping/truncating long model lists, session lists and transcripts.
        // Pipes preserve the protocol bytes in both directions on every platform.
        let argv = cmd.get_argv();
        let mut process = std::process::Command::new(&argv[0]);
        process.args(&argv[1..]).env_clear().envs(cmd.iter_full_env_as_str());
        if let Some(cwd) = cmd.get_cwd() {
            process.current_dir(cwd);
        }
        process.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
        crate::env::no_window(&mut process);
        // terminate() signals the process group on Unix, just as for PTY children.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            process.process_group(0);
        }
        let mut child = process.spawn().map_err(|e| e.to_string())?;
        let reader = Box::new(child.stdout.take().ok_or("no stdout")?);
        let writer = Box::new(child.stdin.take().ok_or("no stdin")?);
        return Ok(ProcessIo { master: None, child: Box::new(child), reader, writer });
    }
    let pair = native_pty_system().openpty(size).map_err(|e| e.to_string())?;
    let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
    drop(pair.slave);
    let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    Ok(ProcessIo { master: Some(pair.master), child, reader, writer })
}

fn spawn_session(app: &AppHandle, req: SpawnRequest, on_data: Channel) -> Result<SpawnResult, String> {
    let manager = app.state::<PtyManager>();
    let starting = manager.starting.lock().unwrap().entry(req.pane_id.clone()).or_default().clone();
    let _starting = starting.lock.lock().unwrap_or_else(|e| e.into_inner());
    // Only a kill during this start counts, not one of an earlier process.
    starting.killed.store(false, Ordering::SeqCst);

    // The sessions lock is only held briefly: pty_write and pty_resize need it on the main thread.
    if let Some(session) = manager.sessions.lock().unwrap().get(&req.pane_id) {
        return Ok(reattach(session, &req, on_data));
    }

    // Agents share the workspace browser (started on demand if one is installed).
    let cdp_url = match (&req.workspace_id, req.provider_id.as_str()) {
        (Some(ws), provider) if provider != "shell" && !req.plain => {
            app.state::<browser::BrowserManager>().cdp_url(app, ws)
        }
        _ => None,
    };
    let req = with_system_prompt(req);
    let (cmd, type_prompt) = build_command(&req, cdp_url.as_deref())?;
    let ProcessIo { master, mut child, mut reader, mut writer } = spawn_io(cmd, req.serve && req.provider_id == "winfer", size(req.cols, req.rows))?;
    let pid = child.process_id();
    let mut killer = child.clone_killer();
    let output = Arc::new(OutputStream {
        state: Mutex::new(Output {
            scrollback: VecDeque::new(),
            channel: Some(on_data),
            pending: Vec::new(),
            closed: false,
        }),
        ready: Condvar::new(),
    });
    let (input, inputs) = mpsc::channel::<Vec<u8>>();

    {
        let mut sessions = manager.sessions.lock().unwrap();
        if starting.killed.load(Ordering::SeqCst) {
            drop(sessions);
            terminate(pid, killer.as_mut());
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Err("the pane was closed while it started".into());
        }
        sessions.insert(
            req.pane_id.clone(),
            Session {
                master,
                input: input.clone(),
                killer,
                pid,
                output: output.clone(),
            },
        );
    }
    crate::diagnostics::set_gauge("pty_sessions", manager.session_count() as i64);
    crate::diagnostics::breadcrumb(format!("pty spawn {} pid={}", req.provider_id, pid.map_or("?".into(), |p| p.to_string())));

    // Ends when the session is dropped (its sender goes) or the program is gone.
    std::thread::spawn(move || {
        for data in inputs {
            if writer.write_all(&data).is_err() {
                break;
            }
        }
    });

    let reader_output = output.clone();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; READ_BUF_BYTES];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => reader_output.push(&buf[..n]),
            }
        }
        reader_output.close();
    });

    let sender_output = output.clone();
    std::thread::spawn(move || sender_output.send_loop());

    let exit_app = app.clone();
    let pane_id = req.pane_id.clone();
    let session_output = output;
    std::thread::spawn(move || {
        let code = child.wait().map(|s| s.exit_code()).unwrap_or(1);
        // The program's last words before the exit notice.
        session_output.state.lock().unwrap().flush();
        let manager = exit_app.state::<PtyManager>();
        let mut sessions = manager.sessions.lock().unwrap();
        // Only drop the session if it is still this one (not killed and respawned).
        if sessions
            .get(&pane_id)
            .is_some_and(|s| Arc::ptr_eq(&s.output, &session_output))
        {
            sessions.remove(&pane_id);
        }
        drop(sessions);
        let _ = crate::diagnostics::emit_logged(&exit_app, "pty://exit", ExitEvent { pane_id, code, pid });
    });

    // CLIs without a prompt argument get the prompt typed in once they've had time to start.
    let typed_prompt = req.prompt.clone().filter(|_| {
        !req.resume
            && (type_prompt || !providers::find(&req.provider_id).is_some_and(|p| p.prompt_arg || p.prompt_flag.is_some()))
    });
    if let Some(prompt) = typed_prompt {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(2500));
            // Multi-line prompts go in as one bracketed paste so the agent doesn't submit
            // at the first line break.
            let text = if prompt.contains('\n') {
                format!("\x1b[200~{prompt}\x1b[201~\r")
            } else {
                format!("{prompt}\r")
            };
            // Fails only if the pane is gone by now.
            let _ = input.send(text.into_bytes());
        });
    }

    Ok(SpawnResult {
        attached: false,
        pid,
    })
}

/// Queues input for the pane's writer thread, so a program that isn't reading can't block the
/// main thread. Stays a sync command: those run in the order they're invoked, which keeps
/// keystrokes in order (async ones may run in parallel).
#[tauri::command]
pub fn pty_write(
    state: State<'_, PtyManager>,
    pane_id: String,
    data: String,
) -> Result<(), String> {
    let sessions = state.sessions.lock().unwrap();
    let session = sessions.get(&pane_id).ok_or("no such pane")?;
    session
        .input
        .send(data.into_bytes())
        .map_err(|_| "the pane's program has exited".to_string())
}

/// Off the main thread: resizing a ConPTY waits on conhost, which is busy repainting the whole
/// screen of a full-screen program, and the window would hang while it's dragged. The frontend
/// sends one resize at a time, so they still land in order.
#[tauri::command(async)]
pub fn pty_resize(
    state: State<'_, PtyManager>,
    pane_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let sessions = state.sessions.lock().unwrap();
    let session = sessions.get(&pane_id).ok_or("no such pane")?;
    match &session.master {
        Some(master) => master.resize(size(cols, rows)).map_err(|e| e.to_string()),
        None => Ok(()),
    }
}

#[tauri::command]
pub fn pty_kill(state: State<'_, PtyManager>, pane_id: String) {
    // Background tasks its agent started through winfer's `bg` tool end with the pane.
    crate::harness::bg::stop_owner(&pane_id);
    // Before looking for the session: a start still under way then ends its process itself.
    if let Some(starting) = state.starting.lock().unwrap().get(&pane_id) {
        starting.killed.store(true, Ordering::SeqCst);
    }
    let Some(mut session) = state.sessions.lock().unwrap().remove(&pane_id) else {
        return;
    };
    terminate(session.pid, session.killer.as_mut());
}

/// Ends a pane's program and whatever it started.
fn terminate(pid: Option<u32>, killer: &mut (dyn ChildKiller + Send + Sync)) {
    // The child is a session leader (setsid), so its pid is also its process group id:
    // hang up the whole group so tools the agent started go away too, then force-kill
    // whatever ignored the hangup (a stuck command, a shell trapping SIGHUP).
    #[cfg(unix)]
    if let Some(pid) = pid {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGHUP);
        }
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        });
    }
    #[cfg(not(unix))]
    let _ = pid;
    let _ = killer.kill();
}

#[cfg(test)]
mod pipe_tests {
    use super::*;

    #[test]
    fn serve_command_bypasses_the_windows_console_host() {
        let req = SpawnRequest {
            pane_id: "serve-command-test".into(),
            provider_id: "winfer".into(),
            cwd: None,
            workspace_id: None,
            resume: true,
            session: Some("resume-test".into()),
            prompt: None,
            model: Some("claude/sonnet".into()),
            effort: Some("high".into()),
            mode: None,
            auto_approve: false,
            system_prompt: None,
            plain: true,
            lean: false,
            hidden_tools: Vec::new(),
            serve: true,
            account: None,
            cols: 80,
            rows: 24,
        };
        let (cmd, _) = build_command(&req, None).unwrap();
        let argv = cmd.get_argv();
        assert_eq!(PathBuf::from(&argv[0]), std::env::current_exe().unwrap());
        assert_eq!(argv[1], "code");
        assert!(argv.iter().any(|a| a == "--serve"));
        assert!(argv.windows(2).any(|w| w[0] == "--effort" && w[1] == "high"));
        assert!(argv.iter().any(|a| a == "resume-test"));
        #[cfg(windows)]
        assert!(cmd.get_env(crate::harness::CODE_ARGS_ENV).is_none());
    }

    #[test]
    fn a_fresh_winfer_chat_gets_its_mode_at_launch_not_after_the_prompt() {
        let req = |mode: Option<&str>, resume: bool| SpawnRequest {
            pane_id: "serve-mode-test".into(),
            provider_id: "winfer".into(),
            cwd: None,
            workspace_id: None,
            resume,
            session: None,
            prompt: Some("fix it".into()),
            model: Some("claude/sonnet".into()),
            effort: None,
            mode: mode.map(str::to_string),
            auto_approve: false,
            system_prompt: None,
            plain: true,
            lean: false,
            hidden_tools: Vec::new(),
            serve: true,
            account: None,
            cols: 80,
            rows: 24,
        };
        let argv = |r: SpawnRequest| build_command(&r, None).unwrap().0.get_argv().iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
        let plan = argv(req(Some("plan"), false));
        assert!(plan.windows(2).any(|w| w[0] == "--mode" && w[1] == "plan"));
        // The mode flag comes before the prompt, which is the last argument.
        let mode_at = plan.iter().position(|a| a == "--mode").unwrap();
        assert!(mode_at < plan.iter().position(|a| a == "fix it").unwrap());
        assert!(!argv(req(None, false)).iter().any(|a| a == "--mode"));
        assert!(!argv(req(Some("bogus"), false)).iter().any(|a| a == "--mode"));
        assert!(!argv(req(Some("plan"), true)).iter().any(|a| a == "--mode"), "a resumed chat keeps its own mode");
    }

    #[test]
    fn serve_pipes_preserve_long_json_lines_and_process_settings() {
        #[cfg(unix)]
        let mut cmd = {
            let mut cmd = CommandBuilder::new("/bin/sh");
            cmd.args(["-c", "test \"$WINFER_PIPE_TEST\" = protocol && test \"$PWD\" = \"$WINFER_PIPE_CWD\" && cat"]);
            cmd
        };
        #[cfg(windows)]
        let mut cmd = {
            let mut cmd = CommandBuilder::new("powershell.exe");
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", "if ($env:WINFER_PIPE_TEST -ne 'protocol' -or (Get-Location).Path -ne $env:WINFER_PIPE_CWD) { exit 1 }; [Console]::OpenStandardInput().CopyTo([Console]::OpenStandardOutput())"]);
            cmd
        };
        #[cfg(unix)]
        let cwd = std::env::temp_dir().canonicalize().unwrap();
        #[cfg(windows)]
        let cwd = std::env::current_dir().unwrap();
        cmd.cwd(&cwd);
        cmd.env("WINFER_PIPE_TEST", "protocol");
        cmd.env("WINFER_PIPE_CWD", &cwd);
        let ProcessIo { master, mut child, mut reader, mut writer } = spawn_io(cmd, true, size(80, 24)).unwrap();
        assert!(master.is_none());
        let models = serde_json::json!({ "type": "models", "models": [{ "spec": "claude/sonnet", "detail": "long model description · 模型".repeat(4000) }] });
        let sessions = serde_json::json!({ "type": "sessions", "sessions": [{ "id": "resume-test", "title": "saved session".repeat(4000) }] });
        let bytes = format!("{models}\n{sessions}\n").into_bytes();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut received = Vec::new();
            reader.read_to_end(&mut received).unwrap();
            let _ = tx.send(received);
        });
        writer.write_all(&bytes).unwrap();
        drop(writer);
        let received = rx.recv_timeout(Duration::from_secs(15));
        if received.is_err() {
            let _ = child.kill();
        }
        assert_eq!(received.unwrap(), bytes);
        assert!(child.wait().unwrap().success());
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn spawned_shell_gets_pane_env_login_path_and_cwd() {
        let req = SpawnRequest {
            pane_id: "p-test".into(),
            provider_id: "shell".into(),
            cwd: Some("~".into()),
            workspace_id: Some("ws-test".into()),
            resume: false,
            session: None,
            prompt: None,
            model: None,
            effort: None,
            mode: None,
            auto_approve: false,
            system_prompt: None,
            plain: false,
            lean: false,
            hidden_tools: Vec::new(),
            serve: false,
            account: None,
            cols: 80,
            rows: 24,
        };
        let (mut cmd, _) = build_command(&req, None).unwrap();
        cmd.args([
            "-c",
            "echo \"[$WINFER_PANE_ID $WINFER_WORKSPACE $TERM $PWD]\"",
        ]);

        let pair = native_pty_system().openpty(size(80, 24)).unwrap();
        let _child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();

        // Read on a thread: EOF on a PTY master isn't reliable across platforms.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let mut out = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !out.contains(']') && std::time::Instant::now() < deadline {
            if let Ok(chunk) = rx.recv_timeout(std::time::Duration::from_millis(100)) {
                out.push_str(&String::from_utf8_lossy(&chunk));
            }
        }
        let home = dirs::home_dir().unwrap();
        let expected = format!("[p-test ws-test xterm-256color {}]", home.display());
        assert!(out.contains(&expected), "output was: {out:?}");
    }

    #[test]
    fn mcp_config_never_swallows_the_prompt() {
        let claude = &providers::find("claude").unwrap();
        let args = agent_args(
            claude,
            vec!["--mcp-config".into(), "{}".into()],
            vec!["--settings".into(), "/hooks.json".into()],
            None,
            false,
            None,
            Some("fix the login bug"),
        );
        assert_eq!(
            args,
            [
                "--mcp-config",
                "{}",
                "--settings",
                "/hooks.json",
                "fix the login bug"
            ]
        );
        let resumed = agent_args(claude, vec![], vec![], Some("opus"), true, None, Some("ignored"));
        assert_eq!(resumed, ["--model", "opus", "--continue"]);
        let by_id = agent_args(claude, vec![], vec![], None, true, Some("abc-123"), None);
        assert_eq!(by_id, ["--resume", "abc-123"]);
        // A known session only matters when resuming.
        assert!(agent_args(claude, vec![], vec![], None, false, Some("abc-123"), None).is_empty());
        // OpenCode has no launch-time model flag and takes the prompt as an option.
        let opencode = &providers::find("opencode").unwrap();
        assert_eq!(agent_args(opencode, vec![], vec![], Some("opencode/big-pickle"), false, None, Some("fix it")), ["--prompt", "fix it"]);
        assert_eq!(agent_args(opencode, vec![], vec![], None, true, Some("ses_1"), None), ["--session", "ses_1"]);
        let codex = &providers::find("codex").unwrap();
        assert_eq!(
            agent_args(
                codex,
                vec!["-c".into(), "a=1".into()],
                vec![],
                Some("gpt-5.5"),
                true,
                None,
                None
            ),
            ["-c", "a=1", "--model", "gpt-5.5", "resume", "--last"]
        );
        assert_eq!(
            agent_args(codex, vec!["-c".into(), "a=1".into()], vec![], None, true, Some("0199-uuid"), None),
            ["-c", "a=1", "resume", "0199-uuid"]
        );
    }

    /// Which agents are told to ask through `ask_user`, and what allows it for them.
    #[test]
    fn terminal_agents_that_ask_through_winfer() {
        let req = |provider: &str, hidden: &[&str], plain: bool| {
            let v = serde_json::json!({ "paneId": "p", "providerId": provider, "cols": 80, "rows": 24, "hiddenTools": hidden, "plain": plain });
            serde_json::from_value::<SpawnRequest>(v).unwrap()
        };
        for p in ["claude", "codex", "agy"] {
            assert!(asks_through_winfer(&req(p, &[], false)), "{p}");
            assert!(!asks_through_winfer(&req(p, &["ask_user"], false)) && !asks_through_winfer(&req(p, &[], true)), "{p}");
            assert!(ask_user_args(p).iter().any(|a| a.contains("ask_user")), "{p}");
        }
        for p in ["winfer", "opencode", "pi", "grok", "cursor", "muse", "shell"] {
            assert!(!asks_through_winfer(&req(p, &[], false)), "{p}");
        }
        assert!(ask_user_prompt("claude").contains("`mcp__winfer__ask_user` tool") && ask_user_prompt("codex").contains("`ask_user` tool of the winfer"));
        assert_eq!(ask_user_args("claude"), ["--allowedTools=mcp__winfer__ask_user", "--disallowedTools=AskUserQuestion"]);
    }

    #[test]
    fn system_prompt_goes_in_a_flag_or_the_start_prompt() {
        let req = |provider: &str, prompt: Option<&str>, resume: bool| SpawnRequest {
            pane_id: "p".into(),
            provider_id: provider.into(),
            cwd: None,
            workspace_id: None,
            resume,
            session: None,
            prompt: prompt.map(Into::into),
            model: None,
            effort: None,
            mode: None,
            auto_approve: false,
            system_prompt: Some("Use your tools.".into()),
            plain: false,
            lean: false,
            hidden_tools: Vec::new(),
            serve: false,
            account: None,
            cols: 80,
            rows: 24,
        };
        // Windows agents also hear that the shell is PowerShell.
        // The built-in prompt follows the user's, and is there even when the user's is empty.
        let full = format!("Use your tools.\n\n{BUILTIN_PROMPT}");
        let sys = if cfg!(windows) { format!("{full} {WINDOWS_SHELL_HINT}") } else { full };
        let claude = with_system_prompt(req("claude", Some("fix it"), false));
        assert_eq!(claude.system_prompt.as_deref(), Some(sys.as_str()));
        assert_eq!(claude.prompt.as_deref(), Some("fix it"));
        assert_eq!(
            system_prompt_args(&providers::find("claude").unwrap(), "Use your tools."),
            ["--append-system-prompt", "Use your tools."]
        );
        assert_eq!(
            system_prompt_args(&providers::find("codex").unwrap(), "say \"hi\"\nnow"),
            ["-c", r#"developer_instructions="say \"hi\"\nnow""#]
        );
        // No flag: it leads the start prompt, or is the start prompt.
        let opencode = with_system_prompt(req("opencode", Some("fix it"), false));
        assert_eq!((opencode.system_prompt, opencode.prompt), (None, Some(format!("{sys}\n\nfix it"))));
        assert_eq!(with_system_prompt(req("opencode", None, false)).prompt, Some(sys));
        // A resumed session already had it; shells and plain runs never get it.
        assert_eq!(with_system_prompt(req("opencode", None, true)).prompt, None);
        assert_eq!(with_system_prompt(req("shell", None, false)).prompt, None);
        let mut plain = req("claude", None, false);
        plain.plain = true;
        assert_eq!(with_system_prompt(plain).system_prompt, None);
        let mut empty = req("claude", None, false);
        empty.system_prompt = Some("  ".into());
        let empty = with_system_prompt(empty).system_prompt.unwrap();
        assert!(empty.starts_with(BUILTIN_PROMPT));
    }

    #[test]
    fn plain_runs_skip_the_users_mcp_servers() {
        assert_eq!(plain_args("claude"), ["--strict-mcp-config", "--disable-slash-commands"]);
        assert_eq!(plain_args("codex"), ["-c", "mcp_servers={}"]);
        assert!(plain_args("opencode").is_empty());
    }

    #[test]
    fn codex_output_cap_yields_to_the_users_config() {
        assert!(!sets_output_limit("model = \"gpt-5\"\n# tool_output_token_limit = 1\n"));
        assert!(sets_output_limit("tool_output_token_limit = 20000\n"));
        assert!(sets_output_limit("[profiles.big]\n  tool_output_token_limit=50000\n"));
        assert!(!sets_output_limit("tool_output_token_limit_extra = 1\n"));
    }

    #[test]
    fn output_caps_leave_the_users_own_alone() {
        let none = HashMap::new();
        assert_eq!(output_caps("claude", &none).len(), 3);
        assert_eq!(output_caps("winfer", &none).len(), 3);
        assert!(output_caps("codex", &none).is_empty());
        // Windows environment names ignore case.
        let own = HashMap::from([("Bash_Max_Output_Length".to_string(), "50000".to_string())]);
        let caps = output_caps("claude", &own);
        assert_eq!(caps.len(), 2);
        assert!(caps.iter().all(|(k, _)| k != "BASH_MAX_OUTPUT_LENGTH"));
    }

    #[test]
    fn lean_codex_drops_instructions_and_can_swap_the_prompt() {
        let args = lean_codex_args(false);
        assert!(args.windows(2).any(|w| w == ["-c", "include_permissions_instructions=false"]));
        assert!(args.windows(2).any(|w| w == ["-c", "features.apps=false"]));
        assert!(!args.iter().any(|a| a.starts_with("model_instructions_file")));
        let short = lean_codex_args(true);
        let file = short.iter().find_map(|a| a.strip_prefix("model_instructions_file=")).expect("short prompt");
        let path: String = serde_json::from_str(file).unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), crate::harness::backend::CODEX_LEAN_PROMPT);
    }

    #[test]
    fn lean_codex_turns_off_bundled_extras() {
        let args = lean_args("codex");
        assert!(args.chunks(2).all(|p| p[0] == "-c"));
        assert!(args.contains(&"features.apps=false".to_string()));
        assert!(args.contains(&"skills.bundled.enabled=false".to_string()));
        assert!(!args.iter().any(|a| a.contains("code_mode_host")));
        assert!(lean_args("claude").is_empty());
    }

    #[test]
    fn login_env_has_path() {
        assert!(login_env().contains_key("PATH"));
    }

    #[test]
    fn unknown_provider_is_rejected() {
        let req = SpawnRequest {
            pane_id: "p".into(),
            provider_id: "nope".into(),
            cwd: None,
            workspace_id: None,
            resume: false,
            session: None,
            prompt: None,
            model: None,
            effort: None,
            mode: None,
            auto_approve: false,
            system_prompt: None,
            plain: false,
            lean: false,
            hidden_tools: Vec::new(),
            serve: false,
            account: None,
            cols: 80,
            rows: 24,
        };
        assert!(build_command(&req, None).is_err());
    }
}
